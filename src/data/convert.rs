//! Converting between data formats through one model, `serde_json::Value`.
//!
//! Every reader turns its text into a `Value`; every writer turns a `Value`
//! into text. Converting A to B is `from_a` then `write(.., B)`. Object key
//! order is kept everywhere (serde_json is built with `preserve_order`).
//! All functions are pure: no files, no network, no panics on user data.

use serde_json::{Map, Number, Value};
use yaml_rust2::{Yaml, YamlEmitter, YamlLoader};

use super::DataProblem;

/// Target formats a file can be converted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Json,
    Yaml,
    Toml,
    Csv,
    Tsv,
    Xml,
    Properties,
}

impl Target {
    /// File extension without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Target::Json => "json",
            Target::Yaml => "yaml",
            Target::Toml => "toml",
            Target::Csv => "csv",
            Target::Tsv => "tsv",
            Target::Xml => "xml",
            Target::Properties => "properties",
        }
    }

    /// Name shown in menus.
    pub fn label(self) -> &'static str {
        match self {
            Target::Json => "JSON",
            Target::Yaml => "YAML",
            Target::Toml => "TOML",
            Target::Csv => "CSV",
            Target::Tsv => "TSV",
            Target::Xml => "XML",
            Target::Properties => "Properties",
        }
    }

    /// Target from a format name or extension, case-insensitive (a leading dot is ignored).
    pub fn from_name(s: &str) -> Option<Target> {
        let s = s.trim().trim_start_matches('.').to_ascii_lowercase();
        Some(match s.as_str() {
            "json" => Target::Json,
            "yaml" | "yml" => Target::Yaml,
            "toml" => Target::Toml,
            "csv" => Target::Csv,
            "tsv" => Target::Tsv,
            "xml" => Target::Xml,
            "properties" => Target::Properties,
            _ => return None,
        })
    }
}

/// Write `v` in `to`. Errors say why it cannot be written in that format
/// (e.g. TOML needs a table at the top; CSV needs rows).
pub fn write(v: &Value, to: Target) -> Result<String, String> {
    match to {
        Target::Json => Ok(to_json(v)),
        Target::Yaml => Ok(to_yaml(v)),
        Target::Toml => to_toml(v),
        Target::Csv => to_csv(v, b','),
        Target::Tsv => to_csv(v, b'\t'),
        Target::Xml => Ok(to_xml(v)),
        Target::Properties => to_properties(v),
    }
}

// ---------------------------------------------------------------- helpers

/// Byte offset -> 0-based (line, col). Col counts chars, as the editor does.
fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let mut line = 0;
    let mut line_start = 0;
    for (i, b) in text.bytes().enumerate() {
        if i >= offset {
            break;
        }
        if b == b'\n' {
            line += 1;
            line_start = i + 1;
        }
    }
    // `get` keeps us safe if the offset is not on a char boundary.
    let col = text
        .get(line_start..offset)
        .map_or(0, |s| s.chars().count());
    (line, col)
}

/// Scalar as cell / property text: strings as is, null empty, the rest as JSON.
fn scalar_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- JSON

/// Pretty JSON, 2-space indent, trailing newline.
pub fn to_json(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(v).unwrap_or_default();
    s.push('\n');
    s
}

// ---------------------------------------------------------------- YAML

fn value_to_yaml(v: &Value) -> Yaml {
    match v {
        Value::Null => Yaml::Null,
        Value::Bool(b) => Yaml::Boolean(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Yaml::Integer(i),
            // u64 above i64::MAX and floats: YAML keeps the number text.
            None => Yaml::Real(n.to_string()),
        },
        Value::String(s) => Yaml::String(s.clone()),
        Value::Array(a) => Yaml::Array(a.iter().map(value_to_yaml).collect()),
        Value::Object(o) => Yaml::Hash(
            o.iter()
                .map(|(k, v)| (Yaml::String(k.clone()), value_to_yaml(v)))
                .collect(),
        ),
    }
}

