//! The module suite: each module of kernway studio through scenarios a person
//! (or an agent) goes through, in the real app (headless), through the
//! tools those actions use — every scenario with its purpose, its steps
//! (the input) and what each step must give.
//!
//! Scenarios are data: tests/fixtures/modules/<module>/<name>.json —
//!
//! ```text
//! { "module": "db", "title": "…", "needs": ["KERNWAY_POSTGRES_URL"],
//!   "project": { "vault": true, "files": { "data/new.csv": "id,name\n…" } },
//!   "scenarios": [ { "name": "…", "purpose": "…", "steps": [
//!       { "tool": "db_query", "args": { … }, "why": "…",
//!         "expect": ["text the answer contains"], "absent": ["…"],
//!         "error": "text of the error it must fail with",
//!         "file": { "path": "exports/x.csv", "expect": ["…"] } } ] } ] }
//! ```
//!
//! In arguments, `${KERNWAY_POSTGRES_URL.host}` (also .port .user .database)
//! is taken from that URL; its password is never written: the app reads it
//! from `${env:KERNWAY_POSTGRES_URL_PASSWORD}`, which the suite sets. A file
//! whose `needs` are missing is skipped (said so in the report).
//!
//! `"git": true` makes the project a Git repository (one commit, pushed to
//! a bare `origin`) and clones it to `other` — someone else's checkout.
//! Besides tool steps, a step can be what a person does: `"write": {"path",
//! "text"}` (edit a file; `"in": "other"` for the other clone) or `"run":
//! ["git", …]` (a command, in `"in"`: project | other). `"retry": 30` asks a
//! tool again until its `expect` holds (a container getting healthy).
//! `"unlock": true` types the settings' password into the unlock dialog;
//! `"click": "Connect"` clicks a button. `${repo}` is this repository's
//! folder; `"needs_port": "127.0.0.1:2232"` skips the file when nothing
//! listens there; `"config_files": {"agents.json": "…"}` is written into
//! kernway's config folder before it starts; `"needs_containers": [...]` skips it when one is not running. `"save": {"id": "/decision"}` keeps a value of the answer
//! (JSON pointer) as `${id}` for the next steps.
//!
//! `"server": true` starts the suite's own HTTP server (see [`serve`]) and
//! puts its address in `${server.url}` — in arguments and project files.
//!
//! `KERNWAY_MODULE=db` runs one module; `KERNWAY_MODULE_TRACE=1` prints a
//! failing step's whole answer; the report is target/module-suite.md.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use kernway::app::App;
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The project's settings password the suite types to unlock them.
const VAULT_PW: &str = "module suite lantern river";

struct Ui {
    harness: Harness<'static, App>,
    home: PathBuf,
}

