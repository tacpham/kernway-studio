//! The project's encrypted settings as the core keeps them: locked or not,
//! read and written for every tool (database connections, SSH hosts…).
//!
//! * A project with `.kernway/secrets.json` opens **locked**, and the core
//!   asks for the master password ([`SecretsAsk::Unlock`]). Right → its
//!   settings are there. Don't know it → *Open without settings*: the source
//!   opens, the encrypted settings stay unavailable (files on disk are plain
//!   text anyway, so hiding them would protect nothing).
//! * A project without a vault gets one the first time a secret is saved:
//!   the core asks for a master password ([`SecretsAsk::SetPassword`]) and
//!   saves what waited once it is set. Old plain-text `connections.json` /
//!   `connections.private.json` are moved into the vault and deleted.
//! * Agents cannot unlock: tools that need the settings answer
//!   "locked — ask the user".
//!
//! The dialogs, menu items and MCP tools are the vault module's
//! (src/modules/vault.rs); it reaches this through `Host::secrets*`.

use super::App;
use crate::module::{Secrets, SecretsAsk, SecretsOp};
use crate::vault::{Vault, VaultError};

#[derive(Default)]
pub(super) enum VaultState {
    /// The project has no encrypted settings (yet).
    #[default]
    None,
    /// secrets.json exists and has not been unlocked.
    Locked,
    /// Opened without the master password: settings unavailable until unlocked.
    Skipped,
    Unlocked(Box<Vault>),
}

impl App {
    fn kernway_dir(&self) -> Option<std::path::PathBuf> {
        self.project.as_ref().map(|p| p.root.join(crate::workspace::DIR))
    }




    /// Store `key` = `value` in the vault and save it. Without a vault the
    /// user is asked to set a master password first (`Err` until then).
    pub(super) fn vault_put(&mut self, key: &str, value: serde_json::Value) -> Result<(), String> {
        if let Some(why) = self.secrets.blocked() {
            return Err(why.into());
        }
        let dir = self.kernway_dir().ok_or("open a project folder first")?;
        match &mut self.secrets.vault {
            VaultState::Unlocked(v) => {
                v.doc[key] = value;
                let _ = crate::workspace::ProjectDir::new(dir.parent().unwrap_or(&dir)).ensure();
                v.save(&dir).map_err(|e| e.to_string())
            }
            _ => {
                self.secrets.pending.push((key.to_string(), value));
                self.secrets.ask = Some(SecretsAsk::SetPassword);
                Err("no master password yet — kernway asked the user to set one; the settings are saved after that".into())
            }
        }
    }

    /// Just opened a locked project: unlock it with the key this computer
    /// remembers, if it does (a stale one — the password was changed — is
    /// forgotten, and the person is asked as usual).
    pub(super) fn vault_unlock_remembered(&mut self) {
        let Some(dir) = self.kernway_dir() else { return };
        if !matches!(self.secrets.vault, VaultState::Locked) {
            return;
        }
        let Some(secret) = crate::vault::remember::load(&dir) else {
            self.secrets.remembered = false;
            return;
        };
        self.secrets.remembered = true;
        match Vault::open_with_key(&dir, &secret) {
            Ok(v) => {
                self.secrets.vault = VaultState::Unlocked(Box::new(v));
                self.secrets.ask = None;
                self.vault_after_open();
                self.log("[project] settings unlocked with the master password this computer remembers");
            }
            Err(VaultError::WrongPassword) => {
                crate::vault::remember::forget(&dir);
                self.secrets.remembered = false;
                self.log("[project] the remembered master password no longer fits (it was changed): asking for it");
            }
            Err(e) => self.log(format!("[project] could not open the settings with the remembered key: {e}")),
        }
    }

    /// Whether this computer remembers the open project's master password.
    pub(super) fn vault_remembered(&self) -> bool {
        self.project.is_some() && self.secrets.remembered
    }

    /// After unlocking or creating: load settings and migrate old plain files.
    fn vault_after_open(&mut self) {
        // The modules can read what is kept there now.
        self.mods.events.push(super::host::ModuleEvent::Core(crate::module::Event::SecretsChanged));
        let Some(dir) = self.kernway_dir() else { return };
        // Old plain-text connections → into the vault, then delete the files.
        let legacy = dir.join(crate::db::CONNECTIONS);
        if legacy.exists()
            && let Some(root) = self.project.as_ref().map(|p| p.root.clone())
        {
            let old = crate::db::load(&crate::workspace::ProjectDir::new(&root));
            if !old.is_empty()
                && let VaultState::Unlocked(v) = &mut self.secrets.vault
                && v.doc["connections"].as_array().is_none_or(|a| a.is_empty())
            {
                v.doc["connections"] = serde_json::json!(old.iter().map(crate::db::ConnConfig::to_secret_json).collect::<Vec<_>>());
                if v.save(&dir).is_ok() {
                    let _ = std::fs::remove_file(&legacy);
                    let _ = std::fs::remove_file(dir.join(crate::db::PRIVATE));
                    self.log(format!("[project] moved {} connection(s) into the encrypted settings (secrets.json)", old.len()));
                }
            }
        }
        for (k, v) in std::mem::take(&mut self.secrets.pending) {
            let _ = self.vault_put(&k, v);
        }
    }

