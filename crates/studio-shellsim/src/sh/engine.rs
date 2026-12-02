//! The sh / bash interpreter of the simulator.
//!
//! Runs the tree from [`super::parse`] statement by statement, pausing for
//! the debugger before each one. Builtins, expansions, functions and control
//! flow run here; external commands go through [`crate::classify`]:
//! read-only ones run on the target, the others are reported and not run,
//! and their effect on files is kept in the simulated file system.

use super::arith;
use super::ast::*;
use super::glob;
use super::parse;
use crate::classify::{self, Kind};
use crate::core::{Bp, Control, Event, FrameSnap, Inspect, Loc, Outcome, Resume, Script, Setup, Stepper, Val, clip, expand_log};
use crate::target::{Runner, quote};
use crate::vfs::{Entry, Vfs, absolute};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

pub fn start(setup: Setup) -> Result<Box<dyn Script>, String> {
    let tree = parse::parse(&setup.text)?;
    Ok(Box::new(Sh::new(setup, tree)))
}

// ------------------------------------------------------------------ state

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Str(String),
    /// Indexed array (sparse).
    Arr(BTreeMap<i64, String>),
    /// Associative array, in insertion order.
    Assoc(Vec<(String, String)>),
}

#[derive(Clone, Debug)]
struct Var {
    val: Value,
    exported: bool,
    readonly: bool,
    integer: bool,
}

impl Var {
    fn str(s: String) -> Var {
        Var { val: Value::Str(s), exported: false, readonly: false, integer: false }
    }
}

/// A function call, a sourced file, or the script itself.
struct Frame {
    name: String,
    path: PathBuf,
    line: u32,
    args: Vec<String>,
    /// `local` names, with what they shadowed (restored on return).
    saved: Vec<(String, Option<Var>)>,
}

/// How a statement ended other than normally.
#[derive(Debug)]
enum Flow {
    Break(usize),
    Continue(usize),
    Return(i32),
    Exit(i32),
    /// The debugger stopped the run.
    Stop,
    /// A fatal error (`set -u`, `${x:?}`, a syntax error in `eval`…).
    Fatal(String),
}

type R = Result<i32, Flow>;

/// What commands read on stdin.
struct InBuf {
    data: String,
    pos: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum ErrTo {
    Console,
    Discard,
    Out,
}

/// Fields being built by word expansion: (char, glob-active).
type Field = Vec<(char, bool)>;

struct NoControl;
impl Control for NoControl {
    fn breakpoint(&mut self, _: &Loc) -> Bp {
        Bp::No
    }
    fn pause(&mut self, _: &str, _: &mut dyn Inspect) -> Resume {
        Resume::Continue
    }
    fn event(&mut self, _: Event) {}
}

pub struct Sh {
    tree: Arc<Vec<Cmd>>,
    vars: HashMap<String, Var>,
    /// Names the script set (shown under "Script").
    touched: BTreeSet<String>,
    env0: HashMap<String, String>,
    funcs: HashMap<String, Arc<Cmd>>,
    frames: Vec<Frame>,
    status: i32,
    /// While a bare assignment's values expand: the status `$?` reads (the
    /// previous command's), as `status` already counts the assignment's own.
    status_before: Option<i32>,
    /// A zsh script (`#!…zsh`, `.zsh`): arrays count from 1, `$a` is all of
    /// them and `${#a}` their number — the rest follows bash's rules.
    zsh: bool,
    cwd: String,
    dirs: Vec<String>,
    vfs: Vfs,
    runner: Runner,
    input: std::collections::VecDeque<String>,
    reads: Vec<String>,
    control: Box<dyn Control>,
    stepper: Stepper,
    /// Output capture buffers ($(…), pipelines, redirections); empty: the console.
    out: Vec<String>,
    err_to: Vec<ErrTo>,
    stdin: Vec<InBuf>,
    /// > 0 inside `if` / `while` conditions, `&&` / `||` left sides, `!`.
    cond: usize,
    errexit: bool,
    nounset: bool,
    xtrace: bool,
    pipefail: bool,
    traps: HashMap<String, String>,
    /// `[[ x == p ]]`: the patterns of the right sides, by token index.
    pats: HashMap<usize, Vec<(char, bool)>>,
    line: u32,
    ran: usize,
    writes: usize,
    started: std::time::Instant,
    random: u64,
}

impl Sh {
    fn new(s: Setup, tree: Vec<Cmd>) -> Sh {
        let zsh = s.path.extension().is_some_and(|e| e == "zsh") || s.text.lines().next().is_some_and(|l| l.starts_with("#!") && l.contains("zsh"));
        let mut vars = HashMap::new();
        let mut env0 = HashMap::new();
        for (k, v) in &s.env {
            vars.insert(k.clone(), Var { val: Value::Str(v.clone()), exported: true, readonly: false, integer: false });
            env0.insert(k.clone(), v.clone());
        }
        vars.insert("PWD".into(), Var { val: Value::Str(s.cwd.clone()), exported: true, readonly: false, integer: false });
        vars.entry("IFS".into()).or_insert_with(|| Var::str(" \t\n".into()));
        let name = s.path.display().to_string();
        vars.insert("0".into(), Var::str(name));
        Sh {
            tree: Arc::new(tree),
            vars,
            touched: BTreeSet::new(),
            env0,
            funcs: HashMap::new(),
            frames: vec![Frame { name: "main".into(), path: s.path.clone(), line: 1, args: s.args, saved: vec![] }],
            status: 0,
            status_before: None,
            zsh,
            cwd: s.cwd,
            dirs: vec![],
            vfs: Vfs::default(),
            runner: s.runner,
            input: s.input.into(),
            reads: s.reads,
            control: s.control,
            stepper: Stepper::new(s.stop_on_entry),
            out: vec![],
            err_to: vec![],
            stdin: vec![],
            cond: 0,
            errexit: false,
            nounset: false,
            xtrace: false,
            pipefail: false,
            traps: HashMap::new(),
            pats: HashMap::new(),
            line: 1,
            ran: 0,
            writes: 0,
            started: std::time::Instant::now(),
            random: 0x2545_F491_4F6C_DD1D,
        }
    }

    fn loc(&self, line: u32) -> Loc {
        let f = self.frames.last().expect("frame");
        Loc { path: Some(f.path.clone()), line, frame: f.name.clone() }
    }

    fn place(&self) -> String {
        self.runner.place.label()
    }

    fn event(&mut self, e: Event) {
        self.control.event(e);
    }

    // ---------------------------------------------------------------- output

    fn write_out(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        match self.out.last_mut() {
            Some(b) => b.push_str(s),
            None => self.control.event(Event::Output { text: s.to_string(), error: false }),
        }
    }

    fn write_err(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        match self.err_to.last().copied().unwrap_or(ErrTo::Console) {
            ErrTo::Discard => {}
            ErrTo::Out => self.write_out(s),
            ErrTo::Console => self.control.event(Event::Output { text: s.to_string(), error: true }),
        }
    }

    fn error(&mut self, msg: &str) {
        let name = self.frames[0].path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let m = format!("{name}: line {}: {msg}\n", self.line);
        self.write_err(&m);
    }

    /// Run `f` with its output captured.
    fn capture(&mut self, f: impl FnOnce(&mut Self) -> R) -> (String, R) {
        self.out.push(String::new());
        let r = f(self);
        let s = self.out.pop().unwrap_or_default();
        (s, r)
    }

    // ---------------------------------------------------------------- variables

    fn get(&self, name: &str) -> Option<String> {
        match self.vars.get(name)?.val {
            Value::Str(ref s) => Some(s.clone()),
            Value::Arr(ref a) => a.get(&0).cloned(),
            Value::Assoc(ref a) => a.iter().find(|(k, _)| k == "0").map(|(_, v)| v.clone()),
        }
    }

    /// `$name`, the special parameters included.
    fn param(&mut self, name: &str) -> Result<Option<String>, Flow> {
        let args = &self.frames.last().expect("frame").args;
        Ok(match name {
            "?" => Some(self.status_before.unwrap_or(self.status).to_string()),
            "#" => Some(args.len().to_string()),
            "@" | "*" => Some(args.join(" ")),
            "$" => Some("4242".into()),
            "!" => Some("4243".into()),
            "-" => Some(format!("{}{}{}h", if self.errexit { "e" } else { "" }, if self.nounset { "u" } else { "" }, if self.xtrace { "x" } else { "" })),
            "LINENO" => Some(self.line.to_string()),
            "SECONDS" => Some(self.started.elapsed().as_secs().to_string()),
            "RANDOM" => {
                self.random ^= self.random << 13;
                self.random ^= self.random >> 7;
                self.random ^= self.random << 17;
                Some((self.random % 32768).to_string())
            }
            "FUNCNAME" => Some(self.frames.last().expect("frame").name.clone()),
            "BASH_SOURCE" => Some(self.frames.last().expect("frame").path.display().to_string()),
            n if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && n != "0" => {
                let i: usize = n.parse().unwrap_or(0);
                args.get(i - 1).cloned()
            }
            n => self.get(n),
        })
    }

    fn set_var(&mut self, name: &str, v: String) -> Result<(), Flow> {
        if self.vars.get(name).is_some_and(|x| x.readonly) {
            self.error(&format!("{name}: readonly variable"));
            return Err(Flow::Fatal(format!("{name}: readonly variable")));
        }
        let v = if self.vars.get(name).is_some_and(|x| x.integer) { self.arith(&v)?.to_string() } else { v };
        self.touched.insert(name.to_string());
        if name == "PWD" {
            self.cwd = v.clone();
        }
        match self.vars.get_mut(name) {
            Some(var) => match &mut var.val {
                Value::Arr(a) => {
                    a.insert(0, v);
                }
                val => *val = Value::Str(v),
            },
            None => {
                self.vars.insert(name.to_string(), Var::str(v));
            }
        }
        Ok(())
    }

