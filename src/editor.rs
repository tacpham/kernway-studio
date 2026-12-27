//! Custom virtualised code editor widget: only visible lines are laid out,
//! so cost per frame is independent of file size.
//!
//! # Why not `egui::TextEdit`?
//! `TextEdit` lays out the *whole* text every frame, which is fine for a form
//! field and hopeless for a 2 GB log. This widget instead asks the
//! [`Document`] only for the ~50 lines that are on screen, highlights them,
//! and paints them. Opening, scrolling and jumping cost the same for a 10-line
//! file and a 100-million-line file.
//!
//! # Scrolling without float precision loss
//! egui positions are `f32`. At ~16 million pixels an `f32` can no longer
//! represent every pixel, so line 20M of a big file would jitter or overlap.
//! The scroll position is therefore stored as an integer `top_line` plus a
//! fractional pixel offset `top_frac` within that line; only the small,
//! on-screen part is ever converted to `f32`. The scrollbars are custom for
//! the same reason (and to draw breakpoint / search markers on the track).
//!
//! # Frame pipeline (see the `// ----` sections in [`show`])
//! 1. **wheel / trackpad** – scroll, or emit [`EditorEvent::Zoom`] with Ctrl/⌘;
//! 2. **mouse** – caret, selection, word select; clicks in the gutter become
//!    breakpoint events (toggle, Alt/middle = enable/disable, right = edit);
//! 3. **keyboard** – editing, navigation, IME, undo/redo (only when focused);
//! 4. **keep cursor visible**, then **block comment state** – multi-line
//!    comments are resolved by scanning a bounded window above the viewport;
//! 5. **paint text**, **gutter** (line numbers, breakpoints, execution arrow)
//!    and **scrollbars**.
//!
//! The widget never talks to the debugger: it reports [`EditorEvent`]s and is
//! told what to draw through [`Decorations`]; the app wires both ends.

use crate::buffer::{Document, MAX_DISPLAY_LINE};
use crate::highlight::{highlight_line, Lang, Tok};
use crate::theme::palette;
use eframe::egui::{
    self, pos2, text::LayoutJob, vec2, Align2, Color32, CursorIcon, Event, EventFilter, FontId, ImeEvent, Key,
    Modifiers, Rect, Sense, Stroke, TextFormat, Ui,
};

mod actions;
mod measure;
pub use actions::{EditAct, block_comment, line_comment, run as run_edit_action};

pub const TAB: usize = 4;

pub type Pos = (usize, usize); // (line, char col)

#[derive(Default)]
pub struct EditorState {
    pub cursor: Pos,
    pub anchor: Option<Pos>,
    pub scroll_to_cursor: bool,
    /// Scroll so that this line is vertically centred.
    pub center_line: Option<usize>,
    /// Where ↑ ↓ and the page keys keep the caret, in cells (widths of `M`):
    /// not a column, which is elsewhere on a line with letters of another width.
    desired_cells: Option<f32>,
    /// The caret here stands at the letter after it (`measure::Caret`). Once
    /// the caret is anywhere else, this is nothing.
    leans: Option<Pos>,
    /// Block-comment state at the start of each line (prefix cache).
    block_state: Vec<crate::highlight::State>,
    block_state_version: u64,
    max_vcols: usize,
    pub find_match: Option<(usize, usize, usize)>,
    /// Every match of the find bar's query (line, column, length; sorted),
    /// drawn lighter than the current one, and marked on the scrollbar.
    pub find_all: Vec<(usize, usize, usize)>,
    pub request_focus: bool,
    /// The editor had the keyboard focus last frame.
    pub focused: bool,
    /// Where the caret was drawn last frame (screen), for popups (completion).
    pub caret_rect: Option<egui::Rect>,
    /// Go to this line once the (background) line index has reached it.
    pub pending_goto: Option<usize>,
    top_line: usize,
    top_frac: f32,
    scroll_x: f32,
    /// The word the pointer is on, since when, and whether Hover was sent.
    hover: Option<(Pos, f64, bool)>,
    /// A template / snippet being filled in: its tab stops (Tab, ⇧Tab, Enter, Esc).
    pub snippet: Option<SnippetSession>,
    /// Live and postfix templates of this file's language (set by the app;
    /// `crate::templates`), and the file's name without its extension.
    pub templates: Option<std::sync::Arc<Vec<crate::templates::Template>>>,
    pub file_stem: String,
    /// Extend Selection's steps, for Shrink Selection: (anchor, cursor) before each.
    sel_stack: Vec<(Option<Pos>, Pos)>,
}

/// The tab stops of an inserted template / snippet, as character indexes in
/// the document, kept up to date as the user types in them (IntelliJ's
/// template variables, VS Code's snippet session).
#[derive(Clone, Debug, Default)]
pub struct SnippetSession {
    /// In Tab order; the last one is `$0`, where the caret ends.
    stops: Vec<SnipStop>,
    cur: usize,
    /// The document's length and text version when last looked at.
    len: usize,
    version: u64,
}

#[derive(Clone, Debug, Default)]
struct SnipStop {
    /// The first is where the user types, the others mirror it.
    ranges: Vec<(usize, usize)>,
    choices: Vec<String>,
}

impl SnippetSession {
    /// The current stop's ranges as (line, column) pairs (for painting).
    pub fn current_ranges(&self, doc: &Document) -> Vec<(Pos, Pos)> {
        self.stops.get(self.cur).map(|s| s.ranges.iter().map(|&(a, b)| (doc.pos_of_char(a), doc.pos_of_char(b))).collect()).unwrap_or_default()
    }
    /// The other stops still to fill (for painting).
    pub fn other_ranges(&self, doc: &Document) -> Vec<(Pos, Pos)> {
        let n = self.stops.len().saturating_sub(1);
        self.stops.iter().enumerate().filter(|(i, _)| *i != self.cur && *i < n).flat_map(|(_, s)| s.ranges.first().map(|&(a, b)| (doc.pos_of_char(a), doc.pos_of_char(b)))).collect()
    }
}

fn doc_len(doc: &Document) -> usize {
    doc.rope().map(|r| r.len_chars()).unwrap_or(0)
}

/// Replace characters `from..to` with an expanded snippet and start filling
/// in its stops (one undo step). A snippet with only `$0` just puts the caret there.
pub fn insert_snippet(doc: &mut Document, st: &mut EditorState, from: usize, to: usize, e: &crate::snippet::Expanded, now: f64) {
    if doc.is_read_only() {
        return;
    }
    doc.checkpoint(0, now, st.cursor);
    let line = doc.pos_of_char(from).0;
    st.invalidate_from(line);
    doc.remove(from, to);
    doc.insert(from, &e.text);
    let stops: Vec<SnipStop> = e.stops.iter().map(|s| SnipStop { ranges: s.ranges.iter().map(|&(a, b)| (a + from, b + from)).collect(), choices: s.choices.clone() }).collect();
    st.anchor = None;
    st.desired_cells = None;
    st.scroll_to_cursor = true;
    if stops.len() <= 1 {
        let end = stops.first().and_then(|s| s.ranges.first()).map(|r| r.0).unwrap_or(from + e.text.chars().count());
        st.cursor = doc.pos_of_char(end);
        st.snippet = None;
        return;
    }
    st.snippet = Some(SnippetSession { stops, cur: 0, len: doc_len(doc), version: doc.version });
    snip_select(doc, st);
}

/// Select the current stop's text (or put the caret there when empty).
fn snip_select(doc: &Document, st: &mut EditorState) {
    let Some(s) = &st.snippet else { return };
    let Some(&(a, b)) = s.stops.get(s.cur).and_then(|x| x.ranges.first()) else { return };
    st.cursor = doc.pos_of_char(b);
    st.anchor = (a != b).then(|| doc.pos_of_char(a));
    st.scroll_to_cursor = true;
}

/// Tab / ⇧Tab: the next / previous stop; past the last one, the session ends at `$0`.
fn snip_move(doc: &Document, st: &mut EditorState, forward: bool) {
    let Some(s) = &mut st.snippet else { return };
    // Stops emptied by an edit around them are skipped.
    loop {
        if forward {
            s.cur += 1;
        } else if s.cur == 0 {
            break;
        } else {
            s.cur -= 1;
        }
        if s.cur >= s.stops.len() || !s.stops[s.cur].ranges.is_empty() {
            break;
        }
    }
    let last = s.stops.len() - 1;
    if s.cur >= last {
        let end = s.stops.last().and_then(|x| x.ranges.first()).map(|r| r.0);
        st.snippet = None;
        if let Some(e) = end {
            st.cursor = doc.pos_of_char(e);
            st.anchor = None;
        }
        return;
    }
    snip_select(doc, st);
}

