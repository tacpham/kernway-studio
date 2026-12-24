//! A terminal in an egui panel: alacritty_terminal keeps the VT state
//! (escape codes, the grid, scrollback, modes); this module feeds it bytes,
//! draws its grid with the editor font, and turns keys, paste, selection and
//! the wheel into what a terminal sends. The bytes come from (and go to)
//! anything: an SSH console (crates/studio-ssh), later a local shell.

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{self, Color, NamedColor, Rgb};
use eframe::egui::{self, Color32, FontId, Rect, Sense, Stroke, pos2, vec2};
use std::sync::{Arc, Mutex};

/// The grid's size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// What the terminal itself asks for (answers to queries, a new title, the bell).
#[derive(Clone, Default)]
struct Listener(Arc<Mutex<Vec<TermEvent>>>);

impl EventListener for Listener {
    fn send_event(&self, e: TermEvent) {
        if let Ok(mut v) = self.0.lock() {
            v.push(e);
        }
    }
}

pub struct TermView {
    term: Term<Listener>,
    parser: ansi::Processor,
    events: Listener,
    pub size: Size,
    /// The title the program set (OSC 0/2), if any.
    pub title: Option<String>,
    /// Bytes the terminal answers with (device attributes, cursor position…), to send.
    pending: Vec<u8>,
    /// It had the keyboard last frame (the app leaves Ctrl+letters to it then).
    pub focused: bool,
    /// Take the keyboard on the next frame (just opened, shown again, switched to).
    pub want_focus: bool,
    /// Mouse reporting: the button held (for drag reports) and the last cell reported.
    mouse_down: Option<u8>,
    mouse_cell: Option<(usize, usize)>,
    /// The word an input method is composing (Vietnamese Telex "dù" while typing
    /// d-u-f), drawn at the cursor until it is committed: without it nothing
    /// showed until the space, and typing looked stuck.
    preedit: String,
    /// At most this many columns are given to the program (None: the width of the view).
    pub max_cols: Option<usize>,
}

/// What a frame of the widget produced.
#[derive(Default)]
pub struct Output {
    /// Bytes to send to the program (keys, paste, the terminal's answers).
    pub input: Vec<u8>,
    /// The grid changed size: tell the program (pty resize).
    pub resized: Option<Size>,
    /// Text copied to the clipboard.
    pub copied: Option<String>,
}

impl TermView {
    pub fn new(cols: usize, rows: usize) -> Self {
        let size = Size { cols: cols.max(2), rows: rows.max(1) };
        let events = Listener::default();
        let config = Config { scrolling_history: 10_000, ..Default::default() };
        Self { term: Term::new(config, &size, events.clone()), parser: ansi::Processor::new(), events, size, title: None, pending: vec![], focused: false, want_focus: true, mouse_down: None, mouse_cell: None, preedit: String::new(), max_cols: None }
    }

