//! Low-level JDWP wire format: packet framing, typed reader/writer, value tags.
//!
//! Spec: <https://docs.oracle.com/en/java/javase/21/docs/specs/jdwp/jdwp-protocol.html>
//!
//! ## The protocol in one page
//! JDWP (Java Debug Wire Protocol) is what a JVM started with
//! `-agentlib:jdwp=…` speaks on its debug socket. After a 14-byte ASCII
//! handshake ([`HANDSHAKE`], echoed back by the VM) both sides exchange binary
//! packets, all integers **big-endian**:
//!
//! ```text
//! command: length:u32  id:u32  flags:u8(0)     command_set:u8  command:u8  data…
//! reply:   length:u32  id:u32  flags:u8(0x80)  error_code:u16              data…
//! ```
//!
//! `length` includes the 11-byte header; `id` pairs a reply with its command.
//! The VM also sends unsolicited *command* packets (set 64, Event.Composite)
//! for breakpoints, steps, class loads… Framing itself lives in
//! `client.rs`; this module provides the typed payload encoding.
//!
//! ## Variable-size IDs
//! Object, class, method, field and frame IDs do not have a fixed width: each
//! VM reports its sizes via `VirtualMachine.IDSizes` (usually 8 bytes on a
//! 64-bit HotSpot, but 4 is legal). That is why [`Writer`] and [`Reader`]
//! carry an [`IdSizes`] and every ID goes through a sized read/write. IDs are
//! kept as `u64` in Rust regardless of their wire width.
//!
//! ## Values
//! Values on the wire are usually *tagged*: one tag byte (the JNI signature
//! letter, see [`tag`]) followed by the payload, whose size depends on the tag.
//! Reference types all carry an object ID; [`Value`] mirrors that shape.

use anyhow::{bail, Result};

// ---- Constants and IDs ----

/// Sent by the debugger and echoed by the VM before any packet.
pub const HANDSHAKE: &[u8] = b"JDWP-Handshake";
/// Header flag marking a reply packet.
pub const FLAG_REPLY: u8 = 0x80;

/// Sizes of the variable-width IDs, negotiated with VirtualMachine.IDSizes.
#[derive(Clone, Copy, Debug)]
pub struct IdSizes {
    pub field: usize,
    pub method: usize,
    pub object: usize,
    pub reference_type: usize,
    pub frame: usize,
}

impl Default for IdSizes {
    fn default() -> Self {
        Self { field: 8, method: 8, object: 8, reference_type: 8, frame: 8 }
    }
}

pub type ObjectId = u64;
pub type RefTypeId = u64;
pub type MethodId = u64;
pub type FieldId = u64;
pub type FrameId = u64;
pub type ThreadId = u64;

/// An executable position: class + method + bytecode index (`index`).
/// This is what JDWP uses instead of file:line; line tables map between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    pub type_tag: u8,
    pub class_id: RefTypeId,
    pub method_id: MethodId,
    pub index: u64,
}

// ---- Values and tags ----

/// A Java value as JDWP transfers it.
#[derive(Clone, Debug)]
pub enum Value {
    Void,
    Boolean(bool),
    Byte(i8),
    Char(u16),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    /// Any reference value: (tag, id). id == 0 means null.
    Object(u8, ObjectId),
}

/// Value tag bytes (JNI signature letters plus JDWP's special object tags).
pub mod tag {
    pub const ARRAY: u8 = b'[';
    pub const BYTE: u8 = b'B';
    pub const CHAR: u8 = b'C';
    pub const OBJECT: u8 = b'L';
    pub const FLOAT: u8 = b'F';
    pub const DOUBLE: u8 = b'D';
    pub const INT: u8 = b'I';
    pub const LONG: u8 = b'J';
    pub const SHORT: u8 = b'S';
    pub const VOID: u8 = b'V';
    pub const BOOLEAN: u8 = b'Z';
    pub const STRING: u8 = b's';
    pub const THREAD: u8 = b't';
    pub const THREAD_GROUP: u8 = b'g';
    pub const CLASS_LOADER: u8 = b'l';
    pub const CLASS_OBJECT: u8 = b'c';
}

/// Whether a tag denotes a reference (its payload is an object ID).
pub fn is_object_tag(t: u8) -> bool {
    matches!(t, b'[' | b'L' | b's' | b't' | b'g' | b'l' | b'c')
}

