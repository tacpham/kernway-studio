//! The contracts of the built-in modules' services: what goes in and out of
//! [`BusHost::call`](super::BusHost::call) for each service, in one place
//! that belongs to no module.
//!
//! Why here: a module that uses another's service must not depend on that
//! module (module standard, rule 4 and 6), yet the call should be typed so a
//! mistake is a compile error, not a `null` at run time. Both sides use the
//! types below — the caller through the small client functions, the provider
//! when it encodes its answer — so they cannot drift apart. The provider
//! still decides whether it is loaded: every client function copes with the
//! service being absent (`Err` / `None` / empty).

use super::Host;
use serde_json::{Value as J, json};

/// The `run` service (provided by `modules::run`): run a shell command as
/// the project's task and learn how it ended.
pub mod run {
    use super::*;

    /// A task started through [`task`]: where its output starts and how many
    /// tasks had ended before it (so [`result`] can tell it from the next one).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TaskRun {
        pub from: u64,
        pub finished: u64,
    }

    impl TaskRun {
        pub fn to_json(self) -> J {
            json!({ "from": self.from, "finished": self.finished })
        }
        pub fn from_json(v: &J) -> Self {
            TaskRun { from: v["from"].as_u64().unwrap_or(0), finished: v["finished"].as_u64().unwrap_or(0) }
        }
    }

    /// How a task ended ([`result`]).
    #[derive(Clone, Debug, PartialEq)]
    pub struct TaskEnd {
        pub command: String,
        /// `None`: stopped (or killed by a signal).
        pub exit_code: Option<i32>,
        /// Its output (console lines since it started).
        pub output: Vec<String>,
    }

    impl TaskEnd {
        pub fn success(&self) -> bool {
            self.exit_code == Some(0)
        }

        /// The last `n` lines of its output.
        pub fn tail(&self, n: usize) -> String {
            self.output[self.output.len().saturating_sub(n)..].join("\n")
        }

        pub fn to_json(&self) -> J {
            json!({ "command": self.command, "exit_code": self.exit_code, "output": self.output })
        }

        pub fn from_json(v: &J) -> Option<Self> {
            Some(TaskEnd {
                command: v["command"].as_str()?.to_string(),
                exit_code: v["exit_code"].as_i64().map(|c| c as i32),
                output: v["output"].as_array()?.iter().filter_map(|l| l.as_str().map(String::from)).collect(),
            })
        }
    }

    /// Run `command` as the task (replacing a running one).
    pub fn task(host: &mut dyn Host, command: &str) -> Result<TaskRun, String> {
        host.call("run.task", json!({ "command": command })).map(|v| TaskRun::from_json(&v))
    }

    /// The console's lines from line number `from` on (a task's `from`, or a
    /// previous answer's next number), while the task runs too; and the
    /// number to ask from next time. Lines trimmed away are skipped.
    pub fn lines(host: &mut dyn Host, from: u64) -> (Vec<String>, u64) {
        let Ok(v) = host.call("run.lines", json!({ "from": from })) else { return (vec![], from) };
        let lines = v["lines"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(String::from)).collect();
        (lines, v["next"].as_u64().unwrap_or(from))
    }

    /// Stop the running task, if any.
    pub fn stop(host: &mut dyn Host) {
        let _ = host.call("run.stop", json!({}));
    }

    /// Is a task running?
    pub fn running(host: &mut dyn Host) -> bool {
        host.call("run.running", json!({})).ok().and_then(|v| v.as_bool()).unwrap_or(false)
    }

    /// How a task started with [`task`] ended; `None` while it runs.
    pub fn result(host: &mut dyn Host, run: &TaskRun) -> Option<TaskEnd> {
        let v = host.call("run.result", run.to_json()).ok()?;
        TaskEnd::from_json(&v)
    }
}

/// The `debug` service (provided by `modules::debug`): start sessions, read
/// the configurations and the probes' events.
pub mod debug {
    use super::*;

    /// A probe's events ([`events`]).
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct DebugEvents {
        /// Events seen since kernway started.
        pub total: u64,
        /// The number of the oldest event still kept.
        pub first: u64,
        pub events: Vec<J>,
    }