    /// Bytes from the program (escape codes included).
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
        let evs: Vec<TermEvent> = self.events.0.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default();
        for e in evs {
            match e {
                TermEvent::PtyWrite(s) => self.pending.extend_from_slice(s.as_bytes()),
                TermEvent::Title(t) => self.title = Some(t),
                TermEvent::ResetTitle => self.title = None,
                // A program asks the colours (OSC 10/11/4: Claude Code, vim, fzf
                // pick their light or dark look from the background). Unanswered,
                // they assume a dark terminal and draw dark text on dark panels.
                TermEvent::ColorRequest(i, f) => {
                    let c = query_color(i, self.term.colors()[i]);
                    self.pending.extend_from_slice(f(Rgb { r: c.r(), g: c.g(), b: c.b() }).as_bytes());
                }
                TermEvent::TextAreaSizeRequest(f) => {
                    let w = alacritty_terminal::event::WindowSize { num_lines: self.size.rows as u16, num_cols: self.size.cols as u16, cell_width: 8, cell_height: 16 };
                    self.pending.extend_from_slice(f(w).as_bytes());
                }
                _ => {}
            }
        }
    }

    pub fn resize(&mut self, size: Size) {
        if size != self.size {
            self.size = size;
            self.term.resize(size);
        }
    }

    /// The visible text, one line per row, right-trimmed (tests, agents).
    pub fn screen_text(&self) -> String {
        let mut rows = vec![String::new(); self.size.rows];
        let content = self.term.renderable_content();
        let off = content.display_offset as i32;
        for cell in content.display_iter {
            let r = (cell.point.line.0 + off) as usize;
            if r < rows.len() && !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                rows[r].push(cell.c);
            }
        }
        rows.iter().map(|r| r.trim_end()).collect::<Vec<_>>().join("\n").trim_end_matches('\n').to_string()
    }

    /// The program's own screen, one line per row, right-trimmed — also while
    /// the person has scrolled back ([`Self::screen_text`] is what they see).
    pub fn live_text(&self) -> String {
        let grid = self.term.grid();
        let row = |l: usize| -> String { grid[Line(l as i32)][..].iter().filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER)).map(|c| c.c).collect() };
        (0..grid.screen_lines()).map(|l| row(l).trim_end().to_string()).collect::<Vec<_>>().join("\n").trim_end().to_string()
    }

    /// The cursor's row and column on screen.
    pub fn cursor(&self) -> (usize, usize) {
        let c = self.term.renderable_content().cursor.point;
        (c.line.0.max(0) as usize, c.column.0)
    }

    /// Keys, text and paste → bytes for the program (exposed for tests).
    pub fn input_for(&mut self, events: &[egui::Event]) -> Output {
        let mut out = Output::default();
        let mode = *self.term.mode();
        let app_cursor = mode.contains(TermMode::APP_CURSOR);
        for e in events {
            match e {
                egui::Event::Text(t) => out.input.extend_from_slice(t.as_bytes()),
                // A word an input method finished (Vietnamese, Chinese…): to the program as typed.
                // (crate::ime commits it when the IME itself does not.)
                egui::Event::Ime(egui::ImeEvent::Commit(t)) => {
                    self.preedit.clear();
                    out.input.extend_from_slice(t.as_bytes());
                }
                // Being composed: shown at the cursor, sent once committed.
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => self.preedit = text.clone(),
                #[allow(deprecated)]
                egui::Event::Ime(egui::ImeEvent::Disabled) => self.preedit.clear(),
                egui::Event::Paste(t) => {
                    let t = t.replace("\r\n", "\r").replace('\n', "\r");
                    if mode.contains(TermMode::BRACKETED_PASTE) {
                        out.input.extend_from_slice(b"\x1b[200~");
                        out.input.extend_from_slice(t.as_bytes());
                        out.input.extend_from_slice(b"\x1b[201~");
                    } else {
                        out.input.extend_from_slice(t.as_bytes());
                    }
                }
                // ⌘C / Ctrl+C (egui turns Ctrl+C into Copy on Windows / Linux): copy a
                // selection, else it is the interrupt.
                egui::Event::Copy => match self.term.selection_to_string().filter(|s| !s.is_empty()) {
                    Some(s) => {
                        out.copied = Some(s);
                        self.term.selection = None;
                    }
                    None if !cfg!(target_os = "macos") => out.input.push(0x03),
                    None => {}
                },
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if let Some(b) = key_bytes(*key, *modifiers, app_cursor) {
                        // Typing scrolls back to the prompt.
                        self.term.scroll_display(Scroll::Bottom);
                        self.term.selection = None;
                        out.input.extend_from_slice(&b);
                    }
                }
                _ => {}
            }
        }
        out.input.append(&mut self.pending);
        out
    }

    /// Draw it in `ui`'s remaining space and take its input.
    /// (Rows: [`fit_rows`].)
    pub fn show(&mut self, ui: &mut egui::Ui, id: egui::Id, font_size: f32) -> Output {
        let font = FontId::monospace(font_size);
        let (row_h, char_w) = ui.fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, 'M')));
        let rect = ui.available_rect_before_wrap();
        let resp = ui.interact(rect, id, Sense::click_and_drag());
        ui.allocate_rect(rect, Sense::hover());
        let pad = 6.0;
        let cols = (((rect.width() - 2.0 * pad) / char_w).floor() as usize).max(2).min(self.max_cols.unwrap_or(usize::MAX));
        let (rows, pad_y) = fit_rows(rect.height(), row_h, pad);
        let mut out = Output::default();
        if (cols, rows) != (self.size.cols, self.size.rows) {
            self.resize(Size { cols, rows });
            out.resized = Some(self.size);
        }
        if resp.clicked() || resp.drag_started() || std::mem::take(&mut self.want_focus) {
            resp.request_focus();
        }
        let focused = resp.has_focus();
        self.focused = focused;
        let origin = rect.min + vec2(pad, pad_y);
        let point_at = |p: egui::Pos2, view: &TermView| -> (Point, Side) {
            let col = ((p.x - origin.x) / char_w).max(0.0);
            let row = ((p.y - origin.y) / row_h).floor().clamp(0.0, (view.size.rows - 1) as f32) as i32;
            let off = view.term.grid().display_offset() as i32;
            let side = if col.fract() < 0.5 { Side::Left } else { Side::Right };
            (Point::new(Line(row - off), Column((col as usize).min(view.size.cols - 1))), side)
        };
        // A program that asked for the mouse (xterm mouse tracking: Claude Code's
        // buttons and panels, vim, htop…) gets the clicks, drags and wheel in the
        // grid; Shift held keeps them for kernway (selection), as other terminals do.
        let mode = *self.term.mode();
        let shift = ui.input(|i| i.modifiers.shift);
        if mode.intersects(TermMode::MOUSE_MODE) && !shift && ui.rect_contains_pointer(rect) {
            let cell = |p: egui::Pos2, view: &TermView| -> (usize, usize) {
                let col = (((p.x - origin.x) / char_w).floor().max(0.0) as usize).min(view.size.cols - 1);
                let row = (((p.y - origin.y) / row_h).floor().max(0.0) as usize).min(view.size.rows - 1);
                (col, row)
            };
            let events = ui.input(|i| i.events.clone());
            for e in &events {
                match e {
                    egui::Event::PointerButton { pos, button, pressed, modifiers } => {
                        let b = match button {
                            egui::PointerButton::Primary => 0,
                            egui::PointerButton::Middle => 1,
                            egui::PointerButton::Secondary => 2,
                            _ => continue,
                        };
                        let (c, r) = cell(*pos, self);
                        out.input.extend(mouse_report(mode, b + mouse_mods(*modifiers), c, r, *pressed));
                        self.mouse_down = if *pressed { Some(b) } else { None };
                    }
                    egui::Event::PointerMoved(pos) => {
                        // Motion: while a button is held (1002) or always (1003).
                        let held = self.mouse_down;
                        if mode.contains(TermMode::MOUSE_MOTION) || (mode.contains(TermMode::MOUSE_DRAG) && held.is_some()) {
                            let (c, r) = cell(*pos, self);
                            if Some((c, r)) != self.mouse_cell {
                                self.mouse_cell = Some((c, r));
                                out.input.extend(mouse_report(mode, 32 + held.unwrap_or(3), c, r, true));
                            }
                        }
                    }
                    egui::Event::MouseWheel { delta, modifiers, .. } if delta.y != 0.0 => {
                        if let Some(p) = ui.input(|i| i.pointer.hover_pos()) {
                            let (c, r) = cell(p, self);
                            let b = if delta.y > 0.0 { 64 } else { 65 };
                            out.input.extend(mouse_report(mode, b + mouse_mods(*modifiers), c, r, true));
                        }
                    }
                    _ => {}
                }
            }
            if resp.clicked() || resp.drag_started() {
                resp.request_focus();
            }
        } else if resp.drag_started()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let (pt, side) = point_at(p, self);
            self.term.selection = Some(Selection::new(SelectionType::Simple, pt, side));
        } else if resp.dragged()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let (pt, side) = point_at(p, self);
            if let Some(sel) = self.term.selection.as_mut() {
                sel.update(pt, side);
            }
        } else if resp.clicked() {
            self.term.selection = None;
        }
        // The wheel: scrollback (or arrows in full-screen programs, like other terminals).
        if ui.rect_contains_pointer(rect) && !(mode.intersects(TermMode::MOUSE_MODE) && !shift) {
            let dy = ui.input(|i| i.smooth_scroll_delta.y);
            let lines = (dy / row_h).round() as i32;
            if lines != 0 {
                if self.term.mode().contains(TermMode::ALT_SCREEN) {
                    let up = if self.term.mode().contains(TermMode::APP_CURSOR) { b"\x1bOA" } else { b"\x1b[A" };
                    let down = if self.term.mode().contains(TermMode::APP_CURSOR) { b"\x1bOB" } else { b"\x1b[B" };
                    for _ in 0..lines.unsigned_abs().min(10) {
                        out.input.extend_from_slice(if lines > 0 { up } else { down });
                    }
                } else {
                    self.term.scroll_display(Scroll::Delta(lines));
                }
            }
        }
        if focused {
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
            let events = ui.input(|i| i.events.clone());
            let o = self.input_for(&events);
            out.input.extend(o.input);
            out.copied = o.copied;
            if let Some(c) = &out.copied {
                ui.ctx().copy_text(c.clone());
            }
        } else {
            out.input.append(&mut self.pending);
        }
        self.paint(ui, rect, origin, char_w, row_h, &font, focused);
        out
    }

    #[allow(clippy::too_many_arguments)] // the cell metrics measured once in show()
    fn paint(&self, ui: &egui::Ui, rect: Rect, origin: egui::Pos2, char_w: f32, row_h: f32, font: &FontId, focused: bool) {
        let dark = crate::theme::palette().dark;
        let painter = ui.painter_at(rect);
        let bg = crate::theme::palette().editor_bg;
        painter.rect_filled(rect, 0.0, bg);
        let content = self.term.renderable_content();
        let colors = content.colors;
        let off = content.display_offset as i32;
        let sel = content.selection;
        let resolve = |c: Color, fg: bool, bold: bool| -> Color32 {
            match c {
                Color::Spec(Rgb { r, g, b }) => Color32::from_rgb(r, g, b),
                Color::Indexed(i) => {
                    let i = if bold && i < 8 { i + 8 } else { i };
                    colors[i as usize].map(|Rgb { r, g, b }| Color32::from_rgb(r, g, b)).unwrap_or_else(|| xterm(i, dark))
                }
                Color::Named(n) => {
                    let idx = n as usize;
                    if let Some(Rgb { r, g, b }) = colors[idx] {
                        return Color32::from_rgb(r, g, b);
                    }
                    match n {
                        NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::DimForeground => {
                            if fg {
                                crate::theme::palette().tok(crate::highlight::Tok::Text)
                            } else {
                                bg
                            }
                        }
                        NamedColor::Background => bg,
                        NamedColor::Cursor => crate::theme::palette().caret,
                        _ if idx < 16 => xterm(if bold && idx < 8 { idx as u8 + 8 } else { idx as u8 }, dark),
                        _ if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&idx) => xterm((idx - NamedColor::DimBlack as usize) as u8, dark).gamma_multiply(0.7),
                        _ => crate::theme::palette().tok(crate::highlight::Tok::Text),
                    }
                }
            }
        };
        let sel_color = crate::theme::palette().selection;
        for cell in content.display_iter {
            let row = cell.point.line.0 + off;
            if row < 0 || row as usize >= self.size.rows {
                continue;
            }
            let x = origin.x + cell.point.column.0 as f32 * char_w;
            let y = origin.y + row as f32 * row_h;
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let w = if flags.contains(Flags::WIDE_CHAR) { 2.0 * char_w } else { char_w };
            let bold = flags.contains(Flags::BOLD);
            let (mut fg, mut bgc) = (resolve(cell.fg, true, bold), resolve(cell.bg, false, false));
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bgc);
            }
            if flags.contains(Flags::DIM) {
                fg = fg.gamma_multiply(0.65);
            }
            let cell_rect = Rect::from_min_size(pos2(x, y), vec2(w, row_h));
            if sel.is_some_and(|s| s.contains(cell.point)) {
                painter.rect_filled(cell_rect, 0.0, sel_color);
            } else if bgc != bg {
                painter.rect_filled(cell_rect, 0.0, bgc);
            }
            if cell.c != ' ' && cell.c != '\t' && !flags.contains(Flags::HIDDEN) {
                let mut s = String::with_capacity(4);
                s.push(cell.c);
                for z in cell.zerowidth().into_iter().flatten() {
                    s.push(*z);
                }
                let mut fmt = egui::TextFormat::simple(font.clone(), fg);
                fmt.italics = flags.contains(Flags::ITALIC);
                let mut job = egui::text::LayoutJob::default();
                job.append(&s, 0.0, fmt);
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                painter.galley(pos2(x, y), galley, fg);
                if bold {
                    // Faux bold: the monospace font has one weight.
                    let galley = ui.fonts_mut(|f| f.layout_no_wrap(s.clone(), font.clone(), fg));
                    painter.galley(pos2(x + 0.6, y), galley, fg);
                }
            }
            if flags.intersects(Flags::UNDERLINE | Flags::DOUBLE_UNDERLINE | Flags::UNDERCURL) {
                painter.line_segment([pos2(x, y + row_h - 1.5), pos2(x + w, y + row_h - 1.5)], Stroke::new(1.0, fg));
            }
            if flags.contains(Flags::STRIKEOUT) {
                painter.line_segment([pos2(x, y + row_h / 2.0), pos2(x + w, y + row_h / 2.0)], Stroke::new(1.0, fg));
            }
        }
        // The cursor (hidden by programs that draw their own, and while scrolled back).
        let c = content.cursor.point;
        let r = Rect::from_min_size(pos2(origin.x + c.column.0 as f32 * char_w, origin.y + c.line.0 as f32 * row_h), vec2(char_w, row_h));
        let caret = crate::theme::palette().caret;
        if content.mode.contains(TermMode::SHOW_CURSOR) && off == 0 {
            if focused {
                painter.rect_filled(r, 0.0, caret.gamma_multiply(0.55));
            } else {
                painter.rect_stroke(r, 0.0, Stroke::new(1.0, caret), egui::StrokeKind::Inside);
            }
        }
        if focused && off == 0 {
            // Input methods work here (as in the editor), also under a program that
            // hides the cursor to draw its own (Claude Code): without this the OS keeps
            // the IME off, or puts its candidate window elsewhere.
            ui.ctx().output_mut(|o| o.ime = Some(egui::output::IMEOutput { purpose: Default::default(), rect, cursor_rect: r, should_interrupt_composition: false }));
            // The word being composed, over the grid at the cursor, underlined.
            if !self.preedit.is_empty() {
                let pal = crate::theme::palette();
                let ink = ui.visuals().strong_text_color();
                let galley = painter.layout_no_wrap(self.preedit.clone(), font.clone(), ink);
                let box_ = Rect::from_min_size(r.min, vec2(galley.size().x.max(char_w), row_h));
                painter.rect_filled(box_, 0.0, pal.editor_bg);
                painter.galley(pos2(r.min.x, r.min.y + (row_h - galley.size().y) / 2.0), galley, ink);
                painter.line_segment([pos2(box_.min.x, box_.max.y - 1.0), pos2(box_.max.x, box_.max.y - 1.0)], Stroke::new(1.0, ink));
            }
        }
    }
}

