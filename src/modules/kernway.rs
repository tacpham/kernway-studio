//! Kernway Framework apps (KEP-0016): the project's `deploy.properties` read,
//! and kernway-cli run from kernway studio.
//!
//! * Run ▸ Kernway: **Run App** (`kernway dev`: rebuild on change, hand
//!   over), **Build Release**, **Deploy / Roll Back / Releases** per deploy
//!   group — in the Run console, from the folder of `deploy.properties`; the
//!   same on that file's right-click menu.
//! * While `kernway dev` runs, the status bar says how its server is: building,
//!   serving (the pid, how the last change went in), a build that failed while
//!   the last good one still serves, stopped ([`crate::kernway_app::dev_status`]).
//! * `deploy.properties` itself is checked by the properties module
//!   ([`crate::kernway_app::deploy_problems`]) and completed here.
//! * `application.properties` (and `application-<profile>.properties`) of a
//!   Cargo project: the keys its code and its Kernway crates read are offered
//!   as you type, each with its default, the `KW_` variable that overrides it,
//!   the crate and its comment ([`crate::kernway_keys`]); keys nothing reads are
//!   warned of by the properties module.
//!
//! * The **Endpoints** window (bottom), as Spring's Mappings: every route the
//!   app declares with the access its `HttpSecurity` policy gives it, a click
//!   away from its declaration ([`crate::kernway_routes`]).
//!
//! MCP: `kernway_state`, `kernway_config_keys`, `kernway_endpoints`, `kernway_run`.

use crate::kernway_app::{self, Deploy, DevStatus};
use crate::module::services::run::{self, TaskRun};
use crate::module::{Command, Completion, CompletionAsk, CompletionItem, ContextAt, Event, Host, McpReply, McpTool, Menu, Module, Risk, Side, StatusItem, TabId, ToolWindow};
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use crate::kernway_keys::{self, Keys};
use crate::kernway_routes::{self, Endpoints};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

const ID: &str = "kernway";
/// The Endpoints tool window.
const ENDPOINTS: &str = "kernway-endpoints";

/// What kernway-cli does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Dev,
    Build,
    Deploy,
    Rollback,
    Releases,
}

impl Action {
    fn parse(s: &str) -> Option<Action> {
        Some(match s {
            "dev" => Action::Dev,
            "build" => Action::Build,
            "deploy" => Action::Deploy,
            "rollback" => Action::Rollback,
            "releases" => Action::Releases,
            _ => return None,
        })
    }
    fn word(self) -> &'static str {
        match self {
            Action::Dev => "dev",
            Action::Build => "build",
            Action::Deploy => "deploy",
            Action::Rollback => "rollback",
            Action::Releases => "releases",
        }
    }
    fn needs_group(self) -> bool {
        matches!(self, Action::Deploy | Action::Rollback | Action::Releases)
    }
}

/// `kernway dev` running in the Run console.
struct Dev {
    run: TaskRun,
    /// The next console line to read.
    next: u64,
    status: DevStatus,
}

#[derive(Default)]
pub struct Kernway {
    /// The project looked at, and its app (`None`: no deploy.properties).
    root: Option<PathBuf>,
    deploy: Option<Deploy>,
    dev: Option<Dev>,
    /// How the last `kernway dev` ended (its exit code; `None`: stopped).
    dev_ended: Option<Option<i32>>,
    /// Agents' calls answered later: token → (the task, its action).
    waits: HashMap<u64, (TaskRun, Action)>,
    next_token: u64,
    /// The configuration keys each Cargo workspace's code reads (for its
    /// application.properties), and a scan running.
    app_keys: HashMap<PathBuf, Arc<Keys>>,
    scanning: Option<(PathBuf, mpsc::Receiver<Arc<Keys>>)>,
    /// The app's routes and their access (Endpoints window), a scan running, the filter.
    endpoints: Option<Arc<Endpoints>>,
    ep_scan: Option<mpsc::Receiver<Arc<Endpoints>>>,
    ep_filter: String,
}