impl Ui {
    /// `config`: files written into kernway's config folder before it starts
    /// (`agents.json`…), with `${…}` filled.
    fn start(tag: &str, config: &J, vars: &[(String, String)]) -> Self {
        let home = std::env::temp_dir().join(format!("kw-modules-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let real_tools = real_config().map(|d| d.join("kernway/tools"));
        // SAFETY: one test in this file; nothing else reads the environment meanwhile.
        unsafe {
            for k in ["HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME"] {
                std::env::set_var(k, &home);
            }
            std::env::set_var("KERNWAY_KEYCHAIN", home.join("keychain"));
        }
        // Tools kernway already downloaded are used as they are.
        if let (Some(real), Some(cfg)) = (real_tools, kernway::settings::config_dir())
            && real.is_dir()
        {
            let _ = std::fs::create_dir_all(&cfg);
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(&real, cfg.join("tools"));
        }
        if let Some(cfg) = kernway::settings::config_dir() {
            for (name, text) in config.as_object().into_iter().flatten() {
                let _ = std::fs::create_dir_all(&cfg);
                std::fs::write(cfg.join(name), fill(text, vars).as_str().unwrap_or("")).unwrap();
            }
        }
        let harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).allow_missing_glyphs().build_eframe(|cc| App::new(cc, vec![]));
        let mut ui = Self { harness, home };
        ui.harness.run_steps(4);
        ui
    }

    fn frames(&mut self, n: usize) {
        self.harness.run_steps(n);
    }

    /// An MCP tool, answered while the app keeps drawing frames.
    fn tool(&mut self, tool: &str, args: J, secs: u64) -> Result<J, String> {
        let rx = self.harness.state_mut().mcp_call_for_test(tool, args);
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            self.harness.run_steps(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err(format!("{tool}: no answer in {secs} s"))
    }

    /// The project folder, opened; its settings created and unlocked by
    /// typing the password into the unlock dialog, as a person does.
    fn open_project(&mut self, project: &J, vars: &[(String, String)]) -> PathBuf {
        let dir = self.home.join("project");
        std::fs::create_dir_all(dir.join(".kernway")).unwrap();
        for (path, text) in project["files"].as_object().into_iter().flatten() {
            let p = dir.join(path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, fill(text, vars).as_str().unwrap_or("")).unwrap();
        }
        if project["git"] == true {
            let remote = self.home.join("remote.git");
            git(&self.home, &["init", "--bare", "-b", "main", remote.to_str().unwrap()]);
            git(&dir, &["init", "-b", "main"]);
            std::fs::write(dir.join(".gitignore"), ".kernway/\n").unwrap();
            git(&dir, &["add", "-A"]);
            git(&dir, &["commit", "-m", "Initial commit"]);
            git(&dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
            git(&dir, &["push", "-u", "origin", "main"]);
            git(&self.home, &["clone", remote.to_str().unwrap(), "other"]);
        }
        if project["vault"] == true {
            kernway::vault::Vault::create(VAULT_PW).unwrap().save(&dir.join(".kernway")).unwrap();
        }
        self.harness.state_mut().open_folder_for_test(dir.clone());
        self.frames(4);
        if project["vault"] == true {
            let f = self.harness.get_by_role(egui::accesskit::Role::PasswordInput);
            f.focus();
            f.type_text(VAULT_PW);
            self.frames(2);
            self.harness.get_by_label("Unlock").click();
            self.frames(4);
        }
        dir
    }
}

/// Run git in `dir` with the suite's own identity (no signing, no hooks).
fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(["-c", "user.name=Suite", "-c", "user.email=suite@example.com", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "Suite")
        .env("GIT_AUTHOR_EMAIL", "suite@example.com")
        .env("GIT_COMMITTER_NAME", "Suite")
        .env("GIT_COMMITTER_EMAIL", "suite@example.com")
        .output()
        .expect("git");
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// The person's real config folder (before HOME is pointed elsewhere).
fn real_config() -> Option<PathBuf> {
    static REAL: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    REAL.get_or_init(kernway::settings::config_dir).as_ref().map(|d| d.parent().map(Path::to_path_buf).unwrap_or(d.clone()))
}

/// `scheme://user:pw@host:port/database` → its parts.
fn url_parts(url: &str) -> [(&'static str, String); 5] {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (creds, host) = rest.rsplit_once('@').unwrap_or(("", rest));
    let (user, pw) = creds.split_once(':').unwrap_or((creds, ""));
    let (hostport, db) = host.split_once('/').unwrap_or((host, ""));
    let (h, port) = hostport.rsplit_once(':').unwrap_or((hostport, ""));
    [("host", h.into()), ("port", port.into()), ("user", user.into()), ("database", db.into()), ("password", pw.into())]
}

/// `${ENV.part}` / `${name}` in every string of `v` (a whole-string one holding
/// a whole number becomes that number).
fn fill(v: &J, vars: &[(String, String)]) -> J {
    match v {
        J::String(s) => {
            let mut out = s.clone();
            for (k, val) in vars {
                out = out.replace(&format!("${{{k}}}"), val);
            }
            // A whole-string `${x}` holding a whole number is that number (a
            // port, a terminal's id).
            let whole = s.starts_with("${") && s.ends_with('}') && s.matches("${").count() == 1;
            if whole
                && out != *s
                && let Ok(n) = out.parse::<u64>()
            {
                return json!(n);
            }
            J::String(out)
        }
        J::Array(a) => J::Array(a.iter().map(|x| fill(x, vars)).collect()),
        J::Object(m) => J::Object(m.iter().map(|(k, x)| (k.clone(), fill(x, vars))).collect()),
        other => other.clone(),
    }
}

/// The suite's HTTP server (HTTP/1.1, one request per connection), started
/// once; its base URL. What it answers is fixed, so a scenario knows what to
/// expect:
///
/// * `POST /api/orders` → 201, `{"id": 1004, "received": <body>}`, `Location`
/// * `GET /api/orders/1004` → 200, an order with one line (KB-01), total 1290.5
/// * `GET /api/orders/<other>` → 404 `{"error": "no order"}`
/// * `GET /api/me` → 200 `{"user": "ann"}` with `Authorization: Bearer s3cret`, else 401
/// * `GET /api/ping` → 200 `pong` (text) · `GET /text` → 200 `hello`
/// * `GET /slow` → 200 after 1.5 s
/// * anything else → 200, the request as JSON: method, path, query, headers, body
fn serve() -> String {
    use std::io::{BufRead, BufReader, Read, Write};
    static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    URL.get_or_init(|| {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut r = BufReader::new(c.try_clone().unwrap());
                    let mut line = String::new();
                    if r.read_line(&mut line).is_err() {
                        return;
                    }
                    let mut parts = line.split_whitespace();
                    let (method, target) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("/").to_string());
                    let mut headers = serde_json::Map::new();
                    let mut len = 0usize;
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                            break;
                        }
                        if let Some((k, v)) = h.trim_end().split_once(':') {
                            let k = k.trim().to_ascii_lowercase();
                            if k == "content-length" {
                                len = v.trim().parse().unwrap_or(0);
                            }
                            headers.insert(k, json!(v.trim()));
                        }
                    }
                    let mut body = vec![0u8; len];
                    let _ = r.read_exact(&mut body);
                    let body = String::from_utf8_lossy(&body).to_string();
                    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                    let auth = headers.get("authorization").and_then(|v| v.as_str()).unwrap_or("");
                    let (status, ctype, text, extra) = match (method.as_str(), path) {
                        ("POST", "/api/orders") => (201, "application/json", json!({ "id": 1004, "received": serde_json::from_str::<J>(&body).unwrap_or(json!(body)) }).to_string(), "Location: /api/orders/1004\r\n"),
                        ("GET", "/api/orders/1004") => (200, "application/json", json!({ "id": 1004, "total": 1290.5, "status": "NEW", "lines": [{ "sku": "KB-01", "qty": 1 }] }).to_string(), ""),
                        ("GET", p) if p.starts_with("/api/orders/") => (404, "application/json", json!({ "error": "no order" }).to_string(), ""),
                        ("GET", "/api/me") if auth == "Bearer s3cret" => (200, "application/json", json!({ "user": "ann" }).to_string(), ""),
                        ("GET", "/api/me") => (401, "application/json", json!({ "error": "who are you?" }).to_string(), ""),
                        ("GET", "/api/ping") => (200, "text/plain", "pong".to_string(), ""),
                        ("GET", "/text") => (200, "text/plain; charset=utf-8", "hello".to_string(), ""),
                        ("GET", "/slow") => {
                            std::thread::sleep(Duration::from_millis(1500));
                            (200, "text/plain", "late".to_string(), "")
                        }
                        _ => (200, "application/json", json!({ "method": method, "path": path, "query": query, "headers": headers, "body": body }).to_string(), ""),
                    };
                    let reason = match status {
                        200 => "OK",
                        201 => "Created",
                        401 => "Unauthorized",
                        _ => "Not Found",
                    };
                    let mut c = c;
                    let _ = write!(c, "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{text}", text.len());
                });
            }
        });
        url
    })
    .clone()
}

