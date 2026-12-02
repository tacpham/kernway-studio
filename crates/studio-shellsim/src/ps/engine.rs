//! The PowerShell interpreter: scopes and variables, statements,
//! expressions, functions and script blocks, errors (`try` / `catch` /
//! `throw`, terminating and non-terminating), and the debugger hooks.
//!
//! Commands (cmdlets, native programs, simulated writes) are in
//! [`super::cmds`]; properties and methods of values in [`super::members`].
//!
//! # Values
//! Values are [`Val`]s with value semantics: `$h.a = 1` updates the
//! variable `$h` in place, but a hashtable passed to a function is a copy
//! (PowerShell would share it). Script blocks and error records are maps
//! with a marker key (see [`super::value`]).

use super::ast::*;
use super::parse;
use super::regex::Regex;
use super::value::{self as v, collapse, error_message, items, to_str, truthy};
use crate::core::{Bp, Control, Event, FrameSnap, Inspect, Loc, Outcome, Resume, Script, Setup, Stepper, Val, expand_log};
use crate::target::Runner;
use crate::vfs::Vfs;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

/// Load a PowerShell script: parse it (errors carry the line), ready to run.
pub fn start(setup: Setup) -> Result<Box<dyn Script>, String> {
    let name = setup.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "script".into());
    let prog = parse::parse(&setup.text, 1).map_err(|e| format!("{name}: {e}"))?;
    Ok(Box::new(Ps::new(setup, prog)))
}

/// More statements than this in one run: an endless loop, most likely.
const MAX_STEPS: u64 = 2_000_000;
const MAX_DEPTH: usize = 300;

/// How a statement ended other than normally.
#[derive(Debug)]
pub(super) enum Flow {
    Break(Option<String>),
    Continue(Option<String>),
    Return,
    /// An error record; `true`: script-terminating (`throw`), else it ends
    /// only the statement (unless inside `try` or with `$ErrorActionPreference = 'Stop'`).
    Throw(Val, bool),
    Exit(i32),
    /// Stopped by the user or the step limit.
    Stop(String),
}

pub(super) type R<T> = Result<T, Flow>;

/// A command argument after evaluation.
#[derive(Clone, Debug)]
pub(super) enum EArg {
    Name(String, Option<Val>),
    Val(Val),
}

/// One frame of the call stack: the script, a function, a script block.
#[derive(Clone, Debug)]
pub(super) struct Frame {
    pub name: String,
    pub path: PathBuf,
    pub line: u32,
    /// Its variables: an index into `scopes`.
    pub scope: usize,
}

/// Where the error stream of the running command goes (`2>`, `2>&1`).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum ErrMode {
    Host,
    Null,
    Merge,
    File(String, bool),
}

pub struct Ps {
    pub(super) prog: Arc<Block>,
    pub(super) runner: Runner,
    pub(super) env: Vec<(String, String)>,
    /// `$env:` names the script read or set (the Environment scope).
    pub(super) env_seen: Vec<String>,
    pub(super) cwd: String,
    pub(super) dir_stack: Vec<String>,
    pub(super) input: VecDeque<String>,
    pub(super) reads: Vec<String>,
    pub(super) control: Option<Box<dyn Control>>,
    /// Events raised while paused (the control is lent to `pause`).
    pending: Vec<Event>,
    stepper: Stepper,
    pub(super) scopes: Vec<Vec<(String, Val)>>,
    pub(super) frames: Vec<Frame>,
    /// Call depth for stepping: functions, script blocks, cmdlet blocks.
    pub(super) depth: usize,
    pub(super) funcs: HashMap<String, Arc<FuncDef>>,
    pub(super) blocks: Vec<Arc<Block>>,
    /// Output collectors: function bodies, `$( )`, `@( )`; none = the host.
    pub(super) out: Vec<Vec<Val>>,
    pub(super) vfs: Vfs,
    pub(super) writes: usize,
    pub(super) ran: usize,
    /// `$?`.
    pub(super) ok: bool,
    pub(super) last_exit: Option<i64>,
    /// `$Error`, newest first.
    pub(super) errors: Vec<Val>,
    steps: u64,
    /// Evaluating for the debugger (console, conditions): no pauses.
    pub(super) quiet: bool,
    pub(super) try_depth: usize,
    pub(super) args: Vec<String>,
    pub(super) line: u32,
    pub(super) windows: bool,
    pub(super) err_mode: ErrMode,
    /// Errors of the running command sent to the output (`2>&1`).
    pub(super) merged: Vec<Val>,
    /// `-ErrorAction` of the running command.
    pub(super) ea: Option<String>,
    /// The object `Add-Member` changed (written back to its variable: values are copies).
    pub(super) member_added: Option<Val>,
    regex_cache: HashMap<(String, bool), Arc<Regex>>,
}

impl Ps {
    fn new(s: Setup, prog: Block) -> Ps {
        let windows = s.env.iter().any(|(k, v)| k.eq_ignore_ascii_case("OS") && v == "Windows_NT") || s.cwd.as_bytes().get(1) == Some(&b':');
        let frame = Frame { name: "<script>".into(), path: s.path.clone(), line: 1, scope: 0 };
        Ps {
            prog: Arc::new(prog),
            runner: s.runner,
            env: s.env,
            env_seen: vec![],
            cwd: s.cwd,
            dir_stack: vec![],
            input: s.input.into(),
            reads: s.reads,
            control: Some(s.control),
            pending: vec![],
            stepper: Stepper::new(s.stop_on_entry),
            scopes: vec![vec![]],
            frames: vec![frame],
            depth: 0,
            funcs: HashMap::new(),
            blocks: vec![],
            out: vec![],
            vfs: Vfs::default(),
            writes: 0,
            ran: 0,
            ok: true,
            last_exit: None,
            errors: vec![],
            steps: 0,
            quiet: false,
            try_depth: 0,
            args: s.args,
            line: 1,
            windows,
            err_mode: ErrMode::Host,
            merged: vec![],
            ea: None,
            member_added: None,
            regex_cache: HashMap::new(),
        }
    }

    // ---- events and output ----

    pub(super) fn event(&mut self, e: Event) {
        match self.control.as_mut() {
            Some(c) => c.event(e),
            None => self.pending.push(e),
        }
    }

    fn flush_pending(&mut self) {
        let p = std::mem::take(&mut self.pending);
        if let Some(c) = self.control.as_mut() {
            for e in p {
                c.event(e);
            }
        }
    }

    /// Text for the Debug console (`Write-Host`, output that reaches the host).
    pub(super) fn print(&mut self, text: String, error: bool) {
        self.event(Event::Output { text, error });
    }

    /// Values written to the success stream.
    pub(super) fn emit(&mut self, vals: Vec<Val>) {
        if vals.is_empty() {
            return;
        }
        match self.out.last_mut() {
            Some(top) => top.extend(vals),
            None => {
                let lines = v::host_lines(&vals);
                if !lines.is_empty() {
                    self.print(format!("{}\n", lines.join("\n")), false);
                }
            }
        }
    }

    pub(super) fn loc(&self) -> Loc {
        let f = self.frames.last().expect("a frame");
        Loc { path: Some(f.path.clone()), line: self.line, frame: f.name.clone() }
    }

    pub(super) fn place(&self) -> String {
        self.runner.place.label()
    }