/// `path` quoted for the shell the Run console uses.
fn quote(path: &Path) -> String {
    let s = path.display().to_string();
    if cfg!(windows) { format!("\"{s}\"") } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

/// kernway-cli's `kernway`: on the PATH (or the login shell's), not kernway
/// studio itself.
fn cli() -> Result<PathBuf, String> {
    let me = std::env::current_exe().ok().and_then(|p| p.canonicalize().ok());
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    let cargo_bin = home.map(|h| h.join(".cargo/bin").join(if cfg!(windows) { "kernway.exe" } else { "kernway" }));
    crate::dap::providers::find_tool("kernway")
        .into_iter()
        .chain(cargo_bin.filter(|p| p.is_file()))
        .find(|p| p.canonicalize().ok() != me)
        .ok_or_else(|| "kernway-cli is not installed: `cargo install --path <kernway>/crates/kernway-cli` (it gives the `kernway` command)".to_string())
}

/// The command line for `action`, run from the project's folder `root`.
fn command_line(cli: &Path, deploy: &Deploy, root: &Path, action: Action, group: Option<&str>) -> Result<String, String> {
    let mut cmd = format!("{} {}", quote(cli), action.word());
    if action.needs_group() {
        let g = group.ok_or_else(|| format!("`kernway {}` needs a deploy group: {}", action.word(), if deploy.groups.is_empty() { "deploy.properties has none (group.<name>.hosts)".to_string() } else { deploy.groups.join(", ") }))?;
        if !deploy.groups.iter().any(|x| x == g) {
            return Err(format!("no deploy group `{g}` in {} (it has: {})", deploy.file.display(), if deploy.groups.is_empty() { "none".to_string() } else { deploy.groups.join(", ") }));
        }
        cmd.push(' ');
        cmd.push_str(g);
    }
    Ok(if deploy.base == root {
        cmd
    } else if cfg!(windows) {
        format!("cd /d {} && {cmd}", quote(&deploy.base))
    } else {
        format!("cd {} && {cmd}", quote(&deploy.base))
    })
}

impl Kernway {
    /// Look for the project's deploy.properties again when the project changed.
    fn look(&mut self, host: &dyn Host) {
        let root = host.project_root();
        if root != self.root {
            self.deploy = root.as_deref().and_then(kernway_app::find_deploy).and_then(|f| Deploy::read(&f));
            self.root = root;
        }
    }

    fn start(&mut self, host: &mut dyn Host, action: Action, group: Option<&str>) -> Result<TaskRun, String> {
        self.look(host);
        let deploy = self.deploy.clone().ok_or("no deploy.properties in this project (kernway-cli reads app.name, app.port… from it)")?;
        let root = self.root.clone().unwrap_or_else(|| deploy.base.clone());
        let cmd = command_line(&cli()?, &deploy, &root, action, group)?;
        // A second `kernway dev`: the first one stops (it holds the app's
        // port), by its id; any other action runs beside it.
        if action == Action::Dev
            && let Some(old) = self.dev.take()
        {
            run::stop_task(host, &old.run);
        }
        let task = run::task(host, &cmd)?;
        if action == Action::Dev {
            // Its own output: line numbers of its buffer, from 0.
            self.dev = Some(Dev { run: task, next: 0, status: DevStatus::Building });
            self.dev_ended = None;
        }
        Ok(task)
    }

    /// Read what `kernway dev` printed since the last frame.
    fn follow(&mut self, host: &mut dyn Host) {
        let Some(dev) = &mut self.dev else { return };
        let (lines, next) = run::lines(host, dev.run.id, dev.next);
        dev.next = next;
        if let Some(s) = kernway_app::last_status(&lines) {
            dev.status = s;
        }
        if let Some(end) = run::result(host, &dev.run) {
            self.dev_ended = Some(end.exit_code);
            self.dev = None;
        }
    }

    fn state(&self) -> J {
        json!({
            "deploy": self.deploy.as_ref().map(|d| json!({ "file": d.file, "dir": d.base, "app": d.name, "port": d.port, "groups": d.groups })),
            "dev": self.dev.as_ref().map(|d| json!({ "status": d.status.text(), "failed": d.status.failed(), "pid": match &d.status { DevStatus::Serving { pid, .. } => json!(pid), _ => J::Null } })),
            "dev_ended": self.dev_ended.map(|c| json!({ "exit_code": c })),
        })
    }

    /// The Run menu / right-click commands for the app.
    fn actions(&self, enabled: bool) -> Vec<Command> {
        let mut v = vec![
            Command::new("kernway_run", json!({ "action": "dev" }), "Run App (kernway dev)").icon(crate::chrome::Icon::Run),
            Command::new("kernway_run", json!({ "action": "build" }), "Build Release (kernway build)"),
        ];
        for g in self.deploy.iter().flat_map(|d| d.groups.iter()) {
            v.push(Command::new("kernway_run", json!({ "action": "deploy", "group": g }), format!("Deploy to {g}")));
            v.push(Command::new("kernway_run", json!({ "action": "rollback", "group": g }), format!("Roll Back {g}")));
            v.push(Command::new("kernway_run", json!({ "action": "releases", "group": g }), format!("Releases on {g}")));
        }
        v.into_iter()
            .map(|mut c| {
                c.enabled = enabled;
                c.submenu("Kernway")
            })
            .collect()
    }

    /// The Cargo workspace of the open project.
    fn workspace(host: &dyn Host) -> Option<PathBuf> {
        host.project_root().and_then(|r| kernway_keys::cargo_root(&r.join("Cargo.toml")))
    }

    /// Read the routes again, apart from the UI.
    fn scan_endpoints(&mut self, host: &dyn Host) {
        let Some(root) = Self::workspace(host) else { return };
        if self.ep_scan.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let _ = tx.send(Arc::new(kernway_routes::scan(&root)));
            ctx.request_repaint();
        });
        self.ep_scan = Some(rx);
    }

    fn take_endpoints(&mut self) {
        if let Some(rx) = &self.ep_scan
            && let Ok(e) = rx.try_recv()
        {
            self.endpoints = Some(e);
            self.ep_scan = None;
        }
    }

    /// The Endpoints window: every route, its access, where it is declared.
    fn endpoints_window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = crate::theme::palette();
        self.take_endpoints();
        if self.endpoints.is_none() {
            self.scan_endpoints(host);
        }
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.ep_filter).hint_text("Filter: path, method, role…").desired_width(260.0));
            if let Some(e) = &self.endpoints {
                ui.label(RichText::new(format!("{} routes · {} security rules in {} HttpSecurity {}", e.routes.len(), e.rules.len(), e.policies.len(), if e.policies.len() == 1 { "policy" } else { "policies" })).color(pal.muted));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::chrome::icon_button(ui, crate::chrome::Icon::Refresh, "Read the routes again", self.ep_scan.is_none()).clicked() {
                    self.scan_endpoints(host);
                }
            });
        });
        ui.separator();
        let Some(e) = self.endpoints.clone() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Reading the app's routes…").color(pal.muted));
            });
            return;
        };
        if e.routes.is_empty() {
            ui.label(RichText::new("No routes found: a Kernway app declares them with .get(\"/path\", handler), .post(…) on KernwayApp::builder().").color(pal.muted));
            return;
        }
        let f = self.ep_filter.to_lowercase();
        let mut open: Option<(PathBuf, usize)> = None;
        egui::ScrollArea::vertical().id_salt("kernway-endpoints").auto_shrink([false, false]).show(ui, |ui| {
            egui::Grid::new("kernway-endpoints-grid").num_columns(5).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                for r in &e.routes {
                    let (access, by) = e.access(r);
                    let here = format!("{}:{}", r.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), r.line + 1);
                    if !f.is_empty() && ![r.method.as_str(), r.path.as_str(), access.as_str(), r.handler.as_str(), r.app.as_str(), here.as_str()].iter().any(|t| t.to_lowercase().contains(&f)) {
                        continue;
                    }
                    let mc = match r.method.as_str() {
                        "GET" => pal.ok,
                        "DELETE" => pal.danger,
                        _ => pal.accent,
                    };
                    ui.label(RichText::new(&r.method).monospace().color(mc));
                    let path = RichText::new(&r.path).monospace();
                    let path = if r.computed { path.italics().color(pal.muted) } else { path };
                    if ui.add(egui::Label::new(path).sense(egui::Sense::click())).on_hover_text("Go to the route").clicked() {
                        open = Some((r.file.clone(), r.line));
                    }
                    let ac = match access.as_str() {
                        "public" | kernway_routes::OPEN | kernway_routes::OPEN_SELF => pal.ok,
                        kernway_routes::UNKNOWN => pal.muted,
                        "denied" => pal.danger,
                        "login" => pal.muted,
                        _ => pal.accent,
                    };
                    ui.label(RichText::new(&access).color(ac)).on_hover_text(match (&by, &r.guard) {
                        (Some(p), kernway_routes::Guard::Policy(pol)) => format!("HttpSecurity rule `{p}` of {pol} (the first one matching)"),
                        (_, kernway_routes::Guard::Policy(pol)) => format!("no rule of {pol} names it: its any_request"),
                        (_, kernway_routes::Guard::Open) if r.self_check => format!("{} layers no HttpSecurity; the handler reads a SecurityContext or a session, so it may check auth itself", if r.app.is_empty() { "its app" } else { r.app.as_str() }),
                        (_, kernway_routes::Guard::Open) => format!("{} layers no HttpSecurity", if r.app.is_empty() { "its app" } else { r.app.as_str() }),
                        (_, kernway_routes::Guard::Unknown) => format!("{} adds it to a builder it is given; this crate has several HttpSecurity policies", r.app),
                    });
                    ui.label(RichText::new(&r.handler).color(pal.muted));
                    if ui.add(egui::Label::new(RichText::new(&here).color(pal.muted).small()).sense(egui::Sense::click())).clicked() {
                        open = Some((r.file.clone(), r.line));
                    }
                    ui.end_row();
                }
            });
        });
        if let Some((file, line)) = open {
            host.open_file_at(&file, line);
        }
    }

    /// A finished scan of a workspace's configuration keys.
    fn take_scan(&mut self) {
        if let Some((root, rx)) = &self.scanning
            && let Ok(k) = rx.try_recv()
        {
            self.app_keys.insert(root.clone(), k);
            self.scanning = None;
        }
    }

    /// Completion of keys in a deploy.properties or application.properties tab.
    fn complete_keys(&mut self, host: &dyn Host, tab: TabId, ask: &CompletionAsk) -> Option<Completion> {
        let path = host.tab_path(tab)?;
        if path.file_name()? == kernway_app::DEPLOY_FILE {
            let text = host.tab_text(tab)?;
            return Some(complete_line_keys(&text, ask, None, kernway_app::deploy_keys));
        }
        if !kernway_keys::is_app_config(&path) {
            return None;
        }
        let root = kernway_keys::cargo_root(&path)?;
        let text = host.tab_text(tab)?;
        let keys = self.app_keys.get(&root).cloned();
        if keys.is_none() && self.scanning.is_none() {
            let (tx, rx) = mpsc::channel();
            let ctx = host.ctx().clone();
            let r = root.clone();
            std::thread::spawn(move || {
                let _ = tx.send(kernway_keys::keys_of(&r));
                ctx.request_repaint();
            });
            self.scanning = Some((root, rx));
        }
        Some(match keys {
            Some(k) => complete_line_keys(&text, ask, None, |t| kernway_app::app_config_keys(t, &k)),
            None => complete_line_keys(&text, ask, Some("the keys this app's code reads"), |_| vec![]),
        })
    }
}

