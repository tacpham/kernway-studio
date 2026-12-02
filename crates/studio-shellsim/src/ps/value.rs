//! PowerShell's rules for values, on [`Val`]: conversion to string / number
//! / bool, casts, comparisons (case-insensitive by default), arithmetic,
//! wildcards, `-f` formatting, JSON, and how output looks on the host.
//!
//! Two kinds of maps carry a marker key so they behave like the objects
//! they stand for: a script block (`#block` = its index in the engine's
//! table) and an error record (`#error`).

use crate::core::Val;
use std::cmp::Ordering;

pub const BLOCK_KEY: &str = "#block";
pub const ERROR_KEY: &str = "#error";

/// A map field, case-insensitive like PowerShell's hashtables and properties.
pub fn field<'a>(m: &'a [(String, Val)], k: &str) -> Option<&'a Val> {
    m.iter().find(|(n, _)| n == k).or_else(|| m.iter().find(|(n, _)| n.eq_ignore_ascii_case(k))).map(|(_, v)| v)
}

pub fn set_field(m: &mut Vec<(String, Val)>, k: &str, v: Val) {
    match m.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(k)) {
        Some(e) => e.1 = v,
        None => m.push((k.to_string(), v)),
    }
}

pub fn is_block(v: &Val) -> Option<usize> {
    match v {
        Val::Map(m) => match field(m, BLOCK_KEY) {
            Some(Val::Int(i)) => Some(*i as usize),
            _ => None,
        },
        _ => None,
    }
}

pub fn is_error(v: &Val) -> bool {
    matches!(v, Val::Map(m) if field(m, ERROR_KEY).is_some())
}

/// The message of an error record (or any value as text).
pub fn error_message(v: &Val) -> String {
    if let Val::Map(m) = v
        && field(m, ERROR_KEY).is_some()
        && let Some(Val::Map(ex)) = field(m, "Exception")
    {
        return field(ex, "Message").map(to_str).unwrap_or_default();
    }
    to_str(v)
}

/// A number as PowerShell prints it: `3`, `0.3`, `1E+20`.
pub fn fmt_num(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n == n.trunc() && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    let mag = n.abs().log10().floor() as i32;
    if (-5..15).contains(&mag) {
        let decimals = (14 - mag).clamp(0, 17) as usize;
        let s = format!("{n:.decimals$}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        return s.to_string();
    }
    let s = format!("{n:.14E}");
    // 1.00000000000000E20 → 1E+20
    let (m, e) = s.split_once('E').unwrap_or((&s, "0"));
    let m = m.trim_end_matches('0').trim_end_matches('.');
    let e: i32 = e.parse().unwrap_or(0);
    format!("{m}E{}{:02}", if e < 0 { '-' } else { '+' }, e.abs())
}

/// `[string]$v` / `"$v"`.
pub fn to_str(v: &Val) -> String {
    match v {
        Val::Null => String::new(),
        Val::Bool(b) => if *b { "True" } else { "False" }.into(),
        Val::Int(i) => i.to_string(),
        Val::Num(n) => fmt_num(*n),
        Val::Str(s) => s.clone(),
        Val::List(l) => l.iter().map(to_str).collect::<Vec<_>>().join(" "),
        Val::Map(m) => {
            if is_error(v) {
                return error_message(v);
            }
            if field(m, BLOCK_KEY).is_some() {
                return field(m, "ScriptBlock").map(to_str).unwrap_or_default();
            }
            format!("@{{{}}}", m.iter().map(|(k, v)| format!("{k}={}", to_str(v))).collect::<Vec<_>>().join("; "))
        }
    }
}

/// `if ($v)`.
pub fn truthy(v: &Val) -> bool {
    match v {
        Val::Null => false,
        Val::Bool(b) => *b,
        Val::Int(i) => *i != 0,
        Val::Num(n) => *n != 0.0,
        Val::Str(s) => !s.is_empty(),
        Val::List(l) => match l.len() {
            0 => false,
            1 => truthy(&l[0]),
            _ => true,
        },
        Val::Map(_) => true,
    }
}

/// A string as a number: `42`, ` 3.5 `, `0x1F`, `1e3`, `10kb`, `` (0).
pub fn parse_num(s: &str) -> Option<Val> {
    let t = s.trim();
    if t.is_empty() {
        return Some(Val::Int(0));
    }
    let (neg, body) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let lower = body.to_ascii_lowercase();
    let (digits, mult) = [("kb", 1i64 << 10), ("mb", 1 << 20), ("gb", 1 << 30), ("tb", 1 << 40), ("pb", 1 << 50)]
        .iter()
        .find(|(suf, _)| lower.ends_with(suf))
        .map(|(suf, m)| (&lower[..lower.len() - suf.len()], *m))
        .unwrap_or((lower.as_str(), 1));
    let digits = digits.strip_suffix('l').unwrap_or(digits);
    let v = if let Some(h) = digits.strip_prefix("0x") {
        Val::Int(i64::from_str_radix(h, 16).ok()?)
    } else if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        match digits.parse::<i64>() {
            Ok(i) => Val::Int(i),
            Err(_) => Val::Num(digits.parse().ok()?),
        }
    } else {
        if !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'e' || b == b'-' || b == b'+') || !digits.bytes().any(|b| b.is_ascii_digit()) {
            return None;
        }
        Val::Num(digits.parse::<f64>().ok()?)
    };
    let v = match v {
        Val::Int(i) => i.checked_mul(mult).map(Val::Int).unwrap_or(Val::Num(i as f64 * mult as f64)),
        Val::Num(n) => Val::Num(n * mult as f64),
        v => v,
    };
    Some(match (neg, v) {
        (true, Val::Int(i)) => Val::Int(-i),
        (true, Val::Num(n)) => Val::Num(-n),
        (_, v) => v,
    })
}

