//! Window side of automation: a tiny line-based JSON server on 127.0.0.1.
//!
//! The window writes `{port, token, pid}` to `<config dir>/automation.json`
//! (readable only by the user). Each request is one line:
//! `{"token": "…", "tool": "debug_state", "args": {…}}`, answered by one line:
//! `{"ok": true, "result": …}` or `{"ok": false, "error": "…"}`.
//!
//! Requests are handed to the UI thread through a channel (and a repaint is
//! requested) because the editor state lives there; the connection thread
//! just waits for the answer. Only loopback, only with the token — another
//! user or machine cannot drive the editor.

use super::Call;
use serde_json::{Value as J, json};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

/// Longest a call may take that does not say how long it waits (one that
/// does — `timeout_ms`, or the tool's own default — is waited for until
/// then: [`Call::due`]).
const CALL_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 * 60 });
/// After the moment a tool said it answers at the latest: time for the window
/// to send that answer (it may be drawing, or busy).
const DUE_MARGIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
/// How long the window has to show that it answers at all.
const CHECK_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

fn random_token() -> String {
    use std::hash::{BuildHasher, RandomState};
    // RandomState is seeded from the OS RNG; two hashes give 128 bits.
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let a = RandomState::new().hash_one((t, std::process::id()));
    let b = RandomState::new().hash_one((a, t));
    format!("{a:016x}{b:016x}")
}

// ---- One window: a kernway that is still starting is waited for, not doubled.
//
// The endpoint file appears only once the window is up (a few seconds after
// launch). Without this, an MCP call in between (Claude Code calling kernway
// just as the person opened it) found "not running" and started a second one.

/// How long a start may take before its mark is thought left over (a crash).
const STARTING_FOR: Duration = Duration::from_secs(30);

fn starting_file() -> Option<std::path::PathBuf> {
    Some(super::endpoint_file()?.with_file_name("starting"))
}

/// A kernway window is starting (written first thing at launch, from the
/// Dock / Finder / `open` too; removed once the endpoint is up).
pub fn mark_starting() {
    if let Some(f) = starting_file() {
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, std::process::id().to_string());
    }
}

/// Is a kernway window starting right now (a mark newer than [`STARTING_FOR`])?
pub fn someone_starting() -> bool {
    starting_file().is_some_and(|f| starting_at(&f))
}

fn starting_at(f: &std::path::Path) -> bool {
    std::fs::metadata(f).ok().and_then(|m| m.modified().ok()).and_then(|m| m.elapsed().ok()).is_some_and(|age| age < STARTING_FOR)
}

/// The right to open a window for a call about `project`: true for exactly
/// one of several callers at once (the mark is created, not overwritten; an
/// old one is replaced), and only while no window has it. Asked again under
/// the mark: the window may have come up — its folder said, its mark gone —
/// after the caller found none.
pub fn claim_start(project: Option<&std::path::Path>) -> bool {
    if someone_starting() {
        return false;
    }
    let up = || {
        let (windows, default) = known_windows();
        route(project, home().as_deref(), windows, default).0.iter().any(alive)
    };
    starting_file().is_none_or(|f| claim_unless(&f, up))
}

fn claim_unless(f: &std::path::Path, up: impl Fn() -> bool) -> bool {
    if !claim_at(f) {
        return false;
    }
    if !up() {
        return true;
    }
    // Given back — only the claim itself (empty): a window starting
    // meanwhile has written its own mark over it.
    if std::fs::metadata(f).is_ok_and(|m| m.len() == 0) {
        let _ = std::fs::remove_file(f);
    }
    false
}

fn claim_at(f: &std::path::Path) -> bool {
    if f.exists() && !starting_at(f) {
        let _ = std::fs::remove_file(f);
    }
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(f).is_ok()
}

fn started() {
    if let Some(f) = starting_file() {
        started_at(&f);
    }
}

/// The one mark is shared: only this window's own is taken away, not that of
/// another window which started meanwhile.
fn started_at(f: &std::path::Path) {
    if std::fs::read_to_string(f).is_ok_and(|pid| pid.trim() == std::process::id().to_string()) {
        let _ = std::fs::remove_file(f);
    }
}

