//! Local History in the window (src/history.rs is the store): what kernway
//! wrote to the project's files, when, and why — saves and auto-saves, quick
//! fixes, agents' edits (MCP tools and the Agent chat) — in a tab with the
//! changes as diffs and Revert, like IntelliJ's Local History.
//!
//! Recording happens on a worker thread, in order. The contents are read on
//! the UI thread at the moment of the change (before and after the write), so
//! a slow `git` never records a later state as an earlier one.

use super::App;
use crate::history::{Entry, LocalHistory};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};

/// One recording: files of a project and their contents (None = deleted).
struct Job {
    root: PathBuf,
    files: Vec<(PathBuf, Option<Vec<u8>>)>,
    label: String,
    /// A snapshot before kernway writes: labelled "Original version" for a
    /// file new to the history, "External change" when it changed outside kernway.
    before: bool,
    /// The decision it is part of, and what was asked for.
    decision: Option<(String, Option<String>)>,
    /// Not files: look for what changed on disk ([`LocalHistory::scan`]),
    /// recorded with `label`.
    scan: bool,
}

/// A command an agent ran through MCP (run_task, terminal_send…): what the
/// files it changes are recorded as, while it may still be changing them.
pub(super) struct Watch {
    label: String,
    decision: Option<(String, Option<String>)>,
    since: std::time::Instant,
}

/// How long after an agent's command its changes are still its own (a
/// build or a script can run a while); scans meanwhile are frequent.
const COMMAND_WATCH: std::time::Duration = std::time::Duration::from_secs(10 * 60);
const COMMAND_SCAN: std::time::Duration = std::time::Duration::from_secs(2);
/// Scans with no command running: changes from other editors, git, scripts.
const IDLE_SCAN: std::time::Duration = std::time::Duration::from_secs(30);

/// A decision being recorded: an agent's turn, a checkpoint an agent set, a
/// git action. Its entries are found, shown and undone together.
pub(super) struct Decision {
    pub id: String,
    pub request: Option<String>,
    /// The checkpoint's name (local_history_checkpoint `label`): what the
    /// agent's edits in it are listed as.
    pub label: Option<String>,
    /// Opened by the edits themselves (MCP without a checkpoint): ends after a pause.
    auto: bool,
    last: std::time::Instant,
}

/// How long Local History keeps entries.
const KEEP_DAYS: i64 = 7;

/// MCP edits without a checkpoint: one decision while they keep coming.
const AUTO_PAUSE: std::time::Duration = std::time::Duration::from_secs(120);
/// A checkpoint's decision ends when the agent sets another, or after this.
const CHECKPOINT_PAUSE: std::time::Duration = std::time::Duration::from_secs(30 * 60);

fn new_decision_id() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("{ms:x}")
}

#[derive(Default)]
pub(super) struct Recorder {
    tx: Option<Sender<Job>>,
    sent: u64,
    done: Arc<AtomicU64>,
    /// Why files are about to be saved (a quick fix's title, an agent's tool):
    /// the label of their next recording.
    pub pending: HashMap<PathBuf, Vec<String>>,
    /// Agent chat tools editing files: tool id → (label, files, contents before).
    pub agent_edits: HashMap<String, (String, Vec<PathBuf>)>,
    /// The decision agents' edits are recorded in now.
    pub decision: Option<Decision>,
    /// The agent's command whose changes scans are looking for.
    watch: Option<Watch>,
    /// When the project was last scanned for changes made outside kernway.
    last_scan: Option<std::time::Instant>,
    /// A scan was asked for (the window came back) while the recorder was
    /// busy: done as soon as it is free, not lost.
    scan_wanted: bool,
}

/// The Local History tab.
pub(super) struct View {
    /// A file, or a folder (the project root: everything).
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    pub sel: usize,
    /// Show the entry's own change, or the difference from the entry to now.
    pub to_now: bool,
    pub diff: String,
    pub error: Option<String>,
    /// The recordings count when loaded (reload when it grows).
    loaded_at: u64,
}

