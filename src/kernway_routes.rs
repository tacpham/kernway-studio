//! A Kernway app's endpoints, as Spring's Mappings view lists them: every
//! route its code declares (`.get("/path", handler)`, `.post(…)`, … on the
//! `KernwayApp` builder or the app), with the access its `HttpSecurity` policy
//! gives that path (`permit_all`, `has_role`, `has_any_role`, `authenticated`,
//! `deny_all`, `request(method, …)`, then `any_request`) — first match wins,
//! with kernway-server's Ant patterns (`/a/**`, `/a/*`).
//!
//! Read from the sources of the Cargo workspace's own crates (test code left
//! out). A route is a call on a builder: `KernwayApp::builder()…`, a variable
//! or parameter that is one (`app: AppBuilder`), or a function returning one —
//! not a cache's `.get(key)`, nor kernway-server's own `self.get(path, …)`.
//! A route whose path is computed (`.get(&path, …)`) is listed with the
//! expression; `.metrics("/metrics")` is a GET route.
//!
//! Each route belongs to its app: the function building it. Its rules are
//! those of the policy that app layers (`.layer(security_policy())`, or a
//! `let security = HttpSecurity::new()…` it layers); an app without one is
//! public. A helper adding routes to a builder it is given gets the crate's
//! policy when the crate has one only.

use std::path::{Path, PathBuf};

const METHODS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options"];

/// A declared route.
#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub method: String,
    /// The path (`/api/users/{id}`), or the expression giving it (`&one`).
    pub path: String,
    pub computed: bool,
    /// What handles it, shortly: a function's name, or `closure`.
    pub handler: String,
    /// The function adding it (`main`, `build_app_secured`, a helper).
    pub app: String,
    /// What the handler itself requires (`#[require_role("ADMIN")]` on a controller method): `role ADMIN`.
    pub requires: Option<String>,
    /// Which HttpSecurity guards it.
    pub guard: Guard,
    /// The handler reads a SecurityContext or a session itself: an open route may still check who asks.
    pub self_check: bool,
    pub file: PathBuf,
    /// 0-based.
    pub line: usize,
}

/// Which HttpSecurity a route's app layers.
#[derive(Clone, Debug, PartialEq)]
pub enum Guard {
    /// The policy built in this function (`crate::fn`).
    Policy(String),
    /// None: every request reaches it.
    Open,
    /// A helper given a builder, in a crate with several policies.
    Unknown,
}

/// One rule of the security policy.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// `None`: any method.
    pub method: Option<String>,
    pub pattern: String,
    /// `public`, `login`, `role ADMIN`, `roles OWNER, PLATFORM_ADMIN`, `authority PAID`, `denied`.
    pub access: String,
    /// The policy it belongs to (`crate::fn` building it).
    pub policy: String,
    pub file: PathBuf,
    pub line: usize,
}

/// What the scan found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Endpoints {
    pub routes: Vec<Route>,
    pub rules: Vec<Rule>,
    /// Each policy's `any_request(…)`: the access of a path no rule names (kernway-server's default: `login`).
    pub fallbacks: std::collections::BTreeMap<String, String>,
    /// The policies found (`crate::fn`), with or without rules.
    pub policies: Vec<String>,
}

/// The access of a route with no HttpSecurity in front of it.
pub const OPEN: &str = "public (no HttpSecurity)";
/// An open route whose handler reads a SecurityContext or a session.
pub const OPEN_SELF: &str = "public (no HttpSecurity; the handler may check auth itself)";
/// …of a helper's route when the crate has several policies.
pub const UNKNOWN: &str = "depends on the app (several HttpSecurity policies)";

impl Endpoints {
    /// The access a route gets: the first rule of its app's policy matching
    /// it, else that policy's `any_request`. `(access, the rule's pattern)`.
    /// A controller method's `#[require_role]` is checked after it: `public, then role ADMIN`.
    pub fn access(&self, r: &Route) -> (String, Option<String>) {
        let (acc, by) = match &r.guard {
            Guard::Open if r.requires.is_some() => (String::new(), None),
            Guard::Open if r.self_check => (OPEN_SELF.into(), None),
            Guard::Open => (OPEN.into(), None),
            Guard::Unknown => (UNKNOWN.into(), None),
            Guard::Policy(p) => self.access_in(p, &r.method, &r.path),
        };
        match &r.requires {
            Some(req) if acc.is_empty() => (format!("{req} (#[require_role])"), by),
            Some(req) => (format!("{acc}, then {req} (#[require_role])"), by),
            None => (acc, by),
        }
    }

    /// A request's access under one policy.
    pub fn access_in(&self, policy: &str, method: &str, path: &str) -> (String, Option<String>) {
        for r in self.rules.iter().filter(|r| r.policy == policy) {
            if r.method.as_deref().is_some_and(|m| !m.eq_ignore_ascii_case(method)) {
                continue;
            }
            if path_matches(&r.pattern, path) {
                return (r.access.clone(), Some(r.pattern.clone()));
            }
        }
        (self.fallbacks.get(policy).cloned().unwrap_or_else(|| "login".into()), None)
    }
}

/// kernway-server's Ant-style match: `/a/**` is `/a` and below, `/a/*` one more
/// segment, `**` everything, else the same path. A route's `{param}` segment
/// stands for one segment.
pub fn path_matches(pattern: &str, path: &str) -> bool {
    if pattern == "**" || pattern == "/**" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix("/**") {
        return path == prefix || (path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/'));
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        if path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/') {
            let rest = &path[prefix.len() + 1..];
            return !rest.is_empty() && !rest.contains('/');
        }
        return false;
    }
    pattern == path
}

