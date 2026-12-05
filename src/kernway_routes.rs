//! A Kernway app's endpoints, as Spring's Mappings view lists them: every
//! route its code declares (`.get("/path", handler)`, `.post(…)`, … on the
//! `KernwayApp` builder or the app), with the access its `HttpSecurity` policy
//! gives that path (`permit_all`, `has_role`, `has_any_role`, `authenticated`,
//! `deny_all`, `request(method, …)`, then `any_request`) — first match wins,
//! with kernway-server's Ant patterns (`/a/**`, `/a/*`).
//!
//! Read from the sources of the Cargo workspace's own crates (test code left
//! out). A route whose path is computed (`.get(&path, …)`) is listed with the
//! expression.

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
    pub file: PathBuf,
    /// 0-based.
    pub line: usize,
}

/// One rule of the security policy.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    /// `None`: any method.
    pub method: Option<String>,
    pub pattern: String,
    /// `public`, `login`, `role ADMIN`, `roles OWNER, PLATFORM_ADMIN`, `authority PAID`, `denied`.
    pub access: String,
    pub file: PathBuf,
    pub line: usize,
}

/// What the scan found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Endpoints {
    pub routes: Vec<Route>,
    pub rules: Vec<Rule>,
    /// `any_request(…)`: the access of a path no rule names (kernway-server's default: `login`).
    pub fallback: Option<String>,
}

