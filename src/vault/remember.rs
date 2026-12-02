//! "Remember on this computer": a project's vault key in the operating
//! system's own secret store — the macOS Keychain, the Windows Credential
//! Manager, the Secret Service (GNOME Keyring, KWallet) on Linux.
//!
//! The entry is named after the project folder, holds the key
//! ([`super::Vault::key_secret`]) and nothing else; the OS protects it with
//! the person's login. Forgetting deletes it.
//!
//! `KERNWAY_KEYCHAIN=<folder>` keeps the entries as files in that folder
//! instead (the tests: they must never touch the person's real keychain),
//! `KERNWAY_KEYCHAIN=off` turns remembering off.

use std::path::{Path, PathBuf};

const SERVICE: &str = "kernway studio — project settings";

enum Store {
    Os,
    Files(PathBuf),
    Off,
}

fn store() -> Store {
    match std::env::var("KERNWAY_KEYCHAIN") {
        Ok(v) if v == "off" => Store::Off,
        Ok(v) if !v.is_empty() => Store::Files(PathBuf::from(v)),
        // Unit tests never reach the real one.
        _ if cfg!(test) => Store::Off,
        _ => Store::Os,
    }
}

/// The entry's name: the project's folder (`…/.kernway` → its parent).
fn account(kernway_dir: &Path) -> String {
    let root = if kernway_dir.ends_with(crate::workspace::DIR) { kernway_dir.parent().unwrap_or(kernway_dir) } else { kernway_dir };
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()).display().to_string()
}

fn file(dir: &Path, account: &str) -> PathBuf {
    let name: String = account.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    dir.join(name)
}

/// Whether this computer can remember keys at all.
pub fn available() -> bool {
    !matches!(store(), Store::Off)
}

/// Keep `secret` for the project whose `.kernway` folder is `kernway_dir`.
pub fn save(kernway_dir: &Path, secret: &str) -> Result<(), String> {
    let account = account(kernway_dir);
    match store() {
        Store::Off => Err("remembering is turned off on this computer".into()),
        Store::Files(dir) => {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::write(file(&dir, &account), secret).map_err(|e| e.to_string())
        }
        Store::Os => keyring::Entry::new(SERVICE, &account).and_then(|e| e.set_password(secret)).map_err(|e| format!("the system keychain refused: {e}")),
    }
}

/// The remembered key of that project, if there is one.
pub fn load(kernway_dir: &Path) -> Option<String> {
    let account = account(kernway_dir);
    match store() {
        Store::Off => None,
        Store::Files(dir) => std::fs::read_to_string(file(&dir, &account)).ok(),
        Store::Os => keyring::Entry::new(SERVICE, &account).and_then(|e| e.get_password()).ok(),
    }
}

/// Forget that project's key (nothing to forget is fine).
pub fn forget(kernway_dir: &Path) {
    let account = account(kernway_dir);
    match store() {
        Store::Off => {}
        Store::Files(dir) => {
            let _ = std::fs::remove_file(file(&dir, &account));
        }
        Store::Os => {
            let _ = keyring::Entry::new(SERVICE, &account).and_then(|e| e.delete_credential());
        }
    }
}
