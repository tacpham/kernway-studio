//! Code navigation for every language with a language server (src/lsp),
//! with IntelliJ's keys — the same as for SQL:
//!
//! * **Go to Declaration** — ⌘B / Ctrl+B, ⌘/Ctrl+click;
//! * **Go to Implementation** — ⌥⌘B / Ctrl+Alt+B;
//! * **Find Usages** — ⌥F7 / Alt+F7;
//! * **Call Hierarchy** — ⌃⌥H / Ctrl+Alt+H (callers; switch to callees),
//!   expanded level by level.
//!
//! Results go to the **Usages** tool window. A server starts on first use per
//! project root (on a worker thread); a missing one is offered for install
//! into kernway's tools folder. While a server indexes it answers empty or
//! "content modified": the question is asked again for a while.

use crate::app::App;
use crate::dialog::{self, Outcome, Role, Size};
use crate::icons::{self, Glyph};
use crate::lsp::{self, CallItem, Client, Location, servers::Server};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

pub(in crate::app) type Key = (Server, PathBuf);

/// A server being installed, and the question to ask once it is there.
type Installing = (Server, Receiver<Result<(), String>>, Ask);

pub(in crate::app) enum Slot {
    Starting(Receiver<Result<Client, String>>),
    Ready(Box<Client>),
    Failed(String),
}

/// What a question is for.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::app) enum Ask {
    Declaration,
    Implementation,
    Usages,
    Hierarchy { callers: bool },
    /// Children of a hierarchy node.
    Expand { node: usize },
    /// An MCP tool: the answer is kept under this id.
    Tool { id: u64, what: &'static str },
    /// Reformat Code: the file, as of this text version.
    Format { path: PathBuf, version: u64 },
    /// Go to Symbol / Search Everywhere: `workspace/symbol` for this text.
    Symbols { text: String },
    /// Rename (⇧F6): the name at the caret, everywhere, to this.
    Rename { name: String },
    /// File Structure / breadcrumbs: the file's symbols, as of this version.
    Outline { path: PathBuf, version: u64 },
}

/// A question waiting for its server (starting) or for its answer.
struct Query {
    key: Key,
    ask: Ask,
    method: String,
    params: J,
    /// The documents to sync first (path, text, version).
    docs: Vec<(PathBuf, String, u64)>,
    rx: Option<Receiver<Result<J, String>>>,
    started: Instant,
    retry_at: Option<Instant>,
    target: String,
    /// Its server was not running yet when asked (it may answer empty while loading).
    cold: bool,
}

#[derive(Clone, Debug)]
pub(in crate::app) struct Hit {
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
    pub text: String,
}

pub(in crate::app) struct Node {
    pub item: CallItem,
    /// Where the call happens (in the caller for callers).
    pub sites: Vec<Location>,
    pub children: Option<Vec<usize>>,
    pub open: bool,
    pub loading: bool,
    pub depth: usize,
}

pub(in crate::app) enum View {
    Usages { title: String, hits: Vec<Hit> },
    Hierarchy { key: Key, callers: bool, nodes: Vec<Node> },
}

#[derive(Default)]
pub(in crate::app) struct CodeNav {
    pub(in crate::app) slots: HashMap<Key, Slot>,
    queries: Vec<Query>,
    pub view: Option<View>,
    /// "Install <server>?" — and the question to ask once it is there.
    install_prompt: Option<(Server, Ask)>,
    installing: Option<Installing>,
    /// MCP answers by id.
    pub replies: HashMap<u64, Result<J, String>>,
    next_id: u64,
}

/// Errors a server gives while it is still loading the project.
pub(in crate::app) fn transient(e: &str) -> bool {
    let e = e.to_ascii_lowercase();
    e.contains("content modified") || e.contains("waiting") || e.contains("not ready") || e.contains("loading") || e.contains("cancel")
}

fn read_line(path: &Path, line: u32, cache: &mut HashMap<PathBuf, Vec<String>>) -> String {
    let lines = cache.entry(path.to_path_buf()).or_insert_with(|| std::fs::read_to_string(path).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default());
    lines.get(line as usize).map(|l| l.trim().to_string()).unwrap_or_default()
}

fn hits(locs: &[Location]) -> Vec<Hit> {
    let mut cache = HashMap::new();
    let mut v: Vec<Hit> = locs.iter().map(|l| Hit { path: l.path.clone(), line: l.line, col: l.col, text: read_line(&l.path, l.line, &mut cache) }).collect();
    v.sort_by(|a, b| (&a.path, a.line, a.col).cmp(&(&b.path, b.line, b.col)));
    v.dedup_by(|a, b| a.path == b.path && a.line == b.line && a.col == b.col);
    v
}

