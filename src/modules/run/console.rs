//! The Run console's lines as the Run window shows them: compact (service,
//! time, level, thread, logger, trace id columns, exception blocks kept
//! together, framework stack frames folded) or raw; filtered by level and text.

use super::Run;
use crate::chrome;
use crate::highlight::Tok;
use crate::theme::palette;
use eframe::egui;

/// Where a console row's time comes from.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum TimeSource {
    /// The line's own timestamp.
    Own,
    /// Continuation of the line above (stack frame, `Caused by`).
    Inherited,
    /// No timestamp in the text: when kernway received it.
    Received,
}

/// Cache of the console's filtered rows (absolute line numbers).
#[derive(Default)]
pub(super) struct View {
    key: (String, Option<crate::logfmt::Level>, Option<String>),
    raw: bool,
    scanned: u64,
    rows: Vec<u64>,
    /// Framework stack frames folded into each row (compact view).
    folded: Vec<u32>,
    /// Time shown for each row (epoch ms) and where it came from.
    times: Vec<(i64, TimeSource)>,
    /// Last own timestamp per service: continuation lines (stack traces) inherit it.
    last_time: std::collections::HashMap<String, i64>,
    carry: Option<crate::logfmt::Level>,
    /// Family of the last kept row when it is a framework frame ("spring"…):
    /// following frames of the same family fold into it.
    in_framework: Option<&'static str>,
    /// Family of each row's folded frames (parallel to `rows`).
    families: Vec<Option<&'static str>>,
}

