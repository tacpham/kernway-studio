//! The database module's MCP tools: what an agent can do with connections,
//! queries, the catalog, transfers, diagrams and SQL files — and the same
//! actions behind the module's menus (`db_sql_action`).
//!
//! Answers that arrive later (a query's rows, a backup) are parked in
//! [`Wait`] under a token and checked every frame (`Module::mcp_wait`).

use super::{Cx, TabId};
use crate::automation::Risk;
use crate::module::McpTool;
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// An answer that arrives later.
pub(super) enum Wait {
    /// A database reply with this request id (0 = a connection failure).
    Db { id: u64 },
    /// Entity code once these tables' details are loaded.
    Entities { conn: String, tables: Vec<String>, lang: crate::db::codegen::Lang, package: String, dir: Option<PathBuf> },
    /// An export / import job finished.
    Transfer { id: u64 },
    /// A query whose full result is exported when it arrives.
    DbExport { id: u64, format: crate::db::export::Format, path: Option<String>, table: String },
    /// A diagram tab, once every table in it is loaded — then written to
    /// `path` when given.
    Diagram { tab: TabId, path: Option<PathBuf> },
}

enum Outcome {
    Done(J),
    Later(Wait, Duration),
}

/// How long a call waits for its answer: `timeout_ms`, else `default`.
fn timeout(a: &J, default: u64) -> Duration {
    Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(default))
}

fn arg_str<'a>(a: &'a J, k: &str) -> Result<&'a str, String> {
    a[k].as_str().ok_or_else(|| format!("missing string argument `{k}`"))
}

fn obj(props: J, required: &[&str]) -> J {
    json!({ "type": "object", "properties": props, "required": required })
}

/// Tools that read the connections (the encrypted settings must be open).
const NEEDS_SECRETS: &[&str] = &["db_simulate", "db_connections", "db_connection_form", "db_export", "db_export_data", "db_import_data", "db_backup", "db_restore", "db_diagram", "db_generate_entities", "db_query", "db_tables", "db_columns", "db_objects", "db_explain", "db_measure", "db_commit", "db_rollback", "db_compile", "db_table_details", "db_dependencies", "db_find_in_source", "db_routines", "db_routine_source"];

/// The actions of a SQL file's right-click menu and toolbar (`db_sql_action`).
pub(super) const SQL_ACTIONS: &[&str] = &["run", "script", "explain", "measure", "compile", "simulate", "spec", "body", "declaration", "usages", "hierarchy", "diagram"];