/// The string literals of a line (start of the text, the text), up to a `//` comment.
fn literals(line: &str) -> Vec<(usize, &str)> {
    let mut out = vec![];
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            break;
        }
        if b[i] == b'"' {
            let s = i + 1;
            let mut j = s;
            while j < b.len() && b[j] != b'"' {
                if b[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            if j >= b.len() {
                break;
            }
            out.push((s, &line[s..j]));
            i = j + 1;
            continue;
        }
        i += 1;
    }
    out
}

/// The `const NAME: &[&str] = &["A", "B"];` of a file, by name.
fn const_list(text: &str, name: &str) -> Option<Vec<String>> {
    let at = text.find(&format!("const {name}:"))?;
    let rest = &text[at..];
    let body = &rest[..rest.find(';')?];
    Some(literals(body).into_iter().map(|(_, s)| s.to_string()).collect())
}

/// `&["A", "B"]` or a constant's name → `A, B`.
fn roles(arg: &str, text: &str) -> String {
    let lits: Vec<&str> = literals(arg).into_iter().map(|(_, s)| s).collect();
    if !lits.is_empty() {
        return lits.join(", ");
    }
    let name = arg.trim().trim_start_matches('&').trim();
    const_list(text, name).map(|l| l.join(", ")).unwrap_or_else(|| name.to_string())
}

/// The call's text from `(` after `at` to its `)`, on this line and the next few.
fn call_args(lines: &[&str], n: usize, at: usize) -> String {
    call_text(lines, n, at, 4)
}

/// [`call_args`] over up to `more` further lines (a handler closure's whole body).
fn call_text(lines: &[&str], n: usize, at: usize, more: usize) -> String {
    let mut s = lines[n][at..].to_string();
    for l in lines.iter().skip(n + 1).take(more) {
        s.push(' ');
        s.push_str(l.trim());
    }
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return s[1..i].to_string();
                }
            }
            _ => {}
        }
    }
    // Not closed within these lines (a long handler block): what there is, after the `(`.
    s[1..].to_string()
}

