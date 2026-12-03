//! The `csv` module: CSV and TSV files (the separator of a .csv is sniffed:
//! `,` `;` tab or `|`).
//!
//! * **Text | Table** (the tab's toolbar): the file as text, or as a table —
//!   header, numbered rows, only the visible rows drawn (large files stay
//!   fast). A click on a cell goes to its line in the text.
//! * **Checking while typing**: rows with another number of fields than the
//!   header, empty or repeated column names. Problems show like code problems.
//! * **Convert to ▸** JSON, YAML, XML, TSV / CSV, SQL INSERT (right-click).
//!
//! MCP: `csv_state`, `csv_validate`, `csv_rows`, `csv_convert`, `csv_view`.

use crate::data::convert::{self, Target};
use crate::module::{Command, ContextAt, EditorChrome, Host, McpReply, McpTool, Module, Problem, Risk, Severity, TabId};
use crate::theme::palette;
use eframe::egui::{self, RichText};
use serde_json::{json, Value as J};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// How a CSV tab is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum View {
    #[default]
    Text,
    Table,
}

/// A parsed file: its rows (the first is the header) and each row's 0-based line.
struct Parsed {
    version: u64,
    sep: u8,
    rows: Vec<Vec<String>>,
    lines: Vec<usize>,
}

#[derive(Default)]
pub struct Csv {
    views: HashMap<PathBuf, View>,
    /// The last parse of each open tab (by text version).
    parsed: HashMap<TabId, Parsed>,
    /// Problems last reported: file → text version.
    checked: HashMap<PathBuf, u64>,
}

/// Is this a CSV / TSV file?
pub fn is_csv(p: &Path) -> bool {
    p.extension().is_some_and(|e| matches!(e.to_string_lossy().to_ascii_lowercase().as_str(), "csv" | "tsv"))
}

/// The separator of a file: tab for .tsv, else sniffed from its first line.
pub fn separator(path: &Path, text: &str) -> u8 {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv")) { b'\t' } else { convert::sniff_separator(text) }
}

/// Every row (fields as text) and the 0-based line each starts on.
pub fn parse(text: &str, sep: u8) -> (Vec<Vec<String>>, Vec<usize>) {
    let mut r = ::csv::ReaderBuilder::new().delimiter(sep).has_headers(false).flexible(true).from_reader(text.as_bytes());
    let (mut rows, mut lines) = (vec![], vec![]);
    let mut rec = ::csv::StringRecord::new();
    let (mut from, mut counted) = (0, 0);
    // Stops at the end, or at a reading error (not UTF-8…): what was read so far.
    while let Ok(true) = r.read_record(&mut rec) {
        // Where the record starts, counted from its byte offset (the reader's
        // own line count leaves out the blank lines it skips, and its
        // position is before them).
        let mut at = rec.position().map_or(0, |p| p.byte() as usize).min(text.len());
        while matches!(text.as_bytes().get(at), Some(b'\n' | b'\r')) {
            at += 1;
        }
        counted += memchr::memchr_iter(b'\n', &text.as_bytes()[from..at]).count();
        from = at;
        rows.push(rec.iter().map(str::to_string).collect());
        lines.push(counted);
    }
    (rows, lines)
}

/// What is wrong in a CSV text: rows whose field count is not the header's,
/// empty or repeated column names.
pub fn check(rows: &[Vec<String>], lines: &[usize]) -> Vec<Problem> {
    let mut out = vec![];
    let Some(head) = rows.first() else { return out };
    let mut seen: Vec<&str> = vec![];
    for (i, name) in head.iter().enumerate() {
        let n = name.trim();
        if n.is_empty() {
            out.push(warn(0, format!("Column {} has no name", i + 1)));
        } else if seen.contains(&n) {
            out.push(warn(0, format!("Column \"{n}\" is named twice")));
        } else {
            seen.push(n);
        }
    }
    for (row, line) in rows.iter().zip(lines).skip(1) {
        // A blank line between rows is read as one empty field: not a row.
        if row.len() == 1 && row[0].is_empty() {
            continue;
        }
        if row.len() != head.len() {
            out.push(Problem::line(*line, format!("This row has {} field{}; the header has {}", row.len(), if row.len() == 1 { "" } else { "s" }, head.len())));
        }
    }
    out
}

fn warn(line: usize, msg: String) -> Problem {
    let mut p = Problem::line(line, msg);
    p.severity = Severity::Warning;
    p
}

