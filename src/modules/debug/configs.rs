//! Run/Debug Configurations (IntelliJ's layout): the tree of configurations,
//! Form | JSON, Cancel / Apply / OK.

use super::Debug;
#[allow(unused_imports)]
use crate::dap::session::{CHILD_PAGE, Command};
#[allow(unused_imports)]
use crate::highlight::Tok;
#[allow(unused_imports)]
use crate::{editor, dap::config::DebugConfig};
use super::controller::Debugger;
use crate::chrome::{self, Icon};
use super::controller::{self as dbgr};
use crate::module::Host;
use crate::theme::palette;
use eframe::egui::{self, RichText};

/// State of the Run/Debug Configurations dialog. The selected configuration's
/// JSON (`DebugConfig::raw`) is the single source of truth: the Form tab edits
/// it field by field (live), the JSON tab edits / pastes it as text.
#[derive(Default)]
pub(super) struct ConfigEditor {
    pub(super) open: bool,
    pub(super) selected: usize,
    /// JSON tab text (regenerated from the config when switching to it).
    pub(super) text: String,
    pub(super) error: String,
    pub(super) loaded_for: Option<usize>,
    pub(super) json_mode: bool,
    /// Form tab: text being edited per field key, and per-field errors.
    pub(super) field_text: std::collections::HashMap<String, String>,
    pub(super) field_err: std::collections::HashMap<String, String>,
    /// Working copy edited by the dialog; committed on OK / Apply (IntelliJ
    /// semantics: Cancel throws edits away). `None` while closed.
    pub(super) draft: Option<Vec<crate::dap::config::DebugConfig>>,
    /// The draft differs from what is applied (enables Apply).
    pub(super) changed: bool,
}

