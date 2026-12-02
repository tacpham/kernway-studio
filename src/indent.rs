//! Smart indentation while typing, IntelliJ's way, for every language the
//! editor highlights.
//!
//! * **Enter** keeps the line's indentation and goes one level deeper after
//!   a block opener: `{ ( [` everywhere, `:` in Python and YAML, an open
//!   tag in XML, `then` / `do` / `else` in shell, `BEGIN` / `LOOP` / `THEN`
//!   in SQL, and one line under a braceless `if (…)` / `else` / `for (…)`.
//!   After the one statement of a braceless `if` it comes back. Python comes
//!   back after `return`, `pass`, `break`, `continue` and `raise`.
//! * **Enter between a pair**, as in `{|}`, `(|)` or `<a>|</a>`, puts the closer on its own
//!   line, with the caret on an indented line between.
//! * **Enter after an unclosed `{`** adds the matching `}`.
//! * **Enter in a `/* … */` comment** continues it with ` * `. A new `/**`
//!   also gets its ` */`.
//! * **Typing a closer** (`}` `)` `]`, or `</` in XML) first on a line
//!   aligns it with the line that opened the block.
//! * **Enter after a closing word** puts that line back at its block's level
//!   before the new line: `else:` / `elif` / `except` / `finally:` in Python,
//!   `fi` / `done` / `esac` / `else` in shell, `END` / `ELSE` / `EXCEPTION`
//!   in SQL.
//!
//! The text after the caret moves down without its leading spaces, and the
//! spaces left before the caret are dropped.

use crate::highlight::Lang;

/// Spaces per level: 2 for YAML and JSON (IntelliJ's), else 4.
pub fn unit(lang: Lang) -> usize {
    match lang {
        Lang::Yaml | Lang::Json => 2,
        _ => 4,
    }
}

/// What Enter does: chars to remove before / after the caret, the text to
/// insert there and where the caret ends up in it (in chars).
#[derive(Debug, PartialEq)]
pub struct Enter {
    pub remove_before: usize,
    pub remove_after: usize,
    pub insert: String,
    pub caret: usize,
}

/// Languages with `{ }` blocks.
fn braces(lang: Lang) -> bool {
    matches!(lang, Lang::Java | Lang::Kotlin | Lang::CSharp | Lang::Rust | Lang::Go | Lang::Swift | Lang::C | Lang::JavaScript | Lang::TypeScript | Lang::Css | Lang::Scss)
}

/// Languages where `if (x)` may take one statement without braces.
fn braceless(lang: Lang) -> bool {
    matches!(lang, Lang::Java | Lang::Kotlin | Lang::CSharp | Lang::C | Lang::JavaScript | Lang::TypeScript)
}

fn block_comments(lang: Lang) -> bool {
    braces(lang) || lang == Lang::Sql
}

fn lead(s: &str) -> &str {
    &s[..s.len() - s.trim_start_matches([' ', '\t']).len()]
}

fn width(ws: &str) -> usize {
    ws.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

fn spaces(n: usize) -> String {
    " ".repeat(n)
}

/// The code of a line: strings blanked, the line comment cut, trimmed.
fn code(lang: Lang, s: &str) -> String {
    let line_comment: &[&str] = match lang {
        Lang::Python | Lang::Shell | Lang::Yaml | Lang::Toml | Lang::Dockerfile | Lang::Properties => &["#"],
        Lang::Sql => &["--"],
        Lang::Xml | Lang::Markdown | Lang::Plain | Lang::Log | Lang::Json => &[],
        _ => &["//"],
    };
    let mut out = String::with_capacity(s.len());
    let mut quote: Option<char> = None;
    let mut esc = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == q {
                quote = None;
                out.push(c);
            }
            continue;
        }
        if line_comment.iter().any(|m| s[i..].starts_with(m)) {
            break;
        }
        // An apostrophe in prose (XML text, Markdown) or a Rust lifetime is not a quote.
        let is_quote = match c {
            '"' => true,
            '\'' => !matches!(lang, Lang::Xml | Lang::Markdown | Lang::Plain | Lang::Rust),
            '`' => matches!(lang, Lang::JavaScript | Lang::TypeScript | Lang::Go | Lang::Shell | Lang::Kotlin),
            _ => false,
        };
        if is_quote {
            quote = Some(c);
            out.push(c);
            continue;
        }
        out.push(c);
    }
    out.trim_end().to_string()
}

