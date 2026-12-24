# kernway architecture

This document explains how kernway is built and why it is built that way. It starts with the big picture and then follows the main pipelines through the code. Each source file opens with a `//!` comment that goes into more detail. Read this page first, then the module you are interested in.

## 1. Goals that shape the design

1. **Open anything instantly.** A 2 GB log must show its first screen as fast as a 10-line file.
2. **The UI never freezes.** Indexing, searching, running processes and talking to debuggers all happen off the UI thread.
3. **One debugger client for every language.** Language support comes from the Debug Adapter Protocol (DAP), not from bespoke integrations.
4. **Java debugging with no external tooling.** The Java Debug Wire Protocol (JDWP) is implemented in Rust, so no JDK/JDI is needed on the editor side.
5. **Small and self-contained.** kernway ships as one binary with few dependencies (`eframe`/egui, `ropey`, `memmap2`, `memchr`, `serde_json`, `rfd`, `anyhow`).

## 2. Module map

```text
src/
├── main.rs            entry point: GUI, or `--jdwp-dap` headless DAP server
├── lib.rs             crate root (a library, so tests/ and examples/ drive the same code)
├── app.rs             application shell: panels, tabs, tool windows, shortcuts, CLI flags
├── editor.rs          virtualised code editor widget (draws only visible lines)
├── buffer.rs          text storage: rope (editable) | mmap + sparse line index (huge files)
├── highlight/        line-at-a-time syntax highlighters (mod.rs: Lang, Tok, the dispatcher; one file per family)
├── project.rs         file tree + Java/Kotlin source index (package path → file)
├── console.rs         task processes (spawn, kill the tree), the console buffer, JDWP banner detection — used by modules/run
├── dotnet.rs          .NET solution model: projects from .sln/.csproj, launchSettings.json, SDK checks
├── http/              HTTP client: .http parsing + environments (mod.rs), sending + checks (run.rs), load tests (load.rs)
├── db/                databases: model + sessions (mod.rs), mysql.rs / postgres.rs (kernway framework drivers), export.rs, transfer.rs (streamed export / import, query exports, backup / restore scripts; CSV / JSON / XML readers), xsd.rs (XSD written with XML exports, checked on import), backup.rs (whole-schema backup / restore scripts from each database's catalog), native.rs (complete backups with each database's own engine into .kwbackup folders), inventory.rs (catalog objects + row checksums; a restore is compared with the backup's)
├── vault/             encrypted project settings (.kernway/secrets.json: Argon2id + AES-256-GCM), password strength
├── logfmt.rs          log line parsing for the console (service, local time, level, logger, exceptions, frames)
├── theme.rs           IntelliJ Light / Dracula palettes, fonts
├── chrome.rs          vector icons and small widgets
├── menu_items.rs      menu rows shared by the core and modules (one text column, icon column)
├── nav_tree.rs        the navigator tree the left tool windows share (core and modules)
├── dialog.rs          the one dialog template: native window, standard sizes, Cancel/Apply/OK footer
├── workspace.rs       the project's .kernway/ folder: shared JSON settings, personal state, JSONL logs
├── build.rs           project recognition (Maven/Gradle/Cargo/npm/Go/.NET, modules) and build commands
├── docker.rs          docker compose model, JDWP-enabled services → attach configs, compose/logs/ps
├── probes.rs          smart-log probe packs (SQL, HTTP in/out, Kafka) as data
├── agent/             the chat's agent backends behind one trait (AgentBackend)
│   ├── claude_code.rs Claude Code headless stream-json (+ permission control protocol)
│   ├── codex.rs       codex exec --json (also local models via --oss)
│   ├── acp.rs         any Agent Client Protocol agent (Gemini CLI, Goose, OpenCode…)
│   └── openai.rs      built-in agent loop on OpenAI-compatible APIs (Ollama, LM Studio…)
├── automation/        commands for agents and scripts
│   ├── mod.rs         the command registry (name, description, JSON schema, risk)
│   ├── server.rs      window side: loopback endpoint + token, calls → UI thread
│   └── mcp.rs         `kernway mcp`: Model Context Protocol over stdio, tools from the registry
├── app/automation.rs  executes registry commands against the live editor (approvals, waits)
├── app/state.rs       the shell's state in parts: ModuleRuntime, Layout, ProjectTree, QuickSession, SecretStore
├── app/intel/        code intelligence (one state struct per feature, see its mod.rs):
├── app/intel/completion.rs  the completion list for every language (keys, drawing, inserting); items from a module (SQL) or the language server
├── app/editor_menu.rs the editor's right-click menu for every language; modules add their items (SQL: Run, Explain, Simulate…)
├── app/secrets.rs     the encrypted settings as the core keeps them (Host::secrets*), opened with a remembered key (vault/remember.rs); dialogs in modules/vault.rs
├── app/intel/code_nav.rs    language servers per project root; Go to Declaration / Usages / Call Hierarchy
├── app/intel/code_insight.rs problems (pushed or asked), hover docs, completion, quick fixes (code actions), the problem counter
├── app/local_history.rs Local History: recording kernway's writes (worker thread), the history tab, revert
├── history.rs         Local History store: a private git repository per project, plumbing commands only
├── ssh → crates/studio-ssh   Remote Hosts: saved hosts, ~/.ssh/config import, known_hosts, a login per thread (kernway-ssh on rt-core)
├── terminal.rs        a terminal widget: alacritty_terminal's VT state drawn with egui, keys → bytes
├── xml.rs             XML tools on libxml2 / libxslt (xmllint, xsltproc): transform, validate, stylesheet parameters
├── app/xml_tools.rs   XML checked while typing (problems in the editor), the Transform with XSLT dialog
├── modules/http/      the HTTP client, a module (src/module API): navigator, request form tab, .http toolbar + response, load chart, http_* MCP tools
├── modules/db/        Databases, a module: navigator (nav.rs), connections + sessions + result grid (panel.rs), a SQL file's toolbar / results / badges / Simulate (sql_editor.rs), completion from the catalog (complete.rs), declarations / usages (refs.rs), ER diagrams as its tabs and .kwdiagram files (diagram.rs), export / import / backup / restore (transfer.rs), entity code (codegen.rs), db_* tools (tools.rs)
├── modules/vault.rs   the master password module: unlock / set / change dialogs, File items, vault_* tools
├── modules/docker.rs  Docker Compose module: Services window (state, ports, logs), Docker menu, docker_* tools
├── modules/shell.rs   shell scripts module: Simulate… / Debug (runs for real), per-line hints, shell_* tools
├── modules/coverage.rs  Run Tests with Coverage: gutter stripes + scrollbar marks, Coverage tab, coverage_* tools
├── cli.rs           the program (every mode); modules::extend adds modules before cli::main
├── modules/terminal.rs  local shells in a bottom tool window (sessions, Alt+F12, Open in Terminal), terminal_* tools
├── modules/git/       Commit window, Git history window, annotate column, Git menu, git_* tools
├── modules/debug/    the debugger: controller.rs (configs, breakpoints, paused state) plus its UI and tools: breakpoints in the gutter, the Debug and Events windows, Run/Debug Configurations, run widget, keys, inline values, hot swap, readiness; debug_* tools; the `debug` service
├── modules/run/      the Run window (console: compact log columns or raw, filters), Run Task…, the `run` service (tasks for docker, coverage…), run_* tools
├── modules/agent.rs  the Agent chat window (right): agent picker, streamed answers, tool cards, permissions, sessions; each turn one Local History decision; agent_* tools
├── modules/ssh/       Remote Hosts: navigator, host form, host-key / password questions, terminal tabs, the SFTP file manager tab (server files edited as local copies, uploaded on save with a conflict check), ssh_* tools
├── pty.rs             a local shell in a pseudo-terminal (alacritty tty: pty / ConPTY), read and written on threads; ends its program when let go of
├── brand.rs           logo (vector + raster window icon) and slogan
├── settings.rs        persisted preferences, OS config dir
├── dap/               Debug Adapter Protocol: the protocol is crates/studio-dap (re-exported here); providers/ stay in the app
│   ├── wire.rs        Content-Length framing + message constructors
│   ├── transport.rs   Transport trait: in-process | stdio | TCP | spawn+TCP
│   ├── session.rs     the generic DAP *client* (one for all languages)
│   ├── server.rs      the generic DAP *server* framework: implement `DebugAdapter`
│   ├── config.rs      launch.json loading, JSONC, ${variable} substitution
│   ├── expr.rs        expression language for conditions / hit counts / logpoints
│   ├── form.rs        Form tab model: fields ↔ JSON keys, issues (red), suggestions
│   └── providers/     one file per language: java, dotnet, python, go, lldb, custom
│       └── java_env.rs  detected JDKs, Maven/Gradle, Tomcat/WildFly/Payara installs
└── jdwp/              built-in Java adapter
    ├── protocol.rs    JDWP binary encoding (IDs, tagged values, constants)
    ├── client.rs      JDWP connection: handshake, reply demultiplexing, commands
    ├── eval.rs        evaluates expr.rs expressions against a suspended JVM frame
    └── adapter.rs     JDWP → DAP translation, implements `DebugAdapter`
```

