//! `$(( … ))`, `(( … ))`, `let`, array indexes: shell arithmetic on 64-bit
//! integers, C precedence, with variables read and assigned by name.

/// Variables, as the interpreter has them.
pub trait Vars {
    fn get(&mut self, name: &str) -> Result<i64, String>;
    fn set(&mut self, name: &str, v: i64);
    /// `name[i]` (an indexed array's element; an associative array's by the
    /// key `i`).
    fn get_elem(&mut self, name: &str, _i: i64) -> Result<i64, String> {
        Err(format!("{name}: not an array"))
    }
    fn set_elem(&mut self, _name: &str, _i: i64, _v: i64) {}
}

pub fn eval(expr: &str, vars: &mut dyn Vars) -> Result<i64, String> {
    let toks = lex(expr)?;
    if toks.is_empty() {
        return Ok(0);
    }
    let mut p = Ev { t: toks, i: 0, vars };
    let v = p.comma()?;
    if p.i < p.t.len() {
        return Err(format!("arithmetic: unexpected `{}` in `{expr}`", p.t[p.i].text()));
    }
    Ok(v)
}

#[derive(Clone, Debug, PartialEq)]
enum T {
    Num(i64),
    Name(String),
    Op(&'static str),
}

impl T {
    fn text(&self) -> String {
        match self {
            T::Num(n) => n.to_string(),
            T::Name(s) => s.clone(),
            T::Op(o) => o.to_string(),
        }
    }
}

const OPS: &[&str] = &["<<=", ">>=", "**", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "+", "-", "*", "/", "%", "<", ">", "=", "!", "~", "&", "|", "^", "?", ":", "(", ")", ",", "[", "]"];

fn lex(s: &str) -> Result<Vec<T>, String> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut v = vec![];
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        if ch.is_ascii_digit() {
            let st = i;
            while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '#' || c[i] == '_') {
                i += 1;
            }
            let t: String = c[st..i].iter().collect();
            v.push(T::Num(number(&t)?));
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' || ch == '$' {
            let st = if ch == '$' { i + 1 } else { i };
            i = st;
            while i < c.len() && (c[i].is_ascii_alphanumeric() || c[i] == '_') {
                i += 1;
            }
            v.push(T::Name(c[st..i].iter().collect()));
            continue;
        }
        let rest: String = c[i..c.len().min(i + 3)].iter().collect();
        match OPS.iter().find(|o| rest.starts_with(**o)) {
            Some(o) => {
                v.push(T::Op(o));
                i += o.len();
            }
            None => return Err(format!("arithmetic: unexpected `{ch}` in `{s}`")),
        }
    }
    Ok(v)
}

/// `42`, `0x1f`, `017`, `2#101`.
fn number(t: &str) -> Result<i64, String> {
    let bad = || format!("arithmetic: bad number `{t}`");
    if let Some((b, n)) = t.split_once('#') {
        let base: u32 = b.parse().map_err(|_| bad())?;
        return i64::from_str_radix(n, base).map_err(|_| bad());
    }
    if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return i64::from_str_radix(h, 16).map_err(|_| bad());
    }
    if t.len() > 1 && t.starts_with('0') {
        return i64::from_str_radix(&t[1..], 8).map_err(|_| bad());
    }
    t.parse().map_err(|_| bad())
}

struct Ev<'a> {
    t: Vec<T>,
    i: usize,
    vars: &'a mut dyn Vars,
}

