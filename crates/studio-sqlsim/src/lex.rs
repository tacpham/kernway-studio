//! Tokenizer for SQL, Oracle PL/SQL and MySQL stored-program source.
//!
//! One pass, no allocation per character: tokens are byte ranges into the
//! source plus their line, so the parser can slice the original text back out
//! (SQL statements are kept verbatim and sent to the database as written).
//!
//! Handles what trips naive splitters: `'it''s'` strings, Oracle `q'[ … ]'`
//! quoting, `N'…'`, `"Quoted Ids"`, MySQL `` `ids` `` and `\'` escapes,
//! `--` / `#` / `/* */` comments, and the two-character operators PL/SQL uses
//! (`:=`, `=>`, `..`, `||`, `<>`, `!=`, `<=`, `>=`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tok {
    /// Identifier or keyword (case-insensitive; compare with [`Token::is`]).
    Word,
    /// `"Quoted"` or `` `quoted` `` identifier.
    QuotedId,
    /// String literal (any quoting form).
    Str,
    Number,
    /// `:name` / `:1` bind placeholder.
    Bind,
    /// Operator or punctuation.
    Op,
}

#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub kind: Tok,
    pub start: usize,
    pub end: usize,
    /// 1-based line of the first character.
    pub line: u32,
}

impl Token {
    pub fn text<'a>(&self, src: &'a str) -> &'a str {
        &src[self.start..self.end]
    }
    /// Keyword / identifier comparison, case-insensitive.
    pub fn is(&self, src: &str, word: &str) -> bool {
        self.kind == Tok::Word && self.text(src).eq_ignore_ascii_case(word)
    }
    pub fn is_op(&self, src: &str, op: &str) -> bool {
        self.kind == Tok::Op && self.text(src) == op
    }
}

/// Which dialect's lexical rules apply (`#` comments and `\` escapes are MySQL).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Dialect {
    #[default]
    Oracle,
    MySql,
    /// Standard SQL lexing; Postgres names fold to lower case.
    Postgres,
    /// Standard SQL lexing; no typed date literals.
    Sqlite,
    /// T-SQL: `N'…'` Unicode literals, no typed date literals.
    SqlServer,
}

pub fn tokenize(src: &str, dialect: Dialect) -> Vec<Token> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1u32;
    let n = b.len();
    let count_lines = |from: usize, to: usize| b[from..to].iter().filter(|c| **c == b'\n').count() as u32;
    while i < n {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // comments
        if (c == b'-' && b.get(i + 1) == Some(&b'-')) || (dialect == Dialect::MySql && c == b'#') {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let s = i;
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            line += count_lines(s, i);
            continue;
        }
        let start = i;
        let tline = line;
        // q'[...]' quoting (Oracle), optionally N/n prefix: nq'...'
        let q_at = if (c == b'q' || c == b'Q') && b.get(i + 1) == Some(&b'\'') {
            Some(i + 1)
        } else if (c == b'n' || c == b'N') && matches!(b.get(i + 1), Some(b'q' | b'Q')) && b.get(i + 2) == Some(&b'\'') {
            Some(i + 2)
        } else {
            None
        };
        if dialect == Dialect::Oracle
            && let Some(qa) = q_at
            && let Some(&open) = b.get(qa + 1)
        {
            let close = match open {
                b'[' => b']',
                b'{' => b'}',
                b'(' => b')',
                b'<' => b'>',
                o => o,
            };
            let mut j = qa + 2;
            while j + 1 < n && !(b[j] == close && b[j + 1] == b'\'') {
                j += 1;
            }
            i = (j + 2).min(n);
            line += count_lines(start, i);
            out.push(Token { kind: Tok::Str, start, end: i, line: tline });
            continue;
        }
        // PostgreSQL dollar quoting: `$$ … $$`, `$fn$ … $fn$` (function bodies).
        if c == b'$' && dialect == Dialect::Postgres {
            let mut j = i + 1;
            while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
            if j < n && b[j] == b'$' && !b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                let tag = &src[i..=j];
                let end = src[j + 1..].find(tag).map(|e| j + 1 + e + tag.len()).unwrap_or(n);
                i = end;
                line += count_lines(start, i);
                out.push(Token { kind: Tok::Str, start, end: i, line: tline });
                continue;
            }
        }
        // N'…' / X'…' / B'…' prefixed strings
        if matches!(c, b'n' | b'N' | b'x' | b'X' | b'b' | b'B') && b.get(i + 1) == Some(&b'\'') {
            i += 1;
        }
        let c = b[i];
        if c == b'\'' {
            i += 1;
            while i < n {
                if dialect == Dialect::MySql && b[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if b[i] == b'\'' {
                    if b.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            i = i.min(n);
            line += count_lines(start, i);
            out.push(Token { kind: Tok::Str, start, end: i, line: tline });
            continue;
        }
        if c == b'"' || (c == b'`' && dialect == Dialect::MySql) {
            let q = c;
            i += 1;
            while i < n && b[i] != q {
                i += 1;
            }
            i = (i + 1).min(n);
            line += count_lines(start, i);
            out.push(Token { kind: if dialect == Dialect::MySql && q == b'"' { Tok::Str } else { Tok::QuotedId }, start, end: i, line: tline });
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit) && !prev_is(&out, src, "..")) {
            i += 1;
            while i < n {
                let d = b[i];
                // `1..10` is a range: stop before `..`
                if d == b'.' && b.get(i + 1) == Some(&b'.') {
                    break;
                }
                if d.is_ascii_alphanumeric() || d == b'.' || ((d == b'+' || d == b'-') && matches!(b[i - 1], b'e' | b'E')) {
                    i += 1;
                } else {
                    break;
                }
            }
            out.push(Token { kind: Tok::Number, start, end: i, line: tline });
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 || (c == b'@' && dialect == Dialect::MySql) {
            i += 1;
            while i < n && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'_' | b'$' | b'#') || b[i] >= 0x80 || (dialect == Dialect::MySql && b[i] == b'@')) {
                i += 1;
            }
            out.push(Token { kind: Tok::Word, start, end: i, line: tline });
            continue;
        }
        if c == b':' && b.get(i + 1).is_some_and(|d| d.is_ascii_alphanumeric() || *d == b'_') && !b.get(i + 1).is_some_and(|d| *d == b'=') {
            i += 1;
            while i < n && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Token { kind: Tok::Bind, start, end: i, line: tline });
            continue;
        }
        let two: &[u8] = if i + 1 < n { &b[i..i + 2] } else { b"" };
        let len = if matches!(two, b":=" | b"=>" | b".." | b"||" | b"&&" | b"<>" | b"!=" | b"<=" | b">=" | b"**" | b"<<" | b">>") {
            2
        } else {
            src[i..].chars().next().map_or(1, char::len_utf8)
        };
        i += len;
        out.push(Token { kind: Tok::Op, start, end: i, line: tline });
    }
    out
}