    fn arith(&mut self, e: &str) -> Result<i64, Flow> {
        struct V<'a>(&'a mut Sh, usize);
        impl arith::Vars for V<'_> {
            fn get(&mut self, n: &str) -> Result<i64, String> {
                let s = self.0.param(n).map_err(|_| "error".to_string())?.unwrap_or_default();
                let s = s.trim().to_string();
                if s.is_empty() {
                    return Ok(0);
                }
                if let Ok(v) = s.parse::<i64>() {
                    return Ok(v);
                }
                // A variable holding an expression is evaluated too (bash).
                if self.1 > 20 {
                    return Err(format!("{n}: expression recursion level exceeded"));
                }
                self.1 += 1;
                let r = arith::eval(&s, self);
                self.1 -= 1;
                r
            }
            fn set(&mut self, n: &str, v: i64) {
                let _ = self.0.set_var(n, v.to_string());
            }
            fn get_elem(&mut self, n: &str, i: i64) -> Result<i64, String> {
                let s = match self.0.vars.get(n).map(|x| &x.val) {
                    Some(Value::Arr(a)) => a.get(&self.0.slot(i)).cloned(),
                    Some(Value::Assoc(a)) => a.iter().find(|(k, _)| *k == i.to_string()).map(|(_, v)| v.clone()),
                    Some(Value::Str(s)) if i == 0 => Some(s.clone()),
                    _ => None,
                }
                .unwrap_or_default();
                let s = s.trim();
                if s.is_empty() { Ok(0) } else { s.parse::<i64>().or_else(|_| arith::eval(s, self)) }
            }
            fn set_elem(&mut self, n: &str, i: i64, v: i64) {
                let _ = self.0.set_element(n, &i.to_string(), v.to_string(), false);
            }
        }
        match arith::eval(e, &mut V(self, 0)) {
            Ok(v) => Ok(v),
            Err(m) => {
                self.error(&m);
                Err(Flow::Fatal(m))
            }
        }
    }

    // ---------------------------------------------------------------- the debugger

    fn hook(&mut self, line: u32) -> Result<(), Flow> {
        self.line = line;
        if let Some(f) = self.frames.last_mut() {
            f.line = line;
        }
        let loc = self.loc(line);
        let depth = self.frames.len() - 1;
        let hit = match self.control.breakpoint(&loc) {
            Bp::No => false,
            Bp::Yes => true,
            Bp::When(c) => self.condition(&c),
            Bp::Log(m) => {
                let text = expand_log(&m, |e| self.expand_text(e));
                self.event(Event::Output { text: format!("{text}\n"), error: false });
                false
            }
        };
        if let Some(reason) = self.stepper.reason(&loc, depth, hit) {
            let mut c = std::mem::replace(&mut self.control, Box::new(NoControl));
            let r = c.pause(reason, self);
            self.control = c;
            self.stepper.resumed(r, depth);
            if r == Resume::Stop {
                return Err(Flow::Stop);
            }
        }
        Ok(())
    }

    /// A breakpoint condition: a test (`[ … ]`, `(( … ))`, `[[ … ]]`) or the
    /// inside of a `[[ … ]]` (`$i -gt 3`).
    fn condition(&mut self, c: &str) -> bool {
        let t = c.trim();
        let code = if t.starts_with('[') || t.starts_with("((") || t.starts_with("test ") { t.to_string() } else { format!("[[ {t} ]]") };
        let saved = self.status;
        let ok = matches!(self.run_text(&code, true), Ok(0));
        self.status = saved;
        ok
    }

    /// `{expr}` of a logpoint: `$x`, `${a[@]}`… expanded (`x` alone means `$x`).
    fn expand_text(&mut self, e: &str) -> String {
        let t = e.trim();
        let t = if t.starts_with('$') { t.to_string() } else { format!("${t}") };
        match parse::parse_word_text(&t, self.line, true) {
            Ok(w) => self.word_str(&w).unwrap_or_default(),
            Err(e) => e,
        }
    }

    /// Run code without the debugger (conditions, traps); output dropped when `quiet`.
    fn run_text(&mut self, code: &str, quiet: bool) -> R {
        let tree = parse::parse(code).map_err(Flow::Fatal)?;
        let saved_stepper = std::mem::replace(&mut self.stepper, Stepper::new(false));
        let saved_control = if quiet { Some(std::mem::replace(&mut self.control, Box::new(NoControl))) } else { None };
        if quiet {
            self.out.push(String::new());
            self.err_to.push(ErrTo::Discard);
        }
        let saved_cond = self.cond;
        if quiet {
            self.cond += 1;
        }
        let r = self.list_no_hook(&tree);
        self.cond = saved_cond;
        if quiet {
            self.err_to.pop();
            self.out.pop();
        }
        if let Some(c) = saved_control {
            self.control = c;
        }
        self.stepper = saved_stepper;
        r
    }

    // ---------------------------------------------------------------- statements

    fn list(&mut self, cmds: &[Cmd]) -> R {
        let mut st = 0;
        for c in cmds {
            self.hook(c.line())?;
            st = self.cmd(c)?;
        }
        Ok(st)
    }

    fn list_no_hook(&mut self, cmds: &[Cmd]) -> R {
        let mut st = 0;
        for c in cmds {
            st = self.cmd(c)?;
        }
        Ok(st)
    }

    /// After a command: `$?`, the ERR trap and `set -e`.
    fn after(&mut self, st: i32) -> R {
        self.status = st;
        if st != 0 && self.cond == 0 {
            if let Some(t) = self.traps.get("ERR").cloned() {
                let _ = self.run_text(&t, false);
                self.status = st;
            }
            if self.errexit {
                return Err(Flow::Exit(st));
            }
        }
        Ok(st)
    }

    /// Run `f` with the loop's break / continue handled: Ok(true) = break.
    fn loop_step(&mut self, r: R, st: &mut i32) -> Result<bool, Flow> {
        match r {
            Ok(x) => {
                *st = x;
                Ok(false)
            }
            Err(Flow::Break(n)) => {
                if n > 1 {
                    return Err(Flow::Break(n - 1));
                }
                Ok(true)
            }
            Err(Flow::Continue(n)) => {
                if n > 1 {
                    return Err(Flow::Continue(n - 1));
                }
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    fn cmd(&mut self, c: &Cmd) -> R {
        match c {
            Cmd::Simple { .. } => {
                let st = self.simple(c, None)?;
                self.after(st)
            }
            Cmd::Pipeline { negate, cmds, .. } => {
                if *negate {
                    self.cond += 1;
                }
                let r = self.pipeline(cmds);
                if *negate {
                    self.cond -= 1;
                }
                let st = r?;
                if *negate {
                    let st = (st == 0) as i32;
                    self.status = st;
                    return Ok(st);
                }
                self.after(st)
            }
            Cmd::AndOr { first, rest, .. } => {
                self.cond += 1;
                let r = self.cmd(first);
                self.cond -= 1;
                let mut st = r?;
                for (k, (and, c)) in rest.iter().enumerate() {
                    if (*and && st != 0) || (!*and && st == 0) {
                        continue;
                    }
                    let last = k == rest.len() - 1;
                    if !last {
                        self.cond += 1;
                    }
                    let r = self.cmd(c);
                    if !last {
                        self.cond -= 1;
                    }
                    st = r?;
                }
                self.status = st;
                Ok(st)
            }
            Cmd::If { branches, otherwise, redirs, .. } => self.with_redirs(redirs, |s| {
                for (cond, body) in branches {
                    s.cond += 1;
                    let r = s.list(cond);
                    s.cond -= 1;
                    if r? == 0 {
                        return s.list(body);
                    }
                }
                match otherwise {
                    Some(b) => s.list(b),
                    None => Ok(0),
                }
            }),
            Cmd::While { until, cond, body, redirs, .. } => self.with_redirs(redirs, |s| {
                let mut st = 0;
                loop {
                    s.cond += 1;
                    let r = s.list(cond);
                    s.cond -= 1;
                    let ok = r? == 0;
                    if ok == *until {
                        break;
                    }
                    let r = s.list(body);
                    if s.loop_step(r, &mut st)? {
                        break;
                    }
                }
                Ok(st)
            }),
            Cmd::For { line, var, items, body, redirs } => self.with_redirs(redirs, |s| {
                let items = match items {
                    Some(w) => s.words(w)?,
                    None => s.frames.last().expect("frame").args.clone(),
                };
                let mut st = 0;
                for (k, it) in items.into_iter().enumerate() {
                    if k > 0 {
                        s.hook(*line)?;
                    }
                    s.set_var(var, it)?;
                    let r = s.list(body);
                    if s.loop_step(r, &mut st)? {
                        break;
                    }
                }
                Ok(st)
            }),
            Cmd::ForArith { line, init, cond, step, body, redirs } => self.with_redirs(redirs, |s| {
                let e = s.expand_arith_text(init)?;
                s.arith(&e)?;
                let mut st = 0;
                let mut first = true;
                loop {
                    if !first {
                        s.hook(*line)?;
                    }
                    first = false;
                    let c = s.expand_arith_text(cond)?;
                    if !c.trim().is_empty() && s.arith(&c)? == 0 {
                        break;
                    }
                    let r = s.list(body);
                    if s.loop_step(r, &mut st)? {
                        break;
                    }
                    let e = s.expand_arith_text(step)?;
                    s.arith(&e)?;
                }
                Ok(st)
            }),
            Cmd::Case { word, arms, redirs, .. } => self.with_redirs(redirs, |s| {
                let w = s.word_str(word)?;
                let mut go_on = false;
                for (pats, body, next) in arms {
                    let mut hit = go_on;
                    if !hit {
                        for p in pats {
                            let pat = s.pattern(p)?;
                            if glob::matches(&pat, &w) {
                                hit = true;
                                break;
                            }
                        }
                    }
                    if hit {
                        let st = s.list(body)?;
                        if !*next {
                            return Ok(st);
                        }
                        go_on = true;
                    }
                }
                Ok(0)
            }),
            Cmd::Group { body, redirs, .. } => self.with_redirs(redirs, |s| s.list(body)),
            Cmd::Subshell { body, redirs, .. } => self.with_redirs(redirs, |s| s.subshell(|s| s.list(body))),
            Cmd::Function { name, body, .. } => {
                self.funcs.insert(name.clone(), body.clone());
                Ok(0)
            }
            Cmd::Arith { expr, .. } => {
                let e = self.expand_arith_text(expr)?;
                let v = self.arith(&e)?;
                let st = (v == 0) as i32;
                self.status = st;
                Ok(st)
            }
            Cmd::Cond { toks, .. } => {
                let ok = self.cond_expr(toks)?;
                let st = (!ok) as i32;
                self.status = st;
                Ok(st)
            }
            Cmd::Background { line, cmd } => {
                let at = self.loc(*line);
                self.event(Event::Skipped { at, what: "would run in the background (`&`): simulated here, before what follows".into() });
                let r = self.cmd(cmd);
                self.status = 0;
                r.map(|_| 0)
            }
        }
    }

    /// Variables, the folder, functions and options are back as they were afterwards.
    fn subshell(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let vars = self.vars.clone();
        let cwd = self.cwd.clone();
        let funcs = self.funcs.clone();
        let opts = (self.errexit, self.nounset, self.xtrace, self.pipefail);
        let r = match f(self) {
            Err(Flow::Exit(c)) => Ok(c),
            other => other,
        };
        self.vars = vars;
        self.cwd = cwd;
        self.funcs = funcs;
        (self.errexit, self.nounset, self.xtrace, self.pipefail) = opts;
        r
    }

    fn pipeline(&mut self, cmds: &[Cmd]) -> R {
        let mut input: Option<String> = None;
        let mut statuses = vec![];
        for (k, c) in cmds.iter().enumerate() {
            let last = k == cmds.len() - 1;
            let inp = input.take();
            let run = move |s: &mut Self| -> R {
                match c {
                    Cmd::Simple { .. } => s.simple(c, inp),
                    _ => match inp {
                        Some(i) => {
                            s.stdin.push(InBuf { data: i, pos: 0 });
                            let r = s.cmd(c);
                            s.stdin.pop();
                            r
                        }
                        None => s.cmd(c),
                    },
                }
            };
            if last {
                statuses.push(run(self)?);
            } else {
                // Stages before the last run in a subshell (bash).
                let (o, r) = self.capture(|s| s.subshell(run));
                statuses.push(r?);
                input = Some(o);
            }
        }
        Ok(if self.pipefail { statuses.iter().rev().find(|s| **s != 0).copied().unwrap_or(0) } else { *statuses.last().unwrap_or(&0) })
    }

    // ---------------------------------------------------------------- redirections

    fn with_redirs(&mut self, redirs: &[Redir], f: impl FnOnce(&mut Self) -> R) -> R {
        if redirs.is_empty() {
            return f(self);
        }
        let mut pushed_in = 0;
        // (path, append, stderr too)
        let mut outs: Vec<(String, bool, bool)> = vec![];
        let mut err_mode: Option<ErrTo> = None;
        let mut out_to_err = false;
        let mut discard_out = false;
        let mut err_file: Option<(String, bool)> = None;
        for r in redirs {
            let fd = r.fd.unwrap_or(match r.op {
                RedirOp::In | RedirOp::Here { .. } | RedirOp::HereString | RedirOp::ReadWrite => 0,
                _ => 1,
            });
            match &r.op {
                RedirOp::Here { body } => {
                    let t = self.word_str(body)?;
                    self.stdin.push(InBuf { data: t, pos: 0 });
                    pushed_in += 1;
                }
                RedirOp::HereString => {
                    let t = self.word_str(&r.target)? + "\n";
                    self.stdin.push(InBuf { data: t, pos: 0 });
                    pushed_in += 1;
                }
                RedirOp::In | RedirOp::ReadWrite => {
                    let p = self.word_str(&r.target)?;
                    match self.read_file(&p) {
                        Ok(t) => {
                            self.stdin.push(InBuf { data: t, pos: 0 });
                            pushed_in += 1;
                        }
                        Err(e) => {
                            for _ in 0..pushed_in {
                                self.stdin.pop();
                            }
                            self.error(&format!("{p}: {e}"));
                            return Ok(1);
                        }
                    }
                }
                RedirOp::Dup => {
                    let t = self.word_str(&r.target)?;
                    match (fd, t.as_str()) {
                        (2, "1") => err_mode = Some(ErrTo::Out),
                        (1, "2") => out_to_err = true,
                        (2, "-") => err_mode = Some(ErrTo::Discard),
                        (_, "-") => discard_out = true,
                        (_, t) if !t.chars().all(|c| c.is_ascii_digit()) => outs.push((t.to_string(), false, true)),
                        _ => {}
                    }
                }
                RedirOp::Out | RedirOp::Append | RedirOp::Both { .. } => {
                    let p = self.word_str(&r.target)?;
                    let append = matches!(r.op, RedirOp::Append | RedirOp::Both { append: true });
                    let both = matches!(r.op, RedirOp::Both { .. });
                    match p.as_str() {
                        "/dev/null" => {
                            if fd == 2 {
                                err_mode = Some(ErrTo::Discard);
                            } else {
                                discard_out = true;
                                if both {
                                    err_mode = Some(ErrTo::Discard);
                                }
                            }
                        }
                        "/dev/stderr" => out_to_err = true,
                        "/dev/stdout" => {
                            if fd == 2 {
                                err_mode = Some(ErrTo::Out);
                            }
                        }
                        _ if fd == 2 => {
                            err_file = Some((p, append));
                            err_mode = Some(ErrTo::Discard);
                        }
                        _ => outs.push((p, append, both)),
                    }
                }
            }
        }
        let capture = !outs.is_empty() || discard_out || out_to_err;
        if outs.iter().any(|o| o.2) {
            err_mode = Some(ErrTo::Out);
        }
        if let Some(m) = err_mode {
            self.err_to.push(m);
        }
        if capture {
            self.out.push(String::new());
        }
        let r = f(self);
        let text = if capture { self.out.pop().unwrap_or_default() } else { String::new() };
        if err_mode.is_some() {
            self.err_to.pop();
        }
        for _ in 0..pushed_in {
            self.stdin.pop();
        }
        if out_to_err {
            self.write_err(&text);
        } else if !discard_out {
            for (p, append, _) in &outs {
                self.sim_write_file(p, &text, *append);
            }
        }
        if let Some((p, append)) = err_file {
            self.sim_write_file(&p, "", append);
        }
        r
    }

    /// `> file` / `>> file`: kept in the simulated file system, reported, not written.
    fn sim_write_file(&mut self, p: &str, text: &str, append: bool) {
        let abs = absolute(&self.cwd, p);
        if append && self.vfs.get(&abs).is_none() {
            let real = self.real_file(&abs).unwrap_or_default();
            self.vfs.append_to_real(&abs, real, text);
        } else {
            self.vfs.write(&abs, text.to_string(), append);
        }
        self.writes += 1;
        let effect = format!("{} {} bytes {} {p}", if append { "append" } else { "write" }, text.len(), if append { "to" } else { "into" });
        let command = format!("{}{p}: {}", if append { ">> " } else { "> " }, clip(text.lines().next().unwrap_or(""), 80));
        let at = self.loc(self.line);
        let place = self.place();
        self.event(Event::Write { at, command, effect, place });
    }

    /// The content of a file: as simulated, else read on the target.
    fn read_file(&mut self, p: &str) -> Result<String, String> {
        let abs = absolute(&self.cwd, p);
        match self.vfs.get(&abs) {
            Some(Entry::File(t)) => return Ok(t.clone()),
            Some(Entry::Dir) => return Err("Is a directory".into()),
            Some(Entry::Deleted) => return Err("No such file or directory (deleted earlier in the simulation)".into()),
            None => {}
        }
        self.real_file(&abs)
    }

    fn real_file(&mut self, abs: &str) -> Result<String, String> {
        let o = self.runner.sh(&format!("cat {}", quote(abs)), &self.cwd, &[], "")?;
        if o.code != 0 {
            return Err(o.stderr.trim().rsplit(": ").next().unwrap_or("cannot read").to_string());
        }
        Ok(o.stdout)
    }

    // ---------------------------------------------------------------- simple commands

    fn simple(&mut self, c: &Cmd, input: Option<String>) -> R {
        let Cmd::Simple { line, assigns, words, redirs } = c else { return Ok(0) };
        let line = *line;
        let argv = self.words(words)?;
        if argv.is_empty() {
            // Assignments only: the result is the last substitution's (or 0),
            // but `$?` inside them is still the previous command's (`s=$?`).
            self.status_before = Some(self.status);
            self.status = 0;
            let done: Result<(), _> = assigns.iter().try_for_each(|a| self.assign(a, false));
            self.status_before = None;
            done?;
            if !redirs.is_empty() {
                return self.with_redirs(redirs, |_| Ok(0));
            }
            return Ok(self.status);
        }
        if self.xtrace {
            let t = format!("+ {}\n", argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" "));
            self.write_err(&t);
        }
        // `A=1 cmd`: for that command only.
        let mut restore = vec![];
        for a in assigns {
            restore.push((a.name.clone(), self.vars.get(&a.name).cloned()));
            self.assign(a, true)?;
        }
        let direct_redir = redirs.iter().any(|r| matches!(r.op, RedirOp::In | RedirOp::Here { .. } | RedirOp::HereString));
        let r = self.with_redirs(redirs, |s| match input {
            Some(i) => {
                s.stdin.push(InBuf { data: i, pos: 0 });
                let r = s.run_argv(&argv, line, true);
                s.stdin.pop();
                r
            }
            None => s.run_argv(&argv, line, direct_redir),
        });
        for (n, v) in restore {
            match v {
                Some(v) => {
                    self.vars.insert(n, v);
                }
                None => {
                    self.vars.remove(&n);
                }
            }
        }
        r
    }

    fn assign(&mut self, a: &Assign, export: bool) -> Result<(), Flow> {
        match &a.value {
            AssignValue::Scalar(w) => {
                let v = self.word_str(w)?;
                if let Some(ix) = &a.index {
                    let k = self.word_str(ix)?;
                    return self.set_element(&a.name, &k, v, a.append);
                }
                let v = if a.append {
                    if self.vars.get(&a.name).is_some_and(|x| x.integer) {
                        let old = self.get(&a.name).unwrap_or_default();
                        self.arith(&format!("({old}) + ({v})"))?.to_string()
                    } else {
                        self.get(&a.name).unwrap_or_default() + &v
                    }
                } else {
                    v
                };
                self.set_var(&a.name, v)?;
            }
            AssignValue::Array(items) => {
                let old = self.vars.get(&a.name).map(|v| v.val.clone());
                let assoc = matches!(old, Some(Value::Assoc(_)));
                let mut arr: BTreeMap<i64, String> = match (&old, a.append) {
                    (Some(Value::Arr(x)), true) => x.clone(),
                    _ => BTreeMap::new(),
                };
                let mut assoc_v: Vec<(String, String)> = match (&old, a.append) {
                    (Some(Value::Assoc(x)), true) => x.clone(),
                    _ => vec![],
                };
                let mut next = arr.keys().next_back().map(|k| k + 1).unwrap_or(0);
                // `m=(tea 4 milk 2)` on a map: key, value, key, value… (zsh; bash 5.1+).
                if assoc && !items.is_empty() && items.iter().all(|(k, _)| k.is_none()) {
                    let flat = self.words(&items.iter().map(|(_, w)| w.clone()).collect::<Vec<_>>())?;
                    for pair in flat.chunks(2) {
                        let (k, v) = (pair[0].clone(), pair.get(1).cloned().unwrap_or_default());
                        assoc_v.retain(|(x, _)| *x != k);
                        assoc_v.push((k, v));
                    }
                    self.touched.insert(a.name.clone());
                    let e = self.vars.get(&a.name).map(|v| v.exported).unwrap_or(false);
                    self.vars.insert(a.name.clone(), Var { val: Value::Assoc(assoc_v), exported: e, readonly: false, integer: false });
                    if export && let Some(v) = self.vars.get_mut(&a.name) {
                        v.exported = true;
                    }
                    return Ok(());
                }
                for (k, w) in items {
                    match k {
                        Some(kw) => {
                            let key = self.word_str(kw)?;
                            let v = self.word_str(w)?;
                            if assoc {
                                assoc_v.retain(|(x, _)| *x != key);
                                assoc_v.push((key, v));
                            } else {
                                let i = self.arith(&key)?;
                                arr.insert(i, v);
                                next = i + 1;
                            }
                        }
                        None => {
                            for v in self.words(std::slice::from_ref(w))? {
                                arr.insert(next, v);
                                next += 1;
                            }
                        }
                    }
                }
                self.touched.insert(a.name.clone());
                let val = if assoc { Value::Assoc(assoc_v) } else { Value::Arr(arr) };
                let e = self.vars.get(&a.name).map(|v| v.exported).unwrap_or(false);
                self.vars.insert(a.name.clone(), Var { val, exported: e, readonly: false, integer: false });
            }
        }
        if export && let Some(v) = self.vars.get_mut(&a.name) {
            v.exported = true;
        }
        Ok(())
    }

    /// The script's index of an indexed array → where it is kept (from 0).
    /// zsh counts from 1; its index 0 is no element (kept apart as -1).
    fn slot(&self, i: i64) -> i64 {
        if self.zsh && i >= 0 { i - 1 } else { i }
    }

    fn set_element(&mut self, name: &str, key: &str, v: String, append: bool) -> Result<(), Flow> {
        self.touched.insert(name.to_string());
        if let Some(Var { val: Value::Assoc(a), .. }) = self.vars.get_mut(name) {
            match a.iter_mut().find(|(k, _)| k == key) {
                Some((_, old)) => {
                    if append {
                        old.push_str(&v)
                    } else {
                        *old = v
                    }
                }
                None => a.push((key.to_string(), v)),
            }
            return Ok(());
        }
        let i = self.arith(key)?;
        let i = self.slot(i);
        let entry = self.vars.entry(name.to_string()).or_insert_with(|| Var { val: Value::Arr(BTreeMap::new()), exported: false, readonly: false, integer: false });
        if let Value::Str(s) = &entry.val {
            let mut m = BTreeMap::new();
            if !s.is_empty() {
                m.insert(0, s.clone());
            }
            entry.val = Value::Arr(m);
        }
        if let Value::Arr(m) = &mut entry.val {
            let i = if i < 0 { m.keys().next_back().map(|k| k + 1).unwrap_or(0) + i } else { i };
            if append {
                m.entry(i).or_default().push_str(&v);
            } else {
                m.insert(i, v);
            }
        }
        Ok(())
    }

    /// Run a command line: a function, a builtin or an external command.
    fn run_argv(&mut self, argv: &[String], line: u32, direct: bool) -> R {
        if let Some(body) = self.funcs.get(argv[0].as_str()).cloned() {
            return self.call(&argv[0], body, argv[1..].to_vec(), line);
        }
        if let Some(r) = self.builtin(argv, line, direct)? {
            return Ok(r);
        }
        self.external(argv, line, direct)
    }

    fn call(&mut self, name: &str, body: Arc<Cmd>, args: Vec<String>, line: u32) -> R {
        if self.frames.len() > 200 {
            return Err(Flow::Fatal(format!("{name}: maximum function nesting level exceeded")));
        }
        let path = self.frames.last().expect("frame").path.clone();
        self.frames.last_mut().expect("frame").line = line;
        self.frames.push(Frame { name: name.to_string(), path, line, args, saved: vec![] });
        let r = match body.as_ref() {
            Cmd::Group { body, redirs, .. } => self.with_redirs(redirs, |s| s.list(body)),
            other => {
                self.hook(other.line())?;
                self.cmd(other)
            }
        };
        let f = self.frames.pop().expect("frame");
        for (n, v) in f.saved.into_iter().rev() {
            match v {
                Some(v) => {
                    self.vars.insert(n, v);
                }
                None => {
                    self.vars.remove(&n);
                }
            }
        }
        match r {
            Ok(st) => Ok(st),
            Err(Flow::Return(st)) => {
                self.status = st;
                Ok(st)
            }
            Err(e) => Err(e),
        }
    }

    // ---------------------------------------------------------------- external commands

    fn external(&mut self, argv: &[String], line: u32, direct: bool) -> R {
        let at = self.loc(line);
        let command = argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ");
        match classify::sh(argv, &self.reads) {
            Kind::Read => {
                // `cat` of files the simulation wrote: served from there.
                let cmd0 = argv[0].rsplit('/').next().unwrap_or("");
                let files: Vec<String> = argv[1..].iter().filter(|a| !a.starts_with('-')).map(|a| absolute(&self.cwd, a)).collect();
                if cmd0 == "cat" && !files.is_empty() && files.iter().all(|f| self.vfs.get(f).is_some()) {
                    let mut out = String::new();
                    for f in &files {
                        match self.vfs.get(f) {
                            Some(Entry::File(t)) => out.push_str(t),
                            _ => {
                                self.write_err(&format!("cat: {f}: No such file or directory\n"));
                                return Ok(1);
                            }
                        }
                    }
                    self.event(Event::Ran { at, command, output: out.clone(), code: 0, place: "simulated files".into(), note: "the file(s) as the simulation left them".into() });
                    self.write_out(&out);
                    return Ok(0);
                }
                let changed: Vec<String> = files.iter().filter(|f| self.vfs.get(f).is_some()).cloned().collect();
                let note = if changed.is_empty() { String::new() } else { format!("{} changed earlier in this simulation — the real file(s) were read", changed.join(", ")) };
                let stdin = match self.stdin.last_mut() {
                    Some(b) if direct => {
                        let s = b.data[b.pos..].to_string();
                        b.pos = b.data.len();
                        s
                    }
                    Some(b) => b.data[b.pos..].to_string(),
                    None => String::new(),
                };
                let env = self.env_changes();
                self.ran += 1;
                let cwd = self.cwd.clone();
                match self.runner.sh(&command, &cwd, &env, &stdin) {
                    Ok(o) => {
                        let place = self.place();
                        self.event(Event::Ran { at, command, output: if o.stdout.is_empty() { o.stderr.clone() } else { o.stdout.clone() }, code: o.code, place, note });
                        self.write_out(&o.stdout);
                        self.write_err(&o.stderr);
                        Ok(o.code)
                    }
                    Err(e) => {
                        let what = format!("{command}: could not run on {}: {e}", self.place());
                        self.event(Event::Skipped { at, what });
                        self.write_err(&format!("{}: {e}\n", argv[0]));
                        Ok(127)
                    }
                }
            }
            Kind::Write(effect) => {
                self.writes += 1;
                self.sim_effect(argv);
                let place = self.place();
                self.event(Event::Write { at, command, effect, place });
                // `tee` still passes its input on.
                if argv[0] == "tee" {
                    let s = match self.stdin.last_mut() {
                        Some(b) => {
                            let s = b.data[b.pos..].to_string();
                            b.pos = b.data.len();
                            s
                        }
                        None => String::new(),
                    };
                    let append = argv.iter().any(|a| a == "-a" || a == "--append");
                    for f in argv[1..].iter().filter(|a| !a.starts_with('-')) {
                        let abs = absolute(&self.cwd, f);
                        self.vfs.write(&abs, s.clone(), append);
                    }
                    self.write_out(&s);
                }
                Ok(0)
            }
        }
    }

    /// What a write would leave in the file system, as far as it is known.
    fn sim_effect(&mut self, argv: &[String]) {
        let cmd = argv[0].rsplit('/').next().unwrap_or("").to_string();
        let args: Vec<String> = argv[1..].iter().filter(|a| !a.starts_with('-')).cloned().collect();
        match cmd.as_str() {
            "rm" | "unlink" | "rmdir" => {
                for a in &args {
                    let p = absolute(&self.cwd, a);
                    self.vfs.delete(&p);
                }
            }
            "mkdir" => {
                for a in &args {
                    let p = absolute(&self.cwd, a);
                    self.vfs.mkdir(&p);
                }
            }
            "touch" => {
                for a in &args {
                    let p = absolute(&self.cwd, a);
                    let known = matches!(self.vfs.get(&p), Some(Entry::File(_) | Entry::Dir));
                    if !known && (matches!(self.vfs.get(&p), Some(Entry::Deleted)) || !self.real_exists(&p, "-e")) {
                        self.vfs.write(&p, String::new(), false);
                    }
                }
            }
            "cp" | "mv" if args.len() >= 2 => {
                let dest = absolute(&self.cwd, &args[args.len() - 1]);
                let dest_is_dir = matches!(self.vfs.get(&dest), Some(Entry::Dir)) || (self.vfs.get(&dest).is_none() && self.real_exists(&dest, "-d"));
                for src in &args[..args.len() - 1] {
                    let s = absolute(&self.cwd, src);
                    let content = self.read_file(src).unwrap_or_default();
                    let target = if dest_is_dir { format!("{dest}/{}", s.rsplit('/').next().unwrap_or("")) } else { dest.clone() };
                    self.vfs.write(&target, content, false);
                    if cmd == "mv" {
                        self.vfs.delete(&s);
                    }
                }
            }
            _ => {}
        }
    }

    fn real_exists(&mut self, abs: &str, test: &str) -> bool {
        self.ran += 1;
        let cwd = self.cwd.clone();
        self.runner.sh(&format!("[ {test} {} ]", quote(abs)), &cwd, &[], "").is_ok_and(|o| o.code == 0)
    }

    /// Exported variables that differ from the target's environment.
    fn env_changes(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = self
            .vars
            .iter()
            .filter(|(k, x)| x.exported && k.as_str() != "PWD")
            .filter_map(|(k, x)| match &x.val {
                Value::Str(s) if self.env0.get(k) != Some(s) => Some((k.clone(), s.clone())),
                _ => None,
            })
            .collect();
        v.sort();
        v
    }

    // ---------------------------------------------------------------- builtins

    /// Some(status) when `argv[0]` is a builtin.
    fn builtin(&mut self, argv: &[String], line: u32, direct: bool) -> Result<Option<i32>, Flow> {
        let a = &argv[1..];
        let st = match argv[0].as_str() {
            ":" | "true" => 0,
            "false" => 1,
            "echo" => {
                let mut newline = true;
                let mut escapes = false;
                let mut i = 0;
                while let Some(o) = a.get(i) {
                    if o.len() > 1 && o.starts_with('-') && o[1..].chars().all(|c| matches!(c, 'n' | 'e' | 'E')) {
                        newline &= !o.contains('n');
                        escapes = o.contains('e');
                        i += 1;
                    } else {
                        break;
                    }
                }
                let mut s = a[i..].join(" ");
                if escapes {
                    s = unescape(&s);
                }
                if newline {
                    s.push('\n');
                }
                self.write_out(&s);
                0
            }
            "printf" => {
                let (var, rest) = if a.first().is_some_and(|x| x == "-v") { (a.get(1).cloned(), &a[2.min(a.len())..]) } else { (None, a) };
                let Some(fmt) = rest.first() else {
                    self.error("printf: usage: printf [-v var] format [arguments]");
                    return Ok(Some(2));
                };
                let s = printf(fmt, &rest[1..]);
                match var {
                    Some(v) => self.set_var(&v, s)?,
                    None => self.write_out(&s),
                }
                0
            }
            "cd" => self.cd(a.iter().find(|x| !x.starts_with('-') || x.as_str() == "-").map(String::as_str)),
            "pwd" => {
                let c = format!("{}\n", self.cwd);
                self.write_out(&c);
                0
            }
            "pushd" => {
                let old = self.cwd.clone();
                let st = self.cd(a.first().map(String::as_str));
                if st == 0 {
                    self.dirs.push(old);
                    let s = format!("{} {}\n", self.cwd, self.dirs.iter().rev().cloned().collect::<Vec<_>>().join(" "));
                    self.write_out(&s);
                }
                st
            }
            "popd" => match self.dirs.pop() {
                Some(d) => self.cd(Some(&d)),
                None => {
                    self.error("popd: directory stack empty");
                    1
                }
            },
            "dirs" => {
                let s = format!("{}\n", std::iter::once(self.cwd.clone()).chain(self.dirs.iter().rev().cloned()).collect::<Vec<_>>().join(" "));
                self.write_out(&s);
                0
            }
            "export" | "declare" | "typeset" | "local" | "readonly" => self.declare(&argv[0], a)?,
            "unset" => self.unset(a)?,
            "shift" => {
                let n: usize = a.first().and_then(|x| x.parse().ok()).unwrap_or(1);
                let f = self.frames.last_mut().expect("frame");
                if n > f.args.len() {
                    1
                } else {
                    f.args.drain(..n);
                    0
                }
            }
            "set" => self.set(a),
            "shopt" | "hash" | "wait" | "umask" | "ulimit" | "enable" | "disown" | "alias" | "unalias" | "complete" | "bind" | "history" => 0,
            "return" => {
                let st = a.first().and_then(|x| x.parse().ok()).unwrap_or(self.status);
                if self.frames.len() > 1 {
                    return Err(Flow::Return(st));
                }
                return Err(Flow::Exit(st));
            }
            "exit" => return Err(Flow::Exit(a.first().and_then(|x| x.parse().ok()).unwrap_or(self.status))),
            "break" => return Err(Flow::Break(a.first().and_then(|x| x.parse().ok()).unwrap_or(1))),
            "continue" => return Err(Flow::Continue(a.first().and_then(|x| x.parse().ok()).unwrap_or(1))),
            "test" => (!self.test(a)?) as i32,
            "[" => {
                if a.last().map(String::as_str) != Some("]") {
                    self.error("[: missing `]'");
                    2
                } else {
                    (!self.test(&a[..a.len() - 1])?) as i32
                }
            }
            "read" => self.read(a)?,
            "mapfile" | "readarray" => {
                let name = a.iter().rfind(|x| !x.starts_with('-')).cloned().unwrap_or_else(|| "MAPFILE".into());
                let strip = a.iter().any(|x| x == "-t");
                let text = self.take_stdin(true);
                let mut m = BTreeMap::new();
                for (i, l) in text.split_inclusive('\n').enumerate() {
                    m.insert(i as i64, if strip { l.trim_end_matches('\n').to_string() } else { l.to_string() });
                }
                self.touched.insert(name.clone());
                self.vars.insert(name, Var { val: Value::Arr(m), exported: false, readonly: false, integer: false });
                0
            }
            "let" => {
                let mut v = 0;
                for e in a {
                    v = self.arith(e)?;
                }
                (v == 0) as i32
            }
            "eval" => {
                let code = a.join(" ");
                let tree = parse::parse(&code).map_err(|e| Flow::Fatal(format!("eval: {e}")))?;
                self.list_no_hook(&tree)?
            }
            "source" | "." => self.source(a)?,
            "trap" => self.trap(a),
            "sleep" => {
                let at = self.loc(line);
                self.event(Event::Skipped { at, what: format!("sleep {} (not waited)", a.join(" ")) });
                0
            }
            "type" => self.type_of(a, true),
            "command" if a.first().is_some_and(|x| x == "-v" || x == "-V") => self.type_of(&a[1..], a[0] == "-V"),
            "command" | "builtin" if !a.is_empty() => {
                // Skips functions.
                match self.builtin(a, line, direct)? {
                    Some(st) => st,
                    None => self.external(a, line, direct)?,
                }
            }
            "exec" if !a.is_empty() => {
                let st = self.run_argv(a, line, direct)?;
                return Err(Flow::Exit(st));
            }
            "exec" => 0,
            "getopts" => self.getopts(a)?,
            _ => return Ok(None),
        };
        Ok(Some(st))
    }

    fn unset(&mut self, a: &[String]) -> Result<i32, Flow> {
        let fun = a.iter().any(|x| x == "-f");
        for n in a.iter().filter(|x| !x.starts_with('-')) {
            if fun {
                self.funcs.remove(n);
                continue;
            }
            if let Some((base, idx)) = n.strip_suffix(']').and_then(|x| x.split_once('[')) {
                let k = idx.to_string();
                match self.vars.get_mut(base).map(|v| &mut v.val) {
                    Some(Value::Arr(m)) => {
                        let i: i64 = k.parse().map(|i| if self.zsh && i >= 0 { i - 1 } else { i }).unwrap_or(-1);
                        m.remove(&i);
                    }
                    Some(Value::Assoc(m)) => m.retain(|(x, _)| *x != k),
                    _ => {}
                }
                continue;
            }
            if self.vars.get(n).is_some_and(|v| v.readonly) {
                self.error(&format!("unset: {n}: cannot unset: readonly variable"));
                return Ok(1);
            }
            self.vars.remove(n);
            self.touched.insert(n.clone());
        }
        Ok(0)
    }

    fn source(&mut self, a: &[String]) -> Result<i32, Flow> {
        let Some(f) = a.first() else {
            self.error("source: filename argument required");
            return Ok(2);
        };
        let abs = absolute(&self.cwd, f);
        let text = match self.read_file(f) {
            Ok(t) => t,
            Err(e) => {
                self.error(&format!("{f}: {e}"));
                return Ok(1);
            }
        };
        let tree = parse::parse(&text).map_err(|e| Flow::Fatal(format!("{f}: {e}")))?;
        let args = if a.len() > 1 { a[1..].to_vec() } else { self.frames.last().expect("frame").args.clone() };
        // Stepping goes into the sourced file (a frame of its own).
        self.frames.push(Frame { name: format!("source {f}"), path: PathBuf::from(&abs), line: 1, args, saved: vec![] });
        let r = self.list(&tree);
        let fr = self.frames.pop().expect("frame");
        // Its `local`s (none at top level) and variables stay: it is the same shell.
        drop(fr);
        match r {
            Err(Flow::Return(st)) => Ok(st),
            other => other,
        }
    }

    fn trap(&mut self, a: &[String]) -> i32 {
        if a.is_empty() || a[0] == "-p" || a[0] == "-l" {
            let mut list: Vec<String> = self.traps.iter().map(|(k, v)| format!("trap -- {} {k}\n", quote(v))).collect();
            list.sort();
            let s: String = list.concat();
            self.write_out(&s);
            return 0;
        }
        let (action, sigs) = (&a[0], &a[1..]);
        for s in sigs {
            let s = s.trim_start_matches("SIG").to_ascii_uppercase();
            let s = if s == "0" { "EXIT".to_string() } else { s };
            if action == "-" || action.is_empty() {
                self.traps.remove(&s);
            } else {
                self.traps.insert(s, action.clone());
            }
        }
        0
    }

    /// `type x` / `command -v x`.
    fn type_of(&mut self, names: &[String], verbose: bool) -> i32 {
        let mut st = 0;
        for n in names.iter().filter(|x| !x.starts_with('-')) {
            if self.funcs.contains_key(n.as_str()) {
                let s = if verbose { format!("{n} is a function\n") } else { format!("{n}\n") };
                self.write_out(&s);
            } else if is_builtin(n) {
                let s = if verbose { format!("{n} is a shell builtin\n") } else { format!("{n}\n") };
                self.write_out(&s);
            } else {
                self.ran += 1;
                let cwd = self.cwd.clone();
                match self.runner.sh(&format!("command -v {}", quote(n)), &cwd, &[], "") {
                    Ok(o) if o.code == 0 => {
                        let s = if verbose { format!("{n} is {}", o.stdout) } else { o.stdout };
                        self.write_out(&s);
                    }
                    _ => {
                        if verbose {
                            self.write_err(&format!("type: {n}: not found\n"));
                        }
                        st = 1;
                    }
                }
            }
        }
        st
    }

    fn cd(&mut self, to: Option<&str>) -> i32 {
        let target = match to {
            None | Some("~") => self.get("HOME").unwrap_or_else(|| "/".into()),
            Some("-") => self.get("OLDPWD").unwrap_or_else(|| self.cwd.clone()),
            Some(t) => self.tilde(t),
        };
        let abs = absolute(&self.cwd, &target);
        let ok = match self.vfs.get(&abs) {
            Some(Entry::Dir) => true,
            Some(_) => false,
            None => self.real_exists(&abs, "-d"),
        };
        if !ok {
            self.error(&format!("cd: {target}: No such file or directory"));
            return 1;
        }
        let old = std::mem::replace(&mut self.cwd, abs.clone());
        let _ = self.set_var("OLDPWD", old);
        let _ = self.set_var("PWD", abs);
        0
    }

    fn declare(&mut self, which: &str, a: &[String]) -> Result<i32, Flow> {
        let mut flags = String::new();
        let mut names = vec![];
        for x in a {
            if (x.starts_with('-') || x.starts_with('+')) && names.is_empty() && x.len() > 1 && !x.contains('=') {
                flags.push_str(&x[1..]);
            } else {
                names.push(x.clone());
            }
        }
        if which == "export" {
            flags.push('x');
        }
        if which == "readonly" {
            flags.push('r');
        }
        if flags.contains('p') || names.is_empty() {
            let mut v: Vec<String> = self.vars.iter().filter(|(_, x)| !flags.contains('x') || x.exported).map(|(k, x)| format!("declare -- {k}={}", quote(&show(&x.val)))).collect();
            v.sort();
            let s = v.join("\n") + "\n";
            self.write_out(&s);
            return Ok(0);
        }
        if flags.contains('f') {
            return Ok(0);
        }
        if which == "local" && self.frames.len() == 1 {
            self.error("local: can only be used in a function");
            return Ok(1);
        }
        let local = which == "local" || ((which == "declare" || which == "typeset") && self.frames.len() > 1 && !flags.contains('g'));
        for n in names {
            let (name, value) = match n.split_once('=') {
                Some((k, v)) => (k.trim_end_matches('+').to_string(), Some(v.to_string())),
                None => (n.clone(), None),
            };
            if local {
                let f = self.frames.last_mut().expect("frame");
                if !f.saved.iter().any(|(k, _)| *k == name) {
                    let old = self.vars.get(&name).cloned();
                    f.saved.push((name.clone(), old));
                    if value.is_none() {
                        self.vars.remove(&name);
                    }
                }
            }
            let mut var = self.vars.remove(&name).unwrap_or_else(|| Var::str(String::new()));
            if flags.contains('a') && !matches!(var.val, Value::Arr(_)) {
                var.val = Value::Arr(BTreeMap::new());
            }
            if flags.contains('A') && !matches!(var.val, Value::Assoc(_)) {
                var.val = Value::Assoc(vec![]);
            }
            var.exported |= flags.contains('x');
            var.integer |= flags.contains('i');
            let readonly = flags.contains('r');
            var.readonly = false;
            self.vars.insert(name.clone(), var);
            self.touched.insert(name.clone());
            if let Some(v) = value {
                // `declare -a a=(1 2)` arrives as one word: parse it as an assignment.
                if v.starts_with('(') && v.ends_with(')') {
                    let tree = parse::parse(&format!("{name}={v}")).map_err(Flow::Fatal)?;
                    if let Some(Cmd::Simple { assigns, .. }) = tree.first() {
                        for asg in assigns {
                            self.assign(asg, false)?;
                        }
                    }
                } else {
                    self.set_var(&name, v)?;
                }
            }
            if readonly && let Some(x) = self.vars.get_mut(&name) {
                x.readonly = true;
            }
        }
        Ok(0)
    }

    fn set(&mut self, a: &[String]) -> i32 {
        let mut i = 0;
        while i < a.len() {
            let x = &a[i];
            if x == "--" {
                self.frames.last_mut().expect("frame").args = a[i + 1..].to_vec();
                return 0;
            }
            if x == "-o" || x == "+o" {
                let on = x == "-o";
                match a.get(i + 1).map(String::as_str) {
                    Some("errexit") => self.errexit = on,
                    Some("nounset") => self.nounset = on,
                    Some("xtrace") => self.xtrace = on,
                    Some("pipefail") => self.pipefail = on,
                    _ => {}
                }
                i += 2;
                continue;
            }
            if (x.starts_with('-') || x.starts_with('+')) && x.len() > 1 {
                let on = x.starts_with('-');
                for c in x[1..].chars() {
                    match c {
                        'e' => self.errexit = on,
                        'u' => self.nounset = on,
                        'x' => self.xtrace = on,
                        _ => {}
                    }
                }
                i += 1;
                continue;
            }
            // `set a b`: the positional parameters.
            self.frames.last_mut().expect("frame").args = a[i..].to_vec();
            return 0;
        }
        0
    }

    /// The rest of stdin (`all`) or one line; without stdin: the configured `input`.
    fn take_stdin(&mut self, all: bool) -> String {
        match self.stdin.last_mut() {
            Some(b) => {
                let rest = &b.data[b.pos..];
                let n = if all { rest.len() } else { rest.find('\n').map(|i| i + 1).unwrap_or(rest.len()) };
                let s = rest[..n].to_string();
                b.pos += n;
                s
            }
            None if all => self.input.drain(..).map(|l| l + "\n").collect(),
            None => self.input.pop_front().map(|l| l + "\n").unwrap_or_default(),
        }
    }

    fn read(&mut self, a: &[String]) -> Result<i32, Flow> {
        let mut raw = false;
        let mut array: Option<String> = None;
        let mut names = vec![];
        let mut i = 0;
        while i < a.len() {
            match a[i].as_str() {
                "-r" => raw = true,
                "-p" => {
                    let p = a.get(i + 1).cloned().unwrap_or_default();
                    self.write_err(&p);
                    i += 1;
                }
                "-a" => {
                    array = a.get(i + 1).cloned();
                    i += 1;
                }
                "-t" | "-n" | "-N" | "-d" | "-u" => i += 1,
                "-s" | "-e" | "-rs" | "-sr" => raw |= a[i].contains('r'),
                n => names.push(n.to_string()),
            }
            i += 1;
        }
        let from_stdin = !self.stdin.is_empty();
        let line = self.take_stdin(false);
        if line.is_empty() {
            if !from_stdin {
                let at = self.loc(self.line);
                self.event(Event::Skipped { at, what: "read: no more input (add lines to \"input\" in the configuration)".into() });
            }
            for n in &names {
                self.set_var(n, String::new())?;
            }
            return Ok(1);
        }
        let mut l = line.strip_suffix('\n').unwrap_or(&line).to_string();
        if !raw {
            l = l.replace('\\', "");
        }
        let ifs = self.get("IFS").unwrap_or_else(|| " \t\n".into());
        if let Some(arr) = array {
            let m: BTreeMap<i64, String> = split_ifs(&l, &ifs).into_iter().enumerate().map(|(i, s)| (i as i64, s)).collect();
            self.touched.insert(arr.clone());
            self.vars.insert(arr, Var { val: Value::Arr(m), exported: false, readonly: false, integer: false });
            return Ok(0);
        }
        if names.is_empty() {
            self.set_var("REPLY", l)?;
            return Ok(0);
        }
        // The last name takes the rest of the line.
        let ws = |c: char| ifs.contains(c) && c.is_whitespace();
        let mut rest = l.trim_start_matches(ws).to_string();
        for (k, n) in names.iter().enumerate() {
            if k == names.len() - 1 {
                let v = rest.trim_end_matches(ws).to_string();
                self.set_var(n, v)?;
            } else {
                let end = rest.find(|c: char| ifs.contains(c)).unwrap_or(rest.len());
                let v = rest[..end].to_string();
                rest = rest[end..].trim_start_matches(|c: char| ifs.contains(c)).to_string();
                self.set_var(n, v)?;
            }
        }
        Ok(0)
    }

    fn getopts(&mut self, a: &[String]) -> Result<i32, Flow> {
        let (Some(spec), Some(var)) = (a.first(), a.get(1)) else { return Ok(2) };
        let args = if a.len() > 2 { a[2..].to_vec() } else { self.frames.last().expect("frame").args.clone() };
        let mut ind: usize = self.get("OPTIND").and_then(|x| x.parse().ok()).unwrap_or(1).max(1);
        let mut pos: usize = self.get("_KW_OPTPOS").and_then(|x| x.parse().ok()).unwrap_or(1);
        let Some(cur) = args.get(ind - 1).cloned() else {
            self.set_var(var, "?".into())?;
            return Ok(1);
        };
        if !cur.starts_with('-') || cur == "-" || cur == "--" {
            if cur == "--" {
                self.set_var("OPTIND", (ind + 1).to_string())?;
            }
            self.set_var(var, "?".into())?;
            return Ok(1);
        }
        let ch = cur[pos..].chars().next().unwrap_or('?');
        let takes = spec.find(ch).is_some_and(|k| spec[k + ch.len_utf8()..].starts_with(':'));
        if spec.contains(ch) {
            self.set_var(var, ch.to_string())?;
        } else {
            self.set_var(var, "?".into())?;
            if !spec.starts_with(':') {
                self.write_err(&format!("illegal option -- {ch}\n"));
            }
        }
        if takes {
            let rest = &cur[pos + ch.len_utf8()..];
            if !rest.is_empty() {
                self.set_var("OPTARG", rest.to_string())?;
                ind += 1;
            } else {
                self.set_var("OPTARG", args.get(ind).cloned().unwrap_or_default())?;
                ind += 2;
            }
            pos = 1;
        } else if pos + ch.len_utf8() >= cur.len() {
            ind += 1;
            pos = 1;
        } else {
            pos += ch.len_utf8();
        }
        self.set_var("OPTIND", ind.to_string())?;
        self.vars.insert("_KW_OPTPOS".into(), Var::str(pos.to_string()));
        Ok(0)
    }

    // ---------------------------------------------------------------- tests

    /// `test` / `[` on expanded arguments.
    fn test(&mut self, a: &[String]) -> Result<bool, Flow> {
        let toks: Vec<(String, bool)> = a.iter().map(|s| (s.clone(), false)).collect();
        if toks.is_empty() {
            return Ok(false);
        }
        let mut i = 0;
        self.t_or(&toks, &mut i, false)
    }

    /// `[[ … ]]`: words expanded without splitting; `==` / `!=` right sides are patterns.
    fn cond_expr(&mut self, toks: &[CondTok]) -> Result<bool, Flow> {
        let mut v: Vec<(String, bool)> = vec![];
        let mut pats: HashMap<usize, Vec<(char, bool)>> = HashMap::new();
        for t in toks {
            match t {
                CondTok::Op(o) => v.push((o.clone(), true)),
                CondTok::Word(w) => {
                    let after_op = matches!(v.last().map(|x| x.0.as_str()), Some("==" | "=" | "!=")) && v.len() >= 2;
                    if after_op {
                        pats.insert(v.len(), self.pattern(w)?);
                    }
                    v.push((self.word_str(w)?, false));
                }
            }
        }
        self.pats = pats;
        let mut i = 0;
        let r = self.t_or(&v, &mut i, true);
        self.pats.clear();
        r
    }

    fn t_or(&mut self, t: &[(String, bool)], i: &mut usize, dbl: bool) -> Result<bool, Flow> {
        let mut v = self.t_and(t, i, dbl)?;
        while *i < t.len() && ((dbl && t[*i].1 && t[*i].0 == "||") || (!dbl && t[*i].0 == "-o")) {
            *i += 1;
            let r = self.t_and(t, i, dbl)?;
            v = v || r;
        }
        Ok(v)
    }

    fn t_and(&mut self, t: &[(String, bool)], i: &mut usize, dbl: bool) -> Result<bool, Flow> {
        let mut v = self.t_not(t, i, dbl)?;
        while *i < t.len() && ((dbl && t[*i].1 && t[*i].0 == "&&") || (!dbl && t[*i].0 == "-a")) {
            *i += 1;
            let r = self.t_not(t, i, dbl)?;
            v = v && r;
        }
        Ok(v)
    }

    fn t_not(&mut self, t: &[(String, bool)], i: &mut usize, dbl: bool) -> Result<bool, Flow> {
        let op = |k: usize, s: &str| t.get(k).is_some_and(|x| x.0 == s && (x.1 || !dbl));
        if op(*i, "!") && t.len() - *i > 1 {
            *i += 1;
            return Ok(!self.t_not(t, i, dbl)?);
        }
        if op(*i, "(") {
            *i += 1;
            let v = self.t_or(t, i, dbl)?;
            if op(*i, ")") {
                *i += 1;
            }
            return Ok(v);
        }
        self.t_prim(t, i, dbl)
    }

    fn t_prim(&mut self, t: &[(String, bool)], i: &mut usize, dbl: bool) -> Result<bool, Flow> {
        const BIN: &[&str] = &["=", "==", "!=", "<", ">", "-eq", "-ne", "-lt", "-le", "-gt", "-ge", "=~", "-nt", "-ot", "-ef"];
        if let Some(op) = t.get(*i + 1).map(|x| x.0.clone())
            && BIN.contains(&op.as_str())
            && t.get(*i + 2).is_some()
        {
            let (l, r) = (t[*i].0.clone(), t[*i + 2].0.clone());
            let ri = *i + 2;
            *i += 3;
            return Ok(match op.as_str() {
                "=" | "==" | "!=" => {
                    let eq = match self.pats.get(&ri) {
                        Some(p) if dbl => glob::matches(p, &l),
                        _ => l == r,
                    };
                    if op == "!=" { !eq } else { eq }
                }
                "<" => l < r,
                ">" => l > r,
                "=~" => self.regex(&l, &r)?,
                "-nt" | "-ot" | "-ef" => {
                    let line = format!("[ {} {op} {} ]", quote(&absolute(&self.cwd, &l)), quote(&absolute(&self.cwd, &r)));
                    self.ran += 1;
                    let cwd = self.cwd.clone();
                    self.runner.sh(&line, &cwd, &[], "").is_ok_and(|o| o.code == 0)
                }
                _ => {
                    let (a, b) = if dbl {
                        (self.arith(&l)?, self.arith(&r)?)
                    } else {
                        match (l.trim().parse::<i64>(), r.trim().parse::<i64>()) {
                            (Ok(a), Ok(b)) => (a, b),
                            (a, _) => {
                                let bad = if a.is_err() { l.clone() } else { r.clone() };
                                self.error(&format!("{bad}: integer expression expected"));
                                return Ok(false);
                            }
                        }
                    };
                    match op.as_str() {
                        "-eq" => a == b,
                        "-ne" => a != b,
                        "-lt" => a < b,
                        "-le" => a <= b,
                        "-gt" => a > b,
                        _ => a >= b,
                    }
                }
            });
        }
        if let Some(op) = t.get(*i).map(|x| x.0.clone())
            && op.len() == 2
            && op.starts_with('-')
            && t.get(*i + 1).is_some_and(|x| !x.1)
        {
            let arg = t[*i + 1].0.clone();
            *i += 2;
            return self.unary(&op, &arg);
        }
        // One word: true when not empty.
        let v = t.get(*i).is_some_and(|s| !s.0.is_empty());
        *i += 1;
        Ok(v)
    }

    fn unary(&mut self, op: &str, arg: &str) -> Result<bool, Flow> {
        Ok(match op {
            "-n" => !arg.is_empty(),
            "-z" => arg.is_empty(),
            "-v" => self.vars.contains_key(arg),
            "-o" => match arg {
                "errexit" => self.errexit,
                "nounset" => self.nounset,
                "xtrace" => self.xtrace,
                "pipefail" => self.pipefail,
                _ => false,
            },
            "-t" => false,
            _ => {
                let abs = absolute(&self.cwd, arg);
                match self.vfs.get(&abs) {
                    Some(Entry::Deleted) => false,
                    Some(Entry::Dir) => matches!(op, "-e" | "-d" | "-r" | "-w" | "-x"),
                    Some(Entry::File(t)) => match op {
                        "-e" | "-f" | "-r" | "-w" => true,
                        "-s" => !t.is_empty(),
                        _ => false,
                    },
                    None => self.real_exists(&abs, op),
                }
            }
        })
    }

    /// `[[ s =~ re ]]`: an extended regex, matched by this machine's bash (a
    /// pure computation: nothing of the script runs); sets BASH_REMATCH.
    fn regex(&mut self, s: &str, re: &str) -> Result<bool, Flow> {
        let o = studio_sys::process::command("bash")
            .args(["-c", r#"[[ $1 =~ $2 ]] && printf '%s\0' "${BASH_REMATCH[@]}""#, "_", s, re])
            .output()
            .map_err(|e| Flow::Fatal(format!("=~ needs bash on this machine: {e}")))?;
        let ok = o.status.success();
        let mut m = BTreeMap::new();
        if ok {
            let out = String::from_utf8_lossy(&o.stdout).into_owned();
            let parts: Vec<&str> = out.split('\0').collect();
            for (i, x) in parts[..parts.len().saturating_sub(1)].iter().enumerate() {
                m.insert(i as i64, x.to_string());
            }
        }
        self.vars.insert("BASH_REMATCH".into(), Var { val: Value::Arr(m), exported: false, readonly: false, integer: false });
        Ok(ok)
    }

    // ---------------------------------------------------------------- expansion

    /// Words → fields (brace-expanded, split, globbed).
    fn words(&mut self, ws: &[Word]) -> Result<Vec<String>, Flow> {
        let mut out = vec![];
        for w in ws {
            for w in brace_words(w) {
                for f in self.fields(&w)? {
                    if glob::has_glob(&f) {
                        let found = self.glob(&f);
                        if !found.is_empty() {
                            out.extend(found);
                            continue;
                        }
                    }
                    out.push(f.into_iter().map(|c| c.0).collect());
                }
            }
        }
        Ok(out)
    }

    /// A word as one string (assignments, `[[ ]]`, redirection targets, case words).
    fn word_str(&mut self, w: &Word) -> Result<String, Flow> {
        let mut s = String::new();
        for (k, p) in w.parts.iter().enumerate() {
            s.push_str(&self.part_str(p, k > 0)?);
        }
        Ok(s)
    }

    /// A word as a pattern: quoted parts literal.
    fn pattern(&mut self, w: &Word) -> Result<Vec<(char, bool)>, Flow> {
        let mut v = vec![];
        for p in &w.parts {
            match p {
                Part::Lit(t) => v.extend(t.chars().map(|c| (c, true))),
                Part::Quoted(t) => v.extend(glob::literal(t)),
                Part::Double(_) => {
                    let s = self.part_str(p, true)?;
                    v.extend(glob::literal(&s));
                }
                other => {
                    let s = self.part_str(other, false)?;
                    v.extend(s.chars().map(|c| (c, true)));
                }
            }
        }
        Ok(v)
    }

    /// One part as text. `inner`: not at the start of a word (no `~`).
    fn part_str(&mut self, p: &Part, inner: bool) -> Result<String, Flow> {
        Ok(match p {
            Part::Lit(t) => {
                if !inner && t.starts_with('~') {
                    self.tilde(t)
                } else {
                    t.clone()
                }
            }
            Part::Quoted(t) => t.clone(),
            Part::Double(ps) => {
                let mut s = String::new();
                for p in ps {
                    s.push_str(&self.part_str(p, true)?);
                }
                s
            }
            Part::Param(pp) => {
                let star = pp.name == "*" || pp.index.as_ref().and_then(|w| w.plain()).as_deref() == Some("*");
                let sep = if star { self.ifs_first() } else { " ".into() };
                self.param_exp(pp)?.join(&sep)
            }
            Part::Command(cmds) => self.command_sub(cmds)?,
            Part::Arith(e) => {
                let e = self.expand_arith_text(e)?;
                self.arith(&e)?.to_string()
            }
        })
    }

    fn ifs_first(&self) -> String {
        self.get("IFS").and_then(|s| s.chars().next()).map(|c| c.to_string()).unwrap_or_default()
    }

    fn tilde(&self, t: &str) -> String {
        let (head, rest) = t.split_at(t.find('/').unwrap_or(t.len()));
        match head {
            "~" => format!("{}{rest}", self.get("HOME").unwrap_or_default()),
            "~+" => format!("{}{rest}", self.cwd),
            "~-" => format!("{}{rest}", self.get("OLDPWD").unwrap_or_default()),
            _ => t.to_string(),
        }
    }

    /// `$(…)`: its output without the trailing newlines; its status becomes `$?`.
    fn command_sub(&mut self, cmds: &Arc<Vec<Cmd>>) -> Result<String, Flow> {
        let cmds = cmds.clone();
        // Inside, `$?` starts as the status before it and then follows its own
        // commands; afterwards it is the substitution's.
        if let Some(before) = self.status_before.take() {
            self.status = before;
        }
        let (out, r) = self.capture(|s| s.subshell(|s| s.list(&cmds)));
        match r {
            Ok(st) => self.status = st,
            Err(Flow::Stop) => return Err(Flow::Stop),
            Err(Flow::Fatal(e)) => return Err(Flow::Fatal(e)),
            Err(_) => {}
        }
        Ok(out.trim_end_matches('\n').to_string())
    }

    /// `$x` / `$(…)` inside `$(( ))` and `(( ))`: expanded first (bare names stay names).
    fn expand_arith_text(&mut self, e: &str) -> Result<String, Flow> {
        if !e.contains('$') && !e.contains('`') {
            return Ok(e.to_string());
        }
        let w = parse::parse_word_text(e, self.line, true).map_err(Flow::Fatal)?;
        self.word_str(&w)
    }

    /// The fields of a word, before globbing.
    fn fields(&mut self, w: &Word) -> Result<Vec<Field>, Flow> {
        let mut fields: Vec<Field> = vec![];
        let mut cur: Field = vec![];
        // A field has started (quotes make an empty one).
        let mut has = false;
        let ifs = self.get("IFS").unwrap_or_else(|| " \t\n".into());
        for (pi, p) in w.parts.iter().enumerate() {
            match p {
                Part::Lit(t) => {
                    let t = if pi == 0 && t.starts_with('~') { self.tilde(t) } else { t.clone() };
                    cur.extend(t.chars().map(|c| (c, matches!(c, '*' | '?' | '['))));
                    has = true;
                }
                Part::Quoted(t) => {
                    cur.extend(glob::literal(t));
                    has = true;
                }
                Part::Double(ps) => {
                    has = true;
                    for ip in ps {
                        // "$@" / "${a[@]}": one field per item.
                        if let Part::Param(pp) = ip
                            && is_multi(pp)
                        {
                            let items = self.param_exp(pp)?;
                            if items.is_empty() && ps.len() == 1 && w.parts.len() == 1 {
                                has = false;
                            }
                            for (k, it) in items.iter().enumerate() {
                                if k > 0 {
                                    fields.push(std::mem::take(&mut cur));
                                }
                                cur.extend(glob::literal(it));
                            }
                            continue;
                        }
                        let s = self.part_str(ip, true)?;
                        cur.extend(glob::literal(&s));
                    }
                }
                Part::Param(pp) => {
                    let items = self.param_exp(pp)?;
                    for (k, it) in items.iter().enumerate() {
                        if k > 0 && !cur.is_empty() {
                            fields.push(std::mem::take(&mut cur));
                        }
                        split_into(it, &ifs, &mut fields, &mut cur, &mut has);
                    }
                }
                Part::Command(_) | Part::Arith(_) => {
                    let s = self.part_str(p, true)?;
                    split_into(&s, &ifs, &mut fields, &mut cur, &mut has);
                }
            }
        }
        if has || !cur.is_empty() {
            fields.push(cur);
        }
        Ok(fields)
    }

    /// File names matching a field (on the target, with the simulated changes).
    fn glob(&mut self, f: &Field) -> Vec<String> {
        // Relative patterns against the script's folder (which may exist only
        // in the simulation): absolute, `.` / `..` resolved by name.
        let rel = f.first().is_none_or(|c| c.0 != '/');
        let prefix = format!("{}/", self.cwd.trim_end_matches('/'));
        let full: Field = if rel { prefix.chars().map(|c| (c, false)).chain(f.iter().copied()).collect() } else { f.clone() };
        let mut comps: Vec<Field> = vec![];
        for comp in full.split(|c| c.0 == '/') {
            let text: String = comp.iter().map(|c| c.0).collect();
            match text.as_str() {
                "" | "." => {}
                ".." => {
                    comps.pop();
                }
                _ => comps.push(comp.to_vec()),
            }
        }
        let mut abs: Field = vec![];
        for c in &comps {
            abs.push(('/', false));
            abs.extend(c.iter().copied());
        }
        // How the names are shown: as the script wrote them.
        let shown_prefix: String = {
            let t: String = f.iter().map(|c| c.0).collect();
            t.rsplit_once('/').map(|(d, _)| format!("{d}/")).unwrap_or_default()
        };
        let real_dir: String = {
            let t: String = abs.iter().map(|c| c.0).collect();
            t.rsplit_once('/').map(|(d, _)| format!("{d}/")).unwrap_or_default()
        };
        let f = &abs;
        // The pattern as a shell word: literal parts quoted.
        let mut word = String::new();
        let mut lit = String::new();
        for (c, active) in f {
            if *active {
                if !lit.is_empty() {
                    word.push_str(&quote(&lit));
                    lit.clear();
                }
                word.push(*c);
            } else {
                lit.push(*c);
            }
        }
        if !lit.is_empty() {
            word.push_str(&quote(&lit));
        }
        let line = format!("for f in {word}; do if [ -e \"$f\" ] || [ -L \"$f\" ]; then printf '%s\\0' \"$f\"; fi; done");
        self.ran += 1;
        let cwd = self.cwd.clone();
        let mut found: Vec<String> = match self.runner.sh(&line, &cwd, &[], "") {
            Ok(o) => o.stdout.split('\0').filter(|s| !s.is_empty()).map(|s| s.to_string()).collect(),
            Err(_) => vec![],
        };
        // Simulated changes: deleted names go, created ones come.
        let base_dir = real_dir.trim_end_matches('/').to_string();
        let base_dir = if base_dir.is_empty() { "/".to_string() } else { base_dir };
        found.retain(|n| !matches!(self.vfs.get(n), Some(Entry::Deleted)));
        let name_pat: Vec<(char, bool)> = match f.iter().rposition(|c| c.0 == '/') {
            Some(k) => f[k + 1..].to_vec(),
            None => f.clone(),
        };
        let extra: Vec<String> = self
            .vfs
            .children(&base_dir)
            .into_iter()
            .filter(|(name, e)| **e != Entry::Deleted && glob::matches(&name_pat, name))
            .map(|(name, _)| format!("{real_dir}{name}"))
            .collect();
        for e in extra {
            if !found.contains(&e) {
                found.push(e);
            }
        }
        // Back to the script's spelling (`../a.txt`, `*.txt` → `a.txt`).
        let mut found: Vec<String> = found.into_iter().map(|n| match n.strip_prefix(&real_dir) {
            Some(rest) if !rest.contains('/') => format!("{shown_prefix}{rest}"),
            _ => n,
        }).collect();
        found.sort();
        found
    }

    /// `${…}`: the value(s).
    fn param_exp(&mut self, p: &Param) -> Result<Vec<String>, Flow> {
        let index = match &p.index {
            Some(w) => Some(self.word_str(w)?),
            None => None,
        };
        if p.indirect && matches!(index.as_deref(), Some("@" | "*")) {
            // ${!a[@]}: the keys.
            return Ok(match self.vars.get(&p.name).map(|v| &v.val) {
                Some(Value::Arr(m)) => m.keys().map(|k| (k + self.zsh as i64).to_string()).collect(),
                Some(Value::Assoc(m)) => m.iter().map(|(k, _)| k.clone()).collect(),
                Some(Value::Str(_)) => vec!["0".into()],
                None => vec![],
            });
        }
        // ${!x}: the variable whose name x holds.
        let name = if p.indirect { self.param(&p.name)?.unwrap_or_default() } else { p.name.clone() };
        let (vals, set, multi): (Vec<String>, bool, bool) = match index.as_deref() {
            Some("@" | "*") => match self.vars.get(&name).map(|v| v.val.clone()) {
                Some(Value::Arr(m)) => (m.values().cloned().collect(), true, true),
                Some(Value::Assoc(m)) => (m.into_iter().map(|(_, v)| v).collect(), true, true),
                Some(Value::Str(s)) => (vec![s], true, true),
                None => (vec![], false, true),
            },
            Some(ix) => match self.vars.get(&name).map(|v| v.val.clone()) {
                Some(Value::Assoc(m)) => match m.into_iter().find(|(k, _)| k == ix) {
                    Some((_, v)) => (vec![v], true, false),
                    None => (vec![String::new()], false, false),
                },
                Some(Value::Arr(m)) => {
                    let i = self.arith(ix)?;
                    if self.zsh && i == 0 {
                        return Ok(vec![String::new()]);
                    }
                    let i = self.slot(i);
                    let i = if i < 0 { m.keys().next_back().map(|k| k + 1).unwrap_or(0) + i } else { i };
                    match m.get(&i) {
                        Some(v) => (vec![v.clone()], true, false),
                        None => (vec![String::new()], false, false),
                    }
                }
                Some(Value::Str(s)) => {
                    if self.arith(ix)? == 0 {
                        (vec![s], true, false)
                    } else {
                        (vec![String::new()], false, false)
                    }
                }
                None => (vec![String::new()], false, false),
            },
            None if name == "@" || name == "*" => (self.frames.last().expect("frame").args.clone(), true, true),
            None if self.zsh && matches!(self.vars.get(&name).map(|v| &v.val), Some(Value::Arr(_))) => match self.vars.get(&name).map(|v| v.val.clone()) {
                Some(Value::Arr(m)) => (m.values().cloned().collect(), true, true),
                _ => unreachable!(),
            },
            None => match self.param(&name)? {
                Some(v) => (vec![v], true, false),
                None => (vec![String::new()], false, false),
            },
        };
        if p.length {
            return Ok(vec![if multi { vals.len().to_string() } else { vals.first().map(|v| v.chars().count()).unwrap_or(0).to_string() }]);
        }
        let empty = !set || (!multi && vals.first().is_none_or(|v| v.is_empty())) || (multi && vals.is_empty());
        let Some(op) = p.op.as_deref() else {
            if !set && self.nounset && !multi && name != "@" && name != "*" {
                let m = format!("{name}: unbound variable");
                self.error(&m);
                return Err(Flow::Fatal(m));
            }
            return Ok(vals);
        };
        let arg = |s: &mut Self| -> Result<String, Flow> {
            match &p.arg {
                Some(w) => s.word_str(w),
                None => Ok(String::new()),
            }
        };
        Ok(match op {
            ":-" | "-" => {
                if (op == ":-" && empty) || (op == "-" && !set) {
                    vec![arg(self)?]
                } else {
                    vals
                }
            }
            ":=" | "=" => {
                if (op == ":=" && empty) || (op == "=" && !set) {
                    let v = arg(self)?;
                    self.set_var(&name, v.clone())?;
                    vec![v]
                } else {
                    vals
                }
            }
            ":?" | "?" => {
                if (op == ":?" && empty) || (op == "?" && !set) {
                    let m = arg(self)?;
                    let m = format!("{name}: {}", if m.is_empty() { "parameter null or not set".to_string() } else { m });
                    self.error(&m);
                    return Err(Flow::Fatal(m));
                }
                vals
            }
            ":+" | "+" => {
                if (op == ":+" && !empty) || (op == "+" && set) {
                    vec![arg(self)?]
                } else {
                    vec![]
                }
            }
            "#" | "##" | "%" | "%%" => {
                let pat = match &p.arg {
                    Some(w) => self.pattern(w)?,
                    None => vec![],
                };
                vals.iter()
                    .map(|v| match op {
                        "#" => glob::strip_prefix(v, &pat, false),
                        "##" => glob::strip_prefix(v, &pat, true),
                        "%" => glob::strip_suffix(v, &pat, false),
                        _ => glob::strip_suffix(v, &pat, true),
                    })
                    .collect()
            }
            "/" | "//" | "/#" | "/%" => {
                let pat = match &p.arg {
                    Some(w) => self.pattern(w)?,
                    None => vec![],
                };
                let with = match &p.arg2 {
                    Some(w) => self.word_str(w)?,
                    None => String::new(),
                };
                let anchor = match op {
                    "/#" => Some('#'),
                    "/%" => Some('%'),
                    _ => None,
                };
                vals.iter().map(|v| glob::replace(v, &pat, &with, op == "//", anchor)).collect()
            }
            "^^" => vals.iter().map(|v| v.to_uppercase()).collect(),
            ",," => vals.iter().map(|v| v.to_lowercase()).collect(),
            "^" => vals.iter().map(|v| first_case(v, true)).collect(),
            "," => vals.iter().map(|v| first_case(v, false)).collect(),
            ":" => {
                let off_e = arg(self)?;
                let off = self.arith(&off_e)?;
                let len = match &p.arg2 {
                    Some(w) => {
                        let e = self.word_str(w)?;
                        Some(self.arith(&e)?)
                    }
                    None => None,
                };
                let cut = |n: usize| -> (usize, usize) {
                    let n = n as i64;
                    let start = if off < 0 { (n + off).max(0) } else { off.min(n) };
                    let end = match len {
                        Some(l) if l >= 0 => (start + l).min(n),
                        Some(l) => (n + l).max(start),
                        None => n,
                    };
                    (start as usize, end as usize)
                };
                if multi {
                    let (s, e) = cut(vals.len());
                    vals[s..e].to_vec()
                } else {
                    let v: Vec<char> = vals.first().cloned().unwrap_or_default().chars().collect();
                    let (s, e) = cut(v.len());
                    vec![v[s..e].iter().collect()]
                }
            }
            _ => vals,
        })
    }
}

/// Unquoted expansion text: split on IFS into the fields being built.
fn split_into(s: &str, ifs: &str, fields: &mut Vec<Field>, cur: &mut Field, has: &mut bool) {
    if ifs.is_empty() {
        cur.extend(s.chars().map(|c| (c, matches!(c, '*' | '?' | '['))));
        *has |= !s.is_empty();
        return;
    }
    for c in s.chars() {
        if ifs.contains(c) {
            if !cur.is_empty() || (!c.is_whitespace() && *has) {
                fields.push(std::mem::take(cur));
            }
            *has = false;
        } else {
            cur.push((c, matches!(c, '*' | '?' | '[')));
            *has = true;
        }
    }
}

/// `"$@"` / `"${a[@]}"`: one field per item.
fn is_multi(pp: &Param) -> bool {
    !pp.length && !pp.indirect && (pp.name == "@" && pp.index.is_none() || pp.index.as_ref().and_then(|w| w.plain()).as_deref() == Some("@")) && !matches!(pp.op.as_deref(), Some(":-" | "-" | ":+" | "+" | ":=" | "=" | ":?" | "?"))
}

/// Brace expansion on the unquoted literal parts of a word.
fn brace_words(w: &Word) -> Vec<Word> {
    for (k, p) in w.parts.iter().enumerate() {
        if let Part::Lit(t) = p
            && t.contains('{')
            && (t.contains(',') || t.contains(".."))
        {
            let ex = glob::braces(t);
            if ex.len() > 1 {
                return ex
                    .into_iter()
                    .flat_map(|e| {
                        let mut nw = w.clone();
                        nw.parts[k] = Part::Lit(e);
                        brace_words(&nw)
                    })
                    .collect();
            }
        }
    }
    vec![w.clone()]
}

fn first_case(s: &str, upper: bool) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => {
            let f: String = if upper { f.to_uppercase().collect() } else { f.to_lowercase().collect() };
            f + c.as_str()
        }
        None => String::new(),
    }
}

fn split_ifs(s: &str, ifs: &str) -> Vec<String> {
    s.split(|c: char| ifs.contains(c)).filter(|x| !x.is_empty()).map(str::to_string).collect()
}

fn show(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Arr(m) => format!("({})", m.iter().map(|(k, v)| format!("[{k}]={}", quote(v))).collect::<Vec<_>>().join(" ")),
        Value::Assoc(m) => format!("({})", m.iter().map(|(k, v)| format!("[{k}]={}", quote(v))).collect::<Vec<_>>().join(" ")),
    }
}