    /// Run `f` with its own output collector; its output is returned.
    /// On an error the output so far goes on to the caller's stream.
    pub(super) fn collect(&mut self, f: impl FnOnce(&mut Self) -> R<()>) -> R<Vec<Val>> {
        self.out.push(vec![]);
        let r = f(self);
        let out = self.out.pop().unwrap_or_default();
        match r {
            Ok(()) => Ok(out),
            Err(e) => {
                self.emit(out);
                Err(e)
            }
        }
    }

    // ---- errors ----

    /// An error record for `msg` (`ty`: the .NET exception type name).
    pub(super) fn error_record(&self, msg: &str, ty: &str) -> Val {
        let f = self.frames.last().expect("a frame");
        let stack = self.frames.iter().rev().map(|f| format!("at {}, {}: line {}", f.name, f.path.display(), f.line)).collect::<Vec<_>>().join("\n");
        let id = ty.rsplit('.').next().unwrap_or(ty).to_string();
        Val::Map(vec![
            ("Exception".into(), Val::Map(vec![("Message".into(), Val::Str(msg.into())), ("TypeName".into(), Val::Str(ty.into()))])),
            ("CategoryInfo".into(), Val::Str(format!("NotSpecified: ({id})"))),
            ("FullyQualifiedErrorId".into(), Val::Str(id)),
            ("InvocationInfo".into(), Val::Map(vec![("ScriptLineNumber".into(), Val::Int(self.line as i64)), ("ScriptName".into(), Val::Str(f.path.display().to_string()))])),
            ("ScriptStackTrace".into(), Val::Str(stack)),
            ("TargetObject".into(), Val::Null),
            (v::ERROR_KEY.into(), Val::Bool(true)),
        ])
    }

    /// A runtime error (ends the statement).
    pub(super) fn rt(&self, msg: impl Into<String>) -> Flow {
        Flow::Throw(self.error_record(&msg.into(), "System.Management.Automation.RuntimeException"), false)
    }

    pub(super) fn rt_typed(&self, msg: impl Into<String>, ty: &str) -> Flow {
        Flow::Throw(self.error_record(&msg.into(), ty), false)
    }

    pub(super) fn pref(&mut self, name: &str, default: &str) -> String {
        match self.lookup(name) {
            Some(v) => to_str(&v).to_ascii_lowercase(),
            None => default.to_string(),
        }
    }

    fn eap_stop(&mut self) -> bool {
        self.pref("ErrorActionPreference", "continue") == "stop"
    }

    /// A non-terminating error of a command (`Write-Error`, a missing
    /// path…): shown, added to `$Error`; with `-ErrorAction Stop` /
    /// `$ErrorActionPreference = 'Stop'` it becomes an exception.
    pub(super) fn soft_error(&mut self, msg: &str, ty: &str) -> R<()> {
        let rec = self.error_record(msg, ty);
        let action = match &self.ea {
            Some(a) => a.to_ascii_lowercase(),
            None => self.pref("ErrorActionPreference", "continue"),
        };
        self.ok = false;
        match action.as_str() {
            "stop" => return Err(Flow::Throw(rec, false)),
            "ignore" => return Ok(()),
            "silentlycontinue" => {}
            _ => match self.err_mode.clone() {
                ErrMode::Host => self.print(format!("{msg}\n"), true),
                ErrMode::Null => {}
                ErrMode::Merge => self.merged.push(rec.clone()),
                ErrMode::File(p, append) => self.write_err_file(&p, msg, append),
            },
        }
        self.errors.insert(0, rec);
        Ok(())
    }

    /// An error that ended a statement outside `try`: shown, and the script goes on.
    fn report(&mut self, rec: Val) {
        let msg = error_message(&rec);
        self.ok = false;
        self.print(format!("{msg}\n"), true);
        self.errors.insert(0, rec);
    }

    // ---- variables ----

