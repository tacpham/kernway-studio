//! JSON and its relatives: parsing with the line of each problem, where each
//! value is (so a schema error or a JSONPath match points at its line),
//! duplicate keys, JSON Schema, JSONPath.
//!
//! Dialects: plain JSON; JSONC (comments and trailing commas — tsconfig,
//! VS Code settings…); JSON5 (also unquoted keys, single quotes, hex,
//! Infinity…); JSON Lines (one value per line).

use super::DataProblem;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

/// The kind of JSON a file holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Json,
    /// Comments (`//`, `/* */`) and trailing commas allowed.
    Jsonc,
    /// JSON5: JSONC plus unquoted keys, single quotes, hex numbers, Infinity, NaN.
    Json5,
    /// One value per line (`.jsonl`, `.ndjson`).
    Lines,
}

/// The dialect of a file by its name; None = not JSON.
pub fn dialect(p: &Path) -> Option<Dialect> {
    let name = p.file_name()?.to_string_lossy().to_ascii_lowercase();
    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    // Files their own tools read with comments allowed.
    let commented = name.starts_with("tsconfig")
        || name.starts_with("jsconfig")
        || name == ".eslintrc.json"
        || name == "devcontainer.json"
        || p.parent().and_then(|d| d.file_name()).is_some_and(|d| d == ".vscode");
    match ext.as_str() {
        "jsonc" => Some(Dialect::Jsonc),
        "json5" => Some(Dialect::Json5),
        "jsonl" | "ndjson" => Some(Dialect::Lines),
        "json" if commented => Some(Dialect::Jsonc),
        "json" | "har" | "ipynb" | "geojson" | "webmanifest" => Some(Dialect::Json),
        _ => None,
    }
}

