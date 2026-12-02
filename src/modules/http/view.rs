//! What the HTTP module draws in the editor area: the toolbar above a `.http`
//! file (and the request form), the form itself, and the response docked
//! under the tab a request was sent from (Body, Headers, Checks, Load test).

use super::{Http, Mode, Pane};
use crate::chrome::{self, Icon};
use crate::http::{self, load::Summary};
use crate::module::{Host, TabId};
use crate::theme::palette;
use eframe::egui::{self, Color32, RichText};
use std::path::{Path, PathBuf};

impl Http {
    /// The request of a `.http` tab under the caret: the `###` block it is in.
    fn request_at_caret(&self, tab: TabId, host: &dyn Host) -> Option<usize> {
        let text = host.tab_text(tab)?;
        let caret = host.tab_caret(tab)?.0;
        let block_start = text.lines().take(caret + 1).enumerate().filter(|(_, l)| l.starts_with("###")).map(|(i, _)| i).last().unwrap_or(0);
        let next = text.lines().enumerate().skip(caret + 1).find(|(_, l)| l.starts_with("###")).map(|(i, _)| i).unwrap_or(usize::MAX);
        let reqs = &self.parsed.requests;
        // requests' lines are 1-based
        reqs.iter().position(|r| r.line > block_start && r.line <= next).or_else(|| reqs.iter().rposition(|r| r.line <= caret + 1)).or(if reqs.is_empty() { None } else { Some(0) })
    }

    /// Toolbar above a `.http` file's editor: environment, Send, Load test.
    pub(super) fn file_toolbar(&mut self, tab: TabId, path: &Path, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.mode = Mode::File;
        self.load_file(Some(path.to_path_buf()), host);
        if let Some(n) = self.request_at_caret(tab, host) {
            self.selected = n;
        }
        let title = self.parsed.requests.get(self.selected).map(|r| r.title());
        self.toolbar(ui, title, host);
    }