/// YAML via the yaml_rust2 emitter, trailing newline, no leading `---` line.
pub fn to_yaml(v: &Value) -> String {
    let doc = value_to_yaml(v);
    let mut out = String::new();
    let mut emitter = YamlEmitter::new(&mut out);
    // Writing into a String cannot fail; only odd nodes (BadValue) could, and we make none.
    if emitter.dump(&doc).is_err() {
        return String::new();
    }
    let body = out
        .strip_prefix("---\n")
        .or_else(|| out.strip_prefix("--- "))
        .or_else(|| out.strip_prefix("---"))
        .unwrap_or(&out);
    let mut s = body.to_string();
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// Hash key as a JSON object key: strings as is, other scalars as their text.
fn yaml_key(k: &Yaml) -> String {
    match k {
        Yaml::String(s) | Yaml::Real(s) => s.clone(),
        Yaml::Integer(i) => i.to_string(),
        Yaml::Boolean(b) => b.to_string(),
        Yaml::Null => "null".to_string(),
        // Complex keys (sequences, maps) become their compact JSON text.
        other => yaml_to_value(other).to_string(),
    }
}

fn yaml_to_value(y: &Yaml) -> Value {
    match y {
        Yaml::Integer(i) => Value::from(*i),
        Yaml::Real(s) => {
            // NaN and infinity have no JSON form: keep them as text.
            match y.as_f64().and_then(Number::from_f64) {
                Some(n) => Value::Number(n),
                None => Value::String(s.clone()),
            }
        }
        Yaml::String(s) => Value::String(s.clone()),
        Yaml::Boolean(b) => Value::Bool(*b),
        Yaml::Array(a) => Value::Array(a.iter().map(yaml_to_value).collect()),
        Yaml::Hash(h) => {
            let mut m = Map::new();
            for (k, v) in h {
                m.insert(yaml_key(k), yaml_to_value(v));
            }
            Value::Object(m)
        }
        // The loader resolves aliases; anything left over has no value.
        Yaml::Alias(_) | Yaml::Null | Yaml::BadValue => Value::Null,
    }
}

/// Parse YAML. Only the first document is read; an empty text is null.
pub fn from_yaml(text: &str) -> Result<Value, DataProblem> {
    match YamlLoader::load_from_str(text) {
        Ok(docs) => Ok(docs.first().map_or(Value::Null, yaml_to_value)),
        Err(e) => {
            let m = e.marker();
            // The marker's line is 1-based, its column 0-based.
            Err(DataProblem::error(
                m.line().saturating_sub(1),
                m.col(),
                e.info().to_string(),
            ))
        }
    }
}

// ---------------------------------------------------------------- TOML

/// TOML bare keys: A-Z a-z 0-9 _ -; everything else is quoted.
fn toml_key(k: &str) -> String {
    if !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        k.to_string()
    } else {
        toml_string(k)
    }
}

/// TOML basic string with escapes; non-ASCII stays as UTF-8.
fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Find the first null so the error can name its key path.
fn find_null(v: &Value, path: &str) -> Option<String> {
    match v {
        Value::Null => Some(path.to_string()),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .find_map(|(i, x)| find_null(x, &format!("{path}[{i}]"))),
        Value::Object(o) => o.iter().find_map(|(k, x)| {
            let p = if path.is_empty() {
                k.clone()
            } else {
                format!("{path}.{k}")
            };
            find_null(x, &p)
        }),
        _ => None,
    }
}

fn toml_number(n: &Number) -> Result<String, String> {
    if let Some(i) = n.as_i64() {
        return Ok(i.to_string());
    }
    if n.is_u64() {
        return Err(format!("TOML integers are 64-bit signed; {n} is too large"));
    }
    let f = n.as_f64().unwrap_or(0.0);
    let s = n.to_string();
    // TOML floats need a dot or an exponent; serde_json may print "1e100" or "2.0" already.
    if f.is_finite() && !s.contains(['.', 'e', 'E']) {
        Ok(format!("{s}.0"))
    } else {
        Ok(s)
    }
}

/// Inline TOML value (used for scalars, plain arrays and tables inside arrays).
fn toml_inline(v: &Value) -> Result<String, String> {
    Ok(match v {
        Value::Null => return Err("TOML has no null".to_string()),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => toml_number(n)?,
        Value::String(s) => toml_string(s),
        Value::Array(a) => {
            let items: Result<Vec<_>, _> = a.iter().map(toml_inline).collect();
            format!("[{}]", items?.join(", "))
        }
        Value::Object(o) => {
            if o.is_empty() {
                return Ok("{}".to_string());
            }
            let items: Result<Vec<_>, String> = o
                .iter()
                .map(|(k, x)| Ok(format!("{} = {}", toml_key(k), toml_inline(x)?)))
                .collect();
            format!("{{ {} }}", items?.join(", "))
        }
    })
}

/// A non-empty array whose items are all tables is written as `[[key]]` blocks.
fn is_table_array(v: &Value) -> bool {
    matches!(v, Value::Array(a) if !a.is_empty() && a.iter().all(Value::is_object))
}

/// Write one table: its plain keys first (TOML requires them before any
/// sub-table header), then sub-tables, then arrays of tables.
fn toml_table(out: &mut String, table: &Map<String, Value>, path: &[String]) -> Result<(), String> {
    for (k, v) in table {
        if !v.is_object() && !is_table_array(v) {
            out.push_str(&format!("{} = {}\n", toml_key(k), toml_inline(v)?));
        }
    }
    for (k, v) in table {
        let mut p = path.to_vec();
        p.push(toml_key(k));
        if let Value::Object(sub) = v {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("[{}]\n", p.join(".")));
            toml_table(out, sub, &p)?;
        } else if let (true, Value::Array(items)) = (is_table_array(v), v) {
            for item in items {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(&format!("[[{}]]\n", p.join(".")));
                if let Value::Object(sub) = item {
                    toml_table(out, sub, &p)?;
                }
            }
        }
    }
    Ok(())
}

/// TOML text. The top must be an object; null values are refused with their key path.
pub fn to_toml(v: &Value) -> Result<String, String> {
    let Value::Object(top) = v else {
        return Err("TOML needs a table (object) at the top".to_string());
    };
    if let Some(path) = find_null(v, "") {
        return Err(format!("TOML has no null: `{path}` is null"));
    }
    let mut out = String::new();
    toml_table(&mut out, top, &[])?;
    Ok(out)
}

