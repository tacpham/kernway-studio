# Debug

## How to use

One debugger for every language: Java (JDWP), C# / .NET, Node.js / TypeScript, Python, Go, Rust / C / C++ (LLDB) and any Debug Adapter Protocol adapter — same windows, same keys.

* **Run ▸ Edit Configurations…** — the Run/Debug Configurations dialog: pick a type, fill the form (or paste a VS Code `launch.json` in the JSON tab). Saved in `.kernway/launch.json`.
* Click the gutter (or **⌘F8**) for a breakpoint; **⇧⌘F8** to give it a condition, a hit count or a log message.
* **⌃D** starts debugging the selected configuration; **F8 / F7 / ⇧F8** step over / into / out; **⌥⌘R** resumes; **⌘F2** stops.
* The **Debug** window: threads and frames, variables (collections and records shown with their contents), watches, the console. Values appear inline in the editor while paused; hover a variable to see it.
* **Reload Changed Classes (HotSwap)** applies edited Java code to the running program.
* The **Events** window lists what probes captured (SQL, HTTP calls…) without writing log code.
* **Agents' background work in Events.** When the Agent chat lets Claude Code run *Many agents* (the default), the Events window's toolbar starts with a picker: *Probes (debug session)*, or one of the things Claude Code runs in the background for this project —
  * a **workflow run** (name, *k/N agents done*, elapsed time, *about X left* from the average of its finished agents) and, under a running one, each of its agents (phase, running / done / stopped / failed, elapsed);
  * a **background agent** (an agent Claude Code started in the background);
  * a **background shell job** (its latest `[k/N]` line, its last line, running / ended, elapsed).

  Picking one shows its log as it is written, newest at the bottom: an agent's words, tool calls (`⏺ Bash  cargo test …`) and the first line of each answer (`⎿ …`), then what it returned (structured output as `key: value` lines); a job's output lines with the `[k/N]` line marked; a run's phases with their agents (click one to follow it) and the run's log. *Open script*, *Open transcript*, *Open output* open the file behind it. Something running that has written nothing for 10 minutes says so (*no activity for …*): its Claude Code session may have ended.

  Read from Claude Code's own files, read only: `~/.claude/projects/<project>/<session>/subagents/workflows/<run>/journal.jsonl` and the agents' `agent-<id>.jsonl` transcripts, `<session>/workflows/<run>.json` (written when a run ends) and the run's script in `<session>/workflows/scripts/`, and the jobs' output in `/private/tmp/claude-<uid>/<project>/<session>/tasks/` (`/tmp/…` on Linux). These folders are watched — no timer: the view reads them again when they change (at most once a second while agents write); **Reload** in the window's title bar and the log's right-click menu reads them now. With *One agent* the picker is not shown. MCP: `agent_background`.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Debug** — tool window, bottom side
