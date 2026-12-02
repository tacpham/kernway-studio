//! Properties and methods of values (`$s.Length`, `$s.Split(',')`,
//! `$list.Add(1)`, `$h.ContainsKey('a')`), indexing, and the static
//! members of .NET types the simulator knows (`[Math]::Round`,
//! `[IO.Path]::Combine`, `[IO.File]::WriteAllText`…).
//!
//! What a method on an object from the target would do is unknown (it
//! could change something: `$file.Delete()`), so such calls are never
//! made: they are reported like a command that changes something.

use super::ast::Expr;
use super::engine::{EArg, Flow, Ps, R};
use super::parse::is_lvalue;
use super::value::{self as v, collapse, field, format, to_str, truthy};
use crate::core::Val;

/// `GetType()`: `{ Name, FullName }`.
fn type_info(val: &Val) -> Val {
    let full = match val {
        Val::Map(m) if field(m, "TypeName").is_some() => field(m, "TypeName").map(to_str).unwrap_or_default(),
        v => v::type_full_name(v),
    };
    let name = full.rsplit('.').next().unwrap_or(&full).to_string();
    Val::Map(vec![("Name".into(), Val::Str(name)), ("FullName".into(), Val::Str(full))])
}

fn arg(args: &[Val], k: usize) -> String {
    args.get(k).map(to_str).unwrap_or_default()
}

fn chars(s: &str) -> Vec<char> {
    s.chars().collect()
}

/// A random-enough GUID (no `rand` crate: the hasher's random keys).
fn guid() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0));
    let a = h.finish();
    let mut h2 = std::collections::hash_map::RandomState::new().build_hasher();
    h2.write_u64(a);
    let b = h2.finish();
    format!("{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xffff, a & 0xfff, (b >> 48) & 0x3fff | 0x8000, b & 0xffff_ffff_ffff)
}

impl Ps {
    /// `$v.Name`.
    pub(super) fn member(&mut self, val: &Val, n: &str) -> R<Val> {
        let low = n.to_ascii_lowercase();
        Ok(match val {
            Val::Null => Val::Null,
            Val::Str(s) => match low.as_str() {
                "length" => Val::Int(s.chars().count() as i64),
                // `$pwd.Path`, `(Get-Location).Path`.
                "path" | "providerpath" => Val::Str(s.clone()),
                _ => Val::Null,
            },
            Val::List(l) => match low.as_str() {
                "count" | "length" | "longlength" => Val::Int(l.len() as i64),
                "rank" => Val::Int(1),
                _ => {
                    // Member enumeration: the property of each item.
                    let mut out = vec![];
                    for x in l {
                        match self.member(x, n)? {
                            Val::Null => {}
                            Val::List(inner) => out.extend(inner),
                            x => out.push(x),
                        }
                    }
                    collapse(out)
                }
            },
            Val::Map(m) => {
                if let Some(x) = field(m, n) {
                    return Ok(x.clone());
                }
                let user: Vec<&(String, Val)> = m.iter().filter(|(k, _)| !k.starts_with('#')).collect();
                match low.as_str() {
                    "count" | "length" => Val::Int(user.len() as i64),
                    "keys" => Val::List(user.iter().map(|(k, _)| Val::Str(k.clone())).collect()),
                    "values" => Val::List(user.iter().map(|(_, x)| x.clone()).collect()),
                    "psobject" => Val::Map(vec![(
                        "Properties".into(),
                        Val::List(user.iter().map(|(k, x)| Val::Map(vec![("Name".into(), Val::Str(k.clone())), ("Value".into(), x.clone()), ("MemberType".into(), Val::Str("NoteProperty".into()))])).collect()),
                    )]),
                    _ => Val::Null,
                }
            }
            _ => Val::Null,
        })
    }

    /// `$v[i]`.
    pub(super) fn index(&mut self, val: &Val, i: &Val) -> R<Val> {
        if let Val::List(ix) = i
            && !matches!(val, Val::Map(_))
        {
            let mut out = vec![];
            for k in ix {
                out.push(self.index(val, k)?);
            }
            return Ok(Val::List(out));
        }
        Ok(match val {
            Val::Null => return Err(self.rt("Cannot index into a null array.")),
            Val::List(l) => {
                let k = v::to_int(i).map_err(|e| self.rt(e))?;
                let n = l.len() as i64;
                let k = if k < 0 { n + k } else { k };
                if k < 0 || k >= n { Val::Null } else { l[k as usize].clone() }
            }
            Val::Str(s) => {
                let c = chars(s);
                let k = v::to_int(i).map_err(|e| self.rt(e))?;
                let n = c.len() as i64;
                let k = if k < 0 { n + k } else { k };
                if k < 0 || k >= n { Val::Null } else { Val::Str(c[k as usize].to_string()) }
            }
            Val::Map(m) => match i {
                Val::List(keys) => Val::List(keys.iter().map(|k| field(m, &to_str(k)).cloned().unwrap_or(Val::Null)).collect()),
                k => field(m, &to_str(k)).cloned().unwrap_or(Val::Null),
            },
            scalar => {
                if v::to_int(i).ok() == Some(0) {
                    scalar.clone()
                } else {
                    Val::Null
                }
            }
        })
    }

