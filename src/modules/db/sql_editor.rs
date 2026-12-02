//! The SQL editor: any `.sql` / PL/SQL file (`.pks .pkb .pck .prc .fnc .trg`)
//! opened in a tab gets
//!
//! * a **connection** (remembered per file; sources opened from the Database
//!   tool window know theirs);
//! * **Run** (Cmd/Ctrl+Enter): the statement or PL/SQL unit under the caret;
//!   **Run Script**: every statement in order, stopping at the first error.
//!   Results go to the Database tool window; compile errors of a PL/SQL unit
//!   are listed with their lines;
//! * **R / W badges** in the gutter on every line that reads / writes a
//!   table (static analysis, no database needed), and a **Tables** summary;
//! * **Simulate…**: step through a procedure or function of the file without
//!   the database's debug mode — reads run, writes are previewed and never
//!   executed — with what each line read / would write shown at its end.

use super::Cx;
use crate::module::{Command, TabId};
use crate::dialog::{self, Outcome, Role, Size};
use crate::chrome::{self, Icon};
use crate::editor::{Hint, Mark};
use crate::icons::{self, Glyph};
use crate::sqlsim::access::{self, TableUse};
use crate::sqlsim::ast::{Mode, SubKind, UnitKind};
use crate::sqlsim::lex::Dialect;
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A runnable subprogram found in the file.
#[derive(Clone, Debug)]
pub(super) struct Runnable {
    /// `PKG.PROC` or `PROC`.
    pub name: String,
    pub function: bool,
    pub params: Vec<(String, Mode, String, Option<String>)>,
    pub line: u32,
}

#[derive(Default)]
pub(super) struct Analysis {
    pub marks: Vec<Mark>,
    pub summary: Vec<TableUse>,
    pub runnables: Vec<Runnable>,
    pub error: Option<String>,
    /// 1-based line of the parse error.
    pub error_line: Option<u32>,
    pub anonymous: bool,
    /// The file holds a package spec / body (Spec | Body switch, Compile).
    pub package: Option<String>,
    /// PL/SQL / stored-program units (CREATE …) — Compile is offered.
    pub units: usize,
}

/// The "Simulate…" dialog.
pub(super) struct SimDialog {
    pub path: PathBuf,
    pub conn: String,
    pub program: usize,
    pub values: Vec<String>,
    pub stop_on_entry: bool,
}

#[derive(Default)]
pub(super) struct SqlEdit {
    analysis: HashMap<PathBuf, (u64, String, Analysis)>,
    pub dialog: Option<SimDialog>,
    /// Open the Simulate dialog when this source request has opened its file.
    pub simulate_after: Option<u64>,
    /// Results are shown under the query editor (after a Run).
    pub results_open: bool,
    /// Compile of the active file in progress.
    pub compile: Option<CompileRun>,
}

/// Compiling a file: its PL/SQL units one by one, errors mapped to file lines.
pub(super) struct CompileRun {
    pub path: PathBuf,
    pub queue: std::collections::VecDeque<(String, u32)>,
    pub current: Option<(u64, u32)>,
    pub errors: Vec<(u32, String)>,
    pub units: usize,
}

