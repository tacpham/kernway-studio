//! Several kernway windows, one project each.
//!
//! * Opening another project while one is open asks **This Window / New
//!   Window** (File ▸ Open Projects In remembers an answer).
//! * A new window is a new kernway process started on the folder (on macOS
//!   through Launch Services, `open -n`, as a second copy of the app).
//! * A project already open in another window is not opened twice (the two
//!   would write the same workspace state): that window comes to the front.
//! * Each window has its own automation endpoint (automation/server.rs); an
//!   agent's calls reach the window with its project.

use super::App;
use crate::dialog::{Outcome, Role, Size};
use std::path::{Path, PathBuf};

/// The question shown: the folder, and "remember my answer".
#[derive(Default)]
pub(super) struct OpenAsk {
    pub path: Option<PathBuf>,
    pub remember: bool,
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

impl App {
    /// A project the person chose (menus, recent list, Finder): in this
    /// window, a new one, or asked — the window that has it already comes forward.
    pub(super) fn open_project(&mut self, p: PathBuf) {
        let p = p.canonicalize().unwrap_or(p);
        if self.project.as_ref().is_some_and(|pr| pr.root == p) {
            return self.open_folder(p);
        }
        if let Some(w) = crate::automation::server::window_with(&p) {
            let _ = crate::automation::server::focus(&w);
            self.status = format!("{} is open in another kernway window", name_of(&p));
            return;
        }
        if self.project.is_none() || super::scratch::is_scratch(&self.project.as_ref().unwrap().root) {
            return self.open_folder(p);
        }
        match self.settings.open_project_in.as_str() {
            "this" => self.open_folder(p),
            "new" => self.open_in_new_window(&p),
            _ => self.open_ask = OpenAsk { path: Some(p), remember: false },
        }
    }

    /// Start another kernway window on `p`.
    pub(super) fn open_in_new_window(&mut self, p: &Path) {
        if let Some(w) = crate::automation::server::window_with(p) {
            let _ = crate::automation::server::focus(&w);
            self.status = format!("{} is open in another kernway window", name_of(p));
            return;
        }
        match start_window_on(p) {
            Ok(()) => {
                self.status = format!("Opening {} in a new window…", name_of(p));
                crate::applog::action("window", &format!("new window on {}", p.display()));
            }
            Err(e) => self.status = format!("Could not open a new window: {e}"),
        }
    }

    /// The question: this window or a new one?
    pub(super) fn open_ask_window(&mut self, ctx: &egui::Context) {
        let Some(p) = self.open_ask.path.clone() else { return };
        let mut remember = self.open_ask.remember;
        let current = self.project.as_ref().map(|pr| name_of(&pr.root)).unwrap_or_default();
        let out = crate::dialog::show(
            ctx,
            "open-project",
            "Open Project",
            Size::Small,
            &[("Cancel", Role::Normal), ("New Window", Role::Normal), ("This Window", Role::Primary)],
            &[true, true, true],
            |_| {},
            |ui| {
                ui.label(format!("Open \u{201c}{}\u{201d} in this window (closing \u{201c}{current}\u{201d}) or in a new window?", name_of(&p)));
                ui.label(egui::RichText::new(p.display().to_string()).small().weak());
                ui.add_space(6.0);
                ui.checkbox(&mut remember, "Remember my choice (File \u{25b8} Open Projects In)");
            },
        );
        self.open_ask.remember = remember;
        let pick = match out {
            Outcome::Clicked(1) => "new",
            Outcome::Clicked(2) => "this",
            Outcome::Clicked(_) | Outcome::Closed => {
                self.open_ask = OpenAsk::default();
                return;
            }
            Outcome::None => return,
        };
        self.open_ask = OpenAsk::default();
        if remember {
            self.settings.open_project_in = pick.into();
            self.settings.save();
        }
        if pick == "new" { self.open_in_new_window(&p) } else { self.open_folder(p) }
    }

    /// File ▸ Open Projects In: Ask / This Window / New Window.
    pub(super) fn open_projects_in_menu(&mut self, ui: &mut egui::Ui) {
        crate::chrome::submenu_row(ui, crate::chrome::Lead::Text, "Open Projects In", |ui| {
            for (key, label) in [("", "Ask Each Time"), ("this", "This Window"), ("new", "New Window")] {
                if crate::chrome::dropdown_row(ui, label, self.settings.open_project_in == key).clicked() {
                    self.settings.open_project_in = key.into();
                    self.settings.save();
                    ui.close();
                }
            }
        });
    }
}

fn start_window_on(p: &Path) -> std::io::Result<()> {
    start_window(Some(p))
}

/// A new kernway process (the same edition as this one) on `p`, or empty
/// (the welcome screen) — File ▸ New Window, the Dock icon's New Window.
pub fn start_window(p: Option<&Path>) -> std::io::Result<()> {
    use std::process::Stdio;
    let exe = std::env::current_exe()?;
    let mut cmd = match crate::automation::mcp::app_bundle(&exe) {
        Some(app) if cfg!(target_os = "macos") => {
            let mut c = studio_sys::process::command("/usr/bin/open");
            c.arg("-n").arg(app);
            if let Some(p) = p {
                c.arg("--args").arg(p);
            }
            c
        }
        _ => {
            let mut c = studio_sys::process::command(&exe);
            c.args(p);
            c
        }
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ())
}
