//! Which tables a SQL statement reads and writes — and, for a whole program,
//! on which line. This is the static half of "show me what this package
//! touches": it needs no database and runs as you type.
//!
//! Token-level, not a full SQL grammar: table references are what follows
//! `FROM` / `JOIN` / `INTO` / `UPDATE` / `USING` (plus comma-separated FROM
//! lists), minus CTE names, `DUAL` and subqueries. That covers the statements
//! real packages are made of; anything stranger is under-reported, never
//! invented.

use super::ast::*;
use super::lex::{self, Dialect, Tok, Token};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Access {
    /// Table as written, upper-cased for Oracle (`SHOP.ORDERS`, `orders`).
    pub table: String,
    pub write: bool,
}

const CLAUSE_END: &[&str] = &[
    "WHERE", "GROUP", "ORDER", "HAVING", "UNION", "INTERSECT", "MINUS", "EXCEPT", "CONNECT", "START", "FOR", "LIMIT", "OFFSET", "FETCH", "WINDOW", "SET",
    "VALUES", "SELECT", "ON", "USING", "WHEN", "RETURNING", "RETURN", "MODEL", "PIVOT", "UNPIVOT", "INTO", "QUALIFY",
];
const JOINS: &[&str] = &["JOIN", "STRAIGHT_JOIN", "APPLY"];

