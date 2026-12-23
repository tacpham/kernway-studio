//! The Events window's agent picker: what Claude Code runs in the background
//! for this project — each workflow run and its agents, each background
//! agent, each background shell job — and, for the one picked, its log as it
//! is written (what it is doing now), with its state, k/N, elapsed time and
//! an estimate of the time left.
//!
//! Shown when the Agent chat lets Claude Code run many agents
//! (`.kernway/agent.json` `"agents": "many"`, the default). The files are
//! Claude Code's own, read only (src/agent/background.rs); they are watched,
//! not read on a timer: a change marks the view stale and asks for a frame,
//! and the view reads them again then (at most once a second while agents
//! write). Reload (the window's title bar, the log's menu) reads them now.

use super::Debug;
use crate::agent::background::{self as bg, AgentState, JobEnd, LogLine, RunState, Snapshot};
use crate::chrome::{self, Icon};
use crate::module::Host;
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// What the Events window shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Source {
    /// The probes' events (SQL, HTTP…) of the debug session.
    #[default]
    Probes,
    Run(String),
    RunAgent(String, String),
    Agent(String),
    Job(String),
}

/// The log of what is picked, read with the snapshot.
#[derive(Default)]
enum Log {
    #[default]
    None,
    Agent(Vec<LogLine>),
    Job(Vec<String>),
}

#[derive(Default)]
pub(super) struct AgentWork {
    pub(super) source: Source,
    root: Option<PathBuf>,
    watch: Option<bg::Watch>,
    snap: Snapshot,
    log: Log,
    read_at: Option<Instant>,
    /// `.kernway/agent.json`'s time and what it said (many agents or not).
    many: (Option<SystemTime>, bool),
    /// Ended items shown in the picker beyond the newest few.
    show_all: bool,
}

/// Lines of a log kept (the end of it: what it is doing now).
const LOG_LINES: usize = 300;
/// Ended items listed in the picker per group (running ones always are).
const ENDED: usize = 6;

fn agent_color(s: &AgentState) -> Color32 {
    let pal = palette();
    match s {
        AgentState::Running => pal.accent,
        AgentState::Done => pal.ok,
        AgentState::Unfinished => pal.attention,
        AgentState::Stopped | AgentState::Failed(_) => pal.danger,
    }
}

fn run_color(s: &RunState) -> Color32 {
    let pal = palette();
    match s {
        RunState::Running => pal.accent,
        RunState::Completed => pal.ok,
        RunState::Killed | RunState::Failed(_) => pal.danger,
    }
}

fn job_color(e: &Option<JobEnd>) -> Color32 {
    let pal = palette();
    match e {
        None => pal.accent,
        Some(JobEnd::Exited(0)) => pal.ok,
        Some(_) => pal.danger,
    }
}

fn dur(d: Option<Duration>) -> String {
    d.map(bg::human).unwrap_or_else(|| "?".into())
}

/// "quiet for 20 min" when a running thing has written nothing for a while
/// (its Claude Code session may have ended without saying so).
fn quiet(last: Option<SystemTime>, now: SystemTime) -> Option<String> {
    let q = now.duration_since(last?).ok()?;
    (q > Duration::from_secs(600)).then(|| format!("no activity for {}", bg::human(q)))
}

impl AgentWork {
    /// Does the Agent chat let Claude Code run many agents in this project? (Re-read when its file changes.)
    pub(super) fn many_agents(&mut self, root: &Path) -> bool {
        let f = root.join(".kernway").join(crate::workspace::AGENT);
        let t = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
        if self.many.0 != t || t.is_none() {
            self.many = (t, crate::workspace::agent_choice(root).is_none_or(|c| c["agents"] != "one"));
        }
        self.many.1
    }

    /// Read the files again if they changed (or Reload asked).
    fn refresh(&mut self, root: &Path, ctx: &egui::Context) {
        if self.root.as_deref() != Some(root) {
            *self = AgentWork { source: std::mem::take(&mut self.source), many: self.many, ..Default::default() };
            self.root = Some(root.to_path_buf());
            let c = ctx.clone();
            self.watch = Some(bg::Watch::new(root, move || c.request_repaint()));
        }
        let Some(w) = &self.watch else { return };
        if !w.take_dirty() {
            return;
        }
        // Agents write many times a second: once a second is enough to follow them.
        if let Some(at) = self.read_at
            && at.elapsed() < Duration::from_secs(1)
        {
            w.mark_dirty();
            ctx.request_repaint_after(Duration::from_secs(1) - at.elapsed());
            return;
        }
        self.read_at = Some(Instant::now());
        self.snap = bg::scan(root);
        self.read_log();
    }

