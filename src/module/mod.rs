//! kernway's module API: what a module is ([`Module`]) and what the core
//! offers it ([`Host`]).
//!
//! kernway studio is the core — the window, tabs, editor, project, tasks,
//! debugger, Local History, MCP… — and every feature on top of it is a
//! module: the built-in ones (src/modules/) and, later, modules loaded at
//! run time. A module never reaches into the app's state: it keeps its own
//! state and asks the core through `Host`, and the core calls it through the
//! hooks below. Every hook has a default that does nothing, so a module
//! implements only what it contributes.
//!
//! The traits are object safe (`dyn Host`, `Box<dyn Module>`), no generics
//! or closures cross them — the shape native modules loaded from a dynamic
//! library will need.
//!
//! # The module standard
//!
//! Every module — built in or added — must meet it;
//! [`conformance`] checks it (the tests run it on every built-in module, and
//! a module loaded at run time that fails it is refused):
//!
//! 1. **Identity** — `id` is unique, lowercase `a-z 0-9 -`; `description`
//!    says in one line what the module does.
//! 2. **Agents can reach it through MCP** — a module is never UI-only:
//!    * it has a `<id>_state` tool (risk Read) that returns its current
//!      state as a JSON object, whatever the app shows (no project, nothing
//!      open…): an agent can always see what the module holds;
//!    * every action a person can take in its UI has a tool too;
//!    * its tools are named `<id>_…` (`-` written `_`), each with a
//!      description, an object JSON schema for its arguments and the right
//!      risk (Read / Edit / Run: Run and Edit ask the person first).
//! 3. **Its tool windows** are named after it (`<id>` or `<id>-…`) and can be
//!    shown by agents (`show_tool_window`).
//! 4. **It only uses the core through `Host`** — never another module's
//!    state; what it needs and the core lacks is added to `Host` for everyone.
//!    Another module's work is reached through that module's *services*
//!    ([`Host::call`], [`Host::open_channel`]) and *extension points*
//!    ([`Host::contributions`]) — JSON in and out, and the provider listed in
//!    [`Module::requires`].
//! 5. **Its commands run its tools** — a menu item, shortcut, Find Action
//!    entry or right-click item calls one of its MCP tools ([`Command`]),
//!    and its shortcuts clash with no one's.
//! 6. **kernway works without it** — the core is a whole editor on its own,
//!    and every other module still works when one is left out (modules it
//!    needs are listed in [`Module::requires`]).

pub mod services;
pub mod sign;

pub use crate::automation::{Risk, Tool as McpTool};
/// The navigator tree the left tool windows share (folders, hover buttons,
/// right-click menus, drag and drop, the "name?" and "sure?" dialogs), so a
/// module's navigator looks and behaves like the core's.
pub(crate) use crate::nav_tree;
/// The right-click menu rows the core draws (so a module's menus look the same).
pub(crate) use crate::menu_items;
/// How a shortcut is written in menus and tooltips ("⇧⌘K", "Ctrl+Shift+K").
pub use crate::chrome::shortcut_text as key_text;
pub use crate::chrome::Icon;
pub use crate::editor::{Annotation, BpLook, Hint, Mark, Problem, Severity};
pub use crate::icons::Glyph;
use crate::highlight::Lang;
use eframe::egui;
use serde_json::Value as J;
use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Where the window's GPU is kept (`ctx.data`, an
/// `eframe::egui_wgpu::RenderState`), for a module that draws its own
/// pictures on it; absent when the window draws without wgpu.
pub const WGPU_ID: &str = "kernway.wgpu";

/// The window's GPU, when it has one.
pub fn wgpu(ctx: &egui::Context) -> Option<eframe::egui_wgpu::RenderState> {
    ctx.data(|d| d.get_temp(egui::Id::unique(WGPU_ID)))
}

/// A tab, for as long as it is open (unlike its position, which changes
/// when tabs before it close).
pub type TabId = u64;

