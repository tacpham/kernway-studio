//! Scratch sessions: use the HTTP client or the database console right away,
//! without creating a project first.
//!
//! * Opening HTTP or Database with no project open creates a temporary
//!   project in `~/.kernway-studio/scratch/quick-<date>-<time>` and opens it. Everything
//!   works as in a real project: `.http` files, connections, the vault.
//! * Its secrets are still encrypted (`.kernway/secrets.json`), but with a
//!   random key that lives only in this process ([`Vault::ephemeral`]) — no
//!   master password to invent for a quick check, and nothing readable left
//!   behind on disk.
//! * Leaving it (quitting, or opening another folder): an untouched session is
//!   deleted silently; otherwise kernway asks **Save… / Don't Save / Cancel**.
//!   *Save…* copies it into a folder you pick and, if it holds secrets, asks
//!   for a real master password to re-encrypt them with.
//! * Sessions a crash left behind are removed after a week.

use super::App;
use super::secrets::VaultState;
use crate::dialog::{Outcome, Role, Size};
use crate::theme::palette;
use crate::vault::Vault;
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};

/// What to do once the scratch session is saved or discarded.
#[derive(Clone, Debug)]
pub(crate) enum AfterScratch {
    /// The window was closing: close it.
    Close,
    /// Another folder was being opened: open it.
    Open(PathBuf),
    /// File ▸ Save Scratch Session: switch to the saved project.
    Stay,
}

/// Tests: where quick sessions live.
pub fn scratch_root_for_test() -> Option<PathBuf> {
    root()
}

/// Where scratch sessions live: `~/.kernway-studio/scratch`.
pub fn root() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".kernway-studio").join("scratch"))
}

/// Is `p` inside the scratch area (never remembered as "last project")?
pub fn is_scratch(p: &Path) -> bool {
    // (Not `canonicalize().unwrap_or_default()`: an empty path is a prefix of every path.)
    root().is_some_and(|r| p.starts_with(&r) || r.canonicalize().is_ok_and(|c| p.starts_with(c)))
}

#[cfg(test)]
mod is_scratch_tests {
    #[test]
    fn only_paths_under_the_scratch_root_are_scratch() {
        // The scratch root need not exist.
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
        assert!(super::is_scratch(&home.join(".kernway-studio/scratch/quick-1")));
        assert!(!super::is_scratch(std::path::Path::new("/w/shop")));
    }
}

/// Files of the user's in the session: their own files or run configurations.
/// What kernway writes by itself on open (project.json, workspace.json,
/// .gitignore, logs) does not count; saved connections are checked apart.
pub fn has_files(dir: &Path) -> bool {
    fn walk(d: &Path, top: &Path) -> bool {
        let Ok(rd) = std::fs::read_dir(d) else { return false };
        rd.flatten().any(|e| {
            let p = e.path();
            let rel = p.strip_prefix(top).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            if rel == ".kernway" {
                return p.join("launch.json").is_file();
            }
            if p.is_dir() { walk(&p, top) } else { true }
        })
    }
    walk(dir, dir)
}

/// Copy `from` into `to` (recursively), leaving files that already exist in
/// `to` alone. `skip` (relative paths) are not copied.
fn copy_tree(from: &Path, to: &Path, skip: &[&str]) -> std::io::Result<()> {
    fn go(dir: &Path, from: &Path, to: &Path, skip: &[&str]) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)?.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(from).unwrap_or(&p);
            if skip.iter().any(|s| Path::new(s) == rel) {
                continue;
            }
            let dst = to.join(rel);
            if p.is_dir() {
                std::fs::create_dir_all(&dst)?;
                go(&p, from, to, skip)?;
            } else if !dst.exists() {
                std::fs::copy(&p, &dst)?;
            }
        }
        Ok(())
    }
    std::fs::create_dir_all(to)?;
    go(from, from, to, skip)
}

