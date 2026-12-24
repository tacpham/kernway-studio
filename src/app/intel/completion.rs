//! The completion list under the caret, for every language: its keys
//! (↑ ↓ choose, Enter / Tab insert, Esc closes, Ctrl+Space or ⌥Esc asks),
//! inserting the chosen item (plain text, a snippet with tab stops, edits
//! elsewhere such as an import), and drawing it.
//!
//! Where the items come from is not decided here: a module serving the file
//! answers first (SQL: the database module, from the catalog), then the
//! file's language server ([`super::code_insight`]). Both fill the same [`Comp`], so the list looks
//! and behaves the same everywhere.

use crate::app::App;
use crate::theme::palette;
use eframe::egui::{self, RichText};

/// A text edit: (from, to) as (line, char column), and the new text.
pub(in crate::app) type Edit = ((usize, usize), (usize, usize), String);

#[derive(Clone, Debug, Default)]
pub(in crate::app) struct Item {
    pub label: String,
    pub insert: String,
    pub kind: &'static str,
    pub detail: String,
    /// Language servers: where the replaced text starts (else the list's start),
    pub from: Option<usize>,
    /// the text to select after inserting (a snippet's first placeholder: char offsets in `insert`),
    pub select: Option<(usize, usize)>,
    /// and edits elsewhere (an import): (from, to, text), char positions before the insert.
    pub extra: Vec<Edit>,
    /// A command to run after inserting (kotlin-lsp inserts through it: workspace/executeCommand).
    pub command: Option<serde_json::Value>,
    /// A language server's snippet (`foo(${1:x})$0`): inserted with its tab stops.
    pub snippet: Option<String>,
}

#[derive(Default)]
pub(in crate::app) struct Comp {
    pub items: Vec<Item>,
    pub sel: usize,
    pub line: usize,
    pub start: usize,
    /// Explicitly asked (Ctrl+Space): stays open with a short prefix.
    pub explicit: bool,
    /// Columns being loaded for this table (the list refreshes when they arrive).
    pub waiting: Option<String>,
}

#[derive(Default)]
pub(in crate::app) struct CompState {
    pub open: Option<Comp>,
    pub(in crate::app) last_version: u64,
    pub(in crate::app) last_tab: usize,
    pub(in crate::app) ctrl_space: bool,
    pub(in crate::app) accept: bool,
}

impl App {
    /// After the editor draws: open / refresh / close the list from what was
    /// typed in the active tab, by its language's source of items.
    pub(in crate::app) fn completion_after(&mut self, ui: &mut egui::Ui) {
        let Some(t) = self.tabs.get(self.active) else { return };
        if t.doc.rope().is_some() && self.module_completion(ui) {
            return;
        }
        let Some(t) = self.tabs.get(self.active) else { return };
        if t.doc.rope().is_none() {
            self.comp.open = None;
        } else if t.path.as_deref().and_then(crate::lsp::servers::Server::for_path).is_some() {
            self.lsp_complete_after(ui);
        } else {
            self.comp.open = None;
        }
    }

