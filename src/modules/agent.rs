//! The Agent chat tool window (bottom, next to the Terminal).
//!
//! **Claude Code** runs as itself — the interactive CLI in a terminal in the
//! window (`claude --continue --remote-control`): one conversation, the one
//! this folder had last, reachable from the phone / claude.ai from the start
//! (Remote Control only exists in the interactive CLI, not in its SDK mode).
//! The mode / model / effort row stays under it; a change restarts the CLI
//! on the same conversation. ⌘V with a picture sends Claude Code's own
//! picture-paste key (Ctrl+V); files dropped on it are typed as their paths.
//!
//! The other agents (Codex, ACP, local or hosted models) use the chat below:
//!
//! * pick any agent kernway found (Claude Code, Codex, ACP agents, local or
//!   hosted models via the built-in loop) — see `crate::agent::choices`;
//! * the conversation reads like Claude Code in a terminal: the terminal's
//!   monospace font, size, colours and line rhythm; `❯` before the person's
//!   message, `⏺` before an answer or a tool call, `⎿` before a tool's result
//!   (first lines, click for the rest); permission requests show
//!   Allow / Always / Deny;
//! * the composer attaches the editor context (active file, cursor,
//!   selection) as a chip, like Copilot's "#file" chip;
//! * conversations are remembered per project in `.kernway/agent/*.json`
//!   (personal, git-ignored) and can be resumed from the Sessions list;
//! * each turn's edits are one Local History decision, labelled with the
//!   request (`Host::history_agent`), undone as a whole.
//!
//! The backends (Claude Code, Codex, ACP, the built-in loop) are in src/agent.
//! MCP: `agent_state`, `agent_show`, `agent_chat`, `agent_transcript`,
//! `agent_background` (Claude Code's background work; the Events window shows it).

use crate::agent::{self, AgentBackend, AgentEvent, Choice, Mode, Options};
use crate::chrome::{self, Icon};
use crate::module::{AgentStep, Command, Event, Host, McpReply, McpTool, Menu, Module, Risk, Side, ToolWindow};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};

const ID: &str = "agent";

#[derive(Clone, Debug)]
enum Item {
    User(String),
    Assistant(String),
    Tool { id: String, name: String, input: String, output: Option<String>, is_error: bool },
    Permission { id: String, tool: String, detail: String, can_always: bool, answer: Option<&'static str> },
    Note(String),
    Error(String),
    Done { secs: f32, cost: f64, error: bool, usage: agent::Usage },
}

impl Item {
    fn to_json(&self) -> Option<J> {
        Some(match self {
            Item::User(t) => json!({ "user": t }),
            Item::Assistant(t) => json!({ "assistant": t }),
            Item::Tool { name, input, output, is_error, .. } => json!({ "tool": name, "input": input, "ok": !is_error, "output": output.as_deref().map(|o| o.chars().take(400).collect::<String>()) }),
            _ => return None,
        })
    }
    fn from_json(v: &J) -> Option<Item> {
        if let Some(t) = v["user"].as_str() {
            return Some(Item::User(t.into()));
        }
        if let Some(t) = v["assistant"].as_str() {
            return Some(Item::Assistant(t.into()));
        }
        v["tool"].as_str().map(|n| Item::Tool {
            id: String::new(),
            name: n.into(),
            // `Tool(arg)` again when resumed (older transcripts have no input).
            input: v["input"].as_str().unwrap_or("").into(),
            output: v["output"].as_str().map(String::from),
            is_error: v["ok"] == false,
        })
    }
}

/// Claude Code's interactive CLI in the window (a terminal).
struct Cli {
    view: crate::terminal::TermView,
    /// None: it could not start (`error` says why).
    pty: Option<crate::pty::Session>,
    error: Option<String>,
    /// It exited (with its code, when it had one): Enter starts it again.
    exit: Option<Option<i32>>,
    /// Messages not typed yet: it does not show its input box ([`ready`]).
    pending: std::collections::VecDeque<String>,
    /// When the last one was entered: the next waits for its effect on the screen.
    sent: Option<std::time::Instant>,
}

/// Between two messages: Claude Code draws what the first one opened (a menu,
/// a question) before the next is typed.
const BETWEEN: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether a message may be typed and entered on Claude Code's `screen`: its
/// input box is there — a `❯` at the left edge right under a rule. Not while
/// it starts, nor while a menu or a question has the keys (`  ❯ No, exit` of
/// "Trust this folder?", a permission, /config: their mark is indented, and
/// the Enter would choose for the person), nor in its shell mode (`!`).
fn ready(screen: &str) -> bool {
    screen.lines().zip(screen.lines().skip(1)).any(|(above, line)| above.starts_with('─') && line.starts_with('❯'))
}

/// What the agent asks to be allowed (a command), as the box shows it.
pub fn asked(detail: &str) -> egui::Label {
    egui::Label::new(RichText::new(detail).monospace().size(11.5)).wrap()
}

pub struct Agent {
    /// Claude Code's CLI, once the window has been shown for a project.
    cli: Option<Cli>,
    choices: Vec<Choice>,
    choice: usize,
    model: usize,
    /// Reasoning effort for Claude Code ("" = the model's default).
    effort: String,
    /// One agent: Claude Code may not start subagents or workflows (its
    /// Agent / Workflow tools are disallowed), so the whole task runs in one
    /// session. Some company machines ask the person to authenticate whenever
    /// several agents act at once; away from the desk, that prompt ends a
    /// remote session.
    one_agent: bool,
    mode: Mode,
    backend: Option<Box<dyn AgentBackend>>,
    items: Vec<Item>,
    /// The assistant text being streamed (index into items).
    live: Option<usize>,
    input: String,
    busy: bool,
    attach_context: bool,
    session: Option<String>,
    /// Transcript file of this conversation.
    file: Option<std::path::PathBuf>,
    show_sessions: bool,
    focus_input: bool,
    started_at: Option<std::time::Instant>,
    /// The permission card's "Don't ask again in this project" box.
    dont_ask: bool,
    /// The project's last choice (`.kernway/agent.json`), applied once the
    /// agents are known: the agent and model the person works with there.
    wanted: Option<J>,
    /// Pictures pasted or dropped into the composer, sent with the next message.
    images: Vec<std::path::PathBuf>,
    /// Messages written while the agent works (as in Claude Code and claude.ai,
    /// you can keep typing): sent together as the next turn when this one ends.
    queue: Vec<(String, Vec<std::path::PathBuf>)>,
    /// This conversation's tokens and cost so far (the chat's last line).
    used: agent::Usage,
    spent: f64,
    /// Height the composer and the line under it took last frame: the
    /// conversation gets the rest (a fixed guess cut the last line off once the
    /// message box grew).
    composer_h: f32,
    /// The frame the Claude CLI window was last drawn (to tell when it is opened).
    cli_last_pass: Option<u64>,
    /// An agent opened the window: give it the keyboard on its next frame.
    focus_cli: bool,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            cli: None,
            choices: vec![],
            choice: 0,
            model: 0,
            effort: String::new(),
            one_agent: false,
            mode: Mode::Agent,
            backend: None,
            items: vec![],
            live: None,
            input: String::new(),
            busy: false,
            attach_context: true,
            session: None,
            file: None,
            show_sessions: false,
            focus_input: true,
            started_at: None,
            dont_ask: false,
            wanted: None,
            images: vec![],
            queue: vec![],
            used: Default::default(),
            spent: 0.0,
            composer_h: 170.0,
            cli_last_pass: None,
            focus_cli: false,
        }
    }
}

/// A one-line summary of a tool input, as Claude Code prints it after the
/// tool's name: the argument that says what it does (the command, the file,
/// the pattern…), else every argument.
fn brief(input: &J) -> String {
    const MAIN: [&str; 9] = ["command", "file_path", "path", "pattern", "url", "query", "prompt", "description", "message"];
    let s = match input {
        J::Object(o) => match MAIN.iter().find_map(|k| o.get(*k).and_then(|v| v.as_str())) {
            Some(main) => main.to_string(),
            None => o
                .iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| format!("{k}: {}", v.as_str().map(String::from).unwrap_or_else(|| v.to_string())))
                .collect::<Vec<_>>()
                .join(", "),
        },
        J::Null => String::new(),
        other => other.to_string(),
    };
    let s = s.replace('\n', " ");
    if s.chars().count() > 120 { format!("{}…", s.chars().take(120).collect::<String>()) } else { s }
}

/// A tool's name as Claude Code shows it: MCP tools as `server - tool`.
fn tool_title(name: &str) -> String {
    match name.strip_prefix("mcp__").and_then(|r| r.split_once("__")) {
        Some((server, tool)) => format!("{server} - {tool}"),
        None => name.to_string(),
    }
}

/// Lines of a tool's result shown before "… +N lines" (Claude Code shows 3).
const TOOL_LINES: usize = 3;

/// The chat's type: the Terminal's — its monospace font at the editor's size,
/// one row height for every line, colours from the terminal palette — so the
/// chat reads like Claude Code running in kernway's Terminal.
#[derive(Clone)]
struct Term {
    font: egui::FontId,
    /// One row (the terminal's row height): every line, and a blank line
    /// between paragraphs and messages.
    row: f32,
    text: egui::Color32,
    strong: egui::Color32,
    dim: egui::Color32,
}

