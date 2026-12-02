//! kernway's own agent loop on any **OpenAI-compatible chat API** — local
//! models (Ollama `http://localhost:11434/v1`, LM Studio `:1234/v1`, vLLM,
//! llama.cpp server) or hosted ones (OpenAI, OpenRouter, Gemini's OpenAI
//! endpoint, Groq…).
//!
//! The model's tools are kernway's command registry
//! ([`crate::automation::registry`] — the same ~40 tools agents get over MCP),
//! executed through the window's automation endpoint, so the chat can open
//! files, edit them, build, deploy, debug. The loop:
//!
//! ```text
//! messages += user → POST /chat/completions (stream) → text deltas + tool_calls
//!   → run each tool (kernway) → messages += assistant + tool results → repeat
//!   until the model answers without tools (max 25 rounds)
//! ```
//!
//! # Made for local models
//! The goal: an agent that still works well when the only model you have is
//! a local one. Small models fail in predictable ways, so the loop helps them:
//!
//! * **Ollama native API** (`/api/chat`) with a real context window
//!   (`num_ctx`, default 32k — Ollama's OpenAI endpoint silently truncates to
//!   its 4–8k default) and `keep_alive` so the model stays loaded;
//! * a **lean tool set** ([`Profile::Lean`], ~20 tools) instead of all ~45;
//! * `replace_in_file` (exact text → new text) instead of line-number edits;
//! * **context compaction**: old tool outputs are shortened, the oldest turns
//!   dropped when the conversation outgrows the window;
//! * **text tool calls**: a model that writes `{"name": …, "arguments": …}` in
//!   its answer instead of a native tool call is understood anyway;
//! * a step-by-step system prompt (read → edit → build → fix).
//!
//! HTTP goes through the `curl` CLI (present on macOS, Linux and Windows 10+),
//! which streams the server-sent events and handles TLS — no HTTP/TLS crates.
//! The API key, when needed, is read from an environment variable
//! (`apiKeyEnv` in `agents.json`), never stored by kernway.

use super::{AgentBackend, AgentEvent, Mode, Options};
use crate::automation::Risk;
use serde_json::{Value as J, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const SYSTEM: &str = "You are a careful coding agent inside kernway studio. You act through tools; never invent file contents.
How to work:
1. Find code: list_files (filter) and search_file. Read it with read_file before changing anything.
2. Edit with replace_in_file: copy `old` exactly from read_file (same indentation), include enough lines to be unique.
3. After editing, run build (module = the module you changed) and fix every problem it reports, then build again.
4. To see runtime behaviour: debug_configs, breakpoint_set (conditions allowed), debug_start, trigger the code with run_task \
(e.g. curl), wait_for_stop, then variables / evaluate / stack_trace; events shows SQL and HTTP traffic.
5. Call one tool at a time and look at its result before the next step. If a tool returns an error, read it and adapt.
6. When done, answer in a few sentences: what you found, what you changed, how you verified it.";

/// Which tools the model sees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Profile {
    /// Every registry command (big models).
    Full,
    /// The ~20 commands that cover read/edit/build/run/debug (small/local models).
    Lean,
}

const LEAN: &[&str] = &[
    "app_state", "list_files", "search_file", "read_file", "replace_in_file", "open_file", "project_info", "run_build",
    "run_task", "run_output", "debug_configs", "debug_start", "debug_stop", "debug_state", "debug_breakpoint_set",
    "debug_breakpoints_clear", "debug_wait", "debug_stack", "debug_variables", "debug_evaluate", "debug_continue", "debug_step",
    "debug_events", "docker_compose", "docker_logs",
];

/// The wire format of the chat API.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Api {
    /// `POST {base}/chat/completions`, server-sent events.
    OpenAi,
    /// Ollama's native `POST {host}/api/chat`, NDJSON (num_ctx, keep_alive).
    Ollama,
}

pub struct OpenAi {
    api: Api,
    /// Pictures going with the next message ([`AgentBackend::send_with_images`]).
    images: Arc<Mutex<Vec<PathBuf>>>,
    /// The server rejected native tool calling for this model: describe the
    /// tools in the prompt and read calls from the answer text instead.
    text_tools: Arc<AtomicBool>,
    profile: Profile,
    /// Context window to request (Ollama `num_ctx`) and to budget the history for.
    ctx_tokens: usize,
    base_url: String,
    api_key_env: String,
    model: String,
    history: Arc<Mutex<Vec<J>>>,
    /// Where the conversation is kept between runs
    /// (`.kernway/agent/local/<session>.json`), so it survives a restart of
    /// kernway or a model/mode change — like Claude Code's `--resume`.
    session_file: Option<std::path::PathBuf>,
    rx: Receiver<AgentEvent>,
    tx: Sender<AgentEvent>,
    notify: Arc<dyn Fn() + Send + Sync>,
    busy: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    curl: Arc<Mutex<Option<Child>>>,
    opts: Option<Options>,
}

