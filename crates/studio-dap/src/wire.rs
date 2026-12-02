//! DAP base protocol: `Content-Length` framed JSON messages.
//!
//! Spec: <https://microsoft.github.io/debug-adapter-protocol/specification>
//!
//! Every DAP message, in either direction, is an HTTP-like header block
//! followed by a JSON body:
//!
//! ```text
//! Content-Length: 73\r\n
//! \r\n
//! {"seq":1,"type":"request","command":"initialize","arguments":{...}}
//! ```
//!
//! The length is in **bytes** of the UTF-8 body, so the reader must read
//! exactly that many bytes rather than scanning for a delimiter (JSON may
//! contain anything). This module is the only place that knows the framing;
//! it is shared by the client (`session.rs`, via `transport.rs`) and by the
//! server side (`server.rs`, e.g. `kernway --jdwp-dap`). The remaining helpers
//! build the three message shapes — request, response, event — so the `seq` /
//! `request_seq` bookkeeping is written once.

// ---- Framing ----

use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

/// Read one message. `Ok(None)` on clean EOF.
pub fn read_message(r: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut len: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let l = line.trim_end();
        if l.is_empty() {
            if len.is_some() {
                break;
            }
            continue; // tolerate stray blank lines
        }
        if let Some((k, v)) = l.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse().ok();
        }
    }
    let n = len.unwrap_or(0);
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map(Some).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Write one framed message and flush (adapters wait for complete messages).
pub fn write_message(w: &mut impl Write, v: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(v)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

// ---- Message constructors ----

/// A client → adapter request.
pub fn request(seq: i64, command: &str, arguments: Value) -> Value {
    json!({ "seq": seq, "type": "request", "command": command, "arguments": arguments })
}

/// A successful response to `req` (echoes its `seq` and `command`).
pub fn response_ok(seq: i64, req: &Value, body: Value) -> Value {
    json!({
        "seq": seq, "type": "response", "request_seq": req["seq"], "command": req["command"],
        "success": true, "body": body
    })
}

/// A failed response to `req`. The message is put both in `message` and in a
/// `body.error` object with `showUser`, since clients differ in which they display.
pub fn response_err(seq: i64, req: &Value, message: &str) -> Value {
    json!({
        "seq": seq, "type": "response", "request_seq": req["seq"], "command": req["command"],
        "success": false, "message": message,
        "body": { "error": { "id": 1, "format": message, "showUser": true } }
    })
}

/// An adapter → client event (`stopped`, `output`, `breakpoint`, …).
pub fn event(seq: i64, name: &str, body: Value) -> Value {
    json!({ "seq": seq, "type": "event", "event": name, "body": body })
}

/// Human-readable error text from a failed response.
pub fn error_text(resp: &Value) -> String {
    resp["body"]["error"]["format"]
        .as_str()
        .or_else(|| resp["message"].as_str())
        .unwrap_or("request failed")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framing_roundtrip() {
        let mut buf = Vec::new();
        let a = request(1, "initialize", json!({"adapterID": "x", "é": "ü"}));
        let b = event(2, "stopped", json!({"threadId": 7}));
        write_message(&mut buf, &a).unwrap();
        write_message(&mut buf, &b).unwrap();
        let mut r = io::BufReader::new(&buf[..]);
        assert_eq!(read_message(&mut r).unwrap().unwrap(), a);
        assert_eq!(read_message(&mut r).unwrap().unwrap(), b);
        assert!(read_message(&mut r).unwrap().is_none());
    }
}
