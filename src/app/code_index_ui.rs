//! The code index as the person sees it (the index itself: `crate::codeindex`):
//!
//! * **Code Index** dialog — opened from the status bar's "Code index" item:
//!   what is indexed (the project and its linked folders), add / remove a
//!   linked folder, the folders the project's own manifests point at, and
//!   Index now. The same setting as `index.also` in the personal
//!   `.kernway/workspace.json` (two views of one model) and the
//!   `code_index_set` tool.
//! * **The suggestion** in the status bar: a path dependency that leads out
//!   of the project (`Cargo.toml: path = "../kernway/…"`) is offered once —
//!   "Index ../kernway too? Add · No" — so a folder is never linked behind
//!   the person's back, and they learn that linking exists.

use super::App;
use crate::codeindex::{self, Suggestion};
use crate::dialog::{self, Outcome, Picker, Role, Size};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct CodeIndexUi {
    /// The dialog, while it is open.
    pub form: Option<Form>,
    /// The project's suggestions, looked for once per project (again after an answer).
    suggestions: Option<(PathBuf, Vec<Suggestion>)>,
}

pub(super) struct Form {
    /// The repository's worktrees inside the project (not indexed).
    pub twice: Vec<String>,
    /// The linked folders being edited (as stored: `../kernway`).
    pub linked: Vec<String>,
    /// The folder typed or chosen, added on Save.
    pub add: String,
    /// Give the first field the focus (on opening, after an error).
    focus: bool,
    /// Save was refused: why.
    error: Option<String>,
}

/// `1 symbol`, `2 symbols`.
pub(super) fn plural(n: i64, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// A folder to link, as typed: `None` = fine (or empty), else why not.
pub(super) fn check_folder(root: &Path, linked: &[String], add: &str) -> Result<Option<String>, String> {
    let add = add.trim();
    if add.is_empty() {
        return Ok(None);
    }
    let p = if Path::new(add).is_absolute() { PathBuf::from(add) } else { root.join(add) };
    let Ok(p) = p.canonicalize() else { return Err("No such folder".into()) };
    if !p.is_dir() {
        return Err("Not a folder".into());
    }
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if p.starts_with(&root) {
        return Err("Inside the project: it is indexed already".into());
    }
    let rel = codeindex::rel_from(&root, &p);
    if linked.contains(&rel) {
        return Err("Linked already".into());
    }
    Ok(Some(rel))
}

/// A folder in the dialog: its path on the left (cut to fit), a small button
/// at the right edge, `note` (why it is offered) under it. True when clicked.
fn folder_line(ui: &mut egui::Ui, w: f32, path: &str, note: Option<&str>, button: &str, tip: &str) -> bool {
    let h = ui.spacing().interact_size.y;
    let mut clicked = false;
    ui.allocate_ui_with_layout(egui::vec2(w, h), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        clicked = ui.small_button(button).on_hover_text(tip).clicked();
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(path).monospace()).truncate());
        });
    });
    if let Some(n) = note {
        ui.add(egui::Label::new(RichText::new(n).small().color(palette().muted)).truncate());
    }
    clicked
}

