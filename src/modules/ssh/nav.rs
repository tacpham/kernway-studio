//! The Remote Hosts navigator (left tool window) and the questions of a
//! login: the host form, the JSON view, folders, the host key, a password.

use super::{FolderFor, HostForm, LiveState, SecretKind, SecretPrompt, Ssh, blocked};
use crate::chrome::{self, Icon};
use crate::dialog::{self, Outcome, Role, Size};
use crate::icons::{self, Glyph};
use crate::module::Host;
use crate::module::nav_tree::{self as nav, Ask, Pic, Row};
use crate::ssh::{AuthKind, Host as RemoteHost, HostKeyIssue};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::Value as J;

const FOLDER_PROMPT: &str = "Folder name (a customer, a project, an environment…):";

/// What the navigator asks for.
enum NavAct {
    Select(String),
    Toggle(String),
    Terminal(String),
    Files(String),
    Connect(String),
    Disconnect(String),
    /// The host form: a host, or a new one (in this folder).
    Edit(Option<String>, String),
    Duplicate(String),
    Move(String, String),
    RenameFolder(String),
    NewFolderFor(String),
    Delete(String),
    Import,
    Json,
    /// The host's Tunnels dialog.
    Tunnels(String),
}

/// A host dragged onto a folder.
#[derive(Clone)]
struct HostDrag(String);

