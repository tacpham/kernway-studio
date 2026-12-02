//! YAML: documents as `serde_json::Value` with the position of every value,
//! so problems found on the value (e.g. JSON Schema errors, which report a
//! JSON pointer) can be shown on the right YAML line.
//!
//! Built on yaml-rust2's event parser rather than `YamlLoader`, because the
//! loader drops positions. Its `Marker` line is 1-based and its column is
//! 0-based (in chars); everything here is 0-based.

use super::DataProblem;
use serde_json::{Map, Number, Value};
use std::collections::{HashMap, HashSet};
use yaml_rust2::parser::{Event, Parser, Tag};
use yaml_rust2::scanner::{Marker, ScanError, TScalarStyle};

/// One YAML document: its value, where each value starts (JSON pointer -> 0-based (line, col)), and the line it starts on.
pub struct Document {
    pub value: Value,
    pub at: HashMap<String, (usize, usize)>,
    pub line: usize,
}

/// Every document of a YAML text (`---` separated). A syntax error -> Err with its 0-based line/col and the parser's message (without its own " at line…" suffix if it has one).
pub fn documents(text: &str) -> Result<Vec<Document>, DataProblem> {
    let (docs, _) = parse(text).map_err(|e| {
        let (line, col) = pos(e.marker());
        DataProblem::error(line, col, e.info().to_string())
    })?;
    Ok(docs)
}

/// Keys given twice in the same mapping: a warning on each repeat (line/col of the repeated key), message `Duplicate key "k": the later value is the one read`.
pub fn duplicate_keys(text: &str) -> Vec<DataProblem> {
    // A text that does not parse has its syntax error reported elsewhere.
    parse(text).map(|(_, dups)| dups).unwrap_or_default()
}

/// The `# yaml-language-server: $schema=<url or path>` modeline (VS Code's convention), anywhere in the leading comment lines or any comment line; the URL/path as written.
pub fn modeline_schema(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix('#')?.trim_start();
        let rest = rest.strip_prefix("yaml-language-server:")?.trim_start();
        let url = rest.strip_prefix("$schema=")?.split_whitespace().next()?;
        (!url.is_empty()).then(|| url.to_string())
    })
}

/// Marker -> 0-based (line, col).
fn pos(m: &Marker) -> (usize, usize) {
    (m.line().saturating_sub(1), m.col())
}

/// A parsed node, before it becomes a `Value`; keeps marks and anchors.
enum Node {
    Scalar { text: String, style: TScalarStyle, tag: Option<Tag>, anchor: usize, at: (usize, usize) },
    Seq { items: Vec<Node>, anchor: usize, at: (usize, usize) },
    Map { pairs: Vec<(Node, Node)>, anchor: usize, at: (usize, usize) },
    Alias { id: usize, at: (usize, usize) },
}

impl Node {
    fn at(&self) -> (usize, usize) {
        match self {
            Node::Scalar { at, .. } | Node::Seq { at, .. } | Node::Map { at, .. } | Node::Alias { at, .. } => *at,
        }
    }
}

/// Parse all documents, returning them plus the duplicate-key warnings.
fn parse(text: &str) -> Result<(Vec<Document>, Vec<DataProblem>), ScanError> {
    let mut parser = Parser::new_from_str(text);
    let mut docs = Vec::new();
    let mut dups = Vec::new();
    loop {
        let (ev, mark) = parser.next_token()?;
        match ev {
            Event::StreamEnd => break,
            Event::DocumentStart => {
                let line = pos(&mark).0;
                let (ev, mark) = parser.next_token()?;
                let root = read_node(&mut parser, ev, mark)?;
                // Consume the DocumentEnd.
                parser.next_token()?;
                // An empty document (empty text, only comments, a bare `---`) is no document.
                if is_empty_root(&root) {
                    continue;
                }
                let mut b = Builder { anchors: HashMap::new(), at: HashMap::new(), dups: &mut dups };
                let value = b.value(&root, Some(String::new()));
                docs.push(Document { value, at: b.at, line });
            }
            _ => {}
        }
    }
    Ok((docs, dups))
}

/// True for an untagged, unanchored empty plain scalar: what the parser yields for an empty document.
fn is_empty_root(n: &Node) -> bool {
    matches!(n, Node::Scalar { text, style: TScalarStyle::Plain, tag: None, anchor: 0, .. } if text.is_empty())
}

