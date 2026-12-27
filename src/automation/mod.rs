//! Automation: everything kernway can do, as named commands an agent (or a
//! script) can call — the foundation for "let Claude debug it".
//!
//! # Shape
//! ```text
//!  Claude Code / any MCP client
//!        │  JSON-RPC over stdio (Model Context Protocol)
//!        ▼
//!  `kernway mcp`  (src/automation/mcp.rs)  — tools/list comes from REGISTRY
//!        │  one JSON line per call over 127.0.0.1, authenticated by a token
//!        ▼
//!  running kernway window  (server.rs → channel → app/automation.rs)
//!        └─ executes on the UI thread, so the user SEES what the agent does
//! ```
//!
//! # One registry
//! [`registry`] lists every command with its description, JSON-schema
//! parameters and [`Risk`]. The MCP tool list is generated from it, so a new
//! command is automatically available to agents; nothing else has to be
//! kept in sync. Commands that start processes (`debug_start`, `run_task`)
//! are [`Risk::Run`] and need the user's approval in the window
//! (once, or for the rest of the session).
//!
//! # Low level first
//! Besides the friendly commands, `dap_request` forwards *any* Debug Adapter
//! Protocol request to the active debugger. That already covers binary
//! debugging with adapters that support it (lldb-dap, gdb ≥ 14, …):
//! `disassemble`, `readMemory` / `writeMemory`, instruction breakpoints,
//! `stepIn` with `granularity: "instruction"`, registers (via `scopes`),
//! `modules`, data breakpoints. Dedicated views/commands can grow on top.

pub mod mcp;
pub mod remote;
pub mod server;

use serde_json::{Value as J, json};

/// How much a command can do — drives approval prompts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    /// Inspects state only.
    Read,
    /// Changes editor / debugger state (breakpoints, files, stepping).
    Edit,
    /// Starts processes (build tools, servers, shell commands).
    Run,
}

#[derive(Clone)]
pub struct Tool {
    pub name: &'static str,
    pub group: &'static str,
    pub description: &'static str,
    /// JSON schema of the arguments object.
    pub params: J,
    pub risk: Risk,
    /// It acts on what the window shows, or depends on it: opens or closes
    /// tabs, tool windows, dialogs, moves the focus, or reads / drives the
    /// screen (`flow_click`, `screenshot`). Flows running at the same time
    /// take the screen in turn for these (Ultimate's flowlock.rs); a tool
    /// that is not marked but changes the screen is logged as a WARN.
    pub screen: bool,
}

impl Tool {
    /// Mark it as acting on the screen (see [`Tool::screen`]).
    pub fn on_screen(mut self) -> Self {
        self.screen = true;
        self
    }
}

fn obj(props: J, required: &[&str]) -> J {
    json!({ "type": "object", "properties": props, "required": required })
}

/// The tools modules add (src/module). This layer does not know which
/// modules exist: whoever puts the program together registers them — the
/// app when it loads its modules, `main` before `kernway mcp` (the stdio
/// bridge agents talk to, which lists them without a window), and
/// [`crate::modules::register_builtin_tools`] for tests.
fn module_tools() -> &'static std::sync::Mutex<Vec<Tool>> {
    static TOOLS: std::sync::OnceLock<std::sync::Mutex<Vec<Tool>>> = std::sync::OnceLock::new();
    TOOLS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// Add a module's tools (names already taken are skipped).
pub fn register_module_tools(tools: Vec<Tool>) {
    let mut all = module_tools().lock().unwrap();
    for t in tools {
        if !all.iter().any(|x| x.name == t.name) {
            all.push(t);
        }
    }
}

/// Every automatable command: the core's, then the modules'. Order = order shown to agents.
pub fn registry() -> Vec<Tool> {
    let mut v = core_registry();
    let core: Vec<&str> = v.iter().map(|t| t.name).collect();
    let extra: Vec<Tool> = module_tools().lock().unwrap().iter().filter(|t| !core.contains(&t.name)).cloned().collect();
    v.extend(extra);
    v
}

