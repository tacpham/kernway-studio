//! Watches: expressions the person (or an agent) keeps an eye on while
//! debugging — `lines.size()`, `total * 2`, `customer.name` — shown at the top
//! of the Variables panel, as in IntelliJ.
//!
//! Each one is evaluated again in the selected frame every time the program
//! stops (and when another frame is selected), with the same evaluator as the
//! console (`Debugger::evaluate`), so it can call methods. An object result
//! expands like any variable. The list is kept per project.

use super::Debug;
use super::controller::State as DbgState;
use crate::dap::session::VarNode;
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{Value as J, json};

/// One watched expression and its latest value.
#[derive(Default)]
pub(super) struct Watch {
    pub expr: String,
    /// Evaluation in flight (request id).
    pending: Option<u64>,
    /// Its value in the current stop and frame, or why it cannot be evaluated.
    value: Option<Result<VarNode, String>>,
}

#[derive(Default)]
pub(super) struct Watches {
    pub list: Vec<Watch>,
    /// The "New Watch" field, while it is open.
    input: Option<String>,
    /// (stops, frame) the values belong to: a new stop or frame evaluates again.
    at: Option<(u64, usize)>,
}

/// Tree ids for the watches' values, apart from the debugger's own (their
/// children load and expand like any variable's).
const WATCH_NODE: u64 = 1 << 60;

impl Debug {
    /// Every frame: evaluate the watches again after a stop or a frame change,
    /// and take the answers that arrived.
    pub(super) fn watches_poll(&mut self) {
        let w = &mut self.watches;
        if self.dbg.state != DbgState::Paused {
            if w.at.take().is_some() {
                for x in &mut w.list {
                    x.pending = None;
                    x.value = None;
                }
            }
            return;
        }
        let here = (self.dbg.stops, self.dbg.frame);
        if w.at != Some(here) {
            w.at = Some(here);
            for x in &mut w.list {
                x.value = None;
                x.pending = self.dbg.evaluate(&x.expr, Some(self.dbg.frame), "watch");
            }
        }
        for x in &mut w.list {
            if let Some(id) = x.pending
                && let Some(r) = self.dbg.take_result(id)
            {
                x.pending = None;
                x.value = Some(match r["error"].as_str() {
                    Some(e) => Err(e.to_string()),
                    None => Ok(VarNode {
                        name: x.expr.clone(),
                        value: r["value"].as_str().unwrap_or("").to_string(),
                        type_name: r["type"].as_str().unwrap_or("").to_string(),
                        var_ref: r["variablesReference"].as_i64().unwrap_or(0),
                        indexed: r["indexed"].as_i64(),
                    }),
                });
            }
        }
    }

    /// Add a watch (evaluated at once when paused). False: it is there already.
    pub(super) fn watch_add(&mut self, expr: &str) -> bool {
        let expr = expr.trim();
        if expr.is_empty() || self.watches.list.iter().any(|w| w.expr == expr) {
            return false;
        }
        let mut w = Watch { expr: expr.to_string(), ..Default::default() };
        if self.dbg.state == DbgState::Paused {
            w.pending = self.dbg.evaluate(expr, Some(self.dbg.frame), "watch");
        }
        self.watches.list.push(w);
        true
    }

    pub(super) fn watch_remove(&mut self, expr: &str) -> bool {
        let n = self.watches.list.len();
        self.watches.list.retain(|w| w.expr != expr.trim());
        n != self.watches.list.len()
    }

    /// The watches with their values (agents: debug_watches).
    pub(super) fn watches_json(&self) -> J {
        json!(self.watches.list.iter().map(|w| match &w.value {
            Some(Ok(v)) => json!({ "expression": w.expr, "value": v.value, "type": v.type_name, "variablesReference": v.var_ref }),
            Some(Err(e)) => json!({ "expression": w.expr, "error": e }),
            None if w.pending.is_some() => json!({ "expression": w.expr, "evaluating": true }),
            None => json!({ "expression": w.expr, "value": null, "note": "evaluated when the program is paused" }),
        }).collect::<Vec<_>>())
    }

    /// The "+" beside the Variables title: opens the New Watch field.
    pub(super) fn watches_add_button(&mut self, ui: &mut egui::Ui) {
        let r = crate::chrome::icon_button(ui, crate::chrome::Icon::Plus, "New Watch — an expression evaluated at every stop", true);
        if r.clicked() {
            self.watches.input = Some(String::new());
        }
    }

    /// The watches, above the variables: the New Watch field, then each one
    /// (expandable like a variable, × removes it).
    pub(super) fn watches_ui(&mut self, ui: &mut egui::Ui, requests: &mut Vec<super::window::ExpandReq>) {
        let pal = palette();
        if let Some(text) = &mut self.watches.input {
            let r = ui.add(egui::TextEdit::singleline(text).hint_text("Expression to watch — Enter adds, Esc cancels").desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
            if !r.has_focus() && !r.lost_focus() {
                r.request_focus();
            }
            let (enter, esc) = ui.input(|i| (i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
            if r.lost_focus() || esc {
                let expr = std::mem::take(text);
                self.watches.input = None;
                if enter && !esc {
                    self.watch_add(&expr);
                }
            }
        }
        let mut remove = None;
        let n = self.watches.list.len();
        for i in 0..n {
            let w = &self.watches.list[i];
            let top = ui.cursor().top();
            // The row as a variable's: same indent and height as those below it.
            match &w.value {
                Some(Ok(v)) => {
                    let v = v.clone();
                    super::window::var_ui(ui, WATCH_NODE + i as u64, &v, &mut self.dbg.vars, requests);
                }
                Some(Err(e)) => {
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        ui.label(RichText::new(format!("{} = ", w.expr)).monospace());
                        ui.label(RichText::new(e).monospace().color(pal.danger));
                    });
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        ui.label(RichText::new(&w.expr).monospace());
                        let why = if w.pending.is_some() { "evaluating…" } else { "evaluated when the program is paused" };
                        ui.label(RichText::new(why).small().color(pal.muted));
                    });
                }
            }
            // × at the row's right end, centred on its first line.
            let line = ui.text_style_height(&egui::TextStyle::Monospace).max(16.0);
            // Clear of the scroll bar, which floats over the right edge.
            let at = egui::Rect::from_center_size(egui::pos2(ui.max_rect().right() - 24.0, top + line / 2.0 + 2.0), egui::vec2(16.0, 16.0));
            let r = ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| crate::chrome::icon_button_sized(ui, crate::chrome::Icon::Close, "Remove the watch", true, false, 16.0)).inner;
            if r.clicked() {
                remove = Some(w.expr.clone());
            }
        }
        if let Some(e) = remove {
            self.watch_remove(&e);
        }
    }
}
