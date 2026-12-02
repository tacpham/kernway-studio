//! Values the simulator holds in variables, and a small **local** evaluator
//! for the expressions that do not need the database.
//!
//! Most PL/SQL expressions in real code are trivial (`v_count + 1`,
//! `v_status = 'NEW'`, `done`, `x IS NULL AND y > 0`). Evaluating those here
//! saves a round trip per step and lets control flow be unit-tested without a
//! database. Anything else — a function call, a date, decimals, `LIKE`,
//! `BETWEEN`, `CASE` — returns `None` and the engine asks the database, so the
//! server's own semantics always decide in the end.

use super::lex::{self, Dialect, Tok, Token};

#[derive(Clone, Debug, PartialEq, Default)]
pub enum V {
    #[default]
    Null,
    /// A number, as exact decimal text (`"12.50"`).
    Num(String),
    Str(String),
    Bool(bool),
    /// DATE / DATETIME, as text (`2026-11-27 10:15:00`).
    Date(String),
    /// A record (cursor row, `%ROWTYPE`): field name (upper case) and value.
    Rec(Vec<(String, V)>),
    /// A collection (`BULK COLLECT INTO`, nested table, VARRAY): elements
    /// from index 1.
    List(Vec<V>),
    /// An associative array (`TABLE OF … INDEX BY`): keys in their order
    /// (numbers by value, text by text), as PL/SQL iterates them.
    Map(Vec<(String, V)>),
}

