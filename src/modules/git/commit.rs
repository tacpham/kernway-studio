//! The Commit tool window (⌘0 / Alt+0) and the Git actions, as in IntelliJ:
//!
//! * the branch (its menu: New Branch…, each branch's Checkout / Merge into
//!   Current / Rebase Current onto / Delete, remote branches, Fetch),
//!   Update Project (⌘T: pull), Push (⇧⌘K, with the commits it sends), Stash;
//! * the changes, ticked to commit (conflicts first, unversioned files last
//!   and not ticked), Show Diff, Rollback… (⌥⌘Z), Open; a conflict's
//!   Resolve… (each conflicted region: Yours / Theirs / Both) or Accept
//!   Yours / Theirs for the whole file;
//! * the message, Amend, Commit (⌘K focuses it, ⌘⏎ commits) and Commit and Push.
//!
//! Git runs on a worker thread (`crate::vcs`); the window refreshes itself
//! every few seconds while it is open. Before an action rewrites files, what
//! is not committed goes to Local History (`Host::history_checkpoint`).

use super::Git;
use crate::chrome::{self, Icon};
use crate::dialog::{self, Outcome, Role, Size};
use crate::menu_items::text_item;
use crate::module::Host;
use crate::theme::palette;
use crate::vcs::{self, Branch, Change, Kind, Pick, Piece, State, Status};
use eframe::egui::{self, Color32, Key, Modifiers, RichText};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

/// What a refresh reads: the status, the branches, the stashes.
pub(super) type Loaded = (Status, Vec<Branch>, Vec<vcs::Stash>);

/// Something to do once the window is drawn (it needs the whole module and the host).
pub(super) type Act = Option<Box<dyn FnOnce(&mut Git, &mut dyn Host)>>;

/// A Git action running on a worker: its name and the answer.
pub(super) type Job = (String, Receiver<Result<String, String>>);

#[derive(Default)]
pub(super) struct CommitUi {
    pub repo: Option<PathBuf>,
    /// The project's folder inside the repository (`samples/shop/`), when
    /// the repository is above it: only its changes are listed, unless
    /// `whole_repo` (IntelliJ asks about such a root too).
    pub scope: Option<String>,
    pub whole_repo: bool,
    pub status: Option<Status>,
    pub loading: Option<Receiver<Result<Loaded, String>>>,
    pub loaded_at: Option<Instant>,
    pub branches: Vec<Branch>,
    pub stashes: Vec<vcs::Stash>,
    /// Ticked paths (a new change is ticked, an unversioned file is not).
    pub ticked: HashSet<String>,
    pub seen: HashSet<String>,
    pub message: String,
    pub amend: bool,
    pub sel: Option<String>,
    pub focus_message: bool,
    /// The project is not under Git — nothing wrong: the window offers
    /// Create Git Repository for this folder.
    pub no_repo: Option<PathBuf>,
    pub error: Option<String>,
    pub job: Option<Job>,
    /// After the job: push (Commit and Push).
    pub push_after: bool,
    /// The last job's outcome (MCP waits for it): (name, output or error).
    pub last: Option<(String, Result<String, String>)>,
    pub diff: Option<(String, String)>,
    pub rollback: Option<Vec<Change>>,
    /// The Push dialog: where it goes (or why it cannot), the commits it sends.
    pub push_dialog: Option<(Result<String, String>, Vec<(String, String)>)>,
    pub resolve: Option<Resolve>,
    pub new_branch: Option<String>,
    pub stash_dialog: Option<String>,
}

pub(super) struct Resolve {
    path: String,
    pieces: Vec<Piece>,
    picks: Vec<Pick>,
}

const MAC: bool = cfg!(target_os = "macos");

/// The keys (IntelliJ's): (modifiers, key) for Commit, Push, Update Project, Rollback, the tool window.
pub(super) fn keys() -> [(Modifiers, Key); 5] {
    let cmd = Modifiers::COMMAND;
    [
        (cmd, Key::K),
        (cmd | Modifiers::SHIFT, Key::K),
        (cmd, Key::T),
        (cmd | Modifiers::ALT, Key::Z),
        if MAC { (cmd, Key::Num0) } else { (Modifiers::ALT, Key::Num0) },
    ]
}

fn kind_letter(k: Kind) -> (&'static str, Color32) {
    match k {
        Kind::Modified => ("M", Color32::from_rgb(0x3D, 0x8B, 0xE8)),
        Kind::Added => ("A", Color32::from_rgb(0x59, 0xA8, 0x69)),
        Kind::Deleted => ("D", Color32::from_rgb(0x8C, 0x8C, 0x8C)),
        Kind::Renamed => ("R", Color32::from_rgb(0x3D, 0x8B, 0xE8)),
        Kind::Untracked => ("U", Color32::from_rgb(0xC0, 0x7A, 0x3A)),
        Kind::Conflicted => ("C", Color32::from_rgb(0xD0, 0x4A, 0x4A)),
    }
}

