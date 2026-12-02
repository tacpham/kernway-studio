//! The interpreter on real scripts, with a recording debugger.

use super::*;
use crate::target::Place;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Log {
    out: String,
    err: String,
    events: Vec<Event>,
    /// (reason, line, depth of the stack)
    pauses: Vec<(String, u32, usize)>,
    /// The watch expression's value at each pause.
    watched: Vec<String>,
}

struct Rec {
    log: Arc<Mutex<Log>>,
    bps: Vec<(u32, Bp)>,
    resume: Vec<Resume>,
    watch: Option<String>,
}

impl Control for Rec {
    fn breakpoint(&mut self, loc: &Loc) -> Bp {
        self.bps.iter().find(|(l, _)| *l == loc.line).map(|(_, b)| b.clone()).unwrap_or(Bp::No)
    }
    fn pause(&mut self, reason: &str, view: &mut dyn Inspect) -> Resume {
        let frames = view.frames();
        self.log.lock().unwrap().pauses.push((reason.into(), frames[0].line, frames.len()));
        if let Some(w) = &self.watch {
            let v = view.evaluate(w).map(|v| match v {
                Val::Str(s) => s,
                v => v.display(),
            });
            self.log.lock().unwrap().watched.push(v.unwrap_or_else(|e| format!("error: {e}")));
        }
        if self.resume.is_empty() { Resume::Continue } else { self.resume.remove(0) }
    }
    fn event(&mut self, e: Event) {
        let mut log = self.log.lock().unwrap();
        match &e {
            Event::Output { text, error: false } => log.out.push_str(text),
            Event::Output { text, error: true } => log.err.push_str(text),
            _ => {}
        }
        log.events.push(e);
    }
}

struct Run {
    dir: PathBuf,
    log: Arc<Mutex<Log>>,
    outcome: Outcome,
}

