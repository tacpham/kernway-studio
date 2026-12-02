//! Run the samples in `samples/coverage` with their real coverage engines and
//! check line by line what kernway reads back.
//!
//! Slow (builds, downloads tools on first run): only with
//! `KERNWAY_COVERAGE_LIVE=1`. A language whose toolchain is not installed is
//! skipped with a note.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use kernway::coverage::{self, LineState};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

fn live() -> bool {
    std::env::var("KERNWAY_COVERAGE_LIVE").is_ok_and(|v| v == "1")
}

fn have(cmd: &str) -> bool {
    Command::new(cmd).arg("--version").output().is_ok_and(|o| o.status.success())
}

/// Copy the sample to a temp folder (keeps build output out of the repo).
fn copy_sample(name: &str) -> PathBuf {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/coverage").join(name);
    let dst = std::env::temp_dir().join(format!("kw-cov-live-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dst);
    fn cp(a: &Path, b: &Path) {
        std::fs::create_dir_all(b).unwrap();
        for e in std::fs::read_dir(a).unwrap().flatten() {
            let n = e.file_name();
            let s = n.to_string_lossy();
            if matches!(s.as_ref(), "target" | "bin" | "obj" | ".kernway" | "node_modules" | "__pycache__" | ".build") {
                continue;
            }
            if e.path().is_dir() {
                cp(&e.path(), &b.join(&n));
            } else {
                std::fs::copy(e.path(), b.join(&n)).unwrap();
            }
        }
    }
    cp(&src, &dst);
    std::fs::canonicalize(&dst).unwrap()
}

/// plan → prepare → run the command → collect; then check line states of `file`.
fn check(name: &str, file: &str, expect: &[(u32, LineState)]) -> coverage::FileCov {
    /// Removes the copy when the test ends, passed or failed.
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = copy_sample(name);
    let _cleanup = Cleanup(root.clone());
    let plan = coverage::plan(&root).unwrap_or_else(|e| panic!("{name}: plan: {e}"));
    let cmd = coverage::prepare(&plan, &|l| eprintln!("  {l}")).unwrap_or_else(|e| panic!("{name}: prepare: {e}"));
    eprintln!("{name}: {cmd}");
    let since = SystemTime::now() - std::time::Duration::from_secs(1);
    let out = kernway::console::shell_command(&cmd).current_dir(&root).output().unwrap();
    let report = coverage::collect(&plan, since).unwrap_or_else(|e| {
        panic!("{name}: collect: {e}\n--- stdout\n{}\n--- stderr\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    });
    let path = root.join(file);
    let f = report.file(&path).unwrap_or_else(|| panic!("{name}: {file} not in the report; files: {:?}", report.files.keys().collect::<Vec<_>>()));
    for (line, want) in expect {
        assert_eq!(f.state(*line), Some(*want), "{name}: {file}:{line} (hits {:?}, branches {:?})", f.lines.get(line), f.branches.get(line));
    }
    let t = report.totals();
    eprintln!("{name}: {}/{} lines, {}/{} branches", t.lines_covered, t.lines_total, t.branches_covered, t.branches_total);
    assert!(t.lines_covered > 0 && t.lines_covered < t.lines_total);
    f.clone()
}

use LineState::{Covered, Missed, Partial};

#[test]
fn java_maven_jacoco() {
    if !live() || !have("mvn") {
        return eprintln!("skipped (KERNWAY_COVERAGE_LIVE=1 and Maven needed)");
    }
    check("java", "src/main/java/com/acme/shop/Pricing.java", &[(8, Partial), (9, Missed), (13, Covered), (15, Partial), (16, Missed)]);
}

#[test]
fn rust_cargo_llvm_cov() {
    if !live() || !have("cargo") {
        return eprintln!("skipped (KERNWAY_COVERAGE_LIVE=1 and cargo needed)");
    }
    check("rust", "src/lib.rs", &[(5, Missed), (9, Covered), (12, Missed)]);
}

#[test]
fn python_coverage_py() {
    if !live() || !have("python3") {
        return eprintln!("skipped (KERNWAY_COVERAGE_LIVE=1 and python3 needed)");
    }
    check("python", "shop/pricing.py", &[(5, Partial), (6, Missed), (9, Covered), (11, Missed)]);
}

#[test]
fn node_v8() {
    if !live() || !have("node") {
        return eprintln!("skipped (KERNWAY_COVERAGE_LIVE=1 and node needed)");
    }
    check("node", "src/pricing.js", &[(4, Missed), (8, Covered), (11, Missed)]);
}

#[test]
fn typescript_node_type_stripping() {
    // Node runs .ts itself since 22.18 / 23.6 (type stripping).
    let new_enough = Command::new("node").args(["-e", "process.exit(process.features.typescript ? 0 : 1)"]).status().is_ok_and(|s| s.success());
    if !live() || !new_enough {
        return eprintln!("skipped (KERNWAY_COVERAGE_LIVE=1 and Node 22.18+ needed)");
    }
    let f = check("typescript", "src/pricing.ts", &[(11, Covered), (12, Missed), (16, Covered), (19, Missed), (21, Covered)]);
    // The interface (2-6) and the type alias (8) are erased: no stripe.
    for l in 1..=9 {
        assert_eq!(f.state(l), None, "type-only line {l} must not be marked");
    }
}

#[test]
fn dotnet_coverlet() {
    if !live() || !have("dotnet") {
        return eprintln!("skipped (KERNWAY_COVERAGE_LIVE=1 and dotnet needed)");
    }
    check("csharp", "Shop/Pricing.cs", &[(10, Partial), (12, Missed), (17, Covered), (21, Missed)]);
}

#[test]
fn swift_llvm_cov() {
    if !live() || !have("swift") {
        return eprintln!("skipped (KERNWAY_COVERAGE_LIVE=1 and swift needed)");
    }
    // Swift Testing (works with the Command Line Tools alone).
    check("swift", "Sources/Shop/Pricing.swift", &[(7, Covered), (8, Missed), (11, Covered), (15, Missed)]);
}

#[test]
fn go_cover_profile() {
    if !live() || !have("go") {
        return eprintln!("skipped (KERNWAY_COVERAGE_LIVE=1 and go needed)");
    }
    check("go", "pricing.go", &[(9, Missed), (13, Covered), (16, Missed)]);
}