fn last_word(s: &str) -> String {
    s.rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("").to_ascii_lowercase()
}

fn first_word(s: &str) -> String {
    s.trim_start().split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("").to_ascii_lowercase()
}

/// `if (x)`, `else`, `for (…)`, `while (…)`, `else if (…)` without a brace or a statement.
fn braceless_control(c: &str) -> bool {
    let t = c.trim();
    let t = t.strip_prefix('}').map(str::trim_start).unwrap_or(t);
    if t == "else" || t == "do" {
        return true;
    }
    let t = t.strip_prefix("else").map(str::trim_start).unwrap_or(t);
    let Some(rest) = ["if", "for", "while", "foreach", "using", "lock", "fixed"].iter().find_map(|k| t.strip_prefix(k)) else { return false };
    let rest = rest.trim_start();
    if !rest.starts_with('(') || !t.ends_with(')') {
        return false;
    }
    // The parentheses close at the end of the line.
    let mut depth = 0i32;
    for (i, ch) in rest.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return i == rest.len() - 1;
                }
            }
            _ => {}
        }
    }
    false
}

/// Does the line (its code) open a block for the next line?
fn opens(lang: Lang, c: &str) -> bool {
    if c.ends_with(['{', '(', '[']) {
        return true;
    }
    match lang {
        Lang::Python => c.ends_with(':'),
        Lang::Yaml => c.ends_with(':') || c.ends_with(": |") || c.ends_with(": >") || c.ends_with(": |-") || c.ends_with(": >-") || c == "-",
        Lang::Shell => matches!(last_word(c).as_str(), "then" | "do" | "else" | "in") && !c.ends_with(';'),
        Lang::Sql => matches!(last_word(c).as_str(), "begin" | "loop" | "then" | "else" | "declare") || c.eq_ignore_ascii_case("is") || c.eq_ignore_ascii_case("as"),
        Lang::Xml => open_tag_at_end(c),
        _ => false,
    }
}

/// `<a x="1">` at the end (not `</a>`, `<a/>`, `<?…?>`, `<!-- -->`).
fn open_tag_at_end(c: &str) -> bool {
    if !c.ends_with('>') || c.ends_with("/>") || c.ends_with("?>") || c.ends_with("-->") {
        return false;
    }
    let Some(lt) = c.rfind('<') else { return false };
    let tag = &c[lt + 1..];
    tag.starts_with(|ch: char| ch.is_alphabetic() || ch == '_')
}

fn closer_of(open: char) -> char {
    match open {
        '{' => '}',
        '(' => ')',
        _ => ']',
    }
}

