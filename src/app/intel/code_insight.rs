//! Code insight from the language servers, as in IntelliJ, for every language
//! that has one (src/lsp/servers.rs):
//!
//! * **errors and warnings** while you type: wavy underline under the code,
//!   ✕ / ⚠ in the gutter, marks on the scrollbar. Servers either push them
//!   (`textDocument/publishDiagnostics`) or are asked after each change
//!   (`textDocument/diagnostic`, e.g. kotlin-lsp);
//! * **documentation on hover**: rest the pointer on a name — its signature
//!   and doc comment, under the problems found there;
//! * **completion** as you type (and Ctrl+Space / ⌥Esc), in the same list as
//!   SQL completion (src/app/intel/completion.rs draws both): snippets put the caret in their
//!   first placeholder, imports the server adds come along.
//!
//! The server of the active file starts by itself when it is installed (the
//! install itself is offered by the navigation actions, src/app/intel/code_nav.rs);
//! the file is sent to it a moment after the last keystroke.

use crate::app::App;
use super::code_nav::{Key, Slot};
use super::completion::{Comp, Item};
use crate::editor::{Pos, Problem, Severity};
use crate::lsp::{self, servers::Server};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// Quiet time after a keystroke before the text goes to the server.
const SETTLE: Duration = Duration::from_millis(350);

#[derive(Default)]
pub(in crate::app) struct Insight {
    /// The latest problems of each file, as the server pushed them and as it
    /// answered when asked (rust-analyzer does both: its own analysis when
    /// asked, `cargo check` pushed after a save),
    pushed: HashMap<PathBuf, Vec<Problem>>,
    pulled: HashMap<PathBuf, Vec<Problem>>,
    /// The same, as the server sent them (quick fixes are asked with them).
    raw_pushed: HashMap<PathBuf, Vec<J>>,
    raw_pulled: HashMap<PathBuf, Vec<J>>,
    /// The quick-fix menu (⌥⏎ / Alt+Enter).
    pub fixes: Option<Fixes>,
    /// The next code-action question is a refactoring / Generate (⌥⌘V, ⌘N…).
    pub want: Option<Want>,
    /// MCP code_fixes answers by id.
    pub fix_replies: HashMap<u64, Result<J, String>>,
    next_fix_id: u64,
    /// MCP code_fixes waiting for the server: (id, file, position, title to apply, since).
    fix_tools: Vec<FixTool>,
    /// and when.
    reported: HashMap<PathBuf, Instant>,
    /// Each file's text version and when it last changed.
    changed: HashMap<PathBuf, (u64, Instant)>,
    /// The version each file was last sent at (per server), and when.
    sent: HashMap<(Key, PathBuf), (u64, Instant)>,
    /// The window had the focus at the last frame.
    focused: bool,
    /// When each server was last restarted: one that stops again within
    /// [`RESTART_AGAIN`] is left stopped (it fails on start), not restarted
    /// every frame.
    restarted: HashMap<Key, Instant>,
    /// Files a server has open (sent once again as a change after opening).
    opened: std::collections::HashSet<(Key, PathBuf)>,
    /// Asked diagnostics (pull servers).
    pulls: Vec<(Key, PathBuf, Answer)>,
    /// When each server became ready (a young one may still load the project),
    ready_at: HashMap<Key, Instant>,
    /// and when to ask it again after an empty answer in that time.
    repull: Vec<(Key, PathBuf, Instant)>,
    /// Pushing servers: when a file was last sent again because the server
    /// (still loading its project) said nothing about it.
    touched: HashMap<PathBuf, Instant>,
    pub hover: Option<HoverPop>,
    completing: Option<Asking>,
    /// The last completion answer (refiltered as the word grows).
    cached: Option<Cached>,
    /// Completion wanted while the server was still starting: (file, line, word start, explicit).
    wanted: Option<(PathBuf, usize, usize, bool)>,
}

/// A server's answer to come.
type Answer = Receiver<Result<J, String>>;

/// An MCP quick-fix question: (id, file, position, title to apply, since).
type FixTool = (u64, PathBuf, Pos, Option<String>, Instant);

/// The quick-fix menu: code actions at the caret.
pub(in crate::app) struct Fixes {
    key: Key,
    path: PathBuf,
    version: u64,
    at: egui::Pos2,
    rx: Option<Receiver<Result<J, String>>>,
    /// CodeAction / Command objects, best first.
    pub items: Vec<J>,
    pub sel: usize,
    /// An action being resolved (its edit asked with codeAction/resolve).
    resolving: Option<Receiver<Result<J, String>>>,
    /// Asked by an MCP tool: (id, title to apply).
    tool: Option<(u64, Option<String>)>,
    /// Resolve attempts (a busy server answers "content modified").
    tries: u32,
    /// Only these actions (a refactoring's key), applied at once when alone.
    want: Option<Want>,
}

impl App {
    pub fn editor_focused_for_test(&self) -> Option<bool> {
        self.tabs.get(self.active).map(|t| t.ed.focused)
    }

    /// The code-action menu's titles (for the tests).
    pub fn fixes_menu_for_test(&self) -> Option<Vec<String>> {
        self.insight.fixes.as_ref().map(|f| f.items.iter().map(|a| a["title"].as_str().unwrap_or("").to_string()).collect())
    }
}

/// Which code actions a refactoring key asks for (IntelliJ's names): by
/// LSP kind prefix or by words of their title (servers name them freely).
#[derive(Clone, Debug)]
pub(in crate::app) struct Want {
    pub label: &'static str,
    pub kinds: &'static [&'static str],
    pub titles: &'static [&'static str],
    /// One action: applied without a menu (IntelliJ's Extract Variable).
    pub direct: bool,
}

impl Want {
    fn matches(&self, a: &J) -> bool {
        let kind = a["kind"].as_str().unwrap_or("");
        let title = a["title"].as_str().unwrap_or("").to_lowercase();
        let by_kind = self.kinds.iter().any(|k| kind == *k || kind.starts_with(&format!("{k}.")));
        let by_title = self.titles.iter().any(|t| title.contains(t));
        (self.kinds.is_empty() || by_kind) && (self.titles.is_empty() || by_title)
    }
}

/// The documentation popup.
impl HoverPop {
    /// Tests: a card with `doc` over the word at `word` of `path`.
    pub(in crate::app) fn for_test(path: PathBuf, word: Pos, doc: &str) -> Self {
        Self { path, word, at: egui::pos2(300.0, 200.0), version: 0, rx: None, doc: Some(doc.into()), leaving: false, rect: None, value: None, name: String::new(), asked: std::time::Instant::now() }
    }
}

pub(in crate::app) struct HoverPop {
    path: PathBuf,
    word: Pos,
    at: egui::Pos2,
    version: u64,
    rx: Option<Receiver<Result<J, String>>>,
    /// Markdown from the server (empty: nothing to say).
    doc: Option<String>,
    /// The pointer left the word: close unless it is over the popup.
    leaving: bool,
    rect: Option<egui::Rect>,
    /// While debugging: the variable's value, shown first (IntelliJ's value tooltip).
    value: Option<crate::module::services::debug::Value>,
    /// The word under the pointer, and when its value was last asked: the
    /// card follows the debugger (paused after it opened, a step, the end).
    name: String,
    asked: std::time::Instant,
}

struct Asking {
    path: PathBuf,
    line: usize,
    start: usize,
    explicit: bool,
    rx: Receiver<Result<J, String>>,
}

struct Cached {
    path: PathBuf,
    line: usize,
    start: usize,
    incomplete: bool,
    items: Vec<(String, String, Item)>, // (filter text, sort text, item)
    explicit: bool,
}

/// How soon after a restart a server that stops again is left stopped.
const RESTART_AGAIN: Duration = Duration::from_secs(30);

impl App {
    /// Stop the server of `key` (if it runs) and start it again: every open
    /// file is sent to the new one and its problems asked for again. One that
    /// stopped again just after its last restart is left failed.
    pub(in crate::app) fn nav_restart(&mut self, key: &Key) {
        let dead = match self.nav.slots.get_mut(key) {
            Some(Slot::Ready(c)) => !c.alive(),
            _ => false,
        };
        if dead && self.insight.restarted.get(key).is_some_and(|t| t.elapsed() < RESTART_AGAIN) {
            self.nav.slots.insert(key.clone(), Slot::Failed(format!("{} stopped", key.0.name())));
            return;
        }
        self.insight.restarted.insert(key.clone(), Instant::now());
        self.nav.slots.remove(key);
        self.insight.sent.retain(|(k, _), _| k != key);
        self.insight.ready_at.remove(key);
        self.nav_start(key);
    }

