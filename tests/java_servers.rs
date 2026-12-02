//! End-to-end debugging of a servlet on real Java application servers:
//! Apache Tomcat, WildFly (= JBoss EAP upstream) and Payara Server.
//!
//! Each scenario uses the same launch configurations a user picks in kernway:
//! the server is started *by kernway*, a WAR is deployed, and we check
//! 1. a breakpoint in `init()` stops while the server deploys the app (startup);
//! 2. a conditional breakpoint in `doGet` only stops for `name=bob`
//!    (condition uses a local *and* a method call on the server's request object);
//! 3. a logpoint prints without stopping;
//! 4. variables / fields are readable, resuming completes the HTTP request;
//! 5. stopping the debug session shuts the whole server down.
//!
//! The servers are big downloads, so the tests are opt-in: point these at
//! unpacked distributions (each test is skipped when its variable is unset):
//!
//! ```text
//! KERNWAY_TOMCAT_HOME=…/apache-tomcat-11.x  KERNWAY_WILDFLY_HOME=…/wildfly-4x
//! KERNWAY_PAYARA_HOME=…/payara7             KERNWAY_SERVER_JAVA_HOME=<JDK 21>
//! cargo test --test java_servers -- --nocapture --test-threads=1
//! ```
//! The tests modify the server directories (ports, deployed WAR, a test domain).

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use kernway::dap::config::{DebugConfig, Origin, VarContext};
use kernway::dap::session::{self, Command, SourceBp, StartOptions, Update};
use serde_json::{Value as J, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command as Proc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const INIT_LINE: u32 = 16;
const GREETING_LINE: u32 = 23;
const LOG_LINE: u32 = 24;
const CONTEXT: &str = "hello-kw";

fn fixture_src() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/servlet")
}

fn java_home() -> Option<PathBuf> {
    std::env::var_os("KERNWAY_SERVER_JAVA_HOME").or_else(|| std::env::var_os("JAVA_HOME")).map(PathBuf::from)
}

fn find_file(dir: &Path, pred: &dyn Fn(&str) -> bool, depth: usize) -> Option<PathBuf> {
    for e in std::fs::read_dir(dir).ok()?.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_file() && pred(&name) {
            return Some(p);
        }
        if p.is_dir() && depth > 0
            && let Some(f) = find_file(&p, pred, depth - 1)
        {
            return Some(f);
        }
    }
    None
}

/// Compile the servlet against the server's own Servlet API jar and package a WAR.
fn build_war(server_home: &Path, out: &Path) -> PathBuf {
    let api = find_file(server_home, &|n| n.starts_with("jakarta.servlet-api") && n.ends_with(".jar") || n == "servlet-api.jar", 8)
        .expect("Servlet API jar in the server distribution");
    let classes = out.join("war/WEB-INF/classes");
    let _ = std::fs::remove_dir_all(out.join("war"));
    std::fs::create_dir_all(&classes).unwrap();
    let javac = java_home().map(|h| h.join("bin/javac")).unwrap_or_else(|| "javac".into());
    let st = Proc::new(javac)
        .args(["-g", "--release", "17", "-cp"])
        .arg(&api)
        .arg("-d")
        .arg(&classes)
        .arg(fixture_src().join("com/acme/web/HelloServlet.java"))
        .status()
        .unwrap();
    assert!(st.success(), "javac failed");
    let war = out.join(format!("{CONTEXT}.war"));
    let jar = java_home().map(|h| h.join("bin/jar")).unwrap_or_else(|| "jar".into());
    assert!(Proc::new(jar).arg("cf").arg(&war).arg("-C").arg(out.join("war")).arg(".").status().unwrap().success());
    war
}

/// Minimal blocking HTTP GET; `None` while the server is not answering.
fn http_get(port: u16, path: &str, timeout: Duration) -> Option<(u16, String)> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = String::new();
    s.read_to_string(&mut buf).ok()?;
    let code = buf.split_whitespace().nth(1)?.parse().ok()?;
    let body = buf.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    Some((code, body))
}

fn port_open(port: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok()
}

