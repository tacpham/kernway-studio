//! File Structure (⌘F12 / Ctrl+F12) and the breadcrumbs above the editor,
//! as in IntelliJ: the open file's classes, functions, fields… as a tree;
//! typing filters it (fuzzy), Enter goes there; the breadcrumbs show where
//! the caret is (`Order › total`), a click goes to that one.
//!
//! The symbols (`crate::outline`) come from the language server
//! (`documentSymbol`), asked again once typing has rested; until it answers,
//! and for files without one, kernway's own outline.

use crate::app::App;
use super::code_nav::Ask;
use crate::outline::{self, Sym};
use crate::theme::palette;
use eframe::egui::{self, Key, Modifiers, RichText};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// A symbol's name (its letters `hits` match the filter) and detail, in a row of the list.
pub fn structure_row(s: &Sym, hits: &[usize], color: egui::Color32) -> egui::text::LayoutJob {
    let pal = palette();
    let mut job = egui::text::LayoutJob::default();
    for (k, c) in s.name.chars().enumerate() {
        job.append(&c.to_string(), 0.0, egui::TextFormat { font_id: egui::FontId::proportional(13.0), color: if hits.contains(&k) { pal.accent } else { color }, ..Default::default() });
    }
    if !s.detail.is_empty() {
        job.append(&format!("  {}", s.detail.chars().take(60).collect::<String>()), 0.0, egui::TextFormat { font_id: egui::FontId::proportional(12.0), color: pal.muted, ..Default::default() });
    }
    // (A heading is a sentence, not a name.)
    if s.kind != "heading" {
        crate::bidi::mark(&mut job, crate::bidi::Reads::Code);
    }
    job
}

#[derive(Default)]
pub(in crate::app) struct Structure {
    /// Per file: the text version they are for, the symbols, and whether
    /// they are the server's.
    cache: HashMap<PathBuf, (u64, Vec<Sym>, bool)>,
    /// Asked the server: (file, version, when).
    asked: Option<(PathBuf, u64, Instant)>,
    pub popup: Option<Popup>,
}

pub(in crate::app) struct Popup {
    pub filter: String,
    sel: usize,
    focus: bool,
    scroll: bool,
}

/// Lines a file's own outline is still computed for (bigger: server only).
const BUILTIN_MAX_BYTES: usize = 4 << 20;

impl App {
    /// Keep the active file's symbols up to date (each frame, cheap when current).
    pub(in crate::app) fn structure_refresh(&mut self, i: usize) {
        let Some(t) = self.tabs.get(i) else { return };
        let Some(path) = t.path.clone() else { return };
        let version = t.doc.version;
        let cached = self.structure.cache.get(&path);
        let fresh = cached.is_some_and(|c| c.0 == version);
        if fresh && cached.is_some_and(|c| c.2) {
            return;
        }
        let now = self.ctx.input(|x| x.time);
        let idle = now - t.doc.last_edit_time > 0.4;
        let Some(rope) = t.doc.rope() else { return };
        let lang = t.lang;
        let server = crate::lsp::servers::Server::for_path(&path).filter(|s| s.installed());
        // Our own outline at once (it is also what files without a server get).
        if !fresh && idle && rope.len_bytes() <= BUILTIN_MAX_BYTES {
            let ps = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ps1") || e.eq_ignore_ascii_case("psm1"));
            let syms = outline::builtin(&rope.to_string(), lang, ps);
            // A server's older answer stays until the new one (fewer jumps).
            let keep_server = cached.is_some_and(|c| c.2) && server.is_some();
            if !keep_server {
                self.structure.cache.insert(path.clone(), (version, syms, false));
            }
        }
        // The server, once the typing rests (one question at a time per file).
        if server.is_some() && idle {
            let busy = self.structure.asked.as_ref().is_some_and(|(p, v, at)| *p == path && (*v == version || at.elapsed() < Duration::from_secs(2)));
            if !busy {
                self.structure.asked = Some((path.clone(), version, Instant::now()));
                let status = self.status.clone();
                self.nav_ask(Ask::Outline { path, version });
                // Asked quietly: not a "File Structure…" in the status bar on every edit.
                self.status = status;
            }
        }
    }

    pub(in crate::app) fn structure_answer(&mut self, path: &std::path::Path, version: u64, r: Result<serde_json::Value, String>) {
        if let Some((p, v, _)) = &self.structure.asked
            && p == path
            && *v == version
        {
            self.structure.asked = None;
        }
        let Ok(v) = r else { return };
        let syms = outline::from_lsp(&v);
        if syms.is_empty() && v.as_array().is_none() {
            return;
        }
        let current = self.tabs.iter().find(|t| t.path.as_deref() == Some(path)).map(|t| t.doc.version);
        // Answered for an older text: still better than nothing until the next one.
        let ver = if current == Some(version) { version } else { u64::MAX };
        self.structure.cache.insert(path.to_path_buf(), (ver, syms, true));
    }

