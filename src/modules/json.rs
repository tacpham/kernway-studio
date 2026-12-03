//! The `json` module: JSON files (and JSONC, JSON5, JSON Lines; src/data/json.rs
//! does the work).
//!
//! * **Checking while typing**: syntax errors, keys given twice, and the
//!   file's JSON Schema — the one it names with `"$schema"` (a file or a
//!   URL), else SchemaStore's for its name (package.json, tsconfig.json…;
//!   src/data/schemas.rs). Problems show like code problems, on their line.
//! * **Query with JSONPath…** (right-click): a query (RFC 9535), its matches
//!   listed with their line as you type; a click goes there.
//! * **Convert to ▸** YAML, TOML, CSV, XML, Properties (right-click): a file
//!   next to it, recorded in Local History, opened.
//!
//! MCP: `json_state`, `json_validate`, `json_query`, `json_convert`, `json_query_dialog`.

use crate::chrome::Icon;
use crate::data::convert::{self, Target};
use crate::data::json::{self, Dialect};
use crate::data::schemas::{self, SchemaRef, SchemaUse};
use crate::data::DataProblem;
use crate::module::{Command, ContextAt, Host, McpReply, McpTool, Module, Problem, Risk, Severity};
use eframe::egui::{self, RichText};
use serde_json::{json, Value as J};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// What a check found: (file, text version, problems, its schema).
type Checked = (PathBuf, u64, Vec<Problem>, SchemaUse);

/// The formats a JSON file converts to (from its right-click menu).
const TARGETS: [Target; 5] = [Target::Yaml, Target::Toml, Target::Csv, Target::Xml, Target::Properties];

#[derive(Default)]
pub struct Json {
    /// The version of each file last checked (or being checked).
    checked: HashMap<PathBuf, u64>,
    /// Each file's version and when it last changed (checked once it rests).
    seen: HashMap<PathBuf, (u64, Instant)>,
    tx: Option<mpsc::Sender<Checked>>,
    rx: Option<mpsc::Receiver<Checked>>,
    /// The schema each checked file was checked against.
    schemas: HashMap<PathBuf, SchemaUse>,
    query: Option<QueryForm>,
}

struct QueryForm {
    path: PathBuf,
    query: String,
    /// The query and text version the matches are for.
    for_: (String, u64),
    /// (line, JSON pointer, value) — or why the query is wrong.
    matches: Result<Vec<(usize, String, J)>, String>,
    /// The query field was given the keyboard (once, when the dialog opened).
    focused: bool,
}

fn to_problem(p: DataProblem) -> Problem {
    let mut pr = Problem::line(p.line, p.message);
    if p.warning {
        pr.severity = Severity::Warning;
    }
    pr
}

/// Everything wrong with a JSON text: syntax, duplicate keys, its schema
/// (the one it names with `$schema`, else SchemaStore's for its file name;
/// `schema` given: that one). May download the schema (kept afterwards).
pub fn check(path: &Path, text: &str, d: Dialect, schema: Option<SchemaRef>) -> (Vec<Problem>, SchemaUse) {
    let mut used = SchemaUse::default();
    let doc = match json::parse(text, d) {
        Ok(v) => v,
        Err(e) => return (vec![to_problem(e)], used),
    };
    let mut out: Vec<Problem> = json::duplicate_keys(text, d).into_iter().map(to_problem).collect();
    let docs: Vec<&J> = if d == Dialect::Lines { doc.as_array().map(|a| a.iter().collect()).unwrap_or_default() } else { vec![&doc] };
    // One schema for the file: the first document's (JSON Lines: each line is checked against it).
    let first = docs.first().copied().unwrap_or(&J::Null);
    let chosen = schema.or_else(|| json::named_schema(first, path)).or_else(|| {
        let u = schemas::for_file(path)?;
        used.from_catalog = true;
        Some(SchemaRef::Url(u))
    });
    let Some(chosen) = chosen else { return (out, used) };
    used.schema = Some(chosen.text());
    let validator = match schemas::validator_of(&chosen) {
        Ok(v) => v,
        Err(e) => {
            let mut p = Problem::line(0, format!("Not checked against its schema: {e}"));
            p.severity = Severity::Info;
            out.push(p);
            used.error = Some(e);
            return (out, used);
        }
    };
    let at = json::locate(text, d);
    for (n, one) in docs.iter().enumerate() {
        for e in validator.iter_errors(one) {
            let ptr = e.instance_path().to_string();
            let ptr = if d == Dialect::Lines { format!("/{n}{ptr}") } else { ptr };
            let line = json::nearest(&at, &ptr).map(|p| p.0).unwrap_or(0);
            out.push(Problem::line(line, format!("Schema: {e}{}", if ptr.is_empty() { String::new() } else { format!(" (at {ptr})") })));
        }
    }
    (out, used)
}