/// A new, never used tab id.
pub fn new_tab_id() -> TabId {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// What the core offers modules: every capability below. A module gets
/// `&mut dyn Host`; a helper that needs only part of it can take the smaller
/// trait (`&dyn TabsHost`), which keeps what it depends on visible and makes
/// it easy to test with a small fake.
pub trait Host: UiHost + TabsHost + WorkspaceHost + HistoryHost + SecretsHost + BusHost {}
impl<T: UiHost + TabsHost + WorkspaceHost + HistoryHost + SecretsHost + BusHost + ?Sized> Host for T {}

/// The window: the UI context, status bar, Run console log, tool windows, the
/// shell's file dialogs and the keyboard.
pub trait UiHost {
    /// The UI context (repaints, ids, data).
    fn ctx(&self) -> &egui::Context;
    /// A dialog only the person may answer is open (the core's approval of
    /// an agent's action, a module's [`Module::person_only`]): its title.
    /// Whoever drives the UI for someone else must wait for the person.
    fn person_only_dialog(&self) -> Option<String>;
    /// Automation mode (the person's choice) answers "Allow agent action?":
    /// the action waiting first runs, this once — nothing is kept, so the
    /// next one asks again once Automation mode is off. Only the person's own
    /// click on Allow keeps the permission for the project. Answers the tool
    /// that ran (None: nothing was waiting).
    fn allow_agent_action_once(&mut self) -> Option<String> {
        None
    }
    /// The status bar's message.
    fn set_status(&mut self, text: &str);
    /// Show a tool window (a module's, by its id, or a core one: "project", "debug"…).
    fn show_tool_window(&mut self, id: &str);
    /// Is this tool window open?
    fn tool_window_open(&self, id: &str) -> bool;
    /// Close a module's tool window (its stripe icon stays).
    fn hide_tool_window(&mut self, id: &str);
    /// The shell's file dialogs (New File / Rename / Delete), with Local History.
    fn file_dialog(&mut self, op: FileDialog);
    /// A line in the Run console (kernway's own log: "[http] saved to …").
    fn log(&mut self, line: &str);
    /// A widget of the module has the keyboard this frame (a terminal): the
    /// core leaves it the Ctrl keys it would take (⌃D Debug; on Windows /
    /// Linux every Ctrl shortcut).
    fn claim_keyboard(&mut self);
    /// The editor's font size (View ▸ zoom): text a module draws like code uses it.
    fn editor_font_size(&self) -> f32;
}

/// The editor area: tabs, their text, caret and selection, opening files,
/// and the problems shown in them.
pub trait TabsHost {
    /// The tab shown in the editor area.
    fn active_tab(&self) -> Option<TabId>;
    /// The open tabs, in the order of the tab strip.
    fn tabs(&self) -> Vec<TabId>;
    /// A tab's file (None: not a file, or the tab is closed).
    fn tab_path(&self, tab: TabId) -> Option<PathBuf>;
    fn tab_lang(&self, tab: TabId) -> Option<Lang>;
    /// Grows with every edit of the tab's text (to cache what is derived from it).
    fn tab_version(&self, tab: TabId) -> Option<u64>;
    /// The tab's text (None: not a text tab).
    fn tab_text(&self, tab: TabId) -> Option<String>;
    /// The caret: (line, column), 0-based.
    fn tab_caret(&self, tab: TabId) -> Option<(usize, usize)>;
    /// Open a file in a tab (or show the one it is in).
    fn open_file(&mut self, path: &Path) -> Option<TabId>;
    /// Open a file with the caret on a line (0-based), the editor focused.
    fn open_file_at(&mut self, path: &Path, line: usize) -> Option<TabId>;
    /// Show a tab.
    fn focus_tab(&mut self, tab: TabId);
    /// A new tab drawn by module `owner` ([`Module::tab_ui`]), shown.
    fn open_module_tab(&mut self, owner: &'static str) -> TabId;
    /// A tab for the file at `path` drawn by module `owner` — a file it
    /// shows itself ([`Module::opens_file`]) — shown; the file's tab if it is
    /// open already. For a module opening such a file from its own hook (an
    /// MCP call): [`open_file`](Host::open_file) cannot ask a module that is
    /// busy. [`Module::file_tab_opened`] is not called: the module knows.
    fn open_file_tab(&mut self, path: &Path, owner: &'static str) -> TabId;
    /// The first open tab of module `owner`.
    fn module_tab(&self, owner: &'static str) -> Option<TabId>;
    /// A file's text as the user sees it: its open tab's (unsaved edits
    /// included), otherwise what is on disk; None = neither.
    fn file_text(&self, path: &Path) -> Option<String>;
    /// A file's problems, as a module found them (replacing what it said
    /// before): wavy underlines, gutter signs, the counter and `code_problems`,
    /// like a language server's.
    fn set_problems(&mut self, path: &Path, problems: Vec<Problem>);
    /// Put the caret of a text tab at (line, column), 0-based, with the
    /// selection running from `anchor` when given; the line is scrolled to the
    /// middle and the editor takes the keyboard.
    fn set_caret(&mut self, tab: TabId, caret: (usize, usize), anchor: Option<(usize, usize)>);
    /// Replace the text of a tab from `from` to `to` ((line, column),
    /// 0-based, in characters; equal = insert) with `text`, as an edit the
    /// person can undo. `Err` when it is not a text tab or is read-only.
    fn tab_edit(&mut self, tab: TabId, from: (usize, usize), to: (usize, usize), text: &str) -> Result<(), String>;
    /// The first line (0-based) of the method / function around `line` in
    /// tab `tab`, from the file's Structure; `None` when it has none there.
    fn enclosing_function(&mut self, tab: TabId, line: usize) -> Option<usize>;
    /// The selection of a tab: (start, end) as (line, column), 0-based, in
    /// characters; `None` when nothing is selected.
    fn tab_selection(&self, tab: TabId) -> Option<((usize, usize), (usize, usize))>;
    /// The selected lines of a tab (0-based, inclusive; a selection ending at
    /// a line's start leaves that line out), or the caret's line.
    fn tab_lines(&self, tab: TabId) -> Option<(usize, usize)>;
    /// Does the tab have edits not saved yet?
    fn tab_dirty(&self, tab: TabId) -> Option<bool>;
    /// Does the tab's editor have the keyboard (its keys are for it: ⌘↩ runs
    /// a SQL statement only while the person types in the query)?
    fn tab_focused(&self, tab: TabId) -> bool;
}

/// The open project: its folder, quick sessions, and writing / saving /
/// reloading its files the way kernway does.
pub trait WorkspaceHost {
    /// The open project's folder.
    fn project_root(&self) -> Option<PathBuf>;
    /// Open a project folder (the current one is left as the user would leave it).
    fn open_folder(&mut self, path: &Path);
    /// Open a project folder in a window of its own.
    fn open_in_new_window(&mut self, path: &Path);
    /// No project open: start a quick session (a scratch folder), as the
    /// Database and HTTP windows do when opened without one.
    fn start_quick_session(&mut self);
    /// Is the open folder a quick session's scratch folder (not a project)?
    fn in_quick_session(&self) -> bool;
    /// Move a file or folder into `to_dir` (open tabs follow).
    fn move_path(&mut self, path: &Path, to_dir: &Path) -> Result<(), String>;
    /// Write a file as kernway does: its open tab saved first and reloaded
    /// after, both versions kept in Local History with `why`.
    fn write_file(&mut self, path: &Path, text: &str, why: &str) -> Result<(), String>;
    /// Save the open tabs of these files that have unsaved edits (Local
    /// History records them with `why`), before a module reads them from disk.
    fn save_open_files(&mut self, paths: &[PathBuf], why: &str);
    /// Save every open tab with unsaved edits (Local History records them with `why`).
    fn save_all(&mut self, why: &str);
    /// Files were changed on disk by the module (git checkout, pull, stash…):
    /// open tabs whose file changed are reloaded.
    fn reload_open_files(&mut self);
    /// Go on leaving the project after a module asked the person first
    /// ([`Module::may_leave`] said `false`, and the person said yes).
    fn continue_leaving(&mut self, leave: Leave);
}

/// Local History: restore points, its window, agents' turns.
pub trait HistoryHost {
    /// A Local History restore point: these files as they are now, labelled
    /// `label` (one decision, undone as a whole) — before an action rewrites them.
    fn history_checkpoint(&mut self, files: &[PathBuf], label: &str);
    /// The Local History window for a file or folder.
    fn show_local_history(&mut self, path: &Path);
    /// An agent's turn for Local History: its edits are recorded as one
    /// decision (undone as a whole), labelled with the person's request.
    fn history_agent(&mut self, step: AgentStep<'_>);
}

/// The project's encrypted settings (`.kernway/secrets.json`).
pub trait SecretsHost {
    /// The project's encrypted settings (`.kernway/secrets.json`): the
    /// database connections, SSH hosts… the core keeps for every module.
    fn secrets(&self) -> Secrets;
    /// What the core needs the person to do about them, once (a locked
    /// project was opened → unlock; a secret is being saved without a
    /// master password → set one). The vault module asks and answers it.
    fn secrets_wanted(&mut self) -> Option<SecretsAsk>;
    /// Unlock, set, change, lock… the master password: `Ok` = what happened
    /// (one line), `Err` = why not ("Wrong master password — try again.").
    /// Only the person types a password: no MCP tool passes one.
    fn secrets_do(&mut self, op: SecretsOp<'_>) -> Result<String, String>;
    /// This computer remembers the project's master password (its key, in
    /// the OS's secret store): the project opens unlocked.
    fn secrets_remembered(&self) -> bool;
    /// A value of the encrypted settings (`"ssh_hosts"`…); `None` while they
    /// are locked or have no such key.
    fn secret_get(&self, key: &str) -> Option<J>;
    /// Store a value in the encrypted settings and save them. Without a
    /// master password yet the person is asked to set one (`Err` until then,
    /// the value is saved after that); locked → `Err` (why).
    fn secret_put(&mut self, key: &str, value: J) -> Result<(), String>;
}

/// Between modules: services, extension points, channels.
pub trait BusHost {
    /// Call another module's service: `call` = `"<service>.<method>"`
    /// (`"run.task"`), answered by the module that [provides](Module::services)
    /// the service ([`Module::serve`]). `Err` when no loaded module provides it
    /// (or it refused). A module cannot call itself.
    fn call(&mut self, call: &str, args: J) -> Result<J, String>;
    /// What the loaded modules contribute to extension point `point`
    /// ([`Module::contributes`]): (the contributing module's id, its data).
    fn contributions(&self, point: &str) -> Vec<(String, J)>;
    /// Open a message channel to module `module` (a debug adapter's protocol,
    /// a stream…): [`Module::open_channel`] answers it.
    fn open_channel(&mut self, module: &str, name: &str, args: J) -> Result<Channel, String>;
}

/// A step of an agent's turn ([`Host::history_agent`]).
#[derive(Debug)]
pub enum AgentStep<'a> {
    /// The person sent a request: a decision starts.
    TurnStart { request: Option<String> },
    /// A file's contents just before the agent writes it (agents writing
    /// through kernway report them).
    FileBefore { path: &'a Path, content: Vec<u8> },
    /// The agent calls a tool (name, input): files it edits are saved first.
    /// `read_disk`: read them now (the agent writes them on its own).
    Tool { agent: &'a str, id: &'a str, name: &'a str, input: &'a J, read_disk: bool },
    /// The tool call ended (`failed`: its edits did not happen).
    ToolDone { id: &'a str, failed: bool },
    /// The turn is over.
    TurnEnd,
}

/// A click in the editor's gutter ([`Module::gutter_event`]); lines 0-based.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GutterEvent {
    /// A click: toggle a breakpoint.
    Toggle(usize),
    /// Alt+click / middle-click on a breakpoint: enable or disable it.
    ToggleEnabled(usize),
    /// A right-click: edit (or create) the breakpoint, at this point on the screen.
    Edit { line: usize, at: egui::Pos2 },
}

/// A two-way message channel between modules ([`Host::open_channel`]): JSON
/// messages each way, from any thread.
#[derive(Debug)]
pub struct Channel {
    /// To the other side.
    pub send: std::sync::mpsc::Sender<J>,
    /// From the other side; `Closed` (why) ends it.
    pub recv: std::sync::mpsc::Receiver<ChannelMsg>,
}

/// What comes through a [`Channel`].
#[derive(Clone, Debug, PartialEq)]
pub enum ChannelMsg {
    Message(J),
    Closed(Option<String>),
}

/// Something a module adds to another module's extension point
/// ([`Module::contributes`]): `data` is what that point asks for (a debug
/// adapter: its type and label…).
#[derive(Clone, Debug, PartialEq)]
pub struct Contribution {
    /// `"<owner id>.<point>"` (`"run-debug.adapters"`).
    pub point: &'static str,
    pub data: J,
}

/// Where the project's encrypted settings are ([`Host::secrets`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Secrets {
    /// No project open.
    NoProject,
    /// The project has no encrypted settings (no master password yet).
    None,
    /// `secrets.json` exists and has not been unlocked.
    Locked,
    /// Opened without the master password: the settings are unavailable.
    Skipped,
    Unlocked,
}

/// What the core asks the person for ([`Host::secrets_wanted`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecretsAsk {
    Unlock,
    SetPassword,
}

/// Something done to the encrypted settings ([`Host::secrets_do`]).
#[derive(Debug)]
pub enum SecretsOp<'a> {
    Unlock(&'a str),
    /// The first master password: the settings waiting to be saved are
    /// saved (a quick session being saved is re-keyed and copied).
    SetPassword(&'a str),
    ChangePassword(&'a str),
    /// Lock them again (connections close).
    Lock,
    /// Keep working without them (the unlock question was declined).
    OpenWithout,
    /// The person declined to set a master password: what waited is dropped.
    CancelSet,
    /// Remember the unlocked key on this computer (`true`), or forget it:
    /// the project then opens unlocked ([`crate::vault::remember`]).
    Remember(bool),
}

/// The shell's file dialogs a module can ask for.
#[derive(Clone, Debug, PartialEq)]
pub enum FileDialog {
    NewFile { dir: PathBuf, name: String },
    Rename { path: PathBuf },
    Delete { path: PathBuf },
}

/// Where a tool window lives. One window is open per side at a time (as in
/// IntelliJ): opening one closes the side's other window, core or module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// An icon at the top of the left stripe; its panel left of the editor
    /// (navigators: Project, Database, HTTP…).
    Left,
    /// An icon at the bottom of the left stripe; its panel under the editor
    /// (what runs alongside: Run, Debug, Git…).
    Bottom,
    /// An icon on the right stripe; its panel right of the editor (Agent…).
    Right,
}

/// A tool window a module adds: an icon on a stripe and the panel it opens.
#[derive(Clone, Debug)]
pub struct ToolWindow {
    /// Unique among all tool windows ("http").
    pub id: &'static str,
    pub side: Side,
    pub icon: Icon,
    pub tip: String,
    /// Position on its stripe (the core's: Project 0, Database 10, HTTP 20,
    /// Remote Hosts 30, Commit 40).
    pub order: i32,
}

/// A module's answer to an MCP tool call.
pub enum McpReply {
    Done(Result<J, String>),
    /// The answer comes later: [`Module::mcp_wait`] is asked with `token`
    /// until it has one, or `timeout` passes.
    Later { token: u64, timeout: std::time::Duration },
}

/// What a module does with an editor tab it takes ([`Module::editor_chrome`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorChrome {
    /// It added its part (a toolbar, a side pane…): the text editor is drawn in what is left.
    WithEditor,
    /// It drew the whole tab: no text editor (a preview only).
    Instead,
}

/// A menu of the menu bar a [`Command`] can be listed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    File,
    View,
    Code,
    Navigate,
    Run,
    /// The modules' shared menu (kernway has none of its own items there).
    Tools,
    /// A menu of the module's own, after Tools ("Docker"). Modules naming the
    /// same menu share it; it may not be one of kernway's menus.
    Own(&'static str),
    /// The welcome screen (nothing open): a row with its shortcut ("Start Debugging").
    Welcome,
}

/// kernway's own menus: a module's [`Menu::Own`] may not take these names.
pub const CORE_MENUS: &[&str] = &["File", "Edit", "View", "Code", "Navigate", "Run", "Tools", "Help"];

/// Something a person can do with a module from a menu, a shortcut, Find
/// Action or a right-click menu. A command **is** one of the module's MCP
/// tools: running it calls that tool with `args`, exactly as an agent would,
/// so whatever a person can do, an agent can do too (the module standard).
#[derive(Clone, Debug)]
pub struct Command {
    /// The module's MCP tool it runs ("markdown_set_view").
    pub tool: &'static str,
    /// The tool's arguments.
    pub args: J,
    /// "Show Preview" (Find Action lists it as "<label>").
    pub label: String,
    pub icon: Option<Icon>,
    /// Its shortcut: it must not be one of the core's or another module's.
    pub keys: Option<(egui::Modifiers, egui::Key)>,
    /// Where it is listed in the menu bar (None: Find Action and keys only).
    pub menu: Option<Menu>,
    /// A submenu it is listed under, in a menu or a right-click menu
    /// ("Run with" ▸ …): the commands naming it are grouped there.
    pub submenu: Option<&'static str>,
    /// Can it run now? Off: greyed in menus and on the toolbar, and its
    /// shortcut is left to others (F8 when nothing is being debugged).
    pub enabled: bool,
}

impl Command {
    /// A command running `tool` with `args`, listed in Find Action.
    pub fn new(tool: &'static str, args: J, label: impl Into<String>) -> Self {
        Command { tool, args, label: label.into(), icon: None, keys: None, menu: None, submenu: None, enabled: true }
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn keys(mut self, m: egui::Modifiers, k: egui::Key) -> Self {
        self.keys = Some((m, k));
        self
    }
    pub fn menu(mut self, menu: Menu) -> Self {
        self.menu = Some(menu);
        self
    }
    pub fn submenu(mut self, name: &'static str) -> Self {
        self.submenu = Some(name);
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
}

/// Something a module shows in the status bar, right side ([`Module::status_items`]):
/// a short text (a branch, a container count…), clicking it runs `command`.
#[derive(Clone, Debug)]
pub struct StatusItem {
    pub text: String,
    pub icon: Option<Icon>,
    pub tip: String,
    pub command: Option<Command>,
}

/// Where a right-click menu was opened ([`Module::context_menu`]).
#[derive(Clone, Debug, PartialEq)]
pub enum ContextAt {
    /// A file or folder in the Project tree.
    File { path: PathBuf, is_dir: bool },
    /// A tab's title.
    Tab(TabId),
    /// The text of an editor tab, at the caret (line, column: 0-based).
    Editor { tab: TabId, line: usize, col: usize },
}

/// What a module adds to an editor tab ([`Module::decorations`]): drawn with
/// the core's own (problems, hints, gutter badges) so they look the same.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decor {
    /// Wavy underlines, gutter signs and scrollbar marks.
    pub problems: Vec<Problem>,
    /// Faint notes after the end of a line.
    pub hints: Vec<Hint>,
    /// Gutter badges with a tooltip.
    pub marks: Vec<Mark>,
    /// A thin coloured stripe right of the line numbers (changed lines,
    /// coverage…): (0-based line, colour, tooltip).
    pub stripes: Vec<(usize, egui::Color32, String)>,
    /// Marks on the scrollbar's edge (0-based line, colour): where to look.
    pub scroll_marks: Vec<(usize, egui::Color32)>,
    /// A column left of the line numbers, one entry per line (git blame…);
    /// a click on it calls [`Module::annotation_clicked`].
    pub annotations: Vec<Annotation>,
    /// Breakpoints in the gutter (red dots, IntelliJ's looks); clicks in the
    /// gutter come back as [`Module::gutter_event`].
    pub breakpoints: Vec<BpLook>,
    /// The line the program is stopped at (highlighted, an arrow in the gutter).
    pub exec_line: Option<usize>,
}

impl Decor {
    pub fn is_empty(&self) -> bool {
        self.problems.is_empty() && self.hints.is_empty() && self.marks.is_empty() && self.stripes.is_empty() && self.scroll_marks.is_empty() && self.annotations.is_empty() && self.breakpoints.is_empty() && self.exec_line.is_none()
    }
}

/// What happened in the core that modules hear about ([`Module::on_event`]),
/// at the next frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// A project was opened (after the modules got their state back).
    ProjectOpened(PathBuf),
    /// The project is being left (another one opens, or kernway quits).
    ProjectClosing(PathBuf),
    /// A file was saved (by the person, auto-save or `Host::write_file`).
    FileSaved(PathBuf),
    /// A file or folder was renamed or moved.
    FileMoved { from: PathBuf, to: PathBuf },
    /// A file or folder was deleted.
    FileDeleted(PathBuf),
    /// Another tab is shown in the editor area.
    TabActivated(TabId),
    /// kernway quits (after `ProjectClosing`): stop what runs in the background.
    Quitting,
    /// The project's encrypted settings changed state: unlocked, a master
    /// password set, or locked again — read what is kept there again.
    SecretsChanged,
}

/// Why the project is being left ([`Module::may_leave`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Leave {
    /// kernway closes (the window's close button, Cmd+Q, Quit, Dock ▸ Quit).
    Quit,
    /// Another folder opens in its place.
    Open(PathBuf),
}

/// When the completion list is asked of a module ([`Module::completions`]).
#[derive(Clone, Debug, PartialEq)]
pub struct CompletionAsk {
    /// The caret: (line, column), 0-based.
    pub caret: (usize, usize),
    /// Asked by the person (Ctrl+Space / ⌥Esc), not by typing.
    pub explicit: bool,
    /// The tab's text changed since the last frame.
    pub typed: bool,
    /// The list is open: (line, column where its word starts), and whether
    /// it was asked explicitly.
    pub open: Option<((usize, usize), bool)>,
    /// The open list is waiting for items still loading.
    pub waiting: bool,
}

/// One entry of the completion list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompletionItem {
    pub label: String,
    /// What replaces the word (usually the label, in the case being typed).
    pub insert: String,
    /// "table", "column", "keyword", "method"…: its icon or letter.
    pub kind: &'static str,
    /// Shown dimmed after the label (a type, where it comes from).
    pub detail: String,
}

/// A module's answer to [`Module::completions`].
#[derive(Clone, Debug, PartialEq)]
pub enum Completion {
    /// Nothing to show: close the list.
    Close,
    /// Leave the list as it is (nothing changed that matters).
    Keep,
    /// Show these items for the word starting at column `start` of the caret's line.
    Show {
        start: usize,
        items: Vec<CompletionItem>,
        /// Items are still loading ("columns of ORDERS"): a spinner while the list is empty.
        waiting: Option<String>,
        /// Keep it open with a short prefix (asked explicitly).
        explicit: bool,
    },
}

/// A feature of kernway studio.
///
/// Every hook has a do-nothing default, so a module writes only the ones it
/// uses (the egui `App` style, not one trait per capability: a module would
/// otherwise need an empty `impl` per facet, and the host could not lend it
/// out as one `&mut dyn Module`). The hooks are grouped below by where they
/// show up: identity, the shell, editor tabs, lifecycle, the service bus,
/// agents.
pub trait Module: Any {
    // ---- Identity ----
    // Who it is and what it needs; signed with its code.

    /// A stable name: "markdown", "http"… (state is saved under it).
    fn id(&self) -> &'static str;

    /// What it does, in one line (listed to agents by the `modules` tool).
    fn description(&self) -> &'static str;

    /// Its version ("1.0.0"): part of what its author signs.
    fn version(&self) -> &'static str {
        "1.0.0"
    }

    /// Where a built-in module's code is: `src/modules/<source>.rs` or
    /// `<source>/` (its signature covers those files). Several modules may
    /// share one source (the data formats).
    fn source(&self) -> &'static str {
        self.id()
    }

    /// Other modules it needs (their ids): without them it is not loaded,
    /// and says why. A module that only works *better* with another one
    /// does not list it — it asks `Host` and does without.
    fn requires(&self) -> Vec<&'static str> {
        vec![]
    }

    // ---- The shell ----
    // What it adds to kernway's window: commands, toolbar, status bar,
    // menus, Project-tree marks, tool windows and dialogs.

    /// Its commands: menus, shortcuts, Find Action (each runs one of its tools).
    fn commands(&self) -> Vec<Command> {
        vec![]
    }

    /// Its buttons on the main toolbar (top, beside Search): each has an icon,
    /// its label is the tooltip.
    fn toolbar(&self) -> Vec<Command> {
        vec![]
    }

    /// Widgets of its own on the main toolbar, after its [`toolbar`](Module::toolbar)
    /// buttons (a run configuration picker…); drawn right to left.
    fn toolbar_ui(&mut self, _ui: &mut egui::Ui, _host: &mut dyn Host) {}

    /// What it shows in the status bar (bottom), asked every frame.
    fn status_items(&self, _host: &dyn Host) -> Vec<StatusItem> {
        vec![]
    }

    /// Items it adds to a right-click menu (each runs one of its tools; their
    /// `keys` and `menu` are ignored there).
    fn context_menu(&self, _at: &ContextAt, _host: &dyn Host) -> Vec<Command> {
        vec![]
    }

    /// Red marks on the Project tree: a file or folder and why ("Cannot debug
    /// 'App': …"); the name turns red with a warning sign, the reason is its tooltip.
    fn tree_marks(&self, _host: &dyn Host) -> Vec<(PathBuf, String)> {
        vec![]
    }

    /// Its tool windows (stripe icons and panels).
    fn tool_windows(&self) -> Vec<ToolWindow> {
        vec![]
    }

    /// Draw tool window `id` (only while it is open).
    fn tool_window_ui(&mut self, _id: &str, _ui: &mut egui::Ui, _host: &mut dyn Host) {}

    /// Buttons in tool window `id`'s title bar, right-aligned left of Hide
    /// (drawn right to left): its own actions sit in the one header row.
    fn tool_window_actions(&mut self, _id: &str, _ui: &mut egui::Ui, _host: &mut dyn Host) {}

    /// Tool window `id` was just opened (by its icon, a menu or an agent).
    fn tool_window_opened(&mut self, _id: &str, _host: &mut dyn Host) {}

    /// Every frame: its dialogs and popups.
    fn dialogs(&mut self, _ctx: &egui::Context, _host: &mut dyn Host) {}

    /// The title of a dialog of this module that only the person may answer
    /// (a master password…), while it is open. Input that does not come from
    /// the person — an agent driving the UI — is refused meanwhile.
    fn person_only(&self) -> Option<String> {
        None
    }

    // ---- Editor tabs ----
    // Tabs it owns, and what it adds to the editor of any tab: chrome,
    // decorations, the gutter, completion, Go to Declaration.

    /// The title of a tab it owns ([`Host::open_module_tab`]).
    fn tab_title(&self, _tab: TabId) -> Option<String> {
        None
    }

    /// Files it shows itself instead of the text editor (an executable, an
    /// image…), recognised by their first bytes (`head`, up to 4 KiB) —
    /// the name alone cannot tell (an executable often has no extension).
    /// `true`: opening the file makes a tab it owns, whose path is the file's,
    /// and [`file_tab_opened`](Module::file_tab_opened) tells it which.
    fn opens_file(&self, _path: &Path, _head: &[u8]) -> bool {
        false
    }

    /// A tab for `path`, a file it said it opens, was just made.
    fn file_tab_opened(&mut self, _tab: TabId, _path: &Path, _host: &mut dyn Host) {}

    /// Draw a tab it owns; `false` = not its tab.
    fn tab_ui(&mut self, _tab: TabId, _ui: &mut egui::Ui, _host: &mut dyn Host) -> bool {
        false
    }

    /// The tab uses keys itself — plain function keys (a file commander's
    /// F3–F8), zoom (⌘+ / ⌘- / ⌘0 on an ER diagram): while it is active the
    /// core leaves them (Find Next, the step keys, the font size). Asked for
    /// the module's own tabs and for files it draws instead of the editor.
    fn tab_takes_keys(&self, _tab: TabId) -> bool {
        false
    }

    /// A tab it owns was closed.
    fn tab_closed(&mut self, _tab: TabId, _host: &mut dyn Host) {}

    /// Before the text editor of `tab` is drawn: a module that handles this
    /// kind of file adds its part to `ui` and says so; `None` = not its file.
    /// The first module that answers takes the tab.
    fn editor_chrome(&mut self, _tab: TabId, _ui: &mut egui::Ui, _host: &mut dyn Host) -> Option<EditorChrome> {
        None
    }

    /// What it draws on an editor tab, asked every frame the tab is shown
    /// (cache by `Host::tab_version`).
    fn decorations(&mut self, _tab: TabId, _host: &mut dyn Host) -> Decor {
        Decor::default()
    }

    /// The person clicked line `line` (0-based) of the annotation column this
    /// module gave tab `tab` ([`Decor::annotations`]).
    fn annotation_clicked(&mut self, _tab: TabId, _line: usize, _host: &mut dyn Host) {}

    /// A click in the gutter of tab `tab` (every module hears it; the one
    /// drawing breakpoints there acts).
    fn gutter_event(&mut self, _tab: TabId, _event: GutterEvent, _host: &mut dyn Host) {}

    /// The completion list for a text tab it serves (SQL files: the
    /// database's names). `None`: not its tab — another module or the
    /// language server answers. The core draws the list and inserts the choice.
    fn completions(&mut self, _tab: TabId, _ask: &CompletionAsk, _host: &mut dyn Host) -> Option<Completion> {
        None
    }

    /// Go to Declaration (⌘B, Ctrl+click) in a tab it serves: `true` = it
    /// took it (found or said why not); `false` = the language server's turn.
    fn goto_declaration(&mut self, _tab: TabId, _host: &mut dyn Host) -> bool {
        false
    }

    // ---- Lifecycle ----
    // Events, background work, saved state, and leaving the project.

    /// Something happened in the core (see [`Event`]).
    fn on_event(&mut self, _event: &Event, _host: &mut dyn Host) {}

    /// Every frame, shown or not: background results.
    fn poll(&mut self, _host: &mut dyn Host) {}

    /// What to keep for the project at `project` (in its .kernway/workspace.json,
    /// under the module's id). `project` is the one being saved — it may no
    /// longer be the open one (a project switch saves the one left).
    fn save_state(&self, _project: &Path) -> Option<J> {
        None
    }

    /// The project at `project` was opened: what `save_state` kept for it.
    fn restore_state(&mut self, _state: &J, _project: &Path, _host: &mut dyn Host) {}

    /// The project is about to be left. `true`: go ahead. `false`: the
    /// module asks the person first (uncommitted database changes…) and
    /// calls [`WorkspaceHost::continue_leaving`] once they agree; if they
    /// do not, nothing happens and the project stays open.
    fn may_leave(&mut self, _leave: &Leave, _host: &mut dyn Host) -> bool {
        true
    }

    /// Does it hold something it must ask about before kernway quits? On
    /// macOS, Cmd+Q / Dock ▸ Quit are held back while one does.
    fn holds_leave(&self) -> bool {
        false
    }

    /// A quick session started (no project): get ready for one.
    fn quick_session_started(&mut self, _host: &mut dyn Host) {}

    /// Work in the quick session that would be lost when it closes (one line each).
    fn quick_session_work(&self) -> Vec<String> {
        vec![]
    }

    /// The quick session is being saved as a project: work that lives only in
    /// memory, as files of it — (path relative to the project, text appended
    /// to the file there).
    fn quick_session_files(&self) -> Vec<(String, String)> {
        vec![]
    }

    // ---- Service bus ----
    // Work other modules ask for (contracts in `services.rs`), extension
    // points and contributions, channels.

    /// The services it offers other modules ([`Host::call`]): names, unique
    /// among the loaded modules (`"tasks"`, `"run-debug"`).
    fn services(&self) -> Vec<&'static str> {
        vec![]
    }

    /// Answer a call to one of its services: `call` = `"<service>.<method>"`;
    /// `None` = no such method.
    fn serve(&mut self, _call: &str, _args: &J, _host: &mut dyn Host) -> Option<Result<J, String>> {
        None
    }

    /// The extension points it offers (`"<id>.<point>"`): other modules add
    /// to them ([`Module::contributes`]) and it reads them ([`Host::contributions`]).
    fn extension_points(&self) -> Vec<&'static str> {
        vec![]
    }

    /// What it adds to other modules' extension points.
    fn contributes(&self) -> Vec<Contribution> {
        vec![]
    }

    /// Open a channel another module asked for ([`Host::open_channel`]);
    /// `None` = it has no channel of that name.
    fn open_channel(&mut self, _name: &str, _args: &J, _host: &mut dyn Host) -> Option<Result<Channel, String>> {
        None
    }

    // ---- Agents ----
    // MCP tools (named `<id>_*`, with a `<id>_state`) and test probes.

    /// Its MCP tools (listed to agents with the core's; names must be unique).
    fn mcp_tools(&self) -> Vec<McpTool> {
        vec![]
    }

    /// An agent called one of its tools: `None` = not its tool.
    fn mcp_call(&mut self, _tool: &str, _args: &J, _host: &mut dyn Host) -> Option<McpReply> {
        None
    }

    /// The answer to a call that said [`McpReply::Later`], once it has it.
    fn mcp_wait(&mut self, _token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        None
    }

    /// A [`McpReply::Later`] ran out of time: its answer (`None`: "timed out").
    fn mcp_timeout(&mut self, _token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        None
    }

    /// Ask the module something by name (tests, automation): `None` = unknown question.
    fn probe(&mut self, _query: &str, _args: &J, _host: &mut dyn Host) -> Option<J> {
        None
    }

    // ---- Plumbing ----

    /// For the core to reach a built-in module's own type (tests).
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

