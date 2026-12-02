//! kernway's own log: `<config>/kernway/logs/kernway-studio.log`, one line
//! per event with its level — what the person did, what agents asked for and
//! what went wrong — so a bug seen while testing can be traced afterwards.
//! Shared by the free edition and Ultimate (and any of kernway's programs):
//! they all write the same file. The app's hooks that need egui or the
//! tool registry (clicks, a tool's risk) are in the app (`src/applog.rs`).
//!
//! Nothing here asks code to log line by line: the app feeds it at a few
//! choke points every action already goes through (clicks, the MCP server,
//! the console, the status bar, panics), libraries through the `log` crate,
//! and a watchdog thread notices a frozen UI ([`frame_begin`] / [`frame_end`]).
//!
//! Levels (`error` < `warn` < `info` < `debug` < `trace`): `info` by default;
//! `debug` adds the read-only MCP tools (agents call them many times a
//! second) and the arguments of every call; `trace` adds results and the
//! libraries' info lines. Kept in `logs/level.txt` ([`set_level`]); for one
//! run, `KERNWAY_LOG=off|error|…|trace`.
//!
//! Nothing leaves the machine. Passwords and tokens in arguments are masked
//! ([`redact`]). The file starts over past 5 MB (the previous one is kept as
//! `kernway-studio.log.1`).

