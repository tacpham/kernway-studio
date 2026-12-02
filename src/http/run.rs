//! Execute one request of a `.http` file: substitute variables, send it with
//! kernway framework's HTTP client, then evaluate `@assert` checks and
//! `@capture` values against the response.
//!
//! The client is async (kernway's `rt-core` runtime, no tokio). The editor
//! calls [`execute`] from a background thread; it drives the request with a
//! per-thread executor ([`block_on`]).

use super::{Request, Vars};
use crate::dap::expr::{self, Env, Val};
use anyhow::{anyhow, bail};
use kernway_http_client::{HttpClient, Method, Request as WireRequest, Url};
use serde_json::{Value as J, json};
use std::path::Path;
use std::time::{Duration, Instant};

/// A request after variable substitution: exactly what goes on the wire.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub timeout: Option<Duration>,
    /// `{{names}}` that could not be resolved (sent as written).
    pub unresolved: Vec<String>,
}

/// Request + response + check results, as shown in the HTTP tool window and
/// returned to agents.
#[derive(Clone, Debug, Default)]
pub struct Exchange {
    pub title: String,
    pub request: Prepared,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Response body size in bytes.
    pub size: usize,
    pub time_ms: u64,
    /// Transport error (connection refused, timeout, TLS…): no response.
    pub error: Option<String>,
    /// `(expression, passed or error message)`.
    pub checks: Vec<(String, Result<bool, String>)>,
    pub captured: Vec<(String, String)>,
    /// `client.log(…)` lines of the response handler.
    pub logs: Vec<String>,
}

impl Exchange {
    pub fn passed(&self) -> bool {
        self.error.is_none() && self.checks.iter().all(|(_, r)| matches!(r, Ok(true)))
    }

    /// JSON for automation (body truncated).
    pub fn to_json(&self) -> J {
        json!({
            "request": { "method": self.request.method, "url": self.request.url, "headers": self.request.headers,
                         "body": self.request.body.chars().take(4000).collect::<String>(), "unresolved": self.request.unresolved },
            "status": self.status,
            "time_ms": self.time_ms,
            "size": self.size,
            "headers": self.headers,
            "body": self.body.chars().take(20_000).collect::<String>(),
            "error": self.error,
            "checks": self.checks.iter().map(|(e, r)| json!({ "check": e, "passed": r.as_ref().ok() == Some(&true),
                                                               "error": r.as_ref().err() })).collect::<Vec<_>>(),
            "captured": self.captured.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect::<Vec<_>>(),
            "logs": self.logs,
            "passed": self.passed(),
        })
    }
}

/// Substitute variables and read `< file` bodies.
pub fn prepare(req: &Request, vars: &Vars, base_dir: &Path) -> Prepared {
    let mut unresolved = vars.unresolved(&req.url);
    let mut headers = vec![];
    for (k, v) in &req.headers {
        unresolved.extend(vars.unresolved(v));
        headers.push((k.clone(), vars.substitute(v)));
    }
    let raw_body = match &req.body_file {
        Some(f) => std::fs::read_to_string(base_dir.join(vars.substitute(f))).unwrap_or_else(|e| format!("<cannot read {f}: {e}>")),
        None => req.body.clone(),
    };
    unresolved.extend(vars.unresolved(&raw_body));
    unresolved.sort();
    unresolved.dedup();
    Prepared {
        method: req.method.clone(),
        url: vars.substitute(&req.url),
        headers,
        body: vars.substitute(&raw_body),
        timeout: req.timeout_ms.map(Duration::from_millis),
        unresolved,
    }
}

/// Methods kernway can send — the client's `Method` enum. The form's dropdown
/// and MCP use this list.
pub const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// The wire method, or an error for methods the client does not send.
fn method(m: &str) -> anyhow::Result<Method> {
    Ok(match m {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "PUT" => Method::Put,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        "OPTIONS" => Method::Options,
        other => bail!("{other} is not supported (supported: {})", METHODS.join(", ")),
    })
}

/// Build the client request.
pub fn wire(p: &Prepared) -> anyhow::Result<WireRequest> {
    let url = Url::parse(&p.url).map_err(|e| anyhow!("bad URL {}: {e}", p.url))?;
    let mut r = WireRequest::new(method(&p.method)?, url);
    for (k, v) in &p.headers {
        r = r.header(k.clone(), v.clone());
    }
    if !p.body.is_empty() {
        r.body = p.body.clone().into_bytes();
    }
    Ok(r)
}