fn prev_is(out: &[Token], src: &str, op: &str) -> bool {
    out.last().is_some_and(|t| t.is_op(src, op))
}

/// An identifier as the database sees it: unquoted → upper case (Oracle) /
/// as written (MySQL); quoted → the inside.
pub fn ident(src: &str, t: &Token, dialect: Dialect) -> String {
    let s = t.text(src);
    match t.kind {
        Tok::QuotedId => s[1..s.len().saturating_sub(1).max(1)].to_string(),
        _ if dialect == Dialect::Oracle => s.to_ascii_uppercase(),
        _ => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str, d: Dialect) -> Vec<(Tok, String)> {
        tokenize(src, d).iter().map(|t| (t.kind, t.text(src).to_string())).collect()
    }

    #[test]
    fn strings_comments_and_operators() {
        let src = "v := 'it''s' || q'[a ' b]'; -- note\n/* x\ny */ x => 1..10";
        let k = kinds(src, Dialect::Oracle);
        let texts: Vec<&str> = k.iter().map(|(_, s)| s.as_str()).collect();
        assert_eq!(texts, ["v", ":=", "'it''s'", "||", "q'[a ' b]'", ";", "x", "=>", "1", "..", "10"]);
        let toks = tokenize(src, Dialect::Oracle);
        assert_eq!(toks.last().unwrap().line, 3);
    }

    #[test]
    fn mysql_quirks() {
        let src = "SET @n = `my col` + 'a\\'b' # c\n";
        let k = kinds(src, Dialect::MySql);
        assert_eq!(k[1], (Tok::Word, "@n".into()));
        assert_eq!(k[3], (Tok::QuotedId, "`my col`".into()));
        assert_eq!(k[5], (Tok::Str, "'a\\'b'".into()));
        assert_eq!(k.len(), 6);
    }

    #[test]
    fn binds_and_numbers() {
        let k = kinds("x:=:p+1.5e-3", Dialect::Oracle);
        assert_eq!(k, [(Tok::Word, "x".into()), (Tok::Op, ":=".into()), (Tok::Bind, ":p".into()), (Tok::Op, "+".into()), (Tok::Number, "1.5e-3".into())]);
    }
}
