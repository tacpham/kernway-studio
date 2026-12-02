//! Go via Delve's DAP server (`dlv dap`, spoken over TCP).
//!
//! * `dlv dap` listens on a socket, so the provider returns
//!   [`AdapterSpec::SpawnTcp`]: the transport picks a free port, puts it in
//!   for `${port}` and connects once Delve is up.
//! * **The Go toolchain** is found like an IDE does: `GOROOT`, PATH, then
//!   the usual places (`/usr/local/go`, Homebrew, `~/go`, `~/sdk/go*`).
//! * **Delve**: `KERNWAY_DLV`, PATH, `$GOPATH/bin` / `~/go/bin`, else
//!   kernway's own copy, built once with that toolchain on the first debug
//!   session (`go install github.com/go-delve/delve/cmd/dlv@<pinned>` into
//!   kernway's tools folder).
//! * **Before Debug**: no Go toolchain, or a Go older than Delve needs, are
//!   errors. **Configurations**: one per `main` package of the module.

use super::{DebuggerProvider, kind_in, missing, which};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::Issue;
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};

/// Provider for `"type": "go"` (also `delve`, `dlv`).
pub struct Go;

/// kernway's own Delve, and the oldest Go that builds it.
pub const DLV_VERSION: &str = "v1.27.2";
const MIN_GO: (u32, u32) = (1, 25);

const HINT: &str = "Install Go (https://go.dev/dl) — kernway builds the debugger (Delve) itself on the first debug session";

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_default()
}

/// The `go` command.
pub fn go_exe() -> Option<PathBuf> {
    if let Ok(r) = std::env::var("GOROOT") {
        let p = PathBuf::from(r).join("bin").join(exe("go"));
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(p) = which(&["go"], "KERNWAY_GO") {
        return Some(p);
    }
    let mut dirs = vec![PathBuf::from("/usr/local/go/bin"), PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin"), PathBuf::from("C:\\Program Files\\Go\\bin"), home().join("go/bin")];
    // `go install golang.org/dl/go1.x` puts toolchains in ~/sdk.
    if let Ok(rd) = std::fs::read_dir(home().join("sdk")) {
        let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("bin")).collect();
        v.sort();
        dirs.extend(v.into_iter().rev());
    }
    dirs.into_iter().map(|d| d.join(exe("go"))).find(|p| p.is_file())
}

/// (1, 23) from `go version go1.23.4 darwin/arm64`.
pub fn go_version(go: &Path) -> Option<(u32, u32)> {
    let o = studio_sys::process::command(go).arg("version").output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout);
    let v = t.split_whitespace().find_map(|w| w.strip_prefix("go").filter(|r| r.starts_with(|c: char| c.is_ascii_digit())))?;
    let mut it = v.split('.').map(|x| x.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u32>().ok());
    Some((it.next()??, it.next().flatten().unwrap_or(0)))
}

/// `<config dir>/tools/dlv/<version>` (holds `dlv`).
pub fn tools_dir() -> Option<PathBuf> {
    Some(crate::settings::config_dir()?.join("tools").join("dlv").join(DLV_VERSION))
}

/// Delve: the override, PATH, GOPATH/bin, then kernway's copy.
pub fn dlv() -> Option<PathBuf> {
    if let Some(p) = which(&["dlv"], "KERNWAY_DLV") {
        return Some(p);
    }
    let gopath = std::env::var_os("GOPATH").map(PathBuf::from).unwrap_or_else(|| home().join("go"));
    [gopath.join("bin").join(exe("dlv")), tools_dir().map(|d| d.join(exe("dlv"))).unwrap_or_default()].into_iter().find(|p| p.is_file())
}

/// Build kernway's Delve with `go` (once).
pub fn install(go: &Path, log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let dir = tools_dir().ok_or("no config directory")?;
    let bin = dir.join(exe("dlv"));
    if bin.is_file() {
        return Ok(bin);
    }
    log(format!("Building the Go debugger (Delve {DLV_VERSION}) into kernway's tools — once…"));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let o = studio_sys::process::command(go)
        .args(["install", &format!("github.com/go-delve/delve/cmd/dlv@{DLV_VERSION}")])
        .env("GOBIN", &dir)
        .env("CGO_ENABLED", "0")
        .output()
        .map_err(|e| format!("{}: {e}", go.display()))?;
    if !o.status.success() || !bin.is_file() {
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        return Err(format!("could not build Delve: {}", err.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("go install failed")));
    }
    log(format!("Delve {DLV_VERSION} installed: {}", bin.display()));
    Ok(bin)
}

/// `main` packages of a Go module (folders relative to it, `.` first).
pub fn main_packages(ws: &Path) -> Vec<String> {
    let mut v = vec![];
    let mut stack = vec![ws.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        let mut has_main = false;
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !name.starts_with('.') && !matches!(name.as_str(), "vendor" | "testdata" | "node_modules") {
                    stack.push(p);
                }
            } else if name.ends_with(".go") && !name.ends_with("_test.go") && !has_main {
                let t = std::fs::read_to_string(&p).unwrap_or_default();
                has_main = t.lines().any(|l| l.trim() == "package main") && t.contains("func main()");
            }
        }
        if has_main {
            let rel = d.strip_prefix(ws).map(|r| r.display().to_string()).unwrap_or_default();
            v.push(if rel.is_empty() { ".".to_string() } else { rel });
        }
    }
    v.sort_by_key(|p| (p != ".", p.clone()));
    v
}