/// `INSERT INTO` statements for the rows (numbers unquoted, empty = NULL).
pub fn insert_sql(table: &str, rows: &[Vec<String>]) -> Result<String, String> {
    let Some(head) = rows.first() else { return Err("the file is empty".into()) };
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let cols = head.iter().map(|c| q(c.trim())).collect::<Vec<_>>().join(", ");
    let number = regex::Regex::new(r"^-?(0|[1-9][0-9]*)(\.[0-9]+)?$").expect("a valid pattern");
    let mut out = String::new();
    for row in rows.iter().skip(1).filter(|r| !(r.len() == 1 && r[0].is_empty())) {
        let vals: Vec<String> = (0..head.len())
            .map(|i| match row.get(i).map(String::as_str) {
                None | Some("") => "NULL".to_string(),
                Some(v) if number.is_match(v) => v.to_string(),
                Some(v) => format!("'{}'", v.replace('\'', "''")),
            })
            .collect();
        out.push_str(&format!("INSERT INTO {} ({cols}) VALUES ({});\n", q(table), vals.join(", ")));
    }
    Ok(out)
}

/// A path an agent gave: relative ones are in the project.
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

/// The formats a CSV converts to (right-click ▸ Convert to): name, extension.
const TARGETS: [(&str, &str); 5] = [("JSON", "json"), ("YAML", "yaml"), ("XML", "xml"), ("TSV / CSV", "other"), ("SQL INSERT", "sql")];

impl Csv {
    fn view(&self, path: &Path) -> View {
        self.views.get(path).copied().unwrap_or_default()
    }

