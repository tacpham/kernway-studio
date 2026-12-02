//! The kernway program: `src/main.rs` runs it with the built-in modules; a
//! program built on the `kernway` library may add modules of its own with
//! [`crate::modules::extend`] first, then call [`main`].
//!
//! Modes:
//! * `kernway --version` – print the version and exit.
//! * `kernway --jdwp-dap` – headless: serve the built-in Java (JDWP) debug
//!   adapter as a standard DAP server over stdin/stdout, so any DAP client
//!   (VS Code, Neovim, another kernway) can use it.
//! * anything else – start the GUI. All other arguments (`[folder] [file[:line]…]`,
//!   `--bp FILE:LINE`, `--attach HOST:PORT`, `--debug NAME`) are parsed by
//!   [`crate::app::App::new`].

/// Run kernway with the command line it was given.
pub fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Print the version and exit without opening a window (CI smoke test, bug reports).
    // On Windows the release build has no console, but a redirected stdout (pipe,
    // file) still receives the line.
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        println!("kernway {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // Module signatures: `kernway module keygen|sign|sign-builtin|verify` (src/module/sign.rs).
    if args.first().map(String::as_str) == Some("module") {
        std::process::exit(crate::module::sign::cli(&args[1..], &crate::modules::builtin_for_signing));
    }
    // Local History from the command line: `kernway history snapshot|size` (src/history.rs).
    if args.first().map(String::as_str) == Some("history") {
        std::process::exit(crate::history::cli(&args[1..]));
    }
    // Standard DAP server over stdio for the built-in Java adapter (usable by any DAP client).
    if args.first().map(String::as_str) == Some("--jdwp-dap") {
        crate::jdwp::adapter::serve_stdio();
        return Ok(());
    }
    // Model Context Protocol server over stdio: lets Claude Code and other
    // agents drive the running kernway window (see src/automation).
    if args.first().map(String::as_str) == Some("mcp") {
        // The bridge lists the modules' tools too, without a window to load them.
        crate::modules::register_builtin_tools();
        crate::automation::mcp::serve_stdio();
        return Ok(());
    }
    // Starting: an MCP call meanwhile waits for this window instead of opening a second.
    crate::automation::server::mark_starting();
    // A panic is written to `<config>/kernway/crash.log` (with its backtrace)
    // before the app goes: launched from the Dock, stderr is lost.
    crate::crash::install();
    // What the person does and how the UI copes (clicks, dialogs, stalls)
    // and every MCP call, by level: `<config>/kernway/logs/kernway-studio.log`.
    crate::applog::init();
    // Files opened with kernway from Finder: their handler must be there before
    // AppKit finishes launching (a file can be what launches kernway).
    #[cfg(target_os = "macos")]
    crate::macos_open::register();
    // Debug adapters (and the programs they ran) left by a kernway that was
    // force-quit or crashed: kill them in the background.
    std::thread::spawn(crate::dap::transport::orphans::reap);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(crate::brand::name())
            // Linux (Wayland): matches kernway.desktop, so the shell shows its icon.
            .with_app_id("kernway")
            .with_inner_size([1400.0, 900.0])
            // Opens filling the screen (an IDE wants the room); the size above
            // is the one it returns to when un-maximized.
            .with_maximized(true)
            .with_min_inner_size([640.0, 400.0])
            .with_icon(std::sync::Arc::new(crate::brand::icon())),
        // Only the fonts kernway ships (theme::install_fonts): the same look on every OS.
        system_font_fallback: false,
        ..Default::default()
    };
    eframe::run_native("kernway", options, Box::new(move |cc| {
        Ok(Box::new(crate::app::App::new(cc, args)))
    }))
}
