//! HTTP client: `.http` request files, run from the editor or by agents, and
//! load tests (JMeter-style) on the same requests.
//!
//! # File format (compatible with IntelliJ's HTTP Client, plus a few directives)
//!
//! ```text
//! @host = http://localhost:28080          ← file variable
//!
//! ### Place an order                       ← request separator + name
//! # @name placeOrder                       ← name used by MCP / captures
//! # @assert status == 200                  ← checks (kernway expressions)
//! # @assert json.total > 0
//! # @capture orderId = json.id             ← save a value for later requests
//! # @load users=20 duration=30s rampup=5s  ← defaults for a load test
//! POST {{host}}/api/orders
//! Content-Type: application/json
//!
//! {"customerId": 7, "lines": [{"sku": "KB-01", "qty": 1}]}
//!
//! ### Read it back
//! GET {{host}}/api/orders/{{orderId}}
//! ```
//!
//! * A request is: optional comment/directive lines, the request line
//!   (`METHOD URL`, or just a URL = GET), header lines, a blank line, a body.
//!   `< ./file.json` as the body reads it from a file. IntelliJ response
//!   handlers (`> {% … %}` or `> ./handler.js`) run after the response
//!   ([`handler`]: `client.test`, `client.assert`, `client.global.set`).
//! * `{{name}}` is replaced from, in order: captured values, file variables,
//!   the selected **environment** (`http-client.env.json`, overridden by the
//!   git-ignored `http-client.private.env.json`, looked up next to the file and
//!   in the project root — same files as IntelliJ), then dynamic values
//!   `{{$uuid}}`, `{{$timestamp}}`, `{{$isoTimestamp}}`, `{{$randomInt}}` and
//!   `{{$env.NAME}}` (process environment).
//! * Checks and captures use the expression language of conditional
//!   breakpoints ([`crate::dap::expr`]) over the response: `status`, `time`
//!   (ms), `size`, `body`, `json` (parsed body: `json.items[0].id`) and
//!   `headers.get("Content-Type")`.
//!
//! [`run`] executes one request; [`load`] runs a load test.

pub mod handler;
pub mod load;
pub mod run;

use serde_json::Value as J;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// One request of a `.http` file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    /// From `### name` or `# @name name`; may be empty.
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Body read from this file (`< path`), relative to the .http file.
    pub body_file: Option<String>,
    pub asserts: Vec<String>,
    /// `(variable, expression)`.
    pub captures: Vec<(String, String)>,
    /// `@load` defaults: `users=…`, `duration=…`, `rampup=…`, `iterations=…`.
    pub load: Vec<(String, String)>,
    pub timeout_ms: Option<u64>,
    /// The response handler's JavaScript (`> {% … %}`, or the file of `> x.js`).
    pub handler: Option<String>,
    /// 1-based line of the request line (to show / jump to it).
    pub line: usize,
}

impl Request {
    /// Name to show: the given name, else `METHOD path`.
    pub fn title(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let path = self.url.split("://").nth(1).and_then(|r| r.find('/').map(|i| &r[i..])).unwrap_or(&self.url);
        format!("{} {path}", self.method)
    }
}

/// A parsed `.http` file.
#[derive(Clone, Debug, Default)]
pub struct HttpFile {
    pub path: PathBuf,
    /// `@name = value` lines.
    pub vars: Vec<(String, String)>,
    pub requests: Vec<Request>,
}

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "TRACE", "CONNECT"];

