//! The terminal module: a shell on this computer (zsh / bash / PowerShell…)
//! in a tool window at the bottom, as IntelliJ's Terminal.
//!
//! * Several sessions, as tabs in the window (+ for a new one); each starts in
//!   the project's folder, or the folder chosen with Open in Terminal on the
//!   Project tree's right-click menu.
//! * The screen is [`crate::terminal::TermView`] (alacritty's VT state, the
//!   editor font), the shell runs in a pseudo-terminal ([`crate::pty`]).
//! * While it has the keyboard, the Ctrl keys are the shell's (⌃D, ⌃C…).
//! * MCP: `terminal_state`, `terminal_show`, `terminal_open`, `terminal_send`
//!   (types a command: asks the person first), `terminal_screen`, `terminal_close`.

use crate::chrome::Icon;
use crate::module::{Command, ContextAt, Host, McpReply, McpTool, Menu, Module, Risk, Side, ToolWindow};
use crate::pty;
use crate::terminal::TermView;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};

const ID: &str = "terminal";

struct Session {
    id: u64,
    name: String,
    view: TermView,
    /// None: the shell could not start (`error` says why).
    shell: Option<pty::Session>,
    error: Option<String>,
    cwd: PathBuf,
    /// The shell exited (with its code, when it had one).
    exit: Option<Option<i32>>,
}

#[derive(Default)]
pub struct Terminal {
    sessions: Vec<Session>,
    active: usize,
    next: u64,
}

impl Terminal {
    /// A new session in `cwd` (the project's folder, else the home folder), shown.
    fn open(&mut self, cwd: Option<PathBuf>, host: &mut dyn Host) -> u64 {
        let cwd = cwd
            .or_else(|| host.project_root())
            .or_else(|| std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("."));
        self.next += 1;
        let id = self.next;
        let taken = |n: &str| self.sessions.iter().any(|s| s.name == n);
        let base = cwd.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Local".into());
        let mut name = base.clone();
        let mut k = 2;
        while taken(&name) {
            name = format!("{base} ({k})");
            k += 1;
        }
        let ctx = host.ctx().clone();
        let (shell, error) = match pty::Session::start(pty::default_shell(), &cwd, 100, 30, move || ctx.request_repaint()) {
            Ok(s) => (Some(s), None),
            Err(e) => (None, Some(e)),
        };
        self.sessions.push(Session { id, name, view: TermView::new(100, 30), shell, error, cwd, exit: None });
        self.active = self.sessions.len() - 1;
        host.show_tool_window(ID);
        id
    }

    fn index(&self, id: Option<u64>) -> Result<usize, String> {
        match id {
            Some(id) => self.sessions.iter().position(|s| s.id == id).ok_or_else(|| format!("no terminal session {id}")),
            None if self.sessions.is_empty() => Err("no terminal is open (terminal_open)".into()),
            None => Ok(self.active.min(self.sessions.len() - 1)),
        }
    }

    fn close(&mut self, i: usize) {
        // Dropping the session hangs the shell up.
        self.sessions.remove(i);
        if self.active >= self.sessions.len() {
            self.active = self.sessions.len().saturating_sub(1);
        }
    }

    fn session_json(s: &Session) -> J {
        json!({
            "id": s.id, "name": s.name, "cwd": s.cwd,
            "shell": s.shell.as_ref().map(|p| p.shell.clone()),
            "running": s.shell.is_some() && s.exit.is_none(),
            "exit_code": s.exit.flatten(),
            "error": s.error,
            "title": s.view.title,
        })
    }