    /// The tab's rows, parsed again when its text changed.
    fn parsed(&mut self, tab: TabId, host: &dyn Host) -> Option<&Parsed> {
        let version = host.tab_version(tab)?;
        if self.parsed.get(&tab).is_none_or(|p| p.version != version) {
            let path = host.tab_path(tab)?;
            let text = host.tab_text(tab)?;
            let sep = separator(&path, &text);
            let (rows, lines) = parse(&text, sep);
            self.parsed.insert(tab, Parsed { version, sep, rows, lines });
        }
        self.parsed.get(&tab)
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, path: &Path, rows: usize, sep: u8) {
        let now = self.view(path);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            let sep_name = match sep {
                b'\t' => "tab".to_string(),
                c => format!("'{}'", c as char),
            };
            ui.label(RichText::new(format!("{} row{} · separator {sep_name}", rows.saturating_sub(1), if rows == 2 { "" } else { "s" })).small().color(palette().muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (v, label, tip) in [(View::Table, "Table", "The rows as a table"), (View::Text, "Text", "The file as text")] {
                    if ui.add(egui::Button::selectable(now == v, RichText::new(label).small())).on_hover_text(tip).clicked() {
                        self.views.insert(path.to_path_buf(), v);
                    }
                }
                ui.add_space(4.0);
            });
        });
    }

    /// The table of a tab, filling `ui`; a click on a cell: its line.
    fn table(ui: &mut egui::Ui, p: &Parsed) -> Option<usize> {
        let pal = palette();
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let char_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 6.0;
        // The header's columns; fields beyond them show as "+N more".
        let ncols = p.rows.first().map_or(0, Vec::len).max(1);
        // Widths from the first rows: as wide as the widest text, within limits.
        let widths: Vec<f32> = (0..ncols).map(|c| p.rows.iter().take(500).map(|r| r.get(c).map_or(0, |s| s.chars().count())).max().unwrap_or(0).clamp(4, 40) as f32 * char_w + 16.0).collect();
        let num_w = (p.rows.len().to_string().len().max(2) as f32) * char_w + 16.0;
        let total_w = num_w + widths.iter().sum::<f32>();
        let mut go = None;
        let cell = |ui: &mut egui::Ui, w: f32, text: &str, color: egui::Color32, strong: bool, fill: Option<egui::Color32>| -> egui::Response {
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, row_h), egui::Sense::click());
            // Each cell is named by its text (screen readers, tests).
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Cell, true, text));
            if let Some(f) = fill {
                ui.painter().rect_filled(rect, 0.0, f);
            }
            ui.painter().line_segment([rect.right_top(), rect.right_bottom()], egui::Stroke::new(1.0, pal.border));
            let shown: String = if text.chars().count() > 60 { format!("{}…", text.chars().take(60).collect::<String>()) } else { text.replace('\n', " ") };
            let mut rt = RichText::new(shown).monospace().color(color);
            if strong {
                rt = rt.strong();
            }
            let galley = egui::WidgetText::from(rt).into_galley(ui, Some(egui::TextWrapMode::Truncate), w - 10.0, egui::TextStyle::Monospace);
            ui.painter().galley(egui::pos2(rect.min.x + 5.0, rect.center().y - galley.size().y / 2.0), galley, color);
            resp
        };
        egui::Frame::new().fill(pal.editor_bg).show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt("csv-h").auto_shrink([false, false]).show(ui, |ui| {
                ui.set_min_width(total_w);
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                // The header stays on top.
                if let Some(head) = p.rows.first() {
                    ui.horizontal(|ui| {
                        cell(ui, num_w, "", pal.muted, false, Some(pal.panel));
                        for (c, w) in widths.iter().enumerate() {
                            cell(ui, *w, head.get(c).map(String::as_str).unwrap_or(""), ui.visuals().text_color(), true, Some(pal.panel));
                        }
                    });
                }
                let body = p.rows.len().saturating_sub(1);
                egui::ScrollArea::vertical().id_salt("csv-v").auto_shrink([false, false]).show_rows(ui, row_h, body, |ui, range| {
                    for i in range {
                        let r = i + 1;
                        let row = &p.rows[r];
                        let ragged = row.len() != p.rows[0].len() && !(row.len() == 1 && row[0].is_empty());
                        ui.horizontal(|ui| {
                            if cell(ui, num_w, &r.to_string(), if ragged { pal.attention } else { pal.muted }, false, None).clicked() {
                                go = Some(p.lines[r]);
                            }
                            for (c, w) in widths.iter().enumerate() {
                                let resp = cell(ui, *w, row.get(c).map(String::as_str).unwrap_or(""), ui.visuals().text_color(), false, None);
                                if resp.clicked() {
                                    go = Some(p.lines[r]);
                                }
                            }
                            // Fields beyond the header's columns.
                            if row.len() > widths.len() {
                                cell(ui, 90.0, &format!("+{} more", row.len() - widths.len()), pal.attention, false, None).on_hover_text(row[widths.len()..].join(" | "));
                            }
                        });
                    }
                });
            });
        });
        go
    }

    /// Convert a CSV file; returns the output.
    fn convert(&mut self, host: &mut dyn Host, path: &Path, to: &str, output: Option<PathBuf>, open: bool) -> Result<PathBuf, String> {
        let text = host.file_text(path).ok_or_else(|| format!("cannot read {}", path.display()))?;
        let sep = separator(path, &text);
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "data".into());
        let (out_text, ext, label) = match to {
            "sql" => {
                let (rows, _) = parse(&text, sep);
                (insert_sql(&stem, &rows)?, "sql", "SQL INSERT".to_string())
            }
            // CSV ↔ TSV: the other separator, quoted as needed.
            "csv" | "tsv" | "other" => {
                let target = if to == "other" { if sep == b'\t' { "csv" } else { "tsv" } } else { to };
                let (rows, _) = parse(&text, sep);
                let mut w = ::csv::WriterBuilder::new().delimiter(if target == "tsv" { b'\t' } else { b',' }).flexible(true).from_writer(vec![]);
                for r in &rows {
                    w.write_record(r).map_err(|e| e.to_string())?;
                }
                let bytes = w.into_inner().map_err(|e| e.to_string())?;
                (String::from_utf8(bytes).map_err(|e| e.to_string())?, target, target.to_uppercase())
            }
            other => {
                let t = Target::from_name(other).ok_or("`to`: json, yaml, xml, csv, tsv or sql")?;
                let v = convert::from_csv(&text, sep).map_err(|e| format!("line {}: {}", e.line + 1, e.message))?;
                // Typed for typed formats: 120.5 a number, an empty cell null.
                let v = if matches!(t, Target::Csv | Target::Tsv) { v } else { convert::typed_rows(v) };
                (convert::write(&v, t)?, t.extension(), t.label().to_string())
            }
        };
        let out = output.unwrap_or_else(|| path.with_file_name(format!("{stem}.{ext}")));
        if out == path {
            return Err(format!("{} is the file itself", out.display()));
        }
        host.write_file(&out, &out_text, &format!("Convert to {label}"))?;
        host.set_status(&format!("Converted to {label} → {}", out.display()));
        if open {
            host.open_file(&out);
        }
        Ok(out)
    }
}

