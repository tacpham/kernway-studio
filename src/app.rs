//! The application shell: IntelliJ-style chrome (main toolbar, tool-window
//! stripes, Project tree, editor tabs, Debug / Run tool windows, status bar),
//! keyboard shortcuts, CLI flags and the glue between the editor widget
//! ([`crate::editor`]), the debugger controller ([`crate::modules::debug::controller`]) and the
//! task runner ([`crate::console`]). All heavy work (file indexing, searching,
//! debugging) runs on background threads; this module only renders state.

use crate::buffer::{Document, Storage};
use crate::chrome::{self, Icon};
use crate::console::Stream;
use crate::editor::{self, Decorations, EditorEvent, EditorState};
use crate::highlight::Lang;
use crate::project::{self, Project};
use crate::settings::{self, Settings};
use crate::theme::{self, palette};
use eframe::egui::{self, Color32, Key, KeyboardShortcut, Modifiers, RichText};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Tab {
    /// Stable for as long as the tab is open (modules refer to tabs by it).
    id: crate::module::TabId,
    /// The module that draws this tab (`Module::tab_ui`); None = the core's.
    owner: Option<&'static str>,
    path: Option<PathBuf>,
    doc: Document,
    ed: EditorState,
    lang: Lang,
    /// A Local History tab (what kernway changed in a file or folder).
    hist: Option<Box<local_history::View>>,
}

impl Tab {
    fn title(&self) -> String {
        if let Some(h) = &self.hist {
            return h.title();
        }
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "untitled".into())
    }
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum BottomTab {
    /// Find Usages / Call Hierarchy / several declarations (language servers).
    Usages,
    /// A module's bottom tool window (`App::module_bottom`).
    Module,
}

mod automation;
mod local_history;
pub(crate) mod context_menus;
/// The Project window's New File or Directory… menu.
const PROJECT_NEW_MENU: &str = "project-new-menu";

mod scratch;
mod windows;
mod state;
pub use scratch::scratch_root_for_test;
pub use windows::start_window;
mod editor_menu;
mod find_bar;
mod find_files;
mod image_view;
mod goto;
mod templates_ui;
mod code_index_ui;
mod tools_ui;
mod host;
mod intel;
pub use intel::structure::structure_row;
use intel::{code_insight, code_nav, completion, refactor_keys, reformat, structure};
use refactor_keys::Refactor;
pub(crate) mod search_keys;
use search_keys::Nav;
mod secrets;


