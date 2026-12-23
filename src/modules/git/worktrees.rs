//! The repository's worktrees (docs/WORKTREES.md W2), a tab of the Git tool
//! window: every checkout of the repository the project is in — path,
//! branch, head, changed files, ahead / behind the main checkout's branch,
//! locked / prunable — with Open in New Window, Compare with the main
//! branch (the diff on the right), Remove (asks first; refuses one with
//! changes) and Prune.
//!
//! `git worktree list --porcelain` is the source of truth (`vcs::worktrees`);
//! git runs on a worker thread, the answer is applied in `worktrees_poll`.
//! Read when the tab is opened and on Refresh — no timer.

use super::Git;
use crate::dialog::{self, Outcome, Role, Size};
use crate::git;
use crate::icons::{self, Glyph};
use crate::module::Host;
use crate::vcs::{self, Worktree};
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Which half of the Git window shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GitTab {
    #[default]
    Log,
    Worktrees,
}

/// The most of a Compare diff shown (a worktree's whole build output must not be held and drawn).
pub(super) const DIFF_MAX: usize = 2 * 1024 * 1024;

/// `d` cut to [`DIFF_MAX`] at a line end, saying so.
pub(super) fn cap_diff(d: String) -> Arc<str> {
    if d.len() <= DIFF_MAX {
        return d.into();
    }
    let mut end = DIFF_MAX;
    while !d.is_char_boundary(end) {
        end -= 1;
    }
    let end = d[..end].rfind('\n').map(|i| i + 1).unwrap_or(end);
    format!("{}\n… cut here: the diff is {:.1} MB, the first 2 MB are shown (git diff in a terminal shows it all).\n", &d[..end], d.len() as f64 / (1024.0 * 1024.0)).into()
}

/// A Compare diff (or why there is none).
pub(super) type Diff = Result<Arc<str>, String>;
/// The worktrees listed (shared, not copied each frame), or why not.
pub(super) type List = Result<Arc<Vec<Worktree>>, String>;

pub(super) enum Msg {
    /// `here`: the entry (as listed) that is the project open in this window.
    List { repo: PathBuf, here: Option<PathBuf>, result: Result<Arc<Vec<Worktree>>, String> },
    Compare { path: PathBuf, result: Result<Arc<str>, String> },
    Done { what: &'static str, result: Result<String, String> },
}

pub(super) struct WorktreesView {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub tab: GitTab,
    /// The repository listed (the project's), and its worktrees.
    pub repo: Option<PathBuf>,
    pub list: Option<Result<Arc<Vec<Worktree>>, String>>,
    /// The listed worktree open in this window (found by the worker: no git while drawing).
    pub here: Option<PathBuf>,
    pub loading: bool,
    pub selected: Option<PathBuf>,
    /// Compare with the main branch: (the worktree, its diff — None while it runs).
    pub compare: Option<(PathBuf, Option<Diff>)>,
    /// Remove asks first: the worktree to confirm.
    pub confirm: Option<Worktree>,
    /// The last Remove / Prune: what it did or why it could not.
    pub last: Option<(&'static str, Result<String, String>)>,
}

impl Default for WorktreesView {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { tx, rx, tab: GitTab::default(), repo: None, list: None, here: None, loading: false, selected: None, compare: None, confirm: None, last: None }
    }
}

fn canon(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// Off the UI thread: the repository `project` is in, its worktrees, and which one is `project`.
pub(super) fn read_list(project: &Path) -> (Option<PathBuf>, Option<PathBuf>, List) {
    let Some(top) = git::root(project) else { return (None, None, Err("The project is not in a Git repository".into())) };
    let result = vcs::worktrees(&top);
    let here = result.as_ref().ok().and_then(|v| v.iter().find(|w| canon(&w.path) == canon(&top)).map(|w| w.path.clone()));
    (Some(top), here, result.map(Arc::new))
}

/// Why Remove may not run for `w` (None: it may, after asking).
pub(super) fn remove_refusal(w: &Worktree, open_here: bool) -> Option<String> {
    if w.main {
        return Some("The main checkout is not removed as a worktree".into());
    }
    if open_here {
        return Some("It is open in this window — open another project first".into());
    }
    if w.locked.is_some() {
        return Some("It is locked (git worktree unlock first)".into());
    }
    if w.unreachable {
        let short: String = w.head.chars().take(8).collect();
        return Some(format!("Its detached HEAD {short} is on no branch — removing it would leave those commits on nothing; make a branch there first"));
    }
    match w.changes {
        Some(n) if n > 0 => Some(format!("It has {n} changed file{} — commit or roll them back first", if n == 1 { "" } else { "s" })),
        _ => None,
    }
}

/// What Remove deletes besides the checked-out files: the ignored ones.
pub(super) fn ignored_note(w: &Worktree) -> String {
    match w.ignored {
        Some(0) => "It has no ignored files.".into(),
        Some(n) => format!("Its {n} ignored file{} and folder{} (.env, local databases, build output…) are deleted too — git keeps no copy of them.", if n == 1 { "" } else { "s" }, if n == 1 { "" } else { "s" }),
        None => "Ignored files in it (.env, local databases, build output…) are deleted too — git keeps no copy of them.".into(),
    }
}

impl Git {
    /// The project's folder (its repository is found off the UI thread).
    fn wt_project(&self, host: &dyn Host) -> Option<PathBuf> {
        host.project_root().or_else(|| self.project.clone())
    }

    /// Read the list again (the tab opened, Refresh, after Remove / Prune).
    pub(super) fn worktrees_load(&mut self, host: &dyn Host) {
        let Some(project) = self.wt_project(host) else {
            self.w.list = Some(Err("No project is open".into()));
            return;
        };
        self.w.loading = true;
        let tx = self.w.tx.clone();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let (repo, here, result) = read_list(&project);
            let _ = tx.send(Msg::List { repo: repo.unwrap_or(project), here, result });
            ctx.request_repaint();
        });
    }