/// A value as a number (Int or Num), as arithmetic sees it.
pub fn to_num(v: &Val) -> Result<Val, String> {
    match v {
        Val::Null => Ok(Val::Int(0)),
        Val::Bool(b) => Ok(Val::Int(*b as i64)),
        Val::Int(_) | Val::Num(_) => Ok(v.clone()),
        Val::Str(s) => parse_num(s).ok_or_else(|| format!("Cannot convert value \"{s}\" to type \"System.Int32\". Error: \"Input string was not in a correct format.\"")),
        Val::List(l) if l.len() == 1 => to_num(&l[0]),
        _ => Err(format!("Cannot convert the \"{}\" value of type \"{}\" to a number.", to_str(v), type_full_name(v))),
    }
}

pub fn to_f64(v: &Val) -> Result<f64, String> {
    Ok(match to_num(v)? {
        Val::Int(i) => i as f64,
        Val::Num(n) => n,
        _ => 0.0,
    })
}

pub fn to_int(v: &Val) -> Result<i64, String> {
    Ok(match to_num(v)? {
        Val::Int(i) => i,
        Val::Num(n) => round_even(n) as i64,
        _ => 0,
    })
}

/// .NET rounds half to even: `[int]2.5` is 2.
pub fn round_even(n: f64) -> f64 {
    let r = n.round();
    if (n - n.trunc()).abs() == 0.5 && r % 2.0 != 0.0 { r - n.signum() } else { r }
}

/// The items of a value in a pipeline / `foreach`: arrays unroll, `$null` is nothing.
pub fn items(v: Val) -> Vec<Val> {
    match v {
        Val::List(l) => l,
        Val::Null => vec![],
        v => vec![v],
    }
}

/// A pipeline's output as one value: nothing → `$null`, one → itself, more → array.
pub fn collapse(mut v: Vec<Val>) -> Val {
    match v.len() {
        0 => Val::Null,
        1 => v.pop().unwrap(),
        _ => Val::List(v),
    }
}

pub fn type_full_name(v: &Val) -> String {
    match v {
        Val::Null => "null".into(),
        Val::Bool(_) => "System.Boolean".into(),
        Val::Int(i) => if i32::try_from(*i).is_ok() { "System.Int32" } else { "System.Int64" }.into(),
        Val::Num(_) => "System.Double".into(),
        Val::Str(_) => "System.String".into(),
        Val::List(_) => "System.Object[]".into(),
        Val::Map(m) => {
            if field(m, BLOCK_KEY).is_some() {
                "System.Management.Automation.ScriptBlock".into()
            } else if field(m, ERROR_KEY).is_some() {
                "System.Management.Automation.ErrorRecord".into()
            } else {
                "System.Management.Automation.PSCustomObject".into()
            }
        }
    }
}

