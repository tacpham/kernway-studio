//! Remote Hosts (SSH): a module on the logins of the studio-ssh crate.
//!
//! * **The navigator** (left tool window `ssh`, nav.rs): the project's hosts
//!   by folder (a customer, an environment…), kept in the project's
//!   encrypted settings (`Host::secret_get` / `secret_put`, key `ssh_hosts`);
//!   the host form, the JSON view, Import of `~/.ssh/config`.
//! * **Terminals** (centre tabs, here): a shell on the host, drawn by
//!   [`crate::terminal::TermView`] like the local Terminal module's.
//! * **The file manager** (centre tabs, sftp.rs): this computer | the
//!   server, transfers; a server file opens in the editor as a local copy
//!   and saving it uploads it (asking when the server's file changed).
//! * The questions a login needs (the host key, a password or passphrase)
//!   are dialogs; agents get "the user is asked…" while they are open.
//! * The hosts that can log in are published to the shell simulator
//!   (`crate::shellsim::target::set_hosts`) so scripts can be simulated on them.
//!
//! * **Tunnels** (tunnels.rs): a host's port forwards (-L / -D / -R), started
//!   on its login; other modules get a host's login over the `ssh-hosts`
//!   service (the db module's connections through SSH).
//!
//! MCP: `ssh_state`, `ssh_hosts`, `ssh_host_set`, `ssh_terminal_*`, `ssh_sftp_*`,
//! `ssh_tunnels`, `ssh_tunnel_*`.

mod nav;
mod sftp;
mod tunnels;

use crate::chrome::Icon;
use crate::module::{Command, Event, Host, McpReply, McpTool, Menu, Module, Risk, Secrets, Side, TabId, ToolWindow};
use crate::ssh::{AuthKind, Conn, ConsoleCmd, ConsoleHandle, Event as SshEvent, Host as RemoteHost, HostKeyIssue, Target};
use crate::terminal::TermView;
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const ID: &str = "ssh";
const TIP: &str = "Remote Hosts — SSH terminals on your servers";
/// Why the hosts cannot be read (the encrypted settings are locked).
const LOCKED: &str = "this project's settings are encrypted and locked — the user must enter the master password in kernway (File ▸ Unlock project settings)";

/// A login's state.
enum LiveState {
    Connecting,
    Connected { server: String, fingerprint: String },
}

struct Live {
    conn: Conn,
    state: LiveState,
    /// Terminals waiting for the login.
    pending: Vec<u64>,
}

/// A terminal tab.
struct TermTab {
    tab: TabId,
    host: String,
    id: u64,
    view: TermView,
    handle: Option<ConsoleHandle>,
    /// Why it is not running (disconnected, exited, failed).
    closed: Option<String>,
}

enum SecretKind {
    Password,
    Passphrase(String),
}

struct SecretPrompt {
    host: String,
    kind: SecretKind,
    value: String,
    save: bool,
    note: Option<String>,
}

struct HostForm {
    /// The name it had (None: a new host).
    orig: Option<String>,
    host: RemoteHost,
    port: String,
    key: String,
    password: String,
    passphrase: String,
    error: Option<String>,
}

/// The folder question: rename this folder, or put this host in a new one.
enum FolderFor {
    Rename(String),
    Host(String),
}

/// An MCP call answered later.
enum Wait {
    /// A terminal shows `want` (or anything, when empty) — or waited `min` at least.
    Screen { id: u64, want: String, since: Instant, min: Duration },
    /// A file-manager answer with this id.
    Sftp { id: u64 },
    /// A tunnel listening (or failed, or the user asked something first).
    Tunnel { host: String, index: usize },
}

#[derive(Default)]
pub struct Ssh {
    hosts: Vec<RemoteHost>,
    /// The project and the settings' state the hosts were read for.
    loaded_for: Option<(Option<PathBuf>, Secrets)>,
    live: HashMap<String, Live>,
    form: Option<HostForm>,
    hostkey: Option<(String, HostKeyIssue)>,
    secret: Option<SecretPrompt>,
    /// Secrets typed for this session only (not saved).
    typed: HashMap<String, (Option<String>, Option<String>)>,
    /// Host keys the user accepted, for the next login.
    accept: HashMap<String, String>,
    next_id: u64,
    selected: Option<String>,
    /// Folders closed in the navigator, its filter, and its questions.
    collapsed: HashSet<String>,
    filter: String,
    folder_ask: Option<crate::module::nav_tree::Ask<FolderFor>>,
    json_edit: Option<(String, Option<String>)>,
    terms: Vec<TermTab>,
    /// SFTP: the file manager tabs, the hosts' file browsers, server files in the editor.
    sftps: Vec<sftp::SftpTab>,
    files: sftp::Files,
    waits: HashMap<u64, Wait>,
    next_token: u64,
    /// Why the last login failed (for agents waiting on it).
    last_error: String,
    /// Tunnels started, by (host, its index), and those waiting for their login.
    tunnels: HashMap<(String, usize), tunnels::State>,
    tunnel_queue: HashMap<String, Vec<usize>>,
    tunnel_dlg: Option<tunnels::Dialog>,
}

