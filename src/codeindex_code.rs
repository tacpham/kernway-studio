//! The code of a file without its comments and strings, for the index's
//! uses ([`super::Index::explore`]'s `used_by`): a common word (`carried`,
//! `render`) stands in many comments and strings, and none of them uses the
//! function of that name.
//!
//! Blanked in place, so lines keep their numbers. Not the editor's
//! highlighter: that one reads a line at a time and takes a string as one
//! token, so the code inside one (`${total(x)}`) and what follows a Rust
//! string of several lines would be lost. Where a quote cannot be told (one
//! left open on its line, an apostrophe in a here-document) it is left as
//! code: a user too many is better than a call that is missing.

use crate::editor::{block_comment, line_comment};
use crate::highlight::{Lang, regex_end};
use crate::langs::Style;

/// Code inside a string is looked for this far from where it opens: an
/// opener that is only text does not send the scan through the whole file.
const HOLE: usize = 16 * 1024;
/// A JavaScript regular expression is no longer than this.
const REGEX: usize = 1024;
/// Strings in code in strings…: this deep, then they are only text.
const DEPTH: usize = 4;

/// Where a string can hold code.
#[derive(Clone, Copy, PartialEq)]
enum Holes {
    None,
    /// The language's own: `${…}`, `$(…)`, `$name`, `#{…}`, `\(…)`.
    Own,
    /// `{…}`, with `{{` a brace: Python's f"…", C#'s $"…".
    Braces,
}