impl OpenAi {
    pub fn new(base_url: &str, api_key_env: &str, model: &str, notify: impl Fn() + Send + Sync + 'static) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            api: Api::OpenAi,
            images: Arc::default(),
            text_tools: Arc::new(AtomicBool::new(false)),
            profile: Profile::Full,
            ctx_tokens: 128_000,
            base_url: base_url.trim_end_matches('/').into(),
            api_key_env: api_key_env.into(),
            model: model.into(),
            history: Default::default(),
            session_file: None,
            rx,
            tx,
            notify: Arc::new(notify),
            busy: Default::default(),
            cancel: Default::default(),
            curl: Default::default(),
            opts: None,
        }
    }
}

impl OpenAi {
    /// A local model through Ollama's native API (`host` = `http://localhost:11434`).
    pub fn ollama(host: &str, model: &str, ctx_tokens: usize, notify: impl Fn() + Send + Sync + 'static) -> Self {
        let mut a = Self::new(host, "", model, notify);
        a.api = Api::Ollama;
        a.profile = Profile::Lean;
        a.ctx_tokens = ctx_tokens;
        a
    }
    pub fn with_profile(mut self, p: Profile) -> Self {
        self.profile = p;
        self
    }
}

/// Tool definitions for the model (read-only ones only in Ask mode).
pub fn tool_specs(mode: Mode) -> Vec<J> {
    tool_specs_for(mode, Profile::Full)
}

pub fn tool_specs_for(mode: Mode, profile: Profile) -> Vec<J> {
    crate::automation::registry()
        .into_iter()
        .filter(|t| mode != Mode::Ask || t.risk == Risk::Read)
        .filter(|t| profile == Profile::Full || LEAN.contains(&t.name))
        .filter(|t| t.name != "screenshot") // images can't go back through this loop
        .map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": t.params } }))
        .collect()
}

fn curl_cmd(url: &str, key: Option<String>) -> std::process::Command {
    let mut c = studio_sys::process::command(if cfg!(windows) { "curl.exe" } else { "curl" });
    c.args(["-sS", "-N", "--fail-with-body", "-X", "POST", url, "-H", "Content-Type: application/json", "--data-binary", "@-"]);
    if let Some(k) = key {
        c.args(["-H", &format!("Authorization: Bearer {k}")]);
    }
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c
}

/// Ollama releases at or below this are known to break tool calling for
/// current models (0.9.0: qwen3 → "failed to create tool parser").
pub const OLLAMA_TOO_OLD: (u32, u32) = (0, 9);

/// The Ollama server's version, e.g. `(0, 9, 0)`.
pub fn ollama_version(host: &str) -> Option<(u32, u32, u32)> {
    let out = studio_sys::process::command(if cfg!(windows) { "curl.exe" } else { "curl" }).args(["-sS", "--max-time", "3", &format!("{host}/api/version")]).output().ok()?;
    let v: J = serde_json::from_slice(&out.stdout).ok()?;
    let mut it = v["version"].as_str()?.split(['.', '-']).map(|p| p.parse::<u32>().unwrap_or(0));
    Some((it.next()?, it.next().unwrap_or(0), it.next().unwrap_or(0)))
}

/// Installed Ollama models, coding-capable ones first.
pub fn ollama_models(host: &str) -> Vec<String> {
    let out = studio_sys::process::command(if cfg!(windows) { "curl.exe" } else { "curl" }).args(["-sS", "--max-time", "3", &format!("{host}/api/tags")]).output();
    let Ok(out) = out else { return vec![] };
    let v: J = serde_json::from_slice(&out.stdout).unwrap_or_default();
    let mut names: Vec<String> = v["models"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str().map(String::from)).collect();
    let score = |n: &str| ["coder", "devstral", "gpt-oss", "qwen3", "codestral", "deepseek"].iter().position(|k| n.contains(k)).unwrap_or(99);
    names.sort_by_key(|n| score(n));
    names
}

type Choices = Vec<(&'static str, &'static str)>;

/// Model-picker entries from a server, refreshed in the background: the
/// picker asks every frame, and a stopped server must not freeze the UI for
/// the length of a timeout. Returns the last answer (or just `first` until
/// the first one arrives); entries are leaked once per refresh, a few bytes.
fn background_choices(key: String, first: &'static str, fetch: impl FnOnce() -> Vec<String> + Send + 'static) -> Choices {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    struct Entry {
        at: Option<Instant>,
        loading: bool,
        list: Choices,
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut g = cache.lock().unwrap();
    let e = g.entry(key.clone()).or_insert(Entry { at: None, loading: false, list: vec![("", first)] });
    if !e.loading && e.at.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
        e.loading = true;
        std::thread::spawn(move || {
            let names = fetch();
            let mut list: Choices = vec![("", first)];
            list.extend(names.into_iter().map(|m| {
                let m: &'static str = Box::leak(m.into_boxed_str());
                (m, m)
            }));
            if let Some(e) = CACHE.get().unwrap().lock().unwrap().get_mut(&key) {
                (e.at, e.loading, e.list) = (Some(Instant::now()), false, list);
            }
        });
    }
    e.list.clone()
}