impl App {
    /// No project open: create a scratch session and open it.
    pub(super) fn start_scratch(&mut self) {
        if self.project.is_some() {
            return;
        }
        let Some(root) = root() else { return };
        // Sessions a crash left behind: their secrets are unreadable anyway
        // (the key died with the process); drop them after a week.
        if let Ok(rd) = std::fs::read_dir(&root) {
            for e in rd.flatten() {
                let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() > 7 * 86_400);
                if old {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        // "quick-2026-11-26-2302" (local time): readable in the project switcher.
        let stamp = crate::logfmt::fmt_local(crate::logfmt::now_ms(), true);
        let stamp: String = stamp.get(..16).unwrap_or(&stamp).chars().filter(|c| *c != ':').map(|c| if c == ' ' { '-' } else { c }).collect();
        let mut dir = root.join(format!("quick-{stamp}"));
        for n in 2.. {
            if !dir.exists() {
                break;
            }
            dir = root.join(format!("quick-{stamp}-{n}"));
        }
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.log(format!("[scratch] cannot create {}: {e}", dir.display()));
            return;
        }
        let dir = dir.canonicalize().unwrap_or(dir);
        self.open_folder(dir.clone());
        self.quick.dir = Some(dir.clone());
        self.secrets.vault = VaultState::Unlocked(Box::new(Vault::ephemeral()));
        // The modules get ready for it (HTTP starts on its request form).
        self.mods.events.push(super::host::ModuleEvent::QuickSessionStarted);
        self.log(format!("[scratch] quick session in {} — kernway asks whether to keep it when you leave", dir.display()));
    }

    /// What the user did in the session, in words (empty = nothing to keep).
    /// Files on disk (connections, `.http` files…) and work that lives only in
    /// memory (the SQL console, the modules' — HTTP's request form…) both count.
    pub(super) fn scratch_work(&self) -> Vec<String> {
        let Some(dir) = &self.quick.dir else { return vec![] };
        let mut w = vec![];
        if dir.join(crate::workspace::DIR).join(crate::vault::FILE).is_file() {
            w.push("database connections".to_string());
        }
        if has_files(dir) {
            w.push("files and run configurations".to_string());
        }
        w.extend(self.modules_quick_session_work());
        w
    }

    /// Leaving the scratch session for `then`. Returns true if the caller may
    /// go ahead now (nothing to keep); otherwise the Save dialog is shown and
    /// the action runs once the user has answered.
    pub(super) fn leave_scratch(&mut self, then: AfterScratch) -> bool {
        if self.quick.dir.is_none() {
            return true;
        }
        if !self.scratch_work().is_empty() {
            self.quick.prompt = Some(then);
            return false;
        }
        self.discard_scratch();
        true
    }

    fn discard_scratch(&mut self) {
        if let Some(dir) = self.quick.dir.take() {
            let _ = std::fs::remove_dir_all(&dir);
            self.log("[scratch] session discarded");
        }
    }

    /// The window is being closed: keep it open while the scratch question is pending.
    pub(super) fn scratch_on_close_request(&mut self, ctx: &egui::Context) {
        // macOS: Cmd+Q / Quit / Dock ▸ Quit don't close the window first;
        // macos_quit cancels them while a quick session is open and tells us.
        #[cfg(target_os = "macos")]
        {
            crate::macos_quit::set_guard((self.quick.dir.is_some() || self.modules_hold_leave()) && !self.quick.allow_close);
            let quit = crate::macos_quit::take_request();
            if quit {
                self.save_all("quit");
            }
            if quit && self.quick.prompt.is_none() && self.modules_may_leave(&crate::module::Leave::Quit) && self.leave_scratch(AfterScratch::Close) {
                self.after_scratch(ctx, AfterScratch::Close, None);
            }
        }
        if self.quick.allow_close || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        // Closing the window saves every file first (IntelliJ).
        self.save_all("closing");
        // Uncommitted database changes first, then the quick session.
        if !self.modules_may_leave(&crate::module::Leave::Quit) || !self.leave_scratch(AfterScratch::Close) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            // Kept open (the person chose to stay): a later quit is a plain one.
            self.mods.restart = false;
        }
    }

