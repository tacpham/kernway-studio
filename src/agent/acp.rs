//! [`AgentBackend`] for any **Agent Client Protocol** agent (ACP — the "DAP
//! of coding agents": Gemini CLI `--experimental-acp`, Goose `acp`, OpenCode
//! `acp`, the Claude Code / Codex ACP adapters, or your own).
//!
//! JSON-RPC 2.0, one message per line on the agent's stdin/stdout:
//!
//! ```text
//! kernway → agent   initialize {protocolVersion: 1, clientCapabilities: {fs: read+write}}
//!                   session/new {cwd, mcpServers: [kernway]}  (session/load to resume)
//!                   session/prompt {sessionId, prompt: [{type: text, text}]} → {stopReason}
//!                   session/cancel (notification)
//! agent → kernway   session/update  agent_message_chunk · agent_thought_chunk ·
//!                                   tool_call · tool_call_update · plan
//!                   session/request_permission {toolCall, options} → {outcome}
//!                   fs/read_text_file · fs/write_text_file
//! ```
//!
//! kernway's MCP server is handed to the agent in `session/new`, so every ACP
//! agent can drive the editor, builds, Docker and the debugger.

use super::{AgentBackend, AgentEvent, Options};
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// What a pending JSON-RPC request of ours was.
#[derive(Clone, Copy, PartialEq)]
enum Req {
    Initialize,
    NewSession,
    Prompt,
}

#[derive(Default)]
struct Shared {
    stdin: Option<ChildStdin>,
    next_id: i64,
    pending: HashMap<i64, Req>,
    session: Option<String>,
    can_load: bool,
    /// Prompts typed before the session was ready.
    queued: Vec<String>,
    /// Permission requests from the agent: our id → (rpc id, options).
    permissions: HashMap<String, (J, J)>,
    cwd: String,
    resume: Option<String>,
    started: Option<std::time::Instant>,
    /// Tool calls already announced (title shown once).
    tools: HashMap<String, String>,
}

impl Shared {
    fn write(&mut self, v: &J) {
        if let Some(w) = &mut self.stdin {
            let _ = writeln!(w, "{v}").and_then(|_| w.flush());
        }
    }
    fn request(&mut self, method: &str, params: J, kind: Req) {
        self.next_id += 1;
        let id = self.next_id;
        self.pending.insert(id, kind);
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
    }
    fn respond(&mut self, id: &J, result: J) {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }
    fn respond_err(&mut self, id: &J, msg: &str) {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": msg } }));
    }
    fn mcp_servers() -> J {
        let (cmd, args) = super::kernway_mcp();
        json!([{ "name": "kernway", "command": cmd, "args": args, "env": [] }])
    }
    fn prompt(&mut self, text: &str) {
        let Some(s) = self.session.clone() else {
            self.queued.push(text.to_string());
            return;
        };
        self.started = Some(std::time::Instant::now());
        self.request("session/prompt", json!({ "sessionId": s, "prompt": [{ "type": "text", "text": text }] }), Req::Prompt);
    }
}

pub struct Acp {
    label: String,
    command: String,
    args: Vec<String>,
    child: Option<Child>,
    shared: Arc<Mutex<Shared>>,
    rx: Receiver<AgentEvent>,
    tx: Sender<AgentEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    opts: Option<Options>,
}

impl Acp {
    pub fn new(label: &str, command: &str, args: Vec<String>, notify: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            label: label.into(),
            command: command.into(),
            args,
            child: None,
            shared: Default::default(),
            rx,
            tx,
            notify: Arc::new(notify),
            opts: None,
        }
    }
}