    fn reload(&mut self) {
        self.read_at = None;
        if let Some(w) = &self.watch {
            w.mark_dirty();
        }
    }

    fn read_log(&mut self) {
        self.log = match &self.source {
            Source::RunAgent(r, a) => match self.snap.runs.iter().find(|x| &x.id == r).and_then(|x| x.agents.iter().find(|y| &y.id == a)) {
                Some(a) => Log::Agent(bg::agent_log(&a.transcript, LOG_LINES)),
                None => Log::None,
            },
            Source::Agent(a) => match self.snap.agents.iter().find(|x| &x.id == a) {
                Some(a) => Log::Agent(bg::agent_log(&a.transcript, LOG_LINES)),
                None => Log::None,
            },
            Source::Job(j) => match self.snap.jobs.iter().find(|x| &x.id == j) {
                Some(j) => Log::Job(bg::job_log(&j.path, LOG_LINES)),
                None => Log::None,
            },
            _ => Log::None,
        };
    }

    fn pick(&mut self, s: Source) {
        if self.source != s {
            self.source = s;
            self.read_log();
        }
    }

    /// Pick by id (MCP `debug_events_show`): a run, an agent of a run or in
    /// the background, a job, or `probes`. Read now, not on the next change.
    pub(super) fn show(&mut self, root: &Path, id: &str) -> Result<String, String> {
        if id == "probes" {
            self.source = Source::Probes;
            return Ok(self.picked_text());
        }
        self.snap = bg::scan(root);
        self.read_at = Some(Instant::now());
        let s = if self.snap.runs.iter().any(|r| r.id == id) {
            Source::Run(id.into())
        } else if let Some(r) = self.snap.runs.iter().find(|r| r.agents.iter().any(|a| a.id == id)) {
            Source::RunAgent(r.id.clone(), id.into())
        } else if self.snap.agents.iter().any(|a| a.id == id) {
            Source::Agent(id.into())
        } else if self.snap.jobs.iter().any(|j| j.id == id) {
            Source::Job(id.into())
        } else {
            return Err(format!("no workflow run, agent or job `{id}` in Claude Code's files for this project (agent_background lists them)"));
        };
        self.source = s;
        self.read_log();
        Ok(self.picked_text())
    }

    /// The picker's text for what is picked.
    fn picked_text(&self) -> String {
        match &self.source {
            Source::Probes => "Probes (debug session)".into(),
            Source::Run(r) => self.snap.runs.iter().find(|x| &x.id == r).map(|x| format!("Workflow: {}", x.name)).unwrap_or_else(|| r.clone()),
            Source::RunAgent(r, a) => self.snap.runs.iter().find(|x| &x.id == r).and_then(|x| x.agents.iter().find(|y| &y.id == a).map(|y| format!("{} › {}", x.name, y.label))).unwrap_or_else(|| a.clone()),
            Source::Agent(a) => self.snap.agents.iter().find(|x| &x.id == a).map(|x| format!("Agent: {}", x.description)).unwrap_or_else(|| a.clone()),
            Source::Job(j) => format!("Job: {j}"),
        }
    }

    /// How many things run now (the picker's badge).
    fn running(&self) -> usize {
        self.snap.runs.iter().filter(|r| r.state == RunState::Running).count() + self.snap.agents.iter().filter(|a| a.state == AgentState::Running).count() + self.snap.jobs.iter().filter(|j| j.tail.end.is_none()).count()
    }
}

/// A row of the picker: a state dot, the text, the figures after it (muted).
fn pick_row(ui: &mut egui::Ui, selected: bool, indent: f32, dot: Color32, text: &str, after: &str) -> bool {
    crate::chrome::status_row(ui, selected, indent, crate::chrome::Icon::Dot, dot, text, after).clicked()
}

fn group(ui: &mut egui::Ui, title: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(title).small().strong().color(palette().muted));
}

