//! A local shell in a pseudo-terminal (macOS / Linux: a pty; Windows: ConPTY),
//! through alacritty_terminal's `tty`. What it prints is drawn by
//! [`crate::terminal::TermView`], the same widget the SSH consoles use.
//!
//! A thread reads the shell's output and hands it over through a channel;
//! another writes what is typed or pasted, in order, as fast as the program
//! takes it. Letting go of a [`Session`] ends its program, on a thread of its
//! own: hung up, a few seconds to save, then killed with its process group.

use alacritty_terminal::event::{OnResize, WindowSize};
use alacritty_terminal::tty::{self, ChildEvent, EventedPty, EventedReadWrite, Options, Pty};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a program has to save and leave once hung up; then it is killed.
#[cfg(unix)]
const GRACE: Duration = Duration::from_secs(3);

/// The most input kept for a program that does not read it.
const INPUT_LIMIT: usize = 16 * 1024 * 1024;

/// The longest line a terminal in line mode takes (macOS: 1024 bytes with its
/// end); the rest of a longer one is dropped by the system.
const LINE_MODE_MAX: usize = 1000;

/// How long a longer line waits for a program that starts to leave line mode.
const STARTING: Duration = Duration::from_secs(15);

/// Whether the terminal collects whole lines for the program (`ICANON`), as it
/// does until a full-screen program or a shell's line editor sets it to raw.
#[cfg(unix)]
fn line_mode(pty: &Pty) -> bool {
    studio_sys::process::terminal_in_line_mode(pty.file())
}

#[cfg(windows)]
fn line_mode(_: &Pty) -> bool {
    false
}

/// Sessions let go of whose program has not ended yet.
static ENDING: AtomicUsize = AtomicUsize::new(0);

