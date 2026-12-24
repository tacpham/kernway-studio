//! Operating-system helpers shared by kernway studio's crates: running a
//! command through the platform shell and stopping it with every process it
//! started, finding programs on the PATH (and on the login shell's PATH, as
//! a terminal would), and kernway's configuration folder.
//!
//! A leaf crate: it depends on nothing of kernway, so the debugger protocol,
//! the simulators and the app can all use it without depending on each other.

/// Processes: the platform shell, killing a process tree.
pub mod process {
    use std::process::{Child, Command};

    /// A command for `program` — the only way kernway starts a process
    /// (`std::process::Command::new` is refused by clippy.toml).
    ///
    /// kernway is a GUI program: on Windows every console program it starts
    /// (git, a language server, a debug adapter…) would otherwise get a
    /// console window of its own. Opening a project ran ~10 of them, a burst
    /// of windows flashing up, which endpoint protection (SentinelOne) killed
    /// as malware. `CREATE_NO_WINDOW` starts them without one; their output
    /// still comes through pipes. A GUI program (explorer, a browser) is not
    /// affected by the flag.
    pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
        #[allow(clippy::disallowed_methods)]
        let mut c = Command::new(program);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            c.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(not(windows))]
        let _ = &mut c;
        c
    }

    /// Build the platform shell invocation for a command line.
    #[cfg(unix)]
    pub fn shell_command(cmd: &str) -> Command {
        use std::os::unix::process::CommandExt;
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let mut c = command(shell);
        // Own process group, so Stop can kill mvn *and* the JVM it forked.
        c.arg("-lc").arg(cmd).process_group(0);
        c
    }

    /// Build the platform shell invocation for a command line.
    #[cfg(windows)]
    pub fn shell_command(cmd: &str) -> Command {
        use std::os::windows::process::CommandExt;
        // `raw_arg` keeps cmd.exe quoting intact; `command` opens no console window.
        let mut c = command("cmd");
        c.arg("/C").raw_arg(cmd);
        c
    }

    /// Terminate the task and every process it started.
    pub fn kill_tree(child: &mut Child) {
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            // Negative pid = the whole process group created in `shell_command`.
            // SIGTERM first so servers can shut down cleanly, then SIGKILL.
            unsafe {
                kill(-(child.id() as i32), 15);
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
            unsafe {
                kill(-(child.id() as i32), 9);
            }
        }
        #[cfg(windows)]
        {
            let _ = command("taskkill")
                .args(["/T", "/F", "/PID", &child.id().to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    /// Hang-up, as sent when a terminal closes.
    #[cfg(unix)]
    pub const HANG_UP: i32 = 1;
    #[cfg(unix)]
    pub const KILL: i32 = 9;

    /// Send `signal` to the process group `leader` leads. The caller must have
    /// started `leader` and not yet reaped it: until then its number cannot
    /// belong to another process.
    #[cfg(unix)]
    pub fn signal_group(leader: u32, signal: i32) {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        // 0 and 1 would mean our own group and every process.
        if leader > 1 {
            unsafe {
                kill(-(leader as i32), signal);
            }
        }
    }

    /// Whether our child `pid` has ended, leaving it to be reaped by its owner
    /// (its number stays taken, so [`signal_group`] is still safe). `true` also
    /// when it is no child of ours any more.
    #[cfg(unix)]
    pub fn child_ended(pid: u32) -> bool {
        unsafe extern "C" {
            fn waitid(idtype: i32, id: u32, info: *mut u64, options: i32) -> i32;
        }
        const P_PID: i32 = 1;
        const WNOHANG: i32 = 1;
        const WEXITED: i32 = 4;
        const WNOWAIT: i32 = if cfg!(target_os = "linux") { 0x0100_0000 } else { 0x20 };
        // siginfo_t (at most 128 bytes): it starts with si_signo, which stays 0
        // while the child runs.
        let mut info = [0u64; 32];
        let r = unsafe { waitid(P_PID, pid, info.as_mut_ptr(), WEXITED | WNOHANG | WNOWAIT) };
        r != 0 || unsafe { *info.as_ptr().cast::<i32>() } != 0
    }

    /// The local flags and the control characters of the terminal behind `tty`
    /// (either end of a pty), as `tcgetattr` gives them.
    #[cfg(unix)]
    fn terminal_modes(tty: &std::fs::File) -> Option<(u64, [u8; 11])> {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn tcgetattr(fd: i32, termios: *mut u64) -> i32;
        }
        // struct termios (under 128 bytes) starts with the input, output, control
        // and local flags: 64 bits each on macOS, 32 on Linux, where a byte (the
        // line discipline) comes before the characters.
        let mut t = [0u64; 32];
        if unsafe { tcgetattr(tty.as_raw_fd(), t.as_mut_ptr()) } != 0 {
            return None;
        }
        let raw: Vec<u8> = t.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let (local, chars) = if cfg!(target_os = "macos") { (t[3], 32) } else { (u32::from_ne_bytes(raw[12..16].try_into().ok()?).into(), 17) };
        Some((local, raw[chars..chars + 11].try_into().ok()?))
    }

    /// Whether that terminal collects whole lines (`ICANON`) instead of handing
    /// over each key.
    #[cfg(unix)]
    pub fn terminal_in_line_mode(tty: &std::fs::File) -> bool {
        let icanon = if cfg!(target_os = "macos") { 0x100 } else { 2 };
        terminal_modes(tty).is_some_and(|(local, _)| local & icanon != 0)
    }

    /// The keys that terminal turns into a signal for the program in front, with
    /// the signal (^C, ^\, ^Z unless `stty` says otherwise); none when the
    /// program reads them as keys (`ISIG` off: raw mode).
    #[cfg(unix)]
    pub fn terminal_signal_keys(tty: &std::fs::File) -> Vec<(u8, i32)> {
        let mac = cfg!(target_os = "macos");
        let (isig, off) = if mac { (0x80, 0xff) } else { (1, 0) };
        // Where VINTR, VQUIT, VSUSP are, and SIGINT, SIGQUIT, SIGTSTP.
        let at = if mac { [(8, 2), (9, 3), (10, 18)] } else { [(0, 2), (1, 3), (10, 20)] };
        match terminal_modes(tty) {
            Some((local, chars)) if local & isig != 0 => at.iter().map(|(i, signal)| (chars[*i], *signal)).filter(|(key, _)| *key != off).collect(),
            _ => vec![],
        }
    }

    #[cfg(unix)]
    unsafe extern "C" {
        fn tcflush(fd: i32, queue: i32) -> i32;
        fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
    }

    /// Drop what was written to a pty (`master`) and its program has not read.
    #[cfg(target_os = "macos")]
    pub fn drop_terminal_input(master: &std::fs::File) {
        use std::os::fd::AsRawFd;
        const TCIFLUSH: i32 = 1;
        unsafe {
            tcflush(master.as_raw_fd(), TCIFLUSH);
        }
    }

    /// Drop what was written to a pty (`master`) and its program has not read:
    /// on Linux only the program's end can (`TIOCGPTPEER` opens it).
    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn drop_terminal_input(master: &std::fs::File) {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        const TIOCGPTPEER: std::ffi::c_ulong = 0x5441;
        const RDWR_NOCTTY_CLOEXEC: i32 = 0o2 | 0o400 | 0o2000000;
        const TCIFLUSH: i32 = 0;
        unsafe {
            let fd = ioctl(master.as_raw_fd(), TIOCGPTPEER, RDWR_NOCTTY_CLOEXEC);
            if fd >= 0 {
                let peer = OwnedFd::from_raw_fd(fd);
                tcflush(peer.as_raw_fd(), TCIFLUSH);
            }
        }
    }

    /// Send `signal` to the program in front of a pty (`master`), as its key would.
    #[cfg(unix)]
    pub fn terminal_signal(master: &std::fs::File, signal: i32) {
        use std::os::fd::AsRawFd;
        const TIOCSIG: std::ffi::c_ulong = if cfg!(target_os = "macos") { 0x2000_745f } else { 0x4004_5436 };
        unsafe {
            ioctl(master.as_raw_fd(), TIOCSIG, signal);
        }
    }

    /// [`kill_tree`] for several tasks at once: SIGTERM to every one, one
    /// grace period for them all, then SIGKILL — not 300 ms each in turn.
    pub fn kill_trees<'a>(children: impl IntoIterator<Item = &'a mut Child>) {
        let mut all: Vec<&'a mut Child> = children.into_iter().collect();
        if all.is_empty() {
            return;
        }
        #[cfg(unix)]
        {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            for c in &all {
                unsafe {
                    kill(-(c.id() as i32), 15);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
            for c in &all {
                unsafe {
                    kill(-(c.id() as i32), 9);
                }
            }
        }
        #[cfg(windows)]
        for c in &all {
            let _ = command("taskkill")
                .args(["/T", "/F", "/PID", &c.id().to_string()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
        for c in &mut all {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Where things are: kernway's configuration folder, programs on the PATH.
pub mod paths {
    use std::path::PathBuf;
    use std::process::Stdio;

    /// `<OS config dir>/kernway`: `~/Library/Application Support` on macOS,
    /// `%APPDATA%` on Windows, `$XDG_CONFIG_HOME` or `~/.config` elsewhere.
    pub fn config_dir() -> Option<PathBuf> {
        let base = if cfg!(target_os = "macos") {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
        } else if cfg!(windows) {
            std::env::var_os("APPDATA").map(PathBuf::from)
        } else {
            std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        }?;
        Some(base.join("kernway"))
    }

    /// Locate an executable: explicit env override first, then PATH.
    pub fn which(names: &[&str], env_override: &str) -> Option<PathBuf> {
        if let Ok(p) = std::env::var(env_override)
            && !p.is_empty()
        {
            return Some(PathBuf::from(p));
        }
        let path = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path) {
            for n in names {
                let candidates = if cfg!(windows) { vec![format!("{n}.exe"), format!("{n}.cmd"), n.to_string()] } else { vec![n.to_string()] };
                for c in candidates {
                    let p = dir.join(&c);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
        None
    }

    /// A command as the user's terminal would find it: PATH, then the login
    /// shell's PATH (a GUI app on macOS starts with a short one) — the PATH a
    /// `buildCommand` runs with.
    pub fn find_tool(name: &str) -> Option<PathBuf> {
        which(&[name], "").or_else(|| {
            let names = if cfg!(windows) { vec![format!("{name}.exe"), format!("{name}.cmd")] } else { vec![name.to_string()] };
            login_path().iter().flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file())
        })
    }

    /// The PATH of the user's login shell (`$SHELL -lc`), read once: what a
    /// terminal would find (pyenv, nvm, Python.framework, sdkman…).
    pub fn login_path() -> &'static [PathBuf] {
        static PATH: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
        PATH.get_or_init(|| {
            if cfg!(windows) {
                return vec![];
            }
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let out = crate::process::command(shell).args(["-lc", "printf %s \"$PATH\""]).stdin(Stdio::null()).stderr(Stdio::null()).output();
                let _ = tx.send(out);
            });
            match rx.recv_timeout(std::time::Duration::from_secs(4)) {
                Ok(Ok(o)) => std::env::split_paths(&String::from_utf8_lossy(&o.stdout).to_string()).collect(),
                _ => vec![],
            }
        })
    }
}
