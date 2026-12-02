//! Where a simulated script's read-only commands really run: this machine,
//! a Remote Host of the project (SSH), or a running Docker container.
//!
//! Every command goes through the target's own shell, already expanded by the
//! simulator and quoted ([`quote`]), in the script's current folder with the
//! variables it exported. PowerShell reads run through `pwsh` the same way.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Where to run, as written in the launch configuration's `target`.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Local,
    /// A Remote Host of the project, by its name.
    Ssh(String),
    /// A running container, by name or id.
    Docker(String),
}

impl Place {
    /// `"local"`, `"ssh:web-1"`, `"docker:app"`.
    pub fn parse(s: &str) -> Result<Place, String> {
        let s = s.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("local") {
            return Ok(Place::Local);
        }
        match s.split_once(':') {
            Some(("ssh", h)) if !h.is_empty() => Ok(Place::Ssh(h.to_string())),
            Some(("docker", c)) if !c.is_empty() => Ok(Place::Docker(c.to_string())),
            _ => Err(format!("target \"{s}\": use local, ssh:<host> or docker:<container>")),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Place::Local => "local".into(),
            Place::Ssh(h) => format!("ssh {h}"),
            Place::Docker(c) => format!("docker {c}"),
        }
    }
}

/// What a command printed and its exit status.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Out {
    pub stdout: String,
    pub stderr: String,
    pub code: i32,
}

/// The project's Remote Hosts that can log in now, with their secrets (kept
/// in memory only), published by the ssh module (src/modules/ssh).
fn hosts() -> &'static Mutex<HashMap<String, studio_ssh::Target>> {
    static H: OnceLock<Mutex<HashMap<String, studio_ssh::Target>>> = OnceLock::new();
    H.get_or_init(Default::default)
}

/// Every Remote Host's name, including those still missing a password.
fn names() -> &'static Mutex<Vec<String>> {
    static N: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    N.get_or_init(Default::default)
}

pub fn register_host(name: &str, t: studio_ssh::Target) {
    hosts().lock().unwrap().insert(name.to_string(), t);
}

/// The ssh module publishes the open project's hosts: all their names, and
/// how to log in to those that can (replacing what was there).
pub fn set_hosts(all: Vec<String>, ready: Vec<(String, studio_ssh::Target)>) {
    *names().lock().unwrap() = all;
    *hosts().lock().unwrap() = ready.into_iter().collect();
}

/// The open project's Remote Hosts (their names).
pub fn remote_names() -> Vec<String> {
    names().lock().unwrap().clone()
}

/// Before a simulation on a Remote Host: `Err` when it cannot log in yet.
pub fn check_place(target: &str) -> Result<(), String> {
    match Place::parse(target) {
        Ok(Place::Ssh(h)) if !hosts().lock().unwrap().contains_key(&h) => Err(format!("Remote Host \"{h}\": connect once from the Remote Hosts window (to enter its password and accept its key)")),
        _ => Ok(()),
    }
}

pub fn host_names() -> Vec<String> {
    let mut v: Vec<String> = hosts().lock().unwrap().keys().cloned().collect();
    v.sort();
    v
}

