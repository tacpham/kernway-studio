//! The vault module: the project's master password, as the person sees it.
//!
//! The encrypted settings themselves (`.kernway/secrets.json`, src/vault)
//! are the core's: every tool keeps its secrets there (database connections,
//! SSH hosts…) and works without this module, only locked. This module is
//! how a person deals with the master password:
//!
//! * **Unlock Project Settings** — asked when a locked project opens (or
//!   from File / the status bar later); *Open without settings* declines.
//! * **Set Master Password** — asked the first time a secret is saved, or
//!   from File; twice, with a strength meter that refuses weak passwords.
//! * **Change Master Password**, **Lock project settings**.
//!
//! Agents see the state and can open these dialogs for the person, but no
//! tool takes or returns a password: only the person types it.

use crate::chrome::Icon;
use crate::module::{Command, Host, McpReply, McpTool, Menu, Module, Risk, Secrets, SecretsAsk, SecretsOp, StatusItem};
use crate::vault::strength;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Unlock,
    /// The first master password (what waited to be saved is saved after).
    Set,
    Change,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Unlock => "unlock",
            Kind::Set => "set",
            Kind::Change => "change",
        }
    }
}

struct Dialog {
    kind: Kind,
    pw: String,
    pw2: String,
    error: Option<String>,
    /// The first field got the keyboard focus (once, when the dialog opened
    /// or after a wrong password).
    focused: bool,
    /// "Remember on this computer" (on by default where the OS can keep it).
    remember: bool,
}

impl Dialog {
    fn new(kind: Kind) -> Self {
        Dialog { kind, pw: String::new(), pw2: String::new(), error: None, focused: false, remember: crate::vault::remember::available() }
    }
}

#[derive(Default)]
pub struct VaultModule {
    /// The core's state, as of the last frame (menus are built from it).
    status: Option<Secrets>,
    dialog: Option<Dialog>,
    /// This computer remembers the master password (as of the last frame).
    remembered: bool,
    /// The settings were locked by Lock (not declined at opening): reported
    /// as `locked` until they are unlocked again.
    locked_by_hand: bool,
}

fn status_name(s: Secrets) -> &'static str {
    match s {
        Secrets::NoProject => "no project",
        Secrets::None => "none",
        Secrets::Locked => "locked",
        Secrets::Skipped => "opened without",
        Secrets::Unlocked => "unlocked",
    }
}

impl VaultModule {
    /// Open a dialog if it makes sense in this state (`Err` = why not).
    fn open(&mut self, kind: Kind, status: Secrets) -> Result<(), String> {
        let ok = match (kind, status) {
            (_, Secrets::NoProject) => Err("open a project folder first"),
            (Kind::Unlock, Secrets::Locked | Secrets::Skipped) => Ok(()),
            (Kind::Unlock, _) => Err("the settings are not locked"),
            (Kind::Set, Secrets::None) => Ok(()),
            (Kind::Set, _) => Err("this project already has a master password (change it instead)"),
            (Kind::Change, Secrets::Unlocked) => Ok(()),
            (Kind::Change, _) => Err("unlock the settings first"),
        };
        ok.map_err(str::to_string)?;
        if self.dialog.as_ref().map(|d| d.kind) != Some(kind) {
            self.dialog = Some(Dialog::new(kind));
        }
        Ok(())
    }

