//! Each run's output kept as a file: `<config>/kernway/logs/runs/<project>/`
//! (a folder per project), one file per task (Run Task…, run_build,
//! run_task), per debug session, and for
//! program output that comes with neither. The console keeps 50 000 lines in
//! memory and forgets them with the project; these files stay, so two test
//! runs can be compared afterwards — and opened again from the Run window's
//! Logs view (kernlog.rs), newest first.
//!
//! The lines are written by the console buffer itself ([`ConsoleBuf::push`]),
//! the one place all of them pass. The newest [`KEEP`] files of each project
//! are kept.

use crate::console::ConsoleBuf;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Files kept (the oldest go when a run starts).
const KEEP: usize = 100;

/// The folder of a project's runs: `runs/shop-1a2b3c` (its folder's name and
/// a hash of its path: two projects named alike stay apart).
pub fn dir(project: Option<&Path>) -> Option<PathBuf> {
    let runs = crate::applog::path()?.parent()?.join("runs");
    Some(match project {
        None => runs.join("_no-project"),
        Some(p) => {
            // FNV-1a: the same folder in every kernway version.
            let h = p.to_string_lossy().bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193));
            let name: String = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().chars().map(|c| if c.is_alphanumeric() || "-_.".contains(c) { c } else { '_' }).take(40).collect();
            runs.join(format!("{name}-{:06x}", h & 0xff_ffff))
        }
    })
}

/// The kinds of runs, as their files name them.
pub const TASK: &str = "task";
pub const DEBUG: &str = "debug";
pub const OUTPUT: &str = "output";

/// A run's file name: `2026-12-03_05-31-04-task.log` (sorts by time; what
/// ran is the file's first line, see [`label`]).
fn file_name(kind: &str) -> String {
    let stamp = crate::logfmt::fmt_local(crate::logfmt::now_ms(), true);
    let stamp: String = stamp.chars().take(19).map(|c| match c {
        ' ' => '_',
        ':' => '-',
        c => c,
    }).collect();
    format!("{stamp}-{kind}.log")
}

/// Start a new file for a run (`kind`: [`TASK`], [`DEBUG`], [`OUTPUT`]);
/// the one being written ends. None: it could not be made (the run goes on).
pub fn begin(buf: &Mutex<ConsoleBuf>, project: Option<&Path>, kind: &str) -> Option<PathBuf> {
    end(buf);
    let dir = dir(project)?;
    std::fs::create_dir_all(&dir).ok()?;
    prune(&dir, KEEP.saturating_sub(1));
    // Two runs in one second: `…-task-2.log`.
    let mut path = dir.join(file_name(kind));
    for n in 2.. {
        if !path.exists() {
            break;
        }
        let stem = file_name(kind).trim_end_matches(".log").to_string();
        path = dir.join(format!("{stem}-{n}.log"));
    }
    let f = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok()?;
    let mut b = buf.lock().unwrap();
    b.record = Some(std::io::BufWriter::new(f));
    b.record_bytes = 0;
    Some(path)
}

/// Is a file being written?
pub fn recording(buf: &Mutex<ConsoleBuf>) -> bool {
    buf.lock().unwrap().record.is_some()
}

/// The file being written ends (the run ended, the project closes).
pub fn end(buf: &Mutex<ConsoleBuf>) {
    if let Some(mut w) = buf.lock().unwrap().record.take() {
        use std::io::Write;
        let _ = w.flush();
    }
}

/// What was written so far goes to the disk (every frame), so the Logs
/// view and other programs see it.
pub fn flush(buf: &Mutex<ConsoleBuf>) {
    if let Some(w) = buf.lock().unwrap().record.as_mut() {
        use std::io::Write;
        let _ = w.flush();
    }
}

/// A project's runs' files, newest first.
pub fn list(project: Option<&Path>) -> Vec<PathBuf> {
    let Some(dir) = dir(project) else { return vec![] };
    list_in(&dir)
}

fn list_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "log")).collect()).unwrap_or_default();
    // The names start with the time: by name is by time.
    v.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    v
}

/// Keep the newest `keep` files of `dir`.
fn prune(dir: &Path, keep: usize) {
    for old in list_in(dir).into_iter().skip(keep) {
        let _ = std::fs::remove_file(old);
    }
}

/// "2026-12-03 05:31:04 · task · mvn test" for a run's file: the time and
/// kind from its name, what ran from its first line (`$ mvn test`,
/// `[debug] starting "Shop"`). Kept once read: a file's first line stays.
pub fn label(p: &Path) -> String {
    static SEEN: Mutex<Option<std::collections::HashMap<PathBuf, String>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(l) = seen.get_or_insert_default().get(p) {
        return l.clone();
    }
    let name = p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (when, kind) = match (name.get(..19), name.get(20..)) {
        (Some(stamp), Some(kind)) if stamp.as_bytes().get(10) == Some(&b'_') => {
            let (d, t) = stamp.split_once('_').unwrap_or((stamp, ""));
            (format!("{d} {}", t.replace('-', ":")), kind.to_string())
        }
        _ => return name,
    };
    let what = first_line(p).map(|l| what_ran(&l)).unwrap_or_default();
    let l = if what.is_empty() { format!("{when} · {kind}") } else { format!("{when} · {kind} · {what}") };
    // A file still empty (its run just began) is read again next time.
    if !what.is_empty() {
        seen.get_or_insert_default().insert(p.to_path_buf(), l.clone());
    }
    l
}

