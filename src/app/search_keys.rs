//! Finding and navigating: one table, like the debugger's (`debug_keys.rs`).
//! The Edit and Navigate menus, the toolbar, Find Action and the keyboard
//! all read it, so an action has one name and one shortcut everywhere.
//! Shortcuts are IntelliJ IDEA's default keymaps (macOS, Windows / Linux).

use eframe::egui::{self, Key, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Nav {
    /// ⇧⇧: All, Classes, Files, Symbols, Actions, Text.
    SearchEverywhere,
    Class,
    File,
    Symbol,
    Action,
    RecentFiles,
    /// ⌘F12: the open file's classes, functions… (File Structure).
    FileStructure,
    Line,
    Find,
    Replace,
    FindNext,
    FindPrevious,
    FindInFiles,
    ReplaceInFiles,
}

const MAC: bool = cfg!(target_os = "macos");

impl Nav {
    pub const ALL: [Nav; 14] = [Nav::SearchEverywhere, Nav::Class, Nav::File, Nav::Symbol, Nav::Action, Nav::RecentFiles, Nav::FileStructure, Nav::Line, Nav::Find, Nav::Replace, Nav::FindNext, Nav::FindPrevious, Nav::FindInFiles, Nav::ReplaceInFiles];

    pub fn label(self) -> &'static str {
        match self {
            Nav::SearchEverywhere => "Search Everywhere",
            Nav::Class => "Go to Class…",
            Nav::File => "Go to File…",
            Nav::Symbol => "Go to Symbol…",
            Nav::Action => "Find Action…",
            Nav::RecentFiles => "Recent Files",
            Nav::FileStructure => "File Structure",
            Nav::Line => "Go to Line…",
            Nav::Find => "Find…",
            Nav::Replace => "Replace…",
            Nav::FindNext => "Find Next Occurrence",
            Nav::FindPrevious => "Find Previous Occurrence",
            Nav::FindInFiles => "Find in Files…",
            Nav::ReplaceInFiles => "Replace in Files…",
        }
    }

    /// The shortcuts, the first one shown in menus. Search Everywhere is ⇧⇧
    /// (two Shift taps, detected apart).
    pub fn keys(self) -> Vec<(Modifiers, Key)> {
        let cmd = Modifiers::COMMAND; // ⌘ on macOS, Ctrl elsewhere
        let (shift, alt) = (Modifiers::SHIFT, Modifiers::ALT);
        match self {
            Nav::SearchEverywhere => vec![],
            Nav::Class if MAC => vec![(cmd, Key::O)],
            Nav::Class => vec![(cmd, Key::N)],
            Nav::File if MAC => vec![(cmd | shift, Key::O)],
            Nav::File => vec![(cmd | shift, Key::N)],
            Nav::Symbol if MAC => vec![(cmd | alt, Key::O)],
            Nav::Symbol => vec![(cmd | alt | shift, Key::N)],
            Nav::Action => vec![(cmd | shift, Key::A)],
            Nav::RecentFiles => vec![(cmd, Key::E)],
            Nav::FileStructure => vec![(cmd, Key::F12)],
            Nav::Line if MAC => vec![(cmd, Key::L)],
            Nav::Line => vec![(cmd, Key::G)],
            Nav::Find => vec![(cmd, Key::F)],
            Nav::Replace => vec![(cmd, Key::R)],
            Nav::FindNext if MAC => vec![(cmd, Key::G), (Modifiers::NONE, Key::F3)],
            Nav::FindNext => vec![(Modifiers::NONE, Key::F3)],
            Nav::FindPrevious if MAC => vec![(cmd | shift, Key::G), (shift, Key::F3)],
            Nav::FindPrevious => vec![(shift, Key::F3)],
            Nav::FindInFiles => vec![(cmd | shift, Key::F)],
            Nav::ReplaceInFiles => vec![(cmd | shift, Key::R)],
        }
    }

    /// The first shortcut as shown: `⇧⌘O`, `Ctrl+Shift+N`, `⇧⇧`.
    pub fn keys_text(self) -> String {
        if self == Nav::SearchEverywhere {
            return if MAC { "⇧⇧".into() } else { "Double Shift".into() };
        }
        self.keys().first().map(|(m, k)| crate::chrome::shortcut_text(*m, *k)).unwrap_or_default()
    }

    /// `Go to File…  ⇧⌘O` (a menu item or tooltip).
    pub fn tip(self) -> String {
        format!("{}  {}", self.label(), self.keys_text())
    }

    /// Whether one of this action's shortcuts was pressed (and consume it).
    pub fn pressed(self, ctx: &egui::Context) -> bool {
        self.keys().into_iter().any(|(m, k)| ctx.input_mut(|i| crate::chrome::consume_exact(i, m, k)))
    }
}

/// Every shortcut the core itself takes (navigation, search, refactorings).
/// Modules must not reuse one: the test in src/modules/mod.rs checks each
/// module's commands against this list, so the core never has to know about
/// a module's keys.
#[cfg(test)]
pub(crate) fn core_shortcuts() -> Vec<(Modifiers, Key)> {
    let mut v: Vec<(Modifiers, Key)> = Nav::ALL.iter().flat_map(|n| n.keys()).collect();
    v.extend(super::refactor_keys::Refactor::ALL.iter().map(|r| r.key()));
    v
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intellij_keys_and_no_clash() {
        let all: Vec<_> = Nav::ALL.iter().flat_map(|n| n.keys()).collect();
        for (i, k) in all.iter().enumerate() {
            assert!(!all[i + 1..].contains(k), "{k:?} twice");
        }
        if MAC {
            assert_eq!(Nav::File.keys_text(), "⇧⌘O");
            assert_eq!(Nav::Symbol.keys_text(), "⌥⌘O");
            assert_eq!(Nav::Class.keys_text(), "⌘O");
            assert_eq!(Nav::Line.keys_text(), "⌘L");
            assert_eq!(Nav::SearchEverywhere.keys_text(), "⇧⇧");
        } else {
            assert_eq!(Nav::File.keys_text(), "Ctrl+Shift+N");
            assert_eq!(Nav::Class.keys_text(), "Ctrl+N");
            assert_eq!(Nav::Line.keys_text(), "Ctrl+G");
        }
    }
}