    /// [`crate::module::Host::secrets`].
    pub(super) fn secrets_status(&self) -> Secrets {
        if self.project.is_none() {
            return Secrets::NoProject;
        }
        match self.secrets.vault {
            VaultState::None => Secrets::None,
            VaultState::Locked => Secrets::Locked,
            VaultState::Skipped => Secrets::Skipped,
            VaultState::Unlocked(_) => Secrets::Unlocked,
        }
    }

    /// [`crate::module::Host::secrets_do`].
    pub(super) fn secrets_op(&mut self, op: SecretsOp<'_>) -> Result<String, String> {
        let dir = self.kernway_dir().ok_or("open a project folder first")?;
        let done = |app: &mut App, line: &str| {
            app.log(format!("[project] {line}"));
            Ok(line.to_string())
        };
        match op {
            SecretsOp::Unlock(pw) => {
                if !matches!(self.secrets.vault, VaultState::Locked | VaultState::Skipped) {
                    return Err("the settings are not locked".into());
                }
                match Vault::open(&dir, pw) {
                    Ok(v) => {
                        // An older vault was re-keyed to Argon2id on open: write it back.
                        if v.upgraded && v.save(&dir).is_ok() {
                            self.log("[project] encrypted settings upgraded to Argon2id");
                        }
                        self.secrets.vault = VaultState::Unlocked(Box::new(v));
                        self.vault_after_open();
                        done(self, "settings unlocked")
                    }
                    Err(VaultError::WrongPassword) => Err("Wrong master password — try again.".into()),
                    Err(e) => Err(e.to_string()),
                }
            }
            // Saving a quick session: re-key its in-memory vault, then copy it.
            SecretsOp::SetPassword(pw) if self.quick.save_to.is_some() => {
                let VaultState::Unlocked(v) = &mut self.secrets.vault else { return Err("the quick session has no settings".into()) };
                v.change_password(pw)?;
                if let Some((target, then)) = self.quick.save_to.take() {
                    let ctx = self.ctx.clone();
                    self.finish_scratch_save(&ctx, target, then);
                }
                Ok("quick session saved with its settings encrypted".into())
            }
            SecretsOp::SetPassword(pw) => {
                if !matches!(self.secrets.vault, VaultState::None) {
                    return Err("this project already has a master password".into());
                }
                self.secrets.vault = VaultState::Unlocked(Box::new(Vault::create(pw)?));
                self.vault_after_open();
                done(self, "master password set — sensitive settings are now encrypted in .kernway/secrets.json")
            }
            SecretsOp::ChangePassword(pw) => {
                let VaultState::Unlocked(v) = &mut self.secrets.vault else { return Err("unlock the settings first".into()) };
                v.change_password(pw).map_err(|e| e.to_string())?;
                v.save(&dir).map_err(|e| e.to_string())?;
                // A remembered key no longer fits: keep the new one instead.
                if self.secrets.remembered {
                    let _ = crate::vault::remember::save(&dir, &v.key_secret());
                }
                done(self, "master password changed")
            }
            SecretsOp::Remember(true) => {
                let VaultState::Unlocked(v) = &self.secrets.vault else { return Err("unlock the settings first".into()) };
                crate::vault::remember::save(&dir, &v.key_secret())?;
                self.secrets.remembered = true;
                done(self, "master password remembered on this computer: the project opens unlocked")
            }
            SecretsOp::Remember(false) => {
                crate::vault::remember::forget(&dir);
                self.secrets.remembered = false;
                done(self, "this computer no longer remembers the master password")
            }
            SecretsOp::Lock => {
                if !matches!(self.secrets.vault, VaultState::Unlocked(_)) {
                    return Err("the settings are not unlocked".into());
                }
                self.secrets.vault = VaultState::Skipped;
                // Connections close; the modules read the settings again.
                self.mods.events.push(super::host::ModuleEvent::Core(crate::module::Event::SecretsChanged));
                done(self, "settings locked")
            }
            SecretsOp::OpenWithout => {
                if !matches!(self.secrets.vault, VaultState::Locked) {
                    return Ok("nothing to do".into());
                }
                self.secrets.vault = VaultState::Skipped;
                done(self, "opened without the encrypted settings (File ▸ Unlock project settings to unlock later)")
            }
            SecretsOp::CancelSet => {
                if self.quick.save_to.take().is_some() {
                    self.log("[scratch] not saved: setting a master password was cancelled");
                } else if !self.secrets.pending.is_empty() {
                    self.secrets.pending.clear();
                    self.log("[project] not saved: setting a master password was cancelled");
                }
                Ok("cancelled".into())
            }
        }
    }
}