/// Parse the text of a `.http` file.
pub fn parse(text: &str, path: &Path) -> HttpFile {
    let mut file = HttpFile { path: path.to_path_buf(), ..Default::default() };
    // Split into blocks at "###" lines (the separator line names the request).
    let mut blocks: Vec<(String, Vec<(usize, &str)>)> = vec![(String::new(), vec![])];
    for (i, line) in text.lines().enumerate() {
        if let Some(rest) = line.strip_prefix("###") {
            blocks.push((rest.trim().to_string(), vec![]));
        } else {
            blocks.last_mut().unwrap().1.push((i + 1, line));
        }
    }
    for (name, lines) in blocks {
        let mut req = Request { name, ..Default::default() };
        let mut stage = 0; // 0 = before request line, 1 = headers, 2 = body
        let mut body: Vec<&str> = vec![];
        let mut handler: Vec<String> = vec![];
        let mut in_handler = false;
        for (n, line) in lines {
            let t = line.trim();
            match stage {
                0 => {
                    if t.is_empty() {
                        continue;
                    }
                    if let Some(v) = t.strip_prefix('@')
                        && let Some((k, val)) = v.split_once('=')
                    {
                        file.vars.push((k.trim().to_string(), val.trim().to_string()));
                        continue;
                    }
                    if t.starts_with('#') || t.starts_with("//") {
                        directive(t.trim_start_matches('#').trim_start_matches('/').trim(), &mut req);
                        continue;
                    }
                    let mut parts = t.split_whitespace();
                    let first = parts.next().unwrap_or("");
                    if METHODS.contains(&first.to_ascii_uppercase().as_str()) {
                        req.method = first.to_ascii_uppercase();
                        req.url = parts.next().unwrap_or("").to_string();
                    } else {
                        req.method = "GET".into();
                        req.url = first.to_string();
                    }
                    req.line = n;
                    stage = 1;
                }
                1 => {
                    if t.is_empty() {
                        stage = 2;
                    } else if t.starts_with('#') || t.starts_with("//") {
                        directive(t.trim_start_matches('#').trim_start_matches('/').trim(), &mut req);
                    } else if let Some((k, v)) = t.split_once(':') {
                        req.headers.push((k.trim().to_string(), v.trim().to_string()));
                    } else if t.starts_with('?') || t.starts_with('&') {
                        // Query continued on the next line (IntelliJ style).
                        req.url.push_str(t);
                    }
                }
                _ => {
                    // `> {% … %}` on one line or several; `> ./file.js`.
                    if let Some(rest) = t.strip_prefix("> {%") {
                        let (code, closed) = match rest.strip_suffix("%}") {
                            Some(c) => (c, true),
                            None => (rest, false),
                        };
                        handler.push(code.to_string());
                        in_handler = !closed;
                        continue;
                    }
                    if in_handler {
                        let (code, closed) = match line.trim_end().strip_suffix("%}") {
                            Some(c) => (c, true),
                            None => (line, false),
                        };
                        handler.push(code.to_string());
                        in_handler = !closed;
                        continue;
                    }
                    if let Some(f) = t.strip_prefix("> ").map(str::trim).filter(|f| f.ends_with(".js")) {
                        let file = path.parent().unwrap_or(Path::new(".")).join(f);
                        handler.push(std::fs::read_to_string(&file).unwrap_or_else(|e| format!("throw new Error({:?});", format!("{f}: {e}"))));
                        continue;
                    }
                    if t.starts_with("<> ") || t.starts_with(">> ") {
                        continue; // response references / redirects to file
                    }
                    if let Some(f) = t.strip_prefix("< ")
                        && body.iter().all(|l| l.trim().is_empty())
                    {
                        req.body_file = Some(f.trim().to_string());
                        continue;
                    }
                    body.push(line);
                }
            }
        }
        if req.url.is_empty() {
            continue;
        }
        while body.last().is_some_and(|l| l.trim().is_empty()) {
            body.pop();
        }
        req.body = body.join("\n");
        let code = handler.join("\n");
        req.handler = (!code.trim().is_empty()).then_some(code);
        file.requests.push(req);
    }
    file
}

