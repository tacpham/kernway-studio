//! The shell module: shell scripts (sh / bash / zsh, PowerShell) in the
//! editor, stepped through without changing anything.
//!
//! * **Simulate…** above a script (and Simulate Script… on its right-click
//!   menu): where read-only commands run (this computer, a Remote Host, a
//!   Docker container), arguments and input; the session stops at the first
//!   line. Commands that change something are previewed, never run.
//! * **Debug (runs for real)**: asked first, then really run under bash /
//!   PowerShell with breakpoints and stepping.
//! * What the last simulation did, by each line ("ran · exit 0", "would
//!   delete releases/old (not run)").
//! * MCP: `shell_state`, `shell_simulate`, `shell_debug_real`, `shell_simulate_dialog`.
//!
//! The simulator itself is `crate::shellsim` and runs as a debug adapter
//! (type `shell`), started through the `debug` module's service (`module::services::debug::start`).

use crate::chrome::Icon;
use crate::dialog::{self, Outcome, Role, Size};
use crate::module::{Command, ContextAt, Decor, EditorChrome, Hint, Host, McpReply, McpTool, Module, Risk, TabId};
use eframe::egui::{self, Color32, RichText};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The "Simulate Script" dialog.
struct SimDialog {
    path: PathBuf,
    /// "local", "ssh:<host>", "docker:<container>".
    target: String,
    args: String,
    input: String,
    stop_on_entry: bool,
    hosts: Vec<String>,
    containers: Option<Vec<String>>,
}

#[derive(Default)]
pub struct Shell {
    dialog: Option<SimDialog>,
    /// "Run it for real?" — the script waiting for the answer.
    confirm_real: Option<PathBuf>,
    /// Hints by script, as of the debugger's events (`total`, `first`).
    hints: HashMap<PathBuf, Vec<Hint>>,
    hints_of: (u64, u64),
}

/// A shell script kernway can simulate (by extension or `#!` line).
pub fn is_script(path: &Path, lang: Option<crate::highlight::Lang>) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    lang == Some(crate::highlight::Lang::Shell) || matches!(ext.as_str(), "sh" | "bash" | "zsh" | "ksh" | "ps1" | "psm1")
}

/// Running containers (`docker ps`), for the target list.
fn containers() -> Vec<String> {
    crate::docker::ps(None)
        .map(|v| v.iter().filter(|c| c["State"].as_str().is_none_or(|s| s == "running")).filter_map(|c| c["Names"].as_str().or_else(|| c["Name"].as_str()).map(str::to_string)).collect())
        .unwrap_or_default()
}

/// Split arguments like a shell: spaces separate, quotes group.
fn split_args(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                started = false;
            }
            (None, c) => cur.push(c),
        }
    }
    if started || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The shell that really runs a script for Debug (runs for real).
fn real_shell(path: &Path) -> &'static str {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if crate::shellsim::Dialect::detect(None, path, &text) == crate::shellsim::Dialect::PowerShell { "PowerShell" } else { "bash" }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A path an agent gave: absolute, or in the project; it must exist.
fn existing(host: &dyn Host, p: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(p);
    let path = if path.is_absolute() { path } else { host.project_root().map(|r| r.join(&path)).unwrap_or(path) };
    if path.is_file() { Ok(path) } else { Err(format!("no file {}", path.display())) }
}

/// The hints of one simulator event: (0-based line, hint).
fn hint_of(e: &J) -> Option<(usize, Hint)> {
    let line = e["line"].as_u64().filter(|l| *l > 0)? as usize - 1;
    let (icon, text, color) = match e["kind"].as_str().unwrap_or("") {
        "cmd-run" => {
            let first = e["first"].as_str().unwrap_or("");
            let n = e["count"].as_u64().unwrap_or(0);
            let what = if first.is_empty() {
                String::new()
            } else if n > 1 {
                format!(": {} (+{} lines)", crate::shellsim::core::clip(first, 60), n - 1)
            } else {
                format!(": {}", crate::shellsim::core::clip(first, 80))
            };
            (Some(Icon::ArrowLeft), format!("ran · exit {}{what}", e["code"]), Color32::from_rgb(0x3A, 0xA6, 0x6A))
        }
        "cmd-write" => (Some(Icon::ArrowRight), format!("would {} (not run)", e["fields"]["effect"].as_str().unwrap_or("")), Color32::from_rgb(0xE0, 0x8A, 0x2E)),
        _ => (None, e["message"].as_str().unwrap_or("").to_string(), crate::theme::palette().muted),
    };
    Some((line, Hint { line, text, color, icon }))
}