fn tmp(name: &str) -> PathBuf {
    // Tests run in parallel and several share a name (`run` → "plain"): one folder each.
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("kw-shsim-{}-{name}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

fn rec(bps: Vec<(u32, Bp)>, resume: Vec<Resume>, watch: Option<&str>) -> impl FnOnce(Arc<Mutex<Log>>) -> Rec {
    move |log| Rec { log, bps, resume, watch: watch.map(str::to_string) }
}

fn run_with(name: &str, script: &str, args: &[&str], input: &[&str], c: impl FnOnce(Arc<Mutex<Log>>) -> Rec, setup_dir: impl FnOnce(&std::path::Path)) -> Run {
    let dir = tmp(name);
    setup_dir(&dir);
    let path = dir.join("script.sh");
    std::fs::write(&path, script).unwrap();
    let log = Arc::new(Mutex::new(Log::default()));
    let runner = Runner::open(Place::Local).unwrap();
    let (env, _) = runner.environment().unwrap();
    let setup = Setup {
        path,
        text: script.into(),
        args: args.iter().map(|s| s.to_string()).collect(),
        runner,
        env,
        cwd: dir.display().to_string(),
        input: input.iter().map(|s| s.to_string()).collect(),
        reads: vec![],
        stop_on_entry: false,
        control: Box::new(c(log.clone())),
    };
    let mut s = start(setup).unwrap();
    let outcome = s.run();
    Run { dir, log, outcome }
}

fn run(script: &str) -> Run {
    run_with("plain", script, &[], &[], rec(vec![], vec![], None), |_| {})
}

fn out(r: &Run) -> String {
    r.log.lock().unwrap().out.clone()
}

fn err(r: &Run) -> String {
    r.log.lock().unwrap().err.clone()
}

#[test]
fn variables_quoting_and_expansions() {
    let r = run(r#"
name="web 1"
echo "hi $name" '$name' ${name// /_} ${#name} ${name^^}
u=${missing:-none}; echo $u ${missing:+x}end
p=/a/b/c.tar.gz; echo ${p##*/} ${p%%.*} ${p#*/} ${p%.*}
arr=(one "two three" four); echo ${#arr[@]} "${arr[1]}" ${arr[@]:1:1}
for x in "${arr[@]}"; do printf '[%s]' "$x"; done; echo
declare -A m; m[k]=v; m[z]=w; echo ${m[k]} ${!m[@]}
echo $((2**8 + 1)) $(( ${#arr[@]} * 2 ))
i=0; while (( i < 3 )); do i=$((i+1)); done; echo i=$i
echo {a,b}{1,2} f{1..3}
s="a:b:c"; IFS=: read -r x y z <<< "$s"; echo "$x|$y|$z"
echo "$(echo inner $(echo nested))"
printf '%-5s|%03d|%.2f|%x\n' ab 7 3.14159 255
echo ~ | grep -q / && echo tilde
"#);
    assert_eq!(
        out(&r),
        "hi web 1 $name web_1 5 WEB 1\nnone end\nc.tar.gz /a/b/c a/b/c.tar.gz /a/b/c.tar\n3 two three two three\n[one][two three][four]\nv k z\n257 6\ni=3\na1 a2 b1 b2 f1 f2 f3\na|b|c\ninner nested\nab   |007|3.14|ff\ntilde\n",
        "{}",
        err(&r)
    );
    assert_eq!(r.outcome.exit_code, 0);
}

#[test]
fn functions_locals_case_and_control_flow() {
    let script = r#"
greet() {
  local who=${1:-nobody}
  echo "hello $who ($#)"
  return 3
}
who=outer
greet alice bob; echo "status $? who=$who"
for f in a b c d; do
  case $f in
    a) continue ;;
    c|d) echo "cd:$f"; break ;;
    *) echo "other:$f" ;;
  esac
done
if [[ $who == out* && -n $who ]]; then echo glob-ok; fi
[ 3 -gt 2 ] && echo num-ok || echo bad
[[ "v1.2.3" =~ ^v([0-9]+)\.([0-9]+) ]] && echo "re ${BASH_REMATCH[1]}.${BASH_REMATCH[2]}"
x=$(false) || echo "sub failed $?"
while read -r line; do echo "got:$line"; done <<END
first
second
END
read -p "Deploy? " answer; echo "answer=$answer"
set -- p q r; shift; echo "$@ $#"
"#;
    let r = run_with("funcs", script, &["arg1"], &["yes"], rec(vec![], vec![], None), |_| {});
    assert_eq!(out(&r), "hello alice (2)\nstatus 3 who=outer\nother:b\ncd:c\nglob-ok\nnum-ok\nre 1.2\nsub failed 1\ngot:first\ngot:second\nanswer=yes\nq r 2\n", "{}", err(&r));
}

#[test]
fn reads_run_and_writes_are_simulated() {
    let script = r#"
set -e
ls *.txt
count=$(ls | wc -l | tr -d ' ')
echo "files: $count"
rm -rf keep.txt data
[ -f keep.txt ] && echo still-there || echo gone
echo "report" > out.log
echo "line 2" >> out.log
cat out.log
mkdir -p build/dist
[ -d build/dist ] && echo made-dir
cd build && pwd | sed 's|.*/||'
systemctl restart nginx
touch new.txt; ls new.txt 2>/dev/null || echo "not really there"
for f in ../*.txt; do echo "glob:$f"; done
"#;
    let r = run_with("files", script, &[], &[], rec(vec![], vec![], None), |d| {
        std::fs::write(d.join("keep.txt"), "important").unwrap();
        std::fs::write(d.join("b.txt"), "b").unwrap();
        std::fs::create_dir(d.join("data")).unwrap();
    });
    assert_eq!(out(&r), "b.txt\nkeep.txt\nfiles: 4\ngone\nreport\nline 2\nmade-dir\nbuild\nnot really there\nglob:../b.txt\n", "{}", err(&r));
    // Nothing was touched for real.
    assert_eq!(std::fs::read_to_string(r.dir.join("keep.txt")).unwrap(), "important");
    assert!(r.dir.join("data").is_dir());
    assert!(!r.dir.join("out.log").exists());
    assert!(!r.dir.join("build").exists());
    assert!(!r.dir.join("new.txt").exists());
    let log = r.log.lock().unwrap();
    let writes: Vec<String> = log.events.iter().filter_map(|e| if let Event::Write { effect, .. } = e { Some(effect.clone()) } else { None }).collect();
    assert_eq!(writes, ["delete keep.txt data", "write 7 bytes into out.log", "append 7 bytes to out.log", "create the folder build/dist", "systemctl restart nginx", "create / touch new.txt"]);
    assert!(log.events.iter().any(|e| matches!(e, Event::Ran { command, .. } if command == "ls b.txt keep.txt")));
    assert_eq!(r.outcome.exit_code, 0);
    assert_eq!(r.outcome.writes, 6);
}

#[test]
fn set_e_stops_and_unknown_commands_are_not_run() {
    let r = run_with("sete", "set -e\necho start\nmy-deploy-tool --prod\nfalse\necho never\n", &[], &[], rec(vec![], vec![], None), |_| {});
    assert_eq!(out(&r), "start\n");
    assert_eq!(r.outcome.exit_code, 1);
    assert!(r.log.lock().unwrap().events.iter().any(|e| matches!(e, Event::Write { effect, .. } if effect == "run my-deploy-tool --prod")));
    // The EXIT trap runs at the end.
    let r = run("trap 'echo bye $?' EXIT\nexit 4\n");
    assert_eq!(out(&r), "bye 4\n");
    assert_eq!(r.outcome.exit_code, 4);
}

#[test]
fn breakpoints_stepping_and_the_console() {
    let script = "f() {\n  local n=$1\n  echo in-f $n\n}\nx=1\nf 5\nx=2\necho done $x\n";
    // Breakpoint on line 6, then step in (line 2), step over (3), step out (7), continue.
    let r = run_with("steps", script, &[], &[], rec(vec![(6, Bp::Yes)], vec![Resume::StepIn, Resume::StepOver, Resume::StepOut, Resume::Continue], Some("$x")), |_| {});
    let log = r.log.lock().unwrap();
    assert_eq!(log.pauses, vec![("breakpoint".into(), 6, 1), ("step".into(), 2, 2), ("step".into(), 3, 2), ("step".into(), 7, 1)]);
    assert_eq!(log.watched, ["1", "1", "1", "1"]);
    drop(log);
    // A conditional breakpoint and a logpoint.
    let r = run_with("cond", "for i in 1 2 3 4; do\n  y=$i\n  z=$y\ndone\n", &[], &[], rec(vec![(2, Bp::When("$i -ge 3".into())), (3, Bp::Log("i is {i}".into()))], vec![], Some("$i")), |_| {});
    assert_eq!(r.log.lock().unwrap().watched, ["3", "4"]);
    assert_eq!(out(&r), "i is 1\ni is 2\ni is 3\ni is 4\n");
    // Conditions written the way a script tests: `[[ … ]]`, `[ … ]`, `(( … ))`.
    for cond in ["[[ $i -eq 3 ]]", "[ \"$i\" -eq 3 ]", "(( i == 3 ))", "$i == 3"] {
        let r = run_with("cond2", "for i in 1 2 3 4; do\n  y=$i\ndone\n", &[], &[], rec(vec![(2, Bp::When(cond.into()))], vec![], Some("$i")), |_| {});
        assert_eq!(r.log.lock().unwrap().watched, ["3"], "condition {cond}");
    }
    // The console: values, commands, assignments.
    let r = run_with("console", "a=(x y)\nb=1\necho b=$b\n", &[], &[], rec(vec![(3, Bp::Yes)], vec![], Some("b=42; echo set")), |_| {});
    assert_eq!(out(&r), "b=42\n", "assigned from the console");
    assert_eq!(r.log.lock().unwrap().watched, ["set"]);
}

#[test]
fn the_variables_view() {
    let dir = tmp("vars");
    let runner = Runner::open(Place::Local).unwrap();
    let setup = Setup { path: dir.join("s.sh"), text: String::new(), args: vec!["a1".into()], runner, env: vec![("HOME".into(), "/h".into())], cwd: dir.display().to_string(), input: vec![], reads: vec![], stop_on_entry: false, control: Box::new(NoControl) };
    let mut sh = Sh::new(setup, vec![]);
    sh.run_text("export STAGE=prod; list=(a b); echo x > f.txt", false).unwrap();
    let frames = sh.frames();
    let names: Vec<&str> = frames[0].scopes.iter().map(|s| s.0.as_str()).collect();
    // The script's variables first (the scope shown open), its own $1… after.
    assert_eq!(names, ["Script", "Arguments", "Environment (changed)", "Shell", "Simulated files"]);
    let script = &frames[0].scopes[0].1;
    assert!(script.iter().any(|(n, v)| n == "list" && *v == Val::List(vec![Val::Str("a".into()), Val::Str("b".into())])));
    assert_eq!(frames[0].scopes[2].1, vec![("STAGE".to_string(), Val::Str("prod".into()))]);
    assert!(!dir.join("f.txt").exists());
    assert_eq!(sh.evaluate("cat f.txt").unwrap(), Val::Str("x".into()), "the console sees the simulated file");
}

/// Simulate `script` with its reads running on `place` (cwd `/tmp` there).
fn run_on(place: Place, script: &str) -> Result<Run, String> {
    let dir = tmp("remote");
    let path = dir.join("script.sh");
    std::fs::write(&path, script).unwrap();
    let log = Arc::new(Mutex::new(Log::default()));
    let runner = Runner::open(place)?;
    let (env, _) = runner.environment()?;
    let setup = Setup {
        path,
        text: script.into(),
        args: vec![],
        runner,
        env,
        cwd: "/tmp".into(),
        input: vec![],
        reads: vec![],
        stop_on_entry: false,
        control: Box::new(rec(vec![], vec![], None)(log.clone())),
    };
    let outcome = start(setup).map_err(|e| format!("{e:?}"))?.run();
    Ok(Run { dir, log, outcome })
}

/// Reads run on the target, writes never do: what the script sees is the
/// container's / host's, and its files are still there afterwards.
const REMOTE_SCRIPT: &str = r#"
echo "on $(cat /etc/hostname)"
[ -f /etc/ssh/sshd_config ] && echo has-sshd
echo "user $(whoami)"
rm -rf /tmp/kw-sim-keep
[ -d /tmp/kw-sim-keep ] && echo still-there-for-real || echo gone-in-the-simulation
"#;

fn container_running(name: &str) -> bool {
    studio_sys::process::command("docker").args(["inspect", "-f", "{{.State.Running}}", name]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "true")
}

fn check_remote(r: &Run, host: &str, user: &str) {
    assert_eq!(out(r), format!("on {host}\nhas-sshd\nuser {user}\ngone-in-the-simulation\n"), "{}", err(r));
    let log = r.log.lock().unwrap();
    assert!(log.events.iter().any(|e| matches!(e, Event::Write { command, .. } if command.starts_with("rm "))), "rm was previewed");
}

/// `docker:<container>`: the studio's sshd test container (tests/support/ssh-docker.sh).
#[test]
fn reads_run_inside_a_docker_container() {
    const C: &str = "kernway-studio-sshd";
    if !container_running(C) {
        eprintln!("{C} is not running — skipping");
        return;
    }
    let exec = |cmd: &str| studio_sys::process::command("docker").args(["exec", C, "sh", "-c", cmd]).output().unwrap();
    assert!(exec("mkdir -p /tmp/kw-sim-keep && touch /tmp/kw-sim-keep/f").status.success());
    let host = String::from_utf8_lossy(&exec("cat /etc/hostname").stdout).trim().to_string();
    let r = run_on(Place::Docker(C.into()), REMOTE_SCRIPT).unwrap();
    check_remote(&r, &host, "root");
    assert!(exec("test -f /tmp/kw-sim-keep/f").status.success(), "the container's files were not touched");
    // A container that is not running: refused up front.
    assert!(run_on(Place::Docker("kw-no-such-container".into()), "ls").err().is_some_and(|e| e.contains("not running")));
}

/// `ssh:<host>`: the same container over SSH (`KERNWAY_SSH_LIVE=1`).
#[test]
fn reads_run_on_a_remote_host_over_ssh() {
    if std::env::var("KERNWAY_SSH_LIVE").is_err() {
        return;
    }
    use studio_ssh::{AuthKind, Conn, Event as SshEvent, HostKeyIssue, Target};
    // The keys tests/support/ssh-docker.sh made, in the workspace's target/ (two levels up).
    let keys = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ssh-studio/keys");
    let kh = tmp("ssh-kh").join("known_hosts");
    let mut t = Target { host: "127.0.0.1".into(), port: 2232, user: "kw".into(), auth: AuthKind::Key(keys.join("id_ed25519").display().to_string()), password: None, passphrase: None, known_hosts: kh, accept: None };
    // First contact: accept the host key, as the Remote Hosts window does.
    let c = Conn::open(t.clone(), || {});
    let fp = loop {
        match c.events.recv_timeout(std::time::Duration::from_secs(20)).expect("an answer") {
            SshEvent::HostKey(HostKeyIssue::Unknown { fingerprint, .. }) => break fingerprint,
            SshEvent::Connected { .. } => panic!("host key accepted without asking"),
            SshEvent::Failed(e) => panic!("could not connect: {e}"),
            SshEvent::AuthFailed { allowed } => panic!("key refused (allowed: {allowed:?})"),
            _ => {}
        }
    };
    c.disconnect();
    t.accept = Some(fp);
    crate::target::register_host("studio-sshd", t);
    let exec = |cmd: &str| studio_sys::process::command("docker").args(["exec", "kernway-studio-sshd", "sh", "-c", cmd]).output().unwrap();
    assert!(exec("mkdir -p /tmp/kw-sim-keep && touch /tmp/kw-sim-keep/f && chmod -R 777 /tmp/kw-sim-keep").status.success());
    let host = String::from_utf8_lossy(&exec("cat /etc/hostname").stdout).trim().to_string();
    let r = run_on(Place::Ssh("studio-sshd".into()), REMOTE_SCRIPT).unwrap();
    check_remote(&r, &host, "kw");
    assert!(exec("test -f /tmp/kw-sim-keep/f").status.success(), "the host's files were not touched");
}

/// An arithmetic `for ((…))` loop: a breakpoint in its body stops (with its
/// condition), and stepping out of a function that has one stops in the caller.
#[test]
fn arithmetic_for_loops_are_debugged_like_any_loop() {
    let script = "total() {\n  local s=0\n  for ((i = 0; i < 3; i++)); do\n    s=$((s + i))\n  done\n  t=$s\n}\ntotal\necho done $t\n";
    // In the body, when i is 2.
    let r = run_with("afor", script, &[], &[], rec(vec![(4, Bp::When("[ $i -eq 2 ]".into()))], vec![], Some("$i")), |_| {});
    assert_eq!(r.log.lock().unwrap().watched, ["2"], "the body's breakpoint, i == 2");
    // Into total, out again: back in the caller, on the next line.
    let r = run_with("afor-out", script, &[], &[], rec(vec![(8, Bp::Yes)], vec![Resume::StepIn, Resume::StepOut, Resume::Continue], None), |_| {});
    let pauses: Vec<(String, u32)> = r.log.lock().unwrap().pauses.iter().map(|(r, l, _)| (r.clone(), *l)).collect();
    assert_eq!(pauses, vec![("breakpoint".into(), 8), ("step".into(), 2), ("step".into(), 9)]);
}

/// A map given as a flat list of keys and values (`typeset -A m; m=(tea 4 milk 2)`):
/// its entries (zsh, bash 5.1+).
#[test]
fn a_map_from_key_value_pairs() {
    let r = run_with("pairs", "typeset -A m\nm=(tea 4 milk 2)\necho ${m[tea]} ${m[milk]} ${#m[@]}\n", &[], &[], rec(vec![], vec![], None), |_| {});
    assert_eq!(out(&r), "4 2 2\n");
}


#[test]
fn an_assignment_keeps_the_status_it_reads() {
    // Purpose: `s=$?` saves the previous command's exit status, as in bash
    // (the assignment's own status is 0, or its last `$(…)`'s).
    // Input: a failing read, `false`, and a failing substitution.
    // Expected: 1, 1, then the substitution's 3 as the assignment's status;
    // inside a `$(…)`, `$?` starts as the status before it, then its own.
    let r = run("grep -q nothing-here /dev/null\ns=$?\nfalse\nf=$?\nx=$(exit 3)\nx=$?\ny=1\necho \"$s $f $x $?\"\nfalse\nz=$(echo $?; true; echo $?)\necho \"$z\"\n");
    assert_eq!(out(&r), "1 1 3 0\n1\n0\n");
}

#[test]
fn zsh_counts_arrays_from_one() {
    // Purpose: a zsh script reads its arrays as zsh does, not as bash.
    // Input: `items=(10 20 30)` in a `#!/bin/zsh` script, read by index, by
    // count, whole, in arithmetic, and one element written.
    // Expected: what /bin/zsh prints for the same script.
    let script = "#!/bin/zsh\nitems=(10 20 30)\necho \"${items[1]} ${items[3]} [${items[0]}] ${#items} $items\"\ns=0\nfor ((i = 1; i <= ${#items}; i++)); do s=$((s + items[i])); done\nitems[2]=25\necho \"$s ${items[2]} ${items[-1]}\"\n";
    let r = run(script);
    assert_eq!(out(&r), "10 30 [] 3 10 20 30\n60 25 30\n");
    if let Ok(o) = studio_sys::process::command("zsh").arg("-c").arg(script).output() {
        assert_eq!(String::from_utf8_lossy(&o.stdout), out(&r), "same as zsh itself");
    }
    // The same text as bash: from 0.
    let r = run(&script.replacen("zsh", "bash", 1).replace("${#items}; i++", "${#items[@]}; i++").replace("i = 1; i <=", "i = 0; i <"));
    assert_eq!(out(&r).lines().next(), Some("20  [10] 2 10"));
}
