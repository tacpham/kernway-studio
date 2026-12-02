//! Can the selected Run/Debug configuration start? Problems before Debug is
//! pressed, not after a failed session:
//!
//! * the debugger and the runtime the language needs (found through the
//!   environment, the usual install places, kernway's tools folder), and
//!   whether kernway will download it first (a warning);
//! * code tied to another operating system (`crate::dap::compat`): a Swift
//!   app importing AppKit off macOS, WinForms off Windows… (an error).
//!
//! The checks can run processes and read the project, so they run on a
//! worker thread and are kept a few seconds. Errors make the toolbar's
//! Debug button red and disabled; the Debug key, menus and MCP are refused the same way.

use super::Debug;
use crate::module::Host;
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::Issue;
use crate::dap::providers;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Readiness {
    key: String,
    at: Option<Instant>,
    issues: Vec<Issue>,
    pending: Option<(String, Receiver<Vec<Issue>>)>,
}

/// Every problem of a configuration (required fields, then the provider's own checks).
pub fn issues(cfg: &DebugConfig, cx: &VarContext) -> Vec<Issue> {
    match providers::provider_for(cfg) {
        Some(p) => {
            let mut v = crate::dap::form::check_required(&p.form(&cfg.raw, cx), &cfg.raw);
            v.extend(p.check(&cfg.raw, cx));
            // The build before launch needs its tool (cargo, swift, make, dotnet…).
            if let Some(cmd) = cfg.raw["buildCommand"].as_str()
                && let Some(tool) = providers::missing_build_tool(cmd)
                && !v.iter().any(|i| i.error && i.message.contains(&format!("{tool} ")))
            {
                v.push(Issue::error("buildCommand", format!("`{tool}` was not found (needed by the build before launch: {cmd}) — install it or change the build command")));
            }
            v
        }
        None => vec![Issue::error("", format!("No debugger for type \"{}\" — add \"kernway.adapter\": {{\"command\": \"…\"}} to use any DAP adapter", cfg.kind()))],
    }
}

/// The project file a message starts with (`a/b.swift:3: …`, `X.csproj is …`), if it exists.
fn named_file(root: &std::path::Path, message: &str) -> Option<std::path::PathBuf> {
    let head = message.split([' ', '`']).next()?;
    let rel = head.split(':').next()?.trim_end_matches(',');
    if rel.is_empty() {
        return None;
    }
    let p = root.join(rel);
    (p != root && p.starts_with(root) && p.exists()).then_some(p)
}

impl Debug {
    pub(super) fn readiness_context(&self, host: &dyn Host) -> VarContext {
        VarContext { workspace: host.project_root(), file: super::current_file(host) }
    }

    /// The selected configuration's problems (as of a few seconds ago).
    pub(super) fn debug_issues(&mut self, host: &mut dyn Host) -> Vec<Issue> {
        let Some(cfg) = self.dbg.selected_config().cloned() else { return vec![] };
        let cx = self.readiness_context(host);
        let key = format!("{}|{:?}|{:?}", cfg.raw, cx.workspace, cx.file);
        if let Some((k, rx)) = &self.readiness.pending
            && let Ok(v) = rx.try_recv()
        {
            let k = k.clone();
            self.readiness = Readiness { key: k, at: Some(Instant::now()), issues: v, pending: None };
        }
        let fresh = self.readiness.key == key && self.readiness.at.is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        if !fresh && self.readiness.pending.as_ref().is_none_or(|(k, _)| *k != key) {
            let (tx, rx) = channel();
            let ctx = host.ctx().clone();
            std::thread::spawn(move || {
                let _ = tx.send(issues(&cfg, &cx));
                ctx.request_repaint();
            });
            self.readiness.pending = Some((key.clone(), rx));
        }
        if self.readiness.key == key { self.readiness.issues.clone() } else { vec![] }
    }

    /// The toolbar's answer is for the selected configuration as it is now.
    pub(super) fn readiness_checked(&self, host: &dyn Host) -> Option<()> {
        let cfg = self.dbg.selected_config()?;
        let cx = self.readiness_context(host);
        (self.readiness.key == format!("{}|{:?}|{:?}", cfg.raw, cx.workspace, cx.file)).then_some(())
    }

    pub(super) fn readiness_issues(&self, _host: &dyn Host) -> Vec<Issue> {
        self.readiness.issues.clone()
    }

    /// The Project tree's red marks: the project root and, for an error that
    /// names a file (`Sources/App/main.swift:3: import AppKit…`,
    /// `Desktop.csproj is…`), that file and the folders above it, so a
    /// collapsed folder shows where the problem is. Path → the reasons.
    pub(super) fn tree_marks(&self, host: &dyn Host) -> std::collections::HashMap<std::path::PathBuf, Vec<String>> {
        let mut marks: std::collections::HashMap<std::path::PathBuf, Vec<String>> = Default::default();
        let Some(root) = host.project_root() else { return marks };
        if self.readiness_checked(host).is_none() {
            return marks;
        }
        let name = self.dbg.selected_config().map(|c| c.name().to_string()).unwrap_or_default();
        for i in self.readiness.issues.iter().filter(|i| i.error) {
            marks.entry(root.clone()).or_default().push(format!("Cannot debug '{name}': {}", i.message));
            let Some(file) = named_file(&root, &i.message) else { continue };
            let mut p = Some(file.as_path());
            while let Some(d) = p
                && d != root
            {
                marks.entry(d.to_path_buf()).or_default().push(i.message.clone());
                p = d.parent();
            }
        }
        marks
    }

    /// Why configuration `idx` cannot start now (checked on the spot), if it cannot.
    pub(super) fn debug_blocked(&self, host: &dyn Host, idx: usize) -> Option<String> {
        let cfg = self.dbg.configs.get(idx)?;
        // Compound configurations check their parts when they start.
        if cfg.kind() == "compound" {
            return None;
        }
        let errors: Vec<String> = issues(cfg, &self.readiness_context(host)).into_iter().filter(|i| i.error).map(|i| i.message).collect();
        (!errors.is_empty()).then(|| errors.join("\n"))
    }
}
