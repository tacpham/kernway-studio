//! CSS, SCSS / Sass / Less.

use super::*;

/// CSS at-rules and SCSS / Less directives (`@media`, `@include`…) are keywords anyway;
/// these value words are too (`!important` is handled apart).
pub(super) const CSS_VALUE_KW: &[&str] = &["inherit", "initial", "unset", "revert", "none", "auto", "and", "not", "only", "or", "from", "to", "through", "in", "if", "else", "each", "for", "while", "return"];

/// One line of CSS (`scss`: SCSS / Sass / Less too). A statement that ends
/// with `{` or `,` (or has no `name: value`) is a selector — elements as
/// tags, `.class` / `#id` as attributes, `:hover` / `::before` / `&` as
/// keywords; otherwise `property: value;` — the property as a key, numbers
/// with units and `#hex` colours as numbers, strings, `fn(` as types,
/// `$var` / `@var` / `--var` as annotations, at-rules and `!important` as keywords.
pub(super) fn css(line: &str, state: State, scss: bool, out: &mut Vec<Span>) -> State {
    let b = line.as_bytes();
    let n = b.len();
    let mut i = 0;
    if state == ST_BLOCK {
        match line.find("*/") {
            Some(e) => {
                out.push((0, e + 2, Tok::Comment));
                i = e + 2;
            }
            None => {
                out.push((0, n, Tok::Comment));
                return ST_BLOCK;
            }
        }
    }
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80;
    while i < n {
        // One statement: up to `{`, `}`, `;` or the end of the line.
        let start = i;
        let mut j = i;
        let mut depth = 0i32;
        let mut quote = 0u8;
        while j < n {
            let c = b[j];
            if quote != 0 {
                if c == b'\\' {
                    j += 1;
                } else if c == quote {
                    quote = 0;
                }
            } else if c == b'"' || c == b'\'' {
                quote = c;
            } else if c == b'(' {
                depth += 1;
            } else if c == b')' {
                depth -= 1;
            } else {
                // The statement ends at `{ } ;` (outside parentheses) or a comment.
                let block_comment = c == b'/' && b.get(j + 1) == Some(&b'*');
                let line_comment = scss && depth <= 0 && c == b'/' && b.get(j + 1) == Some(&b'/') && (j == 0 || b[j - 1].is_ascii_whitespace() || b"{};".contains(&b[j - 1]));
                if (depth <= 0 && b"{};".contains(&c)) || block_comment || line_comment {
                    break;
                }
            }
            j += 1;
        }
        let stmt = &line[start..j];
        let end_char = b.get(j).copied();
        let t = stmt.trim_end();
        // A selector: opens a block, continues on the next line, or has no `name:` (Sass nesting without braces).
        let colon = {
            // `name:` with something after it that is not a pseudo-class (`a:hover`).
            let k = stmt.find(':');
            k.is_some_and(|k| {
                let name = stmt[..k].trim();
                let rest = &stmt[k + 1..];
                !name.is_empty()
                    && name.bytes().all(|c| ident(c) || c == b'$' || c == b'@' || c == b'*' || c == b'#' || c == b'{' || c == b'}')
                    && (rest.starts_with(' ') || rest.is_empty() || end_char == Some(b';') || !rest.trim_start().starts_with(|c: char| c.is_ascii_alphabetic()))
            })
        };
        let at = t.trim_start().starts_with('@');
        let selector = end_char == Some(b'{') || t.ends_with(',') || (!colon && !at);
        if selector && !at {
            css_selector(line, start, j, out);
        } else {
            css_decl(line, start, j, colon, out);
        }
        i = j;
        if i >= n {
            break;
        }
        // The stop character.
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            match line[i + 2..].find("*/") {
                Some(e) => {
                    out.push((i, i + 2 + e + 2, Tok::Comment));
                    i += e + 4;
                }
                None => {
                    out.push((i, n, Tok::Comment));
                    return ST_BLOCK;
                }
            }
        } else if b[i] == b'/' {
            out.push((i, n, Tok::Comment));
            return ST_NONE;
        } else {
            out.push((i, i + 1, Tok::Text));
            i += 1;
        }
    }
    ST_NONE
}

