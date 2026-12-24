//! Text with letters written from the right (Arabic, Hebrew) in the order it
//! is read: words from the right, numbers and Latin from the left.
//!
//! egui 0.37 shapes an Arabic word right but sets the words of a line down
//! from the left. The order comes from the Unicode bidirectional algorithm
//! (crate unicode-bidi); [`order`] gives a line as the pieces to draw one
//! after the other, each of which egui draws right.
//!
//! * The editor (src/editor/measure.rs) draws its lines that way itself, and
//!   knows where each letter is: caret, clicks, selections.
//! * Everything else — tabs, tree, console, status line, dialogs — is text
//!   egui has laid out: [`install`] puts it in order at the end of each frame,
//!   in one place. It keeps its place and width.
//!
//! Direction, as in IntelliJ: a stretch of text takes its own from its first
//! strong letter (the whole of a plain line, a string, a comment), the code
//! around it stays from the left, and lines start at the left edge. The
//! window's own text (a file name, a status) is always one from the left:
//! `العربية.txt` keeps its extension at the right, as in VS Code and Chrome.
//! But what is in the font of code (a diff, a command, a value), or marked as
//! code ([`mark`]), keeps the order it is written in, word by word: its
//! language is not known, and a guess would swap `cp`'s arguments. Only what
//! is marked as a program's output has its sentences read from the right.
//!
//! A character that is drawn as nothing changes no order ([`unseen`]): what is
//! read is what is written ("Trojan Source", CVE-2021-42574).

use eframe::egui::{self, cache::FramePublisher, emath::Vec2, text::{ByteIndex, LayoutJob, LayoutSection}, Align, Galley, LayerId, Rect, Shape, TextFormat};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::ops::Range;
use std::sync::Arc;
use unicode_bidi::{bidi_class, BidiClass, BidiDataSource, BidiInfo, Level};
use unicode_segmentation::UnicodeSegmentation;

/// Written from right to left: Hebrew, Arabic and their neighbours, Hanifi
/// Rohingya, Adlam. (Not U+061C, which is no letter: [`unseen`].)
pub fn right_to_left(c: char) -> bool {
    matches!(c as u32, 0x0590..=0x061B | 0x061D..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFE | 0x10D00..=0x10D3F | 0x1E900..=0x1E95F)
}

/// Characters drawn as nothing that would turn the text around them, or part
/// a word: the marks, embeddings, overrides and isolates of Unicode's
/// algorithm, and spaces of no width. They are left out before anything is
/// put in order, and out of what is drawn. (Not the joiners U+200C and
/// U+200D: they shape an Arabic word, and turn nothing.)
pub fn unseen(c: char) -> bool {
    matches!(c as u32, 0x00AD | 0x061C | 0x180E | 0x200B | 0x200E | 0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFEFF)
}

/// Is a line with `c` in it not to be drawn as egui does? U+061C alone turns
/// nothing here, but egui takes it for an Arabic letter: a text whose first
/// letter it is (`"<U+061C>10 20"`) would be drawn from the right.
pub fn turns(c: char) -> bool {
    right_to_left(c) || c == '\u{061C}'
}

/// Is there anything to put in order in `text`?
pub fn needed(text: &str) -> bool {
    // (The first bytes of those letters: other texts are not read further.)
    !text.is_ascii() && text.bytes().any(|b| matches!(b, 0xD6..=0xE0 | 0xEF | 0xF0)) && text.chars().any(turns)
}

/// Does `text` run from the right, by its first strong letter?
pub fn runs_from_right(text: &str) -> bool {
    text.chars()
        .find_map(|c| match InOneLine.bidi_class(c) {
            BidiClass::L => Some(false),
            BidiClass::R | BidiClass::AL => Some(true),
            _ => None,
        })
        .unwrap_or(false)
}

/// What Unicode says of each character, but for those that are not seen: they
/// are nothing, and what would end a paragraph or a column within a line
/// (U+2029, U+001F) is a sign like others.
struct InOneLine;

impl BidiDataSource for InOneLine {
    fn bidi_class(&self, c: char) -> BidiClass {
        match bidi_class(c) {
            _ if unseen(c) => BidiClass::BN,
            BidiClass::B => BidiClass::ON,
            BidiClass::S if c != '\t' => BidiClass::ON,
            class => class,
        }
    }
}