/// A key (with modifiers) → the bytes a terminal sends for it.
pub fn key_bytes(key: egui::Key, m: egui::Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    use egui::Key::*;
    // Ctrl + letter → the control character (Ctrl+C = 3, Ctrl+D = 4…); ⌘ shortcuts stay the app's.
    if m.ctrl && !m.alt && !m.mac_cmd {
        let name = key.name();
        if name.len() == 1 && name.as_bytes()[0].is_ascii_alphabetic() {
            return Some(vec![name.as_bytes()[0].to_ascii_lowercase() & 0x1f]);
        }
        match key {
            OpenBracket => return Some(vec![0x1b]),
            Backslash => return Some(vec![0x1c]),
            CloseBracket => return Some(vec![0x1d]),
            Space => return Some(vec![0]),
            _ => {}
        }
    }
    if m.mac_cmd || (m.command && !cfg!(target_os = "macos") && m.shift) {
        return None;
    }
    let csi = |s: &str| format!("\x1b[{s}").into_bytes();
    // xterm's modifier parameter: 1 + shift + 2·alt + 4·ctrl.
    let modp = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let arrow = |c: char| -> Vec<u8> {
        if modp > 1 {
            csi(&format!("1;{modp}{c}"))
        } else if app_cursor {
            format!("\x1bO{c}").into_bytes()
        } else {
            csi(&c.to_string())
        }
    };
    let tilde = |n: u8| -> Vec<u8> { if modp > 1 { csi(&format!("{n};{modp}~")) } else { csi(&format!("{n}~")) } };
    let b = match key {
        Enter => {
            if m.alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            }
        }
        Backspace => {
            if m.alt {
                b"\x1b\x7f".to_vec()
            } else {
                vec![0x7f]
            }
        }
        Tab => {
            if m.shift {
                csi("Z")
            } else {
                b"\t".to_vec()
            }
        }
        Escape => vec![0x1b],
        ArrowUp => arrow('A'),
        ArrowDown => arrow('B'),
        ArrowRight => arrow('C'),
        ArrowLeft => arrow('D'),
        Home => arrow('H'),
        End => arrow('F'),
        Insert => tilde(2),
        Delete => tilde(3),
        PageUp => tilde(5),
        PageDown => tilde(6),
        F1 => b"\x1bOP".to_vec(),
        F2 => b"\x1bOQ".to_vec(),
        F3 => b"\x1bOR".to_vec(),
        F4 => b"\x1bOS".to_vec(),
        F5 => tilde(15),
        F6 => tilde(17),
        F7 => tilde(18),
        F8 => tilde(19),
        F9 => tilde(20),
        F10 => tilde(21),
        F11 => tilde(23),
        F12 => tilde(24),
        _ => return None,
    };
    Some(b)
}

