//! Shell scripts and Dockerfiles.

use super::*;

pub(super) const SHELL_KW: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac", "in", "function", "return", "local", "export",
    "readonly", "declare", "source", "exit", "set", "unset", "shift", "true", "false",
];

/// Shell scripts and Dockerfiles: `#` comments, strings, `$VAR` / `${VAR}`
/// like annotations; keywords (shell) or the instruction (Dockerfile).
pub(super) fn shell(line: &str, docker: bool, out: &mut Vec<Span>) {
    let b = line.as_bytes();
    let n = b.len();
    let t = line.trim_start();
    if t.starts_with('#') {
        out.push((0, n, Tok::Comment));
        return;
    }
    let mut i = 0;
    let mut text_start = 0;
    let flush = |out: &mut Vec<Span>, from: usize, to: usize| {
        if to > from {
            out.push((from, to, Tok::Text));
        }
    };
    if docker {
        let indent = n - t.len();
        let word = t.split_whitespace().next().unwrap_or("");
        if !word.is_empty() && word.bytes().all(|c| c.is_ascii_uppercase()) {
            flush(out, 0, indent);
            out.push((indent, indent + word.len(), Tok::Keyword));
            i = indent + word.len();
            text_start = i;
        }
    }
    while i < n {
        let c = b[i];
        if c == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace()) {
            flush(out, text_start, i);
            out.push((i, n, Tok::Comment));
            return;
        }
        if c == b'"' || c == b'\'' {
            flush(out, text_start, i);
            let e = close_quote(b, i + 1, &[c], c == b'"').unwrap_or(n);
            out.push((i, e, Tok::String));
            i = e;
            text_start = i;
            continue;
        }
        if c == b'$' && b.get(i + 1).is_some_and(|x| is_ident(*x) || *x == b'{' || *x == b'(') {
            flush(out, text_start, i);
            let e = match b[i + 1] {
                b'{' => line[i..].find('}').map(|k| i + k + 1).unwrap_or(n),
                b'(' => i + 2,
                _ => i + 1 + b[i + 1..].iter().take_while(|x| is_ident(**x) && **x != b'$').count(),
            };
            out.push((i, e, Tok::Annotation));
            i = e;
            text_start = i;
            continue;
        }
        if !docker && is_ident(c) && (i == 0 || (!is_ident(b[i - 1]) && b[i - 1] != b'-')) {
            let mut j = i;
            while j < n && is_ident(b[j]) && b[j] != b'$' {
                j += 1;
            }
            if SHELL_KW.contains(&&line[i..j]) {
                flush(out, text_start, i);
                out.push((i, j, Tok::Keyword));
                text_start = j;
            }
            i = j.max(i + 1);
            continue;
        }
        i += 1;
    }
    flush(out, text_start, n);
}
