//! One scanner for the brace and script languages (Rust, Go, Swift, C/C++,
//! JavaScript, TypeScript, Python, JSON), driven by a per-language [`Syntax`].

use super::*;

// ---- One scanner for brace and script languages ----

/// How a language marks annotations / attributes / directives.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Ann {
    None,
    /// `@Name` (Java-style annotations, Swift attributes, decorators).
    At,
    /// Rust `#[derive(…)]` / `#![…]`.
    RustAttr,
    /// `#include`, `#if`, Swift `#selector`: `#word`.
    Hash,
}

/// What the shared scanner needs to know about a language.
pub(super) struct Syntax {
    /// Which language this is, for the few rules no flag describes.
    /// (Never compare the tables by address: each use of a `const` may be
    /// its own copy, so `ptr::eq` on them is not reliable.)
    lang: Lang,
    kws: &'static [&'static str],
    /// Built-in type names coloured as types (`i32`, `string`…).
    types: &'static [&'static str],
    /// Line comment starts (`//`, `#`).
    line: &'static [&'static str],
    /// `/* … */`.
    block: bool,
    /// Triple double-quoted strings.
    triple: bool,
    /// Triple single-quoted strings (Python).
    triple_sq: bool,
    /// Backtick strings spanning lines (JS template, Go raw string).
    backtick: bool,
    /// A single-quoted text is a string (JS, Python); otherwise a character
    /// literal, and in Rust a lone `'a` is a lifetime.
    single_string: bool,
    ann: Ann,
    /// `name!` is a macro (Rust).
    bang_macro: bool,
    /// Capitalised identifiers are types (not in Go, where they are exports).
    cap_types: bool,
    /// String prefixes: `r"…"`, `b"…"`, `f"…"`, `r#"…"#`.
    prefixes: &'static [&'static str],
    /// JSON: a string followed by `:` is a key.
    json: bool,
}

pub(super) const RUST: Syntax = Syntax {
    lang: Lang::Rust,
    kws: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in",
        "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type",
        "unsafe", "use", "where", "while", "union", "macro_rules", "yield",
    ],
    types: &["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "bool", "char", "str"],
    line: &["//"],
    block: true,
    triple: false,
    triple_sq: false,
    backtick: false,
    single_string: false,
    ann: Ann::RustAttr,
    bang_macro: true,
    cap_types: true,
    prefixes: &["br", "r", "b", "c"],
    json: false,
};

pub(super) const GO: Syntax = Syntax {
    lang: Lang::Go,
    kws: &[
        "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough", "for", "func", "go", "goto", "if", "import",
        "interface", "map", "package", "range", "return", "select", "struct", "switch", "type", "var", "true", "false", "nil", "iota",
    ],
    types: &[
        "bool", "byte", "complex64", "complex128", "error", "float32", "float64", "int", "int8", "int16", "int32", "int64", "rune", "string",
        "uint", "uint8", "uint16", "uint32", "uint64", "uintptr", "any", "comparable",
    ],
    line: &["//"],
    block: true,
    triple: false,
    triple_sq: false,
    backtick: true,
    single_string: false,
    ann: Ann::None,
    bang_macro: false,
    cap_types: false,
    prefixes: &[],
    json: false,
};

pub(super) const SWIFT: Syntax = Syntax {
    lang: Lang::Swift,
    kws: &[
        "associatedtype", "class", "deinit", "enum", "extension", "fileprivate", "func", "import", "init", "inout", "internal", "let", "open",
        "operator", "private", "precedencegroup", "protocol", "public", "rethrows", "static", "struct", "subscript", "typealias", "var", "break",
        "case", "catch", "continue", "default", "defer", "do", "else", "fallthrough", "for", "guard", "if", "in", "repeat", "return", "throw",
        "switch", "where", "while", "as", "is", "nil", "self", "Self", "super", "throws", "true", "false", "try", "await", "async", "actor",
        "some", "any", "convenience", "dynamic", "final", "lazy", "mutating", "nonmutating", "optional", "override", "required", "weak",
        "unowned", "get", "set", "willSet", "didSet", "nonisolated", "isolated", "consuming", "borrowing", "sending", "package", "macro",
    ],
    types: &[],
    line: &["//"],
    block: true,
    triple: true,
    triple_sq: false,
    backtick: false,
    single_string: false,
    ann: Ann::At,
    bang_macro: false,
    cap_types: true,
    prefixes: &[],
    json: false,
};

