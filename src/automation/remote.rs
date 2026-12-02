//! "Open kernway → an agent is ready, from anywhere."
//!
//! kernway can start **Claude Code Remote Control** (`claude remote-control`)
//! next to itself. That Claude session runs on this machine — so it can use
//! kernway's MCP tools (registered once, user scope: `claude mcp add --scope
//! user kernway -- <kernway> mcp`) — and you drive it from claude.ai/code or
//! the Claude mobile app: "deploy the order service and debug the payment".
//!
//! Security: Remote Control only makes outbound HTTPS requests (no inbound
//! port is opened); kernway's own endpoint stays on 127.0.0.1 with a token.
//!
//! Requirements (checked by Claude Code, reported in the Agent menu): a
//! claude.ai login on a plan with Remote Control, and one interactive
//! `claude remote-control` run in a terminal to accept the first-run prompts.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Off,
    Starting,
    /// Session URL to open on the web / phone.
    Ready(String),
    /// Claude Code ended; the last lines explain why.
    Failed(String),
}

pub struct RemoteControl {
    child: Option<Child>,
    status: Arc<Mutex<Status>>,
    /// Set while `--continue` is being tried: where and how to start a new
    /// session instead when there is none to go back to.
    fresh: Option<(PathBuf, String, Arc<dyn Fn() + Send + Sync>)>,
    /// Which start the status belongs to: a reader of an earlier start (the
    /// `--continue` that found nothing) must not overwrite the new one's.
    generation: Arc<std::sync::atomic::AtomicU64>,
}

impl Default for RemoteControl {
    fn default() -> Self {
        Self { child: None, status: Arc::new(Mutex::new(Status::Off)), fresh: None, generation: Arc::default() }
    }
}

/// The `claude` CLI, if installed.
pub fn claude_cli() -> Option<std::path::PathBuf> {
    crate::dap::providers::which(&["claude"], "KERNWAY_CLAUDE").or_else(|| {
        let home = std::env::var_os("HOME")?;
        [".local/bin/claude", ".claude/local/claude"].iter().map(|p| Path::new(&home).join(p)).find(|p| p.is_file())
    })
}

/// One-time setup command that gives every Claude Code session kernway's tools.
pub fn setup_command() -> String {
    let exe = std::env::current_exe().map(|p| program_for_others(&p.display().to_string())).unwrap_or_else(|_| "kernway".into());
    // Remove first: `mcp add` refuses a name already there, and an older
    // registration may point at an app that was moved or rebuilt elsewhere.
    format!("claude mcp remove --scope user kernway >/dev/null 2>&1; claude mcp add --scope user --transport stdio kernway -- \"{exe}\" mcp")
}

/// How another program (Claude Code's MCP config) should start this one.
/// Installed from the Microsoft Store, kernway lives under `…\WindowsApps\…`,
/// which only the package itself may start: others go through its command
/// alias `kernway.exe` (packaging/msix/AppxManifest.xml).
fn program_for_others(exe: &str) -> String {
    if exe.to_ascii_lowercase().contains("\\windowsapps\\") { "kernway.exe".into() } else { exe.to_string() }
}

/// First `https://…` URL in a line (the session link Remote Control prints).
fn find_url(line: &str) -> Option<String> {
    let i = line.find("https://")?;
    Some(line[i..].split_whitespace().next()?.trim_end_matches(['.', ',', ')']).to_string())
}

impl RemoteControl {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn running(&self) -> bool {
        self.child.is_some()
    }

    /// Start `claude remote-control` in `dir`; `notify` repaints the UI on news.
    /// It goes back to the session last used in `dir` (`--continue`, kept for
    /// about 4 hours by Claude Code), so the conversation carries on after
    /// kernway is restarted; when there is none, a new session starts.
    pub fn start(&mut self, dir: &Path, name: &str, notify: impl Fn() + Send + Sync + 'static) -> Result<(), String> {
        if self.child.is_some() {
            return Ok(());
        }
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(notify);
        self.fresh = Some((dir.to_path_buf(), name.to_string(), notify.clone()));
        self.spawn(dir, name, notify, true)
    }