/// `@name`, `@assert`, `@capture`, `@load`, `@timeout` in a comment line.
fn directive(t: &str, req: &mut Request) {
    let Some(d) = t.strip_prefix('@') else { return };
    let (key, rest) = d.split_once(char::is_whitespace).map(|(k, r)| (k, r.trim())).unwrap_or((d, ""));
    match key {
        "name" => req.name = rest.to_string(),
        "assert" | "check" => req.asserts.push(rest.to_string()),
        "capture" => {
            if let Some((v, e)) = rest.split_once('=') {
                req.captures.push((v.trim().to_string(), e.trim().to_string()));
            }
        }
        "load" => {
            for kv in rest.split_whitespace() {
                if let Some((k, v)) = kv.split_once('=') {
                    req.load.push((k.to_string(), v.to_string()));
                }
            }
        }
        "timeout" => req.timeout_ms = parse_duration_ms(rest),
        _ => {}
    }
}

/// `500ms`, `30s`, `2m`, `1h`, plain number = seconds.
pub fn parse_duration_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    let (num, mult) = if let Some(n) = s.strip_suffix("ms") {
        (n, 1)
    } else if let Some(n) = s.strip_suffix('s') {
        (n, 1000)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60_000)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3_600_000)
    } else {
        (s, 1000)
    };
    num.trim().parse::<f64>().ok().map(|v| (v * mult as f64) as u64)
}

// ------------------------------------------------------------------ environments

/// Environment names and values from `http-client.env.json` (+ private file),
/// looked up next to the .http file and in `root`.
#[derive(Clone, Debug, Default)]
pub struct Envs {
    pub envs: Vec<(String, HashMap<String, String>)>,
}

impl Envs {
    pub fn load(http_file: &Path, root: Option<&Path>) -> Envs {
        let mut dirs: Vec<PathBuf> = vec![];
        if let Some(d) = root {
            dirs.push(d.to_path_buf());
        }
        if let Some(d) = http_file.parent() {
            dirs.push(d.to_path_buf()); // closer files override
        }
        let mut merged: Vec<(String, HashMap<String, String>)> = vec![];
        for d in dirs {
            for f in ["http-client.env.json", "http-client.private.env.json"] {
                let Ok(text) = std::fs::read_to_string(d.join(f)) else { continue };
                let Ok(J::Object(m)) = serde_json::from_str::<J>(&crate::dap::config::strip_jsonc(&text)) else { continue };
                for (env, vars) in m {
                    let slot = match merged.iter().position(|(n, _)| *n == env) {
                        Some(i) => i,
                        None => {
                            merged.push((env.clone(), HashMap::new()));
                            merged.len() - 1
                        }
                    };
                    for (k, v) in vars.as_object().into_iter().flatten() {
                        let v = match v {
                            J::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        merged[slot].1.insert(k.clone(), v);
                    }
                }
            }
        }
        Envs { envs: merged }
    }

    pub fn names(&self) -> Vec<String> {
        self.envs.iter().map(|(n, _)| n.clone()).collect()
    }

    pub fn get(&self, env: &str) -> HashMap<String, String> {
        self.envs.iter().find(|(n, _)| n == env).map(|(_, v)| v.clone()).unwrap_or_default()
    }
}

/// Everything `{{…}}` can refer to.
#[derive(Clone, Debug, Default)]
pub struct Vars {
    /// Values captured by earlier requests (highest priority).
    pub captured: HashMap<String, String>,
    pub file: Vec<(String, String)>,
    pub env: HashMap<String, String>,
}

impl Vars {
    fn lookup(&self, name: &str) -> Option<String> {
        if let Some(v) = self.captured.get(name) {
            return Some(v.clone());
        }
        if let Some((_, v)) = self.file.iter().rev().find(|(k, _)| k == name) {
            return Some(self.substitute(v)); // file variables may use others
        }
        if let Some(v) = self.env.get(name) {
            return Some(v.clone());
        }
        dynamic(name)
    }

