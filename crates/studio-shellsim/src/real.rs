//! **Debug (runs for real)**: a bash script run by bash itself, stepped
//! with breakpoints. It really runs, so every command has its real effect.
//! Simulating is the safe way; this is for when the real effect is wanted.
//!
//! No extra debugger is needed: bash runs a small prelude that sets a
//! `DEBUG` trap. Before each command, the trap writes where it is to a FIFO
//! and waits for kernway's answer on another one. While it waits, kernway
//! can ask for the call stack, the variables, or run code in the script's
//! context. Breakpoints, stepping and the views are those of the simulator
//! ([`super::core::Stepper`], the same adapter), so both modes behave alike.
//!
//! Needs bash (3.2 or newer) on this machine; the script runs here.

use super::core::{Bp, Control, Event, FrameSnap, Inspect, Loc, Outcome, Resume, Stepper, Val, expand_log};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};

/// The prelude bash runs before the script (`$1`: the script, then its arguments).
const PRELUDE: &str = r#"
exec 8>"$KW_TO" 7<"$KW_FROM"
__kw_script=$1; shift
__kw_prelude=${BASH_SOURCE[0]}
__kw_trap() {
  local __kw_l=$1 __kw_s=${BASH_SOURCE[1]} __kw_d=${#FUNCNAME[@]} __kw_c __kw_i __kw_n
  [ "$__kw_s" = "$__kw_prelude" ] && return 0
  case ${FUNCNAME[1]} in __kw_*) return 0;; esac
  printf 'at %s %s %s %s\n' "$__kw_l" "$__kw_d" "${FUNCNAME[1]}" "$__kw_s" >&8
  while IFS= read -r __kw_c <&7; do
    case $__kw_c in
      go) return 0 ;;
      stack)
        for ((__kw_i=1; __kw_i<${#FUNCNAME[@]}; __kw_i++)); do
          printf 'f %s %s %s\n' "${FUNCNAME[__kw_i]}" "${BASH_LINENO[__kw_i-1]}" "${BASH_SOURCE[__kw_i]}" >&8
        done
        echo end >&8 ;;
      vars)
        for __kw_n in $(compgen -v); do
          case $__kw_n in __kw_*|BASH_*|FUNCNAME|PIPESTATUS|COMP_*|_) continue;; esac
          if declare -p "$__kw_n" 2>/dev/null | grep -q '^declare -[a-zA-Z]*[aA]'; then
            eval "printf 'a %s %s\n' \"\$__kw_n\" \"\${#$__kw_n[@]}\"" >&8
            eval "for __kw_i in \"\${!$__kw_n[@]}\"; do printf 'e %q %q\n' \"\$__kw_i\" \"\${$__kw_n[\$__kw_i]}\"; done" >&8
          else
            printf 'v %s %q\n' "$__kw_n" "${!__kw_n}" >&8
          fi
        done
        printf 'v ? %q\n' "$__kw_status" >&8
        echo end >&8 ;;
      eval\ *)
        eval "${__kw_c#eval }" >&8 2>&8
        __kw_r=$?
        printf '\nend %s\n' "$__kw_r" >&8 ;;
    esac
  done
}
set -o functrace
trap '__kw_status=$?; __kw_trap $LINENO' DEBUG
source "$__kw_script" "$@"
"#;

/// One position reported by the trap.
struct At {
    line: u32,
    path: PathBuf,
}

/// The running bash and its two FIFOs.
struct Bash {
    child: Child,
    to: std::fs::File,
    from: BufReader<std::fs::File>,
    dir: PathBuf,
    env0: HashMap<String, String>,
    last: Option<At>,
}

impl Bash {
    fn send(&mut self, s: &str) -> Result<(), String> {
        writeln!(self.to, "{s}").map_err(|e| format!("bash stopped: {e}"))
    }

    fn line(&mut self) -> Option<String> {
        read_protocol_line(&mut self.from)
    }

