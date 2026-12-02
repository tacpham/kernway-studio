//! Code intelligence: what the editor knows about the code in it.
//!
//! * [`code_nav`] — the language-server hub: one [`lsp::Client`](crate::lsp::Client)
//!   per server, requests keyed by tab and kind, and Go to Declaration /
//!   Implementation / Usages / Call Hierarchy built on it.
//! * [`code_insight`] — live problems, quick fixes, hover and the LSP side of
//!   completion, kept in sync with each open document.
//! * [`completion`] — the one completion popup; filled by the language server,
//!   by modules (`Module::completions`) or by word completion.
//! * [`structure`] — the file structure popup / tool window (outline).
//! * [`refactor_keys`] — Rename and the refactoring shortcuts.
//! * [`reformat`] — Reformat Code (language server or external formatter).
//!
//! Each feature keeps its state in one struct, held by `App` (`nav`,
//! `insight`, `comp`, `structure`, `rename`, `reformat`) and touched only by
//! its own file; the rest of the shell calls its `App` methods. Language
//! modules extend it through the `Module` hooks (`completions`,
//! `goto_declaration`), not by reaching in here.

pub(super) mod code_insight;
pub(super) mod code_nav;
pub(super) mod completion;
pub(super) mod refactor_keys;
pub(super) mod reformat;
pub(super) mod structure;
