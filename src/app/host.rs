//! The core's side of the module API: `App` as the [`Host`] modules ask,
//! and the places the shell calls the modules' hooks.
//!
//! A hook gets `&mut dyn Host` — the app itself — so while hooks run, the
//! modules are taken out of the app (`std::mem::take`) and put back after:
//! a module never sees another module's state, only what `Host` offers.

use super::App;
use crate::highlight::Lang;
use crate::module::{Command, ContextAt, Decor, EditorChrome, Event, FileDialog, Host, McpReply, Menu, Module, Side, StatusItem, TabId, ToolWindow};
use eframe::egui::{self, RichText};
use serde_json::Value as J;
use std::path::{Path, PathBuf};

/// What happened that modules hear about at the next frame (a hook runs
/// with the modules taken out of the app, so it cannot tell them itself).
pub(super) enum ModuleEvent {
    QuickSessionStarted,
    ToolWindowOpened(String),
    /// Keep the modules' state of the project at this folder (it is being left).
    SaveState(PathBuf),
    /// The project at this folder was opened: give the modules what they kept.
    RestoreState(PathBuf),
    /// Something every module hears ([`Module::on_event`]).
    Core(Event),
}

/// The modules that can be loaded: each one's `requires` are there (else it
/// is left out, and why is logged). Repeated until nothing more drops out.
pub(super) fn loadable(mut mods: Vec<Box<dyn Module>>) -> Vec<Box<dyn Module>> {
    loop {
        let ids: Vec<&'static str> = mods.iter().map(|m| m.id()).collect();
        let before = mods.len();
        mods.retain(|m| {
            let missing: Vec<&str> = m.requires().into_iter().filter(|r| !ids.contains(r)).collect();
            if !missing.is_empty() {
                eprintln!("[modules] {} not loaded: it needs {}", m.id(), missing.join(", "));
            }
            missing.is_empty()
        });
        if mods.len() == before {
            return mods;
        }
    }
}

/// The core's own shortcuts: a module's command may not take one.
pub(super) fn core_keys() -> Vec<(egui::Modifiers, egui::Key)> {
    use egui::{Key, Modifiers as M};
    let cmd = M::COMMAND;
    let mut v: Vec<(M, Key)> = super::search_keys::Nav::ALL.iter().flat_map(|n| n.keys()).collect();
    v.extend(super::refactor_keys::Refactor::ALL.iter().map(|r| r.key()));
    v.extend(crate::editor::EditAct::ALL.iter().map(|a| a.key()));
    v.extend([super::templates_ui::surround_key(), super::templates_ui::insert_key()]);
    v.extend([
        (cmd, Key::S),
        (cmd | M::SHIFT, Key::S),
        (cmd | M::ALT, Key::L),
        (cmd, Key::Plus),
        (cmd, Key::Equals),
        (cmd | M::SHIFT, Key::Equals),
        (cmd, Key::Minus),
        (cmd | M::ALT, Key::Num0),
        (cmd, Key::W),
        (cmd, Key::N),
        (cmd | M::SHIFT, Key::N),
        (cmd, Key::Z),
        (cmd | M::SHIFT, Key::Z),
        (cmd, Key::C),
        (cmd, Key::V),
        (cmd, Key::X),
        (cmd, Key::A),
        (cmd, Key::Q),
        (cmd, Key::Comma),
    ]);
    v
}

impl App {
    fn tab_by_id(&self, id: TabId) -> Option<&super::Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Run `f` on every module, with the app as their host.
    pub(super) fn with_modules<R>(&mut self, mut f: impl FnMut(&mut dyn Module, &mut App) -> Option<R>) -> Option<R> {
        let mut i = 0;
        while i < self.mods.list.len() {
            if let Some(r) = self.with_module_at(i, &mut f) {
                return Some(r);
            }
            i += 1;
        }
        None
    }

    /// Lend the module at `i` to `f`; the others stay in the app, so a hook
    /// can call them ([`Host::call`]). While it is out a placeholder holds its place.
    fn with_module_at<R>(&mut self, i: usize, f: &mut impl FnMut(&mut dyn Module, &mut App) -> Option<R>) -> Option<R> {
        // Known while a module is lent out.
        self.mods.specs();
        self.mods.links();
        // A placeholder: that module is out already (it is the one asking).
        if self.mods.list.get(i)?.id().is_empty() {
            return None;
        }
        self.mods.out += 1;
        let token = LENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut m = std::mem::replace(&mut self.mods.list[i], Box::new(Lent(token)));
        let out = f(m.as_mut(), self);
        // Back in its place (a hook may have added or removed modules: found by its placeholder).
        let at = self.mods.list.iter_mut().position(|x| x.as_any_mut().downcast_ref::<Lent>().is_some_and(|l| l.0 == token));
        match at {
            Some(j) => self.mods.list[j] = m,
            None => self.mods.list.push(m),
        }
        self.mods.out -= 1;
        out
    }

    /// Lend the module `id` to `f` (`None`: not loaded, or it is the one asking).
    fn with_module<R>(&mut self, id: &str, mut f: impl FnMut(&mut dyn Module, &mut App) -> R) -> Option<R> {
        let i = self.mods.list.iter().position(|m| m.id() == id)?;
        self.with_module_at(i, &mut |m, app| Some(f(m, app)))
    }


    /// The editor tab at `i`: does a module take it (Markdown…)?
    pub(super) fn modules_editor_chrome(&mut self, i: usize, ui: &mut egui::Ui) -> Option<EditorChrome> {
        let id = self.tabs.get(i)?.id;
        self.with_modules(|m, app| m.editor_chrome(id, ui, app))
    }

    /// Every frame: what happened since (events), then the modules' background work.
    pub(super) fn modules_poll(&mut self) {
        for ev in std::mem::take(&mut self.mods.events) {
            match &ev {
                ModuleEvent::SaveState(root) => {
                    self.mods.save_state(root);
                    continue;
                }
                ModuleEvent::RestoreState(root) => {
                    self.modules_restore_state(root);
                    continue;
                }
                _ => {}
            }
            self.with_modules::<()>(|m, app| {
                match &ev {
                    ModuleEvent::QuickSessionStarted => m.quick_session_started(app),
                    ModuleEvent::ToolWindowOpened(id) => {
                        if m.tool_windows().iter().any(|w| w.id == id) {
                            m.tool_window_opened(id, app);
                        }
                    }
                    ModuleEvent::Core(e) => m.on_event(e, app),
                    ModuleEvent::SaveState(_) | ModuleEvent::RestoreState(_) => {}
                }
                None
            });
        }
        // Another tab shown: the modules hear it at once (this frame).
        let shown = self.tabs.get(self.active).map(|t| t.id);
        if shown != self.mods.last_tab {
            self.mods.last_tab = shown;
            if let Some(t) = shown {
                self.with_modules::<()>(|m, app| {
                    m.on_event(&Event::TabActivated(t), app);
                    None
                });
            }
        }
        // Commands whose tool answers later: an error is shown when it comes.
        let waits = std::mem::take(&mut self.mods.cmd_waits);
        for (module, token, until, label) in waits {
            match self.modules_mcp_wait(module, token) {
                Some(Ok(v)) => self.command_done(&label, Ok(v)),
                Some(Err(e)) => self.command_done(&label, Err(e)),
                None if std::time::Instant::now() > until => self.status = format!("{label}: no answer"),
                None => self.mods.cmd_waits.push((module, token, until, label)),
            }
        }
        self.with_modules::<()>(|m, app| {
            m.poll(app);
            None
        });
    }