    /// Lines up to `end…` (returned too).
    fn until_end(&mut self) -> (Vec<String>, String) {
        let mut v = vec![];
        while let Some(l) = self.line() {
            if l == "end" || l.starts_with("end ") {
                return (v, l);
            }
            v.push(l);
        }
        (v, "end".into())
    }
}

/// `%q`-quoted text back to the value (`'a b'`, `a\ b`, `$'a\nb'`).
pub fn unquote(q: &str) -> String {
    if q == "''" {
        return String::new();
    }
    // `$'…'`: escapes, octal / hex bytes (a non-ASCII character is several);
    // the bytes make the text at the end.
    if let Some(inner) = q.strip_prefix("$'").and_then(|s| s.strip_suffix('\'')) {
        let b = inner.as_bytes();
        let mut out: Vec<u8> = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] != b'\\' || i + 1 == b.len() {
                out.push(b[i]);
                i += 1;
                continue;
            }
            let c = b[i + 1];
            i += 2;
            match c {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'r' => out.push(b'\r'),
                b'e' | b'E' => out.push(0x1b),
                b'0'..=b'7' => {
                    let mut v = u32::from(c - b'0');
                    let mut n = 1;
                    while n < 3 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                        v = v * 8 + u32::from(b[i] - b'0');
                        i += 1;
                        n += 1;
                    }
                    out.push(v as u8);
                }
                b'x' => {
                    let hex: String = b[i..].iter().take(2).take_while(|x| x.is_ascii_hexdigit()).map(|x| *x as char).collect();
                    i += hex.len();
                    out.push(u8::from_str_radix(&hex, 16).unwrap_or(b'x'));
                }
                other => out.push(other),
            }
        }
        return String::from_utf8_lossy(&out).into_owned();
    }
    if let Some(inner) = q.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        return inner.to_string();
    }
    let mut out = String::new();
    let mut it = q.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            if let Some(n) = it.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// One line of the debugger's protocol (without its newline); `None` when
/// the shell is gone. Never fails on bytes that are not UTF-8: bash 3.2
/// (macOS's /bin/bash) writes the first byte of a non-ASCII character raw in
/// `printf %q` (`$'a \342\200\224'` comes as `$'a ` + 0xE2 + `\200\224'`).
/// Each such byte is written as the octal escape bash meant, so the line
/// stays in step — a lost line would leave both sides waiting for each
/// other — and [`unquote`] gets the value back exactly.
pub(super) fn read_protocol_line(r: &mut impl BufRead) -> Option<String> {
    let mut b = Vec::new();
    match r.read_until(b'\n', &mut b) {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            if b.last() == Some(&b'\n') {
                b.pop();
            }
            Some(escape_invalid_utf8(&b))
        }
    }
}

/// `bytes` as text, each byte that is not part of valid UTF-8 written `\ooo`.
fn escape_invalid_utf8(mut bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    loop {
        match std::str::from_utf8(bytes) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let (good, bad) = bytes.split_at(e.valid_up_to());
                out.push_str(std::str::from_utf8(good).unwrap_or_default());
                let n = e.error_len().unwrap_or(bad.len());
                for b in &bad[..n] {
                    out.push_str(&format!("\\{b:03o}"));
                }
                bytes = &bad[n..];
            }
        }
    }
}

impl Bash {
    /// Run code in the paused script's context; its output.
    fn evaluate(&mut self, expr: &str) -> Result<Val, String> {
        let t = expr.trim();
        let code = if t.starts_with('$') && !t.contains(' ') { format!("printf '%s' \"{t}\"") } else { t.to_string() };
        self.send(&format!("eval {code}"))?;
        let (lines, end) = self.until_end();
        let out = lines.join("\n").trim_end_matches('\n').to_string();
        let st = end.strip_prefix("end ").unwrap_or("0");
        Ok(Val::Str(if out.is_empty() { format!("(exit status {st})") } else { out }))
    }
}

