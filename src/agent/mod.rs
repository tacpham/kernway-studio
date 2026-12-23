//! The in-editor agent chat (like Copilot Chat in IntelliJ), generic over
//! agent backends.
//!
//! The UI (`app/agent_panel.rs`) only knows [`AgentBackend`] and the
//! [`AgentEvent`]s it emits; a backend wraps one coding agent:
//!
//! * [`claude_code::ClaudeCode`] — runs the local **Claude Code** CLI headless
//!   (`claude -p --input-format stream-json --output-format stream-json`), so
//!   it uses your Claude login (no API key), your settings, CLAUDE.md, skills
//!   and MCP servers — including kernway's own tools, which lets the chat
//!   drive the editor, builds, Docker and the debugger.
//! * [`codex::Codex`] — the OpenAI Codex CLI (`codex exec --json`), also with a
//!   local model through Ollama / LM Studio (`--oss`);
//! * [`acp::Acp`] — any agent speaking the **Agent Client Protocol** over stdio
//!   (Gemini CLI, Goose, OpenCode, the Claude/Codex ACP adapters, your own):
//!   ACP is to agents what DAP is to debuggers;
//! * [`openai::OpenAi`] — kernway's own agent loop on any OpenAI-compatible
//!   chat API: local models (Ollama, LM Studio, vLLM) or hosted ones.
//!
//! **Every agent gets kernway's tools** through the same MCP server
//! ([`kernway_mcp`]): passed in ACP's `session/new`, as a Codex config
//! override, from Claude Code's user scope, or called directly by the built-in
//! loop. [`choices`] lists what is installed / running plus your own agents
//! from `<config dir>/agents.json`.
//!
//! Permission prompts are part of the protocol: when the agent wants to edit a
//! file or run a command that your settings don't already allow, the backend
//! emits [`AgentEvent::Permission`] and the chat shows Allow / Deny cards.

pub mod claude_code;

use serde_json::Value as J;
use std::path::{Path, PathBuf};

/// How much the agent may do on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Asks before edits and commands (your Claude Code permission rules apply).
    Agent,
    /// Edits files without asking; commands still ask.
    AutoEdit,
    /// Read-only: explores and proposes a plan, changes nothing.
    Ask,
    /// Decides on its own (Claude Code's auto mode): no permission cards,
    /// and kernway does not ask before its Run actions (debug, run, push…).
    Auto,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Agent, Mode::AutoEdit, Mode::Auto, Mode::Ask];
    pub fn label(self) -> &'static str {
        match self {
            Mode::Agent => "Agent",
            Mode::AutoEdit => "Agent · auto-edit",
            Mode::Ask => "Ask (read-only)",
            Mode::Auto => "Agent · auto",
        }
    }
    /// What the mode lets the agent do, for the dropdown's tooltip.
    pub fn help(self) -> &'static str {
        match self {
            Mode::Agent => "Asks before edits, commands and kernway's run actions",
            Mode::AutoEdit => "Edits files without asking; commands still ask",
            Mode::Auto => "Decides on its own (Claude Code's auto mode): no questions, and kernway does not ask before debug, run, push…",
            Mode::Ask => "Read-only: explores and proposes, changes nothing",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub cwd: PathBuf,
    /// Backend-specific model alias ("" = the backend's default).
    pub model: String,
    /// Reasoning effort ("" = the model's default; Claude Code: low … max).
    pub effort: String,
    pub mode: Mode,
    /// Continue this conversation (backend session id).
    pub resume: Option<String>,
}

/// Tokens one turn used, as the agent reports them (none: an agent that does
/// not say, such as ACP agents).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    /// Prompt tokens read fresh (the cached ones are in `cache_read`).
    pub input: u64,
    pub output: u64,
    /// Prompt tokens served from the provider's cache (cheaper).
    pub cache_read: u64,
    /// Prompt tokens written to the cache this turn.
    pub cache_write: u64,
}

