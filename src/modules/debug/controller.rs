//! UI-side debugger controller. Owns configurations, breakpoints and the
//! state shown in the Debug tool window. Language-agnostic: it only uses the
//! generic DAP session and the provider registry.
//!
//! # Where it sits
//! ```text
//!  app.rs (egui)  ──calls──▶  Debugger (this file)  ──Command──▶  dap::session (thread)
//!        ▲                         │   ▲                              │ DAP over a Transport
//!        └──── Event (navigate, ───┘   └────────── Update ◀───────────┘
//!              status, output)                                  adapter (JDWP, debugpy, …)
//! ```
//! The UI thread never waits on the debugger: commands are fire-and-forget,
//! results come back as [`Update`]s that [`Debugger::poll`] folds into plain
//! fields (`frames`, `vars`, `bps`, …) the UI renders every frame.
//!
//! # Parts
//! * **configurations** – `.kernway/launch.json`, `.vscode/launch.json`,
//!   auto-detected ones (e.g. Spring Boot) and built-ins, resolved through a
//!   [`DebuggerProvider`] into an adapter + launch/attach arguments;
//! * **session** – start/stop, forwarding of step/continue commands;
//! * **breakpoints** – the source of truth for line breakpoints, including
//!   enabled state, condition, pass count and log message. The adapter only
//!   ever sees the *enabled* ones (that is how disabling works everywhere),
//!   and they are persisted per workspace in the OS config dir;
//! * **frames / vars** – paged stack and lazily expanded variable tree;
//! * **updates** – applying [`Update`]s from the session.

use crate::dap::config::{self, DebugConfig, Origin, VarContext};
use crate::dap::providers::{self, DebuggerProvider};
use crate::dap::session::{self, Command, ExceptionFilter, FrameView, SourceBp, StartOptions, Update, VarNode};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

#[derive(Clone, Debug)]
pub struct Breakpoint {
    pub id: u64,
    pub path: PathBuf,
    /// 0-based
    pub line: usize,
    pub verified: bool,
    /// Why the breakpoint is not (yet) active, from the adapter.
    pub message: Option<String>,
    /// Disabled breakpoints stay in the list but are not sent to the debugger.
    pub enabled: bool,
    /// Stop only when this expression is true (`i > 5 && name.equals("x")`).
    pub condition: String,
    /// `5`, `>= 5`, `% 5` — IntelliJ's "pass count".
    pub hit_condition: String,
    /// Non-empty = logpoint: print (with `{expr}`) and continue, don't suspend.
    pub log_message: String,
}

impl Breakpoint {
    pub fn new(id: u64, path: PathBuf, line: usize) -> Self {
        Self {
            id,
            path,
            line,
            verified: false,
            message: None,
            enabled: true,
            condition: String::new(),
            hit_condition: String::new(),
            log_message: String::new(),
        }
    }
    pub fn has_condition(&self) -> bool {
        !self.condition.trim().is_empty() || !self.hit_condition.trim().is_empty()
    }
    pub fn is_logpoint(&self) -> bool {
        !self.log_message.trim().is_empty()
    }
    fn to_source(&self) -> SourceBp {
        let opt = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
        SourceBp {
            id: self.id,
            line: self.line as u32 + 1,
            condition: opt(&self.condition),
            hit_condition: opt(&self.hit_condition),
            log_message: opt(&self.log_message),
        }
    }
    /// How the gutter should draw it.
    pub fn look(&self) -> BpLook {
        BpLook {
            line: self.line,
            verified: self.verified,
            enabled: self.enabled,
            conditional: self.has_condition(),
            log: self.is_logpoint(),
        }
    }
}

pub use crate::editor::BpLook;

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum State {
    Detached,
    Connecting,
    Running,
    Paused,
}

#[derive(Default)]
pub struct VarTree {
    pub roots: Vec<(u64, VarNode)>,
    /// None = request in flight
    pub children: HashMap<u64, Option<Vec<(u64, VarNode)>>>,
    /// (parent node, page start) -> synthetic group node
    pub groups: HashMap<(u64, i64), u64>,
    pub next: u64,
}

impl VarTree {
    pub fn ids(&mut self, v: Vec<VarNode>) -> Vec<(u64, VarNode)> {
        v.into_iter()
            .map(|n| {
                self.next += 1;
                (self.next, n)
            })
            .collect()
    }
    pub fn group_id(&mut self, parent: u64, start: i64) -> u64 {
        if let Some(&g) = self.groups.get(&(parent, start)) {
            return g;
        }
        self.next += 1;
        self.groups.insert((parent, start), self.next);
        self.next
    }
    fn reset(&mut self) {
        let next = self.next;
        *self = VarTree { next, ..Default::default() };
    }
}

pub struct FilterState {
    pub filter: ExceptionFilter,
    pub enabled: bool,
    pub condition: String,
}

/// Things the app must react to (navigation, logs, …).
pub enum Event {
    Output { stream: crate::console::Stream, text: String },
    Navigate { path: PathBuf, line: usize },
    Status(String),
    Focus,
}

