//! Recursive-descent parser for Oracle PL/SQL and MySQL stored programs.
//!
//! It understands control flow, declarations and statement boundaries; it
//! does **not** parse expressions or SQL — those stay source text, evaluated
//! by the database. That keeps the parser small and tolerant: an unknown
//! statement becomes [`StmtKind::Other`] instead of an error, so one exotic
//! construct does not hide the rest of a package.
//!
//! Entry point: [`parse`] → every unit in a file (an Oracle script may hold
//! several `CREATE …` units separated by `/`; a MySQL script uses
//! `DELIMITER $$`).

use super::ast::*;
use super::lex::{self, Dialect, Tok, Token};

#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub line: u32,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

type R<T> = Result<T, ParseError>;

/// Words that end a statement list.
const LIST_END: &[&str] = &["END", "ELSE", "ELSIF", "ELSEIF", "WHEN", "EXCEPTION", "UNTIL"];

/// Parse a whole file into its units.
pub fn parse(src: &str, dialect: Dialect) -> R<Vec<Unit>> {
    let cleaned;
    let src = if dialect == Dialect::MySql {
        cleaned = blank_delimiters(src);
        cleaned.as_str()
    } else {
        src
    };
    let toks = lex::tokenize(src, dialect);
    let mut p = P { src, t: toks, i: 0, d: dialect };
    let mut units = Vec::new();
    let mut loose: Vec<Stmt> = Vec::new();
    while !p.eof() {
        // `/` alone ends an Oracle unit; stray `;` between statements.
        if p.op("/") || p.op(";") {
            p.i += 1;
            continue;
        }
        let save = p.i;
        p.eat_create_prefix();
        if p.is("PACKAGE") || p.is("PROCEDURE") || p.is("FUNCTION") || p.is("TRIGGER") {
            flush_script(&mut loose, &mut units);
            units.push(p.unit()?);
            continue;
        }
        p.i = save;
        if p.is("DECLARE") || p.is("BEGIN") {
            flush_script(&mut loose, &mut units);
            let line = p.line();
            let block = p.block(None)?;
            p.eat_op(";");
            let end_line = block.end_line;
            units.push(Unit { kind: UnitKind::Anonymous, owner: None, name: "anonymous block".into(), decls: vec![], subs: vec![], body: Some(block), line, end_line });
            continue;
        }
        loose.push(p.stmt()?);
    }
    flush_script(&mut loose, &mut units);
    Ok(units)
}

fn flush_script(loose: &mut Vec<Stmt>, units: &mut Vec<Unit>) {
    if loose.is_empty() {
        return;
    }
    let body = std::mem::take(loose);
    let (line, end_line) = (body[0].line, body.last().unwrap().end_line);
    units.push(Unit {
        kind: UnitKind::Script,
        owner: None,
        name: "script".into(),
        decls: vec![],
        subs: vec![],
        body: Some(Block { body, line, end_line, ..Default::default() }),
        line,
        end_line,
    });
}

/// MySQL clients' `DELIMITER $$` lines (and the custom delimiter after each
/// `END`) are client syntax, not SQL: blank them, keeping byte offsets and
/// line numbers intact.
fn blank_delimiters(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut delim: Option<String> = None;
    for line in src.split_inclusive('\n') {
        let t = line.trim_start();
        if t.len() >= 9 && t[..9].eq_ignore_ascii_case("DELIMITER") {
            let d = t[9..].trim();
            delim = (!d.is_empty() && d != ";").then(|| d.to_string());
            out.extend(line.chars().map(|c| if c == '\n' { '\n' } else { ' ' }));
            continue;
        }
        match &delim {
            Some(d) => {
                // Replace the delimiter (outside strings — rare in practice) by `;`
                // padded to the same length.
                let pad = format!(";{}", " ".repeat(d.len().saturating_sub(1)));
                out.push_str(&line.replace(d.as_str(), &pad));
            }
            None => out.push_str(line),
        }
    }
    out
}

struct P<'s> {
    src: &'s str,
    t: Vec<Token>,
    i: usize,
    d: Dialect,
}

