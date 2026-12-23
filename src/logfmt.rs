//! Make log lines readable: split a line into its parts so the console can
//! colour them and show a compact form.
//!
//! Understands, best effort and without configuration:
//! * Docker Compose prefixes — `order-service-1  | …` (one colour per service);
//! * Spring Boot / Logback default lines —
//!   `2026-11-26T08:24:29.326+07:00  INFO [traceId] 1 --- [app] [thread] c.a.s.o.OrderController : message`
//!   → time `08:24:29.326`, level, thread, short logger `OrderController`, message;
//! * Java exceptions (`…Exception: msg`, `Caused by:`) and stack frames
//!   (`at …`; framework frames are dimmed so your own code stands out);
//! * .NET: `Microsoft.Extensions.Logging` console lines (`info: Category[0] message`,
//!   single-line or the default two-line form), `fail`/`crit` levels, and stack
//!   frames `at Ns.Type.Method() in /src/File.cs:line 21`;
//! * Python: tracebacks (`Traceback…`, `File "x.py", line 3, in f`, `ValueError: …`)
//!   and `logging` lines (`INFO:root:…`, `… - name - INFO - …`);
//! * Node.js / TypeScript: `TypeError: …` and `at f (/app/x.js:3:5)` frames
//!   (`node:internal`, `node_modules` = libraries);
//! * Go: `panic:` / `goroutine N [running]:`, frames (`main.f(…)` +
//!   `/app/x.go:12 +0x1d`), `log` and `slog` (`time=… level=INFO msg=…`);
//! * Rust: `thread 'main' panicked at …`, backtrace frames, `env_logger`
//!   (`[… INFO  shop::orders] …`) and `tracing` (`… INFO shop::orders: …`);
//! * Swift: `Fatal error: …`, crash frames (`0  ShopApp  0x… main + 44`),
//!   swift-log (`… info ShopApp : …`);
//! * JSON lines (pino, zap, slog JSON, structlog…): `level`, `time`, `msg`,
//!   `logger` / `name`;
//! * kernway's own tags (`[task]`, `[debug]`, `[project]`, `[agent]`);
//! * anything else: a leading timestamp and a level word anywhere.
//!
//! ANSI colour codes some tools print are removed first.
//!
//! *Time:* a full timestamp is turned into epoch milliseconds
//! ([`Line::epoch_ms`]) so the console shows every line in **local time**
//! (containers usually log in UTC); see [`fmt_local`].

/// The parts of one log line (all slices of the cleaned line).
#[derive(Debug, Default, PartialEq)]
pub struct Line<'a> {
    /// Docker Compose service (`order-service`).
    pub service: Option<&'a str>,
    /// Time of day, shortened to `HH:MM:SS.mmm` when possible.
    pub time: Option<&'a str>,
    pub level: Option<Level>,
    pub thread: Option<&'a str>,
    /// Logger / class, shortened to its last segment.
    pub logger: Option<&'a str>,
    /// The timestamp as Unix epoch milliseconds, when it has a date (no zone
    /// = local time).
    pub epoch_ms: Option<i64>,
    /// W3C trace id (32 hex), when present.
    pub trace: Option<&'a str>,
    pub message: &'a str,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Kind {
    #[default]
    Plain,
    /// `java.lang.IllegalStateException: …`, `Caused by: …`
    Exception,
    /// `at com.acme.Foo.bar(Foo.java:12)`; `app` = not JDK/framework code.
    Frame { app: bool },
    /// kernway's own messages (`[task] …`).
    Kernway,
}

/// The level of a log line (shared with kernway's own log).
pub use studio_log::Level;

/// Remove ANSI escape sequences (colours, cursor moves).
pub fn strip_ansi(s: &str) -> std::borrow::Cow<'_, str> {
    if !s.contains('\u{1b}') {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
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
    std::borrow::Cow::Owned(out)
}

const FRAMEWORK: &[&str] = &[
    "java.", "javax.", "jakarta.", "jdk.", "sun.", "com.sun.", "org.springframework.", "org.apache.", "org.hibernate.",
    "io.undertow.", "org.jboss.", "com.zaxxer.", "io.micrometer.", "org.postgresql.", "com.mysql.", "kotlin.", "reactor.",
    // .NET
    "System.", "Microsoft.", "lambda_method", "Npgsql.", "Serilog.", "Newtonsoft.", "Dapper.", "Polly.", "MediatR.", "StackExchange.",
];

/// Families that are the language runtime itself (badge "1"), not libraries.
pub fn is_runtime_family(f: &str) -> bool {
    matches!(f, "jdk" | "dotnet" | "node" | "python" | "go" | "std" | "swift")
}

/// The first folder of a path (`django/core/x.py` → `django`).
fn first_seg(r: &str) -> &str {
    r.split(['/', '\\']).next().unwrap_or(r)
}

/// Where a frame's file lives, for Python / Node / Go / Rust / Swift frames:
/// `None` = your code, else the family (`"node"`, a package name…).
fn path_family(path: &str) -> Option<&str> {
    let p = path.trim();
    if p.starts_with("node:") || p.contains("(node:") || p.contains(" node:") {
        return Some("node");
    }
    let after = |marker: &str| p.find(marker).map(|i| &p[i + marker.len()..]);
    if let Some(r) = after("node_modules/") {
        // @scope/pkg or pkg
        let mut it = r.splitn(3, '/');
        let a = it.next().unwrap_or("");
        return Some(if a.starts_with('@') { r.get(..a.len() + 1 + it.next().unwrap_or("").len()).unwrap_or(a) } else { a });
    }
    if let Some(r) = after("site-packages/").or_else(|| after("dist-packages/")) {
        return Some(first_seg(r));
    }
    if p.contains("/lib/python3") || p.contains("\\Lib\\") || p.contains("<frozen ") {
        return Some("python");
    }
    if p.contains("/rustc/") || p.contains("/library/std/") || p.contains("/library/core/") {
        return Some("std");
    }
    if let Some(r) = after(".cargo/registry/src/") {
        // index.crates.io-xxxx/tokio-1.40.0/src/… → tokio
        let krate = r.split('/').nth(1).unwrap_or("");
        return Some(krate.rsplit_once('-').map(|(n, _)| n).unwrap_or(krate));
    }
    if let Some(r) = after("/pkg/mod/") {
        let m = r.split('@').next().unwrap_or(r);
        return Some(m.rsplit('/').next().unwrap_or(m));
    }
    if p.contains("/go/src/") || p.starts_with("runtime/") || p.contains("/libexec/src/") {
        return Some("go");
    }
    None
}