fn de_to_value(v: &toml::de::DeValue<'_>) -> Value {
    use toml::de::DeValue;
    match v {
        DeValue::String(s) => Value::String(s.to_string()),
        DeValue::Integer(i) => {
            // TOML allows `_` separators; the radix strips any 0x/0o/0b prefix.
            let digits: String = i.as_str().chars().filter(|c| *c != '_').collect();
            match i64::from_str_radix(&digits, i.radix()) {
                Ok(n) => Value::from(n),
                Err(_) => Value::String(i.as_str().to_string()),
            }
        }
        DeValue::Float(f) => {
            let digits: String = f.as_str().chars().filter(|c| *c != '_').collect();
            match digits.parse::<f64>().ok().and_then(Number::from_f64) {
                Some(n) => Value::Number(n),
                // inf / nan have no JSON form.
                None => Value::String(f.as_str().to_string()),
            }
        }
        DeValue::Boolean(b) => Value::Bool(*b),
        DeValue::Datetime(d) => Value::String(d.to_string()),
        DeValue::Array(a) => Value::Array(a.iter().map(|x| de_to_value(x.get_ref())).collect()),
        DeValue::Table(t) => de_table_to_value(t),
    }
}

fn de_table_to_value(t: &toml::de::DeTable<'_>) -> Value {
    // toml's map is sorted by key unless its preserve_order feature is on, so
    // put the entries back in file order using the key spans.
    let mut entries: Vec<_> = t.iter().collect();
    entries.sort_by_key(|(k, _)| k.span().start);
    let mut m = Map::new();
    for (k, v) in entries {
        m.insert(k.get_ref().to_string(), de_to_value(v.get_ref()));
    }
    Value::Object(m)
}

/// Parse TOML. Datetimes become strings (their TOML text).
pub fn from_toml(text: &str) -> Result<Value, DataProblem> {
    match toml::de::DeTable::parse(text) {
        Ok(doc) => Ok(de_table_to_value(doc.get_ref())),
        Err(e) => {
            let (line, col) = e.span().map_or((0, 0), |s| line_col(text, s.start));
            Err(DataProblem::error(line, col, e.message().to_string()))
        }
    }
}

// ---------------------------------------------------------------- CSV

/// Cell text: nested values as compact JSON, scalars as their plain text.
fn cell(v: &Value) -> String {
    match v {
        Value::Array(_) | Value::Object(_) => v.to_string(),
        other => scalar_text(other),
    }
}

/// CSV (or TSV with `sep = b'\t'`). Rows: objects (header = union of keys),
/// arrays (as is, no header), scalars (one `value` column), or a single object.
pub fn to_csv(v: &Value, sep: u8) -> Result<String, String> {
    let rows: Vec<Vec<String>> = match v {
        Value::Object(o) => {
            vec![o.keys().cloned().collect(), o.values().map(cell).collect()]
        }
        Value::Array(items) if items.iter().all(Value::is_object) => {
            let mut header: Vec<String> = Vec::new();
            for item in items {
                if let Value::Object(o) = item {
                    for k in o.keys() {
                        if !header.contains(k) {
                            header.push(k.clone());
                        }
                    }
                }
            }
            let mut rows = Vec::with_capacity(items.len() + 1);
            if !header.is_empty() {
                rows.push(header.clone());
            }
            for item in items {
                if let Value::Object(o) = item {
                    rows.push(
                        header
                            .iter()
                            .map(|k| o.get(k).map(cell).unwrap_or_default())
                            .collect(),
                    );
                }
            }
            rows
        }
        Value::Array(items) if items.iter().all(Value::is_array) => items
            .iter()
            .map(|r| match r {
                Value::Array(cells) => cells.iter().map(cell).collect(),
                _ => Vec::new(),
            })
            .collect(),
        Value::Array(items) if !items.iter().any(|x| x.is_array() || x.is_object()) => {
            let mut rows = vec![vec!["value".to_string()]];
            rows.extend(items.iter().map(|x| vec![cell(x)]));
            rows
        }
        Value::Array(_) => {
            return Err("CSV needs rows: the array mixes objects, arrays and values".to_string());
        }
        _ => return Err("CSV needs rows: an array of objects or arrays".to_string()),
    };
    let mut w = csv::WriterBuilder::new()
        .delimiter(sep)
        .flexible(true) // arrays of arrays may be ragged
        .terminator(csv::Terminator::Any(b'\n'))
        .from_writer(Vec::new());
    for r in &rows {
        w.write_record(r).map_err(|e| e.to_string())?;
    }
    let bytes = w.into_inner().map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// Parse CSV: first row is the header; result is an array of objects with string values.
/// A row with a different cell count than the header is reported on its line.
pub fn from_csv(text: &str, sep: u8) -> Result<Value, DataProblem> {
    let mut r = csv::ReaderBuilder::new()
        .delimiter(sep)
        .has_headers(false)
        .flexible(true) // we check row lengths ourselves to report the line
        .from_reader(text.as_bytes());
    let mut header: Option<Vec<String>> = None;
    let mut rows = Vec::new();
    for rec in r.records() {
        let rec = match rec {
            Ok(rec) => rec,
            Err(e) => {
                let line = e
                    .position()
                    .map_or(0, |p| p.line().saturating_sub(1) as usize);
                return Err(DataProblem::error(line, 0, e.to_string()));
            }
        };
        let line = rec
            .position()
            .map_or(0, |p| p.line().saturating_sub(1) as usize);
        let cells: Vec<String> = rec.iter().map(str::to_string).collect();
        match &header {
            None => header = Some(cells),
            Some(h) => {
                if cells.len() != h.len() {
                    return Err(DataProblem::error(
                        line,
                        0,
                        format!("row has {} cells, the header has {}", cells.len(), h.len()),
                    ));
                }
                let mut m = Map::new();
                for (k, c) in h.iter().zip(cells) {
                    m.insert(k.clone(), Value::String(c));
                }
                rows.push(Value::Object(m));
            }
        }
    }
    Ok(Value::Array(rows))
}

/// A text cell as the value it stands for, when converted to a typed format
/// (JSON, YAML, XML…): a number written the canonical way (`120.5`, `-3`;
/// not `007`, `1e5`, `+1`) becomes a number; `empty_null`: an empty cell is
/// null (CSV); `bools`: `true` / `false` are booleans (properties). As the
/// SQL export already treats them (numbers unquoted, empty = NULL).
pub fn typed_cell(s: &str, empty_null: bool, bools: bool) -> Value {
    if s.is_empty() && empty_null {
        return Value::Null;
    }
    if bools && (s == "true" || s == "false") {
        return Value::Bool(s == "true");
    }
    let digits = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = digits.split_once('.').unwrap_or((digits, ""));
    let canonical = !int.is_empty()
        && int.bytes().all(|b| b.is_ascii_digit())
        && (int == "0" || !int.starts_with('0'))
        && (frac.is_empty() && !digits.ends_with('.') || !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit()));
    if canonical {
        if frac.is_empty()
            && let Ok(n) = s.parse::<i64>()
        {
            return Value::from(n);
        }
        if let Some(n) = s.parse::<f64>().ok().and_then(serde_json::Number::from_f64) {
            return Value::Number(n);
        }
    }
    Value::String(s.to_string())
}