impl Debug {
    /// The picker at the left of the Events toolbar (only with many agents).
    pub(super) fn agent_work_picker(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let Some(root) = host.project_root() else { return };
        let w = &mut self.ev.work;
        if !w.many_agents(&root) {
            w.source = Source::Probes;
            return;
        }
        w.refresh(&root, ui.ctx());
        let now = SystemTime::now();
        let running = w.running();
        let text = if running > 0 && w.source == Source::Probes { format!("Probes · {running} agent jobs running") } else { w.picked_text() };
        let mut pick: Option<Source> = None;
        let mut toggle_all = false;
        egui::ComboBox::from_id_salt("events-source").width(260.0).selected_text(RichText::new(text)).height(560.0).show_ui(ui, |ui| {
            ui.set_min_width(520.0);
            if pick_row(ui, w.source == Source::Probes, 0.0, palette().muted, "Probes (debug session)", "SQL, HTTP, Kafka… of the app being debugged") {
                pick = Some(Source::Probes);
            }
            let keep = |i: usize, running: bool| running || w.show_all || i < ENDED;
            if !w.snap.runs.is_empty() {
                group(ui, "WORKFLOW RUNS");
            }
            let mut ended = 0usize;
            for r in &w.snap.runs {
                let is_running = r.state == RunState::Running;
                if !is_running {
                    ended += 1;
                }
                if !keep(ended.saturating_sub(1), is_running) {
                    continue;
                }
                let (k, n) = r.counts();
                let mut after = format!("{k}/{n} agents · {}", dur(r.elapsed(now)));
                if let Some(eta) = r.eta(now) {
                    after.push_str(&format!(" · about {} left", bg::human(eta)));
                }
                if !is_running {
                    after.push_str(&format!(" · {}", bg::run_state_text(&r.state)));
                }
                // Several runs of one script: told apart by what each works on.
                let name = match r.agents.first() {
                    Some(a) => format!("{} — {}", r.name, a.label),
                    None => r.name.clone(),
                };
                if pick_row(ui, w.source == Source::Run(r.id.clone()), 0.0, run_color(&r.state), &name, &after) {
                    pick = Some(Source::Run(r.id.clone()));
                }
                // A running run's agents, right under it: what each one is doing is a click away.
                if is_running {
                    for a in &r.agents {
                        let s = Source::RunAgent(r.id.clone(), a.id.clone());
                        let after = format!("{} · {} · {}", a.phase, bg::agent_state_text(&a.state), dur(a.elapsed(now)));
                        if pick_row(ui, w.source == s, 18.0, agent_color(&a.state), &a.label, &after) {
                            pick = Some(s);
                        }
                    }
                }
            }
            if !w.snap.agents.is_empty() {
                group(ui, "BACKGROUND AGENTS");
            }
            for (i, a) in w.snap.agents.iter().enumerate() {
                if !keep(i, a.state == AgentState::Running) {
                    continue;
                }
                let after = format!("{} · {}", bg::agent_state_text(&a.state), dur(a.elapsed(now)));
                if pick_row(ui, w.source == Source::Agent(a.id.clone()), 0.0, agent_color(&a.state), &a.description, &after) {
                    pick = Some(Source::Agent(a.id.clone()));
                }
            }
            if !w.snap.jobs.is_empty() {
                group(ui, "BACKGROUND SHELL JOBS");
            }
            for (i, j) in w.snap.jobs.iter().enumerate() {
                if !keep(i, j.tail.end.is_none()) {
                    continue;
                }
                let progress = j.tail.progress.as_ref().map(|p| format!("[{}/{}] · ", p.k, p.n)).unwrap_or_default();
                let last: String = j.tail.last_line.chars().take(70).collect();
                let after = format!("{progress}{} · {} · {last}", bg::job_state_text(&j.tail.end), dur(j.elapsed(now)));
                if pick_row(ui, w.source == Source::Job(j.id.clone()), 0.0, job_color(&j.tail.end), &j.id, &after) {
                    pick = Some(Source::Job(j.id.clone()));
                }
            }
            if w.snap.runs.is_empty() && w.snap.agents.is_empty() && w.snap.jobs.is_empty() {
                ui.label(RichText::new("No background work of Claude Code in this project yet.").color(palette().muted));
            }
            ui.add_space(4.0);
            let label = if w.show_all { "Show only the newest ended ones" } else { "Show all ended ones" };
            if ui.add(egui::Button::new(RichText::new(label).small()).frame(false)).clicked() {
                toggle_all = true;
            }
        })
        .response
        .on_hover_text("What to show: the probes' events, or a workflow run, agent or shell job Claude Code runs in the background");
        if toggle_all {
            w.show_all = !w.show_all;
        }
        if let Some(s) = pick {
            w.pick(s);
        }
    }

    /// Showing agent work, not the probes' events.
    pub(super) fn agent_work_shown(&self) -> bool {
        self.ev.work.source != Source::Probes
    }

