//! Typing through an input method (Vietnamese Telex/VNI, Chinese, Japanese…).
//!
//! While a word is being composed, the key that ends it (a space, a
//! punctuation mark) can reach kernway *before* the input method commits the
//! word: `Text(" ")` then `Ime(Commit("dù"))`, in the same frame or the next.
//! egui's text fields and kernway's editor then put the space before the
//! word, and a sentence typed in Vietnamese comes out with its words stuck
//! together ("mắcdùtôi"). [`Ime::reorder`] runs on every frame's events before
//! any widget sees them: text typed while a composition is open is held and
//! put right after the commit that closes it.

use eframe::egui::{Event, ImeEvent, Key};

#[derive(Default)]
pub struct Ime {
    /// A word is being composed (a non-empty preedit, not yet committed).
    composing: bool,
    /// The word as composed so far (the last preedit).
    preedit: String,
    /// A commit kernway made itself: the input method's own, if it still
    /// comes, is the same word and is dropped (no word typed twice).
    made: Option<String>,
    /// Text typed while composing, waiting for a commit that is on its way.
    held: Vec<Event>,
    /// A word was just committed and nothing typed since: the space that ended
    /// it may still show up, as a key release only (see below). Not counted in
    /// frames — the window repaints a few times in between, with no events.
    after_commit: bool,
    /// Keys seen pressed (their release is an ordinary one). A space or a
    /// punctuation key released without having been pressed was swallowed.
    down: std::collections::HashSet<Key>,
}

/// What a key types when an input method swallowed its press: a space, or a
/// punctuation mark (`?` `,` `.` `!`…). Letters and digits are left to the
/// input method (they are part of words).
fn swallowed_text(key: Key) -> Option<String> {
    if key == Key::Space {
        return Some(" ".into());
    }
    let s = key.symbol_or_name();
    let mut cs = s.chars();
    match (cs.next(), cs.next()) {
        (Some(c), None) if !c.is_alphanumeric() && !c.is_whitespace() => Some(c.to_string()),
        _ => None,
    }
}

/// Shift, Ctrl, Alt, Cmd: pressed while a word is composed, they are part of
/// typing (Shift for `?`), not the end of the word.
fn is_modifier(key: Key) -> bool {
    let n = format!("{key:?}");
    ["Shift", "Control", "Ctrl", "Alt", "Option", "Super", "Meta", "Command"].iter().any(|m| n.starts_with(m))
}