    /// Give the modules what they kept for the project at `root` (see [`Self::modules_save_state`]).
    pub(super) fn modules_restore_state(&mut self, root: &Path) {
        if self.mods.out > 0 {
            self.mods.events.push(ModuleEvent::RestoreState(root.to_path_buf()));
            return;
        }
        let Some(ws) = crate::workspace::ProjectDir::new(root).read(crate::workspace::WORKSPACE) else { return };
        self.with_modules::<()>(|m, app| {
            if let Some(st) = ws["modules"].get(m.id()) {
                m.restore_state(st, root, app);
            }
            None
        });
    }

    /// Every module's commands, with the module they belong to.
    pub(super) fn module_commands(&self) -> Vec<(&'static str, Command)> {
        self.mods.list.iter().flat_map(|m| m.commands().into_iter().map(move |c| (m.id(), c))).collect()
    }

    /// Run a module's command: its tool, called as an agent would (the person
    /// asked for it, so nothing is asked again).
    pub(super) fn run_module_command(&mut self, module: &'static str, c: &Command) {
        let label = c.label.clone();
        let reply = self.with_modules(|m, app| if m.id() == module { Some(m.mcp_call(c.tool, &c.args, app)) } else { None });
        match reply.flatten() {
            None => self.status = format!("{label}: `{}` is not a tool of {module}", c.tool),
            Some(McpReply::Done(r)) => self.command_done(&label, r),
            Some(McpReply::Later { token, timeout }) => self.mods.cmd_waits.push((module, token, std::time::Instant::now() + timeout, label)),
        }
    }

    /// A command's answer: errors go to the status bar (as do "status" messages).
    fn command_done(&mut self, label: &str, r: Result<J, String>) {
        match r {
            Err(e) => self.status = format!("{label}: {e}"),
            Ok(v) => {
                if let Some(s) = v["status"].as_str() {
                    self.status = s.to_string();
                }
            }
        }
    }

    /// The modules' items for a right-click menu at `at`.
    pub(super) fn module_context_items(&self, at: &ContextAt) -> Vec<(&'static str, Command)> {
        let host: &dyn Host = self;
        self.mods.list.iter().flat_map(|m| m.context_menu(at, host).into_iter().map(move |c| (m.id(), c))).collect()
    }

