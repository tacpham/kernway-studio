//! The UI log: what the person did and what the app did about it, written to
//! `<config>/kernway/logs/ui.log` while kernway is being tested by its users.
//!
//! A bug report like "I pressed Ctrl+Shift+F and it froze" needs the steps
//! that led there and how long the UI thread was stuck. So this records:
//!
//! - every click on a widget, in the main window and in dialogs (label and
//!   kind, from egui's own accessibility events — no widget logs itself);
//! - dialogs opening and closing, and the button that closed them;
//! - MCP tool calls (the tool and whether it succeeded — never its
//!   arguments, which can carry passwords);
//! - **stalls**: a watchdog thread notices when a frame has been running for
//!   more than 3 s (the UI is frozen: "Not Responding" on Windows) and writes
//!   it down with the last action, while it happens; slow frames (> 0.5 s)
//!   are written when they end.
//!
//! Nothing leaves the machine. The file starts over past 5 MB (the previous
//! one is kept as `ui.log.1`). Set `KERNWAY_UI_LOG=0` to turn it off.

use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct State {
    file: Option<std::fs::File>,
    /// When the frame being drawn started (None between frames).
    frame_start: Option<Instant>,
    /// The stall being reported (written once, then its end).
    stalled: bool,
    /// The last thing logged as an action, for stall lines.
    last_action: String,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

const STALL: Duration = Duration::from_secs(3);
const SLOW_FRAME: Duration = Duration::from_millis(500);
const MAX_SIZE: u64 = 5 << 20;

/// The log's path.
pub fn path() -> Option<std::path::PathBuf> {
    crate::settings::config_dir().map(|d| d.join("logs").join("ui.log"))
}

/// Open the log and start the stall watchdog (once, at startup).
pub fn init() {
    if std::env::var("KERNWAY_UI_LOG").is_ok_and(|v| v == "0") {
        return;
    }
    let Some(p) = path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > MAX_SIZE) {
        let _ = std::fs::rename(&p, p.with_extension("log.1"));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&p).ok();
    {
        let mut s = STATE.lock().unwrap();
        if s.is_some() {
            return;
        }
        *s = Some(State { file, frame_start: None, stalled: false, last_action: String::new() });
    }
    write_line("start", &format!("{} {} on {} {}", crate::brand::name(), env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH));
    std::thread::Builder::new().name("ui-log-watchdog".into()).spawn(|| watchdog(Duration::from_millis(500))).ok();
}

/// Every `tick`: a frame running for longer than STALL is written down once
/// (while it is still stuck). Ends when the log is closed.
fn watchdog(tick: Duration) {
    loop {
        std::thread::sleep(tick);
        let mut g = STATE.lock().unwrap();
        let Some(s) = g.as_mut() else { return };
        if let Some(t) = s.frame_start
            && !s.stalled
            && t.elapsed() > STALL
        {
            s.stalled = true;
            let line = format!("UI thread stuck for {:.1} s (the window does not respond); last action: {}", t.elapsed().as_secs_f32(), s.last_action);
            write_to(s, "STALL", &line);
        }
    }
}

fn write_to(s: &mut State, kind: &str, text: &str) {
    if let Some(f) = s.file.as_mut() {
        let _ = writeln!(f, "{} {kind:<7} {text}", crate::logfmt::fmt_local(crate::logfmt::now_ms(), true));
    }
}

fn write_line(kind: &str, text: &str) {
    if let Some(s) = STATE.lock().unwrap().as_mut() {
        write_to(s, kind, text);
    }
}

/// Something the person did (a click, a key, a dialog button): logged and
/// remembered as the last action for a stall line.
pub fn action(kind: &str, text: &str) {
    if let Some(s) = STATE.lock().unwrap().as_mut() {
        s.last_action = format!("{kind} {text}");
        write_to(s, kind, text);
    }
}

