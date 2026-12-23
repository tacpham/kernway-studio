//! Git history (IntelliJ's "Show History", "Annotate with Git Blame",
//! "Show History for Selection"):
//!
//! * the **Git** tool window (bottom): the commits of a file, a folder or a
//!   line range on the left, the selected commit's change on the right;
//! * the **annotate** column in the editor gutter (who changed each line,
//!   when; click → that commit in the Git window), refreshed as the text is
//!   edited.
//!
//! All git calls run on a worker thread (big repositories are slow); results
//! come back through one channel and are applied each frame.

use super::Git;
use crate::git::{self, BlameLine, Commit};
use crate::icons::{self, Glyph};
use crate::module::{Annotation, Host, TabId};
use eframe::egui::{self, Color32, RichText};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

/// What a history shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Scope {
    File(PathBuf),
    /// 1-based, inclusive.
    Lines(PathBuf, u32, u32),
}

impl Scope {
    fn path(&self) -> &Path {
        match self {
            Scope::File(p) | Scope::Lines(p, ..) => p,
        }
    }
}

pub(super) struct History {
    pub scope: Scope,
    pub repo: PathBuf,
    pub commits: Option<Result<Vec<Commit>, String>>,
    pub selected: Option<usize>,
    /// The selected commit's change (file history; line history has it in the commit).
    pub diff: Option<Result<String, String>>,
    /// After loading, select this commit (annotate click).
    pub want: Option<String>,
}

pub(super) enum Msg {
    Log { epoch: u64, result: Result<Vec<Commit>, String> },
    Diff { epoch: u64, hash: String, result: Result<String, String> },
    Blame { path: PathBuf, version: u64, result: Result<Vec<BlameLine>, String> },
    Opened { result: Result<PathBuf, String> },
}

/// The history window and the annotate column.
pub(super) struct HistoryView {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub history: Option<History>,
    /// Bumped per history: late answers for an older one are dropped.
    epoch: u64,
    /// Files with the annotate column on: (its tab, the text version the lines match, the lines).
    pub blame: HashMap<PathBuf, (TabId, u64, Vec<BlameLine>)>,
    /// Blame running for these files (one at a time per file).
    blame_busy: HashMap<PathBuf, u64>,
}

impl Default for HistoryView {
    fn default() -> Self {
        let (tx, rx) = channel();
        Self { tx, rx, history: None, epoch: 0, blame: HashMap::new(), blame_busy: HashMap::new() }
    }
}

const MAX_COMMITS: usize = 500;

/// Annotate column colour: recent changes are stronger (IntelliJ shades by age).
fn shade(time: i64, oldest: i64, newest: i64, dark: bool) -> Color32 {
    let span = (newest - oldest).max(1) as f32;
    let f = ((time - oldest) as f32 / span).clamp(0.0, 1.0);
    let a = (12.0 + f * 46.0) as u8;
    if dark { Color32::from_rgba_unmultiplied(0x5C, 0x8D, 0xD6, a) } else { Color32::from_rgba_unmultiplied(0x3B, 0x6E, 0xC8, a) }
}

/// Unix time → `2026-11-27` (UTC; no timezone crate needed for a date).
pub(super) fn chrono_date(t: i64) -> String {
    let days = t.div_euclid(86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, d)
}

impl Git {
    /// Annotate lines for the editor (empty when the column is off for this file).
    pub(super) fn annotations(&self, path: &Path) -> Vec<Annotation> {
        let Some((_, _, lines)) = self.h.blame.get(path) else { return vec![] };
        let committed = lines.iter().filter(|l| !l.uncommitted);
        let oldest = committed.clone().map(|l| l.time).min().unwrap_or(0);
        let newest = committed.map(|l| l.time).max().unwrap_or(0);
        let dark = crate::theme::palette().dark;
        lines
            .iter()
            .map(|l| {
                let line = (l.line as usize).saturating_sub(1);
                if l.uncommitted {
                    return Annotation { line, text: "Not committed".into(), shade: Color32::from_rgba_unmultiplied(0x3A, 0xA6, 0x6A, 40), tip: "Not committed yet".into() };
                }
                let date = chrono_date(l.time);
                let short: String = l.hash.chars().take(8).collect();
                Annotation {
                    line,
                    text: format!("{date} {}", l.author),
                    shade: shade(l.time, oldest, newest, dark),
                    tip: format!("{short}  {}\n{date}\n\n{}\n\nClick: show this commit", l.author, l.summary),
                }
            })
            .collect()
    }

