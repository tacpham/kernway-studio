//! C# / F# / .NET debugging via Samsung's **netcoredbg** (MIT licensed;
//! Microsoft's vsdbg may only be used inside Microsoft products).
//!
//! What the user gets, mirroring the Java side:
//!
//! * **Zero setup debugger** — netcoredbg is looked up on PATH /
//!   `KERNWAY_NETCOREDBG`, otherwise kernway downloads the release for this
//!   OS/CPU on the first debug session into `<config dir>/kernway/tools/`
//!   ([`DotNet::prepare`]), like IntelliJ fetching its helpers.
//! * **Detected configurations** — one per runnable project of the solution
//!   (ASP.NET Core apps and console apps; libraries and tests are skipped),
//!   with the URL and environment from `launchSettings.json`
//!   ([`crate::dotnet`]). Each builds its project first (`buildCommand`), then
//!   netcoredbg launches the built `.dll`.
//! * **Form + checks** — the configuration dialog shows the fields that matter
//!   and marks in red what is missing on this machine: no `dotnet`, no SDK new
//!   enough for the project's target framework.
//!
//! netcoredbg speaks DAP on stdin/stdout with `--interpreter=vscode`; attach
//! takes a `processId`.

use super::{DebuggerProvider, kind_in, missing, which};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::{Field, Issue, Kind, Suggestion};
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};

/// Provider for `"type": "coreclr"` (also `clr`, `dotnet`, `csharp`, `netcoredbg`).
pub struct DotNet;

const HINT: &str = "kernway downloads netcoredbg automatically on the first debug session (or install it from https://github.com/Samsung/netcoredbg/releases and put it on PATH / set KERNWAY_NETCOREDBG)";

/// `<config dir>/kernway/tools/netcoredbg/netcoredbg[.exe]`.
fn bundled() -> Option<PathBuf> {
    Some(crate::settings::config_dir()?.join("tools").join("netcoredbg").join(if cfg!(windows) { "netcoredbg.exe" } else { "netcoredbg" }))
}

/// An installed netcoredbg (PATH, override, or kernway's own copy).
pub fn netcoredbg() -> Option<PathBuf> {
    which(&["netcoredbg"], "KERNWAY_NETCOREDBG").or_else(|| bundled().filter(|p| p.is_file()))
}

/// Download (pinned and verified: tools/manifest.json) and unpack netcoredbg
/// into kernway's tools folder.
fn install(log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let target = bundled().ok_or("no config directory")?;
    let tools = target.parent().and_then(Path::parent).ok_or("bad tools path")?.to_path_buf();
    log("Downloading the .NET debugger (netcoredbg) — once…".into());
    let archive = crate::tools::fetch("netcoredbg", &crate::tools::target(), &tools.join("downloads"), log)?;
    // The archives contain a `netcoredbg/` folder. tar handles .tar.gz everywhere
    // and .zip on macOS/Windows (bsdtar); unzip as a fallback on Linux.
    let mut ok = studio_sys::process::command("tar").arg("-xf").arg(&archive).arg("-C").arg(&tools).status().is_ok_and(|s| s.success());
    if !ok && archive.extension().is_some_and(|e| e == "zip") {
        ok = studio_sys::process::command("unzip").arg("-oq").arg(&archive).arg("-d").arg(&tools).status().is_ok_and(|s| s.success());
    }
    if !ok || !target.is_file() {
        return Err(format!("could not unpack {} into {}", archive.display(), tools.display()));
    }
    log(format!("netcoredbg {} installed: {}", crate::tools::version("netcoredbg").unwrap_or(""), target.display()));
    Ok(target)
}