impl Usage {
    pub fn is_empty(&self) -> bool {
        *self == Usage::default()
    }
    pub fn add(&mut self, o: Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
    }
    /// `in 12.3K · out 1.2K · cache 80K` (cache read + written; parts that are 0 left out).
    pub fn short(&self) -> String {
        let k = |n: u64| if n >= 1_000_000 { format!("{:.1}M", n as f64 / 1e6) } else if n >= 1000 { format!("{:.1}K", n as f64 / 1e3) } else { n.to_string() };
        let mut parts = vec![format!("in {}", k(self.input)), format!("out {}", k(self.output))];
        if self.cache_read + self.cache_write > 0 {
            parts.push(format!("cache {}", k(self.cache_read + self.cache_write)));
        }
        parts.join(" · ")
    }
}

/// What a backend reports, in order.
#[derive(Clone, Debug)]
pub enum AgentEvent {
    /// Session ready: id (for resuming), model, connected tool servers.
    Started { session_id: String, model: String, servers: Vec<(String, String)>, tools: usize },
    /// Streaming text of the current answer (append).
    TextDelta(String),
    /// A complete text block of the answer (replaces the streamed deltas).
    Text(String),
    /// The agent is thinking (no text yet).
    Thinking,
    ToolUse { id: String, name: String, input: J },
    ToolResult { id: String, output: String, is_error: bool },
    /// kernway is about to write a file for the agent (ACP `fs/write_text_file`):
    /// its contents before (None: new file), for Local History — read at the
    /// moment of the write, not later.
    FileBefore { path: std::path::PathBuf, content: Option<Vec<u8>> },
    /// Needs the user's decision; answer with [`AgentBackend::answer`].
    Permission { request_id: String, tool: String, input: J, description: String, can_always: bool },
    /// End of one turn.
    Done { is_error: bool, duration_ms: u64, cost_usd: f64, summary: String, usage: Usage },
    /// Something went wrong (shown in the chat; the backend may still run).
    Error(String),
    /// The backend process ended.
    Exited(String),
}

/// One coding agent the chat can talk to.
pub trait AgentBackend {
    fn name(&self) -> &'static str;
    /// Model choices to offer (alias, label); first = default.
    fn models(&self) -> Vec<(&'static str, &'static str)>;
    fn running(&self) -> bool;
    /// Start (or restart with new options). Conversation history survives via `resume`.
    fn start(&mut self, opts: Options) -> Result<(), String>;
    /// Send a user message (starts the backend if needed).
    fn send(&mut self, text: &str) -> Result<(), String>;
    /// A message with pictures pasted or dropped into the chat (files in
    /// `.kernway/agent/images/`). By default their paths go with the text:
    /// agents that read files (Codex, Gemini, ACP agents…) open them.
    /// Agents that take pictures in the message itself override it.
    fn send_with_images(&mut self, text: &str, images: &[PathBuf]) -> Result<(), String> {
        if images.is_empty() {
            return self.send(text);
        }
        let list: Vec<String> = images.iter().map(|p| format!("- {}", p.display())).collect();
        self.send(&format!("{text}\n\nPictures attached (image files: open them to see them):\n{}", list.join("\n")))
    }
    /// Answer a permission request. `always` = also allow similar calls this session.
    fn answer(&mut self, request_id: &str, allow: bool, always: bool);
    /// Stop the current turn (the conversation stays).
    fn interrupt(&mut self);
    fn stop(&mut self);
    /// Drain events (non-blocking).
    fn poll(&mut self) -> Vec<AgentEvent>;
}

/// The media type of a picture file, from its extension (PNG when unknown:
/// pasted pictures are written as PNG).
pub fn image_type(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        _ => "image/png",
    }
}

/// Picture files the chat takes (pasted pictures are PNG).
pub fn is_image_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp"))
}