impl App {
    fn index_root(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|p| p.root.clone())
    }

    /// Open the Code Index dialog (status bar item, `code_index_dialog`).
    pub(super) fn open_code_index_form(&mut self) {
        let Some(root) = self.index_root() else { return };
        self.code_index.form = Some(Form { linked: codeindex::linked(&root), add: String::new(), focus: true, error: None, twice: crate::git::worktrees_inside_rel(&root) });
    }

    /// The project's suggestions (looked for once, and after each answer).
    pub(super) fn index_suggestions(&mut self) -> Vec<Suggestion> {
        let Some(root) = self.index_root() else { return vec![] };
        if self.code_index.suggestions.as_ref().is_none_or(|(r, _)| *r != root) {
            self.code_index.suggestions = Some((root.clone(), codeindex::suggest_links(&root)));
        }
        self.code_index.suggestions.as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
    }

    /// Link `paths` (added to those there), index them now.
    pub(super) fn set_linked_folders(&mut self, paths: Vec<String>) -> Result<(), String> {
        let root = self.index_root().ok_or("open a project first")?;
        codeindex::set_linked(&root, &paths).map_err(|e| e.to_string())?;
        self.code_index.suggestions = None;
        codeindex::Index::refresh_in_background(root, true);
        Ok(())
    }

    /// The suggestion in the status bar: "Index ../kernway too? Add · No".
    pub(super) fn code_index_suggestion(&mut self, ui: &mut egui::Ui) {
        let Some(s) = self.index_suggestions().into_iter().next() else { return };
        let pal = palette();
        // Right to left: No, Add, then the question.
        if ui.small_button("No").on_hover_text("Do not index it (not asked again for this project)").clicked() {
            if let Some(root) = self.index_root() {
                let _ = codeindex::ignore_suggestion(&root, &s.path);
            }
            self.code_index.suggestions = None;
        }
        if ui.small_button("Add").on_hover_text(format!("Index {} with the project (a linked folder)", s.path)).clicked() {
            let mut all = self.index_root().map(|r| codeindex::linked(&r)).unwrap_or_default();
            all.push(s.path.clone());
            if let Err(e) = self.set_linked_folders(all) {
                self.status = format!("Code index: {e}");
            }
        }
        ui.label(RichText::new(format!("Index {} too?", s.path)).small().color(pal.attention)).on_hover_text(format!(
            "{}.\nIts code is used from this project: indexed with it, agents find what it declares and where this project uses it.",
            s.why
        ));
    }

    /// The Code Index dialog, every frame while it is open.
    pub(super) fn code_index_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut f) = self.code_index.form.take() else { return };
        let Some(root) = self.index_root() else { return };
        let suggestions = self.index_suggestions();
        let check = check_folder(&root, &f.linked, &f.add);
        let field_error = check.as_ref().err().cloned().or_else(|| f.error.clone());
        let summary = match codeindex::progress(&root) {
            Some(codeindex::Progress::Ready { files, symbols }) => format!("{} in {}", plural(symbols, "symbol"), plural(files, "file")),
            Some(codeindex::Progress::Indexing { done, total }) => format!("Indexing {done}/{total}…"),
            Some(codeindex::Progress::TooBig) => format!("Not indexed on opening (more than {} files)", codeindex::AUTO_MAX_FILES),
            Some(codeindex::Progress::Failed(e)) => format!("Failed: {e}"),
            _ => "Checking…".into(),
        };
        let mut enter = false;
        let mut index_now = false;
        let mut remove: Option<usize> = None;
        let mut take: Option<String> = None;
        let pal = palette();
        let out = dialog::show(
            ctx,
            "code-index",
            "Code Index",
            Size::Medium,
            &[("Cancel", Role::Normal), ("Save", Role::Primary)],
            &[true, check.is_ok()],
            |ui| {
                index_now = ui.button("Index now").on_hover_text("Read the changed files again now (any size)").clicked();
            },
            |ui| {
                dialog::form(ui, "code-index", |form| {
                    form.row("Index", |ui, _| ui.label(summary.as_str()));
                    if let Some(n) = codeindex::note(&root) {
                        form.note(&n);
                    }
                    form.note("Symbols, uses and search over the code, docs and comments — what agents read through code_search, code_explore and code_symbols. Kept in .kernway/index/.");
                    form.row("Project", |ui, _| {
                        let full = root.display().to_string();
                        ui.add(egui::Label::new(RichText::new(&full).monospace()).truncate()).on_hover_text(full);
                    });
                    if !f.twice.is_empty() {
                        form.note(&format!("Not indexed or searched — worktrees of this repository, the same code again: {}", f.twice.join(", ")));
                    }
                    if f.linked.is_empty() {
                        form.row("Linked folders", |ui, _| ui.label(RichText::new("None: only the project is indexed").color(pal.muted)));
                    }
                    for (i, l) in f.linked.iter().enumerate() {
                        form.row(if i == 0 { "Linked folders" } else { "" }, |ui, w| {
                            if folder_line(ui, w, l, None, "Remove", &format!("Stop indexing {l}")) {
                                remove = Some(i);
                            }
                        });
                    }
                    let (r, _) = form.path_field("Add folder", &mut f.add, "../other-repo", Picker::folder().dir(root.parent().unwrap_or(&root)), field_error.as_deref());
                    if f.focus {
                        r.request_focus();
                        f.focus = false;
                    }
                    // Enter submits (egui takes the key: read it as the field lets go).
                    enter = r.lost_focus() && r.ctx.input(|i| i.key_pressed(egui::Key::Enter));
                    form.note("Folders outside the project whose code it uses (another repository, a shared library): indexed with it. Personal: kept in .kernway/workspace.json.");
                    for (i, s) in suggestions.iter().filter(|s| !f.linked.contains(&s.path)).enumerate() {
                        form.row(if i == 0 { "Found" } else { "" }, |ui, w| {
                            if folder_line(ui, w, &s.path, Some(&s.why), "Add", &format!("Link {}", s.path)) {
                                take = Some(s.path.clone());
                            }
                        });
                    }
                });
            },
        );
        if let Some(i) = remove {
            f.linked.remove(i);
        }
        if let Some(p) = take
            && !f.linked.contains(&p)
        {
            f.linked.push(p);
        }
        if index_now {
            codeindex::Index::refresh_in_background(root.clone(), true);
        }
        match out {
            Outcome::Clicked(1) => self.save_code_index_form(f),
            Outcome::None if enter => self.save_code_index_form(f),
            Outcome::None => self.code_index.form = Some(f),
            // Cancel, Esc, the window closed.
            _ => {}
        }
    }

    fn save_code_index_form(&mut self, mut f: Form) {
        let Some(root) = self.index_root() else { return };
        match check_folder(&root, &f.linked, &f.add) {
            Ok(add) => {
                f.linked.extend(add);
                if let Err(e) = self.set_linked_folders(f.linked.clone()) {
                    f.error = Some(e);
                    f.focus = true;
                    self.code_index.form = Some(f);
                }
            }
            Err(e) => {
                // Not saved: the dialog stays, the field marked, the focus back in it.
                f.error = Some(e);
                f.focus = true;
                self.code_index.form = Some(f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: a folder typed in the dialog is checked before it is linked.
    /// Input: empty, missing, inside the project, linked already, a sibling.
    /// Expected: nothing to add / the reason / `../lib`.
    #[test]
    fn a_folder_to_link_is_checked() {
        let tmp = std::env::temp_dir().join(format!("kw-link-check-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("app/src")).unwrap();
        std::fs::create_dir_all(tmp.join("lib")).unwrap();
        let app = tmp.join("app");
        assert_eq!(check_folder(&app, &[], "  "), Ok(None));
        assert_eq!(check_folder(&app, &[], "../nope"), Err("No such folder".into()));
        assert_eq!(check_folder(&app, &[], "src"), Err("Inside the project: it is indexed already".into()));
        assert_eq!(check_folder(&app, &["../lib".into()], "../lib"), Err("Linked already".into()));
        assert_eq!(check_folder(&app, &[], "../lib"), Ok(Some("../lib".into())));
        assert_eq!(check_folder(&app, &[], &tmp.join("lib").display().to_string()), Ok(Some("../lib".into())), "an absolute path too");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