/// Read one node whose first event is `ev`.
fn read_node(p: &mut Parser<std::str::Chars<'_>>, ev: Event, mark: Marker) -> Result<Node, ScanError> {
    let at = pos(&mark);
    Ok(match ev {
        Event::Scalar(text, style, anchor, tag) => Node::Scalar { text, style, tag, anchor, at },
        Event::Alias(id) => Node::Alias { id, at },
        Event::SequenceStart(anchor, _) => {
            let mut items = Vec::new();
            loop {
                let (ev, mark) = p.next_token()?;
                if ev == Event::SequenceEnd {
                    break;
                }
                items.push(read_node(p, ev, mark)?);
            }
            Node::Seq { items, anchor, at }
        }
        Event::MappingStart(anchor, _) => {
            let mut pairs = Vec::new();
            loop {
                let (ev, mark) = p.next_token()?;
                if ev == Event::MappingEnd {
                    break;
                }
                let key = read_node(p, ev, mark)?;
                let (ev, mark) = p.next_token()?;
                let value = read_node(p, ev, mark)?;
                pairs.push((key, value));
            }
            // A block mapping's start mark sits on its first `:`, so the
            // mapping really starts at its first key when that is earlier.
            let at = pairs.first().map_or(at, |(k, _)| at.min(k.at()));
            Node::Map { pairs, anchor, at }
        }
        _ => return Err(ScanError::new(mark, "unexpected event")),
    })
}

/// Turns nodes into values, recording anchors, positions and duplicate keys.
struct Builder<'a> {
    anchors: HashMap<usize, Value>,
    at: HashMap<String, (usize, usize)>,
    dups: &'a mut Vec<DataProblem>,
}

impl Builder<'_> {
    /// Convert `n`; `ptr` is its JSON pointer, or None inside an alias'd copy / a key (no positions needed).
    fn value(&mut self, n: &Node, ptr: Option<String>) -> Value {
        if let Some(p) = &ptr {
            self.at.insert(p.clone(), n.at());
        }
        let (v, anchor) = match n {
            Node::Alias { id, .. } => (self.anchors.get(id).cloned().unwrap_or(Value::Null), 0),
            Node::Scalar { text, style, tag, anchor, .. } => (scalar(text, *style, tag.as_ref()), *anchor),
            Node::Seq { items, anchor, .. } => {
                let arr = items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| self.value(item, ptr.as_ref().map(|p| format!("{p}/{i}"))))
                    .collect();
                (Value::Array(arr), *anchor)
            }
            Node::Map { pairs, anchor, .. } => (Value::Object(self.mapping(pairs, ptr.as_deref())), *anchor),
        };
        if anchor != 0 {
            self.anchors.insert(anchor, v.clone());
        }
        v
    }

    fn mapping(&mut self, pairs: &[(Node, Node)], ptr: Option<&str>) -> Map<String, Value> {
        // Own keys win over merged ones wherever the `<<` sits, so collect them first.
        let keys: Vec<Option<String>> = pairs
            .iter()
            .map(|(k, _)| if is_merge_key(k) { None } else { Some(self.key(k)) })
            .collect();
        let own: HashSet<String> = keys.iter().flatten().cloned().collect();
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Map::new();
        for ((k, v), key) in pairs.iter().zip(keys) {
            match key {
                None => {
                    // `<<: *a` or `<<: [*a, *b]`: earlier sources win.
                    let src = self.value(v, None);
                    let sources = match src {
                        Value::Array(a) => a,
                        other => vec![other],
                    };
                    for s in sources {
                        if let Value::Object(m) = s {
                            for (mk, mv) in m {
                                if !own.contains(&mk) && !out.contains_key(&mk) {
                                    out.insert(mk, mv);
                                }
                            }
                        }
                    }
                }
                Some(key) => {
                    if !seen.insert(key.clone()) {
                        let (line, col) = k.at();
                        self.dups.push(DataProblem::warning(
                            line,
                            col,
                            format!("Duplicate key \"{key}\": the later value is the one read"),
                        ));
                    }
                    let child = ptr.map(|p| format!("{p}/{}", escape(&key)));
                    let value = self.value(v, child);
                    out.insert(key, value);
                }
            }
        }
        out
    }

    /// The object key for a key node: scalar text as written, else compact JSON.
    fn key(&mut self, k: &Node) -> String {
        match k {
            Node::Scalar { text, anchor, style, tag, .. } => {
                if *anchor != 0 {
                    self.anchors.insert(*anchor, scalar(text, *style, tag.as_ref()));
                }
                text.clone()
            }
            other => match self.value(other, None) {
                Value::String(s) => s,
                v => v.to_string(),
            },
        }
    }
}

fn is_merge_key(k: &Node) -> bool {
    matches!(k, Node::Scalar { text, style: TScalarStyle::Plain, .. } if text == "<<")
}