impl Cx<'_> {
    /// The connection a SQL file runs on: chosen for it, else the folder it
    /// was opened from (`.kernway/db/<conn>/`), else [`fallback_conn`].
    pub(super) fn sql_conn_index(&self, path: &Path) -> Option<usize> {
        conn_index(self.db, self.sql_conn, path)
    }

    pub(super) fn sql_dialect(&self, path: &Path, text: &str) -> Dialect {
        match self.sql_conn_index(path).and_then(|i| self.db.conns.get(i)) {
            Some(c) => crate::db::dialect(c.kind),
            None if text.contains("DELIMITER") || text.contains('`') => Dialect::MySql,
            None => Dialect::Oracle,
        }
    }

    /// Parse + analyse the active SQL tab (cached by document version).
    pub(super) fn sql_analysis(&mut self, tab: TabId) -> Option<&Analysis> {
        // Redis / MongoDB consoles are not SQL.
        if self.sql_kind(tab).is_some_and(|k| !k.is_sql()) {
            return None;
        }
        let path = self.host.tab_path(tab)?;
        let version = self.host.tab_version(tab)?;
        let conn = self.sql_conn_index(&path).and_then(|i| self.db.conns.get(i)).map(|c| c.name.clone()).unwrap_or_default();
        let fresh = self.sql.analysis.get(&path).is_some_and(|(v, c, _)| *v == version && *c == conn);
        if !fresh {
            let text = self.host.tab_text(tab).unwrap_or_default();
            let d = self.sql_dialect(&path, &text);
            self.sql.analysis.insert(path.clone(), (version, conn, analyse(&text, d)));
        }
        self.sql.analysis.get(&path).map(|(_, _, a)| a)
    }

    /// Gutter badges and end-of-line notes for the active tab.
    pub(super) fn sql_decorations(&mut self, tab: TabId) -> (Vec<Mark>, Vec<Hint>, Vec<crate::editor::Problem>) {
        let Some(path) = self.host.tab_path(tab) else { return (vec![], vec![], vec![]) };
        let marks = self.sql_analysis(tab).map(|a| a.marks.clone()).unwrap_or_default();
        // Problems: the parser's (live) and the database's (last compile).
        let mut problems: Vec<crate::editor::Problem> = vec![];
        if let Some(a) = self.sql_analysis(tab)
            && let (Some(l), Some(e)) = (a.error_line, &a.error)
        {
            problems.push(crate::editor::Problem::line(l.saturating_sub(1) as usize, format!("Syntax: {e}")));
        }
        for (l, m) in self.db.problems.get(&path).into_iter().flatten() {
            problems.push(crate::editor::Problem::line(l.saturating_sub(1) as usize, m.clone()));
        }
        // What the last simulation did on each line (newest wins).
        let mut by_line: HashMap<usize, Hint> = HashMap::new();
        let p = path.display().to_string();
        let events = crate::module::services::debug::events(self.host, "simulator").events;
        for e in &events {
            if e["probe"] != "simulator" || e["path"].as_str() != Some(p.as_str()) {
                continue;
            }
            let Some(line) = e["line"].as_u64().filter(|l| *l > 0) else { continue };
            let n = e["count"].as_u64();
            let tables = e["table"].as_array().map(|a| a.iter().filter_map(|t| t.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
            let rows = |n: Option<u64>| match n {
                Some(1) => "1 row".to_string(),
                Some(n) => format!("{n} rows"),
                None => "rows?".into(),
            };
            let (icon, text, color) = match e["kind"].as_str().unwrap_or("") {
                "db-read" => {
                    // Show the value read when it is a single row.
                    let data = e["fields"]["data"].as_str().unwrap_or("").lines().next().unwrap_or("").to_string();
                    let extra = if n == Some(1) && !data.is_empty() { format!(": {}", clip(&data, 80)) } else { String::new() };
                    (Some(Icon::ArrowLeft), format!("read {tables} · {}{extra}", rows(n)), Color32::from_rgb(0x3A, 0xA6, 0x6A))
                }
                "db-write" => (Some(Icon::ArrowRight), format!("would write {tables} · {} (simulated, not executed)", rows(n)), Color32::from_rgb(0xE0, 0x8A, 0x2E)),
                "db-tx" => (None, e["message"].as_str().unwrap_or("").to_string(), Color32::from_rgb(0xE0, 0x8A, 0x2E)),
                _ => (None, e["message"].as_str().unwrap_or("").to_string(), palette().muted),
            };
            by_line.insert(line as usize - 1, Hint { line: line as usize - 1, text, color, icon });
        }
        (marks, by_line.into_values().collect(), problems)
    }

    /// Toolbar above a SQL tab.
    pub(super) fn sql_toolbar(&mut self, tab: TabId, ui: &mut egui::Ui) {
        let active = tab;
        let Some(path) = self.host.tab_path(tab) else { return };
        // The project's connections (loaded once per project).
        self.db_reload(false);
        let pal = palette();
        let mut run = false;
        let mut script = false;
        let mut simulate = false;
        let mut explain: Option<bool> = None;
        let mut compile = false;
        let mut part: Option<bool> = None;
        ui.horizontal_wrapped(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            // Connection for this file.
            let cur = self.sql_conn_index(&path);
            let label = cur.and_then(|i| self.db.conns.get(i)).map(|c| format!("{}  ({})", c.name, c.kind.label())).unwrap_or_else(|| "No connection".into());
            let mut pick = None;
            egui::ComboBox::from_id_salt(("sql-conn", &path)).selected_text(label).width(220.0).show_ui(ui, |ui| {
                for (i, c) in self.db.conns.iter().enumerate() {
                    if ui.selectable_label(Some(i) == cur, format!("{}  ({})", c.name, c.kind.label())).clicked() {
                        pick = Some(c.name.clone());
                    }
                }
                if self.db.conns.is_empty() {
                    ui.weak("Create one in the Database navigator (+)");
                }
            });
            if let Some(n) = pick {
                self.sql_conn.insert(path.clone(), n);
            }
            let has_conn = cur.is_some();
            let mac = cfg!(target_os = "macos");
            let (k1, k2) = if mac { ("⌘↩", "⇧⌘↩") } else { ("Ctrl+Enter", "Ctrl+Shift+Enter") };
            if ui
                .add_enabled(has_conn, egui::Button::image_and_text(icons::image(Glyph::Run, pal.ok, 14.0), "Run Statement"))
                .on_hover_text(format!("Run ONE statement — the one under the caret (or the PL/SQL block it is in; a Redis line; a MongoDB block). Results under the editor. ({k1})"))
                .clicked()
            {
                run = true;
            }
            if ui
                .add_enabled(has_conn, egui::Button::image_and_text(icons::image(Glyph::RunScript, pal.ok, 14.0), "Run Script"))
                .on_hover_text(format!("Run the WHOLE file: every statement, top to bottom, stopping at the first error. ({k2})"))
                .clicked()
            {
                script = true;
            }
            let can_sim = self.sql_analysis(active).is_some_and(|a| !a.runnables.is_empty() || a.anonymous);
            let sql = self.sql_kind(active).is_none_or(|k| k.is_sql());
            if sql && crate::chrome::icon_text_button(ui, crate::chrome::Icon::Debug, Color32::from_rgb(0x59, 0xA8, 0x69), "Simulate…", has_conn && can_sim)
                .on_hover_text("Debug a procedure / function without the database's debug mode: reads run, INSERT / UPDATE / DELETE are previewed, never executed")
                .clicked()
            {
                simulate = true;
            }
            let (units, package) = self.sql_analysis(active).map(|a| (a.units, a.package.clone())).unwrap_or_default();
            let tc = ui.visuals().text_color();
            if sql && ui.add_enabled(has_conn, egui::Button::image_and_text(icons::image(Glyph::Explain, tc, 14.0), "Explain")).on_hover_text("Execution plan of the statement under the caret (not run)").clicked() {
                explain = Some(false);
            }
            if sql && ui.add_enabled(has_conn, egui::Button::image_and_text(icons::image(Glyph::Measure, tc, 14.0), "Measure")).on_hover_text("Run the statement under the caret and measure it: time, rows, server counters").clicked() {
                explain = Some(true);
            }
            if units > 0 && ui.add_enabled(has_conn, egui::Button::image_and_text(icons::image(Glyph::Compile, tc, 14.0), "Compile")).on_hover_text("Create / replace the PL/SQL units of this file in the database; errors are marked in the editor").clicked() {
                compile = true;
            }
            if package.is_some() {
                let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                let body = self.sql_in_body(active);
                ui.separator();
                if ui.selectable_label(!body, "Spec").on_hover_text("The package specification (header)").clicked() && body {
                    part = Some(false);
                }
                if ui.selectable_label(body, "Body").on_hover_text("The package body").clicked() && !body {
                    part = Some(true);
                }
                let _ = ext;
            }
            // Tables summary.
            if let Some(a) = self.sql_analysis(active) {
                if let Some(e) = &a.error {
                    chrome::icon_label(ui, Icon::Warning, pal.attention, RichText::new(e).small().color(pal.attention)).on_hover_text("The simulator could not parse this file; R/W badges may be incomplete.");
                }
                let reads = a.summary.iter().filter(|t| !t.read_lines.is_empty()).count();
                let writes = a.summary.iter().filter(|t| !t.write_lines.is_empty()).count();
                if !a.summary.is_empty() {
                    let summary = a.summary.clone();
                    let text = format!("Tables: {reads} read · {writes} written");
                    ui.menu_button(text, |ui| {
                        ui.set_min_width(320.0);
                        for t in &summary {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&t.table).monospace().strong());
                                if !t.read_lines.is_empty() {
                                    ui.label(RichText::new(format!("R {}", lines(&t.read_lines))).small().color(Color32::from_rgb(0x3A, 0xA6, 0x6A)));
                                }
                                if !t.write_lines.is_empty() {
                                    ui.label(RichText::new(format!("W {}", lines(&t.write_lines))).small().color(Color32::from_rgb(0xE0, 0x8A, 0x2E)));
                                }
                            });
                        }
                    });
                }
            }
        });
        // Keys in the editor (IntelliJ / DataGrip conventions).
        let mut usages = false;
        let mut hierarchy = false;
        let mut decl = false;
        if self.host.tab_focused(active) {
            use egui::{Key, KeyboardShortcut as K, Modifiers as M};
            ui.input_mut(|i| {
                if i.consume_shortcut(&K::new(M::COMMAND | M::SHIFT, Key::Enter)) {
                    script = true;
                }
                if i.consume_shortcut(&K::new(M::COMMAND, Key::Enter)) {
                    run = true;
                }
                if i.consume_shortcut(&K::new(M::ALT, Key::F7)) {
                    usages = true;
                }
                if i.consume_shortcut(&K::new(M::CTRL | M::ALT, Key::H)) {
                    hierarchy = true;
                }
                if i.consume_shortcut(&K::new(M::COMMAND, Key::B)) {
                    decl = true;
                }
            });
        }
        if usages {
            self.refs_find_at_caret();
        }
        if hierarchy {
            self.refs_hierarchy_at_caret();
        }
        if decl {
            self.refs_goto_declaration();
        }
        if run {
            self.sql_run(false);
        }
        if script {
            self.sql_run(true);
        }
        if let Some(measure) = explain {
            self.sql_analyse_caret(measure);
        }
        if compile {
            self.sql_compile();
        }
        if let Some(body) = part {
            self.sql_switch_part(&path, body);
        }
        if simulate {
            self.sql_open_simulate(&path);
        }
    }

    /// Run the statement under the caret (or the whole script).
    pub(super) fn sql_run(&mut self, whole: bool) {
        let Some((active, path, text, at)) = self.active_doc() else { return };
        let caret = super::byte_at(&text, at);
        let kind = self.sql_conn_index(&path).and_then(|i| self.db.conns.get(i)).map(|c| c.kind).unwrap_or_default();
        let stmts = crate::db::console_statements(kind, &text, caret, whole);
        if stmts.is_empty() {
            self.host.set_status("Nothing to run here.".into());
            return;
        }
        let Some(i) = self.sql_conn_index(&path) else {
            self.host.set_status("No database connection — create one in the Database tool window.".into());
            return;
        };
        let name = self.db.conns[i].name.clone();
        if let Err(e) = self.db_ensure(Some(&name)) {
            self.host.set_status(&e);
            return;
        }
        self.db.script_total = stmts.len();
        self.host.set_status(&if whole { format!("Running {} statements on {name}…", stmts.len()) } else { format!("Running on {name}…") });
        // A connection's console saves itself (like DataGrip's): run = saved.
        let is_console = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("console.")) && path.components().any(|c| c.as_os_str() == ".kernway");
        if is_console && self.host.tab_dirty(active) == Some(true) {
            self.host.save_open_files(std::slice::from_ref(&path), "run in the console");
        }
        // Results show under the editor, in this tab (not in the bottom window).
        self.sql.results_open = true;
        self.db_run_user(&stmts[0], stmts[1..].to_vec());
    }

    /// Show database results under the active query tab, or under the
    /// connection's console tab when another tab is in front.
    pub(super) fn show_db_results(&mut self) {
        if !self.active().is_some_and(|t| self.is_sql(t))
            && let Some(conn) = self.db.active().map(String::from)
        {
            self.sql_open_console(&conn);
        }
        self.sql.results_open = true;
    }

    /// The results of the tab's connection, docked under its editor (resizable).
    pub(super) fn sql_results_pane(&mut self, tab: TabId, ui: &mut egui::Ui) {
        if !self.sql.results_open {
            return;
        }
        let Some(path) = self.host.tab_path(tab) else { return };
        let Some(conn) = self.sql_conn_index(&path).and_then(|i| self.db.conns.get(i)).map(|c| c.name.clone()) else { return };
        // Only this connection's results.
        if self.db.active() != Some(conn.as_str()) || (self.db.result.is_none() && self.db.pending.is_none()) {
            return;
        }
        let pal = palette();
        let mut close = false;
        let h = (ui.available_height() * 0.45).max(160.0);
        crate::theme::splitter_panel(ui, egui::Panel::bottom(("sql-results", conn.clone())).resizable(true).default_size(h).min_size(90.0).frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(6, 4))), |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Results — {conn}")).strong());
                if self.db.pending.is_some() {
                    ui.spinner();
                }
                ui.separator();
                self.db_results_header(ui, &conn);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if crate::chrome::icon_button(ui, crate::chrome::Icon::Hide, "Hide results", true).clicked() {
                        close = true;
                    }
                });
            });
            self.db_result_view(ui);
        });
        if close {
            self.sql.results_open = false;
        }
    }

    /// The connection kind of a query tab (None: not bound).
    pub(super) fn sql_kind(&self, tab: TabId) -> Option<crate::db::Kind> {
        let p = self.host.tab_path(tab)?;
        self.sql_conn_index(&p).and_then(|i| self.db.conns.get(i)).map(|c| c.kind)
    }

    /// The query console of a connection (a file under `.kernway/db/<conn>/`,
    /// kept between sessions), opened in a tab bound to the connection.
    pub(super) fn sql_open_console(&mut self, conn: &str) -> Option<TabId> {
        let root = self.host.project_root()?;
        let kind = self.db.config(conn)?.kind;
        let safe: String = conn.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
        let dir = root.join(".kernway").join("db").join(&safe);
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(crate::db::console_file(kind));
        if !path.exists() {
            let head = match kind {
                crate::db::Kind::Redis => format!("# {conn} — one command per line; ⌘↩ runs the line under the caret\n"),
                crate::db::Kind::MongoDb => format!("// {conn} — a blank line between commands; ⌘↩ runs the one under the caret\n"),
                _ => format!("-- {conn} — ⌘↩ runs the statement under the caret, ⇧⌘↩ the whole console\n"),
            };
            let _ = std::fs::write(&path, head);
        }
        let path = path.canonicalize().unwrap_or(path);
        self.sql_conn.insert(path.clone(), conn.to_string());
        let i = self.host.open_file(&path)?;
        self.db_open(conn);
        Some(i)
    }

    /// Put `query` at the end of a connection's console (shown, not run).
    pub(super) fn sql_console_append(&mut self, conn: &str, query: &str) {
        let Some(i) = self.sql_open_console(conn) else { return };
        let kind = self.db.config(conn).map(|c| c.kind).unwrap_or_default();
        let Some(text) = self.host.tab_text(i) else { return };
        let sep = if text.is_empty() || text.ends_with("\n\n") { "" } else if text.ends_with('\n') { "\n" } else { "\n\n" };
        let terminator = if kind.is_sql() && !query.trim_end().ends_with(';') { ";" } else { "" };
        self.append_to_tab(i, &format!("{sep}{}{terminator}\n", query.trim_end()));
    }

    /// Put `query` at the end of a connection's console and run it there.
    pub(super) fn sql_console_run(&mut self, conn: &str, query: &str) {
        let Some(i) = self.sql_open_console(conn) else { return };
        let kind = self.db.config(conn).map(|c| c.kind).unwrap_or_default();
        let Some(text) = self.host.tab_text(i) else { return };
        let sep = if text.is_empty() || text.ends_with("\n\n") { "" } else if text.ends_with('\n') { "\n" } else { "\n\n" };
        let terminator = if kind.is_sql() && !query.trim_end().ends_with(';') { ";" } else { "" };
        self.append_to_tab(i, &format!("{sep}{query}{terminator}\n"));
        self.sql_run(false);
    }

    /// The statement under the caret of the active SQL tab, its connection selected.
    fn sql_caret_statement(&mut self) -> Option<String> {
        let (_, path, text, at) = self.active_doc()?;
        let caret = super::byte_at(&text, at);
        let d = self.sql_dialect(&path, &text);
        let stmt = crate::db::script_statement_at(&text, caret, d)?.text;
        let i = self.sql_conn_index(&path)?;
        let name = self.db.conns[i].name.clone();
        self.db_ensure(Some(&name)).ok()?;
        Some(stmt)
    }

    /// Explain / Measure the statement under the caret.
    pub(super) fn sql_analyse_caret(&mut self, measure: bool) {
        let Some(stmt) = self.sql_caret_statement() else {
            self.host.set_status("No statement / connection here.".into());
            return;
        };
        if measure && self.db.config(self.db.active().unwrap_or("")).is_some_and(|c| crate::db::is_prod(&c.env)) && crate::db::is_write(&stmt) {
            self.host.set_status("Measure does not run changes on production — use Explain.".into());
            return;
        }
        self.db_analyse(&stmt, measure);
        self.show_db_results();
    }

    /// Whether the caret is in the package body part of the file.
    pub(super) fn sql_in_body(&self, tab: TabId) -> bool {
        let ext = self.host.tab_path(tab).and_then(|p| p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase())).unwrap_or_default();
        match ext.as_str() {
            "pkb" => true,
            "pks" => false,
            _ => {
                let caret = self.host.tab_caret(tab).map(|c| c.0).unwrap_or(0);
                let text = self.host.tab_text(tab).unwrap_or_default();
                let lines: Vec<&str> = text.lines().collect();
                (0..=caret.min(lines.len().saturating_sub(1))).rev().find_map(|i| {
                    let l = lines.get(i).copied().unwrap_or("").to_ascii_uppercase();
                    l.contains("PACKAGE BODY").then_some(true).or_else(|| (l.contains("PACKAGE ") && !l.contains("BODY") && (l.contains("CREATE") || l.trim_start().starts_with("PACKAGE"))).then_some(false))
                })
                .unwrap_or(false)
            }
        }
    }

    /// Spec ⇄ Body: the sibling file (`.pks` / `.pkb`), the other part of a
    /// combined file, or the part fetched from the database.
    pub(super) fn sql_switch_part(&mut self, path: &Path, body: bool) {
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if matches!(ext.as_str(), "pks" | "pkb") {
            let sib = path.with_extension(if body { "pkb" } else { "pks" });
            if sib.exists() {
                if let Some(c) = self.sql_conn.get(path).cloned() {
                    self.sql_conn.insert(sib.canonicalize().unwrap_or(sib.clone()), c);
                }
                self.host.open_file(&sib);
                return;
            }
            let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            if let Some(i) = self.sql_conn_index(path) {
                let conn = self.db.conns[i].name.clone();
                self.db_request_source(&conn, crate::db::RoutineInfo { name, kind: if body { "package body".into() } else { "package spec".into() }, valid: true }, true);
            }
            return;
        }
        // One file with both parts: jump to the other one.
        let Some((tab, _, text, _)) = self.active_doc() else { return };
        let target = text.lines().position(|l| {
            let l = l.to_ascii_uppercase();
            if body { l.contains("PACKAGE BODY") } else { l.contains("PACKAGE ") && !l.contains("BODY") }
        });
        if let Some(l) = target {
            self.host.set_caret(tab, (l, 0), None);
        }
    }

    /// Compile: CREATE OR REPLACE every PL/SQL unit of the active file.
    pub(super) fn sql_compile(&mut self) {
        let Some((_, path, text, _)) = self.active_doc() else { return };
        let d = self.sql_dialect(&path, &text);
        let units: std::collections::VecDeque<(String, u32)> = crate::db::split_script(&text, d)
            .into_iter()
            .filter(|s| crate::db::oracle::is_plsql(&s.text) || (d == Dialect::MySql && s.text.to_ascii_uppercase().contains("CREATE") && (s.text.to_ascii_uppercase().contains("PROCEDURE") || s.text.to_ascii_uppercase().contains("FUNCTION") || s.text.to_ascii_uppercase().contains("TRIGGER"))))
            .map(|s| (s.text, s.line))
            .collect();
        if units.is_empty() {
            self.host.set_status("No package / procedure / function in this file.".into());
            return;
        }
        let Some(i) = self.sql_conn_index(&path) else { return };
        let name = self.db.conns[i].name.clone();
        if self.db_ensure(Some(&name)).is_err() {
            return;
        }
        // Production: confirmed like any change (the whole file as a script).
        if self.db.conns[i].env.eq_ignore_ascii_case("prod") || crate::db::is_prod(&self.db.conns[i].env) {
            let all: Vec<String> = units.iter().map(|(t, _)| t.clone()).collect();
            self.db_run_user(&all[0], all[1..].to_vec());
            return;
        }
        // Saved first, as other editors do.
        let n = units.len();
        self.sql.compile = Some(CompileRun { path: path.clone(), queue: units, current: None, errors: vec![], units: n });
        self.db.problems.remove(&path);
        self.sql_compile_next();
        self.show_db_results();
    }

    fn sql_compile_next(&mut self) {
        let Some(c) = self.sql.compile.as_mut() else { return };
        let Some((text, line)) = c.queue.pop_front() else {
            let c = self.sql.compile.take().unwrap();
            if c.errors.is_empty() {
                self.host.set_status(&format!("Compiled ({} unit{})", c.units, if c.units == 1 { "" } else { "s" }));
                self.db.problems.remove(&c.path);
                self.db.problems_list.clear();
            } else {
                self.host.set_status(&format!("{} compile error(s)", c.errors.len()));
                let file = c.path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
                self.db.problems_list = c.errors.iter().map(|(l, m)| (file.clone(), *l, m.clone())).collect();
                self.db.problems.insert(c.path, c.errors);
                self.db.tab = super::panel::ResultTab::Problems;
            }
            let id = self.db.take_id();
            if let Some(s) = self.db.session() {
                s.send(crate::db::Req::Objects { id });
            }
            return;
        };
        match self.db_run(&text) {
            Ok(id) => {
                if let Some(c) = self.sql.compile.as_mut() {
                    c.current = Some((id, line));
                }
                self.db.pending = Some(id);
            }
            Err(e) => {
                self.host.set_status(&e);
                self.sql.compile = None;
            }
        }
    }

    /// A reply for the compile in progress? Records its errors, runs the next unit.
    pub(super) fn sql_compile_reply(&mut self, id: u64, result: &Result<crate::db::ResultSet, String>) {
        let Some(c) = self.sql.compile.as_mut() else { return };
        let Some((cid, start)) = c.current else { return };
        if cid != id {
            return;
        }
        c.current = None;
        if let Err(e) = result {
            // "PACKAGE BODY X compiled with errors:\n  line 12, col 5: PLS-…"
            let mut any = false;
            for l in e.lines().skip(1) {
                let l = l.trim();
                if let Some(rest) = l.strip_prefix("line ")
                    && let Some((n, msg)) = rest.split_once(", col ")
                    && let Ok(n) = n.trim().parse::<u32>()
                {
                    c.errors.push((start + n.saturating_sub(1), format!("col {msg}")));
                    any = true;
                }
            }
            if !any {
                c.errors.push((start, e.lines().next().unwrap_or(e).to_string()));
            }
        }
        self.sql_compile_next();
    }

    /// Do what a SQL file's menu item does (`db_sql_action`): `action` is
    /// one of [`super::tools::SQL_ACTIONS`], in tab `tab` at its caret.
    pub(super) fn sql_action(&mut self, tab: TabId, action: &str) -> Result<(), String> {
        let path = self.host.tab_path(tab).ok_or("not a file")?;
        let needs_conn = !matches!(action, "spec" | "body");
        if needs_conn && self.sql_conn_index(&path).is_none() {
            return Err("this SQL file has no connection (pick one on its toolbar)".into());
        }
        self.host.focus_tab(tab);
        match action {
            "run" => self.sql_run(false),
            "script" => self.sql_run(true),
            "explain" => self.sql_analyse_caret(false),
            "measure" => self.sql_analyse_caret(true),
            "compile" => self.sql_compile(),
            "simulate" => self.sql_open_simulate(&path),
            "spec" | "body" => self.sql_switch_part(&path, action == "body"),
            "declaration" => self.refs_goto_declaration(),
            "usages" => self.refs_find_at_caret(),
            "hierarchy" => self.refs_hierarchy_at_caret(),
            "diagram" => {
                let (_, w) = self.refs_word_at_caret().ok_or("no name at the caret")?;
                let conn = self.sql_conn_index(&path).and_then(|i| self.db.conns.get(i)).map(|c| c.name.clone()).ok_or("no connection")?;
                self.er_open_table(&conn, &w);
            }
            other => return Err(format!("unknown action {other}")),
        }
        Ok(())
    }

    pub(super) fn sql_open_simulate(&mut self, path: &Path) {
        let Some(i) = self.sql_conn_index(path) else { return };
        let conn = self.db.conns[i].name.clone();
        // Default: the subprogram the caret is in.
        let Some(tab) = self.active() else { return };
        let caret_line = self.host.tab_caret(tab).map(|c| c.0 as u32 + 1).unwrap_or(1);
        let Some(a) = self.sql_analysis(tab) else { return };
        let program = a.runnables.iter().rposition(|r| r.line <= caret_line).unwrap_or(0);
        let values = a.runnables.get(program).map(|r| r.params.iter().map(default_value).collect()).unwrap_or_default();
        self.sql.dialog = Some(SimDialog { path: path.to_path_buf(), conn, program, values, stop_on_entry: true });
    }

    /// The "Simulate…" dialog: which procedure, its arguments, go.
    pub(super) fn sql_simulate_window(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.sql.dialog.take() else { return };
        // The file's analysis (kept fresh while its tab is open).
        let runnables = self.sql.analysis.get(&d.path).map(|(_, _, a)| (a.runnables.clone(), a.anonymous)).unwrap_or_default();
        let (runnables, anonymous) = runnables;
        let conns: Vec<String> = self.db.conns.iter().map(|c| format!("{}  ({})", c.name, c.kind.label())).collect();
        let names: Vec<String> = self.db.conns.iter().map(|c| c.name.clone()).collect();
        let pal = palette();
        let mut changed_program = false;
        let out = dialog::show(ctx, "sql-simulate", "Simulate Procedure", Size::Medium, &[("Cancel", Role::Normal), ("Simulate", Role::Primary)], &[true, !runnables.is_empty() || anonymous], |_| {}, |ui| {
            ui.add(egui::Label::new(RichText::new("Steps through the code without the database's debug mode. Queries run (read-only); INSERT / UPDATE / DELETE / MERGE are previewed and never executed; COMMIT is reported only.").color(pal.muted)).wrap());
            ui.add_space(12.0);
            dialog::form(ui, "sql-simulate", |form| {
                form.labelled("Connection", |ui, w, label| {
                    let cur = names.iter().position(|n| *n == d.conn);
                    egui::ComboBox::from_id_salt("sim-conn").selected_text(cur.map(|i| conns[i].clone()).unwrap_or_default()).width(w).show_ui(ui, |ui| {
                        for (i, c) in conns.iter().enumerate() {
                            if ui.selectable_label(Some(i) == cur, c).clicked() {
                                d.conn = names[i].clone();
                            }
                        }
                    })
                    .response
                    .labelled_by(label);
                });
                form.labelled("Run", |ui, w, label| {
                    let shown = runnables.get(d.program).map(|r| format!("{} {}", if r.function { "function" } else { "procedure" }, r.name)).unwrap_or_else(|| "the anonymous block".into());
                    ui.add_enabled_ui(runnables.len() > 1, |ui| {
                        egui::ComboBox::from_id_salt("sim-prog").selected_text(shown).width(w).show_ui(ui, |ui| {
                            for (i, r) in runnables.iter().enumerate() {
                                if ui.selectable_label(i == d.program, format!("{} {}", if r.function { "function" } else { "procedure" }, r.name)).clicked() {
                                    d.program = i;
                                    changed_program = true;
                                }
                            }
                        })
                        .response
                        .labelled_by(label);
                    });
                });
                if let Some(r) = runnables.get(d.program) {
                    if d.values.len() != r.params.len() {
                        d.values = r.params.iter().map(default_value).collect();
                    }
                    for (k, (name, mode, ty, _)) in r.params.iter().enumerate() {
                        let m = match mode {
                            Mode::In => "IN",
                            Mode::Out => "OUT",
                            Mode::InOut => "IN OUT",
                        };
                        // A parameter as the code names it, its direction after it.
                        form.labelled(&format!("{} {m}", name.to_ascii_lowercase()), |ui, w, label| {
                            if *mode == Mode::Out {
                                ui.label(RichText::new(format!("{ty} — set by the procedure")).color(pal.muted));
                            } else {
                                ui.add(egui::TextEdit::singleline(&mut d.values[k]).desired_width(w).hint_text(format!("{ty} — empty = NULL")).font(egui::TextStyle::Monospace))
                                    .labelled_by(label)
                                    .on_hover_text("An expression: 42, 'text', NULL, SYSDATE, DATE '2026-01-31' …");
                            }
                        });
                    }
                }
                form.check(&mut d.stop_on_entry, "Stop at the first statement");
            });
        });
        if changed_program {
            d.values.clear();
        }
        match out {
            Outcome::Clicked(1) => self.sql_start_simulation(&d, runnables.get(d.program).cloned()),
            Outcome::Clicked(_) | Outcome::Closed => {}
            Outcome::None => self.sql.dialog = Some(d),
        }
    }

    fn sql_start_simulation(&mut self, d: &SimDialog, r: Option<Runnable>) {
        let mut args = serde_json::Map::new();
        if let Some(r) = &r {
            for ((name, mode, _, _), v) in r.params.iter().zip(&d.values) {
                args.insert(name.to_ascii_lowercase(), json!(if *mode == Mode::Out || v.trim().is_empty() { "NULL" } else { v.trim() }));
            }
        }
        let program = r.as_ref().map(|r| r.name.clone()).unwrap_or_default();
        let name = format!("Simulate {}", if program.is_empty() { "block".to_string() } else { program.clone() });
        let cfg = json!({
            "name": name, "type": "sql", "request": "launch",
            "connection": d.conn, "program": program, "args": args,
            "source": d.path.display().to_string(), "stopOnEntry": d.stop_on_entry,
        });
        self.sql_conn.insert(d.path.clone(), d.conn.clone());
        if let Err(e) = self.host.call("debug.start", cfg) {
            self.host.set_status(&e);
        }
    }
}