/// The tools, as agents see them.
pub(super) fn descriptions() -> Vec<McpTool> {
    let t = |name, group, risk, description, params| McpTool { screen: false, name, group, description, params, risk };
    use Risk::*;
    vec![
        t("db_state", "db", Read,
          "The Database module's state: connections (connected, selected, uncommitted changes), the active SQL file and its connection, the console's last result, running transfers.",
          obj(json!({}), &[])),
        t("db_file_usages", "db", Read,
          "Find Usages of the PL/SQL unit a file holds (.pks .pkb .pck .prc .fnc .trg; the unit is the file's name), on the file's connection: shown in the Usages window.",
          obj(json!({ "path": { "type": "string" } }), &["path"])),
        t("db_sql_action", "db", Run,
          "Do what a SQL file's menu does, in the active SQL tab at the caret: run (the statement), script (every statement), explain, measure, compile, simulate (opens the dialog), spec / body (the other part of a package), declaration, usages, hierarchy, diagram (relations of the table at the caret).",
          obj(json!({ "action": { "type": "string", "enum": SQL_ACTIONS } }), &["action"])).on_screen(),
        t("db_connections", "db", Read,
          "Database connections of the project (.kernway/connections.json): name, type (mysql, postgres, oracle, sqlserver), host, port, database / service name, user, readOnly, connected — plus which types are available.",
          obj(json!({}), &[])),
        t("db_connection_set", "db", Edit,
          "Create or update a database connection, saved in the project's encrypted settings (.kernway/secrets.json; needs them unlocked). password may be ${env:NAME}. With no project open, a quick session is created first.",
          obj(json!({ "name": { "type": "string" }, "type": { "type": "string", "description": "mysql | postgres | oracle | sqlserver" },
                      "host": { "type": "string" }, "port": { "type": "integer" }, "database": { "type": "string", "description": "database, or the service name for Oracle" },
                      "user": { "type": "string" }, "password": { "type": "string" }, "readOnly": { "type": "boolean" },
                      "folder": { "type": "string", "description": "navigator folder, e.g. a customer (ABC); empty = top level" },
                      "ssh": { "type": "string", "description": "connect through this Remote Host (SSH): host and port are then the database as that server sees it; empty = directly" },
                      "env": { "type": "string", "description": "dev | test | staging | prod (prod is shown in red and changes are confirmed)" } }), &["name", "type"])),
        t("db_connection_form", "db", Read,
          "Open the connection form in the editor for the user (empty, or an existing connection by name, or prefilled with the given fields) — e.g. to let them type the password.",
          obj(json!({ "name": { "type": "string" }, "type": { "type": "string" }, "host": { "type": "string" }, "port": { "type": "integer" },
                      "database": { "type": "string" }, "user": { "type": "string" } }), &[])).on_screen(),
        t("db_query", "db", Run,
          "Run one SQL statement on a connection and return columns + rows (text, null = SQL NULL), or rows affected. Read-only connections refuse writes.",
          obj(json!({ "connection": { "type": "string", "description": "default: the selected one" }, "sql": { "type": "string" },
                      "max_rows": { "type": "integer", "description": "default 200" }, "timeout_ms": { "type": "integer" } }), &["sql"])),
        t("db_export", "db", Run,
          "Export query results typed (numbers stay numbers, NULL → null) as csv, tsv, json, jsonl, xml, markdown or sql (INSERT statements). Exports the result shown in the console, or runs `sql` first. Writes `path` (relative to the project) or returns the text.",
          obj(json!({ "format": { "type": "string" }, "sql": { "type": "string" }, "connection": { "type": "string" }, "path": { "type": "string" },
                      "table": { "type": "string", "description": "table name for sql INSERTs (default: from the query)" },
                      "max_rows": { "type": "integer", "description": "default 100000 when sql is given" } }), &["format"])),
        t("db_show_value", "db", Read,
          "Open the value viewer on a cell of the console's result (row 0-based, column name or index) — full text, pretty JSON/XML, hex for binary — and return it.",
          obj(json!({ "row": { "type": "integer" }, "column": {} }), &["row", "column"])).on_screen(),
        t("db_tables", "db", Read, "Tables and views of a connection's database/schema.",
          obj(json!({ "connection": { "type": "string" } }), &[])),
        t("db_columns", "db", Read, "Columns of a table: name, type, nullable.",
          obj(json!({ "connection": { "type": "string" }, "table": { "type": "string" } }), &["table"])),
        t("db_objects", "db", Read, "Every object of a connection's schema (tables, views, packages, procedures, functions, triggers, sequences…) with valid = compiled without errors. Cached; refreshed in the background.",
          obj(json!({ "connection": { "type": "string" } }), &[])),
        t("db_explain", "db", Read, "The execution plan of a statement (not run): the database's plan text, its steps, and hints (full scans, missing statistics, filesort…).",
          obj(json!({ "connection": { "type": "string" }, "sql": { "type": "string" } }), &["sql"])),
        t("db_measure", "db", Run, "Run a statement and measure it: elapsed time, rows, and server counters (Oracle: logical/physical reads, sorts, redo — if V$MYSTAT is readable; MySQL: handler reads, temporary tables, sorts).",
          obj(json!({ "connection": { "type": "string" }, "sql": { "type": "string" }, "max_rows": { "type": "integer" } }), &["sql"])),
        t("db_commit", "db", Run, "Commit the open transaction of a manual-commit connection (see uncommitted in db_connections).",
          obj(json!({ "connection": { "type": "string" } }), &[])),
        t("db_rollback", "db", Edit, "Roll back the open transaction of a manual-commit connection.",
          obj(json!({ "connection": { "type": "string" } }), &[])),
        t("db_compile", "db", Run, "Recompile a stored unit (Oracle: package — spec and body —, procedure, function, trigger, view) and return its compile errors with lines.",
          obj(json!({ "connection": { "type": "string" }, "name": { "type": "string" }, "kind": { "type": "string" } }), &["name", "kind"])),
        t("db_export_data", "db", Edit,
          "Export whole tables — or every row of a SELECT (`query`, saved as `name`) — to files, streamed (no row limit): format csv | tsv | json | jsonl | xml | sql | markdown, one file per table in `dir` (project-relative; default exports/<connection>-<time>). xml with xsd=true also writes <name>.xsd (column types, NULLs allowed, lengths) and points the XML at it. For sql: ddl=true adds CREATE TABLE, data=false writes only the DDL, one_file=true puts every table in one script. No tables = every table of the connection. Waits and returns the files and row counts.",
          obj(json!({ "connection": { "type": "string" }, "tables": { "type": "array", "items": { "type": "string" } }, "format": { "type": "string" },
                      "query": { "type": "string", "description": "a SELECT to export instead of tables" }, "name": { "type": "string", "description": "file name for `query` (default query)" },
                      "xsd": { "type": "boolean" }, "xslt": { "type": "string", "description": "xml: also transform each file with this stylesheet" },
                      "dir": { "type": "string" }, "ddl": { "type": "boolean" }, "data": { "type": "boolean" }, "one_file": { "type": "boolean" },
                      "timeout_ms": { "type": "integer", "description": "default 600000" } }), &[])),
        t("db_import_data", "db", Run,
          "Import a file (csv, tsv, json, jsonl, xml — or a .sql script, run statement by statement) into a table, in one transaction: an error rolls everything back. Columns by name, or `mapping` {file column: table column}. truncate=true deletes the table's rows first. A production connection needs confirm_production=true (ask the user first); read-only connections refuse.",
          obj(json!({ "connection": { "type": "string" }, "table": { "type": "string" }, "path": { "type": "string" }, "format": { "type": "string" },
                      "mapping": { "type": "object" }, "truncate": { "type": "boolean" }, "confirm_production": { "type": "boolean" },
                      "xslt": { "type": "string", "description": "xml of another shape: a stylesheet that turns it into <rows><row><COL>…" },
                      "timeout_ms": { "type": "integer", "description": "default 600000" } }), &["table", "path"])),
        t("db_backup", "db", Edit,
          "Back up a connection's whole database with the database's own engine, so nothing is lost: SQL Server BACKUP DATABASE (.bak, verified), Oracle Data Pump (schema), pg_dump (whole PostgreSQL database), MySQL dump like mysqldump (with events, binary in hex), SQLite file copy. Written as a `<name>.kwbackup` folder in `dir` (project-relative; default backups/) with manifest.json holding an inventory: every object of the catalog, each table's rows and content checksum. portable=true adds kernway's portable SQL script. Refused while the session has uncommitted changes. Waits; returns the engine, files and inventory summary.",
          obj(json!({ "connection": { "type": "string" }, "dir": { "type": "string" }, "name": { "type": "string" }, "portable": { "type": "boolean" },
                      "timeout_ms": { "type": "integer", "description": "default 600000" } }), &[])),
        t("db_restore", "db", Run,
          "Restore a `.kwbackup` folder (from db_backup / Backup…) on a connection of the same database type, then compare the restored database with the backup's inventory: returns identical=true, or every difference (missing / extra objects, tables whose rows differ). mode: empty (default: the database is emptied first and ends up exactly as backed up), replace, keep. A portable .sql script is run instead (mode default replace; not verified). Replaces data: a production connection needs confirm_production=true (ask the user first); read-only connections refuse.",
          obj(json!({ "connection": { "type": "string" }, "path": { "type": "string", "description": "the .kwbackup folder, its manifest.json, or a .sql script" }, "mode": { "type": "string" }, "confirm_production": { "type": "boolean" },
                      "timeout_ms": { "type": "integer", "description": "default 1800000" } }), &["path"])),
        t("db_table_details", "db", Read, "A table's columns, primary key, foreign keys (to other tables), the foreign keys of other tables pointing at it, and its indexes.",
          obj(json!({ "connection": { "type": "string" }, "table": { "type": "string" } }), &["table"])),
        t("db_dependencies", "db", Read, "What a database object uses and what uses it (Oracle: the dependency catalog; MySQL: read from the stored code).",
          obj(json!({ "connection": { "type": "string" }, "name": { "type": "string" } }), &["name"])),
        t("db_find_in_source", "db", Read, "Every line of stored code (packages, procedures, functions, views, triggers) that mentions a name, with its line.",
          obj(json!({ "connection": { "type": "string" }, "word": { "type": "string" } }), &["word"])),
        t("db_diagram", "db", Read, "Open an ER diagram in the editor: one table and its related tables, or the whole schema (no table). Returns the diagram's Mermaid text once loaded is not needed — use db_table_details for data.",
          obj(json!({ "connection": { "type": "string" }, "table": { "type": "string" } }), &[])).on_screen(),
        t("db_diagram_export", "db", Edit,
          "Save the active ER diagram tab (open one with db_diagram, or open a .kwdiagram file) as png, svg, kwdiagram (kernway's diagram file: tables, columns, positions, relations — opens in any kernway studio without a database) or mmd (Mermaid), by the extension of `path` (project-relative).",
          obj(json!({ "path": { "type": "string" } }), &["path"])).on_screen(),
        t("db_generate_entities", "db", Edit,
          "Entity classes for tables: language java (JPA) | csharp (EF Core) | python (SQLAlchemy 2.0) | go (db/gorm tags) | rust (sqlx). Keys, nullability, decimals and dates mapped per database; foreign keys between the given tables become relations. Returns the files; `dir` (project-relative) also writes them. No tables = every table.",
          obj(json!({ "connection": { "type": "string" }, "tables": { "type": "array", "items": { "type": "string" } }, "language": { "type": "string" },
                      "package": { "type": "string" }, "dir": { "type": "string" } }), &["language"])),
        t("db_routines", "db", Read, "Packages, procedures, functions and triggers of a connection's schema (Oracle, MySQL), with valid = compiled without errors.",
          obj(json!({ "connection": { "type": "string" } }), &[])),
        t("db_routine_source", "db", Read,
          "The source of a package / procedure / function / trigger as a runnable script (CREATE OR REPLACE …). open=true also shows it in the editor (kept under .kernway/db/<connection>/), where it can be simulated.",
          obj(json!({ "connection": { "type": "string" }, "name": { "type": "string" }, "kind": { "type": "string", "description": "package | procedure | function | trigger" },
                      "open": { "type": "boolean" } }), &["name", "kind"])),
        t("db_sql_tables", "db", Read,
          "Static analysis of SQL / PL/SQL / MySQL routine source (a project file or text): which tables each line reads and writes, a per-table summary, and the procedures / functions it defines (with parameters). No database needed.",
          obj(json!({ "path": { "type": "string" }, "sql": { "type": "string" }, "dialect": { "type": "string", "description": "oracle (default) | mysql" } }), &[])),
        t("db_simulate", "db", Run,
          "Step through an Oracle PL/SQL or MySQL procedure / function WITHOUT the database's debug mode: queries run (read-only), INSERT / UPDATE / DELETE / MERGE are previewed and never executed, COMMIT is reported only. Starts a debug session (use debug_* tools to step, inspect, evaluate; events kind db-read / db-write list each table access with its rows). args: values as SQL expressions, by parameter name.",
          obj(json!({ "connection": { "type": "string" }, "program": { "type": "string", "description": "PKG.PROC, PROC or FUNC" },
                      "args": { "type": "object" }, "source": { "type": "string", "description": "file to step in (optional; else the source is read from the database)" },
                      "stopOnEntry": { "type": "boolean", "description": "default true" } }), &["connection", "program"])),
    ]
}

