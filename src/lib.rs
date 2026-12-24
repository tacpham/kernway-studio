//! kernway — a lightweight editor that opens huge files instantly and debugs
//! any language through the Debug Adapter Protocol (DAP).
//!
//! The crate is a library so that integration tests (`tests/`) and benchmarks
//! (`examples/`) can drive the same code as the GUI; `main.rs` is only a thin
//! launcher. See `docs/ARCHITECTURE.md` for the full tour.
//!
//! ## Module map
//! ```text
//!  main.rs ─▶ app        egui shell: panels, tabs, shortcuts, CLI flags
//!              ├─ editor     virtualised code editor widget (draws only visible lines)
//!              │   ├─ buffer     text storage: rope (editable) or mmap + line index (huge files)
//!              │   └─ highlight  line-at-a-time syntax highlighters
//!              ├─ project    file tree + Java/Kotlin source index by package path
//!              ├─ console    Run tool window: shell tasks, JDWP banner → auto-attach
//!              ├─ modules/debug/controller  debugger controller: configs, breakpoints, state
//!              │   └─ dap        generic DAP client, adapter framework, transports, providers
//!              │       └─ jdwp   built-in pure-Rust Java adapter (JDWP → DAP)
//!              ├─ theme / chrome  colours, fonts, vector icons, small widgets
//!              └─ settings   persisted preferences (theme, font size…)
//! ```
//!
//! ## Threading rule
//! The UI thread never blocks. File indexing, search, process output and every
//! debugger conversation run on background threads that report back through
//! channels or shared state and call `egui::Context::request_repaint` to wake
//! the UI.

pub mod agent;
pub mod app;
pub mod cli;
pub mod automation;
pub mod bidi;
pub mod brand;
pub mod ime;
pub mod codeindex;
pub mod passages;
pub mod langs;
pub mod build;
pub mod kernway_app;
pub mod kernway_keys;
pub mod kernway_routes;
pub mod kernway_ui;
pub mod buffer;
pub mod chrome;
pub mod console;
pub mod crash;
pub mod coverage;
pub mod dap;
pub mod db;
pub mod dialog;
pub mod docker;
pub mod dotnet;
pub mod editor;
pub mod highlight;
pub mod icons;
pub mod indent;
pub mod git;
pub mod lsp;
pub mod fuzzy;
pub mod markdown;
pub mod menu_items;
pub mod module;
pub mod nav_tree;
pub mod modules;
pub mod outline;
pub mod search;
pub mod snippet;
pub mod templates;
pub mod tools;
pub mod vcs;
pub mod http;
pub mod logfmt;
pub mod probes;
pub mod jdwp;
pub mod project;
pub mod history;
pub mod xml;
pub mod data;
pub mod format;
pub mod settings;
/// Shell script simulation (crates/studio-shellsim).
pub use studio_shellsim as shellsim;
/// Remote Hosts (crates/studio-ssh).
pub use studio_ssh as ssh;
pub mod terminal;
pub mod applog;
pub mod sqlsim;
pub mod theme;
pub mod pty;
pub mod vault;
pub mod workspace;
#[cfg(target_os = "macos")]
pub mod macos_quit;
#[cfg(target_os = "macos")]
pub mod macos_open;
#[cfg(target_os = "macos")]
pub mod macos_dock;
#[cfg(target_os = "macos")]
pub mod macos_dialog;
#[cfg(windows)]
pub mod windows_dialog;
