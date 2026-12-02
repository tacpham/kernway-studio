//! The passages the code index keeps apart: what people wrote *about* the
//! code — docs (Markdown, text) cut at their headings, and the comments above
//! declarations (doc comments, docstrings, a file's header comment).
//!
//! A comment is kept with the symbol it describes, so a search hit on it can
//! show the symbol's *current* source next to it — the comment is a claim,
//! the code is the truth.

use crate::highlight::Lang;
use crate::outline::Sym;

/// Longest passage (characters); a longer doc section is cut at paragraphs.
const MAX_CHARS: usize = 1500;
/// Shorter comments say little ("getter", "TODO") and are left out.
const MIN_CHARS: usize = 24;

#[derive(Debug, Clone, PartialEq)]
pub struct Passage {
    /// "doc" (a docs section) or "comment" (about a symbol, or a file's header).
    pub kind: &'static str,
    /// 1-based lines.
    pub line: usize,
    pub end_line: usize,
    /// The symbol a comment describes.
    pub symbol: Option<String>,
    pub text: String,
}

/// Markdown / text: one passage per section (its heading path in front, so
/// "Install > Windows" is part of what it means), long sections cut.
pub fn docs(text: &str) -> Vec<Passage> {
    let mut out = vec![];
    let mut heads: Vec<(usize, String)> = vec![];
    let mut body: Vec<&str> = vec![];
    let mut start = 1;
    let mut in_fence = false;
    let flush = |heads: &[(usize, String)], body: &mut Vec<&str>, start: usize, end: usize, out: &mut Vec<Passage>| {
        let title = heads.iter().map(|(_, h)| h.as_str()).collect::<Vec<_>>().join(" > ");
        let mut piece = String::new();
        let mut piece_start = start;
        let mut line = start;
        for l in body.iter() {
            // Cut at a blank line once the piece is long enough.
            if l.trim().is_empty() && piece.len() > MAX_CHARS / 2 {
                push(&mut piece, &title, piece_start, line, out);
                piece_start = line + 1;
            } else {
                piece.push_str(l);
                piece.push('\n');
            }
            line += 1;
        }
        push(&mut piece, &title, piece_start, end, out);
        body.clear();
    };
    fn push(piece: &mut String, title: &str, start: usize, end: usize, out: &mut Vec<Passage>) {
        let t = piece.trim();
        if t.len() >= MIN_CHARS || (!title.is_empty() && !t.is_empty()) {
            let text = if title.is_empty() { t.to_string() } else { format!("{title}\n{t}") };
            out.push(Passage { kind: "doc", line: start, end_line: end.max(start), symbol: None, text: cut(&text) });
        }
        piece.clear();
    }
    for (i, l) in text.lines().enumerate() {
        let n = i + 1;
        if l.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        let level = l.chars().take_while(|c| *c == '#').count();
        if !in_fence && (1..=6).contains(&level) && l[level..].starts_with(' ') {
            flush(&heads, &mut body, start, n - 1, &mut out);
            heads.retain(|(lv, _)| *lv < level);
            heads.push((level, l[level..].trim().to_string()));
            start = n;
            continue;
        }
        if body.is_empty() && l.trim().is_empty() {
            start = n + 1;
            continue;
        }
        body.push(l);
    }
    flush(&heads, &mut body, start, text.lines().count(), &mut out);
    out
}

