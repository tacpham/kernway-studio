//! The debugger's MCP tools (`debug_*`) and the answers that come later
//! (the next stop, a page of variables, an evaluation…).

use super::{Debug, keys::Act};
use crate::dap::config::{DebugConfig, Origin, VarContext};
use crate::dap::session::{Command, VarNode};
use super::controller::State as DbgState;
use crate::module::{Host, McpReply, McpTool, Risk};
use serde_json::{Value as J, json};
use std::time::Duration;

/// An MCP call answered later.
pub(super) enum Wait {
    /// Next stop after `after` stops, or the end of the session.
    Stop { after: u64 },
    Roots,
    Children { node: u64 },
    Result { id: u64 },
    AllFrames,
    /// A probe event after `from` (event counter) of `kind` containing `needle`.
    Event { kind: String, needle: String, from: u64 },
}

pub(super) fn state_name(s: DbgState) -> &'static str {
    match s {
        DbgState::Detached => "detached",
        DbgState::Connecting => "connecting",
        DbgState::Running => "running",
        DbgState::Paused => "paused",
    }
}

fn var_json(id: Option<u64>, v: &VarNode) -> J {
    let mut j = json!({ "name": v.name, "value": v.value, "type": v.type_name });
    if v.var_ref > 0 {
        j["variablesReference"] = json!(v.var_ref);
    }
    if let Some(n) = v.indexed {
        j["indexed"] = json!(n);
    }
    if let Some(id) = id {
        j["node"] = json!(id);
    }
    j
}

fn arg_str<'a>(a: &'a J, k: &str) -> Result<&'a str, String> {
    a[k].as_str().ok_or_else(|| format!("missing string argument `{k}`"))
}

fn arg_line(a: &J, k: &str) -> Result<usize, String> {
    let l = a[k].as_i64().ok_or_else(|| format!("missing integer argument `{k}`"))?;
    if l < 1 {
        return Err(format!("`{k}` is 1-based"));
    }
    Ok(l as usize)
}

pub(super) fn event_matches(e: &J, kind: &str, needle: &str) -> bool {
    (kind.is_empty() || e["kind"] == kind) && (needle.is_empty() || format!("{} {} {}", e["message"], e["fields"], e["caller"]["name"]).to_lowercase().contains(needle))
}

/// A path an agent gave: relative ones are in the project.
/// A file an agent names: relative to the project, and the real path (a
/// symlink or `/var` → `/private/var` on macOS resolved) — the one the editor
/// and the debugger know the file by, so a breakpoint set by either binds.
fn abs(p: &str, host: &dyn Host) -> std::path::PathBuf {
    let p = std::path::PathBuf::from(p);
    let p = match host.project_root() {
        Some(root) if p.is_relative() => root.join(p),
        _ => p,
    };
    p.canonicalize().unwrap_or(p)
}

fn act_of(name: &str) -> Option<Act> {
    Act::ALL.into_iter().find(|a| a.id() == name)
}

impl Debug {
    pub(super) fn cx(&self, host: &dyn Host) -> VarContext {
        VarContext { workspace: host.project_root(), file: super::current_file(host) }
    }

    pub(super) fn state_json(&self) -> J {
        let d = &self.dbg;
        let mut j = json!({ "state": state_name(d.state), "session": d.session_name });
        if d.state == DbgState::Paused {
            j["reason"] = json!(d.reason);
            j["thread"] = json!(d.thread);
            if let Some((p, l)) = &d.exec {
                j["location"] = json!({ "path": p, "line": l + 1 });
            }
            j["top_frames"] = json!(d.frames.iter().take(8).map(|f| format!("{}:{}", f.name, f.line)).collect::<Vec<_>>());
            j["selected_frame"] = json!(d.frame);
        }
        j
    }

    pub(super) fn frames_json(&self) -> J {
        let frames: Vec<J> = self.dbg.frames.iter().enumerate().map(|(i, f)| json!({ "index": i, "name": f.name, "line": f.line, "path": f.path, "library": f.subtle })).collect();
        json!({ "frames": frames, "total": self.dbg.total_frames.unwrap_or(self.dbg.frames.len()) })
    }

    pub(super) fn roots_json(&self) -> J {
        json!({ "frame": self.dbg.frame, "variables": self.dbg.vars.roots.iter().map(|(id, v)| var_json(Some(*id), v)).collect::<Vec<_>>() })
    }

