//! The editor's right-click menu, for every language: clipboard, Toggle
//! Breakpoint, Copy Reference, Select in Project, code navigation (files a
//! language server serves), Reformat Code, Local History — then what the
//! modules add at the caret (a SQL file: Run, Explain, Simulate… — the
//! database module).
//!
//! It used to live in the SQL editor because SQL was the first language with
//! a menu; every file gets it, so it belongs to the editor. Language-specific
//! items come from the modules (`Module::context_menu`).

use super::App;
use crate::icons::{self, Glyph};
use eframe::egui;

/// The shortcut hint for macOS or for Windows / Linux.
fn key_hint(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { mac } else { other }
}

impl App {
    pub(super) fn editor_menu(&mut self, ctx: &egui::Context) {
        let Some(at) = self.editor_menu_at else { return };
        let active = self.active;
        let Some(t) = self.tabs.get(active) else {
            self.editor_menu_at = None;
            return;
        };
        let path = t.path.clone();
        let has_sel = t.ed.selection().is_some();
        let at_caret = crate::module::ContextAt::Editor { tab: t.id, line: t.ed.cursor.0, col: t.ed.cursor.1 };
        // A language server serves this file: the code navigation items.
        let code = t.lang != crate::highlight::Lang::Sql && self.nav_server().is_some();
        let mut choice: Option<&'static str> = None;
        // What the modules add for this tab, at the caret.
        let mod_items = self.module_context_items(&at_caret);
        let mut mod_choice = None;
        let project_open = self.project.is_some();
        let area = egui::Area::new(egui::Id::unique("sql-menu")).order(egui::Order::Foreground).fixed_pos(at).show(ctx, |ui| {
            // Marked as a menu: a submenu opens on hover, as in every other menu.
            let menu = egui::UiBuilder::new().ui_stack_info(egui::UiStackInfo::new(egui::UiKind::Menu));
            ui.scope_builder(menu, |ui| egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(200.0);
                let tc = ui.visuals().text_color();
                let mut item = |ui: &mut egui::Ui, g: Option<Glyph>, label: &str, key_hint: &str, key: &'static str, enabled: bool| {
                    let text = if key_hint.is_empty() { label.to_string() } else { format!("{label}   {key_hint}") };
                    let r = ui.add_enabled(enabled, egui::Button::new(format!("      {text}")).frame(false));
                    if let Some(g) = g {
                        let at = egui::Rect::from_min_size(r.rect.min + egui::vec2(2.0, (r.rect.height() - 14.0) / 2.0), egui::vec2(14.0, 14.0));
                        icons::paint_glyph(ui.painter(), at, g, if enabled { tc } else { tc.gamma_multiply(0.4) });
                    }
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
                    if r.clicked() {
                        choice = Some(key);
                    }
                };
                let k = key_hint;
                item(ui, None, "Cut", k("⌘X", "Ctrl+X"), "cut", has_sel);
                item(ui, Some(Glyph::Copy), "Copy", k("⌘C", "Ctrl+C"), "copy", has_sel);
                item(ui, None, "Paste", k("⌘V", "Ctrl+V"), "paste", true);
                item(ui, None, "Select All", k("⌘A", "Ctrl+A"), "all", true);
                ui.separator();
                item(ui, None, "Toggle Breakpoint", k("⌘F8", "Ctrl+F8"), "bp", path.is_some());
                item(ui, Some(Glyph::Copy), "Copy Reference", "", "ref", path.is_some());
                item(ui, None, "Select in Project", "", "locate", path.is_some());
                if code {
                    ui.separator();
                    item(ui, Some(Glyph::Code), "Go to Declaration", k("⌘B", "Ctrl+B"), "code-decl", true);
                    item(ui, Some(Glyph::Code), "Go to Implementation", k("⌥⌘B", "Ctrl+Alt+B"), "code-impl", true);
                    item(ui, Some(Glyph::Usages), "Find Usages", k("⌥F7", "Alt+F7"), "code-usages", true);
                    item(ui, Some(Glyph::Hierarchy), "Call Hierarchy", k("⌃⌥H", "Ctrl+Alt+H"), "code-hierarchy", true);
                }
                // Every language (src/app/intel/reformat.rs picks the formatter).
                if path.is_some() {
                    ui.separator();
                    item(ui, Some(Glyph::Code), "Reformat Code", k("⌥⌘L", "Ctrl+Alt+L"), "reformat", true);
                }
                if path.is_some() && project_open {
                    ui.separator();
                    item(ui, Some(Glyph::History), "Local History", "", "local-history", true);
                }
                // The modules' items: frameless like the others, their icon drawn in the gap.
                if !mod_items.is_empty() {
                    ui.separator();
                }
                // Items naming a submenu open in it, at the place of the first one.
                let mut item = |ui: &mut egui::Ui, m: &'static str, c: &crate::module::Command| {
                    let r = ui.add(egui::Button::new(format!("      {}", c.label)).frame(false));
                    // Named by its label (as the core's items), for screen readers and tests.
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &c.label));
                    if let Some(ic) = c.icon {
                        let at = egui::Rect::from_min_size(egui::pos2(r.rect.min.x + 2.0, r.rect.center().y - 7.0), egui::vec2(14.0, 14.0));
                        crate::chrome::paint(ui.painter(), at, ic, tc);
                    }
                    if r.clicked() {
                        mod_choice = Some((m, c.clone()));
                    }
                };
                let mut done: Vec<&str> = vec![];
                for (m, c) in &mod_items {
                    match c.submenu {
                        None => item(ui, m, c),
                        Some(sub) if !done.contains(&sub) => {
                            done.push(sub);
                            crate::chrome::submenu_row(ui, crate::chrome::Lead::Gap, sub, |ui| {
                                for (m, c) in mod_items.iter().filter(|(_, c)| c.submenu == Some(sub)) {
                                    item(ui, m, c);
                                }
                            });
                        }
                        Some(_) => {}
                    }
                }
            }));
        });
        // A press outside closes it — but not one in its submenu (a popup above it).
        let press = ctx.input(|i| i.pointer.interact_pos().unwrap_or_default());
        let in_submenu = ctx.layer_id_at(press).is_some_and(|l| l.order == egui::Order::Foreground);
        let outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.rect.contains(press) && !in_submenu && !ctx.input(|i| i.pointer.secondary_pressed());
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) || outside {
            self.editor_menu_at = None;
        }
        if let Some((m, c)) = mod_choice {
            self.editor_menu_at = None;
            self.run_module_command(m, &c);
            return;
        }
        let Some(c) = choice else { return };
        self.editor_menu_at = None;
        match c {
            "copy" => {
                if let Some(t) = self.tabs.get(active)
                    && let Some((a, b)) = t.ed.selection()
                    && let Some(rope) = t.doc.rope()
                {
                    let (i, j) = (t.doc.char_idx(a.0, a.1), t.doc.char_idx(b.0, b.1));
                    ctx.copy_text(rope.slice(i..j).to_string());
                }
            }
            "cut" | "paste" => {
                // The editor's own keys do it (and its undo history).
                let key = if c == "cut" { egui::Key::X } else { egui::Key::V };
                ctx.input_mut(|i| i.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND }));
                if c == "cut" {
                    ctx.input_mut(|i| i.events.push(egui::Event::Cut));
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                }
                if let Some(t) = self.tabs.get_mut(active) {
                    t.ed.request_focus = true;
                }
            }
            "all" => {
                if let Some(t) = self.tabs.get_mut(active) {
                    let last = t.doc.line_count().saturating_sub(1);
                    t.ed.anchor = Some((0, 0));
                    t.ed.cursor = (last, t.doc.line_len(last));
                }
            }
            "bp" => {
                let line = self.tabs.get(active).map(|t| t.ed.cursor.0).unwrap_or(0);
                self.modules_gutter_event(active, crate::module::GutterEvent::Toggle(line));
            }
            "ref" => {
                if let (Some(p), Some(t)) = (&path, self.tabs.get(active)) {
                    let shown = self.project.as_ref().and_then(|pr| p.strip_prefix(&pr.root).ok()).unwrap_or(p);
                    ctx.copy_text(format!("{}:{}", shown.display(), t.ed.cursor.0 + 1));
                }
            }
            "locate" => self.locate_in_tree(path.clone()),
            "code-decl" => self.nav_ask(super::code_nav::Ask::Declaration),
            "code-impl" => self.nav_ask(super::code_nav::Ask::Implementation),
            "code-usages" => self.nav_ask(super::code_nav::Ask::Usages),
            "code-hierarchy" => self.nav_ask(super::code_nav::Ask::Hierarchy { callers: true }),
            "local-history" => {
                if let Some(p) = &path {
                    self.history_open(p);
                }
            }
            "reformat" => self.reformat_active(),
            _ => {}
        }
    }
}
