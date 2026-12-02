//! [`AgentBackend`] for the OpenAI **Codex** CLI, one process per turn:
//!
//! ```text
//! codex exec --json [--oss] -s <sandbox> --skip-git-repo-check
//!            -c mcp_servers.kernway.command="<kernway>" -c mcp_servers.kernway.args=["mcp"]
//!            [resume <thread id>] "<message>"
//! ```
//!
//! Events (JSON lines, verified against codex-cli 0.153): `thread.started`
//! (thread id → resume later turns), `item.started` / `item.completed` with
//! `agent_message`, `reasoning`, `command_execution`, `mcp_tool_call`,
//! `file_change`…, then `turn.completed` / `turn.failed`.
//!
//! `codex exec` cannot ask for permission interactively: the sandbox decides.
//! Agent / auto-edit → `workspace-write` (it can edit the project and run
//! commands inside the sandbox); Ask → `read-only`. `--oss` uses a local model
//! served by Ollama or LM Studio.

use super::{AgentBackend, AgentEvent, Mode, Options};
use serde_json::{Value as J, json};
use std::io::{BufRead, BufReader};
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub struct Codex {
    oss: bool,
    child: Option<Child>,
    rx: Receiver<AgentEvent>,
    tx: Sender<AgentEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    opts: Option<Options>,
    thread: Arc<Mutex<Option<String>>>,
    started: std::time::Instant,
}

impl Codex {
    pub fn new(oss: bool, notify: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        Self { oss, child: None, rx, tx, notify: Arc::new(notify), opts: None, thread: Default::default(), started: std::time::Instant::now() }
    }
}

/// One stdout line → events.
fn translate(line: &str, thread: &Mutex<Option<String>>, started: std::time::Instant) -> Vec<AgentEvent> {
    let Ok(o) = serde_json::from_str::<J>(line) else { return vec![] };
    let item = &o["item"];
    let id = item["id"].as_str().unwrap_or("").to_string();
    match (o["type"].as_str().unwrap_or(""), item["type"].as_str().unwrap_or("")) {
        ("thread.started", _) => {
            let t = o["thread_id"].as_str().unwrap_or("").to_string();
            let first = thread.lock().unwrap().replace(t.clone()).is_none();
            if first {
                return vec![AgentEvent::Started { session_id: t, model: String::new(), servers: vec![("kernway".into(), "configured".into())], tools: 0 }];
            }
            vec![]
        }
        ("item.started", "reasoning") => vec![AgentEvent::Thinking],
        ("item.started", "command_execution") => vec![AgentEvent::ToolUse { id, name: "shell".into(), input: json!({ "command": item["command"] }) }],
        ("item.started", "mcp_tool_call") => vec![AgentEvent::ToolUse {
            id,
            name: format!("{}.{}", item["server"].as_str().unwrap_or(""), item["tool"].as_str().unwrap_or("")),
            input: item["arguments"].clone(),
        }],
        ("item.completed", "agent_message") => vec![AgentEvent::Text(item["text"].as_str().unwrap_or("").to_string())],
        ("item.completed", "command_execution") => vec![AgentEvent::ToolResult {
            id,
            output: item["aggregated_output"].as_str().unwrap_or("").to_string(),
            is_error: item["exit_code"].as_i64().is_some_and(|c| c != 0),
        }],
        ("item.completed", "mcp_tool_call") => {
            let out = if item["error"].is_null() { item["result"].to_string() } else { item["error"].to_string() };
            vec![AgentEvent::ToolResult { id, output: out, is_error: !item["error"].is_null() }]
        }
        ("item.completed", "file_change") => {
            let files: Vec<String> = item["changes"].as_array().into_iter().flatten().filter_map(|c| c["path"].as_str().map(String::from)).collect();
            vec![
                AgentEvent::ToolUse { id: id.clone(), name: "edit files".into(), input: json!({ "files": files }) },
                AgentEvent::ToolResult { id, output: format!("{} file(s) changed", files.len()), is_error: item["status"] == "failed" },
            ]
        }
        ("turn.completed", _) => {
            // Codex counts cached tokens inside input_tokens: the fresh ones are the rest.
            let u = &o["usage"];
            let cached = u["cached_input_tokens"].as_u64().unwrap_or(0);
            let usage = super::Usage { input: u["input_tokens"].as_u64().unwrap_or(0).saturating_sub(cached), output: u["output_tokens"].as_u64().unwrap_or(0), cache_read: cached, cache_write: 0 };
            vec![AgentEvent::Done { is_error: false, duration_ms: started.elapsed().as_millis() as u64, cost_usd: 0.0, summary: String::new(), usage }]
        }
        ("turn.failed", _) | ("error", _) => {
            let msg = o["error"]["message"].as_str().or(o["message"].as_str()).unwrap_or("Codex failed").to_string();
            vec![AgentEvent::Error(msg), AgentEvent::Done { is_error: true, duration_ms: started.elapsed().as_millis() as u64, cost_usd: 0.0, summary: String::new(), usage: Default::default() }]
        }
        _ => vec![],
    }
}