/// CSV rows (from [`from_csv`]) with typed cells, for JSON / YAML / XML.
pub fn typed_rows(v: Value) -> Value {
    match v {
        Value::Array(rows) => Value::Array(
            rows.into_iter()
                .map(|r| match r {
                    Value::Object(m) => Value::Object(m.into_iter().map(|(k, c)| (k, c.as_str().map(|s| typed_cell(s, true, false)).unwrap_or(c))).collect()),
                    other => other,
                })
                .collect(),
        ),
        other => other,
    }
}

/// Properties (`server.port=8080`) as the nested, typed tree YAML / JSON /
/// TOML users expect (`server: {port: 8080}`), as Spring reads them. A key
/// that is both a value and a prefix (`a=1`, `a.b=2`) keeps the flat form.
pub fn nest_properties(v: &Value) -> Value {
    let Value::Object(flat) = v else { return v.clone() };
    let keys: Vec<&String> = flat.keys().collect();
    let clash = keys.iter().any(|k| keys.iter().any(|o| o.len() > k.len() && o.starts_with(k.as_str()) && o.as_bytes()[k.len()] == b'.'))
        || keys.iter().any(|k| k.split('.').any(str::is_empty));
    if clash {
        return Value::Object(flat.iter().map(|(k, x)| (k.clone(), x.as_str().map(|s| typed_cell(s, false, true)).unwrap_or(x.clone()))).collect());
    }
    let mut root = Map::new();
    for (k, x) in flat {
        let parts: Vec<&str> = k.split('.').collect();
        let mut node = &mut root;
        for p in &parts[..parts.len() - 1] {
            node = node.entry(p.to_string()).or_insert_with(|| Value::Object(Map::new())).as_object_mut().expect("no clash");
        }
        node.insert(parts[parts.len() - 1].to_string(), x.as_str().map(|s| typed_cell(s, false, true)).unwrap_or(x.clone()));
    }
    Value::Object(root)
}

/// Sniff the CSV separator from the first line: ',', ';', '\t' or '|',
/// the most frequent outside quotes; ',' when none is found.
pub fn sniff_separator(text: &str) -> u8 {
    const CANDIDATES: [u8; 4] = *b",;\t|";
    let mut counts = [0usize; 4];
    let mut in_quotes = false;
    for b in text.bytes() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b'\n' | b'\r' if !in_quotes => break,
            _ if !in_quotes => {
                if let Some(i) = CANDIDATES.iter().position(|c| *c == b) {
                    counts[i] += 1;
                }
            }
            _ => {}
        }
    }
    // On a tie the earlier candidate wins, so ',' is preferred.
    let mut best = 0;
    for i in 1..CANDIDATES.len() {
        if counts[i] > counts[best] {
            best = i;
        }
    }
    if counts[best] == 0 {
        b','
    } else {
        CANDIDATES[best]
    }
}

// ---------------------------------------------------------------- XML

