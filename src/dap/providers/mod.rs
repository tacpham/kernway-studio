//! Language plug-ins. The generic DAP client never knows about languages;
//! everything language-specific is a [`DebuggerProvider`] implementation.
//! Adding a language = add one file implementing this trait + register it.
//!
//! ## What a provider decides
//! The Debug Adapter Protocol already standardises *talking* to a debugger,
//! so a provider only answers the questions DAP leaves open:
//! * **routing** – does this `launch.json` configuration belong to me
//!   ([`DebuggerProvider::handles`], usually by its `type`)?
//! * **adapter** – which program speaks DAP for this language and how to
//!   reach it ([`DebuggerProvider::adapter`] → an [`AdapterSpec`]: built-in,
//!   stdio child, TCP, or spawn-then-TCP);
//! * **defaults** – fill in arguments the adapter needs but users omit
//!   ([`DebuggerProvider::complete_args`]);
//! * **onboarding** – starter templates, auto-detected configurations and an
//!   install hint when the adapter is not on PATH.
//!
//! ## Shipped providers
//! | file | `type` | adapter |
//! |---|---|---|
//! | `java.rs`   | `java`, `kotlin`, `jdwp` | kernway's built-in JDWP → DAP adapter (in-process) |
//! | `dotnet.rs` | `coreclr`, `dotnet`, … | `netcoredbg --interpreter=vscode` |
//! | `python.rs` | `debugpy`, `python` | `python -m debugpy.adapter` |
//! | `node.rs`   | `node`, `pwa-node` | vscode-js-debug's DAP server (JavaScript, TypeScript; child sessions) |
//! | `go.rs`     | `go`, `dlv` | `dlv dap` over TCP (Delve) |
//! | `lldb.rs`   | `lldb-dap`, `lldb`, `rust`, `cpp`, `c` | `lldb-dap` (C, C++, Rust, Swift) |
//! | `kernway.rs` | `kernway` | LLDB's, for a Kernway app made from its `deploy.properties` |
//! | `sql.rs`    | `sql`, `plsql` | kernway's SQL / PL/SQL simulator (in-process; Oracle, MySQL) |
//! | `custom.rs` | any, if `"kernway.adapter"` is set | whatever it names |
//!
//! ## Adding a language
//! Create `mylang.rs` with a unit struct implementing [`DebuggerProvider`],
//! add `mod mylang;` and push it into [`registry`]. Use [`which`] to find the
//! adapter (with an env-var override), and return [`AdapterSpec::Stdio`] for
//! the common case of an adapter that talks DAP on stdin/stdout. Nothing else
//! in kernway needs to change.

mod compound;
mod custom;
pub mod dotnet;
mod go;
mod java;
pub mod java_env;
mod jvm_langs;
mod kernway;
pub mod lldb;
pub mod node;
mod python;
mod ruby;
mod shell;
mod sql;

use super::config::{DebugConfig, VarContext};
use super::transport::AdapterSpec;
use anyhow::Result;
use crate::dap::form::{Field, Issue, Suggestion};
use serde_json::Value as J;
use std::sync::OnceLock;

/// Everything language-specific about debugging one family of configurations.
pub trait DebuggerProvider: Send + Sync {
    /// Stable id, e.g. "java".
    fn id(&self) -> &'static str;
    /// Shown in the UI, e.g. "Java (JDWP)".
    fn display_name(&self) -> &'static str;
    /// Whether this provider handles a configuration (usually by its `type`).
    fn handles(&self, cfg: &DebugConfig) -> bool;
    /// Which adapter to start and how to reach it.
    fn adapter(&self, cfg: &DebugConfig) -> Result<AdapterSpec>;
    /// Fill in defaults before sending launch/attach (after `${…}` substitution).
    fn complete_args(&self, args: J, _cx: &VarContext) -> J {
        args
    }
    // ---- Run/Debug Configurations dialog (all optional, generic defaults)

    /// Fields of the Form tab for this configuration (may depend on its
    /// current values, e.g. which server). Defaults to a generic form.
    fn form(&self, raw: &J, _cx: &VarContext) -> Vec<Field> {
        crate::dap::form::generic_form(raw)
    }
    /// Group in the configuration tree ("Spring Boot", "Tomcat Server"…).
    fn group(&self, _raw: &J) -> String {
        self.display_name().to_string()
    }
    /// Problems to show in red before the user presses Debug: missing tools
    /// (JDK, Maven, interpreter…), folders that are not what they should be.
    /// The default reports a debug adapter that cannot be found.
    fn check(&self, raw: &J, _cx: &VarContext) -> Vec<Issue> {
        match self.adapter(&DebugConfig::new(raw.clone(), crate::dap::config::Origin::Builtin)) {
            Ok(_) => vec![],
            Err(e) => vec![Issue::error("", format!("{e:#}"))],
        }
    }
    /// Values to offer for a field (detected installations).
    fn suggest(&self, _key: &str, _raw: &J, _cx: &VarContext) -> Vec<Suggestion> {
        vec![]
    }
    /// Starter configurations offered in "Add Configuration".
    fn templates(&self, cx: &VarContext) -> Vec<J>;
    /// Steps to run before the adapter starts, besides the configuration's
    /// generic `buildCommand` (e.g. download the debugger on first use).
    fn prepare(&self, _cfg: &DebugConfig) -> Vec<crate::dap::session::Prep> {
        vec![]
    }
    /// Configurations to create automatically for a workspace (like IntelliJ
    /// creating a run configuration when it recognises a Spring Boot app).
    fn detect(&self, _cx: &VarContext) -> Vec<J> {
        vec![]
    }
    /// Source extensions this debugger is for (to suggest a template).
    fn extensions(&self) -> &'static [&'static str];
    /// How to install the adapter when it is missing.
    fn install_hint(&self) -> &'static str;
}

