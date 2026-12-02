# INI

## How to use

INI files (`[section]`, `key = value`) checked while you type (broken lines, keys given twice in a section) and converted to JSON, YAML or TOML (right-click ▸ **Convert to ▸**).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Works by itself on the files it knows: open one in the editor.

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `ini_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `ini_state` | Read | The ini module: the files it handles (.ini, .cfg) and how many it has checked. |
| `ini_validate` | Read | Check a .ini, .cfg file (its open tab's text, unsaved edits included): syntax, and keys given twice where the format reads the later one silently. Returns the problems with their 1-based lines (none = valid). |
| `ini_convert` | Edit | Convert a .ini, .cfg file to json, yaml, toml into `output` (default: next to it, the new extension). Recorded in Local History. |

_Module `ini` 1.0.0._