    /// Draw the modules' items of a right-click menu; the one clicked.
    pub(super) fn module_menu_items(ui: &mut egui::Ui, items: &[(&'static str, Command)]) -> Option<(&'static str, Command)> {
        if items.is_empty() {
            return None;
        }
        ui.separator();
        let mut out = None;
        Self::grouped_items(ui, items, &mut |ui, m, c| {
            let clicked = ui
                .add_enabled_ui(c.enabled, |ui| match c.icon {
                    Some(i) => crate::menu_items::chrome_menu_item(ui, i, &c.label),
                    None => crate::menu_items::text_item(ui, &c.label, true),
                })
                .inner;
            if clicked {
                out = Some((m, c.clone()));
                ui.close();
            }
        });
        out
    }

    /// Draw `items` in order, those naming a submenu grouped under it (at the
    /// place of the first one).
    fn grouped_items(ui: &mut egui::Ui, items: &[(&'static str, Command)], draw: &mut dyn FnMut(&mut egui::Ui, &'static str, &Command)) {
        let mut done: Vec<&str> = vec![];
        for (m, c) in items {
            match c.submenu {
                None => draw(ui, m, c),
                Some(sub) if !done.contains(&sub) => {
                    done.push(sub);
                    crate::chrome::submenu_row(ui, crate::chrome::Lead::Gap, sub, |ui| {
                        for (m, c) in items.iter().filter(|(_, c)| c.submenu == Some(sub)) {
                            draw(ui, m, c);
                        }
                    });
                }
                Some(_) => {}
            }
        }
    }

    /// The menu bar: the modules' commands listed in `menu`.
    pub(super) fn menu_bar_module_items(&mut self, ui: &mut egui::Ui, menu: Menu) {
        let items: Vec<(&'static str, Command)> = self.module_commands().into_iter().filter(|(_, c)| c.menu == Some(menu)).collect();
        if items.is_empty() {
            return;
        }
        if matches!(menu, Menu::File | Menu::View | Menu::Code | Menu::Navigate | Menu::Run) {
            ui.separator();
        }
        let mut run = None;
        Self::grouped_items(ui, &items, &mut |ui, m, c| {
            let text = match c.keys {
                Some((md, k)) => format!("{}   {}", c.label, crate::chrome::shortcut_text(md, k)),
                None => c.label.clone(),
            };
            let clicked = ui
                .add_enabled_ui(c.enabled, |ui| match c.icon {
                    Some(i) => crate::menu_items::chrome_menu_item(ui, i, &text),
                    None => ui.button(text).clicked(),
                })
                .inner;
            if clicked {
                ui.close();
                run = Some((m, c.clone()));
            }
        });
        if let Some((m, c)) = run {
            self.run_module_command(m, &c);
        }
    }

    /// Tools (Downloaded Tools…, then what the modules list there), then
    /// the modules' own menus, in the order they first appear.
    pub(super) fn menu_bar_module_menus(&mut self, ui: &mut egui::Ui) {
        let cmds = self.module_commands();
        crate::chrome::submenu_row(ui, crate::chrome::Lead::Text, "Tools", |ui| {
            if ui.button("Downloaded Tools…").on_hover_text("The language servers and debuggers kernway downloaded: their size, delete what you no longer use").clicked() {
                ui.close();
                self.open_tools_dialog();
            }
            if cmds.iter().any(|(_, c)| c.menu == Some(Menu::Tools)) {
                ui.separator();
                self.menu_bar_module_items(ui, Menu::Tools);
            }
        });
        let mut own: Vec<&'static str> = vec![];
        for (_, c) in &cmds {
            if let Some(Menu::Own(n)) = c.menu
                && !own.contains(&n)
            {
                own.push(n);
            }
        }
        for n in own {
            crate::chrome::submenu_row(ui, crate::chrome::Lead::Text, n, |ui| self.menu_bar_module_items(ui, Menu::Own(n)));
        }
    }

    /// The modules' buttons on the main toolbar (drawn right to left, beside Search).
    pub(super) fn module_toolbar(&mut self, ui: &mut egui::Ui) {
        let items: Vec<(&'static str, Command)> = self.mods.list.iter().flat_map(|m| m.toolbar().into_iter().map(move |c| (m.id(), c))).collect();
        for (m, c) in items {
            let Some(icon) = c.icon else { continue };
            let tip = match c.keys {
                Some((md, k)) => format!("{}  {}", c.label, crate::chrome::shortcut_text(md, k)),
                None => c.label.clone(),
            };
            if crate::chrome::icon_button(ui, icon, &tip, c.enabled).clicked() {
                self.run_module_command(m, &c);
            }
        }
        self.with_modules::<()>(|m, app| {
            m.toolbar_ui(ui, app);
            None
        });
    }

    /// The modules' status bar items (drawn right to left).
    pub(super) fn module_status_items(&mut self, ui: &mut egui::Ui) {
        let host: &dyn Host = self;
        let items: Vec<(&'static str, StatusItem)> = self.mods.list.iter().flat_map(|m| m.status_items(host).into_iter().map(move |s| (m.id(), s))).collect();
        let pal = crate::theme::palette();
        for (m, s) in items {
            // The icon is painted in the room the leading spaces leave.
            let text = if s.icon.is_some() { format!("     {}", s.text) } else { s.text.clone() };
            let r = match &s.command {
                Some(_) => ui.add(egui::Button::new(text).frame(false)).on_hover_cursor(egui::CursorIcon::PointingHand),
                None => ui.label(text),
            };
            if let Some(i) = s.icon {
                let at = egui::Rect::from_min_size(egui::pos2(r.rect.min.x + 1.0, r.rect.center().y - 6.0), egui::vec2(12.0, 12.0));
                crate::chrome::paint(ui.painter(), at, i, pal.muted);
            }
            let r = if s.tip.is_empty() { r } else { r.on_hover_text(s.tip.as_str()) };
            if r.clicked()
                && let Some(c) = &s.command
            {
                self.run_module_command(m, c);
            }
        }
    }

    /// The modules' shortcuts (after the core's: a key the core took is gone).
    /// The modules' shortcuts. A widget that has the keyboard (a terminal) keeps
    /// the Ctrl keys (⌃D…); a tab using function keys itself (a file
    /// commander) keeps F1–F12; a command that cannot run now leaves its key.
    pub(super) fn module_shortcuts(&mut self, ctx: &egui::Context) {
        let claimed = self.mods.keys_claimed_at.is_some_and(|at| ctx.cumulative_pass_nr() <= at + 1);
        let tab_keys = self.active_tab_takes_keys();
        let fkey = |k: egui::Key| matches!(k, egui::Key::F1 | egui::Key::F2 | egui::Key::F3 | egui::Key::F4 | egui::Key::F5 | egui::Key::F6 | egui::Key::F7 | egui::Key::F8 | egui::Key::F9 | egui::Key::F10 | egui::Key::F11 | egui::Key::F12);
        for (m, c) in self.module_commands() {
            if let Some((md, k)) = c.keys
                && c.enabled
                && !(claimed && md.ctrl)
                && !(tab_keys && fkey(k))
                && ctx.input_mut(|i| crate::chrome::consume_exact(i, md, k))
            {
                self.run_module_command(m, &c);
            }
        }
    }

    /// A click on the annotation column of the editor tab at `i` (every module
    /// hears it; the one that drew the column acts).
    pub(super) fn modules_annotation_clicked(&mut self, i: usize, line: usize) {
        let Some(id) = self.tabs.get(i).map(|t| t.id) else { return };
        self.with_modules::<()>(|m, app| {
            m.annotation_clicked(id, line, app);
            None
        });
    }

    /// The Project tree's red marks from the modules: path → the reasons.
    pub(super) fn modules_tree_marks(&self) -> std::collections::HashMap<PathBuf, Vec<String>> {
        let host: &dyn Host = self;
        let mut out: std::collections::HashMap<PathBuf, Vec<String>> = Default::default();
        for m in &self.mods.list {
            for (p, why) in m.tree_marks(host) {
                out.entry(p).or_default().push(why);
            }
        }
        out
    }

    /// A click in the gutter of the editor tab at `i` (every module hears it).
    pub(super) fn modules_gutter_event(&mut self, i: usize, e: crate::module::GutterEvent) {
        let Some(id) = self.tabs.get(i).map(|t| t.id) else { return };
        self.with_modules::<()>(|m, app| {
            m.gutter_event(id, e, app);
            None
        });
    }

    /// The completion list of the modules for the editor tab at `i`
    /// (`None`: no module serves it).
    pub(super) fn modules_completions(&mut self, i: usize, ask: &crate::module::CompletionAsk) -> Option<crate::module::Completion> {
        let id = self.tabs.get(i)?.id;
        self.with_modules(|m, app| m.completions(id, ask, app))
    }

    /// Go to Declaration by a module serving the editor tab at `i`: true = taken.
    pub(super) fn modules_goto_declaration(&mut self, i: usize) -> bool {
        let Some(id) = self.tabs.get(i).map(|t| t.id) else { return false };
        self.with_modules(|m, app| m.goto_declaration(id, app).then_some(())).is_some()
    }

    /// May the project be left now? Every module is asked; the first that
    /// says no asks the person and continues the leaving itself.
    pub(super) fn modules_may_leave(&mut self, leave: &crate::module::Leave) -> bool {
        self.with_modules(|m, app| (!m.may_leave(leave, app)).then_some(())).is_none()
    }

    /// Does a module hold something to ask about before quitting (macOS Quit guard)?
    #[cfg(target_os = "macos")]
    pub(super) fn modules_hold_leave(&self) -> bool {
        self.mods.list.iter().any(|m| m.holds_leave())
    }

    /// What the modules draw on the editor tab at `i`, together.
    pub(super) fn modules_decorations(&mut self, i: usize) -> Decor {
        let Some(id) = self.tabs.get(i).map(|t| t.id) else { return Decor::default() };
        let mut all = Decor::default();
        self.with_modules::<()>(|m, app| {
            let d = m.decorations(id, app);
            all.problems.extend(d.problems);
            all.hints.extend(d.hints);
            all.marks.extend(d.marks);
            all.stripes.extend(d.stripes);
            all.scroll_marks.extend(d.scroll_marks);
            all.annotations.extend(d.annotations);
            all.breakpoints.extend(d.breakpoints);
            all.exec_line = all.exec_line.or(d.exec_line);
            None
        });
        all
    }

    /// Take a module out (a person turned it off; tests of kernway without it).
    /// Modules that need it go too. Its tools stay listed but answer that it is not loaded.
    pub fn remove_module(&mut self, id: &str) -> bool {
        let before = self.mods.list.len();
        self.mods.list.retain(|m| m.id() != id);
        self.mods.specs = Default::default();
        self.mods.links = Default::default();
        if self.mods.list.len() == before {
            return false;
        }
        let gone = |w: &Option<String>| w.as_deref().is_some_and(|w| w == id || w.starts_with(&format!("{id}-")));
        if gone(&self.layout.module_window) {
            self.layout.module_window = None;
        }
        if gone(&self.layout.module_right) {
            self.layout.module_right = None;
        }
        if gone(&self.layout.module_bottom) {
            self.layout.module_bottom = None;
            if self.layout.bottom == super::BottomTab::Module {
                self.layout.show_bottom = false;
            }
        }
        self.mods.list = loadable(std::mem::take(&mut self.mods.list));
        true
    }

    /// The ids of the modules loaded.
    pub fn module_ids(&self) -> Vec<&'static str> {
        self.mods.list.iter().map(|m| m.id()).collect()
    }

    /// The modules' tool windows on one side, in stripe order.
    pub(super) fn module_tool_windows(&self, side: Side) -> Vec<ToolWindow> {
        let mut v: Vec<ToolWindow> = self.mods.specs().iter().filter(|w| w.side == side).cloned().collect();
        v.sort_by_key(|w| w.order);
        v
    }

    /// A stripe: the module icons placed before `limit` (the next core icon's order).
    pub(super) fn stripe_modules(&mut self, ui: &mut egui::Ui, specs: &[ToolWindow], next: &mut usize, limit: i32) {
        while let Some(w) = specs.get(*next).filter(|w| w.order < limit) {
            *next += 1;
            let on = self.module_window_open(w.id);
            if crate::chrome::icon_button_sized(ui, w.icon, &w.tip, true, on, 30.0).clicked() {
                if on {
                    self.close_module_window(w.id);
                } else {
                    self.open_module_window(w.id);
                }
            }
        }
    }


    /// The side of a module's tool window.
    fn module_window_side(&self, id: &str) -> Option<Side> {
        self.mods.specs().iter().find(|w| w.id == id).map(|w| w.side)
    }

    /// Is a module's tool window on screen?
    pub(super) fn module_window_open(&self, id: &str) -> bool {
        match self.module_window_side(id) {
            Some(Side::Left) => self.layout.module_window.as_deref() == Some(id),
            Some(Side::Bottom) => self.bottom_visible() && self.layout.bottom == super::BottomTab::Module && self.layout.module_bottom.as_deref() == Some(id),
            Some(Side::Right) => self.layout.module_right.as_deref() == Some(id),
            None => false,
        }
    }

    fn close_module_window(&mut self, id: &str) {
        match self.module_window_side(id) {
            Some(Side::Left) => self.layout.module_window = None,
            Some(Side::Bottom) => {
                self.layout.show_bottom = false;
                self.layout.bottom_by_user = false;
            }
            Some(Side::Right) => self.layout.module_right = None,
            None => {}
        }
    }

    /// Open a module's tool window: its side's other window closes (one at a
    /// time, as in IntelliJ), core or module.
    fn open_module_window(&mut self, id: &str) {
        match self.module_window_side(id) {
            Some(Side::Left) => {
                self.layout.show_project = false;
                self.layout.side_prev = false;
                self.layout.module_window = Some(id.to_string());
            }
            Some(Side::Bottom) => {
                self.layout.module_bottom = Some(id.to_string());
                self.layout.bottom = super::BottomTab::Module;
                self.layout.show_bottom = true;
                self.layout.bottom_by_user = true;
            }
            Some(Side::Right) => {
                self.layout.module_right = Some(id.to_string());
            }
            None => return,
        }
        self.mods.events.push(ModuleEvent::ToolWindowOpened(id.to_string()));
    }

    /// The title of a module's tool window: its tooltip up to " — ".
    pub(super) fn module_window_title(&self, id: &str) -> String {
        let tip = self.mods.specs().iter().find(|w| w.id == id).map(|w| w.tip.clone()).unwrap_or_default();
        tip.split(" — ").next().unwrap_or_default().to_string()
    }

    /// Is `id` a module's tool window?
    pub(super) fn is_module_window(&self, id: &str) -> bool {
        self.mods.specs().iter().any(|w| w.id == id)
    }

    /// Open a module's tool window by id (MCP show_tool_window, menus): false = no such window.
    pub(super) fn show_module_window(&mut self, id: &str) -> bool {
        if !self.is_module_window(id) {
            return false;
        }
        if !self.module_window_open(id) {
            self.open_module_window(id);
        }
        true
    }

    pub(super) fn modules_tool_window_ui(&mut self, id: &str, ui: &mut egui::Ui) {
        self.with_modules::<()>(|m, app| {
            if m.tool_windows().iter().any(|w| w.id == id) {
                m.tool_window_ui(id, ui, app);
                return Some(());
            }
            None
        });
    }

    /// A module tool window's title-bar buttons.
    pub(super) fn modules_tool_window_actions(&mut self, id: &str, ui: &mut egui::Ui) {
        self.with_modules::<()>(|m, app| {
            if m.tool_windows().iter().any(|w| w.id == id) {
                m.tool_window_actions(id, ui, app);
                return Some(());
            }
            None
        });
    }

    /// Draw the module tab at `i`.
    pub(super) fn modules_tab_ui(&mut self, i: usize, ui: &mut egui::Ui) {
        let Some((id, owner)) = self.tabs.get(i).and_then(|t| Some((t.id, t.owner?))) else { return };
        self.with_modules(|m, app| (m.id() == owner).then(|| m.tab_ui(id, ui, app)));
    }

    /// The active tab uses keys itself (an SFTP list's function keys, an ER
    /// diagram's zoom): asked of every module, for its own tabs and for files
    /// it draws instead of the editor.
    pub(super) fn active_tab_takes_keys(&self) -> bool {
        let Some(t) = self.tabs.get(self.active) else { return false };
        self.mods.list.iter().any(|m| m.tab_takes_keys(t.id))
    }

    /// A tab's title: its module's for a module tab.
    pub(super) fn tab_title(&self, t: &super::Tab) -> String {
        t.owner.and_then(|o| self.mods.list.iter().find(|m| m.id() == o)).and_then(|m| m.tab_title(t.id)).unwrap_or_else(|| t.title())
    }

    /// Two tabs with the same title (`data.csv` and `bad/data.csv`): the
    /// folder each is in, shown after it as IntelliJ does. None when the
    /// title is unique.
    pub(super) fn tab_hint(&self, i: usize) -> Option<String> {
        let t = self.tabs.get(i)?;
        let title = self.tab_title(t);
        let path = t.path.as_ref()?;
        if !self.tabs.iter().enumerate().any(|(j, o)| j != i && self.tab_title(o) == title) {
            return None;
        }
        let parent = path.parent()?;
        let root = self.project.as_ref().map(|p| p.root.as_path());
        let rel = root.and_then(|r| parent.strip_prefix(r).ok()).map(|r| r.to_string_lossy().into_owned());
        Some(match rel {
            Some(r) if !r.is_empty() => r,
            // At the project's root: its folder's name.
            _ => parent.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        })
    }

    pub(super) fn modules_tab_closed(&mut self, owner: &'static str, id: TabId) {
        self.with_modules::<()>(|m, app| {
            if m.id() == owner {
                m.tab_closed(id, app);
            }
            None
        });
    }

    pub(super) fn modules_dialogs(&mut self, ctx: &egui::Context) {
        self.with_modules::<()>(|m, app| {
            m.dialogs(ctx, app);
            None
        });
    }

    /// An agent's call: the module whose tool it is, and its answer.
    pub(super) fn modules_mcp_call(&mut self, tool: &str, args: &J) -> Option<(&'static str, McpReply)> {
        self.with_modules(|m, app| m.mcp_call(tool, args, app).map(|r| (m.id(), r)))
    }

    /// A pending answer of module `module`.
    pub(super) fn modules_mcp_wait(&mut self, module: &'static str, token: u64) -> Option<Result<J, String>> {
        self.with_modules(|m, app| if m.id() == module { m.mcp_wait(token, app) } else { None })
    }

    pub(super) fn modules_mcp_timeout(&mut self, module: &'static str, token: u64) -> Option<Result<J, String>> {
        self.with_module(module, |m, app| m.mcp_timeout(token, app)).flatten()
    }

    /// The modules' quick-session work that would be lost.
    pub(super) fn modules_quick_session_work(&self) -> Vec<String> {
        self.mods.list.iter().flat_map(|m| m.quick_session_work()).collect()
    }

    /// Add a module — the way in for every module not built in (later: loaded
    /// at run time). It must meet the module standard (`module::conformance`),
    /// else it is refused with the reasons; its MCP tools are listed to agents.
    pub fn add_module(&mut self, m: Box<dyn Module>) -> Result<(), Vec<String>> {
        let mut problems = crate::module::conformance(m.as_ref());
        if self.mods.list.iter().any(|x| x.id() == m.id()) {
            problems.push(format!("a module `{}` is already loaded", m.id()));
        }
        let mut taken: Vec<&str> = crate::automation::core_registry().iter().map(|t| t.name).collect();
        let loaded: Vec<crate::module::McpTool> = self.mods.list.iter().flat_map(|x| x.mcp_tools()).collect();
        taken.extend(loaded.iter().map(|t| t.name));
        for t in m.mcp_tools() {
            if taken.contains(&t.name) {
                problems.push(format!("tool `{}` is already taken", t.name));
            }
        }
        for r in m.requires() {
            if !self.mods.list.iter().any(|x| x.id() == r) {
                problems.push(format!("it needs module `{r}`, which is not loaded"));
            }
        }
        let core_keys = core_keys();
        let other_keys: Vec<_> = self.module_commands().into_iter().filter_map(|(_, c)| c.keys).collect();
        for c in m.commands() {
            if let Some(k) = c.keys {
                if core_keys.contains(&k) {
                    problems.push(format!("command `{}`: {} is one of kernway's shortcuts", c.label, crate::chrome::shortcut_text(k.0, k.1)));
                } else if other_keys.contains(&k) {
                    problems.push(format!("command `{}`: {} is another module's shortcut", c.label, crate::chrome::shortcut_text(k.0, k.1)));
                }
            }
        }
        if !problems.is_empty() {
            return Err(problems);
        }
        crate::automation::register_module_tools(m.mcp_tools());
        self.mods.list.push(m);
        self.mods.specs = Default::default();
        self.mods.links = Default::default();
        Ok(())
    }

    /// The Modules dialog: every module loaded, its version and who signed it.
    pub(super) fn modules_dialog_ui(&mut self, ctx: &egui::Context) {
        use crate::dialog::{self, Outcome, Role, Size};
        use crate::module::sign::Trust;
        if !self.layout.modules_dialog {
            return;
        }
        let pal = crate::theme::palette();
        let rows = self.module_rows();
        let mut disabled = self.settings.disabled_modules.clone();
        // Changed since kernway started (ticking a box and unticking it again is no change).
        let same = |a: &[String], b: &[String]| a.iter().all(|x| b.contains(x)) && b.iter().all(|x| a.contains(x));
        let pending = !same(&disabled, &self.mods.disabled_at_start);
        let buttons: &[(&str, Role)] = if pending { &[("Later", Role::Normal), ("Restart now", Role::Primary)] } else { &[("Close", Role::Primary)] };
        let out = dialog::show(ctx, "modules", "Modules", Size::Large, buttons, &[true, true], |_| {}, |ui| {
            ui.label(RichText::new("Untick a module to leave it out: it is not loaded at the next start, nor the modules that need it. kernway itself (editor, project, search…) always runs.").color(pal.muted));
            if pending {
                crate::chrome::icon_label(ui, crate::chrome::Icon::Warning, pal.attention, RichText::new("Changes apply when kernway restarts: Restart now saves everything and opens this project again.").color(pal.attention));
            }
            ui.add_space(8.0);
            // The list scrolls on its own (it grows with every module); the dialog keeps its size.
            // A fixed height: the dialog's own window would shrink it, frame after frame.
            let list_h = 440.0;
            egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, true]).show(ui, |ui| {
            for r in &rows {
                let mut on = !disabled.iter().any(|d| d == r.id);
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut on, RichText::new(r.id).strong()).on_hover_text(if on { "Loaded — untick to leave it out" } else { "Left out — tick to load it" }).changed() {
                        if on {
                            disabled.retain(|d| d != r.id);
                        } else {
                            disabled.push(r.id.to_string());
                        }
                    }
                    ui.label(RichText::new(r.version).color(pal.muted));
                });
                ui.indent(("module-row", r.id), |ui| {
                    ui.label(r.description);
                    // Ticked but not loaded: a module it needs is off.
                    let needs_off: Vec<&str> = r.requires.iter().copied().filter(|q| disabled.iter().any(|d| d == q)).collect();
                    if on && !needs_off.is_empty() {
                        ui.label(RichText::new(format!("Not loaded: it needs {}, which is off.", needs_off.join(", "))).color(pal.attention));
                    }
                    let (col, icon) = match &r.trust {
                        Trust::Verified(_) => (pal.ok, crate::chrome::Icon::Lock),
                        Trust::Local(_) | Trust::Unsigned => (pal.muted, crate::chrome::Icon::Plug),
                        _ => (pal.attention, crate::chrome::Icon::Warning),
                    };
                    ui.horizontal(|ui| {
                        crate::chrome::icon(ui, icon, col, 13.0, r.trust.code());
                        ui.label(RichText::new(r.trust.text()).color(col));
                    });
                });
                ui.add_space(10.0);
            }
            });
        });
        if disabled != self.settings.disabled_modules {
            self.settings.disabled_modules = disabled;
            self.settings.save();
        }
        if pending && out == Outcome::Clicked(1) {
            // Quit the usual way (files saved, modules asked), then start again (`on_exit`).
            self.mods.restart = true;
            eprintln!("[modules] Restart now: modules off {:?}", self.settings.disabled_modules);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if out != Outcome::None {
            self.layout.modules_dialog = false;
        }
    }

    /// Who signed a module and whether it is still what they signed.
    /// The modules the Modules dialog lists: the loaded ones, then those left
    /// out because the person turned them off (or a module they need).
    pub(super) fn module_rows(&self) -> Vec<super::state::ModuleInfo> {
        let mut rows: Vec<super::state::ModuleInfo> = self
            .mods
            .list
            .iter()
            .map(|m| super::state::ModuleInfo { id: m.id(), version: m.version(), description: m.description(), requires: m.requires(), trust: Self::module_trust(m.as_ref()) })
            .collect();
        let off = |id: &str| self.settings.disabled_modules.iter().chain(&self.mods.disabled_at_start).any(|d| d == id);
        for r in &self.mods.available {
            if !rows.iter().any(|x| x.id == r.id) && (off(r.id) || r.requires.iter().any(|q| off(q))) {
                rows.push(r.clone());
            }
        }
        rows
    }

    pub(super) fn module_trust(m: &dyn Module) -> crate::module::sign::Trust {
        crate::modules::builtin_trust(m.id(), m.source(), m.version()).unwrap_or(crate::module::sign::Trust::Unsigned)
    }

    /// The `modules` MCP tool: every module, what it adds and how agents reach it.
    pub(super) fn modules_json(&self) -> J {
        J::Array(
            self.mods.list
                .iter()
                .map(|m| {
                    let trust = Self::module_trust(m.as_ref());
                    serde_json::json!({
                        "id": m.id(),
                        "description": m.description(),
                        "state_tool": format!("{}state", crate::module::tool_prefix(m.id())),
                        "version": m.version(),
                        "signature": { "trust": trust.code(), "text": trust.text(), "author": trust.author() },
                        "tool_windows": m.tool_windows().iter().map(|w| serde_json::json!({ "id": w.id, "side": format!("{:?}", w.side), "tip": w.tip, "open": self.module_window_open(w.id) })).collect::<Vec<_>>(),
                        "toolbar": m.toolbar().iter().map(|c| serde_json::json!({ "label": c.label, "tool": c.tool, "args": c.args })).collect::<Vec<_>>(),
                        "requires": m.requires(),
                        "commands": m.commands().iter().map(|c| serde_json::json!({ "label": c.label, "tool": c.tool, "args": c.args, "keys": c.keys.map(|(md, k)| crate::chrome::shortcut_text(md, k)), "menu": c.menu.map(|x| match x { Menu::Own(n) => n.to_string(), x => format!("{x:?}") }), "submenu": c.submenu })).collect::<Vec<_>>(),
                        "tools": m.mcp_tools().iter().map(|t| serde_json::json!({ "name": t.name, "risk": format!("{:?}", t.risk), "description": t.description })).collect::<Vec<_>>(),
                    })
                })
                // Turned off by the person (Main Menu ▸ Modules…): listed, not loaded.
                .chain(self.module_rows().into_iter().filter(|r| !self.mods.list.iter().any(|m| m.id() == r.id)).map(|r| {
                    serde_json::json!({ "id": r.id, "description": r.description, "version": r.version, "enabled": !self.settings.disabled_modules.iter().any(|d| d == r.id), "loaded": false, "requires": r.requires })
                }))
                .collect(),
        )
    }

    /// Open the editor's right-click menu (tests).
    pub fn editor_menu_for_test(&mut self) {
        self.editor_menu_at = Some(egui::pos2(400.0, 300.0));
    }

    /// What the modules draw on the active tab (tests).
    pub fn module_decorations_for_test(&mut self) -> Decor {
        self.modules_decorations(self.active)
    }

    /// Ask a module by id (tests, automation).
    pub fn module_probe_for_test(&mut self, module: &str, query: &str, args: J) -> Option<J> {
        self.with_modules(|m, app| if m.id() == module { m.probe(query, &args, app) } else { None })
    }
}

/// Who provides which service ([`Module::services`]) and what the modules
/// contribute to extension points.
#[derive(Default)]
pub(crate) struct Links {
    pub(super) services: Vec<(&'static str, &'static str)>,
    pub(super) contributions: Vec<(&'static str, crate::module::Contribution)>,
}

/// Holds a module's place while it is lent out ([`App::with_modules`]).
struct Lent(u64);

static LENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl Module for Lent {
    fn id(&self) -> &'static str {
        ""
    }
    fn description(&self) -> &'static str {
        ""
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl crate::module::UiHost for App {

    fn ctx(&self) -> &egui::Context {
        &self.ctx
    }

    fn allow_agent_action_once(&mut self) -> Option<String> {
        self.allow_waiting_action_once()
    }

    fn person_only_dialog(&self) -> Option<String> {
        if !self.auto.approvals.is_empty() {
            return Some("Allow agent action?".into());
        }
        self.mods.list.iter().find_map(|m| m.person_only())
    }

    fn set_status(&mut self, text: &str) {
        self.status = text.to_string();
    }

    fn show_tool_window(&mut self, id: &str) {
        if self.show_module_window(id) {
            return;
        }
        match id {
            "project" => self.layout.show_project = true,
            _ => {}
        }
    }

    fn hide_tool_window(&mut self, id: &str) {
        if self.module_window_open(id) {
            self.close_module_window(id);
        }
    }

    fn tool_window_open(&self, id: &str) -> bool {
        match id {
            "project" => self.layout.show_project,
            _ => self.module_window_open(id),
        }
    }

    fn file_dialog(&mut self, op: FileDialog) {
        use super::context_menus::FileOp;
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.file_op = Some(match op {
            FileDialog::NewFile { dir, name } => FileOp::NewFile { dir, name },
            FileDialog::Rename { path } => FileOp::Rename { name: name(&path), path },
            FileDialog::Delete { path } => FileOp::Delete { path },
        });
    }

    fn log(&mut self, line: &str) {
        App::log(self, line);
    }

    fn editor_font_size(&self) -> f32 {
        self.settings.font_size
    }

    fn claim_keyboard(&mut self) {
        self.mods.keys_claimed_at = Some(self.ctx.cumulative_pass_nr());
    }
}

impl crate::module::TabsHost for App {

