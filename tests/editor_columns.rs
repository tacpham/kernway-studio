//! Headless UI test: where the editor puts the caret, line after line, and
//! what a line with letters of another width (an emoji here: the one font of
//! the free edition that has them) costs to draw.

use eframe::egui::{self, pos2, vec2, Event, Key, Modifiers, RawInput, Rect};
use kernway::buffer::Document;
use kernway::editor::{self, Decorations, EditorState, Pos};
use kernway::highlight::Lang;

struct Harness {
    ctx: egui::Context,
    doc: Document,
    st: EditorState,
    font_size: f32,
    /// Shapes drawn in the last frame.
    shapes: usize,
}

const NONE: Modifiers = Modifiers::NONE;
const SHIFT: Modifiers = Modifiers::SHIFT;

fn cmd() -> Modifiers {
    if cfg!(target_os = "macos") { Modifiers::MAC_CMD | Modifiers::COMMAND } else { Modifiers::CTRL | Modifiers::COMMAND }
}

impl Harness {
    fn new(text: &str, caret: Pos) -> Self {
        let ctx = egui::Context::default();
        kernway::theme::install_fonts(&ctx);
        let mut doc = Document::empty();
        doc.insert(0, text);
        let mut h = Self { ctx, doc, st: EditorState::default(), font_size: 13.0, shapes: 0 };
        h.st.request_focus = true;
        h.frame(vec![]);
        h.frame(vec![]);
        h.st.cursor = caret;
        h
    }

    fn frame(&mut self, events: Vec<Event>) {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 200.0))), events, ..Default::default() };
        let (doc, st, font_size) = (&mut self.doc, &mut self.st, self.font_size);
        let mut out = self.ctx.run_ui(raw, |ui| {
            let deco = Decorations { lang: Lang::Plain, breakpoints: &[], exec_line: None, font_size, marks: &[], hints: &[], problems: &[], problem_tips: true, bulb: None, annotations: &[], stripes: &[], scroll_marks: &[] };
            editor::show(ui, "ed", doc, st, &deco);
        });
        self.shapes = out.shapes.len();
        out.textures_delta.clear(); // headless: no renderer applies the font atlas
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) -> Pos {
        self.frame(vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        self.st.cursor
    }
}

/// Only ↑ ↓ and the page keys keep a column: a key that takes the caret to
/// another line by itself puts it where it says.
#[test]
fn a_key_after_an_arrow_puts_the_caret_where_it_says() {
    let text = "0123456789\nabcdefghij\nABCDEFGHIJ\n";
    let mut h = Harness::new(text, (0, 2));
    for _ in 0..3 {
        h.key(Key::ArrowRight, SHIFT);
    }
    assert_eq!(h.key(Key::ArrowDown, SHIFT), (1, 5));
    assert_eq!(h.key(Key::Backspace, NONE), (0, 2), "⇧↓ then Backspace: where the selection began");
    assert_eq!(h.doc.line(0), "01fghij");
}

#[test]
fn undo_after_an_arrow_puts_the_caret_at_the_edit() {
    let mut h = Harness::new("0123456789\nabcdefghij\nABCDEFGHIJ\n", (0, 10));
    h.frame(vec![Event::Text("x".into())]);
    h.st.cursor = (1, 0);
    h.key(Key::ArrowDown, NONE);
    assert_eq!(h.key(Key::Z, cmd()), (0, 10));
}

/// Editing actions on the arrow keys (Extend Selection, Move Line) after ↓.
#[test]
fn an_action_after_an_arrow_keeps_its_own_caret() {
    // Move Line Down: the caret goes with its line, its column kept.
    let mut h = Harness::new("0123456789\nab\nABCDEFGHIJ\nx\n", (0, 8));
    assert_eq!(h.key(Key::ArrowDown, NONE), (1, 2));
    assert_eq!(h.key(Key::ArrowDown, Modifiers::ALT | SHIFT), (2, 2));
    assert_eq!(h.doc.line(2), "ab");
    // Extend Selection to a block of several lines, then back.
    let mut h = Harness::new("fn f() {\n    a(b);\n    c;\n}\n", (0, 6));
    h.key(Key::ArrowDown, NONE);
    let (m, k) = kernway::editor::EditAct::ExtendSelection.key();
    let mut seen = vec![];
    for _ in 0..6 {
        h.key(k, m);
        seen.push((h.st.anchor, h.st.cursor));
    }
    let mut plain = Harness::new("fn f() {\n    a(b);\n    c;\n}\n", (1, 6));
    let mut want = vec![];
    for _ in 0..6 {
        plain.key(k, m);
        want.push((plain.st.anchor, plain.st.cursor));
    }
    assert!(want.iter().any(|w| w.1.0 != 1), "it does reach another line: {want:?}");
    assert_eq!(seen, want);
}