/// The core's commands.
pub(crate) fn core_registry() -> Vec<Tool> {
    let none = || obj(json!({}), &[]);
    let t = |name, group, risk, description, params| Tool { screen: false, name, group, description, params, risk };
    use Risk::*;
    vec![
        // ---- modules
        t("modules", "app", Read,
          "Every module of kernway (the features built on its core — HTTP, Markdown… — and modules added later): id, description, tool windows (shown with show_tool_window) and MCP tools. Each module has a `<id>_state` tool with its current state.",
          none()),
        // ---- overview
        t("app_state", "app", Read,
          "Overview of the editor: open folder, tabs, active file and cursor, debugger state (paused location, reason, thread), selected run configuration, running task. Call this first.",
          none()),
        t("screenshot", "app", Read,
          "PNG screenshot of the kernway window, to see exactly what the user sees. A dialog is its own OS window: give `window` (part of its title, e.g. \"New Database Connection\") to see it; app_state lists the open ones.",
          obj(json!({ "window": { "type": "string", "description": "a dialog's title (default: the main window)" } }), &[])).on_screen(),
        t("show_tool_window", "app", Read, "Show a tool window to the user (handy before a screenshot): the core's — project, debug, debug-events (Events), db, usages — or a module's, by the id the `modules` tool lists (run, http, ssh = Remote Hosts, git, terminal, agent…).",
          obj(json!({ "name": { "type": "string", "description": "project, debug, events, database, usages, or a module's tool window id (run, http, ssh, git, agent…)" } }), &["name"])).on_screen(),
        // ---- files & project
        t("open_folder", "files", Edit, "Open a project folder (loads its run configurations and breakpoints) in this window, or with new_window in another kernway window (each window has one project; calls then go to the window whose project holds the caller's folder).",
          obj(json!({ "path": { "type": "string" }, "new_window": { "type": "boolean", "description": "open it in a new kernway window instead of replacing this window's project" } }), &["path"])).on_screen(),
        t("app_focus", "app", Read, "Bring this kernway window to the front.", none()).on_screen(),
        t("open_file", "files", Read, "Open a file in a tab (any size; huge files are memory-mapped) and optionally jump to a 1-based line.",
          obj(json!({ "path": { "type": "string" }, "line": { "type": "integer" } }), &["path"])).on_screen(),
        t("close_file", "files", Edit, "Close a file's tab, as ⌘W does: its unsaved edits are saved first (IntelliJ). all=true closes every tab (a flow cleaning up). Answers with the tabs still open.",
          obj(json!({ "path": { "type": "string" }, "all": { "type": "boolean" } }), &[])).on_screen(),
        t("read_file", "files", Read,
          "Read lines of a file from disk without opening a tab. Works on multi-GB files. Returns numbered lines and the total line count.",
          obj(json!({ "path": { "type": "string" }, "start_line": { "type": "integer", "description": "1-based, default 1" },
                      "line_count": { "type": "integer", "description": "default 200, max 2000" } }), &["path"])),
        t("search_file", "files", Read, "Find occurrences of a text in a file (fast, works on huge files). Returns line, column and the line text.",
          obj(json!({ "path": { "type": "string" }, "query": { "type": "string" }, "case_sensitive": { "type": "boolean" },
                      "max_results": { "type": "integer", "description": "default 50" } }), &["path", "query"])),
        t("find_in_files", "files", Read,
          "Find in Files across the open project (or `path`, a folder): like ripgrep — .gitignore respected, build folders and binary files skipped, open edited files searched as they are in the editor. Returns file, line, column and the line text.",
          obj(json!({ "query": { "type": "string" }, "regex": { "type": "boolean" }, "case_sensitive": { "type": "boolean" }, "words": { "type": "boolean" },
                      "mask": { "type": "string", "description": "file masks, comma separated: *.java, !*Test.java" }, "path": { "type": "string" },
                      "max_results": { "type": "integer", "description": "lines, default 200, max 2000" } }), &["query"])),
        t("replace_in_files", "files", Edit,
          "Replace in Files across the open project (or `path`): every match of `query` (literal, or regex with $1 groups) becomes `with`. Open files change in the editor (undo works), the others on disk with Local History. dry_run=true only counts.",
          obj(json!({ "query": { "type": "string" }, "with": { "type": "string" }, "regex": { "type": "boolean" }, "case_sensitive": { "type": "boolean" }, "words": { "type": "boolean" },
                      "mask": { "type": "string" }, "path": { "type": "string" }, "dry_run": { "type": "boolean" } }), &["query", "with"])),
        t("list_files", "files", Read, "List files of the open project (build/VCS folders skipped), optionally filtered by a substring of the path.",
          obj(json!({ "filter": { "type": "string" }, "max_results": { "type": "integer", "description": "default 500" } }), &[])),
        t("replace_in_file", "files", Edit,
          "Replace an exact piece of text in a file with new text — the safest way to edit (no line numbers). `old` must appear exactly once (include enough surrounding lines), unless all=true. Saved unless save=false.",
          obj(json!({ "path": { "type": "string" }, "old": { "type": "string" }, "new": { "type": "string" },
                      "all": { "type": "boolean" }, "save": { "type": "boolean" } }), &["path", "old", "new"])),
        t("edit_file", "files", Edit,
          "Replace lines start_line..=end_line (1-based) of a file with new text (use end_line = start_line - 1 to insert). The edit is made in the editor (undoable) and saved unless save=false.",
          obj(json!({ "path": { "type": "string" }, "start_line": { "type": "integer" }, "end_line": { "type": "integer" },
                      "text": { "type": "string" }, "save": { "type": "boolean" } }), &["path", "start_line", "end_line", "text"])),
        // ---- project & build
        t("project_info", "build", Read,
          "What the open project is: build tool (maven, gradle, cargo, npm, go, dotnet), modules (path, application or library), frameworks, Docker Compose services.",
          none()),
        // ---- session
        // ---- breakpoints
        // ---- inspection
        // ---- code index (.kernway/index/code.db: offline, every language)
        t("code_search", "code", Read,
          "Ranked search (BM25) over the project's code and docs — ask in words (`where are interval readings limited`), get the best places: path, lines, snippet. Faster than find_in_files when you do not know the exact text. The index updates itself (changed files are read again).",
          obj(json!({ "query": { "type": "string" }, "limit": { "type": "integer", "description": "default 10, max 50" } }), &["query"])),
        t("code_symbols", "code", Read,
          "Declarations (classes, functions, methods…) by name across the project: path, kind, lines. like=true finds names containing the text.",
          obj(json!({ "name": { "type": "string" }, "like": { "type": "boolean" }, "limit": { "type": "integer", "description": "default 30" } }), &["name"])),
        t("code_explore", "code", Read,
          "Everything about a symbol in one call: its source (line-numbered), the places in the code that use it, each with the function it is in (callers; not words in comments and strings — code_search finds those; the first 60, used_by_total says how many there are when more), and the project's symbols it uses (callees). Use it before reading files one by one. Matched by name: a same-named symbol elsewhere can appear (code_navigate is exact).",
          obj(json!({ "name": { "type": "string" }, "max_lines": { "type": "integer", "description": "source lines per symbol, default 120" } }), &["name"])),
        t("code_index_state", "code", Read,
          "The code index: what it holds (files, symbols, or what it is doing), the project, its linked folders (indexed with it: index.also in .kernway/workspace.json), worktrees_not_indexed (the repository's git worktrees inside the project: the same code again, so neither indexed nor searched; open one to work in it), and folders the project's manifests point at that could be linked (path dependencies: Cargo path, npm file:, go.mod replace, Gradle includeBuild, .NET ProjectReference).",
          none()),
        t("code_index_set", "code", Edit,
          "Set the linked folders indexed with the project (paths from the project, like \"../kernway\", or absolute; [] for none), then index now. Personal (workspace.json, not shared).",
          obj(json!({ "linked": { "type": "array", "items": { "type": "string" } } }), &["linked"])),
        t("code_index_dialog", "code", Read,
          "Open the Code Index dialog for the user (what is indexed, linked folders, suggestions, Index now).",
          none()).on_screen(),
        // ---- code navigation (language servers)
        t("code_navigate", "code", Read,
          "Code navigation through the language's server (rust-analyzer, pyright, typescript-language-server, jdtls, csharp-ls, gopls): action = declaration | implementation | usages | callers | callees of the symbol at path:line:column (1-based) — or of the first occurrence of `symbol` in the file. Opens the file in the editor. The first question in a project waits while the server indexes. A missing server is reported (the user is offered to install it).",
          obj(json!({ "path": { "type": "string" }, "action": { "type": "string", "enum": ["declaration", "implementation", "usages", "callers", "callees"] },
                      "line": { "type": "integer" }, "column": { "type": "integer" }, "symbol": { "type": "string" },
                      "timeout_ms": { "type": "integer", "description": "default 120000" } }), &["path", "action"])).on_screen(),
        t("code_problems", "code", Read,
          "Errors and warnings the language server reports for a file (as the editor shows them: wavy underlines, error / warning marks in the gutter). Opens the file in the editor and waits for the server's report of its current text (the first time in a project, while the server indexes). Each problem: line, column, end (1-based), severity (error | warning | info | hint), message.",
          obj(json!({ "path": { "type": "string" }, "timeout_ms": { "type": "integer", "description": "default 60000" } }), &["path"])),
        t("code_fixes", "code", Edit,
          "Quick fixes (Alt+Enter in the editor) the language server offers at path:line:column (1-based; column defaults to the first problem on the line): without `apply`, their titles; with `apply` = one of those titles, it is applied to the file in the editor (unsaved — save with edit_file or the user does). Waits for the server's problems of the file first.",
          obj(json!({ "path": { "type": "string" }, "line": { "type": "integer" }, "column": { "type": "integer" }, "apply": { "type": "string" },
                      "timeout_ms": { "type": "integer", "description": "default 120000" } }), &["path", "line"])),
        // ---- Local History (what kernway itself changed)
        t("reformat_code", "code", Edit,
          "Reformat Code (⌥⌘L) on a file, any language: kernway's own formatter for JSON / XML / SQL, else the language's installed formatter (prettier, ruff / black, gofmt, rustfmt, clang-format, shfmt…), else its language server. Unsaved edits in its tab are formatted. save (default true) writes the file. Returns changed / saved and the status (which formatter, or what to install).",
          obj(json!({ "path": { "type": "string" }, "save": { "type": "boolean" }, "timeout_ms": { "type": "integer", "description": "default 120000" } }), &["path"])),
        t("local_history", "code", Read,
          "Local History of the open project: every time kernway wrote a file — saves and auto-saves, quick fixes, edits by agents (MCP tools and the Agent chat), reverts — newest first, with a label saying why. path = a file or folder (default: the whole project). Kept outside the project (the project's git is not used). Use it to see what you or another agent changed.",
          obj(json!({ "path": { "type": "string" }, "limit": { "type": "integer", "description": "default 50" },
                      "query": { "type": "string", "description": "only entries whose label or request (what the user asked the agent) mentions it, or whose change added / removed a line containing it — e.g. 'discount' to find when the discount was added" },
                      "symbol": { "type": "string", "description": "a function / method / class name (path = its file): its versions over time, each with its text — to find when a feature still looked a certain way" },
                      "show": { "type": "boolean", "description": "also open the Local History tab in the window" } }), &[])),
        t("local_history_diff", "code", Read,
          "The change of one Local History entry (id from local_history) as a unified diff — of one file (path) or every file in it. to_now = true: from that entry to the file as it is now.",
          obj(json!({ "id": { "type": "string" }, "path": { "type": "string" }, "to_now": { "type": "boolean" } }), &["id"])),
        t("local_history_revert", "code", Edit,
          "Put a file back as it was after a Local History entry (id from local_history). The current contents are recorded first, so the revert can itself be undone; an open editor tab is reloaded.",
          obj(json!({ "path": { "type": "string" }, "id": { "type": "string" },
                      "symbol": { "type": "string", "description": "only this function / method / class goes back to that version; the rest of the file stays as it is" } }), &["path", "id"])),
        t("local_history_checkpoint", "code", Read,
          "Start a decision before you change code: every file you then edit with kernway's tools is recorded in it, with `request` (what the user asked for), so the whole change can be found and undone at once later (local_history_undo). Set one per task; it lasts until the next checkpoint. Changes no file.",
          obj(json!({ "label": { "type": "string", "description": "short name, e.g. 'Add discount to order total'" }, "request": { "type": "string", "description": "the user's request, in their words" } }), &["label"])),
        t("local_history_snapshot", "code", Read,
          "Record every file of the project (or of `path`, a folder) as it is now, in one Local History decision: a restore point before a large change — including changes you make by writing files yourself, outside kernway. .gitignore is respected (build output is left out). Returns the decision id for local_history_restore.",
          obj(json!({ "label": { "type": "string", "description": "e.g. 'Before splitting features into modules'" }, "path": { "type": "string" } }), &["label"])),
        t("local_history_restore", "code", Edit,
          "Put the project (or `path`, a folder) back exactly as it was at a Local History entry or decision (typically a snapshot): changed files get their old text, files created since are removed. Recorded as a decision itself, so local_history_undo can take the restore back.",
          obj(json!({ "id": { "type": "string", "description": "a decision id (from local_history_snapshot) or an entry id" }, "path": { "type": "string" } }), &["id"])),
        t("local_history_undo", "code", Edit,
          "Undo a decision (its id from local_history: `decision`) or one entry (`id`) across every file it changed: only that change is taken back — edits made since are kept (three-way merge). If the same lines changed since, nothing is written and the conflicts are listed; force = true writes them with conflict markers. Recorded as a decision itself, so it can be undone too.",
          obj(json!({ "id": { "type": "string", "description": "a decision id, or an entry id" }, "force": { "type": "boolean" } }), &["id"])),
        // ---- code coverage
        // ---- git
        // ---- smart log (probes)
        // ---- console / tasks
    ]
}