/// After the keys: follow what was typed in the current stop (its end moves,
/// the stops after it shift, its mirrors get the same text); an edit
/// elsewhere ends the session.
fn snip_sync(doc: &mut Document, st: &mut EditorState) {
    let Some(mut s) = st.snippet.take() else { return };
    let len = doc_len(doc);
    // Typing over a selected placeholder can keep the length: the version tells.
    if doc.version == s.version {
        st.snippet = Some(s);
        return;
    }
    let delta = len as isize - s.len as isize;
    let caret = doc.char_idx(st.cursor.0, st.cursor.1);
    let Some(&(ps, pe)) = s.stops.get(s.cur).and_then(|x| x.ranges.first()) else { return };
    let new_end = pe as isize + delta;
    if caret < ps || new_end < ps as isize || caret as isize > new_end {
        return; // typed outside the stop: the template is done
    }
    let new_end = new_end as usize;
    for (k, stop) in s.stops.iter_mut().enumerate() {
        stop.ranges.retain_mut(|r| {
            if k == s.cur && *r == (ps, pe) {
                r.1 = new_end;
                true
            } else if r.0 >= pe {
                // After the edit: shifted.
                r.0 = (r.0 as isize + delta) as usize;
                r.1 = (r.1 as isize + delta) as usize;
                true
            } else {
                // Before it stays; inside the text just replaced (a nested stop) is gone.
                r.1 <= ps
            }
        });
    }
    // The mirrors (after the first range, where the user types) take its text.
    let text: String = doc.rope().map(|r| r.slice(ps..new_end).to_string()).unwrap_or_default();
    let n = text.chars().count();
    for i in 1..s.stops[s.cur].ranges.len() {
        let (a, b) = s.stops[s.cur].ranges[i];
        if b - a == n && doc.rope().is_some_and(|r| r.slice(a..b) == text.as_str()) {
            continue;
        }
        doc.remove(a, b);
        doc.insert(a, &text);
        let d = n as isize - (b - a) as isize;
        for (k, stop) in s.stops.iter_mut().enumerate() {
            for (j, r) in stop.ranges.iter_mut().enumerate() {
                if k == s.cur && j == i {
                    r.1 = a + n;
                } else if r.0 >= b {
                    r.0 = (r.0 as isize + d) as usize;
                    r.1 = (r.1 as isize + d) as usize;
                }
            }
        }
    }
    s.len = doc_len(doc);
    s.version = doc.version;
    st.invalidate_from(0);
    st.snippet = Some(s);
}

/// ↑ / ↓ on a stop with choices (`${1|a,b|}`): the previous / next choice.
fn snip_choice(doc: &mut Document, st: &mut EditorState, down: bool) -> bool {
    let Some(s) = &st.snippet else { return false };
    let Some(stop) = s.stops.get(s.cur) else { return false };
    let Some(&(a, b)) = stop.ranges.first() else { return false };
    if stop.choices.len() < 2 {
        return false;
    }
    let now: String = doc.rope().map(|r| r.slice(a..b).to_string()).unwrap_or_default();
    let i = stop.choices.iter().position(|c| *c == now).unwrap_or(0);
    let n = stop.choices.len();
    let next = stop.choices[if down { (i + 1) % n } else { (i + n - 1) % n }].clone();
    // Typed over the stop: the session follows (and its mirrors).
    st.anchor = Some(doc.pos_of_char(a));
    st.cursor = doc.pos_of_char(b);
    let sel = st.selection();
    if sel.is_some() {
        let (x, y) = (a, b);
        doc.remove(x, y);
    }
    doc.insert(a, &next);
    st.anchor = None;
    st.cursor = doc.pos_of_char(a + next.chars().count());
    snip_sync(doc, st);
    if let Some(s) = &st.snippet
        && let Some(&(a2, b2)) = s.stops.get(s.cur).and_then(|x| x.ranges.first())
    {
        st.anchor = Some(doc.pos_of_char(a2));
        st.cursor = doc.pos_of_char(b2);
    }
    true
}

/// Tab after an abbreviation or `expr.key`: expand the live / postfix template.
fn expand_template_at_caret(doc: &mut Document, st: &mut EditorState, lang: Lang, now: f64) -> bool {
    let Some(tpls) = st.templates.clone() else { return false };
    let (line, col) = st.cursor;
    let text = doc.line(line);
    let before: String = text.chars().take(col).collect();
    let base: String = text.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let unit = " ".repeat(crate::indent::unit(lang));
    let stem = st.file_stem.clone();
    let caret = doc.char_idx(line, col);
    if let Some((t, n)) = crate::templates::live_at(&tpls, &before) {
        let e = crate::templates::prepare(t, &crate::templates::Ctx { unit: &unit, base: &base, expr: "", selection: "", file_stem: &stem });
        insert_snippet(doc, st, caret - n, caret, &e, now);
        return true;
    }
    if let Some((t, start, expr)) = crate::templates::postfix_at(&tpls, &before) {
        let e = crate::templates::prepare(t, &crate::templates::Ctx { unit: &unit, base: &base, expr: &expr, selection: "", file_stem: &stem });
        insert_snippet(doc, st, doc.char_idx(line, start), caret, &e, now);
        return true;
    }
    false
}

/// Surround With: the selection (whole lines when it spans several) inside `t`.
pub fn surround_selection(doc: &mut Document, st: &mut EditorState, t: &crate::templates::Template, lang: Lang, now: f64) {
    let (a, b) = st.selection().unwrap_or((st.cursor, st.cursor));
    let multi = a.0 != b.0 || st.selection().is_none();
    let (from, to) = if multi {
        // Whole lines (a selection ending at column 0 stops on the line before).
        let last = if b.1 == 0 && b.0 > a.0 { b.0 - 1 } else { b.0 };
        (doc.char_idx(a.0, 0), doc.char_idx(last, doc.line_len(last)))
    } else {
        (doc.char_idx(a.0, a.1), doc.char_idx(b.0, b.1))
    };
    let selection: String = doc.rope().map(|r| r.slice(from..to).to_string()).unwrap_or_default();
    let first = doc.line(a.0);
    let base: String = first.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let unit = " ".repeat(crate::indent::unit(lang));
    // Whole lines: the template starts at the first line's indentation.
    let (from, selection) = if multi { (from + base.chars().count(), selection.trim_start().to_string()) } else { (from, selection) };
    let stem = st.file_stem.clone();
    let e = crate::templates::prepare(t, &crate::templates::Ctx { unit: &unit, base: &base, expr: &selection, selection: &selection, file_stem: &stem });
    insert_snippet(doc, st, from, to, &e, now);
}

/// How a breakpoint is drawn in the gutter (IntelliJ conventions):
/// filled = verified, hollow = not (yet) active, grey ring = disabled,
/// "?" badge = condition / pass count, diamond = logpoint (doesn't suspend).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BpLook {
    pub line: usize,
    pub verified: bool,
    pub enabled: bool,
    pub conditional: bool,
    pub log: bool,
}

pub struct Decorations<'a> {
    pub lang: Lang,
    pub breakpoints: &'a [BpLook],
    pub exec_line: Option<usize>,
    pub font_size: f32,
    /// Gutter badges: which lines read / write database tables (SQL files).
    pub marks: &'a [Mark],
    /// Faint notes after the end of a line (what a simulated run did there).
    pub hints: &'a [Hint],
    /// Errors and warnings (syntax, compile, language server): wavy underline
    /// under their range, ✕ / ⚠ in the gutter, marks on the scrollbar.
    pub problems: &'a [Problem],
    /// Show a problem's message when the pointer rests on its underline. Off
    /// where the app shows its own hover popup (problems + documentation).
    pub problem_tips: bool,
    /// The caret's line has a problem with quick fixes to ask for: a bulb in
    /// the gutter there, red for an error, amber for a warning (IntelliJ).
    pub bulb: Option<(usize, Severity)>,
    /// Git annotate (blame): one entry per line, drawn in a column left of the
    /// line numbers; empty = hidden.
    pub annotations: &'a [Annotation],
    /// Thin coloured stripes right of the line numbers, from modules (line,
    /// colour, tooltip): coverage, changed lines…; the first on a line wins.
    pub stripes: &'a [(usize, Color32, String)],
    /// Marks on the scrollbar's right edge, from modules (line, colour):
    /// lines never run by the tests…
    pub scroll_marks: &'a [(usize, Color32)],
}

/// How serious a problem is (LSP's DiagnosticSeverity, most serious first).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl Severity {
    /// LSP `DiagnosticSeverity` (1 = error … 4 = hint; missing = error).
    pub fn from_lsp(n: Option<u64>) -> Self {
        match n {
            Some(2) => Severity::Warning,
            Some(3) => Severity::Info,
            Some(4) => Severity::Hint,
            _ => Severity::Error,
        }
    }

    /// IntelliJ's colours: red errors, amber warnings, grey weak warnings.
    pub fn color(self) -> Color32 {
        match self {
            Severity::Error => palette().breakpoint,
            Severity::Warning => Color32::from_rgb(0xD9, 0xA3, 0x43),
            Severity::Info | Severity::Hint => palette().muted,
        }
    }
}

