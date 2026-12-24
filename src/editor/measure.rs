//! Where a line's characters are on the screen.
//!
//! Most lines are a grid: every letter as wide as `M`. A line with letters
//! of another width (Chinese, Japanese, Korean: 1.67 cells; Thai: each its
//! own, its marks none; emoji) is measured as egui draws it, so the caret, a
//! click and a selection are where the letters are.
//!
//! A line with Arabic is drawn in the order it is read (src/bidi.rs), its
//! stretches of text ([`stretches_of_text`]) each on its own, as in IntelliJ:
//! code stays from the left. Between two letters of different directions the
//! caret has two places, after the one or before the other ([`Caret`]).

use super::{expand_tabs, Tok};
use crate::bidi::{self, Kind, Piece};
use crate::buffer::MAX_DISPLAY_LINE;
use crate::highlight::{highlight_line, Lang, Span, State};
use eframe::egui::{cache::FramePublisher, text::LayoutJob, Color32, FontId, Galley, TextFormat, Ui};
use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// Characters drawn together, in one direction.
struct Run {
    chars: Range<usize>,
    kind: Kind,
    left: f32,
    width: f32,
    /// How far each caret of the run is from the side it starts at (one more
    /// than its characters). Empty: an Arabic word whose letters are not one
    /// shape each, measured when asked ([`Line::along`]).
    carets: Vec<f32>,
}

/// How lines look: what measuring one needs to know.
#[derive(Clone, Copy)]
pub(super) struct Look<'a> {
    pub font: &'a FontId,
    /// The width of `M`.
    pub char_w: f32,
    pub lang: Lang,
}

/// A place of the caret in a line: before the display column `v`; `leans`: at
/// the side of the letter after it, not of the one before (they are apart
/// where an Arabic word meets Latin text).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Caret {
    pub v: usize,
    pub leans: bool,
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
    /// Empty: a grid. From the left to the right.
    runs: Vec<Run>,
    /// With letters written from the right: the run each character is in.
    /// Empty: there is one run, from the left.
    run_of: Vec<usize>,
    /// The line runs from the right: it is one stretch of text that does.
    runs_from_right: bool,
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

/// The stretches of a line that run each in its own direction, as IntelliJ
/// has them: a string, the text of a comment, a name of the code; the whole
/// of a line of plain text. The indentation and tabs stay from the left.
/// `spans`: its colours; `tabs`: which characters are cells of a tab.
fn stretches_of_text(shown: &[char], spans: &[Span], lang: Lang, tabs: &[bool]) -> Vec<Range<usize>> {
    // What each character is coloured as.
    let mut toks = vec![Tok::Text; shown.len()];
    let mut byte = 0;
    let mut spans = spans.iter().peekable();
    for (i, c) in shown.iter().enumerate() {
        while spans.next_if(|s| s.1 <= byte).is_some() {}
        if let Some(s) = spans.peek().filter(|s| s.0 <= byte) {
            toks[i] = s.2;
        }
        byte += c.len_utf8();
    }
    let whole = matches!(lang, Lang::Plain | Lang::Markdown);
    let prose = whole || matches!(lang, Lang::Log | Lang::Yaml | Lang::Toml | Lang::Properties | Lang::Xml | Lang::Http | Lang::Dockerfile);
    // Code: names and signs (a colour may change within a name: `عدد2`).
    let code = |i: usize| matches!(toks[i], Tok::Tag | Tok::Attr) || (!prose && !matches!(toks[i], Tok::String | Tok::Comment | Tok::Key));
    let mut out = vec![];
    let mut at = shown.iter().take_while(|c| c.is_whitespace()).count();
    out.push(0..at);
    while at < shown.len() {
        let end = (at..shown.len()).find(|&i| tabs[i] != tabs[at] || (!whole && toks[i] != toks[at] && !(code(i) && code(at)))).unwrap_or(shown.len());
        if toks[at] == Tok::Comment || lang == Lang::Markdown || (toks[at] == Tok::Text && prose && !whole) {
            // What opens it (`//`, `/*`, `#`, `-`, the `:` after a key) and what closes it are not its text.
            let opens = shown[at..end].iter().take_while(|c| c.is_ascii() && !c.is_alphanumeric() && !"([{\"'`".contains(**c)).count();
            let closes = shown[at + opens..end].iter().rev().take_while(|c| toks[at] == Tok::Comment && "*/-> ".contains(**c)).count();
            out.extend([at..at + opens, at + opens..end - closes, end - closes..end]);
        } else if toks[at] == Tok::String && !prose {
            // Its prefix (`$"`, `f"`) and the `#` after it stay at its sides.
            let opens = shown[at..end].iter().position(|c| matches!(c, '"' | '\'' | '`')).filter(|n| *n <= 3).unwrap_or(0);
            let closes = shown[at + opens..end].iter().rev().take_while(|c| **c == '#').count();
            out.extend([at..at + opens, at + opens..end - closes, end - closes..end]);
        } else if !whole && code(at) {
            out.extend(bidi::words(&shown[at..end]).into_iter().map(|w| at + w.start..at + w.end));
        } else {
            out.push(at..end);
        }
        at = end;
    }
    out
}

