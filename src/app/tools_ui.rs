//! **Downloaded Tools** (Tools ▸ Downloaded Tools…): the language servers,
//! debug adapters and coverage tools kernway downloaded the first time a
//! project needed them (in `<config>/tools/`), each with its size, what it
//! is for and when it came, and a Delete — downloaded again the next time
//! it is needed. One in use (its program running) is not deleted.

use super::App;
use crate::dialog::{self, Outcome, Role, Size};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// One tool's folder.
#[derive(Clone, Debug)]
pub(super) struct Tool {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// When it was downloaded (its folder's newest top entry).
    pub since: Option<std::time::SystemTime>,
    /// Its program is running (a language server, an adapter): not deleted.
    pub in_use: bool,
}

#[derive(Default)]
pub(super) struct ToolsUi {
    /// The dialog is open.
    pub open: bool,
    /// The list, read on a thread (sizes take a moment): None while read.
    list: Arc<Mutex<Option<Vec<Tool>>>>,
    /// Delete asked for this one: the confirmation shows.
    confirm: Option<String>,
    /// The last delete's failure.
    error: Option<String>,
}

/// What each tool is for, as the person knows it.
fn what_for(name: &str) -> &'static str {
    match name {
        "kotlin-lsp" => "Kotlin — code intelligence (includes its own Java runtime)",
        "jdtls" => "Java — code intelligence",
        "groovy-language-server" => "Groovy / Gradle — code intelligence",
        "csharp-ls" => "C# — code intelligence",
        "netcoredbg" => "C# / .NET — debugger",
        "rust-analyzer" => "Rust — code intelligence",
        "cargo-llvm-cov" => "Rust — test coverage",
        "pyright" => "Python — code intelligence",
        "coverage.py" => "Python — test coverage",
        "typescript" | "typescript-language-server" => "JavaScript / TypeScript — code intelligence",
        "js-debug" => "JavaScript / TypeScript — debugger",
        "gopls" => "Go — code intelligence",
        "dlv" => "Go — debugger",
        "lldb" => "C / C++ / Rust — debugger",
        "rdbg" => "Ruby — debugger",
        "asm-lsp" => "Assembly — code intelligence",
        "reins" => "Kernway Reins — drives Chrome",
        _ => "",
    }
}

/// The folder tools are downloaded to.
pub(super) fn tools_root() -> Option<PathBuf> {
    Some(crate::settings::config_dir()?.join("tools"))
}

fn size_of(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    if m.is_dir() {
        std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| size_of(&e.path())).sum()).unwrap_or(0)
    } else {
        m.len()
    }
}

/// The tools under `root`, biggest first; `running` the command lines of
/// the programs running now.
pub(super) fn read_tools(root: &Path, running: &[String]) -> Vec<Tool> {
    let mut out: Vec<Tool> = std::fs::read_dir(root)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| {
                    let path = e.path();
                    let since = std::fs::read_dir(&path).ok().and_then(|rd| rd.flatten().filter_map(|c| c.metadata().ok()?.modified().ok()).max());
                    let prefix = format!("{}/", path.display());
                    Tool { name: e.file_name().to_string_lossy().into_owned(), bytes: size_of(&path), since, in_use: running.iter().any(|c| c.contains(&prefix)), path }
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    out
}

/// The command lines of the programs running now.
fn running_commands() -> Vec<String> {
    #[cfg(unix)]
    {
        std::process::Command::new("ps").args(["-axo", "command="]).output().map(|o| String::from_utf8_lossy(&o.stdout).lines().map(str::to_string).collect()).unwrap_or_default()
    }
    #[cfg(windows)]
    {
        std::process::Command::new("wmic").args(["process", "get", "ExecutablePath"]).output().map(|o| String::from_utf8_lossy(&o.stdout).lines().map(|l| l.trim().replace('\\', "/")).collect()).unwrap_or_default()
    }
}

/// `1.1 GB`, `68 MB`, `8 KB`.
pub(super) fn bytes_text(b: u64) -> String {
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).max(if b > 0.0 { 1.0 } else { 0.0 }))
    }
}

fn days_ago(t: std::time::SystemTime) -> String {
    let d = t.elapsed().map(|e| e.as_secs() / 86_400).unwrap_or(0);
    match d {
        0 => "today".into(),
        1 => "yesterday".into(),
        n => format!("{n} days ago"),
    }
}

impl App {
    /// Open the Downloaded Tools dialog and read the list (on a thread).
    pub(super) fn open_tools_dialog(&mut self) {
        self.tools.open = true;
        self.tools.confirm = None;
        self.tools.error = None;
        self.reread_tools();
    }

    fn reread_tools(&mut self) {
        let list = self.tools.list.clone();
        *list.lock().unwrap() = None;
        std::thread::spawn(move || {
            let tools = tools_root().map(|r| read_tools(&r, &running_commands())).unwrap_or_default();
            *list.lock().unwrap() = Some(tools);
        });
    }

