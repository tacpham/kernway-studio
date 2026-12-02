//! A Python project whose virtual environment has no debugger: kernway finds
//! the project's `.venv`, installs its own copy of debugpy (pip, once, into
//! its tools folder — not into the project), and debugs to a breakpoint.
//! Needs python3 with venv and network access to PyPI; skipped otherwise.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use kernway::dap::config::{DebugConfig, Origin, VarContext};
use kernway::dap::providers;
use kernway::dap::session::{self, StartOptions, Update};
use serde_json::json;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn a_venv_without_debugpy_gets_kernways_copy() {
    let base = std::env::temp_dir().join(format!("kw-pysetup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let ws = base.join("proj");
    std::fs::create_dir_all(&ws).unwrap();
    // kernway's tools folder under a fresh HOME (this test binary only).
    // SAFETY: the only test in this binary.
    unsafe { std::env::set_var("HOME", base.join("home")) };
    std::fs::copy(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/python/app.py"), ws.join("app.py")).unwrap();
    if !Command::new("python3").args(["-m", "venv", ".venv"]).current_dir(&ws).status().is_ok_and(|s| s.success()) {
        eprintln!("python3 -m venv is not available — skipping");
        return;
    }
    let venv_py = ws.join(".venv/bin/python");
    assert!(!Command::new(&venv_py).args(["-c", "import debugpy"]).status().unwrap().success(), "a fresh venv has no debugpy");
    let cx = VarContext { workspace: Some(ws.clone()), file: Some(ws.join("app.py")) };
    let raw = json!({ "name": "py", "type": "debugpy", "request": "launch", "program": "${file}", "justMyCode": true });
    let cfg = DebugConfig::new(raw.clone(), Origin::Builtin);
    let p = providers::provider_for(&cfg).expect("provider");
    // Before Debug: ready, with a note that the debugger will be installed.
    let issues = p.check(&raw, &cx);
    assert!(issues.iter().all(|i| !i.error), "{:?}", issues.iter().map(|i| &i.message).collect::<Vec<_>>());
    assert!(issues.iter().any(|i| i.message.contains("will be installed")));
    let resolved = DebugConfig::new(p.complete_args(kernway::dap::config::substitute(&raw, &cx), &cx), Origin::Builtin);
    assert_eq!(resolved.raw["python"], venv_py.display().to_string(), "the project's interpreter");
    let prepare = p.prepare(&resolved);
    assert_eq!(prepare.len(), 1, "debugpy to install");
    for step in prepare {
        if let Err(e) = step(&|l| eprintln!("[prep] {l}")) {
            eprintln!("could not install debugpy ({e}) — no network? skipping");
            return;
        }
    }
    assert!(!Command::new(&venv_py).args(["-c", "import debugpy"]).status().unwrap().success(), "nothing installed into the project's venv");
    let spec = p.adapter(&resolved).expect("adapter");
    assert!(format!("{spec:?}").contains("tools/debugpy"), "kernway's copy: {spec:?}");
    let (tx, rx) = mpsc::channel();
    let h = session::start(
        StartOptions { config: resolved, spec, breakpoints: vec![(ws.join("app.py"), vec![session::SourceBp::at(1, 5)])], exception_filters: None, probes: vec![], prepare: vec![] },
        tx,
        || {},
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Update::Paused { frames, .. }) => {
                assert_eq!(frames[0].line, 5);
            }
            Ok(Update::Variables { vars, .. }) => {
                assert_eq!(vars.iter().find(|v| v.name == "s").map(|v| v.value.as_str()), Some("60"), "{vars:?}");
                h.send(session::Command::Disconnect);
                break;
            }
            Ok(Update::Disconnected(why)) => panic!("disconnected: {why}"),
            Ok(_) => {}
            Err(_) => panic!("timed out"),
        }
    }
    let _ = std::fs::remove_dir_all(&base);
}