/// What Enter at (line, col) does. `line_of(i)` gives a line's text (empty
/// past the end); `unclosed` tells whether the file has more `{` than `}`.
pub fn enter(lang: Lang, line_of: &dyn Fn(usize) -> String, line: usize, col: usize, unclosed: &dyn Fn() -> bool) -> Enter {
    let text = line_of(line);
    let chars: Vec<char> = text.chars().collect();
    let col = col.min(chars.len());
    let before: String = chars[..col].iter().collect();
    let after: String = chars[col..].iter().collect();
    // In the leading spaces: the line moves down as it is (IntelliJ).
    if before.trim().is_empty() {
        let ins = format!("\n{before}");
        return Enter { remove_before: 0, remove_after: 0, caret: ins.chars().count(), insert: ins };
    }
    let base = lead(&text).to_string();
    let remove_before = before.chars().rev().take_while(|c| *c == ' ' || *c == '\t').count();
    let remove_after = after.chars().take_while(|c| *c == ' ' || *c == '\t').count();
    let a = after.trim_start();
    let u = unit(lang);
    let simple = |ind: String, tail: Option<String>| {
        let mut ins = format!("\n{ind}");
        let caret = ins.chars().count();
        if let Some(t) = tail {
            ins.push_str(&t);
        }
        Enter { remove_before, remove_after, insert: ins, caret }
    };
    // Block comments.
    if block_comments(lang) {
        let t = before.trim_start();
        if t.starts_with("/*") && !t.contains("*/") {
            let next = line_of(line + 1);
            let closed = a.contains("*/") || next.trim_start().starts_with('*');
            let tail = (!closed && a.is_empty()).then(|| format!("\n{base} */"));
            return simple(format!("{base} * "), tail);
        }
        if t.starts_with('*') && !t.starts_with("*/") && in_block_comment(line_of, line) {
            return simple(format!("{base}* "), None);
        }
    }
    let c = code(lang, &before);
    let mut ind = width(&base);
    let opener = c.chars().last().filter(|ch| matches!(ch, '{' | '(' | '['));
    let opened = opens(lang, &c);
    let one_line = braceless(lang) && braceless_control(&c);
    if opened || one_line {
        ind += u;
    } else if lang == Lang::Python && matches!(first_word(&c).as_str(), "return" | "pass" | "break" | "continue" | "raise") {
        ind = ind.saturating_sub(u);
    } else if braceless(lang) {
        // The one statement of a braceless `if`: back to the `if`.
        if let Some(prev) = (0..line).rev().map(line_of).find(|l| !l.trim().is_empty())
            && braceless_control(&code(lang, &prev))
            && width(lead(&prev)) + u == width(&base)
        {
            ind = width(lead(&prev));
        }
    }
    let new = spaces(ind);
    // Between a pair: the closer on its own line.
    if let Some(o) = opener
        && a.starts_with(closer_of(o))
    {
        return simple(new, Some(format!("\n{base}")));
    }
    if lang == Lang::Xml && opened && a.starts_with("</") {
        return simple(new, Some(format!("\n{base}")));
    }
    // A `{` nobody closed yet: its `}`.
    if opener == Some('{') && a.is_empty() && braces(lang) && unclosed() {
        return simple(new, Some(format!("\n{base}}}")));
    }
    simple(new, None)
}

/// Is `line` inside a `/* … */` (a `/*` above with no `*/` after it)?
fn in_block_comment(line_of: &dyn Fn(usize) -> String, line: usize) -> bool {
    for i in (0..line).rev().take(500) {
        let l = line_of(i);
        if let Some(e) = l.rfind("*/") {
            // `/* … */` on one line closes; a later `/*` reopens.
            return l[e..].contains("/*");
        }
        if l.contains("/*") {
            return true;
        }
    }
    false
}

/// The leading spaces `line` should get once it starts with a closer that
/// was just typed (`}` `)` `]`, or `</` in XML); None to leave it.
pub fn after_typing(lang: Lang, line_of: &dyn Fn(usize) -> String, line: usize, col: usize) -> Option<String> {
    let text = line_of(line);
    let before: String = text.chars().take(col).collect();
    let t = before.trim_start();
    let cur = lead(&text);
    let want = if t.len() == 1 && matches!(t, "}" | ")" | "]") {
        let close = t.chars().next()?;
        let open = match close {
            '}' => '{',
            ')' => '(',
            _ => '[',
        };
        matching_indent(lang, line_of, line, open, close)?
    } else if lang == Lang::Xml && t == "</" {
        let prev = (0..line).rev().map(line_of).find(|l| !l.trim().is_empty())?;
        let p = width(lead(&prev));
        if open_tag_at_end(&code(lang, &prev)) { p } else { p.saturating_sub(unit(lang)) }
    } else {
        return None;
    };
    (width(cur) != want).then(|| spaces(want))
}

/// The indentation of the line holding the unmatched `open` above `line`.
fn matching_indent(lang: Lang, line_of: &dyn Fn(usize) -> String, line: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 1i32;
    for i in (0..line).rev().take(5000) {
        let l = line_of(i);
        for ch in code(lang, &l).chars().rev() {
            if ch == close {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    return Some(width(lead(&l)));
                }
            }
        }
    }
    None
}