fn blocked(host: &dyn Host) -> Option<&'static str> {
    matches!(host.secrets(), Secrets::Locked | Secrets::Skipped).then_some(LOCKED)
}

impl Ssh {
    // ------------------------------------------------------------ hosts

    /// The project's hosts (from its encrypted settings): again when the
    /// project or the settings' state changed, or `force`.
    fn reload(&mut self, host: &dyn Host, force: bool) {
        let key = (host.project_root(), host.secrets());
        if !force && self.loaded_for.as_ref() == Some(&key) {
            return;
        }
        self.loaded_for = Some(key);
        self.hosts = host.secret_get("ssh_hosts").and_then(|d| d.as_array().cloned()).unwrap_or_default().iter().filter_map(RemoteHost::from_json).collect();
        self.publish();
    }

    /// The shell simulator learns the hosts (and how to log in to those it can).
    fn publish(&self) {
        let all = self.hosts.iter().map(|h| h.name.clone()).collect();
        let ready = self.hosts.iter().filter_map(|h| Some((h.name.clone(), self.target(&h.name)?))).collect();
        crate::shellsim::target::set_hosts(all, ready);
    }

    fn save(&mut self, host: &mut dyn Host) -> Result<(), String> {
        self.publish();
        let all = json!(self.hosts.iter().map(RemoteHost::to_secret_json).collect::<Vec<_>>());
        host.secret_put("ssh_hosts", all)
    }

    fn report(r: Result<(), String>, host: &mut dyn Host) {
        if let Err(e) = r {
            host.set_status(&e);
        }
    }

    /// Add or replace a host (by name); `orig`: its previous name.
    fn put_host(&mut self, h: RemoteHost, orig: Option<&str>, host: &mut dyn Host) -> Result<(), String> {
        if h.name.trim().is_empty() || h.host.trim().is_empty() {
            return Err("a host needs a name and an address".into());
        }
        let clash = self.hosts.iter().any(|x| x.name == h.name && Some(x.name.as_str()) != orig);
        if clash {
            return Err(format!("there is already a host named {}", h.name));
        }
        match orig.and_then(|o| self.hosts.iter().position(|x| x.name == o)) {
            Some(i) => self.hosts[i] = h,
            None => self.hosts.push(h),
        }
        self.save(host)
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn address(&self, name: &str) -> String {
        self.hosts.iter().find(|h| h.name == name).map(|h| h.address()).unwrap_or_default()
    }

    // ----------------------------------------------------------- logins

    /// A host's login, when it is connected.
    fn conn(&self, name: &str) -> Option<&Conn> {
        self.live.get(name).filter(|l| matches!(l.state, LiveState::Connected { .. })).map(|l| &l.conn)
    }

    fn connected(&self, name: &str) -> bool {
        self.conn(name).is_some()
    }

    /// How to log in to a host with what is known now (saved or typed secrets);
    /// None when the host does not exist or a password is still missing.
    fn target(&self, name: &str) -> Option<Target> {
        let h = self.hosts.iter().find(|h| h.name == name)?;
        let typed = self.typed.get(name).cloned().unwrap_or_default();
        let password = typed.0.or(h.password.clone());
        if h.auth == AuthKind::Password && password.is_none() {
            return None;
        }
        Some(Target { host: h.host.clone(), port: h.port, user: h.user.clone(), auth: h.auth.clone(), password, passphrase: typed.1.or(h.passphrase.clone()), known_hosts: crate::ssh::known_hosts(), accept: None })
    }

    /// Log in to a host (asks for what is missing: the password, the host key…).
    fn connect(&mut self, name: &str, host: &mut dyn Host) {
        if self.live.contains_key(name) {
            return;
        }
        let Some(h) = self.hosts.iter().find(|h| h.name == name).cloned() else { return };
        let Some(mut target) = self.target(name) else {
            self.secret = Some(SecretPrompt { host: name.to_string(), kind: SecretKind::Password, value: String::new(), save: false, note: None });
            return;
        };
        target.accept = self.accept.remove(name);
        let ctx = host.ctx().clone();
        let conn = Conn::open(target, move || ctx.request_repaint());
        self.live.insert(name.to_string(), Live { conn, state: LiveState::Connecting, pending: vec![] });
        host.set_status(&format!("Connecting to {}…", h.address()));
    }

    fn disconnect(&mut self, name: &str) {
        if let Some(l) = self.live.remove(name) {
            l.conn.disconnect();
        }
        self.tunnels_down(name, None);
        self.files.handles.remove(name);
        for t in self.terms.iter_mut().filter(|t| t.host == name) {
            t.handle = None;
            t.closed.get_or_insert_with(|| "Disconnected".into());
        }
    }

    /// The terminals of a host that are waiting: closed with why.
    fn fail_tabs(&mut self, name: &str, why: &str) {
        for t in self.terms.iter_mut().filter(|t| t.host == name && t.handle.is_none()) {
            t.closed = Some(why.to_string());
        }
    }

    /// Log in again with what was just given (a key accepted, a password
    /// typed): the host's waiting terminals start over.
    fn retry(&mut self, name: &str, host: &mut dyn Host) {
        let waiting: Vec<u64> = self.terms.iter().filter(|t| t.host == name && t.handle.is_none()).map(|t| t.id).collect();
        for t in self.terms.iter_mut().filter(|t| waiting.contains(&t.id)) {
            t.closed = None;
        }
        self.connect(name, host);
        if let Some(l) = self.live.get_mut(name) {
            l.pending.extend(waiting);
        }
    }

    /// What the window is asking the user before `host` can log in, if anything.
    fn waiting_for_user(&self, name: &str) -> Option<&'static str> {
        if self.hostkey.as_ref().is_some_and(|h| h.0 == name) {
            return Some("the user is asked to check and accept the server's host key in the window");
        }
        if self.secret.as_ref().is_some_and(|s| s.host == name) {
            return Some("the user is asked for the password / key passphrase in the window");
        }
        None
    }