/// Where a text runs.
#[derive(Clone, Copy, PartialEq)]
pub enum Direction {
    /// As its first strong letter does.
    Own,
    FromLeft,
}

/// How egui is given a piece.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// From the left, as it is.
    Left,
    /// A word it draws from the right itself.
    Word,
    /// One Arabic digit: it would turn a number of several around.
    Digit,
    /// One letter or sign between words read from the right; a bracket there
    /// is drawn as the other one.
    Other(Option<char>),
}

/// Characters drawn together.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    /// Positions in the text, in characters.
    pub chars: Range<usize>,
    pub kind: Kind,
}

impl Kind {
    /// Read from the right: its first letter is its rightmost.
    pub fn from_right(self) -> bool {
        matches!(self, Kind::Word | Kind::Other(_))
    }
}

/// What egui is given for `chars`, a piece's letters.
pub fn drawn(kind: Kind, chars: &[char]) -> String {
    let seen = chars.iter().copied().filter(|c| !unseen(*c));
    match kind {
        // (Turned, with the marks on it.)
        Kind::Other(Some(turned)) => std::iter::once(turned).chain(seen.skip(1)).collect(),
        _ => seen.collect(),
    }
}

/// The pieces of `text`, one line without [`unseen`] characters, as they are
/// shown, the leftmost first; each is laid out on its own (a section of a job each).
pub fn order(text: &str, direction: Direction) -> Vec<Piece> {
    let base = (direction == Direction::FromLeft).then(Level::ltr);
    let info = BidiInfo::new_with_data_source(&InOneLine, text, base);
    // The character each byte is of.
    let mut nth = vec![0; text.len() + 1];
    let mut n = 0;
    for (i, c) in text.char_indices() {
        nth[i..i + c.len_utf8()].fill(n);
        n += 1;
    }
    nth[text.len()] = n;
    let mut out: Vec<Piece> = vec![];
    for para in &info.paragraphs {
        let (levels, runs) = info.visual_runs(para, para.range.clone());
        for run in runs {
            let from_right = levels[run.start].is_rtl();
            let first = out.len();
            for (at, letter) in text[run.clone()].grapheme_indices(true) {
                let at = run.start + at;
                let chars = nth[at]..nth[at + letter.len()];
                let c = letter.chars().next().unwrap_or(' ');
                let kind = match (from_right, right_to_left(c)) {
                    (false, false) => Kind::Left,
                    (false, true) => Kind::Digit,
                    (true, true) => Kind::Word,
                    (true, false) => Kind::Other(unicode_bidi_mirroring::get_mirrored(c)),
                };
                match out[first..].last_mut() {
                    Some(last) if last.kind == kind && matches!(kind, Kind::Left | Kind::Word) => last.chars.end = chars.end,
                    _ => out.push(Piece { chars, kind }),
                }
            }
            if from_right {
                out[first..].reverse();
            }
        }
    }
    out
}

/// The pieces of a line of several stretches (`parts`, one after the other),
/// each in its own direction and all from the left: code.
pub fn order_parts(letters: &[char], parts: &[Range<usize>]) -> Vec<Piece> {
    let mut out: Vec<Piece> = vec![];
    for part in parts.iter().filter(|p| !p.is_empty()) {
        let text: String = letters[(*part).clone()].iter().collect();
        let own = if needed(&text) { order(&text, Direction::Own) } else { vec![Piece { chars: 0..part.len(), kind: Kind::Left }] };
        for Piece { chars, kind } in own {
            let chars = part.start + chars.start..part.start + chars.end;
            match out.last_mut() {
                Some(last) if last.kind == Kind::Left && kind == Kind::Left && last.chars.end == chars.start => last.chars.end = chars.end,
                _ => out.push(Piece { chars, kind }),
            }
        }
    }
    out
}

/// `wrap.max_rows` of a job already in the order it is shown (as good as
/// none, and nothing a text can say of itself): [`install`] leaves it.
pub const IN_ORDER: usize = usize::MAX - 1;