/// A type name as written in `[…]`, lower-case and without `system.`.
pub fn norm_type(t: &str) -> String {
    let t = t.trim().to_ascii_lowercase();
    let t = t.strip_prefix("system.").unwrap_or(&t).to_string();
    match t.as_str() {
        "int32" | "int16" | "byte" | "sbyte" | "uint16" | "uint32" => "int".into(),
        "int64" | "uint64" | "ulong" | "bigint" | "numerics.biginteger" => "long".into(),
        "single" | "float" | "decimal" => "double".into(),
        "boolean" => "bool".into(),
        "management.automation.switchparameter" => "switch".into(),
        "object[]" | "array" | "collections.arraylist" => "array".into(),
        "collections.hashtable" | "collections.specialized.ordereddictionary" | "ordered" => "hashtable".into(),
        "management.automation.pscustomobject" | "management.automation.psobject" | "psobject" => "pscustomobject".into(),
        _ => t,
    }
}

/// `-is [type]`.
pub fn is_type(v: &Val, t: &str) -> bool {
    let t = norm_type(t);
    match t.as_str() {
        "string" => matches!(v, Val::Str(_)),
        "int" | "long" => matches!(v, Val::Int(_)),
        "double" => matches!(v, Val::Num(_)),
        "bool" | "switch" => matches!(v, Val::Bool(_)),
        "valuetype" => matches!(v, Val::Int(_) | Val::Num(_) | Val::Bool(_)),
        "array" | "collections.ienumerable" | "collections.ilist" => matches!(v, Val::List(_)),
        "hashtable" | "collections.idictionary" => matches!(v, Val::Map(_)) && is_block(v).is_none() && !is_error(v),
        "pscustomobject" => matches!(v, Val::Map(_)),
        "scriptblock" | "management.automation.scriptblock" => is_block(v).is_some(),
        "management.automation.errorrecord" | "errorrecord" => is_error(v),
        "object" => !matches!(v, Val::Null),
        t if t.ends_with("[]") || t.starts_with("collections.generic.list") => matches!(v, Val::List(_)),
        _ => false,
    }
}

/// `[type]$v`.
pub fn cast(t: &str, v: Val) -> Result<Val, String> {
    let t = norm_type(t);
    let bad = |v: &Val, t: &str| format!("Cannot convert value \"{}\" to type \"{t}\".", to_str(v));
    Ok(match t.as_str() {
        "int" | "long" => match &v {
            Val::Str(s) if parse_num(s).is_none() => return Err(bad(&v, &t)),
            Val::List(_) | Val::Map(_) => return Err(bad(&v, &t)),
            _ => Val::Int(to_int(&v)?),
        },
        "double" => match &v {
            Val::List(_) | Val::Map(_) => return Err(bad(&v, &t)),
            _ => Val::Num(to_f64(&v).map_err(|_| bad(&v, &t))?),
        },
        "string" => match v {
            Val::Null => Val::Str(String::new()),
            v => Val::Str(to_str(&v)),
        },
        "bool" | "switch" => Val::Bool(truthy(&v)),
        "char" => match &v {
            Val::Int(i) => Val::Str(char::from_u32(*i as u32).map(String::from).unwrap_or_default()),
            Val::Str(s) if s.chars().count() == 1 => v,
            _ => return Err(bad(&v, &t)),
        },
        "array" => match v {
            Val::Null => Val::Null,
            Val::List(l) => Val::List(l),
            v => Val::List(vec![v]),
        },
        "hashtable" | "pscustomobject" => match v {
            Val::Map(m) => Val::Map(m),
            v if t == "pscustomobject" => v,
            v => return Err(bad(&v, &t)),
        },
        "void" => Val::Null,
        t if t.ends_with("[]") => {
            let inner = &t[..t.len() - 2];
            let list = match v {
                Val::Null => return Ok(Val::Null),
                Val::List(l) => l,
                v => vec![v],
            };
            if matches!(inner, "object" | "psobject") {
                Val::List(list)
            } else {
                Val::List(list.into_iter().map(|x| cast(inner, x)).collect::<Result<_, _>>()?)
            }
        }
        t if t.starts_with("collections.generic.list") => match v {
            Val::Null => Val::List(vec![]),
            Val::List(l) => Val::List(l),
            v => Val::List(vec![v]),
        },
        // Types the simulator keeps as they are (dates, versions, URIs…).
        _ => v,
    })
}

