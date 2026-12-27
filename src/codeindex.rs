//! The project's code index: symbols, who uses them, and text search —
//! `.kernway/index/code.db` (SQLite, git-ignored), kept up to date by itself.
//!
//! Agents spent many rounds of grep + reading files to learn where something
//! is and what calls it. The index answers that in one call:
//!
//! * `search`: ranked text search (SQLite FTS5, BM25) over code and docs —
//!   the "RAG" part, offline, no model needed;
//! * `symbols`: declarations by name (classes, functions, methods…);
//! * `explore`: a symbol's source, the places that use it (and the function
//!   each use is in), and the project's symbols it uses itself.
//!
//! Symbols come from kernway's built-in outline parser (kernway-lang's
//! `.kwl` files: from its own compiler, `kwl lsp` — [`kwl`]), uses from the
//! names in each line outside comments and strings ([`code`]): fast and
//! language-agnostic, matched by name (a language server makes it exact
//! later). Indexing is incremental: only
//! files whose modification time changed are read again.

use crate::highlight::Lang;

#[path = "codeindex_kwl.rs"]
pub mod kwl;
#[path = "codeindex_code.rs"]
mod code;
use kernway_orm_sql::{Param, SqlConn, Value};
use kernway_orm_sqlite::{SqliteConfig, SqliteConn};
use serde_json::{Value as J, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Files larger than this are not indexed (generated code, bundles, data).
const MAX_FILE: u64 = 512 * 1024;
/// The index's layout (`PRAGMA user_version`); another one is rebuilt.
/// 2: files by number in `refs` / `chunk_lines`, contentless chunks.
/// 3: no `refs` for the words of comments and strings.
const SCHEMA: i64 = 3;
/// At most this many users of a symbol are listed.
const USERS: usize = 60;
/// Lines per search chunk (with an overlap so a match is not cut in two).
const CHUNK: usize = 40;
const OVERLAP: usize = 8;

/// Opening a project with more files than this does not index it at once
/// (a home folder or a huge monorepo opened by mistake would take minutes of
/// CPU); it is built when an agent first asks, or when the person clicks
/// the status bar item.
pub const AUTO_MAX_FILES: usize = 50_000;

/// What the index of a project is doing, for the status bar.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    /// Looking at what changed on disk.
    Scanning,
    /// Reading changed files: `done` of `total`.
    Indexing { done: usize, total: usize },
    Ready { files: i64, symbols: i64 },
    /// Not built on opening: more than [`AUTO_MAX_FILES`] files.
    TooBig,
    Failed(String),
}

static STATE: std::sync::Mutex<Option<(PathBuf, Progress)>> = std::sync::Mutex::new(None);

fn set(root: &Path, p: Progress) {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some((root.to_path_buf(), p));
}

/// The index state of `root` (None: nothing known yet, or another project's).
pub fn progress(root: &Path) -> Option<Progress> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|(r, _)| r == root).map(|(_, p)| p.clone())
}

static NOTE: std::sync::Mutex<Option<HashMap<PathBuf, String>>> = std::sync::Mutex::new(None);

/// What the index of `root` could not do as well as it should, after its
/// last update (now: `.kwl` files read by name only, `kwl` missing).
pub fn note(root: &Path) -> Option<String> {
    NOTE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(root).cloned())
}

fn set_note(root: &Path, n: Option<String>) {
    let mut g = NOTE.lock().unwrap_or_else(|e| e.into_inner());
    let m = g.get_or_insert_with(HashMap::new);
    match n {
        Some(n) => m.insert(root.to_path_buf(), n),
        None => m.remove(root),
    };
}

fn block_on<F: std::future::Future>(f: F) -> Result<F::Output, String> {
    crate::db::block_on(f)
}

fn db_err(e: impl std::fmt::Display) -> String {
    format!("code index: {e}")
}

/// `<project>/.kernway/index/` (git-ignored with the rest of kernway's state).
pub fn dir(root: &Path) -> PathBuf {
    root.join(crate::workspace::DIR).join("index")
}

/// Languages whose declarations the outline parser reads.
fn has_symbols(l: Lang) -> bool {
    matches!(l, Lang::Java | Lang::Rust | Lang::Go | Lang::Swift | Lang::C | Lang::JavaScript | Lang::TypeScript | Lang::Python | Lang::Kotlin | Lang::CSharp | Lang::Shell | Lang::Sql)
}

/// Files worth searching: code in any language (kernway's own or the
/// index's table, [`crate::langs`]), and the docs and configuration next to it.
fn searchable(l: Lang, p: &Path) -> bool {
    has_symbols(l)
        // kernway-lang: its own symbols ([`kwl`]), searched like any code.
        || l == Lang::Kernway
        || matches!(l, Lang::Markdown | Lang::Yaml | Lang::Toml | Lang::Properties | Lang::Xml | Lang::Http | Lang::Css | Lang::Scss | Lang::Asm | Lang::Json)
        || table_style(p).is_some()
        || p.extension().is_some_and(|e| e == "txt" || e == "rst" || e == "adoc")
        // Files named for what they are: Dockerfile, Makefile, Jenkinsfile, Rakefile…
        || p.file_name().and_then(|n| n.to_str()).is_some_and(|n| matches!(n, "Dockerfile" | "Containerfile" | "Makefile" | "Jenkinsfile" | "Rakefile" | "Gemfile" | "Vagrantfile" | "Procfile" | "Brewfile"))
}

/// The table language of a file (by extension, or by name: Rakefile is Ruby…).
fn table_style(p: &Path) -> Option<&'static crate::langs::Style> {
    let by_name = match p.file_name().and_then(|n| n.to_str()).unwrap_or("") {
        "Rakefile" | "Gemfile" | "Vagrantfile" | "Brewfile" => Some("rb"),
        "Jenkinsfile" => Some("groovy"),
        "CMakeLists.txt" => Some("cmake"),
        _ => None,
    };
    by_name.or_else(|| p.extension().and_then(|e| e.to_str())).and_then(crate::langs::style)
}

/// The names in a line of code (identifiers of 3+ characters).
fn names(line: &str) -> impl Iterator<Item = &str> {
    line.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| w.len() >= 3 && !w.starts_with(|c: char| c.is_ascii_digit()))
}

pub struct Index {
    conn: SqliteConn,
    root: PathBuf,
    /// Linked folders indexed with the project (`.kernway/workspace.json`, the
    /// person's own file — paths of their machine stay out of Git:
    /// `"index": { "also": ["../other-repo"] }`), as written there: their
    /// files are stored as `../other-repo/src/x.rs`, a path from the project
    /// that opens as it is.
    also: Vec<String>,
    /// The `kwl` program for kernway-lang files: None = look it up
    /// ([`kwl::Kwl::found_in`]); a test sets its own (`Some(None)`: absent).
    kwl_bin: Option<Option<PathBuf>>,
}

/// The linked folders of `root` that exist.
pub fn linked(root: &Path) -> Vec<String> {
    let cfg = crate::workspace::ProjectDir::new(root).read(crate::workspace::WORKSPACE).unwrap_or_default();
    cfg["index"]["also"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .map(|a| a.trim().trim_end_matches(['/', '\\']).replace('\\', "/"))
        .filter(|a| !a.is_empty() && a != "." && root.join(a).is_dir())
        .collect()
}

/// Set the linked folders of `root` (`index.also` in the personal
/// `.kernway/workspace.json`; the rest of `index` is kept).
pub fn set_linked(root: &Path, also: &[String]) -> std::io::Result<()> {
    let dir = crate::workspace::ProjectDir::new(root);
    let mut index = dir.get_key(crate::workspace::WORKSPACE, "index").filter(|v| v.is_object()).unwrap_or_else(|| serde_json::json!({}));
    index["also"] = serde_json::json!(also);
    dir.set_key(crate::workspace::WORKSPACE, "index", index)
}

/// A folder outside the project that the project's own files point at — a
/// path dependency, so its code is called from here: worth indexing too.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    /// As it would be linked: from the project (`../kernway`).
    pub path: String,
    /// Where it was found (`Cargo.toml: path dependency`).
    pub why: String,
}

/// `to` as a path from `root` (`../kernway`), both absolute.
pub fn rel_from(root: &Path, to: &Path) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (root.components().collect(), to.components().collect());
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = std::iter::repeat_n("..".to_string(), a.len() - common).collect();
    parts.extend(b[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned()));
    if parts.is_empty() { ".".into() } else { parts.join("/") }
}