    /// Every frame: what the logins report.
    fn poll_logins(&mut self, host: &mut dyn Host) {
        let names: Vec<String> = self.live.keys().cloned().collect();
        for name in names {
            let events: Vec<SshEvent> = match self.live.get(&name) {
                Some(l) => l.conn.events.try_iter().collect(),
                None => continue,
            };
            for e in events {
                match e {
                    SshEvent::Connected { server, fingerprint } => {
                        let pending = match self.live.get_mut(&name) {
                            Some(l) => {
                                l.state = LiveState::Connected { server, fingerprint };
                                std::mem::take(&mut l.pending)
                            }
                            None => vec![],
                        };
                        host.set_status(&format!("Connected to {name}"));
                        for id in pending {
                            self.attach(&name, id, host);
                        }
                        self.tunnels_connected(&name, host);
                    }
                    SshEvent::HostKey(issue) => {
                        self.live.remove(&name);
                        let why = match &issue {
                            HostKeyIssue::Unknown { .. } => "Waiting for the host key to be accepted",
                            _ => "Host key refused",
                        };
                        self.fail_tabs(&name, why);
                        self.hostkey = Some((name.clone(), issue));
                    }
                    SshEvent::NeedPassphrase(path) => {
                        self.live.remove(&name);
                        let note = self.typed.get(&name).and_then(|t| t.1.as_ref()).map(|_| "That passphrase did not open the key.".to_string());
                        self.secret = Some(SecretPrompt { host: name.clone(), kind: SecretKind::Passphrase(path), value: String::new(), save: false, note });
                    }
                    SshEvent::AuthFailed { allowed } => {
                        self.live.remove(&name);
                        if allowed.iter().any(|m| m == "password" || m == "keyboard-interactive") {
                            self.typed.entry(name.clone()).or_default().0 = None;
                            self.secret = Some(SecretPrompt { host: name.clone(), kind: SecretKind::Password, value: String::new(), save: false, note: Some("The server refused the login. Enter the password:".into()) });
                        } else {
                            let why = format!("Login refused (the server allows: {})", allowed.join(", "));
                            self.fail_tabs(&name, &why);
                            self.tunnels_down(&name, Some(&why));
                            host.set_status(&why);
                            self.last_error = why;
                        }
                    }
                    SshEvent::Failed(e) => {
                        self.live.remove(&name);
                        self.fail_tabs(&name, &e);
                        self.tunnels_down(&name, Some(&e));
                        host.set_status(&format!("{name}: {e}"));
                        self.last_error = e;
                    }
                    SshEvent::ConsoleData(id, b) => {
                        if let Some(t) = self.term_mut(id) {
                            t.view.feed(&b);
                        }
                    }
                    SshEvent::ConsoleExit(id, status) => {
                        if let Some(t) = self.term_mut(id) {
                            t.closed = Some(match status {
                                Some(0) | None => "The shell exited".into(),
                                Some(s) => format!("The shell exited with status {s}"),
                            });
                        }
                    }
                    SshEvent::ConsoleClosed(id, why) => {
                        if let Some(t) = self.term_mut(id) {
                            t.handle = None;
                            t.closed.get_or_insert_with(|| why.unwrap_or_else(|| "Closed".into()));
                        }
                    }
                    SshEvent::ConsoleFailed(id, e) => {
                        if let Some(t) = self.term_mut(id) {
                            t.handle = None;
                            t.closed = Some(e);
                        }
                    }
                    SshEvent::Fs(r) => self.sftp_reply(&name, r, host),
                    SshEvent::TunnelUp { id, listen } => self.tunnel_event(id, Ok(listen), host),
                    SshEvent::TunnelFailed { id, error } => self.tunnel_event(id, Err(error), host),
                    SshEvent::Closed(why) => {
                        self.live.remove(&name);
                        self.tunnels_down(&name, None);
                        self.files.handles.remove(&name);
                        let why = why.unwrap_or_else(|| "Disconnected".into());
                        for t in self.terms.iter_mut().filter(|t| t.host == name) {
                            t.handle = None;
                            t.closed.get_or_insert_with(|| why.clone());
                        }
                    }
                }
            }
        }
        self.sftp_poll(host);
        // Hosts whose login is gone: their file managers stop waiting.
        for t in self.sftps.iter_mut() {
            if !self.live.contains_key(&t.host) && t.loading {
                t.loading = false;
            }
        }
    }

