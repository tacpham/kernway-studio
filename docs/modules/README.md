# Modules — user guides

One page per built-in module: how to use it, where to find it, and the tools agents use for it.
Writing a module: [../MODULE-AUTHORS.md](../MODULE-AUTHORS.md). The module standard: [../MODULES.md](../MODULES.md).

| Module | What it does |
|---|---|
| [Run](run.md) | Run: shell commands (tasks) from the project's folder and the Run window with their output — and the output of everything else kernway runs. |
| [Debug](debug.md) | Debug: one debugger for every language and script — Run/Debug Configurations, breakpoints in the gutter, the Debug window, inline values, hot swap and probe events. |
| [Markdown](markdown.md) | Markdown editor: the text and its live preview side by side, or either alone, per file |
| [Databases](db.md) | Databases: the Database navigator, SQL files (run, results, completion, declarations, Simulate), ER diagrams, export / import / backup / restore, entity code |
| [HTTP client](http.md) | HTTP client: .http request files and a manual form, responses with checks and captures, load tests |
| [XML](xml.md) | XML files checked while typing (well-formed, valid against their XSD) and transformed with XSLT (libxml2 / libxslt) |
| [JSON](json.md) | JSON, JSONC, JSON5 and JSON Lines: checked while typing (syntax, duplicate keys, the JSON Schema named by $schema or known by SchemaStore), queried with JSONPath, converted to YAML, TOML, CSV, XML or Properties |
| [CSV](csv.md) | CSV and TSV files: a table view, rows checked while typing (field counts, column names), converted to JSON, YAML, XML, TSV / CSV or SQL INSERT |
| [YAML](yaml.md) | YAML files: checked while typing (syntax, keys given twice, and their JSON Schema — the `# yaml-language-server: $schema=` comment, SchemaStore's by file name: docker compose, GitHub workflows…, or Kubernetes' by apiVersion and kind; each `---` document on its own), converted to JSON, TOML, XML or Properties |
| [TOML](toml.md) | TOML files: checked while typing (syntax, keys given twice, with their line), converted to JSON, YAML or Properties |
| [.properties](properties.md) | Java .properties and .env files: checked while typing (lines without a key, keys given twice; a Kernway app's deploy.properties and application.properties against the keys kernway-cli and the app's code read), converted to JSON or YAML |
| [INI](ini.md) | INI files ([section], key = value): checked while typing (broken lines, keys given twice in a section), converted to JSON, YAML or TOML |
| [Kernway apps](kernway.md) | Kernway Framework apps: deploy.properties and application.properties keys completed (from what kernway-cli and the app's code read), and kernway-cli run from the Run menu — kernway dev with its server's state in the status bar, build, deploy, roll back, releases; its routes in the Endpoints window with the access its HttpSecurity policy gives them; kernway-ui's elements, attributes and commands offered in its HTML pages. |
| [Vault (encrypted settings)](vault.md) | The project's master password: unlock, set, change or lock the encrypted settings (.kernway/secrets.json) that keep database connections, SSH hosts and other secrets. |
| [Docker](docker.md) | Docker Compose: the project's services with their state, ports and logs; up, down, restart, stop… in the Run console. |
| [Shell scripts](shell.md) | Shell scripts (sh / bash / zsh, PowerShell): simulate them without changing anything — reads run here, on a Remote Host or in a container, writes are previewed — or debug them for real. |
| [Code coverage](coverage.md) | Code coverage: run the project's tests under its coverage engine (JaCoCo, cargo-llvm-cov, coverlet, coverage.py, V8, go cover); covered / partly / never-run lines in the editor and a Coverage report tab. |
| [Terminal](terminal.md) | Terminal: shells on this computer (zsh, bash, PowerShell…) in a tool window at the bottom, several sessions, opened in the project's folder or any folder of it. |
| [Git](git.md) | Git: the Commit window (changes, branches, push, pull, stash, conflicts), file / folder / line history, annotate (blame) in the editor. |
| [Remote hosts (SSH / SFTP)](ssh.md) | Remote Hosts: the project's SSH servers by folder (kept encrypted), terminals on them and an SFTP file manager whose files open in the editor and upload on save. |
| [Agent chat](agent.md) | Agent chat: Claude Code, Codex, ACP agents or a local / hosted model in a window right of the editor, with the editor's context; each turn's edits are one Local History decision. |