/// A line with letters from the right, as it is shown; does it run from the right?
fn pieces(shown: &[char], lang: Lang, state: State, tabs: &[bool]) -> (Vec<Piece>, bool) {
    // What is drawn as nothing has no say: put in order without it, and
    // counted with the character before it afterwards.
    let kept: Vec<usize> = (0..shown.len()).filter(|&i| !bidi::unseen(shown[i])).collect();
    let tabs: Vec<bool> = kept.iter().map(|&i| tabs[i]).collect();
    let seen: Vec<char> = kept.iter().map(|&i| shown[i]).collect();
    let place = |i: usize| if i == 0 { 0 } else { kept.get(i).copied().unwrap_or(shown.len()) };
    let text: String = seen.iter().collect();
    let mut spans = vec![];
    highlight_line(lang, &text, state, &mut spans);
    let parts = stretches_of_text(&seen, &spans, lang, &tabs);
    let mut out = bidi::order_parts(&seen, &parts);
    for p in &mut out {
        p.chars = place(p.chars.start)..place(p.chars.end);
    }
    if out.is_empty() {
        out.push(Piece { chars: 0..shown.len(), kind: Kind::Left });
    }
    // From the right: the one stretch that is not blank does.
    let mut texts = parts.iter().filter(|p| seen[(*p).clone()].iter().any(|c| !c.is_whitespace()));
    let from_right = match (texts.next(), texts.next()) {
        (Some(p), None) => bidi::runs_from_right(&seen[p.clone()].iter().collect::<String>()),
        _ => false,
    };
    (out, from_right)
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

    fn of(ui: &Ui, Look { font, char_w, lang }: Look, state: State, head: &str) -> Self {
        let mut m = Self::columns(head);
        let shown: Vec<char> = expand_tabs(head).chars().take(MAX_DISPLAY_LINE).collect();
        let grid = ui.fonts_mut(|f| shown.iter().all(|&c| c.is_ascii() || (!bidi::turns(c) && (f.glyph_width(font, c) - char_w).abs() < 0.01)));
        if grid {
            return m;
        }
        let pieces = if shown.iter().any(|c| bidi::turns(*c)) {
            let mut tabs = vec![false; shown.len()];
            for (c, cells) in head.chars().zip(m.tabbed.iter().flat_map(|cols| cols.windows(2))) {
                if c == '\t' {
                    tabs[cells[0].min(shown.len())..cells[1].min(shown.len())].fill(true);
                }
            }
            m.run_of = vec![0; shown.len()];
            let (pieces, from_right) = pieces(&shown, lang, state, &tabs);
            m.runs_from_right = from_right;
            pieces
        } else {
            vec![Piece { chars: 0..shown.len(), kind: Kind::Left }]
        };
        let mut left = 0.0;
        // Each different piece is measured once: spaces, and words that come again.
        let mut known: HashMap<(bool, String), (Vec<f32>, f32)> = HashMap::new();
        for (i, Piece { chars, kind }) in pieces.into_iter().enumerate() {
            if !m.run_of.is_empty() {
                m.run_of[chars.clone()].fill(i);
            }
            let all = &shown[chars.clone()];
            // (Without letters from the right the line is drawn as it is written.)
            let text = if m.run_of.is_empty() { all.iter().collect() } else { bidi::drawn(kind, all) };
            let (mut carets, width) = known
                .entry((kind == Kind::Word, text))
                .or_insert_with_key(|(word, text)| {
                    let part: Vec<char> = text.chars().collect();
                    let galley = layout(ui, font, text.clone());
                    let carets = if *word { word_carets(&part, &galley) } else { carets(ui, font, &part, &galley) };
                    let width = carets.last().copied().unwrap_or_else(|| width(&galley));
                    (carets, width)
                })
                .clone();
            if !m.run_of.is_empty() && !carets.is_empty() && all.iter().any(|c| bidi::unseen(*c)) {
                // One of no width beside each that is not drawn.
                let mut k = 0;
                carets = std::iter::once(carets[0]).chain(all.iter().map(|c| { k += usize::from(!bidi::unseen(*c)); carets[k] })).collect();
            }
            m.runs.push(Run { chars, kind, left, width, carets });
            left += width;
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
    /// `state`: what the line starts inside of (a comment, a string).
    pub fn new(ui: &'a Ui, look: Look<'a>, state: State, raw: &'a str) -> Self {
        let Look { font, char_w, lang } = look;
        let head = head(raw);
        if head.is_ascii() {
            return Line { ui, font, char_w, raw, m: Arc::new(Measured::columns(head)) };
        }
        let key = (BuildHasherDefault::<DefaultHasher>::default().hash_one((head, lang as u8, state)), font.size.to_bits(), ui.ctx().pixels_per_point().to_bits());
        let known = ui.memory_mut(|m| m.caches.cache::<Known>().get(&key).cloned());
        let m = known.unwrap_or_else(|| Arc::new(Measured::of(ui, look, state, head)));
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
        // The word up to there, its last letter in the form it takes before
        // another (not before a comma).
        let seen = |chars: Range<usize>| self.m.shown[chars].iter().copied().filter(|c| !bidi::unseen(*c));
        let joined = seen(v..r.chars.end).next().filter(|c| c.is_alphabetic()).map(|_| '\u{200D}');
        let part = seen(r.chars.start..v).chain(joined).collect();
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

    /// The run the display column `v` is in.
    fn run(&self, v: usize) -> &Run {
        &self.m.runs[self.m.run_of.get(v).copied().unwrap_or(0)]
    }

    /// The line's right side.
    pub fn end(&self) -> f32 {
        let vcols = self.vcol(usize::MAX);
        match self.m.runs.last() {
            Some(r) => r.left + r.width + (vcols - self.m.shown.len()) as f32 * self.char_w,
            None => vcols as f32 * self.char_w,
        }
    }

    /// The caret before the `col`-th character: at the side of the one before
    /// it that is read last.
    pub fn x(&self, col: usize) -> f32 {
        self.caret_x(Caret { v: self.vcol(col), leans: false })
    }

    /// The same, at the side of the `col`-th character itself.
    pub fn leaning_x(&self, col: usize) -> f32 {
        self.caret_x(Caret { v: self.vcol(col), leans: true })
    }

    fn caret_x(&self, Caret { v, leans }: Caret) -> f32 {
        let Some(last) = self.m.runs.last() else { return v as f32 * self.char_w };
        let n = self.m.shown.len();
        if v > n {
            return last.left + last.width + (v - n) as f32 * self.char_w;
        }
        let r = self.run(if v == 0 || (leans && v < n) { v } else { v - 1 });
        self.side(r, v)
    }

    /// Where the caret `v` of the run `r` is.
    fn side(&self, r: &Run, v: usize) -> f32 {
        if r.kind.from_right() { r.left + r.width - self.along(r, v) } else { r.left + self.along(r, v) }
    }

    /// The stretches the characters `from..to` cover, left to right (several
    /// where only a part of an Arabic line is among them): those that reach
    /// into `seen`, the part of the line on the screen.
    pub fn stretches(&self, from: usize, to: usize, seen: &Range<f32>) -> Vec<(f32, f32)> {
        let on_screen = |s: &(f32, f32)| s.1 >= seen.start && s.0 <= seen.end;
        if !self.reordered() {
            return Some((self.x(from), self.x(to))).filter(on_screen).into_iter().collect();
        }
        let (mut v, to) = (self.vcol(from), self.vcol(to).min(self.m.shown.len()));
        let mut parts: Vec<(f32, f32)> = vec![];
        // What is drawn as nothing has no place of its own, beside others.
        let nothing = |chars: Range<usize>| self.m.shown[chars].iter().all(|c| bidi::unseen(*c));
        let any = v < to && !nothing(v..to);
        while v < to {
            let r = self.run(v);
            if !(any && nothing(v..to.min(r.chars.end))) && on_screen(&(r.left, r.left + r.width)) {
                let (a, b) = (self.side(r, v), self.side(r, to.min(r.chars.end)));
                parts.push((a.min(b), a.max(b)));
            }
            v = r.chars.end;
        }
        parts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out: Vec<(f32, f32)> = vec![];
        for s in parts {
            match out.last_mut() {
                Some(o) if (o.1 - s.0).abs() < 0.5 => o.1 = s.1,
                _ => out.push(s),
            }
        }
        out.retain(on_screen);
        out
    }

    /// The same for what is boxed or underlined: where there is no letter
    /// among them, the place itself.
    pub fn marked(&self, from: usize, to: usize, seen: &Range<f32>) -> Vec<(f32, f32)> {
        if self.reordered() && self.vcol(from) >= self.vcol(to).min(self.m.shown.len()) {
            let x = self.x(from);
            return vec![(x, x)];
        }
        self.stretches(from, to, seen)
    }

    /// The display column at `x`: the nearest caret, or (`under`) the
    /// character there. May be past the line's end.
    pub fn vcol_at(&self, x: f32, under: bool) -> usize {
        let cells = |x: f32| if under { (x / self.char_w).floor() } else { (x / self.char_w).round() }.max(0.0) as usize;
        let Some(last) = self.m.runs.last() else { return cells(x) };
        let past = x - last.left - last.width;
        if past >= 0.0 && (under || !self.reordered()) {
            return self.m.shown.len() + cells(past);
        }
        let r = &self.m.runs[self.m.runs.partition_point(|r| r.left + r.width <= x).min(self.m.runs.len() - 1)];
        let d = if r.kind.from_right() { r.left + r.width - x } else { x - r.left };
        let stops = self.stops(r);
        let i = stops.partition_point(|&v| self.along(r, v) <= d).clamp(1, stops.len() - 1);
        let (a, b) = (stops[i - 1], stops[i]);
        if under || d - self.along(r, a) <= self.along(r, b) - d { a } else { b }
    }

    /// Where the caret may stand in `r`: not between a letter and its marks.
    fn stops(&self, r: &Run) -> Vec<usize> {
        let text: String = self.m.shown[r.chars.clone()].iter().collect();
        let mut stops = vec![r.chars.start];
        for g in text.graphemes(true) {
            stops.push(stops[stops.len() - 1] + g.chars().count());
        }
        stops
    }

    /// The caret nearest to `x`, at the side of the letter that is there.
    pub fn caret_at(&self, x: f32) -> Caret {
        let v = self.vcol_at(x, false);
        let away = |leans| (self.caret_x(Caret { v, leans }) - x).abs();
        Caret { v, leans: self.reordered() && away(true) + 0.01 < away(false) }
    }

    /// Does the line hold letters written from the right?
    pub fn reordered(&self) -> bool {
        !self.m.run_of.is_empty()
    }

    /// Does its text begin at its right side, and end at its left one?
    pub fn runs_from_right(&self) -> bool {
        self.m.runs_from_right
    }

    /// The caret at the other side of the letter to the right (or the left) of
    /// `x`, and whether that letter is read from the right. None: the line's side.
    pub fn beside(&self, x: f32, right: bool) -> Option<(Caret, bool)> {
        let runs = &self.m.runs;
        let r = if right { runs.iter().find(|r| r.left + r.width > x + 0.1) } else { runs.iter().rev().find(|r| r.left < x - 0.1) }?;
        let stops = self.stops(r).into_iter().map(|v| (v, self.side(r, v)));
        let (v, _) = if right { stops.filter(|s| s.1 > x + 0.1).min_by(|a, b| a.1.total_cmp(&b.1)) } else { stops.filter(|s| s.1 < x - 0.1).max_by(|a, b| a.1.total_cmp(&b.1)) }?;
        Some((Caret { v, leans: v == r.chars.start }, r.kind.from_right()))
    }

    /// The line as it is shown, coloured by `spans`, as far as it reaches
    /// into `seen` (from the line's left side all the same: the space before
    /// it is in the job); None: it is drawn as it is written. `shown`: the
    /// line, tabs expanded (what follows the part measured is put after it).
    pub fn job(&self, shown: &str, spans: &[Span], seen: &Range<f32>, format: impl Fn(Tok) -> TextFormat) -> Option<LayoutJob> {
        if !self.reordered() {
            return None;
        }
        // Where each character begins.
        let bytes: Vec<usize> = shown.char_indices().map(|(i, _)| i).chain([shown.len()]).collect();
        let n = self.m.shown.len().min(bytes.len() - 1);
        // The colour at a byte, and up to where.
        let colour = |byte: usize| spans.get(spans.partition_point(|s| s.1 <= byte)).filter(|s| s.0 <= byte).map_or((Tok::Text, usize::MAX), |s| (s.2, s.1));
        let mut job = LayoutJob::default();
        job.wrap.max_rows = bidi::IN_ORDER;
        let runs = &self.m.runs;
        let first = runs.partition_point(|r| r.left + r.width < seen.start);
        let right = runs.last().map_or(0.0, |r| r.left + r.width);
        // The space before the first one drawn.
        let mut space = runs.get(first).map_or(right, |r| r.left);
        let mut put = |text: &str, tok: Tok| {
            if !text.is_empty() {
                bidi::put(&mut job, text, std::mem::take(&mut space), format(tok));
            }
        };
        for r in runs[first..].iter().take_while(|r| r.left <= seen.end) {
            let (from, to) = (r.chars.start.min(n), r.chars.end.min(n));
            if r.kind != Kind::Left {
                // (A word is one shape: not cut where a colour changes.)
                put(&bidi::drawn(r.kind, &self.m.shown[from..to]), colour(bytes[from]).0);
                continue;
            }
            let mut at = from;
            while at < to {
                let (tok, end) = colour(bytes[at]);
                let next = (at + 1 + bytes[at + 1..to].partition_point(|b| *b < end)).min(to);
                put(&bidi::drawn(Kind::Left, &self.m.shown[at..next]), tok);
                at = next;
            }
        }
        if n + 1 < bytes.len() && right <= seen.end {
            put(&shown[bytes[n]..], Tok::Text);
        }
        if job.sections.is_empty() {
            // (All of it is off the screen.)
            bidi::put(&mut job, "", 0.0, format(Tok::Text));
        }
        Some(job)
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
            let grid = Line::new(ui, Look { font: &font, char_w, lang: Lang::Plain }, 0, text);
            assert!(grid.m.runs.is_empty());
            assert_eq!((grid.x(1), grid.x(6)), (4.0 * char_w, 9.0 * char_w));
            assert_eq!(grid.vcol_at(char_w * 9.4, false), 9);
            // An emoji (another font, wider), a mark on its own letter, then Latin.
            let text = "a🙂e\u{301}b\tc";
            let line = Line::new(ui, Look { font: &font, char_w, lang: Lang::Plain }, 0, text);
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
                let line = Line::new(ui, Look { font: &font, char_w, lang: Lang::Plain }, 0, &text);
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
