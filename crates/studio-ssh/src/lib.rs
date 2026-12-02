//! Remote Hosts: SSH logins on kernway framework's own SSH client
//! (`kernway-ssh`), for terminals now — the SFTP file manager and tunnels
//! build on the same connection.
//!
//! * [`Host`]: a saved host of the project (kept, with its password or key
//!   passphrase, in the project's encrypted settings; `~/.ssh/config` can be
//!   imported).
//! * [`Conn`]: one login, on a thread of its own running the kernway runtime
//!   (the SSH session and its channels live on that thread's executor); the
//!   window talks to it through mailboxes and gets [`Event`]s back.
//! * [`Tunnel`]: a port forward of a host — local (`ssh -L`), dynamic
//!   (`ssh -D`, a SOCKS proxy) or remote (`ssh -R`) — opened on a login with
//!   [`Conn::forward`]; a database connection "through SSH host X" is a local
//!   forward the db module opens the same way.

use kernway_ssh::{Agent, Auth, ConsoleEvent, HostKeyPolicy, PrivateKey, PtyConfig, SshClient, SshConfig, SshError, SshSession};
use rt_core::{MailboxReceiver, MailboxSender, mailbox};
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::future::Future;
use std::task::Poll;

/// How the user logs in.
#[derive(Clone, Debug, PartialEq)]
pub enum AuthKind {
    /// A private key file (a passphrase if it is protected).
    Key(String),
    /// The keys of the running ssh-agent.
    Agent,
    /// A password (asked when not saved).
    Password,
}

/// A saved host.
#[derive(Clone, Debug, PartialEq)]
pub struct Host {
    pub name: String,
    /// Navigator folder ("" = top level).
    pub folder: String,
    /// dev / test / staging / prod ("" = none): production is marked in red.
    pub env: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthKind,
    /// Saved secrets (in the encrypted settings only).
    pub password: Option<String>,
    pub passphrase: Option<String>,
    /// Its port forwards.
    pub tunnels: Vec<Tunnel>,
}

impl Default for Host {
    fn default() -> Self {
        Host { name: String::new(), folder: String::new(), env: String::new(), host: String::new(), port: 22, user: String::new(), auth: AuthKind::Agent, password: None, passphrase: None, tunnels: vec![] }
    }
}

/// What a tunnel does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelKind {
    /// `ssh -L`: a port here, carried to `to_host:to_port` as the server sees it.
    Local,
    /// `ssh -D`: a SOCKS5 proxy here; connections go out from the server.
    Dynamic,
    /// `ssh -R`: a port on the server, carried to `to_host:to_port` here.
    Remote,
}

impl TunnelKind {
    pub fn name(self) -> &'static str {
        match self {
            TunnelKind::Local => "local",
            TunnelKind::Dynamic => "dynamic",
            TunnelKind::Remote => "remote",
        }
    }
    pub fn parse(s: &str) -> Option<TunnelKind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "local" | "l" | "-l" | "localforward" => Some(TunnelKind::Local),
            "dynamic" | "d" | "-d" | "socks" | "dynamicforward" => Some(TunnelKind::Dynamic),
            "remote" | "r" | "-r" | "remoteforward" => Some(TunnelKind::Remote),
            _ => None,
        }
    }
}

/// A port forward of a host.
#[derive(Clone, Debug, PartialEq)]
pub struct Tunnel {
    pub kind: TunnelKind,
    /// Where it listens: here for local / dynamic (default 127.0.0.1), on the
    /// server for remote (default localhost).
    pub bind: String,
    /// 0 = any free port (the one chosen is reported when it is up).
    pub listen_port: u16,
    /// Where connections go (none for dynamic).
    pub to_host: String,
    pub to_port: u16,
    /// Started with the host's connection (the Remote Hosts window).
    pub auto: bool,
}

impl Tunnel {
    pub fn from_json(v: &J) -> Option<Tunnel> {
        let kind = TunnelKind::parse(v["kind"].as_str().unwrap_or("local"))?;
        let t = Tunnel {
            kind,
            bind: v["bind"].as_str().unwrap_or("").to_string(),
            listen_port: v["listen_port"].as_u64().unwrap_or(0) as u16,
            to_host: v["to_host"].as_str().unwrap_or("").to_string(),
            to_port: v["to_port"].as_u64().unwrap_or(0) as u16,
            auto: v["auto"].as_bool().unwrap_or(false),
        };
        t.problem().is_none().then_some(t)
    }

    pub fn to_json(&self) -> J {
        let mut v = json!({ "kind": self.kind.name(), "bind": self.bind, "listen_port": self.listen_port, "auto": self.auto });
        if self.kind != TunnelKind::Dynamic {
            v["to_host"] = json!(self.to_host);
            v["to_port"] = json!(self.to_port);
        }
        v
    }