/// The tool-name prefix of module `id` (`-` written `_`).
pub fn tool_prefix(id: &str) -> String {
    format!("{}_", id.replace('-', "_"))
}

/// Where a module breaks [the module standard](self): empty = it meets it.
pub fn conformance(m: &dyn Module) -> Vec<String> {
    let mut out = vec![];
    let id = m.id();
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        out.push(format!("id `{id}`: use lowercase a-z, 0-9 and -"));
    }
    if m.description().trim().is_empty() {
        out.push(format!("{id}: no description"));
    }
    let prefix = tool_prefix(id);
    let tools = m.mcp_tools();
    let state = format!("{prefix}state");
    match tools.iter().find(|t| t.name == state) {
        None => out.push(format!("{id}: no `{state}` MCP tool (agents must be able to see its state)")),
        Some(t) if t.risk != Risk::Read => out.push(format!("{id}: `{state}` must be risk Read")),
        Some(_) => {}
    }
    let mut seen = std::collections::HashSet::new();
    for t in &tools {
        if !t.name.starts_with(&prefix) {
            out.push(format!("{id}: tool `{}` must be named {prefix}…", t.name));
        }
        if !seen.insert(t.name) {
            out.push(format!("{id}: tool `{}` twice", t.name));
        }
        if t.description.trim().is_empty() {
            out.push(format!("{id}: tool `{}` has no description", t.name));
        }
        if t.params["type"] != "object" {
            out.push(format!("{id}: tool `{}`: arguments must be a JSON schema of type object", t.name));
        }
    }
    let names: Vec<&str> = tools.iter().map(|t| t.name).collect();
    let mut keys = vec![];
    for c in m.toolbar() {
        if !names.contains(&c.tool) {
            out.push(format!("{id}: toolbar button `{}` runs `{}`, which is not one of its tools", c.label, c.tool));
        }
        if c.icon.is_none() {
            out.push(format!("{id}: toolbar button `{}` has no icon", c.label));
        }
        if c.label.trim().is_empty() {
            out.push(format!("{id}: a toolbar button running `{}` has no label", c.tool));
        }
    }
    for c in m.commands() {
        if let Some(Menu::Own(name)) = c.menu
            && (name.trim().is_empty() || CORE_MENUS.contains(&name))
        {
            out.push(format!("{id}: command `{}`: its own menu cannot be named `{name}`", c.label));
        }
        if !names.contains(&c.tool) {
            out.push(format!("{id}: command `{}` runs `{}`, which is not one of its tools", c.label, c.tool));
        }
        if c.label.trim().is_empty() {
            out.push(format!("{id}: a command running `{}` has no label", c.tool));
        }
        if let Some(k) = c.keys {
            if keys.contains(&k) {
                out.push(format!("{id}: shortcut {k:?} used twice"));
            }
            keys.push(k);
        }
    }
    for r in m.requires() {
        if r == id {
            out.push(format!("{id}: requires itself"));
        }
    }
    let name_ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    for s in m.services() {
        if !name_ok(s) {
            out.push(format!("{id}: service `{s}`: use lowercase a-z, 0-9 and -"));
        }
    }
    for p in m.extension_points() {
        if !p.strip_prefix(id).and_then(|r| r.strip_prefix('.')).is_some_and(name_ok) {
            out.push(format!("{id}: extension point `{p}` must be named {id}.…"));
        }
    }
    for c in m.contributes() {
        if c.point.starts_with(&format!("{id}.")) {
            out.push(format!("{id}: contributes to its own extension point `{}`", c.point));
        }
        if !c.point.split_once('.').is_some_and(|(owner, _)| m.requires().contains(&owner)) {
            out.push(format!("{id}: contributes to `{}`: list its module in `requires`", c.point));
        }
    }
    for w in m.tool_windows() {
        if w.id != id && !w.id.starts_with(&format!("{id}-")) {
            out.push(format!("{id}: tool window `{}` must be named {id} or {id}-…", w.id));
        }
        if w.tip.trim().is_empty() {
            out.push(format!("{id}: tool window `{}` has no tooltip", w.id));
        }
    }
    out
}
