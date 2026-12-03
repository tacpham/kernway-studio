//! The HTTP client: send requests and run load tests.
//!
//! Two equal ways in (the same [`crate::http::Request`] model underneath):
//!
//! * **File** — the requests of a `.http` file (the active editor tab when it
//!   is one, otherwise any `.http` file of the project); unsaved edits in the
//!   tab are used.
//! * **Manual** — a form: method, URL, headers, body, checks. *Save to .http*
//!   appends it to a file, turning a quick try into a reproducible request.
//!
//! The response pane shows status, time, size, body (pretty JSON), headers and
//! check results; the Load pane runs the selected request with N virtual users
//! (kernway framework's async client) and draws throughput / latency live.
//!
//! A module ([`crate::module::Module`]) on top of the core, built only on what
//! [`Host`] offers:
//!
//! * the **HTTP** tool window on the left stripe (between Database and Remote
//!   Hosts): the navigator of the project's `.http` files (nav.rs);
//! * the **HTTP Request** tab: the manual form, a tab the module owns;
//! * the `.http` editor's chrome: the toolbar above the text and the response
//!   docked under it (view.rs);
//! * MCP tools for agents: `http_requests`, `http_run`, `http_load`,
//!   `http_load_status`, `http_load_stop`.
//!
//! The engine (parsing, sending, load runs) is `crate::http`; this module is
//! its user interface and state.

mod nav;
mod view;

use crate::http::load::{LoadConfig, LoadRun, Summary};
use crate::http::run::Exchange;
use crate::http::{self, Envs, HttpFile, Request, Vars};
use crate::module::{Command, ContextAt, EditorChrome, Host, Icon, McpReply, McpTool, Module, Risk, Side, TabId, ToolWindow, nav_tree as navt};
use eframe::egui;
use serde_json::{Value as J, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

/// The tool window's id (and the module's).
const ID: &str = "http";

/// The tooltip of the stripe icon (tests and the UI tour find the icon by it).
const TIP: &str = "HTTP — requests (.http files and forms), load tests";

/// The MCP wait token of a load test started with `wait`; a single request's
/// token is its sequence number, which starts at 1, so the two never meet.
const LOAD_TOKEN: u64 = 0;

#[derive(Clone, Copy, PartialEq, Default)]
enum Mode {
    #[default]
    File,
    Manual,
}

#[derive(Clone, Copy, PartialEq, Default)]
enum Pane {
    #[default]
    Body,
    Headers,
    Checks,
    Load,
}

/// The HTTP module: what the tool window, the form and the response panes show.
pub struct Http {
    mode: Mode,
    /// The .http file shown in File mode.
    file: Option<PathBuf>,
    parsed: HttpFile,
    /// Text the parse came from (re-parse when it changes).
    parsed_from: String,
    env: String,
    /// Captured values and environment, kept for the session.
    vars: Vars,
    selected: usize,
    // Manual form
    m_method: String,
    m_url: String,
    m_headers: String,
    m_body: String,
    m_checks: String,
    // Results
    last: Option<Exchange>,
    /// Number of completed requests (automation waits on it).
    done_seq: u64,
    started_seq: u64,
    rx: Option<mpsc::Receiver<Exchange>>,
    pane: Pane,
    // Load test
    load: Option<LoadRun>,
    load_users: String,
    load_duration: String,
    load_rampup: String,
    load_iterations: String,
    /// Summary cached for ~0.5 s (sorting latencies every frame would be wasteful).
    summary: Option<(f64, Summary)>,
    /// Requests of each `.http` file for the navigator (re-read when the file changes).
    nav: HashMap<PathBuf, (Option<SystemTime>, Vec<Request>)>,
    /// Folders and files folded in the navigator, its filter and questions.
    nav_closed: HashSet<PathBuf>,
    nav_filter: String,
    nav_ask: Option<navt::Ask<nav::NavAsk>>,
    nav_confirm: Option<navt::Confirm<nav::NavConfirm>>,
    /// Where the last request / load test came from: its response shows there
    /// (a `.http` file, or an empty path for the request form).
    sent_from: Option<PathBuf>,
}

impl Default for Http {
    fn default() -> Self {
        Self {
            mode: Mode::File,
            file: None,
            parsed: HttpFile::default(),
            parsed_from: String::new(),
            env: String::new(),
            vars: Vars::default(),
            selected: 0,
            m_method: "GET".into(),
            m_url: "http://localhost:8080/".into(),
            m_headers: "Accept: application/json".into(),
            m_body: String::new(),
            m_checks: "status == 200".into(),
            last: None,
            done_seq: 0,
            started_seq: 0,
            rx: None,
            pane: Pane::Body,
            load: None,
            load_users: "10".into(),
            load_duration: "30s".into(),
            load_rampup: "0s".into(),
            load_iterations: String::new(),
            summary: None,
            nav: HashMap::new(),
            nav_closed: HashSet::new(),
            nav_filter: String::new(),
            nav_ask: None,
            nav_confirm: None,
            sent_from: None,
        }
    }
}

/// Is this a request file (`.http`, or `.rest` as some tools name them)?
fn is_http_file(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "http" || e == "rest")
}