/// Start listening; returns the channel the UI thread drains every frame.
/// `opening`: the folder this window is about to open, said at once — opening
/// it takes a while (it is scanned), and a call about it that found neither a
/// window with it nor one starting opened a second. Calls that come before
/// the window is ready wait in the channel.
pub fn start(notify: Arc<dyn Fn() + Send + Sync>, opening: Option<&std::path::Path>) -> Option<Receiver<Call>> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = random_token();
    let file = super::endpoint_file()?;
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let me = json!({ "port": port, "token": token, "pid": std::process::id(), "root": opening });
    write_private(&file, &me.to_string()).ok()?;
    *ME.lock().unwrap() = Some(me);
    write_window_file();
    started();
    let (tx, rx) = mpsc::channel::<Call>();
    std::thread::Builder::new()
        .name("automation".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let (tx, token, notify) = (tx.clone(), token.clone(), notify.clone());
                std::thread::spawn(move || serve(stream, &token, &tx, &*notify));
            }
        })
        .ok()?;
    Some(rx)
}

// ---------------------------------------------------------------- several windows
//
// Each window also writes `<config dir>/windows/<pid>.json` (its endpoint and
// the project it has open). `automation.json` names the window the person
// used last (written when a window gets the focus); a call goes to the window
// whose project holds the caller's folder, or else to that one.

/// This window's endpoint: `{port, token, pid, root}`.
static ME: std::sync::Mutex<Option<J>> = std::sync::Mutex::new(None);

fn windows_dir() -> Option<std::path::PathBuf> {
    Some(super::endpoint_file()?.with_file_name("windows"))
}

fn write_window_file() {
    let (Some(dir), Some(me)) = (windows_dir(), ME.lock().unwrap().clone()) else { return };
    let _ = std::fs::create_dir_all(&dir);
    let _ = write_private(&dir.join(format!("{}.json", std::process::id())), &me.to_string());
}

fn points_at_me(f: &std::path::Path) -> bool {
    std::fs::read_to_string(f).ok().and_then(|t| serde_json::from_str::<J>(&t).ok()).and_then(|v| v["pid"].as_u64()) == Some(std::process::id() as u64)
}

/// The project this window has open, or opens now (None: none), for callers
/// to find it.
pub fn set_root(root: Option<&std::path::Path>) {
    let Some(me) = ME.lock().unwrap().as_mut().map(|me| {
        me["root"] = json!(root);
        me.clone()
    }) else {
        return;
    };
    write_window_file();
    if let Some(f) = super::endpoint_file().filter(|f| points_at_me(f)) {
        let _ = write_private(&f, &me.to_string());
    }
}

/// This window is the one in use (it got the focus): calls with no project
/// of their own come here.
pub fn make_default() {
    let (Some(f), Some(me)) = (super::endpoint_file(), ME.lock().unwrap().clone()) else { return };
    if !points_at_me(&f) {
        let _ = write_private(&f, &me.to_string());
    }
    // Its own file was taken away (by an older kernway): calls find it again.
    if windows_dir().is_some_and(|d| !d.join(format!("{}.json", std::process::id())).exists()) {
        write_window_file();
    }
}

/// Is a window listening at this endpoint? (A file left by a crash is not.)
/// Only a refusal says that none is: on a loaded machine a window was slow to
/// take the call, counted as gone, lost its file, and the next agent's call
/// opened a second window on its project. (Windows refuses only after ~2 s,
/// hence the longer wait there; elsewhere at once, and this runs in the UI.)
fn alive(ep: &J) -> bool {
    let Some(port) = ep["port"].as_u64() else { return false };
    let at = (std::net::Ipv4Addr::LOCALHOST, port as u16).into();
    let wait = Duration::from_millis(if cfg!(windows) { 3000 } else { 300 });
    !matches!(TcpStream::connect_timeout(&at, wait), Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused)
}

