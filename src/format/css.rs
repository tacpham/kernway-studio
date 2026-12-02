//! Reformat Code for CSS, SCSS and Less when no formatter (prettier) is
//! installed: one declaration per line, blocks indented by 4 (IntelliJ's).
//!
//! Only whitespace between tokens changes. Strings, `url(…)`, comments and
//! selectors are written back as they were.

/// Pretty-print a style sheet.
pub fn css(text: &str) -> Result<String, String> {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut depth = 0usize;
    let mut parens = 0usize;
    let mut i = 0;
    let newline = |out: &mut String, depth: usize| {
        while out.ends_with(' ') || out.ends_with('\t') {
            out.pop();
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.extend(std::iter::repeat_n(' ', depth * 4));
    };
    let at_line_start = |out: &str| out[out.rfind('\n').map(|i| i + 1).unwrap_or(0)..].trim().is_empty();
    let mut pending_space = false;
    let mut blank = false;
    while i < b.len() {
        let c = b[i];
        // Whitespace: one space, or one empty line kept between rules.
        if c.is_ascii_whitespace() {
            let s = i;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            pending_space = true;
            if text[s..i].matches('\n').count() >= 2 && parens == 0 {
                blank = true;
            }
            continue;
        }
        let mut emit = |out: &mut String, piece: &str, pending_space: &mut bool| {
            if std::mem::take(&mut blank) && at_line_start(out) && !out.trim().is_empty() {
                let ind = out.len() - out.trim_end_matches(' ').len();
                out.truncate(out.len() - ind);
                out.push('\n');
                out.extend(std::iter::repeat_n(' ', ind));
            }
            if std::mem::take(pending_space) && !at_line_start(out) {
                out.push(' ');
            }
            out.push_str(piece);
        };
        // Comments and strings: verbatim.
        let start = i;
        if text[i..].starts_with("/*") {
            i = text[i + 2..].find("*/").map(|e| i + 2 + e + 2).ok_or("an unclosed comment")?;
            emit(&mut out, &text[start..i], &mut pending_space);
            continue;
        }
        if text[i..].starts_with("//") && parens == 0 {
            // SCSS / Less line comment.
            i = text[i..].find('\n').map(|e| i + e).unwrap_or(b.len());
            emit(&mut out, &text[start..i], &mut pending_space);
            newline(&mut out, depth);
            continue;
        }
        if c == b'"' || c == b'\'' {
            i += 1;
            while i < b.len() && b[i] != c {
                if b[i] == b'\\' {
                    i += 1;
                }
                if b[i.min(b.len() - 1)] == b'\n' {
                    return Err("an unclosed string".into());
                }
                i += 1;
            }
            if i >= b.len() {
                return Err("an unclosed string".into());
            }
            i += 1;
            emit(&mut out, &text[start..i], &mut pending_space);
            continue;
        }
        match c {
            b'(' => {
                parens += 1;
                // url(data:…;base64,…) holds `;` and `//`.
                if i >= 3 && b[i - 3..i].eq_ignore_ascii_case(b"url") {
                    let e = text[i..].find(')').map(|e| i + e + 1).ok_or("an unclosed url(")?;
                    parens -= 1;
                    emit(&mut out, &text[start..e], &mut pending_space);
                    i = e;
                    continue;
                }
                emit(&mut out, "(", &mut pending_space);
            }
            b')' => {
                parens = parens.saturating_sub(1);
                emit(&mut out, ")", &mut pending_space);
            }
            b'{' if parens == 0 => {
                // `#{$var}` (SCSS interpolation) stays inline.
                if i > 0 && b[i - 1] == b'#' {
                    let e = text[i..].find('}').map(|e| i + e + 1).ok_or("an unclosed #{")?;
                    emit(&mut out, &text[start..e], &mut false);
                    i = e;
                    continue;
                }
                pending_space = true;
                emit(&mut out, "{", &mut pending_space);
                depth += 1;
                newline(&mut out, depth);
            }
            b'}' if parens == 0 => {
                if depth == 0 {
                    return Err("an unmatched }".into());
                }
                depth -= 1;
                blank = false;
                if !at_line_start(&out) {
                    newline(&mut out, depth);
                } else {
                    let line = out.rfind('\n').map(|i| i + 1).unwrap_or(0);
                    out.truncate(line);
                    out.extend(std::iter::repeat_n(' ', depth * 4));
                }
                out.push('}');
                newline(&mut out, depth);
            }
            b';' if parens == 0 => {
                out.push(';');
                pending_space = false;
                newline(&mut out, depth);
            }
            _ => {
                let s = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && !b"{}();\"'".contains(&b[i]) && !text[i..].starts_with("/*") && !(text[i..].starts_with("//") && parens == 0 && !text[..i].ends_with(':')) {
                    // `#{` starts an interpolation
                    if b[i] == b'#' && b.get(i + 1) == Some(&b'{') {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                if i == s {
                    i += 1;
                }
                let word = &text[s..i];
                // A declaration's `color:red` → `color: red` (not `&:hover {`).
                if depth > 0
                    && parens == 0
                    && at_line_start(&out)
                    && let Some(k) = word.find(':')
                    && k > 0
                    && !word.starts_with(['&', ':', '@', '$'])
                    && is_declaration(&text[s..])
                {
                    let rest = &word[k + 1..];
                    let piece = if rest.is_empty() { word.to_string() } else { format!("{}: {rest}", &word[..k]) };
                    emit(&mut out, &piece, &mut pending_space);
                    continue;
                }
                emit(&mut out, word, &mut pending_space);
                continue;
            }
        }
        i += 1;
    }
    if depth != 0 {
        return Err("an unclosed {".into());
    }
    let mut out = out.trim_end().to_string();
    out.push('\n');
    Ok(out)
}

/// Does the statement starting here end with `;` / `}` (a declaration) rather
/// than `{` (a nested rule's selector)?
fn is_declaration(rest: &str) -> bool {
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += 1 + usize::from(b[i] == b'\\');
                }
            }
            b'#' if b.get(i + 1) == Some(&b'{') => {
                i += rest[i..].find('}').unwrap_or(rest.len() - i);
            }
            b';' | b'}' => return true,
            b'{' => return false,
            _ => {}
        }
        i += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_and_declarations_one_per_line() {
        let src = "a{color:red;background:url(data:image/png;base64,AAA//)} @media (max-width: 600px){.x  .y{margin:0 auto}}";
        let want = "a {\n    color: red;\n    background: url(data:image/png;base64,AAA//)\n}\n@media (max-width: 600px) {\n    .x .y {\n        margin: 0 auto\n    }\n}\n";
        assert_eq!(css(src).unwrap(), want);
        assert_eq!(css(want).unwrap(), want, "formatting twice changes nothing");
    }

    #[test]
    fn scss_comments_strings_and_interpolation() {
        let src = "// top\n$w: 10px;\n.a{ /* note */ content:\"a;b{\"; .b-#{$w}{width:$w} &:hover{x:y} a:hover{x:y} }\n\n\n.c{x:y}";
        let want = "// top\n$w: 10px;\n.a {\n    /* note */ content:\"a;b{\";\n    .b-#{$w} {\n        width: $w\n    }\n    &:hover {\n        x: y\n    }\n    a:hover {\n        x: y\n    }\n}\n\n.c {\n    x: y\n}\n";
        assert_eq!(css(src).unwrap(), want);
        assert_eq!(css(want).unwrap(), want);
        assert!(css(".a{").is_err());
    }
}