    /// `$target.Name(args)`.
    pub(super) fn method(&mut self, target: &Expr, name: &str, args: Vec<Val>) -> R<Val> {
        let low = name.to_ascii_lowercase();
        let tv = self.eval(target)?;
        if let Some(b) = self.get_block(&tv) {
            return match low.as_str() {
                "invoke" | "invokereturnasis" => {
                    let out = self.call("<ScriptBlock>", &b, args.into_iter().map(EArg::Val).collect(), None, false, None)?;
                    Ok(collapse(out))
                }
                "getnewclosure" => Ok(tv),
                _ => Ok(Val::Str(to_str(&tv))),
            };
        }
        match low.as_str() {
            "gettype" => return Ok(type_info(&tv)),
            "equals" => return Ok(Val::Bool(args.first().is_some_and(|a| v::equals(&tv, a, true)))),
            "gethashcode" => return Ok(Val::Int(to_str(&tv).bytes().fold(17i64, |h, b| h.wrapping_mul(31).wrapping_add(b as i64)))),
            _ => {}
        }
        // Methods that change the value: write it back to the variable.
        if is_lvalue(target)
            && let Some((new, ret)) = self.mutate(&tv, &low, &args)?
        {
            self.assign(target, new)?;
            return Ok(ret);
        }
        match &tv {
            Val::Null => Err(self.rt("You cannot call a method on a null-valued expression.")),
            Val::Str(s) => self.str_method(s, name, &low, &args),
            Val::Int(_) | Val::Num(_) | Val::Bool(_) => match low.as_str() {
                "tostring" => Ok(Val::Str(match args.first() {
                    Some(f) => v::format_one(&tv, &to_str(f)),
                    None => to_str(&tv),
                })),
                "compareto" => Ok(Val::Int(match v::compare(&tv, args.first().unwrap_or(&Val::Null), false) {
                    Some(std::cmp::Ordering::Less) => -1,
                    Some(std::cmp::Ordering::Greater) => 1,
                    _ => 0,
                })),
                _ => Err(self.rt(format!("Method invocation failed because [{}] does not contain a method named '{name}'.", v::type_full_name(&tv)))),
            },
            Val::List(l) => self.list_method(l, name, &low, args),
            Val::Map(m) => match low.as_str() {
                "containskey" | "contains" => Ok(Val::Bool(field(m, &arg(&args, 0)).is_some())),
                "containsvalue" => Ok(Val::Bool(m.iter().any(|(_, x)| args.first().is_some_and(|a| v::equals(x, a, false))))),
                "clone" | "psobject" => Ok(tv.clone()),
                "getenumerator" => Ok(Val::List(m.iter().filter(|(k, _)| !k.starts_with('#')).map(|(k, x)| Val::Map(vec![("Key".into(), Val::Str(k.clone())), ("Value".into(), x.clone()), ("Name".into(), Val::Str(k.clone()))])).collect())),
                "tostring" => Ok(Val::Str(to_str(&tv))),
                "get_item" => Ok(field(m, &arg(&args, 0)).cloned().unwrap_or(Val::Null)),
                _ => {
                    if let Some(b) = field(m, name).and_then(|x| self.get_block(x)) {
                        let out = self.call(name, &b, args.into_iter().map(EArg::Val).collect(), None, false, None)?;
                        return Ok(collapse(out));
                    }
                    // A method of an object from the target (`$item.Delete()`): unknown, so never made.
                    let shown = format!("{}.{name}({})", short_expr(target), args.iter().map(|a| v::ps_literal(a, false)).collect::<Vec<_>>().join(", "));
                    self.simulated(shown, format!("call the method {name}() of an object (not run: the simulator cannot tell what it changes)"));
                    Ok(Val::Null)
                }
            },
        }
    }