/// How a text that is not the window's own words is read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reads {
    /// Each word where it is written. What is in the font of code is read so
    /// unmarked; a name of the code in the window's font needs the mark.
    Code,
    /// A program's output: words that follow each other are a sentence.
    Prose,
}

impl Reads {
    /// Its mark: a least height of the first row that no row is under. (Not
    /// one of `wrap`: a label sets that when it is shortened.)
    fn height(self) -> f32 {
        match self {
            Reads::Code => 0.001,
            Reads::Prose => 0.002,
        }
    }

    /// None: words of the window.
    fn of(job: &LayoutJob) -> Option<Self> {
        let marked = [Reads::Code, Reads::Prose].into_iter().find(|r| r.height() == job.first_row_min_height);
        marked.or_else(|| job.sections.iter().all(|s| s.format.font_id.family == egui::FontFamily::Monospace).then_some(Reads::Code))
    }
}

pub fn mark(job: &mut LayoutJob, reads: Reads) {
    job.first_row_min_height = reads.height();
}

/// `text`, code in the window's font, for a label or a button. (Not in
/// `horizontal_wrapped`: egui writes over the mark there.)
pub fn code(ui: &egui::Ui, text: egui::RichText) -> LayoutJob {
    let mut job = Arc::unwrap_or_clone(egui::WidgetText::from(text).into_layout_job(ui.style(), egui::FontSelection::Default, ui.text_valign()));
    mark(&mut job, Reads::Code);
    job
}

/// Is `c` part of a name or a number? (Marks and joiners are of their word.)
fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || matches!(bidi_class(c), BidiClass::NSM | BidiClass::BN)
}

/// The words of `letters`, and what is between them: signs written from the
/// right (`؛`) one by one, so that nothing between two of them is turned.
pub fn words(letters: &[char]) -> Vec<Range<usize>> {
    let alone = |c: char| !in_word(c) && right_to_left(c);
    let mut out = vec![];
    let mut from = 0;
    while from < letters.len() {
        let c = letters[from];
        let to = if alone(c) { from + 1 } else { (from..letters.len()).find(|&i| in_word(letters[i]) != in_word(c) || alone(letters[i])).unwrap_or(letters.len()) };
        out.push(from..to);
        from = to;
    }
    out
}

/// The same with each sentence in one: words from the right with no more than
/// spaces, numbers and full stops or commas between them. A tab or two spaces
/// end one: what follows is another column.
fn sentences(letters: &[char]) -> Vec<Range<usize>> {
    let stop = |c: char| matches!(c, '.' | '!' | '،' | '؛' | '؟');
    let parts = words(letters);
    let from_right = |p: &Range<usize>| in_word(letters[p.start]) && runs_from_right(&letters[p.clone()].iter().collect::<String>());
    let column = |p: &Range<usize>| letters[p.clone()].contains(&'\t') || letters[p.clone()].windows(2).any(|w| w[0].is_whitespace() && w[1].is_whitespace());
    let light = |p: &Range<usize>| !column(p) && letters[p.clone()].iter().all(|&c| c.is_whitespace() || c.is_numeric() || stop(c));
    let mut out = vec![];
    let mut k = 0;
    while k < parts.len() {
        let mut last = k;
        if from_right(&parts[k]) {
            for j in k + 1..parts.len() {
                if from_right(&parts[j]) && letters[parts[j].start - 1].is_whitespace() {
                    last = j;
                } else if !light(&parts[j]) {
                    break;
                }
            }
            // (Its own full stop.)
            while parts.get(last + 1).is_some_and(|p| right_to_left(letters[p.start]) && stop(letters[p.start])) {
                last += 1;
            }
        }
        out.push(parts[k].start..parts[last].end);
        k = last + 1;
    }
    out
}

/// Put `text` at the end of `job` in a section of its own ([`LayoutJob::append`]
/// joins it to the one before it when they look the same).
pub fn put(job: &mut LayoutJob, text: &str, leading_space: f32, format: TextFormat) {
    let start = job.text.len();
    job.text += text;
    job.sections.push(LayoutSection { leading_space, byte_range: ByteIndex(start)..ByteIndex(job.text.len()), format });
}