impl DebuggerProvider for DotNet {
    fn id(&self) -> &'static str {
        "dotnet"
    }
    fn display_name(&self) -> &'static str {
        ".NET / C# (netcoredbg)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["coreclr", "clr", "dotnet", "csharp", "netcoredbg"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        // Not installed yet: point at kernway's copy, which `prepare` downloads first.
        let exe = netcoredbg().or_else(bundled).ok_or_else(|| missing("netcoredbg", HINT))?;
        Ok(AdapterSpec::Stdio { command: exe.display().to_string(), args: vec!["--interpreter=vscode".into()], cwd: None })
    }
    fn prepare(&self, _cfg: &DebugConfig) -> Vec<crate::dap::session::Prep> {
        if netcoredbg().is_some() {
            return vec![];
        }
        vec![Box::new(|log: &dyn Fn(String)| install(log).map(|_| ()))]
    }
    fn complete_args(&self, mut args: J, cx: &VarContext) -> J {
        if args["request"] == "launch" {
            if args.get("cwd").is_none()
                && let Some(ws) = &cx.workspace
            {
                args["cwd"] = json!(ws);
            }
            // netcoredbg runs a .dll through the dotnet host it finds on PATH;
            // make sure the one kernway found is reachable.
            if let Some(dir) = crate::dotnet::dotnet_exe().and_then(|d| d.parent().map(Path::to_path_buf)) {
                let mut env = args["env"].as_object().cloned().unwrap_or_default();
                env.entry("DOTNET_ROOT").or_insert(json!(dir.display().to_string()));
                args["env"] = J::Object(env);
            }
            if args.get("justMyCode").is_none() {
                args["justMyCode"] = json!(true);
            }
        }
        args
    }
    fn form(&self, raw: &J, _cx: &VarContext) -> Vec<Field> {
        let mut f = vec![Field::new("name", "Name", Kind::Text).required()];
        if raw["request"] == "attach" {
            f.push(Field::new("processId", "Process ID", Kind::Number).required().help("ps / Task Manager: the dotnet process of your app"));
            return f;
        }
        f.push(Field::new("program", "Assembly (.dll)", Kind::File).required().hint("bin/Debug/net8.0/App.dll").help("The built assembly netcoredbg runs"));
        f.push(Field::new("buildCommand", "Before launch: build", Kind::Text).hint("dotnet build \"src/Api\"").help("Run in the project folder before every debug session; empty = don't build"));
        f.push(Field::new("cwd", "Working directory", Kind::Dir).hint("the project folder"));
        f.push(Field::new("args", "Program arguments", Kind::List).hint("one per line"));
        f.push(Field::new("env", "Environment", Kind::Env).hint("ASPNETCORE_URLS=http://localhost:5000\nASPNETCORE_ENVIRONMENT=Development"));
        f.push(Field::new("justMyCode", "Just my code", Kind::Choice(vec![("", "Yes (default)"), ("false", "No — step into libraries")])));
        f.push(Field::new("stopAtEntry", "Stop at entry", Kind::Choice(vec![("", "No"), ("true", "Yes")])));
        f
    }
    fn group(&self, raw: &J) -> String {
        if raw["request"] == "attach" {
            ".NET Attach"
        } else if raw["framework"] == "aspnetcore" {
            "ASP.NET Core"
        } else {
            ".NET"
        }
        .into()
    }
    fn check(&self, raw: &J, cx: &VarContext) -> Vec<Issue> {
        let mut out = vec![];
        // WinForms / WPF / .NET Framework off Windows: cannot run here at all.
        if raw["request"] == "launch"
            && let Some(ws) = &cx.workspace
        {
            let c = crate::dap::compat::dotnet(ws, crate::dap::compat::Os::current());
            if !c.is_empty() {
                return c;
            }
        }
        let Some(_dotnet) = crate::dotnet::dotnet_exe() else {
            out.push(Issue::error("program", "dotnet was not found — install the .NET SDK (https://dot.net) or set DOTNET_ROOT"));
            return out;
        };
        if raw["request"] == "launch" {
            let tfm = raw["targetFramework"].as_str().unwrap_or("");
            let sdks = crate::dotnet::sdks();
            if !tfm.is_empty() && crate::dotnet::sdk_for(tfm, &sdks).is_none() {
                let have = if sdks.is_empty() { "none".to_string() } else { sdks.join(", ") };
                out.push(Issue::error("buildCommand", format!("{tfm} needs a .NET {} SDK or newer (installed: {have}) — https://dot.net", crate::dotnet::tfm_major(tfm).unwrap_or(0))));
            }
            let program = crate::dap::config::substitute(&raw["program"], cx);
            if let Some(p) = program.as_str()
                && raw["buildCommand"].as_str().is_none_or(|b| b.trim().is_empty())
                && !Path::new(p).is_file()
            {
                out.push(Issue::error("program", "not built yet — build the project or fill in “Before launch: build”"));
            }
        }
        if netcoredbg().is_none() {
            out.push(Issue::warning("name", "netcoredbg will be downloaded on the first debug session"));
        }
        out
    }
    fn suggest(&self, key: &str, _raw: &J, cx: &VarContext) -> Vec<Suggestion> {
        let Some(ws) = &cx.workspace else { return vec![] };
        let ps = crate::dotnet::projects(ws);
        match key {
            "program" => ps.iter().filter(|p| p.runnable()).map(|p| Suggestion { value: format!("${{workspaceFolder}}/{}", p.output_dll()), label: p.name.clone() }).collect(),
            "buildCommand" => ps.iter().map(|p| Suggestion { value: format!("dotnet build \"{}\"", p.dir), label: p.name.clone() }).collect(),
            _ => vec![],
        }
    }
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        crate::dotnet::projects(ws).iter().filter(|p| p.runnable()).map(launch_config).collect()
    }
    fn templates(&self, cx: &VarContext) -> Vec<J> {
        let mut v: Vec<J> = cx.workspace.as_deref().map(|ws| crate::dotnet::projects(ws).iter().filter(|p| p.runnable()).map(launch_config).collect()).unwrap_or_default();
        if v.is_empty() {
            v.push(json!({ "name": ".NET Launch", "type": "coreclr", "request": "launch", "program": "${workspaceFolder}/bin/Debug/net8.0/App.dll",
                           "buildCommand": "dotnet build", "cwd": "${workspaceFolder}" }));
        }
        v.push(json!({ "name": ".NET Attach", "type": "coreclr", "request": "attach", "processId": 0 }));
        v
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["cs", "fs", "vb", "csproj", "razor"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}

/// Run/debug configuration for one project: build it, launch its .dll with the
/// launchSettings.json URL and environment.
pub fn launch_config(p: &crate::dotnet::Project) -> J {
    let dir = if p.dir == "." { "${workspaceFolder}".to_string() } else { format!("${{workspaceFolder}}/{}", p.dir) };
    let mut env = serde_json::Map::new();
    for (k, v) in &p.env {
        env.insert(k.clone(), json!(v));
    }
    // Under a debugger the Debug logging provider repeats every log line through
    // the debugger channel; the console already shows them once.
    env.entry("Logging__Debug__LogLevel__Default").or_insert(json!("None"));
    if p.web {
        env.entry("ASPNETCORE_ENVIRONMENT").or_insert(json!("Development"));
        if let Some(u) = &p.url {
            env.entry("ASPNETCORE_URLS").or_insert(json!(u));
        }
    }
    let mut c = json!({
        "name": format!("{}{}", if p.web { "ASP.NET: " } else { ".NET: " }, p.name),
        "type": "coreclr",
        "request": "launch",
        "program": format!("${{workspaceFolder}}/{}", p.output_dll()),
        "buildCommand": format!("dotnet build \"{}\"", p.dir),
        "cwd": dir,
        "env": env,
        "targetFramework": p.tfm,
    });
    if p.web {
        c["framework"] = json!("aspnetcore");
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_from_project() {
        let p = crate::dotnet::Project {
            name: "Api".into(),
            file: "src/Api/Api.csproj".into(),
            dir: "src/Api".into(),
            tfm: "net8.0".into(),
            assembly: "Api".into(),
            web: true,
            url: Some("http://localhost:5001".into()),
            ..Default::default()
        };
        let c = launch_config(&p);
        assert_eq!(c["name"], "ASP.NET: Api");
        assert_eq!(c["program"], "${workspaceFolder}/src/Api/bin/Debug/net8.0/Api.dll");
        assert_eq!(c["buildCommand"], "dotnet build \"src/Api\"");
        assert_eq!(c["env"]["ASPNETCORE_URLS"], "http://localhost:5001");
        assert_eq!(DotNet.group(&c), "ASP.NET Core");
        assert!(crate::tools::tool("netcoredbg").is_some_and(|t| t["assets"].get("macos-aarch64").is_some()), "netcoredbg pinned in tools/manifest.json");
    }
}