    /// What is wrong with it, for a form or a tool (None = it can start).
    pub fn problem(&self) -> Option<&'static str> {
        if self.kind != TunnelKind::Dynamic {
            if self.to_host.trim().is_empty() {
                return Some("the host to forward to is missing");
            }
            if self.to_port == 0 {
                return Some("the port to forward to is missing");
            }
        }
        None
    }

    /// Where it listens, as given (`127.0.0.1:0` for "any port here").
    pub fn listen(&self) -> String {
        let bind = if self.bind.is_empty() { if self.kind == TunnelKind::Remote { "localhost" } else { "127.0.0.1" } } else { self.bind.as_str() };
        format!("{bind}:{}", self.listen_port)
    }

    /// As OpenSSH writes it: `-L 5433:db:5432`, `-D 1080`, `-R 8080:localhost:3000`.
    pub fn describe(&self) -> String {
        let port = if self.listen_port == 0 { "*".to_string() } else { self.listen_port.to_string() };
        let bind = if self.bind.is_empty() { String::new() } else { format!("{}:", self.bind) };
        match self.kind {
            TunnelKind::Local => format!("-L {bind}{port}:{}:{}", self.to_host, self.to_port),
            TunnelKind::Dynamic => format!("-D {bind}{port}"),
            TunnelKind::Remote => format!("-R {bind}{port}:{}:{}", self.to_host, self.to_port),
        }
    }

    /// `LocalForward 5433 db:5432`, `DynamicForward 1080`, `RemoteForward 8080 localhost:3000`
    /// of an OpenSSH config (`[bind:]port host:hostport`).
    pub fn from_ssh_config(key: &str, value: &str) -> Option<Tunnel> {
        let kind = TunnelKind::parse(key)?;
        let mut parts = value.split_whitespace();
        let listen = parts.next()?;
        let (bind, port) = match listen.rsplit_once(':') {
            Some((b, p)) => (b.trim_matches(['[', ']']).to_string(), p.parse().ok()?),
            None => (String::new(), listen.parse().ok()?),
        };
        let (to_host, to_port) = match (kind, parts.next()) {
            (TunnelKind::Dynamic, _) => (String::new(), 0),
            (_, Some(to)) => {
                let (h, p) = to.rsplit_once(':')?;
                (h.trim_matches(['[', ']']).to_string(), p.parse().ok()?)
            }
            (_, None) => return None,
        };
        Some(Tunnel { kind, bind, listen_port: port, to_host, to_port, auto: false })
    }
}

impl Host {
    pub fn from_json(v: &J) -> Option<Host> {
        let auth = match v["auth"].as_str().unwrap_or("agent") {
            "key" => AuthKind::Key(v["key"].as_str().unwrap_or("").to_string()),
            "password" => AuthKind::Password,
            _ => AuthKind::Agent,
        };
        Some(Host {
            name: v["name"].as_str()?.to_string(),
            folder: v["folder"].as_str().unwrap_or("").to_string(),
            env: v["env"].as_str().unwrap_or("").to_string(),
            host: v["host"].as_str()?.to_string(),
            port: v["port"].as_u64().unwrap_or(22) as u16,
            user: v["user"].as_str().unwrap_or("").to_string(),
            auth,
            password: v["password"].as_str().map(str::to_string),
            passphrase: v["passphrase"].as_str().map(str::to_string),
            tunnels: v["tunnels"].as_array().into_iter().flatten().filter_map(Tunnel::from_json).collect(),
        })
    }

    /// The JSON kept in the encrypted settings (secrets included).
    pub fn to_secret_json(&self) -> J {
        let mut v = self.to_public_json();
        if let Some(p) = &self.password {
            v["password"] = json!(p);
        }
        if let Some(p) = &self.passphrase {
            v["passphrase"] = json!(p);
        }
        v
    }

    /// For agents and the UI: no secrets.
    pub fn to_public_json(&self) -> J {
        let (auth, key) = match &self.auth {
            AuthKind::Key(k) => ("key", Some(k.clone())),
            AuthKind::Agent => ("agent", None),
            AuthKind::Password => ("password", None),
        };
        let mut v = json!({ "name": self.name, "folder": self.folder, "env": self.env, "host": self.host, "port": self.port, "user": self.user, "auth": auth,
                            "tunnels": self.tunnels.iter().map(Tunnel::to_json).collect::<Vec<_>>() });
        if let Some(k) = key {
            v["key"] = json!(k);
        }
        v
    }

    /// `user@host` (and `:port` off 22).
    pub fn address(&self) -> String {
        if self.port == 22 { format!("{}@{}", self.user, self.host) } else { format!("{}@{}:{}", self.user, self.host, self.port) }
    }
}

/// `host:port` → the first socket address it names.
trait FirstAddr {
    fn to_socket_addrs_first(&self) -> Result<std::net::SocketAddr, String>;
}