/// Tag byte for a JNI type signature ("I", "Ljava/lang/String;", "[I", ...).
pub fn tag_for_signature(sig: &str) -> u8 {
    match sig.as_bytes().first() {
        Some(b'L') if sig == "Ljava/lang/String;" => tag::STRING,
        Some(&c) => c,
        None => tag::OBJECT,
    }
}

// ---- Event / suspend / step constants ----

/// `EventKind` constants used in EventRequest.Set and composite events.
pub mod event_kind {
    pub const SINGLE_STEP: u8 = 1;
    pub const BREAKPOINT: u8 = 2;
    pub const EXCEPTION: u8 = 4;
    pub const THREAD_START: u8 = 6;
    pub const THREAD_DEATH: u8 = 7;
    pub const CLASS_PREPARE: u8 = 8;
    pub const CLASS_UNLOAD: u8 = 9;
    pub const METHOD_ENTRY: u8 = 40;
    pub const VM_START: u8 = 90;
    pub const VM_DEATH: u8 = 99;
}

/// `SuspendPolicy`: what the VM suspends when an event fires.
pub mod suspend {
    pub const NONE: u8 = 0;
    pub const EVENT_THREAD: u8 = 1;
    pub const ALL: u8 = 2;
}

/// `StepSize` (`LINE`) and `StepDepth` (`INTO` / `OVER` / `OUT`) constants.
pub mod step {
    pub const LINE: i32 = 1;
    pub const INTO: i32 = 0;
    pub const OVER: i32 = 1;
    pub const OUT: i32 = 2;
}

// ---- Payload encoding ----

/// Builds the payload of a command packet.
pub struct Writer<'a> {
    pub buf: Vec<u8>,
    ids: &'a IdSizes,
}

impl<'a> Writer<'a> {
    pub fn new(ids: &'a IdSizes) -> Self {
        Self { buf: Vec::with_capacity(32), ids }
    }
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    /// Write the low `n` bytes of `v` (big-endian) — for variable-size IDs.
    fn sized(&mut self, v: u64, n: usize) -> &mut Self {
        let b = v.to_be_bytes();
        self.buf.extend_from_slice(&b[8 - n..]);
        self
    }
    pub fn object(&mut self, v: ObjectId) -> &mut Self {
        let n = self.ids.object;
        self.sized(v, n)
    }
    pub fn ref_type(&mut self, v: RefTypeId) -> &mut Self {
        let n = self.ids.reference_type;
        self.sized(v, n)
    }
    pub fn method(&mut self, v: MethodId) -> &mut Self {
        let n = self.ids.method;
        self.sized(v, n)
    }
    pub fn field(&mut self, v: FieldId) -> &mut Self {
        let n = self.ids.field;
        self.sized(v, n)
    }
    pub fn frame(&mut self, v: FrameId) -> &mut Self {
        let n = self.ids.frame;
        self.sized(v, n)
    }
    /// JDWP string: `i32` byte length + (modified) UTF-8 bytes.
    pub fn string(&mut self, s: &str) -> &mut Self {
        self.i32(s.len() as i32);
        self.buf.extend_from_slice(s.as_bytes());
        self
    }
    pub fn location(&mut self, l: &Location) -> &mut Self {
        self.u8(l.type_tag).ref_type(l.class_id).method(l.method_id).u64(l.index)
    }
    pub fn tagged_value(&mut self, v: &Value) -> &mut Self {
        match *v {
            Value::Void => self.u8(tag::VOID),
            Value::Boolean(b) => self.u8(tag::BOOLEAN).u8(b as u8),
            Value::Byte(b) => self.u8(tag::BYTE).u8(b as u8),
            Value::Char(c) => {
                self.u8(tag::CHAR);
                self.buf.extend_from_slice(&c.to_be_bytes());
                self
            }
            Value::Short(x) => {
                self.u8(tag::SHORT);
                self.buf.extend_from_slice(&x.to_be_bytes());
                self
            }
            Value::Int(x) => self.u8(tag::INT).i32(x),
            Value::Long(x) => self.u8(tag::LONG).u64(x as u64),
            Value::Float(x) => self.u8(tag::FLOAT).i32(x.to_bits() as i32),
            Value::Double(x) => self.u8(tag::DOUBLE).u64(x.to_bits()),
            Value::Object(t, id) => self.u8(t).object(id),
        }
    }
}

// ---- Payload decoding ----

