//! The data-format modules that share one shape — `yaml`, `toml`,
//! `properties` (with `.env`) and `ini`: each checks its files while typing
//! (syntax with its line; keys given twice where the format allows that
//! silently) and converts them (right-click ▸ Convert to ▸). Each is its own
//! module, with its own id, tools and signature; only the code is shared.
//!
//! MCP, for each `<id>`: `<id>_state`, `<id>_validate`, `<id>_convert`.

use crate::data::convert::{self, Target};
use crate::data::schemas::{self, SchemaRef, SchemaUse};
use crate::data::DataProblem;
use crate::module::{Command, ContextAt, Host, McpReply, McpTool, Module, Problem, Risk, Severity};
use serde_json::{json, Map, Value as J};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// Reads a file's text into the common model.
type Reader = fn(&str) -> Result<J, DataProblem>;
/// What else is wrong (warnings: keys given twice…).
type Linter = fn(&str) -> Vec<DataProblem>;
/// A whole check, schema included (YAML): run in the background, it may download.
type Checker = fn(&Path, &str) -> (Vec<Problem>, SchemaUse);
/// A check's answer: (file, text version, problems, its schema).
type Checked = (PathBuf, u64, Vec<Problem>, SchemaUse);

/// One data-format module.
pub struct Format {
    id: &'static str,
    description: &'static str,
    /// Its files: by extension, or a name starting with one of `prefixes` (".env").
    extensions: &'static [&'static str],
    prefixes: &'static [&'static str],
    tools: [&'static str; 3],
    read: Reader,
    lint: Linter,
    targets: &'static [Target],
    /// A check of its own (schemas); None: syntax (`read`) and `lint`.
    check: Option<Checker>,
    /// The tools' descriptions (made once: tools are listed often).
    tool_docs: [&'static str; 3],
    /// Problems asked for: file → text version.
    checked: HashMap<PathBuf, u64>,
    /// The schema each checked file was checked against.
    schemas: HashMap<PathBuf, SchemaUse>,
    tx: Option<mpsc::Sender<Checked>>,
    rx: Option<mpsc::Receiver<Checked>>,
}

/// YAML (`.yaml`, `.yml`).
pub fn yaml() -> Format {
    Format {
        id: "yaml",
        description: "YAML files: checked while typing (syntax, keys given twice, and their JSON Schema — the `# yaml-language-server: $schema=` comment, SchemaStore's by file name: docker compose, GitHub workflows…, or Kubernetes' by apiVersion and kind; each `---` document on its own), converted to JSON, TOML, XML or Properties",
        extensions: &["yaml", "yml"],
        prefixes: &[],
        tools: ["yaml_state", "yaml_validate", "yaml_convert"],
        read: convert::from_yaml,
        lint: |_| vec![],
        targets: &[Target::Json, Target::Toml, Target::Xml, Target::Properties],
        check: Some(check_yaml),
        tool_docs: [""; 3],
        checked: HashMap::new(),
        schemas: HashMap::new(),
        tx: None,
        rx: None,
    }
    .documented()
}

/// TOML (`.toml`).
pub fn toml() -> Format {
    Format {
        id: "toml",
        description: "TOML files: checked while typing (syntax, keys given twice, with their line), converted to JSON, YAML or Properties",
        extensions: &["toml"],
        prefixes: &[],
        tools: ["toml_state", "toml_validate", "toml_convert"],
        read: convert::from_toml,
        lint: |_| vec![],
        targets: &[Target::Json, Target::Yaml, Target::Properties],
        check: None,
        tool_docs: [""; 3],
        checked: HashMap::new(),
        schemas: HashMap::new(),
        tx: None,
        rx: None,
    }
    .documented()
}

/// Java properties and `.env` files.
pub fn properties() -> Format {
    Format {
        id: "properties",
        description: "Java .properties and .env files: checked while typing (lines without a key, keys given twice; a Kernway app's deploy.properties and application.properties against the keys kernway-cli and the app's code read), converted to JSON or YAML",
        extensions: &["properties", "env"],
        prefixes: &[".env"],
        tools: ["properties_state", "properties_validate", "properties_convert"],
        read: read_properties_or_env,
        lint: |t| duplicate_keys(t, false),
        targets: &[Target::Json, Target::Yaml],
        check: Some(check_properties),
        tool_docs: [""; 3],
        checked: HashMap::new(),
        schemas: HashMap::new(),
        tx: None,
        rx: None,
    }
    .documented()
}

/// INI files (`[section]` then `key = value`).
pub fn ini() -> Format {
    Format {
        id: "ini",
        description: "INI files ([section], key = value): checked while typing (broken lines, keys given twice in a section), converted to JSON, YAML or TOML",
        extensions: &["ini", "cfg"],
        prefixes: &[],
        tools: ["ini_state", "ini_validate", "ini_convert"],
        read: read_ini,
        lint: |t| duplicate_keys(t, true),
        targets: &[Target::Json, Target::Yaml, Target::Toml],
        check: None,
        tool_docs: [""; 3],
        checked: HashMap::new(),
        schemas: HashMap::new(),
        tx: None,
        rx: None,
    }
    .documented()
}

/// `.env` lines look like properties with an optional `export ` and quoted
/// values; anything else is read as Java properties.
fn read_properties_or_env(text: &str) -> Result<J, DataProblem> {
    let env_like = text.lines().any(|l| l.trim_start().starts_with("export ")) || text.lines().any(|l| l.contains("=\"") || l.contains("='"));
    if !env_like {
        return convert::from_properties(text);
    }
    let mut m = Map::new();
    for (n, raw) in text.lines().enumerate() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let l = l.strip_prefix("export ").unwrap_or(l).trim_start();
        let Some((k, v)) = l.split_once('=') else { return Err(DataProblem::error(n, 0, "This line has no `=`: KEY=value")) };
        let k = k.trim();
        if k.is_empty() || k.contains(char::is_whitespace) {
            return Err(DataProblem::error(n, 0, format!("`{k}` is not a variable name")));
        }
        let v = v.trim();
        let v = match (v.chars().next(), v.chars().last()) {
            (Some(q @ ('"' | '\'')), Some(e)) if v.len() >= 2 && e == q => v[1..v.len() - 1].to_string(),
            (Some('"' | '\''), _) => return Err(DataProblem::error(n, raw.find(v).unwrap_or(0), "The quote is not closed")),
            // An unquoted value ends at a comment.
            _ => v.split(" #").next().unwrap_or("").trim_end().to_string(),
        };
        m.insert(k.to_string(), J::String(v));
    }
    Ok(J::Object(m))
}