/// Installed Ollama models as picker entries (`/api/tags`), coding models first.
pub fn ollama_model_choices(host: &str) -> Choices {
    let h = host.to_string();
    background_choices(format!("ollama {host}"), "Best installed model", move || ollama_models(&h))
}

/// Models an OpenAI-compatible server offers (`GET /models`: LM Studio,
/// llama.cpp, vLLM, OpenRouter…), with the API key from `key_env` if set.
pub fn server_model_choices(base: &str, key_env: &str) -> Choices {
    let (b, k) = (base.to_string(), key_env.to_string());
    background_choices(format!("openai {base}"), "Server's default model", move || {
        let key = (!k.is_empty()).then(|| std::env::var(&k).ok()).flatten();
        server_models(&b, key.as_deref())
    })
}

/// Every model id `GET {base}/models` lists.
fn server_models(base: &str, key: Option<&str>) -> Vec<String> {
    let mut c = studio_sys::process::command(if cfg!(windows) { "curl.exe" } else { "curl" });
    c.args(["-sS", "--max-time", "5", &format!("{base}/models")]);
    if let Some(k) = key {
        c.args(["-H", &format!("Authorization: Bearer {k}")]);
    }
    let Ok(out) = c.output() else { return vec![] };
    let v: J = serde_json::from_slice(&out.stdout).unwrap_or_default();
    v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect()
}

/// First model the server lists (Ollama / LM Studio: what is installed).
fn default_model(base: &str, key: Option<&str>) -> Option<String> {
    let mut c = studio_sys::process::command(if cfg!(windows) { "curl.exe" } else { "curl" });
    c.args(["-sS", "--max-time", "5", &format!("{base}/models")]);
    if let Some(k) = key {
        c.args(["-H", &format!("Authorization: Bearer {k}")]);
    }
    let out = c.output().ok()?;
    let v: J = serde_json::from_slice(&out.stdout).ok()?;
    v["data"].as_array()?.first()?["id"].as_str().map(String::from)
}

/// Accumulates one streamed assistant message.
#[derive(Default)]
pub struct Turn {
    pub text: String,
    /// Tokens this request used (the server's last chunk says them).
    pub usage: super::Usage,
    /// (id, name, arguments json text) by index.
    pub calls: Vec<(String, String, String)>,
}

impl Turn {
    /// Feed one Ollama NDJSON chunk; returns a text delta to show, if any.
    pub fn feed_ollama(&mut self, v: &J) -> Option<String> {
        if v["done"] == true {
            self.usage = super::Usage { input: v["prompt_eval_count"].as_u64().unwrap_or(0), output: v["eval_count"].as_u64().unwrap_or(0), ..Default::default() };
        }
        let m = &v["message"];
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            let f = &c["function"];
            let args = match &f["arguments"] {
                J::String(s) => s.clone(),
                other => other.to_string(),
            };
            self.calls.push((c["id"].as_str().unwrap_or("").to_string(), f["name"].as_str().unwrap_or("").to_string(), args));
        }
        let t = m["content"].as_str().filter(|t| !t.is_empty())?;
        self.text.push_str(t);
        Some(t.to_string())
    }

    /// Feed one SSE `data:` payload; returns a text delta to show, if any.
    pub fn feed(&mut self, data: &str) -> Option<String> {
        let v: J = serde_json::from_str(data).ok()?;
        // The last chunk (`stream_options.include_usage`): counts, no choices.
        if let Some(u) = v["usage"].as_object() {
            let cached = u.get("prompt_tokens_details").and_then(|d| d["cached_tokens"].as_u64()).unwrap_or(0);
            let prompt = u.get("prompt_tokens").and_then(|n| n.as_u64()).unwrap_or(0);
            self.usage = super::Usage { input: prompt.saturating_sub(cached), output: u.get("completion_tokens").and_then(|n| n.as_u64()).unwrap_or(0), cache_read: cached, cache_write: 0 };
        }
        let d = &v["choices"][0]["delta"];
        for c in d["tool_calls"].as_array().into_iter().flatten() {
            let i = c["index"].as_u64().unwrap_or(self.calls.len() as u64) as usize;
            while self.calls.len() <= i {
                self.calls.push(Default::default());
            }
            let slot = &mut self.calls[i];
            if let Some(id) = c["id"].as_str() {
                slot.0 = id.to_string();
            }
            if let Some(n) = c["function"]["name"].as_str() {
                slot.1.push_str(n);
            }
            if let Some(a) = c["function"]["arguments"].as_str() {
                slot.2.push_str(a);
            }
        }
        let t = d["content"].as_str().filter(|t| !t.is_empty())?;
        self.text.push_str(t);
        Some(t.to_string())
    }
}

/// Ollama wants tool-call arguments as JSON objects (OpenAI uses strings).
fn ollama_messages(history: &[J]) -> Vec<J> {
    history
        .iter()
        .map(|m| {
            let mut m = m.clone();
            if let Some(calls) = m["tool_calls"].as_array_mut() {
                for c in calls {
                    if let Some(s) = c["function"]["arguments"].as_str() {
                        c["function"]["arguments"] = serde_json::from_str(s).unwrap_or(json!({}));
                    }
                }
            }
            m
        })
        .collect()
}