    fn active_tab(&self) -> Option<TabId> {
        self.tabs.get(self.active).map(|t| t.id)
    }

    fn tab_path(&self, tab: TabId) -> Option<PathBuf> {
        self.tab_by_id(tab)?.path.clone()
    }

    fn tab_lang(&self, tab: TabId) -> Option<Lang> {
        Some(self.tab_by_id(tab)?.lang)
    }

    fn tab_version(&self, tab: TabId) -> Option<u64> {
        Some(self.tab_by_id(tab)?.doc.version)
    }

    fn tab_text(&self, tab: TabId) -> Option<String> {
        self.tab_by_id(tab)?.doc.rope().map(|r| r.to_string())
    }

    fn tab_caret(&self, tab: TabId) -> Option<(usize, usize)> {
        Some(self.tab_by_id(tab)?.ed.cursor)
    }

    fn open_file(&mut self, path: &Path) -> Option<TabId> {
        let i = App::open_file(self, path)?;
        Some(self.tabs[i].id)
    }

    fn open_file_at(&mut self, path: &Path, line: usize) -> Option<TabId> {
        let i = App::open_file(self, path)?;
        self.tabs[i].ed.goto(line, 0);
        // Also when the tab was already open (a new tab asks for it itself).
        self.tabs[i].ed.request_focus = true;
        Some(self.tabs[i].id)
    }