/// The key list of a `key = value` file: at the start of a line, before any
/// `=`, from `offered(text)`. `waiting`: the keys are still being read.
fn complete_line_keys(text: &str, ask: &CompletionAsk, waiting: Option<&str>, offered: impl FnOnce(&str) -> Vec<(String, String)>) -> Completion {
    let line: Vec<char> = text.lines().nth(ask.caret.0).unwrap_or("").chars().collect();
    let col = ask.caret.1.min(line.len());
    let before: String = line[..col].iter().collect();
    let word = before.trim_start();
    let start = col - word.chars().count();
    if word.contains(['=', ' ', '#', '!']) {
        return Completion::Close;
    }
    if !(ask.explicit || (ask.typed && !word.is_empty()) || ask.open.is_some()) {
        return Completion::Close;
    }
    if let Some(w) = waiting {
        return Completion::Show { start, items: vec![], waiting: Some(w.to_string()), explicit: ask.explicit };
    }
    let items: Vec<CompletionItem> = offered(text)
        .into_iter()
        .filter(|(k, _)| k.starts_with(word) || (!word.is_empty() && k.contains(word)))
        .map(|(k, d)| CompletionItem { insert: if k.contains('<') { k.clone() } else { format!("{k} = ") }, label: k, kind: "property", detail: d })
        .collect();
    if items.is_empty() { Completion::Close } else { Completion::Show { start, items, waiting: None, explicit: ask.explicit } }
}

