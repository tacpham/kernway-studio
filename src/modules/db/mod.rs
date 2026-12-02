//! Databases, as a module: the Database navigator (connections by folder,
//! schemas, tables, packages…), the SQL editor's part of `.sql` / PL/SQL
//! files (connection, Run, results under the query, R/W badges, completion,
//! Go to Declaration / Find Usages, Simulate…), ER diagrams, export /
//! import / backup / restore, entity code generation, and the `db_*` MCP
//! tools.
//!
//! It used to be part of the app shell; it now uses the core only through
//! [`Host`], like every other module. The code keeps its shape: each part is
//! a set of methods on [`Cx`] — the module's state plus the host for the
//! duration of one hook — so `self.db…` is still the database state and
//! `self.host…` is the core.
//!
//! The parts:
//! * [`panel`] — connections, sessions and their replies, the result grid;
//! * [`nav`] — the Database tool window (left), transactions, confirmations;
//! * [`sql_editor`] — a SQL file's toolbar, results, badges, Simulate…;
//! * [`complete`] — completion items from the database catalog;
//! * [`refs`] — Go to Declaration, Find Usages, Call Hierarchy in SQL;
//! * [`diagram`] — ER diagrams (tabs, `.kwdiagram` files);
//! * [`transfer`] — export / import, backup / restore;
//! * [`codegen`] — entity classes from tables;
//! * [`tools`] — the MCP tools.

mod codegen;
mod complete;
mod diagram;
mod nav;
mod panel;
mod refs;
mod sql_editor;
mod tools;
mod transfer;

use crate::chrome::Icon;
use crate::module::{Command, Completion, CompletionAsk, ContextAt, Decor, EditorChrome, Event, Host, Leave, McpReply, McpTool, Module, Side, TabId, ToolWindow};
use eframe::egui;
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const ID: &str = "db";
/// The Database tool window (left).
const WINDOW: &str = "db";
/// What the navigator says while the encrypted settings are locked.
const LOCKED: &str = "this project's settings are encrypted and locked — the user must enter the master password in kernway (File ▸ Unlock project settings)";

/// The module's state.
#[derive(Default)]
pub struct Db {
    db: panel::DbView,
    sql: sql_editor::SqlEdit,
    /// The connection chosen for each SQL file.
    sql_conn: HashMap<PathBuf, String>,
    transfer: transfer::Transfer,
    codegen: Option<codegen::CodegenForm>,
    /// ER diagrams: the module's tabs, and `.kwdiagram` files open in the editor.
    diagrams: HashMap<TabId, Box<diagram::Diagram>>,
    /// MCP calls answered later: token → what they wait for.
    waits: HashMap<u64, tools::Wait>,
    next_token: u64,
}

/// The module's state and the core, for the length of one hook.
struct Cx<'a> {
    db: &'a mut panel::DbView,
    sql: &'a mut sql_editor::SqlEdit,
    sql_conn: &'a mut HashMap<PathBuf, String>,
    transfer: &'a mut transfer::Transfer,
    codegen: &'a mut Option<codegen::CodegenForm>,
    diagrams: &'a mut HashMap<TabId, Box<diagram::Diagram>>,
    waits: &'a mut HashMap<u64, tools::Wait>,
    next_token: &'a mut u64,
    host: &'a mut dyn Host,
}

impl Db {
    fn cx<'a>(&'a mut self, host: &'a mut dyn Host) -> Cx<'a> {
        Cx {
            db: &mut self.db,
            sql: &mut self.sql,
            sql_conn: &mut self.sql_conn,
            transfer: &mut self.transfer,
            codegen: &mut self.codegen,
            diagrams: &mut self.diagrams,
            waits: &mut self.waits,
            next_token: &mut self.next_token,
            host,
        }
    }
}

