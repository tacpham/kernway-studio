//! Reformat Code for SQL: clauses on their own lines, IntelliJ / DataGrip
//! style.
//!
//! ```text
//! SELECT o.id,
//!        c.name
//! FROM orders o
//! JOIN customers c ON c.id = o.customer_id
//! WHERE o.total > 10
//!     AND c.active = 1
//! ORDER BY o.id
//! ```
//!
//! Only the whitespace between tokens changes. Every token is written back
//! verbatim, and comments stay where they were. Two tokens that had
//! whitespace between them keep at least a space, and two that touched still
//! touch (`a.b`, `x::int`, `@p`). The result is checked: if its tokens differ
//! from the source's, the statement is left as it was.
//!
//! Plain statements are laid out: queries, DML and DDL (`SELECT`, `WITH`,
//! `INSERT`, `UPDATE`, `DELETE`, `CREATE TABLE / VIEW / INDEX`, `ALTER`).
//! Procedural code (PL/SQL units, `BEGIN … END`, procedures, functions,
//! triggers, packages) and `MERGE` keep their own layout.

use crate::sqlsim::lex::{Dialect, Tok, Token, tokenize};

/// Reformat a SQL script statement by statement.
pub fn sql(text: &str, dialect: Dialect) -> Result<String, String> {
    let stmts = crate::db::split_script(text, dialect);
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut at = 0usize;
    for s in &stmts {
        if s.start < at || s.end > text.len() || s.start > s.end {
            continue;
        }
        out.push_str(&text[at..s.start]);
        let src = &text[s.start..s.end];
        out.push_str(&statement(src, dialect).unwrap_or_else(|| src.to_string()));
        at = s.end;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

/// The words that start a clause on its own line.
const CLAUSES: &[&str] = &["SELECT", "FROM", "WHERE", "HAVING", "LIMIT", "OFFSET", "FETCH", "VALUES", "SET", "RETURNING", "WINDOW", "UNION", "INTERSECT", "EXCEPT", "MINUS", "QUALIFY"];
/// Words that start a two-word clause (`GROUP BY`, `CONNECT BY`…).
const BY_CLAUSES: &[&str] = &["GROUP", "ORDER", "PARTITION", "CONNECT"];
const JOIN_LEAD: &[&str] = &["LEFT", "RIGHT", "FULL", "INNER", "CROSS", "NATURAL", "OUTER"];
/// Clauses whose items (`a, b`) go one per line.
const LIST_CLAUSES: &[&str] = &["SELECT", "SET", "VALUES"];
/// Clauses whose `AND` / `OR` go one per line.
const COND_CLAUSES: &[&str] = &["WHERE", "HAVING", "ON", "JOIN", "WHEN"];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// The statement itself, or a subquery `( SELECT … )`.
    Query,
    /// `CREATE TABLE t ( … )`: one column per line.
    Columns,
    /// Any other parentheses: written inline.
    Inline,
}

struct Frame {
    kind: Kind,
    /// Column of the clause keywords.
    ind: usize,
    /// The current clause (upper case) and where its items start.
    clause: &'static str,
    items: usize,
    case_depth: usize,
    between: bool,
}

fn is_plain(src: &str, toks: &[Token]) -> bool {
    let w = |i: usize| toks.get(i).map(|t| t.text(src).to_ascii_uppercase()).unwrap_or_default();
    let first = w(0);
    let ok = match first.as_str() {
        "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "ALTER" => true,
        "CREATE" => {
            let mut k = 1;
            while matches!(w(k).as_str(), "OR" | "REPLACE" | "UNIQUE" | "GLOBAL" | "LOCAL" | "TEMPORARY" | "TEMP" | "MATERIALIZED" | "FORCE" | "NOFORCE" | "BITMAP" | "CLUSTERED" | "NONCLUSTERED" | "IF" | "NOT" | "EXISTS") {
                k += 1;
            }
            matches!(w(k).as_str(), "TABLE" | "VIEW" | "INDEX")
        }
        _ => false,
    };
    // Procedural code keeps its own layout.
    ok && !toks.iter().any(|t| t.kind == Tok::Word && ["BEGIN", "DECLARE", "PROCEDURE", "FUNCTION", "TRIGGER", "PACKAGE", "LOOP", "MERGE", "DELIMITER"].iter().any(|k| t.is(src, k)))
}

/// The comments in the text between two tokens, in order.
fn comments(gap: &str, dialect: Dialect) -> Vec<(&str, bool)> {
    let mut v = vec![];
    let b = gap.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if gap[i..].starts_with("--") || (dialect == Dialect::MySql && b[i] == b'#') {
            let e = gap[i..].find('\n').map(|e| i + e).unwrap_or(gap.len());
            v.push((gap[i..e].trim_end(), true));
            i = e;
        } else if gap[i..].starts_with("/*") {
            let e = gap[i + 2..].find("*/").map(|e| i + 2 + e + 2).unwrap_or(gap.len());
            v.push((&gap[i..e], false));
            i = e;
        } else {
            i += 1;
        }
    }
    v
}

