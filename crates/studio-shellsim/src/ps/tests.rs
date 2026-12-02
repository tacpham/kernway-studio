//! Tests of the PowerShell simulator: parsing, expressions, functions,
//! errors, pipelines, input, the debugger (breakpoints, stepping,
//! logpoints, conditions, the console), simulated writes that never touch
//! the disk, and real reads through the local `pwsh` / `sh`.

use super::engine;
use super::parse::parse;
use crate::core::{Bp, Control, Event, Inspect, Outcome, Resume, Setup, Val};
use crate::target::{Place, Runner};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// What the fake debugger saw.
#[derive(Default)]
struct Log {
    /// (reason, line, innermost frame name)
    pauses: Vec<(String, u32, String)>,
    /// The frames at each pause: (name, line, names in its first scope).
    stacks: Vec<Vec<(String, u32, Vec<String>)>>,
    events: Vec<Event>,
    /// Results of `evals` at the pauses.
    evals: Vec<Result<String, String>>,
}

/// A debugger that records everything and resumes as told.
struct Fake {
    log: Arc<Mutex<Log>>,
    bps: Vec<(u32, Bp)>,
    resumes: VecDeque<Resume>,
    /// Console input to evaluate at each pause, in order (one list per pause).
    evals: VecDeque<Vec<String>>,
}

impl Control for Fake {
    fn breakpoint(&mut self, loc: &crate::core::Loc) -> Bp {
        self.bps.iter().find(|(l, _)| *l == loc.line).map(|(_, b)| b.clone()).unwrap_or(Bp::No)
    }

    fn pause(&mut self, reason: &str, view: &mut dyn Inspect) -> Resume {
        let frames = view.frames();
        let top = frames.first().map(|f| (f.line, f.name.clone())).unwrap_or_default();
        let stack = frames.iter().map(|f| (f.name.clone(), f.line, f.scopes.first().map(|(_, vars)| vars.iter().map(|(n, _)| n.clone()).collect()).unwrap_or_default())).collect();
        let evals = self.evals.pop_front().unwrap_or_default();
        let results: Vec<Result<String, String>> = evals.iter().map(|e| view.evaluate(e).map(|v| super::value::to_str(&v))).collect();
        let mut log = self.log.lock().unwrap();
        log.pauses.push((reason.to_string(), top.0, top.1));
        log.stacks.push(stack);
        log.evals.extend(results);
        self.resumes.pop_front().unwrap_or(Resume::Continue)
    }

    fn event(&mut self, e: Event) {
        self.log.lock().unwrap().events.push(e);
    }
}

struct Run {
    outcome: Outcome,
    log: Arc<Mutex<Log>>,
}

impl Run {
    fn out(&self) -> String {
        self.log.lock().unwrap().events.iter().filter_map(|e| if let Event::Output { text, error: false } = e { Some(text.clone()) } else { None }).collect()
    }
    fn err(&self) -> String {
        self.log.lock().unwrap().events.iter().filter_map(|e| if let Event::Output { text, error: true } = e { Some(text.clone()) } else { None }).collect()
    }
    fn lines(&self) -> Vec<String> {
        self.out().lines().map(str::to_string).collect()
    }
    fn writes(&self) -> Vec<(String, String)> {
        self.log.lock().unwrap().events.iter().filter_map(|e| if let Event::Write { command, effect, .. } = e { Some((command.clone(), effect.clone())) } else { None }).collect()
    }
    fn ran(&self) -> Vec<(String, String, i32, String)> {
        self.log.lock().unwrap().events.iter().filter_map(|e| if let Event::Ran { command, output, code, place, .. } = e { Some((command.clone(), output.clone(), *code, place.clone())) } else { None }).collect()
    }
    fn pauses(&self) -> Vec<(String, u32, String)> {
        self.log.lock().unwrap().pauses.clone()
    }
}

#[derive(Default)]
struct Opts {
    args: Vec<String>,
    input: Vec<String>,
    env: Vec<(String, String)>,
    bps: Vec<(u32, Bp)>,
    resumes: Vec<Resume>,
    evals: Vec<Vec<String>>,
    stop_on_entry: bool,
}

fn script_path() -> PathBuf {
    std::env::temp_dir().join("kw-ps-sim").join("script.ps1")
}

fn run_opts(src: &str, o: Opts) -> Run {
    let log = Arc::new(Mutex::new(Log::default()));
    let control = Fake { log: log.clone(), bps: o.bps, resumes: o.resumes.into(), evals: o.evals.into() };
    let mut env: Vec<(String, String)> = std::env::vars().collect();
    env.extend(o.env);
    let setup = Setup {
        path: script_path(),
        text: src.to_string(),
        args: o.args,
        runner: Runner::open(Place::Local).unwrap(),
        env,
        cwd: std::env::temp_dir().display().to_string(),
        input: o.input,
        reads: vec![],
        stop_on_entry: o.stop_on_entry,
        control: Box::new(control),
    };
    let mut s = engine::start(setup).unwrap_or_else(|e| panic!("parse: {e}"));
    let outcome = s.run();
    Run { outcome, log }
}

