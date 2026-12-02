//! End-to-end debugging of a real JVM through the generic DAP client.
//! Every scenario runs twice: with the JDWP adapter in-process, and with the
//! same adapter as an external process over stdio (`kernway --jdwp-dap`) —
//! the exact path netcoredbg / debugpy / delve take.
//! Skipped when `javac` is not on PATH.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use kernway::dap::config::{DebugConfig, Origin};
use kernway::dap::session::{self, Command, SourceBp, StartOptions, Update, VarNode};
use kernway::dap::transport::AdapterSpec;
use serde_json::json;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command as Proc, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

struct Jvm(Child);
impl Drop for Jvm {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn src(name: &str) -> PathBuf {
    root().join("tests/fixtures/java/com/acme").join(name)
}

fn launch(main: &str, suspend: bool) -> Option<(Jvm, u16)> {
    if Proc::new("javac").arg("-version").output().is_err() {
        eprintln!("javac not found — skipping");
        return None;
    }
    let out = root().join("target/java-fixture");
    let st = Proc::new("javac").arg("-g").arg("-d").arg(&out).arg(src("OrderService.java")).arg(src("Deep.java")).status().unwrap();
    assert!(st.success());
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let agent = format!("-agentlib:jdwp=transport=dt_socket,server=y,suspend={},address=127.0.0.1:{port}", if suspend { "y" } else { "n" });
    let child = Proc::new("java")
        .arg(agent)
        .arg("-cp")
        .arg(&out)
        .arg(main)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(700));
    Some((Jvm(child), port))
}

fn specs() -> Vec<(&'static str, AdapterSpec)> {
    vec![
        ("in-process", kernway::jdwp::adapter::spec()),
        (
            "stdio",
            AdapterSpec::Stdio { command: env!("CARGO_BIN_EXE_kernway").into(), args: vec!["--jdwp-dap".into()], cwd: None },
        ),
    ]
}

fn attach(spec: AdapterSpec, port: u16, bps: Vec<(PathBuf, Vec<SourceBp>)>) -> (session::DebugHandle, Receiver<Update>) {
    let cfg = DebugConfig::new(
        json!({
            "name": "test", "type": "java", "request": "attach", "hostName": "localhost", "port": port, // localhost → ::1 first; JVM listens on IPv4
            "sourceRoots": [root().join("tests/fixtures/java")],
            "stepFilters": ["java.*", "jdk.*", "sun.*"]
        }),
        Origin::Builtin,
    );
    let (tx, rx) = mpsc::channel();
    let h = session::start(StartOptions { config: cfg, spec, breakpoints: bps, exception_filters: None, probes: vec![], prepare: vec![] }, tx, || {});
    (h, rx)
}

fn at(id: u64, line: u32) -> SourceBp {
    SourceBp::at(id, line)
}

fn wait_for<T>(rx: &Receiver<Update>, mut f: impl FnMut(&Update) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(u) => {
                if let Update::Output { text, .. } = &u {
                    eprintln!("[out] {text}");
                }
                if let Update::Disconnected(why) = &u {
                    panic!("disconnected: {why}");
                }
                if let Some(t) = f(&u) {
                    return t;
                }
            }
            Err(_) => panic!("timed out waiting for update"),
        }
    }
}

fn vars(rx: &Receiver<Update>) -> Vec<VarNode> {
    wait_for(rx, |u| match u {
        Update::Variables { vars, .. } => Some(vars.clone()),
        _ => None,
    })
}

fn children(rx: &Receiver<Update>, want: u64) -> Vec<VarNode> {
    wait_for(rx, |u| match u {
        Update::Children { node, children } if *node == want => Some(children.clone()),
        _ => None,
    })
}

