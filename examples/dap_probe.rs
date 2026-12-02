//! cargo run --example dap_probe -- <workspace> <file> <line> [port | configuration name]
//! Runs the same path as the UI (Debugger → provider → DAP session) and prints every update.
use kernway::modules::debug::controller::{Debugger, Event};
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let ws = PathBuf::from(&a[0]).canonicalize().unwrap();
    let file = PathBuf::from(&a[1]).canonicalize().unwrap();
    let line: usize = a[2].parse().unwrap();
    let mut d = Debugger::default();
    d.load_workspace(&ws);
    d.toggle_breakpoint(&file, line - 1);
    let i = match a.get(3) {
        Some(n) if n.parse::<u16>().is_err() => d.select_by_name(n).expect("no configuration with that name"),
        p => d.select_java_attach("localhost", p.and_then(|p| p.parse().ok()).unwrap_or(5005)),
    };
    d.start(i, Some(ws), Some(file), || {}).expect("start");
    let end = Instant::now() + Duration::from_secs(90);
    while Instant::now() < end {
        for e in d.poll() {
            match e {
                Event::Output { text, .. } => println!("[out] {text}"),
                Event::Status(s) => println!("[status] {s}"),
                Event::Navigate { path, line } => println!("[navigate] {}:{}", path.display(), line + 1),
                Event::Focus => println!("[focus] state={:?} frames={} reason={}", d.state, d.frames.len(), d.reason),
            }
        }
        if !d.vars.roots.is_empty() {
            for (_, v) in &d.vars.roots {
                println!("  {} = {} ({})", v.name, v.value, v.type_name);
            }
            d.stop();
            std::thread::sleep(Duration::from_millis(300));
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("timeout: state={:?} bps={:?}", d.state, d.bps);
}
