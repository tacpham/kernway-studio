//! Same generic DAP client, other languages. Each test runs only when its
//! adapter is installed, otherwise it prints how to enable it and passes:
//!   C#     : netcoredbg on PATH or KERNWAY_NETCOREDBG=/path/to/netcoredbg (+ dotnet SDK)
//!   Python : `python3 -m pip install debugpy` (or KERNWAY_PYTHON=/path/to/python)
//!   Swift  : swift + lldb-dap (Xcode or the Command Line Tools on macOS)
//!   Node   : node on PATH (22.18+ for the TypeScript test); js-debug is downloaded into kernway's tools store

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use kernway::dap::config::{DebugConfig, Origin, VarContext};
use kernway::dap::providers;
use kernway::dap::session::{self, StartOptions, Update, VarNode};
use serde_json::{Value as J, json};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Start `cfg` through the provider registry, break at `file:line`, return the locals.
fn run_to_breakpoint(cfg: J, file: PathBuf, line: u32) -> (Vec<VarNode>, i64) {
    let cfg = DebugConfig::new(cfg, Origin::Builtin);
    let p = providers::provider_for(&cfg).expect("provider");
    let cx = VarContext { workspace: Some(root()), file: Some(file.clone()) };
    let resolved = DebugConfig::new(p.complete_args(kernway::dap::config::substitute(&cfg.raw, &cx), &cx), Origin::Builtin);
    let spec = p.adapter(&resolved).expect("adapter");
    let (tx, rx) = mpsc::channel();
    let h = session::start(
        StartOptions { config: resolved, spec, breakpoints: vec![(file, vec![kernway::dap::session::SourceBp::at(1, line)])], exception_filters: None, probes: vec![], prepare: vec![] },
        tx,
        || {},
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut line_hit = 0;
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Update::Output { text, .. }) => eprintln!("[out] {text}"),
            Ok(Update::Disconnected(why)) => panic!("disconnected: {why}"),
            Ok(Update::Paused { frames, .. }) => line_hit = frames[0].line,
            Ok(Update::Variables { vars, .. }) => {
                h.send(session::Command::Disconnect);
                return (vars, line_hit);
            }
            Ok(_) => {}
            Err(_) => panic!("timed out"),
        }
    }
}

#[test]
fn python_debugpy() {
    let py = std::env::var("KERNWAY_PYTHON").unwrap_or_else(|_| "python3".into());
    let ok = Command::new(&py).args(["-c", "import debugpy"]).output().map(|o| o.status.success()).unwrap_or(false);
    if !ok {
        eprintln!("debugpy not installed — skipping (python3 -m pip install debugpy)");
        return;
    }
    let file = root().join("tests/fixtures/python/app.py");
    let (vars, line) = run_to_breakpoint(
        json!({ "name": "py", "type": "debugpy", "request": "launch", "program": "${file}", "python": py, "justMyCode": true }),
        file,
        5,
    );
    assert_eq!(line, 5);
    assert_eq!(vars.iter().find(|v| v.name == "s").map(|v| v.value.as_str()), Some("60"), "{vars:?}");
}

#[test]
fn csharp_netcoredbg() {
    // adapter() no longer fails without netcoredbg (it is downloaded in the
    // prepare step), so check for an installed copy directly.
    if providers::dotnet::netcoredbg().is_none() {
        eprintln!("netcoredbg not found — skipping (set KERNWAY_NETCOREDBG or put it on PATH)");
        return;
    }
    let Ok(ver) = Command::new("dotnet").arg("--version").output() else {
        eprintln!("dotnet SDK not found — skipping");
        return;
    };
    let major = String::from_utf8_lossy(&ver.stdout).split('.').next().unwrap_or("8").trim().to_string();
    let tfm = format!("net{major}.0");
    let dir = root().join("target/csharp-fixture");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("App.csproj"),
        format!(
            r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>{tfm}</TargetFramework><DebugType>portable</DebugType><ImplicitUsings>enable</ImplicitUsings></PropertyGroup></Project>"#
        ),
    )
    .unwrap();
    let src = dir.join("Program.cs");
    std::fs::copy(root().join("tests/fixtures/csharp/Program.cs"), &src).unwrap();
    let st = Command::new("dotnet").args(["build", "-c", "Debug", "-nologo", "-v", "q"]).current_dir(&dir).status().unwrap();
    assert!(st.success(), "dotnet build failed");
    let dll = dir.join(format!("bin/Debug/{tfm}/App.dll"));
    let (vars, line) = run_to_breakpoint(
        json!({ "name": "cs", "type": "coreclr", "request": "launch", "program": dll, "cwd": dir, "stopAtEntry": false }),
        src,
        4,
    );
    assert_eq!(line, 4);
    assert_eq!(vars.iter().find(|v| v.name == "s").map(|v| v.value.as_str()), Some("60"), "{vars:?}");
}