/// The conversation for a model without native tool calling: the tools are
/// described in the system prompt, earlier calls appear as the JSON the model
/// wrote, and tool results come back as user messages.
fn text_mode_messages(history: &[J], tools: &[J]) -> Vec<J> {
    let mut catalogue = String::from(
        "\n\nTOOLS. To use a tool, reply with ONLY a JSON object on one line, nothing else:\n{\"name\": \"<tool>\", \"arguments\": {...}}\n\
         You will get the result in the next message. Available tools:\n",
    );
    for t in tools {
        let f = &t["function"];
        let params: Vec<String> = f["parameters"]["properties"].as_object().map(|p| p.keys().cloned().collect()).unwrap_or_default();
        let desc: String = f["description"].as_str().unwrap_or("").chars().take(140).collect();
        catalogue.push_str(&format!("- {}({}): {}\n", f["name"].as_str().unwrap_or(""), params.join(", "), desc));
    }
    history
        .iter()
        .map(|m| match m["role"].as_str() {
            Some("system") => json!({ "role": "system", "content": format!("{}{catalogue}", m["content"].as_str().unwrap_or("")) }),
            Some("tool") => json!({ "role": "user", "content": format!("Tool result:\n{}", m["content"].as_str().unwrap_or("")) }),
            Some("assistant") if m.get("tool_calls").is_some() => {
                let mut text = m["content"].as_str().unwrap_or("").to_string();
                for c in m["tool_calls"].as_array().into_iter().flatten() {
                    let args = c["function"]["arguments"].as_str().unwrap_or("{}");
                    text.push_str(&format!("\n{{\"name\": \"{}\", \"arguments\": {args}}}", c["function"]["name"].as_str().unwrap_or("")));
                }
                json!({ "role": "assistant", "content": text.trim() })
            }
            _ => m.clone(),
        })
        .collect()
}

/// A tool call written in the answer text (`{"name": "...", "arguments": {...}}`,
/// possibly inside a ```json block) by a model without native tool calling.
pub fn text_tool_call(text: &str) -> Option<(String, J)> {
    text_tool_calls(text).0.into_iter().next()
}

/// All tool calls written in the text, and the text without them (and
/// without the code fences that are left empty).
pub fn text_tool_calls(text: &str) -> (Vec<(String, J)>, String) {
    let mut calls = vec![];
    let mut rest = String::new();
    let mut from = 0;
    let mut copied = 0;
    while let Some(i) = text[from..].find('{').map(|i| i + from) {
        let mut de = serde_json::Deserializer::from_str(&text[i..]).into_iter::<J>();
        if let Some(Ok(v)) = de.next() {
            let end = i + de.byte_offset();
            let name = v["name"].as_str().or(v["tool"].as_str()).or(v["function"]["name"].as_str());
            let args = [&v["arguments"], &v["args"], &v["parameters"], &v["function"]["arguments"]].into_iter().find(|a| !a.is_null()).cloned();
            if let (Some(n), Some(a)) = (name, args)
                && crate::automation::find(n).is_some()
            {
                let a = match a {
                    J::String(s) => serde_json::from_str(&s).unwrap_or(J::Null),
                    other => other,
                };
                calls.push((n.to_string(), a));
                rest.push_str(&text[copied..i]);
                copied = end;
                from = end;
                continue;
            }
        }
        from = i + 1;
    }
    rest.push_str(&text[copied..]);
    // Drop fences left empty ("```json\n\n```").
    let mut out = String::new();
    let mut lines = rest.lines().peekable();
    while let Some(l) = lines.next() {
        if l.trim_start().starts_with("```") && lines.peek().is_some_and(|n| n.trim() == "```") {
            lines.next();
            continue;
        }
        if l.trim_start().starts_with("```") && lines.peek().is_some_and(|n| n.trim().is_empty()) {
            let mut look = lines.clone();
            while look.peek().is_some_and(|n| n.trim().is_empty()) {
                look.next();
            }
            if look.peek().is_some_and(|n| n.trim() == "```") {
                look.next();
                lines = look;
                continue;
            }
        }
        out.push_str(l);
        out.push('\n');
    }
    (calls, out.trim().to_string())
}

/// A compact map of the project for the system prompt (modules + files), so a
/// small model starts from real paths instead of guessing them.
fn project_map() -> String {
    let mut out = String::new();
    if let Ok(info) = crate::automation::server::call("project_info", &json!({})) {
        let mods: Vec<String> = info["modules"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["path"] != ".")
            .map(|m| format!("{}{}", m["name"].as_str().unwrap_or(""), if m["app"] == true { " (application)" } else { "" }))
            .collect();
        if !mods.is_empty() {
            out.push_str(&format!("Build tool: {}. Modules: {}.\n", info["buildTool"].as_str().unwrap_or("?"), mods.join(", ")));
        }
    }
    if let Ok(files) = crate::automation::server::call("list_files", &json!({ "max_results": 150 })) {
        let list: Vec<&str> = files["files"].as_array().into_iter().flatten().filter_map(|f| f.as_str()).collect();
        if !list.is_empty() {
            out.push_str(&format!("Files (relative to the project folder{}):\n", if files["truncated"] == true { ", first 150" } else { "" }));
            for f in list {
                out.push_str(f);
                out.push('\n');
            }
        }
    }
    out
}

