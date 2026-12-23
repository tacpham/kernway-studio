//! Tiny persisted settings (key=value text file in the OS config dir).
//!
//! Stored in `<config dir>/kernway/settings.txt`, e.g.
//!
//! ```text
//! theme=dracula
//! font_size=14
//! select_opened_file=true
//! ```
//!
//! A hand-rolled `key=value` format keeps the dependency list short and the
//! file trivially editable by hand. Parsing is forgiving: unknown keys and
//! malformed lines are ignored and values are clamped, so a broken file can
//! never prevent kernway from starting. [`config_dir`] is also where other
//! per-user state lives (e.g. per-workspace breakpoints), so nothing is ever
//! written into the user's project.

use std::path::PathBuf;

/// Editor font size (points) used until the user zooms.
pub const DEFAULT_FONT_SIZE: f32 = 13.0;
/// Bounds for Ctrl/⌘ + wheel / `+` / `-` zoom.
pub const MIN_FONT_SIZE: f32 = 6.0;
pub const MAX_FONT_SIZE: f32 = 48.0;

/// User preferences.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Dracula when true, IntelliJ Light otherwise.
    pub dark: bool,
    /// Editor font size in points.
    pub font_size: f32,
    /// Project view follows the active editor tab (IntelliJ "Always Select Opened File").
    pub select_opened_file: bool,
    /// Start Claude Code Remote Control together with kernway.
    pub agent_remote_control: bool,
    /// Folder opened last (used by scripts/kernway-agent.command).
    pub last_project: String,
    /// Projects opened before, newest first (File ▸ Open Recent), at most
    /// [`RECENT_MAX`].
    pub recent_projects: Vec<String>,
    /// Modules the person turned off (Main Menu ▸ Modules…): not loaded at
    /// the next start, nor the modules that need them.
    pub disabled_modules: Vec<String>,
    /// Another project opened while one is open: `this` window, a `new`
    /// one, or ask (empty) — File ▸ Open Projects In.
    pub open_project_in: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { dark: false, font_size: DEFAULT_FONT_SIZE, select_opened_file: false, agent_remote_control: false, last_project: String::new(), recent_projects: vec![], disabled_modules: vec![], open_project_in: String::new() }
    }
}

pub use studio_sys::paths::config_dir;

/// How many projects File ▸ Open Recent keeps (IntelliJ shows about as many).
pub const RECENT_MAX: usize = 10;

/// The settings as this process last read or wrote them (see [`Settings::save`]).
static SEEN: std::sync::Mutex<Option<Settings>> = std::sync::Mutex::new(None);

fn path() -> Option<PathBuf> {
    Some(config_dir()?.join("settings.txt"))
}

