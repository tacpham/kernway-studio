//! Generic breakpoint-condition machinery, shared by every adapter that has to
//! evaluate conditions itself (debuggers like debugpy / netcoredbg / delve do it
//! natively and simply receive the DAP fields).
//!
//! * [`parse`] / [`eval`] – a small C-family expression language
//!   (`a.b[i].size() > 3 && name.equals("x") || !flag`)
//! * [`Env`]   – what a concrete debugger implements: look up names, fields,
//!   array elements, call methods, stringify objects
//! * [`HitCondition`] – DAP `hitCondition` ("5", ">= 10", "% 3")
//! * [`format_log`] – DAP `logMessage` with `{expr}` interpolation

use anyhow::{Result, anyhow, bail};

/// A runtime value. Strings are materialised; other objects stay handles.
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Char(char),
    Str(String),
    /// Opaque object handle owned by the [`Env`] (e.g. a JDWP object id), plus
    /// a type tag the env understands.
    Obj { id: u64, tag: u8 },
}

impl Val {
    fn truthy(&self) -> Result<bool> {
        match self {
            Val::Bool(b) => Ok(*b),
            other => bail!("condition must be boolean, got {}", other.kind()),
        }
    }
    fn kind(&self) -> &'static str {
        match self {
            Val::Null => "null",
            Val::Bool(_) => "boolean",
            Val::Int(_) => "integer",
            Val::Float(_) => "number",
            Val::Char(_) => "char",
            Val::Str(_) => "string",
            Val::Obj { .. } => "object",
        }
    }
    fn num(&self) -> Option<f64> {
        match *self {
            Val::Int(i) => Some(i as f64),
            Val::Float(f) => Some(f),
            Val::Char(c) => Some(c as u32 as f64),
            _ => None,
        }
    }
    fn int(&self) -> Option<i64> {
        match *self {
            Val::Int(i) => Some(i),
            Val::Char(c) => Some(c as i64),
            _ => None,
        }
    }
}

/// Implemented per debugger.
pub trait Env {
    /// A local variable, a field of `this`, or a static of the current class.
    fn var(&mut self, name: &str) -> Result<Val>;
    fn field(&mut self, obj: &Val, name: &str) -> Result<Val>;
    fn index(&mut self, obj: &Val, i: i64) -> Result<Val>;
    /// Call a method on an object (strings are handled generically first).
    fn call(&mut self, obj: &Val, method: &str, args: &[Val]) -> Result<Val>;
    /// `toString()`-like rendering, used for log messages and string concat.
    fn to_display(&mut self, v: &Val) -> String;
}

// ------------------------------------------------------------------ AST

#[derive(Clone, Debug)]
pub enum Expr {
    Lit(Val),
    Name(String),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, String, Vec<Expr>),
    Unary(char, Box<Expr>),
    Bin(Box<Expr>, &'static str, Box<Expr>),
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(Val),
    Str(String),
    Char(char),
    Ident(String),
    Op(&'static str),
}

const OPS: &[&str] = &[
    "&&", "||", "==", "!=", "<=", ">=", "<", ">", "+", "-", "*", "/", "%", "!", "(", ")", "[", "]", ".", ",",
];

fn lex(s: &str) -> Result<Vec<Tok>> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = vec![];
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let st = i;
            while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '.' || c[i] == '_') {
                // `1.5`, `10L`, `0x1F`, `1_000`, but stop at a member access like `1 .x` (rare)
                i += 1;
            }
            let raw: String = c[st..i].iter().filter(|&&x| x != '_').collect();
            let t = raw.trim_end_matches(['L', 'l']);
            let v = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                Val::Int(i64::from_str_radix(h, 16)?)
            } else if t.contains(['.', 'e', 'E']) || t.ends_with(['d', 'D', 'f', 'F']) {
                Val::Float(t.trim_end_matches(['d', 'D', 'f', 'F']).parse()?)
            } else {
                Val::Int(t.parse().map_err(|_| anyhow!("bad number `{raw}`"))?)
            };
            out.push(Tok::Num(v));
        } else if ch == '"' || ch == '\'' {
            let q = ch;
            i += 1;
            let mut v = String::new();
            loop {
                let Some(&x) = c.get(i) else { bail!("unterminated literal") };
                i += 1;
                match x {
                    '\\' => {
                        let e = *c.get(i).ok_or_else(|| anyhow!("bad escape"))?;
                        i += 1;
                        v.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            '0' => '\0',
                            o => o,
                        });
                    }
                    x if x == q => break,
                    x => v.push(x),
                }
            }
            if q == '\'' && v.chars().count() == 1 {
                out.push(Tok::Char(v.chars().next().unwrap()));
            } else {
                out.push(Tok::Str(v));
            }
        } else if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$') {
                i += 1;
            }
            out.push(Tok::Ident(c[st..i].iter().collect()));
        } else {
            let rest: String = c[i..c.len().min(i + 2)].iter().collect();
            let op = OPS.iter().find(|o| rest.starts_with(**o)).ok_or_else(|| anyhow!("unexpected `{ch}`"))?;
            // Accept `and`/`or`-free C-family only; `===` is a common JS habit.
            i += op.chars().count();
            if (*op == "==" || *op == "!=") && c.get(i) == Some(&'=') {
                i += 1;
            }
            out.push(Tok::Op(op));
        }
    }
    Ok(out)
}