/// RFC 6901 escaping of one pointer segment.
fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Resolve a scalar per the YAML 1.2 core schema.
fn scalar(text: &str, style: TScalarStyle, tag: Option<&Tag>) -> Value {
    let forced_str = tag.is_some_and(|t| t.suffix == "str" || t.suffix.ends_with(":str"));
    if style != TScalarStyle::Plain || forced_str {
        return Value::String(text.to_string());
    }
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
        "true" | "True" | "TRUE" => return Value::Bool(true),
        "false" | "False" | "FALSE" => return Value::Bool(false),
        _ => {}
    }
    if let Some(n) = integer(text) {
        return n;
    }
    if is_float(text)
        && let Some(n) = text.parse::<f64>().ok().and_then(Number::from_f64)
    {
        return Value::Number(n);
    }
    // Includes .inf / .nan: JSON has no such numbers, so keep the text.
    Value::String(text.to_string())
}

fn integer(text: &str) -> Option<Value> {
    let radix = |digits: &str, r: u32| -> Option<Value> {
        if digits.is_empty() {
            return None;
        }
        u64::from_str_radix(digits, r).ok().map(|n| Value::Number(n.into()))
    };
    if let Some(h) = text.strip_prefix("0x") {
        return radix(h, 16);
    }
    if let Some(o) = text.strip_prefix("0o") {
        return radix(o, 8);
    }
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let plain = text.strip_prefix('+').unwrap_or(text);
    if let Ok(n) = plain.parse::<i64>() {
        return Some(Value::Number(n.into()));
    }
    if let Ok(n) = plain.parse::<u64>() {
        return Some(Value::Number(n.into()));
    }
    // Too big for an integer: a float if it fits, else the text.
    Some(
        plain
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(text.to_string())),
    )
}

