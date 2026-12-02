//! Git history through the `git` command line (no library, any repository
//! git itself understands): file history (following renames), blame
//! (annotate — with the editor's unsaved text), the history of a line range
//! (`git log -L`), a file at a revision, and a commit's diff of one file.
//!
//! Everything runs `git -C <repo>`; outputs are machine formats (`--porcelain`,
//! `%x1f`-separated fields), never the human ones.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub author: String,
    pub email: String,
    /// ISO 8601 (`2026-11-27T08:40:12+07:00`).
    pub date: String,
    pub subject: String,
    /// The file's path in that commit (it may have been renamed since).
    pub path: Option<String>,
    /// `git log -L`: the patch of the selected lines in that commit.
    pub patch: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlameLine {
    /// 1-based line in the current text.
    pub line: u32,
    pub hash: String,
    pub author: String,
    /// Unix seconds.
    pub time: i64,
    pub summary: String,
    /// The line is not committed yet (`0000000…`).
    pub uncommitted: bool,
}

fn git(repo: &Path, args: &[&str], stdin: Option<&str>) -> Result<String, String> {
    let mut cmd = studio_sys::process::command("git");
    cmd.arg("-C").arg(repo).args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    // No pager, no colours, stable English messages.
    cmd.env("GIT_PAGER", "cat").env("LC_ALL", "C").env("GIT_TERMINAL_PROMPT", "0");
    let mut child = cmd.spawn().map_err(|e| format!("git: {e} (is git installed?)"))?;
    if let (Some(input), Some(mut w)) = (stdin, child.stdin.take()) {
        let input = input.to_string();
        std::thread::spawn(move || {
            let _ = w.write_all(input.as_bytes());
        });
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The repository containing `path` (its top-level folder).
pub fn root(path: &Path) -> Option<PathBuf> {
    root_why(path).ok()
}

/// The repository containing `path`, or why there is none — git's own
/// words: "not a git repository", or "detected dubious ownership" (a folder
/// another Windows account created; git refuses it until it is trusted).
pub fn root_why(path: &Path) -> Result<PathBuf, String> {
    let dir = if path.is_dir() { path } else { path.parent().ok_or("no folder")? };
    let top = git(dir, &["rev-parse", "--show-toplevel"], None)?;
    let top = PathBuf::from(top.trim());
    if top.as_os_str().is_empty() { Err("git gave no repository folder".into()) } else { Ok(top) }
}

/// `path` relative to the repository, with `/` separators (what git wants).
fn rel(repo: &Path, path: &Path) -> String {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let r = canon(path);
    let base = canon(repo);
    r.strip_prefix(&base).unwrap_or(&r).to_string_lossy().replace('\\', "/")
}

const SEP: char = '\u{1f}';
const FMT: &str = "--format=%x1e%H%x1f%h%x1f%an%x1f%ae%x1f%aI%x1f%s";

fn parse_log(out: &str, with_patch: bool) -> Vec<Commit> {
    out.split('\u{1e}')
        .filter(|r| !r.trim().is_empty())
        .filter_map(|rec| {
            let (head, rest) = rec.split_once('\n').unwrap_or((rec, ""));
            let f: Vec<&str> = head.split(SEP).collect();
            if f.len() < 6 {
                return None;
            }
            let mut c = Commit { hash: f[0].into(), short: f[1].into(), author: f[2].into(), email: f[3].into(), date: f[4].into(), subject: f[5].into(), ..Default::default() };
            // --name-status / --name-only after the header: the path in that commit.
            for l in rest.lines() {
                let t = l.trim();
                if t.is_empty() {
                    continue;
                }
                if with_patch {
                    break;
                }
                let name = t.rsplit('\t').next().unwrap_or(t);
                c.path = Some(name.to_string());
                break;
            }
            if with_patch {
                c.patch = rest.trim_start_matches('\n').to_string();
            }
            Some(c)
        })
        .collect()
}

/// Commits that changed `file` (renames followed) or anything in a folder,
/// newest first.
pub fn file_log(file: &Path, max: usize) -> Result<Vec<Commit>, String> {
    let repo = root(file).ok_or("not in a Git repository")?;
    let n = format!("-n{max}");
    let r = rel(&repo, file);
    let r = if r.is_empty() { ".".to_string() } else { r };
    let mut args = vec!["log", "--name-only", &n, FMT];
    if file.is_file() {
        args.insert(1, "--follow");
    }
    args.extend(["--", &r]);
    let out = git(&repo, &args, None)?;
    let mut v = parse_log(&out, false);
    if !file.is_file() {
        // A folder: the commit diff is filtered by the folder, not by one file in it.
        for c in &mut v {
            c.path = Some(r.clone());
        }
    }
    Ok(v)
}

/// `file` relative to its repository (git's spelling).
pub fn relative(repo: &Path, file: &Path) -> String {
    rel(repo, file)
}

/// Commits that changed lines `from..=to` (1-based) of `file`, with the
/// patch of those lines in each.
pub fn line_log(file: &Path, from: u32, to: u32, max: usize) -> Result<Vec<Commit>, String> {
    let repo = root(file).ok_or("not in a Git repository")?;
    let range = format!("-L{from},{to}:{}", rel(&repo, file));
    let n = format!("-n{max}");
    let out = git(&repo, &["log", &n, FMT, &range], None)?;
    Ok(parse_log(&out, true))
}

/// Who last changed each line. `contents`: the editor's text (unsaved edits
/// show as not committed), else the file on disk.
pub fn blame(file: &Path, contents: Option<&str>) -> Result<Vec<BlameLine>, String> {
    let repo = root(file).ok_or("not in a Git repository")?;
    let r = rel(&repo, file);
    let out = match contents {
        Some(c) => git(&repo, &["blame", "--porcelain", "--contents", "-", "--", &r], Some(c))?,
        None => git(&repo, &["blame", "--porcelain", "--", &r], None)?,
    };
    // Porcelain: a header per line "<hash> <orig> <final> [<n>]", commit
    // details the first time a hash appears, then "\t<line text>".
    let mut info: std::collections::HashMap<String, (String, i64, String)> = std::collections::HashMap::new();
    let mut out_lines = vec![];
    let mut cur: Option<(String, u32)> = None;
    let mut fields = (String::new(), 0i64, String::new());
    for l in out.lines() {
        if let Some(text) = l.strip_prefix('\t') {
            let _ = text;
            if let Some((hash, line)) = cur.take() {
                let e = info.entry(hash.clone()).or_insert_with(|| fields.clone()).clone();
                let uncommitted = hash.chars().all(|c| c == '0');
                out_lines.push(BlameLine { line, uncommitted, author: if uncommitted { "You".into() } else { e.0 }, time: e.1, summary: if uncommitted { "Not committed yet".into() } else { e.2 }, hash });
            }
            continue;
        }
        let mut parts = l.split(' ');
        let first = parts.next().unwrap_or("");
        if first.len() == 40 && first.chars().all(|c| c.is_ascii_hexdigit()) {
            let fin = parts.nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
            if let Some(e) = info.get(first) {
                fields = e.clone();
            } else {
                fields = (String::new(), 0, String::new());
            }
            cur = Some((first.to_string(), fin));
        } else if let Some(v) = l.strip_prefix("author ") {
            fields.0 = v.to_string();
        } else if let Some(v) = l.strip_prefix("author-time ") {
            fields.1 = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = l.strip_prefix("summary ") {
            fields.2 = v.to_string();
            if let Some((h, _)) = &cur {
                info.insert(h.clone(), fields.clone());
            }
        }
    }
    Ok(out_lines)
}

/// The file's text at a revision (`path` as it was named in that commit).
pub fn show(repo: &Path, rev: &str, path: &str) -> Result<String, String> {
    git(repo, &["show", &format!("{rev}:{path}")], None)
}

/// The patch of one file in one commit (against its first parent).
pub fn commit_diff(repo: &Path, rev: &str, path: &str) -> Result<String, String> {
    let out = git(repo, &["show", "--format=", "-M", rev, "--", path], None)?;
    // A rename: git shows nothing under the new path alone — ask without the path filter.
    if out.trim().is_empty() {
        return git(repo, &["show", "--format=", "-M", "--stat", "-p", rev], None);
    }
    Ok(out)
}

/// The full commit message and stats.
pub fn commit_details(repo: &Path, rev: &str) -> Result<String, String> {
    git(repo, &["show", "--stat", "--format=commit %H%nAuthor: %an <%ae>%nDate:   %aI%n%n%B", rev], None)
}

/// "3 days ago"-style age of a unix time.
pub fn age(time: i64, now: i64) -> String {
    let d = (now - time).max(0);
    match d {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", d / 60),
        3600..=86_399 => format!("{} h ago", d / 3600),
        86_400..=2_591_999 => format!("{} days ago", d / 86_400),
        2_592_000..=31_535_999 => format!("{} months ago", d / 2_592_000),
        _ => format!("{} years ago", d / 31_536_000),
    }
}

/// `2026-11-27T08:40:12+07:00` → `2026-11-27 08:40`.
pub fn short_date(iso: &str) -> String {
    iso.get(..16).map(|s| s.replace('T', " ")).unwrap_or_else(|| iso.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(dir: &Path, args: &[&str]) {
        let st = studio_sys::process::command("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Lan")
            .env("GIT_AUTHOR_EMAIL", "lan@example.com")
            .env("GIT_COMMITTER_NAME", "Lan")
            .env("GIT_COMMITTER_EMAIL", "lan@example.com")
            .output()
            .unwrap();
        assert!(st.status.success(), "{args:?}: {}", String::from_utf8_lossy(&st.stderr));
    }

    #[test]
    fn history_blame_and_line_history() {
        let dir = std::env::temp_dir().join(format!("kw-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        run(&dir, &["init", "-q", "-b", "main"]);
        let f = dir.join("a.sql");
        std::fs::write(&f, "SELECT 1;\nSELECT 2;\nSELECT 3;\n").unwrap();
        run(&dir, &["add", "."]);
        run(&dir, &["commit", "-q", "-m", "first"]);
        std::fs::write(&f, "SELECT 1;\nSELECT 22;\nSELECT 3;\n").unwrap();
        run(&dir, &["commit", "-q", "-am", "change line 2"]);
        // A rename is followed.
        run(&dir, &["mv", "a.sql", "b.sql"]);
        run(&dir, &["commit", "-q", "-m", "rename"]);
        let b = dir.join("b.sql");
        assert_eq!(root(&b).unwrap().canonicalize().unwrap(), dir.canonicalize().unwrap());
        let log = file_log(&b, 50).unwrap();
        assert_eq!(log.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["rename", "change line 2", "first"]);
        assert_eq!(log[2].path.as_deref(), Some("a.sql"), "old name in the old commit");
        assert_eq!(log[0].author, "Lan");
        assert_eq!(show(&dir, &log[2].hash, "a.sql").unwrap(), "SELECT 1;\nSELECT 2;\nSELECT 3;\n");
        assert!(commit_diff(&dir, &log[1].hash, "a.sql").unwrap().contains("+SELECT 22;"));
        // Blame with an unsaved edit on line 3.
        let bl = blame(&b, Some("SELECT 1;\nSELECT 22;\nSELECT 333;\n")).unwrap();
        assert_eq!(bl.len(), 3);
        assert_eq!(bl[0].summary, "first");
        assert_eq!(bl[1].summary, "change line 2");
        assert!(bl[2].uncommitted && bl[2].summary == "Not committed yet");
        // History of line 2 only.
        let lines = line_log(&b, 2, 2, 50).unwrap();
        assert_eq!(lines.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["change line 2", "first"]);
        assert!(lines[0].patch.contains("+SELECT 22;"), "{}", lines[0].patch);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ages() {
        assert_eq!(age(0, 3 * 86_400 + 5), "3 days ago");
        assert_eq!(short_date("2026-11-27T08:40:12+07:00"), "2026-11-27 08:40");
    }
}