/// The shared client (connection pool reused between requests).
pub fn client() -> HttpClient {
    static C: std::sync::OnceLock<HttpClient> = std::sync::OnceLock::new();
    C.get_or_init(HttpClient::new).clone()
}

/// Run a future on this thread's kernway executor.
pub fn block_on<F: std::future::Future>(f: F) -> anyhow::Result<F::Output> {
    thread_local! {
        static EXEC: std::cell::RefCell<Option<rt_core::Executor>> = const { std::cell::RefCell::new(None) };
    }
    EXEC.with(|e| {
        let mut slot = e.borrow_mut();
        if slot.is_none() {
            *slot = Some(rt_core::Executor::new()?);
        }
        Ok(slot.as_ref().unwrap().block_on(f)?)
    })
}

/// Send the request, check and capture. Captured values are also stored in `vars`.
pub fn execute(req: &Request, vars: &mut Vars, base_dir: &Path) -> Exchange {
    let p = prepare(req, vars, base_dir);
    let mut ex = Exchange { title: req.title(), request: p.clone(), ..Default::default() };
    let client = match p.timeout {
        Some(t) => client().timeout(t),
        None => client(),
    };
    let wire = match wire(&p) {
        Ok(w) => w,
        Err(e) => {
            ex.error = Some(e.to_string());
            return ex;
        }
    };
    let t0 = Instant::now();
    let res = block_on(client.send(wire));
    ex.time_ms = t0.elapsed().as_millis() as u64;
    match res {
        Ok(Ok(resp)) => {
            ex.status = resp.status;
            ex.headers = resp.headers().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            ex.size = resp.body.len();
            ex.body = resp.text();
        }
        Ok(Err(e)) => ex.error = Some(e.to_string()),
        Err(e) => ex.error = Some(format!("runtime: {e}")),
    }
    if ex.error.is_none() {
        let (mut checks, mut captured) = check(&with_vars_in_checks(req, vars), &ex);
        // IntelliJ's response handler (`> {% client.test(…) %}`): its tests are
        // checks, its `client.global.set` values are captures.
        if let Some(script) = &req.handler {
            let o = super::handler::run(script, ex.status, &ex.headers, &ex.body);
            checks.extend(o.tests);
            captured.extend(o.globals);
            ex.logs = o.logs;
        }
        for (k, v) in &captured {
            vars.captured.insert(k.clone(), v.clone());
        }
        ex.checks = checks;
        ex.captured = captured;
    }
    ex
}

/// `{{variables}}` inside `@assert` / `@capture` expressions, substituted
/// (`json.id == {{orderId}}`).
pub fn with_vars_in_checks(req: &Request, vars: &Vars) -> Request {
    let mut r = req.clone();
    r.asserts = r.asserts.iter().map(|a| vars.substitute(a)).collect();
    r.captures = r.captures.iter().map(|(k, e)| (k.clone(), vars.substitute(e))).collect();
    r
}

/// Evaluate a request's `@assert`s and `@capture`s against a response.
/// Check results `(expression, passed or error)` and captured `(name, value)`.
pub type Checked = (Vec<(String, Result<bool, String>)>, Vec<(String, String)>);

pub fn check(req: &Request, ex: &Exchange) -> Checked {
    let mut env = ResponseEnv::new(ex);
    let mut checks: Vec<(String, Result<bool, String>)> =
        req.asserts.iter().map(|a| (a.clone(), expr::eval_condition(a, &mut env).map_err(|e| e.to_string()))).collect();
    let mut captured = vec![];
    for (name, e) in &req.captures {
        match expr::parse(e).and_then(|x| expr::eval(&x, &mut env)) {
            Ok(v) => captured.push((name.clone(), env.plain(&v))),
            Err(err) => checks.push((format!("@capture {name} = {e}"), Err(err.to_string()))),
        }
    }
    (checks, captured)
}

// ------------------------------------------------------------------ checks

const JSON: u8 = 1;
const HEADERS: u8 = 2;