impl FirstAddr for String {
    fn to_socket_addrs_first(&self) -> Result<std::net::SocketAddr, String> {
        use std::net::ToSocketAddrs;
        self.to_socket_addrs().map_err(|e| format!("{self}: {e}"))?.next().ok_or_else(|| format!("{self}: no address"))
    }
}

/// `~` → the home folder.
pub fn expand_home(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default()
}

/// The user's `~/.ssh/known_hosts`.
pub fn known_hosts() -> PathBuf {
    home().join(".ssh").join("known_hosts")
}

/// Hosts of an OpenSSH client config (`~/.ssh/config`): every `Host` without
/// wildcards, with its HostName, User, Port and IdentityFile.
pub fn parse_ssh_config(text: &str) -> Vec<Host> {
    let mut out: Vec<Host> = vec![];
    let mut cur: Vec<usize> = vec![];
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let (k, v) = match l.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (k.to_ascii_lowercase(), v.trim().trim_start_matches('=').trim().trim_matches('"').to_string()),
            None => continue,
        };
        match k.as_str() {
            "host" => {
                cur.clear();
                for name in v.split_whitespace() {
                    if name.contains(['*', '?', '!']) {
                        continue;
                    }
                    out.push(Host { name: name.to_string(), host: name.to_string(), user: whoami(), ..Default::default() });
                    cur.push(out.len() - 1);
                }
            }
            "match" => cur.clear(),
            _ => {
                for &i in &cur {
                    let h = &mut out[i];
                    match k.as_str() {
                        "hostname" => h.host = v.clone(),
                        "user" => h.user = v.clone(),
                        "port" => h.port = v.parse().unwrap_or(22),
                        "identityfile" if !matches!(h.auth, AuthKind::Key(_)) => h.auth = AuthKind::Key(v.clone()),
                        "localforward" | "dynamicforward" | "remoteforward" => h.tunnels.extend(Tunnel::from_ssh_config(&k, &v)),
                        _ => {}
                    }
                }
            }
        }
    }
    out
}

fn whoami() -> String {
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default()
}

/// The `known_hosts` line for a host key the user accepted.
pub fn known_hosts_line(host: &str, port: u16, key_openssh: &str) -> String {
    let name = if port == 22 { host.to_string() } else { format!("[{host}]:{port}") };
    format!("{name} {key_openssh}")
}

/// Append a line to `known_hosts` (creating `~/.ssh` as OpenSSH would).
pub fn remember_host(path: &Path, line: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        writeln!(f)?;
    }
    writeln!(f, "{line}")
}

/// Why a host key was not accepted.
#[derive(Clone, Debug, PartialEq)]
pub enum HostKeyIssue {
    /// Not in known_hosts (or only with other key types): ask the user.
    Unknown { fingerprint: String, message: String },
    /// A different key than the one known: a possible attack, never a question.
    Changed { message: String },
    /// Revoked, or something else wrong with it.
    Refused { message: String },
}

pub fn host_key_issue(message: &str) -> HostKeyIssue {
    let fp = message.split_whitespace().find(|w| w.starts_with("SHA256:")).map(|w| w.trim_end_matches([')', ',', ';', '.']).to_string());
    if message.contains("CHANGED") {
        HostKeyIssue::Changed { message: message.to_string() }
    } else if let Some(fingerprint) = fp.filter(|_| message.contains("not in known_hosts") || message.contains("other key types")) {
        HostKeyIssue::Unknown { fingerprint, message: message.to_string() }
    } else {
        HostKeyIssue::Refused { message: message.to_string() }
    }
}

// ------------------------------------------------------------- connection

impl Target {
    /// A saved host's login (its secrets included: for another module of
    /// this process, never for agents).
    pub fn of(h: &Host) -> Target {
        Target { host: h.host.clone(), port: h.port, user: h.user.clone(), auth: h.auth.clone(), password: h.password.clone(), passphrase: h.passphrase.clone(), known_hosts: known_hosts(), accept: None }
    }

    /// Over the module service bus (in-process).
    pub fn to_json(&self) -> J {
        let mut v = Host { name: String::new(), host: self.host.clone(), port: self.port, user: self.user.clone(), auth: self.auth.clone(), password: self.password.clone(), passphrase: self.passphrase.clone(), ..Default::default() }.to_secret_json();
        v["known_hosts"] = json!(self.known_hosts);
        v
    }

    pub fn from_json(v: &J) -> Option<Target> {
        let mut h = v.clone();
        h["name"] = json!("");
        let h = Host::from_json(&h)?;
        let known_hosts = v["known_hosts"].as_str().map(PathBuf::from).unwrap_or_else(known_hosts);
        Some(Target { host: h.host, port: h.port, user: h.user, auth: h.auth, password: h.password, passphrase: h.passphrase, known_hosts, accept: None })
    }
}

