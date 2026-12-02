//! Tunnels of the Remote Hosts: port forwards on a host's login — local
//! (`ssh -L`), dynamic (`ssh -D`, a SOCKS proxy) and remote (`ssh -R`).
//!
//! * Each host keeps its tunnels with its other settings (encrypted,
//!   `ssh_hosts`); `~/.ssh/config`'s LocalForward / DynamicForward /
//!   RemoteForward are imported with the host.
//! * Starting one logs in first when needed (asking the host key or the
//!   password as any login does); it is queued until the login is up.
//!   Tunnels marked `auto` start with every login of their host.
//! * The window: the host's right-click ▸ Tunnels… lists them with their
//!   state (listening on …, failed: why) and Start / Stop; Add / Edit is a
//!   form (dialog.rs).
//! * Other modules ask for a login over the `ssh-hosts` service
//!   ([`crate::module::services::ssh`]): the db module opens its own local
//!   forward with it for a connection "through SSH host X".

use super::{Live, LiveState, Ssh, Wait};
use crate::dialog::{self, Outcome, Role, Size};
use crate::module::{Host, McpReply};
use crate::ssh::{Tunnel, TunnelKind};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};

/// Where a tunnel is.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Status {
    /// Asked for (the login may still be on its way).
    Starting,
    /// Listening on this address.
    Up(String),
    Failed(String),
}

pub(super) struct State {
    /// The login's id for it.
    pub id: u64,
    pub status: Status,
}

/// The Tunnels dialog of a host, and its form when adding / editing one.
pub(super) struct Dialog {
    pub host: String,
    pub form: Option<Form>,
}

pub(super) struct Form {
    /// The tunnel being edited (None: a new one).
    pub index: Option<usize>,
    pub kind: TunnelKind,
    pub listen_port: String,
    pub to_host: String,
    pub to_port: String,
    pub auto: bool,
    /// The first field has had the focus (given once, when the form opens).
    pub focused: bool,
}

impl Form {
    fn of(t: Option<(usize, &Tunnel)>) -> Form {
        match t {
            Some((i, t)) => Form { index: Some(i), kind: t.kind, listen_port: if t.listen_port == 0 { String::new() } else { t.listen_port.to_string() }, to_host: t.to_host.clone(), to_port: if t.to_port == 0 { String::new() } else { t.to_port.to_string() }, auto: t.auto, focused: false },
            None => Form { index: None, kind: TunnelKind::Local, listen_port: String::new(), to_host: String::new(), to_port: String::new(), auto: false, focused: false },
        }
    }

    /// The tunnel, or the first field that is wrong: (field, why).
    fn tunnel(&self) -> Result<Tunnel, (&'static str, String)> {
        let port = |s: &str, field: &'static str, required: bool| -> Result<u16, (&'static str, String)> {
            let s = s.trim();
            if s.is_empty() {
                return if required { Err((field, "a port is needed".into())) } else { Ok(0) };
            }
            s.parse::<u16>().ok().filter(|p| *p > 0).ok_or((field, "a port is a number from 1 to 65535".into()))
        };
        let listen_port = port(&self.listen_port, "listen", self.kind == TunnelKind::Dynamic)?;
        let (to_host, to_port) = if self.kind == TunnelKind::Dynamic {
            (String::new(), 0)
        } else {
            if self.to_host.trim().is_empty() {
                return Err(("to_host", "the host to forward to is needed".into()));
            }
            (self.to_host.trim().to_string(), port(&self.to_port, "to_port", true)?)
        };
        Ok(Tunnel { kind: self.kind, bind: String::new(), listen_port, to_host, to_port, auto: self.auto })
    }
}

impl Ssh {
    fn tunnel_of(&self, name: &str, index: usize) -> Result<Tunnel, String> {
        let h = self.hosts.iter().find(|h| h.name == name).ok_or_else(|| format!("no host named {name}"))?;
        h.tunnels.get(index).cloned().ok_or_else(|| format!("{name} has no tunnel {index} (it has {})", h.tunnels.len()))
    }