/// Run `cfg` with a breakpoint through the `Debugger` controller (child
/// sessions included); returns the paused frame and the session names seen.
fn debug_node(cfg: J, ws: PathBuf, file: PathBuf, line0: usize) -> (kernway::modules::debug::controller::Debugger, Vec<String>) {
    providers::node::install(&|l| eprintln!("{l}")).expect("js-debug install");
    let mut d = kernway::modules::debug::controller::Debugger::default();
    let idx = d.select_or_add(cfg);
    d.add_breakpoint(&file, line0);
    d.start(idx, Some(ws), Some(file.clone()), || {}).expect("start");
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut seen = vec![];
    loop {
        assert!(Instant::now() < deadline, "timed out; sessions {seen:?}");
        for e in d.poll() {
            if let kernway::modules::debug::controller::Event::Output { text, .. } = e {
                eprintln!("[out] {text}");
            }
        }
        for s in d.sessions() {
            if !seen.contains(&s.name) {
                seen.push(s.name);
            }
        }
        if d.state == kernway::modules::debug::controller::State::Paused && !d.vars.roots.is_empty() {
            return (d, seen);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn node_ts() -> bool {
    Command::new("node").args(["-e", "process.exit(process.features.typescript ? 0 : 1)"]).status().is_ok_and(|s| s.success())
}

/// `npm test` → `node --test` → one process per test file: the breakpoint in
/// the code under test stops in a grandchild session.
#[test]
fn typescript_npm_test_nested_processes() {
    if !node_ts() {
        eprintln!("Node.js 22.18+ not found — skipping");
        return;
    }
    let ws = root().join("samples/coverage/typescript");
    let file = ws.join("src/pricing.ts");
    let (mut d, seen) = debug_node(json!({ "name": "npm test", "type": "node", "request": "launch", "runtimeExecutable": "npm", "runtimeArgs": ["run-script", "test"] }), ws, file.clone(), 15);
    assert_eq!((d.frames[0].path.as_deref(), d.frames[0].line), (Some(file.as_path()), 16), "sessions {seen:?}");
    let total = d.vars.roots.iter().find(|(_, v)| v.name == "total").map(|(_, v)| v.value.clone());
    assert_eq!(total.as_deref(), Some("10000"), "before the discount");
    assert_eq!(kernway::modules::debug::controller::frame_label(&d.frames[0]), ("lineTotal:16".into(), "pricing.ts".into()), "IntelliJ-style frame label");
    // Stop on the focused (grandchild) session stops the whole run: npm, its
    // children and the js-debug server.
    d.stop();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !d.sessions().is_empty() {
        assert!(Instant::now() < deadline, "sessions still running: {:?}", d.sessions().iter().map(|s| &s.name).collect::<Vec<_>>());
        d.poll();
        std::thread::sleep(Duration::from_millis(20));
    }
    kernway::dap::transport::shutdown_adapters(Duration::from_secs(5));
}

/// TypeScript on Node through js-debug: the breakpoint is hit in the child
/// session js-debug asks for (`startDebugging`), driven by the same
/// `Debugger` controller as the UI.
#[test]
fn typescript_node_js_debug() {
    let ts = Command::new("node").args(["-e", "process.exit(process.features.typescript ? 0 : 1)"]).status().is_ok_and(|s| s.success());
    if !ts {
        eprintln!("Node.js 22.18+ not found — skipping");
        return;
    }
    let script = providers::node::install(&|l| eprintln!("{l}")).expect("js-debug install");
    assert!(script.is_file());
    let file = root().join("tests/fixtures/node/app.ts");
    let mut d = kernway::modules::debug::controller::Debugger::default();
    let idx = d.select_or_add(json!({ "name": "ts", "type": "node", "request": "launch", "program": "${file}" }));
    d.add_breakpoint(&file, 4); // 0-based: line 5, `return total;`
    d.start(idx, Some(root()), Some(file.clone()), || {}).expect("start");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut sessions_seen = vec![];
    loop {
        assert!(Instant::now() < deadline, "timed out; sessions {sessions_seen:?}");
        for e in d.poll() {
            if let kernway::modules::debug::controller::Event::Output { text, .. } = e {
                eprintln!("[out] {text}");
            }
        }
        for s in d.sessions() {
            if !sessions_seen.contains(&s.name) {
                sessions_seen.push(s.name);
            }
        }
        if d.state == kernway::modules::debug::controller::State::Paused && !d.vars.roots.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(sessions_seen.iter().any(|n| n.starts_with("ts › ")), "a child session was started: {sessions_seen:?}");
    let f = &d.frames[0];
    assert_eq!((f.path.as_deref(), f.line), (Some(file.as_path()), 5), "stopped in the .ts file");
    let total = d.vars.roots.iter().find(|(_, v)| v.name == "total").map(|(_, v)| v.value.clone());
    assert_eq!(total.as_deref(), Some("60"), "{:?}", d.vars.roots);
    d.stop_all();
    kernway::dap::transport::shutdown_adapters(Duration::from_secs(5));
}

/// Swift through lldb-dap: the run configuration kernway creates for a
/// package executable (built with `swift build`), stopped in a library target.
#[test]
fn swift_lldb_dap() {
    if Command::new("swift").arg("--version").output().is_err() || Command::new("xcrun").args(["--find", "lldb-dap"]).output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("swift / lldb-dap not found — skipping");
        return;
    }
    // Without Developer Mode macOS asks for a password on every debug start.
    if kernway::dap::providers::lldb::macos_developer_mode() == Some(false) {
        eprintln!("macOS Developer Mode is off (sudo DevToolsSecurity -enable) — skipping");
        return;
    }
    let ws = root().join("samples/coverage/swift");
    let cx = VarContext { workspace: Some(ws.clone()), file: None };
    let detected: Vec<J> = providers::registry().iter().flat_map(|p| p.detect(&cx)).collect();
    let cfg = detected.iter().find(|c| c["name"] == "ShopApp").cloned().unwrap_or_else(|| panic!("ShopApp configuration detected: {detected:?}"));
    assert_eq!(cfg["type"], "swift");
    let st = Command::new("sh").arg("-c").arg(cfg["buildCommand"].as_str().unwrap()).current_dir(&ws).status().unwrap();
    assert!(st.success(), "swift build");
    let mut cfg = cfg;
    cfg["program"] = json!(ws.join(".build/debug/ShopApp"));
    cfg["cwd"] = json!(ws);
    let file = ws.join("Sources/Shop/Pricing.swift");
    let (vars, line) = run_to_breakpoint(cfg, file, 12);
    assert_eq!(line, 12);
    assert_eq!(vars.iter().find(|v| v.name == "total").map(|v| v.value.as_str()), Some("12000"), "{vars:?}");
}

/// Assembly (ARM64, macOS) through lldb-dap: the configuration kernway
/// creates for a make rule, a breakpoint on an instruction, and the
/// general-purpose registers shown in place of locals.
#[test]
fn assembly_lldb_dap() {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) || Command::new("xcrun").args(["--find", "lldb-dap"]).output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("ARM64 macOS with lldb-dap needed — skipping");
        return;
    }
    if kernway::dap::providers::lldb::macos_developer_mode() == Some(false) && std::env::var("KERNWAY_LLDB_PROMPT_OK").is_err() {
        eprintln!("macOS Developer Mode is off (sudo DevToolsSecurity -enable) — skipping");
        return;
    }
    // A copy: the build output stays out of the repository.
    let ws = std::env::temp_dir().join(format!("kw-asm-dbg-{}", std::process::id()));
    std::fs::create_dir_all(&ws).unwrap();
    for f in ["Makefile", "main.s", "pricing.s"] {
        std::fs::copy(root().join("samples/code-nav/asm").join(f), ws.join(f)).unwrap();
    }
    let ws = ws.canonicalize().unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(ws.clone());
    let cx = VarContext { workspace: Some(ws.clone()), file: None };
    let detected: Vec<J> = providers::registry().iter().flat_map(|p| p.detect(&cx)).collect();
    let cfg = detected.iter().find(|c| c["name"] == "shop").cloned().unwrap_or_else(|| panic!("shop configuration detected: {detected:?}"));
    assert_eq!(cfg["buildCommand"], "make shop");
    let st = Command::new("sh").arg("-c").arg(cfg["buildCommand"].as_str().unwrap()).current_dir(&ws).status().unwrap();
    assert!(st.success(), "make shop");
    let mut cfg = cfg;
    cfg["program"] = json!(ws.join("shop"));
    cfg["cwd"] = json!(ws);
    let file = ws.join("pricing.s");
    let line = std::fs::read_to_string(&file).unwrap().lines().position(|l| l.contains("mul     x0, x0, x1")).unwrap() as u32 + 1;
    let (vars, hit) = run_to_breakpoint(cfg, file, line);
    assert_eq!(hit, line as i64);
    // price_of(1): x0 = the item, x1 = 25 (just loaded)
    let reg = |n: &str| vars.iter().find(|v| v.name == n).map(|v| v.value.clone());
    let num = |v: Option<String>| v.and_then(|v| u64::from_str_radix(v.trim_start_matches("0x"), 16).ok());
    assert_eq!(num(reg("x0")), Some(1), "{vars:?}");
    assert_eq!(num(reg("x1")), Some(25), "{vars:?}");
    assert!(vars.iter().any(|v| v.var_ref > 0 && v.name.contains("Floating")), "other register sets stay expandable: {:?}", vars.iter().map(|v| &v.name).collect::<Vec<_>>());
}
