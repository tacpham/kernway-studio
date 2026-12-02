//! Export a result set as CSV, TSV, JSON, JSON Lines, XML, Markdown or SQL
//! `INSERT`s — **typed**: numbers stay numbers, NULL becomes `null` / empty /
//! `NULL`, booleans stay booleans, and values that only look numeric
//! (`"007"`, `"1e5"` in a text column) stay strings.
//!
//! Column types come from the driver when it knows them (PostgreSQL type
//! OIDs) and are otherwise inferred from the values.

use super::ResultSet;
use serde_json::Value as J;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Tsv,
    Json,
    Jsonl,
    Xml,
    Markdown,
    SqlInsert,
}

impl Format {
    pub const ALL: [Format; 7] = [Format::Csv, Format::Tsv, Format::Json, Format::Jsonl, Format::Xml, Format::Markdown, Format::SqlInsert];
    pub fn label(self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Tsv => "TSV",
            Format::Json => "JSON",
            Format::Jsonl => "JSON Lines",
            Format::Xml => "XML",
            Format::Markdown => "Markdown",
            Format::SqlInsert => "SQL INSERT",
        }
    }
    pub fn extension(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Tsv => "tsv",
            Format::Json => "json",
            Format::Jsonl => "jsonl",
            Format::Xml => "xml",
            Format::Markdown => "md",
            Format::SqlInsert => "sql",
        }
    }
    pub fn parse(s: &str) -> Option<Format> {
        Some(match s.to_ascii_lowercase().as_str() {
            "csv" => Format::Csv,
            "tsv" => Format::Tsv,
            "json" => Format::Json,
            "jsonl" | "ndjson" | "json lines" => Format::Jsonl,
            "xml" => Format::Xml,
            "md" | "markdown" => Format::Markdown,
            "sql" | "insert" | "sql insert" => Format::SqlInsert,
            _ => return None,
        })
    }
}

/// What a column holds, for typed output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColKind {
    Number,
    Bool,
    Text,
}

/// Kinds from the driver's type names (`int4`, `numeric`, `bool`…) or, when
/// unknown, from the values (every non-NULL value a plain number → Number).
pub fn column_kinds(rs: &ResultSet) -> Vec<ColKind> {
    (0..rs.columns.len())
        .map(|c| {
            if let Some(t) = rs.col_types.get(c).filter(|t| !t.is_empty()) {
                let t = t.to_ascii_lowercase();
                if ["int", "float", "numeric", "decimal", "double", "real", "serial", "money"].iter().any(|k| t.contains(k)) && t != "interval" {
                    return ColKind::Number;
                }
                if t == "bool" || t == "boolean" {
                    return ColKind::Bool;
                }
                return ColKind::Text;
            }
            let mut vals = rs.rows.iter().filter_map(|r| r[c].as_deref()).peekable();
            if vals.peek().is_some() && vals.all(plain_number) { ColKind::Number } else { ColKind::Text }
        })
        .collect()
}

/// `-12`, `3.5` — but not `007`, `1e5`, `+1`, `.5` (those stay text).
fn plain_number(s: &str) -> bool {
    let d = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = d.split_once('.').unwrap_or((d, ""));
    !int.is_empty()
        && int.bytes().all(|b| b.is_ascii_digit())
        && (int == "0" || !int.starts_with('0'))
        && frac.bytes().all(|b| b.is_ascii_digit())
        && (!d.contains('.') || !frac.is_empty())
}

/// A JSON value written as text: numbers **verbatim** (no float rounding —
/// `116.10` and 30-digit NUMERICs stay exact), booleans, null, strings.
fn json_token(v: &Option<String>, k: ColKind) -> String {
    match (v, k) {
        (None, _) => "null".into(),
        (Some(s), ColKind::Number) if serde_json::from_str::<serde_json::Number>(s).is_ok() => s.clone(),
        (Some(s), ColKind::Bool) if bool_of(s).is_some() => bool_of(s).unwrap().to_string(),
        (Some(s), _) => J::String(s.clone()).to_string(),
    }
}

