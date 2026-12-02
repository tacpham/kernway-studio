//! Parser for sh / bash scripts: commands, pipelines, `&&` / `||`, `if`,
//! `while` / `until`, `for` (both kinds), `case`, `{ }`, `( )`, `(( ))`,
//! `[[ ]]`, functions, assignments (arrays too), redirections and here
//! documents, and words with every quoting and expansion form.
//!
//! One pass over the characters (the shell's grammar depends on where a
//! word is, so there is no separate lexer). Every character keeps its line,
//! so commands keep theirs after here-document bodies are taken out.

use super::ast::*;
use std::sync::Arc;

pub fn parse(text: &str) -> Result<Vec<Cmd>, String> {
    let mut p = P::new(text, 1);
    let cmds = p.list(&[])?;
    p.blank_lines();
    if p.i < p.c.len() {
        return Err(format!("line {}: unexpected `{}`", p.line(), p.rest_word()));
    }
    Ok(cmds)
}

/// Parse `text` as one word (here-document bodies, `eval` arguments…).
pub fn parse_word_text(text: &str, line: u32, double: bool) -> Result<Word, String> {
    let mut p = P::new(text, line);
    if double {
        // Like a here-document body: `"` is an ordinary character.
        let parts = p.double_parts(Some(()))?;
        return Ok(Word { parts: vec![Part::Double(parts)] });
    }
    p.word_until(&[], true)
}

const RESERVED_STOPS: &[&str] = &["then", "elif", "else", "fi", "do", "done", "esac", "}", "in"];

struct P {
    c: Vec<char>,
    lines: Vec<u32>,
    i: usize,
    last_line: u32,
}

fn is_meta(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | ';' | '&' | '|' | '<' | '>' | '(' | ')')
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

impl P {
    fn new(text: &str, first_line: u32) -> P {
        let c: Vec<char> = text.chars().collect();
        let mut lines = Vec::with_capacity(c.len());
        let mut l = first_line;
        for ch in &c {
            lines.push(l);
            if *ch == '\n' {
                l += 1;
            }
        }
        P { c, lines, i: 0, last_line: l }
    }

    fn line(&self) -> u32 {
        self.lines.get(self.i).copied().unwrap_or(self.last_line)
    }

    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    fn peek_at(&self, k: usize) -> Option<char> {
        self.c.get(self.i + k).copied()
    }

