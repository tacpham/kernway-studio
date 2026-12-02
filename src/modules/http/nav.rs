//! The HTTP navigator (left tool window), the same tree as the Database and
//! Remote Hosts ones (the core's shared navigator widgets):
//!
//! ```text
//! ▾ 📁 api/customers  (2)            ← project folders holding .http files
//!    ▾ [http] orders.http  (3)        ← a file: hover [+] new request
//!         GET    List orders          ← a request: click opens, double-click
//!         POST   Create order            sends, hover [▶] sends; drag it to
//! ▾ [http] requests.http  (1)            another file
//! ```
//!
//! A request opens as an editor tab; its response shows under it. Every
//! change lands in the files through the core (`Host::write_file`, the
//! shell's file dialogs, `Host::move_path`), so Local History keeps it.

use super::{Http, Mode, http_files};
use crate::chrome::{self, Icon};
use crate::http::{self, Request};
use crate::module::{FileDialog, Host, nav_tree::{self as nav, Pic, Row}};
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};

/// What the navigator asks for (applied after drawing).
enum NavAct {
    Toggle(PathBuf),
    /// Open a request (1-based line); send it too.
    Open(PathBuf, usize, bool),
    OpenFile(PathBuf),
    NewRequest(PathBuf),
    NewFile(PathBuf),
    /// Rename a file or a folder.
    Rename(PathBuf),
    /// A file into a folder (the project root = top level).
    MoveFile(PathBuf, PathBuf),
    NewFolderFor(PathBuf),
    DeleteFile(PathBuf),
    CopyCurl(PathBuf, usize),
    Duplicate(PathBuf, usize),
    /// A request (file, line) into another file.
    MoveRequest(PathBuf, usize, PathBuf),
    DeleteRequest(PathBuf, usize, String),
}

/// A `.http` file of the navigator and its (shown) requests.
type NavFile = (PathBuf, Vec<Request>);

/// A `.http` file / a request dragged in the navigator.
#[derive(Clone)]
struct FileDrag(PathBuf);
#[derive(Clone)]
struct ReqDrag(PathBuf, usize);

pub(super) enum NavAsk {
    /// A new folder for this file.
    FolderFor(PathBuf),
}

pub(super) enum NavConfirm {
    DeleteRequest(PathBuf, usize),
}

impl Http {
    /// Requests of a `.http` file, cached by modification time.
    fn nav_requests(&mut self, f: &Path) -> Vec<Request> {
        let mtime = std::fs::metadata(f).and_then(|m| m.modified()).ok();
        if let Some((t, v)) = self.nav.get(f)
            && *t == mtime
        {
            return v.clone();
        }
        let text = std::fs::read_to_string(f).unwrap_or_default();
        let v = http::parse(&text, f).requests;
        self.nav.insert(f.to_path_buf(), (mtime, v.clone()));
        v
    }