    fn focus_tab(&mut self, tab: TabId) {
        if let Some(i) = self.tabs.iter().position(|t| t.id == tab) {
            self.active = i;
        }
    }

    fn open_module_tab(&mut self, owner: &'static str) -> TabId {
        let id = crate::module::new_tab_id();
        self.tabs.push(super::Tab {
            id,
            owner: Some(owner),
            path: None,
            doc: crate::buffer::Document::empty(),
            ed: Default::default(),
            lang: Lang::Plain,
            hist: None,
        });
        self.active = self.tabs.len() - 1;
        id
    }

    fn open_file_tab(&mut self, path: &Path, owner: &'static str) -> TabId {
        let p = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(i) = self.tabs.iter().position(|t| t.path.as_deref() == Some(&p)) {
            self.active = i;
            return self.tabs[i].id;
        }
        self.push_file_tab(&p, owner)
    }

    fn module_tab(&self, owner: &'static str) -> Option<TabId> {
        self.tabs.iter().find(|t| t.owner == Some(owner)).map(|t| t.id)
    }

    fn file_text(&self, path: &Path) -> Option<String> {
        match self.tabs.iter().find(|t| t.path.as_deref() == Some(path)).and_then(|t| t.doc.rope()) {
            Some(r) => Some(r.to_string()),
            None => std::fs::read_to_string(path).ok(),
        }
    }