    /// Methods that change their object: `(new value, what the call returns)`.
    fn mutate(&mut self, tv: &Val, low: &str, args: &[Val]) -> R<Option<(Val, Val)>> {
        let a0 = args.first().cloned().unwrap_or(Val::Null);
        Ok(match (tv, low) {
            (Val::List(l), "add") => {
                let mut n = l.clone();
                n.push(a0);
                Some((Val::List(n), Val::Null))
            }
            (Val::List(l), "addrange") => {
                let mut n = l.clone();
                n.extend(v::items(a0));
                Some((Val::List(n), Val::Null))
            }
            (Val::List(l), "remove") => {
                let mut n = l.clone();
                let found = n.iter().position(|x| v::equals(x, &a0, true));
                if let Some(k) = found {
                    n.remove(k);
                }
                Some((Val::List(n), Val::Null))
            }
            (Val::List(l), "removeat") => {
                let k = v::to_int(&a0).map_err(|e| self.rt(e))?;
                if k < 0 || k as usize >= l.len() {
                    return Err(self.rt("Exception calling \"RemoveAt\": Index was out of range."));
                }
                let mut n = l.clone();
                n.remove(k as usize);
                Some((Val::List(n), Val::Null))
            }
            (Val::List(l), "insert") => {
                let k = v::to_int(&a0).map_err(|e| self.rt(e))?.clamp(0, l.len() as i64) as usize;
                let mut n = l.clone();
                n.insert(k, args.get(1).cloned().unwrap_or(Val::Null));
                Some((Val::List(n), Val::Null))
            }
            (Val::List(_), "clear") => Some((Val::List(vec![]), Val::Null)),
            (Val::List(l), "reverse") => Some((Val::List(l.iter().rev().cloned().collect()), Val::Null)),
            (Val::List(l), "sort") => {
                let mut n = l.clone();
                n.sort_by(v::sort_cmp);
                Some((Val::List(n), Val::Null))
            }
            (Val::Map(m), "add") => {
                let k = to_str(&a0);
                if field(m, &k).is_some() {
                    return Err(self.rt(format!("Exception calling \"Add\" with \"2\" argument(s): \"Item has already been added. Key in dictionary: '{k}'\"")));
                }
                let mut n = m.clone();
                n.push((k, args.get(1).cloned().unwrap_or(Val::Null)));
                Some((Val::Map(n), Val::Null))
            }
            (Val::Map(m), "remove") => {
                let k = to_str(&a0);
                Some((Val::Map(m.iter().filter(|(n, _)| !n.eq_ignore_ascii_case(&k)).cloned().collect()), Val::Null))
            }
            (Val::Map(m), "clear") => Some((Val::Map(m.iter().filter(|(k, _)| k.starts_with('#')).cloned().collect()), Val::Null)),
            (Val::Map(m), "set_item") => {
                let mut n = m.clone();
                v::set_field(&mut n, &to_str(&a0), args.get(1).cloned().unwrap_or(Val::Null));
                Some((Val::Map(n), Val::Null))
            }
            // A [System.Text.StringBuilder] is kept as its text.
            (Val::Str(s), "append") => Some((Val::Str(format!("{s}{}", to_str(&a0))), Val::Null)),
            (Val::Str(s), "appendline") => Some((Val::Str(format!("{s}{}\n", to_str(&a0))), Val::Null)),
            (Val::Str(s), "appendformat") => {
                let t = format(&to_str(&a0), &args[1.min(args.len())..]).map_err(|e| self.rt(e))?;
                Some((Val::Str(format!("{s}{t}")), Val::Null))
            }
            _ => None,
        })
    }