/// INI: keys before any section at the top; `[a.b]` sections nest.
fn read_ini(text: &str) -> Result<J, DataProblem> {
    let mut root = Map::new();
    let mut section: Vec<String> = vec![];
    for (n, raw) in text.lines().enumerate() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with(';') || l.starts_with('#') {
            continue;
        }
        if let Some(rest) = l.strip_prefix('[') {
            let Some(name) = rest.strip_suffix(']') else { return Err(DataProblem::error(n, 0, "The section name is not closed with `]`")) };
            if name.trim().is_empty() {
                return Err(DataProblem::error(n, 0, "The section has no name"));
            }
            section = name.split('.').map(|s| s.trim().to_string()).collect();
            continue;
        }
        let Some(at) = l.find(['=', ':']) else { return Err(DataProblem::error(n, 0, "This line is neither [section] nor key = value")) };
        let (k, v) = (l[..at].trim(), l[at + 1..].trim());
        if k.is_empty() {
            return Err(DataProblem::error(n, 0, "This line has no key"));
        }
        let v = v.trim_matches('"');
        // Walk (or make) the section's table.
        let mut table = &mut root;
        for s in &section {
            let e = table.entry(s.clone()).or_insert_with(|| J::Object(Map::new()));
            if !e.is_object() {
                *e = J::Object(Map::new());
            }
            table = e.as_object_mut().expect("made an object above");
        }
        table.insert(k.to_string(), J::String(v.to_string()));
    }
    Ok(J::Object(root))
}