struct Case {
    name: &'static str,
    config: J,
    http_port: u16,
    /// Startup breakpoints need a VM started with `suspend=y`.
    expect_init_stop: bool,
}

fn wait_for<T>(rx: &Receiver<Update>, secs: u64, what: &str, mut f: impl FnMut(&Update) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(u) => {
                if let Update::Output { text, .. } = &u
                    && (std::env::var_os("KW_VERBOSE").is_some() || text.contains("ERROR") || text.contains("[debug]") || text.contains("served ") || text.starts_with('$'))
                {
                    eprint!("    [out] {text}");
                }
                if let Update::Disconnected(why) = &u {
                    panic!("disconnected while waiting for {what}: {why}");
                }
                if let Some(t) = f(&u) {
                    return t;
                }
            }
            Err(_) => panic!("timed out waiting for {what}"),
        }
    }
}

fn run(case: Case) {
    let t0 = Instant::now();
    eprintln!("=== {}", case.name);
    let src = fixture_src().join("com/acme/web/HelloServlet.java");
    let bp = |id, line| SourceBp::at(id, line);
    let mut bps = vec![
        SourceBp { condition: Some("name.equals(\"bob\") && req.getMethod() == \"GET\"".into()), ..bp(2, GREETING_LINE) },
        SourceBp { log_message: Some("served {name} call {calls}".into()), ..bp(3, LOG_LINE) },
    ];
    if case.expect_init_stop {
        bps.push(bp(1, INIT_LINE));
    }
    // Exactly what the UI does on F5: the provider expands the high-level
    // `server` / `serverHome` / `javaHome` keys into command + environment.
    let cfg = DebugConfig::new(case.config, Origin::Builtin);
    let provider = kernway::dap::providers::provider_for(&cfg).expect("java provider");
    let cfg = DebugConfig::new(provider.complete_args(cfg.raw.clone(), &VarContext::default()), Origin::Builtin);
    let (tx, rx) = mpsc::channel();
    let h = session::start(
        StartOptions { config: cfg, spec: kernway::jdwp::adapter::spec(), breakpoints: vec![(src.clone(), bps)], exception_filters: None, probes: vec![], prepare: vec![] },
        tx,
        || {},
    );
    let _stop = StopOnPanic { h: h.clone(), port: case.http_port };

    // 1. startup breakpoint
    if case.expect_init_stop {
        let (frames, thread) = wait_for(&rx, 300, "init() breakpoint", |u| match u {
            Update::Paused { frames, thread, .. } => Some((frames.clone(), thread.clone())),
            _ => None,
        });
        assert_eq!(frames[0].line, INIT_LINE as i64, "[{}] stopped in init()", case.name);
        assert!(frames[0].name.ends_with("HelloServlet.init"), "{}", frames[0].name);
        assert_eq!(frames[0].path.as_deref(), Some(src.as_path()), "frame maps to the local source");
        eprintln!("  ✓ startup: paused in HelloServlet.init():{INIT_LINE} on thread \"{thread}\" ({:.1}s)", t0.elapsed().as_secs_f32());
        h.send(Command::Continue);
    }

    // 2. wait until the app answers; alice must NOT stop (condition false) but is logged
    let port = case.http_port;
    let alice = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            if let Some((200, body)) = http_get(port, &format!("/{CONTEXT}/hello?name=alice"), Duration::from_secs(60)) {
                return body;
            }
            assert!(Instant::now() < deadline, "app never answered on :{port}");
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    let mut redeploys = 0;
    wait_for(&rx, 300, "logpoint for alice", |u| match u {
        Update::Output { text, .. } if text.contains("served alice call 1") => Some(()),
        // A redeploy re-runs init() — e.g. Payara restarts the app recorded in
        // domain.xml, then autodeploy redeploys the newer WAR. Correct: resume.
        Update::Paused { frames, .. } if frames[0].line == INIT_LINE as i64 => {
            redeploys += 1;
            h.send(Command::Continue);
            None
        }
        Update::Paused { frames, .. } => panic!("[{}] stopped for alice at {}:{}", case.name, frames[0].name, frames[0].line),
        _ => None,
    });
    if redeploys > 0 {
        eprintln!("  ✓ init() stopped again {redeploys}× (app redeployed by the server) — resumed");
    }
    let body = alice.join().unwrap();
    assert!(body.contains("Hello alice #1"), "{body}");
    eprintln!("  ✓ conditional breakpoint skipped alice; logpoint printed \"served alice call 1\"; response: {}", body.trim());

    // 3. bob stops at the conditional breakpoint
    let bob = std::thread::spawn(move || http_get(port, &format!("/{CONTEXT}/hello?name=bob"), Duration::from_secs(120)));
    let (frames, thread) = wait_for(&rx, 120, "conditional breakpoint for bob", |u| match u {
        Update::Paused { frames, thread, .. } => Some((frames.clone(), thread.clone())),
        _ => None,
    });
    assert_eq!(frames[0].line, GREETING_LINE as i64);
    assert!(frames[0].name.ends_with("HelloServlet.doGet"));
    let vars = wait_for(&rx, 60, "variables", |u| match u {
        Update::Variables { vars, .. } => Some(vars.clone()),
        _ => None,
    });
    let get = |n: &str| vars.iter().find(|v| v.name == n).map(|v| v.value.clone()).unwrap_or_default();
    assert_eq!(get("name"), "\"bob\"");
    let this = vars.iter().find(|v| v.name == "this").expect("this");
    h.send(Command::Expand { node: 7, var_ref: this.var_ref, start: None, count: None });
    let kids = wait_for(&rx, 60, "fields of this", |u| match u {
        Update::Children { node: 7, children } => Some(children.clone()),
        _ => None,
    });
    let calls = kids.iter().find(|k| k.name == "calls").map(|k| k.value.clone()).unwrap_or_default();
    assert_eq!(calls, "2");
    eprintln!(
        "  ✓ paused for bob in doGet():{GREETING_LINE} on \"{thread}\" ({} frames, top caller {}); name=\"bob\", this.calls=2",
        frames.len(),
        frames.get(1).map(|f| f.name.as_str()).unwrap_or("?")
    );

    // 4. resume → the request completes
    h.send(Command::Continue);
    let resp = bob.join().unwrap().expect("bob's response");
    assert!(resp.1.contains("Hello bob #2"), "{resp:?}");
    eprintln!("  ✓ resumed; response: {}", resp.1.trim());

    // 5. stop debugging → server is shut down
    h.send(Command::Disconnect);
    let deadline = Instant::now() + Duration::from_secs(60);
    while port_open(port) {
        assert!(Instant::now() < deadline, "server still listening on :{port} after Stop");
        std::thread::sleep(Duration::from_millis(500));
    }
    eprintln!("  ✓ Stop shut the server down (port {port} closed) — total {:.1}s", t0.elapsed().as_secs_f32());
}