/// Split a call's arguments at top-level commas.
fn split_args(args: &str) -> Vec<String> {
    let mut out = vec![];
    let mut depth = 0i32;
    let mut cur = String::new();
    let mut in_str = false;
    for c in args.chars() {
        match c {
            '"' => in_str = !in_str,
            // Not `<`/`>`: a closure's `=>` and `->` would count.
            '(' | '[' | '{' if !in_str => depth += 1,
            ')' | ']' | '}' if !in_str => depth -= 1,
            ',' if depth == 0 && !in_str => {
                out.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Whether handler code reads who asks: a SecurityContext, a session, a cookie.
fn checks_auth(code: &str) -> bool {
    ["SecurityContext", "session::", "Session", "cookie"].iter().any(|w| code.contains(w))
}

/// What a handler argument is, shortly.
fn handler_of(arg: &str) -> String {
    let a = arg.trim();
    if a.starts_with('|') || a.starts_with("move") || a.starts_with("async") {
        return "closure".into();
    }
    if a.starts_with('{') {
        // `{ let x = …; move |req, s| … }` — a block making a closure.
        return "closure".into();
    }
    let end = a.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(a.len());
    if end == 0 { "handler".into() } else { a[..end].to_string() }
}

/// Which lines are test code: an item under `#[cfg(test)]`, to its closing brace.
fn test_lines(lines: &[&str]) -> Vec<bool> {
    let mut out = vec![false; lines.len()];
    let mut n = 0;
    while n < lines.len() {
        if !lines[n].trim_start().starts_with("#[cfg(test)]") {
            n += 1;
            continue;
        }
        let (mut depth, mut opened, mut i) = (0i32, false, n);
        while i < lines.len() {
            out[i] = true;
            for c in lines[i].chars() {
                match c {
                    '{' => {
                        depth += 1;
                        opened = true;
                    }
                    '}' => depth -= 1,
                    _ => {}
                }
            }
            if (opened && depth <= 0) || (!opened && i > n && lines[i].trim_end().ends_with(';')) {
                break;
            }
            i += 1;
        }
        n = i + 1;
    }
    out
}

/// A function: its name and lines (0-based, both ends in).
#[derive(Clone, Debug)]
struct FnSpan {
    name: String,
    start: usize,
    end: usize,
}

/// The name of the function a line declares (`pub async fn name(`…).
fn fn_name(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if t.starts_with("//") {
        return None;
    }
    let i = t.find("fn ")?;
    // `fn` as a word, after visibility/qualifiers only.
    let before = &t[..i];
    if !before.split_whitespace().all(|w| matches!(w, "pub" | "pub(crate)" | "pub(super)" | "async" | "const" | "unsafe" | "extern" | "\"C\"")) {
        return None;
    }
    let rest = &t[i + 3..];
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    (end > 0 && rest[end..].starts_with(['(', '<'])).then(|| &rest[..end])
}

/// The functions of a file, with their bodies' lines.
fn fn_spans(lines: &[&str]) -> Vec<FnSpan> {
    let mut out = vec![];
    for (n, l) in lines.iter().enumerate() {
        let Some(name) = fn_name(l) else { continue };
        let (mut depth, mut opened) = (0i32, false);
        let mut end = None;
        'outer: for (k, l) in lines.iter().enumerate().skip(n) {
            let mut in_str = false;
            let mut prev = ' ';
            for c in l.chars() {
                match c {
                    '"' if prev != '\\' => in_str = !in_str,
                    '{' if !in_str => {
                        depth += 1;
                        opened = true;
                    }
                    '}' if !in_str => depth -= 1,
                    ';' if !in_str && !opened => break 'outer, // a declaration without a body
                    _ => {}
                }
                prev = c;
            }
            if opened && depth <= 0 {
                end = Some(k);
                break;
            }
        }
        if let Some(end) = end {
            out.push(FnSpan { name: name.to_string(), start: n, end });
        }
    }
    out
}

/// The innermost function holding line `n`.
fn enclosing(spans: &[FnSpan], n: usize) -> Option<&FnSpan> {
    spans.iter().filter(|s| s.start <= n && n <= s.end).max_by_key(|s| s.start)
}

/// The text a call's receiver chain starts from: `KernwayApp::builder()`,
/// `app`, `resource::<X>(app, …)` — the line the chain began on, before its
/// first `.call(`, with `let x =` / `return` taken off.
fn chain_head(lines: &[&str], from: usize, n: usize, dot: usize) -> String {
    // The text before the call (comments off) from the start of its function, back to where its statement or argument starts.
    let mut pre = String::new();
    for l in &lines[from..n] {
        pre.push_str(l.find("//").map(|i| &l[..i]).unwrap_or(l));
        pre.push('\n');
    }
    pre.push_str(&lines[n][..dot]);
    let (mut depth, mut in_str, mut start) = (0i32, false, 0);
    let b = pre.as_bytes();
    let mut i = b.len();
    while i > 0 {
        i -= 1;
        let c = b[i];
        if in_str {
            if c == b'"' && (i == 0 || b[i - 1] != b'\\') {
                in_str = false;
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b')' | b']' | b'}' => depth += 1,
            b'(' | b'[' | b'{' if depth == 0 => {
                start = i + 1;
                break;
            }
            b'(' | b'[' | b'{' => depth -= 1,
            b';' | b',' if depth == 0 => {
                start = i + 1;
                break;
            }
            _ => {}
        }
    }
    let head = pre[start..].trim();
    let mut h = head;
    for p in ["return ", "let mut ", "let "] {
        h = h.strip_prefix(p).unwrap_or(h);
    }
    // `x = rhs`, `x: T = rhs`, before the chain's first call.
    let lead = h.find(['(', '.']).unwrap_or(h.len());
    if let Some(i) = h[..lead].find('=').filter(|&i| !h[i + 1..].starts_with(['=', '>'])) {
        h = h[i + 1..].trim_start();
    }
    h.to_string()
}

/// Whether a chain starting at `head`, in `body` (its function's text), is a Kernway app builder.
fn is_builder(head: &str, body: &str, returns_builder: &[String]) -> bool {
    if head.contains("KernwayApp::builder") || head.contains("AppBuilder") {
        return true;
    }
    let id_end = head.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(head.len());
    let id = head[..id_end].trim_end_matches(':');
    if id.is_empty() {
        return false;
    }
    let callee = |id: &str| id.rsplit("::").next().unwrap_or(id).to_string();
    if head[id_end..].starts_with(['(', ':']) || head[id_end..].starts_with("::<") {
        // A call: a function returning a builder.
        return returns_builder.contains(&callee(id));
    }
    // A variable: a parameter or binding that is one.
    let decl = |rhs: &str| {
        let r = rhs.trim_start();
        r.starts_with("KernwayApp::builder") || {
            let e = r.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(r.len());
            returns_builder.contains(&callee(r[..e].trim_end_matches(':')))
        }
    };
    for (i, _) in body.match_indices(id) {
        let before = body[..i].chars().last();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        let after = body[i + id.len()..].trim_start();
        if let Some(ty) = after.strip_prefix(':') {
            let ty = ty.trim_start().trim_start_matches("&mut ").trim_start_matches("mut ");
            if ty.starts_with("AppBuilder") || ty.starts_with("kernway_server::AppBuilder") {
                return true;
            }
        }
        let bound = body[..i].trim_end();
        if (bound.ends_with("let") || bound.ends_with("let mut"))
            && let Some(rhs) = after.strip_prefix('=')
            && decl(rhs)
        {
            return true;
        }
    }
    false
}

/// The policy functions an app's body layers (`.layer(security_policy())`,
/// `.layer(security)` with `let security = HttpSecurity::new()…` or `= policy()`).
fn layered(body: &str, own: &str) -> Vec<String> {
    let mut out = vec![];
    for (i, _) in body.match_indices(".layer(") {
        let rest = &body[i + ".layer(".len()..];
        let x = rest[..rest.find(')').unwrap_or(rest.len())].trim();
        let id_end = x.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(x.len());
        let id = &x[..id_end];
        if x[id_end..].starts_with('(') {
            out.push(id.rsplit("::").next().unwrap_or(id).to_string());
            continue;
        }
        // A binding: what it was made from.
        for pat in [format!("let {id} ="), format!("let mut {id} =")] {
            if let Some(j) = body.find(&pat) {
                let rhs = &body[j + pat.len()..];
                let rhs = &rhs[..rhs.find(';').unwrap_or(rhs.len())];
                if rhs.contains("HttpSecurity::new") {
                    out.push(own.to_string());
                } else {
                    let r = rhs.trim_start();
                    let e = r.find('(').unwrap_or(0);
                    if e > 0 {
                        let f = r[..e].trim();
                        out.push(f.rsplit("::").next().unwrap_or(f).to_string());
                    }
                }
            }
        }
    }
    out
}

/// The routes and security rules of one crate's sources (`krate`: its name).
pub fn scan_crate(krate: &str, files: &[(PathBuf, String)], out: &mut Endpoints) {
    struct Src<'a> {
        file: &'a Path,
        text: &'a str,
        lines: Vec<&'a str>,
        test: Vec<bool>,
        spans: Vec<FnSpan>,
    }
    let srcs: Vec<Src> = files
        .iter()
        .map(|(f, t)| {
            let lines: Vec<&str> = t.lines().collect();
            Src { file: f, text: t, test: test_lines(&lines), spans: fn_spans(&lines), lines }
        })
        .collect();
    let returns_builder: Vec<String> = srcs
        .iter()
        .flat_map(|s| s.spans.iter().filter(|f| s.lines[f.start..=(f.start + 2).min(f.end)].join(" ").contains("-> AppBuilder")).map(|f| f.name.clone()))
        .collect();
    let key = |f: &str| format!("{krate}::{f}");
    let first_routes = out.routes.len();
    // Each route's app, to find its policy afterwards: (route index, the app's body).
    let mut apps: Vec<(usize, Option<String>)> = vec![];
    for s in &srcs {
        let body_of = |n: usize| enclosing(&s.spans, n).map(|f| (f.name.clone(), s.lines[f.start..=f.end].join("\n"), f.start));
        for (n, line) in s.lines.iter().enumerate() {
            if s.test[n] || line.trim_start().starts_with("//") {
                continue;
            }
            let app = body_of(n);
            let is_app = |dot: usize| is_builder(&chain_head(&s.lines, app.as_ref().map(|a| a.2).unwrap_or(0), n, dot), app.as_ref().map(|a| a.1.as_str()).unwrap_or(s.text), &returns_builder);
            for m in METHODS.iter().copied().chain(["metrics"]) {
                let pat = format!(".{m}(");
                let mut from = 0;
                while let Some(i) = line[from..].find(&pat) {
                    let dot = from + i;
                    let at = dot + pat.len() - 1;
                    from = at + 1;
                    let args = split_args(&call_args(&s.lines, n, at));
                    let Some(first) = args.first() else { continue };
                    if (m != "metrics" && args.len() < 2) || !is_app(dot) {
                        continue;
                    }
                    let lit = literals(first).first().map(|(_, s)| s.to_string()).filter(|_| first.starts_with('"'));
                    let (path, computed) = match lit {
                        Some(p) if p.starts_with('/') => (p, false),
                        Some(_) => continue,
                        None if m == "metrics" => continue,
                        // A path held in a variable.
                        None if !first.contains('"') => (first.clone(), true),
                        None => continue,
                    };
                    let (method, handler) = if m == "metrics" { ("GET".to_string(), "metrics (Prometheus, .metrics())".to_string()) } else { (m.to_ascii_uppercase(), handler_of(&args[1])) };
                    let self_check = handler == "closure" && checks_auth(&call_text(&s.lines, n, at, 80));
                    apps.push((out.routes.len(), app.as_ref().map(|a| a.1.clone())));
                    out.routes.push(Route { method, path, computed, handler, app: app.as_ref().map(|a| a.0.clone()).unwrap_or_default(), requires: None, guard: Guard::Open, self_check, file: s.file.to_path_buf(), line: n });
                }
            }
            // HttpSecurity rules, in the policy of the function building them.
            let policy = key(&app.as_ref().map(|a| a.0.clone()).unwrap_or_default());
            let rule = |name: &str| line.find(&format!(".{name}(")).map(|i| i + name.len() + 1);
            let lines = &s.lines;
            let text = s.text;
            let first_lit = |args: &[String], i: usize| args.get(i).and_then(|a| literals(a).first().map(|(_, s)| s.to_string()));
            let mut found: Option<(Option<String>, String, String)> = None;
            if line.contains("HttpSecurity::new") && !out.policies.contains(&policy) {
                out.policies.push(policy.clone());
            }
            if let Some(at) = rule("permit_all") {
                found = first_lit(&split_args(&call_args(lines, n, at)), 0).map(|p| (None, p, "public".into()));
            } else if let Some(at) = rule("authenticated") {
                found = first_lit(&split_args(&call_args(lines, n, at)), 0).map(|p| (None, p, "login".into()));
            } else if let Some(at) = rule("deny_all") {
                found = first_lit(&split_args(&call_args(lines, n, at)), 0).map(|p| (None, p, "denied".into()));
            } else if let Some(at) = rule("has_role").or_else(|| rule("has_authority")) {
                let kind = if line.contains(".has_role(") { "role" } else { "authority" };
                let a = split_args(&call_args(lines, n, at));
                if let (Some(p), Some(r)) = (first_lit(&a, 0), first_lit(&a, 1)) {
                    found = Some((None, p, format!("{kind} {r}")));
                }
            } else if let Some(at) = rule("has_any_role").or_else(|| rule("has_any_authority")) {
                let kind = if line.contains(".has_any_role(") { "roles" } else { "authorities" };
                let a = split_args(&call_args(lines, n, at));
                if let (Some(p), Some(r)) = (first_lit(&a, 0), a.get(1)) {
                    found = Some((None, p, format!("{kind} {}", roles(r, text))));
                }
            } else if let Some(at) = rule("request") {
                let a = split_args(&call_args(lines, n, at));
                if let (Some(m), Some(p), Some(acc)) = (first_lit(&a, 0), first_lit(&a, 1), a.get(2)) {
                    found = Some((Some(m.to_ascii_uppercase()), p, access_word(acc, text)));
                }
            } else if let Some(at) = rule("any_request") {
                let a = split_args(&call_args(lines, n, at));
                if let Some(acc) = a.first() {
                    out.fallbacks.insert(policy.clone(), access_word(acc, text));
                    if !out.policies.contains(&policy) {
                        out.policies.push(policy.clone());
                    }
                }
            }
            if let Some((method, pattern, access)) = found {
                if !out.policies.contains(&policy) {
                    out.policies.push(policy.clone());
                }
                out.rules.push(Rule { method, pattern, access, policy: policy.clone(), file: s.file.to_path_buf(), line: n });
            }
        }
    }
    // `#[controller("/users")] impl UserController { #[route(GET, "/{id}")] … }`:
    // a route per method, under each app mounting it (`.controller(Arc::new(UserController))`).
    for s in &srcs {
        for (n, line) in s.lines.iter().enumerate() {
            let t = line.trim_start();
            if s.test[n] || !t.starts_with("#[controller(") {
                continue;
            }
            let prefix = literals(t).first().map(|(_, p)| p.to_string()).unwrap_or_default();
            let Some(k) = (n + 1..s.lines.len().min(n + 4)).find(|&k| s.lines[k].trim_start().starts_with("impl")) else { continue };
            let after = s.lines[k].trim_start().trim_start_matches("impl").trim_start();
            let after = if after.starts_with('<') { after[after.find('>').map(|i| i + 1).unwrap_or(0)..].trim_start() } else { after };
            let ty: String = after.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if ty.is_empty() {
                continue;
            }
            // The impl block's lines.
            let mut depth = 0i32;
            let mut end = k;
            for (j, l) in s.lines.iter().enumerate().skip(k) {
                depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
                end = j;
                if depth <= 0 && l.contains('}') {
                    break;
                }
            }
            let mut pending: Option<(String, String, usize, Option<String>)> = None;
            for j in k + 1..=end {
                let l = s.lines[j].trim_start();
                if let Some(rest) = l.strip_prefix("#[route(") {
                    let args = split_args(rest.trim_end().trim_end_matches(")]"));
                    if let (Some(m), Some(p)) = (args.first(), args.get(1).and_then(|a| literals(a).first().map(|(_, s)| s.to_string()))) {
                        pending = Some((m.trim().to_ascii_uppercase(), format!("{prefix}{p}"), j, None));
                    }
                } else if let Some(rest) = l.strip_prefix("#[require_role(") {
                    if let (Some(p), Some(r)) = (pending.as_mut(), literals(rest).first()) {
                        p.3 = Some(format!("role {}", r.1));
                    }
                } else if let Some(name) = fn_name(l)
                    && let Some((method, path, at, requires)) = pending.take()
                {
                    // The apps mounting it, else none known.
                    let mut mounts: Vec<(String, String)> = vec![];
                    for o in &srcs {
                        for f in &o.spans {
                            let body = o.lines[f.start..=f.end].join("\n");
                            let mounted = body.match_indices(".controller(").any(|(i, _)| {
                                let call = &body[i..];
                                let call = &call[..call.find(')').map(|e| (e + 2).min(call.len())).unwrap_or(call.len())];
                                call.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == ty)
                            });
                            if mounted && !mounts.iter().any(|m| m.0 == f.name) {
                                mounts.push((f.name.clone(), body));
                            }
                        }
                    }
                    let one = |app: String| Route { method: method.clone(), path: path.clone(), computed: false, handler: format!("{ty}::{name}"), app, requires: requires.clone(), guard: Guard::Open, self_check: false, file: s.file.to_path_buf(), line: at };
                    if mounts.is_empty() {
                        apps.push((out.routes.len(), None));
                        out.routes.push(one(String::new()));
                    }
                    for (app, body) in mounts {
                        apps.push((out.routes.len(), Some(body)));
                        out.routes.push(one(app));
                    }
                }
            }
        }
    }
    // A named handler reading a SecurityContext or a session in its body.
    for r in &mut out.routes[first_routes..] {
        if r.self_check || r.handler == "closure" {
            continue;
        }
        let name = r.handler.rsplit("::").next().unwrap_or_default();
        r.self_check = srcs.iter().any(|s| s.spans.iter().any(|f| f.name == name && checks_auth(&s.lines[f.start..=f.end].join("\n"))));
    }
    // Each route's guard: the policy its app layers; an app building itself without one is open; a helper gets the crate's only policy.
    let mine: Vec<String> = out.policies.iter().filter(|p| p.starts_with(&format!("{krate}::"))).cloned().collect();
    for (i, body) in apps {
        let r = &out.routes[i];
        debug_assert!(i >= first_routes);
        let own = r.app.clone();
        let layered: Vec<String> = body.as_deref().map(|b| layered(b, &own)).unwrap_or_default().into_iter().map(|f| key(&f)).filter(|p| mine.contains(p)).collect();
        let guard = if let Some(p) = layered.first() {
            Guard::Policy(p.clone())
        } else if body.as_deref().is_some_and(|b| b.contains("KernwayApp::builder")) {
            Guard::Open
        } else {
            match mine.as_slice() {
                [] => Guard::Open,
                [one] => Guard::Policy(one.clone()),
                _ => Guard::Unknown,
            }
        };
        out.routes[i].guard = guard;
    }
}

/// One file, as its own crate (tests, and a file outside a workspace).
pub fn scan_file(file: &Path, text: &str, out: &mut Endpoints) {
    scan_crate("app", &[(file.to_path_buf(), text.to_string())], out);
}

/// `Access::PermitAll` → `public`, `Access::HasRole("A".into())` → `role A`…
fn access_word(arg: &str, text: &str) -> String {
    let a = arg.trim().trim_start_matches("Access::");
    fn inner(a: &str) -> &str {
        a.find('(').map(|i| &a[i..]).unwrap_or("")
    }
    if a.starts_with("PermitAll") {
        "public".into()
    } else if a.starts_with("Authenticated") {
        "login".into()
    } else if a.starts_with("DenyAll") {
        "denied".into()
    } else if a.starts_with("HasAnyRole") {
        format!("roles {}", roles(inner(a), text))
    } else if a.starts_with("HasRole") {
        format!("role {}", roles(inner(a), text))
    } else if a.starts_with("HasAnyAuthority") {
        format!("authorities {}", roles(inner(a), text))
    } else if a.starts_with("HasAuthority") {
        format!("authority {}", roles(inner(a), text))
    } else {
        a.to_string()
    }
}

/// The `.rs` files of a folder, sorted.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The source folders of the workspace's own crates (`cargo metadata`'s JSON), with their names.
pub fn member_crates(metadata: &serde_json::Value) -> Vec<(String, PathBuf)> {
    let members: Vec<&str> = metadata["workspace_members"].as_array().into_iter().flatten().filter_map(|m| m.as_str()).collect();
    metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["id"].as_str().is_some_and(|id| members.contains(&id)))
        .filter_map(|p| Some((p["name"].as_str().unwrap_or("app").to_string(), PathBuf::from(p["manifest_path"].as_str()?).parent()?.join("src"))))
        .collect()
}

/// The source folders of the workspace's own crates (`cargo metadata`'s JSON).
pub fn member_sources(metadata: &serde_json::Value) -> Vec<PathBuf> {
    let members: Vec<&str> = metadata["workspace_members"].as_array().into_iter().flatten().filter_map(|m| m.as_str()).collect();
    metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["id"].as_str().is_some_and(|id| members.contains(&id)))
        .filter_map(|p| Some(PathBuf::from(p["manifest_path"].as_str()?).parent()?.join("src")))
        .collect()
}

