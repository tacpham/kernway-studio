//! Starting a session, its events every frame, and the debugger's actions
//! (the same for the toolbar, the Run menu, the keys and agents).

use super::{Debug, keys::Act};
use crate::dap::session::Command;
use crate::chrome::{self, Icon};
use super::controller::{self as dbgr, State as DbgState};
use crate::module::Host;
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};

impl Debug {
    // ---------------- debugger ----------------

    /// Start the debug configuration at `idx` (like IntelliJ's Debug button).
    pub(super) fn start_debug(&mut self, host: &mut dyn Host, idx: usize) {
        // A shell script simulated on a Remote Host: the simulator needs its login.
        if let Some(c) = self.dbg.configs.get(idx).filter(|c| c.raw["type"] == "shell")
            && let Err(why) = crate::shellsim::target::check_place(c.raw["target"].as_str().unwrap_or("local"))
        {
            host.set_status(&why);
            self.last_error = Some(why);
            return;
        }
        // Problems found before starting: say why, show the configuration.
        if let Some(why) = self.debug_blocked(host, idx) {
            let name = self.dbg.configs.get(idx).map(|c| c.name().to_string()).unwrap_or_default();
            host.set_status(&(format!("Cannot debug '{name}': {}", why.lines().next().unwrap_or(""))));
            host.log(&format!("[debug] cannot start \"{name}\":\n{why}"));
            self.dbg.selected = idx;
            self.cfg_edit.open = true;
            self.last_error = Some(format!("Cannot debug '{name}': {}", why.lines().next().unwrap_or("")));
            return;
        }
        host.save_all("before debugging");
        let ws = host.project_root();
        let file = super::current_file(host);
        let notify = super::notifier(host);
        match self.dbg.start(idx, ws, file, notify) {
            Ok(()) => {
                host.show_tool_window(super::ID);
                let name = self.dbg.session_name.clone();
                host.log(&format!("[debug] starting \"{name}\""));
            }
            Err(e) => {
                host.set_status(&e);
                host.log(&format!("[debug] {e}"));
                self.last_error = Some(e);
                host.show_tool_window("run");
            }
        }
    }

    pub(super) fn start_attach(&mut self, host: &mut dyn Host, addr: &str, port: u16) {
        let i = self.dbg.select_java_attach(addr, port);
        self.start_debug(host, i);
    }

