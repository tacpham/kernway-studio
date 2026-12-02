//! C# end to end, the way the F5 key does it, on samples/dotnet-shop:
//! the detected "ASP.NET: Shop.Api" configuration → `dotnet build` → netcoredbg
//! launches the API → a conditional breakpoint in the Shop.Core library is hit
//! by a real HTTP request → variables and evaluate.
//!
//! Runs only when netcoredbg is installed (PATH, KERNWAY_NETCOREDBG, or the
//! copy kernway downloads on the first debug session) and the dotnet SDK is
//! present; otherwise it prints why and passes.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use kernway::dap::config::{DebugConfig, Origin, VarContext};
use kernway::dap::providers;
use kernway::dap::session::{self, Command, SourceBp, StartOptions, Update};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn sample() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("samples/dotnet-shop")
}

fn post(customer: i32) {
    let body = format!(r#"{{"customerId":{customer},"lines":[{{"sku":"KB-01","qty":2}}]}}"#);
    std::thread::spawn(move || {
        let _ = std::process::Command::new("curl")
            .args(["-s", "-m", "60", "-X", "POST", "http://localhost:5180/orders", "-H", "Content-Type: application/json", "-d", &body])
            .output();
    });
}

#[test]
fn aspnet_conditional_breakpoint_variables_evaluate() {
    if kernway::dotnet::dotnet_exe().is_none() {
        return eprintln!("dotnet SDK not found — skipping");
    }
    if providers::dotnet::netcoredbg().is_none() {
        return eprintln!("netcoredbg not installed — skipping (kernway downloads it on the first C# debug session)");
    }
    let root = sample();
    let cx = VarContext { workspace: Some(root.clone()), file: None };
    // 1. The configuration kernway detects for the solution.
    let provider = providers::registry().iter().find(|p| p.id() == "dotnet").unwrap();
    let detected = provider.detect(&cx);
    let raw = detected.iter().find(|c| c["name"] == "ASP.NET: Shop.Api").cloned().unwrap_or_else(|| panic!("detected: {detected:?}"));
    assert_eq!(raw["env"]["ASPNETCORE_URLS"], "http://localhost:5180", "URL from launchSettings.json");
    let cfg = DebugConfig::new(raw, Origin::Builtin);
    let resolved = DebugConfig::new(provider.complete_args(kernway::dap::config::substitute(&cfg.raw, &cx), &cx), Origin::Builtin);
    // 2. Same preparation as the debugger: the configuration's build.
    let prepare = vec![session::shell_prep(resolved.raw["buildCommand"].as_str().unwrap().to_string(), root.clone())];
    let spec = provider.adapter(&resolved).unwrap();
    // 3. Break in the library, only for gold customers.
    let pricing = root.join("src/Shop.Core/Pricing.cs");
    let line = std::fs::read_to_string(&pricing).unwrap().lines().position(|l| l.contains("decimal total =")).unwrap() as u32 + 1;
    let bp = SourceBp { condition: Some("tier == \"gold\"".into()), ..SourceBp::at(1, line) };
    let (tx, rx) = mpsc::channel();
    let h = session::start(StartOptions { config: resolved, spec, breakpoints: vec![(pricing, vec![bp])], exception_filters: None, probes: vec![], prepare }, tx, || {});

    let deadline = Instant::now() + Duration::from_secs(180);
    let mut started = false;
    let mut evaluated = vec![];
    loop {
        let u = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("timed out");
        match u {
            Update::Output { text, .. } => {
                eprintln!("[out] {text}");
                if !started && text.contains("Now listening on") {
                    started = true;
                    post(3); // basic customer: must NOT stop
                    std::thread::sleep(Duration::from_millis(800));
                    post(7); // gold customer: stops
                }
            }
            Update::Disconnected(why) => panic!("disconnected: {why}"),
            Update::Paused { frames, .. } => {
                assert_eq!(frames[0].line, line as i64, "stopped on the breakpoint line");
                assert!(frames[0].name.contains("Price"), "{}", frames[0].name);
            }
            Update::Variables { vars, .. } => {
                let get = |n: &str| vars.iter().find(|v| v.name == n).map(|v| v.value.clone()).unwrap_or_default();
                assert_eq!(get("tier").trim_matches('"'), "gold", "the condition skipped the basic customer: {vars:?}");
                assert_eq!(get("percent"), "10");
                assert_eq!(get("customerId"), "7");
                h.send(Command::Evaluate { id: 1, expr: "percent / 100".into(), frame: None, context: "watch".into() });
                h.send(Command::Evaluate { id: 2, expr: "percent / 100m".into(), frame: None, context: "watch".into() });
            }
            Update::Evaluated { id, result } => {
                let v = result.map(|n| n.value).unwrap_or_else(|e| format!("error: {e}"));
                eprintln!("evaluate #{id} = {v}");
                evaluated.push((id, v));
                if evaluated.len() == 2 {
                    break;
                }
            }
            _ => {}
        }
    }
    h.send(Command::Disconnect);
    evaluated.sort();
    assert_eq!(evaluated[0].1, "0", "integer division: the bug");
    assert_eq!(evaluated[1].1, "0.1", "decimal division: the fix");
}
