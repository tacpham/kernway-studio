//! How the client reaches a debug adapter. One interface, [`Transport`],
//! with an implementation per channel kind.
//!
//! ## Why a transport layer?
//! Debug adapters come in different shapes: kernway's own Java adapter runs
//! as a thread inside the editor; `debugpy`, `netcoredbg` and `lldb-dap` are
//! child processes that speak DAP over stdin/stdout; `dlv dap` listens on a TCP
//! port; and some adapters are already running somewhere. The client
//! (`session.rs`) should not care, so everything is reduced to "send a JSON
//! value" ([`Transport::send`]) and "receive [`Incoming`] values via a callback
//! (the *sink*)". Providers describe what they need with an [`AdapterSpec`],
//! and [`open`] picks the implementation.
//!
//! ## Threading
//! Sending happens on the caller's thread (behind a mutex for pipes/sockets).
//! Receiving happens on dedicated reader threads (`dap-reader` for protocol
//! messages, one more per diagnostic stream) that push into the sink, which
//! forwards to the session's channel. Nothing here ever blocks the UI thread.
//!
//! ## Implementations
//! * [`InProcTransport`] – the built-in JDWP adapter on a thread; messages are
//!   passed as `serde_json::Value`s over a channel with no serialisation.
//! * [`StdioTransport`] – spawn a process, DAP on stdin/stdout, stderr lines
//!   surfaced as diagnostics.
//! * [`TcpTransport`] – connect to `host:port`, optionally after spawning the
//!   adapter on a free port (`${port}` placeholder in its arguments).

use super::wire;
use anyhow::{Context, Result, anyhow};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Starts an in-process adapter on its own thread: messages from it go to
/// the first callback, the second is called once when it stops; the sender
/// takes the messages for it.
pub type Spawn = fn(Box<dyn Fn(Value) + Send>, Box<dyn FnOnce(String) + Send>) -> Sender<Value>;

/// An adapter that runs on a thread inside kernway (Java's JDWP adapter, the
/// SQL and shell simulators). The provider that picks it says how to start
/// it, so this crate does not depend on any of them.
#[derive(Clone, Copy)]
pub struct BuiltinAdapter {
    /// "built-in JDWP adapter" — for logs and errors.
    pub name: &'static str,
    pub spawn: Spawn,
}

impl std::fmt::Debug for BuiltinAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Builtin({})", self.name)
    }
}

