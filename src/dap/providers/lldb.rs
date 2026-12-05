//! C / C++ / Rust / Swift through LLDB.
//!
//! * **lldb-dap** (LLVM; formerly lldb-vscode) when this computer has it:
//!   `KERNWAY_LLDB_DAP`, PATH, the login shell's PATH, or on macOS
//!   `xcrun lldb-dap` (Xcode / Command Line Tools). DAP over stdio.
//! * Otherwise **CodeLLDB**, which carries its own LLDB: kernway downloads
//!   the pinned build for this OS/CPU (tools/manifest.json, SHA-256 checked)
//!   into its tools folder on the first debug session. Windows, most Linux
//!   distributions and a Mac without Xcode debug this way. CodeLLDB listens
//!   on a socket ([`AdapterSpec::SpawnTcp`]).
//! * **Before Debug**: code tied to another OS (`crate::dap::compat`), a
//!   missing compiler (`cargo`, `swift`, `make`, `cmake`), a program that is
//!   not there and is not built before launch.

use super::{DebuggerProvider, find_tool, kind_in, missing, which};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::Issue;
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Provider for `"type": "lldb-dap"` (also `lldb`, `lldb-vscode`, `codelldb`,
/// `rust`, `cpp`, `c`, `swift`, `zig`, `nim`, `objc`): every language a
/// compiler writes DWARF for.
pub struct Lldb;

const HINT: &str = "kernway uses lldb-dap when it is installed (LLVM; on macOS it ships with Xcode) and otherwise downloads CodeLLDB on the first debug session; KERNWAY_LLDB_DAP points at another lldb-dap";

/// The lldb-dap on this computer: override, PATH, login PATH.
fn lldb_dap() -> Option<PathBuf> {
    which(&["lldb-dap", "lldb-vscode"], "KERNWAY_LLDB_DAP").or_else(|| find_tool("lldb-dap")).or_else(|| find_tool("lldb-vscode"))
}

/// macOS: Xcode / Command Line Tools carry lldb-dap (`xcrun -f lldb-dap`), asked once.
fn xcrun_lldb_dap() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        cfg!(target_os = "macos")
            && studio_sys::process::command("xcrun").args(["-f", "lldb-dap"]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
    })
}

/// `<config dir>/tools/codelldb/<version>`, the unpacked .vsix.
pub fn codelldb_dir() -> Option<PathBuf> {
    Some(crate::settings::config_dir()?.join("tools").join("codelldb").join(crate::tools::version("codelldb")?))
}

/// The CodeLLDB adapter inside kernway's copy (installed or not).
fn codelldb_exe() -> Option<PathBuf> {
    Some(codelldb_dir()?.join("extension").join("adapter").join(format!("codelldb{}", std::env::consts::EXE_SUFFIX)))
}

/// Can kernway download CodeLLDB for this OS/CPU?
fn codelldb_available() -> bool {
    crate::tools::tool("codelldb").is_some_and(|t| t["assets"].get(crate::tools::target()).is_some())
}

/// Download (pinned, verified) and unpack CodeLLDB (once).
pub fn install_codelldb(log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let exe = codelldb_exe().ok_or("CodeLLDB is not in the tools manifest")?;
    if exe.is_file() {
        return Ok(exe);
    }
    let dir = codelldb_dir().ok_or("no config directory")?;
    let cache = dir.parent().ok_or("bad tools path")?.join("downloads");
    log("Downloading the C / C++ / Rust / Swift debugger (CodeLLDB) — once…".into());
    let vsix = crate::tools::fetch("codelldb", &crate::tools::target(), &cache, log)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // A .vsix is a zip archive: bsdtar (macOS, Windows) or unzip (Linux).
    let mut ok = studio_sys::process::command("tar").arg("-xf").arg(&vsix).arg("-C").arg(&dir).status().is_ok_and(|s| s.success());
    if !ok || !exe.is_file() {
        ok = studio_sys::process::command("unzip").arg("-oq").arg(&vsix).arg("-d").arg(&dir).status().is_ok_and(|s| s.success());
    }
    let _ = std::fs::remove_dir_all(&cache);
    if !ok || !exe.is_file() {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("could not unpack CodeLLDB into {}", dir.display()));
    }
    // Zip archives do not always keep the executable bit.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for sub in ["extension/adapter/codelldb", "extension/bin/codelldb-launch", "extension/lldb/bin/lldb", "extension/lldb/bin/lldb-server", "extension/lldb/bin/lldb-argdumper"] {
            let _ = std::fs::set_permissions(dir.join(sub), std::fs::Permissions::from_mode(0o755));
        }
    }
    log(format!("CodeLLDB {} installed: {}", crate::tools::version("codelldb").unwrap_or(""), dir.display()));
    Ok(exe)
}

