//! How kernway copes with a large project: the code index (scan, symbols,
//! search chunks), and the window's frame times while a project opens,
//! timed on real folders.
//!
//! Not part of the normal run (it needs big folders):
//!
//!   KERNWAY_PERF_DIRS=/abs/a,/abs/b cargo test --release --test perf_large_project -- --ignored --nocapture index
//!   KERNWAY_PERF_COPY=/abs/copy     cargo test --release --test perf_large_project -- --ignored --nocapture window
//!
//! The index is built in a scratch project that links the folders
//! (`index.also`), so the folders' own `.kernway/index` is not touched; the
//! window test opens a copy (kernway writes `.kernway/` in what it opens).
//!
//! Measured 2026-12-02 (M-series, 324k lines in 1,484 files: kernway-studio
//! with its two linked folders): first index 2.0 s on one core, again 21 ms,
//! a search 5 ms, 46 MB of memory, 41 MB on disk (104 MB before files were
//! numbered in `refs` and the chunks kept no copy of the text); opening a
//! 2,792-file copy: frames median 1.2 ms, p99 2.5 ms, worst 13 ms.

use kernway::codeindex::Index;
use std::time::{Duration, Instant};

/// Purpose: the window stays responsive while a large project opens (its
/// tree, git, Local History's first scan, the code index all start).
/// Input: KERNWAY_PERF_COPY, a folder holding a copy of a large project (not
/// the person's own: kernway writes `.kernway/` in it). Expected: the time
/// each frame takes on the UI thread, over the first 20 seconds — printed
/// (the slowest, the 99th percentile) and the slowest under 250 ms.
#[test]
#[ignore]
fn the_window_stays_responsive_opening_a_large_project() {
    use eframe::egui;
    let Ok(copy) = std::env::var("KERNWAY_PERF_COPY") else {
        eprintln!("KERNWAY_PERF_COPY not set: nothing to measure");
        return;
    };
    let home = std::env::temp_dir().join(format!("kw-perf-home-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: this test is the only one running (it is run on its own).
    unsafe {
        for k in ["HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME"] {
            std::env::set_var(k, &home);
        }
        std::env::set_var("KERNWAY_OFFLINE", "1");
        std::env::set_var("KERNWAY_DOCKER", home.join("no-docker"));
    }
    let mut harness = egui_kittest::Harness::builder()
        .with_size(egui::vec2(1280.0, 800.0))
        .allow_missing_glyphs()
        .build_eframe(|cc| kernway::app::App::new(cc, vec![]));
    harness.run_steps(4);
    let t = Instant::now();
    harness.state_mut().open_folder_for_test(std::path::PathBuf::from(&copy));
    let opening = t.elapsed();
    let mut frames = vec![];
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        let t = Instant::now();
        harness.run_steps(1);
        frames.push(t.elapsed());
        std::thread::sleep(Duration::from_millis(16));
    }
    let mut sorted = frames.clone();
    sorted.sort();
    let p99 = sorted[sorted.len() * 99 / 100];
    let worst = *sorted.last().unwrap();
    let slow: Vec<(usize, Duration)> = frames.iter().copied().enumerate().filter(|(_, d)| *d > Duration::from_millis(50)).collect();
    eprintln!("open_folder: {opening:.2?}; {} frames: median {:.2?}, p99 {p99:.2?}, worst {worst:.2?}; over 50 ms: {slow:?}", frames.len(), sorted[sorted.len() / 2]);
    let _ = std::fs::remove_dir_all(&home);
    assert!(opening < Duration::from_millis(250) && worst < Duration::from_millis(250), "the window froze: opening {opening:.2?}, worst frame {worst:.2?}");
}

/// Purpose: measure what opening a 100k–1M line project costs, to keep the
/// app responsive there. Input: the folders in KERNWAY_PERF_DIRS. Expected:
/// timings printed (scan + symbols + chunks; again with nothing changed; a
/// search); the index holds their files.
#[test]
#[ignore]
fn index_a_large_project() {
    let Ok(dirs) = std::env::var("KERNWAY_PERF_DIRS") else {
        eprintln!("KERNWAY_PERF_DIRS not set: nothing to measure");
        return;
    };
    let root = std::env::temp_dir().join(format!("kw-perf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(".kernway")).unwrap();
    let also: Vec<&str> = dirs.split(',').map(str::trim).filter(|d| !d.is_empty()).collect();
    std::fs::write(root.join(".kernway/workspace.json"), serde_json::json!({ "index": { "also": also } }).to_string()).unwrap();

    let t = Instant::now();
    let mut ix = Index::open(&root).unwrap();
    let stats = ix.update().unwrap();
    let first = t.elapsed();
    let counts = ix.counts().unwrap();
    eprintln!("first index: {first:.2?}  {stats:?}  {counts}");

    // Nothing changed: what every later opening costs.
    let t = Instant::now();
    let again = ix.update().unwrap();
    eprintln!("again, nothing changed: {:.2?}  {again:?}", t.elapsed());
    assert!(counts["files"].as_i64().unwrap_or(0) > 0, "the folders were indexed");
    let t = Instant::now();
    let r = ix.search("reconnect after the connection drops", 10).unwrap();
    eprintln!("a search: {:.2?}, {} hits", t.elapsed(), r["hits"].as_array().map_or(0, Vec::len));
    drop(ix);
    let db = root.join(".kernway/index/code.db");
    let wal = root.join(".kernway/index/code.db-wal");
    let size = |p: &std::path::Path| std::fs::metadata(p).map_or(0, |m| m.len());
    eprintln!("on disk: code.db {:.1} MB (+ wal {:.1} MB)", size(&db) as f64 / 1048576.0, size(&wal) as f64 / 1048576.0);
    let _ = std::fs::remove_dir_all(&root);
}