impl Git {
    fn commit_repo(&self, host: &dyn Host) -> Option<PathBuf> {
        crate::git::root(&host.project_root()?)
    }

    /// Open the tool window (⌘0), or ⌘K: with the message focused.
    pub(super) fn commit_open(&mut self, host: &mut dyn Host, focus_message: bool) {
        let Some(project) = host.project_root() else {
            host.set_status("Commit: open a project first");
            return;
        };
        let repo = match crate::git::root_why(&project) {
            Ok(r) => r,
            Err(e) => {
                // The window opens either way (it used to close at once,
                // which looked broken): a folder not under Git is normal and
                // gets Create Git Repository; anything else is git's error.
                if self.commit_shown && !focus_message {
                    host.hide_tool_window(super::COMMIT_WINDOW);
                    self.commit_shown = false;
                    return;
                }
                self.c = if e.contains("not a git repository") {
                    CommitUi { no_repo: Some(project), ..CommitUi::default() }
                } else {
                    CommitUi { error: Some(format!("Git cannot read this project's repository:\n\n{e}")), ..CommitUi::default() }
                };
                host.show_tool_window(super::COMMIT_WINDOW);
                self.commit_shown = true;
                return;
            }
        };
        let scope = host.project_root().and_then(|p| {
            let (proj, top) = (p.canonicalize().ok()?, repo.canonicalize().ok()?);
            let rel = proj.strip_prefix(&top).ok()?.to_string_lossy().replace('\\', "/");
            (!rel.is_empty()).then(|| format!("{rel}/"))
        });
        let c = &mut self.c;
        if c.repo.as_ref() != Some(&repo) || c.scope != scope {
            *c = CommitUi::default();
            c.repo = Some(repo);
            c.scope = scope;
        }
        if self.commit_shown && !focus_message {
            host.hide_tool_window(super::COMMIT_WINDOW);
            self.commit_shown = false;
            return;
        }
        let c = &mut self.c;
        c.focus_message |= focus_message;
        c.loaded_at = None;
        // The others on the left close (one at a time, as in IntelliJ).
        host.show_tool_window(super::COMMIT_WINDOW);
        self.commit_shown = true;
    }

    /// Create Git Repository: `git init` in the project folder, then the
    /// window shows it like any repository.
    pub(super) fn commit_init(&mut self, host: &mut dyn Host) -> Result<PathBuf, String> {
        let Some(dir) = self.c.no_repo.clone().or_else(|| host.project_root()) else { return Err("no project is open".into()) };
        if let Some(repo) = crate::git::root(&dir) {
            return Err(format!("already in a Git repository: {}", repo.display()));
        }
        if let Err(e) = vcs::init(&dir) {
            self.c.error = Some(format!("Create Git Repository: {e}"));
            return Err(e);
        }
        host.set_status(&format!("Created a Git repository in {}", dir.display()));
        self.in_repo.borrow_mut().clear();
        self.c = CommitUi::default();
        self.commit_shown = false;
        self.commit_open(host, false);
        self.c.repo.clone().ok_or_else(|| "git init ran, but no repository was found".into())
    }

    /// Read the status (and branches, stashes) on a worker.
    fn commit_reload(&mut self, host: &dyn Host) {
        let Some(repo) = self.c.repo.clone() else { return };
        if self.c.loading.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let r = vcs::status(&repo).map(|s| (s, vcs::branches(&repo).unwrap_or_default(), vcs::stashes(&repo)));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.c.loading = Some(rx);
        self.c.loaded_at = Some(Instant::now());
    }

