//! The simulator as a debug adapter (DAP), in-process like the Java one: the
//! Debug tool window, breakpoints (conditions, logpoints), stepping, frames,
//! variables and the console work as for any language.
//!
//! Two threads: the generic adapter loop (`dap::server`) answers requests;
//! the **simulation thread** runs [`Sim`], owns the database connection, and
//! blocks in [`Control::pause`] while the user looks around. Requests that
//! need the paused program (evaluate) are forwarded to it and answered there.
//!
//! Table access is reported as `kernway/probe` events (`db-read`,
//! `db-write`, `sim-skip`, `db-tx`), which the Events window lists and the
//! editor shows next to the lines.
//!
//! Launch arguments (`.kernway/launch.json`):
//! ```json
//! { "type": "sql", "request": "launch", "name": "Simulate ORDER_PKG.PLACE",
//!   "connection": "oracle-dev", "program": "ORDER_PKG.PLACE",
//!   "args": { "p_customer": "7" },            // or ["7", "NULL"]; values are expressions
//!   "source": "${workspaceFolder}/db/order_pkg.pkb",   // optional: the file to step in
//!   "stopOnEntry": true }
//! ```

use super::engine::{Bp, Control, Event, Loc, Outcome, Resume, Sim};
use super::value::V;
use studio_dap::server::{self, AdapterCtx, BackendSender, DebugAdapter};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Start the adapter on its own thread (see `dap::transport::InProcTransport`).
/// `open_db` opens a connection by name (with its schema cache folder): the
/// app passes the one reading its encrypted connections (`sqlsim::db::open`
/// in kernway studio), tests pass their own — the simulator itself knows no
/// database drivers.
pub fn spawn(open_db: OpenDb, out: impl Fn(J) + Send + 'static, closed: impl FnOnce(String) + Send + 'static) -> Sender<J> {
    server::spawn::<SimAdapter>(move |b| SimAdapter::new(b, open_db), out, closed)
}

/// Opens a database for a simulation: (connection name, cache folder).
pub type OpenDb = fn(&str, Option<PathBuf>) -> Result<Box<dyn crate::engine::SimDb>, String>;

// ------------------------------------------------------------------ snapshot

#[derive(Clone, Debug)]
pub struct FrameSnap {
    name: String,
    source: String,
    path: Option<PathBuf>,
    line: u32,
    scopes: Vec<ScopeSnap>,
}

/// A scope as shown: its name and (name, type, value) of each variable.
type ScopeSnap = (String, Vec<(String, String, V)>);

fn snapshot(sim: &Sim) -> Vec<FrameSnap> {
    let mut out = vec![];
    for f in sim.frames.iter().rev() {
        let mut scopes: Vec<ScopeSnap> = vec![];
        // Innermost scope first; parameters last-but-globals (IntelliJ shows locals first).
        let mut params = None;
        for s in f.scopes.iter().rev() {
            if s.name == "function results" {
                continue;
            }
            let vars: Vec<(String, String, V)> = s.vars.iter().map(|v| (v.name.to_ascii_lowercase(), v.ty.clone(), v.value.clone())).collect();
            let mut vars = vars;
            for c in &s.cursors {
                let state = match &c.open {
                    Some(o) => V::Str(format!("open, {} of {} rows fetched", o.pos, o.rows.len())),
                    None => V::Str("closed".into()),
                };
                vars.push((format!("{} (cursor)", c.name.to_ascii_lowercase()), "cursor".into(), state));
            }
            if vars.is_empty() {
                continue;
            }
            if s.name == "Parameters" {
                params = Some((s.name.clone(), vars));
            } else {
                scopes.push((s.name.clone(), vars));
            }
        }
        if let Some(p) = params {
            scopes.push(p);
        }
        let sql = vec![
            ("SQL%ROWCOUNT".into(), "attribute".into(), f.sql.rowcount.map(V::num).unwrap_or(V::Null)),
            ("SQL%FOUND".into(), "attribute".into(), f.sql.found.map(V::Bool).unwrap_or(V::Null)),
        ];
        scopes.push(("SQL".into(), sql));
        if let Some(e) = &f.err {
            scopes.push(("Exception".into(), vec![("SQLCODE".into(), "number".into(), V::num(e.code)), ("SQLERRM".into(), "text".into(), V::Str(e.message.clone()))]));
        }
        if let Some(p) = &f.package
            && let Some(g) = sim.globals.get(p)
            && !g.vars.is_empty()
        {
            scopes.push((format!("Package {p}"), g.vars.iter().map(|v| (v.name.to_ascii_lowercase(), v.ty.clone(), v.value.clone())).collect()));
        }
        // MySQL's `@x`: the session's variables, as SET left them.
        if let Some(g) = sim.globals.get("@SESSION")
            && !g.vars.is_empty()
        {
            scopes.push(("Session variables".into(), g.vars.iter().map(|v| (v.name.to_ascii_lowercase(), v.ty.clone(), v.value.clone())).collect()));
        }
        let pending = sim.pending_writes();
        if !pending.is_empty() {
            scopes.push(("Pending writes (simulated)".into(), pending.iter().enumerate().map(|(i, t)| (format!("#{}", i + 1), "write".into(), V::Str(t.clone()))).collect()));
        }
        out.push(FrameSnap { name: f.name.clone(), source: f.src.name.clone(), path: f.src.path.clone(), line: f.line, scopes });
    }
    out
}

