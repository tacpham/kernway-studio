//! Export and import of whole tables (DBeaver's Data Transfer):
//!
//! * **Export**: one file per table, or one SQL script for many. Formats:
//!   CSV, TSV, JSON, JSON Lines, XML, SQL INSERT and Markdown. Optionally the
//!   table's DDL (`CREATE TABLE …`). Rows are streamed from the database to the
//!   file, so no table is held in memory.
//! * **Import**: CSV, TSV, JSON (array or lines), XML (kernway's export format)
//!   and SQL scripts into a table. Columns are matched by name or by an
//!   explicit mapping. Rows are inserted in batches inside one transaction:
//!   an error rolls everything back and reports the row.
//!
//! The formats round-trip: what kernway exports, it imports unchanged.
//! * NULL vs empty: in CSV, an empty field is NULL and `""` is an empty
//!   string; JSON has `null`; XML has `null="true"`.
//! * Numbers are copied as written, never through floating point.
//! * Dates use ISO 8601 (`YYYY-MM-DD HH:MI:SS[.ffffff]`).

use super::export::{ColKind, Format};
use super::{ColumnInfo, Driver};
use crate::sqlsim::lex::Dialect;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

/// Rows of text cells; `None` = SQL NULL.
pub type Rows = Vec<Vec<Option<String>>>;

/// Receives a batch of rows read from a file, with the file's column names.
pub type BatchFn<'a> = dyn FnMut(&[String], Rows) -> Result<(), String> + 'a;

/// How a column's values are written / bound, from its database type name.
pub fn kind_of_type(t: &str) -> ColKind {
    let t = t.to_ascii_lowercase();
    if t == "bool" || t == "boolean" || t == "tinyint(1)" {
        return ColKind::Bool;
    }
    if t == "interval" || t.starts_with("interval ") {
        return ColKind::Text;
    }
    if ["int", "number", "numeric", "decimal", "float", "double", "real", "serial", "money", "binary_float", "binary_double"].iter().any(|k| t.contains(k)) {
        return ColKind::Number;
    }
    ColKind::Text
}

/// Binary columns (BLOB, BINARY, VARBINARY, RAW, bytea, image).
pub fn is_binary(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    let base = t.split('(').next().unwrap_or("").trim();
    base.contains("blob") || base.contains("binary") || base == "raw" || base == "long raw" || base == "bytea" || base == "image" || is_geometry(base)
}

/// MySQL's spatial types (stored as binary: copied as hex, like `mysqldump --hex-blob`).
pub fn is_geometry(t: &str) -> bool {
    matches!(t.to_ascii_lowercase().split('(').next().unwrap_or("").trim(), "geometry" | "point" | "linestring" | "polygon" | "multipoint" | "multilinestring" | "multipolygon" | "geometrycollection" | "geomcollection")
}

/// `date`, `timestamp…`, `datetime` columns: written as SQL date literals.
pub fn is_temporal(t: &str) -> bool {
    let t = t.to_ascii_lowercase();
    t.starts_with("date") || t.starts_with("timestamp") || t == "datetime" || t.starts_with("datetime(")
}

fn plain_number(s: &str) -> bool {
    let d = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = d.split_once('.').unwrap_or((d, ""));
    !int.is_empty() && int.bytes().all(|b| b.is_ascii_digit()) && frac.bytes().all(|b| b.is_ascii_digit())
}

/// `2026-11-27` / `2026-11-27 10:00:00[.123]` (a `T` is accepted too).
fn iso_date(s: &str) -> Option<(bool, String)> {
    let s = s.trim().replacen('T', " ", 1);
    let b = s.as_bytes();
    let date_ok = b.len() >= 10 && b[4] == b'-' && b[7] == b'-' && s[..4].bytes().all(|c| c.is_ascii_digit());
    if !date_ok {
        return None;
    }
    if b.len() == 10 {
        return Some((false, s));
    }
    let time_ok = b.len() >= 19 && b[10] == b' ' && b[13] == b':' && b[16] == b':';
    time_ok.then_some((true, s))
}

/// A SQL string literal for `d` (MySQL also escapes backslashes). Oracle
/// literals stop at 4000 bytes: longer text is `TO_CLOB('…') || TO_CLOB('…')`.
pub fn quote_str(s: &str, d: Dialect) -> String {
    // T-SQL: N'…' keeps Unicode into NVARCHAR columns.
    if d == Dialect::SqlServer {
        return format!("N'{}'", s.replace('\'', "''"));
    }
    if d == Dialect::Oracle && s.len() > 4000 {
        let mut parts = vec![];
        let mut cur = String::new();
        for c in s.chars() {
            // Quotes double in the literal: count them twice.
            let w = c.len_utf8() * if c == '\'' { 2 } else { 1 };
            if cur.len() + w + cur.matches('\'').count() > 3900 {
                parts.push(std::mem::take(&mut cur));
            }
            cur.push(c);
        }
        parts.push(cur);
        return parts.iter().map(|p| format!("TO_CLOB('{}')", p.replace('\'', "''"))).collect::<Vec<_>>().join(" || ");
    }
    let s = s.replace('\'', "''");
    let s = if d == Dialect::MySql { s.replace('\\', "\\\\") } else { s };
    format!("'{s}'")
}

