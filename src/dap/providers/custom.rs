//! Any other language: name the adapter yourself in the configuration.
//!
//! Any configuration with a `"kernway.adapter"` object is routed here, whatever
//! its `type` (the provider is registered first so it always wins). The object
//! is client-only and is stripped before the arguments reach the adapter.
//!
//! ```jsonc
//! "kernway.adapter": { "command": "my-dap", "args": ["--stdio"] }          // stdio
//! "kernway.adapter": { "host": "127.0.0.1", "port": 4711 }                 // already listening
//! "kernway.adapter": { "command": "x-dap", "args": ["--port", "${port}"], "transport": "tcp" }
//! ```

use super::DebuggerProvider;
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::transport::AdapterSpec;
use anyhow::{Result, anyhow};
use serde_json::Value as J;

/// Provider for configurations carrying an explicit `"kernway.adapter"`.
pub struct Custom;

impl DebuggerProvider for Custom {
    fn id(&self) -> &'static str {
        "custom"
    }
    fn display_name(&self) -> &'static str {
        "Custom DAP adapter"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        cfg.raw.get("kernway.adapter").is_some_and(|a| a.is_object())
    }
    fn adapter(&self, cfg: &DebugConfig) -> Result<AdapterSpec> {
        let a = &cfg.raw["kernway.adapter"];
        let args: Vec<String> = a["args"].as_array().map(|v| v.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
        let cwd = a["cwd"].as_str().map(Into::into);
        // `command` + `"transport": "tcp"` → spawn then connect; `command` alone
        // → stdio; `port` alone → connect to an adapter that is already running.
        match (a["command"].as_str(), a["port"].as_u64()) {
            (Some(cmd), _) if a["transport"] == "tcp" => Ok(AdapterSpec::SpawnTcp { command: cmd.into(), args, cwd }),
            (Some(cmd), _) => Ok(AdapterSpec::Stdio { command: cmd.into(), args, cwd }),
            (None, Some(port)) => Ok(AdapterSpec::Tcp { host: a["host"].as_str().unwrap_or("127.0.0.1").into(), port: port as u16 }),
            _ => Err(anyhow!("\"kernway.adapter\" needs \"command\" (stdio/tcp) or \"port\"")),
        }
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![serde_json::json!({
            "name": "Custom adapter", "type": "custom", "request": "launch",
            "kernway.adapter": { "command": "my-debug-adapter", "args": [] }
        })]
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[]
    }
    fn install_hint(&self) -> &'static str {
        "Point \"kernway.adapter\" at any Debug Adapter Protocol server"
    }
}