/// The sign of a problem, drawn (the UI fonts have no ✕ / ⚠): a red
/// circle with a white cross, an amber triangle with "!", a grey "i" circle.
pub fn paint_severity(painter: &egui::Painter, c: egui::Pos2, s: Severity, size: f32) {
    let r = size / 2.0;
    let col = s.color();
    let white = Stroke::new((size / 9.0).max(1.2), Color32::WHITE);
    match s {
        Severity::Error => {
            painter.circle_filled(c, r, col);
            let d = r * 0.42;
            painter.line_segment([c + vec2(-d, -d), c + vec2(d, d)], white);
            painter.line_segment([c + vec2(-d, d), c + vec2(d, -d)], white);
        }
        Severity::Warning => {
            painter.add(egui::Shape::convex_polygon(vec![c + vec2(0.0, -r), c + vec2(r, r * 0.85), c + vec2(-r, r * 0.85)], col, Stroke::NONE));
            painter.line_segment([c + vec2(0.0, -r * 0.35), c + vec2(0.0, r * 0.3)], white);
            painter.circle_filled(c + vec2(0.0, r * 0.6), white.width * 0.55, Color32::WHITE);
        }
        Severity::Info | Severity::Hint => {
            painter.circle_stroke(c, r - 0.5, Stroke::new(1.0, col));
            painter.line_segment([c + vec2(0.0, -r * 0.1), c + vec2(0.0, r * 0.5)], Stroke::new(1.2, col));
            painter.circle_filled(c + vec2(0.0, -r * 0.45), 0.8, col);
        }
    }
}

/// A light bulb (quick fixes, ⌥⏎ / Alt+Enter): red where there is a problem.
pub fn paint_bulb(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    p.circle_filled(c + vec2(0.0, -1.5), 4.5, color);
    p.rect_filled(Rect::from_center_size(c + vec2(0.0, 4.5), vec2(4.0, 3.0)), 1.0, color.gamma_multiply(0.8));
}

/// An error or warning in a file: 0-based lines, char columns; an empty
/// range marks the word at `col`; `end_col == usize::MAX` = to the end of the line.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub severity: Severity,
    pub message: String,
}

impl Problem {
    /// An error on a whole line (compile errors that give only a line).
    pub fn line(line: usize, message: impl Into<String>) -> Self {
        Problem { line, col: 0, end_line: line, end_col: usize::MAX, severity: Severity::Error, message: message.into() }
    }

    /// Its columns on line `i` of text `t` (None: not on that line).
    pub fn span_on(&self, i: usize, t: &str) -> Option<(usize, usize)> {
        if i < self.line || i > self.end_line {
            return None;
        }
        let chars: Vec<char> = t.chars().collect();
        let indent = chars.iter().take_while(|c| c.is_whitespace()).count();
        let a = if i == self.line && self.col != 0 { self.col.min(chars.len()) } else { indent.min(chars.len()) };
        let b = if i == self.end_line { self.end_col.min(chars.len()) } else { chars.len() };
        if b > a {
            return Some((a, b));
        }
        // Empty range: the word there, else one character.
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let (mut x, mut y) = (a, a);
        while x > 0 && chars.get(x - 1).is_some_and(|&c| word(c)) {
            x -= 1;
        }
        while chars.get(y).is_some_and(|&c| word(c)) {
            y += 1;
        }
        if y > x { Some((x, y)) } else { Some((a.min(chars.len().saturating_sub(1)), (a + 1).min(chars.len().max(1)))) }
    }
}

/// One line of the annotate column: "2026-11-27 Lan", shaded by age.
#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    /// 0-based.
    pub line: usize,
    pub text: String,
    /// Background: newer changes are stronger.
    pub shade: Color32,
    /// Hover: commit, author, date, message.
    pub tip: String,
}

/// A gutter badge: `R` (reads tables) or `W` (writes), with a tooltip.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    /// 0-based.
    pub line: usize,
    pub write: bool,
    pub tip: String,
}

/// An end-of-line note.
#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    /// 0-based.
    pub line: usize,
    pub text: String,
    pub color: Color32,
    /// A drawn mark before the text (e.g. ← read / → would write), so the
    /// direction doesn't depend on the font's arrow glyphs.
    pub icon: Option<crate::chrome::Icon>,
}

pub enum EditorEvent {
    ToggleBreakpoint(usize),
    /// Alt+click / middle-click on a breakpoint.
    ToggleBreakpointEnabled(usize),
    /// Right-click in the gutter: edit (or create) the breakpoint on this line.
    EditBreakpoint { line: usize, at: egui::Pos2 },
    /// Ctrl/⌘ + wheel or pinch over the editor: multiply font size by this factor.
    Zoom(f32),
    /// Right-click in the text: show the context menu here.
    Context(egui::Pos2),
    /// ⌘ / Ctrl + click: go to the declaration of what is under the caret.
    GotoDeclaration,
    /// Click in the annotate column: show that line's commit.
    Annotation(usize),
    /// Click on the light bulb: show the quick fixes.
    Bulb,
    /// The pointer rested on a word (its first char, and the screen point
    /// under it) — or, `None`, left the word it rested on.
    Hover(Option<(Pos, egui::Pos2)>),
}

impl EditorState {
    pub fn goto(&mut self, line: usize, col: usize) {
        self.cursor = (line, col);
        self.anchor = None;
        self.center_line = Some(line);
        self.desired_cells = None;
    }

    pub fn selection(&self) -> Option<(Pos, Pos)> {
        let a = self.anchor?;
        if a == self.cursor {
            return None;
        }
        Some(if a < self.cursor { (a, self.cursor) } else { (self.cursor, a) })
    }

    /// What `line` starts inside of (a comment, a string), as far as it is known.
    fn state_at(&self, line: usize) -> crate::highlight::State {
        self.block_state.get(line).copied().unwrap_or(crate::highlight::ST_NONE)
    }

    /// Where the caret is on its line, `at`.
    fn caret_x(&self, at: &measure::Line) -> f32 {
        if self.leans == Some(self.cursor) { at.leaning_x(self.cursor.1) } else { at.x(self.cursor.1) }
    }

    /// The caret has moved: coming back, it no longer leans.
    fn forget_lean(&mut self) {
        self.leans = self.leans.filter(|p| *p == self.cursor);
    }

    pub fn invalidate_from(&mut self, line: usize) {
        self.block_state.truncate(line + 1);
    }
}

/// Expand tabs; returns display string.
pub fn expand_tabs(s: &str) -> String {
    if !s.contains('\t') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    let mut v = 0;
    for c in s.chars() {
        if c == '\t' {
            let n = TAB - v % TAB;
            out.extend(std::iter::repeat_n(' ', n));
            v += n;
        } else {
            out.push(c);
            v += 1;
        }
    }
    out
}

fn vcol(s: &str, col: usize) -> usize {
    let mut v = 0;
    for c in s.chars().take(col) {
        v += if c == '\t' { TAB - v % TAB } else { 1 };
    }
    v
}

fn col_from_vcol(s: &str, target: usize) -> usize {
    let mut v = 0;
    for (i, c) in s.chars().enumerate() {
        let w = if c == '\t' { TAB - v % TAB } else { 1 };
        if target < v + w.div_ceil(2) {
            return i;
        }
        v += w;
    }
    s.chars().count()
}

fn char_class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        2
    } else if c.is_whitespace() {
        0
    } else {
        1
    }
}

/// Shared by the gutter and the Breakpoints list so both look the same.
pub fn paint_breakpoint(painter: &egui::Painter, c: egui::Pos2, b: &BpLook, red: Color32, grey: Color32, bg: Color32) {
    let r = 5.0;
    let col = if b.enabled { red } else { grey };
    let filled = b.enabled && b.verified;
    if b.log {
        let pts = vec![pos2(c.x, c.y - r - 0.5), pos2(c.x + r + 0.5, c.y), pos2(c.x, c.y + r + 0.5), pos2(c.x - r - 0.5, c.y)];
        if filled {
            painter.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
        } else {
            painter.add(egui::Shape::closed_line(pts, Stroke::new(1.5, col)));
        }
    } else if filled {
        painter.circle_filled(c, r, col);
    } else {
        painter.circle_stroke(c, r - 0.5, Stroke::new(1.5, col));
    }
    if b.conditional {
        // small "?" badge, bottom-right, like IntelliJ's conditional breakpoint
        let bc = pos2(c.x + 3.6, c.y + 3.6);
        painter.circle_filled(bc, 3.3, bg);
        painter.text(bc, Align2::CENTER_CENTER, "?", FontId::proportional(7.5), col);
    }
}

pub fn editor_font(size: f32) -> FontId {
    FontId::monospace(size)
}

