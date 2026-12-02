//! Module signatures: who made a module, and proof that it is what they made.
//!
//! An author signs a module with their own Ed25519 key. The signature names
//! them (name and email) and covers a SHA-256 digest of the module's files,
//! so a change to any file, or to the name, shows. kernway checks it when the
//! module is loaded ([`check`]) and shows who signed it.
//!
//! Anyone can make a key with any name on it, so a signature proves only that
//! the module was not changed since that key signed it. Whose key it is comes
//! from trust: the publishers' keys built into kernway ([`PUBLISHERS`]), and
//! the author's own keys on this computer (for modules in development). Keys
//! of authors selling through the store will be certified by the store.
//!
//! The secret key stays on the author's computer, in `<config>/kernway/keys/`
//! (readable by the owner only); it is never in a repository or a module.

use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The format of a signature file.
pub const FORMAT: &str = "kernway-module-signature/1";

/// The publishers whose keys kernway trusts (hex Ed25519 public keys):
/// the author of kernway's own modules.
pub const PUBLISHERS: &[&str] = &[
    // tacpham: kernway studio and its free modules.
    "58fbb925d6af114bf12e1c76d6b88f7eefef92d3c2ac64acca6f1ddac3a98a88",
];

/// Who made a module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Author {
    pub name: String,
    pub email: String,
}

/// A module's signature (stored as JSON beside it).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Signature {
    pub format: String,
    pub module: String,
    pub version: String,
    pub author: Author,
    /// `sha256:<hex>` of the module's files ([`digest_path`]).
    pub digest: String,
    /// The signer's public key (hex).
    pub key: String,
    /// When it was signed (Unix seconds).
    pub signed_at: u64,
    /// Ed25519 over [`payload`] (hex).
    pub signature: String,
}

/// What kernway makes of a module's signature.
#[derive(Clone, Debug, PartialEq)]
pub enum Trust {
    /// Signed by a publisher kernway trusts, and unchanged since.
    Verified(Author),
    /// Signed with one of this computer's own keys (a module in development).
    Local(Author),
    /// A valid signature by a key kernway does not know: the name on it is unproven.
    UnknownKey(Author),
    /// The files (or its version) changed after it was signed.
    Modified(Author),
    /// The signature does not match what it says.
    BadSignature,
    /// No signature.
    Unsigned,
}

impl Trust {
    /// For people: "Signed by Name <email>", or what is wrong.
    pub fn text(&self) -> String {
        match self {
            Trust::Verified(a) => format!("Signed by {} <{}>", a.name, a.email),
            Trust::Local(a) => format!("Signed by {} <{}> with a key on this computer", a.name, a.email),
            Trust::UnknownKey(a) => format!("Signed as {} <{}> by a key kernway does not know", a.name, a.email),
            Trust::Modified(a) => format!("Changed since {} <{}> signed it", a.name, a.email),
            Trust::BadSignature => "Its signature is not valid".into(),
            Trust::Unsigned => "Not signed".into(),
        }
    }

    /// For agents: "verified", "local", "unknown-key", "modified", "bad-signature", "unsigned".
    pub fn code(&self) -> &'static str {
        match self {
            Trust::Verified(_) => "verified",
            Trust::Local(_) => "local",
            Trust::UnknownKey(_) => "unknown-key",
            Trust::Modified(_) => "modified",
            Trust::BadSignature => "bad-signature",
            Trust::Unsigned => "unsigned",
        }
    }

    pub fn author(&self) -> Option<&Author> {
        match self {
            Trust::Verified(a) | Trust::Local(a) | Trust::UnknownKey(a) | Trust::Modified(a) => Some(a),
            _ => None,
        }
    }
}

/// The text the signature covers: every field but the signature, one per line.
pub fn payload(s: &Signature) -> Vec<u8> {
    format!(
        "{}\nmodule:{}\nversion:{}\nname:{}\nemail:{}\ndigest:{}\nkey:{}\nsigned_at:{}\n",
        s.format, s.module, s.version, s.author.name, s.author.email, s.digest, s.key, s.signed_at
    )
    .into_bytes()
}