/// kernway-ui's elements, attributes, values and commands in a page that uses it.
fn complete_kernway_ui(host: &dyn Host, tab: TabId, ask: &CompletionAsk) -> Option<Completion> {
    let path = host.tab_path(tab)?;
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm")) {
        return None;
    }
    let text = host.tab_text(tab)?;
    Some(complete_ui_at(&path, &text, ask, crate::kernway_ui::catalog))
}

fn complete_ui_at(path: &Path, text: &str, ask: &CompletionAsk, catalog: impl FnOnce(&Path) -> Arc<crate::kernway_ui::Catalog>) -> Completion {
    use crate::kernway_ui::{Spot, locate, offer, spot};
    // The caret's byte offset.
    let mut at = 0;
    for (n, l) in text.split_inclusive('\n').enumerate() {
        if n == ask.caret.0 {
            at += l.char_indices().nth(ask.caret.1).map(|(i, _)| i).unwrap_or(l.trim_end_matches('\n').len());
            break;
        }
        at += l.len();
    }
    let Some(s) = spot(text, at) else { return Completion::Close };
    let typed = match &s {
        Spot::Tag { typed } | Spot::Attr { typed, .. } | Spot::Value { typed, .. } => typed.clone(),
    };
    // A tag's name or a value is offered as soon as `<` or the quote is typed; an attribute once a letter is.
    let wanted = ask.explicit || ask.open.is_some() || (ask.typed && (!typed.is_empty() || !matches!(s, Spot::Attr { .. })));
    if !wanted {
        return Completion::Close;
    }
    let Some(dir) = locate(path, text) else { return Completion::Close };
    let items: Vec<CompletionItem> = offer(&catalog(&dir), &s).into_iter().map(|(label, insert, kind, detail)| CompletionItem { label, insert, kind, detail }).collect();
    if items.is_empty() {
        return Completion::Close;
    }
    Completion::Show { start: ask.caret.1 - typed.chars().count().min(ask.caret.1), items, waiting: None, explicit: ask.explicit }
}