### Dependency rules

The arrows may only point downwards; `tests/architecture.rs` checks them on
the source, so a change that breaks one fails CI.

```text
main.rs / app (module loading) / modules/mod.rs     composition root: knows every module
        │
modules/*          features; use the core only through `Host`, never each other —
        │          another module's work goes through its service (contract in
        │          module/services.rs, shared by caller and provider)
module/ (Host = UiHost + TabsHost + WorkspaceHost + HistoryHost + SecretsHost + BusHost)
        │
app/, editor, chrome, dialog, menu_items, nav_tree   the shell and the shared UI kit
        │
db, dap/providers, jdwp, sqlsim/db, http, vault, agent, lsp, data, format
                   domain libraries in the app crate: no egui, no app, no modules
        │
crates/ (a Cargo workspace: the compiler refuses any arrow pointing up)
  studio-shellsim ──► studio-dap, studio-ssh, studio-sys
  studio-sqlsim   ──► studio-dap
  studio-dap      ──► studio-sys
  studio-log      ──► studio-sys   kernway's own log (kernway-studio.log), shared with Ultimate (app: crate::applog)
  studio-ssh, studio-sys   (leaves)
```

The crates know nothing of the app. Where a library needs the app's world,
the app hands it in: a debug adapter that runs in-process is an
`AdapterSpec::Builtin { name, spawn }` built by its provider (so `studio-dap`
does not know Java, SQL or shell), and the SQL simulator gets the function
that opens a project connection (`sqlsim::adapter::spawn(open_db, …)`).
The app re-exports each crate under its old path (`crate::dap`,
`crate::sqlsim`, `crate::shellsim`, `crate::ssh`), so a moved library keeps
its call sites.

