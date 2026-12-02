//! SQL / PL/SQL: kernway's simulator (`crate::sqlsim`), in-process
//! ([`AdapterSpec::Builtin`]). Steps through an Oracle package or a
//! MySQL stored procedure without the database's debug mode: reads run on
//! the database, writes are previewed and never executed.

use super::{DebuggerProvider, kind_in};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::{Issue, Suggestion};
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};

/// Provider for `"type": "sql"` (also `plsql`, `mysql`).
pub struct Sql;

const HINT: &str = "Built in: needs a database connection of this project (Database tool window) — Oracle or MySQL.";

impl DebuggerProvider for Sql {
    fn id(&self) -> &'static str {
        "sql"
    }
    fn display_name(&self) -> &'static str {
        "SQL / PL/SQL (simulated)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["sql", "plsql", "mysql-procedure"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        // The simulator reads through the project's connections (`sqlsim::db`).
        Ok(AdapterSpec::Builtin(crate::dap::transport::BuiltinAdapter { name: "built-in SQL simulator", spawn: |out, closed| crate::sqlsim::adapter::spawn(crate::sqlsim::db::open, out, closed) }))
    }
    fn complete_args(&self, mut args: J, cx: &VarContext) -> J {
        // Sources fetched from the database for step-in are cached in the project.
        if args.get("cacheDir").is_none()
            && let Some(ws) = &cx.workspace
        {
            args["cacheDir"] = json!(ws.join(".kernway").join("db"));
        }
        if args.get("request").is_none() {
            args["request"] = json!("launch");
        }
        args
    }
    fn check(&self, raw: &J, _cx: &VarContext) -> Vec<Issue> {
        let mut v = vec![];
        let conn = raw["connection"].as_str().unwrap_or("");
        if conn.is_empty() {
            v.push(Issue::error("connection", "the database connection to simulate against"));
        } else if !crate::sqlsim::db::connection_names().iter().any(|n| n == conn) {
            v.push(Issue::error("connection", format!("no connection named \"{conn}\" in this project (or the project is locked)")));
        }
        if raw["program"].as_str().unwrap_or("").is_empty() && raw["source"].as_str().unwrap_or("").is_empty() {
            v.push(Issue::error("program", "the procedure / function to run, e.g. ORDER_PKG.PLACE"));
        }
        v
    }
    fn suggest(&self, key: &str, _raw: &J, _cx: &VarContext) -> Vec<Suggestion> {
        match key {
            "connection" => crate::sqlsim::db::connection_names().into_iter().map(|n| Suggestion { value: n.clone(), label: n }).collect(),
            _ => vec![],
        }
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![json!({
            "name": "Simulate procedure", "type": "sql", "request": "launch",
            "connection": "", "program": "PKG.PROC", "args": {}, "source": "${file}", "stopOnEntry": true
        })]
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["sql", "pks", "pkb", "pck", "prc", "fnc", "trg", "plsql"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}