pub fn find(name: &str) -> Option<Tool> {
    registry().into_iter().find(|t| t.name == name)
}

/// Tools that were renamed when a feature moved out of the core into a module
/// (a module's tools are named after it): (old name, new name). Calling an old
/// name answers with the new one. docs/MODULES.md lists the same table (a test
/// checks it).
pub const RENAMED: &[(&str, &str)] = &[
    ("sql_tables", "db_sql_tables"),
    ("sql_simulate", "db_simulate"),
    ("sftp_show", "ssh_sftp_show"),
    ("sftp_list", "ssh_sftp_list"),
    ("sftp_open", "ssh_sftp_open"),
    ("sftp_download", "ssh_sftp_download"),
    ("sftp_upload", "ssh_sftp_upload"),
    ("build", "run_build"),
    ("console_output", "run_output"),
    ("wait_for_console", "run_wait"),
    ("stop_task", "run_stop"),
    ("wait_for_stop", "debug_wait"),
    ("breakpoint_set", "debug_breakpoint_set"),
    ("breakpoint_remove", "debug_breakpoint_remove"),
    ("breakpoints_list", "debug_breakpoints"),
    ("breakpoints_clear", "debug_breakpoints_clear"),
    ("stack_trace", "debug_stack"),
    ("select_frame", "debug_frame"),
    ("variables", "debug_variables"),
    ("evaluate", "debug_evaluate"),
    ("dap_request", "debug_dap_request"),
    ("events", "debug_events"),
    ("wait_for_event", "debug_wait_event"),
    ("probes_get", "debug_probes"),
    ("probes_set", "debug_probes_set"),
];

