//! Java implementation of the generic [`Env`]: resolves names, fields,
//! array elements and method calls against a suspended JVM frame via JDWP.
//! Used for breakpoint conditions, logpoints and the `evaluate` request.

use super::client::Client;
use super::protocol::{tag, tag_for_signature, *};
use crate::dap::expr::{Env, Val};
use anyhow::{Result, anyhow, bail};

const BOXED: &[&str] = &[
    "Ljava/lang/Integer;", "Ljava/lang/Long;", "Ljava/lang/Short;", "Ljava/lang/Byte;", "Ljava/lang/Double;",
    "Ljava/lang/Float;", "Ljava/lang/Boolean;", "Ljava/lang/Character;",
];

pub struct JavaEnv<'a> {
    pub c: &'a Client,
    pub thread: ThreadId,
    pub frame: FrameId,
    /// Depth of `frame` in the thread's stack (to re-resolve it, see `call`).
    pub depth: i32,
    pub loc: Location,
    /// A method was invoked: frame ids of this thread obtained before are stale.
    pub invoked: bool,
}

impl<'a> JavaEnv<'a> {
    pub fn new(c: &'a Client, thread: ThreadId, frame: FrameId, depth: i32, loc: Location) -> Self {
        Self { c, thread, frame, depth, loc, invoked: false }
    }
}

impl JavaEnv<'_> {
    fn to_val(&self, v: Value) -> Result<Val> {
        Ok(match v {
            Value::Void => Val::Null,
            Value::Boolean(b) => Val::Bool(b),
            Value::Byte(x) => Val::Int(x as i64),
            Value::Short(x) => Val::Int(x as i64),
            Value::Int(x) => Val::Int(x as i64),
            Value::Long(x) => Val::Int(x),
            Value::Char(x) => Val::Char(char::from_u32(x as u32).unwrap_or('?')),
            Value::Float(x) => Val::Float(x as f64),
            Value::Double(x) => Val::Float(x),
            Value::Object(_, 0) => Val::Null,
            Value::Object(t, id) if t == tag::STRING => Val::Str(self.c.string_value(id)?),
            Value::Object(t, id) => {
                // Unbox Integer/Long/… so `count > 5` works on wrapper types.
                if t == tag::OBJECT
                    && let Ok((_, rt)) = self.c.object_type(id)
                    && let Ok(sig) = self.c.signature(rt)
                    && BOXED.contains(&sig.as_str())
                    && let Some(f) = self.c.fields(rt)?.into_iter().find(|f| f.name == "value")
                    && let Some(inner) = self.c.object_values(id, &[f.id])?.pop()
                {
                    return self.to_val(inner);
                }
                Val::Obj { id, tag: t }
            }
        })
    }

    fn this(&self) -> Option<ObjectId> {
        match self.c.frame_this(self.thread, self.frame) {
            Ok(Value::Object(_, id)) if id != 0 => Some(id),
            _ => None,
        }
    }

    /// Field `name` on an instance (or a static when `obj` is None), searching superclasses.
    fn lookup_field(&self, start: RefTypeId, obj: Option<ObjectId>, name: &str) -> Result<Option<Val>> {
        let mut cur = start;
        for _ in 0..16 {
            if cur == 0 {
                break;
            }
            if let Some(f) = self.c.fields(cur)?.into_iter().find(|f| f.name == name) {
                let is_static = f.modifiers & 0x0008 != 0;
                let v = match (is_static, obj) {
                    (true, _) => self.c.static_values(cur, &[f.id])?.pop(),
                    (false, Some(o)) => self.c.object_values(o, &[f.id])?.pop(),
                    (false, None) => None,
                };
                if let Some(v) = v {
                    return Ok(Some(self.to_val(v)?));
                }
            }
            cur = self.c.superclass(cur).unwrap_or(0);
        }
        Ok(None)
    }

    fn obj_id(v: &Val) -> Result<ObjectId> {
        match v {
            Val::Obj { id, .. } => Ok(*id),
            Val::Null => bail!("NullPointerException"),
            other => bail!("{other:?} is not an object"),
        }
    }

    /// Convert an argument to the JDWP value a parameter of type `sig` expects.
    fn to_jdwp(&self, v: &Val, sig: &str) -> Result<Value> {
        Ok(match (v, sig.as_bytes().first().copied().unwrap_or(b'L')) {
            (Val::Int(i), b'I') => Value::Int(*i as i32),
            (Val::Int(i), b'J') => Value::Long(*i),
            (Val::Int(i), b'S') => Value::Short(*i as i16),
            (Val::Int(i), b'B') => Value::Byte(*i as i8),
            (Val::Int(i), b'D') => Value::Double(*i as f64),
            (Val::Int(i), b'F') => Value::Float(*i as f32),
            (Val::Float(f), b'D') => Value::Double(*f),
            (Val::Float(f), b'F') => Value::Float(*f as f32),
            (Val::Bool(b), b'Z') => Value::Boolean(*b),
            (Val::Char(c), b'C') => Value::Char(*c as u16),
            (Val::Null, b'L' | b'[') => Value::Object(tag::OBJECT, 0),
            (Val::Str(s), b'L') => Value::Object(tag::STRING, self.c.create_string(s)?),
            (Val::Obj { id, tag }, b'L' | b'[') => Value::Object(*tag, *id),
            (v, _) => bail!("cannot pass {v:?} as {sig} (boxing primitives is not supported)"),
        })
    }
}