/// A script really running under its own shell, stopped before each line
/// (bash: [`Bash`]; PowerShell: `super::real_ps`). [`drive`] steps it.
pub(super) trait Debuggee {
    /// Wait for the next line: where, and how many of the script's own calls are open.
    fn next(&mut self) -> Option<(Loc, usize)>;
    /// Run code in the paused script's context; its output.
    fn evaluate(&mut self, expr: &str) -> Result<Val, String>;
    /// The call stack and variables now.
    fn frames(&mut self) -> Vec<FrameSnap>;
    /// A breakpoint condition, written in the script's language.
    fn condition(&mut self, cond: &str) -> bool;
    /// A logpoint's `{name}`: the value of that variable.
    fn value(&mut self, name: &str) -> String;
    /// Let the script run on to its next line.
    fn go(&mut self) -> Result<(), String>;
    /// Stop: kill the script.
    fn kill(&mut self);
    /// Its exit code, once it has ended (or been killed).
    fn wait(&mut self) -> Option<i32>;
}

/// The paused script, seen through its debuggee (the stack and variables are asked for).
struct Paused<'a> {
    d: &'a mut dyn Debuggee,
    frames: Vec<FrameSnap>,
}

impl Inspect for Paused<'_> {
    fn frames(&self) -> Vec<FrameSnap> {
        self.frames.clone()
    }
    fn evaluate(&mut self, expr: &str) -> Result<Val, String> {
        let v = self.d.evaluate(expr);
        // An assignment may have changed what the views show.
        self.frames = self.d.frames();
        v
    }
}

/// Step a really running script with `control` until it ends (or Stop).
pub(super) fn drive(d: &mut dyn Debuggee, control: &mut dyn Control, stop_on_entry: bool) -> Outcome {
    let mut stepper = Stepper::new(stop_on_entry);
    let mut stopped = false;
    while let Some((loc, depth)) = d.next() {
        let hit = match control.breakpoint(&loc) {
            Bp::No => false,
            Bp::Yes => true,
            Bp::When(c) => d.condition(&c),
            Bp::Log(m) => {
                let text = expand_log(&m, |e| d.value(e));
                control.event(Event::Output { text: format!("{text}\n"), error: false });
                false
            }
        };
        if let Some(reason) = stepper.reason(&loc, depth, hit) {
            let frames = d.frames();
            let mut view = Paused { d: &mut *d, frames };
            let r = control.pause(reason, &mut view);
            stepper.resumed(r, depth);
            if r == Resume::Stop {
                stopped = true;
                d.kill();
                break;
            }
        }
        if d.go().is_err() {
            break;
        }
    }
    let code = d.wait().unwrap_or(if stopped { 143 } else { 1 });
    Outcome { exit_code: code, error: stopped.then(|| "stopped by the debugger (the script was killed)".to_string()), writes: 0, ran: 0 }
}

/// Forward a child's stdout / stderr to `output` as it comes.
pub(super) fn pump(child: &mut Child, output: impl Fn(String, bool) + Send + Sync + Clone + 'static) {
    for (pipe, err) in [(child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), false), (child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), true)] {
        if let Some(p) = pipe {
            let out = output.clone();
            std::thread::spawn(move || {
                // Output in another encoding than UTF-8 is shown, not a reason
                // to stop reading (the script would block on a full pipe).
                let mut r = BufReader::new(p);
                let mut b = Vec::new();
                while r.read_until(b'\n', &mut b).is_ok_and(|n| n > 0) {
                    out(String::from_utf8_lossy(&b).into_owned(), err);
                    b.clear();
                }
            });
        }
    }
}