    /// Run a Git action on a worker; its outcome goes to the status bar.
    pub(super) fn commit_job(&mut self, host: &mut dyn Host, name: &str, f: impl FnOnce(&Path) -> Result<String, String> + Send + 'static) {
        let Some(repo) = self.c.repo.clone() else { return };
        if self.c.job.is_some() {
            host.set_status("Git is busy");
            return;
        }
        // Git is about to rewrite files: what is not committed goes to Local History first.
        if (matches!(name, "Checkout" | "Merge" | "Rebase" | "Rollback" | "Stash" | "Update Project" | "Unstash" | "Abort") || name.starts_with("Accept"))
            && let Ok(st) = vcs::status(&repo)
        {
            let files: Vec<PathBuf> = st.changes.iter().map(|c| repo.join(&c.path)).collect();
            host.history_checkpoint(&files, &format!("Before git {name}"));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let _ = tx.send(f(&repo));
            ctx.request_repaint();
        });
        self.c.job = Some((name.to_string(), rx));
        host.set_status(&format!("{name}…"));
    }

    pub(super) fn commit_poll(&mut self, host: &mut dyn Host) {
        if let Some(rx) = &self.c.loading
            && let Ok(r) = rx.try_recv()
        {
            self.c.loading = None;
            match r {
                Ok((s, b, st)) => {
                    // New changes are ticked (unversioned files are not), as in IntelliJ.
                    let now: HashSet<String> = s.changes.iter().map(|c| c.path.clone()).collect();
                    for c in &s.changes {
                        if !self.c.seen.contains(&c.path) && c.kind != Kind::Untracked {
                            self.c.ticked.insert(c.path.clone());
                        }
                    }
                    self.c.ticked.retain(|p| now.contains(p));
                    self.c.seen = now;
                    self.c.status = Some(s);
                    self.c.branches = b;
                    self.c.stashes = st;
                    self.c.error = None;
                }
                Err(e) => self.c.error = Some(e),
            }
        }
        if let Some((name, rx)) = &self.c.job
            && let Ok(r) = rx.try_recv()
        {
            let name = name.clone();
            self.c.job = None;
            self.c.last = Some((name.clone(), r.clone()));
            match r {
                Ok(out) => {
                    let line = out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
                    host.set_status(&if line.is_empty() { format!("{name}: done") } else { format!("{name}: {line}") });
                    if name == "Commit" {
                        self.c.message.clear();
                        self.c.amend = false;
                        if std::mem::take(&mut self.c.push_after) {
                            self.commit_push_dialog(host);
                        }
                    }
                }
                Err(e) => {
                    self.c.push_after = false;
                    host.set_status(&format!("{name} failed: {}", e.lines().last().unwrap_or("")));
                    self.c.error = Some(format!("{name}: {e}"));
                }
            }
            self.c.loaded_at = None;
            // Files git changed (pull, checkout, rollback): open tabs follow.
            host.reload_open_files();
        }
        // Refresh every 3 s while it is open (edits, a terminal's git…).
        if self.commit_shown && self.c.loaded_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
            self.commit_reload(host);
        }
        if self.commit_shown || self.c.job.is_some() {
            host.ctx().request_repaint_after(Duration::from_millis(500));
        }
    }

    /// The changes the window lists: the project's folder only, unless the whole repository is asked for.
    fn commit_visible(&self) -> Vec<Change> {
        let Some(s) = &self.c.status else { return vec![] };
        match (&self.c.scope, self.c.whole_repo) {
            (Some(scope), false) => s.changes.iter().filter(|c| c.path.starts_with(scope.as_str()) || c.from.as_deref().is_some_and(|f| f.starts_with(scope.as_str()))).cloned().collect(),
            _ => s.changes.clone(),
        }
    }

    /// ⌘K / Commit: save everything, then commit the ticked files.
    fn commit_now(&mut self, host: &mut dyn Host, push: bool) {
        // Only what is listed and ticked (a hidden file is never committed by surprise).
        let files: Vec<String> = self.commit_visible().iter().filter(|c| self.c.ticked.contains(&c.path) && c.kind != Kind::Conflicted).map(|c| c.path.clone()).collect();
        if self.c.message.trim().is_empty() {
            self.c.error = Some("Write a commit message first".into());
            self.c.focus_message = true;
            return;
        }
        if files.is_empty() && !self.c.amend {
            self.c.error = Some("Tick the files to commit".into());
            return;
        }
        host.save_all("before a commit");
        let (msg, amend) = (self.c.message.clone(), self.c.amend);
        self.c.push_after = push;
        self.commit_job(host, "Commit", move |r| vcs::commit(r, &msg, &files, amend).map(|h| format!("committed {h}")));
    }

    /// ⇧⌘K: what would be pushed, then Push.
    pub(super) fn commit_push_dialog(&mut self, host: &dyn Host) {
        let Some(repo) = self.c.repo.clone().or_else(|| self.commit_repo(host)) else { return };
        self.c.repo = Some(repo.clone());
        // Read now, not from the Commit window's status: that one is only
        // loaded while the window is open.
        self.c.push_dialog = Some((vcs::push_target(&repo), vcs::outgoing(&repo)));
    }

    pub(super) fn commit_update(&mut self, host: &mut dyn Host) {
        if self.c.repo.is_none() {
            self.c.repo = self.commit_repo(host);
        }
        host.save_all("before Update Project");
        self.commit_job(host, "Update Project", vcs::pull);
    }

    /// ⌥⌘Z: roll back the ticked (or selected) changes, after asking.
    pub(super) fn commit_rollback_selected(&mut self) {
        let Some(s) = &self.c.status else { return };
        let mut v: Vec<Change> = s.changes.iter().filter(|c| self.c.ticked.contains(&c.path) && c.kind != Kind::Untracked).cloned().collect();
        if v.is_empty()
            && let Some(sel) = &self.c.sel
        {
            v = s.changes.iter().filter(|c| &c.path == sel).cloned().collect();
        }
        if !v.is_empty() {
            self.c.rollback = Some(v);
        }
    }

    fn commit_show_diff(&mut self, host: &mut dyn Host, c: &Change) {
        let Some(repo) = &self.c.repo else { return };
        match vcs::diff(repo, c) {
            Ok(d) => self.c.diff = Some((c.path.clone(), if d.trim().is_empty() { "(no textual changes)".into() } else { d })),
            Err(e) => host.set_status(&format!("Diff: {e}")),
        }
    }

    fn commit_resolve(&mut self, host: &mut dyn Host, path: &str) {
        let Some(repo) = &self.c.repo else { return };
        let Ok(text) = std::fs::read_to_string(repo.join(path)) else { return };
        let pieces = vcs::conflicts(&text);
        let n = pieces.iter().filter(|p| matches!(p, Piece::Conflict { .. })).count();
        if n == 0 {
            // No markers left (edited by hand): it only needs marking.
            let (r, p) = (repo.clone(), path.to_string());
            self.commit_job(host, "Mark as Resolved", move |_| vcs::mark_resolved(&r, &p).map(|_| String::new()));
            return;
        }
        self.c.resolve = Some(Resolve { path: path.to_string(), pieces, picks: vec![Pick::None; n] });
    }

    /// The tool window (left).
    pub(super) fn commit_window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = palette();
        // The title, like the other tool windows on the left (one header style).
        let mut refresh = false;
        crate::module::nav_tree::header(ui, crate::module::nav_tree::Pic::Glyph(crate::icons::Glyph::Git, pal.accent), "Commit", |ui| {
            if crate::chrome::icon_button(ui, crate::chrome::Icon::Refresh, "Refresh", true).clicked() {
                refresh = true;
            }
        });
        if refresh {
            self.c.loaded_at = None;
        }
        if let Some(dir) = self.c.no_repo.clone() {
            // Not under Git: nothing is wrong, the person may start using it.
            ui.add_space(8.0);
            ui.label(RichText::new("This project is not under Git version control.").color(pal.muted));
            ui.add_space(6.0);
            if ui.button("Create Git Repository").on_hover_text(format!("git init in {}", dir.display())).clicked() {
                let _ = self.commit_init(host);
            }
            return;
        }
        let Some(s) = self.c.status.clone() else {
            ui.add_space(8.0);
            match &self.c.error {
                Some(e) => ui.label(RichText::new(e).color(pal.danger)),
                None => ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading the repository…");
                }).response,
            };
            return;
        };
        let mut act: Act = None;
        // ---- The branch, Update, Push, Stash.
        ui.horizontal(|ui| {
            let branch = s.branch.clone().unwrap_or_else(|| format!("HEAD {}", s.head));
            // The branch glyph is drawn (no font has ⎇).
            ui.add(crate::icons::image(crate::icons::Glyph::Git, pal.muted, 14.0));
            let b = ui.add(egui::Button::new((RichText::new(branch).strong(), chrome::atom(Icon::ChevronDown, None, 10.0))).frame(false)).on_hover_text("Branches: switch, new, merge, rebase");
            let bs = self.c.branches.clone();
            egui::Popup::menu(&b).show(|ui| {
                ui.set_min_width(260.0);
                if crate::menu_items::chrome_menu_item(ui, Icon::Plus, "New Branch…") {
                    act = Some(Box::new(|g: &mut Git, _h: &mut dyn Host| g.c.new_branch = Some(String::new())));
                    ui.close();
                }
                if text_item(ui, "Fetch", true) {
                    act = Some(Box::new(|g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Fetch", vcs::fetch)));
                    ui.close();
                }
                ui.separator();
                ui.label(RichText::new("Local Branches").small().color(palette().muted));
                for br in bs.iter().filter(|b| !b.remote) {
                    // The current branch: a drawn dot (kept as wide when absent, so names line up).
                    let dot = chrome::Lead::Icon(Icon::Dot, if br.current { palette().accent } else { Color32::TRANSPARENT });
                    chrome::submenu_row(ui, dot, &format!("{}  {}", br.name, br.track), |ui| {
                        let n = br.name.clone();
                        if !br.current {
                            if text_item(ui, "Checkout", true) {
                                let n = n.clone();
                                act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Checkout", move |r| vcs::checkout(r, &n, false).map(|_| format!("on {n}")))));
                                ui.close();
                            }
                            if text_item(ui, &format!("Merge '{n}' into Current"), true) {
                                let n = n.clone();
                                act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Merge", move |r| vcs::merge(r, &n).map(|c| if c.is_empty() { format!("merged {n}") } else { format!("{} conflict(s) to resolve", c.len()) }))));
                                ui.close();
                            }
                            if text_item(ui, &format!("Rebase Current onto '{n}'"), true) {
                                let n = n.clone();
                                act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Rebase", move |r| vcs::rebase(r, &n).map(|c| if c.is_empty() { format!("rebased onto {n}") } else { format!("{} conflict(s) to resolve", c.len()) }))));
                                ui.close();
                            }
                            if text_item(ui, "Delete", true) {
                                let n = n.clone();
                                act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Delete Branch", move |r| vcs::delete_branch(r, &n, false).map(|_| format!("deleted {n}")))));
                                ui.close();
                            }
                        } else {
                            ui.label(RichText::new(br.subject.chars().take(60).collect::<String>()).color(palette().muted));
                        }
                    });
                }
                let remote: Vec<&Branch> = bs.iter().filter(|b| b.remote).collect();
                if !remote.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Remote Branches").small().color(palette().muted));
                    for br in remote {
                        // Its icon in the icon column, as the local branches' dot.
                        if crate::icons::menu_item(ui, crate::icons::Glyph::Synonym, &format!("{}  (Checkout)", br.name), true).clicked() {
                            let n = br.name.clone();
                            act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Checkout", move |r| vcs::checkout(r, &n, true).map(|_| format!("tracking {n}")))));
                            ui.close();
                        }
                    }
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.c.job.is_some() || self.c.loading.is_some() {
                    ui.spinner();
                }
                let k = keys();
                // Drawn arrows with the commit counts (ahead / behind); named for screen readers.
                let arrow = |i: Icon, n: u32| {
                    let mut a = egui::Atoms::new(chrome::atom(i, None, 13.0));
                    if n > 0 {
                        a.push_right(n.to_string());
                    }
                    a
                };
                let push = ui.button(arrow(Icon::ArrowUp, s.ahead));
                push.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Push…"));
                if push.on_hover_text(format!("Push…  {}", crate::module::key_text(k[1].0, k[1].1))).clicked() {
                    act = Some(Box::new(|g: &mut Git, h: &mut dyn Host| g.commit_push_dialog(h)));
                }
                let pull = ui.button(arrow(Icon::ArrowDown, s.behind));
                pull.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Update Project"));
                if pull.on_hover_text(format!("Update Project (pull)  {}", crate::module::key_text(k[2].0, k[2].1))).clicked() {
                    act = Some(Box::new(|g: &mut Git, h: &mut dyn Host| g.commit_update(h)));
                }
                let st = ui.button("Stash").on_hover_text("Stash changes, or apply a stash");
                let stashes = self.c.stashes.clone();
                egui::Popup::menu(&st).show(|ui| {
                    if text_item(ui, "Stash Changes…", true) {
                        act = Some(Box::new(|g: &mut Git, _h: &mut dyn Host| g.c.stash_dialog = Some(String::new())));
                        ui.close();
                    }
                    for x in &stashes {
                        chrome::submenu_row(ui, chrome::Lead::Gap, &x.message, |ui| {
                            let i = x.index;
                            if text_item(ui, "Pop (apply and drop)", true) {
                                act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Unstash", move |r| vcs::unstash(r, i, true).map(|_| "applied".into()))));
                                ui.close();
                            }
                            if text_item(ui, "Apply", true) {
                                act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Unstash", move |r| vcs::unstash(r, i, false).map(|_| "applied".into()))));
                                ui.close();
                            }
                            if text_item(ui, "Drop", true) {
                                act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Drop Stash", move |r| vcs::drop_stash(r, i).map(|_| "dropped".into()))));
                                ui.close();
                            }
                        });
                    }
                });
            });
        });
        // ---- A merge / rebase in progress.
        if s.state != State::Clean {
            let what = match s.state {
                State::Merging => "Merging",
                State::Rebasing => "Rebasing",
                State::CherryPicking => "Cherry-picking",
                State::Reverting => "Reverting",
                State::Clean => "",
            };
            let conflicts = s.changes.iter().filter(|c| c.kind == Kind::Conflicted).count();
            egui::Frame::new().fill(pal.attention.gamma_multiply(0.18)).corner_radius(4.0).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(if conflicts > 0 { format!("{what}: {conflicts} conflict(s) to resolve") } else { format!("{what}: all resolved") }).strong());
                    let state = s.state;
                    if ui.add_enabled(conflicts == 0, egui::Button::new("Continue")).clicked() {
                        act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Continue", move |r| vcs::continue_or_abort(r, state, false).map(|_| "done".into()))));
                    }
                    if ui.button("Abort").clicked() {
                        act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, "Abort", move |r| vcs::continue_or_abort(r, state, true).map(|_| "aborted".into()))));
                    }
                });
            });
        }
        if let Some(e) = &self.c.error {
            ui.label(RichText::new(e.lines().last().unwrap_or("")).small().color(pal.danger)).on_hover_text(e);
        }
        ui.separator();
        // ---- The changes.
        // Which repository, and (when it is above the project) which part of it is listed.
        let repo_name = self.c.repo.as_ref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let scope = self.c.scope.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("Repository: {repo_name}")).small().color(pal.muted)).on_hover_text(self.c.repo.as_ref().map(|r| r.display().to_string()).unwrap_or_default());
            if let Some(sc) = &scope {
                ui.label(RichText::new(format!("— above this project; showing {sc} only")).small().color(pal.attention)).on_hover_text("The project's folder has no Git repository of its own: Git uses the one above it. Its other files are not listed (and never committed from here) unless you show the whole repository.");
                ui.checkbox(&mut self.c.whole_repo, RichText::new("Whole repository").small());
            }
        });
        let visible = self.commit_visible();
        let n_ticked = visible.iter().filter(|c| self.c.ticked.contains(&c.path)).count();
        ui.horizontal(|ui| {
            let mut all = n_ticked == visible.len() && !visible.is_empty();
            if ui.checkbox(&mut all, RichText::new(format!("Changes  {} file{}", visible.len(), if visible.len() == 1 { "" } else { "s" })).strong()).changed() {
                self.c.ticked = if all { visible.iter().map(|c| c.path.clone()).collect() } else { HashSet::new() };
            }
        });
        let list_h = (ui.available_height() - 170.0).max(80.0);
        egui::ScrollArea::vertical().id_salt("commit-changes").max_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
            if visible.is_empty() {
                ui.label(RichText::new("No changes").color(pal.muted));
            }
            let mut group = None;
            for c in &visible {
                let g = match c.kind {
                    Kind::Conflicted => "Merge Conflicts",
                    Kind::Untracked => "Unversioned Files",
                    _ => "",
                };
                if group != Some(g) && !g.is_empty() {
                    ui.label(RichText::new(g).small().color(if c.kind == Kind::Conflicted { pal.danger } else { pal.muted }));
                }
                group = Some(g);
                let mut on = self.c.ticked.contains(&c.path);
                let r = ui.horizontal(|ui| {
                    if ui.checkbox(&mut on, "").changed() {
                        if on {
                            self.c.ticked.insert(c.path.clone());
                        } else {
                            self.c.ticked.remove(&c.path);
                        }
                    }
                    let (l, col) = kind_letter(c.kind);
                    ui.label(RichText::new(l).monospace().strong().color(col));
                    let (dir, name) = c.path.rsplit_once('/').unwrap_or(("", c.path.as_str()));
                    let sel = self.c.sel.as_deref() == Some(c.path.as_str());
                    let label = ui.add(egui::Button::selectable(sel, RichText::new(name).color(if c.kind == Kind::Deleted { pal.muted } else { ui.visuals().text_color() })).frame(false));
                    if !dir.is_empty() {
                        // Long folders end in "…" rather than widening the window.
                        ui.add(egui::Label::new(RichText::new(dir).small().color(pal.muted)).truncate()).on_hover_text(dir);
                    }
                    // A conflict: Resolve… right there (IntelliJ's Merge… of its Conflicts dialog).
                    if c.kind == Kind::Conflicted && ui.small_button("Resolve…").clicked() {
                        let p = c.path.clone();
                        act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_resolve(h, &p)));
                    }
                    label
                });
                let resp = r.inner;
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("change {} {}", kind_letter(c.kind).0, c.path)));
                if resp.clicked() {
                    self.c.sel = Some(c.path.clone());
                }
                if resp.double_clicked() {
                    let c = c.clone();
                    act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| {
                        if c.kind == Kind::Conflicted {
                            g.commit_resolve(h, &c.path);
                        } else {
                            g.commit_show_diff(h, &c);
                        }
                    }));
                }
                let c2 = c.clone();
                resp.context_menu(|ui| {
                    if c2.kind == Kind::Conflicted {
                        if text_item(ui, "Resolve…", true) {
                            let p = c2.path.clone();
                            act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_resolve(h, &p)));
                            ui.close();
                        }
                        for (label, ours) in [("Accept Yours", true), ("Accept Theirs", false)] {
                            if text_item(ui, label, true) {
                                let p = c2.path.clone();
                                act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_job(h, label, move |r| vcs::accept_side(r, &p, ours).map(|_| "resolved".into()))));
                                ui.close();
                            }
                        }
                        ui.separator();
                    }
                    if text_item(ui, "Show Diff", true) {
                        let c = c2.clone();
                        act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| g.commit_show_diff(h, &c)));
                        ui.close();
                    }
                    if c2.kind != Kind::Deleted && text_item(ui, "Open", true) {
                        let p = c2.path.clone();
                        act = Some(Box::new(move |g: &mut Git, h: &mut dyn Host| {
                            if let Some(r) = g.c.repo.clone() {
                                h.open_file(&r.join(&p));
                            }
                        }));
                        ui.close();
                    }
                    if c2.kind != Kind::Untracked && c2.kind != Kind::Conflicted {
                        let k = keys()[3];
                        if text_item(ui, &format!("Rollback…  {}", crate::module::key_text(k.0, k.1)), true) {
                            let c = c2.clone();
                            act = Some(Box::new(move |g: &mut Git, _h: &mut dyn Host| g.c.rollback = Some(vec![c])));
                            ui.close();
                        }
                    }
                });
            }
        });
        ui.separator();
        // ---- The message and Commit.
        ui.horizontal(|ui| {
            if ui.checkbox(&mut self.c.amend, "Amend").on_hover_text("Change the last commit instead of making a new one").changed() && self.c.amend && self.c.message.trim().is_empty()
                && let Some(r) = &self.c.repo
            {
                self.c.message = vcs::last_message(r);
            }
        });
        let r = ui.add(egui::TextEdit::multiline(&mut self.c.message).desired_rows(4).desired_width(f32::INFINITY).hint_text("Commit message").id_salt("commit-message"));
        if std::mem::take(&mut self.c.focus_message) {
            r.request_focus();
        }
        let ctrl_enter = r.has_focus() && ui.input_mut(|i| crate::chrome::consume_exact(i, Modifiers::COMMAND, Key::Enter));
        // (Wraps on a narrow window rather than holding it wide.)
        ui.horizontal_wrapped(|ui| {
            let busy = self.c.job.is_some();
            let label = if self.c.amend { "Amend Commit" } else { "Commit" };
            if (dialog::button(ui, label, Role::Primary, !busy).on_hover_text(format!("{label}  {}", if MAC { "⌘⏎" } else { "Ctrl+Enter" })).clicked() || ctrl_enter) && !busy {
                act = Some(Box::new(|g: &mut Git, h: &mut dyn Host| g.commit_now(h, false)));
            }
            if dialog::button(ui, "Commit and Push…", Role::Normal, !busy).clicked() {
                act = Some(Box::new(|g: &mut Git, h: &mut dyn Host| g.commit_now(h, true)));
            }
            ui.label(RichText::new(format!("{n_ticked} ticked")).small().color(pal.muted));
        });
        if let Some(f) = act {
            f(self, host);
        }
    }

    /// The dialogs: diff, rollback, push, resolve, new branch, stash.
    pub(super) fn commit_dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        if let Some((path, d)) = self.c.diff.clone() {
            let out = dialog::show(ctx, "git-diff", &format!("Diff: {path}"), Size::Large, &[("Close", Role::Primary)], &[true], |_| {}, |ui| crate::chrome::diff_view(ui, &d));
            if !matches!(out, Outcome::None) {
                self.c.diff = None;
            }
        }
        if let Some(v) = self.c.rollback.clone() {
            let out = dialog::show(ctx, "git-rollback", "Rollback Changes", Size::Small, &[("Cancel", Role::Normal), ("Rollback", Role::Primary)], &[true, true], |_| {}, |ui| {
                ui.label(format!("Throw away the changes of {} file{}? They go back to the last commit.", v.len(), if v.len() == 1 { "" } else { "s" }));
                for c in v.iter().take(12) {
                    ui.label(RichText::new(&c.path).monospace().small());
                }
                ui.label(RichText::new("Added files are unstaged and stay on disk. Local History keeps the open files' text.").small().color(palette().muted));
            });
            match out {
                Outcome::Clicked(1) => {
                    self.c.rollback = None;
                    host.save_all("before a rollback");
                    self.commit_job(host, "Rollback", move |r| vcs::rollback(r, &v).map(|_| "rolled back".into()));
                }
                Outcome::None => {}
                _ => self.c.rollback = None,
            }
        }
        if let Some((target, v)) = self.c.push_dialog.clone() {
            let can = target.is_ok() && !v.is_empty();
            let out = dialog::show(ctx, "git-push", "Push Commits", Size::Small, &[("Cancel", Role::Normal), ("Push", Role::Primary)], &[true, can], |_| {}, |ui| {
                match &target {
                    Ok(t) => ui.label(t),
                    Err(e) => ui.label(RichText::new(e).color(palette().danger)),
                };
                ui.add_space(4.0);
                if v.is_empty() {
                    ui.label(RichText::new("Nothing to push.").color(palette().muted));
                }
                for (h, s) in v.iter().take(20) {
                    ui.label(RichText::new(format!("{h}  {s}")).monospace().small());
                }
            });
            match out {
                Outcome::Clicked(1) => {
                    self.c.push_dialog = None;
                    self.commit_job(host, "Push", |r| vcs::push(r, false));
                }
                Outcome::None => {}
                _ => self.c.push_dialog = None,
            }
        }
        if let Some(mut name) = self.c.new_branch.clone() {
            let ok = !name.trim().is_empty() && !name.contains(' ');
            let out = dialog::show(ctx, "git-new-branch", "Create New Branch", Size::Small, &[("Cancel", Role::Normal), ("Create", Role::Primary)], &[true, ok], |_| {}, |ui| {
                ui.label("New branch name:");
                let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(300.0).id_salt("git-branch-name"));
                r.request_focus();
                ui.label(RichText::new("Made from the current commit, and checked out.").small().color(palette().muted));
            });
            match out {
                Outcome::Clicked(1) => {
                    self.c.new_branch = None;
                    let n = name.trim().to_string();
                    self.commit_job(host, "New Branch", move |r| vcs::new_branch(r, &n).map(|_| format!("on {n}")));
                }
                Outcome::None => self.c.new_branch = Some(name),
                _ => self.c.new_branch = None,
            }
        }
        if let Some(mut msg) = self.c.stash_dialog.clone() {
            let out = dialog::show(ctx, "git-stash", "Stash Changes", Size::Small, &[("Cancel", Role::Normal), ("Stash", Role::Primary)], &[true, true], |_| {}, |ui| {
                ui.label("Message:");
                ui.add(egui::TextEdit::singleline(&mut msg).desired_width(300.0).id_salt("git-stash-msg"));
                ui.label(RichText::new("Unversioned files are stashed too.").small().color(palette().muted));
            });
            match out {
                Outcome::Clicked(1) => {
                    self.c.stash_dialog = None;
                    host.save_all("before a stash");
                    self.commit_job(host, "Stash", move |r| vcs::stash(r, &msg, true).map(|_| "stashed".into()));
                }
                Outcome::None => self.c.stash_dialog = Some(msg),
                _ => self.c.stash_dialog = None,
            }
        }
        self.commit_resolve_dialog(ctx, host);
    }

    fn commit_resolve_dialog(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(mut res) = self.c.resolve.take() else { return };
        let done = res.picks.iter().all(|p| *p != Pick::None);
        let pal = palette();
        let mut all: Option<Pick> = None;
        let out = dialog::show(
            ctx,
            "git-resolve",
            &format!("Merge: {}", res.path),
            Size::Large,
            &[("Cancel", Role::Normal), ("Apply", Role::Primary)],
            &[true, done],
            |ui| {
                if ui.button("Accept Yours (all)").clicked() {
                    all = Some(Pick::Ours);
                }
                if ui.button("Accept Theirs (all)").clicked() {
                    all = Some(Pick::Theirs);
                }
            },
            |ui| {
                let left = res.picks.iter().filter(|p| **p == Pick::None).count();
                ui.label(RichText::new(if left == 0 { "All conflicts resolved: Apply writes the file and marks it resolved.".to_string() } else { format!("{left} of {} conflict(s) to resolve", res.picks.len()) }).color(if left == 0 { pal.ok } else { pal.attention }));
                ui.add_space(4.0);
                let mut k = 0;
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    for p in &res.pieces {
                        let Piece::Conflict { ours, theirs, ours_label, theirs_label, .. } = p else { continue };
                        let pick = &mut res.picks[k];
                        egui::Frame::new().stroke(egui::Stroke::new(1.0, if *pick == Pick::None { pal.danger } else { pal.gutter_border })).corner_radius(4.0).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("Conflict {}", k + 1)).strong());
                                for (label, v) in [("Yours", Pick::Ours), ("Theirs", Pick::Theirs), ("Both", Pick::Both)] {
                                    if ui.add(egui::Button::selectable(*pick == v, label)).clicked() {
                                        *pick = v;
                                    }
                                }
                            });
                            ui.columns(2, |c| {
                                c[0].label(RichText::new(format!("Yours ({})", if ours_label.is_empty() { "HEAD" } else { ours_label })).small().color(pal.muted));
                                c[0].label(RichText::new(ours.trim_end()).monospace());
                                c[1].label(RichText::new(format!("Theirs ({theirs_label})")).small().color(pal.muted));
                                c[1].label(RichText::new(theirs.trim_end()).monospace());
                            });
                        });
                        ui.add_space(6.0);
                        k += 1;
                    }
                });
            },
        );
        if let Some(p) = all {
            res.picks.iter_mut().for_each(|x| *x = p);
        }
        match out {
            Outcome::Clicked(1) => {
                let Some(repo) = self.c.repo.clone() else { return };
                let text = vcs::resolve(&res.pieces, &res.picks);
                let full = repo.join(&res.path);
                // Written as kernway writes (Local History keeps both versions).
                if let Err(e) = host.write_file(&full, &text, "Merge conflicts resolved") {
                    host.set_status(&format!("Merge: {e}"));
                    return;
                }
                let p = res.path.clone();
                self.commit_job(host, "Resolve", move |r| vcs::mark_resolved(r, &p).map(|_| "resolved".into()));
            }
            Outcome::None => self.c.resolve = Some(res),
            _ => {}
        }
    }

    /// An agent's Git action, run the way the window does (its outcome: `last`).
    pub(super) fn tool_job(&mut self, host: &mut dyn Host, name: &str, f: impl FnOnce(&Path) -> Result<String, String> + Send + 'static) -> Result<(), String> {
        if self.c.repo.is_none() {
            self.c.repo = self.commit_repo(host);
        }
        if self.c.repo.is_none() {
            return Err("the project is not in a Git repository".into());
        }
        if self.c.job.is_some() {
            return Err("Git is busy with another action".into());
        }
        self.c.last = None;
        self.commit_job(host, name, f);
        Ok(())
    }

    pub(super) fn repo_for_tool(&mut self, host: &dyn Host) -> Result<PathBuf, String> {
        if self.c.repo.is_none() {
            self.c.repo = self.commit_repo(host);
        }
        self.c.repo.clone().ok_or_else(|| "the project is not in a Git repository".into())
    }

    /// The tool window as the tests see it: (branch, "K path ticked" rows, conflicts dialog open).
    pub(super) fn commit_state(&self) -> (Option<String>, Vec<String>, bool, bool) {
        let s = self.c.status.as_ref();
        (
            s.and_then(|s| s.branch.clone()),
            self.commit_visible().iter().map(|c| format!("{} {}{}", kind_letter(c.kind).0, c.path, if self.c.ticked.contains(&c.path) { " [x]" } else { "" })).collect(),
            self.c.resolve.is_some(),
            self.c.job.is_some() || self.c.loading.is_some(),
        )
    }
}