/// kernway-lang: as its TextMate grammar (editors/kernway.tmLanguage.json)
/// colours it — `@Annotations`, capitalised names are types, `'c'` is a
/// character, numbers may carry a type suffix (`12u8`).
pub(super) const KERNWAY: Syntax = Syntax {
    lang: Lang::Kernway,
    kws: &[
        "if", "else", "for", "while", "break", "continue", "return", "switch", "case", "try", "catch", "throw", "seq", "scope", "import", "new",
        "as", "unsafe", "throws", "extends", "implements", "in", "by", "class", "interface", "extend", "enum", "var", "void", "const", "public", "private",
        "inout", "none", "true", "false", "this",
    ],
    types: &["u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "usize", "isize", "f32", "f64", "bool", "char"],
    line: &["//"],
    block: true,
    triple: false,
    triple_sq: false,
    backtick: false,
    single_string: false,
    ann: Ann::At,
    bang_macro: false,
    cap_types: true,
    prefixes: &[],
    json: false,
};

pub(super) const C: Syntax = Syntax {
    lang: Lang::C,
    kws: &[
        "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else", "enum", "extern", "float", "for", "goto", "if",
        "inline", "int", "long", "register", "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef", "union",
        "unsigned", "void", "volatile", "while", "bool", "true", "false", "NULL", "nullptr", "alignas", "alignof", "catch", "class", "constexpr",
        "consteval", "constinit", "const_cast", "decltype", "delete", "dynamic_cast", "explicit", "export", "friend", "mutable", "namespace", "new",
        "noexcept", "operator", "private", "protected", "public", "reinterpret_cast", "static_assert", "static_cast", "template", "this",
        "thread_local", "throw", "try", "typeid", "typename", "using", "virtual", "override", "final", "co_await", "co_return", "co_yield",
        "concept", "requires", "self", "nil", "YES", "NO",
    ],
    types: &[
        "size_t", "ssize_t", "int8_t", "int16_t", "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "wchar_t", "char16_t",
        "char32_t", "id",
    ],
    line: &["//"],
    block: true,
    triple: false,
    triple_sq: false,
    backtick: false,
    single_string: false,
    ann: Ann::Hash,
    bang_macro: false,
    cap_types: true,
    prefixes: &["u8", "L", "u", "U", "R"],
    json: false,
};

pub(super) const JS: Syntax = Syntax {
    lang: Lang::JavaScript,
    kws: &[
        "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "export", "extends", "finally",
        "for", "function", "if", "import", "in", "instanceof", "let", "new", "return", "super", "switch", "this", "throw", "try", "typeof", "var",
        "void", "while", "with", "yield", "async", "await", "of", "static", "get", "set", "true", "false", "null", "undefined", "from", "as",
    ],
    types: &[],
    line: &["//"],
    block: true,
    triple: false,
    triple_sq: false,
    backtick: true,
    single_string: true,
    ann: Ann::At,
    bang_macro: false,
    cap_types: true,
    prefixes: &[],
    json: false,
};

pub(super) const TS: Syntax = Syntax {
    lang: Lang::TypeScript,
    kws: &[
        "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "export", "extends", "finally",
        "for", "function", "if", "import", "in", "instanceof", "let", "new", "return", "super", "switch", "this", "throw", "try", "typeof", "var",
        "void", "while", "with", "yield", "async", "await", "of", "static", "get", "set", "true", "false", "null", "undefined", "from", "as",
        "interface", "type", "enum", "implements", "namespace", "declare", "abstract", "readonly", "private", "protected", "public", "keyof",
        "infer", "is", "asserts", "satisfies", "override", "module", "unique", "accessor",
    ],
    types: &["string", "number", "boolean", "bigint", "symbol", "object", "any", "unknown", "never"],
    line: &["//"],
    block: true,
    triple: false,
    triple_sq: false,
    backtick: true,
    single_string: true,
    ann: Ann::At,
    bang_macro: false,
    cap_types: true,
    prefixes: &[],
    json: false,
};

pub(super) const PYTHON: Syntax = Syntax {
    lang: Lang::Python,
    kws: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except",
        "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try",
        "while", "with", "yield", "match", "case", "self", "cls",
    ],
    types: &["int", "float", "str", "bool", "bytes", "bytearray", "list", "dict", "set", "frozenset", "tuple", "object", "complex"],
    line: &["#"],
    block: false,
    triple: true,
    triple_sq: true,
    backtick: false,
    single_string: true,
    ann: Ann::At,
    bang_macro: false,
    cap_types: true,
    prefixes: &["rb", "br", "fr", "rf", "r", "b", "f", "u", "R", "B", "F", "U"],
    json: false,
};