## 3. Threading model

egui is an *immediate-mode* GUI: every frame, `App::update` (in `app.rs`) rebuilds the whole UI from plain data. That frame must never wait on I/O. kernway follows one rule everywhere:

> **Background threads do the work; they publish results through a channel or shared state, then call `ctx.request_repaint()` to wake the UI. The UI reads the results on its next frame.**

| Thread | Started by | Does | Reports through |
|---|---|---|---|
| UI (main) | eframe | layout, painting, input | — |
| `line-index` | `buffer::MappedText::open` | newline scan of a mapped file | atomics + `RwLock<Vec<u64>>` |
| search | `app.rs` (large files only) | `buffer::find_mapped` | `mpsc` channel |
| project index | `project::Project::open` | walk tree, read `package` lines | `Mutex<HashMap>` + flag |
| console readers (2 per task) | `console::spawn` | read stdout / stderr | `Mutex<ConsoleBuf>` |
| `dap-client` | `dap::session::start` | the DAP client event loop | `mpsc<Update>` |
| `dap-reader` | `dap::transport` | decode adapter messages | callback → session channel |
| `dap-adapter` | `dap::server::spawn` | built-in adapter event loop | DAP messages |
| `jdwp-reader` | `jdwp::client::Client::connect` | read JDWP packets | reply channels / backend events |