impl Ime {
    /// Two kinds of input methods, both seen on macOS:
    /// * some **never commit**: the word stays a preedit and the next key (a
    ///   space, Enter…) just arrives (`Preedit "chữa"`, `Key Space`,
    ///   `Text " "`, `Preedit "t"`… — measured with a Vietnamese IME). The
    ///   key that comes through means the word is done: kernway commits it
    ///   first, then lets the key through.
    /// * others commit, sometimes after the key that ended the word (`Text
    ///   " "` then `Commit "dù"`). When that commit is in the same frame, the
    ///   key waits for it; when it comes in a later frame it is the word
    ///   kernway already committed, and is dropped.
    ///
    /// And VIST (recorded on macOS, 2026-12-01): the space that ends a word
    /// commits it and is then lost — kernway gets `Commit "tại"` and the space
    /// key's *release* only, never its press nor a `Text " "`, so every word
    /// stuck to the next. A space released without having been pressed, right
    /// after a commit, is that space: it is put back after the word.
    pub fn reorder(&mut self, events: &mut Vec<Event>) {
        log_events("in ", events);
        for e in events.iter() {
            if let Event::Key { key, pressed: true, .. } = e {
                self.down.insert(*key);
            }
        }
        if !self.composing && self.held.is_empty() && self.made.is_none() && !self.after_commit && !events.iter().any(|e| matches!(e, Event::Ime(_))) {
            for e in events.iter() {
                if let Event::Key { key, pressed: false, .. } = e {
                    self.down.remove(key);
                }
            }
            return; // no input method at work: nothing to change
        }
        // Typing anew (a new word, a character, a key pressed) ends the wait.
        if events.iter().any(|e| matches!(e, Event::Ime(ImeEvent::Preedit { text, .. }) if !text.is_empty()) || matches!(e, Event::Text(_) | Event::Paste(_)) || matches!(e, Event::Key { pressed: true, key, .. } if swallowed_text(*key).is_none() && !is_modifier(*key))) {
            self.after_commit = false;
        }
        let commit_coming = events.iter().any(|e| matches!(e, Event::Ime(ImeEvent::Commit(t)) if !t.is_empty()));
        let mut out = Vec::with_capacity(events.len() + self.held.len() + 1);
        for e in events.drain(..) {
            match &e {
                Event::Ime(ImeEvent::Preedit { text, .. }) => {
                    // (An empty one clears; it comes with the input method's own commit of
                    // a word kernway already committed — `made` must survive it.)
                    if !text.is_empty() {
                        self.made = None;
                    }
                    if text.is_empty() {
                        // Composition cleared: what was typed meanwhile goes now.
                        self.composing = false;
                        self.preedit.clear();
                        out.push(e);
                        out.append(&mut self.held);
                    } else {
                        self.composing = true;
                        self.preedit = text.clone();
                        out.push(e);
                    }
                }
                Event::Ime(ImeEvent::Commit(t)) => {
                    if !self.composing && self.made.as_deref() == Some(t.as_str()) {
                        self.made = None; // the input method's own commit of a word kernway committed
                        continue;
                    }
                    self.composing = false;
                    self.preedit.clear();
                    self.made = None;
                    if !t.is_empty() {
                        self.after_commit = true;
                    }
                    out.push(e);
                    out.append(&mut self.held);
                }
                Event::Key { key, pressed: false, .. } => {
                    let pressed_before = self.down.remove(key);
                    if !pressed_before
                        && self.after_commit
                        && let Some(t) = swallowed_text(*key)
                    {
                        out.push(Event::Text(t)); // what the input method swallowed with the word
                        self.after_commit = false;
                    }
                    out.push(e);
                }
                Event::Key { key, pressed: true, .. } if self.composing && is_modifier(*key) => out.push(e),
                Event::Text(_) | Event::Key { pressed: true, .. } if self.composing => {
                    if commit_coming {
                        self.held.push(e);
                    } else {
                        let word = std::mem::take(&mut self.preedit);
                        out.push(Event::Ime(ImeEvent::Commit(word.clone())));
                        self.made = Some(word);
                        self.composing = false;
                        out.push(e);
                    }
                }
                _ => out.push(e),
            }
        }
        *events = out;
        log_events("out", events);
    }
}