impl Term {
    fn new(ui: &egui::Ui, size: f32) -> Self {
        let font = egui::FontId::monospace(size);
        let row = ui.fonts_mut(|f| f.row_height(&font));
        let pal = palette();
        // The terminal's default foreground (the editor's text colour); bold
        // and dim as the theme draws them, readable in light and dark.
        Self { font, row, text: pal.tok(crate::highlight::Tok::Text), strong: ui.visuals().strong_text_color(), dim: pal.muted }
    }
    fn fmt(&self, color: egui::Color32) -> egui::TextFormat {
        let mut f = egui::TextFormat::simple(self.font.clone(), color);
        f.line_height = Some(self.row);
        f
    }
    /// One run of text in `color`, wrapping, selectable.
    fn label(&self, ui: &mut egui::Ui, text: &str, color: egui::Color32) -> egui::Response {
        let mut job = egui::text::LayoutJob::default();
        job.append(text, 0.0, self.fmt(color));
        ui.add(egui::Label::new(job).wrap().selectable(true))
    }
    /// Draw a mark in a gutter cell. ⏺ ❯ ⎿ are drawn as shapes: the bundled
    /// fonts lack ⎿ and draw ⏺ / ❯ at odd sizes, and a shape is the same on
    /// every OS. Anything else (the spinner's ✻…) is text.
    fn paint_mark(&self, p: &egui::Painter, cell: egui::Rect, mark: &str, color: egui::Color32) {
        let size = self.font.size;
        let x = cell.left() + 1.0;
        let y = cell.center().y;
        let stroke = egui::Stroke::new((size / 11.0).max(1.0), color);
        match mark {
            "⏺" => {
                p.circle_filled(egui::pos2(x + size * 0.3, y), size * 0.27, color);
            }
            "❯" => {
                let h = size * 0.3;
                let a = x + size * 0.15;
                p.line(vec![egui::pos2(a, y - h), egui::pos2(a + h, y), egui::pos2(a, y + h)], egui::Stroke::new(stroke.width * 1.4, color));
            }
            "⎿" => {
                // A corner hanging from the line above: down, then right.
                let a = x + size * 0.35;
                p.line(vec![egui::pos2(a, cell.top() - self.row * 0.15), egui::pos2(a, y), egui::pos2(a + size * 0.55, y)], stroke);
            }
            "" => {}
            m => {
                p.text(egui::pos2(x, y), egui::Align2::LEFT_CENTER, m, self.font.clone(), color);
            }
        }
    }
    /// A mark in the left column (`⏺`, `❯`, `⎿`): two cells wide, the text
    /// wrapping beside it (a hanging indent, as in the terminal).
    fn gutter<R>(&self, ui: &mut egui::Ui, mark: &str, color: egui::Color32, cells: usize, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
        let w = ui.fonts_mut(|f| f.glyph_width(&self.font, 'M')) * cells as f32;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            let (r, _) = ui.allocate_exact_size(egui::vec2(w, self.row), egui::Sense::hover());
            self.paint_mark(ui.painter(), r, mark, color);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                body(ui)
            })
            .inner
        })
        .inner
    }
}

/// Markdown-lite in the terminal's type, as Claude Code renders it: headings
/// and **bold** brighter, `code` in the terminal's blue, bullets with a
/// hanging indent, fenced code indented; a blank line is one row.
fn markdown(ui: &mut egui::Ui, text: &str, t: &Term) {
    ui.spacing_mut().item_spacing.y = 0.0;
    // Claude Code prints `code` in a blue-violet: the terminal's (bright) blue.
    let code_col = crate::terminal::ansi(if palette().dark { 12 } else { 4 });
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            t.gutter(ui, "", t.text, 2, |ui| t.label(ui, line.trim_end(), t.text));
            continue;
        }
        let l = line.trim_end();
        if l.is_empty() {
            ui.add_space(t.row);
            continue;
        }
        let indent = l.len() - l.trim_start().len();
        let l = l.trim_start();
        let (bullet, body, strong) = if let Some(h) = l.strip_prefix("### ").or_else(|| l.strip_prefix("## ")).or_else(|| l.strip_prefix("# ")) {
            (false, h, true)
        } else if let Some(b) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            (true, b, false)
        } else {
            (false, l, false)
        };
        let mut job = egui::text::LayoutJob::default();
        let plain = if strong { t.strong } else { t.text };
        // `code` and **bold** spans
        let mut rest = body;
        while !rest.is_empty() {
            let tick = rest.find('`');
            let star = rest.find("**");
            match (tick, star) {
                (Some(a), b) if b.is_none_or(|b| a < b) => {
                    job.append(&rest[..a], 0.0, t.fmt(plain));
                    let r = &rest[a + 1..];
                    let end = r.find('`').unwrap_or(r.len());
                    job.append(&r[..end], 0.0, t.fmt(code_col));
                    rest = r.get(end + 1..).unwrap_or("");
                }
                (_, Some(b)) => {
                    job.append(&rest[..b], 0.0, t.fmt(plain));
                    let r = &rest[b + 2..];
                    let end = r.find("**").unwrap_or(r.len());
                    job.append(&r[..end], 0.0, t.fmt(t.strong));
                    rest = r.get(end + 2..).unwrap_or("");
                }
                _ => {
                    job.append(rest, 0.0, t.fmt(plain));
                    rest = "";
                }
            }
        }
        let cells = indent.min(8);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            if cells > 0 {
                ui.add_space(ui.fonts_mut(|f| f.glyph_width(&t.font, 'M')) * cells as f32);
            }
            if bullet {
                t.gutter(ui, "•", t.text, 2, |ui| ui.add(egui::Label::new(job).wrap().selectable(true)));
            } else {
                ui.add(egui::Label::new(job).wrap().selectable(true));
            }
        });
    }
}

impl Agent {
    /// The agents kernway found (detected once), then the project's last
    /// choice applied if there is one waiting.
    fn load_choices(&mut self) {
        if self.choices.is_empty() {
            self.choices = agent::choices();
        }
        self.apply_wanted();
    }

    /// The chosen agent's models: (id, label).
    fn models_now(&self) -> Vec<(&'static str, &'static str)> {
        self.backend.as_ref().map(|b| b.models()).unwrap_or_else(|| match self.choices.get(self.choice).map(|c| &c.kind) {
            Some(agent::Kind::ClaudeCode) => agent::claude_code::models().into_iter().map(|m| (m.value, m.label)).collect(),
            Some(agent::Kind::Ollama { host, .. }) => agent::openai::ollama_model_choices(host),
            Some(agent::Kind::OpenAi { base_url, api_key_env, .. }) => agent::openai::server_model_choices(base_url, api_key_env),
            _ => vec![("", "Default model")],
        })
    }

    /// Choose again what `.kernway/agent.json` says. An agent no longer
    /// found (uninstalled) or a model it no longer lists is skipped: the
    /// defaults stay.
    fn apply_wanted(&mut self) {
        if self.choices.is_empty() {
            return;
        }
        let Some(w) = self.wanted.take() else { return };
        if let Some(i) = self.choices.iter().position(|c| Some(c.id.as_str()) == w["agent"].as_str())
            && i != self.choice
        {
            if let Some(mut b) = self.backend.take() {
                b.stop();
            }
            self.choice = i;
        }
        self.model = w["model"].as_str().and_then(|m| self.models_now().iter().position(|(id, _)| *id == m)).unwrap_or(0);
        if let Some(e) = w["effort"].as_str() {
            self.effort = e.to_string();
        }
        self.one_agent = w["agents"] == "one";
        if let Some(m) = Mode::ALL.iter().find(|m| Some(m.label()) == w["mode"].as_str()) {
            self.mode = *m;
        }
    }

    /// Keep the current choice for the next time this project opens.
    fn remember_choice(&self, host: &dyn Host) {
        let (Some(root), Some(c)) = (host.project_root(), self.choices.get(self.choice)) else { return };
        let model = self.models_now().get(self.model).map(|m| m.0).unwrap_or("");
        let doc = json!({ "agent": c.id, "model": model, "effort": self.effort, "agents": if self.one_agent { "one" } else { "many" }, "mode": self.mode.label() });
        let _ = crate::workspace::set_agent_choice(&root, &doc);
    }