/// The key list of a deploy.properties.
#[cfg(test)]
fn complete_deploy_keys(text: &str, ask: &CompletionAsk) -> Completion {
    complete_line_keys(text, ask, None, kernway_app::deploy_keys)
}

impl Module for Kernway {
    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "Kernway Framework apps: deploy.properties and application.properties keys completed (from what kernway-cli and the app's code read), and kernway-cli run from the Run menu — kernway dev with its server's state in the status bar, build, deploy, roll back, releases; its routes in the Endpoints window with the access its HttpSecurity policy gives them; kernway-ui's elements, attributes and commands offered in its HTML pages."
    }

    fn requires(&self) -> Vec<&'static str> {
        vec!["run"]
    }

    fn commands(&self) -> Vec<Command> {
        let has = self.deploy.is_some();
        self.actions(has).into_iter().map(|c| c.menu(Menu::Run)).collect()
    }

    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        let path = match at {
            ContextAt::File { path, is_dir: false } => Some(path.clone()),
            ContextAt::Editor { tab, .. } => host.tab_path(*tab),
            _ => None,
        };
        match (path, &self.deploy) {
            (Some(p), Some(d)) if p == d.file => self.actions(true),
            _ => vec![],
        }
    }

    fn status_items(&self, _host: &dyn Host) -> Vec<StatusItem> {
        let Some(dev) = &self.dev else { return vec![] };
        let name = self.deploy.as_ref().map(|d| d.name.as_str()).unwrap_or("app");
        vec![StatusItem {
            text: format!("{name}: {}", dev.status.text()),
            icon: Some(if dev.status.failed() { crate::chrome::Icon::Stop } else { crate::chrome::Icon::Run }),
            tip: "kernway dev — a saved .rs file rebuilds and the new build takes over; its output is in the Run window".into(),
            command: None,
        }]
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![ToolWindow { id: ENDPOINTS, side: Side::Bottom, icon: crate::chrome::Icon::Exchange, tip: "Endpoints — the Kernway app's routes and who may call them".into(), order: 55 }]
    }

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.endpoints_window(ui, host);
    }

    fn tool_window_opened(&mut self, _id: &str, host: &mut dyn Host) {
        self.scan_endpoints(host);
    }

    fn completions(&mut self, tab: TabId, ask: &CompletionAsk, host: &mut dyn Host) -> Option<Completion> {
        self.take_scan();
        if let Some(c) = complete_kernway_ui(host, tab, ask) {
            return Some(c);
        }
        self.complete_keys(host, tab, ask)
    }

    fn on_event(&mut self, event: &Event, host: &mut dyn Host) {
        match event {
            Event::ProjectOpened(_) => {
                self.root = None;
                self.look(host);
            }
            Event::FileSaved(p) | Event::FileDeleted(p) if p.file_name().is_some_and(|n| n == kernway_app::DEPLOY_FILE) => {
                self.root = None;
                self.look(host);
            }
            // Code changed: the keys it reads are read again when next asked.
            Event::FileSaved(p) if p.extension().is_some_and(|e| e == "rs") => {
                self.app_keys.retain(|root, _| !p.starts_with(root));
                if host.tool_window_open(ENDPOINTS) {
                    self.scan_endpoints(host);
                } else {
                    self.endpoints = None;
                }
            }
            _ => {}
        }
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.look(host);
        self.follow(host);
        self.take_scan();
        self.take_endpoints();
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        vec![
            McpTool {
                name: "kernway_state",
                group: ID,
                risk: Risk::Read,
                screen: false,
                description: "The open project's Kernway app (its deploy.properties: app name, port, deploy groups) and, while `kernway dev` runs, how its server is (building, serving with its pid, build failed while the last build serves, stopped).",
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: "kernway_config_keys",
                group: ID,
                risk: Risk::Read,
                screen: false,
                description: "The configuration keys a Kernway app's code reads (its crates and the Kernway crates it uses, found in their sources): each key with its default, the KW_ environment variable that overrides it, its comment and where it is read; and the prefixes read whole (logging.level.). `path`: a file or folder of the Cargo project (default: the open project).",
                params: json!({ "type": "object", "properties": { "path": { "type": "string" }, "filter": { "type": "string", "description": "only keys containing this" } }, "required": [] }),
            },
            McpTool {
                name: "kernway_endpoints",
                group: ID,
                risk: Risk::Read,
                screen: false,
                description: "The Kernway app's routes (Spring's Mappings): each .get/.post/.put/.delete/.patch(\"/path\", handler) its crates declare, with the access the HttpSecurity policy its app layers gives it (public, login, role X, roles A, B, denied — the first rule matching, then any_request; \"public (no HttpSecurity)\" for an app without one), the rule's pattern and policy, the function adding it (app), the handler and where it is declared. Only calls on a Kernway app builder count; .metrics(\"/path\") is a GET route. `filter`: only routes whose method, path or access contain it.",
                params: json!({ "type": "object", "properties": { "filter": { "type": "string" } }, "required": [] }),
            },
            McpTool {
                name: "kernway_run",
                group: ID,
                risk: Risk::Run,
                screen: false,
                description: "Run kernway-cli for the project's app in the Run console, from the folder of its deploy.properties: dev (rebuild on change and hand over; answers once the server serves or fails), build (a release tarball), deploy / rollback / releases (on a deploy group). Waits for it and returns the output tail.",
                params: json!({ "type": "object", "properties": {
                    "action": { "type": "string", "enum": ["dev", "build", "deploy", "rollback", "releases"] },
                    "group": { "type": "string", "description": "the deploy group (deploy, rollback, releases)" },
                    "timeout_ms": { "type": "integer" } }, "required": ["action"] }),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        match tool {
            "kernway_state" => {
                self.look(host);
                Some(McpReply::Done(Ok(self.state())))
            }
            "kernway_config_keys" => {
                let at = a["path"].as_str().map(PathBuf::from).or_else(|| host.project_root());
                let root = at.as_ref().and_then(|p| if p.join("Cargo.toml").is_file() { kernway_keys::cargo_root(&p.join("Cargo.toml")) } else { kernway_keys::cargo_root(p) });
                Some(McpReply::Done(match root {
                    None => Err("not in a Cargo project".into()),
                    Some(root) => {
                        let k = kernway_keys::keys_of(&root);
                        let f = a["filter"].as_str().unwrap_or("");
                        let keys: Vec<J> = k.keys.iter().filter(|x| x.key.contains(f)).map(|x| json!({ "key": x.key, "default": x.default, "env": x.env(), "env_note": if x.env().is_none() { Some("a key with `-` cannot be set from a KW_ environment variable (KW_A__B_C is a.b_c): set it in application.properties") } else { None }, "doc": x.doc, "crate": x.krate, "file": x.file, "line": x.line + 1 })).collect();
                        Ok(json!({ "workspace": root, "keys": keys, "prefixes": k.prefixes }))
                    }
                }))
            }
            "kernway_endpoints" => {
                let Some(root) = Self::workspace(host) else { return Some(McpReply::Done(Err("not in a Cargo project".into()))) };
                let e = kernway_routes::scan(&root);
                let f = a["filter"].as_str().unwrap_or("").to_lowercase();
                let routes: Vec<J> = e
                    .routes
                    .iter()
                    .map(|r| (r, e.access(r)))
                    .filter(|(r, (acc, _))| f.is_empty() || [r.method.as_str(), r.path.as_str(), acc.as_str(), r.app.as_str()].iter().any(|t| t.to_lowercase().contains(&f)))
                    .map(|(r, (acc, by))| {
                        let policy = match &r.guard {
                            kernway_routes::Guard::Policy(p) => Some(p.as_str()),
                            _ => None,
                        };
                        json!({ "method": r.method, "path": r.path, "computed": r.computed, "access": acc, "rule": by, "policy": policy, "app": r.app, "handler": r.handler, "file": r.file, "line": r.line + 1 })
                    })
                    .collect();
                let rules: Vec<J> = e.rules.iter().map(|r| json!({ "policy": r.policy, "method": r.method, "pattern": r.pattern, "access": r.access, "file": r.file, "line": r.line + 1 })).collect();
                let policies: Vec<J> = e.policies.iter().map(|p| json!({ "policy": p, "otherwise": e.fallbacks.get(p).cloned().unwrap_or_else(|| "login".into()) })).collect();
                self.endpoints = Some(Arc::new(e.clone()));
                Some(McpReply::Done(Ok(json!({ "workspace": root, "routes": routes, "rules": rules, "policies": policies }))))
            }
            "kernway_run" => {
                let Some(action) = a["action"].as_str().and_then(Action::parse) else { return Some(McpReply::Done(Err("`action` is dev, build, deploy, rollback or releases".into()))) };
                Some(match self.start(host, action, a["group"].as_str()) {
                    Ok(task) => {
                        self.next_token += 1;
                        self.waits.insert(self.next_token, (task, action));
                        McpReply::Later { token: self.next_token, timeout: Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(900_000)) }
                    }
                    Err(e) => McpReply::Done(Err(e)),
                })
            }
            _ => None,
        }
    }

    fn mcp_wait(&mut self, token: u64, host: &mut dyn Host) -> Option<Result<J, String>> {
        let (task, action) = *self.waits.get(&token)?;
        if action == Action::Dev {
            self.follow(host);
            if let Some(dev) = self.dev.as_ref().filter(|d| d.run == task) {
                if !matches!(dev.status, DevStatus::Building) {
                    self.waits.remove(&token);
                    let (lines, _) = run::lines(host, task.id, 0);
                    return Some(Ok(json!({ "status": dev.status.text(), "failed": dev.status.failed(), "output_tail": lines[lines.len().saturating_sub(40)..].join("\n") })));
                }
                return None;
            }
        }
        let end = run::result(host, &task)?;
        self.waits.remove(&token);
        Some(Ok(json!({ "command": end.command, "success": end.success(), "exit_code": end.exit_code, "output_tail": end.tail(40) })))
    }

    fn mcp_timeout(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        self.waits.remove(&token);
        None
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joypos(base: &str) -> Deploy {
        Deploy::parse(&Path::new(base).join("deploy.properties"), "app.name = joypos\napp.port = 8080\ngroup.cloud.hosts = deploy@vps\n")
    }

    #[cfg(unix)]
    #[test]
    fn the_command_runs_kernway_cli_from_the_deploy_files_folder() {
        let cli = Path::new("/u/.cargo/bin/kernway");
        let d = joypos("/p/joy");
        assert_eq!(command_line(cli, &d, Path::new("/p/joy"), Action::Dev, None).unwrap(), "'/u/.cargo/bin/kernway' dev");
        assert_eq!(command_line(cli, &d, Path::new("/p"), Action::Build, None).unwrap(), "cd '/p/joy' && '/u/.cargo/bin/kernway' build");
        assert_eq!(command_line(cli, &d, Path::new("/p/joy"), Action::Deploy, Some("cloud")).unwrap(), "'/u/.cargo/bin/kernway' deploy cloud");
        assert_eq!(command_line(cli, &d, Path::new("/p/joy"), Action::Releases, Some("cloud")).unwrap(), "'/u/.cargo/bin/kernway' releases cloud");
        // A group it does not have, or none given: said, nothing run.
        let e = command_line(cli, &d, Path::new("/p/joy"), Action::Rollback, Some("edge")).unwrap_err();
        assert!(e.contains("no deploy group `edge`") && e.contains("cloud"), "{e}");
        assert!(command_line(cli, &d, Path::new("/p/joy"), Action::Deploy, None).unwrap_err().contains("needs a deploy group: cloud"));
        // A quote in a folder name stays in the name.
        assert_eq!(quote(Path::new("/p/it's")), "'/p/it'\\''s'");
    }

    #[test]
    fn each_group_gets_its_deploy_rollback_and_releases() {
        let k = Kernway { deploy: Some(joypos("/p")), ..Default::default() };
        let labels: Vec<String> = k.commands().into_iter().map(|c| c.label).collect();
        assert_eq!(labels, ["Run App (kernway dev)", "Build Release (kernway build)", "Deploy to cloud", "Roll Back cloud", "Releases on cloud"]);
        assert!(k.commands().iter().all(|c| c.enabled && c.menu == Some(Menu::Run) && c.submenu == Some("Kernway")));
        // Without a deploy.properties they are there, greyed.
        let none = Kernway::default();
        assert!(none.commands().iter().all(|c| !c.enabled));
        assert_eq!(none.commands().len(), 2);
    }

    fn ask(line: usize, col: usize, explicit: bool, typed: bool) -> CompletionAsk {
        CompletionAsk { caret: (line, col), explicit, typed, open: None, waiting: false }
    }

    fn labels(c: &Completion) -> Vec<String> {
        match c {
            Completion::Show { items, .. } => items.iter().map(|i| i.label.clone()).collect(),
            _ => vec![],
        }
    }

    #[test]
    fn keys_are_offered_at_the_start_of_a_line_only() {
        let text = "app.name = a\n  app.re\napp.port = 80\n# app.\n";
        // Typing `app.re` (indented): the keys holding it, the word replaced from its start.
        let c = complete_deploy_keys(text, &ask(1, 8, false, true));
        assert_eq!(labels(&c), ["app.ready-path", "app.ready-timeout"]);
        let Completion::Show { start, items, .. } = &c else { unreachable!() };
        assert_eq!(*start, 2);
        assert_eq!(items[0].insert, "app.ready-path = ");
        // Keys already set are not offered again.
        let all = labels(&complete_deploy_keys(text, &ask(1, 2, true, false)));
        assert!(!all.contains(&"app.name".to_string()) && !all.contains(&"app.port".to_string()) && all.contains(&"build.root".to_string()), "{all:?}");
        // In a value, in a comment, or not asked: no list.
        assert_eq!(complete_deploy_keys(text, &ask(0, 12, true, false)), Completion::Close);
        assert_eq!(complete_deploy_keys(text, &ask(3, 6, true, false)), Completion::Close);
        assert_eq!(complete_deploy_keys(text, &ask(1, 8, false, false)), Completion::Close);
        // A template group key is inserted as written (its <name> to fill in).
        let c = complete_deploy_keys("group.", &ask(0, 6, false, true));
        let Completion::Show { items, .. } = &c else { panic!("{c:?}") };
        assert!(items.iter().any(|i| i.label == "group.<name>.hosts" && i.insert == "group.<name>.hosts"));
    }

    #[test]
    fn kernway_ui_is_offered_in_a_page_that_uses_it() {
        use crate::kernway_ui::{Attr, Catalog, Element};
        let root = std::env::temp_dir().join(format!("kw-ui-page-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("vendor/kernway-ui")).unwrap();
        std::fs::write(root.join("vendor/kernway-ui/index.js"), "").unwrap();
        let page = root.join("index.html");
        let map = "<script type=\"importmap\">{\"imports\":{\"kernway-ui\":\"/vendor/kernway-ui/index.js\"}}</script>\n";
        let cat = || {
            Arc::new(Catalog {
                elements: vec![Element { tag: "ui-shell".into(), attrs: vec![Attr { name: "nav".into(), values: vec!["full".into(), "drawer".into()], doc: String::new() }], ..Default::default() }],
                ..Default::default()
            })
        };
        let text = format!("{map}<body>\n  <ui-shell nav=\"dr");
        let c = complete_ui_at(&page, &text, &ask(2, 19, false, true), |d| {
            assert_eq!(d, root.join("vendor/kernway-ui"), "found through the import map");
            cat()
        });
        assert_eq!(labels(&c), ["drawer"]);
        assert!(matches!(c, Completion::Show { start: 17, .. }), "{c:?}");
        // `<` typed: the elements, from column 3.
        let text = format!("{map}<body>\n  <");
        let c = complete_ui_at(&page, &text, &ask(2, 3, false, true), |_| cat());
        assert_eq!(labels(&c), ["ui-shell"]);
        // A space in a tag is not yet a reason to show attributes; a letter is.
        let text = format!("{map}  <ui-shell ");
        assert_eq!(complete_ui_at(&page, &text, &ask(1, 12, false, true), |_| cat()), Completion::Close);
        // A page without kernway-ui: nothing.
        assert_eq!(complete_ui_at(&root.join("other/x.html"), "<", &ask(0, 1, true, false), |_| cat()), Completion::Close);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn actions_by_name() {
        for a in [Action::Dev, Action::Build, Action::Deploy, Action::Rollback, Action::Releases] {
            assert_eq!(Action::parse(a.word()), Some(a));
        }
        assert_eq!(Action::parse("clean"), None);
        assert!(Action::Deploy.needs_group() && !Action::Dev.needs_group() && !Action::Build.needs_group());
    }
}