pub fn show(ui: &mut Ui, id: impl egui::AsIdSalt, doc: &mut Document, st: &mut EditorState, deco: &Decorations) -> Vec<EditorEvent> {
    let mut events = vec![];
    st.forget_lean();
    let pal = palette();
    let font = editor_font(deco.font_size);
    let (row_h, char_w) = ui.fonts_mut(|f| (f.row_height(&font) + 3.0, f.glyph_width(&font, 'M')));
    let look = measure::Look { font: &font, char_w, lang: deco.lang };
    let lines = doc.line_count();
    let digits = (lines.max(1) as f64).log10() as usize + 1;
    let marks_w = if deco.marks.is_empty() && !deco.problems.iter().any(|p| p.severity <= Severity::Warning) { 0.0 } else { 16.0 };
    let annot_w = if deco.annotations.is_empty() {
        0.0
    } else {
        let widest = deco.annotations.iter().map(|a| a.text.chars().count()).max().unwrap_or(0).min(28);
        widest as f32 * char_w * 0.85 + 12.0
    };
    let gutter_w = digits.max(3) as f32 * char_w + 30.0 + marks_w + annot_w;
    let pad = 6.0;

    if st.block_state_version != doc.version {
        // Edits invalidate cache from the cursor line (conservative: from min(cursor, anchor)).
        let from = st.anchor.map_or(st.cursor.0, |a| a.0.min(st.cursor.0)).saturating_sub(1);
        st.invalidate_from(from);
        st.block_state_version = doc.version;
    }
    if let Some(l) = st.pending_goto {
        if l < lines {
            st.goto(l, 0);
            st.pending_goto = None;
        } else {
            ui.ctx().request_repaint();
        }
    }
    // Clamp cursor (file may have changed / undo).
    st.cursor.0 = st.cursor.0.min(lines.saturating_sub(1));
    st.cursor.1 = st.cursor.1.min(doc.line_len(st.cursor.0));

    let bg = pal.editor_bg;
    let sb = 12.0; // scrollbar thickness
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let base = ui.scope_id().with(id);
    let area = Rect::from_min_max(full.min, full.max - vec2(sb, sb));
    let resp = ui.interact(area, base.with("text"), Sense::click_and_drag());
    let painter_full = ui.painter_at(full);
    painter_full.rect_filled(full, 0.0, bg);

    // Vertical position is kept as (top_line: usize, top_frac: px) — never as one
    // big f32, which loses precision past ~16M px (≈ 800k lines).
    let view_rows = ((area.height() / row_h).floor() as usize).max(1);
    let max_top = if lines <= view_rows { 0 } else { lines - view_rows / 2 };
    let set_px = |st: &mut EditorState, px: f64| {
        let px = px.clamp(0.0, max_top as f64 * row_h as f64);
        st.top_line = (px / row_h as f64).floor() as usize;
        st.top_frac = (px - st.top_line as f64 * row_h as f64) as f32;
    };
    let cur_px = |st: &EditorState| st.top_line as f64 * row_h as f64 + st.top_frac as f64;
    if st.top_line > max_top {
        set_px(st, max_top as f64 * row_h as f64);
    }
    if let Some(l) = st.center_line.take() {
        set_px(st, (l as f64 - (view_rows / 2) as f64) * row_h as f64);
    }
    let content_w = gutter_w + pad + (st.max_vcols as f32 + 8.0) * char_w;
    let max_x = (content_w - area.width()).max(0.0);

    // ---------- wheel / trackpad ----------
    if ui.rect_contains_pointer(full) {
        // Ctrl/⌘ + wheel (and trackpad pinch) arrive as zoom, not scroll.
        let z = ui.input(|i| i.zoom_delta());
        if (z - 1.0).abs() > f32::EPSILON {
            events.push(EditorEvent::Zoom(z));
        }
        let d = ui.input(|i| i.smooth_scroll_delta);
        if d.y != 0.0 {
            set_px(st, cur_px(st) - d.y as f64);
        }
        if d.x != 0.0 {
            st.scroll_x = (st.scroll_x - d.x).clamp(0.0, max_x);
        }
    }

    let text_x0 = |st: &EditorState| area.min.x + gutter_w + pad - st.scroll_x;
    let gutter_rect = Rect::from_min_max(area.min, pos2(area.min.x + gutter_w, area.max.y));

    // ---------- mouse ----------
    let leans = std::cell::Cell::new(None);
    let pos_at = |p: egui::Pos2, doc: &Document, st: &EditorState| -> Pos {
        let rows = ((p.y - area.min.y + st.top_frac) / row_h).floor();
        let line = if rows < 0.0 { st.top_line.saturating_sub(1) } else { st.top_line + rows as usize };
        let line = line.min(lines.saturating_sub(1));
        let text = doc.line(line);
        let at = measure::Line::new(ui, look, st.state_at(line), &text).caret_at(p.x - text_x0(st));
        let pos = (line, col_from_vcol(&text, at.v));
        leans.set(at.leans.then_some(pos));
        pos
    };
    if let Some(p) = resp.interact_pointer_pos() {
        let in_gutter = p.x < gutter_rect.max.x;
        let in_annot = p.x < area.min.x + annot_w;
        if in_annot && resp.clicked() {
            events.push(EditorEvent::Annotation(pos_at(p, doc, st).0));
        } else if in_annot && resp.secondary_clicked() {
            events.push(EditorEvent::Context(p));
        } else if in_gutter && (resp.clicked() || resp.secondary_clicked() || resp.middle_clicked()) {
            let line = pos_at(p, doc, st).0;
            let alt = ui.input(|i| i.modifiers.alt);
            let has = deco.breakpoints.iter().any(|b| b.line == line);
            if resp.secondary_clicked() {
                events.push(EditorEvent::EditBreakpoint { line, at: p });
            } else if has && (alt || resp.middle_clicked()) {
                events.push(EditorEvent::ToggleBreakpointEnabled(line));
            } else if resp.clicked() {
                events.push(EditorEvent::ToggleBreakpoint(line));
            }
        } else if !in_gutter && resp.secondary_clicked() {
            // Right-click: caret there (unless inside the selection), then the menu.
            let pos = pos_at(p, doc, st);
            let inside = st.selection().is_some_and(|(a, b)| pos >= a && pos <= b);
            if !inside {
                st.cursor = pos;
                st.anchor = None;
            }
            events.push(EditorEvent::Context(p));
        } else if !in_gutter || resp.dragged() {
            let pos = pos_at(p, doc, st);
            let shift = ui.input(|i| i.modifiers.shift);
            if resp.clicked() && ui.input(|i| i.modifiers.command) {
                st.cursor = pos;
                st.anchor = None;
                events.push(EditorEvent::GotoDeclaration);
            } else if resp.drag_started() || resp.clicked() || (resp.is_pointer_button_down_on() && !resp.dragged()) {
                if resp.double_clicked() {
                    let text = doc.line(pos.0);
                    let chars: Vec<char> = text.chars().collect();
                    let cls = chars.get(pos.1).map(|&c| char_class(c)).unwrap_or(0);
                    let mut a = pos.1;
                    while a > 0 && char_class(chars[a - 1]) == cls {
                        a -= 1;
                    }
                    let mut b = pos.1;
                    while b < chars.len() && char_class(chars[b]) == cls {
                        b += 1;
                    }
                    st.anchor = Some((pos.0, a));
                    st.cursor = (pos.0, b);
                } else if !resp.dragged() || resp.drag_started() {
                    if shift {
                        st.anchor.get_or_insert(st.cursor);
                    } else {
                        st.anchor = Some(pos);
                    }
                    st.cursor = pos;
                }
                st.desired_cells = None;
            } else if resp.dragged() {
                st.cursor = pos;
                // Auto-scroll when dragging a selection past the edges.
                if p.y < area.min.y || p.y > area.max.y || p.x > area.max.x || p.x < gutter_rect.max.x {
                    st.scroll_to_cursor = true;
                    ui.ctx().request_repaint();
                }
            }
            resp.request_focus();
        }
        st.leans = leans.get();
    }
    if resp.hovered() {
        let over_gutter = ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| p.x < gutter_rect.max.x);
        ui.ctx().set_cursor_icon(if over_gutter { CursorIcon::PointingHand } else { CursorIcon::Text });
    }
    // ---------- pointer resting on a word: Hover ----------
    let rest = ui.input(|i| (i.pointer.hover_pos(), i.pointer.any_down(), i.modifiers.command || i.modifiers.alt, i.time));
    let word_here = match rest {
        (Some(p), false, false, _) if resp.hovered() && p.x >= gutter_rect.max.x && area.contains(p) => {
            let rows = ((p.y - area.min.y + st.top_frac) / row_h).floor();
            let line = st.top_line + rows.max(0.0) as usize;
            (line < lines)
                .then(|| doc.line(line))
                .and_then(|t| {
                    let v = measure::Line::new(ui, look, st.state_at(line), &t).vcol_at(p.x - text_x0(st), true);
                    let chars: Vec<char> = expand_tabs(&t).chars().collect();
                    // Any character but blanks: problems also sit on `=`, `;`, `}`.
                    chars.get(v).filter(|c| !c.is_whitespace()).map(|c| {
                        let word = |c: &char| c.is_alphanumeric() || *c == '_';
                        let col = col_from_vcol(&t, v);
                        let raw: Vec<char> = t.chars().collect();
                        let mut a = col.min(raw.len());
                        // A name: from its first character (one hover per name).
                        while word(c) && a > 0 && raw.get(a - 1).is_some_and(word) {
                            a -= 1;
                        }
                        ((line, a), pos2(p.x, area.min.y - st.top_frac + (line - st.top_line) as f32 * row_h + row_h))
                    })
                })
        }
        _ => None,
    };
    match (word_here, st.hover) {
        (Some((w, at)), Some((h, since, sent))) if h == w => {
            if !sent {
                if rest.3 - since >= 0.5 {
                    events.push(EditorEvent::Hover(Some((w, at))));
                    st.hover = Some((h, since, true));
                } else {
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(0.5 - (rest.3 - since)));
                }
            }
        }
        (w, old) => {
            if old.is_some_and(|o| o.2) {
                events.push(EditorEvent::Hover(None));
            }
            st.hover = w.map(|(w, _)| (w, rest.3, false));
            if w.is_some() {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
            }
        }
    }
    if st.request_focus {
        resp.request_focus();
        st.request_focus = false;
    }

    // ---------- keyboard ----------
    let focused = resp.has_focus();
    st.focused = focused;
    if focused {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                resp.id,
                // Esc stays with the editor while a template is filled in.
                EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: st.snippet.is_some() },
            )
        });
        handle_keys(ui, doc, st, view_rows.saturating_sub(1).max(1), look);
        snip_sync(doc, st);
    }
    let lines = doc.line_count();

    // ---------- keep cursor visible ----------
    if st.scroll_to_cursor {
        let cl = st.cursor.0;
        if cl < st.top_line || (cl == st.top_line && st.top_frac > 0.0) {
            set_px(st, cl as f64 * row_h as f64);
        } else if cl + 1 >= st.top_line + view_rows {
            set_px(st, (cl + 1) as f64 * row_h as f64 - area.height() as f64 + 2.0);
        }
        let cx = st.caret_x(&measure::Line::new(ui, look, st.state_at(cl), &doc.line(cl)));
        let vis_w = area.width() - gutter_w - pad;
        if cx < st.scroll_x {
            st.scroll_x = (cx - 4.0 * char_w).max(0.0);
        } else if cx > st.scroll_x + vis_w - 2.0 * char_w {
            st.scroll_x = cx - vis_w + 6.0 * char_w;
        }
        st.scroll_to_cursor = false;
    }

    let first = st.top_line.min(lines.saturating_sub(1));
    let last = (first + view_rows + 2).min(lines);
    let line_y = |st: &EditorState, i: usize| area.min.y - st.top_frac + (i - first) as f32 * row_h;
    let tx0 = text_x0(st);
    let painter = ui.painter_at(area);

    // ---------- block comment state up to `last` ----------
    if deco.lang.has_block_comments() && doc.rope().is_some() {
        if st.block_state.is_empty() {
            st.block_state.push(crate::highlight::ST_NONE);
        }
        let mut spans = vec![];
        while st.block_state.len() <= last.min(lines) {
            let i = st.block_state.len() - 1;
            let s = *st.block_state.last().unwrap();
            let text = doc.line(i);
            let end = highlight_line(deco.lang, &text, s, &mut spans);
            st.block_state.push(end);
        }
    }

    // ---------- paint text ----------
    // The part of the lines on the screen.
    let seen = st.scroll_x - pad..st.scroll_x + area.width();
    let sel = st.selection();
    let mut spans = vec![];
    let sel_color = pal.selection;
    let cur_line_bg = pal.current_line;
    let exec_bg = pal.exec_line;
    // A template being filled in: its stops, boxed (IntelliJ).
    let snip_cur = st.snippet.as_ref().map(|s| s.current_ranges(doc)).unwrap_or_default();
    let snip_other = st.snippet.as_ref().map(|s| s.other_ranges(doc)).unwrap_or_default();
    for i in first..last {
        let y = line_y(st, i);
        let raw = doc.line(i);
        let raw = if raw.len() > MAX_DISPLAY_LINE {
            let cut = raw.char_indices().nth(MAX_DISPLAY_LINE).map_or(raw.len(), |(b, _)| b);
            std::borrow::Cow::Owned(format!("{} …[{} bytes]", &raw[..cut], raw.len()))
        } else {
            raw
        };
        let at = measure::Line::new(ui, look, st.state_at(i), &raw);
        let line_rect = Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), row_h));
        if deco.exec_line == Some(i) {
            painter.rect_filled(line_rect, 0.0, exec_bg);
        } else if i == st.cursor.0 && focused {
            painter.rect_filled(line_rect, 0.0, cur_line_bg);
        }
        if let Some((a, b)) = sel
            && i >= a.0
            && i <= b.0
        {
            let mut parts = at.stretches(if i == a.0 { a.1 } else { 0 }, if i == b.0 { b.1 } else { usize::MAX }, &seen);
            if i != b.0 {
                // The line's end is selected too.
                match parts.last_mut() {
                    Some(p) if (p.1 - at.end()).abs() < 0.5 => p.1 += char_w,
                    _ => parts.push((at.end(), at.end() + char_w)),
                }
            }
            for (x0, x1) in parts {
                painter.rect_filled(Rect::from_min_max(pos2(tx0 + x0, y), pos2(tx0 + x1, y + row_h)), 2.0, sel_color);
            }
        }
        for (k, &(a, b)) in snip_cur.iter().chain(snip_other.iter()).enumerate() {
            if a.0 > i || b.0 < i {
                continue;
            }
            let (w, col) = if k < snip_cur.len() { (1.5, pal.accent) } else { (1.0, pal.muted.gamma_multiply(0.7)) };
            for (x0, x1) in at.marked(if a.0 == i { a.1 } else { 0 }, if b.0 == i { b.1 } else { usize::MAX }, &seen) {
                let r = Rect::from_min_max(pos2(tx0 + x0 - 1.0, y + 1.0), pos2(tx0 + x1 + 1.0, y + row_h - 1.0));
                painter.rect_stroke(r, 2.0, egui::Stroke::new(w, col), egui::StrokeKind::Outside);
            }
        }
        // The other matches of the query on this line (IntelliJ: all highlighted).
        let first = st.find_all.partition_point(|m| m.0 < i);
        for &(_, fc, flen) in st.find_all[first..].iter().take_while(|m| m.0 == i) {
            if st.find_match.is_some_and(|m| m == (i, fc, flen)) {
                continue;
            }
            for (x0, x1) in at.stretches(fc, fc + flen, &seen) {
                painter.rect_filled(Rect::from_min_max(pos2(tx0 + x0, y), pos2(tx0 + x1, y + row_h)), 2.0, pal.find_match.gamma_multiply(0.45));
            }
        }
        if let Some((fl, fc, flen)) = st.find_match
            && fl == i
        {
            for (x0, x1) in at.stretches(fc, fc + flen, &seen) {
                painter.rect_filled(Rect::from_min_max(pos2(tx0 + x0, y), pos2(tx0 + x1, y + row_h)), 2.0, pal.find_match);
            }
        }
        let shown = expand_tabs(&raw);
        st.max_vcols = st.max_vcols.max((at.end() / char_w).ceil() as usize);
        highlight_line(deco.lang, &shown, st.state_at(i), &mut spans);
        let format = |t: Tok| TextFormat { font_id: font.clone(), color: pal.tok(t), italics: pal.italic(t), ..Default::default() };
        let job = at.job(&shown, &spans, &seen, format);
        let mut job = job.unwrap_or_else(|| {
            let mut job = LayoutJob::default();
            for &(a, b, t) in &spans {
                if a < b && b <= shown.len() && shown.is_char_boundary(a) && shown.is_char_boundary(b) {
                    job.append(&shown[a..b], 0.0, format(t));
                }
            }
            job
        });
        if job.sections.is_empty() {
            job.append(&shown, 0.0, TextFormat::simple(font.clone(), pal.tok(Tok::Text)));
        }
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        painter.galley(pos2(tx0, y + (row_h - galley.size().y) / 2.0), galley, pal.tok(Tok::Text));
        // Problems: wavy underline under their range (least serious first, so errors are on top).
        let mut here: Vec<(&Problem, (usize, usize))> = deco.problems.iter().filter_map(|p| Some((p, p.span_on(i, &raw)?))).collect();
        here.sort_by_key(|h| std::cmp::Reverse(h.0.severity));
        // (Several parts of one where letters from the right are among them.)
        let parts = here.iter().flat_map(|(p, (a, b))| at.marked(*a, *b, &seen).into_iter().map(move |part| (p, part)));
        for (k, (p, (x0, x1))) in parts.enumerate() {
            let (x0, x1) = (tx0 + x0, tx0 + x1);
            let yb = y + row_h - 2.0;
            let color = p.severity.color();
            if p.severity == Severity::Hint {
                // A weak hint: dotted.
                let mut x = x0;
                while x < x1 {
                    painter.line_segment([pos2(x, yb + 0.5), pos2((x + 1.5).min(x1), yb + 0.5)], Stroke::new(1.0, color));
                    x += 3.0;
                }
            } else {
                let mut pts = vec![];
                let mut x = x0;
                let mut up = true;
                while x <= x1.max(x0 + 3.0) {
                    pts.push(pos2(x, if up { yb - 1.5 } else { yb + 1.0 }));
                    x += 3.0;
                    up = !up;
                }
                painter.add(egui::Shape::line(pts, Stroke::new(1.0, color)));
            }
            if deco.problem_tips {
                let hover = ui.interact(Rect::from_min_max(pos2(x0, y), pos2(x1, y + row_h)), base.with(("problem", i, k)), Sense::hover());
                hover.on_hover_text(&p.message);
            }
        }
        // Several notes on one line (a debugger's values, the SQL simulator's
        // "← read CUSTOMERS"…) follow each other instead of being drawn on
        // top of each other.
        let mut x = tx0 + at.end() + 3.0 * char_w;
        for h in deco.hints.iter().filter(|h| h.line == i) {
            let f = FontId::proportional((deco.font_size * 0.85).max(8.0));
            if let Some(icon) = h.icon {
                let s = f.size;
                crate::chrome::paint(&painter, Rect::from_center_size(pos2(x + s / 2.0, y + row_h / 2.0), vec2(s, s)), icon, h.color);
                x += s + 4.0;
            }
            // (`name = value`: read as code is.)
            let mut job = LayoutJob::simple(h.text.clone(), f, h.color, f32::INFINITY);
            crate::bidi::mark(&mut job, crate::bidi::Reads::Code);
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            let r = Align2::LEFT_CENTER.anchor_size(pos2(x, y + row_h / 2.0), galley.size());
            painter.galley(r.min, galley, h.color);
            x = r.max.x + 2.0 * char_w;
        }

        if focused && i == st.cursor.0 {
            let x = tx0 + st.caret_x(&at);
            let blink = (ui.input(|i| i.time) * 2.0) as i64 % 2 == 0;
            let cr = Rect::from_min_size(pos2(x, y + 1.0), vec2(2.0, row_h - 2.0));
            st.caret_rect = Some(cr);
            if blink {
                painter.rect_filled(cr, 0.0, pal.caret);
            }
            ui.ctx().output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: Default::default(),
                    rect: area,
                    cursor_rect: cr,
                    should_interrupt_composition: false,
                })
            });
        }
    }
    if focused {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }

    // ---------- gutter (fixed, drawn over horizontally-scrolled text) ----------
    painter.rect_filled(gutter_rect, 0.0, bg);
    painter.line_segment(
        [pos2(gutter_rect.max.x, area.min.y), pos2(gutter_rect.max.x, area.max.y)],
        Stroke::new(1.0, pal.gutter_border),
    );
    let num_font = FontId::monospace((deco.font_size * 0.9).max(6.0));
    let g0 = gutter_rect.min.x + annot_w;
    let annot_font = FontId::monospace((deco.font_size * 0.8).max(6.0));
    for i in first..last {
        let y = line_y(st, i);
        if annot_w > 0.0
            && let Some(a) = deco.annotations.iter().find(|a| a.line == i)
        {
            let r = Rect::from_min_size(pos2(gutter_rect.min.x, y), vec2(annot_w - 4.0, row_h));
            painter.rect_filled(r, 0.0, a.shade);
            // Same commit as the line above: no repeat of the text (IntelliJ style).
            let same = i > 0 && deco.annotations.iter().find(|b| b.line == i - 1).is_some_and(|b| b.tip == a.tip) && i != first;
            if !same {
                let text: String = a.text.chars().take(28).collect();
                painter.with_clip_rect(r).text(pos2(r.min.x + 4.0, y + row_h / 2.0), Align2::LEFT_CENTER, text, annot_font.clone(), pal.line_num_current);
            }
            let h = ui.interact(r, base.with(("annot", i)), Sense::hover());
            h.on_hover_text(&a.tip);
        }
        if let Some((_, c, tip)) = deco.stripes.iter().find(|s| s.0 == i) {
            let r = Rect::from_min_size(pos2(gutter_rect.max.x - 5.0, y), vec2(4.0, row_h));
            painter.rect_filled(r, 0.0, *c);
            if !tip.is_empty() {
                ui.interact(r.expand2(vec2(2.0, 0.0)), base.with(("stripe", i)), Sense::hover()).on_hover_text(tip);
            }
        }
        let col = if i == st.cursor.0 { pal.line_num_current } else { pal.line_num };
        painter.text(pos2(gutter_rect.max.x - 8.0, y + row_h / 2.0), Align2::RIGHT_CENTER, (i + 1).to_string(), num_font.clone(), col);
        let dot = pos2(g0 + 10.0, y + row_h / 2.0);
        if let Some(b) = deco.breakpoints.iter().find(|b| b.line == i) {
            paint_breakpoint(&painter, dot, b, pal.breakpoint, pal.line_num, bg);
        }
        // The most serious error / warning starting on this line, and all their messages.
        let on_line: Vec<&Problem> = deco.problems.iter().filter(|p| p.line == i && p.severity <= Severity::Warning).collect();
        if let Some((_, sev)) = deco.bulb.filter(|b| b.0 == i) {
            let c = pos2(g0 + 30.0, y + row_h / 2.0);
            paint_bulb(&painter, c, sev.color());
            let r = ui.interact(Rect::from_center_size(c, vec2(14.0, 16.0)), base.with(("bulb", i)), Sense::click());
            let tip = if cfg!(target_os = "macos") { "Show quick fixes  ⌥⏎" } else { "Show quick fixes  Alt+Enter" };
            if r.clicked() {
                events.push(EditorEvent::Bulb);
            }
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Show quick fixes"));
            r.on_hover_text(tip);
        } else if let Some(worst) = on_line.iter().map(|p| p.severity).min() {
            let c = pos2(g0 + 30.0, y + row_h / 2.0);
            paint_severity(&painter, c, worst, 11.0);
            let hover = ui.interact(Rect::from_center_size(c, vec2(12.0, 12.0)), base.with(("problem-g", i)), Sense::hover());
            hover.on_hover_text(on_line.iter().map(|p| p.message.as_str()).collect::<Vec<_>>().join("\n"));
        } else if let Some(m) = deco.marks.iter().find(|m| m.line == i) {
            let r = Rect::from_center_size(pos2(g0 + 30.0, y + row_h / 2.0), vec2(12.0, 12.0));
            let c = if m.write { Color32::from_rgb(0xE0, 0x8A, 0x2E) } else { Color32::from_rgb(0x3A, 0xA6, 0x6A) };
            painter.rect_filled(r, 3.0, c.gamma_multiply(0.22));
            painter.text(r.center(), Align2::CENTER_CENTER, if m.write { "W" } else { "R" }, FontId::proportional(9.0), c);
            let hover = ui.interact(r, base.with(("sql-mark", i)), Sense::hover());
            hover.on_hover_text(&m.tip);
        }
        if deco.exec_line == Some(i) {
            let y0 = y + row_h / 2.0;
            let x0 = g0 + 17.0;
            painter.add(egui::Shape::convex_polygon(
                vec![pos2(x0, y0 - 5.0), pos2(x0 + 7.0, y0), pos2(x0, y0 + 5.0)],
                pal.exec_arrow,
                Stroke::NONE,
            ));
        }
    }

    // ---------- scrollbars ----------
    let track_col = pal.scroll_track;
    let thumb_col = |active: bool| if active { pal.scroll_thumb_hover } else { pal.scroll_thumb };
    let vtrack = Rect::from_min_max(pos2(area.max.x, full.min.y), pos2(full.max.x, area.max.y));
    painter_full.rect_filled(vtrack, 0.0, track_col);
    if lines > view_rows {
        let vresp = ui.interact(vtrack, base.with("vbar"), Sense::click_and_drag());
        let th = (vtrack.height() * view_rows as f32 / lines as f32).max(28.0).min(vtrack.height());
        let range = (vtrack.height() - th).max(1.0);
        if let Some(p) = vresp.interact_pointer_pos() {
            let f = ((p.y - vtrack.min.y - th / 2.0) / range).clamp(0.0, 1.0) as f64;
            st.top_line = (f * max_top as f64).round() as usize;
            st.top_frac = 0.0;
        }
        let f = (cur_px(st) / (max_top as f64 * row_h as f64)).clamp(0.0, 1.0) as f32;
        let thumb = Rect::from_min_size(pos2(vtrack.min.x + 2.0, vtrack.min.y + f * range), vec2(sb - 4.0, th));
        painter_full.rect_filled(thumb, 4.0, thumb_col(vresp.dragged() || vresp.hovered()));
        // Markers: breakpoints and current execution line.
        for b in deco.breakpoints.iter().filter(|b| b.enabled) {
            let y = vtrack.min.y + vtrack.height() * b.line as f32 / lines as f32;
            painter_full.rect_filled(Rect::from_min_size(pos2(vtrack.min.x, y), vec2(sb, 2.0)), 0.0, pal.breakpoint);
        }
        // The modules' marks (coverage: lines never run, branches not taken).
        for &(l, c) in deco.scroll_marks {
            let y = vtrack.min.y + vtrack.height() * l as f32 / lines as f32;
            painter_full.rect_filled(Rect::from_min_size(pos2(vtrack.max.x - 4.0, y), vec2(4.0, 2.0)), 0.0, c);
        }
        // Errors and warnings (IntelliJ's error stripe).
        for p in deco.problems.iter().filter(|p| p.severity <= Severity::Warning) {
            let y = vtrack.min.y + vtrack.height() * p.line as f32 / lines as f32;
            painter_full.rect_filled(Rect::from_min_size(pos2(vtrack.min.x + 2.0, y), vec2(sb - 4.0, 3.0)), 1.0, p.severity.color());
        }
        let mut last_y = f32::MIN;
        for &(fl, _, _) in st.find_all.iter() {
            let y = vtrack.min.y + vtrack.height() * fl as f32 / lines as f32;
            if y - last_y >= 2.0 {
                painter_full.rect_filled(Rect::from_min_size(pos2(vtrack.min.x + 3.0, y), vec2(sb - 6.0, 2.0)), 0.0, pal.find_match.gamma_multiply(0.7));
                last_y = y;
            }
        }
        if let Some((fl, _, _)) = st.find_match {
            let y = vtrack.min.y + vtrack.height() * fl as f32 / lines as f32;
            painter_full.rect_filled(Rect::from_min_size(pos2(vtrack.min.x, y), vec2(sb, 2.0)), 0.0, pal.find_match);
        }
    }
    let htrack = Rect::from_min_max(pos2(full.min.x + gutter_w, area.max.y), pos2(area.max.x, full.max.y));
    painter_full.rect_filled(Rect::from_min_max(pos2(full.min.x, area.max.y), full.max), 0.0, track_col);
    if max_x > 0.0 {
        // Its bottom edge is the editor's: a tool window's resize handle sits
        // there, so the bar leaves it the last 4 px (it took the drag that was
        // meant to resize the panel below).
        let hresp = ui.interact(Rect::from_min_max(htrack.min, pos2(htrack.max.x, htrack.max.y - 4.0)), base.with("hbar"), Sense::click_and_drag());
        let vis = area.width() - gutter_w;
        let tw = (htrack.width() * vis / (content_w - gutter_w)).max(28.0).min(htrack.width());
        let range = (htrack.width() - tw).max(1.0);
        if let Some(p) = hresp.interact_pointer_pos() {
            st.scroll_x = ((p.x - htrack.min.x - tw / 2.0) / range).clamp(0.0, 1.0) * max_x;
        }
        let thumb = Rect::from_min_size(pos2(htrack.min.x + (st.scroll_x / max_x) * range, htrack.min.y + 2.0), vec2(tw, sb - 4.0));
        painter_full.rect_filled(thumb, 4.0, thumb_col(hresp.dragged() || hresp.hovered()));
    }
    events
}

