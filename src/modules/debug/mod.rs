//! Debug: the debugger for every language and script, as a module.
//!
//! * Sessions (DAP adapters, JDWP for Java, the shell and SQL simulators) are
//!   run by `crate::modules::debug::controller::Debugger` (libraries: src/dap, src/jdwp); this
//!   module owns it and everything a person sees of it:
//!   - breakpoints in the gutter ([`Decor::breakpoints`], [`Module::gutter_event`])
//!     with IntelliJ's properties balloon (breakpoints.rs);
//!   - the line stopped at ([`Decor::exec_line`]) and the variables' values
//!     after the lines (inline.rs);
//!   - the Debug window (window.rs), Run/Debug Configurations (configs.rs),
//!     the run widget on the toolbar, the Run menu's debugger actions and
//!     their keys (keys.rs, session.rs);
//!   - can the selected configuration start? (readiness.rs: the toolbar's red
//!     sign, the Project tree's red marks);
//!   - Reload Changed Classes (hotswap.rs) and the Events window of the
//!     probes (events.rs).
//! * Other modules use it through the `debug` service: `debug.start` (a
//!   configuration), `debug.configs`, `debug.events` (a probe's events),
//!   `debug.toggle_breakpoint`, `debug.state`.
//! * Agents use `debug_*` tools (tools.rs, descriptions.rs).

mod breakpoints;
mod agent_work;
mod configs;
/// The debugger controller (configs, breakpoints, paused state) this module drives.
pub mod controller;
mod descriptions;
mod events;
mod hotswap;
mod inline;
pub(crate) mod keys;
mod readiness;
mod session;
mod tools;
mod watches;
mod window;

use crate::chrome::Icon;
use controller::{Debugger, State as DbgState};
use crate::module::{Command, Decor, Event, GutterEvent, Host, McpReply, McpTool, Menu, Module, Side, StatusItem, TabId, ToolWindow};
use eframe::egui;
use keys::Act;
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(crate) const ID: &str = "debug";

pub struct Debug {
    dbg: Debugger,
    cfg_edit: configs::ConfigEditor,
    bp_popup: Option<breakpoints::BpPopup>,
    show_bp_list: bool,
    readiness: readiness::Readiness,
    hotswap: hotswap::HotSwap,
    ev: events::EventsView,
    /// Stops counted when an agent last resumed (debug_wait waits for the next one).
    resume_mark: u64,
    waits: HashMap<u64, tools::Wait>,
    next_token: u64,
    /// Why the last start failed (for agents and other modules).
    last_error: Option<String>,
    /// Watched expressions (the Variables panel's top).
    watches: watches::Watches,
    /// A file is open in the editor (seen each frame by the toolbar): the
    /// breakpoint commands need one, and are greyed in the Run menu without.
    file_open: bool,
}

impl Default for Debug {
    fn default() -> Self {
        Debug {
            dbg: Debugger::default(),
            cfg_edit: Default::default(),
            bp_popup: None,
            show_bp_list: false,
            readiness: Default::default(),
            hotswap: Default::default(),
            ev: Default::default(),
            resume_mark: 0,
            waits: HashMap::new(),
            next_token: 0,
            watches: Default::default(),
            last_error: None,
            file_open: false,
        }
    }
}

pub use crate::module::services::debug::DebugEvents;

/// Repaint the window when a session has news (from its threads).
fn notifier(host: &dyn Host) -> impl Fn() + Send + Sync + Clone + 'static {
    let c = host.ctx().clone();
    move || c.request_repaint()
}

/// The file of the active tab.
fn current_file(host: &dyn Host) -> Option<PathBuf> {
    host.tab_path(host.active_tab()?)
}

impl Debug {
    /// The breakpoints and the execution line of a file.
    pub(super) fn decor_for(&self, path: &Path) -> Decor {
        Decor {
            breakpoints: self.dbg.bps.iter().filter(|b| b.path == path).map(|b| b.look()).collect(),
            exec_line: self.dbg.exec.as_ref().filter(|(p, _)| p == path).map(|(_, l)| *l),
            ..Default::default()
        }
    }