/// The digest of a module's files: one file, or every file under a folder
/// (sorted by path, `/` separated). Each file adds its path, a 0 byte, its
/// length (8 bytes, little-endian) and its bytes. build.rs does the same for
/// the built-in modules (a test keeps the two equal).
pub fn digest_path(path: &Path) -> std::io::Result<String> {
    let mut files = vec![];
    if path.is_dir() {
        collect(path, path, &mut files)?;
    } else {
        files.push((path.file_name().unwrap_or_default().to_string_lossy().into_owned(), path.to_path_buf()));
    }
    files.sort();
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    for (rel, p) in files {
        let bytes = std::fs::read(p)?;
        ctx.update(rel.as_bytes());
        ctx.update(&[0]);
        ctx.update(&(bytes.len() as u64).to_le_bytes());
        ctx.update(&bytes);
    }
    Ok(format!("sha256:{}", hex(ctx.finish().as_ref())))
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            collect(root, &p, out)?;
        } else {
            let rel = p.strip_prefix(root).unwrap_or(&p).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
            out.push((rel, p));
        }
    }
    Ok(())
}

/// Sign module `module` at `version` whose files have `digest`.
pub fn sign(key: &SigningKey, module: &str, version: &str, digest: &str) -> Result<Signature, String> {
    for (what, v) in [("module", module), ("version", version), ("name", &key.author.name), ("email", &key.author.email)] {
        if v.trim().is_empty() || v.contains('\n') {
            return Err(format!("{what} must be one non-empty line"));
        }
    }
    let pair = Ed25519KeyPair::from_pkcs8(&key.pkcs8).map_err(|_| "the key file is damaged".to_string())?;
    let mut s = Signature {
        format: FORMAT.into(),
        module: module.into(),
        version: version.into(),
        author: key.author.clone(),
        digest: digest.into(),
        key: hex(pair.public_key().as_ref()),
        signed_at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        signature: String::new(),
    };
    s.signature = hex(pair.sign(&payload(&s)).as_ref());
    Ok(s)
}

/// Check a module's signature against what it is now (`module`, `version`,
/// the digest of its files) and the keys kernway trusts (`publishers`) or
/// this computer has (`local`).
pub fn check(sig: Option<&Signature>, module: &str, version: &str, digest: &str, publishers: &[&str], local: &[String]) -> Trust {
    let Some(s) = sig else { return Trust::Unsigned };
    let valid = s.format == FORMAT
        && unhex(&s.key).zip(unhex(&s.signature)).is_some_and(|(k, sg)| UnparsedPublicKey::new(&ED25519, k).verify(&payload(s), &sg).is_ok());
    if !valid {
        return Trust::BadSignature;
    }
    let a = s.author.clone();
    if s.module != module || s.version != version || s.digest != digest {
        return Trust::Modified(a);
    }
    if publishers.contains(&s.key.as_str()) {
        Trust::Verified(a)
    } else if local.contains(&s.key) {
        Trust::Local(a)
    } else {
        Trust::UnknownKey(a)
    }
}

/// An author's key: their name and email, and the secret key (PKCS#8).
pub struct SigningKey {
    pub author: Author,
    pub pkcs8: Vec<u8>,
}

impl SigningKey {
    /// A new key for `author`.
    pub fn generate(author: Author) -> Result<Self, String> {
        let doc = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new()).map_err(|_| "no randomness to make a key".to_string())?;
        Ok(SigningKey { author, pkcs8: doc.as_ref().to_vec() })
    }

    /// The public key (hex).
    pub fn public_hex(&self) -> String {
        Ed25519KeyPair::from_pkcs8(&self.pkcs8).map(|p| hex(p.public_key().as_ref())).unwrap_or_default()
    }

    /// Save as `<dir>/<name>.key` (the secret, owner-only) and `<name>.pub.json`
    /// (author and public key). An existing key is never overwritten.
    pub fn save(&self, dir: &Path, name: &str) -> Result<PathBuf, String> {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let secret = dir.join(format!("{name}.key"));
        if secret.exists() {
            return Err(format!("{} already exists", secret.display()));
        }
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        use std::io::Write;
        o.open(&secret).and_then(|mut f| f.write_all(hex(&self.pkcs8).as_bytes())).map_err(|e| e.to_string())?;
        let public = serde_json::json!({ "author": self.author, "key": self.public_hex() });
        std::fs::write(dir.join(format!("{name}.pub.json")), serde_json::to_string_pretty(&public).unwrap()).map_err(|e| e.to_string())?;
        Ok(secret)
    }

    /// Load `<dir>/<name>.key` with its `.pub.json`.
    pub fn load(dir: &Path, name: &str) -> Result<Self, String> {
        let secret = std::fs::read_to_string(dir.join(format!("{name}.key"))).map_err(|e| format!("key `{name}`: {e}"))?;
        let public: serde_json::Value = std::fs::read_to_string(dir.join(format!("{name}.pub.json"))).ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or(format!("key `{name}`: no {name}.pub.json"))?;
        let author: Author = serde_json::from_value(public["author"].clone()).map_err(|e| e.to_string())?;
        let pkcs8 = unhex(secret.trim()).ok_or("the key file is damaged")?;
        Ed25519KeyPair::from_pkcs8(&pkcs8).map_err(|_| "the key file is damaged".to_string())?;
        Ok(SigningKey { author, pkcs8 })
    }
}