    pub(super) fn tools_dialog(&mut self, ctx: &egui::Context) {
        if !self.tools.open {
            return;
        }
        let list = self.tools.list.lock().unwrap().clone();
        if list.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        let pal = palette();
        let mut delete: Option<Tool> = None;
        let mut ask: Option<String> = None;
        let mut keep = false;
        let mut reveal = false;
        let confirm = self.tools.confirm.clone();
        let error = self.tools.error.clone();
        let out = dialog::show(
            ctx,
            "downloaded-tools",
            "Downloaded Tools",
            Size::Large,
            &[("Close", Role::Primary)],
            &[true],
            |ui| {
                reveal = ui.button(super::context_menus::reveal_label()).on_hover_text("Open the folder the tools are kept in").clicked();
            },
            |ui| {
                ui.label(RichText::new("What kernway downloaded the first time a project needed it. Delete what you no longer use: it is downloaded again the next time a project needs it.").color(pal.muted));
                ui.add_space(6.0);
                let Some(tools) = &list else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Measuring…");
                    });
                    return;
                };
                if tools.is_empty() {
                    ui.label("Nothing downloaded.");
                    return;
                }
                let total: u64 = tools.iter().map(|t| t.bytes).sum();
                ui.label(RichText::new(format!("{} in all, {} tools", bytes_text(total), tools.len())).strong());
                if let Some(e) = &error {
                    ui.label(RichText::new(e).color(pal.danger));
                }
                ui.add_space(4.0);
                egui::ScrollArea::vertical().min_scrolled_height(380.0).max_height(380.0).auto_shrink([false, false]).show(ui, |ui| {
                    for t in tools {
                        ui.horizontal(|ui| {
                            ui.set_min_height(38.0);
                            let left = |ui: &mut egui::Ui, w: f32, add: &mut dyn FnMut(&mut egui::Ui) -> egui::Response| {
                                ui.allocate_ui_with_layout(egui::vec2(w, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.set_width(w);
                                    add(ui)
                                })
                                .inner
                            };
                            left(ui, 210.0, &mut |ui| ui.add(egui::Label::new(RichText::new(&t.name).monospace().strong()).truncate())).on_hover_text(t.path.display().to_string());
                            left(ui, 70.0, &mut |ui| ui.label(RichText::new(bytes_text(t.bytes)).monospace()));
                            // The button on the right; what it is for in what is left.
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                // Room for the scroll bar: it never covers the button.
                                ui.add_space(16.0);
                                if confirm.as_deref() == Some(t.name.as_str()) {
                                    if ui.button("Keep").clicked() {
                                        keep = true;
                                    }
                                    if ui.button(RichText::new("Delete").color(pal.danger)).clicked() {
                                        delete = Some(t.clone());
                                    }
                                    ui.label(RichText::new(format!("Delete {}?", bytes_text(t.bytes))).color(pal.danger));
                                } else {
                                    let r = ui.add_enabled(!t.in_use, egui::Button::new("Delete…"));
                                    let r = if t.in_use { r.on_disabled_hover_text("In use now (its program is running): close the projects that use it first") } else { r.on_hover_text("Delete it; downloaded again when a project needs it") };
                                    if r.clicked() {
                                        ask = Some(t.name.clone());
                                    }
                                    if t.in_use {
                                        ui.label(RichText::new("in use").small().color(pal.attention));
                                    }
                                }
                                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                    let w = what_for(&t.name);
                                    ui.add(egui::Label::new(if w.is_empty() { "—" } else { w }).truncate());
                                    if let Some(s) = t.since {
                                        ui.label(RichText::new(format!("downloaded {}", days_ago(s))).small().color(pal.muted));
                                    }
                                });
                            });
                        });
                        ui.separator();
                    }
                });
            },
        );
        if let Some(n) = ask {
            self.tools.confirm = Some(n);
        }
        if keep {
            self.tools.confirm = None;
        }
        if reveal && let Some(r) = tools_root() {
            super::context_menus::reveal(&r);
        }
        if let Some(t) = delete {
            self.tools.confirm = None;
            // Checked again: it may have started since the list was read.
            let prefix = format!("{}/", t.path.display());
            if running_commands().iter().any(|c| c.contains(&prefix)) {
                self.tools.error = Some(format!("{} is in use now: close the projects that use it, then delete it.", t.name));
            } else {
                match std::fs::remove_dir_all(&t.path) {
                    Ok(()) => self.tools.error = None,
                    Err(e) => self.tools.error = Some(format!("{} could not be deleted: {e}", t.name)),
                }
            }
            self.reread_tools();
        }
        match out {
            Outcome::None => {}
            _ => self.tools.open = false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: the dialog lists what was downloaded, with each tool's
    /// real size, biggest first, and marks one whose program runs.
    /// Input: a tools folder with `big` (3000 bytes in a version folder)
    /// and `small` (10 bytes); a running command line inside `small`.
    /// Expected: [big 3000, small 10]; small in use, big not.
    #[test]
    fn downloaded_tools_are_listed_with_their_size() {
        let root = std::env::temp_dir().join(format!("kw-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("big/1.0/bin")).unwrap();
        std::fs::write(root.join("big/1.0/bin/server"), vec![0u8; 3000]).unwrap();
        std::fs::create_dir_all(root.join("small")).unwrap();
        std::fs::write(root.join("small/adapter"), vec![0u8; 10]).unwrap();
        let running = vec![format!("{}/small/adapter --stdio", root.display())];
        let got = read_tools(&root, &running);
        let names: Vec<(&str, u64, bool)> = got.iter().map(|t| (t.name.as_str(), t.bytes, t.in_use)).collect();
        assert_eq!(names, [("big", 3000, false), ("small", 10, true)]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