/// Keys given twice (in the same section, for INI): the later one is read.
fn duplicate_keys(text: &str, sections: bool) -> Vec<DataProblem> {
    let mut seen: HashMap<(String, String), usize> = HashMap::new();
    let mut section = String::new();
    let mut out = vec![];
    for (n, raw) in text.lines().enumerate() {
        let l = raw.trim();
        if l.is_empty() || l.starts_with(['#', '!', ';']) {
            continue;
        }
        if sections && l.starts_with('[') {
            section = l.trim_matches(['[', ']']).trim().to_string();
            continue;
        }
        let l = l.strip_prefix("export ").unwrap_or(l);
        let Some(at) = l.find(['=', ':']) else { continue };
        let k = l[..at].trim().to_string();
        if k.is_empty() {
            continue;
        }
        if let Some(first) = seen.insert((section.clone(), k.clone()), n) {
            out.push(DataProblem::warning(n, 0, format!("\"{k}\" is set again (first on line {}): this later value is the one read", first + 1)));
        }
    }
    out
}

/// YAML: syntax, keys given twice, and each document's JSON Schema — the
/// `# yaml-language-server: $schema=` comment, else SchemaStore's for the
/// file name (docker compose, GitHub workflows…), else Kubernetes' for the
/// document's apiVersion and kind.
fn check_yaml(path: &Path, text: &str) -> (Vec<Problem>, SchemaUse) {
    use crate::data::yaml;
    let mut used = SchemaUse::default();
    let docs = match yaml::documents(text) {
        Ok(d) => d,
        Err(e) => return (vec![to_problem(e)], used),
    };
    let mut out: Vec<Problem> = yaml::duplicate_keys(text).into_iter().map(to_problem).collect();
    let file_schema = yaml::modeline_schema(text).map(|s| SchemaRef::named(&s, path)).or_else(|| {
        let u = schemas::for_file(path)?;
        used.from_catalog = true;
        Some(SchemaRef::Url(u))
    });
    let mut told: Vec<String> = vec![];
    for doc in &docs {
        let Some(schema) = file_schema.clone().or_else(|| schemas::kubernetes(&doc.value).map(SchemaRef::Url)) else { continue };
        if used.schema.is_none() {
            used.schema = Some(schema.text());
        }
        match schemas::validator_of(&schema) {
            Ok(v) => {
                for e in v.iter_errors(&doc.value) {
                    let ptr = e.instance_path().to_string();
                    let line = crate::data::json::nearest(&doc.at, &ptr).map(|p| p.0).unwrap_or(doc.line);
                    out.push(Problem::line(line, format!("Schema: {e}{}", if ptr.is_empty() { String::new() } else { format!(" (at {ptr})") })));
                }
            }
            // Said once per schema, on the document that wanted it.
            Err(e) if !told.contains(&schema.text()) => {
                told.push(schema.text());
                let mut p = Problem::line(doc.line, format!("Not checked against its schema: {e}"));
                p.severity = Severity::Info;
                out.push(p);
                used.error = Some(e);
            }
            Err(_) => {}
        }
    }
    (out, used)
}

/// A properties file: syntax and keys given twice; a Kernway app's
/// `deploy.properties` also against the keys kernway-cli reads, and its
/// `application.properties` against those its code reads.
fn check_properties(path: &Path, text: &str) -> (Vec<Problem>, SchemaUse) {
    let mut p = match read_properties_or_env(text) {
        Err(e) => return (vec![to_problem(e)], SchemaUse::default()),
        Ok(_) => duplicate_keys(text, false),
    };
    if path.file_name().is_some_and(|n| n == crate::kernway_app::DEPLOY_FILE) {
        p.extend(crate::kernway_app::deploy_problems(text));
    } else if crate::kernway_keys::is_app_config(path)
        && let Some(root) = crate::kernway_keys::cargo_root(path)
    {
        // Run apart from the UI: the keys come from reading the app's crates.
        p.extend(crate::kernway_app::app_config_problems(text, &crate::kernway_keys::keys_of(&root)));
    }
    (p.into_iter().map(to_problem).collect(), SchemaUse::default())
}

fn to_problem(p: DataProblem) -> Problem {
    let mut pr = Problem::line(p.line, p.message);
    if p.warning {
        pr.severity = Severity::Warning;
    }
    pr
}