The `notify` / `on_progress` closures you see throughout the code are usually just `move || ctx.request_repaint()`.

## 4. The huge-file pipeline

**Opening.** `buffer::Document::open` checks the file size.
- Files up to 48 MB (`LARGE_FILE_BYTES`) are read into a `ropey::Rope`. CRLF is normalised to LF, and invalid UTF-8 is replaced instead of rejected.
- Larger files become `Storage::Mapped(MappedText)`. The file is memory-mapped, so nothing is read up front, and the document is read-only.

**Indexing.** `MappedText::index` runs on the `line-index` thread. It scans the file in 16 MB chunks with SIMD `memchr` and records the byte offset of every 64th line start. After each chunk it publishes the checkpoints, the newline count and the scanned byte count, then requests a repaint. This index has three useful properties:
- It costs 1/64 of a dense line table: 8 bytes per 64 lines.
- It builds at memory bandwidth, about 0.4 s for 2 GB.
- The top of the file can be navigated right away, and the line count grows live.

**Reading a line.** `MappedText::line_range(i)` looks up checkpoint `i / 64` and scans at most 63 newlines forward. The cost is a few hundred bytes per visible line. Very long lines, such as minified JSON, are cut for display (`MAX_DISPLAY_LINE`).

**Searching.** On a mapped file, search runs on a background thread with `memchr::memmem`. Case-insensitive search lowercases 4 MB chunks into a scratch buffer and searches with SIMD there as well, so its speed does not depend on letter frequency. The byte offset of a hit is converted back to a line through the checkpoints (`line_of_offset`).

## 5. The editor widget and virtual scrolling

`editor.rs` is a custom widget. kernway does not use `egui::TextEdit`, because `TextEdit` lays out the whole text every frame. Each frame, the widget:

1. Computes which lines are visible: `top_line` to `top_line + rows`.
2. Asks `Document::line(i)` for only those lines (about 50).
3. Highlights them with `highlight::highlight_line`.
4. Paints the text, the gutter (line numbers, breakpoints, execution arrow) and custom scrollbars.

**Why `top_line` + `top_frac`?** egui coordinates are `f32`, which has a 24-bit mantissa. Past about 16 million pixels (about 800k lines), an `f32` can no longer represent every pixel, so scrolling would jitter and lines would overlap. The scroll position is therefore stored as an integer `top_line` plus a fractional pixel offset `top_frac` inside that line. Absolute positions are computed in `f64` and only converted to `f32` relative to the viewport.

**Block comments.** Only one fact carries over from one line to the next: whether the line starts inside a `/* … */` or `<!-- … -->` comment. The editor caches that one `bool` per line. An edit invalidates the cache from the edited line down, so scrolling never lexes lines again. Mapped (huge) files skip this step.

The widget never calls the debugger. It returns `EditorEvent`s (for example toggle a breakpoint, toggle enabled, edit a breakpoint, zoom), and `app.rs` decides what to do with them. What the widget draws (breakpoints, execution line, font size, language) arrives in a `Decorations` value.

## 6. The debugging stack

```text
 ┌──────────────────────────────────────────────────────────────────────┐
 │ app.rs (egui)    gutter clicks, F-keys, Debug tool window             │
 └───────────────▲───────────────────────────────┬──────────────────────┘
                 │ Event (navigate, status…)      │ method calls
 ┌───────────────┴───────────────────────────────▼──────────────────────┐
 │ controller.rs configurations · breakpoints (source of truth) ·        │
 │               frames / variables shown in the UI · persistence        │
 └───────────────▲───────────────────────────────┬──────────────────────┘
                 │ Update (mpsc)                  │ Command (mpsc)
 ┌───────────────┴───────────────────────────────▼──────────────────────┐
 │ dap/session.rs   generic DAP client on the `dap-client` thread        │
 │                  (async requests, paging, epochs)                     │
 └───────────────▲───────────────────────────────┬──────────────────────┘
                 │ Incoming                       │ JSON
 ┌───────────────┴───────────────────────────────▼──────────────────────┐
 │ dap/transport.rs  InProc | Stdio | Tcp | SpawnTcp  (chosen by a       │
 │                   provider's AdapterSpec)                             │
 └───────────────▲───────────────────────────────┬──────────────────────┘
                 │                                │
   built-in: dap/server.rs + jdwp/adapter.rs      external: debugpy, netcoredbg,
   (DebugAdapter trait)  ── JDWP ──▶ JVM          dlv dap, lldb-dap, custom…
```