    // -------------------------------------------------------- terminals

    fn term(&self, id: u64) -> Option<&TermTab> {
        self.terms.iter().find(|t| t.id == id)
    }

    fn term_mut(&mut self, id: u64) -> Option<&mut TermTab> {
        self.terms.iter_mut().find(|t| t.id == id)
    }

    /// Open a terminal on a host (logging in first when needed).
    fn open_terminal(&mut self, name: &str, host: &mut dyn Host) -> Option<u64> {
        self.reload(host, false);
        self.hosts.iter().find(|h| h.name == name)?;
        // The navigator shows which host the new tab is on.
        self.selected = Some(name.to_string());
        let id = self.next_id();
        let tab = host.open_module_tab(ID);
        self.terms.push(TermTab { tab, host: name.to_string(), id, view: TermView::new(100, 30), handle: None, closed: None });
        self.attach(name, id, host);
        Some(id)
    }

    /// A terminal joins its host's login (when there is one), else waits for it.
    fn attach(&mut self, name: &str, id: u64, host: &mut dyn Host) {
        if let Some(live) = self.live.get_mut(name) {
            match live.state {
                LiveState::Connected { .. } => {
                    let (cols, rows) = self.term(id).map(|t| (t.view.size.cols as u32, t.view.size.rows as u32)).unwrap_or((100, 30));
                    let h = self.live.get(name).and_then(|l| l.conn.console(id, cols, rows));
                    if let Some(t) = self.term_mut(id) {
                        t.handle = h;
                    }
                }
                LiveState::Connecting => live.pending.push(id),
            }
            return;
        }
        self.connect(name, host);
        if let Some(l) = self.live.get_mut(name) {
            l.pending.push(id);
        }
    }