/// `text` with its comments and trailing commas turned into spaces: same
/// length and line breaks, so positions in it are positions in `text`.
pub fn blank_comments(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    // The quote that opened the string we are in (JSON5 also has '…').
    let (mut i, mut in_str) = (0, None::<u8>);
    while i < b.len() {
        let c = b[i];
        if let Some(q) = in_str {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == q {
                in_str = None;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' | b'\'' => in_str = Some(c),
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    // Comment bytes (any, also UTF-8) become spaces: still valid UTF-8.
                    out[i] = b' ';
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                let end = (i + 2).min(b.len());
                for (k, o) in out.iter_mut().enumerate().take(end).skip(start) {
                    if b[k] != b'\n' {
                        *o = b' ';
                    }
                }
                i = end;
                continue;
            }
            b',' => {
                // A trailing comma: only blanks or comments before `]` / `}`.
                let mut j = i + 1;
                loop {
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if b.get(j) == Some(&b'/') && b.get(j + 1) == Some(&b'/') {
                        while j < b.len() && b[j] != b'\n' {
                            j += 1;
                        }
                    } else if b.get(j) == Some(&b'/') && b.get(j + 1) == Some(&b'*') {
                        j += 2;
                        while j < b.len() && !(b[j] == b'*' && b.get(j + 1) == Some(&b'/')) {
                            j += 1;
                        }
                        j += 2;
                    } else {
                        break;
                    }
                }
                if matches!(b.get(j), Some(b']') | Some(b'}')) {
                    out[i] = b' ';
                }
            }
            _ => {}
        }
        i += 1;
    }
    // Multi-byte characters are either kept whole or fully blanked: valid UTF-8.
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

fn syntax(e: &serde_json::Error, line_offset: usize) -> DataProblem {
    // serde_json: 1-based line and column (0 when unknown); its message ends with " at line L column C".
    let msg = e.to_string();
    let msg = msg.split(" at line ").next().unwrap_or_default().to_string();
    DataProblem::error(e.line().saturating_sub(1) + line_offset, e.column().saturating_sub(1), msg)
}

/// Parse `text` as `d` (JSON5 as JSONC). JSON Lines: an array of the lines' values.
pub fn parse(text: &str, d: Dialect) -> Result<Value, DataProblem> {
    match d {
        Dialect::Json => serde_json::from_str(text).map_err(|e| syntax(&e, 0)),
        Dialect::Jsonc => serde_json::from_str(&blank_comments(text)).map_err(|e| syntax(&e, 0)),
        Dialect::Json5 => json5::from_str(text).map_err(|e| {
            let at = e.position().map(|p| (p.line, p.column)).unwrap_or((0, 0));
            let msg = e.to_string();
            DataProblem::error(at.0, at.1, msg.split(" at line ").next().unwrap_or(&msg).to_string())
        }),
        Dialect::Lines => {
            let mut all = vec![];
            for (n, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                all.push(serde_json::from_str(line).map_err(|e| syntax(&e, n))?);
            }
            Ok(Value::Array(all))
        }
    }
}

/// Where each value is: JSON pointer ("" = the whole document, "/a/0") →
/// (line, column) of its first character, both 0-based. Tolerant: a broken
/// document gives what was found before the break. JSON Lines: value n is "/n".
pub fn locate(text: &str, d: Dialect) -> HashMap<String, (usize, usize)> {
    let mut out = HashMap::new();
    match d {
        Dialect::Lines => {
            let mut n = 0;
            for (ln, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                // Each line is scanned alone: its positions move to the file's line.
                let mut one = HashMap::new();
                Scan::new(line).value(&format!("/{n}"), &mut one, &mut vec![]);
                out.extend(one.into_iter().map(|(k, (_, c))| (k, (ln, c))));
                n += 1;
            }
        }
        _ => {
            let blanked = if d == Dialect::Json { text.to_string() } else { blank_comments(text) };
            Scan::new(&blanked).value("", &mut out, &mut vec![]);
        }
    }
    out
}

/// Keys given twice in the same object (most readers keep the later one,
/// silently): a warning on each repeat.
pub fn duplicate_keys(text: &str, d: Dialect) -> Vec<DataProblem> {
    let mut dups = vec![];
    match d {
        Dialect::Lines => {
            for (ln, line) in text.lines().enumerate() {
                let mut found = vec![];
                Scan::new(line).value("", &mut HashMap::new(), &mut found);
                dups.extend(found.into_iter().map(|p| DataProblem { line: ln, ..p }));
            }
        }
        _ => {
            let blanked = if d == Dialect::Json { text.to_string() } else { blank_comments(text) };
            Scan::new(&blanked).value("", &mut HashMap::new(), &mut dups);
        }
    }
    dups
}

/// Escape a key for a JSON pointer (RFC 6901).
fn pointer_key(k: &str) -> String {
    k.replace('~', "~0").replace('/', "~1")
}

/// A tolerant scanner recording where values start.
struct Scan<'a> {
    b: &'a [u8],
    i: usize,
    line: usize,
    col: usize,
}

impl<'a> Scan<'a> {
    fn new(text: &'a str) -> Self {
        Scan { b: text.as_bytes(), i: 0, line: 0, col: 0 }
    }

    fn bump(&mut self) {
        if let Some(&c) = self.b.get(self.i) {
            if c == b'\n' {
                self.line += 1;
                self.col = 0;
            } else if c & 0xC0 != 0x80 {
                // Columns count characters, not UTF-8 continuation bytes.
                self.col += 1;
            }
            self.i += 1;
        }
    }

    fn ws(&mut self) {
        while self.b.get(self.i).is_some_and(|c| c.is_ascii_whitespace()) {
            self.bump();
        }
    }

    /// The string at the cursor ("…", or JSON5's '…'), unescaped.
    fn string(&mut self) -> Option<String> {
        let q = *self.b.get(self.i).filter(|c| matches!(c, b'"' | b'\''))?;
        self.bump();
        let start = self.i;
        while let Some(&c) = self.b.get(self.i) {
            if c == b'\\' {
                self.bump();
                self.bump();
                continue;
            }
            if c == q {
                let raw = std::str::from_utf8(&self.b[start..self.i]).unwrap_or_default();
                self.bump();
                return Some(serde_json::from_str::<String>(&format!("\"{raw}\"")).unwrap_or_else(|_| raw.to_string()));
            }
            if c == b'\n' {
                return None;
            }
            self.bump();
        }
        None
    }