    /// The tool window.
    pub(super) fn nav_window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = palette();
        let mut acts: Vec<NavAct> = vec![];
        let mut new_form = false;
        let root = host.project_root();
        nav::header(ui, Pic::Icon(Icon::Http, pal.accent), "HTTP", |ui| {
            if chrome::icon_button(ui, Icon::Plus, "New request (form)", true).clicked() {
                new_form = true;
            }
            if let Some(root) = &root
                && ui.small_button("New .http").on_hover_text("New .http file in the project").clicked()
            {
                acts.push(NavAct::NewFile(root.clone()));
            }
        });
        let Some(root) = root else {
            ui.weak("Open a project folder to see its .http files — or + for a request.");
            if new_form {
                self.open_form_tab(host);
            }
            return;
        };
        let needle = nav::filter(ui, &mut self.nav_filter, "Filter requests…");
        let files = http_files(Some(&root));
        if files.is_empty() {
            ui.weak("No .http files yet.");
            if ui.button("Create requests.http").clicked() {
                self.create_file(host);
            }
        }
        // Folder (relative, "" = the project root) → its files and their requests.
        let mut groups: Vec<(String, Vec<NavFile>)> = vec![];
        for f in &files {
            let dir = f.parent().and_then(|d| d.strip_prefix(&root).ok()).map(|d| d.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let reqs = self.nav_requests(f);
            let name = f.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            let hit = |r: &Request| r.title().to_lowercase().contains(&needle) || r.url.to_lowercase().contains(&needle) || r.method.to_lowercase() == needle;
            let reqs: Vec<Request> = if needle.is_empty() || name.contains(&needle) || dir.to_lowercase().contains(&needle) { reqs } else { reqs.into_iter().filter(hit).collect() };
            if !needle.is_empty() && reqs.is_empty() {
                continue;
            }
            match groups.iter_mut().find(|(d, _)| *d == dir) {
                Some((_, v)) => v.push((f.clone(), reqs)),
                None => groups.push((dir, vec![(f.clone(), reqs)])),
            }
        }
        groups.sort_by_key(|(d, _)| (d.is_empty(), d.to_lowercase()));
        let folders: Vec<String> = groups.iter().map(|(d, _)| d.clone()).filter(|d| !d.is_empty()).collect();
        // The request under the caret of the active file is highlighted.
        let active = host.active_tab();
        let current = active.and_then(|t| host.tab_path(t));
        let caret = active.and_then(|t| host.tab_caret(t)).map(|c| c.0 + 1).unwrap_or(0);
        let zone = ui.interact(ui.available_rect_before_wrap(), ui.scope_id().with("http-nav-drop"), egui::Sense::hover());
        egui::ScrollArea::vertical().id_salt("http-nav").auto_shrink([false, false]).show(ui, |ui| {
            for (dir, list) in &groups {
                let mut depth = 0;
                if !dir.is_empty() {
                    let key = root.join(dir);
                    let open = !self.nav_closed.contains(&key);
                    let line = Row::folder(0, dir, list.iter().map(|(_, r)| r.len()).sum(), open).show(ui);
                    if line.resp.clicked() {
                        acts.push(NavAct::Toggle(key.clone()));
                    }
                    if let Some(d) = nav::drop_target::<FileDrag>(ui, &line, dir) {
                        acts.push(NavAct::MoveFile(d.0.clone(), key.clone()));
                    }
                    line.resp.context_menu(|ui| {
                        if nav::item(ui, Pic::Icon(Icon::Plus, ui.visuals().text_color()), "New .http File Here…") {
                            acts.push(NavAct::NewFile(key.clone()));
                            ui.close();
                        }
                        if nav::plain(ui, "Rename Folder…") {
                            acts.push(NavAct::Rename(key.clone()));
                        }
                    });
                    if !open && needle.is_empty() {
                        continue;
                    }
                    depth = 1;
                }
                for (f, reqs) in list {
                    self.nav_file(ui, &root, f, reqs, depth, &folders, &files, (current.as_deref(), caret), !needle.is_empty(), &mut acts);
                }
            }
        });
        if let Some(d) = zone.dnd_release_payload::<FileDrag>() {
            acts.push(NavAct::MoveFile(d.0.clone(), root.clone()));
        }
        if new_form {
            self.open_form_tab(host);
        }
        for a in acts {
            self.nav_apply(&root, a, host);
        }
    }