/// A parameter's starting value in the dialog: its DEFAULT, else empty (= NULL).
fn default_value(p: &(String, Mode, String, Option<String>)) -> String {
    match (&p.1, &p.3) {
        (Mode::Out, _) => String::new(),
        (_, Some(d)) => d.clone(),
        _ => String::new(),
    }
}

fn lines(v: &[u32]) -> String {
    let mut s: Vec<String> = v.iter().take(6).map(|l| l.to_string()).collect();
    if v.len() > 6 {
        s.push("…".into());
    }
    format!("line {}", s.join(", "))
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n { format!("{}…", s.chars().take(n).collect::<String>()) } else { s.to_string() }
}

/// Parse a file and collect what the editor shows.
pub(super) fn analyse(text: &str, d: Dialect) -> Analysis {
    let mut a = Analysis::default();
    let units = match crate::sqlsim::parse::parse(text, d) {
        Ok(u) => u,
        Err(e) => {
            a.error = Some(e.message.clone());
            a.error_line = Some(e.line);
            a.units = crate::db::split_script(text, d).iter().filter(|s| crate::db::oracle::is_plsql(&s.text) && !s.text.trim_start().to_ascii_uppercase().starts_with("BEGIN") && !s.text.trim_start().to_ascii_uppercase().starts_with("DECLARE")).count();
            // Fall back to statement-by-statement table analysis.
            let mut lines = vec![];
            for s in crate::db::split_script(text, d) {
                let acc = access::tables(&s.text, d);
                if !acc.is_empty() {
                    lines.push(access::LineAccess { line: s.line, access: acc, sub: None });
                }
            }
            fill(&mut a, &lines);
            return a;
        }
    };
    let lines = access::analyze(&units, d);
    fill(&mut a, &lines);
    for u in &units {
        match u.kind {
            UnitKind::PackageSpec => {
                a.package = Some(u.name.clone());
                a.units += 1;
            }
            UnitKind::Trigger => a.units += 1,
            _ => {}
        }
        if matches!(u.kind, UnitKind::PackageBody | UnitKind::Procedure | UnitKind::Function) {
            a.units += 1;
            if u.kind == UnitKind::PackageBody {
                a.package = Some(u.name.clone());
            }
        }
        match u.kind {
            UnitKind::PackageBody | UnitKind::Procedure | UnitKind::Function => {
                for s in u.subs.iter().filter(|s| s.block.is_some()) {
                    let name = if u.kind == UnitKind::PackageBody { format!("{}.{}", u.name, s.name) } else { s.name.clone() };
                    a.runnables.push(Runnable {
                        name,
                        function: s.kind == SubKind::Function,
                        params: s.params.iter().map(|p| (p.name.clone(), p.mode, p.ty.clone(), p.default.clone())).collect(),
                        line: s.line,
                    });
                }
            }
            UnitKind::Anonymous => a.anonymous = true,
            _ => {}
        }
    }
    a
}