struct StepRow {
    scenario: String,
    purpose: String,
    step: String,
    expect: String,
    seen: String,
    ok: bool,
}

fn esc(t: &str) -> String {
    t.replace('|', "\\|").replace('\n', " ")
}

fn clip(t: &str, n: usize) -> String {
    if t.chars().count() > n { format!("{}…", t.chars().take(n).collect::<String>()) } else { t.to_string() }
}

/// One scenario file in a fresh app: its rows.
fn run_file(path: &Path) -> Result<(String, Vec<StepRow>), String> {
    let doc: J = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let title = doc["title"].as_str().unwrap_or("").to_string();
    let mut vars = vec![];
    for n in doc["needs"].as_array().into_iter().flatten().filter_map(|n| n.as_str()) {
        let url = std::env::var(n).map_err(|_| format!("{n} not set"))?;
        for (k, v) in url_parts(&url) {
            if k == "password" {
                // SAFETY: set before the app reads it; one test in this file.
                unsafe { std::env::set_var(format!("{n}_PASSWORD"), &v) };
            } else {
                vars.push((format!("{n}.{k}"), v));
            }
        }
    }
    if doc["server"] == true {
        let url = serve();
        vars.push(("server.port".into(), url.rsplit(':').next().unwrap_or("").to_string()));
        vars.push(("server.url".into(), url));
    }
    // Containers the scenarios need (tunnel-docker.sh's): skipped when not running.
    for c in doc["needs_containers"].as_array().into_iter().flatten().filter_map(|c| c.as_str()) {
        let up = std::process::Command::new("docker").args(["inspect", "-f", "{{.State.Running}}", c]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "true");
        if !up {
            return Err(format!("container {c} is not running (tests/support/tunnel-docker.sh up)"));
        }
    }
    // A server the scenarios need (the SSH container…): skipped without it.
    if let Some(addr) = doc["needs_port"].as_str()
        && std::net::TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_secs(2)).is_err()
    {
        return Err(format!("nothing listens on {addr}"));
    }
    vars.push(("repo".into(), env!("CARGO_MANIFEST_DIR").into()));
    let tag = path.file_stem().unwrap().to_string_lossy().to_string();
    let mut ui = Ui::start(&tag, &doc["config_files"], &vars);
    let project = ui.open_project(&doc["project"], &vars);
    vars.push(("project".into(), project.display().to_string()));
    let mut rows = vec![];
    for sc in doc["scenarios"].as_array().into_iter().flatten() {
        let name = sc["name"].as_str().unwrap_or("?").to_string();
        let purpose = sc["purpose"].as_str().unwrap_or("").to_string();
        for st in sc["steps"].as_array().into_iter().flatten() {
            // What a person does between tool calls.
            let place = if st["in"] == "other" { ui.home.join("other") } else { project.clone() };
            if let Some(w) = st.get("write") {
                let p = place.join(w["path"].as_str().unwrap());
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, w["text"].as_str().unwrap_or("")).unwrap();
                ui.frames(2);
                continue;
            }
            // The person clicks a button (a dialog's Connect…).
            if let Some(label) = st["click"].as_str() {
                ui.frames(3);
                match ui.harness.query_all_by_label(label).next() {
                    Some(b) => b.click(),
                    None => {
                        rows.push(StepRow { scenario: name.clone(), purpose: purpose.clone(), step: format!("click {label}"), expect: format!("a {label} button"), seen: format!("✗ no {label} button"), ok: false });
                        continue;
                    }
                }
                ui.frames(4);
                continue;
            }
            // The person types the master password into the unlock dialog.
            if st["unlock"] == true {
                let f = ui.harness.get_by_role(egui::accesskit::Role::PasswordInput);
                f.focus();
                f.type_text(VAULT_PW);
                ui.frames(2);
                ui.harness.get_by_label("Unlock").click();
                ui.frames(4);
                continue;
            }
            if let Some(cmd) = st["run"].as_array() {
                let prog = cmd.first().and_then(|a| a.as_str()).unwrap_or("");
                let args: Vec<&str> = cmd.iter().skip(1).filter_map(|a| a.as_str()).collect();
                let out = if prog == "git" {
                    git(&place, &args)
                } else {
                    std::process::Command::new(prog).args(&args).current_dir(&place).output().map(|o| format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))).unwrap_or_else(|e| e.to_string())
                };
                if std::env::var_os("KERNWAY_MODULE_TRACE").is_some() {
                    eprintln!("$ {prog} {} → {}", args.join(" "), out.trim());
                }
                ui.frames(2);
                // A command whose output proves something (a reply through a tunnel).
                if st.get("expect").is_some() || st.get("absent").is_some() {
                    let mut bad = vec![];
                    let mut expect = vec![];
                    for w in st["expect"].as_array().into_iter().flatten().filter_map(|w| w.as_str()) {
                        expect.push(format!("prints {w}"));
                        if !out.contains(w) {
                            bad.push(format!("lacks {w:?}"));
                        }
                    }
                    for w in st["absent"].as_array().into_iter().flatten().filter_map(|w| w.as_str()) {
                        expect.push(format!("not {w}"));
                        if out.contains(w) {
                            bad.push(format!("has {w:?}"));
                        }
                    }
                    let ok = bad.is_empty();
                    let cmd: Vec<String> = cmd.iter().filter_map(|a| a.as_str().map(String::from)).collect();
                    let step = format!("{} — $ {}", st["why"].as_str().unwrap_or(""), clip(&cmd.join(" "), 160));
                    let seen = if ok { clip(out.trim(), 160) } else { format!("✗ {} — {}", bad.join("; "), clip(out.trim(), 300)) };
                    rows.push(StepRow { scenario: name.clone(), purpose: purpose.clone(), step, expect: expect.join("; "), seen, ok });
                }
                continue;
            }
            let tool = st["tool"].as_str().expect("tool");
            let args = fill(st.get("args").unwrap_or(&json!({})), &vars);
            let secs = st["timeout"].as_u64().unwrap_or(120);
            // `retry`: asked again (every half second, for up to that many
            // seconds) until every `expect` is there — a container getting healthy.
            let wants: Vec<String> = st["expect"].as_array().into_iter().flatten().filter_map(|w| w.as_str()).map(|w| fill(&json!(w), &vars).as_str().unwrap_or(w).to_string()).collect();
            let until = Instant::now() + Duration::from_secs(st["retry"].as_u64().unwrap_or(0));
            let mut got = ui.tool(tool, args.clone(), secs);
            while Instant::now() < until && !got.as_ref().is_ok_and(|v| wants.iter().all(|w| v.to_string().contains(w.as_str()))) {
                std::thread::sleep(Duration::from_millis(500));
                ui.frames(2);
                got = ui.tool(tool, args.clone(), secs);
            }
            let mut expect = vec![];
            let mut bad = vec![];
            let text = match &got {
                Ok(v) => v.to_string(),
                Err(e) => e.clone(),
            };
            match (st["error"].as_str(), &got) {
                (Some(w), Err(e)) => {
                    expect.push(format!("fails: {w}"));
                    if !e.to_lowercase().contains(&w.to_lowercase()) {
                        bad.push(format!("failed otherwise: {e}"));
                    }
                }
                (Some(w), Ok(_)) => {
                    expect.push(format!("fails: {w}"));
                    bad.push("did not fail".into());
                }
                (None, Err(e)) => bad.push(format!("error: {e}")),
                (None, Ok(_)) => {}
            }
            for w in st["expect"].as_array().into_iter().flatten().filter_map(|w| w.as_str()) {
                let w = fill(&json!(w), &vars).as_str().unwrap_or(w).to_string();
                expect.push(format!("has {w}"));
                if !text.contains(&w) {
                    bad.push(format!("lacks {w:?}"));
                }
            }
            for w in st["absent"].as_array().into_iter().flatten().filter_map(|w| w.as_str()) {
                let w = fill(&json!(w), &vars).as_str().unwrap_or(w).to_string();
                expect.push(format!("not {w}"));
                if text.contains(&w) {
                    bad.push(format!("has {w:?}"));
                }
            }
            if let Some(f) = st.get("file") {
                let p = project.join(f["path"].as_str().unwrap());
                // Binary files too (a SQLite database): their text parts.
                let body = std::fs::read(&p).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
                expect.push(format!("writes {}", f["path"].as_str().unwrap()));
                if !p.exists() {
                    bad.push(format!("no file {}", p.display()));
                }
                for w in f["expect"].as_array().into_iter().flatten().filter_map(|w| w.as_str()) {
                    expect.push(format!("file has {w}"));
                    if !body.contains(w) {
                        bad.push(format!("file lacks {w:?}: {}", clip(&body, 200)));
                    }
                }
            }
            // `save`: values of the answer for later steps (${name}), by JSON pointer.
            if let (Some(save), Ok(v)) = (st["save"].as_object(), &got) {
                for (n, ptr) in save {
                    let x = v.pointer(ptr.as_str().unwrap_or("")).map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()));
                    match x {
                        Some(x) => vars.push((n.clone(), x)),
                        None => bad.push(format!("nothing at {ptr} to save as {n}")),
                    }
                }
            }
            let why = st["why"].as_str().unwrap_or("");
            let step = format!("{why} — `{tool}` {}", clip(&args.to_string(), 160));
            let ok = bad.is_empty();
            if !ok && std::env::var_os("KERNWAY_MODULE_TRACE").is_some() {
                eprintln!("--- {name} / {tool}: {text}");
            }
            let seen = if ok { clip(&text, 160) } else { format!("✗ {} — {}", bad.join("; "), clip(&text, 300)) };
            rows.push(StepRow { scenario: name.clone(), purpose: purpose.clone(), step, expect: expect.join("; "), seen, ok });
        }
    }
    Ok((format!("{} — {title}", doc["module"].as_str().unwrap_or("?")), rows))
}