    /// Turn the annotate column on / off for a file (opened in a tab).
    pub(super) fn toggle_annotate(&mut self, path: &Path, host: &mut dyn Host) {
        if self.h.blame.remove(path).is_some() {
            host.set_status("Annotations closed");
            return;
        }
        if git::root(path).is_none() {
            host.set_status(&format!("{} is not in a Git repository", path.display()));
            return;
        }
        let Some(tab) = host.open_file(path) else { return };
        self.blame_start(path, tab, host);
    }

    fn blame_start(&mut self, p: &Path, tab: TabId, host: &mut dyn Host) {
        let version = host.tab_version(tab).unwrap_or(0);
        // The editor's text, so unsaved edits show as "Not committed".
        let text = host.tab_text(tab);
        self.h.blame_busy.insert(p.to_path_buf(), version);
        // The column shows at once (empty until git answers): it follows the tab.
        self.h.blame.entry(p.to_path_buf()).or_insert((tab, version, vec![]));
        let tx = self.h.tx.clone();
        let ctx = host.ctx().clone();
        let p = p.to_path_buf();
        std::thread::spawn(move || {
            let result = git::blame(&p, text.as_deref());
            let _ = tx.send(Msg::Blame { path: p, version, result });
            ctx.request_repaint();
        });
        host.set_status("Annotating…");
    }

    /// Show the history of a file / folder (`lines`: of those lines only).
    pub(super) fn show_history(&mut self, path: &Path, lines: Option<(u32, u32)>, host: &mut dyn Host) {
        let Some(repo) = git::root(path) else {
            host.set_status(&format!("{} is not in a Git repository", path.display()));
            return;
        };
        let scope = match lines {
            Some((a, b)) => Scope::Lines(path.to_path_buf(), a.min(b), a.max(b)),
            None => Scope::File(path.to_path_buf()),
        };
        self.load(scope, repo, None, host);
    }