/// Where a framework stack frame comes from (`"spring"`, `"jdk"`, `"tomcat"`…),
/// for "+N spring" fold labels; `None` for your own code.
pub fn frame_family(message: &str) -> Option<&'static str> {
    frame_family_of(message).map(intern)
}

/// Package names found in frames, stored once (there are only as many as
/// libraries in a stack trace), so rows can keep a `&'static str`.
fn intern(s: &str) -> &'static str {
    static SET: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());
    let mut set = SET.lock().unwrap();
    if let Some(x) = set.iter().find(|x| **x == s) {
        return x;
    }
    let x: &'static str = Box::leak(s.to_string().into_boxed_str());
    set.push(x);
    x
}

fn frame_family_of(message: &str) -> Option<&str> {
    let t = message.trim_start();
    // Python `File "…", line N, in f`, Go `\t/path/x.go:12 +0x1d`, Rust `at /rustc/…`.
    if let Some(r) = t.strip_prefix("File \"") {
        return path_family(r.split('"').next().unwrap_or(r));
    }
    if t.contains(".go:") && !t.starts_with("at ") {
        return path_family(t);
    }
    if let Some(lib) = swift_crash_frame(t) {
        return swift_lib_family(lib);
    }
    let f = t.strip_prefix("at ")?;
    if let Some(fam) = path_family(f) {
        return Some(fam);
    }
    let f = match f.split_once('/') {
        Some((module, after)) if !module.contains('(') => after,
        _ => f,
    };
    const FAMILIES: &[(&str, &str)] = &[
        ("java.", "jdk"), ("javax.", "jdk"), ("jdk.", "jdk"), ("sun.", "jdk"), ("com.sun.", "jdk"),
        ("jakarta.", "jakarta"), ("org.springframework.", "spring"),
        ("org.apache.catalina.", "tomcat"), ("org.apache.coyote.", "tomcat"), ("org.apache.tomcat.", "tomcat"),
        ("org.apache.", "apache"), ("org.hibernate.", "hibernate"), ("io.undertow.", "undertow"), ("org.jboss.", "jboss"),
        ("com.zaxxer.", "hikari"), ("io.micrometer.", "micrometer"), ("org.postgresql.", "postgres"), ("com.mysql.", "mysql"),
        ("kotlin.", "kotlin"), ("reactor.", "reactor"),
        // .NET: the base class library is the runtime ("1"), the rest libraries.
        ("System.", "dotnet"), ("Microsoft.AspNetCore.", "aspnetcore"), ("Microsoft.EntityFrameworkCore.", "efcore"),
        ("Microsoft.", "microsoft"), ("lambda_method", "aspnetcore"), ("Npgsql.", "npgsql"), ("Serilog.", "serilog"),
        ("Newtonsoft.", "json.net"), ("Dapper.", "dapper"), ("Polly.", "polly"), ("MediatR.", "mediatr"), ("StackExchange.", "redis"),
    ];
    FAMILIES.iter().find(|(p, _)| f.starts_with(p)).map(|(_, fam)| *fam)
}

/// A timestamp at the start of `t` (`2026-11-26T08:24:29.326+07:00`,
/// `2026-11-26 08:24:29.326 UTC`, `[2026-11-26 08:24:29,326]`, `08:24:29`):
/// the short time and the text after it.
fn leading_time(t: &str) -> Option<(&str, &str, Option<i64>)> {
    let body = t.strip_prefix('[').unwrap_or(t);
    let b = body.as_bytes();
    let time_start = if b.len() >= 19 && b[4] == b'-' && b[7] == b'-' && (b[10] == b'T' || b[10] == b' ') && b[0].is_ascii_digit() {
        11
    } else if b.len() >= 8 && b[2] == b':' && b[5] == b':' && b[0].is_ascii_digit() {
        0
    } else {
        return None;
    };
    let tail = &body[time_start..];
    let end = tail.find(|c: char| !(c.is_ascii_digit() || c == ':' || c == '.' || c == ',')).unwrap_or(tail.len());
    let time = &tail[..end.min(12)];
    // Zone: "Z", "+07:00", "+0700", " UTC", or none (= local time).
    let mut after = &tail[end..];
    let mut offset_min: Option<i32> = None;
    if let Some(r) = after.strip_prefix('Z') {
        offset_min = Some(0);
        after = r;
    } else if let Some(sign) = after.chars().next().filter(|c| *c == '+' || *c == '-') {
        let digits: String = after[1..].chars().take_while(|c| c.is_ascii_digit() || *c == ':').collect();
        let d: String = digits.chars().filter(|c| c.is_ascii_digit()).collect();
        if d.len() == 4 || d.len() == 2 {
            let (h, m) = (d[..2].parse::<i32>().unwrap_or(0), d.get(2..4).and_then(|m| m.parse::<i32>().ok()).unwrap_or(0));
            offset_min = Some(if sign == '-' { -(h * 60 + m) } else { h * 60 + m });
            after = &after[1 + digits.len()..];
        }
    }
    after = after.trim_start();
    if let Some(r) = after.strip_prefix("UTC") {
        offset_min = Some(0);
        after = r.trim_start();
    }
    if let Some(r) = after.strip_prefix(']') {
        after = r.trim_start();
    }
    let epoch = (time_start == 11).then(|| epoch_ms(&body[..10], time, offset_min.unwrap_or_else(local_offset_min))).flatten();
    Some((time, after, epoch))
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `2026-11-26` + `08:24:29.326` at `offset_min` east of UTC → epoch ms.
fn epoch_ms(date: &str, time: &str, offset_min: i32) -> Option<i64> {
    let n = |s: &str| s.parse::<i64>().ok();
    let (y, mo, d) = (n(&date[0..4])?, n(&date[5..7])?, n(&date[8..10])?);
    let (h, mi) = (n(time.get(0..2)?)?, n(time.get(3..5)?)?);
    let sec = n(time.get(6..8).unwrap_or("0")).unwrap_or(0);
    let frac = time.get(9..).unwrap_or("");
    let ms = format!("{frac:0<3}").get(..3).and_then(n).unwrap_or(0);
    Some(((days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec) - offset_min as i64 * 60) * 1000 + ms)
}

/// The computer's UTC offset in minutes (asked once from the OS).
///
/// On Windows it is read through the Win32 API, never by starting
/// PowerShell: an unsigned program that runs `powershell -Command` at start
/// is what endpoint protection (SentinelOne, Defender) kills as malware.
#[cfg(windows)]
pub fn local_offset_min() -> i32 {
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    static OFF: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        // SAFETY: a zeroed TIME_ZONE_INFORMATION is valid; the call fills it.
        let mut tz: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
        let which = unsafe { GetTimeZoneInformation(&mut tz) };
        // Bias is minutes *west* of UTC; daylight time adds DaylightBias
        // (1 = standard time, 2 = daylight time, 0 = no daylight saving).
        let extra = match which {
            2 => tz.DaylightBias,
            1 => tz.StandardBias,
            _ => 0,
        };
        -(tz.Bias + extra)
    })
}

