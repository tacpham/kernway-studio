//! Find / Replace in Files: the search engine (no UI).
//!
//! The project is walked like ripgrep does (its `ignore` crate: `.gitignore`,
//! `.ignore`, hidden files skipped, several threads), skipping kernway's
//! ignored folders (`target/`, `node_modules/`…), binary files and files
//! over [`MAX_FILE`]. Open files are searched as they are in the editor, not
//! as they are on disk. A query is a literal text or a regular expression
//! (the `regex` crate's syntax), with Match Case and Words.

use regex::Regex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Files bigger than this are not searched (logs, dumps).
pub const MAX_FILE: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
    pub text: String,
    pub case: bool,
    pub words: bool,
    pub regex: bool,
    /// File masks, comma separated: `*.java, *.kt` (`!*.min.js` excludes).
    pub mask: String,
    /// Also files whose name matches (Find in Files): a result of its own,
    /// before the file's lines.
    pub names: bool,
}

/// One line with matches.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    /// 0-based.
    pub line: usize,
    /// The line, cut to [`LINE_MAX`] characters around the first match.
    pub text: String,
    /// Character columns of the matches in `text` (start, end).
    pub ranges: Vec<(usize, usize)>,
    /// Character column of the first match in the real line (for the caret).
    pub col: usize,
    /// The file's name matches (`text` is the name, `line` 0): no line of it.
    pub name: bool,
}

const LINE_MAX: usize = 240;

impl Query {
    /// The query as a regular expression.
    pub fn compile(&self) -> Result<Regex, String> {
        if self.text.is_empty() {
            return Err("empty".into());
        }
        let core = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
        let core = if self.words { format!(r"\b(?:{core})\b") } else { core };
        regex::RegexBuilder::new(&core).case_insensitive(!self.case).multi_line(true).build().map_err(|e| e.to_string().lines().last().unwrap_or("bad regular expression").trim().to_string())
    }

    fn masks(&self) -> Result<Option<ignore::overrides::Override>, String> {
        let parts: Vec<&str> = self.mask.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            return Ok(None);
        }
        let mut b = ignore::overrides::OverrideBuilder::new("/");
        for p in parts {
            b.add(p).map_err(|e| e.to_string())?;
        }
        b.build().map(Some).map_err(|e| e.to_string())
    }
}

/// Lines of `text` matching `re`: (line, line text, char ranges, first col).
pub fn find_in_text(path: &Path, text: &str, re: &Regex) -> Vec<Hit> {
    let mut hits: Vec<Hit> = vec![];
    // Line starts, found lazily as matches come (in order).
    let mut line = 0usize;
    let mut line_start = 0usize;
    for m in re.find_iter(text) {
        if m.start() == m.end() && !hits.is_empty() && m.start() == line_start {
            continue;
        }
        while let Some(nl) = text[line_start..].find('\n').map(|i| line_start + i).filter(|&nl| nl < m.start()) {
            line += 1;
            line_start = nl + 1;
        }
        let line_end = text[line_start..].find('\n').map(|i| line_start + i).unwrap_or(text.len());
        let whole = text[line_start..line_end].trim_end_matches('\r');
        let a = text[line_start..m.start()].chars().count();
        // A match running over the end of the line is shown up to it.
        let end = m.end().min(line_start + whole.len()).max(m.start());
        let b = a + text[m.start()..end].chars().count();
        match hits.last_mut() {
            Some(h) if h.line == line => h.ranges.push((a, b)),
            _ => hits.push(Hit { path: path.to_path_buf(), line, text: whole.to_string(), ranges: vec![(a, b)], col: a, name: false }),
        }
    }
    // Long lines (minified files): show the part around the first match.
    for h in &mut hits {
        let n = h.text.chars().count();
        if n > LINE_MAX {
            let from = h.ranges[0].0.saturating_sub(LINE_MAX / 3).min(n - LINE_MAX);
            h.text = h.text.chars().skip(from).take(LINE_MAX).collect();
            h.ranges = h.ranges.iter().filter(|r| r.0 >= from && r.1 <= from + LINE_MAX).map(|r| (r.0 - from, r.1 - from)).collect();
        }
    }
    hits
}