impl Debuggee for Bash {
    fn next(&mut self) -> Option<(Loc, usize)> {
        loop {
            let l = self.line()?;
            let Some(rest) = l.strip_prefix("at ") else { continue };
            let mut p = rest.splitn(4, ' ');
            let line: u32 = p.next().and_then(|x| x.parse().ok()).unwrap_or(0);
            let depth: usize = p.next().and_then(|x| x.parse().ok()).unwrap_or(1);
            let func = p.next().unwrap_or("");
            let path = PathBuf::from(p.next().unwrap_or(""));
            let name = if func == "source" || func.is_empty() { "main".to_string() } else { func.to_string() };
            self.last = Some(At { line, path: path.clone() });
            // __kw_trap, source and main are below the script's own calls.
            return Some((Loc { path: Some(path), line, frame: name }, depth.saturating_sub(3)));
        }
    }
    fn evaluate(&mut self, expr: &str) -> Result<Val, String> {
        Bash::evaluate(self, expr)
    }
    fn frames(&mut self) -> Vec<FrameSnap> {
        snapshot(self)
    }
    fn condition(&mut self, c: &str) -> bool {
        let test = if c.trim_start().starts_with('[') || c.trim_start().starts_with("((") { c.to_string() } else { format!("[[ {c} ]]") };
        matches!(Bash::evaluate(self, &format!("{test} && printf yes")), Ok(Val::Str(s)) if s == "yes")
    }
    fn value(&mut self, e: &str) -> String {
        let e = if e.trim_start().starts_with('$') { e.trim().to_string() } else { format!("${}", e.trim()) };
        match Bash::evaluate(self, &e) {
            Ok(Val::Str(s)) if !s.starts_with("(exit status") => s,
            _ => String::new(),
        }
    }
    fn go(&mut self) -> Result<(), String> {
        self.send("go")
    }
    fn kill(&mut self) {
        let _ = self.child.kill();
    }
    fn wait(&mut self) -> Option<i32> {
        self.child.wait().ok().and_then(|s| s.code())
    }
}

fn snapshot(bash: &mut Bash) -> Vec<FrameSnap> {
    let Some(at) = bash.last.as_ref().map(|a| (a.line, a.path.clone())) else { return vec![] };
    let _ = bash.send("stack");
    let (stack, _) = bash.until_end();
    let _ = bash.send("vars");
    let (vars, _) = bash.until_end();
    // Variables: the script's own (not the environment it started with, unless changed).
    let mut script: Vec<(String, Val)> = vec![];
    let mut shell: Vec<(String, Val)> = vec![];
    let mut cur_arr: Option<(String, Vec<Val>)> = None;
    let flush = |cur: &mut Option<(String, Vec<Val>)>, script: &mut Vec<(String, Val)>| {
        if let Some((n, items)) = cur.take() {
            script.push((n, Val::List(items)));
        }
    };
    for l in vars {
        let mut parts = l.splitn(3, ' ');
        let (k, a, b) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        match k {
            "a" => {
                flush(&mut cur_arr, &mut script);
                cur_arr = Some((a.to_string(), vec![]));
            }
            "e" => {
                if let Some((_, items)) = &mut cur_arr {
                    items.push(Val::Str(unquote(b)));
                }
            }
            "v" => {
                flush(&mut cur_arr, &mut script);
                let v = unquote(b);
                if a == "?" {
                    shell.push(("$?".into(), Val::Str(v)));
                } else if a == "PWD" {
                    shell.push(("PWD".into(), Val::Str(v)));
                } else if bash.env0.get(a) != Some(&v) && !matches!(a, "OLDPWD" | "SHLVL" | "_" | "LINENO" | "RANDOM" | "SECONDS" | "PPID" | "BASHPID" | "OPTIND" | "OPTERR" | "IFS" | "PS4" | "HISTCMD" | "EPOCHSECONDS" | "EPOCHREALTIME" | "SRANDOM" | "KW_TO" | "KW_FROM" | "DIRSTACK" | "GROUPS" | "HOSTNAME" | "HOSTTYPE" | "MACHTYPE" | "OSTYPE" | "UID" | "EUID" | "PS2" | "MAILCHECK" | "COLUMNS" | "LINES") {
                    script.push((a.to_string(), Val::Str(v)));
                }
            }
            _ => {}
        }
    }
    flush(&mut cur_arr, &mut script);
    let mut out = vec![];
    // FUNCNAME / BASH_LINENO / BASH_SOURCE, innermost first; `source` is the
    // script's top level, the prelude's own frame is not shown.
    let mut frames: Vec<(String, u32, PathBuf)> = vec![];
    for l in &stack {
        let mut p = l.splitn(4, ' ');
        let (_, name, line, src) = (p.next(), p.next().unwrap_or(""), p.next().unwrap_or("0"), p.next().unwrap_or(""));
        if src.ends_with("kw-prelude.sh") {
            continue;
        }
        frames.push((if name == "source" { "main".into() } else { name.to_string() }, line.parse().unwrap_or(0), PathBuf::from(src)));
    }
    if frames.is_empty() {
        frames.push(("main".into(), at.0, at.1.clone()));
    }
    for (k, (name, line, path)) in frames.into_iter().enumerate() {
        let mut scopes = vec![];
        if k == 0 {
            if !script.is_empty() {
                scopes.push(("Variables".to_string(), script.clone()));
            }
            scopes.push(("Shell".to_string(), shell.clone()));
        }
        out.push(FrameSnap { name, path: Some(path), line, scopes, first_index: 0 });
    }
    out
}