/// The other kernway windows running (their endpoints); files of windows
/// that are gone are removed.
pub fn other_windows() -> Vec<J> {
    windows_dir().map(|d| others_in(&d, std::process::id() as u64)).unwrap_or_default()
}

fn others_in(dir: &std::path::Path, me: u64) -> Vec<J> {
    let mut v = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Some(ep) = std::fs::read_to_string(e.path()).ok().and_then(|t| serde_json::from_str::<J>(&t).ok()) else { continue };
        if ep["pid"].as_u64() == Some(me) {
            continue;
        }
        if alive(&ep) {
            v.push(ep);
        } else {
            let _ = std::fs::remove_file(e.path());
        }
    }
    v
}

/// Another window with `root` open.
pub fn window_with(root: &std::path::Path) -> Option<J> {
    other_windows().into_iter().find(|w| w["root"].as_str().is_some_and(|r| std::path::Path::new(r) == root))
}

/// Bring another window to the front (it is told through its endpoint; not
/// waited for: it may still be opening its project, and this is the UI thread).
pub fn focus(ep: &J) {
    let ep = ep.clone();
    std::thread::spawn(move || call_at(&ep, "app_focus", &json!({}), false));
}

/// The endpoints a call from `cwd` tries, in order: the windows whose
/// project holds `cwd` (the deepest first), then the one used last.
fn endpoints_for(cwd: Option<&std::path::Path>, windows: Vec<J>, default: Option<J>) -> Vec<J> {
    let mut v: Vec<(usize, J)> = windows
        .into_iter()
        .filter_map(|w| {
            let root = std::path::PathBuf::from(w["root"].as_str()?);
            cwd.is_some_and(|c| c.starts_with(&root)).then(|| (root.as_os_str().len(), w))
        })
        .collect();
    v.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out: Vec<J> = v.into_iter().map(|(_, w)| w).collect();
    if let Some(d) = default
        && !out.iter().any(|w| w["pid"] == d["pid"])
    {
        out.push(d);
    }
    out
}

/// Where a call about `project` goes: `(windows to try, folder to open a
/// window on if none of them answers)`. The windows whose project holds it,
/// the deepest first, and nothing else: another project's window must not
/// act for it. With no project — none given, the home folder or a root,
/// where an agent with no project runs — the window used last.
fn route(project: Option<&std::path::Path>, home: Option<&std::path::Path>, windows: Vec<J>, default: Option<J>) -> (Vec<J>, Option<std::path::PathBuf>) {
    match project.filter(|p| p.parent().is_some() && Some(*p) != home) {
        Some(p) => (endpoints_for(Some(p), windows, None), Some(p.to_path_buf())),
        None => (default.into_iter().collect(), None),
    }
}

/// How a call from the bridge ended.
#[derive(Debug)]
pub enum Reach {
    /// A window answered (or failed in its own way).
    Answered(Result<J, String>),
    /// No window has this project open (None: no kernway runs at all).
    NoWindow(Option<std::path::PathBuf>),
}

/// The windows' endpoints as their files say, and the one used last.
fn known_windows() -> (Vec<J>, Option<J>) {
    let default = super::endpoint_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str(&t).ok());
    let windows = windows_dir().map(|d| std::fs::read_dir(d).into_iter().flatten().flatten().filter_map(|e| std::fs::read_to_string(e.path()).ok().and_then(|t| serde_json::from_str(&t).ok())).collect()).unwrap_or_default();
    (windows, default)
}

fn home() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(std::path::PathBuf::from)
}

/// One call from the bridge, to the window that has `project` open (see
/// [`route`]); the bridge opens one when this says there is none.
pub fn reach(project: Option<&std::path::Path>, tool: &str, args: &J, auto: bool) -> Reach {
    let (windows, default) = known_windows();
    let (eps, open) = route(project, home().as_deref(), windows, default);
    for ep in eps {
        match call_at(&ep, tool, args, auto) {
            Err(e) if e == NOT_RUNNING => continue,
            r => return Reach::Answered(r),
        }
    }
    Reach::NoWindow(open)
}

