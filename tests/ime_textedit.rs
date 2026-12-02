//! Typing with the Vietnamese input method measured on the user's Mac, into a
//! real egui text field (the agent chat's composer, dialogs): words keep
//! their spaces once kernway's `ime::Ime` has put the events in order.

use eframe::egui::{self, Event, ImeEvent, Key};
use egui_kittest::Harness;

fn pre(t: &str) -> Event {
    Event::Ime(ImeEvent::Preedit { text: t.into(), active_range_chars: Some(t.chars().count()..t.chars().count()) })
}
fn space() -> Vec<Event> {
    vec![Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }, Event::Text(" ".into())]
}

/// Purpose: words typed in Vietnamese came out stuck together ("mắcdùtôi").
/// Input: the IME's real events for "chữa tôi " (preedits only, never a
/// commit; the space arrives as a key and text), through `ime::Ime` into a
/// TextEdit. Expected: "chữa tôi " — and, without the reordering, not.
#[test]
fn vietnamese_words_keep_their_spaces_in_a_text_field() {
    let frames = vec![
        vec![pre("c"), pre("ch"), pre("chu"), pre("chua"), pre("chưa"), pre("chữa")],
        space(),
        vec![pre("t"), pre("to"), pre("tô"), pre("tôi")],
        space(),
    ];
    let typed = |reorder: bool| -> String {
        let mut h = Harness::builder().with_accessibility_check(false).allow_missing_glyphs().build_ui_state(
            |ui, t: &mut String| {
                ui.add(egui::TextEdit::multiline(t)).request_focus();
            },
            String::new(),
        );
        h.run();
        let mut ime = kernway::ime::Ime::default();
        for f in &frames {
            let mut evs = f.clone();
            if reorder {
                ime.reorder(&mut evs);
            }
            for e in evs {
                h.event(e);
            }
            h.run();
        }
        h.state().clone()
    };
    assert_eq!(typed(true), "chữa tôi ");
    assert_ne!(typed(false), "chữa tôi ", "the test reproduces the bug without the fix");
}
