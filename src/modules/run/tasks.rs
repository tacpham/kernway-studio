//! The Run module's tasks: several run side by side, each with its own id,
//! output, state and Stop. A new task never stops one that runs — only
//! `run_stop` (with its id, or the latest without) or the person's Stop does.
//!
//! Each task's lines go to its own buffer (its tab in the Run window) and are
//! copied, every frame, into the shared console ("All output"), which also
//! holds what the debugger, Docker Compose and kernway print — so the
//! line-numbered `run.lines` of other modules reads as before.

use crate::console::{ConsoleBuf, Stream, Task};
use crate::module::services::run::TaskEnd;
use serde_json::{Value as J, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Tasks running at once, at most: one more is refused with the reason
/// (never by stopping one).
pub(super) const MAX_RUNNING: usize = 16;
/// Ended tasks kept (their tab, output, exit code), the oldest dropped first.
pub(super) const MAX_ENDED: usize = 12;

/// How a task ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ended {
    /// `None`: stopped (or killed by a signal).
    pub code: Option<i32>,
    pub took: Duration,
    /// Stopped by Stop / `run_stop` (not exited on its own).
    pub stopped: bool,
}

/// One task: a shell command started from the Run window, by an agent or by
/// another module.
pub(super) struct Job {
    pub id: u64,
    pub command: String,
    pub cwd: PathBuf,
    /// Its own output (its tab).
    pub buf: Arc<Mutex<ConsoleBuf>>,
    /// Its tab's view (filter cache), as the shared console has its own.
    pub view: super::console::View,
    /// `Some` while it runs.
    pub child: Option<Task>,
    pub started: Instant,
    pub ended: Option<Ended>,
    /// Lines of `buf` already copied into the shared console.
    pub copied: u64,
}

impl Job {
    pub fn running(&self) -> bool {
        self.child.is_some()
    }

    /// How long it ran (so far, while it runs).
    pub fn took(&self) -> Duration {
        self.ended.map(|e| e.took).unwrap_or_else(|| self.started.elapsed())
    }