    impl DebugEvents {
        pub fn to_json(&self) -> J {
            json!({ "total": self.total, "first": self.first, "events": self.events })
        }
        pub fn from_json(v: &J) -> Self {
            DebugEvents { total: v["total"].as_u64().unwrap_or(0), first: v["first"].as_u64().unwrap_or(0), events: v["events"].as_array().cloned().unwrap_or_default() }
        }
    }

    /// Start a debug session for a configuration (a launch.json object), added
    /// to Run/Debug Configurations or replacing the one of its name: `Ok` = its name.
    pub fn start(host: &mut dyn Host, config: J) -> Result<String, String> {
        host.call("debug.start", config).map(|v| v.as_str().unwrap_or("").to_string())
    }

    /// The Run/Debug configurations (their launch.json objects).
    pub fn configs(host: &mut dyn Host) -> Vec<J> {
        host.call("debug.configs", json!({})).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default()
    }

    /// A variable's value while the debugger is paused: what the editor shows
    /// when the pointer rests on `name` (IntelliJ's value tooltip).
    #[derive(Clone, Debug, PartialEq)]
    pub struct Value {
        pub name: String,
        pub value: String,
        pub type_name: String,
    }

    /// The value of the variable `name` in the paused frame (its locals and
    /// parameters, then the fields of `this` already loaded); `None` when not
    /// paused or not a variable there.
    pub fn hover(host: &mut dyn Host, name: &str) -> Option<Value> {
        let v = host.call("debug.hover", json!({ "name": name })).ok()?;
        Some(Value { name: v["name"].as_str()?.to_string(), value: v["value"].as_str()?.to_string(), type_name: v["type"].as_str().unwrap_or("").to_string() })
    }

    /// The events of probe `probe` ("simulator", "sql"…) kept now, oldest first;
    /// `total` / `first` change when there are new ones (cache on them).
    pub fn events(host: &mut dyn Host, probe: &str) -> DebugEvents {
        DebugEvents::from_json(&host.call("debug.events", json!({ "probe": probe })).unwrap_or_default())
    }
}

/// The `db` service (provided by `modules::db`): what the core asks of the
/// database module.
pub mod db {
    use super::*;
    use crate::sqlsim::lex::Dialect;
    use std::path::Path;

    /// The SQL dialect of a file (its connection's database; Oracle when it
    /// has none, or when no database module is loaded) — Reformat Code.
    pub fn dialect(host: &mut dyn Host, path: &Path, text: &str) -> Dialect {
        host.call("db.dialect", json!({ "path": path, "text": text })).ok().and_then(|v| parse(v.as_str()?)).unwrap_or_default()
    }

    /// How a dialect is written in the service's answer.
    pub fn dialect_name(d: Dialect) -> &'static str {
        match d {
            Dialect::Oracle => "oracle",
            Dialect::MySql => "mysql",
            Dialect::Postgres => "postgres",
            Dialect::Sqlite => "sqlite",
            Dialect::SqlServer => "sqlserver",
        }
    }

    fn parse(s: &str) -> Option<Dialect> {
        [Dialect::Oracle, Dialect::MySql, Dialect::Postgres, Dialect::Sqlite, Dialect::SqlServer].into_iter().find(|d| dialect_name(*d) == s)
    }
}

/// The `vault` service (provided by `modules::vault`): the master password
/// dialogs, for modules that keep their settings in the encrypted store.
pub mod vault {
    use super::*;

    /// Show the Unlock Project Settings dialog (the settings are locked).
    pub fn ask_unlock(host: &mut dyn Host) -> Result<(), String> {
        host.call("vault.ask_unlock", json!({})).map(|_| ())
    }
}

/// The `ssh-hosts` service (provided by `modules::ssh`): a Remote Host's
/// login, for a module that connects through it (the db module's
/// connections "through SSH host X"). In-process only — it holds secrets.
pub mod ssh {
    use super::*;

    /// The login of Remote Host `name` (a [`crate::ssh::Target`] as JSON).
    pub fn target(host: &mut dyn Host, name: &str) -> Result<J, String> {
        host.call("ssh-hosts.target", json!({ "name": name }))
    }

    /// The Remote Hosts' names (a form's dropdown); empty without the module.
    pub fn names(host: &mut dyn Host) -> Vec<String> {
        host.call("ssh-hosts.names", json!({})).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
    }
}
