//! The debugger's actions: one table for every language and script
//! (Java, C#, Python, Go, Rust / C / C++ / Swift, Node, SQL and shell
//! simulations…). The Debug toolbar, the Run menu, tooltips and the keyboard
//! all read it, so an action has the same icon, name and shortcut wherever it
//! appears.
//!
//! Shortcuts follow IntelliJ IDEA's default keymaps (macOS and
//! Windows / Linux), so its users need nothing new.

use crate::chrome::Icon;
use eframe::egui::{Key, Modifiers};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// Start the selected Run/Debug configuration.
    Debug,
    Resume,
    Pause,
    Stop,
    StepOver,
    StepInto,
    StepOut,
    RunToCursor,
    ToggleBreakpoint,
    /// On a breakpoint line: its properties; elsewhere: the Breakpoints list.
    EditBreakpoint,
}

const MAC: bool = cfg!(target_os = "macos");

impl Act {
    /// In the order of the Debug toolbar and the Run menu.
    pub const ALL: [Act; 10] = [Act::Debug, Act::Resume, Act::Pause, Act::Stop, Act::StepOver, Act::StepInto, Act::StepOut, Act::RunToCursor, Act::ToggleBreakpoint, Act::EditBreakpoint];

    /// Its name for agents (`debug_action`).
    pub fn id(self) -> &'static str {
        match self {
            Act::Debug => "debug",
            Act::Resume => "resume",
            Act::Pause => "pause",
            Act::Stop => "stop",
            Act::StepOver => "step_over",
            Act::StepInto => "step_into",
            Act::StepOut => "step_out",
            Act::RunToCursor => "run_to_cursor",
            Act::ToggleBreakpoint => "toggle_breakpoint",
            Act::EditBreakpoint => "edit_breakpoint",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Act::Debug => "Debug",
            Act::Resume => "Resume Program",
            Act::Pause => "Pause Program",
            Act::Stop => "Stop",
            Act::StepOver => "Step Over",
            Act::StepInto => "Step Into",
            Act::StepOut => "Step Out",
            Act::RunToCursor => "Run to Cursor",
            Act::ToggleBreakpoint => "Toggle Line Breakpoint",
            Act::EditBreakpoint => "Edit Breakpoint / View Breakpoints…",
        }
    }

    pub fn icon(self) -> Option<Icon> {
        Some(match self {
            Act::Debug => Icon::Debug,
            Act::Resume => Icon::Resume,
            Act::Pause => Icon::Pause,
            Act::Stop => Icon::Stop,
            Act::StepOver => Icon::StepOver,
            Act::StepInto => Icon::StepInto,
            Act::StepOut => Icon::StepOut,
            Act::RunToCursor => Icon::RunToCursor,
            Act::ToggleBreakpoint | Act::EditBreakpoint => return None,
        })
    }

    /// The shortcut (IntelliJ's default keymap for this OS); Pause has none.
    pub fn key(self) -> Option<(Modifiers, Key)> {
        let cmd = Modifiers::COMMAND; // ⌘ on macOS, Ctrl elsewhere
        Some(match self {
            Act::Debug if MAC => (Modifiers::CTRL, Key::D),
            Act::Debug => (Modifiers::SHIFT, Key::F9),
            Act::Resume if MAC => (cmd | Modifiers::ALT, Key::R),
            Act::Resume => (Modifiers::NONE, Key::F9),
            Act::Pause => return None,
            Act::Stop => (cmd, Key::F2),
            Act::StepOver => (Modifiers::NONE, Key::F8),
            Act::StepInto => (Modifiers::NONE, Key::F7),
            Act::StepOut => (Modifiers::SHIFT, Key::F8),
            Act::RunToCursor => (Modifiers::ALT, Key::F9),
            Act::ToggleBreakpoint => (cmd, Key::F8),
            Act::EditBreakpoint => (cmd | Modifiers::SHIFT, Key::F8),
        })
    }

    /// The shortcut as shown: `⌘⌥R`, `Ctrl+F2`, `F8`; empty for none.
    pub fn keys(self) -> String {
        let Some((m, k)) = self.key() else { return String::new() };
        let key = k.name();
        if MAC {
            let mut s = String::new();
            if m.ctrl && !m.mac_cmd && !m.command {
                s.push('⌃');
            }
            if m.alt {
                s.push('⌥');
            }
            if m.shift {
                s.push('⇧');
            }
            if m.mac_cmd || m.command {
                s.push('⌘');
            }
            s + key
        } else {
            let mut parts = vec![];
            if m.ctrl || m.command {
                parts.push("Ctrl");
            }
            if m.alt {
                parts.push("Alt");
            }
            if m.shift {
                parts.push("Shift");
            }
            parts.push(key);
            parts.join("+")
        }
    }

    /// `Step Over  F8` (a tooltip or a menu item).
    pub fn tip(self) -> String {
        self.tip_for(self.label())
    }

    /// `text` with this action's shortcut after it.
    pub fn tip_for(self, text: &str) -> String {
        let k = self.keys();
        if k.is_empty() { text.to_string() } else { format!("{text}  {k}") }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    pub(super) fn every_action_has_one_distinct_shortcut() {
        let keys: Vec<_> = Act::ALL.iter().filter_map(|a| a.key()).collect();
        for (i, k) in keys.iter().enumerate() {
            assert!(!keys[i + 1..].contains(k), "{k:?} is used twice");
        }
        assert_eq!(Act::StepOver.keys(), "F8");
        assert_eq!(Act::StepInto.keys(), "F7");
        if MAC {
            assert_eq!(Act::StepOut.keys(), "⇧F8");
            assert_eq!(Act::Resume.keys(), "⌥⌘R");
            assert_eq!(Act::Debug.keys(), "⌃D");
            assert_eq!(Act::Stop.keys(), "⌘F2");
        } else {
            assert_eq!(Act::StepOut.keys(), "Shift+F8");
            assert_eq!(Act::Resume.keys(), "F9");
            assert_eq!(Act::Stop.keys(), "Ctrl+F2");
        }
        assert_eq!(Act::Pause.tip(), "Pause Program");
    }
}