/// All registered providers. `custom` comes first so an explicit
/// `"kernway.adapter"` in a configuration always wins.
pub fn registry() -> &'static [Box<dyn DebuggerProvider>] {
    static R: OnceLock<Vec<Box<dyn DebuggerProvider>>> = OnceLock::new();
    R.get_or_init(|| {
        vec![
            Box::new(custom::Custom),
            Box::new(compound::Compound),
            Box::new(java::Java),
            Box::new(jvm_langs::JvmLangs),
            Box::new(dotnet::DotNet),
            Box::new(python::Python),
            Box::new(ruby::Ruby),
            Box::new(node::Node),
            Box::new(go::Go),
            Box::new(kernway::Kernway),
            Box::new(lldb::Lldb),
            Box::new(sql::Sql),
            Box::new(shell::Shell),
        ]
    })
}

/// The first registered provider that handles `cfg`.
pub fn provider_for(cfg: &DebugConfig) -> Option<&'static dyn DebuggerProvider> {
    registry().iter().find(|p| p.handles(cfg)).map(|b| b.as_ref())
}

pub use studio_sys::paths::{find_tool, which};

/// The tool a build command starts with, if it is missing (`cargo build` →
/// `cargo`). Commands with shell syntax, paths or variables are not judged.
pub fn missing_build_tool(cmd: &str) -> Option<String> {
    let first = cmd.split_whitespace().next()?;
    if first.contains(['/', '\\', '$', '=', '(', '`', '&', '|', ';']) || matches!(first, "cd" | "export" | "set" | "call" | "source" | ".") {
        return None;
    }
    find_tool(first).is_none().then(|| first.to_string())
}

/// Case-insensitive match of the configuration `type` against `kinds`.
pub(crate) fn kind_in(cfg: &DebugConfig, kinds: &[&str]) -> bool {
    kinds.iter().any(|k| k.eq_ignore_ascii_case(cfg.kind()))
}

/// Uniform "adapter not installed" error.
pub(crate) fn missing(what: &str, hint: &str) -> anyhow::Error {
    anyhow::anyhow!("{what} not found. {hint}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::config::Origin;
    use serde_json::json;

    fn cfg(v: J) -> DebugConfig {
        DebugConfig::new(v, Origin::Builtin)
    }

    #[test]
    fn a_missing_build_tool_is_named() {
        assert_eq!(missing_build_tool("kw-no-such-tool build --release").as_deref(), Some("kw-no-such-tool"));
        assert_eq!(missing_build_tool("sh -c 'make'"), None, "sh is everywhere");
        // Paths, variables, shell syntax: not judged.
        assert_eq!(missing_build_tool("./gradlew build"), None);
        assert_eq!(missing_build_tool("$HOME/bin/x"), None);
        assert_eq!(missing_build_tool("cd app && make"), None);
    }

    #[test]
    fn routing() {
        assert_eq!(provider_for(&cfg(json!({"type": "java"}))).unwrap().id(), "java");
        assert_eq!(provider_for(&cfg(json!({"type": "coreclr"}))).unwrap().id(), "dotnet");
        assert_eq!(provider_for(&cfg(json!({"type": "debugpy"}))).unwrap().id(), "python");
        assert_eq!(provider_for(&cfg(json!({"type": "go"}))).unwrap().id(), "go");
        assert_eq!(provider_for(&cfg(json!({"type": "pwa-node"}))).unwrap().id(), "node");
        assert_eq!(provider_for(&cfg(json!({"type": "scala"}))).unwrap().id(), "jvm-langs");
        assert_eq!(provider_for(&cfg(json!({"type": "clojure"}))).unwrap().id(), "jvm-langs");
        // Explicit adapter overrides the type.
        let c = cfg(json!({"type": "java", "kernway.adapter": {"command": "my-dap", "args": ["--stdio"]}}));
        let p = provider_for(&c).unwrap();
        assert_eq!(p.id(), "custom");
        assert_eq!(p.adapter(&c).unwrap(), AdapterSpec::Stdio { command: "my-dap".into(), args: vec!["--stdio".into()], cwd: None });
        assert!(provider_for(&cfg(json!({"type": "brainfuck"}))).is_none());
    }

    #[test]
    fn every_provider_has_templates() {
        let cx = VarContext::default();
        for p in registry().iter().filter(|p| p.id() != "custom") {
            assert!(!p.templates(&cx).is_empty(), "{}", p.id());
            for t in p.templates(&cx) {
                assert!(p.handles(&cfg(t.clone())), "{} template not handled by itself: {t}", p.id());
            }
        }
    }
}