/// The endpoints of the Cargo workspace at `root`.
pub fn scan(root: &Path) -> Endpoints {
    let cargo = crate::dap::providers::find_tool("cargo").unwrap_or_else(|| PathBuf::from("cargo"));
    let out = studio_sys::process::command(cargo).args(["metadata", "--format-version", "1", "--offline", "--no-deps"]).current_dir(root).stderr(std::process::Stdio::null()).output();
    let crates = out.ok().and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok()).map(|m| member_crates(&m)).unwrap_or_else(|| vec![("app".into(), root.join("src"))]);
    let mut e = Endpoints::default();
    for (name, d) in crates {
        let mut files = vec![];
        sources(&d, &mut files);
        files.sort();
        let texts: Vec<(PathBuf, String)> = files.into_iter().filter_map(|f| Some((f.clone(), std::fs::read_to_string(&f).ok()?))).collect();
        scan_crate(&name, &texts, &mut e);
    }
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = r#"
const MGR: &[&str] = &["MANAGER", "OWNER"];

fn security_policy() -> SecurityLayer {
    HttpSecurity::new()
        .permit_all("/health")
        .permit_all("/media/**")
        .has_role("/api/console/**", "PLATFORM_ADMIN")
        .has_any_role("/api/admin/**", MGR)
        .has_any_role("/api/staff/*", &["STAFF"])
        .request("POST", "/api/orders", Access::HasRole("CASHIER".into()))
        .deny_all("/internal/**")
        .any_request(Access::Authenticated)
        .build()
}