    /// A module serves this tab's completion ([`crate::module::Module::completions`]):
    /// ask it, fill or close the list, draw it. `false`: no module does.
    fn module_completion(&mut self, ui: &mut egui::Ui) -> bool {
        let tab = self.active;
        let Some(t) = self.tabs.get(tab) else { return false };
        let version = t.doc.version;
        let typed = version != self.comp.last_version && self.comp.last_tab == tab;
        let caret = t.ed.cursor;
        let focused = t.ed.focused;
        // The list belongs to a focused editor (a dialog, a click elsewhere closes it).
        if !focused {
            self.comp.open = None;
        }
        let accept = std::mem::take(&mut self.comp.accept);
        let explicit = std::mem::take(&mut self.comp.ctrl_space);
        let ask = crate::module::CompletionAsk {
            caret,
            explicit,
            typed: typed && focused,
            open: self.comp.open.as_ref().map(|c| ((c.line, c.start), c.explicit)),
            waiting: self.comp.open.as_ref().is_some_and(|c| c.waiting.is_some()),
        };
        let Some(answer) = self.modules_completions(tab, &ask) else {
            // Not a module's: put back what the core's sources read.
            self.comp.accept = accept;
            self.comp.ctrl_space = explicit;
            return false;
        };
        self.comp.last_version = version;
        self.comp.last_tab = tab;
        if accept {
            self.completion_accept();
            return true;
        }
        match answer {
            crate::module::Completion::Close => self.comp.open = None,
            crate::module::Completion::Keep => {}
            crate::module::Completion::Show { start, items, waiting, explicit } => {
                let items: Vec<Item> = items.into_iter().map(|i| Item { label: i.label, insert: i.insert, kind: i.kind, detail: i.detail, ..Default::default() }).collect();
                let keep = self.comp.open.as_ref().map(|c| c.sel).unwrap_or(0);
                self.comp.open = Some(Comp { sel: keep.min(items.len().saturating_sub(1)), items, line: caret.0, start, explicit, waiting });
            }
        }
        self.completion_draw(ui);
        true
    }