/// Keep the conversation inside the context window: shorten old tool outputs,
/// then drop the oldest exchanges (never the system prompt or the last turn).
pub fn compact(history: &mut Vec<J>, ctx_tokens: usize) {
    let budget = ctx_tokens * 3; // ~3 characters per token, with room for the answer
    let size = |h: &[J]| h.iter().map(|m| m.to_string().len()).sum::<usize>();
    // 1. tool outputs older than the last 6 messages → 400 characters
    let n = history.len();
    for m in history.iter_mut().take(n.saturating_sub(6)) {
        if m["role"] == "tool"
            && let Some(c) = m["content"].as_str()
            && c.chars().count() > 400
        {
            m["content"] = json!(format!("{}… [shortened]", c.chars().take(400).collect::<String>()));
        }
    }
    // 2. drop whole old turns (from a user message up to the next one)
    while size(history) > budget && history.len() > 3 {
        let Some(start) = history.iter().position(|m| m["role"] == "user") else { break };
        let end = history[start + 1..].iter().position(|m| m["role"] == "user").map(|e| start + 1 + e);
        match end {
            Some(e) if e < history.len() - 1 => {
                history.drain(start..e);
            }
            _ => break, // only the current turn is left
        }
    }
}

/// The person's message, with its pictures in the form each API takes:
/// OpenAI-compatible servers a content list with `image_url` data URLs,
/// Ollama an `images` list of base64. A picture that cannot be read is said
/// in the text instead (the message still goes).
fn user_message(api: Api, text: &str, images: &[PathBuf]) -> J {
    if images.is_empty() {
        return json!({ "role": "user", "content": text });
    }
    let mut lost = vec![];
    let read: Vec<(String, &'static str)> = images
        .iter()
        .filter_map(|p| match std::fs::read(p) {
            Ok(d) => Some((crate::automation::base64(&d), super::image_type(p))),
            Err(e) => {
                lost.push(format!("{} ({e})", p.display()));
                None
            }
        })
        .collect();
    let text = if lost.is_empty() { text.to_string() } else { format!("{text}\n\n(pictures that could not be read: {})", lost.join(", ")) };
    match api {
        Api::Ollama => json!({ "role": "user", "content": text, "images": read.iter().map(|(b, _)| b).collect::<Vec<_>>() }),
        Api::OpenAi => {
            let mut parts = vec![json!({ "type": "text", "text": text })];
            parts.extend(read.iter().map(|(b, t)| json!({ "type": "image_url", "image_url": { "url": format!("data:{t};base64,{b}") } })));
            json!({ "role": "user", "content": parts })
        }
    }
}

impl AgentBackend for OpenAi {
    fn name(&self) -> &'static str {
        "kernway agent"
    }
    fn models(&self) -> Vec<(&'static str, &'static str)> {
        match self.api {
            Api::Ollama => ollama_model_choices(&self.base_url),
            Api::OpenAi => server_model_choices(&self.base_url, &self.api_key_env),
        }
    }
    fn running(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
    fn start(&mut self, opts: Options) -> Result<(), String> {
        if !opts.model.is_empty() {
            self.model = opts.model.clone();
        }
        // Resume: reload the saved conversation of this session, if any.
        let id = opts.resume.clone().filter(|r| r.starts_with("local-")).unwrap_or_else(|| {
            format!("local-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0))
        });
        let file = opts.cwd.join(crate::workspace::DIR).join("agent").join("local").join(format!("{id}.json"));
        if self.history.lock().unwrap().is_empty()
            && let Ok(text) = std::fs::read_to_string(&file)
            && let Ok(J::Array(h)) = serde_json::from_str::<J>(&text)
        {
            *self.history.lock().unwrap() = h;
        }
        self.session_file = Some(file);
        // Announce the session now when the model is known; otherwise the first
        // turn announces it once the server's model is picked.
        if !self.model.is_empty() {
            let tools = tool_specs_for(opts.mode, self.profile).len();
            let _ = self.tx.send(AgentEvent::Started { session_id: id, model: self.model.clone(), servers: vec![("kernway".into(), "built-in".into())], tools });
            (self.notify)();
        }
        self.opts = Some(opts);
        Ok(())
    }
    fn send_with_images(&mut self, text: &str, images: &[PathBuf]) -> Result<(), String> {
        *self.images.lock().unwrap() = images.to_vec();
        self.send(text)
    }

    fn send(&mut self, text: &str) -> Result<(), String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err("still working on the previous message".into());
        }
        let opts = self.opts.clone().ok_or("the agent has no options yet")?;
        let key = (!self.api_key_env.is_empty()).then(|| std::env::var(&self.api_key_env).ok()).flatten();
        if !self.api_key_env.is_empty() && key.is_none() {
            self.busy.store(false, Ordering::SeqCst);
            return Err(format!("set the environment variable {} to your API key", self.api_key_env));
        }
        {
            let mut h = self.history.lock().unwrap();
            if h.is_empty() {
                h.push(json!({ "role": "system", "content": format!("{SYSTEM}\nProject folder: {}\n", opts.cwd.display()) }));
            }
            let images = std::mem::take(&mut *self.images.lock().unwrap());
            h.push(user_message(self.api, text, &images));
        }
        self.cancel.store(false, Ordering::SeqCst);
        let (base, mut model, api, profile, ctx_tokens) = (self.base_url.clone(), self.model.clone(), self.api, self.profile, self.ctx_tokens);
        let text_tools = self.text_tools.clone();
        let session_file = self.session_file.clone();
        let (history, tx, notify, busy, cancel, curl) =
            (self.history.clone(), self.tx.clone(), self.notify.clone(), self.busy.clone(), self.cancel.clone(), self.curl.clone());
        std::thread::spawn(move || {
            let send = |e: AgentEvent| {
                let _ = tx.send(e);
                notify();
            };
            let t0 = std::time::Instant::now();
            if model.is_empty() {
                let found = match api {
                    Api::Ollama => ollama_models(&base).into_iter().next(),
                    Api::OpenAi => default_model(&base, key.as_deref()),
                };
                match found {
                    Some(m) => model = m,
                    None => {
                        send(AgentEvent::Error(format!("no model available at {base} — pull one, e.g. `ollama pull qwen3-coder:30b` or `ollama pull gpt-oss:20b`")));
                        send(AgentEvent::Done { is_error: true, duration_ms: 0, cost_usd: 0.0, summary: String::new(), usage: Default::default() });
                        busy.store(false, Ordering::SeqCst);
                        return;
                    }
                }
                let session_id = session_file.as_ref().and_then(|f| f.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                send(AgentEvent::Started { session_id, model: model.clone(), servers: vec![("kernway".into(), "built-in".into())], tools: tool_specs_for(opts.mode, profile).len() });
            }
            // First turn of a lean (local) session: add the project map. Done here,
            // off the UI thread — the tools are served by the UI thread.
            if profile == Profile::Lean {
                let mut h = history.lock().unwrap();
                if h.len() == 2 {
                    drop(h);
                    let map = project_map();
                    h = history.lock().unwrap();
                    if let Some(c) = h[0]["content"].as_str().map(|c| format!("{c}{map}")) {
                        h[0]["content"] = json!(c);
                    }
                }
            }
            let mut error = false;
            // A turn may take several requests (one per round of tool calls): their tokens add up.
            let mut usage = super::Usage::default();
            // Same tool + same arguments again → tell the model; too many → stop.
            let mut seen: std::collections::HashMap<String, u32> = Default::default();
            let mut repeats = 0;
            let mut nudged = false;
            for _round in 0..25 {
                if repeats >= 4 {
                    send(AgentEvent::Error("stopped: the model keeps repeating the same tool calls".into()));
                    error = true;
                    break;
                }
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                compact(&mut history.lock().unwrap(), ctx_tokens);
                let tools = tool_specs_for(opts.mode, profile);
                let in_text = text_tools.load(Ordering::SeqCst);
                let messages = {
                    let h = history.lock().unwrap();
                    if in_text {
                        text_mode_messages(&h, &tools)
                    } else if api == Api::Ollama {
                        ollama_messages(&h)
                    } else {
                        h.clone()
                    }
                };
                let (url, mut body) = match api {
                    Api::OpenAi => (format!("{base}/chat/completions"), json!({ "model": model, "messages": messages, "stream": true, "stream_options": { "include_usage": true } })),
                    // Ollama: real context window, model kept loaded between turns.
                    Api::Ollama => (
                        format!("{base}/api/chat"),
                        json!({ "model": model, "messages": messages, "stream": true, "options": { "num_ctx": ctx_tokens }, "keep_alive": "30m" }),
                    ),
                };
                if !in_text {
                    body["tools"] = json!(tools);
                }
                let mut child = match curl_cmd(&url, key.clone()).spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        send(AgentEvent::Error(format!("cannot run curl: {e}")));
                        error = true;
                        break;
                    }
                };
                if let Some(mut w) = child.stdin.take() {
                    let _ = w.write_all(body.to_string().as_bytes());
                }
                let out = child.stdout.take();
                *curl.lock().unwrap() = Some(child);
                let mut turn = Turn::default();
                let mut raw = String::new();
                for line in BufReader::new(out.unwrap()).lines().map_while(Result::ok) {
                    if api == Api::Ollama {
                        // NDJSON: {"message": {"content", "tool_calls": [{function: {name, arguments: {…}}}]}, "done"}
                        match serde_json::from_str::<J>(&line) {
                            Ok(v) if v.get("error").is_some() => raw.push_str(v["error"].as_str().unwrap_or("")),
                            Ok(v) => {
                                if let Some(d) = turn.feed_ollama(&v) {
                                    send(AgentEvent::TextDelta(d));
                                }
                                if v["done"] == true {
                                    break;
                                }
                            }
                            Err(_) => raw.push_str(&line),
                        }
                        continue;
                    }
                    match line.strip_prefix("data:").map(str::trim) {
                        Some("[DONE]") => break,
                        Some(data) => {
                            if let Some(d) = turn.feed(data) {
                                send(AgentEvent::TextDelta(d));
                            }
                        }
                        None => raw.push_str(&line),
                    }
                }
                // No native tool call but some written in the text: use them,
                // and keep only the prose for the user.
                if turn.calls.is_empty() {
                    let (found, prose) = text_tool_calls(&turn.text);
                    if !found.is_empty() {
                        for (name, args) in found {
                            turn.calls.push((String::new(), name, args.to_string()));
                        }
                        turn.text = prose;
                    }
                }
                usage.add(turn.usage);
                if let Some(mut c) = curl.lock().unwrap().take() {
                    let _ = c.wait();
                }
                if turn.text.is_empty() && turn.calls.is_empty() && !cancel.load(Ordering::SeqCst) {
                    // The server can't do tool calling for this model → text mode, same round again.
                    // (any server error on a request with tools: old Ollama versions fail
                    // while parsing some models' tool calls, e.g. "invalid character '<'").
                    if !in_text && !raw.is_empty() {
                        text_tools.store(true, Ordering::SeqCst);
                        send(AgentEvent::Text(format!("({model}: native tool calling failed on the server — using text tool calls)")));
                        continue;
                    }
                    // An empty answer: nudge once.
                    if raw.is_empty() && !nudged {
                        nudged = true;
                        history.lock().unwrap().push(json!({ "role": "user", "content": "Continue: call the next tool, or give your final answer." }));
                        continue;
                    }
                }
                if turn.text.is_empty() && turn.calls.is_empty() {
                    if !cancel.load(Ordering::SeqCst) {
                        send(AgentEvent::Error(if raw.is_empty() { format!("no answer from {base}") } else { raw.chars().take(500).collect() }));
                        error = true;
                    }
                    break;
                }
                // Always finalise the streamed text (may be empty after removing text tool calls).
                send(AgentEvent::Text(turn.text.clone()));
                let calls: Vec<J> = turn
                    .calls
                    .iter()
                    .enumerate()
                    .map(|(i, (id, name, args))| {
                        let id = if id.is_empty() { format!("call_{i}") } else { id.clone() };
                        json!({ "id": id, "type": "function", "function": { "name": name, "arguments": if args.is_empty() { "{}" } else { args } } })
                    })
                    .collect();
                let mut msg = json!({ "role": "assistant", "content": turn.text });
                if !calls.is_empty() {
                    msg["tool_calls"] = json!(calls);
                }
                history.lock().unwrap().push(msg);
                if calls.is_empty() {
                    break;
                }
                for c in calls {
                    let (id, name) = (c["id"].as_str().unwrap_or("").to_string(), c["function"]["name"].as_str().unwrap_or("").to_string());
                    let args: J = serde_json::from_str(c["function"]["arguments"].as_str().unwrap_or("{}")).unwrap_or(json!({}));
                    send(AgentEvent::ToolUse { id: id.clone(), name: format!("kernway.{name}"), input: args.clone() });
                    let allowed = opts.mode != Mode::Ask || crate::automation::find(&name).is_some_and(|t| t.risk == Risk::Read);
                    let n = seen.entry(format!("{name}{args}")).or_insert(0);
                    *n += 1;
                    let result = if *n > 1 {
                        repeats += 1;
                        Err(format!("You already called {name} with exactly these arguments; its result is above. Do not repeat it: use another tool or other arguments, or answer the user now."))
                    } else if allowed {
                        crate::automation::server::call_as(&name, &args, opts.mode == Mode::Auto)
                    } else {
                        Err("read-only mode".into())
                    };
                    let (output, is_error) = match result {
                        Ok(v) => (serde_json::to_string(&v).unwrap_or_default(), false),
                        Err(e) => (e, true),
                    };
                    let shown: String = output.chars().take(4000).collect();
                    send(AgentEvent::ToolResult { id: id.clone(), output: shown.clone(), is_error });
                    history.lock().unwrap().push(json!({ "role": "tool", "tool_call_id": id, "content": shown }));
                }
            }
            // Keep the conversation for the next run (resume).
            if let Some(f) = &session_file {
                let _ = std::fs::create_dir_all(f.parent().unwrap_or(f));
                let _ = std::fs::write(f, serde_json::to_string(&*history.lock().unwrap()).unwrap_or_default());
            }
            send(AgentEvent::Done { is_error: error, duration_ms: t0.elapsed().as_millis() as u64, cost_usd: 0.0, summary: String::new(), usage });
            busy.store(false, Ordering::SeqCst);
        });
        Ok(())
    }
    fn answer(&mut self, _request_id: &str, _allow: bool, _always: bool) {}
    fn interrupt(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(mut c) = self.curl.lock().unwrap().take() {
            let _ = c.kill();
        }
    }
    fn stop(&mut self) {
        self.interrupt();
    }
    fn poll(&mut self) -> Vec<AgentEvent> {
        self.rx.try_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    /// Purpose: the built-in agent's tokens (OpenAI-compatible and Ollama).
    /// Input: the last SSE chunk with `usage` (cached tokens inside
    /// prompt_tokens) and Ollama's done line. Expected: fresh in, out, cached.
    #[test]
    fn tokens_from_the_last_chunk() {
        let mut t = Turn::default();
        t.feed(r#"{"choices":[],"usage":{"prompt_tokens":1500,"completion_tokens":42,"prompt_tokens_details":{"cached_tokens":1024}}}"#);
        assert_eq!(t.usage, crate::agent::Usage { input: 476, output: 42, cache_read: 1024, cache_write: 0 });
        let mut o = Turn::default();
        o.feed_ollama(&serde_json::json!({ "message": { "content": "" }, "done": true, "prompt_eval_count": 900, "eval_count": 30 }));
        assert_eq!(o.usage, crate::agent::Usage { input: 900, output: 30, ..Default::default() });
        assert_eq!(crate::agent::Usage { input: 12_340, output: 1_200, cache_read: 80_000, cache_write: 0 }.short(), "in 12.3K · out 1.2K · cache 80.0K");
        assert_eq!(crate::agent::Usage { input: 900, output: 30, ..Default::default() }.short(), "in 900 · out 30");
    }

    use super::*;

    #[test]
    fn streamed_tool_calls_are_assembled() {
        crate::modules::register_builtin_tools(); // db_query… are the database module's
        let mut t = Turn::default();
        assert_eq!(t.feed(r#"{"choices":[{"delta":{"content":"Let me "}}]}"#), Some("Let me ".into()));
        t.feed(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"read_","arguments":"{\"pa"}}]}}]}"#);
        t.feed(r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"file","arguments":"th\":\"a.rs\"}"}}]}}]}"#);
        assert_eq!(t.calls, vec![("c1".to_string(), "read_file".to_string(), "{\"path\":\"a.rs\"}".to_string())]);
        assert!(tool_specs(Mode::Ask).iter().all(|s| crate::automation::find(s["function"]["name"].as_str().unwrap()).unwrap().risk == Risk::Read));
        assert!(tool_specs(Mode::Agent).len() > tool_specs(Mode::Ask).len());
        let lean = tool_specs_for(Mode::Agent, Profile::Lean);
        assert!(lean.len() <= LEAN.len() && lean.len() >= 20, "{}", lean.len());
        assert!(lean.iter().any(|t| t["function"]["name"] == "replace_in_file"));
        for n in LEAN {
            assert!(crate::automation::find(n).is_some(), "lean tool {n} exists in the registry");
        }
    }

    #[test]
    fn local_model_helpers() {
        crate::modules::register_builtin_tools(); // run_task etc. come from the run module
        // Tool call written in text (with or without a fenced block).
        let (n, a) = text_tool_call("I'll read it.\n```json\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.java\"}}\n```").unwrap();
        assert_eq!((n.as_str(), a["path"].as_str()), ("read_file", Some("a.java")));
        assert_eq!(text_tool_call(r#"{"tool":"run_build","args":"{\"module\":\"x\"}"}"#).unwrap().1["module"], "x");
        assert!(text_tool_call(r#"{"name":"rm_rf","arguments":{}}"#).is_none(), "unknown tools are ignored");
        assert!(text_tool_call("no json here").is_none());
        let (calls, prose) = text_tool_calls("Let me look.\n```json\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"a\"}}\n{\"name\": \"run_build\", \"arguments\": {}}\n```\nDone.");
        assert_eq!(calls.len(), 2);
        assert_eq!(prose, "Let me look.\nDone.");
        // Ollama chunk with a native tool call (arguments as an object).
        let mut t = Turn::default();
        t.feed_ollama(&json!({ "message": { "content": "", "tool_calls": [{ "function": { "name": "run_build", "arguments": { "module": "pay" } } }] } }));
        assert_eq!(t.calls[0].1, "run_build");
        assert_eq!(serde_json::from_str::<J>(&t.calls[0].2).unwrap()["module"], "pay");
        let m = ollama_messages(&[json!({ "role": "assistant", "tool_calls": [{ "function": { "name": "b", "arguments": "{\"x\":1}" } }] })]);
        assert_eq!(m[0]["tool_calls"][0]["function"]["arguments"]["x"], 1);
        // Compaction keeps system + latest turn, shortens old tool output.
        let mut h = vec![json!({ "role": "system", "content": "s" })];
        for i in 0..30 {
            h.push(json!({ "role": "user", "content": format!("q{i}") }));
            h.push(json!({ "role": "tool", "content": "x".repeat(5000) }));
        }
        compact(&mut h, 4_000);
        assert_eq!(h[0]["role"], "system");
        assert_eq!(h[h.len() - 2]["content"], "q29", "latest turn kept");
        assert!(h.iter().map(|m| m.to_string().len()).sum::<usize>() <= 12_000 + 6000);
        let old_end = h.len().saturating_sub(6).max(1);
        assert!(h[1..old_end].iter().all(|m| m["content"].as_str().unwrap_or("").len() < 600), "old tool outputs shortened");
    }
}
