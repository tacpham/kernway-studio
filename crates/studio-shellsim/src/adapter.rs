//! The shell simulator as a debug adapter (DAP), in-process like the SQL
//! one: the Debug tool window, breakpoints (conditions, logpoints),
//! stepping, frames, variables and the console work as for any language.
//!
//! The **simulation thread** runs the interpreter and blocks in
//! [`Control::pause`] while the user looks around; the adapter loop answers
//! requests. Each command is reported as a `kernway/probe` event:
//! `cmd-run` (a read-only command that ran), `cmd-write` (one that would
//! change something: not run) and `sim-skip`.
//!
//! Launch arguments (`.kernway/launch.json`):
//! ```json
//! { "type": "shell", "request": "launch", "name": "Simulate deploy.sh",
//!   "program": "${workspaceFolder}/deploy.sh", "args": ["prod"],
//!   "target": "local",            // or "ssh:web-1", "docker:app"
//!   "cwd": "${workspaceFolder}", "env": { "STAGE": "prod" },
//!   "input": ["yes"],             // what `read` / `Read-Host` get
//!   "readCommands": ["mytool"],   // more read-only commands
//!   "stopOnEntry": true }
//! ```

use super::core::{Bp, Control, Event, FrameSnap, Inspect, Loc, Outcome, Resume, Setup, Val};
use super::target::{Place, Runner};
use super::{Dialect, ps, sh};
use studio_dap::server::{self, AdapterCtx, BackendSender, DebugAdapter};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Start the adapter on its own thread (see `dap::transport::InProcTransport`).
pub fn spawn(out: impl Fn(J) + Send + 'static, closed: impl FnOnce(String) + Send + 'static) -> Sender<J> {
    server::spawn::<ShellAdapter>(ShellAdapter::new, out, closed)
}

/// This adapter for a debug session: in-process ([`studio_dap::transport::AdapterSpec::Builtin`]).
pub fn spec() -> studio_dap::transport::AdapterSpec {
    studio_dap::transport::AdapterSpec::Builtin(studio_dap::transport::BuiltinAdapter { name: "built-in shell script simulator", spawn: |out, closed| spawn(out, closed) })
}

enum Cmd {
    Resume(Resume),
    Eval(String, Sender<Result<Val, String>>),
}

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

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(x, y)| x == y)
}

impl Control for ThreadControl {
    fn breakpoint(&mut self, loc: &Loc) -> Bp {
        let Some(p) = &loc.path else { return Bp::No };
        let map = self.bps.lock().unwrap();
        let Some(b) = map.iter().find(|(k, _)| same_file(k, p)).and_then(|(_, v)| v.iter().find(|b| b.line == loc.line)) else { return Bp::No };
        match (&b.log, &b.condition) {
            (Some(m), _) => Bp::Log(m.clone()),
            (None, Some(c)) => Bp::When(c.clone()),
            _ => Bp::Yes,
        }
    }

    fn pause(&mut self, reason: &str, view: &mut dyn Inspect) -> Resume {
        self.to_adapter.send(Msg::Paused { reason: reason.into(), frames: view.frames() });
        loop {
            match self.cmds.recv() {
                Ok(Cmd::Resume(r)) => return r,
                Ok(Cmd::Eval(e, reply)) => {
                    let _ = reply.send(view.evaluate(&e));
                    // `x=5` in the console changes state: refresh the views.
                    self.to_adapter.send(Msg::Paused { reason: "refresh".into(), frames: view.frames() });
                }
                Err(_) => return Resume::Stop,
            }
        }
    }

    fn event(&mut self, e: Event) {
        self.to_adapter.send(Msg::Event(Box::new(e)));
    }
}

enum Node {
    Scope(usize, usize),
    Value(Val),
}

pub struct ShellAdapter {
    backend: BackendSender<Msg>,
    args: J,
    cmds: Option<Sender<Cmd>>,
    bps: Bps,
    frames: Vec<FrameSnap>,
    nodes: Vec<Node>,
    paused: bool,
    started: std::time::Instant,
}