impl Module for Csv {
    fn id(&self) -> &'static str {
        "csv"
    }

    fn description(&self) -> &'static str {
        "CSV and TSV files: a table view, rows checked while typing (field counts, column names), converted to JSON, YAML, XML, TSV / CSV or SQL INSERT"
    }

    fn editor_chrome(&mut self, tab: TabId, ui: &mut egui::Ui, host: &mut dyn Host) -> Option<EditorChrome> {
        let path = host.tab_path(tab).filter(|p| is_csv(p))?;
        let (rows, sep) = self.parsed(tab, host).map(|p| (p.rows.len(), p.sep))?;
        self.toolbar(ui, &path, rows, sep);
        if self.view(&path) == View::Text {
            return Some(EditorChrome::WithEditor);
        }
        let go = self.parsed.get(&tab).and_then(|p| Self::table(ui, p));
        if let Some(line) = go {
            self.views.insert(path.clone(), View::Text);
            host.open_file_at(&path, line);
        }
        Some(EditorChrome::Instead)
    }

    fn tab_closed(&mut self, tab: TabId, _host: &mut dyn Host) {
        self.parsed.remove(&tab);
    }

    fn poll(&mut self, host: &mut dyn Host) {
        // Check the shown CSV tab when its text changed (parsing is fast: no thread).
        let Some(tab) = host.active_tab() else { return };
        let Some(path) = host.tab_path(tab).filter(|p| is_csv(p)) else { return };
        let Some(version) = host.tab_version(tab) else { return };
        if self.checked.get(&path) == Some(&version) {
            return;
        }
        let Some(p) = self.parsed(tab, host) else { return };
        let problems = check(&p.rows, &p.lines);
        self.checked.insert(path.clone(), version);
        host.set_problems(&path, problems);
    }

    fn context_menu(&self, at: &ContextAt, host: &dyn Host) -> Vec<Command> {
        let path = match at {
            ContextAt::File { path, is_dir: false } => Some(path.clone()),
            ContextAt::Editor { tab, .. } => host.tab_path(*tab),
            _ => None,
        };
        let Some(path) = path.filter(|p| is_csv(p)) else { return vec![] };
        let tsv = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv"));
        TARGETS
            .iter()
            .map(|(label, to)| {
                let label = if *to == "other" { if tsv { "CSV" } else { "TSV" } } else { label };
                Command::new("csv_convert", json!({ "path": path, "to": to, "open": true }), label).submenu("Convert to")
            })
            .collect()
    }

    fn save_state(&self, root: &Path) -> Option<J> {
        let views: serde_json::Map<String, J> = self
            .views
            .iter()
            .filter(|(_, v)| **v != View::default())
            .filter_map(|(p, v)| Some((p.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/"), serde_json::to_value(v).ok()?)))
            .collect();
        (!views.is_empty()).then(|| json!({ "views": views }))
    }

    fn restore_state(&mut self, state: &J, root: &Path, _host: &mut dyn Host) {
        for (rel, v) in state["views"].as_object().into_iter().flatten() {
            if let Ok(v) = serde_json::from_value::<View>(v.clone()) {
                self.views.insert(root.join(rel), v);
            }
        }
    }

    fn mcp_tools(&self) -> Vec<McpTool> {
        let path = json!({ "type": "string" });
        vec![
            McpTool {
                name: "csv_state",
                group: "csv",
                risk: Risk::Read,
                screen: false,
                description: "The csv module: how each CSV / TSV file is shown (Text or Table, the files not listed are Text).",
                params: json!({ "type": "object", "properties": {}, "required": [] }),
            },
            McpTool {
                name: "csv_validate",
                group: "csv",
                risk: Risk::Read,
                screen: false,
                description: "Check a CSV / TSV file (its open tab's text, unsaved edits included): rows whose field count is not the header's, empty or repeated column names. Returns the separator, the counts and the problems with their 1-based lines.",
                params: json!({ "type": "object", "properties": { "path": path }, "required": ["path"] }),
            },
            McpTool {
                name: "csv_rows",
                group: "csv",
                risk: Risk::Read,
                screen: false,
                description: "Read rows of a CSV / TSV file: the header and rows offset..offset+limit (0 = the first row after the header), each with its 1-based line.",
                params: json!({ "type": "object", "properties": { "path": path, "offset": { "type": "integer" }, "limit": { "type": "integer", "description": "default 100" } }, "required": ["path"] }),
            },
            McpTool {
                name: "csv_convert",
                group: "csv",
                risk: Risk::Edit,
                screen: false,
                description: "Convert a CSV / TSV file to json, yaml or xml (an array of objects by the header), csv / tsv (the other separator), or sql (INSERT INTO <file name> statements: numbers unquoted, empty = NULL), into `output` (default: next to it). Recorded in Local History.",
                params: json!({ "type": "object", "properties": {
                    "path": path, "to": { "type": "string", "enum": ["json", "yaml", "xml", "csv", "tsv", "sql"] },
                    "output": { "type": "string" }, "open": { "type": "boolean", "description": "show the result in a tab" } }, "required": ["path", "to"] }),
            },
            McpTool {
                name: "csv_view",
                group: "csv",
                risk: Risk::Read,
                screen: true,
                description: "Show a CSV / TSV file as Text or as a Table (its tab's toolbar does the same); opens it when it is not. Changes no file.",
                params: json!({ "type": "object", "properties": { "path": path, "view": { "type": "string", "enum": ["Text", "Table"] } }, "required": ["path", "view"] }),
            },
        ]
    }

    fn mcp_call(&mut self, tool: &str, a: &J, host: &mut dyn Host) -> Option<McpReply> {
        let arg = |k: &str| a[k].as_str().ok_or_else(|| format!("`{k}` is needed"));
        let r = match tool {
            "csv_state" => Ok(json!({ "views": self.views.iter().map(|(p, v)| json!({ "file": p, "view": format!("{v:?}") })).collect::<Vec<_>>() })),
            "csv_validate" | "csv_rows" => (|| {
                let p = existing(host, arg("path")?)?;
                let text = host.file_text(&p).ok_or_else(|| format!("cannot read {}", p.display()))?;
                let sep = separator(&p, &text);
                let (rows, lines) = parse(&text, sep);
                let sep_name = if sep == b'\t' { "tab".to_string() } else { (sep as char).to_string() };
                if tool == "csv_validate" {
                    let problems = check(&rows, &lines);
                    return Ok(json!({
                        "valid": problems.iter().all(|p| p.severity != Severity::Error),
                        "separator": sep_name, "columns": rows.first().map_or(0, Vec::len), "rows": rows.len().saturating_sub(1),
                        "problems": problems.iter().map(|p| json!({ "line": p.line + 1, "severity": format!("{:?}", p.severity).to_lowercase(), "message": p.message })).collect::<Vec<_>>(),
                    }));
                }
                let off = a["offset"].as_u64().unwrap_or(0) as usize;
                let limit = a["limit"].as_u64().unwrap_or(100) as usize;
                Ok(json!({
                    "separator": sep_name, "header": rows.first(), "total": rows.len().saturating_sub(1),
                    "rows": rows.iter().zip(&lines).skip(1 + off).take(limit).map(|(r, l)| json!({ "line": l + 1, "fields": r })).collect::<Vec<_>>(),
                }))
            })(),
            "csv_convert" => (|| {
                let p = existing(host, arg("path")?)?;
                let to = arg("to")?.to_ascii_lowercase();
                let out = a["output"].as_str().map(|o| resolve(host, o));
                let out = self.convert(host, &p, &to, out, a["open"].as_bool().unwrap_or(false))?;
                Ok(json!({ "output": out, "bytes": std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0) }))
            })(),
            "csv_view" => (|| {
                let p = existing(host, arg("path")?)?;
                if !is_csv(&p) {
                    return Err(format!("{} is not a .csv / .tsv file", p.display()));
                }
                let v = match arg("view")? {
                    "Table" | "table" => View::Table,
                    "Text" | "text" => View::Text,
                    other => return Err(format!("view `{other}`: Text or Table")),
                };
                self.views.insert(p.clone(), v);
                host.open_file(&p);
                Ok(json!({ "view": format!("{v:?}") }))
            })(),
            _ => return None,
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
    fn rows_lines_and_problems() {
        let t = "id;name;city\n1;Ánh;\"Hà\nNội\"\n2;Bảo\n\n3;Chi;Huế;extra\n";
        let (rows, lines) = parse(t, convert::sniff_separator(t));
        assert_eq!(rows[1], vec!["1", "Ánh", "Hà\nNội"]);
        // The blank line is skipped: not a row.
        assert_eq!(lines, vec![0, 1, 3, 5]);
        let p = check(&rows, &lines);
        assert_eq!(p.iter().map(|p| p.line).collect::<Vec<_>>(), vec![3, 5], "{p:?}");
        let p = check(&[vec!["a".into(), "".into(), "a".into()]], &[0]);
        assert_eq!(p.len(), 2);
        assert!(p.iter().all(|p| p.severity == Severity::Warning));
    }

    #[test]
    fn insert_statements() {
        let rows = vec![vec!["id".to_string(), "name".into(), "note".into()], vec!["1".into(), "O'Neil".into(), "".into()], vec!["02".into(), "x".into(), "-3.5".into()]];
        let sql = insert_sql("order lines", &rows).unwrap();
        assert_eq!(sql, "INSERT INTO \"order lines\" (\"id\", \"name\", \"note\") VALUES (1, 'O''Neil', NULL);\nINSERT INTO \"order lines\" (\"id\", \"name\", \"note\") VALUES ('02', 'x', -3.5);\n");
    }
}