impl PartialEq for BuiltinAdapter {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

/// Where/how to start the adapter. Produced by a `DebuggerProvider`.
#[derive(Clone, Debug, PartialEq)]
pub enum AdapterSpec {
    /// One of kernway's own adapters, in-process.
    Builtin(BuiltinAdapter),
    /// Spawn the adapter and talk DAP over its stdin/stdout.
    Stdio { command: String, args: Vec<String>, cwd: Option<PathBuf> },
    /// Connect to an adapter that is already listening.
    Tcp { host: String, port: u16 },
    /// Spawn the adapter with a free port (`${port}` in args), then connect.
    SpawnTcp { command: String, args: Vec<String>, cwd: Option<PathBuf> },
}

impl AdapterSpec {
    /// Short human-readable description for logs and error messages.
    pub fn describe(&self) -> String {
        match self {
            AdapterSpec::Builtin(b) => b.name.into(),
            AdapterSpec::Stdio { command, args, .. } | AdapterSpec::SpawnTcp { command, args, .. } => {
                format!("{command} {}", args.join(" ")).trim().to_string()
            }
            AdapterSpec::Tcp { host, port } => format!("{host}:{port}"),
        }
    }
}

/// What a transport delivers to its owner (on background threads).
pub enum Incoming {
    /// A decoded DAP message (response or event).
    Message(Value),
    /// Diagnostics the adapter wrote to stderr.
    Stderr(String),
    /// The channel ended; carries the reason. Sent once.
    Closed(String),
}

/// Callback receiving everything a transport reads, from any reader thread.
pub type Sink = Arc<dyn Fn(Incoming) + Send + Sync>;

/// A bidirectional DAP channel.
pub trait Transport: Send {
    /// Send one DAP message to the adapter.
    fn send(&self, msg: &Value) -> Result<()>;
    /// Tear down (kill child process, close socket). Idempotent.
    fn close(&mut self) {}
    /// Host and port of a TCP adapter: child sessions (`startDebugging`)
    /// connect to the same server.
    fn endpoint(&self) -> Option<(String, u16)> {
        None
    }
}

// ---------------------------------------------------------------- in-process

/// An adapter running on a thread inside kernway: no serialisation over a pipe.
pub struct InProcTransport {
    tx: Sender<Value>,
}

impl InProcTransport {
    /// Start a built-in adapter on its own thread.
    pub fn start(adapter: &BuiltinAdapter, sink: Sink) -> Self {
        let s1 = sink.clone();
        let tx = (adapter.spawn)(Box::new(move |v| s1(Incoming::Message(v))), Box::new(move |why| sink(Incoming::Closed(why))));
        Self { tx }
    }
}

impl Transport for InProcTransport {
    fn send(&self, msg: &Value) -> Result<()> {
        self.tx.send(msg.clone()).map_err(|_| anyhow!("adapter stopped"))
    }
}

// ---------------------------------------------------------------- stdio

/// An adapter child process speaking DAP over its stdin/stdout.
pub struct StdioTransport {
    stdin: Mutex<ChildStdin>,
    child: Child,
}

impl StdioTransport {
    /// Spawn `command args…` (in `cwd`) and start pumping its output into `sink`.
    pub fn spawn(command: &str, args: &[String], cwd: &Option<PathBuf>, sink: Sink) -> Result<Self> {
        let mut child = spawn_child(command, args, cwd, true)?;
        let stdin = child.stdin.take().unwrap();
        pump_messages(child.stdout.take().unwrap(), sink.clone());
        pump_lines(child.stderr.take().unwrap(), sink);
        Ok(Self { stdin: Mutex::new(stdin), child })
    }
}

impl Transport for StdioTransport {
    fn send(&self, msg: &Value) -> Result<()> {
        Ok(wire::write_message(&mut *self.stdin.lock().unwrap(), msg)?)
    }
    fn close(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        forget(self.child.id());
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------- tcp

/// DAP over a TCP socket.
pub struct TcpTransport {
    stream: Mutex<TcpStream>,
    host: String,
    port: u16,
    /// Set when we started the adapter ourselves (SpawnTcp).
    child: Option<Child>,
}

impl TcpTransport {
    /// Connect to an adapter, retrying every 100 ms until `wait` elapses
    /// (adapters started a moment ago may not be listening yet).
    pub fn connect(host: &str, port: u16, sink: Sink, wait: Duration) -> Result<Self> {
        let deadline = Instant::now() + wait;
        let stream = loop {
            match TcpStream::connect((host, port)) {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => return Err(e).with_context(|| format!("cannot connect to debug adapter at {host}:{port}")),
            }
        };
        stream.set_nodelay(true).ok();
        pump_messages(stream.try_clone()?, sink);
        Ok(Self { stream: Mutex::new(stream), host: host.to_string(), port, child: None })
    }

    /// Reserve a free local port, substitute it for `${port}` in `args`, start
    /// the adapter and connect to it (waiting up to 10 s). There is a tiny race
    /// between releasing the probe listener and the adapter binding the port,
    /// which is the usual trade-off for this pattern.
    pub fn spawn_and_connect(command: &str, args: &[String], cwd: &Option<PathBuf>, sink: Sink) -> Result<Self> {
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let args: Vec<String> = args.iter().map(|a| a.replace("${port}", &port.to_string())).collect();
        let mut child = spawn_child(command, &args, cwd, false)?;
        // Adapter's own stdout/stderr are diagnostics here, not protocol.
        pump_lines(child.stdout.take().unwrap(), sink.clone());
        pump_lines(child.stderr.take().unwrap(), sink.clone());
        let mut t = Self::connect("127.0.0.1", port, sink, Duration::from_secs(10))?;
        t.child = Some(child);
        Ok(t)
    }
}

impl Transport for TcpTransport {
    fn send(&self, msg: &Value) -> Result<()> {
        Ok(wire::write_message(&mut *self.stream.lock().unwrap(), msg)?)
    }
    fn endpoint(&self) -> Option<(String, u16)> {
        Some((self.host.clone(), self.port))
    }
    fn close(&mut self) {
        let _ = self.stream.lock().unwrap().shutdown(std::net::Shutdown::Both);
        if let Some(c) = &mut self.child {
            let _ = c.kill();
            let _ = c.wait();
            forget(c.id());
        }
    }
}

impl Drop for TcpTransport {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------- factory

/// Build the right [`Transport`] for an [`AdapterSpec`].
pub fn open(spec: &AdapterSpec, sink: impl Fn(Incoming) + Send + Sync + 'static) -> Result<Box<dyn Transport>> {
    let sink: Sink = Arc::new(sink);
    Ok(match spec {
        AdapterSpec::Builtin(b) => Box::new(InProcTransport::start(b, sink)),
        AdapterSpec::Stdio { command, args, cwd } => Box::new(StdioTransport::spawn(command, args, cwd, sink)?),
        AdapterSpec::Tcp { host, port } => Box::new(TcpTransport::connect(host, *port, sink, Duration::from_secs(3))?),
        AdapterSpec::SpawnTcp { command, args, cwd } => Box::new(TcpTransport::spawn_and_connect(command, args, cwd, sink)?),
    })
}

// ---------------------------------------------------------------- helpers

/// Adapter processes kernway started and has not closed yet.
static ADAPTERS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn forget(pid: u32) {
    ADAPTERS.lock().unwrap().retain(|p| *p != pid);
    orphans::save(&ADAPTERS.lock().unwrap());
}

/// Kill an adapter and what it launched: on Unix each adapter leads its own
/// process group (see [`spawn_child`]), so the debugged program goes too.
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    {
        let _ = studio_sys::process::command("kill").args(["-9", "--", &format!("-{pid}")]).stderr(Stdio::null()).status();
        let _ = studio_sys::process::command("kill").args(["-9", &pid.to_string()]).stderr(Stdio::null()).status();
    }
    #[cfg(windows)]
    let _ = studio_sys::process::command("taskkill").args(["/F", "/T", "/PID", &pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

/// On exit: give sessions `grace` to disconnect (so adapters can end the
/// programs they launched), then kill the adapter processes still running.
/// Without this, an adapter whose session had no time to close outlives
/// kernway (js-debug's server would keep running).
pub fn shutdown_adapters(grace: Duration) {
    let deadline = Instant::now() + grace;
    while !ADAPTERS.lock().unwrap().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    for pid in std::mem::take(&mut *ADAPTERS.lock().unwrap()) {
        kill_tree(pid);
    }
    orphans::save(&[]);
}

/// Start an adapter process with piped output (and piped stdin for stdio mode).
fn spawn_child(command: &str, args: &[String], cwd: &Option<PathBuf>, stdio: bool) -> Result<Child> {
    let mut c = studio_sys::process::command(command);
    c.args(args).stdin(if stdio { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    // Its own process group: the adapter and the program it launches can be
    // killed together, even after kernway itself was force-quit.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    let child = c.spawn().with_context(|| format!("cannot start debug adapter `{command}` — is it installed and on PATH?"))?;
    let mut list = ADAPTERS.lock().unwrap();
    list.push(child.id());
    orphans::save(&list);
    Ok(child)
}

/// Adapters left behind by a kernway that did not exit normally (force quit,
/// crash, power loss): the registry `<config>/debug-adapters.txt` lists, per
/// line, `owner-pid <TAB> adapter-pid <TAB> adapter command`. At start-up
/// kernway kills the adapters (and the programs they launched) whose owner is
/// gone, so a hung or killed window leaves nothing running for long.
pub mod orphans {
    use std::path::PathBuf;

    fn file() -> Option<PathBuf> {
        Some(studio_sys::paths::config_dir()?.join("debug-adapters.txt"))
    }

    /// Command line of a running process (`None`: not running).
    fn command_of(pid: u32) -> Option<String> {
        #[cfg(unix)]
        let o = studio_sys::process::command("ps").args(["-o", "command=", "-p", &pid.to_string()]).output().ok()?;
        #[cfg(windows)]
        let o = studio_sys::process::command("tasklist").args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]).output().ok()?;
        let t = String::from_utf8_lossy(&o.stdout).trim().to_string();
        (o.status.success() && !t.is_empty() && !t.starts_with("INFO:")).then_some(t)
    }

    /// Lines kept from other owners, plus this process's adapters.
    fn render(existing: &str, me: u32, mine: &[(u32, String)]) -> String {
        let mut out: Vec<String> = existing.lines().filter(|l| l.split('\t').next().and_then(|o| o.parse::<u32>().ok()).is_some_and(|o| o != me)).map(String::from).collect();
        out.extend(mine.iter().map(|(pid, cmd)| format!("{me}\t{pid}\t{cmd}")));
        out.join("\n")
    }

    /// Record this process's live adapters (called on every start / close).
    pub fn save(pids: &[u32]) {
        let Some(f) = file() else { return };
        let mine: Vec<(u32, String)> = pids.iter().filter_map(|p| Some((*p, command_of(*p)?))).collect();
        let text = render(&std::fs::read_to_string(&f).unwrap_or_default(), std::process::id(), &mine);
        let _ = if text.is_empty() { std::fs::remove_file(&f) } else { std::fs::write(&f, text) };
    }

    /// Entries whose owner is no longer running and whose process is still the
    /// same adapter (same command line: a reused pid is left alone).
    fn stale(text: &str, alive: impl Fn(u32) -> Option<String>) -> (Vec<u32>, String) {
        let mut kill = vec![];
        let mut keep = vec![];
        for l in text.lines() {
            let mut it = l.splitn(3, '\t');
            let (Some(owner), Some(pid), Some(cmd)) = (it.next().and_then(|v| v.parse::<u32>().ok()), it.next().and_then(|v| v.parse::<u32>().ok()), it.next()) else { continue };
            if alive(owner).is_some() {
                keep.push(l.to_string());
            } else if alive(pid).is_some_and(|now| now == cmd) {
                kill.push(pid);
            }
        }
        (kill, keep.join("\n"))
    }

    /// Kill adapters orphaned by an earlier kernway; returns how many.
    pub fn reap() -> usize {
        let Some(f) = file() else { return 0 };
        let Ok(text) = std::fs::read_to_string(&f) else { return 0 };
        let (kill, keep) = stale(&text, command_of);
        for pid in &kill {
            super::kill_tree(*pid);
        }
        let _ = if keep.is_empty() { std::fs::remove_file(&f) } else { std::fs::write(&f, keep) };
        kill.len()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_adapters_of_dead_owners_with_the_same_command_are_killed() {
            let text = "100\t200\tnetcoredbg --interpreter=vscode\n101\t201\tlldb-dap\n100\t202\tnode js-debug\n100\t203\tgone";
            // 101 (owner) still runs; 200 still the same adapter; 202's pid now
            // belongs to another program; 203 has ended.
            let alive = |p: u32| match p {
                101 => Some("kernway".to_string()),
                200 => Some("netcoredbg --interpreter=vscode".to_string()),
                201 => Some("lldb-dap".to_string()),
                202 => Some("vim".to_string()),
                _ => None,
            };
            let (kill, keep) = stale(text, alive);
            assert_eq!(kill, vec![200]);
            assert_eq!(keep, "101\t201\tlldb-dap");
        }

        #[test]
        fn save_keeps_other_owners_lines() {
            let existing = "7\t70\ta\n9\t90\told";
            assert_eq!(render(existing, 9, &[(91, "new".into())]), "7\t70\ta\n9\t91\tnew");
            assert_eq!(render(existing, 9, &[]), "7\t70\ta");
        }
    }
}

/// Reader thread: decode framed DAP messages until EOF/error, then report `Closed`.
fn pump_messages(r: impl Read + Send + 'static, sink: Sink) {
    std::thread::Builder::new()
        .name("dap-reader".into())
        .spawn(move || {
            let mut r = BufReader::new(r);
            let why = loop {
                match wire::read_message(&mut r) {
                    Ok(Some(v)) => sink(Incoming::Message(v)),
                    Ok(None) => break "debug adapter exited".to_string(),
                    Err(e) => break format!("debug adapter stream error: {e}"),
                }
            };
            sink(Incoming::Closed(why));
        })
        .expect("spawn dap reader");
}

/// Reader thread: forward each text line as a diagnostic.
fn pump_lines(r: impl Read + Send + 'static, sink: Sink) {
    std::thread::spawn(move || {
        for line in BufReader::new(r).lines().map_while(Result::ok) {
            sink(Incoming::Stderr(line));
        }
    });
}