/// Coverage stripe colours (IntelliJ's).
pub fn coverage_color(s: crate::coverage::LineState) -> Color32 {
    match s {
        crate::coverage::LineState::Covered => Color32::from_rgb(0x59, 0xA8, 0x69),
        crate::coverage::LineState::Partial => Color32::from_rgb(0xD9, 0xA3, 0x43),
        crate::coverage::LineState::Missed => Color32::from_rgb(0xD0, 0x5A, 0x55),
    }
}

fn handle_keys(ui: &Ui, doc: &mut Document, st: &mut EditorState, page: usize, look: measure::Look) {
    let lang = look.lang;
    let evs = ui.input(|i| i.events.clone());
    let now = ui.input(|i| i.time);
    let ro = doc.is_read_only();
    for ev in evs {
        match ev {
            Event::Text(t) if !ro => {
                if t.chars().all(|c| !c.is_control()) {
                    insert_text(doc, st, &t, 1, now);
                    // A closer typed first on its line lines up with its opener.
                    if matches!(t.as_str(), "}" | ")" | "]" | "/") {
                        realign_line(doc, st, lang);
                    }
                }
            }
            Event::Ime(ImeEvent::Commit(t)) if !ro && !t.is_empty() => insert_text(doc, st, &t, 1, now),
            Event::Paste(t) if !ro => insert_text(doc, st, &t.replace("\r\n", "\n"), 0, now),
            Event::Copy | Event::Cut => {
                if let Some(text) = selected_text(doc, st) {
                    ui.ctx().copy_text(text);
                    if matches!(ev, Event::Cut) && !ro {
                        delete_selection(doc, st, now);
                    }
                }
            }
            Event::Key { key, pressed: true, modifiers, .. } => key_press(ui, doc, st, key, modifiers, page, now, look),
            _ => {}
        }
    }
}