pub struct Debugger {
    /// Why the last session ended (or did not start), shown in the Debug window
    /// until the next one starts.
    pub last_end: Option<String>,
    /// Run to Cursor in progress: the file and line, and whether a temporary
    /// breakpoint was added there (removed again at the next stop).
    run_to: Option<(PathBuf, usize, bool)>,
    pub configs: Vec<DebugConfig>,
    pub selected: usize,
    pub config_errors: Vec<String>,
    handle: Option<session::DebugHandle>,
    tx: Sender<Update>,
    rx: Receiver<Update>,
    pub state: State,
    pub session_name: String,
    pub thread: String,
    pub reason: String,
    pub frames: Vec<FrameView>,
    pub total_frames: Option<usize>,
    loading_more: bool,
    pub frame: usize,
    pub vars: VarTree,
    pub exec: Option<(PathBuf, usize)>,
    pub bps: Vec<Breakpoint>,
    next_bp: u64,
    pub filters: Vec<FilterState>,
    /// Number of stops so far (lets automation wait for the *next* stop).
    pub stops: u64,
    /// Smart-log events (SQL, HTTP…) of the current session, newest last.
    pub events: std::collections::VecDeque<J>,
    /// Events ever received (not reduced by trimming) — for "new events" waits.
    pub events_total: u64,
    event_log: Option<crate::workspace::JsonlLog>,
    /// The open project's `.kernway/` folder.
    project: Option<crate::workspace::ProjectDir>,
    /// Answers to `evaluate` / raw DAP requests, by request id (automation).
    results: HashMap<u64, J>,
    next_request: u64,
    /// Remembered filter choices per filter id, across sessions.
    filter_memory: HashMap<String, (bool, String)>,
    /// Other running sessions (microservices debugged together). The focused
    /// session lives in the fields above, so the whole UI works on it
    /// unchanged; switching focus swaps the per-session fields.
    parked: Vec<Parked>,
    /// Child sessions the adapters asked for (`startDebugging`), started
    /// after the poll: (parent session, request, configuration, endpoint).
    children: Vec<(String, String, J, (String, u16))>,
    /// Sessions whose children continue past their entry stop on their own
    /// (`kernway.continueEntry`, see the Node provider).
    continue_entry: std::collections::HashSet<String>,
    /// Repaint callback of the last start, reused for child sessions.
    notify: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

/// Per-session state of a session that is not focused (see [`Debugger::focus`]).
#[derive(Default)]
struct Parked {
    handle: Option<session::DebugHandle>,
    channel: Option<(Sender<Update>, Receiver<Update>)>,
    state: Option<State>,
    session_name: String,
    thread: String,
    reason: String,
    frames: Vec<FrameView>,
    total_frames: Option<usize>,
    loading_more: bool,
    frame: usize,
    vars: VarTree,
    exec: Option<(PathBuf, usize)>,
    filters: Vec<FilterState>,
    event_log: Option<crate::workspace::JsonlLog>,
}

/// A running debug session as listed in the UI / automation.
#[derive(Clone, Debug)]
pub struct SessionInfo {
    pub name: String,
    pub state: State,
    pub focused: bool,
    pub thread: String,
}

impl Default for Debugger {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            continue_entry: Default::default(),
            last_end: None,
            run_to: None,
            // None until the project has some (IntelliJ): a generic "Remote JVM
            // Debug" on localhost:5005 made Debug attach to nothing and fail in
            // every new project. It is a template in Add New Configuration.
            configs: vec![],
            selected: 0,
            config_errors: vec![],
            handle: None,
            tx,
            rx,
            state: State::Detached,
            session_name: String::new(),
            thread: String::new(),
            reason: String::new(),
            frames: vec![],
            total_frames: None,
            loading_more: false,
            frame: 0,
            vars: VarTree::default(),
            exec: None,
            bps: vec![],
            next_bp: 1,
            filters: vec![],
            stops: 0,
            events: Default::default(),
            events_total: 0,
            event_log: None,
            project: None,
            results: HashMap::new(),
            next_request: 1,
            filter_memory: HashMap::new(),
            parked: vec![],
            children: vec![],
            notify: None,
        }
    }
}


impl Debugger {
    /// Any session running (focused or not).
    pub fn is_active(&self) -> bool {
        self.handle.is_some() || self.parked.iter().any(|p| p.handle.is_some())
    }

    /// The focused session is running.
    pub fn focused_active(&self) -> bool {
        self.handle.is_some()
    }

    // ---------------------------------------------------------------- several sessions

    /// Exchange the focused session's state with a parked one.
    fn swap_parked(&mut self, i: usize) {
        let p = &mut self.parked[i];
        std::mem::swap(&mut self.handle, &mut p.handle);
        let (tx, rx) = p.channel.take().unwrap_or_else(mpsc::channel);
        p.channel = Some((std::mem::replace(&mut self.tx, tx), std::mem::replace(&mut self.rx, rx)));
        let st = p.state.take().unwrap_or(State::Detached);
        p.state = Some(std::mem::replace(&mut self.state, st));
        std::mem::swap(&mut self.session_name, &mut p.session_name);
        std::mem::swap(&mut self.thread, &mut p.thread);
        std::mem::swap(&mut self.reason, &mut p.reason);
        std::mem::swap(&mut self.frames, &mut p.frames);
        std::mem::swap(&mut self.total_frames, &mut p.total_frames);
        std::mem::swap(&mut self.loading_more, &mut p.loading_more);
        std::mem::swap(&mut self.frame, &mut p.frame);
        std::mem::swap(&mut self.vars, &mut p.vars);
        std::mem::swap(&mut self.exec, &mut p.exec);
        std::mem::swap(&mut self.filters, &mut p.filters);
        std::mem::swap(&mut self.event_log, &mut p.event_log);
    }

    /// All running sessions, focused one first.
    pub fn sessions(&self) -> Vec<SessionInfo> {
        let mut v = vec![];
        if self.handle.is_some() {
            v.push(SessionInfo { name: self.session_name.clone(), state: self.state, focused: true, thread: self.thread.clone() });
        }
        for p in self.parked.iter().filter(|p| p.handle.is_some()) {
            v.push(SessionInfo { name: p.session_name.clone(), state: p.state.unwrap_or(State::Detached), focused: false, thread: p.thread.clone() });
        }
        v
    }

    /// Focus the session called `name` (stack, variables, stepping, F-keys act on it).
    pub fn focus(&mut self, name: &str) -> bool {
        if self.handle.is_some() && self.session_name == name {
            return true;
        }
        let Some(i) = self.parked.iter().position(|p| p.handle.is_some() && p.session_name == name) else { return false };
        self.swap_parked(i);
        if self.handle.is_none() {
            // The previously focused slot was empty: drop it.
            self.parked.remove(i);
        }
        true
    }

    /// Stop every session (on exit).
    pub fn stop_all(&mut self) {
        self.stop();
        for p in &mut self.parked {
            if let Some(h) = p.handle.take() {
                h.send(Command::Disconnect);
            }
        }
        self.parked.clear();
    }

    /// Stop one session by name.
    pub fn stop_session(&mut self, name: &str) -> bool {
        if self.handle.is_some() && self.session_name == name {
            self.stop_focused();
            return true;
        }
        if let Some(p) = self.parked.iter_mut().find(|p| p.handle.is_some() && p.session_name == name) {
            if let Some(h) = p.handle.take() {
                h.send(Command::Disconnect);
            }
            return true;
        }
        false
    }

    /// Send to every session (breakpoints, probes, exception filters are global).
    fn broadcast(&self, c: Command) {
        for p in &self.parked {
            if let Some(h) = &p.handle {
                h.send(c.clone());
            }
        }
        self.cmd(c);
    }