    /// The project's saved conversations, newest first: (updated, title, agent, file).
    fn saved_sessions(host: &dyn Host) -> Vec<(u64, String, String, std::path::PathBuf)> {
        let mut list: Vec<(u64, String, String, std::path::PathBuf)> = Self::agent_dir(host)
            .and_then(|d| std::fs::read_dir(d).ok())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| {
                let v: J = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
                Some((v["updated"].as_u64().unwrap_or(0), v["title"].as_str().unwrap_or("").to_string(), v["agent"].as_str().unwrap_or("").to_string(), e.path()))
            })
            .collect();
        list.sort_by_key(|e| std::cmp::Reverse(e.0));
        list
    }

    /// Forget a saved conversation: its file goes; if it is the one open, a new chat starts.
    fn delete_session(&mut self, file: &std::path::Path) {
        if self.file.as_deref() == Some(file) {
            self.new_chat();
        }
        let _ = std::fs::remove_file(file);
    }

    fn agent_dir(host: &dyn Host) -> Option<std::path::PathBuf> {
        let root = host.project_root()?;
        let d = crate::workspace::ProjectDir::new(&root).ensure().ok()?.join("agent");
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    }

    fn save_transcript(&mut self, host: &dyn Host) {
        // Nothing said yet: nothing written (and no .kernway/agent/ made for it).
        let items: Vec<J> = self.items.iter().filter_map(Item::to_json).collect();
        if items.is_empty() {
            return;
        }
        // A project folder that is gone (a quick session just saved elsewhere
        // and deleted) is never made again for a transcript.
        if !host.project_root().is_some_and(|r| r.is_dir()) {
            return;
        }
        let Some(dir) = Self::agent_dir(host) else { return };
        let title = self.items.iter().find_map(|i| if let Item::User(t) = i { Some(t.lines().last().unwrap_or("").to_string()) } else { None }).unwrap_or_default();
        let choice = self.choices.get(self.choice).map(|c| c.id.clone()).unwrap_or_default();
        let file = self.file.get_or_insert_with(|| {
            let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
            dir.join(format!("{ts}.json"))
        });
        let doc = json!({ "title": title.chars().take(80).collect::<String>(), "agent": choice, "session": self.session, "items": items,
                          "updated": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) });
        let _ = std::fs::write(file, serde_json::to_string_pretty(&doc).unwrap_or_default());
    }

    fn new_chat(&mut self) {
        if let Some(mut b) = self.backend.take() {
            b.stop();
        }
        self.items.clear();
        self.live = None;
        self.busy = false;
        self.used = Default::default();
        self.spent = 0.0;
        self.session = None;
        self.file = None;
        self.queue.clear();
        self.focus_input = true;
    }

    fn cwd(host: &dyn Host) -> std::path::PathBuf {
        host.project_root().or_else(|| std::env::var_os("HOME").map(Into::into)).unwrap_or_else(|| ".".into())
    }

    /// "[Editor context]" header with the active file, cursor and selection.
    fn editor_context(host: &dyn Host) -> Option<String> {
        let tab = host.active_tab()?;
        let path = host.tab_path(tab)?;
        let cursor = host.tab_caret(tab)?;
        let mut s = format!("[Editor context]\nActive file: {} (line {}, column {})\n", path.display(), cursor.0 + 1, cursor.1 + 1);
        if let Some((a, b)) = host.tab_selection(tab) {
            let text = host.tab_text(tab).unwrap_or_default();
            let lines: Vec<&str> = text.split('\n').collect();
            let mut sel = String::new();
            for l in a.0..=b.0.min(a.0 + 200) {
                let line = lines.get(l).copied().unwrap_or("");
                let chars: Vec<char> = line.chars().collect();
                let from = if l == a.0 { a.1 } else { 0 };
                let to = if l == b.0 { b.1.min(chars.len()) } else { chars.len() };
                sel.extend(chars[from.min(to)..to].iter());
                if l != b.0 {
                    sel.push('\n');
                }
            }
            if !sel.trim().is_empty() {
                s.push_str(&format!("Selection (lines {}-{}):\n```\n{}\n```\n", a.0 + 1, b.0 + 1, sel.trim_end()));
            }
        }
        Some(s)
    }

    fn send_to_agent(&mut self, host: &mut dyn Host) {
        let text = self.input.trim().to_string();
        if text.is_empty() && self.images.is_empty() {
            return;
        }
        if self.busy {
            // Kept for when this turn ends (shown under the transcript, dim).
            self.queue.push((text, std::mem::take(&mut self.images)));
            self.input.clear();
            return;
        }
        // What a message goes with is what this project works with: kept for its next opening.
        self.remember_choice(host);
        if text == "/new" || text == "/clear" {
            self.input.clear();
            self.new_chat();
            return;
        }
        let Some(choice) = self.choices.get(self.choice).cloned() else { return };
        if let Some(why) = &choice.unavailable {
            self.items.push(Item::Error(format!("{}: {why}", choice.label)));
            return;
        }
        if self.backend.is_none() {
            let ctx = host.ctx().clone();
            let mut b = agent::create(&choice, move || ctx.request_repaint());
            self.backend = Some({
                let opts = {
                    let models = b.models();
                    let model = models.get(self.model).map(|m| m.0.to_string()).unwrap_or_default();
                    let cwd = Self::cwd(host);
                    Options { cwd, model, effort: self.effort.clone(), mode: self.mode, resume: self.session.clone() }
                };
                if let Err(e) = b.start(opts) {
                    self.items.push(Item::Error(e));
                    return;
                }
                b
            });
        }
        let message = match (self.attach_context, Self::editor_context(host)) {
            (true, Some(ctx)) => format!("{ctx}\n{text}"),
            _ => text.clone(),
        };
        let images = std::mem::take(&mut self.images);
        let shown = images.iter().fold(text.clone(), |t, p| format!("{t}\n[picture] {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        self.items.push(Item::User(shown.trim().to_string()));
        self.input.clear();
        self.live = None;
        self.started_at = Some(std::time::Instant::now());
        // This turn's edits: one decision in Local History, with the request.
        let request = self.items.iter().rev().find_map(|i| if let Item::User(t) = i { Some(t.clone()) } else { None });
        host.history_agent(AgentStep::TurnStart { request });
        match self.backend.as_mut().unwrap().send_with_images(&message, &images) {
            Ok(()) => self.busy = true,
            Err(e) => self.items.push(Item::Error(e)),
        }
    }

    /// Fold backend events into the transcript (every frame).
    fn poll_agent(&mut self, host: &mut dyn Host) {
        let Some(b) = self.backend.as_mut() else { return };
        let events = b.poll();
        if events.is_empty() {
            return;
        }
        let mut done = false;
        let mut end_decision = false;
        let agent = b.name();
        // Files the agent edits (Local History): before its tool runs, after it finished.
        let mut edits: Vec<(String, String, J)> = vec![];
        let mut finished: Vec<(String, bool)> = vec![];
        // ACP agents write through kernway, which reports each file's contents
        // at the moment of the write: those are the "before", not the disk later.
        let writes_through_kernway = agent == "ACP agent";
        for e in &events {
            if let AgentEvent::FileBefore { path, content: Some(b) } = e {
                host.history_agent(AgentStep::FileBefore { path, content: b.clone() });
            }
        }
        for e in &events {
            match e {
                AgentEvent::ToolUse { id, name, input } => edits.push((id.clone(), name.clone(), input.clone())),
                AgentEvent::ToolResult { id, is_error, .. } => finished.push((id.clone(), *is_error)),
                _ => {}
            }
        }
        for (id, name, input) in &edits {
            host.history_agent(AgentStep::Tool { agent, id, name, input, read_disk: !writes_through_kernway });
        }
        for (id, failed) in &finished {
            host.history_agent(AgentStep::ToolDone { id, failed: *failed });
        }
        let mut allow_now: Vec<String> = vec![];
        for e in events {
            let items = &mut self.items;
            match e {
                AgentEvent::Started { session_id, model, servers, tools } => {
                    if !session_id.is_empty() {
                        self.session = Some(session_id);
                    }
                    let kw = servers.iter().find(|(n, _)| n == "kernway").map(|(_, s)| s.as_str()).unwrap_or("not connected");
                    let mut note = format!("kernway tools: {kw}");
                    if !model.is_empty() {
                        note = format!("{model} · {note}");
                    }
                    if tools > 0 {
                        note.push_str(&format!(" · {tools} tools"));
                    }
                    items.push(Item::Note(note));
                }
                AgentEvent::TextDelta(t) => match self.live {
                    Some(i) => {
                        if let Some(Item::Assistant(s)) = items.get_mut(i) {
                            s.push_str(&t);
                        }
                    }
                    None => {
                        items.push(Item::Assistant(t));
                        self.live = Some(items.len() - 1);
                    }
                },
                AgentEvent::Text(t) => match (self.live.take(), t.trim().is_empty()) {
                    (Some(i), true) => {
                        items.remove(i);
                    }
                    (Some(i), false) => items[i] = Item::Assistant(t),
                    (None, false) => items.push(Item::Assistant(t)),
                    (None, true) => {}
                },
                AgentEvent::Thinking => {}
                AgentEvent::ToolUse { id, name, input } => {
                    self.live = None;
                    let name = name.strip_prefix("mcp__kernway__").map(|n| format!("kernway · {n}")).unwrap_or(name);
                    items.push(Item::Tool { id, name, input: brief(&input), output: None, is_error: false });
                }
                AgentEvent::ToolResult { id, output, is_error } => {
                    if let Some(Item::Tool { output: o, is_error: err, .. }) = items.iter_mut().rev().find(|i| matches!(i, Item::Tool { id: x, .. } if *x == id)) {
                        *o = Some(output);
                        *err = is_error;
                    }
                }
                AgentEvent::Permission { request_id, tool, input, description, can_always } => {
                    // "Don't ask again" in this project: answered without a card.
                    // kernway's own tools: allowed once in this project (here or in
                    // "Allow agent action?"), allowed from then on.
                    let kernway_tool = tool.starts_with("mcp__kernway__");
                    let root = host.project_root();
                    if root.as_ref().is_some_and(|r| if kernway_tool { crate::workspace::agent_actions_allowed(r) } else { crate::workspace::agent_is_allowed(r, &tool) }) {
                        allow_now.push(request_id);
                        items.push(Item::Note(format!("Allowed without asking (this project): {}", crate::workspace::agent_action(&tool))));
                        continue;
                    }
                    // "Agent · auto": the person let it decide.
                    if self.mode == Mode::Auto {
                        allow_now.push(request_id);
                        items.push(Item::Note(format!("Allowed (auto mode): {}", crate::workspace::agent_action(&tool))));
                        continue;
                    }
                    let detail = if description.is_empty() { brief(&input) } else { description };
                    items.push(Item::Permission { id: request_id, tool, detail, can_always, answer: None });
                }
                AgentEvent::Done { is_error, duration_ms, cost_usd, usage, .. } => {
                    self.live = None;
                    let secs = if duration_ms > 0 { duration_ms as f32 / 1000.0 } else { self.started_at.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0) };
                    self.used.add(usage);
                    self.spent += cost_usd;
                    items.push(Item::Done { secs, cost: cost_usd, error: is_error, usage });
                    done = true;
                    end_decision = true;
                }
                AgentEvent::Error(e) => items.push(Item::Error(e)),
                AgentEvent::FileBefore { .. } => {}
                AgentEvent::Exited(why) => {
                    if self.busy {
                        items.push(Item::Error(format!("The agent stopped: {why}")));
                    }
                    self.busy = false;
                }
            }
        }
        if let Some(b) = self.backend.as_mut() {
            for id in allow_now {
                b.answer(&id, true, false);
            }
        }
        if done {
            self.busy = false;
            self.save_transcript(host);
        }
        // The turn is over: its decision too (after its last edits were recorded above).
        if end_decision {
            host.history_agent(AgentStep::TurnEnd);
        }
    }

    /// Automation: type a message into the chat (optionally picking an agent) and send it.
    fn chat(&mut self, message: &str, agent_id: Option<&str>, model: Option<&str>, new: bool, host: &mut dyn Host) -> Result<J, String> {
        self.load_choices();
        if new {
            self.new_chat();
        }
        if let Some(id) = agent_id {
            let i = self.choices.iter().position(|c| c.id == id).ok_or_else(|| {
                format!("unknown agent `{id}` (known: {})", self.choices.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(", "))
            })?;
            if i != self.choice {
                self.new_chat();
                self.choice = i;
                self.remember_choice(host);
            }
        }
        if self.busy {
            return Err("the chat agent is still answering".into());
        }
        if let Some(why) = self.choices.get(self.choice).and_then(|c| c.unavailable.clone()) {
            return Err(format!("{} is not available: {why}", self.choices[self.choice].label));
        }
        if let Some(m) = model {
            let models = match &self.choices[self.choice].kind {
                agent::Kind::Ollama { host, .. } => agent::openai::ollama_model_choices(host),
                _ => self.backend.as_ref().map(|b| b.models()).unwrap_or_default(),
            };
            let i = models.iter().position(|(id, _)| *id == m).ok_or_else(|| format!("unknown model `{m}`"))?;
            if i != self.model {
                self.model = i;
                self.remember_choice(host);
                if let Some(mut b) = self.backend.take() {
                    b.stop();
                }
            }
        }
        self.input = message.to_string();
        self.send_to_agent(host);
        let c = &self.choices[self.choice];
        Ok(json!({ "sent": true, "agent": c.label, "hint": "the answer streams into the Agent window (screenshot to see it)" }))
    }

    /// Automation: what the chat shows.
    fn transcript(&self, last: usize) -> J {
        let items: Vec<J> = self
            .items
            .iter()
            .map(|i| match i {
                Item::User(t) => json!({ "user": t }),
                Item::Assistant(t) => json!({ "assistant": t }),
                Item::Tool { name, input, output, is_error, .. } => json!({ "tool": name, "input": input, "ok": !is_error, "done": output.is_some(),
                                                                           "output": output.as_deref().map(|o| o.chars().take(300).collect::<String>()) }),
                Item::Permission { tool, answer, .. } => json!({ "permission": tool, "answer": answer }),
                Item::Note(t) => json!({ "note": t }),
                Item::Error(t) => json!({ "error": t }),
                Item::Done { secs, cost, error, usage } => json!({ "done": { "secs": secs, "cost": cost, "error": error, "tokens": { "in": usage.input, "out": usage.output, "cache_read": usage.cache_read, "cache_write": usage.cache_write } } }),
            })
            .collect();
        let tail = items[items.len().saturating_sub(last)..].to_vec();
        json!({ "busy": self.busy, "agent": self.choices.get(self.choice).map(|c| &c.label), "items": tail })
    }

    fn resume_transcript(&mut self, file: &std::path::Path) {
        let Ok(v) = std::fs::read_to_string(file).map(|t| serde_json::from_str::<J>(&t).unwrap_or_default()) else { return };
        self.new_chat();
        self.items = v["items"].as_array().into_iter().flatten().filter_map(Item::from_json).collect();
        self.session = v["session"].as_str().map(String::from);
        if let Some(i) = self.choices.iter().position(|c| Some(c.id.as_str()) == v["agent"].as_str()) {
            self.choice = i;
        }
        self.file = Some(file.to_path_buf());
        self.items.push(Item::Note("Resumed — the agent continues this conversation".into()));
    }

    /// Claude Code is shown as its own CLI (see the module doc).
    /// `KERNWAY_CLAUDE_SDK_CHAT` keeps it in the chat view instead (its
    /// stream-json mode): the acceptance tests drive the chat that way.
    fn cli_mode(&self) -> bool {
        matches!(self.choices.get(self.choice).map(|c| &c.kind), Some(agent::Kind::ClaudeCode)) && std::env::var_os("KERNWAY_CLAUDE_SDK_CHAT").is_none()
    }

    /// Start Claude Code in the window: the folder's latest conversation
    /// (`--continue`, when it has one), Remote Control on, with the row's
    /// mode / model / effort.
    fn start_cli(&mut self, host: &mut dyn Host) {
        // Messages that still wait go to the new one.
        let waiting = self.cli.take().map(|c| c.pending).unwrap_or_default();
        self.start_cli_now(host);
        if let Some(c) = self.cli.as_mut() {
            c.pending = waiting;
        }
    }

    fn start_cli_now(&mut self, host: &mut dyn Host) {
        /// Added to Claude Code's system prompt when kernway starts it.
        const CODE_INDEX_HINT: &str = "This project has a code index kept up to date by kernway (MCP server `kernway`). To find code or learn what calls what, use it FIRST, before grep / find / reading whole files: mcp__kernway__code_search (ranked search in words over code and docs), mcp__kernway__code_explore (a symbol's source + its callers with the function each is in + what it uses, in one call), mcp__kernway__code_symbols (declarations by name). If these tools are deferred, load all three in one ToolSearch call. Use grep / Read only once you know the exact file and lines, or for text the index does not hold.";
        // Started with the app, it must not take the keyboard from the editor: it
        // gets it when the person opens or clicks the Agent window.
        let quiet_view = || {
            let mut v = crate::terminal::TermView::new(100, 30);
            v.want_focus = false;
            // As wide as the window (the person wants every view to fill it).
            // At 144 columns or more Claude Code may open its "files changed"
            // diff panel by itself; it is closed there like any panel.
            v
        };
        let fail = |e: String| Cli { view: quiet_view(), pty: None, error: Some(e), exit: None, pending: Default::default(), sent: None };
        let Some(root) = host.project_root() else {
            self.cli = Some(fail("Open a project first: Claude Code works in its folder.".into()));
            return;
        };
        let Some(exe) = crate::automation::remote::claude_cli() else {
            self.cli = Some(fail("Claude Code is not installed (`claude` not found). Install it, then click the Agent button again.".into()));
            return;
        };
        // Opening the agent brings the project's code index up to date (it is
        // usually fresh from opening the project; this reads only what changed).
        crate::codeindex::Index::refresh_in_background(root.clone(), false);
        let name = format!("{} — {}", crate::brand::name(), root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let mut args: Vec<String> = vec![];
        if latest_claude_session(&root).is_some() {
            args.push("--continue".into());
        }
        args.extend(["--remote-control".into(), name]);
        // Tell Claude the index is there: without it, it reaches for grep and
        // reads whole files (many rounds, many tokens) out of habit.
        args.extend(["--append-system-prompt".into(), CODE_INDEX_HINT.into()]);
        // No --permission-mode: Claude Code starts in the mode its own settings
        // say and shows it in its footer; Shift+Tab changes it there (a picker
        // in kernway's row said the same thing twice).
        let models = self.models_now();
        if let Some((m, _)) = models.get(self.model).filter(|m| !m.0.is_empty()) {
            args.extend(["--model".into(), m.to_string()]);
        }
        if !self.effort.is_empty() {
            args.extend(["--effort".into(), self.effort.clone()]);
        }
        // One agent: no subagents, no multi-agent workflows (one list, one
        // argument: the flag takes several values and must not swallow others).
        if self.one_agent {
            args.extend(["--disallowedTools".into(), "Agent,Workflow".into()]);
        }
        // Its kernway MCP server (a child) is told when Claude Code runs in its
        // auto mode (settings), so kernway does not ask before Run actions either.
        let auto = claude_default_mode().is_some_and(|m| m["mode"] == Mode::Auto.label());
        let env: Vec<(&str, &str)> = if auto { vec![("KERNWAY_AGENT_AUTO", "1")] } else { vec![] };
        let ctx = host.ctx().clone();
        #[cfg_attr(not(unix), allow(unused_mut))] // changed below on unix only
        let mut exe = exe.to_string_lossy().into_owned();
        // A kernway started from inside another Claude Code session (a terminal
        // `claude`, an agent) inherits that session's markers: the CLI then
        // takes itself for a sub-session and keeps no transcript ("Transcript
        // saving is off — inherited CLAUDE_CODE_CHILD_SESSION"), so the next
        // `--continue` would not find this conversation. It starts without them.
        #[cfg(unix)]
        {
            // Only the session markers: settings someone exported on purpose
            // (CLAUDE_CODE_OAUTH_TOKEN, CLAUDE_CONFIG_DIR…) stay.
            const MARKERS: [&str; 12] = [
                "CLAUDECODE", "CLAUDE_CODE_CHILD_SESSION", "CLAUDE_CODE_CHILD_NOTES_DIR", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_EXECPATH", "CLAUDE_CODE_MESSAGING_SOCKET",
                "CLAUDE_CODE_MESSAGING_TOKEN", "CLAUDE_CODE_SESSION_ATTENDED", "CLAUDE_CODE_SESSION_ID", "CLAUDE_EFFORT", "CLAUDE_PID", "AI_AGENT",
            ];
            let inherited: Vec<String> = MARKERS.iter().filter(|k| std::env::var_os(k).is_some()).map(|k| k.to_string()).collect();
            if !inherited.is_empty() {
                let mut wrapped: Vec<String> = inherited.into_iter().flat_map(|k| ["-u".to_string(), k]).collect();
                wrapped.push(exe);
                wrapped.extend(args);
                args = wrapped;
                exe = "/usr/bin/env".into();
            }
        }
        self.cli = Some(match crate::pty::Session::start_program(&exe, args, &root, 100, 30, &env, move || ctx.request_repaint()) {
            Ok(p) => Cli { view: quiet_view(), pty: Some(p), error: None, exit: None, pending: Default::default(), sent: None },
            Err(e) => fail(e),
        });
    }

    /// Send `text` to Claude Code (started, when it is not running or has
    /// ended): typed and entered now (true), or as soon as it shows its input
    /// box (false; see [`ready`]).
    fn cli_send(&mut self, text: &str, host: &mut dyn Host) -> Result<bool, String> {
        if self.cli.as_ref().is_none_or(|c| c.exit.is_some() || c.pty.is_none()) {
            self.start_cli(host);
        }
        let Some(c) = self.cli.as_mut() else { return Err("Claude Code is not running in the Agent window".into()) };
        if c.pty.is_none() {
            return Err(c.error.clone().unwrap_or_else(|| "Claude Code is not running in the Agent window".into()));
        }
        c.pending.push_back(text.to_string());
        self.cli_flush()?;
        Ok(self.cli.as_ref().is_none_or(|c| c.pending.is_empty()))
    }

    /// Type the next message waiting, if Claude Code can take it now: one
    /// paste (bracketed: its newlines stay in it), then Enter. Returns at once:
    /// a long text goes out as fast as Claude Code reads it.
    fn cli_flush(&mut self) -> Result<(), String> {
        let Some(c) = self.cli.as_mut().filter(|c| c.exit.is_none() && !c.pending.is_empty()) else { return Ok(()) };
        let Some(p) = &c.pty else { return Ok(()) };
        if c.sent.is_some_and(|t| t.elapsed() < BETWEEN) || !ready(&c.view.live_text()) {
            return Ok(());
        }
        let Some(text) = c.pending.front() else { return Ok(()) };
        p.write(format!("\x1b[200~{text}\x1b[201~").as_bytes())?;
        c.pending.pop_front();
        c.sent = Some(std::time::Instant::now());
        // A moment later, as a person would: an Enter in the same write is
        // taken as part of the paste by some versions.
        p.pause(std::time::Duration::from_millis(60));
        p.write(b"\r")
    }

    /// The window while Claude Code is the agent: its CLI, then the row.
    fn cli_window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = palette();
        if self.cli.is_none() {
            self.start_cli(host);
        }
        // The keyboard: taken when the window is opened (shown again, or first shown
        // after the app has started) or an agent opens it — not when it was already
        // open as kernway starts, where the editor keeps it.
        let pass = ui.ctx().cumulative_pass_nr();
        let opened = match self.cli_last_pass {
            Some(p) => p + 1 < pass,
            None => ui.input(|i| i.time) > 2.0,
        };
        self.cli_last_pass = Some(pass);
        if (opened || std::mem::take(&mut self.focus_cli))
            && let Some(c) = self.cli.as_mut()
        {
            c.view.want_focus = true;
        }
        let row_h = ui.spacing().interact_size.y + 10.0;
        let term_h = (ui.available_height() - row_h).max(60.0);
        let font = host.editor_font_size();
        let mut restart = false;
        let panel = ui.available_rect_before_wrap();
        if let Some(c) = self.cli.as_mut() {
            if let Some(e) = &c.error {
                ui.allocate_ui(egui::vec2(ui.available_width(), term_h), |ui| {
                    ui.add_space(8.0);
                    ui.label(RichText::new(e).color(pal.danger));
                    restart = ui.button("Start Claude Code").clicked();
                    ui.allocate_space(ui.available_size());
                });
            } else {
                let out = ui.allocate_ui(egui::vec2(ui.available_width(), term_h), |ui| c.view.show(ui, egui::Id::NULL.with("agent-claude-cli"), font)).inner;
                if c.view.focused {
                    host.claim_keyboard();
                }
                if let Some(p) = &c.pty {
                    if let Some(size) = out.resized {
                        p.resize(size.cols, size.rows);
                    }
                    if c.exit.is_some() {
                        // Ended (/exit, a crash): Enter starts it again on the same conversation.
                        restart = out.input.contains(&b'\r');
                    } else if !out.input.is_empty() {
                        let _ = p.write(&out.input);
                    }
                    // A picture on the clipboard (⌘V): Claude Code reads it itself on
                    // Ctrl+V. Picture files dropped on the window: typed as paths,
                    // which Claude Code attaches.
                    let focused = c.view.focused;
                    let (pasted, dropped) = ui.input(|i| {
                        let pasted = focused && i.events.iter().any(|e| matches!(e, egui::Event::PasteImage(_)));
                        let over = i.pointer.hover_pos().is_some_and(|p| panel.contains(p));
                        let dropped: Vec<String> = if over { i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).map(|p| format!("'{}'", p.display().to_string().replace('\'', r"'\''"))).collect() } else { vec![] };
                        (pasted, dropped)
                    });
                    if c.exit.is_none() {
                        if pasted {
                            let _ = p.write(b"\x16");
                        }
                        if !dropped.is_empty() {
                            let _ = p.write(format!("\x1b[200~{} \x1b[201~", dropped.join(" ")).as_bytes());
                            c.view.want_focus = true;
                        }
                    }
                }
                if let Some(text) = out.copied {
                    ui.ctx().copy_text(text);
                }
            }
        }
        let mut changed = false;
        let before = (self.choice, self.one_agent, self.model, self.effort.clone());
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            changed = self.pickers(ui, host);
        });
        if changed {
            self.remember_choice(host);
            let running = self.cli.as_ref().is_some_and(|c| c.pty.is_some() && c.exit.is_none());
            if running && (self.choice, self.one_agent) == (before.0, before.1) {
                // Model / effort: told to the running Claude Code (its own
                // /model and /effort). A restart would register another
                // Remote Control session and leave the old one in claude.ai's
                // list as disconnected.
                let mut cmds = vec![];
                if self.model != before.2 {
                    let models = self.models_now();
                    let m = models.get(self.model).map(|m| m.0).filter(|m| !m.is_empty()).unwrap_or("default");
                    cmds.push(format!("/model {m}"));
                }
                if self.effort != before.3 {
                    cmds.push(format!("/effort {}", if self.effort.is_empty() { "auto" } else { &self.effort }));
                }
                for c in cmds {
                    let _ = self.cli_send(&c, host);
                }
            } else {
                // Another agent (the chat view takes over), or one / many
                // agents (a launch flag): Claude Code starts again.
                restart = true;
            }
        }
        if restart {
            if !self.cli_mode() {
                self.cli = None;
            } else {
                self.start_cli(host);
                if let Some(c) = self.cli.as_mut() {
                    c.view.want_focus = true;
                }
            }
        }
    }

    /// The row under the conversation: mode, agent, model, effort, one / many
    /// agents. True when one changed.
    fn pickers(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) -> bool {
        let pal = palette();
        let mut changed = false;
        // Claude Code shows and changes its mode itself (footer, Shift+Tab).
        if !self.cli_mode() {
            egui::ComboBox::from_id_salt("agent-mode").selected_text(RichText::new(self.mode.label()).small()).show_ui(ui, |ui| {
                for m in Mode::ALL {
                    changed |= ui.selectable_value(&mut self.mode, m, m.label()).on_hover_text(m.help()).changed();
                }
            });
        }
        let label = self.choices.get(self.choice).map(|c| c.label.clone()).unwrap_or_default();
        egui::ComboBox::from_id_salt("agent-choice").selected_text(RichText::new(label).small()).show_ui(ui, |ui| {
            for (i, c) in self.choices.clone().iter().enumerate() {
                let mut text = RichText::new(&c.label);
                if c.unavailable.is_some() {
                    text = text.color(pal.muted);
                }
                let resp = ui.selectable_label(self.choice == i, text);
                let resp = match &c.unavailable {
                    Some(why) => resp.on_hover_text(why),
                    None => resp,
                };
                if resp.clicked() && self.choice != i {
                    self.choice = i;
                    self.model = 0;
                    changed = true;
                    // Another agent: a new conversation.
                    self.session = None;
                }
            }
            ui.separator();
            // Actions allowed without asking in this project: take one back.
            if let Some(r) = host.project_root() {
                let allowed = crate::workspace::agent_allowed(&r);
                let actions = crate::workspace::agent_actions_allowed(&r);
                // Rows like the agents above (one look for every row of the menu).
                if actions && ui.selectable_label(false, "Ask before agent actions").on_hover_text("kernway asks again before an agent debugs, runs or pushes in this project").clicked() {
                    let _ = crate::workspace::set_agent_actions_allowed(&r, false);
                }
                if !allowed.is_empty() {
                    ui.label(RichText::new("Allowed without asking (this project)").small().color(pal.muted));
                    for t in allowed.clone() {
                        if ui.selectable_label(false, format!("Ask again: {t}")).on_hover_text("Ask before the agent does this again").clicked() {
                            let _ = crate::workspace::set_agent_allowed(&r, &t, false);
                        }
                    }
                }
                if actions || !allowed.is_empty() {
                    ui.separator();
                }
            }
            if ui.selectable_label(false, "Add your own agent…").on_hover_text("Opens agents.json: an OpenAI-compatible server, an ACP agent…").clicked()
                && let Some(f) = agent::custom_agents_file()
            {
                if !f.exists() {
                    let _ = std::fs::create_dir_all(f.parent().unwrap());
                    let _ = std::fs::write(&f, "[\n  // {\"name\": \"Qwen (Ollama)\", \"type\": \"openai\", \"baseUrl\": \"http://localhost:11434/v1\", \"model\": \"qwen2.5-coder\"},\n  // {\"name\": \"OpenRouter\", \"type\": \"openai\", \"baseUrl\": \"https://openrouter.ai/api/v1\", \"apiKeyEnv\": \"OPENROUTER_API_KEY\", \"model\": \"…\"},\n  // {\"name\": \"My ACP agent\", \"type\": \"acp\", \"command\": \"my-agent\", \"args\": [\"--acp\"]}\n]\n");
                }
                if let Some(t) = host.open_file(&f) {
                    host.focus_tab(t);
                }
                self.choices.clear(); // re-detect after editing
            }
        });
        let models = self.models_now();
        if models.len() > 1 {
            let cur = models.get(self.model).map(|m| m.1).unwrap_or("Default model");
            egui::ComboBox::from_id_salt("agent-model").selected_text(RichText::new(cur).small()).show_ui(ui, |ui| {
                for (i, m) in models.iter().enumerate() {
                    changed |= ui.selectable_value(&mut self.model, i, m.1).changed();
                }
            });
        }
        // Effort (Claude Code): the levels the chosen model accepts.
        if matches!(self.choices.get(self.choice).map(|c| &c.kind), Some(agent::Kind::ClaudeCode)) {
            let efforts = models
                .get(self.model)
                .and_then(|(v, _)| agent::claude_code::models().into_iter().find(|m| m.value == *v))
                .map(|m| m.efforts)
                .unwrap_or_default();
            if !efforts.is_empty() {
                if !self.effort.is_empty() && !efforts.contains(&self.effort) {
                    self.effort.clear(); // not offered by this model
                }
                let title = |e: &str| if e.is_empty() { "Auto effort".to_string() } else { format!("{}{} effort", e[..1].to_uppercase(), &e[1..]) };
                egui::ComboBox::from_id_salt("agent-effort").selected_text(RichText::new(title(&self.effort)).small()).show_ui(ui, |ui| {
                    for e in std::iter::once(String::new()).chain(efforts) {
                        let label = title(&e);
                        changed |= ui.selectable_value(&mut self.effort, e, label).changed();
                    }
                });
            }
            // How many agents Claude Code may run: one session only, or
            // subagents / workflows in parallel when it wants to.
            let agents = |one: bool| if one { "One agent" } else { "Many agents" };
            egui::ComboBox::from_id_salt("agent-count")
                .selected_text(RichText::new(agents(self.one_agent)).small())
                .show_ui(ui, |ui| {
                    changed |= ui.selectable_value(&mut self.one_agent, true, agents(true)).on_hover_text("No subagents or workflows: everything runs in this one session").changed();
                    changed |= ui.selectable_value(&mut self.one_agent, false, agents(false)).on_hover_text("Claude may start subagents and workflows that run in parallel").changed();
                });
        }
        changed
    }

    fn window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = palette();
        // The chat reads like the terminal (the editor's background), from
        // under the title bar down (filling the whole clip painted over it).
        let below = egui::Rect::from_min_max(egui::pos2(ui.clip_rect().left(), ui.cursor().top()), ui.clip_rect().max);
        ui.painter().rect_filled(below, 0.0, pal.editor_bg);
        self.load_choices();
        if self.cli_mode() {
            self.cli_window(ui, host);
            return;
        }
        // (The header — Sessions, New chat, Remote Control — is drawn in the
        // tool window's title bar: `tool_window_actions`.)

        // ---- sessions (this project)
        if self.show_sessions || self.items.is_empty() {
            let list = Self::saved_sessions(host);
            if !list.is_empty() {
                ui.label(RichText::new("Sessions · This computer").small().color(pal.muted));
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                let mut open = None;
                let mut delete = None;
                for (ts, title, agent, path) in list.iter().take(8) {
                    let ago = match now.saturating_sub(*ts) {
                        s if s < 3600 => format!("{} min ago", s / 60),
                        s if s < 86_400 => format!("{} h ago", s / 3600),
                        s => format!("{} days ago", s / 86_400),
                    };
                    // The conversation (click: carry on with it); × at the right deletes it.
                    // × first, from the right edge; the title wraps in what is left.
                    // (No width is forced on the row: a side panel grows to its
                    // content, and a row as wide as the panel made it grow every
                    // frame until it filled the window.)
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if chrome::icon_button(ui, Icon::Close, "Delete this conversation", true).clicked() {
                            delete = Some(path.clone());
                        }
                        let r = ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| ui.add(egui::Button::new(RichText::new(format!("{title}\n{agent} · {ago}")).size(12.5)).frame(false).wrap())).inner;
                        if r.clicked() {
                            open = Some(path.clone());
                        }
                        r.context_menu(|ui| {
                            if crate::menu_items::text_item(ui, "Delete", true) {
                                delete = Some(path.clone());
                                ui.close();
                            }
                        });
                    });
                }
                if let Some(p) = delete {
                    self.delete_session(&p);
                } else if let Some(p) = open {
                    self.resume_transcript(&p);
                    self.show_sessions = false;
                }
                ui.separator();
            }
        }

        // ---- transcript
        let composer_h = self.composer_h + ui.spacing().item_spacing.y * 2.0;
        let mut answers: Vec<(String, bool, bool)> = vec![];
        let mut remember: Vec<String> = vec![];
        let mut allow_kernway = false;
        let root = host.project_root();
        let term = Term::new(ui, host.editor_font_size());
        egui::ScrollArea::vertical()
            .id_salt("agent-transcript")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .max_height((ui.available_height() - composer_h).max(80.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.items.is_empty() {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(44.0, 44.0), egui::Sense::hover());
                        crate::brand::paint_logo(ui.painter(), r);
                        ui.add_space(8.0);
                        ui.label(RichText::new("Ask anything about your code, or tell the agent what to do").color(pal.muted));
                        ui.label(RichText::new("\"build the order service and debug why payments are declined\"").small().italics().color(pal.muted));
                    });
                }
                for (n, item) in self.items.iter().enumerate() {
                    // As in the terminal: one blank row before each entry.
                    if n > 0 && !matches!(item, Item::Note(_)) {
                        ui.add_space(term.row);
                    }
                    match item {
                        // The person's message after ❯ on a faint band (Claude Code's prompt echo).
                        Item::User(text) => {
                            egui::Frame::new().fill(pal.current_line).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                term.gutter(ui, "❯", term.dim, 2, |ui| term.label(ui, text, term.text));
                            });
                        }
                        Item::Assistant(text) => {
                            term.gutter(ui, "⏺", term.text, 2, |ui| markdown(ui, text, &term));
                        }
                        // `⏺ Tool(arg)` — green done, red failed, dim running — then
                        // `⎿` and the result's first lines; a click shows them all.
                        Item::Tool { id, name, input, output, is_error } => {
                            let dot = match (output, is_error) {
                                (None, _) => term.dim,
                                (Some(_), false) => crate::terminal::ansi(2),
                                (Some(_), true) => crate::terminal::ansi(1),
                            };
                            term.gutter(ui, "⏺", dot, 2, |ui| {
                                let mut job = egui::text::LayoutJob::default();
                                job.append(&tool_title(name), 0.0, term.fmt(term.strong));
                                if !input.is_empty() {
                                    job.append(&format!("({input})"), 0.0, term.fmt(term.text));
                                }
                                ui.add(egui::Label::new(job).wrap().selectable(true));
                            });
                            let key = egui::Id::unique(("agent-tool", if id.is_empty() { n.to_string() } else { id.clone() }));
                            let open = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
                            let mut toggle = false;
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                                ui.add_space(ui.fonts_mut(|f| f.glyph_width(&term.font, 'M')) * 2.0);
                                term.gutter(ui, "⎿", term.dim, 3, |ui| match output {
                                    None => {
                                        term.label(ui, "Running…", term.dim);
                                    }
                                    Some(o) => {
                                        let o = o.trim_end();
                                        let lines: Vec<&str> = if o.is_empty() { vec!["(No content)"] } else { o.lines().collect() };
                                        let shown = if open { lines.len().min(400) } else { lines.len().min(TOOL_LINES) };
                                        let col = if *is_error { crate::terminal::ansi(1) } else { term.dim };
                                        term.label(ui, &lines[..shown].join("\n"), col);
                                        let more = lines.len() - shown;
                                        let hint = if more > 0 && !open {
                                            Some(format!("… +{more} lines (click to expand)"))
                                        } else if open && lines.len() > TOOL_LINES {
                                            Some(if more > 0 { format!("… +{more} lines not shown (click to collapse)") } else { "(click to collapse)".to_string() })
                                        } else {
                                            None
                                        };
                                        if let Some(h) = hint {
                                            let mut job = egui::text::LayoutJob::default();
                                            job.append(&h, 0.0, term.fmt(term.dim));
                                            toggle = ui.add(egui::Label::new(job).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
                                        }
                                    }
                                });
                            });
                            if toggle {
                                ui.ctx().data_mut(|d| d.insert_temp(key, !open));
                            }
                        }
                        Item::Permission { id, tool, detail, can_always, answer } => {
                            egui::Frame::new().stroke(egui::Stroke::new(1.0, pal.attention)).corner_radius(8.0).inner_margin(8.0).show(ui, |ui| {
                                let shown = tool.strip_prefix("mcp__kernway__").map(|n| format!("kernway · {n}")).unwrap_or_else(|| tool.clone());
                                ui.label(RichText::new(format!("Allow {shown}?")).strong());
                                if !detail.is_empty() {
                                    ui.add(asked(detail));
                                }
                                match answer {
                                    Some(a) => {
                                        ui.label(RichText::new(*a).small().color(pal.muted));
                                    }
                                    None => {
                                        let kernway_tool = tool.starts_with("mcp__kernway__");
                                        if kernway_tool {
                                            ui.label(RichText::new("Allow: kernway's actions in this project run without asking from now on.").small().color(pal.muted));
                                        } else if root.is_some() {
                                            ui.checkbox(&mut self.dont_ask, format!("Don't ask again for {} in this project", crate::workspace::agent_action(tool)))
                                                .on_hover_text("Kept in .kernway/workspace.json (personal); kernway's own approval of this action is skipped too. Take it back in the agent menu.");
                                        }
                                        ui.horizontal(|ui| {
                                            if ui.button("Allow").clicked() {
                                                if kernway_tool {
                                                    allow_kernway = true;
                                                } else if self.dont_ask {
                                                    remember.push(tool.clone());
                                                }
                                                answers.push((id.clone(), true, false));
                                            }
                                            if *can_always && ui.button("Always allow").on_hover_text("Allow similar actions for this conversation").clicked() {
                                                answers.push((id.clone(), true, true));
                                            }
                                            if ui.button("Deny").clicked() {
                                                answers.push((id.clone(), false, false));
                                            }
                                        });
                                    }
                                }
                            });
                        }
                        Item::Note(text) => {
                            term.gutter(ui, "", term.dim, 2, |ui| term.label(ui, text, term.dim));
                        }
                        Item::Error(text) => {
                            let red = crate::terminal::ansi(1);
                            term.gutter(ui, "⏺", red, 2, |ui| term.label(ui, text, red));
                        }
                        // The turn's time and tokens, dim, like Claude Code's "✻ Worked for …".
                        Item::Done { secs, cost, error, usage } => {
                            let mut s = format!("{} {secs:.1}s", if *error { "Stopped after" } else { "Worked for" });
                            if !usage.is_empty() {
                                s.push_str(&format!(" · {}", usage.short()));
                            }
                            if *cost > 0.0 {
                                s.push_str(&format!(" · ${cost:.3}"));
                            }
                            term.gutter(ui, "✻", term.dim, 2, |ui| term.label(ui, &s, term.dim));
                        }
                    }
                }
                for (q, _) in &self.queue {
                    ui.add_space(term.row);
                    term.gutter(ui, "❯", term.dim, 2, |ui| term.label(ui, q, term.dim));
                }
                if !self.queue.is_empty() {
                    term.gutter(ui, "", term.dim, 2, |ui| term.label(ui, "Queued — sent when this turn ends", term.dim));
                }
                // Working: Claude Code's spinner glyphs, turning.
                // (Not while a permission card waits: the question is the news, as in Claude Code.)
                let asking = self.items.iter().any(|i| matches!(i, Item::Permission { answer: None, .. }));
                if self.busy && self.live.is_none() && !asking {
                    ui.add_space(term.row);
                    const SPIN: [&str; 6] = ["·", "✢", "✳", "✶", "✻", "✽"];
                    let t = ui.input(|i| i.time);
                    let frame = SPIN[(t * 8.0) as usize % SPIN.len()];
                    let secs = self.started_at.map(|s| s.elapsed().as_secs()).unwrap_or(0);
                    term.gutter(ui, frame, pal.attention, 2, |ui| {
                        // Not selectable: it changes every second.
                        let mut job = egui::text::LayoutJob::default();
                        job.append(&format!("Working… ({secs}s · Stop to interrupt)"), 0.0, term.fmt(pal.attention));
                        ui.add(egui::Label::new(job).selectable(false));
                    });
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
                }
            });
        if !answers.is_empty() {
            self.dont_ask = false;
        }
        if let Some(r) = &root {
            for t in remember {
                let _ = crate::workspace::set_agent_allowed(r, &t, true);
            }
            if allow_kernway {
                let _ = crate::workspace::set_agent_actions_allowed(r, true);
            }
        }
        for (id, allow, always) in answers {
            if let Some(b) = self.backend.as_mut() {
                b.answer(&id, allow, always);
            }
            for it in &mut self.items {
                if let Item::Permission { id: x, answer, .. } = it
                    && *x == id
                {
                    *answer = Some(match (allow, always) {
                        (true, true) => "Always allowed",
                        (true, false) => "Allowed",
                        _ => "Denied",
                    });
                }
            }
        }

        // ---- composer
        let ctx_name = host.active_tab().and_then(|t| host.tab_path(t)).and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        let composer_top = ui.cursor().top();
        // The conversation's tokens so far (and cost, when the agent says it): in
        // the pickers' row by the send button, only once there are some (a line
        // of its own under the box repeated what the pickers already show).
        let mut used = String::new();
        if !self.used.is_empty() {
            used = self.used.short();
        }
        if self.spent > 0.0 {
            used.push_str(&format!(" · ${:.3}", self.spent));
        }
        let composer = egui::Frame::new().stroke(egui::Stroke::new(1.0, pal.border)).corner_radius(8.0).inner_margin(8.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if let Some(n) = &ctx_name {
                    let mark = chrome::atom(if self.attach_context { Icon::Close } else { Icon::Plus }, None, 9.0);
                    if ui
                        .add(egui::Button::new((RichText::new(format!("# {n}")).small(), mark)).corner_radius(6.0))
                        .on_hover_text(if self.attach_context { "Sent with your message (file, cursor, selection). Click to remove." } else { "Click to send the active file context" })
                        .clicked()
                    {
                        self.attach_context = !self.attach_context;
                    }
                }
                // Pictures going with the message: × takes one off.
                let mut drop: Option<usize> = None;
                for (i, p) in self.images.iter().enumerate() {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let mark = chrome::atom(Icon::Close, None, 9.0);
                    if ui.add(egui::Button::new((RichText::new(format!("picture {name}")).small(), mark)).corner_radius(6.0)).on_hover_text(format!("{}\nSent with your message. Click to remove.", p.display())).clicked() {
                        drop = Some(i);
                    }
                }
                if let Some(i) = drop {
                    self.images.remove(i);
                }
            });
            // Claude Code's prompt: `❯` then the text, in the terminal's font.
            let r = term.gutter(ui, "❯", term.dim, 2, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.input)
                        .hint_text(RichText::new("Ask anything, or /new for a new chat — paste or drop pictures here").font(term.font.clone()).color(term.dim))
                        .font(term.font.clone())
                        // Room to write: 4 lines, growing with the text (the panel scrolls past ~12).
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .margin(egui::Margin::ZERO)
                        // Text from the top, on ❯'s row (egui centres it in the 4 rows).
                        .align(egui::Align2::LEFT_TOP)
                        .frame(egui::Frame::NONE),
                )
            });
            if self.focus_input {
                r.request_focus();
                self.focus_input = false;
            }
            // Enter sends, Shift+Enter makes a new line.
            // A picture pasted (⌘V with only a picture on the clipboard: a
            // screenshot…) or picture files dropped on the chat: kept for the message.
            // (Focus and the panel's rect read first: asking egui for them inside
            // `ui.input` would lock it twice — the window froze.)
            let (focused, panel) = (r.has_focus(), ui.clip_rect());
            let (pasted, dropped): (Vec<std::sync::Arc<egui::ColorImage>>, Vec<std::path::PathBuf>) = ui.input(|i| {
                let pasted = if focused { i.events.iter().filter_map(|e| if let egui::Event::PasteImage(img) = e { Some(img.clone()) } else { None }).collect() } else { vec![] };
                let over = i.pointer.hover_pos().is_some_and(|p| panel.contains(p)) || focused;
                let dropped = if over { i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| agent::is_image_file(p)).collect() } else { vec![] };
                (pasted, dropped)
            });
            for img in pasted {
                match Self::agent_dir(host).ok_or_else(|| "open a project first".to_string()).and_then(|d| save_picture(&d.join("images"), &img)) {
                    Ok(p) => self.images.push(p),
                    Err(e) => self.items.push(Item::Error(format!("the pasted picture could not be kept: {e}"))),
                }
            }
            self.images.extend(dropped);
            let send = r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
            if send && self.input.ends_with('\n') {
                self.input.pop();
            }
            ui.horizontal(|ui| {
                let mut changed = false;
                // The pickers fill the room left of the send button and wrap to a
                // second line when the panel is narrow (they ran under the button).
                let used_w = if used.is_empty() { 0.0 } else { ui.fonts_mut(|f| f.layout_no_wrap(used.clone(), egui::TextStyle::Small.resolve(ui.style()), pal.muted).size().x) + 8.0 };
                let room = (ui.available_width() - 32.0 - used_w).max(80.0);
                ui.allocate_ui_with_layout(egui::vec2(room, 0.0), egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true), |ui| {
                    changed = self.pickers(ui, host);
                });
                if changed {
                    self.remember_choice(host);
                }
                if changed && let Some(mut b) = self.backend.take() {
                    // Restart with the new options; the conversation resumes.
                    b.stop();
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // While the agent works, Enter / Send queues the message; Stop interrupts.
                    let tip = if self.busy { "Queue (Enter) — sent when this turn ends" } else { "Send (Enter)" };
                    if chrome::icon_button(ui, Icon::Send, tip, !self.input.trim().is_empty() || !self.images.is_empty()).clicked() || send {
                        self.send_to_agent(host);
                    }
                    if self.busy
                        && chrome::icon_button(ui, Icon::Stop, "Stop", true).clicked()
                        && let Some(b) = self.backend.as_mut()
                    {
                        b.interrupt();
                    }
                    if !used.is_empty() {
                        ui.label(RichText::new(&used).small().color(pal.muted)).on_hover_text("Tokens this conversation used: fresh input, output, and prompt tokens read from / written to the provider's cache");
                    }
                });
            });
        });
        let h = composer.response.rect.bottom() - composer_top;
        if (h - self.composer_h).abs() > 0.5 {
            self.composer_h = h;
            ui.ctx().request_repaint(); // laid out again with the room it needs
        }
    }
}