#[test]
fn breakpoint_variables_step_continue() {
    for (label, spec) in specs() {
        eprintln!("=== {label}");
        let Some((_jvm, port)) = launch("com.acme.OrderService", false) else { return };
        let file = src("OrderService.java");
        let (h, rx) = attach(spec, port, vec![(file.clone(), vec![at(7, 18)])]);

        wait_for(&rx, |u| matches!(u, Update::BreakpointVerified { id: 7, verified: true, .. }).then_some(()));
        let frames = wait_for(&rx, |u| match u {
            Update::Paused { frames, reason, .. } => {
                assert!(reason.starts_with("breakpoint"), "{reason}");
                Some(frames.clone())
            }
            _ => None,
        });
        assert_eq!(frames[0].line, 18, "[{label}]");
        assert_eq!(frames[0].path.as_deref(), Some(file.as_path()), "[{label}] frame resolves to the local file");
        assert!(frames[0].name.ends_with("OrderService.place"), "{}", frames[0].name);
        assert!(frames[1].name.ends_with("OrderService.main"), "{}", frames[1].name);

        let v = vars(&rx);
        let names: Vec<_> = v.iter().map(|x| x.name.as_str()).collect();
        assert!(names.contains(&"this") && names.contains(&"cart") && names.contains(&"total"), "{names:?}");
        assert!(!names.contains(&"label"));

        let this = v.iter().find(|x| x.name == "this").unwrap();
        h.send(Command::Expand { node: 1, var_ref: this.var_ref, start: None, count: None });
        let kids = children(&rx, 1);
        assert_eq!(kids.iter().find(|k| k.name == "region").unwrap().value, "\"eu-west\"");
        assert!(kids.iter().any(|k| k.name == "placed" && k.type_name == "int"));

        let cart = v.iter().find(|x| x.name == "cart").unwrap();
        h.send(Command::Expand { node: 2, var_ref: cart.var_ref, start: None, count: None });
        assert!(children(&rx, 2).iter().any(|k| k.name == "userId" && k.value == "1042L"));

        h.send(Command::StepOver);
        wait_for(&rx, |u| matches!(u, Update::Paused { frames, .. } if frames[0].line == 19).then_some(()));
        h.send(Command::StepOver);
        wait_for(&rx, |u| matches!(u, Update::Paused { frames, .. } if frames[0].line == 20).then_some(()));
        let v = vars(&rx);
        assert!(v.iter().find(|x| x.name == "label").expect("label").value.starts_with("\"order#"));

        h.send(Command::Continue);
        wait_for(&rx, |u| matches!(u, Update::Resumed).then_some(()));
        wait_for(&rx, |u| matches!(u, Update::Paused { frames, .. } if frames[0].line == 18).then_some(()));

        h.send(Command::SetBreakpoints { path: file.clone(), bps: vec![] });
        h.send(Command::Disconnect);
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Ok(u) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if matches!(u, Update::Disconnected(_)) {
                break;
            }
        }
    }
}

#[test]
fn deferred_breakpoint_with_suspend_y() {
    for (label, spec) in specs() {
        eprintln!("=== {label}");
        // Class not loaded yet at attach time → resolved via CLASS_PREPARE.
        let Some((_jvm, port)) = launch("com.acme.OrderService", true) else { return };
        let (h, rx) = attach(spec, port, vec![(src("OrderService.java"), vec![at(1, 16)])]);
        let v = vars(&rx);
        assert_eq!(v.iter().find(|x| x.name == "price").expect("loop var").value, "10", "[{label}]");
        h.send(Command::Disconnect);
    }
}

#[test]
fn paging_of_deep_stacks_and_big_arrays() {
    for (label, spec) in specs() {
        eprintln!("=== {label}");
        let Some((_jvm, port)) = launch("com.acme.Deep", false) else { return };
        let (h, rx) = attach(spec, port, vec![(src("Deep.java"), vec![at(1, 6)])]);
        let (frames, total) = wait_for(&rx, |u| match u {
            Update::Paused { frames, total, .. } => Some((frames.clone(), *total)),
            _ => None,
        });
        // 61 × down() + main: only the first page is transferred.
        assert_eq!(frames.len(), session::FRAME_PAGE as usize, "[{label}]");
        assert_eq!(total, Some(62), "[{label}]");
        h.send(Command::LoadMoreFrames);
        let more = wait_for(&rx, |u| match u {
            Update::MoreFrames { frames, .. } => Some(frames.clone()),
            _ => None,
        });
        assert_eq!(more.len(), session::FRAME_PAGE as usize);
        assert_ne!(more[0].id, frames[0].id);

        let v = vars(&rx);
        let big = v.iter().find(|x| x.name == "big").expect("array param");
        assert_eq!(big.indexed, Some(1000), "[{label}] array length announced for paging");
        h.send(Command::Expand { node: 9, var_ref: big.var_ref, start: Some(500), count: Some(100) });
        let page = children(&rx, 9);
        assert_eq!(page.len(), 100);
        assert_eq!((page[0].name.as_str(), page[0].value.as_str()), ("[500]", "1000"));
        assert_eq!(page[99].name, "[599]");
        h.send(Command::Disconnect);
    }
}