struct Parser {
    t: Vec<Tok>,
    p: usize,
}

impl Parser {
    fn peek_op(&self, op: &str) -> bool {
        matches!(self.t.get(self.p), Some(Tok::Op(o)) if *o == op)
    }
    fn eat(&mut self, op: &str) -> bool {
        let y = self.peek_op(op);
        if y {
            self.p += 1;
        }
        y
    }
    fn expect(&mut self, op: &str) -> Result<()> {
        if !self.eat(op) {
            bail!("expected `{op}`");
        }
        Ok(())
    }
    fn binary(&mut self, level: usize) -> Result<Expr> {
        const LEVELS: &[&[&str]] = &[&["||"], &["&&"], &["==", "!="], &["<", "<=", ">", ">="], &["+", "-"], &["*", "/", "%"]];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut l = self.binary(level + 1)?;
        loop {
            let Some(op) = LEVELS[level].iter().find(|o| self.peek_op(o)) else { return Ok(l) };
            self.p += 1;
            let r = self.binary(level + 1)?;
            l = Expr::Bin(Box::new(l), op, Box::new(r));
        }
    }
    fn unary(&mut self) -> Result<Expr> {
        if self.eat("!") {
            return Ok(Expr::Unary('!', Box::new(self.unary()?)));
        }
        if self.eat("-") {
            return Ok(Expr::Unary('-', Box::new(self.unary()?)));
        }
        self.postfix()
    }
    fn postfix(&mut self) -> Result<Expr> {
        let mut e = self.primary()?;
        loop {
            if self.eat(".") {
                let Some(Tok::Ident(n)) = self.t.get(self.p).cloned() else { bail!("expected a name after `.`") };
                self.p += 1;
                if self.eat("(") {
                    let mut args = vec![];
                    if !self.eat(")") {
                        loop {
                            args.push(self.binary(0)?);
                            if self.eat(")") {
                                break;
                            }
                            self.expect(",")?;
                        }
                    }
                    e = Expr::Call(Box::new(e), n, args);
                } else {
                    e = Expr::Field(Box::new(e), n);
                }
            } else if self.eat("[") {
                let i = self.binary(0)?;
                self.expect("]")?;
                e = Expr::Index(Box::new(e), Box::new(i));
            } else {
                return Ok(e);
            }
        }
    }
    fn primary(&mut self) -> Result<Expr> {
        let t = self.t.get(self.p).cloned().ok_or_else(|| anyhow!("unexpected end of expression"))?;
        self.p += 1;
        Ok(match t {
            Tok::Num(v) => Expr::Lit(v),
            Tok::Str(s) => Expr::Lit(Val::Str(s)),
            Tok::Char(c) => Expr::Lit(Val::Char(c)),
            Tok::Ident(n) => match n.as_str() {
                "true" | "True" => Expr::Lit(Val::Bool(true)),
                "false" | "False" => Expr::Lit(Val::Bool(false)),
                "null" | "nil" | "None" => Expr::Lit(Val::Null),
                _ => Expr::Name(n),
            },
            Tok::Op("(") => {
                let e = self.binary(0)?;
                self.expect(")")?;
                e
            }
            Tok::Op(o) => bail!("unexpected `{o}`"),
        })
    }
}

pub fn parse(src: &str) -> Result<Expr> {
    let mut p = Parser { t: lex(src)?, p: 0 };
    let e = p.binary(0)?;
    if p.p != p.t.len() {
        bail!("unexpected trailing input");
    }
    Ok(e)
}