fn resolve(host: &dyn Host, p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    match host.project_root() {
        Some(root) if p.is_relative() => root.join(p),
        _ => p,
    }
}

fn existing(host: &dyn Host, p: &str) -> Result<PathBuf, String> {
    let path = resolve(host, p);
    path.canonicalize().map_err(|_| format!("no such file: {}", path.display()))
}

impl Format {
    /// Its tools' descriptions, named after its files and targets. Made once
    /// per module (they must live as long as kernway: the tool list keeps them).
    fn documented(mut self) -> Self {
        let exts = self.extensions.iter().map(|e| format!(".{e}")).chain(self.prefixes.iter().map(|p| format!("{p}*"))).collect::<Vec<_>>().join(", ");
        let targets = self.targets.iter().map(|t| t.extension()).collect::<Vec<_>>().join(", ");
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        self.tool_docs = [
            leak(format!("The {} module: the files it handles ({exts}) and how many it has checked.", self.id)),
            leak(format!("Check a {exts} file (its open tab's text, unsaved edits included): syntax, and keys given twice where the format reads the later one silently. Returns the problems with their 1-based lines (none = valid).")),
            leak(format!("Convert a {exts} file to {targets} into `output` (default: next to it, the new extension). Recorded in Local History.")),
        ];
        self
    }

    /// Is this one of its files?
    pub fn handles(&self, p: &Path) -> bool {
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        ext.is_some_and(|e| self.extensions.contains(&e.as_str())) || self.prefixes.iter().any(|pre| name.starts_with(pre))
    }

    /// Everything wrong with a text (a format with schemas may download them).
    pub fn problems(&self, path: &Path, text: &str) -> (Vec<Problem>, SchemaUse) {
        if let Some(check) = self.check {
            return check(path, text);
        }
        let p = match (self.read)(text) {
            Err(e) => vec![to_problem(e)],
            Ok(_) => (self.lint)(text).into_iter().map(to_problem).collect(),
        };
        (p, SchemaUse::default())
    }

    fn convert(&self, host: &mut dyn Host, path: &Path, to: Target, output: Option<PathBuf>, open: bool) -> Result<PathBuf, String> {
        let text = host.file_text(path).ok_or_else(|| format!("cannot read {}", path.display()))?;
        let v = (self.read)(&text).map_err(|e| format!("line {}: {}", e.line + 1, e.message))?;
        // Properties into a tree format: nested and typed (server.port=8080 →
        // server: {port: 8080}); into properties again: as they are.
        // A .env file holds environment variables — text, flat: kept as it is.
        let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let env_file = name.starts_with(".env") || name.ends_with(".env");
        let v = if self.id == "properties" && !env_file && to != Target::Properties { convert::nest_properties(&v) } else { v };
        let out_text = convert::write(&v, to)?;
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "data".into());
        // ".env" has no stem but itself: name the output after it.
        let stem = stem.trim_start_matches('.').to_string();
        let out = output.unwrap_or_else(|| path.with_file_name(format!("{}.{}", if stem.is_empty() { "data" } else { &stem }, to.extension())));
        if out == path {
            return Err(format!("{} is the file itself", out.display()));
        }
        host.write_file(&out, &out_text, &format!("Convert to {}", to.label()))?;
        host.set_status(&format!("Converted to {} → {}", to.label(), out.display()));
        if open {
            host.open_file(&out);
        }
        Ok(out)
    }
}