// ------------------------------------------------------------------ simulation thread

enum Cmd {
    Resume(Resume),
    Eval(String, Sender<Result<V, String>>),
}

/// From the simulation thread to the adapter loop.
pub enum Msg {
    Paused { reason: String, frames: Vec<FrameSnap> },
    Event(Box<Event>),
    Done(Outcome),
    Failed(String),
}

#[derive(Clone, Debug, Default)]
struct BpSpec {
    line: u32,
    condition: Option<String>,
    log: Option<String>,
}

type Bps = Arc<Mutex<HashMap<PathBuf, Vec<BpSpec>>>>;

struct ThreadControl {
    to_adapter: BackendSender<Msg>,
    cmds: Receiver<Cmd>,
    bps: Bps,
}

impl Control for ThreadControl {
    fn breakpoint(&mut self, loc: &Loc) -> Bp {
        let Some(p) = &loc.path else { return Bp::No };
        let map = self.bps.lock().unwrap();
        let Some(b) = map.get(p).and_then(|v| v.iter().find(|b| b.line == loc.line)) else { return Bp::No };
        match (&b.log, &b.condition) {
            (Some(m), _) => Bp::Log(m.clone()),
            (None, Some(c)) => Bp::When(c.clone()),
            _ => Bp::Yes,
        }
    }

    fn pause(&mut self, reason: &str, sim: &mut Sim) -> Resume {
        self.to_adapter.send(Msg::Paused { reason: reason.into(), frames: snapshot(sim) });
        loop {
            match self.cmds.recv() {
                Ok(Cmd::Resume(r)) => return r,
                Ok(Cmd::Eval(e, reply)) => {
                    let _ = reply.send(sim.evaluate(&e));
                    // Assignments typed in the console change state: refresh the views.
                    self.to_adapter.send(Msg::Paused { reason: "refresh".into(), frames: snapshot(sim) });
                }
                Err(_) => return Resume::Stop,
            }
        }
    }

    fn event(&mut self, e: Event) {
        self.to_adapter.send(Msg::Event(Box::new(e)));
    }
}

// ------------------------------------------------------------------ adapter

enum Node {
    Scope(usize, usize),
    Value(V),
}

pub struct SimAdapter {
    backend: BackendSender<Msg>,
    args: J,
    cmds: Option<Sender<Cmd>>,
    bps: Bps,
    frames: Vec<FrameSnap>,
    nodes: Vec<Node>,
    paused: bool,
    started: std::time::Instant,
    /// How a simulation reaches its database ([`spawn`]).
    open_db: OpenDb,
}