/// Make `name` a valid XML element name: invalid chars -> `_`, bad first char -> `_` prefix.
fn xml_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    match s.chars().next() {
        None => s.push('_'),
        Some(c) if !(c.is_alphabetic() || c == '_') => s.insert(0, '_'),
        _ => {}
    }
    s
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Write `<name>` for `v`. Arrays repeat the element; `@key` scalars become
/// attributes and `#text` the text, so XML read by `from_xml` writes back the same.
fn xml_element(out: &mut String, name: &str, v: &Value, depth: usize) {
    let pad = "  ".repeat(depth);
    let tag = xml_name(name);
    match v {
        Value::Array(items) => {
            for item in items {
                // An array inside an array has no name of its own: wrap it.
                if item.is_array() {
                    out.push_str(&format!("{pad}<{tag}>\n"));
                    xml_element(out, "item", item, depth + 1);
                    out.push_str(&format!("{pad}</{tag}>\n"));
                } else {
                    xml_element(out, name, item, depth);
                }
            }
        }
        Value::Object(o) => {
            let mut attrs = String::new();
            let mut text = None;
            let mut children = Vec::new();
            for (k, x) in o {
                match (k.strip_prefix('@'), x) {
                    (Some(a), x) if !a.is_empty() && !x.is_array() && !x.is_object() => {
                        attrs.push_str(&format!(
                            " {}=\"{}\"",
                            xml_name(a),
                            xml_escape(&scalar_text(x))
                        ));
                    }
                    _ if k == "#text" && !x.is_array() && !x.is_object() => {
                        text = Some(scalar_text(x))
                    }
                    _ => children.push((k, x)),
                }
            }
            if children.is_empty() {
                match text {
                    Some(t) => {
                        out.push_str(&format!("{pad}<{tag}{attrs}>{}</{tag}>\n", xml_escape(&t)))
                    }
                    None => out.push_str(&format!("{pad}<{tag}{attrs}/>\n")),
                }
                return;
            }
            out.push_str(&format!("{pad}<{tag}{attrs}>\n"));
            if let Some(t) = text {
                out.push_str(&format!("{pad}  {}\n", xml_escape(&t)));
            }
            for (k, x) in children {
                xml_element(out, k, x, depth + 1);
            }
            out.push_str(&format!("{pad}</{tag}>\n"));
        }
        Value::Null => out.push_str(&format!("{pad}<{tag}/>\n")),
        scalar => out.push_str(&format!(
            "{pad}<{tag}>{}</{tag}>\n",
            xml_escape(&scalar_text(scalar))
        )),
    }
}

/// XML text. The root is `<root>` unless `v` is an object with exactly one
/// (non-array) key, which then names the root.
pub fn to_xml(v: &Value) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    match v {
        Value::Object(o) if o.len() == 1 => {
            let (k, x) = o
                .iter()
                .next()
                .map(|(k, x)| (k.as_str(), x))
                .unwrap_or(("root", &Value::Null));
            if x.is_array() {
                // A repeated element cannot be the root: wrap it.
                out.push_str("<root>\n");
                xml_element(&mut out, k, x, 1);
                out.push_str("</root>\n");
            } else {
                xml_element(&mut out, k, x, 0);
            }
        }
        Value::Array(items) => {
            out.push_str("<root>\n");
            for item in items {
                xml_element(&mut out, "item", item, 1);
            }
            out.push_str("</root>\n");
        }
        other => xml_element(&mut out, "root", other, 0),
    }
    out
}

fn xml_node_to_value(node: roxmltree::Node<'_, '_>) -> Value {
    let mut m = Map::new();
    for a in node.attributes() {
        m.insert(
            format!("@{}", a.name()),
            Value::String(a.value().to_string()),
        );
    }
    let mut text = String::new();
    let mut has_children = false;
    for child in node.children() {
        if child.is_element() {
            has_children = true;
            let name = child.tag_name().name().to_string();
            let value = xml_node_to_value(child);
            // A repeated name turns into an array at the first one's place.
            match m.get_mut(&name) {
                Some(Value::Array(a)) => a.push(value),
                Some(existing) => {
                    let first = std::mem::take(existing);
                    *existing = Value::Array(vec![first, value]);
                }
                None => {
                    m.insert(name, value);
                }
            }
        } else if child.is_text() {
            text.push_str(child.text().unwrap_or(""));
        }
    }
    let text = text.trim();
    if !has_children && m.is_empty() {
        return Value::String(text.to_string());
    }
    if !text.is_empty() {
        m.insert("#text".to_string(), Value::String(text.to_string()));
    }
    Value::Object(m)
}

/// Parse XML: the root element name is the single top key; children become
/// keys (repeated names -> arrays), attributes `@name`, mixed text `#text`.
pub fn from_xml(text: &str) -> Result<Value, DataProblem> {
    match roxmltree::Document::parse(text) {
        Ok(doc) => {
            let root = doc.root_element();
            let mut m = Map::new();
            m.insert(root.tag_name().name().to_string(), xml_node_to_value(root));
            Ok(Value::Object(m))
        }
        Err(e) => {
            // roxmltree positions are 1-based.
            let pos = e.pos();
            Err(DataProblem::error(
                (pos.row as usize).saturating_sub(1),
                (pos.col as usize).saturating_sub(1),
                e.to_string(),
            ))
        }
    }
}

// ---------------------------------------------------------------- Properties