impl Cx<'_> {
    /// No project open: a quick session.
    fn quick_session(&mut self) {
        if self.host.project_root().is_none() {
            self.host.start_quick_session();
        }
    }

    /// [`Cx::abs`] for a file that must exist.
    fn existing(&self, p: &str) -> Result<PathBuf, String> {
        let abs = self.abs(p);
        let abs = abs.canonicalize().unwrap_or(abs);
        if abs.exists() { Ok(abs) } else { Err(format!("{p}: no such file. Use list_files with a filter to find the right path.")) }
    }

    /// A tool call: `None` = not one of this module's tools.
    pub(super) fn mcp_call(&mut self, tool: &str, a: &J) -> Option<crate::module::McpReply> {
        use crate::module::McpReply;
        if !descriptions().iter().any(|t| t.name == tool) {
            return None;
        }
        Some(match self.exec(tool, a) {
            Ok(Outcome::Done(v)) => McpReply::Done(Ok(v)),
            Ok(Outcome::Later(w, timeout)) => {
                let token = self.token();
                self.waits.insert(token, w);
                McpReply::Later { token, timeout }
            }
            Err(e) => McpReply::Done(Err(e)),
        })
    }

    /// A diagram whose tables are all loaded: its summary (and the file
    /// written, when asked); `None` while it is loading.
    fn diagram_ready(&self, tab: TabId, path: Option<&Path>) -> Option<Result<J, String>> {
        let Some(g) = self.diagrams.get(&tab) else { return Some(Err("the diagram tab was closed".into())) };
        if !g.pending.is_empty() || g.tables.is_empty() || g.tables.iter().any(|t| !t.loaded) {
            return None;
        }
        let tables: Vec<&str> = g.tables.iter().map(|t| t.name.as_str()).collect();
        let Some(full) = path else { return Some(Ok(json!({ "opened": "diagram", "tables": tables, "relations": g.edges.len() }))) };
        if let Some(d) = full.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        Some(g.export_to(full).map(|_| json!({ "written": full, "tables": tables, "relations": g.edges.len() })))
    }

    /// A call answered later: its answer once there (`None` = still waiting).
    pub(super) fn mcp_wait(&mut self, token: u64) -> Option<Result<J, String>> {
        let w = self.waits.remove(&token)?;
        let done = match &w {
            Wait::Db { id } => match self.db.replies.remove(id) {
                Some(j) if j.get("error").is_some() && j.as_object().is_some_and(|o| o.len() == 1) => Some(Err(j["error"].as_str().unwrap_or("").to_string())),
                Some(j) => Some(Ok(j)),
                None => self.db.replies.remove(&0).map(|j| Err(format!("connection failed: {}", j["error"].as_str().unwrap_or("")))),
            },
            Wait::Transfer { id } => self.transfer.done.remove(id),
            Wait::Entities { conn, tables, lang, package, dir } => self.entities_result(conn, tables, *lang, package, dir.as_deref()),
            Wait::Diagram { tab, path } => self.diagram_ready(*tab, path.as_deref()),
            Wait::DbExport { id, format, path, table } => match self.db.full.remove(id) {
                Some(rs) => Some(self.db_export_result(&rs, *format, path.as_deref(), table)),
                None => match self.db.replies.get(id) {
                    Some(j) if j.get("error").is_some() => Some(Err(j["error"].as_str().unwrap_or("query failed").to_string())),
                    _ => None,
                },
            },
        };
        if done.is_none() {
            self.waits.insert(token, w);
        }
        done
    }

    fn exec(&mut self, tool: &str, a: &J) -> Result<Outcome, String> {
        // Everything that reads the connections answers why not while the
        // encrypted settings are locked (db_connection_set first starts a
        // quick session, so it checks itself).
        if NEEDS_SECRETS.contains(&tool)
            && let Some(why) = self.vault_blocked()
        {
            return Err(why.into());
        }
        match tool {
            "db_state" | "db_file_usages" | "db_sql_action" | "db_sql_tables" | "db_simulate" => self.exec_sql(tool, a),
            "db_connections" | "db_connection_set" | "db_connection_form" => self.exec_connections(tool, a),
            "db_show_value" | "db_export" | "db_export_data" | "db_import_data" | "db_backup" | "db_restore" => self.exec_data(tool, a),
            "db_diagram" | "db_diagram_export" | "db_generate_entities" => self.exec_model(tool, a),
            "db_query" | "db_tables" | "db_columns" | "db_objects" | "db_explain" | "db_measure" | "db_commit" | "db_rollback" | "db_compile" | "db_table_details" | "db_dependencies" | "db_find_in_source" | "db_routines" | "db_routine_source" => self.exec_catalog(tool, a),
            other => Err(format!("tool `{other}` is registered but not implemented")),
        }
    }

    /// The connection named in `a["connection"]` (default: the selected one),
    /// open and ready: its name.
    fn on_connection(&mut self, a: &J) -> Result<String, String> {
        self.db_ensure(a["connection"].as_str())?;
        Ok(self.db.active().unwrap_or("").to_string())
    }

    /// SQL files and the static analysis: no session needed (Simulate starts its own).
    fn exec_sql(&mut self, tool: &str, a: &J) -> Result<Outcome, String> {
        use Outcome::*;
        Ok(match tool {
            "db_state" => Done(self.state_json()),
            "db_file_usages" => {
                let p = self.existing(arg_str(a, "path")?)?;
                let name = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                let i = self.sql_conn_index(&p).ok_or("pick a connection for this file first (open it: the SQL toolbar)")?;
                let conn = self.db.conns[i].name.clone();
                self.refs_find(&conn, &name);
                Done(json!({ "unit": name, "connection": conn }))
            }
            "db_sql_action" => {
                let action = arg_str(a, "action")?;
                if !SQL_ACTIONS.contains(&action) {
                    return Err(format!("action: one of {}", SQL_ACTIONS.join(", ")));
                }
                let tab = self.active().filter(|t| self.is_sql(*t)).ok_or("the active tab is not a SQL file")?;
                self.sql_action(tab, action)?;
                Done(json!({ "done": action }))
            }
            "db_sql_tables" => {
                let (text, path) = match (a["sql"].as_str(), a["path"].as_str()) {
                    (Some(t), _) => (t.to_string(), None),
                    (None, Some(p)) => {
                        let p = self.existing(p)?;
                        (std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?, Some(p))
                    }
                    _ => return Err("give `path` or `sql`".into()),
                };
                let d = match a["dialect"].as_str() {
                    Some(x) if x.eq_ignore_ascii_case("mysql") => crate::sqlsim::lex::Dialect::MySql,
                    Some(_) => crate::sqlsim::lex::Dialect::Oracle,
                    None => path.as_ref().and_then(|p| self.sql_conn_index(p)).and_then(|i| self.db.conns.get(i)).map(|c| crate::db::dialect(c.kind)).unwrap_or_default(),
                };
                Done(super::sql_editor::analysis_json(&text, d))
            }
            "db_simulate" => {
                let conn = arg_str(a, "connection")?;
                self.db_reload(false);
                if !self.db.conns.iter().any(|c| c.name == conn) {
                    return Err(format!("no connection `{conn}`"));
                }
                crate::sqlsim::db::register(&self.db.conns);
                let program = arg_str(a, "program")?;
                let source = match a["source"].as_str() {
                    Some(p) => Some(self.existing(p)?.display().to_string()),
                    None => None,
                };
                let cfg = serde_json::json!({
                    "name": format!("Simulate {program}"), "type": "sql", "request": "launch",
                    "connection": conn, "program": program, "args": a["args"].clone(),
                    "source": source, "stopOnEntry": a["stopOnEntry"].as_bool().unwrap_or(true),
                });
                crate::module::services::debug::start(self.host, cfg)?;
                Done(serde_json::json!({ "started": format!("Simulate {program}"), "hint": "debug_wait / debug_step / debug_variables; events kind db-read, db-write" }))
            }
            other => unreachable!("{other} is not one of this group's tools"),
        })
    }

    /// The project's connections (kept in the encrypted settings).
    fn exec_connections(&mut self, tool: &str, a: &J) -> Result<Outcome, String> {
        use Outcome::*;
        Ok(match tool {
            "db_connections" => {
                self.db_reload(true);
                let selected = self.db.active().map(str::to_string);
                Done(json!({
                    "connections": self.db.conns.iter().map(|c| {
                        let mut j = c.to_json();
                        j["connected"] = json!(matches!(self.db.state_of(&c.name), super::panel::ConnState::Connected { .. }));
                        j["selected"] = json!(selected.as_deref() == Some(&c.name));
                        j["uncommitted"] = json!(self.db.rt.get(&c.name).map(|r| r.uncommitted).unwrap_or(0));
                        j
                    }).collect::<Vec<_>>(),
                    "types": crate::db::Kind::ALL.iter().map(|k| json!({ "type": k.id(), "label": k.label(), "default_port": k.default_port(), "available": k.available().is_ok(),
                                                                         "note": k.available().err() })).collect::<Vec<_>>(),
                }))
            }
            "db_connection_set" => {
                self.quick_session(); // no project open: a quick session
                if let Some(why) = self.vault_blocked() {
                    return Err(why.into());
                }
                self.db_reload(true);
                let mut v = a.clone();
                if v["host"].is_null() {
                    v["host"] = json!("localhost");
                }
                let cfg = crate::db::ConnConfig::from_json(&v).ok_or("need name and a known type (mysql, postgres, oracle, sqlserver)")?;
                let problems = cfg.problems();
                if !problems.is_empty() {
                    return Err(problems.iter().map(|(f, m)| format!("{f}: {m}")).collect::<Vec<_>>().join("; "));
                }
                if !cfg.ssh.is_empty() && !crate::module::services::ssh::names(self.host).contains(&cfg.ssh) {
                    return Err(format!("ssh: no Remote Host named {} (ssh_host_set adds one)", cfg.ssh));
                }
                match self.db.conns.iter().position(|c| c.name == cfg.name) {
                    Some(i) => {
                        let keep = self.db.conns[i].password.clone();
                        self.db.conns[i] = cfg.clone();
                        if a["password"].is_null() {
                            self.db.conns[i].password = keep;
                        }
                    }
                    None => self.db.conns.push(cfg.clone()),
                }
                self.db_save()?;
                Done(json!({ "saved": cfg.name, "file": ".kernway/secrets.json (encrypted)" }))
            }
            "db_connection_form" => {
                self.db_reload(true);
                self.host.show_tool_window(super::WINDOW);
                let existing = a["name"].as_str().and_then(|n| self.db.conns.iter().find(|c| c.name == n).cloned());
                let mut cfg = existing.clone().unwrap_or_else(|| crate::db::ConnConfig::new(a["type"].as_str().and_then(crate::db::Kind::parse).unwrap_or_default()));
                if existing.is_none() {
                    let mut v = cfg.to_json();
                    for k in ["name", "type", "host", "port", "database", "user"] {
                        if !a[k].is_null() {
                            v[k] = a[k].clone();
                        }
                    }
                    cfg = crate::db::ConnConfig::from_json(&v).unwrap_or(cfg);
                }
                self.db_open_form(cfg, existing.map(|c| c.name));
                Done(json!({ "opened": true }))
            }
            other => unreachable!("{other} is not one of this group's tools"),
        })
    }

    /// Data in and out: the console's result, exports, imports, backups.
    fn exec_data(&mut self, tool: &str, a: &J) -> Result<Outcome, String> {
        use Outcome::*;
        Ok(match tool {
            "db_show_value" => {
                let rs = match &self.db.result {
                    Some(Ok(rs)) => rs.clone(),
                    _ => return Err("no result in the console".into()),
                };
                let row = a["row"].as_u64().ok_or("row")? as usize;
                let col = match &a["column"] {
                    J::Number(n) => n.as_u64().map(|n| n as usize),
                    J::String(s) => rs.columns.iter().position(|c| c.eq_ignore_ascii_case(s)),
                    _ => None,
                }
                .filter(|c| *c < rs.columns.len())
                .ok_or("unknown column")?;
                let v = rs.rows.get(row).ok_or("row out of range")?[col].clone().unwrap_or_else(|| "NULL".into());
                self.db_open_viewer(rs.columns[col].clone(), v.clone());
                Done(json!({ "column": rs.columns[col], "value": v.chars().take(20_000).collect::<String>() }))
            }
            "db_export" => {
                let format = a["format"].as_str().and_then(crate::db::export::Format::parse).ok_or("format: csv, tsv, json, jsonl, xml, markdown or sql")?;
                let path = a["path"].as_str().map(String::from);
                match a["sql"].as_str() {
                    None => {
                        let rs = match &self.db.result {
                            Some(Ok(rs)) => rs.clone(),
                            _ => return Err("no result in the console — pass sql".into()),
                        };
                        let table = a["table"].as_str().map(String::from).unwrap_or_else(|| super::panel::guess_table(&rs.sql));
                        Done(self.db_export_result(&rs, format, path.as_deref(), &table)?)
                    }
                    Some(sql) => {
                        self.db_ensure(a["connection"].as_str())?;
                        let id = self.db.next_id;
                        self.db.next_id += 1;
                        self.db.export_ids.insert(id);
                        let s = self.db.session().ok_or("not connected")?;
                        s.query(id, sql, a["max_rows"].as_u64().unwrap_or(100_000).clamp(1, 1_000_000) as usize)?;
                        let table = a["table"].as_str().map(String::from).unwrap_or_else(|| super::panel::guess_table(sql));
                        Later(Wait::DbExport { id, format, path, table }, timeout(a, 120_000))
                    }
                }
            }
            "db_export_data" | "db_import_data" => {
                let conn = self.on_connection(a)?;
                let id = if tool == "db_export_data" {
                    self.transfer_tool_export(&conn, a)?
                } else {
                    let p = self.existing(arg_str(a, "path")?)?;
                    self.transfer_tool_import(&conn, a, &p)?
                };
                Later(Wait::Transfer { id }, timeout(a, 600_000))
            }
            "db_backup" | "db_restore" => {
                let conn = self.on_connection(a)?;
                let id = if tool == "db_backup" {
                    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    let dir = self.abs(a["dir"].as_str().unwrap_or("backups"));
                    let mut name = a["name"].as_str().map(str::to_string).unwrap_or_else(|| format!("{conn}-{stamp}"));
                    if !name.ends_with(".kwbackup") {
                        name.push_str(".kwbackup");
                    }
                    self.transfer_start_backup(&conn, dir.join(name), a["portable"].as_bool().unwrap_or(false))?
                } else {
                    let p = self.existing(arg_str(a, "path")?)?;
                    let prod = self.db.conns.iter().find(|c| c.name == conn).is_some_and(|c| crate::db::is_prod(&c.env));
                    if prod && a["confirm_production"].as_bool() != Some(true) {
                        return Err(format!("{conn} is a production connection: pass confirm_production=true after the user agreed"));
                    }
                    let default = if p.extension().is_some_and(|e| e == "sql") { "replace" } else { "empty" };
                    let mode = match a["mode"].as_str().unwrap_or(default) {
                        "replace" => crate::db::backup::RestoreMode::Replace,
                        "empty" => crate::db::backup::RestoreMode::Empty,
                        "keep" => crate::db::backup::RestoreMode::Keep,
                        m => return Err(format!("mode {m}: replace | empty | keep")),
                    };
                    self.transfer_start_restore(&conn, &p, mode)?
                };
                Later(Wait::Transfer { id }, timeout(a, if tool == "db_restore" { 1_800_000 } else { 600_000 }))
            }
            other => unreachable!("{other} is not one of this group's tools"),
        })
    }

    /// The schema as a model: ER diagrams and entity code.
    fn exec_model(&mut self, tool: &str, a: &J) -> Result<Outcome, String> {
        use Outcome::*;
        Ok(match tool {
            "db_diagram" => {
                let conn = self.on_connection(a)?;
                match a["table"].as_str() {
                    Some(t) => self.er_open_table(&conn, t),
                    None => self.er_open_schema(&conn),
                }
                // Answered once its tables are loaded (an export right after it is complete).
                let tab = self.active().ok_or("the diagram did not open")?;
                Later(Wait::Diagram { tab, path: None }, timeout(a, 60_000))
            }
            "db_diagram_export" => {
                let p = arg_str(a, "path")?;
                let full = self.host.project_root().map(|pr| pr.join(p)).unwrap_or_else(|| PathBuf::from(p));
                let tab = self.active().filter(|t| self.diagrams.contains_key(t)).ok_or("the active tab is not a diagram (db_diagram opens one)")?;
                // Still loading: written once it is (not an empty diagram).
                Later(Wait::Diagram { tab, path: Some(full) }, timeout(a, 60_000))
            }
            "db_generate_entities" => {
                let conn = self.on_connection(a)?;
                let lang = crate::db::codegen::Lang::parse(arg_str(a, "language")?).ok_or("language: java, csharp, python, go or rust")?;
                let tables: Vec<String> = match a["tables"].as_array() {
                    Some(t) => t.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                    None => self.db.rt.get(&conn).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).map(|o| o.iter().filter(|x| x.kind == "table").map(|x| x.name.clone()).collect()).unwrap_or_default(),
                };
                if tables.is_empty() {
                    return Err("no tables (give `tables`)".into());
                }
                for t in &tables {
                    self.db_want_details(&conn, t);
                }
                let package = a["package"].as_str().map(str::to_string).unwrap_or_else(|| lang.default_package().to_string());
                let dir = a["dir"].as_str().map(|d| self.host.project_root().map(|p| p.join(d)).unwrap_or_else(|| PathBuf::from(d)));
                Later(Wait::Entities { conn, tables, lang, package, dir }, timeout(a, 60_000))
            }
            other => unreachable!("{other} is not one of this group's tools"),
        })
    }

    /// Questions to a connection's session: queries, the catalog, plans, transactions, stored code.
    fn exec_catalog(&mut self, tool: &str, a: &J) -> Result<Outcome, String> {
        use Outcome::*;
        Ok(match tool {
            "db_query" | "db_tables" | "db_columns" => {
                self.db_ensure(a["connection"].as_str())?;
                let id = self.db.take_id();
                let s = self.db.session().ok_or("not connected")?;
                match tool {
                    "db_query" => {
                        let sql = arg_str(a, "sql")?;
                        s.query(id, sql, a["max_rows"].as_u64().unwrap_or(200).clamp(1, 100_000) as usize)?;
                        // Show what the agent ran in the console, like a user's query.
                        self.db_show_agent_query(sql, id);
                    }
                    "db_tables" => s.tables(id),
                    _ => {
                        let t = arg_str(a, "table")?;
                        let (schema, name) = t.rsplit_once('.').map(|(s, n)| (s.to_string(), n.to_string())).unwrap_or_else(|| (String::new(), t.to_string()));
                        let schema = if schema.is_empty() {
                            self.db.tables().and_then(|r| r.as_ref().ok()).and_then(|ts| ts.iter().find(|x| x.name.eq_ignore_ascii_case(&name)).map(|x| x.schema.clone())).unwrap_or_default()
                        } else {
                            schema
                        };
                        s.columns(id, crate::db::TableInfo { schema, name, kind: "table".into() });
                    }
                }
                Later(Wait::Db { id }, timeout(a, 60_000))
            }
            "db_objects" | "db_explain" | "db_measure" | "db_commit" | "db_rollback" | "db_compile" => {
                let conn = self.on_connection(a)?;
                let id = self.db.take_id();
                let s = self.db.session().ok_or("not connected")?;
                match tool {
                    "db_objects" => s.send(crate::db::Req::Objects { id }),
                    "db_explain" => s.send(crate::db::Req::Explain { id, sql: arg_str(a, "sql")?.to_string() }),
                    "db_measure" => {
                        let sql = arg_str(a, "sql")?.to_string();
                        if s.read_only() && crate::db::is_write(&sql) {
                            return Err("this connection is read-only".into());
                        }
                        s.send(crate::db::Req::Measure { id, sql, max_rows: a["max_rows"].as_u64().unwrap_or(200).clamp(1, 100_000) as usize })
                    }
                    "db_commit" => s.send(crate::db::Req::Commit { id }),
                    "db_rollback" => s.send(crate::db::Req::Rollback { id }),
                    _ => {
                        let (name, kind) = (arg_str(a, "name")?.to_string(), arg_str(a, "kind")?.to_string());
                        self.db_compile(&conn, &name, &kind, None);
                        // db_compile allocated its own id: wait for that one.
                        return Ok(Later(Wait::Db { id: self.db.next_id - 1 }, timeout(a, 120_000)));
                    }
                }
                Later(Wait::Db { id }, timeout(a, 120_000))
            }
            "db_table_details" | "db_dependencies" | "db_find_in_source" => {
                self.db_ensure(a["connection"].as_str())?;
                let id = self.db.take_id();
                let s = self.db.session().ok_or("not connected")?;
                match tool {
                    "db_table_details" => s.send(crate::db::Req::TableDetails { id, table: arg_str(a, "table")?.to_string() }),
                    "db_dependencies" => s.send(crate::db::Req::Dependencies { id, name: arg_str(a, "name")?.to_string(), kind: String::new() }),
                    _ => s.send(crate::db::Req::FindInSource { id, word: arg_str(a, "word")?.to_string() }),
                }
                Later(Wait::Db { id }, timeout(a, 60_000))
            }
            "db_routines" | "db_routine_source" => {
                self.db_ensure(a["connection"].as_str())?;
                let id = self.db.take_id();
                let conn = self.db.active().unwrap_or("").to_string();
                if tool == "db_routines" {
                    self.db.session().ok_or("not connected")?.routines(id);
                } else {
                    let r = crate::db::RoutineInfo { name: arg_str(a, "name")?.to_string(), kind: arg_str(a, "kind")?.to_ascii_lowercase(), valid: true };
                    if a["open"].as_bool().unwrap_or(false) {
                        self.db.open_source.insert(id, super::refs::Goto::None);
                        let _ = &conn;
                    }
                    self.db.session().ok_or("not connected")?.source(id, r);
                }
                Later(Wait::Db { id }, timeout(a, 60_000))
            }
            other => unreachable!("{other} is not one of this group's tools"),
        })
    }
}