    /// The request form tab: fields, then the response under them.
    pub(super) fn form_tab(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        self.mode = Mode::Manual;
        self.toolbar(ui, None, host);
        ui.separator();
        // The form's responses are kept under an empty path.
        self.results_pane(ui, PathBuf::new(), host);
        egui::ScrollArea::vertical().id_salt("http-form").auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(4.0);
            self.manual_form(ui, host);
        });
    }

    fn env_picker(&mut self, ui: &mut egui::Ui, host: &dyn Host) {
        let envs = self.envs(host).names();
        let env_label = if self.env.is_empty() { "No environment".to_string() } else { self.env.clone() };
        egui::ComboBox::from_id_salt("http-env").selected_text(env_label).width(ui.available_width().min(240.0)).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.env, String::new(), "No environment");
            for e in envs {
                ui.selectable_value(&mut self.env, e.clone(), e);
            }
        })
        .response
        .on_hover_text("http-client.env.json (+ http-client.private.env.json) next to the file or in the project root");
    }

    /// Environment, Send, Load test, captured values; ⌘/Ctrl+Enter sends.
    fn toolbar(&mut self, ui: &mut egui::Ui, request: Option<String>, host: &mut dyn Host) {
        let pal = palette();
        let mut run_now = false;
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            let busy = self.busy();
            let label = match &request {
                Some(t) => format!("Send  {t}"),
                None => "Send".into(),
            };
            if ui.add_enabled(!busy, egui::Button::image_and_text(crate::icons::image(crate::icons::Glyph::Run, pal.ok, 14.0), label)).on_hover_text("Send the request under the caret (Ctrl/Cmd+Enter)").clicked() {
                run_now = true;
            }
            let loading = self.load.as_ref().is_some_and(|l| l.running());
            if ui.add_enabled(!loading, egui::Button::new("Load test…")).on_hover_text("Run the request with many virtual users").clicked() {
                self.pane = Pane::Load;
                self.sent_from = self.origin();
            }
            if loading && chrome::icon_button(ui, Icon::Stop, "Stop the load test", true).clicked()
                && let Some(l) = &self.load
            {
                l.stop();
            }
            ui.separator();
            self.env_picker(ui, host);
            if !self.vars.captured.is_empty() {
                let n = self.vars.captured.len();
                let tip: String = self.vars.captured.iter().map(|(k, v)| format!("{k} = {v}\n")).collect();
                if ui.small_button((format!("{n} captured"), chrome::atom(Icon::Close, None, 9.0))).on_hover_text(format!("{tip}\nClick to clear")).clicked() {
                    self.vars.captured.clear();
                }
            }
            if self.mode == Mode::File
                && let Some(r) = self.parsed.requests.get(self.selected)
            {
                let vars = self.request_vars(host);
                let mut missing = vars.unresolved(&r.url);
                for (_, v) in &r.headers {
                    missing.extend(vars.unresolved(v));
                }
                missing.extend(vars.unresolved(&r.body));
                missing.sort();
                missing.dedup();
                if !missing.is_empty() {
                    ui.label(RichText::new(format!("Not defined: {}", missing.join(", "))).small().color(pal.danger))
                        .on_hover_text("Define them with @name = value in the file, in http-client.env.json, or capture them from an earlier request (# @capture name = json.id)");
                }
            }
        });
        if ui.input_mut(|i| i.consume_shortcut(&egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Enter))) && !self.busy() {
            run_now = true;
        }
        if run_now && let Some(r) = self.selected_request() {
            self.send(r, host);
        }
    }

    /// The response of the last request sent from this tab (`here`: its file,
    /// or an empty path for the form), docked under its editor (resizable,
    /// can be hidden): Body, Headers, Checks, Load test.
    pub(super) fn results_pane(&mut self, ui: &mut egui::Ui, here: PathBuf, host: &dyn Host) {
        if self.sent_from.as_ref() != Some(&here) {
            return;
        }
        let pal = palette();
        let mut load_now = false;
        let mut close = false;
        // As tall as the other bottom windows (Debug, Run, Terminal).
        let h = crate::theme::BOTTOM_H.min(ui.available_height() * 0.6);
        crate::theme::splitter_panel(ui, egui::Panel::bottom(("http-results", Some(here))).resizable(true).default_size(h).min_size(100.0).frame(egui::Frame::new().fill(pal.panel).inner_margin(egui::Margin::symmetric(6, 4))), |ui| {
            ui.horizontal(|ui| {
                for (p, name) in [(Pane::Body, "Body"), (Pane::Headers, "Headers"), (Pane::Checks, "Checks"), (Pane::Load, "Load test")] {
                    ui.selectable_value(&mut self.pane, p, name);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if chrome::icon_button(ui, Icon::Hide, "Hide the response", true).clicked() {
                        close = true;
                    }
                });
            });
            if self.pane == Pane::Load {
                self.load_pane(ui, &mut load_now);
            } else {
                self.response_pane(ui, pal);
            }
        });
        if close {
            self.sent_from = None;
        }
        if load_now && let Some(r) = self.selected_request() {
            let cfg = self.load_config(&r);
            self.start_load(&r, cfg, host);
        }
    }

    fn manual_form(&mut self, ui: &mut egui::Ui, host: &mut dyn Host) {
        let pal = palette();
        egui::Grid::new("http-manual").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
            ui.label("Method");
            egui::ComboBox::from_id_salt("http-method").selected_text(self.m_method.clone()).show_ui(ui, |ui| {
                for &m in http::run::METHODS {
                    ui.selectable_value(&mut self.m_method, m.to_string(), m);
                }
            });
            ui.end_row();
            ui.label("URL");
            let bad = !self.m_url.contains("://") && !self.m_url.contains("{{");
            let url = ui.add(egui::TextEdit::singleline(&mut self.m_url).desired_width(f32::INFINITY).hint_text("http://localhost:8080/api/orders"));
            if bad {
                url.on_hover_text("must start with http:// or https:// (or use a {{variable}})");
            }
            ui.end_row();
            ui.label("Headers");
            ui.add(egui::TextEdit::multiline(&mut self.m_headers).desired_rows(3).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace).hint_text("Name: value, one per line"));
            ui.end_row();
            ui.label("Body");
            ui.add(egui::TextEdit::multiline(&mut self.m_body).desired_rows(6).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace).hint_text("{ \"json\": true }"));
            ui.end_row();
            ui.label("Checks");
            ui.add(egui::TextEdit::multiline(&mut self.m_checks).desired_rows(2).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace).hint_text("status == 200\njson.total > 0"))
                .on_hover_text("One expression per line: status, time, size, body, json.field, headers.get(\"Name\")");
            ui.end_row();
        });
        if !self.m_url.contains("://") && !self.m_url.contains("{{") {
            ui.label(RichText::new("URL must start with http:// or https://").small().color(pal.danger));
        }
        ui.add_space(6.0);
        if ui.button("Save to .http").on_hover_text("Append this request to the selected .http file (or requests.http)").clicked() {
            let text = self.manual_as_text();
            let target = self.file.clone().or_else(|| host.project_root().map(|r| r.join("requests.http")));
            if let Some(t) = target {
                let mut cur = std::fs::read_to_string(&t).unwrap_or_default();
                cur.push_str(&text);
                match std::fs::write(&t, cur) {
                    Ok(()) => {
                        host.log(&format!("[http] saved to {}", t.display()));
                        self.mode = Mode::File;
                        self.load_file(Some(t), host);
                        self.selected = self.parsed.requests.len().saturating_sub(1);
                    }
                    Err(e) => host.log(&format!("[http] cannot save: {e}")),
                }
            }
        }
    }

    fn response_pane(&mut self, ui: &mut egui::Ui, pal: &crate::theme::Palette) {
        if self.busy() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Sending…");
            });
            return;
        }
        let Some(ex) = &self.last else {
            ui.weak("Select a request and press Send (or Ctrl/Cmd+Enter).");
            return;
        };
        ui.horizontal(|ui| {
            match &ex.error {
                Some(e) => {
                    ui.label(RichText::new("ERROR").strong().color(pal.danger));
                    ui.label(RichText::new(e).color(pal.danger));
                }
                None => {
                    ui.label(RichText::new(ex.status.to_string()).strong().color(status_color(ex.status, pal)));
                    ui.label(RichText::new(format!("{} ms · {}", ex.time_ms, human(ex.size))).color(pal.muted));
                }
            }
            if !ex.checks.is_empty() {
                let failed = ex.checks.iter().filter(|(_, r)| !matches!(r, Ok(true))).count();
                let (i, t, c) = if failed == 0 { (Icon::Check, format!("{} check{}", ex.checks.len(), if ex.checks.len() == 1 { "" } else { "s" }), pal.ok) } else { (Icon::Close, format!("{failed}/{} checks failed", ex.checks.len()), pal.danger) };
                chrome::icon_label(ui, i, c, RichText::new(t).color(c));
            }
            ui.label(RichText::new(format!("{} {}", ex.request.method, ex.request.url)).small().color(pal.muted));
        });
        ui.separator();
        egui::ScrollArea::both().id_salt("http-resp").auto_shrink([false, false]).show(ui, |ui| match self.pane {
            Pane::Headers => {
                egui::Grid::new("http-headers").striped(true).show(ui, |ui| {
                    for (k, v) in &ex.headers {
                        ui.label(RichText::new(k).monospace().color(pal.accent));
                        ui.label(RichText::new(v).monospace());
                        ui.end_row();
                    }
                });
            }
            Pane::Checks => {
                if ex.checks.is_empty() && ex.captured.is_empty() {
                    ui.weak("No checks. Add `# @assert status == 200` above the request, a `> {% client.test(…) %}` handler under it, or checks in the Manual form.");
                }
                for (c, r) in &ex.checks {
                    let (mark, col, extra) = match r {
                        Ok(true) => (Icon::Check, pal.ok, String::new()),
                        Ok(false) => (Icon::Close, pal.danger, String::new()),
                        Err(e) => (Icon::Warning, pal.attention, format!("  — {e}")),
                    };
                    chrome::icon_label(ui, mark, col, RichText::new(format!("{c}{extra}")).monospace().color(col));
                }
                for (k, v) in &ex.captured {
                    chrome::icon_label(ui, Icon::ArrowRight, pal.accent, RichText::new(format!("{k} = {v}")).monospace().color(pal.accent));
                }
                for l in &ex.logs {
                    ui.label(RichText::new(l).monospace().color(pal.muted));
                }
            }
            _ => {
                let pretty = serde_json::from_str::<serde_json::Value>(&ex.body).ok().and_then(|v| serde_json::to_string_pretty(&v).ok());
                let text = pretty.unwrap_or_else(|| ex.body.clone());
                let shown: String = text.chars().take(200_000).collect();
                ui.add(egui::Label::new(RichText::new(shown).monospace()).selectable(true).extend());
            }
        });
    }

    fn load_pane(&mut self, ui: &mut egui::Ui, load_now: &mut bool) {
        let pal = palette();
        let running = self.load.as_ref().is_some_and(|l| l.running());
        ui.horizontal(|ui| {
            for (label, field, hint) in [
                ("Users", &mut self.load_users, "10"),
                ("Duration", &mut self.load_duration, "30s"),
                ("Ramp-up", &mut self.load_rampup, "0s"),
                // Empty = no limit: shown as a drawn ∞ (a hint text can't hold an icon).
                ("Iterations", &mut self.load_iterations, ""),
            ] {
                ui.label(label);
                let r = ui.add_enabled(!running, egui::TextEdit::singleline(field).desired_width(52.0).hint_text(hint));
                if hint.is_empty() && field.is_empty() {
                    let at = egui::Rect::from_center_size(egui::pos2(r.rect.min.x + 14.0, r.rect.center().y), egui::vec2(14.0, 14.0));
                    chrome::paint(ui.painter(), at, Icon::Infinity, pal.muted.gamma_multiply(0.8));
                }
            }
            if running {
                if ui.button("Stop").clicked()
                    && let Some(l) = &self.load
                {
                    l.stop();
                }
            } else if ui.button(RichText::new("Start").strong()).on_hover_text("Defaults can also come from `# @load users=20 duration=30s` above the request").clicked() {
                *load_now = true;
            }
        });
        let Some(run) = self.load.clone() else {
            ui.weak("Each virtual user repeats the selected request until the duration ends (or after the given iterations). Checks count as errors when they fail.");
            return;
        };
        let now = ui.input(|i| i.time);
        let fresh = self.summary.as_ref().is_some_and(|(t, s)| now - t < 0.5 || (!running && !s.running));
        if !fresh {
            self.summary = Some((now, run.summary()));
        }
        let s = self.summary.as_ref().map(|(_, s)| s.clone()).unwrap_or_default();
        ui.label(RichText::new(format!("{} — {}", run.title, run.url)).small().color(pal.muted));
        egui::Grid::new("http-load-stats").num_columns(8).spacing([18.0, 4.0]).show(ui, |ui| {
            let stat = |ui: &mut egui::Ui, k: &str, v: String, c: Color32| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(k).small().color(pal.muted));
                    ui.add(egui::Label::new(RichText::new(v).strong().color(c)).extend());
                });
            };
            let text = ui.visuals().text_color();
            stat(ui, "Requests", s.requests.to_string(), text);
            stat(ui, "Req/s", format!("{:.1}", s.rps), text);
            stat(ui, "Errors", format!("{} ({:.1}%)", s.failed, s.error_rate() * 100.0), if s.failed > 0 { pal.danger } else { pal.ok });
            stat(ui, "p50", format!("{:.1} ms", s.p50_ms), text);
            stat(ui, "p90", format!("{:.1} ms", s.p90_ms), text);
            stat(ui, "p99", format!("{:.1} ms", s.p99_ms), text);
            stat(ui, "Max", format!("{:.1} ms", s.max_ms), text);
            stat(ui, if s.running { "Running" } else { "Finished" }, format!("{:.0} s · {} users", s.elapsed_s, if s.running { s.active_users } else { run.config.users }), text);
            ui.end_row();
        });
        load_chart(ui, &s, pal);
        if !s.errors.is_empty() {
            ui.label(RichText::new("Errors").small().color(pal.muted));
            for (e, n) in s.errors.iter().take(8) {
                ui.label(RichText::new(format!("{n} × {e}")).small().color(pal.danger));
            }
        }
    }
}