    /// Replace every `{{name}}`; unknown names are left as they are.
    pub fn substitute(&self, s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        let mut rest = s;
        while let Some(i) = rest.find("{{") {
            out.push_str(&rest[..i]);
            let after = &rest[i + 2..];
            match after.find("}}") {
                Some(j) => {
                    let name = after[..j].trim();
                    match self.lookup(name) {
                        Some(v) => out.push_str(&v),
                        None => out.push_str(&rest[i..i + 2 + j + 2]),
                    }
                    rest = &after[j + 2..];
                }
                None => {
                    out.push_str(&rest[i..]);
                    rest = "";
                }
            }
        }
        out.push_str(rest);
        out
    }

    /// Names used in `s` that cannot be resolved (shown as a warning).
    pub fn unresolved(&self, s: &str) -> Vec<String> {
        let mut out = vec![];
        let mut rest = s;
        while let Some(i) = rest.find("{{") {
            let after = &rest[i + 2..];
            let Some(j) = after.find("}}") else { break };
            let name = after[..j].trim();
            if self.lookup(name).is_none() && !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
            rest = &after[j + 2..];
        }
        out
    }
}

/// `$uuid`, `$timestamp`, `$isoTimestamp`, `$randomInt`, `$env.NAME`.
fn dynamic(name: &str) -> Option<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let rnd = || {
        // xorshift on time + a counter: good enough for test data.
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
        let mut x = N.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed) ^ now.as_nanos() as u64;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    Some(match name {
        "$uuid" | "$random.uuid" => {
            let (a, b) = (rnd(), rnd());
            format!(
                "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
                a >> 32,
                (a >> 16) & 0xffff,
                a & 0x0fff,
                ((b >> 48) & 0x3fff) | 0x8000,
                b & 0xffff_ffff_ffff
            )
        }
        "$timestamp" => now.as_secs().to_string(),
        "$isoTimestamp" => crate::logfmt::fmt_local(now.as_millis() as i64 - crate::logfmt::local_offset_min() as i64 * 60_000, true).replace(' ', "T") + "Z",
        "$randomInt" => (rnd() % 1000).to_string(),
        _ => return name.strip_prefix("$env.").and_then(|v| std::env::var(v).ok()),
    })
}

// ------------------------------------------------- editing requests in a file

/// The lines (0-based, end exclusive) of the request whose request line is
/// `line` (1-based): from its `###` separator (or, for a first request without
/// one, its leading comments) to the next separator.
pub fn block_range(text: &str, line: usize) -> Option<(usize, usize)> {
    let lines: Vec<&str> = text.lines().collect();
    let at = line.checked_sub(1).filter(|i| *i < lines.len())?;
    let end = (at + 1..lines.len()).find(|&i| lines[i].starts_with("###")).unwrap_or(lines.len());
    let start = match (0..=at).rev().find(|&i| lines[i].starts_with("###")) {
        Some(i) => i,
        None => {
            // No separator before it: after the file's variables / blank lines.
            let mut i = at;
            while i > 0 {
                let t = lines[i - 1].trim();
                if (t.starts_with('#') || t.starts_with("//")) && !t.is_empty() {
                    i -= 1;
                } else {
                    break;
                }
            }
            i
        }
    };
    Some((start, end))
}

/// The text of a request, starting with a `### name` line.
pub fn request_text(text: &str, line: usize, title: &str) -> Option<String> {
    let (a, b) = block_range(text, line)?;
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines[a..b].iter().map(|l| l.to_string()).collect();
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    if !out.first().is_some_and(|l| l.starts_with("###")) {
        out.insert(0, format!("### {title}"));
    }
    Some(out.join("\n") + "\n")
}

/// `text` without the request at `line`.
pub fn remove_request(text: &str, line: usize) -> Option<String> {
    let (a, b) = block_range(text, line)?;
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<&str> = lines[..a].to_vec();
    out.extend_from_slice(&lines[b..]);
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    Some(if out.is_empty() { String::new() } else { out.join("\n") + "\n" })
}