impl Shell {
    /// The hints of every script, from the simulator's events (rebuilt when they change).
    fn update_hints(&mut self, host: &mut dyn Host) {
        let ev = crate::module::services::debug::events(host, "simulator");
        if (ev.total, ev.first) == self.hints_of {
            return;
        }
        self.hints_of = (ev.total, ev.first);
        let mut by_file: HashMap<PathBuf, HashMap<usize, Hint>> = HashMap::new();
        for e in &ev.events {
            let (Some(path), Some((line, hint))) = (e["path"].as_str(), hint_of(e)) else { continue };
            let lines = by_file.entry(PathBuf::from(path)).or_default();
            // Several on a line: writes (→) win (they matter most), else the newest.
            let is_write = |i: Option<Icon>| i == Some(Icon::ArrowRight);
            let keep_old = lines.get(&line).is_some_and(|h| is_write(h.icon) && !is_write(hint.icon));
            if !keep_old {
                lines.insert(line, hint);
            }
        }
        self.hints = by_file
            .into_iter()
            .map(|(p, l)| {
                let mut v: Vec<Hint> = l.into_values().collect();
                v.sort_by_key(|h| h.line);
                (p, v)
            })
            .collect();
    }

    fn open_dialog(&mut self, path: &Path, host: &mut dyn Host) {
        // The last target, arguments and input used for this script.
        let program = path.display().to_string();
        let last = crate::module::services::debug::configs(host).into_iter().rev().find(|c| c["type"] == "shell" && c["program"].as_str() == Some(&program));
        let target = last.as_ref().and_then(|c| c["target"].as_str()).unwrap_or("local").to_string();
        let args = last.as_ref().and_then(|c| c["args"].as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(crate::shellsim::target::quote).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let input = last.as_ref().and_then(|c| c["input"].as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
        self.dialog = Some(SimDialog { path: path.to_path_buf(), target, args, input, stop_on_entry: true, hosts: crate::shellsim::target::remote_names(), containers: None });
    }

    fn toolbar(&mut self, path: &Path, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = crate::theme::palette();
        ui.horizontal(|ui| {
            if crate::chrome::icon_text_button(ui, Icon::Debug, Color32::from_rgb(0x59, 0xA8, 0x69), "Simulate…", true)
                .on_hover_text("Step through the script without letting it change anything: read-only commands run (here, on a Remote Host or in a container); rm, mv, systemctl… are previewed, never run")
                .clicked()
            {
                self.open_dialog(path, host);
            }
            let shell = real_shell(path);
            if crate::chrome::icon_text_button(ui, Icon::Debug, Color32::from_rgb(0xD0, 0x5A, 0x55), "Debug (runs for real)", true)
                .on_hover_text(format!("Run the script for real under {shell}, with breakpoints and stepping — every command has its real effect"))
                .clicked()
            {
                self.confirm_real = Some(path.to_path_buf());
            }
            ui.label(RichText::new("Simulate changes nothing: commands that write are only previewed.").color(pal.muted).small());
        });
        ui.separator();
    }

    /// "Run it for real?" before Debug (runs for real).
    fn confirm_window(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(path) = self.confirm_real.clone() else { return };
        let name = file_name(&path);
        let out = dialog::show(ctx, "shell-real", &format!("Run {name} for real?"), Size::Small, &[("Cancel", Role::Normal), ("Simulate Instead", Role::Normal), ("Run for Real", Role::Primary)], &[true, true, true], |_| {}, |ui| {
            ui.label(format!("{name} will really run on this machine under {}: files it deletes are gone, services it restarts restart.", real_shell(&path)));
            ui.add_space(4.0);
            ui.label(RichText::new("Simulate steps through it without changing anything.").color(crate::theme::palette().muted));
        });
        match out {
            Outcome::None => {}
            Outcome::Clicked(1) => {
                self.confirm_real = None;
                self.open_dialog(&path, host);
            }
            Outcome::Clicked(2) => {
                self.confirm_real = None;
                let _ = crate::module::services::debug::start(host, real_config(&path, vec![]));
            }
            _ => self.confirm_real = None,
        }
    }

    /// The "Simulate Script" dialog: where, with which arguments and input.
    fn simulate_window(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(mut d) = self.dialog.take() else { return };
        let pal = crate::theme::palette();
        let name = file_name(&d.path);
        let out = dialog::show(ctx, "shell-simulate", &format!("Simulate {name}"), Size::Small, &[("Cancel", Role::Normal), ("Simulate", Role::Primary)], &[true, true], |_| {}, |ui| {
            ui.label(RichText::new("Steps through the script without letting it change anything. Read-only commands (ls, cat, grep, git status, Get-ChildItem…) run where you choose, so branches go the real way; commands that change something (rm, mv, systemctl, docker run, Remove-Item…) are previewed and never run.").color(pal.muted));
            ui.add_space(12.0);
            crate::dialog::form(ui, "shell-sim", |form| {
                let label = |t: &str| match crate::shellsim::target::Place::parse(t) {
                    Ok(crate::shellsim::target::Place::Local) => "This computer".to_string(),
                    Ok(crate::shellsim::target::Place::Ssh(h)) => format!("Remote Host: {h}"),
                    Ok(crate::shellsim::target::Place::Docker(c)) => format!("Container: {c}"),
                    Err(_) => t.to_string(),
                };
                form.row("Run reads on", |ui, w| {
                    egui::ComboBox::from_id_salt("shell-sim-target").selected_text(label(&d.target)).width(w).show_ui(ui, |ui| {
                        if ui.selectable_label(d.target == "local", "This computer").clicked() {
                            d.target = "local".into();
                        }
                        for h in &d.hosts {
                            let t = format!("ssh:{h}");
                            if ui.selectable_label(d.target == t, format!("Remote Host: {h}")).clicked() {
                                d.target = t;
                            }
                        }
                        let cs = d.containers.get_or_insert_with(containers);
                        for c in cs.iter() {
                            let t = format!("docker:{c}");
                            if ui.selectable_label(d.target == t, format!("Container: {c}")).clicked() {
                                d.target = t.clone();
                            }
                        }
                    });
                });
                form.row("Arguments", |ui, w| {
                    ui.add(egui::TextEdit::singleline(&mut d.args).desired_width(w).hint_text("$1 $2 … e.g. prod --force").font(egui::TextStyle::Monospace));
                });
                form.row("Input", |ui, w| {
                    ui.add(egui::TextEdit::multiline(&mut d.input).desired_rows(3).desired_width(w).hint_text("answers to read / Read-Host, one per line").font(egui::TextStyle::Monospace))
                        .on_hover_text("What `read` / `Read-Host` get, one line each");
                });
                form.check(&mut d.stop_on_entry, "Stop at the first line");
            });
        });
        match out {
            Outcome::Clicked(1) => {
                let input: Vec<&str> = if d.input.is_empty() { vec![] } else { d.input.lines().collect() };
                let cfg = sim_config(&d.path, json!(split_args(&d.args)), &d.target, json!(input), J::Null, J::Null, d.stop_on_entry);
                if let Err(e) = crate::module::services::debug::start(host, cfg) {
                    host.set_status(&e);
                }
            }
            Outcome::Clicked(_) | Outcome::Closed => {}
            Outcome::None => self.dialog = Some(d),
        }
    }
}

/// A simulation's debug configuration.
fn sim_config(path: &Path, args: J, target: &str, input: J, env: J, read_commands: J, stop_on_entry: bool) -> J {
    json!({
        "name": format!("Simulate {}", file_name(path)), "type": "shell", "request": "launch",
        "program": path.display().to_string(), "args": args, "target": target,
        "input": input, "env": env, "readCommands": read_commands, "stopOnEntry": stop_on_entry,
    })
}

/// Debug (runs for real)'s configuration.
fn real_config(path: &Path, args: Vec<String>) -> J {
    json!({
        "name": format!("Debug {} (real)", file_name(path)), "type": "shell", "request": "launch", "simulate": false,
        "program": path.display().to_string(), "args": args, "stopOnEntry": true,
    })
}

impl Module for Shell {
    fn id(&self) -> &'static str {
        "shell"
    }

    fn requires(&self) -> Vec<&'static str> {
        // Simulations and real runs are debug sessions.
        vec!["debug"]
    }

