//! Reformat Code (⌥⌘L / Ctrl+Alt+L, and the editor's right-click menu).
//!
//! Every language is formatted by the best formatter there is for it
//! (`app/intel/reformat.rs` picks):
//!
//! 1. kernway's own, here, for JSON, XML ([`json`], [`xml`]), SQL
//!    ([`sql::sql`]); and as the last resort CSS / SCSS / Less ([`css::css`])
//!    and Groovy / Gradle ([`braces::groovy`]);
//! 2. the file's language server (`textDocument/formatting`: rust-analyzer,
//!    gopls, clangd, jdtls, typescript-language-server…);
//! 3. the language's own command-line formatter when it is installed
//!    ([`external`]: prettier, ruff / black, gofmt, shfmt, clang-format…).
//!
//! For kernway's own formatters only the whitespace between tokens changes — never a value: numbers keep
//! every digit (`12345678901234567890.125` is not rounded through a float),
//! strings and escapes stay as written, XML keeps its entities (`&amp;`), CDATA,
//! comments, processing instructions and DOCTYPE. A file that is not
//! well-formed is left alone and the reason is returned.
//!
//! * JSON: 2-space indentation (IntelliJ's), `"key": value`, empty `{}` / `[]`
//!   kept on one line, `//` and `/* */` comments (JSONC) kept.
//! * XML: 4-space indentation (IntelliJ's), one tag per line, an element that
//!   holds only text kept on one line (`<name>Ánh</name>`), whitespace-only
//!   text dropped; text in mixed content is trimmed onto its own line.

pub mod braces;
pub mod css;
pub mod external;
pub mod sql;