/// kernway quits: wait until the programs of the sessions let go of have
/// ended (they are killed after their few seconds, so this is short), since
/// the threads ending them stop with kernway.
pub fn wait_ended() {
    let t = Instant::now();
    while ENDING.load(Ordering::SeqCst) > 0 && t.elapsed() < Duration::from_secs(6) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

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

/// What the writing thread does next. With the number of ^C typed before it:
/// a ^C cancels what was typed before and still waits ([`Session::signal_key`]).
struct Input {
    after: usize,
    what: What,
}

enum What {
    Bytes(Vec<u8>),
    Pause(Duration),
}

/// A running shell.
pub struct Session {
    pty: Arc<Mutex<Pty>>,
    output: Receiver<Vec<u8>>,
    input: Sender<Input>,
    /// Bytes given to `write` that the program has not taken yet.
    waiting: Arc<AtomicUsize>,
    /// How many times a ^C (^\, ^Z) cancelled the input that waited. Changed
    /// while the pty is locked.
    cancelled: Arc<AtomicUsize>,
    pub shell: String,
    pub cwd: PathBuf,
    exited: Option<Option<i32>>,
    /// A program (Claude Code), not a shell: the processes left in its group
    /// end with it. A shell's own jobs are its business (`nohup` keeps one).
    #[cfg(unix)]
    program: bool,
    /// The session was dropped: what is not typed yet is not typed any more.
    dropped: Arc<AtomicBool>,
    /// The program has ended after the session was dropped: the threads let go
    /// of the pty.
    closed: Arc<AtomicBool>,
}

impl Drop for Session {
    #[cfg(unix)]
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
        // Reaped already (`exited`): nothing left to end.
        let pid = match self.pty.lock() {
            Ok(p) if self.exited.is_none() => p.child().id(),
            _ => {
                self.closed.store(true, Ordering::SeqCst);
                return;
            }
        };
        let (pty, closed, program) = (self.pty.clone(), self.closed.clone(), self.program);
        ENDING.fetch_add(1, Ordering::SeqCst);
        // On a thread: the program may take its few seconds, the window goes on.
        // The reading thread goes on meanwhile: a program that prints as it ends
        // would wait for ever on a pty nobody reads (and `Pty`'s own drop waits
        // for the program before it closes the pty).
        let started = std::thread::Builder::new().name("pty-end".into()).spawn(move || {
            if !end(pid, program) {
                // Not even killed (stuck in the kernel): dropping the pty would wait for it.
                std::mem::forget(pty);
            }
            closed.store(true, Ordering::SeqCst);
            ENDING.fetch_sub(1, Ordering::SeqCst);
        });
        if started.is_err() {
            studio_sys::process::signal_group(pid, studio_sys::process::KILL);
            self.closed.store(true, Ordering::SeqCst);
            ENDING.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// Letting go of the ConPTY ends what runs in it.
    #[cfg(windows)]
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
        self.closed.store(true, Ordering::SeqCst);
    }
}

/// End the program `pid` we started: a hang-up to its process group, [`GRACE`]
/// to leave, then a kill. False when it is still there after that.
#[cfg(unix)]
fn end(pid: u32, program: bool) -> bool {
    use studio_sys::process::{HANG_UP, KILL, child_ended, signal_group};
    let ended = |limit: Duration| {
        let t = Instant::now();
        while !child_ended(pid) {
            if t.elapsed() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    };
    signal_group(pid, HANG_UP);
    let left = ended(GRACE);
    if left && program {
        // It left by itself: a moment for its children, which were hung up too.
        std::thread::sleep(Duration::from_millis(300));
    }
    if !left || program {
        signal_group(pid, KILL);
    }
    left || ended(Duration::from_secs(2))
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
        Self::spawn(shell, program, cwd, cols, rows, &[], false, wake)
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
        Self::spawn(Some(tty::Shell::new(program.to_string(), args)), Some(program.to_string()), cwd, cols, rows, &env, true, wake)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn(shell: Option<tty::Shell>, program: Option<String>, cwd: &Path, cols: usize, rows: usize, extra: &[(&str, &str)], is_program: bool, wake: impl Fn() + Send + 'static) -> Result<Session, String> {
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
        // Whether the terminal has left line mode once: the program is up.
        let up = Arc::new(AtomicBool::new(false));
        let is_up = up.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                // The pty is non-blocking: read what is there, else wait a little.
                let r = match reader.lock() {
                    Ok(mut p) => {
                        let r = p.reader().read(&mut buf);
                        if r.is_ok() && !is_up.load(Ordering::Relaxed) && !line_mode(&p) {
                            is_up.store(true, Ordering::SeqCst);
                        }
                        r
                    }
                    Err(_) => return,
                };
                match r {
                    // The end (macOS). The program itself is known to have
                    // ended a moment later: the window looks again.
                    Ok(0) => {
                        for pause in [0, 100, 1000] {
                            std::thread::sleep(Duration::from_millis(pause));
                            wake();
                        }
                        return;
                    }
                    Ok(n) => {
                        // Nobody to show it to (the session was dropped): read on
                        // all the same until the program has ended.
                        if tx.send(buf[..n].to_vec()).is_ok() {
                            wake();
                        }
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
        let (input, todo) = mpsc::channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicBool::new(false));
        let cancelled = Arc::new(AtomicUsize::new(0));
        let writer = Writer { pty: pty.clone(), stop: dropped.clone(), waiting: waiting.clone(), cancelled: cancelled.clone(), up };
        std::thread::spawn(move || writer.run(&todo));
        #[cfg(windows)]
        let _ = is_program;
        Ok(Session {
            pty,
            output: rx,
            input,
            waiting,
            cancelled,
            #[cfg(unix)]
            program: is_program,
            shell: program.unwrap_or_else(|| "shell".into()),
            cwd: cwd.to_path_buf(),
            exited: None,
            dropped,
            closed,
        })
    }

    /// What the shell printed since the last call.
    pub fn read(&mut self) -> Vec<u8> {
        let mut out = vec![];
        while let Ok(b) = self.output.try_recv() {
            out.extend(b);
        }
        out
    }

    /// Keys, paste, the terminal's answers. Returns at once: what the program
    /// does not take yet waits in order. An error: the program is gone, or it
    /// has not read [`INPUT_LIMIT`] of input (nothing of `bytes` is sent then).
    /// A ^C does not wait: see [`Session::signal_key`].
    pub fn write(&self, bytes: &[u8]) -> Result<(), String> {
        let bytes = self.signal_key(bytes)?;
        if bytes.is_empty() {
            return Ok(());
        }
        if self.waiting.load(Ordering::SeqCst) + bytes.len() > INPUT_LIMIT {
            return Err(format!("{} is not reading its input", self.shell));
        }
        self.waiting.fetch_add(bytes.len(), Ordering::SeqCst);
        self.queue(What::Bytes(bytes.to_vec())).map_err(|_| "the terminal is gone".to_string())
    }

    /// What is written next waits `pause` after everything before it went out.
    pub fn pause(&self, pause: Duration) {
        let _ = self.queue(What::Pause(pause));
    }

    fn queue(&self, what: What) -> Result<(), mpsc::SendError<Input>> {
        self.input.send(Input { after: self.cancelled.load(Ordering::SeqCst), what })
    }

    /// ^C, ^\ or ^Z in `bytes`, while the terminal turns them into signals (not
    /// for a full-screen program, which reads them as keys): it takes effect now,
    /// before what waits, and cancels that, as the system does with the input
    /// it holds itself. Returns what comes after it, to be written.
    #[cfg(unix)]
    fn signal_key<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], String> {
        use studio_sys::process::{drop_terminal_input, terminal_signal, terminal_signal_keys};
        if !bytes.iter().any(|b| *b < b' ') {
            return Ok(bytes);
        }
        let mut p = self.pty.lock().map_err(|_| "the terminal is gone")?;
        let keys = terminal_signal_keys(p.file());
        let Some((i, signal)) = bytes.iter().enumerate().rev().find_map(|(i, b)| keys.iter().find(|(k, _)| k == b).map(|(_, s)| (i, *s))) else {
            return Ok(bytes);
        };
        self.cancelled.fetch_add(1, Ordering::SeqCst);
        drop_terminal_input(p.file());
        // The key itself, so that the terminal shows it (^C) as usual; when it
        // cannot be taken, the signal it stands for.
        if !matches!(p.writer().write(&bytes[i..=i]), Ok(1)) {
            terminal_signal(p.file(), signal);
        }
        Ok(&bytes[i + 1..])
    }

    #[cfg(windows)]
    fn signal_key<'a>(&self, bytes: &'a [u8]) -> Result<&'a [u8], String> {
        Ok(bytes)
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

/// The writing thread's side of a [`Session`].
struct Writer {
    pty: Arc<Mutex<Pty>>,
    stop: Arc<AtomicBool>,
    waiting: Arc<AtomicUsize>,
    cancelled: Arc<AtomicUsize>,
    up: Arc<AtomicBool>,
}

impl Writer {
    /// Writes what `todo` holds, in order, until the session or the program is gone.
    fn run(&self, todo: &Receiver<Input>) {
        for Input { after, what } in todo {
            let cancelled = || self.cancelled.load(Ordering::SeqCst) != after;
            match what {
                What::Pause(d) if !cancelled() => std::thread::sleep(d),
                What::Pause(_) => {}
                What::Bytes(b) => {
                    let Some(written) = self.write(&b, &cancelled) else { return };
                    self.waiting.fetch_sub(b.len() - written, Ordering::SeqCst);
                }
            }
        }
    }

    /// Writes `bytes` as the program takes them; fewer when `cancelled`. Returns
    /// how many; None: the session or the program is gone.
    fn write(&self, bytes: &[u8], cancelled: &dyn Fn() -> bool) -> Option<usize> {
        // A line too long for line mode: a program that still starts (Claude Code)
        // sets the terminal to raw in a moment, and then takes all of it. Once it
        // has been up, line mode is what it (or a shell's command) wants.
        if bytes.split(|b| matches!(b, b'\r' | b'\n')).any(|line| line.len() > LINE_MODE_MAX) {
            let t = Instant::now();
            while !self.up.load(Ordering::SeqCst) && t.elapsed() < STARTING && !cancelled() && !self.stop.load(Ordering::SeqCst) && self.pty.lock().is_ok_and(|p| line_mode(&p)) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        const SHORT: Duration = Duration::from_millis(3);
        let mut wait = SHORT;
        let mut written = 0;
        while written < bytes.len() {
            if self.stop.load(Ordering::SeqCst) {
                return None;
            }
            // The pty is non-blocking and holds little (1 KB on macOS). Full:
            // let go of it, so the reading thread can empty the other direction
            // (the program may itself be waiting for that), and try again.
            let r = {
                let mut p = self.pty.lock().ok()?;
                // Looked at with the pty locked: nothing goes out after the ^C.
                if cancelled() {
                    return Some(written);
                }
                p.writer().write(&bytes[written..])
            };
            match r {
                Ok(n) if n > 0 => {
                    written += n;
                    self.waiting.fetch_sub(n, Ordering::SeqCst);
                    wait = SHORT;
                }
                Err(e) if e.kind() != ErrorKind::WouldBlock && e.kind() != ErrorKind::Interrupted => return None,
                _ => {
                    // Less and less often while the program reads nothing.
                    std::thread::sleep(wait);
                    wait = (wait * 2).min(Duration::from_millis(50));
                }
            }
        }
        Some(written)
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

#[cfg(all(test, unix))]
mod session_tests {
    use super::Session;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kernway-pty-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < limit {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        done()
    }

    /// `sh -c script` in a pty (as Claude Code is started), once it printed "ready".
    fn program(script: &str, dir: &Path) -> Session {
        let mut s = Session::start_program("/bin/sh", vec!["-c".into(), script.into()], dir, 100, 30, &[], || {}).unwrap();
        let mut seen = vec![];
        assert!(until(Duration::from_secs(30), || {
            seen.extend(s.read());
            String::from_utf8_lossy(&seen).contains("ready")
        }));
        s
    }

    /// Purpose: the window hears that a program has ended ("[Claude Code
    /// ended…]" came only when the mouse moved). Input: a program that prints
    /// and ends; what the reader wakes looks whether it has ended, as a
    /// repaint does. Expected: one of the wakes finds it ended.
    #[test]
    fn the_end_of_a_program_wakes_the_window() {
        let (tx, woken) = std::sync::mpsc::channel();
        let mut s = Session::start_program("/bin/sh", vec!["-c".into(), "echo ready; sleep 0.3".into()], &std::env::temp_dir(), 80, 24, &[], move || {
            let _ = tx.send(());
        })
        .unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        let mut ended = false;
        while !ended && woken.recv_timeout(until.saturating_duration_since(Instant::now())).is_ok() {
            s.read();
            ended = s.exited().is_some();
        }
        assert!(ended, "no wake after the end");
    }

    fn numbers(file: &Path) -> Vec<i32> {
        std::fs::read_to_string(file).unwrap_or_default().split_whitespace().filter_map(|w| w.parse().ok()).collect()
    }

    fn alive(pid: i32) -> bool {
        let state = studio_sys::process::command("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
        let state = String::from_utf8_lossy(&state.stdout).trim().to_string();
        !state.is_empty() && !state.starts_with('Z')
    }

    /// Ends what a failed test would leave behind.
    struct Ends(Vec<i32>);
    impl Drop for Ends {
        fn drop(&mut self) {
            for p in &self.0 {
                let _ = studio_sys::process::command("kill").args(["-9", &p.to_string()]).output();
            }
        }
    }

    /// Purpose: a long message reaches a program that reads slowly (the pty's
    /// own buffer holds about 1 KB): it was cut there, "os error 35".
    /// Input: 40 KB of Vietnamese text as one paste, then Enter, to a program
    /// reading 512 bytes at a time. Expected: every byte, in order, Enter
    /// last; the writes return at once (they are made on the UI thread).
    #[test]
    fn a_long_paste_reaches_a_slow_reader_whole() {
        let dir = folder("paste");
        let mut s = program("stty raw -echo; echo ready; while :; do dd bs=512 count=1 2>/dev/null >> got; sleep 0.005; done", &dir);
        let mut text = String::from("\x1b[200~");
        for i in 0.. {
            text.push_str(&format!("dòng {i}: tiếng Việt có dấu, đường dẫn ở giữa\n"));
            if text.len() > 40_000 {
                break;
            }
        }
        text.push_str("\x1b[201~");
        let t = Instant::now();
        let first = s.write(text.as_bytes());
        let enter = s.write(b"\r");
        let took = t.elapsed();
        text.push('\r');
        let got = || std::fs::read(dir.join("got")).unwrap_or_default();
        // Generous: a busy machine starts the reader's 80 `dd`s slowly.
        until(Duration::from_secs(90), || {
            s.read();
            got().len() >= text.len()
        });
        let g = got();
        assert!(g == text.as_bytes(), "{} of {} bytes arrived; writes said {first:?}, {enter:?}", g.len(), text.len());
        assert!(took < Duration::from_millis(500), "the writes took {took:?}");
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: a long message sent while the program still starts is not lost
    /// (until it sets the terminal to raw, a line holds 1 KB and the rest is
    /// dropped). Input: 20 KB for a program that needs a second to be ready.
    /// Expected: all of it.
    #[test]
    fn a_paste_waits_for_a_program_that_still_starts() {
        let dir = folder("early");
        let mut s = program("echo ready; sleep 1; stty raw -echo; while :; do dd bs=512 count=1 2>/dev/null >> got; done", &dir);
        let text = "có dấu ".repeat(2_000);
        s.write(text.as_bytes()).unwrap();
        let got = || std::fs::read(dir.join("got")).unwrap_or_default();
        until(Duration::from_secs(60), || {
            s.read();
            got().len() >= text.len()
        });
        assert!(got() == text.as_bytes(), "{} of {} bytes arrived", got().len(), text.len());
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: only what line mode would drop waits. Input: 5 KB in short lines
    /// for a program that reads lines (`cat`). Expected: all there at once.
    #[test]
    fn short_lines_for_a_program_in_line_mode_do_not_wait() {
        let dir = folder("lines");
        let mut s = program("stty -echo; echo ready; exec cat > got", &dir);
        let text = "một dòng ngắn cho cat\n".repeat(200);
        s.write(text.as_bytes()).unwrap();
        let got = || std::fs::read(dir.join("got")).unwrap_or_default();
        until(Duration::from_secs(10), || {
            s.read();
            got().len() >= text.len()
        });
        assert!(got() == text.as_bytes(), "{} of {} bytes arrived", got().len(), text.len());
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// How long until the program has ended after `keys`, `limit` at most.
    fn ends_on(s: &mut Session, keys: &[u8], limit: Duration) -> Option<Duration> {
        let t = Instant::now();
        s.write(keys).unwrap();
        until(limit, || {
            s.read();
            s.exited().is_some()
        })
        .then(|| t.elapsed())
    }

    /// Purpose: Ctrl-C ends a program in line mode at once, whatever was typed
    /// before it (a long line made it wait 15 s). Input: a line of 2000 bytes,
    /// then ^C, to a program that reads nothing. Expected: it ends, long
    /// before those 15 s.
    #[test]
    fn ctrl_c_after_a_long_line_does_not_wait() {
        let dir = folder("long-line");
        let mut s = program("echo ready; exec sleep 100", &dir);
        s.write(&[b'x'; 2000]).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let took = ends_on(&mut s, b"\x03", Duration::from_secs(25));
        assert!(took.is_some_and(|t| t < Duration::from_secs(8)), "ended after {took:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: ^C, ^\ and ^Z reach the program though the system's own input
    /// buffer is full of what it does not read. Input: 40 KB of short lines,
    /// then the key, to such a program. Expected: each reaches it (it ends on them).
    #[test]
    fn signal_keys_pass_input_nobody_reads() {
        let dir = folder("full");
        for key in [b"\x03", b"\x1c", b"\x1a"] {
            // ^Z leaves a program alone that no job-control shell started, and some
            // `sh` ignore ^\: this one ends on both.
            let mut s = program("trap 'exit 7' TSTP QUIT; echo ready; while :; do sleep 0.1; done", &dir);
            s.write("short line\n".repeat(4000).as_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(500));
            let took = ends_on(&mut s, key, Duration::from_secs(20));
            assert!(took.is_some(), "{key:?} did not reach it");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: Ctrl-C cancels a paste that still waits: its commands ran one
    /// after the other all the same. Input: bash runs a program; 400 lines
    /// `echo L<i>` pasted, then ^C, then one more command. Expected: that one
    /// runs, none of the pasted ones does.
    #[test]
    fn ctrl_c_cancels_a_waiting_paste() {
        let dir = folder("cancel");
        let mut s = Session::start(Some("/bin/bash".into()), &dir, 100, 30, || {}).unwrap();
        s.write(b"echo on > busy; sleep 60\r").unwrap();
        assert!(until(Duration::from_secs(30), || {
            s.read();
            dir.join("busy").exists()
        }));
        std::thread::sleep(Duration::from_millis(500));
        let paste: String = (0..400).map(|i| format!("echo L{i} >> ran\r")).collect();
        s.write(paste.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        s.write(b"\x03").unwrap();
        s.write(b"echo after > after\r").unwrap();
        let mut seen = vec![];
        let after = until(Duration::from_secs(30), || {
            seen.extend(s.read());
            dir.join("after").exists()
        });
        let ran = std::fs::read_to_string(dir.join("ran")).unwrap_or_default().lines().count();
        assert!(after && ran == 0, "{ran} pasted commands ran; the next one ran: {after}; {}", String::from_utf8_lossy(&seen));
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: for a program that takes the keys itself (raw mode: Claude Code,
    /// an editor) ^C is a key like the others and keeps its place. Input: 20 KB,
    /// ^C, one more letter, to a slow reader. Expected: all in that order.
    #[test]
    fn ctrl_c_keeps_its_place_in_raw_mode() {
        let dir = folder("raw");
        let mut s = program("stty raw -echo; echo ready; while :; do dd bs=512 count=1 2>/dev/null >> got; done", &dir);
        let text = "đủ cả ".repeat(2_000);
        for part in [text.as_bytes(), b"\x03", b"z"] {
            s.write(part).unwrap();
        }
        let all = [text.as_bytes(), b"\x03z"].concat();
        let got = || std::fs::read(dir.join("got")).unwrap_or_default();
        until(Duration::from_secs(90), || {
            s.read();
            got().len() >= all.len()
        });
        assert!(got() == all, "{} of {} bytes arrived", got().len(), all.len());
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: closing a session ends its program (a project switched away
    /// left its Claude Code running). Input: a program that ignores the
    /// hang-up, and a child of it that does too. Expected: letting go of the
    /// session returns at once; a few seconds later neither lives.
    #[test]
    fn a_program_that_ignores_the_hang_up_is_ended_with_its_children() {
        let dir = folder("stubborn");
        let s = program("trap '' HUP; sleep 300 & echo $$ $! > pids; echo ready; while :; do sleep 1; done", &dir);
        let pids = numbers(&dir.join("pids"));
        let _ends = Ends(pids.clone());
        assert!(pids.len() == 2 && pids.iter().all(|p| alive(*p)), "{pids:?}");
        let t = Instant::now();
        drop(s);
        assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
        until(Duration::from_secs(20), || !pids.iter().any(|p| alive(*p)));
        let left: Vec<_> = pids.iter().filter(|p| alive(**p)).collect();
        assert!(left.is_empty(), "of {pids:?} still running: {left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: a program gets its time to save, and what it prints while it
    /// ends does not hold it up. Input: one that on the hang-up prints 60 KB,
    /// works for a second, then writes a file. Expected: the file is there.
    #[test]
    fn a_program_that_saves_on_the_hang_up_gets_the_time() {
        let dir = folder("saves");
        let s = program("trap 'dd if=/dev/zero bs=1000 count=60 2>/dev/null | tr \"\\0\" x; sleep 1; echo yes > saved; exit 0' HUP; echo ready; while :; do sleep 0.1; done", &dir);
        drop(s);
        let saved = until(Duration::from_secs(20), || dir.join("saved").exists());
        assert!(saved, "it was ended before it saved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: closing a terminal tab does what a terminal app does. Input: a
    /// login shell with a job of its own and one started with nohup.
    /// Expected: the shell and its job end, the nohup one goes on.
    #[test]
    fn closing_a_terminal_tab_keeps_a_nohup_job() {
        let dir = folder("tab");
        let mut s = Session::start(Some("/bin/bash".into()), &dir, 100, 30, || {}).unwrap();
        s.write(b"set +H\rsleep 300 & a=$!; nohup sleep 300 >/dev/null 2>&1 & echo $$ $a $! > pids\r").unwrap();
        let file = dir.join("pids");
        let mut seen = vec![];
        let up = until(Duration::from_secs(20), || {
            seen.extend(s.read());
            numbers(&file).len() == 3
        });
        assert!(up, "{}", String::from_utf8_lossy(&seen));
        let p = numbers(&file);
        let _ends = Ends(p.clone());
        // Its pid is known before `nohup` itself has run and shut the hang-up out.
        let command = |pid: i32| String::from_utf8_lossy(&studio_sys::process::command("ps").args(["-o", "command=", "-p", &pid.to_string()]).output().unwrap().stdout).trim().to_string();
        assert!(until(Duration::from_secs(20), || command(p[2]) == "sleep 300"), "nohup did not start: {}", command(p[2]));
        drop(s);
        until(Duration::from_secs(20), || !alive(p[0]) && !alive(p[1]));
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!([alive(p[0]), alive(p[1]), alive(p[2])], [false, false, true], "shell, its job, the nohup job");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