    fn at(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(k, ch)| self.peek_at(k) == Some(ch))
    }

    fn eat(&mut self, s: &str) -> bool {
        if self.at(s) {
            self.i += s.chars().count();
            true
        } else {
            false
        }
    }

    fn err<T>(&self, what: &str) -> Result<T, String> {
        Err(format!("line {}: {what}", self.line()))
    }

    fn rest_word(&self) -> String {
        self.c[self.i..].iter().take_while(|c| !c.is_whitespace()).take(20).collect()
    }

    /// Spaces, tabs, `\`-newline and comments (not the newline).
    fn blank(&mut self) {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r') => self.i += 1,
                Some('\\') if self.peek_at(1) == Some('\n') => self.i += 2,
                Some('#') => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.i += 1;
                    }
                }
                _ => return,
            }
        }
    }

    /// Blanks and newlines.
    fn blank_lines(&mut self) {
        loop {
            self.blank();
            if self.peek() == Some('\n') {
                self.i += 1;
            } else {
                return;
            }
        }
    }

    /// The next bare word, not consumed (for reserved words).
    fn peek_word(&self) -> String {
        let mut k = self.i;
        let mut s = String::new();
        while let Some(&c) = self.c.get(k) {
            if is_meta(c) || c == '"' || c == '\'' || c == '\\' || c == '$' || c == '`' {
                break;
            }
            s.push(c);
            k += 1;
        }
        // `{` / `}` / `!` alone; `((` / `[[` as they are.
        s
    }

    fn at_word(&self, w: &str) -> bool {
        self.peek_word() == w
    }

    fn eat_word(&mut self, w: &str) -> bool {
        if self.at_word(w) {
            self.i += w.chars().count();
            true
        } else {
            false
        }
    }

    fn expect_word(&mut self, w: &str) -> Result<(), String> {
        self.blank_lines();
        if self.eat_word(w) { Ok(()) } else { self.err(&format!("`{w}` expected, found `{}`", self.rest_word())) }
    }

    /// Commands until one of `stops` (reserved words or `)` / `;;`…), or the end.
    fn list(&mut self, stops: &[&str]) -> Result<Vec<Cmd>, String> {
        let mut out = vec![];
        loop {
            // Separators between commands.
            loop {
                self.blank_lines();
                if self.peek() == Some(';') && !self.at(";;") && !self.at(";&") {
                    self.i += 1;
                } else {
                    break;
                }
            }
            if self.i >= self.c.len() {
                break;
            }
            if stops.iter().any(|s| if s.chars().all(is_name) || *s == "}" { self.at_word(s) } else { self.at(s) }) {
                break;
            }
            if self.peek() == Some(')') && !stops.contains(&")") {
                return self.err("unexpected `)`");
            }
            let mut cmd = self.and_or()?;
            self.blank();
            if self.peek() == Some('&') && !self.at("&&") && !self.at("&>") {
                self.i += 1;
                cmd = Cmd::Background { line: cmd.line(), cmd: Box::new(cmd) };
            }
            out.push(cmd);
            self.blank();
            match self.peek() {
                Some(';') if !self.at(";;") && !self.at(";&") => self.i += 1,
                Some('\n') => self.i += 1,
                _ => {}
            }
        }
        Ok(out)
    }

    fn and_or(&mut self) -> Result<Cmd, String> {
        let first = self.pipeline()?;
        let mut rest = vec![];
        loop {
            self.blank();
            let and = if self.eat("&&") {
                true
            } else if self.eat("||") {
                false
            } else {
                break;
            };
            self.blank_lines();
            rest.push((and, self.pipeline()?));
        }
        if rest.is_empty() {
            return Ok(first);
        }
        Ok(Cmd::AndOr { line: first.line(), first: Box::new(first), rest })
    }

    fn pipeline(&mut self) -> Result<Cmd, String> {
        self.blank();
        let line = self.line();
        let mut negate = false;
        if self.peek() == Some('!') && self.peek_at(1).is_some_and(|c| c == ' ' || c == '\t') {
            self.i += 1;
            negate = true;
        }
        let mut cmds = vec![self.command()?];
        loop {
            self.blank();
            if self.peek() == Some('|') && !self.at("||") {
                self.i += 1;
                self.eat("&");
                self.blank_lines();
                cmds.push(self.command()?);
            } else {
                break;
            }
        }
        if cmds.len() == 1 && !negate {
            return Ok(cmds.pop().expect("one"));
        }
        Ok(Cmd::Pipeline { line, negate, cmds })
    }

    fn command(&mut self) -> Result<Cmd, String> {
        self.blank();
        let line = self.line();
        let w = self.peek_word();
        let cmd = match w.as_str() {
            "if" => self.if_()?,
            "while" | "until" => {
                self.i += w.len();
                let cond = self.list(&["do"])?;
                self.expect_word("do")?;
                let body = self.list(&["done"])?;
                self.expect_word("done")?;
                Cmd::While { line, until: w == "until", cond, body, redirs: vec![] }
            }
            "for" => self.for_()?,
            "case" => self.case()?,
            "{" => {
                self.i += 1;
                let body = self.list(&["}"])?;
                self.expect_word("}")?;
                Cmd::Group { line, body, redirs: vec![] }
            }
            "[[" => {
                self.i += 2;
                Cmd::Cond { line, toks: self.cond_toks()? }
            }
            "function" => {
                self.i += w.len();
                self.blank();
                let name = self.peek_word();
                if name.is_empty() {
                    return self.err("a function name expected");
                }
                self.i += name.chars().count();
                self.blank();
                if self.eat("(") {
                    self.blank();
                    if !self.eat(")") {
                        return self.err("`)` expected");
                    }
                }
                self.blank_lines();
                let body = self.command()?;
                return Ok(Cmd::Function { line, name, body: Arc::new(body) });
            }
            _ if self.at("((") => {
                self.i += 2;
                let expr = self.until_double_paren()?;
                Cmd::Arith { line, expr }
            }
            _ if self.peek() == Some('(') => {
                self.i += 1;
                let body = self.list(&[")"])?;
                self.blank_lines();
                if !self.eat(")") {
                    return self.err("`)` expected");
                }
                Cmd::Subshell { line, body, redirs: vec![] }
            }
            _ => {
                // `name() { … }`
                if !w.is_empty() && w.chars().all(|c| is_name(c) || c == '-' || c == '.' || c == ':') {
                    let save = self.i;
                    self.i += w.chars().count();
                    self.blank();
                    if self.eat("(") {
                        self.blank();
                        if self.eat(")") {
                            self.blank_lines();
                            let body = self.command()?;
                            return Ok(Cmd::Function { line, name: w, body: Arc::new(body) });
                        }
                    }
                    self.i = save;
                }
                return self.simple();
            }
        };
        // Redirections after a compound command.
        let mut redirs = vec![];
        loop {
            self.blank();
            match self.redir()? {
                Some(r) => redirs.push(r),
                None => break,
            }
        }
        Ok(with_redirs(cmd, redirs))
    }

    fn if_(&mut self) -> Result<Cmd, String> {
        let line = self.line();
        self.i += 2;
        let mut branches = vec![];
        let mut otherwise = None;
        let cond = self.list(&["then"])?;
        self.expect_word("then")?;
        let body = self.list(&["elif", "else", "fi"])?;
        branches.push((cond, body));
        loop {
            self.blank_lines();
            if self.eat_word("elif") {
                let cond = self.list(&["then"])?;
                self.expect_word("then")?;
                let body = self.list(&["elif", "else", "fi"])?;
                branches.push((cond, body));
            } else if self.eat_word("else") {
                otherwise = Some(self.list(&["fi"])?);
            } else {
                break;
            }
        }
        self.expect_word("fi")?;
        Ok(Cmd::If { line, branches, otherwise, redirs: vec![] })
    }

    fn for_(&mut self) -> Result<Cmd, String> {
        let line = self.line();
        self.i += 3;
        self.blank();
        if self.eat("((") {
            let expr = self.until_double_paren()?;
            let parts: Vec<&str> = expr.splitn(3, ';').collect();
            if parts.len() != 3 {
                return self.err("for ((init; condition; step)) expected");
            }
            self.do_separator();
            let (body, done) = self.loop_body()?;
            if !done {
                return self.err("`done` expected");
            }
            return Ok(Cmd::ForArith { line, init: parts[0].trim().into(), cond: parts[1].trim().into(), step: parts[2].trim().into(), body, redirs: vec![] });
        }
        let var = self.peek_word();
        if var.is_empty() || !var.chars().all(is_name) {
            return self.err("a variable name expected after `for`");
        }
        self.i += var.len();
        self.blank_lines();
        let items = if self.eat_word("in") {
            let mut v = vec![];
            loop {
                self.blank();
                match self.peek() {
                    None | Some(';' | '\n') => break,
                    _ => v.push(self.word_until(&[], false)?),
                }
            }
            Some(v)
        } else {
            None
        };
        self.do_separator();
        let (body, _) = self.loop_body()?;
        Ok(Cmd::For { line, var, items, body, redirs: vec![] })
    }

    fn do_separator(&mut self) {
        self.blank();
        if self.peek() == Some(';') {
            self.i += 1;
        }
        self.blank_lines();
    }

    /// `do … done` (or `{ … }`).
    fn loop_body(&mut self) -> Result<(Vec<Cmd>, bool), String> {
        self.blank_lines();
        if self.eat_word("{") {
            let b = self.list(&["}"])?;
            self.expect_word("}")?;
            return Ok((b, true));
        }
        self.expect_word("do")?;
        let b = self.list(&["done"])?;
        self.expect_word("done")?;
        Ok((b, true))
    }

    fn case(&mut self) -> Result<Cmd, String> {
        let line = self.line();
        self.i += 4;
        self.blank();
        let word = self.word_until(&[], false)?;
        self.blank_lines();
        self.expect_word("in")?;
        let mut arms = vec![];
        loop {
            self.blank_lines();
            if self.eat_word("esac") {
                break;
            }
            if self.i >= self.c.len() {
                return self.err("`esac` expected");
            }
            self.eat("(");
            let mut pats = vec![];
            loop {
                self.blank();
                pats.push(self.word_until(&['|', ')'], false)?);
                self.blank();
                if self.eat("|") {
                    continue;
                }
                if self.eat(")") {
                    break;
                }
                return self.err("`)` expected after a case pattern");
            }
            let body = self.list(&[";;&", ";;", ";&", "esac"])?;
            self.blank_lines();
            let go_on = if self.eat(";;&") || self.eat(";&") {
                true
            } else {
                self.eat(";;");
                false
            };
            arms.push((pats, body, go_on));
        }
        Ok(Cmd::Case { line, word, arms, redirs: vec![] })
    }

    /// The text up to the matching `))`.
    fn until_double_paren(&mut self) -> Result<String, String> {
        let mut depth = 0;
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if c == ')' && depth == 0 && self.peek_at(1) == Some(')') {
                self.i += 2;
                return Ok(s);
            }
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            s.push(c);
            self.i += 1;
        }
        self.err("`))` expected")
    }

    fn cond_toks(&mut self) -> Result<Vec<CondTok>, String> {
        let mut v = vec![];
        loop {
            self.blank_lines();
            if self.eat("]]") {
                return Ok(v);
            }
            if self.i >= self.c.len() {
                return self.err("`]]` expected");
            }
            let regex = matches!(v.last(), Some(CondTok::Word(w)) if w.bare() == Some("=~"));
            if regex {
                v.push(CondTok::Word(self.regex_word()?));
                continue;
            }
            for op in ["&&", "||", "(", ")"] {
                if self.eat(op) {
                    v.push(CondTok::Op(op.into()));
                    break;
                }
            }
            if matches!(v.last(), Some(CondTok::Op(_))) && self.c.get(self.i.saturating_sub(1)).is_some_and(|c| matches!(c, '&' | '|' | '(' | ')')) {
                continue;
            }
            if self.peek() == Some('!') && self.peek_at(1).is_some_and(|c| c == ' ') {
                self.i += 1;
                v.push(CondTok::Op("!".into()));
                continue;
            }
            if matches!(self.peek(), Some('<' | '>')) {
                let c = self.peek().expect("checked");
                self.i += 1;
                v.push(CondTok::Word(Word::lit(&c.to_string())));
                continue;
            }
            v.push(CondTok::Word(self.word_until(&[], false)?));
        }
    }

    /// The right side of `=~`: up to a blank outside parentheses.
    fn regex_word(&mut self) -> Result<Word, String> {
        let mut parts = vec![];
        let mut lit = String::new();
        let mut depth = 0;
        while let Some(c) = self.peek() {
            if depth == 0 && (c == ' ' || c == '\t' || c == '\n') {
                break;
            }
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            if c == '\'' || c == '"' || c == '$' || c == '\\' {
                if !lit.is_empty() {
                    parts.push(Part::Lit(std::mem::take(&mut lit)));
                }
                let w = self.word_until(&[' ', '\t', '\n', '(', ')', '|'], false)?;
                parts.extend(w.parts);
                continue;
            }
            lit.push(c);
            self.i += 1;
        }
        if !lit.is_empty() {
            parts.push(Part::Lit(lit));
        }
        Ok(Word { parts })
    }

    fn simple(&mut self) -> Result<Cmd, String> {
        let line = self.line();
        let mut assigns = vec![];
        let mut words = vec![];
        let mut redirs = vec![];
        loop {
            self.blank();
            match self.peek() {
                None | Some('\n' | ';' | '&' | '|' | ')') => {
                    if self.peek() == Some('&') && self.at("&>") {
                    } else {
                        break;
                    }
                }
                Some('(') => return self.err("unexpected `(`"),
                _ => {}
            }
            if let Some(r) = self.redir()? {
                redirs.push(r);
                continue;
            }
            if words.is_empty()
                && let Some(a) = self.assignment()?
            {
                assigns.push(a);
                continue;
            }
            // `declare -A m=([k]=v)`, `local a=(1 2)`: a declaration builtin's
            // array assignment is one argument (the builtin parses it), not a
            // `(` the command cannot have.
            if words.first().and_then(Word::plain).is_some_and(|w| matches!(w.as_str(), "declare" | "typeset" | "local" | "export" | "readonly")) {
                let start = self.i;
                if let Some(a) = self.assignment()?
                    && matches!(a.value, AssignValue::Array(_))
                {
                    let text: String = self.c[start..self.i].iter().collect();
                    words.push(Word::lit(&text));
                    continue;
                }
                self.i = start;
            }
            words.push(self.word_until(&[], false)?);
        }
        if assigns.is_empty() && words.is_empty() && redirs.is_empty() {
            return self.err(&format!("a command expected, found `{}`", self.rest_word()));
        }
        Ok(Cmd::Simple { line, assigns, words, redirs })
    }

    /// `NAME=…`, `NAME+=…`, `NAME[i]=…`, `NAME=(…)`.
    fn assignment(&mut self) -> Result<Option<Assign>, String> {
        let start = self.i;
        if !self.peek().is_some_and(is_name_start) {
            return Ok(None);
        }
        let mut name = String::new();
        while let Some(c) = self.peek().filter(|c| is_name(*c)) {
            name.push(c);
            self.i += 1;
        }
        let mut index = None;
        if self.peek() == Some('[') {
            self.i += 1;
            index = Some(self.word_until(&[']'], true)?);
            if !self.eat("]") {
                self.i = start;
                return Ok(None);
            }
        }
        let append = self.eat("+=");
        if !append && !self.eat("=") {
            self.i = start;
            return Ok(None);
        }
        if self.peek() == Some('(') {
            self.i += 1;
            let mut items = vec![];
            loop {
                self.blank_lines();
                if self.eat(")") {
                    break;
                }
                if self.i >= self.c.len() {
                    return self.err("`)` expected");
                }
                let mut key = None;
                if self.peek() == Some('[') {
                    let save = self.i;
                    self.i += 1;
                    let k = self.word_until(&[']'], true)?;
                    if self.eat("]=") {
                        key = Some(k);
                    } else {
                        self.i = save;
                    }
                }
                items.push((key, self.word_until(&[], false)?));
            }
            return Ok(Some(Assign { name, index, append, value: AssignValue::Array(items) }));
        }
        let value = if self.peek().is_none_or(is_meta) { Word::default() } else { self.word_until(&[], false)? };
        Ok(Some(Assign { name, index, append, value: AssignValue::Scalar(value) }))
    }

    fn redir(&mut self) -> Result<Option<Redir>, String> {
        let start = self.i;
        let mut fd = None;
        let mut digits = String::new();
        while let Some(c) = self.peek().filter(|c| c.is_ascii_digit()) {
            digits.push(c);
            self.i += 1;
        }
        if !digits.is_empty() {
            if matches!(self.peek(), Some('<' | '>')) {
                fd = digits.parse().ok();
            } else {
                self.i = start;
                return Ok(None);
            }
        }
        let op = if self.eat("&>>") {
            RedirOp::Both { append: true }
        } else if self.eat("&>") {
            RedirOp::Both { append: false }
        } else if self.eat(">>") {
            RedirOp::Append
        } else if self.eat(">&") || self.eat("<&") {
            RedirOp::Dup
        } else if self.eat(">|") || self.eat(">") {
            RedirOp::Out
        } else if self.eat("<<<") {
            RedirOp::HereString
        } else if self.at("<<") {
            self.i += 2;
            let strip = self.eat("-");
            self.blank();
            let delim = self.word_until(&[], false)?;
            let quoted = delim.parts.iter().any(|p| !matches!(p, Part::Lit(_)));
            let d: String = delim.parts.iter().map(|p| match p {
                Part::Lit(t) | Part::Quoted(t) => t.clone(),
                Part::Double(ps) => ps.iter().map(|p| if let Part::Lit(t) | Part::Quoted(t) = p { t.clone() } else { String::new() }).collect(),
                _ => String::new(),
            }).collect();
            let body = self.take_heredoc(&d, strip, !quoted)?;
            return Ok(Some(Redir { fd, op: RedirOp::Here { body }, target: Word::default() }));
        } else if self.eat("<>") {
            RedirOp::ReadWrite
        } else if self.eat("<") {
            RedirOp::In
        } else {
            self.i = start;
            return Ok(None);
        };
        self.blank();
        let target = self.word_until(&[], false)?;
        Ok(Some(Redir { fd, op, target }))
    }

    /// Take a here-document's body out of the text: the lines after the
    /// current one, up to the delimiter line.
    fn take_heredoc(&mut self, delim: &str, strip: bool, expand: bool) -> Result<Word, String> {
        let line = self.line();
        let Some(nl) = (self.i..self.c.len()).find(|&k| self.c[k] == '\n') else { return Err(format!("line {line}: the here-document has no body")) };
        let mut k = nl + 1;
        let body_line = self.lines.get(k).copied().unwrap_or(line + 1);
        let mut body = String::new();
        let mut end = None;
        while k < self.c.len() {
            let e = (k..self.c.len()).find(|&j| self.c[j] == '\n').unwrap_or(self.c.len());
            let l: String = self.c[k..e].iter().collect();
            let l2 = if strip { l.trim_start_matches('\t').to_string() } else { l.clone() };
            if l2.trim_end_matches('\r') == delim {
                end = Some((e + 1).min(self.c.len()));
                break;
            }
            body.push_str(&l2);
            body.push('\n');
            k = e + 1;
        }
        let Some(end) = end else { return Err(format!("line {line}: here-document: `{delim}` not found")) };
        self.c.drain(nl + 1..end);
        self.lines.drain(nl + 1..end);
        if expand {
            let mut p = P::new(&body, body_line);
            let parts = p.double_parts(Some(()))?;
            Ok(Word { parts: vec![Part::Double(parts)] })
        } else {
            Ok(Word { parts: vec![Part::Quoted(body)] })
        }
    }

    /// A word: up to an unquoted metacharacter (or one of `stops`).
    /// `spaces`: blanks belong to the word (inside `${…}` and `[…]`).
    fn word_until(&mut self, stops: &[char], spaces: bool) -> Result<Word, String> {
        let mut parts: Vec<Part> = vec![];
        let mut lit = String::new();
        let flush = |lit: &mut String, parts: &mut Vec<Part>| {
            if !lit.is_empty() {
                parts.push(Part::Lit(std::mem::take(lit)));
            }
        };
        while let Some(c) = self.peek() {
            if stops.contains(&c) {
                break;
            }
            if !spaces && is_meta(c) {
                break;
            }
            if spaces && c == '\n' && stops.is_empty() {
                break;
            }
            match c {
                '\\' => {
                    self.i += 1;
                    match self.peek() {
                        Some('\n') => self.i += 1,
                        Some(n) => {
                            flush(&mut lit, &mut parts);
                            parts.push(Part::Quoted(n.to_string()));
                            self.i += 1;
                        }
                        None => lit.push('\\'),
                    }
                }
                '\'' => {
                    flush(&mut lit, &mut parts);
                    self.i += 1;
                    let mut s = String::new();
                    loop {
                        match self.peek() {
                            Some('\'') => {
                                self.i += 1;
                                break;
                            }
                            Some(ch) => {
                                s.push(ch);
                                self.i += 1;
                            }
                            None => return self.err("unclosed `'`"),
                        }
                    }
                    parts.push(Part::Quoted(s));
                }
                '"' => {
                    flush(&mut lit, &mut parts);
                    self.i += 1;
                    let inner = self.double_parts(None)?;
                    parts.push(Part::Double(inner));
                }
                '$' if self.peek_at(1) == Some('\'') => {
                    flush(&mut lit, &mut parts);
                    self.i += 2;
                    parts.push(Part::Quoted(self.ansi_c()?));
                }
                '$' => {
                    flush(&mut lit, &mut parts);
                    parts.push(self.dollar()?);
                }
                '`' => {
                    flush(&mut lit, &mut parts);
                    parts.push(self.backtick()?);
                }
                _ => {
                    lit.push(c);
                    self.i += 1;
                }
            }
        }
        flush(&mut lit, &mut parts);
        Ok(Word { parts })
    }

    /// Inside `"…"` (`heredoc`: a here-document body, which has no closing `"`).
    fn double_parts(&mut self, heredoc: Option<()>) -> Result<Vec<Part>, String> {
        let mut parts = vec![];
        let mut lit = String::new();
        loop {
            let Some(c) = self.peek() else {
                if heredoc.is_some() {
                    break;
                }
                return self.err("unclosed `\"`");
            };
            match c {
                '"' if heredoc.is_none() => {
                    self.i += 1;
                    break;
                }
                '\\' => {
                    let n = self.peek_at(1);
                    let special = matches!(n, Some('$' | '`' | '\\' | '\n')) || (heredoc.is_none() && n == Some('"'));
                    if special {
                        if n != Some('\n') {
                            lit.push(n.expect("checked"));
                        }
                        self.i += 2;
                    } else {
                        lit.push('\\');
                        self.i += 1;
                    }
                }
                '$' => {
                    if !lit.is_empty() {
                        parts.push(Part::Lit(std::mem::take(&mut lit)));
                    }
                    parts.push(self.dollar()?);
                }
                '`' => {
                    if !lit.is_empty() {
                        parts.push(Part::Lit(std::mem::take(&mut lit)));
                    }
                    parts.push(self.backtick()?);
                }
                _ => {
                    lit.push(c);
                    self.i += 1;
                }
            }
        }
        if !lit.is_empty() {
            parts.push(Part::Lit(lit));
        }
        Ok(parts)
    }

    /// `$'…'` with its escapes.
    fn ansi_c(&mut self) -> Result<String, String> {
        let mut s = String::new();
        loop {
            match self.peek() {
                None => return self.err("unclosed `$'`"),
                Some('\'') => {
                    self.i += 1;
                    return Ok(s);
                }
                Some('\\') => {
                    self.i += 1;
                    let e = self.peek().unwrap_or('\\');
                    self.i += 1;
                    match e {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        'a' => s.push('\x07'),
                        'b' => s.push('\x08'),
                        'e' | 'E' => s.push('\x1b'),
                        'f' => s.push('\x0c'),
                        'v' => s.push('\x0b'),
                        '0' => s.push('\0'),
                        'x' => {
                            let h: String = (0..2).filter_map(|k| self.peek_at(k).filter(|c| c.is_ascii_hexdigit())).collect();
                            self.i += h.len();
                            if let Some(ch) = u32::from_str_radix(&h, 16).ok().and_then(char::from_u32) {
                                s.push(ch);
                            }
                        }
                        other => s.push(other),
                    }
                }
                Some(c) => {
                    s.push(c);
                    self.i += 1;
                }
            }
        }
    }

    fn backtick(&mut self) -> Result<Part, String> {
        let line = self.line();
        self.i += 1;
        let mut s = String::new();
        loop {
            match self.peek() {
                None => return self.err("unclosed `` ` ``"),
                Some('`') => {
                    self.i += 1;
                    break;
                }
                Some('\\') if matches!(self.peek_at(1), Some('`' | '\\' | '$')) => {
                    s.push(self.peek_at(1).expect("checked"));
                    self.i += 2;
                }
                Some(c) => {
                    s.push(c);
                    self.i += 1;
                }
            }
        }
        let mut p = P::new(&s, line);
        let cmds = p.list(&[])?;
        Ok(Part::Command(Arc::new(cmds)))
    }

    fn dollar(&mut self) -> Result<Part, String> {
        self.i += 1;
        match self.peek() {
            Some('(') if self.peek_at(1) == Some('(') => {
                self.i += 2;
                Ok(Part::Arith(self.until_double_paren()?))
            }
            Some('(') => {
                self.i += 1;
                let cmds = self.list(&[")"])?;
                self.blank_lines();
                if !self.eat(")") {
                    return self.err("`)` expected after `$(`");
                }
                Ok(Part::Command(Arc::new(cmds)))
            }
            Some('{') => {
                self.i += 1;
                self.brace_param()
            }
            Some(c) if is_name_start(c) => {
                let mut name = String::new();
                while let Some(c) = self.peek().filter(|c| is_name(*c)) {
                    name.push(c);
                    self.i += 1;
                }
                Ok(param(&name))
            }
            Some(c) if c.is_ascii_digit() || matches!(c, '@' | '*' | '#' | '?' | '$' | '!' | '-') => {
                self.i += 1;
                Ok(param(&c.to_string()))
            }
            _ => Ok(Part::Lit("$".into())),
        }
    }

    /// After `${`.
    fn brace_param(&mut self) -> Result<Part, String> {
        let mut p = Param { name: String::new(), index: None, length: false, indirect: false, op: None, arg: None, arg2: None };
        if self.peek() == Some('#') && self.peek_at(1).is_some_and(|c| c != '}') {
            p.length = true;
            self.i += 1;
        } else if self.peek() == Some('!') && self.peek_at(1).is_some_and(|c| c != '}') {
            p.indirect = true;
            self.i += 1;
        }
        match self.peek() {
            Some(c) if is_name_start(c) => {
                while let Some(c) = self.peek().filter(|c| is_name(*c)) {
                    p.name.push(c);
                    self.i += 1;
                }
            }
            Some(c) if c.is_ascii_digit() => {
                while let Some(c) = self.peek().filter(|c| c.is_ascii_digit()) {
                    p.name.push(c);
                    self.i += 1;
                }
            }
            Some(c) if matches!(c, '@' | '*' | '#' | '?' | '$' | '!' | '-') => {
                p.name.push(c);
                self.i += 1;
            }
            _ => return self.err("bad ${…} substitution"),
        }
        if self.peek() == Some('[') {
            self.i += 1;
            p.index = Some(self.word_until(&[']'], true)?);
            if !self.eat("]") {
                return self.err("`]` expected");
            }
        }
        if self.eat("}") {
            return Ok(Part::Param(Box::new(p)));
        }
        const OPS: &[&str] = &[":-", ":=", ":?", ":+", "-", "=", "?", "+", "##", "#", "%%", "%", "//", "/#", "/%", "/", "^^", "^", ",,", ",", ":"];
        let Some(op) = OPS.iter().find(|o| self.at(o)) else { return self.err("bad ${…} substitution") };
        self.i += op.len();
        p.op = Some(op.to_string());
        match *op {
            "/" | "//" | "/#" | "/%" => {
                p.arg = Some(self.word_until(&['/', '}'], true)?);
                if self.eat("/") {
                    p.arg2 = Some(self.word_until(&['}'], true)?);
                }
            }
            ":" => {
                p.arg = Some(self.word_until(&[':', '}'], true)?);
                if self.eat(":") {
                    p.arg2 = Some(self.word_until(&['}'], true)?);
                }
            }
            _ => p.arg = Some(self.word_until(&['}'], true)?),
        }
        if !self.eat("}") {
            return self.err("`}` expected");
        }
        Ok(Part::Param(Box::new(p)))
    }
}