    fn description(&self) -> &'static str {
        "Shell scripts (sh / bash / zsh, PowerShell): simulate them without changing anything — reads run here, on a Remote Host or in a container, writes are previewed — or debug them for real."
    }

    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        let ContextAt::Editor { tab, .. } = at else { return vec![] };
        match host.tab_path(*tab) {
            Some(p) if is_script(&p, host.tab_lang(*tab)) => vec![Command::new("shell_simulate_dialog", json!({ "path": p }), "Simulate Script…").icon(Icon::Debug)],
            _ => vec![],
        }
    }

    fn editor_chrome(&mut self, tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> Option<EditorChrome> {
        let path = host.tab_path(tab).filter(|p| is_script(p, host.tab_lang(tab)))?;
        self.toolbar(&path, ui, host);
        Some(EditorChrome::WithEditor)
    }

    fn decorations(&mut self, tab: TabId, host: &mut dyn Host) -> Decor {
        let Some(path) = host.tab_path(tab).filter(|p| is_script(p, host.tab_lang(tab))) else { return Decor::default() };
        self.update_hints(host);
        Decor { hints: self.hints.get(&path).cloned().unwrap_or_default(), ..Default::default() }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        vec![
            McpTool {
                name: "shell_state",
                group: "code",
                risk: Risk::Read,
                screen: false,
                description: "The shell module: the Simulate dialog (script, target, arguments) or the Run-for-real question when shown, and per script what the last simulation did by line (ran · exit code, would … (not run)).",
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: "shell_simulate",
                group: "code",
                risk: Risk::Run,
                screen: false,
                description: "Step through a shell script (sh / bash / zsh, or PowerShell .ps1) WITHOUT letting it change anything: control flow, variables and builtins run in kernway; read-only commands (ls, cat, grep, git status, Get-ChildItem…) run for real on the target so branches go the real way; commands that change something (rm, mv, cp, mkdir, systemctl, docker run, curl -X POST, Remove-Item, Set-Content… and any unknown command) are previewed and NEVER run, their file effects kept in a simulated file system. Starts a debug session (debug_* tools to step, inspect, evaluate; events kind cmd-run / cmd-write). target: local (default), ssh:<Remote Host>, docker:<container>.",
                params: json!({ "type": "object", "properties": {
                    "path": { "type": "string" }, "args": { "type": "array", "items": { "type": "string" } },
                    "target": { "type": "string" }, "input": { "type": "array", "items": { "type": "string" }, "description": "lines for read / Read-Host" },
                    "env": { "type": "object" }, "readCommands": { "type": "array", "items": { "type": "string" }, "description": "more commands to treat as read-only" },
                    "stopOnEntry": { "type": "boolean", "description": "default true" } }, "required": ["path"] }),
            },
            McpTool {
                name: "shell_debug_real",
                group: "code",
                risk: Risk::Run,
                screen: false,
                description: "Debug a shell script FOR REAL under bash / PowerShell: every command has its real effect (files deleted are gone). Stops on its first line; step with debug_* tools. Prefer shell_simulate.",
                params: json!({ "type": "object", "properties": { "path": { "type": "string" }, "args": { "type": "array", "items": { "type": "string" } } }, "required": ["path"] }),
            },
            McpTool {
                name: "shell_simulate_dialog",
                group: "code",
                risk: Risk::Read,
                screen: true,
                description: "Show the Simulate dialog for a script (as Simulate… does), for the person to choose where and with what to simulate it.",
                params: json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let path = || a["path"].as_str().ok_or_else(|| "`path` is needed".to_string());
        let r = match tool {
            "shell_state" => {
                self.update_hints(host);
                Ok(json!({
                    "dialog": self.dialog.as_ref().map(|d| json!({ "script": d.path, "target": d.target, "args": d.args, "input": d.input, "stop_on_entry": d.stop_on_entry })),
                    "confirm_real": self.confirm_real,
                    "lines": self.hints.iter().map(|(p, h)| (p.display().to_string(), h.iter().map(|h| json!({ "line": h.line + 1, "text": h.text })).collect::<J>())).collect::<serde_json::Map<String, J>>(),
                }))
            }
            "shell_simulate" => path().and_then(|p| existing(host, p)).and_then(|p| {
                let cfg = sim_config(&p, a["args"].clone(), a["target"].as_str().unwrap_or("local"), a["input"].clone(), a["env"].clone(), a["readCommands"].clone(), a["stopOnEntry"].as_bool().unwrap_or(true));
                crate::module::services::debug::start(host, cfg).map(|name| json!({ "started": name, "hint": "debug_wait / debug_step / debug_variables / debug_evaluate; events kind cmd-run (ran), cmd-write (would change: not run)" }))
            }),
            "shell_debug_real" => path().and_then(|p| existing(host, p)).and_then(|p| {
                let args = a["args"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
                crate::module::services::debug::start(host, real_config(&p, args)).map(|name| json!({ "started": name }))
            }),
            "shell_simulate_dialog" => path().and_then(|p| existing(host, p)).map(|p| {
                self.open_dialog(&p, host);
                json!({ "shown": format!("Simulate {}", file_name(&p)) })
            }),
            _ => return None,
        };
        Some(McpReply::Done(r))
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.confirm_window(ctx, host);
        self.simulate_window(ctx, host);
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_split_like_a_shell() {
        assert_eq!(split_args("prod --force 'a b' \"c d\" ''"), ["prod", "--force", "a b", "c d", ""]);
        assert!(split_args("  ").is_empty());
    }

    #[test]
    fn events_become_hints() {
        let (line, h) = hint_of(&json!({ "line": 7, "kind": "cmd-write", "fields": { "effect": "delete releases/old" } })).unwrap();
        assert_eq!((line, h.text.as_str(), h.icon), (6, "would delete releases/old (not run)", Some(Icon::ArrowRight)));
        let (_, h) = hint_of(&json!({ "line": 5, "kind": "cmd-run", "code": 0, "first": "old", "count": 1 })).unwrap();
        assert_eq!(h.text, "ran · exit 0: old");
        assert!(hint_of(&json!({ "line": 0, "kind": "cmd-run" })).is_none());
    }
}