fn mkfifo(p: &Path) -> Result<(), String> {
    let o = studio_sys::process::command("mkfifo").arg(p).output().map_err(|e| format!("mkfifo: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().to_string()) }
}

/// Open kernway's ends of the two FIFOs (`to`: bash writes, we read; `from`:
/// we write, bash reads). Opening a FIFO waits until the other side opens
/// it too, so if bash stops before it opens its ends (its prelude failed,
/// the script's interpreter is broken) plain opens would wait forever and
/// the debug session would hang. The opens run on a thread while we watch
/// bash; when it is gone (or `deadline` passed: it is killed) we open its
/// ends ourselves, which lets the thread finish, and report why.
fn open_fifos(to_kw: &Path, from_kw: &Path, child: &mut Child, deadline: std::time::Duration) -> Result<(std::fs::File, std::fs::File), String> {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let (tx, rx) = channel();
    let (a, b) = (to_kw.to_path_buf(), from_kw.to_path_buf());
    std::thread::spawn(move || {
        // bash opens `to` for writing first, then `from` for reading.
        let r = std::fs::File::open(&a).and_then(|from| Ok((from, std::fs::OpenOptions::new().write(true).open(&b)?)));
        let _ = tx.send(r);
    });
    let start = std::time::Instant::now();
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(r) => return r.map_err(|e| e.to_string()),
            Err(RecvTimeoutError::Disconnected) => return Err("the debugger's pipes could not be opened".into()),
            Err(RecvTimeoutError::Timeout) => {}
        }
        let exited = child.try_wait().ok().flatten();
        let late = start.elapsed() > deadline;
        if exited.is_none() && !late {
            continue;
        }
        if exited.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Play bash's part, so the thread's opens return; then drop them.
        let _w = std::fs::OpenOptions::new().write(true).open(to_kw);
        let _r = std::fs::File::open(from_kw);
        let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
        return Err(match exited {
            Some(status) => format!("bash stopped before the debugger could talk to it ({status}) — its output says why"),
            None => format!("bash did not open the debugger's pipes within {} s", deadline.as_secs()),
        });
    }
}