/// `job` without the characters that cannot be seen: egui would draw a text
/// from the right for one of them, its end on the first row.
fn all_seen(job: &LayoutJob) -> LayoutJob {
    let mut out = LayoutJob { text: String::new(), sections: vec![], ..job.clone() };
    for s in &job.sections {
        let text: String = job.text[s.byte_range.start.0..s.byte_range.end.0].chars().filter(|c| !unseen(*c)).collect();
        put(&mut out, &text, s.leading_space, s.format.clone());
    }
    out
}

/// A label's letters, for its rows: read once, however many they are.
struct Letters {
    /// Each with the section it is in.
    all: Vec<(char, usize)>,
    /// Each section's first.
    begins: Vec<usize>,
    /// Its looks, without its text.
    empty: LayoutJob,
    reads: Option<Reads>,
}

impl Letters {
    fn of(job: &LayoutJob) -> Self {
        let mut all = Vec::with_capacity(job.text.len());
        let mut begins = vec![0; job.sections.len()];
        let mut k = 0;
        for (i, (byte, c)) in job.text.char_indices().enumerate() {
            while k + 1 < job.sections.len() && byte >= job.sections[k].byte_range.end.0 {
                k += 1;
                begins[k] = i;
            }
            all.push((c, k));
        }
        let wrap = egui::text::TextWrapping { max_rows: IN_ORDER, ..egui::text::TextWrapping::no_max_width() };
        let empty = LayoutJob { wrap, break_on_newline: false, first_row_min_height: job.first_row_min_height, round_output_to_gui: job.round_output_to_gui, keep_trailing_whitespace: job.keep_trailing_whitespace, ..Default::default() };
        Letters { all, begins, empty, reads: Reads::of(job) }
    }

    /// The job that draws the characters `chars` (and `end` after them) in
    /// order. `sections`: the label's.
    fn in_order(&self, sections: &[LayoutSection], chars: &Range<usize>, end: Option<char>) -> LayoutJob {
        let mut letters = self.all[chars.clone()].to_vec();
        let seen: Vec<char> = letters.iter().map(|l| l.0).collect();
        let mut pieces = match self.reads {
            None => order(&seen.iter().collect::<String>(), Direction::FromLeft),
            Some(Reads::Code) => order_parts(&seen, &words(&seen)),
            Some(Reads::Prose) => order_parts(&seen, &sentences(&seen)),
        };
        if let Some(c) = end {
            let last = letters.last().or(self.all.get(chars.start)).map_or(0, |l| l.1);
            letters.push((c, last));
            pieces.push(Piece { chars: seen.len()..letters.len(), kind: Kind::Left });
        }
        let mut out = self.empty.clone();
        if chars.start > 0 {
            out.first_row_min_height = 0.0;
        }
        let first = letters.first().map_or(0, |l| l.1);
        let mut begun = vec![false; letters.last().map_or(0, |l| l.1) + 1 - first];
        for p in pieces {
            let mut at = p.chars.start;
            while at < p.chars.end {
                let k = letters[at].1;
                // (Only a piece from the left is cut where a colour changes: the others are one shape.)
                let to = if p.kind == Kind::Left { (at..p.chars.end).find(|&i| letters[i].1 != k).unwrap_or(p.chars.end) } else { p.chars.end };
                let part: Vec<char> = letters[at..to].iter().map(|l| l.0).collect();
                // The space before a section is before its first letter: on the
                // row that has it. (The row's own first: `starts`.)
                let opens = !std::mem::replace(&mut begun[k - first], true) && self.begins[k] > chars.start && self.begins[k] < chars.end;
                // (A word of which a part is marked, as found: all of it is.)
                let marked = letters[at..to].iter().map(|l| l.1).find(|&k| sections[k].format.background != egui::Color32::TRANSPARENT);
                put(&mut out, &drawn(p.kind, &part), if opens { sections[k].leading_space } else { 0.0 }, sections[marked.unwrap_or(k)].format.clone());
                at = to;
            }
        }
        out
    }
}

/// Where the text of the `i`-th row of `galley` starts: after the space before
/// it, on the first. (Not where its first glyph is: a dot egui sets beside its
/// letter.)
fn starts(galley: &Galley, i: usize) -> Vec2 {
    let job = &galley.job;
    let at = galley.rows[i].pos.to_vec2();
    let space = job.sections.first().map_or(0.0, |s| s.leading_space);
    // (Aligned otherwise, or a row that could not be broken: egui has moved it itself.)
    let there = i > 0 || job.halign != Align::LEFT || job.justify || (at.x - space).abs() < 1.0;
    if there { at } else { at + egui::vec2(space, 0.0) }
}

