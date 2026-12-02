//! A local shell in a pseudo-terminal (macOS / Linux: a pty; Windows: ConPTY),
//! through alacritty_terminal's `tty`. What it prints is drawn by
//! [`crate::terminal::TermView`], the same widget the SSH consoles use.
//!
//! A thread reads the shell's output and hands it over through a channel;
//! keys and resizes go straight to the pty.

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite, Options, Pty};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The shell to run: `KERNWAY_SHELL`, else `$SHELL` (macOS / Linux) or
/// PowerShell 7, else Windows PowerShell; `None` = the system's default.
pub fn default_shell() -> Option<String> {
    if let Ok(s) = std::env::var("KERNWAY_SHELL")
        && !s.is_empty()
    {
        return Some(s);
    }
    if cfg!(windows) {
        let pwsh = crate::dap::providers::which(&["pwsh"], "KERNWAY_PWSH");
        return Some(pwsh.map(|p| p.display().to_string()).unwrap_or_else(|| "powershell.exe".into()));
    }
    std::env::var("SHELL").ok().filter(|s| !s.is_empty())
}

/// A running shell.
pub struct Session {
    pty: Arc<Mutex<Pty>>,
    output: Receiver<Vec<u8>>,
    pub shell: String,
    pub cwd: PathBuf,
    exited: Option<Option<i32>>,
    /// Set when the session is dropped: the reader lets go of the pty,
    /// which hangs the shell up.
    closed: Arc<AtomicBool>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

fn window(cols: usize, rows: usize) -> WindowSize {
    WindowSize { num_lines: rows.max(1) as u16, num_cols: cols.max(2) as u16, cell_width: 8, cell_height: 16 }
}

impl Session {
    /// Start `shell` (a login, interactive shell) in `cwd`.
    pub fn start(shell: Option<String>, cwd: &Path, cols: usize, rows: usize, wake: impl Fn() + Send + 'static) -> Result<Session, String> {
        let program = shell.clone();
        let shell = program.as_ref().map(|p| {
            // A login shell, as terminal apps start one (profiles, PATH).
            let login = !cfg!(windows) && ["zsh", "bash", "sh", "fish", "ksh"].iter().any(|n| Path::new(p).file_name().is_some_and(|f| f == *n));
            tty::Shell::new(p.clone(), if login { vec!["-l".into()] } else { vec![] })
        });
        Self::spawn(shell, program, cwd, cols, rows, &[], wake)
    }

    /// Start `program` with `args` in `cwd` (not through a shell): a
    /// full-screen program such as Claude Code in a tool window. `env` is
    /// added to kernway's own environment.
    pub fn start_program(program: &str, args: Vec<String>, cwd: &Path, cols: usize, rows: usize, env: &[(&str, &str)], wake: impl Fn() + Send + 'static) -> Result<Session, String> {
        // A program started without a shell (Claude Code in the Agent window) gets
        // the PATH of the person's login shell: opened from the Dock, kernway has
        // only macOS's short one, and Claude could not find Homebrew's tools.
        let path = login_path();
        let mut env: Vec<(&str, &str)> = env.to_vec();
        if let Some(p) = path.as_deref()
            && !env.iter().any(|(k, _)| *k == "PATH")
        {
            env.push(("PATH", p));
        }
        Self::spawn(Some(tty::Shell::new(program.to_string(), args)), Some(program.to_string()), cwd, cols, rows, &env, wake)
    }

    fn spawn(shell: Option<tty::Shell>, program: Option<String>, cwd: &Path, cols: usize, rows: usize, extra: &[(&str, &str)], wake: impl Fn() + Send + 'static) -> Result<Session, String> {
        let mut env = std::collections::HashMap::new();
        env.insert("TERM".to_string(), "xterm-256color".to_string());
        env.insert("COLORTERM".to_string(), "truecolor".to_string());
        env.insert("TERM_PROGRAM".to_string(), "kernway".to_string());
        for (k, v) in extra {
            env.insert(k.to_string(), v.to_string());
        }
        let opts = Options { shell, working_directory: Some(cwd.to_path_buf()), env, ..Default::default() };
        let pty = tty::new(&opts, window(cols, rows), 0).map_err(|e| format!("cannot start {}: {e}", program.as_deref().unwrap_or("the shell")))?;
        let pty = Arc::new(Mutex::new(pty));
        let (tx, rx) = mpsc::channel();
        let reader = pty.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let stop = closed.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                // The pty is non-blocking: read what is there, else wait a little.
                let r = match reader.lock() {
                    Ok(mut p) => p.reader().read(&mut buf),
                    Err(_) => return,
                };
                match r {
                    Ok(0) => return,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            return;
                        }
                        wake();
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => std::thread::sleep(Duration::from_millis(8)),
                    // EIO: the shell exited (Linux).
                    Err(_) => {
                        wake();
                        return;
                    }
                }
            }
        });
        Ok(Session { pty, output: rx, shell: program.unwrap_or_else(|| "shell".into()), cwd: cwd.to_path_buf(), exited: None, closed })
    }

    /// What the shell printed since the last call.
    pub fn read(&mut self) -> Vec<u8> {
        let mut out = vec![];
        while let Ok(b) = self.output.try_recv() {
            out.extend(b);
        }
        out
    }

    /// Keys, paste, the terminal's answers.
    pub fn write(&self, bytes: &[u8]) -> Result<(), String> {
        let mut p = self.pty.lock().map_err(|_| "the terminal is gone")?;
        let w = p.writer();
        w.write_all(bytes).and_then(|_| w.flush()).map_err(|e| e.to_string())
    }

    pub fn resize(&self, cols: usize, rows: usize) {
        if let Ok(mut p) = self.pty.lock() {
            p.on_resize(window(cols, rows));
        }
    }

    /// `Some(exit code)` once the shell has exited.
    pub fn exited(&mut self) -> Option<Option<i32>> {
        if self.exited.is_none()
            && let Ok(mut p) = self.pty.lock()
            && let Some(ChildEvent::Exited(status)) = p.next_child_event()
        {
            self.exited = Some(status.and_then(|s| s.code()));
        }
        self.exited
    }
}

/// The PATH the person's login shell sets up (`$SHELL -ilc`, asked once), or
/// None when it cannot be read. Markers around it skip whatever the shell's
/// startup files print.
pub fn login_path() -> Option<String> {
    static PATH: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        if cfg!(windows) {
            return None;
        }
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let out = studio_sys::process::command(shell).args(["-ilc", "printf '\\n__KW_PATH__%s__KW_PATH__\\n' \"$PATH\""]).stdin(std::process::Stdio::null()).output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let path = text.split("__KW_PATH__").nth(1)?.trim().to_string();
        (!path.is_empty()).then_some(path)
    })
    .clone()
}

#[cfg(test)]
mod login_path_tests {
    /// Purpose: programs in the embedded terminal find the person's tools
    /// (Claude in the Agent window had macOS's short PATH, no Homebrew).
    /// Input: this machine's login shell. Expected: a PATH with /usr/bin in it
    /// (and nothing printed by the shell's startup files around it).
    #[test]
    fn the_login_shell_path_is_read() {
        if cfg!(windows) {
            return;
        }
        let p = super::login_path().expect("a PATH from the login shell");
        assert!(p.split(':').any(|d| d == "/usr/bin"), "{p}");
        assert!(!p.contains('\n') && !p.contains("__KW_PATH__"), "{p}");
    }
}