impl View {
    pub fn title(&self) -> String {
        format!("Local History: {}", self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
    }
}

fn worker() -> (Sender<Job>, Arc<AtomicU64>) {
    let (tx, rx) = channel::<Job>();
    let done = Arc::new(AtomicU64::new(0));
    let d = done.clone();
    std::thread::Builder::new()
        .name("local-history".into())
        .spawn(move || {
            let mut stores: HashMap<PathBuf, LocalHistory> = HashMap::new();
            for job in rx {
                if !stores.contains_key(&job.root)
                    && let Ok(h) = LocalHistory::open(&job.root)
                {
                    // Kept a week (IntelliJ keeps 5 working days); checked once a day.
                    let _ = h.prune(KEEP_DAYS * 24 * 3600, now());
                    stores.insert(job.root.clone(), h);
                }
                if let Some(h) = stores.get(&job.root)
                    && job.scan
                {
                    let (d, r) = job.decision.as_ref().map(|(d, r)| (Some(d.as_str()), r.as_deref())).unwrap_or((None, None));
                    let _ = h.scan(&job.label, d, r);
                } else if let Some(h) = stores.get(&job.root) {
                    let files: Vec<(String, Option<Vec<u8>>)> = job.files.into_iter().filter_map(|(p, c)| Some((h.rel(&p)?, c))).collect();
                    if job.before {
                        // New to the history: its original; else a change made outside kernway (if any).
                        let (new, known): (Vec<_>, Vec<_>) = files.into_iter().filter(|f| f.1.is_some()).partition(|f| !h.knows(&f.0));
                        if !new.is_empty() {
                            let _ = h.record(&new, "Original version");
                        }
                        if !known.is_empty() {
                            let _ = h.record(&known, "External change");
                        }
                    } else if !files.is_empty() {
                        let (d, r) = job.decision.as_ref().map(|(d, r)| (Some(d.as_str()), r.as_deref())).unwrap_or((None, None));
                        // A snapshot is a restore point: an entry even if nothing changed.
                        let _ = if job.label.starts_with("Snapshot: ") { h.record_point(&files, &job.label, d, r) } else { h.record_in(&files, &job.label, d, r) };
                    }
                }
                d.fetch_add(1, Ordering::SeqCst);
            }
        })
        .ok();
    (tx, done)
}

impl App {
    /// The project root `path` belongs to (no history outside the project).
    fn history_root(&self, path: &Path) -> Option<PathBuf> {
        let root = self.project.as_ref()?.root.canonicalize().ok()?;
        let p = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        p.starts_with(&root).then_some(root)
    }

    fn history_send(&mut self, root: PathBuf, files: Vec<(PathBuf, Option<Vec<u8>>)>, label: String, before: bool) {
        // Agents' edits (and what a decision itself writes) belong to the open decision.
        let decision = (!before && (label.starts_with("Agent") || label.starts_with("Undid") || label.starts_with("Before git") || label.starts_with("Deleted")))
            .then(|| self.history.decision.as_ref().map(|d| (d.id.clone(), d.request.clone())))
            .flatten();
        if let Some(d) = self.history.decision.as_mut() {
            d.last = std::time::Instant::now();
        }
        self.history_send_in(root, files, label, before, decision);
    }

    fn history_send_in(&mut self, root: PathBuf, files: Vec<(PathBuf, Option<Vec<u8>>)>, label: String, before: bool, decision: Option<(String, Option<String>)>) {
        if self.history.tx.is_none() {
            let (tx, done) = worker();
            self.history.tx = Some(tx);
            self.history.done = done;
        }
        if let Some(tx) = &self.history.tx
            && tx.send(Job { root, files, label, before, decision, scan: false }).is_ok()
        {
            self.history.sent += 1;
        }
    }

    /// Ask the recorder to look for files changed on disk, recorded as `label`.
    fn history_scan(&mut self, root: PathBuf, label: String, decision: Option<(String, Option<String>)>) {
        if self.history.tx.is_none() {
            let (tx, done) = worker();
            self.history.tx = Some(tx);
            self.history.done = done;
        }
        if let Some(tx) = &self.history.tx
            && tx.send(Job { root, files: vec![], label, before: false, decision, scan: true }).is_ok()
        {
            self.history.sent += 1;
        }
        self.history.last_scan = Some(std::time::Instant::now());
    }

    /// An agent runs a command through MCP (`tool`, e.g. run_task): what
    /// changed before it is recorded as an external change, what it changes
    /// is recorded under its command line, in the agent's decision (so
    /// "undo this decision" takes the command's changes back too).
    pub(super) fn history_command(&mut self, tool: &str, command: &str) {
        let Some(root) = self.project.as_ref().and_then(|p| p.root.canonicalize().ok()) else { return };
        self.history_scan(root, "External change".into(), None);
        self.history_mcp_edit();
        let one_line: String = command.split_whitespace().collect::<Vec<_>>().join(" ");
        let short: String = one_line.chars().take(120).collect();
        let short = if short.len() < one_line.len() { format!("{short}…") } else { short };
        let decision = self.history.decision.as_ref().map(|d| (d.id.clone(), d.request.clone()));
        self.history.watch = Some(Watch { label: format!("Agent (MCP): {short} ({tool})"), decision, since: std::time::Instant::now() });
    }

    /// Tests: the agent's command is long over (as after [`COMMAND_WATCH`]).
    #[doc(hidden)]
    pub fn history_end_command_watch_for_test(&mut self) {
        self.history.watch = None;
    }