/// Tables read / written by one statement (deduplicated, in order of appearance).
pub fn tables(sql: &str, dialect: Dialect) -> Vec<Access> {
    let toks = lex::tokenize(sql, dialect);
    let mut out: Vec<Access> = vec![];
    let ctes = cte_names(sql, &toks, dialect);
    let push = |out: &mut Vec<Access>, table: String, write: bool| {
        if table.is_empty() || ctes.iter().any(|c| c.eq_ignore_ascii_case(&table)) || table.eq_ignore_ascii_case("DUAL") || table.eq_ignore_ascii_case("SYS.DUAL") {
            return;
        }
        if let Some(a) = out.iter_mut().find(|a| a.table.eq_ignore_ascii_case(&table)) {
            a.write |= write;
            return;
        }
        out.push(Access { table, write });
    };
    let n = toks.len();
    let mut i = 0;
    // The statement's leading verb decides what the first table is.
    let first = toks.first().map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
    while i < n {
        let t = &toks[i];
        if t.kind != Tok::Word {
            i += 1;
            continue;
        }
        let w = t.text(sql).to_ascii_uppercase();
        match w.as_str() {
            "FROM" => {
                // DELETE FROM t → write; otherwise a read list.
                let write = first == "DELETE" && !inside_paren(sql, &toks, i) && !after_word(sql, &toks, i, "SELECT");
                i += 1;
                loop {
                    let (name, next) = table_ref(sql, &toks, i, dialect);
                    if let Some(name) = name {
                        push(&mut out, name, write);
                    }
                    i = skip_alias(sql, &toks, next);
                    if i < n && toks[i].is_op(sql, ",") {
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            _ if JOINS.contains(&w.as_str()) => {
                let (name, next) = table_ref(sql, &toks, i + 1, dialect);
                if let Some(name) = name {
                    push(&mut out, name, false);
                }
                i = next;
            }
            "INTO" => {
                // INSERT INTO t / MERGE INTO t / REPLACE INTO t; not SELECT … INTO vars.
                let write = matches!(first.as_str(), "INSERT" | "MERGE" | "REPLACE") && !inside_paren(sql, &toks, i);
                if write {
                    let (name, next) = table_ref_in(sql, &toks, i + 1, dialect, true);
                    if let Some(name) = name {
                        push(&mut out, name, true);
                    }
                    i = next;
                } else {
                    i += 1;
                }
            }
            "UPDATE" if i == 0 => {
                let (name, next) = table_ref(sql, &toks, i + 1, dialect);
                if let Some(name) = name {
                    push(&mut out, name, true);
                }
                i = next;
            }
            "USING" if first == "MERGE" => {
                let (name, next) = table_ref(sql, &toks, i + 1, dialect);
                if let Some(name) = name {
                    push(&mut out, name, false);
                }
                i = next;
            }
            // INSERT INTO t (cols) / REPLACE t … without INTO (MySQL allows `INSERT t`).
            "INSERT" | "REPLACE" if i == 0 && toks.get(1).is_some_and(|t| !t.is(sql, "INTO") && !t.is(sql, "ALL") && !t.is(sql, "FIRST") && matches!(t.kind, Tok::Word | Tok::QuotedId)) => {
                let (name, next) = table_ref_in(sql, &toks, i + 1, dialect, true);
                if let Some(name) = name {
                    push(&mut out, name, true);
                }
                i = next;
            }
            _ => i += 1,
        }
    }
    out
}

/// `WITH a AS (…), b AS (…)` names.
fn cte_names(sql: &str, toks: &[Token], dialect: Dialect) -> Vec<String> {
    let mut out = vec![];
    if !toks.first().is_some_and(|t| t.is(sql, "WITH")) {
        return out;
    }
    let mut i = 1;
    if toks.get(i).is_some_and(|t| t.is(sql, "RECURSIVE")) {
        i += 1;
    }
    while let Some(t) = toks.get(i) {
        if !matches!(t.kind, Tok::Word | Tok::QuotedId) {
            break;
        }
        out.push(lex::ident(sql, t, dialect));
        i += 1;
        // optional column list
        if toks.get(i).is_some_and(|t| t.is_op(sql, "(")) {
            i = close_paren(sql, toks, i);
        }
        if !toks.get(i).is_some_and(|t| t.is(sql, "AS")) {
            break;
        }
        i += 1;
        // MATERIALIZED / NOT MATERIALIZED
        while toks.get(i).is_some_and(|t| t.kind == Tok::Word) {
            i += 1;
        }
        if !toks.get(i).is_some_and(|t| t.is_op(sql, "(")) {
            break;
        }
        i = close_paren(sql, toks, i);
        if toks.get(i).is_some_and(|t| t.is_op(sql, ",")) {
            i += 1;
            continue;
        }
        break;
    }
    out
}

/// Index after the `)` matching the `(` at `i`.
fn close_paren(sql: &str, toks: &[Token], mut i: usize) -> usize {
    let mut depth = 0;
    while i < toks.len() {
        if toks[i].is_op(sql, "(") {
            depth += 1;
        } else if toks[i].is_op(sql, ")") {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    i
}

fn inside_paren(sql: &str, toks: &[Token], at: usize) -> bool {
    let mut depth = 0;
    for t in &toks[..at] {
        if t.is_op(sql, "(") {
            depth += 1;
        } else if t.is_op(sql, ")") {
            depth -= 1;
        }
    }
    depth > 0
}

/// Whether the nearest preceding verb at the same depth is `word`.
fn after_word(sql: &str, toks: &[Token], at: usize, word: &str) -> bool {
    let mut depth = 0;
    for t in toks[..at].iter().rev() {
        if t.is_op(sql, ")") {
            depth += 1;
        } else if t.is_op(sql, "(") {
            if depth == 0 {
                return false;
            }
            depth -= 1;
        } else if depth == 0 && (t.is(sql, "SELECT") || t.is(sql, "DELETE")) {
            return t.is(sql, word);
        }
    }
    false
}

/// A table name at `i` (`schema.table`, `"Quoted"`, `t@dblink`); `None` for a
/// subquery / table function. Returns the index after the name.
fn table_ref(sql: &str, toks: &[Token], i: usize, dialect: Dialect) -> (Option<String>, usize) {
    table_ref_in(sql, toks, i, dialect, false)
}

/// `target`: an INSERT / REPLACE target, where `(` starts the column list.
fn table_ref_in(sql: &str, toks: &[Token], mut i: usize, dialect: Dialect, target: bool) -> (Option<String>, usize) {
    // ONLY (t) / LATERAL / TABLE(…)
    while toks.get(i).is_some_and(|t| t.is(sql, "ONLY") || t.is(sql, "LATERAL")) {
        i += 1;
    }
    let Some(t) = toks.get(i) else { return (None, i) };
    // A subquery: leave the index on `(` so the caller scans inside it.
    if t.is_op(sql, "(") {
        return (None, i);
    }
    if t.is(sql, "TABLE") || t.is(sql, "JSON_TABLE") || t.is(sql, "XMLTABLE") || t.is(sql, "UNNEST") {
        return (None, close_paren(sql, toks, i + 1));
    }
    if !matches!(t.kind, Tok::Word | Tok::QuotedId) || CLAUSE_END.iter().any(|w| t.is(sql, w)) {
        return (None, i);
    }
    let mut name = lex::ident(sql, t, dialect);
    i += 1;
    while toks.get(i).is_some_and(|t| t.is_op(sql, ".")) && toks.get(i + 1).is_some_and(|t| matches!(t.kind, Tok::Word | Tok::QuotedId)) {
        name.push('.');
        name.push_str(&lex::ident(sql, &toks[i + 1], dialect));
        i += 2;
    }
    if toks.get(i).is_some_and(|t| t.is_op(sql, "@")) && toks.get(i + 1).is_some() {
        name.push('@');
        name.push_str(&lex::ident(sql, &toks[i + 1], dialect));
        i += 2;
    }
    // A function call (`FROM my_pipelined(…)`) is not a table.
    if !target && toks.get(i).is_some_and(|t| t.is_op(sql, "(")) {
        return (None, close_paren(sql, toks, i));
    }
    (Some(name), i)
}

/// Skip `[AS] alias` and partition / sample / hint clauses after a table name.
fn skip_alias(sql: &str, toks: &[Token], mut i: usize) -> usize {
    if toks.get(i).is_some_and(|t| t.is(sql, "PARTITION") || t.is(sql, "SAMPLE") || t.is(sql, "USE") || t.is(sql, "FORCE") || t.is(sql, "IGNORE")) {
        i += 1;
        while toks.get(i).is_some_and(|t| t.kind == Tok::Word && !CLAUSE_END.iter().any(|w| t.is(sql, w))) {
            i += 1;
        }
        if toks.get(i).is_some_and(|t| t.is_op(sql, "(")) {
            i = close_paren(sql, toks, i);
        }
    }
    if toks.get(i).is_some_and(|t| t.is(sql, "AS")) {
        i += 1;
    }
    if toks.get(i).is_some_and(|t| matches!(t.kind, Tok::Word | Tok::QuotedId) && !CLAUSE_END.iter().any(|w| t.is(sql, w)) && !is_join_word(sql, t)) {
        i += 1;
    }
    i
}

fn is_join_word(sql: &str, t: &Token) -> bool {
    ["JOIN", "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "NATURAL", "OUTER", "STRAIGHT_JOIN"].iter().any(|w| t.is(sql, w))
}

// ------------------------------------------------------------------ programs

/// One line's table use, for the editor gutter and the "Tables" summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineAccess {
    pub line: u32,
    pub access: Vec<Access>,
    /// Subprogram the line belongs to (`PLACE`), if any.
    pub sub: Option<String>,
}

/// Every statement's table use in a source file, by line.
pub fn analyze(units: &[Unit], dialect: Dialect) -> Vec<LineAccess> {
    let mut out: Vec<LineAccess> = vec![];
    let mut add = |line: u32, sql: &str, sub: &Option<String>| {
        let a = tables(sql, dialect);
        if a.is_empty() {
            return;
        }
        match out.iter_mut().find(|l| l.line == line) {
            Some(l) => {
                for x in a {
                    if !l.access.contains(&x) {
                        l.access.push(x);
                    }
                }
            }
            None => out.push(LineAccess { line, access: a, sub: sub.clone() }),
        }
    };
    for u in units {
        let visit_decls = |decls: &[Decl], sub: &Option<String>, add: &mut dyn FnMut(u32, &str, &Option<String>)| {
            for d in decls {
                if let Decl::Cursor { query, line, .. } = d {
                    add(*line, query, sub);
                }
            }
        };
        visit_decls(&u.decls, &None, &mut add);
        let mut blocks: Vec<(Option<String>, &Block)> = vec![];
        for s in &u.subs {
            if let Some(b) = &s.block {
                blocks.push((Some(s.name.clone()), b));
            }
        }
        if let Some(b) = &u.body {
            blocks.push((None, b));
        }
        for (sub, b) in blocks {
            visit_decls(&b.decls, &sub, &mut add);
            walk_block(b, &mut |s| match &s.kind {
                StmtKind::Sql(q) => add(s.line, &q.query, &sub),
                StmtKind::ForQuery { source: CursorSource::Query(q), .. } => add(s.line, q, &sub),
                StmtKind::Open { query: Some(q), .. } => add(s.line, q, &sub),
                StmtKind::ExecImmediate { sql, .. } => {
                    // A literal statement: analyse it; dynamic text is unknown.
                    let t = sql.trim();
                    if t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2 {
                        add(s.line, &t[1..t.len() - 1].replace("''", "'"), &sub);
                    }
                }
                _ => {}
            });
        }
    }
    out.sort_by_key(|l| l.line);
    out
}

/// Per table: read / written, and on which lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableUse {
    pub table: String,
    pub read_lines: Vec<u32>,
    pub write_lines: Vec<u32>,
}

pub fn summary(lines: &[LineAccess]) -> Vec<TableUse> {
    let mut out: Vec<TableUse> = vec![];
    for l in lines {
        for a in &l.access {
            let i = match out.iter().position(|t| t.table.eq_ignore_ascii_case(&a.table)) {
                Some(i) => i,
                None => {
                    out.push(TableUse { table: a.table.clone(), ..Default::default() });
                    out.len() - 1
                }
            };
            let v = if a.write { &mut out[i].write_lines } else { &mut out[i].read_lines };
            if !v.contains(&l.line) {
                v.push(l.line);
            }
        }
    }
    out.sort_by(|a, b| a.table.cmp(&b.table));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(sql: &str) -> Vec<(String, bool)> {
        tables(sql, Dialect::Oracle).into_iter().map(|a| (a.table, a.write)).collect()
    }
    fn r(n: &str) -> (String, bool) {
        (n.into(), false)
    }
    fn w(n: &str) -> (String, bool) {
        (n.into(), true)
    }

    #[test]
    fn selects() {
        assert_eq!(t("SELECT * FROM orders o JOIN customers c ON c.id = o.cid LEFT JOIN shop.items i ON 1=1"), [r("ORDERS"), r("CUSTOMERS"), r("SHOP.ITEMS")]);
        assert_eq!(t("select a from x, y z, (select 1 from w) q where 1 = 1"), [r("X"), r("Y"), r("W")]);
        assert_eq!(t("SELECT SYSDATE FROM dual"), []);
        assert_eq!(t("WITH big AS (SELECT * FROM orders WHERE total > 9) SELECT * FROM big JOIN lines ON 1=1"), [r("ORDERS"), r("LINES")]);
        assert_eq!(t("SELECT * FROM TABLE(pkg.rows(1)) t, emp@remote e"), [r("EMP@REMOTE")]);
        assert_eq!(t("SELECT * FROM a WHERE EXISTS (SELECT 1 FROM b WHERE b.x = a.x)"), [r("A"), r("B")]);
    }

    #[test]
    fn writes() {
        assert_eq!(t("INSERT INTO audit (a) SELECT x FROM orders"), [w("AUDIT"), r("ORDERS")]);
        assert_eq!(t("UPDATE stock s SET qty = (SELECT 1 FROM reserved r) WHERE id = 1"), [w("STOCK"), r("RESERVED")]);
        assert_eq!(t("DELETE FROM sessions WHERE id IN (SELECT id FROM expired)"), [w("SESSIONS"), r("EXPIRED")]);
        assert_eq!(t("DELETE sessions WHERE 1=1"), []); // Oracle `DELETE t` without FROM: rare, skipped
        assert_eq!(t("MERGE INTO stock t USING incoming s ON (t.id = s.id) WHEN MATCHED THEN UPDATE SET t.q = s.q"), [w("STOCK"), r("INCOMING")]);
        assert_eq!(t("SELECT status INTO v FROM customers WHERE id = 1"), [r("CUSTOMERS")]);
    }

    #[test]
    fn mysql_forms() {
        let m = |s: &str| tables(s, Dialect::MySql).into_iter().map(|a| (a.table, a.write)).collect::<Vec<_>>();
        assert_eq!(m("REPLACE INTO `order lines` (a) VALUES (1)"), [w("order lines")]);
        assert_eq!(m("INSERT stock (a) VALUES (1)"), [w("stock")]);
        assert_eq!(m("UPDATE orders o JOIN customers c ON c.id = o.cid SET o.x = 1"), [w("orders"), r("customers")]);
    }

    #[test]
    fn whole_package() {
        let src = "PACKAGE BODY p AS\n  CURSOR c IS SELECT * FROM lines;\n  PROCEDURE a IS\n  BEGIN\n    INSERT INTO log VALUES (1);\n    FOR r IN (SELECT * FROM orders) LOOP\n      UPDATE orders SET x = 1;\n    END LOOP;\n  END;\nEND;";
        let units = super::super::parse::parse(src, Dialect::Oracle).unwrap();
        let lines = analyze(&units, Dialect::Oracle);
        let flat: Vec<_> = lines.iter().map(|l| (l.line, l.access.iter().map(|a| format!("{}{}", if a.write { "W:" } else { "R:" }, a.table)).collect::<Vec<_>>().join(","))).collect();
        assert_eq!(flat, [(2, "R:LINES".to_string()), (5, "W:LOG".into()), (6, "R:ORDERS".into()), (7, "W:ORDERS".into())]);
        let s = summary(&lines);
        let orders = s.iter().find(|t| t.table == "ORDERS").unwrap();
        assert_eq!((orders.read_lines.clone(), orders.write_lines.clone()), (vec![6], vec![7]));
        assert_eq!(lines[1].sub.as_deref(), Some("A"));
    }
}