    pub(super) fn poll_debugger(&mut self, host: &mut dyn Host) {
        for e in self.dbg.poll() {
            match e {
                dbgr::Event::Output { stream, text } => {
                    let st = match stream {
                        crate::console::Stream::Out => "out",
                        crate::console::Stream::Err => "err",
                        crate::console::Stream::Info => "info",
                    };
                    let _ = host.call("run.log", serde_json::json!({ "stream": st, "text": text }));
                }
                dbgr::Event::Status(s) => host.set_status(&s),
                dbgr::Event::Navigate { path, line } => {
                    if let Some(t) = host.open_file_at(&path, line)
                        && let Some(p) = host.tab_path(t)
                    {
                        self.dbg.exec = Some((p, line));
                    }
                }
                dbgr::Event::Focus => {
                    host.show_tool_window(super::ID);
                    host.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
        }
    }

    /// Whether a debugger action can run now (toolbar, menu and keys alike).
    pub(super) fn debug_can(&self, host: &dyn Host, a: Act) -> bool {
        let paused = self.dbg.state == DbgState::Paused;
        let in_file = super::current_file(host).is_some();
        match a {
            Act::Debug => self.dbg.state == DbgState::Detached,
            Act::Resume | Act::StepOver | Act::StepInto | Act::StepOut => paused,
            Act::Pause => self.dbg.state == DbgState::Running,
            Act::Stop => self.dbg.is_active(),
            Act::RunToCursor => paused && in_file,
            Act::ToggleBreakpoint => in_file,
            // No file open: it shows the breakpoints list (debug_do).
            Act::EditBreakpoint => true,
        }
    }

    /// Run a debugger action (toolbar, menu and keys alike).
    pub(super) fn debug_do(&mut self, host: &mut dyn Host, a: Act) {
        let line = host.active_tab().and_then(|t| host.tab_caret(t)).map(|c| c.0);
        match a {
            Act::Debug => self.quick_attach(host),
            Act::Resume => self.dbg.cmd(Command::Continue),
            Act::Pause => self.dbg.cmd(Command::Pause),
            Act::Stop => self.dbg.stop(),
            Act::StepOver => self.dbg.cmd(Command::StepOver),
            Act::StepInto => self.dbg.cmd(Command::StepInto),
            Act::StepOut => self.dbg.cmd(Command::StepOut),
            Act::RunToCursor => {
                if let (Some(p), Some(l)) = (super::current_file(host), line) {
                    self.dbg.run_to_cursor(&p, l);
                }
            }
            Act::ToggleBreakpoint => {
                if let (Some(t), Some(l)) = (host.active_tab(), line) {
                    self.toggle_breakpoint(host, t, l);
                }
            }
            // IntelliJ: on a breakpoint, its properties; elsewhere, the list of all.
            Act::EditBreakpoint => {
                // No file open: the breakpoints list (it used to do nothing).
                let (Some(p), Some(l)) = (super::current_file(host), line) else {
                    host.show_tool_window(super::ID);
                    self.show_bp_list = true;
                    return;
                };
                if self.dbg.breakpoint_at(&p, l).is_some() {
                    let at = host.ctx().input(|i| i.pointer.hover_pos()).unwrap_or(egui::pos2(240.0, 160.0));
                    if let Some(t) = host.active_tab() {
                        self.edit_breakpoint(host, t, l, at);
                    }
                } else {
                    host.show_tool_window(super::ID);
                    self.show_bp_list = true;
                }
            }
        }
    }

    /// A Debug toolbar button for `a`: its icon, name and shortcut.
    pub(super) fn debug_button(&mut self, host: &mut dyn Host, ui: &mut egui::Ui, a: Act) {
        let Some(icon) = a.icon() else { return };
        let tip = if a == Act::Debug { a.tip_for(&format!("Debug '{}'", self.dbg.selected_config().map(|c| c.name().to_string()).unwrap_or_default())) } else { a.tip() };
        let on = self.debug_can(host, a);
        if chrome::icon_button(ui, icon, &tip, on).clicked() && on {
            self.debug_do(host, a);
        }
    }

    /// Debug the selected configuration (IntelliJ's Debug button / ⌃D).
    pub(super) fn quick_attach(&mut self, host: &mut dyn Host) {
        if self.dbg.configs.is_empty() {
            self.cfg_edit.open = true;
        } else {
            self.start_debug(host, self.dbg.selected);
        }
    }


    /// Whether an action can run now, without the editor (menus, keys): the
    /// ones on the caret's line are checked when they run.
    pub(super) fn can_now(&self, a: Act) -> bool {
        let paused = self.dbg.state == DbgState::Paused;
        match a {
            Act::Debug => self.dbg.state == DbgState::Detached,
            Act::Resume | Act::StepOver | Act::StepInto | Act::StepOut => paused,
            Act::Pause => self.dbg.state == DbgState::Running,
            Act::Stop => self.dbg.is_active(),
            Act::RunToCursor => paused && self.file_open,
            // Toggling needs a line of an open file; the breakpoints list
            // (Edit / View Breakpoints) does not.
            Act::ToggleBreakpoint => self.file_open,
            Act::EditBreakpoint => true,
        }
    }

    /// The main toolbar's run widget (IntelliJ): Stop, Debug, what stops the
    /// selected configuration, and the configuration picker.
    pub(super) fn run_widget(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = palette();
        let task = host.call("run.running", serde_json::json!({})).ok().and_then(|v| v.as_bool()).unwrap_or(false);
        let active = self.dbg.is_active() || task;
        // Nothing to run without a project or a file (IntelliJ's welcome has no run widget).
        if host.project_root().is_none() && host.active_tab().is_none() && !active {
            return;
        }
        if chrome::icon_button(ui, Icon::Stop, "Stop", active).clicked() {
            if self.dbg.is_active() {
                self.dbg.stop();
            } else {
                let _ = host.call("run.stop", serde_json::json!({}));
            }
        }
        let issues = self.debug_issues(host);
        let errors: Vec<&crate::dap::form::Issue> = issues.iter().filter(|i| i.error).collect();
        let can_debug = self.dbg.state == DbgState::Detached && errors.is_empty();
        let cfg_name = self.dbg.selected_config().map(|c| c.name().to_string()).unwrap_or_else(|| "Add Configuration…".into());
        let tip = if errors.is_empty() { Act::Debug.tip_for(&format!("Debug '{cfg_name}'")) } else { format!("Cannot debug '{cfg_name}'") };
        if chrome::icon_button(ui, Icon::Debug, &tip, can_debug).clicked() {
            self.quick_attach(host);
        }
        // What stops it (red), or what will happen first (a download).
        if !errors.is_empty() {
            let red = Color32::from_rgb(0xE0, 0x55, 0x55);
            let r = chrome::icon_button_colored(ui, Icon::Warning, red, "Debug problems").on_hover_ui(|ui| {
                ui.set_max_width(460.0);
                ui.label(RichText::new(format!("Cannot debug '{cfg_name}'")).color(red).strong());
                chrome::bullets(ui, errors.iter().map(|i| i.message.as_str()), ui.visuals().text_color());
                ui.label(RichText::new("Click to open the configuration.").weak());
            });
            if r.clicked() {
                self.cfg_edit.open = true;
            }
        } else if let Some(w) = issues.iter().find(|i| !i.error && i.message.contains("will be")) {
            chrome::icon(ui, Icon::Download, pal.muted, 14.0, "Will download").on_hover_text(w.message.clone());
        }
        // Run/Debug configuration selector (IntelliJ's run widget).
        let kind = self.dbg.selected_config().map(|c| c.kind().to_string()).unwrap_or_default();
        let wr = chrome::toolbar_widget(
            ui,
            "Run/Debug Configurations",
            |p, r| {
                let badge = match kind.as_str() {
                    "java" | "jdwp" | "kotlin" => "x.java",
                    "coreclr" | "dotnet" | "csharp" | "netcoredbg" => "x.cs",
                    "python" | "debugpy" => "x.py",
                    "go" => "x.go",
                    "lldb" | "lldb-dap" | "codelldb" | "rust" => "x.rs",
                    "cpp" | "c" => "x.cpp",
                    "swift" => "x.swift",
                    _ => "",
                };
                if badge.is_empty() { chrome::paint(p, r, Icon::Plug, pal.muted) } else { chrome::file_badge(p, r.shrink(1.0), badge) }
            },
            &cfg_name,
        )
        .on_hover_text("Run/Debug Configurations");
        egui::Popup::menu(&wr).show(|ui| {
            let mut pick = None;
            for (i, c) in self.dbg.configs.iter().enumerate() {
                if ui.selectable_label(i == self.dbg.selected, c.name()).clicked() {
                    pick = Some(i);
                }
            }
            if let Some(i) = pick {
                self.dbg.selected = i;
            }
            ui.separator();
            if crate::menu_items::text_item(ui, "Edit Configurations…", true) {
                self.cfg_edit.open = true;
            }
        });
    }
}