/// Something the app did or noticed (a dialog opened, an MCP call ended).
pub fn event(kind: &str, text: &str) {
    write_line(kind, text);
}

/// A frame starts (the watchdog measures from here).
pub fn frame_begin() {
    if let Some(s) = STATE.lock().unwrap().as_mut() {
        s.frame_start = Some(Instant::now());
    }
}

/// The frame ended: a slow one, or the end of a stall, is written down.
pub fn frame_end() {
    if let Some(s) = STATE.lock().unwrap().as_mut()
        && let Some(t) = s.frame_start.take()
    {
        let took = t.elapsed();
        if s.stalled {
            s.stalled = false;
            let line = format!("the UI responds again after {:.1} s", took.as_secs_f32());
            write_to(s, "STALL", &line);
        } else if took > SLOW_FRAME {
            let line = format!("frame took {} ms; last action: {}", took.as_millis(), s.last_action);
            write_to(s, "SLOW", &line);
        }
    }
}

/// The clicks egui recorded in this frame of `ctx`'s current viewport
/// (`place`: "main" or a dialog's title).
pub fn clicks(ctx: &egui::Context, place: &str) {
    if STATE.lock().unwrap().is_none() {
        return;
    }
    let events = ctx.output(|o| o.events.clone());
    // A menu row and the widget drawn inside it both report the one click:
    // written once (labels compared without their padding).
    let mut seen: Vec<String> = vec![];
    for e in events {
        let (what, info) = match &e {
            egui::output::OutputEvent::Clicked(i) => ("click", i),
            egui::output::OutputEvent::DoubleClicked(i) => ("dclick", i),
            _ => continue,
        };
        let label = info.label.as_deref().unwrap_or("").replace('\n', " ").trim().to_string();
        if seen.contains(&label) {
            continue;
        }
        seen.push(label.clone());
        let off = if info.enabled { "" } else { " (disabled)" };
        action(what, &format!("[{place}] {:?} \"{label}\"{off}", info.role));
    }
}

/// MCP tools worth a line: the ones that change something (Edit / Run risk).
/// Reads (state, screenshots, file contents) come many times a second from a
/// driving agent and would bury the person's own actions.
pub fn mcp_worth_logging(tool: &str) -> bool {
    crate::automation::find(tool).is_none_or(|t| t.risk != crate::automation::Risk::Read)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: a frozen UI leaves a trace while it is frozen, and a slow
    /// frame is noted when it ends. Input: the log on a scratch config dir;
    /// a click; a frame held for 3.6 s; a frame of 0.6 s. Expected: the file
    /// has the click, a STALL line naming the click as the last action, the
    /// "responds again" line, and a SLOW line.
    #[test]
    fn a_stalled_frame_is_written_down_while_it_lasts() {
        let dir = std::env::temp_dir().join(format!("kw-uilog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = std::fs::OpenOptions::new().create(true).append(true).open({
            std::fs::create_dir_all(&dir).unwrap();
            dir.join("ui.log")
        });
        *STATE.lock().unwrap() = Some(State { file: file.ok(), frame_start: None, stalled: false, last_action: String::new() });
        // The watchdog, as init() starts it (init needs the real config dir).
        std::thread::spawn(|| watchdog(Duration::from_millis(200)));
        action("click", "[main] Button \"Find in Files…\"");
        frame_begin();
        std::thread::sleep(Duration::from_millis(3600));
        frame_end();
        frame_begin();
        std::thread::sleep(Duration::from_millis(600));
        frame_end();
        *STATE.lock().unwrap() = None;
        let text = std::fs::read_to_string(dir.join("ui.log")).unwrap();
        assert!(text.contains("click   [main] Button \"Find in Files…\""), "{text}");
        assert!(text.contains("STALL   UI thread stuck for") && text.contains("last action: click [main] Button \"Find in Files…\""), "{text}");
        assert!(text.contains("the UI responds again after"), "{text}");
        assert!(text.contains("SLOW    frame took"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