/// Parameter type signatures of a method descriptor: `(ILjava/lang/String;)V` → ["I", "Ljava/lang/String;"].
pub fn param_sigs(desc: &str) -> Vec<String> {
    let inner = desc.strip_prefix('(').and_then(|d| d.split(')').next()).unwrap_or("");
    let b = inner.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let st = i;
        while b[i] == b'[' {
            i += 1;
        }
        if b[i] == b'L' {
            while b[i] != b';' {
                i += 1;
            }
        }
        i += 1;
        out.push(inner[st..i].to_string());
    }
    out
}

impl Env for JavaEnv<'_> {
    fn var(&mut self, name: &str) -> Result<Val> {
        if name == "this" {
            return Ok(self.this().map(|id| Val::Obj { id, tag: tag::OBJECT }).unwrap_or(Val::Null));
        }
        // 1. locals visible at the current code index
        if let Ok(table) = self.c.variable_table(self.loc.class_id, self.loc.method_id)
            && let Some(v) = table.iter().find(|v| {
                v.name == name && v.code_index <= self.loc.index && self.loc.index < v.code_index + v.length as u64
            })
        {
            let val = self.c.frame_values(self.thread, self.frame, &[(v.slot, tag_for_signature(&v.signature))])?;
            return self.to_val(val.into_iter().next().ok_or_else(|| anyhow!("no value"))?);
        }
        // 1b. `arg0`, `arg1`… — parameters by position, for libraries compiled
        //     without local variable tables (JDBC drivers, servlet APIs…).
        if let Some(n) = name.strip_prefix("arg").and_then(|d| d.parse::<usize>().ok())
            && let Some(m) = self.c.methods(self.loc.class_id)?.into_iter().find(|m| m.id == self.loc.method_id)
        {
            let params = param_sigs(&m.signature);
            let sig = params.get(n).ok_or_else(|| anyhow!("the method has {} parameter(s)", params.len()))?;
            let first = if m.modifiers & 0x0008 != 0 { 0 } else { 1 }; // `this` takes slot 0
            let slot = first + params[..n].iter().map(|p| if p == "J" || p == "D" { 2 } else { 1 }).sum::<i32>();
            let v = self.c.frame_values(self.thread, self.frame, &[(slot, tag_for_signature(sig))])?;
            return self.to_val(v.into_iter().next().ok_or_else(|| anyhow!("no value"))?);
        }
        // 2. fields of `this` (incl. inherited), 3. statics of the current class
        let this = self.this();
        let start = match this {
            Some(o) => self.c.object_type(o)?.1,
            None => self.loc.class_id,
        };
        if let Some(v) = self.lookup_field(start, this, name)? {
            return Ok(v);
        }
        if start != self.loc.class_id
            && let Some(v) = self.lookup_field(self.loc.class_id, None, name)?
        {
            return Ok(v);
        }
        bail!("cannot find local variable or field `{name}`")
    }

    fn field(&mut self, obj: &Val, name: &str) -> Result<Val> {
        let id = Self::obj_id(obj)?;
        let (type_tag, rt) = self.c.object_type(id)?;
        if type_tag == 3 && name == "length" {
            return Ok(Val::Int(self.c.array_length(id)? as i64));
        }
        self.lookup_field(rt, Some(id), name)?.ok_or_else(|| anyhow!("no field `{name}`"))
    }

    fn index(&mut self, obj: &Val, i: i64) -> Result<Val> {
        let id = Self::obj_id(obj)?;
        let len = self.c.array_length(id).map_err(|_| anyhow!("[] needs an array"))? as i64;
        if i < 0 || i >= len {
            bail!("ArrayIndexOutOfBoundsException: {i} (length {len})");
        }
        let v = self.c.array_values(id, i as i32, 1)?.pop().ok_or_else(|| anyhow!("no element"))?;
        self.to_val(v)
    }

    fn call(&mut self, obj: &Val, method: &str, args: &[Val]) -> Result<Val> {
        let id = Self::obj_id(obj)?;
        let (_, rt) = self.c.object_type(id)?;
        let mut cur = rt;
        for _ in 0..16 {
            if cur == 0 {
                break;
            }
            let found = self.c.methods(cur)?.into_iter().find(|m| {
                m.name == method && m.modifiers & 0x0408 == 0 /* not static/abstract */ && param_sigs(&m.signature).len() == args.len()
            });
            if let Some(m) = found {
                let params = param_sigs(&m.signature);
                let jargs = args.iter().zip(&params).map(|(a, s)| self.to_jdwp(a, s)).collect::<Result<Vec<_>>>()?;
                let r = self.c.invoke_method(id, self.thread, cur, m.id, &jargs);
                // InvokeMethod resumes the thread for the call → JDWP invalidates its frame ids.
                self.invoked = true;
                if let Ok(Some((f, _))) = self.c.frames(self.thread, self.depth, 1).map(|v| v.into_iter().next()) {
                    self.frame = f;
                }
                let (v, exc) = r?;
                if exc != 0 {
                    let name = self.c.object_type(exc).and_then(|(_, t)| self.c.signature(t)).unwrap_or_default();
                    bail!("{method}() threw {}", super::adapter::java_type_name(&name));
                }
                return self.to_val(v);
            }
            cur = self.c.superclass(cur).unwrap_or(0);
        }
        bail!("no method `{method}` with {} argument(s)", args.len())
    }

    fn to_display(&mut self, v: &Val) -> String {
        match v {
            Val::Obj { id, .. } => {
                if let Ok(len) = self.c.array_length(*id)
                    && self.c.object_type(*id).is_ok_and(|(t, _)| t == 3)
                {
                    return format!("array[{len}]");
                }
                match self.call(v, "toString", &[]) {
                    Ok(Val::Str(s)) => s,
                    Ok(other) => format!("{other:?}"),
                    Err(e) => format!("<{e}>"),
                }
            }
            other => crate::dap::expr::display(other, self),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn descriptors() {
        assert_eq!(super::param_sigs("()V"), Vec::<String>::new());
        assert_eq!(super::param_sigs("(I[JLjava/lang/String;[[Lx/Y;Z)V"), ["I", "[J", "Ljava/lang/String;", "[[Lx/Y;", "Z"]);
    }
}
