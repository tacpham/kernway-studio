//! Syntax highlighting: tiny hand-written, line-at-a-time lexers.
//!
//! ## Problem
//! The editor must colour text the instant a file opens, including multi-GB
//! logs, and must stay cheap enough to re-run for every visible line on every
//! frame (egui is an immediate-mode GUI: nothing is retained between frames).
//!
//! ## Approach
//! Each language is a small byte-level scanner that turns **one line** into a
//! list of [`Span`]s (byte range + [`Tok`] kind). Only the visible lines are
//! highlighted each frame. The single piece of cross-line state is a small
//! [`State`]: does this line start inside a block comment (`/* … */`,
//! `<!-- … -->`), a triple-quoted string (Python, Swift `"""`), a backtick
//! string (JavaScript template, Go raw string) or a Markdown code fence? It is
//! passed in and returned for the next line. The editor caches that one byte
//! per line and invalidates it from the edited line down, so scrolling never
//! re-lexes the file.
//!
//! Every language uses the same token kinds ([`Tok`]), so keywords, types,
//! strings, comments and annotations have the same colours in Java, C#,
//! Kotlin, Rust, Go, Swift, C/C++, JavaScript, TypeScript and Python (one
//! scanner, `scanner::code`, driven by a per-language [`Syntax`]).
//!
//! ## Why not tree-sitter / syntect?
//! A real grammar engine gives better accuracy (nested generics, string
//! templates…) but costs startup time, binary size and memory per document,
//! and its incremental parse would have to cover the whole file. For a viewer
//! whose main job is "open anything instantly", approximate colouring of the
//! visible window is the better trade-off. Large (read-only, memory-mapped)
//! files skip the block-comment pre-pass entirely.
//!
//! ## Adding a language
//! Add a [`Lang`] variant, map extensions in [`Lang::from_path`], give it a
//! display name, and either describe it with a [`Syntax`] (brace and script
//! languages) or write a `fn mylang(line, …, out)` that pushes spans covering
//! the line; dispatch to it from [`highlight_line`]. If a construct can span
//! lines, return the carried state and list the language in
//! [`Lang::has_block_comments`]. Colours come from [`crate::theme::Palette::tok`].


mod asm;
mod clike;
mod config;
mod css;
mod logs;
mod markup;
mod scanner;
mod shell;

pub use self::scanner::regex_end;
use self::{asm::*, clike::*, config::*, css::*, logs::*, markup::*, scanner::*, shell::*};

// ---- Language detection ----

/// Languages with a dedicated highlighter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Java,
    Kotlin,
    CSharp,
    Rust,
    Go,
    Swift,
    /// C, C++, Objective-C.
    C,
    JavaScript,
    TypeScript,
    Python,
    Json,
    Toml,
    Markdown,
    Shell,
    Dockerfile,
    /// Assembly: GNU as (`.s`, `.S`), NASM / YASM / MASM (`.asm`).
    Asm,
    /// `.http` request files (IntelliJ HTTP Client format).
    Http,
    /// Style sheets: CSS,
    Css,
    /// and SCSS / Sass / Less (the same, with `//` comments, variables, nesting, mixins).
    Scss,
    Xml,
    Properties,
    Yaml,
    Sql,
    /// kernway-lang (`.kwl`, `.kwli` interfaces).
    Kernway,
    Log,
    Plain,
}

