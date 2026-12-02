//! **Debug (runs for real)** for PowerShell: the script run by `pwsh`
//! itself (Windows PowerShell 5.1 `powershell.exe` too), stepped with
//! breakpoints. It really runs, so every command has its real effect.
//!
//! No extra debugger is needed: pwsh runs a small prelude that puts a line
//! breakpoint with an `-Action` on every line of the script
//! (`Set-PSBreakpoint`), then dot-sources the script. Before each line the
//! action tells kernway where it is over a loopback socket and waits for an
//! answer. While it waits, kernway can ask for the call stack
//! (`Get-PSCallStack`), the variables of the paused scope (`Get-Variable
//! -Scope 1`: the action runs in a child scope of the line it stopped on),
//! or run code there. Values travel base64-encoded, one per line.
//!
//! The stepping, breakpoints and views are the simulator's
//! ([`super::real::drive`]), so bash and PowerShell behave alike.

use super::core::{Control, FrameSnap, Loc, Outcome, Val};
use super::real::{Debuggee, drive, pump};
use super::target::{base64, unbase64};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// The prelude pwsh runs: `$args[0]` is the script, the rest its arguments.
const PRELUDE: &str = r#"
$__kwScript = (Resolve-Path -LiteralPath $args[0]).ProviderPath
$__kwArgs = @($args | Select-Object -Skip 1)
$__kwTcp = [System.Net.Sockets.TcpClient]::new('127.0.0.1', [int]$env:KW_PORT)
$__kwEnc = [System.Text.UTF8Encoding]::new($false)
$__kwR = [System.IO.StreamReader]::new($__kwTcp.GetStream(), $__kwEnc)
$__kwW = [System.IO.StreamWriter]::new($__kwTcp.GetStream(), $__kwEnc)
$__kwW.AutoFlush = $true
$__kwW.NewLine = "`n"
$__kwW.WriteLine("hello $env:KW_TOKEN")
Remove-Item Env:KW_TOKEN, Env:KW_PORT -ErrorAction SilentlyContinue
function __kwB64([string]$s) { [Convert]::ToBase64String($__kwEnc.GetBytes($s)) }
function __kwText($v) {
  if ($null -eq $v) { return '$null' }
  if ($v -is [string]) { return $v }
  if ($v -is [bool]) { return "`$$v".ToLower() }
  if ($v -is [ValueType]) { return "$v" }
  ($v | Out-String -Width 200).TrimEnd()
}
# The value's kind for kernway's views: z(null) b(ool) i(nteger) n(umber) s(tring) o(bject).
function __kwKind($v) {
  if ($null -eq $v) { 'z' } elseif ($v -is [bool]) { 'b' } elseif ($v -is [int] -or $v -is [long] -or $v -is [int16] -or $v -is [byte]) { 'i' }
  elseif ($v -is [double] -or $v -is [decimal] -or $v -is [single]) { 'n' } elseif ($v -is [string]) { 's' } else { 'o' }
}
# What is already defined before the script (automatic and preference variables).
$__kwAuto = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
foreach ($__kwV in @(Get-Variable)) { $null = $__kwAuto.Add($__kwV.Name) }
foreach ($__kwN in 'args', 'input', 'MyInvocation', 'PSBoundParameters', 'PSCmdlet', 'PSScriptRoot', 'PSCommandPath', 'this', '_', 'PSItem', 'foreach', 'switch', 'Matches', 'LASTEXITCODE', 'PSDebugContext', 'ExecutionContext', 'StackTrace') { $null = $__kwAuto.Add($__kwN) }
$__kwLines = [Math]::Max(1, @(Get-Content -LiteralPath $__kwScript).Count)
$null = Set-PSBreakpoint -Script $__kwScript -Line (1..$__kwLines) -Action {
  $__kwBp = $_
  $__kwCs = @(Get-PSCallStack | Where-Object { $_.ScriptName -eq $__kwScript })
  $__kwTop = if ($__kwCs.Count) { $__kwCs[0].FunctionName } else { '<ScriptBlock>' }
  $__kwW.WriteLine("at $($__kwBp.Line) $($__kwCs.Count) $__kwTop")
  while ($null -ne ($__kwC = $__kwR.ReadLine())) {
    if ($__kwC -eq 'go') { break }
    if ($__kwC -eq 'stack') {
      foreach ($__kwF in $__kwCs) { $__kwW.WriteLine("f $($__kwF.ScriptLineNumber) $($__kwF.FunctionName)") }
      $__kwW.WriteLine('end')
      continue
    }
    if ($__kwC -eq 'vars') {
      foreach ($__kwV in @(Get-Variable -Scope 1)) {
        $__kwN = $__kwV.Name
        if ($__kwN -like '__kw*' -or $__kwAuto.Contains($__kwN)) { continue }
        $__kwX = $__kwV.Value
        if ($__kwX -is [System.Collections.IList] -and $__kwX -isnot [string]) {
          $__kwW.WriteLine("a $__kwN $($__kwX.Count)")
          foreach ($__kwI in $__kwX) { $__kwW.WriteLine("e $(__kwKind $__kwI) " + (__kwB64 (__kwText $__kwI))) }
        } else {
          $__kwW.WriteLine("v $__kwN $(__kwKind $__kwX) " + (__kwB64 (__kwText $__kwX)))
        }
      }
      $__kwW.WriteLine('s PWD ' + (__kwB64 (Get-Location).Path))
      $__kwW.WriteLine('s LASTEXITCODE ' + (__kwB64 "$global:LASTEXITCODE"))
      $__kwW.WriteLine('end')
      continue
    }
    if ($__kwC.StartsWith('eval ')) {
      $__kwCode = $__kwEnc.GetString([Convert]::FromBase64String($__kwC.Substring(5)))
      $__kwOk = 1
      $__kwO = try { (. ([scriptblock]::Create($__kwCode)) 2>&1 | ForEach-Object { __kwText $_ }) -join "`n" } catch { $__kwOk = 0; "$_" }
      $__kwW.WriteLine("r $__kwOk " + (__kwB64 $__kwO))
      continue
    }
  }
}
. $__kwScript @__kwArgs
"#;