**`modules/debug/controller.rs`, the controller.** It owns everything the UI shows:
- The configurations: from `.kernway/launch.json` and `.vscode/launch.json`, plus auto-detected ones such as Spring Boot.
- The breakpoints, with their enabled state, condition, hit count and log message.
- The paused state: frames and the variable tree.

Commands are fire-and-forget. `Debugger::poll` (called every frame) folds the incoming `Update`s into plain fields.

**`dap/session.rs`, the client.** It has no language knowledge. Its design goal is to stay smooth:
- Every request is asynchronous.
- Stack traces are paged (`startFrame` / `levels`), and so are large arrays (`start` / `count`).
- On a stop, it pipelines `stackTrace → scopes → variables` for the top frame without waiting for the UI.
- Every stop bumps an *epoch*. Responses that belong to an older stop are dropped, so holding a step key never queues stale work.

**`dap/server.rs`, the adapter framework.** The DAP machinery is written once: sequence numbers, response and event framing, request dispatch, and the event loop thread. A concrete debugger only implements the `DebugAdapter` trait: one method per request, plus `on_backend` for events from the debuggee. The same adapter can run in-process (`spawn`) or as a standalone stdio server (`serve_stdio`, used by `kernway --jdwp-dap`).

**`dap/providers`, per-language knowledge.** A provider decides:
- which configurations it handles (by `type`);
- how to start and reach the adapter (`AdapterSpec`);
- which defaults to fill in;
- which templates and auto-detected configurations to offer.

**`jdwp/`, the Java adapter.** DAP talks about *files and lines*. JDWP talks about *classes, methods and bytecode indexes*. `adapter.rs` translates between the two, using line tables from the JVM and an index of the source roots keyed by package path.

## 7. The life of a breakpoint (Java)