fn to_val(v: &Value) -> Val {
    match v {
        Value::Str(s) => Val::Str(s.clone()),
        Value::Arr(m) => Val::List(m.values().map(|x| Val::Str(x.clone())).collect()),
        Value::Assoc(m) => Val::Map(m.iter().map(|(k, x)| (k.clone(), Val::Str(x.clone()))).collect()),
    }
}

fn is_builtin(n: &str) -> bool {
    matches!(
        n,
        ":" | "true" | "false" | "echo" | "printf" | "cd" | "pwd" | "pushd" | "popd" | "dirs" | "export" | "declare" | "typeset" | "local" | "readonly" | "unset" | "shift" | "set" | "shopt" | "return" | "exit" | "break" | "continue" | "test" | "[" | "read" | "mapfile" | "readarray" | "let" | "eval" | "source" | "." | "trap" | "type" | "command" | "builtin" | "exec" | "getopts" | "wait" | "umask" | "hash" | "alias" | "unalias" | "sleep"
    )
}

/// `echo -e` / `printf %b` escapes.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some('a') => out.push('\x07'),
            Some('b') => out.push('\x08'),
            Some('e') => out.push('\x1b'),
            Some('c') => break,
            Some('0') => {
                let mut n = 0u32;
                for _ in 0..3 {
                    match it.peek().and_then(|c| c.to_digit(8)) {
                        Some(d) => {
                            n = n * 8 + d;
                            it.next();
                        }
                        None => break,
                    }
                }
                out.extend(char::from_u32(n));
            }
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// `printf FORMAT ARGS…` (the format is used again while arguments remain).
pub fn printf(fmt: &str, args: &[String]) -> String {
    let c: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut ai = 0;
    loop {
        let start_ai = ai;
        let mut i = 0;
        while i < c.len() {
            let ch = c[i];
            if ch == '\\' {
                let (s, n) = esc(&c[i..]);
                out.push_str(&s);
                i += n;
                continue;
            }
            if ch != '%' {
                out.push(ch);
                i += 1;
                continue;
            }
            if c.get(i + 1) == Some(&'%') {
                out.push('%');
                i += 2;
                continue;
            }
            // %[flags][width][.precision]conversion
            let mut j = i + 1;
            let mut flags = String::new();
            while j < c.len() && "-+ 0#".contains(c[j]) {
                flags.push(c[j]);
                j += 1;
            }
            let mut width = String::new();
            while j < c.len() && (c[j].is_ascii_digit() || c[j] == '*') {
                width.push(c[j]);
                j += 1;
            }
            let mut prec: Option<String> = None;
            if c.get(j) == Some(&'.') {
                j += 1;
                let mut p = String::new();
                while j < c.len() && c[j].is_ascii_digit() {
                    p.push(c[j]);
                    j += 1;
                }
                prec = Some(p);
            }
            let Some(&conv) = c.get(j) else {
                out.extend(&c[i..]);
                break;
            };
            let w: usize = if width == "*" {
                let v = args.get(ai).and_then(|a| a.parse().ok()).unwrap_or(0);
                ai += 1;
                v
            } else {
                width.parse().unwrap_or(0)
            };
            let a = args.get(ai).cloned().unwrap_or_default();
            ai += 1;
            let num = || -> i64 {
                let t = a.trim();
                if let Some(ch) = t.strip_prefix('\'').or_else(|| t.strip_prefix('"')) {
                    return ch.chars().next().map(|c| c as i64).unwrap_or(0);
                }
                t.parse::<i64>().or_else(|_| t.parse::<f64>().map(|f| f as i64)).unwrap_or(0)
            };
            let body = match conv {
                's' => match &prec {
                    Some(p) => a.chars().take(p.parse().unwrap_or(0)).collect(),
                    None => a.clone(),
                },
                'b' => unescape(&a),
                'q' => quote(&a),
                'c' => a.chars().next().map(|c| c.to_string()).unwrap_or_default(),
                'd' | 'i' => {
                    let n = num();
                    if flags.contains('+') && n >= 0 { format!("+{n}") } else { n.to_string() }
                }
                'u' => (num() as u64).to_string(),
                'x' => format!("{:x}", num()),
                'X' => format!("{:X}", num()),
                'o' => format!("{:o}", num()),
                'f' | 'F' | 'e' | 'g' => {
                    let f: f64 = a.trim().parse().unwrap_or(0.0);
                    let p: usize = prec.as_deref().and_then(|p| p.parse().ok()).unwrap_or(6);
                    match conv {
                        'e' => format!("{f:.p$e}"),
                        'g' => format!("{f}"),
                        _ => format!("{f:.p$}"),
                    }
                }
                _ => {
                    ai -= 1;
                    format!("%{conv}")
                }
            };
            let n = body.chars().count();
            if n < w {
                let pad = w - n;
                if flags.contains('-') {
                    out.push_str(&body);
                    out.push_str(&" ".repeat(pad));
                } else if flags.contains('0') && matches!(conv, 'd' | 'i' | 'f' | 'x' | 'X' | 'o' | 'u') {
                    let (sign, digits) = if body.starts_with('-') || body.starts_with('+') { body.split_at(1) } else { ("", body.as_str()) };
                    out.push_str(sign);
                    out.push_str(&"0".repeat(pad));
                    out.push_str(digits);
                } else {
                    out.push_str(&" ".repeat(pad));
                    out.push_str(&body);
                }
            } else {
                out.push_str(&body);
            }
            i = j + 1;
        }
        if ai >= args.len() || ai == start_ai {
            break;
        }
    }
    out
}

