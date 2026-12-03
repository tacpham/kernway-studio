//! The coverage module: Run ▸ Run Tests with Coverage.
//!
//! It runs the project's tests under its coverage engine ([`crate::coverage`]:
//! JaCoCo, cargo-llvm-cov, coverlet, coverage.py, V8 / jest / vitest, go
//! cover) in the Run console, then shows the result:
//!
//! * a stripe by each line in the editor: green covered, yellow some
//!   branches not taken, red never run (with the hits in a tooltip), and the
//!   red / yellow lines marked on the scrollbar;
//! * a **Coverage** tab: totals, then folders and files with their
//!   percentages and the lines never run; a file opens at its first one.
//!
//! MCP: `coverage_state`, `coverage_run` (waits for the result),
//! `coverage_report`, `coverage_show`, `coverage_in_editor`.

use crate::coverage::{self, LineState, Plan, Report, Totals};
use crate::module::{Command, Decor, Host, McpReply, McpTool, Menu, Module, Risk, TabId};
use eframe::egui::{self, Color32, RichText};
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, SystemTime};

const ID: &str = "coverage";

/// Where a coverage run is.
enum Job {
    /// Installing the engine if needed (cargo-llvm-cov, coverage.py).
    Preparing(Receiver<Result<(Plan, String), String>>),
    /// The tests run as the console task.
    Running { plan: Plan, since: SystemTime, run: crate::module::services::run::TaskRun },
    /// Reading the reports.
    Collecting(Receiver<Result<Report, String>>),
}

#[derive(Default)]
pub struct Coverage {
    report: Option<Arc<Report>>,
    /// Stripes off (Run ▸ Show Coverage in Editor).
    hide_in_editor: bool,
    job: Option<Job>,
    error: Option<String>,
    /// Finished runs (successful or not), for MCP waits.
    runs: u64,
    filter: String,
    /// Folders collapsed in the report tab.
    collapsed: std::collections::HashSet<PathBuf>,
    /// The engine's messages while preparing, for the Run console.
    log_rx: Option<Receiver<String>>,
    /// MCP calls waiting for a run: token → (runs before it, files in the answer).
    waits: Vec<(u64, u64, usize)>,
    next: u64,
}

/// Stripe colours (the editor gutter's).
fn state_color(s: LineState) -> Color32 {
    crate::editor::coverage_color(s)
}

fn pct(p: Option<f64>) -> String {
    p.map(|p| format!("{p:.1}%")).unwrap_or_else(|| "—".into())
}

fn branch_text(t: &Totals) -> String {
    if t.branches_total == 0 { "—".into() } else { format!("{} ({}/{})", pct(t.branch_pct()), t.branches_covered, t.branches_total) }
}

/// A small green/red bar with the percentage.
fn bar(ui: &mut egui::Ui, p: Option<f64>, counts: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(80.0, 8.0), egui::Sense::hover());
        let painter = ui.painter();
        match p {
            Some(p) => {
                painter.rect_filled(rect, 2.0, state_color(LineState::Missed).gamma_multiply(0.8));
                let w = rect.width() * (p as f32 / 100.0);
                painter.rect_filled(egui::Rect::from_min_size(rect.min, egui::vec2(w, rect.height())), 2.0, state_color(LineState::Covered));
            }
            None => {
                painter.rect_filled(rect, 2.0, ui.visuals().faint_bg_color);
            }
        }
        ui.label(format!("{} ({counts})", pct(p)));
    });
}

fn canonical_root(host: &dyn Host) -> Option<PathBuf> {
    host.project_root().map(|p| std::fs::canonicalize(&p).unwrap_or(p))
}