/// `KERNWAY_IME_LOG=<file>`: each frame's typing events (input method, text,
/// keys) appended to that file as they arrive — to see what an input method
/// really sends before changing how they are handled.
fn log_events(what: &str, events: &[Event]) {
    use std::io::Write;
    static FILE: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let Some(f) = FILE.get_or_init(|| std::env::var_os("KERNWAY_IME_LOG").and_then(|p| std::fs::OpenOptions::new().create(true).append(true).open(p).ok()).map(std::sync::Mutex::new)) else { return };
    let typing: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Event::Ime(i) => Some(format!("Ime({i:?})")),
            Event::Text(t) => Some(format!("Text({t:?})")),
            Event::Key { key, pressed, modifiers, .. } => Some(format!("Key({key:?} {} {modifiers:?})", if *pressed { "down" } else { "up" })),
            Event::Paste(t) => Some(format!("Paste({t:?})")),
            _ => None,
        })
        .collect();
    if !typing.is_empty()
        && let Ok(mut f) = f.lock()
    {
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() % 100_000).unwrap_or(0);
        let _ = writeln!(f, "{ms:05} {what} {}", typing.join(" | "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event::*, ImeEvent::*};

    fn pre(t: &str) -> Event {
        Ime(Preedit { text: t.into(), active_range_chars: None })
    }
    fn words(frames: Vec<Vec<Event>>) -> String {
        let mut ime = super::Ime::default();
        let mut s = String::new();
        for mut f in frames {
            ime.reorder(&mut f);
            for e in f {
                match e {
                    Text(t) | Ime(Commit(t)) => s.push_str(&t),
                    _ => {}
                }
            }
        }
        s
    }

    /// Purpose: words typed with a Vietnamese input method keep their spaces
    /// (they came out stuck together: "mắcdùtôi"). Input: the space before the
    /// commit, in the same frame and in the next one; the normal order; plain
    /// typing. Expected: "dù a" every time, and plain text untouched.
    fn key(k: eframe::egui::Key) -> Event {
        eframe::egui::Event::Key { key: k, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }
    }

    /// Purpose: the Vietnamese input method measured on the user's Mac never
    /// commits (words came out stuck: "mắcdùtôi"). Input: its real events for
    /// "chữa tôi " (preedits, the Space key, Text " "). Expected: "chữa tôi ",
    /// each word committed once, before its space.
    #[test]
    fn an_input_method_that_never_commits() {
        use eframe::egui::Key as K;
        let frames = vec![
            vec![pre("c"), pre("ch"), pre("chu"), pre("chua"), pre("chưa"), pre("chữa")],
            vec![key(K::Space), Text(" ".into())],
            vec![pre("t"), pre("to"), pre("tô"), pre("tôi")],
            vec![key(K::Space), Text(" ".into())],
        ];
        assert_eq!(words(frames), "chữa tôi ");
        // Its commit, if one still comes later, is not typed twice.
        assert_eq!(words(vec![vec![pre("dù")], vec![key(K::Space), Text(" ".into())], vec![Ime(Commit("dù".into()))]]), "dù ");
    }

    #[test]
    fn a_space_typed_while_composing_follows_the_word() {
        assert_eq!(words(vec![vec![pre("du"), pre("dù")], vec![Text(" ".into()), Ime(Commit("dù".into()))], vec![Ime(Commit("a".into()))]]), "dù a");
        assert_eq!(words(vec![vec![pre("dù")], vec![Text(" ".into())], vec![Ime(Commit("dù".into()))], vec![Ime(Commit("a".into()))]]), "dù a");
        assert_eq!(words(vec![vec![pre("dù")], vec![Ime(Commit("dù".into())), Text(" ".into())], vec![Ime(Commit("a".into()))]]), "dù a");
        assert_eq!(words(vec![vec![Text("a".into()), Text(" ".into()), Text("b".into())]]), "a b");
        // A composition cancelled (Preedit "") before the next key: the word is dropped.
        assert_eq!(words(vec![vec![pre("x")], vec![pre(""), Text(" ".into())]]), " ");
    }

    /// Purpose: typing "tại sao" with VIST keeps its space (the words stuck
    /// together). Input: the events recorded from VIST on the person's Mac —
    /// preedits, then the commit, then only the space key's release. Expected:
    /// "tại sao ", and an ordinary space (pressed, typed, released) not doubled.
    #[test]
    fn vist_keeps_the_space_it_swallows() {
        let key = |pressed: bool| eframe::egui::Event::Key { key: eframe::egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        assert_eq!(
            words(vec![
                vec![pre("t"), pre("ta"), pre("tai"), pre("tại")],
                vec![pre(""), Ime(Commit("tại".into())), pre("")],
                // (the real window repaints with no events, and the last letter is released)
                vec![],
                vec![],
                vec![eframe::egui::Event::Key { key: eframe::egui::Key::J, physical_key: None, pressed: false, repeat: false, modifiers: Default::default() }],
                vec![key(false)],
                vec![pre("s"), pre("sa"), pre("sao")],
                vec![pre(""), Ime(Commit("sao".into())), pre("")],
                vec![key(false)],
            ]),
            "tại sao "
        );
        assert_eq!(words(vec![vec![Text("a".into())], vec![key(true), Text(" ".into())], vec![key(false)]]), "a ");
    }

    /// Purpose: Shift for `?` while a word is composed does not double the word,
    /// and the swallowed `?` comes back ("chậm chậmậm" was typed). Input: the
    /// recorded events — preedit "châm", Shift down, the input method's commit,
    /// then only the `?` key's release. Expected: "châm?" once.
    #[test]
    fn shift_for_a_question_mark_keeps_the_word_once() {
        let k = |key: eframe::egui::Key, pressed: bool| eframe::egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        assert_eq!(
            words(vec![
                vec![pre("c"), pre("ch"), pre("châ"), pre("châm")],
                vec![k(eframe::egui::Key::ShiftRight, true)],
                vec![pre(""), Ime(Commit("châm".into())), pre("")],
                vec![k(eframe::egui::Key::Questionmark, false)],
                vec![k(eframe::egui::Key::ShiftRight, false)],
            ]),
            "châm?"
        );
    }
}