/// Tool windows that were renamed the same way (for `show_tool_window`).
pub const RENAMED_WINDOWS: &[(&str, &str)] = &[("console", "run"), ("events", "debug-events"), ("database", "db")];

/// Why `name` is not a tool: renamed (to what), or unknown.
pub fn unknown(name: &str) -> String {
    match RENAMED.iter().find(|(old, _)| *old == name) {
        Some((_, new)) => format!("`{name}` was renamed to `{new}` (it moved into a module; see the `modules` tool)"),
        None => format!("unknown tool: {name}"),
    }
}

/// One call from the MCP bridge to the window.
pub struct Call {
    pub tool: String,
    pub args: J,
    pub reply: std::sync::mpsc::Sender<Result<J, String>>,
    /// From an agent the person runs in auto mode (the chat's "Agent · auto",
    /// or an MCP server entry with `KERNWAY_AGENT_AUTO=1`): it decides on its
    /// own, so kernway does not ask again before a Run action.
    pub auto: bool,
    /// When the answer comes at the latest ("timed out" is one): set by the
    /// window when the tool waits for something. None: not known.
    pub due: Due,
}

/// See [`Call::due`]; shared by the window and the thread that waits for it.
pub type Due = std::sync::Arc<std::sync::Mutex<Option<std::time::Instant>>>;