    fn set_problems(&mut self, path: &Path, problems: Vec<crate::module::Problem>) {
        self.insight_set_problems(path, problems);
    }

    fn set_caret(&mut self, tab: TabId, caret: (usize, usize), anchor: Option<(usize, usize)>) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        t.ed.goto(caret.0, caret.1);
        t.ed.anchor = anchor;
        t.ed.center_line = Some(caret.0);
        t.ed.request_focus = true;
    }

    fn tab_edit(&mut self, tab: TabId, from: (usize, usize), to: (usize, usize), text: &str) -> Result<(), String> {
        let t = self.tabs.iter_mut().find(|t| t.id == tab).ok_or("no such tab")?;
        if t.doc.rope().is_none() || t.doc.is_read_only() {
            return Err("not an editable text tab".into());
        }
        let now = self.ctx.input(|i| i.time);
        replace_as_edit(&mut t.doc, t.ed.cursor, now, from, to, text);
        Ok(())
    }

    fn enclosing_function(&mut self, tab: TabId, line: usize) -> Option<usize> {
        let i = self.tabs.iter().position(|t| t.id == tab)?;
        self.structure_refresh(i);
        let syms = self.structure_syms(i);
        crate::outline::path_at(syms, line).iter().rev().find(|s| matches!(s.kind, "method" | "function" | "constructor" | "procedure")).map(|s| s.start_line)
    }