    /// Reload `.kernway/launch.json` + `.vscode/launch.json`, keeping in-memory built-ins.
    pub fn load_workspace(&mut self, ws: &Path) {
        self.project = Some(crate::workspace::ProjectDir::new(ws));
        let (loaded, mut errors) = config::load(ws);
        let mut errors_extra: Vec<String> = vec![];
        let selected_name = self.configs.get(self.selected).map(|c| c.name().to_string());
        // Order like IntelliJ's list: project configs, auto-detected, generic built-ins.
        let mut configs: Vec<DebugConfig> = loaded;
        let cx = VarContext { workspace: Some(ws.to_path_buf()), file: None };
        // Auto-detected configurations are saved to .kernway/launch.json, so the
        // next time the project opens they are already there (and editable).
        let mut detected_new = false;
        for p in providers::registry() {
            for d in p.detect(&cx) {
                let name = d["name"].as_str().unwrap_or("").to_string();
                if !configs.iter().any(|c| c.name() == name) {
                    configs.push(DebugConfig::new(d, Origin::Kernway(ws.join(".kernway/launch.json"))));
                    detected_new = true;
                }
            }
        }
        if detected_new && let Err(e) = save_kernway(ws, &configs) {
            errors_extra.push(format!("cannot save .kernway/launch.json: {e}"));
        }
        // Configurations made this session without a file (`--attach`, an
        // agent's ad-hoc launch) stay until they are saved.
        for c in self.configs.iter().filter(|c| c.origin == Origin::Builtin) {
            if !configs.iter().any(|x| x.name() == c.name()) {
                configs.push(c.clone());
            }
        }
        self.configs = configs;
        errors.extend(errors_extra);
        self.config_errors = errors;
        // Keep the user's choice, unless it was just the generic default.
        self.selected = selected_name
            .filter(|n| n != "Remote JVM Debug")
            .and_then(|n| self.configs.iter().position(|c| c.name() == n))
            .unwrap_or(0);
    }

    pub fn save_workspace(&mut self, ws: &Path) -> std::io::Result<()> {
        for c in &mut self.configs {
            if c.origin == Origin::Builtin {
                c.origin = Origin::Kernway(ws.join(".kernway/launch.json"));
            }
        }
        save_kernway(ws, &self.configs)
    }

    pub fn selected_config(&self) -> Option<&DebugConfig> {
        self.configs.get(self.selected)
    }

    /// Select a configuration by name (CLI `--debug NAME`).
    pub fn select_by_name(&mut self, name: &str) -> Option<usize> {
        let i = self.configs.iter().position(|c| c.name() == name || c.name().contains(name))?;
        self.selected = i;
        Some(i)
    }

    /// Find (or create) a Java attach configuration for host:port and select it.
    pub fn select_java_attach(&mut self, host: &str, port: u16) -> usize {
        let i = self.configs.iter().position(|c| {
            c.kind() == "java" && c.request() == "attach" && c.raw["port"].as_u64() == Some(port as u64)
        });
        let i = match i {
            Some(i) => i,
            None => {
                self.configs.push(DebugConfig::new(
                    json!({ "name": format!("Remote JVM Debug :{port}"), "type": "java", "request": "attach", "hostName": host, "port": port }),
                    Origin::Builtin,
                ));
                self.configs.len() - 1
            }
        };
        self.selected = i;
        i
    }

    /// Select the configuration named like `raw["name"]`, replacing its
    /// settings (or add it as a built-in one); returns its index.
    pub fn select_or_add(&mut self, raw: J) -> usize {
        let name = raw["name"].as_str().unwrap_or("").to_string();
        let i = match self.configs.iter().position(|c| c.name() == name && c.origin == Origin::Builtin) {
            Some(i) => {
                self.configs[i] = DebugConfig::new(raw, Origin::Builtin);
                i
            }
            None => {
                self.configs.push(DebugConfig::new(raw, Origin::Builtin));
                self.configs.len() - 1
            }
        };
        self.selected = i;
        i
    }

    // ---------------------------------------------------------------- session

    pub fn start(
        &mut self,
        idx: usize,
        workspace: Option<PathBuf>,
        current_file: Option<PathBuf>,
        notify: impl Fn() + Send + Sync + Clone + 'static,
    ) -> Result<(), String> {
        let cfg = self.configs.get(idx).cloned().ok_or("no debug configuration selected")?;
        // Compound: start each part as its own session.
        if let Some(parts) = cfg.raw["configurations"].as_array().filter(|_| cfg.kind() == "compound") {
            let mut errs = vec![];
            for part in parts.iter().filter_map(|p| p.as_str()) {
                match self.configs.iter().position(|c| c.name() == part) {
                    Some(i) => {
                        if let Err(e) = self.start(i, workspace.clone(), current_file.clone(), notify.clone()) {
                            errs.push(format!("{part}: {e}"));
                        }
                    }
                    None => errs.push(format!("{part}: no such configuration")),
                }
            }
            return if errs.is_empty() { Ok(()) } else { Err(errs.join("; ")) };
        }
        let provider: &dyn DebuggerProvider = providers::provider_for(&cfg).ok_or_else(|| {
            format!("No debugger for type \"{}\". Add \"kernway.adapter\" to the configuration to use any DAP adapter.", cfg.kind())
        })?;
        let cx = VarContext { workspace, file: current_file };
        let raw = provider.complete_args(config::substitute(&cfg.raw, &cx), &cx);
        let resolved = DebugConfig::new(raw, cfg.origin.clone());
        let resolved_for_prep = resolved.clone();
        let cx_workspace = cx.workspace.clone();
        let spec = provider.adapter(&resolved).map_err(|e| format!("{e:#}"))?;
        // Before launch: the provider's own steps, then the configuration's build.
        let mut prepare = provider.prepare(&resolved_for_prep);
        if let Some(cmd) = resolved_for_prep.raw["buildCommand"].as_str().filter(|c| !c.trim().is_empty()) {
            // Build commands are written relative to the project folder (like
            // IntelliJ's "Before launch"), not to the program's working directory.
            let cwd = cx_workspace.clone().or_else(|| resolved_for_prep.raw["cwd"].as_str().map(PathBuf::from)).unwrap_or_else(|| ".".into());
            prepare.push(session::shell_prep(cmd.to_string(), cwd));
        }
        // Re-running a configuration restarts its session (and its child
        // sessions); other sessions keep running (several services debugged at
        // once) and the new one gets focus.
        let name = cfg.name().to_string();
        let prefix = format!("{name} › ");
        let kids: Vec<String> = self.sessions().into_iter().map(|s| s.name).filter(|n| n.starts_with(&prefix)).collect();
        for k in kids {
            self.stop_session(&k);
        }
        self.stop_session(&name);
        self.selected = idx;
        let notify: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(notify);
        self.notify = Some(notify.clone());
        self.begin(name, resolved, spec, prepare, notify);
        Ok(())
    }