/// Parses a reply/event payload. Every read is bounds-checked, so a truncated
/// or malformed packet yields an error instead of a panic.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    ids: &'a IdSizes,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], ids: &'a IdSizes) -> Self {
        Self { data, pos: 0, ids }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.pos + n > self.data.len() {
            bail!("JDWP packet truncated (need {n} bytes at {})", self.pos);
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into()?))
    }
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into()?))
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(self.i64()? as u64)
    }
    fn sized(&mut self, n: usize) -> Result<u64> {
        let s = self.take(n)?;
        Ok(s.iter().fold(0u64, |acc, &b| (acc << 8) | b as u64))
    }
    pub fn object(&mut self) -> Result<ObjectId> {
        self.sized(self.ids.object)
    }
    pub fn ref_type(&mut self) -> Result<RefTypeId> {
        self.sized(self.ids.reference_type)
    }
    pub fn method(&mut self) -> Result<MethodId> {
        self.sized(self.ids.method)
    }
    pub fn field(&mut self) -> Result<FieldId> {
        self.sized(self.ids.field)
    }
    pub fn frame(&mut self) -> Result<FrameId> {
        self.sized(self.ids.frame)
    }
    pub fn string(&mut self) -> Result<String> {
        let n = self.i32()? as usize;
        let s = self.take(n)?;
        Ok(String::from_utf8_lossy(s).into_owned())
    }
    pub fn location(&mut self) -> Result<Location> {
        Ok(Location {
            type_tag: self.u8()?,
            class_id: self.ref_type()?,
            method_id: self.method()?,
            index: self.u64()?,
        })
    }
    /// A value prefixed with its tag byte.
    pub fn tagged_value(&mut self) -> Result<Value> {
        let t = self.u8()?;
        self.untagged_value(t)
    }
    /// A value whose tag is known from context (e.g. array regions of primitives).
    pub fn untagged_value(&mut self, t: u8) -> Result<Value> {
        Ok(match t {
            tag::VOID => Value::Void,
            tag::BOOLEAN => Value::Boolean(self.bool()?),
            tag::BYTE => Value::Byte(self.u8()? as i8),
            tag::CHAR => Value::Char(self.u16()?),
            tag::SHORT => Value::Short(self.u16()? as i16),
            tag::INT => Value::Int(self.i32()?),
            tag::LONG => Value::Long(self.i64()?),
            tag::FLOAT => Value::Float(f32::from_bits(self.i32()? as u32)),
            tag::DOUBLE => Value::Double(f64::from_bits(self.u64()?)),
            t if is_object_tag(t) => Value::Object(t, self.object()?),
            other => bail!("unknown JDWP value tag {:?}", other as char),
        })
    }
    /// Bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
}

/// Human-readable names for the most common JDWP error codes.
pub fn error_name(code: u16) -> &'static str {
    match code {
        10 => "INVALID_THREAD",
        13 => "THREAD_NOT_SUSPENDED",
        20 => "INVALID_OBJECT",
        21 => "INVALID_CLASS",
        22 => "CLASS_NOT_PREPARED",
        23 => "INVALID_METHODID",
        24 => "INVALID_LOCATION",
        30 => "INVALID_FRAMEID",
        31 => "NO_MORE_FRAMES",
        32 => "OPAQUE_FRAME",
        35 => "INVALID_SLOT",
        41 => "NOT_FOUND",
        99 => "NOT_IMPLEMENTED",
        101 => "ABSENT_INFORMATION",
        102 => "INVALID_EVENT_TYPE",
        112 => "VM_DEAD",
        _ => "JDWP_ERROR",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_ids_with_small_sizes() {
        let ids = IdSizes { field: 4, method: 4, object: 4, reference_type: 4, frame: 4 };
        let mut w = Writer::new(&ids);
        w.object(0xdead_beef).string("héllo").u8(tag::INT).i32(-7);
        let mut r = Reader::new(&w.buf, &ids);
        assert_eq!(r.object().unwrap(), 0xdead_beef);
        assert_eq!(r.string().unwrap(), "héllo");
        match r.tagged_value().unwrap() {
            Value::Int(v) => assert_eq!(v, -7),
            v => panic!("{v:?}"),
        }
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn signature_tags() {
        assert_eq!(tag_for_signature("Ljava/lang/String;"), tag::STRING);
        assert_eq!(tag_for_signature("Lcom/x/Y;"), tag::OBJECT);
        assert_eq!(tag_for_signature("[I"), tag::ARRAY);
        assert_eq!(tag_for_signature("J"), tag::LONG);
    }
}
