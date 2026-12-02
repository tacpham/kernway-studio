//! Panics are written down: `<config>/kernway/crash.log` gets the message, where
//! it happened, the thread and a backtrace, newest last (the file is kept under
//! about 1 MB). A kernway started from the Dock / Finder has no terminal, so
//! without this a panic would leave no trace at all.

use std::io::Write;

/// The crash log's path.
pub fn path() -> Option<std::path::PathBuf> {
    crate::settings::config_dir().map(|d| d.join("crash.log"))
}

/// Install the panic hook (the default hook still prints to stderr).
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write(info);
        default(info);
    }));
}

fn write(info: &std::panic::PanicHookInfo<'_>) {
    let Some(p) = path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // Keep it small: start over past 1 MB.
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::remove_file(&p);
    }
    let msg = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_else(|| "(no message)".into());
    let at = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
    let thread = std::thread::current().name().unwrap_or("?").to_string();
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    crate::applog::panic(&format!("{msg} at {at} (thread '{thread}'; backtrace in crash.log)"));
    let bt = std::backtrace::Backtrace::force_capture();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "=== kernway {} panicked (unix time {secs}) on thread '{thread}' at {at}\n{msg}\n{bt}\n", env!("CARGO_PKG_VERSION"));
    }
}