/// Which adapter a session uses here.
enum Choice {
    LldbDap(PathBuf),
    Xcrun,
    /// CodeLLDB: kernway's copy, and whether it is already unpacked.
    CodeLldb(PathBuf, bool),
}

fn choose() -> Option<Choice> {
    if let Some(p) = lldb_dap() {
        return Some(Choice::LldbDap(p));
    }
    if xcrun_lldb_dap() {
        return Some(Choice::Xcrun);
    }
    let exe = codelldb_exe()?;
    let have = exe.is_file();
    (have || codelldb_available()).then_some(Choice::CodeLldb(exe, have))
}

/// The compiler a project needs, by its build files: (tool, what it is, where to get it).
fn toolchain(ws: &Path, kind: &str) -> Option<(&'static str, &'static str, &'static str)> {
    if kind == "swift" || ws.join("Package.swift").is_file() {
        Some(("swift", "Swift", "https://www.swift.org/install"))
    } else if ws.join("Cargo.toml").is_file() {
        Some(("cargo", "Rust", "https://rustup.rs"))
    } else if ws.join("CMakeLists.txt").is_file() {
        Some(("cmake", "CMake", "https://cmake.org/download"))
    } else if ws.join("Makefile").is_file() || ws.join("makefile").is_file() || ws.join("GNUmakefile").is_file() {
        Some(("make", "make", if cfg!(target_os = "macos") { "xcode-select --install" } else { "your system's build tools (e.g. build-essential)" }))
    } else {
        None
    }
}