impl Module for Agent {
    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "Agent chat: Claude Code, Codex, ACP agents or a local / hosted model in a window right of the editor, with the editor's context; each turn's edits are one Local History decision."
    }

    fn commands(&self) -> Vec<Command> {
        vec![Command::new("agent_show", json!({}), "Agent Chat").icon(Icon::Agent).menu(Menu::View)]
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        // Under the editor, opened like the Terminal (its icon with the other bottom windows).
        vec![ToolWindow { id: ID, side: Side::Bottom, icon: Icon::Agent, tip: "Agent chat".into(), order: 6 }]
    }

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.window(ui, host);
    }

    fn tool_window_actions(&mut self, _id: &str, ui: &mut egui::Ui, _host: &mut dyn Host) {
        self.load_choices();
        // Claude Code is one conversation, reachable remotely from the start:
        // nothing to pick or start. The chat of the other agents has its sessions.
        if self.cli_mode() {
            return;
        }
        if chrome::icon_button(ui, Icon::Plus, "New chat (/new)", true).clicked() {
            self.new_chat();
        }
        if chrome::icon_button_sized(ui, Icon::History, "Sessions", true, self.show_sessions, 26.0).clicked() {
            self.show_sessions = !self.show_sessions;
        }
    }

    fn tool_window_opened(&mut self, _id: &str, _host: &mut dyn Host) {
        self.focus_input = true;
    }

    fn on_event(&mut self, event: &Event, host: &mut dyn Host) {
        match event {
            Event::Quitting => {
                self.cli = None;
                if let Some(mut b) = self.backend.take() {
                    b.stop();
                }
            }
            // A project opens: its agent, model, effort and mode, as left there.
            Event::ProjectOpened(root) => {
                // The project's own choice; without one, Claude Code's default mode.
                self.wanted = crate::workspace::agent_choice(root).or_else(claude_default_mode);
                if !self.choices.is_empty() {
                    self.apply_wanted();
                }
                // The chat carries on the folder's latest Claude Code conversation (the one
                // `claude --continue` would open), unless the project chose another agent.
                let wants_other = self.wanted.as_ref().and_then(|w| w["agent"].as_str()).is_some_and(|a| a != "claude");
                if self.items.is_empty() && self.session.is_none() && !wants_other
                    && let Some((id, file)) = latest_claude_session(root)
                {
                    self.items = recent_messages(&file, 8);
                    self.items.push(Item::Note("Continuing your latest Claude Code conversation in this folder (the one `claude --continue` opens). New chat (+) starts another.".into()));
                    self.session = Some(id);
                }
            }
            // The project closes: its conversation is kept with it (its
            // .kernway/agent/), the agent (working in its folder) stops, and
            // the next project starts with a new chat.
            Event::ProjectClosing(_) => {
                // Claude Code works in the project's folder: it ends with it.
                self.cli = None;
                self.save_transcript(host);
                if let Some(mut b) = self.backend.take() {
                    b.stop();
                }
                self.new_chat();
            }
            _ => {}
        }
    }

    fn poll(&mut self, host: &mut dyn Host) {
        if let Some(c) = self.cli.as_mut()
            && let Some(p) = c.pty.as_mut()
        {
            let bytes = p.read();
            if !bytes.is_empty() {
                c.view.feed(&bytes);
            }
            if c.exit.is_none()
                && let Some(code) = p.exited()
            {
                c.view.feed(&p.read());
                c.exit = Some(code);
                c.view.feed(b"\r\n\x1b[2m[Claude Code ended \xe2\x80\x94 press Enter to start it again]\x1b[0m\r\n");
            }
        }
        if self.cli.as_ref().is_some_and(|c| !c.pending.is_empty()) {
            if let Err(e) = self.cli_flush() {
                host.set_status(&format!("Agent: {e}"));
            }
            // What it draws wakes this up; only the pause after a message needs a timer.
            if let Some(left) = self.cli.as_ref().and_then(|c| c.sent).and_then(|t| BETWEEN.checked_sub(t.elapsed())) {
                host.ctx().request_repaint_after(left + std::time::Duration::from_millis(20));
            }
        }
        self.poll_agent(host);
        // The turn ended: what was written meanwhile goes as one message
        // (Claude Code joins queued messages the same way).
        if !self.busy && !self.queue.is_empty() && self.backend.is_some() {
            let queued = std::mem::take(&mut self.queue);
            let draft = std::mem::take(&mut self.input);
            let pictures = std::mem::take(&mut self.images);
            self.input = queued.iter().map(|q| q.0.as_str()).collect::<Vec<_>>().join("\n\n");
            self.images = queued.into_iter().flat_map(|q| q.1).collect();
            self.send_to_agent(host);
            self.input = draft;
            self.images = pictures;
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let t = |name, risk, description, params| McpTool { screen: false, name, group: "app", description, params, risk };
        vec![
            t("agent_state", Risk::Read, "The Agent chat: the agents kernway found (id, label, why one is unavailable), the one chosen, and whether it is answering.", json!({ "type": "object", "properties": {}, "required": [] })),
            t("agent_show", Risk::Read, "Show the Agent chat window (right of the editor) to the user.", json!({ "type": "object", "properties": {}, "required": [] })).on_screen(),
            t("agent_chat", Risk::Run,
              "Send a message to the agent chat inside kernway (opens the Agent window). With Claude Code it is typed into its CLI there and submitted. agent = id from the picker (agent_state lists them: claude, codex, gemini, ollama…; default: the selected one). Returns immediately; the conversation shows in the window (agent_transcript reads it).",
              json!({ "type": "object", "properties": { "message": { "type": "string" }, "agent": { "type": "string" }, "model": { "type": "string" }, "new": { "type": "boolean", "description": "start a new conversation" }, "mode": { "type": "string", "enum": ["agent", "autoedit", "auto", "ask"], "description": "how much it may do alone; auto = no questions (also none from kernway before Run actions)" } }, "required": ["message"] })).on_screen(),
            t("agent_background", Risk::Read,
              "What Claude Code runs in the background for this project, from its own files (read only): workflow runs (name, state, agents_done / agents, elapsed_s, eta_s, script, each agent's label, phase, state, transcript), background agents, and background shell jobs (state, last_line, latest k/N progress, output file). The Events window shows the same, with each one's log.",
              json!({ "type": "object", "properties": {}, "required": [] })),
            t("agent_sessions", Risk::Read, "The project's saved agent-chat conversations, newest first: id (file name), title, agent, updated (unix seconds).", json!({ "type": "object", "properties": {}, "required": [] })),
            t("agent_session_delete", Risk::Edit, "Delete a saved agent-chat conversation by its id (agent_sessions); the open one is replaced by a new chat.", json!({ "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] })),
            t("agent_transcript", Risk::Read, "The conversation in kernway's agent chat: busy flag and the messages / tool calls (tail). With Claude Code (its CLI in the window): the screen's text.",
              json!({ "type": "object", "properties": { "last": { "type": "integer", "description": "how many items (default 50)" } }, "required": [] })),
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        Some(McpReply::Done(match tool {
            "agent_state" => {
                self.load_choices();
                let list: Vec<J> = self.choices.iter().map(|c| json!({ "id": c.id, "label": c.label, "unavailable": c.unavailable })).collect();
                let cli = self.cli_mode().then(|| json!({ "running": self.cli.as_ref().is_some_and(|c| c.pty.is_some() && c.exit.is_none()), "remote_control": true, "error": self.cli.as_ref().and_then(|c| c.error.clone()) }));
                // `one_agent` is only reported: an agent must not lift its own limit.
                Ok(json!({ "agents": list, "chosen": self.choices.get(self.choice).map(|c| &c.id), "busy": self.busy, "items": self.items.len(), "claude_cli": cli, "effort": self.effort, "one_agent": self.one_agent }))
            }
            "agent_show" => {
                self.focus_cli = true;
                host.show_tool_window(ID);
                Ok(json!({ "shown": ID }))
            }
            "agent_chat" => {
                // Before the window was ever drawn the agents are not looked for
                // yet: without them the message went to the other chat, unseen.
                // First, as it also brings back the project's kept choices: what
                // this call asks for (mode) comes after.
                self.load_choices();
                self.focus_cli = true;
                host.show_tool_window(ID);
                if let Some(m) = a["mode"].as_str() {
                    let Some(mode) = Mode::ALL.into_iter().find(|x| x.label().eq_ignore_ascii_case(m) || format!("{x:?}").eq_ignore_ascii_case(m)) else {
                        return Some(McpReply::Done(Err(format!("unknown mode `{m}` (agent, autoedit, auto, ask)"))));
                    };
                    if mode != self.mode {
                        self.mode = mode;
                        self.new_chat();
                    }
                }
                // Claude Code's CLI: the message is typed into it, as the person would.
                // Claude asked for by name while the project keeps another agent:
                // chosen as `chat` chooses one, the other agent's chat put away.
                if a["agent"] == "claude"
                    && let Some(i) = self.choices.iter().position(|c| c.id == "claude")
                    && i != self.choice
                {
                    self.new_chat();
                    self.model = 0;
                    self.choice = i;
                    self.remember_choice(host);
                }
                if self.cli_mode() && a["agent"].as_str().is_none_or(|x| x == "claude") {
                    return Some(McpReply::Done(match a["message"].as_str() {
                        Some(m) => self.cli_send(m, host).map(|typed| {
                            let mut r = json!({ "sent": typed, "to": "claude (interactive, in the Agent window)" });
                            if !typed {
                                r["waiting"] = json!("Claude Code shows no input box now (it is starting, or a question or a menu waits for the person: a folder to trust, a permission): the message is typed once the box is back. agent_transcript shows its screen");
                            }
                            r
                        }),
                        None => Err("give message".into()),
                    }));
                }
                match a["message"].as_str() {
                    Some(m) => self.chat(m, a["agent"].as_str(), a["model"].as_str(), a["new"].as_bool() == Some(true), host),
                    None => Err("give message".into()),
                }
            }
            "agent_transcript" if self.cli_mode() => Ok(json!({ "claude_cli": true, "screen": self.cli.as_ref().map(|c| c.view.screen_text()) })),
            "agent_transcript" => Ok(self.transcript(a["last"].as_u64().unwrap_or(50) as usize)),
            "agent_background" => match host.project_root() {
                Some(root) => Ok(agent::background::to_json(&agent::background::scan(&root), std::time::SystemTime::now())),
                None => Err("no project is open".into()),
            },
            "agent_sessions" => {
                let list: Vec<J> = Self::saved_sessions(host).into_iter().map(|(ts, title, agent, p)| json!({ "id": p.file_name().map(|n| n.to_string_lossy().into_owned()), "title": title, "agent": agent, "updated": ts })).collect();
                Ok(json!({ "sessions": list }))
            }
            "agent_session_delete" => match a["id"].as_str().and_then(|id| Self::saved_sessions(host).into_iter().find(|s| s.3.file_name().is_some_and(|n| n.to_string_lossy() == id))) {
                Some((_, _, _, p)) => {
                    self.delete_session(&p);
                    Ok(json!({ "deleted": p.file_name().map(|n| n.to_string_lossy().into_owned()) }))
                }
                None => Err(format!("no saved conversation `{}` (agent_sessions lists them)", a["id"].as_str().unwrap_or(""))),
            },
            _ => return None,
        }))
    }

    fn probe(&mut self, query: &str, _args: &J, _host: &mut dyn Host) -> Option<J> {
        (query == "transcript").then(|| self.transcript(200))
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A pasted picture as `<dir>/<time>.png` (the chat's pictures, kept with the
/// project's conversations in `.kernway/agent/`, out of Git).
fn save_picture(dir: &std::path::Path, img: &egui::ColorImage) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let path = dir.join(format!("pasted-{ts}.png"));
    let [w, h] = img.size;
    let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
    let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut wr| wr.write_image_data(&rgba)).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Claude Code's default permission mode (`permissions.defaultMode` in
/// ~/.claude/settings.json) as the chat's mode, for a project with no choice
/// of its own: someone who works in auto mode is not asked before every command.
fn claude_default_mode() -> Option<J> {
    let home = std::env::var_os("HOME")?;
    let text = std::fs::read_to_string(std::path::Path::new(&home).join(".claude/settings.json")).ok()?;
    let v: J = serde_json::from_str(&text).ok()?;
    mode_for_claude_default(v["permissions"]["defaultMode"].as_str()?).map(|m| json!({ "mode": m.label() }))
}

fn mode_for_claude_default(m: &str) -> Option<Mode> {
    Some(match m {
        "auto" | "bypassPermissions" | "dontAsk" => Mode::Auto,
        "acceptEdits" => Mode::AutoEdit,
        "plan" => Mode::Ask,
        "default" => Mode::Agent,
        _ => return None,
    })
}

#[cfg(test)]
mod default_mode_tests {
    /// Purpose: the chat starts in the mode the person works in with Claude
    /// Code (it always started in "Agent", asking before every command).
    /// Input: Claude Code's defaultMode values. Expected: the matching mode.
    #[test]
    fn claude_codes_default_mode_is_the_chats() {
        use super::{Mode, mode_for_claude_default as m};
        assert_eq!(m("auto"), Some(Mode::Auto));
        assert_eq!(m("acceptEdits"), Some(Mode::AutoEdit));
        assert_eq!(m("plan"), Some(Mode::Ask));
        assert_eq!(m("default"), Some(Mode::Agent));
        assert_eq!(m("something new"), None);
    }
}

/// The folder's most recent Claude Code conversation: (session id, its file).
/// Claude Code keeps them in `~/.claude/projects/<folder, non-alphanumerics as ->/<id>.jsonl`.
fn latest_claude_session(root: &std::path::Path) -> Option<(String, std::path::PathBuf)> {
    let home = std::env::var_os("HOME")?;
    let key: String = root.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let dir = std::path::Path::new(&home).join(".claude/projects").join(key);
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .max_by_key(|(t, _)| *t)
        .and_then(|(_, p)| Some((p.file_stem()?.to_string_lossy().into_owned(), p)))
}

/// The last `n` things said in a Claude Code conversation file (the person's
/// messages and Claude's text), to show where the conversation is. Only the
/// file's tail is read: long conversations are many MB.
fn recent_messages(file: &std::path::Path, n: usize) -> Vec<Item> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(file) else { return vec![] };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(2_000_000)));
    let mut text = String::new();
    let mut buf = vec![];
    let _ = f.read_to_end(&mut buf);
    text.push_str(&String::from_utf8_lossy(&buf));
    let mut items = vec![];
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<J>(line) else { continue };
        if v["isSidechain"] == true || v["isMeta"] == true {
            continue;
        }
        let content = &v["message"]["content"];
        let said: String = match content {
            J::String(s) => s.clone(),
            J::Array(parts) => parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"),
            _ => continue,
        };
        // Not what a person reads: tool results, system notes, command echoes.
        let said = said.trim();
        if said.is_empty() || said.starts_with('<') {
            continue;
        }
        match v["type"].as_str() {
            Some("user") => items.push(Item::User(said.to_string())),
            Some("assistant") => items.push(Item::Assistant(said.to_string())),
            _ => {}
        }
    }
    let skip = items.len().saturating_sub(n);
    items.into_iter().skip(skip).collect()
}

#[cfg(test)]
mod continue_tests {
    use super::*;

    /// Purpose: the chat shows where the folder's Claude conversation is.
    /// Input: a conversation file with a system note, a tool result, the
    /// person's message and Claude's reply. Expected: only the message and
    /// the reply, in order.
    #[test]
    fn recent_messages_are_what_was_said() {
        let dir = std::env::temp_dir().join(format!("kw-recent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("s1.jsonl");
        let lines = [
            r#"{"type":"user","message":{"content":"<system-reminder>x</system-reminder>"}}"#,
            r#"{"type":"user","message":{"content":"fix the send button"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash"}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done: it sits apart now."}]}}"#,
        ];
        std::fs::write(&f, lines.join("\n")).unwrap();
        let got: Vec<String> = recent_messages(&f, 8).iter().map(|i| match i { Item::User(t) => format!("U:{t}"), Item::Assistant(t) => format!("A:{t}"), _ => "?".into() }).collect();
        assert_eq!(got, ["U:fix the send button", "A:Done: it sits apart now."]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod ready_tests {
    /// Purpose: a message is entered only into the input box, never as the
    /// answer to a question. Input: screens of Claude Code 2.1.358, captured
    /// (the permission one as documented). Expected: the values below.
    #[test]
    fn a_message_is_typed_into_the_box_only() {
        use super::ready;
        let rule = "────────────────";
        let trust = format!("{rule}\n Trust this folder?\n \u{2502} /tmp/proj2\n Files here can run code without asking.\n ❯ No, exit\n   Yes, I trust this folder\n enter to confirm · esc to cancel");
        assert!(!ready(&trust), "the trust question");
        assert!(!ready(&trust.replace(" ❯ No, exit\n   Yes", "   No, exit\n ❯ Yes")), "with Yes chosen");
        assert!(ready(&format!(" ▝▝   ▝▝   /tmp/proj2\n{rule}\n❯\n{rule}\n  ⏵⏵ auto mode on")), "the empty box");
        assert!(ready(&format!("❯ an earlier message\n⏺ Done.\n──── title ─\n❯\u{a0}1. fix this\n{rule}")), "a draft that is a list, a titled rule");
        assert!(ready(&format!("{rule}\n❯ /co\n{rule}\n  ❯ /config   Open settings")), "the command list below the box");
        assert!(!ready("❯ /config\n  ❯ Auto-compact   on\n    Theme   dark"), "/config");
        assert!(!ready(&format!("❯ run the tests\n{rule}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No")), "a permission");
        assert!(!ready(&format!("{rule}\n! ls\n{rule}")), "shell mode");
        assert!(!ready("STARTING"));
    }
}
