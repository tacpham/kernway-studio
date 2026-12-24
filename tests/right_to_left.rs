//! Headless UI test: Arabic, alone and mixed with Latin, digits and code, is
//! read in its order: words from the right, numbers from the left.
//!
//! fixtures/bidi/chrome.json: lines and the order Chrome shows their letters
//! in, left to right (positions in the line; marks left out). `regions`: the
//! parts that take their direction from their own first letter, as IntelliJ
//! makes them (a string, a comment's text, a name; a whole line of plain
//! text) — `<span dir=auto>` in Chrome. LABEL: the window's own text, one
//! `dir=ltr` part.

use eframe::egui::{self, pos2, vec2, Event, Key, Modifiers, PointerButton, RawInput, Rect, Shape};
use kernway::buffer::Document;
use kernway::editor::{self, Decorations, EditorState};
use kernway::highlight::Lang;

struct Row {
    lang: String,
    text: String,
    order: Vec<usize>,
}

fn rows() -> Vec<Row> {
    let v: serde_json::Value = serde_json::from_str(include_str!("fixtures/bidi/chrome.json")).unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|r| Row {
            lang: r["lang"].as_str().unwrap().into(),
            text: r["regions"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect(),
            order: r["order"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap() as usize).collect(),
        })
        .collect()
}

impl Row {
    fn code(&self) -> Lang {
        match self.lang.as_str() {
            "Rust" => Lang::Rust,
            "Python" => Lang::Python,
            "JavaScript" => Lang::JavaScript,
            "Json" => Lang::Json,
            "Yaml" => Lang::Yaml,
            _ => Lang::Plain,
        }
    }

    /// Is the `k`-th letter from the left, a sign or a space, read from the right?
    fn from_right(&self, k: usize) -> bool {
        let i = self.order[k];
        (k > 0 && self.order[k - 1] == i + 1) || self.order.get(k + 1).is_some_and(|n| *n < i)
    }

    /// Its letters as Chrome shows them; a bracket among letters read from
    /// the right is drawn turned.
    fn shown(&self) -> String {
        let text: Vec<char> = self.text.chars().collect();
        (0..self.order.len())
            .map(|k| {
                let i = self.order[k];
                let turned = match text[i] {
                    '(' => ')',
                    ')' => '(',
                    '[' => ']',
                    ']' => '[',
                    '{' => '}',
                    '}' => '{',
                    '<' => '>',
                    '>' => '<',
                    c => c,
                };
                if self.from_right(k) { turned } else { text[i] }
            })
            .collect()
    }
}

fn context() -> egui::Context {
    // (Set once for the whole test program: later calls are ignored.)
    kernway::theme::add_fonts(vec![kernway::theme::AddedFont { name: "arabic", file: std::sync::Arc::new(include_bytes!("fixtures/fonts/arabic-letters.ttf")), before_math: true }]);
    let ctx = egui::Context::default();
    kernway::theme::install_fonts(&ctx);
    ctx
}

fn input(events: Vec<Event>) -> RawInput {
    RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, 200.0))), events, ..Default::default() }
}

/// The letters drawn at height `y`, from the left: each with its left and right side.
fn letters(out: &egui::FullOutput, y: f32) -> Vec<(char, f32, f32)> {
    // (Row by row: a label of several is one text before it is put in order.)
    fn texts<'a>(s: &'a Shape, out: &mut Vec<&'a egui::epaint::TextShape>) {
        match s {
            Shape::Text(t) => out.push(t),
            Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
            _ => {}
        }
    }
    let mut found = vec![];
    out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
    let mut all: Vec<(char, f32, f32)> = found
        .iter()
        .filter(|t| t.pos.x > 58.0)
        .flat_map(|t| t.galley.rows.iter().filter(move |r| (t.pos.y + r.pos.y..t.pos.y + r.pos.y + r.row.size.y).contains(&y)).flat_map(move |r| r.row.glyphs.iter().map(move |g| (g.chr, t.pos.x + r.pos.x + g.pos.x, g.advance_width))))
        .filter(|g| g.2 > 0.0 && !matches!(g.0 as u32, 0x064B..=0x0652))
        .map(|(c, x, w)| (c, x, x + w))
        .collect();
    all.sort_by(|a, b| a.1.total_cmp(&b.1));
    all
}

struct Harness {
    ctx: egui::Context,
    doc: Document,
    st: EditorState,
    lang: Lang,
    problems: Vec<editor::Problem>,
    /// Seconds: a frame each, so that two clicks are not a double click.
    time: f64,
}

impl Harness {
    fn new(row: &Row) -> Self {
        Self::of(row.code(), &format!("{}\nx\n", row.text))
    }

    fn of(lang: Lang, text: &str) -> Self {
        let mut doc = Document::empty();
        doc.insert(0, text);
        let mut h = Self { ctx: context(), doc, st: EditorState::default(), lang, problems: vec![], time: 0.0 };
        h.st.request_focus = true;
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }

    fn frame(&mut self, events: Vec<Event>) -> egui::FullOutput {
        let (doc, st, lang, problems) = (&mut self.doc, &mut self.st, self.lang, &self.problems);
        self.time += 1.0;
        let mut out = self.ctx.run_ui(RawInput { time: Some(self.time), ..input(events) }, |ui| {
            let deco = Decorations { lang, breakpoints: &[], exec_line: None, font_size: 20.0, marks: &[], hints: &[], problems, problem_tips: true, bulb: None, annotations: &[], stripes: &[], scroll_marks: &[] };
            editor::show(ui, "ed", doc, st, &deco);
        });
        out.textures_delta.clear(); // headless: no renderer applies the font atlas
        out
    }

    fn caret(&mut self, col: usize) -> f32 {
        self.st.cursor = (0, col);
        self.st.anchor = None;
        self.frame(vec![]);
        self.st.caret_rect.unwrap().min.x
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.frame(vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    }

    fn click(&mut self, x: f32) {
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton { pos: pos2(x, 10.0), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }
    }
}

fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x064B..=0x0652)
}

