//! kernway executable entry point: the built-in modules. Everything else is
//! in [`kernway::cli`].

// Release builds on Windows are GUI apps: no console window pops up.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> eframe::Result {
    kernway::cli::main()
}
