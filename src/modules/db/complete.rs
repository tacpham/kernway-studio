//! Completion in SQL editors: as you type (2 letters, or after `alias.`) or
//! with Ctrl+Space (⌥Esc on macOS, where Ctrl+Space usually switches the input source).
//!
//! Where names come from — both, so typing never waits for the database:
//! * **object names** (tables, views, packages, procedures, functions,
//!   sequences…) are loaded once per connection with a single query when it
//!   opens, kept in a cache file (`.kernway/db/<conn>/.schema.json`) so they
//!   are there at once next time, and refreshed in the background (and after
//!   DDL run from kernway);
//! * **columns** are loaded the first time a table is needed (`o.` where
//!   `orders o` is in the statement, or a table of the statement being
//!   written) and cached the same way.
//!
//! The list itself (keys, drawing, inserting) is the core's (src/app/intel/completion.rs).

use super::Cx;
use crate::db::ObjectInfo;
use crate::sqlsim::lex::{self, Dialect, Tok};
use crate::module::{Completion, CompletionAsk, CompletionItem, TabId};

const KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "AND", "OR", "NOT", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "MERGE", "USING", "MATCHED", "JOIN", "LEFT", "RIGHT",
    "INNER", "OUTER", "FULL", "CROSS", "ON", "GROUP BY", "ORDER BY", "HAVING", "DISTINCT", "UNION", "UNION ALL", "EXISTS", "IN", "BETWEEN", "LIKE", "IS NULL",
    "IS NOT NULL", "CASE", "WHEN", "THEN", "ELSE", "END", "AS", "WITH", "LIMIT", "OFFSET", "FETCH FIRST", "ROWS ONLY", "COUNT", "SUM", "AVG", "MIN", "MAX",
    "NVL", "COALESCE", "DECODE", "TO_CHAR", "TO_DATE", "TO_NUMBER", "SYSDATE", "SYSTIMESTAMP", "TRUNC", "ROUND", "SUBSTR", "INSTR", "LENGTH", "UPPER", "LOWER",
    "TRIM", "REPLACE", "CREATE", "OR REPLACE", "PACKAGE", "PACKAGE BODY", "PROCEDURE", "FUNCTION", "RETURN", "BEGIN", "DECLARE", "EXCEPTION", "WHEN OTHERS",
    "RAISE", "RAISE_APPLICATION_ERROR", "LOOP", "END LOOP", "FOR", "WHILE", "IF", "ELSIF", "END IF", "COMMIT", "ROLLBACK", "CURSOR", "OPEN", "CLOSE",
    "BULK COLLECT INTO", "FORALL", "EXECUTE IMMEDIATE", "DBMS_OUTPUT.PUT_LINE", "VARCHAR2", "NUMBER", "DATE", "TIMESTAMP", "BOOLEAN", "PLS_INTEGER", "%TYPE",
    "%ROWTYPE", "NO_DATA_FOUND", "TOO_MANY_ROWS", "SQLERRM", "SQLCODE", "TABLE", "VIEW", "INDEX", "SEQUENCE", "NEXTVAL", "CURRVAL", "GRANT", "TRUNCATE",
    "IFNULL", "NOW", "CONCAT", "DATE_FORMAT", "GROUP_CONCAT", "AUTO_INCREMENT", "DELIMITER", "CALL", "ELSEIF", "LEAVE", "ITERATE", "SIGNAL", "HANDLER",
];

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '#' | '%')
}

