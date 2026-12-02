//! PowerShell source → [`ast`](super::ast).
//!
//! PowerShell has two parsing modes, and this parser follows them:
//! * **expression mode** (`$a + 1`, `"x" -like "*y"`, `@(1, 2)`) where
//!   operators are operators;
//! * **argument mode** (after a command name: `Copy-Item a.txt -Destination
//!   $dir/b.txt`) where bare words are strings, `-Name` is a parameter and
//!   only `$…`, quotes, `(…)`, `@…` and `{…}` start values.
//!
//! The parser works on the characters directly (no separate tokenizer),
//! because what a character means depends on the mode it is read in.

use super::ast::*;
use super::value::parse_num;
use crate::core::Val;
use std::sync::Arc;

type R<T> = Result<T, String>;

/// Parse a whole script (or a console expression); `first_line` is the
/// line number of the text's first line.
pub fn parse(text: &str, first_line: u32) -> R<Block> {
    let mut p = Parser::new(text, first_line);
    let mut b = p.block_body(None)?;
    b.text = text.to_string();
    b.line = first_line;
    Ok(b)
}

struct Parser {
    s: Vec<char>,
    i: usize,
    starts: Vec<usize>,
    first: u32,
    /// Inside method arguments / param defaults: `,` separates, it does not build an array.
    no_comma: bool,
}

const KEYWORDS: &[&str] = &["if", "switch", "foreach", "for", "while", "do", "function", "filter", "return", "break", "continue", "throw", "exit", "try", "trap", "using"];

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Characters that end a bare word in argument mode.
fn arg_end(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n' | ';' | '|' | ')' | '}' | ',' | '>' | '<' | '\0' | '\u{a0}')
}

impl Parser {
    fn new(text: &str, first: u32) -> Self {
        let s: Vec<char> = text.chars().collect();
        let mut starts = vec![0];
        for (k, c) in s.iter().enumerate() {
            if *c == '\n' {
                starts.push(k + 1);
            }
        }
        Parser { s, i: 0, starts, first, no_comma: false }
    }

    fn at(&self, k: usize) -> char {
        *self.s.get(self.i + k).unwrap_or(&'\0')
    }

    fn c(&self) -> char {
        self.at(0)
    }

    fn eof(&self) -> bool {
        self.i >= self.s.len()
    }

    fn line_of(&self, i: usize) -> u32 {
        let n = match self.starts.binary_search(&i) {
            Ok(n) => n,
            Err(n) => n - 1,
        };
        n as u32 + self.first
    }

    fn line(&self) -> u32 {
        self.line_of(self.i)
    }

    fn err<T>(&self, msg: impl Into<String>) -> R<T> {
        Err(format!("line {}: {}", self.line(), msg.into()))
    }

    fn expect(&mut self, ch: char) -> R<()> {
        if self.c() == ch {
            self.i += 1;
            Ok(())
        } else if self.eof() {
            self.err(format!("missing '{ch}'"))
        } else {
            self.err(format!("expected '{ch}' but found '{}'", self.c()))
        }
    }

