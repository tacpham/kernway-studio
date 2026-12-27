# The knowledge behind kernway

kernway is built from a handful of well-known ideas — debugger protocols,
process plumbing, immediate-mode UI, log parsing, agent protocols. None of
them is exotic, but they are rarely explained in one place. This document
explains each one from first principles and points to where kernway uses it,
so you can learn the subject and read the code side by side.

`ARCHITECTURE.md` describes *how kernway is organised*; this file describes
*what you need to know* to understand (or write) something like it.

---

## 1. How a debugger works

A debugger never "runs" your program. The program runs normally inside its
runtime (JVM, .NET CLR, a native process); the runtime exposes **hooks**, and
the debugger asks it to use them:

* **Breakpoint** — "when execution reaches this code location, stop the thread
  and tell me". For managed runtimes the location is *(class or method, bytecode
  offset)*; the debugger maps a *source line* to that location using **line
  tables** compiled into the program (Java `.class` LineNumberTable, .NET PDB
  files, DWARF for native code).
* **Suspend / resume** — threads stop; nothing changes until the debugger says
  "resume" or "step".
* **Stepping** — "stop at the next line" is implemented as a temporary
  breakpoint or a single-step event filtered by line, plus "step out" = stop
  when the current frame returns.
* **Inspection** — while stopped, the debugger reads **stack frames** (method,
  location) and **variables** (each frame's locals, each object's fields).
  Values are usually *references* (object IDs) that are expanded lazily — the
  UI asks for children only when you open a node.
* **Evaluation** — computing `order.total() > 100` in the stopped program:
  read variables, follow fields, and for method calls ask the runtime to
  **invoke** the method on the stopped thread.

Everything else — conditional breakpoints, logpoints, hit counts — is built
on top of these primitives.

*In kernway:* `src/modules/debug/controller.rs` (UI-side state), `crates/studio-dap/src/session.rs` (one
debug session), `src/jdwp/` (Java), `src/dap/providers/` (other languages).

## 2. DAP — one protocol for every debugger

The **Debug Adapter Protocol** (Microsoft, used by VS Code) separates the
*editor* from the *language*: the editor speaks DAP to a **debug adapter**,
the adapter speaks whatever the runtime needs.

* **Framing:** each message is JSON preceded by `Content-Length: N\r\n\r\n`,
  over stdin/stdout or a TCP socket.
* **Three message types:** `request` (editor → adapter, has `seq`),
  `response` (has `request_seq`, `success`, `body`), `event` (adapter →
  editor, unsolicited: `stopped`, `output`, `terminated`…).
* **Session lifecycle:**
  `initialize` → (`initialized` event) → `setBreakpoints` per file →
  `setExceptionBreakpoints` → `configurationDone` → `launch` / `attach` …
  `stopped` event → `threads`, `stackTrace`, `scopes`, `debug_variables`,
  `debug_evaluate` … `continue` / `next` / `stepIn` … `disconnect`.
* **Capabilities:** `initialize` returns what the adapter supports
  (`supportsConditionalBreakpoints`, `supportsLogPoints`…). An editor must
  degrade gracefully — kernway evaluates conditions itself when it can.
* **Custom requests** are allowed: kernway adds `kernway/setProbes` and a
  `kernway/probe` event for smart logging.

Because the editor only knows DAP, supporting a new language is mostly
*finding or writing an adapter*.