    fn window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = crate::theme::palette();
        let mut close = None;
        let mut new = false;
        let mut switched = false;
        ui.horizontal(|ui| {
            // × and + as tall as a tab's text line, so they sit level with it
            // (a 26 pt toolbar button stood lower than the 18 pt tab).
            let h = ui.spacing().interact_size.y;
            for (i, s) in self.sessions.iter().enumerate() {
                let label = match &s.view.title {
                    Some(t) if !t.is_empty() => format!("{} — {}", s.name, crate::shellsim::core::clip(t, 30)),
                    _ => s.name.clone(),
                };
                if ui.selectable_label(i == self.active, label).on_hover_text(s.cwd.display().to_string()).clicked() {
                    self.active = i;
                    switched = true;
                }
                if crate::chrome::icon_button_sized(ui, Icon::Close, &format!("Close {}", s.name), true, false, h).clicked() {
                    close = Some(i);
                }
                ui.add_space(6.0);
            }
            if crate::chrome::icon_button_sized(ui, Icon::Plus, "New Terminal", true, false, h).clicked() {
                new = true;
            }
        });
        if let Some(i) = close {
            self.close(i);
        }
        if new {
            self.open(None, host);
        }
        if switched && let Some(s) = self.sessions.get_mut(self.active) {
            s.view.want_focus = true;
        }
        let Some(s) = self.sessions.get_mut(self.active) else {
            ui.add_space(8.0);
            ui.label(RichText::new("No terminal open — + starts a shell in the project's folder.").color(pal.muted));
            return;
        };
        if let Some(e) = &s.error {
            ui.label(RichText::new(e).color(pal.danger));
            return;
        }
        let font = host.editor_font_size();
        let out = s.view.show(ui, egui::Id::NULL.with(("local-terminal", s.id)), font);
        if s.view.focused {
            host.claim_keyboard();
        }
        if let Some(sh) = &s.shell {
            if let Some(size) = out.resized {
                sh.resize(size.cols, size.rows);
            }
            if !out.input.is_empty() && s.exit.is_none() {
                let _ = sh.write(&out.input);
            }
        }
        if let Some(text) = out.copied {
            ui.ctx().copy_text(text);
        }
    }
}