impl Lang {
    /// Pick a highlighter from the file name / extension (case-insensitive).
    /// Rotated logs such as `server.log.1` are recognised as logs.
    pub fn from_path(p: &std::path::Path) -> Lang {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if name == "dockerfile" || name.starts_with("dockerfile.") || name.ends_with(".dockerfile") || name == "containerfile" {
            return Lang::Dockerfile;
        }
        if matches!(name.as_str(), ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" | ".zprofile") {
            return Lang::Shell;
        }
        match ext.as_str() {
            "java" | "groovy" | "gradle" | "jsp" => Lang::Java,
            "rs" => Lang::Rust,
            "go" => Lang::Go,
            "swift" => Lang::Swift,
            "c" | "h" | "cpp" | "cc" | "cxx" | "c++" | "hpp" | "hh" | "hxx" | "ipp" | "m" | "mm" | "ino" => Lang::C,
            "js" | "mjs" | "cjs" | "jsx" => Lang::JavaScript,
            "ts" | "mts" | "cts" | "tsx" => Lang::TypeScript,
            "py" | "pyi" | "pyw" => Lang::Python,
            "json" | "jsonc" | "json5" | "jsonl" | "ndjson" | "har" | "ipynb" => Lang::Json,
            "toml" => Lang::Toml,
            "md" | "markdown" | "mdx" => Lang::Markdown,
            "sh" | "bash" | "zsh" | "ksh" | "command" => Lang::Shell,
            "s" | "asm" | "nasm" | "yasm" | "inc" | "a51" | "x86" | "arm" => Lang::Asm,
            "kt" | "kts" => Lang::Kotlin,
            "kwl" | "kwli" => Lang::Kernway,
            "cs" | "csx" => Lang::CSharp,
            "http" | "rest" => Lang::Http,
            "css" | "pcss" | "postcss" => Lang::Css,
            "scss" | "sass" | "less" => Lang::Scss,
            "xml" | "xsd" | "xsl" | "xslt" | "wsdl" | "xhtml" | "html" | "pom" | "jrxml" | "svg" | "plist" => Lang::Xml,
            "properties" | "conf" | "env" | "ini" | "cfg" => Lang::Properties,
            "yml" | "yaml" => Lang::Yaml,
            // SQL scripts, Oracle PL/SQL units (SQL Developer / Toad extensions), MySQL routines.
            "sql" | "pks" | "pkb" | "pck" | "prc" | "fnc" | "trg" | "plsql" | "pls" | "ddl" => Lang::Sql,
            // Query consoles of Redis / MongoDB connections (same editor and Run keys).
            "redis" | "mongo" => Lang::Sql,
            "log" | "out" => Lang::Log,
            _ if name.contains(".log") || name.ends_with("catalina.out") => Lang::Log,
            _ => Lang::Plain,
        }
    }

    /// Human-readable name shown in the status bar.
    pub fn name(self) -> &'static str {
        match self {
            Lang::Java => "Java",
            Lang::Kotlin => "Kotlin",
            Lang::CSharp => "C#",
            Lang::Rust => "Rust",
            Lang::Go => "Go",
            Lang::Swift => "Swift",
            Lang::C => "C / C++",
            Lang::JavaScript => "JavaScript",
            Lang::TypeScript => "TypeScript",
            Lang::Python => "Python",
            Lang::Json => "JSON",
            Lang::Toml => "TOML",
            Lang::Css => "CSS",
            Lang::Scss => "SCSS / Less",
            Lang::Markdown => "Markdown",
            Lang::Shell => "Shell",
            Lang::Dockerfile => "Dockerfile",
            Lang::Asm => "Assembly",
            Lang::Http => "HTTP",
            Lang::Xml => "XML",
            Lang::Properties => "Properties",
            Lang::Yaml => "YAML",
            Lang::Sql => "SQL",
            Lang::Kernway => "Kernway",
            Lang::Log => "Log",
            Lang::Plain => "Plain text",
        }
    }

    /// Whether a line can end inside a multi-line construct (needs carried state).
    pub fn has_block_comments(self) -> bool {
        matches!(
            self,
            Lang::Java | Lang::Kotlin | Lang::CSharp | Lang::Xml | Lang::Sql | Lang::Rust | Lang::Go | Lang::Swift | Lang::C | Lang::JavaScript | Lang::TypeScript | Lang::Python | Lang::Json | Lang::Markdown | Lang::Asm | Lang::Css | Lang::Scss | Lang::Kernway
        )
    }
}

// ---- Token kinds and keyword tables ----

/// Semantic token kinds; the theme maps each to a colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tok {
    Text,
    Keyword,
    Type,
    String,
    Number,
    Comment,
    Annotation,
    Tag,
    Attr,
    /// Key in a properties / YAML file.
    Key,
    /// Log levels (`Error` also covers stack-trace lines).
    Error,
    Warn,
    Info,
    Debug,
    /// Leading timestamp of a log line.
    Time,
}


/// A highlighted region: `(start_byte, end_byte, kind)` within one line.
pub type Span = (usize, usize, Tok);

// ---- Entry point ----

/// What a line starts inside of (carried from the previous line).
pub type State = u8;
/// Nothing open.
pub const ST_NONE: State = 0;
/// `/* … */` or `<!-- … -->`.
pub const ST_BLOCK: State = 1;
/// `"""` string (Python, Swift, Kotlin).
pub const ST_TRIPLE_DQ: State = 2;
/// `'''` string (Python).
pub const ST_TRIPLE_SQ: State = 3;
/// Backtick string: JavaScript template literal, Go raw string.
pub const ST_BACKTICK: State = 4;
/// Inside a Markdown code fence.
pub const ST_FENCE: State = 5;

