# YAML

## How to use

YAML files checked while you type: syntax, keys given twice, and their JSON Schema.

* The schema comes from a `# yaml-language-server: $schema=…` comment, from SchemaStore by file name (Docker Compose, GitHub workflows…), or from Kubernetes by `apiVersion` / `kind`; each `---` document is checked on its own.
* Convert to JSON, TOML or Properties (right-click ▸ **Convert to ▸**).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Works by itself on the files it knows: open one in the editor.

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `yaml_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `yaml_state` | Read | The yaml module: the files it handles (.yaml, .yml) and how many it has checked. |
| `yaml_validate` | Read | Check a .yaml, .yml file (its open tab's text, unsaved edits included): syntax, and keys given twice where the format reads the later one silently. Returns the problems with their 1-based lines (none = valid). |
| `yaml_convert` | Edit | Convert a .yaml, .yml file to json, toml, xml, properties into `output` (default: next to it, the new extension). Recorded in Local History. |

_Module `yaml` 1.0.0._
