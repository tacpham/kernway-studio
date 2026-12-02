//! The Run window's "Logs" view: kernway's own log
//! (`<config>/kernway/logs/kernway-studio.log`, src/applog.rs) or a past run's
//! output (`logs/runs/…`, runs.rs), followed as it grows, shown by the same
//! console as a task's output — so it has the same level buttons, text filter
//! and compact / raw forms.

use crate::console::{ConsoleBuf, Stream};
use crate::logfmt::Level;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How much of the file is read when the view opens (the newest part).
const FIRST_READ: u64 = 2 << 20;
/// How often the file is looked at for new lines.
const EVERY: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Tail {
    pub buf: Arc<Mutex<ConsoleBuf>>,
    pub view: super::console::View,
    /// The file shown: a run's (None: kernway's own log).
    pub file: Option<std::path::PathBuf>,
    /// Bytes of the file already read (up to the last whole line).
    pos: u64,
    checked: Option<Instant>,
}

impl Tail {
    /// Show another file (None: kernway's own log), read from its end.
    pub fn select(&mut self, file: Option<std::path::PathBuf>) {
        self.file = file;
        self.pos = 0;
        self.view = Default::default();
        self.buf.lock().unwrap().clear();
        self.follow(true);
    }

    /// The file shown.
    pub fn path(&self) -> Option<std::path::PathBuf> {
        self.file.clone().or_else(crate::applog::path)
    }

    /// New lines of the log, at most every [`EVERY`] (`now`: at once).
    pub fn follow(&mut self, now: bool) {
        if !now && self.checked.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.checked = Some(Instant::now());
        let Some(p) = self.path() else { return };
        let Ok(mut f) = std::fs::File::open(&p) else { return };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let mut buf = self.buf.lock().unwrap();
        if len < self.pos {
            // Started over (past 5 MB): read the new file from its start.
            self.pos = 0;
            buf.clear();
        }
        let mut skip_partial = false;
        if self.pos == 0 && len > FIRST_READ {
            self.pos = len - FIRST_READ;
            skip_partial = true;
        }
        if len == self.pos || f.seek(SeekFrom::Start(self.pos)).is_err() {
            return;
        }
        let mut bytes = vec![];
        if f.take(len - self.pos).read_to_end(&mut bytes).is_err() {
            return;
        }
        // Whole lines only: a line being written is read next time.
        let Some(end) = bytes.iter().rposition(|b| *b == b'\n') else { return };
        self.pos += end as u64 + 1;
        let text = String::from_utf8_lossy(&bytes[..end]);
        let mut lines = text.split('\n');
        if skip_partial {
            lines.next();
        }
        for l in lines {
            buf.push(Stream::Out, l.to_string());
        }
    }
}

/// Is `file` kernway's own log (None) or the one before it started over?
pub(super) fn is_kernway(file: Option<&std::path::Path>) -> bool {
    file.is_none_or(|f| f.file_name().is_some_and(|n| n.to_string_lossy().starts_with(crate::applog::FILE_NAME)))
}

/// kernway's log files for the Kernway dropdown: the current one (None),
/// and the one before it started over, when there is one.
pub(super) fn kernway_files() -> Vec<(Option<std::path::PathBuf>, String)> {
    let mut v = vec![(None, crate::applog::FILE_NAME.to_string())];
    if let Some(old) = crate::applog::path().map(|p| p.with_extension("log.1")).filter(|p| p.exists()) {
        v.push((Some(old), format!("{}.1 (older)", crate::applog::FILE_NAME)));
    }
    v
}

/// The last `n` lines of the log at `file` at `min` or above (for agents).
pub(super) fn last_lines(file: &std::path::Path, n: usize, min: Option<Level>, contains: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(file) else { return vec![] };
    let keep = |l: &&str| {
        min.is_none_or(|m| crate::logfmt::parse(l).level.is_some_and(|lv| lv >= m)) && (contains.is_empty() || l.contains(contains))
    };
    let all: Vec<&str> = text.lines().filter(keep).collect();
    all[all.len().saturating_sub(n)..].iter().map(|l| l.to_string()).collect()
}

/// `warn`, `ERROR`… as a level.
pub(super) fn parse_level(s: &str) -> Option<Level> {
    crate::applog::LEVELS.into_iter().find(|l| l.label().eq_ignore_ascii_case(s.trim()) || (s.trim().eq_ignore_ascii_case("warning") && *l == Level::Warn))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: kernway's log lines are read with the level they were written
    /// at (the console's level buttons filter on it).
    /// Input: lines as src/applog.rs writes them. Expected: their levels.
    #[test]
    fn the_logs_lines_have_their_level() {
        let lv = |s| crate::logfmt::parse(s).level;
        assert_eq!(lv("2026-12-03 05:08:35.109 INFO  click   [main] Button \"Agent chat\""), Some(Level::Info));
        assert_eq!(lv("2026-12-03 05:08:35.109 WARN  mcp     db_query failed after 40 ms: cannot connect"), Some(Level::Warn));
        assert_eq!(lv("2026-12-03 05:08:35.109 DEBUG mcp     app_state ok in 3 ms"), Some(Level::Debug));
        assert_eq!(lv("2026-12-03 05:08:35.109 ERROR panic   boom at src/x.rs:1:1"), Some(Level::Error));
        assert_eq!(parse_level("Warning"), Some(Level::Warn));
        assert_eq!(parse_level("trace"), Some(Level::Trace));
    }
}