    /// Before the editor draws: keys of an open list (consumed, so the editor
    /// does not move the caret / insert a newline), and Ctrl+Space.
    pub(in crate::app) fn completion_keys(&mut self, ui: &mut egui::Ui) {
        let focused = self.tabs.get(self.active).is_some_and(|t| t.ed.focused);
        if !focused {
            return;
        }
        // Ctrl+Space; on macOS it often switches the input source (Vietnamese
        // Telex, …), so ⌥Esc works too.
        let space = egui::KeyboardShortcut::new(egui::Modifiers::CTRL, egui::Key::Space);
        let alt_esc = egui::KeyboardShortcut::new(egui::Modifiers::ALT, egui::Key::Escape);
        if ui.input_mut(|i| i.consume_shortcut(&space) || i.consume_shortcut(&alt_esc)) {
            self.comp.ctrl_space = true;
        }
        let Some(c) = self.comp.open.as_mut() else { return };
        let n = c.items.len().max(1);
        ui.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                c.sel = (c.sel + 1) % n;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                c.sel = (c.sel + n - 1) % n;
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::Enter) || i.consume_key(egui::Modifiers::NONE, egui::Key::Tab) {
                self.comp.accept = true;
            }
        });
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.comp.open = None;
        }
    }

    pub(in crate::app) fn completion_accept(&mut self) {
        let Some(c) = self.comp.open.take() else { return };
        let Some(item) = c.items.get(c.sel).cloned() else { return };
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let (line, col) = t.ed.cursor;
        let start = item.from.unwrap_or(c.start).min(col);
        if line != c.line || col < c.start.min(start) {
            return;
        }
        let from = t.doc.char_idx(line, start);
        let to = t.doc.char_idx(line, col);
        // A snippet: the edits elsewhere first (imports above it), then the
        // snippet with its tab stops (Tab goes through them).
        if let Some(raw) = item.snippet.clone() {
            let (mut from, mut to) = (from, to);
            let mut extra = item.extra.clone();
            extra.sort_by_key(|e| std::cmp::Reverse(e.0));
            for (a, b, text) in extra {
                if a >= (line, start) {
                    continue;
                }
                let (ia, ib) = (t.doc.char_idx(a.0, a.1), t.doc.char_idx(b.0, b.1));
                let shift = text.chars().count() as isize - ib.saturating_sub(ia) as isize;
                t.doc.remove(ia, ib);
                t.doc.insert(ia, &text);
                from = (from as isize + shift).max(0) as usize;
                to = (to as isize + shift).max(0) as usize;
            }
            // Its next lines start where this one does (as VS Code does).
            let base: String = t.doc.line(line).chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            let e = crate::snippet::expand(&raw.replace('\n', &format!("\n{base}")), &|_| None);
            let now = self.ctx.input(|i| i.time);
            crate::editor::insert_snippet(&mut t.doc, &mut t.ed, from, to, &e, now);
            self.comp.last_version = t.doc.version;
            return;
        }
        t.doc.remove(from, to);
        t.doc.insert(from, &item.insert);
        let n = item.insert.chars().count();
        let (s0, s1) = item.select.unwrap_or((n, n));
        t.ed.anchor = (s0 != s1).then(|| t.doc.pos_of_char(from + s0));
        t.ed.cursor = t.doc.pos_of_char(from + s1);
        // Edits elsewhere (imports), from the last: earlier positions stay valid.
        let mut extra = item.extra.clone();
        extra.sort_by_key(|e| std::cmp::Reverse(e.0));
        for (a, b, text) in extra {
            if a >= (line, start) {
                continue;
            }
            let (ia, ib) = (t.doc.char_idx(a.0, a.1), t.doc.char_idx(b.0, b.1));
            // The caret and selection are after the edit: they move by its length change.
            let shift = text.chars().count() as isize - ib.saturating_sub(ia) as isize;
            let cur = t.doc.char_idx(t.ed.cursor.0, t.ed.cursor.1) as isize + shift;
            let anc = t.ed.anchor.map(|p| t.doc.char_idx(p.0, p.1) as isize + shift);
            t.doc.remove(ia, ib);
            t.doc.insert(ia, &text);
            t.ed.cursor = t.doc.pos_of_char(cur.max(0) as usize);
            t.ed.anchor = anc.map(|x| t.doc.pos_of_char(x.max(0) as usize));
        }
        self.comp.last_version = t.doc.version;
    }

    pub(in crate::app) fn completion_draw(&mut self, ui: &mut egui::Ui) {
        let Some(c) = &self.comp.open else { return };
        let Some(at) = self.tabs.get(self.active).and_then(|t| t.ed.caret_rect) else { return };
        let pal = palette();
        let mut clicked = None;
        egui::Area::new(egui::Id::unique("sql-completion")).order(egui::Order::Foreground).fixed_pos(at.left_bottom() + egui::vec2(0.0, 2.0)).show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(320.0);
                if c.items.is_empty() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak(format!("loading columns of {} …", c.waiting.as_deref().unwrap_or("")));
                    });
                    return;
                }
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for (i, it) in c.items.iter().enumerate() {
                        let sel = i == c.sel;
                        let r = ui
                            .horizontal(|ui| {
                                match glyph(it.kind) {
                                    Some(g) => {
                                        ui.add(crate::icons::image(g, crate::icons::object_color(it.kind, pal.dark), 13.0));
                                    }
                                    None => {
                                        // Language servers' kinds: a letter, as IntelliJ (m method, f field, c class…).
                                        let letter = match it.kind {
                                            "" | "keyword" => "k".to_string(),
                                            "interface" => "I".into(),
                                            "enum member" => "e".into(),
                                            k => k.chars().next().map(|c| c.to_string()).unwrap_or_default(),
                                        };
                                        ui.label(RichText::new(letter).color(pal.muted).monospace());
                                    }
                                }
                                let r = ui.selectable_label(sel, RichText::new(&it.label).monospace());
                                if !it.detail.is_empty() {
                                    ui.label(crate::bidi::code(ui, RichText::new(&it.detail).small().color(pal.muted)));
                                }
                                r
                            })
                            .inner;
                        if sel {
                            r.scroll_to_me(None);
                        }
                        if r.clicked() {
                            clicked = Some(i);
                        }
                    }
                });
            });
        });
        if let Some(i) = clicked {
            if let Some(c) = self.comp.open.as_mut() {
                c.sel = i;
            }
            self.completion_accept();
        }
    }
}

fn glyph(k: &str) -> Option<crate::icons::Glyph> {
    (k != "keyword").then(|| crate::icons::glyph_for_object(k))
}