/// Where to log in, with the secrets for it.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: AuthKind,
    pub password: Option<String>,
    pub passphrase: Option<String>,
    pub known_hosts: PathBuf,
    /// The user accepted this host key fingerprint (first connection): checked,
    /// then remembered in known_hosts.
    pub accept: Option<String>,
}

/// What a login reports.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Connected { server: String, fingerprint: String },
    HostKey(HostKeyIssue),
    /// The key file is protected and no (right) passphrase was given.
    NeedPassphrase(String),
    /// The server refused the login: the methods it still accepts.
    AuthFailed { allowed: Vec<String> },
    Failed(String),
    ConsoleData(u64, Vec<u8>),
    ConsoleExit(u64, Option<u32>),
    ConsoleClosed(u64, Option<String>),
    ConsoleFailed(u64, String),
    /// The connection is gone (the reason when it broke).
    Closed(Option<String>),
    /// An answer of the host's file browser (SFTP).
    Fs(FsReply),
    /// A tunnel listens (`listen`: the address, with the port chosen).
    TunnelUp { id: u64, listen: String },
    TunnelFailed { id: u64, error: String },
}

/// A file or folder on the server.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    /// Unix seconds.
    pub mtime: u64,
    /// `rwxr-xr-x` bits.
    pub mode: u32,
}

/// What the file browser asks the server (`req`: the caller's id for the answer).
pub enum FsCmd {
    /// The home folder (where browsing starts).
    Home { req: u64 },
    List { req: u64, path: String },
    Mkdir { req: u64, path: String },
    Rename { req: u64, from: String, to: String },
    /// A file, or a folder with everything in it.
    Remove { req: u64, path: String },
    /// A whole (small) file, for the editor.
    Read { req: u64, path: String },
    Write { req: u64, path: String, data: Vec<u8> },
    /// Write only if the server's file still has the contents hashed
    /// `expect` (see [`content_hash`]); else [`FsReply::Conflict`].
    WriteIf { req: u64, path: String, data: Vec<u8>, expect: u64 },
    /// Transfers run on an SFTP session of their own; `dir`: a whole folder.
    Download { xfer: u64, remote: String, local: PathBuf, dir: bool },
    Upload { xfer: u64, local: PathBuf, remote: String, dir: bool },
    Cancel { xfer: u64 },
}