pub(super) const JSON: Syntax = Syntax {
    lang: Lang::Json,
    kws: &["true", "false", "null"],
    types: &[],
    line: &["//"],
    block: true,
    triple: false,
    triple_sq: false,
    backtick: false,
    single_string: false,
    ann: Ann::None,
    bang_macro: false,
    cap_types: false,
    prefixes: &[],
    json: true,
};

pub(super) const TOML_VALUES: Syntax = Syntax {
    lang: Lang::Toml,
    kws: &["true", "false"],
    types: &[],
    line: &["#"],
    block: false,
    triple: false,
    triple_sq: false,
    backtick: false,
    single_string: true,
    ann: Ann::None,
    bang_macro: false,
    cap_types: false,
    prefixes: &[],
    json: false,
};

pub(super) const TRIPLE_DQ: &[u8] = b"\"\"\"";
pub(super) const TRIPLE_SQ: &[u8] = b"'''";

/// End of a string starting at `from` (after the opening quote) closed by
/// `q`, with `\` escapes; `None` = not closed on this line.
pub(super) fn close_quote(b: &[u8], from: usize, q: &[u8], escapes: bool) -> Option<usize> {
    let mut j = from;
    while j < b.len() {
        if escapes && b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j..].starts_with(q) {
            return Some(j + q.len());
        }
        j += 1;
    }
    None
}

/// The end of the JavaScript regular expression that starts at the `/` at
/// `i`; None: a division, or not closed on its line before `end`.
/// (One stands where a value begins; a tag of JSX does not end so.)
pub fn regex_end(line: &str, i: usize, end: usize) -> Option<usize> {
    let b = line.as_bytes();
    let before = line[..i].trim_end();
    let of_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let returns = |s: &str| s.strip_suffix("return").is_some_and(|s| !s.ends_with(of_name));
    let value = match before.strip_suffix('!') {
        // `#!/usr/bin/env node`; TypeScript's `x! / y`; else "not".
        Some(s) => s != "#" && (returns(s) || !s.ends_with(|c: char| of_name(c) || matches!(c, ')' | ']'))),
        None => before.ends_with(['(', ',', '=', ':', '[', '&', '|', '?', ';', '{']) || before.ends_with("=>") || returns(before),
    };
    let mut class = false;
    let mut j = i + 1;
    while value && j < end && b[j] != b'\n' && (class || b[j] != b'/') {
        match b[j] {
            b'\\' => j += 1,
            b'[' => class = true,
            b']' => class = false,
            _ => {}
        }
        j += 1;
    }
    (value && j < end && b[j] == b'/').then_some(j + 1)
}