impl AgentBackend for Codex {
    fn name(&self) -> &'static str {
        if self.oss { "Codex (local model)" } else { "Codex" }
    }
    fn models(&self) -> Vec<(&'static str, &'static str)> {
        if self.oss {
            // `codex --oss` runs on the local Ollama: offer what is installed there.
            super::openai::ollama_model_choices("http://localhost:11434")
        } else {
            vec![("", "Default model")]
        }
    }
    fn running(&self) -> bool {
        self.child.is_some()
    }
    fn start(&mut self, opts: Options) -> Result<(), String> {
        if opts.resume.is_some() {
            *self.thread.lock().unwrap() = opts.resume.clone();
        }
        self.opts = Some(opts);
        Ok(()) // a process is started per message
    }
    fn send(&mut self, text: &str) -> Result<(), String> {
        if self.child.is_some() {
            return Err("Codex is still working on the previous message".into());
        }
        let opts = self.opts.clone().ok_or("the agent has no options yet")?;
        let exe = crate::dap::providers::which(&["codex"], "KERNWAY_CODEX").ok_or("Codex CLI is not installed")?;
        let (mcp_cmd, mcp_args) = super::kernway_mcp();
        let mut cmd = studio_sys::process::command(exe);
        cmd.args(["exec", "--json", "--skip-git-repo-check"]);
        if self.oss {
            cmd.arg("--oss");
        }
        cmd.args(["-s", if opts.mode == Mode::Ask { "read-only" } else { "workspace-write" }]);
        cmd.args(["-c", &format!("mcp_servers.kernway.command={}", json!(mcp_cmd))]);
        cmd.args(["-c", &format!("mcp_servers.kernway.args={}", json!(mcp_args))]);
        if !opts.model.is_empty() {
            cmd.args(["-m", &opts.model]);
        }
        if let Some(t) = self.thread.lock().unwrap().clone() {
            cmd.args(["resume", &t]);
        }
        cmd.arg(text).current_dir(&opts.cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot start Codex: {e}"))?;
        self.started = std::time::Instant::now();
        let (tx, notify, thread, started) = (self.tx.clone(), self.notify.clone(), self.thread.clone(), self.started);
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    for e in translate(&line, &thread, started) {
                        let _ = tx.send(e);
                    }
                    notify();
                }
            });
        }
        let (tx, notify) = (self.tx.clone(), self.notify.clone());
        if let Some(err) = child.stderr.take() {
            std::thread::spawn(move || {
                let lines: Vec<String> = BufReader::new(err).lines().map_while(Result::ok).filter(|l| l.contains("ERROR") || l.contains("error:")).collect();
                if !lines.is_empty() {
                    let _ = tx.send(AgentEvent::Error(lines.join("\n")));
                    notify();
                }
            });
        }
        self.child = Some(child);
        Ok(())
    }
    fn answer(&mut self, _request_id: &str, _allow: bool, _always: bool) {}
    fn interrupt(&mut self) {
        if let Some(mut c) = self.child.take() {
            crate::console::kill_tree(&mut c);
            let _ = self.tx.send(AgentEvent::Done { is_error: true, duration_ms: self.started.elapsed().as_millis() as u64, cost_usd: 0.0, summary: "interrupted".into() , usage: Default::default() });
        }
    }
    fn stop(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_codex_events() {
        let thread = Mutex::new(None);
        let t0 = std::time::Instant::now();
        let t = |l: &str| translate(l, &thread, t0);
        assert!(matches!(&t(r#"{"type":"thread.started","thread_id":"th1"}"#)[0], AgentEvent::Started { session_id, .. } if session_id == "th1"));
        assert!(matches!(&t(r#"{"type":"item.started","item":{"id":"i0","type":"command_execution","command":"ls"}}"#)[0], AgentEvent::ToolUse { name, .. } if name == "shell"));
        assert!(matches!(&t(r#"{"type":"item.completed","item":{"id":"i0","type":"command_execution","aggregated_output":"x\n","exit_code":0}}"#)[0], AgentEvent::ToolResult { is_error: false, .. }));
        assert!(matches!(&t(r#"{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"hi"}}"#)[0], AgentEvent::Text(s) if s == "hi"));
        assert!(matches!(&t(r#"{"type":"item.started","item":{"id":"i2","type":"mcp_tool_call","server":"kernway","tool":"debug_state","arguments":{}}}"#)[0], AgentEvent::ToolUse { name, .. } if name == "kernway.debug_state"));
        assert!(matches!(&t(r#"{"type":"turn.completed","usage":{}}"#)[0], AgentEvent::Done { is_error: false, .. }));
        // Tokens: Codex counts the cached ones inside input_tokens.
        let e = t(r#"{"type":"turn.completed","usage":{"input_tokens":1200,"cached_input_tokens":1000,"output_tokens":80}}"#);
        assert!(matches!(&e[0], AgentEvent::Done { usage, .. } if *usage == crate::agent::Usage { input: 200, output: 80, cache_read: 1000, cache_write: 0 }), "{e:?}");
    }
}
