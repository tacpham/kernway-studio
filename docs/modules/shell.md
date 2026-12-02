# Shell scripts

## How to use

Shell scripts (sh, bash, zsh, PowerShell): simulate them without changing anything, or debug them for real.

* **Simulate Script…** (right-click a script, or the editor's menu): commands that only read (`ls`, `cat`, `grep`, `git status`…) run — on this computer, a Remote Host or a container — so branches go the real way; commands that change something (`rm`, `mv`, `cp`, `docker run`…) are shown, never run.
* Give the arguments and the answers to `read` / `Read-Host`; step through it in the Debug window like any program.
* Debug for real runs the script with the debugger attached (after you confirm).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Works by itself on the files it knows: open one in the editor.

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `shell_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `shell_state` | Read | The shell module: the Simulate dialog (script, target, arguments) or the Run-for-real question when shown, and per script what the last simulation did by line (ran · exit code, would … (not run)). |
| `shell_simulate` | Run | Step through a shell script (sh / bash / zsh, or PowerShell .ps1) WITHOUT letting it change anything: control flow, variables and builtins run in kernway; read-only commands (ls, cat, grep, git status, Get-ChildItem…) run for real on the target so branches go the real way; commands that change something (rm, mv, cp, mkdir, systemctl, docker run, curl -X POST, Remove-Item, Set-Content… and any unknown command) are previewed and NEVER run, their file effects kept in a simulated file system. Starts a debug session (debug_* tools to step, inspect, evaluate; events kind cmd-run / cmd-write). target: local (default), ssh:<Remote Host>, docker:<container>. |
| `shell_debug_real` | Run | Debug a shell script FOR REAL under bash / PowerShell: every command has its real effect (files deleted are gone). Stops on its first line; step with debug_* tools. Prefer shell_simulate. |
| `shell_simulate_dialog` | Read | Show the Simulate dialog for a script (as Simulate… does), for the person to choose where and with what to simulate it. |

_Module `shell` 1.0.0._