impl Ev<'_> {
    fn peek(&self) -> Option<&T> {
        self.t.get(self.i)
    }
    fn is(&self, op: &str) -> bool {
        matches!(self.peek(), Some(T::Op(o)) if *o == op)
    }
    fn eat(&mut self, op: &str) -> bool {
        if self.is(op) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn comma(&mut self) -> Result<i64, String> {
        let mut v = self.assign()?;
        while self.eat(",") {
            v = self.assign()?;
        }
        Ok(v)
    }

    /// `name[expr]` at the cursor (an array element): its name and index.
    fn element(&mut self) -> Result<Option<(String, i64)>, String> {
        if let Some(T::Name(n)) = self.peek().cloned()
            && self.t.get(self.i + 1) == Some(&T::Op("["))
        {
            self.i += 2;
            let i = self.comma()?;
            if !self.eat("]") {
                return Err("arithmetic: `]` expected".into());
            }
            return Ok(Some((n, i)));
        }
        Ok(None)
    }

    fn assign(&mut self) -> Result<i64, String> {
        // `a[i] = …`, `a[i] += …`: an element assigned.
        let start = self.i;
        if let Some((n, ix)) = self.element()? {
            if let Some(T::Op(op)) = self.peek().cloned()
                && matches!(op, "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<<=" | ">>=" | "&=" | "|=" | "^=")
            {
                self.i += 1;
                let r = self.assign()?;
                let old = if op == "=" { 0 } else { self.vars.get_elem(&n, ix)? };
                let v = combine(op, old, r)?;
                self.vars.set_elem(&n, ix, v);
                return Ok(v);
            }
            self.i = start;
        }
        if let Some(T::Name(n)) = self.peek().cloned()
            && let Some(T::Op(op)) = self.t.get(self.i + 1).cloned()
            && matches!(op, "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<<=" | ">>=" | "&=" | "|=" | "^=")
        {
            self.i += 2;
            let r = self.assign()?;
            let old = if op == "=" { 0 } else { self.vars.get(&n)? };
            let v = combine(op, old, r)?;
            self.vars.set(&n, v);
            return Ok(v);
        }
        self.ternary()
    }

    fn ternary(&mut self) -> Result<i64, String> {
        let c = self.bin(0)?;
        if self.eat("?") {
            let a = self.assign()?;
            if !self.eat(":") {
                return Err("arithmetic: `:` expected".into());
            }
            let b = self.assign()?;
            return Ok(if c != 0 { a } else { b });
        }
        Ok(c)
    }

    fn bin(&mut self, level: usize) -> Result<i64, String> {
        const LEVELS: &[&[&str]] = &[&["||"], &["&&"], &["|"], &["^"], &["&"], &["==", "!="], &["<", ">", "<=", ">="], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];
        if level == LEVELS.len() {
            return self.power();
        }
        let mut a = self.bin(level + 1)?;
        while let Some(T::Op(op)) = self.peek().cloned() {
            if !LEVELS[level].contains(&op) {
                break;
            }
            self.i += 1;
            let b = self.bin(level + 1)?;
            a = match op {
                "||" => ((a != 0) || (b != 0)) as i64,
                "&&" => ((a != 0) && (b != 0)) as i64,
                "|" => a | b,
                "^" => a ^ b,
                "&" => a & b,
                "==" => (a == b) as i64,
                "!=" => (a != b) as i64,
                "<" => (a < b) as i64,
                ">" => (a > b) as i64,
                "<=" => (a <= b) as i64,
                ">=" => (a >= b) as i64,
                "<<" => a.wrapping_shl(b as u32),
                ">>" => a.wrapping_shr(b as u32),
                "+" => a.wrapping_add(b),
                "-" => a.wrapping_sub(b),
                "*" => a.wrapping_mul(b),
                "/" => div(a, b)?,
                _ => rem(a, b)?,
            };
        }
        Ok(a)
    }

    fn power(&mut self) -> Result<i64, String> {
        let a = self.unary()?;
        if self.eat("**") {
            let b = self.power()?;
            return Ok(a.wrapping_pow(b.max(0) as u32));
        }
        Ok(a)
    }

    fn unary(&mut self) -> Result<i64, String> {
        if self.eat("-") {
            return Ok(self.unary()?.wrapping_neg());
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            return Ok((self.unary()? == 0) as i64);
        }
        if self.eat("~") {
            return Ok(!self.unary()?);
        }
        for (op, d) in [("++", 1), ("--", -1)] {
            if self.eat(op) {
                let Some(T::Name(n)) = self.peek().cloned() else { return Err(format!("arithmetic: a variable expected after `{op}`")) };
                self.i += 1;
                let v = self.vars.get(&n)? + d;
                self.vars.set(&n, v);
                return Ok(v);
            }
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<i64, String> {
        match self.peek().cloned() {
            Some(T::Num(n)) => {
                self.i += 1;
                Ok(n)
            }
            Some(T::Name(_)) if self.t.get(self.i + 1) == Some(&T::Op("[")) => {
                let (n, ix) = self.element()?.expect("an element");
                for (op, d) in [("++", 1), ("--", -1)] {
                    if self.eat(op) {
                        let v = self.vars.get_elem(&n, ix)?;
                        self.vars.set_elem(&n, ix, v + d);
                        return Ok(v);
                    }
                }
                self.vars.get_elem(&n, ix)
            }
            Some(T::Name(n)) => {
                self.i += 1;
                for (op, d) in [("++", 1), ("--", -1)] {
                    if self.eat(op) {
                        let v = self.vars.get(&n)?;
                        self.vars.set(&n, v + d);
                        return Ok(v);
                    }
                }
                self.vars.get(&n)
            }
            Some(T::Op("(")) => {
                self.i += 1;
                let v = self.comma()?;
                if !self.eat(")") {
                    return Err("arithmetic: `)` expected".into());
                }
                Ok(v)
            }
            Some(t) => Err(format!("arithmetic: unexpected `{}`", t.text())),
            None => Err("arithmetic: an operand expected".into()),
        }
    }
}

/// `old op= r`.
fn combine(op: &str, old: i64, r: i64) -> Result<i64, String> {
    Ok(match op {
        "=" => r,
        "+=" => old.wrapping_add(r),
        "-=" => old.wrapping_sub(r),
        "*=" => old.wrapping_mul(r),
        "/=" => div(old, r)?,
        "%=" => rem(old, r)?,
        "<<=" => old.wrapping_shl(r as u32),
        ">>=" => old.wrapping_shr(r as u32),
        "&=" => old & r,
        "|=" => old | r,
        _ => old ^ r,
    })
}

fn div(a: i64, b: i64) -> Result<i64, String> {
    if b == 0 { Err("arithmetic: division by 0".into()) } else { Ok(a.wrapping_div(b)) }
}

fn rem(a: i64, b: i64) -> Result<i64, String> {
    if b == 0 { Err("arithmetic: division by 0".into()) } else { Ok(a.wrapping_rem(b)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    impl Vars for HashMap<String, i64> {
        fn get(&mut self, n: &str) -> Result<i64, String> {
            Ok(*HashMap::get(self, n).unwrap_or(&0))
        }
        fn set(&mut self, n: &str, v: i64) {
            self.insert(n.into(), v);
        }
    }

    #[test]
    fn array_elements() {
        struct A(std::collections::HashMap<(String, i64), i64>);
        impl Vars for A {
            fn get(&mut self, n: &str) -> Result<i64, String> {
                Ok(if n == "i" { 2 } else { 0 })
            }
            fn set(&mut self, _n: &str, _v: i64) {}
            fn get_elem(&mut self, n: &str, i: i64) -> Result<i64, String> {
                Ok(*self.0.get(&(n.to_string(), i)).unwrap_or(&0))
            }
            fn set_elem(&mut self, n: &str, i: i64, v: i64) {
                self.0.insert((n.to_string(), i), v);
            }
        }
        let mut a = A([(("items".to_string(), 0), 10), (("items".to_string(), 1), 20), (("items".to_string(), 2), 30)].into_iter().collect());
        assert_eq!(eval("items[i] + items[0]", &mut a), Ok(40));
        assert_eq!(eval("items[1] += 5", &mut a), Ok(25));
        assert_eq!(eval("items[1]++", &mut a), Ok(25));
        assert_eq!(eval("items[i-1]", &mut a), Ok(26));
    }

    #[test]
    fn arithmetic() {
        let mut v: HashMap<String, i64> = HashMap::new();
        v.insert("x".into(), 5);
        for (e, want) in [("1 + 2 * 3", 7), ("(1+2)*3", 9), ("2**10", 1024), ("x * 2", 10), ("$x - 1", 4), ("x > 3 && x < 10", 1), ("x == 5 ? 100 : 200", 100), ("0x10 + 010 + 2#11", 27), ("-x", -5), ("!0", 1), ("7 % 3", 1), ("1 << 4", 16), ("", 0)] {
            assert_eq!(eval(e, &mut v).unwrap(), want, "{e}");
        }
        assert_eq!(eval("y = x++ + 1", &mut v).unwrap(), 6);
        assert_eq!(v["x"], 6);
        assert_eq!(eval("x += 4, x", &mut v).unwrap(), 10);
        assert_eq!(eval("++x", &mut v).unwrap(), 11);
        assert!(eval("1 / 0", &mut v).unwrap_err().contains("division by 0"));
        assert!(eval("1 +", &mut v).is_err());
    }
}