*In kernway:* `crates/studio-dap/src/transport.rs` (framing), `crates/studio-dap/src/session.rs` (client),
`crates/studio-dap/src/server.rs` (kernway's own adapter side), `src/dap/providers/mod.rs`
(how a language plugs in).

## 3. JDWP — how Java exposes its debugger

Every JVM contains a debugger back-end, enabled with
`-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005`.
It speaks the **Java Debug Wire Protocol**, a documented binary protocol:

* **Handshake:** both sides send the 14 ASCII bytes `JDWP-Handshake`.
* **Packets:** `length (4) | id (4) | flags (1)` then either
  `command set (1) | command (1)` (a command) or `error code (2)` (a reply),
  then the payload. Integers are big-endian.
* **IDs:** objects, classes, methods, fields and frames are opaque IDs whose
  sizes the VM tells you once (`VirtualMachine.IDSizes`).
* **Events:** you register interest with `EventRequest.Set` (breakpoint at a
  location, class prepare, method entry, exception…) with a **suspend policy**
  (none / the event thread / all threads). The VM sends `Composite` packets
  with one or more events.
* **Deferred breakpoints:** a class that is not loaded yet has no location;
  register for `ClassPrepare` of that class and set the breakpoint when it
  arrives.
* **Invoking methods** (`ObjectReference.InvokeMethod`) resumes the thread to
  run the call. Afterwards the thread's **frame IDs are invalid** and must be
  fetched again — a classic source of `INVALID_FRAMEID` bugs.

kernway contains its own JDWP client and exposes it as a DAP adapter, so Java
needs no external debugger at all.

*In kernway:* `src/jdwp/client.rs` (wire protocol), `src/jdwp/adapter.rs`
(JDWP → DAP), `src/jdwp/eval.rs` (evaluation, method invocation).

## 4. .NET debugging — why it is harder than Java

The .NET runtime (CoreCLR) has **no network protocol** for debuggers. It
offers **ICorDebug**, a COM-style native API implemented in `libmscordbi`
(shipped with every runtime) plus `dbgshim` (to launch/attach; shipped
separately). A debugger loads these libraries *into its own process* and
calls them through vtables; they talk to the runtime over a private channel.
On top of that a debugger needs **Portable PDB** reading (line ↔ IL offset
maps), **metadata** reading (type and field names), async/lambda-aware
stepping and a C# expression evaluator.

That is why kernway uses **netcoredbg** (Samsung, MIT) — a complete DAP
adapter built on ICorDebug — and downloads it on first use. A native
ICorDebug client in Rust is possible (it would reuse kernway's expression
evaluator) but is months of work, not weeks.

*In kernway:* `src/dap/providers/dotnet.rs`, `src/dotnet.rs`.

## 5. Conditions, logpoints and probes — evaluated by the editor

A conditional breakpoint is a normal breakpoint plus a decision when it hits:

1. the runtime stops the thread;
2. the debugger evaluates the condition / hit count;
3. **false** → resume immediately; **log message** → print and resume;
   **true** → report "stopped" to the user.

kernway implements this once (`src/dap/expr.rs`: a small expression language
with a parser, an evaluator and an `Env` trait each runtime implements), so
Java conditions behave the same everywhere.

A **probe** goes one step further: a breakpoint with suspend policy *none*
or an immediate resume at the *entry of a library method* (e.g. JDBC
`PreparedStatement.execute`), whose arguments are read and turned into an
event — "show me every SQL statement" without changing code.

*In kernway:* `src/dap/expr.rs`, `src/probes.rs`, probe handling in
`src/jdwp/adapter.rs`.

## 6. Processes, pipes and consoles

* A child process has three pipes: stdin, stdout, stderr. Reading them must
  happen on **separate threads** (or with non-blocking I/O): a child blocks
  when a pipe buffer (~64 KB) is full, so reading only stdout can deadlock a
  program that writes a lot to stderr.
* Shell commands run through the user's shell as a login shell
  (`$SHELL -lc`, Unix) — so the user's
  PATH from their shell profile applies, as in their terminal — or `cmd /C`
  (Windows).
* **Killing a tree:** `mvn spring-boot:run` starts a JVM as a grandchild.
  Killing the shell leaves the JVM running; start children in their own
  process group and kill the group (Windows: `taskkill /T`).
* Output parsing on the fly: kernway watches for the JVM banner
  `Listening for transport dt_socket at address: N` to auto-attach.
* A **ring buffer** (fixed maximum number of lines, oldest dropped) keeps
  memory bounded; a monotonically increasing line counter lets views cache by
  absolute line number even after old lines are dropped.

*In kernway:* `src/console.rs`, `src/build.rs`.

## 7. Reading logs

Logs are text written for humans; making them readable means recognising
structure without configuration:

* **ANSI escape codes** (`ESC [ … m`) colour terminal output; strip them first.
* **Prefixes:** Docker Compose prefixes each line with `service-1  | `.
* **Common layouts:** Logback/Spring Boot
  `TIME LEVEL [trace] PID --- [app] [thread] logger : message`;
  .NET `info: Category[eventId] message`; generic `TIME LEVEL message`.
* **Stack traces** are several lines that belong to one event: Java
  `at pkg.Class.method(File.java:12)`, `Caused by:`, `... 12 more`;
  .NET `at Ns.Type.Method() in /src/File.cs:line 21`. Classifying frames by
  package (runtime / library / your code) lets the UI fold the noise.
* **Time zones:** containers usually log in UTC. To show local time, parse
  the timestamp to an absolute instant (epoch milliseconds) and format it
  with the machine's UTC offset. Converting a calendar date to a day number
  is a classic algorithm (`days_from_civil`, Howard Hinnant) — no date
  library needed.

*In kernway:* `src/logfmt.rs`, `console_panel` in `src/app.rs`.

## 8. Immediate-mode UI and staying fast

kernway uses **egui**, an *immediate-mode* GUI: there is no widget tree; every
frame (up to 60 per second) the code describes the whole UI again. That makes
UI code simple (state is just your structs) but puts a rule on performance:
**work per frame must be proportional to what is visible, not to the data.**

* `ScrollArea::show_rows` lays out only the rows on screen (virtualisation).
* Expensive derived data (filtered rows, parsed lines, syntax colours) is
  **cached** and updated incrementally (only new lines are scanned).
* Background work (builds, debugger I/O, agents, file indexing) runs on
  threads and wakes the UI with `request_repaint` when something changed.
* Native dialogs are separate OS windows (egui "viewports").

*In kernway:* `src/app.rs`, `src/dialog.rs`, `src/chrome.rs`.

## 9. Text buffers for huge files

* A **rope** (a balanced tree of string chunks; crate `ropey`) makes inserts
  and deletes O(log n) instead of copying the whole text.
* Files too large to load are **memory-mapped** (`memmap2`): the OS pages
  bytes in on demand; a background thread builds a **line index** (byte
  offset of each line start, found quickly with `memchr`) so any line can be
  displayed instantly.
* Undo is a stack of checkpoints taken between edits.

*In kernway:* `src/buffer.rs`, `src/editor.rs`.

## 10. Syntax highlighting without a parser

kernway's highlighter is a line-at-a-time tokenizer: it scans characters,
recognises comments, strings, numbers, identifiers, and looks identifiers up
in a keyword table. The only state carried from one line to the next is
"inside a block comment?", so highlighting can start at any visible line.
Each token gets a **role** (keyword, type, string…), never a colour; the
theme maps roles to colours, which is why every language looks the same and
one theme change applies everywhere.

*In kernway:* `src/highlight/`, `src/theme.rs`.

## 11. MCP — letting agents operate the editor

The **Model Context Protocol** is JSON-RPC 2.0 over stdio (or HTTP) between
an AI agent (client) and a tool server:

* `initialize` → `tools/list` (name, description, JSON Schema of the
  arguments) → `tools/call` (name + arguments → content: text or images).
* The model chooses tools from their **descriptions** — writing good
  descriptions is the most important part of a tool server.

kernway's `kernway mcp` process is a thin bridge: it forwards calls to the
running window over a local TCP socket protected by a random token, and the
window executes them. Tools carry a **risk level** (read / edit / run) so
anything that runs commands needs the user's approval.

*In kernway:* `src/automation/` (registry, server, MCP bridge),
`src/app/automation.rs` (execution in the window).

## 12. Coding agents and their protocols

An "agent" is a loop: send the conversation and the tool definitions to a
model → the model answers with text and/or **tool calls** → run the tools →
append the results → repeat until the model answers without tool calls.

* **Claude Code** headless: `claude -p --input-format stream-json
  --output-format stream-json`; one JSON object per line; permission requests
  arrive as `control_request` messages that the host answers.
* **ACP (Agent Client Protocol):** JSON-RPC between an editor and any agent
  (Gemini CLI, Goose…): `initialize`, `session/new` (with the MCP servers to
  use), `session/prompt`, streamed `session/update` notifications,
  `session/request_permission`. ACP is to agents what DAP is to debuggers.
* **OpenAI-compatible chat API:** `POST /chat/completions` with `tools`;
  the answer streams as **Server-Sent Events** (`data: {…}` lines), tool-call
  arguments arrive in fragments that must be concatenated.
* **Local models (Ollama):** native `/api/chat` streams NDJSON. Small models
  need help: a real context window (`num_ctx`), fewer tools, edits by exact
  text instead of line numbers, a project map, path correction, detection of
  repeated calls, and a fallback when a server cannot parse tool calls.

*In kernway:* `src/agent/` (one backend per protocol), `src/app/agent_panel.rs`.

## 13. Builds and project models

IDEs understand projects by **reading build files, not running builds**:
Maven `pom.xml` (`<modules>`, packaging, plugins), Gradle `settings.gradle`,
Cargo `Cargo.toml` workspaces, .NET `.sln` + `.csproj` (SDK, OutputType,
TargetFramework) and `launchSettings.json`. Reading is instant; running the
tool is reserved for actually building. Compiler errors are recovered from
build output with per-tool patterns (`File.java:[12,5]`, `File.cs(12,5): error`,
`--> src/main.rs:3:5`).

*In kernway:* `src/build.rs`, `src/dotnet.rs`, `src/dap/providers/java_env.rs`.

## 14. Containers and remote debugging

A debugger attaches to a JVM in a container exactly like to a remote
machine: the JVM listens on `address=*:5005` (all interfaces — `localhost`
inside a container is not reachable from the host) and the port is published
in `compose.yaml`. kernway reads the compose file
(`docker compose config --format json`) to find services, their published
JDWP ports and source modules, and creates attach configurations.

*In kernway:* `src/docker.rs`, Docker detection in `src/dap/providers/java.rs`.

## 15. Files that survive crashes

* **Atomic writes:** write to a temporary file in the same folder, then
  `rename` over the target — readers see the old or the new file, never half
  of one.
* **JSONL** (one JSON object per line) for logs/events: append-only,
  streamable, a crash loses at most the last line.
* Settings that are shared (commit them) and personal state (ignore them)
  live in different files: `.kernway/launch.json` vs `.kernway/workspace.json`.

*In kernway:* `src/workspace.rs`, `src/settings.rs`.

## 16. bash 3.2's `printf %q` and non-ASCII text

macOS still ships bash 3.2 as `/bin/bash`. In a UTF-8 locale its `printf %q`
writes the *first* byte of a non-ASCII character raw and escapes the rest:
`printf %q 'a — c'` gives `$'a ` + byte 0xE2 + `\200\224 c'`. The line is not
valid UTF-8. Reading it with `BufRead::read_line` fails *and* consumes the
bytes, so a line-based protocol silently loses it — and two processes that
wait for each other's next line wait forever.

*In kernway:* the real-bash debugger (`studio-shellsim`, `real.rs`) prints
every variable with `%q`, so one environment variable with an accented
letter hung the session. Protocol lines are now read as bytes
(`read_protocol_line`): bytes that are not UTF-8 are written as the octal
escapes bash meant, and `unquote` turns `\NNN` / `\xHH` back into bytes. The
PowerShell side reads bytes too (`String::from_utf8_lossy`), and the output
pumps never stop on undecodable output (the script would block on a full
pipe). Opening the FIFOs no longer waits forever when bash dies first
(`open_fifos`).

## 17. Comparing `const` tables by address

A Rust `const` is copied into each place that uses it, so two uses of the
same `const SLICE: &[&str]` (or `const S: Struct`) are not guaranteed to
have the same address: `std::ptr::eq(kws, CS_KW)` may be true in one build
and false in another (another codegen unit, another optimisation level).
Use a `static` when identity matters, or better, say what you mean with a
value.

*In kernway:* the highlighters told C# from Java, and Go / Rust from the
other brace languages, with `ptr::eq` on their keyword tables. It worked
while everything sat in one file and broke (C# attributes, Rust macros lost
their colour) as soon as the tables moved to another module. They now carry
the language: `clike::Flavor` and `Syntax::lang`.

## 18. Debugger findings the language matrix brought up

The language matrix (`tests/language_matrix.rs`) checks each language's own
concepts in the Variables view. What it found, and why the fixes are what
they are:

* **Java objects with a `toString()` of their own** (an enum's constant,
  `Optional`, `LocalDate`, `BigDecimal`, the project's records and classes)
  are shown by what `toString()` prints, as IntelliJ does — the object id
  (`LocalDate@19`) says nothing. They still open into their fields. Lambdas
  are hidden classes `Shop$$Lambda/0x…`: shown as "lambda in Shop".
* **.NET** (netcoredbg) gives `{Order}` / `{System.DateTime}` for objects it
  does not describe: kernway asks for their `ToString()` (records, tuples,
  dates and anonymous types read as Visual Studio shows them), and for each
  element of a list of objects.
* **Node 26 and compiled TypeScript**: js-debug's `pauseForSourceMap` relies
  on V8 stopping before a script with a source map runs
  (`beforeScriptWithSourceMapExecution`); with Node 26 it does not stop, so
  the program ran past the `.ts` breakpoints before their `.js` lines were
  known. js-debug also keeps one breakpoint list per file for all sessions,
  so the child session's `setBreakpoints` answered `[]`. kernway now starts
  compiled TypeScript paused on its first line (the map is read by then)
  and continues at once (`kernway.continueEntry`, inherited by the child
  session js-debug opens).
* **zsh counts arrays from 1**: `${a[1]}` is the first element, `$a` is all
  of them and `${#a}` their number. The shell simulator follows bash's
  rules except for these when the script is zsh (`#!…zsh` or `.zsh`).
* **`$?` in an assignment**: `s=$?` saves the previous command's status;
  the assignment's own status is 0 (or its last `$(…)`'s).
* **PL/SQL's own types** — nested tables and VARRAYs (`num_list(1, 2)`,
  NULL until constructed), index-by tables (sorted keys, empty at first),
  RECORD types — are simulated in kernway; a constructor or an element
  reference is never sent to the database (it would fail: ORA-00904). The
  types often live in the package's specification, fetched from the
  database with the body.
