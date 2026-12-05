# .properties

## How to use

Java `.properties` and `.env` files checked while you type (lines without a key, keys given twice) and converted to JSON or YAML (right-click ▸ **Convert to ▸**). A Kernway app's `deploy.properties` and `application.properties` are also checked against the keys kernway-cli and the app's code read — see [Kernway apps](kernway.md).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Works by itself on the files it knows: open one in the editor.

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `properties_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `properties_state` | Read | The properties module: the files it handles (.properties, .env, .env*) and how many it has checked. |
| `properties_validate` | Read | Check a .properties, .env, .env* file (its open tab's text, unsaved edits included): syntax, and keys given twice where the format reads the later one silently. Returns the problems with their 1-based lines (none = valid). |
| `properties_convert` | Edit | Convert a .properties, .env, .env* file to json, yaml into `output` (default: next to it, the new extension). Recorded in Local History. |

_Module `properties` 1.0.0._
