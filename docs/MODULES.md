# kernway modules

> Making a module and signing it, step by step: [MODULE-AUTHORS.md](MODULE-AUTHORS.md).

kernway studio is a core (window, tabs, editor, project, tasks, debugger, Local History, MCP…).
Every feature on top of it is a **module**: the built-in ones in `src/modules/`, and modules
added later. A module keeps its own state, asks the core through `Host`, and contributes through
the hooks of `Module` (`src/module/mod.rs`). A stripe icon is only one kind of contribution;
most modules have none.

## The module standard

Every module must meet it. `module::conformance` checks it: the tests run it on every built-in
module, and `App::add_module` refuses a module that fails it, giving the reasons.

1. **Identity.** `id` is unique and uses lowercase `a-z 0-9 -`. `description` says in one line
   what the module does.
2. **Agents can reach it through MCP.** A module is never UI-only.
   - It has a `<id>_state` tool (risk Read). The tool returns the module's current state as a
     JSON object in every situation: no project open, nothing selected, and so on.
   - Every action a person can take in its UI also has a tool.
   - Its tools are named `<id>_…`, with `-` written as `_`. Each tool has a description, an
     `object` JSON schema for its arguments, and the right risk:
     - Read only looks.
     - Edit changes files or state.
     - Run starts processes.

     The person approves Edit and Run first.
   - Each tool also says whether it acts on the screen (`screen: true`, or `.on_screen()`):
     it opens or closes tabs, tool windows or dialogs, moves the focus, or reads or drives
     what is shown. Flows running at the same time take the screen in turn for these tools.
     kernway logs a WARN when an unmarked tool changes the screen, and a test calls every
     unmarked Read tool to catch one.
3. **Tool windows** are named `<id>` or `<id>-…`, and agents can open them with `show_tool_window`.
4. **Only `Host`.** A module never touches the app's or another module's state. When it needs
   something the core lacks, that service is added to `Host`, so every module can use it.
   `Host` is the sum of small capability traits — `UiHost` (window, status, tool windows),
   `TabsHost` (tabs, text, caret, problems), `WorkspaceHost` (project, files, saving),
   `HistoryHost` (Local History), `SecretsHost` (encrypted settings), `BusHost` (services,
   extension points, channels). A new method goes into the trait it belongs to; a helper
   that needs only one capability takes that trait (`&dyn TabsHost`), not the whole `Host`.
   A service's contract (its argument and answer types, and a typed client function) lives
   in `src/module/services.rs`, not in the module that provides it: the caller and the
   provider share the types, and neither imports the other.
5. **Its commands run its tools.** A menu item, shortcut, Find Action entry or right-click item
   (`Command`) calls one of the module's MCP tools, exactly as an agent would. Whatever a person
   can do, an agent can do too. Its shortcuts must not clash with kernway's or another module's
   (`add_module` refuses them).
6. **kernway works without it.** The core is a whole editor on its own, and every other module
   still works when one is left out. A module that needs another lists it in `requires`, and is
   not loaded without it. One that only works *better* with another asks `Host` and does without.

The core is the editor: text, undo and Local History, code insight through language servers,
navigation, refactoring, templates, Structure, the project tree, tabs, settings, and MCP. Everything
else is a module. The tests check rule 6 as it is meant: `the_core_alone_is_a_whole_editor`
removes every module, and `kernway_works_with_any_one_module_left_out` removes each one in turn.

Agents discover modules with the core tool `modules`. It lists each module's id, description,
tool windows and tools, with the `<id>_state` tool named.

## Contribution points (hooks)