// ------------------------------------------------------------------ evaluation

pub fn eval(e: &Expr, env: &mut dyn Env) -> Result<Val> {
    Ok(match e {
        Expr::Lit(v) => v.clone(),
        Expr::Name(n) => env.var(n)?,
        Expr::Field(o, n) => {
            let o = eval(o, env)?;
            match (&o, n.as_str()) {
                (Val::Null, _) => bail!("NullPointerException: .{n} on null"),
                (Val::Str(s), "length") => Val::Int(s.chars().count() as i64),
                _ => env.field(&o, n)?,
            }
        }
        Expr::Index(o, i) => {
            let o = eval(o, env)?;
            let i = eval(i, env)?.int().ok_or_else(|| anyhow!("index must be an integer"))?;
            match &o {
                Val::Null => bail!("NullPointerException: [{i}] on null"),
                Val::Str(s) => Val::Char(s.chars().nth(i as usize).ok_or_else(|| anyhow!("index {i} out of range"))?),
                _ => env.index(&o, i)?,
            }
        }
        Expr::Call(o, m, args) => {
            let o = eval(o, env)?;
            let args = args.iter().map(|a| eval(a, env)).collect::<Result<Vec<_>>>()?;
            if matches!(o, Val::Null) {
                bail!("NullPointerException: .{m}() on null");
            }
            if let Some(v) = builtin_call(&o, m, &args, env)? {
                v
            } else {
                env.call(&o, m, &args)?
            }
        }
        Expr::Unary('!', x) => Val::Bool(!eval(x, env)?.truthy()?),
        Expr::Unary(_, x) => match eval(x, env)? {
            Val::Int(i) => Val::Int(-i),
            Val::Float(f) => Val::Float(-f),
            v => bail!("cannot negate {}", v.kind()),
        },
        Expr::Bin(l, "&&", r) => Val::Bool(eval(l, env)?.truthy()? && eval(r, env)?.truthy()?),
        Expr::Bin(l, "||", r) => Val::Bool(eval(l, env)?.truthy()? || eval(r, env)?.truthy()?),
        Expr::Bin(l, op, r) => {
            let (a, b) = (eval(l, env)?, eval(r, env)?);
            binop(&a, op, &b, env)?
        }
    })
}

/// String methods every language has; evaluated locally (no debuggee round trip).
fn builtin_call(o: &Val, m: &str, args: &[Val], env: &mut dyn Env) -> Result<Option<Val>> {
    let arg_str = |env: &mut dyn Env, i: usize| -> Option<String> {
        match args.get(i)? {
            Val::Str(s) => Some(s.clone()),
            Val::Char(c) => Some(c.to_string()),
            Val::Null => None,
            other => Some(env.to_display(other)),
        }
    };
    if m == "equals" && args.len() == 1 && !matches!(o, Val::Obj { .. }) {
        return Ok(Some(Val::Bool(values_equal(o, &args[0], env))));
    }
    let Val::Str(s) = o else { return Ok(None) };
    Ok(Some(match (m, args.len()) {
        ("length" | "len", 0) => Val::Int(s.chars().count() as i64),
        ("isEmpty", 0) => Val::Bool(s.is_empty()),
        ("isBlank", 0) => Val::Bool(s.trim().is_empty()),
        ("trim" | "strip", 0) => Val::Str(s.trim().into()),
        ("toLowerCase", 0) => Val::Str(s.to_lowercase()),
        ("toUpperCase", 0) => Val::Str(s.to_uppercase()),
        ("toString", 0) => Val::Str(s.clone()),
        ("hashCode", 0) => Val::Int(s.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(c as i32)) as i64),
        ("equalsIgnoreCase", 1) => Val::Bool(arg_str(env, 0).is_some_and(|a| a.to_lowercase() == s.to_lowercase())),
        ("contains", 1) => Val::Bool(s.contains(&arg_str(env, 0).unwrap_or_default())),
        ("startsWith", 1) => Val::Bool(s.starts_with(&arg_str(env, 0).unwrap_or_default())),
        ("endsWith", 1) => Val::Bool(s.ends_with(&arg_str(env, 0).unwrap_or_default())),
        ("matches", 1) => bail!("regex matches() is not supported in conditions"),
        ("indexOf", 1) => Val::Int(
            s.find(&arg_str(env, 0).unwrap_or_default()).map(|b| s[..b].chars().count() as i64).unwrap_or(-1),
        ),
        ("charAt", 1) => {
            let i = args[0].int().ok_or_else(|| anyhow!("charAt needs an int"))?;
            Val::Char(s.chars().nth(i as usize).ok_or_else(|| anyhow!("index {i} out of range"))?)
        }
        _ => bail!("unsupported String method {m}/{}", args.len()),
    }))
}