fn param(name: &str) -> Part {
    Part::Param(Box::new(Param { name: name.into(), index: None, length: false, indirect: false, op: None, arg: None, arg2: None }))
}

fn with_redirs(cmd: Cmd, r: Vec<Redir>) -> Cmd {
    if r.is_empty() {
        return cmd;
    }
    match cmd {
        Cmd::If { line, branches, otherwise, .. } => Cmd::If { line, branches, otherwise, redirs: r },
        Cmd::While { line, until, cond, body, .. } => Cmd::While { line, until, cond, body, redirs: r },
        Cmd::For { line, var, items, body, .. } => Cmd::For { line, var, items, body, redirs: r },
        Cmd::ForArith { line, init, cond, step, body, .. } => Cmd::ForArith { line, init, cond, step, body, redirs: r },
        Cmd::Case { line, word, arms, .. } => Cmd::Case { line, word, arms, redirs: r },
        Cmd::Group { line, body, .. } => Cmd::Group { line, body, redirs: r },
        Cmd::Subshell { line, body, .. } => Cmd::Subshell { line, body, redirs: r },
        other => other,
    }
}

/// Reserved words that end a list (for callers that check).
pub fn is_stop_word(w: &str) -> bool {
    RESERVED_STOPS.contains(&w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(cmds: &[Cmd]) -> Vec<u32> {
        cmds.iter().map(Cmd::line).collect()
    }

    #[test]
    fn commands_and_lines() {
        let src = "#!/bin/bash\nset -e\nNAME=web; echo \"hi $NAME\" | tr a-z A-Z\nif [ -f x ]; then\n  rm x\nelif true; then :; else\n  echo no\nfi\nfor f in a b; do echo $f; done\nwhile read -r l; do echo \"$l\"; done < in.txt\ncase $1 in\n  start|up) echo s ;;\n  *) echo other ;;\nesac\ndeploy() {\n  local x=1\n  return 0\n}\n";
        let c = parse(src).unwrap();
        assert_eq!(lines(&c), vec![2, 3, 3, 4, 9, 10, 11, 15]);
        let Cmd::If { branches, otherwise, .. } = &c[3] else { panic!() };
        assert_eq!(branches.len(), 2);
        assert_eq!(lines(&branches[0].1), vec![5]);
        assert!(otherwise.is_some());
        let Cmd::While { redirs, .. } = &c[5] else { panic!() };
        assert_eq!(redirs[0].op, RedirOp::In);
        let Cmd::Case { arms, .. } = &c[6] else { panic!() };
        assert_eq!(arms.len(), 2);
        assert_eq!(arms[0].0.len(), 2);
        let Cmd::Function { name, body, .. } = &c[7] else { panic!() };
        assert_eq!(name, "deploy");
        let Cmd::Group { body, .. } = body.as_ref() else { panic!() };
        assert_eq!(lines(body), vec![16, 17]);
    }

    #[test]
    fn words_quotes_and_expansions() {
        let c = parse(r#"echo 'a b' "x $HOME ${u:-none} $(date +%s) $((1+2))" \$ $'t\tab' `pwd` ${#arr[@]} ${p//a/b}"#).unwrap();
        let Cmd::Simple { words, .. } = &c[0] else { panic!() };
        assert_eq!(words.len(), 8);
        assert_eq!(words[1].parts, vec![Part::Quoted("a b".into())]);
        let Part::Double(inner) = &words[2].parts[0] else { panic!() };
        assert_eq!(inner.len(), 8);
        assert!(matches!(&inner[3], Part::Param(p) if p.op.as_deref() == Some(":-")));
        assert!(matches!(&inner[5], Part::Command(_)));
        assert!(matches!(&inner[7], Part::Arith(e) if e == "1+2"));
        assert_eq!(words[4].parts, vec![Part::Quoted("t\tab".into())]);
        assert!(matches!(&words[6].parts[0], Part::Param(p) if p.length && p.index.is_some()));
        assert!(matches!(&words[7].parts[0], Part::Param(p) if p.op.as_deref() == Some("//") && p.arg2.is_some()));
    }

    #[test]
    fn assignments_heredocs_and_conditions() {
        let src = "arr=(one \"two three\") n+=1 m[2]=x env LANG=C cmd\ncat <<EOF > out.txt\nhello $USER\nEOF\ncat <<'X'\n$not\nX\n[[ -n $a && $b =~ ^(x|y)$ ]] || exit 1\n(( i++ ))\nfor ((i=0; i<3; i++)); do :; done\n";
        let c = parse(src).unwrap();
        assert_eq!(lines(&c), vec![1, 2, 5, 8, 9, 10]);
        let Cmd::Simple { assigns, words, .. } = &c[0] else { panic!() };
        assert_eq!(assigns.len(), 3);
        assert!(matches!(&assigns[0].value, AssignValue::Array(v) if v.len() == 2));
        assert!(assigns[1].append);
        assert!(assigns[2].index.is_some());
        assert_eq!(words.iter().map(|w| w.plain().unwrap()).collect::<Vec<_>>(), ["env", "LANG=C", "cmd"]);
        let Cmd::Simple { redirs, .. } = &c[1] else { panic!() };
        assert_eq!(redirs.len(), 2);
        assert!(matches!(&redirs[0].op, RedirOp::Here { body } if matches!(&body.parts[0], Part::Double(p) if p.len() == 3)));
        let Cmd::Simple { redirs, .. } = &c[2] else { panic!() };
        assert!(matches!(&redirs[0].op, RedirOp::Here { body } if body.parts == vec![Part::Quoted("$not\n".into())]));
        let Cmd::AndOr { first, .. } = &c[3] else { panic!() };
        let Cmd::Cond { toks, .. } = first.as_ref() else { panic!() };
        assert_eq!(toks.len(), 6);
        assert!(matches!(&toks[5], CondTok::Word(w) if w.plain().as_deref() == Some("^(x|y)$")));
        assert!(matches!(&c[4], Cmd::Arith { expr, .. } if expr.trim() == "i++"));
        assert!(matches!(&c[5], Cmd::ForArith { cond, .. } if cond == "i<3"));
    }

    #[test]
    fn errors_have_lines() {
        assert!(parse("if true; then\necho x\n").unwrap_err().starts_with("line 3"));
        assert!(parse("echo 'x\n").unwrap_err().contains("unclosed"));
        assert!(parse("echo )").is_err());
    }
}