    fn load(&mut self, scope: Scope, repo: PathBuf, want: Option<String>, host: &mut dyn Host) {
        self.h.epoch += 1;
        let epoch = self.h.epoch;
        self.h.history = Some(History { scope: scope.clone(), repo, commits: None, selected: None, diff: None, want });
        host.show_tool_window(super::HISTORY_WINDOW);
        // A history asked for shows, whichever tab of the Git window was on.
        self.w.tab = super::worktrees::GitTab::Log;
        let tx = self.h.tx.clone();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let result = match &scope {
                Scope::File(p) => git::file_log(p, MAX_COMMITS),
                Scope::Lines(p, a, b) => git::line_log(p, *a, *b, MAX_COMMITS),
            };
            let _ = tx.send(Msg::Log { epoch, result });
            ctx.request_repaint();
        });
    }

    /// Annotate click: the file's history with that commit selected.
    pub(super) fn show_line_commit(&mut self, tab: TabId, line: usize, host: &mut dyn Host) {
        let Some(p) = host.tab_path(tab) else { return };
        let Some((_, _, lines)) = self.h.blame.get(&p) else { return };
        let Some(b) = lines.iter().find(|l| l.line as usize == line + 1) else { return };
        if b.uncommitted {
            host.set_status("This line is not committed yet");
            return;
        }
        let hash = b.hash.clone();
        let Some(repo) = git::root(&p) else { return };
        self.load(Scope::File(p), repo, Some(hash), host);
    }

    fn select(&mut self, k: usize, host: &dyn Host) {
        let Some(h) = &mut self.h.history else { return };
        h.selected = Some(k);
        h.diff = None;
        let Some(Ok(commits)) = &h.commits else { return };
        let Some(c) = commits.get(k) else { return };
        if matches!(h.scope, Scope::Lines(..)) {
            return; // the patch is in the commit
        }
        let (epoch, repo, hash) = (self.h.epoch, h.repo.clone(), c.hash.clone());
        let path = c.path.clone().unwrap_or_else(|| git::relative(&h.repo, h.scope.path()));
        let tx = self.h.tx.clone();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let result = git::commit_diff(&repo, &hash, &path);
            let _ = tx.send(Msg::Diff { epoch, hash, result });
            ctx.request_repaint();
        });
    }

    /// Apply finished git work; keep annotations in step with edits.
    pub(super) fn history_poll(&mut self, host: &mut dyn Host) {
        while let Ok(m) = self.h.rx.try_recv() {
            match m {
                Msg::Log { epoch, result } => {
                    if epoch != self.h.epoch {
                        continue;
                    }
                    let want = self.h.history.as_mut().and_then(|h| h.want.take());
                    let pick = match (&result, &want) {
                        (Ok(v), Some(w)) => v.iter().position(|c| &c.hash == w),
                        (Ok(v), None) if !v.is_empty() => Some(0),
                        _ => None,
                    };
                    if let Some(h) = &mut self.h.history {
                        h.commits = Some(result);
                    }
                    if let Some(k) = pick {
                        self.select(k, host);
                    }
                }
                Msg::Diff { epoch, hash, result } => {
                    if epoch != self.h.epoch {
                        continue;
                    }
                    if let Some(h) = &mut self.h.history {
                        let current = h.selected.and_then(|k| h.commits.as_ref()?.as_ref().ok()?.get(k)).map(|c| c.hash.as_str());
                        if current == Some(hash.as_str()) {
                            h.diff = Some(result);
                        }
                    }
                }
                Msg::Blame { path, version, result } => {
                    self.h.blame_busy.remove(&path);
                    match result {
                        Ok(lines) => {
                            let n = lines.len();
                            if let Some(e) = self.h.blame.get_mut(&path) {
                                (e.1, e.2) = (version, lines);
                                host.set_status(&format!("Annotated {n} lines"));
                            }
                        }
                        Err(e) => {
                            self.h.blame.remove(&path);
                            host.set_status(&format!("Annotate: {e}"));
                        }
                    }
                }
                Msg::Opened { result } => match result {
                    Ok(p) => {
                        host.open_file(&p);
                    }
                    Err(e) => host.set_status(&format!("Git: {e}")),
                },
            }
        }
        // A tab closed: its column goes. Edited since the last blame: annotate again.
        let mut stale = vec![];
        self.h.blame.retain(|p, (tab, v, _)| match host.tab_version(*tab) {
            None => false,
            Some(now) => {
                if now != *v && !stale.iter().any(|(q, _): &(PathBuf, TabId)| q == p) {
                    stale.push((p.clone(), *tab));
                }
                true
            }
        });
        for (p, tab) in stale {
            if !self.h.blame_busy.contains_key(&p) {
                self.blame_start(&p, tab, host);
            }
        }
    }

    /// Subjects of the listed commits and the change on the right (tests, MCP).
    pub(super) fn history_state(&self) -> Option<(Vec<String>, Option<String>)> {
        let h = self.h.history.as_ref()?;
        let commits = h.commits.as_ref()?.as_ref().ok()?;
        let k = h.selected;
        let diff = if matches!(h.scope, Scope::Lines(..)) { k.and_then(|k| commits.get(k)).map(|c| c.patch.clone()) } else { h.diff.as_ref().and_then(|d| d.as_ref().ok().cloned()) };
        Some((commits.iter().map(|c| c.subject.clone()).collect(), diff))
    }

    /// The Git tool window.
    pub(super) fn history_window(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = crate::theme::palette();
        // The window keeps its height (the nested panels below report a small content size).
        ui.set_min_height(ui.available_height());
        let Some(h) = &self.h.history else {
            ui.add_space(12.0);
            ui.label(RichText::new("Right-click a file (project tree, tab or editor) → Git → Show History, Annotate, or History for Selection.").color(pal.muted));
            return;
        };
        let rel = git::relative(&h.repo, h.scope.path());
        let rel = if rel.is_empty() { h.repo.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default() } else { rel };
        let title = match &h.scope {
            Scope::File(_) => format!("History of {rel}"),
            Scope::Lines(_, a, b) if a == b => format!("History of {rel}, line {a}"),
            Scope::Lines(_, a, b) => format!("History of {rel}, lines {a}–{b}"),
        };
        let mut refresh = false;
        ui.horizontal(|ui| {
            ui.add(icons::image(Glyph::History, pal.muted, 14.0));
            ui.label(RichText::new(&title).strong());
            if let Some(Ok(v)) = &h.commits {
                ui.label(RichText::new(format!("{} commit{}", v.len(), if v.len() == 1 { "" } else { "s" })).small().color(pal.muted));
            }
            if icons::button(ui, Glyph::Refresh, "Refresh").clicked() {
                refresh = true;
            }
        });
        ui.separator();
        let commits = match &h.commits {
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Reading history…");
                });
                return;
            }
            Some(Err(e)) => {
                ui.colored_label(pal.danger, e);
                return;
            }
            Some(Ok(v)) if v.is_empty() => {
                ui.label(RichText::new("No commits yet for this file (new or never committed).").color(pal.muted));
                return;
            }
            Some(Ok(v)) => v.clone(),
        };
        let selected = h.selected;
        let lines_scope = matches!(h.scope, Scope::Lines(..));
        let diff = if lines_scope { selected.and_then(|k| commits.get(k)).map(|c| Ok(c.patch.clone())) } else { h.diff.clone() };
        let mut pick: Option<usize> = None;
        let mut menu: Option<(usize, &'static str)> = None;
        // Commit list on the left (resizable), the change on the right.
        crate::theme::splitter_panel(ui, egui::Panel::left("git-commits-panel").default_size(420.0).resizable(true).frame(egui::Frame::new()), |ui| {
            egui::ScrollArea::vertical().id_salt("git-commits").auto_shrink([false, false]).show(ui, |ui| {
                let w = ui.available_width();
                for (k, c) in commits.iter().enumerate() {
                    let on = selected == Some(k);
                    // One row: hash, subject (left), author · date (right) — IntelliJ's Git log.
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(w, 22.0), egui::Sense::click());
                    let label = format!("{}  {}", c.short, c.subject);
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, on, &label));
                    let p = ui.painter().with_clip_rect(rect);
                    if on {
                        p.rect_filled(rect, 3.0, ui.visuals().selection.bg_fill);
                    } else if r.hovered() {
                        p.rect_filled(rect, 3.0, pal.current_line);
                    }
                    let meta = p.layout_no_wrap(format!("{} · {}", c.author, git::short_date(&c.date)), egui::FontId::proportional(11.0), pal.muted);
                    let meta_w = meta.size().x;
                    p.galley(egui::pos2(rect.max.x - meta_w - 6.0, rect.center().y - meta.size().y / 2.0), meta, pal.muted);
                    let mono = egui::FontId::monospace(12.0);
                    let hash = p.layout_no_wrap(c.short.clone(), mono.clone(), pal.accent);
                    let hash_w = hash.size().x;
                    p.galley(egui::pos2(rect.min.x + 6.0, rect.center().y - hash.size().y / 2.0), hash, pal.accent);
                    let subj_rect = egui::Rect::from_min_max(egui::pos2(rect.min.x + 14.0 + hash_w, rect.min.y), egui::pos2(rect.max.x - meta_w - 14.0, rect.max.y));
                    p.with_clip_rect(subj_rect).text(egui::pos2(subj_rect.min.x, rect.center().y), egui::Align2::LEFT_CENTER, &c.subject, egui::FontId::proportional(13.0), ui.visuals().text_color());
                    let r = r.on_hover_text(format!("{}\n{} <{}>\n{}\n\n{}", c.hash, c.author, c.email, git::short_date(&c.date), c.subject));
                    if r.clicked() {
                        pick = Some(k);
                    }
                    r.context_menu(|ui| {
                        if icons::menu_item(ui, Glyph::Copy, "Copy Revision Number", true).clicked() {
                            menu = Some((k, "copy"));
                            ui.close();
                        }
                        if icons::menu_item(ui, Glyph::Code, "Open File at This Revision", true).clicked() {
                            menu = Some((k, "open"));
                            ui.close();
                        }
                        if icons::menu_item(ui, Glyph::Diff, "Show Whole Commit", true).clicked() {
                            menu = Some((k, "whole"));
                            ui.close();
                        }
                    });
                }
            });
        });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ui.add_space(2.0);
            let Some(c) = selected.and_then(|k| commits.get(k)) else {
                ui.label(RichText::new("Select a commit").color(pal.muted));
                return;
            };
            ui.horizontal_wrapped(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new(&c.short).monospace().color(pal.accent));
                ui.label(RichText::new(&c.subject).strong());
                ui.label(RichText::new(format!("{} · {}", c.author, git::short_date(&c.date))).small().color(pal.muted));
            });
            match &diff {
                None => {
                    ui.spinner();
                }
                Some(Err(e)) => {
                    ui.colored_label(pal.danger, e);
                }
                Some(Ok(d)) => crate::chrome::diff_view(ui, d),
            }
        });
        if let Some(k) = pick {
            self.select(k, host);
        }
        if let Some((k, what)) = menu
            && let Some(c) = commits.get(k)
        {
            match what {
                "copy" => ui.ctx().copy_text(c.hash.clone()),
                "open" => self.open_at(c, host),
                "whole" => {
                    let repo = self.h.history.as_ref().map(|h| h.repo.clone()).unwrap_or_default();
                    self.whole_commit(repo, c.hash.clone(), host);
                }
                _ => {}
            }
        }
        if refresh && let Some(h) = &self.h.history {
            let (scope, repo) = (h.scope.clone(), h.repo.clone());
            self.load(scope, repo, None, host);
        }
    }

    /// The file as it was in commit `c` (a read-only copy in a temp folder).
    fn open_at(&mut self, c: &Commit, host: &mut dyn Host) {
        let Some(h) = &self.h.history else { return };
        if h.scope.path().is_dir() {
            host.set_status("Pick a file to open at a revision");
            return;
        }
        let repo = h.repo.clone();
        let path = c.path.clone().unwrap_or_else(|| git::relative(&h.repo, h.scope.path()));
        let (hash, short) = (c.hash.clone(), c.short.clone());
        let tx = self.h.tx.clone();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let result = git::show(&repo, &hash, &path).and_then(|text| {
                let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
                let dir = std::env::temp_dir().join("kernway-revisions").join(&short);
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let out = dir.join(name);
                std::fs::write(&out, text).map_err(|e| e.to_string())?;
                // A snapshot: read-only on disk so it is not edited by mistake.
                if let Ok(m) = std::fs::metadata(&out) {
                    let mut perm = m.permissions();
                    perm.set_readonly(true);
                    let _ = std::fs::set_permissions(&out, perm);
                }
                Ok(out)
            });
            let _ = tx.send(Msg::Opened { result });
            ctx.request_repaint();
        });
    }

    /// Every file of a commit (message, stats and patch) as a history entry.
    fn whole_commit(&mut self, repo: PathBuf, hash: String, host: &dyn Host) {
        let Some(h) = &mut self.h.history else { return };
        h.diff = None;
        let epoch = self.h.epoch;
        let tx = self.h.tx.clone();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let result = git::commit_details(&repo, &hash).and_then(|head| {
                let patch = git::commit_diff(&repo, &hash, ".")?;
                Ok(format!("{head}\n{patch}"))
            });
            let _ = tx.send(Msg::Diff { epoch, hash, result });
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::chrono_date(0), "1970-01-01");
        assert_eq!(super::chrono_date(1_795_000_000), "2026-11-18");
    }
}