impl ShellAdapter {
    fn new(backend: BackendSender<Msg>) -> Self {
        Self { backend, args: J::Null, cmds: None, bps: Default::default(), frames: vec![], nodes: vec![], paused: false, started: std::time::Instant::now() }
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

    fn var_json(&mut self, name: &str, v: &Val) -> J {
        let r = match v {
            Val::Map(f) if !f.is_empty() => self.node(Node::Value(v.clone())),
            Val::List(l) if !l.is_empty() => self.node(Node::Value(v.clone())),
            _ => 0,
        };
        let mut j = json!({ "name": name, "value": v.display(), "type": v.type_name(), "variablesReference": r });
        if let Val::List(l) = v {
            j["indexedVariables"] = json!(l.len());
        }
        j
    }
}

/// The probe event the Events window lists and the editor shows by the line.
pub fn probe(e: &Event) -> Option<J> {
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let caller = |at: &Loc| json!({ "name": at.frame, "path": at.path.as_ref().map(|p| p.display().to_string()), "line": at.line });
    Some(match e {
        Event::Ran { at, command, output, code, place, note } => {
            let mut fields = json!({ "command": command, "exit code": code, "output": super::core::clip(output, 4000), "where": place, "access": "read-only (ran)" });
            if !note.is_empty() {
                fields["note"] = json!(note);
            }
            json!({ "kind": "cmd-run", "probe": "simulator", "thread": "simulation", "ts": ts, "caller": caller(at),
                    "message": format!("RAN {command} · exit {code}"), "fields": fields, "count": output.lines().count(), "code": code,
                    "first": output.lines().next().unwrap_or(""), "line": at.line, "path": at.path })
        }
        Event::Write { at, command, effect, place } => json!({
            "kind": "cmd-write", "probe": "simulator", "thread": "simulation", "ts": ts, "caller": caller(at),
            "message": format!("WOULD {effect} (not run) · {command}"),
            "fields": { "command": command, "effect": effect, "where": place, "access": "changes something — simulated, NOT run" },
            "line": at.line, "path": at.path }),
        Event::Skipped { at, what } => json!({ "kind": "sim-skip", "probe": "simulator", "thread": "simulation", "ts": ts, "caller": caller(at), "message": what, "fields": {}, "line": at.line, "path": at.path }),
        Event::Output { .. } => return None,
    })
}

/// Start the right interpreter for the script.
pub fn load(args: &J, control: Box<dyn Control>) -> Result<Box<dyn super::core::Script>, String> {
    let program = args["program"].as_str().unwrap_or("");
    let path = PathBuf::from(program);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{program}: {e}"))?;
    let place = Place::parse(args["target"].as_str().unwrap_or("local"))?;
    let mut runner = Runner::open(place)?;
    if let Some(p) = args["pwsh"].as_str() {
        runner.pwsh = p.to_string();
    }
    let (mut env, home_cwd) = runner.environment()?;
    if let Some(m) = args["env"].as_object() {
        for (k, v) in m {
            let v = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
            env.retain(|(n, _)| n != k);
            env.push((k.clone(), v));
        }
    }
    let cwd = match args["cwd"].as_str().filter(|c| !c.is_empty()) {
        Some(c) => c.to_string(),
        None if runner.is_local() => path.parent().map(|p| p.display().to_string()).unwrap_or(home_cwd),
        None => home_cwd,
    };
    let strings = |v: &J| -> Vec<String> { v.as_array().map(|a| a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect()).unwrap_or_default() };
    let input = match &args["input"] {
        J::String(s) => s.lines().map(str::to_string).collect(),
        v => strings(v),
    };
    let setup = Setup {
        path: path.clone(),
        args: strings(&args["args"]),
        runner,
        env,
        cwd,
        input,
        reads: strings(&args["readCommands"]),
        stop_on_entry: args["stopOnEntry"].as_bool().unwrap_or(true),
        control,
        text: text.clone(),
    };
    match Dialect::detect(args["shell"].as_str(), &path, &text) {
        Dialect::Sh => sh::engine::start(setup),
        Dialect::PowerShell => ps::engine::start(setup),
    }
}

/// `"simulate": false`: run the script for real under its own shell (bash
/// or PowerShell), stepping it.
fn real_run(args: &J, control: Box<dyn Control>, backend: BackendSender<Msg>) -> Outcome {
    let program = PathBuf::from(args["program"].as_str().unwrap_or(""));
    let text = std::fs::read_to_string(&program).unwrap_or_default();
    let powershell = Dialect::detect(args["shell"].as_str(), &program, &text) == Dialect::PowerShell;
    let strings = |v: &J| -> Vec<String> { v.as_array().map(|a| a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect()).unwrap_or_default() };
    let cwd = args["cwd"].as_str().filter(|c| !c.is_empty()).map(PathBuf::from).or_else(|| program.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| PathBuf::from("."));
    let env: Vec<(String, String)> = args["env"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect()).unwrap_or_default();
    let output = move |text, error| {
        backend.send(Msg::Event(Box::new(Event::Output { text, error })));
    };
    let (a, stop) = (strings(&args["args"]), args["stopOnEntry"].as_bool().unwrap_or(true));
    if powershell { super::real_ps::run(&program, &a, &cwd, &env, stop, control, output) } else { super::real::run(&program, &a, &cwd, &env, stop, control, output) }
}

impl DebugAdapter for ShellAdapter {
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
        if args["program"].as_str().unwrap_or("").is_empty() {
            bail!("\"program\" is required: the script to simulate");
        }
        self.args = args.clone();
        if args["simulate"].as_bool() == Some(false) {
            let program = PathBuf::from(args["program"].as_str().unwrap_or(""));
            let text = std::fs::read_to_string(&program).unwrap_or_default();
            let shell = if Dialect::detect(args["shell"].as_str(), &program, &text) == Dialect::PowerShell { "PowerShell" } else { "bash" };
            ctx.log(format!("Debug (runs for real): the script runs on this machine under {shell} — every command has its real effect."));
            return Ok(json!({}));
        }
        let place = Place::parse(args["target"].as_str().unwrap_or("local")).map_err(|e| anyhow!(e))?;
        ctx.log(format!("Simulation on {}: read-only commands run there; commands that change something are previewed, never run.", place.label()));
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
        std::thread::Builder::new()
            .name("shell-simulation".into())
            .spawn(move || {
                let control = ThreadControl { to_adapter: backend.clone(), cmds: rx, bps };
                if args["simulate"].as_bool() == Some(false) {
                    // Debug (runs for real): bash / pwsh itself runs the script.
                    let o = real_run(&args, Box::new(control), backend.clone());
                    backend.send(Msg::Done(o));
                    return;
                }
                match load(&args, Box::new(control)) {
                    Ok(mut s) => {
                        let o = s.run();
                        backend.send(Msg::Done(o));
                    }
                    Err(e) => {
                        backend.send(Msg::Failed(e));
                    }
                }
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
                let name = f.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let mut src = json!({ "name": name });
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
        let items: Vec<(String, Val)> = match self.nodes.get(r.wrapping_sub(1)) {
            Some(Node::Scope(f, s)) => self.frames.get(*f).and_then(|f| f.scopes.get(*s)).map(|s| s.1.clone()).unwrap_or_default(),
            Some(Node::Value(Val::Map(f))) => f.clone(),
            Some(Node::Value(Val::List(l))) => {
                let first = self.frames.first().map(|f| f.first_index).unwrap_or(0);
                l.iter().enumerate().map(|(i, v)| (format!("[{}]", i + first), v.clone())).collect()
            }
            _ => vec![],
        };
        let vars: Vec<J> = items.iter().skip(start).take(count).map(|(n, v)| self.var_json(n, v)).collect();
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
        tx.send(Cmd::Eval(expr, rtx)).map_err(|_| anyhow!("the simulation has ended"))?;
        let v = rrx.recv_timeout(Duration::from_secs(120)).map_err(|_| anyhow!("no answer from the simulation"))?.map_err(|e| anyhow!(e))?;
        let r = match &v {
            Val::Map(f) if !f.is_empty() => self.node(Node::Value(v.clone())),
            Val::List(l) if !l.is_empty() => self.node(Node::Value(v.clone())),
            _ => 0,
        };
        let shown = match &v {
            Val::Str(s) => s.clone(),
            v => v.display(),
        };
        Ok(json!({ "result": shown, "type": v.type_name(), "variablesReference": r }))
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
                self.paused = true;
                if reason == "refresh" {
                    ctx.event("invalidated", json!({ "areas": ["variables"], "threadId": 1 }));
                } else {
                    ctx.stopped(&reason, 1, None, &[]);
                }
                None
            }
            Msg::Event(e) => {
                if let Event::Output { text, error } = *e {
                    ctx.event("output", json!({ "category": if error { "stderr" } else { "stdout" }, "output": text }));
                } else if let Some(p) = probe(&e) {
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
                if self.args["simulate"].as_bool() == Some(false) {
                    ctx.log(format!("The script ended in {ms} ms — exit code {}.", o.exit_code));
                } else {
                    ctx.log(format!(
                        "Simulation finished in {ms} ms — exit code {}; {} read-only command(s) ran, {} command(s) that change something were NOT run.",
                        o.exit_code, o.ran, o.writes
                    ));
                }
                Some("finished".into())
            }
        }
    }
}
