//! Reformat Code for Groovy / Gradle / Jenkinsfile, whose language server
//! does not format: every line re-indented by its bracket depth, 4 spaces
//! (IntelliJ's), `.call()` chains one level deeper, trailing spaces dropped.
//!
//! Only indentation changes. Lines that start inside a multi-line string
//! (`'''…'''`, `"""…"""`) are left exactly as they are, since their spaces
//! are part of the value.

/// Where a scan is at the end of a line.
#[derive(Clone, Copy, PartialEq)]
enum In {
    Code,
    Block,
    /// A multi-line string, closed by three of this quote.
    Triple(u8),
}

pub fn groovy(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut depth: i64 = 0;
    let mut state = In::Code;
    for raw in text.split_inclusive('\n') {
        let nl = raw.ends_with('\n');
        let line = raw.trim_end_matches(['\n', '\r']);
        let starts_in = state;
        // Scan the line: brackets outside strings and comments.
        let b = line.as_bytes();
        let mut i = 0;
        let mut lead_close = 0i64;
        let mut seen_code = false;
        let start_depth = depth;
        while i < b.len() {
            match state {
                In::Triple(q) => {
                    if b[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b[i..].starts_with(&[q, q, q]) {
                        state = In::Code;
                        i += 3;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                In::Block => {
                    if b[i..].starts_with(b"*/") {
                        state = In::Code;
                        i += 2;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                In::Code => {}
            }
            let c = b[i];
            if c.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if b[i..].starts_with(b"//") {
                break;
            }
            if b[i..].starts_with(b"/*") {
                state = In::Block;
                i += 2;
                continue;
            }
            if (c == b'\'' || c == b'"') && b[i..].starts_with(&[c, c, c]) {
                state = In::Triple(c);
                i += 3;
                seen_code = true;
                continue;
            }
            if c == b'\'' || c == b'"' {
                i += 1;
                while i < b.len() && b[i] != c {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i += 1;
                seen_code = true;
                continue;
            }
            match c {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => {
                    depth -= 1;
                    if !seen_code {
                        lead_close += 1;
                    }
                }
                _ => seen_code = true,
            }
            if !matches!(c, b'}' | b')' | b']') {
                seen_code = true;
            }
            i += 1;
        }
        if depth < 0 {
            return Err("an unmatched closing bracket".into());
        }
        let trimmed = line.trim();
        if matches!(starts_in, In::Triple(_)) {
            // Inside a string: verbatim.
            out.push_str(raw);
            continue;
        }
        if !trimmed.is_empty() {
            let mut level = (start_depth - lead_close).max(0) as usize;
            if trimmed.starts_with('.') || trimmed.starts_with("?.") {
                level += 1;
            }
            // Block comment lines: ` * text` under the `/*`.
            let pad = if starts_in == In::Block && trimmed.starts_with('*') { " " } else { "" };
            out.extend(std::iter::repeat_n(' ', level * 4));
            out.push_str(pad);
            out.push_str(trimmed);
        }
        if nl {
            out.push('\n');
        }
    }
    if depth != 0 {
        return Err("an unclosed bracket".into());
    }
    if matches!(state, In::Triple(_)) {
        return Err("an unclosed multi-line string".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_indent_by_brackets_and_strings_stay() {
        let src = "class Build {\ndef run() {\n  def s = '''a\n   b {'''\nprintln \"x}\" // }\nlist.each {\nit\n}\n.collect()\n/* note\n* more */\n}\n}\n";
        let want = "class Build {\n    def run() {\n        def s = '''a\n   b {'''\n        println \"x}\" // }\n        list.each {\n            it\n        }\n            .collect()\n        /* note\n         * more */\n    }\n}\n";
        assert_eq!(groovy(src).unwrap(), want);
        assert_eq!(groovy(want).unwrap(), want, "formatting twice changes nothing");
        assert!(groovy("a {\n").is_err());
    }

    #[test]
    fn gradle_closures_and_calls() {
        let src = "dependencies {\nimplementation(\n'a:b:1'\n)\n}\n";
        assert_eq!(groovy(src).unwrap(), "dependencies {\n    implementation(\n        'a:b:1'\n    )\n}\n");
    }
}
