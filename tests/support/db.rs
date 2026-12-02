//! The database module's test helpers, on the app: each asks the `db`
//! module through `Module::probe`, so the core knows nothing about databases
//! (they used to be methods of `App` when the database lived in the shell).
//! Include with `#[path = "support/db.rs"] mod db_support; use db_support::DbTest;`.

#![allow(dead_code)]

use kernway::app::App;
use serde_json::{Value as J, json};

pub trait DbTest {
    fn db(&mut self, q: &str, args: J) -> Option<J>;

    /// What the connection form's Save does (MCP `db_connection_set` too).
    fn db_connection_for_test(&mut self, name: &str, host: &str, port: u16, user: &str, password: &str) {
        self.db_connection_json_for_test(json!({ "name": name, "type": "mysql", "host": host, "port": port, "user": user, "password": password }));
    }
    /// Like [`Self::db_connection_for_test`], any type (`{"name", "type", "host", …}`).
    fn db_connection_json_for_test(&mut self, cfg: J) {
        assert_eq!(self.db("add_connection", json!({ "config": cfg })), Some(json!(true)), "connection saved");
    }
    /// Open a connection (its runtime, cache and session).
    fn db_open_for_test(&mut self, name: &str) {
        self.db("open", json!({ "name": name }));
    }
    /// Pretend the navigator knows these tables and these columns of `table`.
    fn db_schema_for_test(&mut self, conn: &str, tables: &[&str], table: &str, columns: &[(&str, &str)]) {
        self.db("schema", json!({ "conn": conn, "tables": tables, "table": table, "columns": columns }));
    }
    /// Export Data… / Import Data… as from the navigator's menu.
    fn transfer_export_for_test(&mut self, conn: &str, tables: &[&str]) {
        self.db("transfer_export", json!({ "conn": conn, "tables": tables }));
    }
    fn transfer_import_for_test(&mut self, conn: &str, table: &str) {
        self.db("transfer_import", json!({ "conn": conn, "table": table }));
    }
    /// The import dialog's mapping (file column → table column, "" = skip).
    fn transfer_mapping_for_test(&mut self) -> Vec<(String, String)> {
        serde_json::from_value(self.db("transfer_mapping", json!({})).unwrap_or_default()).unwrap_or_default()
    }
    /// The active diagram tab: title and table names (None = not a diagram).
    fn diagram_for_test(&mut self) -> Option<(String, Vec<String>)> {
        serde_json::from_value(self.db("diagram", json!({}))?).ok()
    }
    /// Export the active diagram to a file (as the Export menu does after its save dialog).
    fn diagram_export_for_test(&mut self, p: &std::path::Path) -> Result<(), String> {
        serde_json::from_value(self.db("diagram_export", json!({ "path": p })).ok_or("no diagram")?).map_err(|e| e.to_string())?
    }
    /// Generate Entity Code: the files it would write (None = dialog closed).
    fn codegen_files_for_test(&mut self) -> Option<Vec<(String, String)>> {
        serde_json::from_value(self.db("codegen_files", json!({}))?).ok()
    }
    /// Run SQL in the connection's console tab (as typed there and ⌘⏎).
    fn db_console_run_for_test(&mut self, conn: &str, sql: &str) {
        self.db("console_run", json!({ "conn": conn, "sql": sql }));
    }
    /// Is a transfer (export, import, backup, restore) still running?
    fn db_transfer_busy_for_test(&mut self) -> bool {
        self.db("transfer_busy", json!({})) == Some(json!(true))
    }
    /// Double-click on a table in the navigator: its rows in the connection's console tab.
    fn db_query_table_for_test(&mut self, conn: &str, table: &str) {
        self.db("query_table", json!({ "conn": conn, "table": table }));
    }
    /// Pretend `n` changes are waiting for Commit on `name`.
    fn db_mark_uncommitted_for_test(&mut self, name: &str, n: usize) {
        self.db("mark_uncommitted", json!({ "name": name, "n": n }));
    }
    /// The SQL file runs on this connection.
    fn sql_bind_for_test(&mut self, path: &std::path::Path, conn: &str) {
        self.db("bind", json!({ "path": path, "conn": conn }));
    }
    /// Statement waiting for its result in the Database window (none = nothing ran).
    fn db_pending_for_test(&mut self) -> Option<u64> {
        self.db("pending", json!({}))?.as_u64()
    }
    /// The Database window's last result (rows / error), as text.
    fn db_result_for_test(&mut self) -> Option<String> {
        self.db("result", json!({}))?.as_str().map(String::from)
    }
}

impl DbTest for App {
    fn db(&mut self, q: &str, args: J) -> Option<J> {
        self.module_probe_for_test("db", q, args)
    }
}