/// Path dependencies of a project that lead out of it: Cargo `path = "…"`,
/// npm `file:` / `link:`, Go `replace … => ../x`, Gradle `includeBuild`,
/// .NET `ProjectReference`. Each is given as the repository holding it (the
/// folder with `.git` above it, else the folder itself); the folders already
/// linked and those the person said no to (`index.ignore`) are left out.
pub fn suggest_links(root: &Path) -> Vec<Suggestion> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut out: Vec<Suggestion> = vec![];
    let linked: Vec<PathBuf> = linked(&root).iter().filter_map(|l| root.join(l).canonicalize().ok()).collect();
    let ignored: Vec<String> = crate::workspace::ProjectDir::new(&root).get_key(crate::workspace::WORKSPACE, "index").map(|i| i["ignore"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    // The manifests: at the root and one or two levels down (workspace members).
    let mut manifests = vec![];
    let mut dirs = vec![(root.clone(), 0)];
    while let Some((d, depth)) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().to_string();
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth < 2 && !n.starts_with('.') && !matches!(n.as_str(), "target" | "node_modules" | "build" | "dist" | "vendor" | "out" | "bin" | "obj") {
                    dirs.push((p, depth + 1));
                }
            } else if matches!(n.as_str(), "Cargo.toml" | "package.json" | "go.mod" | "settings.gradle" | "settings.gradle.kts" | "pyproject.toml") || n.ends_with(".csproj") || n.ends_with(".fsproj") {
                manifests.push(p);
            }
        }
    }
    manifests.sort();
    for m in manifests {
        let Ok(text) = std::fs::read_to_string(&m) else { continue };
        let name = m.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let base = m.parent().unwrap_or(&root).to_path_buf();
        let mut found: Vec<String> = vec![];
        // Quoted text after a marker, on each line: path = "x", file:x, includeBuild("x")…
        let quoted_after = |line: &str, marker: &str| -> Option<String> {
            let rest = &line[line.find(marker)? + marker.len()..];
            let rest = rest.trim_start_matches([' ', '=', '(', ':']);
            let q = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
            Some(rest[1..].split(q).next()?.to_string())
        };
        for line in text.lines() {
            let l = line.trim();
            match name.as_str() {
                "Cargo.toml" | "pyproject.toml" => found.extend(quoted_after(l, "path")),
                "package.json" => {
                    for pre in ["\"file:", "\"link:"] {
                        if let Some(i) = l.find(pre) {
                            found.extend(l[i + pre.len()..].split('"').next().map(String::from));
                        }
                    }
                }
                "go.mod" => {
                    if let Some((_, to)) = l.split_once("=>") {
                        let to = to.split_whitespace().next().unwrap_or("");
                        if to.starts_with('.') || to.starts_with('/') {
                            found.push(to.to_string());
                        }
                    }
                }
                n if n.starts_with("settings.gradle") => found.extend(quoted_after(l, "includeBuild")),
                _ => {
                    // .csproj: <ProjectReference Include="..\\x\\x.csproj" />
                    if l.contains("ProjectReference") {
                        found.extend(quoted_after(l, "Include").map(|p| p.replace('\\', "/")).and_then(|p| Path::new(&p).parent().map(|d| d.display().to_string())));
                    }
                }
            }
        }
        for f in found {
            let Ok(dir) = base.join(&f).canonicalize() else { continue };
            let dir = if dir.is_file() { dir.parent().map(Path::to_path_buf).unwrap_or(dir) } else { dir };
            if dir.starts_with(&root) || !dir.is_dir() {
                continue;
            }
            // The repository it is in: what one would open (and index) as a whole.
            let repo = dir.ancestors().find(|a| a.join(".git").exists() && !root.starts_with(a)).map(Path::to_path_buf).unwrap_or(dir);
            if linked.iter().any(|l| repo.starts_with(l)) {
                continue;
            }
            let path = rel_from(&root, &repo);
            if ignored.contains(&path) || out.iter().any(|s| s.path == path) {
                continue;
            }
            let at = rel_from(&root, &m);
            out.push(Suggestion { path, why: format!("{at}: path dependency {f}") });
        }
    }
    out
}