/// `.http` files under `root` (sorted), for the navigator, the file picker and MCP.
fn http_files(root: Option<&Path>) -> Vec<PathBuf> {
    let Some(root) = root else { return vec![] };
    let mut out = vec![];
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if depth < 6 && !n.starts_with('.') && !crate::project::IGNORED_DIRS.contains(&n.as_str()) {
                    walk(&p, depth + 1, out);
                }
            } else if n.ends_with(".http") || n.ends_with(".rest") {
                out.push(p);
            }
        }
    }
    walk(root, 0, &mut out);
    out.sort();
    out
}

impl Http {
    /// The manual form holds something of the user's: edited fields, or a
    /// request already sent from it (quick sessions offer to keep it).
    fn manual_touched(&self) -> bool {
        let d = Self::default();
        self.done_seq > 0 || (self.m_method.as_str(), self.m_url.as_str(), self.m_headers.as_str(), self.m_body.as_str(), self.m_checks.as_str()) != (d.m_method.as_str(), d.m_url.as_str(), d.m_headers.as_str(), d.m_body.as_str(), d.m_checks.as_str())
    }

    fn busy(&self) -> bool {
        self.rx.is_some()
    }

    /// The request built from the manual form.
    fn manual_request(&self) -> Request {
        Request {
            name: "manual".into(),
            method: self.m_method.trim().to_ascii_uppercase(),
            url: self.m_url.trim().to_string(),
            headers: self.m_headers.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect(),
            body: self.m_body.clone(),
            asserts: self.m_checks.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect(),
            ..Default::default()
        }
    }

    /// The `.http` text of the manual request (for "Save to .http").
    fn manual_as_text(&self) -> String {
        let r = self.manual_request();
        let mut s = format!("\n### {} {}\n", r.method, r.url);
        for c in &r.asserts {
            s.push_str(&format!("# @assert {c}\n"));
        }
        s.push_str(&format!("{} {}\n", r.method, r.url));
        for (k, v) in &r.headers {
            s.push_str(&format!("{k}: {v}\n"));
        }
        if !r.body.trim().is_empty() {
            s.push('\n');
            s.push_str(r.body.trim_end());
            s.push('\n');
        }
        s
    }

    /// Choose the file for File mode and parse it (from its open tab if any,
    /// so unsaved edits count).
    fn load_file(&mut self, path: Option<PathBuf>, host: &dyn Host) {
        let path = path
            .or_else(|| host.active_tab().and_then(|t| host.tab_path(t)).filter(|p| is_http_file(p)))
            .or_else(|| self.file.clone())
            .or_else(|| http_files(host.project_root().as_deref()).into_iter().next());
        let Some(path) = path else { return };
        let text = host.file_text(&path).unwrap_or_default();
        if self.file.as_deref() != Some(&path) || self.parsed_from != text {
            if self.file.as_deref() != Some(&path) {
                self.selected = 0;
            }
            self.parsed = http::parse(&text, &path);
            self.parsed_from = text;
            self.file = Some(path);
            self.selected = self.selected.min(self.parsed.requests.len().saturating_sub(1));
        }
    }

    fn envs(&self, host: &dyn Host) -> Envs {
        let root = host.project_root();
        let base = self.file.clone().or_else(|| root.as_ref().map(|r| r.join("x.http"))).unwrap_or_else(|| "x.http".into());
        Envs::load(&base, root.as_deref())
    }

    /// Variables for the next request: captured + file + selected environment.
    fn request_vars(&self, host: &dyn Host) -> Vars {
        let mut v = self.vars.clone();
        v.file = if self.mode == Mode::File { self.parsed.vars.clone() } else { vec![] };
        v.env = self.envs(host).get(&self.env);
        v
    }