    /// The file's symbols as last known (for inline values).
    pub(in crate::app) fn structure_syms(&self, i: usize) -> &[Sym] {
        self.structure_of(i)
    }

    fn structure_of(&self, i: usize) -> &[Sym] {
        self.tabs.get(i).and_then(|t| t.path.as_ref()).and_then(|p| self.structure.cache.get(p)).map(|c| c.1.as_slice()).unwrap_or(&[])
    }

    /// ⌘F12: the popup, the symbol at the caret selected.
    pub(in crate::app) fn structure_open(&mut self) {
        let Some(t) = self.tabs.get(self.active) else { return };
        if t.path.is_none() {
            return;
        }
        let line = t.ed.cursor.0;
        self.structure_refresh(self.active);
        let syms = self.structure_of(self.active);
        let empty = syms.is_empty();
        let sel = outline::path_at(syms, line).last().and_then(|s| syms.iter().position(|x| std::ptr::eq(x, *s))).unwrap_or(0);
        if empty {
            self.status = "File Structure: nothing found in this file (yet)".into();
        }
        self.structure.popup = Some(Popup { filter: String::new(), sel, focus: true, scroll: true });
    }

    fn structure_go(&mut self, s: &Sym) {
        if let Some(t) = self.tabs.get_mut(self.active) {
            let col = s.col.min(t.doc.line_len(s.line.min(t.doc.line_count().saturating_sub(1))));
            t.ed.goto(s.line, col);
            t.ed.request_focus = true;
        }
    }