/// How a file writes comments: a language kernway parses, or one of the
/// index's language table ([`crate::langs`]).
#[derive(Clone, Copy)]
pub enum Syntax {
    Lang(Lang),
    Table(&'static crate::langs::Style),
}

/// The comments of a code file: the block right above each declaration (or
/// a Python docstring right below it), and the file's header comment.
pub fn comments(text: &str, lang: Lang, syms: &[Sym]) -> Vec<Passage> {
    comments_in(text, Syntax::Lang(lang), syms)
}

pub fn comments_in(text: &str, syntax: Syntax, syms: &[Sym]) -> Vec<Passage> {
    let lang = match syntax {
        Syntax::Lang(l) => l,
        Syntax::Table(_) => Lang::Plain,
    };
    let lines: Vec<&str> = text.lines().collect();
    let mut out = vec![];
    // The file's header: the comment block it starts with (//!, /** */, #…, a module docstring).
    let (head, end) = block_below(&lines, 0, lang).or_else(|| block_from(&lines, 0, syntax)).unwrap_or_default();
    if head.len() >= MIN_CHARS {
        out.push(Passage { kind: "comment", line: 1, end_line: end, symbol: None, text: cut(&head) });
    }
    for s in syms {
        let decl = s.start_line; // 0-based
        let found = block_above(&lines, decl, syntax).or_else(|| if lang == Lang::Python { docstring(&lines, decl) } else { None });
        if let Some((c, from, to)) = found
            && c.len() >= MIN_CHARS
            && !(from == 1 && head.len() >= MIN_CHARS && to <= end)
        {
            let sig = lines.get(decl).map(|l| l.trim()).unwrap_or("");
            out.push(Passage { kind: "comment", line: from, end_line: to, symbol: Some(s.name.clone()), text: cut(&format!("{} {}: {c}\n{sig}", s.kind, s.name)) });
        }
    }
    out
}

/// What a comment line says, without its marker; None for a line that is not a comment.
fn comment_text(l: &str, syntax: Syntax) -> Option<&str> {
    let t = l.trim();
    let lang = match syntax {
        Syntax::Lang(l) => l,
        // A table language: its own markers (longest first: `///` before `//`).
        Syntax::Table(st) => {
            let mut marks: Vec<&str> = st.line.to_vec();
            if let Some((open, close)) = st.block {
                marks.extend([open, close]);
            }
            marks.sort_by_key(|m| std::cmp::Reverse(m.len()));
            for m in marks {
                if let Some(r) = t.strip_prefix(m) {
                    let r = st.block.map(|(_, c)| r.trim_end_matches(c)).unwrap_or(r);
                    return Some(r.trim_start_matches(['*', '/', '-', '#', '!', '%', ';']).trim());
                }
            }
            // Inside a /* … */ block: lines starting with `*`.
            if st.block.is_some_and(|(o, _)| o == "/*") && t.starts_with('*') {
                return Some(t.trim_start_matches('*').trim_end_matches("*/").trim());
            }
            return None;
        }
    };
    let hash = matches!(lang, Lang::Python | Lang::Shell | Lang::Yaml | Lang::Toml);
    for m in ["///", "//!", "//", "/**", "/*", "*/"] {
        if let Some(r) = t.strip_prefix(m) {
            return Some(r.trim_end_matches("*/").trim());
        }
    }
    if let Some(r) = t.strip_prefix('*') {
        return Some(r.trim_end_matches("*/").trim());
    }
    if lang == Lang::Sql
        && let Some(r) = t.strip_prefix("--")
    {
        return Some(r.trim());
    }
    if hash && !t.starts_with("#!") && !t.starts_with("#[") {
        return t.strip_prefix('#').map(str::trim);
    }
    None
}

/// Attributes / annotations between a doc comment and its declaration.
fn is_attribute(l: &str) -> bool {
    let t = l.trim();
    t.starts_with("#[") || t.starts_with('@') || t.starts_with("[") && t.ends_with(']')
}

/// The comment block ending right above line `decl` (0-based): (text, first line, last line), 1-based.
fn block_above(lines: &[&str], decl: usize, syntax: Syntax) -> Option<(String, usize, usize)> {
    let mut i = decl;
    while i > 0 && is_attribute(lines[i - 1]) {
        i -= 1;
    }
    let end = i;
    let mut parts = vec![];
    while i > 0 {
        match comment_text(lines[i - 1], syntax) {
            Some(t) => {
                parts.push(t);
                i -= 1;
            }
            None => break,
        }
    }
    if parts.is_empty() {
        return None;
    }
    parts.reverse();
    Some((join(&parts), i + 1, end))
}

/// The comment block starting at line `from` (0-based), for a file's header.
fn block_from(lines: &[&str], from: usize, syntax: Syntax) -> Option<(String, usize)> {
    let mut parts = vec![];
    let mut i = from;
    while i < lines.len() {
        match comment_text(lines[i], syntax) {
            Some(t) => parts.push(t),
            None if lines[i].trim().is_empty() && parts.is_empty() => {}
            None => break,
        }
        i += 1;
    }
    (!parts.is_empty()).then(|| (join(&parts), i))
}

/// A Python module docstring at the top of the file.
fn block_below(lines: &[&str], from: usize, lang: Lang) -> Option<(String, usize)> {
    if lang != Lang::Python {
        return None;
    }
    let first = lines.iter().skip(from).position(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))? + from;
    docstring_at(lines, first).map(|(t, _, e)| (t, e))
}

