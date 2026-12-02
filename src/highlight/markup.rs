//! Markdown and XML / HTML.

use super::*;

// ---- Markdown, TOML, shell / Dockerfile ----

/// Headings and list markers like keywords, code (inline and fenced) like
/// strings, quotes like comments, link targets like attributes.
pub(super) fn markdown(line: &str, state: State, out: &mut Vec<Span>) -> State {
    let t = line.trim_start();
    let n = line.len();
    if t.starts_with("```") || t.starts_with("~~~") {
        out.push((0, n, Tok::String));
        return if state == ST_FENCE { ST_NONE } else { ST_FENCE };
    }
    if state == ST_FENCE {
        out.push((0, n, Tok::String));
        return ST_FENCE;
    }
    let indent = n - t.len();
    if t.starts_with('#') {
        out.push((0, n, Tok::Keyword));
        return ST_NONE;
    }
    if t.starts_with('>') {
        out.push((0, n, Tok::Comment));
        return ST_NONE;
    }
    let mut i = 0;
    // List marker.
    let marker = ["- ", "* ", "+ "].iter().find(|m| t.starts_with(**m)).map(|m| m.len()).or_else(|| {
        let d = t.bytes().take_while(u8::is_ascii_digit).count();
        (d > 0 && (t[d..].starts_with(". ") || t[d..].starts_with(") "))).then_some(d + 2)
    });
    if let Some(m) = marker {
        if indent > 0 {
            out.push((0, indent, Tok::Text));
        }
        out.push((indent, indent + m, Tok::Keyword));
        i = indent + m;
    }
    let b = line.as_bytes();
    let mut text_start = i;
    let flush = |out: &mut Vec<Span>, from: usize, to: usize| {
        if to > from {
            out.push((from, to, Tok::Text));
        }
    };
    while i < n {
        if b[i] == b'`' {
            flush(out, text_start, i);
            let e = line[i + 1..].find('`').map(|k| i + k + 2).unwrap_or(n);
            out.push((i, e, Tok::String));
            i = e;
            text_start = i;
            continue;
        }
        // [text](url): the url like an attribute.
        if b[i] == b'('
            && i > 0
            && b[i - 1] == b']'
            && let Some(k) = line[i..].find(')')
        {
            flush(out, text_start, i);
            out.push((i, i + k + 1, Tok::Attr));
            i += k + 1;
            text_start = i;
            continue;
        }
        if line[i..].starts_with("**")
            && let Some(k) = line[i + 2..].find("**")
        {
            flush(out, text_start, i);
            out.push((i, i + k + 4, Tok::Type));
            i += k + 4;
            text_start = i;
            continue;
        }
        // A whole character: `—`, `é`… are several bytes.
        i += line[i..].chars().next().map_or(1, char::len_utf8);
    }
    flush(out, text_start, n);
    ST_NONE
}


// ---- XML / HTML ----

/// Tags, attributes and quoted values; `<!-- -->` may span lines.
pub(super) fn xml(line: &str, in_comment: bool, out: &mut Vec<Span>) -> bool {
    let b = line.as_bytes();
    let n = b.len();
    let mut i = 0;
    if in_comment {
        match line.find("-->") {
            Some(p) => {
                out.push((0, p + 3, Tok::Comment));
                i = p + 3;
            }
            None => {
                out.push((0, n, Tok::Comment));
                return true;
            }
        }
    }
    let mut text_start = i;
    while i < n {
        // Bytes: `i` may be inside a multi-byte character (Vietnamese text…).
        if b[i..].starts_with(b"<!--") {
            if i > text_start {
                out.push((text_start, i, Tok::Text));
            }
            match line[i..].find("-->") {
                Some(p) => {
                    out.push((i, i + p + 3, Tok::Comment));
                    i += p + 3;
                    text_start = i;
                    continue;
                }
                None => {
                    out.push((i, n, Tok::Comment));
                    return true;
                }
            }
        }
        if b[i] == b'<' {
            if i > text_start {
                out.push((text_start, i, Tok::Text));
            }
            let mut j = i + 1;
            while j < n && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                j += 1;
            }
            out.push((i, j, Tok::Tag));
            // attributes until '>'
            while j < n && b[j] != b'>' {
                if b[j] == b'"' || b[j] == b'\'' {
                    let q = b[j];
                    let mut k = j + 1;
                    while k < n && b[k] != q {
                        k += 1;
                    }
                    let e = (k + 1).min(n);
                    out.push((j, e, Tok::String));
                    j = e;
                } else if is_ident(b[j]) || b[j] == b':' || b[j] == b'-' {
                    let s = j;
                    while j < n && (is_ident(b[j]) || b[j] == b':' || b[j] == b'-' || b[j] == b'.') {
                        j += 1;
                    }
                    out.push((s, j, Tok::Attr));
                } else {
                    // One whole character (spans end on character boundaries).
                    let w = line[j..].chars().next().map(char::len_utf8).unwrap_or(1);
                    out.push((j, j + w, Tok::Tag));
                    j += w;
                }
            }
            if j < n {
                out.push((j, j + 1, Tok::Tag));
                j += 1;
            }
            i = j;
            text_start = i;
            continue;
        }
        i += 1;
    }
    if n > text_start {
        out.push((text_start, n, Tok::Text));
    }
    false
}