/// "Debug from startup": kernway starts the JVM itself (suspend=y), so code that
/// runs once at startup — here `new OrderService()` in main — can be stopped on.
#[test]
fn launch_and_break_in_startup_code() {
    if Proc::new("javac").arg("-version").output().is_err() {
        return;
    }
    // Compile fixtures (launch() also does it, but we don't want its JVM here).
    let out = root().join("target/java-fixture");
    assert!(Proc::new("javac").arg("-g").arg("-d").arg(&out).arg(src("OrderService.java")).arg(src("Deep.java")).status().unwrap().success());
    for (label, spec) in specs() {
        eprintln!("=== {label}");
        let cfg = DebugConfig::new(
            json!({
                "name": "launch", "type": "java", "request": "launch",
                "command": format!("java ${{jdwpAgent}} -cp \"{}\" com.acme.OrderService", out.display()),
                "cwd": root(), "sourceRoots": [root().join("tests/fixtures/java")]
            }),
            Origin::Builtin,
        );
        let (tx, rx) = mpsc::channel();
        // Line 24: `OrderService svc = new OrderService();` — executed exactly once, at startup.
        // Line 12: blank → must be reported as "no executable code".
        let bps = vec![(src("OrderService.java"), vec![at(1, 24), at(2, 12)])];
        let h = session::start(StartOptions { config: cfg, spec, breakpoints: bps, exception_filters: None, probes: vec![], prepare: vec![] }, tx, || {});
        let mut no_code_msg = None;
        let frames = wait_for(&rx, |u| match u {
            Update::BreakpointVerified { id: 2, verified: false, message: Some(m), .. } => {
                no_code_msg = Some(m.clone());
                None
            }
            Update::Paused { frames, .. } => Some(frames.clone()),
            _ => None,
        });
        assert_eq!(frames[0].line, 24, "[{label}] stopped in startup code");
        assert!(frames[0].name.ends_with("OrderService.main"));
        assert!(frames.len() == 1, "main is the only frame");
        // The explanation may arrive before or after the stop.
        if no_code_msg.is_none() {
            no_code_msg = wait_for(&rx, |u| match u {
                Update::BreakpointVerified { id: 2, verified: false, message: Some(m), .. } => Some(Some(m.clone())),
                _ => None,
            });
        }
        assert!(no_code_msg.unwrap().contains("No executable code"), "[{label}]");
        // Disconnect terminates the program we launched.
        h.send(Command::Disconnect);
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Ok(u) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if matches!(u, Update::Disconnected(_)) {
                break;
            }
        }
    }
}