| Hook | For |
|---|---|
| `editor_chrome` | a kind of file in the editor: a toolbar, a side pane, or a preview instead of the text |
| `tool_windows`, `tool_window_ui`, `tool_window_opened` | a stripe icon and its panel, on any side: `Side::Left` (top of the left stripe, panel left of the editor), `Side::Bottom` (bottom of the left stripe, panel under the editor), `Side::Right` (right stripe, panel right of the editor). One window per side is open at a time, core or module |
| `tab_title`, `tab_ui`, `tab_closed`, `tab_takes_keys` | tabs the module draws (`Host::open_module_tab`); a tab that uses plain function keys itself (the SFTP file manager's F3–F8) keeps them from the core |
| `dialogs` | its dialogs and popups, every frame |
| `mcp_tools`, `mcp_call`, `mcp_wait`, `mcp_timeout` | its tools for agents; answers that come later use `McpReply::Later` (and may answer a timeout themselves) |
| `poll` | background results, every frame |
| `save_state`, `restore_state` | what it keeps per project (`.kernway/workspace.json`) |
| `quick_session_started`, `quick_session_work`, `quick_session_files` | work done with no project open |
| `commands` | menu bar items in kernway's menus (`Menu::File/View/Code/Navigate/Run/Tools`) or a menu of its own (`Menu::Own("Docker")`, after Tools), grouped in submenus (`.submenu("…")`); shortcuts; Find Action |
| `toolbar` | icon buttons on the main toolbar (top, beside Search) |
| `status_items` | texts in the status bar (bottom right), clickable |
| `context_menu` | items in right-click menus, in submenus too: a Project tree file or folder, a tab, the editor at the caret. Inside its own panels a module draws its own right-click menus |
| `decorations` | problems (wavy underline and gutter sign), end-of-line hints, gutter badges, stripes, breakpoints and the execution line on an editor tab |
| `gutter_event` | a click in the gutter (toggle, enable, edit a breakpoint) |
| `toolbar_ui` | widgets of its own on the main toolbar (the run configuration picker) |
| `tree_marks` | red marks on the Project tree, with the reason as tooltip |
| `on_event` | project opened or closing, file saved, moved or deleted, another tab shown, kernway quitting, the encrypted settings unlocked |
| `completions` | the completion list in a kind of file it serves (SQL: the database's names). The core draws the list, handles its keys and inserts the choice; the module only answers `Show` / `Keep` / `Close` |
| `goto_declaration` | Go to Declaration (⌘B, Ctrl+click) in a kind of file it serves, before the language server |
| `may_leave`, `holds_leave` | a say in leaving the project (another folder, quitting): `false` = it asks the person first and calls `WorkspaceHost::continue_leaving` when they agree (uncommitted database changes). `holds_leave` holds Cmd+Q / Dock ▸ Quit on macOS meanwhile |
| `person_only` | the title of its dialog that only the person may answer (a master password) while it is open: input that does not come from the person — synthetic input — is refused meanwhile. `UiHost::person_only_dialog` gathers them with the core's own (the approval of an agent's action) |
| `requires` | the modules it cannot work without |
| `version`, `source` | what its signature covers: its version, and its code (`src/modules/<source>.rs` or `<source>/`; modules sharing code share a source) |

## Between modules

A module reaches another module's work three ways, all JSON so modules compiled to WASM can use
them later. The provider is listed in `requires`, so kernway loads it first and leaves the user
out when it is turned off.

| Way | Provider | User |
|---|---|---|
| **Service**: a call and its answer | `services` (`["tasks"]`), `serve("tasks.run", args)` | `Host::call("tasks.run", args)` |
| **Extension point**: what others add to it | `extension_points` (`["run-debug.adapters"]`); reads them with `Host::contributions` | `contributes` (`Contribution { point, data }`) |
| **Channel**: messages each way, from any thread (a debug adapter's protocol) | `open_channel(name, args)` returns a `Channel` | `Host::open_channel(module, name, args)` |

While one of its hooks runs, a module is lent out of the app and the others stay in, so it can
call them; it cannot call itself. Service names are unique among the loaded modules; extension
points are named `<id>.…`; a module contributes only to points of modules it requires.

Still to come: loading user modules written in Rust and compiled to WASM.

## Moving a feature out of the core

Every feature moved out of the core goes through the same steps, in this order:

1. **Restore point** — `kernway history snapshot -m "before <id> module migration"`; note
   the size it added.
2. **Map it** — every place the core touches the feature (fields, frame calls, menus, keys,
   tool windows, MCP tools, tests, docs); nothing of it may stay behind.
3. **Host first** — what the module needs and the core lacks becomes a method of the right `Host`
   capability trait (or an
   extension point / service of another module), written for every module, not for this one.
4. **The module** — `src/modules/<id>.rs` or `<id>/`: its state, hooks, a `<id>_state` tool,
   a tool for every action. Libraries (protocols, parsers, drivers) stay in `src/` as libraries
   it uses.
5. **Tools named after it** — a core tool that moves takes the `<id>_` prefix; the rename goes
   into `automation::RENAMED` and the table below (old names then answer with the new one).
   Names that already fit stay.
6. **Out of the core** — delete the old code, the fields and the special cases; the core
   builds without it.
7. **Prove it** — `cargo test`; its live tests; `kernway module sign-builtin`, then
   `kernway module verify --strict`; the UI tour, looking at its pictures.
8. **Write it down** — this file (what the module does, the `Host` services it brought),
   docs/ARCHITECTURE.md, the README's tool list.

## Renamed tools

| Old name | New name |
|---|---|
| `sql_tables` | `db_sql_tables` |
| `sql_simulate` | `db_simulate` |
| `sftp_show` | `ssh_sftp_show` |
| `sftp_list` | `ssh_sftp_list` |
| `sftp_open` | `ssh_sftp_open` |
| `sftp_download` | `ssh_sftp_download` |
| `sftp_upload` | `ssh_sftp_upload` |
| `build` | `run_build` |
| `console_output` | `run_output` |
| `wait_for_console` | `run_wait` |
| `stop_task` | `run_stop` |
| `wait_for_stop` | `debug_wait` |
| `breakpoint_set` | `debug_breakpoint_set` |
| `breakpoint_remove` | `debug_breakpoint_remove` |
| `breakpoints_list` | `debug_breakpoints` |
| `breakpoints_clear` | `debug_breakpoints_clear` |
| `stack_trace` | `debug_stack` |
| `select_frame` | `debug_frame` |
| `variables` | `debug_variables` |
| `evaluate` | `debug_evaluate` |
| `dap_request` | `debug_dap_request` |
| `events` | `debug_events` |
| `wait_for_event` | `debug_wait_event` |
| `probes_get` | `debug_probes` |
| `probes_set` | `debug_probes_set` |
| `console` (tool window) | `run` |
| `database` (tool window) | `db` |
| `events` (tool window) | `debug-events` |

## Signatures

Every module says who made it. Its author signs it with their own Ed25519 key: the signature
(`src/module/sign.rs`) names them (name and email) and covers a SHA-256 digest of the module's
files and its version, so a changed file or a different name on it shows. kernway checks it when
the module is loaded; people see the result in Main Menu ▸ Modules…, agents in `modules`
(`signature.trust`: `verified`, `local`, `unknown-key`, `modified`, `bad-signature`, `unsigned`).

A signature proves the module was not changed since that key signed it; whose key it is comes from
trust: the publishers built into kernway (`sign::PUBLISHERS`), and the author's own keys on this
computer (modules in development). Keys of authors selling in the store will be certified by it.

```sh
kernway module keygen --name "Your Name" --email you@example.com   # once; the secret key stays in <config>/kernway/keys
kernway module sign <file|folder> --id <id> --version 1.0.0         # a module of yours
kernway module sign-builtin                                         # kernway's own (from the repository root)
kernway module verify [--strict]                                    # what kernway makes of the built-in ones
```

The built-in modules' signatures are in `assets/module-signatures/`. After changing a built-in
module, its signer re-signs it: until then it shows as changed, and a release build
(`scripts/build.sh`) stops.

## Writing one

1. Create `src/modules/<id>.rs` or `src/modules/<id>/`, with a struct that implements `Module`.
2. Implement `id`, `description` and `<id>_state` first, then the hooks it contributes to.
3. Add it to `modules::builtin()`, or later load it as a native module.
4. Check it with `cargo test` (the standard check, plus its own UI tests through MCP) and
   the UI tour (`KERNWAY_TOUR=<dir> cargo test --test ui_tour`).

Built-in examples: `markdown` (editor chrome, per-project state, commands in View and Find
Action, right-click items) and `http` (a tool window, its own tab, a file kind, MCP tools with
waits, quick session, "Send" on the request under the caret) and `xml` (checking while typing through `Host::set_problems`, a dialog, right-click items on XML files, an MCP tool that waits). The data formats: `json` (schema, JSONPath dialog,
Convert to ▸ submenu), `csv` (a Table view instead of the text, per-file view kept in the
project) and `yaml`, `toml`, `properties`, `ini` — four modules built from one shape
(`src/modules/formats.rs`, `source = "formats"`). They share the format library `src/data/`
(parse with lines, convert through `serde_json::Value`), which the database export / import
can use too. JSON and YAML files are checked against their JSON Schema as VS Code and
IntelliJ find it (`src/data/schemas.rs`): the one a file names (`"$schema"`, the
`# yaml-language-server: $schema=` comment), else SchemaStore's catalog by file name
(package.json, tsconfig.json, docker compose, GitHub workflows…), else Kubernetes' by
`apiVersion` / `kind`. Schemas from the web are downloaded once and kept in
`<config>/kernway/schemas/` (an older copy is used without a network); `KERNWAY_OFFLINE=1`
downloads nothing (the tests and the UI tour run that way). The test module `Kit` in
`tests/ui_acceptance.rs` uses every contribution point: its own menu with a submenu, a toolbar
button, a status item and a tool window on each side.

`vault` shows how a module uses a shared core service. The encrypted project settings
(`.kernway/secrets.json`: database connections, SSH hosts…) are the core's, because many tools
keep secrets there, and kernway works without the module, only locked. The module is how a
person deals with the master password:

- the Unlock / Set / Change dialogs, File items that follow the state, and a "Settings locked"
  status item;
- MCP tools that let an agent see the state and open a dialog for the person;
- `Host::secrets`, `secrets_wanted` (the core asks: "unlock", "set one") and `secrets_do`.

No tool takes or returns a password.

`docker` adds a Services window at the bottom: each compose service with its state and ports,
and the logs of the one selected. It also has its own Docker menu and an "N/M running" status
item. Compose commands go through the `run` module's service (`module::services::run::task` / `result`), which
runs them in the Run console, and `docker_compose` waits for them. The compose library (`src/docker.rs`) stays in the
core, because project recognition and the Java debugger's "Docker: <service>" attach
configurations use it.

`shell` covers shell scripts: the Simulate… / Debug (runs for real) bar over a script, the Simulate
dialog, Simulate Script… on the editor's right-click menu, and what the last simulation did on each
line, as editor hints. The simulator engine is the `studio-shellsim` crate and runs as a debug adapter. The
module starts it through the `debug` module's service (`module::services::debug::start`), reads its events
through `module::services::debug::events`, and lists the Remote Hosts the simulator knows (`shellsim::target::remote_names`). The `ssh` module publishes the hosts (and how
to log in to those that can) to the simulator, so a session started from Run/Debug Configurations
can use them too; the core only refuses a session whose host cannot log in yet.

`db` is everything about databases: the Database tool window (left), a SQL file's toolbar,
results under the query (`editor_chrome`), R/W badges and problems (`decorations`), completion
from the catalog (`completions`), Go to Declaration (`goto_declaration`), the SQL items of the
editor's right-click menu (`context_menu`, each running `db_sql_action`), ER diagrams (its own
tabs, and `.kwdiagram` files drawn instead of their text), export / import / backup / restore,
entity code, and the `db_*` tools. It asks before the project is left while changes are not
committed (`may_leave`; `holds_leave` holds Cmd+Q on macOS). It brought to `Host`: `tabs`,
`tab_focused`, `set_caret`, `tab_edit` (`TabsHost`), `continue_leaving` (`WorkspaceHost`), the
`SecretsChanged` event, and the `completions` / `goto_declaration` / `may_leave` hooks. It offers
the `db` service (`db.dialect`, used by Reformat Code) and uses the `vault` service
(`vault.ask_unlock`, the navigator's Unlock… button) and the `debug` service (Simulate…). The
drivers, the catalog, transfers and the SQL simulator stay libraries in `src/db` and
`src/sqlsim`.

`coverage` runs Run ▸ Run Tests with Coverage through the `run` service and draws its result with
`Decor::stripes` (green, yellow and red by each line, with the hits in a tooltip) and
`Decor::scroll_marks` (lines never run, on the scrollbar). Its Coverage tab is a module tab. The
editor itself knows nothing about coverage, and the engines and report parsers stay in
`src/coverage.rs`.

`terminal` gives shells on this computer (the user's `$SHELL`, or PowerShell on Windows; `KERNWAY_SHELL`
overrides it) in a bottom tool window: several sessions, Alt+F12, and Open in Terminal on the Project
tree. The shell runs in a pseudo-terminal (`src/pty.rs`, alacritty's `tty`: a pty, or ConPTY on
Windows) and is drawn by the same widget as the SSH consoles (`src/terminal.rs`). While it has the
keyboard it calls `Host::claim_keyboard`, so the core leaves it the Ctrl keys (⌃D, and on Windows /
Linux every Ctrl shortcut). An agent typing into it (`terminal_send`) is a Run action, which the
person approves.

`git` is the largest module so far. It has two tool windows: Commit, on the left, with ⌘0 / Alt+0, and
the Git history window at the bottom. It also has its own Git menu (⌘K, ⇧⌘K, ⌘T, and ⌥⌘Z while the
Commit window is open), and Git items on the right-click menus of the tree, the tabs (in a Git
submenu) and the editor. In the editor, the annotate column is a `Decor::annotations` column, and
`Module::annotation_clicked` hears a click on it.

Before an action rewrites files (checkout, merge, pull, stash…), the module calls
`Host::history_checkpoint` with the uncommitted files, so Local History can undo the action.
`Host::save_all`, `reload_open_files`, `tab_lines` and `tab_dirty` cover the rest. Any module can
use the icons kernway bundles through `Icon::Glyph`. Local History stays in the core, as do its
right-click items. `src/git.rs` and `src/vcs.rs` stay in the core as libraries.

`ssh` is Remote Hosts: the navigator on the left (hosts by folder, the host form, the JSON view,
Import of `~/.ssh/config`), terminal tabs on a host, and the SFTP file manager tab. The hosts are
kept in the project's encrypted settings through `Host::secret_get` / `secret_put`. A server file
opens in the editor as a local copy; the module hears `Event::FileSaved` and uploads it, asking
first when the server's file changed since (the overwritten version stays in Local History through
`Host::history_checkpoint`). The file manager's F3–F8 keys are its own (`Module::tab_takes_keys`).
The logins (the `studio-ssh` crate) and the terminal widget (`src/terminal.rs`) stay in the core as libraries.
Its tools are `ssh_*`; the file manager's are `ssh_sftp_*` (they were `sftp_*`).

`run` runs shell commands (tasks) from the project's folder and owns the Run window, where the
output of everything kernway runs ends up. Other modules use it through its `run` service:
`run.task` / `run.result` (with typed helpers `module::services::run::task` and `result`, as docker and
coverage do, listing `run` in `requires`), `run.stop`, `run.running` and `run.log` (lines for the
console). The core's own messages and the debugger's output go there through `run.log` too, and
`run.jdwp_port` hands the core the JDWP port of a JVM started with Run Task… "attach". With it,
`Host::run_task` / `task_result` left the core. `src/console.rs` (processes, the buffer) stays a
library.

`debug` owns the debugger (`crate::modules::debug::controller::Debugger`, on the libraries in `src/dap` and
`src/jdwp`) and everything a person sees of it. The core editor still draws breakpoints and the
execution line, but they come from the module (`Decor::breakpoints`, `Decor::exec_line`) and
gutter clicks go back to it (`Module::gutter_event`). The run widget is its `toolbar_ui`; the
debugger's actions are commands in the Run menu with IntelliJ's keys, greyed when they cannot
run (`Command::enabled`: a disabled command leaves its key to others); "Start Debugging" is on the
welcome screen (`Menu::Welcome`); the readiness check marks the Project tree (`tree_marks`);
inline values are `Decor::hints`, starting at the method around the line
(`Host::enclosing_function`). Its windows are `debug` and `debug-events`. Other modules use the
`debug` service (`module::services::debug::start`, `configs`, `events`; `debug.toggle_breakpoint`,
`debug.attach`…): shell requires it, the core calls it for the command line's `--debug`,
`--attach`, `--bp`, `--configurations` and for `sql_simulate`. `Host::start_debug`,
`debug_configs` and `debug_events` left the core; the tools were renamed `debug_*` (see below).

`agent` is the Agent chat on the right (Claude Code, Codex, ACP agents, local or hosted models;
the backends stay in `src/agent`). It reads the editor's context through `Host::tab_path`,
`tab_caret`, `tab_selection` and `tab_text`, and reports each turn to Local History through
`Host::history_agent` (`AgentStep::TurnStart`, `FileBefore`, `Tool`, `ToolDone`, `TurnEnd`), so
a turn's edits are one decision, undone as a whole. It stops its agent on `Event::Quitting`. With
it, the right side holds only modules' windows.

Local History from the command line: `kernway history snapshot [dir] -m "…"` records a restore point
and prints how much it added (only changed files are stored, compressed). `kernway history size`
prints what the store takes.