impl Coverage {
    fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn phase(&self) -> Option<&'static str> {
        Some(match self.job.as_ref()? {
            Job::Preparing(_) => "Preparing the coverage engine…",
            Job::Running { .. } => "Running the tests with coverage…",
            Job::Collecting(_) => "Reading the coverage report…",
        })
    }

    /// Start a run for the open project.
    fn run(&mut self, host: &mut dyn Host) -> Result<(), String> {
        if self.busy() {
            return Err("a coverage run is already in progress".into());
        }
        let root = host.project_root().ok_or("open a project folder first")?;
        let plan = coverage::plan(&root)?;
        self.error = None;
        host.log(&format!("[coverage] {} in {}", plan.engine.label(), root.display()));
        let (tx, rx) = mpsc::channel();
        let (log_tx, log_rx) = mpsc::channel();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let log = |l: String| {
                let _ = log_tx.send(l);
                ctx.request_repaint();
            };
            let r = coverage::prepare(&plan, &log).map(|cmd| (plan, cmd));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.job = Some(Job::Preparing(rx));
        self.log_rx = Some(log_rx);
        self.show_tab(host);
        host.set_status("Coverage: preparing…");
        Ok(())
    }

    fn failed(&mut self, host: &mut dyn Host, e: String) -> Option<Job> {
        host.log(&format!("[coverage] {e}"));
        host.set_status("Coverage failed — see the Coverage tab");
        self.error = Some(e);
        self.runs += 1;
        None
    }

    /// Move the run along (every frame).
    fn advance(&mut self, host: &mut dyn Host) {
        while let Some(l) = self.log_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            host.log(&format!("[coverage] {l}"));
        }
        let Some(job) = self.job.take() else { return };
        self.job = match job {
            Job::Preparing(rx) => match rx.try_recv() {
                Ok(Ok((plan, cmd))) => {
                    let since = SystemTime::now() - Duration::from_secs(2);
                    match crate::module::services::run::task(host, &cmd) {
                        Ok(run) => Some(Job::Running { plan, since, run }),
                        Err(e) => self.failed(host, format!("could not start the tests: {e}")),
                    }
                }
                Ok(Err(e)) => self.failed(host, e),
                Err(mpsc::TryRecvError::Empty) => Some(Job::Preparing(rx)),
                Err(mpsc::TryRecvError::Disconnected) => self.failed(host, "the coverage preparation stopped".into()),
            },
            Job::Running { plan, since, run } => match crate::module::services::run::result(host, &run) {
                // Stopped before it finished (Stop Task, another task).
                Some(end) if end.exit_code.is_none() => self.failed(host, "the test run was stopped".into()),
                // Failing tests still measured what they ran.
                Some(_) => {
                    let (tx, rx) = mpsc::channel();
                    let ctx = host.ctx().clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(coverage::collect(&plan, since));
                        ctx.request_repaint();
                    });
                    Some(Job::Collecting(rx))
                }
                None => Some(Job::Running { plan, since, run }),
            },
            Job::Collecting(rx) => match rx.try_recv() {
                Ok(Ok(r)) => {
                    let t = r.totals();
                    host.set_status(&format!("Coverage: {} lines covered ({})", pct(t.line_pct()), r.engine));
                    host.log(&format!("[coverage] {} of {} lines, {} of {} branches in {} files", t.lines_covered, t.lines_total, t.branches_covered, t.branches_total, r.files.len()));
                    self.report = Some(Arc::new(r));
                    self.hide_in_editor = false;
                    self.runs += 1;
                    self.show_tab(host);
                    None
                }
                Ok(Err(e)) => self.failed(host, e),
                Err(mpsc::TryRecvError::Empty) => Some(Job::Collecting(rx)),
                Err(mpsc::TryRecvError::Disconnected) => self.failed(host, "reading the report stopped".into()),
            },
        };
        if self.job.is_some() {
            host.ctx().request_repaint_after(Duration::from_millis(200));
        }
    }

    /// Show (or open) the Coverage tab.
    fn show_tab(&mut self, host: &mut dyn Host) {
        match host.module_tab(ID) {
            Some(t) => host.focus_tab(t),
            None => {
                host.open_module_tab(ID);
            }
        }
    }

    /// The last report for MCP (`path` filters by project-relative path).
    fn report_json(&self, host: &dyn Host, path: Option<&str>, limit: usize) -> Result<J, String> {
        if let Some(e) = &self.error {
            return Err(e.clone());
        }
        let r = self.report.as_ref().ok_or("no coverage yet — run coverage_run (Run ▸ Run Tests with Coverage)")?;
        let filter = path.map(|p| p.trim_start_matches("./").replace('\\', "/"));
        Ok(r.to_json(canonical_root(host).as_deref(), limit, filter.as_deref()))
    }

    /// The Coverage tab.
    fn tab(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = crate::theme::palette();
        let root = canonical_root(host);
        let has_project = root.is_some();
        let mut run = false;
        let mut open: Option<(PathBuf, usize)> = None;
        egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            // ---- header
            ui.horizontal(|ui| {
                ui.heading("Coverage");
                ui.add_space(8.0);
                if ui.add_enabled(has_project && !self.busy(), egui::Button::new(if self.report.is_some() { "Run Again" } else { "Run Tests with Coverage" })).clicked() {
                    run = true;
                }
                if let Some(p) = self.phase() {
                    ui.spinner();
                    ui.label(RichText::new(p).color(pal.muted));
                }
                if self.report.is_some() {
                    let mut show = !self.hide_in_editor;
                    if ui.checkbox(&mut show, "Show in editor").changed() {
                        self.hide_in_editor = !show;
                    }
                }
            });
            if let Some(e) = &self.error {
                ui.add_space(6.0);
                ui.label(RichText::new(e).color(pal.danger));
            }
            let Some(report) = self.report.clone() else {
                if self.error.is_none() && !self.busy() {
                    ui.add_space(12.0);
                    ui.label("Runs the project's tests and marks every line they execute.");
                    ui.weak("Maven / Gradle (JaCoCo), Cargo (cargo-llvm-cov), .NET (coverlet), Python (coverage.py), Node, Go.");
                }
                return;
            };
            let t = report.totals();
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Lines {}", pct(t.line_pct()))).strong());
                ui.weak(format!("({} of {})", t.lines_covered, t.lines_total));
                ui.add_space(12.0);
                ui.label(RichText::new(format!("Branches {}", pct(t.branch_pct()))).strong());
                ui.weak(format!("({} of {})", t.branches_covered, t.branches_total));
                ui.add_space(12.0);
                ui.weak(format!("{} · {} files", report.engine, report.files.len()));
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Filter:");
                ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("file or folder name").desired_width(220.0));
            });
            if !report.warnings.is_empty() {
                ui.collapsing(format!("{} warnings", report.warnings.len()), |ui| {
                    for w in report.warnings.iter().take(50) {
                        ui.weak(w);
                    }
                });
            }
            ui.add_space(4.0);
            ui.separator();
            // ---- folders and files
            let filter = self.filter.to_lowercase();
            let rel = |p: &Path| root.as_ref().and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).to_path_buf();
            let mut groups: std::collections::BTreeMap<PathBuf, Vec<(&PathBuf, &coverage::FileCov)>> = Default::default();
            for (p, f) in &report.files {
                let r = rel(p);
                if !filter.is_empty() && !r.to_string_lossy().to_lowercase().contains(&filter) {
                    continue;
                }
                groups.entry(r.parent().map(Path::to_path_buf).unwrap_or_default()).or_default().push((p, f));
            }
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                egui::Grid::new("cov-grid").num_columns(4).striped(true).spacing([18.0, 4.0]).min_col_width(60.0).show(ui, |ui| {
                    ui.label(RichText::new("Element").strong());
                    ui.label(RichText::new("Lines").strong());
                    ui.label(RichText::new("Branches").strong());
                    ui.label(RichText::new("Not covered").strong());
                    ui.end_row();
                    for (dir, files) in &groups {
                        let mut dt = Totals::default();
                        for (_, f) in files {
                            dt.add(f.totals());
                        }
                        let collapsed = self.collapsed.contains(dir);
                        let name = if dir.as_os_str().is_empty() { "(project root)".to_string() } else { dir.display().to_string() };
                        let arrow = crate::chrome::atom(if collapsed { crate::chrome::Icon::ChevronRight } else { crate::chrome::Icon::ChevronDown }, Some(pal.muted), 10.0);
                        if ui.selectable_label(false, (arrow, RichText::new(name).strong())).clicked() {
                            if collapsed {
                                self.collapsed.remove(dir);
                            } else {
                                self.collapsed.insert(dir.clone());
                            }
                        }
                        bar(ui, dt.line_pct(), &format!("{}/{}", dt.lines_covered, dt.lines_total));
                        ui.label(branch_text(&dt));
                        ui.label("");
                        ui.end_row();
                        if collapsed {
                            continue;
                        }
                        for (p, f) in files {
                            let ft = f.totals();
                            let fname = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let resp = ui.selectable_label(false, format!("      {fname}")).on_hover_text("Open the file at its first line not covered");
                            if resp.clicked() {
                                let first = f.lines.iter().find(|(_, h)| **h == 0).map(|(l, _)| *l as usize).or_else(|| f.lines.keys().next().map(|l| *l as usize)).unwrap_or(1);
                                open = Some(((*p).clone(), first));
                            }
                            bar(ui, ft.line_pct(), &format!("{}/{}", ft.lines_covered, ft.lines_total));
                            ui.label(branch_text(&ft));
                            let missed = f.missed_ranges();
                            ui.label(RichText::new(if missed.is_empty() { "—".into() } else { format!("lines {missed}") }).small().color(pal.muted));
                            ui.end_row();
                        }
                    }
                });
            });
        });
        if run && let Err(e) = self.run(host) {
            self.error = Some(e);
        }
        if let Some((p, line)) = open {
            host.open_file_at(&p, line.saturating_sub(1));
        }
    }
}

