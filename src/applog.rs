//! kernway's own log, in the app: the shared crate `studio-log` (the file
//! `<config>/kernway/logs/kernway-studio.log`, levels, masking, the stall
//! watchdog — also used by Ultimate, as `kernway::applog`) re-exported here,
//! plus the hooks that need the app: clicks from egui, a tool's risk from
//! the registry, kernway's console and status bar.

pub use studio_log::*;
use std::sync::Mutex;
use std::time::Duration;

/// Open the log (once, at startup), lines stamped in local time.
pub fn init() {
    studio_log::init(
        || crate::logfmt::fmt_local(crate::logfmt::now_ms(), true),
        &format!("{} {} on {} {}", crate::brand::name(), env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH),
    );
}

/// One MCP call, when it has been answered (the automation server, for
/// every call): see [`studio_log::mcp`]; read-only tools at `debug`.
pub fn mcp(tool: &str, args: &serde_json::Value, took: Duration, outcome: Result<&serde_json::Value, &str>) {
    let read = crate::automation::find(tool).is_some_and(|t| t.risk == crate::automation::Risk::Read);
    studio_log::mcp(tool, read, args, took, outcome);
}

/// The level of one of kernway's own messages: the level it names, else
/// `warn` when it reads like a failure, else `info`.
fn level_of(text: &str) -> Level {
    if let Some(l) = crate::logfmt::parse(text).level {
        return l;
    }
    let low = text.to_lowercase();
    if ["error", "failed", "cannot", "can't", "could not", "not found", "refused", "timed out", "panic"].iter().any(|w| low.contains(w)) { Level::Warn } else { Level::Info }
}

/// A message kernway wrote to its console (the Run window): `[task] …`, a module's error.
pub fn console(text: &str) {
    studio_log::log(level_of(text), "console", text);
}

/// The status bar's text, every frame: written when it changes (as `debug`,
/// or `warn` for a failure). "Agent: <tool>" is left out: [`mcp`] has it.
pub fn status(text: &str) {
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == text || !studio_log::active() {
        return;
    }
    *last = text.to_string();
    if text.is_empty() || text.starts_with("Agent: ") {
        return;
    }
    let lvl = if level_of(text) <= Level::Info { Level::Debug } else { Level::Warn };
    studio_log::log(lvl, "status", text);
}

/// The clicks egui recorded in this frame of `ctx`'s current viewport
/// (`place`: "main" or a dialog's title).
pub fn clicks(ctx: &egui::Context, place: &str) {
    if !studio_log::active() || !enabled(Level::Info) {
        return;
    }
    let events = ctx.output(|o| o.events.clone());
    // A menu row and the widget drawn inside it both report the one click:
    // written once (labels compared without their padding).
    let mut seen: Vec<String> = vec![];
    for e in events {
        let (what, info) = match &e {
            egui::output::OutputEvent::Clicked(i) => ("click", i),
            egui::output::OutputEvent::DoubleClicked(i) => ("dclick", i),
            _ => continue,
        };
        let label = info.label.as_deref().unwrap_or("").replace('\n', " ").trim().to_string();
        if seen.contains(&label) {
            continue;
        }
        seen.push(label.clone());
        let off = if info.enabled { "" } else { " (disabled)" };
        action(what, &format!("[{place}] {:?} \"{label}\"{off}", info.role));
    }
}