    fn dialog_ui(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(d) = &mut self.dialog else { return };
        let pal = crate::theme::palette();
        let (title, buttons): (&str, Vec<(&str, crate::dialog::Role)>) = match d.kind {
            Kind::Unlock => ("Unlock Project Settings", vec![("Open without settings", crate::dialog::Role::Normal), ("Unlock", crate::dialog::Role::Primary)]),
            Kind::Set => ("Set Master Password", vec![("Cancel", crate::dialog::Role::Normal), ("Set", crate::dialog::Role::Primary)]),
            Kind::Change => ("Change Master Password", vec![("Cancel", crate::dialog::Role::Normal), ("Change", crate::dialog::Role::Primary)]),
        };
        let needs_two = d.kind != Kind::Unlock;
        let rating = needs_two.then(|| strength::check(&d.pw));
        let ok_enabled = !d.pw.is_empty() && (!needs_two || (d.pw == d.pw2 && rating.as_ref().is_some_and(|r| r.problem.is_none())));
        let project = host.project_root().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).unwrap_or_default();
        let mut submit = false;
        let outcome = crate::dialog::show(ctx, "vault", title, crate::dialog::Size::Small, &buttons, &[true, ok_enabled], |_| {}, |ui| {
            match d.kind {
                Kind::Unlock => {
                    ui.label(format!("“{project}” keeps its connections and other sensitive settings encrypted."));
                    ui.label(RichText::new("Enter the project's master password to use them. Without it, only the source code opens.").color(pal.muted));
                }
                Kind::Set => {
                    ui.label("Sensitive settings (database connections, passwords…) are stored encrypted in .kernway/secrets.json — safe to commit and share.");
                    ui.label(RichText::new("Anyone who opens the project needs this master password. It is stored nowhere: if it is lost, the settings must be entered again.").color(pal.muted));
                }
                Kind::Change => {
                    ui.label("The settings are re-encrypted with the new master password. Tell your team the new one.");
                }
            }
            ui.add_space(12.0);
            let differ = needs_two && !d.pw2.is_empty() && d.pw != d.pw2;
            let last = crate::dialog::form(ui, "vault", |form| {
                let label = if needs_two { "New password" } else { "Password" };
                let first = form.password(label, &mut d.pw, if needs_two { "4–5 unrelated words" } else { "master password" }, d.error.as_deref());
                if !d.focused {
                    first.request_focus();
                    d.focused = true;
                }
                // Enter in a single-line field ends editing (egui consumes the key):
                // submit when the last field loses focus with Enter.
                let mut last = first;
                if needs_two {
                    last = form.password("Repeat", &mut d.pw2, "the same again", differ.then_some("the two passwords differ"));
                    if let Some(r) = rating.as_ref().filter(|_| !d.pw.is_empty()) {
                        form.row("Strength", |ui, w| {
                            // Strength meter: 4 segments, red → green, as wide as the fields.
                            let colors = [pal.danger, pal.danger, pal.attention, pal.ok, pal.ok];
                            ui.add_space(5.0);
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 6.0), egui::Sense::hover());
                            let seg = (rect.width() - 6.0) / 4.0;
                            for i in 0..4u8 {
                                let x = rect.left() + i as f32 * (seg + 2.0);
                                let fill = if r.score > i || (r.score == 0 && i == 0) { colors[r.score as usize] } else { pal.muted.gamma_multiply(0.25) };
                                ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(seg, rect.height())), 2.0, fill);
                            }
                            let (text, color) = match &r.problem {
                                Some(p) => (p.clone(), pal.danger),
                                None => {
                                    let how_long = if r.crack_time == "practically never" { "practically never succeed".to_string() } else { format!("take about {}", r.crack_time) };
                                    (format!("Strong enough — guessing it would {how_long} for an attacker with a GPU rig."), pal.ok)
                                }
                            };
                            ui.add(egui::Label::new(RichText::new(text).small().color(color)).wrap());
                        });
                    } else {
                        form.note("Tip: 4–5 unrelated words (“lantern river coffee bicycle”) are easy to remember and hard to guess.");
                    }
                }
                if d.kind != Kind::Change && crate::vault::remember::available() {
                    let store = if cfg!(target_os = "macos") { "the macOS Keychain" } else if cfg!(windows) { "the Windows Credential Manager" } else { "the system keyring" };
                    form.check_note(&mut d.remember, "Remember on this computer", &format!("Kept in {store} (the key, not the password): the project opens unlocked for your login on this computer."));
                }
                last
            });
            if last.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && ok_enabled {
                submit = true;
            }
        });
        match outcome {
            crate::dialog::Outcome::Clicked(1) => submit = true,
            crate::dialog::Outcome::Clicked(0) | crate::dialog::Outcome::Closed => {
                let op = match d.kind {
                    Kind::Unlock => Some(SecretsOp::OpenWithout),
                    Kind::Set => Some(SecretsOp::CancelSet),
                    Kind::Change => None,
                };
                self.dialog = None;
                if let Some(op) = op {
                    let _ = host.secrets_do(op);
                }
                return;
            }
            _ => {}
        }
        if !submit || !ok_enabled {
            return;
        }
        let pw = std::mem::take(&mut d.pw);
        let remember = (d.kind != Kind::Change).then_some(d.remember);
        d.pw2.clear();
        let op = match d.kind {
            Kind::Unlock => SecretsOp::Unlock(&pw),
            Kind::Set => SecretsOp::SetPassword(&pw),
            Kind::Change => SecretsOp::ChangePassword(&pw),
        };
        match host.secrets_do(op) {
            Ok(_) => {
                self.dialog = None;
                if let Some(r) = remember
                    && (r || host.secrets_remembered())
                    && let Err(e) = host.secrets_do(SecretsOp::Remember(r))
                {
                    host.set_status(&format!("Could not remember the master password: {e}"));
                }
            }
            Err(e) => {
                if let Some(d) = &mut self.dialog {
                    d.error = Some(e);
                    d.focused = false; // back into the field
                }
            }
        }
    }
}