    /// Every frame: now and then (every 2 s while an agent's command may be
    /// changing files, every 30 s otherwise, and when the window comes back),
    /// look for files changed outside kernway. One scan at a time.
    pub(super) fn history_tick(&mut self, came_back: bool) {
        let Some(root) = self.project.as_ref().and_then(|p| p.root.canonicalize().ok()) else { return };
        if self.history.watch.as_ref().is_some_and(|w| w.since.elapsed() > COMMAND_WATCH) {
            self.history.watch = None;
        }
        let every = if self.history.watch.is_some() { COMMAND_SCAN } else { IDLE_SCAN };
        self.history.scan_wanted |= came_back;
        let due = self.history.scan_wanted || self.history.last_scan.is_none_or(|t| t.elapsed() >= every);
        if !due || !self.history_idle() {
            return;
        }
        self.history.scan_wanted = false;
        let (label, decision) = match &self.history.watch {
            Some(w) => (w.label.clone(), w.decision.clone()),
            None => ("External change".to_string(), None),
        };
        self.history_scan(root, label, decision);
    }

    /// Before kernway writes `path`: its contents now (the original, or a change made elsewhere).
    pub(super) fn history_before(&mut self, path: &Path) {
        let Some(root) = self.history_root(path) else { return };
        if let Ok(b) = std::fs::read(path) {
            self.history_send(root, vec![(path.to_path_buf(), Some(b))], String::new(), true);
        }
    }

    /// Like [`Self::history_before`], with the contents read earlier.
    pub(super) fn history_before_bytes(&mut self, path: &Path, b: Vec<u8>) {
        if let Some(root) = self.history_root(path) {
            self.history_send(root, vec![(path.to_path_buf(), Some(b))], String::new(), true);
        }
    }

    /// After kernway wrote `path`: its new contents, labelled with why
    /// (`reason`, or what was pending for it: a quick fix, an agent's tool).
    pub(super) fn history_after(&mut self, path: &Path, reason: &str) {
        let Some(root) = self.history_root(path) else { return };
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let mut label = self.history.pending.remove(&key).map(|v| v.join("; ")).unwrap_or_default();
        if label.is_empty() {
            label = reason.to_string();
        }
        let content = std::fs::read(path).ok();
        self.history_send(root, vec![(path.to_path_buf(), content)], label, false);
    }

    /// The next save of `path` happens because of this (shown as its label).
    pub(super) fn history_label(&mut self, path: &Path, label: impl Into<String>) {
        let l = label.into();
        // An agent's edit inside a named checkpoint is listed by that name
        // ("Agent: Tax at 8% (replace_in_file)"), not only by the tool. (Still
        // "Agent…": that is what ties an entry to its decision.)
        let l = match (l.strip_prefix("Agent (MCP): "), self.history.decision.as_ref().and_then(|d| d.label.clone())) {
            (Some(tool), Some(name)) => format!("Agent: {name} ({tool})"),
            _ => l,
        };
        let key = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let v = self.history.pending.entry(key).or_default();
        if !v.contains(&l) {
            v.push(l);
        }
    }

    /// Everything sent to the recorder is written (MCP answers and tests wait for it).
    pub fn history_idle(&self) -> bool {
        self.history.done.load(Ordering::SeqCst) >= self.history.sent
    }

    // ----------------------------------------------------------- decisions

    /// Start a decision: what follows (agents' edits) is recorded in it.
    pub(super) fn history_decision_begin(&mut self, request: Option<String>, auto: bool) -> String {
        let id = new_decision_id();
        self.history.decision = Some(Decision { id: id.clone(), request: request.filter(|r| !r.trim().is_empty()), label: None, auto, last: std::time::Instant::now() });
        id
    }

    pub(super) fn history_decision_end(&mut self) {
        self.history.decision = None;
    }

    /// An MCP tool is about to edit a file: in the agent's checkpoint, else
    /// in a decision of its own that lasts while the edits keep coming.
    pub(super) fn history_mcp_edit(&mut self) {
        let alive = self.history.decision.as_ref().is_some_and(|d| d.last.elapsed() < if d.auto { AUTO_PAUSE } else { CHECKPOINT_PAUSE });
        if !alive {
            self.history_decision_begin(None, true);
        }
    }

    /// Before a git action that rewrites the project's files (checkout,
    /// rollback, pull, merge…): the uncommitted files as they are, in a
    /// decision of their own, so nothing git throws away is lost.
    /// A restore point: `paths` as they are now, one decision labelled
    /// `label` (a module's action is about to rewrite them: git checkout, pull…).
    pub(super) fn history_checkpoint(&mut self, paths: &[PathBuf], label: &str) {
        let files: Vec<(PathBuf, Option<Vec<u8>>)> =
            paths.iter().filter(|p| p.is_file() && self.history_root(p).is_some()).filter_map(|p| std::fs::read(p).ok().map(|b| (p.clone(), Some(b)))).collect();
        let Some(root) = files.first().and_then(|(p, _)| self.history_root(p)) else { return };
        let id = new_decision_id();
        self.history_send_in(root, files, label.to_string(), false, Some((id, Some(label.to_string()))));
    }

