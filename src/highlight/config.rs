//! Key / value and request files: TOML, properties / YAML, `.http`.

use super::*;

/// `[section]` like tags, `key = value` like properties (values scanned).
pub(super) fn toml(line: &str, out: &mut Vec<Span>) {
    let t = line.trim_start();
    if t.starts_with('[') {
        out.push((0, line.len(), Tok::Tag));
        return;
    }
    if t.starts_with('#') {
        out.push((0, line.len(), Tok::Comment));
        return;
    }
    match t.find('=') {
        Some(eq) => {
            let eq = line.len() - t.len() + eq;
            out.push((0, eq, Tok::Key));
            let mut vals = vec![];
            code(&line[eq..], ST_NONE, &TOML_VALUES, &mut vals);
            out.extend(vals.into_iter().map(|(a, b, k)| (a + eq, b + eq, k)));
        }
        None => out.push((0, line.len(), Tok::Text)),
    }
}


// ---- Properties / YAML ----

/// `key = value` (properties) or `key: value` (YAML). Values are tinted as
/// string, number/bool, or `${placeholder}`.
pub(super) fn props(line: &str, yaml: bool, out: &mut Vec<Span>) {
    let t = line.trim_start();
    let indent = line.len() - t.len();
    if t.starts_with('#') || (!yaml && t.starts_with('!')) {
        out.push((0, line.len(), Tok::Comment));
        return;
    }
    let sep = if yaml { t.find(": ").or_else(|| t.strip_suffix(':').map(|s| s.len())) } else { t.find(['=', ':']) };
    match sep {
        Some(p) => {
            out.push((0, indent + p, Tok::Key));
            let rest = &line[indent + p..];
            let v = rest.trim_start_matches([':', '=', ' ']);
            let vs = line.len() - v.len();
            out.push((indent + p, vs, Tok::Text));
            let tok = if v.starts_with('"') || v.starts_with('\'') {
                Tok::String
            } else if v.parse::<f64>().is_ok() || matches!(v, "true" | "false") {
                Tok::Number
            } else if v.contains("${") {
                Tok::Annotation
            } else {
                Tok::Text
            };
            out.push((vs, line.len(), tok));
        }
        None => out.push((0, line.len(), Tok::Text)),
    }
}


// ---- .http request files ----

/// `### name` and comments, `# @directives`, `METHOD url`, `Header: value`,
/// `@var = value`, `{{variables}}`; JSON bodies get strings and numbers.
/// Same token roles (and so the same colours) as every other language.
pub(super) fn http(line: &str, out: &mut Vec<Span>) {
    let t = line.trim_start();
    let start = line.len() - t.len();
    let n = line.len();
    if t.starts_with("###") {
        out.push((0, n, Tok::Comment));
        return;
    }
    if t.starts_with('#') || t.starts_with("//") {
        // "# @assert status == 200": the directive like an annotation.
        match t.find('@') {
            Some(at) => {
                let at = start + at;
                let end = line[at..].find(char::is_whitespace).map(|e| at + e).unwrap_or(n);
                out.push((0, at, Tok::Comment));
                out.push((at, end, Tok::Annotation));
                vars(line, end, n, Tok::Text, out);
            }
            None => out.push((0, n, Tok::Comment)),
        }
        return;
    }
    if t.starts_with('@') && t.contains('=') {
        let eq = start + t.find('=').unwrap();
        out.push((start, eq, Tok::Key));
        vars(line, eq, n, Tok::String, out);
        return;
    }
    let first = t.split_whitespace().next().unwrap_or("");
    const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT"];
    if METHODS.contains(&first) {
        out.push((start, start + first.len(), Tok::Keyword));
        vars(line, start + first.len(), n, Tok::Text, out);
        return;
    }
    // Header "Name: value" (no spaces in the name, not JSON).
    if let Some(c) = t.find(':')
        && c > 0
        && !t.starts_with('{')
        && !t.starts_with('"')
        && t[..c].chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        out.push((start, start + c, Tok::Key));
        vars(line, start + c, n, Tok::Text, out);
        return;
    }
    // Body: JSON-ish (strings, numbers, true/false/null), with {{variables}}.
    let mut body = vec![];
    c_like(line, false, &["true", "false", "null"], Flavor::Sql, &mut body);
    for (a, b, tok) in body {
        if tok == Tok::Text { vars(line, a, b, Tok::Text, out) } else { out.push((a, b, tok)) }
    }
}

/// `line[from..to]` as `base`, with `{{name}}` spans as annotations.
pub(super) fn vars(line: &str, from: usize, to: usize, base: Tok, out: &mut Vec<Span>) {
    let mut i = from;
    while i < to {
        match line[i..to].find("{{") {
            Some(o) => {
                let s = i + o;
                let e = line[s..to].find("}}").map(|e| s + e + 2).unwrap_or(to);
                if s > i {
                    out.push((i, s, base));
                }
                out.push((s, e, Tok::Annotation));
                i = e;
            }
            None => {
                out.push((i, to, base));
                break;
            }
        }
    }
}