fn esc(c: &[char]) -> (String, usize) {
    match c.get(1) {
        Some('n') => ("\n".into(), 2),
        Some('t') => ("\t".into(), 2),
        Some('r') => ("\r".into(), 2),
        Some('\\') => ("\\".into(), 2),
        Some('"') => ("\"".into(), 2),
        Some('a') => ("\x07".into(), 2),
        Some('e') => ("\x1b".into(), 2),
        Some('0') => ("\0".into(), 2),
        _ => ("\\".into(), 1),
    }
}

// ------------------------------------------------------------------ run / inspect

impl Script for Sh {
    fn run(&mut self) -> Outcome {
        let tree = self.tree.clone();
        let r = self.list(&tree);
        let (code, error) = match r {
            Ok(st) => (st, None),
            Err(Flow::Exit(c)) | Err(Flow::Return(c)) => (c, None),
            Err(Flow::Break(_)) | Err(Flow::Continue(_)) => (self.status, None),
            Err(Flow::Stop) => (self.status, Some("stopped by the debugger".into())),
            Err(Flow::Fatal(e)) => (1, Some(e)),
        };
        self.status = code;
        if let Some(t) = self.traps.remove("EXIT") {
            self.frames.truncate(1);
            let _ = self.run_text(&t, false);
        }
        Outcome { exit_code: code, error, writes: self.writes, ran: self.ran }
    }
}