/// `text` with `block` (from [`request_text`]) added: after the request at
/// `after` (1-based request line), or at the end. Returns the new text and
/// the 1-based line where the block starts.
pub fn insert_request(text: &str, block: &str, after: Option<usize>) -> (String, usize) {
    let lines: Vec<&str> = text.lines().collect();
    let at = after.and_then(|l| block_range(text, l)).map(|(_, b)| b).unwrap_or(lines.len());
    let mut head: Vec<&str> = lines[..at].to_vec();
    while head.last().is_some_and(|l| l.trim().is_empty()) {
        head.pop();
    }
    let mut out: Vec<String> = head.iter().map(|l| l.to_string()).collect();
    if !out.is_empty() {
        out.push(String::new());
    }
    let start = out.len() + 1;
    out.extend(block.trim_end().lines().map(str::to_string));
    let rest: Vec<&str> = lines[at..].iter().copied().skip_while(|l| l.trim().is_empty()).collect();
    if !rest.is_empty() {
        out.push(String::new());
        out.extend(rest.iter().map(|l| l.to_string()));
    }
    (out.join("\n") + "\n", start)
}

/// A block with its `### name` renamed.
pub fn rename_block(block: &str, name: &str) -> String {
    let mut lines: Vec<String> = block.lines().map(str::to_string).collect();
    if let Some(first) = lines.first_mut()
        && first.starts_with("###")
    {
        *first = format!("### {name}");
    }
    // `# @name x` wins over the separator: rename it too.
    for l in lines.iter_mut() {
        let t = l.trim_start();
        if (t.starts_with("# @name") || t.starts_with("// @name")) && t.split_whitespace().count() >= 2 {
            *l = format!("# @name {name}");
        }
    }
    lines.join("\n") + "\n"
}

/// The request as a `curl` command, variables substituted.
pub fn to_curl(r: &Request, vars: &Vars) -> String {
    let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let mut out = format!("curl -X {} {}", r.method, q(&vars.substitute(&r.url)));
    for (k, v) in &r.headers {
        out.push_str(&format!(" \\\n  -H {}", q(&format!("{k}: {}", vars.substitute(v)))));
    }
    if let Some(f) = &r.body_file {
        out.push_str(&format!(" \\\n  --data-binary @{}", q(f)));
    } else if !r.body.is_empty() {
        out.push_str(&format!(" \\\n  --data-raw {}", q(&vars.substitute(&r.body))));
    }
    out
}

#[cfg(test)]
mod edit_tests {
    use super::*;

    const T: &str = "@host = http://x\n\n# first, no separator\nGET {{host}}/a\n\n### Second\nPOST {{host}}/b\nContent-Type: application/json\n\n{\"a\": 1}\n\n### Third\nGET {{host}}/c\n";

    #[test]
    fn blocks_cover_their_request() {
        let f = parse(T, Path::new("t.http"));
        assert_eq!(f.requests.len(), 3);
        assert_eq!(block_range(T, f.requests[0].line), Some((2, 5)));
        assert_eq!(block_range(T, f.requests[1].line), Some((5, 11)));
        assert_eq!(request_text(T, f.requests[0].line, "GET /a").unwrap(), "### GET /a\n# first, no separator\nGET {{host}}/a\n");
    }

    #[test]
    fn remove_move_and_duplicate() {
        let f = parse(T, Path::new("t.http"));
        let second = request_text(T, f.requests[1].line, "").unwrap();
        let without = remove_request(T, f.requests[1].line).unwrap();
        let g = parse(&without, Path::new("t.http"));
        assert_eq!(g.requests.iter().map(|r| r.title()).collect::<Vec<_>>(), ["GET {{host}}/a", "Third"]);
        assert_eq!(g.vars.len(), 1, "the file's variables stay");
        // Into another file, at the end.
        let (other, at) = insert_request("### Only\nGET http://y/\n", &second, None);
        assert_eq!(at, 4);
        assert_eq!(parse(&other, Path::new("o.http")).requests.iter().map(|r| r.title()).collect::<Vec<_>>(), ["Only", "Second"]);
        // A copy right after the original.
        let (dup, at) = insert_request(T, &rename_block(&second, "Second (copy)"), Some(f.requests[1].line));
        let d = parse(&dup, Path::new("t.http"));
        assert_eq!(d.requests.iter().map(|r| r.title()).collect::<Vec<_>>(), ["GET {{host}}/a", "Second", "Second (copy)", "Third"]);
        assert_eq!(d.requests[2].body, "{\"a\": 1}");
        assert!(dup.lines().nth(at - 1).unwrap().starts_with("### Second (copy)"));
    }

