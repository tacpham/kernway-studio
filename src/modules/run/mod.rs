//! Run: shell commands ("tasks") run from the project's folder, and the Run
//! window at the bottom showing their output — and every other module's
//! (the debugger's programs, docker compose, the core's own messages).
//!
//! * Tasks run side by side (tasks.rs), each with its own id, output, state
//!   and Stop, picked in a dropdown over the console ("All output" holds them all
//!   and everything else). A new task never stops one that runs; open files
//!   are saved first, so it sees what is in the editor.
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
mod tasks;

use crate::chrome::Icon;
use crate::console::{ConsoleBuf, PRESETS, Stream};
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
    /// Task `id` ended; `build`: list the compiler's problems.
    Task { id: u64, build: bool },
    /// The first of these (running) tasks to end.
    Any { ids: Vec<u64> },
    /// A new line contains `needle`: of task `id`'s output, else of the shared console.
    Line { needle: String, from: u64, id: Option<u64> },
}

/// Lines of output a task's end report carries.
const TAIL: usize = 40;

/// The Run Task dialog.
struct Form {
    open: bool,
    command: String,
    auto_attach: bool,
}

pub struct Run {
    /// The shared console ("All output"): every task's lines and what other
    /// modules and the core print.
    buf: Arc<Mutex<ConsoleBuf>>,
    /// The tasks, oldest first: running ones and the last ended ones.
    jobs: Vec<tasks::Job>,
    next_id: u64,
    /// The tab shown: a task's id, or `None` for "All output".
    tab: Option<u64>,
    /// Tasks that have ended (exited or stopped), and how the last one did.
    finished: u64,
    last_exit: Option<(String, Option<i32>, u64)>,
    form: Form,
    /// Attach the debugger when this task's JVM prints its JDWP port (the
    /// one Run Task… started with "attach"; no other task's banner counts).
    auto_attach: Option<u64>,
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
            jobs: Vec::new(),
            next_id: 0,
            tab: None,
            finished: 0,
            last_exit: None,
            form: Form { open: false, command: PRESETS[0].command.into(), auto_attach: true },
            auto_attach: None,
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