/// The shared scanner: keywords, types, strings (also across lines), numbers,
/// comments and annotations, with the same token kinds for every language.
pub(super) fn code(line: &str, state: State, sx: &Syntax, out: &mut Vec<Span>) -> State {
    let b = line.as_bytes();
    let n = b.len();
    let mut i = 0;
    let mut text_start = 0;
    let flush = |out: &mut Vec<Span>, from: usize, to: usize| {
        if to > from {
            out.push((from, to, Tok::Text));
        }
    };
    let go = sx.lang == Lang::Go;
    let rust = sx.lang == Lang::Rust;
    // Continue what the previous line left open.
    if state != ST_NONE {
        let (q, tok): (&[u8], Tok) = match state {
            ST_BLOCK => (b"*/", Tok::Comment),
            ST_TRIPLE_DQ => (TRIPLE_DQ, Tok::String),
            ST_TRIPLE_SQ => (TRIPLE_SQ, Tok::String),
            _ => (b"`", Tok::String),
        };
        let escapes = state != ST_BLOCK && !(state == ST_BACKTICK && go);
        match close_quote(b, 0, q, escapes) {
            Some(e) => {
                out.push((0, e, tok));
                i = e;
                text_start = e;
            }
            None => {
                out.push((0, n, tok));
                return state;
            }
        }
    }
    while i < n {
        let c = b[i];
        let rest = &b[i..];
        // Comments.
        if sx.line.iter().any(|m| rest.starts_with(m.as_bytes())) {
            flush(out, text_start, i);
            out.push((i, n, Tok::Comment));
            return ST_NONE;
        }
        if sx.block && rest.starts_with(b"/*") {
            flush(out, text_start, i);
            match close_quote(b, i + 2, b"*/", false) {
                Some(e) => {
                    out.push((i, e, Tok::Comment));
                    i = e;
                    text_start = i;
                    continue;
                }
                None => {
                    out.push((i, n, Tok::Comment));
                    return ST_BLOCK;
                }
            }
        }
        // Triple-quoted and backtick strings (may span lines).
        let opener: Option<(&[u8], State)> = if sx.triple && rest.starts_with(TRIPLE_DQ) {
            Some((TRIPLE_DQ, ST_TRIPLE_DQ))
        } else if sx.triple_sq && rest.starts_with(TRIPLE_SQ) {
            Some((TRIPLE_SQ, ST_TRIPLE_SQ))
        } else if sx.backtick && c == b'`' {
            Some((b"`", ST_BACKTICK))
        } else {
            None
        };
        if let Some((q, st)) = opener {
            flush(out, text_start, i);
            // Go raw strings have no escapes; the others do.
            match close_quote(b, i + q.len(), q, !(st == ST_BACKTICK && go)) {
                Some(e) => {
                    out.push((i, e, Tok::String));
                    i = e;
                    text_start = i;
                    continue;
                }
                None => {
                    out.push((i, n, Tok::String));
                    return st;
                }
            }
        }
        // Prefixed strings: r"…", b'…', f"…", r#"…"#, u8"…".
        if (i == 0 || !is_ident(b[i - 1]))
            && let Some(p) = sx.prefixes.iter().find(|p| rest.starts_with(p.as_bytes()) && matches!(b.get(i + p.len()), Some(b'"' | b'\'' | b'#')))
        {
            let mut j = i + p.len();
            let hashes = b[j..].iter().take_while(|x| **x == b'#').count();
            j += hashes;
            if let Some(&q) = b.get(j).filter(|q| **q == b'"' || (**q == b'\'' && sx.single_string)) {
                flush(out, text_start, i);
                let raw = p.contains('r') || p.contains('R');
                let mut close = vec![q];
                close.extend(std::iter::repeat_n(b'#', hashes));
                let e = close_quote(b, j + 1, &close, !raw).unwrap_or(n);
                out.push((i, e, Tok::String));
                i = e;
                text_start = i;
                continue;
            }
        }
        // JavaScript's regular expressions: a quote in one opens no string.
        if c == b'/' && matches!(sx.lang, Lang::JavaScript | Lang::TypeScript) {
            if let Some(e) = regex_end(line, i, n) {
                flush(out, text_start, i);
                out.push((i, e, Tok::String));
                i = e;
                text_start = i;
                continue;
            }
        }
        if c == b'"' || (c == b'\'' && sx.single_string) {
            flush(out, text_start, i);
            let e = close_quote(b, i + 1, &[c], true).unwrap_or(n);
            // JSON: a quoted name before `:` is a key.
            let key = sx.json && line[e..].trim_start().starts_with(':');
            out.push((i, e, if key { Tok::Key } else { Tok::String }));
            i = e;
            text_start = i;
            continue;
        }
        if c == b'\'' {
            // Character literal 'x' / '\n' / '\u{1F600}', or a Rust lifetime 'a.
            flush(out, text_start, i);
            let close = close_quote(b, i + 1, b"'", true).filter(|e| *e - i <= 12);
            let lifetime = rust && b.get(i + 1).is_some_and(|x| is_ident(*x)) && close.is_none_or(|e| e - i > 3);
            if lifetime {
                let mut j = i + 1;
                while j < n && is_ident(b[j]) {
                    j += 1;
                }
                out.push((i, j, Tok::Annotation));
                i = j;
            } else {
                let e = close.unwrap_or(i + 1);
                out.push((i, e, Tok::String));
                i = e;
            }
            text_start = i;
            continue;
        }
        // Annotations, attributes, directives.
        match sx.ann {
            Ann::At if c == b'@' && b.get(i + 1).is_some_and(|x| x.is_ascii_alphabetic() || *x == b'_') => {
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
            Ann::RustAttr if rest.starts_with(b"#[") || rest.starts_with(b"#![") => {
                flush(out, text_start, i);
                let mut depth = 0;
                let mut j = i;
                while j < n {
                    match b[j] {
                        b'[' => depth += 1,
                        b']' => {
                            depth -= 1;
                            if depth == 0 {
                                j += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                out.push((i, j, Tok::Annotation));
                i = j;
                text_start = i;
                continue;
            }
            Ann::Hash if c == b'#' && b.get(i + 1).is_some_and(|x| x.is_ascii_alphabetic()) => {
                flush(out, text_start, i);
                let mut j = i + 1;
                while j < n && is_ident(b[j]) {
                    j += 1;
                }
                out.push((i, j, Tok::Annotation));
                // `#include <stdio.h>`: the header name like a string.
                let directive = &line[i..j];
                let after = line[j..].trim_start();
                if (directive == "#include" || directive == "#import")
                    && let Some(inner) = after.strip_prefix('<')
                {
                    let s0 = n - after.len();
                    let e = inner.find('>').map(|k| s0 + k + 2).unwrap_or(n);
                    flush(out, j, s0);
                    out.push((s0, e, Tok::String));
                    j = e;
                }
                i = j;
                text_start = i;
                continue;
            }
            _ => {}
        }
        if c.is_ascii_digit() && (i == 0 || !is_ident(b[i - 1])) {
            flush(out, text_start, i);
            let mut j = i;
            while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || (b[j] == b'.' && b.get(j + 1).is_some_and(|x| x.is_ascii_digit()))) {
                j += 1;
            }
            out.push((i, j, Tok::Number));
            i = j;
            text_start = i;
            continue;
        }
        if is_ident(c) && (i == 0 || !is_ident(b[i - 1])) {
            let mut j = i;
            while j < n && is_ident(b[j]) {
                j += 1;
            }
            let word = &line[i..j];
            // `.field`: a member, never a keyword (`obj.type`, `x.default`).
            let member = i > 0 && b[i - 1] == b'.' && !sx.json;
            let tok = if sx.bang_macro && b.get(j) == Some(&b'!') && b.get(j + 1) != Some(&b'=') {
                j += 1;
                Some(Tok::Annotation)
            } else if !member && sx.kws.contains(&word) {
                Some(Tok::Keyword)
            } else if sx.types.contains(&word) || (sx.cap_types && c.is_ascii_uppercase() && word.len() > 1) {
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
    ST_NONE
}