/// The longest a call may ask to wait (`timeout_ms`).
pub const LONGEST_WAIT: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Agent processes started by the chat in auto mode (their pids): calls
/// whose bridge is their child are [`Call::auto`].
static AUTO_AGENTS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

pub fn set_auto_agent(pid: u32, on: bool) {
    let mut v = AUTO_AGENTS.lock().unwrap();
    v.retain(|p| *p != pid);
    if on {
        v.push(pid);
    }
}

pub fn is_auto_agent(pids: &[u32]) -> bool {
    let v = AUTO_AGENTS.lock().unwrap();
    pids.iter().any(|p| v.contains(p))
}

#[cfg(test)]
mod auto_agent_tests {
    #[test]
    fn a_bridge_started_by_an_auto_agent_is_auto_until_it_stops() {
        assert!(!super::is_auto_agent(&[4242, 1]));
        super::set_auto_agent(4242, true);
        assert!(super::is_auto_agent(&[4242, 1]), "its parent");
        assert!(super::is_auto_agent(&[77, 4242]), "its grandparent (through a shell)");
        assert!(!super::is_auto_agent(&[77, 1]), "another agent");
        super::set_auto_agent(4242, false);
        assert!(!super::is_auto_agent(&[4242]));
    }
}

/// Where a running window listens: `<config dir>/automation.json`.
pub fn endpoint_file() -> Option<std::path::PathBuf> {
    Some(crate::settings::config_dir()?.join("automation.json"))
}

