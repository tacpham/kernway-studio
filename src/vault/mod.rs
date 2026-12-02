//! The project's encrypted settings: `.kernway/secrets.json`.
//!
//! Everything sensitive about a project — database connections with their
//! hosts, users and passwords today; SFTP hosts and HTTP tokens next — lives
//! in **one encrypted document** that can be committed and shared. Whoever
//! knows the project's **master password** opens it; without it the project
//! opens with its source only and no such configuration.
//!
//! # Format
//!
//! ```json
//! { "version": 2, "kdf": "argon2id", "m": 65536, "t": 3, "p": 1,
//!   "salt": "<16 bytes, base64>", "nonce": "<12 bytes, base64>",
//!   "data": "<AES-256-GCM ciphertext + tag, base64>" }
//! ```
//!
//! * key = **Argon2id**(master password, salt; 64 MiB memory, 3 passes) — the
//!   Password Hashing Competition winner and OWASP's first choice. Each guess
//!   needs 64 MiB of RAM, so GPUs cannot run thousands in parallel the way
//!   they can with PBKDF2. Opening takes well under a second. The master
//!   password itself is stored nowhere, and [`strength`] refuses weak ones.
//! * Vaults written with the earlier PBKDF2-SHA256 (600 000 iterations) still
//!   open and are re-keyed to Argon2id right away.
//! * The plaintext is a JSON object (`{"connections": […], …}`) encrypted with
//!   AES-256-GCM; the GCM tag authenticates it, so a wrong password (or a
//!   tampered file) is detected rather than producing garbage.
//! * Every save uses a fresh random nonce; changing the master password
//!   re-encrypts with a new salt.
//!
//! Crypto comes from `ring` (already used for TLS).
//!
//! # Remembered on this computer
//!
//! The person may let kernway remember a project's **key** (not the
//! password) in the operating system's secret store ([`remember`]): the
//! project then opens unlocked. A leaked key opens this vault only, never
//! tells the password (which may be used elsewhere), and stops working once
//! the master password is changed (new salt).

pub mod remember;
pub mod strength;

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value as J, json};
use std::num::NonZeroU32;
use std::path::Path;

pub const FILE: &str = "secrets.json";
/// Argon2id cost: memory in KiB, passes, lanes.
const ARGON_M: u32 = 64 * 1024;
const ARGON_T: u32 = 3;
const ARGON_P: u32 = 1;
/// The legacy KDF's iteration count (version 1 files).
const PBKDF2_ITERATIONS: u32 = 600_000;
/// The shortest master password accepted.
pub const MIN_LEN: usize = 12;

/// An unlocked vault: the derived key and the decrypted document.
#[derive(Clone)]
pub struct Vault {
    key: [u8; 32],
    salt: [u8; 16],
    /// The decrypted settings (`{"connections": […]}` …).
    pub doc: J,
    /// Opened from an older format and re-keyed: save it to upgrade the file.
    pub upgraded: bool,
}

#[derive(Debug, PartialEq)]
pub enum VaultError {
    /// No secrets.json in the project.
    Missing,
    /// The password does not decrypt the file (or the file was altered).
    WrongPassword,
    /// The file is not a kernway vault.
    Corrupt(String),
    Io(String),
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VaultError::Missing => write!(f, "this project has no encrypted settings yet"),
            VaultError::WrongPassword => write!(f, "wrong master password"),
            VaultError::Corrupt(m) => write!(f, "secrets.json is damaged: {m}"),
            VaultError::Io(m) => write!(f, "{m}"),
        }
    }
}

/// Argon2id key (the current KDF).
fn derive(password: &str, salt: &[u8]) -> Result<[u8; 32], String> {
    derive_with(password, salt, ARGON_M, ARGON_T, ARGON_P)
}

fn derive_with(password: &str, salt: &[u8], m: u32, t: u32, p: u32) -> Result<[u8; 32], String> {
    use argon2::{Algorithm, Argon2, Params, Version};
    let params = Params::new(m, t, p, Some(32)).map_err(|e| e.to_string())?;
    let mut key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into(password.as_bytes(), salt, &mut key).map_err(|e| e.to_string())?;
    Ok(key)
}

/// PBKDF2-HMAC-SHA256 key (version 1 files).
fn derive_pbkdf2(password: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, NonZeroU32::new(iterations).unwrap_or(NonZeroU32::MIN), salt, password.as_bytes(), &mut key);
    key
}