impl Cx<'_> {
    /// The completion list of a SQL file ([`crate::module::Module::completions`]):
    /// open / refresh / close it from what was typed. The core draws it,
    /// handles its keys and inserts the choice.
    pub(super) fn sql_complete(&mut self, tab: TabId, ask: &CompletionAsk) -> Completion {
        let Some(all) = self.host.tab_text(tab) else { return Completion::Close };
        let (line, col) = ask.caret;
        let text: Vec<char> = all.lines().nth(line).unwrap_or("").chars().collect();
        let col = col.min(text.len());
        let mut start = col;
        while start > 0 && ident_char(text[start - 1]) {
            start -= 1;
        }
        let prefix: String = text[start..col].iter().collect();
        let after_dot = start > 0 && text[start - 1] == '.';
        // Close when the caret left the word.
        let open = ask.open.filter(|((l, st), _)| !(*l != line || col < *st || start != *st));
        let left_word = ask.open.is_some() && open.is_none();
        let explicit = ask.explicit;
        let want = explicit || (ask.typed && (prefix.chars().count() >= 2 || after_dot) && col > 0 && (ident_char(text[col - 1]) || text[col - 1] == '.'));
        let refresh = (ask.open.is_some() && ask.typed) || (open.is_some() && ask.waiting);
        if !(want || refresh) {
            return if left_word || open.is_none() { Completion::Close } else { Completion::Keep };
        }
        let open_explicit = open.is_some_and(|(_, e)| e);
        if !explicit && !after_dot && prefix.chars().count() < 2 && !open_explicit {
            return Completion::Close;
        }
        let qualifier = after_dot.then(|| {
            let mut q = start - 1;
            while q > 0 && ident_char(text[q - 1]) {
                q -= 1;
            }
            text[q..start - 1].iter().collect::<String>()
        });
        let (items, waiting) = self.sql_complete_items(tab, &all, (line, col), &prefix, qualifier.as_deref());
        if items.is_empty() && waiting.is_none() {
            return Completion::Close;
        }
        Completion::Show { start, items, waiting, explicit: open_explicit || explicit }
    }

    /// Candidates for `prefix` (after `qualifier.` when given).
    fn sql_complete_items(&mut self, tab: TabId, text: &str, at: (usize, usize), prefix: &str, qualifier: Option<&str>) -> (Vec<CompletionItem>, Option<String>) {
        let Some(path) = self.host.tab_path(tab) else { return (vec![], None) };
        // The caret as a byte offset into the text.
        let caret = text.split_inclusive('\n').take(at.0).map(str::len).sum::<usize>() + text.lines().nth(at.0).map(|l| l.chars().take(at.1).map(char::len_utf8).sum::<usize>()).unwrap_or(0);
        let conn = self.sql_conn_index(&path).and_then(|i| self.db.conns.get(i)).map(|c| (c.name.clone(), crate::db::dialect(c.kind)));
        let d = conn.as_ref().map(|c| c.1).unwrap_or(Dialect::Oracle);
        let stmt = crate::db::script_statement_at(&text, caret.min(text.len()), d).map(|s| s.text).unwrap_or_default();
        let lower = !prefix.is_empty() && prefix.chars().all(|c| !c.is_alphabetic() || c.is_lowercase());
        let case = |s: &str| if lower { s.to_lowercase() } else { s.to_string() };
        let p = prefix.to_ascii_uppercase();
        let mut out: Vec<(u8, CompletionItem)> = vec![];
        let add = |out: &mut Vec<(u8, CompletionItem)>, label: &str, kind: &'static str, detail: String| {
            let up = label.to_ascii_uppercase();
            let rank = if up.starts_with(&p) {
                0
            } else if !p.is_empty() && up.contains(&p) {
                1
            } else if p.is_empty() {
                0
            } else {
                return;
            };
            if out.iter().any(|(_, i)| i.label.eq_ignore_ascii_case(label)) {
                return;
            }
            out.push((rank, CompletionItem { label: label.to_string(), insert: case(label), kind, detail }));
        };
        let mut waiting = None;
        let objects: Vec<ObjectInfo> = conn.as_ref().and_then(|(n, _)| self.db.rt.get(n)).and_then(|r| r.objects.as_ref()).and_then(|o| o.as_ref().ok()).cloned().unwrap_or_default();
        let aliases = aliases(&stmt, d);
        // Columns of a table, loading them if needed.
        let columns_of = |app: &mut Cx<'_>, table: &str, out: &mut Vec<(u8, CompletionItem)>, waiting: &mut Option<String>| {
            let Some((cn, _)) = &conn else { return };
            let cols = app.db.rt.get(cn).and_then(|r| r.columns.get(&table.to_ascii_uppercase())).cloned();
            match cols {
                Some(cols) => {
                    for c in cols {
                        add(out, &c.name, "column", format!("{} · {}", c.type_name, table));
                    }
                }
                None => {
                    app.db_want_columns(cn, table);
                    *waiting = Some(table.to_string());
                }
            }
        };
        match qualifier {
            Some(q) => {
                let table = aliases.iter().find(|(a, _)| a.eq_ignore_ascii_case(q)).map(|(_, t)| t.clone()).or_else(|| objects.iter().find(|o| o.name.eq_ignore_ascii_case(q) && matches!(o.kind.as_str(), "table" | "view" | "materialized view")).map(|o| o.name.clone()));
                match table {
                    Some(tb) => columns_of(self, &tb, &mut out, &mut waiting),
                    None => {
                        // schema.<object> or a package: object names.
                        for o in &objects {
                            add(&mut out, &o.name, kind_label(&o.kind), o.kind.clone());
                        }
                    }
                }
            }
            None => {
                // Columns of the statement's tables first, then objects, then keywords.
                for (_, tb) in &aliases {
                    if objects.is_empty() || objects.iter().any(|o| o.name.eq_ignore_ascii_case(tb)) {
                        columns_of(self, tb, &mut out, &mut waiting);
                    }
                }
                for o in &objects {
                    add(&mut out, &o.name, kind_label(&o.kind), o.kind.clone());
                }
                for k in KEYWORDS {
                    add(&mut out, k, "keyword", String::new());
                }
            }
        }
        // Waiting only matters while nothing else matches yet.
        if !out.is_empty() && qualifier.is_none() {
            waiting = None;
        }
        out.sort_by(|a, b| a.0.cmp(&b.0).then(kind_order(a.1.kind).cmp(&kind_order(b.1.kind))).then(a.1.label.len().cmp(&b.1.label.len())).then(a.1.label.cmp(&b.1.label)));
        // Exactly what was typed is not worth suggesting.
        let items: Vec<CompletionItem> = out.into_iter().map(|(_, i)| i).filter(|i| !i.label.eq_ignore_ascii_case(prefix) || qualifier.is_some()).take(60).collect();
        (items, waiting)
    }

}