* **MySQL**: `BOOLEAN` is `TINYINT(1)` (`TRUE` is stored as 1), and a
  `DECIMAL(p, s)` keeps its `s` places (`12.50`).

### The SQL suite: simulated and real

`tests/sql_suite.rs` runs every case twice — in the simulator (tables must
stay unchanged) and on the database itself — and both must give what the
case expects, so the database is the judge of the expectations. What the
real runs taught:

* Oracle turns numbers into text without the leading zero (`.3333`, `-.5`)
  in `||` and DBMS_OUTPUT; `DECODE` exists only inside SQL statements.
* MySQL keeps a division at 9 decimal places once it is in a variable
  (`SET v = 7 / 2` → `3.500000000`; a SELECT shows `3.5000`): the simulator
  asks MySQL with `SET @kw_sim_value = (…)` for the expressions it does not
  compute itself.
* MySQL: `SELECT … INTO` with no row is only a warning (the variables keep
  their values) unless a NOT FOUND handler is there; `FETCH` past the end
  raises. `'abc' = 'ABC'` is true (the default collation ignores case).
  `ROW_COUNT()` must be the simulator's count — the database wrote nothing.
* `SQL%ROWCOUNT` after FORALL is the total of every element's statement.

## 19. SSH tunnels and databases behind a server