impl DebuggerProvider for Lldb {
    fn id(&self) -> &'static str {
        "lldb"
    }
    fn display_name(&self) -> &'static str {
        "C / C++ / Rust / Swift / Zig / Nim / Objective-C (LLDB)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["lldb", "lldb-dap", "lldb-vscode", "codelldb", "rust", "cpp", "c", "swift", "zig", "nim", "objc", "objective-c"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        match choose() {
            Some(Choice::LldbDap(p)) => Ok(AdapterSpec::Stdio { command: p.display().to_string(), args: vec![], cwd: None }),
            Some(Choice::Xcrun) => Ok(AdapterSpec::Stdio { command: "xcrun".into(), args: vec!["lldb-dap".into()], cwd: None }),
            // Not unpacked yet: `prepare` downloads it before the adapter starts.
            Some(Choice::CodeLldb(exe, _)) => Ok(AdapterSpec::SpawnTcp { command: exe.display().to_string(), args: vec!["--port".into(), "${port}".into()], cwd: None }),
            None => Err(missing("lldb-dap", HINT)),
        }
    }
    fn complete_args(&self, mut args: J, _cx: &VarContext) -> J {
        // CodeLLDB wants `env` as an object; lldb-dap takes either.
        if let Some(list) = args["env"].as_array() {
            let obj: serde_json::Map<String, J> = list.iter().filter_map(|e| e.as_str()?.split_once('=').map(|(k, v)| (k.to_string(), json!(v)))).collect();
            args["env"] = J::Object(obj);
        }
        if args.get("request").is_none() {
            args["request"] = json!("launch");
        }
        // Step Into skips the standard library, as RustRover / CLion do: a call
        // like `total(&items)` goes through `Vec::as_slice` / `Deref` first, and
        // stopping in rustlib's sources is not what "into the called function"
        // means. LLDB's default only avoids C++'s `std::`; Rust's frames are
        // `std::…`, `core::…`, `alloc::…` or `<alloc::vec::Vec<T> as …>::…`.
        // Prepended: the person's own initCommands come after and can change it.
        let avoid = json!("settings set target.process.thread.step-avoid-regexp ^<?(std|core|alloc)::");
        let mut init = vec![avoid];
        // macOS: the program being debugged keeps kernway's privacy permissions
        // (Documents, Desktop…). Without it LLDB makes the program responsible for
        // itself, and macOS asks "shop would like to access files in your
        // Documents folder" after every build — each build is a new program to it.
        if cfg!(target_os = "macos") {
            init.push(json!("settings set target.inherit-tcc true"));
        }
        // Rust's own formatters, as `rust-lldb` loads them: without them a Vec
        // shows as `alloc::vec::Vec<int, …> @ 0x16fdfe2d8` instead of its
        // elements. They only match Rust's types, so C / C++ / Swift are untouched.
        // Only for a Rust program: they are registered for every type (`.*`)
        // and would hide LLDB's own summaries of other languages (an
        // Objective-C NSString would read as its address and `isa`).
        if is_rust(&args)
            && let Some(lookup) = rust_lldb_lookup()
        {
            init.push(json!(format!("command script import \"{}\"", lookup.display())));
        }
        // Zig: kernway's own formatters (a string is `{ptr, len}` to LLDB).
        if args["type"] == "zig"
            && let Some(p) = formatter_script("kernway_zig.py", include_str!("../../../assets/lldb/kernway_zig.py"))
        {
            init.push(json!(format!("command script import \"{}\"", p.display())));
        }
        init.extend(args["initCommands"].as_array().cloned().unwrap_or_default());
        args["initCommands"] = J::Array(init);
        args
    }
    fn templates(&self, cx: &VarContext) -> Vec<J> {
        let name = cx.workspace.as_ref().and_then(|w| w.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "app".into());
        vec![
            json!({ "name": "LLDB: Launch", "type": "lldb-dap", "request": "launch", "program": format!("${{workspaceFolder}}/target/debug/{name}"), "args": [], "cwd": "${workspaceFolder}" }),
            json!({ "name": "Swift: Launch", "type": "swift", "request": "launch", "program": format!("${{workspaceFolder}}/.build/debug/{name}"), "args": [], "cwd": "${workspaceFolder}", "buildCommand": "swift build" }),
            // Zig / Nim / Objective-C: built with debug info, then LLDB as for C.
            json!({ "name": "Zig: Launch", "type": "zig", "request": "launch", "program": format!("${{workspaceFolder}}/zig-out/bin/{name}"), "args": [], "cwd": "${workspaceFolder}", "buildCommand": "zig build" }),
            json!({ "name": "Nim: Current File", "type": "nim", "request": "launch", "program": "${fileDirname}/${fileBasenameNoExtension}", "args": [], "cwd": "${fileDirname}", "buildCommand": "nim c --debugger:native --opt:none ${file}" }),
            json!({ "name": "Objective-C: Current File", "type": "objc", "request": "launch", "program": "${fileDirname}/${fileBasenameNoExtension}", "args": [], "cwd": "${fileDirname}", "buildCommand": "clang -g -O0 -fobjc-arc -framework Foundation ${file} -o ${fileDirname}/${fileBasenameNoExtension}" }),
        ]
    }
    /// One configuration per executable: Swift package products
    /// (`.build/debug/<name>`) and Cargo binaries (`target/debug/<name>`),
    /// each built before it starts.
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        let name = ws.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Zig (build.zig → zig-out/bin/<name>), Nim (<name>.nimble → nimble build).
        if ws.join("build.zig").is_file() {
            return vec![json!({ "name": format!("Zig: {name}"), "type": "zig", "request": "launch", "program": format!("${{workspaceFolder}}/zig-out/bin/{name}"), "args": [], "cwd": "${workspaceFolder}", "buildCommand": "zig build" })];
        }
        if let Some(nimble) = std::fs::read_dir(ws).ok().and_then(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).find(|n| n.ends_with(".nimble"))) {
            let bin = nimble.trim_end_matches(".nimble").to_string();
            return vec![json!({ "name": format!("Nim: {bin}"), "type": "nim", "request": "launch", "program": format!("${{workspaceFolder}}/{bin}"), "args": [], "cwd": "${workspaceFolder}", "buildCommand": "nimble build -d:debug --debugger:native" })];
        }
        let info = crate::build::detect(ws);
        let (dir, build, kind) = match info.tool {
            crate::build::Tool::Swift => (".build/debug", "swift build --product", "swift"),
            crate::build::Tool::Cargo => ("target/debug", "cargo build --bin", "lldb-dap"),
            // C / C++ / assembly: the program a make rule writes into the project folder.
            crate::build::Tool::Make => (".", "make", "lldb-dap"),
            _ => return vec![],
        };
        // A Kernway app's binary has its own configuration ("Kernway app: …", providers/kernway.rs).
        let kernway_bin = crate::kernway_app::find_deploy(ws).and_then(|f| crate::kernway_app::Deploy::read(&f)).map(|d| d.binary);
        info.modules
            .iter()
            .filter(|m| m.app)
            .filter_map(|m| {
                // Cargo: the binary is named after the package (`.` = the root crate).
                let name = if m.name == "." { ws.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { m.name.clone() };
                let name = if info.tool == crate::build::Tool::Cargo { cargo_package_name(&ws.join(&m.path)).unwrap_or(name) } else { name };
                if info.tool == crate::build::Tool::Cargo && kernway_bin.as_deref() == Some(name.as_str()) {
                    return None;
                }
                // Windows executables end in `.exe`.
                let exe = std::env::consts::EXE_SUFFIX;
                Some(json!({ "name": name, "type": kind, "request": "launch", "program": if dir == "." { format!("${{workspaceFolder}}/{name}{exe}") } else { format!("${{workspaceFolder}}/{dir}/{name}{exe}") }, "args": [], "cwd": "${workspaceFolder}", "buildCommand": format!("{build} {name}") }))
            })
            .collect()
    }
    /// Errors: code tied to another OS, no compiler, no program and no build,
    /// no debugger for this computer. Warnings: CodeLLDB will be downloaded;
    /// macOS without Developer Mode asks for a password every session.
    fn check(&self, raw: &J, cx: &VarContext) -> Vec<Issue> {
        let kind = raw["type"].as_str().unwrap_or("");
        // Code tied to another operating system cannot run here at all.
        if let Some(ws) = &cx.workspace {
            let os = crate::dap::compat::Os::current();
            let swift = kind == "swift" || ws.join("Package.swift").is_file() || std::fs::read_dir(ws).ok().is_some_and(|mut d| d.any(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".xcodeproj"))));
            let compat = if swift { crate::dap::compat::swift(ws, os) } else { crate::dap::compat::native(ws, os) };
            if !compat.is_empty() {
                return compat;
            }
        }
        let mut v = vec![];
        let build = raw["buildCommand"].as_str().filter(|b| !b.trim().is_empty());
        if let Some(ws) = &cx.workspace
            && let Some((tool, what, url)) = toolchain(ws, kind)
            && find_tool(tool).is_none()
            // A project built some other way (e.g. a script) is not judged by its folder.
            && build.is_none_or(|b| b.split_whitespace().next() == Some(tool))
        {
            v.push(Issue::error("buildCommand", format!("{what} is not installed (`{tool}` was not found) — {url}")));
        }
        if raw["request"] != "attach" {
            let program = crate::dap::config::substitute(&raw["program"], cx);
            match program.as_str().filter(|p| !p.is_empty()) {
                None => v.push(Issue::error("program", "the program to debug (e.g. ${workspaceFolder}/target/debug/app)")),
                Some(p) if !p.contains("${") && build.is_none() && !Path::new(p).exists() => {
                    v.push(Issue::error("program", format!("{p} does not exist — build it first, or set \"Before launch: build\"")));
                }
                Some(_) => {}
            }
        }
        match choose() {
            None => v.push(Issue::error("", format!("no LLDB debugger for this computer ({}) — install lldb-dap (LLVM) or set KERNWAY_LLDB_DAP", crate::tools::target()))),
            Some(Choice::CodeLldb(_, false)) if !v.iter().any(|i| i.error) => {
                v.push(Issue::warning("", format!("the debugger (CodeLLDB {}, ≈50 MB) will be downloaded into kernway's tools on the first debug session — lldb-dap is not installed", crate::tools::version("codelldb").unwrap_or(""))));
            }
            _ => {}
        }
        if macos_developer_mode() == Some(false) {
            v.push(Issue::warning("", DEV_MODE_NOTE));
        }
        v
    }
    fn prepare(&self, _cfg: &DebugConfig) -> Vec<crate::dap::session::Prep> {
        let mut v: Vec<crate::dap::session::Prep> = vec![];
        if matches!(choose(), Some(Choice::CodeLldb(_, false))) {
            v.push(Box::new(|log: &dyn Fn(String)| install_codelldb(log).map(|_| ())));
        }
        if macos_developer_mode() == Some(false) {
            v.push(Box::new(|log: &dyn Fn(String)| {
                log(DEV_MODE_NOTE.to_string());
                Ok(())
            }));
        }
        v
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["c", "cc", "cpp", "cxx", "h", "hpp", "rs", "swift", "m", "mm", "zig", "nim"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}

/// One of kernway's LLDB formatter scripts (assets/lldb), written into its
/// tools folder when missing or changed, for LLDB to import.
fn formatter_script(name: &str, text: &str) -> Option<PathBuf> {
    let p = crate::settings::config_dir()?.join("tools").join("lldb").join(name);
    if std::fs::read_to_string(&p).ok().as_deref() != Some(text) {
        std::fs::create_dir_all(p.parent()?).ok()?;
        std::fs::write(&p, text).ok()?;
    }
    Some(p)
}

/// A Rust program: said so (`"type": "rust"`), built by Cargo (`target/debug/…`),
/// or started in a Cargo project.
fn is_rust(args: &J) -> bool {
    let kind = args["type"].as_str().unwrap_or("");
    if kind == "rust" {
        return true;
    }
    if matches!(kind, "zig" | "nim" | "objc" | "objective-c" | "swift" | "c" | "cpp") {
        return false;
    }
    let program = args["program"].as_str().unwrap_or("").replace('\\', "/");
    program.contains("/target/debug/") || program.contains("/target/release/") || args["cwd"].as_str().is_some_and(|d| Path::new(d).join("Cargo.toml").is_file())
}

/// `[package] name = "…"` of a Cargo.toml in `dir`.
/// `<sysroot>/lib/rustlib/etc/lldb_lookup.py` of the installed Rust toolchain
/// (asked once: `rustc --print sysroot`), when there is one.
fn rust_lldb_lookup() -> Option<PathBuf> {
    static LOOKUP: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    LOOKUP
        .get_or_init(|| {
            let out = studio_sys::process::command(crate::dap::providers::which(&["rustc"], "")?).args(["--print", "sysroot"]).output().ok()?;
            let root = String::from_utf8(out.stdout).ok()?;
            let f = PathBuf::from(root.trim()).join("lib/rustlib/etc/lldb_lookup.py");
            f.is_file().then_some(f)
        })
        .clone()
}

fn cargo_package_name(dir: &std::path::Path) -> Option<String> {
    let t = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    let pkg = &t[t.find("[package]")?..];
    pkg.lines().skip(1).take_while(|l| !l.trim_start().starts_with('[')).find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "name").then(|| v.trim().trim_matches('"').to_string())
    })
}

