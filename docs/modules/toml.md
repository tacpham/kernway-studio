# TOML

## How to use

TOML files checked while you type (syntax, keys given twice, with their line) and converted to JSON, YAML or Properties (right-click ▸ **Convert to ▸**).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Works by itself on the files it knows: open one in the editor.

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `toml_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `toml_state` | Read | The toml module: the files it handles (.toml) and how many it has checked. |
| `toml_validate` | Read | Check a .toml file (its open tab's text, unsaved edits included): syntax, and keys given twice where the format reads the later one silently. Returns the problems with their 1-based lines (none = valid). |
| `toml_convert` | Edit | Convert a .toml file to json, yaml, properties into `output` (default: next to it, the new extension). Recorded in Local History. |

_Module `toml` 1.0.0._