A tunnel is a port forward on an SSH login: `-L` (a port here carried to
`host:port` as the server sees it), `-D` (a SOCKS5 proxy whose connections
leave from the server) and `-R` (a port on the server carried back here).
kernway's own SSH client (kernway-ssh) runs them on the same connection as
the terminals and SFTP. A database "through SSH host X" is a `-L` on a
local port chosen by the system; the database driver connects to
`127.0.0.1:<that port>` and never knows. Tunnels are shared per (login,
database host, port) and opened again when the login dropped.

How the tests prove it is really the tunnel: the database and the cache sit
on a private Docker network with no published port (tests/support/
tunnel-docker.sh); only the SSH server is on it. Direct connections fail;
through the tunnel the cache answers PONG and the database answers queries.
Jump hosts (an SSH login carried over another login's channel) need the
SSH client to run its transport over a channel — asked of the framework.


## The code index (`.kernway/index/code.db`)

Agents used to spend many rounds of grep + read to find where something is and
who calls it. `src/codeindex.rs` keeps a SQLite index per project, refreshed
in the background when the project opens and incrementally (by file mtime)
before each query: declarations from the built-in outline parser, uses by name
per line (outside comments and strings; code inside a string, `${total(x)}`,
counts), and 40-line chunks in an FTS5 table for BM25-ranked search. The MCP
tools `code_search`, `code_symbols` and `code_explore` read it. Uses are
matched by name, so a same-named symbol can appear; `code_navigate` (language
servers) stays the exact answer.

Search is BM25 over code and docs. Docs and comments are kept apart too
(`passages`, each with the symbol it describes): a comment can be out of
date, so a hit on one carries the current source of the symbol it is about,
and `maybe_outdated` when it names code that exists nowhere any more.

A search by meaning (an embedding model, bge-small-en-v1.5 run by candle on
the CPU, over docs and comments) was built and removed on 2026-12-02.
Measured on a 324k-line project: about 10,000 passages to embed, minutes of
CPU (candle's default threads took ~690% of the CPU, half of it spinning at
the UI's own priority; limited to 2 threads ~190%), ~0.9 GB at the peak, a
130 MB model to download — for hits an agent finds anyway by searching other
words and reading the docs. If it ever comes back: batch passages by length
(a batch is padded to its longest: 2.3× faster), limit candle's two pools
(CANDLE_NUM_THREADS and RAYON_NUM_THREADS, set before any thread starts) and
its spin (CANDLE_BARRIER_POOL_SPIN_LIMIT).

Every kind of project: languages without a built-in outline parser use the
table in `src/langs.rs` (comment markers, declaration keywords, the shape of
a declaration), about 45 of them.

**kernway-lang (`.kwl`, `.kwli`).** These files are searched like any code
(before 2026-12-24 `searchable()` skipped them whole: `code_search` found
nothing in them). Their declarations come from kernway-lang's own compiler,
`kwl lsp` (`textDocument/documentSymbol`, `src/codeindex_kwl.rs`): classes,
interfaces, enums with their members, constructors, methods, fields,
constants and top-level functions, each with its whole extent and nested
under its type (`depth`); an `extend Point` block is stored as `Point`, kind
`extension`. Why the language server and not a parser of our own: it is the
compiler, so the index never disagrees with `kwl check`, and it is already
what the editor runs (no build-time dependency on the kernway-lang repo, no
new crate). One `kwl lsp` per index update, started only when a `.kwl` file
changed. Each file is handed over alone, under a scratch name in an empty
temp folder: the server re-checks every program it knows on each opened
document, so the project folder (or the file's real path inside a
`kwl.toml` project) would type-check the whole project once per file.
Measured on kernway-lang's `std/` + `examples/` (112 `.kwl` files): 1,881
symbols in 3.5 s, all from `kwl`.

Without `kwl` (or when it fails), the names are read the generic way — the
declaration table with kernway-lang's keywords and C-style `Type name(…) {`
heads, annotations taken off — and those files are stored with lang
`Kernway (names only)`. `code_index_state` then carries a `note` (also shown
in the Code Index dialog), and they are read again once `kwl` is found.
A `kwl` that is found but fails is remembered per project, program and
program mtime (for the life of the process), so code_search does not start
it — and wait for it — on every update: if it does not start, or fails on 2
files in a row, it is not started again; after one file fails, a fresh
server reads the rest. It is tried again when `kwl` is rebuilt, when the
file changes, or on "Index now". `code_index_state` also says which `kwl` is
used and from where (`kwl.path`, `kwl.from`).

Where `kwl` is: `KERNWAY_LSP_KWL`, else the path the person named for this
project in their own config folder — `<config dir>/kwl-paths.json`,
`{ "<canonical project path>": { "kwl": "/abs/path/kwl" } }`
(`servers::set_project_kwl`) — else kernway's tools or PATH. Never from the
project's own files: a cloned repository's `.kernway/workspace.json` must
not choose a program that kernway runs as soon as the project opens (the
index starts `kwl lsp` without a click). Only absolute paths are taken. The
editor's language server and the index use the same lookup
(`Server::find_in` / `Server::command`).

## Debugging languages that compile to C (Zig, Nim) with LLDB

- **Zig** gives LLDB its types as C structs: a string is `{ptr, len}`, an
  optional slice is null when `ptr` is 0, a tagged union is `{payload, tag}`.
  kernway ships `assets/lldb/kernway_zig.py` (category `zig`), written to the
  tools folder and imported only for `"type": "zig"` — the Rust formatters
  (`lldb_lookup.py`) register for `.*` and would hide every other language's,
  so they are loaded only for Rust programs.
- **Nim** compiles through C with `#line` markers; LLDB sees the C names
  (`count_1`, `items_p0`) and the compiler's temporaries. kernway shows the
  written names, hides temporaries, and rewrites evaluate / watch / breakpoint
  conditions to the C names (conditions are checked by kernway itself after
  LLDB stops). Its line table is not in source order (a `let x = f()` has no
  line of its own; a stop on a line can come before the code above it ran),
  so stepping is only as good as the C mapping — not in the language matrix.