impl SimAdapter {
    fn new(backend: BackendSender<Msg>, open_db: OpenDb) -> Self {
        Self { open_db, backend, args: J::Null, cmds: None, bps: Default::default(), frames: vec![], nodes: vec![], paused: false, started: std::time::Instant::now() }
    }

    fn node(&mut self, n: Node) -> i64 {
        self.nodes.push(n);
        self.nodes.len() as i64
    }

    fn resume(&mut self, r: Resume) -> Result<J> {
        let tx = self.cmds.as_ref().ok_or_else(|| anyhow!("not running"))?;
        if !self.paused {
            bail!("not paused");
        }
        self.paused = false;
        tx.send(Cmd::Resume(r)).map_err(|_| anyhow!("the simulation has ended"))?;
        Ok(json!({ "allThreadsContinued": true }))
    }

    fn var_json(&mut self, name: &str, ty: &str, v: &V) -> J {
        let r = match v {
            V::Rec(f) if !f.is_empty() => self.node(Node::Value(v.clone())),
            V::List(l) if !l.is_empty() => self.node(Node::Value(v.clone())),
            V::Map(m) if !m.is_empty() => self.node(Node::Value(v.clone())),
            _ => 0,
        };
        let mut j = json!({ "name": name, "value": v.display(), "type": if ty.is_empty() { v.type_name() } else { ty }, "variablesReference": r });
        if let V::List(l) = v {
            j["indexedVariables"] = json!(l.len());
        }
        j
    }

    fn probe(&self, e: &Event) -> Option<J> {
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let caller = |at: &Loc| json!({ "name": at.frame, "path": at.path.as_ref().map(|p| p.display().to_string()), "line": at.line });
        let table_text = |rows: &super::engine::Rows| -> String {
            let mut s = String::new();
            for r in rows.rows.iter().take(5) {
                let cells: Vec<String> = rows.columns.iter().zip(r).map(|(c, v)| format!("{}={}", c.to_ascii_lowercase(), v.display())).collect();
                s.push_str(&cells.join(", "));
                s.push('\n');
            }
            if rows.rows.len() > 5 {
                s.push_str(&format!("… {} more\n", rows.rows.len() - 5));
            }
            s
        };
        let plural = |n: usize| if n == 1 { "row" } else { "rows" };
        Some(match e {
            Event::Read { at, tables, sql, rows, count, more, stale } => {
                let n = format!("{count}{}", if *more { "+" } else { "" });
                let mut fields = json!({ "tables": tables.join(", "), "rows": n, "sql": sql, "data": table_text(rows), "access": "read (executed)" });
                if !stale.is_empty() {
                    fields["warning"] = json!(format!("{} written earlier in this run — the simulated writes are not visible to this read", stale.join(", ")));
                }
                json!({ "kind": "db-read", "probe": "simulator", "thread": "simulation", "ts": ts, "caller": caller(at),
                        "message": format!("READ {} · {n} {} · {}", tables.join(", "), plural(*count), sql), "fields": fields,
                        "table": tables, "count": count, "line": at.line, "path": at.path })
            }
            Event::Write { at, table, verb, sql, preview, rows, count, note, reads, triggers } => {
                let n = count.map(|c| format!("{c} {}", plural(c))).unwrap_or_else(|| "rows unknown".into());
                let mut fields = json!({ "table": table, "statement": format!("{verb:?}").to_ascii_uppercase(), "rows": n, "sql": sql, "data": table_text(rows), "access": "write — simulated, NOT executed" });
                if !reads.is_empty() {
                    fields["reads"] = json!(reads.join(", "));
                }
                if !triggers.is_empty() {
                    fields["triggers"] = json!(format!("{} (would fire; not simulated)", triggers.join(", ")));
                }
                if !note.is_empty() {
                    fields["note"] = json!(note);
                }
                if !preview.is_empty() {
                    fields["preview"] = json!(preview);
                }
                json!({ "kind": "db-write", "probe": "simulator", "thread": "simulation", "ts": ts, "caller": caller(at),
                        "message": format!("WRITE {table} · {} · {n} (simulated) · {sql}", format!("{verb:?}").to_ascii_uppercase()), "fields": fields,
                        "table": [table], "count": count, "line": at.line, "path": at.path })
            }
            Event::Skipped { at, what } => json!({ "kind": "sim-skip", "probe": "simulator", "thread": "simulation", "ts": ts, "caller": caller(at), "message": what, "fields": {}, "line": at.line, "path": at.path }),
            Event::Commit { at, writes } => json!({ "kind": "db-tx", "probe": "simulator", "thread": "simulation", "ts": ts, "caller": caller(at), "message": format!("COMMIT (simulated) — {writes} write(s) would be committed"), "fields": {}, "line": at.line, "path": at.path }),
            Event::Rollback { at, writes } => json!({ "kind": "db-tx", "probe": "simulator", "thread": "simulation", "ts": ts, "caller": caller(at), "message": format!("ROLLBACK (simulated) — {writes} write(s) would be undone"), "fields": {}, "line": at.line, "path": at.path }),
            Event::Output { .. } => return None,
        })
    }
}