    /// A child session asked for by an adapter (`startDebugging`): connect to
    /// the same adapter and run `request` with its configuration.
    fn start_child(&mut self, parent: &str, request: &str, configuration: J, endpoint: (String, u16)) {
        let Some(notify) = self.notify.clone() else { return };
        let mut raw = configuration;
        if !raw.is_object() {
            return;
        }
        raw["request"] = json!(request);
        if self.continue_entry.contains(parent) {
            raw["kernway.continueEntry"] = json!(true);
        }
        let label = raw["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("child").to_string();
        // Unique among running sessions ("app › Remote Process [1]"…).
        let base = format!("{parent} › {label}");
        let taken: Vec<String> = self.sessions().into_iter().map(|s| s.name).collect();
        let name = (1..).map(|i| if i == 1 { base.clone() } else { format!("{base} ({i})") }).find(|n| !taken.contains(n)).unwrap_or(base);
        raw["name"] = json!(name);
        let resolved = DebugConfig::new(raw, Origin::Builtin);
        let spec = crate::dap::transport::AdapterSpec::Tcp { host: endpoint.0, port: endpoint.1 };
        self.begin(name, resolved, spec, vec![], notify);
    }

    /// Start a session (focused; the focused one is parked).
    fn begin(&mut self, name: String, resolved: DebugConfig, spec: crate::dap::transport::AdapterSpec, prepare: Vec<session::Prep>, notify: std::sync::Arc<dyn Fn() + Send + Sync>) {
        if self.handle.is_some() {
            self.parked.push(Parked::default());
            let i = self.parked.len() - 1;
            self.swap_parked(i);
        }
        if resolved.raw["kernway.continueEntry"] == true {
            self.continue_entry.insert(name.clone());
        }
        self.session_name = name;
        let mut by_file: HashMap<PathBuf, Vec<SourceBp>> = HashMap::new();
        for b in &mut self.bps {
            b.verified = false;
            if b.enabled {
                by_file.entry(b.path.clone()).or_default().push(b.to_source());
            }
        }
        let remembered: Vec<(String, Option<String>)> = self
            .filter_memory
            .iter()
            .filter(|(_, (on, _))| *on)
            .map(|(id, (_, c))| (id.clone(), Some(c.clone()).filter(|c| !c.trim().is_empty())))
            .collect();
        let opts = StartOptions {
            config: resolved,
            spec,
            breakpoints: by_file.into_iter().collect(),
            exception_filters: if self.filter_memory.is_empty() { None } else { Some(remembered) },
            probes: crate::probes::flatten(&self.probe_packs()),
            prepare,
        };
        // A fresh channel per session: late updates of the previous session
        // (its final "disconnected") must not be applied to this one.
        let (tx, rx) = mpsc::channel();
        self.tx = tx;
        self.rx = rx;
        self.frames.clear();
        self.total_frames = None;
        self.vars.reset();
        self.exec = None;
        self.events.clear();
        self.event_log = self
            .project
            .as_ref()
            .and_then(|p| p.logs_dir().ok())
            .and_then(|d| crate::workspace::JsonlLog::create(&d, &self.session_name).ok());
        self.handle = Some(session::start(opts, self.tx.clone(), move || notify()));
        self.state = State::Connecting;
    }

    /// Stop the focused session, with its parent and child sessions (one
    /// program: `npm test › npm › test.ts` are the processes of one run).
    pub fn stop(&mut self) {
        let name = self.session_name.clone();
        let root = name.split(" › ").next().unwrap_or(&name).to_string();
        let prefix = format!("{root} › ");
        let family: Vec<String> = self.sessions().into_iter().map(|s| s.name).filter(|n| *n != name && (*n == root || n.starts_with(&prefix))).collect();
        for n in family {
            self.stop_session(&n);
        }
        self.stop_focused();
    }

    fn stop_focused(&mut self) {
        if let Some(h) = self.handle.take() {
            h.send(Command::Disconnect);
        }
    }

    pub fn cmd(&self, c: Command) {
        if let Some(h) = &self.handle {
            h.send(c);
        }
    }

    // ---------------------------------------------------------------- breakpoints

    /// Run to Cursor (every language): continue to `line` of `path`. Without a
    /// breakpoint there, a temporary one is set (not in the Breakpoints list)
    /// and removed at the next stop, wherever that is.
    pub fn run_to_cursor(&mut self, path: &Path, line: usize) {
        let added = self.breakpoint_at(path, line).is_none_or(|b| !b.enabled);
        self.run_to = Some((path.to_path_buf(), line, added));
        if added {
            self.sync_file(path);
        }
        self.cmd(Command::Continue);
    }

    fn sync_file(&mut self, path: &Path) {
        let mut bps: Vec<SourceBp> = self.bps.iter().filter(|b| b.path == path && b.enabled).map(Breakpoint::to_source).collect();
        if let Some((p, l, true)) = &self.run_to
            && p == path
        {
            bps.push(Breakpoint::new(0, p.clone(), *l).to_source());
        }
        self.broadcast(Command::SetBreakpoints { path: path.to_path_buf(), bps });
        self.save_breakpoints();
    }

    pub fn breakpoint_at(&self, path: &Path, line: usize) -> Option<&Breakpoint> {
        self.bps.iter().find(|b| b.path == path && b.line == line)
    }

    pub fn toggle_breakpoint(&mut self, path: &Path, line: usize) {
        if let Some(i) = self.bps.iter().position(|b| b.path == path && b.line == line) {
            self.bps.remove(i);
        } else {
            self.add_breakpoint(path, line);
        }
        self.sync_file(path);
    }

    /// Returns the id (existing one if the line already has a breakpoint).
    pub fn add_breakpoint(&mut self, path: &Path, line: usize) -> u64 {
        if let Some(b) = self.breakpoint_at(path, line) {
            return b.id;
        }
        let id = self.next_bp;
        self.next_bp += 1;
        self.bps.push(Breakpoint::new(id, path.to_path_buf(), line));
        self.sync_file(path);
        id
    }

    /// IntelliJ: Alt+click / middle-click on a breakpoint, or the checkbox in the list.
    pub fn toggle_enabled(&mut self, id: u64) {
        if let Some(b) = self.bps.iter_mut().find(|b| b.id == id) {
            b.enabled = !b.enabled;
            let p = b.path.clone();
            self.sync_file(&p);
        }
    }

    /// Apply edited properties (enabled / condition / hit count / log message).
    pub fn update_breakpoint(&mut self, edited: &Breakpoint) {
        if let Some(b) = self.bps.iter_mut().find(|b| b.id == edited.id) {
            let changed = b.enabled != edited.enabled
                || b.condition.trim() != edited.condition.trim()
                || b.hit_condition.trim() != edited.hit_condition.trim()
                || b.log_message.trim() != edited.log_message.trim();
            if !changed {
                return;
            }
            b.enabled = edited.enabled;
            b.condition = edited.condition.trim().to_string();
            b.hit_condition = edited.hit_condition.trim().to_string();
            b.log_message = edited.log_message.trim().to_string();
            b.message = None;
            let p = b.path.clone();
            self.sync_file(&p);
        }
    }

    pub fn set_all_enabled(&mut self, on: bool) {
        let mut files: Vec<PathBuf> = vec![];
        for b in &mut self.bps {
            if b.enabled != on {
                b.enabled = on;
                if !files.contains(&b.path) {
                    files.push(b.path.clone());
                }
            }
        }
        for f in files {
            self.sync_file(&f);
        }
    }

    pub fn remove_breakpoint(&mut self, id: u64) {
        if let Some(i) = self.bps.iter().position(|b| b.id == id) {
            let b = self.bps.remove(i);
            self.sync_file(&b.path);
        }
    }

    pub fn clear_breakpoints(&mut self) {
        let mut files: Vec<PathBuf> = self.bps.drain(..).map(|b| b.path).collect();
        files.dedup();
        for f in files {
            self.sync_file(&f);
        }
    }

    // ---- smart-log probes

    /// Probe packs of the open project (`.kernway/project.json`), else the built-ins.
    pub fn probe_packs(&self) -> J {
        crate::probes::packs_for(self.project.as_ref())
    }

    /// Replace the probe packs: saved to `.kernway/project.json` and applied
    /// to the running session right away.
    pub fn set_probe_packs(&mut self, packs: J) -> Result<(), String> {
        if !packs.is_array() {
            return Err("probes must be an array of packs".into());
        }
        if let Some(p) = &self.project {
            p.set_key(crate::workspace::PROJECT, "probes", packs.clone()).map_err(|e| e.to_string())?;
        }
        self.broadcast(Command::SetProbes(crate::probes::flatten(&packs)));
        Ok(())
    }

    /// Where events of the current session are being written.
    pub fn event_log_path(&self) -> Option<PathBuf> {
        self.event_log.as_ref().map(|l| l.path.clone())
    }

    // ---- persistence: `.kernway/workspace.json` → "breakpoints" (personal, git-ignored)

    /// Breakpoints kept by kernway < 0.2 in the OS config dir (migrated once).
    fn legacy_store(ws: &Path) -> Option<PathBuf> {
        let key = ws.canonicalize().unwrap_or_else(|_| ws.to_path_buf()).display().to_string();
        let h = key.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
        let name = ws.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Some(crate::settings::config_dir()?.join("breakpoints").join(format!("{name}-{h:016x}.json")))
    }

    /// Restore saved breakpoints of `ws` (keeps any already set, e.g. from `--bp`).
    pub fn load_breakpoints(&mut self, ws: &Path) {
        let pd = crate::workspace::ProjectDir::new(ws);
        let saved = pd.get_key(crate::workspace::WORKSPACE, "breakpoints").or_else(|| {
            let legacy = Self::legacy_store(ws)?;
            let v: J = serde_json::from_str(&std::fs::read_to_string(&legacy).ok()?).ok()?;
            let _ = std::fs::remove_file(legacy);
            v.get("breakpoints").cloned()
        });
        self.project = Some(pd);
        let mut touched = vec![];
        for b in saved.and_then(|v| v.as_array().cloned()).unwrap_or_default() {
            let (Some(p), Some(line)) = (b["path"].as_str(), b["line"].as_u64()) else { continue };
            let path = ws.join(p);
            let line = line.max(1) as usize - 1;
            if !path.is_file() || self.breakpoint_at(&path, line).is_some() {
                continue;
            }
            let id = self.next_bp;
            self.next_bp += 1;
            let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
            self.bps.push(Breakpoint {
                enabled: b["enabled"].as_bool().unwrap_or(true),
                condition: s("condition"),
                hit_condition: s("hitCondition"),
                log_message: s("logMessage"),
                ..Breakpoint::new(id, path.clone(), line)
            });
            if !touched.contains(&path) {
                touched.push(path);
            }
        }
        for p in touched {
            let bps: Vec<SourceBp> = self.bps.iter().filter(|b| b.path == p && b.enabled).map(Breakpoint::to_source).collect();
            self.broadcast(Command::SetBreakpoints { path: p, bps });
        }
        if !self.bps.is_empty() {
            self.save_breakpoints(); // completes a migration from the legacy store
        }
    }

    fn save_breakpoints(&self) {
        let Some(pd) = &self.project else { return };
        let list: Vec<J> = self
            .bps
            .iter()
            .filter_map(|b| {
                let rel = pd.rel(&b.path)?; // only this project's files
                Some(json!({
                    "path": rel, "line": b.line + 1, "enabled": b.enabled,
                    "condition": b.condition, "hitCondition": b.hit_condition, "logMessage": b.log_message,
                }))
            })
            .collect();
        if list.is_empty() && !pd.file(crate::workspace::WORKSPACE).exists() {
            return; // don't create .kernway/ just to store "no breakpoints"
        }
        let _ = pd.set_key(crate::workspace::WORKSPACE, "breakpoints", J::Array(list));
    }

    pub fn filters_changed(&mut self) {
        for f in &self.filters {
            self.filter_memory.insert(f.filter.id.clone(), (f.enabled, f.condition.clone()));
        }
        let chosen = self
            .filters
            .iter()
            .filter(|f| f.enabled)
            .map(|f| (f.filter.id.clone(), Some(f.condition.clone()).filter(|c| f.filter.supports_condition && !c.trim().is_empty())))
            .collect();
        self.broadcast(Command::SetExceptionFilters(chosen));
    }

    // ---------------------------------------------------------------- frames / vars

    pub fn select_frame(&mut self, i: usize) -> Option<Event> {
        let f = self.frames.get(i)?.clone();
        self.frame = i;
        self.vars.reset();
        self.cmd(Command::SelectFrame(i));
        self.navigate(&f)
    }

    fn navigate(&mut self, f: &FrameView) -> Option<Event> {
        let path = f.path.clone()?;
        let line = (f.line.max(1) - 1) as usize;
        self.exec = Some((path.clone(), line));
        Some(Event::Navigate { path, line })
    }

    pub fn load_more_frames(&mut self) {
        if !self.loading_more && self.total_frames.is_some_and(|t| t > self.frames.len()) {
            self.loading_more = true;
            self.cmd(Command::LoadMoreFrames);
        }
    }

    pub fn expand(&mut self, node: u64, var_ref: i64, start: Option<i64>, count: Option<i64>) {
        self.vars.children.insert(node, None);
        self.cmd(Command::Expand { node, var_ref, start, count });
    }

    // ---------------------------------------------------------------- updates

    // ---------------------------------------------------------------- automation

    /// Evaluate `expr` in loaded frame `frame` (default: the top one). The
    /// answer arrives asynchronously: poll [`Debugger::take_result`] with the id.
    pub fn evaluate(&mut self, expr: &str, frame: Option<usize>, context: &str) -> Option<u64> {
        self.handle.as_ref()?;
        let id = self.next_request;
        self.next_request += 1;
        self.cmd(Command::Evaluate { id, expr: expr.into(), frame, context: context.into() });
        Some(id)
    }

    /// Send any DAP request (disassemble, readMemory, modules, setVariable…).
    pub fn raw_request(&mut self, command: &str, args: J) -> Option<u64> {
        self.handle.as_ref()?;
        let id = self.next_request;
        self.next_request += 1;
        self.cmd(Command::Raw { id, command: command.into(), args });
        Some(id)
    }

    pub fn take_result(&mut self, id: u64) -> Option<J> {
        self.results.remove(&id)
    }

    /// Process updates of every session. A parked session that stops (hits a
    /// breakpoint) takes the focus, like IntelliJ switching debugger tabs.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut ev = self.poll_one();
        let mut i = 0;
        while i < self.parked.len() {
            if self.parked[i].handle.is_none() && self.parked[i].channel.is_none() {
                self.parked.remove(i);
                continue;
            }
            let stops = self.stops;
            self.swap_parked(i);
            let name = self.session_name.clone();
            let sub = self.poll_one();
            let ended = self.handle.is_none();
            self.swap_parked(i);
            let paused_now = self.stops > stops;
            if ended {
                self.parked.remove(i);
            } else {
                i += 1;
            }
            if paused_now && !ended {
                self.focus(&name);
                ev.retain(|e| !matches!(e, Event::Navigate { .. } | Event::Focus));
                ev.extend(sub);
                return ev; // indices changed; the rest is polled next frame
            }
            ev.extend(sub.into_iter().filter(|e| !matches!(e, Event::Navigate { .. } | Event::Focus)));
        }
        // The focused session ended while others still run: focus one of them.
        if self.handle.is_none()
            && let Some(name) = self.parked.iter().find(|p| p.handle.is_some()).map(|p| p.session_name.clone())
        {
            self.focus(&name);
        }
        for (parent, request, configuration, endpoint) in std::mem::take(&mut self.children) {
            self.start_child(&parent, &request, configuration, endpoint);
        }
        ev
    }