/// When an assertion fails mid-scenario, still stop the server (the same Stop
/// a user presses) so no server is left running between test runs.
struct StopOnPanic {
    h: session::DebugHandle,
    port: u16,
}

impl Drop for StopOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.h.send(Command::Disconnect);
            let deadline = Instant::now() + Duration::from_secs(30);
            while port_open(self.port) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
}

fn env_home(var: &str) -> Option<PathBuf> {
    let h = PathBuf::from(std::env::var_os(var)?);
    assert!(h.is_dir(), "{var} is not a directory");
    Some(h)
}

fn jdk() -> String {
    java_home().expect("KERNWAY_SERVER_JAVA_HOME or JAVA_HOME").display().to_string()
}

#[test]
fn tomcat() {
    let Some(home) = env_home("KERNWAY_TOMCAT_HOME") else { return eprintln!("KERNWAY_TOMCAT_HOME not set — skipping") };
    let (http, shutdown) = (18090u16, "-1");
    // Ports: HTTP on 18090 (8080 is often taken), shutdown port disabled.
    // Idempotent: works on a pristine server.xml and on one a previous run edited.
    let xml = home.join("conf/server.xml");
    let mut s = std::fs::read_to_string(&xml).unwrap();
    for old in ["8080", "18080", "18090"] {
        s = s.replace(&format!("Connector port=\"{old}\""), &format!("Connector port=\"{http}\""));
    }
    std::fs::write(&xml, s.replace("port=\"8005\"", &format!("port=\"{shutdown}\""))).unwrap();
    let war = build_war(&home, &home.join("temp"));
    std::fs::copy(&war, home.join("webapps").join(war.file_name().unwrap())).unwrap();
    run(Case {
        name: "Apache Tomcat — form config { server: tomcat, serverHome, javaHome }",
        config: json!({
            "name": "Tomcat", "type": "java", "request": "launch",
            "server": "tomcat", "serverHome": home, "javaHome": jdk(), "sourceRoots": [fixture_src()]
        }),
        http_port: http,
        expect_init_stop: true,
    });
}