impl Endpoints {
    /// The access a request gets: the first rule matching it, else the fallback.
    /// `(access, the rule's pattern)` — no pattern for the fallback.
    pub fn access(&self, method: &str, path: &str) -> (String, Option<String>) {
        for r in &self.rules {
            if r.method.as_deref().is_some_and(|m| !m.eq_ignore_ascii_case(method)) {
                continue;
            }
            if path_matches(&r.pattern, path) {
                return (r.access.clone(), Some(r.pattern.clone()));
            }
        }
        (self.fallback.clone().unwrap_or_else(|| "login".into()), None)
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
    let mut s = lines[n][at..].to_string();
    for l in lines.iter().skip(n + 1).take(4) {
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

/// The routes and security rules of one source file.
pub fn scan_file(file: &Path, text: &str, out: &mut Endpoints) {
    let lines: Vec<&str> = text.lines().collect();
    let test = test_lines(&lines);
    for (n, line) in lines.iter().enumerate() {
        if test[n] || line.trim_start().starts_with("//") {
            continue;
        }
        // `.get(` / `app.post(` …: a route when its first argument is a path.
        for m in METHODS {
            let pat = format!(".{m}(");
            let mut from = 0;
            while let Some(i) = line[from..].find(&pat) {
                let at = from + i + pat.len() - 1;
                from = at + 1;
                let args = split_args(&call_args(&lines, n, at));
                let Some(first) = args.first() else { continue };
                if args.len() < 2 {
                    continue;
                }
                let lit = literals(first).first().map(|(_, s)| s.to_string()).filter(|_| first.starts_with('"'));
                let (path, computed) = match lit {
                    Some(p) if p.starts_with('/') => (p, false),
                    Some(_) => continue,
                    // A path held in a variable: only when the call looks like a route (a handler after it).
                    None if handler_of(&args[1]) == "closure" && !first.contains('"') => (first.clone(), true),
                    None => continue,
                };
                out.routes.push(Route { method: m.to_ascii_uppercase(), path, computed, handler: handler_of(&args[1]), file: file.to_path_buf(), line: n });
            }
        }
        // HttpSecurity rules.
        let rule = |name: &str| line.find(&format!(".{name}(")).map(|i| i + name.len() + 1);
        let mut push = |method: Option<String>, pattern: String, access: String| {
            out.rules.push(Rule { method, pattern, access, file: file.to_path_buf(), line: n });
        };
        let first_lit = |args: &[String], i: usize| args.get(i).and_then(|a| literals(a).first().map(|(_, s)| s.to_string()));
        if let Some(at) = rule("permit_all") {
            if let Some(p) = first_lit(&split_args(&call_args(&lines, n, at)), 0) {
                push(None, p, "public".into());
            }
        } else if let Some(at) = rule("authenticated") {
            if let Some(p) = first_lit(&split_args(&call_args(&lines, n, at)), 0) {
                push(None, p, "login".into());
            }
        } else if let Some(at) = rule("deny_all") {
            if let Some(p) = first_lit(&split_args(&call_args(&lines, n, at)), 0) {
                push(None, p, "denied".into());
            }
        } else if let Some(at) = rule("has_role").or_else(|| rule("has_authority")) {
            let kind = if line.contains(".has_role(") { "role" } else { "authority" };
            let a = split_args(&call_args(&lines, n, at));
            if let (Some(p), Some(r)) = (first_lit(&a, 0), first_lit(&a, 1)) {
                push(None, p, format!("{kind} {r}"));
            }
        } else if let Some(at) = rule("has_any_role").or_else(|| rule("has_any_authority")) {
            let kind = if line.contains(".has_any_role(") { "roles" } else { "authorities" };
            let a = split_args(&call_args(&lines, n, at));
            if let (Some(p), Some(r)) = (first_lit(&a, 0), a.get(1)) {
                push(None, p, format!("{kind} {}", roles(r, text)));
            }
        } else if let Some(at) = rule("request") {
            let a = split_args(&call_args(&lines, n, at));
            if let (Some(m), Some(p), Some(acc)) = (first_lit(&a, 0), first_lit(&a, 1), a.get(2)) {
                push(Some(m.to_ascii_uppercase()), p, access_word(acc, text));
            }
        } else if let Some(at) = rule("any_request") {
            let a = split_args(&call_args(&lines, n, at));
            if let Some(acc) = a.first() {
                out.fallback = Some(access_word(acc, text));
            }
        }
    }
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
    let dirs = out.ok().and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok()).map(|m| member_sources(&m)).unwrap_or_else(|| vec![root.join("src")]);
    let mut e = Endpoints::default();
    for d in dirs {
        let mut files = vec![];
        sources(&d, &mut files);
        files.sort();
        for f in files {
            if let Ok(t) = std::fs::read_to_string(&f) {
                scan_file(&f, &t, &mut e);
            }
        }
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
        .post("/api/orders", orders::create);
    app.get(&one, move |req: Request, _s: &RequestScope| async move { get(req).await });
    let h = headers.get("content-type");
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

    #[test]
    fn routes_are_read_with_their_method_handler_and_line() {
        let e = scanned();
        let r: Vec<(String, String, String)> = e.routes.iter().map(|r| (r.method.clone(), r.path.clone(), r.handler.clone())).collect();
        assert_eq!(
            r,
            [
                ("GET", "/health", "closure"),
                ("POST", "/api/login", "closure"),
                ("GET", "/api/admin/users/{id}", "admin::user"),
                ("PUT", "/api/staff/{id}", "staff::update"),
                ("POST", "/api/orders", "orders::create"),
                ("GET", "&one", "closure"),
            ]
            .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
        );
        assert_eq!(e.routes[0].line, 20);
        assert_eq!(e.routes[2].line, 28, "after a handler block longer than the lines looked at");
        assert!(e.routes[5].computed && !e.routes[0].computed);
    }

    #[test]
    fn each_route_gets_the_access_of_the_first_rule_matching_it() {
        let e = scanned();
        assert_eq!(e.access("GET", "/health"), ("public".to_string(), Some("/health".to_string())));
        assert_eq!(e.access("GET", "/media/a/b.png").0, "public");
        assert_eq!(e.access("GET", "/api/admin/users/{id}").0, "roles MANAGER, OWNER", "a constant's roles");
        assert_eq!(e.access("PUT", "/api/staff/{id}").0, "roles STAFF");
        assert_eq!(e.access("GET", "/api/staff/a/b").0, "login", "/* is one segment");
        assert_eq!(e.access("POST", "/api/orders").0, "role CASHIER", "a method-aware rule");
        assert_eq!(e.access("GET", "/api/orders"), ("login".to_string(), None), "not for GET: the fallback");
        assert_eq!(e.access("GET", "/internal/x").0, "denied");
        assert_eq!(e.access("GET", "/api/console").0, "role PLATFORM_ADMIN", "/a/** takes /a itself");
        // any_request's access is what a path no rule names gets.
        let mut d = Endpoints::default();
        scan_file(Path::new("/p/src/s.rs"), "    .permit_all(\"/a\")\n    .any_request(Access::DenyAll)\n", &mut d);
        assert_eq!(d.access("GET", "/b"), ("denied".to_string(), None));
        assert_eq!(d.access("GET", "/a").0, "public");
        // Without any_request: kernway-server's default, a login.
        assert_eq!(Endpoints::default().access("GET", "/x").0, "login");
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
                { "id": "joypos-id", "manifest_path": "/p/joy/crates/joypos/Cargo.toml" },
                { "id": "kernway-server-id", "manifest_path": "/k/kernway-server/Cargo.toml" }
            ]
        });
        assert_eq!(member_sources(&m), [PathBuf::from("/p/joy/crates/joypos/src")]);
    }
}