impl V {
    pub fn num(n: impl ToString) -> V {
        V::Num(n.to_string())
    }
    pub fn is_null(&self) -> bool {
        // Oracle: '' is NULL.
        matches!(self, V::Null) || matches!(self, V::Str(s) if s.is_empty())
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            V::Num(s) | V::Str(s) => s.trim().parse().ok(),
            V::Bool(b) => Some(*b as i32 as f64),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            V::Num(s) | V::Str(s) => s.trim().parse().ok().or_else(|| s.trim().parse::<f64>().ok().filter(|f| f.fract() == 0.0).map(|f| f as i64)),
            V::Bool(b) => Some(*b as i64),
            _ => None,
        }
    }
    /// Truthiness for conditions: `None` = NULL (not true).
    pub fn truth(&self) -> Option<bool> {
        match self {
            V::Null => None,
            V::Bool(b) => Some(*b),
            V::Num(_) => self.as_f64().map(|f| f != 0.0),
            V::Str(s) if s.is_empty() => None,
            V::Str(s) => s.trim().parse::<f64>().ok().map(|f| f != 0.0),
            _ => None,
        }
    }
    /// As shown in the Variables view.
    pub fn display(&self) -> String {
        match self {
            V::Null => "NULL".into(),
            V::Num(s) => s.clone(),
            V::Str(s) => format!("'{}'", s.replace('\'', "''")),
            V::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
            V::Date(s) => s.clone(),
            V::Rec(f) => format!("{{{}}}", f.iter().map(|(k, v)| format!("{}: {}", k.to_ascii_lowercase(), v.display())).collect::<Vec<_>>().join(", ")),
            // The elements themselves, as every language shows a list (the first 10).
            V::List(l) => {
                let shown: Vec<String> = l.iter().take(10).map(V::display).collect();
                format!("[{}{}]", shown.join(", "), if l.len() > 10 { ", …" } else { "" })
            }
            V::Map(m) => {
                let shown: Vec<String> = m.iter().take(10).map(|(k, v)| format!("{} => {}", key_display(k), v.display())).collect();
                format!("{{{}{}}}", shown.join(", "), if m.len() > 10 { ", …" } else { "" })
            }
        }
    }
    /// As Oracle turns a value into text (`||`, DBMS_OUTPUT): a number
    /// without its leading zero — `.3333`, `-.5`.
    pub fn oracle_text(&self) -> String {
        match self {
            V::Num(n) => {
                let (sign, digits) = n.strip_prefix('-').map(|d| ("-", d)).unwrap_or(("", n.as_str()));
                match digits.strip_prefix("0.") {
                    Some(frac) => format!("{sign}.{frac}"),
                    None => n.clone(),
                }
            }
            other => other.text(),
        }
    }

    /// Plain text (no quotes) for messages and tables.
    pub fn text(&self) -> String {
        match self {
            V::Null => "NULL".into(),
            V::Str(s) | V::Num(s) | V::Date(s) => s.clone(),
            other => other.display(),
        }
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            V::Null => "null",
            V::Num(_) => "number",
            V::Str(_) => "text",
            V::Bool(_) => "boolean",
            V::Date(_) => "date",
            V::Rec(_) => "record",
            V::List(_) => "collection",
            V::Map(_) => "associative array",
        }
    }
    /// A record field (case-insensitive).
    pub fn field(&self, name: &str) -> Option<&V> {
        match self {
            V::Rec(f) => f.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn field_mut(&mut self, name: &str) -> Option<&mut V> {
        match self {
            V::Rec(f) => f.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// An associative array's key as PL/SQL writes it: `'tea'`, `7`.
pub fn key_display(k: &str) -> String {
    if k.parse::<f64>().is_ok() { k.to_string() } else { format!("'{}'", k.replace('\'', "''")) }
}

/// Where `key` goes among an associative array's sorted keys.
pub fn key_order(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
        _ => a.cmp(b),
    }
}

/// Evaluate `expr` locally, looking names up with `lookup` (which also
/// resolves `rec.field`, `SQL%ROWCOUNT`… — whatever the engine knows).
/// `None` = not something this evaluator handles; ask the database.
pub fn eval_local(expr: &str, dialect: Dialect, lookup: &dyn Fn(&str) -> Option<V>) -> Option<V> {
    let toks = lex::tokenize(expr, dialect);
    if toks.is_empty() {
        return None;
    }
    let mut p = Ev { src: expr, t: &toks, i: 0, d: dialect, lookup };
    let v = p.or()?;
    (p.i == toks.len()).then_some(v)
}

struct Ev<'a> {
    src: &'a str,
    t: &'a [Token],
    i: usize,
    d: Dialect,
    lookup: &'a dyn Fn(&str) -> Option<V>,
}

impl Ev<'_> {
    fn is(&self, w: &str) -> bool {
        self.t.get(self.i).is_some_and(|t| t.is(self.src, w))
    }
    fn op(&self, o: &str) -> bool {
        self.t.get(self.i).is_some_and(|t| t.is_op(self.src, o))
    }
    fn or(&mut self) -> Option<V> {
        let mut l = self.and()?;
        while self.is("OR") || (self.d == Dialect::MySql && self.op("||")) {
            self.i += 1;
            let r = self.and()?;
            l = match (l.truth(), r.truth()) {
                (Some(true), _) | (_, Some(true)) => V::Bool(true),
                (Some(false), Some(false)) => V::Bool(false),
                _ => V::Null,
            };
        }
        Some(l)
    }
    fn and(&mut self) -> Option<V> {
        let mut l = self.not()?;
        while self.is("AND") || (self.d == Dialect::MySql && self.op("&&")) {
            self.i += 1;
            let r = self.not()?;
            l = match (l.truth(), r.truth()) {
                (Some(false), _) | (_, Some(false)) => V::Bool(false),
                (Some(true), Some(true)) => V::Bool(true),
                _ => V::Null,
            };
        }
        Some(l)
    }
    fn not(&mut self) -> Option<V> {
        if self.is("NOT") || (self.d == Dialect::MySql && self.op("!")) {
            self.i += 1;
            let v = self.not()?;
            return Some(match v.truth() {
                Some(b) => V::Bool(!b),
                None => V::Null,
            });
        }
        self.cmp()
    }
    fn cmp(&mut self) -> Option<V> {
        let l = self.concat()?;
        if self.is("IS") {
            self.i += 1;
            let neg = if self.is("NOT") {
                self.i += 1;
                true
            } else {
                false
            };
            if !self.is("NULL") {
                return None;
            }
            self.i += 1;
            return Some(V::Bool(l.is_null() != neg));
        }
        let Some(op) = ["=", "<>", "!=", "<", ">", "<=", ">="].into_iter().find(|o| self.op(o)) else { return Some(l) };
        self.i += 1;
        let r = self.concat()?;
        if l.is_null() || r.is_null() {
            return Some(V::Null);
        }
        let ord = match (&l, &r) {
            (V::Bool(a), V::Bool(b)) => a.cmp(b),
            // MySQL's default collation (utf8mb4_0900_ai_ci) ignores case.
            (V::Str(a), V::Str(b)) if self.d == Dialect::MySql => a.to_lowercase().cmp(&b.to_lowercase()),
            (V::Str(a), V::Str(b)) => a.cmp(b),
            (V::Date(a), V::Date(b)) => a.cmp(b),
            (V::Num(_) | V::Bool(_), _) | (_, V::Num(_) | V::Bool(_)) => l.as_f64()?.partial_cmp(&r.as_f64()?)?,
            _ => return None,
        };
        use std::cmp::Ordering::*;
        Some(V::Bool(match op {
            "=" => ord == Equal,
            "<>" | "!=" => ord != Equal,
            "<" => ord == Less,
            ">" => ord == Greater,
            "<=" => ord != Greater,
            _ => ord != Less,
        }))
    }
    fn concat(&mut self) -> Option<V> {
        let mut l = self.add()?;
        while self.d == Dialect::Oracle && self.op("||") {
            self.i += 1;
            let r = self.add()?;
            let s = |v: &V| if v.is_null() { String::new() } else { v.oracle_text() };
            l = V::Str(format!("{}{}", s(&l), s(&r)));
        }
        Some(l)
    }
    fn add(&mut self) -> Option<V> {
        let mut l = self.mul()?;
        while self.op("+") || self.op("-") {
            let plus = self.op("+");
            self.i += 1;
            let r = self.mul()?;
            l = arith(&l, &r, if plus { '+' } else { '-' })?;
        }
        Some(l)
    }
    fn mul(&mut self) -> Option<V> {
        let mut l = self.unary()?;
        while self.op("*") {
            self.i += 1;
            let r = self.unary()?;
            l = arith(&l, &r, '*')?;
        }
        Some(l)
    }
    fn unary(&mut self) -> Option<V> {
        if self.op("-") {
            self.i += 1;
            let v = self.unary()?;
            return arith(&V::num(0), &v, '-');
        }
        if self.op("+") {
            self.i += 1;
            return self.unary();
        }
        self.atom()
    }
    fn atom(&mut self) -> Option<V> {
        let t = *self.t.get(self.i)?;
        match t.kind {
            Tok::Number => {
                self.i += 1;
                let s = t.text(self.src);
                // Integers and plain decimals only (no 1e3 / 2.5f / 1.0d).
                (s.chars().all(|c| c.is_ascii_digit() || c == '.')).then(|| V::Num(normalize_num(s)))
            }
            Tok::Str => {
                let s = t.text(self.src);
                if !s.starts_with('\'') {
                    return None; // q'…', N'…', X'…' → database
                }
                self.i += 1;
                let inner = &s[1..s.len() - 1];
                Some(V::Str(if self.d == Dialect::MySql { inner.replace("\\'", "'").replace("''", "'") } else { inner.replace("''", "'") }))
            }
            Tok::Op if t.is_op(self.src, "(") => {
                self.i += 1;
                let v = self.or()?;
                if !self.op(")") {
                    return None;
                }
                self.i += 1;
                Some(v)
            }
            Tok::Word | Tok::QuotedId => {
                let w = t.text(self.src);
                if w.eq_ignore_ascii_case("NULL") {
                    self.i += 1;
                    return Some(V::Null);
                }
                if w.eq_ignore_ascii_case("TRUE") || w.eq_ignore_ascii_case("FALSE") {
                    self.i += 1;
                    return Some(V::Bool(w.eq_ignore_ascii_case("TRUE")));
                }
                // name, name.field, name%ATTR — but not a call.
                let mut j = self.i + 1;
                let mut name = w.to_string();
                while j + 1 < self.t.len() && (self.t[j].is_op(self.src, ".") || self.t[j].is_op(self.src, "%")) && matches!(self.t[j + 1].kind, Tok::Word | Tok::QuotedId) {
                    name.push_str(self.t[j].text(self.src));
                    name.push_str(self.t[j + 1].text(self.src));
                    j += 2;
                }
                if self.t.get(j).is_some_and(|t| t.is_op(self.src, "(")) {
                    return None;
                }
                let v = (self.lookup)(&name)?;
                self.i = j;
                Some(v)
            }
            _ => None,
        }
    }
}

fn normalize_num(s: &str) -> String {
    let s = s.trim_start_matches('+');
    if s.contains('.') {
        let t = s.trim_end_matches('0').trim_end_matches('.');
        let t = if t.starts_with('.') { format!("0{t}") } else { t.to_string() };
        if t.is_empty() { "0".into() } else { t }
    } else {
        let t = s.trim_start_matches('0');
        if t.is_empty() { "0".into() } else { t.to_string() }
    }
}

/// Integer arithmetic exactly; anything with a fraction → `None` (the
/// database does decimals exactly, f64 would not).
fn arith(l: &V, r: &V, op: char) -> Option<V> {
    if l.is_null() || r.is_null() {
        return Some(V::Null);
    }
    if matches!(l, V::Date(_)) || matches!(r, V::Date(_)) {
        return None;
    }
    let a: i64 = match l {
        V::Num(s) | V::Str(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    let b: i64 = match r {
        V::Num(s) | V::Str(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    let v = match op {
        '+' => a.checked_add(b)?,
        '-' => a.checked_sub(b)?,
        _ => a.checked_mul(b)?,
    };
    Some(V::Num(v.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(e: &str) -> Option<V> {
        let look = |n: &str| match n.to_ascii_uppercase().as_str() {
            "X" => Some(V::num(5)),
            "S" => Some(V::Str("NEW".into())),
            "N" => Some(V::Null),
            "DONE" => Some(V::Bool(true)),
            "R.QTY" => Some(V::num(3)),
            "SQL%ROWCOUNT" => Some(V::num(2)),
            _ => None,
        };
        eval_local(e, Dialect::Oracle, &look)
    }

    #[test]
    fn local_expressions() {
        assert_eq!(ev("x + 1"), Some(V::num(6)));
        assert_eq!(ev("x * (2 - 3)"), Some(V::num(-5)));
        assert_eq!(ev("s = 'NEW' AND x > 4"), Some(V::Bool(true)));
        assert_eq!(ev("n > 1"), Some(V::Null));
        assert_eq!(ev("n IS NULL"), Some(V::Bool(true)));
        assert_eq!(ev("NOT done OR n = 1"), Some(V::Null));
        assert_eq!(ev("n = 1 OR done"), Some(V::Bool(true)));
        assert_eq!(ev("'a' || n || x"), Some(V::Str("a5".into())));
        assert_eq!(ev("r.qty + SQL%ROWCOUNT"), Some(V::num(5)));
        assert_eq!(ev("x / 2"), None, "division → database");
        assert_eq!(ev("NVL(n, 0)"), None, "calls → database");
        assert_eq!(ev("unknown + 1"), None);
        assert_eq!(ev("1.50 + 1"), None, "decimals → database");
        assert_eq!(ev("1.50"), Some(V::num("1.5")));
    }

    #[test]
    fn mysql_operators() {
        let look = |_: &str| None;
        assert_eq!(eval_local("1 = 1 && !(2 = 3)", Dialect::MySql, &look), Some(V::Bool(true)));
    }
}