pub mod acp;
pub mod background;
pub mod codex;
pub mod openai;

// ---------------------------------------------------------------- which agents exist

/// How to talk to an agent.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Claude Code CLI, native stream-json protocol.
    ClaudeCode,
    /// OpenAI Codex CLI (`codex exec --json`); `oss` = local model via Ollama/LM Studio.
    Codex { oss: bool },
    /// Any Agent Client Protocol agent over stdio (Gemini CLI, Goose, OpenCode…).
    Acp { command: String, args: Vec<String> },
    /// Built-in agent loop on an OpenAI-compatible chat API (Ollama, LM Studio,
    /// vLLM, OpenRouter, OpenAI, Gemini's OpenAI endpoint…).
    OpenAi { base_url: String, api_key_env: String, model: String },
    /// Local models through Ollama's native API (context window, lean tools).
    Ollama { host: String, model: String, ctx_tokens: usize },
}

/// An entry of the agent picker.
#[derive(Clone, Debug)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    /// Why it can't be used right now (not installed, server not running…).
    pub unavailable: Option<String>,
}

fn which(cmd: &str) -> Option<PathBuf> {
    crate::dap::providers::which(&[cmd], "")
}

fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), std::time::Duration::from_millis(150)).is_ok()
}

/// `<config dir>/agents.json`: your own agents, e.g.
/// `[{"name": "Qwen local", "type": "openai", "baseUrl": "http://localhost:11434/v1", "model": "qwen2.5-coder"},
///   {"name": "My ACP agent", "type": "acp", "command": "my-agent", "args": ["--acp"]},
///   {"name": "OpenRouter", "type": "openai", "baseUrl": "https://openrouter.ai/api/v1", "apiKeyEnv": "OPENROUTER_API_KEY", "model": "…"}]`
pub fn custom_agents_file() -> Option<PathBuf> {
    Some(crate::settings::config_dir()?.join("agents.json"))
}