/// `db_sql_tables` (MCP): the analysis as JSON.
pub(super) fn analysis_json(text: &str, d: Dialect) -> serde_json::Value {
    let a = analyse(text, d);
    let mut lines = vec![];
    if let Ok(units) = crate::sqlsim::parse::parse(text, d) {
        for l in access::analyze(&units, d) {
            lines.push(json!({ "line": l.line, "in": l.sub, "reads": l.access.iter().filter(|x| !x.write).map(|x| &x.table).collect::<Vec<_>>(),
                               "writes": l.access.iter().filter(|x| x.write).map(|x| &x.table).collect::<Vec<_>>() }));
        }
    }
    json!({
        "tables": a.summary.iter().map(|t| json!({ "table": t.table, "read_lines": t.read_lines, "write_lines": t.write_lines })).collect::<Vec<_>>(),
        "lines": lines,
        "programs": a.runnables.iter().map(|r| json!({ "name": r.name, "function": r.function, "line": r.line,
            "params": r.params.iter().map(|(n, m, t, d)| json!({ "name": n, "mode": format!("{m:?}").to_ascii_uppercase(), "type": t, "default": d })).collect::<Vec<_>>() })).collect::<Vec<_>>(),
        "parse_error": a.error,
    })
}

fn fill(a: &mut Analysis, lines: &[access::LineAccess]) {
    a.marks = lines
        .iter()
        .map(|l| {
            let write = l.access.iter().any(|x| x.write);
            let mut tip = String::new();
            for x in &l.access {
                tip.push_str(&format!("{} {}\n", if x.write { "writes" } else { "reads " }, x.table));
            }
            Mark { line: l.line as usize - 1, write, tip: tip.trim_end().to_string() }
        })
        .collect();
    a.summary = access::summary(lines);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analysis_of_a_package_file() {
        let src = "CREATE OR REPLACE PACKAGE BODY p AS\n  PROCEDURE a(x IN NUMBER, y OUT NUMBER) IS\n  BEGIN\n    SELECT 1 INTO y FROM t WHERE id = x;\n    UPDATE t SET v = 1;\n  END;\nEND;\n/\n";
        let a = analyse(src, Dialect::Oracle);
        assert_eq!(a.error, None);
        assert_eq!(a.runnables.len(), 1);
        assert_eq!(a.runnables[0].name, "P.A");
        assert_eq!(a.marks.iter().map(|m| (m.line, m.write)).collect::<Vec<_>>(), [(3, false), (4, true)]);
        assert_eq!(a.summary[0].table, "T");
    }

    #[test]
    fn a_plsql_file_follows_an_oracle_connection() {
        use crate::db::Kind::{MySql, Oracle};
        let p = |s: &str| PathBuf::from(s);
        // MySQL selected: a package body still goes to the Oracle connection…
        assert_eq!(fallback_conn(&[Oracle, MySql], 1, &p("oracle/order_pkg.pkb")), Some(0));
        assert_eq!(fallback_conn(&[MySql, Oracle], 0, &p("x/ORDERS.TRG")), Some(1));
        // …but a .sql file (any database) follows the selection,
        assert_eq!(fallback_conn(&[Oracle, MySql], 1, &p("mysql/shop.sql")), Some(1));
        // with no Oracle connection there is nothing better,
        assert_eq!(fallback_conn(&[MySql], 0, &p("a.pks")), Some(0));
        // and no connection at all is none.
        assert_eq!(fallback_conn(&[], 0, &p("a.pks")), None);
    }
}