impl Settings {
    /// Parse the settings file; anything unrecognised falls back to defaults.
    pub fn parse(text: &str) -> Self {
        let mut s = Settings::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "theme" => s.dark = matches!(v.trim(), "dracula" | "dark"),
                "font_size" => {
                    if let Ok(f) = v.trim().parse::<f32>() {
                        s.font_size = f.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                    }
                }
                "select_opened_file" => s.select_opened_file = v.trim() == "true",
                "agent_remote_control" => s.agent_remote_control = v.trim() == "true",
                "last_project" => s.last_project = v.trim().to_string(),
                // One line each: a path may hold any other separator.
                "recent_project" if s.recent_projects.len() < RECENT_MAX && !v.trim().is_empty() => s.recent_projects.push(v.trim().to_string()),
                "open_project_in" => s.open_project_in = v.trim().to_string(),
                "disabled_modules" => s.disabled_modules = v.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect(),
                _ => {}
            }
        }
        s
    }

    /// Render as the `key=value` file format read by [`Settings::parse`].
    pub fn serialize(&self) -> String {
        let mut out = format!(
            "theme={}\nfont_size={}\nselect_opened_file={}\nagent_remote_control={}\nlast_project={}\ndisabled_modules={}\n",
            if self.dark { "dracula" } else { "intellij-light" },
            self.font_size,
            self.select_opened_file,
            self.agent_remote_control,
            self.last_project,
            self.disabled_modules.join(",")
        );
        if !self.open_project_in.is_empty() {
            out.push_str(&format!("open_project_in={}\n", self.open_project_in));
        }
        for p in &self.recent_projects {
            out.push_str(&format!("recent_project={p}\n"));
        }
        out
    }

    /// `dir` was opened: first in the recent list (once), the list cut to [`RECENT_MAX`].
    pub fn remember_project(&mut self, dir: &str) {
        self.recent_projects.retain(|p| p != dir);
        self.recent_projects.insert(0, dir.to_string());
        self.recent_projects.truncate(RECENT_MAX);
    }

    /// Load from disk, or defaults if the file is missing/unreadable.
    pub fn load() -> Self {
        let s = Self::read();
        *SEEN.lock().unwrap() = Some(s.clone());
        s
    }

    fn read() -> Self {
        path().and_then(|p| std::fs::read_to_string(p).ok()).map(|t| Self::parse(&t)).unwrap_or_default()
    }

    /// Write to disk (best effort: errors are ignored, settings are not critical).
    ///
    /// Several windows share the file: what this window changed since it last
    /// read or wrote it is written over what is on disk, the rest (another
    /// window's changes) is kept.
    pub fn save(&self) {
        if let Some(p) = path() {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let mut seen = SEEN.lock().unwrap();
            let _ = std::fs::write(p, self.save_over(&mut seen, Self::read).serialize());
        }
    }

    /// What a save writes, `seen` being this window's values at its last one.
    /// They are this window's own, never the merged ones: another window's
    /// change kept in `seen` looks, at the next save, like this window having
    /// changed it back (a remembered "Open Projects In" was wiped that way).
    fn save_over(&self, seen: &mut Option<Settings>, disk: impl FnOnce() -> Settings) -> Settings {
        let merged = match seen.as_ref() {
            Some(before) => self.merged_over(before, disk()),
            None => self.clone(),
        };
        *seen = Some(self.clone());
        merged
    }

    /// Keep an answer to "this window or a new one?" ("" = ask). Written
    /// whatever this window knew: another one may have changed it since, and
    /// a save writes only what this window changed itself.
    pub fn set_open_project_in(&mut self, choice: &str) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut seen = SEEN.lock().unwrap();
        let _ = std::fs::write(p, self.choose_open_in(choice, &mut seen, Self::read).serialize());
    }

    fn choose_open_in(&mut self, choice: &str, seen: &mut Option<Settings>, disk: impl FnOnce() -> Settings) -> Settings {
        self.open_project_in = choice.into();
        let mut out = self.save_over(seen, disk);
        out.open_project_in = choice.into();
        out
    }

    /// The remembered answer to "this window or a new one?", as it is now:
    /// it may have been given in another window.
    pub fn open_project_in_now(&self) -> String {
        if path().is_some_and(|p| p.is_file()) { Self::read().open_project_in } else { self.open_project_in.clone() }
    }

    /// `disk` with the fields this window changed since `before` (the
    /// recent projects: this window's new ones first, then the rest).
    fn merged_over(&self, before: &Settings, mut disk: Settings) -> Settings {
        macro_rules! take {
            ($($f:ident),*) => {$( if self.$f != before.$f { disk.$f = self.$f.clone(); } )*};
        }
        take!(dark, font_size, select_opened_file, agent_remote_control, last_project, disabled_modules, open_project_in);
        if self.recent_projects != before.recent_projects {
            let gone: Vec<&String> = before.recent_projects.iter().filter(|p| !self.recent_projects.contains(p)).collect();
            let mut list = self.recent_projects.clone();
            list.extend(disk.recent_projects.into_iter().filter(|p| !self.recent_projects.contains(p) && !gone.contains(&p)));
            list.truncate(RECENT_MAX);
            disk.recent_projects = list;
        }
        disk
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: two windows saving settings keep each other's changes.
    /// Input: this window read A, switched theme and opened /w/b; meanwhile
    /// another window set the font and opened /w/c. Expected: both kept.
    #[test]
    fn a_window_saving_keeps_another_windows_changes() {
        let before = Settings { recent_projects: vec!["/w/a".into()], ..Default::default() };
        let mut mine = before.clone();
        mine.dark = true;
        mine.remember_project("/w/b");
        let disk = Settings { font_size: 20.0, recent_projects: vec!["/w/c".into(), "/w/a".into()], ..Default::default() };
        let m = mine.merged_over(&before, disk);
        assert!(m.dark);
        assert_eq!(m.font_size, 20.0);
        assert_eq!(m.recent_projects, ["/w/b", "/w/a", "/w/c"]);
    }
    /// Purpose: a choice remembered in one window is not lost to another's
    /// saves. Input: this window opened before the choice; another one saves
    /// "new"; this one then saves twice (zoom, zoom). Expected: still "new",
    /// both zooms written, and this window's own later change wins.
    #[test]
    fn a_remembered_choice_survives_another_windows_saves() {
        let mut mine = Settings::default();
        let mut seen = Some(mine.clone());
        let mut disk = Settings { open_project_in: "new".into(), ..Default::default() };
        for size in [15.0, 16.0] {
            mine.font_size = size;
            disk = mine.save_over(&mut seen, || disk.clone());
            assert_eq!((disk.open_project_in.as_str(), disk.font_size), ("new", size));
        }
        // This window still has "" (ask), the disk "new": choosing "" again
        // is a choice, though nothing changed here.
        assert_eq!(mine.choose_open_in("", &mut seen, || disk.clone()).open_project_in, "");
        assert_eq!(mine.choose_open_in("this", &mut seen, || disk.clone()).open_project_in, "this");
    }

    #[test]
    fn roundtrip_and_clamp() {
        let s = Settings { dark: true, font_size: 17.5, select_opened_file: true, agent_remote_control: false, last_project: "/w/shop".into(), recent_projects: vec!["/w/shop".into(), "/w/a, b=c".into()], disabled_modules: vec!["docker".into(), "ssh".into()], open_project_in: "new".into() };
        assert_eq!(Settings::parse(&s.serialize()), s);
        assert_eq!(Settings::parse("font_size=999").font_size, MAX_FONT_SIZE);
        assert_eq!(Settings::parse("garbage"), Settings::default());
    }

    /// Purpose: File ▸ Open Recent lists the newest first, each once, at most
    /// ten. Input: twelve projects opened, one of them again. Expected: it is
    /// first, no duplicate, ten kept.
    #[test]
    fn recent_projects_newest_first_once_at_most_ten() {
        let mut s = Settings::default();
        for i in 0..12 {
            s.remember_project(&format!("/w/p{i}"));
        }
        s.remember_project("/w/p5");
        assert_eq!(s.recent_projects.len(), RECENT_MAX);
        assert_eq!(s.recent_projects[0], "/w/p5");
        assert_eq!(s.recent_projects.iter().filter(|p| *p == "/w/p5").count(), 1);
        assert_eq!(s.recent_projects[1], "/w/p11");
    }
}