/// Where this computer's signing keys are: `<config>/kernway/keys`.
pub fn keys_dir() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("keys"))
}

/// The public keys of this computer's own signing keys (hex).
pub fn local_keys() -> Vec<String> {
    let Some(dir) = keys_dir() else { return vec![] };
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    rd.flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".pub.json"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter_map(|v| v["key"].as_str().map(str::to_string))
        .collect()
}

/// A built-in module as the signing commands see it.
pub struct Builtin {
    pub id: &'static str,
    pub version: &'static str,
    /// Its code under the repository root given to [`cli`]'s `builtins` (None: not there).
    pub source: Option<PathBuf>,
    /// Who signed it, and whether it is still what they signed.
    pub trust: Trust,
}

/// `kernway module …`: make a key, sign a module, check the built-in ones.
/// `builtins` lists the built-in modules (their code under the given
/// repository root): the caller — the program's entry point — knows which
/// modules exist; this module API does not. Returns the process exit code.
pub fn cli(args: &[String], builtins: &dyn Fn(&Path) -> Vec<Builtin>) -> i32 {
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let key_name = flag("--key").unwrap_or_else(|| "default".into());
    let Some(dir) = keys_dir() else {
        eprintln!("no config folder to keep keys in");
        return 1;
    };
    let run = || -> Result<(), String> {
        match args.first().map(String::as_str) {
            Some("keygen") => {
                let name = flag("--name").ok_or("--name \"Your Name\" is needed")?;
                let email = flag("--email").ok_or("--email you@example.com is needed")?;
                let key = SigningKey::generate(Author { name, email })?;
                let at = key.save(&dir, &key_name)?;
                println!("key `{key_name}` saved in {} (keep it secret, back it up)", at.display());
                println!("public key: {}", key.public_hex());
                Ok(())
            }
            Some("sign") => {
                let path = PathBuf::from(args.get(1).filter(|a| !a.starts_with("--")).ok_or("the module's file or folder is needed")?);
                let id = flag("--id").ok_or("--id <module id> is needed")?;
                let version = flag("--version").unwrap_or_else(|| "1.0.0".into());
                let out = flag("--out").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(format!("{id}.signature.json")));
                let key = SigningKey::load(&dir, &key_name)?;
                let s = sign(&key, &id, &version, &digest_path(&path).map_err(|e| e.to_string())?)?;
                std::fs::write(&out, serde_json::to_string_pretty(&s).unwrap() + "\n").map_err(|e| e.to_string())?;
                println!("{id} {version} signed by {} <{}>: {}", s.author.name, s.author.email, out.display());
                Ok(())
            }
            Some("sign-builtin") => {
                // From the repository root: every built-in module, into assets/module-signatures.
                let root = std::env::current_dir().map_err(|e| e.to_string())?;
                let key = SigningKey::load(&dir, &key_name)?;
                let out = root.join("assets/module-signatures");
                std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                for m in builtins(&root) {
                    let src = m.source.ok_or(format!("no source for {} here: run it from the repository root", m.id))?;
                    let s = sign(&key, m.id, m.version, &digest_path(&src).map_err(|e| e.to_string())?)?;
                    std::fs::write(out.join(format!("{}.json", m.id)), serde_json::to_string_pretty(&s).unwrap() + "\n").map_err(|e| e.to_string())?;
                    println!("{} {} signed by {} <{}>", m.id, m.version, s.author.name, s.author.email);
                }
                Ok(())
            }
            Some("verify") => {
                // --strict: fail unless every one is verified (release builds).
                let mut all = true;
                let root = std::env::current_dir().map_err(|e| e.to_string())?;
                for m in builtins(&root) {
                    all &= matches!(m.trust, Trust::Verified(_));
                    println!("{:<12} {:<8} {:<14} {}", m.id, m.version, m.trust.code(), m.trust.text());
                }
                if args.iter().any(|a| a == "--strict") && !all {
                    return Err("not every built-in module is verified".into());
                }
                Ok(())
            }
            _ => Err("usage:\n  kernway module keygen --name \"Name\" --email you@example.com [--key default]\n  kernway module sign <file|folder> --id <id> [--version 1.0.0] [--key default] [--out file]\n  kernway module sign-builtin [--key default]   (from the repository root)\n  kernway module verify [--strict]".into()),
        }
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> Author {
        Author { name: "Ada".into(), email: "ada@example.com".into() }
    }

    #[test]
    fn a_signature_names_its_author_and_shows_any_change() {
        let key = SigningKey::generate(me()).unwrap();
        let pk = key.public_hex();
        let s = sign(&key, "kit", "1.0.0", "sha256:aa").unwrap();
        assert_eq!(check(Some(&s), "kit", "1.0.0", "sha256:aa", &[pk.as_str()], &[]), Trust::Verified(me()));
        assert_eq!(check(Some(&s), "kit", "1.0.0", "sha256:aa", &[], std::slice::from_ref(&pk)), Trust::Local(me()));
        assert_eq!(check(Some(&s), "kit", "1.0.0", "sha256:aa", &[], &[]), Trust::UnknownKey(me()));
        // A file changed, or the version.
        assert_eq!(check(Some(&s), "kit", "1.0.0", "sha256:bb", &[pk.as_str()], &[]), Trust::Modified(me()));
        assert_eq!(check(Some(&s), "kit", "1.0.1", "sha256:aa", &[pk.as_str()], &[]), Trust::Modified(me()));
        // Someone put another name (or digest) on it: the signature no longer holds.
        let mut forged = s.clone();
        forged.author.name = "Mallory".into();
        assert_eq!(check(Some(&forged), "kit", "1.0.0", "sha256:aa", &[pk.as_str()], &[]), Trust::BadSignature);
        let mut forged = s.clone();
        forged.digest = "sha256:bb".into();
        assert_eq!(check(Some(&forged), "kit", "1.0.0", "sha256:bb", &[pk.as_str()], &[]), Trust::BadSignature);
        // Signed again by another key with the same name: not the publisher.
        let other = SigningKey::generate(me()).unwrap();
        let s2 = sign(&other, "kit", "1.0.0", "sha256:aa").unwrap();
        assert_eq!(check(Some(&s2), "kit", "1.0.0", "sha256:aa", &[pk.as_str()], &[]), Trust::UnknownKey(me()));
        assert_eq!(check(None, "kit", "1.0.0", "sha256:aa", &[], &[]), Trust::Unsigned);
        assert!(sign(&key, "kit", "1.0.0\nx", "d").is_err());
    }

    #[test]
    fn keys_are_saved_owner_only_and_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("kw-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let key = SigningKey::generate(me()).unwrap();
        let secret = key.save(&dir, "ada").unwrap();
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&secret).unwrap().permissions()) & 0o777, 0o600);
        assert!(key.save(&dir, "ada").is_err());
        let back = SigningKey::load(&dir, "ada").unwrap();
        assert_eq!((back.public_hex(), back.author), (key.public_hex(), me()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_digest_covers_names_and_contents() {
        let dir = std::env::temp_dir().join(format!("kw-digest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("m/sub")).unwrap();
        std::fs::write(dir.join("m/a.rs"), "a").unwrap();
        std::fs::write(dir.join("m/sub/b.rs"), "b").unwrap();
        let d1 = digest_path(&dir.join("m")).unwrap();
        std::fs::write(dir.join("m/sub/b.rs"), "c").unwrap();
        let d2 = digest_path(&dir.join("m")).unwrap();
        std::fs::rename(dir.join("m/sub/b.rs"), dir.join("m/sub/c.rs")).unwrap();
        let d3 = digest_path(&dir.join("m")).unwrap();
        assert!(d1 != d2 && d2 != d3 && d1.starts_with("sha256:"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