    fn str_method(&mut self, s: &str, name: &str, low: &str, args: &[Val]) -> R<Val> {
        let c = chars(s);
        let a0 = arg(args, 0);
        let ignore_case = |k: usize| args.get(k).is_some_and(|a| {
            let t = to_str(a).to_ascii_lowercase();
            t.contains("ignorecase") || t == "5" || t == "1" || t == "3" || t == "true"
        });
        let idx = |s: &Self, k: usize| -> R<usize> { v::to_int(args.get(k).unwrap_or(&Val::Int(0))).map(|i| i.max(0) as usize).map_err(|e| s.rt(e)) };
        let fail = |s: &Self, why: &str| s.rt(format!("Exception calling \"{name}\" with \"{}\" argument(s): \"{why}\"", args.len()));
        Ok(match low {
            "toupper" | "toupperinvariant" => Val::Str(s.to_uppercase()),
            "tolower" | "tolowerinvariant" => Val::Str(s.to_lowercase()),
            "trim" | "trimstart" | "trimend" => {
                let set: Vec<char> = args.iter().flat_map(|a| to_str(a).chars().collect::<Vec<_>>()).collect();
                let pred = |ch: char| if set.is_empty() { ch.is_whitespace() } else { set.contains(&ch) };
                Val::Str(match low {
                    "trim" => s.trim_matches(pred),
                    "trimstart" => s.trim_start_matches(pred),
                    _ => s.trim_end_matches(pred),
                }
                .to_string())
            }
            "split" => {
                let remove_empty = args.iter().skip(1).any(|a| {
                    let t = to_str(a).to_ascii_lowercase();
                    t.contains("removeemptyentries") || (matches!(a, Val::Int(1)) && args.len() > 1)
                });
                let max = args.get(1).filter(|a| matches!(a, Val::Int(_)) && args.len() > 2).and_then(|a| v::to_int(a).ok());
                let parts: Vec<String> = if args.is_empty() {
                    s.split(char::is_whitespace).map(str::to_string).collect()
                } else if args.len() == 1 && a0.chars().count() > 1 && !matches!(args[0], Val::List(_)) {
                    // .NET (PowerShell 7): one string argument splits on the whole string.
                    s.split(a0.as_str()).map(str::to_string).collect()
                } else {
                    let set: Vec<char> = match &args[0] {
                        Val::List(l) => l.iter().flat_map(|x| to_str(x).chars().collect::<Vec<_>>()).collect(),
                        a => to_str(a).chars().collect(),
                    };
                    match max {
                        Some(m) if m > 0 => s.splitn(m as usize, |ch| set.contains(&ch)).map(str::to_string).collect(),
                        _ => s.split(|ch| set.contains(&ch)).map(str::to_string).collect(),
                    }
                };
                Val::List(parts.into_iter().filter(|p| !remove_empty || !p.is_empty()).map(Val::Str).collect())
            }
            "replace" => {
                if a0.is_empty() {
                    return Err(fail(self, "String cannot be of zero length."));
                }
                Val::Str(s.replace(&a0, &arg(args, 1)))
            }
            "contains" => Val::Bool(if ignore_case(1) { s.to_lowercase().contains(&a0.to_lowercase()) } else { s.contains(&a0) }),
            "startswith" => Val::Bool(if ignore_case(1) { s.to_lowercase().starts_with(&a0.to_lowercase()) } else { s.starts_with(&a0) }),
            "endswith" => Val::Bool(if ignore_case(1) { s.to_lowercase().ends_with(&a0.to_lowercase()) } else { s.ends_with(&a0) }),
            "substring" => {
                let start = idx(self, 0)?;
                if start > c.len() {
                    return Err(fail(self, "startIndex cannot be larger than length of string."));
                }
                let len = if args.len() > 1 { idx(self, 1)? } else { c.len() - start };
                if start + len > c.len() {
                    return Err(fail(self, "Index and length must refer to a location within the string."));
                }
                Val::Str(c[start..start + len].iter().collect())
            }
            "indexof" | "lastindexof" => {
                let needle = chars(&a0);
                let from = if args.len() > 1 && matches!(args[1], Val::Int(_)) { idx(self, 1)? } else { 0 };
                let hay: Vec<char> = if ignore_case(args.len().saturating_sub(1).max(1)) { s.to_lowercase().chars().collect() } else { c.clone() };
                let needle: Vec<char> = if ignore_case(args.len().saturating_sub(1).max(1)) { a0.to_lowercase().chars().collect() } else { needle };
                let hits = (0..=hay.len().saturating_sub(needle.len())).filter(|k| *k >= from && hay.len() >= needle.len() && hay[*k..*k + needle.len()] == needle[..]);
                let pos = if low == "indexof" { hits.min() } else { hits.max() };
                Val::Int(pos.map(|p| p as i64).unwrap_or(-1))
            }
            "padleft" | "padright" => {
                let w = idx(self, 0)?;
                let ch = arg(args, 1).chars().next().unwrap_or(' ');
                let fill: String = std::iter::repeat_n(ch, w.saturating_sub(c.len())).collect();
                Val::Str(if low == "padleft" { format!("{fill}{s}") } else { format!("{s}{fill}") })
            }
            "insert" => {
                let k = idx(self, 0)?.min(c.len());
                Val::Str(format!("{}{}{}", c[..k].iter().collect::<String>(), arg(args, 1), c[k..].iter().collect::<String>()))
            }
            "remove" => {
                let k = idx(self, 0)?.min(c.len());
                let n = if args.len() > 1 { idx(self, 1)? } else { c.len() - k };
                Val::Str(c.iter().enumerate().filter(|(i, _)| *i < k || *i >= k + n).map(|(_, ch)| *ch).collect())
            }
            "tochararray" | "getenumerator" => Val::List(c.iter().map(|ch| Val::Str(ch.to_string())).collect()),
            "compareto" => Val::Int(match s.cmp(&a0) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            }),
            "tostring" | "clone" | "normalize" | "trimnull" => Val::Str(s.to_string()),
            "isnormalized" => Val::Bool(true),
            _ => return Err(self.rt(format!("Method invocation failed because [System.String] does not contain a method named '{name}'."))),
        })
    }

    fn list_method(&mut self, l: &[Val], name: &str, low: &str, args: Vec<Val>) -> R<Val> {
        Ok(match low {
            "contains" => Val::Bool(args.first().is_some_and(|a| l.iter().any(|x| v::equals(x, a, true)))),
            "indexof" => Val::Int(args.first().and_then(|a| l.iter().position(|x| v::equals(x, a, true))).map(|p| p as i64).unwrap_or(-1)),
            "toarray" | "clone" => Val::List(l.to_vec()),
            "getenumerator" => Val::List(l.to_vec()),
            "tostring" => Val::Str("System.Object[]".into()),
            "where" => {
                let Some(b) = args.first().and_then(|a| self.get_block(a)) else { return Err(self.rt("Where() needs a script block: .Where({ $_ -gt 1 })")) };
                let mode = arg(&args, 1).to_ascii_lowercase();
                let mut out = vec![];
                for x in l {
                    if truthy(&collapse(self.run_here(&b, Some(x.clone()), vec![])?)) {
                        out.push(x.clone());
                        if mode == "first" {
                            break;
                        }
                    }
                }
                if mode == "last" {
                    out = out.pop().into_iter().collect();
                }
                Val::List(out)
            }
            "foreach" => {
                let mut out = vec![];
                match args.first() {
                    Some(a) if self.get_block(a).is_some() => {
                        let b = self.get_block(a).unwrap();
                        for x in l {
                            out.extend(self.run_here(&b, Some(x.clone()), vec![])?);
                        }
                    }
                    Some(a) => {
                        let m = to_str(a);
                        for x in l {
                            out.push(self.member(x, &m)?);
                        }
                    }
                    None => {}
                }
                Val::List(out)
            }
            _ => {
                // Member enumeration of a method: call it on each item.
                let mut out = vec![];
                for x in l {
                    let r = match x {
                        Val::Str(s) => self.str_method(s, name, low, &args)?,
                        Val::List(inner) => self.list_method(inner, name, low, args.clone())?,
                        _ => return Err(self.rt(format!("Method invocation failed because [System.Object[]] does not contain a method named '{name}'."))),
                    };
                    out.push(r);
                }
                Val::List(out)
            }
        })
    }

    /// `[Type]::Member`.
    pub(super) fn static_member(&mut self, t: &str, n: &str) -> R<Val> {
        let ty = v::norm_type(t);
        let low = n.to_ascii_lowercase();
        Ok(match (ty.as_str(), low.as_str()) {
            ("math", "pi") => Val::Num(std::f64::consts::PI),
            ("math", "e") => Val::Num(std::f64::consts::E),
            ("int", "maxvalue") => Val::Int(i32::MAX as i64),
            ("int", "minvalue") => Val::Int(i32::MIN as i64),
            ("long", "maxvalue") => Val::Int(i64::MAX),
            ("long", "minvalue") => Val::Int(i64::MIN),
            ("double", "maxvalue") => Val::Num(f64::MAX),
            ("double", "nan") => Val::Num(f64::NAN),
            ("string", "empty") => Val::Str(String::new()),
            ("environment", "newline") => Val::Str(if self.windows { "\r\n" } else { "\n" }.into()),
            ("environment", "currentdirectory") => Val::Str(self.cwd.clone()),
            ("environment", "username") => Val::Str(self.env_get("USER").or_else(|| self.env_get("USERNAME")).unwrap_or_default()),
            ("environment", "machinename") => Val::Str(self.env_get("COMPUTERNAME").or_else(|| self.env_get("HOSTNAME")).unwrap_or_else(|| self.real_value("[Environment]::MachineName").map(|v| to_str(&v)).unwrap_or_default())),
            ("environment", "is64bitoperatingsystem") | ("environment", "is64bitprocess") => Val::Bool(true),
            ("environment", "processorcount") => Val::Int(std::thread::available_parallelism().map(|n| n.get() as i64).unwrap_or(1)),
            ("environment", "osversion") => Val::Str(if self.windows { "Microsoft Windows" } else { "Unix" }.into()),
            ("io.path", "directoryseparatorchar") => Val::Str(if self.windows { "\\" } else { "/" }.into()),
            ("io.path", "pathseparator") => Val::Str(if self.windows { ";" } else { ":" }.into()),
            ("datetime", "now") | ("datetime", "today") | ("datetime", "utcnow") => {
                let code = match low.as_str() {
                    "now" => "[datetime]::Now",
                    "today" => "[datetime]::Today",
                    _ => "[datetime]::UtcNow",
                };
                self.real_value(code)?
            }
            ("management.automation.pscustomobject", _) => Val::Null,
            // Enum values (`[IO.SearchOption]::AllDirectories`, `[ConsoleColor]::Red`): their name.
            _ => Val::Str(n.to_string()),
        })
    }

    /// `[Type]::Method(args)`.
    pub(super) fn static_call(&mut self, t: &str, n: &str, args: Vec<Val>) -> R<Val> {
        let ty = v::norm_type(t);
        let low = n.to_ascii_lowercase();
        let a = |k: usize| arg(&args, k);
        let f = |s: &Self, k: usize| v::to_f64(args.get(k).unwrap_or(&Val::Null)).map_err(|e| s.rt(e));
        let num = |x: f64| if x == x.trunc() && x.abs() < 9e15 { Val::Int(x as i64) } else { Val::Num(x) };
        Ok(match (ty.as_str(), low.as_str()) {
            (_, "new") => return self.construct(t, &ty, args),
            ("math", "round") => {
                let x = f(self, 0)?;
                match args.get(1) {
                    Some(d) => {
                        let p = 10f64.powi(v::to_int(d).unwrap_or(0) as i32);
                        Val::Num(v::round_even(x * p) / p)
                    }
                    None => Val::Num(v::round_even(x)),
                }
            }
            ("math", "floor") => Val::Num(f(self, 0)?.floor()),
            ("math", "ceiling") => Val::Num(f(self, 0)?.ceil()),
            ("math", "truncate") => Val::Num(f(self, 0)?.trunc()),
            ("math", "abs") => match args.first() {
                Some(Val::Int(i)) => Val::Int(i.abs()),
                _ => Val::Num(f(self, 0)?.abs()),
            },
            ("math", "max") | ("math", "min") => {
                let (x, y) = (args.first().cloned().unwrap_or(Val::Null), args.get(1).cloned().unwrap_or(Val::Null));
                let bigger = v::compare(&x, &y, false) == Some(std::cmp::Ordering::Greater);
                if (low == "max") == bigger { x } else { y }
            }
            ("math", "pow") => num(f(self, 0)?.powf(f(self, 1)?)),
            ("math", "sqrt") => Val::Num(f(self, 0)?.sqrt()),
            ("math", "log") => Val::Num(f(self, 0)?.ln()),
            ("math", "log10") => Val::Num(f(self, 0)?.log10()),
            ("math", "exp") => Val::Num(f(self, 0)?.exp()),
            ("math", "sign") => Val::Int(f(self, 0)?.signum() as i64),
            ("string", "isnullorempty") => Val::Bool(to_str(args.first().unwrap_or(&Val::Null)).is_empty()),
            ("string", "isnullorwhitespace") => Val::Bool(to_str(args.first().unwrap_or(&Val::Null)).trim().is_empty()),
            ("string", "join") => {
                let parts: Vec<Val> = if args.len() == 2 { v::items(args[1].clone()) } else { args[1.min(args.len())..].to_vec() };
                Val::Str(parts.iter().map(to_str).collect::<Vec<_>>().join(&a(0)))
            }
            ("string", "concat") => Val::Str(args.iter().map(to_str).collect()),
            ("string", "format") => {
                let rest: Vec<Val> = if args.len() == 2 { v::items(args[1].clone()) } else { args[1.min(args.len())..].to_vec() };
                Val::Str(format(&a(0), &rest).map_err(|e| self.rt(e))?)
            }
            ("string", "equals") => Val::Bool(a(0) == a(1)),
            ("string", "compare") => Val::Int(a(0).to_lowercase().cmp(&a(1).to_lowercase()) as i64),
            ("int", "parse") | ("long", "parse") | ("double", "parse") | ("bool", "parse") => {
                let target = if ty == "bool" { "bool" } else { ty.as_str() };
                if target == "bool" {
                    match a(0).trim().to_ascii_lowercase().as_str() {
                        "true" => Val::Bool(true),
                        "false" => Val::Bool(false),
                        _ => return Err(self.rt(format!("String '{}' was not recognized as a valid Boolean.", a(0)))),
                    }
                } else {
                    self.cast(target, Val::Str(a(0)))?
                }
            }
            ("io.path", "combine") | ("io.path", "join") => {
                let mut p = String::new();
                for x in &args {
                    let s = to_str(x);
                    if s.starts_with('/') || s.as_bytes().get(1) == Some(&b':') || p.is_empty() {
                        p = s;
                    } else {
                        let sep = if p.contains('\\') && !p.contains('/') { '\\' } else { '/' };
                        p = format!("{}{sep}{s}", p.trim_end_matches(['/', '\\']));
                    }
                }
                Val::Str(p)
            }
            ("io.path", "getfilename") => Val::Str(leaf(&a(0)).to_string()),
            ("io.path", "getdirectoryname") => Val::Str(parent(&a(0))),
            ("io.path", "getextension") => Val::Str(extension(leaf(&a(0)))),
            ("io.path", "getfilenamewithoutextension") => {
                let full = a(0);
                let l = leaf(&full);
                let e = extension(l);
                Val::Str(l[..l.len() - e.len()].to_string())
            }
            ("io.path", "changeextension") => {
                let p = a(0);
                let e = extension(leaf(&p));
                let ext = a(1);
                let ext = if ext.starts_with('.') || ext.is_empty() { ext } else { format!(".{ext}") };
                Val::Str(format!("{}{ext}", &p[..p.len() - e.len()]))
            }
            ("io.path", "getfullpath") => Val::Str(self.abs(&a(0))),
            ("io.path", "ispathrooted") => Val::Bool(a(0).starts_with('/') || a(0).starts_with('\\') || a(0).as_bytes().get(1) == Some(&b':')),
            ("io.path", "gettemppath") => Val::Str(format!("{}/", self.env_get("TMPDIR").or_else(|| self.env_get("TEMP")).unwrap_or_else(|| "/tmp".into()).trim_end_matches('/'))),
            ("io.path", "getrandomfilename") => Val::Str(format!("{}.tmp", &guid()[..8])),
            ("io.file", "exists") => Val::Bool(self.exists(&self.abs(&a(0)))? == Some(false)),
            ("io.directory", "exists") => Val::Bool(self.exists(&self.abs(&a(0)))? == Some(true)),
            ("io.file", "readalltext") | ("io.file", "readalllines") => {
                let p = self.abs(&a(0));
                match self.read_file(&p)? {
                    Some(t) if low == "readalltext" => Val::Str(t),
                    Some(t) => Val::List(t.lines().map(|l| Val::Str(l.into())).collect()),
                    None => return Err(self.rt_typed(format!("Exception calling \"{n}\" with \"1\" argument(s): \"Could not find file '{p}'.\""), "System.IO.FileNotFoundException")),
                }
            }
            ("io.file", "writealltext") | ("io.file", "appendalltext") | ("io.file", "writealllines") | ("io.file", "appendalllines") => {
                let p = self.abs(&a(0));
                let text = if low.ends_with("lines") { v::items(args.get(1).cloned().unwrap_or(Val::Null)).iter().map(|x| format!("{}\n", to_str(x))).collect() } else { a(1) };
                self.write_file(&format!("[IO.File]::{n}({})", v::ps_literal(&Val::Str(a(0)), false)), &p, text, low.starts_with("append"))?;
                Val::Null
            }
            ("io.file", "delete") | ("io.directory", "delete") => {
                let p = self.abs(&a(0));
                if self.exists(&p)?.is_some() {
                    self.vfs.delete(&p);
                }
                self.simulated(format!("[IO.{}]::Delete('{p}')", if ty == "io.file" { "File" } else { "Directory" }), format!("delete {p}"));
                Val::Null
            }
            ("io.file", "copy") | ("io.file", "move") => {
                let (s, d) = (self.abs(&a(0)), self.abs(&a(1)));
                let text = self.read_file(&s)?.ok_or_else(|| self.rt_typed(format!("Could not find file '{s}'."), "System.IO.FileNotFoundException"))?;
                self.vfs.write(&d, text, false);
                if low == "move" {
                    self.vfs.delete(&s);
                }
                self.simulated(format!("[IO.File]::{n}('{s}', '{d}')"), format!("{} {s} to {d}", if low == "move" { "move" } else { "copy" }));
                Val::Null
            }
            ("io.directory", "createdirectory") => {
                let p = self.abs(&a(0));
                self.vfs.mkdir(&p);
                self.simulated(format!("[IO.Directory]::CreateDirectory('{p}')"), format!("create the folder {p}"));
                Val::Map(vec![("Name".into(), Val::Str(leaf(&p).into())), ("FullName".into(), Val::Str(p))])
            }
            ("io.directory", "getfiles") | ("io.directory", "getdirectories") | ("io.directory", "getfilesystementries") => {
                let p = self.abs(&a(0));
                let pat = if args.len() > 1 { a(1) } else { "*".into() };
                let want_dirs = low == "getdirectories";
                let all = low == "getfilesystementries";
                let list = self.list_dir(&p)?;
                Val::List(list.into_iter().filter(|(n, d)| (all || *d == want_dirs) && v::like(n, &pat, false)).map(|(n, _)| Val::Str(format!("{}/{n}", p.trim_end_matches('/')))).collect())
            }
            ("io.directory", "getcurrentdirectory") => Val::Str(self.cwd.clone()),
            ("environment", "getenvironmentvariable") => {
                self.seen_env(&a(0));
                self.env_get(&a(0)).map(Val::Str).unwrap_or(Val::Null)
            }
            ("environment", "setenvironmentvariable") => {
                let target = a(2).to_ascii_lowercase();
                if target.is_empty() || target == "process" || target == "0" {
                    let val = args.get(1).filter(|x| **x != Val::Null).map(to_str);
                    self.env_set(&a(0), val.filter(|s| !s.is_empty()));
                } else {
                    self.simulated(format!("[Environment]::SetEnvironmentVariable('{}', …, '{}')", a(0), a(2)), format!("set the {} environment variable {}", a(2), a(0)));
                }
                Val::Null
            }
            ("environment", "exit") => return Err(Flow::Exit(v::to_int(args.first().unwrap_or(&Val::Int(0))).unwrap_or(0) as i32)),
            ("environment", "getfolderpath") => Val::Str(self.home()),
            ("guid", "newguid") => Val::Str(guid()),
            ("regex", "escape") => Val::Str(super::regex::escape(&a(0))),
            ("regex", "unescape") => Val::Str(a(0).replace('\\', "")),
            ("regex", "ismatch") => Val::Bool(self.regex(&a(1), false)?.is_match(&a(0))),
            ("regex", "replace") => Val::Str(self.regex(&a(1), false)?.replace(&a(0), &a(2))),
            ("regex", "split") => Val::List(self.regex(&a(1), false)?.split(&a(0), 0).into_iter().map(Val::Str).collect()),
            ("regex", "match") | ("regex", "matches") => {
                let re = self.regex(&a(1), false)?;
                let names = re.names().to_vec();
                let mk = |f: &super::regex::Found| {
                    let groups: Vec<Val> = f
                        .groups
                        .iter()
                        .enumerate()
                        .map(|(g, t)| {
                            let name = names.iter().find(|(_, k)| *k == g).map(|(n, _)| n.clone()).unwrap_or_else(|| g.to_string());
                            Val::Map(vec![("Name".into(), Val::Str(name)), ("Success".into(), Val::Bool(t.is_some())), ("Value".into(), Val::Str(t.clone().unwrap_or_default()))])
                        })
                        .collect();
                    Val::Map(vec![("Success".into(), Val::Bool(true)), ("Value".into(), Val::Str(f.groups[0].clone().unwrap_or_default())), ("Index".into(), Val::Int(f.start as i64)), ("Groups".into(), Val::List(groups))])
                };
                if low == "match" {
                    match re.find(&a(0)) {
                        Some(f) => mk(&f),
                        None => Val::Map(vec![("Success".into(), Val::Bool(false)), ("Value".into(), Val::Str(String::new())), ("Groups".into(), Val::List(vec![]))]),
                    }
                } else {
                    Val::List(re.find_all(&a(0)).iter().map(mk).collect())
                }
            }
            ("convert", "toint32") | ("convert", "toint64") => match args.get(1) {
                Some(b) => {
                    let base = v::to_int(b).unwrap_or(10) as u32;
                    Val::Int(i64::from_str_radix(a(0).trim().trim_start_matches("0x"), base).map_err(|e| self.rt(e.to_string()))?)
                }
                None => self.cast("long", args.first().cloned().unwrap_or(Val::Null))?,
            },
            ("convert", "tostring") => match args.get(1) {
                Some(b) => {
                    let x = v::to_int(args.first().unwrap_or(&Val::Null)).map_err(|e| self.rt(e))?;
                    Val::Str(match v::to_int(b).unwrap_or(10) {
                        2 => format!("{x:b}"),
                        8 => format!("{x:o}"),
                        16 => format!("{x:x}"),
                        _ => x.to_string(),
                    })
                }
                None => Val::Str(a(0)),
            },
            ("convert", "toboolean") => Val::Bool(truthy(args.first().unwrap_or(&Val::Null))),
            ("convert", "todouble") => Val::Num(f(self, 0)?),
            ("console", "writeline") | ("console", "write") => {
                let text = a(0);
                self.print(if low == "writeline" { format!("{text}\n") } else { text }, false);
                Val::Null
            }
            ("console", "readline") => Val::Str(self.input.pop_front().unwrap_or_default()),
            ("threading.thread", "sleep") => {
                let at = self.loc();
                self.event(crate::core::Event::Skipped { at, what: format!("slept {} ms (skipped)", a(0)) });
                Val::Null
            }
            ("io.path", "gettempfilename") => {
                let p = format!("{}/tmp{}.tmp", self.env_get("TMPDIR").unwrap_or_else(|| "/tmp".into()).trim_end_matches('/'), &guid()[..6]);
                self.vfs.write(&p, String::new(), false);
                self.simulated("[IO.Path]::GetTempFileName()".into(), format!("create the empty file {p}"));
                Val::Str(p)
            }
            _ => {
                // Unknown .NET calls could change anything: not made.
                let shown = format!("[{t}]::{n}({})", args.iter().map(|x| v::ps_literal(x, false)).collect::<Vec<_>>().join(", "));
                self.simulated(shown, format!("call the .NET method [{t}]::{n}() (not run: the simulator does not know what it changes)"));
                Val::Null
            }
        })
    }

    /// `[Type]::new(…)` / `New-Object Type`.
    pub(super) fn construct(&mut self, t: &str, ty: &str, args: Vec<Val>) -> R<Val> {
        let a0 = args.first().cloned().unwrap_or(Val::Null);
        Ok(if ty.ends_with("exception") {
            let full = if t.to_ascii_lowercase().starts_with("system.") { t.to_string() } else { format!("System.{t}") };
            let full = full.split('.').map(|s| {
                let mut c = s.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            });
            let full: Vec<String> = full.collect();
            Val::Map(vec![("Message".into(), Val::Str(to_str(&a0))), ("TypeName".into(), Val::Str(full.join(".")))])
        } else if ty == "array" || ty.starts_with("collections.generic.list") || ty.starts_with("collections.generic.hashset") || ty.starts_with("collections.generic.queue") || ty.starts_with("collections.generic.stack") || ty.ends_with("[]") {
            match a0 {
                Val::List(l) => Val::List(l),
                _ => Val::List(vec![]),
            }
        } else if ty == "hashtable" || ty == "pscustomobject" || ty.starts_with("collections.generic.dictionary") || ty.starts_with("collections.specialized") || ty == "object" {
            match a0 {
                Val::Map(m) => Val::Map(m),
                _ => Val::Map(vec![]),
            }
        } else if ty == "text.stringbuilder" {
            match a0 {
                Val::Null | Val::Int(_) => Val::Str(String::new()),
                v => Val::Str(to_str(&v)),
            }
        } else if ty == "string" {
            Val::Str(to_str(&a0))
        } else if ty == "datetime" {
            let n: Vec<i64> = args.iter().map(|x| v::to_int(x).unwrap_or(0)).collect();
            Val::Str(format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", n.first().unwrap_or(&1), n.get(1).unwrap_or(&1), n.get(2).unwrap_or(&1), n.get(3).unwrap_or(&0), n.get(4).unwrap_or(&0), n.get(5).unwrap_or(&0)))
        } else if ty == "version" || ty == "uri" || ty == "guid" {
            Val::Str(to_str(&a0))
        } else {
            let at = self.loc();
            self.event(crate::core::Event::Skipped { at, what: format!("[{t}] object not created (the simulator does not create .NET objects it does not know)") });
            Val::Null
        })
    }
}