impl Inspect for Sh {
    fn frames(&self) -> Vec<FrameSnap> {
        let mut out = vec![];
        let n = self.frames.len();
        for (k, f) in self.frames.iter().enumerate().rev() {
            let mut scopes: Vec<(String, Vec<(String, Val)>)> = vec![];
            if k > 0 {
                let locals: Vec<(String, Val)> = f.saved.iter().map(|(name, _)| (name.clone(), self.vars.get(name).map(|v| to_val(&v.val)).unwrap_or(Val::Null))).collect();
                if !locals.is_empty() {
                    scopes.push(("Local".into(), locals));
                }
            }
            let args: Vec<(String, Val)> = f.args.iter().enumerate().map(|(i, a)| (format!("${}", i + 1), Val::Str(a.clone()))).collect();
            // A function's arguments come right after its locals; the script's
            // own ($1, $2… given on the command line) after its variables —
            // the first scope is the one shown open.
            if !args.is_empty() && k > 0 {
                scopes.push(("Arguments".into(), args.clone()));
            }
            if k == n - 1 {
                // The innermost frame shows the script's state too.
                let shadowed: BTreeSet<&String> = self.frames.iter().flat_map(|f| f.saved.iter().map(|(n, _)| n)).collect();
                let script: Vec<(String, Val)> = self
                    .touched
                    .iter()
                    .filter(|n| !shadowed.contains(n) && !n.starts_with("_KW_") && *n != "PWD" && *n != "OLDPWD")
                    .filter_map(|n| self.vars.get(n).map(|v| (n.clone(), to_val(&v.val))))
                    .collect();
                if !script.is_empty() {
                    scopes.push(("Script".into(), script));
                }
                if !args.is_empty() && k == 0 {
                    scopes.push(("Arguments".into(), args.clone()));
                }
                let env: Vec<(String, Val)> = self.env_changes().into_iter().map(|(k, v)| (k, Val::Str(v))).collect();
                if !env.is_empty() {
                    scopes.push(("Environment (changed)".into(), env));
                }
                let mut shell = vec![("$?".to_string(), Val::Int(self.status as i64)), ("PWD".into(), Val::Str(self.cwd.clone()))];
                let opts: Vec<&str> = [("errexit", self.errexit), ("nounset", self.nounset), ("xtrace", self.xtrace), ("pipefail", self.pipefail)].iter().filter(|x| x.1).map(|x| x.0).collect();
                if !opts.is_empty() {
                    shell.push(("set -o".into(), Val::Str(opts.join(" "))));
                }
                if !self.input.is_empty() {
                    shell.push(("input left".into(), Val::List(self.input.iter().map(|l| Val::Str(l.clone())).collect())));
                }
                scopes.push(("Shell".into(), shell));
                if !self.vfs.is_empty() {
                    scopes.push(("Simulated files".into(), self.vfs.summary().into_iter().map(|(p, w)| (p, Val::Str(w))).collect()));
                }
            } else if !args.is_empty() && k == 0 {
                scopes.push(("Arguments".into(), args));
            }
            out.push(FrameSnap { name: f.name.clone(), path: Some(f.path.clone()), line: f.line, scopes, first_index: self.zsh as usize });
        }
        out
    }

