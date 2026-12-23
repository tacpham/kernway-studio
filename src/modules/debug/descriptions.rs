//! The debugger tools' descriptions and argument schemas (they were the
//! core's; renamed with the `debug_` prefix — see `automation::RENAMED`).

use crate::module::{McpTool as Tool, Risk::*};
use serde_json::{Value as J, json};

fn t(name: &'static str, group: &'static str, risk: crate::module::Risk, description: &'static str, params: J) -> Tool {
    let _ = group;
    Tool { screen: false, name, group: "debug", description, params, risk }
}

fn obj(props: J, required: &[&str]) -> J {
    json!({ "type": "object", "properties": props, "required": required })
}

fn none() -> J {
    obj(json!({}), &[])
}

pub(super) fn all() -> Vec<Tool> {
    vec![
        t("debug_configs", "debug", Read, "List run/debug configurations with their type, whether each can start here (`ready`) and its problems: the runtime / debugger missing (and what kernway will download first), and code tied to another operating system (a Swift app importing AppKit off macOS, WinForms / WPF / .NET Framework off Windows, <windows.h> elsewhere…) with the file and line. Call it before debug_start.", none()),
        t("debug_config_set", "debug", Edit,
          "Add or replace (by name) a run/debug configuration (VS Code launch.json object, e.g. {name, type:'java', request:'launch', server:'tomcat', serverHome}). Stored in .kernway/launch.json when a folder is open.",
          obj(json!({ "config": { "type": "object" } }), &["config"])),
        t("debug_start", "debug", Run, "Start debugging a configuration (by name; default: the selected one). Other running sessions keep running (debug several services at once); a compound configuration starts all its parts. Launch configurations start processes.",
          obj(json!({ "name": { "type": "string" } }), &[])).on_screen(),
        t("debug_stop", "debug", Edit, "Stop a debug session (default: the focused one; launched programs/servers are terminated). name=\"*\" stops all.",
          obj(json!({ "name": { "type": "string" } }), &[])),
        t("debug_sessions", "debug", Read, "Running debug sessions (several services can be debugged at once) with their state; the focused one receives step/inspect commands.", none()),
        t("debug_focus", "debug", Edit, "Focus a running session by name (stack, variables, evaluate, stepping then act on it).",
          obj(json!({ "name": { "type": "string" } }), &["name"])).on_screen(),
        t("debug_state", "debug", Read, "Debugger state: detached / connecting / running / paused, and when paused: reason, thread, top frames.", none()),
        t("debug_wait", "debug", Read,
          "Wait until the debuggee stops (breakpoint, step, exception) or the session ends. Use after debug_start, continue or a step, or after triggering a request.",
          obj(json!({ "timeout_ms": { "type": "integer", "description": "default 30000" } }), &[])),
        t("debug_continue", "debug", Edit, "Resume the paused thread.", none()).on_screen(),
        t("debug_step", "debug", Edit, "Step the paused thread: over, into or out.",
          obj(json!({ "kind": { "type": "string", "enum": ["over", "into", "out"] } }), &["kind"])).on_screen(),
        t("debug_pause", "debug", Edit, "Pause the running debuggee.", none()),
        t("debug_breakpoint_set", "breakpoints", Edit,
          "Set or update a line breakpoint. Optional condition (e.g. `total > 100 && name.equals(\"x\")`), hit_condition (`5`, `>= 5`, `% 5`), log_message (logpoint: prints `{expr}` values without stopping), enabled.",
          obj(json!({ "path": { "type": "string" }, "line": { "type": "integer" }, "condition": { "type": "string" },
                      "hit_condition": { "type": "string" }, "log_message": { "type": "string" }, "enabled": { "type": "boolean" } }), &["path", "line"])),
        t("debug_breakpoint_remove", "breakpoints", Edit, "Remove the breakpoint at a line.",
          obj(json!({ "path": { "type": "string" }, "line": { "type": "integer" } }), &["path", "line"])),
        t("debug_breakpoints", "breakpoints", Read, "All breakpoints with verified state and the debugger's message when not active.", none()),
        t("debug_breakpoints_clear", "breakpoints", Edit, "Remove all breakpoints.", none()),
        t("debug_stack", "inspect", Read, "Call stack of the paused thread (loads all frames when all=true).",
          obj(json!({ "all": { "type": "boolean" } }), &[])),
        t("debug_frame", "inspect", Read, "Make a stack frame (0 = top) current for variables/evaluate and show it in the editor.",
          obj(json!({ "index": { "type": "integer" } }), &["index"])).on_screen(),
        t("debug_variables", "inspect", Read,
          "Variables of the current frame, or the children of an expandable value (pass its variablesReference). Arrays can be paged with start/count.",
          obj(json!({ "variables_reference": { "type": "integer" }, "start": { "type": "integer" }, "count": { "type": "integer" } }), &[])),
        t("debug_evaluate", "inspect", Read,
          "Evaluate an expression in the current (or given) frame, e.g. `order.total()`, `items.size() > 3`. May call methods in the debuggee.",
          obj(json!({ "expression": { "type": "string" }, "frame": { "type": "integer" } }), &["expression"])),
        t("debug_watches", "inspect", Read,
          "The watched expressions (top of the Variables panel) with their value in the paused frame — evaluated again at every stop and frame change. Error = why it cannot be evaluated there.",
          obj(json!({}), &[])),
        t("debug_watch_add", "inspect", Edit,
          "Watch an expression (e.g. `lines.size()`, `total * 2`, `customer.name`): shown at the top of the Variables panel, evaluated at every stop, kept for the project. Returns the watches.",
          obj(json!({ "expression": { "type": "string" } }), &["expression"])),
        t("debug_watch_remove", "inspect", Edit,
          "Stop watching an expression. Returns the watches.",
          obj(json!({ "expression": { "type": "string" } }), &["expression"])),
        t("debug_dap_request", "inspect", Edit,
          "Send any Debug Adapter Protocol request to the active debugger and return its response body. Low-level access: disassemble, readMemory, writeMemory, setInstructionBreakpoints, modules, setVariable, goto, restartFrame, exceptionInfo…",
          obj(json!({ "command": { "type": "string" }, "arguments": { "type": "object" } }), &["command"])),
        t("debug_events", "events", Read,
          "Events captured by probes while debugging — SQL statements with bound values, HTTP requests in/out (with traceparent), Kafka sends — each with thread and the calling method in the project. Filter by kind (sql, http-in, http-out, kafka, db-read / db-write / db-tx / sim-skip from the SQL simulator, or a custom pack kind) and/or text; newest last.",
          obj(json!({ "kind": { "type": "string" }, "contains": { "type": "string" }, "limit": { "type": "integer", "description": "default 50" } }), &[])),
        t("debug_events_show", "events", Read,
          "Show in the Events window (opened for the user) what Claude Code runs in the background, as the window's picker does with many agents: `show` = a workflow run's id (wf_…), an agent's id (of a run or in the background), a shell job's id, or `probes` for the probes' events. Returns what is shown. agent_background lists the ids.",
          obj(json!({ "show": { "type": "string" } }), &["show"])).on_screen(),
        t("debug_wait_event", "events", Read, "Wait for the next probe event (optionally of a kind / containing a text), e.g. after triggering a request.",
          obj(json!({ "kind": { "type": "string" }, "contains": { "type": "string" }, "timeout_ms": { "type": "integer", "description": "default 30000" } }), &[])),
        t("debug_probes", "events", Read, "The probe packs of the project (.kernway/project.json; built-in defaults when not set).", none()),
        t("debug_probes_set", "events", Edit,
          "Replace the probe packs (saved to .kernway/project.json, applied live). A pack: {id, name, kind, enabled, points:[{class, method, args?|signature?, message:\"{expr} …\", fields?:{name:\"{expr}\"}}]}. Expressions see `this`, parameters by name or arg0, arg1…, fields and method calls.",
          obj(json!({ "packs": { "type": "array" } }), &["packs"])),
    ]
}
