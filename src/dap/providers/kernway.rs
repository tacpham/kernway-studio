//! Kernway Framework apps (KEP-0016): a "Kernway app" configuration made from
//! the project's `deploy.properties`, as IntelliJ makes a Spring Boot one.
//!
//! Debug builds the app's binary (`cargo build --bin <app.binary>`) and runs
//! it under LLDB from `app.dir`, with what `kernway dev` gives it
//! (`KW_DEV=1`, `KW_RELEASE=dev`): breakpoints in handlers stop. Running with
//! rebuild-and-hand-over on save is `kernway dev` (Run ▸ Kernway ▸ Run App) —
//! a handed-over process is a new one, which a debug session cannot follow.

use super::lldb::Lldb;
use super::{DebuggerProvider, kind_in};
use crate::dap::config::{DebugConfig, Origin, VarContext};
use crate::dap::form::Issue;
use crate::dap::transport::AdapterSpec;
use crate::kernway_app::{self, Deploy};
use anyhow::Result;
use serde_json::{Value as J, json};
use std::path::Path;

/// Provider for `"type": "kernway"`.
pub struct Kernway;

/// The configuration as LLDB takes it: a Rust program.
fn as_rust(raw: &J) -> J {
    let mut r = raw.clone();
    r["type"] = json!("rust");
    r
}

/// `path` under `ws` written with `${workspaceFolder}`, as the other detected configurations are.
fn in_workspace(path: &Path, ws: &Path) -> String {
    match path.strip_prefix(ws) {
        Ok(rest) if rest.as_os_str().is_empty() => "${workspaceFolder}".into(),
        Ok(rest) => format!("${{workspaceFolder}}/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// The "Kernway app" configuration of an app.
pub fn config_for(d: &Deploy, ws: &Path) -> J {
    // The binary is in the Cargo workspace's target/ (the outermost Cargo.toml above the app).
    let cargo = crate::kernway_keys::cargo_root(&d.dir.join("Cargo.toml")).unwrap_or_else(|| d.dir.clone());
    let program = cargo.join("target/debug").join(if cfg!(windows) { format!("{}.exe", d.binary) } else { d.binary.clone() });
    json!({
        "name": format!("Kernway app: {}", d.name),
        "type": "kernway",
        "request": "launch",
        "program": in_workspace(&program, ws),
        "args": [],
        "cwd": in_workspace(&d.dir, ws),
        "env": { "KW_DEV": "1", "KW_RELEASE": "dev" },
        "buildCommand": format!("cargo build --bin {}", d.binary),
    })
}

impl DebuggerProvider for Kernway {
    fn id(&self) -> &'static str {
        "kernway"
    }
    fn display_name(&self) -> &'static str {
        "Kernway app"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["kernway"])
    }
    fn adapter(&self, cfg: &DebugConfig) -> Result<AdapterSpec> {
        Lldb.adapter(&DebugConfig::new(as_rust(&cfg.raw), Origin::Builtin))
    }
    fn complete_args(&self, args: J, cx: &VarContext) -> J {
        let mut a = Lldb.complete_args(as_rust(&args), cx);
        // The adapter is LLDB's: it is told the type it knows.
        a["type"] = json!("lldb-dap");
        a
    }
    fn check(&self, raw: &J, cx: &VarContext) -> Vec<Issue> {
        let mut v = Lldb.check(&as_rust(raw), cx);
        if let Some(ws) = &cx.workspace
            && kernway_app::find_deploy(ws).is_none()
        {
            v.push(Issue::warning("", "no deploy.properties in this project: Run ▸ Kernway (kernway dev, build, deploy) needs one"));
        }
        v
    }
    fn prepare(&self, cfg: &DebugConfig) -> Vec<crate::dap::session::Prep> {
        Lldb.prepare(cfg)
    }
    fn templates(&self, cx: &VarContext) -> Vec<J> {
        let ws = cx.workspace.clone().unwrap_or_else(|| "/app".into());
        let d = kernway_app::find_deploy(&ws).and_then(|f| Deploy::read(&f)).unwrap_or_else(|| Deploy::parse(&ws.join(kernway_app::DEPLOY_FILE), ""));
        let mut t = config_for(&d, &ws);
        if cx.workspace.is_none() {
            t["name"] = json!("Kernway app");
            t["program"] = json!("${workspaceFolder}/target/debug/app");
            t["cwd"] = json!("${workspaceFolder}");
            t["buildCommand"] = json!("cargo build --bin app");
        }
        vec![t]
    }
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        kernway_app::find_deploy(ws).and_then(|f| Deploy::read(&f)).map(|d| vec![config_for(&d, ws)]).unwrap_or_default()
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[]
    }
    fn install_hint(&self) -> &'static str {
        "Debugged with LLDB, as Rust programs are: lldb-dap (LLVM), or CodeLLDB downloaded on first use."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_runs_from_its_folder_with_what_kernway_dev_gives_it() {
        let ws = Path::new("/p/joy");
        let d = Deploy::parse(&ws.join("deploy.properties"), "app.name = joypos\napp.port = 8080\n");
        let c = config_for(&d, ws);
        assert_eq!(c["name"], "Kernway app: joypos");
        assert_eq!(c["type"], "kernway");
        assert_eq!(c["cwd"], "${workspaceFolder}");
        assert_eq!(c["program"], if cfg!(windows) { "${workspaceFolder}/target/debug/joypos.exe" } else { "${workspaceFolder}/target/debug/joypos" });
        assert_eq!(c["buildCommand"], "cargo build --bin joypos");
        assert_eq!(c["env"], json!({ "KW_DEV": "1", "KW_RELEASE": "dev" }));
        // app.binary and app.dir are followed.
        let d = Deploy::parse(&ws.join("deploy/deploy.properties"), "app.name = pos\napp.binary = pos-server\napp.dir = ..\n");
        let c = config_for(&d, ws);
        assert_eq!(c["buildCommand"], "cargo build --bin pos-server");
        assert_eq!(c["cwd"], "${workspaceFolder}");
    }

    #[test]
    fn a_kernway_app_is_detected_in_place_of_its_plain_binary() {
        let ws = std::env::temp_dir().join(format!("kw-detect-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("Cargo.toml"), "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(ws.join("src/main.rs"), "fn main() {}\n").unwrap();
        let cx = VarContext { workspace: Some(ws.clone()), file: None };
        let names = |p: &dyn DebuggerProvider| p.detect(&cx).iter().map(|c| c["name"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>();
        assert_eq!(names(&Lldb), ["shop"], "a plain Cargo app");
        assert!(names(&Kernway).is_empty());
        std::fs::write(ws.join("deploy.properties"), "app.name = shop\napp.port = 8080\n").unwrap();
        assert_eq!(names(&Kernway), ["Kernway app: shop"]);
        assert!(names(&Lldb).is_empty(), "its binary is the Kernway app's");
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[test]
    fn lldb_debugs_it_as_rust() {
        let cfg = DebugConfig::new(json!({ "type": "kernway", "program": "/p/target/debug/x", "env": ["KW_DEV=1"] }), Origin::Builtin);
        assert_eq!(super::super::provider_for(&cfg).map(|p| p.id()), Some("kernway"));
        let a = Kernway.complete_args(cfg.raw.clone(), &VarContext { workspace: None, file: None });
        assert_eq!(a["type"], "lldb-dap");
        assert_eq!(a["env"], json!({ "KW_DEV": "1" }), "LLDB's completion ran");
        assert_eq!(a["request"], "launch");
    }
}