fn selected_text(doc: &Document, st: &EditorState) -> Option<String> {
    let (a, b) = st.selection()?;
    if let Some(r) = doc.rope() {
        let (x, y) = (doc.char_idx(a.0, a.1), doc.char_idx(b.0, b.1));
        return Some(r.slice(x..y).to_string());
    }
    // Mapped: assemble line by line (cap to avoid giant clipboard).
    let mut out = String::new();
    for l in a.0..=b.0.min(a.0 + 100_000) {
        let t = doc.line(l);
        let s = if l == a.0 { a.1 } else { 0 };
        let e = if l == b.0 { b.1 } else { usize::MAX };
        out.extend(t.chars().skip(s).take(e.saturating_sub(s)));
        if l != b.0 {
            out.push('\n');
        }
    }
    Some(out)
}

fn delete_selection(doc: &mut Document, st: &mut EditorState, now: f64) -> bool {
    let Some((a, b)) = st.selection() else { return false };
    doc.checkpoint(0, now, st.cursor);
    let (x, y) = (doc.char_idx(a.0, a.1), doc.char_idx(b.0, b.1));
    st.invalidate_from(a.0);
    doc.remove(x, y);
    st.cursor = a;
    st.anchor = None;
    true
}

/// Give `line` these leading spaces; the caret on it moves along.
fn set_indent(doc: &mut Document, st: &mut EditorState, line: usize, ws: &str) {
    let old = doc.line(line).chars().take_while(|c| *c == ' ' || *c == '\t').count();
    let s = doc.char_idx(line, 0);
    st.invalidate_from(line);
    doc.remove(s, s + old);
    doc.insert(s, ws);
    if st.cursor.0 == line {
        let n = ws.chars().count();
        st.cursor.1 = if st.cursor.1 >= old { st.cursor.1 - old + n } else { n };
    }
}