    /// Before the Project tree deletes `path` (a file or a whole folder):
    /// its files go to Local History, so the delete can be undone there.
    /// Returns them; call [`Self::history_deleted`] once they are gone.
    pub(super) fn history_before_delete(&mut self, path: &Path) -> Vec<PathBuf> {
        let Some(root) = self.history_root(path) else { return vec![] };
        let mut files = vec![];
        let mut stack = vec![path.to_path_buf()];
        while let Some(p) = stack.pop() {
            if p.is_dir() {
                let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                // Build output and VCS data are not the user's work.
                if p != path && matches!(name.as_str(), ".git" | "target" | "node_modules" | "build" | ".gradle" | "bin" | "obj") {
                    continue;
                }
                if let Ok(rd) = std::fs::read_dir(&p) {
                    stack.extend(rd.flatten().map(|e| e.path()));
                }
            } else if p.metadata().is_ok_and(|m| m.len() <= 20 * 1024 * 1024) && files.len() < 5000 {
                files.push(p);
            }
        }
        let snap: Vec<(PathBuf, Option<Vec<u8>>)> = files.iter().filter_map(|f| std::fs::read(f).ok().map(|b| (f.clone(), Some(b)))).collect();
        self.history_send(root, snap, String::new(), true);
        files
    }

    /// The files of [`Self::history_before_delete`] are gone: one decision, undoable.
    pub(super) fn history_deleted(&mut self, path: &Path, files: Vec<PathBuf>) {
        let Some(root) = self.history_root(path).or_else(|| self.project.as_ref().map(|p| p.root.clone())) else { return };
        if files.is_empty() {
            return;
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let prev = self.history.decision.take();
        self.history_decision_begin(Some(format!("delete {name}")), false);
        let gone: Vec<(PathBuf, Option<Vec<u8>>)> = files.into_iter().filter(|f| !f.exists()).map(|f| (f, None)).collect();
        self.history_send(root, gone, format!("Deleted {name}"), false);
        self.history.decision = prev;
    }

    // ---------------------------------------------------------- Agent chat

    /// The chat's agent is about to edit files: their contents first.
    /// `snapshot`: read the files now (agents writing them on their own);
    /// false when kernway writes for the agent and reports the contents itself.
    pub(super) fn history_agent_tool(&mut self, agent: &str, id: &str, tool: &str, input: &J, snapshot: bool) {
        let mut files: Vec<PathBuf> = vec![];
        for k in ["file_path", "path", "notebook_path"] {
            if let Some(p) = input[k].as_str() {
                files.push(PathBuf::from(p));
            }
        }
        for f in input["files"].as_array().into_iter().flatten() {
            if let Some(p) = f.as_str().or(f["path"].as_str()) {
                files.push(PathBuf::from(p));
            }
        }
        let edits = matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit" | "edit files") || tool.to_ascii_lowercase().contains("edit") || tool.to_ascii_lowercase().contains("write");
        if !edits || files.is_empty() {
            return;
        }
        let root = self.project.as_ref().map(|p| p.root.clone());
        let files: Vec<PathBuf> = files.into_iter().map(|p| if p.is_absolute() { p } else { root.clone().unwrap_or_default().join(p) }).collect();
        for f in files.iter().filter(|_| snapshot) {
            // An open, unmodified tab still has the text from before the edit.
            match self.tabs.iter().find(|t| t.path.as_deref() == Some(f.as_path()) && !t.doc.dirty).and_then(|t| t.doc.rope()).map(|r| r.to_string()) {
                Some(text) => {
                    if let Some(root) = self.history_root(f) {
                        self.history_send(root, vec![(f.clone(), Some(text.into_bytes()))], String::new(), true);
                    }
                }
                None => self.history_before(f),
            }
        }
        let name = files.iter().filter_map(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).collect::<Vec<_>>().join(", ");
        // ACP titles already name the file ("Edit Order.java").
        let label = if files.iter().filter_map(|f| f.file_name()).all(|n| tool.contains(n.to_string_lossy().as_ref())) { format!("Agent {agent}: {tool}") } else { format!("Agent {agent}: {tool} {name}") };
        self.history.agent_edits.insert(id.to_string(), (label, files));
    }

    /// The chat agent's tool finished: what the files became.
    pub(super) fn history_agent_done(&mut self, id: &str, failed: bool) {
        let Some((label, files)) = self.history.agent_edits.remove(id) else { return };
        if failed {
            return;
        }
        for f in files {
            self.history_label(&f, label.clone());
            self.history_after(&f, &label);
            // An open tab without edits of its own follows the file (IntelliJ reloads it).
            if let Some(t) = self.tabs.iter_mut().find(|t| t.path.as_deref() == Some(f.as_path()) && !t.doc.dirty)
                && let Ok(d) = crate::buffer::Document::open(&f, || {})
            {
                t.doc = d;
                t.ed.invalidate_from(0);
            }
        }
    }

    // ------------------------------------------------------------- the tab

    /// Right-click ▸ Local History ▸ Show History: a tab for `path` (a file or folder).
    pub(super) fn history_open(&mut self, path: &Path) {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if self.history_root(&path).is_none() {
            self.status = "Local History covers the files of the open project".into();
            return;
        }
        if let Some(i) = self.tabs.iter().position(|t| t.hist.as_ref().is_some_and(|h| h.path == path)) {
            self.active = i;
            return;
        }
        let view = View { path, entries: vec![], sel: 0, to_now: false, diff: String::new(), error: None, loaded_at: u64::MAX };
        self.tabs.push(super::Tab {
            id: crate::module::new_tab_id(),
            owner: None,
            path: None,
            doc: crate::buffer::Document::empty(),
            ed: Default::default(),
            lang: crate::highlight::Lang::Plain,
            hist: Some(Box::new(view)),
        });
        self.active = self.tabs.len() - 1;
    }

    /// The project's store (None: outside the project, or nothing recorded yet).
    fn history_store(&self, path: &Path) -> Option<LocalHistory> {
        LocalHistory::existing(&self.history_root(path)?)
    }

    /// Reload the tab's entries (when new recordings finished) and the selected diff.
    fn history_refresh(&mut self, i: usize, force: bool) {
        let done = self.history.done.load(Ordering::SeqCst);
        let Some(v) = self.tabs.get(i).and_then(|t| t.hist.as_ref()) else { return };
        if !force && v.loaded_at == done {
            return;
        }
        let path = v.path.clone();
        let Some(h) = self.history_store(&path) else { return };
        let rel = h.rel(&path);
        let (entries, error) = match h.log(rel.as_deref(), 500) {
            Ok(e) => (e, None),
            Err(e) => (vec![], Some(e)),
        };
        let Some(v) = self.tabs.get_mut(i).and_then(|t| t.hist.as_mut()) else { return };
        let keep = v.entries.get(v.sel).map(|e| e.id.clone());
        v.entries = entries;
        v.sel = keep.and_then(|id| v.entries.iter().position(|e| e.id == id)).unwrap_or(0);
        v.error = error;
        v.loaded_at = done;
        v.diff = match v.entries.get(v.sel) {
            Some(e) => {
                let r = if v.to_now { rel.as_deref().filter(|_| path.is_file()).map(|r| h.diff_to_now(&e.id, r)).unwrap_or_else(|| h.diff(&e.id, rel.as_deref())) } else { h.diff(&e.id, rel.as_deref()) };
                r.unwrap_or_else(|e| e)
            }
            None => String::new(),
        };
    }

    /// Put the file back as it was in an entry (recorded too: before and after).
    pub(super) fn history_revert(&mut self, file: &Path, id: &str) -> Result<String, String> {
        let h = self.history_store(file).ok_or("nothing recorded for this file yet")?;
        let rel = h.rel(file).ok_or("not a file of the open project")?;
        let entry = h.log(Some(&rel), 1000)?.into_iter().find(|e| e.id == id || e.id.starts_with(id)).ok_or("no such entry for this file")?;
        // Unsaved edits are not lost: saved (and recorded) first.
        self.save_all("before revert");
        self.history_before(file);
        let content = h.content(&entry.id, &rel);
        match &content {
            Some(b) => std::fs::write(file, b).map_err(|e| e.to_string())?,
            None => std::fs::remove_file(file).map_err(|e| e.to_string())?,
        }
        let when = crate::git::age(entry.time, now());
        self.history_label(file, format!("Reverted to \"{}\" ({when})", entry.label));
        self.history_after(file, "Reverted");
        if let Some(t) = self.tabs.iter_mut().find(|t| t.path.as_deref() == Some(file))
            && let Ok(d) = crate::buffer::Document::open(file, || {})
        {
            t.doc = d;
            t.ed.invalidate_from(0);
        }
        Ok(entry.label)
    }

    /// Undo a decision (or one entry): only its own change is taken back,
    /// edits made since are kept (three-way merge). With conflicts nothing is
    /// written unless `force` (then the file has Git's conflict markers).
    pub(super) fn history_undo(&mut self, target: &str, force: bool) -> Result<J, String> {
        let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no project is open")?;
        let h = self.history_store(&root).ok_or("nothing recorded in this project yet")?;
        let mut entries = h.decision(target)?;
        if entries.is_empty() {
            let e = h.log(None, 5000)?.into_iter().find(|e| e.id.starts_with(target)).ok_or("no such decision or entry")?;
            entries = vec![e];
        }
        let what = entries.last().map(|e| e.request.clone().unwrap_or_else(|| e.label.clone())).unwrap_or_default();
        // Unsaved edits first, so "now" is what the editor shows.
        self.save_all("before undo");
        let mut plan: Vec<(PathBuf, Option<Vec<u8>>)> = vec![];
        let mut conflicts: Vec<String> = vec![];
        let mut unchanged: Vec<String> = vec![];
        for c in h.changes(&entries) {
            let path = root.join(&c.rel);
            let now = std::fs::read(&path).ok();
            let new: Option<Vec<u8>> = match (&now, &c.after, &c.before) {
                (n, a, b) if n == a => b.clone(),
                (None, _, _) => {
                    unchanged.push(c.rel.clone());
                    continue;
                }
                (Some(n), Some(a), Some(b)) => {
                    let (m, k) = crate::history::merge3(n, a, b)?;
                    if k > 0 {
                        conflicts.push(format!("{} ({k} conflict{})", c.rel, if k == 1 { "" } else { "s" }));
                    }
                    Some(m)
                }
                // Created by it and changed since / deleted by it and back since: leave it.
                (Some(_), _, _) => {
                    conflicts.push(format!("{} (changed since)", c.rel));
                    continue;
                }
            };
            if new != now {
                plan.push((path, new));
            }
        }
        if !conflicts.is_empty() && !force {
            return Err(format!("not undone: these files changed in the same places since — {}. Look at the diff, or undo with force (conflict markers are written).", conflicts.join(", ")));
        }
        // Recorded as a decision of its own (undoable too).
        let undo = self.history_decision_begin(Some(format!("undo: {what}")), false);
        for (p, _) in &plan {
            self.history_before(p);
        }
        for (p, b) in &plan {
            match b {
                Some(b) => {
                    if let Some(d) = p.parent() {
                        let _ = std::fs::create_dir_all(d);
                    }
                    std::fs::write(p, b).map_err(|e| e.to_string())?;
                }
                None => {
                    let _ = std::fs::remove_file(p);
                }
            }
            let label = format!("Undid \"{}\"", what.chars().take(80).collect::<String>());
            let key = p.canonicalize().unwrap_or_else(|_| p.clone());
            self.history.pending.insert(key, vec![label.clone()]);
            self.history_after(p, &label);
            self.history_reload_tab(p);
        }
        self.history_decision_end();
        let files: Vec<String> = plan.iter().filter_map(|(p, _)| p.strip_prefix(&root).ok()).map(|p| p.to_string_lossy().replace('\\', "/")).collect();
        Ok(json!({ "undone": what, "decision": undo, "files": files, "conflicts": conflicts, "already_gone": unchanged }))
    }

    /// Record every file of `dir` (default: the project) as it is now — a
    /// restore point before a large change, made by hand or by an agent
    /// writing the files itself. One decision; returns (decision, files).
    pub(super) fn history_snapshot(&mut self, dir: Option<&Path>, label: &str) -> Result<(String, usize), String> {
        let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no project is open")?;
        let dir = dir.map(Path::to_path_buf).unwrap_or_else(|| root.clone());
        let root = self.history_root(&dir).ok_or("not in the open project")?;
        self.save_all("before a snapshot");
        let mut files: Vec<(PathBuf, Option<Vec<u8>>)> = crate::history::project_files(&dir).into_iter().filter_map(|f| std::fs::read(&f).ok().map(|b| (f, Some(b)))).collect();
        let n = files.len();
        // Files the history still has but that are gone from the disk: gone in the snapshot too.
        if let Some(h) = self.history_store(&dir) {
            for r in h.files_at("HEAD", h.rel(&dir).as_deref()).unwrap_or_default() {
                let p = h.root().join(&r);
                if !p.exists() {
                    files.push((p, None));
                }
            }
        }
        let id = new_decision_id();
        self.history_send_in(root, files, format!("Snapshot: {label}"), false, Some((id.clone(), Some(label.to_string()))));
        Ok((id, n))
    }

    /// Put `dir` (default: the project) back as it was at an entry (a
    /// snapshot): changed files get their old text, files made since are
    /// removed. Recorded as a decision, so the restore can be undone too.
    pub(super) fn history_restore(&mut self, dir: Option<&Path>, id: &str) -> Result<J, String> {
        let proj = self.project.as_ref().map(|p| p.root.clone()).ok_or("no project is open")?;
        let dir = dir.map(Path::to_path_buf).unwrap_or_else(|| proj.clone());
        let h = self.history_store(&dir).ok_or("nothing recorded in this project yet")?;
        let entry = h.log(None, 100_000)?.into_iter().find(|e| e.id.starts_with(id) || e.decision.as_deref() == Some(id)).ok_or("no such entry or decision")?;
        let rel = h.rel(&dir);
        let then: Vec<String> = h.files_at(&entry.id, rel.as_deref())?;
        let root = h.root().to_path_buf();
        self.save_all("before a restore");
        let mut plan: Vec<(PathBuf, Option<Vec<u8>>)> = vec![];
        for r in &then {
            let p = root.join(r);
            let old = h.content(&entry.id, r);
            if std::fs::read(&p).ok() != old {
                plan.push((p, old));
            }
        }
        let known: std::collections::HashSet<PathBuf> = then.iter().map(|r| root.join(r)).collect();
        for f in crate::history::project_files(&dir) {
            let f = f.canonicalize().unwrap_or(f);
            if !known.contains(&f) {
                plan.push((f, None));
            }
        }
        let what = entry.request.clone().unwrap_or_else(|| entry.label.clone());
        self.history_decision_begin(Some(format!("restore: {what}")), false);
        let before: Vec<(PathBuf, Option<Vec<u8>>)> = plan.iter().filter_map(|(p, _)| std::fs::read(p).ok().map(|b| (p.clone(), Some(b)))).collect();
        self.history_send(root.clone(), before, String::new(), true);
        // Files already gone from the disk (deleted outside kernway): recorded
        // as gone first, so undoing the restore deletes them again.
        let gone: Vec<(PathBuf, Option<Vec<u8>>)> = plan.iter().filter(|(p, _)| !p.exists()).map(|(p, _)| (p.clone(), None)).collect();
        if !gone.is_empty() {
            self.history_send_in(root.clone(), gone, "External change".into(), false, None);
        }
        let (mut written, mut removed) = (0, 0);
        for (p, b) in &plan {
            match b {
                Some(b) => {
                    if let Some(d) = p.parent() {
                        let _ = std::fs::create_dir_all(d);
                    }
                    std::fs::write(p, b).map_err(|e| format!("{}: {e}", p.display()))?;
                    written += 1;
                }
                None => {
                    let _ = std::fs::remove_file(p);
                    removed += 1;
                }
            }
        }
        let after: Vec<(PathBuf, Option<Vec<u8>>)> = plan.iter().map(|(p, _)| (p.clone(), std::fs::read(p).ok())).collect();
        self.history_send(root, after, format!("Undid \"{}\" (restored)", what.chars().take(80).collect::<String>()), false);
        let decision = self.history.decision.as_ref().map(|d| d.id.clone());
        self.history_decision_end();
        for (p, _) in &plan {
            self.history_reload_tab(p);
        }
        Ok(json!({ "restored_to": entry.label, "files_written": written, "files_removed": removed, "decision": decision }))
    }

    /// Put one function / class of `file` back as it was in an entry; the rest of the file stays.
    pub(super) fn history_revert_symbol(&mut self, file: &Path, id: &str, symbol: &str) -> Result<String, String> {
        let h = self.history_store(file).ok_or("nothing recorded for this file yet")?;
        let rel = h.rel(file).ok_or("not a file of the open project")?;
        let entry = h.log(Some(&rel), 1000)?.into_iter().find(|e| e.id == id || e.id.starts_with(id)).ok_or("no such entry for this file")?;
        let old = h.content(&entry.id, &rel).ok_or("the file did not exist then")?;
        let old = crate::history::symbol_text(&String::from_utf8_lossy(&old), symbol).ok_or_else(|| format!("{symbol} did not exist then"))?;
        self.save_all("before revert");
        let now = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
        let new = crate::history::replace_symbol(&now, symbol, &old).ok_or_else(|| format!("{symbol} is not in the file now"))?;
        if new == now {
            return Ok(entry.label);
        }
        self.history_before(file);
        std::fs::write(file, &new).map_err(|e| e.to_string())?;
        let when = crate::git::age(entry.time, now_secs());
        self.history_label(file, format!("Reverted {symbol} to \"{}\" ({when})", entry.label));
        self.history_after(file, "Reverted");
        self.history_reload_tab(file);
        Ok(entry.label)
    }

    /// An open tab follows its file after a revert / undo.
    fn history_reload_tab(&mut self, file: &Path) {
        let key = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
        if let Some(t) = self.tabs.iter_mut().find(|t| t.path.as_ref().is_some_and(|p| p.canonicalize().unwrap_or_else(|_| p.clone()) == key))
            && let Ok(d) = crate::buffer::Document::open(file, || {})
        {
            t.doc = d;
            t.ed.invalidate_from(0);
        }
    }

    /// The Local History tab.
    pub(super) fn history_tab(&mut self, ui: &mut egui::Ui) {
        let i = self.active;
        self.history_refresh(i, false);
        let pal = palette();
        let now = now();
        let mut select = None;
        let mut flip = None;
        let mut revert = None;
        let mut undo: Option<String> = None;
        let Some(v) = self.tabs.get(i).and_then(|t| t.hist.as_ref()) else { return };
        let is_file = v.path.is_file() || !v.path.exists();
        egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading(v.title());
                // A long path is cut (…), never widening the tab past what is seen.
                ui.add(egui::Label::new(RichText::new(v.path.display().to_string()).color(pal.muted)).truncate());
            });
            if let Some(e) = &v.error {
                ui.colored_label(pal.breakpoint, e);
            }
            if v.entries.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new("Nothing recorded yet: kernway records a file each time it writes it (saves, quick fixes, agents' edits).").color(pal.muted));
                return;
            }
            crate::theme::splitter_panel(ui, egui::Panel::left("lh-list").resizable(true).default_size(330.0), |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for (k, e) in v.entries.iter().enumerate() {
                        let text = format!("{}  ·  {}", crate::git::age(e.time, now), e.label);
                        let r = ui.selectable_label(k == v.sel, RichText::new(&text));
                        // What the user asked for (an agent's decision), under it.
                        if let Some(req) = &e.request {
                            ui.label(RichText::new(format!("    “{}”", req.chars().take(90).collect::<String>())).small().color(pal.muted));
                        }
                        let r = if is_file { r } else { r.on_hover_text(e.files.join("\n")) };
                        if r.clicked() {
                            select = Some(k);
                        }
                    }
                });
            });
            // Wraps when the window is narrow (the Agent window open beside it).
            ui.horizontal_wrapped(|ui| {
                if ui.selectable_label(!v.to_now, "Changes in this entry").clicked() {
                    flip = Some(false);
                }
                if is_file && ui.selectable_label(v.to_now, "Compared with now").clicked() {
                    flip = Some(true);
                }
                if is_file
                    && let Some(e) = v.entries.get(v.sel)
                    && ui.button("Revert to this version").on_hover_text("Put the file back as it was after this entry (the current text is recorded first)").clicked()
                {
                    revert = Some(e.id.clone());
                }
                if let Some(e) = v.entries.get(v.sel) {
                    let tip = "Take back only this change, in every file it touched; edits made since are kept";
                    if let Some(d) = &e.decision {
                        if ui.button("Undo this decision").on_hover_text(format!("{tip} (all the edits of this agent turn / checkpoint)")).clicked() {
                            undo = Some(d.clone());
                        }
                    } else if ui.button("Undo this change").on_hover_text(tip).clicked() {
                        undo = Some(e.id.clone());
                    }
                }
            });
            ui.separator();
            crate::chrome::diff_view(ui, &v.diff);
        });
        if let Some(k) = select
            && let Some(v) = self.tabs.get_mut(i).and_then(|t| t.hist.as_mut())
        {
            v.sel = k;
            self.history_refresh(i, true);
        }
        if let Some(n) = flip
            && let Some(v) = self.tabs.get_mut(i).and_then(|t| t.hist.as_mut())
        {
            v.to_now = n;
            self.history_refresh(i, true);
        }
        if let Some(id) = undo {
            match self.history_undo(&id, false) {
                Ok(j) => self.status = format!("Undid \"{}\" in {} file(s)", j["undone"].as_str().unwrap_or(""), j["files"].as_array().map(|a| a.len()).unwrap_or(0)),
                Err(e) => self.status = format!("Undo: {e}"),
            }
            self.history_refresh(i, true);
        }
        if let Some(id) = revert {
            let path = self.tabs[i].hist.as_ref().map(|v| v.path.clone()).unwrap_or_default();
            match self.history_revert(&path, &id) {
                Ok(l) => self.status = format!("Reverted {} to \"{l}\"", path.display()),
                Err(e) => self.status = format!("Revert: {e}"),
            }
        }
    }

    // ------------------------------------------------------------------ MCP

    /// local_history: entries of a file / folder / the project.
    /// local_history with a search (`query`: label, request or changed lines)
    /// or a function / class (`symbol`: its versions, with their text).
    pub(super) fn history_find_json(&self, path: Option<&Path>, limit: usize, query: Option<&str>, symbol: Option<&str>) -> Result<J, String> {
        let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no project is open")?;
        let path = path.map(Path::to_path_buf).unwrap_or(root);
        if self.history_root(&path).is_none() {
            return Err("not in the open project".into());
        }
        let Some(h) = self.history_store(&path) else {
            return Ok(json!({ "path": path, "entries": [] }));
        };
        let rel = h.rel(&path);
        let now = now();
        let one = |e: &Entry| json!({ "id": &e.id[..12.min(e.id.len())], "when": crate::git::age(e.time, now), "time": e.time, "label": e.label, "files": e.files, "decision": e.decision, "request": e.request });
        if let Some(sym) = symbol {
            let r = rel.as_deref().filter(|_| path.is_file()).ok_or("symbol needs path = a file")?;
            let v: Vec<J> = h
                .symbol_versions(r, sym, limit)?
                .into_iter()
                .map(|(e, text)| {
                    let mut j = one(&e);
                    j["symbol_text"] = text.map(J::String).unwrap_or(J::Null);
                    j
                })
                .collect();
            return Ok(json!({ "path": path, "symbol": sym, "versions": v }));
        }
        let list = match query {
            Some(q) => h.search(q, rel.as_deref(), limit)?,
            None => h.log(rel.as_deref(), limit)?,
        };
        Ok(json!({ "path": path, "entries": list.iter().map(one).collect::<Vec<_>>() }))
    }

    /// local_history_diff: an entry's change (or entry → now for a file).
    pub(super) fn history_diff_json(&self, path: Option<&Path>, id: &str, to_now: bool) -> Result<J, String> {
        let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no project is open")?;
        let path = path.map(Path::to_path_buf).unwrap_or(root);
        let h = self.history_store(&path).ok_or("nothing recorded in this project yet")?;
        let rel = h.rel(&path);
        let full = h.log(None, 5000)?.into_iter().find(|e| e.id.starts_with(id)).map(|e| e.id).ok_or("no such entry")?;
        let diff = match (to_now, rel.as_deref()) {
            (true, Some(r)) if path.is_file() => h.diff_to_now(&full, r)?,
            _ => h.diff(&full, rel.as_deref())?,
        };
        Ok(json!({ "id": id, "diff": diff }))
    }
}

fn now_secs() -> i64 {
    now()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