/// On Enter: the leading spaces the current line should get first, when it
/// is a closing word (`else:`, `fi`, `END`…) still at its body's level.
pub fn closing_word(lang: Lang, line_of: &dyn Fn(usize) -> String, line: usize) -> Option<String> {
    let text = line_of(line);
    let c = code(lang, &text);
    let t = c.trim();
    let w = first_word(t);
    let cur = width(lead(&text));
    let prev_line = (0..line).rev().find(|&i| !line_of(i).trim().is_empty())?;
    let prev = line_of(prev_line);
    let p = width(lead(&prev));
    let pc = code(lang, &prev);
    let want = match lang {
        Lang::Python => {
            let opener: &[&str] = match w.as_str() {
                "else" if t.ends_with(':') => &["if", "elif", "for", "while", "try", "except"],
                "elif" => &["if", "elif"],
                "except" => &["try", "except"],
                "finally" if t.ends_with(':') => &["try", "except", "else"],
                _ => return None,
            };
            // The nearest block opener above, less indented.
            (0..line).rev().take(2000).map(line_of).filter(|l| !l.trim().is_empty() && width(lead(l)) < cur).find(|l| opener.contains(&first_word(l).as_str())).map(|l| width(lead(&l)))?
        }
        Lang::Shell | Lang::Sql => {
            let closers: &[&str] = if lang == Lang::Shell { &["fi", "done", "esac", "else", "elif"] } else { &["end", "else", "elsif", "exception"] };
            if !closers.contains(&w.as_str()) || t.len() > 40 {
                return None;
            }
            if opens(lang, &pc) {
                p
            } else if cur == p {
                cur.saturating_sub(unit(lang))
            } else {
                return None;
            }
        }
        _ => return None,
    };
    (want != cur).then(|| spaces(want))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Enter at the `|` of `src`: the text afterwards, with `|` for the caret.
    fn enter_at(lang: Lang, src: &str) -> String {
        let at = src.find('|').unwrap();
        let text = src.replace('|', "");
        let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let line = text[..at].matches('\n').count();
        let col = text[..at].rsplit('\n').next().unwrap().chars().count();
        let get = |i: usize| lines.get(i).cloned().unwrap_or_default();
        let mut lines2 = lines.clone();
        if let Some(ws) = closing_word(lang, &get, line) {
            let l = &lines2[line];
            let old = lead(l).len();
            lines2[line] = format!("{ws}{}", &l[old..]);
        }
        let get2 = |i: usize| lines2.get(i).cloned().unwrap_or_default();
        let col = col + lead(&lines2[line]).len() - lead(&lines[line]).len();
        let text2 = lines2.join("\n");
        let opens_ = text2.matches('{').count() > text2.matches('}').count();
        let e = enter(lang, &get2, line, col, &|| opens_);
        let idx: usize = lines2[..line].iter().map(|l| l.chars().count() + 1).sum::<usize>() + col;
        let chars: Vec<char> = text2.chars().collect();
        let mut out: String = chars[..idx - e.remove_before].iter().collect();
        let ins: Vec<char> = e.insert.chars().collect();
        out.extend(&ins[..e.caret]);
        out.push('|');
        out.extend(&ins[e.caret..]);
        out.extend(&chars[idx + e.remove_after..]);
        out
    }

    #[test]
    fn braces_split_close_and_indent() {
        assert_eq!(enter_at(Lang::Java, "void f() {|}"), "void f() {\n    |\n}");
        assert_eq!(enter_at(Lang::Java, "class A {\n    void f() {|\n}"), "class A {\n    void f() {\n        |\n    }\n}");
        assert_eq!(enter_at(Lang::Java, "void f() {|\n}"), "void f() {\n    |\n}", "closed already: no second brace");
        assert_eq!(enter_at(Lang::Rust, "    let v = vec![|];"), "    let v = vec![\n        |\n    ];");
        assert_eq!(enter_at(Lang::Go, "func f() {   |   x()"), "func f() {\n    |x()");
        assert_eq!(enter_at(Lang::Java, "    foo(); // {|"), "    foo(); // {\n    |", "a brace in a comment");
        assert_eq!(enter_at(Lang::Java, "    s = \"{\";|"), "    s = \"{\";\n    |", "a brace in a string");
        assert_eq!(enter_at(Lang::Json, "{|}"), "{\n  |\n}");
    }

    #[test]
    fn braceless_if_indents_one_statement() {
        assert_eq!(enter_at(Lang::Java, "    if (a > b)|"), "    if (a > b)\n        |");
        assert_eq!(enter_at(Lang::Java, "    if (a > b)\n        max = a;|"), "    if (a > b)\n        max = a;\n    |");
        assert_eq!(enter_at(Lang::CSharp, "    } else|"), "    } else\n        |");
        assert_eq!(enter_at(Lang::JavaScript, "for (let i = 0; i < n; i++)|"), "for (let i = 0; i < n; i++)\n    |");
        assert_eq!(enter_at(Lang::Java, "    if (f(x)) y();|"), "    if (f(x)) y();\n    |");
    }

    #[test]
    fn python_yaml_shell_sql_xml() {
        assert_eq!(enter_at(Lang::Python, "def f(a):|"), "def f(a):\n    |");
        assert_eq!(enter_at(Lang::Python, "def f(a):\n    return a|"), "def f(a):\n    return a\n|");
        assert_eq!(enter_at(Lang::Python, "if a:\n    x = 1\n    else:|"), "if a:\n    x = 1\nelse:\n    |");
        assert_eq!(enter_at(Lang::Python, "x = {'a': 1}  # done:|"), "x = {'a': 1}  # done:\n|");
        assert_eq!(enter_at(Lang::Yaml, "spec:|"), "spec:\n  |");
        assert_eq!(enter_at(Lang::Shell, "if [ -f x ]; then|"), "if [ -f x ]; then\n    |");
        assert_eq!(enter_at(Lang::Shell, "if [ -f x ]; then\n    echo y\n    fi|"), "if [ -f x ]; then\n    echo y\nfi\n|");
        assert_eq!(enter_at(Lang::Sql, "BEGIN|"), "BEGIN\n    |");
        assert_eq!(enter_at(Lang::Sql, "BEGIN\n    x := 1;\n    END;|"), "BEGIN\n    x := 1;\nEND;\n|");
        assert_eq!(enter_at(Lang::Xml, "<rows>|</rows>"), "<rows>\n    |\n</rows>");
        assert_eq!(enter_at(Lang::Xml, "<a><b/>|"), "<a><b/>\n|");
        assert_eq!(enter_at(Lang::Xml, "    <row id=\"1\">|"), "    <row id=\"1\">\n        |");
    }

    #[test]
    fn comments_continue() {
        assert_eq!(enter_at(Lang::Java, "    /**|"), "    /**\n     * |\n     */");
        assert_eq!(enter_at(Lang::Java, "    /**\n     * Price.|\n     */"), "    /**\n     * Price.\n     * |\n     */");
        assert_eq!(enter_at(Lang::Java, "    /* a */ x = 1;|"), "    /* a */ x = 1;\n    |");
    }

    #[test]
    fn typed_closers_align_with_their_opener() {
        let lines = ["class A {", "    void f() {", "        x();", "        }"];
        let get = |i: usize| lines.get(i).map(|s| s.to_string()).unwrap_or_default();
        assert_eq!(after_typing(Lang::Java, &get, 3, 9), Some("    ".into()));
        let lines = ["<a>", "    <b>x</b>", "    </"];
        let get = |i: usize| lines.get(i).map(|s| s.to_string()).unwrap_or_default();
        assert_eq!(after_typing(Lang::Xml, &get, 2, 6), Some(String::new()));
        let lines = ["f(", "    a,", "    )"];
        let get = |i: usize| lines.get(i).map(|s| s.to_string()).unwrap_or_default();
        assert_eq!(after_typing(Lang::Python, &get, 2, 5), Some(String::new()));
        // Not first on the line: left alone.
        let lines = ["{", "    x }"];
        let get = |i: usize| lines.get(i).map(|s| s.to_string()).unwrap_or_default();
        assert_eq!(after_typing(Lang::Java, &get, 1, 7), None);
    }
}