    /// The server key and client of `path` when its server runs (starting it if installed).
    fn insight_client(&mut self, path: &Path) -> Option<Key> {
        let server = Server::for_path(path)?;
        let root = server.root(path, self.project.as_ref().map(|p| p.root.as_path()));
        let key = (server, root);
        match self.nav.slots.get(&key) {
            Some(Slot::Ready(_)) => {
                self.insight.ready_at.entry(key.clone()).or_insert_with(Instant::now);
                Some(key)
            }
            Some(_) => None,
            None => {
                if server.installed() {
                    self.nav_start(&key);
                }
                None
            }
        }
    }

    /// Send the active file to its server when it changed (and ask pull
    /// servers for its problems). `now`: without waiting for the typing to settle.
    fn insight_sync(&mut self, key: &Key, tab: usize, now: bool) -> bool {
        let Some(t) = self.tabs.get(tab) else { return false };
        let Some(path) = t.path.clone() else { return false };
        let version = t.doc.version;
        let changed = self.insight.changed.entry(path.clone()).or_insert((version, Instant::now()));
        if changed.0 != version {
            *changed = (version, Instant::now());
        }
        let quiet = changed.1.elapsed() >= SETTLE;
        let sent_key = (key.clone(), path.clone());
        if self.insight.sent.get(&sent_key).is_some_and(|s| s.0 == version) {
            return true;
        }
        if !now && !quiet {
            self.ctx.request_repaint_after(SETTLE);
            return false;
        }
        let Some(text) = t.doc.rope().map(|r| r.to_string()) else { return false };
        let Some(Slot::Ready(c)) = self.nav.slots.get_mut(key) else { return false };
        // Not `sent`: it is cleared to ask for problems again, and a change sent
        // then would make the server's pending answers stale (rust-analyzer).
        let first = self.insight.opened.insert(sent_key.clone());
        if c.sync(&path, &text, version).is_err() {
            return false;
        }
        if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
            eprintln!("[sync] {} v{version} first={first} to {}", path.display(), key.0.name());
        }
        // The file just opened: once more as a change, for servers that only
        // analyse changes (csharp-ls shows no problems for a file just opened).
        if first {
            let _ = c.touch(&path, &text);
        }
        self.insight.sent.insert(sent_key, (version, Instant::now()));
        // Servers that are asked for diagnostics (instead of pushing them).
        if c.capabilities.get("diagnosticProvider").is_some_and(|v| !v.is_null())
            && let Ok(rx) = c.send("textDocument/diagnostic", json!({ "textDocument": { "uri": lsp::uri(&path) } }))
        {
            self.insight.pulls.push((key.clone(), path, rx));
        }
        true
    }

    /// Every frame (also when the window is hidden): keep the active file in
    /// sync, collect problems, take hover and completion answers.
    pub(in crate::app) fn insight_poll(&mut self) {
        // A server that stopped is started again; and when the window comes
        // back into focus (after a rebuild elsewhere, say), a server whose
        // program changed on disk is restarted so it runs the new code.
        let focused = self.ctx.input(|i| i.focused);
        let back = focused && !self.insight.focused;
        self.insight.focused = focused;
        let stale: Vec<Key> = self
            .nav
            .slots
            .iter_mut()
            .filter_map(|(k, s)| match s {
                Slot::Ready(c) => (!c.alive() || (back && c.outdated())).then(|| k.clone()),
                _ => None,
            })
            .collect();
        for k in stale {
            self.status = format!("Restarting {}…", k.0.name());
            self.nav_restart(&k);
        }
        // Problems the servers pushed.
        let mut pushed = vec![];
        let mut refresh = vec![];
        let mut edits = vec![];
        for (key, slot) in self.nav.slots.iter_mut() {
            if let Slot::Ready(c) = slot {
                for n in c.notes.try_iter() {
                    if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
                        let t = n.to_string();
                        eprintln!("[note] {}", &t[..t.len().min(900)]);
                    }
                    // The server finished loading (kotlin-lsp): ask for every file's problems again.
                    if n["method"] == "workspace/diagnostic/refresh" {
                        refresh.push(key.clone());
                    }
                    if n["method"] == "workspace/applyEdit" {
                        edits.push(n["params"]["edit"].clone());
                    }
                    if n["method"] == "textDocument/publishDiagnostics"
                        && let Some(p) = n["params"]["uri"].as_str().and_then(lsp::path_of)
                    {
                        pushed.push((p, n["params"]["diagnostics"].clone()));
                    }
                }
            }
        }
        for (p, d) in pushed {
            let problems = self.problems_from(&p, &d);
            self.insight.reported.insert(p.clone(), Instant::now());
            self.insight.raw_pushed.insert(p.clone(), d.as_array().cloned().unwrap_or_default());
            self.insight.pushed.insert(p, problems);
        }
        for e in edits {
            self.apply_workspace_edit(&e);
        }
        for k in refresh {
            self.insight.sent.retain(|(sk, _), _| *sk != k);
        }
        // Empty answers of a server still loading: ask again.
        let now = Instant::now();
        let due: Vec<(Key, PathBuf)> = self.insight.repull.iter().filter(|r| r.2 <= now).map(|r| (r.0.clone(), r.1.clone())).collect();
        self.insight.repull.retain(|r| r.2 > now);
        for (k, p) in due {
            self.insight.sent.remove(&(k, p));
        }
        if !self.insight.repull.is_empty() {
            self.ctx.request_repaint_after(Duration::from_millis(500));
        }
        // Answers of pull servers.
        let mut got = vec![];
        let mut again = vec![];
        let ready_at = &self.insight.ready_at;
        self.insight.pulls.retain(|(k, p, rx)| match rx.try_recv() {
            Ok(r) => {
                if let Ok(v) = &r
                    && v["kind"] != "unchanged"
                {
                    got.push((p.clone(), v["items"].clone()));
                }
                // Nothing (or an error) in the server's first two minutes: it may be importing the project.
                let empty = r.as_ref().map(|v| v["items"].as_array().is_none_or(|a| a.is_empty())).unwrap_or(true);
                if empty && ready_at.get(k).is_some_and(|t| t.elapsed() < Duration::from_secs(120)) {
                    again.push((k.clone(), p.clone(), Instant::now() + Duration::from_secs(3)));
                }
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        self.insight.repull.extend(again);
        for (p, d) in got {
            let problems = self.problems_from(&p, &d);
            self.insight.reported.insert(p.clone(), Instant::now());
            self.insight.raw_pulled.insert(p.clone(), d.as_array().cloned().unwrap_or_default());
            self.insight.pulled.insert(p, problems);
        }
        if !self.insight.pulls.is_empty() {
            self.ctx.request_repaint_after(Duration::from_millis(100));
        }
        // The active file.
        if let Some(path) = self.tabs.get(self.active).filter(|t| t.doc.rope().is_some()).and_then(|t| t.path.clone())
            && let Some(key) = self.insight_client(&path)
        {
            self.insight_sync(&key, self.active, false);
            self.insight_nudge(&key, &path);
        }
        self.insight_hover_poll();
        self.insight_fixes_poll();
        self.insight_fix_tools_poll();
        if self.insight.completing.is_some() {
            self.ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    /// A WorkspaceEdit from the server (`changes` or `documentChanges`): into
    /// the open tab of each file (the caret follows), else into the file on disk.
    pub(in crate::app) fn apply_workspace_edit(&mut self, e: &J) {
        let mut per_file: Vec<(PathBuf, Vec<J>)> = vec![];
        if let Some(ch) = e["changes"].as_object() {
            for (u, list) in ch {
                if let (Some(p), Some(l)) = (lsp::path_of(u), list.as_array()) {
                    per_file.push((p, l.clone()));
                }
            }
        }
        for d in e["documentChanges"].as_array().into_iter().flatten() {
            if let (Some(p), Some(l)) = (d["textDocument"]["uri"].as_str().and_then(lsp::path_of), d["edits"].as_array()) {
                per_file.push((p, l.clone()));
            }
        }
        for (path, list) in per_file {
            let tab = self.tabs.iter().position(|t| t.path.as_deref() == Some(path.as_path()) || t.path.as_ref().and_then(|x| x.canonicalize().ok()) == path.canonicalize().ok());
            match tab {
                Some(i) => {
                    let t = &mut self.tabs[i];
                    if t.doc.rope().is_none() {
                        continue;
                    }
                    // (start, end, text) as char indexes, applied from the last.
                    let pos = |doc: &crate::buffer::Document, p: &J| {
                        let l = (p["line"].as_u64().unwrap_or(0) as usize).min(doc.line_count().saturating_sub(1));
                        let c = lsp::char_col(&doc.line(l), p["character"].as_u64().unwrap_or(0) as u32) as usize;
                        doc.char_idx(l, c.min(doc.line_len(l)))
                    };
                    let mut v: Vec<(usize, usize, String)> = list.iter().map(|x| (pos(&t.doc, &x["range"]["start"]), pos(&t.doc, &x["range"]["end"]), x["newText"].as_str().unwrap_or("").to_string())).collect();
                    v.sort_by_key(|x| std::cmp::Reverse(x.0));
                    let mut caret = t.doc.char_idx(t.ed.cursor.0, t.ed.cursor.1);
                    for (a, b, text) in v {
                        let (text, select) = snippet(&text);
                        let n = text.chars().count();
                        t.doc.remove(a, b);
                        t.doc.insert(a, &text);
                        caret = if b < caret || (a == b && b == caret) {
                            // Before the caret (or inserted at it): the caret moves with the text.
                            caret + n - (b - a)
                        } else if a <= caret && caret <= b {
                            // The caret was in the replaced text: after the new one (or in its placeholder).
                            a + select.map(|s| s.1).unwrap_or(n)
                        } else {
                            caret
                        };
                    }
                    t.ed.cursor = t.doc.pos_of_char(caret);
                    t.ed.anchor = None;
                    self.comp.last_version = t.doc.version;
                }
                None => {
                    let Ok(old) = std::fs::read_to_string(&path) else { continue };
                    let lines: Vec<&str> = old.split('\n').collect();
                    let idx = |p: &J| -> usize {
                        let l = (p["line"].as_u64().unwrap_or(0) as usize).min(lines.len().saturating_sub(1));
                        let before: usize = lines[..l].iter().map(|x| x.len() + 1).sum();
                        let c = lsp::char_col(lines[l], p["character"].as_u64().unwrap_or(0) as u32) as usize;
                        before + lines[l].char_indices().nth(c).map(|(b, _)| b).unwrap_or(lines[l].len())
                    };
                    let mut v: Vec<(usize, usize, String)> = list.iter().map(|x| (idx(&x["range"]["start"]), idx(&x["range"]["end"]), x["newText"].as_str().unwrap_or("").to_string())).collect();
                    v.sort_by_key(|x| std::cmp::Reverse(x.0));
                    let mut s = old.clone();
                    for (a, b, text) in v {
                        s.replace_range(a.min(s.len())..b.min(s.len()), &text);
                    }
                    self.history_before(&path);
                    let _ = std::fs::write(&path, s);
                    self.history_after(&path, "Changed by the language server (refactoring / quick fix)");
                }
            }
        }
    }

    /// A pushing server that has said nothing about the open file since it
    /// got its text, in its first two minutes (csharp-ls loads the project
    /// after the file was sent, then waits for a change): send it again every 3 s.
    fn insight_nudge(&mut self, key: &Key, path: &Path) {
        let young = self.insight.ready_at.get(key).is_some_and(|t| t.elapsed() < Duration::from_secs(120));
        let sent_at = self.insight.sent.get(&(key.clone(), path.to_path_buf())).map(|s| s.1);
        let silent = sent_at.is_some_and(|s| self.insight.reported.get(path).is_none_or(|r| *r < s));
        let due = self.insight.touched.get(path).is_none_or(|t| t.elapsed() >= Duration::from_secs(3)) && sent_at.is_some_and(|s| s.elapsed() >= Duration::from_secs(3));
        if !(young && silent) {
            return;
        }
        self.ctx.request_repaint_after(Duration::from_millis(500));
        if !due {
            return;
        }
        let Some(text) = self.tabs.iter().find(|t| t.path.as_deref() == Some(path)).and_then(|t| t.doc.rope()).map(|r| r.to_string()) else { return };
        if let Some(Slot::Ready(c)) = self.nav.slots.get_mut(key)
            && c.capabilities.get("diagnosticProvider").is_none_or(|v| v.is_null())
        {
            let _ = c.touch(path, &text);
            self.insight.touched.insert(path.to_path_buf(), Instant::now());
        }
    }

    /// LSP diagnostics → problems (UTF-16 columns → chars, from the text in the editor or on disk).
    fn problems_from(&self, path: &Path, diags: &J) -> Vec<Problem> {
        let tab = self.tabs.iter().find(|t| t.path.as_deref() == Some(path));
        let disk: Vec<String> = if tab.is_none() { std::fs::read_to_string(path).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default() } else { vec![] };
        let line = |i: usize| -> String {
            match tab {
                Some(t) if i < t.doc.line_count() => t.doc.line(i).into_owned(),
                Some(_) => String::new(),
                None => disk.get(i).cloned().unwrap_or_default(),
            }
        };
        let mut out: Vec<Problem> = diags
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| {
                let r = &d["range"];
                let (sl, el) = (r["start"]["line"].as_u64()? as usize, r["end"]["line"].as_u64()? as usize);
                let sc = lsp::char_col(&line(sl), r["start"]["character"].as_u64().unwrap_or(0) as u32) as usize;
                let ec = lsp::char_col(&line(el), r["end"]["character"].as_u64().unwrap_or(0) as u32) as usize;
                let mut message = d["message"].as_str().unwrap_or("").trim().to_string();
                if let Some(src) = d["source"].as_str().filter(|s| !s.is_empty()) {
                    message = format!("{message} ({src})");
                }
                let severity = Severity::from_lsp(d["severity"].as_u64());
                Some(Problem { line: sl, col: sc, end_line: el.max(sl), end_col: if el > sl || ec > sc { ec } else { sc }, severity, message })
            })
            .collect();
        out.sort_by_key(|p| (p.line, p.col, p.severity));
        out
    }

    /// The server reported problems of `path`'s current text (after it was sent).
    pub(in crate::app) fn insight_reported_since(&self, path: &Path) -> bool {
        let version = self.tabs.iter().find(|x| x.path.as_deref() == Some(path)).map(|x| x.doc.version);
        let sent_at = self.insight.sent.iter().filter(|((_, p), v)| p == path && Some(v.0) == version).map(|(_, v)| v.1).max();
        sent_at.zip(self.insight.reported.get(path)).is_some_and(|(s, r)| *r >= s)
    }

    /// When the server last reported problems of `path`.
    pub(in crate::app) fn insight_reported_at(&self, path: &Path) -> Option<Instant> {
        self.insight.reported.get(path).copied()
    }

    /// The file has problems the editor shows.
    pub(in crate::app) fn insight_has_problems(&self, path: &Path) -> bool {
        !self.problems_of(path).is_empty()
    }

    pub(in crate::app) fn insight_reported(&self, path: &Path) -> bool {
        self.insight.reported.contains_key(path)
    }

    /// Problems found without a language server (XML checked by xmllint).
    pub(in crate::app) fn insight_set_problems(&mut self, path: &Path, problems: Vec<Problem>) {
        self.insight.pushed.insert(path.to_path_buf(), problems);
        self.insight.raw_pushed.remove(path);
        self.insight.reported.insert(path.to_path_buf(), Instant::now());
    }

    /// The MCP answer of code_problems.
    pub(in crate::app) fn insight_problems_json(&self, path: &Path, complete: bool) -> J {
        let list: Vec<J> = self
            .problems_of(path)
            .iter()
            .map(|p| json!({ "line": p.line + 1, "column": p.col + 1, "end_line": p.end_line + 1, "end_column": p.end_col.saturating_add(1), "severity": format!("{:?}", p.severity).to_lowercase(), "message": p.message }))
            .collect();
        let mut v = json!({ "path": path, "problems": list });
        if !complete {
            v["note"] = json!("the server sent no report yet (still indexing, or it reports nothing for this file): this is the last one known");
        }
        v
    }

    /// Problems of an open tab's file, for the editor.
    pub(in crate::app) fn insight_problems(&self, tab: usize) -> Vec<Problem> {
        self.tabs.get(tab).and_then(|t| t.path.as_ref()).map(|p| self.problems_of(p)).unwrap_or_default()
    }

    /// Pushed and asked problems of a file, in order, without repeats.
    fn problems_of(&self, path: &Path) -> Vec<Problem> {
        let mut v: Vec<Problem> = self.insight.pushed.get(path).into_iter().chain(self.insight.pulled.get(path)).flatten().cloned().collect();
        v.sort_by(|a, b| (a.line, a.col, a.severity, &a.message).cmp(&(b.line, b.col, b.severity, &b.message)));
        v.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.message == b.message);
        v
    }

    /// After a save: tell the file's server (rust-analyzer runs `cargo check` then).
    pub(in crate::app) fn insight_saved(&mut self, path: &Path) {
        let Some(key) = self.insight_client(path) else { return };
        if let Some(i) = self.tabs.iter().position(|t| t.path.as_deref() == Some(path)) {
            self.insight_sync(&key, i, true);
        }
        if let Some(Slot::Ready(c)) = self.nav.slots.get_mut(&key) {
            let _ = c.notify("textDocument/didSave", json!({ "textDocument": { "uri": lsp::uri(path) } }));
        }
    }

    // ----------------------------------------------------------- quick fixes

    /// ⌥⏎ / Alt+Enter: ask the server for the code actions at the caret
    /// (with the problems there) and show them. `tool`: an MCP call's id.
    pub(in crate::app) fn insight_fixes_open(&mut self, tool: Option<(u64, Option<String>)>) {
        let fail = |app: &mut App, tool: &Option<(u64, Option<String>)>, e: String| {
            match tool {
                Some((id, _)) => {
                    app.insight.fix_replies.insert(*id, Err(e));
                }
                None => app.status = e,
            }
        };
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(path) = t.path.clone() else { return };
        let Some(key) = self.insight_client(&path) else {
            let e = match Server::for_path(&path) {
                Some(s) if s.installed() => format!("{} is starting…", s.name()),
                Some(s) => format!("Quick fixes need {} (Go to Declaration offers to install it)", s.name()),
                None => "No language server for this kind of file".into(),
            };
            return fail(self, &tool, e);
        };
        if !self.insight_sync(&key, self.active, true) {
            return fail(self, &tool, "the file could not be sent to the language server".into());
        }
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(text) = t.doc.rope().map(|r| r.to_string()) else { return };
        let (a, b) = t.ed.selection().unwrap_or((t.ed.cursor, t.ed.cursor));
        let at = t.ed.caret_rect.map(|r| r.left_bottom()).unwrap_or_default();
        let version = t.doc.version;
        let range = |p: (usize, usize)| {
            let l = text.lines().nth(p.0).unwrap_or("");
            json!({ "line": p.0, "character": lsp::utf16_col(l, p.1) })
        };
        // The problems on the caret's lines, as the server sent them.
        let diags: Vec<J> = self
            .insight
            .raw_pushed
            .get(&path)
            .into_iter()
            .chain(self.insight.raw_pulled.get(&path))
            .flatten()
            .filter(|d| {
                let (s, e) = (d["range"]["start"]["line"].as_u64().unwrap_or(0) as usize, d["range"]["end"]["line"].as_u64().unwrap_or(0) as usize);
                s <= b.0 && e >= a.0
            })
            .cloned()
            .collect();
        let want = self.insight.want.take();
        let mut params = json!({
            "textDocument": { "uri": lsp::uri(&path) },
            "range": { "start": range(a), "end": range(b) },
            "context": { "diagnostics": diags, "triggerKind": 1 },
        });
        // A refactoring key: only its kinds (servers that honour `only` send less).
        if let Some(w) = &want
            && !w.kinds.is_empty()
        {
            params["context"]["only"] = json!(w.kinds);
        }
        let Some(Slot::Ready(c)) = self.nav.slots.get_mut(&key) else { return };
        if c.capabilities.get("codeActionProvider").is_none_or(|v| v.is_null() || v == &json!(false)) {
            return fail(self, &tool, format!("{} has no quick fixes", key.0.name()));
        }
        if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
            eprintln!("[fixes] ask {}", params.to_string().chars().take(600).collect::<String>());
        }
        match c.send("textDocument/codeAction", params) {
            Ok(rx) => {
                self.comp.open = None;
                self.insight.hover = None;
                self.insight.fixes = Some(Fixes { key, path, version, at, rx: Some(rx), items: vec![], sel: 0, resolving: None, tool, tries: 0, want });
            }
            Err(e) => fail(self, &tool, e),
        }
    }

    fn insight_fixes_poll(&mut self) {
        let Some(f) = &mut self.insight.fixes else { return };
        // The file changed under the menu: it no longer applies.
        let version = self.tabs.iter().find(|t| t.path.as_deref() == Some(f.path.as_path())).map(|t| t.doc.version);
        if version != Some(f.version) && f.tool.is_none() {
            self.insight.fixes = None;
            return;
        }
        if let Some(rx) = &f.rx {
            match rx.try_recv() {
                Ok(r) => {
                    f.rx = None;
                    if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
                        eprintln!("[fixes] answer {:?}", r.as_ref().map(|v| v.to_string().chars().take(800).collect::<String>()));
                    }
                    let mut items: Vec<J> = r.ok().and_then(|v| v.as_array().cloned()).unwrap_or_default().into_iter().filter(|a| a.get("disabled").is_none_or(|d| d.is_null())).collect();
                    // Preferred fixes first, then quick fixes, then the rest (refactorings, source actions).
                    let rank = |a: &J| (if a["isPreferred"] == true { 0 } else { 1 }, if a["kind"].as_str().is_some_and(|k| k.starts_with("quickfix")) { 0 } else { 1 });
                    items.sort_by_key(rank);
                    // A refactoring key: only its actions; one is applied at once.
                    if let Some(w) = f.want.clone() {
                        items.retain(|a| w.matches(a));
                        if items.is_empty() {
                            self.status = format!("{}: not available here ({} offers nothing for it at the caret)", w.label, f.key.0.name());
                            self.insight.fixes = None;
                            return;
                        }
                        if w.direct && items.len() == 1 {
                            f.items = items;
                            f.sel = 0;
                            self.insight_fix_apply();
                            return;
                        }
                    }
                    f.items = items;
                    let titles: Vec<J> = f.items.iter().map(|a| a["title"].clone()).collect();
                    match f.tool.clone() {
                        Some((id, None)) => {
                            self.insight.fix_replies.insert(id, Ok(json!({ "fixes": titles })));
                            self.insight.fixes = None;
                        }
                        Some((id, Some(want))) => match f.items.iter().position(|a| a["title"].as_str() == Some(want.as_str())) {
                            Some(i) => {
                                f.sel = i;
                                self.insight_fix_apply();
                            }
                            None => {
                                self.insight.fix_replies.insert(id, Err(format!("no quick fix titled {want:?} here; there are: {titles:?}")));
                                self.insight.fixes = None;
                            }
                        },
                        None if f.items.is_empty() => {
                            self.status = "No quick fixes here".into();
                            self.insight.fixes = None;
                        }
                        None => {}
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.ctx.request_repaint_after(Duration::from_millis(50)),
                Err(_) => self.insight.fixes = None,
            }
            return;
        }
        if let Some(rx) = &f.resolving {
            match rx.try_recv() {
                Ok(r) => {
                    f.resolving = None;
                    match r {
                        Ok(a) => {
                            let i = f.sel;
                            f.items[i] = a;
                            self.insight_fix_apply();
                        }
                        // Busy (rust-analyzer after a save): ask again, a few times.
                        Err(e) if super::code_nav::transient(&e) && f.tries < 20 => {
                            f.tries += 1;
                            if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
                                eprintln!("[fixes] resolve again ({}): {e}", f.tries);
                            }
                            self.insight_fix_apply();
                        }
                        Err(e) => {
                            self.status = format!("Quick fix: {e}");
                            if let Some((id, _)) = f.tool {
                                self.insight.fix_replies.insert(id, Err(e));
                            }
                            self.insight.fixes = None;
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.ctx.request_repaint_after(Duration::from_millis(50)),
                Err(_) => self.insight.fixes = None,
            }
        }
    }

    /// Apply the chosen action: its edit, then its command; an action
    /// without either is resolved first (rust-analyzer).
    pub(in crate::app) fn insight_fix_apply(&mut self) {
        let Some(f) = &mut self.insight.fixes else { return };
        let Some(a) = f.items.get(f.sel).cloned() else { return };
        let key = f.key.clone();
        let tool = f.tool.clone();
        // A bare Command: { title, command: "…", arguments }.
        let (edit, command) = if a["command"].is_string() { (None, Some(a.clone())) } else { (a.get("edit").filter(|e| e.is_object()).cloned(), a.get("command").filter(|c| c.is_object()).cloned()) };
        if edit.is_none() && command.is_none() {
            let resolvable = matches!(self.nav.slots.get(&key), Some(Slot::Ready(c)) if c.capabilities["codeActionProvider"]["resolveProvider"] == true);
            if resolvable
                && f.resolving.is_none()
                && let Some(Slot::Ready(c)) = self.nav.slots.get_mut(&key)
                && let Ok(rx) = c.send("codeAction/resolve", a.clone())
            {
                if let Some(f) = &mut self.insight.fixes {
                    f.resolving = Some(rx);
                }
                return;
            }
        }
        self.insight.fixes = None;
        if let Some(e) = &edit {
            self.apply_workspace_edit(e);
        }
        if let Some(c) = &command
            && let Some(Slot::Ready(client)) = self.nav.slots.get_mut(&key)
        {
            let _ = client.send("workspace/executeCommand", json!({ "command": c["command"], "arguments": c.get("arguments").cloned().unwrap_or(json!([])) }));
        }
        let title = a["title"].as_str().unwrap_or("").to_string();
        self.status = format!("Applied: {title}");
        if let Some(p) = self.tabs.get(self.active).and_then(|t| t.path.clone()) {
            self.history_label(&p, format!("Quick fix: {title}"));
        }
        if let Some((id, _)) = tool {
            self.insight.fix_replies.insert(id, Ok(json!({ "applied": title })));
        }
    }

    /// Before the editor: ⌥⏎ / Alt+Enter, F2 / ⇧F2, and the keys of an open menu.
    pub(in crate::app) fn insight_keys(&mut self, ui: &mut egui::Ui) {
        if !self.tabs.get(self.active).is_some_and(|t| t.ed.focused) {
            return;
        }
        if let Some(f) = &mut self.insight.fixes {
            let n = f.items.len().max(1);
            let (mut go, mut close) = (false, false);
            ui.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    f.sel = (f.sel + 1) % n;
                }
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    f.sel = (f.sel + n - 1) % n;
                }
                go = i.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                close = i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            });
            if close {
                self.insight.fixes = None;
                // egui lets go of the focus on Esc: the editor keeps it (IntelliJ).
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.ed.request_focus = true;
                }
            } else if go {
                self.insight_fix_apply();
            }
            return;
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::Enter)) {
            if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
                eprintln!("[fixes] Alt+Enter");
            }
            self.insight_fixes_open(None);
        }
        let (next, prev) = ui.input_mut(|i| (i.consume_key(egui::Modifiers::NONE, egui::Key::F2), i.consume_key(egui::Modifiers::SHIFT, egui::Key::F2)));
        if next || prev {
            self.insight_goto_problem(!prev);
        }
    }

    /// F2 / ⇧F2: the next / previous error (warnings when there are no errors), wrapping.
    pub(in crate::app) fn insight_goto_problem(&mut self, forward: bool) {
        let probs = self.insight_problems(self.active);
        let worst = probs.iter().map(|p| p.severity).min();
        let Some(worst) = worst.filter(|w| *w <= Severity::Warning) else {
            self.status = "No errors or warnings in this file".into();
            return;
        };
        let mut spots: Vec<(usize, usize)> = probs.iter().filter(|p| p.severity == worst).map(|p| (p.line, p.col)).collect();
        spots.dedup();
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let here = t.ed.cursor;
        let target = if forward { spots.iter().find(|s| **s > here).or(spots.first()) } else { spots.iter().rev().find(|s| **s < here).or(spots.last()) };
        if let Some(&(l, c)) = target {
            t.ed.goto(l, c);
            t.ed.request_focus = true;
            let msg = probs.iter().find(|p| (p.line, p.col) == (l, c)).map(|p| p.message.clone()).unwrap_or_default();
            self.status = msg;
        }
    }

    /// Draw the quick-fix menu under the caret.
    pub(in crate::app) fn insight_fixes_draw(&mut self, ctx: &egui::Context) {
        let Some(f) = &self.insight.fixes else { return };
        if f.tool.is_some() {
            return;
        }
        let pal = palette();
        let mut clicked = None;
        egui::Area::new(egui::Id::unique("lsp-fixes")).order(egui::Order::Foreground).fixed_pos(f.at + egui::vec2(0.0, 2.0)).constrain(true).show(ctx, |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(280.0);
                if f.rx.is_some() || f.resolving.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak(format!("{}…", f.want.as_ref().map(|w| w.label).unwrap_or("Quick fixes")));
                    });
                    return;
                }
                for (i, a) in f.items.iter().enumerate() {
                    let quick = a["kind"].as_str().is_none_or(|k| k.starts_with("quickfix"));
                    let r = ui
                        .horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                            crate::editor::paint_bulb(ui.painter(), r.center(), if quick { pal.breakpoint } else { egui::Color32::from_rgb(0xE8, 0xB3, 0x2E) });
                            ui.selectable_label(i == f.sel, a["title"].as_str().unwrap_or(""))
                        })
                        .inner;
                    if r.clicked() {
                        clicked = Some(i);
                    }
                }
            });
        });
        if let Some(i) = clicked {
            if let Some(f) = &mut self.insight.fixes {
                f.sel = i;
            }
            self.insight_fix_apply();
        }
    }

    /// IntelliJ's counter at the top right of the editor: ✕ errors ⚠ warnings,
    /// or a green ✓ once the server checked the file; a click goes to the next one (F2).
    pub(in crate::app) fn insight_widget(&mut self, ui: &mut egui::Ui, editor: egui::Rect, problems: &[Problem]) {
        let Some(path) = self.tabs.get(self.active).and_then(|t| t.path.clone()) else { return };
        let errors = problems.iter().filter(|p| p.severity == Severity::Error).count();
        let warnings = problems.iter().filter(|p| p.severity == Severity::Warning).count();
        let checked = self.insight.reported.contains_key(&path);
        if errors + warnings == 0 && !checked {
            return;
        }
        let pal = palette();
        let font = egui::FontId::proportional(12.0);
        let parts: Vec<(Severity, String)> = [(Severity::Error, errors), (Severity::Warning, warnings)].into_iter().filter(|(_, n)| *n > 0).map(|(s, n)| (s, n.to_string())).collect();
        let w = if parts.is_empty() { 22.0 } else { parts.iter().map(|(_, t)| 18.0 + t.len() as f32 * 7.5 + 6.0).sum::<f32>() + 6.0 };
        // Left of the vertical scrollbar.
        let rect = egui::Rect::from_min_size(egui::pos2(editor.max.x - 12.0 - 8.0 - w, editor.min.y + 6.0), egui::vec2(w, 20.0));
        let resp = ui.interact(rect, ui.make_persistent_id("problems-widget"), egui::Sense::click());
        let p = ui.painter_at(rect.expand(1.0));
        p.rect_filled(rect, 4.0, if resp.hovered() { pal.current_line } else { pal.editor_bg });
        let mut x = rect.min.x + 6.0;
        if parts.is_empty() {
            // ✓ drawn: the fonts have no check mark.
            let c = rect.center();
            let green = egui::Color32::from_rgb(0x59, 0xA8, 0x69);
            p.line_segment([c + egui::vec2(-5.0, 0.0), c + egui::vec2(-1.5, 3.5)], egui::Stroke::new(2.0, green));
            p.line_segment([c + egui::vec2(-1.5, 3.5), c + egui::vec2(5.0, -4.0)], egui::Stroke::new(2.0, green));
        }
        for (s, t) in &parts {
            crate::editor::paint_severity(&p, egui::pos2(x + 6.0, rect.center().y), *s, 11.0);
            p.text(egui::pos2(x + 15.0, rect.center().y), egui::Align2::LEFT_CENTER, t, font.clone(), ui.visuals().text_color());
            x += 18.0 + t.len() as f32 * 7.5 + 6.0;
        }
        let label = match (errors, warnings) {
            (0, 0) => "No problems found".to_string(),
            (e, w) => format!("{e} error{}, {w} warning{}", if e == 1 { "" } else { "s" }, if w == 1 { "" } else { "s" }),
        };
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
        if resp.clicked() {
            self.insight_goto_problem(true);
        }
        resp.on_hover_text(format!("{label}\nF2: next problem, ⇧F2: previous"));
    }

    /// MCP code_fixes: the quick fixes at path:line:column (0-based), or
    /// apply the one with this title. Asked once the file's server is ready;
    /// the answer goes to `fix_replies[id]`.
    pub(in crate::app) fn insight_fixes_tool(&mut self, path: PathBuf, line: usize, col: usize, apply: Option<String>) -> u64 {
        self.insight.next_fix_id += 1;
        let id = self.insight.next_fix_id;
        self.insight.fix_tools.push((id, path, (line, col), apply, Instant::now()));
        id
    }

    /// MCP quick-fix questions waiting for their server.
    fn insight_fix_tools_poll(&mut self) {
        if self.insight.fixes.is_some() || self.insight.fix_tools.is_empty() {
            return;
        }
        let (id, path, at, apply, since) = self.insight.fix_tools.remove(0);
        let Some(i) = self.tabs.iter().position(|t| t.path.as_deref() == Some(path.as_path())) else {
            self.insight.fix_replies.insert(id, Err("the file is not open".into()));
            return;
        };
        self.active = i;
        self.tabs[i].ed.goto(at.0, at.1);
        // Its problems must be known first (they go with the question).
        let ready = self.insight_client(&path).is_some() && self.insight_reported_since(&path);
        if ready {
            self.insight_fixes_open(Some((id, apply)));
        } else if since.elapsed() > Duration::from_secs(180) {
            self.insight.fix_replies.insert(id, Err("the language server did not get ready".into()));
        } else {
            self.insight.fix_tools.push((id, path, at, apply, since));
            self.ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    // ---------------------------------------------------------------- hover

    /// The editor's Hover event: the pointer rests on a word (or left it).
    pub(in crate::app) fn insight_hover(&mut self, ev: Option<(Pos, egui::Pos2)>) {
        let Some((word, at)) = ev else {
            if let Some(h) = &mut self.insight.hover {
                h.leaving = true;
            }
            return;
        };
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(path) = t.path.clone() else { return };
        // The identifier under the pointer, for the debugger's value tooltip.
        let name: String = {
            let line: Vec<char> = t.doc.line(word.0).chars().collect();
            let is_id = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
            let mut a = word.1.min(line.len());
            while a > 0 && is_id(line[a - 1]) {
                a -= 1;
            }
            let mut b = word.1.min(line.len());
            while b < line.len() && is_id(line[b]) {
                b += 1;
            }
            line[a..b].iter().collect()
        };
        let value = if name.is_empty() { None } else { crate::module::services::debug::hover(self, &name) };
        if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
            eprintln!("[hover] {name:?} → debugger value {value:?}");
        }
        let Some(t) = self.tabs.get(self.active) else { return };
        let version = t.doc.version;
        let mut pop = HoverPop { path: path.clone(), word, at, version, rx: None, doc: None, leaving: false, rect: None, value, name: name.clone(), asked: std::time::Instant::now() };
        let debug = std::env::var_os("KERNWAY_DEBUG_LSP").is_some();
        if debug {
            eprintln!("[hover] rest on {word:?} of {}", path.display());
        }
        if let Some(key) = self.insight_client(&path)
            && self.insight_sync(&key, self.active, true)
            && let Some(text) = self.tabs.get(self.active).and_then(|t| t.doc.rope()).map(|r| r.to_string())
            && let Some(Slot::Ready(c)) = self.nav.slots.get_mut(&key)
        {
            pop.rx = c.send("textDocument/hover", lsp::position_params(&path, &text, word.0, word.1)).ok();
        } else {
            pop.doc = Some(String::new());
        }
        self.insight.hover = Some(pop);
    }

    fn insight_hover_poll(&mut self) {
        // The debugger's value of the word, asked again while the card is open.
        let again = self.insight.hover.as_ref().filter(|h| !h.name.is_empty() && h.asked.elapsed() > Duration::from_millis(400)).map(|h| h.name.clone());
        if let Some(name) = again {
            let value = crate::module::services::debug::hover(self, &name);
            if let Some(h) = &mut self.insight.hover {
                h.asked = std::time::Instant::now();
                h.value = value;
            }
            self.ctx.request_repaint_after(Duration::from_millis(450));
        }
        let Some(h) = &mut self.insight.hover else { return };
        if let Some(rx) = &h.rx {
            match rx.try_recv() {
                Ok(r) => {
                    if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
                        eprintln!("[hover] answer {:?}", r.as_ref().map(|v| v.to_string().chars().take(300).collect::<String>()));
                    }
                    h.doc = Some(r.map(|v| without_own_source(&hover_markdown(&v["contents"]))).unwrap_or_default());
                    h.rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.ctx.request_repaint_after(Duration::from_millis(50)),
                Err(_) => {
                    h.doc = Some(String::new());
                    h.rx = None;
                }
            }
        }
    }

    /// Draw the documentation popup (problems at the word, then the docs).
    pub(in crate::app) fn insight_hover_draw(&mut self, ctx: &egui::Context) {
        let Some(h) = &self.insight.hover else { return };
        let t = self.tabs.get(self.active);
        let gone = t.is_none_or(|t| t.path.as_deref() != Some(&h.path) || t.doc.version != h.version);
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let over_pop = h.rect.zip(pointer).is_some_and(|(r, p)| r.expand(6.0).contains(p));
        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if gone || esc || (h.leaving && !over_pop) {
            self.insight.hover = None;
            return;
        }
        let line_text = t.map(|t| t.doc.line(h.word.0).into_owned()).unwrap_or_default();
        let problems: Vec<Problem> = self
            .problems_of(&h.path)
            .into_iter()
            .filter(|p| p.span_on(h.word.0, &line_text).is_some_and(|(a, b)| h.word.1 >= a.saturating_sub(1) && h.word.1 < b.max(a + 1)))
            .collect();
        let doc = h.doc.clone().unwrap_or_default();
        let value = h.value.clone();
        if problems.is_empty() && doc.trim().is_empty() && value.is_none() {
            if h.rx.is_none() {
                self.insight.hover = None;
            }
            return;
        }
        let pal = palette();
        let at = h.at + egui::vec2(-8.0, 2.0);
        let mut fix = false;
        let resp = egui::Area::new(egui::Id::unique("lsp-hover")).order(egui::Order::Tooltip).fixed_pos(at).constrain(true).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(560.0);
                // While debugging: the value first — name = value, its type muted.
                if let Some(v) = &value {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.label(RichText::new(&v.name).monospace().strong());
                        ui.label(RichText::new(" = ").monospace().color(pal.muted));
                        ui.label(RichText::new(&v.value).monospace().color(pal.accent));
                        if !v.type_name.is_empty() {
                            ui.label(RichText::new(format!("   {}", v.type_name)).monospace().color(pal.muted));
                        }
                    });
                    if !problems.is_empty() || !doc.trim().is_empty() {
                        ui.separator();
                    }
                }
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for p in &problems {
                        ui.horizontal_wrapped(|ui| {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                            crate::editor::paint_severity(ui.painter(), r.center(), p.severity, 12.0);
                            ui.label(&p.message);
                        });
                    }
                    // IntelliJ's "Show quick fixes  ⌥⏎" under the problems.
                    if problems.iter().any(|p| p.severity <= Severity::Warning) {
                        let keys = if cfg!(target_os = "macos") { "⌥⏎" } else { "Alt+Enter" };
                        ui.horizontal(|ui| {
                            fix = ui.link("Show quick fixes").clicked();
                            ui.weak(keys);
                        });
                    }
                    if !problems.is_empty() && !doc.trim().is_empty() {
                        ui.separator();
                    }
                    markdown(ui, &doc, pal.muted);
                });
            });
        });
        if let Some(h) = &mut self.insight.hover {
            h.rect = Some(resp.response.rect);
        }
        if fix {
            // The fixes of the problem under the pointer: the caret goes there first.
            let word = self.insight.hover.take().map(|h| h.word);
            if let (Some(w), Some(t)) = (word, self.tabs.get_mut(self.active)) {
                t.ed.cursor = w;
                t.ed.anchor = None;
                t.ed.request_focus = true;
            }
            self.insight_fixes_open(None);
        }
    }

    // ----------------------------------------------------------- completion

    /// After the editor (non-SQL files): open, refresh or close the list from
    /// what was typed; draw it. The list itself is SQL completion's.
    pub(in crate::app) fn lsp_complete_after(&mut self, ui: &mut egui::Ui) {
        let tab = self.active;
        let Some(t) = self.tabs.get(tab) else { return };
        let Some(path) = t.path.clone() else { return };
        if !t.ed.focused {
            self.comp.open = None;
            self.insight.completing = None;
        }
        let version = t.doc.version;
        let typed = version != self.comp.last_version && self.comp.last_tab == tab;
        self.comp.last_version = version;
        self.comp.last_tab = tab;
        if std::mem::take(&mut self.comp.accept) {
            self.insight.completing = None;
            self.insight.cached = None;
            let command = self.comp.open.as_ref().and_then(|c| c.items.get(c.sel)).and_then(|i| i.command.clone());
            self.completion_accept();
            // The item's command (kotlin-lsp makes the real edit with it: it comes back as workspace/applyEdit).
            if let Some(cmd) = command.filter(|c| c["command"].is_string())
                && let Some(key) = self.insight_client(&path)
                && self.insight_sync(&key, tab, true)
                && let Some(Slot::Ready(c)) = self.nav.slots.get_mut(&key)
            {
                let _ = c.send("workspace/executeCommand", json!({ "command": cmd["command"], "arguments": cmd.get("arguments").cloned().unwrap_or(json!([])) }));
            }
            return;
        }
        let explicit = std::mem::take(&mut self.comp.ctrl_space);
        let (line, col) = t.ed.cursor;
        let chars: Vec<char> = t.doc.line(line).chars().collect();
        let col = col.min(chars.len());
        let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let mut start = col;
        while start > 0 && ident(chars[start - 1]) {
            start -= 1;
        }
        let prefix: String = chars[start..col].iter().collect();
        // The caret left the word: close.
        if self.comp.open.as_ref().is_some_and(|c| c.line != line || start != c.start) {
            self.comp.open = None;
        }
        if self.insight.cached.as_ref().is_some_and(|c| c.path != path || c.line != line || c.start != start) {
            self.insight.cached = None;
        }
        // Typed a trigger character (`.` `::` `->` …) or a letter of a word.
        let triggers: Vec<String> = self
            .insight_client(&path)
            .and_then(|k| match self.nav.slots.get(&k) {
                Some(Slot::Ready(c)) => c.capabilities["completionProvider"]["triggerCharacters"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()),
                _ => None,
            })
            .unwrap_or_else(|| vec![".".into()]);
        let before = if col > 0 { Some(chars[col - 1]) } else { None };
        let trigger = typed && prefix.is_empty() && before.is_some_and(|c| triggers.iter().any(|t| t.ends_with(c)));
        let word = typed && before.is_some_and(ident) && !prefix.chars().next().is_some_and(|c| c.is_ascii_digit());
        // A typed space, (, ; … ends the list.
        if typed && !word && !trigger {
            self.comp.open = None;
            self.insight.cached = None;
            self.insight.completing = None;
        }
        let refilter = self.insight.cached.is_some() && (word || explicit);
        let mut ask = explicit || trigger || (word && (self.insight.cached.is_none() || self.insight.cached.as_ref().is_some_and(|c| c.incomplete)));
        // Wanted before the server was ready, still at the same word.
        let mut explicit = explicit;
        match self.insight.wanted.take() {
            Some(w) if w.0 == path && w.1 == line && w.2 == start => {
                ask = true;
                explicit |= w.3;
            }
            _ => {}
        }
        if ask && self.insight_client(&path).is_none() {
            self.insight.wanted = Some((path.clone(), line, start, explicit));
            self.ctx.request_repaint_after(Duration::from_millis(100));
        }
        if ask
            && let Some(key) = self.insight_client(&path)
            && self.insight_sync(&key, tab, true)
            && let Some(text) = self.tabs.get(tab).and_then(|t| t.doc.rope()).map(|r| r.to_string())
            && let Some(Slot::Ready(c)) = self.nav.slots.get_mut(&key)
        {
            let mut p = lsp::position_params(&path, &text, line, col);
            p["context"] = if trigger { json!({ "triggerKind": 2, "triggerCharacter": before.map(String::from) }) } else { json!({ "triggerKind": 1 }) };
            if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
                eprintln!("[completion] ask at {line}:{col} prefix {prefix:?} trigger {trigger} explicit {explicit}");
            }
            if let Ok(rx) = c.send("textDocument/completion", p) {
                self.insight.completing = Some(Asking { path: path.clone(), line, start, explicit, rx });
            }
        }
        // An answer.
        let mut answered = false;
        if let Some(a) = &self.insight.completing {
            match a.rx.try_recv() {
                Ok(r) => {
                    let a = self.insight.completing.take().unwrap();
                    if a.path == path && a.line == line && a.start == start {
                        let v = r.unwrap_or(J::Null);
                        let incomplete = v["isIncomplete"].as_bool().unwrap_or(false);
                        let list = if v.is_array() { v.as_array().cloned() } else { v["items"].as_array().cloned() }.unwrap_or_default();
                        if std::env::var_os("KERNWAY_DEBUG_LSP").is_some() {
                            let labels: Vec<&str> = list.iter().filter_map(|i| i["label"].as_str()).take(30).collect();
                            eprintln!("[completion] at {line}:{start} prefix {prefix:?} incomplete {} {} items: {labels:?}", v["isIncomplete"], list.len());
                        }
                        let items = self.completion_items(tab, &list);
                        self.insight.cached = Some(Cached { path: path.clone(), line, start, incomplete, items, explicit: a.explicit });
                        answered = true;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(_) => self.insight.completing = None,
            }
        }
        // Show (or refilter) the list: after an answer, while typing, when asked.
        if let Some(c) = &self.insight.cached
            && (answered || refilter || (typed && self.comp.open.is_some()))
        {
            let items = filter_items(&c.items, &prefix);
            if items.is_empty() {
                self.comp.open = None;
            } else {
                let sel = self.comp.open.as_ref().map(|o| o.sel).unwrap_or(0).min(items.len() - 1);
                self.comp.open = Some(Comp { items, sel, line, start, explicit: c.explicit, waiting: None });
            }
        }
        self.completion_draw(ui);
    }

    /// Completion items of the server → the list's items.
    fn completion_items(&self, tab: usize, list: &[J]) -> Vec<(String, String, Item)> {
        let Some(t) = self.tabs.get(tab) else { return vec![] };
        let col_of = |p: &J| -> (usize, usize) {
            let l = p["line"].as_u64().unwrap_or(0) as usize;
            let text = if l < t.doc.line_count() { t.doc.line(l).into_owned() } else { String::new() };
            (l, lsp::char_col(&text, p["character"].as_u64().unwrap_or(0) as u32) as usize)
        };
        list.iter()
            .map(|it| {
                let label = it["label"].as_str().unwrap_or("").to_string();
                let edit = &it["textEdit"];
                let (raw, from) = match edit["newText"].as_str() {
                    Some(n) => {
                        let range = if edit["range"].is_object() { &edit["range"] } else { &edit["replace"] };
                        (n.to_string(), range.get("start").map(|s| col_of(s).1))
                    }
                    None => (it["insertText"].as_str().unwrap_or(&label).to_string(), None),
                };
                let (insert, select) = if it["insertTextFormat"] == 2 { snippet(&raw) } else { (raw.clone(), None) };
                let extra = it["additionalTextEdits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| (col_of(&e["range"]["start"]), col_of(&e["range"]["end"]), e["newText"].as_str().unwrap_or("").to_string()))
                    .collect();
                let detail = it["labelDetails"]["detail"].as_str().map(|d| format!("{d} ")).unwrap_or_default() + it["detail"].as_str().or(it["labelDetails"]["description"].as_str()).unwrap_or("");
                let filter = it["filterText"].as_str().unwrap_or(&label).to_string();
                let sort = it["sortText"].as_str().unwrap_or(&label).to_string();
                let command = it.get("command").filter(|c| c.is_object()).cloned();
                let snip = (it["insertTextFormat"] == 2 && raw.contains('$')).then(|| raw.clone());
                (filter, sort, Item { label, insert, kind: kind_name(it["kind"].as_u64()), detail: detail.trim().chars().take(80).collect(), from, select, extra, command, snippet: snip })
            })
            .collect()
    }
}

/// Items matching `prefix` (start of the word first, then anywhere), in the
/// server's order within each group.
fn filter_items(items: &[(String, String, Item)], prefix: &str) -> Vec<Item> {
    let p = prefix.to_lowercase();
    let mut v: Vec<(u8, &String, &Item)> = items
        .iter()
        .filter_map(|(f, s, it)| {
            let f = f.to_lowercase();
            let rank = if f.starts_with(&p) {
                0
            } else if p.len() >= 2 && f.contains(&p) {
                1
            } else {
                return None;
            };
            Some((rank, s, it))
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(b.1)));
    v.into_iter().take(100).map(|(_, _, it)| it.clone()).filter(|it| !(it.insert == prefix && it.extra.is_empty())).collect()
}

/// LSP CompletionItemKind → the list's kind name.
fn kind_name(k: Option<u64>) -> &'static str {
    match k.unwrap_or(1) {
        2 => "method",
        3 => "function",
        4 => "constructor",
        5 => "field",
        6 => "variable",
        7 => "class",
        8 => "interface",
        9 => "module",
        10 => "property",
        11 => "unit",
        12 => "value",
        13 => "enum",
        14 => "keyword",
        15 => "snippet",
        17 => "file",
        19 => "folder",
        20 => "enum member",
        21 => "constant",
        22 => "struct",
        23 => "event",
        24 => "operator",
        25 => "type parameter",
        _ => "text",
    }
}