    /// The Reload button in the window's title bar (while agent work is shown).
    pub(super) fn agent_work_actions(&mut self, ui: &mut egui::Ui) {
        if self.agent_work_shown() && chrome::icon_button(ui, Icon::Refresh, "Reload: read Claude Code's files again", true).clicked() {
            self.ev.work.reload();
        }
    }

    /// The picked run, agent or job: its state and figures, then its log.
    pub(super) fn agent_work_body(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = palette();
        let now = SystemTime::now();
        let w = &mut self.ev.work;
        let mut open: Option<PathBuf> = None;
        let mut pick: Option<Source> = None;
        let mut reload = false;
        // ---- what it is, how far it has got
        let figures = |ui: &mut egui::Ui, dot: Color32, title: &str, parts: &[String]| {
            ui.horizontal_wrapped(|ui| {
                crate::chrome::icon(ui, crate::chrome::Icon::Dot, dot, 12.0, "");
                ui.label(RichText::new(title).strong());
                for p in parts.iter().filter(|p| !p.is_empty()) {
                    ui.label(RichText::new(p).color(pal.muted));
                }
            });
        };
        match w.source.clone() {
            Source::Probes => return,
            Source::Run(id) => {
                let Some(r) = w.snap.runs.iter().find(|x| x.id == id) else {
                    ui.weak("This run is no longer in Claude Code's files.");
                    return;
                };
                let (k, n) = r.counts();
                let running = r.state == RunState::Running;
                let parts = [
                    bg::run_state_text(&r.state),
                    format!("{k}/{n} agents done"),
                    dur(r.elapsed(now)),
                    r.eta(now).map(|e| format!("about {} left for the agents running now", bg::human(e))).unwrap_or_default(),
                    if running { quiet(r.last_activity, now).unwrap_or_default() } else { String::new() },
                ];
                figures(ui, run_color(&r.state), &r.name, &parts);
                if !r.description.is_empty() {
                    ui.label(RichText::new(&r.description).small().color(pal.muted));
                }
                ui.horizontal(|ui| {
                    if let Some(s) = &r.script {
                        let tip = if r.script_guessed { "The script this run most likely runs (matched by time and phases: the run's record names it only when it ends)" } else { "The workflow's script" };
                        if ui.link("Open script").on_hover_text(tip).clicked() {
                            open = Some(s.clone());
                        }
                    }
                    ui.label(RichText::new(&r.id).small().color(pal.muted));
                });
                ui.separator();
                reload_menu(ui, &mut reload);
                egui::ScrollArea::vertical().id_salt("agent-work-run").auto_shrink([false, false]).show(ui, |ui| {
                    for phase in &r.phases {
                        let agents: Vec<_> = r.agents.iter().filter(|a| &a.phase == phase).collect();
                        let done = agents.iter().filter(|a| matches!(a.state, AgentState::Done | AgentState::Unfinished)).count();
                        ui.label(RichText::new(format!("{phase}   {done}/{}", agents.len())).strong().color(if agents.is_empty() { pal.muted } else { ui.visuals().text_color() }));
                        for a in agents {
                            let after = format!("{} · {}", bg::agent_state_text(&a.state), dur(a.elapsed(now)));
                            if pick_row(ui, false, 18.0, agent_color(&a.state), &a.label, &after) {
                                pick = Some(Source::RunAgent(r.id.clone(), a.id.clone()));
                            }
                        }
                    }
                    if !r.logs.is_empty() {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Run log").strong());
                        for l in &r.logs {
                            ui.label(RichText::new(l).monospace().size(12.0));
                        }
                    }
                });
            }
            Source::RunAgent(rid, aid) => {
                let Some((r, a)) = w.snap.runs.iter().find(|x| x.id == rid).and_then(|r| r.agents.iter().find(|y| y.id == aid).map(|a| (r, a))) else {
                    ui.weak("This agent is no longer in Claude Code's files.");
                    return;
                };
                let parts = [
                    format!("{} · {}", r.name, a.phase),
                    bg::agent_state_text(&a.state),
                    dur(a.elapsed(now)),
                    if a.state == AgentState::Running { quiet(a.last_activity, now).unwrap_or_default() } else { String::new() },
                ];
                figures(ui, agent_color(&a.state), &a.label, &parts);
                ui.horizontal(|ui| {
                    if ui.link(format!("‹ {}", r.name)).on_hover_text("The whole run").clicked() {
                        pick = Some(Source::Run(r.id.clone()));
                    }
                    if ui.link("Open transcript").on_hover_text("The agent's whole conversation (.jsonl)").clicked() {
                        open = Some(a.transcript.clone());
                    }
                });
                ui.separator();
                let result = a.result.as_ref().map(bg::pretty);
                agent_log(ui, &w.log, result.as_deref(), &mut reload);
            }
            Source::Agent(id) => {
                let Some(a) = w.snap.agents.iter().find(|x| x.id == id) else {
                    ui.weak("This agent is no longer in Claude Code's files.");
                    return;
                };
                let parts = [bg::agent_state_text(&a.state), dur(a.elapsed(now)), if a.state == AgentState::Running { quiet(a.last_activity, now).unwrap_or_default() } else { String::new() }];
                figures(ui, agent_color(&a.state), &a.description, &parts);
                if ui.link("Open transcript").on_hover_text("The agent's whole conversation (.jsonl)").clicked() {
                    open = Some(a.transcript.clone());
                }
                ui.separator();
                agent_log(ui, &w.log, a.report.as_deref(), &mut reload);
            }
            Source::Job(id) => {
                let Some(j) = w.snap.jobs.iter().find(|x| x.id == id) else {
                    ui.weak("This job is no longer among the newest in Claude Code's files.");
                    return;
                };
                let parts = [
                    bg::job_state_text(&j.tail.end),
                    j.tail.progress.as_ref().map(|p| format!("{}/{} done", p.k, p.n)).unwrap_or_default(),
                    dur(j.elapsed(now)),
                    if j.tail.end.is_none() { quiet(j.last_activity, now).unwrap_or_default() } else { String::new() },
                ];
                figures(ui, job_color(&j.tail.end), &j.id, &parts);
                if ui.link("Open output").on_hover_text("The job's whole output file").clicked() {
                    open = Some(j.path.clone());
                }
                ui.separator();
                let progress_line = j.tail.progress.as_ref().map(|p| p.line.clone());
                let lines = match &w.log {
                    Log::Job(l) => l.as_slice(),
                    _ => &[],
                };
                reload_menu(ui, &mut reload);
                egui::ScrollArea::vertical().id_salt("agent-work-job").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for l in lines {
                        let strong = progress_line.as_deref() == Some(l.as_str());
                        let t = RichText::new(l).monospace().size(12.0);
                        ui.label(if strong { t.color(pal.accent) } else { t });
                    }
                });
            }
        }
        if let Some(p) = open {
            host.open_file(&p);
        }
        if let Some(s) = pick {
            w.pick(s);
        }
        if reload {
            w.reload();
            ui.ctx().request_repaint();
        }
    }
}