    #[test]
    fn curl_has_method_headers_and_body() {
        let f = parse(T, Path::new("t.http"));
        let v = Vars { file: f.vars.clone(), ..Default::default() };
        let c = to_curl(&f.requests[1], &v);
        assert_eq!(c, "curl -X POST 'http://x/b' \\\n  -H 'Content-Type: application/json' \\\n  --data-raw '{\"a\": 1}'");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"@host = http://localhost:28080
@api = {{host}}/api

### Place an order
# @assert status == 200
# @capture orderId = json.id
# @load users=5 duration=10s
POST {{api}}/orders
Content-Type: application/json

{"customerId": 7,
 "lines": [{"sku": "KB-01", "qty": 1}]}

> {% client.test("ok", () => {}); %}

###
GET {{api}}/orders/{{orderId}}
Accept: application/json

###
https://example.com/health
"#;

    #[test]
    fn parses_requests_vars_and_directives() {
        let f = parse(SAMPLE, Path::new("/p/requests.http"));
        assert_eq!(f.requests.len(), 3);
        let r = &f.requests[0];
        assert_eq!((r.name.as_str(), r.method.as_str(), r.url.as_str()), ("Place an order", "POST", "{{api}}/orders"));
        assert_eq!(r.headers, [("Content-Type".to_string(), "application/json".to_string())]);
        assert_eq!(r.body, "{\"customerId\": 7,\n \"lines\": [{\"sku\": \"KB-01\", \"qty\": 1}]}", "handler block skipped");
        assert_eq!(r.asserts, ["status == 200"]);
        assert_eq!(r.captures, [("orderId".to_string(), "json.id".to_string())]);
        assert_eq!(r.load.len(), 2);
        assert_eq!(f.requests[1].title(), "GET {{api}}/orders/{{orderId}}");
        assert_eq!((f.requests[2].method.as_str(), f.requests[2].title().as_str()), ("GET", "GET /health"));
        let mut vars = Vars { file: f.vars.clone(), ..Default::default() };
        assert_eq!(vars.substitute(&r.url), "http://localhost:28080/api/orders", "file vars can nest");
        assert_eq!(vars.unresolved(&f.requests[1].url), ["orderId"]);
        vars.captured.insert("orderId".into(), "1001".into());
        assert_eq!(vars.substitute(&f.requests[1].url), "http://localhost:28080/api/orders/1001");
        assert_eq!(vars.substitute("{{$uuid}}").len(), 36);
        assert_eq!(parse_duration_ms("30s"), Some(30_000));
        assert_eq!(parse_duration_ms("250ms"), Some(250));
    }

    #[test]
    fn environments_merge_private_over_public() {
        let dir = std::env::temp_dir().join(format!("kw-http-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("http-client.env.json"), r#"{ "dev": { "host": "http://localhost:8080", "token": "x" }, "prod": { "host": "https://shop" } }"#).unwrap();
        std::fs::write(dir.join("http-client.private.env.json"), r#"{ "dev": { "token": "secret" } }"#).unwrap();
        let e = Envs::load(&dir.join("a.http"), None);
        assert_eq!(e.names(), ["dev", "prod"]);
        assert_eq!(e.get("dev")["token"], "secret");
        assert_eq!(e.get("dev")["host"], "http://localhost:8080");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
