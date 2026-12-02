//! Breakpoints in the gutter: toggling, enabling, and IntelliJ's properties
//! balloon (condition, pass count, log message).

use super::Debug;
#[allow(unused_imports)]
use crate::dap::session::{CHILD_PAGE, Command};
#[allow(unused_imports)]
use crate::highlight::Tok;
#[allow(unused_imports)]
use crate::{editor, dap::config::DebugConfig};
use crate::chrome::{self, Icon};
use super::controller::{self as dbgr};
use crate::module::Host;
use crate::theme::palette;
use eframe::egui::{self, Key, RichText};

/// IntelliJ's breakpoint properties balloon (right-click a breakpoint).
pub(super) struct BpPopup {
    draft: dbgr::Breakpoint,
    at: egui::Pos2,
    /// Ignore the click that opened it when detecting "click outside".
    opened_at: f64,
    focus: bool,
}


impl Debug {
    // ---------------- breakpoints ----------------

    pub(super) fn toggle_breakpoint(&mut self, host: &mut dyn Host, tab: crate::module::TabId, line: usize) {
        let Some(path) = host.tab_path(tab) else {
            host.set_status("Save the file before setting breakpoints");
            return;
        };
        // Any language: the adapter decides whether a line is valid.
        self.dbg.toggle_breakpoint(&path, line);
    }


    /// Right-click / Ctrl+Shift+F8: open the properties balloon, creating the breakpoint if needed.
    pub(super) fn edit_breakpoint(&mut self, host: &mut dyn Host, tab: crate::module::TabId, line: usize, at: egui::Pos2) {
        let Some(path) = host.tab_path(tab) else {
            host.set_status("Save the file before setting breakpoints");
            return;
        };
        let id = self.dbg.add_breakpoint(&path, line);
        self.open_bp_popup(host, id, at);
    }

    pub(super) fn open_bp_popup(&mut self, host: &mut dyn Host, id: u64, at: egui::Pos2) {
        if let Some(b) = self.dbg.bps.iter().find(|b| b.id == id) {
            let now = host.ctx().input(|i| i.time);
            self.bp_popup = Some(BpPopup { draft: b.clone(), at, opened_at: now, focus: true });
        }
    }

    pub(super) fn bp_popup_ui(&mut self, _host: &mut dyn Host, ctx: &egui::Context) {
        let Some(pop) = &mut self.bp_popup else { return };
        let pal = palette();
        let mut close = None::<bool>; // Some(apply)
        let mut remove = false;
        let title = format!(
            "{}:{}",
            pop.draft.path.file_name().unwrap_or_default().to_string_lossy(),
            pop.draft.line + 1
        );
        let area = egui::Area::new(egui::Id::unique("bp-popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pop.at + egui::vec2(8.0, 8.0))
            .constrain(true)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).inner_margin(12.0).show(ui, |ui| {
                    ui.set_width(380.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title).strong());
                        if let Some(m) = &pop.draft.message {
                            chrome::icon(ui, Icon::Warning, pal.breakpoint, 14.0, "Breakpoint problem").on_hover_text(m);
                        }
                    });
                    ui.add_space(4.0);
                    ui.checkbox(&mut pop.draft.enabled, "Enabled");
                    let suspend_note = if pop.draft.is_logpoint() { "  (log only — does not suspend)" } else { "" };
                    ui.add_space(6.0);
                    ui.label(RichText::new("Condition").small().color(pal.muted));
                    let hint = if checked_by_kernway(&pop.draft.path) { "e.g.  total > 100 && cart.userId == 1042" } else { "an expression of the file's language, e.g.  $n -eq 3" };
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut pop.draft.condition)
                            .font(egui::TextStyle::Monospace)
                            .hint_text(hint)
                            .desired_width(f32::INFINITY),
                    );
                    if pop.focus {
                        r.request_focus();
                        pop.focus = false;
                    }
                    let mut enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if let Some(e) = condition_error(&pop.draft.path, &pop.draft.condition) {
                        ui.label(RichText::new(format!("{e}")).small().color(pal.breakpoint));
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Pass count").small().color(pal.muted));
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut pop.draft.hit_condition)
                                .font(egui::TextStyle::Monospace)
                                .hint_text("5   >= 5   % 5")
                                .desired_width(110.0),
                        );
                        enter |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        let h = pop.draft.hit_condition.trim();
                        if !h.is_empty() && crate::dap::expr::HitCondition::parse(h).is_err() {
                            ui.label(RichText::new("invalid").small().color(pal.breakpoint));
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("Log message{suspend_note}")).small().color(pal.muted));
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut pop.draft.log_message)
                            .font(egui::TextStyle::Monospace)
                            .hint_text("Order {id} total={total}")
                            .desired_width(f32::INFINITY),
                    );
                    enter |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Remove").clicked() {
                            remove = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Done").clicked() || enter {
                                close = Some(true);
                            }
                            ui.label(RichText::new("Esc cancels").small().color(pal.muted));
                        });
                    });
                });
            });
        let rect = area.response.rect;
        let (esc, pressed_outside) = ctx.input(|i| {
            let outside = i.pointer.any_pressed()
                && i.time - pop.opened_at > 0.2
                && i.pointer.interact_pos().is_some_and(|p| !rect.contains(p));
            (i.key_pressed(Key::Escape), outside)
        });
        if esc {
            close = Some(false);
        } else if pressed_outside && close.is_none() {
            close = Some(true); // IntelliJ applies when the balloon loses focus
        }
        if remove {
            let id = pop.draft.id;
            self.bp_popup = None;
            self.dbg.remove_breakpoint(id);
        } else if let Some(apply) = close {
            let draft = self.bp_popup.take().unwrap().draft;
            if apply {
                self.dbg.update_breakpoint(&draft);
            }
        }
    }

}

/// Breakpoint conditions kernway evaluates itself (the JDWP debugger, Java
/// and Kotlin sources), so it can check them as they are typed. Every other
/// language's condition is its own syntax (`[[ $n -eq 3 ]]`, `$x -gt 5`,
/// Python…), evaluated by that language's debugger: not checked here.
pub(super) fn checked_by_kernway(path: &std::path::Path) -> bool {
    use crate::highlight::Lang;
    matches!(Lang::from_path(path), Lang::Java | Lang::Kotlin)
}

/// Why `condition` cannot be a breakpoint condition in `path`, if kernway can tell.
pub(super) fn condition_error(path: &std::path::Path, condition: &str) -> Option<String> {
    if condition.trim().is_empty() || !checked_by_kernway(path) {
        return None;
    }
    crate::dap::expr::parse(condition).err().map(|e| e.to_string())
}