impl Module for Format {
    fn id(&self) -> &'static str {
        self.id
    }

    fn description(&self) -> &'static str {
        self.description
    }

    fn source(&self) -> &'static str {
        "formats"
    }

    fn poll(&mut self, host: &mut dyn Host) {
        if let Some(rx) = &self.rx {
            let answers: Vec<Checked> = rx.try_iter().collect();
            for (path, version, problems, used) in answers {
                // Only the answer for the latest text asked about.
                if self.checked.get(&path) != Some(&version) {
                    continue;
                }
                if let (Some(e), false) = (&used.error, self.schemas.get(&path).is_some_and(|u| u.error == used.error)) {
                    host.log(&format!("[{}] {}: not checked against its schema: {e}", self.id, path.display()));
                }
                self.schemas.insert(path.clone(), used);
                host.set_problems(&path, problems);
            }
        }
        let Some(tab) = host.active_tab() else { return };
        let Some(path) = host.tab_path(tab).filter(|p| self.handles(p)) else { return };
        let Some(version) = host.tab_version(tab) else { return };
        if self.checked.get(&path) == Some(&version) {
            return;
        }
        let Some(text) = host.tab_text(tab) else { return };
        // Very large files are left alone (configuration files are small).
        if text.len() > 4 << 20 {
            return;
        }
        self.checked.insert(path.clone(), version);
        if self.tx.is_none() {
            let (tx, rx) = mpsc::channel();
            self.tx = Some(tx);
            self.rx = Some(rx);
        }
        let tx = self.tx.clone().expect("set above");
        let ctx = host.ctx().clone();
        // The check runs apart from the UI: a schema may have to be downloaded.
        let (check, read, lint) = (self.check, self.read, self.lint);
        std::thread::spawn(move || {
            let (problems, used) = match check {
                Some(c) => c(&path, &text),
                None => (
                    match read(&text) {
                        Err(e) => vec![to_problem(e)],
                        Ok(_) => lint(&text).into_iter().map(to_problem).collect(),
                    },
                    SchemaUse::default(),
                ),
            };
            let _ = tx.send((path, version, problems, used));
            ctx.request_repaint();
        });
    }

    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        let path = match at {
            ContextAt::File { path, is_dir: false } => Some(path.clone()),
            ContextAt::Editor { tab, .. } => host.tab_path(*tab),
            _ => None,
        };
        let Some(path) = path.filter(|p| self.handles(p)) else { return vec![] };
        self.targets.iter().map(|t| Command::new(self.tools[2], json!({ "path": path, "to": t.extension(), "open": true }), t.label()).submenu("Convert to")).collect()
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let targets: Vec<&str> = self.targets.iter().map(|t| t.extension()).collect();
        vec![
            McpTool {
                name: self.tools[0],
                group: self.id,
                risk: Risk::Read,
                screen: false,
                description: self.tool_docs[0],
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: self.tools[1],
                group: self.id,
                risk: Risk::Read,
                screen: false,
                description: self.tool_docs[1],
                params: json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
            },
            McpTool {
                name: self.tools[2],
                group: self.id,
                risk: Risk::Edit,
                screen: false,
                description: self.tool_docs[2],
                params: json!({ "type": "object", "properties": {
                    "path": { "type": "string" }, "to": { "type": "string", "enum": targets },
                    "output": { "type": "string" }, "open": { "type": "boolean", "description": "show the result in a tab" } }, "required": ["path", "to"] }),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let arg = |k: &str| a[k].as_str().ok_or_else(|| format!("`{k}` is needed"));
        let which = self.tools.iter().position(|t| *t == tool)?;
        let r = match which {
            0 => Ok(json!({
                "extensions": self.extensions, "name_prefixes": self.prefixes, "checked_files": self.checked.len(),
                "schemas": self.schemas.iter().filter(|(_, u)| u.schema.is_some()).map(|(p, u)| json!({ "file": p, "schema": u.schema, "from_schemastore": u.from_catalog, "error": u.error })).collect::<Vec<_>>(),
            })),
            1 => (|| {
                let p = existing(host, arg("path")?)?;
                if !self.handles(&p) {
                    return Err(format!("{} is not a {} file", p.display(), self.id));
                }
                let text = host.file_text(&p).ok_or_else(|| format!("cannot read {}", p.display()))?;
                let (mut problems, used) = self.problems(&p, &text);
                problems.sort_by_key(|p| p.line);
                Ok(json!({
                    "valid": problems.iter().all(|p| p.severity != Severity::Error),
                    "schema": used.schema, "from_schemastore": used.from_catalog, "schema_error": used.error,
                    "problems": problems.iter().map(|p| json!({ "line": p.line + 1, "severity": format!("{:?}", p.severity).to_lowercase(), "message": p.message })).collect::<Vec<_>>(),
                }))
            })(),
            _ => (|| {
                let p = existing(host, arg("path")?)?;
                let to = Target::from_name(arg("to")?).filter(|t| self.targets.contains(t)).ok_or_else(|| format!("`to`: {}", self.targets.iter().map(|t| t.extension()).collect::<Vec<_>>().join(", ")))?;
                let out = a["output"].as_str().map(|o| resolve(host, o));
                let out = self.convert(host, &p, to, out, a["open"].as_bool().unwrap_or(false))?;
                Ok(json!({ "output": out, "bytes": std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0) }))
            })(),
        };
        Some(McpReply::Done(r))
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_format_finds_its_problems_on_their_line() {
        let y = yaml();
        assert!(y.problems(Path::new("a.yaml"), "a: 1\nb: [1, 2\nc: 3\n").0.first().is_some_and(|p| p.severity == Severity::Error && p.line >= 1), "{:?}", y.problems(Path::new("a.yaml"), "a: 1\nb: [1, 2\nc: 3\n").0);
        assert!(y.problems(Path::new("a.yaml"), "name: Đơn\nitems:\n  - a\n").0.is_empty());
        let t = toml();
        let p = t.problems(Path::new("a.toml"), "[server]\nport = 80\nhost = \n").0;
        assert_eq!(p.first().map(|p| p.line), Some(2), "{p:?}");
        let pr = properties();
        let p = pr.problems(Path::new("a.properties"), "a=1\nb=2\na=3\n").0;
        assert_eq!((p.len(), p[0].line, p[0].severity), (1, 2, Severity::Warning), "{p:?}");
        let i = ini();
        let p = i.problems(Path::new("a.ini"), "[db]\nhost=x\n[db\nport=1\n").0;
        assert_eq!((p[0].line, p[0].severity), (2, Severity::Error));
        let p = i.problems(Path::new("a.ini"), "[a]\nk=1\n[b]\nk=2\n[a]\nk=3\n").0;
        assert_eq!(p.len(), 1, "same key in another section is fine; in the same, a warning: {p:?}");
    }

    #[test]
    fn env_and_ini_are_read() {
        let v = read_properties_or_env("# c\nexport DB_URL=\"postgres://x\"\nNAME='Ánh'\nPORT=5432 # the port\n").unwrap();
        assert_eq!(v, json!({ "DB_URL": "postgres://x", "NAME": "Ánh", "PORT": "5432" }));
        assert!(read_properties_or_env("export A=\"open\nB=1\n").is_err());
        let v = read_ini("top=1\n[db]\nhost = localhost\n; c\n[db.pool]\nsize: 5\n").unwrap();
        assert_eq!(v, json!({ "top": "1", "db": { "host": "localhost", "pool": { "size": "5" } } }));
    }

    #[test]
    fn files_by_name() {
        assert!(properties().handles(Path::new("/p/.env.local")));
        assert!(properties().handles(Path::new("app.properties")));
        assert!(yaml().handles(Path::new("compose.YML")));
        assert!(!yaml().handles(Path::new("a.json")));
        assert!(ini().handles(Path::new("setup.cfg")));
    }

    #[test]
    fn a_kernway_deploy_file_is_checked_against_kernway_cli() {
        let pr = properties();
        let text = "app.name = a\napp.port = 8080 # the port\napp.port = 1\n";
        let p = pr.problems(Path::new("/p/deploy.properties"), text).0;
        // Given twice (the properties check) and a comment kept in the value (kernway-cli's).
        assert_eq!(p.iter().map(|p| (p.line, p.severity)).collect::<Vec<_>>(), vec![(2, Severity::Warning), (1, Severity::Warning)], "{p:?}");
        assert!(p[1].message.contains("part of the value"), "{p:?}");
        // Another properties file is not a deploy file.
        assert_eq!(pr.problems(Path::new("/p/app.properties"), text).0.len(), 1);
        // A syntax error is said alone.
        let p = pr.problems(Path::new("/p/deploy.properties"), "export A=\"open\n").0;
        assert_eq!((p.len(), p[0].severity), (1, Severity::Error), "{p:?}");
    }
}
