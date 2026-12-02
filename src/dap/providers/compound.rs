//! `"type": "compound"` — start several configurations together (VS Code's
//! "compounds"; IntelliJ's "Compound" run configuration). Typical use: debug
//! every microservice of a Docker Compose stack at once. The parts run as
//! separate sessions ([`crate::modules::debug::controller::Debugger`] keeps them all).

use super::{DebuggerProvider, kind_in};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::{Field, Issue, Kind};
use crate::dap::transport::AdapterSpec;
use anyhow::{Result, bail};
use serde_json::{Value as J, json};

pub struct Compound;

impl DebuggerProvider for Compound {
    fn id(&self) -> &'static str {
        "compound"
    }
    fn display_name(&self) -> &'static str {
        "Compound (several configurations)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["compound"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        bail!("a compound starts its configurations; it has no adapter of its own")
    }
    fn form(&self, _raw: &J, _cx: &VarContext) -> Vec<Field> {
        vec![
            Field::new("name", "Name", Kind::Text).required(),
            Field::new("configurations", "Configurations", Kind::List).required().hint("one configuration name per line"),
        ]
    }
    fn group(&self, _raw: &J) -> String {
        "Compound".into()
    }
    fn check(&self, raw: &J, _cx: &VarContext) -> Vec<Issue> {
        if raw["configurations"].as_array().is_none_or(|a| a.is_empty()) {
            return vec![Issue::error("configurations", "List the configurations to start")];
        }
        vec![]
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![json!({ "name": "Compound", "type": "compound", "configurations": [] })]
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[]
    }
    fn install_hint(&self) -> &'static str {
        ""
    }
}
