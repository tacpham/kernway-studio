# Terminal

## How to use

Shells on this computer (zsh, bash, PowerShell…) in a window at the bottom.

* **View ▸ Terminal** (**⌥F12**) opens it in the project's folder; **New Terminal** adds a session; right-click a folder in the Project tree ▸ **Open in Terminal** to open one there.
* Several sessions, each in its own tab; colours, cursor keys and full-screen programs work as in your usual terminal.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Terminal — a shell on this computer** — tool window, bottom side
* View ▸ **Terminal** · `⌥F12`
* View ▸ **New Terminal**

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `terminal_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `terminal_state` | Read | The local terminals: each session's id, name, folder, shell, whether it still runs (exit code once it ended) and the title the program set; which one is shown. |
| `terminal_show` | Read | Show the Terminal tool window (a shell starts in the project's folder if none is open). |
| `terminal_open` | Edit | Start a new shell session (the user's shell: zsh, bash, PowerShell…) in `cwd` (default: the project's folder) and show it. Returns its id. |
| `terminal_send` | Run | Type `text` into a terminal session, then Enter (unless enter=false): it runs as if the person typed it. Read the result with terminal_screen. Prefer run tools (build, docker_compose…) when one fits. |
| `terminal_screen` | Read | The text on a terminal session's screen now (what the person sees), with the cursor's row and column. |
| `terminal_close` | Edit | Close a terminal session (its shell is hung up, as closing a terminal window does). |

_Module `terminal` 1.0.0._
