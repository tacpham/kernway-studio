//! Refactoring and Generate by the keys, as in IntelliJ: Rename (⇧F6),
//! Extract Variable / Method / Constant / Field / Parameter (⌥⌘V / M / C /
//! F / P), Inline (⌥⌘N), Change Signature (⌘F6), Refactor This (⌃T),
//! Generate (⌘N in the editor), Override / Implement Methods (⌃O / ⌃I),
//! Optimize Imports (⌃⌥O); Windows / Linux: IntelliJ's keys there.
//!
//! They are the language server's code actions (`textDocument/codeAction`,
//! filtered by kind and title, `crate::app::code_insight::Want`): one is
//! applied at once, several make a menu. Rename is `textDocument/rename`
//! (every file of the project); a file without a language server (shell,
//! SQL, PowerShell…) renames the word in that file.

use crate::app::App;
use super::code_insight::Want;
use crate::theme::palette;
use eframe::egui::{self, Key, Modifiers, RichText};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refactor {
    /// Refactor This: every refactoring at the caret.
    This,
    Rename,
    ExtractVariable,
    ExtractMethod,
    ExtractConstant,
    ExtractField,
    ExtractParameter,
    Inline,
    ChangeSignature,
    Generate,
    Override,
    Implement,
    OptimizeImports,
}

const MAC: bool = cfg!(target_os = "macos");

impl Refactor {
    pub const ALL: [Refactor; 13] = [
        Refactor::This,
        Refactor::Rename,
        Refactor::ExtractVariable,
        Refactor::ExtractMethod,
        Refactor::ExtractConstant,
        Refactor::ExtractField,
        Refactor::ExtractParameter,
        Refactor::Inline,
        Refactor::ChangeSignature,
        Refactor::Generate,
        Refactor::Override,
        Refactor::Implement,
        Refactor::OptimizeImports,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Refactor::This => "Refactor This…",
            Refactor::Rename => "Rename…",
            Refactor::ExtractVariable => "Extract Variable",
            Refactor::ExtractMethod => "Extract Method",
            Refactor::ExtractConstant => "Extract Constant",
            Refactor::ExtractField => "Extract Field",
            Refactor::ExtractParameter => "Extract Parameter",
            Refactor::Inline => "Inline",
            Refactor::ChangeSignature => "Change Signature…",
            Refactor::Generate => "Generate…",
            Refactor::Override => "Override Methods…",
            Refactor::Implement => "Implement Methods…",
            Refactor::OptimizeImports => "Optimize Imports",
        }
    }

    /// IntelliJ's shortcut for this OS.
    pub fn key(self) -> (Modifiers, Key) {
        let cmd_alt = Modifiers::COMMAND | Modifiers::ALT; // ⌥⌘ / Ctrl+Alt
        match self {
            Refactor::This if MAC => (Modifiers::CTRL, Key::T),
            Refactor::This => (Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT, Key::T),
            Refactor::Rename => (Modifiers::SHIFT, Key::F6),
            Refactor::ExtractVariable => (cmd_alt, Key::V),
            Refactor::ExtractMethod => (cmd_alt, Key::M),
            Refactor::ExtractConstant => (cmd_alt, Key::C),
            Refactor::ExtractField => (cmd_alt, Key::F),
            Refactor::ExtractParameter => (cmd_alt, Key::P),
            Refactor::Inline => (cmd_alt, Key::N),
            Refactor::ChangeSignature => (Modifiers::COMMAND, Key::F6),
            Refactor::Generate if MAC => (Modifiers::COMMAND, Key::N),
            Refactor::Generate => (Modifiers::ALT, Key::Insert),
            Refactor::Override if MAC => (Modifiers::CTRL, Key::O),
            Refactor::Override => (Modifiers::CTRL, Key::O),
            Refactor::Implement => (Modifiers::CTRL, Key::I),
            Refactor::OptimizeImports if MAC => (Modifiers::CTRL | Modifiers::ALT, Key::O),
            Refactor::OptimizeImports => (Modifiers::CTRL | Modifiers::ALT, Key::O),
        }
    }

    pub fn tip(self) -> String {
        let (m, k) = self.key();
        format!("{}  {}", self.label(), crate::chrome::shortcut_text(m, k))
    }

    /// The code actions it stands for.
    fn want(self) -> Want {
        let w = |label, kinds, titles, direct| Want { label, kinds, titles, direct };
        match self {
            Refactor::This => w("Refactor This", &["refactor"], &[], false),
            Refactor::ExtractVariable => w("Extract Variable", &["refactor.extract"], &["variable", "local", "enclosing scope"], true),
            Refactor::ExtractMethod => w("Extract Method", &["refactor.extract"], &["method", "function"], true),
            Refactor::ExtractConstant => w("Extract Constant", &["refactor.extract"], &["constant"], true),
            Refactor::ExtractField => w("Extract Field", &["refactor.extract"], &["field"], true),
            Refactor::ExtractParameter => w("Extract Parameter", &["refactor"], &["parameter"], true),
            Refactor::Inline => w("Inline", &["refactor.inline"], &[], true),
            Refactor::ChangeSignature => w("Change Signature", &["refactor"], &["signature"], true),
            Refactor::Generate => w("Generate", &[], &["generate", "constructor", "getter", "setter", "tostring", "equals", "hashcode", "derive", "delegate", "implement", "override"], false),
            Refactor::Override => w("Override Methods", &[], &["override"], false),
            Refactor::Implement => w("Implement Methods", &[], &["implement", "missing"], false),
            Refactor::OptimizeImports => w("Optimize Imports", &["source.organizeImports"], &[], true),
            Refactor::Rename => w("Rename", &[], &[], false),
        }
    }
}