fn run(src: &str) -> Run {
    run_opts(src, Opts::default())
}

/// A fresh, empty temp folder for one test.
fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kw-ps-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn parses_each_construct() {
    let src = r#"
#Requires -Version 7
<# a block
   comment #>
[CmdletBinding()]
param([string]$Name = 'x', [switch]$Force)
$a = 1; $b = "two $a $(1 + 2)"
$c = @(1, 2, 3); $d = @{ k = 'v'; 'q r' = 2 }
$e = 1..5 | Where-Object { $_ -gt 2 } |
    ForEach-Object { $_ * 2 }
$f = Get-Item `
    -Path .
$g = @"
here $a
"@
if ($a -eq 1) { 'one' } elseif ($a -eq 2) { 'two' } else { 'other' }
switch -Regex ($b) { '^two' { 'yes' } default { 'no' } }
foreach ($i in $c) { continue }
for ($i = 0; $i -lt 3; $i++) { break }
while ($false) { }
do { $a++ } while ($a -lt 3)
do { $a-- } until ($a -le 0)
function Test-It { param([Parameter(Mandatory = $true)][int]$N) begin { } process { $N } end { } }
filter Double { $_ * 2 }
try { throw 'x' } catch [System.Exception] { $_ } finally { }
:outer foreach ($x in 1..2) { foreach ($y in 1..2) { break outer } }
$h.a.b[0] += 1
[int]$typed = '5'
$s = [string]::Join(',', @('a', 'b'))
& { param($p) $p } 1
. { $z = 1 }
cmd /c echo 1 2>&1 > $null
exit 0
"#;
    let b = parse(src, 1).unwrap();
    assert_eq!(b.params.len(), 2);
    assert_eq!(b.body.len(), 25);
    // A parse error names the line.
    let e = parse("$x = 1\nif ($x) {\n  'a'\n", 1).unwrap_err();
    assert!(e.starts_with("line "), "{e}");
    let e = parse("$a = (1 + \n", 1).unwrap_err();
    assert!(e.starts_with("line "), "{e}");
    // start() reports it with the file name.
    let log = Arc::new(Mutex::new(Log::default()));
    let setup = Setup {
        path: script_path(),
        text: "Write-Host 'a'\n$x = @{ a = 1\n".into(),
        args: vec![],
        runner: Runner::open(Place::Local).unwrap(),
        env: vec![],
        cwd: "/".into(),
        input: vec![],
        reads: vec![],
        stop_on_entry: false,
        control: Box::new(Fake { log, bps: vec![], resumes: VecDeque::new(), evals: VecDeque::new() }),
    };
    let e = engine::start(setup).err().unwrap();
    assert!(e.contains("script.ps1") && e.contains("line"), "{e}");
}

#[test]
fn expressions_and_operators() {
    let src = r#"
$a = 5; $b = 3
Write-Output ($a + $b * 2)
Write-Output (10 / 4)
Write-Output (7 % 3)
Write-Output ("ab" * 3)
Write-Output ("x" + 1)
Write-Output (1 + "2")
$arr = 1..5
Write-Output $arr.Count
Write-Output ($arr -join ',')
Write-Output (($arr | Measure-Object -Sum).Sum)
Write-Output ($arr -contains 3)
Write-Output (3 -in $arr)
Write-Output (($arr -gt 3) -join ' ')
Write-Output ('Hello' -like 'h*')
Write-Output ('Hello' -clike 'h*')
if ('v1.2.3' -match 'v(\d+)\.(\d+)') { Write-Output "$($Matches[1])-$($Matches[2])" }
Write-Output ('a-b-c' -replace '-', '+')
Write-Output (('a,b;c' -split '[,;]').Count)
Write-Output ("{0:N2}|{1,3}" -f 1234.5, 7)
$h = @{ Name = 'kw'; Count = 2 }
$h.Count = $h.Count + 1
Write-Output "$($h.Name) $($h['Count'])"
$h.New = 'x'; Write-Output $h.Keys.Count
$o = [pscustomobject]@{ A = 1; B = 'two' }
Write-Output $o.B
$s = '  Mixed Case  '
Write-Output $s.Trim().ToUpper()
Write-Output ('a,b,c'.Split(',')[1])
Write-Output ('hello'.Substring(1, 3))
Write-Output ('hello'.IndexOf('l'))
Write-Output ('hello'.Replace('l', 'L'))
Write-Output ([int]'42' + 1)
Write-Output ([string]5 + 5)
Write-Output (-not $true)
Write-Output (!$false -and (1 -eq 1))
Write-Output ($null -eq $undefined)
Write-Output ('5' -is [string])
Write-Output (5 -as [string]).GetType().Name
$i = 0; $i++; $i += 10; $i--; Write-Output $i
$x = $null; $x ??= 'dflt'; Write-Output $x
$list = @(); $list += 'a'; $list += 'b'; Write-Output $list.Count
$al = [System.Collections.ArrayList]::new(); [void]$al.Add('z'); $al.Add('y') | Out-Null; Write-Output $al.Count
Write-Output @"
Here $a
"@
Write-Output @'
Raw $a
'@
$first, $rest = 1, 2, 3; Write-Output "$first|$rest"
switch (3) { 1 { 'one' } 3 { 'three' } default { 'other' } }
switch -Wildcard ('report.txt') { '*.csv' { 'csv' } '*.txt' { 'txt' } }
switch -Regex ('abc123') { '^\d+$' { 'digits' } '\d' { 'has digit' } }
$n = 0; foreach ($k in 1..10) { if ($k -eq 3) { continue }; if ($k -gt 5) { break }; $n += $k }; Write-Output $n
for ($j = 0; $j -lt 3; $j++) { $n++ }; Write-Output $n
while ($n -lt 20) { $n += 2 }; Write-Output $n
do { $n-- } until ($n -le 18); Write-Output $n
do { $n++ } while ($n -lt 20); Write-Output $n
Write-Output ([math]::Round(2.567, 2))
Write-Output ([string]::IsNullOrEmpty(''))
Write-Output (Join-Path 'a' 'b.txt')
Write-Output (Split-Path '/x/y/z.txt' -Leaf)
Write-Output (Split-Path '/x/y/z.txt')
Write-Output ("a`tb")
Write-Output $env:KW_TEST_VAR
$env:KW_NEW = 'n'; Write-Output $env:KW_NEW
Write-Output ([bool]'false')
Write-Output (0x10 + 1kb)
Write-Output ('abc'[-1])
Write-Output ((1, 2, 3)[1..2] -join ',')
Write-Output ('x' -notin @('a', 'b'))
Write-Output (@(1, 2) + @(3)).Count
"#;
    let r = run_opts(src, Opts { env: vec![("KW_TEST_VAR".into(), "hi".into())], ..Default::default() });
    let want = [
        "11", "2.5", "1", "ababab", "x1", "3", "5", "1,2,3,4,5", "15", "True", "True", "4 5", "True", "False", "1-2", "a+b+c", "3", "1,234.50|  7", "kw 3", "3", "two", "MIXED CASE", "b", "ell", "2", "heLLo",
        "43", "55", "False", "True", "True", "True", "String", "10", "dflt", "2", "2", "Here 5", "Raw $a", "1|2 3", "three", "txt", "has digit", "12", "15", "21", "18", "20", "2.57", "True", "a/b.txt", "z.txt",
        "/x/y", "a\tb", "hi", "n", "True", "1040", "c", "2,3", "True", "3",
    ];
    assert_eq!(r.err(), "", "no errors");
    let got = r.lines();
    for (k, w) in want.iter().enumerate() {
        assert_eq!(got.get(k).map(String::as_str), Some(*w), "line {k}: all output:\n{}", got.join("\n"));
    }
    assert_eq!(got.len(), want.len(), "{got:?}");
    assert_eq!(r.outcome.exit_code, 0);
    assert_eq!(r.outcome.writes, 0);
}