/// The computer's UTC offset in minutes (asked once from the OS).
#[cfg(not(windows))]
pub fn local_offset_min() -> i32 {
    static OFF: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| {
        let out = studio_sys::process::command("date").arg("+%z").output();
        let s = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        if let Some(sign @ ('+' | '-')) = s.chars().next() {
            let (h, m) = (s.get(1..3).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0), s.get(3..5).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0));
            if sign == '-' { -(h * 60 + m) } else { h * 60 + m }
        } else {
            s.parse().unwrap_or(0)
        }
    })
}

/// Now as epoch milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Local `HH:MM:SS.mmm`, prefixed with `MM-DD ` when not today; `full` gives
/// `YYYY-MM-DD HH:MM:SS.mmm`.
pub fn fmt_local(ms: i64, full: bool) -> String {
    let off = local_offset_min() as i64 * 60_000;
    let local = ms + off;
    let day = local.div_euclid(86_400_000);
    let t = local.rem_euclid(86_400_000);
    let (h, m, s, milli) = (t / 3_600_000, t / 60_000 % 60, t / 1000 % 60, t % 1000);
    // civil from days (inverse of days_from_civil)
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if mo <= 2 { 1 } else { 0 };
    let clock = format!("{h:02}:{m:02}:{s:02}.{milli:03}");
    if full {
        format!("{y:04}-{mo:02}-{d:02} {clock}")
    } else if day != (now_ms() + off).div_euclid(86_400_000) {
        format!("{mo:02}-{d:02} {clock}")
    } else {
        clock
    }
}

/// `Shop.Api.Orders[0] message` → (`Orders`, `message`).
fn dotnet_category(body: &str) -> Option<(&str, &str)> {
    let (cat, msg) = body.split_once("] ")?;
    let (name, id) = cat.rsplit_once('[')?;
    (id.chars().all(|c| c.is_ascii_digit()) && !name.is_empty() && !name.contains(' ')).then(|| (short_logger(name), msg))
}

fn short_logger(name: &str) -> &str {
    let name = name.split('[').next().unwrap_or(name);
    name.rsplit('.').next().unwrap_or(name)
}

