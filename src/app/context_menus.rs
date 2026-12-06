//! Right-click menus that are not tied to one tool: the Project tree (file
//! operations), editor tabs — and the dialogs those open (New File / New
//! Folder / Rename / Delete).
//!
//! Every place has its own menu with the actions that belong there (the SQL
//! editor's and the Database Navigator's live in their own modules; the
//! results grid, Debug frames / variables, Run console and Events add theirs
//! inline): right-click a file → file actions; a tab → tab actions; code →
//! code actions.

use super::App;
use crate::chrome::Icon;
use crate::menu_items::{chrome_menu_item, chrome_menu_item_enabled, text_item};
use crate::dialog::{self, Outcome, Role, Size};
use crate::icons::{self, Glyph};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};

/// A pending file operation (its dialog is open).
pub(super) enum FileOp {
    NewFile { dir: PathBuf, name: String },
    NewFolder { dir: PathBuf, name: String },
    Rename { path: PathBuf, name: String },
    /// Into another folder (same name).
    Move { path: PathBuf, to_dir: PathBuf },
    Delete { path: PathBuf },
}

/// What the Project tree's menu chose.
pub(super) enum TreeAct {
    Op(FileOp),
    Open(PathBuf),
    CopyPath(PathBuf),
    CopyRelative(PathBuf),
    Reveal(PathBuf),
    /// Find in Files in this folder.
    FindIn(PathBuf),
    /// Local History ▸ Show History.
    LocalHistory(PathBuf),
    /// A module's item.
    Module(&'static str, crate::module::Command),
    /// Read the tree again from disk (what was created or deleted outside
    /// kernway).
    Reload,
}

/// What a tab's menu chose.
pub(super) enum TabAct {
    Close(usize),
    CloseOthers(usize),
    CloseRight(usize),
    CloseAll,
    CopyPath(usize),
    Select(usize),
    Reveal(usize),
    /// Local History ▸ Show History.
    LocalHistory(usize),
    /// A module's item.
    Module(&'static str, crate::module::Command),
}

/// Show a file in Finder / Explorer / the file manager.
pub(super) fn reveal(p: &Path) {
    #[cfg(target_os = "macos")]
    let _ = studio_sys::process::command("open").arg("-R").arg(p).spawn();
    #[cfg(windows)]
    let _ = studio_sys::process::command("explorer").arg(format!("/select,{}", p.display())).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = studio_sys::process::command("xdg-open").arg(p.parent().unwrap_or(p)).spawn();
}

pub(super) fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(windows) {
        "Show in Explorer"
    } else {
        "Open Containing Folder"
    }
}

impl App {
    /// The Project tree's right-click menu for `path`.
    pub(super) fn tree_menu(&self, ui: &mut egui::Ui, path: &Path, is_dir: bool, act: &mut Option<TreeAct>) {
        let dir = if is_dir { path.to_path_buf() } else { path.parent().map(Path::to_path_buf).unwrap_or_default() };
        let mut pick = |a: TreeAct, ui: &mut egui::Ui| {
            *act = Some(a);
            ui.close();
        };
        if !is_dir && text_item(ui, "Open", true) {
            pick(TreeAct::Open(path.to_path_buf()), ui);
        }
        if icons::menu_item(ui, Glyph::Plus, "New File…", true).clicked() {
            pick(TreeAct::Op(FileOp::NewFile { dir: dir.clone(), name: String::new() }), ui);
        }
        if chrome_menu_item(ui, Icon::Folder, "New Folder…") {
            pick(TreeAct::Op(FileOp::NewFolder { dir: dir.clone(), name: String::new() }), ui);
        }
        ui.separator();
        let root = self.project.as_ref().map(|p| p.root.clone());
        let is_root = root.as_deref() == Some(path);
        if text_item(ui, "Rename…", !is_root) {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            pick(TreeAct::Op(FileOp::Rename { path: path.to_path_buf(), name }), ui);
        }
        if text_item(ui, "Delete…", !is_root) {
            pick(TreeAct::Op(FileOp::Delete { path: path.to_path_buf() }), ui);
        }
        ui.separator();
        if icons::menu_item(ui, Glyph::Copy, "Copy Path", true).clicked() {
            pick(TreeAct::CopyPath(path.to_path_buf()), ui);
        }
        if text_item(ui, "Copy Relative Path", true) {
            pick(TreeAct::CopyRelative(path.to_path_buf()), ui);
        }
        if text_item(ui, reveal_label(), true) {
            pick(TreeAct::Reveal(path.to_path_buf()), ui);
        }
        if text_item(ui, &format!("Find in Files…  {}", if cfg!(target_os = "macos") { "⇧⌘F" } else { "Ctrl+Shift+F" }), true) {
            pick(TreeAct::FindIn(dir.clone()), ui);
        }
        if text_item(ui, "Reload from Disk", true) {
            pick(TreeAct::Reload, ui);
        }
        ui.separator();
        if self.local_history_item(ui) {
            pick(TreeAct::LocalHistory(path.to_path_buf()), ui);
        }
        // What the modules add here (a PL/SQL file: Find Usages of This Unit — the database module).
        let items = self.module_context_items(&crate::module::ContextAt::File { path: path.to_path_buf(), is_dir });
        if let Some((m, c)) = App::module_menu_items(ui, &items) {
            *act = Some(TreeAct::Module(m, c));
        }
    }