    fn spawn(&mut self, dir: &Path, name: &str, notify: Arc<dyn Fn() + Send + Sync>, resume: bool) -> Result<(), String> {
        let exe = claude_cli().ok_or("Claude Code is not installed (`claude` not found on PATH)")?;
        let mut cmd = studio_sys::process::command(exe);
        // `--continue` cannot go with `--spawn` (Claude Code refuses it).
        if resume {
            cmd.args(["remote-control", "--continue", "--name", name]);
        } else {
            cmd.args(["remote-control", "--name", name, "--spawn", "same-dir"]);
        }
        cmd
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0); // stop it together with its children
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot start claude: {e}"))?;
        *self.status.lock().unwrap() = Status::Starting;
        use std::sync::atomic::Ordering;
        let this_start = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let tail: Arc<Mutex<Vec<String>>> = Arc::default();
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>)]
            .into_iter()
            .flatten()
        {
            let (status, notify, tail, generation) = (self.status.clone(), notify.clone(), tail.clone(), self.generation.clone());
            std::thread::spawn(move || {
                let current = || generation.load(Ordering::SeqCst) == this_start;
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    let clean: String = strip_ansi(&line);
                    if let Some(url) = find_url(&clean)
                        && current()
                        && matches!(*status.lock().unwrap(), Status::Starting)
                    {
                        *status.lock().unwrap() = Status::Ready(url);
                        notify();
                    }
                    let mut t = tail.lock().unwrap();
                    t.push(clean);
                    if t.len() > 6 {
                        t.remove(0);
                    }
                }
                // Pipe closed: the process ended (unless it already reported a URL and is alive).
                let mut s = status.lock().unwrap();
                if current() && matches!(*s, Status::Starting) {
                    let why = tail.lock().unwrap().iter().filter(|l| !l.trim().is_empty()).cloned().collect::<Vec<_>>().join(" · ");
                    *s = Status::Failed(if why.is_empty() { "claude remote-control exited".into() } else { why });
                    notify();
                }
            });
        }
        self.child = Some(child);
        Ok(())
    }

    /// Poll for exit (call every frame); returns true when the state changed.
    pub fn poll(&mut self) -> bool {
        if let Some(c) = &mut self.child
            && let Ok(Some(st)) = c.try_wait()
        {
            self.child = None;
            // `--continue` found nothing to go back to: a new session instead.
            let ready = matches!(*self.status.lock().unwrap(), Status::Ready(_));
            if !ready && let Some((dir, name, notify)) = self.fresh.take() {
                if let Err(e) = self.spawn(&dir, &name, notify, false) {
                    *self.status.lock().unwrap() = Status::Failed(e);
                }
                return true;
            }
            let mut s = self.status.lock().unwrap();
            if !matches!(*s, Status::Failed(_)) {
                *s = Status::Failed(format!("claude remote-control exited ({st})"));
            }
            return true;
        }
        false
    }

    pub fn stop(&mut self) {
        self.fresh = None;
        if let Some(mut c) = self.child.take() {
            crate::console::kill_tree(&mut c);
        }
        *self.status.lock().unwrap() = Status::Off;
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            // CSI … final byte in @..~
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: Claude Code can start a kernway installed from the Microsoft
    /// Store (its folder cannot be started from outside the package). Input:
    /// a Store install path, an ordinary one. Expected: the Store one becomes
    /// the command alias `kernway.exe`; the ordinary one stays as it is.
    #[test]
    fn a_store_install_is_started_through_its_alias() {
        assert_eq!(program_for_others(r"C:\Program Files\WindowsApps\Kernway.Studio_0.1.0.0_x64__abc\kernway.exe"), "kernway.exe");
        assert_eq!(program_for_others(r"C:\software\kernway.exe"), r"C:\software\kernway.exe");
        assert_eq!(program_for_others("/Applications/kernway studio.app/Contents/MacOS/kernway"), "/Applications/kernway studio.app/Contents/MacOS/kernway");
    }

    #[test]
    fn urls_and_ansi() {
        assert_eq!(find_url("Session ready: https://claude.ai/code/session_01ABC."), Some("https://claude.ai/code/session_01ABC".into()));
        assert_eq!(find_url("no link"), None);
        assert_eq!(strip_ansi("\u{1b}[32mok\u{1b}[0m done"), "ok done");
        // Purpose: the setup command works for someone set up before (it failed:
        // `mcp add` refuses an existing name). Expected: remove, then add.
        let c = setup_command();
        assert!(c.starts_with("claude mcp remove --scope user kernway"), "{c}");
        assert!(c.contains("; claude mcp add --scope user --transport stdio kernway -- "), "{c}");
    }
}