/// The response as an expression environment: `status`, `time`, `size`,
/// `body`, `json…`, `headers.get(name)`.
pub struct ResponseEnv<'a> {
    ex: &'a Exchange,
    /// JSON values handed out as `Val::Obj { id }`.
    arena: Vec<J>,
}

impl<'a> ResponseEnv<'a> {
    pub fn new(ex: &'a Exchange) -> Self {
        Self { ex, arena: vec![] }
    }

    fn json_val(&mut self, v: &J) -> Val {
        match v {
            J::Null => Val::Null,
            J::Bool(b) => Val::Bool(*b),
            J::Number(n) => n.as_i64().map(Val::Int).unwrap_or_else(|| Val::Float(n.as_f64().unwrap_or(0.0))),
            J::String(s) => Val::Str(s.clone()),
            other => {
                self.arena.push(other.clone());
                Val::Obj { id: self.arena.len() as u64 - 1, tag: JSON }
            }
        }
    }

    fn json_of(&self, v: &Val) -> Option<&J> {
        match v {
            Val::Obj { id, tag: JSON } => self.arena.get(*id as usize),
            _ => None,
        }
    }

    /// A value as plain text (strings without quotes) for captures.
    pub fn plain(&mut self, v: &Val) -> String {
        match v {
            Val::Str(s) => s.clone(),
            Val::Int(i) => i.to_string(),
            Val::Float(f) => f.to_string(),
            Val::Bool(b) => b.to_string(),
            Val::Char(c) => c.to_string(),
            Val::Null => "null".into(),
            other => self.to_display(other),
        }
    }
}