    pub(super) fn tree_apply(&mut self, ctx: &egui::Context, a: TreeAct) {
        match a {
            TreeAct::Op(op) => self.file_op = Some(op),
            TreeAct::Reload => {
                if let Some(p) = &mut self.project {
                    p.refresh();
                }
            }
            TreeAct::Module(m, c) => self.run_module_command(m, &c),
            TreeAct::Open(p) => {
                self.open_file(&p);
            }
            TreeAct::CopyPath(p) => ctx.copy_text(p.display().to_string()),
            TreeAct::CopyRelative(p) => {
                let rel = self.project.as_ref().and_then(|pr| p.strip_prefix(&pr.root).ok().map(Path::to_path_buf)).unwrap_or(p);
                ctx.copy_text(rel.display().to_string());
            }
            TreeAct::Reveal(p) => reveal(&p),
            TreeAct::FindIn(d) => self.find_files_open(false, Some(d)),
            TreeAct::LocalHistory(p) => self.history_open(&p),
        }
    }

    /// New File / New Folder / Rename / Delete dialogs.
    pub(super) fn file_op_window(&mut self, ctx: &egui::Context) {
        let Some(mut op) = self.file_op.take() else { return };
        let pal = palette();
        let root = self.project.as_ref().map(|p| p.root.clone());
        // Paths as the project shows them (relative to its folder), not from /.
        let shown = |p: &std::path::Path| -> String {
            match root.as_deref().and_then(|r| p.strip_prefix(r).ok()) {
                Some(rel) if rel.as_os_str().is_empty() => root.as_deref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                Some(rel) => rel.display().to_string(),
                None => p.display().to_string(),
            }
        };
        // What is wrong with the name, if anything (shown under the field).
        let problem = match &op {
            FileOp::NewFile { dir, name } | FileOp::NewFolder { dir, name } => name_problem(name).or_else(|| dir.join(name.trim()).exists().then(|| "Already exists here".to_string())),
            FileOp::Rename { path, name } => name_problem(name).or_else(|| {
                let to = path.with_file_name(name.trim());
                (to != *path && to.exists()).then(|| "Already exists here".to_string())
            }),
            _ => None,
        };
        let (title, button, role, ok) = match &op {
            FileOp::NewFile { name, .. } => ("New File", "Create", Role::Primary, problem.is_none() && !name.trim().is_empty()),
            FileOp::NewFolder { name, .. } => ("New Folder", "Create", Role::Primary, problem.is_none() && !name.trim().is_empty()),
            FileOp::Rename { path, name } => ("Rename", "Rename", Role::Primary, problem.is_none() && path.file_name().is_some_and(|n| n.to_string_lossy() != name.trim())),
            FileOp::Move { .. } => ("Move", "Move", Role::Primary, true),
            FileOp::Delete { path } => (if path.is_dir() { "Delete Folder" } else { "Delete File" }, "Delete", Role::Danger, true),
        };
        let first_frame = !self.file_op_seen;
        self.file_op_seen = true;
        let out = dialog::show(ctx, "file-op", title, Size::Small, &[("Cancel", Role::Normal), (button, role)], &[true, ok], |_| {}, |ui| match &mut op {
            FileOp::NewFile { dir, name } | FileOp::NewFolder { dir, name } => {
                let folder = shown(dir);
                dialog::form(ui, "file-op-new", |form| {
                    // Only a problem once something is typed: an empty field is not an error yet.
                    let err = problem.as_deref().filter(|_| !name.trim().is_empty());
                    let r = form.text("Name", name, "name, or a/b/c.sql to create the folders too", err);
                    if first_frame {
                        r.request_focus();
                    }
                    form.note(&format!("In {folder}"));
                });
            }
            FileOp::Rename { path, name } => {
                let folder = path.parent().map(&shown).unwrap_or_default();
                let ctx = ui.ctx().clone();
                dialog::form(ui, "file-op-rename", |form| {
                    let r = form.text("New name", name, "", problem.as_deref());
                    if first_frame {
                        r.request_focus();
                        // The name without its extension selected, as IntelliJ does.
                        let stem = std::path::Path::new(name.as_str()).file_stem().map(|s| s.to_string_lossy().chars().count()).unwrap_or(0);
                        if let Some(mut st) = egui::TextEdit::load_state(&ctx, r.id) {
                            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(stem))));
                            st.store(&ctx, r.id);
                        }
                    }
                    form.note(&format!("In {folder}"));
                });
            }
            FileOp::Move { path, to_dir } => {
                ui.label(RichText::new(format!("Move {} to {}?", shown(path), shown(to_dir))));
            }
            FileOp::Delete { path } => {
                let what = if path.is_dir() { "the folder and everything in it" } else { "the file" };
                ui.label(format!("Delete {what}?"));
                ui.add_space(4.0);
                ui.label(RichText::new(shown(path)).monospace().strong());
                ui.add_space(8.0);
                ui.label(RichText::new("Kept in Local History: undo it there if you need it back.").small().color(pal.muted));
            }
        });
        // Enter confirms a valid name.
        let enter = ok && ctx.input(|i| i.key_pressed(egui::Key::Enter));
        if out != Outcome::None {
            self.file_op_seen = false;
        }
        match out {
            Outcome::Clicked(1) => self.file_op_apply(op),
            Outcome::None if enter && !matches!(op, FileOp::Delete { .. }) => {
                self.file_op_seen = false;
                self.file_op_apply(op)
            }
            Outcome::None => self.file_op = Some(op),
            _ => {}
        }
    }

    pub(super) fn file_op_apply(&mut self, op: FileOp) {
        let r: std::io::Result<Option<PathBuf>> = match op {
            FileOp::NewFile { dir, name } => {
                let p = dir.join(name.trim());
                (|| {
                    if let Some(d) = p.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    if p.exists() {
                        return Err(std::io::Error::other(format!("{} already exists", p.display())));
                    }
                    std::fs::write(&p, "")?;
                    Ok(Some(p))
                })()
            }
            FileOp::NewFolder { dir, name } => std::fs::create_dir_all(dir.join(name.trim())).map(|_| None),
            FileOp::Rename { .. } | FileOp::Move { .. } => {
                let (path, to) = match op {
                    FileOp::Rename { path, name } => {
                        let to = path.with_file_name(name.trim());
                        (path, to)
                    }
                    FileOp::Move { path, to_dir } => {
                        let to = to_dir.join(path.file_name().unwrap_or_default());
                        (path, to)
                    }
                    _ => unreachable!(),
                };
                (|| {
                    if to.exists() {
                        return Err(std::io::Error::other(format!("{} already exists", to.display())));
                    }
                    if let Some(d) = to.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    std::fs::rename(&path, &to)
                })()
                .map(|_| {
                    self.mods.events.push(super::host::ModuleEvent::Core(crate::module::Event::FileMoved { from: path.clone(), to: to.clone() }));
                    // Open tabs follow the file.
                    for t in self.tabs.iter_mut() {
                        if let Some(tp) = &t.path
                            && let Ok(rest) = tp.strip_prefix(&path)
                        {
                            t.path = Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) });
                        }
                    }
                    None
                })
            }
            FileOp::Delete { path } => {
                // Kept in Local History first: the delete can be undone there.
                let kept = self.history_before_delete(&path);
                let r = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
                if r.is_ok() {
                    self.history_deleted(&path, kept);
                    self.mods.events.push(super::host::ModuleEvent::Core(crate::module::Event::FileDeleted(path.clone())));
                }
                r.map(|_| {
                    // Tabs of deleted files close (unsaved edits stay open).
                    let keep: Vec<bool> = self.tabs.iter().map(|t| t.path.as_ref().is_none_or(|p| !p.starts_with(&path)) || t.doc.dirty).collect();
                    let mut i = 0;
                    self.tabs.retain(|_| {
                        i += 1;
                        keep[i - 1]
                    });
                    self.active = self.active.min(self.tabs.len().saturating_sub(1));
                    None
                })
            }
        };
        match r {
            Ok(created) => {
                if let Some(p) = &mut self.project {
                    p.refresh();
                }
                if let Some(p) = created {
                    if let Some(d) = p.parent() {
                        self.tree.expanded.insert(d.to_path_buf());
                    }
                    self.open_file(&p);
                }
            }
            Err(e) => self.status = format!("Error: {e}"),
        }
    }

    /// A tab's right-click menu.
    pub(super) fn tab_menu(&self, ui: &mut egui::Ui, i: usize, act: &mut Option<TabAct>) {
        let has_path = self.tabs.get(i).is_some_and(|t| t.path.is_some());
        let mut pick = |a: TabAct, ui: &mut egui::Ui| {
            *act = Some(a);
            ui.close();
        };
        if chrome_menu_item(ui, Icon::Close, "Close") {
            pick(TabAct::Close(i), ui);
        }
        if text_item(ui, "Close Other Tabs", true) {
            pick(TabAct::CloseOthers(i), ui);
        }
        if text_item(ui, "Close Tabs to the Right", i + 1 < self.tabs.len()) {
            pick(TabAct::CloseRight(i), ui);
        }
        if text_item(ui, "Close All Tabs", true) {
            pick(TabAct::CloseAll, ui);
        }
        ui.separator();
        if icons::menu_item(ui, Glyph::Copy, "Copy Path", has_path).clicked() {
            pick(TabAct::CopyPath(i), ui);
        }
        if chrome_menu_item_enabled(ui, Icon::Locate, "Select in Project", has_path) {
            pick(TabAct::Select(i), ui);
        }
        if text_item(ui, reveal_label(), has_path) {
            pick(TabAct::Reveal(i), ui);
        }
        if let Some(p) = self.tabs.get(i).and_then(|t| t.path.as_ref()) {
            ui.separator();
            let _ = p;
            if self.local_history_item(ui) {
                *act = Some(TabAct::LocalHistory(i));
            }
        }
        if let Some(id) = self.tabs.get(i).map(|t| t.id) {
            let items = self.module_context_items(&crate::module::ContextAt::Tab(id));
            if let Some((m, c)) = App::module_menu_items(ui, &items) {
                *act = Some(TabAct::Module(m, c));
            }
        }
    }

    pub(super) fn tab_apply(&mut self, ctx: &egui::Context, a: TabAct) {
        // Bulk closes keep modified tabs (nothing is lost silently).
        let close_where = |app: &mut App, f: &dyn Fn(usize) -> bool| {
            let mut kept = 0;
            let mut i = app.tabs.len();
            while i > 0 {
                i -= 1;
                if f(i) {
                    if app.tabs[i].doc.dirty {
                        kept += 1;
                    } else {
                        app.close_tab(i);
                    }
                }
            }
            if kept > 0 {
                app.status = format!("{kept} modified tab(s) kept open — save or close them one by one");
            }
        };
        match a {
            TabAct::Close(i) => self.close_tab(i),
            TabAct::Module(m, c) => self.run_module_command(m, &c),
            TabAct::CloseOthers(keep) => {
                let path = self.tabs.get(keep).and_then(|t| t.path.clone());
                close_where(self, &|i| i != keep);
                self.active = self.tabs.iter().position(|t| t.path == path).unwrap_or(0);
            }
            TabAct::CloseRight(from) => close_where(self, &|i| i > from),
            TabAct::CloseAll => close_where(self, &|_| true),
            TabAct::CopyPath(i) => {
                if let Some(p) = self.tabs.get(i).and_then(|t| t.path.clone()) {
                    ctx.copy_text(p.display().to_string());
                }
            }
            TabAct::Select(i) => {
                let p = self.tabs.get(i).and_then(|t| t.path.clone());
                self.locate_in_tree(p);
            }
            TabAct::LocalHistory(i) => {
                if let Some(p) = self.tabs.get(i).and_then(|t| t.path.clone()) {
                    self.history_open(&p);
                }
            }
            TabAct::Reveal(i) => {
                if let Some(p) = self.tabs.get(i).and_then(|t| t.path.clone()) {
                    reveal(&p);
                }
            }
        }
    }
}

/// Why `n` cannot be a file name here (None: it can).
fn name_problem(n: &str) -> Option<String> {
    let n = n.trim();
    if n.is_empty() {
        return Some("Type a name".into());
    }
    if n.starts_with('/') || n.contains("..") || n.contains('\\') {
        return Some("A name inside this folder: no leading /, no .., no \\".into());
    }
    None
}

impl App {
    /// IntelliJ's Local History ▸ Show History (what kernway changed here):
    /// true when chosen. Nothing without a project.
    fn local_history_item(&self, ui: &mut egui::Ui) -> bool {
        if self.project.is_none() {
            return false;
        }
        let mut chosen = false;
        crate::chrome::submenu_row(ui, crate::chrome::Lead::Gap, "Local History", |ui| {
            if crate::icons::menu_item(ui, crate::icons::Glyph::History, "Show History", true).clicked() {
                chosen = true;
                ui.close();
            }
        });
        chosen
    }
}