pub struct App {
    /// The loaded modules and what the core keeps to run them: lent out during a
    mods: state::ModuleRuntime,
    /// Which tool windows are open where (left, bottom, right) — the window's
    layout: state::Layout,
    /// The Project tool window's tree: expanded folders, selection, scrolling.
    tree: state::ProjectTree,
    /// A quick (scratch) session — work with no project open — and the
    quick: state::QuickSession,
    /// "Open in this window or a new one?" (app/windows.rs).
    open_ask: windows::OpenAsk,
    /// The project's encrypted settings as the core keeps them (`.kernway/secrets.json`).
    secrets: state::SecretStore,
    ctx: egui::Context,
    /// MCP / script automation (see `crate::automation`).
    auto: automation::Automation,
    /// Claude Code Remote Control started with kernway (agent from web/phone).
    remote: crate::automation::remote::RemoteControl,
    /// Keys typed during an input-method composition, put after its commit (crate::ime).
    ime: crate::ime::Ime,
    find_files: find_files::FindFiles,
    goto: goto::Goto,
    templates: templates_ui::TemplatesUi,
    /// The Code Index dialog and the status bar's suggestion of a folder to link.
    code_index: code_index_ui::CodeIndexUi,
    /// Tools ▸ Downloaded Tools…
    tools: tools_ui::ToolsUi,
    rename: Option<refactor_keys::RenameUi>,
    structure: structure::Structure,
    /// Files opened lately, most recent first (⌘E).
    recent: Vec<PathBuf>,
    /// SQL completion list.
    comp: completion::CompState,
    /// Where the editor's right-click menu is open (src/app/editor_menu.rs).
    editor_menu_at: Option<egui::Pos2>,
    /// New File / Rename / Delete dialog.
    file_op: Option<context_menus::FileOp>,
    /// The file-op dialog has been drawn (its field got the keyboard once).
    file_op_seen: bool,
    /// What the open project is (build tool, modules, compose) — see `crate::build`.
    info: Option<crate::build::ProjectInfo>,
    tabs: Vec<Tab>,
    active: usize,
    project: Option<Project>,
    find: find_bar::FindBar,
    status: String,
    settings: Settings,
    /// Language servers: navigation questions and the Usages window.
    nav: code_nav::CodeNav,
    /// The window had the focus last frame (auto-save when it loses it).
    window_focused: Option<bool>,
    insight: code_insight::Insight,
    history: local_history::Recorder,
    reformat: reformat::Reformat,
    status_shown: (String, f64),
    zoom_save_at: Option<f64>,
    /// Lines for the Run window (the core's messages, the debugger's output),
    /// handed to the `run` module's console every frame. Threads write here too.
    log_out: Arc<Mutex<Vec<(Stream, String)>>>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, args: Vec<String>) -> Self {
        #[cfg(target_os = "macos")]
        crate::macos_quit::install(&cc.egui_ctx);
        #[cfg(target_os = "macos")]
        crate::macos_open::install(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        // The GPU the window draws with, for modules that render their own
        // pictures on it (a game drawn by vello): `ctx.data` under this id.
        if let Some(rs) = &cc.wgpu_render_state {
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique(crate::module::WGPU_ID), rs.clone()));
        }
        let settings = Settings::load();
        theme::install_fonts(&ctx);
        crate::icons::install(&ctx);
        theme::apply(&ctx, settings.dark);
        ctx.options_mut(|o| {
            // Ctrl/⌘ + / - / 0 zoom the *editor font* (handled below), not the whole UI.
            o.zoom_with_keyboard = false;
            // Ctrl + wheel zooms on every OS (on macOS ⌘ + wheel and pinch too).
            o.input_options.zoom_modifier = Modifiers::CTRL | Modifiers::COMMAND;
        });
        let mut app = App {
            mods: {
                let all = crate::modules::all();
                let available: Vec<state::ModuleInfo> = all
                    .iter()
                    .map(|m| state::ModuleInfo { id: m.id(), version: m.version(), description: m.description(), requires: m.requires(), trust: Self::module_trust(m.as_ref()) })
                    .collect();
                // Turned off by the person: not loaded (nor what needs them, see `loadable`).
                let m = host::loadable(all.into_iter().filter(|m| !settings.disabled_modules.iter().any(|d| d == m.id())).collect());
                // Their MCP tools are listed to agents with the core's.
                crate::automation::register_module_tools(m.iter().flat_map(|m| m.mcp_tools()).collect());
                let mut rt = state::ModuleRuntime::new(m);
                rt.available = available;
                rt.disabled_at_start = settings.disabled_modules.clone();
                rt
            },
            layout: Default::default(),
            tree: Default::default(),
            quick: Default::default(),
            open_ask: Default::default(),
            secrets: Default::default(),
            auto: automation::Automation::default(),
            remote: Default::default(),
            ime: Default::default(),
            find_files: Default::default(),
            goto: Default::default(),
            templates: Default::default(),
            code_index: Default::default(),
            tools: Default::default(),
            rename: None,
            structure: Default::default(),
            recent: vec![],
            comp: Default::default(),
            editor_menu_at: None,
            file_op: None,
            file_op_seen: false,
            info: None,
            ctx,
            tabs: vec![],
            active: 0,
            project: None,
            find: Default::default(),
            status: String::new(),
            settings,
            nav: Default::default(),
            window_focused: None,
            insight: Default::default(),
            history: Default::default(),
            reformat: Default::default(),
            status_shown: (String::new(), 0.0),
            zoom_save_at: None,
            log_out: Default::default(),
        };
        // Whoever starts kernway can pre-approve process-starting agent actions (CI, unattended runs).
        // --bp FILE:LINE (repeatable) and --attach HOST:PORT, handy for scripts.
        let mut plain = vec![];
        let mut attach_to: Option<String> = None;
        let mut debug_cfg: Option<String> = None;
        let mut bps_cli: Vec<(PathBuf, usize)> = vec![];
        // --configurations[=NAME]: open Run/Debug Configurations (on NAME).
        let mut edit_cfg: Option<String> = None;
        let mut it = args.into_iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--attach" => attach_to = it.next(),
                "--debug" => debug_cfg = it.next(),
                "--bp" => {
                    if let Some((f, l)) = it.next().as_deref().and_then(|v| v.rsplit_once(':').map(|(f, l)| (f.to_string(), l.to_string())))
                        && let Ok(l) = l.parse::<usize>()
                    {
                        bps_cli.push((PathBuf::from(f), l.max(1) - 1));
                    }
                }
                s if s.starts_with("--configurations") => {
                    edit_cfg = Some(s.trim_start_matches("--configurations").trim_start_matches('=').to_string());
                }
                _ => plain.push(a),
            }
        }
        // Accept `file:line` (e.g. server.log:120000).
        let named = |a: &String| match a.rsplit_once(':') {
            Some((f, l)) if l.parse::<usize>().is_ok() && !Path::new(a).exists() => (f.to_string(), l.parse::<usize>().ok()),
            _ => (a.clone(), None),
        };
        // Started without a folder: the last project reopens (IntelliJ). Only a
        // saved project is remembered — never a quick session.
        // (Not when another window has it: a second window starts empty.)
        let last = PathBuf::from(app.settings.last_project.trim());
        let last = (!last.as_os_str().is_empty() && last.is_dir() && !scratch::is_scratch(&last)).then_some(last).filter(|p| crate::automation::server::window_with(&crate::workspace::real(p)).is_none());
        // Agents (MCP) and scripts drive this window through a local endpoint,
        // which says the folder it opens before that is done.
        let opening = plain.iter().rev().map(|a| PathBuf::from(named(a).0)).find(|p| p.is_dir()).or_else(|| last.clone().filter(|_| plain.is_empty()));
        let n = app.notifier();
        app.auto.rx = crate::automation::server::start(std::sync::Arc::new(n), opening.map(|p| crate::workspace::real(&p)).as_deref());
        for (f, l) in bps_cli {
            if app.open_file(&f).is_some() {
                let f = crate::workspace::real(&f);
                app.mods.pending_cli.push(("debug.toggle_breakpoint", serde_json::json!({ "path": f, "line": l })));
            }
        }
        if let Some(name) = debug_cfg {
            app.mods.pending_cli.push(("debug.start_named", serde_json::json!({ "name": name })));
        }
        if let Some((h, p)) = attach_to.as_deref().and_then(|s| s.rsplit_once(':'))
            && let Ok(p) = p.parse::<u16>()
        {
            app.mods.pending_cli.push(("debug.attach", serde_json::json!({ "host": h, "port": p })));
        }
        for a in plain {
            let (file, line) = named(&a);
            let p = PathBuf::from(&file);
            if p.is_dir() {
                app.open_folder(p);
            } else if let Some(i) = app.open_file(&p) {
                if let Some(l) = line {
                    app.tabs[i].ed.pending_goto = Some(l.max(1) - 1);
                }
            }
        }
        if app.project.is_none()
            && app.tabs.is_empty()
            && let Some(last) = last
        {
            app.open_folder(last);
        }
        // What was said at the start was a promise: now, what is open.
        crate::automation::server::set_root(app.project.as_ref().map(|p| p.root.as_path()));
        if let Some(name) = edit_cfg {
            app.mods.pending_cli.push(("debug.configurations_dialog", serde_json::json!({ "name": name })));
        }
        app
    }

    fn notifier(&self) -> impl Fn() + Send + Sync + Clone + 'static {
        let c = self.ctx.clone();
        move || c.request_repaint()
    }

    // ---------------- files ----------------

    fn open_folder(&mut self, p: PathBuf) {
        let p = crate::workspace::real(&p);
        // Uncommitted database changes (and whatever else a module must ask
        // about) are asked about before the project closes.
        if self.project.as_ref().is_some_and(|pr| pr.root != p) && !self.modules_may_leave(&crate::module::Leave::Open(p.clone())) {
            return;
        }
        // Leaving a quick session: ask whether to keep it first.
        if self.quick.dir.as_ref().is_some_and(|s| *s != p) && !self.leave_scratch(scratch::AfterScratch::Open(p.clone())) {
            return;
        }
        // Said before the work below, which takes a while: a call about this
        // folder comes here meanwhile, and no second window is opened on it.
        crate::automation::server::set_root(Some(&p));
        // The project we are leaving (closing: its modules let go of it); the
        // same one opened again stays open — its terminals, chat… go on.
        if self.project.as_ref().is_some_and(|pr| pr.root == p) {
            self.save_workspace_files();
        } else {
            self.save_workspace_state();
        }
        // Its files close (saved first; they come back when it is opened
        // again, from its workspace.json) — files of another project must not
        // stay among the new one's tabs.
        if let Some(old) = self.project.as_ref().map(|pr| pr.root.clone()).filter(|r| *r != p) {
            for i in (0..self.tabs.len()).rev() {
                let t = &self.tabs[i];
                if t.owner.is_none() && t.path.as_ref().is_some_and(|f| f.starts_with(&old) && !f.starts_with(&p)) {
                    self.close_tab(i);
                }
            }
        }
        self.nav_stop_all(); // language servers of the old project
        self.nav.view = None;
        self.tree.expanded.insert(p.clone());
        self.scan_project(&p);
        if !scratch::is_scratch(&p) {
            let dir = p.display().to_string();
            if self.settings.last_project != dir || self.settings.recent_projects.first() != Some(&dir) {
                self.settings.last_project = dir.clone();
                self.settings.remember_project(&dir);
                self.settings.save();
            }
        }
        self.project = Some(Project::open(p.clone(), self.notifier()));
        crate::lsp::servers::set_project(Some(&p));
        // The code index (symbols, uses, search) is brought up to date at once,
        // so agents' first code_search / code_explore does not wait for it.
        if !scratch::is_scratch(&p) {
            crate::codeindex::Index::refresh_in_background(p.clone(), false);
        }
        self.restore_workspace_state();
        self.mods.events.push(host::ModuleEvent::Core(crate::module::Event::ProjectOpened(p.clone())));
        self.secrets.on_open(&p);
        self.vault_unlock_remembered();
    }

    /// Recognise the project (build tool, modules, Docker Compose services) and
    /// record it in `.kernway/project.json` → "project", so the next open has
    /// it ready (the compose model is only recomputed when the file changes).
    fn scan_project(&mut self, root: &Path) {
        let info = crate::build::detect(root);
        let pd = crate::workspace::ProjectDir::new(root);
        pd.migrate();
        let old = pd.get_key(crate::workspace::PROJECT, "project");
        let mut project = info.to_json();
        if let Some(f) = &info.compose
            && let Some(model) = crate::docker::cached_model(f, old.as_ref().map(|o| &o["compose"]))
        {
            project["compose"] = crate::docker::cache_entry(f, &model);
            let svcs: Vec<String> = model["services"].as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
            project["services"] = serde_json::json!(svcs);
        }
        project.as_object_mut().map(|o| o.remove("root"));
        let worth_saving = info.tool != crate::build::Tool::None || info.compose.is_some();
        if worth_saving && old.as_ref() != Some(&project) {
            let _ = pd.set_key(crate::workspace::PROJECT, "project", project);
        }
        if worth_saving {
            let apps = info.modules.iter().filter(|m| m.app).count();
            self.log(format!(
                "[project] {} project, {} module(s), {} application(s){}",
                info.tool.name(),
                info.modules.len(),
                apps,
                if info.compose.is_some() { ", Docker Compose" } else { "" }
            ));
        }
        self.info = Some(info);
    }

    /// `.kernway/workspace.json` → "editor" (open files, cursors, active tab)
    /// and "selectedConfiguration": reopened like IntelliJ reopens a project.
    fn save_workspace_state(&mut self) {
        let Some(pr) = &self.project else { return };
        self.mods.events.push(host::ModuleEvent::Core(crate::module::Event::ProjectClosing(pr.root.clone())));
        self.save_workspace_files();
    }

    /// The workspace written, the project staying open (it is opened again).
    fn save_workspace_files(&mut self) {
        let Some(pr) = &self.project else { return };
        let pd = crate::workspace::ProjectDir::new(&pr.root);
        let files: Vec<serde_json::Value> = self
            .tabs
            .iter()
            .filter_map(|t| {
                let rel = pd.rel(t.path.as_ref()?)?;
                Some(serde_json::json!({ "path": rel, "line": t.ed.cursor.0 + 1, "column": t.ed.cursor.1 + 1 }))
            })
            .collect();
        if files.is_empty() && !pd.file(crate::workspace::WORKSPACE).exists() {
            return;
        }
        let active = self.tabs.get(self.active).and_then(|t| pd.rel(t.path.as_ref()?));
        let recent: Vec<String> = self.recent.iter().filter_map(|p| pd.rel(p)).collect();
        let _ = pd.set_key(crate::workspace::WORKSPACE, "editor", serde_json::json!({ "openFiles": files, "active": active, "recentFiles": recent }));
        let root = pr.root.clone();
        self.mods.save_state(&root);
    }

    fn restore_workspace_state(&mut self) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let pd = crate::workspace::ProjectDir::new(&root);
        let Some(ws) = pd.read(crate::workspace::WORKSPACE) else { return };
        self.recent = ws["editor"]["recentFiles"].as_array().into_iter().flatten().filter_map(|r| r.as_str()).map(|r| root.join(r)).filter(|p| p.is_file()).collect();
        for f in ws["editor"]["openFiles"].as_array().cloned().unwrap_or_default() {
            let Some(rel) = f["path"].as_str() else { continue };
            let path = root.join(rel);
            if path.is_file()
                && let Some(i) = self.open_file(&path)
            {
                let line = f["line"].as_u64().unwrap_or(1).max(1) as usize - 1;
                let col = f["column"].as_u64().unwrap_or(1).max(1) as usize - 1;
                self.tabs[i].ed.goto(line, col);
            }
        }
        if let Some(rel) = ws["editor"]["active"].as_str()
            && let Some(i) = self.tabs.iter().position(|t| t.path.as_deref() == Some(&root.join(rel)))
        {
            self.active = i;
        }
        self.modules_restore_state(&root);
    }

    /// A new, shown tab for file `p` drawn by module `owner` (no text editor).
    pub(super) fn push_file_tab(&mut self, p: &Path, owner: &'static str) -> crate::module::TabId {
        let id = crate::module::new_tab_id();
        self.tabs.push(Tab { id, owner: Some(owner), path: Some(p.to_path_buf()), doc: Document::empty(), ed: EditorState::default(), lang: Lang::Plain, hist: None });
        self.active = self.tabs.len() - 1;
        id
    }

    fn open_file(&mut self, p: &Path) -> Option<usize> {
        let p = crate::workspace::real(p);
        if let Some(i) = self.tabs.iter().position(|t| t.path.as_deref() == Some(&p)) {
            self.active = i;
            // Changed on disk meanwhile (an agent, git, another editor): the tab follows.
            self.reload_if_changed(i);
            return Some(i);
        }
        // A file a module shows itself (an executable…): its tab, not the
        // text editor, which would show the bytes as garbage.
        let mut head = Vec::with_capacity(4096);
        if let Ok(f) = std::fs::File::open(&p) {
            use std::io::Read;
            let _ = f.take(4096).read_to_end(&mut head);
        }
        // A picture: the core shows it.
        if image_view::is_image(&head) {
            self.push_file_tab(&p, image_view::OWNER);
            return Some(self.active);
        }
        if let Some(owner) = self.mods.list.iter().find(|m| m.opens_file(&p, &head)).map(|m| m.id()) {
            let id = self.push_file_tab(&p, owner);
            let at = self.active;
            self.with_modules(|m, app| (m.id() == owner).then(|| m.file_tab_opened(id, &p, app)));
            return self.tabs.iter().position(|t| t.id == id).or(Some(at));
        }
        let t0 = std::time::Instant::now();
        match Document::open(&p, self.notifier()) {
            Ok(doc) => {
                let lang = Lang::from_path(&p);
                let mode = if doc.is_read_only() { " (large file, read-only)" } else { "" };
                // The project-relative path; the time only when it was slow to notice.
                let shown = self.project.as_ref().and_then(|pr| p.strip_prefix(&pr.root).ok()).unwrap_or(&p).display().to_string();
                let slow = if t0.elapsed() > std::time::Duration::from_millis(300) { format!(" in {:.1?}", t0.elapsed()) } else { String::new() };
                self.status = format!("Opened {shown}{slow}{mode}");
                let mut ed = EditorState::default();
                ed.request_focus = true;
                self.tabs.push(Tab { id: crate::module::new_tab_id(), owner: None, path: Some(p), doc, ed, lang, hist: None });
                self.active = self.tabs.len() - 1;
                Some(self.active)
            }
            Err(e) => {
                self.status = format!("Error: {e:#}");
                None
            }
        }
    }

    fn save(&mut self, save_as: bool) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.doc.is_read_only() {
            self.status = "Large files are read-only".into();
            return;
        }
        let path = match (&tab.path, save_as) {
            (Some(p), false) => p.clone(),
            _ => match rfd::FileDialog::new().save_file() {
                Some(p) => p,
                None => return,
            },
        };
        // The file as it was (if kernway never recorded it, or it changed outside).
        let disk_before = std::fs::read(&path).ok();
        match tab.doc.save(&path) {
            Ok(()) => {
                tab.lang = Lang::from_path(&path);
                tab.path = Some(path.clone());
                self.status = format!("Saved {}", path.display());
                self.insight_saved(&path);
                if let Some(b) = disk_before {
                    self.history_before_bytes(&path, b);
                }
                self.history_after(&path, "Saved");
                self.mods.events.push(host::ModuleEvent::Core(crate::module::Event::FileSaved(path.clone())));
            }
            Err(e) => self.status = format!("Save failed: {e:#}"),
        }
    }

    /// Auto-save, as IntelliJ: every modified file is written (no question,
    /// nothing lost). Called when kernway loses the focus, a tab closes, the
    /// window closes or the app quits, and before runs, builds, tests and debug
    /// sessions. A new file without a name goes to `<config>/scratches/`
    /// (IntelliJ's scratch files) and its tab follows it there.
    pub(super) fn save_all(&mut self, why: &str) -> usize {
        self.save_tabs(why, |_| true)
    }

    pub(super) fn save_tabs(&mut self, why: &str, which: impl Fn(usize) -> bool) -> usize {
        let mut saved = vec![];
        let mut failed = vec![];
        for i in 0..self.tabs.len() {
            let t = &self.tabs[i];
            if !which(i) || !t.doc.dirty || t.doc.is_read_only() || t.doc.rope().is_none() || t.owner.is_some() || t.hist.is_some() {
                continue;
            }
            let path = match &t.path {
                Some(p) => p.clone(),
                None => match scratch_file() {
                    Some(p) => p,
                    None => continue,
                },
            };
            self.history_before(&path);
            let t = &mut self.tabs[i];
            match t.doc.save(&path) {
                Ok(()) => {
                    if t.path.is_none() {
                        t.path = Some(path.clone());
                    }
                    saved.push(path);
                }
                Err(e) => failed.push(format!("{}: {e:#}", path.display())),
            }
        }
        for p in &saved {
            self.insight_saved(p);
            self.history_after(p, &format!("Auto-save ({why})"));
            self.mods.events.push(host::ModuleEvent::Core(crate::module::Event::FileSaved(p.clone())));
        }
        if !failed.is_empty() {
            self.status = format!("Auto-save failed: {}", failed.join("; "));
        } else if !saved.is_empty() {
            self.status = format!("Saved {} file{} ({why})", saved.len(), if saved.len() == 1 { "" } else { "s" });
        }
        saved.len()
    }

    /// A tab without edits of its own whose file changed on disk: reload it
    /// (caret kept where possible). A modified tab is left alone (auto-save
    /// keeps the other version in Local History).
    pub(super) fn reload_if_changed(&mut self, i: usize) {
        // A file a module draws itself (an executable): it reads the file, not the editor.
        let Some(t) = self.tabs.get(i).filter(|t| t.owner.is_none()) else { return };
        let (Some(path), Some(rope)) = (t.path.clone(), t.doc.rope()) else { return };
        if t.doc.dirty {
            return;
        }
        let Ok(disk) = std::fs::read(&path) else { return };
        if rope.len_bytes() == disk.len() && rope.bytes().eq(disk.iter().copied()) {
            return;
        }
        if let Ok(d) = Document::open(&path, || {}) {
            let t = &mut self.tabs[i];
            let cursor = t.ed.cursor;
            t.doc = d;
            t.ed.invalidate_from(0);
            t.ed.cursor = (cursor.0.min(t.doc.line_count().saturating_sub(1)), cursor.1);
            t.ed.anchor = None;
            self.status = format!("Reloaded {} (changed on disk)", path.display());
        }
    }

    fn close_tab(&mut self, i: usize) {
        // Closing a tab saves it (IntelliJ): Cmd+W never throws edits away.
        self.save_tabs("tab closed", |k| k == i);
        if i < self.tabs.len() {
            let t = self.tabs.remove(i);
            if let Some(owner) = t.owner {
                self.modules_tab_closed(owner, t.id);
            }
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len().saturating_sub(1);
            }
        }
    }

    fn current_file(&self) -> Option<PathBuf> {
        self.tabs.get(self.active).and_then(|t| t.path.clone())
    }

    /// Call a module's service (`"debug.start"`…).
    fn service(&mut self, call: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        crate::module::BusHost::call(self, call, args)
    }

    fn log(&self, s: impl Into<String>) {
        let s = s.into();
        crate::applog::console(&s);
        self.log_out.lock().unwrap().push((Stream::Info, s));
    }


    /// Is a task running (the `run` module's)?
    fn task_running(&mut self) -> bool {
        crate::module::BusHost::call(self, "run.running", serde_json::json!({})).ok().and_then(|v| v.as_bool()).unwrap_or(false)
    }

    /// Every frame: the core's lines to the Run window; and a task's JVM that
    /// printed its JDWP port (Run Task… with "attach") gets the debugger.
    fn poll_run(&mut self) {
        let lines = std::mem::take(&mut *self.log_out.lock().unwrap());
        if !lines.is_empty() {
            let lines: Vec<serde_json::Value> = lines.into_iter().map(|(st, t)| serde_json::json!([match st { Stream::Out => "out", Stream::Err => "err", Stream::Info => "info" }, t])).collect();
            let _ = crate::module::BusHost::call(self, "run.log", serde_json::json!({ "lines": lines }));
        }
        if let Ok(port) = crate::module::BusHost::call(self, "run.jdwp_port", serde_json::json!({}))
            && let Some(port) = port.as_u64()
            && !crate::module::BusHost::call(self, "debug.active", serde_json::json!({})).ok().and_then(|v| v.as_bool()).unwrap_or(false)
        {
            self.log(format!("[task] JVM is listening for a debugger on {port} — attaching"));
            let _ = crate::module::BusHost::call(self, "debug.attach", serde_json::json!({ "host": "localhost", "port": port }));
        }
        // The command line's requests, once (the first frame: the modules are there).
        for (call, args) in std::mem::take(&mut self.mods.pending_cli) {
            if let Err(e) = crate::module::BusHost::call(self, call, args) {
                self.status = e;
            }
        }
    }

    // ---------------- find ----------------

    // ---------------- shortcuts ----------------

    fn set_font_size(&mut self, size: f32) {
        let size = (size * 2.0).round() / 2.0; // half-point steps keep text crisp
        let size = size.clamp(settings::MIN_FONT_SIZE, settings::MAX_FONT_SIZE);
        if size != self.settings.font_size {
            self.settings.font_size = size;
            self.status = format!("Font size: {size}");
            self.settings.save();
        }
    }

    fn set_dark(&mut self, dark: bool) {
        self.settings.dark = dark;
        theme::apply(&self.ctx, dark);
        self.settings.save();
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = Modifiers::COMMAND;
        // Exact modifiers (⌘O is not ⌥⌘O), except for symbol keys that may
        // need Shift to be typed (⌘+ on most keyboards is ⌘⇧=).
        let sc = |m: Modifiers, k: Key| {
            ctx.input_mut(|i| if matches!(k, Key::Plus | Key::Minus | Key::Equals) { i.consume_shortcut(&KeyboardShortcut::new(m, k)) } else { crate::chrome::consume_exact(i, m, k) })
        };
        // Typing in a terminal on Windows / Linux: Ctrl+W, Ctrl+F, Ctrl+N… belong to
        // the program on the server (macOS uses ⌘ for kernway, so no clash there).
        let module_terminal = self.mods.keys_claimed_at.is_some_and(|at| ctx.cumulative_pass_nr() <= at + 1);
        if !cfg!(target_os = "macos") && module_terminal {
            return;
        }
        // A tab with keys of its own (an ER diagram zooms itself) keeps them.
        let tab_keys = self.active_tab_takes_keys();
        let fs = self.settings.font_size;
        if !tab_keys && (sc(cmd, Key::Plus) || sc(cmd, Key::Equals) || sc(cmd | Modifiers::SHIFT, Key::Equals)) {
            self.set_font_size(fs + 1.0);
        }
        if !tab_keys && sc(cmd, Key::Minus) {
            self.set_font_size(fs - 1.0);
        }
        // Reset Font Size: ⌥⌘0 (⌘0 is the Commit window, as in IntelliJ).
        if sc(cmd | Modifiers::ALT, Key::Num0) {
            self.set_font_size(settings::DEFAULT_FONT_SIZE);
        }
        if sc(cmd | Modifiers::SHIFT, Key::S) {
            self.save(true);
        }
        if sc(cmd, Key::S) {
            self.save(false);
        }
        // Reformat Code (IntelliJ: ⌥⌘L / Ctrl+Alt+L).
        if sc(cmd | Modifiers::ALT, Key::L) {
            self.reformat_active();
        }
        // Finding and navigating: IntelliJ's keys, one table (search_keys.rs).
        // (Before ⌘N: on Windows / Linux Ctrl+N is Go to Class.)
        for n in Nav::ALL {
            // A module tab with its own function keys (an SFTP file list's F3 Open) keeps them.
            if tab_keys && matches!(n, Nav::FindNext | Nav::FindPrevious) {
                continue;
            }
            if n.pressed(ctx) {
                self.nav_do(n);
            }
        }
        self.goto_double_shift(ctx);
        // Surround With (⌥⌘T), Insert Live Template (⌘J) — IntelliJ's keys.
        let editing = self.tabs.get(self.active).is_some_and(|t| t.ed.focused);
        let (sk, ik) = (templates_ui::surround_key(), templates_ui::insert_key());
        if editing && sc(sk.0, sk.1) {
            self.templates_popup(crate::templates::Kind::Surround);
        }
        if editing && sc(ik.0, ik.1) {
            self.templates_popup(crate::templates::Kind::Live);
        }
        // Refactoring and Generate (IntelliJ's keys; ⌘N in the editor is Generate).
        let in_file = editing && self.tabs.get(self.active).is_some_and(|t| t.path.is_some());
        if in_file {
            for r in Refactor::ALL {
                let (m, k) = r.key();
                if sc(m, k) {
                    self.refactor_do(r);
                }
            }
        }
        // New Scratch File: ⇧⌘N (Ctrl+Alt+Shift+Insert).
        let scratch = if cfg!(target_os = "macos") { (cmd | Modifiers::SHIFT, Key::N) } else { (Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT, Key::Insert) };
        if sc(scratch.0, scratch.1) {
            self.tabs.push(Tab { id: crate::module::new_tab_id(), owner: None, path: None, doc: Document::empty(), ed: EditorState::default(), lang: Lang::Plain, hist: None });
            self.active = self.tabs.len() - 1;
        }
        // New: ⌘N on macOS; Alt+Insert on Windows / Linux (IntelliJ).
        let new_key = if cfg!(target_os = "macos") { (cmd, Key::N) } else { (Modifiers::ALT, Key::Insert) };
        // In the Project tree, ⌘N is New File or Directory… (IntelliJ).
        if self.tree.active && self.layout.show_project && self.project.is_some() && sc(new_key.0, new_key.1) {
            egui::Popup::open_id(ctx, egui::Id::unique(PROJECT_NEW_MENU));
        } else if sc(new_key.0, new_key.1) {
            self.tabs.push(Tab { id: crate::module::new_tab_id(), owner: None, path: None, doc: Document::empty(), ed: EditorState::default(), lang: Lang::Plain, hist: None });
            self.active = self.tabs.len() - 1;
        }
        // Close Tab: ⌘W; Ctrl+F4 on Windows / Linux (Ctrl+W is Extend Selection there, IntelliJ).
        let close_key = if cfg!(target_os = "macos") { (cmd, Key::W) } else { (Modifiers::CTRL, Key::F4) };
        if sc(close_key.0, close_key.1) {
            self.close_tab(self.active);
        }
        if sc(Modifiers::ALT, Key::F1) {
            let f = self.current_file();
            self.locate_in_tree(f);
        }
        // The modules' commands (keys the core took above are already used up).
        self.module_shortcuts(ctx);
    }

    // ---------------- UI pieces ----------------

    // ======================= IntelliJ-style chrome =======================

    fn main_menu(&mut self, ui: &mut egui::Ui) {
        chrome::submenu_row(ui, chrome::Lead::Text, "File", |ui| {
            if ui.button("Open File…").clicked()
                && let Some(p) = rfd::FileDialog::new().pick_file()
            {
                self.open_file(&p);
            }
            if ui.button("Open Folder…").clicked()
                && let Some(p) = rfd::FileDialog::new().pick_folder()
            {
                self.open_project(p);
            }
            // Another window, empty (the Dock icon's menu has it too on macOS).
            if ui.button("New Window").on_hover_text("Open another kernway window").clicked() {
                ui.close();
                match start_window(None) {
                    Ok(()) => self.status = "Opening a new window…".into(),
                    Err(e) => self.status = format!("Could not open a new window: {e}"),
                }
            }
            // Relaunch: reopen this same project in a fresh process and close this
            // window. On macOS it `open -n`s the installed bundle, so a newly
            // installed update is picked up — the one-click "Restart to update".
            // The tabs and the agent session come back as the project reopens.
            if let Some(root) = self.project.as_ref().map(|p| p.root.clone())
                && ui.button("Relaunch").on_hover_text("Reopen this project in a fresh window — picks up an installed update; this window closes").clicked()
            {
                ui.close();
                match start_window(Some(root.as_path())) {
                    Ok(()) => {
                        self.status = "Relaunching…".into();
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    Err(e) => self.status = format!("Could not relaunch: {e}"),
                }
            }
            // Projects opened before, newest first (IntelliJ's File ▸ Open Recent).
            if !self.settings.recent_projects.is_empty() {
                let mut open: Option<PathBuf> = None;
                let mut forget: Option<String> = None;
                let mut clear = false;
                let current = self.project.as_ref().map(|p| p.root.display().to_string());
                let recent = self.settings.recent_projects.clone();
                chrome::submenu_row(ui, chrome::Lead::Text, "Open Recent", |ui| {
                    for dir in &recent {
                        let path = PathBuf::from(dir);
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.clone());
                        let is_current = current.as_deref() == Some(dir.as_str());
                        if !path.is_dir() {
                            // Moved or deleted since: a click takes it off the list.
                            let label = RichText::new(format!("{name}  (missing — click to remove)")).color(palette().muted);
                            if ui.button(label).on_hover_text(format!("{dir} is no longer there")).clicked() {
                                forget = Some(dir.clone());
                            }
                            continue;
                        }
                        let r = ui.add_enabled(!is_current, egui::Button::new(if is_current { format!("{name}  (open)") } else { name })).on_hover_text(dir.clone()).on_disabled_hover_text(dir.clone());
                        if r.clicked() {
                            open = Some(path);
                        }
                    }
                    ui.separator();
                    if ui.button("Clear Recently Opened").clicked() {
                        clear = true;
                    }
                });
                if let Some(p) = open {
                    ui.close();
                    self.open_project(p);
                }
                if let Some(dir) = forget {
                    self.settings.recent_projects.retain(|p| *p != dir);
                    self.settings.save();
                }
                if clear {
                    // The open project stays (it is the one reopened at the next start).
                    self.settings.recent_projects.retain(|p| current.as_deref() == Some(p.as_str()));
                    self.settings.save();
                }
            }
            self.open_projects_in_menu(ui);
            // The modules' File items (the master password…), before Save.
            self.menu_bar_module_items(ui, crate::module::Menu::File);
            if self.quick.dir.is_some() && ui.button("Save Quick Session…").on_hover_text("Keep this quick session as a normal project folder").clicked() {
                self.quick.prompt = Some(scratch::AfterScratch::Stay);
            }
            ui.separator();
            // Save / Save As save the open file: greyed out with none open.
            let has_file = self.tabs.get(self.active).is_some();
            if ui.add_enabled(has_file, egui::Button::new(format!("Save  {}", key("S", false)))).clicked() {
                self.save(false);
            }
            if ui.add_enabled(has_file, egui::Button::new(format!("Save As…  {}", key("S", true)))).clicked() {
                self.save(true);
            }
            ui.separator();
            if ui.button("Exit").clicked() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
        chrome::submenu_row(ui, chrome::Lead::Text, "View", |ui| {
            let mut dark = self.settings.dark;
            ui.label(RichText::new("Theme").small().weak());
            if ui.radio_value(&mut dark, false, "IntelliJ Light").clicked()
                || ui.radio_value(&mut dark, true, "Dracula").clicked()
            {
                self.set_dark(dark);
            }
            ui.separator();
            ui.checkbox(&mut self.layout.show_project, "Project tool window");
            ui.checkbox(&mut self.layout.show_bottom, "Bottom tool window");
            ui.separator();
            ui.label(RichText::new(format!("Editor font: {}", self.settings.font_size)).small().weak());
            if ui.button(format!("Zoom In  {}", key("=", false))).clicked() {
                self.set_font_size(self.settings.font_size + 1.0);
            }
            if ui.button(format!("Zoom Out  {}", key("-", false))).clicked() {
                self.set_font_size(self.settings.font_size - 1.0);
            }
            if ui.button(format!("Reset Font Size  {}", if cfg!(target_os = "macos") { "⌥⌘0" } else { "Ctrl+Alt+0" })).clicked() {
                self.set_font_size(settings::DEFAULT_FONT_SIZE);
            }
            self.menu_bar_module_items(ui, crate::module::Menu::View);
        });
        // Edit ▸ Find and Navigate, as in IntelliJ (search_keys.rs).
        let mut pick: Option<Nav> = None;
        // All of Edit works with no file open: Find / Replace search the
        // whole project (find_open), Find Next / Previous step through its
        // results (find_files_step). `file_open` is for Code / Refactor below.
        let file_open = self.tabs.get(self.active).is_some();
        chrome::submenu_row(ui, chrome::Lead::Text, "Edit", |ui| {
            for n in [Nav::Find, Nav::Replace, Nav::FindNext, Nav::FindPrevious, Nav::FindInFiles, Nav::ReplaceInFiles] {
                if n == Nav::FindInFiles {
                    ui.separator();
                }
                if ui.button(n.tip()).clicked() {
                    pick = Some(n);
                    ui.close();
                }
            }
        });
        // Code and Refactor, as in IntelliJ (templates_ui.rs, refactor_keys.rs).
        let mut refactor: Option<Refactor> = None;
        let mut code: Option<u8> = None;
        let mut edit: Option<editor::EditAct> = None;
        // Code / Refactor work on the open file: greyed out with none open
        // (they used to look clickable and do nothing). Module items keep
        // their own state.
        chrome::submenu_row(ui, chrome::Lead::Text, "Code", |ui| {
            ui.add_enabled_ui(file_open, |ui| {
            for r in [Refactor::Generate, Refactor::Override, Refactor::Implement] {
                if ui.button(r.tip()).clicked() {
                    refactor = Some(r);
                    ui.close();
                }
            }
            ui.separator();
            let (sk, ik) = (templates_ui::surround_key(), templates_ui::insert_key());
            if ui.button(format!("Surround With…  {}", crate::chrome::shortcut_text(sk.0, sk.1))).clicked() {
                code = Some(0);
                ui.close();
            }
            if ui.button(format!("Insert Live Template…  {}", crate::chrome::shortcut_text(ik.0, ik.1))).clicked() {
                code = Some(1);
                ui.close();
            }
            ui.separator();
            if ui.button(format!("Reformat Code  {}", if cfg!(target_os = "macos") { "⌥⌘L" } else { "Ctrl+Alt+L" })).clicked() {
                code = Some(2);
                ui.close();
            }
            if ui.button(Refactor::OptimizeImports.tip()).clicked() {
                refactor = Some(Refactor::OptimizeImports);
                ui.close();
            }
            ui.separator();
            for a in editor::EditAct::ALL {
                if matches!(a, editor::EditAct::LineComment | editor::EditAct::MoveStatementUp | editor::EditAct::Duplicate) {
                    ui.separator();
                }
                let (m, k) = a.key();
                if ui.button(format!("{}  {}", a.label(), crate::chrome::shortcut_text(m, k))).clicked() {
                    edit = Some(a);
                    ui.close();
                }
            }
            });
            self.menu_bar_module_items(ui, crate::module::Menu::Code);
        });
        chrome::submenu_row(ui, chrome::Lead::Text, "Refactor", |ui| {
            ui.add_enabled_ui(file_open, |ui| {
            for r in [Refactor::This, Refactor::Rename, Refactor::ChangeSignature, Refactor::ExtractVariable, Refactor::ExtractConstant, Refactor::ExtractField, Refactor::ExtractParameter, Refactor::ExtractMethod, Refactor::Inline] {
                if matches!(r, Refactor::Rename | Refactor::ExtractVariable | Refactor::Inline) {
                    ui.separator();
                }
                if ui.button(r.tip()).clicked() {
                    refactor = Some(r);
                    ui.close();
                }
            }
            });
        });
        if let Some(r) = refactor {
            self.refactor_do(r);
        }
        if let Some(a) = edit {
            self.edit_action(a);
        }
        match code {
            Some(0) => self.templates_popup(crate::templates::Kind::Surround),
            Some(1) => self.templates_popup(crate::templates::Kind::Live),
            Some(2) => self.reformat_active(),
            _ => {}
        }
        chrome::submenu_row(ui, chrome::Lead::Text, "Navigate", |ui| {
            for n in [Nav::SearchEverywhere, Nav::Class, Nav::File, Nav::Symbol, Nav::Action, Nav::RecentFiles, Nav::FileStructure, Nav::Line] {
                if n == Nav::RecentFiles {
                    ui.separator();
                }
                // The open file's structure / lines: nothing to show without one.
                let in_file = matches!(n, Nav::FileStructure | Nav::Line);
                if ui.add_enabled(file_open || !in_file, egui::Button::new(n.tip())).clicked() {
                    pick = Some(n);
                    ui.close();
                }
            }
            self.menu_bar_module_items(ui, crate::module::Menu::Navigate);
        });
        if let Some(n) = pick {
            self.nav_do(n);
        }
        chrome::submenu_row(ui, chrome::Lead::Text, "Run", |ui| {
            self.menu_bar_module_items(ui, crate::module::Menu::Run);
        });
        self.menu_bar_module_menus(ui);
        ui.separator();
        if ui.button("Modules…").clicked() {
            ui.close();
            self.layout.modules_dialog = true;
        }
    }


    fn main_toolbar(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let r = chrome::icon_button(ui, Icon::Menu, "Main Menu", true);
            egui::Popup::menu(&r).show(|ui| self.main_menu(ui));
            ui.add_space(4.0);

            // Project widget (coloured initials + name) — only once a project is
            // open; before that the welcome screen is the one place to open things.
            let worktree = self.project.as_ref().and_then(|p| p.worktree.clone());
            let name = self
                .project
                .as_ref()
                .and_then(|p| p.root.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            // A linked worktree: the repository's name and the branch (W1).
            let name = match &worktree {
                Some(w) => format!("{} [{}]", w.repository(), w.branch().unwrap_or_else(|| "detached".into())),
                None => name,
            };
            let initials: String = name
                .split(|c: char| !c.is_alphanumeric())
                .filter(|s| !s.is_empty())
                .take(2)
                .filter_map(|s| s.chars().next())
                .collect::<String>()
                .to_uppercase();
            let accent = pal.accent;
            let pr = (!name.is_empty()).then(|| chrome::toolbar_widget(
                ui,
                "Recent Projects",
                |p, r| {
                    p.rect_filled(r, 4.0, accent);
                    p.text(r.center(), egui::Align2::CENTER_CENTER, &initials, egui::FontId::proportional(9.5), Color32::WHITE);
                },
                &name,
            ));
            if let Some(pr) = &pr { egui::Popup::menu(pr).show(|ui| {
                if crate::menu_items::text_item(ui, "Open Folder…", true)
                    && let Some(p) = rfd::FileDialog::new().pick_folder()
                {
                    self.open_project(p);
                }
                if crate::menu_items::text_item(ui, "Open File…", true)
                    && let Some(p) = rfd::FileDialog::new().pick_file()
                {
                    self.open_file(&p);
                }
                if let Some(p) = &self.project {
                    ui.separator();
                    ui.label(RichText::new(p.root.display().to_string()).small().weak());
                }
                if let Some(w) = &worktree {
                    ui.label(RichText::new(format!("Worktree \"{}\" of {}", w.name, w.main.display())).small().color(palette().accent));
                    if crate::menu_items::text_item(ui, "Open Main Checkout in New Window", true)
                        && let Err(e) = start_window(Some(w.main.as_path()))
                    {
                        self.status = format!("Could not open a window: {e}");
                    }
                }
            }); }
            if let (Some(pr), Some(w)) = (&pr, &worktree) {
                pr.clone().on_hover_text(format!("{}\nWorktree \"{}\" of {}", w.top.display(), w.name, w.main.display()));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let (icon, tip) = if self.settings.dark {
                    (Icon::Sun, "Switch to IntelliJ Light")
                } else {
                    (Icon::Moon, "Switch to Dracula")
                };
                if chrome::icon_button(ui, icon, tip, true).clicked() {
                    self.set_dark(!self.settings.dark);
                }
                // IntelliJ's toolbar magnifier: Search Everywhere.
                if chrome::icon_button(ui, Icon::Search, &Nav::SearchEverywhere.tip(), true).clicked() {
                    self.nav_do(Nav::SearchEverywhere);
                }
                self.module_toolbar(ui);
            });
        });
    }

    fn tool_stripe(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            let specs = self.module_tool_windows(crate::module::Side::Left);
            let mut next = 0;
            let open = self.project.is_some();
            let tip = if open { "Project" } else { "Open Folder…" };
            if chrome::icon_button_sized(ui, Icon::Folder, tip, true, open && self.layout.show_project, 30.0).clicked() {
                if open {
                    self.layout.show_project = !self.layout.show_project;
                } else if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    self.open_folder(p);
                }
            }
            // Database (10), HTTP (20), Remote Hosts (30), Commit (40)… are modules.
            self.stripe_modules(ui, &specs, &mut next, i32::MAX);
        });
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            // Database and HTTP are at the top: their work (a SQL console, a
            // request) opens as an editor tab, results under it. The bottom is
            // for what runs alongside: the Run log, Debug, Events, Git, Usages.
            // The modules' bottom windows, above the core's.
            let specs = self.module_tool_windows(crate::module::Side::Bottom);
            self.stripe_modules(ui, &specs, &mut 0, i32::MAX);
        });
    }


    /// Expand every ancestor of `file`, select it and scroll it into view
    /// (IntelliJ "Select Opened File").
    fn locate_in_tree(&mut self, file: Option<PathBuf>) {
        let (Some(file), Some(proj)) = (file, &self.project) else { return };
        let file = crate::workspace::real(&file);
        if !file.starts_with(&proj.root) {
            self.status = "File is outside the project".into();
            return;
        }
        let mut dir = file.parent();
        while let Some(d) = dir {
            self.tree.expanded.insert(d.to_path_buf());
            if d == proj.root {
                break;
            }
            dir = d.parent();
        }
        self.layout.show_project = true;
        self.tree.selected = Some(file.clone());
        self.tree.scroll_to = Some(file);
    }

    /// Welcome state: nothing open, nothing running.
    fn idle(&self) -> bool {
        self.tabs.is_empty() && self.project.is_none()
    }

    /// Is the bottom tool window on screen? The welcome screen hides it unless
    /// the user asked for it (a click on its icon).
    fn bottom_visible(&self) -> bool {
        self.layout.show_bottom && (!self.idle() || self.layout.bottom_by_user)
    }


    /// A tool window's title bar: its title, then (right to left) Hide,
    /// Collapse, Expand and its own actions. Returns what was clicked.
    /// `maximized` None: no Collapse / Expand (a narrow panel such as the
    /// Project tree, which has no use for filling the window).
    fn tool_header(ui: &mut egui::Ui, title: &str, maximized: Option<bool>, extra: impl FnOnce(&mut egui::Ui)) -> HeaderClick {
        let mut click = HeaderClick::None;
        ui.horizontal(|ui| {
            ui.set_height(28.0);
            ui.add_space(6.0);
            ui.label(RichText::new(title).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 1.0;
                if chrome::icon_button(ui, Icon::Hide, "Hide", true).clicked() {
                    click = HeaderClick::Hide;
                }
                if let Some(maximized) = maximized {
                    if chrome::icon_button(ui, Icon::Restore, if maximized { "Collapse: back to its place, at its default size" } else { "Collapse: back to its default size" }, true).clicked() {
                        click = HeaderClick::Collapse;
                    }
                    if chrome::icon_button(ui, Icon::Maximize, "Expand: fill the whole window (Collapse puts it back)", !maximized).clicked() {
                        click = HeaderClick::Expand;
                    }
                }
                extra(ui);
            });
        });
        click
    }

    /// The dialogs and popups over the window (whatever fills it: the
    /// editor, or an expanded tool window).
    fn windows_over(&mut self, ctx: &egui::Context) {
        self.scratch_window(ctx);
        self.open_ask_window(ctx);
        self.find_files_window(ctx);
        self.goto_window(ctx);
        self.templates_window(ctx);
        self.code_index_dialog(ctx);
        self.tools_dialog(ctx);
        self.rename_window(ctx);
        self.structure_window(ctx);
        self.goto_track_recent();
        self.editor_menu(ctx);
        self.file_op_window(ctx);
        self.nav_install_window(ctx);
        self.insight_hover_draw(ctx);
        self.insight_fixes_draw(ctx);
        self.modules_dialogs(ctx);
        self.modules_dialog_ui(ctx);
    }

    /// What a tool window's title bar asked for, done on the layout.
    /// A module's window on the left. Its navigator header draws Hide /
    /// Collapse / Expand (modules do not own the layout): what it asked is
    /// applied here, after it is drawn.
    fn module_left_window(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.layout.module_window.clone() else { return };
        crate::nav_tree::set_maximized(ui.ctx(), self.layout.maximized == Some(state::Area::ModuleLeft));
        self.modules_tool_window_ui(&id, ui);
        let click = match crate::nav_tree::take_click(ui.ctx()) {
            Some(crate::nav_tree::HeaderClick::Hide) => HeaderClick::Hide,
            Some(crate::nav_tree::HeaderClick::Expand) => HeaderClick::Expand,
            Some(crate::nav_tree::HeaderClick::Collapse) => HeaderClick::Collapse,
            None => HeaderClick::None,
        };
        self.apply_header(state::Area::ModuleLeft, click);
    }

    fn apply_header(&mut self, area: state::Area, click: HeaderClick) -> bool {
        match click {
            HeaderClick::None => return false,
            HeaderClick::Hide => {
                match area {
                    state::Area::Bottom => self.layout.show_bottom = false,
                    state::Area::Project => self.layout.show_project = false,
                    state::Area::ModuleLeft => self.layout.module_window = None,
                }
                if self.layout.maximized == Some(area) {
                    self.layout.maximized = None;
                }
                return true;
            }
            HeaderClick::Expand => self.layout.maximized = Some(area),
            HeaderClick::Collapse => {
                self.layout.maximized = None;
                self.layout.reset_size = Some(area);
            }
        }
        false
    }

    fn project_window(&mut self, ui: &mut egui::Ui) {
        let mut refresh = false;
        let mut locate = false;
        let mut expand_all = false;
        let mut collapse_all = false;
        let mut follow = self.settings.select_opened_file;
        let has_file = self.current_file().is_some();
        let indexing = self.project.as_ref().is_some_and(|p| p.indexing.load(std::sync::atomic::Ordering::Acquire));
        // New File or Directory…: in the selected folder (or the selected file's).
        let new_in = self
            .tree
            .selected
            .clone()
            .map(|p| if p.is_dir() { p } else { p.parent().map(Path::to_path_buf).unwrap_or(p) })
            .or_else(|| self.project.as_ref().map(|p| p.root.clone()));
        let mut new_op: Option<context_menus::FileOp> = None;
        let mac = cfg!(target_os = "macos");
        let maximized = self.layout.maximized == Some(state::Area::Project);
        let hide = Self::tool_header(ui, "Project", maximized.then_some(true), |ui| {
            // Right-to-left: rendered in reverse visual order.
            let more = chrome::icon_button(ui, Icon::More, "Options", true);
            egui::Popup::menu(&more).show(|ui| {
                ui.checkbox(&mut follow, "Always Select Opened File");
                if crate::menu_items::text_item(ui, "Reload from Disk", true) {
                    refresh = true;
                }
            });
            if chrome::icon_button(ui, Icon::Refresh, "Reload from Disk: what was created or deleted outside kernway", true).clicked() {
                refresh = true;
            }
            if chrome::icon_button(ui, Icon::CollapseAll, "Collapse All", true).clicked() {
                collapse_all = true;
            }
            if chrome::icon_button(ui, Icon::ExpandAll, "Expand All", true).clicked() {
                expand_all = true;
            }
            if chrome::icon_button(ui, Icon::Locate, "Select Opened File", has_file).clicked() {
                locate = true;
            }
            // A thin separator, then + ▾ (IntelliJ).
            let (sep, _) = ui.allocate_exact_size(egui::vec2(9.0, 18.0), egui::Sense::hover());
            ui.painter().line_segment([sep.center_top(), sep.center_bottom()], egui::Stroke::new(1.0, palette().muted.gamma_multiply(0.45)));
            let tip = format!("New File or Directory…  {}", if mac { "⌘N" } else { "Ctrl+N" });
            let plus = chrome::icon_button(ui, Icon::Plus, &tip, new_in.is_some());
            let tri = plus.rect.right_bottom() + egui::vec2(-5.0, -5.0);
            ui.painter().add(egui::Shape::convex_polygon(vec![tri + egui::vec2(-3.5, 0.0), tri, tri + egui::vec2(0.0, -3.5)], palette().muted, egui::Stroke::NONE));
            egui::Popup::menu(&plus).id(egui::Id::unique(PROJECT_NEW_MENU)).show(|ui| {
                ui.set_min_width(180.0);
                if let Some(dir) = &new_in {
                    if crate::icons::menu_item(ui, crate::icons::Glyph::Plus, "File…", true).clicked() {
                        new_op = Some(context_menus::FileOp::NewFile { dir: dir.clone(), name: String::new() });
                        ui.close();
                    }
                    if crate::menu_items::chrome_menu_item(ui, Icon::Folder, "Directory…") {
                        new_op = Some(context_menus::FileOp::NewFolder { dir: dir.clone(), name: String::new() });
                        ui.close();
                    }
                }
            });
            if indexing {
                ui.spinner();
            }
        });
        if let Some(op) = new_op {
            self.file_op = Some(op);
        }
        // ⌘N belongs to the tree while it is the last thing clicked.
        let area = ui.max_rect();
        if ui.input(|i| i.pointer.any_pressed()) {
            self.tree.active = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| area.contains(p));
        }
        if follow != self.settings.select_opened_file {
            self.settings.select_opened_file = follow;
            self.settings.save();
            locate |= follow;
        }
        // "Always Select Opened File": follow tab switches.
        let cur = self.current_file();
        if self.settings.select_opened_file && cur.is_some() && cur != self.tree.followed {
            locate = true;
        }
        if locate {
            self.tree.followed = cur.clone();
            self.locate_in_tree(cur);
        }
        self.apply_header(state::Area::Project, hide);
        // Red: what stops the selected Run/Debug configuration (readiness.rs).
        let marks = self.modules_tree_marks();
        let Some(proj) = &mut self.project else { return }; // the panel is hidden without a project
        if refresh {
            proj.refresh();
        }
        if collapse_all {
            // Like IntelliJ: everything closed except the project root.
            self.tree.expanded.retain(|p| *p == proj.root);
        }
        if expand_all {
            // Bounded walk (skips target/, node_modules/… like the tree does).
            let mut stack = vec![proj.root.clone()];
            let mut budget = 3000;
            while let Some(d) = stack.pop() {
                if budget == 0 {
                    break;
                }
                budget -= 1;
                self.tree.expanded.insert(d.clone());
                for e in proj.children(&d).to_vec() {
                    if e.is_dir && !project::IGNORED_DIRS.contains(&e.name.as_str()) {
                        stack.push(e.path);
                    }
                }
            }
        }

        // Flatten visible rows.
        let root = proj.root.clone();
        let mut rows: Vec<(PathBuf, String, usize, bool)> =
            vec![(root.clone(), root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), 0, true)];
        fn collect(
            proj: &mut Project,
            dir: &Path,
            depth: usize,
            expanded: &std::collections::HashSet<PathBuf>,
            rows: &mut Vec<(PathBuf, String, usize, bool)>,
        ) {
            for e in proj.children(dir).to_vec() {
                let open = e.is_dir && expanded.contains(&e.path);
                rows.push((e.path.clone(), e.name.clone(), depth, e.is_dir));
                if open {
                    collect(proj, &e.path, depth + 1, expanded, rows);
                }
            }
        }
        if self.tree.expanded.contains(&root) {
            collect(proj, &root, 1, &self.tree.expanded, &mut rows);
        }

        let pal = palette();
        let row_h = 24.0;
        let mut toggle = None;
        let mut open = None;
        let mut select = None;
        let mut tree_act: Option<context_menus::TreeAct> = None;
        let mut open_folder: Option<PathBuf> = None;
        // An empty folder (a quick session starts empty): the tree is just its
        // root, then a word on what to do.
        let empty = rows.len() == 1 && proj.children(&root).is_empty();
        let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, empty]);
        if let Some(target) = self.tree.scroll_to.take()
            && let Some(i) = rows.iter().position(|r| r.0 == target)
        {
            // Centre the located file in the view.
            let h = ui.available_height();
            scroll = scroll.vertical_scroll_offset((i as f32 * (row_h + ui.spacing().item_spacing.y) - h / 2.0).max(0.0));
        }
        scroll.show_rows(ui, row_h, rows.len(), |ui, range| {
            for (path, name, depth, is_dir) in &rows[range] {
                let w = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::click());
                let selected = self.tree.selected.as_ref() == Some(path);
                if selected {
                    ui.painter().rect_filled(rect, 4.0, if pal.dark { pal.selection } else { Color32::from_rgb(0xD5, 0xE1, 0xFF) });
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 4.0, if pal.dark { pal.current_line } else { Color32::from_rgb(0xEB, 0xEC, 0xF0) });
                }
                let x0 = rect.min.x + 4.0 + *depth as f32 * 16.0;
                let cy = rect.center().y;
                if *is_dir {
                    let chev = if self.tree.expanded.contains(path) { Icon::ChevronDown } else { Icon::ChevronRight };
                    chrome::paint(ui.painter(), egui::Rect::from_center_size(egui::pos2(x0 + 7.0, cy), egui::vec2(12.0, 12.0)), chev, pal.muted);
                    chrome::paint(ui.painter(), egui::Rect::from_center_size(egui::pos2(x0 + 24.0, cy), egui::vec2(16.0, 16.0)), Icon::Folder, ui.visuals().text_color());
                } else {
                    chrome::file_badge(ui.painter(), egui::Rect::from_center_size(egui::pos2(x0 + 24.0, cy), egui::vec2(14.0, 14.0)), name);
                }
                let dim = *is_dir && project::IGNORED_DIRS.contains(&name.as_str());
                let mark = marks.get(path);
                let red = Color32::from_rgb(0xE0, 0x55, 0x55);
                let col = if mark.is_some() { red } else if dim { pal.muted } else { ui.visuals().text_color() };
                let font = if *depth == 0 { egui::FontId::proportional(13.5) } else { egui::FontId::proportional(13.0) };
                let text = ui.painter().text(egui::pos2(x0 + 36.0, cy), egui::Align2::LEFT_CENTER, name, font, col);
                if mark.is_some() {
                    // A wavy-free IntelliJ cue: red name, a warning mark after it.
                    chrome::paint(ui.painter(), egui::Rect::from_min_size(egui::pos2(text.max.x + 6.0, cy - 6.0), egui::vec2(12.0, 12.0)), Icon::Warning, red);
                }
                if resp.clicked() {
                    select = Some(path.clone());
                    // One click opens or closes a folder. A double click is two
                    // clicks: its second one must not close what the first opened
                    // (a person's double click on a folder would do nothing).
                    if *is_dir && !resp.double_clicked() {
                        toggle = Some(path.clone());
                    }
                }
                if resp.double_clicked() && !*is_dir {
                    open = Some(path.clone());
                }
                // Right-click: file actions (and select the row, like IntelliJ).
                if resp.secondary_clicked() {
                    select = Some(path.clone());
                }
                let label = if mark.is_some() { format!("{name} (cannot debug)") } else { name.clone() };
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TreeItem, true, &label));
                resp.context_menu(|ui| self.tree_menu(ui, path, *is_dir, &mut tree_act));
                match mark {
                    Some(why) => {
                        resp.on_hover_ui(|ui| {
                            ui.set_max_width(460.0);
                            ui.label(path.display().to_string());
                            chrome::bullets(ui, why.iter(), red);
                        });
                    }
                    None => {
                        resp.on_hover_text(path.display().to_string());
                    }
                }
            }
        });
        if empty {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    let text = if self.quick.dir.is_some() {
                        "A quick session: a new, empty folder for what you make without opening a project (files, connections, hosts). Keep it with Save Quick Session…"
                    } else {
                        "This folder is empty."
                    };
                    ui.add(egui::Label::new(RichText::new(text).color(pal.muted)).wrap());
                    ui.add_space(4.0);
                    if ui.link("New File…").clicked() {
                        self.file_op = Some(context_menus::FileOp::NewFile { dir: root.clone(), name: String::new() });
                    }
                    if ui.link("Open Folder…").clicked()
                        && let Some(p) = rfd::FileDialog::new().pick_folder()
                    {
                        open_folder = Some(p);
                    }
                    if self.quick.dir.is_some() && ui.link("Save Quick Session…").clicked() {
                        self.quick.prompt = Some(scratch::AfterScratch::Stay);
                    }
                });
            });
        }
        if let Some(p) = open_folder {
            self.open_project(p);
            return;
        }
        if let Some(p) = select {
            self.tree.selected = Some(p);
        }
        if let Some(p) = toggle
            && !self.tree.expanded.remove(&p)
        {
            self.tree.expanded.insert(p);
        }
        if let Some(p) = open {
            self.open_file(&p);
        }
        if let Some(a) = tree_act {
            self.tree_apply(ui.ctx(), a);
        }
    }

    fn editor_tabs(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        let h = 34.0;
        let bar = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), h));
        ui.painter().rect_filled(bar, 0.0, pal.editor_bg);
        ui.painter().line_segment(
            [egui::pos2(bar.min.x, bar.max.y - 0.5), egui::pos2(bar.max.x, bar.max.y - 0.5)],
            egui::Stroke::new(1.0, pal.gutter_border),
        );
        let mut close = None;
        let mut activate = None;
        let mut tab_act: Option<context_menus::TabAct> = None;
        let font = egui::FontId::proportional(13.0);
        // Each tab's width, known before drawing: whether they overflow, and
        // where each starts (the ‹ › buttons step from tab to tab).
        let widths: Vec<f32> = self
            .tabs
            .iter()
            .map(|t| {
                let title = if t.doc.dirty { format!("*{}", self.tab_title(t)) } else { self.tab_title(t) };
                chrome::text_width(ui, &title, &font) + if t.doc.is_read_only() { 14.0 } else { 0.0 } + 64.0
            })
            .collect();
        let starts: Vec<f32> = widths.iter().scan(0.0, |x, w| { let s = *x; *x += w; Some(s) }).collect();
        let total: f32 = widths.iter().sum();
        // Too many tabs for the bar: no scroll bar (IntelliJ has none) but
        // ‹ › to step through them and ▾ to pick any, at the bar's right end.
        const NAV_W: f32 = 76.0;
        let overflow = total > bar.width();
        let view_w = if overflow { bar.width() - NAV_W } else { bar.width() };
        let offset_id = egui::Id::unique("editor-tabs-offset");
        let mut offset: f32 = ui.ctx().data(|d| d.get_temp(offset_id)).unwrap_or(0.0);
        // The active tab is always in view: brought in when it changes (opened, picked, ⌘E…).
        let shown_id = egui::Id::unique("editor-tabs-shown");
        let last_shown: Option<usize> = ui.ctx().data(|d| d.get_temp(shown_id));
        let mut bring = None;
        if last_shown != Some(self.active)
            && let (Some(&s0), Some(&w0)) = (starts.get(self.active), widths.get(self.active))
        {
            if s0 < offset {
                offset = s0;
            } else if s0 + w0 > offset + view_w {
                offset = s0 + w0 - view_w;
            }
            bring = Some(offset.clamp(0.0, (total - view_w).max(0.0)));
        }
        offset = offset.clamp(0.0, (total - view_w).max(0.0));
        let row = egui::Rect::from_min_size(bar.min, egui::vec2(view_w, h));
        let mut row_ui = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::top_down(egui::Align::Min)));
        let scrolled = egui::ScrollArea::horizontal()
            .id_salt("tabs")
            .max_height(h)
            .max_width(view_w)
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .horizontal_scroll_offset(offset)
            .show(&mut row_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (i, t) in self.tabs.iter().enumerate() {
                    let mut title = self.tab_title(t);
                    if t.doc.dirty {
                        title.insert(0, '*');
                    }
                    let hint = self.tab_hint(i);
                    let tw = chrome::text_width(ui, &title, &font);
                    let hw = hint.as_ref().map(|h| chrome::text_width(ui, h, &font) + 8.0).unwrap_or(0.0);
                    let ro_w = if t.doc.is_read_only() { 14.0 } else { 0.0 };
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(tw + hw + ro_w + 64.0, h), egui::Sense::click());
                    let active = i == self.active;
                    let close_rect = egui::Rect::from_center_size(egui::pos2(rect.max.x - 16.0, rect.center().y), egui::vec2(16.0, 16.0));
                    let close_resp = ui.interact(close_rect, ui.scope_id().with(("tab-close", i)), egui::Sense::click());
                    let hovered = resp.hovered() || close_resp.hovered();
                    if active {
                        ui.painter().rect_filled(rect, 0.0, if pal.dark { pal.current_line } else { Color32::from_rgb(0xFF, 0xFF, 0xFF) });
                        ui.painter().rect_filled(
                            egui::Rect::from_min_max(egui::pos2(rect.min.x, rect.max.y - 3.0), egui::pos2(rect.max.x, rect.max.y - 1.0)),
                            0.0,
                            pal.accent,
                        );
                    } else if hovered {
                        ui.painter().rect_filled(
                            rect.shrink2(egui::vec2(2.0, 4.0)),
                            5.0,
                            if pal.dark { pal.current_line } else { Color32::from_rgb(0xEB, 0xEC, 0xF0) },
                        );
                    }
                    chrome::file_badge(
                        ui.painter(),
                        egui::Rect::from_center_size(egui::pos2(rect.min.x + 18.0, rect.center().y), egui::vec2(14.0, 14.0)),
                        &self.tab_title(t),
                    );
                    let col = if t.doc.dirty { pal.accent } else { ui.visuals().text_color() };
                    ui.painter().text(egui::pos2(rect.min.x + 32.0, rect.center().y), egui::Align2::LEFT_CENTER, &title, font.clone(), col);
                    if let Some(h) = &hint {
                        ui.painter().text(egui::pos2(rect.min.x + 32.0 + tw + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, h, font.clone(), pal.muted);
                    }
                    if t.doc.is_read_only() {
                        let at = egui::Rect::from_min_size(egui::pos2(rect.min.x + 35.0 + tw + hw, rect.center().y - 5.5), egui::vec2(11.0, 11.0));
                        chrome::paint(ui.painter(), at, Icon::Lock, pal.muted);
                    }
                    if active || hovered {
                        if close_resp.hovered() {
                            ui.painter().rect_filled(close_rect.expand(2.0), 4.0, if pal.dark { pal.selection } else { Color32::from_rgb(0xDF, 0xE1, 0xE5) });
                        }
                        chrome::paint(ui.painter(), close_rect.shrink(2.0), Icon::Close, pal.muted);
                    }
                    if close_resp.clicked() || resp.middle_clicked() {
                        close = Some(i);
                    } else if resp.clicked() {
                        activate = Some(i);
                    }
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Tab, true, match &hint {
                        Some(h) => format!("{} — {h}", self.tab_title(t)),
                        None => self.tab_title(t),
                    }));
                    resp.context_menu(|ui| self.tab_menu(ui, i, &mut tab_act));
                    if let Some(p) = &t.path {
                        resp.on_hover_text(p.display().to_string());
                    }
                }
            });
        });
        // A wheel / trackpad scroll over the tabs moves them too.
        let mut offset = scrolled.state.clamped_offset().x;
        // Done once the scroll got there: a tab opened this frame widens the
        // row only next frame (the scroll area clamps to the old width).
        match bring {
            Some(want) if (offset - want).abs() > 1.0 => {
                offset = want;
                ui.ctx().request_repaint();
            }
            _ => {
                ui.ctx().data_mut(|d| d.insert_temp(shown_id, self.active));
            }
        }
        if overflow {
            let nav = egui::Rect::from_min_max(egui::pos2(bar.max.x - NAV_W, bar.min.y), bar.max);
            let mut nav_ui = ui.new_child(egui::UiBuilder::new().max_rect(nav.shrink2(egui::vec2(4.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
            nav_ui.spacing_mut().item_spacing.x = 2.0;
            // ‹: the tab cut off on the left (or the one before) comes into view.
            let before = starts.iter().rposition(|&x| x < offset - 0.5);
            if chrome::icon_button(&mut nav_ui, Icon::ChevronLeft, "Tabs before", before.is_some()).clicked()
                && let Some(i) = before
            {
                offset = starts[i];
            }
            // ›: the tab cut off on the right (or the one after).
            let after = starts.iter().zip(&widths).position(|(&x, &w)| x + w > offset + view_w + 0.5);
            if chrome::icon_button(&mut nav_ui, Icon::ChevronRight, "Tabs after", after.is_some()).clicked()
                && let Some(i) = after
            {
                offset = starts[i] + widths[i] - view_w;
            }
            // ▾: every open tab, the active one marked.
            let list = chrome::icon_button(&mut nav_ui, Icon::ChevronDown, "All open tabs", true);
            egui::Popup::menu(&list).show(|ui| {
                for (i, t) in self.tabs.iter().enumerate() {
                    let title = if i == self.active { format!("• {}", self.tab_title(t)) } else { self.tab_title(t) };
                    if crate::menu_items::text_item(ui, &title, true) {
                        activate = Some(i);
                        ui.close();
                    }
                }
            });
            // The tabs end where the buttons begin.
            ui.painter().line_segment([nav.left_top() + egui::vec2(0.0, 6.0), nav.left_bottom() - egui::vec2(0.0, 6.0)], egui::Stroke::new(1.0, pal.gutter_border));
        }
        ui.ctx().data_mut(|d| d.insert_temp(offset_id, offset.clamp(0.0, (total - view_w).max(0.0))));
        // The bar's height is taken in the parent (the tabs were drawn in a child).
        ui.allocate_rect(bar, egui::Sense::hover());
        if let Some(i) = activate {
            self.active = i;
        }
        if let Some(i) = close {
            self.close_tab(i);
        }
        if let Some(a) = tab_act {
            self.tab_apply(ui.ctx(), a);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let pal = palette();
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            // Breadcrumbs: project › dir › … › file
            if let Some(path) = self.tabs.get(self.active).and_then(|t| t.path.clone()) {
                let shown: Vec<String> = match self.project.as_ref().and_then(|p| path.strip_prefix(&p.root).ok().map(|r| (p, r))) {
                    Some((p, rel)) => std::iter::once(p.root.file_name().unwrap_or_default().to_string_lossy().into_owned())
                        .chain(rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()))
                        .collect(),
                    None => path.components().rev().take(3).collect::<Vec<_>>().into_iter().rev().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect(),
                };
                let n = shown.len();
                for (i, seg) in shown.iter().enumerate() {
                    if n > 6 && i > 1 && i < n - 3 {
                        if i == 2 {
                            ui.label(RichText::new("…").color(pal.muted));
                            chrome::icon(ui, Icon::ChevronRight, pal.muted, 10.0, "");
                        }
                        continue;
                    }
                    let last = i + 1 == n;
                    ui.label(if last { RichText::new(seg) } else { RichText::new(seg).color(pal.muted) });
                    if !last {
                        // Separator: a drawn chevron (not "›" from a font).
                        chrome::icon(ui, Icon::ChevronRight, pal.muted, 10.0, "");
                    }
                }
            }
            // Transient message (like IntelliJ's status text): fades after 8 s, never overlaps the right side.
            let now = ui.input(|i| i.time);
            if self.status_shown.0 != self.status {
                self.status_shown = (self.status.clone(), now);
            }
            if !self.status.is_empty() && now - self.status_shown.1 < 8.0 {
                ui.add_space(16.0);
                let room = (ui.available_width() - 520.0).max(0.0);
                ui.add_sized([room, 18.0], egui::Label::new(RichText::new(&self.status).small().color(pal.muted)).truncate());
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.add_space(6.0);
                // Text files only (not terminals, history, diagrams…).
                if let Some(t) = self.tabs.get(self.active).filter(|t| t.path.is_some() && t.hist.is_none() && t.owner.is_none()) {
                    if t.doc.is_read_only() {
                        chrome::icon(ui, Icon::Lock, ui.visuals().text_color(), 13.0, "Read-only").on_hover_text("Large file: read-only");
                    }
                    ui.label("4 spaces");
                    ui.label("UTF-8");
                    ui.label("LF");
                    ui.label(format!("{}:{}", t.ed.cursor.0 + 1, t.ed.cursor.1 + 1));
                    if let Storage::Mapped(m) = &t.doc.storage {
                        let p = m.progress();
                        if p < 1.0 {
                            ui.add(egui::ProgressBar::new(p).desired_width(110.0).text(format!("Indexing {:.0}%", p * 100.0)));
                        }
                    }
                    ui.label(RichText::new(format!("{} · {} lines", human_size(t.doc.len_bytes()), t.doc.line_count())).color(pal.muted));
                }
                self.module_status_items(ui);
                self.code_index_status(ui);
                self.code_index_suggestion(ui);
            });
        });
    }

    /// The code index in the status bar, like IntelliJ's "Indexing…": what it
    /// is doing, how much is indexed; a click opens the Code Index dialog
    /// (linked folders, Index now — a project too big to index on opening is
    /// indexed from there).
    fn code_index_status(&mut self, ui: &mut egui::Ui) {
        use crate::codeindex::Progress;
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let Some(state) = crate::codeindex::progress(&root) else { return };
        let pal = palette();
        let (text, tip) = match &state {
            Progress::Scanning => ("Code index: checking…".to_string(), "Looking for files changed since the last time.".to_string()),
            Progress::Indexing { done, total } => (format!("Indexing code {done}/{total}"), "Reading changed files into .kernway/index/ (symbols, uses, search).".to_string()),
            Progress::Ready { files, symbols } => {
                // What is in it: the project, and the linked folders (workspace.json).
                let linked = crate::codeindex::linked(&root);
                let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let scope = if linked.is_empty() { name } else { format!("{name} + {} linked: {}", linked.len(), linked.join(", ")) };
                (
                    format!("Code index: {}", code_index_ui::plural(*symbols, "symbol")),
                    format!("{files} files of {scope}, indexed in .kernway/index/code.db — agents use it through code_search, code_explore and code_symbols."),
                )
            }
            Progress::TooBig => (
                "Code index: off (large project)".to_string(),
                format!("More than {} files: not indexed on opening — Index now in the dialog (it is also built when an agent first asks).", crate::codeindex::AUTO_MAX_FILES),
            ),
            Progress::Failed(e) => ("Code index failed".to_string(), e.clone()),
        };
        let busy = matches!(state, Progress::Scanning | Progress::Indexing { .. });
        if busy {
            // The worker thread cannot wake the window: look again shortly.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
        }
        let colour = if matches!(state, Progress::Failed(_)) { ui.visuals().error_fg_color } else { pal.muted };
        let r = ui.add(egui::Label::new(RichText::new(text).small().color(colour)).sense(egui::Sense::click())).on_hover_text(format!("{tip}\n\nClick: what is indexed, linked folders, Index now."));
        if r.clicked() {
            self.open_code_index_form();
        }
    }

    fn bottom_window(&mut self, ui: &mut egui::Ui) {
        let module_title = self.layout.module_bottom.as_deref().map(|id| self.module_window_title(id)).unwrap_or_default();
        let title = match self.layout.bottom {
            BottomTab::Usages => "Usages",
            BottomTab::Module => module_title.as_str(),
        };
        let module = (self.layout.bottom == BottomTab::Module).then(|| self.layout.module_bottom.clone()).flatten();
        let maximized = self.layout.maximized == Some(state::Area::Bottom);
        let click = Self::tool_header(ui, title, Some(maximized), |ui| {
            if let Some(id) = &module {
                self.modules_tool_window_actions(id, ui);
            }
        });
        if self.apply_header(state::Area::Bottom, click) {
            return;
        }
        match self.layout.bottom {
            BottomTab::Usages => self.usages_window(ui),
            BottomTab::Module => {
                if let Some(id) = self.layout.module_bottom.clone() {
                    self.modules_tool_window_ui(&id, ui);
                }
            }
        }
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.22);
            crate::brand::hero(ui, 88.0);
            ui.add_space(28.0);
            // A project open: IntelliJ's empty-editor hints. None: open one.
            if self.project.is_some() {
                for n in [Nav::SearchEverywhere, Nav::File, Nav::RecentFiles] {
                    if welcome_action(ui, n.label().trim_end_matches('…'), &n.keys_text()) {
                        self.nav_do(n);
                    }
                }
            } else {
                if welcome_action(ui, "Open Folder…", "")
                    && let Some(p) = rfd::FileDialog::new().pick_folder()
                {
                    self.open_folder(p);
                }
                if welcome_action(ui, "Open File…", "")
                    && let Some(p) = rfd::FileDialog::new().pick_file()
                {
                    self.open_file(&p);
                }
            }
            // The modules' rows ("Start Debugging"…).
            let rows: Vec<(&'static str, crate::module::Command)> = self.module_commands().into_iter().filter(|(_, c)| c.menu == Some(crate::module::Menu::Welcome)).collect();
            for (m, c) in rows {
                let keys = c.keys.map(|(md, k)| crate::chrome::shortcut_text(md, k)).unwrap_or_default();
                if welcome_action(ui, &c.label, &keys) {
                    self.run_module_command(m, &c);
                }
            }
        });
    }
}