fn lower(s: &str, cs: bool) -> String {
    if cs { s.to_string() } else { s.to_lowercase() }
}

/// `-eq` between two scalars; the left side's type decides the conversion.
pub fn equals(a: &Val, b: &Val, cs: bool) -> bool {
    match (a, b) {
        (Val::Null, Val::Null) => true,
        (Val::Null, _) | (_, Val::Null) => false,
        (Val::Str(x), _) => lower(x, cs) == lower(&to_str(b), cs),
        (Val::Int(_) | Val::Num(_), _) => match (to_num(a), to_num(b)) {
            (Ok(x), Ok(y)) => num_cmp(&x, &y) == Ordering::Equal,
            _ => false,
        },
        (Val::Bool(x), _) => *x == truthy(b),
        _ => a == b,
    }
}

fn num_cmp(a: &Val, b: &Val) -> Ordering {
    match (a, b) {
        (Val::Int(x), Val::Int(y)) => x.cmp(y),
        _ => {
            let x = to_f64(a).unwrap_or(0.0);
            let y = to_f64(b).unwrap_or(0.0);
            x.partial_cmp(&y).unwrap_or(Ordering::Equal)
        }
    }
}

/// `-lt`, `-gt`… between two scalars (None: not comparable).
pub fn compare(a: &Val, b: &Val, cs: bool) -> Option<Ordering> {
    match (a, b) {
        (Val::Null, Val::Null) => Some(Ordering::Equal),
        (Val::Null, _) => Some(Ordering::Less),
        (_, Val::Null) => Some(Ordering::Greater),
        (Val::Int(_) | Val::Num(_) | Val::Bool(_), _) => match (to_num(a), to_num(b)) {
            (Ok(x), Ok(y)) => Some(num_cmp(&x, &y)),
            _ => None,
        },
        (Val::Str(x), _) => Some(lower(x, cs).cmp(&lower(&to_str(b), cs))),
        _ => Some(to_str(a).cmp(&to_str(b))),
    }
}

/// For `Sort-Object`: numbers numerically, everything else as text.
pub fn sort_cmp(a: &Val, b: &Val) -> Ordering {
    match (a, b) {
        (Val::Int(_) | Val::Num(_), Val::Int(_) | Val::Num(_)) => num_cmp(a, b),
        (Val::Null, Val::Null) => Ordering::Equal,
        (Val::Null, _) => Ordering::Less,
        (_, Val::Null) => Ordering::Greater,
        _ => to_str(a).to_lowercase().cmp(&to_str(b).to_lowercase()),
    }
}

/// `-like`: `*`, `?`, `[a-z]`, `` ` `` escapes.
pub fn like(s: &str, pat: &str, cs: bool) -> bool {
    let s: Vec<char> = lower(s, cs).chars().collect();
    let p: Vec<char> = lower(pat, cs).chars().collect();
    fn go(s: &[char], p: &[char]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some('*') => (0..=s.len()).any(|k| go(&s[k..], &p[1..])),
            Some('?') => !s.is_empty() && go(&s[1..], &p[1..]),
            Some('[') => {
                let Some(close) = p.iter().position(|c| *c == ']') else { return !s.is_empty() && s[0] == '[' && go(&s[1..], &p[1..]) };
                let set = &p[1..close];
                let Some(c) = s.first() else { return false };
                let mut hit = false;
                let mut k = 0;
                while k < set.len() {
                    if k + 2 < set.len() && set[k + 1] == '-' {
                        hit |= set[k] <= *c && *c <= set[k + 2];
                        k += 3;
                    } else {
                        hit |= set[k] == *c;
                        k += 1;
                    }
                }
                hit && go(&s[1..], &p[close + 1..])
            }
            Some('`') if p.len() > 1 => !s.is_empty() && s[0] == p[1] && go(&s[1..], &p[2..]),
            Some(c) => !s.is_empty() && s[0] == *c && go(&s[1..], &p[1..]),
        }
    }
    go(&s, &p)
}