    fn poll_one(&mut self) -> Vec<Event> {
        let mut ev = vec![];
        while let Ok(u) = self.rx.try_recv() {
            match u {
                Update::Evaluated { id, result } => {
                    let v = match result {
                        Ok(n) => json!({ "value": n.value, "type": n.type_name, "variablesReference": n.var_ref, "indexed": n.indexed }),
                        Err(e) => json!({ "error": e }),
                    };
                    self.results.insert(id, v);
                }
                Update::RawResponse { id, ok, body } => {
                    self.results.insert(id, json!({ "success": ok, "body": body }));
                }
                Update::StartChild { request, configuration, endpoint } => {
                    self.children.push((self.session_name.clone(), request, configuration, endpoint));
                }
                Update::Probe(mut e) => {
                    e["session"] = json!(self.session_name);
                    if let Some(log) = &mut self.event_log {
                        log.append(&e);
                    }
                    self.events.push_back(e);
                    self.events_total += 1;
                    while self.events.len() > 20_000 {
                        self.events.pop_front();
                    }
                }
                Update::Output { category, text } => {
                    use crate::console::Stream;
                    let stream = match category.as_str() {
                        "stdout" => Stream::Out,
                        "stderr" => Stream::Err,
                        _ => Stream::Info,
                    };
                    ev.push(Event::Output { stream, text });
                }
                Update::Capabilities { exception_filters } => {
                    self.filters = exception_filters
                        .into_iter()
                        .map(|f| {
                            let (enabled, condition) = self.filter_memory.get(&f.id).cloned().unwrap_or((f.default, String::new()));
                            FilterState { filter: f, enabled, condition }
                        })
                        .collect();
                }
                Update::Running => {
                    self.last_end = None;
                    self.state = State::Running;
                    ev.push(Event::Status(format!("Debugging: {}", self.session_name)));
                }
                Update::Disconnected(why) => {
                    self.last_end = Some(why.clone());
                    self.run_to = None;
                    self.handle = None;
                    self.state = State::Detached;
                    self.frames.clear();
                    self.total_frames = None;
                    self.loading_more = false;
                    self.vars.reset();
                    self.exec = None;
                    if !self.parked.iter().any(|p| p.handle.is_some()) {
                        for b in &mut self.bps {
                            b.verified = false;
                        }
                    }
                    ev.push(Event::Output { stream: crate::console::Stream::Info, text: format!("[debug] {why}") });
                    ev.push(Event::Status(format!("Debugger: {why}")));
                }
                Update::BreakpointVerified { id, verified, line, message } => {
                    if let Some(b) = self.bps.iter_mut().find(|b| b.id == id) {
                        b.verified = verified;
                        if !verified && message.is_some() && b.message != message {
                            ev.push(Event::Status(format!("Breakpoint line {}: {}", b.line + 1, message.clone().unwrap_or_default())));
                        }
                        b.message = if verified { None } else { message };
                        if let Some(l) = line.filter(|l| *l > 0) {
                            b.line = l as usize - 1; // adapter may move it to the nearest code line
                        }
                    }
                }
                Update::Paused { thread, reason, frames, total, .. } => {
                    // Run to Cursor is over: its temporary breakpoint goes.
                    if let Some((p, _, added)) = self.run_to.take()
                        && added
                    {
                        self.sync_file(&p);
                    }
                    self.stops += 1;
                    self.state = State::Paused;
                    self.thread = thread;
                    self.reason = reason;
                    self.frames = frames;
                    self.total_frames = total;
                    self.loading_more = false;
                    self.frame = 0;
                    self.vars.reset();
                    // Jump to the first frame that has source (skip library frames).
                    let top = self.frames.iter().position(|f| f.path.is_some()).unwrap_or(0);
                    if top != 0 {
                        self.frame = top;
                        self.cmd(Command::SelectFrame(top));
                    }
                    if let Some(f) = self.frames.get(top).cloned() {
                        match self.navigate(&f) {
                            Some(e) => ev.push(e),
                            None => ev.push(Event::Status(format!("No local source for {}", f.name))),
                        }
                    }
                    ev.push(Event::Focus);
                }
                Update::MoreFrames { frames, total } => {
                    self.frames.extend(frames);
                    self.total_frames = total;
                    self.loading_more = false;
                }
                Update::ThreadName { name, .. } => self.thread = name,
                Update::Variables { frame, vars } => {
                    if frame == self.frame {
                        self.vars.reset();
                        let roots = self.vars.ids(vars);
                        self.vars.roots = roots;
                    }
                }
                Update::Children { node, children } => {
                    let kids = self.vars.ids(children);
                    self.vars.children.insert(node, Some(kids));
                }
                Update::Resumed => {
                    self.state = State::Running;
                    self.exec = None;
                    self.frames.clear();
                    self.total_frames = None;
                    self.loading_more = false;
                    self.vars.reset();
                }
            }
        }
        // Each line of a session's output says which session (service) it
        // came from, as Docker Compose writes it ("order-service | …"): the
        // Run window shows a service column, filters by service, and the run's
        // file keeps it — several services debugged at once stay apart.
        let svc = service_tag(&self.session_name);
        for e in &mut ev {
            if let Event::Output { text, .. } = e {
                *text = text.split_inclusive('\n').map(|l| format!("{svc} | {l}")).collect();
            }
        }
        ev
    }
}