/// `[-+]? ( \.[0-9]+ | [0-9]+ ( \.[0-9]* )? ) ( [eE] [-+]? [0-9]+ )?`
fn is_float(text: &str) -> bool {
    let s = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (mantissa, exp) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let (int, frac) = match mantissa.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (mantissa, None),
    };
    let digits = |d: &str| d.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match frac {
        Some(f) => digits(int) && digits(f) && !(int.is_empty() && f.is_empty()),
        None => !int.is_empty() && digits(int),
    };
    let exp_ok = exp.is_none_or(|e| {
        let e = e.strip_prefix(['-', '+']).unwrap_or(e);
        !e.is_empty() && digits(e)
    });
    mantissa_ok && exp_ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn one(text: &str) -> Document {
        let mut docs = documents(text).expect("parses");
        assert_eq!(docs.len(), 1);
        docs.remove(0)
    }

    #[test]
    fn values_and_types() {
        let d = one(concat!(
            "n: ~\nn2:\nn3: NULL\nb: True\nb2: false\ni: 42\nneg: -7\nplus: +3\nhex: 0x1F\noct: 0o17\n",
            "f: .5\ne: 1e3\nf2: -2.25\nbig: 123456789012345678901234567890\ns: hello world\n",
            "q: '42'\ndq: \"true\"\nlit: |\n  line\nfold: >\n  a\n  b\nver: 1.2.3\n",
        ));
        assert_eq!(
            d.value,
            json!({
                "n": null, "n2": null, "n3": null, "b": true, "b2": false,
                "i": 42, "neg": -7, "plus": 3, "hex": 31, "oct": 15,
                "f": 0.5, "e": 1000.0, "f2": -2.25, "big": 1.2345678901234568e29,
                "s": "hello world", "q": "42", "dq": "true", "lit": "line\n", "fold": "a b\n",
                "ver": "1.2.3"
            })
        );
    }

    #[test]
    fn inf_nan_and_str_tag_stay_strings() {
        let d = one("a: .inf\nb: -.inf\nc: .nan\nd: !!str 123\ne: !custom 5\n");
        assert_eq!(d.value, json!({"a": ".inf", "b": "-.inf", "c": ".nan", "d": "123", "e": 5}));
    }

    #[test]
    fn key_order_and_non_string_keys() {
        let d = one("z: 1\na: 2\nm: 3\n1: one\ntrue: t\n? [x, y]\n: c\n");
        let keys: Vec<&String> = d.value.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["z", "a", "m", "1", "true", "[\"x\",\"y\"]"]);
    }

    #[test]
    fn nested_pointer_positions() {
        let d = one("name: Shop\nitems:\n  - id: 1\n    tags: [a, b]\n  - id: 2\n    a/b~c: x\n");
        assert_eq!(d.line, 0);
        assert_eq!(d.at[""], (0, 0));
        assert_eq!(d.at["/name"], (0, 6));
        assert_eq!(d.at["/items"], (2, 2));
        assert_eq!(d.at["/items/0"], (2, 4));
        assert_eq!(d.at["/items/0/id"], (2, 8));
        assert_eq!(d.at["/items/0/tags"], (3, 10));
        assert_eq!(d.at["/items/0/tags/1"], (3, 14));
        assert_eq!(d.at["/items/1"], (4, 4));
        assert_eq!(d.at["/items/1/a~1b~0c"], (5, 11));
    }

    #[test]
    fn unicode_preserved_and_columns_in_chars() {
        let d = one("title: Đơn hàng\nĐơn: [1, 2]\n");
        assert_eq!(d.value, json!({"title": "Đơn hàng", "Đơn": [1, 2]}));
        assert_eq!(d.at["/title"], (0, 7));
        assert_eq!(d.at["/Đơn/1"], (1, 9));
    }

    #[test]
    fn multi_document_positions() {
        let docs = documents("a: 1\n---\nb: 2\n---\nc: [3]\n").unwrap();
        assert_eq!(docs.len(), 3);
        assert_eq!(docs.iter().map(|d| d.line).collect::<Vec<_>>(), [0, 1, 3]);
        assert_eq!(docs[1].value, json!({"b": 2}));
        assert_eq!(docs[1].at["/b"], (2, 3));
        assert_eq!(docs[2].at["/c/0"], (4, 4));
        assert!(!docs[2].at.contains_key("/a"));
    }

    #[test]
    fn empty_and_comment_only_texts_have_no_documents() {
        assert!(documents("").unwrap().is_empty());
        assert!(documents("# just a comment\n\n# another\n").unwrap().is_empty());
        assert_eq!(documents("---\n# c\n---\na: 1\n").unwrap().len(), 1);
    }

    #[test]
    fn anchors_and_aliases() {
        let d = one("base: &b\n  x: 1\n  y: [2]\ncopy: *b\nlist:\n  - *b\n");
        assert_eq!(d.value["copy"], json!({"x": 1, "y": [2]}));
        assert_eq!(d.value["list"][0], d.value["base"]);
        assert_eq!(d.at["/copy"], (3, 6));
        assert_eq!(d.at["/list/0"], (5, 4));
        assert!(!d.at.contains_key("/copy/x"));
    }

    #[test]
    fn merge_keys_compose_like() {
        let text = concat!(
            "x-service: &service\n",
            "  image: base\n",
            "  restart: always\n",
            "x-env: &env\n",
            "  restart: never\n",
            "  env: prod\n",
            "services:\n",
            "  a:\n",
            "    <<: *service\n",
            "    image: x\n",
            "  b:\n",
            "    restart: on-failure\n",
            "    <<: [*service, *env]\n",
        );
        let d = one(text);
        assert_eq!(d.value["services"]["a"], json!({"image": "x", "restart": "always"}));
        assert_eq!(d.value["services"]["b"], json!({"restart": "on-failure", "image": "base", "env": "prod"}));
        assert!(d.value["services"]["a"].get("<<").is_none());
        assert_eq!(d.at["/services/a/image"], (9, 11));
        assert!(duplicate_keys(text).is_empty());
    }

    #[test]
    fn duplicate_keys_warned_on_repeat() {
        let text = "a: 1\nb:\n  c: 1\n  c: 2\na: 3\n";
        let dups = duplicate_keys(text);
        assert_eq!(dups.len(), 2);
        assert_eq!((dups[0].line, dups[0].col), (3, 2));
        assert_eq!(dups[0].message, "Duplicate key \"c\": the later value is the one read");
        assert!(dups[0].warning);
        assert_eq!((dups[1].line, dups[1].col), (4, 0));
        assert_eq!(one(text).value, json!({"a": 3, "b": {"c": 2}}));
    }

    #[test]
    fn modeline() {
        let text = "# hello\n# yaml-language-server: $schema=https://json.schemastore.org/compose.json\na: 1\n";
        assert_eq!(modeline_schema(text).as_deref(), Some("https://json.schemastore.org/compose.json"));
        assert_eq!(modeline_schema("a: 1\n  #yaml-language-server: $schema=./s.json\n").as_deref(), Some("./s.json"));
        assert_eq!(modeline_schema("a: 1 # no modeline\n"), None);
    }

    #[test]
    fn syntax_error_line() {
        let e = documents("a: 1\nb: [a, b\n").err().expect("error");
        assert!(!e.warning);
        assert!(e.line >= 1, "line {}", e.line);
        assert!(!e.message.contains(" at "), "{}", e.message);
    }
}