impl Debug {
    /// "Run/Debug Configurations" — every language, VS Code launch.json compatible.
    /// Run/Debug Configurations (IntelliJ layout): grouped tree on the left,
    /// Form | JSON editor on the right, Cancel / Apply / OK in the footer.
    pub(super) fn config_window(&mut self, host: &mut dyn Host, ctx: &egui::Context) {
        use crate::dap::config::{DebugConfig, Origin};
        use crate::dap::providers;
        use crate::dialog::{self, Role};
        if !self.cfg_edit.open {
            return;
        }
        let ws = host.project_root();
        let file = super::current_file(host);
        let cx = crate::dap::config::VarContext { workspace: ws.clone(), file };
        let ed = &mut self.cfg_edit;
        let mut draft = ed.draft.take().unwrap_or_else(|| {
            ed.changed = false;
            ed.json_mode = false;
            ed.loaded_for = None;
            self.dbg.configs.clone()
        });
        if ed.selected >= draft.len() {
            ed.selected = draft.len().saturating_sub(1);
            ed.loaded_for = None;
        }
        if ed.loaded_for != Some(ed.selected) {
            ed.text = draft.get(ed.selected).map(dbgr::config_json).unwrap_or_default();
            ed.error.clear();
            ed.field_text.clear();
            ed.field_err.clear();
            ed.loaded_for = Some(ed.selected);
        }
        let issues_of = |c: &DebugConfig| -> Vec<crate::dap::form::Issue> {
            match providers::provider_for(c) {
                Some(p) => {
                    let mut v = crate::dap::form::check_required(&p.form(&c.raw, &cx), &c.raw);
                    v.extend(p.check(&c.raw, &cx));
                    v
                }
                None => vec![crate::dap::form::Issue::error("", "Unknown type — add \"kernway.adapter\": {\"command\": \"…\"} to use any DAP adapter")],
            }
        };
        let issues = draft.get(ed.selected).map(issues_of).unwrap_or_default();
        let has_errors = issues.iter().any(|i| i.error) || !ed.field_err.is_empty();
        let pal = palette();
        let mut debug_now = false;
        let mut changed = false;
        let can_debug = !draft.is_empty() && !has_errors;

        let outcome = dialog::show(
            ctx,
            "run-debug-configurations",
            "Run/Debug Configurations",
            dialog::Size::Large,
            &[("Cancel", Role::Normal), ("Apply", Role::Normal), ("OK", Role::Primary)],
            &[true, ed.changed, true],
            |ui| {
                let can = can_debug;
                let tip = if has_errors { "Fix the fields marked in red first" } else { "Apply and start debugging" };
                if dialog::button(ui, "Debug", Role::Normal, can).on_hover_text(tip).on_disabled_hover_text(tip).clicked() {
                    debug_now = true;
                }
            },
            |ui| {
                ui.horizontal_top(|ui| {
                    // ------------------------------------------------ left: toolbar + grouped tree
                    ui.vertical(|ui| {
                        ui.set_width(250.0);
                        ui.horizontal(|ui| {
                            let add = chrome::icon_button(ui, Icon::Plus, "Add New Configuration", true);
                            egui::Popup::menu(&add).show(|ui| {
                                ui.set_min_width(220.0);
                                ui.label(RichText::new("Add New Configuration").small().color(pal.muted));
                                for p in providers::registry() {
                                    let ts = p.templates(&cx);
                                    if ts.is_empty() {
                                        continue;
                                    }
                                    chrome::submenu_row(ui, chrome::Lead::Gap, p.display_name(), |ui| {
                                        for t in ts {
                                            if crate::menu_items::text_item(ui, t["name"].as_str().unwrap_or("Configuration"), true) {
                                                let mut t = t.clone();
                                                let base = t["name"].as_str().unwrap_or("Configuration").to_string();
                                                t["name"] = serde_json::json!(unique_name(&draft, &base));
                                                let origin = match &ws {
                                                    Some(w) => Origin::Kernway(w.join(".kernway/launch.json")),
                                                    None => Origin::Builtin,
                                                };
                                                draft.push(DebugConfig::new(t, origin));
                                                ed.selected = draft.len() - 1;
                                                ed.loaded_for = None;
                                                ed.json_mode = false;
                                                changed = true;
                                            }
                                        }
                                    });
                                }
                            });
                            if chrome::icon_button(ui, Icon::Trash, "Remove Configuration", !draft.is_empty()).clicked() {
                                draft.remove(ed.selected);
                                ed.loaded_for = None;
                                changed = true;
                            }
                            if chrome::icon_button(ui, Icon::Copy, "Copy Configuration", !draft.is_empty()).clicked() {
                                let mut c = draft[ed.selected].clone();
                                let base = format!("{} (copy)", c.name());
                                c.raw["name"] = serde_json::json!(unique_name(&draft, &base));
                                draft.insert(ed.selected + 1, c);
                                ed.selected += 1;
                                ed.loaded_for = None;
                                changed = true;
                            }
                        });
                        ui.separator();
                        // Group like IntelliJ's tree: type → configurations (alphabetical types).
                        let mut groups: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
                        for (i, c) in draft.iter().enumerate() {
                            let g = providers::provider_for(c).map(|p| p.group(&c.raw)).unwrap_or_else(|| "Other".into());
                            groups.entry(g).or_default().push(i);
                        }
                        egui::ScrollArea::vertical().id_salt("cfg-tree").auto_shrink([false, false]).show(ui, |ui| {
                            if draft.is_empty() {
                                ui.weak("No configurations.\nClick + to add one.");
                            }
                            for (g, items) in &groups {
                                ui.add_space(2.0);
                                ui.label(RichText::new(g).small().strong().color(pal.muted));
                                for &i in items {
                                    let bad = issues_of(&draft[i]).iter().any(|x| x.error);
                                    ui.horizontal(|ui| {
                                        ui.add_space(10.0);
                                        let mut t = RichText::new(draft[i].name());
                                        if bad {
                                            t = t.color(pal.danger);
                                        }
                                        let r = ui.selectable_label(i == ed.selected, t);
                                        let r = if bad { r.on_hover_text("Has problems — fields marked in red") } else { r };
                                        if r.clicked() && i != ed.selected {
                                            // Leaving the JSON tab: keep text only if it parses.
                                            if ed.json_mode && apply_json(ed, &mut draft).is_err() {
                                                return;
                                            }
                                            ed.selected = i;
                                            ed.loaded_for = None;
                                        }
                                    });
                                }
                            }
                        });
                    });
                    ui.separator();
                    // ------------------------------------------------ right: editor
                    ui.vertical(|ui| {
                        // Long text (an adapter's path, a problem) wraps or is cut
                        // inside this column instead of widening the dialog.
                        ui.set_max_width(ui.available_width());
                        let Some(cfg) = draft.get(ed.selected).cloned() else {
                            ui.add_space(40.0);
                            ui.vertical_centered(|ui| ui.weak("Select a configuration, or add one with +"));
                            return;
                        };
                        let provider = providers::provider_for(&cfg);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(provider.map(|p| p.group(&cfg.raw)).unwrap_or_else(|| "Unknown".into())).strong().size(15.0));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let mut project = matches!(cfg.origin, Origin::Kernway(_));
                                let tip = match (&cfg.origin, &ws) {
                                    (_, None) => "Open a folder to store configurations in the project".to_string(),
                                    (Origin::VsCode(p), _) => format!("Read from {} — check to keep a copy in .kernway/launch.json", p.display()),
                                    _ => "Saved in .kernway/launch.json (share it via Git). Unchecked: kept for this session only".to_string(),
                                };
                                if ui.add_enabled(ws.is_some(), egui::Checkbox::new(&mut project, "Store as project file")).on_hover_text(&tip).on_disabled_hover_text(&tip).changed()
                                    && let Some(w) = &ws
                                {
                                    draft[ed.selected].origin = if project { Origin::Kernway(w.join(".kernway/launch.json")) } else { Origin::Builtin };
                                    changed = true;
                                }
                            });
                        });
                        // The adapter that will run: one line, cut with "…" (a full
                        // path can be longer than the dialog), whole on hover.
                        if let Some(p) = provider
                            && let Ok(spec) = p.adapter(&cfg)
                        {
                            let d = spec.describe();
                            ui.add(egui::Label::new(RichText::new(&d).small().color(pal.muted)).truncate()).on_hover_text(&d);
                        }
                        // Problems that are not about one field.
                        for i in issues.iter().filter(|i| i.key.is_empty() || ed.json_mode) {
                            let col = if i.error { pal.danger } else { pal.attention };
                            chrome::icon_label(ui, if i.error { Icon::Error } else { Icon::Warning }, col, RichText::new(&i.message).color(col));
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            if ui.selectable_label(!ed.json_mode, "  Form  ").clicked() && ed.json_mode && apply_json(ed, &mut draft).is_ok() {
                                ed.json_mode = false;
                                changed = true;
                            }
                            if ui.selectable_label(ed.json_mode, "  JSON  ").on_hover_text("Edit as text, or paste a configuration / a whole launch.json").clicked() && !ed.json_mode {
                                ed.text = dbgr::config_json(&draft[ed.selected]);
                                ed.error.clear();
                                ed.json_mode = true;
                            }
                        });
                        ui.separator();
                        if ed.json_mode {
                            let r = egui::ScrollArea::vertical().id_salt("cfg-json").auto_shrink([false, false]).max_height(ui.available_height() - 40.0).show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut ed.text)
                                        .code_editor()
                                        .hint_text("Paste a configuration, or a whole launch.json (all its configurations are imported)")
                                        .desired_rows(18)
                                        .desired_width(f32::INFINITY),
                                )
                            });
                            if r.inner.changed() {
                                changed = true;
                            }
                            if !ed.error.is_empty() {
                                ui.label(RichText::new(&ed.error).color(pal.danger));
                            }
                            ui.label(RichText::new("${workspaceFolder}, ${file}, ${env:NAME} are substituted · same format as VS Code launch.json").small().color(pal.muted));
                            return;
                        }
                        let fields = match provider {
                            Some(p) => p.form(&cfg.raw, &cx),
                            None => crate::dap::form::generic_form(&cfg.raw),
                        };
                        egui::ScrollArea::vertical().id_salt("cfg-form").auto_shrink([false, false]).show(ui, |ui| {
                            egui::Grid::new("cfg-grid").num_columns(2).min_col_width(140.0).spacing([12.0, 10.0]).show(ui, |ui| {
                                for f in &fields {
                                    let issue = issues.iter().find(|i| i.key == f.key);
                                    let raw_now = draft[ed.selected].raw.clone();
                                    let suggest = || provider.map(|p| p.suggest(&f.key, &raw_now, &cx)).unwrap_or_default();
                                    if form_field(ui, f, &mut draft[ed.selected].raw, &mut ed.field_text, &mut ed.field_err, issue, &suggest) {
                                        changed = true;
                                    }
                                    ui.end_row();
                                }
                            });
                            // What will actually run — so users can trust (or copy) it.
                            if let Some(p) = provider {
                                let resolved = p.complete_args(crate::dap::config::substitute(&draft[ed.selected].raw, &cx), &cx);
                                if let Some(cmd) = resolved["command"].as_str() {
                                    ui.add_space(12.0);
                                    ui.label(RichText::new("Command line").small().color(pal.muted));
                                    let env: Vec<String> = resolved["env"]
                                        .as_object()
                                        .map(|o| o.iter().filter(|(k, _)| *k != "AS_JAVA").map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or(""))).collect())
                                        .unwrap_or_default();
                                    let shown = if env.is_empty() { cmd.to_string() } else { format!("{} {cmd}", env.join(" ")) };
                                    egui::Frame::new().fill(pal.panel).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
                                        ui.add(egui::Label::new(RichText::new(shown).monospace().small()).wrap().selectable(true));
                                    });
                                }
                            }
                        });
                    });
                });
            },
        );
        if changed {
            ed.changed = true;
        }
        // ---- footer actions
        let mut status = String::new();
        let commit = |ed: &mut ConfigEditor, draft: &mut Vec<DebugConfig>, dbg: &mut Debugger, status: &mut String| -> bool {
            if ed.json_mode && apply_json(ed, draft).is_err() {
                return false;
            }
            dbg.configs = draft.clone();
            dbg.selected = ed.selected.min(dbg.configs.len().saturating_sub(1));
            ed.changed = false;
            if let Some(w) = &ws {
                match super::controller::save_kernway(w, &dbg.configs) {
                    Ok(()) => *status = "Run/Debug configurations saved".into(),
                    Err(e) => *status = format!("Could not save .kernway/launch.json: {e}"),
                }
            }
            true
        };
        let mut close = false;
        match outcome {
            dialog::Outcome::Clicked(0) | dialog::Outcome::Closed => close = true,
            dialog::Outcome::Clicked(1) => {
                commit(ed, &mut draft, &mut self.dbg, &mut status);
            }
            dialog::Outcome::Clicked(_) => close = commit(ed, &mut draft, &mut self.dbg, &mut status),
            dialog::Outcome::None => {}
        }
        if debug_now && commit(ed, &mut draft, &mut self.dbg, &mut status) {
            close = true;
        }
        if !status.is_empty() {
            host.set_status(&status);
        }
        if close {
            ed.open = false;
            ed.draft = None;
        } else {
            ed.draft = Some(draft);
        }
        if debug_now && close {
            let i = self.dbg.selected;
            self.start_debug(host, i);
        }
    }

}