    /// Start a tunnel: now on the login, or once it is up (logging in first).
    pub(super) fn tunnel_start(&mut self, name: &str, index: usize, host: &mut dyn Host) -> Result<(), String> {
        let t = self.tunnel_of(name, index)?;
        let id = self.next_id();
        self.tunnels.insert((name.to_string(), index), State { id, status: Status::Starting });
        match self.live.get(name) {
            Some(Live { conn, state: LiveState::Connected { .. }, .. }) => {
                let _ = conn.forward(id, &t);
            }
            _ => {
                let q = self.tunnel_queue.entry(name.to_string()).or_default();
                if !q.contains(&index) {
                    q.push(index);
                }
                self.connect(name, host);
            }
        }
        Ok(())
    }

    pub(super) fn tunnel_stop(&mut self, name: &str, index: usize) {
        if let Some(st) = self.tunnels.remove(&(name.to_string(), index))
            && let Some(l) = self.live.get(name)
        {
            l.conn.unforward(st.id);
        }
        if let Some(q) = self.tunnel_queue.get_mut(name) {
            q.retain(|i| *i != index);
        }
    }

    /// The login of `name` is up: its queued tunnels, and those that start with it.
    pub(super) fn tunnels_connected(&mut self, name: &str, host: &mut dyn Host) {
        let mut want = self.tunnel_queue.remove(name).unwrap_or_default();
        if let Some(h) = self.hosts.iter().find(|h| h.name == name) {
            for (i, t) in h.tunnels.iter().enumerate() {
                if t.auto && !want.contains(&i) && !self.tunnels.contains_key(&(name.to_string(), i)) {
                    want.push(i);
                }
            }
        }
        for i in want {
            let _ = self.tunnel_start(name, i, host);
        }
    }

    /// The login of `name` is gone (or never came up: `why`): its tunnels stop.
    pub(super) fn tunnels_down(&mut self, name: &str, why: Option<&str>) {
        let queued = self.tunnel_queue.remove(name).unwrap_or_default();
        for ((h, i), st) in self.tunnels.iter_mut() {
            if h == name {
                st.status = match why {
                    Some(w) if queued.contains(i) || st.status == Status::Starting => Status::Failed(w.to_string()),
                    _ => Status::Failed("disconnected".into()),
                };
            }
        }
    }

    /// What a login says about a tunnel.
    pub(super) fn tunnel_event(&mut self, id: u64, result: Result<String, String>, host: &mut dyn Host) {
        if let Some(((name, _), st)) = self.tunnels.iter_mut().find(|(_, s)| s.id == id) {
            match &result {
                Ok(at) => host.set_status(&format!("{name}: tunnel listening on {at}")),
                Err(e) => host.set_status(&format!("{name}: tunnel failed — {e}")),
            }
            st.status = match result {
                Ok(at) => Status::Up(at),
                Err(e) => Status::Failed(e),
            };
        }
    }

    /// A tunnel was removed: the ones after it move up one.
    fn tunnel_removed(&mut self, name: &str, index: usize) {
        self.tunnel_stop(name, index);
        let moved: Vec<((String, usize), State)> = self.tunnels.extract_if(|(h, i), _| h == name && *i > index).collect();
        for ((h, i), st) in moved {
            self.tunnels.insert((h, i - 1), st);
        }
    }

