//! [`AgentBackend`] for the local **Claude Code** CLI, run headless:
//!
//! ```text
//! claude -p --input-format stream-json --output-format stream-json --verbose
//!        --include-partial-messages --permission-prompt-tool stdio
//!        --permission-mode <default|acceptEdits|plan> [--model m] [--effort e] [--resume id]
//! ```
//!
//! One process per conversation; each user message is a JSON line on stdin,
//! every event a JSON line on stdout (verified against Claude Code 2.1):
//!
//! | stdout `type` | meaning | → [`AgentEvent`] |
//! |---|---|---|
//! | `system` / `init` | session id, model, MCP servers, tools | `Started` |
//! | `stream_event` (`content_block_delta`) | streamed text / thinking | `TextDelta` / `Thinking` |
//! | `assistant` | complete blocks: `text`, `tool_use` | `Text`, `ToolUse` |
//! | `user` with `tool_result` | tool output | `ToolResult` |
//! | `control_request` / `can_use_tool` | permission needed | `Permission` |
//! | `result` | end of turn, duration, cost | `Done` |
//!
//! Permission answers go back as `control_response` lines (`behavior: allow`
//! with the original input, plus the CLI's own suggestions for "always", or
//! `behavior: deny` with a message). Interrupting sends a `control_request`
//! with `subtype: interrupt`. The conversation is resumable: restarting with
//! `--resume <session id>` keeps history (used when mode/model change).
//!
//! The model list is the account's own ([`models`]): the CLI answers an
//! `initialize` control request with every model its `/model` picker offers.

use super::{AgentBackend, AgentEvent, Mode, Options};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

const SYSTEM_HINT: &str = "You are the agent in the chat panel of kernway studio, talking to the user who is looking at it. \
kernway's MCP tools (mcp__kernway__*) operate that editor: open files and jump to lines, build modules, run Docker Compose, \
start/stop debug sessions, set breakpoints (conditions, logpoints), inspect stacks and variables, and read captured events \
(SQL with values, HTTP, Kafka). Prefer them for anything the user should see in the editor. Messages may start with an \
[Editor context] block describing the active file, cursor and selection.";

pub struct ClaudeCode {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Receiver<AgentEvent>,
    tx: Sender<AgentEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    /// Pending permission requests: id → (original input, "always" suggestions).
    pending: Arc<Mutex<HashMap<String, (J, J)>>>,
    opts: Option<Options>,
    session: Arc<Mutex<Option<String>>>,
    next_id: u64,
}

impl ClaudeCode {
    pub fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            child: None,
            stdin: None,
            rx,
            tx,
            notify: Arc::new(notify),
            pending: Default::default(),
            opts: None,
            session: Default::default(),
            next_id: 1,
        }
    }

    /// The session id of the conversation (to resume it).
    pub fn session_id(&self) -> Option<String> {
        self.session.lock().unwrap().clone()
    }

    fn write(&mut self, v: &J) -> Result<(), String> {
        let w = self.stdin.as_mut().ok_or("the agent is not running")?;
        writeln!(w, "{v}").and_then(|_| w.flush()).map_err(|e| format!("cannot talk to Claude Code: {e}"))
    }
}