// ---------------------------------------------------------------- small encoders (no extra crates)

/// Standard base64 (for screenshots in MCP image content).
/// Decode standard base64 (padding optional); `None` on a bad character.
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        acc = (acc << 6) | A.iter().position(|&x| x == c)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renamed tools: the old name is gone, the new one is a tool, it answers
    /// with the new name, and docs/MODULES.md lists every rename.
    #[test]
    fn renamed_windows_are_listed_in_the_docs() {
        let docs = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/MODULES.md")).unwrap();
        for (old, new) in RENAMED_WINDOWS {
            assert!(docs.contains(&format!("| `{old}` (tool window) | `{new}` |")), "docs/MODULES.md: add | `{old}` (tool window) | `{new}` |");
        }
    }

    #[test]
    fn renamed_tools_point_to_their_new_names() {
        crate::modules::register_builtin_tools();
        let docs = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/MODULES.md")).unwrap();
        for (old, new) in RENAMED {
            assert!(find(old).is_none(), "{old} is still a tool");
            assert!(find(new).is_some(), "{new} (was {old}) is not a tool");
            assert!(unknown(old).contains(new));
            assert!(docs.contains(&format!("| `{old}` | `{new}` |")), "docs/MODULES.md: add | `{old}` | `{new}` | to Renamed tools");
        }
    }

    #[test]
    fn tools_that_show_something_are_marked_screen() {
        // Purpose: a tool named for showing a window or a dialog says it acts
        // on the screen (flows take the screen in turn for those). Input:
        // every tool. Expected: each `_show`, `_dialog`, `_window` is marked.
        crate::modules::register_builtin_tools();
        // (`git_show` is git's show: one commit's data, nothing shown.)
        let bad: Vec<&str> = registry().iter().filter(|t| t.name != "git_show" && (t.name.ends_with("_show") || t.name.ends_with("_dialog") || t.name.ends_with("_window")) && !t.screen).map(|t| t.name).collect();
        assert!(bad.is_empty(), "mark these `screen`: {bad:?}");
    }

    #[test]
    fn registry_is_well_formed() {
        crate::modules::register_builtin_tools();
        let r = registry();
        let mut names: Vec<_> = r.iter().map(|t| t.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), r.len(), "unique names");
        for t in &r {
            assert_eq!(t.params["type"], "object", "{}", t.name);
            for req in t.params["required"].as_array().unwrap() {
                assert!(t.params["properties"].get(req.as_str().unwrap()).is_some(), "{}: required {req} not declared", t.name);
            }
            assert!(t.name.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
        assert_eq!(find("run_task").unwrap().risk, Risk::Run);
        // A module's tools are listed too, without an app running (`kernway mcp`).
        assert_eq!(find("http_run").unwrap().risk, Risk::Run);
        assert_eq!(find("http_requests").unwrap().risk, Risk::Read);
    }

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