impl App {
    /// The language server of the active tab's file, if it has one.
    pub(in crate::app) fn nav_server(&self) -> Option<Server> {
        self.tabs.get(self.active).and_then(|t| t.path.as_deref()).and_then(Server::for_path)
    }

    /// Ask the server of the active file about the caret position.
    pub(in crate::app) fn nav_ask(&mut self, ask: Ask) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(path) = t.path.clone() else { return };
        let Some(server) = Server::for_path(&path) else {
            // No language server for it (Scala, Clojure, Lua…): a declaration
            // is still found in kernway's code index.
            if let Some(text) = t.doc.rope().map(|r| r.to_string()) {
                let target = word_at(&text, t.ed.cursor.0, t.ed.cursor.1);
                if !target.is_empty() && self.nav_by_index(&ask, &path, &target) {
                    return;
                }
            }
            // An agent's question gets its answer now, not a timeout.
            if let Ask::Tool { id, .. } = ask {
                self.nav.replies.insert(id, Err("no language server for this kind of file, and the code index has no declaration of that name".into()));
            }
            self.status = "No language server for this kind of file".into();
            return;
        };
        if !server.installed() {
            self.nav.install_prompt = Some((server, ask));
            return;
        }
        let Some(text) = t.doc.rope().map(|r| r.to_string()) else {
            self.status = "Large files are not analysed".into();
            return;
        };
        let (line, col) = t.ed.cursor;
        let target = word_at(&text, line, col);
        if target.is_empty() && !matches!(ask, Ask::Tool { .. } | Ask::Format { .. } | Ask::Outline { .. }) {
            self.status = format!("{}: put the caret on a name", ask_label(&ask));
            return;
        }
        let (method, mut params) = match ask {
            Ask::Declaration => ("textDocument/definition", lsp::position_params(&path, &text, line, col)),
            Ask::Implementation | Ask::Tool { what: "implementation", .. } => ("textDocument/implementation", lsp::position_params(&path, &text, line, col)),
            Ask::Usages | Ask::Tool { what: "usages", .. } => ("textDocument/references", lsp::position_params(&path, &text, line, col)),
            Ask::Hierarchy { .. } | Ask::Tool { what: "callers" | "callees", .. } => ("textDocument/prepareCallHierarchy", lsp::position_params(&path, &text, line, col)),
            Ask::Tool { .. } => ("textDocument/definition", lsp::position_params(&path, &text, line, col)),
            Ask::Format { .. } => ("textDocument/formatting", lsp::formatting_params(&path)),
            Ask::Outline { .. } => ("textDocument/documentSymbol", json!({ "textDocument": { "uri": lsp::uri(&path) } })),
            Ask::Rename { ref name } => {
                let mut p = lsp::position_params(&path, &text, line, col);
                p["newName"] = json!(name);
                ("textDocument/rename", p)
            }
            Ask::Expand { .. } | Ask::Symbols { .. } => return,
        };
        if method == "textDocument/references" {
            params["context"] = json!({ "includeDeclaration": false });
        }
        let root = server.root(&path, self.project.as_ref().map(|p| p.root.as_path()));
        let key = (server, root);
        // Every open file of that server: unsaved edits elsewhere count too.
        let docs: Vec<(PathBuf, String, u64)> = self
            .tabs
            .iter()
            .filter_map(|t| {
                let p = t.path.as_ref()?;
                (Server::for_path(p) == Some(server) && p.starts_with(&key.1)).then(|| Some((p.clone(), t.doc.rope()?.to_string(), t.doc.version)))?
            })
            .collect();
        let cold = !matches!(self.nav.slots.get(&key), Some(Slot::Ready(_)));
        self.nav_start(&key);
        self.status = match self.nav.slots.get(&key) {
            Some(Slot::Starting(_)) => format!("Starting {}…", server.name()),
            _ => format!("{}…", ask_label(&ask)),
        };
        self.nav.queries.push(Query { key, ask, method: method.into(), params, docs, rx: None, started: Instant::now(), retry_at: None, target, cold });
    }

    /// A Reformat Code question is waiting for its server.
    pub(in crate::app) fn nav_formatting(&self) -> bool {
        self.nav.queries.iter().any(|q| matches!(q.ask, Ask::Format { .. }))
    }

    pub(in crate::app) fn nav_start(&mut self, key: &Key) {
        if matches!(self.nav.slots.get(key), Some(Slot::Ready(_)) | Some(Slot::Starting(_))) {
            return;
        }
        let (server, root) = key.clone();
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            server.prepare(&root);
            let r = server
                .command(&root)
                .ok_or_else(|| format!("{} is not installed", server.name()))
                .and_then(|(cmd, args)| Client::start(server.name(), &cmd, &args, &root, &crate::lsp::servers::server_env(server, &root), server.init_options()));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.nav.slots.insert(key.clone(), Slot::Starting(rx));
    }

    /// Children of a hierarchy node (callers or callees).
    fn nav_expand(&mut self, node: usize) {
        let Some(View::Hierarchy { key, callers, nodes }) = &mut self.nav.view else { return };
        let Some(n) = nodes.get_mut(node) else { return };
        n.open = !n.open;
        if n.children.is_some() || n.loading || !n.open {
            return;
        }
        n.loading = true;
        let method = if *callers { "callHierarchy/incomingCalls" } else { "callHierarchy/outgoingCalls" };
        let params = json!({ "item": n.item.raw });
        let key = key.clone();
        self.nav.queries.push(Query { key, ask: Ask::Expand { node }, method: method.into(), params, docs: vec![], rx: None, started: Instant::now(), retry_at: None, target: String::new(), cold: false });
    }

    /// Start servers, send questions, take answers (every frame).
    pub(in crate::app) fn nav_poll(&mut self) {
        // Servers starting.
        let mut failed = vec![];
        for (k, slot) in self.nav.slots.iter_mut() {
            if let Slot::Starting(rx) = slot {
                match rx.try_recv() {
                    Ok(Ok(c)) => *slot = Slot::Ready(Box::new(c)),
                    Ok(Err(e)) => {
                        failed.push(e.clone());
                        *slot = Slot::Failed(e);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                    Err(_) => *slot = Slot::Failed(format!("{} did not start", k.0.name())),
                }
            }
        }
        for e in failed {
            self.status = e;
        }
        // An install finished.
        if let Some((server, rx, _)) = &self.nav.installing
            && let Ok(r) = rx.try_recv()
        {
            let (server, ask) = (*server, self.nav.installing.take().map(|i| i.2).unwrap_or(Ask::Declaration));
            match r {
                Ok(()) => {
                    self.status = format!("{} installed", server.name());
                    self.nav_ask(ask);
                }
                Err(e) => self.status = format!("Installing {}: {e}", server.name()),
            }
        }
        let mut done: Vec<(Query, Result<J, String>)> = vec![];
        let now = Instant::now();
        let mut keep = vec![];
        for mut q in std::mem::take(&mut self.nav.queries) {
            match self.nav.slots.get_mut(&q.key) {
                Some(Slot::Failed(e)) => {
                    let e = e.clone();
                    done.push((q, Err(e)));
                    continue;
                }
                Some(Slot::Ready(c)) => {
                    // A server that stopped (crashed, killed) is started
                    // again and the question waits for it.
                    if !c.alive() {
                        let key = q.key.clone();
                        q.rx = None;
                        keep.push(q);
                        self.nav_restart(&key);
                        continue;
                    }
                    // Formatting: only from servers that offer it.
                    if q.rx.is_none() && matches!(q.ask, Ask::Format { .. }) && c.capabilities.get("documentFormattingProvider").is_none_or(|v| v.is_null() || *v == J::Bool(false)) {
                        let e = format!("{} does not format files", c.name);
                        done.push((q, Err(e)));
                        continue;
                    }
                    if q.rx.is_none() && q.retry_at.is_none_or(|t| now >= t) {
                        for (p, text, v) in &q.docs {
                            let _ = c.sync(p, text, *v);
                        }
                        match c.send(&q.method, q.params.clone()) {
                            Ok(rx) => q.rx = Some(rx),
                            Err(e) => {
                                done.push((q, Err(e)));
                                continue;
                            }
                        }
                    }
                }
                _ => {}
            }
            let Some(rx) = &q.rx else {
                keep.push(q);
                continue;
            };
            match rx.try_recv() {
                Ok(r) => {
                    // Still indexing: ask again in a moment (for up to 90 s).
                    let empty = matches!(&r, Ok(J::Null)) || r.as_ref().is_ok_and(|v| v.as_array().is_some_and(|a| a.is_empty()));
                    let retry = match &r {
                        Err(e) => transient(e),
                        // Formatting: "nothing to change" is believed, unless the
                        // server has only just started (csharp-ls answers [] while
                        // it loads the project).
                        Ok(_) if matches!(q.ask, Ask::Format { .. }) => empty && q.cold && q.started.elapsed() < Duration::from_secs(10),
                        // Symbols: "none" is an answer, unless the server is still loading.
                        Ok(_) if matches!(q.ask, Ask::Symbols { .. } | Ask::Outline { .. }) => empty && q.cold && q.started.elapsed() < Duration::from_secs(15),
                        Ok(_) => empty && !matches!(q.ask, Ask::Expand { .. }) && q.started.elapsed() < Duration::from_secs(20),
                    };
                    if retry && q.started.elapsed() < Duration::from_secs(90) {
                        q.rx = None;
                        q.retry_at = Some(now + Duration::from_millis(600));
                        keep.push(q);
                    } else {
                        done.push((q, r));
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => keep.push(q),
                Err(_) => done.push((q, Err("the language server stopped".into()))),
            }
        }
        if !keep.is_empty() {
            self.ctx.request_repaint_after(Duration::from_millis(150));
        }
        self.nav.queries = keep;
        for (q, r) in done {
            self.nav_answer(q, r);
        }
    }

    fn nav_answer(&mut self, q: Query, r: Result<J, String>) {
        // The server found no declaration (a Groovy script, a file it does not
        // build): kernway's code index may know it.
        let is_decl = matches!(q.ask, Ask::Declaration | Ask::Tool { what: "declaration", .. });
        let empty = r.as_ref().map(|v| lsp::locations(v).is_empty()).unwrap_or(true);
        if is_decl
            && empty
            && let Some(path) = self.tabs.get(self.active).and_then(|t| t.path.clone())
            && self.nav_by_index(&q.ask, &path, &q.target)
        {
            return;
        }
        if let Ask::Symbols { text } = &q.ask {
            self.goto_symbols_answer(text, r);
            return;
        }
        if let Ask::Outline { path, version } = &q.ask {
            self.structure_answer(path, *version, r);
            return;
        }
        if let Ask::Rename { name } = &q.ask {
            match r {
                Ok(e) if e.is_object() => {
                    let files = e["changes"].as_object().map(|m| m.len()).unwrap_or(0) + e["documentChanges"].as_array().map(|a| a.len()).unwrap_or(0);
                    self.apply_workspace_edit(&e);
                    self.status = format!("Renamed {} → {name} in {files} file{}", q.target, if files == 1 { "" } else { "s" });
                }
                Ok(_) => self.status = format!("Rename: {} cannot be renamed here", q.target),
                Err(e) => self.status = format!("Rename: {e}"),
            }
            return;
        }
        if let Ask::Format { path, version } = &q.ask {
            self.reformat_lsp_answer(path, *version, q.key.0.name(), r);
            return;
        }
        if let Ask::Tool { id, what } = q.ask {
            let out = match (what, r) {
                (_, Err(e)) => Err(e),
                ("callers" | "callees", Ok(v)) => {
                    // Prepared item → its callers / callees, asked now (blocking a little: MCP waits anyway).
                    let items = lsp::call_items(&v);
                    match items.first() {
                        None => Ok(json!({ "target": q.target, "calls": [] })),
                        Some(it) => {
                            let method = if what == "callers" { "callHierarchy/incomingCalls" } else { "callHierarchy/outgoingCalls" };
                            let c = match self.nav.slots.get_mut(&q.key) {
                                Some(Slot::Ready(c)) => c,
                                _ => return,
                            };
                            match c.send(method, json!({ "item": it.raw })).and_then(|rx| rx.recv_timeout(Duration::from_secs(30)).map_err(|_| "timeout".to_string())?) {
                                Ok(v) => Ok(json!({
                                    "target": it.name,
                                    "calls": lsp::calls(&v, what == "callers").iter().map(|(c, sites)| json!({
                                        "name": c.name, "detail": c.detail, "path": c.loc.path, "line": c.loc.line + 1,
                                        "sites": sites.iter().map(|s| json!({ "path": s.path, "line": s.line + 1 })).collect::<Vec<_>>(),
                                    })).collect::<Vec<_>>(),
                                })),
                                Err(e) => Err(e),
                            }
                        }
                    }
                }
                (_, Ok(v)) => {
                    let mut cache = HashMap::new();
                    Ok(json!({ "target": q.target, "locations": lsp::locations(&v).iter().map(|l| json!({ "path": l.path, "line": l.line + 1, "column": l.col + 1, "text": read_line(&l.path, l.line, &mut cache) })).collect::<Vec<_>>() }))
                }
            };
            self.nav.replies.insert(id, out);
            return;
        }
        let v = match r {
            Ok(v) => v,
            Err(e) => {
                if let Ask::Expand { node } = q.ask
                    && let Some(View::Hierarchy { nodes, .. }) = &mut self.nav.view
                    && let Some(n) = nodes.get_mut(node)
                {
                    n.loading = false;
                }
                self.status = format!("{}: {e}", ask_label(&q.ask));
                return;
            }
        };
        match q.ask {
            Ask::Declaration | Ask::Implementation => {
                let locs = lsp::locations(&v);
                match locs.len() {
                    0 => self.status = format!("{}: nothing found for {}", ask_label(&q.ask), q.target),
                    1 => {
                        self.nav_open(&locs[0].path, locs[0].line, locs[0].col);
                        self.status = String::new();
                    }
                    n => {
                        let what = if q.ask == Ask::Declaration { "Declarations" } else { "Implementations" };
                        self.nav.view = Some(View::Usages { title: format!("{what} of {} ({n})", q.target), hits: hits(&locs) });
                        self.layout.show_usages();
                    }
                }
            }
            Ask::Usages => {
                let h = hits(&lsp::locations(&v));
                let files = h.iter().map(|h| &h.path).collect::<std::collections::HashSet<_>>().len();
                self.status = format!("{} usages of {} in {files} files", h.len(), q.target);
                self.nav.view = Some(View::Usages { title: format!("Usages of {} — {} in {files} files", q.target, h.len()), hits: h });
                self.layout.show_usages();
            }
            Ask::Hierarchy { callers } => {
                let items = lsp::call_items(&v);
                if items.is_empty() {
                    self.status = format!("Call Hierarchy: {} is not a function or method", q.target);
                    return;
                }
                let nodes = items.into_iter().map(|item| Node { item, sites: vec![], children: None, open: false, loading: false, depth: 0 }).collect();
                self.nav.view = Some(View::Hierarchy { key: q.key, callers, nodes });
                self.nav_expand(0);
                self.layout.show_usages();
                self.status = String::new();
            }
            Ask::Expand { node } => {
                let Some(View::Hierarchy { callers, nodes, .. }) = &mut self.nav.view else { return };
                let calls = lsp::calls(&v, *callers);
                let depth = nodes.get(node).map(|n| n.depth + 1).unwrap_or(1);
                let mut kids = vec![];
                for (item, sites) in calls {
                    kids.push(nodes.len());
                    nodes.push(Node { item, sites, children: None, open: false, loading: false, depth });
                }
                if let Some(n) = nodes.get_mut(node) {
                    n.children = Some(kids);
                    n.loading = false;
                    n.open = true;
                }
            }
            Ask::Tool { .. } | Ask::Format { .. } | Ask::Symbols { .. } | Ask::Rename { .. } | Ask::Outline { .. } => {}
        }
    }

    /// `workspace/symbol` to the servers already running and the one of the
    /// active file (started if needed): the answers go to the Go to popup.
    pub(in crate::app) fn nav_workspace_symbols(&mut self, text: &str) {
        let mut keys: Vec<Key> = self.nav.slots.iter().filter(|(_, s)| matches!(s, Slot::Ready(_) | Slot::Starting(_))).map(|(k, _)| k.clone()).collect();
        if let Some(path) = self.tabs.get(self.active).and_then(|t| t.path.clone())
            && let Some(server) = Server::for_path(&path).filter(|s| s.installed())
        {
            let key = (server, server.root(&path, self.project.as_ref().map(|p| p.root.as_path())));
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        // Drop the questions for an older text.
        self.nav.queries.retain(|q| !matches!(&q.ask, Ask::Symbols { text: t } if t != text));
        for key in keys {
            let cold = !matches!(self.nav.slots.get(&key), Some(Slot::Ready(_)));
            self.nav_start(&key);
            self.nav.queries.push(Query { key, ask: Ask::Symbols { text: text.to_string() }, method: "workspace/symbol".into(), params: json!({ "query": text }), docs: vec![], rx: None, started: Instant::now(), retry_at: None, target: String::new(), cold });
        }
    }


    pub(in crate::app) fn nav_open(&mut self, path: &Path, line: u32, col: u32) {
        if let Some(i) = self.open_file(path) {
            self.active = i;
            let t = &mut self.tabs[i];
            t.ed.goto(line as usize, col as usize);
            t.ed.request_focus = true;
        }
    }

    /// Re-run the hierarchy the other way (callers ⇄ callees) from its root.
    fn nav_flip(&mut self) {
        let Some(View::Hierarchy { key, callers, nodes }) = &mut self.nav.view else { return };
        let Some(root) = nodes.first() else { return };
        let root = Node { item: root.item.clone(), sites: vec![], children: None, open: false, loading: false, depth: 0 };
        *callers = !*callers;
        let _ = key;
        *nodes = vec![root];
        self.nav_expand(0);
    }

    /// The install question and the install itself.
    pub(in crate::app) fn nav_install_window(&mut self, ctx: &egui::Context) {
        let Some((server, ask)) = self.nav.install_prompt.clone() else { return };
        let pal = palette();
        // sourcekit-lsp / clangd come with a toolchain: say where to get it, nothing to install.
        if server.bundled_with_toolchain() {
            let title = format!("{} not found", server.name());
            let out = dialog::show(ctx, "lsp-install", &title, Size::Small, &[("OK", Role::Primary)], &[true], |_| {}, |ui| {
                ui.label(format!("{} needs a language server for Go to Declaration, Find Usages and Call Hierarchy.", server.language()));
                ui.add_space(4.0);
                ui.label(RichText::new(server.install_note()).color(pal.muted));
            });
            if !matches!(out, Outcome::None) {
                self.nav.install_prompt = None;
            }
            return;
        }
        let title = format!("Install {}?", server.name());
        let out = dialog::show(ctx, "lsp-install", &title, Size::Small, &[("Cancel", Role::Normal), ("Install", Role::Primary)], &[true, true], |_| {}, |ui| {
            ui.label(format!("{} needs a language server for Go to Declaration, Find Usages and Call Hierarchy.", server.language()));
            ui.add_space(4.0);
            ui.label(RichText::new(server.install_note()).color(pal.muted));
            ui.label(RichText::new("It is installed in kernway's own tools folder, not system-wide.").small().color(pal.muted));
        });
        match out {
            Outcome::Clicked(1) => {
                self.nav.install_prompt = None;
                let (tx, rx) = channel();
                let c = ctx.clone();
                std::thread::spawn(move || {
                    let r = server.install(&|_| {}).map(|_| ());
                    let _ = tx.send(r);
                    c.request_repaint();
                });
                self.status = format!("Installing {}…", server.name());
                self.nav.installing = Some((server, rx, ask));
            }
            Outcome::None => {}
            _ => self.nav.install_prompt = None,
        }
    }

    /// Stop every server (closing the project, quitting).
    pub(in crate::app) fn nav_stop_all(&mut self) {
        for (_, s) in self.nav.slots.drain() {
            if let Slot::Ready(mut c) = s {
                c.shutdown();
            }
        }
        self.nav.queries.clear();
    }

    /// Keys of the editor when the file has a language server.
    pub(in crate::app) fn nav_keys(&mut self, ui: &mut egui::Ui) {
        if self.nav_server().is_none() || !self.tabs.get(self.active).is_some_and(|t| t.ed.focused) {
            return;
        }
        use egui::{Key, KeyboardShortcut as K, Modifiers as M};
        let mut ask = None;
        ui.input_mut(|i| {
            if i.consume_shortcut(&K::new(M::COMMAND | M::ALT, Key::B)) {
                ask = Some(Ask::Implementation);
            } else if i.consume_shortcut(&K::new(M::COMMAND, Key::B)) {
                ask = Some(Ask::Declaration);
            } else if i.consume_shortcut(&K::new(M::ALT, Key::F7)) {
                ask = Some(Ask::Usages);
            } else if i.consume_shortcut(&K::new(M::CTRL | M::ALT, Key::H)) {
                ask = Some(Ask::Hierarchy { callers: true });
            }
        });
        if let Some(a) = ask {
            self.nav_ask(a);
        }
    }

    /// Declarations of `target` from the code index (`crate::codeindex`): the
    /// ones in `path` first, then the others. Empty when nothing is indexed.
    fn index_declarations(&self, path: &Path, target: &str) -> Vec<lsp::Location> {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return vec![] };
        let Ok(mut ix) = crate::codeindex::Index::open(&root) else { return vec![] };
        let Ok(v) = ix.symbols(target, false, 20) else { return vec![] };
        let mut locs: Vec<lsp::Location> = v["symbols"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let p = root.join(s["path"].as_str()?);
                let line = s["line"].as_u64()?.saturating_sub(1) as u32;
                // The name's column on its line (the start of the line if not found).
                let col = std::fs::read_to_string(&p).ok().and_then(|t| t.lines().nth(line as usize).and_then(|l| l.find(target)).map(|c| c as u32)).unwrap_or(0);
                Some(lsp::Location { path: p, line, col, end_line: line, end_col: col + target.len() as u32 })
            })
            .collect();
        let here = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        locs.sort_by_key(|l| std::fs::canonicalize(&l.path).unwrap_or_else(|_| l.path.clone()) != here);
        locs
    }

    /// Answer a Go to Declaration (the editor's or an MCP tool's) from the
    /// code index. False when it knows nothing either.
    fn nav_by_index(&mut self, ask: &Ask, path: &Path, target: &str) -> bool {
        let is_decl = matches!(ask, Ask::Declaration | Ask::Tool { what: "declaration", .. });
        if !is_decl {
            return false;
        }
        let locs = self.index_declarations(path, target);
        if locs.is_empty() {
            return false;
        }
        match ask {
            Ask::Tool { id, .. } => {
                let mut cache = HashMap::new();
                let found: Vec<J> = locs.iter().map(|l| json!({ "path": l.path, "line": l.line + 1, "column": l.col + 1, "text": read_line(&l.path, l.line, &mut cache), "from": "code index" })).collect();
                self.nav.replies.insert(*id, Ok(json!({ "target": target, "locations": found })));
            }
            _ if locs.len() == 1 => {
                self.nav_open(&locs[0].path, locs[0].line, locs[0].col);
                self.status = format!("Declaration of {target} (from the code index)");
            }
            _ => {
                self.nav.view = Some(View::Usages { title: format!("Declarations of {target} ({}, from the code index)", locs.len()), hits: hits(&locs) });
                self.layout.show_usages();
            }
        }
        true
    }

    /// An MCP question: returns its id (the answer lands in `nav.replies`).
    pub(in crate::app) fn nav_tool(&mut self, what: &'static str) -> u64 {
        self.nav.next_id += 1;
        let id = self.nav.next_id;
        self.nav_ask(Ask::Tool { id, what });
        id
    }

    /// Title and rows of the Usages window (tests, MCP).
    pub(in crate::app) fn nav_view_state(&self) -> Option<(String, Vec<String>)> {
        match self.nav.view.as_ref()? {
            View::Usages { title, hits } => Some((title.clone(), hits.iter().map(|h| format!("{}:{} {}", h.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), h.line + 1, h.text)).collect())),
            View::Hierarchy { callers, nodes, .. } => {
                let mut rows = vec![];
                let mut stack = vec![0usize];
                while let Some(i) = stack.pop() {
                    let Some(n) = nodes.get(i) else { continue };
                    rows.push(format!("{}{}", "  ".repeat(n.depth), n.item.name));
                    if n.open
                        && let Some(c) = &n.children
                    {
                        stack.extend(c.iter().rev());
                    }
                }
                Some((if *callers { "callers".into() } else { "callees".into() }, rows))
            }
        }
    }

    /// The Usages tool window.
    pub(in crate::app) fn usages_window(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        let busy = !self.nav.queries.is_empty() || self.nav.installing.is_some() || self.nav.slots.values().any(|s| matches!(s, Slot::Starting(_)));
        let mut open: Option<(PathBuf, u32, u32)> = None;
        let mut expand: Option<usize> = None;
        let mut flip = false;
        if busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new(if self.status.is_empty() { "Working…" } else { &self.status }).color(pal.muted));
            });
        }
        let root = self.project.as_ref().map(|p| p.root.clone());
        let rel = |p: &Path| root.as_ref().and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).display().to_string();
        match &self.nav.view {
            None => {
                if !busy {
                    ui.add_space(10.0);
                    ui.label(RichText::new("Find Usages (⌥F7), Call Hierarchy (⌃⌥H) and the declarations of a name show here.").color(pal.muted));
                }
            }
            Some(View::Usages { title, hits }) => {
                ui.horizontal(|ui| {
                    ui.add(icons::image(Glyph::Usages, pal.muted, 14.0));
                    ui.label(RichText::new(title).strong());
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt("usages").auto_shrink([false, false]).show(ui, |ui| {
                    let mut last: Option<&PathBuf> = None;
                    for h in hits {
                        if last != Some(&h.path) {
                            last = Some(&h.path);
                            let n = hits.iter().filter(|x| x.path == h.path).count();
                            ui.horizontal(|ui| {
                                if let Some(l) = h.path.file_name().map(|n| n.to_string_lossy().to_string()).and_then(|n| icons::logo_for_file(&n)) {
                                    ui.add(icons::logo_image(l, 14.0));
                                }
                                ui.label(RichText::new(rel(&h.path)).strong());
                                ui.label(RichText::new(format!("{n}")).small().color(pal.muted));
                            });
                        }
                        let label = format!("{:>5}   {}", h.line + 1, h.text);
                        let r = ui.add(egui::Button::selectable(false, RichText::new(label).monospace()).wrap_mode(egui::TextWrapMode::Truncate));
                        if r.clicked() {
                            open = Some((h.path.clone(), h.line, h.col));
                        }
                    }
                });
            }
            Some(View::Hierarchy { callers, nodes, .. }) => {
                let root_name = nodes.first().map(|n| n.item.name.clone()).unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.add(icons::image(Glyph::Hierarchy, pal.muted, 14.0));
                    ui.label(RichText::new(format!("{} of {root_name}", if *callers { "Callers" } else { "Callees" })).strong());
                    let other = if *callers { "Show Callees" } else { "Show Callers" };
                    if icons::button(ui, if *callers { Glyph::Callees } else { Glyph::Callers }, other).clicked() {
                        flip = true;
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical().id_salt("hierarchy").auto_shrink([false, false]).show(ui, |ui| {
                    // Depth-first from the root, only through open nodes.
                    let mut stack = vec![0usize];
                    while let Some(i) = stack.pop() {
                        let Some(n) = nodes.get(i) else { continue };
                        ui.horizontal(|ui| {
                            ui.add_space(n.depth as f32 * 18.0);
                            // The expander: a drawn chevron (none for a leaf, "…" while loading).
                            let (r, toggle) = ui.allocate_exact_size(egui::vec2(14.0, 16.0), egui::Sense::click());
                            if n.loading {
                                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "…", egui::FontId::proportional(12.0), pal.muted);
                            } else if !n.children.as_ref().is_some_and(|c| c.is_empty()) {
                                let icon = if n.open { crate::chrome::Icon::ChevronDown } else { crate::chrome::Icon::ChevronRight };
                                crate::chrome::paint(ui.painter(), egui::Rect::from_center_size(r.center(), egui::vec2(10.0, 10.0)), icon, pal.muted);
                            }
                            if toggle.clicked() {
                                expand = Some(i);
                            }
                            let site = n.sites.first().map(|s| s.line + 1).unwrap_or(n.item.loc.line + 1);
                            let label = format!("{}  ", n.item.name);
                            let r = ui.add(egui::Button::selectable(false, RichText::new(label).monospace()));
                            ui.label(crate::bidi::code(ui, RichText::new(format!("{}  {}:{}", n.item.detail, rel(&n.item.loc.path), site)).small().color(pal.muted)));
                            if r.clicked() {
                                let at = n.sites.first().unwrap_or(&n.item.loc);
                                open = Some((at.path.clone(), at.line, at.col));
                            }
                            if r.double_clicked() {
                                expand = Some(i);
                            }
                        });
                        if n.open
                            && let Some(c) = &n.children
                        {
                            for k in c.iter().rev() {
                                stack.push(*k);
                            }
                        }
                    }
                });
            }
        }
        if let Some((p, l, c)) = open {
            self.nav_open(&p, l, c);
        }
        if let Some(i) = expand {
            self.nav_expand(i);
        }
        if flip {
            self.nav_flip();
        }
    }
}