pub fn has_wildcard(s: &str) -> bool {
    s.contains('*') || s.contains('?') || (s.contains('[') && s.contains(']'))
}

/// `+`.
pub fn add(a: &Val, b: &Val) -> Result<Val, String> {
    Ok(match (a, b) {
        (Val::Null, b) => b.clone(),
        (Val::Str(x), b) => Val::Str(format!("{x}{}", to_str(b))),
        (Val::List(x), Val::List(y)) => Val::List(x.iter().chain(y).cloned().collect()),
        (Val::List(x), b) => {
            let mut l = x.clone();
            l.push(b.clone());
            Val::List(l)
        }
        (Val::Map(x), Val::Map(y)) => {
            let mut m = x.clone();
            for (k, v) in y {
                if field(&m, k).is_some() {
                    return Err(format!("Item has already been added. Key in dictionary: '{k}'"));
                }
                m.push((k.clone(), v.clone()));
            }
            Val::Map(m)
        }
        (Val::Map(_), _) => return Err("A hash table can only be added to another hash table.".into()),
        _ => arith(a, b, '+')?,
    })
}

/// `- * / %` (and `+` between numbers).
pub fn arith(a: &Val, b: &Val, op: char) -> Result<Val, String> {
    match (a, op) {
        (Val::Str(s), '*') => {
            let n = to_int(b)?.max(0) as usize;
            return Ok(Val::Str(s.repeat(n.min(10_000_000 / s.len().max(1)))));
        }
        (Val::List(l), '*') => {
            let n = to_int(b)?.max(0) as usize;
            return Ok(Val::List(l.iter().cloned().cycle().take(l.len() * n.min(1_000_000)).collect()));
        }
        (Val::List(_) | Val::Map(_), _) => return Err(format!("Method invocation failed because [{}] does not contain a method named 'op_{}'.", type_full_name(a), op_name(op))),
        _ => {}
    }
    let x = to_num(a)?;
    let y = to_num(b)?;
    if let (Val::Int(i), Val::Int(j)) = (&x, &y) {
        let (i, j) = (*i, *j);
        let r = match op {
            '+' => i.checked_add(j),
            '-' => i.checked_sub(j),
            '*' => i.checked_mul(j),
            '/' => {
                if j == 0 {
                    return Err("Attempted to divide by zero.".into());
                }
                if i % j == 0 { Some(i / j) } else { return Ok(Val::Num(i as f64 / j as f64)) }
            }
            '%' => {
                if j == 0 {
                    return Err("Attempted to divide by zero.".into());
                }
                Some(i % j)
            }
            _ => None,
        };
        if let Some(r) = r {
            return Ok(Val::Int(r));
        }
    }
    let (i, j) = (to_f64(&x)?, to_f64(&y)?);
    Ok(Val::Num(match op {
        '+' => i + j,
        '-' => i - j,
        '*' => i * j,
        '/' => {
            if j == 0.0 {
                return Err("Attempted to divide by zero.".into());
            }
            i / j
        }
        '%' => i % j,
        _ => 0.0,
    }))
}

fn op_name(op: char) -> &'static str {
    match op {
        '-' => "Subtraction",
        '*' => "Multiply",
        '/' => "Division",
        '%' => "Modulus",
        _ => "Addition",
    }
}

/// A value as JSON (`ConvertTo-Json`).
pub fn to_json(v: &Val) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        Val::Null => J::Null,
        Val::Bool(b) => J::Bool(*b),
        Val::Int(i) => J::from(*i),
        Val::Num(n) => serde_json::Number::from_f64(*n).map(J::Number).unwrap_or(J::Null),
        Val::Str(s) => J::String(s.clone()),
        Val::List(l) => J::Array(l.iter().map(to_json).collect()),
        Val::Map(m) => {
            if is_block(v).is_some() {
                return J::String(to_str(v));
            }
            J::Object(m.iter().filter(|(k, _)| !k.starts_with('#')).map(|(k, v)| (k.clone(), to_json(v))).collect())
        }
    }
}