/// Highlight one line. `state` = what the line starts inside of; returns the
/// state at its end.
pub fn highlight_line(lang: Lang, line: &str, state: State, out: &mut Vec<Span>) -> State {
    out.clear();
    let in_block = state == ST_BLOCK;
    let b = |x: bool| if x { ST_BLOCK } else { ST_NONE };
    match lang {
        Lang::Java | Lang::Kotlin => b(c_like(line, in_block, if lang == Lang::Java { JAVA_KW } else { KOTLIN_KW }, Flavor::Java, out)),
        Lang::CSharp => b(c_like(line, in_block, CS_KW, Flavor::CSharp, out)),
        Lang::Rust => code(line, state, &RUST, out),
        Lang::Go => code(line, state, &GO, out),
        Lang::Swift => code(line, state, &SWIFT, out),
        Lang::Kernway => code(line, state, &KERNWAY, out),
        Lang::C => code(line, state, &C, out),
        Lang::JavaScript => code(line, state, &JS, out),
        Lang::TypeScript => code(line, state, &TS, out),
        Lang::Python => code(line, state, &PYTHON, out),
        Lang::Json => code(line, state, &JSON, out),
        Lang::Markdown => markdown(line, state, out),
        Lang::Asm => asm(line, state, out),
        Lang::Css | Lang::Scss => css(line, state, lang == Lang::Scss, out),
        Lang::Toml => {
            toml(line, out);
            ST_NONE
        }
        Lang::Shell | Lang::Dockerfile => {
            shell(line, lang == Lang::Dockerfile, out);
            ST_NONE
        }
        Lang::Http => {
            http(line, out);
            ST_NONE
        }
        Lang::Sql => b(c_like(line, in_block, SQL_KW, Flavor::Sql, out)),
        Lang::Xml => b(xml(line, in_block, out)),
        Lang::Properties | Lang::Yaml => {
            props(line, lang == Lang::Yaml, out);
            ST_NONE
        }
        Lang::Log => {
            log(line, out);
            ST_NONE
        }
        Lang::Plain => {
            out.push((0, line.len(), Tok::Text));
            ST_NONE
        }
    }
}

#[cfg(test)]
mod tests {
    /// No highlighter may cut a character in two (a crash on `—`, `é`, emoji),
    /// wherever it sits in a line, in any language.
    #[test]
    fn multibyte_characters_anywhere_never_crash() {
        let langs = [
            Lang::Java, Lang::Kotlin, Lang::CSharp, Lang::Rust, Lang::Go, Lang::Swift, Lang::C, Lang::JavaScript, Lang::TypeScript, Lang::Python, Lang::Json, Lang::Toml, Lang::Markdown,
            Lang::Shell, Lang::Dockerfile, Lang::Asm, Lang::Http, Lang::Css, Lang::Scss, Lang::Xml, Lang::Properties, Lang::Yaml, Lang::Sql, Lang::Kernway, Lang::Log, Lang::Plain,
        ];
        let samples = [
            "# Title — with **bold** and `code` and [link](http://a) é",
            "let s = \"Trần — Ánh\"; // ghi chú — tiếng Việt 🎉",
            "SELECT 'Lê Bình' — x FROM t WHERE a = 'é' -- chú thích",
            "key: value — ü # comment 日本",
            "<a href=\"x\">Trần—Ánh</a> <!-- é -->",
            "GET http://a/b?q=é — x",
            "2026-11-29 ERROR — échec at Foo.bar(Foo.java:12) 🙂",
            "x = \"\"\"é—\"\"\" + '—' + `—` /* — */ ** — ** [—](—)",
        ];
        let mut out = vec![];
        for lang in langs {
            for s in samples {
                // Every prefix too: the multibyte character at the end, in the middle…
                for (cut, _) in s.char_indices() {
                    out.clear();
                    highlight_line(lang, &s[..cut], ST_NONE, &mut out);
                    for &(a, b, _) in &out {
                        assert!(s[..cut].is_char_boundary(a) && s[..cut].is_char_boundary(b) && a <= b, "{lang:?}: span {a}..{b} of {:?}", &s[..cut]);
                    }
                }
            }
        }
    }