    pub(super) fn after_scratch(&mut self, ctx: &egui::Context, then: AfterScratch, saved: Option<PathBuf>) {
        match then {
            AfterScratch::Close => {
                self.quick.allow_close = true;
                #[cfg(target_os = "macos")]
                crate::macos_quit::allow();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            AfterScratch::Open(p) => self.open_folder(p),
            AfterScratch::Stay => {
                if let Some(p) = saved {
                    self.open_folder(p);
                }
            }
        }
    }

    /// Copy the session into `target`, re-encrypt its secrets there (the vault
    /// was re-keyed by the caller), delete the scratch folder, then go on.
    pub(super) fn finish_scratch_save(&mut self, ctx: &egui::Context, target: PathBuf, then: AfterScratch) {
        let Some(dir) = self.quick.dir.clone() else { return };
        self.save_workspace_state();
        // secrets.json is written fresh with the new key; the old file is unreadable.
        let skip = [format!(".kernway/{}", crate::vault::FILE)];
        let skip: Vec<&str> = skip.iter().map(String::as_str).collect();
        // Work that only lived in memory becomes files of the saved project.
        let extra: Vec<(String, String)> = self.mods.list.iter().flat_map(|m| m.quick_session_files()).collect();
        let res = copy_tree(&dir, &target, &skip).map_err(|e| e.to_string()).and_then(|_| {
            for (name, text) in &extra {
                let f = target.join(name);
                // Append to an existing file rather than replace it.
                let old = std::fs::read_to_string(&f).unwrap_or_default();
                std::fs::write(&f, old + text).map_err(|e| e.to_string())?;
            }
            Ok(())
        }).and_then(|_| match &self.secrets.vault {
            VaultState::Unlocked(v) if v.doc.as_object().is_some_and(|o| !o.is_empty()) => v.save(&target.join(crate::workspace::DIR)).map_err(|e| e.to_string()),
            _ => Ok(()),
        });
        match res {
            Ok(()) => {
                self.log(format!("[scratch] session saved to {}", target.display()));
                self.quick.dir = None;
                let _ = std::fs::remove_dir_all(&dir);
                self.after_scratch(ctx, then, Some(target));
            }
            Err(e) => self.log(format!("[scratch] could not save to {}: {e}", target.display())),
        }
    }

    /// The vault holds secrets → they need a real master password before saving.
    fn scratch_needs_password(&self) -> bool {
        matches!(&self.secrets.vault, VaultState::Unlocked(v) if v.doc.as_object().is_some_and(|o| !o.is_empty()))
    }

    /// Save… / Don't Save / Cancel.
    pub(super) fn scratch_window(&mut self, ctx: &egui::Context) {
        // "Save…" was clicked: pick the folder only once the dialog's window is
        // gone (two passes later). Opening the OS folder picker while another
        // window of ours is still up froze the app on macOS.
        if let Some((then, at)) = self.quick.pick.take() {
            if ctx.cumulative_pass_nr() < at + 2 {
                self.quick.pick = Some((then, at));
                ctx.request_repaint();
                return;
            }
            let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
            let mut picker = rfd::FileDialog::new().set_title("Save quick session to…");
            if let Some(h) = home {
                picker = picker.set_directory(h); // not a protected folder (Documents asks for permission)
            }
            // UI acceptance tests answer the OS folder picker through this variable.
            let picked = std::env::var_os("KERNWAY_TEST_PICK_FOLDER").map(PathBuf::from).or_else(|| picker.pick_folder());
            let Some(target) = picked else {
                self.quick.prompt = Some(then); // back to the question
                return;
            };
            if self.scratch_needs_password() {
                // Re-key with a real password first (the vault module asks; secrets.rs finishes the save).
                self.quick.save_to = Some((target, then));
                self.secrets.ask = Some(crate::module::SecretsAsk::SetPassword);
            } else {
                self.finish_scratch_save(ctx, target, then);
            }
            return;
        }
        let Some(then) = self.quick.prompt.clone() else { return };
        // Saved: the manual HTTP request → requests.http, the console SQL → queries.sql.
        let pal = palette();
        let leaving = match then {
            AfterScratch::Close => "Before kernway studio closes",
            AfterScratch::Open(_) => "Before another folder opens",
            AfterScratch::Stay => "Save this quick session as a project",
        };
        let buttons = [("Don't Save", Role::Normal), ("Cancel", Role::Normal), ("Save…", Role::Primary)];
        let secrets = self.scratch_needs_password();
        let work = self.scratch_work().join(", ");
        let outcome = crate::dialog::show(ctx, "scratch", "Save Quick Session?", Size::Small, &buttons, &[true, true, true], |_| {}, |ui| {
            ui.label(format!("{leaving}: keep what you did in this quick session?"));
            if !work.is_empty() {
                ui.label(RichText::new(format!("It has {work}.")).strong());
            }
            ui.label(RichText::new("Save… copies it into a folder you choose, as a normal project. Don't Save deletes it.").color(pal.muted));
            if secrets {
                ui.label(RichText::new("It holds passwords: you will set a master password to keep them encrypted.").color(pal.muted));
            }
        });
        match outcome {
            Outcome::Clicked(0) => {
                self.quick.prompt = None;
                self.discard_scratch();
                self.after_scratch(ctx, then, None);
            }
            Outcome::Clicked(1) | Outcome::Closed => self.quick.prompt = None,
            Outcome::Clicked(2) => {
                self.quick.prompt = None;
                self.quick.pick = Some((then, ctx.cumulative_pass_nr()));
                ctx.request_repaint();
            }
            _ => {}
        }
    }
}

/// Entry points for the UI acceptance tests (tests/ui_acceptance.rs): the
/// same code paths a user's action takes, for steps that need an OS window
/// the headless harness doesn't have (folder picker, project switcher).
#[doc(hidden)]
impl App {
    /// After the uncommitted-changes question: go on leaving (quick session next).
    pub(super) fn leave_continue(&mut self, ctx: &egui::Context, then: AfterScratch) {
        match then {
            AfterScratch::Close => {
                if self.leave_scratch(AfterScratch::Close) {
                    self.after_scratch(ctx, AfterScratch::Close, None);
                }
            }
            other => self.after_scratch(ctx, other, None),
        }
    }