fn prop_escape(s: &str, is_key: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{c}' => out.push_str("\\f"),
            // In a key these end the key; in a value only a leading space is lost on read.
            '=' | ':' if is_key => {
                out.push('\\');
                out.push(c);
            }
            ' ' if is_key || i == 0 => out.push_str("\\ "),
            // A key starting with # or ! would read as a comment.
            '#' | '!' if is_key && i == 0 => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

fn flatten(out: &mut Vec<(String, String)>, prefix: &str, v: &Value) {
    match v {
        Value::Object(o) if !o.is_empty() => {
            for (k, x) in o {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(out, &key, x);
            }
        }
        Value::Array(a) if !a.is_empty() => {
            for (i, x) in a.iter().enumerate() {
                flatten(out, &format!("{prefix}[{i}]"), x);
            }
        }
        // Empty containers keep their key with an empty value, so it is not lost.
        Value::Object(_) | Value::Array(_) => out.push((prefix.to_string(), String::new())),
        scalar => out.push((prefix.to_string(), scalar_text(scalar))),
    }
}

/// `.properties` text: nested objects flattened with `.`, arrays with `[i]`
/// (e.g. `server.ports[0]=80`). Non-ASCII is kept as UTF-8. The top must be an object.
pub fn to_properties(v: &Value) -> Result<String, String> {
    if !v.is_object() {
        return Err("Properties need an object at the top".to_string());
    }
    let mut pairs = Vec::new();
    flatten(&mut pairs, "", v);
    let mut out = String::new();
    for (k, x) in pairs {
        if k.is_empty() {
            continue; // the empty top object itself
        }
        out.push_str(&prop_escape(&k, true));
        out.push('=');
        out.push_str(&prop_escape(&x, false));
        out.push('\n');
    }
    Ok(out)
}

/// Undo java.util.Properties escapes: \t \n \r \f \uXXXX, and `\x` -> `x`.
fn prop_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('f') => out.push('\u{c}'),
            Some('u') => {
                let hex: String = chars.clone().take(4).collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(ch) if hex.len() == 4 => {
                        out.push(ch);
                        for _ in 0..4 {
                            chars.next();
                        }
                    }
                    _ => out.push('u'),
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// True when the line ends with an odd number of backslashes (a continuation).
fn continues(line: &str) -> bool {
    line.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1
}

/// Split a logical line into raw (still escaped) key and value.
fn split_property(line: &str) -> (&str, &str) {
    let mut escaped = false;
    let mut key_end = line.len();
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '=' | ':' | ' ' | '\t' | '\u{c}' => {
                key_end = i;
                break;
            }
            _ => {}
        }
    }
    let key = &line[..key_end];
    let rest = line[key_end..].trim_start_matches([' ', '\t', '\u{c}']);
    // One `=` or `:` may follow the key (and its spaces).
    let rest = rest.strip_prefix(['=', ':']).unwrap_or(rest);
    (key, rest.trim_start_matches([' ', '\t', '\u{c}']))
}

