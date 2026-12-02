# Databases

## How to use

Connect to PostgreSQL, MySQL / MariaDB, Oracle, SQL Server, SQLite, MongoDB and Redis; browse them, write SQL, and move data.

* The **Database Navigator** (left stripe): connections by folder, then schemas, tables, views, packages and routines. **+** adds a connection — a form per database type, or the connection file; passwords are kept in the encrypted vault (see Vault).
* Open or create a `.sql` file and pick its connection: run a statement or the whole file, results open as a tab with paging, editing, export. Completion knows the tables and columns.
* **Simulate** a procedure or package: reads run for real, writes are only previewed — nothing is changed.
* ER diagrams of a schema, export / import of data (CSV, JSON, SQL), backup and restore, and entity code (JPA, EF Core…) generated from tables.

* **Through SSH**: a database that only a server can reach (behind a bastion) — pick that Remote Host in the form's *Through SSH* (or `"ssh": "<host>"` in the connection); kernway opens an `ssh -L` tunnel on its login and connects through it.

<!-- GENERATED below by scripts/module-docs.py from the running kernway: do not edit by hand -->

## Where to find it

* **Database Navigator — connections by folder, tables, packages…** — tool window, left side

## For agents (MCP)

Every action above is also a tool, so an agent connected to kernway can do it. State: `db_state`. Read tools only look; Edit tools change files or settings; Run tools start something.

