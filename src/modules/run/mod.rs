//! Run: shell commands ("tasks") run from the project's folder, and the Run
//! window at the bottom showing their output — and every other module's
//! (the debugger's programs, docker compose, the core's own messages).
//!
//! * One task at a time (a new one stops the one running, its whole process
//!   tree); open files are saved first, so it sees what is in the editor.
//! * Run Task… (Run menu, toolbar, Find Action, "Open in Run Console" on a
//!   folder): a command with presets; it can attach the Java debugger when the
//!   JVM prints its JDWP port.
//! * The console: compact (log columns, exception blocks, folded framework
//!   frames) or raw, filtered by level and text (console.rs).
//!
//! Other modules use it through the `run` service ([`task`], [`result`],
//! `run.log`…); agents through `run_*` tools.

mod console;

use crate::chrome::Icon;
use crate::console::{ConsoleBuf, PRESETS, Stream, Task};
use crate::module::{Command, ContextAt, Host, McpReply, McpTool, Menu, Module, Risk, Side, ToolWindow};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ID: &str = "run";
const TIP: &str = "Run — output of the programs, builds and tests kernway runs (read-only log)";

pub use crate::module::services::run::{TaskEnd, TaskRun};

/// An MCP call answered later.
enum Wait {
    /// The task started at (`from`, `finished`) ended; `build`: list the compiler's problems.
    Task { run: TaskRun, build: bool },
    /// A new console line contains `needle`.
    Line { needle: String, from: u64 },
}

/// The Run Task dialog.
struct Form {
    open: bool,
    command: String,
    auto_attach: bool,
}

pub struct Run {
    buf: Arc<Mutex<ConsoleBuf>>,
    task: Option<Task>,
    /// Tasks that have ended (exited or stopped), and how the last one did.
    finished: u64,
    last_exit: Option<(String, Option<i32>, u64)>,
    form: Form,
    /// Attach the debugger when the task's JVM prints its JDWP port.
    auto_attach: bool,
    /// The console's view: cache of filtered rows, options, right-click menu.
    view: console::View,
    raw: bool,
    min_level: Option<crate::logfmt::Level>,
    filter: String,
    menu: Option<egui::Pos2>,
    waits: HashMap<u64, Wait>,
    next_token: u64,
}

impl Default for Run {
    fn default() -> Self {
        Run {
            buf: Default::default(),
            task: None,
            finished: 0,
            last_exit: None,
            form: Form { open: false, command: PRESETS[0].command.into(), auto_attach: true },
            auto_attach: false,
            view: Default::default(),
            raw: false,
            min_level: None,
            filter: String::new(),
            menu: None,
            waits: HashMap::new(),
            next_token: 0,
        }
    }
}

fn stream_of(s: &str) -> Stream {
    match s {
        "out" => Stream::Out,
        "err" => Stream::Err,
        _ => Stream::Info,
    }
}

impl Run {
    fn push(&self, stream: Stream, line: impl Into<String>) {
        self.buf.lock().unwrap().push(stream, line.into());
    }

    fn total(&self) -> u64 {
        self.buf.lock().unwrap().total
    }