/// One borderless row on the welcome screen: action on the left, shortcut
/// right-aligned and muted, highlighted on hover. Returns `true` when clicked.
fn welcome_action(ui: &mut egui::Ui, label: &str, shortcut: &str) -> bool {
    let pal = palette();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(280.0, 30.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, ui.visuals().widgets.hovered.weak_bg_fill);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let font = egui::FontId::proportional(14.0);
    let y = rect.center().y;
    ui.painter().text(egui::pos2(rect.left() + 12.0, y), egui::Align2::LEFT_CENTER, label, font.clone(), pal.accent);
    ui.painter().text(egui::pos2(rect.right() - 12.0, y), egui::Align2::RIGHT_CENTER, shortcut, font, pal.muted);
    resp.clicked()
}

/// A name not used by any configuration yet ("Tomcat Server (2)").
/// Shortcut label: "⌘O" on macOS, "Ctrl+O" elsewhere (egui maps COMMAND to Ctrl).
fn key(k: &str, shift: bool) -> String {
    if cfg!(target_os = "macos") {
        format!("{}⌘{k}", if shift { "⇧" } else { "" })
    } else {
        format!("Ctrl+{}{k}", if shift { "Shift+" } else { "" })
    }
}

fn human_size(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 4 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.1} {}", U[i]) }
}

