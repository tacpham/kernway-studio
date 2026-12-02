//! Local History (IntelliJ's), kept by kernway for each project: every file
//! kernway writes — saves and auto-saves, quick fixes, agents' edits — is
//! recorded with a label saying who changed it and why, so any change can be
//! seen as a diff and reverted.
//!
//! The store is a private Git repository outside the project
//! (`<config>/local-history/<id of the project>/`), written with Git's
//! plumbing commands only (`hash-object`, `update-index`, `write-tree`,
//! `commit-tree`): it has no working tree, so the project's own `.git`,
//! `.gitignore` and hooks are never touched or used. Only files kernway
//! touched are in it, each commit holding the files' contents at that moment.
//!
//! Entries made by one *decision* (an agent's turn, a checkpoint an agent
//! set, a git action about to rewrite files) share a `Decision:` trailer, and
//! keep the request that led to it (`Request:`), so a decision can be found
//! ("when did the order total get a discount") and undone as a whole — only
//! its own change, edits made after it are kept (a three-way merge).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// One recorded change.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: String,
    /// Unix seconds.
    pub time: i64,
    pub label: String,
    /// Project-relative paths (`/` separators) changed in it.
    pub files: Vec<String>,
    /// The decision it belongs to (entries of one agent turn / checkpoint).
    pub decision: Option<String>,
    /// What was asked for (the user's request to the agent, a checkpoint's note).
    pub request: Option<String>,
}

/// A file a decision changed: before the decision and after it (None: did not exist).
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub rel: String,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

pub struct LocalHistory {
    root: PathBuf,
    dir: PathBuf,
}

/// Run git on the store; `input`: bytes for stdin.
fn run(dir: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, String> {
    run_at(dir, args, input, None)
}

/// [`run`], with the commit dates set (`Some(unix seconds)`: rewriting history keeps them).
fn run_at(dir: &Path, args: &[&str], input: Option<&[u8]>, date: Option<i64>) -> Result<Vec<u8>, String> {
    let mut c = studio_sys::process::command("git");
    if let Some(t) = date {
        c.env("GIT_AUTHOR_DATE", format!("@{t} +0000")).env("GIT_COMMITTER_DATE", format!("@{t} +0000"));
    }
    c.arg("--git-dir").arg(dir).args(["-c", "core.autocrlf=false", "-c", "commit.gpgSign=false", "-c", "core.hooksPath=/dev/null"]).args(args);
    c.env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "kernway")
        .env("GIT_AUTHOR_EMAIL", "local-history@kernway.invalid")
        .env("GIT_COMMITTER_NAME", "kernway")
        .env("GIT_COMMITTER_EMAIL", "local-history@kernway.invalid")
        // Never the user's repository by accident.
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("git: {e} (is git installed?)"))?;
    if let (Some(b), Some(mut w)) = (input, child.stdin.take()) {
        let b = b.to_vec();
        std::thread::spawn(move || {
            let _ = w.write_all(&b);
        });
    }
    let o = child.wait_with_output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    Ok(o.stdout)
}

fn text(b: Vec<u8>) -> String {
    String::from_utf8_lossy(&b).trim().to_string()
}