/// `text` with everything in comments and strings replaced by spaces.
/// `table`: the file's style when the index reads it with its language table.
pub fn code_only(text: &str, lang: Lang, table: Option<&'static Style>) -> String {
    let (line, block) = match table {
        Some(st) => (st.line.to_vec(), st.block),
        None => (line_comment(lang).into_iter().collect(), block_comment(lang)),
    };
    let mut s = Scan { text, b: text.as_bytes(), name: table.map_or(lang.name(), |st| st.name), line, block, blank: vec![], steps: text.len() * 8 };
    s.code(0, text.len(), None, false, 0);
    let mut out = text.as_bytes().to_vec();
    for (from, to) in s.blank {
        out[from..to].iter_mut().filter(|c| **c != b'\n').for_each(|c| *c = b' ');
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

struct Scan<'a> {
    text: &'a str,
    b: &'a [u8],
    /// The language ([`Lang::name`] or [`Style::name`]).
    name: &'static str,
    line: Vec<&'static str>,
    block: Option<(&'static str, &'static str)>,
    /// What is no code: byte ranges.
    blank: Vec<(usize, usize)>,
    /// Steps left for code in strings, which is read again when it turns out
    /// to be text: a file made of openers takes no longer than another.
    steps: usize,
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

impl Scan<'_> {
    /// Scan code from `i`: to `end`, or to the `close` bracket of code inside
    /// a string (`one_line`: that string's line) — None when it is not there.
    fn code(&mut self, mut i: usize, end: usize, close: Option<(u8, u8)>, one_line: bool, depth: usize) -> Option<usize> {
        let mut open = 0;
        while i < end {
            let c = self.b[i];
            if let Some((o, cl)) = close {
                self.steps = self.steps.checked_sub(1)?;
                if c == cl && open == 0 {
                    return Some(i);
                }
                if c == b'\n' && one_line {
                    return None;
                }
                open = if c == o { open + 1 } else if c == cl { open - 1 } else { open };
            }
            if let Some(e) = self.comment(i, end, close.is_some()) {
                self.blank.push((i, e));
                i = e;
            } else if c == b'\\' {
                // `\"` outside a string: a shell's escape, Lisp's `#\"`.
                i += 2;
            } else if c == b'/' && matches!(self.name, "JavaScript" | "TypeScript" | "Vue / Svelte") {
                // A quote in a regular expression opens no string.
                let e = regex_end(self.text, i, end.min(i + REGEX));
                self.blank.extend(e.map(|e| (i, e)));
                i = e.unwrap_or(i + 1);
            } else if matches!(c, b'"' | b'\'' | b'`') {
                i = self.quote(i, end, depth);
            } else {
                i += 1;
            }
        }
        close.is_none().then_some(end)
    }

    /// The end of the comment that starts at `i`, if one does.
    fn comment(&self, i: usize, end: usize, in_string: bool) -> Option<usize> {
        let rest = &self.b[i..end];
        let first_on_line = || self.b[..i].iter().rev().take_while(|c| **c != b'\n').all(u8::is_ascii_whitespace);
        // The block first: Lua's `--[[` starts like its line comment.
        if let Some((open, close)) = self.block
            && rest.starts_with(open.as_bytes())
            // Ruby's `=begin`, Perl's `=pod`: at the start of a line only.
            && (!open.starts_with('=') || i == 0 || self.b[i - 1] == b'\n')
        {
            let nests = matches!(self.name, "Rust" | "Swift" | "Kotlin" | "Scala" | "Dart" | "Haskell" | "Elm" | "PureScript" | "OCaml" | "F#" | "Julia" | "Nim");
            let (mut j, mut depth) = (open.len(), 1);
            while j < rest.len() {
                if rest[j..].starts_with(close.as_bytes()) {
                    j += close.len();
                    depth -= 1;
                    if depth == 0 {
                        return Some(i + j);
                    }
                } else if nests && rest[j..].starts_with(open.as_bytes()) {
                    j += open.len();
                    depth += 1;
                } else {
                    j += 1;
                }
            }
            return Some(end);
        }
        // Not in a string's code: `f"{n:#x}"`, `"${path#/}"`.
        if in_string {
            return None;
        }
        let m = self.line.iter().find(|m| rest.starts_with(m.as_bytes()))?;
        let before = i.checked_sub(1).map(|p| self.b[p]);
        let starts = match *m {
            // `$#`, `${x#y}` are no comments; PHP's `#[…]` is an attribute.
            "#" if self.name == "PHP" => rest.get(1) != Some(&b'['),
            "#" if matches!(self.name, "Shell" | "fish" | "Perl" | "PowerShell" | "Tcl" | "Make") => before.is_none_or(|c| c.is_ascii_whitespace() || c == b';'),
            // Batch and Basic: a word, or `::` that is no `a::b`.
            "REM" | "rem" => rest.get(3).is_none_or(u8::is_ascii_whitespace) && first_on_line(),
            "::" => first_on_line(),
            _ => true,
        };
        starts.then(|| rest.iter().position(|c| *c == b'\n').map_or(end, |n| i + n))
    }

    /// Blank the string whose quote is at `i`; where scanning goes on.
    fn quote(&mut self, i: usize, end: usize, depth: usize) -> usize {
        let (b, q, name) = (self.b, self.b[i], self.name);
        let triple = b[i..end].starts_with(&[q, q, q])
            && match q {
                b'"' => matches!(name, "Python" | "Swift" | "Kotlin" | "Java" | "C#" | "Scala" | "Groovy" | "Dart" | "Elixir" | "Julia" | "Nim" | "GDScript" | "GraphQL" | "F#"),
                b'\'' => matches!(name, "Python" | "Groovy" | "Dart"),
                _ => false,
            };
        // What stands right before the quote: `r#`, `f`, `$@`.
        let hashes = b[..i].iter().rev().take_while(|c| **c == b'#').count();
        let at = i - hashes;
        let prefix = &b[at - b[..at].iter().rev().take(3).take_while(|c| is_word(**c) || matches!(**c, b'$' | b'@')).count()..at];
        let has = |c: u8| prefix.len() < 3 && prefix.contains(&c);
        let own = matches!(name, "Kotlin" | "Groovy" | "Dart" | "Shell" | "PHP" | "Scala" | "PowerShell" | "Terraform / HCL" | "Nix" | "Haxe" | "V" | "Julia" | "Perl" | "Ruby" | "Elixir" | "Crystal" | "Swift" | "Rust");
        let holes = match (name, q) {
            ("Python", _) if has(b'f') || has(b'F') => Holes::Braces,
            ("C#", b'"') if has(b'$') => Holes::Braces,
            ("JavaScript" | "TypeScript" | "Vue / Svelte", b'`') => Holes::Own,
            ("Dart" | "Haxe" | "V", b'\'') => Holes::Own,
            (_, b'"') if own => Holes::Own,
            _ => Holes::None,
        };
        // (its closing, has `\` escapes, stays on one line)
        let (close, escapes, one_line) = match q {
            _ if triple => (vec![q; 3], !matches!(name, "Kotlin" | "Scala"), false),
            b'"' if name == "Rust" => {
                let raw = has(b'r');
                let mut close = vec![q];
                close.extend(std::iter::repeat_n(b'#', if raw { hashes } else { 0 }));
                (close, !raw, false)
            }
            b'"' if name == "Swift" && hashes > 0 => ([&[q][..], &vec![b'#'; hashes]].concat(), false, true),
            b'"' if name == "C#" && has(b'@') => (vec![q], false, false),
            // C++: R"name( … )name"
            b'"' if name == "C / C++" && has(b'R') => match b[i + 1..end].iter().take(17).position(|c| *c == b'(') {
                Some(n) => ([b")", &b[i + 1..i + 1 + n], b"\""].concat(), false, false),
                None => (vec![q], true, true),
            },
            // In SQL a name; elsewhere a string.
            b'"' if name == "SQL" => return i + 1,
            b'`' if matches!(name, "JavaScript" | "TypeScript" | "Vue / Svelte") => (vec![q], true, false),
            b'`' if name == "Go" => (vec![q], false, false),
            // Elsewhere a name (Kotlin, MySQL) or a command (Shell).
            b'`' => return i + 1,
            b'\'' if !matches!(name, "JavaScript" | "TypeScript" | "Vue / Svelte" | "Python" | "Shell" | "SQL" | "PHP" | "Ruby" | "Perl" | "Dart" | "Lua" | "Groovy" | "R" | "PowerShell" | "fish" | "Elixir" | "GDScript" | "Pascal" | "Fortran" | "COBOL" | "Solidity" | "Thrift" | "Haxe" | "V") => {
                // A character ('"' opens no string), else a lifetime, a name's prime…
                let n = match b.get(i + 1) {
                    Some(b'\\') => b[i + 1..end].iter().take(12).skip(2).position(|c| *c == b'\'').map(|n| n + 2),
                    Some(_) => self.text[i + 1..].chars().next().map(char::len_utf8).filter(|n| b.get(i + 1 + n) == Some(&b'\'')),
                    None => None,
                };
                return n.map_or(i + 1, |n| i + n + 2);
            }
            _ => (vec![q], !matches!(name, "SQL" | "PowerShell" | "Batch" | "Visual Basic" | "Pascal" | "Fortran" | "Ada" | "COBOL") && !(q == b'\'' && name == "Shell"), true),
        };
        let mark = self.blank.len();
        let from = i + if triple { 3 } else { 1 };
        self.string(from, end, &close, escapes, one_line, if depth < DEPTH { holes } else { Holes::None }, depth).unwrap_or_else(|| {
            self.blank.truncate(mark);
            i + 1
        })
    }

    /// Blank a string's text from `from` to its `close`, the code in it kept;
    /// None: not closed on its line.
    #[allow(clippy::too_many_arguments)]
    fn string(&mut self, from: usize, end: usize, close: &[u8], escapes: bool, one_line: bool, mut holes: Holes, depth: usize) -> Option<usize> {
        let (mut text, mut j) = (from, from);
        while j < end {
            if depth > 0 {
                self.steps = self.steps.checked_sub(1)?;
            }
            let rest = &self.b[j..end];
            if rest.starts_with(close) {
                self.blank.push((text, j));
                return Some(j + close.len());
            }
            if rest[0] == b'\n' && one_line {
                return None;
            }
            if let Some((skip, bracket)) = self.hole(rest, holes) {
                let mark = self.blank.len();
                self.blank.push((text, j));
                let e = match bracket {
                    Some(br) => self.code(j + skip, end.min(j + HOLE), Some(br), one_line, depth + 1).map(|e| e + 1),
                    // A name: `$total`.
                    None => Some(j + skip + rest[skip..].iter().take_while(|c| is_word(**c)).count()),
                };
                match e {
                    Some(e) => (text, j) = (e, e),
                    None => {
                        // Only text after all, and so is what looks like it.
                        self.blank.truncate(mark);
                        holes = Holes::None;
                    }
                }
                continue;
            }
            let pair = escapes && rest[0] == b'\\' || (holes == Holes::Braces || self.name == "Rust") && rest.starts_with(b"{{");
            j += if pair { 2 } else { 1 };
        }
        if one_line {
            return None;
        }
        self.blank.push((text, end));
        Some(end)
    }

    /// Does code start here in a string: how long its opener is, and its
    /// brackets (None: a name follows).
    fn hole(&self, rest: &[u8], holes: Holes) -> Option<(usize, Option<(u8, u8)>)> {
        let (c, next) = (rest[0], *rest.get(1)?);
        let braces = Some((b'{', b'}'));
        let parens = Some((b'(', b')'));
        match (holes, self.name) {
            (Holes::None, _) => None,
            (Holes::Braces, _) => (c == b'{' && next != b'{').then_some((1, braces)),
            (_, "Ruby" | "Elixir" | "Crystal") => (c == b'#' && next == b'{').then_some((2, braces)),
            (_, "Swift") => (c == b'\\' && next == b'(').then_some((2, parens)),
            // `{name}` / `{name:?}` of format!: a name, no more.
            (_, "Rust") => {
                let n = rest[1..].iter().take_while(|c| is_word(**c)).count();
                (c == b'{' && n > 0 && matches!(rest.get(1 + n), Some(b'}' | b':'))).then_some((1, None))
            }
            (_, "PHP") if c == b'{' && next == b'$' => Some((1, braces)),
            (_, name) if c == b'$' => match next {
                b'{' => Some((2, braces)),
                b'(' if matches!(name, "Shell" | "PowerShell" | "Julia") => Some((2, parens)),
                _ if is_word(next) && !matches!(name, "JavaScript" | "TypeScript" | "Vue / Svelte" | "Nix" | "Terraform / HCL") => Some((1, None)),
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words left of `text`, a file named `file`.
    fn left(file: &str, text: &str) -> String {
        let p = std::path::Path::new(file);
        let lang = Lang::from_path(p);
        let table = if super::super::has_symbols(lang) || lang == Lang::Kernway { None } else { super::super::table_style(p) };
        let out = code_only(text, lang, table);
        assert_eq!((out.len(), out.lines().count()), (text.len(), text.lines().count()), "the same places: {text}");
        super::super::names(&out).collect::<Vec<_>>().join(" ")
    }

    /// Purpose: what looks like a comment or a string and is none (or the
    /// other way round) does not hide code after it. Input: one such line per
    /// language. Expected: the names in code (3 letters or more), no others.
    #[test]
    fn only_code_is_left() {
        for (file, text, code) in [
            ("a.rs", "let q = b'\"'; one(); // two\n", "let one"),
            ("a.rs", "fn one<'a>(x: &'a str, y: &'a str) {} \"two\"", "one str str"),
            ("a.rs", "r\"two\\\"; one(\"two\\\"two\"); br##\"two\"# two\"##; one()", "one one"),
            ("a.rs", "format!(\"two {one} {{two}} {one:?} {}\", three)", "format one one three"),
            ("a.rs", "/* two /* two */ two */ one()", "one"),
            ("a.rs", "let ngày = \"hai — ngày\"; one()", "let ngày one"),
            ("a.go", "one(`two \\`, one) /* two", "one one"),
            ("a.c", "one('\"', \"two\", '\\''); x = 1'000'000; two(); R\"x(\"three)\" )x\"; one()", "one two one"),
            ("a.cs", "one($\"two {one(\"two\")} {{two}}\", @\"two\\\", one, $@\"\\{one}\")", "one one one one"),
            ("a.kt", "one(\"two ${one(\"two\")} $one two\") // two", "one one one"),
            ("a.swift", "one(\"two \\(one(\"two\")) two\", #\"two \"two\" \"#)", "one one"),
            ("a.py", "one(f'two {x[\"two\"]:#x} two', rf\"{one}\", \"{two}\") # two", "one one"),
            ("a.js", "one(/['\"]/, a / b, `two ${`two ${one}`} two`); one // two", "one one one"),
            ("a.sh", "one ${x#two} $# \"two $(one \"two\") $one ${one}\" 'two\\' one # two", "one two one one one one"),
            ("a.sh", "cat <<X\ndon't one\nX\none", "cat don one one"),
            ("a.sql", "select \"one\", 'it''s two' from one -- two", "select one from one"),
            ("a.php", "#[One]\none(\"two {$x->one()} $one two\"); # two", "One one one one"),
            ("a.ex", "one(\"two #{one(1)}\") # two", "one one"),
            ("a.hs", "one' = foo' 'x' {- two {- two -} two -} one -- two", "one foo one"),
            ("a.bat", "REM two\n:: two\ncall one\n", "call one"),
            ("a.kwl", "one(\"two ${two}\") // two", "one"),
            // Left open: text as far as can be told, the code after it kept.
            ("a.kt", "one(\"two ${two\", one)", "one one"),
            ("a.js", "it's one\none()", "one one"),
        ] {
            assert_eq!(left(file, text), code, "{file}: {text}");
        }
    }

    /// Purpose: a strange file does not hang the index. Input: 400 KB of
    /// openers that never close, on one line. Expected: read in a few seconds.
    #[test]
    fn openers_that_never_close_are_read_in_time() {
        for (file, unit) in [("a.kt", "\"${"), ("a.js", "`${"), ("a.sh", "\"$("), ("a.rs", "/* \""), ("a.js", "=/["), ("a.rb", "'\"#{")] {
            let t = std::time::Instant::now();
            left(file, &unit.repeat(400 * 1024 / unit.len()));
            assert!(t.elapsed().as_secs() < 5, "{file} {unit}: {:?}", t.elapsed());
        }
    }
}