/// The characters each row of `galley` holds, and what egui added after them
/// (`…`). None: not told apart (a word cut in two on two rows): left as egui has it.
fn rows(ctx: &egui::Context, galley: &Galley) -> Option<Vec<(Range<usize>, Option<char>)>> {
    let job = &galley.job;
    if galley.rows.len() == 1 && !galley.elided {
        return (!job.text.contains('\n')).then(|| vec![(0..job.text.chars().count(), None)]);
    }
    let layout = |text: String, format: &TextFormat| ctx.fonts_mut(|f| f.layout_no_wrap(text, format.font_id.clone(), egui::Color32::WHITE));
    // egui does not say which letters a row holds, and lists more glyphs for
    // an Arabic word than it has letters: counted word by word.
    struct Word<'a> {
        chars: Range<usize>,
        glyphs: usize,
        /// One from the right, and its looks.
        text: Option<(String, &'a TextFormat)>,
    }
    let mut words: Vec<Word> = vec![];
    let mut at = 0;
    for s in &job.sections {
        let mut chars = job.text[s.byte_range.start.0..s.byte_range.end.0].chars().peekable();
        while let Some(c) = chars.next() {
            let start = at;
            at += 1;
            if !right_to_left(c) {
                words.push(Word { chars: start..at, glyphs: usize::from(c != '\n' || !job.break_on_newline), text: None });
                continue;
            }
            let mut word = String::from(c);
            while let Some(c) = chars.next_if(|c| right_to_left(*c) || matches!(c, '\u{200C}' | '\u{200D}')) {
                word.push(c);
                at += 1;
            }
            let glyphs = layout(word.clone(), &s.format).rows.iter().map(|r| r.row.glyphs.len()).sum();
            words.push(Word { chars: start..at, glyphs, text: Some((word, &s.format)) });
        }
    }
    let mut out = vec![];
    let mut next = words.iter().peekable();
    let mut from = 0;
    for (i, row) in galley.rows.iter().enumerate() {
        let cut = galley.elided && i + 1 == galley.rows.len();
        let end = job.wrap.overflow_character.filter(|_| cut);
        let glyphs = &row.row.glyphs[..row.row.glyphs.len().saturating_sub(usize::from(end.is_some()))];
        let mut used = 0;
        let mut to = from;
        while let Some(w) = next.next_if(|w| w.glyphs > 0 && w.glyphs <= glyphs.len() - used) {
            used += w.glyphs;
            to = w.chars.end;
        }
        if used < glyphs.len() && !cut {
            return None;
        }
        if used < glyphs.len()
            && let Some(Word { chars, text: Some((word, format)), .. }) = next.peek()
        {
            // egui has kept the end of this word (it lists its last letter
            // first): as much of its beginning as has room there.
            let left = glyphs[..used].iter().rev().find(|g| g.advance_width > 0.0).map_or_else(|| starts(galley, i).x - row.pos.x, |g| g.pos.x + g.advance_width);
            let right = row.row.glyphs.get(glyphs.len()).map_or(row.row.size.x, |g| g.pos.x);
            let parts: Vec<usize> = word.grapheme_indices(true).map(|(i, letter)| i + letter.len()).collect();
            let fit = parts.partition_point(|&end| layout(word[..end].into(), format).size().x <= right - left + 0.5);
            if fit > 0 {
                to = chars.start + word[..parts[fit - 1]].chars().count();
            }
        }
        out.push((from..to, end));
        from = to;
        // The line break itself.
        if row.ends_with_newline
            && let Some(w) = next.next_if(|w| w.glyphs == 0)
        {
            from = w.chars.end;
        }
    }
    Some(out)
}

/// A selection is painted into it (its letters are counted as egui has them).
fn selected(galley: &Galley) -> bool {
    let plain = galley.job.sections.iter().all(|s| s.format.underline.is_empty() && s.format.strikethrough.is_empty());
    plain && galley.rows.iter().any(|r| r.row.visuals.mesh.vertices.len() > r.row.visuals.glyph_vertex_range.end)
}