    /// Run `cmd` as the task (replacing a running one), from the project's folder.
    fn start(&mut self, cmd: &str, host: &mut dyn Host) -> Result<(TaskRun, PathBuf), String> {
        // Runs, builds and tests see what is in the editor.
        host.save_all("before running");
        self.stop();
        let cwd = host.project_root().or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| ".".into());
        let ctx = host.ctx().clone();
        let run = TaskRun { from: self.total(), finished: self.finished };
        let t = crate::console::spawn(cmd, &cwd, self.buf.clone(), Arc::new(move || ctx.request_repaint())).map_err(|e| e.to_string())?;
        self.task = Some(t);
        self.buf.lock().unwrap().jdwp_port = None;
        host.show_tool_window(ID);
        Ok((run, cwd))
    }

    fn stop(&mut self) -> bool {
        let Some(mut t) = self.task.take() else { return false };
        crate::console::kill_tree(&mut t.child);
        self.push(Stream::Info, "[task] stopped");
        // It ended too (without an exit code): whoever waits for it gets an answer.
        self.finished += 1;
        self.last_exit = Some((t.command.clone(), None, self.finished));
        true
    }

    /// How the task started at `run` ended: `None` while it runs.
    fn end(&self, run: &TaskRun) -> Option<TaskEnd> {
        let (cmd, code, n) = self.last_exit.as_ref()?;
        if *n <= run.finished {
            return None;
        }
        let buf = self.buf.lock().unwrap();
        let fresh = (buf.total - run.from).min(buf.lines.len() as u64) as usize;
        let output = buf.lines.iter().skip(buf.lines.len() - fresh).map(|(_, l)| l.clone()).collect();
        Some(TaskEnd { command: cmd.clone(), exit_code: *code, output })
    }

    fn state_json(&self) -> J {
        let buf = self.buf.lock().unwrap();
        json!({
            "running": self.task.as_ref().map(|t| &t.command),
            "last_exit": self.last_exit.as_ref().map(|(c, code, _)| json!({ "command": c, "exit_code": code })),
            "lines": buf.lines.len(),
            "total_lines": buf.total,
        })
    }

    fn later(&mut self, w: Wait, a: &J, default_ms: u64) -> McpReply {
        self.next_token += 1;
        self.waits.insert(self.next_token, w);
        McpReply::Later { token: self.next_token, timeout: Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(default_ms)) }
    }

    /// The Run window: its buttons and options, then the console.
    fn window(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            if crate::chrome::icon_button(ui, Icon::Run, "Run Task…", true).clicked() {
                self.form.open = true;
            }
            if crate::chrome::icon_button(ui, Icon::Stop, "Stop", self.task.is_some()).clicked() {
                self.stop();
            }
            if crate::chrome::icon_button(ui, Icon::Trash, "Clear All", true).clicked() {
                self.buf.lock().unwrap().clear();
            }
            ui.separator();
            use crate::logfmt::Level;
            for (lvl, label) in [(None, "All"), (Some(Level::Warn), "Warn+"), (Some(Level::Error), "Errors")] {
                if ui.selectable_label(self.min_level == lvl, label).clicked() {
                    self.min_level = lvl;
                }
            }
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter (service, text, trace id…)").desired_width(220.0));
            ui.checkbox(&mut self.raw, "Raw").on_hover_text("Show lines exactly as printed");
            if let Some(t) = &self.task {
                ui.add_space(8.0);
                ui.label(RichText::new(&t.command).small().color(palette().muted));
            }
        });
        ui.separator();
        self.panel(ui);
    }

    /// Run Task…: a command (presets), from the project's folder.
    fn dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        if !self.form.open {
            return;
        }
        let cwd = host.project_root().map(|p| p.display().to_string()).unwrap_or_else(|| "(home folder)".into());
        let f = &mut self.form;
        let outcome = crate::dialog::show(
            ctx,
            "run-task",
            "Run Task",
            crate::dialog::Size::Small,
            &[("Cancel", crate::dialog::Role::Normal), ("Run", crate::dialog::Role::Primary)],
            &[true, !f.command.trim().is_empty()],
            |_| {},
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    for p in PRESETS {
                        if ui.small_button(p.name).clicked() {
                            f.command = p.command.into();
                        }
                    }
                });
                ui.add_space(6.0);
                ui.add(egui::TextEdit::multiline(&mut f.command).code_editor().desired_rows(4).desired_width(f32::INFINITY));
                ui.label(RichText::new(format!("Working directory: {cwd}")).small().weak());
                ui.add_space(6.0);
                ui.checkbox(&mut f.auto_attach, "Attach the debugger when the JVM prints \"Listening for transport dt_socket\"");
            },
        );
        match outcome {
            crate::dialog::Outcome::Clicked(0) | crate::dialog::Outcome::Closed => self.form.open = false,
            crate::dialog::Outcome::Clicked(1) => {
                let cmd = self.form.command.clone();
                match self.start(&cmd, host) {
                    Ok(_) => {
                        self.auto_attach = self.form.auto_attach;
                        self.form.open = false;
                    }
                    Err(e) => host.set_status(&format!("Run failed: {e}")),
                }
            }
            _ => {}
        }
    }

    fn call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Result<McpReply, String> {
        let done = |v: J| Ok(McpReply::Done(Ok(v)));
        match tool {
            "run_state" => done(self.state_json()),
            "run_show" => {
                host.show_tool_window(ID);
                done(json!({ "shown": ID }))
            }
            "run_task_dialog" => {
                if let Some(dir) = a["cwd"].as_str() {
                    self.form.command = format!("cd \"{dir}\" && ");
                }
                self.form.open = true;
                done(json!({ "shown": "Run Task" }))
            }
            "run_task" => {
                let cmd = a["command"].as_str().ok_or("give command")?;
                let (run, cwd) = self.start(cmd, host)?;
                self.auto_attach = false;
                if a["wait"].as_bool() == Some(true) {
                    return Ok(self.later(Wait::Task { run, build: false }, a, 600_000));
                }
                done(json!({ "started": cmd, "cwd": cwd, "hint": "read the output with run_output (or pass wait=true)" }))
            }
            "run_build" => {
                let root = host.project_root().ok_or("no folder is open")?;
                let info = crate::build::detect(&root);
                let goal = crate::build::Goal::parse(a["goal"].as_str().unwrap_or("build")).ok_or("goal must be build, test or clean")?;
                let module = match a["module"].as_str() {
                    Some(m) => Some(info.module(m).ok_or_else(|| format!("no module `{m}` (modules: {})", info.modules.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")))?),
                    None => None,
                };
                let cmd = crate::build::command(&info, module, goal).ok_or("don't know how to build this project")?;
                let (run, _) = self.start(&cmd, host)?;
                Ok(self.later(Wait::Task { run, build: true }, a, 600_000))
            }
            "run_stop" => done(json!({ "stopped": self.stop() })),
            "run_clear" => {
                self.buf.lock().unwrap().clear();
                done(json!({ "cleared": true }))
            }
            "run_output" => {
                let n = a["lines"].as_u64().unwrap_or(100).clamp(1, 5000) as usize;
                let needle = a["contains"].as_str().unwrap_or("");
                let buf = self.buf.lock().unwrap();
                let lines: Vec<&str> = buf.lines.iter().map(|(_, l)| l.as_str()).filter(|l| needle.is_empty() || l.contains(needle)).collect();
                let tail = lines[lines.len().saturating_sub(n)..].join("\n");
                done(json!({ "text": tail, "total_lines": lines.len() }))
            }
            "run_wait" => {
                let needle = a["contains"].as_str().ok_or("give contains")?.to_string();
                let from = self.total();
                Ok(self.later(Wait::Line { needle, from }, a, 120_000))
            }
            _ => Err(format!("unknown tool {tool}")),
        }
    }
}

impl Module for Run {
    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "Run: shell commands (tasks) from the project's folder and the Run window with their output — and the output of everything else kernway runs."
    }

    fn services(&self) -> Vec<&'static str> {
        vec!["run"]
    }

    fn serve(&mut self, call: &str, a: &J, host: &mut dyn Host) -> Option<Result<J, String>> {
        Some(match call {
            // Run a command as the task: where its output starts.
            "run.task" => match a["command"].as_str() {
                Some(cmd) => self.start(cmd, host).map(|(r, cwd)| {
                    let mut v = r.to_json();
                    v["cwd"] = json!(cwd);
                    v
                }),
                None => Err("give command".into()),
            },
            // How the task started at (from, finished) ended; null while it runs.
            "run.result" => {
                let run = TaskRun::from_json(a);
                Ok(self.end(&run).map(|e| e.to_json()).unwrap_or(J::Null))
            }
            "run.stop" => Ok(json!(self.stop())),
            "run.running" => Ok(json!(self.task.is_some())),
            // Lines for the console: {"lines": [["out" | "err" | "info", text], …]} or {"text"}.
            "run.log" => {
                if let Some(t) = a["text"].as_str() {
                    self.push(stream_of(a["stream"].as_str().unwrap_or("info")), t);
                }
                for l in a["lines"].as_array().into_iter().flatten() {
                    self.push(stream_of(l[0].as_str().unwrap_or("info")), l[1].as_str().unwrap_or(""));
                }
                Ok(J::Null)
            }
            // The JDWP port the task's JVM printed, once, when Run Task… asked to attach.
            "run.jdwp_port" => {
                let port = self.buf.lock().unwrap().jdwp_port.take();
                Ok(match port {
                    Some(p) if self.auto_attach => {
                        self.auto_attach = false;
                        json!(p)
                    }
                    _ => J::Null,
                })
            }
            _ => return None,
        })
    }

    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("run_task_dialog", json!({}), "Run Task…").icon(Icon::Run).menu(Menu::Run),
            // Greyed with nothing running (it used to do nothing, silently).
            Command::new("run_stop", json!({}), "Stop Task").icon(Icon::Stop).menu(Menu::Run).enabled(self.task.is_some()),
        ]
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        // Nothing to run on the welcome screen (IntelliJ's has no run widget either).
        if host.project_root().is_none() && host.active_tab().is_none() && self.task.is_none() {
            return;
        }
        if crate::chrome::icon_button(ui, Icon::Run, "Run Task…", true).clicked() {
            self.form.open = true;
        }
    }

    fn context_menu(&self, at: &ContextAt, _host: &dyn Host) -> Vec<Command> {
        match at {
            ContextAt::File { path, is_dir: true } => vec![Command::new("run_task_dialog", json!({ "cwd": path }), "Open in Run Console").icon(Icon::Terminal)],
            _ => vec![],
        }
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![ToolWindow { id: ID, side: Side::Bottom, icon: Icon::RunWindow, tip: TIP.into(), order: 0 }]
    }

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, _host: &mut dyn Host) {
        self.window(ui);
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.dialog(ctx, host);
    }

    fn poll(&mut self, _host: &mut dyn Host) {
        if let Some(t) = &mut self.task
            && let Ok(Some(st)) = t.child.try_wait()
        {
            let cmd = t.command.clone();
            self.push(Stream::Info, format!("[task] exited: {st}"));
            self.finished += 1;
            self.last_exit = Some((cmd, st.code(), self.finished));
            self.task = None;
        }
    }

    fn on_event(&mut self, event: &crate::module::Event, _host: &mut dyn Host) {
        match event {
            crate::module::Event::Quitting => {
                self.stop();
            }
            // The project closes: its task stops and its output goes, so the
            // next project's Run window starts empty.
            crate::module::Event::ProjectClosing(_) => {
                self.stop();
                self.buf.lock().unwrap().clear();
            }
            _ => {}
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let t = |name, risk, description, params| McpTool { name, group: "run", description, params, risk };
        let obj = |props: J, req: &[&str]| json!({ "type": "object", "properties": props, "required": req });
        vec![
            t("run_state", Risk::Read, "The Run module: the task running (its command), how the last one ended, the console's size.", obj(json!({}), &[])),
            t("run_show", Risk::Read, "Show the Run window (the console) to the user.", obj(json!({}), &[])),
            t("run_task_dialog", Risk::Read, "Open the Run Task dialog for the user (cwd = a folder to start in).", obj(json!({ "cwd": { "type": "string" } }), &[])),
            t("run_task", Risk::Run, "Run a shell command in the project folder (curl, scripts…); output goes to the console. wait=true waits for it to finish and returns exit code + output tail.",
              obj(json!({ "command": { "type": "string" }, "wait": { "type": "boolean" }, "timeout_ms": { "type": "integer" } }), &["command"])),
            t("run_build", Risk::Run,
              "Build the whole project or one module (with the modules it depends on): goal build (compile+package, tests skipped), test or clean. Waits until it finishes and returns success, exit code, compiler problems (file:line: message) and the output tail.",
              obj(json!({ "module": { "type": "string", "description": "module name or path; omit for the whole project" }, "goal": { "type": "string", "enum": ["build", "test", "clean"] },
                          "timeout_ms": { "type": "integer", "description": "default 600000" } }), &[])),
            t("run_stop", Risk::Edit, "Stop the running task (whole process tree).", obj(json!({}), &[])),
            t("run_clear", Risk::Edit, "Clear the console.", obj(json!({}), &[])),
            t("run_output", Risk::Read, "Last lines of the console (program output, debugger messages, task output).",
              obj(json!({ "lines": { "type": "integer", "description": "default 100" }, "contains": { "type": "string", "description": "only lines containing this text" } }), &[])),
            t("run_wait", Risk::Read,
              "Wait until a NEW console line contains a text (e.g. \"Started ShopApplication\", \"BUILD SUCCESS\", \"Exception\"). Returns the line, or times out.",
              obj(json!({ "contains": { "type": "string" }, "timeout_ms": { "type": "integer", "description": "default 120000" } }), &["contains"])),
        ]
    }

    fn mcp_call(&mut self, tool: &str, args: &J, host: &mut dyn Host) -> Option<McpReply> {
        if !tool.starts_with("run_") {
            return None;
        }
        Some(self.call(tool, args, host).unwrap_or_else(|e| McpReply::Done(Err(e))))
    }

    fn mcp_wait(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        let r = match self.waits.get(&token)? {
            Wait::Task { run, build } => self.end(run).map(|end| {
                let mut r = json!({ "command": end.command, "success": end.success(), "exit_code": end.exit_code, "output_tail": end.tail(40) });
                if *build {
                    let problems: Vec<J> = crate::build::parse_problems(&end.output)
                        .into_iter()
                        .take(100)
                        .map(|p| json!({ "file": p.file, "line": p.line, "message": p.message, "error": p.error }))
                        .collect();
                    r["problems"] = json!(problems);
                }
                Ok(r)
            }),
            Wait::Line { needle, from } => {
                let buf = self.buf.lock().unwrap();
                let fresh = (buf.total - from).min(buf.lines.len() as u64) as usize;
                let start = buf.lines.len() - fresh;
                buf.lines.iter().skip(start).find(|(_, l)| l.contains(needle.as_str())).map(|(_, l)| Ok(json!({ "line": l })))
            }
        };
        if r.is_some() {
            self.waits.remove(&token);
        }
        r
    }

    fn probe(&mut self, query: &str, _args: &J, _host: &mut dyn Host) -> Option<J> {
        (query == "text").then(|| json!(self.buf.lock().unwrap().lines.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n")))
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