/// PostgreSQL `t`/`f`, `true`/`false`, `1`/`0`.
fn bool_of(s: &str) -> Option<bool> {
    match s {
        "t" | "true" | "TRUE" | "1" => Some(true),
        "f" | "false" | "FALSE" | "0" => Some(false),
        _ => None,
    }
}

/// A cell as text for CSV / XML / Markdown: booleans normalised.
fn text_of(s: &str, k: ColKind) -> String {
    match (k, bool_of(s)) {
        (ColKind::Bool, Some(b)) => b.to_string(),
        _ => s.to_string(),
    }
}

/// One row as a JSON object, keys in column order.
fn json_object(columns: &[String], row: &[Option<String>], kinds: &[ColKind], pretty: bool) -> String {
    let fields: Vec<String> = columns.iter().enumerate().map(|(i, c)| format!("{}:{}{}", J::String(c.clone()), if pretty { " " } else { "" }, json_token(&row[i], kinds[i]))).collect();
    if pretty { format!("  {{\n    {}\n  }}", fields.join(",\n    ")) } else { format!("{{{}}}", fields.join(",")) }
}

fn csv_field(s: &str, sep: char) -> String {
    if s.contains(sep) || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A valid XML element name for a column (else `<field name="…">`).
fn xml_name(c: &str) -> Option<&str> {
    let mut ch = c.chars();
    let ok_first = ch.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_');
    (ok_first && ch.all(|x| x.is_ascii_alphanumeric() || x == '_' || x == '-') && !c.to_ascii_lowercase().starts_with("xml")).then_some(c)
}

/// Render `rs` in `format`. `table` names the target of SQL INSERTs.
pub fn export(rs: &ResultSet, format: Format, table: &str) -> String {
    let kinds = column_kinds(rs);
    let mut out = String::new();
    match format {
        Format::Csv | Format::Tsv => {
            let sep = if format == Format::Csv { ',' } else { '\t' };
            out.push_str(&rs.columns.iter().map(|c| csv_field(c, sep)).collect::<Vec<_>>().join(&sep.to_string()));
            out.push_str("\r\n");
            for r in &rs.rows {
                out.push_str(&r.iter().zip(&kinds).map(|(v, k)| v.as_deref().map(|s| csv_field(&text_of(s, *k), sep)).unwrap_or_default()).collect::<Vec<_>>().join(&sep.to_string()));
                out.push_str("\r\n");
            }
        }
        Format::Json => {
            let objs: Vec<String> = rs.rows.iter().map(|r| json_object(&rs.columns, r, &kinds, true)).collect();
            out = if objs.is_empty() { "[]\n".into() } else { format!("[\n{}\n]\n", objs.join(",\n")) };
        }
        Format::Jsonl => {
            for r in &rs.rows {
                out.push_str(&json_object(&rs.columns, r, &kinds, false));
                out.push('\n');
            }
        }
        Format::Xml => {
            out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rows>\n");
            for r in &rs.rows {
                out.push_str("  <row>\n");
                for (i, c) in rs.columns.iter().enumerate() {
                    let (open, close) = match xml_name(c) {
                        Some(n) => (format!("<{n}"), format!("</{n}>")),
                        None => (format!("<field name=\"{}\"", xml_escape(c)), "</field>".to_string()),
                    };
                    match &r[i] {
                        None => out.push_str(&format!("    {open} null=\"true\"/>\n")),
                        Some(v) => out.push_str(&format!("    {open}>{}{close}\n", xml_escape(&text_of(v, kinds[i])))),
                    }
                }
                out.push_str("  </row>\n");
            }
            out.push_str("</rows>\n");
        }
        Format::Markdown => {
            let cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");
            out.push_str(&format!("| {} |\n", rs.columns.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | ")));
            out.push_str(&format!("|{}\n", kinds.iter().map(|k| if *k == ColKind::Number { "---:|" } else { "---|" }).collect::<String>()));
            for r in &rs.rows {
                out.push_str(&format!("| {} |\n", r.iter().zip(&kinds).map(|(v, k)| v.as_deref().map(|s| cell(&text_of(s, *k))).unwrap_or_else(|| "NULL".into())).collect::<Vec<_>>().join(" | ")));
            }
        }
        Format::SqlInsert => {
            let cols = rs.columns.join(", ");
            for r in &rs.rows {
                let vals: Vec<String> = r
                    .iter()
                    .zip(&kinds)
                    .map(|(v, k)| match (v, k) {
                        (None, _) => "NULL".into(),
                        (Some(s), ColKind::Number) if plain_number(s) || s.parse::<f64>().is_ok() => s.clone(),
                        (Some(s), ColKind::Bool) => if matches!(s.as_str(), "t" | "true" | "1") { "TRUE" } else { "FALSE" }.into(),
                        (Some(s), _) => format!("'{}'", s.replace('\'', "''")),
                    })
                    .collect();
                out.push_str(&format!("INSERT INTO {table} ({cols}) VALUES ({});\n", vals.join(", ")));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rs() -> ResultSet {
        ResultSet {
            columns: vec!["id".into(), "name".into(), "code".into(), "active".into()],
            col_types: vec![String::new(), String::new(), String::new(), "bool".into()],
            rows: vec![
                vec![Some("1".into()), Some("Alice, \"A\"".into()), Some("007".into()), Some("t".into())],
                vec![Some("2".into()), None, Some("12".into()), Some("f".into())],
            ],
            ..Default::default()
        }
    }

    #[test]
    fn typed_formats() {
        let r = rs();
        assert_eq!(column_kinds(&r), [ColKind::Number, ColKind::Text, ColKind::Text, ColKind::Bool], "\"007\" keeps code a text column");
        let csv = export(&r, Format::Csv, "t");
        assert_eq!(csv, "id,name,code,active\r\n1,\"Alice, \"\"A\"\"\",007,true\r\n2,,12,false\r\n");
        let jl = export(&r, Format::Jsonl, "t");
        assert!(jl.starts_with(r#"{"id":1,"name":"Alice, \"A\"","code":"007","active":true}"#), "column order kept: {jl}");
        // Big NUMERICs are written verbatim, not rounded through f64.
        let big = ResultSet { columns: vec!["n".into()], col_types: vec!["numeric".into()], rows: vec![vec![Some("12345678901234567890.10".into())]], ..Default::default() };
        assert_eq!(export(&big, Format::Jsonl, "t"), "{\"n\":12345678901234567890.10}\n");
        let json: J = serde_json::from_str(&export(&r, Format::Json, "t")).unwrap();
        assert_eq!(json[0]["id"], 1);
        assert_eq!(json[0]["code"], "007");
        assert_eq!(json[0]["active"], true);
        assert_eq!(json[1]["name"], J::Null);
        assert_eq!(export(&r, Format::Jsonl, "t").lines().count(), 2);
        let xml = export(&r, Format::Xml, "t");
        assert!(xml.contains("<name>Alice, &quot;A&quot;</name>") && xml.contains("<name null=\"true\"/>"), "{xml}");
        let sql = export(&r, Format::SqlInsert, "people");
        assert!(sql.starts_with("INSERT INTO people (id, name, code, active) VALUES (1, 'Alice, \"A\"', '007', TRUE);"), "{sql}");
        assert!(sql.contains("VALUES (2, NULL, '12', FALSE)"));
        assert!(export(&r, Format::Markdown, "t").contains("|---:|---|"));
        assert!(plain_number("-3.25") && !plain_number("007") && !plain_number("1e5") && !plain_number("."));
    }
}