    fn tabs(&self) -> Vec<TabId> {
        self.tabs.iter().map(|t| t.id).collect()
    }

    fn tab_focused(&self, tab: TabId) -> bool {
        self.tab_by_id(tab).is_some_and(|t| t.ed.focused)
    }

    fn tab_selection(&self, tab: TabId) -> Option<((usize, usize), (usize, usize))> {
        self.tab_by_id(tab)?.ed.selection()
    }

    fn tab_lines(&self, tab: TabId) -> Option<(usize, usize)> {
        let t = self.tab_by_id(tab)?;
        Some(match t.ed.selection() {
            // A selection ending at column 0 of a line does not include that line.
            Some((s, e)) => (s.0, if e.1 == 0 && e.0 > s.0 { e.0 - 1 } else { e.0 }),
            None => (t.ed.cursor.0, t.ed.cursor.0),
        })
    }

    fn tab_dirty(&self, tab: TabId) -> Option<bool> {
        Some(self.tab_by_id(tab)?.doc.dirty)
    }
}

impl crate::module::WorkspaceHost for App {

    fn project_root(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|p| p.root.clone())
    }

    fn open_folder(&mut self, path: &Path) {
        App::open_folder(self, path.to_path_buf());
    }

    fn open_in_new_window(&mut self, path: &Path) {
        App::open_in_new_window(self, path);
    }

    fn start_quick_session(&mut self) {
        self.start_scratch();
    }

    fn in_quick_session(&self) -> bool {
        self.quick.dir.is_some()
    }