fn text_of(content: &J) -> String {
    match content {
        J::String(s) => s.clone(),
        J::Array(a) => a.iter().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

/// One stdout line → events.
fn translate(line: &str, pending: &Mutex<HashMap<String, (J, J)>>, session: &Mutex<Option<String>>) -> Vec<AgentEvent> {
    let Ok(o) = serde_json::from_str::<J>(line) else { return vec![] };
    let mut out = vec![];
    match (o["type"].as_str().unwrap_or(""), o["subtype"].as_str().unwrap_or("")) {
        ("system", "init") => {
            let id = o["session_id"].as_str().unwrap_or("").to_string();
            *session.lock().unwrap() = Some(id.clone());
            let servers = o["mcp_servers"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|m| (m["name"].as_str().unwrap_or("").to_string(), m["status"].as_str().unwrap_or("").to_string()))
                .collect();
            out.push(AgentEvent::Started {
                session_id: id,
                model: o["model"].as_str().unwrap_or("").to_string(),
                servers,
                tools: o["tools"].as_array().map(|a| a.len()).unwrap_or(0),
            });
        }
        ("stream_event", _) => {
            let e = &o["event"];
            if e["type"] == "content_block_delta" {
                match e["delta"]["type"].as_str() {
                    Some("text_delta") => out.push(AgentEvent::TextDelta(e["delta"]["text"].as_str().unwrap_or("").to_string())),
                    Some("thinking_delta") => out.push(AgentEvent::Thinking),
                    _ => {}
                }
            }
        }
        ("assistant", _) if o["parent_tool_use_id"].is_null() => {
            for b in o["message"]["content"].as_array().into_iter().flatten() {
                match b["type"].as_str() {
                    Some("text") => out.push(AgentEvent::Text(b["text"].as_str().unwrap_or("").to_string())),
                    Some("tool_use") => out.push(AgentEvent::ToolUse {
                        id: b["id"].as_str().unwrap_or("").to_string(),
                        name: b["name"].as_str().unwrap_or("").to_string(),
                        input: b["input"].clone(),
                    }),
                    _ => {}
                }
            }
        }
        ("user", _) if o["parent_tool_use_id"].is_null() => {
            for b in o["message"]["content"].as_array().into_iter().flatten() {
                if b["type"] == "tool_result" {
                    out.push(AgentEvent::ToolResult {
                        id: b["tool_use_id"].as_str().unwrap_or("").to_string(),
                        output: text_of(&b["content"]),
                        is_error: b["is_error"].as_bool().unwrap_or(false),
                    });
                }
            }
        }
        ("control_request", _) if o["request"]["subtype"] == "can_use_tool" => {
            let r = &o["request"];
            let id = o["request_id"].as_str().unwrap_or("").to_string();
            let suggestions = r["permission_suggestions"].clone();
            pending.lock().unwrap().insert(id.clone(), (r["input"].clone(), suggestions.clone()));
            out.push(AgentEvent::Permission {
                request_id: id,
                // The tool's own name (mcp__kernway__debug_start): what "Don't
                // ask again" remembers, the same name kernway's approval knows.
                tool: r["tool_name"].as_str().or(r["display_name"].as_str()).unwrap_or("").to_string(),
                input: r["input"].clone(),
                description: r["description"].as_str().unwrap_or("").to_string(),
                can_always: suggestions.as_array().is_some_and(|a| !a.is_empty()),
            });
        }
        ("result", sub) => out.push(AgentEvent::Done {
            is_error: sub != "success" || o["is_error"].as_bool().unwrap_or(false),
            duration_ms: o["duration_ms"].as_u64().unwrap_or(0),
            cost_usd: o["total_cost_usd"].as_f64().unwrap_or(0.0),
            summary: o["result"].as_str().unwrap_or("").to_string(),
            usage: super::Usage {
                input: o["usage"]["input_tokens"].as_u64().unwrap_or(0),
                output: o["usage"]["output_tokens"].as_u64().unwrap_or(0),
                cache_read: o["usage"]["cache_read_input_tokens"].as_u64().unwrap_or(0),
                cache_write: o["usage"]["cache_creation_input_tokens"].as_u64().unwrap_or(0),
            },
        }),
        _ => {}
    }
    out
}

/// Fallback list while the real one loads (or if the CLI cannot be asked):
/// the aliases every Claude Code version understands, in the CLI's own order.
const FALLBACK_MODELS: &[(&str, &str)] = &[("", "Default model"), ("opus", "Opus"), ("fable", "Fable"), ("sonnet", "Sonnet"), ("haiku", "Haiku")];

/// One model as the CLI reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    /// What `--model` takes ("" = the account's default).
    pub value: &'static str,
    /// "Opus 5.5", "Default (Opus 5.5)".
    pub label: &'static str,
    /// Effort levels it accepts (`--effort`); empty = no effort setting.
    pub efforts: Vec<String>,
}

/// Parse the `models` array of the CLI's `initialize` control response.
pub fn parse_models(models: &J) -> Vec<ModelInfo> {
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    models
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| {
                    let value = m["value"].as_str()?;
                    let name = m["displayName"].as_str().unwrap_or(value);
                    // "default" is the account's own choice: no --model flag, and
                    // the label names the model it resolves to.
                    let (value, label) = if value == "default" {
                        let resolved = m["description"].as_str().and_then(|d| d.split(" · ").next()).unwrap_or("recommended");
                        ("", format!("Default ({resolved})"))
                    } else {
                        (value, name.to_string())
                    };
                    let efforts = m["supportedEffortLevels"].as_array().map(|e| e.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
                    Some(ModelInfo { value: leak(value.to_string()), label: leak(label), efforts })
                })
                .collect::<Vec<_>>()
        })
        .map(merge_default)
        .unwrap_or_default()
}