/// `==` semantics tuned for conditions: strings compare by content (what users
/// mean, and what IntelliJ users expect after `.equals`), an object compared to
/// a string compares its display form (handy for enums: `status == "PAID"`).
fn values_equal(a: &Val, b: &Val, env: &mut dyn Env) -> bool {
    match (a, b) {
        (Val::Obj { .. }, Val::Str(s)) | (Val::Str(s), Val::Obj { .. }) => {
            let o = if matches!(a, Val::Obj { .. }) { a } else { b };
            &env.to_display(o) == s
        }
        (Val::Char(c), Val::Str(s)) | (Val::Str(s), Val::Char(c)) => s.chars().eq(std::iter::once(*c)),
        _ => match (a.num(), b.num()) {
            (Some(x), Some(y)) => x == y,
            _ => a == b,
        },
    }
}

fn binop(a: &Val, op: &str, b: &Val, env: &mut dyn Env) -> Result<Val> {
    Ok(match op {
        "==" => Val::Bool(values_equal(a, b, env)),
        "!=" => Val::Bool(!values_equal(a, b, env)),
        "+" if matches!(a, Val::Str(_)) || matches!(b, Val::Str(_)) => {
            Val::Str(format!("{}{}", display(a, env), display(b, env)))
        }
        "<" | "<=" | ">" | ">=" => {
            let ord = match (a, b) {
                (Val::Str(x), Val::Str(y)) => x.cmp(y),
                _ => {
                    let (x, y) = (a.num(), b.num());
                    let (Some(x), Some(y)) = (x, y) else { bail!("cannot compare {} with {}", a.kind(), b.kind()) };
                    x.partial_cmp(&y).ok_or_else(|| anyhow!("NaN comparison"))?
                }
            };
            use std::cmp::Ordering::*;
            Val::Bool(match op {
                "<" => ord == Less,
                "<=" => ord != Greater,
                ">" => ord == Greater,
                _ => ord != Less,
            })
        }
        _ => match (a.int(), b.int(), a.num(), b.num()) {
            (Some(x), Some(y), _, _) => match op {
                "+" => Val::Int(x.wrapping_add(y)),
                "-" => Val::Int(x.wrapping_sub(y)),
                "*" => Val::Int(x.wrapping_mul(y)),
                "/" if y == 0 => bail!("ArithmeticException: / by zero"),
                "/" => Val::Int(x.wrapping_div(y)),
                "%" if y == 0 => bail!("ArithmeticException: % by zero"),
                _ => Val::Int(x.wrapping_rem(y)),
            },
            (_, _, Some(x), Some(y)) => Val::Float(match op {
                "+" => x + y,
                "-" => x - y,
                "*" => x * y,
                "/" => x / y,
                _ => x % y,
            }),
            _ => bail!("operator `{op}` does not apply to {} and {}", a.kind(), b.kind()),
        },
    })
}

/// Text for log messages / concatenation.
pub fn display(v: &Val, env: &mut dyn Env) -> String {
    match v {
        Val::Null => "null".into(),
        Val::Bool(b) => b.to_string(),
        Val::Int(i) => i.to_string(),
        Val::Float(f) => format!("{f:?}"),
        Val::Char(c) => c.to_string(),
        Val::Str(s) => s.clone(),
        Val::Obj { .. } => env.to_display(v),
    }
}

/// Evaluate a condition to a boolean.
pub fn eval_condition(src: &str, env: &mut dyn Env) -> Result<bool> {
    eval(&parse(src)?, env)?.truthy()
}

// ------------------------------------------------------------------ hit counts / logpoints

/// DAP `hitCondition`. Accepted forms: `5` / `== 5` (exactly the 5th hit),
/// `> 5`, `>= 5`, `< 5`, `<= 5`, `% 5` (every 5th hit).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HitCondition {
    Eq(u64),
    Gt(u64),
    Ge(u64),
    Lt(u64),
    Le(u64),
    Every(u64),
}