fn no_args() -> J {
    json!({ "type": "object", "properties": {}, "required": [] })
}

impl Module for VaultModule {
    fn id(&self) -> &'static str {
        "vault"
    }

    /// Every vault dialog takes a master password: the person's alone
    /// (agents cannot unlock the settings, so they cannot type it either).
    fn person_only(&self) -> Option<String> {
        self.dialog.as_ref().map(|d| match d.kind {
            Kind::Unlock => "Unlock Project Settings",
            Kind::Set => "Set Master Password",
            Kind::Change => "Change Master Password",
        }.to_string())
    }

    fn description(&self) -> &'static str {
        "The project's master password: unlock, set, change or lock the encrypted settings (.kernway/secrets.json) that keep database connections, SSH hosts and other secrets."
    }

    fn commands(&self) -> Vec<Command> {
        let file = |tool: &'static str, label: &str| Command::new(tool, json!({}), label).menu(Menu::File);
        match self.status {
            Some(Secrets::Locked | Secrets::Skipped) => vec![file("vault_unlock_dialog", "Unlock project settings…").icon(Icon::Lock)],
            Some(Secrets::Unlocked) => {
                let mut v = vec![file("vault_lock", "Lock project settings").icon(Icon::Lock), file("vault_change_password_dialog", "Change master password…")];
                if self.remembered {
                    v.push(file("vault_forget", "Forget remembered master password"));
                }
                v
            }
            Some(Secrets::None) => vec![file("vault_set_password_dialog", "Set master password…")],
            _ => vec![],
        }
    }

    fn status_items(&self, host: &dyn Host) -> Vec<StatusItem> {
        match host.secrets() {
            Secrets::Locked | Secrets::Skipped => vec![StatusItem {
                text: "Settings locked".into(),
                icon: Some(Icon::Lock),
                tip: "This project's connections and other secrets are encrypted — click to enter the master password".into(),
                command: Some(Command::new("vault_unlock_dialog", json!({}), "Unlock project settings…")),
            }],
            _ => vec![],
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        vec![
            McpTool {
                name: "vault_state",
                group: "vault",
                risk: Risk::Read,
                screen: false,
                description: "The project's encrypted settings (.kernway/secrets.json): `status` is `no project`, `none` (no master password yet), `locked`, `opened without` (the person declined to unlock) or `unlocked`; `remembered`: this computer keeps the key (the project opens unlocked); `dialog`: the master-password dialog shown to the person (unlock / set / change), if any. Never contains a password or a secret.",
                params: no_args(),
            },
            McpTool {
                name: "vault_unlock_dialog",
                group: "vault",
                risk: Risk::Read,
                screen: true,
                description: "Ask the person to unlock the project's settings: shows the Unlock Project Settings dialog (only they can type the master password). Use it when a tool answered that the settings are locked; then wait for `vault_state` to say `unlocked`.",
                params: no_args(),
            },
            McpTool {
                name: "vault_set_password_dialog",
                group: "vault",
                risk: Risk::Read,
                screen: true,
                description: "Ask the person to set the project's first master password: shows the Set Master Password dialog (status must be `none`).",
                params: no_args(),
            },
            McpTool {
                name: "vault_change_password_dialog",
                group: "vault",
                risk: Risk::Read,
                screen: true,
                description: "Ask the person to change the master password: shows the Change Master Password dialog (status must be `unlocked`).",
                params: no_args(),
            },
            McpTool {
                name: "vault_lock",
                group: "vault",
                risk: Risk::Edit,
                screen: false,
                description: "Lock the project's settings again: open database sessions close and tools needing secrets answer `locked` until the person unlocks them.",
                params: no_args(),
            },
            McpTool {
                name: "vault_forget",
                group: "vault",
                risk: Risk::Edit,
                screen: false,
                description: "Forget the master password this computer remembers (its key in the OS keychain): the next time the project opens, the person is asked for it again. `remembered` in vault_state says whether one is kept.",
                params: no_args(),
            },
        ]
    }

    fn services(&self) -> Vec<&'static str> {
        vec!["vault"]
    }

    fn serve(&mut self, call: &str, _args: &J, host: &mut dyn Host) -> Option<Result<J, String>> {
        match call {
            // Another module's "Unlock…" button (the Database navigator on a locked project).
            "vault.ask_unlock" => Some(self.open(Kind::Unlock, host.secrets()).map(|_| json!(true))),
            _ => None,
        }
    }

    fn mcp_call(&mut self, tool: &str, _args: &J, host: &mut dyn Host) -> Option<McpReply> {
        let status = host.secrets();
        let shown = |r: Result<(), String>, what: &str| r.map(|_| json!({ "shown": what }));
        let r = match tool {
            "vault_state" => Ok(json!({
                "status": if self.locked_by_hand && status == Secrets::Skipped { "locked" } else { status_name(status) },
                "remembered": host.secrets_remembered(),
                "dialog": self.dialog.as_ref().map(|d| json!({ "kind": d.kind.name(), "error": d.error })),
            })),
            "vault_unlock_dialog" => shown(self.open(Kind::Unlock, status), "Unlock Project Settings"),
            "vault_set_password_dialog" => shown(self.open(Kind::Set, status), "Set Master Password"),
            "vault_change_password_dialog" => shown(self.open(Kind::Change, status), "Change Master Password"),
            "vault_lock" => host.secrets_do(SecretsOp::Lock).map(|m| {
                self.locked_by_hand = true;
                json!({ "done": m })
            }),
            "vault_forget" => host.secrets_do(SecretsOp::Remember(false)).map(|m| json!({ "done": m })),
            _ => return None,
        };
        Some(McpReply::Done(r))
    }

    fn poll(&mut self, host: &mut dyn Host) {
        let status = host.secrets();
        if status != Secrets::Skipped {
            self.locked_by_hand = false;
        }
        self.status = Some(status);
        self.remembered = host.secrets_remembered();
        if let Some(ask) = host.secrets_wanted() {
            let kind = match ask {
                SecretsAsk::Unlock => Kind::Unlock,
                SecretsAsk::SetPassword => Kind::Set,
            };
            // A quick session being saved re-keys its (unlocked) vault: Set is right then too.
            self.dialog = Some(Dialog::new(kind));
        }
        if status == Secrets::NoProject {
            self.dialog = None;
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.dialog_ui(ctx, host);
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogs_open_only_when_they_make_sense() {
        let mut m = VaultModule::default();
        assert!(m.open(Kind::Unlock, Secrets::NoProject).is_err());
        assert!(m.open(Kind::Unlock, Secrets::None).is_err());
        assert!(m.open(Kind::Set, Secrets::Unlocked).is_err());
        assert!(m.open(Kind::Change, Secrets::Locked).is_err());
        assert!(m.dialog.is_none());
        m.open(Kind::Unlock, Secrets::Skipped).unwrap();
        assert_eq!(m.dialog.as_ref().map(|d| d.kind), Some(Kind::Unlock));
        m.open(Kind::Set, Secrets::None).unwrap();
        assert_eq!(m.dialog.as_ref().map(|d| d.kind), Some(Kind::Set));
    }

    #[test]
    fn menu_follows_the_state() {
        let mut m = VaultModule::default();
        assert!(m.commands().is_empty());
        let labels = |m: &VaultModule| m.commands().into_iter().map(|c| c.label).collect::<Vec<_>>();
        m.status = Some(Secrets::Locked);
        assert_eq!(labels(&m), ["Unlock project settings…"]);
        m.status = Some(Secrets::Unlocked);
        assert_eq!(labels(&m), ["Lock project settings", "Change master password…"]);
        m.status = Some(Secrets::None);
        assert_eq!(labels(&m), ["Set master password…"]);
    }
}
