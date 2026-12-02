//! What the sh and PowerShell interpreters share: values as the debugger
//! shows them, source positions, breakpoints, stepping, and the events the
//! Events window lists.

use std::path::PathBuf;

/// A value as the Variables view shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(String),
    List(Vec<Val>),
    /// An object / hashtable / associative array: its fields in order.
    Map(Vec<(String, Val)>),
}

impl Val {
    pub fn display(&self) -> String {
        match self {
            Val::Null => "$null".into(),
            Val::Bool(b) => if *b { "True" } else { "False" }.into(),
            Val::Int(i) => i.to_string(),
            Val::Num(n) => n.to_string(),
            Val::Str(s) => format!("\"{s}\""),
            Val::List(l) => format!("({} items) {}", l.len(), l.iter().take(5).map(|v| v.short()).collect::<Vec<_>>().join(" ")),
            Val::Map(m) => format!("{{{}}}", m.iter().take(4).map(|(k, v)| format!("{k}={}", v.short())).collect::<Vec<_>>().join("; ")),
        }
    }

    fn short(&self) -> String {
        match self {
            Val::Str(s) => s.clone(),
            Val::List(l) => format!("[{}]", l.len()),
            Val::Map(_) => "{…}".into(),
            v => v.display(),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Val::Null => "null",
            Val::Bool(_) => "bool",
            Val::Int(_) => "int",
            Val::Num(_) => "double",
            Val::Str(_) => "string",
            Val::List(_) => "array",
            Val::Map(_) => "object",
        }
    }
}

/// A source position: which script, which line (1-based), which function.
#[derive(Clone, Debug, PartialEq)]
pub struct Loc {
    pub path: Option<PathBuf>,
    pub line: u32,
    pub frame: String,
}

/// A breakpoint at a location, as the debugger set it.
#[derive(Clone, Debug, PartialEq)]
pub enum Bp {
    No,
    Yes,
    /// Pause only when this condition is true (an expression of the script's language).
    When(String),
    /// Logpoint: print the message (`{expr}` expanded) and go on.
    Log(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Resume {
    Continue,
    StepIn,
    StepOver,
    StepOut,
    Stop,
}

/// Something the user should see as it happens.
#[derive(Clone, Debug)]
pub enum Event {
    /// A read-only command ran for real (where: "local", "ssh web-1", "docker app").
    Ran { at: Loc, command: String, output: String, code: i32, place: String, note: String },
    /// A command that changes something: NOT run; what it would do.
    Write { at: Loc, command: String, effect: String, place: String },
    /// What the script prints (echo, printf, Write-Host…).
    Output { text: String, error: bool },
    /// Something the simulator did not do, and why.
    Skipped { at: Loc, what: String },
}

/// One frame of the call stack as shown.
#[derive(Clone, Debug)]
pub struct FrameSnap {
    pub name: String,
    pub path: Option<PathBuf>,
    pub line: u32,
    /// (scope name, variables) — innermost scope first.
    pub scopes: Vec<(String, Vec<(String, Val)>)>,
    /// The language's first array index: elements are shown as `[1]`, `[2]`…
    /// in zsh, `[0]`… elsewhere.
    pub first_index: usize,
}

/// The paused interpreter, as the debugger sees it.
pub trait Inspect {
    fn frames(&self) -> Vec<FrameSnap>;
    /// The debug console: an expression or a command of the script's
    /// language (`$x`, `x=5`, `$a.Count`). Writes are simulated as in the script.
    fn evaluate(&mut self, expr: &str) -> Result<Val, String>;
}

/// The debugger side: decides pauses and receives events.
pub trait Control: Send {
    fn breakpoint(&mut self, loc: &Loc) -> Bp;
    /// Paused before the statement at `loc`. Blocks until the user resumes.
    fn pause(&mut self, reason: &str, view: &mut dyn Inspect) -> Resume;
    fn event(&mut self, e: Event);
}

/// How a run ended.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub exit_code: i32,
    pub error: Option<String>,
    /// Commands that were not run because they change something.
    pub writes: usize,
    /// Read-only commands that ran.
    pub ran: usize,
}

/// Step / breakpoint bookkeeping, the same for both interpreters: call
/// [`Stepper::reason`] before each statement with the call depth.
#[derive(Debug)]
pub struct Stepper {
    mode: Resume,
    /// The depth when the step began.
    depth: usize,
    /// The last line paused at (a line holding `a; b` pauses once).
    last: Option<(Option<PathBuf>, u32, usize)>,
}

impl Stepper {
    pub fn new(stop_on_entry: bool) -> Self {
        Stepper { mode: if stop_on_entry { Resume::StepIn } else { Resume::Continue }, depth: 0, last: None }
    }