/// An identifier, quoted only when it must be.
pub fn ident(name: &str, d: Dialect) -> String {
    let simple = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$' || c == '#');
    // Oracle folds unquoted names to upper case, PostgreSQL to lower case:
    // a name in the other case needs quotes.
    let folds = (d == Dialect::Oracle && name.chars().any(|c| c.is_ascii_lowercase())) || (d == Dialect::Postgres && name.chars().any(|c| c.is_ascii_uppercase()));
    if simple && !folds {
        name.to_string()
    } else if d == Dialect::MySql {
        format!("`{}`", name.replace('`', "``"))
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// A value as a SQL literal for a column of type `ty`.
pub fn literal(v: &Option<String>, ty: &str, d: Dialect) -> String {
    let Some(s) = v else { return "NULL".into() };
    match kind_of_type(ty) {
        ColKind::Number if plain_number(s.trim()) => return s.trim().to_string(),
        ColKind::Bool => match s.to_ascii_lowercase().as_str() {
            "t" | "true" | "1" | "y" | "yes" => return if matches!(d, Dialect::Oracle | Dialect::Sqlite | Dialect::SqlServer) { "1".into() } else { "TRUE".into() },
            "f" | "false" | "0" | "n" | "no" => return if matches!(d, Dialect::Oracle | Dialect::Sqlite | Dialect::SqlServer) { "0".into() } else { "FALSE".into() },
            _ => {}
        },
        _ => {}
    }
    // Binary columns: the drivers give non-text bytes as `0x…` (MySQL /
    // SQL Server / SQLite hex literals; Oracle RAW is hex already).
    if is_binary(ty) {
        let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
        if !hex.is_empty() && hex.len() % 2 == 0 && hex.bytes().all(|b| b.is_ascii_hexdigit()) && (s.starts_with("0x") || d == Dialect::Oracle) {
            return match d {
                Dialect::Oracle => format!("HEXTORAW('{hex}')"),
                Dialect::Postgres => format!("'\\x{hex}'::bytea"),
                Dialect::Sqlite => format!("X'{hex}'"),
                _ => format!("0x{hex}"),
            };
        }
    }
    // SQLite has no typed date literals: dates are text there.
    if is_temporal(ty)
        && !matches!(d, Dialect::Sqlite | Dialect::SqlServer)
        && let Some((time, iso)) = iso_date(s)
    {
        return if time { format!("TIMESTAMP '{iso}'") } else { format!("DATE '{iso}'") };
    }
    quote_str(s, d)
}

// ---------------------------------------------------------------- writing

/// Writes rows to a file in a format, chunk by chunk.
pub struct Writer<W: Write> {
    out: W,
    format: Format,
    table: String,
    dialect: Dialect,
    columns: Vec<String>,
    types: Vec<String>,
    kinds: Vec<ColKind>,
    rows: u64,
    /// XML: the schema file the rows point at (NULLs are then `xsi:nil`).
    xsd: Option<String>,
}

impl<W: Write> Writer<W> {
    pub fn new(out: W, format: Format, table: &str, dialect: Dialect) -> Self {
        Self { out, format, table: table.into(), dialect, columns: vec![], types: vec![], kinds: vec![], rows: 0, xsd: None }
    }

    /// XML rows that name their schema (`xsi:noNamespaceSchemaLocation`).
    pub fn with_xsd(mut self, file_name: &str) -> Self {
        self.xsd = Some(file_name.to_string());
        self
    }

    fn w(&mut self, s: &str) -> Result<(), String> {
        self.out.write_all(s.as_bytes()).map_err(|e| e.to_string())
    }

    /// Column names and their database types (`types` may be empty).
    pub fn begin(&mut self, columns: &[String], types: &[String]) -> Result<(), String> {
        self.columns = columns.to_vec();
        self.types = (0..columns.len()).map(|i| types.get(i).cloned().unwrap_or_default()).collect();
        self.kinds = self.types.iter().map(|t| kind_of_type(t)).collect();
        match self.format {
            Format::Csv | Format::Tsv => {
                let sep = if self.format == Format::Csv { ',' } else { '\t' };
                let head = columns.iter().map(|c| csv_field(c, sep)).collect::<Vec<_>>().join(&sep.to_string());
                self.w(&format!("{head}\r\n"))
            }
            Format::Json => self.w("["),
            Format::Xml => match self.xsd.clone() {
                Some(x) => self.w(&format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rows xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:noNamespaceSchemaLocation=\"{}\">\n", xml_escape(&x))),
                None => self.w("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rows>\n"),
            },
            Format::Markdown => {
                let cell = |s: &str| s.replace('|', "\\|");
                let head = format!("| {} |\n|{}\n", columns.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | "), self.kinds.iter().map(|k| if *k == ColKind::Number { "---:|" } else { "---|" }).collect::<String>());
                self.w(&head)
            }
            Format::Jsonl | Format::SqlInsert => Ok(()),
        }
    }

    pub fn rows(&mut self, rows: &Rows) -> Result<(), String> {
        let mut s = String::new();
        for r in rows {
            match self.format {
                Format::Csv | Format::Tsv => {
                    let sep = if self.format == Format::Csv { ',' } else { '\t' };
                    let cells: Vec<String> = r
                        .iter()
                        .zip(&self.kinds)
                        .map(|(v, k)| match v {
                            None => String::new(),
                            // An empty string is quoted: an empty field means NULL.
                            Some(x) if x.is_empty() => "\"\"".into(),
                            Some(x) => csv_field(&bool_text(x, *k), sep),
                        })
                        .collect();
                    s.push_str(&cells.join(&sep.to_string()));
                    s.push_str("\r\n");
                }
                Format::Json | Format::Jsonl => {
                    if self.format == Format::Json {
                        s.push_str(if self.rows == 0 { "\n  " } else { ",\n  " });
                    }
                    let fields: Vec<String> = self.columns.iter().enumerate().map(|(i, c)| format!("{}:{}", serde_json::Value::String(c.clone()), json_token(&r[i], self.kinds[i]))).collect();
                    s.push_str(&format!("{{{}}}", fields.join(",")));
                    if self.format == Format::Jsonl {
                        s.push('\n');
                    }
                }
                Format::Xml => {
                    s.push_str("  <row>\n");
                    for (i, c) in self.columns.iter().enumerate() {
                        let (open, close) = match xml_name(c) {
                            Some(n) => (format!("<{n}"), format!("</{n}>")),
                            None => (format!("<field name=\"{}\"", xml_escape(c)), "</field>".to_string()),
                        };
                        match &r[i] {
                            None if self.xsd.is_some() => s.push_str(&format!("    {open} xsi:nil=\"true\"/>\n")),
                            None => s.push_str(&format!("    {open} null=\"true\"/>\n")),
                            Some(v) => s.push_str(&format!("    {open}>{}{close}\n", xml_escape(&bool_text(v, self.kinds[i])))),
                        }
                    }
                    s.push_str("  </row>\n");
                }
                Format::Markdown => {
                    let cells: Vec<String> = r.iter().map(|v| v.as_deref().map(|x| x.replace('|', "\\|").replace('\n', " ")).unwrap_or_else(|| "NULL".into())).collect();
                    s.push_str(&format!("| {} |\n", cells.join(" | ")));
                }
                Format::SqlInsert => {
                    let cols = self.columns.iter().map(|c| ident(c, self.dialect)).collect::<Vec<_>>().join(", ");
                    let vals = r.iter().enumerate().map(|(i, v)| literal(v, &self.types[i], self.dialect)).collect::<Vec<_>>().join(", ");
                    s.push_str(&format!("INSERT INTO {} ({cols}) VALUES ({vals});\n", ident(&self.table, self.dialect)));
                }
            }
            self.rows += 1;
        }
        self.w(&s)
    }

    /// Raw text (DDL before the rows of a SQL script, comments).
    pub fn raw(&mut self, s: &str) -> Result<(), String> {
        self.w(s)
    }

    /// Copy a file's bytes into the output (a table exported on its own).
    pub fn append_file(&mut self, p: &Path) -> Result<(), String> {
        let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
        std::io::copy(&mut f, &mut self.out).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Flush only (the content was written through `raw`).
    pub fn end_quiet(mut self) -> Result<(), String> {
        self.out.flush().map_err(|e| e.to_string())
    }

    pub fn end(mut self) -> Result<u64, String> {
        match self.format {
            Format::Json => self.w(if self.rows == 0 { "]\n" } else { "\n]\n" })?,
            Format::Xml => self.w("</rows>\n")?,
            _ => {}
        }
        self.out.flush().map_err(|e| e.to_string())?;
        Ok(self.rows)
    }
}

fn csv_field(s: &str, sep: char) -> String {
    if s.contains(sep) || s.contains('"') || s.contains('\n') || s.contains('\r') || s.starts_with(' ') || s.ends_with(' ') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn bool_text(s: &str, k: ColKind) -> String {
    match (k, s) {
        (ColKind::Bool, "t" | "1" | "true" | "TRUE") => "true".into(),
        (ColKind::Bool, "f" | "0" | "false" | "FALSE") => "false".into(),
        _ => s.to_string(),
    }
}

fn json_token(v: &Option<String>, k: ColKind) -> String {
    match (v, k) {
        (None, _) => "null".into(),
        (Some(s), ColKind::Number) if plain_number(s) && !(s.len() > 1 && s.starts_with('0') && !s.starts_with("0.")) => s.clone(),
        (Some(s), ColKind::Bool) if matches!(bool_text(s, k).as_str(), "true" | "false") => bool_text(s, k),
        (Some(s), _) => serde_json::Value::String(s.clone()).to_string(),
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn xml_name(c: &str) -> Option<&str> {
    let mut ch = c.chars();
    let ok_first = ch.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_');
    (ok_first && ch.all(|x| x.is_ascii_alphanumeric() || x == '_' || x == '-') && !c.to_ascii_lowercase().starts_with("xml")).then_some(c)
}

// ---------------------------------------------------------------- reading

/// The format of a file to import, from its extension.
pub fn format_of(p: &Path) -> Option<Format> {
    Some(match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "csv" => Format::Csv,
        "tsv" | "tab" => Format::Tsv,
        "json" => Format::Json,
        "jsonl" | "ndjson" => Format::Jsonl,
        "xml" => Format::Xml,
        "sql" => Format::SqlInsert,
        _ => return None,
    })
}

/// One CSV record from `r` (fields may span lines inside quotes). `None` at the end.
/// A field is `None` when empty and unquoted (NULL), `Some("")` when `""`.
fn csv_record(r: &mut impl BufRead, sep: char) -> Result<Option<Vec<Option<String>>>, String> {
    let mut line = String::new();
    if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
        return Ok(None);
    }
    let mut fields = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut in_quotes = false;
    loop {
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if in_quotes {
                if c == '"' {
                    if chars.peek() == Some(&'"') {
                        chars.next();
                        cur.push('"');
                    } else {
                        in_quotes = false;
                    }
                } else {
                    cur.push(c);
                }
            } else if c == '"' && cur.is_empty() && !quoted {
                in_quotes = true;
                quoted = true;
            } else if c == sep {
                fields.push(if cur.is_empty() && !quoted { None } else { Some(std::mem::take(&mut cur)) });
                quoted = false;
            } else if c == '\r' || c == '\n' {
                // End of the line (outside quotes).
            } else {
                cur.push(c);
            }
        }
        if !in_quotes {
            break;
        }
        // A newline inside a quoted field: keep reading.
        line.clear();
        if r.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Err("a quoted field is not closed".into());
        }
    }
    fields.push(if cur.is_empty() && !quoted { None } else { Some(cur) });
    Ok(Some(fields))
}

/// A JSON value as cell text: strings unquoted, numbers verbatim, null → None.
fn json_cell(raw: &serde_json::value::RawValue) -> Result<Option<String>, String> {
    let t = raw.get().trim();
    Ok(match t.as_bytes().first() {
        Some(b'"') => Some(serde_json::from_str::<String>(t).map_err(|e| e.to_string())?),
        Some(b'n') if t == "null" => None,
        // Objects / arrays (JSON columns) are kept as JSON text.
        _ => Some(t.to_string()),
    })
}

/// Objects → (columns in first-seen order, rows).
fn json_objects<'a>(items: impl Iterator<Item = Result<Vec<(String, &'a serde_json::value::RawValue)>, String>>) -> Result<(Vec<String>, Rows), String> {
    let mut columns: Vec<String> = vec![];
    let mut objs = vec![];
    for o in items {
        let o = o?;
        for (k, _) in &o {
            if !columns.contains(k) {
                columns.push(k.clone());
            }
        }
        objs.push(o);
    }
    let mut rows = vec![];
    for o in objs {
        let mut r = vec![None; columns.len()];
        for (k, v) in o {
            let i = columns.iter().position(|c| *c == k).unwrap_or(0);
            r[i] = json_cell(v)?;
        }
        rows.push(r);
    }
    Ok((columns, rows))
}