#[test]
fn the_editor_shows_every_line_in_chromes_order() {
    let mut wrong = vec![];
    let rows = rows();
    for row in rows.iter().filter(|r| r.lang != "LABEL") {
        let drawn: String = letters(&Harness::new(row).frame(vec![]), 10.0).iter().map(|g| g.0).collect();
        if drawn != row.shown() {
            // (Written as positions would be: a terminal may reorder the text itself.)
            wrong.push(format!("{} {:?}\n   drawn {:?}\n  Chrome {:?}", row.lang, row.text, drawn.chars().collect::<Vec<_>>(), row.shown().chars().collect::<Vec<_>>()));
        }
    }
    assert!(wrong.is_empty(), "{} of {} lines:\n{}", wrong.len(), rows.iter().filter(|r| r.lang != "LABEL").count(), wrong.join("\n"));
}

/// Tabs, tree, console, status: any text egui paints.
#[test]
fn labels_are_shown_in_chromes_order() {
    let mut wrong = vec![];
    for row in rows().iter().filter(|r| r.lang == "LABEL") {
        let ctx = context();
        let mut out = ctx.run_ui(input(vec![]), |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(60.0);
                ui.label(&row.text);
            });
        });
        out.textures_delta.clear();
        let y = 14.0;
        let drawn: String = letters(&out, y).iter().map(|g| g.0).collect();
        if drawn != row.shown() {
            wrong.push(format!("{:?}\n   drawn {:?}\n  Chrome {:?}", row.text, drawn.chars().collect::<Vec<_>>(), row.shown().chars().collect::<Vec<_>>()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The caret after a letter is at the side of it that is read last; a click
/// there puts it back there; a selection covers the letters it holds.
#[test]
fn caret_click_and_selection_are_at_the_letters_drawn() {
    for row in rows().iter().filter(|r| r.lang != "LABEL") {
        let text: Vec<char> = row.text.chars().collect();
        let mut h = Harness::new(row);
        let drawn = letters(&h.frame(vec![]), 10.0);
        assert_eq!(drawn.len(), row.order.len(), "{}", row.text);
        for (k, &i) in row.order.iter().enumerate() {
            // (With its marks: the caret after them.)
            let after = (i + 1..text.len()).find(|&j| !is_mark(text[j])).unwrap_or(text.len());
            // (؟ has a direction, as letters do.)
            let from_right = if text[i].is_alphanumeric() || text[i] == '؟' { matches!(text[i] as u32, 0x0600..=0x06FF) && !text[i].is_numeric() } else { row.from_right(k) };
            let side = if from_right { drawn[k].1 } else { drawn[k].2 };
            let x = h.caret(after);
            assert!((x - side).abs() < 1.6, "{:?}: the caret after letter {i} {:?} is at {x}, the letter ends at {side}", row.text, text[i]);
            h.click(x);
            let back = h.st.caret_rect.unwrap().min.x;
            assert!((back - x).abs() < 1.6, "{:?}: a click at {x} puts the caret at {back}", row.text);
        }
    }
}

/// → goes right and ← left, whatever is written there, over the whole line.
#[test]
fn arrows_go_the_way_they_point() {
    for row in rows().iter().filter(|r| r.lang != "LABEL") {
        let mut h = Harness::new(row);
        let drawn = letters(&h.frame(vec![]), 10.0);
        let (left, right) = (drawn[0].1, drawn[drawn.len() - 1].2);
        for (key, from, to) in [(Key::ArrowRight, left, right), (Key::ArrowLeft, right, left)] {
            h.click(from - if key == Key::ArrowRight { 0.0 } else { 0.5 });
            let mut x = h.st.caret_rect.unwrap().min.x;
            assert!((x - from).abs() < 1.6, "{:?}: a click at the side {from} is at {x}", row.text);
            let mut presses = 0;
            loop {
                h.key(key, Modifiers::NONE);
                if h.st.cursor.0 != 0 || h.st.cursor == (0, 0) && presses > 0 && (x - to).abs() < 1.6 {
                    break;
                }
                let now = h.st.caret_rect.unwrap().min.x;
                assert!(if key == Key::ArrowRight { now > x } else { now < x }, "{:?}: {key:?} went from {x} to {now} ({:?})", row.text, h.st.cursor);
                x = now;
                presses += 1;
                if (x - to).abs() < 1.6 {
                    break;
                }
            }
            assert!((x - to).abs() < 1.6, "{:?}: {key:?} left the line at {x}, its side is {to}", row.text);
            assert!(presses * 2 > row.order.len(), "{:?}: only {presses} stops", row.text);
        }
    }
}

/// What is painted as selected is the letters from one end to the other,
/// each of them and no more — as it is for the marks of a search.
#[test]
fn a_selection_covers_the_letters_it_holds() {
    for row in rows().iter().filter(|r| r.lang != "LABEL") {
        let text: Vec<char> = row.text.chars().collect();
        let mut h = Harness::new(row);
        let drawn = letters(&h.frame(vec![]), 10.0);
        for (from, to) in [(0, text.len()), (2, 9), (5, 14), (text.len() - 6, text.len() - 1)] {
            if [from, to].iter().any(|&i| text.get(i).is_some_and(|c| is_mark(*c))) {
                continue;
            }
            h.st.anchor = Some((0, from));
            h.st.cursor = (0, to);
            let out = h.frame(vec![]);
            let fill = kernway::theme::palette().selection;
            let parts: Vec<Rect> = out.shapes.iter().filter_map(|s| if let Shape::Rect(r) = &s.shape { (r.fill == fill).then_some(r.rect) } else { None }).collect();
            assert!(!parts.is_empty());
            for (k, &i) in row.order.iter().enumerate() {
                let middle = (drawn[k].1 + drawn[k].2) / 2.0;
                let lit = parts.iter().filter(|r| r.min.x < middle && middle < r.max.x).count();
                assert_eq!(lit, usize::from((from..to).contains(&i)), "{:?}, {from}..{to} selected: letter {i} {:?}", row.text, text[i]);
            }
        }
    }
}

/// ⌥← ⌥→ (Ctrl elsewhere) by words, ⇧ keeping the other end, and ← → off a
/// selection: also the way they point.
#[test]
fn words_and_selections_go_the_way_the_key_points() {
    let row = Row { lang: "Plain".into(), text: "دافع عن الخط abc".into(), order: vec![] };
    let word = if cfg!(target_os = "macos") { Modifiers::ALT } else { Modifiers::CTRL };
    let mut h = Harness::new(&row);
    // From the right side (its start): to the left, a word at a time.
    h.st.cursor = (0, 0);
    let mut xs = vec![h.caret(0)];
    for _ in 0..3 {
        h.key(Key::ArrowLeft, word);
        xs.push(h.st.caret_rect.unwrap().min.x);
    }
    assert!(xs.windows(2).all(|w| w[1] < w[0]), "{xs:?}");
    assert_eq!(h.st.cursor, (0, 12));
    h.key(Key::ArrowRight, word);
    assert_eq!(h.st.cursor, (0, 8));
    h.key(Key::ArrowLeft, Modifiers::SHIFT);
    h.key(Key::ArrowLeft, Modifiers::SHIFT);
    assert_eq!((h.st.anchor, h.st.cursor), (Some((0, 8)), (0, 10)));
    h.key(Key::ArrowRight, Modifiers::NONE);
    assert_eq!((h.st.anchor, h.st.cursor), (None, (0, 8)), "→ leaves a selection at its right side");
}

/// A long label: each of its rows in order, and what was left out marked.
#[test]
fn a_label_of_several_rows_and_a_shortened_one() {
    let text = "دافع عن الخط abc أضف اللعبة إلى قائمة";
    let lines = |wrap: egui::TextWrapMode, frames: usize| -> Vec<String> {
        let ctx = context();
        let mut out = None;
        for _ in 0..frames {
            let mut o = ctx.run_ui(input(vec![]), |ui| {
                ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(70.0, 4.0), vec2(130.0, 90.0))), |ui| ui.add(egui::Label::new(text).wrap_mode(wrap)));
            });
            o.textures_delta.clear();
            out = Some(o);
        }
        let out = out.unwrap();
        let mut rows: Vec<String> = vec![];
        for y in 0..100 {
            let row: String = letters(&out, y as f32).iter().map(|g| g.0).collect();
            if !row.is_empty() && !rows.contains(&row) {
                rows.push(row);
            }
        }
        rows
    };
    let turned = |s: &str| s.chars().rev().collect::<String>();
    let rows = lines(egui::TextWrapMode::Wrap, 1);
    assert!(rows.len() >= 2, "{rows:?}");
    assert!(rows[0].trim().starts_with(turned("دافع عن").split(' ').next().unwrap()) || rows[0].contains(&turned("دافع عن")), "{:?}", rows[0].chars().collect::<Vec<_>>());
    // Again and again the same: a text in order is not put in order once more.
    assert_eq!(rows, lines(egui::TextWrapMode::Wrap, 4));
    let short = lines(egui::TextWrapMode::Truncate, 1);
    assert_eq!(short.len(), 1);
    assert!(short[0].contains('…') && short[0].contains(&turned("دافع عن")), "{:?}", short[0].chars().collect::<Vec<_>>());
}