impl Env for ResponseEnv<'_> {
    fn var(&mut self, name: &str) -> anyhow::Result<Val> {
        Ok(match name {
            "status" => Val::Int(self.ex.status as i64),
            "time" => Val::Int(self.ex.time_ms as i64),
            "size" => Val::Int(self.ex.size as i64),
            "body" => Val::Str(self.ex.body.clone()),
            "json" => {
                let v: J = serde_json::from_str(&self.ex.body).map_err(|e| anyhow!("the body is not JSON: {e}"))?;
                self.json_val(&v)
            }
            "headers" => Val::Obj { id: 0, tag: HEADERS },
            other => bail!("unknown name `{other}` (use status, time, size, body, json, headers)"),
        })
    }
    fn field(&mut self, obj: &Val, name: &str) -> anyhow::Result<Val> {
        if let Val::Obj { tag: HEADERS, .. } = obj {
            return self.call(obj, "get", &[Val::Str(name.to_string())]);
        }
        let v = self.json_of(obj).ok_or_else(|| anyhow!("`.{name}` on a value without fields"))?;
        let child = match v {
            J::Object(m) => m.get(name).cloned().unwrap_or(J::Null),
            J::Array(a) if name == "length" || name == "size" => json!(a.len()),
            _ => bail!("`.{name}`: not an object"),
        };
        Ok(self.json_val(&child))
    }
    fn index(&mut self, obj: &Val, i: i64) -> anyhow::Result<Val> {
        let v = self.json_of(obj).ok_or_else(|| anyhow!("[{i}] on a value that is not a list"))?;
        let child = match v {
            J::Array(a) => a.get(usize::try_from(i).unwrap_or(usize::MAX)).cloned().unwrap_or(J::Null),
            _ => bail!("[{i}]: not a list"),
        };
        Ok(self.json_val(&child))
    }
    fn call(&mut self, obj: &Val, method: &str, args: &[Val]) -> anyhow::Result<Val> {
        match (obj, method) {
            (Val::Obj { tag: HEADERS, .. }, "get" | "header") => {
                let Some(Val::Str(n)) = args.first() else { bail!("headers.get(\"Name\")") };
                Ok(self.ex.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| Val::Str(v.clone())).unwrap_or(Val::Null))
            }
            (Val::Obj { tag: JSON, .. }, "size" | "length") => {
                let n = match self.json_of(obj) {
                    Some(J::Array(a)) => a.len(),
                    Some(J::Object(m)) => m.len(),
                    _ => 0,
                };
                Ok(Val::Int(n as i64))
            }
            _ => bail!("unknown method {method}()"),
        }
    }
    fn to_display(&mut self, v: &Val) -> String {
        match v {
            Val::Obj { tag: HEADERS, .. } => format!("{:?}", self.ex.headers),
            Val::Str(s) => s.clone(),
            other => match self.json_of(other) {
                Some(j) => j.to_string(),
                None => format!("{other:?}"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    /// One-shot loopback HTTP server answering with `body` as JSON.
    fn serve(body: &'static str) -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let _ = write!(s, "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nX-Trace: abc\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        port
    }

    #[test]
    fn request_checks_and_captures() {
        let port = serve(r#"{"id": 1004, "total": 129.5, "lines": [{"sku": "KB-01"}]}"#);
        let file = super::super::parse(
            "@host = http://127.0.0.1:PORT\n### create\n# @assert status == 201\n# @assert json.lines[0].sku == \"KB-01\"\n# @assert headers.get(\"x-trace\") == \"abc\"\n# @assert json.total > 1000\n# @capture orderId = json.id\nPOST {{host}}/orders\nContent-Type: application/json\n\n{\"customerId\": 7}\n"
                .replace("PORT", &port.to_string())
                .as_str(),
            Path::new("t.http"),
        );
        let mut vars = Vars { file: file.vars.clone(), ..Default::default() };
        let ex = execute(&file.requests[0], &mut vars, Path::new("."));
        assert_eq!(ex.error, None);
        assert_eq!(ex.status, 201);
        assert_eq!(ex.checks.iter().map(|(_, r)| r.clone().unwrap_or(false)).collect::<Vec<_>>(), [true, true, true, false], "{:?}", ex.checks);
        assert!(!ex.passed());
        assert_eq!(vars.captured["orderId"], "1004");
        assert_eq!(ex.to_json()["captured"][0]["value"], "1004");
        // Captured values are usable in later checks.
        let next = super::super::parse("# @assert json.id == {{orderId}}\nGET http://127.0.0.1:1/x\n", Path::new("t.http"));
        assert_eq!(with_vars_in_checks(&next.requests[0], &vars).asserts, ["json.id == 1004"]);
    }

    /// IntelliJ's response handler under a request: its tests are checks, its
    /// globals are captures for `{{name}}`, also from a `> file.js`.
    #[test]
    fn response_handlers_run_after_the_response() {
        let port = serve(r#"{"id": 1004, "total": 129.5}"#);
        let text = "### create\nPOST http://127.0.0.1:PORT/orders\nContent-Type: application/json\n\n{\"customerId\": 7}\n\n> {%\n  client.test(\"created\", () => client.assert(response.status === 201, \"status \" + response.status));\n  client.test(\"big order\", () => client.assert(response.body.total > 1000, \"total \" + response.body.total));\n  client.global.set(\"orderId\", response.body.id);\n  client.log(\"id\", response.body.id);\n%}\n"
            .replace("PORT", &port.to_string());
        let file = super::super::parse(&text, Path::new("t.http"));
        assert_eq!(file.requests[0].body, "{\"customerId\": 7}", "the handler is not the body");
        let mut vars = Vars::default();
        let ex = execute(&file.requests[0], &mut vars, Path::new("."));
        assert_eq!(ex.checks, vec![("created".to_string(), Ok(true)), ("big order".to_string(), Err("total 129.5".to_string()))]);
        assert_eq!(vars.captured["orderId"], "1004");
        assert_eq!(ex.logs, ["id 1004"]);
        // One line, and a handler file next to the .http file.
        let dir = std::env::temp_dir().join(format!("kw-handler-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("check.js"), "client.test('from a file', () => client.assert(response.status === 201));").unwrap();
        let port = serve(r#"{"id": 1}"#);
        let text = format!("GET http://127.0.0.1:{port}/x\n\n> {{% client.test('inline', () => client.assert(response.body.id === 1)); %}}\n> ./check.js\n");
        let file = super::super::parse(&text, &dir.join("t.http"));
        let ex = execute(&file.requests[0], &mut Vars::default(), &dir);
        assert_eq!(ex.checks, vec![("inline".to_string(), Ok(true)), ("from a file".to_string(), Ok(true))]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn connection_refused_is_an_error_not_a_panic() {
        let file = super::super::parse("GET http://127.0.0.1:1/x\n", Path::new("t.http"));
        let ex = execute(&file.requests[0], &mut Vars::default(), Path::new("."));
        assert!(ex.error.is_some());
        assert!(!ex.passed());
    }
}