    fn worktree_compare(&mut self, w: &Worktree, host: &dyn Host) {
        let Some(base) = self.w.list.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| vcs::main_branch(l)).map(str::to_string) else {
            self.w.compare = Some((w.path.clone(), Some(Err("The main checkout is not on a branch: nothing to compare with".into()))));
            return;
        };
        let path = w.path.clone();
        self.w.compare = Some((path.clone(), None));
        let tx = self.w.tx.clone();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let result = vcs::compare_with(&path, &base).map(|d| if d.trim().is_empty() { format!("No difference from {base}.").into() } else { cap_diff(d) });
            let _ = tx.send(Msg::Compare { path, result });
            ctx.request_repaint();
        });
    }

    fn worktree_job(&mut self, what: &'static str, host: &dyn Host, f: impl FnOnce(&Path) -> Result<String, String> + Send + 'static) {
        let Some(repo) = self.w.repo.clone().or_else(|| self.wt_project(host)) else { return };
        self.w.loading = true;
        let tx = self.w.tx.clone();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let result = f(&repo);
            let _ = tx.send(Msg::Done { what, result });
            ctx.request_repaint();
        });
    }

    /// Prune: forget the worktrees whose folders are gone.
    pub(super) fn worktrees_prune(&mut self, host: &dyn Host) {
        self.worktree_job("Prune", host, |r| vcs::prune_worktrees(r).map(|o| if o.is_empty() { "Nothing to prune".into() } else { o }));
    }

    pub(super) fn worktrees_poll(&mut self, host: &mut dyn Host) {
        while let Ok(m) = self.w.rx.try_recv() {
            match m {
                Msg::List { repo, here, result } => {
                    self.w.loading = false;
                    self.w.here = here;
                    self.w.repo = Some(repo);
                    self.w.list = Some(result);
                }
                Msg::Compare { path, result } => {
                    if self.w.compare.as_ref().is_some_and(|(p, _)| *p == path) {
                        self.w.compare = Some((path, Some(result)));
                    }
                }
                Msg::Done { what, result } => {
                    host.set_status(&match &result {
                        Ok(o) => format!("{what}: {}", o.lines().next().unwrap_or("done")),
                        Err(e) => format!("{what}: {e}"),
                    });
                    self.w.last = Some((what, result));
                    self.worktrees_load(host);
                }
            }
        }
    }

    /// `w` is the worktree open in this window (as the last list found).
    fn open_here(&self, w: &Worktree) -> bool {
        self.w.here.as_ref() == Some(&w.path)
    }

    /// The Worktrees tab of the Git window.
    pub(super) fn worktrees_window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = crate::theme::palette();
        if self.w.list.is_none() && !self.w.loading {
            self.worktrees_load(host);
        }
        let mut refresh = false;
        let mut prune = false;
        let list = self.w.list.clone();
        ui.horizontal(|ui| {
            ui.add(icons::image(Glyph::Folder, pal.muted, 14.0));
            let repo = self.w.repo.as_ref().map(|r| r.display().to_string()).unwrap_or_default();
            ui.label(RichText::new("Worktrees").strong());
            if let Some(Ok(v)) = &list {
                ui.label(RichText::new(format!("{} of {}", v.len(), v.first().map(|m| m.path.display().to_string()).unwrap_or(repo))).small().color(pal.muted));
            }
            if self.w.loading {
                ui.spinner();
            }
            if icons::button(ui, Glyph::Refresh, "Refresh").clicked() {
                refresh = true;
            }
            let any_prunable = matches!(&list, Some(Ok(v)) if v.iter().any(|w| w.prunable.is_some()));
            if ui.add_enabled(!self.w.loading, egui::Button::new("Prune")).on_hover_text(if any_prunable { "Forget the worktrees whose folders are gone (git worktree prune)" } else { "Forget the worktrees whose folders are gone (none now)" }).clicked() {
                prune = true;
            }
            if let Some((what, r)) = &self.w.last {
                let (text, col) = match r {
                    Ok(o) => (format!("{what}: {}", o.lines().next().unwrap_or("done")), pal.muted),
                    Err(e) => (format!("{what}: {e}"), pal.danger),
                };
                ui.label(RichText::new(text).small().color(col));
            }
        });
        ui.separator();
        let v = match list {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading worktrees…");
                });
                return;
            }
            Some(Err(e)) => {
                ui.colored_label(pal.danger, e);
                return;
            }
            Some(Ok(v)) => v,
        };
        let base = vcs::main_branch(&v).map(str::to_string);
        let mut act: Option<(&'static str, Worktree)> = None;
        let compare = self.w.compare.clone();
        let show_diff = compare.is_some();
        let mut rows = |ui: &mut egui::Ui, this: &mut Self| {
            egui::ScrollArea::vertical().id_salt("git-worktrees").auto_shrink([false, false]).show(ui, |ui| {
                for w in v.iter() {
                    let here = this.open_here(w);
                    let on = this.w.selected.as_ref() == Some(&w.path);
                    let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(6, 3)).corner_radius(3.0).fill(if on { ui.visuals().selection.bg_fill } else { egui::Color32::TRANSPARENT });
                    let r = frame
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let branch = w.branch.clone().unwrap_or_else(|| if w.bare { "(bare)".into() } else { "(detached)".into() });
                                ui.label(RichText::new(branch).strong().color(pal.accent));
                                let short: String = w.head.chars().take(8).collect();
                                ui.label(RichText::new(short).monospace().small().color(pal.muted));
                                if w.main {
                                    ui.label(RichText::new("main checkout").small().color(pal.muted));
                                }
                                if here {
                                    ui.label(RichText::new("this window").small().color(pal.accent));
                                }
                                match w.changes {
                                    Some(0) => ui.label(RichText::new("clean").small().color(pal.muted)),
                                    Some(n) => ui.label(RichText::new(format!("{n} changed")).small().color(pal.attention)),
                                    None => ui.label(""),
                                };
                                if !w.main && base.is_some() && w.prunable.is_none() {
                                    ui.label(RichText::new(format!("↑{} ↓{}", w.ahead, w.behind)).small()).on_hover_text(format!("{} commit(s) not on {b}, {} on {b} not here", w.ahead, w.behind, b = base.as_deref().unwrap_or("")));
                                }
                                if let Some(why) = &w.locked {
                                    ui.label(RichText::new("locked").small().color(pal.attention)).on_hover_text(if why.is_empty() { "locked (no reason given)" } else { why.as_str() });
                                }
                                if let Some(why) = &w.prunable {
                                    ui.label(RichText::new("prunable").small().color(pal.danger)).on_hover_text(why.as_str());
                                }
                            });
                            ui.label(RichText::new(w.path.display().to_string()).monospace().small());
                        })
                        .response
                        .interact(egui::Sense::click());
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, on, format!("{} {}", w.branch.as_deref().unwrap_or("(detached)"), w.path.display())));
                    if r.clicked() {
                        this.w.selected = Some(w.path.clone());
                    }
                    if r.double_clicked() && !here && w.path.is_dir() {
                        act = Some(("open", w.clone()));
                    }
                    r.context_menu(|ui| {
                        let exists = w.path.is_dir();
                        if icons::menu_item(ui, Glyph::FolderOpen, "Open in New Window", exists && !here).clicked() {
                            act = Some(("open", w.clone()));
                            ui.close();
                        }
                        let can_compare = exists && !w.main && base.is_some();
                        if icons::menu_item(ui, Glyph::Diff, &format!("Compare with {}", base.as_deref().unwrap_or("the main branch")), can_compare).clicked() {
                            act = Some(("compare", w.clone()));
                            ui.close();
                        }
                        if icons::menu_item(ui, Glyph::Copy, "Copy Path", true).clicked() {
                            ui.ctx().copy_text(w.path.display().to_string());
                            ui.close();
                        }
                        ui.separator();
                        let refusal = remove_refusal(w, here);
                        let r = icons::menu_item(ui, Glyph::Rollback, "Remove Worktree…", refusal.is_none());
                        let r = match &refusal {
                            Some(why) => r.on_disabled_hover_text(why.as_str()),
                            None => r,
                        };
                        if r.clicked() {
                            act = Some(("remove", w.clone()));
                            ui.close();
                        }
                    });
                    ui.add_space(2.0);
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Right-click a worktree: Open in New Window, Compare with the main branch, Remove. Double-click opens it.").small().color(pal.muted));
            });
        };
        if show_diff {
            crate::theme::splitter_panel(ui, egui::Panel::left("git-worktrees-panel").default_size(520.0).resizable(true).frame(egui::Frame::new()), |ui| rows(ui, self));
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let Some((path, d)) = &compare else { return };
                let mut close = false;
                ui.horizontal(|ui| {
                    ui.add(icons::image(Glyph::Diff, pal.muted, 14.0));
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    ui.label(RichText::new(format!("{name} compared with {}", base.as_deref().unwrap_or("main"))).strong());
                    if ui.small_button("Close").clicked() {
                        close = true;
                    }
                });
                match d {
                    None => {
                        ui.spinner();
                    }
                    Some(Err(e)) => {
                        ui.colored_label(pal.danger, e);
                    }
                    Some(Ok(d)) => egui::ScrollArea::vertical().id_salt("git-worktree-diff").auto_shrink([false, false]).show(ui, |ui| crate::chrome::diff_view(ui, d)).inner,
                }
                if close {
                    self.w.compare = None;
                }
            });
        } else {
            rows(ui, self);
        }
        match act {
            Some(("open", w)) => host.open_in_new_window(&w.path),
            Some(("compare", w)) => self.worktree_compare(&w, host),
            Some(("remove", w)) => self.w.confirm = Some(w),
            _ => {}
        }
        if refresh {
            self.w.last = None;
            self.worktrees_load(host);
        }
        if prune {
            self.worktrees_prune(host);
        }
    }

    /// Remove asks first.
    pub(super) fn worktree_dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(w) = self.w.confirm.clone() else { return };
        let here = self.open_here(&w);
        let refusal = remove_refusal(&w, here);
        let out = dialog::show(ctx, "git-worktree-remove", "Remove Worktree", Size::Small, &[("Cancel", Role::Normal), ("Remove", Role::Danger)], &[true, refusal.is_none()], |_| {}, |ui| {
            let pal = crate::theme::palette();
            ui.label(format!("Remove the worktree on {}?", w.branch.as_deref().unwrap_or("a detached HEAD")));
            ui.label(RichText::new(w.path.display().to_string()).monospace().small());
            ui.add_space(4.0);
            match &refusal {
                Some(why) => ui.label(RichText::new(why).color(pal.danger)),
                None => {
                    ui.label(RichText::new("Its folder is deleted (it has no changes); the branch and its commits stay in the repository.").small().color(pal.muted));
                    ui.label(RichText::new(ignored_note(&w)).small().color(pal.attention))
                }
            };
        });
        match out {
            Outcome::Clicked(1) if refusal.is_none() => {
                self.w.confirm = None;
                let path = w.path.clone();
                if self.w.compare.as_ref().is_some_and(|(p, _)| *p == path) {
                    self.w.compare = None;
                }
                self.worktree_job("Remove", host, move |r| vcs::remove_worktree(r, &path).map(|_| format!("removed {}", path.display())));
            }
            Outcome::None => {}
            _ => self.w.confirm = None,
        }
    }

    /// For git_state / probes: the rows as the tab shows them.
    pub(super) fn worktrees_state(&self) -> serde_json::Value {
        let rows = match &self.w.list {
            Some(Ok(v)) => serde_json::json!(v.iter().map(worktree_json).collect::<Vec<_>>()),
            Some(Err(e)) => serde_json::json!({ "error": e }),
            None => serde_json::Value::Null,
        };
        serde_json::json!({ "tab": format!("{:?}", self.w.tab), "repository": self.w.repo, "worktrees": rows, "comparing": self.w.compare.as_ref().map(|(p, _)| p), "confirm_remove": self.w.confirm.as_ref().map(|w| &w.path) })
    }
}

