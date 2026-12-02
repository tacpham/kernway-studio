//! The C-like lexer shared by Java, Kotlin, C# and SQL, and their keyword tables.

use super::*;

pub(super) const JAVA_KW: &[&str] = &[
    "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class", "const", "continue",
    "default", "do", "double", "else", "enum", "extends", "final", "finally", "float", "for", "goto", "if",
    "implements", "import", "instanceof", "int", "interface", "long", "native", "new", "package", "private",
    "protected", "public", "return", "short", "static", "strictfp", "super", "switch", "synchronized", "this",
    "throw", "throws", "transient", "try", "void", "volatile", "while", "var", "record", "sealed", "permits",
    "yield", "true", "false", "null", "non-sealed",
];
pub(super) const KOTLIN_KW: &[&str] = &[
    "fun", "val", "var", "class", "object", "interface", "if", "else", "when", "for", "while", "do", "return",
    "package", "import", "private", "public", "internal", "protected", "override", "open", "data", "sealed",
    "companion", "null", "true", "false", "this", "super", "in", "is", "as", "try", "catch", "finally", "throw",
    "suspend", "lateinit", "by", "init", "constructor", "enum", "annotation", "inline", "reified", "typealias",
];
pub(super) const CS_KW: &[&str] = &[
    "abstract", "as", "base", "bool", "break", "byte", "case", "catch", "char", "checked", "class", "const",
    "continue", "decimal", "default", "delegate", "do", "double", "else", "enum", "event", "explicit", "extern",
    "false", "finally", "fixed", "float", "for", "foreach", "goto", "if", "implicit", "in", "int", "interface",
    "internal", "is", "lock", "long", "namespace", "new", "null", "object", "operator", "out", "override",
    "params", "private", "protected", "public", "readonly", "ref", "return", "sbyte", "sealed", "short",
    "sizeof", "stackalloc", "static", "string", "struct", "switch", "this", "throw", "true", "try", "typeof",
    "uint", "ulong", "unchecked", "unsafe", "ushort", "using", "virtual", "void", "volatile", "while",
    // contextual
    "var", "async", "await", "record", "init", "get", "set", "value", "yield", "when", "where", "with", "and",
    "or", "not", "dynamic", "nameof", "global", "required", "file", "scoped", "partial",
];
pub(super) const SQL_KW: &[&str] = &[
    "select", "from", "where", "and", "or", "not", "insert", "into", "values", "update", "set", "delete",
    "create", "table", "drop", "alter", "index", "join", "left", "right", "inner", "outer", "on", "group", "by",
    "order", "having", "limit", "offset", "as", "distinct", "union", "all", "null", "is", "in", "like", "between",
    "primary", "key", "foreign", "references", "default", "constraint", "begin", "commit", "rollback", "case",
    "when", "then", "else", "end", "exists", "with", "returning", "sequence", "view",
    // PL/SQL and MySQL stored programs
    "replace", "package", "body", "procedure", "function", "trigger", "return", "returns", "is", "declare", "cursor",
    "loop", "while", "for", "exit", "continue", "if", "elsif", "elseif", "exception", "raise", "others", "type",
    "record", "rowtype", "constant", "out", "inout", "nocopy", "open", "fetch", "close", "bulk", "collect", "forall",
    "execute", "immediate", "using", "pragma", "autonomous_transaction", "savepoint", "merge", "matched", "leave",
    "iterate", "repeat", "until", "do", "call", "handler", "signal", "delimiter", "definer", "deterministic",
    "reverse", "goto", "elsif", "number", "varchar2", "varchar", "integer", "int", "date", "timestamp", "boolean",
    "pls_integer", "binary_integer", "clob", "blob", "char", "decimal", "true", "false", "sqlexception", "found",
];


// ---- C-like lexer (Java, Kotlin, SQL) ----

pub(super) fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}

/// Shared scanner for brace languages and SQL. Plain text between tokens is
/// accumulated (`text_start`) and flushed as one `Text` span, so the output
/// stays short. `sql` switches on `--` comments and case-insensitive keywords.
/// Which C-like language a line is in: decides the few syntax differences
/// (the keyword table is passed apart, so `.http` bodies can reuse the lexer).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Flavor {
    /// Java, Kotlin, and JSON bodies of `.http` files.
    Java,
    CSharp,
    Sql,
}

