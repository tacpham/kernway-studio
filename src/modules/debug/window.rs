//! The Debug window: sessions, the toolbar, frames, variables, breakpoints
//! and exception breakpoints.

use super::Debug;
use super::keys::Act;
#[allow(unused_imports)]
use crate::dap::session::{CHILD_PAGE, Command};
#[allow(unused_imports)]
use crate::highlight::Tok;
#[allow(unused_imports)]
use crate::{editor, dap::config::DebugConfig};
use crate::chrome::{self, Icon};
use super::controller::{self as dbgr, State as DbgState};
use crate::module::Host;
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};

impl Debug {
    pub(super) fn debug_window(&mut self, host: &mut dyn Host, ui: &mut egui::Ui) {
        let pal = palette();
        let active = self.dbg.focused_active();
        // One tab per running session (microservices debugged together).
        let sessions = self.dbg.sessions();
        if sessions.len() > 1 {
            let mut focus = None;
            ui.horizontal_wrapped(|ui| {
                ui.add_space(4.0);
                for s in &sessions {
                    let col = match s.state {
                        DbgState::Paused => pal.attention,
                        DbgState::Running => pal.ok,
                        _ => pal.muted,
                    };
                    let tip = format!("{:?}{}", s.state, if s.thread.is_empty() { String::new() } else { format!(" · {}", s.thread) });
                    // The state as a drawn dot before the session's name.
                    let label = (chrome::atom(Icon::Dot, Some(col), 10.0), RichText::new(&s.name).size(13.0));
                    if ui.selectable_label(s.focused, label).on_hover_text(tip).clicked() && !s.focused {
                        focus = Some(s.name.clone());
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Stop All").clicked() {
                        self.dbg.stop_all();
                    }
                });
            });
            if let Some(n) = focus {
                self.dbg.focus(&n);
            }
            ui.separator();
        }
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.x = 2.0;
            // The same buttons for every language and script (debug_keys.rs).
            self.debug_button(host, ui, if active { Act::Resume } else { Act::Debug });
            self.debug_button(host, ui, Act::Pause);
            self.debug_button(host, ui, Act::Stop);
            ui.separator();
            self.debug_button(host, ui, Act::StepOver);
            self.debug_button(host, ui, Act::StepInto);
            self.debug_button(host, ui, Act::StepOut);
            self.debug_button(host, ui, Act::RunToCursor);
            ui.separator();
            if chrome::icon_button_sized(ui, Icon::Breakpoints, "View Breakpoints", true, self.show_bp_list, 26.0).clicked() {
                self.show_bp_list = !self.show_bp_list;
            }
            ui.add_space(8.0);
            let (txt, col) = match self.dbg.state {
                // Not running: why the last session ended, if it failed (IntelliJ shows it in the Debug window).
                DbgState::Detached => match &self.dbg.last_end {
                    Some(why) if why.to_ascii_lowercase().contains("fail") || why.to_ascii_lowercase().contains("error") || why.contains("cannot") => (format!("Not started — {}", why.lines().next().unwrap_or("")), pal.danger),
                    Some(why) => (format!("Ended — {}", why.lines().next().unwrap_or("")), pal.muted),
                    None => ("Not started".to_string(), pal.muted),
                },
                DbgState::Connecting => (format!("Starting {}…", self.dbg.session_name), pal.attention),
                DbgState::Running => (format!("Running · {}", self.dbg.session_name), pal.ok),
                DbgState::Paused => (format!("Paused ({}) · thread \"{}\"", self.dbg.reason, self.dbg.thread), pal.attention),
            };
            ui.label(RichText::new(txt).color(col));
        });
        ui.separator();
        self.debug_panel(host, ui);
    }

    pub(super) fn debug_panel(&mut self, host: &mut dyn Host, ui: &mut egui::Ui) {
        let mut select_frame = None;
        let mut goto_bp = None;
        let mut remove_bp = None;
        let mut toggle_bp = None;
        let mut edit_bp: Option<(u64, egui::Pos2)> = None;
        let mut load_more = false;
        let mut filters_changed = false;
        let mut requests: Vec<(u64, i64, Option<i64>, Option<i64>)> = vec![];
        let ncols = if self.show_bp_list { 3 } else { 2 };
        // Frames | Variables | Breakpoints, the splitters dragged like IntelliJ's
        // (egui keeps each panel's width by its id).
        let w = ui.available_width();
        let _ = ncols;
        crate::theme::splitter_panel(ui, egui::Panel::left(egui::Id::unique("debug-frames"))
            .resizable(true)
            .default_size(w * if self.show_bp_list { 0.36 } else { 0.5 })
            .size_range(160.0..=(w * 0.8).max(200.0))
            .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 6, top: 0, bottom: 0 })), |c0| {
            // ---- Frames (virtualised; next page requested when the end scrolls into view)
            let total = self.dbg.total_frames.unwrap_or(self.dbg.frames.len());
            let hint = if total > self.dbg.frames.len() { format!("Frames ({} of {total})", self.dbg.frames.len()) } else { "Frames".into() };
            c0.label(RichText::new(hint).small().color(palette().muted));
            if self.dbg.frames.is_empty() {
                c0.weak(match self.dbg.state {
                    DbgState::Running => "Running — waiting for a breakpoint. Make the code run (e.g. call the API / open the page).".to_string(),
                    DbgState::Connecting => "Starting…".to_string(),
                    DbgState::Detached => format!("Press {} to debug the selected configuration", Act::Debug.keys()),
                    _ => "—".to_string(),
                });
            }
            // Only page while actually stopped (frames are invalid once the thread runs).
            let has_more = self.dbg.state == DbgState::Paused && !self.dbg.frames.is_empty() && total > self.dbg.frames.len();
            let rows = self.dbg.frames.len() + usize::from(has_more);
            egui::ScrollArea::vertical().id_salt("stack").auto_shrink([false, false]).show_rows(c0, 22.0, rows, |ui, range| {
                for i in range {
                    let Some(f) = self.dbg.frames.get(i) else {
                        ui.weak("loading more frames…");
                        load_more = true;
                        continue;
                    };
                    let (label, pkg) = dbgr::frame_label(f);
                    let base = ui.visuals().text_color();
                    let col = if f.subtle { palette().muted } else { base };
                    let font = egui::FontId::proportional(13.0);
                    let mut job = egui::text::LayoutJob::default();
                    job.append(&label, 0.0, egui::TextFormat::simple(font.clone(), col));
                    if !pkg.is_empty() {
                        job.append(&format!(" ({pkg})"), 0.0, egui::TextFormat { font_id: font, color: palette().muted, italics: true, ..Default::default() });
                    }
                    crate::bidi::mark(&mut job, crate::bidi::Reads::Code);
                    let tip = f.path.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| format!("{} (no local source)", f.source_name));
                    let resp = ui.selectable_label(i == self.dbg.frame, job);
                    resp.context_menu(|ui| {
                        if crate::icons::menu_item(ui, crate::icons::Glyph::Copy, "Copy Frame", true).clicked() {
                            ui.ctx().copy_text(format!("{label} ({}:{})", f.source_name, f.line));
                            ui.close();
                        }
                        if crate::menu_items::text_row(ui, "Copy Stack", true).on_hover_text("Every frame, like an exception stack trace").clicked() {
                            let all: Vec<String> = self.dbg.frames.iter().map(|f| {
                                let (l, _) = dbgr::frame_label(f);
                                format!("    at {l} ({}:{})", f.source_name, f.line)
                            }).collect();
                            ui.ctx().copy_text(all.join("\n"));
                            ui.close();
                        }
                        if ui.add_enabled(f.path.is_some(), egui::Button::new("Jump to Source")).clicked() {
                            select_frame = Some(i);
                            ui.close();
                        }
                    });
                    if resp.on_hover_text(tip).clicked() {
                        select_frame = Some(i);
                    }
                }
            });

            });
        if self.show_bp_list {
            crate::theme::splitter_panel(ui, egui::Panel::right(egui::Id::unique("debug-breakpoints"))
                .resizable(true)
                .default_size(w * 0.28)
                .size_range(160.0..=(w * 0.6).max(200.0))
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 6, right: 0, top: 0, bottom: 0 })), |c2| {
            // ---- Breakpoints + exception filters (whatever the adapter offers)
            c2.label(RichText::new("Breakpoints").small().color(palette().muted));
            egui::ScrollArea::vertical().id_salt("bps").auto_shrink([false, false]).show(c2, |ui| {
                if self.dbg.bps.is_empty() {
                    ui.weak(format!("Click the gutter or press {}", Act::ToggleBreakpoint.keys()));
                }
                for b in &self.dbg.bps {
                    ui.horizontal(|ui| {
                        let mut on = b.enabled;
                        if ui.checkbox(&mut on, "").on_hover_text("Enabled (Alt+click in the gutter)").changed() {
                            toggle_bp = Some(b.id);
                        }
                        let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                        editor::paint_breakpoint(ui.painter(), r.center(), &b.look(), palette().breakpoint, palette().muted, ui.visuals().panel_fill);
                        let name = b.path.file_name().unwrap_or_default().to_string_lossy();
                        let mut tip = b.path.display().to_string();
                        if let Some(m) = &b.message {
                            tip += &format!("\n{m}");
                        }
                        let text = RichText::new(format!("{name}:{}", b.line + 1));
                        let text = if b.enabled { text } else { text.color(palette().muted) };
                        if ui.link(text).on_hover_text(tip).clicked() {
                            goto_bp = Some((b.path.clone(), b.line));
                        }
                        let mut extra = vec![];
                        if !b.condition.is_empty() {
                            extra.push(b.condition.clone());
                        }
                        if !b.hit_condition.is_empty() {
                            extra.push(format!("pass {}", b.hit_condition));
                        }
                        if b.is_logpoint() {
                            extra.push(format!("log \"{}\"", b.log_message));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if chrome::icon_button_sized(ui, Icon::Close, "Remove", true, false, 18.0).clicked() {
                                remove_bp = Some(b.id);
                            }
                            let r = chrome::icon_button_sized(ui, Icon::More, "Edit condition… (right-click the breakpoint)", true, false, 18.0);
                            if r.clicked() {
                                edit_bp = Some((b.id, r.rect.left_bottom()));
                            }
                            if !extra.is_empty() {
                                ui.add(egui::Label::new(RichText::new(extra.join(" · ")).monospace().small().color(palette().muted)).truncate());
                            }
                        });
                    });
                }
                if !self.dbg.filters.is_empty() {
                    ui.add_space(8.0);
                    ui.label(RichText::new("Exception breakpoints").small().color(palette().muted));
                }
                for f in &mut self.dbg.filters {
                    if ui.checkbox(&mut f.enabled, &f.filter.label).changed() {
                        filters_changed = true;
                    }
                    if f.filter.supports_condition && f.enabled {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut f.condition)
                                .hint_text(if f.filter.condition_hint.is_empty() { "condition" } else { &f.filter.condition_hint })
                                .desired_width(f32::INFINITY),
                        );
                        if r.lost_focus() {
                            filters_changed = true;
                        }
                    }
                }
            });                });
        }
        egui::CentralPanel::no_frame().frame(egui::Frame::new().inner_margin(egui::Margin { left: 6, right: 0, top: 0, bottom: 0 })).show(ui, |c1| {
            // ---- Variables
            c1.horizontal(|ui| {
                ui.label(RichText::new("Variables").small().color(palette().muted));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.watches_add_button(ui));
            });
            egui::ScrollArea::vertical().id_salt("vars").auto_shrink([false, false]).show(c1, |ui| {
                // Watches first, as in IntelliJ.
                self.watches_ui(ui, &mut requests);
                if self.dbg.state == DbgState::Paused && self.dbg.vars.roots.is_empty() {
                    ui.weak("loading…");
                }
                let roots = self.dbg.vars.roots.clone();
                for (id, n) in &roots {
                    var_ui(ui, *id, n, &mut self.dbg.vars, &mut requests);
                }
            });

        });
        for (node, var_ref, start, count) in requests {
            self.dbg.expand(node, var_ref, start, count);
        }
        if load_more {
            self.dbg.load_more_frames();
        }
        if filters_changed {
            self.dbg.filters_changed();
        }
        if let Some(i) = select_frame {
            match self.dbg.select_frame(i) {
                Some(dbgr::Event::Navigate { path, line }) => {
                    host.open_file_at(&path, line);
                }
                _ => host.set_status("No local source for this frame"),
            }
        }
        if let Some((p, l)) = goto_bp {
            host.open_file_at(&p, l);
        }
        if let Some(id) = remove_bp {
            self.dbg.remove_breakpoint(id);
        }
        if let Some(id) = toggle_bp {
            self.dbg.toggle_enabled(id);
        }
        if let Some((id, at)) = edit_bp {
            self.open_bp_popup(host, id, at);
        }
    }

}