/// Enter, indented for the language (src/indent.rs), as one undo step.
fn smart_enter(doc: &mut Document, st: &mut EditorState, lang: Lang, now: f64) {
    delete_selection(doc, st, now);
    doc.checkpoint(0, now, st.cursor);
    let line = st.cursor.0;
    fn line_of(d: &Document, i: usize) -> String {
        if i < d.line_count() { d.line(i).into_owned() } else { String::new() }
    }
    // A closing word (`else:`, `fi`, `END`) goes back to its block's level first.
    let ws = crate::indent::closing_word(lang, &|i| line_of(doc, i), line);
    if let Some(ws) = ws {
        set_indent(doc, st, line, &ws);
    }
    let unclosed = || {
        let Some(r) = doc.rope() else { return false };
        if r.len_chars() > 2_000_000 {
            return false;
        }
        let mut n = 0i64;
        for c in r.chars() {
            match c {
                '{' => n += 1,
                '}' => n -= 1,
                _ => {}
            }
        }
        n > 0
    };
    let e = crate::indent::enter(lang, &|i| line_of(doc, i), line, st.cursor.1, &unclosed);
    st.anchor = None;
    let idx = doc.char_idx(st.cursor.0, st.cursor.1);
    st.invalidate_from(line);
    doc.remove(idx - e.remove_before.min(idx), idx + e.remove_after);
    let at = idx - e.remove_before.min(idx);
    doc.insert(at, &e.insert);
    st.cursor = doc.pos_of_char(at + e.caret);
    st.desired_cells = None;
    st.scroll_to_cursor = true;
}

/// After typing a closer: line it up with its opener (src/indent.rs).
fn realign_line(doc: &mut Document, st: &mut EditorState, lang: Lang) {
    let (line, col) = st.cursor;
    let get = |i: usize| if i < doc.line_count() { doc.line(i).into_owned() } else { String::new() };
    if let Some(ws) = crate::indent::after_typing(lang, &get, line, col) {
        set_indent(doc, st, line, &ws);
    }
}

fn insert_text(doc: &mut Document, st: &mut EditorState, text: &str, kind: u8, now: f64) {
    // Some platforms emit empty `Text`/`Paste` events (e.g. on focus or dead
    // keys); treating them as edits would flag an untouched file as modified.
    if text.is_empty() {
        return;
    }
    if st.selection().is_some() {
        delete_selection(doc, st, now);
    } else {
        doc.checkpoint(if text.contains('\n') { 0 } else { kind }, now, st.cursor);
    }
    st.anchor = None;
    let idx = doc.char_idx(st.cursor.0, st.cursor.1);
    st.invalidate_from(st.cursor.0);
    doc.insert(idx, text);
    st.cursor = doc.pos_of_char(idx + text.chars().count());
    st.desired_cells = None;
    st.scroll_to_cursor = true;
}

fn word_left(text: &str, col: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut i = col.min(chars.len());
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    if i > 0 {
        let c = char_class(chars[i - 1]);
        while i > 0 && char_class(chars[i - 1]) == c {
            i -= 1;
        }
    }
    i
}

fn word_right(text: &str, col: usize) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let mut i = col;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    if i < chars.len() {
        let c = char_class(chars[i]);
        while i < chars.len() && char_class(chars[i]) == c {
            i += 1;
        }
    }
    i
}