impl LocalHistory {
    /// The store of the project at `root` (created on first use).
    pub fn open(root: &Path) -> Result<Self, String> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let base = crate::settings::config_dir().ok_or("no config directory")?.join("local-history");
        Self::open_in(&root, &base)
    }

    /// The store of the project at `root` if anything was recorded yet
    /// (readers: never create it while the recorder may be creating it).
    pub fn existing(root: &Path) -> Option<Self> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let base = crate::settings::config_dir()?.join("local-history");
        let id = &crate::tools::sha256_hex(root.to_string_lossy().as_bytes())[..16];
        base.join(id).join("HEAD").is_file().then(|| Self { dir: base.join(id), root })
    }

    /// The store of `root` under `base` (tests).
    pub fn open_in(root: &Path, base: &Path) -> Result<Self, String> {
        let root = &root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let id = &crate::tools::sha256_hex(root.to_string_lossy().as_bytes())[..16];
        let dir = base.join(id);
        if !dir.join("HEAD").is_file() {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            run(&dir, &["init", "-q", "--bare"], None)?;
            // For a person looking in the folder: which project this is.
            let _ = std::fs::write(dir.join("project.txt"), format!("{}\n", root.display()));
        }
        Ok(Self { root: root.to_path_buf(), dir })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Bytes the store takes on disk (its objects are compressed, and a file
    /// is stored once per different content).
    pub fn disk_size(&self) -> u64 {
        fn walk(p: &Path) -> u64 {
            std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| match e.file_type() {
                Ok(t) if t.is_dir() => walk(&e.path()),
                _ => e.metadata().map(|m| m.len()).unwrap_or(0),
            }).sum()).unwrap_or(0)
        }
        walk(&self.dir)
    }

    /// Record every file of `dir` (inside the project) as it is now, as one
    /// decision labelled "Snapshot: <label>"; files the store has that are
    /// gone from the disk are recorded as deleted. Returns (entry id: None
    /// when nothing changed since the last one, decision id, files).
    pub fn snapshot(&self, dir: &Path, label: &str) -> Result<(Option<String>, String, usize), String> {
        let found = project_files(dir);
        let n = found.len();
        let mut files: Vec<(String, Option<Vec<u8>>)> = found.iter().filter_map(|f| Some((self.rel(f)?, Some(std::fs::read(f).ok()?)))).collect();
        for r in self.files_at("HEAD", self.rel(dir).as_deref()).unwrap_or_default() {
            if !self.root.join(&r).exists() {
                files.push((r, None));
            }
        }
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let decision = format!("{ms:x}");
        let id = self.record_in(&files, &format!("Snapshot: {label}"), Some(&decision), Some(label))?;
        Ok((id, decision, n))
    }

    /// `path` relative to the project (`/` separators); None outside it.
    pub fn rel(&self, path: &Path) -> Option<String> {
        let p = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let r = p.strip_prefix(&self.root).ok()?.to_string_lossy().replace('\\', "/");
        (!r.is_empty()).then_some(r)
    }

    fn head(&self) -> Option<String> {
        run(&self.dir, &["rev-parse", "-q", "--verify", "HEAD"], None).ok().map(text).filter(|s| !s.is_empty())
    }

    /// Is `rel` in the store already?
    pub fn knows(&self, rel: &str) -> bool {
        run(&self.dir, &["ls-files", "--cached", "--", rel], None).map(text).is_ok_and(|s| !s.is_empty())
    }

    /// Record files (project-relative path, contents; None = deleted) with a
    /// label. Nothing is written when they are as last recorded. Returns the
    /// new entry's id.
    pub fn record(&self, files: &[(String, Option<Vec<u8>>)], label: &str) -> Result<Option<String>, String> {
        self.record_in(files, label, None, None)
    }

    /// Like [`Self::record`], as part of a decision (with what was asked for).
    pub fn record_in(&self, files: &[(String, Option<Vec<u8>>)], label: &str, decision: Option<&str>, request: Option<&str>) -> Result<Option<String>, String> {
        self.record_impl(files, label, decision, request, false)
    }

    /// Like [`Self::record_in`], an entry even when nothing changed since the
    /// last one: a restore point asked for must exist to be restored to
    /// (the files may all be recorded already, by a scan).
    pub fn record_point(&self, files: &[(String, Option<Vec<u8>>)], label: &str, decision: Option<&str>, request: Option<&str>) -> Result<Option<String>, String> {
        self.record_impl(files, label, decision, request, true)
    }

    fn record_impl(&self, files: &[(String, Option<Vec<u8>>)], label: &str, decision: Option<&str>, request: Option<&str>, always: bool) -> Result<Option<String>, String> {
        for (rel, content) in files {
            match content {
                Some(b) => {
                    let sha = text(run(&self.dir, &["hash-object", "-w", "--stdin"], Some(b))?);
                    run(&self.dir, &["update-index", "--add", "--cacheinfo", &format!("100644,{sha},{rel}")], None)?;
                }
                None => {
                    // Mode 0 removes the entry (--force-remove wants a work tree).
                    let line = format!("0 0000000000000000000000000000000000000000\t{rel}\n");
                    run(&self.dir, &["update-index", "--index-info"], Some(line.as_bytes()))?;
                }
            }
        }
        let tree = text(run(&self.dir, &["write-tree"], None)?);
        let head = self.head();
        if !always
            && let Some(h) = &head
            && run(&self.dir, &["rev-parse", &format!("{h}^{{tree}}")], None).map(text).ok().as_deref() == Some(tree.as_str())
        {
            return Ok(None);
        }
        let mut msg = label.replace('\n', " ");
        if decision.is_some() || request.is_some() {
            msg.push('\n');
        }
        if let Some(d) = decision {
            msg.push_str(&format!("\nDecision: {d}"));
        }
        if let Some(r) = request.map(|r| r.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|r| !r.is_empty()) {
            let r: String = r.chars().take(500).collect();
            msg.push_str(&format!("\nRequest: {r}"));
        }
        let mut args = vec!["commit-tree", tree.as_str(), "-m", msg.as_str()];
        if let Some(h) = &head {
            args.extend(["-p", h.as_str()]);
        }
        let id = text(run(&self.dir, &args, None)?);
        run(&self.dir, &["update-ref", "HEAD", &id], None)?;
        Ok(Some(id))
    }

    /// Forget entries older than `keep_secs` (the oldest kept one still holds
    /// every file as it was then, so nothing newer loses its "before"). At
    /// most once a day per store; returns how many entries were dropped.
    /// Record what changed on disk since the last scan — files written by
    /// anything but kernway (a command an agent ran, a script, another
    /// editor, `git checkout`) — labelled `label`, in `decision`. The first
    /// scan of a project records every file as "Original version" (once: the
    /// store keeps them), so a later change can always be shown and undone.
    ///
    /// Only the files' size and time are read to find the changes (fast
    /// enough every few seconds); their contents only for the changed ones,
    /// hashed by one `git` call whatever their number. Returns the entry (None:
    /// nothing changed) and how many files changed.
    pub fn scan(&self, label: &str, decision: Option<&str>, request: Option<&str>) -> Result<(Option<String>, usize), String> {
        let before = self.stamps();
        let first = before.is_none();
        let before = before.unwrap_or_default();
        let now = scan_stamps(&self.root);
        let mut changed: Vec<String> = now.iter().filter(|(r, s)| before.get(*r) != Some(s)).map(|(r, _)| r.clone()).collect();
        changed.sort();
        let gone: Vec<String> = before.keys().filter(|r| !now.contains_key(*r)).cloned().collect();
        let n = changed.len() + gone.len();
        let id = if n == 0 { None } else { self.record_disk(&changed, &gone, if first { "Original version" } else { label }, decision, request)? };
        self.save_stamps(&now);
        Ok((id, n))
    }

    /// The stamps of the last scan (None: never scanned).
    fn stamps(&self) -> Option<HashMap<String, (u128, u64)>> {
        serde_json::from_str(&std::fs::read_to_string(self.dir.join("kernway-stamps.json")).ok()?).ok()
    }

    fn save_stamps(&self, s: &HashMap<String, (u128, u64)>) {
        if let Ok(t) = serde_json::to_string(s) {
            let tmp = self.dir.join("kernway-stamps.json.tmp");
            if std::fs::write(&tmp, t).is_ok() {
                let _ = std::fs::rename(&tmp, self.dir.join("kernway-stamps.json"));
            }
        }
    }

    /// Record files as they are on disk (`changed`) and as deleted (`gone`),
    /// with one `hash-object` and one `update-index` for all of them.
    fn record_disk(&self, changed: &[String], gone: &[String], label: &str, decision: Option<&str>, request: Option<&str>) -> Result<Option<String>, String> {
        let mut lines = String::new();
        if !changed.is_empty() {
            let paths: String = changed.iter().map(|r| format!("{}\n", self.root.join(r).display())).collect();
            let shas = text(run(&self.dir, &["hash-object", "-w", "--no-filters", "--stdin-paths"], Some(paths.as_bytes()))?);
            for (rel, sha) in changed.iter().zip(shas.lines()) {
                lines.push_str(&format!("100644 {sha}\t{rel}\n"));
            }
        }
        for rel in gone {
            lines.push_str(&format!("0 0000000000000000000000000000000000000000\t{rel}\n"));
        }
        // Commit the index as `record_in` does (no files to add there: done here).
        run(&self.dir, &["update-index", "--add", "--index-info"], Some(lines.as_bytes()))?;
        self.record_in(&[], label, decision, request)
    }

    pub fn prune(&self, keep_secs: i64, now: i64) -> Result<usize, String> {
        let stamp = self.dir.join("last-prune");
        if std::fs::read_to_string(&stamp).ok().and_then(|t| t.trim().parse::<i64>().ok()).is_some_and(|t| now - t < 24 * 3600) {
            return Ok(0);
        }
        let _ = std::fs::write(&stamp, now.to_string());
        if self.head().is_none() {
            return Ok(0);
        }
        let list = text(run(&self.dir, &["rev-list", "--reverse", "--format=%H %at", "HEAD"], None)?);
        let commits: Vec<(String, i64)> = list.lines().filter(|l| !l.starts_with("commit ")).filter_map(|l| l.split_once(' ').and_then(|(h, t)| Some((h.to_string(), t.parse().ok()?)))).collect();
        let cut = now - keep_secs;
        let Some(first_kept) = commits.iter().position(|(_, t)| *t >= cut) else {
            // Everything is old: keep the last entry only.
            return self.rebuild(&commits[commits.len().saturating_sub(1)..]).map(|_| commits.len().saturating_sub(1));
        };
        if first_kept == 0 {
            return Ok(0);
        }
        self.rebuild(&commits[first_kept..])?;
        Ok(first_kept)
    }

    /// Make `kept` (oldest first) the whole history: the first becomes the root.
    fn rebuild(&self, kept: &[(String, i64)]) -> Result<(), String> {
        let mut parent: Option<String> = None;
        for (id, time) in kept {
            let tree = text(run(&self.dir, &["rev-parse", &format!("{id}^{{tree}}")], None)?);
            let msg = String::from_utf8_lossy(&run(&self.dir, &["log", "-1", "--format=%B", id], None)?).trim_end().to_string();
            let mut args = vec!["commit-tree", tree.as_str(), "-m", msg.as_str()];
            if let Some(p) = &parent {
                args.extend(["-p", p.as_str()]);
            }
            parent = Some(text(run_at(&self.dir, &args, None, Some(*time))?));
        }
        if let Some(head) = parent {
            run(&self.dir, &["update-ref", "HEAD", &head], None)?;
            let _ = run(&self.dir, &["reflog", "expire", "--expire=now", "--all"], None);
            let _ = run(&self.dir, &["gc", "-q", "--prune=now"], None);
        }
        Ok(())
    }

    /// Entries, newest first — of one file or folder (`rel`), or all.
    pub fn log(&self, rel: Option<&str>, max: usize) -> Result<Vec<Entry>, String> {
        self.log_with(&[], rel, max)
    }

    /// `git log` of the store with extra options (a search), parsed.
    fn log_with(&self, extra: &[&str], rel: Option<&str>, max: usize) -> Result<Vec<Entry>, String> {
        if self.head().is_none() {
            return Ok(vec![]);
        }
        let n = format!("-n{max}");
        let mut args = vec!["log", "--name-only", &n, "--format=%x1e%H%x1f%at%x1f%B%x1f"];
        args.extend_from_slice(extra);
        if let Some(r) = rel {
            args.extend(["--", r]);
        }
        let out = String::from_utf8_lossy(&run(&self.dir, &args, None)?).into_owned();
        Ok(out
            .split('\u{1e}')
            .filter(|r| !r.trim().is_empty())
            .filter_map(|rec| {
                let mut f = rec.splitn(4, '\u{1f}');
                let id = f.next()?.trim().to_string();
                let time = f.next()?.trim().parse().ok()?;
                let body = f.next()?.trim();
                let label = body.lines().next().unwrap_or("").trim().to_string();
                let trailer = |k: &str| body.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
                let (decision, request) = (trailer("Decision: "), trailer("Request: "));
                let files = f.next().unwrap_or("").lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
                Some(Entry { id, time, label, files, decision, request })
            })
            .collect())
    }

    /// Entries whose label or request mentions `query`, or whose change added
    /// or removed a line containing it (case-insensitive), newest first.
    pub fn search(&self, query: &str, rel: Option<&str>, max: usize) -> Result<Vec<Entry>, String> {
        let q = query.trim();
        if q.is_empty() {
            return self.log(rel, max);
        }
        let grep = format!("--grep={q}");
        let mut out = self.log_with(&["--regexp-ignore-case", "--fixed-strings", &grep], rel, max)?;
        let pick = format!("-G{}", regex::escape(q));
        for e in self.log_with(&["--regexp-ignore-case", &pick], rel, max)? {
            if !out.iter().any(|x| x.id == e.id) {
                out.push(e);
            }
        }
        out.sort_by(|a, b| b.time.cmp(&a.time));
        out.truncate(max);
        Ok(out)
    }

    /// The entries of a decision, newest first.
    pub fn decision(&self, decision: &str) -> Result<Vec<Entry>, String> {
        let g = format!("--grep=^Decision: {}$", regex::escape(decision));
        Ok(self.log_with(&[&g], None, 5000)?.into_iter().filter(|e| e.decision.as_deref() == Some(decision)).collect())
    }

    /// What `entries` (one decision, or one entry) changed, per file: the
    /// contents before the first of them and after the last.
    pub fn changes(&self, entries: &[Entry]) -> Vec<Change> {
        let mut files: Vec<String> = vec![];
        for e in entries {
            for f in &e.files {
                if !files.contains(f) {
                    files.push(f.clone());
                }
            }
        }
        files
            .into_iter()
            .map(|rel| {
                // Newest first: the last entry touching it is the first found.
                let touching: Vec<&Entry> = entries.iter().filter(|e| e.files.contains(&rel)).collect();
                let after = touching.first().and_then(|e| self.content(&e.id, &rel));
                let before = touching.last().and_then(|e| self.content(&format!("{}^", e.id), &rel));
                Change { rel, before, after }
            })
            .collect()
    }

    /// Versions of the function / class `name` in `rel`, newest first: each
    /// entry where its text differs from the one before (None: it did not exist).
    pub fn symbol_versions(&self, rel: &str, name: &str, max: usize) -> Result<Vec<(Entry, Option<String>)>, String> {
        let mut out: Vec<(Entry, Option<String>)> = vec![];
        let log = self.log(Some(rel), 400)?;
        let texts: Vec<Option<String>> = log.iter().map(|e| self.content(&e.id, rel).and_then(|b| symbol_text(&String::from_utf8_lossy(&b), name))).collect();
        for (k, e) in log.into_iter().enumerate() {
            if texts.get(k + 1) != Some(&texts[k]) {
                out.push((e, texts[k].clone()));
                if out.len() >= max {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Every file the store had at an entry (all recorded files, as they
    /// were then), under the folder `rel` (None: the whole project).
    pub fn files_at(&self, id: &str, rel: Option<&str>) -> Result<Vec<String>, String> {
        let mut args = vec!["ls-tree", "-r", "--name-only", id];
        if let Some(r) = rel {
            args.extend(["--", r]);
        }
        Ok(String::from_utf8_lossy(&run(&self.dir, &args, None)?).lines().map(str::to_string).filter(|l| !l.is_empty()).collect())
    }

    /// A file's contents in an entry (None: it did not exist then).
    pub fn content(&self, id: &str, rel: &str) -> Option<Vec<u8>> {
        run(&self.dir, &["show", &format!("{id}:{rel}")], None).ok()
    }

    /// What an entry changed in `rel` (or in every file): a unified diff
    /// against the entry before it.
    pub fn diff(&self, id: &str, rel: Option<&str>) -> Result<String, String> {
        let mut args = vec!["show", "--format=", "--no-color", "-M", id];
        if let Some(r) = rel {
            args.extend(["--", r]);
        }
        Ok(String::from_utf8_lossy(&run(&self.dir, &args, None)?).into_owned())
    }

    /// From an entry to the file as it is now on disk: a unified diff.
    pub fn diff_to_now(&self, id: &str, rel: &str) -> Result<String, String> {
        let then = self.content(id, rel).unwrap_or_default();
        let now = std::fs::read(self.root.join(rel)).unwrap_or_default();
        unified(rel, &then, &now)
    }
}

/// The files a scan watches, by project-relative path: (modified time in
/// ns, size). As [`project_files`], without what must never be copied
/// (`.kernway/secrets.json`) or is kernway's own output (index, logs,
/// agent), and only files up to 2 MB (sources, not data dumps).
fn scan_stamps(root: &Path) -> HashMap<String, (u128, u64)> {
    let mut out = HashMap::new();
    for e in ignore::WalkBuilder::new(root).hidden(false).git_ignore(true).git_global(false).require_git(false).filter_entry(|e| e.file_name() != ".git").build().flatten() {
        let Ok(m) = e.metadata() else { continue };
        if !m.is_file() || m.len() > 2 * 1024 * 1024 {
            continue;
        }
        let Ok(rel) = e.path().strip_prefix(root) else { continue };
        let rel = rel.to_string_lossy().replace('\\', "/");
        if rel == ".kernway/secrets.json" || [".kernway/index/", ".kernway/logs/", ".kernway/agent/"].iter().any(|d| rel.starts_with(d)) {
            continue;
        }
        let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        out.insert(rel, (t, m.len()));
        if out.len() >= 50_000 {
            break;
        }
    }
    out
}

/// The files of `dir` Local History keeps: what git would see (.gitignore
/// respected, so build output stays out), up to 20 MB each, at most 50 000.
pub fn project_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in ignore::WalkBuilder::new(dir).hidden(false).git_ignore(true).git_global(false).require_git(false).filter_entry(|e| e.file_name() != ".git").build().flatten() {
        if e.file_type().is_some_and(|t| t.is_file()) && e.metadata().is_ok_and(|m| m.len() <= 20 * 1024 * 1024) {
            out.push(e.into_path());
            if out.len() >= 50_000 {
                break;
            }
        }
    }
    out
}

fn human(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.2} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

/// `kernway history snapshot [dir] [-m label]` / `kernway history size [dir]`:
/// a restore point from the command line (kernway need not run), and what the
/// store takes on disk. Returns the exit code.
pub fn cli(args: &[String]) -> i32 {
    let dir = args.iter().skip(1).find(|a| !a.starts_with('-') && args.iter().position(|x| x == "-m").is_none_or(|i| args.get(i + 1) != Some(a))).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let dir = dir.canonicalize().unwrap_or(dir);
    // The project: the folder holding .kernway (or .git), else `dir` itself.
    let root = dir.ancestors().find(|a| a.join(".kernway").is_dir() || a.join(".git").exists()).unwrap_or(&dir).to_path_buf();
    let open = || LocalHistory::open(&root);
    match args.first().map(String::as_str) {
        Some("snapshot") => {
            let label = args.iter().position(|a| a == "-m").and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| "from the command line".into());
            let h = match open() {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("kernway: {e}");
                    return 1;
                }
            };
            let before = h.disk_size();
            let t = std::time::Instant::now();
            match h.snapshot(&dir, &label) {
                Ok((id, decision, n)) => {
                    let after = h.disk_size();
                    match id {
                        Some(id) => println!("snapshot {} ({decision}): {n} files, {:.1}s; this snapshot added {}, store now {}", &id[..10.min(id.len())], t.elapsed().as_secs_f64(), human(after.saturating_sub(before)), human(after)),
                        None => println!("nothing changed since the last entry ({n} files); store {}", human(after)),
                    }
                    0
                }
                Err(e) => {
                    eprintln!("kernway: snapshot failed: {e}");
                    1
                }
            }
        }
        Some("size") => match LocalHistory::existing(&root) {
            Some(h) => {
                let n = h.log(None, 1_000_000).map(|l| l.len()).unwrap_or(0);
                println!("{}: {} in {n} entries ({})", root.display(), human(h.disk_size()), h.dir.display());
                0
            }
            None => {
                println!("{}: nothing recorded yet", root.display());
                0
            }
        },
        _ => {
            eprintln!("usage: kernway history snapshot [dir] [-m label] | kernway history size [dir]");
            2
        }
    }
}

/// Undo a change in text that may have changed since: `now` with the change
/// `after` ← `before` taken back (`git merge-file`). Returns the text and the
/// number of conflicts (marked in the text, as Git does).
pub fn merge3(now: &[u8], after: &[u8], before: &[u8]) -> Result<(Vec<u8>, usize), String> {
    if now == after {
        return Ok((before.to_vec(), 0));
    }
    let tmp = std::env::temp_dir().join(format!("kernway-lh-merge-{}-{}", std::process::id(), crate::tools::sha256_hex(now).get(..8).unwrap_or("x")));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let (a, b, c) = (tmp.join("now"), tmp.join("after"), tmp.join("before"));
    std::fs::write(&a, now).map_err(|e| e.to_string())?;
    std::fs::write(&b, after).map_err(|e| e.to_string())?;
    std::fs::write(&c, before).map_err(|e| e.to_string())?;
    let o = studio_sys::process::command("git").args(["merge-file", "-p", "-L", "now", "-L", "after the change", "-L", "before the change"]).arg(&a).arg(&b).arg(&c).env("LC_ALL", "C").output().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&tmp);
    match o.status.code() {
        Some(n) if (0..128).contains(&n) => Ok((o.stdout, n as usize)),
        _ => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
    }
}