/// A file's contents, to notice that it changed on the server.
pub fn content_hash(data: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

#[derive(Debug, Clone, PartialEq)]
pub enum FsReply {
    Home { req: u64, path: String },
    Listed { req: u64, path: String, entries: Vec<RemoteEntry> },
    Done { req: u64 },
    Data { req: u64, path: String, data: Vec<u8> },
    Failed { req: u64, error: String },
    /// A `WriteIf` found the file changed on the server: nothing was written.
    /// `server`: its contents now (`None`: it is gone).
    Conflict { req: u64, path: String, server: Option<Vec<u8>> },
    Progress { xfer: u64, done: u64, total: Option<u64> },
    XferDone { xfer: u64, bytes: u64 },
    XferFailed { xfer: u64, error: String },
    /// The file browser could not start (no SFTP on the server…).
    Unavailable(String),
}

enum Cmd {
    Console { id: u64, cols: u32, rows: u32, input: MailboxReceiver<ConsoleCmd> },
    Files { input: MailboxReceiver<FsCmd> },
    /// Run a command, collect its output (the shell simulator's reads).
    Exec { command: String, input: Vec<u8>, reply: std::sync::mpsc::Sender<Result<ExecOut, String>> },
    /// Open a tunnel (`id`: the caller's); the answer also comes as an event.
    Forward { id: u64, tunnel: Tunnel, reply: std::sync::mpsc::Sender<Result<String, String>> },
    /// Close one.
    Unforward { id: u64 },
    Disconnect,
}

/// What a command run with [`Conn::exec`] printed, and how it ended.
#[derive(Clone, Debug, Default)]
pub struct ExecOut {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// None when a signal ended it.
    pub code: Option<u32>,
}

/// To one terminal of a login.
pub enum ConsoleCmd {
    Data(Vec<u8>),
    Resize(u32, u32),
    Close,
}

/// A login in progress or open.
pub struct Conn {
    cmd: MailboxSender<Cmd>,
    pub events: Receiver<Event>,
}

/// A terminal of a login: send it keys and sizes.
pub struct ConsoleHandle {
    tx: MailboxSender<ConsoleCmd>,
}

impl ConsoleHandle {
    pub fn send(&self, c: ConsoleCmd) -> bool {
        self.tx.try_send(c).is_ok()
    }
}

impl Conn {
    /// Log in (on a thread of its own); `notify` wakes the window when something arrives.
    pub fn open(t: Target, notify: impl Fn() + Send + Sync + 'static) -> Conn {
        let (cmd_tx, cmd_rx) = mailbox::<Cmd>(64);
        let (ev_tx, events) = channel();
        let notify: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(notify);
        std::thread::Builder::new()
            .name(format!("ssh {}", t.host))
            .spawn(move || {
                let n = notify.clone();
                let send = move |e: Event| {
                    let _ = ev_tx.send(e);
                    n();
                };
                match rt_core::Executor::new() {
                    Ok(ex) => {
                        let _ = ex.block_on(run(t, cmd_rx, send));
                    }
                    Err(e) => send(Event::Failed(format!("cannot start the runtime: {e}"))),
                }
            })
            .ok();
        Conn { cmd: cmd_tx, events }
    }

    /// A terminal on this login (`id`: the caller's).
    pub fn console(&self, id: u64, cols: u32, rows: u32) -> Option<ConsoleHandle> {
        let (tx, input) = mailbox::<ConsoleCmd>(1024);
        self.cmd.try_send(Cmd::Console { id, cols, rows, input }).ok()?;
        Some(ConsoleHandle { tx })
    }

    pub fn disconnect(&self) {
        let _ = self.cmd.try_send(Cmd::Disconnect);
    }

    /// Log in and wait until the login is done (for background work such as
    /// the shell simulator; the host key must already be known).
    pub fn open_blocking(t: Target, timeout: std::time::Duration) -> Result<Conn, String> {
        let address = format!("{}@{}:{}", t.user, t.host, t.port);
        let c = Conn::open(t, || {});
        loop {
            match c.events.recv_timeout(timeout) {
                Ok(Event::Connected { .. }) => return Ok(c),
                Ok(Event::HostKey(_)) => return Err(format!("{address}: the host key is not known yet — connect once from the Remote Hosts window to accept it")),
                Ok(Event::NeedPassphrase(k)) => return Err(format!("{address}: the key {k} needs its passphrase — connect once from the Remote Hosts window")),
                Ok(Event::AuthFailed { .. }) => return Err(format!("{address}: the login was refused")),
                Ok(Event::Failed(e)) => return Err(format!("{address}: {e}")),
                Ok(_) => {}
                Err(_) => return Err(format!("{address}: no answer")),
            }
        }
    }

    /// Run `command` on the host (`input` on its stdin) and wait for it.
    pub fn exec(&self, command: &str, input: &[u8], timeout: std::time::Duration) -> Result<ExecOut, String> {
        let (reply, rx) = channel();
        self.cmd.try_send(Cmd::Exec { command: command.into(), input: input.to_vec(), reply }).map_err(|_| "the connection is closed".to_string())?;
        rx.recv_timeout(timeout).map_err(|_| format!("no answer within {} s", timeout.as_secs()))?
    }

    /// Open a tunnel on this login; the answer (the address it listens on, or
    /// why it could not) arrives on the receiver and as an [`Event`]. It
    /// stays open until [`Conn::unforward`] or the login ends.
    pub fn forward(&self, id: u64, tunnel: &Tunnel) -> Receiver<Result<String, String>> {
        let (reply, rx) = channel();
        if self.cmd.try_send(Cmd::Forward { id, tunnel: tunnel.clone(), reply: reply.clone() }).is_err() {
            let _ = reply.send(Err("the connection is closed".into()));
        }
        rx
    }

    /// [`Conn::forward`], waiting for the answer (background threads only).
    pub fn forward_blocking(&self, id: u64, tunnel: &Tunnel, timeout: std::time::Duration) -> Result<String, String> {
        self.forward(id, tunnel).recv_timeout(timeout).map_err(|_| format!("the tunnel did not open within {} s", timeout.as_secs()))?
    }

    /// Close a tunnel.
    pub fn unforward(&self, id: u64) {
        let _ = self.cmd.try_send(Cmd::Unforward { id });
    }

    /// The host's file browser (answers arrive as [`Event::Fs`]).
    pub fn files(&self) -> Option<FsHandle> {
        let (tx, input) = mailbox::<FsCmd>(1024);
        self.cmd.try_send(Cmd::Files { input }).ok()?;
        Some(FsHandle { tx })
    }
}

/// Requests to a host's file browser.
#[derive(Clone)]
pub struct FsHandle {
    tx: MailboxSender<FsCmd>,
}

impl FsHandle {
    pub fn send(&self, c: FsCmd) -> bool {
        self.tx.try_send(c).is_ok()
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.disconnect();
    }
}

type Send2 = std::sync::Arc<dyn Fn(Event) + Send + Sync>;

async fn run(t: Target, mut cmds: MailboxReceiver<Cmd>, send: impl Fn(Event) + Send + Sync + 'static) {
    let send: Send2 = std::sync::Arc::new(send);
    // The ways to log in, in order.
    let mut cfg = SshConfig::new(t.host.clone(), t.user.clone()).port(t.port);
    match &t.auth {
        AuthKind::Key(path) => {
            let path = expand_home(path);
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => return send(Event::Failed(format!("cannot read the key {}: {e}", path.display()))),
            };
            let key = if PrivateKey::is_encrypted(&bytes) {
                match &t.passphrase {
                    None => return send(Event::NeedPassphrase(path.display().to_string())),
                    Some(p) => match PrivateKey::from_pem_with_passphrase(&bytes, p) {
                        Ok(k) => k,
                        Err(_) => return send(Event::NeedPassphrase(path.display().to_string())),
                    },
                }
            } else {
                match PrivateKey::from_pem(&bytes) {
                    Ok(k) => k,
                    Err(e) => return send(Event::Failed(e.to_string())),
                }
            };
            cfg = cfg.auth(Auth::Key(key));
        }
        AuthKind::Agent => match Agent::from_env() {
            Some(a) => cfg = cfg.auth(Auth::Agent(a)),
            None => return send(Event::Failed("no ssh-agent is running (SSH_AUTH_SOCK is not set)".into())),
        },
        AuthKind::Password => {}
    }
    if let Some(p) = &t.password {
        cfg = cfg.auth(Auth::Password(p.clone()));
    }
    cfg = cfg.host_key(match &t.accept {
        Some(fp) => HostKeyPolicy::Fingerprint(fp.clone()),
        None => HostKeyPolicy::KnownHosts(t.known_hosts.clone()),
    });
    let client = match SshClient::connect(cfg).await {
        Ok(c) => c,
        Err(SshError::HostKey(m)) => return send(Event::HostKey(host_key_issue(&m))),
        Err(SshError::Auth { allowed }) => return send(Event::AuthFailed { allowed }),
        Err(e) => return send(Event::Failed(e.to_string())),
    };
    let fingerprint = client.host_key().fingerprint();
    if t.accept.is_some() {
        let _ = remember_host(&t.known_hosts, &known_hosts_line(&t.host, t.port, &client.host_key().to_openssh()));
    }
    let server = client.server_version();
    let session = client.into_session();
    send(Event::Connected { server, fingerprint });
    // Open tunnels: dropping one closes it.
    enum Open {
        Here(kernway_ssh::Forward),
        There(kernway_ssh::RemoteForward),
    }
    let mut tunnels: std::collections::HashMap<u64, Open> = std::collections::HashMap::new();
    loop {
        // Commands, and a look at the connection every second.
        match rt_core::timeout(std::time::Duration::from_secs(1), cmds.recv()).await {
            Ok(Some(Cmd::Console { id, cols, rows, input })) => {
                let (s, send) = (session.clone(), send.clone());
                rt_core::spawn(console(s, id, cols, rows, input, send));
            }
            Ok(Some(Cmd::Files { input })) => {
                let (s, send) = (session.clone(), send.clone());
                rt_core::spawn(files(s, input, send));
            }
            Ok(Some(Cmd::Exec { command, input, reply })) => {
                let s = session.clone();
                rt_core::spawn(async move {
                    let r = s.exec_with_input(&command, &input).await.map(|o| ExecOut { stdout: o.stdout, stderr: o.stderr, code: o.exit_status }).map_err(|e| e.to_string());
                    let _ = reply.send(r);
                });
            }
            Ok(Some(Cmd::Forward { id, tunnel, reply })) => {
                tunnels.remove(&id);
                let r = match tunnel.kind {
                    TunnelKind::Local | TunnelKind::Dynamic => match tunnel.listen().to_socket_addrs_first() {
                        Err(e) => Err(e),
                        Ok(addr) => {
                            let f = if tunnel.kind == TunnelKind::Local { session.forward_local(addr, &tunnel.to_host, tunnel.to_port).await } else { session.forward_dynamic(addr).await };
                            f.map(|f| {
                                let at = f.local_addr().to_string();
                                tunnels.insert(id, Open::Here(f));
                                at
                            })
                            .map_err(|e| e.to_string())
                        }
                    },
                    TunnelKind::Remote => {
                        let bind = if tunnel.bind.is_empty() { "localhost".to_string() } else { tunnel.bind.clone() };
                        session
                            .forward_remote(&bind, tunnel.listen_port, &tunnel.to_host, tunnel.to_port)
                            .await
                            .map(|f| {
                                let at = format!("{bind}:{} (on the server)", f.port());
                                tunnels.insert(id, Open::There(f));
                                at
                            })
                            .map_err(|e| e.to_string())
                    }
                };
                send(match &r {
                    Ok(listen) => Event::TunnelUp { id, listen: listen.clone() },
                    Err(error) => Event::TunnelFailed { id, error: error.clone() },
                });
                let _ = reply.send(r);
            }
            Ok(Some(Cmd::Unforward { id })) => {
                match tunnels.remove(&id) {
                    Some(Open::Here(f)) => f.stop(),
                    Some(Open::There(f)) => f.stop(),
                    None => {}
                }
            }
            Ok(Some(Cmd::Disconnect)) | Ok(None) => {
                tunnels.clear();
                session.disconnect();
                send(Event::Closed(None));
                return;
            }
            Err(_) => {
                if session.is_closed() {
                    send(Event::Closed(Some("the connection was closed".into())));
                    return;
                }
            }
        }
    }
}