/// The file name of `path` as a result, when `re` matches it.
pub fn find_in_name(path: &Path, re: &Regex) -> Option<Hit> {
    let name = path.file_name()?.to_string_lossy().to_string();
    let ranges: Vec<(usize, usize)> = re
        .find_iter(&name)
        .filter(|m| m.start() < m.end())
        .map(|m| (name[..m.start()].chars().count(), name[..m.end()].chars().count()))
        .collect();
    (!ranges.is_empty()).then(|| Hit { path: path.to_path_buf(), line: 0, text: name, ranges, col: 0, name: true })
}

/// Every match of `re` in `text` as (line, column, length) in characters,
/// for the find bar of one file (not cut like [`find_in_text`]'s lines).
/// Empty matches are skipped; at most `max`.
pub fn positions(text: &str, re: &Regex, max: usize) -> Vec<(usize, usize, usize)> {
    let mut v = vec![];
    let (mut line, mut line_start, mut scanned) = (0usize, 0usize, 0usize);
    for m in re.find_iter(text) {
        if m.start() == m.end() {
            continue;
        }
        // The newlines since the previous match: the line and where it starts.
        let gap = &text.as_bytes()[scanned..m.start()];
        line += memchr::memchr_iter(b'\n', gap).count();
        if let Some(nl) = memchr::memrchr(b'\n', gap) {
            line_start = scanned + nl + 1;
        }
        scanned = m.start();
        let col = text[line_start..m.start()].chars().count();
        v.push((line, col, text[m.start()..m.end()].chars().count()));
        if v.len() >= max {
            break;
        }
    }
    v
}

/// Progress and the end of a search, for the UI.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicUsize,
    pub done: AtomicBool,
}

/// What a walk of `roots` goes into (Find in Files, Go to File): not build
/// output and the like, nor a checkout's other worktrees inside it. (A plain
/// folder that holds worktrees, picked by the person, is searched whole.)
pub fn walked(roots: &[PathBuf]) -> impl Fn(&ignore::DirEntry) -> bool + Send + Sync + 'static {
    let mut twice: Vec<PathBuf> = roots.iter().filter(|r| r.join(".git").exists()).flat_map(|r| crate::git::worktrees_inside(r)).collect();
    twice.retain(|w| !roots.contains(w));
    move |e| !(e.file_type().is_some_and(|t| t.is_dir()) && (crate::project::IGNORED_DIRS.contains(&e.file_name().to_string_lossy().as_ref()) || twice.iter().any(|w| w == e.path())))
}

/// Search `roots` (files or folders) on worker threads. Each file with
/// matches is sent to `out` (sorted by the receiver). Stops when `cancel` is
/// set or `max_lines` lines were found. `open` holds the text of files open
/// in the editor (searched instead of the disk).
pub fn search(roots: &[PathBuf], q: &Query, open: HashMap<PathBuf, String>, max_lines: usize, cancel: Arc<AtomicBool>, progress: Arc<Progress>, out: std::sync::mpsc::Sender<Vec<Hit>>) -> Result<(), String> {
    let re = q.compile()?;
    let masks = q.masks()?;
    let Some(first) = roots.first() else { return Ok(()) };
    let mut b = ignore::WalkBuilder::new(first);
    for r in &roots[1..] {
        b.add(r);
    }
    b.hidden(true).git_ignore(true).git_global(false).parents(true).require_git(false).max_filesize(Some(MAX_FILE));
    if let Some(m) = masks {
        b.overrides(m);
    }
    b.filter_entry(walked(roots));
    let found = Arc::new(AtomicUsize::new(0));
    let open = Arc::new(open);
    let names = q.names;
    b.build_parallel().run(|| {
        let (re, out, cancel, found, open, progress) = (re.clone(), out.clone(), cancel.clone(), found.clone(), open.clone(), progress.clone());
        Box::new(move |entry| {
            use ignore::WalkState;
            if cancel.load(Ordering::Relaxed) || found.load(Ordering::Relaxed) >= max_lines {
                return WalkState::Quit;
            }
            let Ok(e) = entry else { return WalkState::Continue };
            if !e.file_type().is_some_and(|t| t.is_file()) {
                return WalkState::Continue;
            }
            let path = e.path();
            progress.files.fetch_add(1, Ordering::Relaxed);
            // The name first: a binary or non-UTF-8 file is still found by it.
            let named = if names { find_in_name(path, &re) } else { None };
            let text = match open.get(path) {
                Some(t) => Some(t.clone()),
                None => match std::fs::read(path) {
                    // Binary (a NUL in the first 8 KB) or not UTF-8: no lines.
                    Ok(b) if !b[..b.len().min(8192)].contains(&0) => String::from_utf8(b).ok(),
                    _ => None,
                },
            };
            let hits: Vec<Hit> = named.into_iter().chain(text.map(|t| find_in_text(path, &t, &re)).unwrap_or_default()).collect();
            if !hits.is_empty() {
                found.fetch_add(hits.len(), Ordering::Relaxed);
                if out.send(hits).is_err() {
                    return WalkState::Quit;
                }
            }
            WalkState::Continue
        })
    });
    progress.done.store(true, Ordering::Relaxed);
    Ok(())
}