/// The connection a SQL file runs on: chosen for it, else the folder it
/// was opened from (`.kernway/db/<conn>/`), else [`fallback_conn`].
pub(super) fn conn_index(db: &super::panel::DbView, sql_conn: &HashMap<PathBuf, String>, path: &Path) -> Option<usize> {
    if let Some(name) = sql_conn.get(path)
        && let Some(i) = db.conns.iter().position(|c| &c.name == name)
    {
        return Some(i);
    }
    let comps: Vec<String> = path.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if let Some(k) = comps.windows(2).position(|w| w[0] == ".kernway" && w[1] == "db")
        && let Some(dir) = comps.get(k + 2)
        && let Some(i) = db.conns.iter().position(|c| c.name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect::<String>() == *dir)
    {
        return Some(i);
    }
    let kinds: Vec<crate::db::Kind> = db.conns.iter().map(|c| c.kind).collect();
    fallback_conn(&kinds, db.selected, path)
}

/// The connection of a file nobody chose one for: the selected one — except
/// that a file that can only be Oracle PL/SQL (package spec / body,
/// procedure, function, trigger) follows an Oracle connection when another
/// kind is selected: analysing it as MySQL shows false errors, and Run Script
/// would send it to the wrong database.
fn fallback_conn(kinds: &[crate::db::Kind], selected: usize, path: &Path) -> Option<usize> {
    use crate::db::Kind;
    let selected = selected.min(kinds.len().checked_sub(1)?);
    if is_plsql_file(path) && kinds[selected] != Kind::Oracle {
        if let Some(i) = kinds.iter().position(|k| *k == Kind::Oracle) {
            return Some(i);
        }
    }
    Some(selected)
}