    /// Spaces, line continuations (`` ` `` at the end of a line) and comments; not newlines.
    fn skip_ws(&mut self) {
        loop {
            match self.c() {
                ' ' | '\t' | '\r' | '\u{feff}' | '\u{a0}' => self.i += 1,
                '`' if self.at(1) == '\n' => self.i += 2,
                '`' if self.at(1) == '\r' && self.at(2) == '\n' => self.i += 3,
                '<' if self.at(1) == '#' => {
                    self.i += 2;
                    while !self.eof() && !(self.c() == '#' && self.at(1) == '>') {
                        self.i += 1;
                    }
                    self.i = (self.i + 2).min(self.s.len());
                }
                '#' => {
                    while !self.eof() && self.c() != '\n' {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    /// Spaces, comments and newlines.
    fn skip_nl(&mut self) {
        loop {
            self.skip_ws();
            if self.c() == '\n' {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    /// Spaces, comments, newlines and `;`.
    fn skip_seps(&mut self) {
        loop {
            self.skip_ws();
            if self.c() == '\n' || self.c() == ';' {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    /// The identifier at the cursor (not consumed).
    fn word(&self) -> String {
        let mut j = self.i;
        while j < self.s.len() && word_char(self.s[j]) {
            j += 1;
        }
        self.s[self.i..j].iter().collect()
    }

    /// Is the keyword `k` at the cursor (case-insensitive, whole word)?
    fn kw(&self, k: &str) -> bool {
        let w = self.word();
        if !w.eq_ignore_ascii_case(k) {
            return false;
        }
        let next = self.at(w.chars().count());
        !(word_char(next) || next == '-' || next == ':' || next == '.' || next == '\\' || next == '/')
    }

    fn ident(&mut self) -> String {
        let w = self.word();
        self.i += w.chars().count();
        w
    }

    // ---- blocks and statements ----

    /// The inside of a script block: `param(...)`, then statements or
    /// `begin` / `process` / `end` blocks, up to `close` (not consumed).
    fn block_body(&mut self, close: Option<char>) -> R<Block> {
        let line = self.line();
        let start = self.i;
        self.skip_seps();
        self.skip_attributes();
        let mut params = vec![];
        if self.kw("param") {
            let save = self.i;
            self.i += 5;
            self.skip_nl();
            if self.c() == '(' {
                params = self.params()?;
            } else {
                self.i = save;
            }
        }
        self.skip_seps();
        let mut named = None;
        let is_named = ["begin", "process", "end", "dynamicparam"].iter().any(|k| self.kw(k)) && {
            let mut j = self.i + self.word().chars().count();
            while j < self.s.len() && self.s[j].is_whitespace() {
                j += 1;
            }
            self.s.get(j) == Some(&'{')
        };
        let mut body = vec![];
        if is_named {
            let mut n = Named::default();
            loop {
                self.skip_seps();
                let w = self.word().to_ascii_lowercase();
                if !matches!(w.as_str(), "begin" | "process" | "end" | "dynamicparam") {
                    break;
                }
                self.i += w.len();
                let stmts = self.brace_stmts()?;
                match w.as_str() {
                    "begin" => n.begin = stmts,
                    "process" => n.process = stmts,
                    "end" => n.end = stmts,
                    _ => {}
                }
            }
            self.skip_seps();
            named = Some(n);
        } else {
            body = self.stmts(close)?;
        }
        if let Some(c) = close
            && self.c() != c
        {
            return self.err(format!("missing '{c}'"));
        }
        let text: String = self.s[start..self.i].iter().collect();
        Ok(Block { params, body, named, text, line })
    }

    /// `[CmdletBinding()]`, `[OutputType(...)]`: skipped.
    fn skip_attributes(&mut self) {
        while self.c() == '[' {
            let mut j = self.i + 1;
            while j < self.s.len() && (word_char(self.s[j]) || self.s[j] == '.') {
                j += 1;
            }
            if j == self.i + 1 || self.s.get(j) != Some(&'(') {
                return;
            }
            let save = self.i;
            if self.bracket_text().is_err() {
                self.i = save;
                return;
            }
            self.skip_seps();
        }
    }

    /// `[ … ]` with nesting; returns the inside.
    fn bracket_text(&mut self) -> R<String> {
        let start = self.i + 1;
        let mut depth = 0;
        let mut quote: Option<char> = None;
        while !self.eof() {
            let c = self.c();
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else {
                match c {
                    '\'' | '"' => quote = Some(c),
                    '[' | '(' => depth += 1,
                    ']' | ')' => {
                        depth -= 1;
                        if depth == 0 {
                            let t: String = self.s[start..self.i].iter().collect();
                            self.i += 1;
                            return Ok(t);
                        }
                    }
                    _ => {}
                }
            }
            self.i += 1;
        }
        self.err("missing ']'")
    }

    fn params(&mut self) -> R<Vec<Param>> {
        self.expect('(')?;
        let saved = self.no_comma;
        self.no_comma = true;
        let mut v = vec![];
        loop {
            self.skip_nl();
            match self.c() {
                ')' => {
                    self.i += 1;
                    break;
                }
                ',' => {
                    self.i += 1;
                    continue;
                }
                '\0' => return self.err("missing ')' after param("),
                _ => {}
            }
            let mut p = Param { name: String::new(), ty: None, default: None, mandatory: false, from_pipeline: false, position: None };
            while self.c() == '[' {
                let t = self.bracket_text()?;
                if t.contains('(') {
                    let low = t.to_ascii_lowercase().replace(' ', "");
                    if low.starts_with("parameter") {
                        p.mandatory = low.contains("mandatory") && !low.contains("mandatory=$false");
                        p.from_pipeline = low.contains("valuefrompipeline") && !low.contains("valuefrompipeline=$false");
                        if let Some(k) = low.find("position=") {
                            p.position = low[k + 9..].chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok();
                        }
                    }
                } else {
                    p.ty = Some(t.trim().to_ascii_lowercase());
                }
                self.skip_nl();
            }
            if self.c() != '$' {
                return self.err("expected a parameter name ($name)");
            }
            match self.variable()? {
                Expr::Var(r) => p.name = r.name,
                _ => return self.err("expected a parameter name"),
            }
            self.skip_nl();
            if self.c() == '=' {
                self.i += 1;
                self.skip_nl();
                p.default = Some(self.expr()?);
            }
            v.push(p);
        }
        self.no_comma = saved;
        Ok(v)
    }

    /// Statements up to `close` (not consumed) or the end.
    fn stmts(&mut self, close: Option<char>) -> R<Vec<Stmt>> {
        let saved = self.no_comma;
        self.no_comma = false;
        let mut v = vec![];
        loop {
            self.skip_seps();
            if self.eof() {
                if let Some(c) = close {
                    return self.err(format!("missing '{c}'"));
                }
                break;
            }
            let c = self.c();
            if Some(c) == close {
                break;
            }
            if c == '}' || c == ')' {
                return self.err(format!("unexpected '{c}'"));
            }
            let st = self.stmt()?;
            if !matches!(st.kind, S::Nop) {
                v.push(st);
            }
            self.skip_ws();
            let c = self.c();
            if !(c == '\n' || c == ';' || c == '\0' || Some(c) == close) {
                return self.err(format!("unexpected '{c}'"));
            }
        }
        self.no_comma = saved;
        Ok(v)
    }

    fn brace_stmts(&mut self) -> R<Vec<Stmt>> {
        self.skip_nl();
        self.expect('{')?;
        let v = self.stmts(Some('}'))?;
        self.expect('}')?;
        Ok(v)
    }

    fn stmt(&mut self) -> R<Stmt> {
        self.skip_ws();
        let line = self.line();
        let mut label = None;
        if self.c() == ':' && word_char(self.at(1)) {
            self.i += 1;
            label = Some(self.ident());
            self.skip_nl();
        }
        self.skip_attributes();
        let w = self.word().to_ascii_lowercase();
        let kind = if KEYWORDS.contains(&w.as_str()) && self.kw(&w) && self.keyword_applies(&w) {
            self.i += w.len();
            match w.as_str() {
                "if" => self.if_stmt()?,
                "switch" => self.switch_stmt(label)?,
                "foreach" => self.foreach_stmt(label)?,
                "for" => self.for_stmt(label)?,
                "while" => {
                    let cond = self.paren_cond()?;
                    let body = self.brace_stmts()?;
                    S::While { label, cond, body }
                }
                "do" => {
                    let body = self.brace_stmts()?;
                    self.skip_nl();
                    let until = if self.kw("while") {
                        false
                    } else if self.kw("until") {
                        true
                    } else {
                        return self.err("expected 'while' or 'until' after do { }");
                    };
                    self.i += 5;
                    let cond = self.paren_cond()?;
                    S::Do { label, body, cond, until }
                }
                "function" | "filter" => self.function(w == "filter")?,
                "return" => S::Return(self.opt_pipeline()?),
                "throw" => S::Throw(self.opt_pipeline()?),
                "exit" => S::Exit(self.opt_pipeline()?),
                "break" | "continue" => {
                    self.skip_ws();
                    let l = if word_char(self.c()) { Some(self.ident()) } else { None };
                    if w == "break" { S::Break(l) } else { S::Continue(l) }
                }
                "try" => self.try_stmt()?,
                "trap" => {
                    self.skip_ws();
                    if self.c() == '[' {
                        self.bracket_text()?;
                    }
                    self.brace_stmts()?;
                    S::Nop
                }
                "using" => {
                    while !self.eof() && self.c() != '\n' {
                        self.i += 1;
                    }
                    S::Nop
                }
                _ => unreachable!(),
            }
        } else {
            self.pipe_stmt()?
        };
        Ok(Stmt { line, kind })
    }

    /// `foreach` / `switch`… are statements only in their statement form
    /// (`foreach (`, not `| foreach { }` or `foreach-object`).
    fn keyword_applies(&self, w: &str) -> bool {
        let mut j = self.i + w.len();
        while j < self.s.len() && matches!(self.s[j], ' ' | '\t') {
            j += 1;
        }
        let next = self.s.get(j).copied().unwrap_or('\0');
        match w {
            "foreach" | "for" | "while" | "if" => next == '(',
            "switch" => next == '(' || next == '-',
            "do" | "try" => next == '{' || next == '\n' || next == '\r',
            "function" | "filter" => word_char(next) || next == '-',
            _ => true,
        }
    }

    fn paren_cond(&mut self) -> R<Pipeline> {
        self.skip_nl();
        self.expect('(')?;
        self.skip_nl();
        let st = self.stmt()?;
        self.skip_nl();
        self.expect(')')?;
        Ok(to_pipeline(st))
    }

    fn opt_pipeline(&mut self) -> R<Option<Pipeline>> {
        self.skip_ws();
        if matches!(self.c(), '\n' | ';' | '}' | ')' | '\0') {
            return Ok(None);
        }
        let st = self.stmt()?;
        Ok(Some(to_pipeline(st)))
    }

    fn if_stmt(&mut self) -> R<S> {
        let mut arms = vec![];
        let cond = self.paren_cond()?;
        let body = self.brace_stmts()?;
        arms.push((cond, body));
        let mut otherwise = None;
        loop {
            let save = self.i;
            self.skip_nl();
            if self.kw("elseif") {
                self.i += 6;
                let cond = self.paren_cond()?;
                let body = self.brace_stmts()?;
                arms.push((cond, body));
                continue;
            }
            if self.kw("else") {
                self.i += 4;
                otherwise = Some(self.brace_stmts()?);
            } else {
                self.i = save;
            }
            break;
        }
        Ok(S::If { arms, otherwise })
    }

    fn switch_stmt(&mut self, label: Option<String>) -> R<S> {
        let mut mode = SwitchMode::Exact;
        let mut cs = false;
        loop {
            self.skip_ws();
            if self.c() != '-' {
                break;
            }
            self.i += 1;
            match self.ident().to_ascii_lowercase().as_str() {
                "regex" => mode = SwitchMode::Regex,
                "wildcard" => mode = SwitchMode::Wildcard,
                "exact" => mode = SwitchMode::Exact,
                "casesensitive" => cs = true,
                "file" => return self.err("switch -File is not supported by the simulator"),
                o => return self.err(format!("unknown switch option -{o}")),
            }
        }
        let subject = self.paren_cond()?;
        self.skip_nl();
        self.expect('{')?;
        let mut cases = vec![];
        let mut default = None;
        loop {
            self.skip_seps();
            if self.c() == '}' {
                self.i += 1;
                break;
            }
            if self.eof() {
                return self.err("missing '}' to end the switch");
            }
            if self.kw("default") {
                let save = self.i;
                self.i += 7;
                self.skip_nl();
                if self.c() == '{' {
                    default = Some(self.brace_stmts()?);
                    continue;
                }
                self.i = save;
            }
            let pat = match self.c() {
                '\'' | '"' => self.string()?,
                '$' | '(' | '@' => {
                    let p = self.primary()?;
                    self.postfix(p)?
                }
                '{' => Expr::ScriptBlock(Arc::new(self.script_block()?)),
                _ => {
                    let start = self.i;
                    while !self.eof() && !matches!(self.c(), ' ' | '\t' | '\n' | '{' | '\r') {
                        self.i += 1;
                    }
                    let w: String = self.s[start..self.i].iter().collect();
                    match parse_num(&w) {
                        Some(n) if !w.is_empty() => Expr::Const(n),
                        _ => Expr::Const(Val::Str(w)),
                    }
                }
            };
            let body = self.brace_stmts()?;
            cases.push((pat, body));
        }
        Ok(S::Switch { mode, case_sensitive: cs, subject, cases, default, label })
    }

    fn foreach_stmt(&mut self, label: Option<String>) -> R<S> {
        self.skip_nl();
        self.expect('(')?;
        self.skip_nl();
        let var = match self.variable()? {
            Expr::Var(r) => r.name,
            _ => return self.err("expected a variable after foreach ("),
        };
        self.skip_nl();
        if !self.kw("in") {
            return self.err("expected 'in' in foreach");
        }
        self.i += 2;
        self.skip_nl();
        let st = self.stmt()?;
        self.skip_nl();
        self.expect(')')?;
        let body = self.brace_stmts()?;
        Ok(S::Foreach { label, var, iter: to_pipeline(st), body })
    }

    fn for_stmt(&mut self, label: Option<String>) -> R<S> {
        self.skip_nl();
        self.expect('(')?;
        self.skip_nl();
        let init = if self.c() == ';' { None } else { Some(Box::new(self.stmt()?)) };
        self.skip_ws();
        if self.c() == ';' || self.c() == '\n' {
            self.i += 1;
        }
        self.skip_nl();
        let cond = if self.c() == ';' { None } else { Some(to_pipeline(self.stmt()?)) };
        self.skip_ws();
        if self.c() == ';' || self.c() == '\n' {
            self.i += 1;
        }
        self.skip_nl();
        let step = if self.c() == ')' { None } else { Some(Box::new(self.stmt()?)) };
        self.skip_nl();
        self.expect(')')?;
        let body = self.brace_stmts()?;
        Ok(S::For { label, init, cond, step, body })
    }

    fn function(&mut self, filter: bool) -> R<S> {
        self.skip_ws();
        let start = self.i;
        while !self.eof() && !matches!(self.c(), ' ' | '\t' | '\n' | '\r' | '(' | '{') {
            self.i += 1;
        }
        let mut name: String = self.s[start..self.i].iter().collect();
        for p in ["global:", "script:", "local:", "private:"] {
            if name.len() > p.len() && name[..p.len()].eq_ignore_ascii_case(p) {
                name = name[p.len()..].to_string();
            }
        }
        if name.is_empty() {
            return self.err("expected a function name");
        }
        self.skip_nl();
        let params = if self.c() == '(' { self.params()? } else { vec![] };
        self.skip_nl();
        if self.c() != '{' {
            return self.err(format!("missing '{{' in the definition of function {name}"));
        }
        let mut b = self.script_block()?;
        if b.params.is_empty() {
            b.params = params;
        }
        if filter && b.named.is_none() {
            b.named = Some(Named { process: std::mem::take(&mut b.body), ..Default::default() });
        }
        Ok(S::Function(Arc::new(FuncDef { name, body: Arc::new(b) })))
    }

    fn try_stmt(&mut self) -> R<S> {
        let body = self.brace_stmts()?;
        let mut catches = vec![];
        let mut finally = None;
        loop {
            let save = self.i;
            self.skip_nl();
            if self.kw("catch") {
                self.i += 5;
                self.skip_ws();
                let mut types = vec![];
                while self.c() == '[' {
                    types.push(self.bracket_text()?.trim().to_ascii_lowercase());
                    self.skip_ws();
                    if self.c() == ',' {
                        self.i += 1;
                        self.skip_nl();
                    }
                }
                catches.push((types, self.brace_stmts()?));
                continue;
            }
            if self.kw("finally") {
                self.i += 7;
                finally = Some(self.brace_stmts()?);
            } else {
                self.i = save;
            }
            break;
        }
        if catches.is_empty() && finally.is_none() {
            return self.err("try { } needs a catch or a finally block");
        }
        Ok(S::Try { body, catches, finally })
    }

    /// `{ … }` at the cursor.
    fn script_block(&mut self) -> R<Block> {
        let line = self.line();
        self.expect('{')?;
        let start = self.i;
        let mut b = self.block_body(Some('}'))?;
        b.text = self.s[start..self.i].iter().collect();
        b.line = line;
        self.expect('}')?;
        Ok(b)
    }

    // ---- pipelines and commands ----

    fn pipe_stmt(&mut self) -> R<S> {
        let first = self.elem(true)?;
        if let Elem::Expr(e, r) = &first
            && r.is_empty()
        {
            self.skip_ws();
            if let Some((op, len)) = self.assign_op() {
                if !is_lvalue(e) {
                    return self.err("the left side of an assignment must be a variable, property or index");
                }
                self.i += len;
                self.skip_nl();
                let value = self.stmt()?;
                let Elem::Expr(e, _) = first else { unreachable!() };
                return Ok(S::Assign { target: e, op, value: Box::new(value) });
            }
        }
        let p = self.rest_pipeline(first)?;
        let mut chain = vec![];
        loop {
            self.skip_ws();
            let and = if self.c() == '&' && self.at(1) == '&' {
                true
            } else if self.c() == '|' && self.at(1) == '|' {
                false
            } else {
                break;
            };
            self.i += 2;
            self.skip_nl();
            let f = self.elem(true)?;
            chain.push((and, self.rest_pipeline(f)?));
        }
        Ok(S::Pipe(p, chain))
    }

    fn assign_op(&self) -> Option<(AssignOp, usize)> {
        let (a, b, c) = (self.c(), self.at(1), self.at(2));
        Some(match (a, b) {
            ('=', _) => (AssignOp::Set, 1),
            ('+', '=') => (AssignOp::Add, 2),
            ('-', '=') => (AssignOp::Sub, 2),
            ('*', '=') => (AssignOp::Mul, 2),
            ('/', '=') => (AssignOp::Div, 2),
            ('%', '=') => (AssignOp::Rem, 2),
            ('?', '?') if c == '=' => (AssignOp::Coalesce, 3),
            _ => return None,
        })
    }

    fn rest_pipeline(&mut self, first: Elem) -> R<Pipeline> {
        let mut elems = vec![first];
        loop {
            self.skip_ws();
            if self.c() == '|' && self.at(1) != '|' {
                self.i += 1;
                self.skip_nl();
                elems.push(self.elem(false)?);
                continue;
            }
            // PowerShell 7: a pipeline may go on with `|` at the start of the next line.
            if self.c() == '\n' {
                let save = self.i;
                self.skip_nl();
                if self.c() == '|' && self.at(1) != '|' {
                    self.i += 1;
                    self.skip_nl();
                    elems.push(self.elem(false)?);
                    continue;
                }
                self.i = save;
            }
            break;
        }
        Ok(Pipeline { elems })
    }

    /// Does an expression (rather than a command) start here?
    fn expr_start(&self) -> bool {
        let (c, n) = (self.c(), self.at(1));
        match c {
            '$' | '(' | '\'' | '"' | '[' | '{' | '!' | ',' | '@' => true,
            '0'..='9' => {
                // `7z x a.7z` is a command; `5`, `0x1F`, `1kb`, `2.5` are numbers.
                let mut j = self.i;
                while j < self.s.len() && !arg_end(self.s[j]) && !matches!(self.s[j], '(' | '+' | '*' | '/' | '%' | '=' | ']' | '-') {
                    j += 1;
                }
                let w: String = self.s[self.i..j].iter().collect();
                parse_num(&w).is_some() || w.contains("..")
            }
            '.' => n.is_ascii_digit(),
            '-' => {
                if n.is_ascii_digit() || n == '.' || n == '$' || n == '(' {
                    return true;
                }
                let mut j = self.i + 1;
                while j < self.s.len() && word_char(self.s[j]) {
                    j += 1;
                }
                let w: String = self.s[self.i + 1..j].iter().collect::<String>().to_ascii_lowercase();
                matches!(w.as_str(), "not" | "bnot" | "split" | "join")
            }
            '+' => n == '+' || n.is_ascii_digit(),
            _ => false,
        }
    }

    fn elem(&mut self, first: bool) -> R<Elem> {
        self.skip_ws();
        if first && self.expr_start() {
            let e = self.expr()?;
            let r = self.redirs()?;
            return Ok(Elem::Expr(e, r));
        }
        self.command().map(Elem::Cmd)
    }

    fn redirs(&mut self) -> R<Vec<Redir>> {
        let mut v = vec![];
        loop {
            self.skip_ws();
            if !self.is_redir() {
                break;
            }
            v.push(self.redir()?);
        }
        Ok(v)
    }

    fn is_redir(&self) -> bool {
        let (c, n) = (self.c(), self.at(1));
        c == '>' || ((c == '*' || ('1'..='6').contains(&c)) && n == '>')
    }

    fn redir(&mut self) -> R<Redir> {
        let stream = match self.c() {
            '>' => 1,
            '*' => {
                self.i += 1;
                0
            }
            d => {
                self.i += 1;
                d.to_digit(10).unwrap_or(1) as u8
            }
        };
        self.i += 1;
        let append = if self.c() == '>' {
            self.i += 1;
            true
        } else {
            false
        };
        if self.c() == '&' && self.at(1).is_ascii_digit() {
            self.i += 2;
            return Ok(Redir { stream, append, target: None });
        }
        self.skip_ws();
        let target = self.arg_value()?;
        Ok(Redir { stream, append, target: Some(target) })
    }

    fn command(&mut self) -> R<Command> {
        self.skip_ws();
        let mut dot = false;
        let name = if self.c() == '&' && self.at(1) != '&' {
            self.i += 1;
            self.skip_ws();
            self.cmd_name()?
        } else if self.c() == '.' && matches!(self.at(1), ' ' | '\t') {
            self.i += 1;
            dot = true;
            self.skip_ws();
            self.cmd_name()?
        } else {
            CmdName::Word(self.plain_word()?)
        };
        let mut args = vec![];
        let mut redirs = vec![];
        loop {
            self.skip_ws();
            let c = self.c();
            if matches!(c, '\0' | '\n' | ';' | ')' | '}' | '|') || (c == '&' && self.at(1) == '&') {
                break;
            }
            if c == '&' {
                // `cmd &` (a background job): not simulated; ignore the `&`.
                self.i += 1;
                continue;
            }
            if self.is_redir() {
                redirs.push(self.redir()?);
                continue;
            }
            args.push(self.arg()?);
        }
        Ok(Command { name, dot, args, redirs })
    }

    fn cmd_name(&mut self) -> R<CmdName> {
        match self.c() {
            '$' | '(' | '"' | '\'' | '{' => Ok(CmdName::Expr(self.arg_value()?)),
            _ => Ok(CmdName::Word(self.plain_word()?)),
        }
    }

    /// A command name: everything up to a space or a separator.
    fn plain_word(&mut self) -> R<String> {
        let start = self.i;
        while !self.eof() && !arg_end(self.c()) && !matches!(self.c(), '(' | '{' | '"' | '\'' | '&') {
            self.i += 1;
        }
        if self.i == start {
            return self.err(format!("unexpected '{}'", self.c()));
        }
        Ok(self.s[start..self.i].iter().collect())
    }

    fn arg(&mut self) -> R<Arg> {
        let c = self.c();
        if c == '-' && (self.at(1).is_alphabetic() || self.at(1) == '_') {
            let mut j = self.i + 1;
            while j < self.s.len() && (word_char(self.s[j]) || self.s[j] == '-') {
                j += 1;
            }
            let next = self.s.get(j).copied().unwrap_or('\0');
            let name: String = self.s[self.i + 1..j].iter().collect();
            if next == ':' && self.s.get(j + 1) != Some(&':') {
                self.i = j + 1;
                self.skip_ws();
                let v = self.arg_value()?;
                return Ok(Arg::Param(name, Some(v)));
            }
            if arg_end(next) {
                self.i = j;
                return Ok(Arg::Param(name, None));
            }
            // `-o=file`, `-Dkey.x`: a bare word (for native commands).
        }
        if c == '@' && (word_char(self.at(1))) {
            self.i += 1;
            return Ok(Arg::Splat(self.ident()));
        }
        let v = self.arg_value()?;
        let save = self.i;
        self.skip_ws();
        if self.c() == ',' {
            let mut items = vec![v];
            while self.c() == ',' {
                self.i += 1;
                self.skip_nl();
                items.push(self.arg_value()?);
                let save = self.i;
                self.skip_ws();
                if self.c() != ',' {
                    self.i = save;
                    break;
                }
            }
            return Ok(Arg::Value(Expr::Array(items)));
        }
        self.i = save;
        Ok(Arg::Value(v))
    }

    /// One value in argument mode: `$x.Name`, `"a $b"`, `(Get-Date)`,
    /// `@(1)`, `{ … }`, or a bare word (`*.txt`, `$dir/out.log`, `42`).
    fn arg_value(&mut self) -> R<Expr> {
        let line = self.line();
        let c = self.c();
        let mut parts: Vec<StrPart> = vec![];
        let mut single: Option<Expr> = None;
        match c {
            '$' if self.at(1) == '(' || self.at(1) == '{' || word_char(self.at(1)) || matches!(self.at(1), '?' | '_' | '^' | '$') => {
                let p = self.primary()?;
                single = Some(self.postfix(p)?);
            }
            '(' => {
                let p = self.primary()?;
                single = Some(self.postfix(p)?);
            }
            '@' if matches!(self.at(1), '(' | '{' | '"' | '\'') => {
                let p = self.primary()?;
                single = Some(self.postfix(p)?);
            }
            '{' => single = Some(Expr::ScriptBlock(Arc::new(self.script_block()?))),
            '"' | '\'' => single = Some(self.string()?),
            _ => {}
        }
        let ends = arg_end(self.c()) || matches!(self.c(), '{' | '(');
        if ends && let Some(e) = single.take() {
            return Ok(e);
        }
        if let Some(e) = single.take() {
            match e {
                Expr::Const(v) => parts.push(StrPart::Lit(super::value::to_str(&v))),
                Expr::Str(p) => parts.extend(p),
                e => parts.push(StrPart::Sub(vec![expr_stmt(e, line)])),
            }
        }
        let mut lit = String::new();
        let mut plain = true;
        while !self.eof() && !arg_end(self.c()) {
            let c = self.c();
            match c {
                '`' => {
                    self.i += 1;
                    lit.push(escape_char(self.c()));
                    self.i += 1;
                }
                '"' | '\'' => {
                    plain = false;
                    if !lit.is_empty() {
                        parts.push(StrPart::Lit(std::mem::take(&mut lit)));
                    }
                    match self.string()? {
                        Expr::Const(v) => parts.push(StrPart::Lit(super::value::to_str(&v))),
                        Expr::Str(p) => parts.extend(p),
                        _ => {}
                    }
                }
                '$' if word_char(self.at(1)) || matches!(self.at(1), '(' | '{' | '?' | '_') => {
                    plain = false;
                    if !lit.is_empty() {
                        parts.push(StrPart::Lit(std::mem::take(&mut lit)));
                    }
                    let p = self.primary()?;
                    let e = self.postfix(p)?;
                    match e {
                        Expr::Var(r) => parts.push(StrPart::Var(r)),
                        e => parts.push(StrPart::Sub(vec![expr_stmt(e, line)])),
                    }
                }
                _ => {
                    lit.push(c);
                    self.i += 1;
                }
            }
        }
        if parts.is_empty() {
            if lit.is_empty() {
                return self.err(format!("unexpected '{}'", self.c()));
            }
            if plain && let Some(n) = parse_num(&lit) {
                return Ok(Expr::Const(n));
            }
            return Ok(Expr::Const(Val::Str(lit)));
        }
        if !lit.is_empty() {
            parts.push(StrPart::Lit(lit));
        }
        Ok(Expr::Str(parts))
    }

    // ---- expressions ----

    pub(super) fn expr(&mut self) -> R<Expr> {
        self.logical()
    }

    /// `-name` operator at the cursor: (lower-case name, length incl. `-`).
    fn word_op(&self) -> Option<(String, usize)> {
        if self.c() != '-' || !self.at(1).is_alphabetic() {
            return None;
        }
        let mut j = self.i + 1;
        while j < self.s.len() && self.s[j].is_alphabetic() {
            j += 1;
        }
        if j < self.s.len() && (word_char(self.s[j]) || self.s[j] == '-') && self.s[j] != '_' {
            return None;
        }
        let w: String = self.s[self.i + 1..j].iter().collect::<String>().to_ascii_lowercase();
        Some((w, j - self.i))
    }

    fn logical(&mut self) -> R<Expr> {
        let mut l = self.compare()?;
        loop {
            let save = self.i;
            self.skip_ws();
            if self.c() == '?' && self.at(1) == '?' && self.at(2) != '=' {
                self.i += 2;
                self.skip_nl();
                let r = self.compare()?;
                l = Expr::Binary(Bin::Coalesce, Box::new(l), Box::new(r));
                continue;
            }
            let op = match self.word_op() {
                Some((w, n)) if w == "and" || w == "or" || w == "xor" => {
                    self.i += n;
                    match w.as_str() {
                        "and" => Bin::And,
                        "or" => Bin::Or,
                        _ => Bin::Xor,
                    }
                }
                _ => {
                    self.i = save;
                    break;
                }
            };
            self.skip_nl();
            let r = self.compare()?;
            l = Expr::Binary(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn compare(&mut self) -> R<Expr> {
        const OPS: &[&str] = &["eq", "ne", "gt", "ge", "lt", "le", "like", "notlike", "match", "notmatch", "replace", "contains", "notcontains", "in", "notin", "is", "isnot", "as", "split", "join"];
        let mut l = self.bitwise()?;
        loop {
            let save = self.i;
            self.skip_ws();
            let Some((w, n)) = self.word_op() else {
                self.i = save;
                break;
            };
            let (name, cs) = if OPS.contains(&w.as_str()) {
                (w.clone(), false)
            } else if let Some(r) = w.strip_prefix('c').filter(|r| OPS.contains(r) && !matches!(*r, "is" | "isnot" | "as" | "join")) {
                (r.to_string(), true)
            } else if let Some(r) = w.strip_prefix('i').filter(|r| OPS.contains(r) && !matches!(*r, "is" | "isnot" | "as" | "join")) {
                (r.to_string(), false)
            } else {
                self.i = save;
                break;
            };
            self.i += n;
            self.skip_nl();
            let r = self.bitwise()?;
            l = Expr::Binary(Bin::Cmp(name, cs), Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn bitwise(&mut self) -> R<Expr> {
        let mut l = self.additive()?;
        loop {
            let save = self.i;
            self.skip_ws();
            let op = match self.word_op() {
                Some((w, n)) if matches!(w.as_str(), "band" | "bor" | "bxor" | "shl" | "shr") => {
                    self.i += n;
                    match w.as_str() {
                        "band" => Bin::BAnd,
                        "bor" => Bin::BOr,
                        "bxor" => Bin::BXor,
                        "shl" => Bin::Shl,
                        _ => Bin::Shr,
                    }
                }
                _ => {
                    self.i = save;
                    break;
                }
            };
            self.skip_nl();
            let r = self.additive()?;
            l = Expr::Binary(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn additive(&mut self) -> R<Expr> {
        let mut l = self.mult()?;
        loop {
            let save = self.i;
            self.skip_ws();
            let (c, n) = (self.c(), self.at(1));
            let op = if c == '+' && n != '+' && n != '=' {
                Bin::Add
            } else if c == '-' && !n.is_alphabetic() && n != '-' && n != '=' {
                Bin::Sub
            } else {
                self.i = save;
                break;
            };
            self.i += 1;
            self.skip_nl();
            let r = self.mult()?;
            l = Expr::Binary(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn mult(&mut self) -> R<Expr> {
        let mut l = self.format()?;
        loop {
            let save = self.i;
            self.skip_ws();
            let (c, n) = (self.c(), self.at(1));
            let op = match c {
                '*' if n != '=' && n != '>' => Bin::Mul,
                '/' if n != '=' => Bin::Div,
                '%' if n != '=' => Bin::Rem,
                _ => {
                    self.i = save;
                    break;
                }
            };
            self.i += 1;
            self.skip_nl();
            let r = self.format()?;
            l = Expr::Binary(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn format(&mut self) -> R<Expr> {
        let mut l = self.range()?;
        loop {
            let save = self.i;
            self.skip_ws();
            match self.word_op() {
                Some((w, n)) if w == "f" => {
                    self.i += n;
                    self.skip_nl();
                    let r = self.range()?;
                    l = Expr::Binary(Bin::Format, Box::new(l), Box::new(r));
                }
                _ => {
                    self.i = save;
                    break;
                }
            }
        }
        Ok(l)
    }

    fn range(&mut self) -> R<Expr> {
        let l = self.comma()?;
        let save = self.i;
        self.skip_ws();
        if self.c() == '.' && self.at(1) == '.' {
            self.i += 2;
            self.skip_nl();
            let r = self.comma()?;
            return Ok(Expr::Range(Box::new(l), Box::new(r)));
        }
        self.i = save;
        Ok(l)
    }

    fn comma(&mut self) -> R<Expr> {
        let first = self.unary()?;
        if self.no_comma {
            return Ok(first);
        }
        let mut items = vec![first];
        loop {
            let save = self.i;
            self.skip_ws();
            if self.c() != ',' {
                self.i = save;
                break;
            }
            self.i += 1;
            self.skip_nl();
            items.push(self.unary()?);
        }
        Ok(if items.len() == 1 { items.pop().unwrap() } else { Expr::Array(items) })
    }

    fn operand_start(&self) -> bool {
        let (c, n) = (self.c(), self.at(1));
        matches!(c, '$' | '(' | '@' | '\'' | '"' | '[' | '{' | '0'..='9' | '!') || (c == '.' && n.is_ascii_digit()) || (c == '-' && (n.is_ascii_digit() || n == '$' || n == '('))
    }

    fn unary(&mut self) -> R<Expr> {
        self.skip_ws();
        let (c, n) = (self.c(), self.at(1));
        let un = |op: Un, e: Expr| Ok(Expr::Unary(op, Box::new(e)));
        if c == '!' {
            self.i += 1;
            self.skip_nl();
            return un(Un::Not, self.unary()?);
        }
        if let Some((w, len)) = self.word_op() {
            let op = match w.as_str() {
                "not" => Some(Un::Not),
                "bnot" => Some(Un::BNot),
                "split" => Some(Un::Split),
                "join" => Some(Un::Join),
                _ => None,
            };
            if let Some(op) = op {
                self.i += len;
                self.skip_nl();
                return un(op, self.unary()?);
            }
        }
        if (c == '+' && n == '+') || (c == '-' && n == '-') {
            self.i += 2;
            let t = self.unary()?;
            return Ok(Expr::IncDec { target: Box::new(t), delta: if c == '+' { 1 } else { -1 }, post: false });
        }
        if c == '-' && !n.is_alphabetic() {
            self.i += 1;
            self.skip_ws();
            let e = self.unary()?;
            return Ok(match e {
                Expr::Const(Val::Int(i)) => Expr::Const(Val::Int(-i)),
                Expr::Const(Val::Num(f)) => Expr::Const(Val::Num(-f)),
                e => Expr::Unary(Un::Neg, Box::new(e)),
            });
        }
        if c == '+' {
            self.i += 1;
            self.skip_ws();
            return un(Un::Plus, self.unary()?);
        }
        if c == ',' {
            self.i += 1;
            self.skip_nl();
            return un(Un::Comma, self.unary()?);
        }
        if c == '[' {
            let t = self.bracket_text()?.trim().to_ascii_lowercase();
            if self.c() == ':' && self.at(1) == ':' {
                return self.postfix(Expr::Type(t));
            }
            let save = self.i;
            self.skip_ws();
            if self.operand_start() {
                let inner = self.unary()?;
                return Ok(Expr::Cast(t, Box::new(inner)));
            }
            self.i = save;
            return self.postfix(Expr::Type(t));
        }
        let p = self.primary()?;
        self.postfix(p)
    }

    fn postfix(&mut self, mut e: Expr) -> R<Expr> {
        loop {
            let (c, n) = (self.c(), self.at(1));
            if c == '.' && n != '.' && !n.is_whitespace() && n != '\0' {
                self.i += 1;
                e = self.member(e, false)?;
                continue;
            }
            if c == '?' && n == '.' {
                // `?.` (null-conditional): the simulator treats it like `.`.
                self.i += 2;
                e = self.member(e, false)?;
                continue;
            }
            if c == ':' && n == ':' {
                self.i += 2;
                e = self.member(e, true)?;
                continue;
            }
            if c == '[' {
                self.i += 1;
                self.skip_nl();
                let saved = self.no_comma;
                self.no_comma = false;
                let ix = self.expr()?;
                self.no_comma = saved;
                self.skip_nl();
                self.expect(']')?;
                e = Expr::Index(Box::new(e), Box::new(ix));
                continue;
            }
            if ((c == '+' && n == '+') || (c == '-' && n == '-')) && is_lvalue(&e) {
                self.i += 2;
                e = Expr::IncDec { target: Box::new(e), delta: if c == '+' { 1 } else { -1 }, post: true };
                continue;
            }
            break;
        }
        Ok(e)
    }

    /// After `.` / `::`: a property or a method call.
    fn member(&mut self, target: Expr, stat: bool) -> R<Expr> {
        let name = match self.c() {
            '$' => self.variable()?,
            '\'' | '"' => self.string()?,
            '(' => self.primary()?,
            c if word_char(c) => Expr::Const(Val::Str(self.ident())),
            c => return self.err(format!("unexpected '{c}' after '.'")),
        };
        if self.c() == '(' {
            let Expr::Const(Val::Str(m)) = name else { return self.err("a method name must be a plain name") };
            let args = self.call_args()?;
            return Ok(Expr::Call { target: Box::new(target), name: m, args, stat });
        }
        Ok(Expr::Member { target: Box::new(target), name: Box::new(name), stat })
    }

    fn call_args(&mut self) -> R<Vec<Expr>> {
        self.expect('(')?;
        let saved = self.no_comma;
        self.no_comma = true;
        let mut v = vec![];
        self.skip_nl();
        if self.c() == ')' {
            self.i += 1;
            self.no_comma = saved;
            return Ok(v);
        }
        loop {
            self.skip_nl();
            v.push(self.expr()?);
            self.skip_nl();
            match self.c() {
                ',' => self.i += 1,
                ')' => {
                    self.i += 1;
                    break;
                }
                _ => return self.err("expected ',' or ')' in the method arguments"),
            }
        }
        self.no_comma = saved;
        Ok(v)
    }

    fn primary(&mut self) -> R<Expr> {
        self.skip_ws();
        let (c, n) = (self.c(), self.at(1));
        match c {
            '$' => self.variable(),
            '@' => match n {
                '(' => {
                    self.i += 2;
                    let v = self.stmts(Some(')'))?;
                    self.expect(')')?;
                    Ok(Expr::ArraySub(v))
                }
                '{' => {
                    self.i += 2;
                    self.hash()
                }
                '"' | '\'' => self.here_string(),
                _ => self.err("unexpected '@'"),
            },
            '(' => {
                self.i += 1;
                let saved = self.no_comma;
                self.no_comma = false;
                self.skip_nl();
                if self.c() == ')' {
                    self.i += 1;
                    self.no_comma = saved;
                    return Ok(Expr::ArraySub(vec![]));
                }
                let st = self.stmt()?;
                self.skip_nl();
                self.expect(')')?;
                self.no_comma = saved;
                Ok(Expr::Paren(Box::new(st)))
            }
            '{' => Ok(Expr::ScriptBlock(Arc::new(self.script_block()?))),
            '\'' | '"' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}' => self.string(),
            '[' => {
                let t = self.bracket_text()?.trim().to_ascii_lowercase();
                Ok(Expr::Type(t))
            }
            c if c.is_ascii_digit() || (c == '.' && n.is_ascii_digit()) => self.number(),
            '\0' => self.err("unexpected end of the script"),
            c => self.err(format!("unexpected '{c}' in an expression")),
        }
    }

    fn number(&mut self) -> R<Expr> {
        let start = self.i;
        if self.c() == '0' && matches!(self.at(1), 'x' | 'X') {
            self.i += 2;
            while self.c().is_ascii_hexdigit() {
                self.i += 1;
            }
        } else {
            while self.c().is_ascii_digit() {
                self.i += 1;
            }
            if self.c() == '.' && self.at(1).is_ascii_digit() {
                self.i += 1;
                while self.c().is_ascii_digit() {
                    self.i += 1;
                }
            }
            if matches!(self.c(), 'e' | 'E') && (self.at(1).is_ascii_digit() || (matches!(self.at(1), '+' | '-') && self.at(2).is_ascii_digit())) {
                self.i += 2;
                while self.c().is_ascii_digit() {
                    self.i += 1;
                }
            }
        }
        // Suffixes: kb mb gb tb pb, l, d.
        let rest: String = self.s[self.i..(self.i + 2).min(self.s.len())].iter().collect::<String>().to_ascii_lowercase();
        if ["kb", "mb", "gb", "tb", "pb"].contains(&rest.as_str()) {
            self.i += 2;
        } else if matches!(self.c(), 'l' | 'L' | 'd' | 'D') && !word_char(self.at(1)) {
            self.i += 1;
        }
        let t: String = self.s[start..self.i].iter().collect();
        let t = t.trim_end_matches(['d', 'D']);
        if word_char(self.c()) {
            return self.err(format!("bad number '{t}{}'", self.c()));
        }
        parse_num(t).map(Expr::Const).ok_or_else(|| format!("line {}: bad number '{t}'", self.line()))
    }

    fn variable(&mut self) -> R<Expr> {
        self.expect('$')?;
        let c = self.c();
        if c == '(' {
            self.i += 1;
            let v = self.stmts(Some(')'))?;
            self.expect(')')?;
            return Ok(Expr::SubExpr(v));
        }
        let (scope, name) = if c == '{' {
            self.i += 1;
            let start = self.i;
            while !self.eof() && self.c() != '}' {
                self.i += 1;
            }
            let t: String = self.s[start..self.i].iter().collect();
            self.expect('}')?;
            match t.split_once(':') {
                Some((s, n)) if is_scope(s) => (s.to_ascii_lowercase(), n.to_string()),
                _ => (String::new(), t),
            }
        } else if matches!(c, '?' | '^' | '$') {
            self.i += 1;
            (String::new(), c.to_string())
        } else {
            let w = self.ident();
            if w.is_empty() {
                return self.err("expected a variable name after '$'");
            }
            if self.c() == ':' && self.at(1) != ':' && is_scope(&w) && (word_char(self.at(1))) {
                self.i += 1;
                let n = self.ident();
                (w.to_ascii_lowercase(), n)
            } else {
                (String::new(), w)
            }
        };
        Ok(Expr::Var(VarRef { scope, name }))
    }

    fn hash(&mut self) -> R<Expr> {
        let mut items = vec![];
        let saved = self.no_comma;
        self.no_comma = false;
        loop {
            self.skip_seps();
            if self.c() == '}' {
                self.i += 1;
                break;
            }
            if self.eof() {
                return self.err("missing '}' to end the hash table");
            }
            let key = match self.c() {
                '\'' | '"' => self.string()?,
                '$' | '(' => {
                    let p = self.primary()?;
                    self.postfix(p)?
                }
                c if word_char(c) || c == '-' => {
                    let start = self.i;
                    while !self.eof() && (word_char(self.c()) || matches!(self.c(), '-' | '.')) {
                        self.i += 1;
                    }
                    let w: String = self.s[start..self.i].iter().collect();
                    Expr::Const(Val::Str(w))
                }
                c => return self.err(format!("unexpected '{c}' in a hash table")),
            };
            self.skip_ws();
            self.expect('=')?;
            self.skip_nl();
            let v = self.stmt()?;
            items.push((key, v));
            self.skip_ws();
            if !matches!(self.c(), '\n' | ';' | '}') {
                return self.err(format!("unexpected '{}' in a hash table", self.c()));
            }
        }
        self.no_comma = saved;
        Ok(Expr::Hash(items))
    }

    // ---- strings ----

    fn string(&mut self) -> R<Expr> {
        match self.c() {
            '\'' | '\u{2018}' | '\u{2019}' => {
                self.i += 1;
                let mut s = String::new();
                loop {
                    if self.eof() {
                        return self.err("missing the closing ' of a string");
                    }
                    let c = self.c();
                    if matches!(c, '\'' | '\u{2018}' | '\u{2019}') {
                        if matches!(self.at(1), '\'' | '\u{2018}' | '\u{2019}') {
                            s.push('\'');
                            self.i += 2;
                            continue;
                        }
                        self.i += 1;
                        break;
                    }
                    s.push(c);
                    self.i += 1;
                }
                Ok(Expr::Const(Val::Str(s)))
            }
            _ => {
                self.i += 1;
                let parts = self.dq_parts(None)?;
                Ok(str_expr(parts))
            }
        }
    }

    /// The inside of a `"…"` string (up to and past the closing quote), or
    /// of a here-string (`end`: where its content ends).
    fn dq_parts(&mut self, end: Option<usize>) -> R<Vec<StrPart>> {
        let line = self.line();
        let mut parts = vec![];
        let mut lit = String::new();
        loop {
            if let Some(e) = end
                && self.i >= e
            {
                break;
            }
            if self.eof() {
                return self.err("missing the closing \" of a string");
            }
            let c = self.c();
            match c {
                '"' | '\u{201c}' | '\u{201d}' if end.is_none() => {
                    if matches!(self.at(1), '"' | '\u{201c}' | '\u{201d}') {
                        lit.push('"');
                        self.i += 2;
                        continue;
                    }
                    self.i += 1;
                    break;
                }
                '`' => {
                    self.i += 1;
                    if self.c() == 'u' && self.at(1) == '{' {
                        let close = self.s[self.i..].iter().position(|c| *c == '}').map(|p| p + self.i);
                        if let Some(close) = close {
                            let hex: String = self.s[self.i + 2..close].iter().collect();
                            if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                                lit.push(ch);
                            }
                            self.i = close + 1;
                            continue;
                        }
                    }
                    lit.push(escape_char(self.c()));
                    self.i += 1;
                }
                '$' => {
                    let n = self.at(1);
                    if n == '(' || n == '{' || word_char(n) || matches!(n, '?' | '^') {
                        if !lit.is_empty() {
                            parts.push(StrPart::Lit(std::mem::take(&mut lit)));
                        }
                        match self.variable()? {
                            Expr::Var(r) => parts.push(StrPart::Var(r)),
                            Expr::SubExpr(v) => parts.push(StrPart::Sub(v)),
                            e => parts.push(StrPart::Sub(vec![expr_stmt(e, line)])),
                        }
                    } else {
                        lit.push('$');
                        self.i += 1;
                    }
                }
                c => {
                    lit.push(c);
                    self.i += 1;
                }
            }
        }
        if !lit.is_empty() {
            parts.push(StrPart::Lit(lit));
        }
        Ok(parts)
    }

    fn here_string(&mut self) -> R<Expr> {
        let quote = self.at(1);
        self.i += 2;
        while matches!(self.c(), ' ' | '\t' | '\r') {
            self.i += 1;
        }
        if self.c() != '\n' {
            return self.err("a here-string's text starts on the line after @\" (or @')");
        }
        self.i += 1;
        let content = self.i;
        // The end: a line that starts with "@ (or '@).
        let mut j = self.i;
        let end = loop {
            if j >= self.s.len() {
                return self.err(format!("missing the {quote}@ that ends the here-string"));
            }
            let line_start = j == content || self.s[j - 1] == '\n';
            if line_start && self.s[j] == quote && self.s.get(j + 1) == Some(&'@') {
                break j;
            }
            j += 1;
        };
        // The text ends before the newline that precedes the closing line.
        let mut text_end = end;
        if text_end > content && self.s[text_end - 1] == '\n' {
            text_end -= 1;
            if text_end > content && self.s[text_end - 1] == '\r' {
                text_end -= 1;
            }
        }
        let e = if quote == '\'' {
            let t: String = self.s[content..text_end].iter().collect();
            Expr::Const(Val::Str(t))
        } else {
            self.i = content;
            let parts = self.dq_parts(Some(text_end))?;
            str_expr(parts)
        };
        self.i = end + 2;
        Ok(e)
    }
}

fn is_scope(s: &str) -> bool {
    matches!(s.to_ascii_lowercase().as_str(), "script" | "global" | "local" | "private" | "env" | "using" | "variable")
}

/// `` `n `` and friends.
fn escape_char(c: char) -> char {
    match c {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        '0' => '\0',
        'a' => '\u{7}',
        'b' => '\u{8}',
        'e' => '\u{1b}',
        'f' => '\u{c}',
        'v' => '\u{b}',
        c => c,
    }
}

fn str_expr(parts: Vec<StrPart>) -> Expr {
    if parts.iter().all(|p| matches!(p, StrPart::Lit(_))) {
        let s: String = parts.into_iter().map(|p| if let StrPart::Lit(s) = p { s } else { String::new() }).collect();
        return Expr::Const(Val::Str(s));
    }
    Expr::Str(parts)
}

fn expr_stmt(e: Expr, line: u32) -> Stmt {
    Stmt { line, kind: S::Pipe(Pipeline { elems: vec![Elem::Expr(e, vec![])] }, vec![]) }
}

/// A statement used where a pipeline is expected (`if ($x = f)`).
pub fn to_pipeline(st: Stmt) -> Pipeline {
    match st.kind {
        S::Pipe(p, chain) if chain.is_empty() => p,
        kind => Pipeline { elems: vec![Elem::Expr(Expr::Paren(Box::new(Stmt { line: st.line, kind })), vec![])] },
    }
}

pub fn is_lvalue(e: &Expr) -> bool {
    match e {
        Expr::Var(_) | Expr::Member { stat: false, .. } | Expr::Index(..) => true,
        Expr::Cast(_, inner) => is_lvalue(inner),
        Expr::Array(items) => items.iter().all(is_lvalue),
        _ => false,
    }
}