pub fn from_json(j: &serde_json::Value) -> Val {
    use serde_json::Value as J;
    match j {
        J::Null => Val::Null,
        J::Bool(b) => Val::Bool(*b),
        J::Number(n) => n.as_i64().map(Val::Int).unwrap_or_else(|| Val::Num(n.as_f64().unwrap_or(0.0))),
        J::String(s) => Val::Str(s.clone()),
        J::Array(a) => Val::List(a.iter().map(from_json).collect()),
        J::Object(o) => Val::Map(o.iter().map(|(k, v)| (k.clone(), from_json(v))).collect()),
    }
}

/// A value written as PowerShell source, to pass it to a real cmdlet.
/// `object`: maps as `[pscustomobject]@{}` (pipeline input) instead of `@{}`.
pub fn ps_literal(v: &Val, object: bool) -> String {
    use crate::target::ps_quote;
    match v {
        Val::Null => "$null".into(),
        Val::Bool(b) => if *b { "$true" } else { "$false" }.into(),
        Val::Int(i) => i.to_string(),
        Val::Num(n) => {
            let s = format!("{n:?}");
            if n.is_finite() { s } else { "0".into() }
        }
        Val::Str(s) => ps_quote(s),
        Val::List(l) => format!("@({})", l.iter().map(|x| ps_literal(x, object)).collect::<Vec<_>>().join(", ")),
        Val::Map(m) => {
            if is_block(v).is_some() {
                return format!("{{{}}}", to_str(v));
            }
            let body = m.iter().filter(|(k, _)| !k.starts_with('#')).map(|(k, x)| format!("{}={}", ps_quote(k), ps_literal(x, object))).collect::<Vec<_>>().join("; ");
            if object { format!("[pscustomobject]@{{{body}}}") } else { format!("@{{{body}}}") }
        }
    }
}

/// How values look when the script prints them (the host's formatting, simplified):
/// scalars one per line, objects as `Name : Value` lists, similar small
/// objects as a table.
pub fn host_lines(vals: &[Val]) -> Vec<String> {
    let mut out = vec![];
    let mut k = 0;
    while k < vals.len() {
        match &vals[k] {
            Val::Null => {}
            Val::List(l) => out.extend(host_lines(l)),
            Val::Map(m) if is_block(&vals[k]).is_none() && !is_error(&vals[k]) => {
                let keys: Vec<&String> = m.iter().map(|(k, _)| k).filter(|k| !k.starts_with('#')).collect();
                // A run of objects with the same (few) properties: a table.
                let mut end = k + 1;
                while end < vals.len() && matches!(&vals[end], Val::Map(n) if n.iter().map(|(k, _)| k).filter(|k| !k.starts_with('#')).eq(keys.iter().copied())) {
                    end += 1;
                }
                if keys.len() <= 4 && !keys.is_empty() {
                    let rows: Vec<Vec<String>> = vals[k..end]
                        .iter()
                        .map(|v| match v {
                            Val::Map(n) => keys.iter().map(|key| crate::core::clip(&to_str(field(n, key).unwrap_or(&Val::Null)), 60)).collect(),
                            _ => vec![],
                        })
                        .collect();
                    out.extend(table(&keys.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &rows));
                } else {
                    for v in &vals[k..end] {
                        if let Val::Map(n) = v {
                            out.push(String::new());
                            let w = n.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0);
                            for (key, x) in n.iter().filter(|(k, _)| !k.starts_with('#')) {
                                out.push(format!("{key:<w$} : {}", crate::core::clip(&to_str(x), 200)));
                            }
                        }
                    }
                    out.push(String::new());
                }
                k = end;
                continue;
            }
            v => out.extend(to_str(v).lines().map(str::to_string)),
        }
        k += 1;
    }
    out
}