pub(super) type ExpandReq = (u64, i64, Option<i64>, Option<i64>);

fn var_text(n: &crate::dap::session::VarNode) -> egui::text::LayoutJob {
    let pal = palette();
    let mut text = egui::text::LayoutJob::default();
    let mono = egui::FontId::monospace(12.5);
    let fmt = |c: Color32| egui::TextFormat::simple(mono.clone(), c);
    text.append(&n.name, 0.0, fmt(if pal.dark { pal.tok(Tok::Attr) } else { pal.tok(Tok::Key) }));
    if !n.value.is_empty() {
        text.append(" = ", 0.0, fmt(pal.muted));
        let vcol = if n.value.starts_with('"') || n.value.starts_with('\'') {
            pal.tok(Tok::String)
        } else if matches!(n.value.as_str(), "null" | "None" | "nil" | "true" | "false" | "True" | "False") {
            pal.tok(Tok::Keyword)
        } else {
            pal.tok(Tok::Number)
        };
        // Object summaries ("{System.Collections.Generic.List<…>}") without namespaces.
        let value = if n.value.starts_with('{') || n.value.contains('@') { dbgr::short_type_names(&n.value) } else { n.value.clone() };
        text.append(&value, 0.0, fmt(vcol));
    }
    if !n.type_name.is_empty() {
        text.append(&format!("  {}", dbgr::short_type_names(&n.type_name)), 0.0, fmt(pal.muted));
    }
    text
}