    /// Scan one value at `ptr`; false = the document breaks here.
    fn value(&mut self, ptr: &str, out: &mut HashMap<String, (usize, usize)>, dups: &mut Vec<DataProblem>) -> bool {
        self.ws();
        let Some(&c) = self.b.get(self.i) else { return false };
        out.insert(ptr.to_string(), (self.line, self.col));
        match c {
            b'{' => {
                self.bump();
                let mut seen: Vec<String> = vec![];
                loop {
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b'}') => {
                            self.bump();
                            return true;
                        }
                        Some(b',') => self.bump(),
                        // A key: quoted, or (JSON5) a bare identifier.
                        Some(&c) if c == b'"' || c == b'\'' || c == b'_' || c == b'$' || c.is_ascii_alphabetic() || c >= 0x80 => {
                            let (kl, kc) = (self.line, self.col);
                            let k = if c == b'"' || c == b'\'' {
                                let Some(k) = self.string() else { return false };
                                k
                            } else {
                                let start = self.i;
                                while self.b.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$') || *c >= 0x80) {
                                    self.bump();
                                }
                                String::from_utf8_lossy(&self.b[start..self.i]).into_owned()
                            };
                            if seen.contains(&k) {
                                dups.push(DataProblem::warning(kl, kc, format!("Duplicate key \"{k}\": the later value is the one read")));
                            } else {
                                seen.push(k.clone());
                            }
                            self.ws();
                            if self.b.get(self.i) != Some(&b':') {
                                return false;
                            }
                            self.bump();
                            if !self.value(&format!("{ptr}/{}", pointer_key(&k)), out, dups) {
                                return false;
                            }
                        }
                        _ => return false,
                    }
                }
            }
            b'[' => {
                self.bump();
                let mut n = 0;
                loop {
                    self.ws();
                    match self.b.get(self.i) {
                        Some(b']') => {
                            self.bump();
                            return true;
                        }
                        Some(b',') => self.bump(),
                        Some(_) => {
                            if !self.value(&format!("{ptr}/{n}"), out, dups) {
                                return false;
                            }
                            n += 1;
                        }
                        None => return false,
                    }
                }
            }
            b'"' | b'\'' => self.string().is_some(),
            _ => {
                // A number, true, false, null: up to the next delimiter.
                let start = self.i;
                while self.b.get(self.i).is_some_and(|c| !matches!(c, b',' | b'}' | b']') && !c.is_ascii_whitespace()) {
                    self.bump();
                }
                self.i > start
            }
        }
    }
}

/// The position of a value, or of its nearest located ancestor (a schema
/// error about a missing property points at its object).
pub fn nearest<'m>(at: &'m HashMap<String, (usize, usize)>, ptr: &str) -> Option<&'m (usize, usize)> {
    let mut p = ptr.to_string();
    loop {
        if let Some(v) = at.get(&p) {
            return Some(v);
        }
        if p.is_empty() {
            return None;
        }
        p.truncate(p.rfind('/').unwrap_or(0));
    }
}

/// The schema a document names with `"$schema"` (a file, relative to the
/// document, or a URL).
pub fn named_schema(doc: &Value, file: &Path) -> Option<super::schemas::SchemaRef> {
    doc.get("$schema").and_then(Value::as_str).map(|s| super::schemas::SchemaRef::named(s, file))
}