/// A simple text table: header, dashes, rows.
pub fn table(head: &[String], rows: &[Vec<String>]) -> Vec<String> {
    let mut w: Vec<usize> = head.iter().map(|h| h.chars().count()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            if i < w.len() {
                w[i] = w[i].max(c.chars().count());
            }
        }
    }
    let line = |cells: &[String]| cells.iter().enumerate().map(|(i, c)| format!("{c:<width$}", width = w[i])).collect::<Vec<_>>().join(" ").trim_end().to_string();
    let mut out = vec![String::new(), line(head), line(&w.iter().map(|n| "-".repeat(*n)).collect::<Vec<_>>())];
    out.extend(rows.iter().map(|r| line(r)));
    out.push(String::new());
    out
}

/// `"{0} {1:N2}" -f $a, $b`.
pub fn format(fmt: &str, args: &[Val]) -> Result<String, String> {
    let c: Vec<char> = fmt.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '{' if c.get(i + 1) == Some(&'{') => {
                out.push('{');
                i += 2;
            }
            '}' if c.get(i + 1) == Some(&'}') => {
                out.push('}');
                i += 2;
            }
            '{' => {
                let close = c[i..].iter().position(|x| *x == '}').ok_or("Error formatting a string: Input string was not in a correct format.")? + i;
                let spec: String = c[i + 1..close].iter().collect();
                let (head, f) = spec.split_once(':').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((spec.clone(), None));
                let (idx, align) = head.split_once(',').map(|(a, b)| (a.trim().to_string(), b.trim().parse::<i64>().ok())).unwrap_or((head.trim().to_string(), None));
                let idx: usize = idx.parse().map_err(|_| "Error formatting a string: Input string was not in a correct format.".to_string())?;
                let v = args.get(idx).ok_or("Error formatting a string: Index (zero based) must be greater than or equal to zero and less than the size of the argument list.")?;
                let s = match &f {
                    Some(f) => format_one(v, f),
                    None => to_str(v),
                };
                match align {
                    Some(a) if a > 0 => out.push_str(&format!("{s:>w$}", w = a as usize)),
                    Some(a) if a < 0 => out.push_str(&format!("{s:<w$}", w = (-a) as usize)),
                    _ => out.push_str(&s),
                }
                i = close + 1;
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    Ok(out)
}

/// One `{0:fmt}`: N2, F1, D3, X, P, 0.00, 000.
pub fn format_one(v: &Val, f: &str) -> String {
    let Ok(n) = to_f64(v) else { return to_str(v) };
    if matches!(v, Val::Str(_)) && parse_num(&to_str(v)).is_none() {
        return to_str(v);
    }
    let kind = f.chars().next().unwrap_or(' ').to_ascii_uppercase();
    let digits: Option<usize> = f[f.chars().next().map(|c| c.len_utf8()).unwrap_or(0)..].parse().ok();
    match kind {
        'N' => group_thousands(&format!("{:.*}", digits.unwrap_or(2), n)),
        'F' => format!("{:.*}", digits.unwrap_or(2), n),
        'D' => format!("{:0w$}", round_even(n) as i64, w = digits.unwrap_or(0)),
        'X' => {
            let s = format!("{:0w$X}", round_even(n) as i64, w = digits.unwrap_or(0));
            if f.starts_with('x') { s.to_lowercase() } else { s }
        }
        'P' => format!("{:.*} %", digits.unwrap_or(2), n * 100.0),
        'C' => group_thousands(&format!("{:.*}", digits.unwrap_or(2), n)),
        'E' => format!("{:.*E}", digits.unwrap_or(6), n),
        _ if f.chars().all(|c| c == '0' || c == '#' || c == '.' || c == ',') => {
            let decimals = f.split_once('.').map(|(_, d)| d.len()).unwrap_or(0);
            let int_zeros = f.split('.').next().unwrap_or("").chars().filter(|c| *c == '0').count();
            let s = format!("{:.*}", decimals, n);
            let (ip, dp) = s.split_once('.').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((s.clone(), None));
            let neg = ip.starts_with('-');
            let ip = ip.trim_start_matches('-');
            let mut ip = format!("{ip:0>int_zeros$}");
            if f.contains(',') {
                ip = group_thousands(&ip);
            }
            format!("{}{ip}{}", if neg { "-" } else { "" }, dp.map(|d| format!(".{d}")).unwrap_or_default())
        }
        _ => to_str(v),
    }
}

fn group_thousands(s: &str) -> String {
    let (ip, dp) = s.split_once('.').map(|(a, b)| (a, Some(b))).unwrap_or((s, None));
    let neg = ip.starts_with('-');
    let digits: Vec<char> = ip.trim_start_matches('-').chars().collect();
    let mut out = String::new();
    for (k, c) in digits.iter().enumerate() {
        if k > 0 && (digits.len() - k).is_multiple_of(3) {
            out.push(',');
        }
        out.push(*c);
    }
    format!("{}{out}{}", if neg { "-" } else { "" }, dp.map(|d| format!(".{d}")).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        assert_eq!(fmt_num(0.1 + 0.2), "0.3");
        assert_eq!(fmt_num(2.5), "2.5");
        assert_eq!(fmt_num(3.0), "3");
        assert_eq!(fmt_num(1e20), "1E+20");
        assert_eq!(parse_num("0x1F"), Some(Val::Int(31)));
        assert_eq!(parse_num("2kb"), Some(Val::Int(2048)));
        assert_eq!(parse_num(" 3.5 "), Some(Val::Num(3.5)));
        assert_eq!(parse_num("abc"), None);
        assert_eq!(cast("int", Val::Str("2.5".into())).unwrap(), Val::Int(2));
        assert_eq!(cast("int", Val::Num(3.5)).unwrap(), Val::Int(4));
        assert!(cast("int", Val::Str("x".into())).is_err());
        assert_eq!(cast("bool", Val::Str("false".into())).unwrap(), Val::Bool(true));
        assert_eq!(to_str(&Val::List(vec![Val::Int(1), Val::Str("a".into())])), "1 a");
        assert!(truthy(&Val::List(vec![Val::Int(1), Val::Int(0)])));
        assert!(!truthy(&Val::List(vec![Val::Int(0)])));
    }

    #[test]
    fn comparing_and_arith() {
        assert!(equals(&Val::Str("ABC".into()), &Val::Str("abc".into()), false));
        assert!(!equals(&Val::Str("ABC".into()), &Val::Str("abc".into()), true));
        assert!(equals(&Val::Int(5), &Val::Str("5".into()), false));
        assert_eq!(compare(&Val::Int(10), &Val::Str("9".into()), false), Some(Ordering::Greater));
        assert_eq!(compare(&Val::Str("10".into()), &Val::Int(9), false), Some(Ordering::Less), "string compare");
        assert!(like("Report.TXT", "*.txt", false));
        assert!(like("a1", "[a-c]?", false));
        assert!(!like("abc", "a?", false));
        assert_eq!(add(&Val::Int(1), &Val::Str("2".into())).unwrap(), Val::Int(3));
        assert_eq!(add(&Val::Str("1".into()), &Val::Int(2)).unwrap(), Val::Str("12".into()));
        assert_eq!(arith(&Val::Int(7), &Val::Int(2), '/').unwrap(), Val::Num(3.5));
        assert_eq!(arith(&Val::Int(6), &Val::Int(2), '/').unwrap(), Val::Int(3));
        assert!(arith(&Val::Int(1), &Val::Int(0), '/').is_err());
        assert_eq!(arith(&Val::Str("ab".into()), &Val::Int(3), '*').unwrap(), Val::Str("ababab".into()));
    }

    #[test]
    fn formatting() {
        assert_eq!(format("{0} has {1:N2} and {2,4}|{3,-3}|", &[Val::Str("x".into()), Val::Num(1234.5), Val::Int(7), Val::Int(1)]).unwrap(), "x has 1,234.50 and    7|1  |");
        assert_eq!(format("{0:D3} {0:X} {1:F1} {{}}", &[Val::Int(10), Val::Num(2.25)]).unwrap(), "010 A 2.2 {}");
        assert_eq!(format_one(&Val::Num(1.23456), "0.00"), "1.23");
        assert_eq!(ps_literal(&Val::List(vec![Val::Str("it's".into()), Val::Int(2)]), false), "@('it''s', 2)");
    }
}