/// One terminal: the server's output to the window, the window's keys to the server.
async fn console(s: SshSession, id: u64, cols: u32, rows: u32, mut input: MailboxReceiver<ConsoleCmd>, send: Send2) {
    let mut c = match s.console(PtyConfig { term: "xterm-256color".into(), cols, rows }).await {
        Ok(c) => c,
        Err(e) => return send(Event::ConsoleFailed(id, e.to_string())),
    };
    enum Got {
        In(Option<ConsoleCmd>),
        Out(Option<ConsoleEvent>),
    }
    loop {
        let got = {
            let next = c.next();
            let mut next = std::pin::pin!(next);
            std::future::poll_fn(|cx| {
                if let Poll::Ready(m) = input.poll_recv(cx) {
                    return Poll::Ready(Got::In(m));
                }
                next.as_mut().poll(cx).map(Got::Out)
            })
            .await
        };
        match got {
            Got::In(Some(ConsoleCmd::Data(b))) => {
                let _ = c.write(b);
            }
            Got::In(Some(ConsoleCmd::Resize(w, h))) => {
                let _ = c.resize(w, h);
            }
            Got::In(Some(ConsoleCmd::Close)) | Got::In(None) => {
                let _ = c.close();
                return send(Event::ConsoleClosed(id, None));
            }
            Got::Out(Some(ConsoleEvent::Output(b))) | Got::Out(Some(ConsoleEvent::Stderr(b))) => send(Event::ConsoleData(id, b)),
            Got::Out(Some(ConsoleEvent::Exit { status, .. })) => send(Event::ConsoleExit(id, status)),
            Got::Out(Some(ConsoleEvent::Closed(why))) => return send(Event::ConsoleClosed(id, why)),
            Got::Out(None) => return send(Event::ConsoleClosed(id, None)),
        }
    }
}

