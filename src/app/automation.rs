//! Executes automation commands ([`crate::automation::registry`]) against the
//! live editor, on the UI thread — so whatever an agent does is visible.
//!
//! Commands either answer at once, or *wait* for something asynchronous (the
//! debugger stopping, a variable expanding, an expression evaluated): those
//! are parked in [`Waiting`] and re-checked every frame until done or timed
//! out. Commands that start processes ([`Risk::Run`]) first go through an
//! approval prompt in the window, unless the user allowed them for the session.

use super::{App, BottomTab};
use crate::automation::{Call, Risk};
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

type Reply = std::sync::mpsc::Sender<Result<J, String>>;

/// An answer that arrives later.
pub(super) enum Wait {
    /// Reformat Code finished on this file (its text version before; save after).
    Reformat { path: std::path::PathBuf, version: u64, save: bool },
    /// A code navigation answer (language server) with this id.
    Nav { id: u64 },
    /// Local History tools: once the recorder has written what was sent before the call.
    History { tool: &'static str, args: J },
    /// A quick-fix answer (code_fixes) with this id.
    Fixes { id: u64 },
    /// The language server's problems of `path`, reported after `asked`.
    Problems { path: PathBuf, asked: std::time::Instant },
    /// A module's answer that comes later (`Module::mcp_wait`).
    Module { module: &'static str, token: u64 },
    /// A code index answer, computed on its own thread (it may first wait for
    /// the indexing the project's opening started).
    Index(std::sync::Arc<std::sync::Mutex<Option<Result<J, String>>>>),
}

pub(super) struct Waiting {
    what: Wait,
    reply: Reply,
    deadline: Instant,
}

/// Automation state kept by the App.
#[derive(Default)]
pub(super) struct Automation {
    pub rx: Option<std::sync::mpsc::Receiver<Call>>,
    pub waiting: Vec<Waiting>,
    /// Run-level calls waiting for the user's decision (shown one at a time).
    pub approvals: std::collections::VecDeque<Call>,
    /// Allowed by a module for the person (Automation mode), not run yet:
    /// it answers inside its own poll, where its own tools cannot be called.
    pub allowed: Vec<Call>,
    /// Allowed with no project open: until kernway closes.
    pub allow_run: bool,
    /// Screenshots asked for and not taken yet: (when, taken?, window, lifted).
    /// A covered or minimized window draws no frame, so it is shown — without
    /// taking the focus — until it is captured.
    pub shots: Vec<(std::time::Instant, std::sync::Arc<std::sync::atomic::AtomicBool>, eframe::egui::ViewportId, bool)>,
    /// A tool not marked `screen` that was called: what the window showed
    /// then, looked at again a few frames later (see [`App::screen_watch`]).
    pub screen_watch: Option<ScreenWatch>,
    /// Tools found changing the screen unmarked (each logged once).
    pub screen_warned: Vec<String>,
}

pub(super) struct ScreenWatch {
    tool: String,
    before: String,
    at_pass: u64,
}

enum Outcome {
    Done(J),
    Later(Wait, Duration),
    /// The reply is sent by a callback (screenshot).
    Deferred,
}

fn arg_str<'a>(a: &'a J, k: &str) -> Result<&'a str, String> {
    a[k].as_str().ok_or_else(|| format!("missing string argument `{k}`"))
}

fn arg_line(a: &J, k: &str) -> Result<usize, String> {
    let l = a[k].as_i64().ok_or_else(|| format!("missing integer argument `{k}`"))?;
    if l < 1 {
        return Err(format!("`{k}` is 1-based"));
    }
    Ok(l as usize)
}