impl Cx<'_> {
    /// A line in the Run console.
    pub(super) fn host_log(&mut self, s: impl Into<String>) {
        self.host.log(&s.into());
    }

    /// Repaint the window when a reply arrives (from the sessions' threads).
    pub(super) fn notifier(&self) -> impl Fn() + Send + Sync + Clone + 'static {
        let c = self.host.ctx().clone();
        move || c.request_repaint()
    }

    /// Why the connections cannot be read now (the settings are locked).
    pub(super) fn vault_blocked(&self) -> Option<&'static str> {
        matches!(self.host.secrets(), crate::module::Secrets::Locked | crate::module::Secrets::Skipped).then_some(LOCKED)
    }

    /// The active tab, and its file.
    pub(super) fn active(&self) -> Option<TabId> {
        self.host.active_tab()
    }
    pub(super) fn active_path(&self) -> Option<PathBuf> {
        self.host.tab_path(self.active()?)
    }
    /// The active tab's file, text and caret ((line, column), 0-based).
    pub(super) fn active_doc(&self) -> Option<(TabId, PathBuf, String, (usize, usize))> {
        let tab = self.active()?;
        Some((tab, self.host.tab_path(tab)?, self.host.tab_text(tab)?, self.host.tab_caret(tab)?))
    }

    /// Put `text` at the end of a tab (a console's new query) and the caret
    /// on its last line.
    pub(super) fn append_to_tab(&mut self, tab: TabId, text: &str) {
        let Some(old) = self.host.tab_text(tab) else { return };
        let end = end_of(&old);
        if self.host.tab_edit(tab, end, end, text).is_ok() {
            // The query's last line (the text ends with a newline).
            let lines = old.matches('\n').count() + text.matches('\n').count() + 1;
            self.host.set_caret(tab, (lines.saturating_sub(2), 0), None);
        }
    }

    /// The open tab of a file.
    pub(super) fn tab_of(&self, path: &Path) -> Option<TabId> {
        self.host.tabs().into_iter().find(|t| self.host.tab_path(*t).as_deref() == Some(path))
    }

    /// Is tab `tab` a SQL file?
    pub(super) fn is_sql(&self, tab: TabId) -> bool {
        self.host.tab_lang(tab) == Some(crate::highlight::Lang::Sql)
    }

    /// A path from an agent: absolute, or relative to the project.
    pub(super) fn abs(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.host.project_root().map(|r| r.join(p)).unwrap_or_else(|| p.to_path_buf())
        }
    }

    /// A token for an MCP call answered later.
    pub(super) fn token(&mut self) -> u64 {
        *self.next_token += 1;
        *self.next_token
    }
}

/// A (line, column) position of `text` as a byte offset.
pub(super) fn byte_at(text: &str, (line, col): (usize, usize)) -> usize {
    let start: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
    let in_line = text[start.min(text.len())..].lines().next().unwrap_or("");
    (start + in_line.chars().take(col).map(char::len_utf8).sum::<usize>()).min(text.len())
}

/// The position just after the last character of `text`.
pub(super) fn end_of(text: &str) -> (usize, usize) {
    let line = text.matches('\n').count();
    let col = text.rsplit('\n').next().unwrap_or("").chars().count();
    (line, col)
}