    pub(super) fn tunnels_json(&self, only: Option<&str>) -> J {
        let hosts: Vec<J> = self
            .hosts
            .iter()
            .filter(|h| only.is_none_or(|o| o == h.name))
            .map(|h| {
                let list: Vec<J> = h
                    .tunnels
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let mut v = t.to_json();
                        v["index"] = json!(i);
                        v["forward"] = json!(t.describe());
                        let st = self.tunnels.get(&(h.name.clone(), i));
                        v["state"] = json!(match st.map(|s| &s.status) {
                            None => "stopped",
                            Some(Status::Starting) => "starting",
                            Some(Status::Up(_)) => "listening",
                            Some(Status::Failed(_)) => "failed",
                        });
                        match st.map(|s| &s.status) {
                            Some(Status::Up(at)) => v["listening_on"] = json!(at),
                            Some(Status::Failed(e)) => v["error"] = json!(e),
                            _ => {}
                        }
                        v
                    })
                    .collect();
                json!({ "host": h.name, "connected": self.connected(&h.name), "tunnels": list })
            })
            .collect();
        json!({ "hosts": hosts })
    }

    /// The MCP tools of tunnels (`None`: not one of them).
    pub(super) fn tunnel_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<Result<McpReply, String>> {
        let name = || a["host"].as_str().map(str::to_string).ok_or_else(|| "give host".to_string());
        let index = || a["index"].as_u64().map(|i| i as usize).ok_or_else(|| "give index (from ssh_tunnels)".to_string());
        Some((|| -> Result<McpReply, String> {
            Ok(match tool {
                "ssh_tunnels" => McpReply::Done(Ok(self.tunnels_json(a["host"].as_str()))),
                "ssh_tunnel_set" => {
                    if let Some(why) = super::blocked(host) {
                        return Err(why.into());
                    }
                    let name = name()?;
                    let mut t = Tunnel::from_json(a).ok_or_else(|| {
                        let kind = a["kind"].as_str().unwrap_or("local");
                        if crate::ssh::TunnelKind::parse(kind).is_none() { format!("kind: local, dynamic or remote (not {kind})") } else { "to_host and to_port are needed (not for dynamic)".to_string() }
                    })?;
                    if let Some(b) = a["bind"].as_str() {
                        t.bind = b.to_string();
                    }
                    let h = self.hosts.iter_mut().find(|h| h.name == name).ok_or_else(|| format!("no host named {name}"))?;
                    let at = match a["index"].as_u64().map(|i| i as usize) {
                        Some(i) if i < h.tunnels.len() => {
                            h.tunnels[i] = t;
                            i
                        }
                        Some(i) => return Err(format!("{name} has no tunnel {i}")),
                        None => {
                            h.tunnels.push(t);
                            h.tunnels.len() - 1
                        }
                    };
                    self.save(host)?;
                    McpReply::Done(Ok(json!({ "host": name, "index": at, "tunnels": self.tunnels_json(Some(&name))["hosts"][0]["tunnels"] })))
                }
                "ssh_tunnel_remove" => {
                    let (name, i) = (name()?, index()?);
                    self.tunnel_of(&name, i)?;
                    self.tunnel_removed(&name, i);
                    if let Some(h) = self.hosts.iter_mut().find(|h| h.name == name) {
                        h.tunnels.remove(i);
                    }
                    self.save(host)?;
                    McpReply::Done(Ok(self.tunnels_json(Some(&name))))
                }
                "ssh_tunnel_start" => {
                    let (name, i) = (name()?, index()?);
                    self.tunnel_start(&name, i, host)?;
                    self.later(Wait::Tunnel { host: name, index: i }, a, 30_000)
                }
                "ssh_tunnel_stop" => {
                    let (name, i) = (name()?, index()?);
                    self.tunnel_of(&name, i)?;
                    self.tunnel_stop(&name, i);
                    McpReply::Done(Ok(self.tunnels_json(Some(&name))))
                }
                _ => return Err(String::new()),
            })
        })())
        .filter(|r| r.as_ref().err().is_none_or(|e| !e.is_empty()))
    }

    /// ssh_tunnel_start's answer: listening, failed, or the user is asked something.
    pub(super) fn tunnel_wait(&self, name: &str, index: usize) -> Option<Result<J, String>> {
        let v = || self.tunnels_json(Some(name))["hosts"][0]["tunnels"][index].clone();
        match self.tunnels.get(&(name.to_string(), index)).map(|s| &s.status) {
            Some(Status::Up(_)) => Some(Ok(v())),
            Some(Status::Failed(e)) => Some(Err(format!("the tunnel did not open: {e}"))),
            None => Some(Err("the tunnel was stopped".into())),
            Some(Status::Starting) => self.waiting_for_user(name).map(|w| {
                let mut x = v();
                x["waiting"] = json!(w);
                Ok(x)
            }),
        }
    }

    /// The `ssh-hosts` service: a host's login for another module (the db
    /// module's connections through SSH). In-process only: never shown.
    pub(super) fn serve_hosts(&mut self, call: &str, args: &J, host: &mut dyn Host) -> Option<Result<J, String>> {
        self.reload(host, false);
        match call {
            "ssh-hosts.target" => Some((|| {
                if let Some(why) = super::blocked(host) {
                    return Err(why.to_string());
                }
                let name = args["name"].as_str().ok_or("give name")?;
                if !self.hosts.iter().any(|h| h.name == name) {
                    return Err(format!("no Remote Host named {name} in this project (Remote Hosts window)"));
                }
                let t = self.target(name).ok_or_else(|| format!("{name} logs in with a password that is not saved — connect once from the Remote Hosts window"))?;
                Ok(t.to_json())
            })()),
            "ssh-hosts.names" => Some(Ok(json!(self.hosts.iter().map(|h| h.name.clone()).collect::<Vec<_>>()))),
            _ => None,
        }
    }

    // -------------------------------------------------------- dialogs

    /// The host's Tunnels dialog, and its form.
    pub(super) fn tunnels_dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        // A login question (the host key, a password) comes first: one dialog
        // at a time — the tunnels come back once it is answered.
        if self.hostkey.is_some() || self.secret.is_some() {
            return;
        }
        let Some(d) = self.tunnel_dlg.take() else { return };
        if d.form.is_some() {
            self.tunnel_dlg = Some(self.tunnel_form_dialog(ctx, d, host));
            return;
        }
        let pal = palette();
        let Some(h) = self.hosts.iter().find(|h| h.name == d.host).cloned() else { return };
        let mut act: Option<(usize, &'static str)> = None;
        let mut add = false;
        let out = dialog::show(
            ctx,
            "ssh-tunnels",
            &format!("Tunnels — {}", h.name),
            Size::Medium,
            &[("Close", Role::Primary)],
            &[true],
            |ui| {
                if ui.button("Add Tunnel…").clicked() {
                    add = true;
                }
            },
            |ui| {
                if h.tunnels.is_empty() {
                    ui.label(RichText::new("No tunnels yet. A local tunnel (-L) makes a port here reach a host behind the server — a database, a web console; dynamic (-D) is a SOCKS proxy; remote (-R) lets the server reach a port of this computer.").color(pal.muted));
                    return;
                }
                // One row per tunnel: its forward and state on the left (the
                // rest of the width, cut with … when long), the buttons right.
                for (i, t) in h.tunnels.iter().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    let st = self.tunnels.get(&(h.name.clone(), i)).map(|s| &s.status);
                    let running = matches!(st, Some(Status::Up(_) | Status::Starting));
                    let (text, color) = match st {
                        None => ("stopped".to_string(), pal.muted),
                        Some(Status::Starting) => ("starting…".to_string(), pal.muted),
                        Some(Status::Up(at)) => (format!("listening on {at}"), pal.ok),
                        Some(Status::Failed(e)) => (format!("failed: {e}"), pal.danger),
                    };
                    let w = ui.available_width();
                    ui.allocate_ui_with_layout(egui::vec2(w, 40.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(RichText::new("Remove").color(pal.danger)).clicked() {
                            act = Some((i, "remove"));
                        }
                        if ui.button("Edit…").clicked() {
                            act = Some((i, "edit"));
                        }
                        if ui.button(if running { "Stop" } else { "Start" }).clicked() {
                            act = Some((i, if running { "stop" } else { "start" }));
                        }
                        ui.add_space(8.0);
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.add(egui::Label::new(RichText::new(t.describe()).monospace()).truncate());
                            ui.add(egui::Label::new(RichText::new(text).small().color(color)).truncate());
                        });
                    });
                }
            },
        );
        match act {
            Some((i, "start")) => {
                if let Err(e) = self.tunnel_start(&h.name, i, host) {
                    host.set_status(&e);
                }
            }
            Some((i, "stop")) => self.tunnel_stop(&h.name, i),
            Some((_, "edit")) => {}
            Some((i, _)) => {
                self.tunnel_removed(&h.name, i);
                if let Some(x) = self.hosts.iter_mut().find(|x| x.name == h.name) {
                    x.tunnels.remove(i);
                }
                Self::report(self.save(host), host);
            }
            None => {}
        }
        // The next frame: the form (Add / Edit), the list again, or closed.
        let form = match act {
            Some((i, "edit")) => h.tunnels.get(i).map(|t| Form::of(Some((i, t)))),
            _ if add => Some(Form::of(None)),
            _ => None,
        };
        self.tunnel_dlg = match (form, out) {
            (Some(f), _) => Some(Dialog { host: d.host, form: Some(f) }),
            (None, Outcome::None) => Some(d),
            (None, _) => None,
        };
    }

    /// The Add / Edit form; the dialog's next state (the list after Save or Cancel).
    fn tunnel_form_dialog(&mut self, ctx: &egui::Context, mut d: Dialog, host: &mut dyn Host) -> Dialog {
        let Some(f) = d.form.as_mut() else { return d };
        let checked = f.tunnel();
        let err = |field: &str| checked.as_ref().err().filter(|(x, _)| *x == field).map(|(_, why)| why.clone());
        let title = if f.index.is_some() { "Edit Tunnel" } else { "New Tunnel" };
        // Enter in a field saves (egui takes the key: seen as the field losing focus).
        let mut enter = false;
        let out = dialog::show(ctx, "ssh-tunnel", title, Size::Medium, &[("Cancel", Role::Normal), ("Save", Role::Primary)], &[true, checked.is_ok()], |_| {}, |ui| {
            dialog::form(ui, "ssh-tunnel", |form| {
                form.row("Kind", |ui, w| {
                    egui::ComboBox::from_id_salt("ssh-tunnel-kind")
                        .selected_text(kind_label(f.kind))
                        .width(w)
                        .show_ui(ui, |ui| {
                            for k in [TunnelKind::Local, TunnelKind::Dynamic, TunnelKind::Remote] {
                                ui.selectable_value(&mut f.kind, k, kind_label(k));
                            }
                        });
                });
                let (listen_label, listen_hint) = match f.kind {
                    TunnelKind::Remote => ("Port on the server", "e.g. 8080 (empty: any)"),
                    TunnelKind::Dynamic => ("SOCKS port here", "e.g. 1080"),
                    TunnelKind::Local => ("Port here", "e.g. 5433 (empty: any free port)"),
                };
                let mut fields = vec![form.text(listen_label, &mut f.listen_port, listen_hint, err("listen").as_deref())];
                if !f.focused {
                    // The first field has the focus when the form opens.
                    fields[0].request_focus();
                    f.focused = true;
                }
                if f.kind != TunnelKind::Dynamic {
                    let (h, p) = if f.kind == TunnelKind::Remote { ("To host (here)", "localhost") } else { ("To host (from the server)", "db.internal or 10.0.0.7") };
                    fields.push(form.text(h, &mut f.to_host, p, err("to_host").as_deref()));
                    fields.push(form.text("To port", &mut f.to_port, "e.g. 5432", err("to_port").as_deref()));
                }
                enter = fields.iter().any(|r| r.lost_focus()) && form_ui_enter(&fields);
                form.check_note(&mut f.auto, "Start with the connection", "opened each time this host connects");
            });
        });
        let out = if enter && checked.is_ok() { Outcome::Clicked(1) } else { out };
        match out {
            Outcome::Clicked(1) => {
                if let Ok(t) = f.tunnel() {
                    let index = f.index;
                    if let Some(h) = self.hosts.iter_mut().find(|h| h.name == d.host) {
                        match index {
                            Some(i) if i < h.tunnels.len() => h.tunnels[i] = t,
                            _ => h.tunnels.push(t),
                        }
                    }
                    Self::report(self.save(host), host);
                    // A running tunnel that changed starts over with its new settings.
                    if let Some(i) = index
                        && self.tunnels.contains_key(&(d.host.clone(), i))
                    {
                        self.tunnel_stop(&d.host, i);
                        let _ = self.tunnel_start(&d.host, i, host);
                    }
                    d.form = None;
                }
                d
            }
            Outcome::Clicked(_) | Outcome::Closed => Dialog { host: d.host, form: None },
            Outcome::None => d,
        }
    }
}

/// Enter was the key that ended the edit (not Tab or a click elsewhere).
fn form_ui_enter(fields: &[egui::Response]) -> bool {
    fields.first().is_some_and(|r| r.ctx.input(|i| i.key_pressed(egui::Key::Enter)))
}

fn kind_label(k: TunnelKind) -> &'static str {
    match k {
        TunnelKind::Local => "Local (-L): a port here reaches a host behind the server",
        TunnelKind::Dynamic => "Dynamic (-D): a SOCKS proxy through the server",
        TunnelKind::Remote => "Remote (-R): a port on the server reaches this computer",
    }
}