/// The person said no to a suggested folder: not suggested again.
pub fn ignore_suggestion(root: &Path, path: &str) -> std::io::Result<()> {
    let dir = crate::workspace::ProjectDir::new(root);
    let mut index = dir.get_key(crate::workspace::WORKSPACE, "index").filter(|v| v.is_object()).unwrap_or_else(|| serde_json::json!({}));
    let mut ignore: Vec<String> = index["ignore"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    if !ignore.iter().any(|i| i == path) {
        ignore.push(path.to_string());
    }
    index["ignore"] = serde_json::json!(ignore);
    dir.set_key(crate::workspace::WORKSPACE, "index", index)
}

/// What a (re)build did.
#[derive(Debug, Default)]
pub struct Stats {
    pub files: usize,
    pub read: usize,
    pub removed: usize,
    pub symbols: usize,
    /// kernway-lang files whose declarations `kwl lsp` gave / the fallback read.
    pub kwl_exact: usize,
    pub kwl_generic: usize,
    /// Why `kwl` was not used for some of them.
    pub kwl_why_not: Option<String>,
}

impl Index {
    /// Open (or create) the project's index.
    pub fn open(root: &Path) -> Result<Self, String> {
        let d = dir(root);
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        // The index is built on opening any project: it must not make a clean
        // repository dirty. Its folder ignores itself whole (`*` covers this
        // .gitignore too), so `.kernway/` with only the index in it shows
        // nothing in `git status`; the rest of `.kernway/` (and its own
        // .gitignore) comes only when kernway writes a setting there.
        let gi = d.join(".gitignore");
        if !gi.exists() {
            let _ = std::fs::write(&gi, "# Written by kernway: the code index, rebuilt from the code.\n*\n");
        }
        let cfg = SqliteConfig::file(d.join("code.db")).pragma("journal_mode", "wal").pragma("synchronous", "normal").pragma("busy_timeout", "15000");
        let mut conn = block_on(SqliteConn::open(&cfg))?.map_err(db_err)?;
        // An index of an older layout is dropped and built again (seconds):
        // it is only ever derived from the code.
        let version = block_on(conn.query_rows("PRAGMA user_version", &[]))?.map_err(db_err)?.get(0, "user_version").and_then(int).unwrap_or(0);
        if version != SCHEMA {
            for t in ["files", "symbols", "refs", "chunks", "chunk_lines", "passages"] {
                block_on(conn.execute(&format!("DROP TABLE IF EXISTS {t}"), &[]))?.map_err(db_err)?;
            }
            // Give the dropped pages back to the disk.
            block_on(conn.execute("VACUUM", &[]))?.map_err(db_err)?;
            block_on(conn.execute(&format!("PRAGMA user_version = {SCHEMA}"), &[]))?.map_err(db_err)?;
        }
        let schema = [
            // Each file once, by number: the half-million uses of a large
            // project point at it by that number, not by its path again
            // (the path in every row was 60% of a 100 MB index).
            "CREATE TABLE IF NOT EXISTS files (id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, mtime INTEGER NOT NULL, lang TEXT NOT NULL)",
            "CREATE TABLE IF NOT EXISTS symbols (path TEXT NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL, line INTEGER NOT NULL, end_line INTEGER NOT NULL, depth INTEGER NOT NULL)",
            "CREATE INDEX IF NOT EXISTS symbols_name ON symbols (name)",
            "CREATE INDEX IF NOT EXISTS symbols_path ON symbols (path)",
            "CREATE TABLE IF NOT EXISTS refs (file INTEGER NOT NULL, line INTEGER NOT NULL, name TEXT NOT NULL)",
            "CREATE INDEX IF NOT EXISTS refs_name ON refs (name)",
            "CREATE INDEX IF NOT EXISTS refs_file ON refs (file, line)",
            // The words of 40-line chunks, without a copy of their text
            // (contentless: the files are on disk; a hit's snippet is read
            // from there). Where each chunk is: `chunk_lines`, same id.
            "CREATE VIRTUAL TABLE IF NOT EXISTS chunks USING fts5 (body, content = '', contentless_delete = 1, tokenize = 'unicode61')",
            "CREATE TABLE IF NOT EXISTS chunk_lines (id INTEGER PRIMARY KEY, file INTEGER NOT NULL, start INTEGER NOT NULL, end_line INTEGER NOT NULL)",
            "CREATE INDEX IF NOT EXISTS chunk_lines_file ON chunk_lines (file)",
            // Docs and comments, each with the symbol it describes: a search
            // hit on one is checked against the code (`check_claims`).
            "CREATE TABLE IF NOT EXISTS passages (id INTEGER PRIMARY KEY, path TEXT NOT NULL, kind TEXT NOT NULL, line INTEGER NOT NULL, end_line INTEGER NOT NULL, symbol TEXT, body TEXT NOT NULL)",
            "CREATE INDEX IF NOT EXISTS passages_path ON passages (path)",
        ];
        for s in schema {
            block_on(conn.execute(s, &[]))?.map_err(db_err)?;
        }
        Ok(Self { conn, root: root.to_path_buf(), also: linked(root), kwl_bin: None })
    }

    /// Use this `kwl` (None: none, the generic fallback) instead of looking it up.
    #[cfg(test)]
    fn set_kwl(&mut self, bin: Option<PathBuf>) {
        self.kwl_bin = Some(bin);
    }

    fn kwl_bin(&self) -> Option<PathBuf> {
        self.kwl_bin.clone().unwrap_or_else(|| kwl::Kwl::found_in(&self.root))
    }

    fn rows(&mut self, sql: &str, params: &[Param]) -> Result<kernway_orm_sql::Rows, String> {
        block_on(self.conn.query_rows(sql, params))?.map_err(db_err)
    }

    fn exec(&mut self, sql: &str, params: &[Param]) -> Result<u64, String> {
        block_on(self.conn.execute(sql, params))?.map_err(db_err)
    }

    /// Bring the index up to date: read new and changed files, drop deleted ones.
    pub fn update(&mut self) -> Result<Stats, String> {
        self.update_within(usize::MAX).map(|s| s.unwrap_or_default())
    }

    /// [`Self::update`], unless the project has more than `limit` files to
    /// index: then nothing is done (None) and the state says [`Progress::TooBig`].
    pub fn update_within(&mut self, limit: usize) -> Result<Option<Stats>, String> {
        // One update at a time (opening the project, opening the agent and an
        // agent's question can come together): the next one waits, then finds
        // little left to read — no file is read twice, no write is refused.
        static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _turn = ONE.lock().unwrap_or_else(|e| e.into_inner());
        set(&self.root, Progress::Scanning);
        let r = self.update_inner(limit);
        match &r {
            Ok(Some(_)) => {
                let c = self.counts().unwrap_or_default();
                set(&self.root, Progress::Ready { files: c["files"].as_i64().unwrap_or(0), symbols: c["symbols"].as_i64().unwrap_or(0) });
            }
            Ok(None) => set(&self.root, Progress::TooBig),
            Err(e) => set(&self.root, Progress::Failed(e.clone())),
        }
        r
    }

    fn update_inner(&mut self, limit: usize) -> Result<Option<Stats>, String> {
        let mut stats = Stats::default();
        // What is indexed now: path → mtime.
        let mut known: HashMap<String, i64> = {
            let r = self.rows("SELECT path, mtime FROM files", &[])?;
            (0..r.rows.len()).filter_map(|i| Some((text(r.get(i, "path")?)?, int(r.get(i, "mtime")?)?))).collect()
        };
        // `.kwl` files read by name only while `kwl` was missing: read again
        // now that it is there — not those this `kwl` already failed on
        // (each code_search would start it again, and wait).
        if let Some(bin) = self.kwl_bin() {
            let fails = kwl::fails(&self.root, &bin).unwrap_or_default();
            if fails.whole.is_none() {
                let r = self.rows("SELECT path FROM files WHERE lang = ?", &[Param::Str(kwl::GENERIC.into())])?;
                for i in 0..r.rows.len() {
                    if let Some(p) = r.get(i, "path").and_then(text).filter(|p| !fails.files.contains(p)) {
                        known.insert(p, -1);
                    }
                }
            }
        }
        // What is on disk (the project's .gitignore respected; .kernway/ and target-like folders skipped).
        let mut on_disk: Vec<(String, i64, Lang)> = vec![];
        // The project, then its linked folders (each with its own .gitignore).
        let mut tops: Vec<(PathBuf, String)> = vec![(self.root.clone(), String::new())];
        tops.extend(self.also.iter().map(|a| (self.root.join(a), format!("{a}/"))));
        for (top, prefix) in tops {
        // (Its repository's other worktrees inside it are the same code again.)
        let twice = crate::git::worktrees_inside(&top);
        for e in ignore::WalkBuilder::new(&top).hidden(true).git_ignore(true).filter_entry(move |e| !twice.iter().any(|w| w == e.path())).build().flatten() {
            let p = e.path();
            let inside = p.strip_prefix(&top).unwrap_or(p);
            if !e.file_type().is_some_and(|t| t.is_file()) || inside.components().any(|c| c.as_os_str() == crate::workspace::DIR || c.as_os_str() == "node_modules" || c.as_os_str() == "target") {
                continue;
            }
            let lang = Lang::from_path(p);
            if !searchable(lang, p) {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if meta.len() > MAX_FILE {
                continue;
            }
            let mtime = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
            let rel = format!("{prefix}{}", inside.to_string_lossy().replace('\\', "/"));
            on_disk.push((rel, mtime, lang));
            if on_disk.len() > limit {
                return Ok(None);
            }
        }
        }
        stats.files = on_disk.len();
        let present: HashSet<&str> = on_disk.iter().map(|(p, ..)| p.as_str()).collect();
        let gone: Vec<String> = known.keys().filter(|k| !present.contains(k.as_str())).cloned().collect();
        let changed: Vec<&(String, i64, Lang)> = on_disk.iter().filter(|(p, m, _)| known.get(p) != Some(m)).collect();
        if gone.is_empty() && changed.is_empty() {
            self.note_kwl(None)?;
            return Ok(Some(stats));
        }
        block_on(self.conn.begin())?.map_err(db_err)?;
        let r = self.apply(&gone, &changed, &mut stats);
        match r {
            Ok(()) => block_on(self.conn.commit())?.map_err(db_err)?,
            Err(e) => {
                let _ = block_on(self.conn.rollback());
                return Err(e);
            }
        }
        // Fold the write-ahead log into the file and empty it: a whole
        // project's first index left a log as big as the index itself.
        let _ = block_on(self.conn.query_rows("PRAGMA wal_checkpoint(TRUNCATE)", &[]));
        self.note_kwl(stats.kwl_why_not.clone())?;
        Ok(Some(stats))
    }

    /// The index state's note: how many `.kwl` files have names only, and why.
    fn note_kwl(&mut self, why: Option<String>) -> Result<(), String> {
        let n = self.rows("SELECT count(*) AS n FROM files WHERE lang = ?", &[Param::Str(kwl::GENERIC.into())])?.get(0, "n").and_then(int).unwrap_or(0);
        let bin = self.kwl_bin();
        let failed = bin.as_deref().and_then(|b| kwl::fails(&self.root, b));
        let names = format!("{n} kernway-lang file(s) indexed by name only (kernway's declaration table, not the compiler's outline)");
        let note = match (&bin, failed) {
            // Found, but it failed: not tried again until it or the file changes.
            (Some(_), Some(f)) => format!("{names}: {} Tried again when kwl is rebuilt, the file changes, or on Index now.", why.unwrap_or(f.why)),
            (Some(_), None) => format!("{names}: {}", why.unwrap_or_else(|| "kwl is found now; they are read on the next update.".into())),
            (None, _) => format!("{names}: {} They are read again once kwl is found.", why.unwrap_or_else(|| crate::lsp::servers::Server::Kwl.install_note())),
        };
        set_note(&self.root, (n > 0).then_some(note));
        Ok(())
    }

    fn apply(&mut self, gone: &[String], changed: &[&(String, i64, Lang)], stats: &mut Stats) -> Result<(), String> {
        for p in gone.iter().map(String::as_str).chain(changed.iter().map(|(p, ..)| p.as_str())) {
            let path = Param::Str(p.to_string());
            // What points at the file by its number goes first.
            self.exec("DELETE FROM refs WHERE file IN (SELECT id FROM files WHERE path = ?)", std::slice::from_ref(&path))?;
            self.exec("DELETE FROM chunks WHERE rowid IN (SELECT c.id FROM chunk_lines c JOIN files f ON f.id = c.file WHERE f.path = ?)", std::slice::from_ref(&path))?;
            self.exec("DELETE FROM chunk_lines WHERE file IN (SELECT id FROM files WHERE path = ?)", std::slice::from_ref(&path))?;
            for t in ["files", "symbols", "passages"] {
                self.exec(&format!("DELETE FROM {t} WHERE path = ?"), std::slice::from_ref(&path))?;
            }
        }
        stats.removed = gone.len();
        // Chunk ids are given here: the words (`chunks`) and where they are
        // (`chunk_lines`) share them.
        let mut next_chunk = self.rows("SELECT coalesce(max(id), 0) AS n FROM chunk_lines", &[])?.get(0, "n").and_then(int).unwrap_or(0) + 1;
        // Pass 1: read the changed files, their declarations and chunks.
        let mut texts: Vec<(i64, String)> = vec![]; // (file, its code without comments and strings)
        // kernway-lang's compiler, started at the first changed `.kwl` file.
        let mut kwl: Option<kwl::Kwl> = None;
        for (i, (rel, mtime, lang)) in changed.iter().enumerate() {
            if i % 25 == 0 {
                set(&self.root, Progress::Indexing { done: i, total: changed.len() });
            }
            let Ok(text) = std::fs::read_to_string(self.root.join(rel)) else { continue };
            stats.read += 1;
            // kernway-lang: the compiler's outline, else names the generic way.
            let kwl_syms = (*lang == Lang::Kernway).then(|| {
                let bin = self.kwl_bin();
                kwl.get_or_insert_with(|| kwl::Kwl::new(&self.root, bin)).symbols(rel, &text)
            });
            let lang_name = match &kwl_syms {
                Some((_, true)) => kwl::EXACT.to_string(),
                Some((_, false)) => kwl::GENERIC.to_string(),
                None => format!("{lang:?}"),
            };
            self.exec("INSERT INTO files (path, mtime, lang) VALUES (?, ?, ?)", &[Param::Str(rel.clone()), Param::Int(*mtime), Param::Str(lang_name)])?;
            let file = self.rows("SELECT id FROM files WHERE path = ?", &[Param::Str(rel.clone())])?.get(0, "id").and_then(int).ok_or("the file just added has no id")?;
            let mut passages = vec![];
            if matches!(lang, Lang::Markdown) || [".txt", ".rst", ".adoc"].iter().any(|e| rel.ends_with(e)) {
                passages = crate::passages::docs(&text);
            }
            // A language of the index's table (PHP, Ruby, Scala, Dart, Lua, Elixir…).
            // Groovy is highlighted as Java, but a script's top-level methods
            // are not Java: the table's Groovy reads them.
            let groovy = [".groovy", ".gvy", ".gy", ".gsh", "Jenkinsfile"].iter().any(|e| rel.ends_with(e));
            let table = if has_symbols(*lang) && !groovy { None } else { table_style(Path::new(rel.as_str())) };
            if let Some(st) = table {
                let syms = crate::langs::symbols(&text, st);
                stats.symbols += syms.len();
                let rows: Vec<Vec<Param>> = syms
                    .iter()
                    .map(|s| vec![Param::Str(rel.clone()), Param::Str(s.name.clone()), Param::Str(s.kind.to_string()), Param::Int(s.start_line as i64 + 1), Param::Int(s.end_line as i64 + 1), Param::Int(s.depth as i64)])
                    .collect();
                if !rows.is_empty() {
                    block_on(self.conn.execute_many("INSERT INTO symbols (path, name, kind, line, end_line, depth) VALUES (?, ?, ?, ?, ?, ?)", &rows))?.map_err(db_err)?;
                }
                passages = crate::passages::comments_in(&text, crate::passages::Syntax::Table(st), &syms);
            }
            if has_symbols(*lang) && table.is_none() {
                let ps = rel.ends_with(".ps1") || rel.ends_with(".psm1");
                let syms = crate::outline::builtin(&text, *lang, ps);
                passages = crate::passages::comments(&text, *lang, &syms);
                stats.symbols += syms.len();
                let rows: Vec<Vec<Param>> = syms
                    .iter()
                    .map(|s| vec![Param::Str(rel.clone()), Param::Str(s.name.clone()), Param::Str(s.kind.to_string()), Param::Int(s.start_line as i64 + 1), Param::Int(s.end_line as i64 + 1), Param::Int(s.depth as i64)])
                    .collect();
                if !rows.is_empty() {
                    block_on(self.conn.execute_many("INSERT INTO symbols (path, name, kind, line, end_line, depth) VALUES (?, ?, ?, ?, ?, ?)", &rows))?.map_err(db_err)?;
                }
            }
            if let Some((syms, exact)) = kwl_syms {
                if exact { stats.kwl_exact += 1 } else { stats.kwl_generic += 1 }
                stats.symbols += syms.len();
                let rows: Vec<Vec<Param>> = syms
                    .iter()
                    .map(|s| vec![Param::Str(rel.clone()), Param::Str(s.name.clone()), Param::Str(s.kind.to_string()), Param::Int(s.start_line as i64 + 1), Param::Int(s.end_line as i64 + 1), Param::Int(s.depth as i64)])
                    .collect();
                if !rows.is_empty() {
                    block_on(self.conn.execute_many("INSERT INTO symbols (path, name, kind, line, end_line, depth) VALUES (?, ?, ?, ?, ?, ?)", &rows))?.map_err(db_err)?;
                }
                passages = crate::passages::comments_in(&text, crate::passages::Syntax::Table(&kwl::STYLE), &syms);
            }
            if !passages.is_empty() {
                let rows: Vec<Vec<Param>> = passages
                    .into_iter()
                    .map(|p| vec![Param::Str(rel.clone()), Param::Str(p.kind.into()), Param::Int(p.line as i64), Param::Int(p.end_line as i64), p.symbol.map(Param::Str).unwrap_or(Param::Null), Param::Str(p.text)])
                    .collect();
                block_on(self.conn.execute_many("INSERT INTO passages (path, kind, line, end_line, symbol, body) VALUES (?, ?, ?, ?, ?, ?)", &rows))?.map_err(db_err)?;
            }
            let lines: Vec<&str> = text.lines().collect();
            let mut start = 0;
            let (mut words, mut places): (Vec<Vec<Param>>, Vec<Vec<Param>>) = (vec![], vec![]);
            while start < lines.len() {
                let end = (start + CHUNK).min(lines.len());
                words.push(vec![Param::Int(next_chunk), Param::Str(lines[start..end].join("\n"))]);
                places.push(vec![Param::Int(next_chunk), Param::Int(file), Param::Int(start as i64 + 1), Param::Int(end as i64)]);
                next_chunk += 1;
                if end == lines.len() {
                    break;
                }
                start = end - OVERLAP;
            }
            if !words.is_empty() {
                block_on(self.conn.execute_many("INSERT INTO chunks (rowid, body) VALUES (?, ?)", &words))?.map_err(db_err)?;
                block_on(self.conn.execute_many("INSERT INTO chunk_lines (id, file, start, end_line) VALUES (?, ?, ?, ?)", &places))?.map_err(db_err)?;
            }
            if has_symbols(*lang) || table.is_some() || *lang == Lang::Kernway {
                texts.push((file, code::code_only(&text, *lang, table)));
            }
        }
        if let Some(k) = kwl.take() {
            stats.kwl_why_not = (stats.kwl_generic > 0).then(|| k.why_not.clone()).flatten();
            // Dropped here: the server stops, what failed is remembered.
        }
        // Pass 2: the uses — names in each line's code that are the project's symbols.
        let defined: HashSet<String> = {
            let r = self.rows("SELECT DISTINCT name FROM symbols", &[])?;
            (0..r.rows.len()).filter_map(|i| text(r.get(i, "name")?)).collect()
        };
        for (file, text) in &texts {
            let mut rows: Vec<Vec<Param>> = vec![];
            for (i, line) in text.lines().enumerate() {
                let mut seen: HashSet<&str> = HashSet::new();
                for n in names(line) {
                    if defined.contains(n) && seen.insert(n) {
                        rows.push(vec![Param::Int(*file), Param::Int(i as i64 + 1), Param::Str(n.to_string())]);
                    }
                }
            }
            if !rows.is_empty() {
                block_on(self.conn.execute_many("INSERT INTO refs (file, line, name) VALUES (?, ?, ?)", &rows))?.map_err(db_err)?;
            }
        }
        Ok(())
    }

    /// Search by words (BM25 over code and docs). A hit on a doc or comment
    /// carries what the code says now: the described symbol's current
    /// source, and the code names it mentions that no longer exist
    /// (`maybe_outdated`) — comments and docs are claims, the code is truth.
    ///
    /// (A search by meaning — an embedding model over docs and comments —
    /// was tried and removed: minutes of CPU and ~1 GB on a large project,
    /// for hits an agent finds anyway by trying other words.)
    pub fn search(&mut self, query: &str, limit: usize) -> Result<J, String> {
        // Each word a term (quoted: no FTS syntax from the query), any of them matching.
        let terms: Vec<String> = query.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(|w| format!("\"{}\"", w.replace('"', ""))).collect();
        if terms.is_empty() {
            return Err("give words to search for".into());
        }
        let pool = (limit * 3).max(20);
        let r = self.rows(
            "SELECT f.path AS path, c.start AS start, c.end_line AS end_line, bm25(chunks) AS score FROM chunks JOIN chunk_lines c ON c.id = chunks.rowid JOIN files f ON f.id = c.file WHERE chunks MATCH ? ORDER BY score LIMIT ?",
            &[Param::Str(terms.join(" OR ")), Param::Int(pool as i64)],
        )?;
        let v =|i: usize, c: &str| r.get(i, c).cloned().unwrap_or(Value::Null);
        let words: Vec<String> = query.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| w.len() > 1).map(str::to_lowercase).collect();
        let mut out = vec![];
        for i in 0..r.rows.len().min(limit) {
            let (path, start, end) = (text(&v(i, "path")).unwrap_or_default(), int(&v(i, "start")).unwrap_or(0), int(&v(i, "end_line")).unwrap_or(0));
            let snip = snippet(&std::fs::read_to_string(self.root.join(&path)).unwrap_or_default(), start, end, &words);
            let mut h = json!({ "path": path, "lines": [start, end], "snippet": snip, "found_by": ["words"] });
            // The doc / comment in this chunk that says the words: a claim, checked against the code.
            if let Some((kind, line, end_line, symbol)) = self.passage_saying(&path, start, end, &words)? {
                h["kind"] = json!(kind);
                h["claim_lines"] = json!([line, end_line]);
                if let Some(sy) = symbol {
                    h["symbol"] = json!(sy);
                }
                self.check_claims(&mut h)?;
            }
            out.push(h);
        }
        Ok(json!({ "hits": out }))
    }

    /// The doc or comment within `path` lines `start..=end` that holds the
    /// most of `words` (at least one): its kind, lines and described symbol.
    #[allow(clippy::type_complexity)]
    fn passage_saying(&mut self, path: &str, start: i64, end: i64, words: &[String]) -> Result<Option<(String, i64, i64, Option<String>)>, String> {
        let p = self.rows("SELECT kind, line, end_line, symbol, body FROM passages WHERE path = ? AND line <= ? AND end_line >= ?", &[Param::Str(path.to_string()), Param::Int(end), Param::Int(start)])?;
        let mut best: Option<(usize, usize)> = None;
        for i in 0..p.rows.len() {
            let body = p.get(i, "body").and_then(text).unwrap_or_default().to_lowercase();
            let n = words.iter().filter(|w| body.contains(w.as_str())).count();
            if n > 0 && best.is_none_or(|(_, b)| n > b) {
                best = Some((i, n));
            }
        }
        Ok(best.map(|(i, _)| {
            let g = |c: &str| p.get(i, c).cloned().unwrap_or(Value::Null);
            (text(&g("kind")).unwrap_or_default(), int(&g("line")).unwrap_or(0), int(&g("end_line")).unwrap_or(0), text(&g("symbol")))
        }))
    }

    /// A doc / comment hit: the described symbol's current source, and the
    /// code names it mentions that are nowhere in the code any more.
    fn check_claims(&mut self, h: &mut J) -> Result<(), String> {
        let path = h["path"].as_str().unwrap_or("").to_string();
        let at = if h["claim_lines"].is_array() { &h["claim_lines"] } else { &h["lines"] };
        let (from, to) = (at[0].as_i64().unwrap_or(0), at[1].as_i64().unwrap_or(0));
        let file = std::fs::read_to_string(self.root.join(&path)).unwrap_or_default();
        let lines: Vec<&str> = file.lines().collect();
        let said: String = lines.iter().skip((from - 1).max(0) as usize).take((to - from + 1).max(0) as usize).copied().collect::<Vec<_>>().join("\n");
        // The code it is about: that symbol, the nearest one of its name (a
        // comment is above it; a Python docstring below its `def`).
        if let Some(sym) = h["symbol"].as_str() {
            let r = self.rows("SELECT line, end_line FROM symbols WHERE path = ? AND name = ? ORDER BY abs(line - ?) LIMIT 1", &[Param::Str(path.clone()), Param::Str(sym.to_string()), Param::Int(from)])?;
            if let (Some(a), Some(b)) = (r.get(0, "line").and_then(int), r.get(0, "end_line").and_then(int)) {
                let src: Vec<String> = lines.iter().enumerate().skip(a as usize - 1).take(((b - a + 1) as usize).min(25)).map(|(n, l)| format!("{:>5}  {l}", n + 1)).collect();
                h["source"] = json!(src.join("\n"));
            }
        }
        // Outside the passage, in its own file: the names it mentions should be there or elsewhere.
        let rest: String = lines.iter().enumerate().filter(|(i, _)| (*i as i64) < from - 1 || (*i as i64) >= to).map(|(_, l)| *l).collect::<Vec<_>>().join("\n");
        let mut gone = vec![];
        for name in crate::passages::code_names(&said) {
            if rest.contains(&name) {
                continue;
            }
            let defined = !self.rows("SELECT 1 FROM symbols WHERE name = ? LIMIT 1", &[Param::Str(name.clone())])?.rows.is_empty();
            let elsewhere = !defined && !self.rows("SELECT 1 FROM chunks JOIN chunk_lines c ON c.id = chunks.rowid JOIN files f ON f.id = c.file WHERE chunks MATCH ? AND f.path <> ? LIMIT 1", &[Param::Str(format!("\"{}\"", name.replace('"', ""))), Param::Str(path.clone())])?.rows.is_empty();
            if !defined && !elsewhere {
                gone.push(name);
            }
        }
        if !gone.is_empty() {
            h["maybe_outdated"] = json!({ "missing_in_code": gone, "why": "it names code that exists nowhere in the project now (renamed or removed?): trust the source, not this text" });
        }
        Ok(())
    }

    /// Declarations named `name` (exactly, or containing it when `like`).
    pub fn symbols(&mut self, name: &str, like: bool, limit: usize) -> Result<J, String> {
        let (sql, p) = if like {
            ("SELECT path, name, kind, line, end_line FROM symbols WHERE name LIKE ? ORDER BY length(name), path LIMIT ?", format!("%{name}%"))
        } else {
            ("SELECT path, name, kind, line, end_line FROM symbols WHERE name = ? ORDER BY path, line LIMIT ?", name.to_string())
        };
        let r = self.rows(sql, &[Param::Str(p), Param::Int(limit as i64)])?;
        Ok(json!({ "symbols": (0..r.rows.len()).map(|i| sym_json(&r, i)).collect::<Vec<_>>() }))
    }

    /// The symbol(s) named `name`: their source, who uses them (in which
    /// function), and the project's symbols each one uses.
    pub fn explore(&mut self, name: &str, max_lines: usize) -> Result<J, String> {
        let r = self.rows("SELECT path, name, kind, line, end_line FROM symbols WHERE name = ? ORDER BY path, line LIMIT 5", &[Param::Str(name.to_string())])?;
        if r.rows.is_empty() {
            return Err(format!("no symbol named `{name}` in the index (code_symbols with like=true finds close names)"));
        }
        let mut out = vec![];
        for i in 0..r.rows.len() {
            let mut s = sym_json(&r, i);
            let (path, line, end) = (s["path"].as_str().unwrap_or("").to_string(), s["line"].as_i64().unwrap_or(1), s["end_line"].as_i64().unwrap_or(1));
            // Its source (cut at max_lines).
            if let Ok(t) = std::fs::read_to_string(self.root.join(&path)) {
                let src: Vec<String> = t.lines().enumerate().skip(line as usize - 1).take((end - line + 1).clamp(1, max_lines as i64) as usize).map(|(n, l)| format!("{:>5}  {l}", n + 1)).collect();
                s["source"] = json!(src.join("\n"));
            }
            // Who uses it: each use with the declaration it is in (its own lines excluded).
            let used = "FROM refs r JOIN files f ON f.id = r.file WHERE r.name = ? AND NOT (f.path = ? AND r.line BETWEEN ? AND ?)";
            let of = [Param::Str(name.to_string()), Param::Str(path.clone()), Param::Int(line), Param::Int(end)];
            let uses = self.rows(&format!("SELECT f.path AS path, r.line AS line {used} ORDER BY f.path, r.line LIMIT {USERS}"), &of)?;
            let mut callers = vec![];
            for u in 0..uses.rows.len() {
                let (up, ul) = (text(uses.get(u, "path").unwrap_or(&Value::Null)).unwrap_or_default(), int(uses.get(u, "line").unwrap_or(&Value::Null)).unwrap_or(0));
                let within = self.rows("SELECT name, kind FROM symbols WHERE path = ? AND line <= ? AND end_line >= ? ORDER BY depth DESC LIMIT 1", &[Param::Str(up.clone()), Param::Int(ul), Param::Int(ul)])?;
                let inside = (!within.rows.is_empty()).then(|| text(within.get(0, "name").unwrap_or(&Value::Null))).flatten();
                callers.push(json!({ "path": up, "line": ul, "in": inside }));
            }
            if callers.len() == USERS {
                // A list that was cut says so.
                let all = self.rows(&format!("SELECT count(*) AS n {used}"), &of)?.get(0, "n").and_then(int).unwrap_or(0);
                if all > USERS as i64 {
                    s["used_by_total"] = json!(all);
                }
            }
            s["used_by"] = json!(callers);
            // What it uses: the project's symbols named in its lines.
            let calls = self.rows("SELECT DISTINCT r.name AS name FROM refs r WHERE r.file = (SELECT id FROM files WHERE path = ?) AND r.line BETWEEN ? AND ? AND r.name <> ? ORDER BY r.name LIMIT 60", &[Param::Str(path), Param::Int(line), Param::Int(end), Param::Str(name.to_string())])?;
            s["uses"] = json!((0..calls.rows.len()).filter_map(|c| text(calls.get(c, "name")?)).collect::<Vec<_>>());
            out.push(s);
        }
        Ok(json!({ "symbols": out, "note": "uses are matched by name: a same-named symbol elsewhere can appear" }))
    }

    /// Index the project in the background (on opening it): agents' first
    /// question then finds it ready. Errors only go to the log.
    /// A project with more than [`AUTO_MAX_FILES`] files is left for later
    /// unless `any_size` (the person asked for it).
    pub fn refresh_in_background(root: PathBuf, any_size: bool) {
        let limit = if any_size { usize::MAX } else { AUTO_MAX_FILES };
        // The person asked (Index now): a `kwl` that failed is tried again.
        if any_size {
            kwl::forget(&root);
        }
        set(&root, Progress::Scanning);
        let _ = std::thread::Builder::new().name("code-index".into()).spawn(move || {
            match Self::open(&root).and_then(|mut ix| ix.update_within(limit)) {
                Err(e) => {
                    set(&root, Progress::Failed(e.clone()));
                    eprintln!("kernway: {e}");
                }
                Ok(_) => {}
            }
        });
    }

    pub fn counts(&mut self) -> Result<J, String> {
        let n = |me: &mut Self, t: &str| -> Result<i64, String> {
            let r = me.rows(&format!("SELECT count(*) AS n FROM {t}"), &[])?;
            Ok(int(r.get(0, "n").unwrap_or(&Value::Null)).unwrap_or(0))
        };
        Ok(json!({ "files": n(self, "files")?, "symbols": n(self, "symbols")?, "uses": n(self, "refs")?, "chunks": n(self, "chunk_lines")? }))
    }
}

/// A search hit's snippet, from the file's text (the index keeps no copy):
/// the line of `start..=end` (1-based) with the most of `words`, the words
/// marked «so», cut to about 24 words around the first one (… where cut).
fn snippet(file: &str, start: i64, end: i64, words: &[String]) -> String {
    let lines: Vec<&str> = file.lines().skip((start - 1).max(0) as usize).take((end - start + 1).max(0) as usize).collect();
    let hits = |l: &str| {
        let l = l.to_lowercase();
        words.iter().filter(|w| l.contains(w.as_str())).count()
    };
    // The most words; of equals, the first line.
    let Some((_, line)) = lines.iter().copied().enumerate().max_by_key(|(i, l)| (hits(l), std::cmp::Reverse(*i))) else { return String::new() };
    // Tokens: a word (letters, digits, _) or the text between two words.
    let mut toks: Vec<(bool, &str)> = vec![];
    let mut from = 0;
    let mut in_word = None;
    for (i, c) in line.char_indices() {
        let w = c.is_alphanumeric() || c == '_';
        if in_word != Some(w) {
            if i > from {
                toks.push((in_word == Some(true), &line[from..i]));
            }
            from = i;
            in_word = Some(w);
        }
    }
    if from < line.len() {
        toks.push((in_word == Some(true), &line[from..]));
    }
    let is_hit = |t: &str| words.iter().any(|w| t.to_lowercase() == *w);
    let word_idx: Vec<usize> = (0..toks.len()).filter(|&i| toks[i].0).collect();
    let first = word_idx.iter().position(|&i| is_hit(toks[i].1)).unwrap_or(0);
    // About 24 words, the first hit a few words in.
    let lo = first.saturating_sub(4);
    let hi = (lo + 24).min(word_idx.len());
    let (a, b) = match (word_idx.get(lo), word_idx.get(hi.saturating_sub(1))) {
        (Some(&a), Some(&b)) => (if lo == 0 { 0 } else { a }, if hi == word_idx.len() { toks.len() - 1 } else { b }),
        _ => (0, toks.len().saturating_sub(1)),
    };
    let mut out = String::new();
    if a > 0 {
        out.push('…');
    }
    for (w, t) in toks.iter().take(b + 1).skip(a) {
        if *w && is_hit(t) {
            out.push('«');
            out.push_str(t);
            out.push('»');
        } else {
            out.push_str(t);
        }
    }
    if b + 1 < toks.len() {
        out.push('…');
    }
    out.trim().to_string()
}

fn sym_json(r: &kernway_orm_sql::Rows, i: usize) -> J {
    let g = |c: &str| r.get(i, c).unwrap_or(&Value::Null);
    json!({ "path": text(g("path")), "name": text(g("name")), "kind": text(g("kind")), "line": int(g("line")), "end_line": int(g("end_line")) })
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::Text(s) => Some(s.clone()),
        Value::Int(i) => Some(i.to_string()),
        _ => None,
    }
}

fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
        Value::UInt(u) => Some(*u as i64),
        Value::Text(s) => s.parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: the folders a project's own manifests point at are offered
    /// for linking, once. Input: a project whose Cargo.toml, package.json,
    /// go.mod and .csproj point at three sibling folders (two in one Git
    /// repository) and at a folder of its own. Expected: one suggestion per
    /// repository, as a path from the project, with where it was found; none
    /// for the project's own folder; none after linking one and saying no to
    /// another.
    #[test]
    fn path_dependencies_suggest_linked_folders() {
        let tmp = std::env::temp_dir().join(format!("kw-suggest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let app = tmp.join("app");
        for d in ["app/crates/own", "app/web", "app/svc", "app/Api", "kernway/.git", "kernway/crates/orm", "ui-kit", "gomod/lib", "shared/Core"] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
        }
        std::fs::write(tmp.join("shared/Core/Core.csproj"), "<Project/>").unwrap();
        std::fs::write(app.join("Cargo.toml"), "[dependencies]\nown = { path = \"crates/own\" }\norm = { path = \"../kernway/crates/orm\" }\nserde = \"1\"\n").unwrap();
        std::fs::write(app.join("web/package.json"), "{ \"dependencies\": { \"ui-kit\": \"file:../../ui-kit\", \"react\": \"^18\" } }").unwrap();
        std::fs::write(app.join("svc/go.mod"), "module x\nreplace example.com/lib => ../../gomod/lib\n").unwrap();
        std::fs::write(app.join("Api/Api.csproj"), "<Project><ItemGroup><ProjectReference Include=\"..\\..\\shared\\Core\\Core.csproj\" /></ItemGroup></Project>").unwrap();
        let s = suggest_links(&app);
        let paths: Vec<&str> = s.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(paths, ["../shared/Core", "../kernway", "../gomod/lib", "../ui-kit"], "{s:#?}");
        assert!(s[1].why.starts_with("Cargo.toml: path dependency ../kernway/crates/orm"), "{}", s[1].why);
        // Linked, or said no to: not offered again.
        set_linked(&app, &["../kernway".to_string()]).unwrap();
        ignore_suggestion(&app, "../ui-kit").unwrap();
        let paths: Vec<String> = suggest_links(&app).into_iter().map(|x| x.path).collect();
        assert_eq!(paths, ["../shared/Core", "../gomod/lib"]);
        assert_eq!(linked(&app), ["../kernway"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Purpose: the index works for any project, not only kernway's own
    /// languages. Input: PHP (a class whose method is called from another
    /// file), Elixir, Lua, a Dockerfile. Expected: their symbols are indexed,
    /// the PHP call is found with the method it is in, the Dockerfile is
    /// searchable.
    #[test]
    fn projects_in_other_languages_are_indexed() {
        let root = std::env::temp_dir().join(format!("kw-polyglot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/Invoice.php"), "<?php\nclass Invoice {\n    public function total(): int {\n        return 1;\n    }\n}\n").unwrap();
        std::fs::write(root.join("src/Checkout.php"), "<?php\nclass Checkout {\n    public function pay(Invoice $i) {\n        return $i->total();\n    }\n}\n").unwrap();
        std::fs::write(root.join("src/cart.ex"), "defmodule Cart do\n  def subtotal(items), do: 0\nend\n").unwrap();
        std::fs::write(root.join("src/util.lua"), "local M = {}\nfunction M.slugify(s)\n  return s\nend\nreturn M\n").unwrap();
        std::fs::write(root.join("Dockerfile"), "FROM php:8.3-apache\nRUN docker-php-ext-install pdo_mysql\n").unwrap();
        let mut ix = Index::open(&root).unwrap();
        let s = ix.update().unwrap();
        assert_eq!(s.files, 5, "every file is indexed");
        for name in ["Invoice", "total", "Checkout", "Cart", "subtotal", "slugify"] {
            assert!(!ix.symbols(name, false, 5).unwrap()["symbols"].as_array().unwrap().is_empty(), "{name}");
        }
        let t = ix.explore("total", 10).unwrap();
        assert!(t["symbols"][0]["used_by"].as_array().unwrap().iter().any(|u| u["path"] == "src/Checkout.php" && u["in"] == "pay"), "{t}");
        let d = ix.search("pdo_mysql apache", 5).unwrap();
        assert_eq!(d["hits"][0]["path"], "Dockerfile", "{d}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Purpose: a look at a real project (by hand: `KW_INDEX_DIR=… cargo test
    /// --lib index_a_real_project -- --ignored --nocapture`). Prints how many
    /// files and symbols each language gave, and a sample of symbols.
    #[test]
    #[ignore]
    fn index_a_real_project() {
        let root = PathBuf::from(std::env::var("KW_INDEX_DIR").expect("KW_INDEX_DIR"));
        let t = std::time::Instant::now();
        let mut ix = Index::open(&root).unwrap();
        let s = ix.update().unwrap();
        println!("{}: {} files, {} symbols in {:?}", root.display(), s.files, s.symbols, t.elapsed());
        let r = ix.rows("SELECT f.lang AS lang, substr(f.path, instr(f.path, '.')) AS ext, count(DISTINCT f.path) AS files, count(s.name) AS syms FROM files f LEFT JOIN symbols s ON s.path = f.path GROUP BY ext ORDER BY files DESC LIMIT 12", &[]).unwrap();
        for i in 0..r.rows.len() {
            println!("  {:?}", r.rows[i]);
        }
        let r = ix.rows("SELECT path, name, kind, line, end_line FROM symbols ORDER BY random() LIMIT 8", &[]).unwrap();
        for i in 0..r.rows.len() {
            println!("  sample {:?}", r.rows[i]);
        }
    }

    /// Purpose: a doc or comment the agent finds is checked against the code,
    /// so an outdated one does not mislead it. Input: a doc; a docstring of
    /// `load_rows` naming `load_rows_v1()`, renamed since. Expected: the doc
    /// is found by its words; the docstring's hit says it is a comment on
    /// `load_rows`, carries that function's current source and flags
    /// `load_rows_v1` as missing in the code.
    #[test]
    fn docs_and_comments_are_found_and_checked_against_code() {
        let root = std::env::temp_dir().join(format!("kw-claims-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(
            root.join("docs/guide.md"),
            "# Guide\n\n## Readings grid\n\nThe results grid shows at most the configured maximum number of interval readings, and above it the total that matched.\n\n## Export\n\nResults can be saved as CSV files.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("store.py"),
            "def load_rows(limit):\n    \"\"\"Fetch the readings from the database. Calls load_rows_v1() and keeps\n    only the first `limit` rows so the screen stays fast.\"\"\"\n    return []\n",
        )
        .unwrap();
        let mut ix = Index::open(&root).unwrap();
        ix.update().unwrap();
        let r = ix.search("interval readings grid maximum", 5).unwrap();
        assert_eq!(r["hits"][0]["path"], "docs/guide.md", "{r:#}");
        let r = ix.search("fetch readings from database", 5).unwrap();
        let c = r["hits"].as_array().unwrap().iter().find(|h| h["symbol"] == "load_rows").unwrap_or_else(|| panic!("{r:#}"));
        assert_eq!(c["kind"], "comment", "{c}");
        assert!(c["source"].as_str().unwrap().contains("def load_rows(limit):"), "{c}");
        assert_eq!(c["maybe_outdated"]["missing_in_code"], json!(["load_rows_v1"]), "{c}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Purpose: a hit shows the line that matched, read from the file (the
    /// index keeps no copy of the text). Input: a chunk of three lines, the
    /// second saying both query words. Expected: that line, its words
    /// marked «», nothing else; a long line is cut around the match with ….
    #[test]
    fn a_snippet_is_the_matching_line_with_its_words_marked() {
        let words = vec!["retry".to_string(), "timeout".to_string()];
        let file = "fn a() {}\n    // Retry once after a timeout.\nfn b() {}\n";
        assert_eq!(snippet(file, 1, 3, &words), "// «Retry» once after a «timeout».");
        let long = format!("{} timeout {}", "x ".repeat(40), "y ".repeat(40));
        let s = snippet(&long, 1, 1, &words);
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("«timeout»"), "{s}");
        assert!(s.split_whitespace().count() <= 26, "{s}");
    }

    /// Purpose: an index written by an older kernway (another layout) does
    /// not break searching after an update. Input: a `code.db` with the
    /// old `refs (path, …)` table and a row in it. Expected: opening drops
    /// and rebuilds it — the new layout, no old row, the file size small.
    #[test]
    fn an_index_of_an_older_layout_is_built_again() {
        let root = std::env::temp_dir().join(format!("kw-ix-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(dir(&root)).unwrap();
        {
            let cfg = SqliteConfig::file(dir(&root).join("code.db"));
            let mut c = block_on(SqliteConn::open(&cfg)).unwrap().unwrap();
            block_on(c.execute("CREATE TABLE refs (path TEXT NOT NULL, line INTEGER NOT NULL, name TEXT NOT NULL)", &[])).unwrap().unwrap();
            block_on(c.execute("INSERT INTO refs VALUES ('a.rs', 1, 'old')", &[])).unwrap().unwrap();
        }
        let mut ix = Index::open(&root).unwrap();
        let cols = ix.rows("SELECT name FROM pragma_table_info('refs')", &[]).unwrap();
        let names: Vec<String> = (0..cols.rows.len()).filter_map(|i| cols.get(i, "name").and_then(text)).collect();
        assert_eq!(names, ["file", "line", "name"]);
        assert_eq!(ix.rows("SELECT count(*) AS n FROM refs", &[]).unwrap().get(0, "n").and_then(int), Some(0));
        assert_eq!(ix.rows("PRAGMA user_version", &[]).unwrap().get(0, "user_version").and_then(int), Some(SCHEMA));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Purpose: an agent finds code, its callers and its callees in one call
    /// (it took many grep/read rounds). Input: a tiny project — a Java class
    /// with `total` called from `checkout`, a Markdown doc. Expected: search
    /// ranks the doc and the code; `explore total` gives its source, the use in
    /// `checkout`, and that it uses `round`; an edited file is read again and a
    /// deleted one dropped.
    #[test]
    fn symbols_uses_and_search_in_one_index() {
        let root = std::env::temp_dir().join(format!("kw-codeindex-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/Shop.java"),
            "public class Shop {\n    static int round(int x) {\n        return x;\n    }\n\n    static int total(int a, int b) {\n        return round(a + b);\n    }\n\n    static void checkout() {\n        int t = total(1, 2);\n    }\n}\n",
        )
        .unwrap();
        std::fs::write(root.join("README.md"), "# Shop\n\nThe checkout adds the order total before tax.\n").unwrap();
        let mut ix = Index::open(&root).unwrap();
        let s = ix.update().unwrap();
        assert_eq!((s.files, s.read), (2, 2));
        let found = ix.search("order total tax", 5).unwrap();
        assert!(found["hits"].as_array().unwrap().iter().any(|h| h["path"] == "README.md"), "{found}");
        let e = ix.explore("total", 40).unwrap();
        let t = &e["symbols"][0];
        assert!(t["source"].as_str().unwrap().contains("return round(a + b);"), "{t}");
        assert!(t["used_by"].as_array().unwrap().iter().any(|u| u["in"] == "checkout"), "called from checkout: {t}");
        assert!(t["uses"].as_array().unwrap().iter().any(|u| u == "round"), "it uses round: {t}");
        // Nothing changed: nothing read. A changed file is read again; a deleted one is dropped.
        assert_eq!(ix.update().unwrap().read, 0);
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(root.join("README.md"), "# Shop\n\nNo totals here.\n").unwrap();
        std::fs::remove_file(root.join("src/Shop.java")).unwrap();
        let s = ix.update().unwrap();
        assert_eq!((s.read, s.removed), (1, 1));
        assert!(ix.symbols("total", false, 10).unwrap()["symbols"].as_array().unwrap().is_empty());
        assert_eq!(progress(&root), Some(Progress::Ready { files: 1, symbols: 0 }), "the status bar reads what is indexed");
        // Over the limit: nothing is read, the state says so; any size: built.
        for i in 0..3 {
            std::fs::write(root.join(format!("f{i}.py")), "def f():\n    pass\n").unwrap();
        }
        assert!(ix.update_within(2).unwrap().is_none());
        assert_eq!(progress(&root), Some(Progress::TooBig));
        assert_eq!(ix.symbols("f", false, 10).unwrap()["symbols"].as_array().unwrap().len(), 0, "not indexed when too big");
        assert_eq!(ix.update_within(usize::MAX).unwrap().unwrap().read, 3);
        // A linked folder (another repo beside it) is indexed with it: its
        // symbols and the uses across the two are found.
        let other = root.with_file_name(format!("{}-linked", root.file_name().unwrap().to_string_lossy()));
        let _ = std::fs::remove_dir_all(&other);
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(root.join("base.py"), "def compute():\n    return 1\n").unwrap();
        std::fs::write(other.join("ext.py"), "def shout():\n    return compute() + 1\n").unwrap();
        let link = format!("../{}", other.file_name().unwrap().to_string_lossy());
        std::fs::write(root.join(".kernway/workspace.json"), format!("{{\"index\": {{\"also\": [\"{link}\"]}}}}")).unwrap();
        let mut ix = Index::open(&root).unwrap();
        ix.update().unwrap();
        let s = ix.symbols("shout", false, 5).unwrap();
        assert_eq!(s["symbols"][0]["path"], format!("{link}/ext.py"), "{s}");
        let f = ix.explore("compute", 5).unwrap();
        assert!(f["symbols"][0]["used_by"].as_array().unwrap().iter().any(|u| u["in"] == "shout"), "used from the linked repo: {f}");
        let _ = std::fs::remove_dir_all(&other);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The lines `explore(name)` gives as its users: `path:line`.
    fn users(ix: &mut Index, name: &str) -> Vec<String> {
        let e = ix.explore(name, 5).unwrap();
        e["symbols"][0]["used_by"].as_array().unwrap().iter().map(|u| format!("{}:{}", u["path"].as_str().unwrap(), u["line"])).collect()
    }

    /// Purpose: the users of a symbol are the places in the code that name
    /// it; a comment or a string saying the word is none (`carried`, a common
    /// word, had about 150 "callers", nearly all of them comments). Input: a
    /// function per language whose name also stands in line, doc and block
    /// comments, in strings on one line and over several — beside true calls,
    /// some right after a comment or a string, some inside a string that runs
    /// code (`${…}`, `{…}`, `#{…}`). Expected: the true calls and only them;
    /// code_search still finds the words of the comments.
    #[test]
    fn a_word_in_a_comment_or_a_string_is_not_a_use() {
        let root = std::env::temp_dir().join(format!("kw-ix-words-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Each true use is on a line that says USE (in a comment): the
        // expected lines are read from the files, not counted by hand.
        let files = [
            ("a.rs", "carried", "/// How far it is carried.\npub fn carried(x: u32) -> u32 {\n    x\n}\n\n//! carried\n// carried along\n/* carried\n   and carried /* nested carried */ still carried */\nfn b<'a>(s: &'a str) {\n    let t = \"carried\";\n    let c = '\"'; carried(1); // USE\n    let r = r#\"a \"carried\" b\"#;\n    say(\"first\n        carried over lines\n        last\", carried(2)); // USE\n    /* carried */ carried(3); // USE\n    let m = carried(4) /* USE\n    carried */ + 1;\n}\n"),
            ("b.py", "weigh", "def weigh(x):\n    \"\"\"Weigh it.\n    weigh is a word here\n    \"\"\"\n    return x\n\n# weigh the load\ndef go():\n    a = 'weigh'\n    b = weigh(1)  # USE\n    c = f\"it is {weigh(2)} kg\"  # USE\n    d = f\"{{weigh}} is no code\"\n    e = \"it's\" + weigh(3)  # USE\n"),
            ("c.ts", "render", "/**\n * render draws\n */\nexport function render(x: number) {\n  return x;\n}\n\n// render it\nfunction page() {\n  const a = 'render', b = \"render\";\n  const c = `render\n    render ${render(1)} USE\n    render`;\n  if (/[\"]/.test(a)) render(2); // USE\n}\n"),
            ("D.java", "settle", "class D {\n    /** settle the bill. */\n    int settle(int x) {\n        return x;\n    }\n\n    void go() {\n        String s = \"settle\"; // settle\n        String t = \"\"\"\n            settle \"it\"\n            \"\"\".formatted(settle(1)); // USE\n    }\n}\n"),
            ("e.rb", "gather", "def gather(x)\n  x\nend\n\n# gather all\n=begin\ngather\n=end\ndef go\n  a = 'gather'\n  b = \"n: #{gather(1)}\" # USE\n  gather(2) # USE\nend\n"),
            ("f.lua", "polish", "local function polish(x)\n  return x\nend\n\n-- polish\n--[[ polish\n polish ]]\nlocal function go()\n  local a = \"polish\"\n  return polish(#a) -- USE\nend\n"),
        ];
        for (f, _, t) in &files {
            std::fs::write(root.join(f), t).unwrap();
        }
        let mut ix = Index::open(&root).unwrap();
        ix.update().unwrap();
        let mut wrong = vec![];
        for (f, name, t) in &files {
            let expected: Vec<String> = t.lines().enumerate().filter(|(_, l)| l.contains("USE")).map(|(i, _)| format!("{f}:{}", i + 1)).collect();
            assert!(!expected.is_empty(), "{f}");
            let got = users(&mut ix, name);
            if got != expected {
                wrong.push(format!("{name}: users {got:?}, expected {expected:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        let h = ix.search("carried along", 5).unwrap();
        assert!(h["hits"][0]["snippet"].as_str().unwrap().contains("«carried» «along»"), "the words of a comment are still found: {h}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Purpose: a list of users that is cut says so (60 were given as if they
    /// were all). Input: a function called on 75 lines, another on 2.
    /// Expected: 60 listed and the number of all, 75; nothing of the kind
    /// where all are listed.
    #[test]
    fn users_left_out_of_the_list_are_counted() {
        let root = std::env::temp_dir().join(format!("kw-ix-cut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.py"), format!("def often():\n    pass\n\ndef seldom():\n    pass\n\ndef go():\n{}{}", "    often()\n".repeat(75), "    seldom()\n".repeat(2))).unwrap();
        let mut ix = Index::open(&root).unwrap();
        ix.update().unwrap();
        let often = ix.explore("often", 5).unwrap()["symbols"][0].clone();
        assert_eq!((often["used_by"].as_array().unwrap().len(), &often["used_by_total"]), (60, &json!(75)));
        let seldom = ix.explore("seldom", 5).unwrap()["symbols"][0].clone();
        assert_eq!((seldom["used_by"].as_array().unwrap().len(), &seldom["used_by_total"]), (2, &J::Null));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A small kernway-lang project: a class with a constructor, a method,
    /// an `extend` block and an enum in one file; a function calling the
    /// method, a comment and a string in another.
    fn kwl_project(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("kw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("geo")).unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(
            root.join("geo/point.kwl"),
            "// Points on a plane.\npublic class Point {\n    i32 x\n    i32 y\n\n    public Point(i32 x, i32 y) {\n        this.x = x\n        this.y = y\n    }\n\n    public i32 manhattan() {\n        return x + y\n    }\n}\n\nextend Point {\n    public i32 twice() {\n        return manhattan() * 2\n    }\n}\n\npublic enum Shape {\n    Square,\n    Circle\n}\n\nconst LIMIT = 100\n",
        )
        .unwrap();
        std::fs::write(
            root.join("app/main.kwl"),
            "import geo.Point\n\n/** Distance of a point from the origin, in city blocks. */\ni32 distance(Point p) {\n    return p.manhattan()\n}\n\nvoid main() {\n    var p = new Point(3, 4)\n    print(\"walking to the market\")\n    print(distance(p))\n}\n",
        )
        .unwrap();
        root
    }

    /// (kind, line, end_line) of each symbol named `name`.
    fn kinds(ix: &mut Index, name: &str) -> Vec<(String, i64, i64)> {
        ix.symbols(name, false, 10).unwrap()["symbols"].as_array().unwrap().iter().map(|s| (s["kind"].as_str().unwrap().to_string(), s["line"].as_i64().unwrap(), s["end_line"].as_i64().unwrap())).collect()
    }

    /// Purpose: `.kwl` files are in the index even with no `kwl` on the
    /// machine — searched as text (they were skipped whole: code_search found
    /// nothing in them) and their names read the generic way, with a note in
    /// the index state. Input: the small kernway-lang project, no `kwl`.
    /// Expected: a string, a doc comment and a body's name are found by
    /// code_search in main.kwl; Point / manhattan / distance by name with
    /// their lines; manhattan's caller is distance; the note says names only.
    #[test]
    fn kernway_lang_files_are_searched_and_named_without_kwl() {
        let root = kwl_project("kwl-generic");
        let mut ix = Index::open(&root).unwrap();
        ix.set_kwl(None);
        let s = ix.update().unwrap();
        assert_eq!((s.files, s.kwl_exact, s.kwl_generic), (2, 0, 2), "{s:?}");
        for (q, says) in [("walking market", "walking"), ("city blocks origin", "blocks"), ("manhattan", "p.«manhattan»()")] {
            let h = ix.search(q, 5).unwrap();
            assert!(h["hits"].as_array().unwrap().iter().any(|h| h["path"] == "app/main.kwl" && h["snippet"].as_str().unwrap_or("").contains(says)), "{q}: {h}");
        }
        assert_eq!(kinds(&mut ix, "Point")[0].0, "class");
        assert_eq!(kinds(&mut ix, "Point")[0].1, 2);
        assert_eq!(kinds(&mut ix, "distance"), [("function".to_string(), 4, 6)]);
        assert!(kinds(&mut ix, "Shape").iter().any(|k| k.0 == "enum"));
        assert!(kinds(&mut ix, "LIMIT").iter().any(|k| k.0 == "constant"));
        let e = ix.explore("manhattan", 20).unwrap();
        assert!(e["symbols"][0]["used_by"].as_array().unwrap().iter().any(|u| u["path"] == "app/main.kwl" && u["line"] == 5 && u["in"] == "distance"), "{e}");
        let n = note(&root).expect("the state says .kwl files are names only");
        assert!(n.starts_with("2 kernway-lang file(s) indexed by name only") && n.contains("kwl"), "{n}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Purpose: with `kwl` (kernway-lang's compiler) the index takes the
    /// compiler's outline: exact kinds, whole extents, members nested; files
    /// read by name only before are read again once `kwl` is there. Input:
    /// the small kernway-lang project, indexed without then with `kwl`
    /// (KERNWAY_LSP_KWL or PATH; skipped, saying so, where it is not built).
    /// Expected: Point class 2–14 with its constructor and method manhattan
    /// 11–13 one level in, the `extend Point` block as Point (extension),
    /// Shape enum with Square, LIMIT constant, distance function 4–6; the
    /// callers of manhattan (distance, twice); no note left.
    #[test]
    fn kernway_lang_symbols_come_from_kwl() {
        let Some(bin) = kwl::Kwl::found_in(&std::env::temp_dir()) else {
            eprintln!("skipped: kwl is not built here ({})", crate::lsp::servers::Server::Kwl.install_note());
            return;
        };
        let root = kwl_project("kwl-exact");
        let mut ix = Index::open(&root).unwrap();
        ix.set_kwl(None);
        ix.update().unwrap();
        assert!(note(&root).is_some());
        ix.set_kwl(Some(bin));
        let s = ix.update().unwrap();
        assert_eq!((s.read, s.kwl_exact, s.kwl_generic), (2, 2, 0), "names-only files read again: {s:?}");
        assert_eq!(note(&root), None);
        let point = kinds(&mut ix, "Point");
        for k in [("class", 2, 14), ("constructor", 6, 9), ("extension", 16, 20)] {
            assert!(point.contains(&(k.0.to_string(), k.1, k.2)), "{k:?} in {point:?}");
        }
        assert_eq!(kinds(&mut ix, "manhattan"), [("method".to_string(), 11, 13)]);
        assert_eq!(kinds(&mut ix, "twice"), [("method".to_string(), 17, 19)]);
        assert_eq!(kinds(&mut ix, "Shape"), [("enum".to_string(), 22, 25)]);
        assert_eq!(kinds(&mut ix, "Square")[0].0, "enum member");
        assert_eq!(kinds(&mut ix, "LIMIT")[0].0, "constant");
        assert_eq!(kinds(&mut ix, "distance"), [("function".to_string(), 4, 6)]);
        let e = ix.explore("manhattan", 20).unwrap();
        let used: Vec<(String, String)> = e["symbols"][0]["used_by"].as_array().unwrap().iter().map(|u| (u["path"].as_str().unwrap().to_string(), u["in"].as_str().unwrap_or("").to_string())).collect();
        assert!(used.contains(&("app/main.kwl".into(), "distance".into())) && used.contains(&("geo/point.kwl".into(), "twice".into())), "{used:?}");
        let r = ix.rows("SELECT depth FROM symbols WHERE name = 'manhattan'", &[]).unwrap();
        assert_eq!(r.get(0, "depth").and_then(int), Some(1), "a method is one level inside its class");
        assert!(ix.search("walking market", 5).unwrap()["hits"].as_array().unwrap().iter().any(|h| h["path"] == "app/main.kwl"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Purpose: kwl's outline answer becomes the index's symbols without a
    /// server (runs everywhere). Input: kwl lsp's documentSymbol answer for
    /// a class with a method and an `extend` block (recorded from kwl).
    /// Expected: class Point with method manhattan one level in; the
    /// `extend Point` block named Point, kind extension.
    #[test]
    fn kwl_outline_answer_becomes_symbols() {
        let r = |a: u64, b: u64| json!({ "start": { "line": a, "character": 0 }, "end": { "line": b, "character": 1 } });
        let v = json!([
            { "name": "Point", "kind": 5, "range": r(1, 13), "selectionRange": r(1, 13), "children": [ { "name": "manhattan", "kind": 6, "range": r(10, 12), "selectionRange": r(10, 12), "children": [] } ] },
            { "name": "extend Point", "kind": 5, "range": r(15, 19), "selectionRange": r(15, 19), "children": [] },
        ]);
        let s: Vec<(String, &str, usize, usize, usize)> = kwl::from_lsp(&v).into_iter().map(|s| (s.name, s.kind, s.depth, s.start_line, s.end_line)).collect();
        assert_eq!(s, [("Point".into(), "class", 0, 1, 13), ("manhattan".into(), "method", 1, 10, 12), ("Point".into(), "extension", 0, 15, 19)]);
    }

    /// Purpose: a `kwl` that is found but fails (an old build without `lsp`,
    /// a crash) is not started again by every code_search — each would wait
    /// for it — until it is rebuilt or the person asks to index again.
    /// Input: the small kernway-lang project and a fake `kwl` that writes a
    /// line to a log and exits at once; two updates, then a forget (Index
    /// now) and a third. Expected: the first update starts it once and reads
    /// names generically, with a note saying kwl was found but failed; the
    /// second does not start it; after forget it is tried again.
    #[cfg(unix)]
    #[test]
    fn a_kwl_that_fails_is_not_started_by_every_update() {
        use std::os::unix::fs::PermissionsExt;
        let root = kwl_project("kwl-fails");
        let bin = root.join("../").join(format!("kw-fake-kwl-{}", std::process::id()));
        let log = root.join("starts.log");
        std::fs::write(&bin, format!("#!/bin/sh\necho started >> '{}'\nexit 0\n", log.display())).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let starts = || std::fs::read_to_string(&log).map(|t| t.lines().count()).unwrap_or(0);
        let mut ix = Index::open(&root).unwrap();
        ix.set_kwl(Some(bin.clone()));
        let t = std::time::Instant::now();
        let s = ix.update().unwrap();
        assert_eq!((s.kwl_exact, s.kwl_generic, starts()), (0, 2, 1), "{s:?}");
        assert!(t.elapsed() < std::time::Duration::from_secs(30), "{:?}", t.elapsed());
        let n = note(&root).unwrap();
        assert!(n.contains("was found") && n.contains("did not start") && n.contains("Index now"), "{n}");
        let s = ix.update().unwrap();
        assert_eq!((s.read, starts()), (0, 1), "not started again: {s:?}");
        assert!(note(&root).unwrap().contains("did not start"));
        kwl::forget(&root);
        ix.update().unwrap();
        assert_eq!(starts(), 2, "Index now tries it again");
        let _ = std::fs::remove_file(&bin);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Purpose: W4 — a worktree of the project inside its folder is not
    /// indexed with it (code_search and code_symbols gave each name twice).
    /// Input: git's `nested_checkouts`, then its worktree as the project.
    /// Expected: `total` of the project, the submodule and the other
    /// repository (with its worktree), not wt/feat's; opened itself, the
    /// worktree is indexed.
    #[test]
    fn a_worktree_inside_the_project_is_not_indexed_with_it() {
        let root = crate::git::tests::nested_checkouts("index");
        let paths = |top: &Path| {
            let mut ix = Index::open(top).unwrap();
            ix.update().unwrap();
            let s = ix.symbols("total", false, 20).unwrap();
            let mut v: Vec<String> = s["symbols"].as_array().unwrap().iter().map(|s| s["path"].as_str().unwrap().to_string()).collect();
            v.sort();
            v
        };
        assert_eq!(paths(&root), ["sub/total.py", "total.py", "vendor/lib-wt/total.py", "vendor/lib/total.py"]);
        assert_eq!(paths(&root.join("wt/feat")), ["total.py"], "opened itself, it is indexed");
        let _ = std::fs::remove_dir_all(root.parent().unwrap());
    }
}