/// A Python docstring right below `def` / `class` at `decl` (0-based).
fn docstring(lines: &[&str], decl: usize) -> Option<(String, usize, usize)> {
    // The body starts after the line that ends the signature (`:` at its end).
    let body = (decl..lines.len().min(decl + 20)).find(|&i| lines[i].trim_end().ends_with(':'))? + 1;
    docstring_at(lines, body)
}

fn docstring_at(lines: &[&str], at: usize) -> Option<(String, usize, usize)> {
    let t = lines.get(at)?.trim();
    let q = ["\"\"\"", "'''"].into_iter().find(|q| t.starts_with(q))?;
    let rest = &t[3..];
    if let Some(one) = rest.strip_suffix(q) {
        return Some((one.trim().to_string(), at + 1, at + 1));
    }
    let mut parts = vec![rest.trim()];
    for (j, l) in lines.iter().enumerate().skip(at + 1) {
        if let Some(i) = l.find(q) {
            parts.push(l[..i].trim());
            return Some((join(&parts), at + 1, j + 1));
        }
        parts.push(l.trim());
    }
    None
}

fn join(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

fn cut(s: &str) -> String {
    if s.len() <= MAX_CHARS {
        return s.to_string();
    }
    let mut end = MAX_CHARS;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Names in a comment or doc that look like code (`snake_case`, `camelCase`,
/// `call()`, `Type::item`, anything in backticks): what to check against the
/// code, to tell a comment that may be out of date.
pub fn code_names(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut add = |w: &str| {
        let w = w.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_'));
        if w.len() >= 4 && !w.chars().all(|c| c.is_ascii_digit()) && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    };
    // In backticks: every identifier inside counts (`Index::open` → Index, open).
    for (i, part) in text.split('`').enumerate() {
        if i % 2 == 1 && part.len() < 80 {
            for w in part.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                if looks_like_code(w) || part.contains("::") || part.ends_with("()") {
                    add(w);
                }
            }
        }
    }
    // Outside backticks: only words that cannot be plain English — or that
    // are called: `name()` (with nothing between the parentheses).
    let mut start = None;
    for (i, c) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
        let ident = c.is_alphanumeric() || c == '_';
        match (start, ident) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                let w = &text[s..i];
                if looks_like_code(w) || text[i..].starts_with("()") {
                    add(w);
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// snake_case (a letter, _, a letter) or camelCase (lower then upper inside).
fn looks_like_code(w: &str) -> bool {
    let b = w.as_bytes();
    let snake = w.contains('_') && w.trim_matches('_').contains('_') && w.chars().any(|c| c.is_ascii_lowercase());
    let camel = b.windows(2).any(|p| p[0].is_ascii_lowercase() && p[1].is_ascii_uppercase());
    snake || camel
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: docs become passages that keep their context. Input: a doc with
    /// a title, two sections and a code fence holding a `#` line. Expected:
    /// one passage per section, the heading path in front; the fence's `#` is
    /// not a heading.
    #[test]
    fn docs_are_cut_at_headings_with_their_path() {
        let md = "# Readings\n\nIntro text about interval readings shown in the UI.\n\n## Limits\n\nThe grid shows at most the configured maximum.\n\n```sh\n# not a heading\n```\n\n## Export\n\nExport to CSV.\n";
        let p = docs(md);
        assert_eq!(p.len(), 3, "{p:#?}");
        assert!(p[1].text.starts_with("Readings > Limits\n") && p[1].text.contains("# not a heading"), "{}", p[1].text);
        assert_eq!((p[1].line, p[1].kind), (7, "doc"));
        assert!(p[2].text.starts_with("Readings > Export"));
    }

    /// Purpose: a comment is found with the symbol it describes, across
    /// languages. Input: Rust (/// over #[attr]), Java (/** */ over
    /// @Override), Python (docstring), a too-short comment. Expected: each
    /// long comment tied to its symbol; the short one left out; the file
    /// header taken once.
    #[test]
    fn comments_are_tied_to_their_symbol() {
        let rs = "//! The shop's checkout: totals, taxes and the receipt that is printed.\n\nuse x;\n\n/// Add the order lines and the tax, rounded to cents.\n#[inline]\nfn total() {}\n\n// getter\nfn name() {}\n";
        let syms = crate::outline::builtin(rs, Lang::Rust, false);
        let c = comments(rs, Lang::Rust, &syms);
        assert_eq!(c[0].symbol, None);
        assert!(c[0].text.contains("checkout"));
        let t = c.iter().find(|p| p.symbol.as_deref() == Some("total")).expect("total's comment");
        assert!(t.text.contains("Add the order lines and the tax") && t.text.contains("fn total()"), "{}", t.text);
        assert_eq!((t.line, t.end_line), (5, 5), "the comment, not the attribute under it");
        assert!(!c.iter().any(|p| p.symbol.as_deref() == Some("name")), "too short to say anything");

        let java = "class A {\n    /**\n     * Sends the receipt by email to the customer.\n     */\n    @Override\n    public void send() {\n        mail();\n    }\n}\n";
        let syms = crate::outline::builtin(java, Lang::Java, false);
        let c = comments(java, Lang::Java, &syms);
        assert!(c.iter().any(|p| p.symbol.as_deref() == Some("send") && p.text.contains("Sends the receipt by email")), "{c:#?}");

        let py = "def refund(order):\n    \"\"\"Give the money back when an order is\n    cancelled before it ships.\"\"\"\n    pass\n";
        let syms = crate::outline::builtin(py, Lang::Python, false);
        let c = comments(py, Lang::Python, &syms);
        assert!(c.iter().any(|p| p.symbol.as_deref() == Some("refund") && p.text.contains("cancelled before it ships")), "{c:#?}");
    }

    /// Purpose: comments are read in the index's table languages too. Input:
    /// PHP (/** */ over a method), Elixir (# over def). Expected: each tied to
    /// its function.
    #[test]
    fn comments_in_table_languages() {
        let php = "<?php\nclass Invoice {\n    /**\n     * Adds the lines and the tax of the invoice.\n     */\n    public function total() {\n    }\n}\n";
        let st = crate::langs::style("php").unwrap();
        let c = comments_in(php, Syntax::Table(st), &crate::langs::symbols(php, st));
        assert!(c.iter().any(|p| p.symbol.as_deref() == Some("total") && p.text.contains("Adds the lines and the tax")), "{c:#?}");
        let ex = "defmodule Cart do\n  # Sums the prices of every item in the cart.\n  def total(items), do: 0\nend\n";
        let st = crate::langs::style("ex").unwrap();
        let c = comments_in(ex, Syntax::Table(st), &crate::langs::symbols(ex, st));
        assert!(c.iter().any(|p| p.symbol.as_deref() == Some("total") && p.text.contains("Sums the prices")), "{c:#?}");
    }

    /// Purpose: the names a comment relies on are recognised, so a renamed
    /// function shows up as "may be out of date" — without flagging English.
    /// Input: prose with snake_case, camelCase, call(), backticks and plain
    /// words. Expected: only the code names.
    #[test]
    fn code_names_are_told_from_english() {
        let n = code_names("Calls remember_project and saveAll() first; see `Index::open`. The total is shown.");
        assert_eq!(n, vec!["Index", "open", "remember_project", "saveAll"]);
        // A declaration line: the name, not "name(arg".
        assert_eq!(code_names("def load_rows(limit): calls load_rows_v1()"), vec!["load_rows", "load_rows_v1"]);
    }
}