/// Is an agent's call to run in auto mode (`KERNWAY_AGENT_AUTO=1`, set in
/// its MCP server entry or by the chat)?
pub fn auto_from_env() -> bool {
    std::env::var("KERNWAY_AGENT_AUTO").is_ok_and(|v| v == "1")
}

const NOT_RUNNING: &str = "kernway is not running";

/// Remove this window's files (on exit); a default pointing at it moves to
/// another window still running.
pub fn stop() {
    if let Some(dir) = windows_dir() {
        let _ = std::fs::remove_file(dir.join(format!("{}.json", std::process::id())));
    }
    if let Some(f) = super::endpoint_file()
        && points_at_me(&f)
    {
        match other_windows().into_iter().next() {
            Some(other) => {
                let _ = write_private(&f, &other.to_string());
            }
            None => {
                let _ = std::fs::remove_file(f);
            }
        }
    }
}

/// Whole or not at all: another process that reads the file while it is
/// written again must not find it empty (no window there, it would think).
fn write_private(path: &std::path::Path, body: &str) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    write_private_at(&tmp, body)?;
    std::fs::rename(&tmp, path).or_else(|_| {
        let _ = std::fs::remove_file(&tmp);
        write_private_at(path, body)
    })
}

fn write_private_at(path: &std::path::Path, body: &str) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)?.write_all(body.as_bytes())
}

fn serve(stream: TcpStream, token: &str, tx: &Sender<Call>, notify: &(dyn Fn() + Send + Sync)) {
    let Ok(mut out) = stream.try_clone() else { return };
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<J>(&line) {
            Err(e) => json!({ "ok": false, "error": format!("bad request: {e}") }),
            Ok(req) if req["token"].as_str() != Some(token) => {
                let _ = writeln!(out, "{}", json!({ "ok": false, "error": "invalid token" }));
                return;
            }
            Ok(req) => {
                let (rtx, rrx) = mpsc::channel();
                let due = super::Due::default();
                let from: Vec<u32> = req["from"].as_array().into_iter().flatten().filter_map(|p| p.as_u64().map(|p| p as u32)).collect();
                let auto = req["auto"] == true || super::is_auto_agent(&from);
                let tool = req["tool"].as_str().unwrap_or("").to_string();
                let call = Call { tool: tool.clone(), args: req["args"].clone(), reply: rtx, auto, due: due.clone() };
                let started = std::time::Instant::now();
                if tx.send(call).is_err() {
                    return;
                }
                notify();
                // Every call, how long it took and how it ended: kernway's log.
                let answer = wait_answer(&tool, &rrx, &due, tx, notify);
                crate::applog::mcp(&tool, &req["args"], started.elapsed(), answer.as_ref().map_err(String::as_str));
                match answer {
                    Ok(v) => json!({ "ok": true, "result": v }),
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
        };
        if writeln!(out, "{answer}").is_err() {
            return;
        }
    }
}

/// The window's answer to a call: waited for until the tool itself gives up
/// ([`Call::due`]), or [`CALL_TIMEOUT`] when it does not say. Without one,
/// what is so: the tool still at work, or the window not answering.
fn wait_answer(tool: &str, answer: &Receiver<Result<J, String>>, due: &super::Due, tx: &Sender<Call>, notify: &(dyn Fn() + Send + Sync)) -> Result<J, String> {
    use mpsc::RecvTimeoutError::{Disconnected, Timeout};
    let asked = std::time::Instant::now();
    // (Read again each time: the window sets it once the tool has begun —
    // after the person allowed it, which may take a while.)
    let end = || due.lock().unwrap_or_else(|e| e.into_inner()).map_or(asked + CALL_TIMEOUT, |d| d + DUE_MARGIN);
    loop {
        match answer.recv_timeout(end().saturating_duration_since(std::time::Instant::now())) {
            Ok(r) => return r,
            Err(Disconnected) => return Err(format!("{tool}: the window closed, or dropped the call, before it answered")),
            Err(Timeout) if std::time::Instant::now() < end() => continue,
            Err(Timeout) => break,
        }
    }
    let waited = asked.elapsed().as_secs();
    let (reply, check) = mpsc::channel();
    let _ = tx.send(Call { tool: "app_state".into(), args: json!({}), reply, auto: false, due: Default::default() });
    notify();
    Err(match check.recv_timeout(CHECK_WAIT) {
        Ok(_) => format!("{tool}: no answer in {waited} s, and it is not waited for any longer. The window answers: the tool is still at work there, or waits for the person (a question on the screen). Look at its state or output before calling it again."),
        Err(Disconnected) => format!("{tool}: the window closed before it answered"),
        Err(Timeout) => format!("{tool}: no answer in {waited} s, and the window does not answer anything else either (busy or frozen)"),
    })
}

/// Client used by `kernway mcp` (and scripts): one call to the running window.
/// Auto when `KERNWAY_AGENT_AUTO=1` (set in the agent's MCP server entry, or
/// by the chat for an agent in auto mode).
pub fn call(tool: &str, args: &J) -> Result<J, String> {
    call_as(tool, args, auto_from_env())
}

/// The bridge's parent and grandparent: the agent that started `kernway mcp`
/// (directly, or through a shell). The window matches them against the
/// agents the chat runs in auto mode.
fn ancestors() -> Vec<u32> {
    #[cfg(unix)]
    {
        let parent = std::os::unix::process::parent_id();
        let grand = studio_sys::process::command("ps")
            .args(["-o", "ppid=", "-p", &parent.to_string()])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok());
        std::iter::once(parent).chain(grand).collect()
    }
    #[cfg(not(unix))]
    {
        vec![]
    }
}