    /// A `.http` file and (open) its requests.
    #[allow(clippy::too_many_arguments)]
    fn nav_file(&self, ui: &mut egui::Ui, root: &Path, f: &Path, reqs: &[Request], depth: usize, folders: &[String], files: &[PathBuf], (current, caret): (Option<&Path>, usize), filtering: bool, acts: &mut Vec<NavAct>) {
        let pal = palette();
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let open = filtering || !self.nav_closed.contains(f);
        let line = Row::new(depth, RichText::new(format!("{name}  ({})", reqs.len())).strong()).open(open).pic(Pic::File(name.clone())).draggable().show(ui);
        if line.resp.clicked() {
            acts.push(NavAct::Toggle(f.to_path_buf()));
        }
        if line.resp.double_clicked() {
            acts.push(NavAct::OpenFile(f.to_path_buf()));
        }
        nav::drag_source(&line, || FileDrag(f.to_path_buf()));
        if let Some(d) = nav::drop_target::<ReqDrag>(ui, &line, f)
            && d.0 != f
        {
            acts.push(NavAct::MoveRequest(d.0.clone(), d.1, f.to_path_buf()));
        }
        let fg = ui.visuals().text_color();
        if nav::actions(ui, &line, false, &[(Pic::Icon(Icon::Plus, fg), "New Request in This File")]).is_some() {
            acts.push(NavAct::NewRequest(f.to_path_buf()));
        }
        let dir = f.parent().and_then(|d| d.strip_prefix(root).ok()).map(|d| d.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        line.resp.context_menu(|ui| {
            let fg = ui.visuals().text_color();
            if nav::item(ui, Pic::Icon(Icon::Plus, fg), "New Request") {
                acts.push(NavAct::NewRequest(f.to_path_buf()));
                ui.close();
            }
            if nav::plain(ui, "Open") {
                acts.push(NavAct::OpenFile(f.to_path_buf()));
            }
            ui.separator();
            if nav::plain(ui, "Rename File…") {
                acts.push(NavAct::Rename(f.to_path_buf()));
            }
            nav::move_menu(ui, folders, &dir, |to| {
                acts.push(match to {
                    Some(d) => NavAct::MoveFile(f.to_path_buf(), root.join(d)),
                    None => NavAct::NewFolderFor(f.to_path_buf()),
                })
            });
            ui.separator();
            if nav::item(ui, Pic::Icon(Icon::Trash, pal.danger), "Delete File…") {
                acts.push(NavAct::DeleteFile(f.to_path_buf()));
                ui.close();
            }
        });
        if !open {
            return;
        }
        // The request under the caret of the open file is highlighted.
        let here = (current == Some(f)).then(|| reqs.iter().rposition(|r| r.line <= caret.max(1)).unwrap_or(0));
        for (n, r) in reqs.iter().enumerate() {
            let mut job = egui::text::LayoutJob::default();
            job.append(&format!("{:<6} ", r.method), 0.0, egui::TextFormat::simple(egui::FontId::monospace(12.0), method_color(&r.method)));
            job.append(&r.title(), 0.0, egui::TextFormat::simple(egui::FontId::proportional(13.0), fg));
            let line = Row::new(depth + 1, job).selected(here == Some(n)).draggable().show(ui);
            let resp = line.resp.clone().on_hover_text(format!("{}\nclick: open · double-click: send", r.url));
            if resp.double_clicked() {
                acts.push(NavAct::Open(f.to_path_buf(), r.line, true));
            } else if resp.clicked() {
                acts.push(NavAct::Open(f.to_path_buf(), r.line, false));
            }
            nav::drag_source(&line, || ReqDrag(f.to_path_buf(), r.line));
            if nav::actions(ui, &line, here == Some(n), &[(Pic::Icon(Icon::Run, pal.ok), "Send")]).is_some() {
                acts.push(NavAct::Open(f.to_path_buf(), r.line, true));
            }
            resp.context_menu(|ui| {
                if nav::item(ui, Pic::Icon(Icon::Run, pal.ok), "Send") {
                    acts.push(NavAct::Open(f.to_path_buf(), r.line, true));
                    ui.close();
                }
                if nav::plain(ui, "Open") {
                    acts.push(NavAct::Open(f.to_path_buf(), r.line, false));
                }
                if nav::item(ui, Pic::Icon(Icon::Copy, fg), "Copy as cURL") {
                    acts.push(NavAct::CopyCurl(f.to_path_buf(), r.line));
                    ui.close();
                }
                ui.separator();
                if nav::plain(ui, "Duplicate") {
                    acts.push(NavAct::Duplicate(f.to_path_buf(), r.line));
                }
                crate::chrome::submenu_row(ui, crate::chrome::Lead::Gap, "Move to File", |ui| {
                    for other in files.iter().filter(|o| o.as_path() != f) {
                        let rel = other.strip_prefix(root).unwrap_or(other).display().to_string();
                        if nav::plain(ui, rel) {
                            acts.push(NavAct::MoveRequest(f.to_path_buf(), r.line, other.clone()));
                        }
                    }
                });
                ui.separator();
                if nav::item(ui, Pic::Icon(Icon::Trash, pal.danger), "Delete Request…") {
                    acts.push(NavAct::DeleteRequest(f.to_path_buf(), r.line, r.title()));
                    ui.close();
                }
            });
        }
    }

    fn nav_apply(&mut self, root: &Path, a: NavAct, host: &mut dyn Host) {
        match a {
            NavAct::Toggle(k) => {
                if !self.nav_closed.remove(&k) {
                    self.nav_closed.insert(k);
                }
            }
            NavAct::Open(f, line, send) => {
                self.open_request(&f, line, host);
                if send && let Some(r) = self.selected_request() {
                    self.send(r, host);
                }
            }
            NavAct::OpenFile(f) => {
                self.mode = Mode::File;
                host.open_file(&f);
                self.load_file(Some(f), host);
            }
            NavAct::NewRequest(f) => {
                let block = "### New request\nGET http://localhost:8080/\n";
                if let Some(line) = self.edit_file(&f, "New request", |t| Some(http::insert_request(t, block, None)), host) {
                    self.open_request(&f, line + 1, host);
                }
            }
            NavAct::NewFile(dir) => host.file_dialog(FileDialog::NewFile { dir, name: "requests.http".into() }),
            NavAct::Rename(path) => host.file_dialog(FileDialog::Rename { path }),
            NavAct::MoveFile(f, dir) => {
                if f.parent() != Some(dir.as_path()) {
                    // A failed move is told on the status bar by the core.
                    let _ = host.move_path(&f, &dir);
                    self.nav.clear();
                }
            }
            NavAct::NewFolderFor(f) => self.nav_ask = Some(nav::Ask::new(NavAsk::FolderFor(f), "New Folder", "Folder (in the project; a/b makes both):", "")),
            NavAct::DeleteFile(path) => host.file_dialog(FileDialog::Delete { path }),
            NavAct::CopyCurl(f, line) => {
                let text = std::fs::read_to_string(&f).unwrap_or_default();
                let file = http::parse(&text, &f);
                if let Some(r) = file.requests.iter().find(|r| r.line == line) {
                    let mut v = self.vars.clone();
                    v.file = file.vars.clone();
                    v.env = self.envs(host).get(&self.env);
                    host.ctx().copy_text(http::to_curl(r, &v));
                    host.set_status(&format!("Copied {} as cURL", r.title()));
                }
            }
            NavAct::Duplicate(f, line) => {
                let at = self.edit_file(
                    &f,
                    "Duplicate request",
                    |t| {
                        let title = http::parse(t, &f).requests.iter().find(|r| r.line == line).map(|r| r.title())?;
                        let block = http::rename_block(&http::request_text(t, line, &title)?, &format!("{title} (copy)"));
                        Some(http::insert_request(t, &block, Some(line)))
                    },
                    host,
                );
                if let Some(at) = at {
                    self.open_request(&f, at + 1, host);
                }
            }
            NavAct::MoveRequest(from, line, to) => {
                let src = std::fs::read_to_string(&from).unwrap_or_default();
                let Some(title) = http::parse(&src, &from).requests.iter().find(|r| r.line == line).map(|r| r.title()) else { return };
                let Some(block) = http::request_text(&src, line, &title) else { return };
                if let Some(at) = self.edit_file(&to, &format!("Moved {title} here"), |t| Some(http::insert_request(t, &block, None)), host) {
                    let why = format!("Moved {title} to {}", to.file_name().unwrap_or_default().to_string_lossy());
                    self.edit_file(&from, &why, |t| http::remove_request(t, line).map(|t| (t, 0)), host);
                    self.open_request(&to, at + 1, host);
                }
            }
            NavAct::DeleteRequest(f, line, title) => {
                let rel = f.strip_prefix(root).unwrap_or(&f).display().to_string();
                self.nav_confirm = Some(nav::Confirm::new(NavConfirm::DeleteRequest(f, line), "Delete Request", format!("Delete the request \"{title}\"?"), rel, "Delete"));
            }
        }
    }

    /// The navigator's questions (new folder, delete a request).
    pub(super) fn nav_dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        if let Some((NavAsk::FolderFor(f), name)) = nav::ask_dialog(ctx, "http-folder", &mut self.nav_ask)
            && let Some(root) = host.project_root()
        {
            let _ = host.move_path(&f, &root.join(name));
            self.nav.clear();
        }
        if let Some(NavConfirm::DeleteRequest(f, line)) = nav::confirm_dialog(ctx, "http-delete", &mut self.nav_confirm) {
            self.edit_file(&f, "Deleted a request", |t| http::remove_request(t, line).map(|t| (t, 0)), host);
        }
    }
}

fn method_color(m: &str) -> Color32 {
    match m {
        "GET" => Color32::from_rgb(0x2E, 0x9E, 0x5B),
        "POST" => Color32::from_rgb(0xD9, 0x7A, 0x2B),
        "PUT" | "PATCH" => Color32::from_rgb(0x2F, 0x7F, 0xD8),
        "DELETE" => Color32::from_rgb(0xD0, 0x4A, 0x3C),
        _ => Color32::from_rgb(0x88, 0x88, 0x88),
    }
}
