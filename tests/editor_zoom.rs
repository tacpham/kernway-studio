//! Headless UI test: Ctrl + mouse wheel over the editor must request a font
//! zoom, a plain wheel must scroll instead.

use eframe::egui::{self, pos2, vec2, Event, Modifiers, MouseWheelSource, MouseWheelUnit, RawInput, Rect, TouchPhase};
use kernway::buffer::Document;
use kernway::editor::{self, Decorations, EditorEvent, EditorState};
use kernway::highlight::Lang;

struct Harness {
    ctx: egui::Context,
    doc: Document,
    st: EditorState,
}

impl Harness {
    fn new() -> Self {
        let ctx = egui::Context::default();
        // Same configuration as the app.
        ctx.options_mut(|o| o.input_options.zoom_modifier = Modifiers::CTRL | Modifiers::COMMAND);
        let mut doc = Document::empty();
        let text: String = (0..500).map(|i| format!("line {i}\n")).collect();
        doc.insert(0, &text);
        Self { ctx, doc, st: EditorState::default() }
    }

    /// Runs one frame; returns the product of all zoom factors requested.
    fn frame(&mut self, mut events: Vec<Event>, modifiers: Modifiers) -> f32 {
        events.insert(0, Event::ModifiersChanged(modifiers));
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut zoom = 1.0;
        let (doc, st) = (&mut self.doc, &mut self.st);
        let mut out = self.ctx.run_ui(raw, |ui| {
            let deco = Decorations { lang: Lang::Plain, breakpoints: &[], exec_line: None, font_size: 13.0, marks: &[], hints: &[], problems: &[], problem_tips: true, bulb: None, annotations: &[], stripes: &[], scroll_marks: &[] };
            for e in editor::show(ui, "ed", doc, st, &deco) {
                if let EditorEvent::Zoom(f) = e {
                    zoom *= f;
                }
            }
        });
        out.textures_delta.clear(); // headless: no renderer applies the font atlas
        zoom
    }

    fn wheel(&mut self, dy: f32, modifiers: Modifiers) -> f32 {
        let ev = Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, dy), phase: TouchPhase::Move, source: MouseWheelSource::Wheel, modifiers };
        let mut z = self.frame(vec![ev], modifiers);
        // Allow for any smoothing over subsequent frames.
        for _ in 0..10 {
            z *= self.frame(vec![], modifiers);
        }
        z
    }
}

#[test]
fn ctrl_wheel_zooms_editor_font() {
    let mut h = Harness::new();
    h.frame(vec![Event::PointerMoved(pos2(400.0, 300.0))], Modifiers::NONE);
    let zin = h.wheel(1.0, Modifiers::CTRL);
    assert!(zin > 1.01, "Ctrl+wheel up should zoom in, got {zin}");
    let zout = h.wheel(-1.0, Modifiers::CTRL);
    assert!(zout < 0.99, "Ctrl+wheel down should zoom out, got {zout}");
    // ⌘ + wheel works too (macOS).
    let zcmd = h.wheel(1.0, Modifiers::MAC_CMD | Modifiers::COMMAND);
    assert!(zcmd > 1.01, "Cmd+wheel should zoom in, got {zcmd}");
}

#[test]
fn plain_wheel_scrolls_without_zoom() {
    let mut h = Harness::new();
    h.frame(vec![Event::PointerMoved(pos2(400.0, 300.0))], Modifiers::NONE);
    let z = h.wheel(-5.0, Modifiers::NONE);
    assert!((z - 1.0).abs() < 1e-6, "plain wheel must not zoom, got {z}");
}

/// Regression: an empty text event (sent by some platforms on focus / dead keys)
/// must not mark an untouched document as modified.
#[test]
fn empty_text_event_does_not_dirty_document() {
    let mut h = Harness::new();
    h.doc.dirty = false;
    h.st.request_focus = true; // as the app does when a tab is opened
    h.frame(vec![], Modifiers::NONE);
    h.frame(vec![], Modifiers::NONE);
    h.frame(vec![Event::Text(String::new()), Event::Paste(String::new())], Modifiers::NONE);
    assert!(!h.doc.dirty, "empty text input must not modify the document");
    h.frame(vec![Event::Text("x".into())], Modifiers::NONE);
    assert!(h.doc.dirty, "real typing still edits");
}