impl Module for Terminal {
    /// The project closes: its shells (opened in its folders) end with it. So do
    /// they all when kernway quits (no project may have been open).
    fn on_event(&mut self, event: &crate::module::Event, _host: &mut dyn Host) {
        if let crate::module::Event::ProjectClosing(_) | crate::module::Event::Quitting = event {
            self.sessions.clear();
            self.active = 0;
        }
    }

    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "Terminal: shells on this computer (zsh, bash, PowerShell…) in a tool window at the bottom, several sessions, opened in the project's folder or any folder of it."
    }

    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("terminal_show", json!({}), "Terminal").icon(Icon::Prompt).keys(egui::Modifiers::ALT, egui::Key::F12).menu(Menu::View),
            Command::new("terminal_open", json!({}), "New Terminal").icon(Icon::Prompt).menu(Menu::View),
        ]
    }

    fn context_menu(&self, at: &ContextAt, _host: &dyn Host) -> Vec<Command> {
        let ContextAt::File { path, is_dir } = at else { return vec![] };
        let dir = if *is_dir { path.clone() } else { path.parent().map(Path::to_path_buf).unwrap_or_else(|| path.clone()) };
        vec![Command::new("terminal_open", json!({ "cwd": dir }), "Open in Terminal").icon(Icon::Prompt)]
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![ToolWindow { id: ID, side: Side::Bottom, icon: Icon::Prompt, tip: "Terminal — a shell on this computer".into(), order: 5 }]
    }

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.window(ui, host);
    }

    fn tool_window_opened(&mut self, _id: &str, host: &mut dyn Host) {
        if self.sessions.is_empty() {
            self.open(None, host);
        } else if let Some(s) = self.sessions.get_mut(self.active) {
            // ⌥F12 again: typing goes to the terminal, as in IntelliJ.
            s.view.want_focus = true;
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let session = json!({ "type": "integer", "description": "a session id (terminal_state); default: the one shown" });
        vec![
            McpTool {
                name: "terminal_state",
                group: "terminal",
                risk: Risk::Read,
                screen: false,
                description: "The local terminals: each session's id, name, folder, shell, whether it still runs (exit code once it ended) and the title the program set; which one is shown.",
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: "terminal_show",
                group: "terminal",
                risk: Risk::Read,
                screen: true,
                description: "Show the Terminal tool window (a shell starts in the project's folder if none is open).",
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: "terminal_open",
                group: "terminal",
                risk: Risk::Edit,
                screen: true,
                description: "Start a new shell session (the user's shell: zsh, bash, PowerShell…) in `cwd` (default: the project's folder) and show it. Returns its id.",
                params: json!({ "type": "object", "properties": { "cwd": { "type": "string" } }, "required": [] }),
            },
            McpTool {
                name: "terminal_send",
                group: "terminal",
                risk: Risk::Run,
                screen: false,
                description: "Type `text` into a terminal session, then Enter (unless enter=false): it runs as if the person typed it. Read the result with terminal_screen. Prefer run tools (build, docker_compose…) when one fits.",
                params: json!({ "type": "object", "properties": { "session": session, "text": { "type": "string" }, "enter": { "type": "boolean", "description": "default true" } }, "required": ["text"] }),
            },
            McpTool {
                name: "terminal_screen",
                group: "terminal",
                risk: Risk::Read,
                screen: false,
                description: "The text on a terminal session's screen now (what the person sees), with the cursor's row and column.",
                params: json!({ "type": "object", "properties": { "session": session }, "required": [] }),
            },
            McpTool {
                name: "terminal_close",
                group: "terminal",
                risk: Risk::Edit,
                screen: false,
                description: "Close a terminal session (its shell is hung up, as closing a terminal window does).",
                params: json!({ "type": "object", "properties": { "session": session }, "required": ["session"] }),
            },
        ]
    }

    fn services(&self) -> Vec<&'static str> {
        vec!["terminal"]
    }

    /// `terminal.run {cwd, command}`: a new terminal session in `cwd` with
    /// `command` typed into its shell (the core starts Claude Code there).
    /// It stays a normal terminal: the person sees it and can type into it.
    fn serve(&mut self, call: &str, args: &J, host: &mut dyn Host) -> Option<Result<J, String>> {
        if call != "terminal.run" {
            return None;
        }
        let Some(command) = args["command"].as_str() else { return Some(Err("`command` is needed".into())) };
        let cwd = args["cwd"].as_str().map(PathBuf::from);
        let id = self.open(cwd, host);
        let Some(i) = self.index(Some(id)).ok() else { return Some(Err("the terminal could not start".into())) };
        let s = &self.sessions[i];
        let Some(sh) = s.shell.as_ref() else { return Some(Err(s.error.clone().unwrap_or_else(|| "no shell".into()))) };
        // The shell reads it once it is up (the terminal's input is buffered).
        let mut bytes = command.as_bytes().to_vec();
        bytes.push(b'\r');
        Some(sh.write(&bytes).map(|_| json!({ "session": id })))
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let sid = a["session"].as_u64();
        let r = match tool {
            "terminal_state" => Ok(json!({
                "sessions": self.sessions.iter().map(Self::session_json).collect::<Vec<_>>(),
                "shown": self.sessions.get(self.active).map(|s| s.id),
                "window": host.tool_window_open(ID),
            })),
            "terminal_show" => {
                host.show_tool_window(ID);
                if self.sessions.is_empty() {
                    self.open(None, host);
                }
                Ok(json!({ "shown": "Terminal" }))
            }
            "terminal_open" => {
                let cwd = a["cwd"].as_str().map(PathBuf::from).map(|p| if p.is_absolute() { p } else { host.project_root().map(|r| r.join(&p)).unwrap_or(p) });
                match cwd {
                    Some(d) if !d.is_dir() => Err(format!("no folder {}", d.display())),
                    cwd => {
                        let id = self.open(cwd, host);
                        let i = self.index(Some(id)).unwrap_or(0);
                        Ok(Self::session_json(&self.sessions[i]))
                    }
                }
            }
            "terminal_send" => self.index(sid).and_then(|i| {
                let s = &self.sessions[i];
                let sh = s.shell.as_ref().ok_or_else(|| s.error.clone().unwrap_or_default())?;
                if s.exit.is_some() {
                    return Err("its shell has exited".into());
                }
                let mut bytes = a["text"].as_str().ok_or("`text` is needed")?.as_bytes().to_vec();
                if a["enter"].as_bool() != Some(false) {
                    bytes.push(b'\r');
                }
                sh.write(&bytes)?;
                Ok(json!({ "sent": s.id, "hint": "terminal_screen shows what it printed" }))
            }),
            "terminal_screen" => self.index(sid).map(|i| {
                let s = &self.sessions[i];
                let (row, col) = s.view.cursor();
                json!({ "session": s.id, "screen": s.view.screen_text(), "cursor": { "row": row, "column": col }, "running": s.exit.is_none() && s.shell.is_some() })
            }),
            "terminal_close" => self.index(sid).map(|i| {
                let id = self.sessions[i].id;
                self.close(i);
                json!({ "closed": id })
            }),
            _ => return None,
        };
        Some(McpReply::Done(r))
    }

    fn poll(&mut self, _host: &mut dyn Host) {
        for s in &mut self.sessions {
            let Some(sh) = s.shell.as_mut() else { continue };
            let bytes = sh.read();
            if !bytes.is_empty() {
                s.view.feed(&bytes);
            }
            if s.exit.is_none()
                && let Some(code) = sh.exited()
            {
                // Whatever it printed last, then say so (as IntelliJ / Terminal.app do).
                let rest = sh.read();
                s.view.feed(&rest);
                s.exit = Some(code);
                let how = code.map(|c| format!(" with code {c}")).unwrap_or_default();
                s.view.feed(format!("\r\n[Process completed{how}]\r\n").as_bytes());
            }
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