fn unique_name(list: &[crate::dap::config::DebugConfig], base: &str) -> String {
    let taken = |n: &str| list.iter().any(|c| c.name() == n);
    if !taken(base) {
        return base.to_string();
    }
    (2..).map(|i| format!("{base} ({i})")).find(|n| !taken(n)).unwrap()
}

/// JSON tab → draft: the text replaces the selected configuration; a pasted
/// launch.json (several configurations) adds the others after it.
fn apply_json(ed: &mut ConfigEditor, draft: &mut Vec<crate::dap::config::DebugConfig>) -> Result<(), ()> {
    let list = match crate::dap::form::parse_pasted(&ed.text) {
        Ok(l) => l,
        Err(e) => {
            ed.error = e;
            return Err(());
        }
    };
    let origin = draft[ed.selected].origin.clone();
    let mut it = list.into_iter();
    if let Some(first) = it.next() {
        draft[ed.selected].raw = first;
    }
    let mut n = 0;
    for c in it {
        n += 1;
        draft.insert(ed.selected + n, crate::dap::config::DebugConfig::new(c, origin.clone()));
    }
    ed.text = dbgr::config_json(&draft[ed.selected]);
    ed.error = if n > 0 { format!("Imported {} configurations", n + 1) } else { String::new() };
    ed.field_text.clear();
    ed.field_err.clear();
    Ok(())
}