/// `KERNWAY_TRACE_REPAINT=1`: print to stderr which code asked for the
/// current frame (an idle window should not repaint at all).
fn trace_repaint(ctx: &egui::Context) {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var("KERNWAY_TRACE_REPAINT").is_ok_and(|v| v == "1"));
    if *ON {
        let causes = ctx.repaint_causes();
        if !causes.is_empty() {
            eprintln!("[repaint] {:?}", causes.iter().map(|c| c.to_string()).collect::<Vec<_>>());
        }
    }
}

impl eframe::App for App {
    /// Before any widget sees the frame's input: a space typed while an input
    /// method composes a word goes after that word (Vietnamese typing lost its spaces).
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.ime.reorder(&mut raw_input.events);
    }

    /// The window's own background: the theme's panel colour, not eframe's
    /// near-black — a gap between panels while one is being resized (or any
    /// spot not painted for a frame) never flashes black.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        palette().panel.to_normalized_gamma_f32()
    }

    /// Background work: results of debuggers, tasks, searches, agents, HTTP,
    /// databases, git, language servers and coverage. eframe calls this before
    /// every frame, and also when nothing is painted (window covered or
    /// minimized) but a thread asked for a repaint — so a hidden window keeps
    /// answering agents and following its debug sessions without repainting.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // The stall watchdog measures this work (and `ui`'s), not the time between.
        let _work = crate::applog::frame();
        self.modules_poll();
        // Switched to another application: save (IntelliJ "Save files when switching to a different application").
        let focused = ctx.input(|i| i.viewport().focused);
        if self.window_focused == Some(true) && focused == Some(false) {
            self.save_all("switched to another app");
        }
        // Back in kernway: files changed elsewhere meanwhile are reloaded (IntelliJ's sync on activation).
        let came_back = self.window_focused == Some(false) && focused == Some(true);
        if came_back {
            for i in 0..self.tabs.len() {
                self.reload_if_changed(i);
            }
        }
        // Files changed outside kernway go to Local History (on coming back, and now and then).
        self.history_tick(came_back);
        // The window in use is where agents' calls go when they name no project.
        if focused == Some(true) && self.window_focused != Some(true) {
            crate::automation::server::make_default();
        }
        if focused.is_some() {
            self.window_focused = focused;
        }
        self.poll_run();
        self.poll_find();
        self.automation_logic(ctx);
        if self.remote.poll() {
            ctx.request_repaint();
        }
        self.nav_poll();
        self.reformat_poll();
        self.insight_poll();
        // Opened with kernway from Finder / the Dock: a folder is a project, a file a tab.
        #[cfg(target_os = "macos")]
        for p in crate::macos_open::take() {
            if p.is_dir() {
                self.open_project(p);
            } else if let Some(i) = self.open_file(&p) {
                self.active = i;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let _work = crate::applog::frame();
        // Under every panel, the theme's panel colour: a gap while a panel is
        // being resized (its new width and the editor's edge meet a frame
        // later) shows that, never the window's black.
        ui.ctx().layer_painter(egui::LayerId::background()).rect_filled(ui.ctx().content_rect(), 0.0, palette().panel);
        let ctx = ui.ctx().clone();
        trace_repaint(&ctx);
        self.scratch_on_close_request(&ctx);
        self.automation_frame(&ctx);
        if let Some(t) = self.zoom_save_at {
            let now = ctx.input(|i| i.time);
            if now >= t {
                self.zoom_save_at = None;
                self.settings.save();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(t - now));
            }
        }
        self.shortcuts(&ctx);

        // A linked worktree says so (docs/WORKTREES.md W1): its repository,
        // branch and main checkout, before the file.
        // Any other project by its name, so windows are told apart.
        let named = self.project.as_ref().filter(|p| !scratch::is_scratch(&p.root)).and_then(|p| p.root.file_name()).map(|n| n.to_string_lossy().into_owned());
        let wt = match self.project.as_ref().and_then(|p| p.worktree.as_ref()) {
            Some(w) => format!(" — {}", w.label()),
            None => named.as_ref().map(|n| format!(" — {n}")).unwrap_or_default(),
        };
        let title = match self.tabs.get(self.active).and_then(|t| t.path.as_ref()) {
            Some(p) => format!("{}{wt} — {}", crate::brand::name(), p.display()),
            None if !wt.is_empty() => format!("{}{wt}", crate::brand::name()),
            None if self.quick.dir.is_some() => format!("{} — quick session (not saved)", crate::brand::name()),
            None => crate::brand::name().into(),
        };
        // Only when it changes: every viewport command asks for another
        // frame, so sending it each frame kept an idle window repainting.
        let key = egui::Id::unique("kernway-window-title");
        if ctx.data(|d| d.get_temp::<String>(key)).as_ref() != Some(&title) {
            ctx.data_mut(|d| d.insert_temp(key, title.clone()));
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
        // The Dock icon says the project too (its label cannot).
        #[cfg(target_os = "macos")]
        {
            let key = egui::Id::unique("kernway-dock-project");
            if ctx.data(|d| d.get_temp::<Option<String>>(key)).flatten() != named {
                ctx.data_mut(|d| d.insert_temp(key, named.clone()));
                let c = crate::chrome::name_color(named.as_deref().unwrap_or(""));
                crate::macos_dock::set_project(named.as_deref(), [c.r(), c.g(), c.b()]);
            }
        }

        let pal = palette();
        let bar = |fill| egui::Frame::new().fill(fill).inner_margin(egui::Margin::symmetric(6, 4));
        egui::Panel::top("main-toolbar").exact_size(40.0).frame(bar(pal.panel)).show(ui, |ui| self.main_toolbar(ui));
        egui::Panel::bottom("status").exact_size(26.0).frame(bar(pal.panel)).show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("stripe").exact_size(40.0).resizable(false).frame(egui::Frame::new().fill(pal.panel)).show(ui, |ui| self.tool_stripe(ui));
        // Right stripe + the open right tool window.
        egui::Panel::right("stripe-right").exact_size(40.0).resizable(false).frame(egui::Frame::new().fill(pal.panel)).show(ui, |ui| {
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                let specs = self.module_tool_windows(crate::module::Side::Right);
                self.stripe_modules(ui, &specs, &mut 0, i32::MAX);
            });
        });
        // A tool window expanded to fill the window: only it (and the stripes,
        // the status bar) — while it is still open.
        let still_open = |a: state::Area| match a {
            state::Area::Bottom => self.bottom_visible(),
            state::Area::Project => self.layout.show_project && self.project.is_some(),
            state::Area::ModuleLeft => self.layout.module_window.is_some(),
        };
        if self.layout.maximized.is_some_and(|a| !still_open(a)) {
            self.layout.maximized = None;
        }
        if let Some(area) = self.layout.maximized {
            egui::CentralPanel::no_frame().frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(4, 0))).show(ui, |ui| match area {
                state::Area::Bottom => self.bottom_window(ui),
                state::Area::Project => self.project_window(ui),
                state::Area::ModuleLeft => self.module_left_window(ui),
            });
            self.windows_over(&ctx);
            return;
        }
        let reset = self.layout.reset_size.take();
        if let Some(id) = self.layout.module_right.clone() {
            crate::theme::splitter_panel(ui, egui::Panel::right("right-tool")
                .default_size(400.0)
                .resizable(true)
                .frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(6, 4))), |ui| {
                    ui.set_min_width(ui.available_width());
                    self.modules_tool_window_ui(&id, ui);
                });
        }
        self.layout.one_side_panel();
        if self.layout.module_window.is_some() {
            // Collapse: its default width again, as the Project window.
            let panel = if reset == Some(state::Area::ModuleLeft) { left_panel().exact_size(300.0) } else { left_panel() };
            crate::theme::splitter_panel(ui, panel.frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(6, 4))), |ui| {
                // The panel keeps its width whatever its content (no jump when switching).
                ui.set_min_width(ui.available_width());
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("left-tool-window-right"), ui.max_rect().right()));
                self.module_left_window(ui);
            });
        }
        if self.layout.show_project && self.project.is_some() {
            // Collapse: its default width again (kept from then on, as dragged).
            let panel = if reset == Some(state::Area::Project) { left_panel().exact_size(300.0) } else { left_panel() };
            crate::theme::splitter_panel(ui, panel.frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(4, 0))), |ui| {
                // The panel keeps its width whatever its content (no jump when switching).
                ui.set_min_width(ui.available_width());
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("left-tool-window-right"), ui.max_rect().right()));
                self.project_window(ui)
            });
        }
        // Welcome state (nothing open, nothing running): no empty tool windows.
        if self.bottom_visible() {
            let panel = egui::Panel::bottom("bottom").resizable(true).default_size(crate::theme::BOTTOM_H).min_size(90.0);
            // Collapse: its default height again (kept from then on, as dragged).
            let panel = if reset == Some(state::Area::Bottom) { panel.exact_size(crate::theme::BOTTOM_H) } else { panel };
            crate::theme::splitter_panel(ui, panel.frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(4, 0))), |ui| self.bottom_window(ui));
        }
        egui::CentralPanel::no_frame().frame(egui::Frame::new().fill(pal.editor_bg)).show(ui, |ui| {
            if self.tabs.is_empty() {
                self.welcome(ui);
                return;
            }
            self.editor_tabs(ui);
            // The strip's × may have closed the last tab just now.
            if self.tabs.get(self.active).is_none() {
                self.active = self.tabs.len().saturating_sub(1);
                if self.tabs.is_empty() {
                    self.welcome(ui);
                    return;
                }
            }
            if self.tabs.get(self.active).is_some_and(|t| t.owner == Some(image_view::OWNER)) {
                self.image_tab(self.active, ui);
                return;
            }
            // A module's tab: the module draws it.
            if self.tabs.get(self.active).is_some_and(|t| t.owner.is_some()) {
                self.modules_tab_ui(self.active, ui);
                return;
            }
            if self.tabs.get(self.active).is_some_and(|t| t.hist.is_some()) {
                self.history_tab(ui);
                return;
            }
            self.find_bar(ui);
            let active = self.active;
            // A module that takes this kind of file adds its part (Markdown: the preview).
            let chrome = self.modules_editor_chrome(active, ui);
            if chrome == Some(crate::module::EditorChrome::Instead) {
                return;
            }
            // A module's part above the editor (a SQL file's toolbar and results) or not:
            // the keys are the same — completion's, the language server's, navigation's.
            self.nav_keys(ui);
            self.insight_keys(ui);
            self.completion_keys(ui);
            let (marks, hints, problems): (Vec<editor::Mark>, Vec<editor::Hint>, _) = (vec![], vec![], self.insight_problems(active));
            let _ = chrome;
            // SQL and HTTP files: the editor shows a problem's message itself; elsewhere the hover popup does.
            let problem_tips = matches!(self.tabs[active].lang, Lang::Sql | Lang::Http) || self.tabs[active].path.as_deref().and_then(crate::lsp::servers::Server::for_path).is_none();
            let mut hints = hints;
            // What the modules draw on this tab, with the core's.
            let md = self.modules_decorations(active);
            hints.extend(md.hints);
            let (mut marks, mut problems) = (marks, problems);
            marks.extend(md.marks);
            problems.extend(md.problems);
            let (stripes, scroll_marks, annotations) = (md.stripes, md.scroll_marks, md.annotations);
            // Where the caret is: Order › total (IntelliJ's breadcrumbs).
            self.structure_breadcrumbs(ui, active);
            self.templates_attach(active);
            let tab = &mut self.tabs[active];
            // Breakpoints and the line stopped at: the modules' (debug).
            let (bps, exec) = (md.breakpoints, md.exec_line);
            // The bulb: on the caret's line when it has an error or warning (files with a language server).
            let bulb = (!problem_tips)
                .then_some(tab.ed.cursor.0)
                .and_then(|l| problems.iter().filter(|p| p.line <= l && l <= p.end_line && p.severity <= editor::Severity::Warning).map(|p| p.severity).min().map(|s| (l, s)));
            let editor_rect = ui.available_rect_before_wrap();
            let deco = Decorations { lang: tab.lang, breakpoints: &bps, exec_line: exec, font_size: self.settings.font_size, marks: &marks, hints: &hints, problems: &problems, problem_tips, bulb, annotations: &annotations, stripes: &stripes, scroll_marks: &scroll_marks };
            let id = ("editor", tab.path.clone());
            let evs = editor::show(ui, id, &mut tab.doc, &mut tab.ed, &deco);
            for e in evs {
                match e {
                    EditorEvent::ToggleBreakpoint(l) => self.modules_gutter_event(active, crate::module::GutterEvent::Toggle(l)),
                    EditorEvent::ToggleBreakpointEnabled(l) => self.modules_gutter_event(active, crate::module::GutterEvent::ToggleEnabled(l)),
                    EditorEvent::EditBreakpoint { line, at } => self.modules_gutter_event(active, crate::module::GutterEvent::Edit { line, at }),
                    EditorEvent::GotoDeclaration => self.goto_declaration(active),
                    EditorEvent::Annotation(l) => self.modules_annotation_clicked(active, l),
                    EditorEvent::Bulb => self.insight_fixes_open(None),
                    EditorEvent::Hover(h) => {
                        // Not over a popup of the editor's own (Rename, templates).
                        let popup = self.rename.is_some() || self.templates.popup.is_some();
                        if !problem_tips && !popup {
                            self.insight_hover(h);
                        }
                    }
                    EditorEvent::Context(p) => {
                        self.comp.open = None;
                        self.editor_menu_at = Some(p);
                    }
                    EditorEvent::Zoom(f) => {
                        // Accumulate fractional wheel/pinch steps smoothly; persist on change.
                        let size = (self.settings.font_size * f).clamp(settings::MIN_FONT_SIZE, settings::MAX_FONT_SIZE);
                        self.settings.font_size = size;
                        self.zoom_save_at = Some(ui.input(|i| i.time) + 0.5);
                        self.status = format!("Font size: {:.1}", size);
                    }
                }
            }
            self.completion_after(ui);
            // The counter: files checked by a language server, or by xmllint (XML).
            self.insight_widget(ui, editor_rect, &problems);
        });
        self.windows_over(&ctx);
        // The main window's clicks of this frame (kernway's log).
        crate::applog::clicks(&ctx, "main");
        crate::applog::status(&self.status);
    }

    fn on_exit(&mut self) {
        // Whatever way the app ends (Cmd+Q, Dock ▸ Quit, the window's close button).
        self.save_all("quit");
        // A quick session nobody used leaves nothing behind.
        if let Some(d) = &self.quick.dir
            && self.scratch_work().is_empty()
        {
            let _ = std::fs::remove_dir_all(d);
        }
        self.nav_stop_all();
        crate::automation::server::stop();
        self.remote.stop();
        self.save_workspace_state();
        self.mods.events.push(host::ModuleEvent::Core(crate::module::Event::Quitting));
        // Quitting: no next frame, so the modules hear it now.
        self.modules_poll();
        // Claude Code and the terminals' shells, hung up just now, get their few
        // seconds to save, then are killed.
        crate::pty::wait_ended();
        // Adapters still running get a moment to end their programs, then are killed.
        crate::dap::transport::shutdown_adapters(std::time::Duration::from_millis(1500));
        // Modules ▸ Restart now: the same program on the same project, with the new choice.
        if self.mods.restart
            && let Ok(exe) = std::env::current_exe()
        {
            let mut cmd = studio_sys::process::command(exe);
            if let Some(p) = self.project.as_ref().filter(|p| !scratch::is_scratch(&p.root)) {
                cmd.arg(&p.root);
            }
            eprintln!("[modules] restarting: {cmd:?}");
            if let Err(e) = cmd.spawn() {
                eprintln!("[modules] restart failed: {e}");
            }
        }
    }
}

