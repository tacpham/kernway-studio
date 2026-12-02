//! Find (⌘F / Ctrl+F) and Replace (⌘R / Ctrl+R) in the open file, as in
//! IntelliJ: the bar above the editor with Match Case (⌥C), Words (⌥W) and
//! Regex (⌥X), "3/12" matches, every match highlighted (and marked on the
//! scrollbar), ↑ / ↓ (or ⇧Enter / Enter, ⇧⌘G / ⌘G, ⇧F3 / F3) for the
//! previous / next one, and on the Replace row Replace and Replace All.
//! Go to Line (⌘L / Ctrl+G) shares the bar.
//!
//! Files that fit in memory are matched with `crate::search` (one regex for
//! all the options); a memory-mapped huge file is searched for the next
//! match on a worker thread (literal text, Match Case), so it never freezes.

use super::App;
use crate::buffer::{self, Storage};
use crate::chrome::{self, Icon};
use crate::search::Query;
use crate::theme::palette;
use eframe::egui::{self, Key, Modifiers, RichText};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

/// The find bar's layout: the leading icon cell, the fields' size (both rows).
const LEAD: f32 = 20.0;
const FIELD_W: f32 = 300.0;
const FIELD_H: f32 = 24.0;

/// More matches than this are not all highlighted / counted.
const MAX_MATCHES: usize = 100_000;

#[derive(Default)]
pub(super) struct FindBar {
    pub open: bool,
    /// The Replace row (⌘R).
    pub replace: bool,
    pub q: Query,
    pub with: String,
    pub focus: bool,
    pub goto_open: bool,
    pub goto_text: String,
    pub status: String,
    /// The matches of the active file, and what they are for (query, tab, text version).
    matches: Vec<(usize, usize, usize)>,
    matches_for: Option<(Query, usize, u64)>,
    error: Option<String>,
    /// Background search on a large file: (tab path, started, result channel)
    job: Option<MappedJob>,
}

/// A huge file's search on a worker: (tab path, started, the answer).
type MappedJob = (Option<PathBuf>, Instant, Receiver<Option<(usize, usize, usize)>>);

impl App {
    /// Open the bar (`replace`: with its Replace row), with the selected text
    /// as the query, the query selected so typing replaces it.
    pub(super) fn find_open(&mut self, replace: bool) {
        // No file open: nothing to search in here, so search the project
        // (Find / Replace in Files) instead of doing nothing.
        if self.tabs.get(self.active).is_none() {
            self.find_files_open(replace, None);
            return;
        }
        self.find.open = true;
        self.find.replace = replace;
        self.find.focus = true;
        if let Some(t) = self.tabs.get(self.active)
            && let Some((a, b)) = t.ed.selection().filter(|(a, b)| a.0 == b.0 && a.1 != b.1)
        {
            self.find.q.text = t.doc.line(a.0).chars().skip(a.1).take(b.1 - a.1).collect();
        }
        self.find.matches_for = None;
    }