fn kind_label(k: &str) -> &'static str {
    match k {
        "table" => "table",
        "view" | "materialized view" => "view",
        "package" => "package",
        "procedure" => "procedure",
        "function" => "function",
        "sequence" => "sequence",
        "synonym" => "synonym",
        "trigger" => "trigger",
        _ => "object",
    }
}

fn kind_order(k: &str) -> u8 {
    match k {
        "column" => 0,
        "table" | "view" => 1,
        "package" | "procedure" | "function" => 2,
        "keyword" => 4,
        _ => 3,
    }
}

/// `alias → table` of a statement (`FROM orders o JOIN lines l`, `UPDATE stock s`);
/// a table without alias maps to itself.
pub(super) fn aliases(stmt: &str, d: Dialect) -> Vec<(String, String)> {
    let toks = lex::tokenize(stmt, d);
    let mut out = vec![];
    let stop = ["WHERE", "GROUP", "ORDER", "HAVING", "ON", "SET", "JOIN", "LEFT", "RIGHT", "INNER", "OUTER", "FULL", "CROSS", "UNION", "VALUES", "USING", "CONNECT", "START", "INTO", "SELECT", "LIMIT", "FETCH", "FOR", "WHEN", "NATURAL"];
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        let starts = ["FROM", "JOIN", "UPDATE", "INTO"].iter().any(|w| t.is(stmt, w));
        i += 1;
        if !starts {
            continue;
        }
        while let Some(n) = toks.get(i) {
            if !matches!(n.kind, Tok::Word | Tok::QuotedId) || stop.iter().any(|w| n.is(stmt, w)) {
                break;
            }
            let mut name = n.text(stmt).trim_matches(['"', '`']).to_string();
            i += 1;
            while toks.get(i).is_some_and(|x| x.is_op(stmt, ".")) && toks.get(i + 1).is_some() {
                name = toks[i + 1].text(stmt).trim_matches(['"', '`']).to_string();
                i += 2;
            }
            if toks.get(i).is_some_and(|x| x.is(stmt, "AS")) {
                i += 1;
            }
            let alias = match toks.get(i) {
                Some(a) if matches!(a.kind, Tok::Word | Tok::QuotedId) && !stop.iter().any(|w| a.is(stmt, w)) => {
                    i += 1;
                    a.text(stmt).trim_matches(['"', '`']).to_string()
                }
                _ => name.clone(),
            };
            out.push((alias, name));
            if toks.get(i).is_some_and(|x| x.is_op(stmt, ",")) {
                i += 1;
                continue;
            }
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn aliases_of_a_statement() {
        let a = super::aliases("SELECT o.id FROM shop.orders o, customers JOIN order_lines AS l ON l.order_id = o.id WHERE o.", super::Dialect::Oracle);
        assert_eq!(a, [("o".to_string(), "orders".to_string()), ("customers".into(), "customers".into()), ("l".into(), "order_lines".into())]);
        let u = super::aliases("UPDATE stock s SET s.qty = 1", super::Dialect::Oracle);
        assert_eq!(u, [("s".to_string(), "stock".to_string())]);
    }
}