#[test]
fn functions_with_parameters() {
    let src = r#"
function Add-Numbers {
    param([int]$A, [int]$B = 10, [switch]$Double)
    $r = $A + $B
    if ($Double) { $r *= 2 }
    return $r
}
function Get-Greeting($Name) { "Hello, $Name" }
function Count-Args { $args.Count }
function Get-Many { 1; 2; 3 }
filter Twice { $_ * 2 }
function Sum-Pipe { begin { $t = 0 } process { $t += $_ } end { $t } }
function Use-Named { param([Parameter(Mandatory)][string]$Path, [string]$Mode = 'r') "$Path:$Mode" }
function Fact($n) { if ($n -le 1) { return 1 }; return $n * (Fact ($n - 1)) }
$counter = 0
function Bump { $script:counter++; $local = 1 }
Add-Numbers 1 2
Add-Numbers -A 5
Add-Numbers 1 2 -Double
Add-Numbers -B 1 -A 2
Get-Greeting 'kw'
Get-Greeting -Name world
Count-Args a b c
(Get-Many).Count
(1..3 | Twice) -join ','
1..4 | Sum-Pipe
Use-Named -Path x -Mode w
Use-Named -Pa y
Fact 5
Bump; Bump
Write-Output $counter
Write-Output "local:$local"
$splat = @{ A = 3; B = 4 }
Add-Numbers @splat
try { Use-Named } catch { "missing: $($_.Exception.Message -like '*mandatory*')" }
try { Add-Numbers -A notanumber } catch { "bad: $($_.FullyQualifiedErrorId)" }
"#;
    let r = run(src);
    assert_eq!(r.err(), "");
    assert_eq!(r.lines(), ["3", "15", "6", "3", "Hello, kw", "Hello, world", "3", "3", "2,4,6", "10", "x:w", "y:r", "120", "2", "local:", "7", "missing: True", "bad: ParameterBindingException"]);
}