/// `{"a": "1"}` / `["1", "2"]` → arguments (values are expressions).
fn parse_args(v: &J) -> Vec<(Option<String>, String)> {
    let text = |x: &J| match x {
        J::String(s) => s.clone(),
        J::Null => "NULL".into(),
        other => other.to_string(),
    };
    match v {
        J::Object(m) => m.iter().map(|(k, x)| (Some(k.clone()), text(x))).collect(),
        J::Array(a) => a.iter().map(|x| (None, text(x))).collect(),
        _ => vec![],
    }
}

impl DebugAdapter for SimAdapter {
    type Backend = Msg;

    fn capabilities(&self) -> J {
        json!({
            "supportsConfigurationDoneRequest": true,
            "supportsEvaluateForHovers": true,
            "supportsConditionalBreakpoints": true,
            "supportsLogPoints": true,
            "supportsTerminateRequest": true,
        })
    }

    fn launch(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        if args["connection"].as_str().unwrap_or("").is_empty() {
            bail!("\"connection\" is required: the name of a database connection of this project");
        }
        if args["program"].as_str().unwrap_or("").is_empty() && args["source"].as_str().unwrap_or("").is_empty() {
            bail!("\"program\" is required (e.g. ORDER_PKG.PLACE), or \"source\" to run an anonymous block");
        }
        self.args = args.clone();
        ctx.log("Simulation: reads run on the database; INSERT / UPDATE / DELETE / MERGE are previewed, never executed.");
        Ok(json!({}))
    }

