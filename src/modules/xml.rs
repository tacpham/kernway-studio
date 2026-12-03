//! The `xml` module: XML in the editor (src/xml.rs does the work, with
//! libxml2 / libxslt).
//!
//! * **Checking while typing**: an XML file (`.xml`, `.xsd`, `.xsl`, `.wsdl`…)
//!   is checked half a second after the last edit — well-formed, and valid
//!   against the XSD it names. Problems show like code problems: wavy
//!   underlines, the counter at the top right, their message on hover.
//! * **Transform with XSLT…** (the editor's and the Project tree's
//!   right-click menu on an XML or XSL file): the XML, the stylesheet, its
//!   `xsl:param`s (pre-filled with their defaults), the output file; the
//!   result opens in a tab. Errors of the stylesheet are told with their line.
//!
//! MCP: `xml_state`, `xml_validate`, `xml_transform`, `xml_transform_dialog`.

use crate::chrome::Icon;
use crate::highlight::Lang;
use crate::module::{Command, ContextAt, Host, McpReply, McpTool, Module, Problem, Risk, Severity};
use crate::xml;
use eframe::egui::{self, RichText};
use serde_json::{json, Value as J};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A transformation's outcome (errors with the stylesheet's messages).
type TransformResult = Result<xml::Transformed, (String, Vec<xml::XmlProblem>)>;

/// A check's answer: (file, text version, problems or why it could not run).
type Checked = (PathBuf, u64, Result<Vec<Problem>, String>);

#[derive(Default)]
pub struct Xml {
    /// The version of each file last checked (or being checked).
    checked: HashMap<PathBuf, u64>,
    /// Each XML file's version and when it last changed (checked once it rests).
    seen: HashMap<PathBuf, (u64, Instant)>,
    tx: Option<mpsc::Sender<Checked>>,
    rx: Option<mpsc::Receiver<Checked>>,
    /// The tools are missing: said once.
    told: bool,
    form: Option<TransformForm>,
    /// Transformations running: id → receiver, open the result.
    running: Vec<(u64, mpsc::Receiver<TransformResult>, bool)>,
    next: u64,
    /// MCP: finished transformations by id.
    done: HashMap<u64, Result<J, String>>,
}

struct TransformForm {
    xml: String,
    xsl: String,
    /// (name, value) — the stylesheet's parameters.
    params: Vec<(String, String)>,
    /// The stylesheet the parameters were read from.
    params_of: String,
    out: String,
    open: bool,
    error: Option<(String, Vec<xml::XmlProblem>)>,
    busy: bool,
}

/// An XML file by its name (the editor's colouring is XML for all of these).
pub fn is_xml(p: &Path) -> bool {
    p.extension().is_some_and(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "xml" | "xsd" | "xsl" | "xslt" | "wsdl" | "xhtml" | "pom" | "jrxml" | "svg" | "plist" | "xsd11"))
}

fn is_xsl(p: &Path) -> bool {
    p.extension().is_some_and(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "xsl" | "xslt"))
}

/// The output next to the XML: `<stem>.<html|xml|txt…>` (not the XML itself).
fn default_out(xml_path: &str, xsl_path: &str) -> String {
    let x = Path::new(xml_path);
    let ext = std::fs::read_to_string(xsl_path).map(|t| xml::output_extension(&t)).unwrap_or("xml");
    let stem = x.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "result".into());
    let mut out = x.with_file_name(format!("{stem}.{ext}"));
    if out == x {
        out = x.with_file_name(format!("{stem}-out.{ext}"));
    }
    out.display().to_string()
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

fn problems_json(m: &[xml::XmlProblem]) -> Vec<J> {
    m.iter().map(|p| json!({ "file": p.file, "line": p.line, "message": p.message, "warning": p.warning })).collect()
}