use serde_json::Value as J;
use std::io::Write;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A log level, least to most severe (the order compares them).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    /// A level word as logs write it (`WARN`, `warning`, `FINE`, `SEVERE`, `crit`…).
    pub fn parse(s: &str) -> Option<Level> {
        Some(match s.trim().to_ascii_uppercase().as_str() {
            "TRACE" | "TRCE" => Level::Trace,
            "DEBUG" | "FINE" | "DBUG" => Level::Debug,
            "INFO" => Level::Info,
            "WARN" | "WARNING" => Level::Warn,
            "ERROR" | "SEVERE" | "FATAL" | "FAIL" | "CRIT" | "CRITICAL" => Level::Error,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Level::Trace => "TRACE",
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

/// The levels, most severe first (for a picker).
pub const LEVELS: [Level; 5] = [Level::Error, Level::Warn, Level::Info, Level::Debug, Level::Trace];

/// The log file's name.
pub const FILE_NAME: &str = "kernway-studio.log";

struct State {
    /// Where it writes (None: not opened yet).
    path: Option<std::path::PathBuf>,
    file: Option<std::fs::File>,
    /// Bytes in the file, to start over past [`MAX_SIZE`].
    size: u64,
    /// The time at the start of a line (the app's local time).
    stamp: fn() -> String,
    /// When the frame being drawn started (None between frames).
    frame_start: Option<Instant>,
    /// The stall being reported (written once, then its end).
    stalled: bool,
    /// The last thing logged as an action, for stall lines.
    last_action: String,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// The most detailed level written: 0 off, 1 error … 5 trace.
static LEVEL: AtomicU8 = AtomicU8::new(3);

const STALL: Duration = Duration::from_secs(3);
const SLOW_FRAME: Duration = Duration::from_millis(500);
const MAX_SIZE: u64 = 5 << 20;

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn rank(l: Level) -> u8 {
    match l {
        Level::Error => 1,
        Level::Warn => 2,
        Level::Info => 3,
        Level::Debug => 4,
        Level::Trace => 5,
    }
}

/// `off`, `error` … `trace`, as `KERNWAY_LOG` and `level.txt` spell them.
fn parse_setting(s: &str) -> Option<u8> {
    match s.trim().to_ascii_lowercase().as_str() {
        "off" | "0" | "none" => Some(0),
        "all" => Some(5),
        w => Level::parse(w).map(rank),
    }
}

/// Is `l` written?
pub fn enabled(l: Level) -> bool {
    rank(l) <= LEVEL.load(Ordering::Relaxed)
}

/// The most detailed level written (None: the log is off).
pub fn level() -> Option<Level> {
    LEVELS.into_iter().find(|l| rank(*l) == LEVEL.load(Ordering::Relaxed))
}

/// Change the level (None: off) and keep it for the next runs.
pub fn set_level(l: Option<Level>) {
    LEVEL.store(l.map(rank).unwrap_or(0), Ordering::Relaxed);
    set_libraries_level();
    if let Some(p) = level_file() {
        let _ = std::fs::write(p, l.map(|l| l.label().to_ascii_lowercase()).unwrap_or_else(|| "off".into()));
    }
    log(Level::Info, "log", &format!("level set to {}", l.map(|l| l.label()).unwrap_or("off")));
}

/// The log's path: `<config>/kernway/logs/kernway-studio.log`.
pub fn path() -> Option<std::path::PathBuf> {
    studio_sys::paths::config_dir().map(|d| d.join("logs").join(FILE_NAME))
}

fn level_file() -> Option<std::path::PathBuf> {
    studio_sys::paths::config_dir().map(|d| d.join("logs").join("level.txt"))
}

/// Open the log (once, at startup): `stamp` gives the time a line starts
/// with, `start` is the first line ("kernway 1.2 on macos aarch64"). Starts
/// the stall watchdog and takes the `log` crate's records.
pub fn init(stamp: fn() -> String, start: &str) {
    // The level: KERNWAY_LOG for this run, else the one kept, else info.
    // (KERNWAY_UI_LOG=0, the old switch, still turns it off.)
    let env = std::env::var("KERNWAY_LOG").ok().and_then(|v| parse_setting(&v));
    let kept = level_file().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|v| parse_setting(&v));
    let off = std::env::var("KERNWAY_UI_LOG").is_ok_and(|v| v == "0");
    LEVEL.store(if off { 0 } else { env.or(kept).unwrap_or(3) }, Ordering::Relaxed);
    let Some(p) = path() else { return };
    if !open_at(p, stamp) {
        return;
    }
    let _ = log::set_logger(&FACADE);
    set_libraries_level();
    log(Level::Info, "start", &format!("{start} (log level {})", level().map(|l| l.label()).unwrap_or("off")));
    std::thread::Builder::new().name("kernway-log-watchdog".into()).spawn(|| watchdog(Duration::from_millis(500))).ok();
}

/// Write to `p` from now on (false: the log is open already).
fn open_at(p: std::path::PathBuf, stamp: fn() -> String) -> bool {
    let mut s = state();
    if s.is_some() {
        return false;
    }
    *s = Some(State { path: Some(p), file: None, size: 0, stamp, frame_start: None, stalled: false, last_action: String::new() });
    true
}

/// Every `tick`: a frame running for longer than STALL is written down once
/// (while it is still stuck). Ends when the log is closed.
fn watchdog(tick: Duration) {
    loop {
        std::thread::sleep(tick);
        let mut g = state();
        let Some(s) = g.as_mut() else { return };
        if let Some(t) = s.frame_start
            && !s.stalled
            && t.elapsed() > STALL
        {
            s.stalled = true;
            // "Open Folder…": an item ending in "…" opens a dialog, and the
            // OS's own file dialogs hold the UI thread while they are open.
            let (lvl, why) = if s.last_action.trim_end_matches(['"', ' ']).ends_with('…') { (Level::Info, " (probably a dialog of the OS open)") } else { (Level::Warn, " (the window does not respond)") };
            let line = format!("UI thread stuck for {:.1} s{why}; last action: {}", t.elapsed().as_secs_f32(), s.last_action);
            write_to(s, lvl, "STALL", &line);
        }
    }
}

fn write_to(s: &mut State, lvl: Level, kind: &str, text: &str) {
    if !enabled(lvl) {
        return;
    }
    if s.file.is_none()
        && let Some(p) = &s.path
    {
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        s.size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        s.file = std::fs::OpenOptions::new().create(true).append(true).open(p).ok();
    }
    if s.size > MAX_SIZE
        && let Some(p) = s.path.clone()
    {
        s.file = None;
        let _ = std::fs::rename(&p, p.with_extension("log.1"));
        s.file = std::fs::OpenOptions::new().create(true).append(true).open(&p).ok();
        s.size = 0;
    }
    let stamp = (s.stamp)();
    if let Some(f) = s.file.as_mut() {
        // One line per event: line breaks of a message become " ⏎ ".
        let text = text.trim_end().replace("\r\n", "\n").replace('\n', " ⏎ ");
        let line = format!("{stamp} {:<5} {kind:<7} {text}\n", lvl.label());
        if f.write_all(line.as_bytes()).is_ok() {
            s.size += line.len() as u64;
        }
    }
}

/// A line of `kind` ("mcp", "console"…) at `lvl`.
pub fn log(lvl: Level, kind: &str, text: &str) {
    if enabled(lvl)
        && let Some(s) = state().as_mut()
    {
        write_to(s, lvl, kind, text);
    }
}

/// Something the person did (a click, a key, a dialog button): logged and
/// remembered as the last action for a stall line.
pub fn action(kind: &str, text: &str) {
    if let Some(s) = state().as_mut() {
        s.last_action = format!("{kind} {text}");
        write_to(s, Level::Info, kind, text);
    }
}

/// Something the app did or noticed (a dialog opened).
pub fn event(kind: &str, text: &str) {
    log(Level::Info, kind, text);
}

/// Is the log open (and writing something)?
pub fn active() -> bool {
    LEVEL.load(Ordering::Relaxed) > 0 && state().is_some()
}

/// A panic (from the panic hook: never waits for the lock, which the
/// panicking thread may hold).
pub fn panic(text: &str) {
    if let Ok(mut g) = STATE.try_lock()
        && let Some(s) = g.as_mut()
    {
        write_to(s, Level::Error, "panic", text);
    }
}

/// Measures a piece of the UI thread's work while it lives: [`frame_begin`]
/// now, [`frame_end`] when dropped — on every return, early ones included.
/// Only work is measured, never the time between frames (a hidden or idle
/// window draws nothing for minutes: that is not a stall).
#[must_use = "the frame ends when this is dropped"]
pub struct Frame(());

impl Drop for Frame {
    fn drop(&mut self) {
        frame_end();
    }
}

/// Measure the UI thread's work until the returned [`Frame`] is dropped.
pub fn frame() -> Frame {
    frame_begin();
    Frame(())
}

/// A frame starts (the watchdog measures from here).
pub fn frame_begin() {
    if let Some(s) = state().as_mut() {
        s.frame_start = Some(Instant::now());
    }
}

/// The frame ended: a slow one, or the end of a stall, is written down.
pub fn frame_end() {
    if let Some(s) = state().as_mut()
        && let Some(t) = s.frame_start.take()
    {
        let took = t.elapsed();
        if s.stalled {
            s.stalled = false;
            let line = format!("the UI responds again after {:.1} s", took.as_secs_f32());
            write_to(s, Level::Info, "STALL", &line);
        } else if took > SLOW_FRAME {
            let line = format!("frame took {} ms; last action: {}", took.as_millis(), s.last_action);
            write_to(s, Level::Warn, "SLOW", &line);
        }
    }
}

// ---- MCP calls ----

/// Tools whose arguments are typed text (a password into a terminal or a
/// page field): their arguments are written at `trace` only.
const TYPED_TEXT: &[&str] = &["terminal_send", "ssh_terminal_type", "reins_fill", "reins_key", "flow_type", "flow_key"];

/// Argument names whose values are never written.
fn secret_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    ["password", "passwd", "passphrase", "secret", "token", "credential", "private_key", "api_key", "apikey", "auth"].iter().any(|w| k.contains(w)) || k == "pwd" || k == "pass"
}

/// `s` with the password of a URL (`scheme://user:pw@host`) and of a
/// connection string (`Password=…;`) masked.
fn mask_text(s: &str) -> String {
    let mut out = s.to_string();
    // scheme://user:password@host
    let mut from = 0;
    while let Some(i) = out[from..].find("://").map(|i| i + from + 3) {
        let rest = &out[i..];
        let end = rest.find(['/', ' ', '"', '\n']).unwrap_or(rest.len());
        if let Some(at) = rest[..end].rfind('@')
            && let Some(colon) = rest[..at].find(':')
        {
            out.replace_range(i + colon + 1..i + at, "***");
        }
        from = i;
    }
    // password=… / pwd=… up to ; & or a space
    let low = out.to_ascii_lowercase();
    let mut cuts = vec![];
    for key in ["password=", "pwd=", "passwd="] {
        let mut f = 0;
        while let Some(i) = low[f..].find(key).map(|i| i + f + key.len()) {
            let end = low[i..].find([';', '&', ' ', '"', '\n']).map(|e| e + i).unwrap_or(low.len());
            cuts.push((i, end));
            f = end.max(i + 1).min(low.len());
            if f >= low.len() {
                break;
            }
        }
    }
    cuts.sort_unstable_by(|a, b| b.cmp(a));
    for (a, b) in cuts {
        out.replace_range(a..b, "***");
    }
    out
}

/// `v` with secret values masked (see [`secret_key`], [`mask_text`]).
pub fn redact(v: &J) -> J {
    match v {
        J::Object(m) => J::Object(m.iter().map(|(k, v)| (k.clone(), if secret_key(k) && !v.is_null() { J::String("***".into()) } else { redact(v) })).collect()),
        J::Array(a) => J::Array(a.iter().map(redact).collect()),
        J::String(s) => J::String(mask_text(s)),
        other => other.clone(),
    }
}

/// At most `n` characters of `s` (with how many were left out).
fn clip(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}… (+{} chars)", &s[..i], s[i..].chars().count()),
        None => s.to_string(),
    }
}