pub fn parse(raw: &str) -> Line<'_> {
    let mut l = Line { message: raw, ..Default::default() };
    let mut rest = raw;
    // Docker Compose: "name-1  | text" (also "name  | text")
    let bar = rest.find(" | ").or_else(|| rest.trim_end().ends_with(" |").then(|| rest.trim_end().len() - 2));
    if let Some(bar) = bar.filter(|&i| i < 60)
        && let svc = rest[..bar].trim()
        && !svc.is_empty()
        && svc.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        // A number alone is a compiler's line number (`58 | let x = 1;`).
        && !svc.chars().all(|c| c.is_ascii_digit())
    {
        // A replica's number (`order-service-1`, `shop_web_1`) is not part of
        // the name; other digits are (`worker2`, a debug session's name).
        let name = match svc.trim_end_matches(|c: char| c.is_ascii_digit()) {
            n if n.len() < svc.len() && (n.ends_with('-') || n.ends_with('_')) => &n[..n.len() - 1],
            _ => svc,
        };
        l.service = Some(if name.is_empty() { svc } else { name });
        rest = rest.get(bar + 3..).unwrap_or("");
    }
    let t = rest.trim_start();
    // kernway's own tags
    if t.starts_with("[task]") || t.starts_with("[task #") || t.starts_with("[debug]") || t.starts_with("[project]") || t.starts_with("[agent]") || t.starts_with("$ ") {
        l.kind = Kind::Kernway;
        l.message = t;
        return l;
    }
    if let Some(k) = other_languages(t) {
        l.kind = k;
        l.message = if matches!(k, Kind::Frame { .. }) { rest } else { t };
        return l;
    }
    if let Some(j) = json_line(t) {
        return Line { service: l.service, ..j };
    }
    // Stack frames and exceptions
    if let Some(f) = t.strip_prefix("at ") {
        // Node / Rust: the location says whose code it is.
        if f.contains(".js:") || f.contains(".ts:") || f.contains(".mjs:") || f.contains(".cjs:") || f.contains("node:") || f.contains(".rs:") || f.contains("<anonymous>") {
            // `at Object.<anonymous> (/app/x.js:2:1)` is your module's top level;
            // a frame without a file (`at <anonymous>`) is not yours.
            let has_file = f.contains('/') || f.contains('\\') || f.contains("file:");
            l.kind = Kind::Frame { app: has_file && path_family(f).is_none() };
            l.message = rest;
            return l;
        }
        // Java 9+ prefixes frames with a module: "java.base/java.lang.Thread.run(…)".
        let f = match f.split_once('/') {
            Some((module, after)) if !module.contains('(') => after,
            _ => f,
        };
        let app = !FRAMEWORK.iter().any(|p| f.starts_with(p)) && !f.starts_with('(');
        l.kind = Kind::Frame { app };
        l.message = rest;
        return l;
    }
    if t.starts_with("--- End of") {
        l.kind = Kind::Frame { app: false };
        l.message = rest;
        return l;
    }
    if t.starts_with("Caused by:") || t.starts_with("... ") && t.ends_with("more") {
        l.kind = if t.starts_with("Caused") { Kind::Exception } else { Kind::Frame { app: false } };
        l.message = rest;
        return l;
    }
    if let Some(colon) = t.find(": ").or_else(|| t.ends_with("Exception").then_some(t.len()))
        && let head = &t[..colon]
        && !head.contains(' ')
        && (head.ends_with("Exception") || head.ends_with("Error"))
        // Qualified (Java, .NET) or a CamelCase name (Python, JavaScript):
        // `ValueError: x`, `TypeError: x`, `Error: x`.
        && (head.contains('.') || head.starts_with(|c: char| c.is_ascii_uppercase()))
    {
        l.kind = Kind::Exception;
        l.message = t;
        return l;
    }
    // Rust env_logger: "[2026-11-27T10:00:00Z INFO  shop::orders] message".
    if let Some(inner) = t.strip_prefix('[')
        && let Some((head, msg)) = inner.split_once("] ")
        && let mut words = head.split_whitespace()
        && let (Some(ts), Some(lvl), module) = (words.next(), words.next(), words.next())
        && let Some(level) = Level::parse(lvl)
        && let Some((time, _, epoch)) = leading_time(ts)
    {
        l.time = Some(time);
        l.epoch_ms = epoch;
        l.level = Some(level);
        l.logger = module.map(|m| m.rsplit("::").next().unwrap_or(m));
        l.message = msg;
        return l;
    }
    // Spring Boot / Logback: TIME LEVEL [trace] PID --- [app] [thread] logger : message
    if let Some((time, after_time, epoch)) = leading_time(t) {
        l.time = Some(time);
        l.epoch_ms = epoch;
        // Python logging: "2026-… - shop.orders - INFO - message".
        if let Some(r) = after_time.strip_prefix("- ")
            && let Some((name, r)) = r.split_once(" - ")
            && let Some((lvl, msg)) = r.split_once(" - ")
            && let Some(level) = Level::parse(lvl)
        {
            l.level = Some(level);
            l.logger = Some(short_logger(name));
            l.message = msg;
            return l;
        }
        // Go `log` with a date "2026/11/27 10:00:00 message" is handled below (no level).
        let lvl_word = after_time.split_whitespace().next().unwrap_or("");
        if let Some(level) = Level::parse(lvl_word.trim_end_matches(':')) {
            l.level = Some(level);
            let mut body = after_time[lvl_word.len()..].trim_start();
            if let Some(r) = body.strip_prefix('[') {
                let id = &r[..r.find(']').unwrap_or(0)];
                if id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()) {
                    l.trace = Some(id);
                }
                body = r.get(r.find(']').map(|i| i + 1).unwrap_or(0)..).unwrap_or("").trim_start();
            }
            if let Some((logger, msg)) = dotnet_category(body) {
                l.logger = Some(logger);
                l.message = msg;
                return l;
            }
            // Rust tracing "shop::orders: message"; swift-log "ShopApp : message".
            if let Some((head, msg)) = body.split_once(": ")
                && !head.is_empty()
                && head.len() < 80
                && !body.contains("--- ")
                && (head.contains("::") || head.ends_with(' ')) 
                && !head.trim_end().contains(' ')
            {
                let name = head.trim_end();
                l.logger = Some(name.rsplit("::").next().unwrap_or(name));
                l.message = msg.trim_start();
                return l;
            }
            if let Some(dash) = body.find("--- ") {
                let mut after = body[dash + 4..].trim_start();
                // [app] [thread] or just [thread]
                let mut groups = vec![];
                while let Some(r) = after.strip_prefix('[') {
                    let Some(end) = r.find(']') else { break };
                    groups.push(r[..end].trim());
                    after = r[end + 1..].trim_start();
                }
                l.thread = groups.last().copied();
                if let Some(colon) = after.find(" : ") {
                    let logger = after[..colon].trim();
                    l.logger = Some(logger.rsplit('.').next().unwrap_or(logger));
                    l.message = &after[colon + 3..];
                } else {
                    l.message = after;
                }
                return l;
            }
            l.message = body;
            return l;
        }
        l.message = after_time;
        return l;
    }
    // Go slog text: "time=2026-… level=INFO msg="placing order" id=7".
    if t.starts_with("time=") && t.contains(" level=") {
        let field = |k: &str| -> Option<&str> {
            let i = t.find(&format!(" {k}=")).map(|i| i + 1).or_else(|| t.starts_with(&format!("{k}=")).then_some(0))?;
            let v = &t[i + k.len() + 1..];
            Some(match v.strip_prefix('"') {
                Some(q) => &q[..q.find('"').unwrap_or(q.len())],
                None => v.split(' ').next().unwrap_or(v),
            })
        };
        if let Some((time, _, epoch)) = field("time").and_then(leading_time) {
            l.time = Some(time);
            l.epoch_ms = epoch;
        }
        l.level = field("level").and_then(Level::parse);
        let msg_at = t.find(" msg=").map(|i| i + 5).unwrap_or(0);
        l.message = &t[msg_at..];
        return l;
    }
    // Python logging default: "INFO:shop.orders:message".
    if let Some((lvl, r)) = t.split_once(':')
        && lvl.chars().all(|c| c.is_ascii_uppercase())
        && let Some(level) = Level::parse(lvl)
        && let Some((name, msg)) = r.split_once(':')
        && !name.contains(' ')
        && !name.is_empty()
    {
        l.level = Some(level);
        l.logger = Some(short_logger(name));
        l.message = msg;
        return l;
    }
    // .NET console logger header without a timestamp: "info: Category[14]" (+ message).
    if let Some((w, body)) = t.split_once(": ")
        && w.len() == 4
        && let Some(level) = Level::parse(w)
        // "Category[14] message" (single line) or just "Category[14]" (two-line form)
        && let Some((logger, msg)) = dotnet_category(body).or_else(|| (body.ends_with(']') && !body.contains(' ')).then(|| (short_logger(body), "")))
    {
        l.level = Some(level);
        l.logger = Some(logger);
        l.message = msg;
        return l;
    }
    // Generic: a level word near the start.
    for w in t.split_whitespace().take(4) {
        let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        // rustc's `error[E0277]:` is an error too.
        if let Some(level) = Level::parse(w.split('[').next().unwrap_or(w).trim_matches(|c: char| !c.is_ascii_alphabetic())) {
            l.level = Some(level);
            break;
        }
    }
    // Nothing recognised: the line as it is, its indentation too — a
    // compiler's `^^^^` stays under what it points at.
    l.message = if l.level.is_none() { rest } else { t };
    l
}