/// The keys of a JSON object in file order, with their raw values.
fn object_entries(s: &str) -> Result<Vec<(String, &serde_json::value::RawValue)>, String> {
    // A map that keeps the file's key order.
    struct Ordered<'a>(Vec<(String, &'a serde_json::value::RawValue)>);
    impl<'de: 'a, 'a> serde::Deserialize<'de> for Ordered<'a> {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V<'a>(std::marker::PhantomData<&'a ()>);
            impl<'de: 'a, 'a> serde::de::Visitor<'de> for V<'a> {
                type Value = Ordered<'a>;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a JSON object (one row)")
                }
                fn visit_map<M: serde::de::MapAccess<'de>>(self, mut m: M) -> Result<Self::Value, M::Error> {
                    let mut v = vec![];
                    while let Some((k, val)) = m.next_entry::<String, &'de serde_json::value::RawValue>()? {
                        v.push((k, val));
                    }
                    Ok(Ordered(v))
                }
            }
            d.deserialize_map(V(std::marker::PhantomData))
        }
    }
    serde_json::from_str::<Ordered>(s).map(|o| o.0).map_err(|e| e.to_string())
}

/// Rows read from an XML file.
pub struct XmlRows {
    pub columns: Vec<String>,
    pub rows: Rows,
    /// `present[r][c]`: the row had that element / attribute.
    pub present: Vec<Vec<bool>>,
    /// `xsi:noNamespaceSchemaLocation` / `xsi:schemaLocation` of the root.
    pub schema: Option<String>,
}

const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// Rows of an XML file, whatever names it uses: kernway's
/// `<rows><row><COL>v</COL>…`, Oracle's `<ROWSET><ROW>…`, `<customers>
/// <customer id="1">…` (attributes are columns too), `<field name="…">` for
/// names that are not XML names. The rows are the repeated child element of
/// the first element that has them. NULL: `xsi:nil="true"` or `null="true"`.
pub fn xml_rows(text: &str) -> Result<XmlRows, String> {
    let doc = roxmltree::Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).map_err(|e| format!("not well-formed XML: {e}"))?;
    let root = doc.root_element();
    let schema = root.attribute((XSI, "noNamespaceSchemaLocation")).map(str::to_string).or_else(|| root.attribute((XSI, "schemaLocation")).and_then(|v| v.split_whitespace().nth(1)).map(str::to_string));
    // The container: the first element (breadth-first) whose element children
    // share one name and are records (no grandchildren beyond one level).
    fn elements<'a, 'i>(n: roxmltree::Node<'a, 'i>) -> Vec<roxmltree::Node<'a, 'i>> {
        n.children().filter(|c| c.is_element()).collect()
    }
    let is_record = |n: &roxmltree::Node| n.children().filter(|c| c.is_element()).all(|f| !f.children().any(|g| g.is_element()) || f.tag_name().name() == "field");
    let mut queue = vec![root];
    let mut container = None;
    while !queue.is_empty() {
        let mut next = vec![];
        for n in queue {
            let kids = elements(n);
            if let Some(first) = kids.first()
                && kids.iter().all(|k| k.tag_name().name() == first.tag_name().name())
                && kids.iter().all(is_record)
                && (kids.len() > 1 || first.children().any(|c| c.is_element()) || first.attributes().len() > 0)
            {
                container = Some(n);
                break;
            }
            next.extend(kids);
        }
        if container.is_some() {
            break;
        }
        queue = next;
    }
    let Some(container) = container else {
        return Ok(XmlRows { columns: vec![], rows: vec![], present: vec![], schema });
    };
    let mut columns: Vec<String> = vec![];
    let mut raw: Vec<Vec<(String, Option<String>)>> = vec![];
    for row in elements(container) {
        let mut r: Vec<(String, Option<String>)> = vec![];
        for a in row.attributes() {
            let ns = a.namespace();
            if ns == Some(XSI) || a.name() == "null" {
                continue;
            }
            r.push((a.name().to_string(), Some(a.value().to_string())));
        }
        for f in row.children().filter(|c| c.is_element()) {
            let name = if f.tag_name().name() == "field" { f.attribute("name").ok_or("<field> without name")?.to_string() } else { f.tag_name().name().to_string() };
            let null = f.attribute((XSI, "nil")) == Some("true") || f.attribute("null") == Some("true");
            // Text and CDATA, entities resolved.
            let value: String = f.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect();
            r.push((name, (!null).then_some(value)));
        }
        for (k, _) in &r {
            if !columns.contains(k) {
                columns.push(k.clone());
            }
        }
        raw.push(r);
    }
    let mut rows = vec![];
    let mut present = vec![];
    for r in raw {
        let mut v = vec![None; columns.len()];
        let mut p = vec![false; columns.len()];
        for (k, val) in r {
            let i = columns.iter().position(|c| *c == k).unwrap_or(0);
            v[i] = val;
            p[i] = true;
        }
        rows.push(v);
        present.push(p);
    }
    Ok(XmlRows { columns, rows, present, schema })
}

/// The schema an XML file names (relative to it), or `<stem>.xsd` beside it.
pub fn schema_for(xml: &Path, named: Option<&str>) -> Option<PathBuf> {
    let dir = xml.parent().unwrap_or(Path::new("."));
    if let Some(n) = named.filter(|n| !n.contains("://")) {
        let p = dir.join(n);
        if p.exists() {
            return Some(p);
        }
    }
    let beside = xml.with_extension("xsd");
    beside.exists().then_some(beside)
}

/// The separator of a CSV file: `,`, `;` (Excel in many locales), tab or
/// `|` — the one found most often in its first line, outside quotes.
pub fn sniff_separator(path: &Path) -> char {
    let Ok(f) = std::fs::File::open(path) else { return ',' };
    let mut line = String::new();
    let _ = BufReader::new(f).read_line(&mut line);
    let mut counts = [(',', 0usize), (';', 0), ('\t', 0), ('|', 0)];
    let mut quoted = false;
    for c in line.chars() {
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && let Some(e) = counts.iter_mut().find(|(s, _)| *s == c) {
            e.1 += 1;
        }
    }
    counts.iter().max_by_key(|(_, n)| *n).filter(|(_, n)| *n > 0).map(|(s, _)| *s).unwrap_or(',')
}