pub(super) fn c_like(line: &str, mut in_block: bool, kws: &[&str], flavor: Flavor, out: &mut Vec<Span>) -> bool {
    let sql = flavor == Flavor::Sql;
    let b = line.as_bytes();
    let n = b.len();
    let mut i = 0;
    let mut text_start = 0;
    // C# differs from Java in a few places (same colours, different syntax):
    // [Attributes], #directives, $"…"/@"…" strings, Capitalised method names.
    let cs = flavor == Flavor::CSharp;
    let flush = |out: &mut Vec<Span>, from: usize, to: usize| {
        if to > from {
            out.push((from, to, Tok::Text));
        }
    };
    if in_block {
        match line.find("*/") {
            Some(p) => {
                out.push((0, p + 2, Tok::Comment));
                i = p + 2;
                text_start = i;
                in_block = false;
            }
            None => {
                out.push((0, n, Tok::Comment));
                return true;
            }
        }
    }
    while i < n {
        let c = b[i];
        let rest = &b[i..];
        if rest.starts_with(b"//") || (sql && rest.starts_with(b"--")) {
            flush(out, text_start, i);
            out.push((i, n, Tok::Comment));
            return false;
        }
        if rest.starts_with(b"/*") {
            flush(out, text_start, i);
            match line[i + 2..].find("*/") {
                Some(p) => {
                    let e = i + 2 + p + 2;
                    out.push((i, e, Tok::Comment));
                    i = e;
                    text_start = i;
                    continue;
                }
                None => {
                    out.push((i, n, Tok::Comment));
                    return true;
                }
            }
        }
        // C#: #region / #if … preprocessor lines, coloured like annotations.
        if cs && c == b'#' && line[..i].trim().is_empty() {
            flush(out, text_start, i);
            out.push((i, n, Tok::Annotation));
            return in_block;
        }
        // C#: [Attribute(...)] at the start of a line.
        if cs && c == b'[' && line[..i].trim().is_empty() && b.get(i + 1).is_some_and(|x| x.is_ascii_uppercase()) {
            flush(out, text_start, i);
            let mut j = i + 1;
            while j < n && (is_ident(b[j]) || b[j] == b'.') {
                j += 1;
            }
            out.push((i, j, Tok::Annotation));
            i = j;
            text_start = i;
            continue;
        }
        // C#: $"…", @"…", $@"…" — the prefix belongs to the string; @"…" has no escapes.
        if cs && (c == b'$' || c == b'@') && b[i + 1..].iter().position(|x| *x != b'$' && *x != b'@').is_some_and(|k| b[i + 1 + k] == b'"') {
            flush(out, text_start, i);
            let verbatim = line[i..].split('"').next().unwrap_or("").contains('@');
            let mut j = i + line[i..].find('"').unwrap_or(0) + 1;
            while j < n && b[j] != b'"' {
                if b[j] == b'\\' && !verbatim {
                    j += 1;
                }
                j += 1;
            }
            let e = (j + 1).min(n);
            out.push((i, e, Tok::String));
            i = e;
            text_start = i;
            continue;
        }
        if c == b'"' || c == b'\'' {
            flush(out, text_start, i);
            let q = c;
            let mut j = i + 1;
            while j < n && b[j] != q {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            let e = (j + 1).min(n);
            out.push((i, e, Tok::String));
            i = e;
            text_start = i;
            continue;
        }
        if c == b'@' && !sql && !cs {
            flush(out, text_start, i);
            let mut j = i + 1;
            while j < n && (is_ident(b[j]) || b[j] == b'.') {
                j += 1;
            }
            out.push((i, j, Tok::Annotation));
            i = j;
            text_start = i;
            continue;
        }
        if c.is_ascii_digit() && (i == 0 || !is_ident(b[i - 1])) {
            flush(out, text_start, i);
            let mut j = i;
            while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'_') {
                j += 1;
            }
            out.push((i, j, Tok::Number));
            i = j;
            text_start = i;
            continue;
        }
        if is_ident(c) && (i == 0 || !is_ident(b[i - 1])) {
            let mut j = i;
            while j < n && (is_ident(b[j]) || (b[j] == b'-' && &line[i..j] == "non")) {
                j += 1;
            }
            let word = &line[i..j];
            let is_kw = if sql { kws.iter().any(|k| k.eq_ignore_ascii_case(word)) } else { kws.contains(&word) };
            // Heuristic: Capitalised identifiers are type names (Java convention).
            let tok = if is_kw {
                Some(Tok::Keyword)
            } else if !sql && c.is_ascii_uppercase() && word.len() > 1
                // C# methods are Capitalised too: `Name(` is a call, not a type
                // (`new Name(` still is a type).
                && !(cs && line[j..].trim_start().starts_with('(') && !line[..i].trim_end().ends_with("new"))
            {
                Some(Tok::Type)
            } else {
                None
            };
            if let Some(t) = tok {
                flush(out, text_start, i);
                out.push((i, j, t));
                text_start = j;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    flush(out, text_start, n);
    in_block
}