/// Every agent kernway knows, available ones first.
pub fn choices() -> Vec<Choice> {
    let mut v = vec![];
    let missing = |what: &str| Some(format!("{what} is not installed"));
    v.push(Choice {
        id: "claude".into(),
        label: "Claude Code".into(),
        kind: Kind::ClaudeCode,
        unavailable: crate::automation::remote::claude_cli().is_none().then(|| "Claude Code is not installed".to_string()),
    });
    let codex = which("codex");
    v.push(Choice { id: "codex".into(), label: "Codex".into(), kind: Kind::Codex { oss: false }, unavailable: codex.is_none().then(|| "Codex CLI is not installed".to_string()) });
    // ACP agents: (id, label, command, args)
    for (id, label, cmd, args) in [
        ("gemini", "Gemini CLI", "gemini", vec!["--experimental-acp"]),
        ("goose", "Goose", "goose", vec!["acp"]),
        ("opencode", "OpenCode", "opencode", vec!["acp"]),
        ("claude-acp", "Claude (ACP adapter)", "claude-code-acp", vec![]),
        ("codex-acp", "Codex (ACP adapter)", "codex-acp", vec![]),
    ] {
        let found = which(cmd);
        v.push(Choice {
            id: id.into(),
            label: label.into(),
            kind: Kind::Acp { command: found.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| cmd.into()), args: args.iter().map(|s| s.to_string()).collect() },
            unavailable: found.is_none().then(|| missing(cmd)).flatten(),
        });
    }
    // Local model servers (OpenAI-compatible).
    for (id, label, port) in [("ollama", "Ollama (local)", 11434u16), ("lmstudio", "LM Studio (local)", 1234)] {
        let up = port_open(port);
        let kind = if id == "ollama" {
            Kind::Ollama { host: format!("http://localhost:{port}"), model: String::new(), ctx_tokens: 32_768 }
        } else {
            Kind::OpenAi { base_url: format!("http://localhost:{port}/v1"), api_key_env: String::new(), model: String::new() }
        };
        let unavailable = if !up {
            Some(format!("no server on localhost:{port}{}", if id == "ollama" { " — start it with `ollama serve`" } else { "" }))
        } else if id == "ollama"
            && let Some((a, b, c)) = openai::ollama_version(&format!("http://localhost:{port}"))
            && (a, b) <= openai::OLLAMA_TOO_OLD
            && std::env::var_os("KERNWAY_ALLOW_OLD_OLLAMA").is_none()
        {
            Some(format!(
                "Ollama {a}.{b}.{c} is too old for tool calling — update it ({})",
                if cfg!(target_os = "macos") { "brew upgrade ollama, or the Ollama app" } else { "https://ollama.com/download" }
            ))
        } else if id == "ollama" && openai::ollama_models(&format!("http://localhost:{port}")).is_empty() {
            Some("no model installed — e.g. `ollama pull qwen3-coder:30b`".into())
        } else {
            None
        };
        v.push(Choice { id: id.into(), label: label.into(), kind, unavailable });
        if id == "ollama" && codex.is_some() {
            v.push(Choice {
                id: "codex-oss".into(),
                label: "Codex + local model".into(),
                kind: Kind::Codex { oss: true },
                unavailable: (!up).then(|| "start Ollama (or LM Studio) first".to_string()),
            });
        }
    }
    // Yours.
    if let Some(list) = custom_agents_file().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<J>(&crate::dap::config::strip_jsonc(&t)).ok()) {
        for a in list.as_array().into_iter().flatten() {
            let name = a["name"].as_str().unwrap_or("Custom agent").to_string();
            let kind = match a["type"].as_str() {
                Some("acp") => Kind::Acp {
                    command: a["command"].as_str().unwrap_or("").into(),
                    args: a["args"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect(),
                },
                Some("ollama") => Kind::Ollama {
                    host: a["host"].as_str().unwrap_or("http://localhost:11434").trim_end_matches('/').into(),
                    model: a["model"].as_str().unwrap_or("").into(),
                    ctx_tokens: a["contextLength"].as_u64().unwrap_or(32_768) as usize,
                },
                Some("openai") => Kind::OpenAi {
                    base_url: a["baseUrl"].as_str().unwrap_or("").trim_end_matches('/').into(),
                    api_key_env: a["apiKeyEnv"].as_str().unwrap_or("").into(),
                    model: a["model"].as_str().unwrap_or("").into(),
                },
                _ => continue,
            };
            v.push(Choice { id: format!("custom:{name}"), label: name, kind, unavailable: None });
        }
    }
    v.sort_by_key(|c| c.unavailable.is_some());
    v
}

/// The backend for a choice.
pub fn create(choice: &Choice, notify: impl Fn() + Send + Sync + Clone + 'static) -> Box<dyn AgentBackend> {
    match &choice.kind {
        Kind::ClaudeCode => Box::new(claude_code::ClaudeCode::new(notify)),
        Kind::Codex { oss } => Box::new(codex::Codex::new(*oss, notify)),
        Kind::Acp { command, args } => Box::new(acp::Acp::new(&choice.label, command, args.clone(), notify)),
        Kind::OpenAi { base_url, api_key_env, model } => {
            // Local OpenAI-compatible servers get the lean tool set too.
            let local = base_url.contains("localhost") || base_url.contains("127.0.0.1");
            let a = openai::OpenAi::new(base_url, api_key_env, model, notify);
            Box::new(if local { a.with_profile(openai::Profile::Lean) } else { a })
        }
        Kind::Ollama { host, model, ctx_tokens } => Box::new(openai::OpenAi::ollama(host, model, *ctx_tokens, notify)),
    }
}

/// kernway's MCP server as a command line (passed to every agent).
pub fn kernway_mcp() -> (String, Vec<String>) {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "kernway".into());
    (exe, vec!["mcp".into()])
}