    fn evaluate(&mut self, expr: &str) -> Result<Val, String> {
        let t = expr.trim();
        if t.is_empty() {
            return Err("nothing to evaluate".into());
        }
        // `$x`, `${a[@]}`, `$((…))`, `"…"`: a value.
        let value_like = (t.starts_with('$') && !t.contains(' ')) || t.starts_with("$((") || (t.starts_with('"') && t.ends_with('"'));
        if value_like {
            let w = parse::parse_word_text(t, self.line, false)?;
            if let [Part::Param(pp)] = w.parts.as_slice()
                && is_multi(pp)
            {
                let v = self.param_exp(pp).map_err(flow_text)?;
                return Ok(Val::List(v.into_iter().map(Val::Str).collect()));
            }
            return self.word_str(&w).map(Val::Str).map_err(flow_text);
        }
        // A bare variable name: its value.
        if t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && self.vars.contains_key(t) {
            return Ok(self.vars.get(t).map(|v| to_val(&v.val)).unwrap_or(Val::Null));
        }
        // A command: run (writes still simulated); its output.
        self.out.push(String::new());
        self.err_to.push(ErrTo::Out);
        let saved_stepper = std::mem::replace(&mut self.stepper, Stepper::new(false));
        let saved_cond = self.cond;
        self.cond += 1;
        let r = parse::parse(t).map_err(Flow::Fatal).and_then(|tree| self.list_no_hook(&tree));
        self.cond = saved_cond;
        self.stepper = saved_stepper;
        self.err_to.pop();
        let out = self.out.pop().unwrap_or_default();
        match r {
            Ok(st) => {
                self.status = st;
                Ok(Val::Str(if out.is_empty() { format!("(exit status {st})") } else { out.trim_end_matches('\n').to_string() }))
            }
            Err(Flow::Exit(c)) | Err(Flow::Return(c)) => Ok(Val::Str(format!("{out}(exit {c}: ignored in the console)"))),
            Err(e) => Err(flow_text(e)),
        }
    }
}

fn flow_text(f: Flow) -> String {
    match f {
        Flow::Fatal(e) => e,
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
mod tests;