/// The texts painted, in the order they were.
fn texts(out: &egui::FullOutput) -> Vec<egui::epaint::TextShape> {
    fn walk(s: &Shape, out: &mut Vec<egui::epaint::TextShape>) {
        match s {
            Shape::Text(t) => out.push(t.clone()),
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut found = vec![];
    out.shapes.iter().for_each(|s| walk(&s.shape, &mut found));
    found
}

/// One frame with `add` in a box of `width` at (70, 4).
fn boxed(ctx: &egui::Context, width: f32, add: impl Fn(&mut egui::Ui)) -> egui::FullOutput {
    let mut out = ctx.run_ui(input(vec![]), |ui| {
        ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(70.0, 4.0), vec2(width, 180.0))), |ui| add(ui));
    });
    out.textures_delta.clear();
    out
}

/// Purpose: a label stays readable when egui empties its picture of letters
/// (80 % full) and draws them anew elsewhere. Input: an Arabic label, and
/// beside it letters of a new size each frame. Expected: in each frame the
/// label's letters are taken from where they are in that frame.
#[test]
fn a_label_survives_a_new_glyph_atlas() {
    let ctx = context();
    let mut emptied = false;
    let mut full = 0.0;
    for i in 0..160 {
        let raw = RawInput { max_texture_side: Some(2048), ..input(vec![]) };
        let mut out = ctx.run_ui(raw, |ui| {
            // (First, so that the label's letters are elsewhere after it.)
            ui.label(egui::RichText::new("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ").size(20.0 + i as f32 * 0.5));
            ui.scope_builder(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(70.0, 170.0), vec2(300.0, 20.0))), |ui| ui.label("العربية abc"));
        });
        out.textures_delta.clear();
        let now = ctx.fonts(|f| f.font_atlas_fill_ratio());
        emptied |= now < full;
        full = now;
        for t in texts(&out).iter().filter(|t| t.pos.x > 58.0) {
            let anew = ctx.fonts_mut(|f| f.layout_job((*t.galley.job).clone()));
            for (a, b) in t.galley.rows.iter().zip(&anew.rows) {
                for (a, b) in a.row.glyphs.iter().zip(&b.row.glyphs) {
                    assert_eq!(a.uv_rect, b.uv_rect, "frame {i}: {:?} is drawn from where another letter is now", a.chr);
                }
            }
        }
    }
    assert!(emptied, "the test must fill it: {full}");
}