impl Xml {
    /// Check the active XML tab once it has rested; take the answers.
    fn poll_checks(&mut self, host: &mut dyn Host) {
        if let Some(rx) = &self.rx {
            let answers: Vec<Checked> = rx.try_iter().collect();
            for (path, version, r) in answers {
                match r {
                    // Only the answer for the latest text asked about.
                    Ok(problems) if self.checked.get(&path) == Some(&version) => host.set_problems(&path, problems),
                    Ok(_) => {}
                    Err(e) if !self.told => {
                        self.told = true;
                        host.log(&format!("[xml] {e}"));
                    }
                    Err(_) => {}
                }
            }
        }
        let Some(tab) = host.active_tab() else { return };
        let Some(path) = host.tab_path(tab) else { return };
        if host.tab_lang(tab) != Some(Lang::Xml) || !is_xml(&path) || self.told {
            return;
        }
        let Some(version) = host.tab_version(tab) else { return };
        if self.checked.get(&path) == Some(&version) {
            return;
        }
        let seen = self.seen.entry(path.clone()).or_insert((version, Instant::now()));
        if seen.0 != version {
            *seen = (version, Instant::now());
        }
        // Opened just now: at once; edited: half a second after the last key.
        let first = !self.checked.contains_key(&path);
        if !first && seen.1.elapsed() < Duration::from_millis(500) {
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
            let _ = tx.send((path.clone(), version, check_text(&path, &text)));
            ctx.request_repaint();
        });
    }

    /// Transform with XSLT… for a file (XML or stylesheet).
    fn open_form(&mut self, file: &Path) {
        let s = file.display().to_string();
        let (xml_p, xsl_p) = if is_xsl(file) { (String::new(), s) } else { (s, String::new()) };
        let out = if xml_p.is_empty() || xsl_p.is_empty() { String::new() } else { default_out(&xml_p, &xsl_p) };
        self.form = Some(TransformForm { xml: xml_p, xsl: xsl_p, params: vec![], params_of: String::new(), out, open: true, error: None, busy: false });
    }

    /// Start a transformation; `open`: show the result in a tab. Returns its id.
    fn start(&mut self, host: &mut dyn Host, xml_p: PathBuf, xsl_p: PathBuf, params: Vec<(String, String)>, out: PathBuf, open: bool) -> u64 {
        // Unsaved edits of either file count.
        host.save_open_files(&[xml_p.clone(), xsl_p.clone()], "XSLT");
        self.next += 1;
        let id = self.next;
        let (tx, rx) = mpsc::channel();
        let ctx = host.ctx().clone();
        std::thread::spawn(move || {
            let _ = tx.send(xml::transform(&xml_p, &xsl_p, &params, &out));
            ctx.request_repaint();
        });
        self.running.push((id, rx, open));
        host.set_status("Transforming…");
        id
    }

    fn poll_transforms(&mut self, host: &mut dyn Host) {
        let mut finished = vec![];
        self.running.retain(|(id, rx, open)| match rx.try_recv() {
            Ok(r) => {
                finished.push((*id, r, *open));
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for (id, r, open) in finished {
            match &r {
                Ok(t) => {
                    let notes: Vec<String> = t.messages.iter().map(|m| m.message.clone()).collect();
                    host.set_status(&format!("Transformed → {}{}", t.output.display(), if notes.is_empty() { String::new() } else { format!(" ({} message(s) in the Run log)", notes.len()) }));
                    for n in &notes {
                        host.log(&format!("[xslt] {n}"));
                    }
                    if open {
                        // Shown, and reloaded if it was open already.
                        host.open_file(&t.output);
                    }
                    if self.form.as_ref().is_some_and(|f| f.busy) {
                        self.form = None;
                    }
                }
                Err((e, msgs)) => {
                    host.set_status(&format!("XSLT failed: {e}"));
                    if let Some(f) = &mut self.form {
                        f.busy = false;
                        f.error = Some((e.clone(), msgs.clone()));
                    }
                }
            }
            self.done.insert(
                id,
                match r {
                    Ok(t) => Ok(json!({ "output": t.output, "bytes": std::fs::metadata(&t.output).map(|m| m.len()).unwrap_or(0), "messages": problems_json(&t.messages) })),
                    Err((e, m)) => Err(format!("{e}\n{}", J::Array(problems_json(&m)))),
                },
            );
        }
    }

    /// The Transform with XSLT dialog.
    fn form_ui(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        let Some(mut f) = self.form.take() else { return };
        let pal = crate::theme::palette();
        // The stylesheet's parameters, read when it is chosen (values kept by name).
        if f.params_of != f.xsl && Path::new(f.xsl.trim()).is_file() {
            let found = std::fs::read_to_string(f.xsl.trim()).map(|t| xml::stylesheet_params(&t)).unwrap_or_default();
            f.params = found
                .into_iter()
                .map(|(k, d)| {
                    let v = f.params.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone()).unwrap_or_else(|| d.trim_matches('\'').to_string());
                    (k, v)
                })
                .collect();
            f.params_of = f.xsl.clone();
            if f.out.trim().is_empty() && !f.xml.trim().is_empty() {
                f.out = default_out(f.xml.trim(), f.xsl.trim());
            }
        }
        let ok = !f.busy && Path::new(f.xml.trim()).is_file() && Path::new(f.xsl.trim()).is_file() && !f.out.trim().is_empty();
        let mut chosen = false;
        let out = crate::dialog::show(ctx, "xml-transform", "Transform with XSLT", crate::dialog::Size::Medium, &[("Cancel", crate::dialog::Role::Normal), ("Transform", crate::dialog::Role::Primary)], &[true, ok], |_| {}, |ui| {
            use crate::dialog::Picker;
            crate::dialog::form(ui, "xslt", |form| {
                chosen |= form.path("XML", &mut f.xml, "the document to transform", Picker::file().filter("XML", &["xml"]));
                chosen |= form.path("XSLT", &mut f.xsl, "the stylesheet (.xsl, .xslt)", Picker::file().filter("XSLT", &["xsl", "xslt"]));
                form.path("Output", &mut f.out, "where the result is written", Picker::save());
                form.check(&mut f.open, "Open the result in a tab");
                form.note("libxslt (XSLT 1.0 with EXSLT), the network off. Unsaved edits of the two files are saved first.");
            });
            if !f.params.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new("Parameters (xsl:param) — passed as strings").strong());
                egui::Grid::new("xslt-params").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                    for (k, v) in f.params.iter_mut() {
                        let l = ui.label(RichText::new(k.as_str()).monospace());
                        ui.add(egui::TextEdit::singleline(v).desired_width(300.0)).labelled_by(l.id);
                        ui.end_row();
                    }
                });
            }
            if f.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Transforming…");
                });
            }
            if let Some((e, msgs)) = &f.error {
                ui.colored_label(pal.danger, e);
                for m in msgs.iter().filter(|m| m.message != *e).take(8) {
                    let at = if m.line > 0 { format!("{}:{}  ", m.file.file_name().unwrap_or_default().to_string_lossy(), m.line) } else { String::new() };
                    ui.label(RichText::new(format!("{at}{}", m.message)).small().monospace().color(if m.warning { pal.muted } else { pal.danger }));
                }
            }
        });
        // A document or stylesheet chosen: the output follows them unless one is given.
        if chosen && f.out.trim().is_empty() && !f.xml.trim().is_empty() && !f.xsl.trim().is_empty() {
            f.out = default_out(f.xml.trim(), f.xsl.trim());
        }
        match out {
            crate::dialog::Outcome::Clicked(1) => {
                f.busy = true;
                f.error = None;
                let params = f.params.clone();
                let (x, s, o, open) = (PathBuf::from(f.xml.trim()), PathBuf::from(f.xsl.trim()), PathBuf::from(f.out.trim()), f.open);
                self.form = Some(f);
                self.start(host, x, s, params, o, open);
            }
            crate::dialog::Outcome::None => self.form = Some(f),
            _ => {}
        }
    }

    /// The right-click item for an XML or XSL file.
    fn transform_item(path: &Path) -> Command {
        Command::new("xml_transform_dialog", json!({ "path": path }), "Transform with XSLT…").icon(Icon::Exchange)
    }
}