    /// A variable in the scopes, innermost first (PowerShell's dynamic scoping).
    pub(super) fn lookup(&self, name: &str) -> Option<Val> {
        for s in self.scopes.iter().rev() {
            if let Some((_, v)) = s.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                return Some(v.clone());
            }
        }
        None
    }

    pub(super) fn set_local(&mut self, name: &str, val: Val) {
        let s = self.scopes.last_mut().expect("a scope");
        match s.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some(e) => e.1 = val,
            None => s.push((name.to_string(), val)),
        }
    }

    pub(super) fn set_script(&mut self, name: &str, val: Val) {
        let s = &mut self.scopes[0];
        match s.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            Some(e) => e.1 = val,
            None => s.push((name.to_string(), val)),
        }
    }

    pub(super) fn env_get(&self, name: &str) -> Option<String> {
        self.env.iter().find(|(k, _)| k == name).or_else(|| self.env.iter().find(|(k, _)| k.eq_ignore_ascii_case(name))).map(|(_, v)| v.clone())
    }

    pub(super) fn env_set(&mut self, name: &str, val: Option<String>) {
        self.seen_env(name);
        self.env.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        if let Some(v) = val {
            self.env.push((name.to_string(), v));
        }
    }

    pub(super) fn seen_env(&mut self, name: &str) {
        if !self.env_seen.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            self.env_seen.push(name.to_string());
        }
    }

    pub(super) fn home(&self) -> String {
        self.env_get("HOME").or_else(|| self.env_get("USERPROFILE")).unwrap_or_else(|| "/".into())
    }

    fn script_dir(&self) -> String {
        let p = &self.frames.last().expect("a frame").path;
        p.parent().map(|d| d.display().to_string()).unwrap_or_default()
    }

    pub(super) fn get_var(&mut self, r: &VarRef) -> Val {
        let name = r.name.as_str();
        match r.scope.as_str() {
            "env" => {
                self.seen_env(name);
                return self.env_get(name).map(Val::Str).unwrap_or(Val::Null);
            }
            "script" | "global" => {
                return self.scopes[0].iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone()).unwrap_or(Val::Null);
            }
            _ => {}
        }
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "null" => return Val::Null,
            "true" => return Val::Bool(true),
            "false" => return Val::Bool(false),
            "?" => return Val::Bool(self.ok),
            "lastexitcode" => return self.last_exit.map(Val::Int).unwrap_or(Val::Null),
            "pwd" => return Val::Str(self.cwd.clone()),
            "home" => return Val::Str(self.home()),
            "psscriptroot" => return Val::Str(self.script_dir()),
            "pscommandpath" => return Val::Str(self.frames.last().map(|f| f.path.display().to_string()).unwrap_or_default()),
            "error" => return Val::List(self.errors.clone()),
            "pid" => return Val::Int(std::process::id() as i64),
            "iswindows" => return Val::Bool(self.windows),
            "islinux" => return Val::Bool(!self.windows && !(self.runner.is_local() && cfg!(target_os = "macos"))),
            "ismacos" => return Val::Bool(!self.windows && self.runner.is_local() && cfg!(target_os = "macos")),
            "iscoreclr" => return Val::Bool(true),
            "psitem" => return self.lookup("_").unwrap_or(Val::Null),
            "host" => return Val::Map(vec![("Name".into(), Val::Str("kernway simulator".into())), ("Version".into(), Val::Str("7.4".into()))]),
            "psversiontable" => return Val::Map(vec![("PSVersion".into(), Val::Str("7.4.0".into())), ("PSEdition".into(), Val::Str("Core".into()))]),
            "myinvocation" => {
                let f = self.frames.last().expect("a frame");
                let p = f.path.display().to_string();
                let n = f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                return Val::Map(vec![
                    ("MyCommand".into(), Val::Map(vec![("Name".into(), Val::Str(n)), ("Path".into(), Val::Str(p.clone())), ("Definition".into(), Val::Str(p.clone()))])),
                    ("ScriptName".into(), Val::Str(p)),
                    ("PSScriptRoot".into(), Val::Str(self.script_dir())),
                    ("ScriptLineNumber".into(), Val::Int(self.line as i64)),
                ]);
            }
            _ => {}
        }
        if let Some(v) = self.lookup(name) {
            return v;
        }
        match lower.as_str() {
            "erroractionpreference" | "warningpreference" | "progresspreference" => Val::Str("Continue".into()),
            "verbosepreference" | "debugpreference" | "informationpreference" => Val::Str("SilentlyContinue".into()),
            "confirmpreference" => Val::Str("High".into()),
            "ofs" => Val::Str(" ".into()),
            _ => Val::Null,
        }
    }

    pub(super) fn set_var(&mut self, r: &VarRef, val: Val) {
        let name = r.name.as_str();
        match r.scope.as_str() {
            "env" => {
                let s = match &val {
                    Val::Null => None,
                    v => Some(to_str(v)),
                };
                self.env_set(name, s.filter(|s| !s.is_empty()));
                return;
            }
            "script" | "global" => {
                self.set_script(name, val);
                return;
            }
            "using" => return,
            _ => {}
        }
        match name.to_ascii_lowercase().as_str() {
            "null" | "?" | "true" | "false" => {}
            "lastexitcode" => self.last_exit = Some(v::to_int(&val).unwrap_or(0)),
            "psitem" => self.set_local("_", val),
            _ => self.set_local(name, val),
        }
    }

    // ---- script blocks ----

    /// A script block as a value (`$sb = { … }`).
    pub(super) fn block_val(&mut self, b: &Arc<Block>) -> Val {
        let id = match self.blocks.iter().position(|x| Arc::ptr_eq(x, b)) {
            Some(i) => i,
            None => {
                self.blocks.push(b.clone());
                self.blocks.len() - 1
            }
        };
        Val::Map(vec![("ScriptBlock".into(), Val::Str(b.text.trim().to_string())), (v::BLOCK_KEY.into(), Val::Int(id as i64))])
    }

    pub(super) fn get_block(&self, val: &Val) -> Option<Arc<Block>> {
        v::is_block(val).and_then(|i| self.blocks.get(i).cloned())
    }

    /// Run a block of a cmdlet (`ForEach-Object { }`, `Where-Object { }`,
    /// `.ForEach({ })`) in the current scope with `$_` set.
    pub(super) fn run_here(&mut self, b: &Arc<Block>, item: Option<Val>, args: Vec<Val>) -> R<Vec<Val>> {
        let old = self.scopes.last().and_then(|s| s.iter().find(|(n, _)| n == "_").map(|(_, v)| v.clone()));
        if let Some(it) = item {
            self.set_local("_", it);
        }
        if !b.params.is_empty() {
            let eargs = args.into_iter().map(EArg::Val).collect();
            if let Err(e) = self.bind_params(&b.params, eargs) {
                self.restore_dollar(old);
                return Err(e);
            }
        }
        self.depth += 1;
        let r = self.collect(|s| match s.exec_block(&b.body) {
            Err(Flow::Return) => Ok(()),
            r => r,
        });
        self.depth -= 1;
        self.restore_dollar(old);
        r
    }

    fn restore_dollar(&mut self, old: Option<Val>) {
        match old {
            Some(v) => self.set_local("_", v),
            None => {
                if let Some(s) = self.scopes.last_mut() {
                    s.retain(|(n, _)| n != "_");
                }
            }
        }
    }

    /// Call a function, a script block (`& { }`) or a script file in a new
    /// scope (or the caller's, for `.` dot-sourcing).
    pub(super) fn call(&mut self, name: &str, body: &Arc<Block>, args: Vec<EArg>, input: Option<Vec<Val>>, dot: bool, path: Option<PathBuf>) -> R<Vec<Val>> {
        if self.frames.len() > MAX_DEPTH {
            return Err(self.rt("The script failed due to call depth overflow."));
        }
        if !dot {
            self.scopes.push(vec![]);
        }
        let scope = self.scopes.len() - 1;
        let path = path.unwrap_or_else(|| self.frames.last().expect("a frame").path.clone());
        let caller_line = self.line;
        self.frames.push(Frame { name: name.to_string(), path, line: body.line, scope });
        self.depth += 1;
        let r = self.collect(|s| match s.run_bound(body, args, input) {
            Err(Flow::Return) => Ok(()),
            r => r,
        });
        self.depth -= 1;
        self.frames.pop();
        if !dot {
            self.scopes.pop();
        }
        self.line = caller_line;
        r
    }

    fn run_bound(&mut self, body: &Arc<Block>, args: Vec<EArg>, input: Option<Vec<Val>>) -> R<()> {
        let extra = self.bind_params(&body.params, args)?;
        self.set_local("args", Val::List(extra));
        match &body.named {
            None => {
                if let Some(i) = &input {
                    self.set_local("input", Val::List(i.clone()));
                    if let Some(p) = body.params.iter().find(|p| p.from_pipeline)
                        && self.scopes.last().and_then(|s| s.iter().find(|(n, _)| n.eq_ignore_ascii_case(&p.name))).is_some_and(|(_, v)| *v == Val::Null)
                    {
                        let val = collapse(i.clone());
                        self.set_local(&p.name, val);
                    }
                }
                self.exec_block(&body.body)
            }
            Some(n) => {
                self.exec_block(&n.begin)?;
                match input {
                    Some(items) if !n.process.is_empty() => {
                        let pipe_param = body.params.iter().find(|p| p.from_pipeline).map(|p| (p.name.clone(), p.ty.clone()));
                        for it in items {
                            if let Some((pn, ty)) = &pipe_param {
                                let val = match ty {
                                    Some(t) => self.cast(t, it.clone())?,
                                    None => it.clone(),
                                };
                                self.set_local(pn, val);
                            }
                            self.set_local("_", it);
                            match self.exec_block(&n.process) {
                                Ok(()) | Err(Flow::Return) => {}
                                Err(e) => return Err(e),
                            }
                        }
                    }
                    _ => match self.exec_block(&n.process) {
                        Ok(()) | Err(Flow::Return) => {}
                        Err(e) => return Err(e),
                    },
                }
                self.exec_block(&n.end)
            }
        }
    }

    /// Bind arguments to `param(...)`; returns what is left (`$args`).
    pub(super) fn bind_params(&mut self, params: &[Param], args: Vec<EArg>) -> R<Vec<Val>> {
        let mut bound: Vec<Option<Val>> = vec![None; params.len()];
        let mut extra = vec![];
        let mut positional = vec![];
        let mut it = args.into_iter().peekable();
        while let Some(a) = it.next() {
            match a {
                EArg::Name(n, val) => {
                    let k = params.iter().position(|p| p.name.eq_ignore_ascii_case(&n)).or_else(|| {
                        let hits: Vec<usize> = params.iter().enumerate().filter(|(_, p)| p.name.to_ascii_lowercase().starts_with(&n.to_ascii_lowercase())).map(|(k, _)| k).collect();
                        if hits.len() == 1 { Some(hits[0]) } else { None }
                    });
                    match k {
                        Some(k) if params[k].is_switch() => bound[k] = Some(Val::Bool(val.map(|v| truthy(&v)).unwrap_or(true))),
                        Some(k) => {
                            let val = match val {
                                Some(v) => v,
                                None => match it.next_if(|a| matches!(a, EArg::Val(_))) {
                                    Some(EArg::Val(v)) => v,
                                    _ => return Err(self.rt_typed(format!("Missing an argument for parameter '{}'. Specify a parameter of type '{}' and try again.", params[k].name, params[k].ty.clone().unwrap_or("object".into())), "System.Management.Automation.ParameterBindingException")),
                                },
                            };
                            bound[k] = Some(val);
                        }
                        None => {
                            extra.push(Val::Str(format!("-{n}")));
                            if let Some(v) = val {
                                extra.push(v);
                            }
                        }
                    }
                }
                EArg::Val(v) => positional.push(v),
            }
        }
        let mut order: Vec<usize> = (0..params.len()).filter(|k| !params[*k].is_switch()).collect();
        order.sort_by_key(|k| params[*k].position.unwrap_or(1000 + *k));
        let mut pos = positional.into_iter();
        for k in order {
            if bound[k].is_none()
                && let Some(v) = pos.next()
            {
                bound[k] = Some(v);
            }
        }
        extra.extend(pos);
        for (k, p) in params.iter().enumerate() {
            let val = match bound[k].take() {
                Some(v) => v,
                None => {
                    if let Some(d) = &p.default {
                        self.eval(d)?
                    } else if p.mandatory {
                        return Err(self.rt_typed(format!("Cannot process command because of one or more missing mandatory parameters: {}.", p.name), "System.Management.Automation.ParameterBindingException"));
                    } else if p.is_switch() {
                        Val::Bool(false)
                    } else {
                        match p.ty.as_deref().map(v::norm_type).as_deref() {
                            Some("int") | Some("long") => Val::Int(0),
                            Some("double") => Val::Num(0.0),
                            Some("string") => Val::Str(String::new()),
                            Some("bool") => Val::Bool(false),
                            _ => Val::Null,
                        }
                    }
                }
            };
            let val = match &p.ty {
                Some(t) if val != Val::Null => match self.cast(t, val) {
                    Ok(v) => v,
                    Err(Flow::Throw(rec, _)) => {
                        let msg = format!("Cannot process argument transformation on parameter '{}'. {}", p.name, error_message(&rec));
                        return Err(self.rt_typed(msg, "System.Management.Automation.ParameterBindingException"));
                    }
                    Err(e) => return Err(e),
                },
                _ => val,
            };
            self.set_local(&p.name, val);
        }
        Ok(extra)
    }

    // ---- the debugger ----

    /// Before each statement: breakpoints, logpoints, stepping.
    pub(super) fn before(&mut self, line: u32) -> R<()> {
        self.line = line;
        if let Some(f) = self.frames.last_mut() {
            f.line = line;
        }
        if self.quiet {
            return Ok(());
        }
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err(Flow::Stop(format!("stopped after {MAX_STEPS} statements (an endless loop?)")));
        }
        let loc = self.loc();
        let bp = self.control.as_mut().map(|c| c.breakpoint(&loc)).unwrap_or(Bp::No);
        let hit = match bp {
            Bp::No => false,
            Bp::Yes => true,
            // A condition that cannot be evaluated pauses (better than silently skipping).
            Bp::When(c) => self.eval_console(&c).map(|v| truthy(&v)).unwrap_or(true),
            Bp::Log(m) => {
                let text = expand_log(&m, |e| match self.eval_console(e) {
                    Ok(v) => to_str(&v),
                    Err(e) => format!("<{e}>"),
                });
                self.print(format!("{text}\n"), false);
                false
            }
        };
        let depth = self.depth;
        if let Some(reason) = self.stepper.reason(&loc, depth, hit) {
            let Some(mut control) = self.control.take() else { return Ok(()) };
            let r = control.pause(reason, self);
            self.control = Some(control);
            self.flush_pending();
            self.stepper.resumed(r, depth);
            if r == Resume::Stop {
                return Err(Flow::Stop("stopped by the user".into()));
            }
        }
        Ok(())
    }

    /// The debug console / conditions / logpoints: run `src` in the current
    /// scope without pausing; writes stay simulated.
    pub(super) fn eval_console(&mut self, src: &str) -> Result<Val, String> {
        let block = parse::parse(src, self.line)?;
        let (quiet, line, errors) = (self.quiet, self.line, self.errors.len());
        self.quiet = true;
        self.try_depth += 1;
        // A command's error is the console's answer, not stderr output.
        let mode = std::mem::replace(&mut self.err_mode, ErrMode::Null);
        self.out.push(vec![]);
        let r = self.exec_block(&block.body);
        let out = self.out.pop().unwrap_or_default();
        self.err_mode = mode;
        self.try_depth -= 1;
        self.quiet = quiet;
        if r.is_ok() && out.is_empty() && self.errors.len() > errors {
            return Err(error_message(&self.errors[0]));
        }
        self.line = line;
        if let Some(f) = self.frames.last_mut() {
            f.line = line;
        }
        match r {
            Ok(()) if !out.is_empty() => Ok(collapse(out)),
            Ok(()) => match block.body.last().map(|s| &s.kind) {
                Some(S::Assign { target, .. }) => self.eval(target).map_err(|f| flow_text(&f)),
                _ => Ok(Val::Null),
            },
            Err(f) => Err(flow_text(&f)),
        }
    }

    fn scope_vars(&self, k: usize) -> Vec<(String, Val)> {
        self.scopes.get(k).cloned().unwrap_or_default()
    }

    // ---- statements ----

    pub(super) fn exec_block(&mut self, stmts: &[Stmt]) -> R<()> {
        for s in stmts {
            self.exec(s)?;
        }
        Ok(())
    }

    pub(super) fn exec(&mut self, st: &Stmt) -> R<()> {
        self.before(st.line)?;
        match self.exec_inner(st) {
            Err(Flow::Throw(e, false)) if self.try_depth == 0 && !self.eap_stop() => {
                self.report(e);
                Ok(())
            }
            r => r,
        }
    }

    fn exec_inner(&mut self, st: &Stmt) -> R<()> {
        match &st.kind {
            S::Pipe(p, chain) => {
                let out = self.pipeline(p)?;
                self.emit(out);
                for (and, p) in chain {
                    if self.ok == *and {
                        let out = self.pipeline(p)?;
                        self.emit(out);
                    }
                }
                Ok(())
            }
            S::Assign { target, op, value } => self.assign_stmt(target, *op, value),
            S::If { arms, otherwise } => {
                for (c, body) in arms {
                    if truthy(&self.cond(c)?) {
                        return self.exec_block(body);
                    }
                }
                if let Some(b) = otherwise {
                    self.exec_block(b)?;
                }
                Ok(())
            }
            S::Switch { mode, case_sensitive, subject, cases, default, label } => self.switch(*mode, *case_sensitive, subject, cases, default.as_deref(), label),
            S::Foreach { label, var, iter, body } => {
                let list = items(self.cond(iter)?);
                for (k, item) in list.into_iter().enumerate() {
                    if k > 0 {
                        self.before(st.line)?;
                    }
                    self.set_local(var, item);
                    match self.exec_block(body) {
                        Ok(()) => {}
                        Err(Flow::Break(l)) if label_ok(&l, label) => break,
                        Err(Flow::Continue(l)) if label_ok(&l, label) => continue,
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }
            S::For { label, init, cond, step, body } => {
                if let Some(i) = init {
                    self.exec_inner(i)?;
                }
                let mut first = true;
                loop {
                    if !first {
                        self.before(st.line)?;
                    }
                    first = false;
                    if let Some(c) = cond
                        && !truthy(&self.cond(c)?)
                    {
                        break;
                    }
                    match self.exec_block(body) {
                        Ok(()) => {}
                        Err(Flow::Break(l)) if label_ok(&l, label) => break,
                        Err(Flow::Continue(l)) if label_ok(&l, label) => {}
                        Err(e) => return Err(e),
                    }
                    if let Some(s) = step {
                        self.exec_inner(s)?;
                    }
                }
                Ok(())
            }
            S::While { label, cond, body } => {
                let mut first = true;
                loop {
                    if !first {
                        self.before(st.line)?;
                    }
                    first = false;
                    if !truthy(&self.cond(cond)?) {
                        break;
                    }
                    match self.exec_block(body) {
                        Ok(()) => {}
                        Err(Flow::Break(l)) if label_ok(&l, label) => break,
                        Err(Flow::Continue(l)) if label_ok(&l, label) => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }
            S::Do { label, body, cond, until } => {
                loop {
                    match self.exec_block(body) {
                        Ok(()) => {}
                        Err(Flow::Break(l)) if label_ok(&l, label) => break,
                        Err(Flow::Continue(l)) if label_ok(&l, label) => {}
                        Err(e) => return Err(e),
                    }
                    let c = truthy(&self.cond(cond)?);
                    if c == *until {
                        break;
                    }
                    self.before(st.line)?;
                }
                Ok(())
            }
            S::Function(f) => {
                self.funcs.insert(f.name.to_ascii_lowercase(), f.clone());
                Ok(())
            }
            S::Return(p) => {
                if let Some(p) = p {
                    let out = self.pipeline(p)?;
                    self.emit(out);
                }
                Err(Flow::Return)
            }
            S::Break(l) => Err(Flow::Break(l.clone())),
            S::Continue(l) => Err(Flow::Continue(l.clone())),
            S::Throw(p) => {
                let val = match p {
                    Some(p) => self.cond(p)?,
                    None => self.lookup("_").filter(v::is_error).unwrap_or(Val::Str("ScriptHalted".into())),
                };
                let rec = if v::is_error(&val) {
                    val
                } else if let Val::Map(m) = &val
                    && v::field(m, "TypeName").is_some()
                {
                    // `throw [System.IO.IOException]::new("…")`
                    let msg = v::field(m, "Message").map(to_str).unwrap_or_default();
                    let ty = v::field(m, "TypeName").map(to_str).unwrap_or_default();
                    self.error_record(&msg, &ty)
                } else {
                    self.error_record(&to_str(&val), "System.Management.Automation.RuntimeException")
                };
                Err(Flow::Throw(rec, true))
            }
            S::Exit(p) => {
                let code = match p {
                    Some(p) => {
                        let v = self.cond(p)?;
                        v::to_int(&v).unwrap_or(0) as i32
                    }
                    None => 0,
                };
                Err(Flow::Exit(code))
            }
            S::Try { body, catches, finally } => {
                self.try_depth += 1;
                let r = self.exec_block(body);
                self.try_depth -= 1;
                let r = match r {
                    Err(Flow::Throw(err, _)) => match catches.iter().find(|(types, _)| catch_matches(types, &err)) {
                        Some((_, cbody)) => {
                            self.errors.insert(0, err.clone());
                            let old = self.scopes.last().and_then(|s| s.iter().find(|(n, _)| n == "_").map(|(_, v)| v.clone()));
                            self.set_local("_", err);
                            let r = self.exec_block(cbody);
                            self.restore_dollar(old);
                            r
                        }
                        None => Err(Flow::Throw(err, true)),
                    },
                    r => r,
                };
                if let Some(f) = finally {
                    // Stop by the user is not caught; the finally block still runs otherwise.
                    if !matches!(r, Err(Flow::Stop(_))) {
                        self.exec_block(f)?;
                    }
                }
                r
            }
            S::Nop => Ok(()),
        }
    }

    fn switch(&mut self, mode: SwitchMode, cs: bool, subject: &Pipeline, cases: &[(Expr, Vec<Stmt>)], default: Option<&[Stmt]>, label: &Option<String>) -> R<()> {
        let subj = self.cond(subject)?;
        let values = match subj {
            Val::List(l) => l,
            v => vec![v],
        };
        'values: for value in values {
            let mut matched = false;
            for (pat, body) in cases {
                let hit = if let Expr::ScriptBlock(b) = pat {
                    let out = self.run_here(b, Some(value.clone()), vec![])?;
                    truthy(&collapse(out))
                } else {
                    let p = self.eval(pat)?;
                    match mode {
                        SwitchMode::Exact => v::equals(&value, &p, cs),
                        SwitchMode::Wildcard => v::like(&to_str(&value), &to_str(&p), cs),
                        SwitchMode::Regex => self.match_set(&to_str(&value), &to_str(&p), cs)?,
                    }
                };
                if hit {
                    matched = true;
                    match self.switch_body(body, &value) {
                        Ok(()) => {}
                        Err(Flow::Break(l)) if label_ok(&l, label) => break 'values,
                        Err(Flow::Continue(l)) if label_ok(&l, label) => continue 'values,
                        Err(e) => return Err(e),
                    }
                }
            }
            if !matched && let Some(d) = default {
                match self.switch_body(d, &value) {
                    Ok(()) => {}
                    Err(Flow::Break(l)) if label_ok(&l, label) => break 'values,
                    Err(Flow::Continue(l)) if label_ok(&l, label) => continue 'values,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    fn switch_body(&mut self, body: &[Stmt], value: &Val) -> R<()> {
        let old = self.scopes.last().and_then(|s| s.iter().find(|(n, _)| n == "_").map(|(_, v)| v.clone()));
        self.set_local("_", value.clone());
        let r = self.exec_block(body);
        self.restore_dollar(old);
        r
    }

    /// A pipeline's value where a value is needed (conditions, `foreach (… in …)`).
    pub(super) fn cond(&mut self, p: &Pipeline) -> R<Val> {
        if let [Elem::Expr(e, r)] = p.elems.as_slice()
            && r.is_empty()
        {
            return self.eval(e);
        }
        Ok(collapse(self.pipeline(p)?))
    }

    /// The value of a statement used as a value (`$x = …`, `( … )`).
    pub(super) fn stmt_value(&mut self, st: &Stmt) -> R<Val> {
        match &st.kind {
            S::Pipe(p, chain) if chain.is_empty() => self.cond(p),
            S::Assign { target, .. } => {
                self.exec_inner(st)?;
                self.eval(target)
            }
            _ => {
                let out = self.collect(|s| s.exec_inner(st))?;
                Ok(collapse(out))
            }
        }
    }

    pub(super) fn pipeline(&mut self, p: &Pipeline) -> R<Vec<Val>> {
        let mut stream: Option<Vec<Val>> = None;
        let mut prev_var: Option<&VarRef> = None;
        for el in &p.elems {
            let input = stream.take();
            let out = match el {
                Elem::Expr(e, redirs) => {
                    let out = match e {
                        // `$i++` and `[void]…` as statements print nothing.
                        Expr::IncDec { .. } => {
                            self.eval(e)?;
                            vec![]
                        }
                        Expr::Cast(t, _) if t == "void" => {
                            self.eval(e)?;
                            vec![]
                        }
                        e => items_keep_null(self.eval(e)?),
                    };
                    self.ok = true;
                    self.redirect_out(out, redirs)?
                }
                Elem::Cmd(c) => {
                    self.member_added = None;
                    let out = self.command(c, input)?;
                    // `$o | Add-Member …` changes `$o`.
                    if let (Some(r), Some(obj)) = (prev_var, self.member_added.take()) {
                        self.set_var(r, obj);
                    }
                    out
                }
            };
            prev_var = match el {
                Elem::Expr(Expr::Var(r), redirs) if redirs.is_empty() => Some(r),
                _ => None,
            };
            stream = Some(out);
        }
        Ok(stream.unwrap_or_default())
    }

    fn assign_stmt(&mut self, target: &Expr, op: AssignOp, value: &Stmt) -> R<()> {
        let rhs = self.stmt_value(value)?;
        let plain = strip_cast(target);
        let new = match op {
            AssignOp::Set => rhs,
            AssignOp::Coalesce => {
                if self.eval(plain)? != Val::Null {
                    return Ok(());
                }
                rhs
            }
            _ => {
                let cur = self.eval(plain)?;
                let r = match op {
                    AssignOp::Add => v::add(&cur, &rhs),
                    AssignOp::Sub => v::arith(&cur, &rhs, '-'),
                    AssignOp::Mul => v::arith(&cur, &rhs, '*'),
                    AssignOp::Div => v::arith(&cur, &rhs, '/'),
                    _ => v::arith(&cur, &rhs, '%'),
                };
                r.map_err(|e| self.rt(e))?
            }
        };
        self.ok = true;
        self.assign(target, new)
    }

    /// Store into an assignable expression: `$x`, `$a.b.c`, `$a[1]`, `$h['k']`, `$a, $b`.
    pub(super) fn assign(&mut self, target: &Expr, val: Val) -> R<()> {
        match target {
            Expr::Var(r) => {
                self.set_var(r, val);
                Ok(())
            }
            Expr::Cast(t, inner) => {
                let val = self.cast(t, val)?;
                self.assign(inner, val)
            }
            Expr::Array(targets) => {
                let vals = match val {
                    Val::List(l) => l,
                    v => vec![v],
                };
                for (k, t) in targets.iter().enumerate() {
                    let x = if k + 1 == targets.len() && vals.len() > targets.len() { Val::List(vals[k..].to_vec()) } else { vals.get(k).cloned().unwrap_or(Val::Null) };
                    self.assign(t, x)?;
                }
                Ok(())
            }
            Expr::Member { target: t, name, stat: false } => {
                let n = to_str(&self.eval(name)?);
                let mut cur = self.eval(t)?;
                match &mut cur {
                    Val::Map(m) => v::set_field(m, &n, val),
                    _ => return Err(self.rt(format!("The property '{n}' cannot be found on this object. Verify that the property exists and can be set."))),
                }
                self.assign(t, cur)
            }
            Expr::Index(t, ix) => {
                let i = self.eval(ix)?;
                let mut cur = self.eval(t)?;
                match &mut cur {
                    Val::List(l) => {
                        let k = v::to_int(&i).map_err(|e| self.rt(e))?;
                        let n = l.len() as i64;
                        let idx = if k < 0 { n + k } else { k };
                        if idx < 0 || idx >= n {
                            return Err(self.rt("Index was outside the bounds of the array."));
                        }
                        l[idx as usize] = val;
                    }
                    Val::Map(m) => v::set_field(m, &to_str(&i), val),
                    Val::Null => return Err(self.rt("Cannot index into a null array.")),
                    _ => return Err(self.rt("Unable to index into an object of this type.")),
                }
                self.assign(t, cur)
            }
            _ => Err(self.rt("The assignment expression is not valid.")),
        }
    }

    // ---- expressions ----

    pub(super) fn eval(&mut self, e: &Expr) -> R<Val> {
        Ok(match e {
            Expr::Const(v) => v.clone(),
            Expr::Var(r) => self.get_var(r),
            Expr::Str(parts) => Val::Str(self.expand(parts)?),
            Expr::Array(xs) => {
                let mut l = Vec::with_capacity(xs.len());
                for x in xs {
                    l.push(self.eval(x)?);
                }
                Val::List(l)
            }
            Expr::ArraySub(stmts) => Val::List(self.collect(|s| s.exec_block(stmts))?),
            Expr::SubExpr(stmts) => collapse(self.collect(|s| s.exec_block(stmts))?),
            Expr::Paren(st) => self.stmt_value(st)?,
            Expr::Hash(entries) => {
                let mut m: Vec<(String, Val)> = vec![];
                for (k, x) in entries {
                    let key = to_str(&self.eval(k)?);
                    if m.iter().any(|(n, _)| n.eq_ignore_ascii_case(&key)) {
                        return Err(self.rt(format!("Duplicate keys '{key}' are not allowed in hash literals.")));
                    }
                    let val = self.stmt_value(x)?;
                    m.push((key, val));
                }
                Val::Map(m)
            }
            Expr::ScriptBlock(b) => self.block_val(b),
            Expr::Unary(op, x) => {
                let val = self.eval(x)?;
                match op {
                    Un::Not => Val::Bool(!truthy(&val)),
                    Un::Neg => match v::to_num(&val).map_err(|e| self.rt(e))? {
                        Val::Int(i) => Val::Int(-i),
                        Val::Num(n) => Val::Num(-n),
                        o => o,
                    },
                    Un::Plus => v::to_num(&val).map_err(|e| self.rt(e))?,
                    Un::BNot => Val::Int(!v::to_int(&val).map_err(|e| self.rt(e))?),
                    Un::Split => Val::List(items(val).iter().flat_map(|x| to_str(x).split_whitespace().map(|s| Val::Str(s.into())).collect::<Vec<_>>()).collect()),
                    Un::Join => Val::Str(items(val).iter().map(to_str).collect()),
                    Un::Comma => Val::List(vec![val]),
                }
            }
            Expr::Binary(op, l, r) => self.binary(op, l, r)?,
            Expr::Cast(t, x) => {
                let val = self.eval(x)?;
                self.cast(t, val)?
            }
            Expr::Type(t) => Val::Str(t.clone()),
            Expr::Member { target, name, stat } => {
                let n = to_str(&self.eval(name)?);
                if *stat {
                    let Expr::Type(t) = target.as_ref() else { return Err(self.rt("A static member needs a type: [Type]::Member")) };
                    return self.static_member(t, &n);
                }
                let tv = self.eval(target)?;
                self.member(&tv, &n)?
            }
            Expr::Call { target, name, args, stat } => {
                let mut av = Vec::with_capacity(args.len());
                for a in args {
                    av.push(self.eval(a)?);
                }
                if *stat {
                    let Expr::Type(t) = target.as_ref() else { return Err(self.rt("A static method needs a type: [Type]::Method()")) };
                    return self.static_call(t, name, av);
                }
                self.method(target, name, av)?
            }
            Expr::Index(t, ix) => {
                let tv = self.eval(t)?;
                let iv = self.eval(ix)?;
                self.index(&tv, &iv)?
            }
            Expr::Range(a, b) => {
                let (x, y) = (self.eval(a)?, self.eval(b)?);
                // 'a'..'e' (PowerShell 7)
                if let (Val::Str(p), Val::Str(q)) = (&x, &y)
                    && p.chars().count() == 1
                    && q.chars().count() == 1
                    && v::parse_num(p).is_none()
                {
                    let (p, q) = (p.chars().next().unwrap() as u32, q.chars().next().unwrap() as u32);
                    let r: Vec<u32> = if p <= q { (p..=q).collect() } else { (q..=p).rev().collect() };
                    return Ok(Val::List(r.into_iter().filter_map(char::from_u32).map(|c| Val::Str(c.to_string())).collect()));
                }
                let p = v::to_int(&x).map_err(|e| self.rt(e))?;
                let q = v::to_int(&y).map_err(|e| self.rt(e))?;
                if (p - q).abs() > 10_000_000 {
                    return Err(self.rt("The range is too large for the simulator (more than 10,000,000 items)."));
                }
                Val::List(if p <= q { (p..=q).map(Val::Int).collect() } else { (q..=p).rev().map(Val::Int).collect() })
            }
            Expr::IncDec { target, delta, post } => {
                let old = self.eval(target)?;
                let new = v::arith(&old, &Val::Int(*delta), '+').map_err(|e| self.rt(e))?;
                self.assign(target, new.clone())?;
                if *post {
                    if old == Val::Null { Val::Int(0) } else { old }
                } else {
                    new
                }
            }
        })
    }

    /// A `"…"` string's text.
    pub(super) fn expand(&mut self, parts: &[StrPart]) -> R<String> {
        let mut s = String::new();
        for p in parts {
            match p {
                StrPart::Lit(t) => s.push_str(t),
                StrPart::Var(r) => {
                    let val = self.get_var(r);
                    s.push_str(&to_str(&val));
                }
                StrPart::Sub(stmts) => {
                    let out = self.collect(|x| x.exec_block(stmts))?;
                    s.push_str(&to_str(&collapse(out)));
                }
            }
        }
        Ok(s)
    }

    pub(super) fn cast(&mut self, t: &str, val: Val) -> R<Val> {
        let n = v::norm_type(t);
        match n.as_str() {
            "scriptblock" => {
                let src = to_str(&val);
                let b = parse::parse(&src, self.line).map_err(|e| self.rt(e))?;
                Ok(self.block_val(&Arc::new(b)))
            }
            "xml" => Err(self.rt("[xml] is not supported by the simulator")),
            _ => v::cast(t, val).map_err(|e| self.rt_typed(e, "System.Management.Automation.PSInvalidCastException")),
        }
    }

    fn binary(&mut self, op: &Bin, l: &Expr, r: &Expr) -> R<Val> {
        match op {
            Bin::And => {
                let a = truthy(&self.eval(l)?);
                return Ok(Val::Bool(a && truthy(&self.eval(r)?)));
            }
            Bin::Or => {
                let a = truthy(&self.eval(l)?);
                return Ok(Val::Bool(a || truthy(&self.eval(r)?)));
            }
            Bin::Coalesce => {
                let a = self.eval(l)?;
                return if a == Val::Null { self.eval(r) } else { Ok(a) };
            }
            Bin::Cmp(name, _) if matches!(name.as_str(), "is" | "isnot" | "as") => {
                let a = self.eval(l)?;
                let t = match r {
                    Expr::Type(t) => t.clone(),
                    e => to_str(&self.eval(e)?).trim_matches(['[', ']']).to_ascii_lowercase(),
                };
                return Ok(match name.as_str() {
                    "is" => Val::Bool(v::is_type(&a, &t)),
                    "isnot" => Val::Bool(!v::is_type(&a, &t)),
                    _ => self.cast(&t, a).unwrap_or(Val::Null),
                });
            }
            _ => {}
        }
        let a = self.eval(l)?;
        let b = self.eval(r)?;
        let int = |s: &Self, x: &Val| v::to_int(x).map_err(|e| s.rt(e));
        Ok(match op {
            Bin::Xor => Val::Bool(truthy(&a) != truthy(&b)),
            Bin::Add => v::add(&a, &b).map_err(|e| self.rt(e))?,
            Bin::Sub => v::arith(&a, &b, '-').map_err(|e| self.rt(e))?,
            Bin::Mul => v::arith(&a, &b, '*').map_err(|e| self.rt(e))?,
            Bin::Div => v::arith(&a, &b, '/').map_err(|e| self.rt_typed(e, "System.DivideByZeroException"))?,
            Bin::Rem => v::arith(&a, &b, '%').map_err(|e| self.rt_typed(e, "System.DivideByZeroException"))?,
            Bin::BAnd => Val::Int(int(self, &a)? & int(self, &b)?),
            Bin::BOr => Val::Int(int(self, &a)? | int(self, &b)?),
            Bin::BXor => Val::Int(int(self, &a)? ^ int(self, &b)?),
            Bin::Shl => Val::Int(int(self, &a)?.wrapping_shl(int(self, &b)? as u32)),
            Bin::Shr => Val::Int(int(self, &a)?.wrapping_shr(int(self, &b)? as u32)),
            Bin::Format => {
                let args = match b {
                    Val::List(l) => l,
                    v => vec![v],
                };
                Val::Str(v::format(&to_str(&a), &args).map_err(|e| self.rt(e))?)
            }
            Bin::Cmp(name, cs) => self.compare_op(name, *cs, a, b)?,
            _ => Val::Null,
        })
    }

    pub(super) fn regex(&mut self, pat: &str, cs: bool) -> R<Arc<Regex>> {
        let key = (pat.to_string(), cs);
        if let Some(r) = self.regex_cache.get(&key) {
            return Ok(r.clone());
        }
        let r = Arc::new(Regex::new(pat, !cs).map_err(|e| self.rt_typed(format!("Invalid regular expression pattern: {pat}. {e}"), "System.ArgumentException"))?);
        if self.regex_cache.len() > 500 {
            self.regex_cache.clear();
        }
        self.regex_cache.insert(key, r.clone());
        Ok(r)
    }

    /// `-match` on one string; sets `$Matches` when it matches.
    pub(super) fn match_set(&mut self, s: &str, pat: &str, cs: bool) -> R<bool> {
        let re = self.regex(pat, cs)?;
        match re.find(s) {
            Some(f) => {
                let mut m: Vec<(String, Val)> = vec![];
                let named: Vec<(String, usize)> = re.names().to_vec();
                for (g, text) in f.groups.iter().enumerate().rev() {
                    let Some(t) = text else { continue };
                    let key = named.iter().find(|(_, k)| *k == g).map(|(n, _)| n.clone()).unwrap_or_else(|| g.to_string());
                    m.push((key, Val::Str(t.clone())));
                }
                self.set_local("Matches", Val::Map(m));
                Ok(true)
            }
            None => Ok(false),
        }
    }

    fn scalar_cmp(&mut self, name: &str, cs: bool, a: &Val, b: &Val, set_matches: bool) -> R<bool> {
        use std::cmp::Ordering::*;
        Ok(match name {
            "eq" => v::equals(a, b, cs),
            "ne" => !v::equals(a, b, cs),
            "gt" | "ge" | "lt" | "le" => match v::compare(a, b, cs) {
                Some(o) => match name {
                    "gt" => o == Greater,
                    "ge" => o != Less,
                    "lt" => o == Less,
                    _ => o != Greater,
                },
                None => return Err(self.rt(format!("Cannot compare \"{}\" to \"{}\".", to_str(a), to_str(b)))),
            },
            "like" => v::like(&to_str(a), &to_str(b), cs),
            "notlike" => !v::like(&to_str(a), &to_str(b), cs),
            "match" | "notmatch" => {
                let hit = if set_matches {
                    self.match_set(&to_str(a), &to_str(b), cs)?
                } else {
                    let re = self.regex(&to_str(b), cs)?;
                    re.is_match(&to_str(a))
                };
                hit == (name == "match")
            }
            _ => false,
        })
    }

    pub(super) fn compare_op(&mut self, name: &str, cs: bool, a: Val, b: Val) -> R<Val> {
        Ok(match name {
            "eq" | "ne" | "gt" | "ge" | "lt" | "le" | "like" | "notlike" | "match" | "notmatch" => match a {
                Val::List(l) => {
                    let mut keep = vec![];
                    for x in l {
                        if self.scalar_cmp(name, cs, &x, &b, false)? {
                            keep.push(x);
                        }
                    }
                    Val::List(keep)
                }
                a => Val::Bool(self.scalar_cmp(name, cs, &a, &b, true)?),
            },
            "contains" | "notcontains" => {
                let hit = items_keep_null(a).iter().any(|x| v::equals(x, &b, cs));
                Val::Bool(hit == (name == "contains"))
            }
            "in" | "notin" => {
                let hit = items_keep_null(b).iter().any(|x| v::equals(x, &a, cs));
                Val::Bool(hit == (name == "in"))
            }
            "replace" => {
                let (pat, rep) = match b {
                    Val::List(l) => (l.first().map(to_str).unwrap_or_default(), l.get(1).map(to_str).unwrap_or_default()),
                    v => (to_str(&v), String::new()),
                };
                let re = self.regex(&pat, cs)?;
                match a {
                    Val::List(l) => Val::List(l.iter().map(|x| Val::Str(re.replace(&to_str(x), &rep))).collect()),
                    a => Val::Str(re.replace(&to_str(&a), &rep)),
                }
            }
            "split" => {
                let (pat, max) = match b {
                    Val::List(l) => (l.first().map(to_str).unwrap_or_default(), l.get(1).and_then(|m| v::to_int(m).ok()).unwrap_or(0)),
                    v => (to_str(&v), 0),
                };
                let re = self.regex(&pat, cs)?;
                Val::List(items(a).iter().flat_map(|x| re.split(&to_str(x), max.max(0) as usize)).map(Val::Str).collect())
            }
            "join" => Val::Str(items(a).iter().map(to_str).collect::<Vec<_>>().join(&to_str(&b))),
            _ => return Err(self.rt(format!("the operator -{name} is not supported by the simulator"))),
        })
    }

    // ---- running ----

    fn script_args(&self) -> Vec<EArg> {
        self.args
            .iter()
            .map(|a| {
                if let Some(rest) = a.strip_prefix('-')
                    && rest.chars().next().is_some_and(|c| c.is_alphabetic())
                {
                    return match rest.split_once(':') {
                        Some((n, val)) => EArg::Name(n.to_string(), Some(Val::Str(val.to_string()))),
                        None => EArg::Name(rest.to_string(), None),
                    };
                }
                EArg::Val(v::parse_num(a).filter(|_| !a.trim().is_empty()).unwrap_or_else(|| Val::Str(a.clone())))
            })
            .collect()
    }

    fn run_script(&mut self) -> R<()> {
        let prog = self.prog.clone();
        let args = self.script_args();
        let extra = self.bind_params(&prog.params, args)?;
        self.set_local("args", Val::List(extra));
        match &prog.named {
            None => self.exec_block(&prog.body),
            Some(n) => {
                self.exec_block(&n.begin)?;
                self.exec_block(&n.process)?;
                self.exec_block(&n.end)
            }
        }
    }
}

/// `$x` keeps `$null` as an item (a bare `$null` statement writes it),
/// arrays unroll.
pub(super) fn items_keep_null(v: Val) -> Vec<Val> {
    match v {
        Val::List(l) => l,
        v => vec![v],
    }
}

fn strip_cast(e: &Expr) -> &Expr {
    match e {
        Expr::Cast(_, inner) => strip_cast(inner),
        e => e,
    }
}

fn label_ok(l: &Option<String>, mine: &Option<String>) -> bool {
    match l {
        None => true,
        Some(l) => mine.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(l)),
    }
}

/// Does `catch [T1], [T2]` catch this error?
fn catch_matches(types: &[String], err: &Val) -> bool {
    if types.is_empty() {
        return true;
    }
    let ety = match err {
        Val::Map(m) => match v::field(m, "Exception") {
            Some(Val::Map(ex)) => v::field(ex, "TypeName").map(to_str).unwrap_or_default(),
            _ => String::new(),
        },
        _ => String::new(),
    }
    .to_ascii_lowercase();
    let last = |s: &str| s.rsplit('.').next().unwrap_or(s).to_string();
    types.iter().any(|t| {
        let t = t.trim_start_matches("system.").to_ascii_lowercase();
        matches!(t.as_str(), "exception" | "systemexception" | "management.automation.runtimeexception" | "runtimeexception")
            || last(&ety) == last(&t)
            || (t == "io.ioexception" && ety.starts_with("system.io."))
    })
}

fn flow_text(f: &Flow) -> String {
    match f {
        Flow::Throw(e, _) => error_message(e),
        Flow::Stop(m) => m.clone(),
        Flow::Exit(c) => format!("exit {c}"),
        Flow::Return => "return".into(),
        Flow::Break(_) => "break".into(),
        Flow::Continue(_) => "continue".into(),
    }
}

impl Inspect for Ps {
    fn frames(&self) -> Vec<FrameSnap> {
        let env: Vec<(String, Val)> = self.env_seen.iter().map(|n| (n.clone(), self.env_get(n).map(Val::Str).unwrap_or(Val::Null))).collect();
        let files: Vec<(String, Val)> = self.vfs.summary().into_iter().map(|(p, w)| (p, Val::Str(w))).collect();
        self.frames
            .iter()
            .rev()
            .map(|f| {
                let mut scopes = vec![];
                if f.scope != 0 {
                    scopes.push(("Local".to_string(), self.scope_vars(f.scope)));
                }
                scopes.push(("Script".to_string(), self.scope_vars(0)));
                if !env.is_empty() {
                    scopes.push(("Environment".to_string(), env.clone()));
                }
                if !files.is_empty() {
                    scopes.push(("Simulated files".to_string(), files.clone()));
                }
                FrameSnap { name: f.name.clone(), path: Some(f.path.clone()), line: f.line, scopes, first_index: 0 }
            })
            .collect()
    }

    fn evaluate(&mut self, expr: &str) -> Result<Val, String> {
        self.eval_console(expr)
    }
}

impl Script for Ps {
    fn run(&mut self) -> Outcome {
        let r = self.run_script();
        let (exit_code, error) = match r {
            Ok(()) | Err(Flow::Return) | Err(Flow::Break(_)) | Err(Flow::Continue(_)) => (self.last_exit.unwrap_or(0) as i32, None),
            Err(Flow::Exit(n)) => (n, None),
            Err(Flow::Throw(e, _)) => {
                let line = match &e {
                    Val::Map(m) => match v::field(m, "InvocationInfo") {
                        Some(Val::Map(i)) => v::field(i, "ScriptLineNumber").map(to_str).unwrap_or_default(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                (1, Some(format!("{} (line {line})", error_message(&e))))
            }
            Err(Flow::Stop(m)) => (1, Some(m)),
        };
        self.flush_pending();
        Outcome { exit_code, error, writes: self.writes, ran: self.ran }
    }
}