impl App {
    /// Called every frame: accept new calls, resolve waiting ones.
    /// Take agent calls and answer the finished ones. Runs in
    /// [`eframe::App::logic`], so agents get answers even while the window is
    /// covered or minimized (no frames are painted then).
    pub(super) fn automation_logic(&mut self, ctx: &eframe::egui::Context) {
        self.run_allowed();
        if self.auto.rx.is_none() {
            return;
        }
        let mut asks = false;
        while let Some(call) = self.auto.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            let Some(tool) = crate::automation::find(&call.tool) else {
                let _ = call.reply.send(Err(crate::automation::unknown(&call.tool)));
                continue;
            };
            if tool.risk == Risk::Run && !call.auto && !self.agent_actions_allowed() {
                self.auto.approvals.push_back(call);
                asks = true;
                continue;
            }
            self.dispatch(call);
        }
        // A module may answer for the person (Ultimate's Automation mode):
        // now, before a frame is painted. Later, the question's window flashes
        // up empty — its title only — and is gone, at every command.
        if asks {
            self.modules_poll();
            self.run_allowed();
        }
        self.screen_watch(ctx);
        self.resolve_waiting();
        self.screenshots_pending(ctx);
        if !self.auto.waiting.is_empty() || !self.auto.approvals.is_empty() || !self.auto.shots.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    /// What the window shows, coarsely: tabs and the active one, the tool
    /// windows open, the dialogs. A tool not marked `screen` must not change it.
    fn screen_signature(&self, ctx: &eframe::egui::Context) -> String {
        let tabs: Vec<String> = self.tabs.iter().map(|t| t.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| t.title().to_string())).collect();
        let l = &self.layout;
        let dialogs: Vec<String> = crate::dialog::native_windows(ctx).into_iter().map(|(t, _)| t).collect();
        format!(
            "tabs {tabs:?} active {} | project {} bottom {} {:?} {:?} side {:?} right {:?} | dialogs {dialogs:?}",
            self.active, l.show_project, l.show_bottom, l.bottom, l.module_bottom, l.module_window, l.module_right
        )
    }

    /// A few frames after an unmarked tool ran: did the screen change? Then
    /// it should be marked `screen` (flows running side by side take the
    /// screen in turn for those): a WARN in kernway's log, once per tool.
    /// The person acting meanwhile can cause it too — hence "seems".
    fn screen_watch(&mut self, ctx: &eframe::egui::Context) {
        let Some(w) = &self.auto.screen_watch else { return };
        if ctx.cumulative_pass_nr() < w.at_pass {
            ctx.request_repaint();
            return;
        }
        let w = self.auto.screen_watch.take().unwrap();
        let now = self.screen_signature(ctx);
        if now != w.before {
            crate::applog::log(
                crate::applog::Level::Warn,
                "mcp",
                &format!("tool {} seems to change the screen but is not marked `screen` (its McpTool: screen: true / .on_screen()); flows running side by side may clash. Before: {} — after: {now}", w.tool, w.before),
            );
            self.auto.screen_warned.push(w.tool);
        }
    }

    /// The approval prompt for commands that start processes (painted frames only).
    pub(super) fn automation_frame(&mut self, ctx: &eframe::egui::Context) {
        if self.auto.rx.is_some() {
            self.approval_dialog(ctx);
        }
    }

    /// A screenshot waits for a frame the window does not draw (covered,
    /// minimized): un-minimize it and lift it above the other windows without
    /// focusing it; back to the normal level once captured.
    fn screenshots_pending(&mut self, ctx: &eframe::egui::Context) {
        use eframe::egui::{ViewportCommand as C, ViewportId, WindowLevel};
        use std::sync::atomic::Ordering;
        for (since, taken, vp, lifted) in &mut self.auto.shots {
            if !taken.load(Ordering::Relaxed) && !*lifted && since.elapsed() > Duration::from_millis(300) {
                for v in [*vp, ViewportId::ROOT] {
                    ctx.send_viewport_cmd_to(v, C::Minimized(false));
                    ctx.send_viewport_cmd_to(v, C::WindowLevel(WindowLevel::AlwaysOnTop));
                }
                *lifted = true;
            }
            ctx.request_repaint_of(*vp);
        }
        let (done, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.auto.shots).into_iter().partition(|(since, taken, ..)| taken.load(Ordering::Relaxed) || since.elapsed() > Duration::from_secs(10));
        self.auto.shots = waiting;
        for (_, _, vp, lifted) in done {
            if lifted {
                for v in [vp, ViewportId::ROOT] {
                    ctx.send_viewport_cmd_to(v, C::WindowLevel(WindowLevel::Normal));
                }
            }
        }
    }

    /// Tests: call an MCP tool as the bridge would; the answer arrives on the receiver.
    pub fn mcp_call_for_test(&mut self, tool: &str, args: J) -> std::sync::mpsc::Receiver<Result<J, String>> {
        if self.auto.rx.is_none() {
            // No bridge in tests: an idle channel keeps the waiting calls resolved every frame.
            self.auto.rx = Some(std::sync::mpsc::channel().1);
        }
        let (reply, rx) = std::sync::mpsc::channel();
        self.dispatch(Call { tool: tool.into(), args, reply, auto: false, due: Default::default() });
        rx
    }

    /// Tests: the tools found changing the screen without being marked `screen`.
    pub fn screen_warnings_for_test(&self) -> Vec<String> {
        self.auto.screen_warned.clone()
    }

    /// Tests: call an MCP tool as an agent does — a Run action waits for the
    /// person's approval ("Allow agent action?") like one from the bridge.
    pub fn mcp_call_as_agent_for_test(&mut self, tool: &str, args: J) -> std::sync::mpsc::Receiver<Result<J, String>> {
        self.mcp_call_from_agent_for_test(tool, args, false)
    }

    /// Tests: the same from an agent in auto mode (`auto`) or not.
    pub fn mcp_call_from_agent_for_test(&mut self, tool: &str, args: J, auto: bool) -> std::sync::mpsc::Receiver<Result<J, String>> {
        let rx = self.mcp_call_for_test("app_state", J::Null);
        drop(rx);
        let (reply, rx) = std::sync::mpsc::channel();
        let call = Call { tool: tool.into(), args, reply, auto, due: Default::default() };
        if crate::automation::find(tool).is_some_and(|t| t.risk == Risk::Run) && !call.auto && !self.agent_actions_allowed() {
            self.auto.approvals.push_back(call);
        } else {
            self.dispatch(call);
        }
        rx
    }

    /// The Local History tools, run when the recorder is idle.
    fn history_tool(&mut self, tool: &str, a: &J) -> Result<J, String> {
        match tool {
            "local_history" => {
                let p = a["path"].as_str().map(|p| self.abs(p));
                let v = self.history_find_json(p.as_deref(), a["limit"].as_u64().unwrap_or(50) as usize, a["query"].as_str(), a["symbol"].as_str())?;
                if a["show"].as_bool() == Some(true) {
                    let target = p.or_else(|| self.project.as_ref().map(|x| x.root.clone()));
                    if let Some(t) = target {
                        self.history_open(&t);
                    }
                }
                Ok(v)
            }
            "local_history_diff" => {
                let p = a["path"].as_str().map(|p| self.abs(p));
                self.history_diff_json(p.as_deref(), arg_str(a, "id")?, a["to_now"].as_bool() == Some(true))
            }
            "local_history_checkpoint" => {
                let label = a["label"].as_str().unwrap_or("Checkpoint");
                let request = a["request"].as_str().map(str::to_string).or_else(|| Some(label.to_string()));
                let id = self.history_decision_begin(request, false);
                if let Some(d) = self.history.decision.as_mut() {
                    d.label = Some(label.to_string());
                }
                Ok(json!({ "decision": id, "note": "the edits that follow are recorded in this decision until the next checkpoint (or 30 minutes without edits); undo them all with local_history_undo" }))
            }
            "local_history_undo" => self.history_undo(arg_str(a, "id")?, a["force"].as_bool() == Some(true)),
            "local_history_snapshot" => {
                let p = a["path"].as_str().map(|p| self.abs(p));
                let (d, n) = self.history_snapshot(p.as_deref(), a["label"].as_str().unwrap_or("Snapshot"))?;
                Ok(json!({ "decision": d, "files": n, "note": "restore with local_history_restore id = this decision" }))
            }
            "local_history_restore" => {
                let p = a["path"].as_str().map(|p| self.abs(p));
                self.history_restore(p.as_deref(), arg_str(a, "id")?)
            }
            _ => {
                let p = self.existing(arg_str(a, "path")?).unwrap_or_else(|_| self.abs(a["path"].as_str().unwrap_or("")));
                let id = arg_str(a, "id")?;
                let label = match a["symbol"].as_str() {
                    Some(sym) => self.history_revert_symbol(&p, id, sym)?,
                    None => self.history_revert(&p, id)?,
                };
                Ok(json!({ "path": p, "reverted_to": label, "symbol": a["symbol"] }))
            }
        }
    }

    fn dispatch(&mut self, call: Call) {
        self.status = format!("Agent: {}", call.tool);
        // Watch what an unmarked tool does to the screen; a marked one
        // changes it anyway (nothing to tell apart meanwhile).
        let ctx = self.ctx.clone();
        match crate::automation::find(&call.tool) {
            Some(t) if t.screen => self.auto.screen_watch = None,
            Some(_) if self.auto.screen_watch.is_none() && !self.auto.screen_warned.contains(&call.tool) => {
                self.auto.screen_watch = Some(ScreenWatch { tool: call.tool.clone(), before: self.screen_signature(&ctx), at_pass: ctx.cumulative_pass_nr() + 3 });
            }
            _ => {}
        }
        // Tools that run a command, which may write files kernway does not
        // see being written: Local History records them under the command.
        let command = match call.tool.as_str() {
            "run_task" => call.args["command"].as_str().map(String::from),
            "terminal_send" => call.args["text"].as_str().map(String::from),
            "run_build" => Some(call.args["command"].as_str().unwrap_or("build").to_string()),
            "shell_debug_real" => call.args["path"].as_str().map(|p| format!("run {p}")),
            _ => None,
        };
        if let Some(c) = command {
            self.history_command(&call.tool, &c);
        }
        match self.exec(&call.tool, &call.args, &call.reply) {
            Ok(Outcome::Done(v)) => {
                let _ = call.reply.send(Ok(v));
            }
            Ok(Outcome::Later(what, timeout)) => {
                let deadline = Instant::now() + timeout.min(crate::automation::LONGEST_WAIT);
                // The connection waits as long as the tool does.
                *call.due.lock().unwrap_or_else(|e| e.into_inner()) = Some(deadline);
                self.auto.waiting.push(Waiting { what, reply: call.reply, deadline });
            }
            Ok(Outcome::Deferred) => {}
            Err(e) => {
                let _ = call.reply.send(Err(e));
            }
        }
    }

    /// The person allowed agents' run actions: in this project (kept in its
    /// workspace.json), or — no project open — until kernway closes.
    fn agent_actions_allowed(&self) -> bool {
        self.auto.allow_run || self.project.as_ref().is_some_and(|p| crate::workspace::agent_actions_allowed(&p.root))
    }

    /// The waiting action allowed this once, for Automation mode (see
    /// [`crate::module::UiHost::allow_agent_action_once`]): run, nothing
    /// kept — the permission in workspace.json is the person's own click.
    pub(super) fn allow_waiting_action_once(&mut self) -> Option<String> {
        let call = self.auto.approvals.pop_front()?;
        let tool = call.tool.clone();
        self.auto.allowed.push(call);
        Some(tool)
    }

    /// Run what a module allowed, outside its poll.
    fn run_allowed(&mut self) {
        for call in std::mem::take(&mut self.auto.allowed) {
            self.log(format!("[agent] allowed once (Automation mode): {}", call.tool));
            self.dispatch(call);
        }
    }

    /// "An agent wants to run …" — Deny / Allow. Asked the first time in a
    /// project only: Allow also allows the later ones there.
    fn approval_dialog(&mut self, ctx: &eframe::egui::Context) {
        use crate::dialog::{self, Outcome as O, Role};
        let Some(call) = self.auto.approvals.front() else { return };
        let what = match call.tool.as_str() {
            "debug_start" => format!(
                "Start debugging \"{}\"",
                call.args["name"].as_str().map(String::from).unwrap_or_else(|| "the selected configuration".into())
            ),
            "run_task" => format!("Run a command:\n\n{}", call.args["command"].as_str().unwrap_or("")),
            "git_push" => format!("Push the current branch to its remote{}", if call.args["force"] == true { " (force with lease)" } else { "" }),
            "git_pull" => "Pull (Update Project) from the remote".to_string(),
            "coverage_run" => "Run the project's tests with code coverage".to_string(),
            "db_simulate" => format!(
                "Simulate {} on \"{}\" (queries run read-only; writes are previewed, never executed)",
                call.args["program"].as_str().unwrap_or(""),
                call.args["connection"].as_str().unwrap_or("")
            ),
            "shell_simulate" => format!(
                "Simulate {} on {} (read-only commands run there; commands that change something are previewed, never run)",
                call.args["path"].as_str().unwrap_or(""),
                call.args["target"].as_str().unwrap_or("local")
            ),
            other => format!("Run `{other}`"),
        };
        let pending = self.auto.approvals.len();
        let root = self.project.as_ref().map(|p| p.root.clone());
        let out = dialog::show(
            ctx,
            "automation-approval",
            "Allow agent action?",
            dialog::Size::Small,
            &[("Deny", Role::Normal), ("Allow", Role::Primary)],
            &[true, true],
            |ui| {
                if pending > 1 {
                    ui.weak(format!("{} more waiting", pending - 1));
                }
            },
            |ui| {
                ui.label(eframe::egui::RichText::new("An agent connected through MCP wants to:").strong());
                ui.add_space(8.0);
                ui.add(eframe::egui::Label::new(eframe::egui::RichText::new(&what).monospace()).wrap());
                ui.add_space(10.0);
                let note = if root.is_some() {
                    "Allow: agents' later actions in this project (debug, run, push…) run without asking. Kept in .kernway/workspace.json; to be asked again: agent chat ▸ agent menu ▸ Ask before agent actions."
                } else {
                    "Allow: agents' later actions run without asking until kernway closes."
                };
                ui.add(eframe::egui::Label::new(eframe::egui::RichText::new(note).small().color(crate::theme::palette().muted)).wrap());
            },
        );
        let allow = match out {
            O::Clicked(1) => true,
            O::Clicked(_) | O::Closed => false,
            O::None => return,
        };
        let call = self.auto.approvals.pop_front().unwrap();
        if !allow {
            // Only this one: the next action asks again.
            let _ = call.reply.send(Err("the user denied this action".into()));
            return;
        }
        match &root {
            Some(r) => {
                if let Err(e) = crate::workspace::set_agent_actions_allowed(r, true) {
                    self.log(format!("[agent] could not keep the permission in .kernway/workspace.json: {e}"));
                    self.auto.allow_run = true;
                }
            }
            None => self.auto.allow_run = true,
        }
        self.log("[agent] agents' run actions allowed without asking from now on".to_string());
        self.dispatch(call);
        for c in std::mem::take(&mut self.auto.approvals) {
            self.dispatch(c);
        }
    }

    fn resolve_waiting(&mut self) {
        let now = Instant::now();
        let waiting = std::mem::take(&mut self.auto.waiting);
        for w in waiting {
            let done: Option<Result<J, String>> = match &w.what {
                Wait::Module { module, token } => self.modules_mcp_wait(module, *token),
                Wait::Index(slot) => slot.lock().unwrap_or_else(|e| e.into_inner()).take(),
                Wait::Nav { id } => self.nav.replies.remove(id),
                Wait::Fixes { id } => self.insight.fix_replies.remove(id),
                Wait::History { tool, args } => self.history_idle().then(|| self.history_tool(tool, args)),
                Wait::Problems { path, asked } => {
                    let fresh = self.insight_reported_since(path);
                    // rust-analyzer first reports a file clean while it still loads the project, then
                    // again with what it found: a clean report is the answer once 3 s pass without a newer one.
                    let quiet = self.insight_reported_at(path).is_some_and(|t| t.elapsed() > std::time::Duration::from_secs(3));
                    let done = fresh && (self.insight_has_problems(path) || quiet);
                    // A server that reports nothing for a clean file: what there is after a while.
                    (done || asked.elapsed() > std::time::Duration::from_secs(20)).then(|| Ok(self.insight_problems_json(path, fresh)))
                }
                Wait::Reformat { path, version, save } => (!self.reformat_busy_for_test()).then(|| {
                    let i = self.tabs.iter().position(|t| t.path.as_deref() == Some(path.as_path())).ok_or("the tab was closed")?;
                    let changed = self.tabs[i].doc.version != *version;
                    let status = self.status.clone();
                    if changed && *save {
                        self.active = i;
                        self.save(false);
                    }
                    Ok(json!({ "path": path, "changed": changed, "saved": changed && *save, "status": status }))
                }),
            };
            match done {
                Some(r) => {
                    let _ = w.reply.send(r);
                }
                None if now >= w.deadline => {
                    let msg = match w.what {
                        Wait::Module { module, token } => self.modules_mcp_timeout(module, token).unwrap_or_else(|| Err("timed out".into())),
                        _ => Err("timed out".into()),
                    };
                    let _ = w.reply.send(msg);
                }
                None => self.auto.waiting.push(w),
            }
        }
    }

    // ---------------------------------------------------------------- helpers

    pub(super) fn abs(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.project.as_ref().map(|pr| pr.root.join(p)).unwrap_or_else(|| p.to_path_buf())
        };
        abs.canonicalize().unwrap_or(abs)
    }

    /// [`Self::abs`] for a file that must exist. A wrong path whose file name
    /// is unique in the project is corrected (agents — small models especially —
    /// often guess the package path); otherwise the error lists candidates.
    fn existing(&self, p: &str) -> Result<PathBuf, String> {
        let abs = self.abs(p);
        if abs.exists() {
            return Ok(abs);
        }
        let Some(root) = self.project.as_ref().map(|pr| pr.root.clone()) else {
            return Err(format!("{p}: no such file"));
        };
        let name = Path::new(p).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut found = vec![];
        if !name.is_empty() {
            walk(&root, &root, &name, 200, &mut found);
        }
        found.retain(|f| f.rsplit('/').next().is_some_and(|n| n.to_lowercase() == name));
        match found.as_slice() {
            [one] => Ok(root.join(one)),
            [] => {
                // Same stem with another extension, or files containing the stem.
                let stem = Path::new(&name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                let mut near = vec![];
                if stem.len() >= 3 {
                    walk(&root, &root, &stem, 8, &mut near);
                }
                Err(if near.is_empty() {
                    format!("{p}: no such file. Use list_files with a filter to find the right path.")
                } else {
                    format!("{p}: no such file. Similar files: {}", near.join(", "))
                })
            }
            many => Err(format!("{p}: no such file. Did you mean one of: {}", many.iter().take(8).cloned().collect::<Vec<_>>().join(", "))),
        }
    }

    // ---------------------------------------------------------------- commands

    fn exec(&mut self, tool: &str, a: &J, reply: &Reply) -> Result<Outcome, String> {
        // A module's tool: the module answers.
        if let Some((module, r)) = self.modules_mcp_call(tool, a) {
            return match r {
                crate::module::McpReply::Done(r) => r.map(Done),
                crate::module::McpReply::Later { token, timeout } => Ok(Later(Wait::Module { module, token }, timeout)),
            };
        }
        use Outcome::*;
        let ms = |a: &J, def: u64| Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(def));
        Ok(match tool {
            "app_focus" => {
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                Done(json!({ "focused": true }))
            }
            "app_state" => {
                let tabs: Vec<J> = self
                    .tabs
                    .iter()
                    .map(|t| json!({ "path": t.path, "modified": t.doc.dirty, "lines": t.doc.line_count(), "read_only": t.doc.is_read_only() }))
                    .collect();
                let active = self.tabs.get(self.active).map(|t| json!({ "path": t.path, "line": t.ed.cursor.0 + 1, "column": t.ed.cursor.1 + 1 }));
                Done(json!({
                    "workspace": self.project.as_ref().map(|p| &p.root),
                    "tabs": tabs, "active": active,
                    "debug": self.service("debug.state", json!({})).unwrap_or(J::Null),
                    "task_running": self.task_running(),
                    "agent_actions_allowed": self.agent_actions_allowed(),
                    "dialog_windows": crate::dialog::native_windows(&self.ctx).into_iter().map(|(t, _)| t).collect::<Vec<_>>(),
                }))
            }
            "screenshot" => {
                // The main window, or a dialog open as its own OS window (by its title).
                let dialogs = crate::dialog::native_windows(&self.ctx);
                let reply = reply.clone();
                let ppp = self.ctx.pixels_per_point();
                let taken = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let flag = std::sync::Arc::clone(&taken);
                let cb = eframe::egui::ScreenshotCallback::new(move |img| {
                    flag.store(true, std::sync::atomic::Ordering::Relaxed);
                    let _ = reply.send(encode_png(&img, ppp));
                });
                let target = a["window"].as_str().filter(|w| !w.is_empty()).and_then(|w| dialogs.iter().find(|(t, _)| t.contains(w))).map_or(eframe::egui::ViewportId::ROOT, |(_, v)| *v);
                self.auto.shots.push((std::time::Instant::now(), taken, target, false));
                match a["window"].as_str().filter(|w| !w.is_empty()) {
                    Some(w) => match dialogs.iter().find(|(t, _)| t.contains(w)) {
                        Some((title, _)) => crate::dialog::screenshot_window(&self.ctx, title, cb),
                        None => {
                            let open: Vec<&str> = dialogs.iter().map(|(t, _)| t.as_str()).collect();
                            return Err(format!("no dialog window \"{w}\" is open (open: {open:?}; drawn-in dialogs are in the main window's screenshot)"));
                        }
                    },
                    None => {
                        self.ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Screenshot(cb));
                        self.ctx.request_repaint();
                    }
                }
                Deferred
            }
            "modules" => Done(self.modules_json()),
            "show_tool_window" if self.show_module_window(arg_str(a, "name")?) => Done(json!({ "shown": a["name"] })),
            "show_tool_window" if crate::automation::RENAMED_WINDOWS.iter().any(|(old, _)| Some(*old) == a["name"].as_str()) => {
                let (old, new) = crate::automation::RENAMED_WINDOWS.iter().find(|(old, _)| Some(*old) == a["name"].as_str()).unwrap();
                return Err(format!("the `{old}` tool window was renamed to `{new}` (it moved into a module)"));
            }
            "show_tool_window" => {
                // (Module windows — "http"… — were shown by the arm above.)
                if !matches!(arg_str(a, "name")?, "project") {
                    self.layout.show_bottom = true;
                    self.layout.bottom_by_user = true;
                }
                match arg_str(a, "name")? {
                    "project" => self.layout.show_project = true,
                    "usages" => self.layout.bottom = BottomTab::Usages,
                    other => return Err(format!("unknown tool window: {other}")),
                }
                self.layout.show_bottom = true;
                self.layout.bottom_by_user = true; // visible on the welcome screen too
                Done(json!({ "shown": a["name"] }))
            }
            "open_folder" => {
                let p = self.abs(arg_str(a, "path")?);
                if !p.is_dir() {
                    return Err(format!("not a folder: {}", p.display()));
                }
                if a["new_window"].as_bool() == Some(true) {
                    let p = p.canonicalize().unwrap_or(p);
                    if let Some(w) = crate::automation::server::window_with(&p) {
                        crate::automation::server::focus(&w);
                        return Ok(Done(json!({ "opened": p, "window": "already open in another window (brought to the front)", "pid": w["pid"] })));
                    }
                    self.open_in_new_window(&p);
                    return Ok(Done(json!({ "opened": p, "window": "new", "status": self.status, "hint": "calls from inside that folder go to the new window" })));
                }
                self.open_folder(p.clone());
                if self.quick.prompt.is_some() {
                    // Leaving a quick session with work in it: the user decides first.
                    return Ok(Done(json!({ "opened": false, "waiting": "the user is asked whether to save the quick session; the folder opens after they answer" })));
                }
                self.layout.show_project = true;
                Done(json!({ "opened": p, "hint": "debug_configs lists its run / debug configurations" }))
            }
            "open_file" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let i = self.open_file(&p).ok_or_else(|| self.status.clone())?;
                if let Some(l) = a["line"].as_i64().filter(|l| *l > 0) {
                    self.tabs[i].ed.goto(l as usize - 1, 0);
                }
                Done(json!({ "path": p, "lines": self.tabs[i].doc.line_count(), "read_only": self.tabs[i].doc.is_read_only() }))
            }
            "close_file" => {
                let all = a["all"].as_bool().unwrap_or(false);
                let path = a["path"].as_str().filter(|p| !p.is_empty());
                if !all && path.is_none() {
                    return Err("give `path` (a file's tab) or all=true".into());
                }
                let want = path.map(|p| self.abs(p));
                let mut closed = 0;
                // From the end: closing shifts the tabs after it.
                for i in (0..self.tabs.len()).rev() {
                    if all || self.tabs[i].path.is_some() && self.tabs[i].path == want {
                        self.close_tab(i);
                        closed += 1;
                    }
                }
                if closed == 0 && !all {
                    return Err(format!("no tab shows {}", path.unwrap_or_default()));
                }
                let open: Vec<String> = self.tabs.iter().filter_map(|t| t.path.as_ref().map(|p| p.display().to_string())).collect();
                Done(json!({ "closed": closed, "open": open }))
            }
            "read_file" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let start = a["start_line"].as_u64().unwrap_or(1).max(1) as usize - 1;
                let count = a["line_count"].as_u64().unwrap_or(200).clamp(1, 2000) as usize;
                // Prefer the open tab (shows unsaved edits).
                let owned;
                let doc = match self.tabs.iter().find(|t| t.path.as_deref() == Some(&p)) {
                    Some(t) => &t.doc,
                    None => {
                        owned = crate::buffer::Document::open(&p, || {}).map_err(|e| format!("{e:#}"))?;
                        wait_indexed(&owned);
                        &owned
                    }
                };
                let total = doc.line_count();
                let mut text = String::new();
                for i in start..(start + count).min(total) {
                    let l = doc.line(i);
                    let l: String = l.chars().take(2000).collect();
                    text.push_str(&format!("{:>6}| {}\n", i + 1, l.trim_end_matches(['\n', '\r'])));
                }
                Done(json!({ "path": p, "total_lines": total, "start_line": start + 1, "text": text }))
            }
            "search_file" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let q = arg_str(a, "query")?;
                let max = a["max_results"].as_u64().unwrap_or(50).clamp(1, 1000) as usize;
                let cs = a["case_sensitive"].as_bool().unwrap_or(false);
                let doc = crate::buffer::Document::open(&p, || {}).map_err(|e| format!("{e:#}"))?;
                wait_indexed(&doc);
                let mut hits = vec![];
                let mut from = (0, 0);
                while hits.len() < max {
                    let Some((l, c, _)) = crate::buffer::find(&doc, q, from, cs) else { break };
                    if (l, c) < from {
                        break; // wrapped around
                    }
                    let text: String = doc.line(l).chars().take(300).collect();
                    hits.push(json!({ "line": l + 1, "column": c + 1, "text": text.trim_end() }));
                    from = (l, c + 1);
                }
                Done(json!({ "path": p, "matches": hits, "truncated": hits.len() >= max }))
            }
            "list_files" => {
                let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no folder is open (use open_folder)")?;
                let filter = a["filter"].as_str().unwrap_or("").to_lowercase();
                let max = a["max_results"].as_u64().unwrap_or(500).clamp(1, 20_000) as usize;
                let mut out = vec![];
                walk(&root, &root, &filter, max, &mut out);
                Done(json!({ "root": root, "files": out, "truncated": out.len() >= max }))
            }
            "edit_file" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let (s, e) = (arg_line(a, "start_line")?, a["end_line"].as_i64().ok_or("missing `end_line`")?);
                let text = arg_str(a, "text")?;
                let i = self.open_file(&p).ok_or_else(|| self.status.clone())?;
                let tab = &mut self.tabs[i];
                if tab.doc.is_read_only() {
                    return Err("this file is too large to edit (opened read-only)".into());
                }
                let n = tab.doc.line_count();
                if s > n + 1 || (e as usize) > n || e < s as i64 - 1 {
                    return Err(format!("line range {s}..={e} is outside the file (1..={n})"));
                }
                let from = tab.doc.char_idx(s - 1, 0);
                let to = if e >= s as i64 {
                    if (e as usize) < n { tab.doc.char_idx(e as usize, 0) } else { tab.doc.rope().map(|r| r.len_chars()).unwrap_or(from) }
                } else {
                    from
                };
                let mut new = text.to_string();
                if !new.is_empty() && !new.ends_with('\n') && (e as usize) < n {
                    new.push('\n');
                }
                let now = self.ctx.input(|i| i.time);
                tab.doc.checkpoint(0, now, tab.ed.cursor);
                tab.ed.invalidate_from(s - 1);
                tab.doc.remove(from, to);
                tab.doc.insert(from, &new);
                tab.ed.goto(s - 1, 0);
                self.active = i;
                self.history_mcp_edit();
                self.history_label(&p, format!("Agent (MCP): {tool}"));
                if a["save"].as_bool() != Some(false) {
                    self.save(false);
                }
                Done(json!({ "path": p, "lines": self.tabs[i].doc.line_count(), "saved": !self.tabs[i].doc.dirty }))
            }
            "find_in_files" | "replace_in_files" => {
                let q = crate::search::Query {
                    text: arg_str(a, "query")?.to_string(),
                    regex: a["regex"].as_bool().unwrap_or(false),
                    case: a["case_sensitive"].as_bool().unwrap_or(false),
                    words: a["words"].as_bool().unwrap_or(false),
                    mask: a["mask"].as_str().unwrap_or("").to_string(),
                    names: false,
                };
                let root = match a["path"].as_str() {
                    Some(p) => self.existing(p)?,
                    None => self.project.as_ref().map(|p| p.root.clone()).ok_or("no folder is open (use open_folder)")?,
                };
                let max = a["max_results"].as_u64().unwrap_or(if tool == "find_in_files" { 200 } else { 2000 }).clamp(1, 2000) as usize;
                let hits = self.find_in_files_now(&root, &q, max)?;
                if tool == "find_in_files" {
                    let rows: Vec<J> = hits.iter().map(|h| json!({ "path": h.path, "line": h.line + 1, "column": h.col + 1, "text": h.text.trim_end() })).collect();
                    return Ok(Done(json!({ "matches": rows, "truncated": hits.len() >= max })));
                }
                let with = arg_str(a, "with")?.to_string();
                let n: usize = hits.iter().map(|h| h.ranges.len()).sum();
                let mut files: Vec<PathBuf> = hits.iter().map(|h| h.path.clone()).collect();
                files.dedup();
                if a["dry_run"].as_bool().unwrap_or(false) {
                    return Ok(Done(json!({ "occurrences": n, "files": files, "dry_run": true })));
                }
                let (count, changed) = self.replace_in_files(&q, &with, &files, true);
                Done(json!({ "replaced": count, "files_changed": changed, "files": files }))
            }
            "replace_in_file" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let (old, new) = (arg_str(a, "old")?, arg_str(a, "new")?);
                if old.is_empty() {
                    return Err("`old` must not be empty".into());
                }
                let i = self.open_file(&p).ok_or_else(|| self.status.clone())?;
                let tab = &mut self.tabs[i];
                if tab.doc.is_read_only() {
                    return Err("this file is too large to edit (opened read-only)".into());
                }
                let text: String = tab.doc.rope().map(|r| r.to_string()).unwrap_or_default();
                let hits: Vec<usize> = text.match_indices(old).map(|(b, _)| b).collect();
                let all = a["all"].as_bool() == Some(true);
                match hits.len() {
                    0 => {
                        // Help the model: a whitespace-insensitive near miss tells it what to quote.
                        let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
                        let hint = if squash(&text).contains(&squash(old)) { " (it differs only in whitespace/indentation — copy the text exactly from read_file)" } else { "" };
                        return Err(format!("`old` was not found in {}{hint}", p.display()));
                    }
                    n if n > 1 && !all => return Err(format!("`old` appears {n} times — add surrounding lines to make it unique, or pass all=true")),
                    _ => {}
                }
                let now = self.ctx.input(|i| i.time);
                let first_line = text[..hits[0]].matches('\n').count();
                tab.doc.checkpoint(0, now, tab.ed.cursor);
                tab.ed.invalidate_from(first_line);
                // Replace from the end so earlier byte offsets stay valid.
                for &b in hits.iter().rev().take(if all { usize::MAX } else { 1 }) {
                    let from = text[..b].chars().count();
                    let to = from + old.chars().count();
                    tab.doc.remove(from, to);
                    tab.doc.insert(from, new);
                }
                tab.ed.goto(first_line, 0);
                self.active = i;
                self.history_mcp_edit();
                self.history_label(&p, format!("Agent (MCP): {tool}"));
                if a["save"].as_bool() != Some(false) {
                    self.save(false);
                }
                Done(json!({ "path": p, "replacements": if all { hits.len() } else { 1 }, "line": first_line + 1, "saved": !self.tabs[i].doc.dirty }))
            }
            "code_search" | "code_symbols" | "code_explore" => {
                let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no folder is open (use open_folder)")?;
                // Off the UI thread: the first answer in a big project may wait
                // for the indexing that opening it started.
                let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
                let timeout = ms(a, 600_000);
                let (out, tool, a) = (slot.clone(), tool.to_string(), a.clone());
                std::thread::spawn(move || {
                    let n = |k: &str, d: u64, max: u64| a[k].as_u64().unwrap_or(d).clamp(1, max) as usize;
                    let r = crate::codeindex::Index::open(&root).and_then(|mut ix| {
                        ix.update()?;
                        match tool.as_str() {
                            "code_search" => ix.search(arg_str(&a, "query")?, n("limit", 10, 50)),
                            "code_symbols" => ix.symbols(arg_str(&a, "name")?, a["like"].as_bool().unwrap_or(false), n("limit", 30, 200)),
                            _ => ix.explore(arg_str(&a, "name")?, n("max_lines", 120, 1000)),
                        }
                    });
                    *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                });
                Later(Wait::Index(slot), timeout)
            }
            "code_index_state" => {
                let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no folder is open (use open_folder)")?;
                let state = match crate::codeindex::progress(&root) {
                    Some(crate::codeindex::Progress::Ready { files, symbols }) => json!({ "ready": true, "files": files, "symbols": symbols }),
                    Some(p) => json!({ "ready": false, "doing": format!("{p:?}") }),
                    None => json!({ "ready": false, "doing": "not indexed yet (code_search builds it)" }),
                };
                let suggestions: Vec<J> = self.index_suggestions().into_iter().map(|s| json!({ "path": s.path, "why": s.why })).collect();
                let mut state = state;
                if let Some(n) = crate::codeindex::note(&root) {
                    state["note"] = json!(n);
                }
                // kernway-lang's compiler, as the index and the editor find it.
                state["kwl"] = match crate::lsp::servers::Server::Kwl.found_for(&root) {
                    Some((p, by)) => json!({ "path": p, "from": by }),
                    None => json!({ "path": null, "how": crate::lsp::servers::Server::Kwl.install_note() }),
                };
                Done(json!({ "project": root, "index": state, "worktrees_not_indexed": crate::git::worktrees_inside_rel(&root), "linked": crate::codeindex::linked(&root), "suggestions": suggestions }))
            }
            "code_index_set" => {
                let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no folder is open (use open_folder)")?;
                let mut linked: Vec<String> = vec![];
                for p in a["linked"].as_array().ok_or("give linked: [\"../other\", …]")? {
                    let p = p.as_str().ok_or("linked: paths as text")?;
                    match super::code_index_ui::check_folder(&root, &linked, p)? {
                        Some(rel) => linked.push(rel),
                        None => {}
                    }
                }
                self.set_linked_folders(linked.clone())?;
                Done(json!({ "linked": linked, "indexing": true }))
            }
            "code_index_dialog" => {
                self.open_code_index_form();
                Done(json!({ "opened": "Code Index" }))
            }
            "code_navigate" => {
                let p = self.existing(arg_str(a, "path")?)?;
                // Without a language server, declarations still come from the code index.
                let server = match crate::lsp::servers::Server::for_path(&p) {
                    Some(s) => Some(s),
                    None if a["action"] == "declaration" => None,
                    None => return Err("no language server for this kind of file".into()),
                };
                if let Some(server) = server
                    && !server.installed()
                {
                    self.nav_open(&p, 0, 0);
                    self.nav_ask(super::code_nav::Ask::Declaration); // shows the install question
                    return Err(format!("{} is not installed — the user was asked to install it in the window ({})", server.name(), server.install_note()));
                }
                let i = self.open_file(&p).ok_or("cannot open the file")?;
                self.active = i;
                // A symbol as a whole word (`total` is not in `order_total`).
                let word_at = |l: &str, sym: &str| -> Option<usize> {
                    let ident = |c: char| c.is_alphanumeric() || c == '_';
                    l.match_indices(sym).find(|(b, _)| !l[..*b].ends_with(ident) && !l[b + sym.len()..].starts_with(ident)).map(|(b, _)| l[..b].chars().count())
                };
                let text = || self.tabs[i].doc.rope().map(|r| r.to_string()).unwrap_or_default();
                let (line, col) = match (a["line"].as_u64(), a["column"].as_u64(), a["symbol"].as_str()) {
                    (Some(l), Some(c), _) => (l.saturating_sub(1) as usize, c.saturating_sub(1) as usize),
                    // "order_total on line 6": its column there, else anywhere in the file.
                    (Some(l), None, Some(sym)) => {
                        let t = text();
                        let n = l.saturating_sub(1) as usize;
                        match t.lines().nth(n).and_then(|x| word_at(x, sym)) {
                            Some(c) => (n, c),
                            None => t.lines().enumerate().find_map(|(n, x)| word_at(x, sym).map(|c| (n, c))).ok_or_else(|| format!("{sym} not found in the file"))?,
                        }
                    }
                    (Some(l), None, None) => (l.saturating_sub(1) as usize, 0),
                    (None, _, Some(sym)) => text().lines().enumerate().find_map(|(n, x)| word_at(x, sym).map(|c| (n, c))).ok_or_else(|| format!("{sym} not found in the file"))?,
                    _ => return Err("give line (and column) or symbol".into()),
                };
                self.tabs[i].ed.goto(line, col);
                let what: &'static str = match arg_str(a, "action")? {
                    "declaration" => "declaration",
                    "implementation" => "implementation",
                    "usages" => "usages",
                    "callers" => "callers",
                    "callees" => "callees",
                    x => return Err(format!("unknown action {x}")),
                };
                let id = self.nav_tool(what);
                Later(Wait::Nav { id }, ms(a, 120_000))
            }
            "code_fixes" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let server = crate::lsp::servers::Server::for_path(&p).ok_or("no language server for this kind of file")?;
                if !server.installed() {
                    return Err(format!("{} is not installed — Go to Declaration in the editor offers to install it ({})", server.name(), server.install_note()));
                }
                let i = self.open_file(&p).ok_or("cannot open the file")?;
                self.active = i;
                let path = self.tabs[i].path.clone().unwrap_or(p);
                let line = a["line"].as_u64().ok_or("give line")?.saturating_sub(1) as usize;
                // Column: given, else the first problem on the line, else its first non-blank character.
                let col = match a["column"].as_u64() {
                    Some(c) => c.saturating_sub(1) as usize,
                    None => self.insight_problems(i).iter().find(|q| q.line == line).map(|q| q.col).unwrap_or_else(|| self.tabs[i].doc.line(line).chars().take_while(|c| c.is_whitespace()).count()),
                };
                let id = self.insight_fixes_tool(path, line, col, a["apply"].as_str().map(str::to_string));
                Later(Wait::Fixes { id }, ms(a, 120_000))
            }
            // Answered once the recorder wrote what came before (an edit just made is listed).
            "local_history" => Later(Wait::History { tool: "local_history", args: a.clone() }, ms(a, 30_000)),
            "local_history_diff" => Later(Wait::History { tool: "local_history_diff", args: a.clone() }, ms(a, 30_000)),
            "local_history_revert" => Later(Wait::History { tool: "local_history_revert", args: a.clone() }, ms(a, 30_000)),
            "local_history_checkpoint" => Later(Wait::History { tool: "local_history_checkpoint", args: a.clone() }, ms(a, 30_000)),
            "local_history_undo" => Later(Wait::History { tool: "local_history_undo", args: a.clone() }, ms(a, 30_000)),
            "local_history_snapshot" => Later(Wait::History { tool: "local_history_snapshot", args: a.clone() }, ms(a, 120_000)),
            "local_history_restore" => Later(Wait::History { tool: "local_history_restore", args: a.clone() }, ms(a, 120_000)),
            "reformat_code" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let i = self.open_file(&p).ok_or_else(|| self.status.clone())?;
                self.active = i;
                let version = self.tabs[i].doc.version;
                self.status.clear();
                self.reformat_active();
                if !self.reformat_busy_for_test() && self.tabs[i].doc.version == version && self.status.starts_with("Reformat Code:") {
                    return Err(self.status.clone());
                }
                Later(Wait::Reformat { path: p, version, save: a["save"].as_bool().unwrap_or(true) }, ms(a, 120_000))
            }
            "code_problems" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let server = crate::lsp::servers::Server::for_path(&p).ok_or("no language server for this kind of file")?;
                if !server.installed() {
                    return Err(format!("{} is not installed — Go to Declaration in the editor offers to install it ({})", server.name(), server.install_note()));
                }
                let i = self.open_file(&p).ok_or("cannot open the file")?;
                self.active = i;
                let path = self.tabs[i].path.clone().unwrap_or(p);
                Later(Wait::Problems { path, asked: std::time::Instant::now() }, ms(a, 60_000))
            }
            "project_info" => {
                let root = self.project.as_ref().map(|p| p.root.clone()).ok_or("no folder is open (use open_folder)")?;
                let info = crate::build::detect(&root);
                let mut j = info.to_json();
                // A ready answer to the most common question (small models miscount lists).
                if let Some(mods) = j["modules"].as_array() {
                    let apps: Vec<J> = mods.iter().filter(|m| m["app"] == true).map(|m| m["name"].clone()).collect();
                    j["applications"] = json!(apps);
                }
                if let Some(svc) = crate::workspace::ProjectDir::new(&root).get_key(crate::workspace::PROJECT, "project").map(|p| p["services"].clone()) {
                    j["composeServices"] = svc;
                }
                Done(j)
            }
            // Not a tool (an old name says what it became), or one nobody implements.
            other if crate::automation::find(other).is_none() => return Err(crate::automation::unknown(other)),
            other => return Err(format!("tool `{other}` is registered but not implemented")),
        })
    }
}