/// Pretty-print JSON (JSONC comments allowed).
pub fn json(text: &str) -> Result<String, String> {
    // Well-formed first (comments stripped for the check only).
    let stripped = strip_json_comments(text);
    if !stripped.trim().is_empty() {
        serde_json::from_str::<&serde_json::value::RawValue>(stripped.trim()).map_err(|e| format!("not well-formed JSON: {e}"))?;
    }
    let ind = "  ";
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut depth = 0usize;
    let b: Vec<char> = text.chars().collect();
    let mut i = 0;
    let newline = |out: &mut String, depth: usize| {
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('\n');
        for _ in 0..depth {
            out.push_str(ind);
        }
    };
    while i < b.len() {
        let c = b[i];
        match c {
            '"' => {
                // A string, verbatim (escapes included).
                let start = i;
                i += 1;
                while i < b.len() && b[i] != '"' {
                    if b[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(b.len());
                out.extend(&b[start..i]);
                continue;
            }
            '/' if b.get(i + 1) == Some(&'/') => {
                let start = i;
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
                if !out.trim_end().is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.extend(&b[start..i]);
                newline(&mut out, depth);
                continue;
            }
            '/' if b.get(i + 1) == Some(&'*') => {
                let start = i;
                i += 2;
                while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                out.extend(&b[start..i]);
                continue;
            }
            '{' | '[' => {
                // Empty: kept as `{}` / `[]`.
                let close = if c == '{' { '}' } else { ']' };
                let mut j = i + 1;
                while j < b.len() && b[j].is_whitespace() {
                    j += 1;
                }
                if b.get(j) == Some(&close) {
                    out.push(c);
                    out.push(close);
                    i = j + 1;
                    continue;
                }
                out.push(c);
                depth += 1;
                newline(&mut out, depth);
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(',');
                newline(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
        i += 1;
    }
    let mut out = out.trim_end().to_string();
    out.push('\n');
    Ok(out)
}

fn strip_json_comments(text: &str) -> String {
    let b: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == '"' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != '"' {
                if b[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            out.extend(&b[start..i]);
        } else if b[i] == '/' && b.get(i + 1) == Some(&'/') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
        } else if b[i] == '/' && b.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == '*' && b[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// One piece of an XML document.
#[derive(Debug, PartialEq)]
enum Tok<'a> {
    /// `<?…?>`, `<!--…-->`, `<!DOCTYPE …>`, `<![CDATA[…]]>`: kept as written.
    Other(&'a str),
    Open(&'a str),
    Close(&'a str),
    SelfClosing(&'a str),
    Text(&'a str),
}

fn xml_tokens(s: &str) -> Result<Vec<Tok<'_>>, String> {
    let mut out = vec![];
    let mut i = 0;
    let line_of = |at: usize| s[..at].matches('\n').count() + 1;
    while i < s.len() {
        let rest = &s[i..];
        if !rest.starts_with('<') {
            let end = rest.find('<').unwrap_or(rest.len());
            out.push(Tok::Text(&rest[..end]));
            i += end;
            continue;
        }
        let (end, tok) = if rest.starts_with("<!--") {
            let e = rest.find("-->").ok_or_else(|| format!("line {}: a comment is not closed", line_of(i)))? + 3;
            (e, Tok::Other(&rest[..e]))
        } else if rest.starts_with("<![CDATA[") {
            let e = rest.find("]]>").ok_or_else(|| format!("line {}: CDATA is not closed", line_of(i)))? + 3;
            (e, Tok::Other(&rest[..e]))
        } else if rest.starts_with("<?") {
            let e = rest.find("?>").ok_or_else(|| format!("line {}: <? is not closed", line_of(i)))? + 2;
            (e, Tok::Other(&rest[..e]))
        } else if rest.starts_with("<!") {
            // DOCTYPE, with an internal subset in [ … ].
            let mut depth = 0;
            let mut e = None;
            for (k, ch) in rest.char_indices() {
                match ch {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    '>' if depth == 0 => {
                        e = Some(k + 1);
                        break;
                    }
                    _ => {}
                }
            }
            let e = e.ok_or_else(|| format!("line {}: <! is not closed", line_of(i)))?;
            (e, Tok::Other(&rest[..e]))
        } else {
            // A tag: to its `>` outside quoted attribute values.
            let mut q: Option<char> = None;
            let mut e = None;
            for (k, ch) in rest.char_indices().skip(1) {
                match (q, ch) {
                    (None, '"' | '\'') => q = Some(ch),
                    (Some(x), c) if c == x => q = None,
                    (None, '>') => {
                        e = Some(k + 1);
                        break;
                    }
                    _ => {}
                }
            }
            let e = e.ok_or_else(|| format!("line {}: a tag is not closed", line_of(i)))?;
            let t = &rest[..e];
            let tok = if t.starts_with("</") {
                Tok::Close(t)
            } else if t.ends_with("/>") {
                Tok::SelfClosing(t)
            } else {
                Tok::Open(t)
            };
            (e, tok)
        };
        out.push(tok);
        i += end;
    }
    Ok(out)
}

fn tag_name(t: &str) -> &str {
    t.trim_start_matches("</").trim_start_matches('<').split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("")
}

/// Pretty-print XML (it must be well-formed).
pub fn xml(text: &str) -> Result<String, String> {
    roxmltree::Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }).map_err(|e| format!("not well-formed XML: {e}"))?;
    let toks = xml_tokens(text)?;
    let ind = "    ";
    let mut out = String::with_capacity(text.len() + text.len() / 3);
    let mut depth = 0usize;
    let line = |out: &mut String, depth: usize, s: &str| {
        if !out.is_empty() {
            out.push('\n');
        }
        for _ in 0..depth {
            out.push_str(ind);
        }
        out.push_str(s);
    };
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Tok::Open(t) => {
                // <a>text</a> (or <a></a>): one line.
                let name = tag_name(t);
                let text_then_close = |k: usize| matches!(toks.get(k), Some(Tok::Close(c)) if tag_name(c) == name);
                if text_then_close(i + 1) {
                    if let Tok::Close(c) = &toks[i + 1] {
                        line(&mut out, depth, &format!("{t}{c}"));
                    }
                    i += 2;
                    continue;
                }
                if let Some(Tok::Text(x)) = toks.get(i + 1)
                    && text_then_close(i + 2)
                    && !x.contains('\n')
                    && let Tok::Close(c) = &toks[i + 2]
                {
                    // Inline text kept exactly (its spaces are data).
                    line(&mut out, depth, &format!("{t}{x}{c}"));
                    i += 3;
                    continue;
                }
                line(&mut out, depth, t);
                depth += 1;
            }
            Tok::Close(t) => {
                depth = depth.saturating_sub(1);
                line(&mut out, depth, t);
            }
            Tok::SelfClosing(t) | Tok::Other(t) => line(&mut out, depth, t),
            Tok::Text(x) => {
                let x = x.trim();
                if !x.is_empty() {
                    line(&mut out, depth, x);
                }
            }
        }
        i += 1;
    }
    out.push('\n');
    Ok(out)
}

/// kernway's own formatters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    Json,
    Xml,
    Sql,
    /// CSS / SCSS / Less: used when prettier is not installed.
    Css,
    /// Groovy / Gradle / Jenkinsfile re-indented: their server does not format.
    Groovy,
}

/// kernway's own formatter for a file name (`.xml`, `.json`, `.sql`…), if there is one.
pub fn builtin(p: &std::path::Path) -> Option<Builtin> {
    if p.file_name().is_some_and(|n| n == "Jenkinsfile") {
        return Some(Builtin::Groovy);
    }
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "json" | "jsonc" | "json5" | "har" => Builtin::Json,
        "xml" | "xsd" | "xsl" | "xslt" | "wsdl" | "pom" | "svg" | "plist" | "jrxml" | "xhtml" => Builtin::Xml,
        "sql" | "ddl" | "dml" | "pks" | "pkb" | "pls" | "plsql" => Builtin::Sql,
        "css" | "scss" | "less" => Builtin::Css,
        "groovy" | "gradle" | "gvy" | "gy" | "gsh" => Builtin::Groovy,
        _ => return None,
    })
}

/// Run a built-in formatter (`dialect` matters for SQL).
pub fn run_builtin(b: Builtin, text: &str, dialect: crate::sqlsim::lex::Dialect) -> Result<String, String> {
    match b {
        Builtin::Json => json(text),
        Builtin::Xml => xml(text),
        Builtin::Sql => sql::sql(text, dialect),
        Builtin::Css => css::css(text),
        Builtin::Groovy => braces::groovy(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_indented_and_values_are_untouched() {
        let src = r#"{"id":12345678901234567890.125,"name":"Ánh \"A\" \u00e9","tags":["a","b"],"empty":{},"none":[],"nested":{"x":[1,{"y":null}]}}"#;
        let want = "{\n  \"id\": 12345678901234567890.125,\n  \"name\": \"Ánh \\\"A\\\" \\u00e9\",\n  \"tags\": [\n    \"a\",\n    \"b\"\n  ],\n  \"empty\": {},\n  \"none\": [],\n  \"nested\": {\n    \"x\": [\n      1,\n      {\n        \"y\": null\n      }\n    ]\n  }\n}\n";
        assert_eq!(json(src).unwrap(), want);
        assert_eq!(json(&json(src).unwrap()).unwrap(), want, "formatting twice changes nothing");
        // The same value.
        let a: serde_json::Value = serde_json::from_str(src).unwrap();
        let b: serde_json::Value = serde_json::from_str(&json(src).unwrap()).unwrap();
        assert_eq!(a, b);
        assert!(json("{\"a\": 1,").unwrap_err().contains("not well-formed JSON"));
    }

    #[test]
    fn jsonc_comments_stay() {
        let src = "{// the port\n\"port\":8080,/* old */\"host\":\"x\"}";
        let f = json(src).unwrap();
        assert!(f.contains("// the port") && f.contains("/* old */") && f.contains("\"port\": 8080"), "{f}");
    }

    #[test]
    fn xml_is_indented_and_content_is_untouched() {
        let src = r#"<?xml version="1.0" encoding="UTF-8"?><!-- groups --><rows screen="function-groups"><row><groupId>BILLING_VIEW</groupId><title>Billing &amp; view</title><descr> two  spaces </descr><note><![CDATA[<b>x</b>]]></note><empty/><e></e></row></rows>"#;
        let want = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- groups -->\n<rows screen=\"function-groups\">\n    <row>\n        <groupId>BILLING_VIEW</groupId>\n        <title>Billing &amp; view</title>\n        <descr> two  spaces </descr>\n        <note>\n            <![CDATA[<b>x</b>]]>\n        </note>\n        <empty/>\n        <e></e>\n    </row>\n</rows>\n";
        assert_eq!(xml(src).unwrap(), want);
        assert_eq!(xml(&xml(src).unwrap()).unwrap(), want, "formatting twice changes nothing");
        assert!(xml("<a><b></a>").unwrap_err().contains("not well-formed XML"));
        // Attribute values with '>' inside stay whole.
        assert_eq!(xml("<a x=\"1>2\"><b/></a>").unwrap(), "<a x=\"1>2\">\n    <b/>\n</a>\n");
    }

    #[test]
    fn files_by_extension() {
        let b = |f: &str| builtin(std::path::Path::new(f));
        assert_eq!(b("a.json"), Some(Builtin::Json));
        assert_eq!(b("pom.xml"), Some(Builtin::Xml));
        assert_eq!(b("q.sql"), Some(Builtin::Sql));
        assert_eq!(b("a.scss"), Some(Builtin::Css));
        assert_eq!(b("a.rs"), None, "Rust: its language server or rustfmt");
    }
}