/// A path an agent gave: relative ones are in the project.
fn resolve(host: &dyn Host, p: &str) -> PathBuf {
    let p = PathBuf::from(p);
    match host.project_root() {
        Some(root) if p.is_relative() => root.join(p),
        _ => p,
    }
}

/// [`resolve`], and it must exist (canonical, as tabs keep their paths).
fn existing(host: &dyn Host, p: &str) -> Result<PathBuf, String> {
    let path = resolve(host, p);
    path.canonicalize().map_err(|_| format!("no such file: {}", path.display()))
}

/// The text and dialect of a JSON file (its tab's text when it is open).
fn read(host: &dyn Host, path: &Path) -> Result<(String, Dialect), String> {
    let d = json::dialect(path).unwrap_or(Dialect::Json);
    let text = host.file_text(path).ok_or_else(|| format!("cannot read {}", path.display()))?;
    Ok((text, d))
}

/// Matches of `q` in the file: (line, pointer, value).
fn run_query(text: &str, d: Dialect, q: &str) -> Result<Vec<(usize, String, J)>, String> {
    let doc = json::parse(text, d).map_err(|e| format!("line {}: {}", e.line + 1, e.message))?;
    let at = json::locate(text, d);
    Ok(json::query(&doc, q)?.into_iter().map(|(ptr, v)| (json::nearest(&at, &ptr).map(|p| p.0).unwrap_or(0), ptr, v)).collect())
}

/// Where a conversion goes by default: next to the file, the target's extension.
fn default_output(path: &Path, to: Target) -> PathBuf {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "data".into());
    path.with_file_name(format!("{stem}.{}", to.extension()))
}