/// An agent's log: its words, its tool calls and their answers, newest at the
/// bottom (kept in view), then what it returned once it has.
fn agent_log(ui: &mut egui::Ui, log: &Log, result: Option<&str>, reload: &mut bool) {
    let pal = palette();
    let lines = match log {
        Log::Agent(l) => l.as_slice(),
        _ => &[],
    };
    reload_menu(ui, reload);
    egui::ScrollArea::vertical().id_salt("agent-work-log").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        ui.set_width(ui.available_width());
        if lines.is_empty() {
            ui.weak("Nothing in its transcript yet.");
        }
        for l in lines {
            match l {
                LogLine::Said(t) => {
                    ui.label(RichText::new(t).size(12.5));
                }
                LogLine::Tool(name, what) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("⏺ {name}")).monospace().size(12.0).color(pal.accent));
                        ui.label(RichText::new(what).monospace().size(12.0));
                    });
                }
                LogLine::Result(first, err) => {
                    ui.label(RichText::new(format!("  ⎿ {first}")).monospace().size(12.0).color(if *err { pal.danger } else { pal.muted }));
                }
            }
        }
        if let Some(res) = result {
            ui.add_space(6.0);
            ui.label(RichText::new("Returned").strong().color(pal.ok));
            ui.label(RichText::new(res).monospace().size(12.0));
        }
    });
}

/// Right-click on the log (anywhere not taken by a row): Reload. Laid under
/// what follows, so the rows on it keep their own clicks.
fn reload_menu(ui: &mut egui::Ui, reload: &mut bool) {
    let area = ui.available_rect_before_wrap();
    ui.interact(area, ui.scope_id().with("agent-work-menu"), egui::Sense::click()).context_menu(|ui| {
        if crate::menu_items::text_item(ui, "Reload", true) {
            *reload = true;
            ui.close();
        }
    });
}
