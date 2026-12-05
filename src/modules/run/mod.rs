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
//! * Each run's output is also written to a file (`logs/runs/`, runs.rs):
//!   one per task, per debug session, and for program output with neither.
//! * Logs (Tools ▸ Kernway Log, or the window's "Logs" tab): two dropdowns,
//!   the project's runs (newest first) and kernway's own log; the file is
//!   followed as it grows, in the same console (kernlog.rs); the level
//!   kernway writes at is picked there.
//!
//! Other modules use it through the `run` service ([`task`], [`result`],
//! `run.log`…); agents through `run_*` tools.

mod console;
mod kernlog;
mod runs;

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
    /// The filter field is shown (else only its 🔍 button); `filter_focus`:
    /// it was just opened and takes the keys.
    filter_open: bool,
    filter_focus: bool,
    menu: Option<egui::Pos2>,
    /// The window shows kernway's own log instead of the task's output.
    kernlog: bool,
    /// Only this service's lines (`order-service | …`), in either view.
    service: Option<String>,
    /// The run file being written belongs to something still running (a
    /// task, debug sessions): what starts meanwhile joins it — one file for
    /// a session, all its services in it. Looked at every second.
    live: bool,
    live_checked: Option<std::time::Instant>,
    log: kernlog::Tail,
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
            filter_open: false,
            filter_focus: false,
            kernlog: false,
            service: None,
            live: false,
            live_checked: None,
            log: Default::default(),
            menu: None,
            waits: HashMap::new(),
            next_token: 0,
        }
    }
}