    /// "running", "exited" or "stopped".
    pub fn state(&self) -> &'static str {
        match self.ended {
            None => "running",
            Some(e) if e.stopped => "stopped",
            Some(_) => "exited",
        }
    }

    /// Its whole output (as kept: the last [`crate::console::MAX_LINES`]).
    pub fn output(&self) -> Vec<String> {
        self.buf.lock().unwrap().lines.iter().map(|(_, l)| l.clone()).collect()
    }

    /// The last `n` lines of its output.
    pub fn tail(&self, n: usize) -> String {
        let buf = self.buf.lock().unwrap();
        let skip = buf.lines.len().saturating_sub(n);
        buf.lines.iter().skip(skip).map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n")
    }

    /// How it ended, for other modules; `None` while it runs.
    pub fn end(&self) -> Option<TaskEnd> {
        let e = self.ended?;
        Some(TaskEnd { command: self.command.clone(), exit_code: e.code, output: self.output() })
    }

    /// Its line in `run_state`.
    pub fn summary(&self) -> J {
        json!({
            "id": self.id,
            "command": self.command,
            "cwd": self.cwd,
            "state": self.state(),
            "exit_code": self.ended.and_then(|e| e.code),
            "duration_ms": self.took().as_millis() as u64,
            "lines": self.buf.lock().unwrap().total,
        })
    }

    /// What `run_wait` / `run_task wait=true` answer once it ended (or, on a
    /// timeout, while it still runs: `ended` false).
    pub fn report(&self, tail: usize) -> J {
        json!({
            "id": self.id,
            "command": self.command,
            "ended": self.ended.is_some(),
            "state": self.state(),
            "success": self.ended.is_some_and(|e| e.code == Some(0)),
            "exit_code": self.ended.and_then(|e| e.code),
            "stopped": self.ended.is_some_and(|e| e.stopped),
            "duration_ms": self.took().as_millis() as u64,
            "output_tail": self.tail(tail),
        })
    }

    /// Its lines not yet in the shared console (taken: they are copied once).
    pub fn take_new(&mut self) -> Vec<(Stream, String)> {
        let buf = self.buf.lock().unwrap();
        let first = buf.total - buf.lines.len() as u64;
        let from = self.copied.max(first);
        let lines = buf.lines.iter().skip((from - first) as usize).cloned().collect();
        self.copied = buf.total;
        lines
    }

    /// Stop it (its whole process tree): false when it had ended already.
    pub fn stop(&mut self) -> bool {
        let Some(mut t) = self.child.take() else { return false };
        crate::console::kill_tree(&mut t.child);
        self.buf.lock().unwrap().push(Stream::Info, format!("[task #{}] stopped", self.id));
        self.ended = Some(Ended { code: None, took: self.started.elapsed(), stopped: true });
        true
    }

    /// Has it exited on its own (looked at every frame)? Its end is noted.
    pub fn reap(&mut self) -> bool {
        let Some(t) = &mut self.child else { return false };
        let Ok(Some(st)) = t.child.try_wait() else { return false };
        self.child = None;
        self.buf.lock().unwrap().push(Stream::Info, format!("[task #{}] exited: {st}", self.id));
        self.ended = Some(Ended { code: st.code(), took: self.started.elapsed(), stopped: false });
        true
    }

    /// Its state as an icon, with its name for screen readers.
    pub fn mark(&self) -> (crate::chrome::Icon, &'static str) {
        use crate::chrome::Icon;
        match self.ended {
            None => (Icon::Dot, "running"),
            Some(e) if e.stopped => (Icon::Stop, "stopped"),
            Some(e) if e.code == Some(0) => (Icon::Check, "done"),
            Some(_) => (Icon::Close, "failed"),
        }
    }

    /// #id and the command (shortened to `n` characters).
    pub fn label(&self, n: usize) -> String {
        format!("#{} {}", self.id, short(&self.command, n))
    }

    /// Its state in words: "running · 12 s", "exit 3 · 6 s", "stopped · 2 s".
    pub fn figures(&self) -> String {
        let secs = |d: std::time::Duration| if d.as_secs() < 60 { format!("{} s", d.as_secs()) } else { format!("{} min {:02} s", d.as_secs() / 60, d.as_secs() % 60) };
        match self.ended {
            None => format!("running · {}", secs(self.took())),
            Some(e) if e.stopped => format!("stopped · {}", secs(e.took)),
            Some(e) => format!("{} · {}", e.code.map(|c| format!("exit {c}")).unwrap_or_else(|| "ended by a signal".into()), secs(e.took)),
        }
    }
}

/// Stop every running task at once — one grace period for them all, not
/// one each (closing a project with many tasks stays quick): the indexes of
/// those stopped.
pub(super) fn stop_all(jobs: &mut [Job]) -> Vec<usize> {
    let idx: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].running()).collect();
    let mut children: Vec<Task> = idx.iter().filter_map(|&i| jobs[i].child.take()).collect();
    studio_sys::process::kill_trees(children.iter_mut().map(|t| &mut t.child));
    for &i in &idx {
        let j = &mut jobs[i];
        j.buf.lock().unwrap().push(Stream::Info, format!("[task #{}] stopped", j.id));
        j.ended = Some(Ended { code: None, took: j.started.elapsed(), stopped: true });
    }
    idx
}

/// `s` cut to `n` characters (an ellipsis when cut), on one line.
pub(super) fn short(s: &str, n: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= n { one } else { format!("{}…", one.chars().take(n.saturating_sub(1)).collect::<String>()) }
}

/// A task id from a tool's arguments: a number, or a number in a string
/// (`"2"`, `"#2"`); `None` when not given.
pub(super) fn id_arg(a: &J) -> Result<Option<u64>, String> {
    match &a["id"] {
        J::Null => Ok(None),
        J::Number(n) => n.as_u64().map(Some).ok_or_else(|| "id: a task's number (run_state lists them)".into()),
        J::String(s) => s.trim().trim_start_matches('#').parse().map(Some).map_err(|_| format!("id `{s}`: a task's number (run_state lists them)")),
        _ => Err("id: a task's number (run_state lists them)".into()),
    }
}

