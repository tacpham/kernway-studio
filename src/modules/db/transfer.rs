//! Export / Import Data dialogs (src/db/transfer.rs does the work, on the
//! connection's thread):
//!
//! * **Export Data…** (table) / **Export Schema…** (connection): the tables to
//!   take, a format (CSV, TSV, JSON, JSON Lines, XML, SQL, Markdown), for SQL
//!   the DDL and / or the data and one file or one per table, and a folder.
//! * **Import Data…** (table): a file (CSV, TSV, JSON, JSON Lines, XML, SQL),
//!   a preview of its first rows, which file column goes into which table
//!   column, "delete existing rows first". One transaction: an error rolls
//!   everything back. A production connection asks first; a read-only one
//!   refuses.
//!
//! Progress and the outcome show in the status bar; MCP tools `db_export_data`
//! and `db_import_data` do the same without the dialogs.

use super::Cx;
use crate::db::export::Format;
use crate::db::backup::RestoreMode;
use crate::db::transfer::{self, ExportJob, ImportJob, Rows};
use crate::db::{self, ColumnInfo, Reply};
use crate::dialog::{self, Outcome, Role, Size};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub(super) struct ExportForm {
    pub conn: String,
    /// (table, chosen)
    pub tables: Vec<(String, bool)>,
    pub format: Format,
    pub dir: String,
    pub ddl: bool,
    pub data: bool,
    pub one_file: bool,
    pub filter: String,
    /// Export this SELECT (every row) as `tables[0]`.
    pub query: Option<String>,
    /// XML: write an XSD beside it.
    pub xsd: bool,
    /// A backup: one script, DDL + data, named `file`.
    pub backup: bool,
    pub file: String,
    /// XML: also transform it with this stylesheet ("" = no).
    pub xslt: String,
}

/// Backup…: the whole database, with its own engine, into a `.kwbackup` folder.
pub(super) struct BackupForm {
    pub conn: String,
    pub dir: String,
    /// The folder's name (`<conn>-<time>.kwbackup`).
    pub file: String,
    /// Also kernway's portable SQL script.
    pub portable: bool,
}

/// Restore…: a backup script run on a connection.
pub(super) struct RestoreForm {
    pub conn: String,
    pub path: String,
    /// What the backup holds (a line per fact) — read when it is chosen.
    pub holds: Option<Result<Vec<String>, String>>,
    /// A `.kwbackup` (verified) rather than a portable `.sql` script.
    pub native: bool,
    pub mode: RestoreMode,
    pub confirmed: bool,
}

pub(super) struct ImportForm {
    pub conn: String,
    pub table: String,
    pub path: String,
    pub format: Option<Format>,
    pub preview: Option<Result<(Vec<String>, Rows), String>>,
    /// File column → table column ("" = skip).
    pub mapping: Vec<(String, String)>,
    pub truncate: bool,
    /// XML: the schema it was checked against (read with the preview).
    pub schema: Option<String>,
    /// XML of another shape: turned into rows by this stylesheet first.
    pub xslt: String,
    /// Production: the second question was answered.
    pub confirmed: bool,
}

pub(super) enum Form {
    Export(ExportForm),
    Import(ImportForm),
    Backup(BackupForm),
    Restore(RestoreForm),
}

pub(super) struct Running {
    pub id: u64,
    /// A backup's folder (what db_restore takes).
    pub path: Option<PathBuf>,
    pub conn: String,
    pub what: String,
    pub table: String,
    pub rows: u64,
}

#[derive(Default)]
pub(super) struct Transfer {
    pub form: Option<Form>,
    /// The outcome of a restore: (title, lines, identical).
    pub report: Option<(String, Vec<String>, bool)>,
    pub running: Vec<Running>,
    /// MCP waits: finished jobs by id.
    pub done: HashMap<u64, Result<J, String>>,
}

/// How a database is backed up, and what that needs.
fn backup_engine(kind: db::Kind) -> (&'static str, &'static str) {
    match kind {
        db::Kind::Oracle => ("Oracle Data Pump — the schema, consistent at one moment (DBMS_DATAPUMP, over this connection)", "Needs READ, WRITE on the directory DATA_PUMP_DIR (ask the DBA once)."),
        db::Kind::SqlServer => ("SQL Server BACKUP DATABASE — the whole database (COPY_ONLY, CHECKSUM, verified)", "The .bak also stays on the server (a restore reads it there); copying it here needs ADMINISTER BULK OPERATIONS."),
        db::Kind::Postgres => ("pg_dump — the whole database: every schema, extensions, policies, large objects, partitions", "Needs pg_dump / pg_restore of the server's version or newer on this computer."),
        db::Kind::MySql => ("kernway's dump of the database, like mysqldump: tables, rows (binary in hex), views, routines, triggers, events", "Restoring functions may need log_bin_trust_function_creators when binary logging is on."),
        db::Kind::Sqlite => ("A copy of the database file (VACUUM INTO)", ""),
        _ => ("Backups need a SQL database", ""),
    }
}

/// Formats offered for export (all) and import (data files and SQL).
const IMPORT_FORMATS: [Format; 6] = [Format::Csv, Format::Tsv, Format::Json, Format::Jsonl, Format::Xml, Format::SqlInsert];

fn default_dir(cx: &Cx<'_>, conn: &str) -> PathBuf {
    let stamp = chrono_stamp();
    let base = cx.host.project_root().map(|p| p.join("exports")).unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Downloads").join("kernway-exports"));
    base.join(format!("{conn}-{stamp}"))
}