1. **Gutter click.** `editor.rs` emits `EditorEvent::ToggleBreakpoint(line)`. ⌘F8 / Ctrl+F8 does the same for the caret line (every debugger key: `src/modules/debug/keys.rs`, IntelliJ's keymap). Alt+click or middle-click emits `ToggleBreakpointEnabled`. Right-click or Ctrl/⌘+Shift+F8 opens the properties balloon.
2. **Controller.** The core hands the click to the modules (`Module::gutter_event`); the debug module calls `Debugger::toggle_breakpoint`. The `Breakpoint` list in `controller.rs` is the source of truth. `sync_file` sends `Command::SetBreakpoints` with **only the enabled** breakpoints of that file, which is how disabling works for every adapter. It then saves the list to `<config dir>/kernway/breakpoints/<workspace>-<hash>.json`.
3. **Client.** `session.rs` sends a DAP `setBreakpoints` request: the file path, plus `condition` / `hitCondition` / `logMessage` for each line. The adapter's breakpoint ids are mapped back to kernway's ids when the response arrives. If no session is running yet, breakpoints are sent after the adapter's `initialized` event and before `configurationDone`.
4. **Adapter (`jdwp/adapter.rs`).**
   - It parses the options (`dap::expr::BpOptions`). A malformed condition is reported as an unverified breakpoint with a message, rather than installed.
   - It derives the class name from the file's `package` line (via `project::rel_path_from_file`), e.g. `com.acme.Foo`.
   - It arms a **CLASS_PREPARE** request for `com.acme.Foo` and `com.acme.Foo$*`, so classes loaded later are covered.
   - For classes that are already loaded (including nested ones), it reads each method's **line table** and sets a JDWP **BREAKPOINT** EventRequest at the first code index of that line.
   - The breakpoint is reported as verified if a request was installed. Otherwise it is reported as unverified, with a message such as "Class not loaded yet" or "No executable code at line N".
5. **Deferred install.** When the JVM loads a matching class, a `ClassPrepare` event arrives. The adapter installs the pending breakpoints, sends a DAP `breakpoint` event (`changed`, verified), and resumes the loading thread.
6. **Hit.** A `Breakpoint` event suspends the thread, using the `EVENT_THREAD` policy. If any breakpoint on that line has options, `decide` evaluates them against frame 0:
   - `jdwp/eval.rs` (`JavaEnv`) resolves locals, fields, array elements and method calls over JDWP.
   - `dap/expr.rs` parses and evaluates the C-like expression, applies the hit condition (`5`, `>= 5`, `% 5`), and formats `{expr}` logpoint messages.

   The result is *stop*, *log and resume*, or *skip and resume*.
7. **Stopped.** On a stop, the adapter sends a DAP `stopped` event with `hitBreakpointIds`.
8. **Paging the state.**
   - `session.rs` immediately requests `stackTrace` (the first 20 frames) and sends `Update::Paused` with them to the UI. It then requests `scopes` and `debug_variables` of the top frame and sends them as `Update::Variables`.
   - Expanding an object or array sends `debug_variables` with paging. Arrays come in pages of 100 (`CHILD_PAGE`).
   - Each frame carries a local file path. The Java adapter fills it in by mapping the JVM's package-relative source name (`com/acme/Foo.java`) through an index of the configuration's `sourceRoots`, which default to the workspace.
   - `controller.rs` turns the top frame into an `Event::Navigate`, and the debug module opens that file (`Host::open_file_at`) and gives the editor the execution line (`Decor::exec_line`).

Other adapters follow steps 1–3 and 7–8 in the same way. They evaluate conditions themselves, so steps 4–6 happen inside debugpy, netcoredbg, Delve or lldb-dap.

## 8. How to add a new language debugger

When a DAP adapter for the language exists (most popular languages have one), you only need a provider:

1. Create `src/dap/providers/mylang.rs`:
   ```rust
   pub struct MyLang;
   impl DebuggerProvider for MyLang {
       fn id(&self) -> &'static str { "mylang" }
       fn display_name(&self) -> &'static str { "MyLang (my-dap)" }
       fn handles(&self, cfg: &DebugConfig) -> bool { kind_in(cfg, &["mylang"]) }
       fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
           let exe = which(&["my-dap"], "KERNWAY_MY_DAP").ok_or_else(|| missing("my-dap", HINT))?;
           Ok(AdapterSpec::Stdio { command: exe.display().to_string(), args: vec![], cwd: None })
       }
       fn templates(&self, _cx: &VarContext) -> Vec<J> {
           vec![json!({ "name": "MyLang: Launch", "type": "mylang", "request": "launch", "program": "${file}" })]
       }
       fn extensions(&self) -> &'static [&'static str] { &["my"] }
       fn install_hint(&self) -> &'static str { HINT }
   }
   ```
   Use `AdapterSpec::SpawnTcp` (with a `${port}` placeholder in the arguments) for adapters that listen on a socket, as `go.rs` does. Override `complete_args` to fill in defaults such as `cwd`, and `detect` to offer configurations automatically.

   For the Run/Debug Configurations dialog, optionally override:
   * `form(raw, cx)` – the fields of the Form tab (`dap::form::Field`: text, number, folder, file, choice, env table, list; `required()` fields turn red when empty);
   * `group(raw)` – the type shown in the tree;
   * `check(raw, cx)` – problems shown in red before Debug (missing interpreter/SDK, invalid folders); the default reports a missing adapter;
   * `suggest(key, raw, cx)` – values for the ▾ menu of a field (detected interpreters, SDKs, servers).

   `providers/java.rs` + `java_env.rs` are the complete example.
2. Register it in `src/dap/providers/mod.rs`: add `mod mylang;` and `Box::new(mylang::MyLang)` in `registry()`.
3. Optionally, add a test to `tests/dap_languages.rs` that skips itself when the adapter is not installed.

Nothing else in kernway changes: the session, the UI, breakpoints and paging are all generic.

When no adapter exists, implement `dap::server::DebugAdapter` for your backend, the way `jdwp/adapter.rs` does for JDWP. Then expose it as an `AdapterSpec` (in-process) or through a stdio entry point like `--jdwp-dap`.

To try an adapter without writing any code, use `"kernway.adapter"` in a launch configuration (see `providers/custom.rs`).

## 9. How to add a new syntax highlighter

Highlighters are deliberately simple. Each one is a function that turns **one line** into spans. Read the header of `src/highlight/mod.rs` to see why kernway does not use tree-sitter.

1. Add a variant to `Lang` and map the file extensions to it in `Lang::from_path`. Give it a display name in `Lang::name`.
2. Write a scanner `fn mylang(line: &str, in_block: bool, out: &mut Vec<Span>) -> bool`. Push `(start, end, Tok)` spans that cover the line, using byte offsets. Return whether the line ends inside a multi-line construct. For a C-like syntax, you can often reuse `c_like` with your own keyword table, as Java, Kotlin and SQL do.
3. Dispatch to it from `highlight_line`. If it carries state across lines, add it to `Lang::has_block_comments`, so the editor caches the per-line state.
4. If you need a new token kind, add it to `Tok`. Then give it a colour in **both** palettes in `theme.rs` (`Palette::tok`).
5. Optionally, add a badge in `chrome::file_badge` for the Project tree.
6. Add a unit test. The `spans_cover_line` test checks that the spans cover the whole line.

## 10. Persistence

Everything kernway remembers lives in the OS config directory (`settings::config_dir()`): `~/Library/Application Support/kernway` on macOS, `%APPDATA%\kernway` on Windows, and `$XDG_CONFIG_HOME/kernway` or `~/.config/kernway` elsewhere.
- `settings.txt` holds the theme, the font size and "select opened file".
- `breakpoints/<workspace>-<hash>.json` holds the breakpoints of each workspace.

The only file kernway writes into a project is `.kernway/launch.json`, and only when you create or edit a configuration in the UI.


## Automation (agents, scripts)

Design rule: **every capability is a named command in one registry** (`automation::registry`). The registry is the single source for the MCP tool list; the executor (`app/automation.rs`) runs commands on the UI thread, so agents act on exactly what the user sees.

* *Asynchronous answers.* Debugger answers arrive later (a stop, a variable page, an evaluation). The executor parks such calls (`Wait::Stop`, `Wait::Children`, `Wait::Result`…; a module's through `McpReply::Later` / `Module::mcp_wait`) and resolves them each frame; `Debugger::stops` and the console line counter let `debug_wait` / `run_wait` wait for the *next* event rather than return a stale one.
* *Safety.* The endpoint listens on 127.0.0.1 only and requires a random token from a user-only file. Commands are tagged `Read` / `Edit` / `Run`; `Run` (starting processes) needs the person's approval in the window the first time in a project (*Allow* / *Deny*): *Allow* sets `agentActionsAllowed` in the personal `.kernway/workspace.json`, and later Run actions there go ahead (also for the agent chat's permission cards of kernway's tools; no project open: until kernway closes). A call from an agent in auto mode is not asked about: the chat's *Agent · auto* starts Claude Code with `--permission-mode auto` and `KERNWAY_AGENT_AUTO=1` (its `kernway mcp` sends `auto`), and the window also knows the agent's pid (the bridge sends its parent and grandparent).
* *Escape hatch.* `debug_dap_request` sends any DAP request to the active adapter and returns the raw body. Nothing an adapter can do is out of reach, even before kernway has a dedicated command or view for it.
* *Robustness.* Each debug session has its own update channel (late messages of an old session never touch a new one), and dropping the last `DebugHandle` disconnects the session — a launched server can't be orphaned by a forgotten handle.

### Roadmap: binary / native debugging
DAP already models it, so the work is mostly views and commands on top of the generic session:

| Capability | DAP | Status |
|---|---|---|
| Native adapters (C, C++, Rust, Swift, Zig…) | `lldb-dap`, `gdb --interpreter=dap` (gdb ≥ 14), `codelldb` | providers: lldb ✓, gdb planned |
| Attach to a PID, core dumps | `attach` with `pid` / `coreFile` | via configuration JSON today |
| Disassembly, instruction stepping | `disassemble`, `stepIn/next` with `granularity: "instruction"`, `setInstructionBreakpoints` | `debug_dap_request` today; Disassembly view planned |
| Memory | `readMemory` / `writeMemory` | `debug_dap_request` today; hex view (reusing the mmap viewer) planned |
| Registers | `scopes` → "Registers" scope | visible as variables |
| Watchpoints | `dataBreakpointInfo` + `setDataBreakpoints` | planned (also Java field watchpoints) |
| Modules / symbols | `modules`, `loadedSources` | `debug_dap_request` today |

Each new view will also be registered as automation commands (e.g. `memory_read`, `disassemble_at`), so agents get it at the same time as users.


## Smart logging (probes)

Goal: show the program's inputs and outputs — the exact SQL with its values, HTTP requests, messages — without the user writing log statements.

* **Where to look.** Instead of instrumenting user code, probe the *framework boundaries* everything funnels through: the JDBC driver's `execute*`, `HttpServlet.service`, `HttpClientImpl.send`, `KafkaProducer.send`. One probe covers every caller. Packs are data (`probes::builtin_packs`, overridable in `.kernway/project.json`).
* **How to observe.** A probe point resolves to a JDWP BREAKPOINT at the method's first code index (installed on load via CLASS_PREPARE, like source breakpoints). The JDWP adapter answers the custom DAP request `kernway/setProbes`; on a hit it evaluates the templates with the same expression engine as conditions (`dap/expr.rs` + `jdwp/eval.rs`; `argN` maps to frame slots from the method descriptor when there is no local-variable table), walks the stack to the first frame whose source is in the project (the *caller*), sends a `kernway/probe` DAP event and resumes the thread.
* **Rendering SQL.** `PreparedStatement.toString()` of PostgreSQL, MySQL, MariaDB and H2 drivers includes the bound values, so the event shows the statement as executed.
* **No deadlocks.** Evaluating `toString()` runs code in the target thread. If that code hits a breakpoint (or loads a class) while kernway waits for the invoke's reply, the thread would stay suspended forever. The JDWP reader thread therefore recognises events on the thread being invoked and resumes it immediately (breakpoints are skipped; class-prepare still reaches the adapter).
* **Flow.** adapter → `Update::Probe` → `Debugger::events` (ring of 20 000, tagged with the session) → Events tool window, `.kernway/logs/*.jsonl`, MCP `debug_events` / `debug_wait_event`.
* **Next.** Method *exit* probes (return values, status codes, durations via METHOD_EXIT_WITH_RETURN_VALUE), several sessions at once (one per microservice, "compound" launch) with events correlated by `traceparent`, and probes for other runtimes (Python/Node via their adapters' logpoints on function breakpoints).


## Several sessions (microservices)

`Debugger` keeps the *focused* session in its own fields (so every view works on it unchanged) and the others in `parked`. `poll` processes all sessions each frame by swapping a parked one in, running the same update code, and swapping it back; a parked session that stops takes the focus. Global things — breakpoints, probes, exception filters — are *broadcast* to every session; stepping and inspection go to the focused one. Each session has its own update channel, and dropping its last `DebugHandle` disconnects it, so sessions never leak.

Compound configurations start each part through the same `start` path. For Docker Compose stacks the parts are generated from the compose model (`docker.rs`), which is why "Docker: all services" exists as soon as the project is opened.


## Agent chat

Same shape as debugging: the UI knows one interface (`agent::AgentBackend` → `AgentEvent`s: text deltas, tool use/result, permission requests, done) and each agent family is a backend. ACP plays the role DAP plays for debuggers, so a new ACP agent needs no code — just a command (built-in list or `agents.json`). kernway's MCP server is injected into every backend, which is what lets any agent operate the editor. Permission requests from Claude Code (`control_request`/`can_use_tool`) and ACP (`session/request_permission`) become the same Allow/Always/Deny card. Tool windows on the right are declared in `RIGHT_TOOLS` (icon + window function), the extension point for future panels.
