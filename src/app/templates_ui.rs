//! Templates in the editor (`crate::templates`), as in IntelliJ:
//!
//! * Tab after an abbreviation / `expr.key` expands it (in `editor.rs`;
//!   the app gives each tab its language's templates, kept a few seconds);
//! * **Surround With** (⌥⌘T / Ctrl+Alt+T): a popup of the language's
//!   surround templates around the selection (1…9 pick directly);
//! * **Insert Live Template** (⌘J / Ctrl+J): the live templates, filtered
//!   by what is typed, the abbreviation before the caret replaced.

use super::App;
use crate::templates::{self, Kind, Template};
use crate::theme::palette;
use eframe::egui::{self, Key, Modifiers, RichText};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct TemplatesUi {
    /// Per language: the templates and when they were read (user files can change).
    cache: HashMap<&'static str, (Instant, Arc<Vec<Template>>)>,
    /// The popup: Surround With or Insert Live Template.
    pub popup: Option<Popup>,
}

pub(super) struct Popup {
    pub kind: Kind,
    pub items: Vec<Template>,
    pub filter: String,
    pub sel: usize,
    focus: bool,
}

const MAC: bool = cfg!(target_os = "macos");

/// The keys: Surround With, Insert Live Template (IntelliJ's).
pub(super) fn surround_key() -> (Modifiers, Key) {
    if MAC { (Modifiers::COMMAND | Modifiers::ALT, Key::T) } else { (Modifiers::CTRL | Modifiers::ALT, Key::T) }
}

pub(super) fn insert_key() -> (Modifiers, Key) {
    (Modifiers::COMMAND, Key::J)
}

impl App {
    /// The templates of tab `i`'s language (re-read every few seconds).
    pub(super) fn templates_for(&mut self, i: usize) -> Option<Arc<Vec<Template>>> {
        let t = self.tabs.get(i)?;
        let id = templates::lang_id(t.path.as_deref(), t.lang)?;
        if let Some((at, v)) = self.templates.cache.get(id)
            && at.elapsed() < Duration::from_secs(3)
        {
            return Some(v.clone());
        }
        let v = Arc::new(templates::all(id, self.project.as_ref().map(|p| p.root.as_path())));
        self.templates.cache.insert(id, (Instant::now(), v.clone()));
        Some(v)
    }

    /// Give the active tab its templates and file name (before the editor draws).
    pub(super) fn templates_attach(&mut self, i: usize) {
        let tpl = self.templates_for(i);
        if let Some(t) = self.tabs.get_mut(i) {
            t.ed.templates = tpl;
            t.ed.file_stem = t.path.as_deref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        }
    }

    /// Open the Surround With / Insert Live Template popup.
    pub(super) fn templates_popup(&mut self, kind: Kind) {
        let Some(all) = self.templates_for(self.active) else {
            self.status = "No templates for this kind of file".into();
            return;
        };
        let items: Vec<Template> = all.iter().filter(|t| t.kind == kind).cloned().collect();
        if items.is_empty() {
            self.status = format!("No {} templates for this kind of file", if kind == Kind::Surround { "Surround With" } else { "live" });
            return;
        }
        // Insert Live Template: what is typed before the caret filters the list.
        let filter = if kind == Kind::Live {
            self.tabs.get(self.active).map(|t| t.doc.line(t.ed.cursor.0).chars().take(t.ed.cursor.1).collect::<String>()).map(|b| b.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect()).unwrap_or_default()
        } else {
            String::new()
        };
        self.templates.popup = Some(Popup { kind, items, filter, sel: 0, focus: true });
    }

    fn popup_items(p: &Popup) -> Vec<&Template> {
        let f = p.filter.to_lowercase();
        let mut v: Vec<&Template> = p.items.iter().filter(|t| f.is_empty() || t.prefix.to_lowercase().contains(&f) || t.description.to_lowercase().contains(&f) || t.name.to_lowercase().contains(&f)).collect();
        v.sort_by_key(|t| (!t.prefix.to_lowercase().starts_with(&f), t.prefix.len()));
        v
    }