/// Conditions, pass counts and logpoints are evaluated by the adapter (JDWP has
/// no expression evaluator): locals, fields, record accessors, method calls.
#[test]
fn conditional_hit_count_and_logpoint() {
    for (label, spec) in specs() {
        eprintln!("=== {label}");
        // suspend=y: counts start from the very first call.
        let Some((_jvm, port)) = launch("com.acme.OrderService", true) else { return };
        let file = src("OrderService.java");
        let bps = vec![
            // loop body: only the 2nd item of the very first order
            SourceBp {
                condition: Some("price == 20 && placed == 0 && region.equals(\"eu-west\") && cart.userId() == 1042L".into()),
                ..at(1, 16)
            },
            // `placed++`: only on the 3rd call
            SourceBp { hit_condition: Some("3".into()), ..at(2, 18) },
            // logpoint: never suspends
            SourceBp { log_message: Some("placed={placed} user={cart.userId()} n={cart.items().size()}".into()), ..at(3, 19) },
            // invalid condition → rejected with a message, never installed
            SourceBp { condition: Some("price >".into()), ..at(4, 15) },
        ];
        let (h, rx) = attach(spec, port, vec![(file.clone(), bps)]);
        let mut bad_msg = None;
        let frames = wait_for(&rx, |u| match u {
            Update::BreakpointVerified { id: 4, verified: false, message, .. } => {
                bad_msg = message.clone();
                None
            }
            Update::Paused { frames, .. } => Some(frames.clone()),
            _ => None,
        });
        assert_eq!(frames[0].line, 16, "[{label}]");
        assert!(bad_msg.is_some_and(|m| m.contains("Condition")), "[{label}] invalid condition reported");
        let v = vars(&rx);
        assert_eq!(v.iter().find(|x| x.name == "price").unwrap().value, "20", "[{label}] condition picked the 2nd item");
        // Collections and records as IntelliJ shows them: a record by its
        // toString(), a List by its size and then its elements — not by the
        // ArrayList's fields (elementData, modCount).
        let cart = v.iter().find(|x| x.name == "cart").unwrap();
        assert_eq!(cart.value, "Cart[userId=1042, items=[10, 20, 30]]", "[{label}] a record by its toString()");
        h.send(Command::Expand { node: 7, var_ref: cart.var_ref, start: None, count: None });
        let kids = children(&rx, 7);
        let items = kids.iter().find(|k| k.name == "items").unwrap_or_else(|| panic!("[{label}] {kids:?}"));
        assert!(items.value.ends_with("size = 3"), "[{label}] a list by its size: {}", items.value);
        h.send(Command::Expand { node: 8, var_ref: items.var_ref, start: None, count: None });
        let elems: Vec<(String, String)> = children(&rx, 8).iter().map(|k| (k.name.clone(), k.value.clone())).collect();
        assert_eq!(elems, [("[0]", "10"), ("[1]", "20"), ("[2]", "30")].map(|(a, b)| (a.to_string(), b.to_string())), "[{label}] its elements");

        h.send(Command::Continue);
        // The logpoint prints for calls 1 and 2 without stopping…
        wait_for(&rx, |u| match u {
            Update::Output { text, .. } if text.contains("placed=1 user=1042 n=3") => Some(()),
            Update::Paused { .. } => panic!("[{label}] stopped before the logpoint ran"),
            _ => None,
        });
        // …then the pass count stops at the 3rd `placed++` (placed is still 2).
        let frames = wait_for(&rx, |u| match u {
            Update::Paused { frames, .. } => Some(frames.clone()),
            _ => None,
        });
        assert_eq!(frames[0].line, 18, "[{label}]");
        let v = vars(&rx);
        let this = v.iter().find(|x| x.name == "this").unwrap();
        h.send(Command::Expand { node: 5, var_ref: this.var_ref, start: None, count: None });
        assert_eq!(children(&rx, 5).iter().find(|k| k.name == "placed").unwrap().value, "2", "[{label}] 3rd hit");
        h.send(Command::Disconnect);
    }
}

/// Smart log: probes capture values at method entry without stopping —
/// on project code (parameters by name) and on JDK code compiled without
/// local variable tables (`this` / `arg0`), with the caller in the project.
#[test]
fn probes_capture_without_stopping() {
    for (label, spec) in specs() {
        eprintln!("=== {label}");
        let Some((_jvm, port)) = launch("com.acme.OrderService", true) else { return };
        let probes = vec![
            json!({ "class": "com.acme.OrderService", "method": "place", "args": 1, "kind": "custom",
                    "message": "user={cart.userId()} items={cart.items().size()} placed={placed}" }),
            json!({ "class": "java.math.BigDecimal", "method": "add", "args": 1, "kind": "math", "message": "{this} + {arg0}" }),
        ];
        let cfg = DebugConfig::new(
            json!({ "name": "test", "type": "java", "request": "attach", "hostName": "localhost", "port": port,
                    "sourceRoots": [root().join("tests/fixtures/java")] }),
            Origin::Builtin,
        );
        let (tx, rx) = mpsc::channel();
        let h = session::start(StartOptions { config: cfg, spec, breakpoints: vec![], exception_filters: None, probes, prepare: vec![] }, tx, || {});
        let mut place = None;
        let mut adds = vec![];
        wait_for(&rx, |u| match u {
            Update::Paused { .. } => panic!("[{label}] a probe must never stop the program"),
            Update::Probe(e) => {
                if e["kind"] == "custom" && place.is_none() {
                    place = Some(e.clone());
                }
                if e["kind"] == "math" && adds.len() < 3 {
                    adds.push(e.clone());
                }
                (place.is_some() && adds.len() == 3).then_some(())
            }
            _ => None,
        });
        let place = place.unwrap();
        assert_eq!(place["message"], "user=1042 items=3 placed=0", "[{label}] {place}");
        assert!(place["thread"].as_str().is_some());
        // total.add(price) for 10, 20, 30 — JDK method, values via this/arg0.
        let msgs: Vec<&str> = adds.iter().map(|e| e["message"].as_str().unwrap()).collect();
        assert_eq!(msgs, ["0 + 10", "10 + 20", "30 + 30"], "[{label}]");
        assert_eq!(adds[0]["caller"]["name"], "com.acme.OrderService.place", "[{label}] caller in the project");
        assert_eq!(adds[0]["caller"]["line"], 16);
        h.send(Command::Disconnect);
    }
}