/// The five routes of a resource, on the builder it is given.
fn resource(app: AppBuilder, base: &str) -> AppBuilder {
    let one = format!("{base}/{{id}}");
    app.get(&one, move |req: Request, _s: &RequestScope| async move { get(req).await })
}

fn main() {
    let config = Config::load();
    let port = config.get("server.port");
    let app = KernwayApp::builder()
        .get("/health", |_req: Request, _s: &RequestScope| async move { ok() })
        .post("/api/login", {
            let u = users.clone();
            let k = keys.clone();
            let t = tenants.clone();
            let a = audit.clone();
            move |req: Request, _s: &RequestScope| async move { login(req, &u, &k, &t, &a).await }
        })
        .get("/api/admin/users/{id}", admin::user)
        .put("/api/staff/{id}", staff::update)
        .post("/api/orders", orders::create)
        .metrics("/metrics");
    let app = resource(app, "/api/items");
    let h = headers.get("content-type");
    let cached = cache.get(&key, 3);
    app.layer(JwtAuth::cookie("jwt", s)).layer(security_policy()).build()
}

#[cfg(test)]
mod tests {
    fn t() { app.get("/test-only", h); }
}
"#;

    fn scanned() -> Endpoints {
        let mut e = Endpoints::default();
        scan_file(Path::new("/p/src/main.rs"), MAIN, &mut e);
        e
    }

    fn route<'a>(e: &'a Endpoints, method: &str, path: &str) -> &'a Route {
        e.routes.iter().find(|r| r.method == method && r.path == path).unwrap_or_else(|| panic!("{method} {path}"))
    }

    #[test]
    fn routes_are_read_with_their_method_handler_app_and_line() {
        let e = scanned();
        let r: Vec<(String, String, String, String)> = e.routes.iter().map(|r| (r.method.clone(), r.path.clone(), r.handler.clone(), r.app.clone())).collect();
        assert_eq!(
            r,
            [
                ("GET", "&one", "closure", "resource"),
                ("GET", "/health", "closure", "main"),
                ("POST", "/api/login", "closure", "main"),
                ("GET", "/api/admin/users/{id}", "admin::user", "main"),
                ("PUT", "/api/staff/{id}", "staff::update", "main"),
                ("POST", "/api/orders", "orders::create", "main"),
                ("GET", "/metrics", "metrics (Prometheus, .metrics())", "main"),
            ]
            .map(|(a, b, c, d)| (a.to_string(), b.to_string(), c.to_string(), d.to_string()))
        );
        assert_eq!(route(&e, "GET", "/health").line, 26);
        assert_eq!(route(&e, "GET", "/api/admin/users/{id}").line, 34, "after a handler block longer than the lines looked at");
        assert!(route(&e, "GET", "&one").computed && !route(&e, "GET", "/health").computed);
    }

    #[test]
    fn each_route_gets_the_access_of_the_first_rule_of_its_apps_policy() {
        let e = scanned();
        assert_eq!(e.policies, ["app::security_policy"]);
        let acc = |m: &str, p: &str| e.access(route(&e, m, p));
        assert_eq!(acc("GET", "/health"), ("public".to_string(), Some("/health".to_string())));
        assert_eq!(acc("GET", "/api/admin/users/{id}").0, "roles MANAGER, OWNER", "a constant's roles");
        assert_eq!(acc("PUT", "/api/staff/{id}").0, "roles STAFF");
        assert_eq!(acc("POST", "/api/orders").0, "role CASHIER", "a method-aware rule");
        assert_eq!(acc("GET", "&one").0, "login", "a helper's route: the crate's only policy, its any_request");
        let p = "app::security_policy";
        assert_eq!(e.access_in(p, "GET", "/media/a/b.png").0, "public");
        assert_eq!(e.access_in(p, "GET", "/api/staff/a/b").0, "login", "/* is one segment");
        assert_eq!(e.access_in(p, "GET", "/api/orders"), ("login".to_string(), None), "not for GET: the fallback");
        assert_eq!(e.access_in(p, "GET", "/internal/x").0, "denied");
        assert_eq!(e.access_in(p, "GET", "/api/console").0, "role PLATFORM_ADMIN", "/a/** takes /a itself");
        // any_request's access is what a path no rule names gets.
        let mut d = Endpoints::default();
        scan_file(Path::new("/p/src/s.rs"), "fn policy() -> SecurityLayer {\n    HttpSecurity::new()\n    .permit_all(\"/a\")\n    .any_request(Access::DenyAll)\n}\n", &mut d);
        assert_eq!(d.access_in("app::policy", "GET", "/b"), ("denied".to_string(), None));
        assert_eq!(d.access_in("app::policy", "GET", "/a").0, "public");
        // A policy without any_request: kernway-server's default, a login.
        assert_eq!(Endpoints::default().access_in("app::x", "GET", "/x").0, "login");
    }

    #[test]
    fn calls_that_are_not_on_an_app_builder_are_not_routes() {
        let lib = r#"
pub struct MemoryCache;
impl MemoryCache {
    pub fn read(&self, key: &str) -> Option<String> {
        let v = self.map.get(key, now);
        self.inner.get("/not/a/route", 1)
    }
}
impl AppBuilder {
    pub fn metrics(self, path: &str) -> Self {
        self.layer(RequestMetrics::global())
            .get(path, |_req: Request, _scope: &RequestScope| async { scrape() })
    }
}
"#;
        let mut e = Endpoints::default();
        scan_file(Path::new("/k/src/lib.rs"), lib, &mut e);
        assert!(e.routes.is_empty(), "{:?}", e.routes);
    }

    #[test]
    fn apps_without_httpsecurity_are_public_and_each_app_has_its_own_policy() {
        let lib = r#"
pub fn build_app(addr: &str) -> KernwayApp {
    KernwayApp::builder()
        .bind(addr)
        .get("/hello", hello)
        .build()
}

pub fn build_app_secured(addr: &str) -> KernwayApp {
    let security = HttpSecurity::new()
        .permit_all("/hello")
        .has_role("/admin/**", "ADMIN")
        .build();
    KernwayApp::builder()
        .get("/hello", hello)
        .get("/admin/panel", panel)
        .layer(security)
        .build()
}
"#;
        let mut e = Endpoints::default();
        scan_crate("hello-controller", &[(PathBuf::from("/k/src/lib.rs"), lib.to_string())], &mut e);
        let open = e.routes.iter().find(|r| r.app == "build_app").unwrap();
        assert_eq!(e.access(open), (OPEN.to_string(), None));
        let admin = e.routes.iter().find(|r| r.path == "/admin/panel").unwrap();
        assert_eq!(admin.guard, Guard::Policy("hello-controller::build_app_secured".into()));
        assert_eq!(e.access(admin).0, "role ADMIN");
        // A crate of several policies: a helper's route is not given one of them.
        let helper = "fn extra(app: AppBuilder) -> AppBuilder {\n    app.get(\"/x\", x)\n}\n";
        let mut e2 = Endpoints::default();
        scan_crate("c", &[(PathBuf::from("/k/src/lib.rs"), format!("{lib}{}{helper}", lib.replace("build_app_secured", "other_secured").replace("fn build_app(", "fn zz(")))], &mut e2);
        let x = e2.routes.iter().find(|r| r.path == "/x").unwrap();
        assert_eq!(x.guard, Guard::Unknown);
    }

    #[test]
    fn an_open_route_whose_handler_reads_who_asks_says_so() {
        let lib = r#"
pub fn build_app(addr: &str) -> KernwayApp {
    KernwayApp::builder()
        .get("/protected", move |_req: Request, scope: &RequestScope| {
            let ctx = scope.get::<SecurityContext>().expect("auth");
            async move { show(&ctx) }
        })
        .get("/me", me)
        .get("/hello", hello)
        .build()
}

async fn me(req: Request) -> Response {
    match session::read(&req) { Some(u) => ok(u), None => redirect("/login") }
}

async fn hello(_req: Request) -> Response { ok("hi") }
"#;
        let mut e = Endpoints::default();
        scan_crate("login-htmx", &[(PathBuf::from("/k/src/lib.rs"), lib.to_string())], &mut e);
        let acc = |p: &str| e.access(e.routes.iter().find(|r| r.path == p).unwrap()).0;
        assert_eq!(acc("/protected"), OPEN_SELF, "a closure reading a SecurityContext");
        assert_eq!(acc("/me"), OPEN_SELF, "a named handler reading a session");
        assert_eq!(acc("/hello"), OPEN);
    }

    #[test]
    fn controller_methods_are_routes_of_each_app_mounting_them() {
        let lib = r#"
pub struct UserController;

#[controller("/users")]
impl UserController {
    /// Public.
    #[route(GET, "/{id}")]
    async fn get_user(&self, req: Request) -> Response {
        ok()
    }

    /// Admin-only.
    #[route(DELETE, "/{id}")]
    #[require_role("ADMIN")]
    async fn delete_user(&self, req: Request) -> Response {
        ok()
    }
}

pub fn build_app(addr: &str) -> KernwayApp {
    KernwayApp::builder().bind(addr).controller(Arc::new(UserController)).build()
}

pub fn build_app_secured(addr: &str) -> KernwayApp {
    let security = HttpSecurity::new()
        .permit_all("/users/**")
        .build();
    KernwayApp::builder()
        .controller(Arc::new(UserController))
        .layer(security)
        .build()
}
"#;
        let mut e = Endpoints::default();
        scan_crate("hello-controller", &[(PathBuf::from("/k/src/lib.rs"), lib.to_string())], &mut e);
        let rows: Vec<(String, String, String, String, String)> = e.routes.iter().map(|r| (r.method.clone(), r.path.clone(), r.handler.clone(), r.app.clone(), e.access(r).0)).collect();
        assert_eq!(
            rows,
            [
                ("GET", "/users/{id}", "UserController::get_user", "build_app", OPEN),
                ("GET", "/users/{id}", "UserController::get_user", "build_app_secured", "public"),
                ("DELETE", "/users/{id}", "UserController::delete_user", "build_app", "role ADMIN (#[require_role])"),
                ("DELETE", "/users/{id}", "UserController::delete_user", "build_app_secured", "public, then role ADMIN (#[require_role])"),
            ]
            .map(|(a, b, c, d, f)| (a.to_string(), b.to_string(), c.to_string(), d.to_string(), f.to_string()))
        );
        assert_eq!(e.routes[0].line, 6, "the #[route] line");
    }

    #[test]
    fn ant_patterns_match_as_kernway_server_does() {
        assert!(path_matches("/**", "/a/b"));
        assert!(path_matches("/a/**", "/a") && path_matches("/a/**", "/a/b/c") && !path_matches("/a/**", "/ab"));
        assert!(path_matches("/a/*", "/a/b") && !path_matches("/a/*", "/a/b/c") && !path_matches("/a/*", "/a"));
        assert!(path_matches("/a", "/a") && !path_matches("/a", "/a/"));
    }

    #[test]
    fn only_the_workspaces_own_crates_are_read() {
        let m = serde_json::json!({
            "workspace_members": ["joypos-id"],
            "packages": [
                { "id": "joypos-id", "name": "joypos", "manifest_path": "/p/joy/crates/joypos/Cargo.toml" },
                { "id": "kernway-server-id", "name": "kernway-server", "manifest_path": "/k/kernway-server/Cargo.toml" }
            ]
        });
        assert_eq!(member_sources(&m), [PathBuf::from("/p/joy/crates/joypos/src")]);
        assert_eq!(member_crates(&m), [("joypos".to_string(), PathBuf::from("/p/joy/crates/joypos/src"))]);
    }
}