/// xterm's 256 colours (0–15 tuned for the light / dark theme).
/// The colour the terminal shows for a colour index a program asks about:
/// 0–255 the palette (a colour the program set itself first), then the
/// default foreground, background and cursor — the editor's own.
fn query_color(i: usize, set: Option<Rgb>) -> Color32 {
    if let Some(Rgb { r, g, b }) = set {
        return Color32::from_rgb(r, g, b);
    }
    let pal = crate::theme::palette();
    match i {
        0..=255 => xterm(i as u8, pal.dark),
        i if i == NamedColor::Background as usize => pal.editor_bg,
        i if i == NamedColor::Cursor as usize => pal.caret,
        _ => pal.tok(crate::highlight::Tok::Text),
    }
}

/// One of the terminal's 256 colours in the current theme. The Agent chat
/// uses it so it looks like Claude Code running in this terminal.
pub fn ansi(i: u8) -> Color32 {
    xterm(i, crate::theme::palette().dark)
}

fn xterm(i: u8, dark: bool) -> Color32 {
    const LIGHT: [(u8, u8, u8); 16] = [
        (0x00, 0x00, 0x00), (0xC9, 0x1B, 0x00), (0x00, 0x8A, 0x00), (0xA6, 0x7F, 0x00), (0x02, 0x25, 0xC7), (0xB2, 0x00, 0xB2), (0x00, 0x8A, 0x9A), (0xB0, 0xB0, 0xB0),
        (0x68, 0x68, 0x68), (0xFF, 0x3B, 0x30), (0x2E, 0xB5, 0x2E), (0xC6, 0x9F, 0x00), (0x3A, 0x6E, 0xFF), (0xE0, 0x3C, 0xE0), (0x00, 0xB0, 0xC4), (0xFF, 0xFF, 0xFF),
    ];
    const DARK: [(u8, u8, u8); 16] = [
        (0x21, 0x22, 0x2C), (0xFF, 0x55, 0x55), (0x50, 0xFA, 0x7B), (0xF1, 0xFA, 0x8C), (0xBD, 0x93, 0xF9), (0xFF, 0x79, 0xC6), (0x8B, 0xE9, 0xFD), (0xF8, 0xF8, 0xF2),
        (0x62, 0x72, 0xA4), (0xFF, 0x6E, 0x6E), (0x69, 0xFF, 0x94), (0xFF, 0xFF, 0xA5), (0xD6, 0xAC, 0xFF), (0xFF, 0x92, 0xDF), (0xA4, 0xFF, 0xFF), (0xFF, 0xFF, 0xFF),
    ];
    match i {
        0..=15 => {
            let (r, g, b) = if dark { DARK[i as usize] } else { LIGHT[i as usize] };
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let n = i - 16;
            let v = |x: u8| if x == 0 { 0 } else { 55 + x * 40 };
            Color32::from_rgb(v(n / 36), v((n / 6) % 6), v(n % 6))
        }
        _ => {
            let g = 8 + (i - 232) * 10;
            Color32::from_rgb(g, g, g)
        }
    }
}