/// One call; `auto`: from an agent in auto mode (no approval prompt).
pub fn call_as(tool: &str, args: &J, auto: bool) -> Result<J, String> {
    super::endpoint_file().ok_or("no config directory")?;
    // Several windows: the one with the caller's project, else the one used
    // last (a window's own agents and scripts: their folder may be none).
    let (windows, default) = known_windows();
    let cwd = std::env::current_dir().ok();
    let mut last = Err(NOT_RUNNING.to_string());
    for ep in endpoints_for(cwd.as_deref(), windows, default) {
        last = call_at(&ep, tool, args, auto);
        if !matches!(&last, Err(e) if e == NOT_RUNNING) {
            break;
        }
    }
    last
}

/// One call to the window at `ep`.
fn call_at(ep: &J, tool: &str, args: &J, auto: bool) -> Result<J, String> {
    static FROM: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    let from = FROM.get_or_init(ancestors);
    let port = ep["port"].as_u64().ok_or("bad endpoint file")? as u16;
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(|_| NOT_RUNNING.to_string())?;
    let req = json!({ "token": ep["token"], "tool": tool, "args": args, "auto": auto, "from": from });
    writeln!(s, "{req}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map_err(|e| e.to_string())?;
    let v: J = serde_json::from_str(&line).map_err(|_| "the editor closed the connection".to_string())?;
    if v["ok"].as_bool() == Some(true) { Ok(v["result"].clone()) } else { Err(v["error"].as_str().unwrap_or("error").to_string()) }
}

#[cfg(test)]
mod starting_tests {
    use super::*;
    use std::path::Path;

    /// Purpose: with several windows a call reaches the one with the
    /// caller's project. Input: windows on /w/shop and /w/shop/api and a
    /// default on /w/blog; calls from inside api, shop, and elsewhere.
    /// Expected: the deepest project first, the default last (once).
    #[test]
    fn a_call_goes_to_the_window_with_its_project() {
        let w = |pid: u64, root: &str| json!({ "pid": pid, "port": 1, "root": root });
        let all = || vec![w(1, "/w/shop"), w(2, "/w/shop/api"), w(3, "/w/blog")];
        let pids = |v: Vec<J>| v.iter().map(|e| e["pid"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(pids(endpoints_for(Some(std::path::Path::new("/w/shop/api/src")), all(), Some(w(3, "/w/blog")))), [2, 1, 3]);
        assert_eq!(pids(endpoints_for(Some(std::path::Path::new("/w/shop")), all(), Some(w(1, "/w/shop")))), [1]);
        assert_eq!(pids(endpoints_for(Some(std::path::Path::new("/tmp")), all(), Some(w(3, "/w/blog")))), [3]);
        assert_eq!(pids(endpoints_for(None, all(), None)), Vec::<u64>::new());
    }

    /// Purpose: an agent's call reaches its own project's window, and never
    /// another project's (the default used to take any call no window held:
    /// an agent in joy-pos drove the kernway-ui window). Input: windows on
    /// /w/shop, /w/shop/api, /w/blog, default /w/blog; calls about a folder
    /// in api, one no window has, the home folder, a root, and none.
    /// Expected: the holders, deepest first, with no default after them; a
    /// folder no window has is to be opened, with no window tried; with no
    /// project (home, a root, none) the window used last.
    #[test]
    fn a_call_about_a_project_reaches_only_its_window() {
        let w = |pid: u64, root: &str| json!({ "pid": pid, "port": 1, "root": root });
        let all = || vec![w(1, "/w/shop"), w(2, "/w/shop/api"), w(3, "/w/blog"), json!({ "pid": 4, "port": 1, "root": null })];
        let home = Some(Path::new("/Users/me"));
        let pids = |(v, open): (Vec<J>, Option<std::path::PathBuf>)| (v.iter().map(|e| e["pid"].as_u64().unwrap()).collect::<Vec<_>>(), open);
        let go = |p: Option<&str>| pids(route(p.map(Path::new), home, all(), Some(w(3, "/w/blog"))));
        assert_eq!(go(Some("/w/shop/api/src")), (vec![2, 1], Some("/w/shop/api/src".into())));
        assert_eq!(go(Some("/w/joy-pos")), (vec![], Some("/w/joy-pos".into())), "another project's window is never used");
        assert_eq!(go(Some("/w/shopping")), (vec![], Some("/w/shopping".into())), "a name that only begins the same is another folder");
        assert_eq!(go(Some("/Users/me")), (vec![3], None), "the home folder is no project");
        assert_eq!(go(Some("/")), (vec![3], None), "nor is a root");
        assert_eq!(go(None), (vec![3], None));
        assert_eq!(pids(route(None, home, all(), None)), (vec![], None), "no kernway at all");
    }

    /// Purpose: a window too busy to take a call is not taken for a closed
    /// one (seven windows lost their files in a day of heavy builds, and
    /// each project got a second window). Input: files of a window whose
    /// queue of calls is full, and of one that is gone. Expected: the busy
    /// one is found and keeps its file; the other's file is removed.
    #[cfg(unix)]
    #[test]
    fn a_busy_window_is_not_forgotten() {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn listen(fd: i32, waiting: i32) -> i32;
        }
        let dir = std::env::temp_dir().join(format!("kernway-busy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // SAFETY: the socket is open and ours; only its queue is made short.
        assert_eq!(unsafe { listen(busy.as_raw_fd(), 1) }, 0);
        let at = busy.local_addr().unwrap();
        let queue: Vec<TcpStream> = std::iter::from_fn(|| TcpStream::connect_timeout(&at, Duration::from_millis(200)).ok()).take(500).collect();
        assert!(queue.len() < 500, "the queue never filled");
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let file = |pid: u64, port: u16| {
            let f = dir.join(format!("{pid}.json"));
            std::fs::write(&f, json!({ "pid": pid, "port": port, "root": "/w/shop" }).to_string()).unwrap();
            f
        };
        let (kept, removed) = (file(1, at.port()), file(2, gone));
        let found = others_in(&dir, 3);
        let left = (kept.exists(), removed.exists());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.iter().map(|w| w["pid"].as_u64().unwrap()).collect::<Vec<_>>(), [1]);
        assert_eq!(left, (true, false));
    }

    /// Purpose: a call may wait as long as it asked to (`run_wait` with
    /// timeout_ms of 15 min and more was ended by the server at 15 min as
    /// "the editor did not answer (closed or busy)", while the window
    /// answered others at once), and one that ends without an answer says
    /// what is so. Input: a window that answers app_state; a tool that says
    /// it waits 3 s and answers after 2.5 (the server's own limit is 1 s
    /// here); one that never answers nor says how long; the same in a window
    /// that answers nothing; one whose call is dropped. Expected: the first
    /// tool's answer; "still at work"; "does not answer"; "closed".
    #[test]
    fn a_call_waits_as_long_as_it_asked_for() {
        let ask = |answers: bool, tool: &str| -> J {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let ep = json!({ "port": listener.local_addr().unwrap().port(), "token": "t" });
            let (tx, rx) = mpsc::channel::<Call>();
            std::thread::spawn(move || serve(listener.accept().unwrap().0, "t", &tx, &|| {}));
            std::thread::spawn(move || {
                let mut kept = vec![];
                for call in rx {
                    match call.tool.as_str() {
                        "app_state" if answers => call.reply.send(Ok(json!({}))).unwrap(),
                        "run_wait" => {
                            *call.due.lock().unwrap() = Some(std::time::Instant::now() + Duration::from_secs(3));
                            std::thread::spawn(move || {
                                std::thread::sleep(Duration::from_millis(2500));
                                let _ = call.reply.send(Ok(json!({ "timed_out": true })));
                            });
                        }
                        "gone" => drop(call),
                        _ => kept.push(call),
                    }
                }
            });
            match call_at(&ep, tool, &json!({}), false) {
                Ok(v) => v,
                Err(e) => json!(e),
            }
        };
        assert_eq!(ask(true, "run_wait"), json!({ "timed_out": true }), "the tool's own answer, not the server's limit");
        let has = |v: J, part: &str| assert!(v.as_str().is_some_and(|t| t.contains(part)), "{part}: {v}");
        has(ask(true, "stuck"), "still at work");
        has(ask(false, "stuck"), "does not answer");
        has(ask(true, "gone"), "closed");
    }

    /// Purpose: one window, however many agents call while it starts (two
    /// kernway windows opened: the person's, and one an MCP
    /// call started meanwhile). Input: four threads claiming the start at
    /// once. Expected: exactly one may start it; meanwhile it counts as
    /// starting; a mark left by a crash (old) is taken over.
    #[test]
    fn exactly_one_caller_starts_the_window() {
        let dir = std::env::temp_dir().join(format!("kw-starting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("starting");
        let wins: usize = (0..4).map(|_| { let f = f.clone(); std::thread::spawn(move || claim_at(&f)) }).collect::<Vec<_>>().into_iter().map(|h| usize::from(h.join().unwrap())).sum();
        assert_eq!(wins, 1, "exactly one starts it");
        assert!(starting_at(&f), "the others wait for it");
        // Left over by a kernway that crashed while starting: taken over.
        let old = std::time::SystemTime::now() - STARTING_FOR - Duration::from_secs(5);
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();
        assert!(!starting_at(&f));
        assert!(claim_at(&f), "an old mark does not block for ever");
        // A window came up between the caller's question and its claim: none
        // is started, and the mark is given back; a mark a window has
        // written over it stays.
        let _ = std::fs::remove_file(&f);
        assert!(!claim_unless(&f, || true) && !f.exists(), "a window has the folder already");
        assert!(!claim_unless(&f, || std::fs::write(&f, "123").is_ok()) && f.exists(), "the starting window's own mark");
        let _ = std::fs::remove_file(&f);
        assert!(claim_unless(&f, || false) && f.exists());
        // A window that is up takes away its own mark, not that of another
        // one still starting (a second caller then started a third).
        std::fs::write(&f, "999999").unwrap();
        started_at(&f);
        assert!(f.exists(), "the mark of the window still starting");
        std::fs::write(&f, std::process::id().to_string()).unwrap();
        started_at(&f);
        assert!(!f.exists(), "its own");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
