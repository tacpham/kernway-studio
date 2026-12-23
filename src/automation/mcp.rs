//! `kernway mcp` — a Model Context Protocol server over stdio.
//!
//! MCP clients (Claude Code, Claude Desktop, other agents) start this process
//! and talk JSON-RPC 2.0, one message per line. We implement the small subset
//! tools need: `initialize`, `tools/list`, `tools/call`, `ping`.
//!
//! `tools/list` is generated from [`super::registry`]; `tools/call` is
//! forwarded to the kernway window that has the agent's project open (or the
//! one a call names with `project`, [`super::server::reach`]). If none has
//! it, a window is started on it (the user then watches the agent work).
//! stdout carries only protocol messages; diagnostics go to stderr.

use super::{Risk, registry, server};
use serde_json::{Value as J, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const INSTRUCTIONS: &str = "kernway is a code editor with a multi-language debugger (Java via built-in JDWP, \
C#, Python, Go, C/C++/Rust via DAP adapters). The tools drive the user's open kernway window: start with app_state. \
Typical debugging loop: debug_configs → breakpoint_set (conditions/logpoints supported) → debug_start → trigger the code \
(run_task e.g. curl) → wait_for_stop → stack_trace / variables / evaluate → debug_step or debug_continue. \
Paths are absolute or relative to the open project folder. dap_request gives raw DAP access (disassemble, readMemory…).";

fn reply(out: &mut impl Write, id: &J, result: J) {
    let _ = writeln!(out, "{}", json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    let _ = out.flush();
}

fn error(out: &mut impl Write, id: &J, code: i64, message: &str) {
    let _ = writeln!(out, "{}", json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
    let _ = out.flush();
}

/// Told with every run-level tool. Not "requires approval" each time: once
/// the person clicked Allow in a project, later actions there run without
/// asking — an agent that tells the person "you will have to approve each
/// command" when nothing is asked misleads them, and stops using the tool.
pub const RUN_NOTE: &str = " Starts something: the first time in a project the kernway window asks the person (\"Allow agent action?\"); once they allowed it there, later actions run without asking (an agent in auto mode is never asked). app_state's agent_actions_allowed says whether this window will ask — do not tell the person they must approve each call.";

pub fn tools_list() -> J {
    let tools: Vec<J> = registry()
        .into_iter()
        .map(|t| {
            let mut d = t.description.to_string();
            let mut params = t.params.clone();
            if let Some(o) = params.as_object_mut() {
                let props = o.entry("properties").or_insert_with(|| json!({}));
                if let Some(props) = props.as_object_mut() {
                    props.insert(PROJECT.into(), json!({ "type": "string", "description": "Folder of the project whose kernway window runs this (default: the agent's own folder). A window is opened on it if none has it open." }));
                }
            }
            if t.risk == Risk::Run {
                d.push_str(RUN_NOTE);
            }
            json!({
                "name": t.name,
                "description": d,
                "inputSchema": params,
                "annotations": { "readOnlyHint": t.risk == Risk::Read, "destructiveHint": t.risk == Risk::Run, "openWorldHint": false },
            })
        })
        .collect();
    json!({ "tools": tools })
}

/// The app bundle the executable is in (`…/X.app/Contents/MacOS/kernway` →
/// `…/X.app`), if it is in one.
pub(crate) fn app_bundle(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let is_app = macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && app.extension()? == "app";
    is_app.then(|| app.to_path_buf())
}

/// How to start a window, on `folder` if given: `(program, arguments)`.
/// On macOS an app in a bundle is opened through Launch Services (`open`),
/// as the Dock does: started as a plain child of this bridge, it ran with no
/// window (not a registered app, not brought to the front) and a later
/// `open` of the same bundle did not reach it either — seen after an
/// install, while agents kept calling. A window on a folder is a new one
/// (`-n`): without it `open` only brings the running app to the front.
fn start_command(exe: &Path, folder: Option<&Path>) -> (PathBuf, Vec<PathBuf>) {
    match app_bundle(exe) {
        Some(app) if cfg!(target_os = "macos") => {
            let args = match folder {
                Some(f) => vec!["-n".into(), app, "--args".into(), f.into()],
                None => vec![app],
            };
            ("/usr/bin/open".into(), args)
        }
        _ => (exe.into(), folder.map(PathBuf::from).into_iter().collect()),
    }
}

fn start_window(exe: &Path, folder: Option<&Path>) -> std::io::Result<()> {
    use std::process::Stdio;
    let (program, args) = start_command(exe, folder);
    studio_sys::process::command(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ())
}

/// The argument every tool takes here: the project whose window runs it.
const PROJECT: &str = "project";

/// The project a call is about: the one it names (taken out of the tool's
/// arguments; relative to the agent's folder), else the agent's own folder.
fn target(args: &mut J, cwd: Option<&Path>) -> Option<PathBuf> {
    match args.as_object_mut().and_then(|a| a.remove(PROJECT)).as_ref().and_then(J::as_str) {
        Some(p) => Some(cwd.map(|c| c.join(p)).unwrap_or_else(|| p.into())),
        None => cwd.map(Path::to_path_buf),
    }
}

#[cfg(test)]
mod start_tests {
    use super::app_bundle;
    use std::path::Path;

    /// Purpose: the bridge opens the app the Dock's way when it is one.
    /// Input: the binary inside an .app, and a bare binary (cargo run).
    /// Expected: the bundle for the first; none for the second.
    #[test]
    fn the_app_bundle_is_found_from_its_binary() {
        assert_eq!(app_bundle(Path::new("/Applications/Kernway Studio.app/Contents/MacOS/kernway")).as_deref(), Some(Path::new("/Applications/Kernway Studio.app")));
        assert_eq!(app_bundle(Path::new("/Users/me/kernway/target/debug/kernway")), None);
    }

    /// Purpose: a window started for a project opens that project, beside
    /// the windows already running (`open` without -n only brings the
    /// running app to the front: the call then went to another project).
    /// Input: the app and a bare binary, with a folder and without.
    /// Expected: the app through `open -n … --args <folder>` (macOS), the
    /// binary with the folder; with no folder, nothing added.
    #[test]
    fn a_window_is_started_on_the_callers_project() {
        let app = Path::new("/Applications/Kernway Studio.app/Contents/MacOS/kernway");
        let bare = Path::new("/k/target/debug/kernway");
        let on = Some(Path::new("/w/joy-pos"));
        if cfg!(target_os = "macos") {
            assert_eq!(super::start_command(app, on), ("/usr/bin/open".into(), vec!["-n".into(), "/Applications/Kernway Studio.app".into(), "--args".into(), "/w/joy-pos".into()]));
            assert_eq!(super::start_command(app, None), ("/usr/bin/open".into(), vec!["/Applications/Kernway Studio.app".into()]));
        }
        assert_eq!(super::start_command(bare, on), (bare.into(), vec!["/w/joy-pos".into()]));
        assert_eq!(super::start_command(bare, None), (bare.into(), vec![]));
    }

    /// Purpose: an agent can name the project whose window runs its call
    /// (one working in kernway-ui could not reach joy-pos's window), and the
    /// tool itself never sees that choice. Input: a call naming a project,
    /// absolute and relative, and one naming none. Expected: the named
    /// folder (relative to the agent's own), removed from the arguments;
    /// with none, the agent's own folder.
    #[test]
    fn a_call_may_name_its_project() {
        use serde_json::json;
        let cwd = Some(Path::new("/w/kernway-ui"));
        let mut a = json!({ "project": "/w/joy-pos", "path": "x" });
        assert_eq!(super::target(&mut a, cwd).as_deref(), Some(Path::new("/w/joy-pos")));
        assert_eq!(a, json!({ "path": "x" }), "the tool gets its own arguments only");
        let mut a = json!({ "project": "../joy-pos" });
        assert_eq!(super::target(&mut a, cwd).as_deref(), Some(Path::new("/w/kernway-ui/../joy-pos")));
        let mut a = json!({ "path": "x" });
        assert_eq!(super::target(&mut a, cwd).as_deref(), cwd);
        assert_eq!(super::target(&mut json!({}), None), None);
    }
}

/// Longest wait for a window being started to answer.
const START_WAIT: Duration = Duration::from_secs(60);

/// Forward to the window that has the call's project open ([`target`]),
/// starting one on it if none has (beside the windows already running);
/// with no project, to the window used last, starting kernway if none runs.
fn call_window(tool: &str, args: &J) -> Result<J, String> {
    let mut args = args.clone();
    let cwd = std::env::current_dir().ok();
    let project = target(&mut args, cwd.as_deref()).map(|p| crate::workspace::real(&p));
    let auto = server::auto_from_env();
    let deadline = Instant::now() + START_WAIT;
    let mut opened = false;
    loop {
        let folder = match server::reach(project.as_deref(), tool, &args, auto) {
            server::Reach::Answered(r) => return r,
            server::Reach::NoWindow(folder) => folder,
        };
        // One that is starting (opened by the person, or by another agent's
        // call a moment ago) is waited for; only the caller that claims the
        // start opens the window.
        if !opened && !server::someone_starting() && server::claim_start() {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            start_window(&exe, folder.as_deref()).map_err(|e| format!("could not start kernway: {e}"))?;
            opened = true;
        }
        if Instant::now() >= deadline {
            return Err(match folder {
                Some(f) => format!("no kernway window has {} open, and none opened on it in {} s", f.display(), START_WAIT.as_secs()),
                None => "kernway is not running".into(),
            });
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Tool result → MCP content (screenshots become image content).
pub fn to_content(result: Result<J, String>) -> J {
    match result {
        Ok(v) => {
            if let Some(png) = v["png_base64"].as_str() {
                // (A module's picture says what it is: a video frame, a diagram.)
                let text = v["note"].as_str().map(str::to_string).unwrap_or_else(|| format!("{}×{} screenshot of the kernway window", v["width"], v["height"]));
                let note = json!({ "type": "text", "text": text });
                return json!({ "content": [note, { "type": "image", "data": png, "mimeType": "image/png" }], "isError": false });
            }
            let text = serde_json::to_string_pretty(&v).unwrap_or_default();
            json!({ "content": [{ "type": "text", "text": text }], "isError": false })
        }
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}

pub fn serve_stdio() {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<J>(&line) else { continue };
        let id = msg.get("id").cloned();
        let method = msg["method"].as_str().unwrap_or("");
        let Some(id) = id else { continue }; // notifications (initialized, cancelled…)
        match method {
            "initialize" => {
                let version = msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18");
                reply(
                    &mut out,
                    &id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": { "listChanged": false } },
                        "serverInfo": { "name": "kernway", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": INSTRUCTIONS,
                    }),
                );
            }
            "ping" => reply(&mut out, &id, json!({})),
            "tools/list" => reply(&mut out, &id, tools_list()),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or("");
                let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
                if super::find(name).is_none() {
                    reply(&mut out, &id, to_content(Err(super::unknown(name))));
                    continue;
                }
                reply(&mut out, &id, to_content(call_window(name, &args)));
            }
            _ => error(&mut out, &id, -32601, &format!("method not found: {method}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_mapping() {
        crate::modules::register_builtin_tools(); // run_task etc. come from the run module
        let ok = to_content(Ok(json!({ "state": "paused" })));
        assert_eq!(ok["isError"], false);
        assert!(ok["content"][0]["text"].as_str().unwrap().contains("paused"));
        let img = to_content(Ok(json!({ "png_base64": "AAAA", "width": 10, "height": 5 })));
        assert_eq!(img["content"][1]["type"], "image");
        assert!(img["content"][0]["text"].as_str().unwrap().contains("screenshot of the kernway window"));
        // A module's picture says what it is.
        let frame = to_content(Ok(json!({ "png_base64": "AAAA", "width": 10, "height": 5, "note": "frame at 1.50s" })));
        assert_eq!((frame["content"][0]["text"].as_str(), frame["content"][1]["type"].as_str()), (Some("frame at 1.50s"), Some("image")));
        assert_eq!(to_content(Err("nope".into()))["isError"], true);
        let list = tools_list();
        let run = list["tools"].as_array().unwrap().iter().find(|t| t["name"] == "run_task").unwrap();
        assert_eq!(run["annotations"]["destructiveHint"], true);
        // Purpose: what agents read about asking matches what kernway does —
        // asked once per project, then not; agents read it in app_state. The old text ("Requires the user's
        // approval") made an agent tell the person "you must approve each
        // command" while nothing was asked (run_task answered in 2 ms).
        let d = run["description"].as_str().unwrap();
        assert!(d.contains("Allow agent action?") && d.contains("agent_actions_allowed") && d.contains("do not tell the person they must approve each call"), "{d}");
        assert!(!d.contains("Requires the user's approval"), "{d}");
        // Every tool can be sent to a named project's window.
        for t in list["tools"].as_array().unwrap() {
            assert_eq!(t["inputSchema"]["properties"]["project"]["type"], "string", "{}", t["name"]);
        }
    }
}