/// One MCP call, when it has been answered: `info` for tools that change
/// something, `debug` for read-only ones (`read`), `warn` when it failed
/// (`error` when the window did not answer). The arguments (masked) come
/// with a failure and from `debug` on; the result from `trace` on.
pub fn mcp(tool: &str, read: bool, args: &J, took: Duration, outcome: Result<&J, &str>) {
    if LEVEL.load(Ordering::Relaxed) == 0 {
        return;
    }
    let ms = took.as_millis();
    let (lvl, mut line) = match outcome {
        Ok(_) => (if read { Level::Debug } else { Level::Info }, format!("{tool} ok in {ms} ms")),
        Err(e) if e.contains("did not answer") => (Level::Error, format!("{tool} failed after {ms} ms: {e}")),
        Err(e) => (Level::Warn, format!("{tool} failed after {ms} ms: {}", clip(e, 4000))),
    };
    if !enabled(lvl) {
        return;
    }
    let args_shown = if TYPED_TEXT.contains(&tool) { enabled(Level::Trace) } else { outcome.is_err() || enabled(Level::Debug) };
    if args_shown && args.as_object().is_some_and(|o| !o.is_empty()) {
        line.push_str(&format!(" | args {}", clip(&redact(args).to_string(), 1500)));
    }
    if enabled(Level::Trace)
        && let Ok(v) = outcome
    {
        let s = redact(v).to_string();
        line.push_str(&format!(" | result ({} bytes) {}", s.len(), clip(&s, 1500)));
    }
    if let Some(s) = state().as_mut() {
        if !read {
            s.last_action = format!("mcp {tool}");
        }
        write_to(s, lvl, "mcp", &line);
    }
}