/// The first line of a file (its first 1 KB).
fn first_line(p: &Path) -> Option<String> {
    use std::io::Read;
    let mut b = vec![0; 1024];
    let n = std::fs::File::open(p).ok()?.read(&mut b).ok()?;
    let text = String::from_utf8_lossy(&b[..n]).into_owned();
    text.lines().next().map(String::from)
}

/// What a run's first line says ran: `$ mvn test` → `mvn test`, `[debug]
/// starting "Shop"` → `Shop`; the time kernway put before it left out.
fn what_ran(line: &str) -> String {
    let l = line.trim();
    // `2026-12-03 05:44:55.928 ` (23 characters and a space).
    let l = if l.len() > 24 && l.as_bytes()[4] == b'-' && l.as_bytes()[13] == b':' { &l[24..] } else { l };
    let l = l.strip_prefix("$ ").or_else(|| l.strip_prefix("[debug] starting ").map(|n| n.trim_matches('"'))).unwrap_or(l);
    match l.char_indices().nth(60) {
        Some((i, _)) => format!("{}…", &l[..i]),
        None => l.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: a run's file has a short name (time and kind), the list
    /// labels it with what ran (from its first line), and the list is newest
    /// first with the oldest pruned.
    /// Input: a name; first lines of a task and a debug session; three files
    /// in a scratch folder, pruned to two. Expected: `<time>-task.log`; labels
    /// with time, kind and command; the two newest kept, newest first.
    #[test]
    fn runs_files_are_named_by_time_and_listed_newest_first() {
        let n = file_name(TASK);
        assert!(n.ends_with("-task.log") && n.len() == "2026-12-03_05-31-04-task.log".len(), "{n}");
        assert_eq!(n.as_bytes()[10], b'_');
        assert!(!n.contains(':') && !n.contains(' '), "{n}");
        assert_eq!(what_ran("2026-12-03 05:44:55.928 $ mvn -q test"), "mvn -q test");
        assert_eq!(what_ran("2026-12-03 05:44:55.928 [debug] starting \"Shop\""), "Shop");
        let tmp = std::env::temp_dir().join(format!("kw-runs-label-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let f = tmp.join("2026-12-03_05-31-04-task.log");
        std::fs::write(&f, "2026-12-03 05:31:04.100 $ mvn test\nBUILD SUCCESS\n").unwrap();
        assert_eq!(label(&f), "2026-12-03 05:31:04 · task · mvn test");
        let _ = std::fs::remove_dir_all(&tmp);
        // A folder per project: by name, and apart when two have the same name.
        let (a, b) = (dir(Some(Path::new("/w/shop"))).unwrap(), dir(Some(Path::new("/x/shop"))).unwrap());
        let an = a.file_name().unwrap().to_string_lossy().into_owned();
        assert!(an.starts_with("shop-") && an.len() == 11 && a != b, "{a:?} {b:?}");
        let dir = std::env::temp_dir().join(format!("kw-runs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for s in ["2026-12-01_10-00-00-task.log", "2026-12-03_09-00-00-debug.log", "2026-12-02_10-00-00-task.log"] {
            std::fs::write(dir.join(s), "x\n").unwrap();
        }
        prune(&dir, 2);
        let names: Vec<String> = list_in(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["2026-12-03_09-00-00-debug.log", "2026-12-02_10-00-00-task.log"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Purpose: the console writes every line of a run to its file, and
    /// stops at the size limit with one note. Input: a buffer recording to a
    /// scratch file; lines with and without a time of their own, a stack
    /// frame. Expected: all in the file; those without a time get the time
    /// they came, the others are unchanged.
    #[test]
    fn the_console_writes_a_runs_lines_to_its_file() {
        let p = std::env::temp_dir().join(format!("kw-run-rec-{}.log", std::process::id()));
        let buf = Mutex::new(ConsoleBuf::default());
        buf.lock().unwrap().record = Some(std::io::BufWriter::new(std::fs::File::create(&p).unwrap()));
        buf.lock().unwrap().push(crate::console::Stream::Info, "$ mvn test".into());
        buf.lock().unwrap().push(crate::console::Stream::Out, "BUILD SUCCESS".into());
        buf.lock().unwrap().push(crate::console::Stream::Out, "2026-12-03T05:00:01.000Z  INFO 1 --- [main] c.a.Shop : Started".into());
        buf.lock().unwrap().push(crate::console::Stream::Err, "\tat com.acme.Shop.main(Shop.java:9)".into());
        buf.lock().unwrap().push(crate::console::Stream::Out, "order-service | started".into());
        assert_eq!(buf.lock().unwrap().services, ["order-service"], "the services it saw");
        end(&buf);
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        // Lines without a time get the time they came; the others stay as they are.
        assert_eq!(lines.len(), 5, "{text}");
        // A service's line: the time after its prefix, so the file keeps the service.
        assert!(lines[4].starts_with("order-service | 2026-") || lines[4].starts_with("order-service | 20"), "{text}");
        let svc = crate::logfmt::parse(lines[4]);
        assert_eq!((svc.service, svc.epoch_ms.is_some()), (Some("order-service"), true), "{text}");
        assert!(lines[0].ends_with(" $ mvn test") && lines[1].ends_with(" BUILD SUCCESS"), "{text}");
        assert!(crate::logfmt::parse(lines[1]).epoch_ms.is_some(), "a time the console reads: {text}");
        assert_eq!(lines[2], "2026-12-03T05:00:01.000Z  INFO 1 --- [main] c.a.Shop : Started");
        assert_eq!(lines[3], "\tat com.acme.Shop.main(Shop.java:9)");
        let _ = std::fs::remove_file(p);
    }
}