/// An expression shortened for an event (`$item`, `$x.Name`).
fn short_expr(e: &Expr) -> String {
    match e {
        Expr::Var(r) => format!("${}{}", if r.scope.is_empty() { String::new() } else { format!("{}:", r.scope) }, r.name),
        Expr::Member { target, name, .. } => match name.as_ref() {
            Expr::Const(n) => format!("{}.{}", short_expr(target), to_str(n)),
            _ => format!("{}.…", short_expr(target)),
        },
        Expr::Index(t, _) => format!("{}[…]", short_expr(t)),
        _ => "(…)".into(),
    }
}

/// The last part of a path.
pub(super) fn leaf(p: &str) -> &str {
    let t = p.trim_end_matches(['/', '\\']);
    t.rsplit(['/', '\\']).next().unwrap_or(t)
}

/// The folder of a path (`""` when it has none).
pub(super) fn parent(p: &str) -> String {
    let t = p.trim_end_matches(['/', '\\']);
    match t.rfind(['/', '\\']) {
        Some(0) => t[..1].to_string(),
        Some(k) => {
            let par = &t[..k];
            if par.len() == 2 && par.as_bytes()[1] == b':' { format!("{par}{}", &t[k..k + 1]) } else { par.to_string() }
        }
        None => String::new(),
    }
}

/// `.txt` (or `""`).
pub(super) fn extension(leaf: &str) -> String {
    match leaf.rfind('.') {
        Some(k) if k > 0 => leaf[k..].to_string(),
        _ => String::new(),
    }
}