    /// Recompute the matches when the query, the options, the tab or its text changed.
    fn find_refresh(&mut self) {
        if !self.find.open || self.find.q.text.is_empty() {
            self.find.matches.clear();
            self.find.error = None;
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.ed.find_all.clear();
            }
            self.find.matches_for = None;
            return;
        }
        let Some(t) = self.tabs.get(self.active) else { return };
        let key = (self.find.q.clone(), self.active, t.doc.version);
        if self.find.matches_for.as_ref() == Some(&key) {
            return;
        }
        self.find.matches_for = Some(key);
        self.find.matches.clear();
        let Some(text) = t.doc.rope().map(|r| r.to_string()) else {
            // A huge file: next match only (on Enter).
            self.find.error = None;
            return;
        };
        match self.find.q.compile() {
            Ok(re) => {
                self.find.error = None;
                self.find.matches = crate::search::positions(&text, &re, MAX_MATCHES);
            }
            Err(e) => self.find.error = Some(e),
        }
        let all = self.find.matches.clone();
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.ed.find_all = all;
            // The current match stays current only if it still is one.
            if t.ed.find_match.is_some_and(|m| !t.ed.find_all.contains(&m)) {
                t.ed.find_match = None;
            }
        }
    }

    /// The next (`forward`) or previous match from the caret, wrapping around.
    pub(super) fn find_step(&mut self, forward: bool) {
        self.find_refresh();
        let Some(tab) = self.tabs.get(self.active) else { return };
        if matches!(tab.doc.storage, Storage::Mapped(_)) {
            self.find_next_mapped();
            return;
        }
        if self.find.matches.is_empty() {
            self.find.status = if self.find.q.text.is_empty() { String::new() } else { "No matches".into() };
            return;
        }
        let (cur, sel) = (tab.ed.cursor, tab.ed.selection());
        // From the start of the current match / selection going back, its end going on.
        let pos = |m: &(usize, usize, usize)| (m.0, m.1);
        let i = if forward {
            let from = sel.map(|(a, _)| a).filter(|a| self.find.matches.iter().any(|m| pos(m) == *a)).map(|a| (a.0, a.1 + 1)).unwrap_or(cur);
            self.find.matches.iter().position(|m| pos(m) >= from).unwrap_or(0)
        } else {
            let from = sel.map(|(a, _)| a).unwrap_or(cur);
            self.find.matches.iter().rposition(|m| pos(m) < from).unwrap_or(self.find.matches.len() - 1)
        };
        self.find_select(i);
    }

    fn find_select(&mut self, i: usize) {
        let Some(&(l, c, n)) = self.find.matches.get(i) else { return };
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.ed.find_match = Some((l, c, n));
            t.ed.anchor = Some((l, c));
            t.ed.cursor = (l, c + n);
            t.ed.center_line = Some(l);
        }
        self.find.status = format!("{}/{}", i + 1, self.find.matches.len());
    }

    /// A huge, memory-mapped file: the next match, searched on a worker thread.
    fn find_next_mapped(&mut self) {
        if self.find.job.is_some() {
            return; // a search is already running
        }
        let notify = self.notifier();
        let Some(tab) = self.tabs.get(self.active) else { return };
        let Storage::Mapped(m) = &tab.doc.storage else { return };
        let from = match tab.ed.find_match {
            Some((l, c, _)) => (l, c + 1),
            None => tab.ed.cursor,
        };
        let (m, q, cs) = (m.clone(), self.find.q.text.clone(), self.find.q.case);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(buffer::find_mapped(&m, &q, from, cs));
            notify();
        });
        self.find.job = Some((tab.path.clone(), Instant::now(), rx));
        self.find.status = "searching…".into();
    }

    pub(super) fn poll_find(&mut self) {
        self.poll_find_job();
        self.find_refresh();
        // The "3/12" follows the caret (a click elsewhere, an edit).
        if let Some(t) = self.tabs.get(self.active)
            && let Some(m) = t.ed.find_match
            && let Some(i) = self.find.matches.iter().position(|x| *x == m)
        {
            self.find.status = format!("{}/{}", i + 1, self.find.matches.len());
        } else if self.find.open && self.find.job.is_none() && !self.find.q.text.is_empty() && self.tabs.get(self.active).is_some_and(|t| t.doc.rope().is_some()) {
            self.find.status = match self.find.matches.len() {
                0 => "No matches".into(),
                n => format!("{n} result{}", if n == 1 { "" } else { "s" }),
            };
        }
    }

    /// A huge file's search on a worker: its answer.
    fn poll_find_job(&mut self) {
        let Some((path, t0, rx)) = &self.find.job else { return };
        match rx.try_recv() {
            Ok(r) => {
                let (path, t0) = (path.clone(), *t0);
                self.find.job = None;
                let Some(ti) = self.tabs.iter().position(|t| t.path == path) else { return };
                let tab = &mut self.tabs[ti];
                match r {
                    Some((l, c, n)) => {
                        tab.ed.find_match = Some((l, c, n));
                        tab.ed.cursor = (l, c + n);
                        tab.ed.anchor = Some((l, c));
                        tab.ed.center_line = Some(l);
                        self.find.status = format!("line {} ({:.0?})", l + 1, t0.elapsed());
                    }
                    None => {
                        tab.ed.find_match = None;
                        self.find.status = "No matches".into();
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => self.find.job = None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    /// The replacement for one matched text (regex groups as `$1`).
    fn find_replacement(&self, matched: &str) -> String {
        if !self.find.q.regex {
            return self.find.with.clone();
        }
        match self.find.q.compile() {
            Ok(re) => re.replace(matched, self.find.with.as_str()).into_owned(),
            Err(_) => self.find.with.clone(),
        }
    }

    /// Replace the current match (selecting the next one), or go to the first.
    fn find_replace_one(&mut self) {
        self.find_refresh();
        let Some(t) = self.tabs.get(self.active) else { return };
        if t.doc.is_read_only() {
            self.status = "Large files are read-only".into();
            return;
        }
        let Some((l, c, n)) = t.ed.find_match.filter(|m| self.find.matches.contains(m)) else {
            self.find_step(true);
            return;
        };
        let a = t.doc.char_idx(l, c);
        let matched: String = t.doc.line(l).chars().skip(c).take(n).collect();
        let new = self.find_replacement(&matched);
        let t = &mut self.tabs[self.active];
        t.doc.remove(a, a + n);
        t.doc.insert(a, &new);
        t.ed.find_match = None;
        t.ed.anchor = None;
        t.ed.cursor = t.doc.pos_of_char(a + new.chars().count());
        self.find.matches_for = None;
        self.find_step(true);
    }

    /// Replace every match in the file (one change, so one Undo).
    fn find_replace_all(&mut self) {
        let Some(t) = self.tabs.get(self.active) else { return };
        if t.doc.is_read_only() {
            self.status = "Large files are read-only".into();
            return;
        }
        let Some(old) = t.doc.rope().map(|r| r.to_string()) else { return };
        let Ok((new, count)) = crate::search::replace_all(&old, &self.find.q, &self.find.with) else { return };
        if count == 0 || new == old {
            self.find.status = "No matches".into();
            return;
        }
        let (oc, nc): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
        let pre = oc.iter().zip(&nc).take_while(|(a, b)| a == b).count();
        let suf = oc[pre..].iter().rev().zip(nc[pre..].iter().rev()).take_while(|(a, b)| a == b).count();
        let mid: String = nc[pre..nc.len() - suf].iter().collect();
        let t = &mut self.tabs[self.active];
        t.doc.remove(pre, oc.len() - suf);
        t.doc.insert(pre, &mid);
        t.ed.find_match = None;
        t.ed.anchor = None;
        t.ed.cursor = (t.ed.cursor.0.min(t.doc.line_count().saturating_sub(1)), 0);
        self.find.matches_for = None;
        self.status = format!("Replaced {count} occurrence{}", if count == 1 { "" } else { "s" });
    }

    fn find_close(&mut self) {
        self.find.open = false;
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.ed.find_match = None;
            t.ed.find_all.clear();
            t.ed.request_focus = true;
        }
        self.find.matches_for = None;
    }

    pub(super) fn find_bar(&mut self, ui: &mut egui::Ui) {
        if self.find.goto_open {
            ui.horizontal(|ui| {
                ui.label("Go to line:");
                let r = ui.add(egui::TextEdit::singleline(&mut self.find.goto_text).desired_width(100.0).hint_text("line[:column]"));
                r.request_focus();
                if r.lost_focus() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        let mut parts = self.find.goto_text.split(':');
                        let l = parts.next().and_then(|s| s.trim().parse::<usize>().ok());
                        let c = parts.next().and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(1);
                        if let (Some(l), Some(t)) = (l, self.tabs.get_mut(self.active)) {
                            t.ed.goto(l.saturating_sub(1), c.saturating_sub(1));
                            t.ed.request_focus = true;
                        }
                    }
                    self.find.goto_open = false;
                }
            });
        }
        if !self.find.open {
            return;
        }
        let pal = palette();
        let mut step: Option<bool> = None;
        let (mut close, mut one, mut all) = (false, false, false);
        let error = self.find.error.clone();
        let busy = self.find.job.is_some();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // The two rows line up: the same leading cell, the same field size.
            let (cell, _) = ui.allocate_exact_size(egui::vec2(LEAD, FIELD_H), egui::Sense::hover());
            crate::chrome::paint(ui.painter(), egui::Rect::from_center_size(cell.center(), egui::vec2(14.0, 14.0)), crate::chrome::Icon::Search, pal.muted);
            let r = ui.add_sized([FIELD_W, FIELD_H], egui::TextEdit::singleline(&mut self.find.q.text).hint_text("Find").font(egui::TextStyle::Monospace).id_salt("find-bar-query"));
            if self.find.focus {
                r.request_focus();
                if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), r.id) {
                    let n = self.find.q.text.chars().count();
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                    st.store(ui.ctx(), r.id);
                }
                self.find.focus = false;
            }
            // Enter: next, ⇧Enter: previous (the field keeps the focus).
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                step = Some(!ui.input(|i| i.modifiers.shift));
                r.request_focus();
            }
            // Esc closes the bar (egui lets go of the focus on Esc first: `lost_focus`).
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                close = true;
            }
            if r.has_focus() {
                let (cc, ww, xx, esc) = ui.input_mut(|i| (i.consume_key(Modifiers::ALT, Key::C), i.consume_key(Modifiers::ALT, Key::W), i.consume_key(Modifiers::ALT, Key::X), i.consume_key(Modifiers::NONE, Key::Escape)));
                self.find.q.case ^= cc;
                self.find.q.words ^= ww;
                self.find.q.regex ^= xx;
                close |= esc;
            }
            for (on, label, tip) in [(&mut self.find.q.case, "Cc", "Match Case  ⌥C"), (&mut self.find.q.words, "W", "Words  ⌥W"), (&mut self.find.q.regex, ".*", "Regex  ⌥X")] {
                if ui.add(egui::Button::selectable(*on, RichText::new(label).monospace()).min_size(egui::vec2(28.0, FIELD_H))).on_hover_text(tip).clicked() {
                    *on = !*on;
                }
            }
            let (next, prev) = if cfg!(target_os = "macos") { ("Next Occurrence  ⌘G", "Previous Occurrence  ⇧⌘G") } else { ("Next Occurrence  F3", "Previous Occurrence  Shift+F3") };
            // Drawn arrows (the same on every OS); named by their tooltips.
            if chrome::icon_button_sized(ui, Icon::ArrowUp, prev, true, false, 22.0).clicked() {
                step = Some(false);
            }
            if chrome::icon_button_sized(ui, Icon::ArrowDown, next, true, false, 22.0).clicked() {
                step = Some(true);
            }
            match &error {
                Some(e) => ui.label(RichText::new(e).small().color(pal.danger)),
                None => ui.label(RichText::new(if busy { "searching…" } else { &self.find.status }).small().color(if self.find.status == "No matches" { pal.danger } else { pal.muted })),
            };
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if chrome::icon_button_sized(ui, Icon::Close, "Close  Esc", true, false, 22.0).clicked() {
                    close = true;
                }
            });
        });
        if self.find.replace {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.allocate_exact_size(egui::vec2(LEAD, FIELD_H), egui::Sense::hover());
                let r = ui.add_sized([FIELD_W, FIELD_H], egui::TextEdit::singleline(&mut self.find.with).hint_text(if self.find.q.regex { "Replace ($1 = the first group)" } else { "Replace" }).font(egui::TextStyle::Monospace).id_salt("find-bar-with"));
                if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    one = true;
                    r.request_focus();
                }
                if (r.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))) || (r.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape))) {
                    close = true;
                }
                if ui.add(egui::Button::new("Replace").min_size(egui::vec2(0.0, FIELD_H))).clicked() {
                    one = true;
                }
                if ui.add(egui::Button::new("Replace All").min_size(egui::vec2(0.0, FIELD_H))).clicked() {
                    all = true;
                }
            });
        }
        if let Some(f) = step {
            self.find_step(f);
        }
        if one {
            self.find_replace_one();
        }
        if all {
            self.find_replace_all();
        }
        if close {
            self.find_close();
        }
    }

    /// The find bar as the tests see it: (status, matches highlighted).
    pub fn find_bar_for_test(&self) -> (String, usize) {
        (self.find.status.clone(), self.tabs.get(self.active).map(|t| t.ed.find_all.len()).unwrap_or(0))
    }
}