    fn base_dir(&self, host: &dyn Host) -> PathBuf {
        self.file.as_ref().and_then(|f| f.parent().map(Path::to_path_buf)).or_else(|| host.project_root()).unwrap_or_else(|| ".".into())
    }

    /// The tab a response belongs to: the `.http` file, or (empty path) the
    /// request form.
    fn origin(&self) -> Option<PathBuf> {
        match self.mode {
            Mode::Manual => Some(PathBuf::new()),
            Mode::File => self.file.clone(),
        }
    }

    /// Send `req` in the background; the result lands in `self.last`.
    fn send(&mut self, req: Request, host: &dyn Host) {
        self.sent_from = self.origin();
        let mut vars = self.request_vars(host);
        let base = self.base_dir(host);
        let (tx, rx) = mpsc::channel();
        let ctx = host.ctx().clone();
        self.rx = Some(rx);
        self.started_seq += 1;
        std::thread::spawn(move || {
            let ex = http::run::execute(&req, &mut vars, &base);
            let _ = tx.send(ex);
            ctx.request_repaint();
        });
    }

    /// Start a load test of `req`.
    fn start_load(&mut self, req: &Request, cfg: LoadConfig, host: &dyn Host) {
        if let Some(l) = &self.load {
            l.stop();
        }
        let vars = self.request_vars(host);
        // Show what is actually running (also when an agent started it).
        self.load_users = cfg.users.to_string();
        self.load_duration = format!("{}s", cfg.duration.as_secs());
        self.load_rampup = format!("{}s", cfg.rampup.as_secs());
        self.load_iterations = cfg.iterations.map(|n| n.to_string()).unwrap_or_default();
        self.sent_from = self.origin();
        let run = LoadRun::start(req, &vars, self.base_dir(host), cfg);
        self.load = Some(run);
        self.summary = None;
        self.pane = Pane::Load;
    }

    fn selected_request(&self) -> Option<Request> {
        match self.mode {
            Mode::Manual => Some(self.manual_request()),
            Mode::File => self.parsed.requests.get(self.selected).cloned(),
        }
    }

    /// The load test's settings: the request's `# @load` line, overridden by the pane's fields.
    fn load_config(&self, req: &Request) -> LoadConfig {
        let mut c = LoadConfig::from_pairs(&req.load);
        let pairs = [("users", self.load_users.as_str()), ("duration", self.load_duration.as_str()), ("rampup", self.load_rampup.as_str()), ("iterations", self.load_iterations.as_str())];
        c.apply(pairs.into_iter().filter(|(_, v)| !v.trim().is_empty()));
        if self.load_iterations.trim().is_empty() {
            c.iterations = LoadConfig::from_pairs(&req.load).iterations;
        }
        c
    }

    /// Open (or focus) the HTTP request form tab.
    fn open_form_tab(&mut self, host: &mut dyn Host) {
        self.mode = Mode::Manual;
        match host.module_tab(ID) {
            Some(t) => host.focus_tab(t),
            None => {
                host.open_module_tab(ID);
            }
        }
    }

    /// Open a `.http` file at a request (1-based line) and make it the one sent.
    fn open_request(&mut self, file: &Path, line: usize, host: &mut dyn Host) {
        self.mode = Mode::File;
        host.open_file_at(file, line.saturating_sub(1));
        self.load_file(Some(file.to_path_buf()), host);
        if let Some(n) = self.parsed.requests.iter().position(|r| r.line == line) {
            self.selected = n;
        }
    }

    /// Bring up where an agent's request shows: the form tab, or the `.http`
    /// file at that request (its response docks under it).
    fn show_request(&mut self, host: &mut dyn Host) {
        match (self.mode, self.file.clone()) {
            (Mode::Manual, _) => self.open_form_tab(host),
            (Mode::File, Some(f)) => {
                let line = self.parsed.requests.get(self.selected).map(|r| r.line).unwrap_or(1);
                let sel = self.selected;
                self.open_request(&f, line, host);
                self.selected = sel;
            }
            (Mode::File, None) => {}
        }
    }

    /// Change a `.http` file from the navigator through the core
    /// ([`Host::write_file`]: its open tab saved first and reloaded after,
    /// Local History keeps both versions). `edit` gets the text as the user
    /// sees it (unsaved edits included) and returns the new text and a line,
    /// which is returned.
    fn edit_file(&mut self, f: &Path, why: &str, edit: impl FnOnce(&str) -> Option<(String, usize)>, host: &mut dyn Host) -> Option<usize> {
        let text = host.file_text(f)?;
        let (new, at) = edit(&text)?;
        if let Err(e) = host.write_file(f, &new, why) {
            host.set_status(&format!("Error: {e}"));
            return None;
        }
        self.nav.remove(f);
        if self.file.as_deref() == Some(f) {
            self.load_file(Some(f.to_path_buf()), host);
        }
        Some(at)
    }