/// How a line of a tool's output goes, when it says so without a level:
/// `Some(true)` it runs or went well (`Compiling …`, `BUILD SUCCESS`, exit
/// status 0), `Some(false)` it failed. `None`: just text. Which pipe a line
/// came from says nothing: cargo, git, npm, curl… write progress to stderr.
pub fn outcome(line: &str) -> Option<bool> {
    let t = line.trim();
    if t.starts_with("[task") && t.contains("] exited: ") {
        return Some(t.ends_with(": 0"));
    }
    if ["BUILD FAILED", "BUILD FAILURE", "[INFO] BUILD FAILURE", "test result: FAILED", "FAILED "].iter().any(|p| t.starts_with(p)) || (t.starts_with("test ") && t.ends_with("... FAILED")) {
        return Some(false);
    }
    if ["BUILD SUCCESS", "[INFO] BUILD SUCCESS", "test result: ok"].iter().any(|p| t.starts_with(p)) || (t.starts_with("test ") && t.ends_with("... ok")) {
        return Some(true);
    }
    // cargo's status lines: a verb, right-aligned to 12 columns.
    let verb = t.split(' ').next().unwrap_or("");
    let column = line.len() - line.trim_start().len() + verb.len() == 12;
    const CARGO: [&str; 24] = [
        "Compiling", "Checking", "Building", "Finished", "Running", "Downloading", "Downloaded", "Updating", "Locking", "Fresh", "Installing", "Installed", "Packaging", "Packaged", "Verifying", "Documenting", "Doc-tests", "Blocking",
        "Adding", "Removing", "Removed", "Replacing", "Generated", "Uploading",
    ];
    (column && CARGO.contains(&verb)).then_some(true)
}

/// Errors and stack frames of Python, Go, Rust and Swift (whose lines do
/// not start with `at `).
fn other_languages(t: &str) -> Option<Kind> {
    // Python
    if t.starts_with("Traceback (most recent call last)") || t.starts_with("During handling of the above exception") || t.starts_with("The above exception was the direct cause") {
        return Some(Kind::Exception);
    }
    if let Some(r) = t.strip_prefix("File \"")
        && r.contains("\", line ")
    {
        return Some(Kind::Frame { app: path_family(r.split('"').next().unwrap_or(r)).is_none() });
    }
    // Go
    if t.starts_with("panic: ") || t.starts_with("fatal error: ") || (t.starts_with("goroutine ") && t.ends_with("]:")) {
        return Some(Kind::Exception);
    }
    if t.contains(".go:") && t.split_whitespace().next().is_some_and(|p| p.contains(".go:") && (p.starts_with('/') || p.contains(":\\"))) {
        return Some(Kind::Frame { app: path_family(t).is_none() });
    }
    if t.ends_with(')') && !t.contains(' ') && t.contains("(0x") || (t.ends_with("(...)") && !t.contains(' ')) {
        // Go function line "main.lineTotal(0x1, …)": runtime / std library packages are not yours.
        let pkg = t.split('(').next().unwrap_or("");
        let std = ["runtime.", "testing.", "net/", "sync.", "reflect.", "os.", "fmt.", "internal/", "encoding/", "io.", "syscall."].iter().any(|p| pkg.starts_with(p));
        return Some(Kind::Frame { app: !std });
    }
    // Rust
    // "thread 'main' panicked at …" (newer Rust: "thread 'main' (1234) panicked at …").
    if t.starts_with("thread '") && t.contains(" panicked at ") {
        return Some(Kind::Exception);
    }
    if t.starts_with("stack backtrace:") {
        return Some(Kind::Exception);
    }
    if let Some((n, f)) = t.split_once(": ")
        && n.chars().all(|c| c.is_ascii_digit())
        && !n.is_empty()
        && (!f.contains(' ') || f.starts_with('<'))
        && (f.contains("::") || f.starts_with('<') || f.starts_with("__"))
    {
        let lib = ["std::", "core::", "alloc::", "<alloc::", "<core::", "<std::", "tokio::", "__rust", "rust_begin_unwind", "test::", "<F as core::", "<fn("].iter().any(|p| f.starts_with(p));
        return Some(Kind::Frame { app: !lib });
    }
    // Swift
    if t.starts_with("Fatal error: ") || t.contains(": Fatal error: ") || t.starts_with("Swift/") && t.contains("Fatal error") {
        return Some(Kind::Exception);
    }
    if let Some(lib) = swift_crash_frame(t) {
        return Some(Kind::Frame { app: swift_lib_family(lib).is_none() });
    }
    None
}