/// Drop the oldest ended tasks beyond [`MAX_ENDED`] (running ones stay),
/// except `keep` (the tab shown, a task someone waits for).
pub(super) fn prune(jobs: &mut Vec<Job>, keep: &[u64]) {
    let ended = jobs.iter().filter(|j| !j.running()).count();
    let mut extra = ended.saturating_sub(MAX_ENDED);
    jobs.retain(|j| {
        if extra > 0 && !j.running() && !keep.contains(&j.id) {
            extra -= 1;
            return false;
        }
        true
    });
}

/// A task for tests: `cmd` running (spawned in its own process group), or
/// `None`: one that exited with 0.
#[cfg(test)]
pub(super) fn test_job(id: u64, cmd: Option<&str>) -> Job {
    let child = cmd.map(|c| Task { child: crate::console::shell_command(c).spawn().unwrap(), command: c.into() });
    let running = child.is_some();
    Job {
        id,
        command: cmd.unwrap_or("true").into(),
        cwd: ".".into(),
        buf: Default::default(),
        view: Default::default(),
        child,
        started: Instant::now(),
        ended: (!running).then_some(Ended { code: Some(0), took: Duration::ZERO, stopped: false }),
        copied: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_numbers_or_numbers_in_strings() {
        // Purpose: agents pass ids as numbers, and saved values come back as strings.
        assert_eq!(id_arg(&json!({})).unwrap(), None);
        assert_eq!(id_arg(&json!({ "id": 3 })).unwrap(), Some(3));
        assert_eq!(id_arg(&json!({ "id": "4" })).unwrap(), Some(4));
        assert_eq!(id_arg(&json!({ "id": "#5" })).unwrap(), Some(5));
        assert!(id_arg(&json!({ "id": "x" })).is_err());
        assert!(id_arg(&json!({ "id": -1 })).is_err());
    }

    #[test]
    fn short_cuts_long_commands_on_one_line() {
        assert_eq!(short("cargo   test\n --release", 40), "cargo test --release");
        assert_eq!(short("abcdefghij", 5), "abcd…");
    }

    fn job(id: u64, running: bool) -> Job {
        // A child that exits at once stands for a running one (never reaped here).
        let child = running.then(|| Task { child: crate::console::shell_command("true").spawn().unwrap(), command: "true".into() });
        Job {
            id,
            command: format!("task {id}"),
            cwd: ".".into(),
            buf: Default::default(),
            view: Default::default(),
            child,
            started: Instant::now(),
            ended: (!running).then_some(Ended { code: Some(0), took: Duration::ZERO, stopped: false }),
            copied: 0,
        }
    }

    #[test]
    fn pruning_keeps_running_tasks_and_the_kept_ones() {
        // Purpose: ended tasks are dropped oldest first; a running one never is.
        // Input: 1 running + MAX_ENDED+3 ended, id 2 kept (shown / waited for).
        let mut jobs = vec![job(1, true)];
        jobs.extend((2..2 + MAX_ENDED as u64 + 3).map(|i| job(i, false)));
        prune(&mut jobs, &[2]);
        // Expected: MAX_ENDED ended left (2 among them) + the running one; 3/4/5 dropped.
        assert!(jobs.iter().any(|j| j.id == 1));
        assert!(jobs.iter().any(|j| j.id == 2));
        assert!(!jobs.iter().any(|j| j.id == 3 || j.id == 4 || j.id == 5));
        assert_eq!(jobs.iter().filter(|j| !j.running()).count(), MAX_ENDED);
        for j in &mut jobs {
            j.stop();
        }
    }

    #[test]
    fn new_lines_are_copied_once() {
        // Purpose: a task's lines reach the shared console exactly once.
        let mut j = job(1, false);
        j.buf.lock().unwrap().push(Stream::Out, "a".into());
        j.buf.lock().unwrap().push(Stream::Out, "b".into());
        assert_eq!(j.take_new().len(), 2);
        assert!(j.take_new().is_empty());
        j.buf.lock().unwrap().push(Stream::Err, "c".into());
        assert_eq!(j.take_new().into_iter().map(|(_, l)| l).collect::<Vec<_>>(), vec!["c"]);
    }
}