/// Purpose: a long Arabic name with no space, shortened (a tab), still says
/// which it is. Expected: its first letters, as many as fit, and "…".
#[test]
fn a_shortened_word_keeps_its_first_letters() {
    let name = "العربيةالطويلةجداالمتصلة.txt";
    for width in [40.0, 70.0, 110.0] {
        let out = boxed(&context(), width, |ui| {
            ui.add(egui::Label::new(name).truncate());
        });
        let drawn = letters(&out, 12.0);
        let shown: String = drawn.iter().map(|g| g.0).collect();
        let first: String = shown.trim_end_matches('…').chars().rev().collect();
        assert!(shown.ends_with('…') && first.chars().count() >= 2 && name.starts_with(&first), "{width}: {:?}", shown.chars().collect::<Vec<_>>());
        let right = drawn[drawn.len() - 1].2 - 70.0;
        assert!(right <= width + 0.5 && right > width - 26.0, "{width}: it ends at {right}");
    }
}

/// Purpose: a wrapped label beside a button. Expected: only its first row
/// begins after the button; the others at the left side, within the width.
#[test]
fn only_the_first_row_begins_after_the_button() {
    let ctx = context();
    // (Several widths: a row may begin with a letter whose dots egui sets apart.)
    for width in (200..=400).step_by(10) {
        let width = width as f32;
        let out = boxed(&ctx, width, |ui| {
            ui.horizontal_wrapped(|ui| {
                let _ = ui.button("A longer button");
                ui.label("دافع عن الخط أضف اللعبة إلى قائمة أمنياتك دافع عن الخط أضف اللعبة إلى قائمة أمنياتك دافع عن الخط أضف اللعبة إلى قائمة أمنياتك");
            });
        });
        let mut rows: Vec<Vec<(char, f32, f32)>> = vec![];
        for y in (0..180).step_by(2) {
            let arabic: Vec<_> = letters(&out, y as f32).into_iter().filter(|g| !g.0.is_ascii()).collect();
            if !arabic.is_empty() && !rows.contains(&arabic) {
                rows.push(arabic);
            }
        }
        assert!(rows.len() >= 2, "{}", rows.len());
        assert!(rows[0][0].1 > 120.0, "after the button: {}", rows[0][0].1);
        for (i, r) in rows.iter().enumerate() {
            let (left, right) = (r[0].1, r[r.len() - 1].2);
            // (egui takes such a row for as much narrower as the dots are wide.)
            assert!(right <= 70.0 + width + 16.0, "{width}: row {i} ends at {right}");
            assert!(i == 0 || (69.0..74.5).contains(&left), "{width}: row {i} begins at {left}");
        }
    }
}

/// Does what is marked from `parts` cover the letters `cols` of `text`, and no other?
fn covers(text: &str, drawn: &[(char, f32, f32)], parts: &[(f32, f32)], cols: std::ops::Range<usize>) {
    let marked: String = text.chars().skip(cols.start).take(cols.len()).collect();
    for g in drawn.iter().filter(|g| g.0 != ' ') {
        let middle = (g.1 + g.2) / 2.0;
        assert_eq!(parts.iter().any(|p| p.0 <= middle && middle <= p.1), marked.contains(g.0), "{text:?} {cols:?}: {:?} at {}..{}, marked {parts:?}", g.0, g.1, g.2);
    }
}

/// Purpose: a problem's underline is under its letters. Input: ranges that
/// hold a whole Arabic word, a part of one, and an Arabic and a Latin word.
#[test]
fn a_problem_is_underlined_under_its_letters() {
    for (lang, text, cols) in [(Lang::JavaScript, "const عدد = 1", 6..9), (Lang::Plain, "سطر abc", 1..5), (Lang::Rust, "let x = \"خط abc\";", 9..11)] {
        let mut h = Harness::of(lang, &format!("{text}\nx\n"));
        h.problems = vec![editor::Problem { line: 0, col: cols.start, end_line: 0, end_col: cols.end, severity: editor::Severity::Error, message: "m".into() }];
        let out = h.frame(vec![]);
        let parts: Vec<(f32, f32)> = out
            .shapes
            .iter()
            .filter_map(|s| if let Shape::Path(p) = &s.shape { Some(p) } else { None })
            .filter(|p| p.points.len() > 1 && p.points[0].x > 58.0)
            .map(|p| (p.points[0].x, p.points[p.points.len() - 1].x + 3.0))
            .collect();
        covers(text, &letters(&out, 10.0), &parts, cols);
    }
}

/// The same for the boxes of a template being filled in.
#[test]
fn a_template_stop_is_boxed_around_its_letters() {
    let mut h = Harness::of(Lang::JavaScript, "\nx\n");
    let e = kernway::snippet::expand("const ${1:عدد} = $0", &|_| None);
    editor::insert_snippet(&mut h.doc, &mut h.st, 0, 0, &e, 0.0);
    let out = h.frame(vec![]);
    let accent = kernway::theme::palette().accent;
    let parts: Vec<(f32, f32)> = out.shapes.iter().filter_map(|s| if let Shape::Rect(r) = &s.shape { (r.stroke.color == accent && r.stroke.width == 1.5).then_some((r.rect.min.x, r.rect.max.x)) } else { None }).collect();
    covers("const عدد = ", &letters(&out, 10.0), &parts, 6..9);
}

/// The letters of each of `lines`, all on one tall screen.
fn in_the_editor(lang: Lang, lines: &[String]) -> Vec<Vec<(char, f32, f32)>> {
    let mut h = Harness::of(lang, &format!("{}\n", lines.join("\n")));
    let row = h.st.caret_rect.unwrap().height() + 2.0;
    let (doc, st) = (&mut h.doc, &mut h.st);
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1200.0, row * (lines.len() + 3) as f32))), time: Some(h.time + 1.0), ..Default::default() };
    let mut out = h.ctx.run_ui(raw, |ui| {
        let deco = Decorations { lang, breakpoints: &[], exec_line: None, font_size: 20.0, marks: &[], hints: &[], problems: &[], problem_tips: true, bulb: None, annotations: &[], stripes: &[], scroll_marks: &[] };
        editor::show(ui, "ed", doc, st, &deco);
    });
    out.textures_delta.clear();
    (0..lines.len()).map(|i| letters(&out, (i as f32 + 0.5) * row)).collect()
}