    /// A project was opened: its configurations, breakpoints and the one selected last.
    pub(super) fn project_opened(&mut self, root: &Path, host: &mut dyn Host) {
        self.dbg.load_workspace(root);
        self.dbg.load_breakpoints(root);
        for e in self.dbg.config_errors.clone() {
            host.log(&format!("[debug] {e}"));
        }
    }
}

impl Module for Debug {
    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "Debug: one debugger for every language and script — Run/Debug Configurations, breakpoints in the gutter, the Debug window, inline values, hot swap and probe events."
    }

    fn requires(&self) -> Vec<&'static str> {
        // Programs' output goes to the Run window.
        vec!["run"]
    }

    fn services(&self) -> Vec<&'static str> {
        vec!["debug"]
    }

    fn serve(&mut self, call: &str, a: &J, host: &mut dyn Host) -> Option<Result<J, String>> {
        Some(match call {
            // Start a configuration (a launch.json object), added or replacing the one of its name.
            "debug.start" => {
                let i = self.dbg.select_or_add(a.clone());
                self.start_for_call(i, host).map(|n| json!(n))
            }
            "debug.configs" => Ok(json!(self.dbg.configs.iter().map(|c| c.raw.clone()).collect::<Vec<_>>())),
            // The editor's value tooltip: a variable of the paused frame, by name.
            "debug.hover" => {
                let name = a["name"].as_str().unwrap_or("");
                if self.dbg.state != controller::State::Paused || name.is_empty() {
                    return Some(Err("not paused".into()));
                }
                let roots = &self.dbg.vars.roots;
                // Locals and parameters, then `this`'s fields when they were loaded.
                let found = roots.iter().find(|(_, v)| v.name == name).map(|(_, v)| v.clone()).or_else(|| {
                    let this = roots.iter().find(|(_, v)| v.name == "this")?.0;
                    self.dbg.vars.children.get(&this)?.as_ref()?.iter().find(|(_, v)| v.name == name).map(|(_, v)| v.clone())
                });
                match found {
                    Some(v) => Ok(json!({ "name": v.name, "value": v.value, "type": v.type_name })),
                    None => Err(format!("no variable {name} in this frame")),
                }
            }
            // A probe's events kept now: {total, first, events}.
            "debug.events" => {
                let probe = a["probe"].as_str().unwrap_or("");
                Ok(DebugEvents {
                    total: self.dbg.events_total,
                    first: self.dbg.events_total - self.dbg.events.len() as u64,
                    events: self.dbg.events.iter().filter(|e| probe.is_empty() || e["probe"] == probe).cloned().collect(),
                }
                .to_json())
            }
            "debug.state" => Ok(self.state_json()),
            "debug.active" => Ok(json!(self.dbg.is_active())),
            "debug.stop" => {
                self.dbg.stop();
                Ok(J::Null)
            }
            "debug.toggle_breakpoint" => match (a["path"].as_str(), a["line"].as_u64()) {
                (Some(p), Some(l)) => {
                    self.dbg.toggle_breakpoint(Path::new(p), l as usize);
                    Ok(J::Null)
                }
                _ => Err("give path and line (0-based)".into()),
            },
            // The JVM at host:port (a task printed its JDWP port).
            "debug.attach" => match (a["host"].as_str(), a["port"].as_u64()) {
                (Some(h), Some(p)) => {
                    self.start_attach(host, h, p as u16);
                    Ok(J::Null)
                }
                _ => Err("give host and port".into()),
            },
            // Start the configuration named `name` (kernway --debug NAME).
            "debug.start_named" => {
                let name = a["name"].as_str().unwrap_or("");
                match self.dbg.select_by_name(name) {
                    Some(i) => self.start_for_call(i, host).map(|n| json!(n)),
                    None => Err(format!("No debug configuration named \"{name}\"")),
                }
            }
            "debug.configurations_dialog" => {
                self.cfg_edit.open = true;
                if let Some(n) = a["name"].as_str()
                    && let Some(i) = self.dbg.configs.iter().position(|c| !n.is_empty() && c.name().contains(n))
                {
                    self.cfg_edit.selected = i;
                }
                Ok(J::Null)
            }
            _ => return None,
        })
    }

    fn commands(&self) -> Vec<Command> {
        // The debugger's actions, in the Run menu with their keys (IntelliJ's keymap).
        let mut v: Vec<Command> = Act::ALL
            .iter()
            .map(|a| {
                let mut c = Command::new("debug_action", json!({ "action": a.id() }), a.label()).menu(Menu::Run).enabled(self.can_now(*a));
                if let Some(i) = a.icon() {
                    c = c.icon(i);
                }
                if let Some((m, k)) = a.key() {
                    c = c.keys(m, k);
                }
                c
            })
            .collect();
        v.push(Command::new("debug_configurations_dialog", json!({}), "Edit Configurations…").menu(Menu::Run));
        v.push(Command::new("debug_hotswap", json!({}), "Reload Changed Classes (HotSwap)").menu(Menu::Run).enabled(self.dbg.is_active()));
        v.push(Command::new("debug_breakpoints_enable", json!({ "enabled": true }), "Enable All Breakpoints").menu(Menu::Run).submenu("Breakpoints"));
        v.push(Command::new("debug_breakpoints_enable", json!({ "enabled": false }), "Disable All Breakpoints").menu(Menu::Run).submenu("Breakpoints"));
        v.push(Command::new("debug_breakpoints_clear", json!({}), "Remove All Breakpoints").menu(Menu::Run).submenu("Breakpoints"));
        v.push(Command::new("debug_configurations_dialog", json!({}), "Start Debugging").menu(Menu::Welcome));
        v
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.file_open = host.active_tab().is_some();
        self.run_widget(ui, host);
    }

    fn status_items(&self, _host: &dyn Host) -> Vec<StatusItem> {
        let d = &self.dbg;
        let text = match d.state {
            DbgState::Detached => return vec![],
            DbgState::Connecting => format!("Starting {}…", d.session_name),
            DbgState::Running => format!("Debugging: {}", d.session_name),
            DbgState::Paused => format!("Paused: {} ({})", d.reason, d.thread),
        };
        vec![StatusItem { text, icon: Some(Icon::Debug), tip: "The debug session — click for the Debug window".into(), command: Some(Command::new("debug_show", json!({}), "Debug")) }]
    }

    fn tree_marks(&self, host: &dyn Host) -> Vec<(PathBuf, String)> {
        self.tree_marks(host).into_iter().flat_map(|(p, why)| why.into_iter().map(move |w| (p.clone(), w))).collect()
    }

    fn decorations(&mut self, tab: TabId, host: &mut dyn Host) -> Decor {
        let Some(path) = host.tab_path(tab) else { return Decor::default() };
        let mut d = self.decor_for(&path);
        d.hints = self.inline_value_hints(host, tab);
        d
    }

    fn gutter_event(&mut self, tab: TabId, e: GutterEvent, host: &mut dyn Host) {
        let Some(path) = host.tab_path(tab) else {
            host.set_status("Save the file before setting breakpoints");
            return;
        };
        match e {
            GutterEvent::Toggle(line) => self.dbg.toggle_breakpoint(&path, line),
            GutterEvent::ToggleEnabled(line) => {
                if let Some(id) = self.dbg.breakpoint_at(&path, line).map(|b| b.id) {
                    self.dbg.toggle_enabled(id);
                }
            }
            GutterEvent::Edit { line, at } => {
                let id = self.dbg.add_breakpoint(&path, line);
                self.open_bp_popup(host, id, at);
            }
        }
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![
            ToolWindow { id: ID, side: Side::Bottom, icon: Icon::Debug, tip: "Debug".into(), order: 10 },
            ToolWindow { id: "debug-events", side: Side::Bottom, icon: Icon::Events, tip: "Events (SQL, HTTP… captured by probes)".into(), order: 20 },
        ]
    }

    fn tool_window_actions(&mut self, id: &str, ui: &mut egui::Ui, _host: &mut dyn Host) {
        if id != ID {
            self.agent_work_actions(ui);
        }
    }

    fn tool_window_ui(&mut self, id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        if id == ID {
            self.debug_window(host, ui);
        } else {
            self.events_window(host, ui);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.bp_popup_ui(host, ctx);
        self.config_window(host, ctx);
    }

    fn on_event(&mut self, event: &Event, host: &mut dyn Host) {
        match event {
            Event::ProjectOpened(root) => self.project_opened(root, host),
            Event::FileSaved(p) => self.settings_saved(host, p),
            Event::Quitting => {
                if self.dbg.is_active() {
                    self.dbg.stop_all();
                }
            }
            _ => {}
        }
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.poll_debugger(host);
        self.watches_poll();
        self.hotswap_poll(host);
    }

    fn save_state(&self, _project: &Path) -> Option<J> {
        let watches: Vec<&str> = self.watches.list.iter().map(|w| w.expr.as_str()).collect();
        Some(json!({ "selectedConfiguration": self.dbg.selected_config().map(|c| c.name().to_string()), "watches": watches }))
    }

    fn restore_state(&mut self, state: &J, _project: &Path, _host: &mut dyn Host) {
        self.watches.list.clear();
        for w in state["watches"].as_array().into_iter().flatten().filter_map(|w| w.as_str()) {
            self.watch_add(w);
        }
        if let Some(name) = state["selectedConfiguration"].as_str()
            && let Some(i) = self.dbg.configs.iter().position(|c| c.name() == name)
        {
            self.dbg.selected = i;
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        tools::list()
    }

    fn mcp_call(&mut self, tool: &str, args: &J, host: &mut dyn Host) -> Option<McpReply> {
        if !tool.starts_with("debug_") {
            return None;
        }
        Some(self.call(tool, args, host).unwrap_or_else(|e| McpReply::Done(Err(e))))
    }

    fn mcp_wait(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        let w = self.waits.remove(&token)?;
        let r = self.wait(&w);
        if r.is_none() {
            self.waits.insert(token, w);
        }
        r
    }

    fn mcp_timeout(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        let w = self.waits.remove(&token)?;
        Some(self.timeout(&w))
    }

    fn probe(&mut self, query: &str, _args: &J, host: &mut dyn Host) -> Option<J> {
        Some(match query {
            "breakpoints" => json!(self.dbg.bps.iter().map(|b| json!([b.path, b.line])).collect::<Vec<_>>()),
            "exec" => json!(self.dbg.exec),
            "events" => json!([format!("{:?}", self.dbg.state), self.dbg.events.iter().cloned().collect::<Vec<_>>()]),
            "config" => self.dbg.selected_config().map(|c| c.raw.clone()).unwrap_or(J::Null),
            "ready" => match self.readiness_checked(host) {
                Some(()) => json!([!self.readiness_issues(host).iter().any(|i| i.error), self.readiness_issues(host).iter().map(|i| i.message.clone()).collect::<Vec<_>>()]),
                None => J::Null,
            },
            "inline" => {
                let tab = host.active_tab()?;
                json!(self.inline_value_hints(host, tab).into_iter().map(|h| json!([h.line, h.text])).collect::<Vec<_>>())
            }
            "hotswap" => match self.hotswap_for_test(host) {
                Some(Ok(s)) => json!({ "ok": s }),
                Some(Err(e)) => json!({ "err": e }),
                None => J::Null,
            },
            "hotswap_start" => {
                self.hotswap_start_for_test(host);
                J::Null
            }
            _ => return None,
        })
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