/// The texts put in order in this frame and the last, by what they are and the
/// screen's size: each row's place, and its text to lay out. (Not the text laid
/// out: egui empties its picture of letters when it is full, and a galley kept
/// from before shows others.)
type Known = FramePublisher<(u64, u32), Arc<Vec<(Vec2, LayoutJob)>>>;

/// Put `shape`'s text in order. `typing`: the field being typed in, if it is on this layer.
fn put_in_order(ctx: &egui::Context, shape: &mut Shape, typing: Option<Rect>) {
    let t = match shape {
        Shape::Vec(v) => return v.iter_mut().for_each(|s| put_in_order(ctx, s, typing)),
        Shape::Text(t) if needed(&t.galley.job.text) => t,
        _ => return,
    };
    // (A field's text begins left of it when it has scrolled.)
    let typed = typing.is_some_and(|r| r.shrink(1.0).intersects(t.galley.rect.translate(t.pos.to_vec2())));
    if t.galley.job.wrap.max_rows == IN_ORDER || typed || selected(&t.galley) {
        return;
    }
    let key = (BuildHasherDefault::<DefaultHasher>::default().hash_one(&*t.galley.job), t.galley.pixels_per_point.to_bits());
    let known = ctx.memory_mut(|m| m.caches.cache::<Known>().get(&key).cloned());
    let in_rows = known.unwrap_or_else(|| {
        let mut galley = t.galley.clone();
        if galley.job.text.contains(unseen) {
            galley = ctx.fonts_mut(|f| f.layout_job(all_seen(&galley.job)));
        }
        let letters = Letters::of(&galley.job);
        let rows = rows(ctx, &galley).unwrap_or_default().into_iter().enumerate();
        Arc::new(rows.map(|(i, (chars, end))| (starts(&galley, i), letters.in_order(&galley.job.sections, &chars, end))).collect())
    });
    ctx.memory_mut(|m| m.caches.cache::<Known>().set(key, in_rows.clone()));
    if in_rows.is_empty() {
        return;
    }
    let turn = egui::emath::Rot2::from_angle(t.angle);
    let drawn = in_rows.iter().map(|(at, job)| Shape::Text(egui::epaint::TextShape { pos: t.pos + turn * *at, galley: ctx.fonts_mut(|f| f.layout_job(job.clone())), ..t.clone() }));
    *shape = Shape::Vec(drawn.collect());
}

fn has_any(shape: &Shape) -> bool {
    match shape {
        Shape::Vec(v) => v.iter().any(has_any),
        Shape::Text(t) => needed(&t.galley.job.text),
        _ => false,
    }
}

struct InOrder;

impl egui::Plugin for InOrder {
    fn debug_name(&self) -> &'static str {
        "text from the right in order"
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
        if !layers.contains(&LayerId::background()) {
            layers.push(LayerId::background());
        }
        for layer in layers {
            // (Taken out first: laying out needs the context.)
            let found: Vec<(usize, Shape)> = ctx.graphics(|g| g.get(layer).map(|l| l.all_entries().enumerate().filter(|(_, s)| has_any(&s.shape)).map(|(i, s)| (i, s.shape.clone())).collect()).unwrap_or_default());
            if found.is_empty() {
                continue;
            }
            let typing = ctx.memory(|m| m.focused()).filter(|id| egui::text_edit::TextEditState::load(&ctx, *id).is_some()).and_then(|id| ctx.read_response(id)).filter(|r| r.layer_id == layer).map(|r| r.rect);
            for (i, mut shape) in found {
                put_in_order(&ctx, &mut shape, typing);
                ctx.graphics_mut(|g| {
                    if let Some(l) = g.get_mut(layer) {
                        l.mutate_shape(egui::layers::ShapeIdx(i), |s| s.shape = shape);
                    }
                });
            }
        }
    }
}

/// From now on every text `ctx` paints is shown in order.
///
/// Left as egui has it: a field being typed in (its caret is egui's) and a
/// text being selected.
pub fn install(ctx: &egui::Context) {
    ctx.add_plugin(InOrder);
}
