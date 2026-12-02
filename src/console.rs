//! Run console: launches shell tasks (`mvn spring-boot:run`, `standalone.sh`,
//! `gradle bootRun`…) and captures their output for the Run panel.
//!
//! ## How it works
//! A task is run through the user's login shell (`$SHELL -lc` on Unix so PATH,
//! JAVA_HOME, sdkman etc. are set up as in a terminal; `cmd /C` on Windows).
//! One reader thread per pipe (stdout, stderr) appends lines to a shared
//! [`ConsoleBuf`] behind a mutex and calls `notify` (an egui repaint request),
//! so the UI thread never blocks on process I/O.
//!
//! ## Auto-attach
//! A JVM started with `-agentlib:jdwp=…,server=y` prints
//! `Listening for transport dt_socket at address: N`. [`ConsoleBuf::push`]
//! spots that banner and records the port; the UI then attaches the Java
//! debugger to it automatically.
//!
//! ## Stopping
//! Build tools fork the real server (mvn → java), so killing the shell alone
//! would leave an orphaned JVM holding the port. The task is therefore started
//! in its own process group (Unix) and [`kill_tree`] signals the whole group
//! (or uses `taskkill /T` on Windows).

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};

/// Ring-buffer size of the console; oldest lines are dropped beyond this.
pub const MAX_LINES: usize = 50_000;

// ---- Output buffer ----

/// Where a console line came from (decides its colour).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Out,
    Err,
    /// Messages from kernway itself (the echoed command, exit status…).
    Info,
}

/// Captured output of the running task, shared between reader threads and the UI.
#[derive(Default)]
pub struct ConsoleBuf {
    pub lines: std::collections::VecDeque<(Stream, String)>,
    /// When each line of `lines` arrived (epoch ms), for lines without their own timestamp.
    pub arrived: std::collections::VecDeque<i64>,
    /// Port announced by a JVM started with -agentlib:jdwp (consumed by the UI).
    pub jdwp_port: Option<u16>,
    /// Reserved for an exit-status message once the task ends (currently unused).
    pub finished: Option<String>,
    /// Lines ever pushed (not reduced by trimming or clearing) — lets automation
    /// wait for *new* output, and `total - lines.len()` numbers `lines[0]` so
    /// views can cache by absolute line number.
    pub total: u64,
    /// The file this run's lines are also written to (`logs/runs/…`, see
    /// src/modules/run/runs.rs), so they are still there after the console
    /// is cleared or kernway is closed.
    pub record: Option<std::io::BufWriter<std::fs::File>>,
    /// Bytes written to `record` (it stops at [`RECORD_MAX`]).
    pub record_bytes: u64,
    /// The services its lines came from (`order-service | …`: Docker
    /// Compose, a debug session), in the order they first spoke.
    pub services: Vec<String>,
}

/// Largest file one run's output is written to.
pub const RECORD_MAX: u64 = 50 << 20;

impl ConsoleBuf {
    pub fn clear(&mut self) {
        self.lines.clear();
        self.arrived.clear();
        self.services.clear();
    }

    /// Append a line, detecting the JDWP banner and trimming to [`MAX_LINES`].
    pub fn push(&mut self, s: Stream, line: String) {
        if let Some(p) = parse_jdwp_banner(&line) {
            self.jdwp_port = Some(p);
        }
        let now = crate::logfmt::now_ms();
        let l = crate::logfmt::parse(&line);
        if let Some(svc) = l.service
            && !self.services.iter().any(|s| s == svc)
        {
            self.services.push(svc.to_string());
        }
        if let Some(w) = self.record.as_mut() {
            use std::io::Write;
            // A line with no time of its own gets the time it came, so the
            // file read again later shows when it happened (stack frames and
            // indented lines stay as they are: they belong to the line above).
            // After a service's prefix (`order-service | `), so the prefix
            // still leads the line and the file read again keeps the service.
            let at = if l.service.is_some() { line.find(" | ").map(|i| i + 3).unwrap_or(0) } else { 0 };
            let (head, rest) = line.split_at(at.min(line.len()));
            let stamp = if l.time.is_none() && l.epoch_ms.is_none() && matches!(l.kind, crate::logfmt::Kind::Plain | crate::logfmt::Kind::Kernway) && !rest.starts_with(char::is_whitespace) && !rest.is_empty() {
                format!("{} ", crate::logfmt::fmt_local(now, true))
            } else {
                String::new()
            };
            let n = (stamp.len() + line.len()) as u64 + 1;
            if self.record_bytes + n <= RECORD_MAX {
                let _ = writeln!(w, "{head}{stamp}{rest}");
            } else if self.record_bytes <= RECORD_MAX {
                let _ = writeln!(w, "[kernway] the rest of this run's output is not written: the file reached {} MB", RECORD_MAX >> 20);
            }
            self.record_bytes += n;
        }
        self.lines.push_back((s, line));
        self.arrived.push_back(now);
        self.total += 1;
        while self.lines.len() > MAX_LINES {
            self.lines.pop_front();
            self.arrived.pop_front();
        }
    }
}