#[test]
fn every_module_through_its_scenarios() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/modules");
    let only = std::env::var("KERNWAY_MODULE").ok();
    let mut files: Vec<PathBuf> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .filter(|m| only.as_deref().is_none_or(|o| o.split(',').any(|o| m.file_name().to_string_lossy() == o)))
        .flat_map(|m| std::fs::read_dir(m.path()).into_iter().flatten().flatten().map(|f| f.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    let mut md = String::from("# Module suite\n\nEach module through its scenarios in the real app (tests/module_suite.rs).\n");
    let mut failed = 0;
    for f in &files {
        match run_file(f) {
            Err(why) => {
                md.push_str(&format!("\n## {} — skipped ({why})\n", f.file_stem().unwrap().to_string_lossy()));
                eprintln!("skip {}: {why}", f.display());
            }
            Ok((title, rows)) => {
                let ok = rows.iter().filter(|r| r.ok).count();
                md.push_str(&format!("\n## {title} ({ok}/{} steps)\n\n| | Scenario | Purpose | Step | Expected | Seen |\n|:-:|---|---|---|---|---|\n", rows.len()));
                let mut last = String::new();
                for r in &rows {
                    let (sc, pu) = if r.scenario == last { (String::new(), String::new()) } else { (r.scenario.clone(), r.purpose.clone()) };
                    last = r.scenario.clone();
                    md.push_str(&format!("| {} | {} | {} | {} | {} | {} |\n", if r.ok { "✓" } else { "✗" }, esc(&sc), esc(&pu), esc(&r.step), esc(&r.expect), esc(&r.seen)));
                    if !r.ok {
                        failed += 1;
                        eprintln!("✗ {title} / {}: {} → {}", r.scenario, r.step, r.seen);
                    }
                }
            }
        }
    }
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/module-suite.md");
    std::fs::write(&out, &md).unwrap();
    assert_eq!(failed, 0, "{failed} steps failed — see {}", out.display());
}
