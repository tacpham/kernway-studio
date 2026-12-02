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
    let body = serde_json::to_string(&json!({ "port": port, "token": token, "pid": std::process::id() })).ok()?;
    write_private(&file, &body).ok()?;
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

/// Remove the endpoint file if it still points at this process (on exit).
pub fn stop() {
    if let Some(f) = super::endpoint_file()
        && let Ok(text) = std::fs::read_to_string(&f)
        && serde_json::from_str::<J>(&text).ok().and_then(|v| v["pid"].as_u64()) == Some(std::process::id() as u64)
    {
        let _ = std::fs::remove_file(f);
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
    call_as(tool, args, std::env::var("KERNWAY_AGENT_AUTO").is_ok_and(|v| v == "1"))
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
    static FROM: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    let from = FROM.get_or_init(ancestors);
    let file = super::endpoint_file().ok_or("no config directory")?;
    let ep: J = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or("kernway is not running")?;
    let port = ep["port"].as_u64().ok_or("bad endpoint file")? as u16;
    let mut s = TcpStream::connect(("127.0.0.1", port)).map_err(|_| "kernway is not running".to_string())?;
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