/// ← → on a line with letters written from the right: they go the way they
/// point, over what is drawn there. None: not such a line.
fn arrow_as_shown(ui: &Ui, doc: &Document, st: &mut EditorState, right: bool, extend: bool, word: bool, look: measure::Look) -> Option<Pos> {
    let (line, col) = st.cursor;
    let text = doc.line(line);
    if !crate::bidi::needed(&text) {
        return None;
    }
    let at = measure::Line::new(ui, look, st.state_at(line), &text);
    if !at.reordered() {
        return None;
    }
    if let (Some((a, b)), false) = (st.selection(), extend) {
        // To the side of the selection the key points to.
        let b_is_right = a.0 != b.0 || at.x(a.1) < at.x(b.1);
        return Some(if b_is_right == right { b } else { a });
    }
    let x = st.caret_x(&at);
    let Some((to, from_right)) = at.beside(x, right) else {
        // Off the line: on from the side its text ends at, back from the one it begins at.
        let on = right != at.runs_from_right();
        return Some(match on {
            true if line + 1 < doc.line_count() => (line + 1, 0),
            false if line > 0 => (line - 1, doc.line_len(line - 1)),
            _ => (line, col),
        });
    };
    if word {
        return Some((line, if right != from_right { word_right(&text, col) } else { word_left(&text, col) }));
    }
    let pos = (line, col_from_vcol(&text, to.v));
    st.leans = to.leans.then_some(pos);
    Some(pos)
}

#[allow(clippy::too_many_arguments)]
fn key_press(ui: &Ui, doc: &mut Document, st: &mut EditorState, key: Key, m: Modifiers, page: usize, now: f64, look: measure::Look) {
    let (lang, char_w) = (look.lang, look.char_w);
    st.forget_lean();
    // IntelliJ's editing actions (Complete Statement, Extend Selection, Move,
    // Duplicate, Comment…): editor/actions.rs.
    if let Some(a) = EditAct::for_key(m, key)
        && actions::run(a, doc, st, lang, now)
    {
        return;
    }
    let ro = doc.is_read_only();
    let lines = doc.line_count();
    let (line, col) = st.cursor;
    let mut moved: Option<Pos> = None;
    let word = m.alt || (m.ctrl && !cfg!(target_os = "macos"));
    let cmd = m.command;
    let keep_cells = matches!(key, Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown);
    let shown_way = if matches!(key, Key::ArrowLeft | Key::ArrowRight) && !cmd { arrow_as_shown(ui, doc, st, key == Key::ArrowRight, m.shift, word, look) } else { None };
    match key {
        Key::ArrowLeft | Key::ArrowRight if shown_way.is_some() => moved = shown_way,
        Key::ArrowLeft => {
            moved = Some(if let (Some((a, _)), false) = (st.selection(), m.shift) {
                a
            } else if cmd {
                (line, 0)
            } else if word {
                (line, word_left(&doc.line(line), col))
            } else if col > 0 {
                (line, col - 1)
            } else if line > 0 {
                (line - 1, doc.line_len(line - 1))
            } else {
                (0, 0)
            })
        }
        Key::ArrowRight => {
            let len = doc.line_len(line);
            moved = Some(if let (Some((_, b)), false) = (st.selection(), m.shift) {
                b
            } else if cmd {
                (line, len)
            } else if word {
                (line, word_right(&doc.line(line), col))
            } else if col < len {
                (line, col + 1)
            } else if line + 1 < lines {
                (line + 1, 0)
            } else {
                (line, len)
            })
        }
        Key::ArrowUp | Key::ArrowDown if !ro && m.is_none() && st.snippet.is_some() && snip_choice(doc, st, key == Key::ArrowDown) => {
            return;
        }
        Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown => {
            let cells = st.desired_cells.unwrap_or_else(|| st.caret_x(&measure::Line::new(ui, look, st.state_at(line), &doc.line(line))) / char_w);
            st.desired_cells = Some(cells);
            let target = match key {
                Key::ArrowUp if cmd => 0,
                Key::ArrowDown if cmd => lines.saturating_sub(1),
                Key::ArrowUp => line.saturating_sub(1),
                Key::ArrowDown => (line + 1).min(lines.saturating_sub(1)),
                Key::PageUp => line.saturating_sub(page),
                _ => (line + page).min(lines.saturating_sub(1)),
            };
            let text = doc.line(target);
            let at = measure::Line::new(ui, look, st.state_at(target), &text).caret_at(cells * char_w);
            let pos = (target, col_from_vcol(&text, at.v));
            st.leans = at.leans.then_some(pos);
            moved = Some(pos);
        }
        Key::Home => {
            if cmd {
                moved = Some((0, 0));
            } else {
                let t = doc.line(line);
                let ind = t.chars().take_while(|c| c.is_whitespace()).count();
                moved = Some((line, if col == ind { 0 } else { ind }));
            }
        }
        Key::End => {
            moved = Some(if cmd { (lines.saturating_sub(1), doc.line_len(lines.saturating_sub(1))) } else { (line, doc.line_len(line)) });
        }
        Key::A if cmd => {
            st.anchor = Some((0, 0));
            let l = lines.saturating_sub(1);
            st.cursor = (l, doc.line_len(l));
            return;
        }
        Key::Z if cmd && !ro => {
            let r = if m.shift { doc.redo(st.cursor) } else { doc.undo(st.cursor) };
            if let Some(c) = r {
                st.cursor = c;
                st.anchor = None;
                st.block_state.clear();
                st.scroll_to_cursor = true;
            }
            return;
        }
        Key::Y if cmd && !ro => {
            if let Some(c) = doc.redo(st.cursor) {
                st.cursor = c;
                st.anchor = None;
                st.block_state.clear();
            }
            return;
        }
        Key::Backspace if !ro => {
            if delete_selection(doc, st, now) {
                return;
            }
            let idx = doc.char_idx(line, col);
            if idx == 0 {
                return;
            }
            let from = if cmd {
                doc.char_idx(line, 0)
            } else if word {
                doc.char_idx(line, word_left(&doc.line(line), col))
            } else {
                // Delete a whole indent unit when in leading whitespace.
                let t = doc.line(line);
                let lead = t.chars().take(col).all(|c| c == ' ');
                if lead && col >= TAB && col % TAB == 0 { idx - TAB } else { idx - 1 }
            };
            let from = if from == idx { idx - 1 } else { from };
            doc.checkpoint(2, now, st.cursor);
            st.invalidate_from(line.saturating_sub(1));
            doc.remove(from, idx);
            st.cursor = doc.pos_of_char(from);
            st.anchor = None;
            st.scroll_to_cursor = true;
            st.desired_cells = None;
            return;
        }
        Key::Delete if !ro => {
            if delete_selection(doc, st, now) {
                return;
            }
            let idx = doc.char_idx(line, col);
            let to = if word { doc.char_idx(line, word_right(&doc.line(line), col)) } else { idx + 1 };
            let to = if to == idx { idx + 1 } else { to };
            doc.checkpoint(3, now, st.cursor);
            st.invalidate_from(line);
            doc.remove(idx, to);
            return;
        }
        // A template being filled in: Enter goes to the next stop, Esc ends it.
        Key::Enter if !ro && st.snippet.is_some() && m.is_none() => {
            snip_move(doc, st, true);
            return;
        }
        Key::Escape if st.snippet.is_some() => {
            st.snippet = None;
            return;
        }
        Key::Enter if !ro => {
            smart_enter(doc, st, lang, now);
            return;
        }
        Key::Tab if !ro && st.snippet.is_some() && st.selection().is_none_or(|(a, b)| a.0 == b.0) => {
            snip_move(doc, st, !m.shift);
            return;
        }
        Key::Tab if !ro && !m.shift && st.selection().is_none() && expand_template_at_caret(doc, st, lang, now) => {
            return;
        }
        Key::Tab if !ro => {
            if let Some((a, b)) = st.selection().filter(|(a, b)| a.0 != b.0) {
                // Block indent / outdent.
                doc.checkpoint(0, now, st.cursor);
                st.invalidate_from(a.0);
                for l in a.0..=b.0 {
                    let s = doc.char_idx(l, 0);
                    if m.shift {
                        let n = doc.line(l).chars().take(TAB).take_while(|c| *c == ' ').count();
                        doc.remove(s, s + n);
                    } else {
                        doc.insert(s, &" ".repeat(TAB));
                    }
                }
                return;
            }
            if !m.shift {
                let n = TAB - vcol(&doc.line(line), col) % TAB;
                insert_text(doc, st, &" ".repeat(n), 0, now);
            }
            return;
        }
        _ => {}
    }
    if let Some(p) = moved {
        if m.shift {
            st.anchor.get_or_insert(st.cursor);
        } else {
            st.anchor = None;
        }
        st.cursor = p;
        if !keep_cells {
            st.desired_cells = None;
        }
        st.scroll_to_cursor = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tabs_and_cols() {
        assert_eq!(expand_tabs("\tab\tc"), "    ab  c");
        assert_eq!(vcol("\tab", 1), 4);
        assert_eq!(col_from_vcol("\tab", 4), 1);
        assert_eq!(col_from_vcol("abc", 10), 3);
        assert_eq!(col_from_vcol("abc", 1), 1);
        assert_eq!(word_left("foo.bar baz", 7), 4);
        assert_eq!(word_right("foo.bar baz", 0), 3);
    }
}