/// A JSONPath query (RFC 9535): each match's JSON pointer and value.
pub fn query(doc: &Value, path: &str) -> Result<Vec<(String, Value)>, String> {
    let p = serde_json_path::JsonPath::parse(path).map_err(|e| e.to_string())?;
    Ok(p.query_located(doc).into_iter().map(|n| (n.location().to_json_pointer(), n.node().clone())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_and_trailing_commas_blank_out_in_place() {
        let t = "{\n  // a ý\n  \"a\": 1, /* b */\n  \"s\": \"// not a comment\",\n}\n";
        let b = blank_comments(t);
        assert_eq!(b.len(), t.len());
        assert_eq!(b.lines().count(), t.lines().count());
        let v: Value = serde_json::from_str(&b).unwrap();
        assert_eq!(v["s"], "// not a comment");
        assert!(parse(t, Dialect::Json).is_err());
        assert_eq!(parse(t, Dialect::Jsonc).unwrap()["a"], 1);
    }

    #[test]
    fn syntax_errors_have_their_line() {
        let e = parse("{\n  \"a\": 1\n  \"b\": 2\n}", Dialect::Json).unwrap_err();
        assert_eq!(e.line, 2, "{e:?}");
        assert!(!e.message.contains(" at line "), "{e:?}");
        let e = parse("{\"a\":1}\n\n{\"b\":}\n", Dialect::Lines).unwrap_err();
        assert_eq!(e.line, 2);
        assert_eq!(parse("{\"a\":1}\n{\"b\":2}\n", Dialect::Lines).unwrap().as_array().unwrap().len(), 2);
    }

    #[test]
    fn values_are_located_and_duplicates_found() {
        let t = "{\n  \"name\": \"Đơn\",\n  \"items\": [\n    {\"sku\": \"a/b\", \"qty\": 2},\n    3\n  ],\n  \"name\": \"again\"\n}";
        let at = locate(t, Dialect::Json);
        assert_eq!(at[""], (0, 0));
        assert_eq!(at["/name"], (6, 10), "the later one");
        assert_eq!(at["/items/0/sku"], (3, 12));
        assert_eq!(at["/items/0/qty"], (3, 26));
        assert_eq!(at["/items/1"], (4, 4));
        let d = duplicate_keys(t, Dialect::Json);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].line, d[0].warning), (6, true));
        assert_eq!(nearest(&at, "/items/0/missing"), Some(&(3, 4)));
        let at = locate("{\"a\":1}\n\n{\"b\":[1,2]}\n", Dialect::Lines);
        assert_eq!(at["/1/b/1"].0, 2);
    }

    #[test]
    fn schema_errors_point_at_values() {
        let schema = serde_json::json!({ "type": "object", "required": ["id"], "properties": { "qty": { "type": "integer", "minimum": 1 } } });
        let doc = serde_json::json!({ "qty": 0 });
        let errs = super::super::schemas::errors(&schema, &doc).unwrap();
        assert!(errs.iter().any(|(p, m)| p.is_empty() && m.contains("id")), "{errs:?}");
        assert!(errs.iter().any(|(p, _)| p == "/qty"), "{errs:?}");
        assert!(super::super::schemas::errors(&serde_json::json!({ "type": 5 }), &doc).is_err());
    }

    #[test]
    fn jsonpath_gives_pointers() {
        let doc = serde_json::json!({ "items": [{ "sku": "a", "qty": 2 }, { "sku": "b", "qty": 5 }] });
        let r = query(&doc, "$.items[?@.qty > 3].sku").unwrap();
        assert_eq!(r, vec![("/items/1/sku".to_string(), serde_json::json!("b"))]);
        assert!(query(&doc, "$.items[").is_err());
    }

    #[test]
    fn json5_is_read_and_located() {
        let t = "// config\n{\n  name: 'Đơn',\n  port: 0x1F90,\n  tags: ['a', \"b\",],\n  name: 2,\n}\n";
        let v = parse(t, Dialect::Json5).unwrap();
        assert_eq!(v["port"], 8080);
        assert_eq!(v["tags"][1], "b");
        let at = locate(t, Dialect::Json5);
        assert_eq!(at["/tags/1"], (4, 14));
        assert_eq!(duplicate_keys(t, Dialect::Json5).first().map(|p| p.line), Some(5));
        let e = parse("{\n  a: 1\n  b: 2\n}", Dialect::Json5).unwrap_err();
        assert_eq!(e.line, 2, "{e:?}");
    }

    #[test]
    fn dialects_by_name() {
        assert_eq!(dialect(Path::new("a/package.json")), Some(Dialect::Json));
        assert_eq!(dialect(Path::new("tsconfig.json")), Some(Dialect::Jsonc));
        assert_eq!(dialect(Path::new(".vscode/settings.json")), Some(Dialect::Jsonc));
        assert_eq!(dialect(Path::new("log.ndjson")), Some(Dialect::Lines));
        assert_eq!(dialect(Path::new("a.yaml")), None);
    }
}