| Tool | Risk | What it does |
|---|---|---|
| `db_state` | Read | The Database module's state: connections (connected, selected, uncommitted changes), the active SQL file and its connection, the console's last result, running transfers. |
| `db_file_usages` | Read | Find Usages of the PL/SQL unit a file holds (.pks .pkb .pck .prc .fnc .trg; the unit is the file's name), on the file's connection: shown in the Usages window. |
| `db_sql_action` | Run | Do what a SQL file's menu does, in the active SQL tab at the caret: run (the statement), script (every statement), explain, measure, compile, simulate (opens the dialog), spec / body (the other part of a package), declaration, usages, hierarchy, diagram (relations of the table at the caret). |
| `db_connections` | Read | Database connections of the project (.kernway/connections.json): name, type (mysql, postgres, oracle, sqlserver), host, port, database / service name, user, readOnly, connected — plus which types are available. |
| `db_connection_set` | Edit | Create or update a database connection, saved in the project's encrypted settings (.kernway/secrets.json; needs them unlocked). password may be ${env:NAME}. With no project open, a quick session is created first. |
| `db_connection_form` | Read | Open the connection form in the editor for the user (empty, or an existing connection by name, or prefilled with the given fields) — e.g. to let them type the password. |
| `db_query` | Run | Run one SQL statement on a connection and return columns + rows (text, null = SQL NULL), or rows affected. Read-only connections refuse writes. |
| `db_export` | Run | Export query results typed (numbers stay numbers, NULL → null) as csv, tsv, json, jsonl, xml, markdown or sql (INSERT statements). Exports the result shown in the console, or runs `sql` first. Writes `path` (relative to the project) or returns the text. |
| `db_show_value` | Read | Open the value viewer on a cell of the console's result (row 0-based, column name or index) — full text, pretty JSON/XML, hex for binary — and return it. |
| `db_tables` | Read | Tables and views of a connection's database/schema. |
| `db_columns` | Read | Columns of a table: name, type, nullable. |
| `db_objects` | Read | Every object of a connection's schema (tables, views, packages, procedures, functions, triggers, sequences…) with valid = compiled without errors. Cached; refreshed in the background. |
| `db_explain` | Read | The execution plan of a statement (not run): the database's plan text, its steps, and hints (full scans, missing statistics, filesort…). |
| `db_measure` | Run | Run a statement and measure it: elapsed time, rows, and server counters (Oracle: logical/physical reads, sorts, redo — if V$MYSTAT is readable; MySQL: handler reads, temporary tables, sorts). |
| `db_commit` | Run | Commit the open transaction of a manual-commit connection (see uncommitted in db_connections). |
| `db_rollback` | Edit | Roll back the open transaction of a manual-commit connection. |
| `db_compile` | Run | Recompile a stored unit (Oracle: package — spec and body —, procedure, function, trigger, view) and return its compile errors with lines. |
| `db_export_data` | Edit | Export whole tables — or every row of a SELECT (`query`, saved as `name`) — to files, streamed (no row limit): format csv \| tsv \| json \| jsonl \| xml \| sql \| markdown, one file per table in `dir` (project-relative; default exports/<connection>-<time>). xml with xsd=true also writes <name>.xsd (column types, NULLs allowed, lengths) and points the XML at it. For sql: ddl=true adds CREATE TABLE, data=false writes only the DDL, one_file=true puts every table in one script. No tables = every table of the connection. Waits and returns the files and row counts. |
| `db_import_data` | Run | Import a file (csv, tsv, json, jsonl, xml — or a .sql script, run statement by statement) into a table, in one transaction: an error rolls everything back. Columns by name, or `mapping` {file column: table column}. truncate=true deletes the table's rows first. A production connection needs confirm_production=true (ask the user first); read-only connections refuse. |
| `db_backup` | Edit | Back up a connection's whole database with the database's own engine, so nothing is lost: SQL Server BACKUP DATABASE (.bak, verified), Oracle Data Pump (schema), pg_dump (whole PostgreSQL database), MySQL dump like mysqldump (with events, binary in hex), SQLite file copy. Written as a `<name>.kwbackup` folder in `dir` (project-relative; default backups/) with manifest.json holding an inventory: every object of the catalog, each table's rows and content checksum. portable=true adds kernway's portable SQL script. Refused while the session has uncommitted changes. Waits; returns the engine, files and inventory summary. |
| `db_restore` | Run | Restore a `.kwbackup` folder (from db_backup / Backup…) on a connection of the same database type, then compare the restored database with the backup's inventory: returns identical=true, or every difference (missing / extra objects, tables whose rows differ). mode: empty (default: the database is emptied first and ends up exactly as backed up), replace, keep. A portable .sql script is run instead (mode default replace; not verified). Replaces data: a production connection needs confirm_production=true (ask the user first); read-only connections refuse. |
| `db_table_details` | Read | A table's columns, primary key, foreign keys (to other tables), the foreign keys of other tables pointing at it, and its indexes. |
| `db_dependencies` | Read | What a database object uses and what uses it (Oracle: the dependency catalog; MySQL: read from the stored code). |
| `db_find_in_source` | Read | Every line of stored code (packages, procedures, functions, views, triggers) that mentions a name, with its line. |
| `db_diagram` | Read | Open an ER diagram in the editor: one table and its related tables, or the whole schema (no table). Returns the diagram's Mermaid text once loaded is not needed — use db_table_details for data. |
| `db_diagram_export` | Edit | Save the active ER diagram tab (open one with db_diagram, or open a .kwdiagram file) as png, svg, kwdiagram (kernway's diagram file: tables, columns, positions, relations — opens in any kernway studio without a database) or mmd (Mermaid), by the extension of `path` (project-relative). |
| `db_generate_entities` | Edit | Entity classes for tables: language java (JPA) \| csharp (EF Core) \| python (SQLAlchemy 2.0) \| go (db/gorm tags) \| rust (sqlx). Keys, nullability, decimals and dates mapped per database; foreign keys between the given tables become relations. Returns the files; `dir` (project-relative) also writes them. No tables = every table. |
| `db_routines` | Read | Packages, procedures, functions and triggers of a connection's schema (Oracle, MySQL), with valid = compiled without errors. |
| `db_routine_source` | Read | The source of a package / procedure / function / trigger as a runnable script (CREATE OR REPLACE …). open=true also shows it in the editor (kept under .kernway/db/<connection>/), where it can be simulated. |
| `db_sql_tables` | Read | Static analysis of SQL / PL/SQL / MySQL routine source (a project file or text): which tables each line reads and writes, a per-table summary, and the procedures / functions it defines (with parameters). No database needed. |
| `db_simulate` | Run | Step through an Oracle PL/SQL or MySQL procedure / function WITHOUT the database's debug mode: queries run (read-only), INSERT / UPDATE / DELETE / MERGE are previewed and never executed, COMMIT is reported only. Starts a debug session (use debug_* tools to step, inspect, evaluate; events kind db-read / db-write list each table access with its rows). args: values as SQL expressions, by parameter name. |

_Module `db` 1.0.0._