/// `nav > a.active:hover, #main::before` — tags, classes / ids, pseudo-classes.
pub(super) fn css_selector(line: &str, from: usize, to: usize, out: &mut Vec<Span>) {
    let b = line.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80;
    let mut i = from;
    let mut text = from;
    let flush = |out: &mut Vec<Span>, a: usize, z: usize| {
        if z > a {
            out.push((a, z, Tok::Text));
        }
    };
    while i < to {
        let c = b[i];
        let tok_end = |mut k: usize| {
            while k < to && ident(b[k]) {
                k += 1;
            }
            k
        };
        let (kind, end) = if (c == b'.' || c == b'#') && i + 1 < to && (ident(b[i + 1]) || b[i + 1] == b'{') {
            (Some(Tok::Attr), tok_end(i + 1))
        } else if c == b':' {
            let s = if b.get(i + 1) == Some(&b':') { i + 2 } else { i + 1 };
            (Some(Tok::Keyword), tok_end(s))
        } else if c == b'&' || c == b'%' {
            // SCSS parent / placeholder selector.
            (Some(Tok::Keyword), if c == b'%' { tok_end(i + 1) } else { i + 1 })
        } else if c == b'$' || (c == b'@' && i + 1 < to && ident(b[i + 1])) {
            (Some(Tok::Annotation), tok_end(i + 1))
        } else if (c.is_ascii_alphabetic() || c == b'*') && (i == from || !ident(b[i - 1])) {
            (Some(Tok::Tag), if c == b'*' { i + 1 } else { tok_end(i) })
        } else if c == b'"' || c == b'\'' {
            let e = line[i + 1..to].find(c as char).map(|e| i + 1 + e + 1).unwrap_or(to);
            (Some(Tok::String), e)
        } else {
            (None, i + 1)
        };
        if let Some(k) = kind {
            flush(out, text, i);
            out.push((i, end.max(i + 1), k));
            text = end.max(i + 1);
        }
        i = end.max(i + 1);
    }
    flush(out, text, to);
}

/// `@media (min-width: 600px)`, `$gap: 8px`, `color: #fff !important`, `@include m(1px)`.
pub(super) fn css_decl(line: &str, from: usize, to: usize, has_name: bool, out: &mut Vec<Span>) {
    let b = line.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80;
    let mut i = from;
    // The property (or variable) before `:`.
    // `@media …` is an at-rule; `@w: 10px` a Less variable.
    let t = line[from..to].trim_start();
    let at_rule = t.starts_with('@') && !t[1..].trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_').starts_with(':');
    if has_name
        && !at_rule
        && let Some(k) = line[from..to].find(':')
    {
        let name_from = from + (line[from..from + k].len() - line[from..from + k].trim_start().len());
        let name_to = from + line[from..from + k].trim_end().len();
        if name_from > from {
            out.push((from, name_from, Tok::Text));
        }
        let var = matches!(b[name_from], b'$' | b'@') || line[name_from..name_to].starts_with("--");
        out.push((name_from, name_to, if var { Tok::Annotation } else { Tok::Key }));
        out.push((name_to, from + k + 1, Tok::Text));
        i = from + k + 1;
    }
    let mut text = i;
    let flush = |out: &mut Vec<Span>, a: usize, z: usize| {
        if z > a {
            out.push((a, z, Tok::Text));
        }
    };
    while i < to {
        let c = b[i];
        let word_end = |mut k: usize| {
            while k < to && ident(b[k]) {
                k += 1;
            }
            k
        };
        let (kind, end) = if c == b'"' || c == b'\'' {
            let mut k = i + 1;
            while k < to && b[k] != c {
                if b[k] == b'\\' {
                    k += 1;
                }
                k += 1;
            }
            (Some(Tok::String), (k + 1).min(to))
        } else if c == b'@' && i + 1 < to && ident(b[i + 1]) {
            // `@media`, `@include` — and Less variables in values.
            let e = word_end(i + 1);
            let first = line[from..i].trim().is_empty();
            (Some(if first { Tok::Keyword } else { Tok::Annotation }), e)
        } else if c == b'$' || (c == b'-' && b.get(i + 1) == Some(&b'-') && (i == from || !ident(b[i - 1]))) {
            (Some(Tok::Annotation), word_end(i + 1 + usize::from(c == b'-')))
        } else if c == b'!' && i + 1 < to && b[i + 1].is_ascii_alphabetic() {
            (Some(Tok::Keyword), word_end(i + 1))
        } else if c == b'#' && i + 1 < to && b[i + 1].is_ascii_hexdigit() && (i == from || !ident(b[i - 1])) {
            (Some(Tok::Number), word_end(i + 1))
        } else if (c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|x| x.is_ascii_digit())) || (c == b'-' && b.get(i + 1).is_some_and(|x| x.is_ascii_digit() || *x == b'.'))) && (i == from || !ident(b[i - 1])) {
            // 12px, -0.5em, 100%, 1.5
            let mut k = i + 1;
            while k < to && (b[k].is_ascii_digit() || b[k] == b'.') {
                k += 1;
            }
            while k < to && (b[k].is_ascii_alphabetic() || b[k] == b'%') {
                k += 1;
            }
            (Some(Tok::Number), k)
        } else if ident(c) && (i == from || !ident(b[i - 1])) {
            let e = word_end(i);
            let w = &line[i..e];
            if b.get(e) == Some(&b'(') {
                (Some(Tok::Type), e)
            } else if CSS_VALUE_KW.contains(&w) {
                (Some(Tok::Keyword), e)
            } else {
                (None, e)
            }
        } else {
            (None, i + 1)
        };
        if let Some(k) = kind {
            flush(out, text, i);
            out.push((i, end.max(i + 1), k));
            text = end.max(i + 1);
        }
        i = end.max(i + 1);
    }
    flush(out, text, to);
}