/// The rows of a JSON file: an array of objects, or an object holding one
/// (`{"customers": […]}`, `{"data": […], "total": 3}`).
fn json_items(text: &str) -> Result<Vec<&serde_json::value::RawValue>, String> {
    let t = text.trim_start_matches('\u{feff}');
    if let Ok(items) = serde_json::from_str::<Vec<&serde_json::value::RawValue>>(t) {
        return Ok(items);
    }
    let top = object_entries(t).map_err(|e| format!("not a JSON array of rows (or an object holding one): {e}"))?;
    let arrays: Vec<(String, Vec<&serde_json::value::RawValue>)> = top.iter().filter_map(|(k, v)| serde_json::from_str::<Vec<&serde_json::value::RawValue>>(v.get()).ok().map(|a| (k.clone(), a))).collect();
    let pick = arrays.iter().find(|(k, _)| ["rows", "data", "items", "records", "results"].contains(&k.to_ascii_lowercase().as_str())).or_else(|| (arrays.len() == 1).then(|| &arrays[0]));
    match pick {
        Some((_, a)) => Ok(a.clone()),
        None if arrays.is_empty() => Err("the JSON object holds no array of rows".into()),
        None => Err(format!("the JSON object holds several arrays ({}): which are the rows?", arrays.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

/// Read a data file in batches: `f(columns, rows)` per batch of ≤ `batch` rows.
/// CSV / TSV / JSON Lines are streamed; JSON and XML are read whole.
pub fn read_batches(path: &Path, format: Format, batch: usize, f: &mut BatchFn) -> Result<u64, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut r = BufReader::new(file);
    let mut total = 0u64;
    match format {
        Format::Csv | Format::Tsv => {
            let sep = if format == Format::Csv { sniff_separator(path) } else { '\t' };
            let mut header: Vec<String> = csv_record(&mut r, sep)?.ok_or("the file is empty")?.into_iter().map(|c| c.unwrap_or_default()).collect();
            // A UTF-8 byte order mark (Excel).
            if let Some(h) = header.first_mut() {
                *h = h.trim_start_matches('\u{feff}').to_string();
            }
            let mut buf = vec![];
            let mut line = 1u64;
            while let Some(mut rec) = csv_record(&mut r, sep).map_err(|e| format!("line {}: {e}", line + 1))? {
                line += 1;
                if rec.len() == 1 && rec[0].is_none() {
                    continue; // a blank line
                }
                rec.resize(header.len(), None);
                buf.push(rec);
                if buf.len() >= batch {
                    total += buf.len() as u64;
                    f(&header, std::mem::take(&mut buf))?;
                }
            }
            if !buf.is_empty() {
                total += buf.len() as u64;
                f(&header, buf)?;
            }
        }
        Format::Jsonl => {
            let mut columns: Vec<String> = vec![];
            let mut buf: Vec<Vec<(String, Option<String>)>> = vec![];
            let mut flush = |columns: &mut Vec<String>, buf: &mut Vec<Vec<(String, Option<String>)>>, total: &mut u64| -> Result<(), String> {
                let mut rows = vec![];
                for o in buf.drain(..) {
                    let mut r = vec![None; columns.len()];
                    for (k, v) in o {
                        if let Some(i) = columns.iter().position(|c| *c == k) {
                            r[i] = v;
                        }
                    }
                    rows.push(r);
                }
                *total += rows.len() as u64;
                f(columns, rows)
            };
            for (n, l) in r.lines().enumerate() {
                let l = l.map_err(|e| e.to_string())?;
                if l.trim().is_empty() {
                    continue;
                }
                let entries = object_entries(&l).map_err(|e| format!("line {}: {e}", n + 1))?;
                let mut o = vec![];
                for (k, v) in entries {
                    if !columns.contains(&k) {
                        if !buf.is_empty() {
                            // Columns are fixed per batch: send what came before.
                            flush(&mut columns, &mut buf, &mut total)?;
                        }
                        columns.push(k.clone());
                    }
                    o.push((k, json_cell(v)?));
                }
                buf.push(o);
                if buf.len() >= batch {
                    flush(&mut columns, &mut buf, &mut total)?;
                }
            }
            if !buf.is_empty() {
                flush(&mut columns, &mut buf, &mut total)?;
            }
        }
        Format::Json => {
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let items = json_items(&text)?;
            let (cols, rows) = json_objects(items.into_iter().map(|i| object_entries(i.get())))?;
            for chunk in rows.chunks(batch.max(1)) {
                total += chunk.len() as u64;
                f(&cols, chunk.to_vec())?;
            }
        }
        Format::Xml => {
            let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            let x = xml_rows(&text)?;
            // A schema named by the file (or beside it): checked before anything is used.
            if let Some(xsd) = schema_for(path, x.schema.as_deref()) {
                let schema = super::xsd::Schema::parse(&std::fs::read_to_string(&xsd).map_err(|e| format!("{}: {e}", xsd.display()))?).map_err(|e| format!("{}: {e}", xsd.display()))?;
                let problems = schema.check(&x.columns, &x.rows, &x.present, 1);
                if !problems.is_empty() {
                    let name = xsd.file_name().unwrap_or_default().to_string_lossy();
                    return Err(format!("the file does not match {name}:\n{}", problems.iter().take(20).cloned().collect::<Vec<_>>().join("\n")));
                }
            }
            let (cols, rows) = (x.columns, x.rows);
            for chunk in rows.chunks(batch.max(1)) {
                total += chunk.len() as u64;
                f(&cols, chunk.to_vec())?;
            }
        }
        Format::SqlInsert | Format::Markdown => return Err("not a data file (SQL scripts are run statement by statement)".into()),
    }
    Ok(total)
}

/// The first `n` rows of a data file (the import dialog's preview).
pub fn preview(path: &Path, format: Format, n: usize) -> Result<(Vec<String>, Rows), String> {
    let mut out: Option<(Vec<String>, Rows)> = None;
    let r = read_batches(path, format, n, &mut |c, rows| {
        if out.is_none() {
            out = Some((c.to_vec(), rows));
            // Stop reading: enough.
            return Err("\u{0}stop".into());
        }
        Ok(())
    });
    match (r, out) {
        (_, Some(o)) => Ok(o),
        (Ok(_), None) => Ok((vec![], vec![])),
        (Err(e), None) => Err(e),
    }
}

// ---------------------------------------------------------------- jobs

#[derive(Clone, Debug)]
pub struct ExportJob {
    pub tables: Vec<String>,
    pub format: Format,
    /// Folder for one file per table; for SQL with `one_file`, the file is `<dir>/<one_file>`.
    pub dir: PathBuf,
    pub one_file: Option<String>,
    pub ddl: bool,
    pub data: bool,
    /// Export this SELECT (every row, streamed) instead of the table; `tables`
    /// holds one name for the file / the INSERTs.
    pub query: Option<String>,
    /// XML: write `<name>.xsd` beside it, and point the XML at it.
    pub xsd: bool,
    /// XML: also transform it with this stylesheet (the result beside it,
    /// named by the stylesheet's output method: `<name>.html`…).
    pub xslt: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Exported {
    pub files: Vec<PathBuf>,
    /// (table, rows)
    pub tables: Vec<(String, u64)>,
    /// Tables that could not be exported, with why (the others still are).
    pub skipped: Vec<(String, String)>,
}

/// Export tables with a driver. `progress(table, rows so far)`.
pub fn export(d: &mut dyn Driver, dialect: Dialect, job: &ExportJob, progress: &dyn Fn(&str, u64)) -> Result<Exported, String> {
    std::fs::create_dir_all(&job.dir).map_err(|e| format!("{}: {e}", job.dir.display()))?;
    let mut done = Exported::default();
    let sql = job.format == Format::SqlInsert;
    let mut shared: Option<Writer<BufWriter<std::fs::File>>> = None;
    if let (true, Some(name)) = (sql, &job.one_file) {
        let p = job.dir.join(name);
        let f = std::fs::File::create(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        let mut w = Writer::new(BufWriter::new(f), Format::SqlInsert, "", dialect);
        w.raw(&format!("-- Exported by kernway studio: {} table(s)\n\n", job.tables.len()))?;
        shared = Some(w);
        done.files.push(p);
    }
    // A script that recreates tables: parents before children (foreign keys).
    let mut tables = job.tables.clone();
    if sql && job.ddl
        && let Ok(fks) = d.schema_fks()
    {
        tables = parents_first(&tables, &fks.iter().map(|f| (f.table.clone(), f.ref_table.clone())).collect::<Vec<_>>());
    }
    for t in &tables {
        match export_one(d, dialect, job, t, &mut shared, &mut done, progress) {
            Ok(n) => done.tables.push((t.clone(), n)),
            Err(e) => {
                // One table failing (nested-table storage, an object column the
                // driver cannot read…) does not stop the others.
                if let Some(w) = shared.as_mut() {
                    w.raw(&format!("-- skipped {t}: {}\n\n", e.replace('\n', " ")))?;
                }
                done.skipped.push((t.clone(), e));
            }
        }
    }
    if let Some(w) = shared {
        w.end()?;
    }
    Ok(done)
}

/// One table into the shared script or its own file. Returns its rows.
/// The table is written to a temporary file first (streamed, never held in
/// memory); only a table that exported completely reaches the output.
fn export_one(d: &mut dyn Driver, dialect: Dialect, job: &ExportJob, t: &str, shared: &mut Option<Writer<BufWriter<std::fs::File>>>, done: &mut Exported, progress: &dyn Fn(&str, u64)) -> Result<u64, String> {
    let sql = job.format == Format::SqlInsert;
    // Query columns whose type the driver did not give (guessed for the output).
    let (cols, unknown) = match &job.query {
        Some(q) => query_columns(d, q)?,
        None => {
            let info = super::TableInfo { schema: String::new(), name: t.to_string(), kind: "table".into() };
            let c = d.columns(&info)?;
            let n = c.len();
            (c, vec![false; n])
        }
    };
    if cols.is_empty() {
        return Err(if job.query.is_some() { "the query returns no columns (not a SELECT?)".into() } else { "no columns to read (not an ordinary table?)".into() });
    }
    let names: Vec<String> = cols.iter().map(|c| c.name.clone()).collect();
    let types: Vec<String> = cols.iter().map(|c| c.type_name.clone()).collect();
    let tmp = job.dir.join(format!(".{t}.part"));
    let f = std::fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let result = (|| -> Result<u64, String> {
        let mut pw = Writer::new(BufWriter::new(f), job.format, t, dialect);
        // The schema is written after the rows: columns of unknown type get
        // the type every one of their values has.
        let xsd = job.xsd && job.format == Format::Xml;
        if xsd {
            pw = pw.with_xsd(&format!("{t}.xsd"));
        }
        let mut seen: Vec<Seen> = vec![Seen::default(); cols.len()];
        if sql && job.ddl && job.query.is_none() {
            let ddl = d.ddl(t, "table").unwrap_or_else(|_| {
            // No stored DDL: built from the columns, keys and foreign keys.
            let det = d.table_details(t).ok();
            generic_ddl_keys(t, &cols, det.as_ref(), dialect)
        });
            let ddl = ddl.trim().trim_end_matches(';').trim_end_matches('/').trim();
            pw.raw(&format!("-- {t}\n{ddl};\n\n"))?;
        }
        pw.begin(&names, &types)?;
        let mut n = 0u64;
        if job.data {
            let select = match &job.query {
                Some(q) => q.trim().trim_end_matches(';').to_string(),
                None => format!("SELECT {} FROM {}", names.iter().map(|c| ident(c, dialect)).collect::<Vec<_>>().join(", "), ident(t, dialect)),
            };
            d.query_each(&select, 1000, &mut |rows| {
                if xsd {
                    for row in &rows {
                        for (i, v) in row.iter().enumerate() {
                            if let (Some(s), Some(v)) = (seen.get_mut(i), v) {
                                s.add(v);
                            }
                        }
                    }
                }
                pw.rows(&rows)?;
                n += rows.len() as u64;
                progress(t, n);
                Ok(())
            })?;
        }
        if sql {
            pw.raw("\n")?;
        }
        if xsd {
            let p = job.dir.join(format!("{t}.xsd"));
            let spec: Vec<(String, String, bool)> = cols.iter().zip(&seen).zip(&unknown).map(|((c, s), u)| (c.name.clone(), if *u || c.type_name.is_empty() { s.type_name().to_string() } else { c.type_name.clone() }, c.nullable)).collect();
            std::fs::write(&p, super::xsd::generate(t, &spec)).map_err(|e| format!("{}: {e}", p.display()))?;
            done.files.push(p);
        }
        if shared.is_some() {
            pw.end_quiet()?; // a shared script has no per-table end marker
        } else {
            pw.end()?;
        }
        Ok(n)
    })();
    let n = match result {
        Ok(n) => n,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    match shared.as_mut() {
        Some(w) => {
            let r = w.append_file(&tmp);
            let _ = std::fs::remove_file(&tmp);
            r?;
        }
        None => {
            let p = job.dir.join(format!("{t}.{}", job.format.extension()));
            std::fs::rename(&tmp, &p).map_err(|e| format!("{}: {e}", p.display()))?;
            done.files.push(p.clone());
            if let (Format::Xml, Some(x)) = (job.format, &job.xslt) {
                let ext = std::fs::read_to_string(x).map(|s| crate::xml::output_extension(&s)).unwrap_or("xml");
                let name = if ext == "xml" { format!("{t}.out.xml") } else { format!("{t}.{ext}") };
                let out = crate::xml::transform(&p, x, &[], &job.dir.join(name)).map_err(|(e, _)| format!("XSLT {}: {e}", x.display()))?;
                done.files.push(out.output);
            }
        }
    }
    Ok(n)
}

/// What the values of a column of unknown type looked like.
#[derive(Clone, Copy)]
struct Seen {
    any: bool,
    ints: bool,
    numbers: bool,
    dates: bool,
}

impl Default for Seen {
    fn default() -> Self {
        Seen { any: false, ints: true, numbers: true, dates: true }
    }
}

impl Seen {
    fn add(&mut self, v: &str) {
        self.any = true;
        // "007" is a code, not a number.
        let d = v.strip_prefix('-').unwrap_or(v);
        let n = plain_number(v) && !(d.len() > 1 && d.starts_with('0') && !d.starts_with("0."));
        self.numbers &= n;
        self.ints &= n && !v.contains('.');
        self.dates &= iso_date(v).is_some();
    }

    /// A database type name for the XSD: every value an integer → `bigint`…
    fn type_name(&self) -> &'static str {
        match self {
            Seen { any: false, .. } => "",
            Seen { ints: true, .. } => "bigint",
            Seen { numbers: true, .. } => "numeric",
            Seen { dates: true, .. } => "timestamp",
            _ => "",
        }
    }
}

/// The columns of a query (names, driver types or types guessed from the
/// first row), without reading its rows.
fn query_columns(d: &mut dyn Driver, q: &str) -> Result<(Vec<ColumnInfo>, Vec<bool>), String> {
    let rs = d.query(q.trim().trim_end_matches(';'), 1)?;
    let unknown = (0..rs.columns.len()).map(|i| rs.col_types.get(i).is_none_or(|t| t.is_empty())).collect();
    let cols = rs
        .columns
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let known = rs.col_types.get(i).cloned().filter(|t| !t.is_empty());
            let guess = || match rs.rows.first().and_then(|r| r.get(i)).cloned().flatten() {
                Some(v) if plain_number(&v) && !(v.len() > 1 && v.starts_with('0') && !v.starts_with("0.")) => "numeric".to_string(),
                _ => String::new(),
            };
            ColumnInfo { name: c.clone(), type_name: known.unwrap_or_else(guess), nullable: true }
        })
        .collect();
    Ok((cols, unknown))
}

/// Order tables so that every referenced table comes before the tables
/// referencing it (`edges`: (child, parent)); cycles keep their given order.
pub fn parents_first(tables: &[String], edges: &[(String, String)]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut visiting: Vec<String> = vec![];
    fn visit(t: &str, tables: &[String], edges: &[(String, String)], out: &mut Vec<String>, visiting: &mut Vec<String>) {
        if out.iter().any(|o| o.eq_ignore_ascii_case(t)) || visiting.iter().any(|v| v.eq_ignore_ascii_case(t)) {
            return;
        }
        visiting.push(t.to_string());
        for (c, p) in edges {
            if c.eq_ignore_ascii_case(t) && !p.eq_ignore_ascii_case(t)
                && let Some(parent) = tables.iter().find(|x| x.eq_ignore_ascii_case(p))
            {
                visit(parent, tables, edges, out, visiting);
            }
        }
        visiting.pop();
        out.push(t.to_string());
    }
    for t in tables {
        visit(t, tables, edges, &mut out, &mut visiting);
    }
    out
}

/// `CREATE TABLE` with the primary key and foreign keys of `details`.
pub fn generic_ddl_keys(table: &str, cols: &[ColumnInfo], details: Option<&super::TableDetails>, d: Dialect) -> String {
    let mut parts: Vec<String> = cols.iter().map(|c| format!("  {} {}{}", ident(&c.name, d), c.type_name, if c.nullable { "" } else { " NOT NULL" })).collect();
    if let Some(det) = details {
        let names = |v: &[String]| v.iter().map(|c| ident(c, d)).collect::<Vec<_>>().join(", ");
        if !det.pk.is_empty() {
            parts.push(format!("  PRIMARY KEY ({})", names(&det.pk)));
        }
        for f in &det.fks {
            parts.push(format!("  FOREIGN KEY ({}) REFERENCES {} ({})", names(&f.columns), ident(&f.ref_table, d), names(&f.ref_columns)));
        }
    }
    format!("CREATE TABLE {} (\n{}\n)", ident(table, d), parts.join(",\n"))
}

/// `CREATE TABLE` from the column list, when the database cannot give its DDL.
pub fn generic_ddl(table: &str, cols: &[ColumnInfo], d: Dialect) -> String {
    let body = cols.iter().map(|c| format!("  {} {}{}", ident(&c.name, d), c.type_name, if c.nullable { "" } else { " NOT NULL" })).collect::<Vec<_>>().join(",\n");
    format!("CREATE TABLE {} (\n{body}\n)", ident(table, d))
}

#[derive(Clone, Debug)]
pub struct ImportJob {
    pub table: String,
    pub path: PathBuf,
    pub format: Format,
    /// File column → table column (by name); empty = same names (case-insensitive).
    pub mapping: Vec<(String, String)>,
    /// Delete the table's rows first.
    pub truncate: bool,
    /// The session's auto-commit setting, restored afterwards.
    pub auto_commit: bool,
    /// A restore: drop these tables first (children before parents), errors ignored.
    pub drop_tables: Vec<String>,
    /// XML of another shape: turned into rows by this stylesheet first.
    pub xslt: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Imported {
    pub rows: u64,
    /// File columns not imported (no table column).
    pub skipped_columns: Vec<String>,
    pub statements: u64,
}

/// Import a file into a table in one transaction (rolled back on error).
pub fn import(d: &mut dyn Driver, dialect: Dialect, job: &ImportJob, progress: &dyn Fn(u64)) -> Result<Imported, String> {
    let tx = d.set_auto_commit(false).is_ok();
    let r = import_rows(d, dialect, job, progress);
    match &r {
        Ok(_) if tx => d.commit()?,
        Err(_) if tx => {
            let _ = d.rollback();
        }
        _ => {}
    }
    if tx {
        let _ = d.set_auto_commit(job.auto_commit);
    }
    r
}

fn import_rows(d: &mut dyn Driver, dialect: Dialect, job: &ImportJob, progress: &dyn Fn(u64)) -> Result<Imported, String> {
    let mut out = Imported::default();
    for t in &job.drop_tables {
        // A table that is not there is fine.
        let _ = d.query(&format!("DROP TABLE {}", ident(t, dialect)), 1);
    }
    if job.truncate {
        d.query(&format!("DELETE FROM {}", ident(&job.table, dialect)), 1)?;
    }
    if job.format == Format::SqlInsert {
        // A script: every statement, in order.
        let text = std::fs::read_to_string(&job.path).map_err(|e| e.to_string())?;
        for s in super::split_script(&text, dialect) {
            d.query(&s.text, 1).map_err(|e| format!("line {}: {e}", s.line))?;
            out.statements += 1;
            progress(out.statements);
        }
        return Ok(out);
    }
    let info = super::TableInfo { schema: String::new(), name: job.table.clone(), kind: "table".into() };
    let cols = d.columns(&info)?;
    if cols.is_empty() {
        return Err(format!("{}: no columns (does the table exist?)", job.table));
    }
    d.prepare_import()?;
    let mut first_row = 1u64;
    let path = match (&job.xslt, job.format) {
        (Some(x), Format::Xml) => through_xslt(&job.path, x)?,
        _ => job.path.clone(),
    };
    read_batches(&path, job.format, 200, &mut |src_cols, rows| {
        // File column index → table column, for this batch's columns.
        let mut targets: Vec<(usize, ColumnInfo)> = vec![];
        for (i, c) in src_cols.iter().enumerate() {
            let want = if job.mapping.is_empty() { Some(c.as_str()) } else { job.mapping.iter().find(|(f, _)| f == c).map(|(_, t)| t.as_str()) };
            match want.and_then(|w| cols.iter().find(|tc| tc.name.eq_ignore_ascii_case(w))) {
                Some(tc) => targets.push((i, tc.clone())),
                None => {
                    if !out.skipped_columns.contains(c) {
                        out.skipped_columns.push(c.clone());
                    }
                }
            }
        }
        if targets.is_empty() {
            return Err(format!("no column of the file matches a column of {}", job.table));
        }
        let tcols: Vec<ColumnInfo> = targets.iter().map(|(_, c)| c.clone()).collect();
        let mapped: Rows = rows.iter().map(|r| targets.iter().map(|(i, _)| r.get(*i).cloned().flatten()).collect()).collect();
        let n = mapped.len() as u64;
        d.insert_rows(&job.table, &tcols, &mapped, dialect).map_err(|e| format!("rows {first_row}–{}: {e}", first_row + n - 1))?;
        first_row += n;
        out.rows += n;
        progress(out.rows);
        Ok(())
    })?;
    Ok(out)
}

/// The tables a script creates (`CREATE TABLE name`), in order.
pub fn script_tables(text: &str, dialect: Dialect) -> Vec<String> {
    let mut out = vec![];
    for s in super::split_script(text, dialect) {
        // Leading comments (`-- …` lines, `/* … */`) are not the statement.
        let mut body = s.text.trim_start();
        loop {
            if body.starts_with("--") || body.starts_with('#') {
                body = body.split_once('\n').map(|(_, r)| r).unwrap_or("").trim_start();
            } else if body.starts_with("/*") {
                body = body.split_once("*/").map(|(_, r)| r).unwrap_or("").trim_start();
            } else {
                break;
            }
        }
        let words: Vec<&str> = body.split_whitespace().take(6).collect();
        let up: Vec<String> = words.iter().map(|w| w.to_ascii_uppercase()).collect();
        // CREATE [GLOBAL|LOCAL] [TEMPORARY|TEMP|UNLOGGED] TABLE name
        if up.first().map(String::as_str) != Some("CREATE") {
            continue;
        }
        let mut at = 1;
        while up.get(at).is_some_and(|w| ["GLOBAL", "LOCAL", "TEMPORARY", "TEMP", "UNLOGGED"].contains(&w.as_str())) {
            at += 1;
        }
        if up.get(at).map(String::as_str) != Some("TABLE") {
            continue;
        }
        let at = at + 1;
        let at = if up.get(at).is_some_and(|w| w == "IF") { at + 3 } else { at };
        if let Some(n) = words.get(at) {
            let n = n.split('(').next().unwrap_or(n);
            let n = n.rsplit('.').next().unwrap_or(n).trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']');
            if !n.is_empty() {
                out.push(n.to_string());
            }
        }
    }
    out
}

/// An XML file of another shape turned into rows by a stylesheet (a
/// temporary file, for reading).
pub fn through_xslt(xml: &Path, xslt: &Path) -> Result<PathBuf, String> {
    let out = std::env::temp_dir().join(format!("kernway-xslt-{}-{}.xml", std::process::id(), crate::ssh::content_hash(xml.as_os_str().as_encoded_bytes())));
    crate::xml::transform(xml, xslt, &[], &out).map(|t| t.output).map_err(|(e, m)| {
        let lines: Vec<String> = m.iter().filter(|p| p.line > 0).map(|p| format!("{}:{} {}", p.file.file_name().unwrap_or_default().to_string_lossy(), p.line, p.message)).collect();
        format!("XSLT {}: {e}{}", xslt.display(), if lines.is_empty() { String::new() } else { format!("\n{}", lines.join("\n")) })
    })
}

/// Multi-row `INSERT … VALUES (…), (…)` with literals (MySQL, PostgreSQL…).
pub fn insert_values_sql(table: &str, cols: &[ColumnInfo], rows: &[Vec<Option<String>>], d: Dialect) -> String {
    let names = cols.iter().map(|c| ident(&c.name, d)).collect::<Vec<_>>().join(", ");
    let vals = rows.iter().map(|r| format!("({})", r.iter().zip(cols).map(|(v, c)| literal(v, &c.type_name, d)).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join(",\n");
    format!("INSERT INTO {} ({names}) VALUES\n{vals}", ident(table, d))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tricky() -> (Vec<String>, Vec<String>, Rows) {
        let cols = vec!["ID".into(), "NAME".into(), "NOTE".into(), "PRICE".into(), "CREATED".into(), "ACTIVE".into()];
        let types = vec!["NUMBER".into(), "VARCHAR2(50)".into(), "VARCHAR2(200)".into(), "NUMBER(12,2)".into(), "DATE".into(), "BOOLEAN".into()];
        let rows = vec![
            vec![Some("1".into()), Some("Trần Văn Ánh".into()), Some("line1\nline2, \"quoted\"".into()), Some("12.50".into()), Some("2026-11-27 10:00:00".into()), Some("true".into())],
            vec![Some("2".into()), Some("".into()), None, Some("12345678901234567890.10".into()), None, Some("false".into())],
            vec![Some("3".into()), Some(" padded ".into()), Some("<tag> & 'apos' \\ back".into()), Some("-0.5".into()), Some("2026-01-02 03:04:05".into()), None],
        ];
        (cols, types, rows)
    }

    /// Export in every format, read it back: the same rows.
    #[test]
    fn every_format_round_trips() {
        let (cols, types, rows) = tricky();
        let dir = std::env::temp_dir().join(format!("kw-transfer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in [Format::Csv, Format::Tsv, Format::Json, Format::Jsonl, Format::Xml] {
            let p = dir.join(format!("t.{}", f.extension()));
            let mut w = Writer::new(std::fs::File::create(&p).unwrap(), f, "T", Dialect::Oracle);
            w.begin(&cols, &types).unwrap();
            w.rows(&rows[..1].to_vec()).unwrap();
            w.rows(&rows[1..].to_vec()).unwrap();
            assert_eq!(w.end().unwrap(), 3);
            let mut got_cols = vec![];
            let mut got: Rows = vec![];
            let n = read_batches(&p, f, 2, &mut |c, r| {
                got_cols = c.to_vec();
                got.extend(r);
                Ok(())
            })
            .unwrap();
            assert_eq!(n, 3, "{f:?}");
            assert_eq!(got_cols, cols, "{f:?}");
            assert_eq!(got, rows, "{f:?}: {}", std::fs::read_to_string(&p).unwrap());
            assert_eq!(format_of(&p), Some(f));
        }
        let (pc, pr) = preview(&dir.join("t.csv"), Format::Csv, 2).unwrap();
        assert_eq!((pc.len(), pr.len()), (6, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sql_literals_by_type_and_dialect() {
        let (cols, types, rows) = tricky();
        let mut buf = vec![];
        let mut w = Writer::new(&mut buf, Format::SqlInsert, "orders", Dialect::Oracle);
        w.begin(&cols, &types).unwrap();
        w.rows(&rows).unwrap();
        w.end().unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("VALUES (1, 'Trần Văn Ánh', 'line1\nline2, \"quoted\"', 12.50, TIMESTAMP '2026-11-27 10:00:00', 1);"), "{s}");
        assert!(s.contains("12345678901234567890.10, NULL, 0"), "{s}");
        assert!(s.contains("'<tag> & ''apos'' \\ back'"), "Oracle keeps backslashes: {s}");
        assert_eq!(quote_str("a\\b'c", Dialect::MySql), "'a\\\\b''c'");
        let long = format!("{}'{}", "é".repeat(2500), "x".repeat(10));
        let q = quote_str(&long, Dialect::Oracle);
        assert!(q.starts_with("TO_CLOB('") && q.matches(" || ").count() >= 1, "split");
        assert!(q.split(" || ").all(|p| p.len() < 4000), "every piece under 4000 bytes");
        assert_eq!(ident("order lines", Dialect::MySql), "`order lines`");
        assert_eq!(ident("name", Dialect::Oracle), "\"name\"", "lower case needs quotes in Oracle");
        assert_eq!(ident("NAME", Dialect::Oracle), "NAME");
        assert_eq!(literal(&Some("2026-11-27".into()), "date", Dialect::MySql), "DATE '2026-11-27'");
        assert_eq!(literal(&Some("007".into()), "varchar(10)", Dialect::MySql), "'007'");
        assert_eq!(kind_of_type("NUMBER(10,2)"), ColKind::Number);
        assert_eq!(kind_of_type("interval day to second"), ColKind::Text);
    }

    #[test]
    fn parents_come_first() {
        let t = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let e = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        let order = parents_first(&t(&["ORDER_LINES", "ORDERS", "CUSTOMERS", "AUDIT"]), &e(&[("ORDERS", "CUSTOMERS"), ("ORDER_LINES", "ORDERS"), ("ORDER_LINES", "PRODUCTS"), ("AUDIT", "AUDIT")]));
        assert_eq!(order, t(&["CUSTOMERS", "ORDERS", "ORDER_LINES", "AUDIT"]), "parents first; outside tables and self-references ignored");
        // A cycle does not loop.
        assert_eq!(parents_first(&t(&["A", "B"]), &e(&[("A", "B"), ("B", "A")])).len(), 2);
    }

    #[test]
    fn csv_quirks() {
        let csv = "\u{feff}a,b,c\r\n1,,\"\"\r\n\r\n\"x\"\"y\",\"multi\nline\",3\n";
        let p = std::env::temp_dir().join(format!("kw-csv-{}.csv", std::process::id()));
        std::fs::write(&p, csv).unwrap();
        let mut got = vec![];
        read_batches(&p, Format::Csv, 10, &mut |c, r| {
            assert_eq!(c, ["a", "b", "c"], "BOM removed");
            got.extend(r);
            Ok(())
        })
        .unwrap();
        assert_eq!(got, vec![vec![Some("1".into()), None, Some("".into())], vec![Some("x\"y".into()), Some("multi\nline".into()), Some("3".into())]]);
        let _ = std::fs::remove_file(p);
    }

    // ------------------------------------------------ files from elsewhere

    fn read(name: &str, text: &str, f: Format) -> Result<(Vec<String>, Rows), String> {
        let dir = std::env::temp_dir().join(format!("kw-parse-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        let mut cols = vec![];
        let mut rows = vec![];
        let r = read_batches(&p, f, 2, &mut |c, b| {
            cols = c.to_vec();
            rows.extend(b);
            Ok(())
        });
        let _ = std::fs::remove_dir_all(&dir);
        r.map(|_| (cols, rows))
    }

    fn s(v: &str) -> Option<String> {
        Some(v.to_string())
    }

    #[test]
    fn csv_from_excel_and_friends() {
        // Excel (many locales): BOM, `;`, CRLF, a quoted `;`, a line break in a cell, Vietnamese.
        let (c, r) = read("x.csv", "\u{feff}Mã;Tên;Ghi chú\r\n1;Nguyễn Văn A;\"a;b\"\r\n2;\"Trần \"\"Bé\"\"\";\"dòng 1\r\ndòng 2\"\r\n3;;\"\"\r\n", Format::Csv).unwrap();
        assert_eq!(c, ["Mã", "Tên", "Ghi chú"]);
        assert_eq!(r, vec![vec![s("1"), s("Nguyễn Văn A"), s("a;b")], vec![s("2"), s("Trần \"Bé\""), s("dòng 1\r\ndòng 2")], vec![s("3"), None, s("")]]);
        // Pipes; a last line without a newline; a short row gets NULLs.
        let (c, r) = read("p.csv", "a|b|c\n1|2|3\n4|5", Format::Csv).unwrap();
        assert_eq!((c.len(), r[1].clone()), (3, vec![s("4"), s("5"), None]));
        // Commas still win when they are the separator.
        let (c, _) = read("c.csv", "id,\"name; full\",x\n1,a,b\n", Format::Csv).unwrap();
        assert_eq!(c, ["id", "name; full", "x"]);
        // An unclosed quote is reported with its line.
        let e = read("bad.csv", "a,b\n1,\"open\n2,3\n", Format::Csv).unwrap_err();
        assert!(e.contains("line 2") && e.contains("not closed"), "{e}");
    }

    #[test]
    fn json_shapes_found_in_the_wild() {
        // An API answer: rows inside an object, with other fields around.
        let (c, r) = read("w.json", r#"{"total": 2, "data": [{"id": 1, "price": 12345678901234567890.125, "tags": ["a","b"], "addr": {"city": "Huế"}}, {"id": 2, "name": "café", "price": null}]}"#, Format::Json).unwrap();
        assert_eq!(c, ["id", "price", "tags", "addr", "name"]);
        assert_eq!(r[0], vec![s("1"), s("12345678901234567890.125"), s(r#"["a","b"]"#), s(r#"{"city": "Huế"}"#), None], "numbers as written; nested values as JSON");
        assert_eq!(r[1], vec![s("2"), None, None, None, s("café")]);
        let (_, r) = read("one.json", r#"{"customers": [{"id": 7}]}"#, Format::Json).unwrap();
        assert_eq!(r, vec![vec![s("7")]]);
        let e = read("two.json", r#"{"a": [{"id": 1}], "b": [{"id": 2}]}"#, Format::Json).unwrap_err();
        assert!(e.contains("several arrays (a, b)"), "{e}");
        assert!(read("bad.json", "[{\"id\": 1},", Format::Json).is_err());
        // JSON Lines with blank lines and CRLF.
        let (_, r) = read("l.jsonl", "{\"id\":1}\r\n\r\n{\"id\":2,\"x\":true}\r\n", Format::Jsonl).unwrap();
        assert_eq!(r.len(), 2);
    }

    #[test]
    fn xml_shapes_found_in_the_wild() {
        // Oracle SQL Developer: ROWSET / ROW, upper case, a comment, an entity, CDATA.
        let ora = "<?xml version='1.0' encoding='UTF-8'?>\n<!-- exported -->\n<ROWSET>\n <ROW>\n  <ID>1</ID>\n  <NAME>A &amp; B &#xE9;</NAME>\n  <NOTE><![CDATA[<b>bold</b>]]></NOTE>\n </ROW>\n <ROW>\n  <ID>2</ID>\n  <NAME/>\n </ROW>\n</ROWSET>\n";
        let (c, r) = read("o.xml", ora, Format::Xml).unwrap();
        assert_eq!(c, ["ID", "NAME", "NOTE"]);
        assert_eq!(r, vec![vec![s("1"), s("A & B é"), s("<b>bold</b>")], vec![s("2"), s(""), None]]);
        // Records as attributes, a namespace, a wrapper element, xsi:nil.
        let attrs = r#"<export xmlns="urn:shop" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><meta><by>me</by></meta><customers><customer id="1" tier="gold"><email>a@x</email></customer><customer id="2"><email xsi:nil="true"/></customer></customers></export>"#;
        let (c, r) = read("a.xml", attrs, Format::Xml).unwrap();
        assert_eq!(c, ["id", "tier", "email"]);
        assert_eq!(r, vec![vec![s("1"), s("gold"), s("a@x")], vec![s("2"), None, None]]);
        // kernway's own: <field name="…"> for names that are not XML names, null="true".
        let kw = "<rows><row><field name=\"order id\">5</field><TOTAL null=\"true\"/></row></rows>";
        let (c, r) = read("k.xml", kw, Format::Xml).unwrap();
        assert_eq!((c, r), (vec!["order id".to_string(), "TOTAL".to_string()], vec![vec![s("5"), None]]));
        // Not well-formed: said so, with where.
        let e = read("bad.xml", "<rows><row><A>1</B></row></rows>", Format::Xml).unwrap_err();
        assert!(e.contains("not well-formed XML"), "{e}");
    }

    #[test]
    fn xml_is_checked_against_its_schema() {
        let dir = std::env::temp_dir().join(format!("kw-xsd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cols = vec![("ID".to_string(), "integer".to_string(), false), ("PRICE".to_string(), "numeric(10,2)".to_string(), true)];
        std::fs::write(dir.join("orders.xsd"), crate::db::xsd::generate("orders", &cols)).unwrap();
        // Our own export points at it and validates.
        let mut w = Writer::new(Vec::new(), Format::Xml, "orders", Dialect::Postgres).with_xsd("orders.xsd");
        w.begin(&["ID".into(), "PRICE".into()], &["integer".into(), "numeric(10,2)".into()]).unwrap();
        w.rows(&vec![vec![s("1"), None], vec![s("2"), s("9.50")]]).unwrap();
        let mut buf = Vec::new();
        std::mem::swap(&mut buf, &mut w.out);
        let mut text = String::from_utf8(buf).unwrap();
        text.push_str("</rows>\n");
        assert!(text.contains("xsi:noNamespaceSchemaLocation=\"orders.xsd\"") && text.contains("<PRICE xsi:nil=\"true\"/>"), "{text}");
        std::fs::write(dir.join("ok.xml"), &text).unwrap();
        let mut n = 0;
        read_batches(&dir.join("ok.xml"), Format::Xml, 10, &mut |_, r| {
            n += r.len();
            Ok(())
        })
        .unwrap();
        assert_eq!(n, 2);
        // A wrong value: nothing is read, every problem is told.
        std::fs::write(dir.join("bad.xml"), text.replace("<PRICE>9.50</PRICE>", "<PRICE>9,50</PRICE>").replace("<ID>1</ID>", "<ID xsi:nil=\"true\"/>")).unwrap();
        let e = read_batches(&dir.join("bad.xml"), Format::Xml, 10, &mut |_, _| panic!("no rows when invalid")).unwrap_err();
        assert!(e.contains("does not match orders.xsd") && e.contains("row 1: <ID> is NULL") && e.contains("row 2: <PRICE> '9,50' is not a decimal number"), "{e}");
        // `<name>.xsd` beside a file that does not name it is used too.
        std::fs::write(dir.join("orders.xml"), "<rows><row><ID>x</ID></row></rows>").unwrap();
        let e = read_batches(&dir.join("orders.xml"), Format::Xml, 10, &mut |_, _| Ok(())).unwrap_err();
        assert!(e.contains("'x' is not an integer"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_script_names_the_tables_it_creates() {
        let sql = "-- backup\n/* made by hand */\nCREATE TABLE \"CUSTOMERS\" (\n id int\n);\nINSERT INTO CUSTOMERS VALUES (1);\ncreate table if not exists shop.orders(id int);\nCREATE GLOBAL TEMPORARY TABLE tmp_x (a int);\nCREATE INDEX i ON orders(id);\n";
        assert_eq!(script_tables(sql, Dialect::Postgres), ["CUSTOMERS", "orders", "tmp_x"]);
    }

}