/// How many rows fit in `height` points, and the padding above them: `pad`
/// normally; less when the area is about one row high (a panel pulled
/// down), so that row is drawn whole instead of cut by the panel's edge.
fn fit_rows(height: f32, row_h: f32, pad: f32) -> (usize, f32) {
    let pad_y = ((height - row_h) / 2.0).clamp(0.0, pad);
    ((((height - 2.0 * pad_y) / row_h).floor() as usize).max(1), pad_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: a short terminal (the Agent chat panel pulled down) shows
    /// whole rows, never one cut in half. Input: heights of a 16 pt row
    /// with 6 pt padding. Expected: room → 6 pt pad; 20 pt → 1 row at 2 pt
    /// (its bottom at 18 ≤ 20); exactly one row → no pad; the row always
    /// ends inside the area when one fits.
    #[test]
    fn a_short_terminal_shows_whole_rows() {
        assert_eq!(fit_rows(200.0, 16.0, 6.0), (11, 6.0));
        assert_eq!(fit_rows(20.0, 16.0, 6.0), (1, 2.0));
        assert_eq!(fit_rows(16.0, 16.0, 6.0), (1, 0.0));
        for h in [16.0, 17.0, 20.0, 27.0, 28.0, 40.0, 100.0] {
            let (rows, pad) = fit_rows(h, 16.0, 6.0);
            assert!(pad + rows as f32 * 16.0 <= h + 0.01, "height {h}: {rows} rows from {pad} overflow");
        }
    }

    #[test]
    fn escape_codes_build_the_screen() {
        let mut t = TermView::new(20, 5);
        t.feed(b"hello\r\n\x1b[31mred\x1b[0m world\r\n");
        assert_eq!(t.screen_text(), "hello\nred world");
        // Clear and position: what vim / htop do.
        t.feed(b"\x1b[2J\x1b[3;5Hmid");
        assert_eq!(t.screen_text(), "\n\n    mid");
        assert_eq!(t.cursor(), (2, 7));
        // The alternate screen comes and goes with its own contents.
        t.feed(b"\x1b[?1049h\x1b[H\x1b[2Jfull");
        assert_eq!(t.screen_text(), "full");
        t.feed(b"\x1b[?1049l");
        assert_eq!(t.screen_text(), "\n\n    mid");
        // The program asks where the cursor is: the answer goes back.
        t.feed(b"\x1b[6n");
        let o = t.input_for(&[]);
        assert_eq!(o.input, b"\x1b[3;8R");
        // A title.
        t.feed(b"\x1b]0;deploy@web1: ~\x07");
        assert_eq!(t.title.as_deref(), Some("deploy@web1: ~"));
    }

    #[test]
    fn keys_become_what_programs_expect() {
        use egui::{Key, Modifiers};
        let k = |key, m| key_bytes(key, m, false).unwrap();
        assert_eq!(k(Key::Enter, Modifiers::NONE), b"\r");
        assert_eq!(k(Key::Backspace, Modifiers::NONE), b"\x7f");
        assert_eq!(k(Key::C, Modifiers::CTRL), [3]);
        assert_eq!(k(Key::D, Modifiers::CTRL), [4]);
        assert_eq!(k(Key::ArrowUp, Modifiers::NONE), b"\x1b[A");
        assert_eq!(key_bytes(Key::ArrowUp, Modifiers::NONE, true).unwrap(), b"\x1bOA", "application cursor keys (vim, less)");
        assert_eq!(k(Key::ArrowRight, Modifiers::CTRL), b"\x1b[1;5C");
        assert_eq!(k(Key::Delete, Modifiers::NONE), b"\x1b[3~");
        assert_eq!(k(Key::F5, Modifiers::NONE), b"\x1b[15~");
        assert_eq!(k(Key::Tab, Modifiers::SHIFT), b"\x1b[Z");
        // Paste: bracketed when the shell asked for it.
        let mut t = TermView::new(20, 5);
        assert_eq!(t.input_for(&[egui::Event::Paste("a\nb".into())]).input, b"a\rb");
        // Purpose: a program asking the background colour (OSC 11) gets the
        // editor's (Claude Code drew dark-on-dark panels in a light theme).
        t.feed(b"\x1b]11;?\x07");
        let reply = String::from_utf8_lossy(&t.input_for(&[]).input).into_owned();
        let bg = crate::theme::palette().editor_bg;
        assert!(reply.starts_with("\x1b]11;rgb:") && reply.contains(&format!("{:02x}{:02x}", bg.r(), bg.r())), "{reply:?}");
        // Purpose: words typed with an input method reach the shell (only raw keys did).
        assert_eq!(t.input_for(&[egui::Event::Ime(egui::ImeEvent::Commit("chữa".into())), egui::Event::Text(" ".into())]).input, "chữa ".as_bytes());
        // A word being composed is kept to be drawn, not sent; the commit sends it and clears it.
        let pre = |s: &str| egui::Event::Ime(egui::ImeEvent::Preedit { text: s.into(), active_range_chars: None });
        assert!(t.input_for(&[pre("du")]).input.is_empty() && t.preedit == "du");
        assert!(t.input_for(&[pre("dù")]).input.is_empty() && t.preedit == "dù");
        assert_eq!(t.input_for(&[egui::Event::Ime(egui::ImeEvent::Commit("dù".into()))]).input, "dù".as_bytes());
        assert!(t.preedit.is_empty());
        t.feed(b"\x1b[?2004h");
        assert_eq!(t.input_for(&[egui::Event::Paste("ls".into())]).input, b"\x1b[200~ls\x1b[201~");
    }
}

/// Modifier bits of an xterm mouse report: Shift 4, Meta (Alt) 8, Control 16.
fn mouse_mods(m: egui::Modifiers) -> u8 {
    (if m.shift { 4 } else { 0 }) + (if m.alt { 8 } else { 0 }) + (if m.ctrl { 16 } else { 0 })
}

/// One xterm mouse report for the program in the terminal: SGR (`ESC [ < b ; x ; y M/m`)
/// when it asked for it (mode 1006), else the original encoding (`ESC [ M` and three
/// bytes, release as button 3), which cannot say a column or row past 223.
/// `col` and `row` count from 0.
fn mouse_report(mode: TermMode, button: u8, col: usize, row: usize, pressed: bool) -> Vec<u8> {
    if mode.contains(TermMode::SGR_MOUSE) {
        format!("\x1b[<{};{};{}{}", button, col + 1, row + 1, if pressed { 'M' } else { 'm' }).into_bytes()
    } else {
        let b = if pressed { button } else { 3 + (button & !3) };
        let enc = |n: usize| (n.min(222) as u8) + 33;
        vec![0x1b, b'[', b'M', 32 + b, enc(col), enc(row)]
    }
}

#[cfg(test)]
mod mouse_tests {
    use super::*;

    /// Purpose: a program that asked for the mouse gets the click in the xterm
    /// form it asked for (Claude Code's ✕ could not be clicked: no report was
    /// ever sent). Input: a left press and release at column 10, row 3, in SGR
    /// mode and in the original mode; a wheel step down; Shift+left.
    /// Expected: `ESC[<0;11;4M` / `…m`; `ESC[M` + 32,43,36 then release 35;
    /// wheel 65; Shift adds 4.
    #[test]
    fn mouse_reports_in_both_encodings() {
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(mouse_report(sgr, 0, 10, 3, true), b"\x1b[<0;11;4M");
        assert_eq!(mouse_report(sgr, 0, 10, 3, false), b"\x1b[<0;11;4m");
        assert_eq!(mouse_report(sgr, 65, 0, 0, true), b"\x1b[<65;1;1M");
        let x10 = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(mouse_report(x10, 0, 10, 3, true), vec![0x1b, b'[', b'M', 32, 43, 36]);
        assert_eq!(mouse_report(x10, 0, 10, 3, false), vec![0x1b, b'[', b'M', 35, 43, 36]);
        assert_eq!(mouse_mods(egui::Modifiers { shift: true, ..Default::default() }), 4);
    }
}