#[test]
fn errors_try_catch_throw() {
    let src = r#"
try { throw "boom" } catch { Write-Output "caught: $($_.Exception.Message)" } finally { Write-Output "finally" }
try { 1 / 0 } catch [System.DivideByZeroException] { Write-Output "div" } catch { Write-Output "other" }
try { Get-Content /nonexistent-kw/file.txt -ErrorAction Stop } catch { Write-Output "stop: $($_.Exception.Message -like '*does not exist*')" }
Get-Content /nonexistent-kw/file2.txt -ErrorAction SilentlyContinue
Write-Output "ok=$?"
try { throw [System.IO.FileNotFoundException]::new("nf") } catch [System.IO.IOException] { Write-Output "io: $($_.Exception.Message)" }
function Inner { throw "deep" }
try { Inner } catch { Write-Output "from function: $_" }
$ErrorActionPreference = 'Stop'
try { Write-Error "we" } catch { Write-Output "eap: $($_.Exception.Message)" }
$ErrorActionPreference = 'Continue'
Write-Error "soft"
Write-Output "after"
1/0
Write-Output "continued"
throw "fatal"
Write-Output "never"
"#;
    let r = run(src);
    assert_eq!(r.lines(), ["caught: boom", "finally", "div", "stop: True", "ok=False", "io: nf", "from function: deep", "eap: we", "after", "continued"]);
    let err = r.err();
    assert!(err.contains("soft") && err.contains("Attempted to divide by zero."), "{err}");
    assert_eq!(r.outcome.exit_code, 1);
    let e = r.outcome.error.clone().unwrap();
    assert!(e.contains("fatal") && e.contains("line 17"), "{e}");
    // exit N
    assert_eq!(run("Write-Output 1\nexit 3\nWrite-Output 2").outcome.exit_code, 3);
    // An uncaught error with $ErrorActionPreference = 'Stop' ends the script.
    let r = run("$ErrorActionPreference = 'Stop'\nGet-Content /nonexistent-kw/x\nWrite-Output 'no'");
    assert_eq!(r.outcome.exit_code, 1);
    assert_eq!(r.out(), "");
}

#[test]
fn pipelines() {
    let src = r#"
$data = @(
  [pscustomobject]@{ Name = 'b'; Size = 20 },
  [pscustomobject]@{ Name = 'a'; Size = 5 },
  [pscustomobject]@{ Name = 'c'; Size = 50 }
)
($data | Where-Object { $_.Size -gt 10 } | ForEach-Object { $_.Name }) -join ','
($data | Where-Object Size -lt 30 | Sort-Object Name | Select-Object -ExpandProperty Name) -join ','
($data | Sort-Object Size -Descending | Select-Object -First 1).Name
($data | Measure-Object -Property Size -Sum).Sum
($data | ForEach-Object Name) -join ''
(1..10 | Where-Object { $_ % 2 -eq 0 }).Count
$data.Name -join '+'
($data | Select-Object Name, @{Name = 'Kb'; Expression = { $_.Size * 2 }} | Select-Object -Last 1).Kb
(@(3, 1, 2) | Sort-Object) -join ''
@('x', 'y').ForEach({ $_.ToUpper() }) -join ''
(1..5).Where({ $_ -ge 4 }) -join ','
('a', 'b', 'a' | Group-Object | Where-Object Count -eq 2).Name
'{"n": [1, 2], "o": {"k": "v"}}' | ConvertFrom-Json | ForEach-Object { "$($_.n.Count) $($_.o.k)" }
(@{ a = 1 } | ConvertTo-Json -Compress)
1..3 | ForEach-Object -Begin { $sum = 0 } -Process { $sum += $_ } -End { "sum=$sum" }
"#;
    let r = run(src);
    assert_eq!(r.err(), "");
    assert_eq!(r.lines(), ["b,c", "a,b", "c", "75", "bac", "5", "b+a+c", "100", "123", "XY", "4,5", "a", "2 v", "{\"a\":1}", "sum=6"]);
}

#[test]
fn read_host_takes_the_input_lines() {
    let src = "$name = Read-Host 'Your name'\n$ok = Read-Host -Prompt 'Continue?'\n$none = Read-Host 'More'\nWrite-Output \"$name|$ok|$none\"\nStart-Sleep -Seconds 30\n";
    let started = std::time::Instant::now();
    let r = run_opts(src, Opts { input: vec!["Ada".into(), "y".into()], ..Default::default() });
    assert!(r.out().contains("Your name: Ada"), "{}", r.out());
    assert!(r.lines().contains(&"Ada|y|".to_string()), "{:?}", r.lines());
    assert!(started.elapsed().as_secs() < 10, "Start-Sleep is skipped");
    let skipped = r.log.lock().unwrap().events.iter().any(|e| matches!(e, Event::Skipped { what, .. } if what == "slept 30 s (skipped)"));
    assert!(skipped);
}