impl HitCondition {
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        let (op, n) = ["==", ">=", "<=", ">", "<", "%", "="]
            .iter()
            .find_map(|o| s.strip_prefix(o).map(|r| (*o, r)))
            .unwrap_or(("==", s));
        let n: u64 = n.trim().parse().map_err(|_| anyhow!("hit count must look like `5`, `>= 5` or `% 5`"))?;
        Ok(match op {
            ">" => Self::Gt(n),
            ">=" => Self::Ge(n),
            "<" => Self::Lt(n),
            "<=" => Self::Le(n),
            "%" if n == 0 => bail!("`% 0` never matches"),
            "%" => Self::Every(n),
            _ => Self::Eq(n),
        })
    }
    /// `count` is 1-based (the current hit).
    pub fn matches(self, count: u64) -> bool {
        match self {
            Self::Eq(n) => count == n,
            Self::Gt(n) => count > n,
            Self::Ge(n) => count >= n,
            Self::Lt(n) => count < n,
            Self::Le(n) => count <= n,
            Self::Every(n) => count.is_multiple_of(n),
        }
    }
}

/// Expand `{expr}` in a DAP `logMessage`. `{{` / `}}` are literal braces;
/// evaluation errors are shown inline instead of failing the whole message.
pub fn format_log(msg: &str, env: &mut dyn Env) -> String {
    let mut out = String::new();
    let mut it = msg.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' if it.peek() == Some(&'{') => {
                it.next();
                out.push('{');
            }
            '}' if it.peek() == Some(&'}') => {
                it.next();
                out.push('}');
            }
            '{' => {
                let mut depth = 1;
                let mut e = String::new();
                for x in it.by_ref() {
                    match x {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    e.push(x);
                }
                match parse(&e).and_then(|x| eval(&x, env)) {
                    Ok(v) => out.push_str(&display(&v, env)),
                    Err(err) => out.push_str(&format!("<{e}: {err}>")),
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// Bookkeeping an adapter keeps per breakpoint when it evaluates conditions itself.
#[derive(Clone, Debug, Default)]
pub struct BpOptions {
    pub condition: Option<String>,
    pub hit: Option<HitCondition>,
    pub log_message: Option<String>,
    pub hits: u64,
}

/// What to do at a breakpoint hit.
#[derive(Debug, PartialEq)]
pub enum Decision {
    /// Resume silently.
    Skip,
    /// Print and resume (logpoint).
    Log(String),
    /// Stop; `Some(text)` explains (e.g. a condition that failed to evaluate).
    Stop(Option<String>),
}

impl BpOptions {
    /// Parse the DAP `SourceBreakpoint` fields. Errors are reported to the
    /// client as an unverified-breakpoint message.
    pub fn from_dap(b: &serde_json::Value) -> Result<Self> {
        let s = |k: &str| b[k].as_str().map(str::trim).filter(|x| !x.is_empty()).map(String::from);
        let condition = s("condition");
        if let Some(c) = &condition {
            parse(c).map_err(|e| anyhow!("Condition: {e}"))?;
        }
        let hit = s("hitCondition").map(|h| HitCondition::parse(&h)).transpose()?;
        Ok(Self { condition, hit, log_message: s("logMessage"), hits: 0 })
    }

    pub fn is_plain(&self) -> bool {
        self.condition.is_none() && self.hit.is_none() && self.log_message.is_none()
    }

    /// Condition → hit count → log / stop (VS Code / IntelliJ order: the hit
    /// counter only advances when the condition holds).
    pub fn decide(&mut self, env: &mut dyn Env) -> Decision {
        if let Some(c) = &self.condition {
            match eval_condition(c, env) {
                Ok(true) => {}
                Ok(false) => return Decision::Skip,
                Err(e) => return Decision::Stop(Some(format!("Failed to evaluate condition `{c}`: {e}"))),
            }
        }
        self.hits += 1;
        if let Some(h) = self.hit
            && !h.matches(self.hits)
        {
            return Decision::Skip;
        }
        match &self.log_message {
            Some(m) => Decision::Log(format_log(m, env)),
            None => Decision::Stop(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Mock(HashMap<&'static str, Val>);
    impl Env for Mock {
        fn var(&mut self, n: &str) -> Result<Val> {
            self.0.get(n).cloned().ok_or_else(|| anyhow!("unknown name {n}"))
        }
        fn field(&mut self, o: &Val, n: &str) -> Result<Val> {
            match (o, n) {
                (Val::Obj { id: 1, .. }, "userId") => Ok(Val::Int(1042)),
                (Val::Obj { id: 1, .. }, "region") => Ok(Val::Str("eu-west".into())),
                _ => bail!("no field {n}"),
            }
        }
        fn index(&mut self, _: &Val, i: i64) -> Result<Val> {
            Ok(Val::Int(i * 10))
        }
        fn call(&mut self, _: &Val, m: &str, _: &[Val]) -> Result<Val> {
            match m {
                "size" => Ok(Val::Int(3)),
                _ => bail!("no method {m}"),
            }
        }
        fn to_display(&mut self, v: &Val) -> String {
            match v {
                Val::Obj { id: 2, .. } => "PAID".into(),
                _ => "Cart@1".into(),
            }
        }
    }

    fn env() -> Mock {
        Mock(HashMap::from([
            ("i", Val::Int(7)),
            ("price", Val::Float(19.5)),
            ("name", Val::Str("Alice".into())),
            ("cart", Val::Obj { id: 1, tag: b'L' }),
            ("status", Val::Obj { id: 2, tag: b'L' }),
            ("none", Val::Null),
            ("flag", Val::Bool(false)),
        ]))
    }

    fn ev(s: &str) -> Val {
        eval(&parse(s).unwrap(), &mut env()).unwrap()
    }

    #[test]
    fn expressions() {
        assert_eq!(ev("i == 7"), Val::Bool(true));
        assert_eq!(ev("i % 2 == 1 && price > 10"), Val::Bool(true));
        assert_eq!(ev("i * 2 + 1"), Val::Int(15));
        assert_eq!(ev("-i < 0 || flag"), Val::Bool(true));
        assert_eq!(ev("!flag"), Val::Bool(true));
        assert_eq!(ev("price >= 19.5"), Val::Bool(true));
        assert_eq!(ev("name.equals(\"Alice\")"), Val::Bool(true));
        assert_eq!(ev("name == \"Alice\""), Val::Bool(true));
        assert_eq!(ev("name.startsWith(\"Al\") && name.length() == 5"), Val::Bool(true));
        assert_eq!(ev("name.toLowerCase().contains('l')"), Val::Bool(true));
        assert_eq!(ev("cart.userId == 1042L"), Val::Bool(true));
        assert_eq!(ev("cart.region.endsWith(\"west\")"), Val::Bool(true));
        assert_eq!(ev("cart.size() > 2"), Val::Bool(true));
        assert_eq!(ev("none == null"), Val::Bool(true));
        assert_eq!(ev("cart != null"), Val::Bool(true));
        assert_eq!(ev("status == \"PAID\""), Val::Bool(true));
        assert_eq!(ev("\"n=\" + i"), Val::Str("n=7".into()));
        assert_eq!(ev("(i + 1) * 2 === 16"), Val::Bool(true));
        assert!(eval(&parse("none.x").unwrap(), &mut env()).unwrap_err().to_string().contains("NullPointer"));
        assert!(parse("i ==").is_err());
        assert!(parse("i = = 2 )").is_err());
    }

    #[test]
    fn hit_conditions_and_logs() {
        assert_eq!(HitCondition::parse("5").unwrap(), HitCondition::Eq(5));
        assert_eq!(HitCondition::parse(">= 3").unwrap(), HitCondition::Ge(3));
        assert_eq!(HitCondition::parse("%2").unwrap(), HitCondition::Every(2));
        assert!(HitCondition::parse("abc").is_err());
        let mut o = BpOptions::from_dap(&serde_json::json!({ "condition": "i > 5", "hitCondition": "% 2" })).unwrap();
        let mut e = env();
        assert_eq!(o.decide(&mut e), Decision::Skip); // hit 1
        assert_eq!(o.decide(&mut e), Decision::Stop(None)); // hit 2
        let mut l = BpOptions::from_dap(&serde_json::json!({ "logMessage": "user {cart.userId} {{x}} {nope}" })).unwrap();
        match l.decide(&mut e) {
            Decision::Log(s) => {
                assert!(s.starts_with("user 1042 {x} <nope: unknown name nope>"), "{s}");
            }
            d => panic!("{d:?}"),
        }
        assert!(BpOptions::from_dap(&serde_json::json!({ "condition": "i >" })).is_err());
        let mut bad = BpOptions::from_dap(&serde_json::json!({ "condition": "missing > 1" })).unwrap();
        assert!(matches!(bad.decide(&mut e), Decision::Stop(Some(m)) if m.contains("unknown name")));
    }
}