/// Children of `node` (lazy: requested the first time the parent is opened).
fn var_children(ui: &mut egui::Ui, node: u64, var_ref: i64, page: Option<(i64, i64)>, tree: &mut dbgr::VarTree, requests: &mut Vec<ExpandReq>) {
    match tree.children.get(&node) {
        None => {
            requests.push((node, var_ref, page.map(|p| p.0), page.map(|p| p.1)));
            ui.weak("loading…");
        }
        Some(None) => {
            ui.weak("loading…");
        }
        Some(Some(kids)) => {
            let kids = kids.clone();
            if kids.is_empty() {
                ui.weak("(empty)");
            }
            for (kid, kn) in &kids {
                var_ui(ui, *kid, kn, tree, requests);
            }
        }
    }
}

/// IntelliJ-style range groups for huge arrays: [0 … 99], [100 … 199] …,
/// nested (×100 per level) so even a million elements stay cheap to render.
fn var_groups(ui: &mut egui::Ui, parent: u64, var_ref: i64, lo: i64, hi: i64, tree: &mut dbgr::VarTree, requests: &mut Vec<ExpandReq>) {
    let len = hi - lo;
    if len <= CHILD_PAGE {
        let g = tree.group_id(parent, lo);
        var_children(ui, g, var_ref, Some((lo, len)), tree, requests);
        return;
    }
    let mut chunk = CHILD_PAGE;
    while len / chunk > CHILD_PAGE {
        chunk *= CHILD_PAGE;
    }
    let mut start = lo;
    while start < hi {
        let end = (start + chunk).min(hi);
        let gid = tree.group_id(parent, -(start + 1)); // distinct key space for headers
        egui::CollapsingHeader::new(RichText::new(format!("[{start} … {}]", end - 1)).monospace().color(palette().muted))
            .id_salt(("vgrp", gid))
            .show(ui, |ui| var_groups(ui, gid, var_ref, start, end, tree, requests));
        start = end;
    }
}

pub(super) fn var_ui(ui: &mut egui::Ui, id: u64, n: &crate::dap::session::VarNode, tree: &mut dbgr::VarTree, requests: &mut Vec<ExpandReq>) {
    let text = var_text(n);
    let menu = |ui: &mut egui::Ui| {
        if crate::icons::menu_item(ui, crate::icons::Glyph::Copy, "Copy Value", true).clicked() {
            ui.ctx().copy_text(n.value.clone());
            ui.close();
        }
        if ui.button("Copy Name").clicked() {
            ui.ctx().copy_text(n.name.clone());
            ui.close();
        }
        if ui.button("Copy Name = Value").clicked() {
            ui.ctx().copy_text(format!("{} = {}", n.name, n.value));
            ui.close();
        }
    };
    if n.var_ref > 0 {
        let r = egui::CollapsingHeader::new(text).id_salt(("var", id)).show(ui, |ui| match n.indexed {
            Some(len) if len > CHILD_PAGE => var_groups(ui, id, n.var_ref, 0, len, tree, requests),
            _ => var_children(ui, id, n.var_ref, None, tree, requests),
        });
        r.header_response.context_menu(menu);
    } else {
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            ui.add(egui::Label::new(text).selectable(true)).context_menu(menu);
        });
    }
}