struct Out {
    s: String,
}

impl Out {
    fn col(&self) -> usize {
        self.s.len() - self.s.rfind('\n').map(|i| i + 1).unwrap_or(0)
    }
    fn line_indent(&self) -> usize {
        let line = &self.s[self.s.rfind('\n').map(|i| i + 1).unwrap_or(0)..];
        line.len() - line.trim_start().len()
    }
    fn at_line_start(&self) -> bool {
        let line = &self.s[self.s.rfind('\n').map(|i| i + 1).unwrap_or(0)..];
        line.trim().is_empty()
    }
    /// Continue on a new line at `col` (no empty line if already at a line start).
    fn newline(&mut self, col: usize) {
        if self.s.is_empty() {
            return;
        }
        while self.s.ends_with(' ') {
            self.s.pop();
        }
        if !self.s.ends_with('\n') {
            self.s.push('\n');
        }
        self.s.extend(std::iter::repeat_n(' ', col));
    }
    fn word(&mut self, text: &str, space: bool) {
        if space && !self.at_line_start() && !self.s.ends_with(' ') {
            self.s.push(' ');
        }
        self.s.push_str(text);
    }
}

/// One statement laid out, or None to keep it as written.
fn statement(src: &str, dialect: Dialect) -> Option<String> {
    let toks = tokenize(src, dialect);
    if toks.is_empty() || !is_plain(src, &toks) {
        return None;
    }
    let up = |i: usize| toks.get(i).map(|t| if t.kind == Tok::Word { t.text(src).to_ascii_uppercase() } else { String::new() }).unwrap_or_default();
    let mut out = Out { s: String::with_capacity(src.len() * 2) };
    let mut stack = vec![Frame { kind: Kind::Query, ind: 0, clause: "", items: 0, case_depth: 0, between: false }];
    let creates_table = up(0) == "CREATE" && toks.iter().take(12).any(|t| t.is(src, "TABLE"));
    let mut columns_done = false;
    let mut force_break = false;
    let mut in_bracket = false;
    for (i, t) in toks.iter().enumerate() {
        let text = t.text(src);
        let gap = if i == 0 { "" } else { &src[toks[i - 1].end..t.start] };
        // T-SQL `[a  b]`: inside brackets every space counts.
        if in_bracket {
            out.s.push_str(gap);
            out.s.push_str(text);
            in_bracket = !t.is_op(src, "]");
            continue;
        }
        // Comments between the tokens, where they were.
        for (c, line) in comments(gap, dialect) {
            if gap[..gap.find(c).unwrap_or(0)].contains('\n') && !out.at_line_start() {
                let col = out.line_indent();
                out.newline(col);
            }
            out.word(c, true);
            if line {
                let col = out.line_indent();
                out.newline(col);
            }
        }
        if t.is_op(src, "[") {
            in_bracket = true;
        }
        let mut space = !gap.is_empty() || (i > 0 && toks[i - 1].is_op(src, ","));
        if std::mem::take(&mut force_break) {
            let f = stack.last().expect("frame");
            let col = if f.kind == Kind::Columns { f.ind + 4 } else { f.items };
            out.newline(col);
        }
        let w = up(i);
        let prev = if i > 0 { up(i - 1) } else { String::new() };
        let f = stack.last_mut().expect("frame");
        // `t.from` is a name, not a clause.
        let laying = f.kind != Kind::Inline && f.case_depth == 0 && !(i > 0 && toks[i - 1].is_op(src, "."));
        if t.kind == Tok::Word {
            if w == "CASE" {
                f.case_depth += 1;
            } else if w == "END" && f.case_depth > 0 {
                f.case_depth -= 1;
            }
        }
        // A clause keyword: a new line at the clause column.
        let clause: Option<&'static str> = if !laying || t.kind != Tok::Word {
            None
        } else if let Some(c) = CLAUSES.iter().find(|c| **c == w) {
            // DELETE FROM, IS DISTINCT FROM, DEFAULT VALUES
            let glued = match *c {
                "FROM" => matches!(prev.as_str(), "DELETE" | "DISTINCT"),
                "VALUES" => prev == "DEFAULT",
                _ => false,
            };
            (!glued).then_some(*c)
        } else if BY_CLAUSES.contains(&w.as_str()) && up(i + 1) == "BY" {
            Some(match w.as_str() {
                "GROUP" => "GROUP",
                "ORDER" => "ORDER",
                "PARTITION" => "PARTITION",
                _ => "CONNECT",
            })
        } else if w == "START" && up(i + 1) == "WITH" {
            Some("START")
        } else if (JOIN_LEAD.contains(&w.as_str()) && !JOIN_LEAD.contains(&prev.as_str()) && (up(i + 1) == "JOIN" || up(i + 2) == "JOIN" || up(i + 1) == "APPLY")) || (w == "JOIN" && !JOIN_LEAD.contains(&prev.as_str())) {
            Some("JOIN")
        } else {
            None
        };
        let f = stack.last_mut().expect("frame");
        if let Some(c) = clause {
            if !(i == 0 || toks[i - 1].is_op(src, "(")) {
                let ind = f.ind;
                out.newline(ind);
            }
            f.clause = c;
            f.between = false;
            out.word(text, space);
            // Items line up after the keyword (`SELECT ` = 7).
            f.items = out.col() + 1;
            continue;
        }
        // AND / OR in a condition: one per line.
        if laying && (w == "AND" || w == "OR") && COND_CLAUSES.contains(&f.clause) {
            if w == "AND" && f.between {
                f.between = false;
            } else {
                let col = f.ind + 4;
                out.newline(col);
                space = false;
            }
        }
        if laying && w == "BETWEEN" {
            f.between = true;
        }
        if t.kind == Tok::Op {
            match text {
                "(" => {
                    let sub = matches!(up(i + 1).as_str(), "SELECT" | "WITH");
                    let cols = creates_table && !columns_done && stack.len() == 1;
                    out.word(text, space);
                    let base = out.line_indent();
                    if sub {
                        stack.push(Frame { kind: Kind::Query, ind: base + 4, clause: "", items: base + 4, case_depth: 0, between: false });
                        out.newline(base + 4);
                    } else if cols {
                        columns_done = true;
                        stack.push(Frame { kind: Kind::Columns, ind: base, clause: "", items: base + 4, case_depth: 0, between: false });
                        out.newline(base + 4);
                    } else {
                        stack.push(Frame { kind: Kind::Inline, ind: base, clause: "", items: 0, case_depth: 0, between: false });
                    }
                    continue;
                }
                ")" if stack.len() > 1 => {
                    let fr = stack.pop().expect("frame");
                    if fr.kind != Kind::Inline {
                        let col = if fr.kind == Kind::Query { fr.ind - 4 } else { fr.ind };
                        out.newline(col);
                        out.word(text, false);
                    } else {
                        out.word(text, space);
                    }
                    continue;
                }
                "," => {
                    out.word(text, space);
                    let f = stack.last().expect("frame");
                    if f.kind == Kind::Columns || (laying && LIST_CLAUSES.contains(&f.clause)) {
                        force_break = true;
                    } else if laying && f.clause.is_empty() && up(0) == "WITH" {
                        // WITH a AS (…), b AS (…)
                        force_break = true;
                        let f = stack.last_mut().expect("frame");
                        f.items = f.ind;
                    }
                    continue;
                }
                _ => {}
            }
        }
        out.word(text, space);
    }
    let last = toks.last().expect("tokens");
    out.s.push_str(&src[last.end..]);
    let s = out.s;
    // The same tokens, the same comments: only whitespace moved.
    let squash = |x: &str| x.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let same = squash(&s) == squash(src) && {
        let a = tokenize(&s, dialect);
        a.len() == toks.len() && a.iter().zip(&toks).all(|(x, y)| x.text(&s) == y.text(src))
    };
    same.then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(s: &str) -> String {
        sql(s, Dialect::Postgres).unwrap()
    }

    #[test]
    fn a_query_gets_one_clause_per_line() {
        let src = "select o.id, c.name from orders o join customers c on c.id = o.customer_id and c.active=1 where o.total > 10 and o.day between 1 and 5 order by o.id;";
        let want = "select o.id,\n       c.name\nfrom orders o\njoin customers c on c.id = o.customer_id\n    and c.active=1\nwhere o.total > 10\n    and o.day between 1 and 5\norder by o.id;";
        assert_eq!(f(src), want);
        assert_eq!(f(want), want, "formatting twice changes nothing");
    }

    #[test]
    fn subqueries_and_case_and_functions() {
        let src = "SELECT id, CASE WHEN a = 1 AND b = 2 THEN 'x' ELSE 'y' END AS k, count(*) FROM t WHERE id IN (SELECT t_id FROM u WHERE u.ok) GROUP BY id";
        let want = "SELECT id,\n       CASE WHEN a = 1 AND b = 2 THEN 'x' ELSE 'y' END AS k,\n       count(*)\nFROM t\nWHERE id IN (\n    SELECT t_id\n    FROM u\n    WHERE u.ok\n)\nGROUP BY id";
        assert_eq!(f(src), want);
        assert_eq!(f(want), want);
    }

    #[test]
    fn dml_ddl_and_comments() {
        assert_eq!(f("insert into t (a, b) values (1, 'x'), (2, 'y')"), "insert into t (a, b)\nvalues (1, 'x'),\n       (2, 'y')");
        assert_eq!(f("update t set a = 1, b = 2 where id = 3"), "update t\nset a = 1,\n    b = 2\nwhere id = 3");
        assert_eq!(f("delete from t where id = 3"), "delete from t\nwhere id = 3");
        assert_eq!(
            f("create table t (id int primary key, name varchar(20) not null, check (id > 0))"),
            "create table t (\n    id int primary key,\n    name varchar(20) not null,\n    check (id > 0)\n)"
        );
        // Comments stay, line comments end their line.
        assert_eq!(f("select a, -- the a\n b from t /* all */ where x"), "select a, -- the a\n       b\nfrom t /* all */\nwhere x");
        // Statements and what is between them.
        assert_eq!(f("-- two\nselect 1;\n\n\nselect a from t;"), "-- two\nselect 1;\n\n\nselect a\nfrom t;");
    }

    #[test]
    fn procedural_code_and_touching_tokens_stay() {
        let plsql = "CREATE OR REPLACE PROCEDURE p IS BEGIN UPDATE t SET a = 1; END;";
        assert_eq!(sql(plsql, Dialect::Oracle).unwrap(), plsql);
        // a.b, x::int, @p, 'it''s', "Quoted Id" untouched.
        assert_eq!(f("select a.b, x::int, 'it''s', \"Q d\" from t"), "select a.b,\n       x::int,\n       'it''s',\n       \"Q d\"\nfrom t");
        assert_eq!(sql("select @p, `x` from t", Dialect::MySql).unwrap(), "select @p,\n       `x`\nfrom t");
    }
}