    pub(super) fn bp_json(b: &super::controller::Breakpoint) -> J {
        json!({ "path": b.path, "line": b.line + 1, "enabled": b.enabled, "verified": b.verified, "message": b.message,
                "condition": b.condition, "hit_condition": b.hit_condition, "log_message": b.log_message })
    }

    pub(super) fn require_paused(&self) -> Result<(), String> {
        if self.dbg.state == DbgState::Paused { Ok(()) } else { Err(format!("the debugger is {}, not paused", state_name(self.dbg.state))) }
    }

    pub(super) fn later(&mut self, w: Wait, timeout: Duration) -> McpReply {
        self.next_token += 1;
        self.waits.insert(self.next_token, w);
        McpReply::Later { token: self.next_token, timeout }
    }

    pub(super) fn ms(a: &J, default: u64) -> Duration {
        Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(default))
    }

    /// The configurations with what each lacks.
    pub(super) fn configs_json(&self, host: &dyn Host) -> J {
        let cx = self.cx(host);
        let list: Vec<J> = self
            .dbg
            .configs
            .iter()
            .map(|c| {
                let p = crate::dap::providers::provider_for(c);
                let issues: Vec<J> = p
                    .map(|p| {
                        let mut v = crate::dap::form::check_required(&p.form(&c.raw, &cx), &c.raw);
                        v.extend(p.check(&c.raw, &cx));
                        v
                    })
                    .unwrap_or_default()
                    .into_iter()
                    .map(|i| json!({ "field": i.key, "message": i.message, "error": i.error }))
                    .collect();
                let ready = !issues.iter().any(|i| i["error"] == true);
                json!({ "name": c.name(), "type": p.map(|p| p.group(&c.raw)), "request": c.request(), "config": c.raw, "ready": ready, "problems": issues })
            })
            .collect();
        json!({ "selected": self.dbg.selected_config().map(|c| c.name()), "configurations": list })
    }

    /// Start configuration `i` for an agent or another module: `Ok` = its name.
    pub(super) fn start_for_call(&mut self, i: usize, host: &mut dyn Host) -> Result<String, String> {
        self.resume_mark = self.dbg.stops;
        self.dbg.selected = i;
        self.last_error = None;
        self.start_debug(host, i);
        match (&self.last_error, self.dbg.is_active()) {
            (Some(e), false) => Err(e.clone()),
            _ => Ok(self.dbg.configs.get(i).map(|c| c.name().to_string()).unwrap_or_default()),
        }
    }

    pub(super) fn call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Result<McpReply, String> {
        let done = |v: J| Ok(McpReply::Done(Ok(v)));
        match tool {
            "debug_state" => done(self.state_json()),
            "debug_show" => {
                host.show_tool_window(super::ID);
                done(json!({ "shown": super::ID }))
            }
            "debug_configurations_dialog" => {
                self.cfg_edit.open = true;
                if let Some(n) = a["name"].as_str()
                    && let Some(i) = self.dbg.configs.iter().position(|c| c.name().contains(n))
                {
                    self.cfg_edit.selected = i;
                }
                done(json!({ "shown": "Run/Debug Configurations" }))
            }
            "debug_action" => {
                let name = arg_str(a, "action")?;
                let act = act_of(name).ok_or_else(|| format!("unknown action `{name}` (one of: {})", Act::ALL.iter().map(|a| a.id()).collect::<Vec<_>>().join(", ")))?;
                if !self.debug_can(host, act) {
                    return Err(format!("{}: not now (the debugger is {})", act.label(), state_name(self.dbg.state)));
                }
                self.debug_do(host, act);
                done(json!({ "done": act.label() }))
            }
            "debug_hotswap" => {
                if !self.dbg.is_active() {
                    return Err("no debug session".into());
                }
                self.hotswap_start(host);
                done(json!({ "started": "Reload Changed Classes" }))
            }
            "debug_breakpoints_enable" => {
                self.dbg.set_all_enabled(a["enabled"].as_bool().unwrap_or(true));
                done(json!({ "breakpoints": self.dbg.bps.len() }))
            }
            "debug_configs" => done(self.configs_json(host)),
            "debug_config_set" => {
                let raw = a["config"].clone();
                let list = crate::dap::form::parse_pasted(&raw.to_string())?;
                let ws = host.project_root();
                for c in list {
                    let name = c["name"].as_str().unwrap_or("").to_string();
                    match self.dbg.configs.iter_mut().find(|x| x.name() == name) {
                        Some(x) => x.raw = c,
                        None => {
                            let origin = ws.as_ref().map(|w| Origin::Kernway(w.join(".kernway/launch.json"))).unwrap_or(Origin::Builtin);
                            self.dbg.configs.push(DebugConfig::new(c, origin));
                        }
                    }
                }
                if let Some(w) = &ws {
                    super::controller::save_kernway(w, &self.dbg.configs).map_err(|e| e.to_string())?;
                }
                done(json!({ "configurations": self.dbg.configs.iter().map(|c| c.name()).collect::<Vec<_>>() }))
            }
            "debug_start" => {
                let i = match a["name"].as_str() {
                    Some(n) => self.dbg.configs.iter().position(|c| c.name() == n).or_else(|| self.dbg.select_by_name(n)).ok_or(format!("no configuration named \"{n}\""))?,
                    None => self.dbg.selected,
                };
                let name = self.start_for_call(i, host)?;
                if !self.dbg.is_active() {
                    return Err(self.last_error.clone().unwrap_or_else(|| "the session did not start".into()));
                }
                done(json!({ "started": name, "sessions": self.dbg.sessions().iter().map(|s| &s.name).collect::<Vec<_>>(),
                             "hint": "use debug_wait / run_wait; launch configurations may take a while to build/start" }))
            }
            "debug_stop" => {
                match a["name"].as_str() {
                    Some("*") => self.dbg.stop_all(),
                    Some(n) => {
                        if !self.dbg.stop_session(n) {
                            return Err(format!("no running session named \"{n}\""));
                        }
                    }
                    None => self.dbg.stop(),
                }
                done(json!({ "stopped": true }))
            }
            "debug_sessions" => done(json!({ "sessions": self.dbg.sessions().iter().map(|s| json!({
                "name": s.name, "state": state_name(s.state), "focused": s.focused, "thread": s.thread })).collect::<Vec<_>>() })),
            "debug_focus" => {
                let n = arg_str(a, "name")?;
                if !self.dbg.focus(n) {
                    return Err(format!("no running session named \"{n}\""));
                }
                done(self.state_json())
            }
            "debug_wait" => Ok(self.later(Wait::Stop { after: self.resume_mark }, Self::ms(a, 30_000))),
            "debug_continue" | "debug_step" => {
                self.require_paused()?;
                let c = match (tool, a["kind"].as_str()) {
                    ("debug_continue", _) => Command::Continue,
                    (_, Some("over")) => Command::StepOver,
                    (_, Some("into")) => Command::StepInto,
                    (_, Some("out")) => Command::StepOut,
                    _ => return Err("kind must be over, into or out".into()),
                };
                self.resume_mark = self.dbg.stops;
                self.dbg.cmd(c);
                done(json!({ "resumed": true, "hint": "use debug_wait" }))
            }
            "debug_pause" => {
                if self.dbg.state != DbgState::Running {
                    return Err(format!("the debugger is {}", state_name(self.dbg.state)));
                }
                self.resume_mark = self.dbg.stops;
                self.dbg.cmd(Command::Pause);
                Ok(self.later(Wait::Stop { after: self.resume_mark }, Duration::from_secs(10)))
            }
            "debug_breakpoint_set" => {
                let p = abs(arg_str(a, "path")?, host);
                let line = arg_line(a, "line")? - 1;
                // Check before adding: a refused condition must not leave a
                // breakpoint behind that stops every time.
                if let Some(e) = a["condition"].as_str().and_then(|c| super::breakpoints::condition_error(&p, c)) {
                    return Err(format!("invalid condition: {e}"));
                }
                let id = self.dbg.add_breakpoint(&p, line);
                let mut b = self.dbg.bps.iter().find(|b| b.id == id).cloned().ok_or("breakpoint vanished")?;
                for (k, f) in [("condition", &mut b.condition), ("hit_condition", &mut b.hit_condition), ("log_message", &mut b.log_message)] {
                    if let Some(v) = a[k].as_str() {
                        *f = v.to_string();
                    }
                }
                if let Some(e) = a["enabled"].as_bool() {
                    b.enabled = e;
                }
                self.dbg.update_breakpoint(&b);
                let b = self.dbg.bps.iter().find(|x| x.id == id).ok_or("breakpoint vanished")?;
                done(Self::bp_json(b))
            }
            "debug_breakpoint_remove" => {
                let p = abs(arg_str(a, "path")?, host);
                let line = arg_line(a, "line")? - 1;
                let id = self.dbg.breakpoint_at(&p, line).map(|b| b.id).ok_or("no breakpoint on that line")?;
                self.dbg.remove_breakpoint(id);
                done(json!({ "removed": true }))
            }
            "debug_breakpoints" => done(json!({ "breakpoints": self.dbg.bps.iter().map(Self::bp_json).collect::<Vec<_>>() })),
            "debug_breakpoints_clear" => {
                self.dbg.clear_breakpoints();
                done(json!({ "cleared": true }))
            }
            "debug_stack" => {
                self.require_paused()?;
                if a["all"].as_bool() == Some(true) {
                    self.dbg.load_more_frames();
                    Ok(self.later(Wait::AllFrames, Duration::from_secs(20)))
                } else {
                    done(self.frames_json())
                }
            }
            "debug_frame" => {
                self.require_paused()?;
                let i = a["index"].as_u64().ok_or("missing `index`")? as usize;
                if i >= self.dbg.frames.len() {
                    return Err(format!("frame {i} is not loaded ({} loaded)", self.dbg.frames.len()));
                }
                if let Some(super::controller::Event::Navigate { path, line }) = self.dbg.select_frame(i) {
                    host.open_file_at(&path, line);
                }
                Ok(self.later(Wait::Roots, Duration::from_secs(20)))
            }
            "debug_variables" => {
                self.require_paused()?;
                match a["variables_reference"].as_i64() {
                    None => Ok(self.later(Wait::Roots, Duration::from_secs(20))),
                    Some(r) => {
                        self.dbg.vars.next += 1;
                        let node = self.dbg.vars.next;
                        self.dbg.expand(node, r, a["start"].as_i64(), a["count"].as_i64());
                        Ok(self.later(Wait::Children { node }, Duration::from_secs(20)))
                    }
                }
            }
            "debug_watches" => done(self.watches_json()),
            "debug_watch_add" => {
                let e = arg_str(a, "expression")?;
                if !self.watch_add(e) {
                    return Err(format!("`{e}` is watched already (or empty)"));
                }
                done(self.watches_json())
            }
            "debug_watch_remove" => {
                let e = arg_str(a, "expression")?;
                if !self.watch_remove(e) {
                    return Err(format!("`{e}` is not watched"));
                }
                done(self.watches_json())
            }
            "debug_evaluate" => {
                let expr = arg_str(a, "expression")?;
                let frame = a["frame"].as_u64().map(|f| f as usize).or(Some(self.dbg.frame));
                let id = self.dbg.evaluate(expr, frame, "repl").ok_or("no debug session")?;
                Ok(self.later(Wait::Result { id }, Duration::from_secs(30)))
            }
            "debug_dap_request" => {
                let c = arg_str(a, "command")?;
                let id = self.dbg.raw_request(c, a.get("arguments").cloned().unwrap_or(json!({}))).ok_or("no debug session")?;
                Ok(self.later(Wait::Result { id }, Duration::from_secs(60)))
            }
            "debug_events" => {
                let (kind, needle) = (a["kind"].as_str().unwrap_or(""), a["contains"].as_str().unwrap_or("").to_lowercase());
                let limit = a["limit"].as_u64().unwrap_or(50).clamp(1, 2000) as usize;
                let all: Vec<&J> = self.dbg.events.iter().filter(|e| event_matches(e, kind, &needle)).collect();
                let tail: Vec<J> = all[all.len().saturating_sub(limit)..].iter().map(|e| (*e).clone()).collect();
                done(json!({ "events": tail, "matching": all.len(), "log_file": self.dbg.event_log_path() }))
            }
            "debug_events_show" => {
                let root = host.project_root().ok_or("no project is open")?;
                let shown = self.ev.work.show(&root, arg_str(a, "show")?)?;
                host.show_tool_window("debug-events");
                done(json!({ "shown": shown }))
            }
            "debug_wait_event" => {
                let from = self.dbg.events_total;
                let (kind, needle) = (a["kind"].as_str().unwrap_or("").to_string(), a["contains"].as_str().unwrap_or("").to_lowercase());
                Ok(self.later(Wait::Event { kind, needle, from }, Self::ms(a, 30_000)))
            }
            "debug_probes" => done(json!({ "packs": self.dbg.probe_packs() })),
            "debug_probes_set" => {
                self.dbg.set_probe_packs(a["packs"].clone())?;
                done(json!({ "points": crate::probes::flatten(&a["packs"]).len(), "saved": host.project_root().is_some() }))
            }
            _ => Err(format!("unknown tool {tool}")),
        }
    }

    /// An answer that was waiting, if it is there now.
    pub(super) fn wait(&mut self, w: &Wait) -> Option<Result<J, String>> {
        match w {
            Wait::Stop { after } => {
                if self.dbg.state == DbgState::Paused && self.dbg.stops > *after {
                    Some(Ok(self.state_json()))
                } else if self.dbg.state == DbgState::Detached {
                    Some(Ok(json!({ "state": "detached", "note": "the debug session ended" })))
                } else {
                    None
                }
            }
            Wait::Roots => (!self.dbg.vars.roots.is_empty() || self.dbg.state != DbgState::Paused).then(|| Ok(self.roots_json())),
            Wait::Children { node } => match self.dbg.vars.children.get(node) {
                Some(Some(kids)) => Some(Ok(json!({ "variables": kids.iter().map(|(id, v)| var_json(Some(*id), v)).collect::<Vec<_>>() }))),
                _ if self.dbg.state != DbgState::Paused => Some(Err("not paused any more".into())),
                _ => None,
            },
            Wait::Result { id } => self.dbg.take_result(*id).map(|v| match v.get("error") {
                Some(e) if v.get("value").is_none() && v.get("success").is_none() => Err(e.as_str().unwrap_or("error").to_string()),
                _ => Ok(v),
            }),
            Wait::Event { kind, needle, from } => {
                let fresh = (self.dbg.events_total - from).min(self.dbg.events.len() as u64) as usize;
                let start = self.dbg.events.len() - fresh;
                self.dbg.events.iter().skip(start).find(|e| event_matches(e, kind, needle)).map(|e| Ok(e.clone()))
            }
            Wait::AllFrames => {
                let total = self.dbg.total_frames.unwrap_or(self.dbg.frames.len());
                if self.dbg.frames.len() >= total || self.dbg.state != DbgState::Paused {
                    Some(Ok(self.frames_json()))
                } else {
                    self.dbg.load_more_frames();
                    None
                }
            }
        }
    }

    /// A wait that ran out of time.
    pub(super) fn timeout(&self, w: &Wait) -> Result<J, String> {
        match w {
            Wait::Stop { .. } => Ok(json!({ "state": state_name(self.dbg.state), "timeout": true,
                "note": "no stop yet — trigger the code path (e.g. run_task with curl), or wait again" })),
            Wait::Event { .. } => Err("timed out: no matching event yet (is the debugger running and the code path exercised?)".into()),
            _ => Err("timed out".into()),
        }
    }
}