    use super::*;
    fn toks(lang: Lang, s: &str, st: State) -> (Vec<(String, Tok)>, State) {
        let mut v = vec![];
        let end = highlight_line(lang, s, st, &mut v);
        (v.into_iter().map(|(a, b, t)| (s[a..b].to_string(), t)).collect(), end)
    }
    /// Purpose: JavaScript's regular expressions are told from its divisions.
    /// Input: both, the first line of a Node script, TypeScript's `x!`.
    /// Expected: only an expression is a string, and what follows is code.
    #[test]
    fn a_slash_in_javascript_divides_or_opens_an_expression() {
        let strings = |s: &str| -> Vec<String> { toks(Lang::TypeScript, s, ST_NONE).0.into_iter().filter(|t| t.1 == Tok::String).map(|t| t.0).collect() };
        for (line, expected) in [
            (r#"f(/["]/, a)"#, vec![r#"/["]/"#]),
            ("return !/a/.test(x)", vec!["/a/"]),
            ("return!/a/.test(x)", vec!["/a/"]),
            ("if (!/a/.test(x)) y()", vec!["/a/"]),
            ("return /a/", vec!["/a/"]),
            ("#!/usr/bin/env node", vec![]),
            ("wide! / narrow! - 2 / 3", vec![]),
            ("f(a)! / b[0]! / c", vec![]),
            ("noreturn / 2 / 3", vec![]),
            ("a / b / c; x /= 2 / y", vec![]),
        ] {
            assert_eq!(strings(line), expected, "{line}");
        }
        // The template's opening quote was taken into the "expression".
        assert_eq!(toks(Lang::TypeScript, "ok(wide! / narrow! < 2, `${wide} / ${narrow}`);", ST_NONE).1, ST_NONE);
    }
    #[test]
    fn java_basics() {
        let (t, end) = toks(Lang::Java, r#"@Service public class A { String s = "x\"y"; /* c"#, ST_NONE);
        assert_eq!(end, ST_BLOCK);
        assert!(t.contains(&("@Service".into(), Tok::Annotation)));
        assert!(t.contains(&("public".into(), Tok::Keyword)));
        assert!(t.contains(&("String".into(), Tok::Type)));
        assert!(t.contains(&(r#""x\"y""#.into(), Tok::String)));
        let (t, end) = toks(Lang::Java, "still */ int x = 42;", ST_BLOCK);
        assert_eq!(end, ST_NONE);
        assert_eq!(t[0], ("still */".into(), Tok::Comment));
        assert!(t.contains(&("42".into(), Tok::Number)));
    }
    #[test]
    fn spans_cover_line() {
        for (lang, s) in [
            (Lang::Xml, r#"<bean id="x" class="a.B"/> text <!-- c -->"#),
            (Lang::Xml, "<row><NAME>Ánh Đơn hàng</NAME><!-- ghi chú --><x a=ộ/></row>"),
            (Lang::Log, "2024-01-02 10:00:00,123 ERROR [main] boom"),
            (Lang::Yaml, "  server: 8080"),
            (Lang::Sql, "SELECT * FROM t -- c"),
        ] {
            let mut v = vec![];
            highlight_line(lang, s, ST_NONE, &mut v);
            let total: usize = v.iter().map(|(a, b, _)| b - a).sum();
            assert_eq!(total, s.len(), "{lang:?}: {v:?}");
        }
    }

    #[test]
    fn csharp_basics() {
        // C#: methods are not types, attributes and interpolated strings are recognised.
        let (t, _) = toks(Lang::CSharp, r#"    [HttpGet] public Quote Price(int id) => new Quote($"id {id}", Math.Round(x));"#, ST_NONE);
        let kind = |w: &str| t.iter().find(|(s, _)| s == w).map(|(_, k)| *k);
        assert_eq!(kind("[HttpGet"), Some(Tok::Annotation));
        assert_eq!(kind("public"), Some(Tok::Keyword));
        assert_eq!(kind("Quote"), Some(Tok::Type));
        assert_eq!(kind("Price"), None, "a method declaration is not a type");
        assert_eq!(kind("Round"), None);
        assert_eq!(kind("Math"), Some(Tok::Type));
        assert_eq!(kind("$\"id {id}\""), Some(Tok::String));
        assert_eq!(Lang::from_path(std::path::Path::new("Pricing.cs")), Lang::CSharp);
    }

    #[test]
    fn http_files() {
        let kind = |line: &str, w: &str| {
            let (t, _) = toks(Lang::Http, line, ST_NONE);
            t.iter().find(|(s, _)| s == w).map(|(_, k)| *k)
        };
        assert_eq!(kind("POST {{host}}/api/orders", "POST"), Some(Tok::Keyword));
        assert_eq!(kind("POST {{host}}/api/orders", "{{host}}"), Some(Tok::Annotation));
        assert_eq!(kind("# @assert status == 200", "@assert"), Some(Tok::Annotation));
        assert_eq!(kind("Content-Type: application/json", "Content-Type"), Some(Tok::Key));
        assert_eq!(kind("### Place an order", "### Place an order"), Some(Tok::Comment));
        assert_eq!(kind(r#"{"customerId": 7}"#, r#""customerId""#), Some(Tok::String));
        assert_eq!(Lang::from_path(std::path::Path::new("requests.http")), Lang::Http);
    }

    /// The token of `word` in `line` (first occurrence).
    /// The kind of `word` in `line`, starting in `state`.
    fn kind_in(lang: Lang, line: &str, state: State, word: &str) -> Option<Tok> {
        toks(lang, line, state).0.into_iter().find(|(s, _)| s == word).map(|(_, k)| k)
    }

    fn kind(lang: Lang, line: &str, word: &str) -> Option<Tok> {
        toks(lang, line, ST_NONE).0.into_iter().find(|(s, _)| s == word).map(|(_, k)| k)
    }

    #[test]
    fn every_language_uses_the_same_token_kinds() {
        // keyword, type, string, number, comment: the same colours everywhere.
        for (lang, line, kw, ty, st, num, com) in [
            (Lang::Rust, r#"pub fn total(o: &Order) -> u64 { let s = "x"; 42 } // c"#, "fn", "Order", "\"x\"", "42", "// c"),
            (Lang::Go, r#"func Total(o Order) int { s := "x"; return 42 } // c"#, "func", "int", "\"x\"", "42", "// c"),
            (Lang::Swift, r#"func total(o: Order) -> Int { let s = "x"; return 42 } // c"#, "func", "Order", "\"x\"", "42", "// c"),
            (Lang::Kernway, r#"public u64 total(Order o) { var s = "x"; return 42 } // c"#, "public", "Order", "\"x\"", "42", "// c"),
            (Lang::C, r#"static int total(Order *o) { char *s = "x"; return 42; } // c"#, "static", "Order", "\"x\"", "42", "// c"),
            (Lang::JavaScript, r#"export function total(o = new Order()) { const s = 'x'; return 42 } // c"#, "function", "Order", "'x'", "42", "// c"),
            (Lang::TypeScript, r#"export function total(o: Order): number { const s = "x"; return 42 } // c"#, "function", "number", "\"x\"", "42", "// c"),
            (Lang::Python, r#"def total(o: Order) -> int: s = 'x'; return 42  # c"#, "def", "Order", "'x'", "42", "# c"),
        ] {
            let (t, _) = toks(lang, line, ST_NONE);
            let k = |w: &str| t.iter().find(|(s, _)| s == w).map(|(_, k)| *k);
            assert_eq!(k(kw), Some(Tok::Keyword), "{lang:?} keyword {kw}: {t:?}");
            assert_eq!(k(ty), Some(Tok::Type), "{lang:?} type {ty}: {t:?}");
            assert_eq!(k(st), Some(Tok::String), "{lang:?} string {st}");
            assert_eq!(k(num), Some(Tok::Number), "{lang:?} number {num}");
            assert_eq!(k(com), Some(Tok::Comment), "{lang:?} comment {com}");
            let total: usize = t.iter().map(|(s, _)| s.len()).sum();
            assert_eq!(total, line.len(), "{lang:?}: spans cover the line");
        }
    }

    #[test]
    fn language_specifics() {
        // Rust: attributes, macros, lifetimes vs chars, raw strings.
        assert_eq!(kind(Lang::Rust, "#[derive(Debug, Clone)]", "#[derive(Debug, Clone)]"), Some(Tok::Annotation));
        assert_eq!(kind(Lang::Rust, r#"println!("{}", x);"#, "println!"), Some(Tok::Annotation));
        assert_eq!(kind(Lang::Rust, "fn f<'a>(s: &'a str) -> char { 'x' }", "'a"), Some(Tok::Annotation));
        assert_eq!(kind(Lang::Rust, "fn f<'a>(s: &'a str) -> char { 'x' }", "'x'"), Some(Tok::String));
        assert_eq!(kind(Lang::Rust, r##"let p = r#"a "quoted" b"#;"##, r##"r#"a "quoted" b"#"##), Some(Tok::String));
        assert_eq!(kind(Lang::Rust, "x != y", "x"), None, "not a macro");
        // Go: exported names are not types; raw strings span lines.
        assert_eq!(kind(Lang::Go, "fmt.Println(x)", "Println"), None);
        assert_eq!(toks(Lang::Go, "s := `first", ST_NONE).1, ST_BACKTICK);
        assert_eq!(toks(Lang::Go, r"C:\path` + x", ST_BACKTICK).0[0], ("C:\\path`".into(), Tok::String), "no escapes in raw strings");
        // Swift: attributes, multi-line strings, #directives are not comments.
        assert_eq!(kind(Lang::Swift, "@MainActor final class Shop {}", "@MainActor"), Some(Tok::Annotation));
        assert_eq!(toks(Lang::Swift, "let s = \"\"\"", ST_NONE).1, ST_TRIPLE_DQ);
        assert_eq!(toks(Lang::Swift, "  end\"\"\" + x", ST_TRIPLE_DQ).1, ST_NONE);
        // C: preprocessor and header names.
        assert_eq!(kind(Lang::C, "#include <stdio.h>", "#include"), Some(Tok::Annotation));
        assert_eq!(kind(Lang::C, "#include <stdio.h>", "<stdio.h>"), Some(Tok::String));
        // JS/TS: template literals span lines, decorators, members are not keywords.
        assert_eq!(toks(Lang::JavaScript, "const q = `select", ST_NONE).1, ST_BACKTICK);
        assert_eq!(toks(Lang::TypeScript, "  from t` ;", ST_BACKTICK).1, ST_NONE);
        assert_eq!(kind(Lang::TypeScript, "@Injectable() class A {}", "@Injectable"), Some(Tok::Annotation));
        assert_eq!(kind(Lang::TypeScript, "if (o.type === 1) {}", "type"), None);
        // Python: decorators, f-strings, docstrings across lines, # comments.
        assert_eq!(kind(Lang::Python, "@dataclass", "@dataclass"), Some(Tok::Annotation));
        assert_eq!(kind(Lang::Python, r#"print(f"total {t}")"#, r#"f"total {t}""#), Some(Tok::String));
        assert_eq!(toks(Lang::Python, "    \"\"\"Prices a line.", ST_NONE).1, ST_TRIPLE_DQ);
        assert_eq!(toks(Lang::Python, "    and more.\"\"\"", ST_TRIPLE_DQ).1, ST_NONE);
        assert_eq!(kind(Lang::Python, "x = 'a#b'  # real", "# real"), Some(Tok::Comment));
        // JSON: keys vs values.
        assert_eq!(kind(Lang::Json, r#"{"name": "kernway", "n": 1, "ok": true}"#, r#""name""#), Some(Tok::Key));
        assert_eq!(kind(Lang::Json, r#"{"name": "kernway", "n": 1, "ok": true}"#, r#""kernway""#), Some(Tok::String));
        assert_eq!(kind(Lang::Json, r#"{"name": "kernway", "n": 1, "ok": true}"#, "true"), Some(Tok::Keyword));
        // Markdown, TOML, shell, Dockerfile.
        assert_eq!(kind(Lang::Markdown, "## Code coverage", "## Code coverage"), Some(Tok::Keyword));
        assert_eq!(kind(Lang::Markdown, "Run `cargo test` now", "`cargo test`"), Some(Tok::String));
        assert_eq!(toks(Lang::Markdown, "```rust", ST_NONE).1, ST_FENCE);
        assert_eq!(toks(Lang::Markdown, "fn main() {}", ST_FENCE).0[0].1, Tok::String);
        assert_eq!(kind(Lang::Toml, "[dependencies]", "[dependencies]"), Some(Tok::Tag));
        assert_eq!(kind(Lang::Toml, r#"serde = "1.0""#, r#""1.0""#), Some(Tok::String));
        assert_eq!(kind(Lang::Shell, r#"if [ -n "$HOME" ]; then echo ${USER}; fi"#, "${USER}"), Some(Tok::Annotation));
        assert_eq!(kind(Lang::Shell, r#"if [ -n "$HOME" ]; then echo ${USER}; fi"#, "then"), Some(Tok::Keyword));
        assert_eq!(kind(Lang::Dockerfile, "FROM rust:1.90 AS build", "FROM"), Some(Tok::Keyword));
    }

    #[test]
    fn style_sheets_read_like_every_other_language() {
        use Tok::*;
        let k = |l: &str, w: &str| kind(Lang::Css, l, w);
        // Selectors
        assert_eq!(k("nav > a.active:hover, #main::before {", "nav"), Some(Tag));
        assert_eq!(k("nav > a.active:hover, #main::before {", ".active"), Some(Attr));
        assert_eq!(k("nav > a.active:hover, #main::before {", ":hover"), Some(Keyword));
        assert_eq!(k("nav > a.active:hover, #main::before {", "#main"), Some(Attr));
        assert_eq!(k("nav > a.active:hover, #main::before {", "::before"), Some(Keyword));
        assert_eq!(k("ul li,", "li"), Some(Tag), "a selector continued on the next line");
        // Declarations
        assert_eq!(k("  color: #fff !important;", "color"), Some(Key));
        assert_eq!(k("  color: #fff !important;", "#fff"), Some(Number));
        assert_eq!(k("  color: #fff !important;", "!important"), Some(Keyword));
        assert_eq!(k("  margin: -0.5em 12px 100% 0;", "-0.5em"), Some(Number));
        assert_eq!(k("  margin: -0.5em 12px 100% 0;", "100%"), Some(Number));
        assert_eq!(k("  background: url(\"a.png\") no-repeat;", "url"), Some(Type));
        assert_eq!(k("  background: url(\"a.png\") no-repeat;", "\"a.png\""), Some(String));
        assert_eq!(k("  width: calc(100% - var(--gap));", "--gap"), Some(Annotation));
        assert_eq!(k("  --gap: 8px;", "--gap"), Some(Annotation));
        assert_eq!(k("a { color: red; } /* note */", "a"), Some(Tag));
        assert_eq!(k("a { color: red; } /* note */", "color"), Some(Key));
        assert_eq!(k("a { color: red; } /* note */", "/* note */"), Some(Comment));
        assert_eq!(k("@media (min-width: 600px) and (orientation: landscape) {", "@media"), Some(Keyword));
        assert_eq!(k("@media (min-width: 600px) and (orientation: landscape) {", "600px"), Some(Number));
        assert_eq!(k("@media (min-width: 600px) and (orientation: landscape) {", "and"), Some(Keyword));
        assert_eq!(k("@import url(\"base.css\");", "@import"), Some(Keyword));
        // CSS: `//` is not a comment (it is in URLs).
        assert_eq!(k("  background: url(http://x/a.png);", "url"), Some(Type));
        assert!(toks(Lang::Css, "  background: url(http://x/a.png);", ST_NONE).0.iter().all(|t| t.1 != Comment));
        // A comment over lines.
        let (_, st) = toks(Lang::Css, "a { /* start", ST_NONE);
        assert_eq!(st, ST_BLOCK);
        assert_eq!(kind_in(Lang::Css, "still a comment */ b {", ST_BLOCK, "still a comment */"), Some(Comment));
        assert_eq!(kind_in(Lang::Css, "still a comment */ b {", ST_BLOCK, "b"), Some(Tag));
        // SCSS / Less
        let s = |l: &str, w: &str| kind(Lang::Scss, l, w);
        assert_eq!(s("$gap: 8px; // spacing", "$gap"), Some(Annotation));
        assert_eq!(s("$gap: 8px; // spacing", "8px"), Some(Number));
        assert_eq!(s("$gap: 8px; // spacing", "// spacing"), Some(Comment));
        assert_eq!(s("  &:hover { color: darken($c, 10%); }", "&"), Some(Keyword));
        assert_eq!(s("  &:hover { color: darken($c, 10%); }", "darken"), Some(Type));
        assert_eq!(s("  &:hover { color: darken($c, 10%); }", "$c"), Some(Annotation));
        assert_eq!(s("  @include button($size: 2px);", "@include"), Some(Keyword));
        assert_eq!(s("@mixin button($size) {", "@mixin"), Some(Keyword));
        assert_eq!(s("%card { padding: $gap; }", "%card"), Some(Keyword));
        assert_eq!(s("  @extend %card;", "@extend"), Some(Keyword));
        assert_eq!(s("@w: 10px;", "@w"), Some(Annotation), "a Less variable");
        assert_eq!(s("  .title { font: 12px/1.5 $font; }", ".title"), Some(Attr));
        assert_eq!(s("  .title { font: 12px/1.5 $font; }", "font"), Some(Key));
        assert_eq!(Lang::from_path(std::path::Path::new("a.scss")), Lang::Scss);
        assert_eq!(Lang::from_path(std::path::Path::new("a.less")), Lang::Scss);
        assert_eq!(Lang::from_path(std::path::Path::new("a.css")), Lang::Css);
    }

    #[test]
    fn assembly_reads_like_every_other_language() {
        use Tok::*;
        // ARM64, Apple / GNU as
        let k = |l: &str, w: &str| kind(Lang::Asm, l, w);
        assert_eq!(k(".globl _main ; entry", ".globl"), Some(Annotation));
        assert_eq!(k(".globl _main ; entry", "; entry"), Some(Comment));
        assert_eq!(k("_main:", "_main:"), Some(Key), "label");
        assert_eq!(k("    stp x29, x30, [sp, #-16]!", "stp"), Some(Keyword));
        assert_eq!(k("    stp x29, x30, [sp, #-16]!", "x29"), Some(Type));
        assert_eq!(k("    stp x29, x30, [sp, #-16]!", "sp"), Some(Type));
        assert_eq!(k("    stp x29, x30, [sp, #-16]!", "#-16"), Some(Number));
        assert_eq!(k("    adrp x0, msg@PAGE", "@PAGE"), Some(Annotation));
        assert_eq!(k("    adrp x0, msg@PAGE", "msg"), Some(Text));
        assert_eq!(k("    b.eq 1f", "b.eq"), Some(Keyword));
        assert_eq!(k("1:  ret", "1:"), Some(Key));
        assert_eq!(k("1:  ret", "ret"), Some(Keyword));
        assert_eq!(k("    add v0.4s, v1.4s, v2.4s // simd", "v0.4s"), Some(Type));
        assert_eq!(k("    add v0.4s, v1.4s, v2.4s // simd", "// simd"), Some(Comment));
        // x86-64, NASM (Intel syntax)
        assert_eq!(k("section .data", "section"), Some(Annotation));
        assert_eq!(k("msg db \"Hello\", 10", "msg"), Some(Key));
        assert_eq!(k("msg db \"Hello\", 10", "db"), Some(Annotation));
        assert_eq!(k("msg db \"Hello\", 10", "\"Hello\""), Some(String));
        assert_eq!(k("msg db \"Hello\", 10", "10"), Some(Number));
        assert_eq!(k("    MOV RAX, 0x2000004 ; write", "MOV"), Some(Keyword));
        assert_eq!(k("    MOV RAX, 0x2000004 ; write", "RAX"), Some(Type));
        assert_eq!(k("    MOV RAX, 0x2000004 ; write", "0x2000004"), Some(Number));
        assert_eq!(k("    mov eax, dword [rbp-8]", "dword"), Some(Annotation));
        assert_eq!(k("%define SYS_WRITE 4", "%define"), Some(Annotation));
        // x86-64, GNU as (AT&T syntax)
        assert_eq!(k("    movq $1, %rax  # exit", "%rax"), Some(Type));
        assert_eq!(k("    movq $1, %rax  # exit", "$1"), Some(Number));
        assert_eq!(k("    movq $1, %rax  # exit", "# exit"), Some(Comment));
        assert_eq!(k("# full-line comment", "# full-line comment"), Some(Comment));
        // .S files: the C preprocessor; block comments span lines
        assert_eq!(k("#include <sys/syscall.h>", "#include <sys/syscall.h>"), Some(Annotation));
        assert_eq!(toks(Lang::Asm, "/* start", ST_NONE).1, ST_BLOCK);
        assert_eq!(toks(Lang::Asm, "end */ ret", ST_BLOCK).0[0], ("end */".into(), Comment));
        // RISC-V
        assert_eq!(k("    addi a0, zero, 1", "a0"), Some(Type));
        assert_eq!(k("    addi a0, zero, 1", "zero"), Some(Type));
        // spans always cover the line
        for l in ["    stp x29, x30, [sp, #-16]!", "msg db \"Hello\", 10 ; x", "    movq $1, %rax  # exit", "lbl: .quad 0 /* c */ x"] {
            let total: usize = toks(Lang::Asm, l, ST_NONE).0.iter().map(|(s, _)| s.len()).sum();
            assert_eq!(total, l.len(), "{l}");
        }
        for f in ["hello.s", "boot.S", "kernel.asm", "lib.nasm"] {
            assert_eq!(Lang::from_path(std::path::Path::new(f)), Lang::Asm, "{f}");
        }
    }

    #[test]
    fn languages_by_file_name() {
        for (f, l) in [
            ("main.rs", Lang::Rust), ("main.kwl", Lang::Kernway), ("std/io.kwli", Lang::Kernway), ("main.go", Lang::Go), ("Shop.swift", Lang::Swift), ("a.cpp", Lang::C), ("a.h", Lang::C),
            ("app.mjs", Lang::JavaScript), ("App.tsx", Lang::TypeScript), ("shop.py", Lang::Python), ("package.json", Lang::Json),
            ("Cargo.toml", Lang::Toml), ("README.md", Lang::Markdown), ("build.sh", Lang::Shell), ("Dockerfile", Lang::Dockerfile),
            ("api.Dockerfile", Lang::Dockerfile), (".zshrc", Lang::Shell),
        ] {
            assert_eq!(Lang::from_path(std::path::Path::new(f)), l, "{f}");
        }
    }
}