/// Is a debug session running (the debug module's service)?
fn debug_active(host: &mut dyn Host) -> bool {
    host.call("debug.active", json!({})).ok().and_then(|v| v.as_bool()).unwrap_or(false)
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
        // A debug session still running: the task joins its file.
        if !(self.live && runs::recording(&self.buf) && debug_active(host)) {
            runs::begin(&self.buf, host.project_root().as_deref(), runs::TASK);
        }
        self.live = true;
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
    fn window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        use crate::logfmt::Level;
        let mut open_file = false;
        let mut pick: Option<Option<PathBuf>> = None;
        let root = host.project_root();
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            if ui.selectable_label(!self.kernlog, "Output").on_hover_text("What the task and kernway's runs print").clicked() {
                self.kernlog = false;
            }
            if ui.selectable_label(self.kernlog, "Logs").on_hover_text("The output of this project's past runs, and kernway's own log").clicked() && !self.kernlog {
                self.kernlog = true;
                self.log.follow(true);
            }
            ui.separator();
            use crate::chrome::{dropdown, dropdown_row};
            let shown = self.log.file.clone();
            let kernway_shown = kernlog::is_kernway(shown.as_deref());
            if self.kernlog {
                // The project's runs, newest first.
                let text = shown.as_deref().filter(|_| !kernway_shown).map(runs::label).unwrap_or_else(|| "Project runs".into());
                let r = dropdown(ui, "Project runs", &text, kernway_shown, 360.0).on_hover_text("The output of each task and debug session of this project, newest first");
                egui::Popup::menu(&r).show(|ui| {
                    let list = runs::list(root.as_deref());
                    if list.is_empty() {
                        ui.weak("No runs yet: Run Task… and debug sessions write here");
                    }
                    egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                        for p in list {
                            if dropdown_row(ui, &runs::label(&p), shown.as_ref() == Some(&p)).on_hover_text(p.display().to_string()).clicked() {
                                pick = Some(Some(p));
                            }
                        }
                    });
                });
                // kernway's own log (and the one before it started over).
                let text = if kernway_shown { shown.as_deref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| studio_log::FILE_NAME.into()) } else { "Kernway".into() };
                let r = dropdown(ui, "Kernway log", &text, !kernway_shown, 200.0).on_hover_text("kernway's own log: clicks, agents' MCP calls, errors, stalls");
                egui::Popup::menu(&r).show(|ui| {
                    for (file, label) in kernlog::kernway_files() {
                        let chosen = kernway_shown && shown == file;
                        if dropdown_row(ui, &label, chosen).clicked() {
                            pick = Some(file);
                        }
                    }
                });
            } else {
                if crate::chrome::icon_button(ui, Icon::Run, "Run Task…", true).clicked() {
                    self.form.open = true;
                }
                if crate::chrome::icon_button(ui, Icon::Stop, "Stop", self.task.is_some()).clicked() {
                    self.stop();
                }
                if crate::chrome::icon_button(ui, Icon::Trash, "Clear All", true).clicked() {
                    self.buf.lock().unwrap().clear();
                }
            }
            ui.separator();
            for (lvl, label) in [(None, "All"), (Some(Level::Info), "Info+"), (Some(Level::Warn), "Warn+"), (Some(Level::Error), "Errors")] {
                if ui.selectable_label(self.min_level == lvl, label).clicked() {
                    self.min_level = lvl;
                }
            }
            // The services in what is shown (Docker Compose, debug sessions):
            // one of them only, or all — live and in a run's file alike.
            let services = if self.kernlog { self.log.buf.lock().unwrap().services.clone() } else { self.buf.lock().unwrap().services.clone() };
            if self.service.as_ref().is_some_and(|s| !services.contains(s)) {
                self.service = None;
            }
            if !services.is_empty() {
                ui.separator();
                let text = self.service.clone().unwrap_or_else(|| "All services".into());
                let r = dropdown(ui, "Service", &text, self.service.is_none(), 180.0).on_hover_text("Show the lines of one service only (the filter still searches them)");
                egui::Popup::menu(&r).show(|ui| {
                    if dropdown_row(ui, "All services", self.service.is_none()).clicked() {
                        self.service = None;
                    }
                    ui.separator();
                    for svc in &services {
                        if dropdown_row(ui, svc, self.service.as_ref() == Some(svc)).clicked() {
                            self.service = Some(svc.clone());
                        }
                    }
                });
            }
            if let Some(t) = self.task.as_ref().filter(|_| !self.kernlog) {
                ui.add_space(8.0);
                ui.label(RichText::new(&t.command).small().color(palette().muted));
            }
            // At the right: the filter (a 🔍 until it is wanted) and ⋮, the
            // options seldom needed.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                let more = crate::chrome::icon_button(ui, Icon::More, "More", true);
                egui::Popup::menu(&more).show(|ui| {
                    if dropdown_row(ui, "Show Raw Lines", self.raw)
                        .on_hover_text("Lines exactly as printed: no columns (time, level, service, logger), no folded framework frames, blank lines kept")
                        .clicked()
                    {
                        self.raw = !self.raw;
                    }
                    if self.kernlog {
                        ui.separator();
                        if dropdown_row(ui, "Open in Editor", false).on_hover_text("This log file, in an editor tab").clicked() {
                            open_file = true;
                        }
                        if dropdown_row(ui, "Clear View", false).on_hover_text("Empty this view; the file stays").clicked() {
                            self.log.buf.lock().unwrap().clear();
                        }
                        // The level kernway writes its own log at (kept for the next runs).
                        if kernway_shown {
                            ui.separator();
                            let now = studio_log::level();
                            // In the menu itself, not a submenu: the Run window is at the
                            // bottom, where a submenu would open off the screen.
                            ui.label(RichText::new("Log level (kernway writes)").small().color(palette().muted))
                                .on_hover_text("The level kernway writes its own log at (kept for the next runs)");
                            for l in std::iter::once(None).chain(studio_log::LEVELS.into_iter().map(Some)) {
                                let tip = match l {
                                    None => "Nothing is written",
                                    Some(Level::Error) => "Failures only",
                                    Some(Level::Warn) => "Failures and warnings: failed MCP calls (with their arguments), stalls",
                                    Some(Level::Info) => "+ clicks, dialogs, MCP calls that change something",
                                    Some(Level::Debug) => "+ every MCP call with its arguments (passwords masked), status bar text",
                                    Some(Level::Trace) => "+ the start of every MCP result, libraries' info lines",
                                };
                                if dropdown_row(ui, l.map(|l| l.label()).unwrap_or("Off"), now == l).on_hover_text(tip).clicked() {
                                    studio_log::set_level(l);
                                }
                            }
                        }
                    }
                });
                if self.filter_open || !self.filter.is_empty() {
                    if crate::chrome::icon_button(ui, Icon::Close, "Clear the filter", true).clicked() {
                        self.filter.clear();
                        self.filter_open = false;
                    }
                    let r = ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Filter: text, service, trace id").desired_width(200.0));
                    if std::mem::take(&mut self.filter_focus) {
                        r.request_focus();
                    }
                    // Esc clears it; leaving it empty folds it back to 🔍.
                    if r.lost_focus() {
                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            self.filter.clear();
                        }
                        if self.filter.is_empty() {
                            self.filter_open = false;
                        }
                    }
                } else if crate::chrome::icon_button(ui, Icon::Search, "Filter the lines (text, service, trace id)", true).clicked() {
                    self.filter_open = true;
                    self.filter_focus = true;
                }
            });
        });
        ui.separator();
        if let Some(file) = pick {
            self.log.select(file);
        }
        if open_file && let Some(p) = self.log.path() {
            host.open_file(&p);
        }
        if self.kernlog {
            // The same console, on the log's lines (and its own filter cache).
            std::mem::swap(&mut self.buf, &mut self.log.buf);
            std::mem::swap(&mut self.view, &mut self.log.view);
            self.panel(ui);
            std::mem::swap(&mut self.buf, &mut self.log.buf);
            std::mem::swap(&mut self.view, &mut self.log.view);
        } else {
            self.panel(ui);
        }
    }

    /// Show the Logs view (the Run window's tab) on `file` (None: kernway's log).
    fn show_kernlog(&mut self, file: Option<PathBuf>, host: &mut dyn Host) {
        self.kernlog = true;
        if self.log.file != file || self.log.buf.lock().unwrap().total == 0 {
            self.log.select(file);
        }
        host.show_tool_window(ID);
    }

    /// A line for the console from another module or the core (`run.log`):
    /// a debug session starting joins the file of what still runs, or
    /// begins one; program output with no file being written begins one.
    fn take_line(&mut self, stream: Stream, text: &str, host: &mut dyn Host) {
        if text.starts_with("[debug] starting ") {
            if !(self.live && runs::recording(&self.buf)) {
                runs::begin(&self.buf, host.project_root().as_deref(), runs::DEBUG);
            }
            self.live = true;
        } else if stream != Stream::Info && !runs::recording(&self.buf) {
            runs::begin(&self.buf, host.project_root().as_deref(), runs::OUTPUT);
            self.live = false;
        }
        self.push(stream, text);
    }

    /// The session's file ends once nothing of it runs any more (no task,
    /// no debug session), looked at every second.
    fn end_session_when_idle(&mut self, host: &mut dyn Host) {
        if !self.live || self.live_checked.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.live_checked = Some(std::time::Instant::now());
        if self.task.is_none() && !debug_active(host) {
            runs::end(&self.buf);
            self.live = false;
        }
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
            "run_kernway_log" => {
                let runs = runs::list(host.project_root().as_deref());
                let file = match a["file"].as_str().unwrap_or("kernway") {
                    "kernway" | "" => None,
                    "latest" => Some(runs.first().cloned().ok_or("no runs yet")?),
                    name => Some(runs.iter().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy() == name)).cloned().ok_or_else(|| format!("no run file `{name}`: see `runs`"))?),
                };
                if a["show"].as_bool() != Some(false) {
                    self.show_kernlog(file.clone(), host);
                }
                let path = file.or_else(studio_log::path).ok_or("no config folder")?;
                let min = match a["min_level"].as_str() {
                    Some(s) => Some(kernlog::parse_level(s).ok_or("min_level: error, warn, info, debug or trace")?),
                    None => None,
                };
                let n = a["lines"].as_u64().unwrap_or(50).min(5000) as usize;
                let lines = if n == 0 { vec![] } else { kernlog::last_lines(&path, n, min, a["contains"].as_str().unwrap_or("")) };
                let names: Vec<String> = runs.iter().take(30).filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
                done(json!({
                    "path": path,
                    "runs": names,
                    "level": studio_log::level().map(|l| l.label().to_ascii_lowercase()).unwrap_or_else(|| "off".into()),
                    "lines": lines,
                }))
            }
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
            // The console's lines from line number `from` on (while the task runs too), and the next number.
            "run.lines" => {
                let buf = self.buf.lock().unwrap();
                let first = buf.total - buf.lines.len() as u64;
                let from = a["from"].as_u64().unwrap_or(0).max(first);
                let lines: Vec<&str> = buf.lines.iter().skip((from - first) as usize).map(|(_, l)| l.as_str()).collect();
                Ok(json!({ "lines": lines, "next": buf.total }))
            }
            "run.stop" => Ok(json!(self.stop())),
            "run.running" => Ok(json!(self.task.is_some())),
            // Lines for the console: {"lines": [["out" | "err" | "info", text], …]} or {"text"}.
            "run.log" => {
                if let Some(t) = a["text"].as_str() {
                    self.take_line(stream_of(a["stream"].as_str().unwrap_or("info")), t, host);
                }
                for l in a["lines"].as_array().into_iter().flatten() {
                    self.take_line(stream_of(l[0].as_str().unwrap_or("info")), l[1].as_str().unwrap_or(""), host);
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
            Command::new("run_kernway_log", json!({}), "Kernway Log").icon(Icon::RunWindow).menu(Menu::Tools),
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

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.window(ui, host);
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.dialog(ctx, host);
    }

    fn poll(&mut self, host: &mut dyn Host) {
        runs::flush(&self.buf);
        self.end_session_when_idle(host);
        if self.kernlog {
            self.log.follow(false);
        }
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
                runs::end(&self.buf);
            }
            // The project closes: its task stops and its output goes, so the
            // next project's Run window starts empty.
            crate::module::Event::ProjectClosing(_) => {
                self.stop();
                runs::end(&self.buf);
                self.buf.lock().unwrap().clear();
            }
            _ => {}
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let t = |name, risk, description, params| McpTool { screen: false, name, group: "run", description, params, risk };
        let obj = |props: J, req: &[&str]| json!({ "type": "object", "properties": props, "required": req });
        vec![
            t("run_state", Risk::Read, "The Run module: the task running (its command), how the last one ended, the console's size.", obj(json!({}), &[])),
            t("run_show", Risk::Read, "Show the Run window (the console) to the user.", obj(json!({}), &[])).on_screen(),
            t("run_task_dialog", Risk::Read, "Open the Run Task dialog for the user (cwd = a folder to start in).", obj(json!({ "cwd": { "type": "string" } }), &[])).on_screen(),
            t("run_task", Risk::Run, "Run a shell command in the project folder (curl, scripts…); output goes to the console. wait=true waits for it to finish and returns exit code + output tail.",
              obj(json!({ "command": { "type": "string" }, "wait": { "type": "boolean" }, "timeout_ms": { "type": "integer" } }), &["command"])),
            t("run_build", Risk::Run,
              "Build the whole project or one module (with the modules it depends on): goal build (compile+package, tests skipped), test or clean. Waits until it finishes and returns success, exit code, compiler problems (file:line: message) and the output tail.",
              obj(json!({ "module": { "type": "string", "description": "module name or path; omit for the whole project" }, "goal": { "type": "string", "enum": ["build", "test", "clean"] },
                          "timeout_ms": { "type": "integer", "description": "default 600000" } }), &[])),
            t("run_stop", Risk::Edit, "Stop the running task (whole process tree).", obj(json!({}), &[])),
            t("run_kernway_log", Risk::Read,
              "kernway's own log (<config>/kernway/logs/kernway-studio.log): the person's clicks, every agent's MCP call (tool, time, how it ended, arguments with passwords masked), console errors, stalls, panics — or, with `file`, the output of a past run (each task and debug session is written to logs/runs/). Shows it in the Run window; returns its path, the level kernway writes at, its last lines (newest last) and the runs' files (newest first).",
              obj(json!({ "file": { "type": "string", "description": "kernway (default), latest (the newest run), or a run's file name from `runs`" },
                          "lines": { "type": "integer", "description": "default 50, 0 = none" },
                          "min_level": { "type": "string", "enum": ["error", "warn", "info", "debug", "trace"], "description": "only lines at this level or above" },
                          "contains": { "type": "string", "description": "only lines containing this text" },
                          "show": { "type": "boolean", "description": "default true: show it to the person" } }), &[])).on_screen(),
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