/// Quote a word for a POSIX shell: `'it'\''s'`.
pub fn quote(s: &str) -> String {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./=:,+@%".contains(&b)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Standard base64 (to hand code to `pwsh` in one line).
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Standard base64 back to bytes (`None` if it is not base64).
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let b = s.trim().trim_end_matches('=').as_bytes();
    let mut out = Vec::with_capacity(b.len() * 3 / 4);
    for c in b.chunks(4) {
        let mut n = 0u32;
        for (i, x) in c.iter().enumerate() {
            n |= val(*x)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if c.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if c.len() > 3 {
            out.push(n as u8);
        }
        if c.len() == 1 {
            return None;
        }
    }
    Some(out)
}

/// Quote a string for PowerShell: `'it''s'`.
pub fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// A target, connected.
pub struct Runner {
    pub place: Place,
    ssh: Option<studio_ssh::Conn>,
    /// `pwsh` (or `powershell` on Windows hosts) for PowerShell reads.
    pub pwsh: String,
    pub timeout: Duration,
}

impl Runner {
    pub fn open(place: Place) -> Result<Runner, String> {
        let ssh = match &place {
            Place::Ssh(h) => {
                let t = hosts().lock().unwrap().get(h).cloned().ok_or_else(|| format!("no Remote Host named \"{h}\" in this project"))?;
                Some(studio_ssh::Conn::open_blocking(t, Duration::from_secs(20))?)
            }
            Place::Docker(c) => {
                let o = studio_sys::process::command(docker()).args(["inspect", "-f", "{{.State.Running}}", c]).output().map_err(|e| format!("docker: {e}"))?;
                if String::from_utf8_lossy(&o.stdout).trim() != "true" {
                    return Err(format!("the container \"{c}\" is not running"));
                }
                None
            }
            Place::Local => None,
        };
        Ok(Runner { place, ssh, pwsh: "pwsh".into(), timeout: Duration::from_secs(120) })
    }

    /// Run a POSIX shell command line (already quoted) in `cwd` with `env`.
    pub fn sh(&self, line: &str, cwd: &str, env: &[(String, String)], stdin: &str) -> Result<Out, String> {
        self.run("sh", line, cwd, env, stdin)
    }

    /// Run PowerShell code in `cwd` with `env`. The code goes to `pwsh
    /// -Command -` on stdin as **one line** (base64 → `Invoke-Expression`):
    /// read from stdin, pwsh drops a multi-line statement at the end of its
    /// input, and a line it is still waiting to complete would hang it.
    pub fn pwsh(&self, code: &str, cwd: &str, env: &[(String, String)]) -> Result<Out, String> {
        let envs: String = if self.is_local() { String::new() } else { env.iter().map(|(k, v)| format!("$env:{k}={}\n", ps_quote(v))).collect() };
        let full = format!("{envs}Set-Location -LiteralPath {}\n$ProgressPreference='SilentlyContinue'\n{code}\n", ps_quote(cwd));
        let line = format!("Invoke-Expression ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{}')))\n", base64(full.as_bytes()));
        match &self.place {
            Place::Local => {
                let mut c = studio_sys::process::command(&self.pwsh);
                c.args(["-NoProfile", "-NonInteractive", "-Command", "-"]);
                // No keypad / colour escape codes in what we read back.
                c.env("TERM", "dumb").env("NO_COLOR", "1");
                for (k, v) in env {
                    c.env(k, v);
                }
                local(c, line.as_bytes(), self.timeout)
            }
            _ => self.remote(&format!("TERM=dumb NO_COLOR=1 {} -NoProfile -NonInteractive -Command -", self.pwsh), line.as_bytes()),
        }
    }

    fn run(&self, shell: &str, line: &str, cwd: &str, env: &[(String, String)], stdin: &str) -> Result<Out, String> {
        match &self.place {
            Place::Local => {
                let mut c = studio_sys::process::command(shell);
                c.arg("-c").arg(line);
                if std::path::Path::new(cwd).is_dir() {
                    c.current_dir(cwd);
                }
                for (k, v) in env {
                    c.env(k, v);
                }
                local(c, stdin.as_bytes(), self.timeout)
            }
            Place::Ssh(_) | Place::Docker(_) => {
                let exports: String = env.iter().map(|(k, v)| format!("export {k}={}; ", quote(v))).collect();
                let script = format!("cd {} 2>/dev/null; {exports}{line}", quote(cwd));
                if let Place::Docker(c) = &self.place {
                    let mut cmd = studio_sys::process::command(docker());
                    cmd.args(["exec", "-i", c, shell, "-c", &script]);
                    return local(cmd, stdin.as_bytes(), self.timeout);
                }
                self.remote(&format!("{shell} -c {}", quote(&script)), stdin.as_bytes())
            }
        }
    }

    fn remote(&self, command: &str, input: &[u8]) -> Result<Out, String> {
        match &self.place {
            Place::Docker(c) => {
                // `sh -c 'pwsh …'` inside the container.
                let mut cmd = studio_sys::process::command(docker());
                cmd.args(["exec", "-i", c, "sh", "-c", command]);
                local(cmd, input, self.timeout)
            }
            _ => {
                let conn = self.ssh.as_ref().ok_or("not connected")?;
                let o = conn.exec(command, input, self.timeout)?;
                Ok(Out { stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned(), code: o.code.map(|c| c as i32).unwrap_or(128 + 15) })
            }
        }
    }

    /// The target's environment and home / current folder at the start.
    pub fn environment(&self) -> Result<(Vec<(String, String)>, String), String> {
        if self.place == Place::Local {
            let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/".into());
            return Ok((std::env::vars().collect(), cwd));
        }
        let o = self.sh("pwd; env", "", &[], "")?;
        let mut lines = o.stdout.lines();
        let cwd = lines.next().unwrap_or("/").to_string();
        let env = parse_env(lines);
        Ok((env, cwd))
    }

    pub fn is_local(&self) -> bool {
        self.place == Place::Local
    }

    pub fn disconnect(&self) {
        if let Some(c) = &self.ssh {
            c.disconnect();
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.disconnect();
    }
}

/// `K=V` lines (values with newlines continue on the next line).
fn parse_env<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![];
    for l in lines {
        match l.split_once('=') {
            Some((k, val)) if !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => v.push((k.to_string(), val.to_string())),
            _ => {
                if let Some(last) = v.last_mut() {
                    last.1.push('\n');
                    last.1.push_str(l);
                }
            }
        }
    }
    v
}

fn docker() -> PathBuf {
    studio_sys::paths::which(&["docker"], "KERNWAY_DOCKER").unwrap_or_else(|| {
        ["/usr/local/bin/docker", "/opt/homebrew/bin/docker", "/Applications/Docker.app/Contents/Resources/bin/docker"].iter().map(PathBuf::from).find(|p| p.exists()).unwrap_or_else(|| PathBuf::from("docker"))
    })
}

/// Run a local process with `input` on stdin; killed after `timeout`.
fn local(mut c: Command, input: &[u8], timeout: Duration) -> Result<Out, String> {
    use std::io::{Read, Write};
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("{:?}: {e}", c.get_program()))?;
    let mut stdin = child.stdin.take().expect("piped");
    let input = input.to_vec();
    let w = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let ro = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = out.read_to_end(&mut b);
        b
    });
    let re = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = err.read_to_end(&mut b);
        b
    });
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break s;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("still running after {} s: stopped", timeout.as_secs()));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let _ = w.join();
    let stdout = String::from_utf8_lossy(&ro.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&re.join().unwrap_or_default()).into_owned();
    Ok(Out { stdout, stderr, code: status.code().unwrap_or(128 + 15) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_quoting() {
        assert_eq!(Place::parse("").unwrap(), Place::Local);
        assert_eq!(Place::parse("ssh:web-1").unwrap(), Place::Ssh("web-1".into()));
        assert_eq!(Place::parse("docker:app").unwrap(), Place::Docker("app".into()));
        assert!(Place::parse("ftp:x").is_err());
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it'\\''s'");
        assert_eq!(quote("/usr/bin"), "/usr/bin");
        assert_eq!(quote(""), "''");
        assert_eq!(ps_quote("it's"), "'it''s'");
    }

    #[test]
    fn local_commands_run_with_env_and_folder() {
        let r = Runner::open(Place::Local).unwrap();
        let dir = std::env::temp_dir();
        let o = r.sh("printf '%s|' \"$KW_X\"; pwd; exit 3", &dir.display().to_string(), &[("KW_X".into(), "a b".into())], "").unwrap();
        assert!(o.stdout.starts_with("a b|"), "{o:?}");
        assert_eq!(o.code, 3);
        assert_eq!(r.sh("cat", "/", &[], "in").unwrap().stdout, "in");
        assert_eq!(base64(b"ab"), "YWI=");
        for t in ["", "a", "ab", "abc", "héllo\nwörld"] {
            assert_eq!(unbase64(&base64(t.as_bytes())).as_deref(), Some(t.as_bytes()));
        }
        assert_eq!(parse_env("A=1\nB=x\ny\nC=".lines()), vec![("A".into(), "1".into()), ("B".into(), "x\ny".into()), ("C".into(), String::new())]);
    }

    /// A multi-line block at the very end of the code still runs.
    #[test]
    fn pwsh_runs_a_trailing_multi_line_block() {
        let r = Runner::open(Place::Local).unwrap();
        if studio_sys::paths::which(&["pwsh"], "").is_none() {
            eprintln!("pwsh not installed — skipping");
            return;
        }
        let o = r.pwsh("$x = 2\nif ($x -gt 1) {\n  'big'\n} else {\n  'small'\n}", &std::env::temp_dir().display().to_string(), &[]).unwrap();
        assert_eq!(o.stdout.trim(), "big", "{o:?}");
    }
}