/// Is `w` at `i` in `line` a whole identifier?
fn ident_at(line: &str, i: usize, w: &str) -> bool {
    let ok = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '$'));
    ok(line[..i].chars().next_back()) && ok(line[i + w.len()..].chars().next())
}

/// The lines (first, last; 0-based, inclusive) of the function / method /
/// class `name` in `text`, with the comments and annotations right above it.
/// Braces end it in C-like languages, indentation in Python-like ones.
pub fn symbol_range(text: &str, name: &str) -> Option<(usize, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    let kw = ["class", "struct", "enum", "interface", "trait", "impl", "object", "record", "type", "fn", "def", "func", "function", "fun", "sub", "procedure"];
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut best: Option<usize> = None;
    for (k, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        if t.starts_with("//") || t.starts_with('#') && !t.starts_with("#[") || t.starts_with('*') || t.starts_with("return") {
            continue;
        }
        let Some(i) = l.match_indices(name).map(|(i, _)| i).find(|&i| ident_at(l, i, name)) else { continue };
        let before = &l[..i];
        let after = l[i + name.len()..].trim_start();
        let keyword = before.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|w| !w.is_empty()).any(|w| kw.contains(&w));
        let call_like = after.starts_with('(') || after.starts_with('<');
        // A call is `x = name(...)` / `name(...);`: a definition has a type or keyword before it, and no `;` / `.` call shape.
        // JS / TS class methods: `total(): number {` — nothing before the name, a body after the `)`.
        let method_shorthand = before.trim().is_empty() && after.starts_with('(') && after.rfind(')').is_some_and(|p| {
            let rest = after[p + 1..].trim_start();
            rest.starts_with('{') || rest.starts_with(':') && rest.trim_end().ends_with('{')
        });
        let decl_before = keyword || method_shorthand || before.trim_end().ends_with(|c: char| c.is_alphanumeric() || c == '>' || c == ']' || c == '*' || c == '&');
        let rest = lines[k..lines.len().min(k + 4)].join("\n");
        let opens = rest.find('{').is_some_and(|b| rest.find(';').is_none_or(|s| b < s)) || l.trim_end().ends_with(':') || rest.contains("=>") || rest.contains(" = ");
        let assigns = before.contains('=') || before.trim_end().ends_with('.') || before.contains("new ");
        if (keyword || call_like && decl_before) && opens && !assigns {
            if best.is_none_or(|b| indent(lines[b]) > indent(l)) {
                best = Some(k);
            }
        }
    }
    let start = best?;
    let base = indent(lines[start]);
    // End: matching braces from the start, else the indented block.
    let mut end = start;
    let mut depth = 0i32;
    let mut seen = false;
    let mut found = false;
    'outer: for (k, l) in lines.iter().enumerate().skip(start) {
        let mut q: Option<char> = None;
        let mut prev = ' ';
        for c in l.chars() {
            match q {
                Some(x) => {
                    if c == x && prev != '\\' {
                        q = None;
                    }
                }
                None if c == '"' || c == '\'' || c == '`' => q = Some(c),
                None if c == '/' && prev == '/' => break,
                None if c == '{' => {
                    depth += 1;
                    seen = true;
                }
                None if c == '}' => {
                    depth -= 1;
                    if seen && depth == 0 {
                        end = k;
                        found = true;
                        break 'outer;
                    }
                }
                _ => {}
            }
            prev = c;
        }
        if !seen && k > start + 3 {
            break;
        }
    }
    if !found {
        if !lines[start].trim_end().ends_with(':') && !seen {
            // One-line definitions (`fn f() -> X = …`, `def f(): …`).
            end = start;
        } else {
            end = start;
            for (k, l) in lines.iter().enumerate().skip(start + 1) {
                if l.trim().is_empty() {
                    continue;
                }
                if indent(l) <= base {
                    break;
                }
                end = k;
            }
        }
    }
    // Annotations, attributes and doc comments right above.
    let mut first = start;
    while first > 0 {
        let t = lines[first - 1].trim_start();
        if t.starts_with('@') || t.starts_with("#[") || t.starts_with("///") || t.starts_with("//") || t.starts_with("/**") || t.starts_with("* ") || t == "*/" || t.starts_with("*/") || t == "*" || t.starts_with('#') && !t.starts_with("#!") && !t.starts_with("#include") {
            first -= 1;
        } else {
            break;
        }
    }
    Some((first, end))
}