/// Run `script` for real under bash, stepping with `control`. `output`
/// receives what the script prints (stdout, stderr).
pub fn run(script: &Path, args: &[String], cwd: &Path, env: &[(String, String)], stop_on_entry: bool, mut control: Box<dyn Control>, output: impl Fn(String, bool) + Send + Sync + Clone + 'static) -> Outcome {
    let dir = std::env::temp_dir().join(format!("kw-bashdbg-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    let fail = |e: String| Outcome { exit_code: 1, error: Some(e), writes: 0, ran: 0 };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return fail(e.to_string());
    }
    let (to_kw, from_kw, prelude) = (dir.join("to"), dir.join("from"), dir.join("kw-prelude.sh"));
    if let Err(e) = mkfifo(&to_kw).and_then(|_| mkfifo(&from_kw)).and_then(|_| std::fs::write(&prelude, PRELUDE).map_err(|e| e.to_string())) {
        return fail(e);
    }
    let mut cmd = studio_sys::process::command("bash");
    cmd.arg("--noprofile").arg("--norc").arg(&prelude).arg(script).args(args).current_dir(cwd).env("KW_TO", &to_kw).env("KW_FROM", &from_kw);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return fail(format!("cannot start bash: {e}")),
    };
    pump(&mut child, output);
    let (from, to) = match open_fifos(&to_kw, &from_kw, &mut child, std::time::Duration::from_secs(20)) {
        Ok(f) => f,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return fail(e);
        }
    };
    let env0: HashMap<String, String> = std::env::vars().chain(env.iter().cloned()).collect();
    let mut bash = Bash { child, to, from: BufReader::new(from), dir: dir.clone(), env0, last: None };
    let out = drive(&mut bash, control.as_mut(), stop_on_entry);
    let _ = std::fs::remove_dir_all(&bash.dir);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn quoted_values_come_back() {
        assert_eq!(unquote("''"), "");
        assert_eq!(unquote("'a b'"), "a b");
        assert_eq!(unquote("a\\ b\\'c"), "a b'c");
        assert_eq!(unquote("$'x\\ny'"), "x\ny");
        assert_eq!(unquote("plain"), "plain");
    }

    struct Rec {
        log: Arc<Mutex<Vec<String>>>,
        resume: Vec<Resume>,
    }

    impl Control for Rec {
        fn breakpoint(&mut self, loc: &Loc) -> Bp {
            if loc.line == 6 { Bp::Yes } else { Bp::No }
        }
        fn pause(&mut self, reason: &str, view: &mut dyn Inspect) -> Resume {
            let f = view.frames();
            let vars: Vec<String> = f.first().map(|f| f.scopes.iter().flat_map(|s| s.1.iter().map(|(n, v)| format!("{n}={}", v.display()))).collect()).unwrap_or_default();
            let x = view.evaluate("$x").map(|v| v.display()).unwrap_or_default();
            self.log.lock().unwrap().push(format!("{reason} {}:{} depth {} x={x} vars={}", f.first().map(|f| f.name.clone()).unwrap_or_default(), f.first().map(|f| f.line).unwrap_or(0), f.len(), vars.join(",")));
            if self.resume.is_empty() { Resume::Continue } else { self.resume.remove(0) }
        }
        fn event(&mut self, _e: Event) {}
    }

    /// Run a test body that drives a real bash, failing (not hanging the
    /// whole test run) when it does not finish in time.
    fn within(secs: u64, f: impl FnOnce() + Send + 'static) {
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            f();
            let _ = tx.send(());
        });
        match rx.recv_timeout(std::time::Duration::from_secs(secs)) {
            Ok(()) => t.join().unwrap(),
            // The body panicked: report its panic.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::panic::resume_unwind(t.join().unwrap_err()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("a real bash run did not finish within {secs} s"),
        }
    }

    /// bash stopping before it opens the debugger's pipes (here: they are
    /// somewhere it cannot write) is an error, not a session waiting forever.
    #[test]
    fn bash_stopping_before_the_pipes_is_reported() {
        if studio_sys::process::command("bash").arg("--version").output().is_err() {
            return;
        }
        within(30, || {
            let dir = std::env::temp_dir().join(format!("kw-real-early-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let script = dir.join("s.sh");
            std::fs::write(&script, "echo never\n").unwrap();
            let control = Box::new(Rec { log: Arc::new(Mutex::new(vec![])), resume: vec![] });
            let env = [("KW_TO".to_string(), "/nonexistent/kw/to".to_string())];
            let r = run(&script, &[], &dir, &env, false, control, |_, _| {});
            assert_eq!(r.exit_code, 1);
            assert!(r.error.as_deref().is_some_and(|e| e.contains("bash stopped before the debugger")), "{:?}", r.error);
        });
    }

    /// macOS's bash 3.2 writes a non-ASCII value half raw (`printf %q`): the
    /// line is read in step and the value comes back as it was.
    #[test]
    fn non_ascii_values_survive_bash_quoting() {
        let mut raw: Vec<u8> = b"v X $'a ".to_vec();
        raw.push(0xE2);
        raw.extend_from_slice(b"\\200\\224 Vi\\341\\273\\207t'\nend\n");
        let mut r = BufReader::new(&raw[..]);
        let line = read_protocol_line(&mut r).unwrap();
        assert_eq!(unquote(line.strip_prefix("v X ").unwrap()), "a — Việt");
        assert_eq!(read_protocol_line(&mut r).as_deref(), Some("end"), "the next line is still there");
        assert_eq!(unquote("$'tab\\there'"), "tab\there");
        assert_eq!(unquote("$'\\x41\\101'"), "AA");
    }

    /// A variable with non-ASCII text in the environment (it hung the
    /// session: the line with it was lost and both sides waited).
    #[test]
    fn a_real_bash_run_with_non_ascii_in_the_environment() {
        if studio_sys::process::command("bash").arg("--version").output().is_err() {
            return;
        }
        within(60, || {
            let dir = std::env::temp_dir().join(format!("kw-real-utf8-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let script = dir.join("s.sh");
            std::fs::write(&script, "x=1\necho \"$KW_NOTE\"\n").unwrap();
            let log = Arc::new(Mutex::new(vec![]));
            let control = Box::new(Rec { log: log.clone(), resume: vec![Resume::Continue] });
            let env = [("KW_NOTE".to_string(), "Tiếng Việt — có dấu".to_string())];
            let out = Arc::new(Mutex::new(String::new()));
            let o2 = out.clone();
            let r = run(&script, &[], &dir, &env, true, control, move |s, _| o2.lock().unwrap().push_str(&s));
            assert_eq!(r.exit_code, 0, "{:?}", r.error);
            std::thread::sleep(std::time::Duration::from_millis(100));
            assert_eq!(out.lock().unwrap().as_str(), "Tiếng Việt — có dấu\n");
        });
    }

    /// bash really runs the script; it stops where asked.
    #[test]
    fn a_real_bash_run_stops_at_breakpoints_and_steps() {
        within(60, real_bash_run_body);
    }

    fn real_bash_run_body() {
        if studio_sys::process::command("bash").arg("--version").output().is_err() || studio_sys::process::command("mkfifo").arg("--version").output().is_err() && !Path::new("/usr/bin/mkfifo").exists() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("kw-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("s.sh");
        std::fs::write(&script, "x=1\nlist=(a b)\nf() {\n  local y=$1\n  echo \"in f $y\"\n  x=$((x+y))\n}\nf 5\necho made > made.txt\necho \"x=$x\"\n").unwrap();
        let log = Arc::new(Mutex::new(vec![]));
        let out = Arc::new(Mutex::new(String::new()));
        let o2 = out.clone();
        let control = Box::new(Rec { log: log.clone(), resume: vec![Resume::StepOver, Resume::Continue] });
        let r = run(&script, &[], &dir, &[], false, control, move |s, _| o2.lock().unwrap().push_str(&s));
        assert_eq!(r.exit_code, 0, "{:?}", r.error);
        let log = log.lock().unwrap().clone();
        assert_eq!(log.len(), 2, "{log:?}");
        assert!(log[0].starts_with("breakpoint f:6 depth 2 x=\"1\""), "{log:?}");
        assert!(log[0].contains("y=\"5\"") && log[0].contains("list=(2 items) a b"), "{log:?}");
        assert!(log[1].starts_with("step main:9 depth 1"), "{log:?}");
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(out.lock().unwrap().as_str(), "in f 5\nx=6\n");
        assert!(dir.join("made.txt").exists(), "it really ran");
    }
}