const DEBUGGEE: &str = "function Get-Double($x) {
    $y = $x * 2
    return $y
}
$a = 1
$b = Get-Double 5
$c = $a + $b
Write-Output $c
";

#[test]
fn stepping_over_in_and_out() {
    let r = run_opts(DEBUGGEE, Opts { stop_on_entry: true, resumes: vec![Resume::StepOver, Resume::StepOver, Resume::StepIn, Resume::StepOut, Resume::Continue], ..Default::default() });
    let p = r.pauses();
    let lines: Vec<u32> = p.iter().map(|x| x.1).collect();
    assert_eq!(lines, [1, 5, 6, 2, 7], "{p:?}");
    assert_eq!(p[0].0, "entry");
    assert_eq!(p[3].2, "Get-Double");
    let stacks = r.log.lock().unwrap().stacks.clone();
    let inside = &stacks[3];
    assert_eq!(inside.len(), 2);
    assert_eq!((inside[0].0.as_str(), inside[0].1), ("Get-Double", 2));
    assert!(inside[0].2.contains(&"x".to_string()), "Local scope has $x: {inside:?}");
    assert_eq!((inside[1].0.as_str(), inside[1].1), ("<script>", 6));
    assert_eq!(r.out(), "11\n");
    // Step over a call: no pause inside the function.
    let r = run_opts(DEBUGGEE, Opts { bps: vec![(6, Bp::Yes)], resumes: vec![Resume::StepOver, Resume::Continue], ..Default::default() });
    let lines: Vec<(String, u32)> = r.pauses().iter().map(|x| (x.0.clone(), x.1)).collect();
    assert_eq!(lines, [("breakpoint".to_string(), 6), ("step".to_string(), 7)]);
    // Stop ends the run.
    let r = run_opts(DEBUGGEE, Opts { bps: vec![(5, Bp::Yes)], resumes: vec![Resume::Stop], ..Default::default() });
    assert_eq!(r.out(), "");
    assert!(r.outcome.error.unwrap().contains("stopped"));
}

#[test]
fn logpoints_and_conditional_breakpoints() {
    let r = run_opts(DEBUGGEE, Opts { bps: vec![(7, Bp::Log("c will be {$a + $b}, x={$x}".into())), (2, Bp::When("$x -eq 5".into()))], ..Default::default() });
    let p = r.pauses();
    assert_eq!(p.len(), 1, "the condition holds once: {p:?}");
    assert_eq!((p[0].0.as_str(), p[0].1), ("breakpoint", 2));
    assert!(r.out().contains("c will be 11, x="), "{}", r.out());
    let r = run_opts(DEBUGGEE, Opts { bps: vec![(2, Bp::When("$x -eq 99".into()))], ..Default::default() });
    assert!(r.pauses().is_empty());
}

#[test]
fn evaluate_in_a_paused_frame() {
    let evals = vec![vec!["$x".into(), "$x * 10".into()], vec!["$b * 2".into(), "$a = 100".into(), "$nope.Foo()".into(), "Remove-Item /kw-not-there-at-all".into()]];
    let r = run_opts(DEBUGGEE, Opts { bps: vec![(2, Bp::Yes), (7, Bp::Yes)], evals, ..Default::default() });
    let ev = r.log.lock().unwrap().evals.clone();
    assert_eq!(ev[0], Ok("5".into()));
    assert_eq!(ev[1], Ok("50".into()));
    assert_eq!(ev[2], Ok("20".into()));
    assert_eq!(ev[3], Ok("100".into()));
    assert!(ev[4].as_ref().unwrap_err().contains("null-valued"), "{:?}", ev[4]);
    assert!(ev[5].as_ref().unwrap_err().contains("does not exist"), "{:?}", ev[5]);
    // The assignment in the console changed the run: 100 + 10.
    assert_eq!(r.out(), "110\n");
}