impl Cx<'_> {
    /// The entity files once every table's details are loaded (None = still waiting).
    fn entities_result(&self, conn: &str, tables: &[String], lang: crate::db::codegen::Lang, package: &str, dir: Option<&Path>) -> Option<Result<J, String>> {
        let rt = self.db.rt.get(conn)?;
        let mut defs = vec![];
        for t in tables {
            defs.push(super::codegen::table_of(rt.details.get(&t.to_ascii_uppercase())?));
        }
        let oracle = self.db.conns.iter().find(|c| c.name == conn).is_some_and(|c| c.kind == crate::db::Kind::Oracle);
        let files = crate::db::codegen::generate(&defs, lang, package, oracle);
        if let Some(d) = dir
            && let Err(e) = super::codegen::write_files(d, &files)
        {
            return Some(Err(e));
        }
        Some(Ok(json!({ "dir": dir, "files": files.iter().map(|f| json!({ "name": f.name, "text": f.text })).collect::<Vec<_>>() })))
    }
}

impl Cx<'_> {
    /// What `db_state` answers.
    pub(super) fn state_json(&self) -> J {
        let selected = self.db.active().map(str::to_string);
        let file = self.active_path().filter(|_| self.active().is_some_and(|t| self.is_sql(t)));
        json!({
            "connections": self.db.conns.iter().map(|c| json!({
                "name": c.name,
                "type": c.kind.id(),
                "connected": matches!(self.db.state_of(&c.name), super::panel::ConnState::Connected { .. }),
                "selected": selected.as_deref() == Some(&c.name),
                "uncommitted": self.db.rt.get(&c.name).map(|r| r.uncommitted).unwrap_or(0),
            })).collect::<Vec<_>>(),
            "locked": self.vault_blocked().is_some(),
            "sql_file": file.as_ref().map(|p| json!({ "path": p, "connection": self.sql_conn.get(p) })),
            "result": self.db.result.as_ref().map(|r| match r {
                Ok(rs) => json!({ "rows": rs.rows.len(), "columns": rs.columns }),
                Err(e) => json!({ "error": e }),
            }),
            "pending": self.db.pending,
            "transfers_running": self.transfer.running.len(),
            "diagrams": self.diagrams.values().map(|d| d.title.clone()).collect::<Vec<_>>(),
        })
    }

    /// Questions from tests (`Module::probe`): set up connections and state
    /// the way a person would, read what the windows show.
    pub(super) fn probe(&mut self, q: &str, a: &J) -> Option<J> {
        let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
        let strings = |k: &str| a[k].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default();
        Some(match q {
            // What the connection form's Save does (MCP `db_connection_set` too).
            "add_connection" => {
                self.quick_session();
                self.db_reload(true);
                self.db.conns.push(crate::db::ConnConfig::from_json(&a["config"])?);
                json!(self.db_save().is_ok())
            }
            "open" => {
                self.db_open(&s("name"));
                json!(true)
            }
            // Pretend the navigator knows these tables and these columns of `table`.
            "schema" => {
                let conn = s("conn");
                self.db_open(&conn);
                if let Some(rt) = self.db.rt.get_mut(&conn) {
                    rt.objects = Some(Ok(strings("tables").iter().map(|t| crate::db::ObjectInfo { name: t.clone(), kind: "table".into(), valid: true }).collect()));
                    let cols = a["columns"].as_array().into_iter().flatten().filter_map(|c| Some(crate::db::ColumnInfo { name: c[0].as_str()?.into(), type_name: c[1].as_str()?.into(), nullable: true })).collect();
                    rt.columns.insert(s("table").to_ascii_uppercase(), cols);
                }
                json!(true)
            }
            "transfer_export" => {
                self.transfer_export_form(&s("conn"), &strings("tables"));
                json!(true)
            }
            "transfer_import" => {
                self.transfer_import_form(&s("conn"), &s("table"));
                json!(true)
            }
            "transfer_mapping" => match &self.transfer.form {
                Some(super::transfer::Form::Import(f)) => json!(f.mapping),
                _ => json!([]),
            },
            "transfer_busy" => json!(!self.transfer.running.is_empty()),
            // The active diagram tab: title and table names.
            "diagram" => {
                let g = self.diagrams.get(&self.active()?)?;
                json!([g.title, g.tables.iter().map(|t| t.name.clone()).collect::<Vec<_>>()])
            }
            "diagram_export" => {
                let g = self.diagrams.get(&self.active()?)?;
                json!(g.export_to(Path::new(&s("path"))).map_err(|e| e.to_string()))
            }
            // Generate Entity Code: the files it would write.
            "codegen_files" => {
                let f = self.codegen.as_ref()?;
                let t = self.codegen_tables(f).ok()?;
                json!(crate::db::codegen::generate(&t, f.lang, f.package.trim(), f.oracle).into_iter().map(|x| (x.name, x.text)).collect::<Vec<_>>())
            }
            "console_run" => {
                self.sql_console_run(&s("conn"), &s("sql"));
                json!(true)
            }
            // Double-click on a table in the navigator: its rows in the console.
            "query_table" => {
                let conn = s("conn");
                let d = crate::db::dialect(self.db.config(&conn).map(|c| c.kind).unwrap_or_default());
                self.sql_console_run(&conn, &format!("SELECT * FROM {}", crate::db::transfer::ident(&s("table"), d)));
                json!(true)
            }
            "mark_uncommitted" => {
                let name = s("name");
                self.db_open(&name);
                if let Some(rt) = self.db.rt.get_mut(&name) {
                    rt.uncommitted = a["n"].as_u64().unwrap_or(0) as usize;
                }
                json!(true)
            }
            // The SQL file runs on this connection.
            "bind" => {
                let p = PathBuf::from(s("path"));
                self.sql_conn.insert(p.canonicalize().unwrap_or(p), s("conn"));
                json!(true)
            }
            "pending" => json!(self.db.pending),
            "result" => json!(self.db.result.as_ref().map(|r| match r {
                Ok(rs) => format!("{} rows", rs.rows.len()),
                Err(e) => e.clone(),
            })),
            _ => return None,
        })
    }
}