#[test]
fn wildfly() {
    let Some(home) = env_home("KERNWAY_WILDFLY_HOME") else { return eprintln!("KERNWAY_WILDFLY_HOME not set — skipping") };
    let war = build_war(&home, &home.join("standalone/tmp"));
    std::fs::copy(&war, home.join("standalone/deployments").join(war.file_name().unwrap())).unwrap();
    run(Case {
        name: "WildFly — form config { server: wildfly, serverHome, javaHome, portOffset: 10020 }",
        config: json!({
            "name": "WildFly", "type": "java", "request": "launch",
            "server": "wildfly", "serverHome": home, "javaHome": jdk(), "portOffset": 10020, "sourceRoots": [fixture_src()]
        }),
        http_port: 18100,
        expect_init_stop: true,
    });
}

#[test]
fn payara() {
    let Some(home) = env_home("KERNWAY_PAYARA_HOME") else { return eprintln!("KERNWAY_PAYARA_HOME not set — skipping") };
    let asadmin = home.join("bin/asadmin");
    let domain = "kwtest";
    let jh = jdk();
    let with_java = |c: &mut Proc| {
        c.env("JAVA_HOME", &jh).env("AS_JAVA", &jh);
    };
    // A dedicated domain with all ports shifted to 20000+ (HTTP 20080, debug 20009).
    // Fresh domain every run: an app left registered by a previous run would be
    // started and then *redeployed* by autodeploy, and Payara answers requests
    // that arrive mid-redeploy with "web container has not yet been started".
    if home.join("glassfish/domains").join(domain).is_dir() {
        let mut c = Proc::new(&asadmin);
        c.args(["stop-domain", domain]);
        with_java(&mut c);
        let _ = c.status();
        let mut c = Proc::new(&asadmin);
        c.args(["delete-domain", domain]);
        with_java(&mut c);
        assert!(c.status().unwrap().success(), "delete-domain");
    }
    {
        let mut c = Proc::new(&asadmin);
        c.args(["create-domain", "--portbase", "20000", "--nopassword", domain]);
        with_java(&mut c);
        assert!(c.status().unwrap().success(), "create-domain");
    }
    // "Debug from startup" on Payara: the server opens its own debug port from
    // domain.xml's debug-options; with suspend=y it waits for kernway before
    // deploying anything (equivalent: `asadmin set configs.config.server-config.
    // java-config.debug-options=…suspend=y…`).
    let xml = home.join("glassfish/domains").join(domain).join("config/domain.xml");
    let s = std::fs::read_to_string(&xml).unwrap();
    std::fs::write(&xml, s.replace("server=y,suspend=n,address=20009", "server=y,suspend=y,address=20009")).unwrap();
    let war = build_war(&home, &home.join("glassfish/domains").join(domain));
    let autodeploy = home.join("glassfish/domains").join(domain).join("autodeploy");
    std::fs::create_dir_all(&autodeploy).unwrap(); // created on first start otherwise
    std::fs::copy(&war, autodeploy.join(war.file_name().unwrap())).unwrap();
    run(Case {
        name: "Payara Server — form config { server: payara, serverHome, javaHome, domain } (debug port read from domain.xml)",
        config: json!({
            "name": "Payara", "type": "java", "request": "launch",
            "server": "payara", "serverHome": home, "javaHome": jdk(), "domain": domain, "sourceRoots": [fixture_src()]
        }),
        http_port: 20080,
        expect_init_stop: true,
    });
}