/// The running pwsh and its socket.
struct Pwsh {
    child: Child,
    to: TcpStream,
    from: BufReader<TcpStream>,
    script: PathBuf,
    line: u32,
}

impl Pwsh {
    fn send(&mut self, s: &str) -> Result<(), String> {
        writeln!(self.to, "{s}").map_err(|e| format!("PowerShell stopped: {e}"))
    }

    fn read(&mut self) -> Option<String> {
        // Bytes that are not UTF-8 (Windows PowerShell's console encoding)
        // must not end the session: a lost line leaves both sides waiting.
        let mut b = Vec::new();
        match self.from.read_until(b'\n', &mut b) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(String::from_utf8_lossy(&b).trim_end_matches(['\n', '\r']).to_string()),
        }
    }

    /// Lines up to `end`.
    fn until_end(&mut self) -> Vec<String> {
        let mut v = vec![];
        while let Some(l) = self.read() {
            if l == "end" {
                break;
            }
            v.push(l);
        }
        v
    }

    /// Run PowerShell code where the script is paused: (ok, output).
    fn run_code(&mut self, code: &str) -> Result<(bool, String), String> {
        self.send(&format!("eval {}", base64(code.as_bytes())))?;
        let l = self.read().ok_or("PowerShell stopped")?;
        let mut p = l.splitn(3, ' ');
        let (_, ok, b) = (p.next(), p.next().unwrap_or("0"), p.next().unwrap_or(""));
        Ok((ok == "1", text(b)))
    }
}