impl DebuggerProvider for Go {
    fn id(&self) -> &'static str {
        "go"
    }
    fn display_name(&self) -> &'static str {
        "Go (Delve)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["go", "delve", "dlv"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        // Not built yet: kernway's copy, which `prepare` builds first.
        let dlv = dlv().or_else(|| tools_dir().map(|d| d.join(exe("dlv")))).ok_or_else(|| missing("dlv", HINT))?;
        Ok(AdapterSpec::SpawnTcp { command: dlv.display().to_string(), args: vec!["dap".into(), "--listen=127.0.0.1:${port}".into()], cwd: None })
    }
    fn prepare(&self, _cfg: &DebugConfig) -> Vec<crate::dap::session::Prep> {
        let mut v: Vec<crate::dap::session::Prep> = vec![];
        if dlv().is_none()
            && let Some(go) = go_exe()
        {
            v.push(Box::new(move |log: &dyn Fn(String)| install(&go, log).map(|_| ())));
        }
        // Delve debugs through Apple's debugserver, as LLDB does: the same password prompt.
        if super::lldb::macos_developer_mode() == Some(false) {
            v.push(Box::new(|log: &dyn Fn(String)| {
                log(DEV_MODE_NOTE.to_string());
                Ok(())
            }));
        }
        v
    }
    fn check(&self, raw: &J, cx: &VarContext) -> Vec<Issue> {
        let mut v = vec![];
        if super::lldb::macos_developer_mode() == Some(false) {
            v.push(Issue::warning("", DEV_MODE_NOTE));
        }
        let Some(go) = go_exe() else {
            v.push(Issue::error("", "Go was not found — install Go (https://go.dev/dl) or set GOROOT"));
            return v;
        };
        match go_version(&go) {
            None => v.push(Issue::error("", format!("{} does not run", go.display()))),
            Some(ver) if ver < MIN_GO && dlv().is_none() => v.push(Issue::error("", format!("Go {}.{} is too old to build the debugger (Delve {DLV_VERSION} needs Go {}.{}+) — update Go or install dlv yourself", ver.0, ver.1, MIN_GO.0, MIN_GO.1))),
            Some(_) => {}
        }
        if raw["request"] == "launch" {
            let program = crate::dap::config::substitute(&raw["program"], cx);
            if let Some(p) = program.as_str().filter(|p| !p.contains("${") && !p.is_empty())
                && !Path::new(p).exists()
            {
                v.push(Issue::error("program", format!("{p} does not exist")));
            }
        }
        if v.is_empty() && dlv().is_none() {
            v.push(Issue::warning("", format!("the debugger (Delve {DLV_VERSION}) will be built into kernway's tools on the first debug session")));
        }
        v
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![
            json!({ "name": "Go: Launch Package", "type": "go", "request": "launch", "mode": "debug", "program": "${workspaceFolder}" }),
            json!({ "name": "Go: Test Package", "type": "go", "request": "launch", "mode": "test", "program": "${workspaceFolder}" }),
        ]
    }
    /// One configuration per `main` package of the module (`go.mod`).
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        if !ws.join("go.mod").is_file() {
            return vec![];
        }
        main_packages(ws)
            .into_iter()
            .map(|p| {
                let (name, program) = if p == "." {
                    (ws.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "main".into()), "${workspaceFolder}".to_string())
                } else {
                    (p.rsplit('/').next().unwrap_or(&p).to_string(), format!("${{workspaceFolder}}/{p}"))
                };
                json!({ "name": format!("Go: {name}"), "type": "go", "request": "launch", "mode": "debug", "program": program })
            })
            .collect()
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["go"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_packages_become_configurations() {
        let d = std::env::temp_dir().join(format!("kw-go-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (p, t) in [("go.mod", "module shop\n"), ("main.go", "package main\nfunc main() {}\n"), ("cmd/worker/w.go", "package main\n\nfunc main() {}\n"), ("lib/l.go", "package lib\n"), ("cmd/worker/w_test.go", "package main\n")] {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        assert_eq!(main_packages(&d), [".", "cmd/worker"]);
        let c = Go.detect(&VarContext { workspace: Some(d.clone()), file: None });
        assert_eq!(c.len(), 2);
        assert_eq!(c[1]["name"], "Go: worker");
        assert_eq!(c[1]["program"], "${workspaceFolder}/cmd/worker");
    }

    #[test]
    fn go_is_needed_before_debug() {
        let cx = VarContext { workspace: None, file: None };
        let v = Go.check(&json!({ "type": "go", "request": "launch", "program": "/no/such/dir" }), &cx);
        match go_exe() {
            None => assert!(v[0].error && v[0].message.starts_with("Go was not found"), "{:?}", v.iter().map(|i| &i.message).collect::<Vec<_>>()),
            Some(_) => assert!(v.iter().any(|i| i.message.contains("/no/such/dir does not exist"))),
        }
    }
}

const DEV_MODE_NOTE: &str = "Developer Mode is off on this Mac: macOS will ask for an administrator password (\"Developer Tools Access\") before Delve can debug the program (it uses Apple's debugserver). To stop the prompts, run once in a terminal: sudo DevToolsSecurity -enable";