fn entry(e: &kernway_ssh::DirEntry) -> RemoteEntry {
    let m = &e.metadata;
    RemoteEntry { name: e.name.clone(), is_dir: m.is_dir(), is_link: m.is_symlink(), size: m.size.unwrap_or(0), mtime: m.mtime.unwrap_or(0) as u64, mode: m.mode().unwrap_or(0) }
}

/// The file browser: one SFTP session for listing and small changes (in
/// order); each transfer on an SFTP session of its own, so browsing stays
/// responsive while it runs.
async fn files(s: SshSession, mut input: MailboxReceiver<FsCmd>, send: Send2) {
    let fs_send = |r: FsReply| send(Event::Fs(r));
    let mut fs = match s.sftp().await {
        Ok(f) => f,
        Err(e) => return fs_send(FsReply::Unavailable(e.to_string())),
    };
    let cancels: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<u64>>> = Default::default();
    while let Some(cmd) = input.recv().await {
        let err = |req: u64, e: SshError| FsReply::Failed { req, error: e.to_string() };
        let reply = match cmd {
            FsCmd::Home { req } => match fs.canonicalize(".").await {
                Ok(path) => FsReply::Home { req, path },
                Err(e) => err(req, e),
            },
            FsCmd::List { req, path } => match fs.read_dir(&path).await {
                Ok(list) => {
                    let mut entries: Vec<RemoteEntry> = list.iter().filter(|e| e.name != "." && e.name != "..").map(entry).collect();
                    // A link to a folder browses like a folder.
                    for e in entries.iter_mut().filter(|e| e.is_link) {
                        if let Ok(m) = fs.metadata(&join(&path, &e.name)).await {
                            e.is_dir = m.is_dir();
                        }
                    }
                    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
                    FsReply::Listed { req, path, entries }
                }
                Err(e) => err(req, e),
            },
            FsCmd::Mkdir { req, path } => match fs.create_dir_all(&path).await {
                Ok(()) => FsReply::Done { req },
                Err(e) => err(req, e),
            },
            FsCmd::Rename { req, from, to } => match fs.rename(&from, &to).await {
                Ok(()) => FsReply::Done { req },
                Err(e) => err(req, e),
            },
            FsCmd::Remove { req, path } => match fs.remove_dir_all(&path).await {
                Ok(()) => FsReply::Done { req },
                Err(e) => err(req, e),
            },
            FsCmd::Read { req, path } => match fs.read(&path).await {
                Ok(data) => FsReply::Data { req, path, data },
                Err(e) => err(req, e),
            },
            FsCmd::Write { req, path, data } => match fs.write(&path, &data).await {
                Ok(()) => FsReply::Done { req },
                Err(e) => err(req, e),
            },
            FsCmd::WriteIf { req, path, data, expect } => {
                let now = fs.read(&path).await.ok();
                if now.as_deref().map(content_hash) != Some(expect) {
                    FsReply::Conflict { req, path, server: now }
                } else {
                    match fs.write(&path, &data).await {
                        Ok(()) => FsReply::Done { req },
                        Err(e) => err(req, e),
                    }
                }
            }
            FsCmd::Cancel { xfer } => {
                if let Ok(mut c) = cancels.lock() {
                    c.insert(xfer);
                }
                continue;
            }
            t @ (FsCmd::Download { .. } | FsCmd::Upload { .. }) => {
                rt_core::spawn(transfer(s.clone(), t, send.clone(), cancels.clone()));
                continue;
            }
        };
        fs_send(reply);
    }
}

