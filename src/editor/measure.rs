//! Where a line's characters are on the screen.
//!
//! Most lines are a grid: every letter as wide as `M`. A line with letters
//! of another width (Chinese, Japanese, Korean: 1.67 cells; Thai: each its
//! own, its marks none; emoji) is measured as egui draws it, so the caret, a
//! click and a selection are where the letters are.
//!
//! egui draws an Arabic word from the right but does not order the words of
//! a line that way (no bidi in egui 0.37). This follows what is drawn: inside
//! such a word the caret goes leftwards.

use super::expand_tabs;
use crate::buffer::MAX_DISPLAY_LINE;
use eframe::egui::{cache::FramePublisher, Color32, FontId, Galley, Ui};
use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// Characters drawn together, in one direction.
struct Run {
    chars: Range<usize>,
    from_right: bool,
    left: f32,
    width: f32,
    /// How far each caret of the run is from the side it starts at (one more
    /// than its characters). Empty: an Arabic word whose letters are not one
    /// shape each, measured when asked ([`Line::along`]).
    carets: Vec<f32>,
}

pub(super) struct Line<'a> {
    ui: &'a Ui,
    font: &'a FontId,
    char_w: f32,
    /// The whole line; what is drawn of it ([`head`]) is measured.
    raw: &'a str,
    m: Arc<Measured>,
}

/// The lines measured in this frame and the last: one still on the screen is
/// not measured again. By the hash of the text drawn, the font's size and the screen's.
type Known = FramePublisher<(u64, u32, u32), Arc<Measured>>;

#[derive(Default)]
struct Measured {
    /// Its characters.
    len: usize,
    /// With a tab, a column is not its display column: each one's.
    tabbed: Option<Vec<usize>>,
    /// As drawn (tabs expanded). Display columns are its characters.
    shown: Vec<char>,
    /// Empty: a grid.
    runs: Vec<Run>,
}

/// Longer than any word: an Arabic one of more letters is measured evenly.
const LONGEST_WORD: usize = 64;

/// The part of a line that is drawn. A line of 10 MB is not read, hashed or
/// given a table at each move of the mouse.
fn head(raw: &str) -> &str {
    if raw.len() <= MAX_DISPLAY_LINE {
        return raw;
    }
    raw.char_indices().nth(MAX_DISPLAY_LINE).map_or(raw, |(end, _)| &raw[..end])
}