    fn move_path(&mut self, path: &Path, to_dir: &Path) -> Result<(), String> {
        self.file_op_apply(super::context_menus::FileOp::Move { path: path.to_path_buf(), to_dir: to_dir.to_path_buf() });
        if to_dir.join(path.file_name().unwrap_or_default()).exists() { Ok(()) } else { Err(self.status.clone()) }
    }

    fn write_file(&mut self, path: &Path, text: &str, why: &str) -> Result<(), String> {
        let tabs: Vec<usize> = (0..self.tabs.len()).filter(|&i| self.tabs[i].path.as_deref() == Some(path)).collect();
        self.save_tabs(why, |i| tabs.contains(&i));
        self.history_before(path);
        // A new file in a folder that is not there yet (out/orders.json).
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        self.history_after(path, why);
        for i in tabs {
            self.reload_if_changed(i);
        }
        self.mods.events.push(ModuleEvent::Core(Event::FileSaved(path.to_path_buf())));
        Ok(())
    }

    fn save_open_files(&mut self, paths: &[PathBuf], why: &str) {
        let tabs: Vec<usize> = (0..self.tabs.len()).filter(|&i| self.tabs[i].path.as_ref().is_some_and(|p| paths.contains(p))).collect();
        self.save_tabs(why, |i| tabs.contains(&i));
    }

    fn save_all(&mut self, why: &str) {
        App::save_all(self, why);
    }

    fn reload_open_files(&mut self) {
        for i in 0..self.tabs.len() {
            self.reload_if_changed(i);
        }
    }

    fn continue_leaving(&mut self, leave: crate::module::Leave) {
        let ctx = self.ctx.clone();
        let then = match leave {
            crate::module::Leave::Quit => super::scratch::AfterScratch::Close,
            crate::module::Leave::Open(p) => super::scratch::AfterScratch::Open(p),
        };
        self.leave_continue(&ctx, then);
    }
}

impl crate::module::HistoryHost for App {

    fn history_checkpoint(&mut self, files: &[PathBuf], label: &str) {
        App::history_checkpoint(self, files, label);
    }

    fn show_local_history(&mut self, path: &Path) {
        self.history_open(path);
    }

    fn history_agent(&mut self, step: crate::module::AgentStep<'_>) {
        use crate::module::AgentStep;
        match step {
            AgentStep::TurnStart { request } => {
                self.history_decision_begin(request, false);
            }
            AgentStep::FileBefore { path, content } => self.history_before_bytes(path, content),
            AgentStep::Tool { agent, id, name, input, read_disk } => self.history_agent_tool(agent, id, name, input, read_disk),
            AgentStep::ToolDone { id, failed } => self.history_agent_done(id, failed),
            AgentStep::TurnEnd => self.history_decision_end(),
        }
    }
}

impl crate::module::SecretsHost for App {

    fn secrets(&self) -> crate::module::Secrets {
        self.secrets_status()
    }

    fn secrets_wanted(&mut self) -> Option<crate::module::SecretsAsk> {
        self.secrets.ask.take()
    }

    fn secrets_do(&mut self, op: crate::module::SecretsOp<'_>) -> Result<String, String> {
        self.secrets_op(op)
    }

    fn secrets_remembered(&self) -> bool {
        self.vault_remembered()
    }

    fn secret_get(&self, key: &str) -> Option<J> {
        self.secrets.doc().map(|d| d[key].clone()).filter(|v| !v.is_null())
    }

    fn secret_put(&mut self, key: &str, value: J) -> Result<(), String> {
        self.vault_put(key, value)
    }
}

impl crate::module::BusHost for App {

    fn call(&mut self, call: &str, args: J) -> Result<J, String> {
        let service = call.split_once('.').map(|(s, _)| s).ok_or_else(|| format!("`{call}`: write it <service>.<method>"))?;
        let Some(&(_, owner)) = self.mods.links().services.iter().find(|(s, _)| *s == service) else {
            return Err(format!("no loaded module provides the service `{service}`"));
        };
        match self.with_module(owner, |m, app| m.serve(call, &args, app)) {
            Some(Some(r)) => r,
            Some(None) => Err(format!("module `{owner}` has no `{call}`")),
            None => Err(format!("module `{owner}` is busy: it cannot call itself")),
        }
    }

    fn contributions(&self, point: &str) -> Vec<(String, J)> {
        self.mods.links().contributions.iter().filter(|(_, c)| c.point == point).map(|(m, c)| (m.to_string(), c.data.clone())).collect()
    }

    fn open_channel(&mut self, module: &str, name: &str, args: J) -> Result<crate::module::Channel, String> {
        match self.with_module(module, |m, app| m.open_channel(name, &args, app)) {
            Some(Some(r)) => r,
            Some(None) => Err(format!("module `{module}` has no channel `{name}`")),
            None => Err(format!("module `{module}` is not loaded (or is the one asking)")),
        }
    }
}

/// Replace the text between `from` and `to` (line, column) with `text` as
/// one edit of its own: an undo point is recorded first, so one undo takes
/// back exactly this edit and leaves the typing before it alone.
fn replace_as_edit(doc: &mut crate::buffer::Document, cursor: (usize, usize), now: f64, from: (usize, usize), to: (usize, usize), text: &str) {
    let (a, b) = (doc.char_idx(from.0, from.1), doc.char_idx(to.0, to.1));
    let (a, b) = (a.min(b), a.max(b));
    doc.checkpoint(0, now, cursor);
    if b > a {
        doc.remove(a, b);
    }
    doc.insert(a, text);
}

#[cfg(test)]
mod tests {
    use super::replace_as_edit;
    use crate::buffer::Document;

    fn text(d: &Document) -> String {
        d.rope().unwrap().to_string()
    }

    #[test]
    fn a_tab_edit_is_undone_on_its_own() {
        // A freshly opened file: nothing to undo yet, the edit still can be.
        let mut d = Document::from_text("duration: 3s\n");
        replace_as_edit(&mut d, (0, 0), 10.0, (0, 10), (0, 12), "4.5s");
        assert_eq!(text(&d), "duration: 4.5s\n");
        d.undo((0, 0));
        assert_eq!(text(&d), "duration: 3s\n");

        // Typed first, then the edit: one undo takes back the edit only.
        let mut d = Document::from_text("duration: 3s\n");
        d.checkpoint(1, 20.0, (1, 0));
        d.insert(d.char_idx(1, 0), "# typed");
        replace_as_edit(&mut d, (1, 7), 20.2, (0, 10), (0, 12), "4.5s");
        d.undo((1, 7));
        assert_eq!(text(&d), "duration: 3s\n# typed");
        d.undo((1, 7));
        assert_eq!(text(&d), "duration: 3s\n");
    }
}