    /// Apply a template from the popup at the caret.
    fn templates_apply(&mut self, t: Template, kind: Kind, typed: &str) {
        let now = self.ctx.input(|i| i.time);
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.doc.is_read_only() {
            return;
        }
        let lang = tab.lang;
        match kind {
            Kind::Surround => crate::editor::surround_selection(&mut tab.doc, &mut tab.ed, &t, lang, now),
            _ => {
                // The abbreviation typed before the caret goes (it chose the template).
                let (line, col) = tab.ed.cursor;
                let text = tab.doc.line(line);
                let before: String = text.chars().take(col).collect();
                let n = if !typed.is_empty() && before.ends_with(typed) { typed.chars().count() } else { 0 };
                let base: String = text.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
                let unit = " ".repeat(crate::indent::unit(lang));
                let stem = tab.ed.file_stem.clone();
                let e = templates::prepare(&t, &templates::Ctx { unit: &unit, base: &base, expr: "", selection: "", file_stem: &stem });
                let caret = tab.doc.char_idx(line, col);
                crate::editor::insert_snippet(&mut tab.doc, &mut tab.ed, caret - n, caret, &e, now);
            }
        }
        tab.ed.request_focus = true;
    }

    pub(super) fn templates_window(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.templates.popup else { return };
        let at = self.tabs.get(self.active).and_then(|t| t.ed.caret_rect).map(|r| r.left_bottom() + egui::vec2(0.0, 4.0)).unwrap_or(egui::pos2(200.0, 200.0));
        let pal = palette();
        let (up, down, enter, esc) = ctx.input_mut(|i| {
            (i.consume_key(Modifiers::NONE, Key::ArrowUp), i.consume_key(Modifiers::NONE, Key::ArrowDown), i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape))
        });
        // Surround With: 1…9 choose directly (IntelliJ numbers the list).
        let digit = if p.kind == Kind::Surround {
            ctx.input_mut(|i| [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9].iter().position(|k| i.consume_key(Modifiers::NONE, *k)))
        } else {
            None
        };
        let items: Vec<Template> = Self::popup_items(p).into_iter().cloned().collect();
        let n = items.len();
        if down && p.sel + 1 < n {
            p.sel += 1;
        }
        if up && p.sel > 0 {
            p.sel -= 1;
        }
        let mut pick: Option<usize> = digit.filter(|d| *d < n);
        if enter && n > 0 {
            pick = Some(p.sel.min(n - 1));
        }
        let title = if p.kind == Kind::Surround { "Surround With" } else { "Insert Live Template" };
        let resp = egui::Area::new(egui::Id::unique("templates-popup")).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                ui.set_min_width(360.0);
                ui.label(RichText::new(title).strong());
                if p.kind == Kind::Live {
                    let r = ui.add(egui::TextEdit::singleline(&mut p.filter).desired_width(340.0).hint_text("Filter").id_salt("templates-filter"));
                    if p.focus {
                        r.request_focus();
                        p.focus = false;
                    }
                    if r.changed() {
                        p.sel = 0;
                    }
                }
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for (i, t) in items.iter().enumerate() {
                        let num = if p.kind == Kind::Surround && i < 9 { format!("{}. ", i + 1) } else { String::new() };
                        let text = RichText::new(format!("{num}{}", t.prefix)).monospace().strong();
                        let r = ui.horizontal(|ui| {
                            let r = ui.add(egui::Button::selectable(i == p.sel, text).min_size(egui::vec2(90.0, 18.0)));
                            ui.label(RichText::new(&t.description).color(pal.muted));
                            r
                        });
                        r.inner.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("{} {}", t.prefix, t.description)));
                        if r.inner.clicked() {
                            pick = Some(i);
                        }
                    }
                });
                if items.is_empty() {
                    ui.label(RichText::new("No template matches").color(pal.muted));
                }
            });
        });
        let outside = ctx.input(|i| i.pointer.any_pressed()) && !resp.response.contains_pointer();
        if let Some(i) = pick {
            let (kind, typed) = (p.kind, p.filter.clone());
            self.templates.popup = None;
            if let Some(t) = items.get(i).cloned() {
                self.templates_apply(t, kind, &typed);
            }
        } else if esc || outside {
            self.templates.popup = None;
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.ed.request_focus = true;
            }
        }
    }

    /// The popup's rows (for the tests): "prefix description".
    pub fn templates_popup_for_test(&self) -> Option<Vec<String>> {
        self.templates.popup.as_ref().map(|p| Self::popup_items(p).iter().map(|t| format!("{} {}", t.prefix, t.description)).collect())
    }
}
