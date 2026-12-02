//! Shell scripts (sh / bash / zsh, PowerShell): kernway's simulator
//! (`crate::shellsim`), in-process ([`AdapterSpec::Builtin`]).
//! Steps through a script without letting it change anything: read-only
//! commands run on the target (this machine, a Remote Host, a container),
//! the others are previewed and never run.
//!
//! `"simulate": false` is Debug (runs for real): bash or pwsh itself runs
//! the script on this computer, stepped the same way (`crate::shellsim::real`,
//! `crate::shellsim::real_ps`).

use super::{DebuggerProvider, kind_in};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::{Issue, Suggestion};
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};

/// Provider for `"type": "shell"` (also `bash`, `sh`, `powershell`, `pwsh`).
pub struct Shell;

const HINT: &str = "Built in. Read-only commands run where the script would (this machine, a Remote Host over SSH, or a Docker container); commands that change something are previewed, never run.";

/// A PowerShell script (by the configuration's `shell`, its extension or its first line)?
fn is_powershell(raw: &J, path: &std::path::Path) -> bool {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    crate::shellsim::Dialect::detect(raw["shell"].as_str(), path, &text) == crate::shellsim::Dialect::PowerShell
}

impl DebuggerProvider for Shell {
    fn id(&self) -> &'static str {
        "shell"
    }
    fn display_name(&self) -> &'static str {
        "Shell script (simulated)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["shell", "bash", "sh", "zsh", "powershell", "pwsh"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        Ok(crate::shellsim::adapter::spec())
    }
    fn complete_args(&self, mut args: J, cx: &VarContext) -> J {
        if args.get("request").is_none() {
            args["request"] = json!("launch");
        }
        if args["program"].as_str().unwrap_or("").is_empty()
            && let Some(f) = &cx.file
        {
            args["program"] = json!(f.display().to_string());
        }
        args
    }
    fn check(&self, raw: &J, _cx: &VarContext) -> Vec<Issue> {
        let mut v = vec![];
        let program = crate::dap::config::substitute(&raw["program"], _cx);
        if let Some(p) = program.as_str().filter(|p| !p.is_empty()) {
            if !std::path::Path::new(p).is_file() {
                v.push(Issue::error("program", format!("{p} does not exist")));
            }
            v.extend(crate::dap::compat::powershell(std::path::Path::new(p), crate::dap::compat::Os::current()));
            if raw["simulate"].as_bool() == Some(false) {
                let ps = is_powershell(raw, std::path::Path::new(p));
                if ps && crate::shellsim::real_ps::pwsh().is_none() {
                    v.push(Issue::error("simulate", "Debug (runs for real) needs PowerShell (pwsh) on this computer — https://aka.ms/powershell, or simulate the script instead"));
                } else if !ps && crate::dap::providers::which(&["bash"], "").is_none() {
                    v.push(Issue::error("simulate", "Debug (runs for real) needs bash on this computer — simulate the script instead"));
                }
            }
        }
        if raw["program"].as_str().unwrap_or("").is_empty() {
            v.push(Issue::error("program", "the script to simulate (e.g. ${workspaceFolder}/deploy.sh)"));
        }
        match crate::shellsim::target::Place::parse(raw["target"].as_str().unwrap_or("local")) {
            Err(e) => v.push(Issue::error("target", e)),
            Ok(crate::shellsim::target::Place::Ssh(h)) if !crate::shellsim::target::host_names().contains(&h) => {
                v.push(Issue::error("target", format!("no Remote Host named \"{h}\" in this project")));
            }
            Ok(_) => {}
        }
        v
    }
    fn suggest(&self, key: &str, _raw: &J, _cx: &VarContext) -> Vec<Suggestion> {
        match key {
            "target" => std::iter::once("local".to_string())
                .chain(crate::shellsim::target::host_names().into_iter().map(|h| format!("ssh:{h}")))
                .map(|v| Suggestion { label: v.clone(), value: v })
                .collect(),
            "shell" => ["bash", "sh", "zsh", "pwsh"].iter().map(|s| Suggestion { value: s.to_string(), label: s.to_string() }).collect(),
            _ => vec![],
        }
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![json!({
            "name": "Simulate script", "type": "shell", "request": "launch",
            "program": "${file}", "args": [], "target": "local", "input": [], "stopOnEntry": true
        })]
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["sh", "bash", "zsh", "ksh", "ps1", "psm1"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}