impl Module for Db {
    fn id(&self) -> &'static str {
        ID
    }

    fn description(&self) -> &'static str {
        "Databases: the Database navigator, SQL files (run, results, completion, declarations, Simulate), ER diagrams, export / import / backup / restore, entity code"
    }

    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![ToolWindow { id: WINDOW, side: Side::Left, icon: Icon::Database, tip: "Database Navigator — connections by folder, tables, packages…".into(), order: 10 }]
    }

    fn tool_window_opened(&mut self, _id: &str, host: &mut dyn Host) {
        // The Database window with no project starts a quick session (no master password needed).
        if host.project_root().is_none() {
            host.start_quick_session();
        }
        self.cx(host).db_reload(false);
    }

    fn tool_window_ui(&mut self, _id: &str, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.cx(host).db_nav_window(ui);
    }

    fn tab_title(&self, tab: TabId) -> Option<String> {
        self.diagrams.get(&tab).map(|d| d.title.clone())
    }

    fn tab_ui(&mut self, tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> bool {
        if !self.diagrams.contains_key(&tab) {
            return false;
        }
        self.cx(host).er_ui(tab, ui);
        true
    }

    fn tab_closed(&mut self, tab: TabId, _host: &mut dyn Host) {
        self.diagrams.remove(&tab);
    }

    fn editor_chrome(&mut self, tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> Option<EditorChrome> {
        let path = host.tab_path(tab);
        // A saved ER diagram opens as a diagram, not as JSON text.
        if path.as_ref().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("kwdiagram"))) {
            let mut cx = self.cx(host);
            if cx.er_load_file(tab) {
                cx.er_ui(tab, ui);
            }
            return Some(EditorChrome::Instead);
        }
        if host.tab_lang(tab) != Some(crate::highlight::Lang::Sql) {
            return None;
        }
        let mut cx = self.cx(host);
        cx.sql_toolbar(tab, ui);
        ui.separator();
        // Results under the query, in the same tab (DataGrip / DBeaver).
        cx.sql_results_pane(tab, ui);
        Some(EditorChrome::WithEditor)
    }

    fn decorations(&mut self, tab: TabId, host: &mut dyn Host) -> Decor {
        if host.tab_lang(tab) != Some(crate::highlight::Lang::Sql) {
            return Decor::default();
        }
        let (marks, hints, problems) = self.cx(host).sql_decorations(tab);
        Decor { marks, hints, problems, ..Default::default() }
    }

    fn completions(&mut self, tab: TabId, ask: &CompletionAsk, host: &mut dyn Host) -> Option<Completion> {
        if host.tab_lang(tab) != Some(crate::highlight::Lang::Sql) {
            return None;
        }
        Some(self.cx(host).sql_complete(tab, ask))
    }

    fn goto_declaration(&mut self, tab: TabId, host: &mut dyn Host) -> bool {
        if host.tab_lang(tab) != Some(crate::highlight::Lang::Sql) {
            return false;
        }
        self.cx(host).refs_goto_declaration();
        true
    }

    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        match at {
            ContextAt::Editor { tab, .. } if host.tab_lang(*tab) == Some(crate::highlight::Lang::Sql) => self.sql_menu(*tab, host),
            ContextAt::File { path, .. } => self.file_menu(path),
            _ => vec![],
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let mut cx = self.cx(host);
        cx.db_dialogs(ctx);
        cx.sql_simulate_window(ctx);
        cx.db_tx_window(ctx);
        cx.db_confirm_window(ctx);
        cx.transfer_window(ctx);
        cx.codegen_window(ctx);
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.cx(host).poll_db();
    }

    fn on_event(&mut self, event: &Event, host: &mut dyn Host) {
        match event {
            Event::ProjectClosing(_) => {
                // Sessions belong to the project left.
                self.db = Default::default();
                self.sql_conn.clear();
            }
            Event::ProjectOpened(_) => self.cx(host).db_reload(true),
            Event::SecretsChanged => {
                // Locked again: the sessions close; unlocked: the connections are readable.
                if self.cx(host).vault_blocked().is_some() {
                    self.db.rt.clear();
                }
                self.cx(host).db_reload(true);
            }
            Event::Quitting => self.db.rt.clear(),
            _ => {}
        }
    }

    fn may_leave(&mut self, leave: &Leave, host: &mut dyn Host) -> bool {
        let then = match leave {
            Leave::Quit => panel::TxThen::Close,
            Leave::Open(p) => panel::TxThen::Open(p.clone()),
        };
        self.cx(host).db_leave(then)
    }

    fn holds_leave(&self) -> bool {
        !self.db.uncommitted().is_empty()
    }

    fn quick_session_work(&self) -> Vec<String> {
        self.console_sql().map(|_| "the SQL in the database console".to_string()).into_iter().collect()
    }

    fn quick_session_files(&self) -> Vec<(String, String)> {
        self.console_sql().map(|sql| ("queries.sql".to_string(), format!("{sql}\n"))).into_iter().collect()
    }

    fn services(&self) -> Vec<&'static str> {
        vec!["db"]
    }

    fn serve(&mut self, call: &str, a: &J, host: &mut dyn Host) -> Option<Result<J, String>> {
        match call {
            // The SQL dialect of a file (Reformat Code): its connection's database.
            "db.dialect" => {
                let path = PathBuf::from(a["path"].as_str().unwrap_or(""));
                let text = a["text"].as_str().unwrap_or("");
                Some(Ok(json!(crate::module::services::db::dialect_name(self.cx(host).sql_dialect(&path, text)))))
            }
            _ => None,
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        tools::descriptions()
    }

    fn mcp_call(&mut self, tool: &str, args: &J, host: &mut dyn Host) -> Option<McpReply> {
        self.cx(host).mcp_call(tool, args)
    }

    fn mcp_wait(&mut self, token: u64, host: &mut dyn Host) -> Option<Result<J, String>> {
        self.cx(host).mcp_wait(token)
    }

    fn mcp_timeout(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        self.waits.remove(&token);
        None
    }

    fn probe(&mut self, query: &str, args: &J, host: &mut dyn Host) -> Option<J> {
        self.cx(host).probe(query, args)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl Db {
    /// SQL in the console worth keeping (not the "SELECT * FROM " starter).
    fn console_sql(&self) -> Option<String> {
        let sql = self.db.sql.trim();
        (!sql.is_empty() && sql != "SELECT * FROM").then(|| sql.to_string())
    }
}