fn text_of(content: &J) -> String {
    match content {
        J::Array(a) => a
            .iter()
            .map(|c| match c["type"].as_str() {
                Some("content") => text_of(&c["content"]),
                Some("diff") => format!("edited {}", c["path"].as_str().unwrap_or("")),
                _ => c["text"].as_str().unwrap_or("").to_string(),
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        J::Object(_) => content["text"].as_str().map(String::from).unwrap_or_else(|| text_of(&content["content"])),
        J::String(s) => s.clone(),
        _ => String::new(),
    }
}

/// ACP paths are absolute; tolerate relative ones (relative to the session's cwd).
fn resolve(cwd: &str, path: &str) -> String {
    let p = std::path::Path::new(path);
    if p.is_absolute() { path.to_string() } else { std::path::Path::new(cwd).join(p).display().to_string() }
}

/// Handle one line from the agent; returns events for the UI.
fn handle(line: &str, sh: &mut Shared) -> Vec<AgentEvent> {
    let Ok(m) = serde_json::from_str::<J>(line) else { return vec![] };
    let mut out = vec![];
    // ---- responses to our requests
    if m.get("method").is_none()
        && let Some(id) = m["id"].as_i64()
    {
        let Some(kind) = sh.pending.remove(&id) else { return out };
        if let Some(e) = m.get("error") {
            let msg = e["message"].as_str().unwrap_or("error").to_string();
            out.push(AgentEvent::Error(match kind {
                Req::Initialize | Req::NewSession if msg.to_lowercase().contains("auth") => format!("{msg} — sign in with the agent's own CLI first"),
                _ => msg,
            }));
            if kind == Req::Prompt {
                out.push(AgentEvent::Done { is_error: true, duration_ms: 0, cost_usd: 0.0, summary: String::new(), usage: Default::default() });
            }
            return out;
        }
        let r = &m["result"];
        match kind {
            Req::Initialize => {
                sh.can_load = r["agentCapabilities"]["loadSession"].as_bool().unwrap_or(false);
                let cwd = sh.cwd.clone();
                match (sh.resume.clone(), sh.can_load) {
                    (Some(s), true) => {
                        sh.session = Some(s.clone());
                        sh.request("session/load", json!({ "sessionId": s, "cwd": cwd, "mcpServers": Shared::mcp_servers() }), Req::NewSession);
                    }
                    _ => sh.request("session/new", json!({ "cwd": cwd, "mcpServers": Shared::mcp_servers() }), Req::NewSession),
                }
            }
            Req::NewSession => {
                if let Some(s) = r["sessionId"].as_str() {
                    sh.session = Some(s.to_string());
                }
                let model = r["models"]["currentModelId"].as_str().unwrap_or("").to_string();
                out.push(AgentEvent::Started {
                    session_id: sh.session.clone().unwrap_or_default(),
                    model,
                    servers: vec![("kernway".into(), "passed".into())],
                    tools: 0,
                });
                for q in std::mem::take(&mut sh.queued) {
                    sh.prompt(&q);
                }
            }
            Req::Prompt => out.push(AgentEvent::Done {
                is_error: matches!(r["stopReason"].as_str(), Some("refusal")),
                duration_ms: sh.started.map(|t| t.elapsed().as_millis() as u64).unwrap_or(0),
                cost_usd: 0.0,
                summary: r["stopReason"].as_str().unwrap_or("").to_string(),
                // ACP does not report tokens.
                usage: Default::default(),
            }),
        }
        return out;
    }
    // ---- notifications and requests from the agent
    let p = &m["params"];
    match m["method"].as_str().unwrap_or("") {
        "session/update" => {
            let u = &p["update"];
            match u["sessionUpdate"].as_str().unwrap_or("") {
                "agent_message_chunk" => out.push(AgentEvent::TextDelta(text_of(&u["content"]))),
                "agent_thought_chunk" => out.push(AgentEvent::Thinking),
                "tool_call" => {
                    let id = u["toolCallId"].as_str().unwrap_or("").to_string();
                    let title = u["title"].as_str().unwrap_or("tool").to_string();
                    sh.tools.insert(id.clone(), title.clone());
                    out.push(AgentEvent::ToolUse { id: id.clone(), name: title, input: u["rawInput"].clone() });
                    if matches!(u["status"].as_str(), Some("completed") | Some("failed")) {
                        out.push(AgentEvent::ToolResult { id, output: text_of(&u["content"]), is_error: u["status"] == "failed" });
                    }
                }
                "tool_call_update" => {
                    let id = u["toolCallId"].as_str().unwrap_or("").to_string();
                    if matches!(u["status"].as_str(), Some("completed") | Some("failed")) {
                        let mut output = text_of(&u["content"]);
                        if output.is_empty() && !u["rawOutput"].is_null() {
                            output = u["rawOutput"].to_string();
                        }
                        out.push(AgentEvent::ToolResult { id, output, is_error: u["status"] == "failed" });
                    }
                }
                "plan" => {
                    let steps: Vec<String> = u["entries"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        // Markdown task marks in plain ASCII: this is text (the tool's
                        // input), and ballot-box characters depend on the font.
                        .map(|e| format!("{} {}", if e["status"] == "completed" { "[x]" } else { "[ ]" }, e["content"].as_str().unwrap_or("")))
                        .collect();
                    out.push(AgentEvent::ToolUse { id: format!("plan-{}", steps.len()), name: "plan".into(), input: json!({ "steps": steps }) });
                }
                _ => {}
            }
        }
        "session/request_permission" => {
            let key = format!("acp-{}", m["id"]);
            let tc = &p["toolCall"];
            let can_always = p["options"].as_array().into_iter().flatten().any(|o| o["kind"] == "allow_always");
            sh.permissions.insert(key.clone(), (m["id"].clone(), p["options"].clone()));
            out.push(AgentEvent::Permission {
                request_id: key,
                tool: tc["title"].as_str().unwrap_or("tool").to_string(),
                input: tc["rawInput"].clone(),
                description: text_of(&tc["content"]),
                can_always,
            });
        }
        "fs/read_text_file" => {
            let id = m["id"].clone();
            let path = &resolve(&sh.cwd, p["path"].as_str().unwrap_or(""));
            match std::fs::read_to_string(path) {
                Ok(t) => {
                    let start = p["line"].as_u64().unwrap_or(1).max(1) as usize - 1;
                    let limit = p["limit"].as_u64().map(|l| l as usize).unwrap_or(usize::MAX);
                    let content: String = if start == 0 && limit == usize::MAX {
                        t
                    } else {
                        t.lines().skip(start).take(limit).collect::<Vec<_>>().join("\n")
                    };
                    sh.respond(&id, json!({ "content": content }));
                }
                Err(e) => sh.respond_err(&id, &format!("{path}: {e}")),
            }
        }
        "fs/write_text_file" => {
            let id = m["id"].clone();
            let path = &resolve(&sh.cwd, p["path"].as_str().unwrap_or(""));
            out.push(AgentEvent::FileBefore { path: std::path::PathBuf::from(path), content: std::fs::read(path).ok() });
            match std::fs::write(path, p["content"].as_str().unwrap_or("")) {
                Ok(()) => sh.respond(&id, J::Null),
                Err(e) => sh.respond_err(&id, &format!("{path}: {e}")),
            }
        }
        other if !m["id"].is_null() => sh.respond_err(&m["id"].clone(), &format!("kernway does not support {other}")),
        _ => {}
    }
    out
}

impl AgentBackend for Acp {
    fn name(&self) -> &'static str {
        "ACP agent"
    }
    fn models(&self) -> Vec<(&'static str, &'static str)> {
        vec![("", "Agent's default model")]
    }
    fn running(&self) -> bool {
        self.child.is_some()
    }
    fn start(&mut self, opts: Options) -> Result<(), String> {
        self.stop();
        let mut cmd = studio_sys::process::command(&self.command);
        cmd.args(&self.args).current_dir(&opts.cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot start {}: {e}", self.label))?;
        {
            let mut sh = self.shared.lock().unwrap();
            *sh = Shared { stdin: child.stdin.take(), cwd: opts.cwd.display().to_string(), resume: opts.resume.clone(), ..Default::default() };
            sh.request(
                "initialize",
                json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": true, "writeTextFile": true }, "terminal": false },
                        "clientInfo": { "name": "kernway", "version": env!("CARGO_PKG_VERSION") } }),
                Req::Initialize,
            );
        }
        let (shared, tx, notify) = (self.shared.clone(), self.tx.clone(), self.notify.clone());
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let evs = handle(&line, &mut shared.lock().unwrap());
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
                for l in BufReader::new(err).lines().map_while(Result::ok) {
                    last.push(l);
                    if last.len() > 4 {
                        last.remove(0);
                    }
                }
                let _ = tx.send(AgentEvent::Exited(last.join(" ")));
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
            o.resume = self.shared.lock().unwrap().session.clone().or(o.resume);
            self.start(o)?;
        }
        self.shared.lock().unwrap().prompt(text);
        Ok(())
    }
    fn answer(&mut self, request_id: &str, allow: bool, always: bool) {
        let mut sh = self.shared.lock().unwrap();
        let Some((rpc_id, options)) = sh.permissions.remove(request_id) else { return };
        let want = match (allow, always) {
            (true, true) => ["allow_always", "allow_once"],
            (true, false) => ["allow_once", "allow_always"],
            (false, _) => ["reject_once", "reject_always"],
        };
        let opts = options.as_array().cloned().unwrap_or_default();
        let chosen = want.iter().find_map(|k| opts.iter().find(|o| o["kind"] == *k)).and_then(|o| o["optionId"].as_str().map(String::from));
        let outcome = match chosen {
            Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        };
        sh.respond(&rpc_id, outcome);
    }
    fn interrupt(&mut self) {
        let mut sh = self.shared.lock().unwrap();
        if let Some(s) = sh.session.clone() {
            sh.write(&json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": s } }));
        }
    }
    fn stop(&mut self) {
        self.shared.lock().unwrap().stdin = None;
        if let Some(mut c) = self.child.take() {
            crate::console::kill_tree(&mut c);
        }
    }
    fn poll(&mut self) -> Vec<AgentEvent> {
        let v: Vec<AgentEvent> = self.rx.try_iter().collect();
        if let Some(c) = &mut self.child
            && let Ok(Some(_)) = c.try_wait()
        {
            self.child = None;
        }
        v
    }
}