/// A snippet (`foo(${1:x}, $2)$0`) → its text and the first placeholder to
/// select (char offsets; an empty range = where the caret goes).
pub(in crate::app) fn snippet(s: &str) -> (String, Option<(usize, usize)>) {
    let mut out = String::new();
    let mut n = 0usize; // chars in out
    let mut first: Option<(u32, usize, usize)> = None; // (tab stop, from, to)
    let mut open: Vec<(u32, usize)> = vec![];
    let note = |first: &mut Option<(u32, usize, usize)>, stop: u32, a: usize, b: usize| {
        // $1 first, … $0 (the end) last.
        let k = if stop == 0 { u32::MAX } else { stop };
        if first.is_none_or(|f| k < if f.0 == 0 { u32::MAX } else { f.0 }) {
            *first = Some((stop, a, b));
        }
    };
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '\\' && i + 1 < cs.len() {
            out.push(cs[i + 1]);
            n += 1;
            i += 2;
            continue;
        }
        if c == '$' && i + 1 < cs.len() {
            if cs[i + 1].is_ascii_digit() {
                let mut j = i + 1;
                while j < cs.len() && cs[j].is_ascii_digit() {
                    j += 1;
                }
                let stop: u32 = cs[i + 1..j].iter().collect::<String>().parse().unwrap_or(0);
                note(&mut first, stop, n, n);
                i = j;
                continue;
            }
            if cs[i + 1] == '{' {
                let mut j = i + 2;
                while j < cs.len() && cs[j].is_ascii_digit() {
                    j += 1;
                }
                let stop: u32 = cs[i + 2..j].iter().collect::<String>().parse().unwrap_or(0);
                match cs.get(j) {
                    Some(':') => {
                        open.push((stop, n));
                        i = j + 1;
                        continue;
                    }
                    Some('|') => {
                        // A choice: its first option.
                        let mut k = j + 1;
                        let a = n;
                        while k < cs.len() && cs[k] != ',' && cs[k] != '|' {
                            out.push(cs[k]);
                            n += 1;
                            k += 1;
                        }
                        while k < cs.len() && cs[k] != '}' {
                            k += 1;
                        }
                        note(&mut first, stop, a, n);
                        i = k + 1;
                        continue;
                    }
                    Some('}') => {
                        note(&mut first, stop, n, n);
                        i = j + 1;
                        continue;
                    }
                    _ => {}
                }
            }
        }
        if c == '}'
            && let Some((stop, a)) = open.pop()
        {
            note(&mut first, stop, a, n);
            i += 1;
            continue;
        }
        out.push(c);
        n += 1;
        i += 1;
    }
    (out, first.map(|(_, a, b)| (a, b)))
}