/// Port number from a JVM's `Listening for transport dt_socket at address: N`
/// line (also accepts `*:N` / `host:N` addresses and trailing text).
pub fn parse_jdwp_banner(line: &str) -> Option<u16> {
    let i = line.find("Listening for transport dt_socket at address:")?;
    let rest = line[i..].rsplit(':').next()?.trim();
    rest.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok()
}

// ---- Spawning and stopping tasks ----

/// A running task.
pub struct Task {
    pub child: Child,
    pub command: String,
}

/// Start `cmd` in `cwd` and stream its output into `buf`, calling `notify`
/// after every line.
pub fn spawn(cmd: &str, cwd: &Path, buf: Arc<Mutex<ConsoleBuf>>, notify: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<Task> {
    let mut command = shell_command(cmd);
    command.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;
    buf.lock().unwrap().push(Stream::Info, format!("$ {cmd}"));
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    for (pipe, kind) in [(Box::new(out) as Box<dyn std::io::Read + Send>, Stream::Out), (Box::new(err), Stream::Err)] {
        let buf = buf.clone();
        let notify = notify.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(pipe);
            let mut line = Vec::new();
            loop {
                line.clear();
                match r.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let s = String::from_utf8_lossy(&line).trim_end().to_string();
                        buf.lock().unwrap().push(kind, strip_ansi(&s));
                        notify();
                    }
                }
            }
        });
    }
    Ok(Task { child, command: cmd.to_string() })
}

// The platform shell and killing a process tree are OS helpers shared with
// the debug adapters and agents: they live in `studio-sys`.
pub use studio_sys::process::{kill_tree, shell_command};

/// Remove ANSI CSI escape sequences (colours from Maven/Spring Boot logs).
fn strip_ansi(s: &str) -> String {
    if !s.contains('\x1b') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\x1b' && it.peek() == Some(&'[') {
            it.next();
            for d in it.by_ref() {
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

// ---- Presets ----

/// Ready-made commands for common Java server setups, each with the JDWP
/// port it opens.
pub struct Preset {
    pub name: &'static str,
    pub command: &'static str,
    pub port: u16,
}

#[cfg(not(windows))]
pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Spring Boot (Maven)",
        command: "mvn spring-boot:run -Dspring-boot.run.jvmArguments=\"-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005\"",
        port: 5005,
    },
    Preset { name: "Spring Boot (Gradle)", command: "./gradlew bootRun --debug-jvm", port: 5005 },
    Preset {
        name: "Spring Boot (jar)",
        command: "java -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005 -jar target/*.jar",
        port: 5005,
    },
    Preset { name: "WildFly / JBoss EAP (standalone)", command: "$JBOSS_HOME/bin/standalone.sh --debug '*:8787'", port: 8787 },
    Preset {
        name: "WildFly: build + deploy WAR",
        command: "mvn -q package -DskipTests && cp target/*.war $JBOSS_HOME/standalone/deployments/",
        port: 8787,
    },
    Preset { name: "Tomcat (jpda)", command: "JPDA_ADDRESS='*:8000' $CATALINA_HOME/bin/catalina.sh jpda run", port: 8000 },
];

#[cfg(windows)]
pub const PRESETS: &[Preset] = &[
    Preset {
        name: "Spring Boot (Maven)",
        command: "mvn spring-boot:run \"-Dspring-boot.run.jvmArguments=-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005\"",
        port: 5005,
    },
    Preset { name: "Spring Boot (Gradle)", command: "gradlew.bat bootRun --debug-jvm", port: 5005 },
    Preset {
        name: "Spring Boot (jar)",
        command: "for %f in (target\\*.jar) do java -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005 -jar %f",
        port: 5005,
    },
    Preset { name: "WildFly / JBoss EAP (standalone)", command: "%JBOSS_HOME%\\bin\\standalone.bat --debug *:8787", port: 8787 },
    Preset {
        name: "WildFly: build + deploy WAR",
        command: "mvn -q package -DskipTests && copy /Y target\\*.war %JBOSS_HOME%\\standalone\\deployments\\",
        port: 8787,
    },
    Preset { name: "Tomcat (jpda)", command: "set JPDA_ADDRESS=*:8000&& %CATALINA_HOME%\\bin\\catalina.bat jpda run", port: 8000 },
];

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn banner() {
        assert_eq!(parse_jdwp_banner("Listening for transport dt_socket at address: 5005"), Some(5005));
        assert_eq!(parse_jdwp_banner("[INFO] Listening for transport dt_socket at address: 8787 "), Some(8787));
        assert_eq!(parse_jdwp_banner("hello"), None);
        assert_eq!(strip_ansi("\x1b[1;32mOK\x1b[0m"), "OK");
    }

    #[cfg(unix)]
    #[test]
    fn stop_kills_grandchildren() {
        let buf = Arc::new(Mutex::new(ConsoleBuf::default()));
        let marker = format!("kernway-test-{}", std::process::id());
        // The shell forks a long-running grandchild (like mvn -> java).
        let cmd = format!("sh -c 'exec -a {marker} sleep 30' & wait");
        let mut t = spawn(&cmd, Path::new("."), buf, Arc::new(|| {})).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let alive = || studio_sys::process::command("pgrep").args(["-f", &marker]).output().unwrap().status.success();
        assert!(alive(), "grandchild should be running");
        kill_tree(&mut t.child);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!alive(), "grandchild must be killed with the task");
    }
}