impl<'s> P<'s> {
    fn eof(&self) -> bool {
        self.i >= self.t.len()
    }
    fn tok(&self, k: usize) -> Option<&Token> {
        self.t.get(self.i + k)
    }
    fn is(&self, w: &str) -> bool {
        self.tok(0).is_some_and(|t| t.is(self.src, w))
    }
    fn is_at(&self, k: usize, w: &str) -> bool {
        self.tok(k).is_some_and(|t| t.is(self.src, w))
    }
    fn op(&self, o: &str) -> bool {
        self.tok(0).is_some_and(|t| t.is_op(self.src, o))
    }
    fn op_at(&self, k: usize, o: &str) -> bool {
        self.tok(k).is_some_and(|t| t.is_op(self.src, o))
    }
    fn eat(&mut self, w: &str) -> bool {
        if self.is(w) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn eat_op(&mut self, o: &str) -> bool {
        if self.op(o) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn line(&self) -> u32 {
        self.tok(0).or(self.t.last()).map(|t| t.line).unwrap_or(1)
    }
    fn prev_line(&self) -> u32 {
        self.i.checked_sub(1).and_then(|k| self.t.get(k)).map(|t| t.line).unwrap_or(1)
    }
    fn err<T>(&self, msg: impl Into<String>) -> R<T> {
        let near = self.tok(0).map(|t| format!(" near `{}`", t.text(self.src))).unwrap_or_else(|| " at end of input".into());
        Err(ParseError { line: self.line(), message: format!("{}{near}", msg.into()) })
    }
    fn expect(&mut self, w: &str) -> R<()> {
        if self.eat(w) { Ok(()) } else { self.err(format!("expected {w}")) }
    }
    fn expect_op(&mut self, o: &str) -> R<()> {
        if self.eat_op(o) { Ok(()) } else { self.err(format!("expected `{o}`")) }
    }
    /// An identifier, possibly dotted (`schema.pkg.name`), as written.
    fn name(&mut self) -> R<String> {
        let mut parts = vec![];
        loop {
            match self.tok(0) {
                Some(t) if matches!(t.kind, Tok::Word | Tok::QuotedId) => {
                    parts.push(lex::ident(self.src, t, self.d));
                    self.i += 1;
                }
                _ => return self.err("expected a name"),
            }
            if self.op(".") && self.tok(1).is_some_and(|t| matches!(t.kind, Tok::Word | Tok::QuotedId)) {
                self.i += 1;
                continue;
            }
            return Ok(parts.join("."));
        }
    }
    /// Source text from token `from` up to (not including) token `to`.
    fn slice(&self, from: usize, to: usize) -> String {
        if from >= to || from >= self.t.len() {
            return String::new();
        }
        let a = self.t[from].start;
        let b = self.t[to - 1].end;
        self.src[a..b].trim().to_string()
    }

    /// Advance to the first token at nesting depth 0 for which `stop` holds
    /// (or end of input); `(`/`)` and `CASE`/`END` nest. Returns the text
    /// skipped.
    fn text_until(&mut self, stop: &dyn Fn(&P) -> bool) -> String {
        let from = self.i;
        let mut depth = 0i32;
        while !self.eof() {
            if depth == 0 && stop(self) {
                break;
            }
            let t = self.t[self.i];
            if t.is_op(self.src, "(") || t.is(self.src, "CASE") {
                depth += 1;
            } else if t.is_op(self.src, ")") {
                depth -= 1;
            } else if t.is(self.src, "END") && depth > 0 {
                // `END CASE` (statement form) is not ours; plain END closes a CASE expression.
                depth -= 1;
            }
            self.i += 1;
        }
        self.slice(from, self.i)
    }
    fn until_semi(&mut self) -> String {
        let s = self.text_until(&|p| p.op(";"));
        self.eat_op(";");
        s
    }
    fn until_word(&mut self, w: &'static str) -> String {
        self.text_until(&move |p| p.is(w) || p.op(";"))
    }

    /// `CREATE [OR REPLACE] [EDITIONABLE | NONEDITIONABLE] [DEFINER = x]`.
    fn eat_create_prefix(&mut self) {
        if !self.eat("CREATE") {
            return;
        }
        if self.eat("OR") {
            self.eat("REPLACE");
        }
        self.eat("EDITIONABLE");
        self.eat("NONEDITIONABLE");
        if self.is("DEFINER") {
            self.i += 1;
            self.eat_op("=");
            // user@host (or CURRENT_USER)
            while !self.eof() && !self.is("PROCEDURE") && !self.is("FUNCTION") && !self.is("TRIGGER") && !self.is("PACKAGE") {
                self.i += 1;
            }
        }
    }

    fn unit(&mut self) -> R<Unit> {
        let line = self.line();
        if self.eat("PACKAGE") {
            let body = self.eat("BODY");
            let full = self.name()?;
            let (owner, name) = split_owner(&full);
            // AUTHID / ACCESSIBLE BY … before IS/AS
            self.text_until(&|p| p.is("IS") || p.is("AS"));
            if !(self.eat("IS") || self.eat("AS")) {
                return self.err("expected IS or AS");
            }
            let mut decls = Vec::new();
            let mut subs = Vec::new();
            self.decls(&mut decls, &mut subs)?;
            let init = if self.is("BEGIN") {
                let bl = self.line();
                self.i += 1;
                let body = self.stmts()?;
                let handlers = if self.eat("EXCEPTION") { self.handlers()? } else { vec![] };
                Some(Block { body, handlers, line: bl, end_line: self.line(), ..Default::default() })
            } else {
                None
            };
            self.expect("END")?;
            self.end_label();
            let end_line = self.prev_line();
            self.eat_op(";");
            return Ok(Unit { kind: if body { UnitKind::PackageBody } else { UnitKind::PackageSpec }, owner, name, decls, subs, body: init, line, end_line });
        }
        if self.is("PROCEDURE") || self.is("FUNCTION") {
            let sub = self.sub()?;
            let (owner, name) = split_owner(&sub.name);
            let kind = if sub.kind == SubKind::Function { UnitKind::Function } else { UnitKind::Procedure };
            let (l, e) = (sub.line, sub.end_line);
            let sub = Sub { name: name.clone(), ..sub };
            self.eat_op(";");
            return Ok(Unit { kind, owner, name, decls: vec![], subs: vec![sub], body: None, line: l.min(line), end_line: e });
        }
        if self.eat("TRIGGER") {
            let full = self.name()?;
            let (owner, name) = split_owner(&full);
            // Header (BEFORE INSERT ON t FOR EACH ROW …) up to the body.
            self.text_until(&|p| p.is("DECLARE") || p.is("BEGIN") || p.is("COMPOUND"));
            let block = if self.is("DECLARE") || self.is("BEGIN") { Some(self.block(None)?) } else { None };
            let end_line = self.prev_line();
            self.eat_op(";");
            return Ok(Unit { kind: UnitKind::Trigger, owner, name, decls: vec![], subs: vec![], body: block, line, end_line });
        }
        self.err("expected PACKAGE, PROCEDURE, FUNCTION or TRIGGER")
    }

    /// After `END`: an optional label / unit name. Only taken when it is
    /// followed by `;` or the end of input, so `END\nCREATE …` (MySQL with a
    /// blanked delimiter) does not swallow the next keyword.
    fn end_label(&mut self) {
        if self.tok(0).is_some_and(|t| matches!(t.kind, Tok::Word | Tok::QuotedId))
            && !LIST_END.iter().any(|w| self.is(w))
            && (self.tok(1).is_none() || self.op_at(1, ";") || self.op_at(1, "/"))
        {
            self.i += 1;
        }
    }

    /// `PROCEDURE name (params) IS|AS decls BEGIN … END;` (Oracle) or
    /// `PROCEDURE name (params) characteristics body` (MySQL); also FUNCTION.
    fn sub(&mut self) -> R<Sub> {
        let line = self.line();
        let kind = if self.eat("PROCEDURE") {
            SubKind::Procedure
        } else {
            self.expect("FUNCTION")?;
            SubKind::Function
        };
        let name = self.name()?;
        let params = if self.op("(") { self.params()? } else { vec![] };
        let mut returns = None;
        if kind == SubKind::Function && (self.eat("RETURN") || self.eat("RETURNS")) {
            let t = self.text_until(&|p| {
                p.op(";") || p.is("IS") || p.is("AS") || p.is("BEGIN") || p.is("DETERMINISTIC") || p.is("PIPELINED") || p.is("RESULT_CACHE") || p.is("PARALLEL_ENABLE") || p.is("AUTHID") || p.is("READS") || p.is("NO") || p.is("CONTAINS") || p.is("MODIFIES") || p.is("SQL") || p.is("COMMENT") || p.is("LANGUAGE") || p.is("NOT") || p.is("RETURN")
            });
            returns = Some(t);
        }
        // Characteristics (MySQL) / AUTHID, ACCESSIBLE BY, DETERMINISTIC… (Oracle).
        let header_end = |p: &P| p.op(";") || p.is("IS") || p.is("AS") || p.is("BEGIN") || p.is("DECLARE") || is_stmt_start(p);
        while !self.eof() && !header_end(self) {
            if self.is("COMMENT") {
                self.i += 2;
                continue;
            }
            self.i += 1;
        }
        if self.op(";") {
            // Forward declaration / package spec entry.
            return Ok(Sub { kind, name, params, returns, block: None, line, end_line: self.line() });
        }
        let block = if self.eat("IS") || self.eat("AS") {
            if self.is("LANGUAGE") || self.is("EXTERNAL") {
                self.until_semi();
                return Ok(Sub { kind, name, params, returns, block: None, line, end_line: self.prev_line() });
            }
            let bl = self.line();
            let mut decls = Vec::new();
            let mut subs = Vec::new();
            self.decls(&mut decls, &mut subs)?;
            decls.extend(subs.into_iter().map(Decl::Sub));
            self.expect("BEGIN")?;
            let body = self.stmts()?;
            let handlers = if self.eat("EXCEPTION") { self.handlers()? } else { vec![] };
            self.expect("END")?;
            self.end_label();
            Block { label: None, decls, body, handlers, line: bl, end_line: self.prev_line() }
        } else if self.is("BEGIN") || (self.d == Dialect::MySql && (self.tok(0).is_some_and(|t| t.kind == Tok::Word) && self.op_at(1, ":"))) {
            self.block(None)?
        } else {
            // MySQL: a single-statement body (`RETURN x;`, `UPDATE …;`).
            let s = self.stmt()?;
            Block { line: s.line, end_line: s.end_line, body: vec![s], ..Default::default() }
        };
        let end_line = block.end_line;
        Ok(Sub { kind, name, params, returns, block: Some(block), line, end_line })
    }

    fn params(&mut self) -> R<Vec<Param>> {
        self.expect_op("(")?;
        let mut out = vec![];
        if self.eat_op(")") {
            return Ok(out);
        }
        loop {
            let mut mode = Mode::In;
            // MySQL puts the mode first.
            if self.d == Dialect::MySql {
                if self.eat("INOUT") {
                    mode = Mode::InOut;
                } else if self.eat("OUT") {
                    mode = Mode::Out;
                } else {
                    self.eat("IN");
                }
            }
            let name = self.name()?;
            if self.d == Dialect::Oracle {
                if self.eat("IN") {
                    mode = if self.eat("OUT") { Mode::InOut } else { Mode::In };
                } else if self.eat("OUT") {
                    mode = Mode::Out;
                }
                self.eat("NOCOPY");
            }
            let ty = self.text_until(&|p| p.op(",") || p.op(")") || p.op(":=") || p.is("DEFAULT"));
            let default = if self.eat_op(":=") || self.eat("DEFAULT") { Some(self.text_until(&|p| p.op(",") || p.op(")"))) } else { None };
            out.push(Param { name, mode, ty, default });
            if self.eat_op(",") {
                continue;
            }
            self.expect_op(")")?;
            return Ok(out);
        }
    }

    /// Oracle declarative section (until BEGIN / END), or a run of MySQL
    /// `DECLARE …;` items.
    fn decls(&mut self, decls: &mut Vec<Decl>, subs: &mut Vec<Sub>) -> R<()> {
        loop {
            if self.eof() || self.is("BEGIN") || self.is("END") {
                return Ok(());
            }
            let line = self.line();
            if self.d == Dialect::MySql && !self.eat("DECLARE") {
                return Ok(());
            }
            if self.is("PROCEDURE") || self.is("FUNCTION") {
                let s = self.sub()?;
                self.eat_op(";");
                subs.push(s);
                continue;
            }
            if self.d == Dialect::MySql && (self.is("CONTINUE") || self.is("EXIT") || self.is("UNDO")) && self.is_at(1, "HANDLER") {
                let continue_ = self.is("CONTINUE");
                self.i += 2;
                self.expect("FOR")?;
                let mut conditions = vec![];
                loop {
                    let c = self.text_until(&|p| p.op(",") || is_stmt_start(p) || p.is("BEGIN") || p.op(";"));
                    conditions.push(c.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase());
                    if !self.eat_op(",") {
                        break;
                    }
                }
                let s = self.stmt()?;
                decls.push(Decl::Handler(Handler { conditions, body: vec![s], continue_, line }));
                continue;
            }
            if self.eat("CURSOR") {
                let name = self.name()?;
                let params = if self.op("(") { self.params()? } else { vec![] };
                if self.eat("RETURN") {
                    self.text_until(&|p| p.is("IS") || p.op(";"));
                }
                if self.eat("IS") || self.eat("FOR") {
                    let query = self.until_semi();
                    decls.push(Decl::Cursor { name, params, query, line });
                } else {
                    self.until_semi();
                }
                continue;
            }
            if self.is("TYPE") || self.is("SUBTYPE") || self.is("PRAGMA") {
                let text = self.until_semi();
                decls.push(Decl::Other { text, line });
                continue;
            }
            // MySQL `DECLARE name CONDITION FOR …`, `DECLARE c CURSOR FOR …`
            if self.d == Dialect::MySql && self.is_at(1, "CONDITION") {
                let text = self.until_semi();
                decls.push(Decl::Other { text, line });
                continue;
            }
            if self.d == Dialect::MySql && self.is_at(1, "CURSOR") && self.is_at(2, "FOR") {
                let name = self.name()?;
                self.i += 2;
                let query = self.until_semi();
                decls.push(Decl::Cursor { name, params: vec![], query, line });
                continue;
            }
            // Variables: Oracle `a [CONSTANT] t [NOT NULL] [:= e];`,
            // `e EXCEPTION;` — MySQL `a, b INT DEFAULT 0;`.
            let mut names = vec![self.name()?];
            while self.d == Dialect::MySql && self.eat_op(",") {
                names.push(self.name()?);
            }
            if self.eat("EXCEPTION") {
                self.eat_op(";");
                decls.push(Decl::Exception { name: names.remove(0), line });
                continue;
            }
            let constant = self.eat("CONSTANT");
            let ty = self.text_until(&|p| p.op(";") || p.op(":=") || p.is("DEFAULT") || (p.is("NOT") && p.is_at(1, "NULL")));
            if self.is("NOT") {
                self.i += 2;
            }
            let default = if self.eat_op(":=") || self.eat("DEFAULT") { Some(self.until_semi()) } else {
                self.eat_op(";");
                None
            };
            for name in names {
                decls.push(Decl::Var { name, ty: ty.clone(), constant, default: default.clone(), line });
            }
        }
    }

    /// `[DECLARE decls] BEGIN stmts [EXCEPTION handlers] END [label]`
    /// (Oracle) or `BEGIN [DECLARE …;]* stmts END [label]` (MySQL).
    fn block(&mut self, label: Option<String>) -> R<Block> {
        let line = self.line();
        let mut decls = Vec::new();
        let mut subs = Vec::new();
        if self.d == Dialect::Oracle && self.eat("DECLARE") {
            self.decls(&mut decls, &mut subs)?;
        }
        self.expect("BEGIN")?;
        if self.d == Dialect::MySql {
            // NOT ATOMIC
            if self.is("NOT") && self.is_at(1, "ATOMIC") {
                self.i += 2;
            }
            self.decls(&mut decls, &mut subs)?;
        }
        decls.extend(subs.into_iter().map(Decl::Sub));
        let body = self.stmts()?;
        let handlers = if self.eat("EXCEPTION") { self.handlers()? } else { vec![] };
        self.expect("END")?;
        self.end_label();
        Ok(Block { label, decls, body, handlers, line, end_line: self.prev_line() })
    }

    fn handlers(&mut self) -> R<Vec<Handler>> {
        let mut out = vec![];
        while self.is("WHEN") {
            let line = self.line();
            self.i += 1;
            let cond = self.until_word("THEN");
            self.expect("THEN")?;
            let conditions = cond.split(|c: char| c.is_whitespace()).filter(|w| !w.is_empty() && !w.eq_ignore_ascii_case("OR")).map(|w| w.to_ascii_uppercase()).collect();
            let body = self.stmts()?;
            out.push(Handler { conditions, body, continue_: false, line });
        }
        Ok(out)
    }

    fn stmts(&mut self) -> R<Vec<Stmt>> {
        let mut out = vec![];
        while !self.eof() && !LIST_END.iter().any(|w| self.is(w)) {
            if self.eat_op(";") {
                continue;
            }
            out.push(self.stmt()?);
        }
        Ok(out)
    }

    fn stmt(&mut self) -> R<Stmt> {
        let mut label = self.label();
        // `<<label>>` before an ordinary statement (a GOTO target): dropped.
        if label.is_some() && self.d == Dialect::Oracle && !(self.is("LOOP") || self.is("WHILE") || self.is("FOR") || self.is("BEGIN") || self.is("DECLARE")) {
            label = None;
        }
        let line = self.line();
        let kind = self.stmt_kind(label)?;
        Ok(Stmt { line, end_line: self.prev_line().max(line), kind })
    }

    fn label(&mut self) -> Option<String> {
        // Oracle <<label>>
        if self.op("<<") {
            self.i += 1;
            let l = self.name().ok();
            self.eat_op(">>");
            return l;
        }
        // MySQL label:
        if self.d == Dialect::MySql && self.tok(0).is_some_and(|t| t.kind == Tok::Word) && self.op_at(1, ":") && !self.op_at(1, ":=") {
            let l = self.name().ok();
            self.eat_op(":");
            return l;
        }
        None
    }

    fn stmt_kind(&mut self, label: Option<String>) -> R<StmtKind> {
        let Some(t) = self.tok(0).copied() else { return self.err("unexpected end of input") };
        let w = if t.kind == Tok::Word { t.text(self.src).to_ascii_uppercase() } else { String::new() };
        match w.as_str() {
            "NULL" if self.op_at(1, ";") => {
                self.i += 2;
                Ok(StmtKind::Null)
            }
            "IF" => self.if_stmt(),
            "CASE" => self.case_stmt(),
            "LOOP" => {
                self.i += 1;
                let body = self.stmts()?;
                self.expect("END")?;
                self.expect("LOOP")?;
                self.end_label();
                self.eat_op(";");
                Ok(StmtKind::Loop { label, body })
            }
            "WHILE" => {
                self.i += 1;
                let cond = self.text_until(&|p| p.is("LOOP") || p.is("DO"));
                let closer = if self.eat("DO") { "WHILE" } else {
                    self.expect("LOOP")?;
                    "LOOP"
                };
                let body = self.stmts()?;
                self.expect("END")?;
                self.expect(closer)?;
                self.end_label();
                self.eat_op(";");
                Ok(StmtKind::While { label, cond, body })
            }
            "REPEAT" => {
                self.i += 1;
                let body = self.stmts()?;
                self.expect("UNTIL")?;
                let until = self.text_until(&|p| p.is("END"));
                self.expect("END")?;
                self.expect("REPEAT")?;
                self.end_label();
                self.eat_op(";");
                Ok(StmtKind::Repeat { label, body, until })
            }
            "FOR" => self.for_stmt(label),
            "FORALL" => {
                self.i += 1;
                let var = self.name()?;
                self.expect("IN")?;
                let lo = self.text_until(&|p| p.op(".."));
                self.expect_op("..")?;
                let hi = self.text_until(&|p| is_stmt_start(p) || p.is("SAVE"));
                if self.eat("SAVE") {
                    self.eat("EXCEPTIONS");
                }
                let s = self.stmt()?;
                Ok(StmtKind::ForNum { label, var, reverse: false, lo, hi, body: vec![s], forall: true })
            }
            "EXIT" | "LEAVE" | "CONTINUE" | "ITERATE" => {
                self.i += 1;
                let lbl = if self.tok(0).is_some_and(|t| matches!(t.kind, Tok::Word) ) && !self.is("WHEN") { self.name().ok() } else { None };
                let when = if self.eat("WHEN") { Some(self.until_semi()) } else {
                    self.eat_op(";");
                    None
                };
                Ok(if w == "EXIT" || w == "LEAVE" { StmtKind::Exit { label: lbl, when } } else { StmtKind::Continue { label: lbl, when } })
            }
            "RETURN" => {
                self.i += 1;
                let e = self.until_semi();
                Ok(StmtKind::Return((!e.is_empty()).then_some(e)))
            }
            "RAISE" => {
                self.i += 1;
                let e = self.until_semi();
                Ok(StmtKind::Raise((!e.is_empty()).then(|| e.to_ascii_uppercase())))
            }
            "SIGNAL" | "RESIGNAL" => {
                let e = self.until_semi();
                Ok(StmtKind::Raise(Some(e)))
            }
            "OPEN" => {
                self.i += 1;
                let cursor = self.name()?;
                let args = if self.op("(") { self.call_args()?.into_iter().map(|(_, v)| v).collect() } else { vec![] };
                let query = if self.eat("FOR") { Some(self.text_until(&|p| p.op(";") || p.is("USING"))) } else { None };
                self.until_semi();
                Ok(StmtKind::Open { cursor, args, query })
            }
            "FETCH" => {
                self.i += 1;
                // MySQL: FETCH [[NEXT] FROM] c INTO …
                self.eat("NEXT");
                self.eat("FROM");
                let cursor = self.name()?;
                let bulk = self.eat("BULK");
                if bulk {
                    self.eat("COLLECT");
                }
                self.expect("INTO")?;
                let targets = self.text_until(&|p| p.op(";") || p.is("LIMIT"));
                let limit = if self.eat("LIMIT") { Some(self.until_semi()) } else {
                    self.until_semi();
                    None
                };
                Ok(StmtKind::Fetch { cursor, into: split_top(&targets), bulk, limit })
            }
            "CLOSE" => {
                self.i += 1;
                let cursor = self.name()?;
                self.until_semi();
                Ok(StmtKind::Close { cursor })
            }
            "COMMIT" => {
                self.until_semi();
                Ok(StmtKind::Commit)
            }
            "ROLLBACK" => {
                // ROLLBACK [WORK] TO [SAVEPOINT] name: back to that savepoint only.
                let text = self.until_semi();
                let up = text.to_ascii_uppercase();
                let to = up.split_once(" TO ").map(|(_, r)| r.trim().trim_start_matches("SAVEPOINT").trim().trim_end_matches(';').trim().to_string()).filter(|n| !n.is_empty());
                Ok(match to {
                    Some(name) => StmtKind::RollbackTo(name),
                    None => StmtKind::Rollback,
                })
            }
            "GET" if self.d == Dialect::MySql => {
                let text = self.until_semi();
                let up = text.to_ascii_uppercase();
                let at = up.find("DIAGNOSTICS").map(|i| i + "DIAGNOSTICS".len()).unwrap_or(up.len());
                Ok(StmtKind::GetDiagnostics(text[at..].trim().trim_end_matches(';').to_string()))
            }
            "PREPARE" => {
                self.i += 1;
                let name = self.name()?;
                self.expect("FROM")?;
                let sql = self.until_semi();
                Ok(StmtKind::Prepare { name, sql })
            }
            "EXECUTE" if !self.is_at(1, "IMMEDIATE") => {
                self.i += 1;
                let name = self.name()?;
                let using = if self.eat("USING") { split_top(&self.until_semi()) } else {
                    self.eat_op(";");
                    vec![]
                };
                Ok(StmtKind::ExecPrepared { name, using })
            }
            "DEALLOCATE" | "DROP" if self.is_at(1, "PREPARE") => {
                self.i += 2;
                let name = self.name()?;
                self.eat_op(";");
                Ok(StmtKind::Deallocate { name })
            }
            "SAVEPOINT" => {
                let text = self.until_semi();
                let name = text.split_whitespace().nth(1).unwrap_or("").trim_end_matches(';').to_ascii_uppercase();
                Ok(StmtKind::Savepoint(name))
            }
            "EXECUTE" if self.is_at(1, "IMMEDIATE") => {
                self.i += 2;
                let sql = self.text_until(&|p| p.op(";") || p.is("INTO") || p.is("USING") || p.is("BULK") || p.is("RETURNING"));
                let mut into = vec![];
                let mut using = vec![];
                loop {
                    if self.eat("BULK") {
                        self.eat("COLLECT");
                    }
                    if self.eat("INTO") {
                        into = split_top(&self.text_until(&|p| p.op(";") || p.is("USING")));
                    } else if self.eat("USING") {
                        using = split_top(&self.text_until(&|p| p.op(";") || p.is("INTO") || p.is("RETURNING")))
                            .into_iter()
                            .map(|a| a.trim_start_matches(|c: char| c.is_whitespace()).trim_start_matches("IN OUT ").trim_start_matches("OUT ").trim_start_matches("IN ").to_string())
                            .collect();
                    } else {
                        break;
                    }
                }
                self.until_semi();
                Ok(StmtKind::ExecImmediate { sql, into, using })
            }
            "BEGIN" | "DECLARE" => {
                let b = self.block(label)?;
                self.eat_op(";");
                Ok(StmtKind::Block(b))
            }
            "CALL" if self.d == Dialect::MySql => {
                self.i += 1;
                let name = self.name()?;
                let args = if self.op("(") { self.call_args()? } else { vec![] };
                self.until_semi();
                Ok(StmtKind::Call { name, args })
            }
            "SET" if self.d == Dialect::MySql && !self.is_at(1, "TRANSACTION") && !self.is_at(1, "SESSION") && !self.is_at(1, "NAMES") => {
                self.i += 1;
                let mut pairs = vec![];
                loop {
                    let target = self.text_until(&|p| p.op("=") || p.op(":=") || p.op(";"));
                    if !(self.eat_op("=") || self.eat_op(":=")) {
                        return self.err("expected `=` in SET");
                    }
                    let e = self.text_until(&|p| p.op(",") || p.op(";"));
                    pairs.push((target, e));
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.eat_op(";");
                Ok(StmtKind::Assign(pairs))
            }
            "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "REPLACE" => {
                let from = self.i;
                let text = self.text_until(&|p| p.op(";"));
                let to = self.i;
                self.eat_op(";");
                Ok(StmtKind::Sql(self.sql_parts(from, to, text)))
            }
            "GOTO" => {
                let t = self.until_semi();
                Ok(StmtKind::Other(t))
            }
            _ if matches!(t.kind, Tok::Word | Tok::QuotedId | Tok::Bind) => self.assign_or_call(),
            _ => {
                let t = self.until_semi();
                Ok(StmtKind::Other(t))
            }
        }
    }

    fn if_stmt(&mut self) -> R<StmtKind> {
        self.expect("IF")?;
        let mut arms = vec![];
        let mut els = None;
        loop {
            let cond = self.until_word("THEN");
            self.expect("THEN")?;
            let body = self.stmts()?;
            arms.push((cond, body));
            if self.eat("ELSIF") || self.eat("ELSEIF") {
                continue;
            }
            if self.eat("ELSE") {
                els = Some(self.stmts()?);
            }
            break;
        }
        self.expect("END")?;
        self.expect("IF")?;
        self.eat_op(";");
        Ok(StmtKind::If { arms, els })
    }

    fn case_stmt(&mut self) -> R<StmtKind> {
        self.expect("CASE")?;
        let sel = self.text_until(&|p| p.is("WHEN"));
        let selector = (!sel.is_empty()).then_some(sel);
        let mut arms = vec![];
        while self.eat("WHEN") {
            let e = self.until_word("THEN");
            self.expect("THEN")?;
            arms.push((e, self.stmts()?));
        }
        let els = if self.eat("ELSE") { Some(self.stmts()?) } else { None };
        self.expect("END")?;
        self.expect("CASE")?;
        self.end_label();
        self.eat_op(";");
        Ok(StmtKind::Case { selector, arms, els })
    }

    fn for_stmt(&mut self, label: Option<String>) -> R<StmtKind> {
        self.expect("FOR")?;
        let var = self.name()?;
        self.expect("IN")?;
        let reverse = self.eat("REVERSE");
        // Range if `..` occurs (depth 0) before LOOP.
        let save = self.i;
        let head = self.text_until(&|p| p.is("LOOP") || p.op(".."));
        let kind = if self.eat_op("..") {
            let lo = head;
            let hi = self.text_until(&|p| p.is("LOOP"));
            self.expect("LOOP")?;
            let body = self.stmts()?;
            StmtKind::ForNum { label: label.clone(), var, reverse, lo, hi, body, forall: false }
        } else {
            self.i = save;
            let source = if self.eat_op("(") {
                let q = self.text_until(&|p| p.op(")"));
                self.expect_op(")")?;
                CursorSource::Query(q)
            } else {
                let name = self.name()?;
                let args = if self.op("(") { self.call_args()?.into_iter().map(|(_, v)| v).collect() } else { vec![] };
                CursorSource::Cursor { name, args }
            };
            self.expect("LOOP")?;
            let body = self.stmts()?;
            StmtKind::ForQuery { label: label.clone(), var, source, body }
        };
        self.expect("END")?;
        self.expect("LOOP")?;
        self.end_label();
        self.eat_op(";");
        Ok(kind)
    }

    /// `( a, name => b, … )` → arguments.
    fn call_args(&mut self) -> R<Vec<(Option<String>, String)>> {
        self.expect_op("(")?;
        let mut out = vec![];
        if self.eat_op(")") {
            return Ok(out);
        }
        loop {
            let named = if self.tok(0).is_some_and(|t| matches!(t.kind, Tok::Word | Tok::QuotedId)) && self.op_at(1, "=>") {
                let n = self.name()?;
                self.i += 1;
                Some(n)
            } else {
                None
            };
            let v = self.text_until(&|p| p.op(",") || p.op(")"));
            out.push((named, v));
            if self.eat_op(",") {
                continue;
            }
            self.expect_op(")")?;
            return Ok(out);
        }
    }

    fn assign_or_call(&mut self) -> R<StmtKind> {
        let from = self.i;
        // Look for `:=` at depth 0 before `;`.
        let mut depth = 0;
        let mut k = self.i;
        let mut assign_at = None;
        while k < self.t.len() {
            let t = &self.t[k];
            if t.is_op(self.src, "(") {
                depth += 1;
            } else if t.is_op(self.src, ")") {
                depth -= 1;
            } else if depth == 0 && t.is_op(self.src, ";") {
                break;
            } else if depth == 0 && t.is_op(self.src, ":=") {
                assign_at = Some(k);
                break;
            }
            k += 1;
        }
        if let Some(a) = assign_at {
            let target = self.slice(from, a);
            self.i = a + 1;
            let e = self.until_semi();
            return Ok(StmtKind::Assign(vec![(target, e)]));
        }
        let name = self.name()?;
        let args = if self.op("(") { self.call_args()? } else { vec![] };
        self.until_semi();
        Ok(StmtKind::Call { name, args })
    }

    /// Split a SQL statement (tokens `from..to`) into the query sent to the
    /// database and its `INTO` targets / `RETURNING` clause.
    fn sql_parts(&self, from: usize, to: usize, text: String) -> Sql {
        let first = self.t[from].text(self.src).to_ascii_uppercase();
        let verb = match first.as_str() {
            "SELECT" | "WITH" => Verb::Select,
            "INSERT" => Verb::Insert,
            "UPDATE" => Verb::Update,
            "DELETE" => Verb::Delete,
            "MERGE" => Verb::Merge,
            "REPLACE" => Verb::Replace,
            _ => Verb::Other,
        };
        let mut into = vec![];
        let mut bulk = false;
        let mut returning = vec![];
        // Token ranges to cut out of the query.
        let mut cut: Option<(usize, usize)> = None;
        let mut depth = 0;
        let mut k = from;
        while k < to {
            let t = &self.t[k];
            if t.is_op(self.src, "(") {
                depth += 1;
            } else if t.is_op(self.src, ")") {
                depth -= 1;
            } else if depth == 0 {
                if verb == Verb::Select && t.is(self.src, "INTO") {
                    let mut start = k;
                    if k >= from + 2 && self.t[k - 1].is(self.src, "COLLECT") && self.t[k - 2].is(self.src, "BULK") {
                        start = k - 2;
                        bulk = true;
                    }
                    // targets: name (. name)* (, …)*
                    let mut e = k + 1;
                    let mut cur = String::new();
                    while e < to {
                        let tt = &self.t[e];
                        let is_name = matches!(tt.kind, Tok::Word | Tok::QuotedId | Tok::Bind)
                            && !["FROM", "WHERE", "GROUP", "ORDER", "UNION", "FOR", "LIMIT", "HAVING"].iter().any(|w| tt.is(self.src, w));
                        if is_name || tt.is_op(self.src, ".") {
                            cur.push_str(tt.text(self.src));
                            e += 1;
                        } else if tt.is_op(self.src, ",") {
                            into.push(std::mem::take(&mut cur));
                            e += 1;
                        } else {
                            break;
                        }
                    }
                    if !cur.is_empty() {
                        into.push(cur);
                    }
                    cut = Some((start, e));
                    break;
                }
                if verb.writes() && (t.is(self.src, "RETURNING") || t.is(self.src, "RETURN")) {
                    // RETURNING a, b [BULK COLLECT] INTO x, y
                    let mut e = k + 1;
                    let rs = e;
                    while e < to && !self.t[e].is(self.src, "INTO") && !self.t[e].is(self.src, "BULK") {
                        e += 1;
                    }
                    returning = split_top(&self.slice(rs, e));
                    if e < to && self.t[e].is(self.src, "BULK") {
                        bulk = true;
                        e += 2;
                    }
                    if e < to {
                        into = split_top(&self.slice(e + 1, to));
                    }
                    cut = Some((k, to));
                    break;
                }
            }
            k += 1;
        }
        let query = match cut {
            Some((a, b)) => {
                let head = if a > from { &self.src[self.t[from].start..self.t[a - 1].end] } else { "" };
                let tail = if b < to { &self.src[self.t[b].start..self.t[to - 1].end] } else { "" };
                format!("{head} {tail}").trim().to_string()
            }
            None => text.clone(),
        };
        Sql { verb, text, query, into, bulk, returning }
    }
}

/// Words that begin a statement (end of a FORALL header, of a MySQL routine's
/// characteristics…).
fn is_stmt_start(p: &P) -> bool {
    ["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "REPLACE", "SET", "RETURN", "CALL", "IF", "WHILE", "REPEAT", "LOOP", "WITH", "EXECUTE"].iter().any(|w| p.is(w))
}

fn split_owner(full: &str) -> (Option<String>, String) {
    match full.rsplit_once('.') {
        Some((o, n)) => (Some(o.to_string()), n.to_string()),
        None => (None, full.to_string()),
    }
}

/// Split `a, f(b, c), d` at top-level commas.
pub fn split_top(s: &str) -> Vec<String> {
    let mut out = vec![];
    let mut depth = 0;
    let mut cur = String::new();
    let mut in_str = false;
    for c in s.chars() {
        match c {
            '\'' => in_str = !in_str,
            '(' if !in_str => depth += 1,
            ')' if !in_str => depth -= 1,
            ',' if !in_str && depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PKG: &str = r#"
CREATE OR REPLACE PACKAGE BODY shop.order_pkg AS
  g_count NUMBER := 0;
  CURSOR c_lines(p_id NUMBER) IS SELECT * FROM order_lines WHERE order_id = p_id;

  FUNCTION total(p_id IN NUMBER) RETURN NUMBER IS
    v NUMBER;
  BEGIN
    SELECT SUM(qty * price) INTO v FROM order_lines WHERE order_id = p_id;
    RETURN NVL(v, 0);
  END total;

  PROCEDURE place(p_customer IN NUMBER, p_id OUT NUMBER) IS
    v_status orders.status%TYPE;
    e_blocked EXCEPTION;
  BEGIN
    SELECT status INTO v_status FROM customers WHERE id = p_customer;
    IF v_status = 'BLOCKED' THEN
      RAISE e_blocked;
    ELSIF v_status IS NULL THEN
      v_status := 'NEW';
    ELSE
      NULL;
    END IF;
    INSERT INTO orders (id, customer_id, status) VALUES (orders_seq.NEXTVAL, p_customer, 'OPEN')
      RETURNING id INTO p_id;
    FOR r IN c_lines(p_id) LOOP
      UPDATE stock SET qty = qty - r.qty WHERE product_id = r.product_id;
    END LOOP;
    <<outer>>
    FOR i IN 1 .. 3 LOOP
      EXIT outer WHEN i > total(p_id);
    END LOOP;
    g_count := g_count + 1;
    log_pkg.write('placed ' || p_id);
    COMMIT;
  EXCEPTION
    WHEN e_blocked OR NO_DATA_FOUND THEN
      ROLLBACK;
      raise_application_error(-20001, 'cannot place');
  END place;
BEGIN
  g_count := 0;
END order_pkg;
/
"#;

    #[test]
    fn oracle_package_body() {
        let u = parse(PKG, Dialect::Oracle).unwrap();
        assert_eq!(u.len(), 1);
        let u = &u[0];
        assert_eq!(u.kind, UnitKind::PackageBody);
        assert_eq!(u.owner.as_deref(), Some("SHOP"));
        assert_eq!(u.name, "ORDER_PKG");
        assert!(matches!(&u.decls[0], Decl::Var { name, default: Some(d), .. } if name == "G_COUNT" && d == "0"));
        assert!(matches!(&u.decls[1], Decl::Cursor { name, params, .. } if name == "C_LINES" && params.len() == 1));
        assert_eq!(u.subs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["TOTAL", "PLACE"]);
        let place = u.sub("place").unwrap();
        assert_eq!(place.params[1].mode, Mode::Out);
        let b = place.block.as_ref().unwrap();
        assert_eq!(b.handlers[0].conditions, ["E_BLOCKED", "NO_DATA_FOUND"]);
        let kinds: Vec<String> = b.body.iter().map(|s| format!("{}:{}", s.line, short(&s.kind))).collect();
        assert_eq!(kinds, ["17:select", "18:if", "25:insert", "27:forquery", "31:fornum", "34:assign", "35:call", "36:commit"]);
        let StmtKind::Sql(sel) = &b.body[0].kind else { panic!() };
        assert_eq!(sel.into, ["v_status"]);
        assert_eq!(sel.query, "SELECT status FROM customers WHERE id = p_customer");
        let StmtKind::Sql(ins) = &b.body[2].kind else { panic!() };
        assert_eq!(ins.returning, ["id"]);
        assert_eq!(ins.into, ["p_id"]);
        assert!(!ins.query.contains("RETURNING"));
        let StmtKind::ForNum { label, body, .. } = &b.body[4].kind else { panic!() };
        assert_eq!(label.as_deref(), Some("OUTER"));
        assert!(matches!(&body[0].kind, StmtKind::Exit { label: Some(l), when: Some(w) } if l == "OUTER" && w == "i > total(p_id)"));
        let StmtKind::Call { name, args } = &b.body[6].kind else { panic!() };
        assert_eq!(name, "LOG_PKG.WRITE");
        assert_eq!(args[0].1, "'placed ' || p_id");
        assert!(u.body.is_some(), "init section");
    }

    fn short(k: &StmtKind) -> &'static str {
        match k {
            StmtKind::Sql(s) => match s.verb {
                Verb::Select => "select",
                Verb::Insert => "insert",
                Verb::Update => "update",
                _ => "sql",
            },
            StmtKind::If { .. } => "if",
            StmtKind::ForQuery { .. } => "forquery",
            StmtKind::ForNum { .. } => "fornum",
            StmtKind::Assign(_) => "assign",
            StmtKind::Call { .. } => "call",
            StmtKind::Commit => "commit",
            _ => "other",
        }
    }

    #[test]
    fn mysql_procedure_with_delimiter() {
        let src = r#"
DELIMITER $$
CREATE DEFINER=`root`@`%` PROCEDURE ship_order(IN p_order INT, OUT p_count INT)
BEGIN
  DECLARE done INT DEFAULT FALSE;
  DECLARE v_product, v_qty INT;
  DECLARE cur CURSOR FOR SELECT product_id, qty FROM order_lines WHERE order_id = p_order;
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = TRUE;
  SET p_count = 0;
  OPEN cur;
  read_loop: LOOP
    FETCH cur INTO v_product, v_qty;
    IF done THEN
      LEAVE read_loop;
    END IF;
    UPDATE stock SET qty = qty - v_qty WHERE product_id = v_product;
    SET p_count = p_count + 1;
  END LOOP read_loop;
  CLOSE cur;
  UPDATE orders SET status = 'SHIPPED' WHERE id = p_order;
END$$
DELIMITER ;
"#;
        let u = parse(src, Dialect::MySql).unwrap();
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].kind, UnitKind::Procedure);
        let s = &u[0].subs[0];
        assert_eq!(s.name, "ship_order");
        assert_eq!(s.params[1].mode, Mode::Out);
        let b = s.block.as_ref().unwrap();
        assert_eq!(b.decls.len(), 5, "{:?}", b.decls);
        assert!(matches!(&b.decls[4], Decl::Handler(h) if h.continue_ && h.conditions == ["NOT FOUND"]));
        let StmtKind::Loop { label, body } = &b.body[2].kind else { panic!("{:?}", b.body[2]) };
        assert_eq!(label.as_deref(), Some("read_loop"));
        assert!(matches!(&body[0].kind, StmtKind::Fetch { into, .. } if into == &["v_product", "v_qty"]));
        assert!(matches!(&body[1].kind, StmtKind::If { .. }));
        assert_eq!(b.body.len(), 5);
    }

    #[test]
    fn mysql_function_and_select_into_at_end() {
        let src = "CREATE FUNCTION f(a INT) RETURNS INT DETERMINISTIC\nBEGIN\n  DECLARE r INT;\n  SELECT COUNT(*) FROM t WHERE x = a INTO r;\n  RETURN r;\nEND";
        let u = parse(src, Dialect::MySql).unwrap();
        let b = u[0].subs[0].block.as_ref().unwrap();
        let StmtKind::Sql(s) = &b.body[0].kind else { panic!() };
        assert_eq!(s.into, ["r"]);
        assert_eq!(s.query, "SELECT COUNT(*) FROM t WHERE x = a");
        assert_eq!(u[0].subs[0].returns.as_deref(), Some("INT"));
    }

    #[test]
    fn script_and_anonymous_blocks() {
        let src = "SELECT * FROM a;\nUPDATE b SET x = 1;\nDECLARE\n  n NUMBER := 1;\nBEGIN\n  n := n + 1;\nEND;\n/\nDELETE FROM c;";
        let u = parse(src, Dialect::Oracle).unwrap();
        let kinds: Vec<_> = u.iter().map(|u| u.kind).collect();
        assert_eq!(kinds, [UnitKind::Script, UnitKind::Anonymous, UnitKind::Script]);
        assert_eq!(u[1].body.as_ref().unwrap().decls.len(), 1);
    }

    #[test]
    fn case_expression_inside_condition() {
        let src = "BEGIN IF CASE WHEN a = 1 THEN 1 ELSE 0 END = 1 THEN x := 1; END IF; END;";
        let u = parse(src, Dialect::Oracle).unwrap();
        let b = u[0].body.as_ref().unwrap();
        let StmtKind::If { arms, .. } = &b.body[0].kind else { panic!() };
        assert_eq!(arms[0].0, "CASE WHEN a = 1 THEN 1 ELSE 0 END = 1");
    }

    #[test]
    fn errors_carry_a_line() {
        let e = parse("BEGIN\n  IF x THEN\n    NULL;\nEND;", Dialect::Oracle).unwrap_err();
        assert_eq!(e.line, 4, "{e}");
    }
}