/// Hover `contents` (MarkupContent, MarkedString or a list of them) → markdown.
/// jdtls ends a hover on the project's own code with `Source: *name_1a2b3c4d*`
/// (its internal project name): noise to a person. A library's source line
/// (`Source: *java.base*`) stays.
fn without_own_source(md: &str) -> String {
    let own = |l: &str| {
        // Markdown may escape it (`\*name\_1a2b3c4d\*`) or link it
        // (`*[name_1a2b3c4d](file:///…)*`, what jdtls sends).
        let l = l.replace('\\', "");
        let Some(n) = l.trim().strip_prefix("Source: *").and_then(|r| r.strip_suffix('*')) else { return false };
        let n = n.strip_prefix('[').and_then(|r| r.split_once("](")).map(|(t, _)| t).unwrap_or(n);
        n.rsplit_once('_').is_some_and(|(_, h)| h.len() == 8 && h.chars().all(|c| c.is_ascii_hexdigit()))
    };
    let kept: Vec<&str> = md.lines().filter(|l| !own(l)).collect();
    kept.join("\n").trim_end().trim_end_matches("---").trim_end().to_string()
}

fn hover_markdown(c: &J) -> String {
    match c {
        J::String(s) => s.clone(),
        J::Array(a) => a.iter().map(hover_markdown).filter(|s| !s.trim().is_empty()).collect::<Vec<_>>().join("\n\n---\n\n"),
        J::Object(o) => match (o.get("language").and_then(J::as_str), o.get("value").and_then(J::as_str)) {
            // csharp-ls sends markdown as a "language".
            (Some("markdown"), Some(v)) => v.to_string(),
            (Some(l), Some(v)) => format!("```{l}\n{v}\n```"),
            (None, Some(v)) => v.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// A small markdown renderer: code blocks in the editor font, headings,
/// rules, paragraphs (inline marks removed).
fn markdown(ui: &mut egui::Ui, md: &str, muted: egui::Color32) {
    let pal = palette();
    let mut code: Option<Vec<&str>> = None;
    let mut para = String::new();
    let flush = |ui: &mut egui::Ui, para: &mut String| {
        if !para.trim().is_empty() {
            ui.label(inline(para.trim()));
        }
        para.clear();
    };
    for l in md.lines() {
        if l.trim_start().starts_with("```") {
            match code.take() {
                Some(lines) => {
                    egui::Frame::new().fill(pal.editor_bg).corner_radius(3.0).inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
                        ui.label(RichText::new(lines.join("\n")).monospace());
                    });
                }
                None => {
                    flush(ui, &mut para);
                    code = Some(vec![]);
                }
            }
            continue;
        }
        if let Some(c) = &mut code {
            c.push(l);
            continue;
        }
        let t = l.trim();
        if t == "---" || t == "***" || t == "___" {
            flush(ui, &mut para);
            ui.separator();
        } else if let Some(h) = t.strip_prefix('#') {
            flush(ui, &mut para);
            ui.label(RichText::new(inline(h.trim_start_matches('#').trim())).strong());
        } else if t.is_empty() {
            flush(ui, &mut para);
        } else if t.starts_with("- ") || t.starts_with("* ") || t.starts_with('@') {
            flush(ui, &mut para);
            ui.label(RichText::new(inline(t)).color(muted));
        } else {
            if !para.is_empty() {
                para.push(' ');
            }
            para.push_str(t);
        }
    }
    if let Some(lines) = code {
        ui.label(RichText::new(lines.join("\n")).monospace());
    }
    flush(ui, &mut para);
}

/// Inline markdown → plain text: `code`, **bold**, _em_, [text](url), \escapes.
fn inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        match cs[i] {
            '\\' if i + 1 < cs.len() && cs[i + 1].is_ascii_punctuation() => {
                out.push(cs[i + 1]);
                i += 2;
                continue;
            }
            '`' => {}
            '*' if cs.get(i + 1) == Some(&'*') => i += 1,
            '[' => {
                // [text](url) → text
                if let Some(close) = cs[i..].iter().position(|&c| c == ']').map(|p| p + i)
                    && cs.get(close + 1) == Some(&'(')
                    && let Some(end) = cs[close..].iter().position(|&c| c == ')').map(|p| p + close)
                {
                    out.extend(&cs[i + 1..close]);
                    i = end + 1;
                    continue;
                }
                out.push('[');
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hover_drops_jdtls_internal_project_name_only() {
        let md = "```java\nint[] nums - Shop.main(String[])\n```\n\n---\n\nSource: *hovertest_80bb3909*";
        assert_eq!(without_own_source(md), "```java\nint[] nums - Shop.main(String[])\n```");
        let escaped = "```java\nint x\n```\n\nSource: \\*shop\\_0a1b2c3d\\*";
        assert_eq!(without_own_source(escaped), "```java\nint x\n```", "escaped markdown too");
        let linked = "```java\nint[] nums\n```\n\nSource: *[hovertest_80bb3909](file:///tmp/hovertest)*";
        assert_eq!(without_own_source(linked), "```java\nint[] nums\n```", "as jdtls sends it: a link");
        let lib = "```java\nString java.lang.String.trim()\n```\n\nSource: *java.base*";
        assert_eq!(without_own_source(lib), lib, "a library's source stays");
    }

    #[test]
    fn snippets_and_markdown() {
        assert_eq!(snippet("println(${1:x})$0"), ("println(x)".into(), Some((8, 9))));
        assert_eq!(snippet("for (${1:i} in $2) {\n\t$0\n}"), ("for (i in ) {\n\t\n}".into(), Some((5, 6))));
        assert_eq!(snippet("foo()$0"), ("foo()".into(), Some((5, 5))));
        assert_eq!(snippet("${1|public,private|} x"), ("public x".into(), Some((0, 6))));
        assert_eq!(snippet("a\\$b"), ("a$b".into(), None));
        assert_eq!(inline("Returns `x` — see [docs](http://a) and **bold**\\_"), "Returns x — see docs and bold_");
        assert_eq!(hover_markdown(&json!([{ "language": "kotlin", "value": "fun f()" }, "doc"])), "```kotlin\nfun f()\n```\n\n---\n\ndoc");
        assert_eq!(hover_markdown(&json!([{ "language": "markdown", "value": "`` double P() ``" }])), "`` double P() ``");
        assert_eq!(kind_name(Some(2)), "method");
    }

    #[test]
    fn completion_filter_keeps_server_order() {
        let it = |l: &str, s: &str| (l.to_string(), s.to_string(), Item { label: l.into(), insert: l.into(), ..Default::default() });
        let items = vec![it("toString", "b"), it("total", "a"), it("subtotal", "c"), it("hash", "d")];
        let got: Vec<String> = filter_items(&items, "to").into_iter().map(|i| i.label).collect();
        assert_eq!(got, ["total", "toString", "subtotal"]);
    }
}
