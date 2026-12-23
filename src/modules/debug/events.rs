//! Events tool window: what the probes captured (SQL with bound values, HTTP
//! in/out, Kafka…), newest at the bottom, like a network/DB console.
//!
//! * virtualised rows (tens of thousands of events stay smooth);
//! * filter by kind chips and free text (matches message, fields, caller);
//! * click a row → details (full SQL / URL, fields, thread) and a link to the
//!   **caller in your code**;
//! * `Probes…` opens `.kernway/project.json` (created with the built-in packs)
//!   to enable/disable packs or add your own points; changes apply on save
//!   to the running session.

use super::Debug;
#[allow(unused_imports)]
use crate::dap::session::{CHILD_PAGE, Command};
#[allow(unused_imports)]
use crate::highlight::Tok;
#[allow(unused_imports)]
use crate::{editor, dap::config::DebugConfig};
use crate::module::Host;
use crate::chrome::{self, Icon};
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};
use serde_json::Value as J;

#[derive(Default)]
pub(super) struct EventsView {
    filter: String,
    /// Kind filter; empty = all.
    kind: String,
    /// Selected event by `seq` (index since session start).
    selected: Option<u64>,
    follow: bool,
    /// With many agents: Claude Code's background work, picked instead of the probes' events.
    pub(super) work: super::agent_work::AgentWork,
}

fn kind_color(kind: &str) -> Color32 {
    match kind {
        "sql" => Color32::from_rgb(0x8E, 0x5C, 0xD9),
        "http-in" => Color32::from_rgb(0x2E, 0x9E, 0x5B),
        "http-out" => Color32::from_rgb(0x2F, 0x7F, 0xD8),
        "kafka" => Color32::from_rgb(0xD9, 0x7A, 0x2B),
        // SQL simulator: reads ran, writes are previews.
        "db-read" => Color32::from_rgb(0x3A, 0xA6, 0x6A),
        "db-write" | "db-tx" => Color32::from_rgb(0xE0, 0x8A, 0x2E),
        // Shell simulator: read-only commands ran, the others are previews.
        "cmd-run" => Color32::from_rgb(0x3A, 0xA6, 0x6A),
        "cmd-write" => Color32::from_rgb(0xE0, 0x8A, 0x2E),
        _ => Color32::from_rgb(0x88, 0x88, 0x88),
    }
}

fn service_color(name: &str) -> Color32 {
    crate::chrome::name_color(name)
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "sql" => "SQL",
        // Words, like the other badges (an arrow glyph would depend on the font).
        "http-in" => "HTTP IN",
        "http-out" => "HTTP OUT",
        "kafka" => "KAFKA",
        "db-read" => "READ",
        "db-write" => "WRITE*",
        "db-tx" => "TX*",
        "sim-skip" => "SKIP",
        "cmd-run" => "RAN",
        "cmd-write" => "WOULD*",
        other => other,
    }
}

fn matches(e: &J, kind: &str, needle: &str) -> bool {
    if !kind.is_empty() && e["kind"] != kind {
        return false;
    }
    if needle.is_empty() {
        return true;
    }
    let hay = format!("{} {} {} {}", e["message"], e["fields"], e["caller"]["name"], e["session"]).to_lowercase();
    hay.contains(needle)
}