impl Json {
    fn poll_checks(&mut self, host: &mut dyn Host) {
        if let Some(rx) = &self.rx {
            let answers: Vec<Checked> = rx.try_iter().collect();
            for (path, version, problems, used) in answers {
                // Only the answer for the latest text asked about.
                if self.checked.get(&path) != Some(&version) {
                    continue;
                }
                if let (Some(e), false) = (&used.error, self.schemas.get(&path).is_some_and(|u| u.error == used.error)) {
                    host.log(&format!("[json] {}: not checked against its schema: {e}", path.display()));
                }
                self.schemas.insert(path.clone(), used);
                host.set_problems(&path, problems);
            }
        }
        let Some(tab) = host.active_tab() else { return };
        let Some(path) = host.tab_path(tab) else { return };
        let Some(d) = json::dialect(&path) else { return };
        let Some(version) = host.tab_version(tab) else { return };
        if self.checked.get(&path) == Some(&version) {
            return;
        }
        let seen = self.seen.entry(path.clone()).or_insert((version, Instant::now()));
        if seen.0 != version {
            *seen = (version, Instant::now());
        }
        // Opened just now: at once; edited: a third of a second after the last key.
        if self.checked.contains_key(&path) && seen.1.elapsed() < Duration::from_millis(300) {
            host.ctx().request_repaint_after(Duration::from_millis(100));
            return;
        }
        let Some(text) = host.tab_text(tab) else { return };
        self.checked.insert(path.clone(), version);
        if self.tx.is_none() {
            let (tx, rx) = mpsc::channel();
            self.tx = Some(tx);
            self.rx = Some(rx);
        }
        let tx = self.tx.clone().expect("set above");
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let (problems, used) = check(&path, &text, d, None);
            let _ = tx.send((path, version, problems, used));
            ctx.request_repaint();
        });
    }

    /// Convert a JSON file; returns the output.
    fn convert(&mut self, host: &mut dyn Host, path: &Path, to: Target, output: Option<PathBuf>, open: bool) -> Result<PathBuf, String> {
        let (text, d) = read(host, path)?;
        let doc = json::parse(&text, d).map_err(|e| format!("{} is not valid JSON (line {}): {}", path.display(), e.line + 1, e.message))?;
        let out_text = convert::write(&doc, to)?;
        let out = output.unwrap_or_else(|| default_output(path, to));
        host.write_file(&out, &out_text, &format!("Convert to {}", to.label()))?;
        host.set_status(&format!("Converted to {} → {}", to.label(), out.display()));
        if open {
            host.open_file(&out);
        }
        Ok(out)
    }

    fn query_ui(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(mut f) = self.query.take() else { return };
        let pal = crate::theme::palette();
        // The file as shown (unsaved edits included), queried again when it or the query changes.
        let version = host.active_tab().filter(|t| host.tab_path(*t).as_deref() == Some(f.path.as_path())).and_then(|t| host.tab_version(t)).unwrap_or(0);
        if f.for_ != (f.query.clone(), version) {
            f.matches = match read(host, &f.path) {
                Ok((text, d)) if !f.query.trim().is_empty() => run_query(&text, d, f.query.trim()),
                Ok(_) => Ok(vec![]),
                Err(e) => Err(e),
            };
            f.for_ = (f.query.clone(), version);
        }
        let mut go: Option<usize> = None;
        let title = format!("JSONPath — {}", f.path.file_name().unwrap_or_default().to_string_lossy());
        let out = crate::dialog::show(ctx, "json-query", &title, crate::dialog::Size::Medium, &[("Close", crate::dialog::Role::Primary)], &[true], |_| {}, |ui| {
            crate::dialog::form(ui, "json-query", |form| {
                form.labelled("Query", |ui, w, label| {
                    let r = ui.add(egui::TextEdit::singleline(&mut f.query).desired_width(w).font(egui::TextStyle::Monospace).hint_text("$.items[?@.qty > 1].sku")).labelled_by(label);
                    // The query field has the keyboard when the dialog opens.
                    if !f.focused {
                        r.request_focus();
                        f.focused = true;
                    }
                });
                form.note("JSONPath (RFC 9535): $ is the document, .key or ['key'], [0], [*], ..key (anywhere below), [?@.price < 10] (a filter).");
            });
            ui.add_space(8.0);
            match &f.matches {
                Err(e) => {
                    ui.colored_label(pal.danger, e);
                }
                Ok(_) if f.query.trim().is_empty() => {
                    ui.label(RichText::new("Type a query: its matches are listed here.").color(pal.muted));
                }
                Ok(m) => {
                    ui.label(RichText::new(match m.len() {
                        0 => "No match".to_string(),
                        1 => "1 match".to_string(),
                        n => format!("{n} matches"),
                    }).color(pal.muted));
                    // The matches scroll in a fixed box: the dialog keeps its size as they change.
                    egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                        for (line, ptr, v) in m.iter().take(1000) {
                            let shown = match v {
                                J::String(s) => format!("\"{s}\""),
                                other => serde_json::to_string(other).unwrap_or_default(),
                            };
                            let shown = if shown.chars().count() > 160 { format!("{}…", shown.chars().take(160).collect::<String>()) } else { shown };
                            let r = ui.add(egui::Button::new(RichText::new(format!("{:>5}  {ptr}  {shown}", line + 1)).monospace()).frame(false)).on_hover_text("Go to this line");
                            if r.clicked() {
                                go = Some(*line);
                            }
                        }
                    });
                }
            }
        });
        if let Some(line) = go {
            host.open_file_at(&f.path, line);
        }
        if out == crate::dialog::Outcome::None {
            self.query = Some(f);
        }
    }

    fn open_query(&mut self, path: PathBuf, q: Option<&str>) {
        let query = q.map(str::to_string).or_else(|| self.query.as_ref().filter(|f| f.path == path).map(|f| f.query.clone())).unwrap_or_default();
        self.query = Some(QueryForm { path, query, for_: (String::new(), u64::MAX), matches: Ok(vec![]), focused: false });
    }
}