/// Characters drawn as nothing that Unicode lets turn a text around, or part it.
const UNSEEN: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{206A}', '\u{206F}', '\u{FEFF}',
];

/// Purpose (security, "Trojan Source"): what is read is what is written: a
/// character that cannot be seen changes no order, in the editor or in a
/// label. Input: lines with such characters in the ways that are known to
/// deceive, then each of them at each place of some lines. Expected: the
/// letters drawn are, in place and order, those of the line without them.
#[test]
fn an_unseen_character_changes_no_order() {
    let without = |s: &str| s.chars().filter(|c| !UNSEEN.contains(c)).collect::<String>();
    let mut lines: Vec<(Lang, String)> = vec![
        (Lang::Python, "x = \"\u{202E}resu\u{202C} ع\"".into()),
        (Lang::Python, "pay(\"\u{61C}10 20 30\", 5)".into()),
        (Lang::Plain, "\u{61C}10 20 30".into()),
        (Lang::Plain, "\u{61C}10 20 30 40 50 60 70".into()),
        (Lang::Plain, "photo_ع\u{202E}gpj.exe".into()),
        (Lang::Plain, "\u{202D}العربية abc".into()),
    ];
    for (lang, text) in [(Lang::JavaScript, "عدد = \"خط 12 (a)\"; // سطر b"), (Lang::Plain, "abc خط 12 (a)")] {
        let n = text.chars().count();
        for c in UNSEEN {
            for at in 0..=n {
                lines.push((lang, text.chars().take(at).chain([c]).chain(text.chars().skip(at)).collect()));
            }
        }
    }
    let near = |a: &[(char, f32, f32)], b: &[(char, f32, f32)]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 1.1);
    let spelt = |drawn: &[(char, f32, f32)]| drawn.iter().map(|g| g.0).collect::<Vec<_>>();
    let mut wrong = vec![];
    for lang in [Lang::Python, Lang::Plain, Lang::JavaScript] {
        let here: Vec<&String> = lines.iter().filter(|l| l.0 == lang).map(|l| &l.1).collect();
        let expected = in_the_editor(lang, &here.iter().map(|l| without(l)).collect::<Vec<_>>());
        let drawn = in_the_editor(lang, &here.iter().map(|l| l.to_string()).collect::<Vec<_>>());
        for ((text, drawn), expected) in here.iter().zip(drawn).zip(expected) {
            assert!(!expected.is_empty());
            if !near(&drawn, &expected) {
                wrong.push(format!("editor {text:?}: {:?}", spelt(&drawn)));
            }
        }
    }
    let ctx = context();
    let label = |text: &str, wrap: egui::TextWrapMode, code: bool| -> Vec<(char, f32, f32)> {
        let out = boxed(&ctx, 60.0, |ui| {
            let text = egui::RichText::new(text);
            ui.add(egui::Label::new(if code { text.monospace() } else { text }).wrap_mode(wrap));
        });
        (4..60).step_by(4).flat_map(|y| letters(&out, y as f32)).collect()
    };
    for (i, (_, text)) in lines.iter().enumerate() {
        // (The ones known to deceive: also on several rows, and shortened.)
        for wrap in [egui::TextWrapMode::Extend, egui::TextWrapMode::Wrap, egui::TextWrapMode::Truncate].into_iter().take(if i < 6 { 3 } else { 1 }) {
            for code in [false, true] {
                let (drawn, expected) = (label(text, wrap, code), label(&without(text), wrap, code));
                if !near(&drawn, &expected) {
                    wrong.push(format!("label {wrap:?} (code: {code}) {text:?}: {:?}", spelt(&drawn)));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.iter().take(40).cloned().collect::<Vec<_>>().join("\n"));
}

/// Purpose: ← and → go on past the side of a line. Input: a line that runs
/// from the right, one from the left, each between two others. Expected: the
/// side where the text ends leads to the next line, the other to the one before.
#[test]
fn an_arrow_leaves_the_line_the_way_the_text_runs() {
    let end = 1;
    for (text, key, to) in [
        ("العربية abc", Key::ArrowLeft, (2, 0)),
        ("العربية abc", Key::ArrowRight, (0, end)),
        ("abc العربية", Key::ArrowLeft, (0, end)),
        ("abc العربية", Key::ArrowRight, (2, 0)),
        ("العربية", Key::ArrowLeft, (2, 0)),
        ("    let خط = 1", Key::ArrowLeft, (0, end)),
    ] {
        for from in [0, text.chars().count()] {
            let mut h = Harness::of(if text.contains("let") { Lang::Rust } else { Lang::Plain }, &format!("x\n{text}\ny\n"));
            h.st.cursor = (1, from);
            h.frame(vec![]);
            for _ in 0..40 {
                h.key(key, Modifiers::NONE);
                if h.st.cursor.0 != 1 {
                    break;
                }
            }
            assert_eq!(h.st.cursor, to, "{text:?} from {from}, {key:?}");
        }
    }
}

/// Purpose: the caret of a field being typed in is egui's, so its text is
/// too — also when it is longer than the field and has scrolled.
#[test]
fn a_field_typed_in_is_left_when_it_has_scrolled() {
    let ctx = context();
    let mut text = "دافع عن الخط abc أضف اللعبة إلى قائمة أمنياتك دافع عن الخط".to_string();
    let id = egui::Id::unique("field");
    let mut out = None;
    for i in 0..4 {
        let mut o = ctx.run_ui(input(if i == 2 { vec![Event::Key { key: Key::End, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }] } else { vec![] }), |ui| {
            ui.horizontal(|ui| {
                ui.add_space(400.0);
                ui.add(egui::TextEdit::singleline(&mut text).id(id).desired_width(150.0));
                ui.label("خط سطر abc");
            });
            ui.memory_mut(|m| m.request_focus(id));
        });
        o.textures_delta.clear();
        out = Some(o);
    }
    let found = texts(&out.unwrap());
    let field = found.iter().find(|t| t.galley.job.text == text);
    assert!(field.is_some(), "it was put in another order: {:?}", found.iter().map(|t| (t.pos.x, t.galley.job.text.clone())).collect::<Vec<_>>());
    assert!(field.unwrap().pos.x < 390.0, "the test must scroll it: {}", field.unwrap().pos.x);
    assert!(!found.iter().any(|t| t.galley.job.text == "خط سطر abc"), "a label beside it is still put in order");
}

/// A bracket that is turned keeps the mark on it.
#[test]
fn a_turned_bracket_keeps_its_mark() {
    let out = Harness::of(Lang::Plain, "خط (\u{301}خط)\nx\n").frame(vec![]);
    assert!(texts(&out).iter().any(|t| t.galley.job.text.contains(")\u{301}")));
    let out = boxed(&context(), 300.0, |ui| {
        ui.label("خط خط(\u{301}خط خط");
    });
    assert!(texts(&out).iter().any(|t| t.galley.job.text.contains(")\u{301}")));
}

/// Where the caret leaned to is forgotten once it has been elsewhere.
#[test]
fn a_caret_that_comes_back_does_not_lean() {
    let mut h = Harness::of(Lang::Plain, "العربية abc\nx\n");
    let upright = h.caret(8);
    let left = letters(&h.frame(vec![]), 10.0)[0].1;
    assert!(upright > left + 5.0, "two places: {upright}, {left}");
    h.click(left);
    assert_eq!(h.st.cursor, (0, 8));
    assert!((h.st.caret_rect.unwrap().min.x - left).abs() < 1.6);
    h.caret(3);
    assert_eq!(h.caret(8), upright);
}

/// Every script egui draws from the right; [`kernway::bidi::needed`] sees each.
#[test]
fn every_script_from_the_right_is_known() {
    for c in ['\u{590}', 'א', 'ا', 'ܐ', 'ހ', 'ߊ', '\u{8FF}', '\u{FB1D}', '\u{FDFF}', '\u{FE70}', '\u{FEFC}', '\u{1E900}', '\u{1E943}', '\u{10D00}', '\u{10D23}'] {
        assert!(kernway::bidi::needed(&format!("a {c}")), "{c:?}");
    }
    for s in ["abc", "Tiếng Việt", "中文", "ไทย", "🙂", "— … ’", "\u{FEFF}a"] {
        assert!(!kernway::bidi::needed(s), "{s}");
    }
}

/// A line of thousands of letters costs what is seen of it.
#[test]
fn only_what_is_seen_of_a_long_line_is_drawn() {
    let phrase = "دافع عن الخط (abc) أضف اللعبة إلى قائمة أمنياتك ١٢٣، ";
    let text = phrase.repeat(8000 / phrase.chars().count());
    let mut h = Harness::of(Lang::Plain, &format!("{text}\nx\n"));
    let n = text.chars().count();
    // The letters of the line, wherever its text begins (left of the screen when scrolled).
    let line = |out: &egui::FullOutput| -> Vec<(char, f32)> {
        let all = texts(out).into_iter().filter(|t| t.galley.job.text.chars().any(|c| matches!(c, 'ا'..='ي')));
        all.flat_map(|t| t.galley.rows.iter().flat_map(|r| r.row.glyphs.iter().filter(|g| g.advance_width > 0.0).map(|g| (g.chr, t.pos.x + r.pos.x + g.pos.x)).collect::<Vec<_>>()).collect::<Vec<_>>()).collect()
    };
    let turned: String = "دافع عن".chars().rev().collect();
    for col in [0, n / 2, n / 3, n] {
        h.st.cursor = (0, col);
        h.st.scroll_to_cursor = true;
        h.frame(vec![]);
        let drawn = line(&h.frame(vec![]));
        let seen: String = drawn.iter().filter(|g| g.1 > 60.0 && g.1 < 1200.0).map(|g| g.0).collect();
        assert!(drawn.len() < 600, "{col}: {} letters laid out", drawn.len());
        assert!(seen.chars().count() > 50 && seen.contains(&turned), "{col}: {:?}", seen.chars().collect::<Vec<_>>());
    }
}

/// What is drawn of a row at `y`, from the left.
fn spelt(out: &egui::FullOutput, y: f32) -> String {
    letters(out, y).iter().map(|g| g.0).collect()
}

/// A line of code as it must be read: every sign and word where the file has
/// it, an Arabic word's letters from the right, its numbers as they are.
fn by_words(text: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let text: Vec<char> = text.chars().collect();
    let mut out = String::new();
    for part in text.chunk_by(|a, b| word(*a) && word(*b)) {
        if part.iter().find(|c| c.is_alphabetic()).is_some_and(|c| *c >= '\u{590}') {
            let groups: Vec<&[char]> = part.chunk_by(|a, b| a.is_numeric() && b.is_numeric()).collect();
            groups.iter().rev().for_each(|g| out.extend(g.iter()));
        } else {
            out.extend(part);
        }
    }
    out
}

/// `text` in every label that holds code, and what each shows.
fn code_labels(ctx: &egui::Context, text: &str) -> Vec<(&'static str, String)> {
    let mut all = vec![];
    // Git, Local History, SFTP: one function paints their diffs.
    let out = boxed(ctx, 1100.0, |ui| kernway::chrome::diff_view(ui, &format!("+{text}\n")));
    all.push(("diff", spelt(&out, 12.0).chars().skip(1).collect()));
    all.push(("permission box", spelt(&boxed(ctx, 1100.0, |ui| drop(ui.add(kernway::modules::agent::asked(text)))), 12.0)));
    // A search result: a part of it on another ground, wherever it is.
    let chars: Vec<char> = text.chars().collect();
    let mut job = egui::text::LayoutJob::default();
    for (i, part) in chars.chunks(chars.len() / 3 + 1).enumerate() {
        let background = if i == 1 { egui::Color32::YELLOW } else { egui::Color32::TRANSPARENT };
        job.append(&part.iter().collect::<String>(), 0.0, egui::TextFormat { font_id: egui::FontId::monospace(12.5), background, ..Default::default() });
    }
    job.wrap.max_rows = 1;
    all.push(("search result", spelt(&boxed(ctx, 1100.0, |ui| drop(ui.label(job.clone()))), 12.0)));
    // In the window's font: the Structure list, a debugger's value beside a line.
    let sym = kernway::outline::Sym { name: text.into(), kind: "function", detail: String::new(), depth: 0, start_line: 0, end_line: 0, line: 0, col: 0 };
    let job = kernway::app::structure_row(&sym, &[1], egui::Color32::RED);
    all.push(("structure", spelt(&boxed(ctx, 1100.0, |ui| drop(ui.label(job.clone()))), 12.0)));
    let hints = [editor::Hint { line: 0, text: text.into(), color: egui::Color32::RED, icon: None }];
    let mut doc = Document::empty();
    doc.insert(0, "x\n");
    let mut st = EditorState::default();
    let mut out = ctx.run_ui(input(vec![]), |ui| {
        let deco = Decorations { lang: Lang::Rust, breakpoints: &[], exec_line: None, font_size: 14.0, marks: &[], hints: &hints, problems: &[], problem_tips: true, bulb: None, annotations: &[], stripes: &[], scroll_marks: &[] };
        editor::show(ui, "ed", &mut doc, &mut st, &deco);
    });
    out.textures_delta.clear();
    all.push(("debugger's value", spelt(&out, 9.0).chars().skip(1).collect()));
    all
}

fn wrong_in_labels(ctx: &egui::Context, text: &str, wrong: &mut Vec<String>) {
    for (place, shown) in code_labels(ctx, text) {
        if shown != by_words(text) {
            wrong.push(format!("{place} {text:?}: {:?}", shown.chars().collect::<Vec<_>>()));
        }
    }
}

/// Purpose: a command to approve, a change to commit, is read as it is
/// written. Input: commands and code whose Arabic names a guess at sentences,
/// strings or comments has swapped. Expected: in every label that holds code
/// the words stand in the file's order.
#[test]
fn code_in_a_label_keeps_the_files_order() {
    let ctx = context();
    let mut wrong = vec![];
    for text in [
        "cp ا1 ا2",
        "SELECT ا1 ا2 FROM ج",
        "ا1 ا2 ا3 = ا4;",
        "ا1. ا2",
        "ا1 ! ا2",
        "ا1 5 ا2",
        "print(f\"{س}\", ا1, ا2)",
        "f(b\"\\\\\", ا1, ا2)",
        "a`\\`, ا1, ا2)",
        "html`\"${ا1}` + f(ا2, \"ا3\")",
        "Open(@\"C:\\\", ا1, ا2);",
        "f::<'a>(ا1, ا2, ' ')",
        "ا1؛ (ا2)؛ ا3",
        "    let عدد = 1;",
        "    عدد - سعر * 2",
        "return عدد + 1; // نوع قيمة",
        "عدد // سعر + 1",
    ] {
        wrong_in_labels(&ctx, text, &mut wrong);
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The same for lines nobody has thought of: names, signs, quotes, prefixes
/// and spaces in any order.
#[test]
fn any_code_in_a_label_keeps_the_files_order() {
    const NAMES: [&str; 10] = ["ا1", "عدد", "سعر٢", "x", "ب_ج", "f1", "قيمة", "12", "ا", "return"];
    const SIGNS: [&str; 45] = [
        " ", " ", " ", "  ", "=", "+", "-", "*", "/", "//", "--", "#", "# ", "!", ".", ". ", ",", ", ", ";", "؛", "،", "؟", "(", ")", "[", "]", "{", "}", "<", ">", "&", "|", "$", "@", "?", ":", "/*", "*/", "\"", "'", "`", "\\", " \"", "\" ", "' ",
    ];
    let ctx = context();
    let mut wrong = vec![];
    // (Always the same ones.)
    let mut seed = 20261224u64;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    for _ in 0..400 {
        let mut text = String::new();
        for _ in 0..3 + next(6) {
            text += NAMES[next(NAMES.len())];
            for _ in 0..1 + next(3) {
                text += SIGNS[next(SIGNS.len())];
            }
            // (A string's prefix.)
            if next(4) == 0 {
                text += [" f\"", " b'", " r#\"", " $\"", " @\"", " &'"][next(6)];
            }
        }
        text += "ا2";
        // (The window's font draws these as one arrow.)
        for arrow in ["=>", "->", "<-"] {
            text = text.replace(arrow, "=");
        }
        wrong_in_labels(&ctx, &text, &mut wrong);
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.iter().take(30).cloned().collect::<Vec<_>>().join("\n"));
}

/// Purpose: names in the editor that are not of one text stay in the file's
/// order. Input: a tag with its attributes, a C# string with a prefix, a
/// quote in a regular expression. Expected: as [`by_words`].
#[test]
fn the_editor_keeps_the_order_of_names() {
    let mut wrong = vec![];
    for (lang, text) in [
        (Lang::Xml, "<ا ب=\"ج\">"),
        (Lang::Xml, "<ا ب=\"ج\" د=\"ه\"/>"),
        (Lang::CSharp, "f($\"خط\", ا1, ا2);"),
        (Lang::CSharp, "f(@\"خط\", ا1, ا2);"),
        (Lang::Python, "f(f\"خط\", ا1, ا2)"),
        (Lang::Rust, "f(r#\"خط\"#, ا1, ا2)"),
        (Lang::JavaScript, "s.replace(/\"/g, ا1, ا2);"),
        (Lang::JavaScript, "f(/[/\"]\\//, ا1, ا2);"),
        (Lang::JavaScript, "a / ا1 / \"خط\""),
        (Lang::Java, "نوع2 عدد = 12;"),
        (Lang::TypeScript, "<ا1 x=\"خط\" /></ا2>"),
    ] {
        let shown: String = in_the_editor(lang, &[text.to_string()])[0].iter().map(|g| g.0).collect();
        if shown != by_words(text) {
            wrong.push(format!("{lang:?} {text:?}: {:?}", shown.chars().collect::<Vec<_>>()));
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Purpose: a program's output is marked as such: its sentences are read as
/// sentences. Expected: words that follow each other run from the right,
/// times, names and numbers stay in their place; not marked, word by word.
#[test]
fn words_in_the_console_are_read_from_the_right() {
    let turned = |s: &str| s.chars().rev().collect::<String>();
    let ctx = context();
    for (text, shown) in [
        ("13:46:19 دافع عن الخط (abc) ١٢٣", format!("13:46:19 {} (abc) ١٢٣", turned("دافع عن الخط"))),
        ("Build نجح في 12 ثانية", format!("Build {} 12 {}", turned("ثانية"), turned("نجح في"))),
        ("تم الحفظ. أعد المحاولة؟", turned("تم الحفظ. أعد المحاولة؟")),
        ("status=ok دافع عن الخط", format!("status=ok {}", turned("دافع عن الخط"))),
        ("don't دافع عن can't", format!("don't {} can't", turned("دافع عن"))),
        ("عدد = 1", format!("{} = 1", turned("عدد"))),
        // Columns stay where they are, whatever is in them.
        ("سعر    5    عدد    7", format!("{}    5    {}    7", turned("سعر"), turned("عدد"))),
        ("سعر  عدد  قيمة", format!("{}  {}  {}", turned("سعر"), turned("عدد"), turned("قيمة"))),
    ] {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), egui::FontId::monospace(12.5), egui::Color32::RED);
        let show = |job: &egui::text::LayoutJob| spelt(&boxed(&ctx, 900.0, |ui| drop(ui.add(egui::Label::new(job.clone()).extend()))), 12.0).chars().collect::<Vec<_>>();
        let words = show(&job);
        assert_eq!(words, by_words(text).chars().collect::<Vec<_>>(), "{text:?}, not marked");
        kernway::bidi::mark(&mut job, kernway::bidi::Reads::Prose);
        assert_eq!(show(&job), shown.chars().collect::<Vec<_>>(), "{text:?}");
    }
    // Shortened: what was left out is marked at the right.
    let out = boxed(&ctx, 200.0, |ui| {
        ui.add(egui::Label::new(egui::RichText::new("let s = \"العربية الطويلة جدا abc العربية\";").monospace()).truncate());
    });
    let shown = spelt(&out, 12.0);
    assert!(shown.starts_with("let s = ") && shown.ends_with('…'), "{:?}", shown.chars().collect::<Vec<_>>());
}

/// Purpose: what a long label costs grows with its rows, not with their
/// square (1,000 rows took 4.5 s). Input: labels of 100 and of 2,000 rows.
/// Expected: twenty times the rows, far from four hundred times the time.
#[test]
fn a_long_label_costs_as_much_as_its_rows() {
    let ctx = context();
    let took = |rows: usize, i: usize| {
        let text = format!("let عدد{i} = قيمة + 1; f(سعر, 2)\n").repeat(rows);
        let paint = |ctx: &egui::Context| boxed(ctx, 900.0, |ui| drop(ui.monospace(&text)));
        let t = std::time::Instant::now();
        paint(&ctx);
        t.elapsed().as_secs_f64()
    };
    let best = |v: Vec<f64>| v.into_iter().fold(f64::MAX, f64::min);
    let few = best((0..5).map(|i| took(100, i)).collect());
    let many = best((5..9).map(|i| took(2000, i)).collect());
    println!("100 rows {:.1} ms, 2000 rows {:.1} ms", few * 1000.0, many * 1000.0);
    // (Other tests run beside it.)
    assert!(many < few * 150.0, "100 rows {few} s, 2000 rows {many} s");
}

/// Purpose: nothing is underlined where nothing is written. Input: a problem
/// that begins at an unseen character after an Arabic word. Expected: one
/// line, under the ` =` after it.
#[test]
fn an_unseen_character_is_not_underlined() {
    let mut h = Harness::of(Lang::Rust, "let عدد\u{200F} = 1\nx\n");
    h.problems = vec![editor::Problem { line: 0, col: 7, end_line: 0, end_col: 10, severity: editor::Severity::Error, message: "m".into() }];
    let out = h.frame(vec![]);
    let lines = out.shapes.iter().filter(|s| matches!(&s.shape, Shape::Path(p) if p.points.len() > 1 && p.points[0].x > 58.0)).count();
    assert_eq!(lines, 1);
}

/// Purpose: what a search has found is seen when it begins inside an Arabic
/// word (one shape, which cannot be cut). Expected: the word is marked.
#[test]
fn a_find_inside_an_arabic_word_is_seen() {
    let mut job = egui::text::LayoutJob::default();
    for (part, background) in [("let ع", egui::Color32::TRANSPARENT), ("د", egui::Color32::YELLOW), ("د = 1", egui::Color32::TRANSPARENT)] {
        job.append(part, 0.0, egui::TextFormat { font_id: egui::FontId::monospace(12.5), background, ..Default::default() });
    }
    let out = boxed(&context(), 900.0, |ui| drop(ui.label(job.clone())));
    let marked: Vec<String> = texts(&out).iter().flat_map(|t| t.galley.job.sections.iter().filter(|s| s.format.background == egui::Color32::YELLOW).map(|s| t.galley.job.text[s.byte_range.start.0..s.byte_range.end.0].to_string()).collect::<Vec<_>>()).collect();
    assert_eq!(marked, ["عدد"]);
}