    /// A new `requests.http` with a starter request, opened.
    fn create_file(&mut self, host: &mut dyn Host) {
        let Some(root) = host.project_root() else { return };
        let path = root.join("requests.http");
        if !path.exists() {
            let _ = std::fs::write(
                &path,
                "# Requests for kernway's HTTP tool window (IntelliJ HTTP Client format).\n# Send: select + Ctrl/Cmd+Enter. Variables: @name = value, http-client.env.json.\n\n@host = http://localhost:8080\n\n### Health\n# @assert status == 200\nGET {{host}}/actuator/health\n",
            );
        }
        self.load_file(Some(path.clone()), host);
        let _ = host.open_file(&path);
    }

    /// Automation: a request from `path` + `request` (name or index), or given inline.
    fn request_from_args(&mut self, a: &J, host: &dyn Host) -> Result<Request, String> {
        if let Some(url) = a["url"].as_str() {
            self.mode = Mode::Manual;
            let headers: Vec<(String, String)> = a["headers"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))).collect()).unwrap_or_default();
            self.m_method = a["method"].as_str().unwrap_or("GET").to_ascii_uppercase();
            self.m_url = url.to_string();
            self.m_headers = headers.iter().map(|(k, v)| format!("{k}: {v}")).collect::<Vec<_>>().join("\n");
            self.m_body = a["body"].as_str().unwrap_or("").to_string();
            self.m_checks = a["asserts"].as_array().map(|v| v.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
            return Ok(self.manual_request());
        }
        self.mode = Mode::File;
        let path = a["path"].as_str().map(|p| host.project_root().map(|r| r.join(p)).unwrap_or_else(|| p.into()));
        self.load_file(path, host);
        if self.parsed.requests.is_empty() {
            return Err("no requests found — pass path (a .http file) or url".into());
        }
        let i = match &a["request"] {
            J::Number(n) => n.as_u64().map(|n| n as usize),
            J::String(name) => self.parsed.requests.iter().position(|r| r.name == *name || r.title() == *name).or_else(|| name.parse().ok()),
            _ => Some(self.selected),
        }
        .filter(|i| *i < self.parsed.requests.len())
        .ok_or_else(|| {
            let names: Vec<String> = self.parsed.requests.iter().enumerate().map(|(i, r)| format!("{i}: {}", r.title())).collect();
            format!("no such request; available: {}", names.join(", "))
        })?;
        self.selected = i;
        Ok(self.parsed.requests[i].clone())
    }

    /// MCP `http_requests`: the project's files and the requests of one.
    fn mcp_requests(&mut self, a: &J, host: &dyn Host) -> J {
        let root = host.project_root();
        // A relative path is the project's (an absolute one stays as it is).
        let path = a["path"].as_str().map(|p| match &root {
            Some(r) if !Path::new(p).is_absolute() => r.join(p),
            _ => PathBuf::from(p),
        });
        self.load_file(path, host);
        let files: Vec<String> = http_files(root.as_deref()).iter().filter_map(|f| root.as_ref().and_then(|r| f.strip_prefix(r).ok()).map(|r| r.display().to_string())).collect();
        let reqs: Vec<J> = self
            .parsed
            .requests
            .iter()
            .enumerate()
            .map(|(i, r)| json!({ "index": i, "name": r.title(), "method": r.method, "url": r.url, "line": r.line, "asserts": r.asserts,
                                  "captures": r.captures.iter().map(|(k, _)| k).collect::<Vec<_>>(), "load": r.load }))
            .collect();
        json!({ "files": files, "file": self.file, "requests": reqs, "file_variables": self.parsed.vars,
                "environments": self.envs(host).names(), "environment": self.env, "captured": self.vars.captured })
    }

    /// MCP `http_run` / `http_load`.
    fn mcp_send(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Result<McpReply, String> {
        if let Some(e) = a["env"].as_str() {
            self.env = e.to_string();
        }
        let req = self.request_from_args(a, host)?;
        if tool == "http_run" {
            if self.busy() {
                return Err("another HTTP request is still running".into());
            }
            self.show_request(host);
            self.send(req, host);
            let timeout = Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(60_000).min(15 * 60_000));
            return Ok(McpReply::Later { token: self.started_seq, timeout });
        }
        let mut cfg = LoadConfig::from_pairs(&req.load);
        let num = |k: &str| a[k].as_u64().map(|n| n.to_string());
        let pairs: Vec<(&str, String)> = [("users", num("users")), ("duration", a["duration"].as_str().map(String::from)), ("rampup", a["rampup"].as_str().map(String::from)), ("iterations", num("iterations"))]
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k, v)))
            .collect();
        cfg.apply(pairs.iter().map(|(k, v)| (*k, v.as_str())));
        let total = cfg.duration + cfg.rampup + Duration::from_secs(30);
        let cfg_json = cfg.to_json();
        self.show_request(host);
        self.start_load(&req, cfg, host);
        Ok(if a["wait"].as_bool() == Some(true) {
            McpReply::Later { token: LOAD_TOKEN, timeout: total }
        } else {
            McpReply::Done(Ok(json!({ "started": req.title(), "config": cfg_json, "hint": "poll http_load_status, or http_load_stop" })))
        })
    }
}