impl Module for Coverage {
    /// Another project: the last one's coverage is not shown on its files.
    fn on_event(&mut self, event: &crate::module::Event, _host: &mut dyn Host) {
        if let crate::module::Event::ProjectOpened(_) = event {
            self.report = None;
            self.error = None;
            self.job = None;
            self.collapsed.clear();
        }
    }

    fn id(&self) -> &'static str {
        ID
    }

    fn requires(&self) -> Vec<&'static str> {
        // Its commands run as tasks in the Run window.
        vec!["run"]
    }

    fn description(&self) -> &'static str {
        "Code coverage: run the project's tests under its coverage engine (JaCoCo, cargo-llvm-cov, coverlet, coverage.py, V8, go cover); covered / partly / never-run lines in the editor and a Coverage report tab."
    }

    fn commands(&self) -> Vec<Command> {
        let mut v = vec![Command::new("coverage_run", json!({}), "Run Tests with Coverage").menu(Menu::Run)];
        if self.report.is_some() || self.error.is_some() {
            v.push(Command::new("coverage_show", json!({}), "Show Coverage Report").menu(Menu::Run));
        }
        if self.report.is_some() {
            v.push(if self.hide_in_editor {
                Command::new("coverage_in_editor", json!({ "show": true }), "Show Coverage in Editor").menu(Menu::Run)
            } else {
                Command::new("coverage_in_editor", json!({ "show": false }), "Hide Coverage in Editor").menu(Menu::Run)
            });
        }
        v
    }

    fn decorations(&mut self, tab: TabId, host: &mut dyn Host) -> Decor {
        if self.hide_in_editor {
            return Decor::default();
        }
        let (Some(report), Some(path)) = (self.report.as_ref(), host.tab_path(tab)) else { return Decor::default() };
        let Some(f) = report.file(&path) else { return Decor::default() };
        let mut d = Decor::default();
        for &l in f.lines.keys() {
            let Some(state) = f.state(l) else { continue };
            let line = l.saturating_sub(1) as usize;
            d.stripes.push((line, state_color(state), f.tip(l).unwrap_or_default()));
            if matches!(state, LineState::Missed | LineState::Partial) {
                d.scroll_marks.push((line, state_color(state)));
            }
        }
        d
    }

    fn tab_title(&self, _tab: TabId) -> Option<String> {
        Some("Coverage".into())
    }

    fn tab_ui(&mut self, _tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> bool {
        self.tab(ui, host);
        true
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let obj = |props: J| json!({ "type": "object", "properties": props, "required": [] });
        vec![
            McpTool {
                name: "coverage_state",
                group: "code",
                risk: Risk::Read,
                screen: false,
                description: "The coverage module: whether a run is going on (and its phase), finished runs, the last error, the last report's totals and engine, and whether the editor shows it.",
                params: obj(json!({})),
            },
            McpTool {
                name: "coverage_run",
                group: "code",
                risk: Risk::Run,
                screen: false,
                description: "Run the open project's tests with code coverage and wait for the result: Maven / Gradle (JaCoCo), Cargo (cargo-llvm-cov), .NET (coverlet collector), Python (coverage.py), Node (jest / vitest coverage, else V8), Go (go test -coverprofile). Missing engines are installed into kernway's tools store, never into the project. Returns line and branch totals and the least covered files with the lines never executed; the editor shows the coverage in the gutter and a Coverage tab opens.",
                params: obj(json!({ "limit": { "type": "integer", "description": "files in the answer, worst first (default 20)" }, "timeout_ms": { "type": "integer", "description": "default 900000" } })),
            },
            McpTool {
                name: "coverage_report",
                group: "code",
                risk: Risk::Read,
                screen: false,
                description: "The last coverage run's result (run coverage_run first): totals, then files worst first with their missed lines and lines whose branches were not all taken. path = only files whose project-relative path contains it (a file path gives that file alone).",
                params: obj(json!({ "path": { "type": "string" }, "limit": { "type": "integer", "description": "default 50" } })),
            },
            McpTool {
                name: "coverage_show",
                group: "code",
                risk: Risk::Read,
                screen: true,
                description: "Show the Coverage tab (the last report, or the run going on).",
                params: obj(json!({})),
            },
            McpTool {
                name: "coverage_in_editor",
                group: "code",
                risk: Risk::Read,
                screen: true,
                description: "Show or hide the coverage stripes in the editor (`show`).",
                params: json!({ "type": "object", "properties": { "show": { "type": "boolean" } }, "required": ["show"] }),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let r = match tool {
            "coverage_state" => Ok(json!({
                "running": self.phase(),
                "runs": self.runs,
                "error": self.error,
                "totals": self.report.as_ref().map(|r| r.totals().to_json()),
                "engine": self.report.as_ref().map(|r| r.engine.clone()),
                "files": self.report.as_ref().map(|r| r.files.len()),
                "in_editor": self.report.is_some() && !self.hide_in_editor,
            })),
            "coverage_run" => {
                let before = self.runs;
                let limit = a["limit"].as_u64().unwrap_or(20).clamp(1, 1000) as usize;
                return Some(match self.run(host) {
                    Ok(()) => {
                        self.next += 1;
                        self.waits.push((self.next, before, limit));
                        McpReply::Later { token: self.next, timeout: Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(900_000)) }
                    }
                    Err(e) => {
                        self.error = Some(e.clone());
                        self.show_tab(host);
                        McpReply::Done(Err(e))
                    }
                });
            }
            "coverage_report" => self.report_json(host, a["path"].as_str(), a["limit"].as_u64().unwrap_or(50).clamp(1, 5000) as usize),
            "coverage_show" => {
                self.show_tab(host);
                Ok(json!({ "shown": "Coverage" }))
            }
            "coverage_in_editor" => {
                self.hide_in_editor = a["show"] == false;
                Ok(json!({ "in_editor": !self.hide_in_editor }))
            }
            _ => return None,
        };
        Some(McpReply::Done(r))
    }

    fn mcp_wait(&mut self, token: u64, host: &mut dyn Host) -> Option<Result<J, String>> {
        let i = self.waits.iter().position(|w| w.0 == token)?;
        let (_, before, limit) = self.waits[i];
        if self.runs <= before {
            return None;
        }
        self.waits.remove(i);
        Some(self.report_json(host, None, limit))
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.advance(host);
    }

    fn probe(&mut self, query: &str, _args: &J, _host: &mut dyn Host) -> Option<J> {
        (query == "runs").then(|| json!({ "runs": self.runs, "error": self.error }))
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