/// "Default (Opus 5.5)" next to "Opus 5.5" is one model twice: kept once, by
/// its name, first (it is the one used when nothing is chosen) and without
/// `--model` (the account's own default, as before).
fn merge_default(mut list: Vec<ModelInfo>) -> Vec<ModelInfo> {
    let Some(d) = list.iter().position(|m| m.value.is_empty()) else { return list };
    let resolved = list[d].label.strip_prefix("Default (").and_then(|l| l.strip_suffix(')')).unwrap_or("");
    let Some(same) = list.iter().position(|m| !m.value.is_empty() && m.label == resolved) else { return list };
    let named = list.remove(same);
    let d = list.iter().position(|m| m.value.is_empty()).unwrap_or(0);
    list[d].label = named.label;
    if list[d].efforts.is_empty() {
        list[d].efforts = named.efforts;
    }
    list
}

/// Ask the CLI which models this account can use: start it headless, send the
/// SDK's `initialize` control request (no prompt, no tokens spent) and read the
/// `models` of its answer. Takes ~1–3 s, so it runs once, in the background.
fn fetch_models() -> Option<Vec<ModelInfo>> {
    let exe = crate::automation::remote::claude_cli()?;
    let mut child = studio_sys::process::command(exe)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let _ = writeln!(stdin, "{}", json!({ "type": "control_request", "request_id": "kernway-models", "request": { "subtype": "initialize" } }));
    let _ = stdin.flush();
    let out = BufReader::new(child.stdout.take()?);
    let mut found = None;
    for line in out.lines().map_while(Result::ok).take(200) {
        let Ok(o) = serde_json::from_str::<J>(&line) else { continue };
        if o["type"] == "control_response" {
            let r = &o["response"];
            let models = if r["response"].is_object() { &r["response"]["models"] } else { &r["models"] };
            found = Some(parse_models(models)).filter(|m| !m.is_empty());
            break;
        }
    }
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    found
}

/// The models of this Claude Code account — exactly what its own `/model`
/// picker shows. Returns the fallback aliases until the background query
/// answers (then the real list, cached for the rest of the run).
pub fn models() -> Vec<ModelInfo> {
    use std::sync::OnceLock;
    static LIST: OnceLock<Mutex<Option<Vec<ModelInfo>>>> = OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();
    let list = LIST.get_or_init(Default::default);
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            if let Some(m) = fetch_models() {
                *LIST.get().unwrap().lock().unwrap() = Some(m);
            }
        });
    });
    list.lock().unwrap().clone().unwrap_or_else(|| {
        FALLBACK_MODELS.iter().map(|(v, l)| ModelInfo { value: v, label: l, efforts: vec![] }).collect()
    })
}