/// A session's name as a service tag of the console (`Shop (Spring Boot)` →
/// `Shop-Spring-Boot`): letters, digits, `-`, `_` and `.` only.
fn service_tag(name: &str) -> String {
    let mut t = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || "_.".contains(c) {
            t.push(c);
        } else if !t.ends_with('-') {
            t.push('-');
        }
    }
    let t = t.trim_matches('-');
    if t.is_empty() { "debug".into() } else { t.chars().take(40).collect() }
}

/// IntelliJ-style frame label: (`method:line, Class`, `package`).
///
/// Names are split on `.` outside generic brackets, and the names compilers
/// invent are turned back into what you wrote:
///
/// | runtime name | shown as |
/// |---|---|
/// | Java `lambda$place$0` | `lambda in place` |
/// | C# `<Main>$` (top-level statements) | `Main` |
/// | C# `<Place>b__3_0` (lambda) | `lambda in Place` |
/// | C# `<Run>g__Helper\|2_0` (local function) | `Helper` |
/// | C# `<Load>d__5.MoveNext` (async/iterator state machine) | `Load (async)` |
/// | C# `<>c`, `<>c__DisplayClass5_0` (closure classes) | hidden, the outer class is shown |
/// | generic arguments `Start<Microsoft.AspNetCore.X>`, `` List`1 `` | `Start<…>`, `List` |
pub fn frame_label(f: &FrameView) -> (String, String) {
    let line = if f.line > 0 { format!(":{}", f.line) } else { String::new() };
    if f.name.starts_with('[') {
        // "[Native Frames]", "[External Code]"
        return ("native code".into(), String::new());
    }
    let segs = split_qualified(strip_params(&f.name));
    let Some((method, classes)) = segs.split_last() else { return (format!("{}{line}", f.name), String::new()) };
    if classes.is_empty() {
        return (format!("{}{line}", pretty_method(method, None)), f.source_name.clone());
    }
    // Walk the type path: compiler-generated classes are dropped, an async
    // state machine `<Name>d__N` names the method that `MoveNext` belongs to.
    let mut real: Vec<String> = vec![];
    let mut state_machine: Option<String> = None;
    for c in classes {
        if c.starts_with("<>c") {
            continue;
        }
        // `<Name>d__5` (or `<Name>d` as some debuggers print it): async/iterator state machine.
        if let Some(inner) = generated_inner(c)
            && c[inner.len() + 2..].starts_with('d')
        {
            state_machine = Some(pretty_method(inner, None));
            continue;
        }
        real.push(short_generic(c));
    }
    let method = match (&state_machine, method.as_str()) {
        (Some(m), "MoveNext") => format!("{m} (async)"),
        _ => pretty_method(method, state_machine.as_deref()),
    };
    let class = real.pop().unwrap_or_default();
    let label = if class.is_empty() { format!("{method}{line}") } else { format!("{method}{line}, {class}") };
    (label, real.join("."))
}