const DEV_MODE_NOTE: &str = "Developer Mode is off on this Mac: macOS will ask for an administrator password (\"Developer Tools Access\") before LLDB can debug the program. To stop the prompts, run once in a terminal: sudo DevToolsSecurity -enable";

/// macOS Developer Mode (`DevToolsSecurity -status`); `None` elsewhere or unknown.
pub fn macos_developer_mode() -> Option<bool> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let o = studio_sys::process::command("DevToolsSecurity").arg("-status").output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout).to_lowercase() + &String::from_utf8_lossy(&o.stderr).to_lowercase();
    if t.contains("enabled") && !t.contains("disabled") {
        Some(true)
    } else if t.contains("disabled") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codelldb_is_pinned_for_every_desktop() {
        for t in ["macos-aarch64", "macos-x86_64", "linux-x86_64", "linux-aarch64", "windows-x86_64"] {
            assert!(crate::tools::tool("codelldb").unwrap()["assets"].get(t).is_some(), "{t}");
        }
    }

    #[test]
    fn a_program_that_is_neither_there_nor_built_is_refused() {
        let cx = VarContext { workspace: None, file: None };
        let v = Lldb.check(&json!({ "type": "lldb-dap", "request": "launch", "program": "/no/such/app" }), &cx);
        assert!(v.iter().any(|i| i.error && i.key == "program" && i.message.contains("does not exist")), "{:?}", v.iter().map(|i| &i.message).collect::<Vec<_>>());
        // Built before launch: not judged yet.
        let v = Lldb.check(&json!({ "type": "lldb-dap", "request": "launch", "program": "/no/such/app", "buildCommand": "cargo build" }), &cx);
        assert!(!v.iter().any(|i| i.key == "program"));
    }

    #[test]
    /// Purpose: Step Into skips Rust's standard library (it stopped in
    /// `Vec::as_slice`). Input: a config with an initCommand of its own.
    /// Expected: the step-avoid setting first, the person's command kept after it.
    fn step_into_skips_the_standard_library() {
        let a = Lldb.complete_args(json!({ "type": "rust", "initCommands": ["command source ~/.lldbinit-mine"] }), &VarContext { workspace: None, file: None });
        let init = a["initCommands"].as_array().unwrap();
        assert!(init[0].as_str().unwrap().contains("step-avoid-regexp ^<?(std|core|alloc)::"));
        assert_eq!(init.last().unwrap(), "command source ~/.lldbinit-mine", "the person's own last");
        if cfg!(target_os = "macos") {
            assert!(init.iter().any(|c| c == "settings set target.inherit-tcc true"), "no Documents prompt after each build: {init:?}");
        }
        if rust_lldb_lookup().is_some() {
            assert!(init.iter().any(|c| c.as_str().unwrap().contains("lldb_lookup.py")), "Rust's formatters loaded: {init:?}");
            // Not for another language: they are registered for every type and
            // would hide LLDB's own summaries (an NSString read as its address).
            let objc = Lldb.complete_args(json!({ "type": "objc", "program": "/w/shop" }), &VarContext { workspace: None, file: None });
            assert!(!objc["initCommands"].to_string().contains("lldb_lookup.py"), "{objc}");
            // A Cargo build is Rust whatever its type says.
            let cargo = Lldb.complete_args(json!({ "type": "lldb", "program": "/w/target/debug/shop" }), &VarContext { workspace: None, file: None });
            assert!(cargo["initCommands"].to_string().contains("lldb_lookup.py"), "{cargo}");
        }
    }

    #[test]
    fn env_lists_become_objects() {
        let a = Lldb.complete_args(json!({ "env": ["A=1", "B=x=y"] }), &VarContext { workspace: None, file: None });
        assert_eq!(a["env"], json!({ "A": "1", "B": "x=y" }));
    }
}