    fn set_breakpoints(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        let path = PathBuf::from(args["source"]["path"].as_str().unwrap_or(""));
        let specs: Vec<BpSpec> = args["breakpoints"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|b| BpSpec {
                        line: b["line"].as_u64().unwrap_or(0) as u32,
                        condition: b["condition"].as_str().map(str::to_string).filter(|s| !s.trim().is_empty()),
                        log: b["logMessage"].as_str().map(str::to_string).filter(|s| !s.trim().is_empty()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let out: Vec<J> = specs.iter().map(|b| json!({ "verified": true, "line": b.line })).collect();
        self.bps.lock().unwrap().insert(path, specs);
        Ok(json!({ "breakpoints": out }))
    }

    fn configuration_done(&mut self, _ctx: &mut AdapterCtx) -> Result<J> {
        let (tx, rx) = mpsc::channel::<Cmd>();
        self.cmds = Some(tx);
        let args = self.args.clone();
        let backend = self.backend.clone();
        let bps = self.bps.clone();
        let open_db = self.open_db;
        std::thread::Builder::new()
            .name("sql-simulation".into())
            .spawn(move || {
                let conn = args["connection"].as_str().unwrap_or("").to_string();
                let cache = args["cacheDir"].as_str().map(PathBuf::from);
                let db = match open_db(&conn, cache) {
                    Ok(db) => db,
                    Err(e) => {
                        backend.send(Msg::Failed(format!("cannot connect to \"{conn}\": {e}")));
                        return;
                    }
                };
                let control = ThreadControl { to_adapter: backend.clone(), cmds: rx, bps };
                let mut sim = Sim::new(db, Box::new(control));
                sim.stop_on_entry(args["stopOnEntry"].as_bool().unwrap_or(true));
                if let Some(m) = args["maxRows"].as_u64() {
                    sim.max_rows = m as usize;
                }
                let mut entry_unit = None;
                if let Some(src) = args["source"].as_str().filter(|s| !s.is_empty()) {
                    let p = PathBuf::from(src);
                    let text = match std::fs::read_to_string(&p) {
                        Ok(t) => t,
                        Err(e) => {
                            backend.send(Msg::Failed(format!("{src}: {e}")));
                            return;
                        }
                    };
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    match sim.load(&name, Some(p), text) {
                        Ok(i) => entry_unit = Some(i),
                        Err(e) => {
                            backend.send(Msg::Failed(e));
                            return;
                        }
                    }
                }
                let program = args["program"].as_str().unwrap_or("").trim().to_string();
                let outcome = if program.is_empty() {
                    // An anonymous block / script: the first runnable unit of the source.
                    let i = entry_unit.unwrap_or(0);
                    let unit = sim.sources[i].units.iter().position(|u| matches!(u.kind, super::ast::UnitKind::Anonymous | super::ast::UnitKind::Script)).unwrap_or(0);
                    sim.run_unit(i, unit)
                } else {
                    sim.run(&program, &parse_args(&args["args"]))
                };
                backend.send(Msg::Done(outcome));
            })
            .map_err(|e| anyhow!("cannot start the simulation thread: {e}"))?;
        Ok(json!({}))
    }

    fn threads(&mut self, _ctx: &mut AdapterCtx) -> Result<J> {
        Ok(json!({ "threads": [{ "id": 1, "name": "simulation" }] }))
    }

    fn stack_trace(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        let start = args["startFrame"].as_u64().unwrap_or(0) as usize;
        let levels = args["levels"].as_u64().filter(|l| *l > 0).unwrap_or(1000) as usize;
        let frames: Vec<J> = self
            .frames
            .iter()
            .enumerate()
            .skip(start)
            .take(levels)
            .map(|(i, f)| {
                let mut src = json!({ "name": f.source });
                if let Some(p) = &f.path {
                    src["path"] = json!(p.display().to_string());
                }
                json!({ "id": i + 1, "name": f.name, "line": f.line, "column": 1, "source": src })
            })
            .collect();
        Ok(json!({ "stackFrames": frames, "totalFrames": self.frames.len() }))
    }

    fn scopes(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        let fi = (args["frameId"].as_u64().unwrap_or(1) as usize).saturating_sub(1);
        let n = self.frames.get(fi).map(|f| f.scopes.len()).unwrap_or(0);
        let mut out = vec![];
        for si in 0..n {
            let name = self.frames[fi].scopes[si].0.clone();
            let r = self.node(Node::Scope(fi, si));
            out.push(json!({ "name": name, "variablesReference": r, "expensive": false }));
        }
        Ok(json!({ "scopes": out }))
    }

    fn variables(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        let r = args["variablesReference"].as_u64().unwrap_or(0) as usize;
        let start = args["start"].as_u64().unwrap_or(0) as usize;
        let count = args["count"].as_u64().filter(|c| *c > 0).unwrap_or(u64::MAX) as usize;
        let items: Vec<(String, String, V)> = match self.nodes.get(r.wrapping_sub(1)) {
            Some(Node::Scope(f, s)) => self.frames.get(*f).and_then(|f| f.scopes.get(*s)).map(|s| s.1.clone()).unwrap_or_default(),
            Some(Node::Value(V::Rec(f))) => f.iter().map(|(k, v)| (k.to_ascii_lowercase(), String::new(), v.clone())).collect(),
            Some(Node::Value(V::List(l))) => l.iter().enumerate().map(|(i, v)| (format!("({})", i + 1), String::new(), v.clone())).collect(),
            Some(Node::Value(V::Map(m))) => m.iter().map(|(k, v)| (format!("({})", crate::value::key_display(k)), String::new(), v.clone())).collect(),
            _ => vec![],
        };
        let vars: Vec<J> = items.iter().skip(start).take(count).map(|(n, t, v)| self.var_json(n, t, v)).collect();
        Ok(json!({ "variables": vars }))
    }

    fn continue_(&mut self, _ctx: &mut AdapterCtx, _args: &J) -> Result<J> {
        self.resume(Resume::Continue)
    }
    fn next(&mut self, _ctx: &mut AdapterCtx, _args: &J) -> Result<J> {
        self.resume(Resume::StepOver)
    }
    fn step_in(&mut self, _ctx: &mut AdapterCtx, _args: &J) -> Result<J> {
        self.resume(Resume::StepIn)
    }
    fn step_out(&mut self, _ctx: &mut AdapterCtx, _args: &J) -> Result<J> {
        self.resume(Resume::StepOut)
    }

    fn evaluate(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        let expr = args["expression"].as_str().unwrap_or("").to_string();
        if !self.paused {
            bail!("the simulation is running — pause it first");
        }
        let tx = self.cmds.as_ref().ok_or_else(|| anyhow!("not running"))?;
        let (rtx, rrx) = mpsc::channel();
        // `x := 5` in the console assigns.
        tx.send(Cmd::Eval(expr, rtx)).map_err(|_| anyhow!("the simulation has ended"))?;
        let v = rrx.recv_timeout(Duration::from_secs(60)).map_err(|_| anyhow!("no answer from the simulation"))?.map_err(|e| anyhow!(e))?;
        let r = match &v {
            V::Rec(f) if !f.is_empty() => self.node(Node::Value(v.clone())),
            V::List(l) if !l.is_empty() => self.node(Node::Value(v.clone())),
            V::Map(m) if !m.is_empty() => self.node(Node::Value(v.clone())),
            _ => 0,
        };
        Ok(json!({ "result": v.display(), "type": v.type_name(), "variablesReference": r }))
    }

    fn disconnect(&mut self, _ctx: &mut AdapterCtx, _args: &J) -> Result<J> {
        if let Some(tx) = self.cmds.take() {
            let _ = tx.send(Cmd::Resume(Resume::Stop));
        }
        Ok(json!({}))
    }

    fn on_backend(&mut self, ctx: &mut AdapterCtx, msg: Msg) -> Option<String> {
        match msg {
            Msg::Paused { reason, frames } => {
                self.frames = frames;
                self.nodes.clear();
                let refresh = reason == "refresh";
                self.paused = true;
                if refresh {
                    // Same position: ask the client to re-read frames and variables.
                    ctx.event("invalidated", json!({ "areas": ["variables"], "threadId": 1 }));
                } else {
                    ctx.stopped(&reason, 1, None, &[]);
                }
                None
            }
            Msg::Event(e) if matches!(*e, Event::Output { .. }) => {
                let Event::Output { text, .. } = *e else { return None };
                ctx.event("output", json!({ "category": "stdout", "output": format!("{text}\n") }));
                None
            }
            Msg::Event(e) => {
                if let Some(p) = self.probe(&e) {
                    ctx.event("kernway/probe", p);
                }
                None
            }
            Msg::Failed(e) => {
                ctx.event("output", json!({ "category": "stderr", "output": format!("{e}\n") }));
                Some(e)
            }
            Msg::Done(o) => {
                let ms = self.started.elapsed().as_millis();
                if let Some(e) = &o.error {
                    ctx.event("output", json!({ "category": "stderr", "output": format!("{e}\n") }));
                }
                if let Some(r) = &o.returned {
                    ctx.log(format!("returned {}", r.display()));
                }
                for (n, v) in &o.out_params {
                    ctx.log(format!("OUT {} = {}", n.to_ascii_lowercase(), v.display()));
                }
                if o.pending_writes > 0 {
                    ctx.log(format!("{} simulated write(s) were neither committed nor rolled back", o.pending_writes));
                }
                ctx.log(format!("Simulation finished in {ms} ms — nothing was written to the database."));
                Some("finished".into())
            }
        }
    }
}