// ---- Libraries (the `log` crate) ----

struct Facade;
static FACADE: Facade = Facade;

fn from_log(l: log::Level) -> Level {
    match l {
        log::Level::Error => Level::Error,
        log::Level::Warn => Level::Warn,
        log::Level::Info => Level::Info,
        log::Level::Debug => Level::Debug,
        log::Level::Trace => Level::Trace,
    }
}

/// Libraries write their warnings and errors; their info lines at `trace`
/// only (wgpu and friends are chatty).
fn library_wants(l: log::Level) -> bool {
    let ours = from_log(l);
    enabled(ours) && (ours >= Level::Warn || (ours == Level::Info && enabled(Level::Trace)))
}

fn set_libraries_level() {
    log::set_max_level(if enabled(Level::Trace) {
        log::LevelFilter::Info
    } else if enabled(Level::Warn) {
        log::LevelFilter::Warn
    } else if enabled(Level::Error) {
        log::LevelFilter::Error
    } else {
        log::LevelFilter::Off
    });
}

impl log::Log for Facade {
    fn enabled(&self, m: &log::Metadata) -> bool {
        library_wants(m.level())
    }
    fn log(&self, r: &log::Record) {
        if library_wants(r.level()) {
            let target = r.target().split("::").next().unwrap_or("lib");
            log(from_log(r.level()), "lib", &format!("[{target}] {}", r.args()));
        }
    }
    fn flush(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp() -> String {
        "2026-12-03 05:00:00.000".into()
    }

    /// Purpose: a frozen UI leaves a trace while it is frozen, a slow frame
    /// is noted when it ends, and MCP calls are written by level with their
    /// arguments masked. One test: the log is one global.
    /// Input: the log on a scratch file at level info; a click; a frame held
    /// for 3.6 s; a frame of 0.6 s; MCP calls (a read, an edit, a failure
    /// with a password); then level debug and the read again.
    /// Expected: the click; a WARN STALL line naming the click; the "responds
    /// again" line; a SLOW line; the edit at INFO without arguments; the
    /// failure at WARN with its arguments, password masked; the read only
    /// once the level is debug.
    #[test]
    fn the_log_writes_by_level() {
        let dir = std::env::temp_dir().join(format!("kw-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(FILE_NAME);
        LEVEL.store(3, Ordering::Relaxed);
        assert!(open_at(p.clone(), stamp));
        // The watchdog, as init() starts it (init needs the real config dir).
        std::thread::spawn(|| watchdog(Duration::from_millis(200)));
        action("click", "[main] Button \"Find in Files\"");
        frame_begin();
        std::thread::sleep(Duration::from_millis(3600));
        frame_end();
        frame_begin();
        std::thread::sleep(Duration::from_millis(600));
        frame_end();
        let args = serde_json::json!({ "name": "pg", "password": "hunter2", "url": "postgres://me:hunter2@db/shop" });
        mcp("app_state", true, &J::Null, Duration::from_millis(3), Ok(&J::Null));
        mcp("edit_file", false, &serde_json::json!({ "path": "a.rs" }), Duration::from_millis(12), Ok(&J::Null));
        mcp("db_connection_set", false, &args, Duration::from_millis(40), Err("cannot connect:\nrefused"));
        LEVEL.store(4, Ordering::Relaxed);
        mcp("app_state", true, &J::Null, Duration::from_millis(5), Ok(&J::Null));
        *state() = None;
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("2026-12-03 05:00:00.000 INFO  click   [main] Button \"Find in Files\""), "{text}");
        assert!(text.contains("WARN  STALL   UI thread stuck for") && text.contains("last action: click [main] Button \"Find in Files\""), "{text}");
        assert!(text.contains("the UI responds again after"), "{text}");
        assert!(text.contains("WARN  SLOW    frame took"), "{text}");
        assert!(text.contains("INFO  mcp     edit_file ok in 12 ms\n"), "an edit at info, no arguments: {text}");
        assert!(text.contains("WARN  mcp     db_connection_set failed after 40 ms: cannot connect: ⏎ refused | args"), "{text}");
        assert!(!text.contains("hunter2") && text.contains("postgres://me:***@db/shop"), "passwords masked: {text}");
        assert_eq!(text.matches("app_state ok").count(), 1, "the read only at debug: {text}");
        assert!(text.contains("DEBUG mcp     app_state ok in 5 ms"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: secrets in arguments are masked wherever they are.
    /// Input: nested keys, a connection string, a URL. Expected: masked.
    #[test]
    fn secrets_are_masked() {
        let v = serde_json::json!({ "conn": { "apiKey": "k1", "list": [{ "token": "t" }] }, "cs": "Host=x;Password=p1;Db=y", "u": "https://a:b@h/x", "n": null });
        let r = redact(&v).to_string();
        assert!(!r.contains("k1") && !r.contains("\"t\"") && !r.contains("p1") && !r.contains(":b@"), "{r}");
        assert!(r.contains("Password=***;Db=y") && r.contains("https://a:***@h/x") && r.contains("\"n\":null"), "{r}");
    }

    /// Purpose: level words of other logs are read. Input: words. Expected: levels.
    #[test]
    fn level_words() {
        assert_eq!(Level::parse("Warning"), Some(Level::Warn));
        assert_eq!(Level::parse("SEVERE"), Some(Level::Error));
        assert_eq!(parse_setting("off"), Some(0));
        assert_eq!(parse_setting("trace"), Some(5));
        assert!(Level::Trace < Level::Error);
    }
}