/// A child path on the server.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// One transfer, cancelled by dropping it when the user asks.
async fn transfer(s: SshSession, t: FsCmd, send: Send2, cancels: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<u64>>>) {
    let xfer = match &t {
        FsCmd::Download { xfer, .. } | FsCmd::Upload { xfer, .. } => *xfer,
        _ => return,
    };
    let mut fs = match s.sftp().await {
        Ok(f) => f,
        Err(e) => return send(Event::Fs(FsReply::XferFailed { xfer, error: e.to_string() })),
    };
    // Progress at most ten times a second.
    let last = std::cell::Cell::new(std::time::Instant::now() - std::time::Duration::from_secs(1));
    let progress = |done: u64, total: Option<u64>| {
        if last.get().elapsed() >= std::time::Duration::from_millis(100) {
            last.set(std::time::Instant::now());
            send(Event::Fs(FsReply::Progress { xfer, done, total }));
        }
    };
    let work = async {
        match &t {
            FsCmd::Download { remote, local, dir: false, .. } => fs.download_to(remote, local, progress).await,
            FsCmd::Download { remote, local, dir: true, .. } => fs.download_dir(remote, local).await,
            FsCmd::Upload { local, remote, dir: false, .. } => fs.upload_from(local, remote, progress).await,
            FsCmd::Upload { local, remote, dir: true, .. } => fs.upload_dir(local, remote).await,
            _ => Ok(0),
        }
    };
    let mut work = std::pin::pin!(work);
    let cancelled = || cancels.lock().is_ok_and(|c| c.contains(&xfer));
    let r = std::future::poll_fn(|cx| {
        if cancelled() {
            return Poll::Ready(None);
        }
        work.as_mut().poll(cx).map(Some)
    })
    .await;
    send(Event::Fs(match r {
        Some(Ok(bytes)) => FsReply::XferDone { xfer, bytes },
        Some(Err(e)) => FsReply::XferFailed { xfer, error: e.to_string() },
        None => FsReply::XferFailed { xfer, error: "cancelled".into() },
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnels_from_an_openssh_config_and_back() {
        // Purpose: LocalForward / DynamicForward / RemoteForward of ~/.ssh/config
        // become the host's tunnels, written back the way OpenSSH writes them.
        // Input: a config. Expected: three tunnels, their -L/-D/-R forms.
        let hosts = parse_ssh_config("Host bastion\n  HostName 10.0.0.5\n  User ops\n  LocalForward 5433 db.internal:5432\n  DynamicForward 127.0.0.1:1080\n  RemoteForward 8080 localhost:3000\n");
        let t = &hosts[0].tunnels;
        assert_eq!(t.iter().map(Tunnel::describe).collect::<Vec<_>>(), ["-L 5433:db.internal:5432", "-D 127.0.0.1:1080", "-R 8080:localhost:3000"]);
        // Saved and read back the same; a tunnel without its target is refused.
        let back: Vec<Tunnel> = t.iter().filter_map(|x| Tunnel::from_json(&x.to_json())).collect();
        assert_eq!(&back, t);
        assert!(Tunnel::from_json(&json!({ "kind": "local", "listen_port": 5433 })).is_none());
        // A host's login travels between modules and comes back the same.
        let h = Host { name: "b".into(), host: "10.0.0.5".into(), port: 2222, user: "ops".into(), auth: AuthKind::Password, password: Some("pw".into()), ..Default::default() };
        let t2 = Target::from_json(&Target::of(&h).to_json()).unwrap();
        assert_eq!((t2.host, t2.port, t2.user, t2.password), ("10.0.0.5".to_string(), 2222, "ops".to_string(), Some("pw".to_string())));
    }
}