fn text(b64: &str) -> String {
    unbase64(b64).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// A value as PowerShell typed it (`kind` from the prelude's `__kwKind`).
fn typed(kind: &str, b64: &str) -> Val {
    let t = text(b64);
    match kind {
        "z" => Val::Null,
        "b" => Val::Bool(t.eq_ignore_ascii_case("$true")),
        "i" => t.parse().map(Val::Int).unwrap_or(Val::Str(t)),
        "n" => t.parse().map(Val::Num).unwrap_or(Val::Str(t)),
        // Objects: their PowerShell display (Format-Table / Format-List text).
        _ => Val::Str(t),
    }
}

/// `$x = …` in the console changes the script's `$x`, not a copy in the
/// breakpoint action's own scope.
fn scoped_assignment(code: &str) -> String {
    let t = code.trim();
    if let Some(rest) = t.strip_prefix('$') {
        let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let after = rest[name.len()..].trim_start();
        if !name.is_empty()
            && let Some(value) = after.strip_prefix('=')
            && !value.starts_with('=')
            && !name.contains(':')
        {
            return format!("Set-Variable -Name {name} -Scope 1 -Value ({})", value.trim());
        }
    }
    code.to_string()
}

impl Debuggee for Pwsh {
    fn next(&mut self) -> Option<(Loc, usize)> {
        loop {
            let l = self.read()?;
            let Some(rest) = l.strip_prefix("at ") else { continue };
            let mut p = rest.splitn(3, ' ');
            let line: u32 = p.next().and_then(|x| x.parse().ok()).unwrap_or(0);
            let depth: usize = p.next().and_then(|x| x.parse().ok()).unwrap_or(1);
            let func = p.next().unwrap_or("");
            self.line = line;
            let frame = if func.is_empty() || func == "<ScriptBlock>" { "main".to_string() } else { func.to_string() };
            // The script's top level is one frame of its own.
            return Some((Loc { path: Some(self.script.clone()), line, frame }, depth.saturating_sub(1)));
        }
    }
    fn evaluate(&mut self, expr: &str) -> Result<Val, String> {
        let (ok, out) = self.run_code(&scoped_assignment(expr))?;
        if !ok {
            return Err(out);
        }
        Ok(Val::Str(out))
    }
    fn frames(&mut self) -> Vec<FrameSnap> {
        if self.send("stack").is_err() {
            return vec![];
        }
        let stack = self.until_end();
        if self.send("vars").is_err() {
            return vec![];
        }
        let mut vars: Vec<(String, Val)> = vec![];
        let mut shell: Vec<(String, Val)> = vec![];
        let mut list: Option<(String, Vec<Val>)> = None;
        let flush = |list: &mut Option<(String, Vec<Val>)>, vars: &mut Vec<(String, Val)>| {
            if let Some((n, items)) = list.take() {
                vars.push((format!("${n}"), Val::List(items)));
            }
        };
        for l in self.until_end() {
            let mut p = l.splitn(3, ' ');
            let (k, a, b) = (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""));
            match k {
                "a" => {
                    flush(&mut list, &mut vars);
                    list = Some((a.to_string(), vec![]));
                }
                "e" => {
                    if let Some((_, items)) = &mut list {
                        // `e <kind> <base64>`.
                        items.push(typed(a, b));
                    }
                }
                "v" => {
                    flush(&mut list, &mut vars);
                    // `v <name> <kind> <base64>`.
                    let (kind, v) = b.split_once(' ').unwrap_or(("s", b));
                    vars.push((format!("${a}"), typed(kind, v)));
                }
                "s" => {
                    flush(&mut list, &mut vars);
                    shell.push((if a == "PWD" { "PWD".into() } else { format!("${a}") }, Val::Str(text(b))));
                }
                _ => {}
            }
        }
        flush(&mut list, &mut vars);
        let mut frames: Vec<(String, u32)> = stack
            .iter()
            .filter_map(|l| {
                let mut p = l.strip_prefix("f ")?.splitn(2, ' ');
                let line = p.next()?.parse().ok()?;
                let name = p.next().unwrap_or("");
                Some((if name == "<ScriptBlock>" || name.is_empty() { "main".to_string() } else { name.to_string() }, line))
            })
            .collect();
        if frames.is_empty() {
            frames.push(("main".into(), self.line));
        }
        frames
            .into_iter()
            .enumerate()
            .map(|(k, (name, line))| {
                let mut scopes = vec![];
                if k == 0 {
                    if !vars.is_empty() {
                        scopes.push(("Variables".to_string(), vars.clone()));
                    }
                    scopes.push(("PowerShell".to_string(), shell.clone()));
                }
                FrameSnap { name, path: Some(self.script.clone()), line, scopes, first_index: 0 }
            })
            .collect()
    }
    fn condition(&mut self, c: &str) -> bool {
        matches!(self.run_code(&format!("if ({c}) {{ 'kw-yes' }}")), Ok((true, s)) if s.trim() == "kw-yes")
    }
    fn value(&mut self, e: &str) -> String {
        let e = e.trim();
        let e = if e.starts_with('$') { e.to_string() } else { format!("${e}") };
        self.run_code(&e).map(|(_, s)| s).unwrap_or_default()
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

/// PowerShell to run scripts with: `KERNWAY_PWSH`, `pwsh`, or Windows PowerShell.
pub fn pwsh() -> Option<PathBuf> {
    studio_sys::paths::which(&["pwsh"], "KERNWAY_PWSH")
        .or_else(|| studio_sys::paths::find_tool("pwsh"))
        .or_else(|| ["/usr/local/bin/pwsh", "/opt/homebrew/bin/pwsh", "/usr/bin/pwsh", "C:\\Program Files\\PowerShell\\7\\pwsh.exe"].iter().map(PathBuf::from).find(|p| p.is_file()))
        .or_else(|| if cfg!(windows) { studio_sys::paths::which(&["powershell"], "") } else { None })
}

fn token() -> String {
    let mut b = [0u8; 16];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Run `script` for real under PowerShell, stepping with `control`.
/// `output` receives what the script prints (stdout, stderr).
pub fn run(script: &Path, args: &[String], cwd: &Path, env: &[(String, String)], stop_on_entry: bool, mut control: Box<dyn Control>, output: impl Fn(String, bool) + Send + Sync + Clone + 'static) -> Outcome {
    let fail = |e: String| Outcome { exit_code: 1, error: Some(e), writes: 0, ran: 0 };
    let Some(exe) = pwsh() else { return fail("PowerShell (pwsh) was not found — https://aka.ms/powershell".into()) };
    let dir = std::env::temp_dir().join(format!("kw-psdbg-{}-{}", std::process::id(), token()));
    let prelude = dir.join("kw-prelude.ps1");
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&prelude, PRELUDE)) {
        return fail(e.to_string());
    }
    let cleanup = |dir: &Path| {
        let _ = std::fs::remove_dir_all(dir);
    };
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) => return fail(format!("cannot listen on a local port: {e}")),
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let tok = token();
    let mut cmd = studio_sys::process::command(&exe);
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]).arg(&prelude).arg(script).args(args).current_dir(cwd);
    cmd.env("KW_PORT", port.to_string()).env("KW_TOKEN", &tok).env("TERM", "dumb").env("NO_COLOR", "1");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            cleanup(&dir);
            return fail(format!("cannot start {}: {e}", exe.display()));
        }
    };
    pump(&mut child, output);
    // The prelude connects back first thing (pwsh takes a moment to start).
    let _ = listener.set_nonblocking(true);
    let start = Instant::now();
    let stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if child.try_wait().ok().flatten().is_some() || start.elapsed() > Duration::from_secs(60) {
                    let _ = child.kill();
                    cleanup(&dir);
                    return fail(format!("{} did not start the script", exe.display()));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                cleanup(&dir);
                return fail(e.to_string());
            }
        }
    };
    let _ = stream.set_nonblocking(false);
    let from = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(e) => return fail(e.to_string()),
    };
    let mut ps = Pwsh { child, to: stream, from, script: script.canonicalize().unwrap_or_else(|_| script.to_path_buf()), line: 0 };
    // Only the prelude we started may drive the session.
    if ps.read().as_deref() != Some(&format!("hello {tok}")) {
        ps.kill();
        cleanup(&dir);
        return fail("PowerShell did not answer as expected".into());
    }
    let out = drive(&mut ps, control.as_mut(), stop_on_entry);
    cleanup(&dir);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Bp, Event, Inspect, Resume};
    use std::sync::{Arc, Mutex};

    #[test]
    fn console_assignments_change_the_script() {
        assert_eq!(scoped_assignment("$x = 5"), "Set-Variable -Name x -Scope 1 -Value (5)");
        assert_eq!(scoped_assignment("$x == 5"), "$x == 5");
        assert_eq!(scoped_assignment("$x -eq 5"), "$x -eq 5");
        assert_eq!(scoped_assignment("Get-Date"), "Get-Date");
    }

    struct Rec {
        log: Arc<Mutex<Vec<String>>>,
        resume: Vec<Resume>,
        set: Option<&'static str>,
    }

    impl Control for Rec {
        fn breakpoint(&mut self, loc: &Loc) -> Bp {
            match loc.line {
                4 => Bp::Yes,
                10 => Bp::When("$total -gt 100".into()),
                11 => Bp::Log("total is {total}".into()),
                _ => Bp::No,
            }
        }
        fn pause(&mut self, reason: &str, view: &mut dyn Inspect) -> Resume {
            if let Some(code) = self.set.take() {
                let _ = view.evaluate(code);
            }
            let f = view.frames();
            let vars: Vec<String> = f.first().map(|f| f.scopes.iter().filter(|s| s.0 == "Variables").flat_map(|s| s.1.iter().map(|(n, v)| format!("{n}={}", v.display()))).collect()).unwrap_or_default();
            let names: Vec<String> = f.iter().map(|f| format!("{}:{}", f.name, f.line)).collect();
            self.log.lock().unwrap().push(format!("{reason} {} [{}]", names.join(" < "), vars.join(",")));
            if self.resume.is_empty() { Resume::Continue } else { self.resume.remove(0) }
        }
        fn event(&mut self, e: Event) {
            if let Event::Output { text, .. } = e {
                self.log.lock().unwrap().push(format!("log {}", text.trim()));
            }
        }
    }

    /// pwsh really runs the script; it stops where asked, shows the stack and
    /// the variables, and the console changes the script's own variables.
    #[test]
    fn a_real_powershell_run_stops_at_breakpoints_and_steps() {
        if pwsh().is_none() {
            eprintln!("pwsh not installed — skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("kw-real-ps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("s.ps1");
        std::fs::write(&script, "$prices = @(10, 20)\nfunction Add-Tax($amount) {\n  $rate = 0.5\n  $amount * (1 + $rate)\n}\n$total = 0\nforeach ($p in $prices) {\n  $total += Add-Tax $p\n}\n\"total=$total\"\nSet-Content -Path made.txt -Value $total\n").unwrap();
        let log = Arc::new(Mutex::new(vec![]));
        let out = Arc::new(Mutex::new(String::new()));
        let o2 = out.clone();
        let control = Box::new(Rec { log: log.clone(), resume: vec![Resume::StepOut, Resume::Continue, Resume::Continue], set: None });
        let r = run(&script, &[], &dir, &[], false, control, move |s, _| o2.lock().unwrap().push_str(&s));
        assert_eq!(r.exit_code, 0, "{:?} {}", r.error, out.lock().unwrap());
        let log = log.lock().unwrap().clone();
        assert!(log[0].starts_with("breakpoint Add-Tax:4 < main:8 ["), "{log:?}");
        assert!(log[0].contains("$amount=10,") && log[0].contains("$rate=0.5"), "{log:?}");
        assert!(log[1].starts_with("step main:8"), "step out lands back in the loop: {log:?}");
        assert!(log.iter().any(|l| l.starts_with("breakpoint Add-Tax:4") && l.contains("$amount=20")), "{log:?}");
        assert!(log.iter().any(|l| l == "log total is 45"), "logpoint: {log:?}");
        // `$total -gt 100` is false: no stop on line 10.
        assert!(!log.iter().any(|l| l.contains("main:10")), "{log:?}");
        std::thread::sleep(Duration::from_millis(200));
        assert!(out.lock().unwrap().contains("total=45"), "{}", out.lock().unwrap());
        assert_eq!(std::fs::read_to_string(dir.join("made.txt")).unwrap().trim(), "45", "it really ran");

        // The console: `$total = 500` changes the script's variable, so the condition now holds.
        std::fs::write(&script, "$total = 1\n$x = 2\n$y = 3\n\"t=$total\"\n").unwrap();
        let log = Arc::new(Mutex::new(vec![]));
        let out = Arc::new(Mutex::new(String::new()));
        let o2 = out.clone();
        let control = Box::new(Rec { log: log.clone(), resume: vec![], set: Some("$total = 500") });
        let r = run(&script, &[], &dir, &[], false, control, move |s, _| o2.lock().unwrap().push_str(&s));
        assert_eq!(r.exit_code, 0, "{:?}", r.error);
        std::thread::sleep(Duration::from_millis(200));
        assert!(out.lock().unwrap().contains("t=500"), "{} {:?}", out.lock().unwrap(), log.lock().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
