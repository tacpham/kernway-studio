# JSON

## How to use

JSON, JSONC, JSON5 and JSON Lines: checked while you type, queried, converted.

* Syntax errors and keys given twice are marked on their line; the file's JSON Schema (`$schema`, or the one SchemaStore knows for its name — `package.json`, `tsconfig.json`…) is checked too.
* **Query with JSONPath…** (right-click): type a query such as `$.items[?@.qty > 1].sku`; the matches are listed and jump to their line.
* Convert to YAML, TOML, CSV, XML or Properties (right-click ▸ **Convert to ▸**).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Works by itself on the files it knows: open one in the editor.

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `json_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `json_state` | Read | The json module: the schema each checked file was checked against (its $schema, or SchemaStore's by file name; with the error if it could not be had), whether downloads are off (KERNWAY_OFFLINE), and the JSONPath dialog if open (file, query, number of matches). |
| `json_validate` | Read | Check a JSON / JSONC / JSON5 / JSON Lines file (its open tab's text, unsaved edits included): syntax, keys given twice, and a JSON Schema — `schema` (a file or URL), else the one the file names with "$schema", else SchemaStore's for its file name (package.json, tsconfig.json…). Schemas from the web are downloaded once and kept. Returns the problems with their 1-based lines (none = valid) and the schema used. |
| `json_query` | Read | Run a JSONPath query (RFC 9535, e.g. $.items[?@.qty > 1].sku) on a JSON file. Returns each match: its 1-based line, JSON pointer and value. |
| `json_convert` | Edit | Convert a JSON file to yaml, toml, csv, tsv, xml or properties, into `output` (default: next to it, same name, the new extension). Recorded in Local History. CSV needs rows (an array of objects or arrays); TOML a table at the top and no nulls. |
| `json_query_dialog` | Read | Open the JSONPath dialog on a JSON file (as its right-click item does), optionally with a query. Changes no file. |

_Module `json` 1.0.0._