/// Written from right to left: Hebrew, Arabic and their neighbours.
fn right_to_left(c: char) -> bool {
    matches!(c as u32, 0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

/// How wide a text is, by its letters' advances (their places are rounded to pixels).
fn width(galley: &Galley) -> f32 {
    galley.rows.iter().flat_map(|r| &r.row.glyphs).map(|g| g.advance_width).sum()
}

impl Measured {
    /// Its columns alone: a grid. `head`: the part drawn.
    fn columns(head: &str) -> Self {
        let len = if head.is_ascii() { head.len() } else { head.chars().count() };
        let tabbed = head.contains('\t').then(|| {
            let mut v = 0;
            let mut cols = Vec::with_capacity(len + 1);
            cols.push(0);
            for c in head.chars() {
                v += if c == '\t' { super::TAB - v % super::TAB } else { 1 };
                cols.push(v);
            }
            cols
        });
        Measured { len, tabbed, ..Default::default() }
    }

    fn of(ui: &Ui, font: &FontId, char_w: f32, head: &str) -> Self {
        let mut m = Self::columns(head);
        let shown: Vec<char> = expand_tabs(head).chars().take(MAX_DISPLAY_LINE).collect();
        let grid = ui.fonts_mut(|f| shown.iter().all(|&c| c.is_ascii() || (!right_to_left(c) && (f.glyph_width(font, c) - char_w).abs() < 0.01)));
        if grid {
            return m;
        }
        let (mut at, mut left) = (0, 0.0);
        while at < shown.len() {
            let kind = right_to_left(shown[at]);
            // (The joiners between Persian letters stay with them.)
            let end = (at..shown.len()).find(|&i| right_to_left(shown[i]) != kind && !(kind && matches!(shown[i], '\u{200C}' | '\u{200D}'))).unwrap_or(shown.len());
            let part = &shown[at..end];
            // A comma alone has no direction. (Digits do for egui, ١٢٣ too: it draws them 3 2 1.)
            let from_right = kind && part.iter().any(|c| c.is_alphanumeric());
            let galley = layout(ui, font, part.iter().collect());
            let carets = if from_right { word_carets(part, &galley) } else { carets(ui, font, part, &galley) };
            let width = carets.last().copied().unwrap_or_else(|| width(&galley));
            m.runs.push(Run { chars: at..end, from_right, left, width, carets });
            left += width;
            at = end;
        }
        m.shown = shown;
        m
    }
}

fn layout(ui: &Ui, font: &FontId, text: String) -> Arc<Galley> {
    ui.fonts_mut(|f| f.layout_no_wrap(text, font.clone(), Color32::WHITE))
}

/// The carets of characters drawn from the left.
fn carets(ui: &Ui, font: &FontId, chars: &[char], galley: &Galley) -> Vec<f32> {
    let mut x = 0.0;
    let mut out = Vec::with_capacity(chars.len() + 1);
    out.push(0.0);
    let glyphs = || galley.rows.iter().flat_map(|r| &r.row.glyphs);
    if glyphs().count() == chars.len() {
        for g in glyphs() {
            x += g.advance_width;
            out.push(x);
        }
        return out;
    }
    // A letter drawn as two shapes (Thai ำ): which glyph is whose is not
    // told, so each different letter, with its marks, is measured once.
    let text: String = chars.iter().collect();
    let mut known: HashMap<&str, Vec<f32>> = HashMap::new();
    for letter in text.graphemes(true) {
        let within = known.entry(letter).or_insert_with(|| letter.char_indices().map(|(i, c)| width(&layout(ui, font, letter[..i + c.len_utf8()].to_string()))).collect());
        out.extend(within.iter().map(|w| x + w));
        x += within[within.len() - 1];
    }
    out
}

/// The carets of a word drawn from the right, from its right side: known
/// when each letter is one shape. (egui lists the last letter first, and
/// then empty glyphs that stand for nothing.)
fn word_carets(chars: &[char], galley: &Galley) -> Vec<f32> {
    let n = chars.len();
    let glyphs: Vec<_> = galley.rows.iter().flat_map(|r| &r.row.glyphs).collect();
    let one_each = glyphs.len() >= n && glyphs[n..].iter().all(|g| g.advance_width == 0.0) && chars.iter().rev().zip(&glyphs).all(|(c, g)| *c == g.chr);
    if !one_each && n <= LONGEST_WORD {
        return vec![];
    }
    let even = width(galley) / n as f32;
    let mut x = 0.0;
    let mut out = vec![0.0];
    for i in (0..n).rev() {
        x += if one_each { glyphs[i].advance_width } else { even };
        out.push(x);
    }
    out
}

impl<'a> Line<'a> {
    pub fn new(ui: &'a Ui, font: &'a FontId, char_w: f32, raw: &'a str) -> Self {
        let head = head(raw);
        if head.is_ascii() {
            return Line { ui, font, char_w, raw, m: Arc::new(Measured::columns(head)) };
        }
        let key = (BuildHasherDefault::<DefaultHasher>::default().hash_one(head), font.size.to_bits(), ui.ctx().pixels_per_point().to_bits());
        let known = ui.memory_mut(|m| m.caches.cache::<Known>().get(&key).cloned());
        let m = known.unwrap_or_else(|| Arc::new(Measured::of(ui, font, char_w, head)));
        ui.memory_mut(|mem| mem.caches.cache::<Known>().set(key, m.clone()));
        Line { ui, font, char_w, raw, m }
    }

    /// How far `v` (within `r`) is from the side `r` starts at.
    fn along(&self, r: &Run, v: usize) -> f32 {
        if v >= r.chars.end {
            return r.width;
        }
        if let Some(x) = r.carets.get(v - r.chars.start) {
            return *x;
        }
        if v == r.chars.start {
            return 0.0;
        }
        // The word up to there, its last letter in the form it takes before another.
        let part = self.m.shown[r.chars.start..v].iter().chain(&['\u{200D}']).collect();
        width(&layout(self.ui, self.font, part)).min(r.width)
    }

    fn vcol(&self, col: usize) -> usize {
        if col > self.m.len && self.raw.len() > MAX_DISPLAY_LINE {
            // Past what is drawn: counted when asked.
            return super::vcol(self.raw, col);
        }
        let col = col.min(self.m.len);
        self.m.tabbed.as_ref().map_or(col, |cols| cols[col])
    }

    /// The line's end.
    pub fn end(&self) -> f32 {
        let vcols = self.vcol(usize::MAX);
        match self.m.runs.last() {
            Some(r) => r.left + r.width + (vcols - r.chars.end) as f32 * self.char_w,
            None => vcols as f32 * self.char_w,
        }
    }

    /// The caret before the `col`-th character: at the far side of the one before it.
    pub fn x(&self, col: usize) -> f32 {
        let v = self.vcol(col);
        let Some(last) = self.m.runs.last() else { return v as f32 * self.char_w };
        if v > last.chars.end {
            return last.left + last.width + (v - last.chars.end) as f32 * self.char_w;
        }
        let r = &self.m.runs[self.m.runs.partition_point(|r| r.chars.end < v)];
        if r.from_right { r.left + r.width - self.along(r, v) } else { r.left + self.along(r, v) }
    }

    /// The stretches the characters `from..to` cover, left to right (several
    /// where a part of an Arabic word is among them): those that reach into
    /// `seen`, the part of the line on the screen.
    pub fn stretches(&self, from: usize, to: usize, seen: &Range<f32>) -> Vec<(f32, f32)> {
        let on_screen = |s: &(f32, f32)| s.1 >= seen.start && s.0 <= seen.end;
        let (a, b) = (self.vcol(from), self.vcol(to));
        if !self.m.runs.iter().any(|r| r.from_right) {
            return Some((self.x(from), self.x(to))).filter(on_screen).into_iter().collect();
        }
        let mut out: Vec<(f32, f32)> = vec![];
        let first = self.m.runs.partition_point(|r| r.chars.end <= a);
        for r in self.m.runs[first..].iter().take_while(|r| r.chars.start < b).filter(|r| on_screen(&(r.left, r.left + r.width))) {
            let (a, b) = (self.along(r, a.max(r.chars.start)), self.along(r, b.min(r.chars.end)));
            let s = if r.from_right { (r.left + r.width - b, r.left + r.width - a) } else { (r.left + a, r.left + b) };
            match out.last_mut() {
                Some(o) if (o.1 - s.0).abs() < 0.5 => o.1 = s.1,
                _ => out.push(s),
            }
        }
        out.retain(on_screen);
        out
    }

    /// The display column at `x`: the nearest caret, or (`under`) the
    /// character there. May be past the line's end.
    pub fn vcol_at(&self, x: f32, under: bool) -> usize {
        let cells = |x: f32| if under { (x / self.char_w).floor() } else { (x / self.char_w).round() }.max(0.0) as usize;
        let Some(last) = self.m.runs.last() else { return cells(x) };
        if x >= last.left + last.width {
            return last.chars.end + cells(x - last.left - last.width);
        }
        let r = &self.m.runs[self.m.runs.partition_point(|r| r.left + r.width <= x)];
        let d = if r.from_right { r.left + r.width - x } else { x - r.left };
        // Where the caret may stand: not between a letter and its marks.
        let text: String = self.m.shown[r.chars.clone()].iter().collect();
        let mut stops = vec![r.chars.start];
        for g in text.graphemes(true) {
            stops.push(stops[stops.len() - 1] + g.chars().count());
        }
        let i = stops.partition_point(|&v| self.along(r, v) <= d).clamp(1, stops.len() - 1);
        let (a, b) = (stops[i - 1], stops[i]);
        if under || d - self.along(r, a) <= self.along(r, b) - d { a } else { b }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A letter of another width moves what follows it by its own width: the
    /// caret, a click and a selection agree with what is drawn.
    #[test]
    fn columns_follow_the_letters_drawn() {
        let ctx = eframe::egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let font = super::super::editor_font(20.0);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let char_w = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
            // Latin and Vietnamese: the grid, as before.
            let text = "\tTiếng Việt";
            let grid = Line::new(ui, &font, char_w, text);
            assert!(grid.m.runs.is_empty());
            assert_eq!((grid.x(1), grid.x(6)), (4.0 * char_w, 9.0 * char_w));
            assert_eq!(grid.vcol_at(char_w * 9.4, false), 9);
            // An emoji (another font, wider), a mark on its own letter, then Latin.
            let text = "a🙂e\u{301}b\tc";
            let line = Line::new(ui, &font, char_w, text);
            let all = ui.fonts_mut(|f| f.layout_no_wrap(expand_tabs(text), font.clone(), Color32::WHITE));
            let drawn: Vec<f32> = all.rows[0].row.glyphs.iter().map(|g| g.pos.x).collect();
            for (col, x) in drawn[..=5].iter().enumerate() {
                assert!((line.x(col) - x).abs() < 1.0, "column {col}: {} but drawn at {x}", line.x(col));
            }
            assert_eq!(line.vcol_at(line.x(2) - 1.0, true), 1, "the emoji is under the pointer up to its right side");
            assert_eq!(line.vcol_at(line.x(4), false), 4, "after the mark, not before it");
            assert_eq!(line.stretches(1, 2, &(0.0..1e6)), vec![(line.x(1), line.x(2))]);
            assert!(line.stretches(1, 2, &(line.x(3)..1e6)).is_empty(), "off the screen");
            assert!(line.vcol_at(line.end() + 5.0 * char_w, false) >= super::super::vcol(text, usize::MAX));
        });
        out.textures_delta.clear();
    }

    /// Purpose: a line of megabytes costs what is drawn of it, and its columns
    /// stay right past that. Input: 2.7 million characters with tabs, plain
    /// and with an accent at the start and at the end. Expected: a table no
    /// longer than what is drawn; the columns `vcol` counts, up to the end.
    #[test]
    fn a_line_of_megabytes_is_measured_as_far_as_it_is_drawn() {
        let ctx = eframe::egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let font = super::super::editor_font(13.0);
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let char_w = ui.fonts_mut(|f| f.glyph_width(&font, 'M'));
            let ascii = "ab\tcdefg\t".repeat(300_000);
            for text in [ascii.clone(), format!("ệ{ascii}"), format!("{ascii}ệ")] {
                let line = Line::new(ui, &font, char_w, &text);
                assert!(line.m.tabbed.as_ref().unwrap().len() <= MAX_DISPLAY_LINE + 1);
                let n = text.chars().count();
                for col in [0, 3, 7_999, 8_000, 8_001, 1_000_000, n, n + 5] {
                    assert_eq!(line.x(col), super::super::vcol(&text, col) as f32 * char_w, "column {col}");
                }
                assert_eq!(line.end(), line.x(n));
            }
        });
        out.textures_delta.clear();
    }
}