impl Run {
    /// The console's lines: compact (service, time, level… columns; framework
    /// frames folded) or raw, filtered by level and text.
    pub(super) fn panel(&mut self, ui: &mut egui::Ui) {
        use crate::logfmt::{self, Kind, Level};
        let buf = self.buf.lock().unwrap();
        let pal = palette();
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
        let first_abs = buf.total - buf.lines.len() as u64;
        let filtering = !self.raw || self.min_level.is_some() || !self.filter.is_empty() || self.service.is_some();
        if filtering {
            let v = &mut self.view;
            let key = (self.filter.to_lowercase(), self.min_level, self.service.clone());
            if v.key != key || v.raw != self.raw || v.scanned < first_abs || v.scanned > buf.total {
                *v = View { key, raw: self.raw, scanned: first_abs, ..Default::default() };
            }
            for abs in v.scanned..buf.total {
                let raw = &buf.lines[(abs - first_abs) as usize].1;
                let clean = logfmt::strip_ansi(raw);
                let l = logfmt::parse(&clean);
                // Exception lines and frames inherit the level of the line before them.
                let level = match l.kind {
                    Kind::Exception | Kind::Frame { .. } => v.carry.or(Some(Level::Error)),
                    _ => l.level,
                };
                if matches!(l.kind, Kind::Plain | Kind::Kernway) {
                    v.carry = l.level.filter(|lv| *lv >= Level::Warn);
                }
                let svc = l.service.unwrap_or("");
                let arrived = buf.arrived.get((abs - first_abs) as usize).copied().unwrap_or(0);
                let time = match (l.epoch_ms, l.kind) {
                    (Some(t), _) => {
                        v.last_time.insert(svc.to_string(), t);
                        (t, TimeSource::Own)
                    }
                    (None, Kind::Exception | Kind::Frame { .. }) => match v.last_time.get(svc) {
                        Some(&t) => (t, TimeSource::Inherited),
                        None => (arrived, TimeSource::Received),
                    },
                    _ => (arrived, TimeSource::Received),
                };
                let level_ok = v.key.1.is_none_or(|min| level.is_some_and(|lv| lv >= min));
                let blank = !v.raw && l.kind == Kind::Plain && l.message.trim().is_empty();
                let service_ok = v.key.2.as_deref().is_none_or(|want| l.service == Some(want));
                if level_ok && service_ok && !blank && (v.key.0.is_empty() || clean.to_lowercase().contains(&v.key.0)) {
                    // Consecutive frames of the same framework fold into one row ("+N spring").
                    let family = if l.kind == (Kind::Frame { app: false }) { Some(logfmt::frame_family(l.message).unwrap_or("framework")) } else { None };
                    if family.is_some() && family == v.in_framework && !v.raw {
                        *v.folded.last_mut().unwrap() += 1;
                    } else {
                        v.rows.push(abs);
                        v.folded.push(0);
                        v.times.push(time);
                        v.families.push(family);
                    }
                    v.in_framework = family;
                }
            }
            v.scanned = buf.total;
            let drop = v.rows.partition_point(|&a| a < first_abs);
            v.rows.drain(..drop);
            v.folded.drain(..drop);
            v.times.drain(..drop);
            v.families.drain(..drop);
        }
        let n = if filtering { self.view.rows.len() } else { buf.lines.len() };
        let rows = &self.view.rows;
        let index = |r: usize| if filtering { (rows[r] - first_abs) as usize } else { r };
        let mono = |size: f32| egui::FontId::monospace(size);
        let console_out = egui::ScrollArea::both().id_salt("console").stick_to_bottom(true).auto_shrink([false, false]).show_rows(ui, row_h, n, |ui, range| {
            for r in range {
                let (_, raw) = &buf.lines[index(r)];
                let clean = logfmt::strip_ansi(raw);
                // Green: it runs or went well; red: an error; orange: a
                // warning; the rest is plain text, whichever pipe it came from.
                let outcome = logfmt::outcome(&clean).map(|good| if good { pal.ok } else { pal.danger });
                if self.raw {
                    let col = outcome.unwrap_or_else(|| match logfmt::parse(&clean).level {
                        Some(Level::Error) => pal.danger,
                        Some(Level::Warn) => pal.attention,
                        _ => pal.tok(Tok::Text),
                    });
                    let mut job = egui::text::LayoutJob::simple_singleline(clean.to_string(), egui::TextStyle::Monospace.resolve(ui.style()), col);
                    crate::bidi::mark(&mut job, reads(&clean, &logfmt::parse(&clean)));
                    ui.add(egui::Label::new(job).extend());
                    continue;
                }
                let l = logfmt::parse(&clean);
                let text_col = ui.visuals().text_color();
                let mut job = egui::text::LayoutJob::default();
                let mut put = |s: &str, col: egui::Color32, size: f32| job.append(s, 0.0, egui::TextFormat::simple(mono(size), col));
                // Continuation rows (exception, stack frames) belong to the log line
                // above: a coloured bar instead of the service name and an empty
                // time cell keep the block visually together (hover shows the time).
                let row_time = self.view.times.get(r).copied().filter(|_| filtering);
                let continuation = matches!(row_time, Some((_, TimeSource::Inherited)));
                // Stack frames get a source mark, right-aligned in the service column:
                // 1 = JDK, 2 = other libraries/frameworks, 3 = this project's code.
                // (Folded frames of the same library are counted in the hover text.)
                let folded = self.view.folded.get(r).copied().filter(|f| filtering && *f > 0);
                let family = self.view.families.get(r).copied().flatten().filter(|_| filtering);
                // The continuation bar is painted over its (blank) first cell after
                // layout: a drawn line, not the font's box-drawing "│".
                let mut bar = None;
                if let Some(svc) = l.service {
                    if continuation {
                        put(" ", chrome::name_color(svc), 12.0);
                        bar = Some(chrome::name_color(svc));
                        let (mark, col) = match (l.kind, family) {
                            (Kind::Frame { app: true }, _) => ("3", pal.accent),
                            (Kind::Frame { .. }, Some(f)) if logfmt::is_runtime_family(f) => ("1", pal.muted),
                            (Kind::Frame { .. }, _) => ("2", pal.muted),
                            _ => ("", pal.muted),
                        };
                        put(&format!("{mark:>13} "), col, 12.0);
                    } else {
                        put(&format!("{svc:<14.14} "), chrome::name_color(svc), 12.0);
                    }
                }
                match row_time {
                    // Continuation rows start right in the time column (no empty cell).
                    Some((_, TimeSource::Inherited)) => {}
                    Some((ms, src)) if ms > 0 => {
                        let col = if src == TimeSource::Own { pal.muted } else { pal.muted.gamma_multiply(0.55) };
                        put(&format!("{:<12} ", crate::logfmt::fmt_local(ms, false)), col, 12.0);
                    }
                    _ => {
                        if let Some(t) = l.time {
                            put(&format!("{t} "), pal.muted, 12.0);
                        }
                    }
                }
                let (lvl_col, row_tint) = match l.level {
                    Some(Level::Error) => (pal.danger, Some(pal.danger)),
                    Some(Level::Warn) => (pal.attention, Some(pal.attention)),
                    Some(Level::Info) => (pal.ok, None),
                    _ => (pal.muted, None),
                };
                if let Some(lv) = l.level {
                    put(&format!("{:<5} ", lv.label()), lvl_col, 12.0);
                }
                if let Some(th) = l.thread {
                    let th: String = th.chars().rev().take(15).collect::<Vec<_>>().into_iter().rev().collect();
                    put(&format!("{th:<15} "), pal.muted, 11.5);
                }
                if let Some(lg) = l.logger {
                    put(&format!("{lg:<20.20} "), pal.accent, 12.0);
                }
                if let Some(tr) = l.trace {
                    put(&format!("⟨{}⟩ ", &tr[..8]), chrome::name_color(tr), 11.5);
                }
                let (msg_col, tint) = match l.kind {
                    Kind::Exception => (pal.danger, Some(pal.danger)),
                    Kind::Frame { app: true } => (text_col, None),
                    Kind::Frame { app: false } => (pal.muted, None),
                    Kind::Kernway => (pal.accent, None),
                    Kind::Plain => (text_col, row_tint),
                };
                let msg_col = outcome.unwrap_or(msg_col);
                // Frames: drop the "~[spring-web-6.2.jar!/:6.2]" jar suffix in the compact view.
                let msg = if matches!(l.kind, Kind::Frame { .. }) { l.message.split(" ~[").next().unwrap_or(l.message) } else { l.message };
                if continuation {
                    // Exception and frames start exactly where the time column starts.
                    put(msg.trim_start(), msg_col, 12.5);
                } else {
                    put(msg, msg_col, 12.5);
                }
                if let (Some(f), None) = (folded, l.service) {
                    let fam = self.view.families.get(r).copied().flatten().unwrap_or("framework");
                    put(&format!("   +{f} more {fam} frames"), pal.muted, 11.5);
                }
                crate::bidi::mark(&mut job, reads(&clean, &l));
                let resp = match tint {
                    Some(c) => egui::Frame::new().fill(c.gamma_multiply(0.08)).show(ui, |ui| ui.add(egui::Label::new(job).extend())).inner,
                    None => ui.add(egui::Label::new(job).extend()),
                };
                if let Some(c) = bar {
                    let x = resp.rect.min.x + 3.5;
                    ui.painter().line_segment([egui::pos2(x, resp.rect.min.y), egui::pos2(x, resp.rect.max.y)], egui::Stroke::new(1.5, c));
                }
                let when = match row_time {
                    Some((ms, TimeSource::Own)) if ms > 0 => format!("{} (local time)\n", crate::logfmt::fmt_local(ms, true)),
                    Some((ms, TimeSource::Inherited)) if ms > 0 => format!(
                        "{} (from the log line above){}\n",
                        crate::logfmt::fmt_local(ms, true),
                        folded
                            .map(|f| format!(
                                " — {f} more {} frames hidden (Raw shows all)",
                                self.view.families.get(r).copied().flatten().unwrap_or("framework")
                            ))
                            .unwrap_or_default()
                    ),
                    Some((ms, TimeSource::Received)) if ms > 0 => format!("{} (received by kernway)\n", crate::logfmt::fmt_local(ms, true)),
                    _ => String::new(),
                };
                let source = match (l.kind, family) {
                    (Kind::Frame { app: true }, _) => "3 = your project's code\n".to_string(),
                    (Kind::Frame { .. }, Some("jdk")) => "1 = JDK\n".to_string(),
                    (Kind::Frame { .. }, Some("dotnet")) => "1 = .NET runtime (System.*)\n".to_string(),
                    (Kind::Frame { .. }, f) => format!("2 = library / framework ({})\n", f.unwrap_or("other")),
                    _ => String::new(),
                };
                resp.on_hover_text_at_pointer(format!("{source}{when}{clean}"));
            }
        });
        // Right-click: Copy All / Clear (rows are plain labels; the menu belongs to the console).
        let area = console_out.inner_rect;
        let pointer = ui.input(|i| i.pointer.interact_pos());
        if ui.input(|i| i.pointer.secondary_clicked()) && pointer.is_some_and(|p| area.contains(p)) {
            self.menu = pointer;
        }
        let Some(at) = self.menu else { return };
        let mut choice = None;
        let menu = egui::Area::new(egui::Id::unique("console-menu")).order(egui::Order::Foreground).fixed_pos(at).show(ui.ctx(), |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                if crate::icons::menu_item(ui, crate::icons::Glyph::Copy, "Copy All", true).clicked() {
                    choice = Some(0);
                }
                if ui.add(egui::Button::new("Clear All").frame(false)).clicked() {
                    choice = Some(1);
                }
            });
        });
        let outside = ui.input(|i| i.pointer.primary_clicked()) && pointer.is_some_and(|p| !menu.response.rect.contains(p));
        if choice.is_some() || outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.menu = None;
        }
        match choice {
            Some(0) => {
                let text: String = buf.lines.iter().map(|(_, l)| format!("{}\n", logfmt::strip_ansi(l))).collect();
                ui.ctx().copy_text(text);
            }
            Some(1) => {
                drop(buf);
                self.buf.lock().unwrap().clear();
            }
            _ => {}
        }
    }
}