/// The module's tools.
pub(super) fn list() -> Vec<McpTool> {
    let t = |name, risk, description, params| McpTool { screen: false, name, group: "debug", description, params, risk };
    let obj = |props: J, req: &[&str]| json!({ "type": "object", "properties": props, "required": req });
    let mut v = vec![
        t("debug_show", Risk::Read, "Show the Debug window (frames, variables, breakpoints) to the user.", obj(json!({}), &[])).on_screen(),
        t("debug_configurations_dialog", Risk::Read, "Open Run/Debug Configurations for the user (name = select the configuration whose name contains it).", obj(json!({ "name": { "type": "string" } }), &[])).on_screen(),
        t("debug_action", Risk::Run,
          "Do what a debugger button / key does: debug (start the selected configuration), resume, pause, stop, step_over, step_into, step_out, run_to_cursor (the editor's caret), toggle_breakpoint / edit_breakpoint (the caret's line).",
          obj(json!({ "action": { "type": "string", "enum": Act::ALL.iter().map(|a| a.id()).collect::<Vec<_>>() } }), &["action"])).on_screen(),
        t("debug_hotswap", Risk::Run, "Reload Changed Classes: compile, then reload the changed Java classes into the program being debugged.", obj(json!({}), &[])),
        t("debug_breakpoints_enable", Risk::Edit, "Enable (enabled=true) or disable every breakpoint.", obj(json!({ "enabled": { "type": "boolean" } }), &["enabled"])),
    ];
    v.extend(super::descriptions::all());
    v
}