impl Module for Json {
    fn id(&self) -> &'static str {
        "json"
    }

    fn description(&self) -> &'static str {
        "JSON, JSONC, JSON5 and JSON Lines: checked while typing (syntax, duplicate keys, the JSON Schema named by $schema or known by SchemaStore), queried with JSONPath, converted to YAML, TOML, CSV, XML or Properties"
    }

    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        let path = match at {
            ContextAt::File { path, is_dir: false } => Some(path.clone()),
            ContextAt::Editor { tab, .. } => host.tab_path(*tab),
            _ => None,
        };
        let Some(path) = path.filter(|p| json::dialect(p).is_some()) else { return vec![] };
        let mut items = vec![Command::new("json_query_dialog", json!({ "path": path }), "Query with JSONPath…").icon(Icon::Search)];
        for t in TARGETS {
            items.push(Command::new("json_convert", json!({ "path": path, "to": t.extension(), "open": true }), t.label()).submenu("Convert to"));
        }
        items
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        vec![
            McpTool {
                name: "json_state",
                group: "json",
                risk: Risk::Read,
                screen: false,
                description: "The json module: the schema each checked file was checked against (its $schema, or SchemaStore's by file name; with the error if it could not be had), whether downloads are off (KERNWAY_OFFLINE), and the JSONPath dialog if open (file, query, number of matches).",
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: "json_validate",
                group: "json",
                risk: Risk::Read,
                screen: false,
                description: "Check a JSON / JSONC / JSON5 / JSON Lines file (its open tab's text, unsaved edits included): syntax, keys given twice, and a JSON Schema — `schema` (a file or URL), else the one the file names with \"$schema\", else SchemaStore's for its file name (package.json, tsconfig.json…). Schemas from the web are downloaded once and kept. Returns the problems with their 1-based lines (none = valid) and the schema used.",
                params: json!({ "type": "object", "properties": { "path": { "type": "string" }, "schema": { "type": "string", "description": "a schema file or URL (default: the file's $schema, else SchemaStore's)" } }, "required": ["path"] }),
            },
            McpTool {
                name: "json_query",
                group: "json",
                risk: Risk::Read,
                screen: false,
                description: "Run a JSONPath query (RFC 9535, e.g. $.items[?@.qty > 1].sku) on a JSON file. Returns each match: its 1-based line, JSON pointer and value.",
                params: json!({ "type": "object", "properties": { "path": { "type": "string" }, "query": { "type": "string" }, "limit": { "type": "integer", "description": "default 200" } }, "required": ["path", "query"] }),
            },
            McpTool {
                name: "json_convert",
                group: "json",
                risk: Risk::Edit,
                screen: false,
                description: "Convert a JSON file to yaml, toml, csv, tsv, xml or properties, into `output` (default: next to it, same name, the new extension). Recorded in Local History. CSV needs rows (an array of objects or arrays); TOML a table at the top and no nulls.",
                params: json!({ "type": "object", "properties": {
                    "path": { "type": "string" }, "to": { "type": "string", "enum": ["yaml", "toml", "csv", "tsv", "xml", "properties"] },
                    "output": { "type": "string" }, "open": { "type": "boolean", "description": "show the result in a tab" } }, "required": ["path", "to"] }),
            },
            McpTool {
                name: "json_query_dialog",
                group: "json",
                risk: Risk::Read,
                screen: true,
                description: "Open the JSONPath dialog on a JSON file (as its right-click item does), optionally with a query. Changes no file.",
                params: json!({ "type": "object", "properties": { "path": { "type": "string" }, "query": { "type": "string" } }, "required": ["path"] }),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let arg = |k: &str| a[k].as_str().ok_or_else(|| format!("`{k}` is needed"));
        let r = match tool {
            "json_state" => Ok(json!({
                "schemas": self.schemas.iter().filter(|(_, u)| u.schema.is_some()).map(|(p, u)| json!({ "file": p, "schema": u.schema, "from_schemastore": u.from_catalog, "error": u.error })).collect::<Vec<_>>(),
                "offline": schemas::offline(),
                "query_dialog": self.query.as_ref().map(|f| json!({ "file": f.path, "query": f.query, "matches": f.matches.as_ref().map(|m| m.len()).ok(), "error": f.matches.as_ref().err() })),
            })),
            "json_validate" => (|| {
                let p = existing(host, arg("path")?)?;
                let (text, d) = read(host, &p)?;
                let given = a["schema"].as_str().map(|s| if s.starts_with("http://") || s.starts_with("https://") { SchemaRef::Url(s.to_string()) } else { SchemaRef::File(resolve(host, s)) });
                let (mut problems, used) = check(&p, &text, d, given);
                problems.sort_by_key(|p| p.line);
                Ok(json!({
                    "valid": problems.iter().all(|p| p.severity != Severity::Error),
                    "dialect": format!("{d:?}"),
                    "schema": used.schema, "from_schemastore": used.from_catalog, "schema_error": used.error,
                    "problems": problems.iter().map(|p| json!({ "line": p.line + 1, "severity": format!("{:?}", p.severity).to_lowercase(), "message": p.message })).collect::<Vec<_>>(),
                }))
            })(),
            "json_query" => (|| {
                let p = existing(host, arg("path")?)?;
                let (text, d) = read(host, &p)?;
                let m = run_query(&text, d, arg("query")?)?;
                let limit = a["limit"].as_u64().unwrap_or(200) as usize;
                Ok(json!({ "count": m.len(), "matches": m.iter().take(limit).map(|(l, ptr, v)| json!({ "line": l + 1, "pointer": ptr, "value": v })).collect::<Vec<_>>() }))
            })(),
            "json_convert" => (|| {
                let p = existing(host, arg("path")?)?;
                let to = Target::from_name(arg("to")?).ok_or("`to`: yaml, toml, csv, tsv, xml or properties")?;
                let out = a["output"].as_str().map(|o| resolve(host, o));
                let out = self.convert(host, &p, to, out, a["open"].as_bool().unwrap_or(false))?;
                Ok(json!({ "output": out, "bytes": std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0) }))
            })(),
            "json_query_dialog" => existing(host, arg("path").unwrap_or_default()).map(|p| {
                self.open_query(p, a["query"].as_str());
                json!({ "shown": "JSONPath" })
            }),
            _ => return None,
        };
        Some(McpReply::Done(r))
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.poll_checks(host);
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.query_ui(ctx, host);
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}