impl App {
    /// Go to Declaration (⌘B, Ctrl+click) in the tab at `i`: a module
    /// serving the file first, then the language server.
    fn goto_declaration(&mut self, i: usize) {
        if self.modules_goto_declaration(i) {
            // A module serving this file took it (SQL: the database module).
        } else if self.nav_server().is_some() {
            self.nav_ask(code_nav::Ask::Declaration);
        }
    }

    /// Go to Declaration in the active tab, as ⌘B does (tests).
    pub fn goto_declaration_for_test(&mut self) {
        self.goto_declaration(self.active);
    }
}

/// A tool-stripe button with a Lucide glyph (same look as the chrome icon buttons).
/// The left tool windows (Project, Database, HTTP, Remote Hosts, Commit)
/// share one place and one width, as in IntelliJ: switching between them
/// never moves the editor's edge, and long rows do not widen it.
fn left_panel() -> egui::Panel {
    egui::Panel::left("left-tool-window").default_size(300.0).size_range(200.0..=640.0).resizable(true)
}

/// What a tool window's title bar was clicked for.
#[derive(Clone, Copy, PartialEq)]
enum HeaderClick {
    None,
    Hide,
    /// Fill the whole window.
    Expand,
    /// Back to its place, at its default size.
    Collapse,
}

/// A new file for an unnamed tab: `<config>/scratches/scratch.txt`, `scratch_2.txt`, …
fn scratch_file() -> Option<PathBuf> {
    let dir = crate::settings::config_dir()?.join("scratches");
    std::fs::create_dir_all(&dir).ok()?;
    (1..10_000).map(|n| dir.join(if n == 1 { "scratch.txt".to_string() } else { format!("scratch_{n}.txt") })).find(|p| !p.exists())
}
