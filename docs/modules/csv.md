# CSV

## How to use

CSV and TSV files: a table view, rows checked while you type, conversions.

* **Text / Table** at the top right switches between the text and a table with the header row.
* Rows whose number of fields differs from the header are marked red on their line.
* Convert to JSON, YAML, XML, TSV / CSV, or SQL `INSERT` statements (right-click ▸ **Convert to ▸**).

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* Works by itself on the files it knows: open one in the editor.

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `csv_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `csv_state` | Read | The csv module: how each CSV / TSV file is shown (Text or Table, the files not listed are Text). |
| `csv_validate` | Read | Check a CSV / TSV file (its open tab's text, unsaved edits included): rows whose field count is not the header's, empty or repeated column names. Returns the separator, the counts and the problems with their 1-based lines. |
| `csv_rows` | Read | Read rows of a CSV / TSV file: the header and rows offset..offset+limit (0 = the first row after the header), each with its 1-based line. |
| `csv_convert` | Edit | Convert a CSV / TSV file to json, yaml or xml (an array of objects by the header), csv / tsv (the other separator), or sql (INSERT INTO <file name> statements: numbers unquoted, empty = NULL), into `output` (default: next to it). Recorded in Local History. |
| `csv_view` | Read | Show a CSV / TSV file as Text or as a Table (its tab's toolbar does the same); opens it when it is not. Changes no file. |

_Module `csv` 1.0.0._