    /// Pause here? The reason ("entry", "step", "breakpoint") or None.
    /// `bp_hit`: a breakpoint on this line whose condition holds.
    pub fn reason(&mut self, loc: &Loc, depth: usize, bp_hit: bool) -> Option<&'static str> {
        let here = (loc.path.clone(), loc.line, depth);
        if self.last.as_ref() == Some(&here) {
            return None;
        }
        let r = if bp_hit {
            Some("breakpoint")
        } else {
            match self.mode {
                Resume::StepIn => Some(if self.last.is_none() { "entry" } else { "step" }),
                Resume::StepOver if depth <= self.depth => Some("step"),
                Resume::StepOut if depth < self.depth => Some("step"),
                _ => None,
            }
        };
        if r.is_some() {
            self.last = Some(here);
        } else if self.last.as_ref().is_some_and(|l| l.1 != loc.line || l.2 != depth) {
            self.last = None;
        }
        r
    }

    /// The user resumed with `r` at `depth`.
    pub fn resumed(&mut self, r: Resume, depth: usize) {
        self.mode = r;
        self.depth = depth;
    }
}

/// `{expr}` in a logpoint message, expanded by `eval`.
pub fn expand_log(msg: &str, mut eval: impl FnMut(&str) -> String) -> String {
    let mut out = String::new();
    let mut rest = msg;
    while let Some(a) = rest.find('{') {
        out.push_str(&rest[..a]);
        match rest[a + 1..].find('}') {
            Some(b) => {
                out.push_str(&eval(&rest[a + 1..a + 1 + b]));
                rest = &rest[a + 1 + b + 1..];
            }
            None => {
                out.push_str(&rest[a..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Text cut for an event (the Events window shows a summary).
pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}… ({} bytes)", &s[..end], s.len())
}

/// Everything an interpreter needs to start.
pub struct Setup {
    pub path: PathBuf,
    pub text: String,
    /// `$1 …` / `$args`.
    pub args: Vec<String>,
    pub runner: crate::target::Runner,
    /// The environment the script starts with (the target's, plus the configuration's `env`).
    pub env: Vec<(String, String)>,
    pub cwd: String,
    /// Lines `read` / `Read-Host` take, in order (then empty input).
    pub input: Vec<String>,
    /// More commands to treat as read-only (`readCommands`).
    pub reads: Vec<String>,
    pub stop_on_entry: bool,
    pub control: Box<dyn Control>,
}

/// A script loaded and ready to run.
pub trait Script: Send {
    fn run(&mut self) -> Outcome;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(line: u32) -> Loc {
        Loc { path: None, line, frame: "main".into() }
    }

    #[test]
    fn stepping_over_and_out() {
        let mut s = Stepper::new(true);
        assert_eq!(s.reason(&at(1), 0, false), Some("entry"));
        assert_eq!(s.reason(&at(1), 0, false), None, "same line, once");
        s.resumed(Resume::StepOver, 0);
        assert_eq!(s.reason(&at(5), 1, false), None, "inside a function: stepped over");
        assert_eq!(s.reason(&at(2), 0, false), Some("step"));
        s.resumed(Resume::StepIn, 0);
        assert_eq!(s.reason(&at(5), 1, false), Some("step"));
        s.resumed(Resume::StepOut, 1);
        assert_eq!(s.reason(&at(6), 1, false), None);
        assert_eq!(s.reason(&at(3), 0, false), Some("step"));
        s.resumed(Resume::Continue, 0);
        assert_eq!(s.reason(&at(4), 0, false), None);
        assert_eq!(s.reason(&at(9), 0, true), Some("breakpoint"));
    }

    #[test]
    fn logpoints_and_clips() {
        assert_eq!(expand_log("x={x} y={y}", |e| e.to_uppercase()), "x=X y=Y");
        assert_eq!(clip("abcdef", 3), "abc… (6 bytes)");
    }
}