impl Debug {
    pub(super) fn events_window(&mut self, host: &mut dyn Host, ui: &mut egui::Ui) {
        let pal = palette();
        let mut open_settings = false;
        let mut open_log = false;
        // ---- toolbar
        // The right group (count, Probes…, Log file, Clear) is laid out first, from the
        // right edge; the filters get the room left of it and wrap onto a second line
        // when the window is narrow (they ran under the right group: "Follow" was drawn over).
        // One row tall: the groups' layouts centre their rows vertically, and a
        // wrapping row is centred in the height it is given — given the whole
        // window, the filters sat in its middle, the list got no room under them,
        // and the panel grew past the window each frame, squeezing the editor
        // to a strip. A second line (narrow window) still goes below it.
        let bar_h = ui.spacing().interact_size.y + 4.0;
        let avail = ui.available_rect_before_wrap();
        let full = egui::Rect::from_min_size(avail.min, egui::vec2(avail.width(), bar_h));
        let agent_work = self.agent_work_shown();
        let right = ui
            .scope_builder(egui::UiBuilder::new().max_rect(full).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                // Agent work shown: the probes' tools have nothing to do.
                if agent_work {
                    return;
                }
                if chrome::icon_button(ui, Icon::Trash, "Clear", !self.dbg.events.is_empty()).clicked() {
                    self.dbg.events.clear();
                    self.ev.selected = None;
                }
                if ui.button("Log file").on_hover_text("Open this session's .jsonl log").clicked() {
                    open_log = true;
                }
                if ui.button("Probes…").on_hover_text("Choose what is captured (.kernway/project.json)").clicked() {
                    open_settings = true;
                }
                ui.label(RichText::new(format!("{} events", self.dbg.events.len())).small().color(pal.muted));
            })
            .response
            .rect;
        let left_room = egui::Rect::from_min_max(full.min, egui::pos2((right.left() - 12.0).max(full.left() + 120.0), full.bottom()));
        let left = ui
            .scope_builder(egui::UiBuilder::new().max_rect(left_room).layout(egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true)), |ui| {
                ui.add_space(4.0);
                ui.spacing_mut().item_spacing.x = 4.0;
                self.agent_work_picker(ui, host);
                if self.agent_work_shown() {
                    return;
                }
                for (k, l) in [("", "All"), ("sql", "SQL"), ("http-in", "HTTP in"), ("http-out", "HTTP out"), ("kafka", "Kafka"), ("db-read", "Reads"), ("db-write", "Writes"), ("cmd-run", "Commands"), ("cmd-write", "Would change")] {
                    if ui.selectable_label(self.ev.kind == k, l).clicked() {
                        self.ev.kind = k.to_string();
                    }
                }
                ui.add_space(8.0);
                ui.add(egui::TextEdit::singleline(&mut self.ev.filter).hint_text("Filter (table, URL, method…)").desired_width(220.0));
                ui.checkbox(&mut self.ev.follow, "Follow").on_hover_text("Keep the newest event in view");
            })
            .response
            .rect;
        // What comes next starts below the taller of the two groups.
        ui.advance_cursor_after_rect(left.union(right));
        ui.separator();
        if self.agent_work_shown() {
            self.agent_work_body(ui, host);
            return;
        }

        let needle = self.ev.filter.to_lowercase();
        let first_seq = self.dbg.events_total - self.dbg.events.len() as u64;
        let rows: Vec<usize> = self.dbg.events.iter().enumerate().filter(|(_, e)| matches(e, &self.ev.kind, &needle)).map(|(i, _)| i).collect();
        if rows.is_empty() {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.weak(if self.dbg.is_active() {
                    "No events yet — exercise the app (call an API, run a query). SQL, HTTP and Kafka are captured automatically.".to_string()
                } else {
                    format!("Start debugging ({}): SQL statements with their values, HTTP requests and Kafka messages appear here — no logging code needed.", super::keys::Act::Debug.keys())
                });
            });
        }
        let t0 = self.dbg.events.front().and_then(|e| e["ts"].as_u64()).unwrap_or(0);
        let multi = {
            let first = self.dbg.events.front().map(|e| e["session"].clone());
            self.dbg.events.iter().any(|e| Some(&e["session"]) != first.as_ref())
        };
        let detail_h = if self.ev.selected.is_some() { 120.0 } else { 0.0 };
        let mut goto: Option<(std::path::PathBuf, usize)> = None;
        let mut menu_goto: Option<(std::path::PathBuf, usize)> = None;
        let mut menu_kind: Option<String> = None;
        let row_h = 20.0;
        let mut area = egui::ScrollArea::vertical().id_salt("events").auto_shrink([false, false]).max_height((ui.available_height() - detail_h).max(0.0));
        if self.ev.follow {
            area = area.stick_to_bottom(true);
        }
        area.show_rows(ui, row_h, rows.len(), |ui, range| {
            for r in range {
                let i = rows[r];
                let e = &self.dbg.events[i];
                let seq = first_seq + i as u64;
                let kind = e["kind"].as_str().unwrap_or("");
                let sel = self.ev.selected == Some(seq);
                let resp = ui
                    .horizontal(|ui| {
                        ui.set_height(row_h);
                        let dt = e["ts"].as_u64().unwrap_or(t0).saturating_sub(t0);
                        ui.label(RichText::new(format!("+{:>3}.{:03}s", dt / 1000, dt % 1000)).monospace().small().color(pal.muted));
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(62.0, 16.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 4.0, kind_color(kind).gamma_multiply(0.18));
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, kind_label(kind), egui::FontId::proportional(10.5), kind_color(kind));
                        let msg: String = e["message"].as_str().unwrap_or("").replace(['\n', '\r'], " ").chars().take(400).collect();
                        let caller = e["caller"]["name"].as_str().map(|n| format!("{}:{}", n.rsplit('.').take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("."), e["caller"]["line"]));
                        // Service (session) column when several sessions produced events.
                        if multi {
                            let svc = e["session"].as_str().unwrap_or("");
                            let svc = svc.strip_prefix("Docker: ").or_else(|| svc.strip_prefix("Spring Boot: ")).unwrap_or(svc);
                            let (r, _) = ui.allocate_exact_size(egui::vec2(140.0, 16.0), egui::Sense::hover());
                            ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, svc, egui::FontId::proportional(12.0), service_color(svc));
                        }
                        // Message left-aligned, then fixed columns: caller, thread.
                        let (caller_w, thread_w) = (190.0, 150.0);
                        let msg_w = (ui.available_width() - caller_w - thread_w - 16.0).max(120.0);
                        let col = |ui: &mut egui::Ui, w: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
                            ui.allocate_ui_with_layout(egui::vec2(w, row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.set_width(w);
                                add(ui);
                            });
                        };
                        col(ui, msg_w, &mut |ui| {
                            ui.add(egui::Label::new(RichText::new(msg.clone()).monospace().size(12.0)).truncate());
                        });
                        col(ui, caller_w, &mut |ui| {
                            if let Some(c) = &caller {
                                ui.add(egui::Label::new(RichText::new(c).small().color(pal.accent)).truncate());
                            }
                        });
                        col(ui, thread_w, &mut |ui| {
                            ui.add(egui::Label::new(RichText::new(e["thread"].as_str().unwrap_or("")).small().color(pal.muted)).truncate());
                        });
                    })
                    .response;
                let resp = ui.interact(resp.rect, ui.scope_id().with(("ev", seq)), egui::Sense::click());
                if sel || resp.hovered() {
                    let fill = if sel { pal.accent.gamma_multiply(0.15) } else { ui.visuals().widgets.hovered.weak_bg_fill };
                    ui.painter().rect_filled(resp.rect, 2.0, fill);
                }
                if resp.clicked() {
                    self.ev.selected = if sel { None } else { Some(seq) };
                }
                resp.context_menu(|ui| {
                    if crate::icons::menu_item(ui, crate::icons::Glyph::Copy, "Copy Message", true).clicked() {
                        ui.ctx().copy_text(e["message"].as_str().unwrap_or("").to_string());
                        ui.close();
                    }
                    if let Some(sql) = e["fields"]["sql"].as_str()
                        && crate::module::menu_items::text_row(ui, "Copy SQL", true).clicked()
                    {
                        ui.ctx().copy_text(sql.to_string());
                        ui.close();
                    }
                    if crate::module::menu_items::text_row(ui, "Copy as JSON", true).clicked() {
                        ui.ctx().copy_text(serde_json::to_string_pretty(e).unwrap_or_default());
                        ui.close();
                    }
                    ui.separator();
                    let caller = (e["caller"]["path"].as_str(), e["caller"]["line"].as_i64());
                    if ui.add_enabled(caller.0.is_some(), egui::Button::new("Go to Caller")).clicked() {
                        if let (Some(p), Some(l)) = caller {
                            menu_goto = Some((p.into(), l.max(1) as usize - 1));
                        }
                        ui.close();
                    }
                    if crate::module::menu_items::text_row(ui, &format!("Show Only {}", kind_label(kind)), true).clicked() {
                        menu_kind = Some(kind.to_string());
                        ui.close();
                    }
                });
                if resp.double_clicked()
                    && let (Some(p), Some(l)) = (e["caller"]["path"].as_str(), e["caller"]["line"].as_i64())
                {
                    goto = Some((p.into(), l.max(1) as usize - 1));
                }
            }
        });
        // ---- details of the selected event
        if let Some(seq) = self.ev.selected
            && let Some(e) = seq.checked_sub(first_seq).and_then(|i| self.dbg.events.get(i as usize)).cloned()
        {
            ui.separator();
            egui::ScrollArea::vertical().id_salt("event-detail").max_height(detail_h - 8.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(kind_label(e["kind"].as_str().unwrap_or(""))).strong().color(kind_color(e["kind"].as_str().unwrap_or(""))));
                    ui.label(RichText::new(e["probe"].as_str().unwrap_or("")).small().color(pal.muted));
                    ui.label(RichText::new(format!("thread {}", e["thread"].as_str().unwrap_or(""))).small().color(pal.muted));
                    if let (Some(n), Some(p), Some(l)) = (e["caller"]["name"].as_str(), e["caller"]["path"].as_str(), e["caller"]["line"].as_i64())
                        && ui.link(format!("called from {n}:{l}")).clicked()
                    {
                        goto = Some((p.into(), l.max(1) as usize - 1));
                    }
                });
                ui.add(egui::Label::new(RichText::new(e["message"].as_str().unwrap_or("")).monospace()).selectable(true).wrap());
                for (k, v) in e["fields"].as_object().into_iter().flatten() {
                    ui.label(RichText::new(format!("{k}: {}", v.as_str().unwrap_or(""))).monospace().small().color(pal.muted));
                }
            });
        }
        if let Some(k) = menu_kind {
            self.ev.kind = k;
        }
        let goto = goto.or(menu_goto);
        if let Some((p, l)) = goto {
            host.open_file_at(&p, l);
        }
        if open_settings {
            self.open_probe_settings(host);
        }
        if open_log {
            match self.dbg.event_log_path() {
                Some(p) => {
                    if let Some(t) = host.open_file(&p) {
                        host.focus_tab(t);
                    }
                }
                None => host.set_status("No log yet: open a folder and start debugging"),
            }
        }
    }

    /// Open `.kernway/project.json`, writing the defaults (all built-in probe
    /// packs, documented) the first time.
    pub(super) fn open_probe_settings(&mut self, host: &mut dyn Host) {
        let Some(root) = host.project_root() else {
            host.set_status("Open a project folder first");
            return;
        };
        let pd = crate::workspace::ProjectDir::new(&root);
        if pd.get_key(crate::workspace::PROJECT, "probes").is_none()
            && let Err(e) = pd.set_key(crate::workspace::PROJECT, "probes", crate::probes::builtin_packs())
        {
            host.set_status(&(format!("Cannot write .kernway/project.json: {e}")));
            return;
        }
        if let Some(t) = host.open_file(&pd.file(crate::workspace::PROJECT)) {
            host.focus_tab(t);
        }
        host.set_status("Edit the probe packs and save (⌘S): the running session picks them up");
    }

    /// After saving `.kernway/project.json`, apply probe changes live.
    pub(super) fn settings_saved(&mut self, host: &mut dyn Host, path: &std::path::Path) {
        let Some(root) = host.project_root() else { return };
        let pd = crate::workspace::ProjectDir::new(&root);
        if path != pd.file(crate::workspace::PROJECT) {
            return;
        }
        match pd.get_key(crate::workspace::PROJECT, "probes") {
            Some(p) if p.is_array() => {
                let n = crate::probes::flatten(&p).len();
                let _ = self.dbg.set_probe_packs(p);
                host.set_status(&(format!("Probes updated: {n} points active")));
            }
            Some(_) => host.set_status("project.json: \"probes\" must be an array"),
            None => {}
        }
    }
}
