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

/// Longest a single call may take (wait_for_stop, approval prompts…).
const CALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);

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

/// The right to start the window: true for exactly one of several callers
/// at once (the mark is created, not overwritten; an old one is replaced).
pub fn claim_start() -> bool {
    starting_file().is_none_or(|f| claim_at(&f))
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
        let _ = std::fs::remove_file(f);
    }
}

/// Start listening; returns the channel the UI thread drains every frame.
pub fn start(notify: Arc<dyn Fn() + Send + Sync>) -> Option<Receiver<Call>> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = random_token();
    let file = super::endpoint_file()?;
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let me = json!({ "port": port, "token": token, "pid": std::process::id(), "root": null });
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

/// The project this window has open (None: none), for callers to find it.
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
}

/// Is a window listening at this endpoint? (A file left by a crash is not.)
fn alive(ep: &J) -> bool {
    let Some(port) = ep["port"].as_u64() else { return false };
    TcpStream::connect_timeout(&(std::net::Ipv4Addr::LOCALHOST, port as u16).into(), Duration::from_millis(300)).is_ok()
}

/// The other kernway windows running (their endpoints); files of windows
/// that are gone are removed.
pub fn other_windows() -> Vec<J> {
    let Some(dir) = windows_dir() else { return vec![] };
    let me = std::process::id() as u64;
    let mut v = vec![];
    for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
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

/// Bring another window to the front (it is told through its endpoint).
pub fn focus(ep: &J) -> Result<(), String> {
    call_at(ep, "app_focus", &json!({}), false).map(|_| ())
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

fn write_private(path: &std::path::Path, body: &str) -> std::io::Result<()> {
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
                let from: Vec<u32> = req["from"].as_array().into_iter().flatten().filter_map(|p| p.as_u64().map(|p| p as u32)).collect();
                let auto = req["auto"] == true || super::is_auto_agent(&from);
                let tool = req["tool"].as_str().unwrap_or("").to_string();
                let call = Call { tool: tool.clone(), args: req["args"].clone(), reply: rtx, auto };
                let started = std::time::Instant::now();
                if tx.send(call).is_err() {
                    return;
                }
                notify();
                // Every call, how long it took and how it ended: kernway's log.
                let answer = rrx.recv_timeout(CALL_TIMEOUT).unwrap_or_else(|_| Err("the editor did not answer (closed or busy)".into()));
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
