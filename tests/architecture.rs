//! Architecture fitness tests: the dependency rules of docs/ARCHITECTURE.md
//! and docs/MODULES.md, checked on the source so a change that breaks one
//! fails CI instead of slowly eroding the design.
//!
//! The rules (the arrows point the way dependencies may go):
//!
//! * **Domain libraries know nothing of the UI.** `db`, `dap`, `jdwp`,
//!   `sqlsim`, `http`, `vault`, `agent`, `lsp`, `data`, `format` and the
//!   crates in crates/ (`studio-sys`, `studio-ssh`, `studio-dap`,
//!   `studio-sqlsim`, `studio-shellsim`) never use egui or the app shell —
//!   they are tested and reused without a window. The crates cannot reach
//!   the app at all: Cargo would refuse the cycle.
//! * **Modules only use the core through `Host`** (module standard, rule 4):
//!   no module names `crate::app`, and no module names another module —
//!   another module's work is reached through its service, whose contract is
//!   in `src/module/services.rs`.
//! * **The core does not know which modules exist.** Only the composition
//!   root (`main.rs`, the app's module loading, `src/modules/mod.rs`) names
//!   `crate::modules`; the module API (`src/module`) and the automation
//!   registry never do.
//!
//! Lines inside comments are ignored, and so is code under `#[cfg(test)]`
//! at the end of a file (tests may wire things together).

use std::path::{Path, PathBuf};

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

/// Every `.rs` file under `dir` (relative to the repository).
fn rs_files(dir: &str) -> Vec<PathBuf> {
    fn walk(p: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut v = vec![];
    let p = Path::new(ROOT).join(dir);
    if p.is_file() {
        v.push(p);
    } else {
        walk(&p, &mut v);
    }
    v.sort();
    v
}

/// The file's code lines (1-based numbers): comments and the trailing
/// `#[cfg(test)]` part left out.
fn code_lines(path: &Path) -> Vec<(usize, String)> {
    let text = std::fs::read_to_string(path).unwrap();
    let end = text.find("\n#[cfg(test)]").unwrap_or(text.len());
    text[..end]
        .lines()
        .enumerate()
        .filter(|(_, l)| {
            let t = l.trim_start();
            !(t.starts_with("//") || t.starts_with("/*") || t.starts_with('*'))
        })
        .map(|(i, l)| (i + 1, l.to_string()))
        .collect()
}

/// Lines of the files under `dirs` that contain any of `needles`.
fn offenders(dirs: &[&str], needles: &[&str], allow: impl Fn(&Path, &str) -> bool) -> Vec<String> {
    let mut out = vec![];
    for d in dirs {
        for f in rs_files(d) {
            for (n, l) in code_lines(&f) {
                if needles.iter().any(|x| l.contains(x)) && !allow(&f, &l) {
                    out.push(format!("{}:{n}: {}", f.strip_prefix(ROOT).unwrap().display(), l.trim()));
                }
            }
        }
    }
    out
}

#[test]
fn domain_libraries_do_not_depend_on_the_ui() {
    let domain = [
        "src/db", "src/dap", "src/jdwp", "src/sqlsim", "src/http", "src/vault", "src/agent", "src/lsp", "src/data", "src/format",
        // The library crates (the compiler already keeps them off the app; this keeps them off egui too).
        "crates/studio-sys/src", "crates/studio-ssh/src", "crates/studio-dap/src", "crates/studio-sqlsim/src", "crates/studio-shellsim/src",
    ];
    let bad = offenders(&domain, &["egui", "crate::app", "crate::modules"], |_, _| false);
    assert!(bad.is_empty(), "a domain library uses the UI or a module:\n{}", bad.join("\n"));
}

#[test]
fn modules_use_the_core_only_through_host() {
    let bad = offenders(&["src/modules"], &["crate::app"], |_, _| false);
    assert!(bad.is_empty(), "a module reaches into the app (use Host):\n{}", bad.join("\n"));
}

#[test]
fn modules_do_not_depend_on_each_other() {
    // A module may name its own files (`crate::modules::<own id>::`); the
    // composition root (src/modules/mod.rs) names them all.
    let bad = offenders(&["src/modules"], &["crate::modules::"], |file, line| {
        let rel = file.strip_prefix(Path::new(ROOT).join("src/modules")).unwrap();
        if rel == Path::new("mod.rs") {
            return true;
        }
        let own = rel.components().next().unwrap().as_os_str().to_string_lossy().trim_end_matches(".rs").to_string();
        line.split("crate::modules::").skip(1).all(|rest| rest.starts_with(&format!("{own}::")))
    });
    assert!(bad.is_empty(), "a module names another module (use its service, src/module/services.rs):\n{}", bad.join("\n"));
}

#[test]
fn the_core_does_not_know_which_modules_exist() {
    let bad = offenders(&["src/module", "src/automation"], &["crate::modules"], |_, _| false);
    assert!(bad.is_empty(), "the module API / automation names the built-in modules (register them from the composition root):\n{}", bad.join("\n"));
}

#[test]
fn library_crates_depend_only_downwards() {
    // studio-sys ← studio-ssh, studio-dap ← studio-sqlsim, studio-shellsim ← the app.
    let allowed: &[(&str, &[&str])] = &[
        ("studio-sys", &[]),
        ("studio-ssh", &[]),
        ("studio-dap", &["studio-sys"]),
        ("studio-sqlsim", &["studio-dap"]),
        ("studio-shellsim", &["studio-sys", "studio-dap", "studio-ssh"]),
    ];
    for (krate, ok) in allowed {
        let manifest = std::fs::read_to_string(Path::new(ROOT).join("crates").join(krate).join("Cargo.toml")).unwrap();
        for line in manifest.lines().filter(|l| l.starts_with("studio-")) {
            let dep = line.split_whitespace().next().unwrap();
            assert!(ok.contains(&dep), "{krate} depends on {dep}: only {ok:?} are below it");
        }
    }
}

#[test]
fn no_identity_checks_on_constants() {
    // `ptr::eq(x, SOME_CONST)` / `ptr::eq(x, &SOME_CONST)`: each use of a
    // `const` may be its own copy, so the answer changes between builds
    // (docs/KNOWLEDGE.md §17). Compare a value (an enum, a name) instead.
    let bad = offenders(&["src", "crates"], &["ptr::eq("], |_, line| {
        let args = line.split("ptr::eq(").nth(1).unwrap_or("");
        let args = args.split(')').next().unwrap_or("");
        !args.split(',').any(|a| {
            let a = a.trim().trim_start_matches('&').trim_start_matches('*');
            a.len() > 1 && a.chars().all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
        })
    });
    assert!(bad.is_empty(), "identity check on a constant (compare a value instead):\n{}", bad.join("\n"));
}