impl Module for Xml {
    fn id(&self) -> &'static str {
        "xml"
    }

    fn description(&self) -> &'static str {
        "XML files checked while typing (well-formed, valid against their XSD) and transformed with XSLT (libxml2 / libxslt)"
    }

    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        let path = match at {
            ContextAt::File { path, is_dir: false } => Some(path.clone()),
            ContextAt::Editor { tab, .. } => host.tab_path(*tab),
            _ => None,
        };
        path.filter(|p| is_xml(p)).map(|p| vec![Self::transform_item(&p)]).unwrap_or_default()
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        vec![
            McpTool {
                name: "xml_state",
                group: "xml",
                risk: Risk::Read,
                screen: false,
                description: "The xml module: whether xmllint / xsltproc are here (checking needs them), transformations running, and whether the Transform with XSLT dialog is open (with its fields).",
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: "xml_validate",
                group: "xml",
                risk: Risk::Read,
                screen: false,
                description: "Check an XML file with libxml2: well-formed, and valid against an XSD (`xsd`, or the one the file names with xsi:noNamespaceSchemaLocation / xsi:schemaLocation). Returns the problems with their lines (none = valid) and the schema used.",
                params: json!({ "type": "object", "properties": { "path": { "type": "string" }, "xsd": { "type": "string" } }, "required": ["path"] }),
            },
            McpTool {
                name: "xml_transform",
                group: "xml",
                risk: Risk::Edit,
                screen: false,
                description: "Transform an XML file with an XSLT 1.0 stylesheet (libxslt, EXSLT, no network) into `output` (default: next to the XML, named by the stylesheet's output method). `params`: xsl:param values (strings). Waits; returns the output path and the stylesheet's messages, or its errors with their lines.",
                params: json!({ "type": "object", "properties": {
                    "xml": { "type": "string" }, "xsl": { "type": "string" }, "params": { "type": "object" }, "output": { "type": "string" },
                    "open": { "type": "boolean", "description": "show the result in a tab" },
                    "timeout_ms": { "type": "integer", "description": "default 120000" } }, "required": ["xml", "xsl"] }),
            },
            McpTool {
                name: "xml_transform_dialog",
                group: "xml",
                risk: Risk::Read,
                screen: true,
                description: "Open the Transform with XSLT dialog for a file (an XML file, or a stylesheet), as its right-click item does. Changes no file.",
                params: json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let arg = |k: &str| a[k].as_str().ok_or_else(|| format!("`{k}` is needed"));
        let r = match tool {
            "xml_state" => Ok(json!({
                "tools": { "xmllint": xml::tool("xmllint").is_some(), "xsltproc": xml::tool("xsltproc").is_some() },
                "checking": !self.told,
                "running": self.running.len(),
                "dialog": self.form.as_ref().map(|f| json!({ "xml": f.xml, "xsl": f.xsl, "output": f.out, "params": f.params, "busy": f.busy, "error": f.error.as_ref().map(|e| &e.0) })),
            })),
            "xml_validate" => (|| {
                let p = existing(host, arg("path")?)?;
                let xsd = a["xsd"].as_str().map(|x| resolve(host, x));
                let (problems, schema) = xml::validate(&p, xsd.as_deref())?;
                Ok(json!({ "valid": problems.iter().all(|x| x.warning), "schema": schema, "problems": problems_json(&problems) }))
            })(),
            "xml_transform" => {
                let go = (|| {
                    let xml_p = existing(host, arg("xml")?)?;
                    let xsl_p = existing(host, arg("xsl")?)?;
                    Ok::<_, String>((xml_p, xsl_p))
                })();
                return Some(match go {
                    Err(e) => McpReply::Done(Err(e)),
                    Ok((xml_p, xsl_p)) => {
                        let params: Vec<(String, String)> = a["params"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect()).unwrap_or_default();
                        let out = match a["output"].as_str() {
                            Some(o) => resolve(host, o),
                            None => PathBuf::from(default_out(&xml_p.display().to_string(), &xsl_p.display().to_string())),
                        };
                        let token = self.start(host, xml_p, xsl_p, params, out, a["open"].as_bool().unwrap_or(false));
                        McpReply::Later { token, timeout: Duration::from_millis(a["timeout_ms"].as_u64().unwrap_or(120_000)) }
                    }
                });
            }
            "xml_transform_dialog" => existing(host, arg("path").unwrap_or_default()).map(|p| {
                self.open_form(&p);
                json!({ "shown": "Transform with XSLT" })
            }),
            _ => return None,
        };
        Some(McpReply::Done(r))
    }

    fn mcp_wait(&mut self, token: u64, _host: &mut dyn Host) -> Option<Result<J, String>> {
        self.done.remove(&token)
    }

    fn poll(&mut self, host: &mut dyn Host) {
        self.poll_checks(host);
        self.poll_transforms(host);
    }

    fn dialogs(&mut self, ctx: &egui::Context, host: &mut dyn Host) {
        self.form_ui(ctx, host);
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Check XML text that may not be saved: a copy is checked, against the
/// schema the file names (resolved next to the real file).
fn check_text(path: &Path, text: &str) -> Result<Vec<Problem>, String> {
    let dir = std::env::temp_dir().join(format!("kernway-xml-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{:016x}-{}", crate::ssh::content_hash(path.as_os_str().as_encoded_bytes()), path.file_name().unwrap_or_default().to_string_lossy()));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    // A stylesheet / schema is checked for being well-formed only.
    let schema = if is_xsl(path) || path.extension().is_some_and(|e| e == "xsd") { None } else { xml::named_schema(path, text) };
    let r = xml::validate(&tmp, schema.as_deref());
    let _ = std::fs::remove_file(&tmp);
    let (problems, _) = r?;
    let lines: Vec<&str> = text.lines().collect();
    Ok(problems
        .into_iter()
        .filter(|p| p.file == tmp || p.line == 0)
        .map(|p| {
            let line = p.line.saturating_sub(1).min(lines.len().saturating_sub(1));
            let mut pr = Problem::line(line, p.message);
            if p.warning {
                pr.severity = Severity::Warning;
            }
            pr
        })
        .collect())
}