    /// The breadcrumbs: a thin bar above the editor (files with a structure).
    pub(in crate::app) fn structure_breadcrumbs(&mut self, ui: &mut egui::Ui, i: usize) {
        self.structure_refresh(i);
        let Some(t) = self.tabs.get(i) else { return };
        let line = t.ed.cursor.0;
        let syms = self.structure_of(i).to_vec();
        if syms.is_empty() {
            return;
        }
        let path: Vec<Sym> = outline::path_at(&syms, line).into_iter().cloned().collect();
        let pal = palette();
        let mut go: Option<Sym> = None;
        ui.horizontal(|ui| {
            ui.set_height(18.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_space(6.0);
            // Outside any declaration: an empty row (the editor does not move).
            for (k, s) in path.iter().enumerate() {
                if k > 0 {
                    crate::chrome::icon(ui, crate::chrome::Icon::ChevronRight, pal.muted, 9.0, "");
                }
                let r = ui.add(egui::Button::new(if s.kind == "heading" { RichText::new(&s.name).small().into() } else { egui::WidgetText::from(crate::bidi::code(ui, RichText::new(&s.name).small())) }).frame(false));
                let tip = crate::bidi::code(ui, RichText::new(format!("{} {} — line {}", s.kind, s.name, s.line + 1)));
                let r = r.on_hover_text(tip);
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, format!("crumb {}", s.name)));
                if r.clicked() {
                    go = Some(s.clone());
                }
            }
        });
        if let Some(s) = go {
            self.structure_go(&s);
        }
    }

    pub(in crate::app) fn structure_window(&mut self, ctx: &egui::Context) {
        if self.structure.popup.is_none() {
            return;
        }
        let syms = self.structure_of(self.active).to_vec();
        let Some(p) = &mut self.structure.popup else { return };
        let pal = palette();
        // The tree, or (filtering) the matches with their parents kept for context.
        let rows: Vec<(usize, Vec<usize>, bool)> = if p.filter.trim().is_empty() {
            (0..syms.len()).map(|i| (i, vec![], true)).collect()
        } else {
            let mut keep = vec![false; syms.len()];
            let mut hits: HashMap<usize, Vec<usize>> = HashMap::new();
            for (i, s) in syms.iter().enumerate() {
                if let Some((_, idx)) = crate::fuzzy::score(p.filter.trim(), &s.name) {
                    hits.insert(i, idx);
                    keep[i] = true;
                    // Its parents, greyed, so the tree still reads.
                    let mut d = s.depth;
                    for j in (0..i).rev() {
                        if d == 0 {
                            break;
                        }
                        if syms[j].depth < d {
                            keep[j] = true;
                            d = syms[j].depth;
                        }
                    }
                }
            }
            (0..syms.len()).filter(|i| keep[*i]).map(|i| (i, hits.get(&i).cloned().unwrap_or_default(), hits.contains_key(&i))).collect()
        };
        let (up, down, enter, esc) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape)));
        // The selection is a symbol index; it moves among the matches.
        let matches: Vec<usize> = rows.iter().filter(|r| r.2).map(|r| r.0).collect();
        let pos = matches.iter().position(|&i| i == p.sel);
        if p.sel >= syms.len() || (pos.is_none() && !matches.is_empty()) {
            p.sel = matches.first().copied().unwrap_or(0);
        }
        let pos = matches.iter().position(|&i| i == p.sel).unwrap_or(0);
        if down && pos + 1 < matches.len() {
            p.sel = matches[pos + 1];
            p.scroll = true;
        }
        if up && pos > 0 {
            p.sel = matches[pos - 1];
            p.scroll = true;
        }
        let mut go: Option<usize> = enter.then_some(p.sel).filter(|_| !matches.is_empty());
        let screen = ctx.content_rect();
        let w = 460.0_f32.min(screen.width() - 40.0);
        let resp = egui::Area::new(egui::Id::unique("structure-popup")).order(egui::Order::Foreground).fixed_pos(egui::pos2(screen.center().x - w / 2.0, screen.top() + 90.0)).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                ui.set_width(w);
                ui.label(RichText::new("File Structure").strong());
                let r = ui.add(egui::TextEdit::singleline(&mut p.filter).desired_width(w).hint_text("Type to filter (fuzzy)").id_salt("structure-filter"));
                if p.focus {
                    r.request_focus();
                    p.focus = false;
                }
                let row_h = 20.0;
                let mut scroll = egui::ScrollArea::vertical().max_height(420.0).auto_shrink([false, true]);
                if p.scroll {
                    p.scroll = false;
                    let at = rows.iter().position(|r| r.0 == p.sel).unwrap_or(0);
                    scroll = scroll.vertical_scroll_offset((at as f32 * (row_h + ui.spacing().item_spacing.y) - 180.0).max(0.0));
                }
                scroll.show_rows(ui, row_h, rows.len(), |ui, range| {
                    for (i, idx, is_match) in &rows[range] {
                        let s = &syms[*i];
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::click());
                        if *i == p.sel {
                            ui.painter().rect_filled(rect, 3.0, pal.selection);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(rect, 3.0, pal.current_line);
                        }
                        let x = rect.min.x + 6.0 + s.depth as f32 * 16.0;
                        // The kind's letter in a coloured circle (IntelliJ's icons, simplified).
                        let (letter, col) = match s.kind {
                            "class" | "struct" | "object" | "stage" => ("c", egui::Color32::from_rgb(0x3D, 0x8B, 0xE8)),
                            "interface" | "trait" => ("i", egui::Color32::from_rgb(0x59, 0xA8, 0x69)),
                            "enum" | "enum member" => ("e", egui::Color32::from_rgb(0xC7, 0x7D, 0xBB)),
                            "method" | "function" | "constructor" | "procedure" => ("m", egui::Color32::from_rgb(0xD0, 0x8A, 0x3A)),
                            "field" | "property" | "variable" | "constant" | "key" => ("f", egui::Color32::from_rgb(0x9E, 0x7A, 0xD6)),
                            "heading" => ("#", pal.muted),
                            _ => ("", pal.muted),
                        };
                        let c = egui::pos2(x + 7.0, rect.center().y);
                        ui.painter().circle_filled(c, 7.0, col.gamma_multiply(0.85));
                        if letter.is_empty() {
                            // Any other kind: a drawn dot (not "•" from a font).
                            crate::chrome::paint(ui.painter(), egui::Rect::from_center_size(c, egui::vec2(12.0, 12.0)), crate::chrome::Icon::Bullet, egui::Color32::WHITE);
                        } else {
                            ui.painter().text(c, egui::Align2::CENTER_CENTER, letter, egui::FontId::proportional(10.0), egui::Color32::WHITE);
                        }
                        let base = if *is_match { ui.visuals().text_color() } else { pal.muted };
                        let g = ui.painter().layout_job(structure_row(s, idx, base));
                        ui.painter().galley(egui::pos2(x + 20.0, rect.center().y - g.size().y / 2.0), g, base);
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("{}{}", "  ".repeat(s.depth), s.name)));
                        if resp.clicked() {
                            go = Some(*i);
                        }
                    }
                });
                if rows.is_empty() {
                    ui.label(RichText::new(if syms.is_empty() { "Nothing found in this file (yet)" } else { "No match" }).color(pal.muted));
                }
            });
        });
        let outside = ctx.input(|i| i.pointer.any_pressed()) && !resp.response.contains_pointer();
        if let Some(i) = go {
            self.structure.popup = None;
            if let Some(s) = syms.get(i) {
                self.structure_go(&s.clone());
            }
        } else if esc || outside {
            self.structure.popup = None;
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.ed.request_focus = true;
            }
        }
    }

    /// Whether the active file's structure is the language server's (for the tests).
    pub fn structure_from_server_for_test(&self) -> bool {
        self.tabs.get(self.active).and_then(|t| t.path.as_ref()).and_then(|p| self.structure.cache.get(p)).is_some_and(|c| c.2)
    }

    /// The popup's rows (indented names) or the breadcrumbs, for the tests.
    pub fn structure_for_test(&self) -> (Option<Vec<String>>, Vec<String>) {
        let syms = self.structure_of(self.active);
        let popup = self.structure.popup.as_ref().map(|_| syms.iter().map(|s| format!("{}{}", "  ".repeat(s.depth), s.name)).collect());
        let line = self.tabs.get(self.active).map(|t| t.ed.cursor.0).unwrap_or(0);
        (popup, outline::path_at(syms, line).iter().map(|s| s.name.clone()).collect())
    }
}