/// The text of `name` in `text` (see [`symbol_range`]).
pub fn symbol_text(text: &str, name: &str) -> Option<String> {
    let (a, b) = symbol_range(text, name)?;
    Some(text.lines().skip(a).take(b - a + 1).collect::<Vec<_>>().join("\n"))
}

/// `text` with `name` replaced by `new` (a symbol's text from another version).
pub fn replace_symbol(text: &str, name: &str, new: &str) -> Option<String> {
    let (a, b) = symbol_range(text, name)?;
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<&str> = lines[..a].to_vec();
    out.extend(new.lines());
    out.extend_from_slice(&lines[b + 1..]);
    let mut s = out.join("\n");
    if text.ends_with('\n') {
        s.push('\n');
    }
    Some(s)
}

/// `git diff --no-index` of two texts, as `a/<rel>` → `b/<rel>`.
pub fn unified(rel: &str, a: &[u8], b: &[u8]) -> Result<String, String> {
    let tmp = std::env::temp_dir().join(format!("kernway-lh-{}-{}", std::process::id(), crate::tools::sha256_hex(rel.as_bytes()).get(..8).unwrap_or("x")));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let (fa, fb) = (tmp.join("then"), tmp.join("now"));
    std::fs::write(&fa, a).map_err(|e| e.to_string())?;
    std::fs::write(&fb, b).map_err(|e| e.to_string())?;
    let o = studio_sys::process::command("git").args(["diff", "--no-index", "--no-color"]).arg(&fa).arg(&fb).env("LC_ALL", "C").output().map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&tmp);
    let d = String::from_utf8_lossy(&o.stdout).into_owned();
    // The temporary names → the file's.
    let (pa, pb) = (fa.to_string_lossy().trim_start_matches('/').to_string(), fb.to_string_lossy().trim_start_matches('/').to_string());
    Ok(d.replace(&pa, rel).replace(&pb, rel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_keeps_the_project_once_and_only_what_changed() {
        let t = std::env::temp_dir().join(format!("kw-lh-snap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let proj = t.join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(proj.join("target")).unwrap();
        std::fs::write(proj.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(proj.join("src/a.rs"), "fn a() {}\n").unwrap();
        std::fs::write(proj.join("src/b.rs"), "fn b() {}\n").unwrap();
        std::fs::write(proj.join("target/big.bin"), vec![0u8; 4096]).unwrap();
        let h = LocalHistory::open_in(&proj, &t.join("store")).unwrap();
        let (id, _, n) = h.snapshot(&proj, "first").unwrap();
        assert!(id.is_some());
        assert_eq!(n, 3, ".gitignore'd build output stays out");
        assert!(h.files_at("HEAD", None).unwrap().iter().all(|f| !f.starts_with("target/")));
        // Nothing changed: no new entry, nothing added.
        let size = h.disk_size();
        assert_eq!(h.snapshot(&proj, "again").unwrap().0, None);
        assert_eq!(h.disk_size(), size);
        // A file gone: gone in the next snapshot; the other one is still there.
        std::fs::remove_file(proj.join("src/b.rs")).unwrap();
        let (id, _, _) = h.snapshot(&proj, "b removed").unwrap();
        let id = id.unwrap();
        assert_eq!(h.files_at(&id, None).unwrap(), [".gitignore", "src/a.rs"]);
        assert_eq!(h.log(None, 10).unwrap()[0].label, "Snapshot: b removed");
        let _ = std::fs::remove_dir_all(&t);
    }

    /// Purpose: files changed outside kernway (a command, a script) reach
    /// Local History with what changed them, the earlier text kept.
    /// Input: a project scanned once; then `sed -i` rewrites a.rs, b.rs is
    /// deleted, c.rs created, secrets.json and ignored output written.
    /// Expected: first scan = "Original version" of every file; second = one
    /// entry labelled with the command, holding a.rs (diff shows the old
    /// line), b.rs gone, c.rs; secrets and target/ never copied; a scan with
    /// nothing new adds nothing.
    #[test]
    fn changes_made_outside_kernway_are_recorded_with_their_command() {
        let t = std::env::temp_dir().join(format!("kw-lh-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let proj = t.join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(proj.join(".kernway")).unwrap();
        std::fs::write(proj.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(proj.join("src/a.rs"), "fn total() -> u32 { 9 }\n").unwrap();
        std::fs::write(proj.join("src/b.rs"), "fn b() {}\n").unwrap();
        let h = LocalHistory::open_in(&proj, &t.join("store")).unwrap();
        let (first, n) = h.scan("External change", None, None).unwrap();
        assert!(first.is_some() && n == 3, "{n}");
        assert_eq!(h.log(None, 5).unwrap()[0].label, "Original version");
        // What an agent's command does: rewrite, delete, create.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let ok = studio_sys::process::command("sed").args(["-i.bak", "s/9/10/", "src/a.rs"]).current_dir(&proj).status().unwrap().success();
        assert!(ok);
        std::fs::remove_file(proj.join("src/a.rs.bak")).unwrap();
        std::fs::remove_file(proj.join("src/b.rs")).unwrap();
        std::fs::write(proj.join("src/c.rs"), "fn c() {}\n").unwrap();
        std::fs::write(proj.join(".kernway/secrets.json"), "{\"password\":\"x\"}").unwrap();
        std::fs::create_dir_all(proj.join("target")).unwrap();
        std::fs::write(proj.join("target/out.bin"), "build").unwrap();
        let (id, n) = h.scan("Agent (MCP): sed -i s/9/10/ src/a.rs (run_task)", Some("d1"), Some("fix the total")).unwrap();
        let id = id.unwrap();
        assert_eq!(n, 3, "a.rs, b.rs, c.rs — not the secrets or build output");
        let e = &h.log(None, 1).unwrap()[0];
        assert_eq!((e.label.as_str(), e.decision.as_deref()), ("Agent (MCP): sed -i s/9/10/ src/a.rs (run_task)", Some("d1")));
        assert_eq!(h.files_at(&id, None).unwrap(), [".gitignore", "src/a.rs", "src/c.rs"]);
        let d = h.diff(&id, Some("src/a.rs")).unwrap();
        assert!(d.contains("-fn total() -> u32 { 9 }") && d.contains("+fn total() -> u32 { 10 }"), "{d}");
        assert!(h.content(&first.unwrap(), "src/b.rs").is_some(), "the deleted file is still in the earlier entry");
        assert!(h.files_at("HEAD", None).unwrap().iter().all(|f| !f.contains("secrets") && !f.starts_with("target/")));
        assert_eq!(h.scan("External change", None, None).unwrap(), (None, 0), "nothing new: nothing recorded");
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn records_only_changes_and_shows_them() {
        let t = std::env::temp_dir().join(format!("kw-lh-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let proj = t.join("proj");
        std::fs::create_dir_all(proj.join("src")).unwrap();
        // The project's own repository must stay untouched.
        studio_sys::process::command("git").args(["init", "-q"]).current_dir(&proj).status().unwrap();
        let h = LocalHistory::open_in(&proj, &t.join("store")).unwrap();
        let f = proj.join("src/a.rs");
        std::fs::write(&f, "fn a() {}\n").unwrap();
        let rel = h.rel(&f).unwrap();
        assert_eq!(rel, "src/a.rs");
        assert!(!h.knows(&rel));
        let first = h.record(&[(rel.clone(), Some(b"fn a() {}\n".to_vec()))], "Original version").unwrap();
        assert!(first.is_some());
        assert!(h.knows(&rel));
        // The same contents again: nothing new.
        assert_eq!(h.record(&[(rel.clone(), Some(b"fn a() {}\n".to_vec()))], "Saved").unwrap(), None);
        let second = h.record(&[(rel.clone(), Some(b"fn a() { b() }\n".to_vec()))], "Agent (MCP): edit_file").unwrap().unwrap();
        let log = h.log(Some(&rel), 10).unwrap();
        assert_eq!(log.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(), ["Agent (MCP): edit_file", "Original version"]);
        assert_eq!(log[0].files, ["src/a.rs"]);
        let d = h.diff(&second, Some(&rel)).unwrap();
        assert!(d.contains("-fn a() {}") && d.contains("+fn a() { b() }"), "{d}");
        assert_eq!(h.content(first.as_ref().unwrap(), &rel).unwrap(), b"fn a() {}\n");
        // To now: the disk still has the original.
        let d = h.diff_to_now(&second, &rel).unwrap();
        assert!(d.contains("+fn a() {}") && d.contains("a/src/a.rs"), "{d}");
        // Deleted.
        h.record(&[(rel.clone(), None)], "Deleted").unwrap().unwrap();
        assert!(h.content(&h.log(None, 1).unwrap()[0].id, &rel).is_none());
        // The project's repository has no commits and no staged files.
        let st = studio_sys::process::command("git").args(["status", "--porcelain"]).current_dir(&proj).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&st.stdout).trim(), "?? src/", "the project's git only sees the new file as untracked");
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn decisions_search_and_undo_keeping_later_edits() {
        let t = std::env::temp_dir().join(format!("kw-lh-dec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let proj = t.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let h = LocalHistory::open_in(&proj, &t.join("store")).unwrap();
        let a = "class Order {\n    int total() {\n        return sum;\n    }\n\n    void ship() {\n        send();\n    }\n}\n";
        h.record(&[("Order.java".into(), Some(a.into())), ("Note.md".into(), Some(b"notes\n".to_vec()))], "Original version").unwrap();
        let b = a.replace("return sum;", "return sum - discount();");
        h.record_in(&[("Order.java".into(), Some(b.clone().into()))], "Agent: Edit Order.java", Some("d1"), Some("add a discount to the order total")).unwrap();
        h.record_in(&[("Note.md".into(), Some(b"notes\ndiscount added\n".to_vec()))], "Agent: Edit Note.md", Some("d1"), Some("add a discount to the order total")).unwrap();
        // A later, unrelated edit by hand.
        let c = b.replace("send();", "send(); log();");
        h.record(&[("Order.java".into(), Some(c.clone().into()))], "Saved").unwrap();
        // Found by what was asked, and by what the code contained.
        let by_req = h.search("Discount to the order", None, 10).unwrap();
        assert_eq!(by_req.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(), ["Agent: Edit Note.md", "Agent: Edit Order.java"]);
        assert_eq!(by_req[0].request.as_deref(), Some("add a discount to the order total"));
        assert!(h.search("discount()", Some("Order.java"), 10).unwrap().iter().any(|e| e.decision.as_deref() == Some("d1")));
        // The decision: two files, before and after it.
        let d = h.decision("d1").unwrap();
        assert_eq!(d.len(), 2);
        let ch = h.changes(&d);
        let order = ch.iter().find(|c| c.rel == "Order.java").unwrap();
        assert_eq!(order.before.as_deref(), Some(a.as_bytes()));
        assert_eq!(order.after.as_deref(), Some(b.as_bytes()));
        // Undone on today's text: the discount goes, the later log() stays.
        let (undone, conflicts) = merge3(c.as_bytes(), order.after.as_deref().unwrap(), order.before.as_deref().unwrap()).unwrap();
        assert_eq!(conflicts, 0);
        assert_eq!(String::from_utf8(undone).unwrap(), a.replace("send();", "send(); log();"));
        // The function's versions.
        let v = h.symbol_versions("Order.java", "total", 10).unwrap();
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v[0].1.as_deref().unwrap().contains("discount()") && v[1].1.as_deref().unwrap().contains("return sum;"));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn old_entries_are_pruned_keeping_the_files() {
        let t = std::env::temp_dir().join(format!("kw-lh-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let proj = t.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let h = LocalHistory::open_in(&proj, &t.join("store")).unwrap();
        let day = 24 * 3600;
        let now = 1_800_000_000;
        // Three entries 10, 9 and 1 days old (dates set like the recorder would have).
        for (k, age) in [10, 9, 1].iter().enumerate() {
            let tree = { h.record(&[(format!("f{k}.txt"), Some(format!("v{k}").into_bytes()))], "x").unwrap(); text(run(&h.dir, &["rev-parse", "HEAD^{tree}"], None).unwrap()) };
            let parent = if k == 0 { None } else { h.log(None, 1).unwrap().first().map(|e| e.id.clone()) };
            let label = format!("entry {k}\n\nDecision: d{k}");
            let mut args = vec!["commit-tree", tree.as_str(), "-m", label.as_str()];
            let p;
            if let Some(x) = parent.filter(|_| k > 0) {
                p = x;
                args.extend(["-p", p.as_str()]);
            }
            let id = text(run_at(&h.dir, &args, None, Some(now - age * day)).unwrap());
            run(&h.dir, &["update-ref", "HEAD", &id], None).unwrap();
        }
        assert_eq!(h.log(None, 10).unwrap().iter().filter(|e| e.label.starts_with("entry")).count(), 3);
        let dropped = h.prune(7 * day, now).unwrap();
        let log = h.log(None, 10).unwrap();
        assert_eq!(log.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(), ["entry 2"], "dropped {dropped}");
        assert_eq!(log[0].decision.as_deref(), Some("d2"), "trailers kept");
        assert_eq!(log[0].time, now - day, "dates kept");
        // The files of the dropped entries are still in the kept one.
        assert_eq!(h.content(&log[0].id, "f0.txt").unwrap(), b"v0");
        // Not again the same day.
        assert_eq!(h.prune(0, now + 60).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn symbols_in_several_languages() {
        let java = "class A {\n    /** Total. */\n    @Override\n    public int total(int x) {\n        if (x > 0) { return x; }\n        return 0;\n    }\n    int other() { return total(1); }\n}\n";
        assert_eq!(symbol_range(java, "total"), Some((1, 6)));
        assert_eq!(symbol_range(java, "A"), Some((0, 8)));
        let rust = "/// Adds.\npub fn add(a: i32) -> i32 {\n    let s = \"}\";\n    a + 1\n}\nfn main() { add(1); }\n";
        assert_eq!(symbol_range(rust, "add"), Some((0, 4)));
        let py = "import x\n\n@cache\ndef total(items):\n    s = 0\n\n    for i in items:\n        s += i\n    return s\n\nprint(total([1]))\n";
        assert_eq!(symbol_range(py, "total"), Some((2, 8)));
        let js = "const a = 1;\nfunction total(xs) {\n  return xs.reduce((s, x) => s + x, 0);\n}\nconsole.log(total([1]));\n";
        assert_eq!(symbol_range(js, "total"), Some((1, 3)));
        assert_eq!(replace_symbol(rust, "add", "fn add(a: i32) -> i32 {\n    a + 2\n}").unwrap(), "fn add(a: i32) -> i32 {\n    a + 2\n}\nfn main() { add(1); }\n");
        assert_eq!(symbol_range(js, "missing"), None);
        let go = "package main\n\n// Total sums.\nfunc Total(xs []int) int {\n\ts := 0\n\tfor _, x := range xs {\n\t\ts += x\n\t}\n\treturn s\n}\n\nfunc main() { Total(nil) }\n";
        assert_eq!(symbol_range(go, "Total"), Some((2, 9)));
        let kt = "class Order {\n    fun total(): Int {\n        return sum\n    }\n    fun ship() = send()\n}\n";
        assert_eq!(symbol_range(kt, "total"), Some((1, 3)));
        assert_eq!(symbol_range(kt, "ship"), Some((4, 4)));
        let cs = "public class Order\n{\n    public int Total()\n    {\n        return Sum;\n    }\n}\n";
        assert_eq!(symbol_range(cs, "Total"), Some((2, 5)));
        let ts = "export class Cart {\n  total(): number {\n    return this.items.length;\n  }\n  add(x: Item) { this.items.push(x); }\n}\nconst c = new Cart();\nc.total();\n";
        assert_eq!(symbol_range(ts, "total"), Some((1, 3)));
        assert_eq!(symbol_range(ts, "Cart"), Some((0, 5)));
        let php = "<?php\nclass Order {\n    public function total(): int {\n        return $this->sum;\n    }\n}\n";
        assert_eq!(symbol_range(php, "total"), Some((2, 4)));
    }
}