/// `text` with every match of `q` replaced: (new text, replacements). In
/// regex mode `$1` / `${name}` in `with` are the groups; otherwise `with` is
/// taken literally.
pub fn replace_all(text: &str, q: &Query, with: &str) -> Result<(String, usize), String> {
    let re = q.compile()?;
    let n = re.find_iter(text).filter(|m| m.start() != m.end()).count();
    let s = if q.regex { re.replace_all(text, with) } else { re.replace_all(text, regex::NoExpand(with)) };
    Ok((s.into_owned(), n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str) -> Query {
        Query { text: text.into(), ..Default::default() }
    }

    #[test]
    fn lines_columns_and_options() {
        let p = Path::new("a.rs");
        let t = "let total = 0;\nfor x in xs {\n  total += x; // TOTAL\n}\n";
        let h = find_in_text(p, t, &q("total").compile().unwrap());
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].line, h[0].col), (0, 4));
        assert_eq!(h[1].ranges, vec![(2, 7), (17, 22)], "case-insensitive by default");
        let h = find_in_text(p, t, &Query { case: true, ..q("total") }.compile().unwrap());
        assert_eq!(h[1].ranges, vec![(2, 7)]);
        let h = find_in_text(p, "subtotal total", &Query { words: true, ..q("total") }.compile().unwrap());
        assert_eq!(h[0].ranges, vec![(9, 14)]);
        let h = find_in_text(p, "a1 b22 c333", &Query { regex: true, ..q(r"[a-z]\d{2,}") }.compile().unwrap());
        assert_eq!(h[0].ranges, vec![(3, 6), (7, 11)]);
        assert!(Query { regex: true, ..q("(") }.compile().is_err());
        // Characters, not bytes.
        let h = find_in_text(p, "giá trị = 1", &q("trị").compile().unwrap());
        assert_eq!(h[0].ranges, vec![(4, 7)]);
        // Literal text with regex characters.
        assert_eq!(find_in_text(p, "a.b axb", &q("a.b").compile().unwrap())[0].ranges, vec![(0, 3)]);
    }

    #[test]
    fn positions_in_a_file() {
        let t = "ab ab\nxx ab\n\nabab";
        assert_eq!(positions(t, &q("ab").compile().unwrap(), 100), vec![(0, 0, 2), (0, 3, 2), (1, 3, 2), (3, 0, 2), (3, 2, 2)]);
        assert_eq!(positions("é ab", &q("ab").compile().unwrap(), 100), vec![(0, 2, 2)], "columns in characters");
        assert_eq!(positions(t, &q("ab").compile().unwrap(), 2).len(), 2);
    }

    #[test]
    fn replace_literal_and_with_groups() {
        assert_eq!(replace_all("$a $a", &q("$a"), "$b").unwrap(), ("$b $b".into(), 2));
        let r = Query { regex: true, case: true, ..q(r"get(\w+)\(\)") };
        assert_eq!(replace_all("getName() getAge()", &r, "${1}_()").unwrap(), ("Name_() Age_()".into(), 2));
    }

    #[test]
    fn a_project_is_searched_like_ripgrep() {
        let d = std::env::temp_dir().join(format!("kw-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (p, t) in [("src/a.rs", "fn needle() {}\n"), ("src/b.java", "// needle\nclass B {}\n"), ("target/x.rs", "needle"), ("node_modules/m.js", "needle"), ("logs/app.log", "needle"), ("bin.dat", "needle\0\0"), (".hidden/h.rs", "needle")] {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        std::fs::write(d.join(".gitignore"), "logs/\n").unwrap();
        let run = |q: Query, open: HashMap<PathBuf, String>| {
            let (tx, rx) = std::sync::mpsc::channel();
            search(std::slice::from_ref(&d), &q, open, 1000, Arc::new(AtomicBool::new(false)), Arc::new(Progress::default()), tx).unwrap();
            let mut v: Vec<String> = rx.iter().flatten().map(|h| h.path.strip_prefix(&d).unwrap().display().to_string()).collect();
            v.sort();
            v
        };
        assert_eq!(run(q("needle"), HashMap::new()), ["src/a.rs", "src/b.java"]);
        assert_eq!(run(Query { mask: "*.java".into(), ..q("needle") }, HashMap::new()), ["src/b.java"]);
        assert_eq!(run(Query { mask: "!*.java".into(), ..q("needle") }, HashMap::new()), ["src/a.rs"]);
        // A file found by its name (Find in Files), even with no line matching.
        std::fs::write(d.join("src/walkthrough-dona.md"), "# notes\n").unwrap();
        assert_eq!(run(q("walkthrough-dona"), HashMap::new()), Vec::<String>::new(), "names are not searched unless asked");
        assert_eq!(run(Query { names: true, ..q("walkthrough-dona") }, HashMap::new()), ["src/walkthrough-dona.md"]);
        let h = find_in_name(Path::new("x/Walkthrough-Dona.md"), &q("dona").compile().unwrap()).unwrap();
        assert!(h.name && h.text == "Walkthrough-Dona.md" && h.ranges == [(12, 16)]);
        // An open, edited file: its text in the editor.
        let open = HashMap::from([(d.join("src/a.rs"), "fn other() {}\n".to_string())]);
        assert_eq!(run(q("needle"), open), ["src/b.java"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Purpose: W4 — a worktree of the project inside its folder is not
    /// searched with it (each match came twice, and Replace in Files changed
    /// both checkouts). Input: git's `nested_checkouts`; its worktrees
    /// themselves as the root. Expected: the project's own file, the
    /// submodule's and the other repository's (its worktree too: not this
    /// repository's), not wt/feat's; as the root, a worktree is searched.
    #[test]
    fn a_worktree_inside_the_project_is_not_searched_with_it() {
        let root = crate::git::tests::nested_checkouts("find");
        let run = |top: &Path| {
            let (tx, rx) = std::sync::mpsc::channel();
            search(&[top.to_path_buf()], &q("def total"), HashMap::new(), 1000, Arc::new(AtomicBool::new(false)), Arc::new(Progress::default()), tx).unwrap();
            let mut v: Vec<String> = rx.iter().flatten().map(|h| h.path.strip_prefix(top).unwrap().to_string_lossy().replace('\\', "/")).collect();
            v.sort();
            v
        };
        assert_eq!(run(&root), ["sub/total.py", "total.py", "vendor/lib-wt/total.py", "vendor/lib/total.py"]);
        assert_eq!(run(&root.join("wt/feat")), ["total.py"], "opened itself, it is searched");
        assert_eq!(run(&root.join(".claude/worktrees/x")), ["total.py"]);
        assert_eq!(run(&root.join("wt")), ["feat/total.py"], "the folder that holds it, asked for by name");
        let _ = std::fs::remove_dir_all(root.parent().unwrap());
    }
}