    pub fn open_folder_for_test(&mut self, p: PathBuf) {
        self.open_folder(p);
    }

    /// Is the active tab's document changed and not saved?
    pub fn active_dirty_for_test(&self) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.doc.dirty)
    }

    /// Title of the active tab.
    pub fn active_title_for_test(&self) -> String {
        self.tabs.get(self.active).map(|t| self.tab_title(t)).unwrap_or_default()
    }

    pub fn project_root_for_test(&self) -> Option<PathBuf> {
        self.project.as_ref().map(|p| p.root.clone())
    }



    /// File ▸ Open of a file.
    pub fn open_file_for_test(&mut self, p: &std::path::Path) {
        self.open_file(p);
    }












    /// The bottom tool window shown (None = hidden).
    pub fn bottom_window_for_test(&self) -> Option<String> {
        self.bottom_visible().then(|| format!("{:?}", self.layout.bottom))
    }

    pub fn status_for_test(&self) -> String {
        self.status.clone()
    }



    pub fn active_file_for_test(&self) -> Option<PathBuf> {
        self.tabs.get(self.active).and_then(|t| t.path.clone())
    }

    /// Close every editor tab (tests: back to "no file open").
    pub fn close_all_tabs_for_test(&mut self) {
        while !self.tabs.is_empty() {
            self.close_tab(self.tabs.len() - 1);
        }
    }

    /// Is the module's tool window `id` shown (tests)?
    pub fn tool_window_open_for_test(&self, id: &str) -> bool {
        self.module_window_open(id)
    }

    /// Is the Search Everywhere / Recent Files popup up (tests)?
    pub fn goto_open_for_test(&self) -> bool {
        self.goto.open
    }

    /// (dark theme, Project window shown, bottom window shown) — View menu tests.
    pub fn view_state_for_test(&self) -> (bool, bool, bool) {
        (self.settings.dark, self.layout.show_project, self.layout.show_bottom)
    }

    /// The editor font size (tests: View ▸ Zoom).
    pub fn font_size_for_test(&self) -> f32 {
        self.settings.font_size
    }




    /// The annotate column of the active tab: one text per line ("" = off).
    pub fn git_annotations_for_test(&mut self) -> Vec<String> {
        self.module_decorations_for_test().annotations.into_iter().map(|a| format!("{}|{}", a.text, a.tip.lines().nth(3).unwrap_or(""))).collect()
    }

    /// The Agent chat's transcript as JSON text (tests).
    pub fn agent_transcript_for_test(&mut self) -> String {
        self.module_probe_for_test("agent", "transcript", serde_json::json!({})).map(|v| v.to_string()).unwrap_or_default()
    }

    /// The active SSH terminal tab's screen (tests).
    pub fn ssh_screen_for_test(&mut self) -> Option<String> {
        self.module_probe_for_test("ssh", "screen", serde_json::json!({}))?.as_str().map(String::from)
    }

    /// Is Remote Host `host` logged in (tests)?
    pub fn ssh_connected_for_test(&mut self, host: &str) -> bool {
        self.module_probe_for_test("ssh", "connected", serde_json::json!({ "host": host })).and_then(|v| v.as_bool()).unwrap_or(false)
    }

    /// The active SFTP tab (tests): (local folder, its names, server folder, its names, transfers' states).
    #[allow(clippy::type_complexity)]
    pub fn sftp_state_for_test(&mut self) -> Option<(std::path::PathBuf, Vec<String>, String, Vec<String>, Vec<String>)> {
        let v = self.module_probe_for_test("ssh", "sftp", serde_json::json!({}))?;
        let names = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        Some((std::path::PathBuf::from(v["local_dir"].as_str()?), names("local"), v["remote_dir"].as_str()?.to_string(), names("remote"), names("transfers")))
    }

    /// The Git window: its commit subjects and the shown change (None = still loading).
    pub fn git_history_for_test(&mut self) -> Option<(Vec<String>, Option<String>)> {
        let h = self.module_probe_for_test("git", "history", serde_json::json!({}))?;
        let commits = h["commits"].as_array()?.iter().filter_map(|c| c.as_str().map(String::from)).collect();
        Some((commits, h["change"].as_str().map(String::from)))
    }

    /// The Commit window as the tests see it: (branch, "K path [x]" rows, conflicts dialog open).
    pub fn commit_for_test(&mut self) -> (Option<String>, Vec<String>, bool) {
        let c = self.module_probe_for_test("git", "commit", serde_json::json!({})).unwrap_or_default();
        (c["branch"].as_str().map(String::from), c["rows"].as_array().map(|v| v.iter().filter_map(|r| r.as_str().map(String::from)).collect()).unwrap_or_default(), c["resolving"] == true)
    }

    /// Show the whole repository, not only the project's folder (for the tests).
    pub fn commit_whole_repo_for_test(&mut self, on: bool) {
        self.module_probe_for_test("git", "whole_repo", serde_json::json!({ "on": on }));
    }

    pub fn commit_busy_for_test(&mut self) -> bool {
        self.module_probe_for_test("git", "commit", serde_json::json!({})).is_some_and(|c| c["busy"] == true)
    }

    /// The caret of the active tab (0-based line, column).
    pub fn cursor_for_test(&self) -> Option<(usize, usize)> {
        self.tabs.get(self.active).map(|t| t.ed.cursor)
    }

    /// Where the left tool window's content ends (x), as last drawn.
    pub fn left_panel_right_for_test(&self) -> Option<f32> {
        self.ctx.data(|d| d.get_temp(eframe::egui::Id::unique("left-tool-window-right")))
    }

    /// Open the Run/Debug Configurations dialog.
    pub fn open_configurations_for_test(&mut self) {
        let _ = self.service("debug.configurations_dialog", serde_json::json!({}));
    }

    /// Every breakpoint: (file, 0-based line).
    pub fn debug_breakpoints_for_test(&mut self) -> Vec<(PathBuf, usize)> {
        let v = self.module_probe_for_test("debug", "breakpoints", serde_json::json!({})).unwrap_or_default();
        v.as_array().into_iter().flatten().filter_map(|b| Some((PathBuf::from(b[0].as_str()?), b[1].as_u64()? as usize))).collect()
    }

    /// Put the caret at the start of `line` (0-based) in the active tab.
    pub fn set_cursor_for_test(&mut self, line: usize) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.ed.goto(line, 0);
        }
    }

    /// The Usages window: its title and rows ("file:line text" or, for a call
    /// hierarchy, "  "×depth + name for the visible nodes).
    pub fn usages_for_test(&self) -> Option<(String, Vec<String>)> {
        self.nav_view_state()
    }

    /// Put the caret on a 0-based line and column of the active tab.
    /// The selected row of the Project tree.
    pub fn tree_selected_for_test(&self) -> Option<PathBuf> {
        self.tree.selected.clone()
    }

    /// The active tab's text.
    pub fn active_text_for_test(&self) -> String {
        self.tabs.get(self.active).and_then(|t| t.doc.rope()).map(|r| r.to_string()).unwrap_or_default()
    }

    /// The active tab's selection (anchor, caret) when there is one.
    pub fn selection_for_test(&self) -> Option<((usize, usize), (usize, usize))> {
        self.tabs.get(self.active).and_then(|t| t.ed.selection())
    }

    /// Problems the language server reported for the active file: (line, "error"/"warning"/…, message).
    /// The file's problems were reported (by a server, or the XML check).
    pub fn insight_checked_for_test(&self, path: &std::path::Path) -> bool {
        self.insight_reported(path)
    }

    pub fn problems_for_test(&self) -> Vec<(usize, String, String)> {
        self.insight_problems(self.active).into_iter().map(|p| (p.line, format!("{:?}", p.severity).to_lowercase(), p.message)).collect()
    }

    /// The same problems with their column: (line, column, message).
    pub fn problem_columns_for_test(&self) -> Vec<(usize, usize, String)> {
        self.insight_problems(self.active).into_iter().map(|p| (p.line, p.col, p.message)).collect()
    }

    /// Where the caret was drawn (screen), to point at text.
    pub fn caret_rect_for_test(&self) -> Option<eframe::egui::Rect> {
        self.tabs.get(self.active).and_then(|t| t.ed.caret_rect)
    }

    /// Tests: a hover card (type, docs) shown over the caret's word.
    pub fn show_hover_for_test(&mut self, doc: &str) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(path) = t.path.clone() else { return };
        self.insight.hover = Some(super::intel::code_insight::HoverPop::for_test(path, t.ed.cursor, doc));
    }

    pub fn hover_shown_for_test(&self) -> bool {
        self.insight.hover.is_some()
    }

    pub fn caret_at_for_test(&mut self, line: usize, col: usize) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.ed.goto(line, col);
        }
    }

    /// Put the caret on a 0-based line of the active tab.
    pub fn caret_for_test(&mut self, line: usize) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.ed.goto(line, 0);
        }
    }

    /// Where the debugger is paused (file, 1-based line), if it is.
    pub fn debug_exec_for_test(&mut self) -> Option<(PathBuf, usize)> {
        let v = self.module_probe_for_test("debug", "exec", serde_json::json!({}))?;
        Some((PathBuf::from(v[0].as_str()?), v[1].as_u64()? as usize))
    }

    /// The debug session: (state, events so far).
    pub fn debug_events_for_test(&mut self) -> (String, Vec<serde_json::Value>) {
        let v = self.module_probe_for_test("debug", "events", serde_json::json!({})).unwrap_or_default();
        (v[0].as_str().unwrap_or("").to_string(), v[1].as_array().cloned().unwrap_or_default())
    }

    /// Coverage stripes of the active tab: (1-based line, "covered" | "partial"
    /// | "missed") — empty when the editor shows no coverage for it.
    pub fn coverage_lines_for_test(&mut self) -> Vec<(u32, &'static str)> {
        use crate::coverage::LineState::*;
        let names = [(Covered, "covered"), (Partial, "partial"), (Missed, "missed")];
        let mut v: Vec<(u32, &'static str)> = self
            .module_decorations_for_test()
            .stripes
            .iter()
            .filter_map(|(l, c, _)| names.iter().find(|(s, _)| crate::editor::coverage_color(*s) == *c).map(|(_, n)| (*l as u32 + 1, *n)))
            .collect();
        v.sort();
        v
    }

    /// Finished coverage runs, the error of the last one, and the open tab's title.
    pub fn coverage_state_for_test(&mut self) -> (u64, Option<String>, String) {
        let s = self.module_probe_for_test("coverage", "runs", serde_json::json!({})).unwrap_or_default();
        (s["runs"].as_u64().unwrap_or(0), s["error"].as_str().map(String::from), self.tabs.get(self.active).map(|t| self.tab_title(t)).unwrap_or_default())
    }

    /// The editor's hints for the active tab (what a simulation did by each line).
    pub fn shell_hints_for_test(&mut self) -> Vec<(usize, String)> {
        let Some(tab) = self.tabs.get(self.active).map(|t| t.id) else { return vec![] };
        let hints = self.with_modules(|m, app| (m.id() == "shell").then(|| m.decorations(tab, app).hints)).unwrap_or_default();
        // The drawn mark is named by its icon: "ArrowLeft ran · exit 0".
        let mut v: Vec<(usize, String)> = hints.into_iter().map(|h| (h.line, h.icon.map(|i| format!("{i:?} {}", h.text)).unwrap_or(h.text))).collect();
        v.sort();
        v
    }

    /// Whether the selected configuration can start (the toolbar's answer), and its errors.
    pub fn debug_ready_for_test(&mut self) -> Option<(bool, Vec<String>)> {
        // Not checked yet (the toolbar asks each frame): no answer.
        let v = self.module_probe_for_test("debug", "ready", serde_json::json!({})).filter(|v| !v.is_null())?;
        let errors: Vec<String> = v[1].as_array().into_iter().flatten().filter_map(|e| e.as_str().map(String::from)).collect();
        Some((v[0].as_bool().unwrap_or(false), errors))
    }

    /// The selected Run/Debug configuration's JSON.
    pub fn debug_config_for_test(&mut self) -> Option<serde_json::Value> {
        self.module_probe_for_test("debug", "config", serde_json::json!({})).filter(|v| !v.is_null())
    }

    /// Inline values as last drawn for the active tab: (line, text).
    pub fn inline_values_snapshot(&self) -> Vec<(usize, String)> {
        self.ctx.data(|d| d.get_temp::<Vec<(usize, String)>>(eframe::egui::Id::unique("inline-values-drawn")).unwrap_or_default())
    }

    /// Inline values computed now for the active tab: (line, text).
    pub fn inline_values_for_test(&mut self) -> Vec<(usize, String)> {
        let v = self.module_probe_for_test("debug", "inline", serde_json::json!({})).unwrap_or_default();
        v.as_array().into_iter().flatten().filter_map(|h| Some((h[0].as_u64()? as usize, h[1].as_str()?.to_string()))).collect()
    }

    /// Reload Changed Classes: its last outcome.
    pub fn hotswap_for_test(&mut self) -> Option<Result<String, String>> {
        let v = self.module_probe_for_test("debug", "hotswap", serde_json::json!({}))?;
        match (v["ok"].as_str(), v["err"].as_str()) {
            (Some(s), _) => Some(Ok(s.to_string())),
            (_, Some(e)) => Some(Err(e.to_string())),
            _ => None,
        }
    }

    pub fn hotswap_start_for_test(&mut self) {
        self.module_probe_for_test("debug", "hotswap_start", serde_json::json!({}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_and_copy() {
        let base = std::env::temp_dir().join(format!("kw-scratch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let s = base.join("session");
        std::fs::create_dir_all(s.join(".kernway/logs")).unwrap();
        // What kernway writes by itself on open is not "content".
        std::fs::write(s.join(".kernway/project.json"), "{}").unwrap();
        std::fs::write(s.join(".kernway/workspace.json"), "{}").unwrap();
        std::fs::write(s.join(".kernway/logs/run.log"), "x").unwrap();
        assert!(!has_files(&s));
        // A run configuration is a file of the user's…
        std::fs::write(s.join(".kernway/launch.json"), "{}").unwrap();
        assert!(has_files(&s));
        std::fs::remove_file(s.join(".kernway/launch.json")).unwrap();
        // …and so is anything outside .kernway.
        std::fs::write(s.join("requests.http"), "GET http://x").unwrap();
        assert!(has_files(&s));
        // Copy: existing files in the target are kept, skipped paths are not copied.
        let t = base.join("target");
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("requests.http"), "mine").unwrap();
        std::fs::write(s.join(".kernway/secrets.json"), "old key").unwrap();
        copy_tree(&s, &t, &[".kernway/secrets.json"]).unwrap();
        assert_eq!(std::fs::read_to_string(t.join("requests.http")).unwrap(), "mine");
        assert!(t.join(".kernway/project.json").is_file());
        assert!(!t.join(".kernway/secrets.json").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