/// An object schema for a tool's parameters.
fn obj(props: J, required: &[&str]) -> J {
    json!({ "type": "object", "properties": props, "required": required })
}

impl Module for Http {
    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "HTTP client: .http request files and a manual form, responses with checks and captures, load tests"
    }

    /// Right-click in a .http file: send the request the caret is in.
    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        let ContextAt::Editor { tab, line, .. } = at else { return vec![] };
        if host.tab_lang(*tab) != Some(crate::highlight::Lang::Http) {
            return vec![];
        }
        let (Some(path), Some(text)) = (host.tab_path(*tab), host.tab_text(*tab)) else { return vec![] };
        let file = http::parse(&text, &path);
        // The last request starting on or above the caret (lines are 1-based there).
        let Some((i, r)) = file.requests.iter().enumerate().rfind(|(_, r)| r.line <= line + 1) else { return vec![] };
        vec![Command::new("http_run", json!({ "path": path, "request": i }), format!("Send '{}'", r.title())).icon(Icon::Run)]
    }

    /// A `.http` file: the toolbar above the text, the response under it.
    fn editor_chrome(&mut self, tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> Option<EditorChrome> {
        if host.tab_lang(tab) != Some(crate::highlight::Lang::Http) {
            return None;
        }
        let path = host.tab_path(tab)?;
        self.file_toolbar(tab, &path, ui, host);
        ui.separator();
        self.results_pane(ui, path, host);
        Some(EditorChrome::WithEditor)
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![ToolWindow { id: ID, side: Side::Left, icon: Icon::Http, tip: TIP.into(), order: 20 }]
    }

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.nav_window(ui, host);
    }

    fn tool_window_opened(&mut self, _id: &str, host: &mut dyn Host) {
        // No project: a quick session (a scratch folder), as Database does.
        host.start_quick_session();
        // Nothing to pick yet: start with a request form in the centre.
        if http_files(host.project_root().as_deref()).is_empty() {
            self.open_form_tab(host);
        }
    }

    fn tab_title(&self, _tab: TabId) -> Option<String> {
        // The module's only tab kind: the request form.
        Some("HTTP Request".into())
    }

    fn tab_ui(&mut self, _tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> bool {
        self.form_tab(ui, host);
        true
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.nav_dialogs(ctx, host);
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let t = |name, risk, description, params| McpTool { screen: false, name, group: "http", description, params, risk };
        vec![
            t("http_state", Risk::Read,
              "The HTTP window: whether it is open, its mode (a .http file, or the Manual form), the file shown, the environment, captured variables, the last response (status, time, checks) and whether a request or a load test is running.",
              obj(json!({}), &[])),
            t("http_requests", Risk::Read,
              "The project's .http request files and the requests of one of them (index, name, method, URL, checks, line), plus the environments from http-client.env.json. Requests use IntelliJ HTTP Client syntax: `### name`, `METHOD URL`, headers, blank line, body; `{{var}}` variables; `# @assert expr`, `# @capture name = json.id`, `# @load users=20 duration=30s`.",
              obj(json!({ "path": { "type": "string", "description": "a .http file; default: the one open in the HTTP window, else the first in the project" } }), &[])),
            t("http_run", Risk::Run,
              "Send one HTTP request and wait for the response: status, time, headers, body (JSON pretty-printable), check results and captured values (captured values are kept for later requests). Either pick a request of a .http file (path + request name or index) or give it directly (method, url, headers, body, asserts).",
              obj(json!({ "path": { "type": "string" }, "request": { "description": "name or 0-based index in the file" },
                          "env": { "type": "string", "description": "environment from http-client.env.json" },
                          "method": { "type": "string" }, "url": { "type": "string" }, "headers": { "type": "object" }, "body": { "type": "string" },
                          "asserts": { "type": "array", "items": { "type": "string" }, "description": "e.g. [\"status == 200\", \"json.total > 0\"]" },
                          "timeout_ms": { "type": "integer", "description": "default 60000" } }), &[])),
            t("http_load", Risk::Run,
              "Load test (JMeter-style): run a request with N virtual users for a duration (or N iterations each), ramping up over rampup. Returns at once with the start, or with wait=true when it ends. Results: requests, req/s, error rate, latency p50/p90/p95/p99/max, per-second series, errors. Failed @assert checks count as errors.",
              obj(json!({ "path": { "type": "string" }, "request": { "description": "name or 0-based index" }, "env": { "type": "string" },
                          "method": { "type": "string" }, "url": { "type": "string" }, "headers": { "type": "object" }, "body": { "type": "string" },
                          "users": { "type": "integer" }, "duration": { "type": "string", "description": "e.g. 30s, 2m" }, "rampup": { "type": "string" },
                          "iterations": { "type": "integer", "description": "per user" }, "wait": { "type": "boolean" } }), &[])),
            t("http_load_status", Risk::Read, "Current or last load test: running flag and the same statistics as http_load.", obj(json!({}), &[])),
            t("http_load_stop", Risk::Run, "Stop the running load test.", obj(json!({}), &[])),
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        Some(match tool {
            "http_state" => McpReply::Done(Ok(json!({
                "window_open": host.tool_window_open("http"),
                "mode": if self.mode == Mode::Manual { "manual" } else { "file" },
                "file": self.file,
                "environment": self.env,
                "captured": self.vars.captured,
                "last": self.last.as_ref().map(|e| e.to_json()),
                "busy": self.busy(),
                "load_running": self.load.as_ref().is_some_and(|l| l.running()),
            }))),
            "http_requests" => McpReply::Done(Ok(self.mcp_requests(a, host))),
            "http_run" | "http_load" => self.mcp_send(tool, a, host).unwrap_or_else(|e| McpReply::Done(Err(e))),
            "http_load_status" => McpReply::Done(Ok(match &self.load {
                Some(l) => json!({ "title": l.title, "url": l.url, "config": l.config.to_json(), "stats": l.summary().to_json() }),
                None => json!({ "running": false, "note": "no load test has been started" }),
            })),
            "http_load_stop" => {
                if let Some(l) = &self.load {
                    l.stop();
                }
                McpReply::Done(Ok(json!({ "stopped": true })))
            }
            _ => return None,
        })
    }

    fn mcp_wait(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        if token == LOAD_TOKEN {
            return match &self.load {
                Some(l) if l.running() => None,
                Some(l) => Some(Ok(l.summary().to_json())),
                None => Some(Err("no load test".into())),
            };
        }
        // A request: answered once it (or a later one) has completed.
        (self.done_seq >= token).then(|| Ok(self.last.as_ref().map(|e| e.to_json()).unwrap_or_default()))
    }

    fn quick_session_started(&mut self, _host: &mut dyn Host) {
        // Nothing on disk to pick from yet: the HTTP window starts on the form.
        self.mode = Mode::Manual;
    }

    fn quick_session_work(&self) -> Vec<String> {
        if self.manual_touched() { vec!["the HTTP request in the Manual form".into()] } else { vec![] }
    }

    fn quick_session_files(&self) -> Vec<(String, String)> {
        // The form's request becomes a request of the saved project.
        if self.manual_touched() { vec![("requests.http".into(), self.manual_as_text())] } else { vec![] }
    }

    /// Collect a finished request; keep repainting while a load test runs.
    fn poll(&mut self, host: &mut dyn Host) {
        if let Some(rx) = &self.rx
            && let Ok(ex) = rx.try_recv()
        {
            for (k, v) in &ex.captured {
                self.vars.captured.insert(k.clone(), v.clone());
            }
            self.last = Some(ex);
            self.rx = None;
            self.done_seq += 1;
            if self.pane == Pane::Load {
                self.pane = Pane::Body;
            }
        }
        if self.load.as_ref().is_some_and(|l| l.running()) {
            host.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