/// Extensions only Oracle PL/SQL units use (`.sql` may be any database).
fn is_plsql_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["pks", "pkb", "pck", "prc", "fnc", "trg"].contains(&e.to_ascii_lowercase().as_str()))
}

impl super::Db {
    /// A SQL file's right-click menu at the caret: each item runs
    /// `db_sql_action`, as an agent would (module standard, rule 5).
    pub(super) fn sql_menu(&self, tab: TabId, host: &dyn crate::module::Host) -> Vec<Command> {
        let Some(path) = host.tab_path(tab) else { return vec![] };
        let has_conn = conn_index(&self.db, &self.sql_conn, &path).is_some();
        let a = self.sql.analysis.get(&path).map(|(_, _, a)| a);
        let (units, package, sim) = a.map(|a| (a.units, a.package.is_some(), !a.runnables.is_empty() || a.anonymous)).unwrap_or_default();
        let word = host.tab_text(tab).zip(host.tab_caret(tab)).and_then(|(t, c)| super::refs::word_at(&t, c));
        let conn = conn_index(&self.db, &self.sql_conn, &path).and_then(|i| self.db.conns.get(i)).map(|c| c.name.clone());
        let on_table = match (&word, &conn) {
            (Some((_, w)), Some(c)) => self.db.rt.get(c).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).is_some_and(|o| o.iter().any(|x| x.name.eq_ignore_ascii_case(w) && matches!(x.kind.as_str(), "table" | "view"))),
            _ => false,
        };
        let mac = cfg!(target_os = "macos");
        let k = |m: &str, o: &str| if mac { m.to_string() } else { o.to_string() };
        let item = |action: &str, label: String, icon: Icon, enabled: bool| Command::new("db_sql_action", json!({ "action": action }), label).icon(icon).enabled(enabled);
        let g = Icon::Glyph;
        let mut v = vec![
            item("run", format!("Run Statement   {}", k("⌘↩", "Ctrl+Enter")), g(Glyph::Run), has_conn),
            item("script", format!("Run Script   {}", k("⇧⌘↩", "Ctrl+Shift+Enter")), g(Glyph::RunScript), has_conn),
            item("explain", "Explain Plan".into(), g(Glyph::Explain), has_conn),
            item("measure", "Measure".into(), g(Glyph::Measure), has_conn),
        ];
        if units > 0 {
            v.push(item("compile", "Compile".into(), g(Glyph::Compile), has_conn));
        }
        if sim {
            // The debug icon, the one every language uses.
            v.push(item("simulate", "Simulate…".into(), Icon::Debug, has_conn));
        }
        let on_word = has_conn && word.is_some();
        v.push(item("declaration", format!("Go to Declaration   {}", k("⌘B", "Ctrl+B")), g(Glyph::Code), on_word));
        v.push(item("usages", format!("Find Usages   {}", k("⌥F7", "Alt+F7")), g(Glyph::Usages), on_word));
        v.push(item("hierarchy", format!("Call Hierarchy   {}", k("⌃⌥H", "Ctrl+Alt+H")), g(Glyph::Hierarchy), on_word));
        if on_table {
            v.push(item("diagram", "Relations Diagram".into(), g(Glyph::Diagram), has_conn));
        }
        if package {
            v.push(Command::new("db_sql_action", json!({ "action": "spec" }), "Go to Spec"));
            v.push(Command::new("db_sql_action", json!({ "action": "body" }), "Go to Body"));
        }
        v
    }

    /// A PL/SQL file in the Project tree: usages of the unit it holds.
    pub(super) fn file_menu(&self, path: &Path) -> Vec<Command> {
        let unit = path.extension().is_some_and(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "pks" | "pkb" | "pck" | "prc" | "fnc" | "trg"));
        if !unit {
            return vec![];
        }
        vec![Command::new("db_file_usages", json!({ "path": path }), "Find Usages of This Unit").icon(Icon::Glyph(Glyph::Usages))]
    }
}