/// One row of the Form tab: label and the right widget, a red frame and
/// message when the field has a problem, a ▾ menu with detected values.
/// Edits are written into the configuration JSON immediately; returns `true`
/// when something changed.
fn form_field(
    ui: &mut egui::Ui,
    f: &crate::dap::form::Field,
    raw: &mut serde_json::Value,
    texts: &mut std::collections::HashMap<String, String>,
    errs: &mut std::collections::HashMap<String, String>,
    issue: Option<&crate::dap::form::Issue>,
    suggest: &dyn Fn() -> Vec<crate::dap::form::Suggestion>,
) -> bool {
    use crate::dap::form::Kind;
    let pal = palette();
    let label = if f.required { format!("{} *", f.label) } else { f.label.clone() };
    let l = ui.label(label);
    if !f.help.is_empty() {
        l.on_hover_text(&f.help);
    }
    let text = texts.entry(f.key.clone()).or_insert_with(|| f.get(raw));
    let mut changed = false;
    let width = (ui.available_width() - 70.0).clamp(240.0, 560.0);
    let problem = errs.get(&f.key).cloned().map(|m| (m, true)).or_else(|| issue.map(|i| (i.message.clone(), i.error)));
    ui.vertical(|ui| {
        let resp = match &f.kind {
            Kind::Choice(opts) => {
                let cur = f.get(raw);
                let shown = opts.iter().find(|(v, _)| *v == cur).map(|(_, l)| *l).unwrap_or(cur.as_str()).to_string();
                egui::ComboBox::from_id_salt(("cfg", &f.key))
                    .selected_text(shown)
                    .width(width)
                    .show_ui(ui, |ui| {
                        for (v, l) in opts {
                            if ui.selectable_label(cur == *v, *l).clicked() && cur != *v {
                                *text = v.to_string();
                                changed = true;
                            }
                        }
                    })
                    .response
            }
            Kind::Env | Kind::List => {
                let r = ui.add(egui::TextEdit::multiline(text).hint_text(&f.hint).desired_rows(2).desired_width(width).font(egui::TextStyle::Monospace));
                changed |= r.changed();
                r
            }
            Kind::Dir | Kind::File => {
                ui.horizontal(|ui| {
                    let r = ui.add(egui::TextEdit::singleline(text).hint_text(&f.hint).desired_width(width - 64.0));
                    changed |= r.changed();
                    // Detected installations (computed only when the menu opens).
                    let menu = ui.add(egui::Button::new(chrome::atom(Icon::ChevronDown, None, 11.0)).min_size(egui::vec2(26.0, 0.0)));
                    menu.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Detected on this machine"));
                    let menu = menu.on_hover_text("Detected on this machine");
                    egui::Popup::menu(&menu).show(|ui| {
                        let list = suggest();
                        if list.is_empty() {
                            ui.weak("Nothing detected — use … to browse");
                        }
                        if matches!(f.key.as_str(), "javaHome" | "mavenHome") && crate::menu_items::text_item(ui, "Default (leave empty)", true) {
                            text.clear();
                            changed = true;
                        }
                        for s in list {
                            if crate::menu_items::text_item(ui, &s.label, true) {
                                *text = s.value;
                                changed = true;
                            }
                        }
                    });
                    let browse = if f.kind == Kind::Dir { "Choose folder" } else { "Choose file" };
                    if ui.add(egui::Button::new("…").min_size(egui::vec2(26.0, 0.0))).on_hover_text(browse).clicked() {
                        let picked = if f.kind == Kind::Dir { rfd::FileDialog::new().pick_folder() } else { rfd::FileDialog::new().pick_file() };
                        if let Some(p) = picked {
                            *text = p.display().to_string();
                            changed = true;
                        }
                    }
                    r
                })
                .inner
            }
            Kind::Text | Kind::Number => {
                let w = if f.kind == Kind::Number { 120.0 } else { width };
                let r = ui.add(egui::TextEdit::singleline(text).hint_text(&f.hint).desired_width(w));
                changed |= r.changed();
                r
            }
        };
        if let Some((msg, is_err)) = &problem {
            let col = if *is_err { pal.danger } else { pal.attention };
            ui.painter().rect_stroke(resp.rect.expand(1.5), 4.0, egui::Stroke::new(1.5, col), egui::StrokeKind::Outside);
            ui.label(RichText::new(msg).small().color(col));
        }
    });
    if changed {
        let value = texts[&f.key].clone();
        match f.set(raw, &value) {
            Ok(()) => {
                errs.remove(&f.key);
                if matches!(f.kind, Kind::Choice(_)) {
                    // The form's shape may change (server type, build tool): reload buffers.
                    texts.clear();
                }
            }
            Err(e) => {
                errs.insert(f.key.clone(), e);
            }
        }
    }
    changed
}