* **Events (SQL, HTTP… captured by probes)** — tool window, bottom side
* Run ▸ **Debug** · `⌃D`
* Run ▸ **Resume Program** · `⌥⌘R`
* Run ▸ **Pause Program**
* Run ▸ **Stop** · `⌘F2`
* Run ▸ **Step Over** · `F8`
* Run ▸ **Step Into** · `F7`
* Run ▸ **Step Out** · `⇧F8`
* Run ▸ **Run to Cursor** · `⌥F9`
* Run ▸ **Toggle Line Breakpoint** · `⌘F8`
* Run ▸ **Edit Breakpoint / View Breakpoints…** · `⇧⌘F8`
* Run ▸ **Edit Configurations…**
* Run ▸ **Reload Changed Classes (HotSwap)**
* Run ▸ Breakpoints ▸ **Enable All Breakpoints**
* Run ▸ Breakpoints ▸ **Disable All Breakpoints**
* Run ▸ Breakpoints ▸ **Remove All Breakpoints**
* Welcome ▸ **Start Debugging**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `debug_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `debug_show` | Read | Show the Debug window (frames, variables, breakpoints) to the user. |
| `debug_configurations_dialog` | Read | Open Run/Debug Configurations for the user (name = select the configuration whose name contains it). |
| `debug_action` | Run | Do what a debugger button / key does: debug (start the selected configuration), resume, pause, stop, step_over, step_into, step_out, run_to_cursor (the editor's caret), toggle_breakpoint / edit_breakpoint (the caret's line). |
| `debug_hotswap` | Run | Reload Changed Classes: compile, then reload the changed Java classes into the program being debugged. |
| `debug_breakpoints_enable` | Edit | Enable (enabled=true) or disable every breakpoint. |
| `debug_configs` | Read | List run/debug configurations with their type, whether each can start here (`ready`) and its problems: the runtime / debugger missing (and what kernway will download first), and code tied to another operating system (a Swift app importing AppKit off macOS, WinForms / WPF / .NET Framework off Windows, <windows.h> elsewhere…) with the file and line. Call it before debug_start. |
| `debug_config_set` | Edit | Add or replace (by name) a run/debug configuration (VS Code launch.json object, e.g. {name, type:'java', request:'launch', server:'tomcat', serverHome}). Stored in .kernway/launch.json when a folder is open. |
| `debug_start` | Run | Start debugging a configuration (by name; default: the selected one). Other running sessions keep running (debug several services at once); a compound configuration starts all its parts. Launch configurations start processes. |
| `debug_stop` | Edit | Stop a debug session (default: the focused one; launched programs/servers are terminated). name="*" stops all. |
| `debug_sessions` | Read | Running debug sessions (several services can be debugged at once) with their state; the focused one receives step/inspect commands. |
| `debug_focus` | Edit | Focus a running session by name (stack, variables, evaluate, stepping then act on it). |
| `debug_state` | Read | Debugger state: detached / connecting / running / paused, and when paused: reason, thread, top frames. |
| `debug_wait` | Read | Wait until the debuggee stops (breakpoint, step, exception) or the session ends. Use after debug_start, continue or a step, or after triggering a request. |
| `debug_continue` | Edit | Resume the paused thread. |
| `debug_step` | Edit | Step the paused thread: over, into or out. |
| `debug_pause` | Edit | Pause the running debuggee. |
| `debug_breakpoint_set` | Edit | Set or update a line breakpoint. Optional condition (e.g. `total > 100 && name.equals("x")`), hit_condition (`5`, `>= 5`, `% 5`), log_message (logpoint: prints `{expr}` values without stopping), enabled. |
| `debug_breakpoint_remove` | Edit | Remove the breakpoint at a line. |
| `debug_breakpoints` | Read | All breakpoints with verified state and the debugger's message when not active. |
| `debug_breakpoints_clear` | Edit | Remove all breakpoints. |
| `debug_stack` | Read | Call stack of the paused thread (loads all frames when all=true). |
| `debug_frame` | Read | Make a stack frame (0 = top) current for variables/evaluate and show it in the editor. |
| `debug_variables` | Read | Variables of the current frame, or the children of an expandable value (pass its variablesReference). Arrays can be paged with start/count. |
| `debug_evaluate` | Read | Evaluate an expression in the current (or given) frame, e.g. `order.total()`, `items.size() > 3`. May call methods in the debuggee. |
| `debug_watches` | Read | The watched expressions (top of the Variables panel) with their value in the paused frame — evaluated again at every stop and frame change. Error = why it cannot be evaluated there. |
| `debug_watch_add` | Edit | Watch an expression (e.g. `lines.size()`, `total * 2`, `customer.name`): shown at the top of the Variables panel, evaluated at every stop, kept for the project. Returns the watches. |
| `debug_watch_remove` | Edit | Stop watching an expression. Returns the watches. |
| `debug_dap_request` | Edit | Send any Debug Adapter Protocol request to the active debugger and return its response body. Low-level access: disassemble, readMemory, writeMemory, setInstructionBreakpoints, modules, setVariable, goto, restartFrame, exceptionInfo… |
| `debug_events` | Read | Events captured by probes while debugging — SQL statements with bound values, HTTP requests in/out (with traceparent), Kafka sends — each with thread and the calling method in the project. Filter by kind (sql, http-in, http-out, kafka, db-read / db-write / db-tx / sim-skip from the SQL simulator, or a custom pack kind) and/or text; newest last. |
| `debug_wait_event` | Read | Wait for the next probe event (optionally of a kind / containing a text), e.g. after triggering a request. |
| `debug_probes` | Read | The probe packs of the project (.kernway/project.json; built-in defaults when not set). |
| `debug_probes_set` | Edit | Replace the probe packs (saved to .kernway/project.json, applied live). A pack: {id, name, kind, enabled, points:[{class, method, args?\|signature?, message:"{expr} …", fields?:{name:"{expr}"}}]}. Expressions see `this`, parameters by name or arg0, arg1…, fields and method calls. |

_Module `debug` 1.0.0._