/// Requests per second (bars, errors in red on top) and mean latency (line).
fn load_chart(ui: &mut egui::Ui, s: &Summary, pal: &crate::theme::Palette) {
    let h = 120.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(200.0), h), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_stroke(rect, 2.0, egui::Stroke::new(1.0, pal.muted.gamma_multiply(0.3)), egui::StrokeKind::Inside);
    if s.series.is_empty() {
        return;
    }
    let n = s.series.len().max(10);
    let max_req = s.series.iter().map(|b| b.requests).max().unwrap_or(1).max(1) as f32;
    let max_lat = s.series.iter().map(|b| b.mean_ms()).fold(0.0f64, f64::max).max(0.001) as f32;
    let bw = rect.width() / n as f32;
    let mut line = vec![];
    for (i, b) in s.series.iter().enumerate() {
        let x = rect.left() + i as f32 * bw;
        let total_h = (b.requests as f32 / max_req) * (h - 16.0);
        let err_h = (b.errors as f32 / max_req) * (h - 16.0);
        let bar = egui::Rect::from_min_max(egui::pos2(x + 1.0, rect.bottom() - total_h), egui::pos2(x + bw - 1.0, rect.bottom()));
        p.rect_filled(bar, 1.0, pal.accent.gamma_multiply(0.45));
        if err_h > 0.0 {
            p.rect_filled(egui::Rect::from_min_max(egui::pos2(x + 1.0, rect.bottom() - total_h), egui::pos2(x + bw - 1.0, rect.bottom() - total_h + err_h)), 1.0, pal.danger);
        }
        if b.requests > 0 {
            line.push(egui::pos2(x + bw / 2.0, rect.bottom() - (b.mean_ms() as f32 / max_lat) * (h - 16.0)));
        }
    }
    p.add(egui::Shape::line(line, egui::Stroke::new(1.5, pal.attention)));
    let font = egui::FontId::proportional(10.5);
    p.text(rect.left_top() + egui::vec2(4.0, 2.0), egui::Align2::LEFT_TOP, format!("req/s (max {max_req:.0})"), font.clone(), pal.accent);
    p.text(rect.right_top() + egui::vec2(-4.0, 2.0), egui::Align2::RIGHT_TOP, format!("mean latency (max {max_lat:.1} ms)"), font, pal.attention);
}

fn status_color(s: u16, pal: &crate::theme::Palette) -> Color32 {
    match s {
        200..=299 => pal.ok,
        300..=399 => pal.accent,
        400..=499 => pal.attention,
        _ => pal.danger,
    }
}

fn human(b: usize) -> String {
    if b < 1024 { format!("{b} B") } else if b < 1024 * 1024 { format!("{:.1} KB", b as f64 / 1024.0) } else { format!("{:.1} MB", b as f64 / 1048576.0) }
}