impl Ssh {
    /// The Remote Hosts navigator, like the Database one:
    ///
    /// ```text
    /// ▾ 📁 ABC  (2)                      ← a folder per customer / environment
    ///      ● web-1  prod  deploy@10.0.0.5   [▢ terminal] [📁 files]  (on hover)
    ///      ● db-1   prod  …
    /// ▸ 📁 DEF  (3)
    ///   ● lab  dev  kw@127.0.0.1:2232    ← hosts without a folder
    /// ```
    pub(super) fn nav_window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.reload(host, false);
        let pal = palette();
        let mut acts: Vec<NavAct> = vec![];
        let locked = blocked(host);
        nav::header(ui, Pic::Icon(Icon::Server, pal.accent), "Remote Hosts", |ui| {
            if chrome::icon_button(ui, Icon::Plus, "New Host…", true).clicked() {
                acts.push(NavAct::Edit(None, String::new()));
            }
            if ui.add_enabled(locked.is_none(), egui::Button::new(RichText::new("{ }").monospace()).frame(false)).on_hover_text("Edit the hosts as JSON (saved encrypted)").clicked() {
                acts.push(NavAct::Json);
            }
            if ui.small_button("Import").on_hover_text("Import the hosts of ~/.ssh/config").clicked() {
                acts.push(NavAct::Import);
            }
        });
        if let Some(why) = locked {
            chrome::icon_label(ui, Icon::Lock, pal.muted, RichText::new(why).color(pal.muted));
            return;
        }
        let needle = nav::filter(ui, &mut self.filter, "Filter hosts…");
        if self.hosts.is_empty() {
            ui.label(RichText::new("No hosts yet: + adds one (put it in a folder per customer), Import reads ~/.ssh/config.").color(pal.muted));
        }
        let shown = |h: &RemoteHost| needle.is_empty() || h.name.to_lowercase().contains(&needle) || h.host.to_lowercase().contains(&needle) || h.folder.to_lowercase().contains(&needle);
        let folders = nav::folders(self.hosts.iter().map(|h| h.folder.as_str()));
        let hosts = self.hosts.clone();
        // Dropped on empty space (not on a folder, they take it first): out of its folder.
        let zone = ui.interact(ui.available_rect_before_wrap(), ui.scope_id().with("ssh-nav-drop"), egui::Sense::hover());
        egui::ScrollArea::vertical().id_salt("ssh-nav").auto_shrink([false, false]).show(ui, |ui| {
            for f in &folders {
                let open = !self.collapsed.contains(f);
                let members: Vec<&RemoteHost> = hosts.iter().filter(|h| &h.folder == f && shown(h)).collect();
                if !needle.is_empty() && members.is_empty() {
                    continue;
                }
                let line = Row::folder(0, f, members.len(), open).show(ui);
                if line.resp.clicked() {
                    acts.push(NavAct::Toggle(f.clone()));
                }
                if let Some(d) = nav::drop_target::<HostDrag>(ui, &line, f) {
                    acts.push(NavAct::Move(d.0.clone(), f.clone()));
                }
                line.resp.context_menu(|ui| {
                    if nav::item(ui, Pic::Icon(Icon::Plus, ui.visuals().text_color()), "New Host in This Folder…") {
                        acts.push(NavAct::Edit(None, f.clone()));
                        ui.close();
                    }
                    if nav::plain(ui, "Rename Folder…") {
                        acts.push(NavAct::RenameFolder(f.clone()));
                    }
                    if nav::plain(ui, "Ungroup (hosts to the top level)") {
                        for h in hosts.iter().filter(|h| &h.folder == f) {
                            acts.push(NavAct::Move(h.name.clone(), String::new()));
                        }
                    }
                });
                if open {
                    for h in members {
                        self.host_row(ui, h, 1, &folders, &mut acts);
                    }
                }
            }
            for h in hosts.iter().filter(|h| h.folder.is_empty() && shown(h)) {
                self.host_row(ui, h, 0, &folders, &mut acts);
            }
        });
        if let Some(d) = zone.dnd_release_payload::<HostDrag>() {
            acts.push(NavAct::Move(d.0.clone(), String::new()));
        }
        for a in acts {
            self.nav_apply(a, host);
        }
    }

    /// One host: status, name, environment, address; on hover (or selected) its
    /// two buttons — a terminal (command line) and the file manager.
    fn host_row(&self, ui: &mut egui::Ui, h: &RemoteHost, depth: usize, folders: &[String], acts: &mut Vec<NavAct>) {
        let pal = palette();
        let st = self.live.get(&h.name).map(|l| matches!(l.state, LiveState::Connected { .. }));
        let selected = self.selected.as_deref() == Some(h.name.as_str());
        let dot = match st {
            Some(true) => pal.ok,
            Some(false) => pal.attention,
            None => pal.muted.gamma_multiply(0.5),
        };
        let mut row = Row::new(depth, h.name.as_str()).pic(Pic::Dot(dot)).selected(selected).draggable();
        if !h.env.is_empty() {
            let prod = h.env.eq_ignore_ascii_case("prod") || h.env.eq_ignore_ascii_case("production");
            row = row.tag(RichText::new(&h.env).color(if prod { pal.danger } else { pal.muted }));
        }
        let line = row.tag(RichText::new(h.address()).color(pal.muted)).show(ui);
        if line.resp.clicked() {
            acts.push(NavAct::Select(h.name.clone()));
        }
        if line.resp.double_clicked() {
            acts.push(NavAct::Terminal(h.name.clone()));
        }
        nav::drag_source(&line, || HostDrag(h.name.clone()));
        let fg = ui.visuals().text_color();
        match nav::actions(ui, &line, selected, &[(Pic::Icon(Icon::Terminal, fg), "New Terminal (command line)"), (Pic::Icon(Icon::Folder, fg), "New File Manager (SFTP)")]) {
            Some(0) => acts.push(NavAct::Terminal(h.name.clone())),
            Some(_) => acts.push(NavAct::Files(h.name.clone())),
            None => {}
        }
        line.resp.context_menu(|ui| {
            let fg = ui.visuals().text_color();
            if nav::item(ui, Pic::Icon(Icon::Terminal, fg), "New Terminal (command line)") {
                acts.push(NavAct::Terminal(h.name.clone()));
                ui.close();
            }
            if nav::item(ui, Pic::Icon(Icon::Folder, fg), "New File Manager (SFTP)") {
                acts.push(NavAct::Files(h.name.clone()));
                ui.close();
            }
            ui.separator();
            if st.is_some() {
                if icons::menu_item(ui, Glyph::Disconnected, "Disconnect", true).clicked() {
                    acts.push(NavAct::Disconnect(h.name.clone()));
                    ui.close();
                }
            } else if icons::menu_item(ui, Glyph::Connection, "Connect", true).clicked() {
                acts.push(NavAct::Connect(h.name.clone()));
                ui.close();
            }
            if nav::plain(ui, "Tunnels…") {
                acts.push(NavAct::Tunnels(h.name.clone()));
                ui.close();
            }
            ui.separator();
            if nav::plain(ui, "Edit…") {
                acts.push(NavAct::Edit(Some(h.name.clone()), String::new()));
            }
            if icons::menu_item(ui, Glyph::Copy, "Duplicate", true).clicked() {
                acts.push(NavAct::Duplicate(h.name.clone()));
                ui.close();
            }
            nav::move_menu(ui, folders, &h.folder, |to| {
                acts.push(match to {
                    Some(f) => NavAct::Move(h.name.clone(), f),
                    None => NavAct::NewFolderFor(h.name.clone()),
                })
            });
            ui.separator();
            if nav::plain_colored(ui, "Delete", pal.danger) {
                acts.push(NavAct::Delete(h.name.clone()));
            }
        });
    }

    fn nav_apply(&mut self, a: NavAct, host: &mut dyn Host) {
        match a {
            NavAct::Select(n) => self.selected = Some(n),
            NavAct::Tunnels(n) => self.tunnel_dlg = Some(super::tunnels::Dialog { host: n, form: None }),
            NavAct::Toggle(f) => {
                if !self.collapsed.remove(&f) {
                    self.collapsed.insert(f);
                }
            }
            NavAct::Terminal(n) => {
                self.selected = Some(n.clone());
                self.open_terminal(&n, host);
            }
            NavAct::Files(n) => {
                self.selected = Some(n.clone());
                self.sftp_open(&n, host);
            }
            NavAct::Connect(n) => self.connect(&n, host),
            NavAct::Disconnect(n) => self.disconnect(&n),
            NavAct::Edit(name, folder) => {
                self.edit(name.as_deref());
                if name.is_none()
                    && let Some(f) = &mut self.form
                {
                    f.host.folder = folder;
                }
            }
            NavAct::Duplicate(n) => {
                if let Some(mut h) = self.hosts.iter().find(|h| h.name == n).cloned() {
                    let mut k = 2;
                    while self.hosts.iter().any(|x| x.name == format!("{n} ({k})")) {
                        k += 1;
                    }
                    h.name = format!("{n} ({k})");
                    self.hosts.push(h.clone());
                    let r = self.save(host);
                    Self::report(r, host);
                    self.edit(Some(&h.name));
                }
            }
            NavAct::Move(n, folder) => {
                if let Some(h) = self.hosts.iter_mut().find(|h| h.name == n)
                    && h.folder != folder
                {
                    h.folder = folder;
                    let r = self.save(host);
                    Self::report(r, host);
                }
            }
            NavAct::RenameFolder(f) => self.folder_ask = Some(Ask::new(FolderFor::Rename(f.clone()), "Rename Folder", FOLDER_PROMPT, &f)),
            NavAct::NewFolderFor(n) => self.folder_ask = Some(Ask::new(FolderFor::Host(n), "New Folder", FOLDER_PROMPT, "")),
            NavAct::Delete(n) => {
                self.disconnect(&n);
                self.hosts.retain(|h| h.name != n);
                let r = self.save(host);
                Self::report(r, host);
            }
            NavAct::Import => self.import(host),
            NavAct::Json => {
                let text = serde_json::to_string_pretty(&self.hosts.iter().map(RemoteHost::to_secret_json).collect::<Vec<_>>()).unwrap_or_default();
                self.json_edit = Some((text, None));
            }
        }
    }

    /// The host form: a new host, or `name`.
    fn edit(&mut self, name: Option<&str>) {
        let host = name.and_then(|n| self.hosts.iter().find(|h| h.name == n).cloned()).unwrap_or_else(|| RemoteHost { user: std::env::var("USER").unwrap_or_default(), ..Default::default() });
        let key = match &host.auth {
            AuthKind::Key(k) => k.clone(),
            _ => "~/.ssh/id_ed25519".into(),
        };
        self.form = Some(HostForm {
            orig: name.map(str::to_string),
            port: host.port.to_string(),
            password: host.password.clone().unwrap_or_default(),
            passphrase: host.passphrase.clone().unwrap_or_default(),
            key,
            host,
            error: None,
        });
    }

    /// Import ~/.ssh/config: hosts not there yet.
    fn import(&mut self, host: &mut dyn Host) {
        let path = crate::ssh::expand_home("~/.ssh/config");
        let found = std::fs::read_to_string(&path).map(|t| crate::ssh::parse_ssh_config(&t)).unwrap_or_default();
        let mut n = 0;
        for mut h in found {
            if self.hosts.iter().any(|x| x.name == h.name) {
                continue;
            }
            h.folder = "~/.ssh/config".into();
            self.hosts.push(h);
            n += 1;
        }
        let msg = match (n, self.save(host)) {
            (0, _) => format!("No new hosts in {}", path.display()),
            (n, Ok(())) => format!("Imported {n} host{} from {}", if n == 1 { "" } else { "s" }, path.display()),
            (_, Err(e)) => e,
        };
        host.set_status(&msg);
    }

    // ------------------------------------------------------------ dialogs

    pub(super) fn nav_dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.folder_dialog(ctx, host);
        self.json_dialog(ctx, host);
        self.form_dialog(ctx, host);
        self.hostkey_dialog(ctx, host);
        self.secret_dialog(ctx, host);
    }

    /// Rename a folder / a new folder for a host.
    fn folder_dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some((what, new)) = nav::ask_dialog(ctx, "ssh-folder", &mut self.folder_ask) else { return };
        match what {
            FolderFor::Rename(old) => {
                for h in self.hosts.iter_mut().filter(|h| h.folder == old) {
                    h.folder = new.clone();
                }
                if self.collapsed.remove(&old) {
                    self.collapsed.insert(new);
                }
            }
            FolderFor::Host(name) => {
                if let Some(h) = self.hosts.iter_mut().find(|h| h.name == name) {
                    h.folder = new;
                }
            }
        }
        let r = self.save(host);
        Self::report(r, host);
    }

    /// The hosts as JSON (the other way to configure them, like the Database's).
    fn json_dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some((text, err)) = &mut self.json_edit else { return };
        let pal = palette();
        let out = dialog::show(ctx, "ssh-json", "Remote Hosts (JSON)", Size::Large, &[("Cancel", Role::Normal), ("Apply", Role::Primary)], &[true, true], |_| {}, |ui| {
            ui.label(RichText::new("One object per host: name, folder, env, host, port, user, auth (key | agent | password), key, password, passphrase. Saved encrypted.").small().color(pal.muted));
            if let Some(e) = err.as_ref() {
                ui.colored_label(pal.danger, e.as_str());
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(text).code_editor().desired_width(f32::INFINITY).desired_rows(24));
            });
        });
        match out {
            Outcome::Clicked(1) => {
                let parsed: Result<Vec<RemoteHost>, String> = serde_json::from_str::<J>(text)
                    .map_err(|e| e.to_string())
                    .and_then(|v| v.as_array().cloned().ok_or_else(|| "expected a JSON array of hosts".to_string()))
                    .and_then(|a| a.iter().enumerate().map(|(i, h)| RemoteHost::from_json(h).ok_or(format!("entry {i}: needs name and host"))).collect());
                match parsed {
                    Ok(hosts) => {
                        self.hosts = hosts;
                        self.json_edit = None;
                        let r = self.save(host);
                        Self::report(r, host);
                    }
                    Err(e) => *err = Some(e),
                }
            }
            Outcome::Clicked(0) | Outcome::Closed => self.json_edit = None,
            _ => {}
        }
    }

    fn form_dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(mut f) = self.form.take() else { return };
        let pal = palette();
        let title = if f.orig.is_some() { "Edit Host" } else { "New Host" };
        let mut folders: Vec<String> = self.hosts.iter().map(|h| h.folder.clone()).filter(|x| !x.is_empty()).collect();
        folders.sort_by_key(|x| x.to_lowercase());
        folders.dedup();
        let out = dialog::show(ctx, "ssh-host", title, Size::Medium, &[("Cancel", Role::Normal), ("Save", Role::Primary)], &[true, true], |_| {}, |ui| {
            crate::dialog::form(ui, "ssh-host", |form| {
                form.text("Name", &mut f.host.name, "web-1", None);
                form.text("Host", &mut f.host.host, "server.example or 10.0.0.5", None);
                form.text("Port", &mut f.port, "22", None);
                form.text("User", &mut f.host.user, "deploy", None);
                form.row("Login with", |ui, _| {
                    ui.horizontal(|ui| {
                        let key = matches!(f.host.auth, AuthKind::Key(_));
                        if ui.radio(key, "Key file").clicked() {
                            f.host.auth = AuthKind::Key(f.key.clone());
                        }
                        if ui.radio(f.host.auth == AuthKind::Agent, "ssh-agent").clicked() {
                            f.host.auth = AuthKind::Agent;
                        }
                        if ui.radio(f.host.auth == AuthKind::Password, "Password").clicked() {
                            f.host.auth = AuthKind::Password;
                        }
                    });
                });
                if matches!(f.host.auth, AuthKind::Key(_)) {
                    form.path("Key file", &mut f.key, "~/.ssh/id_ed25519", dialog::Picker::file().dir(crate::ssh::expand_home("~/.ssh")));
                    form.password("Passphrase", &mut f.passphrase, "if the key has one (asked when empty)", None);
                }
                if f.host.auth == AuthKind::Password {
                    form.password("Password", &mut f.password, "asked when empty", None);
                }
                // The folder: typed, or one of the existing ones (the combo box fills
                // the rest of the field's width).
                form.row("Folder", |ui, w| {
                    let h = ui.spacing().interact_size.y;
                    ui.allocate_ui_with_layout(egui::vec2(w, h), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Nothing to pick yet: disabled, not an empty list.
                        ui.add_enabled_ui(!folders.is_empty(), |ui| {
                            egui::ComboBox::from_id_salt("ssh-folders").selected_text("existing").width(90.0).show_ui(ui, |ui| {
                                for name in &folders {
                                    if ui.selectable_label(&f.host.folder == name, name).clicked() {
                                        f.host.folder = name.clone();
                                    }
                                }
                            });
                        })
                        .response
                        .on_disabled_hover_text("No folders yet: type one");
                        ui.add_sized([ui.available_width(), h], egui::TextEdit::singleline(&mut f.host.folder).hint_text("a customer, a project… (optional)"));
                    });
                });
                form.row("Environment", |ui, w| {
                    egui::ComboBox::from_id_salt("ssh-env").selected_text(if f.host.env.is_empty() { "—" } else { &f.host.env }).width(w).show_ui(ui, |ui| {
                        for e in ["", "dev", "test", "staging", "prod"] {
                            ui.selectable_value(&mut f.host.env, e.to_string(), if e.is_empty() { "—" } else { e });
                        }
                    });
                });
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Passwords and passphrases are kept in the project's encrypted settings.").small().color(pal.muted));
            if let Some(e) = &f.error {
                ui.colored_label(pal.danger, e);
            }
        });
        match out {
            Outcome::Clicked(1) => {
                let mut h = f.host.clone();
                h.port = f.port.trim().parse().unwrap_or(22);
                if let AuthKind::Key(_) = h.auth {
                    h.auth = AuthKind::Key(f.key.trim().to_string());
                }
                h.password = (!f.password.is_empty() && h.auth == AuthKind::Password).then(|| f.password.clone());
                h.passphrase = (!f.passphrase.is_empty() && matches!(h.auth, AuthKind::Key(_))).then(|| f.passphrase.clone());
                match self.put_host(h, f.orig.as_deref(), host) {
                    Ok(()) => {}
                    Err(e) if e.contains("master password") => {}
                    Err(e) => {
                        f.error = Some(e);
                        self.form = Some(f);
                    }
                }
            }
            Outcome::None => self.form = Some(f),
            _ => {}
        }
    }

    fn hostkey_dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some((name, issue)) = self.hostkey.take() else { return };
        let pal = palette();
        let address = self.address(&name);
        let out = match &issue {
            HostKeyIssue::Unknown { fingerprint, .. } => dialog::show(ctx, "ssh-hostkey", "Unknown Host", Size::Small, &[("Cancel", Role::Normal), ("Connect", Role::Primary)], &[true, true], |_| {}, |ui| {
                ui.label(format!("kernway has never connected to {address} before, so it cannot tell yet whether this is the right server."));
                ui.add_space(6.0);
                ui.label("The server's key fingerprint:");
                ui.label(RichText::new(fingerprint).monospace().strong());
                ui.add_space(6.0);
                ui.label(RichText::new("Compare it with the one your server administrator gives you. Connect remembers it in ~/.ssh/known_hosts.").color(pal.muted));
            }),
            HostKeyIssue::Changed { message } | HostKeyIssue::Refused { message } => {
                let changed = matches!(issue, HostKeyIssue::Changed { .. });
                dialog::show(ctx, "ssh-hostkey", if changed { "Host Key Changed" } else { "Host Key Refused" }, Size::Small, &[("Close", Role::Primary)], &[true], |_| {}, |ui| {
                    if changed {
                        ui.label(RichText::new(format!("The key of {address} is not the one kernway knows.")).color(pal.danger).strong());
                        ui.label(RichText::new("Someone may be impersonating the server (a man-in-the-middle attack), or the server was reinstalled. kernway did not connect.").color(pal.danger));
                        ui.add_space(6.0);
                        ui.label("If your administrator confirms the server's key changed, remove its old line from ~/.ssh/known_hosts and connect again.");
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(message).monospace().small());
                })
            }
        };
        match out {
            Outcome::Clicked(1) => {
                if let HostKeyIssue::Unknown { fingerprint, .. } = issue {
                    self.accept.insert(name.clone(), fingerprint);
                    // The waiting terminals start again.
                    self.retry(&name, host);
                }
            }
            Outcome::None => self.hostkey = Some((name, issue)),
            _ => {}
        }
    }

    fn secret_dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(mut s) = self.secret.take() else { return };
        let pal = palette();
        let address = self.address(&s.host);
        let (title, label) = match &s.kind {
            SecretKind::Password => ("Password", format!("Password for {address}")),
            SecretKind::Passphrase(k) => ("Key Passphrase", format!("Passphrase of {k}")),
        };
        let out = dialog::show(ctx, "ssh-secret", title, Size::Small, &[("Cancel", Role::Normal), ("Connect", Role::Primary)], &[true, !s.value.is_empty()], |_| {}, |ui| {
            if let Some(n) = &s.note {
                ui.colored_label(pal.danger, n);
            }
            ui.label(&label);
            let r = ui.add(egui::TextEdit::singleline(&mut s.value).password(true).desired_width(f32::INFINITY));
            r.request_focus();
            ui.checkbox(&mut s.save, "Remember it (in the project's encrypted settings)");
        });
        let enter = !s.value.is_empty() && ctx.input(|i| i.key_pressed(egui::Key::Enter));
        match out {
            Outcome::Clicked(1) => self.secret_given(s, host),
            Outcome::None if enter => self.secret_given(s, host),
            Outcome::None => self.secret = Some(s),
            _ => self.fail_tabs(&s.host.clone(), "Login cancelled"),
        }
    }

    fn secret_given(&mut self, s: SecretPrompt, host: &mut dyn Host) {
        let name = s.host.clone();
        let entry = self.typed.entry(name.clone()).or_default();
        match s.kind {
            SecretKind::Password => entry.0 = Some(s.value.clone()),
            SecretKind::Passphrase(_) => entry.1 = Some(s.value.clone()),
        }
        if s.save
            && let Some(i) = self.hosts.iter().position(|h| h.name == name)
        {
            match s.kind {
                SecretKind::Password => self.hosts[i].password = Some(s.value),
                SecretKind::Passphrase(_) => self.hosts[i].passphrase = Some(s.value),
            }
            if let Err(e) = self.save(host) {
                host.set_status(&e);
            }
        }
        // The simulator can log in now too.
        self.publish();
        self.retry(&name, host);
    }
}