fn ask_label(a: &Ask) -> &'static str {
    match a {
        Ask::Declaration => "Go to Declaration",
        Ask::Implementation => "Go to Implementation",
        Ask::Usages => "Find Usages",
        Ask::Hierarchy { .. } | Ask::Expand { .. } => "Call Hierarchy",
        Ask::Tool { .. } => "Code navigation",
        Ask::Symbols { .. } => "Go to Symbol",
        Ask::Rename { .. } => "Rename",
        Ask::Outline { .. } => "File Structure",
        Ask::Format { .. } => "Reformat Code",
    }
}

/// The identifier around (line, col).
fn word_at(text: &str, line: usize, col: usize) -> String {
    let l: Vec<char> = text.lines().nth(line).unwrap_or("").chars().collect();
    let is = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut a = col.min(l.len());
    while a > 0 && is(l[a - 1]) {
        a -= 1;
    }
    let mut b = col.min(l.len());
    while b < l.len() && is(l[b]) {
        b += 1;
    }
    l[a..b].iter().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn words_and_transient_errors() {
        assert_eq!(super::word_at("    price_of(&x)", 0, 6), "price_of");
        assert_eq!(super::word_at("a.b", 0, 3), "b");
        assert!(super::transient("content modified"));
        assert!(!super::transient("unknown method"));
    }
}