    /// Run `cmd` as a new task, from the project's folder, beside the ones
    /// running (none is stopped; past [`tasks::MAX_RUNNING`] it is refused).
    fn start(&mut self, cmd: &str, host: &mut dyn Host) -> Result<(TaskRun, PathBuf), String> {
        let running = self.jobs.iter().filter(|j| j.running()).count();
        if running >= tasks::MAX_RUNNING {
            return Err(format!("{running} tasks are running (the most at once): stop one with run_stop {{id}} first — none is stopped for a new one"));
        }
        // Runs, builds and tests see what is in the editor.
        host.save_all("before running");
        let cwd = host.project_root().or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| ".".into());
        let ctx = host.ctx().clone();
        // A debug session or another task still running: the task joins its file.
        if !(self.live && runs::recording(&self.buf) && (running > 0 || debug_active(host))) {
            runs::begin(&self.buf, host.project_root().as_deref(), runs::TASK);
        }
        self.live = true;
        let buf: Arc<Mutex<ConsoleBuf>> = Default::default();
        let t = crate::console::spawn(cmd, &cwd, buf.clone(), Arc::new(move || ctx.request_repaint())).map_err(|e| e.to_string())?;
        self.next_id += 1;
        let id = self.next_id;
        let run = TaskRun { id, from: self.total(), finished: self.finished };
        self.jobs.push(tasks::Job {
            id,
            command: cmd.to_string(),
            cwd: cwd.clone(),
            buf,
            view: Default::default(),
            child: Some(t),
            started: std::time::Instant::now(),
            ended: None,
            copied: 0,
        });
        self.prune();
        host.show_tool_window(ID);
        Ok((run, cwd))
    }

    fn job(&self, id: u64) -> Option<&tasks::Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    /// The task an id-less call means: the latest one (running or not).
    fn latest(&self) -> Option<&tasks::Job> {
        self.jobs.last()
    }

    /// The task a call with `id` (or without: the latest) means.
    fn pick(&self, a: &J) -> Result<Option<&tasks::Job>, String> {
        match tasks::id_arg(a)? {
            Some(id) => self.job(id).map(Some).ok_or_else(|| format!("no task #{id} (run_state lists them)")),
            None => Ok(self.latest()),
        }
    }

    /// Ended tasks beyond the few kept go (not the tab shown, not one waited for).
    fn prune(&mut self) {
        let mut keep: Vec<u64> = self.tab.into_iter().collect();
        for w in self.waits.values() {
            match w {
                Wait::Task { id, .. } => keep.push(*id),
                Wait::Any { ids } => keep.extend(ids),
                Wait::Line { id, .. } => keep.extend(*id),
            }
        }
        tasks::prune(&mut self.jobs, &keep);
    }

    /// A task ended (exited or stopped): whoever waits for it gets an answer.
    fn note_end(&mut self, i: usize) {
        self.copy_lines(i);
        self.finished += 1;
        let j = &self.jobs[i];
        self.last_exit = Some((j.command.clone(), j.ended.and_then(|e| e.code), self.finished));
    }

    /// Task `i`'s new lines into the shared console.
    fn copy_lines(&mut self, i: usize) {
        let lines = self.jobs[i].take_new();
        if !lines.is_empty() {
            let mut buf = self.buf.lock().unwrap();
            for (st, l) in lines {
                buf.push(st, l);
            }
        }
    }

    /// Stop task `id`: false when it is not running.
    fn stop_id(&mut self, id: u64) -> bool {
        let Some(i) = self.jobs.iter().position(|j| j.id == id) else { return false };
        if !self.jobs[i].stop() {
            return false;
        }
        self.note_end(i);
        true
    }

    /// Stop the latest task still running (id-less Stop / `run.stop`): its id.
    fn stop_latest(&mut self) -> Option<u64> {
        let id = self.jobs.iter().rev().find(|j| j.running())?.id;
        self.stop_id(id).then_some(id)
    }

    /// Stop every task (quitting, the project closing): all are signalled
    /// at once, with one grace period for them all.
    fn stop_all(&mut self) {
        for i in tasks::stop_all(&mut self.jobs) {
            self.note_end(i);
        }
    }

    /// The JDWP port the task Run Task… started with "attach" printed, once;
    /// that task ended without one: no attach any more.
    fn take_jdwp_port(&mut self) -> Option<u16> {
        let id = self.auto_attach?;
        let Some(j) = self.job(id) else {
            self.auto_attach = None;
            return None;
        };
        let port = j.buf.lock().unwrap().jdwp_port.take();
        if port.is_some() || !j.running() {
            self.auto_attach = None;
        }
        port
    }

    fn any_running(&self) -> bool {
        self.jobs.iter().any(|j| j.running())
    }

    /// How the task started at `run` ended: `None` while it runs.
    fn end(&self, run: &TaskRun) -> Option<TaskEnd> {
        if run.id > 0 {
            // Gone (pruned long after it ended): it ended, its output is no longer kept.
            return match self.job(run.id) {
                Some(j) => j.end(),
                None => Some(TaskEnd { command: String::new(), exit_code: None, output: vec![] }),
            };
        }
        let (cmd, code, n) = self.last_exit.as_ref()?;
        if *n <= run.finished {
            return None;
        }
        let buf = self.buf.lock().unwrap();
        let fresh = (buf.total - run.from).min(buf.lines.len() as u64) as usize;
        let output = buf.lines.iter().skip(buf.lines.len() - fresh).map(|(_, l)| l.clone()).collect();
        Some(TaskEnd { command: cmd.clone(), exit_code: *code, output })
    }

    /// `run_state`: every task (running first, then the ended ones kept) and,
    /// as before ids, `running` = the latest running task's command.
    fn state_json(&self) -> J {
        let buf = self.buf.lock().unwrap();
        let running: Vec<J> = self.jobs.iter().filter(|j| j.running()).map(|j| j.summary()).collect();
        let ended: Vec<J> = self.jobs.iter().rev().filter(|j| !j.running()).map(|j| j.summary()).collect();
        json!({
            "running": self.jobs.iter().rev().find(|j| j.running()).map(|j| &j.command),
            "running_ids": self.jobs.iter().filter(|j| j.running()).map(|j| j.id).collect::<Vec<_>>(),
            "tasks": running.into_iter().chain(ended).collect::<Vec<_>>(),
            "latest_id": self.latest().map(|j| j.id),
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
                // Stop: the task of the tab shown; on "All output", the latest running.
                let shown_running = self.tab.and_then(|id| self.job(id)).map(|j| j.running());
                let (can_stop, tip) = match shown_running {
                    Some(true) => (true, "Stop this task (its whole process tree)"),
                    Some(false) => (false, "This task has ended"),
                    None => (self.any_running(), "Stop the latest task running (each task's tab stops that one)"),
                };
                if crate::chrome::icon_button(ui, Icon::Stop, tip, can_stop).clicked() {
                    match self.tab {
                        Some(id) => {
                            self.stop_id(id);
                        }
                        None => {
                            self.stop_latest();
                        }
                    }
                }
                if crate::chrome::icon_button(ui, Icon::Trash, "Clear All", true).clicked() {
                    match self.tab.and_then(|id| self.job(id)) {
                        Some(j) => j.buf.lock().unwrap().clear(),
                        None => self.buf.lock().unwrap().clear(),
                    }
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
            let shown = match self.tab {
                Some(id) => self.job(id),
                None => self.jobs.iter().rev().find(|j| j.running()),
            };
            if let Some(j) = shown.filter(|_| !self.kernlog) {
                ui.add_space(8.0);
                ui.label(RichText::new(tasks::short(&j.command, 60)).small().color(palette().muted)).on_hover_text(format!("#{} {}\n{}", j.id, j.command, j.cwd.display()));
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
        if !self.kernlog && !self.jobs.is_empty() {
            self.picker(ui);
        }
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
        } else if let Some(i) = self.tab.and_then(|id| self.jobs.iter().position(|j| j.id == id)) {
            // A task's tab: the same console, on its own lines.
            std::mem::swap(&mut self.buf, &mut self.jobs[i].buf);
            std::mem::swap(&mut self.view, &mut self.jobs[i].view);
            self.panel(ui);
            std::mem::swap(&mut self.buf, &mut self.jobs[i].buf);
            std::mem::swap(&mut self.view, &mut self.jobs[i].view);
        } else {
            self.panel(ui);
        }
    }

    /// Which output is shown: "All output", or one task's — a dropdown, the
    /// newest first; × closes the ended one shown.
    fn picker(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        let color = |j: &tasks::Job| match j.ended {
            None => pal.accent,
            Some(e) if e.stopped => pal.muted,
            Some(e) if e.code == Some(0) => pal.ok,
            Some(_) => pal.danger,
        };
        let running = self.jobs.iter().filter(|j| j.running()).count();
        let shown = self.tab.and_then(|id| self.jobs.iter().find(|j| j.id == id));
        let text = match shown {
            Some(j) => j.label(60),
            None if running > 0 => format!("All output · {running} running"),
            None => "All output".to_string(),
        };
        let mut pick = None;
        let mut close = None;
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            if let Some(j) = shown {
                let (icon, state) = j.mark();
                crate::chrome::icon(ui, icon, color(j), 12.0, state);
            }
            egui::ComboBox::from_id_salt("run-task").width(420.0).selected_text(text).height(420.0).show_ui(ui, |ui| {
                ui.set_min_width(620.0);
                if crate::chrome::status_row(ui, self.tab.is_none(), 0.0, Icon::Menu, pal.muted, "All output", "every task, the debugger, Docker Compose, kernway").clicked() {
                    pick = Some(None);
                }
                for j in self.jobs.iter().rev() {
                    let (icon, _) = j.mark();
                    let r = crate::chrome::status_row(ui, self.tab == Some(j.id), 0.0, icon, color(j), &j.label(70), &j.figures());
                    if r.on_hover_text(&j.command).clicked() {
                        pick = Some(Some(j.id));
                    }
                }
            });
            if let Some(j) = shown {
                ui.label(RichText::new(j.figures()).color(pal.muted));
                if !j.running() && crate::chrome::icon_button(ui, Icon::Close, "Close this ended task", true).clicked() {
                    close = Some(j.id);
                }
            }
        });
        if let Some(tab) = pick {
            self.tab = tab;
        }
        if let Some(id) = close {
            self.jobs.retain(|j| j.id != id);
            self.tab = None;
        }
        ui.separator();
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
        if !self.any_running() && !debug_active(host) {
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
                    Ok((run, _)) => {
                        // The person started it: its tab is shown.
                        self.tab = Some(run.id);
                        self.auto_attach = self.form.auto_attach.then_some(run.id);
                        self.form.open = false;
                    }
                    Err(e) => host.set_status(&format!("Run failed: {e}")),
                }
            }
            _ => {}
        }
    }

    /// The answer to wait `token`, once there is one (it is then dropped).
    fn answer(&mut self, token: u64) -> Option<Result<J, String>> {
        let r = match self.waits.get(&token)? {
            Wait::Task { id, build } => match self.job(*id) {
                // Its tab was closed after it ended.
                None => Some(Ok(json!({ "id": id, "ended": true, "state": "ended", "output_tail": "" }))),
                Some(j) if j.running() => None,
                Some(j) => {
                    let mut r = j.report(TAIL);
                    if *build {
                        let problems: Vec<J> = crate::build::parse_problems(&j.output())
                            .into_iter()
                            .take(100)
                            .map(|p| json!({ "file": p.file, "line": p.line, "message": p.message, "error": p.error }))
                            .collect();
                        r["problems"] = json!(problems);
                    }
                    Some(Ok(r))
                }
            },
            // None of them is there any more (the project closed): they ended.
            Wait::Any { ids } if !self.jobs.iter().any(|j| ids.contains(&j.id)) => Some(Ok(json!({ "ended": true, "state": "gone", "ids": ids, "output_tail": "" }))),
            Wait::Any { ids } => {
                let ended = self.jobs.iter().filter(|j| ids.contains(&j.id) && !j.running());
                // The one that ended first.
                ended.min_by_key(|j| j.started + j.took()).map(|j| {
                    let mut r = j.report(TAIL);
                    r["still_running"] = json!(self.jobs.iter().filter(|o| o.running()).map(|o| o.id).collect::<Vec<_>>());
                    Ok(r)
                })
            }
            Wait::Line { needle, from, id } => {
                let buf = match id {
                    Some(id) => match self.job(*id) {
                        Some(j) => j.buf.clone(),
                        None => {
                            let e = format!("task #{id} is gone (the project closed)");
                            self.waits.remove(&token);
                            return Some(Err(e));
                        }
                    },
                    None => self.buf.clone(),
                };
                let buf = buf.lock().unwrap();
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

    fn call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Result<McpReply, String> {
        let done = |v: J| Ok(McpReply::Done(Ok(v)));
        match tool {
            "run_state" => match tasks::id_arg(a)? {
                Some(id) => {
                    let j = self.job(id).ok_or_else(|| format!("no task #{id} (run_state lists them)"))?;
                    let mut v = j.summary();
                    v["output_tail"] = json!(j.tail(a["lines"].as_u64().unwrap_or(20).min(5000) as usize));
                    done(v)
                }
                None => done(self.state_json()),
            },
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
                if a["wait"].as_bool() == Some(true) {
                    return Ok(self.later(Wait::Task { id: run.id, build: false }, a, 600_000));
                }
                let others: Vec<u64> = self.jobs.iter().filter(|j| j.running() && j.id != run.id).map(|j| j.id).collect();
                done(json!({
                    "id": run.id, "started": cmd, "cwd": cwd, "also_running": others,
                    "hint": format!("runs beside the others (none was stopped): run_wait {{id: {0}}} returns when it ends (exit code, duration, output tail); run_output {{id: {0}}} reads its output; run_stop {{id: {0}}} stops it", run.id),
                }))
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
                Ok(self.later(Wait::Task { id: run.id, build: true }, a, 600_000))
            }
            "run_stop" => match tasks::id_arg(a)? {
                Some(id) => {
                    let j = self.job(id).ok_or_else(|| format!("no task #{id} (run_state lists them)"))?;
                    let was = j.state();
                    let stopped = self.stop_id(id);
                    done(json!({ "stopped": stopped, "id": id, "state": if stopped { "stopped" } else { was } }))
                }
                // Without an id: the latest task still running (as before ids).
                None => {
                    let id = self.stop_latest();
                    done(json!({ "stopped": id.is_some(), "id": id }))
                }
            },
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
                match tasks::id_arg(a)? {
                    Some(id) => self.job(id).ok_or_else(|| format!("no task #{id} (run_state lists them)"))?.buf.lock().unwrap().clear(),
                    None => self.buf.lock().unwrap().clear(),
                }
                done(json!({ "cleared": true }))
            }
            "run_output" => {
                let n = a["lines"].as_u64().unwrap_or(100).clamp(1, 5000) as usize;
                let needle = a["contains"].as_str().unwrap_or("");
                // With an id: that task's own output; else the shared console.
                let id = tasks::id_arg(a)?;
                let buf = match id {
                    Some(id) => self.job(id).ok_or_else(|| format!("no task #{id} (run_state lists them)"))?.buf.clone(),
                    None => self.buf.clone(),
                };
                let buf = buf.lock().unwrap();
                let lines: Vec<&str> = buf.lines.iter().map(|(_, l)| l.as_str()).filter(|l| needle.is_empty() || l.contains(needle)).collect();
                let tail = lines[lines.len().saturating_sub(n)..].join("\n");
                let mut v = json!({ "text": tail, "total_lines": lines.len() });
                if let Some(j) = id.and_then(|id| self.job(id)) {
                    v["id"] = json!(j.id);
                    v["state"] = json!(j.state());
                }
                done(v)
            }
            "run_wait" => {
                // A text: the next line containing it (of a task's output with an id).
                if let Some(needle) = a["contains"].as_str() {
                    let id = tasks::id_arg(a)?;
                    let from = match id {
                        Some(id) => self.job(id).ok_or_else(|| format!("no task #{id} (run_state lists them)"))?.buf.lock().unwrap().total,
                        None => self.total(),
                    };
                    return Ok(self.later(Wait::Line { needle: needle.to_string(), from, id }, a, 120_000));
                }
                // No text: a task's end — `any`: the first of those running to end.
                if a["any"].as_bool() == Some(true) {
                    let ids: Vec<u64> = self.jobs.iter().filter(|j| j.running()).map(|j| j.id).collect();
                    if ids.is_empty() {
                        return Err("no task is running (run_state lists the ended ones)".into());
                    }
                    return Ok(self.later(Wait::Any { ids }, a, 600_000));
                }
                let j = self.pick(a)?.ok_or("no task yet: start one with run_task")?;
                if !j.running() {
                    return done(j.report(TAIL));
                }
                let id = j.id;
                Ok(self.later(Wait::Task { id, build: false }, a, 600_000))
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
            // The console's lines from line number `from` on (while the task runs too), and the next number;
            // with `id`, that task's own lines.
            "run.lines" => {
                let buf = match a["id"].as_u64() {
                    Some(id) => match self.job(id) {
                        Some(j) => j.buf.clone(),
                        // Gone (the project closed): nothing more of it.
                        None => return Some(Ok(json!({ "lines": [], "next": a["from"].as_u64().unwrap_or(0) }))),
                    },
                    None => self.buf.clone(),
                };
                let buf = buf.lock().unwrap();
                let first = buf.total - buf.lines.len() as u64;
                let from = a["from"].as_u64().unwrap_or(0).max(first);
                let lines: Vec<&str> = buf.lines.iter().skip((from - first) as usize).map(|(_, l)| l.as_str()).collect();
                Ok(json!({ "lines": lines, "next": buf.total }))
            }
            // Task `id`, or without one the latest running.
            "run.stop" => Ok(json!(match a["id"].as_u64() {
                Some(id) => self.stop_id(id),
                None => self.stop_latest().is_some(),
            })),
            "run.running" => Ok(json!(self.any_running())),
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
            "run.jdwp_port" => Ok(self.take_jdwp_port().map(|p| json!(p)).unwrap_or(J::Null)),
            _ => return None,
        })
    }

    fn commands(&self) -> Vec<Command> {
        vec![
            Command::new("run_task_dialog", json!({}), "Run Task…").icon(Icon::Run).menu(Menu::Run),
            // Greyed with nothing running (it used to do nothing, silently).
            Command::new("run_stop", json!({}), "Stop Task").icon(Icon::Stop).menu(Menu::Run).enabled(self.any_running()),
            Command::new("run_kernway_log", json!({}), "Kernway Log").icon(Icon::RunWindow).menu(Menu::Tools),
        ]
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        // Nothing to run on the welcome screen (IntelliJ's has no run widget either).
        if host.project_root().is_none() && host.active_tab().is_none() && !self.any_running() {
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
        // Each task's new lines into the shared console; the ones that exited, noted.
        for i in 0..self.jobs.len() {
            self.copy_lines(i);
            if self.jobs[i].reap() {
                self.note_end(i);
            }
        }
    }

    fn on_event(&mut self, event: &crate::module::Event, _host: &mut dyn Host) {
        match event {
            crate::module::Event::Quitting => {
                self.stop_all();
                runs::end(&self.buf);
            }
            // The project closes: its task stops and its output goes, so the
            // next project's Run window starts empty.
            crate::module::Event::ProjectClosing(_) => {
                self.stop_all();
                runs::end(&self.buf);
                self.buf.lock().unwrap().clear();
                self.jobs.clear();
                self.tab = None;
            }
            _ => {}
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let t = |name, risk, description, params| McpTool { screen: false, name, group: "run", description, params, risk };
        let obj = |props: J, req: &[&str]| json!({ "type": "object", "properties": props, "required": req });
        vec![
            t("run_state", Risk::Read,
              "The Run module's tasks: every task (id, command, state running/exited/stopped, exit_code, duration_ms), `running` = the latest running task's command, how the last one ended, the console's size. With id: that task, with its output tail.",
              obj(json!({ "id": { "type": "integer", "description": "a task's id (from run_task)" }, "lines": { "type": "integer", "description": "with id: output tail lines, default 20" } }), &[])),
            t("run_show", Risk::Read, "Show the Run window (the console) to the user.", obj(json!({}), &[])).on_screen(),
            t("run_task_dialog", Risk::Read, "Open the Run Task dialog for the user (cwd = a folder to start in).", obj(json!({ "cwd": { "type": "string" } }), &[])).on_screen(),
            t("run_task", Risk::Run, "Run a shell command in the project folder (curl, scripts…) as a new task with its own id, BESIDE any task running (none is ever stopped by a new one); its output goes to its own tab and the console. Returns its id; wait=true waits for it to finish and returns exit code, duration + output tail. Later: run_wait {id} until it ends, run_output {id}, run_stop {id}.",
              obj(json!({ "command": { "type": "string" }, "wait": { "type": "boolean" }, "timeout_ms": { "type": "integer" } }), &["command"])),
            t("run_build", Risk::Run,
              "Build the whole project or one module (with the modules it depends on): goal build (compile+package, tests skipped), test or clean. Waits until it finishes and returns success, exit code, compiler problems (file:line: message) and the output tail.",
              obj(json!({ "module": { "type": "string", "description": "module name or path; omit for the whole project" }, "goal": { "type": "string", "enum": ["build", "test", "clean"] },
                          "timeout_ms": { "type": "integer", "description": "default 600000" } }), &[])),
            t("run_stop", Risk::Edit, "Stop a task (its whole process tree): the one with id, or without id the latest running.",
              obj(json!({ "id": { "type": "integer", "description": "a task's id (from run_task / run_state)" } }), &[])),
            t("run_kernway_log", Risk::Read,
              "kernway's own log (<config>/kernway/logs/kernway-studio.log): the person's clicks, every agent's MCP call (tool, time, how it ended, arguments with passwords masked), console errors, stalls, panics — or, with `file`, the output of a past run (each task and debug session is written to logs/runs/). Shows it in the Run window; returns its path, the level kernway writes at, its last lines (newest last) and the runs' files (newest first).",
              obj(json!({ "file": { "type": "string", "description": "kernway (default), latest (the newest run), or a run's file name from `runs`" },
                          "lines": { "type": "integer", "description": "default 50, 0 = none" },
                          "min_level": { "type": "string", "enum": ["error", "warn", "info", "debug", "trace"], "description": "only lines at this level or above" },
                          "contains": { "type": "string", "description": "only lines containing this text" },
                          "show": { "type": "boolean", "description": "default true: show it to the person" } }), &[])).on_screen(),
            t("run_clear", Risk::Edit, "Clear the console (with id: that task's tab).", obj(json!({ "id": { "type": "integer" } }), &[])),
            t("run_output", Risk::Read, "Last lines of the console (program output, debugger messages, every task's output) — with id, of that task's own output only.",
              obj(json!({ "id": { "type": "integer", "description": "a task's id" }, "lines": { "type": "integer", "description": "default 100" }, "contains": { "type": "string", "description": "only lines containing this text" } }), &[])),
            t("run_wait", Risk::Read,
              "Block until a task ENDS and return its id, exit_code, success, stopped, duration_ms and output tail — the task with id, without id the latest task (at once if it already ended), any=true the first of the running ones to end. On timeout it answers ended=false with the output so far (call again to keep waiting). With contains: wait instead until a NEW line contains a text (\"Started ShopApplication\", \"BUILD SUCCESS\") — of that task's output with id, else of the console.",
              obj(json!({ "id": { "type": "integer", "description": "a task's id (from run_task)" },
                          "any": { "type": "boolean", "description": "the first running task to end" },
                          "contains": { "type": "string", "description": "wait for a line with this text instead of the end" },
                          "timeout_ms": { "type": "integer", "description": "default 600000 for an end, 120000 for a line" } }), &[])),
        ]
    }

    fn mcp_call(&mut self, tool: &str, args: &J, host: &mut dyn Host) -> Option<McpReply> {
        if !tool.starts_with("run_") {
            return None;
        }
        Some(self.call(tool, args, host).unwrap_or_else(|e| McpReply::Done(Err(e))))
    }

    fn mcp_wait(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        self.answer(token)
    }

    /// A task waited for still runs when the time is up: what it printed so
    /// far (not an error — call run_wait again to keep waiting).
    fn mcp_timeout(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        let ids = match self.waits.remove(&token)? {
            Wait::Task { id, .. } => vec![id],
            Wait::Any { ids } => ids,
            Wait::Line { .. } => return None,
        };
        let running: Vec<J> = ids.iter().filter_map(|id| self.job(*id)).map(|j| j.report(TAIL)).collect();
        Some(Ok(json!({ "ended": false, "timed_out": true, "tasks": running, "hint": "still running: run_wait {id} again to keep waiting, run_stop {id} to stop it" })))
    }

    fn probe(&mut self, query: &str, _args: &J, _host: &mut dyn Host) -> Option<J> {
        (query == "text").then(|| json!(self.buf.lock().unwrap().lines.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n")))
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_attach_task_s_jdwp_port_is_taken() {
        // Purpose: Run Task… with "attach" waits for ITS JVM's port; another
        // task's banner (an agent's run_task) neither attaches nor cancels it.
        // Input: task 1 started with attach, task 2 not; both print a banner.
        let mut r = Run::default();
        r.jobs.push(tasks::test_job(1, Some("sleep 30")));
        r.jobs.push(tasks::test_job(2, Some("sleep 30")));
        r.auto_attach = Some(1);
        r.jobs[1].buf.lock().unwrap().push(Stream::Out, "Listening for transport dt_socket at address: 5006".into());
        // Expected: task 2's port is not taken, the attach still waits.
        assert_eq!(r.take_jdwp_port(), None);
        assert_eq!(r.auto_attach, Some(1));
        r.jobs[0].buf.lock().unwrap().push(Stream::Out, "Listening for transport dt_socket at address: 5005".into());
        // Expected: task 1's port, once.
        assert_eq!(r.take_jdwp_port(), Some(5005));
        assert_eq!(r.take_jdwp_port(), None);
        r.stop_all();
    }

    #[test]
    fn an_attach_task_that_ended_attaches_nothing() {
        let mut r = Run::default();
        r.jobs.push(tasks::test_job(1, None));
        r.auto_attach = Some(1);
        assert_eq!(r.take_jdwp_port(), None);
        assert_eq!(r.auto_attach, None);
    }

    #[test]
    fn a_wait_for_tasks_that_are_gone_ends() {
        // Purpose: the project closed while run_wait any=true waited: it
        // answers (ended), it does not hang until its timeout.
        let mut r = Run::default();
        r.jobs.push(tasks::test_job(1, Some("sleep 30")));
        r.waits.insert(7, Wait::Any { ids: vec![1] });
        assert!(r.answer(7).is_none(), "task 1 still runs");
        r.stop_all();
        r.jobs.clear();
        let a = r.answer(7).expect("answered").unwrap();
        assert_eq!(a["ended"], json!(true));
        assert!(r.waits.is_empty());
        // A line wait on a task that is gone: an error, not the console's lines.
        r.waits.insert(8, Wait::Line { needle: "x".into(), from: 0, id: Some(1) });
        assert!(r.answer(8).expect("answered").is_err());
    }

    #[test]
    fn stopping_many_tasks_takes_one_grace_period() {
        // Purpose: closing a project with many tasks stays quick (one wait for all).
        // Input: 8 running tasks. Expected: all stopped in well under 8 × 300 ms.
        let mut r = Run::default();
        for id in 1..=8 {
            r.jobs.push(tasks::test_job(id, Some("sleep 30")));
        }
        let t = std::time::Instant::now();
        r.stop_all();
        assert!(t.elapsed() < Duration::from_millis(1500), "took {:?}", t.elapsed());
        assert!(r.jobs.iter().all(|j| j.state() == "stopped"));
        assert_eq!(r.finished, 8);
    }
}