    fn term_tab_ui(&mut self, i: usize, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = palette();
        let font = host.editor_font_size();
        let name = self.terms[i].host.clone();
        let address = self.address(&name);
        let state = match self.live.get(&name).map(|l| &l.state) {
            Some(LiveState::Connected { server, .. }) => format!("connected · {server}"),
            Some(LiveState::Connecting) => "connecting…".into(),
            None => "not connected".into(),
        };
        let mut reconnect = false;
        let mut files = false;
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new(&address).strong());
            ui.label(RichText::new(&state).color(pal.muted));
            if ui.small_button("Files").on_hover_text("The SFTP file manager of this host").clicked() {
                files = true;
            }
        });
        if files {
            self.sftp_open(&name, host);
            return;
        }
        if let Some(why) = self.terms[i].closed.clone() {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new(why).color(pal.danger));
                if ui.button("Reconnect").clicked() {
                    reconnect = true;
                }
            });
        }
        let t = &mut self.terms[i];
        let out = t.view.show(ui, egui::Id::NULL.with(("ssh-term", t.id)), font);
        if t.view.focused {
            host.claim_keyboard();
        }
        if let Some(h) = &t.handle {
            if let Some(s) = out.resized {
                h.send(ConsoleCmd::Resize(s.cols as u32, s.rows as u32));
            }
            if !out.input.is_empty() {
                h.send(ConsoleCmd::Data(out.input));
            }
        }
        if let Some(text) = out.copied {
            ui.ctx().copy_text(text);
        }
        if reconnect {
            let tid = t.id;
            t.closed = None;
            t.view = TermView::new(t.view.size.cols, t.view.size.rows);
            self.attach(&name, tid, host);
        }
    }

    /// No tab uses the host's login any more: log out.
    fn release(&mut self, name: &str) {
        let used = self.terms.iter().any(|t| t.host == name) || self.sftps.iter().any(|t| t.host == name);
        if !used {
            self.disconnect(name);
        }
    }

    // -------------------------------------------------------------- MCP

    fn hosts_json(&mut self, host: &dyn Host) -> J {
        self.reload(host, false);
        let hosts: Vec<J> = self
            .hosts
            .iter()
            .map(|h| {
                let mut v = h.to_public_json();
                if let Some(LiveState::Connected { fingerprint, server }) = self.live.get(&h.name).map(|l| &l.state) {
                    v["connected"] = json!(true);
                    v["server"] = json!(server);
                    v["host_key"] = json!(fingerprint);
                } else {
                    v["connected"] = json!(false);
                }
                v["terminals"] = json!(self.terms.iter().filter(|t| t.host == h.name).map(|t| t.id).collect::<Vec<_>>());
                v["file_managers"] = json!(self.sftps.iter().filter(|t| t.host == h.name).count());
                v
            })
            .collect();
        let mut out = json!({ "hosts": hosts });
        if let Some(why) = blocked(host) {
            out["locked"] = json!(why);
        }
        out
    }

    /// A terminal's screen (for agents).
    fn screen_json(&self, id: u64) -> Option<J> {
        let t = self.term(id)?;
        Some(json!({ "terminal": id, "host": t.host, "screen": t.view.screen_text(), "cursor": t.view.cursor(), "running": t.handle.is_some(), "closed": t.closed }))
    }

    /// Type into a terminal (agents): `\n` is sent as Enter.
    fn type_text(&mut self, id: u64, text: &str) -> Result<(), String> {
        let t = self.term(id).ok_or("no such terminal")?;
        let h = t.handle.as_ref().ok_or("the terminal is not connected")?;
        h.send(ConsoleCmd::Data(text.replace('\n', "\r").into_bytes()));
        Ok(())
    }

    fn later(&mut self, w: Wait, a: &J, default_ms: u64) -> McpReply {
        self.next_token += 1;
        self.waits.insert(self.next_token, w);
        McpReply::Later { token: self.next_token, timeout: Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(default_ms)) }
    }

    fn call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Result<Option<McpReply>, String> {
        if tool.starts_with("ssh_tunnel") {
            self.reload(host, false);
            if tool == "ssh_tunnels_show" {
                let name = a["host"].as_str().ok_or("give host")?;
                if !self.hosts.iter().any(|h| h.name == name) {
                    return Err(format!("no host named {name}"));
                }
                self.tunnel_dlg = Some(tunnels::Dialog { host: name.to_string(), form: None });
                return Ok(Some(McpReply::Done(Ok(json!({ "shown": format!("Tunnels — {name}") })))));
            }
            if let Some(r) = self.tunnel_call(tool, a, host) {
                return r.map(Some);
            }
        }
        let s = |k: &str| a[k].as_str().ok_or(format!("give {k}"));
        Ok(Some(match tool {
            "ssh_state" | "ssh_hosts" => McpReply::Done(Ok(self.hosts_json(host))),
            "ssh_show" => {
                host.show_tool_window(ID);
                McpReply::Done(Ok(json!({ "shown": ID })))
            }
            "ssh_host_set" => {
                self.reload(host, false);
                if let Some(why) = blocked(host) {
                    return Err(why.into());
                }
                let name = s("name")?.to_string();
                let old = a["rename"].as_str().unwrap_or(&name).to_string();
                let mut h = self.hosts.iter().find(|h| h.name == old).cloned().unwrap_or_default();
                h.name = name;
                h.host = s("host")?.to_string();
                h.user = s("user")?.to_string();
                if let Some(p) = a["port"].as_u64() {
                    h.port = p as u16;
                }
                if let Some(f) = a["folder"].as_str() {
                    h.folder = f.to_string();
                }
                if let Some(e) = a["env"].as_str() {
                    h.env = e.to_string();
                }
                match a["auth"].as_str() {
                    Some("key") => h.auth = AuthKind::Key(a["key"].as_str().unwrap_or("~/.ssh/id_ed25519").to_string()),
                    Some("password") => h.auth = AuthKind::Password,
                    Some("agent") => h.auth = AuthKind::Agent,
                    _ => {}
                }
                let exists = self.hosts.iter().any(|x| x.name == old);
                self.put_host(h.clone(), exists.then_some(old.as_str()), host)?;
                McpReply::Done(Ok(json!({ "saved": h.to_public_json() })))
            }
            "ssh_terminal_open" => {
                let name = s("host")?;
                let id = self.open_terminal(name, host).ok_or_else(|| format!("no Remote Host named {name}"))?;
                host.show_tool_window(ID);
                self.later(Wait::Screen { id, want: String::new(), since: Instant::now(), min: Duration::from_millis(300) }, a, 30_000)
            }
            "ssh_terminal_read" => {
                let id = a["terminal"].as_u64().ok_or("give terminal (an id from ssh_hosts or ssh_terminal_open)")?;
                McpReply::Done(self.screen_json(id).ok_or_else(|| "no such terminal".to_string()))
            }
            "ssh_terminal_type" => {
                let id = a["terminal"].as_u64().ok_or("give terminal")?;
                self.type_text(id, s("text")?)?;
                let want = a["wait_for"].as_str().unwrap_or("").to_string();
                let min = Duration::from_millis(a["wait_ms"].as_u64().unwrap_or(1500));
                self.later(Wait::Screen { id, want, since: Instant::now(), min }, a, 30_000)
            }
            "ssh_sftp_show" => {
                let name = s("host")?;
                let id = self.sftp_open(name, host).ok_or_else(|| format!("no Remote Host named {name}"))?;
                host.show_tool_window(ID);
                let local = a["local"].as_str().map(|l| self.local_path(l, host));
                let select = a["select"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
                self.sftp_goto(id, a["path"].as_str(), local, select, host);
                McpReply::Done(Ok(json!({ "shown": name, "tab": id })))
            }
            "ssh_sftp_list" | "ssh_sftp_open" | "ssh_sftp_download" | "ssh_sftp_upload" => {
                let name = s("host")?.to_string();
                self.reload(host, false);
                if !self.hosts.iter().any(|h| h.name == name) {
                    return Err(format!("no Remote Host named {name}"));
                }
                let (id, default) = match tool {
                    "ssh_sftp_list" => {
                        let path = a["path"].as_str().unwrap_or(".").to_string();
                        (self.sftp_tool(&name, false, |req| crate::ssh::FsCmd::List { req, path }, host), 60_000)
                    }
                    "ssh_sftp_open" => {
                        let path = s("path")?.to_string();
                        (self.sftp_tool(&name, true, |req| crate::ssh::FsCmd::Read { req, path }, host), 60_000)
                    }
                    "ssh_sftp_download" => {
                        let local = self.local_path(s("local")?, host);
                        // Into a folder that is not there yet (downloads/…).
                        if let Some(dir) = local.parent() {
                            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                        }
                        (self.sftp_tool_transfer(&name, false, local, s("remote")?.to_string(), host), 600_000)
                    }
                    _ => {
                        let local = self.local_path(s("local")?, host);
                        if !local.exists() {
                            return Err(format!("{} does not exist", local.display()));
                        }
                        (self.sftp_tool_transfer(&name, true, local, s("remote")?.to_string(), host), 600_000)
                    }
                };
                self.later(Wait::Sftp { id }, a, default)
            }
            _ => return Ok(None),
        }))
    }

    /// A path an agent gave: relative ones are in the project.
    fn local_path(&self, p: &str, host: &dyn Host) -> PathBuf {
        let p = crate::ssh::expand_home(p);
        match host.project_root() {
            Some(root) if p.is_relative() => root.join(p),
            _ => p,
        }
    }
}