/// What a program says is the one text whose sentences are read from the
/// right; a command (`$ cp …` of the studio, `+ cp …` of `set -x`, `> cp …` of
/// npm) and a stack's frame are code.
fn reads(text: &str, line: &crate::logfmt::Line) -> crate::bidi::Reads {
    use crate::logfmt::Kind;
    if text.starts_with("+ ") || text.starts_with("> ") {
        return crate::bidi::Reads::Code;
    }
    match line.kind {
        Kind::Kernway | Kind::Frame { .. } => crate::bidi::Reads::Code,
        Kind::Plain | Kind::Exception => crate::bidi::Reads::Prose,
    }
}

#[cfg(test)]
mod tests {
    use crate::bidi::Reads;

    /// Purpose: a command's arguments are shown where they were written.
    /// Input: rows of the console. Expected: a command and a frame are code,
    /// a program's output is prose.
    #[test]
    fn a_command_in_the_console_is_code() {
        for (line, reads) in [("$ cp ا1 ا2", Reads::Code), ("\tat com.acme.Shop.ا(Shop.java:1)", Reads::Code), ("+ cp ا1 ا2", Reads::Code), ("> cp ا1 ا2", Reads::Code), ("cp: ا1 ا2", Reads::Prose), ("13:46 دافع عن الخط", Reads::Prose)] {
            assert_eq!(super::reads(line, &crate::logfmt::parse(line)), reads, "{line}");
        }
    }
}