pub(super) fn worktree_json(w: &Worktree) -> serde_json::Value {
    serde_json::json!({ "path": w.path, "branch": w.branch, "head": w.head, "main": w.main, "bare": w.bare, "changes": w.changes, "ahead": w.ahead, "behind": w.behind, "locked": w.locked, "prunable": w.prunable })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: W2 — Remove is offered only for a clean, unlocked, linked
    /// worktree not open in this window (the dialog's Remove button and the
    /// menu item follow it; vcs::remove_worktree refuses on its own too).
    /// Input: worktrees: main, dirty (3 changes), locked, clean; one open here.
    /// Expected: a refusal for each but the clean one not open here.
    #[test]
    fn remove_is_refused_for_dirty_main_locked_and_open() {
        let wt = |main: bool, changes: usize, locked: bool| Worktree { path: "/t/x".into(), main, changes: Some(changes), locked: locked.then(String::new), ..Default::default() };
        assert!(remove_refusal(&wt(true, 0, false), false).unwrap().contains("main checkout"));
        assert!(remove_refusal(&wt(false, 3, false), false).unwrap().contains("3 changed files"));
        assert!(remove_refusal(&wt(false, 0, true), false).unwrap().contains("locked"));
        assert!(remove_refusal(&wt(false, 0, false), true).unwrap().contains("open in this window"));
        assert_eq!(remove_refusal(&wt(false, 0, false), false), None);
        let detached = Worktree { unreachable: true, head: "abcdef1234".into(), ..wt(false, 0, false) };
        assert!(remove_refusal(&detached, false).unwrap().contains("abcdef12 is on no branch"));
    }

    /// Purpose: W2 review — the Remove dialog says ignored files go with the folder.
    /// Input: worktrees with 3, 0 and an unknown number of ignored entries.
    /// Expected: the count named; "no ignored files"; the general warning.
    #[test]
    fn remove_dialog_names_ignored_files() {
        let wt = |ignored| Worktree { ignored, ..Default::default() };
        assert!(ignored_note(&wt(Some(3))).starts_with("Its 3 ignored files and folders (.env"));
        assert_eq!(ignored_note(&wt(Some(0))), "It has no ignored files.");
        assert!(ignored_note(&wt(None)).contains("deleted too"));
    }

    /// Purpose: W2 review — a Compare diff is capped at 2 MB, cut at a line end, saying so.
    /// Input: a 3 MB diff of 100-byte lines; a small one.
    /// Expected: ≤ 2 MB + the note, ends with the "cut here" line; the small one unchanged.
    #[test]
    fn compare_diff_is_capped() {
        let line = format!("+{}\n", "x".repeat(99));
        let big = line.repeat(3 * 1024 * 1024 / 100);
        let c = cap_diff(big);
        assert!(c.contains("… cut here: the diff is 3.0 MB"), "{}", &c[c.len() - 200..]);
        assert!(c.len() <= DIFF_MAX + 200);
        assert!(c.trim_end().ends_with("shows it all)."));
        assert_eq!(&*cap_diff("+a\n".into()), "+a\n");
    }
}