/// The Rename popup: the new name of the word at the caret.
pub(in crate::app) struct RenameUi {
    pub word: String,
    pub text: String,
    at: egui::Pos2,
    focus: bool,
}

impl App {
    /// A refactoring key or menu item.
    pub(in crate::app) fn refactor_do(&mut self, r: Refactor) {
        if r == Refactor::Rename {
            self.rename_open();
            return;
        }
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(path) = t.path.clone() else { return };
        if crate::lsp::servers::Server::for_path(&path).is_none() {
            self.status = format!("{}: needs a language server, and this kind of file has none", r.label());
            return;
        }
        self.insight.want = Some(r.want());
        self.insight_fixes_open(None);
        // Not asked (the server is starting…): do not keep the filter for ⌥⏎.
        if self.insight.fixes.is_none() {
            self.insight.want = None;
        }
    }

    /// An editing action from a menu / Find Action (the keys go to the editor itself).
    pub(in crate::app) fn edit_action(&mut self, a: crate::editor::EditAct) {
        let now = self.ctx.input(|i| i.time);
        if let Some(t) = self.tabs.get_mut(self.active) {
            let lang = t.lang;
            crate::editor::run_edit_action(a, &mut t.doc, &mut t.ed, lang, now);
            t.ed.request_focus = true;
        }
    }

    fn rename_open(&mut self) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let (line, col) = t.ed.cursor;
        let text = t.doc.line(line);
        let cs: Vec<char> = text.chars().collect();
        let id = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let mut a = col.min(cs.len());
        while a > 0 && id(cs[a - 1]) {
            a -= 1;
        }
        let mut b = col.min(cs.len());
        while b < cs.len() && id(cs[b]) {
            b += 1;
        }
        let word: String = cs[a..b].iter().collect();
        if word.is_empty() {
            self.status = "Rename: put the caret on a name".into();
            return;
        }
        let at = t.ed.caret_rect.map(|r| r.left_bottom() + egui::vec2(0.0, 4.0)).unwrap_or(egui::pos2(200.0, 200.0));
        self.rename = Some(RenameUi { text: word.clone(), word, at, focus: true });
        // The hover card (type, docs) would sit on top of the popup: gone now.
        self.insight.hover = None;
    }

    /// Rename `word` to `new` in the active file only (files without a language server).
    fn rename_in_file(&mut self, word: &str, new: &str) {
        let Some(t) = self.tabs.get_mut(self.active) else { return };
        let Some(old) = t.doc.rope().map(|r| r.to_string()) else { return };
        let q = crate::search::Query { text: word.to_string(), case: true, words: true, ..Default::default() };
        let Ok((text, n)) = crate::search::replace_all(&old, &q, new) else { return };
        if n == 0 {
            return;
        }
        let (oc, nc): (Vec<char>, Vec<char>) = (old.chars().collect(), text.chars().collect());
        let pre = oc.iter().zip(&nc).take_while(|(a, b)| a == b).count();
        let suf = oc[pre..].iter().rev().zip(nc[pre..].iter().rev()).take_while(|(a, b)| a == b).count();
        let mid: String = nc[pre..nc.len() - suf].iter().collect();
        let caret = t.doc.char_idx(t.ed.cursor.0, t.ed.cursor.1);
        t.doc.remove(pre, oc.len() - suf);
        t.doc.insert(pre, &mid);
        t.ed.cursor = t.doc.pos_of_char(caret.min(nc.len()));
        t.ed.anchor = None;
        self.status = format!("Renamed {word} → {new}: {n} occurrence{} in this file", if n == 1 { "" } else { "s" });
    }

    pub(in crate::app) fn rename_window(&mut self, ctx: &egui::Context) {
        let Some(r) = &mut self.rename else { return };
        let pal = palette();
        let (enter, esc) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape)));
        egui::Area::new(egui::Id::unique("rename-popup")).order(egui::Order::Foreground).fixed_pos(r.at).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                ui.label(RichText::new(format!("Rename '{}' to", r.word)).strong());
                let t = ui.add(egui::TextEdit::singleline(&mut r.text).desired_width(260.0).font(egui::TextStyle::Monospace).id_salt("rename-text"));
                if r.focus {
                    t.request_focus();
                    if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), t.id) {
                        let n = r.text.chars().count();
                        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                        st.store(ui.ctx(), t.id);
                    }
                    r.focus = false;
                }
                ui.label(RichText::new("Enter rename everywhere · Esc cancel").small().color(pal.muted));
            });
        });
        if esc {
            self.rename = None;
            if let Some(t) = self.tabs.get_mut(self.active) {
                t.ed.request_focus = true;
            }
            return;
        }
        if !enter {
            return;
        }
        let Some(r) = self.rename.take() else { return };
        let new = r.text.trim().to_string();
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.ed.request_focus = true;
        }
        if new.is_empty() || new == r.word {
            return;
        }
        let has_server = self.tabs.get(self.active).and_then(|t| t.path.as_deref()).and_then(crate::lsp::servers::Server::for_path).is_some();
        if has_server {
            self.nav_ask(super::code_nav::Ask::Rename { name: new });
        } else {
            self.rename_in_file(&r.word, &new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_do_not_clash() {
        let mut all: Vec<(Modifiers, Key)> = Refactor::ALL.iter().map(|r| r.key()).collect();
        // (Generate shares ⌘N / Alt+Insert with New: the editor decides.)
        all.extend(crate::app::search_keys::Nav::ALL.iter().flat_map(|n| n.keys()));
        // (Modules' shortcuts are checked against these in src/modules/mod.rs.)
        for (i, k) in all.iter().enumerate() {
            assert!(!all[i + 1..].contains(k), "{k:?} twice");
        }
    }
}
