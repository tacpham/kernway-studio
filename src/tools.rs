//! External tools installed on demand (language servers, netcoredbg…),
//! pinned and verified: `tools/manifest.json` (compiled in, written by
//! `scripts/tools-manifest.py`) gives, per tool and OS/CPU, the version, the
//! upstream URL, the file in kernway's own mirror and its SHA-256.
//!
//! A download comes from kernway's mirror first (a GitHub release that keeps
//! every version — tools never disappear from under users), then from
//! upstream; either way it must match the recorded SHA-256 before it is used.
//! Licences: `tools/licenses/`, THIRD-PARTY-NOTICES.md.

use serde_json::Value as J;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MANIFEST: &str = include_str!("../tools/manifest.json");

pub fn manifest() -> &'static J {
    static M: OnceLock<J> = OnceLock::new();
    M.get_or_init(|| serde_json::from_str(MANIFEST).unwrap_or(J::Null))
}

/// This computer's key in the manifest (`macos-aarch64`, `linux-x86_64`, …).
pub fn target() -> String {
    let os = match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        _ => "linux",
    };
    let arch = if std::env::consts::ARCH == "aarch64" { "aarch64" } else { "x86_64" };
    format!("{os}-{arch}")
}

/// The manifest entry of a tool.
pub fn tool(name: &str) -> Option<&'static J> {
    manifest()["tools"].get(name)
}

pub fn version(name: &str) -> Option<&'static str> {
    tool(name)?["version"].as_str()
}

/// kernway's mirror (base URL, no trailing slash): `KERNWAY_TOOLS_MIRROR` or the manifest's.
fn mirror() -> Option<String> {
    let m = std::env::var("KERNWAY_TOOLS_MIRROR").ok().filter(|s| !s.is_empty()).or_else(|| manifest()["mirror"].as_str().map(str::to_string))?;
    let m = m.trim_end_matches('/').to_string();
    (!m.is_empty()).then_some(m)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, data);
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn curl(url: &str, out: &Path) -> Result<(), String> {
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    let o = studio_sys::process::command(curl).args(["-fsSL", "--retry", "2", "-o"]).arg(out).arg(url).output().map_err(|e| format!("cannot run curl: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(format!("{url}: {}", String::from_utf8_lossy(&o.stderr).trim())) }
}

/// Download the asset `key` of tool `name` (the OS/CPU key, `any`, or another
/// key such as `dotnet8`) into `dir`, verified. Returns the file.
pub fn fetch(name: &str, key: &str, dir: &Path, log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let t = tool(name).ok_or_else(|| format!("{name} is not in the tools manifest"))?;
    let a = t["assets"].get(key).ok_or_else(|| format!("{name} {} has no build for {key}", t["version"].as_str().unwrap_or("")))?;
    let file = a["file"].as_str().ok_or("bad manifest entry")?;
    let want = a["sha256"].as_str();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let out = dir.join(file);
    let mut sources = vec![];
    if let Some(m) = mirror() {
        sources.push((format!("{m}/{file}"), "kernway mirror"));
    }
    if let Some(u) = a["upstream"].as_str() {
        sources.push((u.to_string(), "upstream"));
    }
    if sources.is_empty() {
        return Err(format!("{name}: no download source for {key}"));
    }
    download_verified(name, t["version"].as_str().unwrap_or(""), &sources, &out, want, log)
}

/// Try each (url, label) in turn; keep the first file matching `want`.
fn download_verified(name: &str, version: &str, sources: &[(String, &str)], out: &Path, want: Option<&str>, log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let mut errors = vec![];
    for (url, label) in sources {
        log(format!("Downloading {name} {version} ({label})…"));
        if let Err(e) = curl(url, out) {
            errors.push(e);
            continue;
        }
        let data = std::fs::read(out).map_err(|e| e.to_string())?;
        match want {
            Some(h) if sha256_hex(&data) != h => {
                let _ = std::fs::remove_file(out);
                errors.push(format!("{url}: SHA-256 mismatch (the file is not the pinned one)"));
            }
            // No checksum recorded (a mirror-built binary): only from our mirror.
            None if *label != "kernway mirror" => {
                let _ = std::fs::remove_file(out);
                errors.push(format!("{url}: no checksum recorded"));
            }
            _ => return Ok(out.to_path_buf()),
        }
    }
    Err(errors.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_is_complete() {
        let m = manifest();
        for name in ["rust-analyzer", "pyright", "typescript-language-server", "typescript", "jdtls", "csharp-ls", "gopls", "netcoredbg", "codelldb"] {
            let t = tool(name).unwrap_or_else(|| panic!("{name} missing"));
            assert!(t["version"].is_string() && t["license"].is_string(), "{name}");
            for (k, a) in t["assets"].as_object().unwrap() {
                assert!(a["file"].is_string(), "{name}/{k}");
                if a["upstream"].is_string() {
                    assert_eq!(a["sha256"].as_str().map(str::len), Some(64), "{name}/{k}: pinned upstream files have a checksum");
                }
            }
            // A licence file for every tool.
            let lic = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/licenses").join(name);
            assert!(std::fs::read_dir(&lic).is_ok_and(|mut d| d.next().is_some()), "{name}: licence in {}", lic.display());
        }
        assert!(m["tools"]["rust-analyzer"]["assets"].get(target()).is_some(), "this machine is covered");
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn a_tampered_file_is_refused_and_the_next_source_is_tried() {
        let dir = std::env::temp_dir().join(format!("kw-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (bad, good) = (dir.join("bad.bin"), dir.join("good.bin"));
        std::fs::write(&bad, b"tampered").unwrap();
        std::fs::write(&good, b"the pinned file").unwrap();
        let want = sha256_hex(b"the pinned file");
        let url = |p: &Path| format!("file://{}", p.display());
        let out = dir.join("out.bin");
        // Only the tampered copy: refused, nothing left on disk.
        let e = download_verified("t", "1", &[(url(&bad), "kernway mirror")], &out, Some(&want), &|_| {}).unwrap_err();
        assert!(e.contains("SHA-256 mismatch") && !out.exists(), "{e}");
        // Tampered mirror, good upstream: the upstream file is kept.
        let p = download_verified("t", "1", &[(url(&bad), "kernway mirror"), (url(&good), "upstream")], &out, Some(&want), &|_| {}).unwrap();
        assert_eq!(std::fs::read(p).unwrap(), b"the pinned file");
        // No checksum: accepted from the mirror only.
        assert!(download_verified("t", "1", &[(url(&good), "upstream")], &out, None, &|_| {}).is_err());
        assert!(download_verified("t", "1", &[(url(&good), "kernway mirror")], &out, None, &|_| {}).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