/// `20261127-1102` (local time is not needed: UTC from the system clock).
fn chrono_stamp() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}", secs / 3600, secs % 3600 / 60)
}

impl Cx<'_> {
    /// Tables of a connection known to the navigator (cached objects).
    fn transfer_tables(&self, conn: &str) -> Vec<String> {
        self.db.rt.get(conn).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).map(|o| o.iter().filter(|x| x.kind == "table").map(|x| x.name.clone()).collect()).unwrap_or_default()
    }

    /// Export Data… for some tables (`chosen` checked; all tables listed).
    pub(super) fn transfer_export_form(&mut self, conn: &str, chosen: &[String]) {
        let mut all = self.transfer_tables(conn);
        for c in chosen {
            if !all.iter().any(|t| t.eq_ignore_ascii_case(c)) {
                all.push(c.clone());
            }
        }
        let whole = chosen.is_empty();
        let tables = all.into_iter().map(|t| {
            let on = whole || chosen.iter().any(|c| c.eq_ignore_ascii_case(&t));
            (t, on)
        }).collect();
        let dir = default_dir(self, conn).display().to_string();
        self.transfer.form = Some(Form::Export(ExportForm {
            conn: conn.into(),
            tables,
            // A whole schema: a SQL script (DDL + data) by default; one table: CSV.
            format: if whole { Format::SqlInsert } else { Format::Csv },
            dir,
            ddl: whole,
            data: true,
            one_file: whole,
            filter: String::new(),
            query: None,
            xsd: false,
            backup: false,
            file: String::new(),
            xslt: String::new(),
        }));
    }

    /// Export ▾ All Rows of the Query to a File…: the SELECT, every row.
    pub(super) fn transfer_query_form(&mut self, conn: &str, sql: &str, name: &str) {
        let dir = default_dir(self, conn).display().to_string();
        let name: String = name.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
        self.transfer.form = Some(Form::Export(ExportForm {
            conn: conn.into(),
            tables: vec![(name, true)],
            format: Format::Csv,
            dir,
            ddl: false,
            data: true,
            one_file: false,
            filter: String::new(),
            query: Some(sql.trim().trim_end_matches(';').to_string()),
            xsd: true,
            backup: false,
            file: String::new(),
            xslt: String::new(),
        }));
    }

    /// Backup…: the whole schema of the connection, one script.
    pub(super) fn transfer_backup_form(&mut self, conn: &str) {
        let dir = self.host.project_root().map(|p| p.join("backups")).unwrap_or_else(|| default_dir(self, conn).parent().map(Path::to_path_buf).unwrap_or_default());
        self.transfer.form = Some(Form::Backup(BackupForm { conn: conn.into(), dir: dir.display().to_string(), file: format!("{conn}-{}.kwbackup", chrono_stamp()), portable: false }));
    }

    pub(super) fn transfer_restore_form(&mut self, conn: &str) {
        self.transfer.form = Some(Form::Restore(RestoreForm { conn: conn.into(), path: String::new(), holds: None, native: true, mode: RestoreMode::Empty, confirmed: false }));
    }

    /// Start a backup on the connection's thread.
    pub(super) fn transfer_start_backup(&mut self, conn: &str, dir: PathBuf, portable: bool) -> Result<u64, String> {
        if self.db.rt.get(conn).is_some_and(|r| r.uncommitted > 0) {
            return Err(format!("{conn} has uncommitted changes: commit or roll back first (a backup holds committed data)"));
        }
        let id = self.db.take_id();
        let rt = self.db.rt.get(conn).ok_or_else(|| format!("{conn} is not connected"))?;
        rt.session.send(db::Req::Backup { id, dir: dir.clone(), portable });
        self.transfer.running.push(Running { id, path: Some(dir), conn: conn.into(), what: "Backing up".into(), table: String::new(), rows: 0 });
        self.host.set_status(&format!("Backing up {conn}…"));
        Ok(id)
    }

    /// Start a restore (a backup script) on the connection's thread.
    pub(super) fn transfer_start_restore(&mut self, conn: &str, path: &Path, mode: RestoreMode) -> Result<u64, String> {
        let id = self.db.take_id();
        let rt = self.db.rt.get(conn).ok_or_else(|| format!("{conn} is not connected"))?;
        rt.session.restore(id, path.to_path_buf(), mode)?;
        self.transfer.running.push(Running { id, path: None, conn: conn.into(), what: format!("Restoring {}", path.file_name().unwrap_or_default().to_string_lossy()), table: String::new(), rows: 0 });
        self.host.set_status(&format!("Restoring on {conn}…"));
        Ok(id)
    }

    pub(super) fn transfer_import_form(&mut self, conn: &str, table: &str) {
        self.db_want_columns(conn, table);
        self.transfer.form = Some(Form::Import(ImportForm { conn: conn.into(), table: table.into(), path: String::new(), format: None, preview: None, mapping: vec![], truncate: false, schema: None, xslt: String::new(), confirmed: false }));
    }

    /// Start an export on the connection's thread. Returns the job id.
    pub(super) fn transfer_start_export(&mut self, conn: &str, job: ExportJob) -> Result<u64, String> {
        let id = self.db.take_id();
        let rt = self.db.rt.get(conn).ok_or_else(|| format!("{conn} is not connected"))?;
        let what = format!("Exporting {} table(s)", job.tables.len());
        rt.session.send(db::Req::Export { id, job });
        self.transfer.running.push(Running { id, path: None, conn: conn.into(), what: what.clone(), table: String::new(), rows: 0 });
        self.host.set_status(&format!("{what}…"));
        Ok(id)
    }

    pub(super) fn transfer_start_import(&mut self, conn: &str, job: ImportJob) -> Result<u64, String> {
        let id = self.db.take_id();
        let rt = self.db.rt.get(conn).ok_or_else(|| format!("{conn} is not connected"))?;
        let what = format!("Importing into {}", job.table);
        let table = job.table.clone();
        rt.session.import(id, job)?;
        self.transfer.running.push(Running { id, path: None, conn: conn.into(), what: what.clone(), table, rows: 0 });
        self.host.set_status(&format!("{what}…"));
        Ok(id)
    }

    /// Everything may have changed: read the objects again.
    fn db_refresh_after_restore(&mut self, conn: &str) {
        let id = self.db.take_id();
        if let Some(rt) = self.db.rt.get_mut(conn) {
            rt.details.clear();
            rt.columns.clear();
            rt.session.send(db::Req::Objects { id });
        }
    }

    /// Progress / outcome replies (from db_reply).
    pub(super) fn transfer_reply(&mut self, conn: &str, r: Reply) {
        match r {
            Reply::Progress { id, table, rows } => {
                if let Some(j) = self.transfer.running.iter_mut().find(|j| j.id == id) {
                    j.rows = rows;
                    j.table = table;
                    self.host.set_status(&if rows == 0 { format!("{} ({}) — {}…", j.what, j.conn, j.table) } else { format!("{} ({}) — {}: {} rows…", j.what, j.conn, j.table, rows) });
                }
            }
            Reply::Exported { id, result } => {
                self.transfer.running.retain(|j| j.id != id);
                match &result {
                    Ok(e) => {
                        let rows: u64 = e.tables.iter().map(|t| t.1).sum();
                        let where_ = e.files.first().and_then(|f| f.parent()).map(|p| p.display().to_string()).unwrap_or_default();
                        let skipped = if e.skipped.is_empty() { String::new() } else { format!(" — skipped {}: {}", e.skipped.len(), e.skipped.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>().join(", ")) };
                        self.host.set_status(&format!("Exported {} table(s), {rows} rows, to {where_}{skipped}", e.tables.len()));
                        for (t, why) in &e.skipped {
                            self.host_log(format!("[db] {conn}: {t} not exported: {why}"));
                        }
                        self.host_log(format!("[db] {conn}: exported {} → {}", e.tables.iter().map(|(t, n)| format!("{t} ({n})")).collect::<Vec<_>>().join(", "), e.files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", ")));
                    }
                    Err(e) => self.host.set_status(&format!("Export failed: {e}")),
                }
                self.transfer.done.insert(
                    id,
                    result.map(|e| json!({ "files": e.files, "tables": e.tables.iter().map(|(t, n)| json!({ "table": t, "rows": n })).collect::<Vec<_>>(), "skipped": e.skipped.iter().map(|(t, w)| json!({ "table": t, "reason": w })).collect::<Vec<_>>() })),
                );
            }
            Reply::BackedUp { id, result } => {
                let folder = self.transfer.running.iter().find(|j| j.id == id).and_then(|j| j.path.clone());
                self.transfer.running.retain(|j| j.id != id);
                match &result {
                    Ok(m) => {
                        self.host.set_status(&format!("Backed up {conn}: {} — {}", crate::db::inventory::summary(&m.inventory), m.engine));
                        for n in &m.notes {
                            self.host_log(format!("[db] {conn} backup: {n}"));
                        }
                    }
                    Err(e) => {
                        self.host.set_status(&format!("Backup failed: {}", e.lines().next().unwrap_or("")));
                        self.host_log(format!("[db] {conn}: backup failed: {e}"));
                    }
                }
                self.transfer.done.insert(
                    id,
                    // `path`: the folder to give db_restore.
                    result.map(|m| json!({ "path": folder, "engine": m.engine, "files": m.files, "server_file": m.server_file, "summary": crate::db::inventory::summary(&m.inventory),
                                           "objects": m.inventory.objects.iter().map(|(k, v)| (k.clone(), v.len())).collect::<std::collections::BTreeMap<_, _>>(),
                                           "tables": m.inventory.tables.iter().map(|(t, s)| json!({ "table": t, "rows": s.rows })).collect::<Vec<_>>(), "notes": m.notes })),
                );
            }
            Reply::Restored { id, result } => {
                self.transfer.running.retain(|j| j.id != id);
                match &result {
                    Ok(r) if r.differences.is_empty() => {
                        let line = format!("Identical to the backup: {}", crate::db::inventory::summary(&r.inventory));
                        self.host.set_status(&format!("Restored on {conn} — {line}"));
                        self.transfer.report = Some((format!("Restored — {conn}"), std::iter::once(line).chain(r.notes.iter().cloned()).collect(), true));
                    }
                    Ok(r) => {
                        self.host.set_status(&format!("Restored on {conn}, with {} difference(s) from the backup", r.differences.len()));
                        self.transfer.report = Some((format!("Restored — {conn}"), r.differences.iter().cloned().chain(r.notes.iter().cloned()).collect(), false));
                    }
                    Err(e) => {
                        self.host.set_status(&format!("Restore failed: {}", e.lines().next().unwrap_or("")));
                        self.transfer.report = Some((format!("Restore failed — {conn}"), e.lines().map(str::to_string).collect(), false));
                    }
                }
                self.db_refresh_after_restore(conn);
                self.transfer.done.insert(id, result.map(|r| json!({ "identical": r.differences.is_empty(), "differences": r.differences, "summary": crate::db::inventory::summary(&r.inventory), "notes": r.notes })));
            }
            Reply::ScriptRestored { id, result } => {
                self.transfer.running.retain(|j| j.id != id);
                match &result {
                    Ok(r) => self.host.set_status(&format!("Ran the script on {conn}: {} statement(s)", r.statements)),
                    Err(e) => {
                        self.host.set_status(&format!("Restore failed: {}", e.lines().next().unwrap_or("")));
                        self.host_log(format!("[db] {conn}: restore failed: {e}"));
                    }
                }
                self.db_refresh_after_restore(conn);
                self.transfer.done.insert(id, result.map(|r| json!({ "statements": r.statements, "dropped": r.dropped, "objects": r.objects.iter().map(|(k, n)| json!({ "kind": k, "count": n })).collect::<Vec<_>>() })));
            }
            Reply::Imported { id, table, result } => {
                self.transfer.running.retain(|j| j.id != id);
                match &result {
                    Ok(i) if i.statements > 0 => self.host.set_status(&format!("Ran {} statement(s) of the script on {conn}", i.statements)),
                    Ok(i) => {
                        let skipped = if i.skipped_columns.is_empty() { String::new() } else { format!(" (file columns not imported: {})", i.skipped_columns.join(", ")) };
                        self.host.set_status(&format!("Imported {} rows into {table}{skipped}", i.rows));
                    }
                    Err(e) => self.host.set_status(&format!("Import into {table} failed, nothing was changed: {e}")),
                }
                // The table changed: its details / counts are stale.
                if let Some(rt) = self.db.rt.get_mut(conn) {
                    rt.details.remove(&table.to_ascii_uppercase());
                }
                self.transfer.done.insert(id, result.map(|i| json!({ "table": table, "rows": i.rows, "statements": i.statements, "skipped_columns": i.skipped_columns })));
            }
            _ => {}
        }
    }

    /// The open Export / Import dialog.
    pub(super) fn transfer_window(&mut self, ctx: &egui::Context) {
        let Some(form) = self.transfer.form.take() else { return };
        match form {
            Form::Export(f) => self.export_window(ctx, f),
            Form::Import(f) => self.import_window(ctx, f),
            Form::Backup(f) => self.backup_window(ctx, f),
            Form::Restore(f) => self.restore_window(ctx, f),
        }
    }

    fn export_window(&mut self, ctx: &egui::Context, mut f: ExportForm) {
        let pal = palette();
        let n = f.tables.iter().filter(|t| t.1).count();
        let sql = f.format == Format::SqlInsert;
        let ok = n > 0 && !f.dir.trim().is_empty() && (f.data || (sql && f.ddl)) && (!f.backup || !f.file.trim().is_empty());
        let title = if f.backup { format!("Backup — {}", f.conn) } else if f.query.is_some() { format!("Export Query Results — {}", f.conn) } else { format!("Export Data — {}", f.conn) };
        let button = if f.backup { "Back Up" } else { "Export" };
        let out = dialog::show(ctx, "db-export", &title, Size::Large, &[("Cancel", Role::Normal), (button, Role::Primary)], &[true, ok], |_| {}, |ui| {
            if let Some(q) = &f.query {
                ui.label(RichText::new("Query").strong());
                ui.add(egui::Label::new(RichText::new(q.lines().take(6).collect::<Vec<_>>().join("\n")).monospace().color(pal.muted)).wrap());
                ui.horizontal(|ui| {
                    let l = ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut f.tables[0].0).desired_width(220.0)).labelled_by(l.id).on_hover_text("The file's name, and the table name of SQL INSERTs");
                });
            }
            if f.backup {
                ui.label(RichText::new("Every table chosen: CREATE TABLE and its rows, in one SQL script, parents before children. Restore… runs it again.").color(pal.muted));
            }
            if f.query.is_none() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Tables ({n} of {})", f.tables.len())).strong());
                ui.add(egui::TextEdit::singleline(&mut f.filter).hint_text("filter").desired_width(160.0));
                if ui.small_button("All").clicked() {
                    f.tables.iter_mut().for_each(|t| t.1 = true);
                }
                if ui.small_button("None").clicked() {
                    f.tables.iter_mut().for_each(|t| t.1 = false);
                }
            });
            egui::ScrollArea::vertical().max_height(320.0).id_salt("export-tables").show(ui, |ui| {
                let q = f.filter.to_ascii_lowercase();
                for (t, on) in f.tables.iter_mut().filter(|(t, _)| q.is_empty() || t.to_ascii_lowercase().contains(&q)) {
                    ui.checkbox(on, t.as_str());
                }
            });
            }
            ui.add_space(6.0);
            egui::Grid::new("export-opts").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                if !f.backup {
                    ui.label("Format");
                    egui::ComboBox::from_id_salt("export-format").selected_text(f.format.label()).show_ui(ui, |ui| {
                        for x in Format::ALL {
                            ui.selectable_value(&mut f.format, x, x.label());
                        }
                    });
                    ui.end_row();
                }
                if f.format == Format::Xml {
                    ui.label("Schema");
                    ui.checkbox(&mut f.xsd, "Write an XSD beside each XML file (column types, NULLs allowed, lengths)");
                    ui.end_row();
                    let l = ui.label("XSLT");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut f.xslt).desired_width(380.0).hint_text("optional: also transform each XML (a report, another format)")).labelled_by(l.id);
                        if ui.button("Choose…").clicked()
                            && let Some(p) = rfd::FileDialog::new().add_filter("XSLT", &["xsl", "xslt"]).pick_file()
                        {
                            f.xslt = p.display().to_string();
                        }
                    });
                    ui.end_row();
                }
                if f.backup {
                    let l = ui.label("File");
                    ui.add(egui::TextEdit::singleline(&mut f.file).desired_width(380.0)).labelled_by(l.id);
                    ui.end_row();
                } else if f.format == Format::SqlInsert && f.query.is_none() {
                    ui.label("Content");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut f.ddl, "CREATE TABLE (DDL)");
                        ui.checkbox(&mut f.data, "Data (INSERT)");
                        ui.checkbox(&mut f.one_file, "One file for all tables");
                    });
                    ui.end_row();
                }
                let l = ui.label("Folder");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut f.dir).desired_width(380.0)).labelled_by(l.id);
                    if ui.button("Choose…").clicked()
                        && let Some(d) = rfd::FileDialog::new().pick_folder()
                    {
                        f.dir = d.display().to_string();
                    }
                });
                ui.end_row();
            });
            let files = if f.backup {
                f.file.clone()
            } else if f.format == Format::SqlInsert && f.one_file {
                format!("{}.sql", f.conn)
            } else if let Some(name) = f.query.as_ref().map(|_| f.tables[0].0.clone()) {
                format!("{name}.{}{}", f.format.extension(), if f.format == Format::Xml && f.xsd { format!(" and {name}.xsd") } else { String::new() })
            } else {
                format!("<table>.{}", f.format.extension())
            };
            ui.label(RichText::new(format!("Writes {files} — every row, read in batches (large tables are not held in memory).")).small().color(pal.muted));
        });
        match out {
            Outcome::Clicked(1) => {
                let tables: Vec<String> = f.tables.iter().filter(|t| t.1).map(|t| t.0.clone()).collect();
                let sql = f.format == Format::SqlInsert;
                let job = ExportJob {
                    tables,
                    format: f.format,
                    dir: PathBuf::from(f.dir.trim()),
                    one_file: if f.backup { Some(f.file.trim().to_string()) } else { (sql && f.one_file && f.query.is_none()).then(|| format!("{}.sql", f.conn)) },
                    ddl: sql && f.ddl && f.query.is_none(),
                    data: f.data || !sql,
                    query: f.query.clone(),
                    xsd: f.format == Format::Xml && f.xsd,
                    xslt: (f.format == Format::Xml && !f.xslt.trim().is_empty()).then(|| PathBuf::from(f.xslt.trim())),
                };
                if let Err(e) = self.transfer_start_export(&f.conn.clone(), job) {
                    self.host.set_status(&e);
                }
            }
            Outcome::None => self.transfer.form = Some(Form::Export(f)),
            _ => {}
        }
    }

    fn import_window(&mut self, ctx: &egui::Context, mut f: ImportForm) {
        let pal = palette();
        let key = f.table.to_ascii_uppercase();
        let target: Vec<ColumnInfo> = self.db.rt.get(&f.conn).and_then(|r| r.columns.get(&key)).cloned().unwrap_or_default();
        let conf = self.db.conns.iter().find(|c| c.name == f.conn).cloned();
        let prod = conf.as_ref().is_some_and(|c| db::is_prod(&c.env));
        let read_only = conf.as_ref().is_some_and(|c| c.read_only);
        let sql = f.format == Some(Format::SqlInsert);
        let mapped = f.mapping.iter().filter(|m| !m.1.is_empty()).count();
        let ok = !read_only && f.format.is_some() && (sql || (f.preview.as_ref().is_some_and(|p| p.is_ok()) && mapped > 0));
        let title = format!("Import Data — {}", f.table);
        let mut pick = false;
        let out = dialog::show(ctx, "db-import", &title, Size::Large, &[("Cancel", Role::Normal), ("Import", Role::Primary)], &[true, ok], |_| {}, |ui| {
            if read_only {
                ui.colored_label(pal.danger, format!("{} is read-only: importing is not allowed.", f.conn));
            }
            ui.horizontal(|ui| {
                ui.label("File");
                let r = ui.add(egui::TextEdit::singleline(&mut f.path).desired_width(380.0).hint_text("a .csv, .tsv, .json, .jsonl, .xml or .sql file"));
                if r.lost_focus() {
                    f.preview = None;
                }
                if ui.button("Choose…").clicked() {
                    pick = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Format");
                let label = f.format.map(|x| x.label()).unwrap_or("—");
                egui::ComboBox::from_id_salt("import-format").selected_text(label).show_ui(ui, |ui| {
                    for x in IMPORT_FORMATS {
                        if ui.selectable_label(f.format == Some(x), x.label()).clicked() {
                            f.format = Some(x);
                            f.preview = None;
                        }
                    }
                });
                ui.checkbox(&mut f.truncate, "Delete the table's rows first");
            });
            if f.format == Some(Format::Xml) {
                ui.horizontal(|ui| {
                    let l = ui.label("XSLT");
                    if ui.add(egui::TextEdit::singleline(&mut f.xslt).desired_width(380.0).hint_text("optional: turns XML of another shape into rows first")).labelled_by(l.id).lost_focus() {
                        f.preview = None;
                    }
                    if ui.button("Choose…").clicked()
                        && let Some(p) = rfd::FileDialog::new().add_filter("XSLT", &["xsl", "xslt"]).pick_file()
                    {
                        f.xslt = p.display().to_string();
                        f.preview = None;
                    }
                });
            }
            match (&f.preview, sql) {
                (_, true) => {
                    ui.label(RichText::new("The script's statements run in order, in one transaction (rolled back if one fails).").color(pal.muted));
                }
                (None, _) => {
                    ui.label(RichText::new("Choose a file to see its first rows.").color(pal.muted));
                }
                (Some(Err(e)), _) => {
                    ui.colored_label(pal.danger, e);
                }
                (Some(Ok((cols, rows))), _) => {
                    if let Some(x) = &f.schema {
                        crate::chrome::icon_label(ui, crate::chrome::Icon::Check, pal.ok, RichText::new(format!("Matches its schema {x}")).color(pal.ok));
                    }
                    ui.label(RichText::new(format!("Preview — first {} rows", rows.len())).strong());
                    egui::ScrollArea::horizontal().id_salt("import-preview").max_height(130.0).show(ui, |ui| {
                        egui::Grid::new("import-preview-grid").striped(true).show(ui, |ui| {
                            for c in cols {
                                ui.label(RichText::new(c).strong().monospace());
                            }
                            ui.end_row();
                            for r in rows {
                                for v in r {
                                    match v {
                                        Some(s) => ui.label(RichText::new(s.chars().take(40).collect::<String>()).monospace()),
                                        None => ui.label(RichText::new("NULL").monospace().italics().color(pal.muted)),
                                    };
                                }
                                ui.end_row();
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("Columns — {mapped} of {} go into {}", f.mapping.len(), f.table)).strong());
                    if target.is_empty() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Reading the table's columns…");
                        });
                    }
                    egui::ScrollArea::vertical().id_salt("import-map").max_height(170.0).show(ui, |ui| {
                        egui::Grid::new("import-map-grid").num_columns(3).spacing([10.0, 4.0]).show(ui, |ui| {
                            for (src, dst) in f.mapping.iter_mut() {
                                ui.label(RichText::new(src.as_str()).monospace());
                                crate::chrome::icon(ui, crate::chrome::Icon::ArrowRight, palette().muted, 12.0, "maps to");
                                let shown = if dst.is_empty() { "(skip)".to_string() } else { dst.clone() };
                                egui::ComboBox::from_id_salt(("map", src.as_str())).selected_text(shown).width(220.0).show_ui(ui, |ui| {
                                    ui.selectable_value(dst, String::new(), "(skip)");
                                    for t in &target {
                                        ui.selectable_value(dst, t.name.clone(), format!("{}  {}", t.name, t.type_name));
                                    }
                                });
                                ui.end_row();
                            }
                        });
                    });
                }
            }
            if prod {
                ui.add_space(4.0);
                ui.colored_label(pal.danger, format!("{} is a production connection.", f.conn));
                ui.checkbox(&mut f.confirmed, "I want to change data on production");
            }
        });
        if pick
            && let Some(p) = rfd::FileDialog::new().add_filter("Data", &["csv", "tsv", "json", "jsonl", "ndjson", "xml", "sql"]).pick_file()
        {
            f.path = p.display().to_string();
            f.format = transfer::format_of(&p);
            f.preview = None;
        }
        // Read the preview when a file is set, and map columns by name.
        if f.preview.is_none() && !f.path.trim().is_empty() {
            let p = PathBuf::from(f.path.trim());
            if f.format.is_none() {
                f.format = transfer::format_of(&p);
            }
            if let Some(fmt) = f.format.filter(|x| *x != Format::SqlInsert) {
                // Through the stylesheet first, when there is one.
                let p = match (fmt, f.xslt.trim()) {
                    (Format::Xml, x) if !x.is_empty() => transfer::through_xslt(&p, Path::new(x)).unwrap_or(p),
                    _ => p,
                };
                let pv = transfer::preview(&p, fmt, 5);
                // The preview read the whole XML and checked it against its schema, if any.
                f.schema = (fmt == Format::Xml && pv.is_ok())
                    .then(|| std::fs::read_to_string(&p).ok().and_then(|t| transfer::xml_rows(&t).ok()).and_then(|x| transfer::schema_for(&p, x.schema.as_deref())))
                    .flatten()
                    .map(|x| x.file_name().unwrap_or_default().to_string_lossy().into_owned());
                if let Ok((cols, _)) = &pv {
                    f.mapping = cols.iter().map(|c| (c.clone(), String::new())).collect();
                }
                f.preview = Some(pv);
            }
        }
        // Columns arrived (or were there): fill the unset mappings by name.
        if !target.is_empty() {
            for (src, dst) in f.mapping.iter_mut() {
                if dst.is_empty()
                    && let Some(t) = target.iter().find(|t| t.name.eq_ignore_ascii_case(src))
                {
                    *dst = t.name.clone();
                }
            }
        }
        match out {
            Outcome::Clicked(1) if prod && !f.confirmed => {
                self.host.set_status("Tick \"I want to change data on production\" first");
                self.transfer.form = Some(Form::Import(f));
            }
            Outcome::Clicked(1) => {
                let auto_commit = conf.as_ref().is_none_or(|c| c.auto_commit);
                let job = ImportJob {
                    table: f.table.clone(),
                    path: PathBuf::from(f.path.trim()),
                    format: f.format.unwrap_or(Format::Csv),
                    mapping: f.mapping.iter().filter(|m| !m.1.is_empty()).cloned().collect(),
                    truncate: f.truncate,
                    auto_commit,
                    drop_tables: vec![],
                    xslt: (f.format == Some(Format::Xml) && !f.xslt.trim().is_empty()).then(|| PathBuf::from(f.xslt.trim())),
                };
                if let Err(e) = self.transfer_start_import(&f.conn.clone(), job) {
                    self.host.set_status(&e);
                }
            }
            Outcome::None => self.transfer.form = Some(Form::Import(f)),
            _ => {}
        }
    }

    fn backup_window(&mut self, ctx: &egui::Context, mut f: BackupForm) {
        let pal = palette();
        let kind = self.db.conns.iter().find(|c| c.name == f.conn).map(|c| c.kind).unwrap_or_default();
        let ok = !f.dir.trim().is_empty() && !f.file.trim().is_empty();
        let (engine, needs) = backup_engine(kind);
        let out = dialog::show(ctx, "db-backup", &format!("Backup — {}", f.conn), Size::Medium, &[("Cancel", Role::Normal), ("Back Up", Role::Primary)], &[true, ok], |_| {}, |ui| {
            ui.label(RichText::new(engine).strong());
            ui.label(RichText::new("Everything the database holds, not only its tables. An inventory is taken too — every object, and each table's rows and content checksum — and a restore is checked against it.").color(pal.muted));
            if !needs.is_empty() {
                // A condition the person may have to meet: readable, not fine print.
                ui.add_space(4.0);
                crate::chrome::icon_label(ui, crate::chrome::Icon::Warning, pal.attention, RichText::new(needs).color(pal.attention));
            }
            ui.add_space(10.0);
            dialog::form(ui, "backup", |form| {
                form.path("Folder", &mut f.dir, "where the backup folder goes", crate::dialog::Picker::folder());
                form.text("Name", &mut f.file, "shop-2026-12-01.kwbackup", None);
                form.check(&mut f.portable, "Also a portable SQL script (to move the schema to another server version)");
            });
        });
        match out {
            Outcome::Clicked(1) => {
                let mut name = f.file.trim().to_string();
                if !name.ends_with(".kwbackup") {
                    name.push_str(".kwbackup");
                }
                if let Err(e) = self.transfer_start_backup(&f.conn.clone(), PathBuf::from(f.dir.trim()).join(name), f.portable) {
                    self.host.set_status(&e);
                }
            }
            Outcome::None => self.transfer.form = Some(Form::Backup(f)),
            _ => {}
        }
    }

    /// After a restore: identical to the backup, or what differs.
    pub(super) fn transfer_report_window(&mut self, ctx: &egui::Context) {
        let Some((title, lines, ok)) = self.transfer.report.clone() else { return };
        let pal = palette();
        let out = dialog::show(ctx, "db-restore-report", &title, Size::Large, &[("OK", Role::Primary)], &[true], |_| {}, |ui| {
            if !ok {
                ui.colored_label(pal.danger, "The restored database is not identical to the backup:");
            }
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                for (i, l) in lines.iter().enumerate() {
                    if ok && i == 0 {
                        // The verdict, with a drawn tick.
                        crate::chrome::icon_label(ui, crate::chrome::Icon::Check, pal.ok, RichText::new(l).monospace().color(pal.ok));
                        continue;
                    }
                    let c = if ok { pal.muted } else { ui.visuals().text_color() };
                    ui.label(RichText::new(l).monospace().color(c));
                }
            });
        });
        if !matches!(out, Outcome::None) {
            self.transfer.report = None;
        }
    }

    fn restore_window(&mut self, ctx: &egui::Context, mut f: RestoreForm) {
        let pal = palette();
        let conf = self.db.conns.iter().find(|c| c.name == f.conn).cloned();
        let prod = conf.as_ref().is_some_and(|c| db::is_prod(&c.env));
        let read_only = conf.as_ref().is_some_and(|c| c.read_only);
        let kind = conf.as_ref().map(|c| c.kind).unwrap_or_default();
        let mut pick = 0u8;
        let ready = !read_only && matches!(&f.holds, Some(Ok(_))) && (!prod || f.confirmed);
        let out = dialog::show(ctx, "db-restore", &format!("Restore — {}", f.conn), Size::Large, &[("Cancel", Role::Normal), ("Restore", Role::Primary)], &[true, ready], |_| {}, |ui| {
            if read_only {
                ui.colored_label(pal.danger, format!("{} is read-only: restoring is not allowed.", f.conn));
            }
            ui.horizontal(|ui| {
                let l = ui.label("Backup");
                if ui.add(egui::TextEdit::singleline(&mut f.path).desired_width(400.0).hint_text("a .kwbackup folder (or a portable .sql script)")).labelled_by(l.id).changed() {
                    f.holds = None;
                }
                if ui.button("Folder…").clicked() {
                    pick = 1;
                }
                if ui.button(".sql…").clicked() {
                    pick = 2;
                }
            });
            match &f.holds {
                None => {
                    ui.label(RichText::new("Choose the backup.").color(pal.muted));
                }
                Some(Err(e)) => {
                    ui.colored_label(pal.danger, e);
                }
                Some(Ok(h)) => {
                    for (i, l) in h.iter().enumerate() {
                        ui.label(if i == 0 { RichText::new(l).strong() } else { RichText::new(l).color(pal.muted) });
                    }
                    ui.add_space(4.0);
                    let exact = matches!(kind, db::Kind::SqlServer | db::Kind::Sqlite) && f.native;
                    if exact {
                        ui.label("The database is replaced by the backup, whole.");
                    } else {
                        ui.radio_value(&mut f.mode, RestoreMode::Empty, "Empty the database first — it ends up exactly as backed up");
                        ui.radio_value(&mut f.mode, RestoreMode::Replace, "Replace the objects of the backup (other objects stay)");
                        ui.radio_value(&mut f.mode, RestoreMode::Keep, "Drop nothing (into an empty database)");
                    }
                    if f.native {
                        ui.label(RichText::new("Afterwards the restored database is compared with the backup's inventory.").small().color(pal.muted));
                    }
                }
            }
            if prod {
                ui.add_space(4.0);
                ui.colored_label(pal.danger, format!("{} is a production connection.", f.conn));
                ui.checkbox(&mut f.confirmed, "I want to replace this database on production");
            }
        });
        let picked = match pick {
            1 => rfd::FileDialog::new().pick_folder(),
            2 => rfd::FileDialog::new().add_filter("SQL", &["sql"]).pick_file(),
            _ => None,
        };
        if let Some(p) = picked {
            f.path = p.display().to_string();
            f.holds = None;
        }
        if f.holds.is_none() && !f.path.trim().is_empty() {
            let p = PathBuf::from(f.path.trim());
            f.native = p.extension().is_none_or(|e| e != "sql");
            f.holds = Some(if f.native {
                crate::db::native::read_manifest(&p).and_then(|m| {
                    if m.database_type != kind.id() {
                        return Err(format!("this backup is of a {} database; {} is {}", m.database_type, f.conn, kind.label()));
                    }
                    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(m.taken_at);
                    let age = std::time::SystemTime::now().duration_since(when).map(|d| d.as_secs() / 3600).unwrap_or(0);
                    let mut v = vec![format!("{} of {} — {}", m.engine, m.database, crate::db::inventory::summary(&m.inventory)), format!("taken {age} hour(s) ago, server {}", m.server_version)];
                    v.extend(m.inventory.objects.iter().map(|(k, n)| format!("{k}: {}", n.len())));
                    Ok(v)
                })
            } else {
                std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| {
                    let (objs, _) = crate::db::backup::manifest(&t);
                    if objs.is_empty() {
                        return Err("not a kernway backup script (no object list at its top): run it with Import… or in a console".to_string());
                    }
                    Ok(vec![format!("Portable script: {} object(s) — not verified afterwards", objs.len())])
                })
            });
        }
        match out {
            Outcome::Clicked(1) => {
                if let Err(e) = self.transfer_start_restore(&f.conn.clone(), Path::new(f.path.trim()), f.mode) {
                    self.host.set_status(&e);
                }
            }
            Outcome::None => self.transfer.form = Some(Form::Restore(f)),
            _ => {}
        }
    }

    /// MCP: export tables. Returns the job id.
    pub(super) fn transfer_tool_export(&mut self, conn: &str, a: &J) -> Result<u64, String> {
        let query = a["query"].as_str().map(|q| q.trim().trim_end_matches(';').to_string());
        let tables: Vec<String> = match (a["tables"].as_array(), &query) {
            (_, Some(_)) => vec![a["name"].as_str().unwrap_or("query").to_string()],
            (Some(t), None) => t.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            (None, None) => self.transfer_tables(conn),
        };
        if tables.is_empty() {
            return Err("no tables (give `tables`, or open the connection in the navigator first)".into());
        }
        let format = a["format"].as_str().and_then(Format::parse).unwrap_or(Format::Csv);
        let dir = match a["dir"].as_str() {
            Some(d) => self.host.project_root().map(|p| p.join(d)).unwrap_or_else(|| PathBuf::from(d)),
            None => default_dir(self, conn),
        };
        let sql = format == Format::SqlInsert;
        let job = ExportJob {
            tables,
            format,
            dir,
            one_file: (sql && a["one_file"].as_bool().unwrap_or(false) && query.is_none()).then(|| a["file"].as_str().map(str::to_string).unwrap_or_else(|| format!("{conn}.sql"))),
            ddl: sql && a["ddl"].as_bool().unwrap_or(false) && query.is_none(),
            data: a["data"].as_bool().unwrap_or(true) || !sql,
            xsd: format == Format::Xml && a["xsd"].as_bool().unwrap_or(false),
            xslt: a["xslt"].as_str().map(|x| self.abs(x)),
            query,
        };
        self.transfer_start_export(conn, job)
    }

    /// MCP: import a file. Returns the job id.
    pub(super) fn transfer_tool_import(&mut self, conn: &str, a: &J, path: &Path) -> Result<u64, String> {
        let table = a["table"].as_str().ok_or("missing `table`")?.to_string();
        let format = match a["format"].as_str() {
            Some(f) => Format::parse(f).ok_or_else(|| format!("unknown format {f}"))?,
            None => transfer::format_of(path).ok_or("unknown file type: give `format`")?,
        };
        let conf = self.db.conns.iter().find(|c| c.name == conn).cloned();
        if conf.as_ref().is_some_and(|c| db::is_prod(&c.env)) && a["confirm_production"].as_bool() != Some(true) {
            return Err(format!("{conn} is a production connection: pass confirm_production=true after the user agreed"));
        }
        let mapping = a["mapping"].as_object().map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
        let job = ImportJob { table, path: path.to_path_buf(), format, mapping, truncate: a["truncate"].as_bool().unwrap_or(false), auto_commit: conf.is_none_or(|c| c.auto_commit), drop_tables: vec![], xslt: a["xslt"].as_str().map(|x| self.abs(x)) };
        self.transfer_start_import(conn, job)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stamp_looks_like_a_date() {
        let s = super::chrono_stamp();
        assert_eq!(s.len(), 13, "{s}");
        assert!(s.starts_with("20") && s.as_bytes()[8] == b'-');
    }
}