/// Big files are indexed in the background: give it a moment so line numbers are complete.
fn wait_indexed(doc: &crate::buffer::Document) {
    if let crate::buffer::Storage::Mapped(m) = &doc.storage {
        let end = Instant::now() + Duration::from_secs(20);
        while m.progress() < 1.0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn walk(root: &Path, dir: &Path, filter: &str, max: usize, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if out.len() >= max {
            return;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        if p.is_dir() {
            if !name.starts_with('.') && !crate::project::IGNORED_DIRS.contains(&name.as_str()) {
                walk(root, &p, filter, max, out);
            }
        } else {
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            if filter.is_empty() || rel.to_lowercase().contains(filter) {
                out.push(rel);
            }
        }
    }
}

/// Screenshot → PNG (downscaled to logical size on HiDPI screens to keep it small).
fn encode_png(img: &eframe::egui::ColorImage, ppp: f32) -> Result<J, String> {
    let [w, h] = img.size;
    let step = if ppp >= 1.75 { 2 } else { 1 };
    let (ow, oh) = (w / step, h / step);
    let mut rgba = Vec::with_capacity(ow * oh * 4);
    for y in 0..oh {
        for x in 0..ow {
            // Box filter over step×step pixels.
            let mut acc = [0u32; 4];
            for dy in 0..step {
                for dx in 0..step {
                    let c = img.pixels[(y * step + dy) * w + x * step + dx].to_srgba_unmultiplied();
                    for k in 0..4 {
                        acc[k] += c[k] as u32;
                    }
                }
            }
            let n = (step * step) as u32;
            rgba.extend(acc.iter().map(|v| (v / n) as u8));
        }
    }
    let mut png = vec![];
    {
        let mut enc = png::Encoder::new(&mut png, ow as u32, oh as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    Ok(json!({ "png_base64": crate::automation::base64(&png), "width": ow, "height": oh }))
}