/// `0   ShopApp   0x0000000100003f2c main + 44` → `ShopApp` (the image).
fn swift_crash_frame(t: &str) -> Option<&str> {
    let mut w = t.split_whitespace();
    let (n, lib, addr) = (w.next()?, w.next()?, w.next()?);
    (n.chars().all(|c| c.is_ascii_digit()) && addr.starts_with("0x") && addr.len() > 6).then_some(lib)
}

/// System images of a Swift crash (Swift runtime, libSystem, Foundation…).
fn swift_lib_family(lib: &str) -> Option<&str> {
    let system = lib.starts_with("libswift") || lib.starts_with("libsystem") || lib.starts_with("libdyld") || lib == "dyld"
        || matches!(lib, "Foundation" | "CoreFoundation" | "libobjc.A.dylib" | "AppKit" | "UIKitCore" | "XCTestCore" | "Testing");
    system.then_some(if lib.starts_with("libswift") { "swift" } else { lib })
}

/// A JSON log line (pino, zap, slog, structlog, Serilog compact…).
fn json_line(t: &str) -> Option<Line<'_>> {
    if !(t.starts_with('{') && t.ends_with('}')) {
        return None;
    }
    // The raw value of `"key":` (string contents without quotes, or a bare token).
    let field = |keys: &[&str]| -> Option<&str> {
        keys.iter().find_map(|k| {
            let pat = format!("\"{k}\":");
            let i = t.find(&pat)? + pat.len();
            let v = t[i..].trim_start();
            Some(match v.strip_prefix('"') {
                Some(q) => {
                    let b = q.as_bytes();
                    let mut j = 0;
                    while j < b.len() && b[j] != b'"' {
                        j += if b[j] == b'\\' { 2 } else { 1 };
                    }
                    &q[..j.min(q.len())]
                }
                None => v.split([',', '}']).next().unwrap_or(v).trim(),
            })
        })
    };
    let message = field(&["msg", "message", "@m", "event", "@mt"])?;
    let mut l = Line { message, ..Default::default() };
    l.level = field(&["level", "lvl", "severity", "@l", "levelname"]).and_then(|v| match v.parse::<u32>() {
        // pino / bunyan numeric levels
        Ok(n) => Some(match n {
            0..=10 => Level::Trace,
            11..=20 => Level::Debug,
            21..=30 => Level::Info,
            31..=40 => Level::Warn,
            _ => Level::Error,
        }),
        Err(_) => Level::parse(v),
    });
    if let Some(ts) = field(&["time", "timestamp", "ts", "@timestamp", "@t"]) {
        if let Ok(ms) = ts.parse::<f64>() {
            // epoch seconds (zap) or milliseconds (pino)
            l.epoch_ms = Some(if ms < 1e11 { (ms * 1000.0) as i64 } else { ms as i64 });
        } else if let Some((time, _, epoch)) = leading_time(ts) {
            l.time = Some(time);
            l.epoch_ms = epoch;
        }
    }
    l.logger = field(&["logger", "name", "logger_name", "SourceContext", "caller"]).map(short_logger);
    Some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_boot_line_in_compose() {
        let raw = "order-service-1  | 2026-11-26T08:24:29.326+07:00  INFO [4bf92f3577b34da6a3ce929d0e0e4736] 1 --- [order-service] [nio-8080-exec-1] c.a.s.order.OrderController              : Placing order for customer 7";
        let l = parse(raw);
        assert_eq!(l.service, Some("order-service"));
        assert_eq!(l.time, Some("08:24:29.326"));
        assert_eq!(l.level, Some(Level::Info));
        assert_eq!(l.trace, Some("4bf92f3577b34da6a3ce929d0e0e4736"));
        assert_eq!(l.thread, Some("nio-8080-exec-1"));
        assert_eq!(l.logger, Some("OrderController"));
        assert_eq!(l.message, "Placing order for customer 7");
    }

    #[test]
    fn exceptions_frames_and_others() {
        assert_eq!(parse("java.lang.IllegalStateException: boom").kind, Kind::Exception);
        assert_eq!(parse("Caused by: org.postgresql.util.PSQLException: x").kind, Kind::Exception);
        assert_eq!(parse("\tat org.springframework.web.Foo.bar(Foo.java:1)").kind, Kind::Frame { app: false });
        assert_eq!(parse("\tat com.acme.shop.order.OrderController.place(OrderController.java:42)").kind, Kind::Frame { app: true });
        assert_eq!(parse("\tat java.base/java.lang.Thread.run(Unknown Source) ~[na:na]").kind, Kind::Frame { app: false });
        assert_eq!(frame_family("\tat java.base/java.lang.Thread.run(Unknown Source)"), Some("jdk"));
        assert_eq!(frame_family("at org.apache.catalina.core.StandardWrapperValve.invoke(X.java:1)"), Some("tomcat"));
        assert_eq!(frame_family("at com.acme.shop.Foo.bar(Foo.java:1)"), None);
        assert_eq!(parse("gateway-1  |").service, Some("gateway"));
        assert_eq!(parse("worker2 | started").service, Some("worker2"), "digits of the name stay");
        assert_eq!(parse("shop_web_1 | x").service, Some("shop_web"));
        assert_eq!(parse("[task] exited: exit status: 0").kind, Kind::Kernway);
        let k = parse("kafka-1  | [2026-11-26 01:02:03,456] WARN something odd (org.apache.kafka)");
        assert_eq!((k.service, k.level), (Some("kafka"), Some(Level::Warn)));
        let p = parse("postgres-1  | 2026-11-26 01:02:03.456 UTC [1] LOG:  database system is ready");
        assert_eq!((p.service, p.time), (Some("postgres"), Some("01:02:03.456")));
        assert_eq!(epoch_ms("2026-11-26", "03:28:50.703", 0), Some(1_795_663_730_703));
        assert_eq!(parse("2026-11-26T10:28:50.703+07:00 INFO x").epoch_ms, Some(1_795_663_730_703), "zones are honoured");
        assert_eq!(fmt_local(1_795_663_730_703 - local_offset_min() as i64 * 60_000, true), "2026-11-26 03:28:50.703");
        // .NET
        let n = parse("api-1  | 2026-11-26T11:02:38.260+07:00 fail: Shop.Api.OrderService[0] Order 7 failed");
        assert_eq!((n.service, n.level, n.logger, n.message), (Some("api"), Some(Level::Error), Some("OrderService"), "Order 7 failed"));
        let h = parse("info: Microsoft.Hosting.Lifetime[14]");
        assert_eq!((h.level, h.logger), (Some(Level::Info), Some("Lifetime")));
        assert_eq!(parse("      System.InvalidOperationException: Sequence contains no elements").kind, Kind::Exception);
        assert_eq!(parse("         at Shop.Api.OrderService.Place(Order o) in /src/Api/OrderService.cs:line 21").kind, Kind::Frame { app: true });
        assert_eq!(parse("         at System.Linq.ThrowHelper.ThrowNoElementsException()").kind, Kind::Frame { app: false });
        assert_eq!(frame_family("at System.Linq.Enumerable.First[TSource](IEnumerable`1 source)"), Some("dotnet"));
        assert_eq!(frame_family("at Microsoft.AspNetCore.Routing.EndpointMiddleware.Invoke(HttpContext c)"), Some("aspnetcore"));
        assert_eq!(parse("   --- End of stack trace from previous location ---").kind, Kind::Frame { app: false });
        assert_eq!(strip_ansi("\u{1b}[32mINFO\u{1b}[0m ok"), "INFO ok");
    }

    /// Real output of each language (captured from python3, node, rustc, swiftc),
    /// read the same way as Java's: errors, your frames, library frames.
    #[test]
    fn every_language_reads_like_java() {
        use Kind::{Exception, Frame};
        let k = |s: &str| parse(s).kind;
        // Python
        assert_eq!(k("Traceback (most recent call last):"), Exception);
        assert_eq!(k(r#"  File "/work/shop/c.py", line 6, in price"#), Frame { app: true });
        assert_eq!(k(r#"  File "/Library/Frameworks/Python.framework/Versions/3.11/lib/python3.11/json/decoder.py", line 337, in decode"#), Frame { app: false });
        assert_eq!(frame_family(r#"  File "/usr/lib/python3.11/json/decoder.py", line 337, in decode"#), Some("python"));
        assert_eq!(frame_family(r#"  File "/app/.venv/lib/python3.12/site-packages/django/core/handlers/base.py", line 197, in _get_response"#), Some("django"));
        assert_eq!(k("json.decoder.JSONDecodeError: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"), Exception);
        assert_eq!(k("ValueError: quantity must be positive"), Exception);
        let py = parse("INFO:shop.orders:placing order 7");
        assert_eq!((py.level, py.logger, py.message), (Some(Level::Info), Some("orders"), "placing order 7"));
        let py = parse("2026-11-27 10:00:00,123 - shop.orders - WARNING - low stock");
        assert_eq!((py.time, py.level, py.logger, py.message), (Some("10:00:00,123"), Some(Level::Warn), Some("orders"), "low stock"));
        // Node / TypeScript
        assert_eq!(k("TypeError: Cannot read properties of undefined (reading 'q')"), Exception);
        assert_eq!(k("    at price (/work/shop/c.js:1:32)"), Frame { app: true });
        assert_eq!(k("    at Object.<anonymous> (/work/shop/c.js:2:1)"), Frame { app: true }, "the module's top level is your code");
        assert_eq!(k("    at Module._compile (node:internal/modules/cjs/loader:1968:14)"), Frame { app: false });
        assert_eq!(k("    at Layer.handle (/app/node_modules/express/lib/router/layer.js:95:5)"), Frame { app: false });
        assert_eq!(frame_family("    at Module._compile (node:internal/modules/cjs/loader:1968:14)"), Some("node"));
        assert_eq!(frame_family("    at Layer.handle (/app/node_modules/express/lib/router/layer.js:95:5)"), Some("express"));
        assert_eq!(frame_family("    at x (/app/node_modules/@nestjs/core/router.js:1:1)"), Some("@nestjs/core"));
        let pino = parse(r#"{"level":30,"time":1795663730703,"pid":7,"name":"orders","msg":"placing order 7"}"#);
        assert_eq!((pino.level, pino.logger, pino.message, pino.epoch_ms), (Some(Level::Info), Some("orders"), "placing order 7", Some(1_795_663_730_703)));
        // Rust
        assert_eq!(k("thread 'main' (32656287) panicked at c.rs:1:30:"), Exception);
        assert_eq!(k("thread 'main' panicked at src/main.rs:3:5:"), Exception);
        assert_eq!(k("stack backtrace:"), Exception);
        assert_eq!(k("   0: __rustc::rust_begin_unwind"), Frame { app: false });
        assert_eq!(k("   2: core::panicking::panic_bounds_check"), Frame { app: false });
        assert_eq!(k("   3: shop::price"), Frame { app: true });
        assert_eq!(k("             at ./src/pricing.rs:1:30"), Frame { app: true });
        assert_eq!(k("             at /rustc/0ef1bc38/library/core/src/panicking.rs:80:14"), Frame { app: false });
        assert_eq!(k("   5: <fn() as core::ops::function::FnOnce<()>>::call_once"), Frame { app: false });
        assert_eq!(frame_family("             at /rustc/0ef1bc38/library/core/src/panicking.rs:80:14"), Some("std"));
        assert_eq!(frame_family("             at /Users/x/.cargo/registry/src/index.crates.io-6f17d22bba15001f/tokio-1.40.0/src/runtime.rs:1:1"), Some("tokio"));
        let tr = parse("2026-11-27T03:00:00.123456Z  INFO shop::orders: placing order 7");
        assert_eq!((tr.level, tr.logger, tr.message), (Some(Level::Info), Some("orders"), "placing order 7"));
        let el = parse("[2026-11-27T03:00:00Z WARN  shop::orders] low stock");
        assert_eq!((el.level, el.logger, el.message), (Some(Level::Warn), Some("orders"), "low stock"));
        // Go
        assert_eq!(k("panic: runtime error: index out of range [3] with length 1"), Exception);
        assert_eq!(k("goroutine 1 [running]:"), Exception);
        assert_eq!(k("main.price(...)"), Frame { app: true });
        assert_eq!(k("\t/work/shop/main.go:4 +0x1d"), Frame { app: true });
        assert_eq!(k("\t/usr/local/go/src/runtime/proc.go:283 +0x28"), Frame { app: false });
        assert_eq!(k("\t/Users/x/go/pkg/mod/github.com/gin-gonic/gin@v1.10.0/context.go:185 +0x2f"), Frame { app: false });
        assert_eq!(frame_family("\t/Users/x/go/pkg/mod/github.com/gin-gonic/gin@v1.10.0/context.go:185 +0x2f"), Some("gin"));
        let sl = parse(r#"time=2026-11-27T10:00:00.000+07:00 level=WARN msg="low stock" sku=KB-01"#);
        assert_eq!((sl.level, sl.message, sl.time), (Some(Level::Warn), r#""low stock" sku=KB-01"#, Some("10:00:00.000")));
        // Swift
        assert_eq!(k("Swift/ContiguousArrayBuffer.swift:692: Fatal error: Index out of range"), Exception);
        assert_eq!(k("Fatal error: Unexpectedly found nil while unwrapping an Optional value"), Exception);
        assert_eq!(k("0   ShopApp                             0x0000000100003f2c main + 44"), Frame { app: true });
        assert_eq!(k("1   libswiftCore.dylib                  0x000000019c1b2c8c $ss17_assertionFailure + 172"), Frame { app: false });
        let sw = parse("2026-11-27T10:00:00+0700 info ShopApp : placing order 7");
        assert_eq!((sw.level, sw.logger, sw.message), (Some(Level::Info), Some("ShopApp"), "placing order 7"));
        // Runtime frames get badge "1" like the JDK and .NET.
        for f in ["node", "python", "go", "std", "swift", "jdk", "dotnet"] {
            assert!(is_runtime_family(f), "{f}");
        }
    }
}

#[cfg(test)]
mod speed {
    /// `cargo test --release --lib logfmt::speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn parse_50k_lines() {
        let line = "order-service-1  | 2026-11-26T08:24:29.326+07:00  INFO [4bf92f3577b34da6a3ce929d0e0e4736] 1 --- [order-service] [nio-8080-exec-1] c.a.s.order.OrderController              : Placing order for customer 7";
        let t = std::time::Instant::now();
        let mut n = 0;
        for _ in 0..50_000 {
            n += super::parse(&super::strip_ansi(line)).message.len();
        }
        let e = t.elapsed();
        println!("50000 lines: {:?} total, {:?} per line ({n})", e, e / 50_000);
    }

    /// Purpose: a build's output reads by what it says, not by its pipe —
    /// running is good, an error is an error, a warning a warning; a
    /// compiler's quoted source keeps its line number and its carets.
    /// Input: cargo's and rustc's own lines, as they were all shown red with
    /// `58` in the service column. Expected: the values below.
    #[test]
    fn build_output_reads_by_what_it_says() {
        use super::{Kind, Level, outcome, parse};
        assert_eq!(outcome("   Compiling kernway-studio v0.1.0 (/x)"), Some(true));
        assert_eq!(outcome("    Finished `release` profile [optimized] target(s) in 4m 09s"), Some(true));
        assert_eq!(outcome("Running late today"), None, "a sentence is not cargo's column");
        assert_eq!((outcome("[task #2] exited: exit status: 0"), outcome("[task] exited: exit status: 101")), (Some(true), Some(false)));
        assert_eq!((outcome("test a::b ... ok"), outcome("test a::b ... FAILED"), outcome("test result: FAILED. 1 passed")), (Some(true), Some(false), Some(false)));
        assert_eq!(parse("error[E0277]: `Binary` doesn't implement `Debug`").level, Some(Level::Error));
        assert_eq!(parse("warning: constant `SLICE` is never used").level, Some(Level::Warn));
        let src = parse("58 | pub(crate) const SLICE: usize = 10_000;");
        assert_eq!((src.service, src.level, src.message), (None, None, "58 | pub(crate) const SLICE: usize = 10_000;"));
        assert_eq!(parse("   |                  ^^^^^").message, "   |                  ^^^^^");
        assert_eq!(parse("  --> re/src/decomp/os/mod.rs:58:18").level, None);
        assert_eq!(parse("[task #2] exited: exit status: 0").kind, Kind::Kernway);
    }

}