fn cipher(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).expect("32-byte key"))
}

impl Vault {
    /// A new, empty vault protected by `password`.
    pub fn create(password: &str) -> Result<Vault, String> {
        if let Some(p) = strength::check(password).problem {
            return Err(p);
        }
        let mut salt = [0u8; 16];
        SystemRandom::new().fill(&mut salt).map_err(|_| "no random source")?;
        Ok(Vault { key: derive(password, &salt)?, salt, doc: json!({}), upgraded: false })
    }

    /// A vault for a scratch session: a random key that exists only in this
    /// process. What it writes is encrypted like any vault but can never be
    /// opened again — the scratch folder holds no readable secret, and saving
    /// the session re-keys it with a real master password
    /// ([`change_password`](Self::change_password)).
    pub fn ephemeral() -> Vault {
        let (mut key, mut salt) = ([0u8; 32], [0u8; 16]);
        let rng = SystemRandom::new();
        let _ = rng.fill(&mut key);
        let _ = rng.fill(&mut salt);
        Vault { key, salt, doc: json!({}), upgraded: false }
    }

    /// Whether the project has a vault.
    pub fn exists(dir: &Path) -> bool {
        dir.join(FILE).is_file()
    }

    /// Open `dir/secrets.json` with a key kept by [`key_secret`](Self::key_secret)
    /// (the computer's secret store). `WrongPassword` when it no longer fits
    /// (the master password was changed since, or the file is another vault).
    pub fn open_with_key(dir: &Path, secret: &str) -> Result<Vault, VaultError> {
        let raw = crate::automation::unbase64(secret).filter(|b| b.len() == 48).ok_or(VaultError::WrongPassword)?;
        let (mut salt, mut key) = ([0u8; 16], [0u8; 32]);
        salt.copy_from_slice(&raw[..16]);
        key.copy_from_slice(&raw[16..]);
        let text = match std::fs::read_to_string(dir.join(FILE)) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(VaultError::Missing),
            Err(e) => return Err(VaultError::Io(e.to_string())),
        };
        let v: J = serde_json::from_str(&text).map_err(|e| VaultError::Corrupt(e.to_string()))?;
        if v["kdf"].as_str() == Some("pbkdf2-sha256") || v["salt"].as_str().and_then(crate::automation::unbase64).as_deref() != Some(&salt[..]) {
            return Err(VaultError::WrongPassword);
        }
        let mut data = v["data"].as_str().and_then(crate::automation::unbase64).ok_or_else(|| VaultError::Corrupt("missing data".into()))?;
        let nonce_v = v["nonce"].as_str().and_then(crate::automation::unbase64).ok_or_else(|| VaultError::Corrupt("missing nonce".into()))?;
        let nonce = Nonce::try_assume_unique_for_key(&nonce_v).map_err(|_| VaultError::Corrupt("bad nonce".into()))?;
        let plain = cipher(&key).open_in_place(nonce, Aad::from(b"kernway-vault-v1"), &mut data).map_err(|_| VaultError::WrongPassword)?;
        let doc: J = serde_json::from_slice(plain).map_err(|e| VaultError::Corrupt(e.to_string()))?;
        Ok(Vault { key, salt, doc, upgraded: false })
    }

    /// The key to remember on this computer (salt + key, base64): opens this
    /// vault with [`open_with_key`](Self::open_with_key) until its master
    /// password changes. Never the password itself.
    pub fn key_secret(&self) -> String {
        let mut raw = self.salt.to_vec();
        raw.extend_from_slice(&self.key);
        crate::automation::base64(&raw)
    }

    /// Decrypt `dir/secrets.json` with `password`.
    pub fn open(dir: &Path, password: &str) -> Result<Vault, VaultError> {
        let text = match std::fs::read_to_string(dir.join(FILE)) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(VaultError::Missing),
            Err(e) => return Err(VaultError::Io(e.to_string())),
        };
        let v: J = serde_json::from_str(&text).map_err(|e| VaultError::Corrupt(e.to_string()))?;
        let field = |k: &str| v[k].as_str().and_then(crate::automation::unbase64).ok_or_else(|| VaultError::Corrupt(format!("missing {k}")));
        let salt_v = field("salt")?;
        let nonce_v = field("nonce")?;
        let mut data = field("data")?;
        let mut salt = [0u8; 16];
        if salt_v.len() != 16 || nonce_v.len() != 12 {
            return Err(VaultError::Corrupt("bad salt or nonce length".into()));
        }
        salt.copy_from_slice(&salt_v);
        let legacy = v["kdf"].as_str() == Some("pbkdf2-sha256");
        let key = if legacy {
            derive_pbkdf2(password, &salt, v["iterations"].as_u64().unwrap_or(PBKDF2_ITERATIONS as u64) as u32)
        } else {
            let n = |k: &str, d: u32| v[k].as_u64().map(|x| x as u32).unwrap_or(d);
            derive_with(password, &salt, n("m", ARGON_M), n("t", ARGON_T), n("p", ARGON_P)).map_err(VaultError::Corrupt)?
        };
        let nonce = Nonce::try_assume_unique_for_key(&nonce_v).map_err(|_| VaultError::Corrupt("bad nonce".into()))?;
        let plain = cipher(&key).open_in_place(nonce, Aad::from(b"kernway-vault-v1"), &mut data).map_err(|_| VaultError::WrongPassword)?;
        let doc: J = serde_json::from_slice(plain).map_err(|e| VaultError::Corrupt(e.to_string()))?;
        let mut vault = Vault { key, salt, doc, upgraded: false };
        if legacy {
            // Re-key with Argon2id (new salt); the caller saves it.
            let mut fresh = [0u8; 16];
            SystemRandom::new().fill(&mut fresh).map_err(|_| VaultError::Io("no random source".into()))?;
            vault.key = derive(password, &fresh).map_err(VaultError::Io)?;
            vault.salt = fresh;
            vault.upgraded = true;
        }
        Ok(vault)
    }

    /// Encrypt `doc` with a fresh nonce and write `dir/secrets.json` (atomically).
    pub fn save(&self, dir: &Path) -> Result<(), VaultError> {
        let mut nonce = [0u8; 12];
        SystemRandom::new().fill(&mut nonce).map_err(|_| VaultError::Io("no random source".into()))?;
        let mut data = serde_json::to_vec(&self.doc).map_err(|e| VaultError::Io(e.to_string()))?;
        cipher(&self.key)
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(b"kernway-vault-v1"), &mut data)
            .map_err(|_| VaultError::Io("encryption failed".into()))?;
        let file = json!({
            "version": 2,
            "note": "kernway encrypted project settings — open the project in kernway and enter the master password",
            "kdf": "argon2id",
            "m": ARGON_M,
            "t": ARGON_T,
            "p": ARGON_P,
            "salt": crate::automation::base64(&self.salt),
            "nonce": crate::automation::base64(&nonce),
            "data": crate::automation::base64(&data),
        });
        std::fs::create_dir_all(dir).map_err(|e| VaultError::Io(e.to_string()))?;
        let tmp = dir.join(format!(".{FILE}.tmp"));
        std::fs::write(&tmp, serde_json::to_string_pretty(&file).unwrap_or_default() + "\n").map_err(|e| VaultError::Io(e.to_string()))?;
        std::fs::rename(tmp, dir.join(FILE)).map_err(|e| VaultError::Io(e.to_string()))
    }

    /// Re-key with a new master password (new salt).
    pub fn change_password(&mut self, new_password: &str) -> Result<(), String> {
        let fresh = Vault::create(new_password)?;
        self.key = fresh.key;
        self.salt = fresh.salt;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A quick session's vault: unreadable on disk until re-keyed with a real
    /// password, then opens with that password (the "Save…" path).
    #[test]
    fn ephemeral_then_rekeyed() {
        let dir = std::env::temp_dir().join(format!("kw-vault-eph-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut v = Vault::ephemeral();
        v.doc["connections"] = json!([{ "name": "db", "password": "s3cret" }]);
        v.save(&dir).unwrap();
        let on_disk = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!on_disk.contains("s3cret"));
        assert!(matches!(Vault::open(&dir, ""), Err(VaultError::WrongPassword)));
        v.change_password("lantern river coffee bicycle").unwrap();
        v.save(&dir).unwrap();
        let back = Vault::open(&dir, "lantern river coffee bicycle").unwrap();
        assert_eq!(back.doc["connections"][0]["password"], "s3cret");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A remembered key opens the vault — until the password is changed.
    #[test]
    fn a_remembered_key_opens_until_the_password_changes() {
        let dir = std::env::temp_dir().join(format!("kw-vault-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut v = Vault::create("lantern river coffee bicycle").unwrap();
        v.doc["x"] = json!(1);
        v.save(&dir).unwrap();
        let kept = v.key_secret();
        assert!(!kept.contains("lantern"));
        assert_eq!(Vault::open_with_key(&dir, &kept).unwrap().doc["x"], 1);
        v.change_password("another four words here").unwrap();
        v.save(&dir).unwrap();
        assert_eq!(Vault::open_with_key(&dir, &kept).err(), Some(VaultError::WrongPassword));
        assert_eq!(Vault::open_with_key(&dir, "garbage").err(), Some(VaultError::WrongPassword));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn create_save_open_wrong_password_and_rekey() {
        let dir = std::env::temp_dir().join(format!("kw-vault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(Vault::create("short").is_err(), "too short");
        assert!(Vault::create("Password@2026").is_err(), "common");
        let mut v = Vault::create("correct horse battery staple").unwrap();
        v.doc = json!({ "connections": [{ "name": "prod", "host": "db.internal", "password": "s3cret" }] });
        v.save(&dir).unwrap();
        let raw = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!raw.contains("db.internal") && !raw.contains("s3cret") && !raw.contains("prod"), "nothing readable on disk");
        assert_eq!(Vault::open(&dir, "wrong password").err(), Some(VaultError::WrongPassword));
        let back = Vault::open(&dir, "correct horse battery staple").unwrap();
        assert_eq!(back.doc["connections"][0]["password"], "s3cret");
        // Saving twice never reuses a nonce.
        back.save(&dir).unwrap();
        let raw2 = std::fs::read_to_string(dir.join(FILE)).unwrap();
        let nonce = |t: &str| serde_json::from_str::<J>(t).unwrap()["nonce"].clone();
        assert_ne!(nonce(&raw), nonce(&raw2));
        // Change the master password.
        let mut back = back;
        back.change_password("Tr4m-xu0ng!Bien#9").unwrap();
        back.save(&dir).unwrap();
        assert_eq!(Vault::open(&dir, "correct horse battery staple").err(), Some(VaultError::WrongPassword));
        assert_eq!(Vault::open(&dir, "Tr4m-xu0ng!Bien#9").unwrap().doc["connections"][0]["host"], "db.internal");
        // A tampered file is refused, not decrypted into garbage.
        let mut f: J = serde_json::from_str(&std::fs::read_to_string(dir.join(FILE)).unwrap()).unwrap();
        let mut d = crate::automation::unbase64(f["data"].as_str().unwrap()).unwrap();
        d[0] ^= 1;
        f["data"] = json!(crate::automation::base64(&d));
        std::fs::write(dir.join(FILE), f.to_string()).unwrap();
        assert_eq!(Vault::open(&dir, "Tr4m-xu0ng!Bien#9").err(), Some(VaultError::WrongPassword));
        assert_eq!(Vault::open(&dir.join("none"), "x").err(), Some(VaultError::Missing));
        // A version-1 (PBKDF2) vault opens and is re-keyed to Argon2id.
        let salt = [7u8; 16];
        let nonce = [9u8; 12];
        let key = derive_pbkdf2("old pass phrase here", &salt, 1000);
        let mut data = br#"{"connections":[{"name":"legacy"}]}"#.to_vec();
        cipher(&key).seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(b"kernway-vault-v1"), &mut data).unwrap();
        let v1 = json!({ "version": 1, "kdf": "pbkdf2-sha256", "iterations": 1000, "salt": crate::automation::base64(&salt),
                         "nonce": crate::automation::base64(&nonce), "data": crate::automation::base64(&data) });
        std::fs::write(dir.join(FILE), v1.to_string()).unwrap();
        let old = Vault::open(&dir, "old pass phrase here").unwrap();
        assert!(old.upgraded);
        assert_eq!(old.doc["connections"][0]["name"], "legacy");
        old.save(&dir).unwrap();
        let saved: J = serde_json::from_str(&std::fs::read_to_string(dir.join(FILE)).unwrap()).unwrap();
        assert_eq!(saved["kdf"], "argon2id");
        assert!(!Vault::open(&dir, "old pass phrase here").unwrap().upgraded, "now Argon2id");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