impl Module for Ssh {
    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "Remote Hosts: the project's SSH servers by folder (kept encrypted), terminals on them and an SFTP file manager whose files open in the editor and upload on save."
    }

    fn commands(&self) -> Vec<Command> {
        vec![Command::new("ssh_show", json!({}), "Remote Hosts").icon(Icon::Server).menu(Menu::View)]
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![ToolWindow { id: ID, side: Side::Left, icon: Icon::Server, tip: TIP.into(), order: 30 }]
    }

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.nav_window(ui, host);
    }

    fn tool_window_opened(&mut self, _id: &str, host: &mut dyn Host) {
        // No project: a quick session (a scratch folder), as Database does.
        host.start_quick_session();
    }

    fn tab_title(&self, tab: TabId) -> Option<String> {
        if let Some(t) = self.terms.iter().find(|t| t.tab == tab) {
            return Some(t.view.title.clone().filter(|x| !x.trim().is_empty()).unwrap_or_else(|| t.host.clone()));
        }
        self.sftps.iter().find(|t| t.tab == tab).map(|t| format!("SFTP: {}", t.host))
    }

    fn tab_ui(&mut self, tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> bool {
        if let Some(i) = self.terms.iter().position(|t| t.tab == tab) {
            self.term_tab_ui(i, ui, host);
            return true;
        }
        if let Some(i) = self.sftps.iter().position(|t| t.tab == tab) {
            self.sftp_tab_ui(i, ui, host);
            return true;
        }
        false
    }

    fn tab_takes_keys(&self, tab: TabId) -> bool {
        self.sftps.iter().any(|t| t.tab == tab)
    }

    fn tab_closed(&mut self, tab: TabId, _host: &mut dyn Host) {
        if let Some(i) = self.terms.iter().position(|t| t.tab == tab) {
            let t = self.terms.remove(i);
            if let Some(h) = &t.handle {
                h.send(ConsoleCmd::Close);
            }
            self.release(&t.host);
        }
        if let Some(i) = self.sftps.iter().position(|t| t.tab == tab) {
            let t = self.sftps.remove(i);
            self.release(&t.host);
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.nav_dialogs(ctx, host);
        self.tunnels_dialog(ctx, host);
        self.sftp_conflict_dialog(ctx, host);
    }

    fn on_event(&mut self, event: &Event, host: &mut dyn Host) {
        match event {
            Event::FileSaved(p) => self.sftp_saved(p, host),
            Event::ProjectOpened(_) => self.reload(host, true),
            _ => {}
        }
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.reload(host, false);
        self.poll_logins(host);
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let t = |name, risk, description, params| McpTool { screen: false, name, group: "ssh", description, params, risk };
        let obj = |props: J, req: &[&str]| json!({ "type": "object", "properties": props, "required": req });
        vec![
            t("ssh_state", Risk::Read, "The Remote Hosts module: the open project's hosts (as ssh_hosts), or why they are locked.", obj(json!({}), &[])),
            t("ssh_show", Risk::Read, "Show the Remote Hosts window (the hosts by folder) to the user.", obj(json!({}), &[])).on_screen(),
            t("ssh_hosts", Risk::Read,
              "The open project's Remote Hosts (SSH): name, address, user, login method, folder, environment (prod is marked), whether it is connected (with the server's version and host key) and its open terminals' ids. Secrets are never returned.",
              obj(json!({}), &[])),
            t("ssh_host_set", Risk::Edit,
              "Add or change a Remote Host of the open project. auth = key (with key = the private key file, e.g. ~/.ssh/id_ed25519) | agent | password. Passwords are not accepted here: the user types them in the window (kept in the encrypted settings). rename = the host's current name when renaming.",
              obj(json!({ "name": { "type": "string" }, "host": { "type": "string" }, "port": { "type": "integer" }, "user": { "type": "string" },
                          "auth": { "type": "string", "enum": ["key", "agent", "password"] }, "key": { "type": "string" }, "folder": { "type": "string" },
                          "env": { "type": "string" }, "rename": { "type": "string" } }), &["name", "host", "user"])),
            t("ssh_terminal_open", Risk::Run,
              "Open a terminal on a Remote Host in the window (logging in first; an unknown host key or a missing password is asked of the user in the window). Waits until the terminal shows its first output (or timeout_ms) and returns its id and screen.",
              obj(json!({ "host": { "type": "string" }, "timeout_ms": { "type": "integer", "description": "default 30000" } }), &["host"])).on_screen(),
            t("ssh_terminal_read", Risk::Read, "The screen of an SSH terminal (text, cursor position, whether it is still connected).", obj(json!({ "terminal": { "type": "integer" } }), &["terminal"])),
            t("ssh_terminal_type", Risk::Run,
              "Type into an SSH terminal (a newline is Enter) — it runs on the server. wait_ms (default 1500) lets the output come; wait_for = text to wait for on the screen instead (up to timeout_ms). Returns the screen.",
              obj(json!({ "terminal": { "type": "integer" }, "text": { "type": "string" }, "wait_ms": { "type": "integer" }, "wait_for": { "type": "string" },
                          "timeout_ms": { "type": "integer", "description": "default 30000" } }), &["terminal", "text"])),
            t("ssh_sftp_show", Risk::Read,
              "Show a Remote Host's SFTP file manager to the user (a tab: this computer | the server, transfers), logging in first. path = the server folder to show, local = this computer's folder, select = names to select in the server folder (to point the user at them).",
              obj(json!({ "host": { "type": "string" }, "path": { "type": "string" }, "local": { "type": "string" }, "select": { "type": "array", "items": { "type": "string" } } }), &["host"])).on_screen(),
            t("ssh_sftp_list", Risk::Read,
              "List a folder on a Remote Host over SFTP (logging in first): name, dir, size, modified (UTC), mode. path defaults to the login's home folder.",
              obj(json!({ "host": { "type": "string" }, "path": { "type": "string" }, "timeout_ms": { "type": "integer" } }), &["host"])),
            t("ssh_sftp_open", Risk::Read,
              "Open a file of a Remote Host in the editor (a local copy; saving the tab — or edit_file / replace_in_file on local_copy — uploads it back to the server).",
              obj(json!({ "host": { "type": "string" }, "path": { "type": "string" }, "timeout_ms": { "type": "integer" } }), &["host", "path"])).on_screen(),
            t("ssh_sftp_download", Risk::Edit,
              "Download a file from a Remote Host to this computer (local = the file to write; relative paths are in the project).",
              obj(json!({ "host": { "type": "string" }, "remote": { "type": "string" }, "local": { "type": "string" }, "timeout_ms": { "type": "integer", "description": "default 600000" } }), &["host", "remote", "local"])),
            t("ssh_sftp_upload", Risk::Run,
              "Upload a file or a folder (with everything in it) from this computer to a Remote Host — it changes the server.",
              obj(json!({ "host": { "type": "string" }, "local": { "type": "string" }, "remote": { "type": "string" }, "timeout_ms": { "type": "integer", "description": "default 600000" } }), &["host", "local", "remote"])),
            t("ssh_tunnels", Risk::Read,
              "The tunnels (port forwards) of the Remote Hosts, or of one `host`: each with its index, kind (local = ssh -L, dynamic = ssh -D SOCKS proxy, remote = ssh -R), `forward` as OpenSSH writes it, whether it starts with the connection (auto), and its state: stopped | starting | listening (listening_on: the address, with the port chosen) | failed (error).",
              obj(json!({ "host": { "type": "string" } }), &[])),
            t("ssh_tunnel_set", Risk::Edit,
              "Add a tunnel to a Remote Host (or change tunnel `index`): kind local (a port here reaches to_host:to_port as the server sees it — a database behind a bastion), dynamic (a SOCKS proxy here) or remote (listen_port on the server reaches to_host:to_port here). listen_port 0 / omitted = any free port. bind = the listen address (default 127.0.0.1 here, localhost on the server). auto = start with each connection. Saved with the host (encrypted settings).",
              obj(json!({ "host": { "type": "string" }, "index": { "type": "integer" }, "kind": { "type": "string", "enum": ["local", "dynamic", "remote"] },
                          "listen_port": { "type": "integer" }, "bind": { "type": "string" }, "to_host": { "type": "string" }, "to_port": { "type": "integer" }, "auto": { "type": "boolean" } }), &["host", "kind"])),
            t("ssh_tunnel_start", Risk::Run,
              "Start a tunnel of a Remote Host (logging in first when needed: an unknown host key or a missing password is asked of the user in the window — then `waiting` says so). Waits until it listens and returns listening_on, or why it failed.",
              obj(json!({ "host": { "type": "string" }, "index": { "type": "integer" }, "timeout_ms": { "type": "integer", "description": "default 30000" } }), &["host", "index"])),
            t("ssh_tunnel_stop", Risk::Edit, "Stop a tunnel (the connection stays).", obj(json!({ "host": { "type": "string" }, "index": { "type": "integer" } }), &["host", "index"])),
            t("ssh_tunnel_remove", Risk::Edit, "Remove a tunnel from a Remote Host (stopped first); the ones after it move up one index.", obj(json!({ "host": { "type": "string" }, "index": { "type": "integer" } }), &["host", "index"])),
            t("ssh_tunnels_show", Risk::Read, "Show a host's Tunnels dialog to the user (the list with Start / Stop, Add / Edit).", obj(json!({ "host": { "type": "string" } }), &["host"])).on_screen(),
        ]
    }

    fn services(&self) -> Vec<&'static str> {
        vec!["ssh-hosts"]
    }

    fn serve(&mut self, call: &str, args: &J, host: &mut dyn Host) -> Option<Result<J, String>> {
        self.serve_hosts(call, args, host)
    }

    fn mcp_call(&mut self, tool: &str, args: &J, host: &mut dyn Host) -> Option<McpReply> {
        match self.call(tool, args, host) {
            Ok(r) => r,
            Err(e) => Some(McpReply::Done(Err(e))),
        }
    }

    fn mcp_wait(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        let r = match self.waits.get(&token)? {
            Wait::Sftp { id } => self.files.replies.remove(id),
            Wait::Tunnel { host, index } => self.tunnel_wait(host, *index),
            Wait::Screen { id, want, since, min } => match self.screen_json(*id) {
                None => Some(Err("the terminal was closed".into())),
                Some(mut v) => {
                    let host = v["host"].as_str().unwrap_or("").to_string();
                    if let Some(w) = self.waiting_for_user(&host) {
                        v["waiting"] = json!(w);
                        Some(Ok(v))
                    } else {
                        let screen = v["screen"].as_str().unwrap_or("");
                        let ready = if want.is_empty() { since.elapsed() >= *min && (!screen.trim().is_empty() || v["closed"].is_string()) } else { screen.contains(want.as_str()) || v["closed"].is_string() };
                        ready.then_some(Ok(v))
                    }
                }
            },
        };
        if r.is_some() {
            self.waits.remove(&token);
        }
        r
    }

    fn probe(&mut self, query: &str, args: &J, host: &mut dyn Host) -> Option<J> {
        let active = host.active_tab();
        match query {
            // The active terminal tab's screen.
            "screen" => Some(self.terms.iter().find(|t| Some(t.tab) == active).map(|t| json!(t.view.screen_text())).unwrap_or(J::Null)),
            "connected" => Some(json!(self.connected(args["host"].as_str().unwrap_or("")))),
            // The active file manager: its folders, their names, the transfers.
            "sftp" => Some(self.sftps.iter().find(|t| Some(t.tab) == active).map(sftp::SftpTab::state_json).unwrap_or(J::Null)),
            _ => None,
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