impl AgentBackend for ClaudeCode {
    fn name(&self) -> &'static str {
        "Claude Code"
    }

    fn models(&self) -> Vec<(&'static str, &'static str)> {
        models().into_iter().map(|m| (m.value, m.label)).collect()
    }

    fn running(&self) -> bool {
        self.child.is_some()
    }

    fn start(&mut self, opts: Options) -> Result<(), String> {
        self.stop();
        let exe = crate::automation::remote::claude_cli().ok_or("Claude Code is not installed (`claude` not found on PATH)")?;
        let mut cmd = studio_sys::process::command(exe);
        cmd.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages"])
            .args(["--permission-prompt-tool", "stdio"])
            .args(["--permission-mode", match opts.mode {
                Mode::Agent => "default",
                Mode::AutoEdit => "acceptEdits",
                Mode::Ask => "plan",
                Mode::Auto => "auto",
            }])
            .args(["--append-system-prompt", SYSTEM_HINT]);
        if !opts.model.is_empty() {
            cmd.args(["--model", &opts.model]);
        }
        if !opts.effort.is_empty() {
            cmd.args(["--effort", &opts.effort]);
        }
        if let Some(id) = &opts.resume {
            cmd.args(["--resume", id]);
        }
        cmd.current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let auto = opts.mode == Mode::Auto;
        if auto {
            // Its kernway MCP server (a child) says so on every call; the pid
            // below covers a CLI that does not pass its environment on.
            cmd.env("KERNWAY_AGENT_AUTO", "1");
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot start Claude Code: {e}"))?;
        crate::automation::set_auto_agent(child.id(), auto);
        self.stdin = child.stdin.take();
        let (tx, notify, pending, session) = (self.tx.clone(), self.notify.clone(), self.pending.clone(), self.session.clone());
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let evs = translate(&line, &pending, &session);
                    if !evs.is_empty() {
                        for e in evs {
                            let _ = tx.send(e);
                        }
                        notify();
                    }
                }
            });
        }
        let (tx, notify) = (self.tx.clone(), self.notify.clone());
        if let Some(err) = child.stderr.take() {
            std::thread::spawn(move || {
                let mut last = vec![];
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    last.push(line);
                    if last.len() > 5 {
                        last.remove(0);
                    }
                }
                let why = last.join(" ").trim().to_string();
                let _ = tx.send(AgentEvent::Exited(if why.is_empty() { "Claude Code ended".into() } else { why }));
                notify();
            });
        }
        self.child = Some(child);
        self.opts = Some(opts);
        Ok(())
    }

    fn send(&mut self, text: &str) -> Result<(), String> {
        if self.child.is_none() {
            let mut o = self.opts.clone().ok_or("the agent has no options yet")?;
            o.resume = self.session_id().or(o.resume);
            self.start(o)?;
        }
        self.write(&json!({ "type": "user", "message": { "role": "user", "content": text } }))
    }

    /// Claude sees the pictures themselves: image blocks before the text.
    fn send_with_images(&mut self, text: &str, images: &[PathBuf]) -> Result<(), String> {
        if images.is_empty() {
            return self.send(text);
        }
        if self.child.is_none() {
            let mut o = self.opts.clone().ok_or("the agent has no options yet")?;
            o.resume = self.session_id().or(o.resume);
            self.start(o)?;
        }
        let mut content: Vec<J> = vec![];
        for p in images {
            let data = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
            content.push(json!({ "type": "image", "source": { "type": "base64", "media_type": super::image_type(p), "data": crate::automation::base64(&data) } }));
        }
        content.push(json!({ "type": "text", "text": text }));
        self.write(&json!({ "type": "user", "message": { "role": "user", "content": content } }))
    }

    fn answer(&mut self, request_id: &str, allow: bool, always: bool) {
        let Some((input, suggestions)) = self.pending.lock().unwrap().remove(request_id) else { return };
        let response = if allow {
            let mut r = json!({ "behavior": "allow", "updatedInput": input });
            if always && suggestions.as_array().is_some_and(|a| !a.is_empty()) {
                r["updatedPermissions"] = suggestions;
            }
            r
        } else {
            json!({ "behavior": "deny", "message": "The user declined this in kernway." })
        };
        let _ = self.write(&json!({ "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response } }));
    }

    fn interrupt(&mut self) {
        let id = format!("kernway-{}", self.next_id);
        self.next_id += 1;
        let _ = self.write(&json!({ "type": "control_request", "request_id": id, "request": { "subtype": "interrupt" } }));
    }

    fn stop(&mut self) {
        self.stdin = None; // EOF ends the CLI's input loop
        if let Some(mut c) = self.child.take() {
            crate::automation::set_auto_agent(c.id(), false);
            crate::console::kill_tree(&mut c);
        }
        self.pending.lock().unwrap().clear();
    }

    fn poll(&mut self) -> Vec<AgentEvent> {
        let mut v: Vec<AgentEvent> = self.rx.try_iter().collect();
        if let Some(c) = &mut self.child
            && let Ok(Some(_)) = c.try_wait()
        {
            self.child = None;
            self.stdin = None;
            if !v.iter().any(|e| matches!(e, AgentEvent::Exited(_))) {
                v.push(AgentEvent::Exited("Claude Code ended".into()));
            }
        }
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_from_initialize() {
        let m = parse_models(&serde_json::from_str(r#"[
            {"value":"default","displayName":"Default (recommended)","description":"Opus 5.5 · Best for everyday","supportedEffortLevels":["low","high"]},
            {"value":"fable","displayName":"Fable 5.2"},
            {"value":"claude-haiku-4-5-20251001","displayName":"Haiku 4.5"}]"#).unwrap());
        assert_eq!(m[0].value, "");
        assert_eq!(m[0].label, "Default (Opus 5.5)");
        assert_eq!(m[0].efforts, ["low", "high"]);
        assert_eq!((m[1].value, m[1].label), ("fable", "Fable 5.2"));
        assert_eq!(m[2].value, "claude-haiku-4-5-20251001");
        assert!(m[2].efforts.is_empty());
    }

    /// Purpose: the model list never shows one model twice ("Default (Opus
    /// 5.5)" and "Opus 5.5"). Input: the CLI's list with the default
    /// resolving to a model it also lists. Expected: one "Opus 5.5" row,
    /// first, without --model (the account's default); the others after it.
    #[test]
    fn the_default_model_is_listed_once_by_its_name() {
        let m = parse_models(&serde_json::from_str(r#"[
            {"value":"default","displayName":"Default (recommended)","description":"Opus 5.5 · Best for everyday","supportedEffortLevels":["low","high"]},
            {"value":"opus","displayName":"Opus 5.5","supportedEffortLevels":["low","high"]},
            {"value":"fable","displayName":"Fable 5.2"},
            {"value":"sonnet","displayName":"Sonnet 5.5"}]"#).unwrap());
        let rows: Vec<(&str, &str)> = m.iter().map(|x| (x.value, x.label)).collect();
        assert_eq!(rows, [("", "Opus 5.5"), ("fable", "Fable 5.2"), ("sonnet", "Sonnet 5.5")]);
    }

    #[test]
    fn translates_stream_json() {
        let pending = Mutex::new(HashMap::new());
        let session = Mutex::new(None);
        let t = |l: &str| translate(l, &pending, &session);
        let e = t(r#"{"type":"system","subtype":"init","session_id":"s1","model":"m","tools":["a","b"],"mcp_servers":[{"name":"kernway","status":"connected"}]}"#);
        assert!(matches!(&e[0], AgentEvent::Started { session_id, tools: 2, servers, .. } if session_id == "s1" && servers[0].0 == "kernway"));
        assert_eq!(session.lock().unwrap().as_deref(), Some("s1"));
        let e = t(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#);
        assert!(matches!(&e[0], AgentEvent::TextDelta(s) if s == "Hel"));
        let e = t(r#"{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"Hello"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#);
        assert!(matches!(&e[1], AgentEvent::ToolUse { name, .. } if name == "Bash"));
        let e = t(r#"{"type":"user","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"a.txt"}],"is_error":false}]}}"#);
        assert!(matches!(&e[0], AgentEvent::ToolResult { output, .. } if output == "a.txt"));
        // Purpose: the chat shows the tokens a turn used (it showed none). Input: a
        // `result` with Claude's usage. Expected: in / out / cache read / cache written.
        let e = t(r#"{"type":"result","subtype":"success","duration_ms":900,"total_cost_usd":0.02,"result":"ok","usage":{"input_tokens":12,"output_tokens":340,"cache_read_input_tokens":80000,"cache_creation_input_tokens":2500}}"#);
        assert!(matches!(&e[0], AgentEvent::Done { usage, .. } if *usage == crate::agent::Usage { input: 12, output: 340, cache_read: 80000, cache_write: 2500 }), "{e:?}");
        let e = t(r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","display_name":"Write","input":{"file_path":"x"},"description":"x","permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}]}}"#);
        assert!(matches!(&e[0], AgentEvent::Permission { request_id, can_always: true, .. } if request_id == "r1"));
        assert!(pending.lock().unwrap().contains_key("r1"));
        let e = t(r#"{"type":"result","subtype":"success","duration_ms":1200,"total_cost_usd":0.01,"result":"done"}"#);
        assert!(matches!(&e[0], AgentEvent::Done { is_error: false, duration_ms: 1200, .. }));
        // Sub-agent traffic is not shown as top-level chat.
        assert!(t(r#"{"type":"assistant","parent_tool_use_id":"t9","message":{"content":[{"type":"text","text":"inner"}]}}"#).is_empty());
    }
}