/// Parse `.properties`: `key=value`, `key: value`, `key value`; `#`/`!`
/// comments; backslash continuation. Keys stay flat; a later duplicate wins.
pub fn from_properties(text: &str) -> Result<Value, DataProblem> {
    let mut m = Map::new();
    let mut lines = text.lines().enumerate();
    while let Some((start, raw)) = lines.next() {
        let first = raw.trim_start_matches([' ', '\t', '\u{c}']);
        if first.is_empty() || first.starts_with('#') || first.starts_with('!') {
            continue;
        }
        // Join continuation lines; leading whitespace of each next line is dropped.
        let mut logical = String::from(first);
        while continues(&logical) {
            logical.pop();
            match lines.next() {
                Some((_, next)) => logical.push_str(next.trim_start_matches([' ', '\t', '\u{c}'])),
                None => break,
            }
        }
        let (key, value) = split_property(&logical);
        if key.is_empty() {
            return Err(DataProblem::error(start, 0, "line has no key"));
        }
        m.insert(prop_unescape(key), Value::String(prop_unescape(value)));
    }
    Ok(Value::Object(m))
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_become_typed_values_the_canonical_way() {
        // Purpose: CSV / properties text turns into JSON values without
        // changing what they mean. Input: cells. Expected: their values.
        assert_eq!(typed_cell("120.5", true, false), json!(120.5));
        assert_eq!(typed_cell("-3", true, false), json!(-3));
        assert_eq!(typed_cell("0", true, false), json!(0));
        assert_eq!(typed_cell("", true, false), Value::Null);
        assert_eq!(typed_cell("", false, true), json!(""), "an empty property stays text");
        for keep in ["007", "1e5", "+1", "1.", ".5", "12 kg", "0x1F"] {
            assert_eq!(typed_cell(keep, true, true), json!(keep), "{keep} stays text");
        }
        assert_eq!(typed_cell("true", false, true), json!(true));
        assert_eq!(typed_cell("true", true, false), json!("true"), "CSV keeps true as text");
    }

    #[test]
    fn properties_nest_like_spring_reads_them() {
        // Purpose: application.properties → YAML is the tree Spring reads.
        // Input: dotted keys. Expected: nested, typed; a clash stays flat.
        let v = from_properties("server.port=8080\nserver.ssl.enabled=true\nzip=007\n").unwrap();
        assert_eq!(nest_properties(&v), json!({ "server": { "port": 8080, "ssl": { "enabled": true } }, "zip": "007" }));
        let v = from_properties("a=1\na.b=2\n").unwrap();
        assert_eq!(nest_properties(&v), json!({ "a": 1, "a.b": 2 }));
    }
    use serde_json::json;

    fn sample() -> Value {
        json!({
            "zeta": "Đơn hàng",
            "alpha": 1,
            "pi": 3.5,
            "ok": true,
            "tags": ["a", "b"],
            "server": {"host": "localhost", "ports": [80, 443]},
            "items": [{"id": 1, "name": "Bàn"}, {"id": 2, "name": "Ghế"}]
        })
    }

    #[test]
    fn target_names() {
        assert_eq!(Target::from_name("YML"), Some(Target::Yaml));
        assert_eq!(Target::from_name(".Properties"), Some(Target::Properties));
        assert_eq!(Target::from_name("ini"), None);
        assert_eq!(Target::Tsv.extension(), "tsv");
        assert_eq!(Target::Properties.label(), "Properties");
    }

    #[test]
    fn json_pretty_trailing_newline() {
        let s = to_json(&json!({"a": [1]}));
        assert_eq!(s, "{\n  \"a\": [\n    1\n  ]\n}\n");
    }

    #[test]
    fn yaml_round_trip() {
        let v = sample();
        let y = to_yaml(&v);
        assert!(!y.starts_with("---"));
        assert!(y.ends_with('\n'));
        assert!(y.contains("Đơn hàng"));
        assert_eq!(from_yaml(&y).unwrap(), v);
        // Strings that look like other scalars must stay strings.
        let tricky = json!({"n": "123", "b": "true", "e": "", "nl": "a\nb"});
        assert_eq!(from_yaml(&to_yaml(&tricky)).unwrap(), tricky);
    }

    #[test]
    fn yaml_keys_aliases_and_first_document() {
        let v = from_yaml("base: &b {x: 1}\ncopy: *b\n1: one\n---\nother: 2\n").unwrap();
        assert_eq!(v, json!({"base": {"x": 1}, "copy": {"x": 1}, "1": "one"}));
    }

    #[test]
    fn yaml_error_line() {
        let e = from_yaml("a: 1\nb: [1, 2\nc: 3\n").unwrap_err();
        assert!(!e.warning);
        assert!(e.line >= 1, "line {}", e.line);
        let e = from_yaml("a: 1\n  b: 2\n").unwrap_err();
        assert_eq!(e.line, 1);
    }

    #[test]
    fn toml_round_trip() {
        let v = sample();
        let t = to_toml(&v).unwrap();
        assert!(t.contains("[[items]]"));
        assert!(t.contains("[server]"));
        assert_eq!(from_toml(&t).unwrap(), v);
    }

    #[test]
    fn toml_key_order_and_datetime() {
        let v = from_toml("z = 1\na = 2\n[m]\ny = 1\nb = 2\n[c]\nwhen = 1979-05-27T07:32:00Z\n")
            .unwrap();
        let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["z", "a", "m", "c"]);
        let inner: Vec<_> = v["m"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(inner, ["y", "b"]);
        assert_eq!(v["c"]["when"], json!("1979-05-27T07:32:00Z"));
    }

    #[test]
    fn toml_mixed_array_and_quoted_keys() {
        let v = json!({"mix": [1, "two", {"three": 3}], "a key": "x", "f": 2.0});
        let t = to_toml(&v).unwrap();
        assert!(t.contains("\"a key\" = \"x\""));
        assert_eq!(from_toml(&t).unwrap(), v);
    }

    #[test]
    fn toml_refuses_top_array_and_null() {
        assert!(to_toml(&json!([1, 2])).unwrap_err().contains("table"));
        let e = to_toml(&json!({"db": {"hosts": [{"name": null}]}})).unwrap_err();
        assert!(e.contains("db.hosts[0].name"), "{e}");
        assert!(write(&json!(1), Target::Toml).is_err());
    }

    #[test]
    fn toml_error_line() {
        let e = from_toml("a = 1\nb = \n").unwrap_err();
        assert_eq!(e.line, 1);
        let e = from_toml("a = 1\n\n[x\n").unwrap_err();
        assert_eq!(e.line, 2);
    }

    #[test]
    fn csv_round_trip() {
        let text = "id,name\n1,Đơn hàng\n2,\"a, b\"\n";
        let v = from_csv(text, b',').unwrap();
        assert_eq!(
            v,
            json!([{"id": "1", "name": "Đơn hàng"}, {"id": "2", "name": "a, b"}])
        );
        assert_eq!(to_csv(&v, b',').unwrap(), text);
    }

    #[test]
    fn csv_quoting() {
        let v = json!([{"a": "x,y", "b": "say \"hi\"", "c": "two\nlines"}]);
        let s = to_csv(&v, b',').unwrap();
        assert_eq!(s, "a,b,c\n\"x,y\",\"say \"\"hi\"\"\",\"two\nlines\"\n");
        assert_eq!(from_csv(&s, b',').unwrap(), v);
    }

    #[test]
    fn csv_row_shapes() {
        let v = json!([{"a": 1, "n": {"x": 1}}, {"b": true, "a": null}]);
        assert_eq!(
            to_csv(&v, b',').unwrap(),
            "a,n,b\n1,\"{\"\"x\"\":1}\",\n,,true\n"
        );
        assert_eq!(to_csv(&json!([[1, 2], [3]]), b',').unwrap(), "1,2\n3\n");
        assert_eq!(to_csv(&json!([1, "x"]), b'\t').unwrap(), "value\n1\nx\n");
        assert_eq!(to_csv(&json!({"k": "v"}), b';').unwrap(), "k\nv\n");
        assert!(
            to_csv(&json!(5), b',')
                .unwrap_err()
                .contains("CSV needs rows")
        );
    }

    #[test]
    fn csv_ragged_row_line() {
        let e = from_csv("a,b\n1,2\n\"multi\nline\",4\n5\n", b',').unwrap_err();
        assert_eq!(e.line, 4);
        assert!(e.message.contains("1 cells"));
    }

    #[test]
    fn sniff() {
        assert_eq!(sniff_separator("a;b;c\n1;2;3"), b';');
        assert_eq!(sniff_separator("a\tb\t\"x,y,z\"\n"), b'\t');
        assert_eq!(sniff_separator("\"a;b\",c\n"), b',');
        assert_eq!(sniff_separator("single"), b',');
    }

    #[test]
    fn properties_round_trip() {
        let text =
            "app.name=Đơn hàng\nserver.ports[0]=80\nserver.ports[1]=443\nweird\\=key=a\\\\b\n";
        let v = from_properties(text).unwrap();
        assert_eq!(v["weird=key"], json!("a\\b"));
        assert_eq!(to_properties(&v).unwrap(), text);
    }

    #[test]
    fn properties_flatten_and_parse_forms() {
        let s = to_properties(&json!({"server": {"ports": [80], "host": " x"}, "a:b": 1})).unwrap();
        assert_eq!(s, "server.ports[0]=80\nserver.host=\\ x\na\\:b=1\n");
        let v =
            from_properties("# c\n! c\n\nk1 = v1\nk2: v2\nk3 v3\nlong = a, \\\n    b\nk1=later\n")
                .unwrap();
        assert_eq!(
            v,
            json!({"k1": "later", "k2": "v2", "k3": "v3", "long": "a, b"})
        );
        let e = from_properties("ok=1\n=nokey\n").unwrap_err();
        assert_eq!(e.line, 1);
        assert!(to_properties(&json!([1])).is_err());
    }

    #[test]
    fn xml_to_json() {
        let x = r#"<?xml version="1.0"?>
<order id="7">
  <name>Đơn hàng</name>
  <line sku="a">1</line>
  <line sku="b">2</line>
  <note/>
</order>"#;
        let v = from_xml(x).unwrap();
        assert_eq!(
            v,
            json!({"order": {
                "@id": "7",
                "name": "Đơn hàng",
                "line": [{"@sku": "a", "#text": "1"}, {"@sku": "b", "#text": "2"}],
                "note": ""
            }})
        );
        // Writing it back and reading again gives the same value.
        assert_eq!(from_xml(&to_xml(&v)).unwrap(), v);
    }

    #[test]
    fn xml_error_position() {
        let e = from_xml("<a>\n  <b>\n</a>\n").unwrap_err();
        assert_eq!(e.line, 2);
    }

    #[test]
    fn xml_write_names_escape_and_roots() {
        let s = to_xml(&json!({"1st key": "a < b & \"c\" 'd'", "ok": null}));
        assert!(s.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<root>\n"));
        assert!(s.contains("  <_1st_key>a &lt; b &amp; &quot;c&quot; &apos;d&apos;</_1st_key>\n"));
        assert!(s.contains("  <ok/>\n"));
        assert!(s.ends_with("</root>\n"));
        let s = to_xml(&json!({"cfg": {"v": [1, 2]}}));
        assert_eq!(
            s,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<cfg>\n  <v>1</v>\n  <v>2</v>\n</cfg>\n"
        );
        let s = to_xml(&json!(["x", "Đơn"]));
        assert!(s.contains("<root>\n  <item>x</item>\n  <item>Đơn</item>\n</root>\n"));
    }

    #[test]
    fn key_order_preserved() {
        let v = json!({"z": 1, "m": 2, "a": 3});
        let order = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(order(&from_yaml(&to_yaml(&v)).unwrap()), ["z", "m", "a"]);
        assert_eq!(
            order(&from_toml(&to_toml(&v).unwrap()).unwrap()),
            ["z", "m", "a"]
        );
        assert_eq!(
            order(&from_properties(&to_properties(&v).unwrap()).unwrap()),
            ["z", "m", "a"]
        );
        assert_eq!(
            order(&from_xml(&to_xml(&json!({"r": v}))).unwrap()["r"]),
            ["z", "m", "a"]
        );
        assert_eq!(
            to_csv(&json!([v]), b',').unwrap().lines().next(),
            Some("z,m,a")
        );
    }

    #[test]
    fn unicode_everywhere() {
        let v = json!({"tên": "Đơn hàng"});
        for t in [
            Target::Json,
            Target::Yaml,
            Target::Toml,
            Target::Csv,
            Target::Xml,
            Target::Properties,
        ] {
            let s = write(&v, t).unwrap();
            assert!(s.contains("Đơn hàng"), "{t:?}: {s}");
        }
    }
}