#[test]
fn simulated_writes_never_touch_the_disk() {
    let d = temp_dir("vfs");
    std::fs::write(d.join("keep.txt"), "orig\n").unwrap();
    let ds = d.display().to_string();
    let src = format!(
        r#"$d = '{ds}'
Remove-Item "$d/keep.txt"
Write-Output (Test-Path "$d/keep.txt")
Set-Content -Path "$d/new.txt" -Value 'line1', 'line2'
Write-Output (Test-Path "$d/new.txt")
Write-Output ((Get-Content "$d/new.txt") -join '|')
Add-Content "$d/new.txt" 'line3'
Write-Output (Get-Content "$d/new.txt" -Raw)
"redirected" > "$d/out.log"
Write-Output (Get-Content "$d/out.log")
New-Item -ItemType Directory -Path "$d/sub" | Out-Null
Write-Output (Test-Path "$d/sub" -PathType Container)
Copy-Item "$d/new.txt" "$d/sub"
Write-Output (Test-Path "$d/sub/new.txt")
Move-Item "$d/out.log" "$d/moved.log"
Write-Output "$(Test-Path "$d/out.log") $(Test-Path "$d/moved.log")"
Write-Output ((Get-ChildItem $d).Name -join ',')
Remove-Item "$d/missing.txt"
"#
    );
    let r = run(&src);
    assert_eq!(r.lines(), ["False", "True", "line1|line2", "line1", "line2", "line3", "redirected", "True", "True", "False True", "moved.log,new.txt,sub"]);
    assert!(r.err().contains("missing.txt") && r.err().contains("does not exist"), "{}", r.err());
    // The real disk is as it was.
    assert_eq!(std::fs::read_to_string(d.join("keep.txt")).unwrap(), "orig\n");
    for f in ["new.txt", "out.log", "sub", "moved.log"] {
        assert!(!d.join(f).exists(), "{f} must not exist");
    }
    assert_eq!(r.outcome.writes, 7, "{:#?}", r.writes());
    let w = r.writes();
    assert!(w[0].1.starts_with("delete ") && w[0].1.contains("keep.txt"), "{w:?}");
    assert!(w.iter().any(|(_, e)| e.contains("2 line(s)") && e.contains("new.txt")), "{w:?}");
    // The listing ran for real (pwsh) and the simulation was applied on top.
    assert!(r.ran().iter().any(|(c, _, _, p)| c.starts_with("Get-ChildItem") && p == "local"), "{:?}", r.ran());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn real_reads_run_on_the_target() {
    let d = temp_dir("reads");
    std::fs::write(d.join("a.txt"), "A").unwrap();
    std::fs::write(d.join("b.log"), "B").unwrap();
    let ds = d.display().to_string();
    let src = format!(
        r#"$files = Get-ChildItem -Path '{ds}' -Filter '*.txt'
Write-Output $files.Name
$v = git --version
Write-Output ($v -like 'git version*')
$l = ls '{ds}'
Write-Output ($l -join ',')
Write-Output $LASTEXITCODE
$t = Get-Content '{ds}/a.txt'
Write-Output "t=$t"
"#
    );
    let r = run(&src);
    assert_eq!(r.err(), "");
    assert_eq!(r.lines(), ["a.txt", "True", "a.txt,b.log", "0", "t=A"]);
    let ran = r.ran();
    assert!(ran.iter().any(|(c, o, code, p)| c.starts_with("Get-ChildItem") && o.contains("a.txt") && *code == 0 && p == "local"), "{ran:?}");
    assert!(ran.iter().any(|(c, o, _, _)| c == "git --version" && o.starts_with("git version")), "{ran:?}");
    assert!(ran.iter().any(|(c, _, _, _)| c.starts_with("ls ")), "{ran:?}");
    assert_eq!(r.outcome.ran, ran.len());
    assert!(r.outcome.ran >= 4);
    assert_eq!(r.outcome.writes, 0);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unknown_and_changing_commands_are_not_run() {
    let d = temp_dir("writes");
    let ds = d.display().to_string();
    let src = format!(
        r#"$D = '{ds}'
touch "$D/touched.txt"
New-Item -Path "$D/created.txt" -ItemType File
Restart-Service -Name nginx
some-unknown-tool --flag "$D/x"
Stop-Computer -Force
Invoke-RestMethod -Uri http://127.0.0.1:9/api -Method Post -Body '{{}}'
$item = [pscustomobject]@{{ Name = 'f' }}
$item.Delete()
[System.IO.File]::WriteAllText("$D/net.txt", 'hello')
Write-Output (Test-Path "$D/touched.txt")
Write-Output (Get-Content "$D/net.txt")
"#
    );
    let r = run(&src);
    for f in ["touched.txt", "created.txt", "x", "net.txt"] {
        assert!(!d.join(f).exists(), "{f} must not exist");
    }
    let w = r.writes();
    assert_eq!(r.outcome.writes, 8, "{w:#?}");
    assert!(w.iter().any(|(c, _)| c.starts_with("touch ")), "{w:?}");
    assert!(w.iter().any(|(_, e)| e.contains("restart the service")), "{w:?}");
    assert!(w.iter().any(|(c, _)| c.starts_with("some-unknown-tool")), "{w:?}");
    assert!(w.iter().any(|(c, _)| c.starts_with("Stop-Computer")), "{w:?}");
    assert!(w.iter().any(|(_, e)| e.contains("HTTP request")), "{w:?}");
    assert!(w.iter().any(|(c, _)| c.contains("Delete()")), "{w:?}");
    let lines = r.lines();
    assert_eq!(lines[lines.len() - 2..], ["True", "hello"], "{lines:?}");
    assert_eq!(r.outcome.ran, 0, "{:?}", r.ran());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn script_parameters_and_exit_codes() {
    let src = "param([string]$Env = 'dev', [int]$Count = 1, [switch]$Force)\nWrite-Output \"$Env $Count $Force $($args.Count)\"\n";
    let r = run_opts(src, Opts { args: vec!["-Env".into(), "prod".into(), "5".into(), "-Force".into(), "extra".into()], ..Default::default() });
    assert_eq!(r.lines(), ["prod 5 True 1"]);
    // A failing native read sets $LASTEXITCODE, which is the exit code.
    let r = run("ls /nonexistent-kw-dir 2>$null\nWrite-Output \"code=$LASTEXITCODE ok=$?\"");
    assert!(r.out().starts_with("code=") && !r.out().starts_with("code=0") && r.out().contains("ok=False"), "{}", r.out());
    assert_ne!(r.outcome.exit_code, 0);
    assert_eq!(r.err(), "", "2>$null hides the error output");
}

#[test]
fn environment_scope_shows_only_touched_variables() {
    type Scopes = Arc<Mutex<Vec<(String, Vec<String>)>>>;
    struct Peek(Scopes);
    impl Control for Peek {
        fn breakpoint(&mut self, loc: &crate::core::Loc) -> Bp {
            if loc.line == 4 { Bp::Yes } else { Bp::No }
        }
        fn pause(&mut self, _r: &str, view: &mut dyn Inspect) -> Resume {
            let f = view.frames();
            *self.0.lock().unwrap() = f[0].scopes.iter().map(|(n, vars)| (n.clone(), vars.iter().map(|(k, _)| k.clone()).collect())).collect();
            Resume::Continue
        }
        fn event(&mut self, _e: Event) {}
    }
    let seen = Arc::new(Mutex::new(vec![]));
    let d = temp_dir("scopes");
    let setup = Setup {
        path: script_path(),
        text: format!("$env:KW_SET = 'a'\n$h = $env:HOME\nSet-Content '{}/f.txt' 'x'\nWrite-Output $h\n", d.display()),
        args: vec![],
        runner: Runner::open(Place::Local).unwrap(),
        env: std::env::vars().collect(),
        cwd: "/".into(),
        input: vec![],
        reads: vec![],
        stop_on_entry: false,
        control: Box::new(Peek(seen.clone())),
    };
    engine::start(setup).unwrap().run();
    let scopes = seen.lock().unwrap().clone();
    let names: Vec<&str> = scopes.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Script", "Environment", "Simulated files"]);
    assert_eq!(scopes[1].1, ["KW_SET", "HOME"]);
    assert!(scopes[0].1.contains(&"h".to_string()));
    assert!(scopes[2].1[0].ends_with("f.txt"));
    assert!(!d.join("f.txt").exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn script_blocks_and_types() {
    let r = run("$sb = { param($a) $a + 1 }\nWrite-Output (& $sb 41)\nWrite-Output $sb.Invoke(1)\n$m = @{ a = 1 }\nWrite-Output ($m -is [hashtable])\n");
    assert_eq!(r.lines(), ["42", "2", "True"]);
    let v = super::value::cast("string[]", Val::List(vec![Val::Int(1)])).unwrap();
    assert_eq!(v, Val::List(vec![Val::Str("1".into())]));
}

#[test]
fn a_realistic_deploy_script() {
    let src = r#"#!/usr/bin/env pwsh
[CmdletBinding()]
param(
    [Parameter(Mandatory = $false)]
    [ValidateSet('dev', 'prod')]
    [string]$Environment = 'dev',
    [switch]$WhatIfMode
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$root = $PSScriptRoot
$config = @{
    dev  = @{ Url = 'http://dev.local'; Replicas = 1 }
    prod = @{ Url = 'https://prod.example.com'; Replicas = 3 }
}
$settings = $config[$Environment]
Write-Host "Deploying to $Environment ($($settings.Url)) with $($settings.Replicas) replica(s)" -ForegroundColor Cyan

function Write-Log {
    param([string]$Message, [ValidateSet('INFO', 'WARN', 'ERROR')][string]$Level = 'INFO')
    Write-Host "[$Level] $Message"
}

$buildDir = Join-Path $root 'build'
if (-not (Test-Path $buildDir)) {
    Write-Log "Creating $buildDir"
    New-Item -ItemType Directory -Path $buildDir -Force | Out-Null
}

$files = @('app.dll', 'app.config')
foreach ($f in $files) {
    $target = Join-Path $buildDir $f
    Set-Content -Path $target -Value "content of $f"
}
$count = (Get-ChildItem $buildDir).Count
Write-Log "Built $count file(s)"
$mode = if ($WhatIfMode) { 'dry' } else { 'live' }
$summary = "{0} deploy of {1} files" -f $mode, $count

try {
    if ($Environment -eq 'prod' -and -not $WhatIfMode) {
        Restart-Service -Name 'app' -ErrorAction Stop
    }
    $resp = @{ status = 'ok' }
    if ($resp.status -ne 'ok') { throw "health check failed" }
    Write-Log "Health check passed: $summary"
} catch {
    Write-Log "Deploy failed: $_" -Level ERROR
    exit 1
}
Write-Log 'Done'
exit 0
"#;
    let r = run_opts(src, Opts { args: vec!["-Environment".into(), "prod".into()], ..Default::default() });
    assert_eq!(r.err(), "");
    let root = script_path().parent().unwrap().display().to_string();
    assert_eq!(
        r.lines(),
        [
            "Deploying to prod (https://prod.example.com) with 3 replica(s)".to_string(),
            format!("[INFO] Creating {root}/build"),
            "[INFO] Built 2 file(s)".into(),
            "[INFO] Health check passed: live deploy of 2 files".into(),
            "[INFO] Done".into(),
        ]
    );
    assert_eq!(r.outcome.exit_code, 0);
    assert_eq!(r.outcome.writes, 4, "{:#?}", r.writes());
    assert!(!std::path::Path::new(&format!("{root}/build")).exists());
}

#[test]
fn common_idioms() {
    let src = r#"
$h = [ordered]@{ dev = 1; prod = 2 }
$h.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }
foreach ($key in $h.Keys) { "k:$key" }
Write-Output $h.ContainsKey('dev')
$x = @()
if ($null -ne $x -and $x.Count -gt 0) { 'nonempty' } else { 'empty' }
@(5).Count
"home is set: $(${env:HOME} -ne $null)"
function Get-List { $l = @(1, 2); return , $l }
(Get-List).Count
$a = 1, 2, 3; $a[0] = 9; $a -join ''
$obj = New-Object PSObject -Property @{ X = 1 }; $obj.X
('a, b ,c' -split '\s*,\s*') -join '|'
"a" -eq "A"
$v = 'b'
$r = switch ($v) { 'a' { 1 } default { 2 } }
$r
switch (1, 2, 3) { { $_ -ge 2 } { "big $_" } }
"{0,-5}|" -f 'ab'
if ('key=some value' -match '^(?<name>\w+)=(?<val>.*)$') { "$($Matches.name) -> $($Matches['val'])" }
'me@host' -replace '(\w+)@(\w+)', '$2 at $1'
$total = 0
1..3 | ForEach-Object { $total += $PSItem }
$total
$s = 'abc' # trailing comment
$s.Length
$str = "multi" + `
    "line"
$str
[string]::Format('{0}-{1}', 'x', 'y')
$nested = @{ a = @{ b = @(10, 20) } }
$nested.a.b[1]
$nested.a.b[1] = 21
$nested['a']['b'] -join ','
$p = [pscustomobject]@{ Name = 'n' }
$p | Add-Member -NotePropertyName Extra -NotePropertyValue 1
Add-Member -InputObject $p -MemberType NoteProperty -Name More -Value 'm'
$q = $p | Add-Member -NotePropertyName Q -NotePropertyValue 3 -PassThru
"$($p.Name) $($p.Extra) $($p.More) $($q.Q)"
,@(1, 2) | ForEach-Object { $_.Count }
'done'
"#;
    let r = run(src);
    assert_eq!(r.err(), "");
    assert_eq!(
        r.lines(),
        ["dev=1", "prod=2", "k:dev", "k:prod", "True", "empty", "1", "home is set: True", "2", "923", "1", "a|b|c", "True", "2", "big 2", "big 3", "ab   |", "key -> some value", "host at me", "6", "3", "multiline", "x-y", "20", "10,21", "n 1 m 3", "2", "done"]
    );
}

#[test]
fn loads_through_the_adapter() {
    let d = temp_dir("adapter");
    let script = d.join("deploy.ps1");
    std::fs::write(&script, "param($Who)\n$greeting = \"hi $Who from $(Split-Path $PSScriptRoot -Leaf)\"\nWrite-Host $greeting\nRemove-Item $PSCommandPath\n").unwrap();
    let log = Arc::new(Mutex::new(Log::default()));
    let control = Fake { log: log.clone(), bps: vec![], resumes: VecDeque::new(), evals: VecDeque::new() };
    let args = serde_json::json!({ "program": script.display().to_string(), "args": ["kw"], "stopOnEntry": false });
    let mut s = crate::adapter::load(&args, Box::new(control)).unwrap();
    let o = s.run();
    let r = Run { outcome: o, log };
    let dir_name = d.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(r.out(), format!("hi kw from {dir_name}\n"));
    assert_eq!(r.outcome.writes, 1);
    assert!(script.exists(), "the script deleting itself was only simulated");
    let _ = std::fs::remove_dir_all(&d);
}