/// Drop namespaces from every qualified name in a type or value summary:
/// `{System.Collections.Generic.List<Shop.Core.OrderLine>}` → `{List<OrderLine>}`,
/// `java.util.ArrayList` → `ArrayList`. Numbers (`3.14`) are left alone.
pub fn short_type_names(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if !word.is_empty() {
            let numeric = word.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '-');
            let w = if numeric { word.as_str() } else { word.rsplit('.').next().unwrap_or(word) };
            out.push_str(w);
            word.clear();
        }
    };
    for c in s.chars() {
        if c.is_alphanumeric() || c == '_' || c == '.' || c == '`' || c == '$' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// `Ns.Type.Method(int a, string b)` → `Ns.Type.Method` (a `(` inside `<…>` is kept).
fn strip_params(name: &str) -> &str {
    let mut depth = 0i32;
    for (i, c) in name.char_indices() {
        match c {
            '<' | '[' => depth += 1,
            '>' | ']' => depth -= 1,
            '(' if depth <= 0 && i > 0 => return &name[..i],
            _ => {}
        }
    }
    name
}

/// Split on `.` that are not inside `<…>` or `[…]`.
fn split_qualified(name: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth) = (vec![], String::new(), 0i32);
    for c in name.chars() {
        match c {
            '<' | '[' => depth += 1,
            '>' | ']' => depth -= 1,
            '.' if depth <= 0 => {
                out.push(std::mem::take(&mut cur));
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    out.push(cur);
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

/// `<Inner>suffix` → `Inner` (balanced brackets: `<<Main>$>b__1_0` → `<Main>$`).
fn generated_inner(s: &str) -> Option<&str> {
    let rest = s.strip_prefix('<')?;
    let mut depth = 1;
    for (i, c) in rest.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[..i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// `List`1` → `List`, `Start<Microsoft.X>` → `Start<…>`.
fn short_generic(s: &str) -> String {
    let s = s.split('`').next().unwrap_or(s);
    match s.find('<') {
        Some(i) if i > 0 => format!("{}<…>", &s[..i]),
        _ => s.to_string(),
    }
}

/// A method name as written in source.
fn pretty_method(m: &str, _owner: Option<&str>) -> String {
    // Java lambdas: lambda$place$0
    if let Some(rest) = m.strip_prefix("lambda$") {
        return format!("lambda in {}", rest.split('$').next().unwrap_or(rest));
    }
    if m == "<Main>$" {
        return "Main".into();
    }
    if let Some(inner) = generated_inner(m) {
        let tail = &m[inner.len() + 2..];
        let outer = pretty_method(inner, None);
        // local function: <Outer>g__Name|1_0
        if let Some(local) = tail.strip_prefix("g__") {
            return local.split('|').next().unwrap_or(local).to_string();
        }
        // lambda: <Outer>b__1_0
        if tail.starts_with("b__") {
            return format!("lambda in {outer}");
        }
        return outer;
    }
    short_generic(m)
}

/// Raw JSON pretty-printed for the configuration editor.
pub fn config_json(c: &DebugConfig) -> String {
    serde_json::to_string_pretty(&c.raw).unwrap_or_default()
}

pub fn parse_config_json(text: &str) -> Result<J, String> {
    let v: J = serde_json::from_str(&config::strip_jsonc(text)).map_err(|e| e.to_string())?;
    if !v.is_object() {
        return Err("configuration must be a JSON object".into());
    }
    if v["name"].as_str().is_none_or(|s| s.trim().is_empty()) {
        return Err("\"name\" is required".into());
    }
    if v["type"].as_str().is_none() {
        return Err("\"type\" is required (java, coreclr, debugpy, go, lldb-dap, …)".into());
    }
    Ok(v)
}

/// Save the kernway-owned configurations to `.kernway/launch.json` (atomic
/// write; creates `.kernway/` with its `.gitignore` if needed).
pub fn save_kernway(workspace: &Path, configs: &[DebugConfig]) -> std::io::Result<()> {
    crate::workspace::ProjectDir::new(workspace).write(crate::workspace::LAUNCH, &config::kernway_json(configs))
}

#[cfg(test)]
mod tests {

    /// Purpose: a debug session's name becomes a service tag the console
    /// reads. Input: names with spaces and signs. Expected: clean tags.
    #[test]
    fn a_session_name_is_a_service_tag() {
        assert_eq!(service_tag("Shop (Spring Boot)"), "Shop-Spring-Boot");
        assert_eq!(service_tag("worker2"), "worker2");
        assert_eq!(service_tag("  "), "debug");
        assert_eq!(crate::logfmt::parse(&format!("{} | started", service_tag("Order API"))).service, Some("Order-API"));
    }

    use super::*;
    #[test]
    fn frame_labels() {
        let f = |name: &str| FrameView { id: 1, name: name.into(), source_name: "x.py".into(), path: None, line: 7, subtle: false };
        assert_eq!(frame_label(&f("com.acme.OrderService.place")), ("place:7, OrderService".into(), "com.acme".into()));
        assert_eq!(frame_label(&f("Program.Main()")), ("Main:7, Program".into(), "".into()));
        assert_eq!(frame_label(&f("handler")), ("handler:7".into(), "x.py".into()));
        assert_eq!(frame_label(&f("com.acme.OrderService.lambda$place$0")), ("lambda in place:7, OrderService".into(), "com.acme".into()));
        // C# compiler-generated names
        assert_eq!(frame_label(&f("Shop.Core.Pricing.Price(int customerId, IReadOnlyList<OrderLine> lines)")), ("Price:7, Pricing".into(), "Shop.Core".into()));
        assert_eq!(frame_label(&f("Program.<>c__DisplayClass0_0.<<Main>$>b__1()")), ("lambda in Main:7, Program".into(), "".into()));
        assert_eq!(
            frame_label(&f("Microsoft.AspNetCore.Http.RequestDelegateFactory.<>c__DisplayClass90_2.<<HandleRequestBodyAndCompileRequestDelegateForJson>b__2>d.MoveNext()")),
            ("lambda in HandleRequestBodyAndCompileRequestDelegateForJson (async):7, RequestDelegateFactory".into(), "Microsoft.AspNetCore.Http".into())
        );
        assert_eq!(
            frame_label(&f("System.Runtime.CompilerServices.AsyncMethodBuilderCore.Start<Microsoft.AspNetCore.Http.RequestDelegateFactory.<>c__DisplayClass90_2.<X>d>(ref T stateMachine)")),
            ("Start<…>:7, AsyncMethodBuilderCore".into(), "System.Runtime.CompilerServices".into())
        );
        assert_eq!(frame_label(&f("App.Worker.<Run>g__Helper|2_0()")), ("Helper:7, Worker".into(), "App".into()));
        assert_eq!(frame_label(&f("System.Collections.Generic.List`1.Add(T item)")), ("Add:7, List".into(), "System.Collections.Generic".into()));
        assert_eq!(frame_label(&f("[Native Frames]")).0, "native code");
        assert_eq!(short_type_names("{System.Collections.Generic.List<Shop.Core.OrderLine>}"), "{List<OrderLine>}");
        assert_eq!(short_type_names("java.util.HashMap<java.lang.String, java.lang.Long>"), "HashMap<String, Long>");
        assert_eq!(short_type_names("258.00"), "258.00");
        let mut z = f("System.Threading.Thread.StartCallback()");
        z.line = 0;
        assert_eq!(frame_label(&z).0, "StartCallback, Thread", "no :0 for frames without a line");
    }

    /// `cargo test --release --lib debugger::tests::frame_label_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn frame_label_speed() {
        let f = FrameView { id: 1, name: "Microsoft.AspNetCore.Http.RequestDelegateFactory.<>c__DisplayClass90_2.<<HandleRequestBodyAndCompileRequestDelegateForJson>b__2>d.MoveNext()".into(), source_name: String::new(), path: None, line: 0, subtle: true };
        let t = std::time::Instant::now();
        for _ in 0..100_000 {
            std::hint::black_box(frame_label(&f));
        }
        println!("frame_label: {:?} per frame", t.elapsed() / 100_000);
    }
}