/// The column ↑ ↓ keep is of the text, not of the screen.
#[test]
fn zooming_between_two_arrows_keeps_the_column() {
    let mut h = Harness::new(&"0123456789".repeat(7).add_line().repeat(4), (0, 40));
    assert_eq!(h.key(Key::ArrowDown, NONE), (1, 40));
    h.font_size = 26.0;
    h.frame(vec![]);
    assert_eq!(h.key(Key::ArrowDown, NONE), (2, 40));
}

trait AddLine {
    fn add_line(self) -> String;
}
impl AddLine for String {
    fn add_line(mut self) -> String {
        self.push('\n');
        self
    }
}

/// ASCII, tabs and composed Vietnamese: the columns kernway has always given
/// (recorded from the editor of 69646bc, before any line was measured).
#[test]
fn a_grid_of_letters_keeps_its_columns() {
    let lines = ["0123456789 abcdefghij klmnopqrst", "\tif x:\ty = 1\t# z", "", "Tiếng Việt giữ vững phòng tuyến", "\t\tđã lưu\tỡ ự", "short", " \t mixed \t tabs"];
    let text: String = (0..40).map(|i| format!("{}\n", lines[i % lines.len()])).collect();
    let mut got = vec![];
    for col in [0, 1, 3, 7, 12, 25] {
        let mut h = Harness::new(&text, (0, col));
        use Key::*;
        for (k, m) in [(ArrowDown, NONE), (ArrowDown, NONE), (ArrowDown, NONE), (ArrowDown, SHIFT), (ArrowDown, SHIFT), (ArrowDown, NONE), (PageDown, NONE), (ArrowRight, NONE), (PageDown, SHIFT), (ArrowUp, NONE), (PageUp, NONE), (ArrowLeft, SHIFT), (ArrowUp, SHIFT), (ArrowUp, NONE), (End, NONE), (ArrowDown, NONE), (ArrowDown, NONE), (Home, NONE), (ArrowUp, NONE)] {
            got.push(h.key(k, m));
        }
    }
    let got: String = got.chunks(19).map(|c| c.iter().map(|p| format!("{}:{} ", p.0, p.1)).collect::<String>() + "\n").collect();
    assert_eq!(got, EXPECTED, "\n{got}");
}

const EXPECTED: &str = concat!(
    "1:0 2:0 3:0 4:0 5:0 6:0 14:0 14:1 22:0 21:1 13:1 13:0 12:0 11:0 11:12 12:5 13:15 13:3 12:5 \n",
    "1:0 2:0 3:1 4:0 5:1 6:1 14:1 14:2 22:1 21:2 13:1 13:0 12:0 11:0 11:12 12:5 13:15 13:3 12:5 \n",
    "1:1 2:0 3:3 4:1 5:3 6:2 14:3 14:4 22:1 21:4 13:2 13:1 12:1 11:0 11:12 12:5 13:15 13:3 12:5 \n",
    "1:4 2:0 3:7 4:2 5:5 6:5 14:7 14:8 22:5 21:8 13:6 13:5 12:5 11:2 11:12 12:5 13:15 13:3 12:5 \n",
    "1:7 2:0 3:12 4:6 5:5 6:10 14:12 14:13 22:8 21:13 13:11 13:10 12:5 11:6 11:12 12:5 13:15 13:3 12:5 \n",
    "1:16 2:0 3:25 4:12 5:5 6:15 14:25 14:26 22:16 21:26 13:15 13:14 12:5 11:9 11:12 12:5 13:15 13:3 12:5 \n",
);

/// A line is laid out a fixed number of times, however many matches of the
/// find bar are on it, and what is off the screen is not drawn.
#[test]
fn many_matches_on_a_measured_line_cost_no_layout_each() {
    // (Bounded: 3,000 letters. With a layout per match, 8,000 took gigabytes.)
    let text = "a🙂bcdefg,".repeat(333);
    let find = |h: &mut Harness| {
        h.st.find_all = text.chars().enumerate().filter(|c| c.1 == ',').map(|(i, _)| (0, i, 1)).collect();
    };
    let mut h = Harness::new(&format!("{text}\nx\n"), (0, 0));
    let (before, plain) = (h.ctx.fonts_mut(|f| f.num_galleys_in_cache()), h.shapes);
    find(&mut h);
    assert_eq!(h.st.find_all.len(), 333);
    h.frame(vec![]);
    let (after, shapes) = (h.ctx.fonts_mut(|f| f.num_galleys_in_cache()), h.shapes);
    assert!(after <= before + 4, "{} more layouts for 333 matches", after - before);
    // 800 points hold about 100 letters: a dozen matches.
    assert!((8..=20).contains(&(shapes - plain)), "{} shapes for the matches on the screen", shapes - plain);
}
