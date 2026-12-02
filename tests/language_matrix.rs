//! The language matrix: every language through the same scenario, in the real
//! app (headless), through the tools a person's actions go through — so a
//! language that lacks something (watches in Java, a map shown as raw
//! fields…) shows up here, not by chance in use.
//!
//! Two parts:
//!
//! * **The debugger's common behaviours** (one table, every language): stop at
//!   a breakpoint, evaluate, watch, step over / into / out, a conditional
//!   breakpoint, stop, go to declaration. Each program
//!   (tests/fixtures/matrix/<lang>) has a `count`, a `total()` with a loop
//!   over `i`, and marker comments (STOP, CALL, INTO, LOOP — `//`, `#` or `--`).
//! * **The language's own concepts** (one table per language): what each of
//!   them must look like in the Variables view, listed in
//!   `<lang>/concepts.json` — the concept, why it is checked, how the
//!   program declares it, and what must be seen at a glance (`glance`) and
//!   once opened (`children`). Java's records, Optional and lambdas, Python's
//!   dataclasses and generators, zsh's arrays from 1, PL/SQL's index-by tables
//!   and %ROWTYPE… A variable is looked for at the top, then in the groups a
//!   person opens (Parameters, Globals, Session variables).
//!
//! PL/SQL and MySQL run on real databases: `KERNWAY_ORACLE_URL` /
//! `KERNWAY_MYSQL_URL` (`oracle://user:pw@host:port/service`); without them
//! those rows say the database is missing.
//!
//! Each cell is PASS, FAIL (with why), NOT SUPPORTED (said so by kernway), or
//! NO TOOL (the language's toolchain / debugger is not on this computer). The
//! table is printed and written to target/language-matrix.md; the test fails
//! on any FAIL. Run it before a push:
//!
//!     cargo test --test language_matrix -- --nocapture
//!
//! Only languages whose toolchain is installed run; `KERNWAY_MATRIX=java,python`
//! limits it to some.

#![allow(clippy::disallowed_methods)] // a test starts its tools itself (no window to keep quiet)

use eframe::egui;
use egui_kittest::Harness;
use kernway::app::App;
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ the app

struct Ui {
    harness: Harness<'static, App>,
    home: PathBuf,
}

impl Ui {
    fn start() -> Self {
        let home = std::env::temp_dir().join(format!("kw-matrix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let real_tools = dirs_config().map(|d| d.join("kernway/tools"));
        // SAFETY: one test in this file; nothing else reads the environment meanwhile.
        unsafe {
            for k in ["HOME", "USERPROFILE", "APPDATA", "XDG_CONFIG_HOME"] {
                std::env::set_var(k, &home);
            }
            std::env::set_var("KERNWAY_KEYCHAIN", home.join("keychain"));
            // The real docker: scripts are also simulated inside a container.
            std::env::remove_var("KERNWAY_DOCKER");
        }
        // The debuggers and language servers kernway already downloaded (its
        // tools store) are used as they are, not fetched again.
        if let (Some(real), Some(cfg)) = (real_tools, kernway::settings::config_dir())
            && real.is_dir()
        {
            let _ = std::fs::create_dir_all(&cfg);
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(&real, cfg.join("tools"));
        }
        let harness = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).allow_missing_glyphs().build_eframe(|cc| App::new(cc, vec![]));
        let mut ui = Self { harness, home };
        ui.harness.run_steps(4);
        ui
    }

    /// An MCP tool, answered while the app keeps drawing frames.
    fn tool(&mut self, tool: &str, args: J, secs: u64) -> Result<J, String> {
        let rx = self.harness.state_mut().mcp_call_for_test(tool, args);
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            self.harness.run_steps(1);
            if let Ok(a) = rx.try_recv() {
                return a;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Err(format!("{tool}: no answer in {secs} s"))
    }
}

/// The person's real config folder (before HOME is pointed elsewhere).
fn dirs_config() -> Option<PathBuf> {
    static REAL: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    REAL.get_or_init(kernway::settings::config_dir).as_ref().map(|d| d.parent().map(Path::to_path_buf).unwrap_or(d.clone()))
}

// ------------------------------------------------------------------ languages

struct Lang {
    id: &'static str,
    title: &'static str,
    /// Folder under tests/fixtures/matrix, and the source file in it.
    dir: &'static str,
    file: &'static str,
    /// Build it in `work` (a copy of the fixture); Err = the toolchain is missing.
    prepare: fn(&Path) -> Result<(), String>,
    /// The run/debug configuration (launch.json object) for `work`.
    config: fn(&Path) -> J,
    /// The language's own expressions: `count + 1` (4), `count * 2` (6), `i == 2`, `i`.
    exprs: Exprs,
    /// Features the language (or this runtime) does not have: (feature, why),
    /// shown as — with the reason, not as broken.
    lacks: &'static [(&'static str, &'static str)],
    /// A database language: (env var with its URL, connection type). The
    /// connection `matrix` is added to the project before debugging.
    db: Option<(&'static str, &'static str)>,
}

#[derive(Clone, Copy)]
struct Exprs {
    plus_one: &'static str,
    twice: &'static str,
    cond: &'static str,
    i: &'static str,
}

/// C-like languages write them alike.
const C_LIKE: Exprs = Exprs { plus_one: "count + 1", twice: "count * 2", cond: "i == 2", i: "i" };

fn have(cmd: &str, arg: &str) -> bool {
    Command::new(cmd).arg(arg).output().map(|o| o.status.success()).unwrap_or(false)
}

fn run(dir: &Path, cmd: &str, args: &[&str]) -> Result<(), String> {
    let o = Command::new(cmd).args(args).current_dir(dir).output().map_err(|e| format!("{cmd}: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(format!("{cmd} {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or(""))) }
}

const NO_TOOL: &str = "no tool: ";

/// `oracle://user:pw@host:port/service` → the connection's fields.
fn db_conn(url: &str, kind: &str) -> J {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (creds, host) = rest.rsplit_once('@').unwrap_or(("", rest));
    let (user, password) = creds.split_once(':').unwrap_or((creds, ""));
    let (hostport, database) = host.split_once('/').unwrap_or((host, ""));
    let (h, port) = hostport.rsplit_once(':').map(|(h, p)| (h, p.parse::<u16>().unwrap_or(0))).unwrap_or((hostport, 0));
    json!({ "name": "matrix", "type": kind, "host": h, "port": port, "database": database, "user": user, "password": password })
}

/// Install a database language's program (its tables and code) with
/// kernway's own drivers; no URL = the database is not there.
fn install_sql(env: &str, work: &Path, files: &[&str]) -> Result<(), String> {
    use kernway::db::{self, ConnConfig, Kind};
    use kernway::sqlsim::lex::Dialect;
    let url = std::env::var(env).map_err(|_| format!("{NO_TOOL}a database ({env} not set)"))?;
    let oracle = env.contains("ORACLE");
    let j = db_conn(&url, if oracle { "oracle" } else { "mysql" });
    let kind = if oracle { Kind::Oracle } else { Kind::MySql };
    let cfg = ConnConfig {
        name: "matrix".into(),
        kind,
        host: j["host"].as_str().unwrap_or("").into(),
        port: j["port"].as_u64().map(|p| p as u16).filter(|p| *p != 0).unwrap_or(kind.default_port()),
        database: j["database"].as_str().unwrap_or("").into(),
        user: j["user"].as_str().unwrap_or("").into(),
        password: j["password"].as_str().unwrap_or("").into(),
        auto_commit: true,
        ..Default::default()
    };
    let mut drv: Box<dyn db::Driver> = if oracle { Box::new(db::oracle::Oracle::connect(&cfg)?) } else { Box::new(db::mysql::MySql::connect(&cfg)?) };
    for f in files {
        let text = std::fs::read_to_string(work.join(f)).map_err(|e| format!("{f}: {e}"))?;
        for st in db::split_script(&text, if oracle { Dialect::Oracle } else { Dialect::MySql }) {
            drv.query(&st.text, 10).map_err(|e| format!("{f} line {}: {e}", st.line))?;
        }
    }
    Ok(())
}

fn langs() -> Vec<Lang> {
    vec![
        Lang {
            id: "java",
            title: "Java",
            dir: "java",
            file: "Shop.java",
            prepare: |w| {
                if !have("javac", "-version") {
                    return Err(format!("{NO_TOOL}javac"));
                }
                std::fs::create_dir_all(w.join("out")).map_err(|e| e.to_string())?;
                run(w, "javac", &["-g", "-d", "out", "Shop.java"])
            },
            config: |w| json!({ "name": "matrix", "type": "java", "request": "launch", "mainClass": "Shop", "classPaths": [w.join("out")], "sourceRoots": [w] }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "python",
            title: "Python",
            dir: "python",
            file: "shop.py",
            prepare: |_| {
                let ok = Command::new("python3").args(["-c", "import debugpy"]).output().map(|o| o.status.success()).unwrap_or(false);
                if ok { Ok(()) } else { Err(format!("{NO_TOOL}debugpy (python3 -m pip install debugpy)")) }
            },
            config: |w| json!({ "name": "matrix", "type": "debugpy", "request": "launch", "program": w.join("shop.py"), "justMyCode": true }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "node",
            title: "Node.js",
            dir: "node",
            file: "shop.js",
            prepare: |_| if have("node", "--version") { Ok(()) } else { Err(format!("{NO_TOOL}node")) },
            config: |w| json!({ "name": "matrix", "type": "node", "request": "launch", "program": w.join("shop.js") }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "csharp",
            title: "C# / .NET",
            dir: "csharp",
            file: "Shop.cs",
            prepare: |w| {
                if !have("dotnet", "--version") {
                    return Err(format!("{NO_TOOL}dotnet"));
                }
                run(w, "dotnet", &["build", "-c", "Debug", "-o", "out", "--nologo", "-v", "q"])
            },
            config: |w| json!({ "name": "matrix", "type": "coreclr", "request": "launch", "program": w.join("out/Shop.dll"), "cwd": w, "stopAtEntry": false }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        // F# and Visual Basic: the same .NET debugger as C# (netcoredbg); its
        // expressions are C#'s, whatever the language.
        Lang {
            id: "fsharp",
            title: "F#",
            dir: "fsharp",
            file: "Shop.fs",
            prepare: |w| {
                if !have("dotnet", "--version") {
                    return Err(format!("{NO_TOOL}dotnet"));
                }
                run(w, "dotnet", &["build", "-c", "Debug", "-o", "out", "--nologo", "-v", "q"])
            },
            config: |w| json!({ "name": "matrix", "type": "coreclr", "request": "launch", "program": w.join("out/Shop.dll"), "cwd": w, "stopAtEntry": false }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "vbnet",
            title: "Visual Basic",
            dir: "vbnet",
            file: "Shop.vb",
            prepare: |w| {
                if !have("dotnet", "--version") {
                    return Err(format!("{NO_TOOL}dotnet"));
                }
                run(w, "dotnet", &["build", "-c", "Debug", "-o", "out", "--nologo", "-v", "q"])
            },
            config: |w| json!({ "name": "matrix", "type": "coreclr", "request": "launch", "program": w.join("out/Shop.dll"), "cwd": w, "stopAtEntry": false }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "rust",
            title: "Rust (LLDB)",
            dir: "rust",
            file: "src/main.rs",
            prepare: |w| {
                if !have("cargo", "--version") {
                    return Err(format!("{NO_TOOL}cargo"));
                }
                // macOS without Developer Mode: every LLDB session asks for an
                // administrator password — not started from a test.
                if cfg!(target_os = "macos") && Command::new("DevToolsSecurity").arg("-status").output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("disabled")) {
                    return Err(format!("{NO_TOOL}macOS Developer Mode is off — run `sudo DevToolsSecurity -enable` once for LLDB (Rust, C, C++, Swift)"));
                }
                run(w, "cargo", &["build", "-q"])
            },
            config: |w| json!({ "name": "matrix", "type": "lldb", "request": "launch", "program": w.join("target/debug/shop"), "cwd": w }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        // Zig, Objective-C: compiled with debug info, debugged by LLDB as C is.
        // (Nim is not here: its compiler gives LLDB the lines out of order — a
        // stop on a line can come before the code above it ran — so stepping
        // and values cannot be checked; kernway's Nim names / conditions are
        // unit-tested in studio-dap.)
        Lang {
            id: "zig",
            title: "Zig (LLDB)",
            dir: "zig",
            file: "shop.zig",
            prepare: |w| {
                if !have("zig", "version") {
                    return Err(format!("{NO_TOOL}zig"));
                }
                if cfg!(target_os = "macos") && Command::new("DevToolsSecurity").arg("-status").output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("disabled")) {
                    return Err(format!("{NO_TOOL}macOS Developer Mode is off — run `sudo DevToolsSecurity -enable` once for LLDB"));
                }
                run(w, "zig", &["build-exe", "shop.zig", "-O", "Debug"])
            },
            config: |w| json!({ "name": "matrix", "type": "zig", "request": "launch", "program": w.join("shop"), "cwd": w }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "objc",
            title: "Objective-C (LLDB)",
            dir: "objc",
            file: "shop.m",
            prepare: |w| {
                if !cfg!(target_os = "macos") || !have("clang", "--version") {
                    return Err(format!("{NO_TOOL}clang with Foundation (macOS)"));
                }
                if cfg!(target_os = "macos") && Command::new("DevToolsSecurity").arg("-status").output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("disabled")) {
                    return Err(format!("{NO_TOOL}macOS Developer Mode is off — run `sudo DevToolsSecurity -enable` once for LLDB"));
                }
                run(w, "clang", &["-g", "-O0", "-fobjc-arc", "-framework", "Foundation", "shop.m", "-o", "shop"])
            },
            config: |w| json!({ "name": "matrix", "type": "objc", "request": "launch", "program": w.join("shop"), "cwd": w }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "typescript-types",
            title: "TypeScript (types only)",
            dir: "typescript-types",
            file: "shop.ts",
            prepare: |_| if have("node", "--version") { Ok(()) } else { Err(format!("{NO_TOOL}node")) },
            config: |w| json!({ "name": "matrix", "type": "node", "request": "launch", "program": w.join("shop.ts") }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "typescript",
            title: "TypeScript (compiled)",
            dir: "typescript",
            file: "shop.ts",
            prepare: |_| if have("node", "--version") { Ok(()) } else { Err(format!("{NO_TOOL}node")) },
            config: |w| json!({ "name": "matrix", "type": "node", "request": "launch", "program": w.join("shop.ts") }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "shell",
            title: "Shell (bash)",
            dir: "shell",
            file: "shop.sh",
            prepare: |_| Ok(()),
            config: |w| json!({ "name": "matrix", "type": "shell", "request": "launch", "program": w.join("shop.sh"), "args": ["prod"], "target": "local", "stopOnEntry": false }),
            exprs: Exprs { plus_one: "$((count + 1))", twice: "$((count * 2))", cond: "[ $i -eq 2 ]", i: "$i" },
            lacks: &[],
            db: None,
        },
        Lang {
            id: "sh",
            title: "sh (POSIX)",
            dir: "sh",
            file: "shop.sh",
            prepare: |_| Ok(()),
            config: |w| json!({ "name": "matrix", "type": "shell", "request": "launch", "program": w.join("shop.sh"), "target": "local", "stopOnEntry": false }),
            exprs: Exprs { plus_one: "$((count + 1))", twice: "$((count * 2))", cond: "[ $i -eq 2 ]", i: "$i" },
            lacks: &[],
            db: None,
        },
        Lang {
            id: "zsh",
            title: "zsh",
            dir: "zsh",
            file: "shop.zsh",
            prepare: |_| Ok(()),
            config: |w| json!({ "name": "matrix", "type": "shell", "request": "launch", "program": w.join("shop.zsh"), "target": "local", "stopOnEntry": false }),
            exprs: Exprs { plus_one: "$((count + 1))", twice: "$((count * 2))", cond: "[ $i -eq 2 ]", i: "$i" },
            lacks: &[],
            db: None,
        },
        Lang {
            id: "bash-real",
            title: "bash, run for real (macOS bash 3.2)",
            dir: "bash3",
            file: "shop.sh",
            prepare: |_| if have("bash", "--version") { Ok(()) } else { Err(format!("{NO_TOOL}bash")) },
            config: |w| json!({ "name": "matrix", "type": "shell", "request": "launch", "program": w.join("shop.sh"), "simulate": false, "stopOnEntry": false }),
            exprs: Exprs { plus_one: "$((count + 1))", twice: "$((count * 2))", cond: "[ $i -eq 2 ]", i: "$i" },
            lacks: &[],
            db: None,
        },
        Lang {
            id: "bash-docker",
            title: "bash in a container",
            dir: "shell",
            file: "shop.sh",
            prepare: |_| {
                let up = Command::new("docker").args(["inspect", "-f", "{{.State.Running}}", "kernway-studio-sshd"]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "true");
                if up { Ok(()) } else { Err(format!("{NO_TOOL}the container kernway-studio-sshd is not running (tests/support/ssh-docker.sh)")) }
            },
            config: |w| json!({ "name": "matrix", "type": "shell", "request": "launch", "program": w.join("shop.sh"), "args": ["prod"], "target": "docker:kernway-studio-sshd", "stopOnEntry": false }),
            exprs: Exprs { plus_one: "$((count + 1))", twice: "$((count * 2))", cond: "[ $i -eq 2 ]", i: "$i" },
            lacks: &[],
            db: None,
        },
        Lang {
            id: "powershell",
            title: "PowerShell",
            dir: "powershell",
            file: "shop.ps1",
            prepare: |_| Ok(()),
            config: |w| json!({ "name": "matrix", "type": "powershell", "request": "launch", "program": w.join("shop.ps1"), "target": "local", "stopOnEntry": false }),
            exprs: Exprs { plus_one: "$count + 1", twice: "$count * 2", cond: "$i -eq 2", i: "$i" },
            lacks: &[],
            db: None,
        },
        Lang {
            id: "plsql",
            title: "PL/SQL (Oracle, simulated)",
            dir: "plsql",
            file: "shop.pkb",
            prepare: |w| install_sql("KERNWAY_ORACLE_URL", w, &["schema.sql", "shop.pkb"]),
            config: |w| json!({ "name": "matrix", "type": "sql", "request": "launch", "connection": "matrix", "program": "KW_MATRIX_PKG.RUN", "args": { "p_env": "'prod'", "p_result": "NULL" }, "source": w.join("shop.pkb"), "stopOnEntry": false }),
            exprs: Exprs { plus_one: "v_count + 1", twice: "v_count * 2", cond: "i = 2", i: "i" },
            lacks: &[],
            db: Some(("KERNWAY_ORACLE_URL", "oracle")),
        },
        Lang {
            id: "mysql",
            title: "MySQL procedure (simulated)",
            dir: "mysql",
            file: "shop.sql",
            prepare: |w| install_sql("KERNWAY_MYSQL_URL", w, &["shop.sql"]),
            config: |w| json!({ "name": "matrix", "type": "sql", "request": "launch", "connection": "matrix", "program": "kw_matrix_run", "args": { "p_env": "'prod'", "p_result": "@r" }, "source": w.join("shop.sql"), "stopOnEntry": false }),
            exprs: Exprs { plus_one: "v_count + 1", twice: "v_count * 2", cond: "i = 2", i: "i" },
            lacks: &[],
            db: Some(("KERNWAY_MYSQL_URL", "mysql")),
        },
        Lang {
            id: "go",
            title: "Go",
            dir: "go",
            file: "shop.go",
            prepare: |w| {
                if !have("go", "version") {
                    return Err(format!("{NO_TOOL}go"));
                }
                // Delve uses Apple's debugserver: the same as LLDB (see the Rust row).
                if cfg!(target_os = "macos") && Command::new("DevToolsSecurity").arg("-status").output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("disabled")) {
                    return Err(format!("{NO_TOOL}macOS Developer Mode is off — run `sudo DevToolsSecurity -enable` once for Delve (Go)"));
                }
                run(w, "go", &["build", "-gcflags=all=-N -l", "-o", "shop", "."])
            },
            config: |w| json!({ "name": "matrix", "type": "go", "request": "launch", "mode": "exec", "program": w.join("shop") }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "kotlin",
            title: "Kotlin",
            dir: "kotlin",
            file: "Shop.kt",
            prepare: |w| {
                if !have("kotlinc", "-version") {
                    return Err(format!("{NO_TOOL}kotlinc"));
                }
                // With Kotlin's own library in the jar (a Gradle / Maven project has it on its class path).
                run(w, "kotlinc", &["Shop.kt", "-include-runtime", "-d", "shop.jar"])
            },
            config: |w| json!({ "name": "matrix", "type": "kotlin", "request": "launch", "mainClass": "ShopKt", "classPaths": [w.join("shop.jar")], "sourceRoots": [w] }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        // Scala, Groovy, Clojure: kernway's JVM debugger (as Java), the program
        // started by the language's own runner. Expressions are evaluated by
        // that debugger, in Java syntax, whatever the language.
        Lang {
            id: "scala",
            title: "Scala",
            dir: "scala",
            file: "Shop.scala",
            prepare: |w| {
                if !have("scala-cli", "version") {
                    return Err(format!("{NO_TOOL}scala-cli"));
                }
                // The first compile starts scala-cli's build server: not in the debug session's time.
                run(w, "scala-cli", &["compile", "Shop.scala"])
            },
            config: |w| json!({ "name": "matrix", "type": "scala", "request": "launch", "runner": "scala", "program": w.join("Shop.scala"), "cwd": w }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "groovy",
            title: "Groovy",
            dir: "groovy",
            file: "shop.groovy",
            prepare: |_| if have("groovy", "--version") { Ok(()) } else { Err(format!("{NO_TOOL}groovy")) },
            config: |w| json!({ "name": "matrix", "type": "groovy", "request": "launch", "program": w.join("shop.groovy"), "cwd": w }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
        Lang {
            id: "clojure",
            title: "Clojure",
            dir: "clojure",
            file: "shop.clj",
            prepare: |w| {
                if !have("clojure", "--version") {
                    return Err(format!("{NO_TOOL}clojure"));
                }
                // The first run fetches Clojure itself.
                run(w, "clojure", &["-M", "-e", "1"])
            },
            config: |w| json!({ "name": "matrix", "type": "clojure", "request": "launch", "runner": "clojure", "program": w.join("shop.clj"), "cwd": w }),
            exprs: C_LIKE,
            lacks: &[],
            db: None,
        },
    ]
}

// ------------------------------------------------------------------ cells

#[derive(Clone, Debug)]
enum Cell {
    Pass,
    Fail(String),
    NotSupported(String),
    NoTool(String),
}

impl Cell {
    fn mark(&self) -> String {
        match self {
            Cell::Pass => "✓".into(),
            Cell::Fail(_) => "✗".into(),
            Cell::NotSupported(_) => "—".into(),
            Cell::NoTool(_) => "·".into(),
        }
    }
}

/// What each cell checks: its purpose, what goes in, what must come out —
/// so a ✗ says what a person would not get.
struct Feature {
    name: &'static str,
    purpose: &'static str,
    input: &'static str,
    expect: &'static str,
}

const FEATURES: &[Feature] = &[
    Feature { name: "Stops at a breakpoint", purpose: "Debugging starts and halts where the person asked", input: "a line breakpoint on the STOP line; Debug", expect: "paused on the STOP line" },
    Feature { name: "Evaluate", purpose: "An expression of the language is computed in the paused frame", input: "evaluate `count + 1`", expect: "4" },
    Feature { name: "Watch add / remove", purpose: "A watched expression is computed at every stop and can be removed", input: "watch `count * 2`, then remove it", expect: "6, then no such watch" },
    Feature { name: "Step over", purpose: "Step Over runs one line", input: "Step Over on the STOP line", expect: "paused on the CALL line" },
    Feature { name: "Step into", purpose: "Step Into enters the called function", input: "Step Into on the CALL line", expect: "paused in total() (INTO line)" },
    Feature { name: "Step out", purpose: "Step Out returns to the caller", input: "Step Out in total()", expect: "paused back on the CALL line (or the next)" },
    Feature { name: "Conditional breakpoint", purpose: "A breakpoint with a condition stops only when it holds", input: "breakpoint on LOOP with `i == 2`; Debug again", expect: "paused on LOOP with i = 2" },
    Feature { name: "Stop", purpose: "Stop ends the program and the session", input: "Stop", expect: "the debugger detached" },
    Feature { name: "Go to declaration", purpose: "The language server finds where a function is declared", input: "Go to Declaration on `total` in the CALL line", expect: "the line declaring total()" },
];

// ------------------------------------------------------------------ the language's own concepts

/// One concept of a language (concepts.json next to its program): what it
/// is, why it is checked, how it is declared, and what must be seen — in
/// its value at a glance and among its children once opened.
#[derive(serde::Deserialize)]
struct Concept {
    concept: String,
    purpose: String,
    var: String,
    input: String,
    #[serde(default)]
    glance: Vec<String>,
    #[serde(default)]
    children: Vec<String>,
}

struct ConceptResult {
    concept: String,
    purpose: String,
    input: String,
    expect: String,
    seen: String,
    cell: Cell,
}

/// Each concept of the program at the STOP line: its value, and its children.
fn check_concepts(ui: &mut Ui, dir: &Path, roots: &[J]) -> Vec<ConceptResult> {
    let Ok(text) = std::fs::read_to_string(dir.join("concepts.json")) else { return vec![] };
    let list: Vec<Concept> = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", dir.join("concepts.json").display()));
    let mut out = vec![];
    for c in list {
        let mut expect = vec![];
        if !c.glance.is_empty() {
            expect.push(format!("value shows {}", c.glance.join(", ")));
        }
        if !c.children.is_empty() {
            expect.push(format!("opened: {}", c.children.join(", ")));
        }
        // At the top, or in a group the person opens (Parameters, Globals,
        // Session variables…: roots without a value of their own).
        let mut found = find(roots, &c.var).cloned();
        if found.is_none() {
            for g in roots.iter().filter(|r| r["value"].as_str().unwrap_or("").is_empty() && r["variablesReference"].as_u64().unwrap_or(0) > 0) {
                if let Ok(kids) = children(ui, g)
                    && let Some(v) = find(&kids, &c.var)
                {
                    found = Some(v.clone());
                    break;
                }
            }
        }
        let (seen, cell) = match found {
            None => {
                let names: Vec<&str> = roots.iter().filter_map(|r| r["name"].as_str()).collect();
                (String::from("(no such variable)"), Cell::Fail(format!("no `{}` among the variables {names:?}", c.var)))
            }
            Some(v) => {
                let value = v["value"].as_str().unwrap_or("").to_string();
                let mut why = vec![];
                let missing: Vec<&String> = c.glance.iter().filter(|g| !value.contains(g.as_str())).collect();
                if !missing.is_empty() {
                    why.push(format!("value {value:?} lacks {missing:?}"));
                }
                let mut seen = value.clone();
                if !c.children.is_empty() {
                    match children(ui, &v) {
                        Ok(kids) => {
                            let all = J::from(kids.clone()).to_string();
                            let missing: Vec<&String> = c.children.iter().filter(|g| !all.contains(g.as_str())).collect();
                            let shown: Vec<String> = kids.iter().take(6).map(|k| format!("{} = {}", k["name"].as_str().unwrap_or(""), k["value"].as_str().unwrap_or(""))).collect();
                            seen = format!("{seen} ▸ {}", shown.join("; "));
                            if !missing.is_empty() {
                                why.push(format!("opened, lacks {missing:?}: {}", shown.join("; ")));
                            }
                        }
                        Err(e) => why.push(e),
                    }
                }
                (seen, if why.is_empty() { Cell::Pass } else { Cell::Fail(why.join("; ")) })
            }
        };
        out.push(ConceptResult { concept: c.concept, purpose: c.purpose, input: c.input, expect: expect.join("; "), seen, cell });
    }
    out
}

/// Line (1-based) of the marker comment in the file.
fn line_of(text: &str, marker: &str) -> u64 {
    // `// STOP`, `# STOP`, SQL's `-- STOP`, Lisp's `; STOP`, Visual Basic's `' STOP`.
    text.lines().position(|l| ["//", "#", "--", ";", "'"].iter().any(|c| l.trim_end().ends_with(&format!("{c} {marker}")))).map(|i| i as u64 + 1).unwrap_or_else(|| panic!("no {marker} marker"))
}

fn vars_of(v: &J) -> Vec<J> {
    v["variables"].as_array().cloned().or_else(|| v.as_array().cloned()).unwrap_or_default()
}

fn find<'a>(vars: &'a [J], name: &str) -> Option<&'a J> {
    vars.iter().find(|v| v["name"].as_str().map(|n| n.trim_start_matches('$')).is_some_and(|n| n == name || n.eq_ignore_ascii_case(name)))
}

/// Children of an expandable value (its variablesReference).
fn children(ui: &mut Ui, v: &J) -> Result<Vec<J>, String> {
    let r = v["variablesReference"].as_u64().ok_or_else(|| format!("{} cannot be opened (no children): {}", v["name"], v))?;
    Ok(vars_of(&ui.tool("debug_variables", json!({ "variables_reference": r }), 20)?))
}

fn paused_line(st: &J) -> Option<u64> {
    st["location"]["line"].as_u64()
}

/// The scenario for one language: its cells, in FEATURES' order.
fn scenario(ui: &mut Ui, lang: &Lang, concepts_out: &mut Vec<ConceptResult>) -> Vec<Cell> {
    let mut cells: Vec<Cell> = vec![];
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/matrix").join(lang.dir);
    let work = ui.home.join("work").join(lang.id);
    let _ = std::fs::remove_dir_all(&work);
    copy_dir(&src, &work);
    let work = work.canonicalize().unwrap_or(work);
    let file = work.join(lang.file);
    let text = std::fs::read_to_string(&file).unwrap();
    let (stop, call, into, lp) = (line_of(&text, "STOP"), line_of(&text, "CALL"), line_of(&text, "INTO"), line_of(&text, "LOOP"));
    ui.harness.state_mut().open_folder_for_test(work.clone());
    ui.harness.run_steps(3);
    let f = file.display().to_string();
    if let Err(e) = (lang.prepare)(&work) {
        // No debugging here; the language server's part is still checked.
        let c = if e.starts_with(NO_TOOL) { Cell::NoTool(e) } else { Cell::Fail(format!("build: {e}")) };
        let mut v: Vec<Cell> = FEATURES[..FEATURES.len() - 1].iter().map(|_| c.clone()).collect();
        v.push(declaration(ui, &f, &text, call));
        return v;
    }
    if let Some((env, kind)) = lang.db {
        let conn = db_conn(&std::env::var(env).unwrap_or_default(), kind);
        ui.harness.state_mut().module_probe_for_test("db", "add_connection", json!({ "config": conn }));
        ui.harness.run_steps(2);
    }
    let setup = ui
        .tool("debug_config_set", json!({ "config": (lang.config)(&work) }), 10)
        .and_then(|_| ui.tool("debug_breakpoint_set", json!({ "path": f, "line": stop }), 10))
        .and_then(|_| ui.tool("debug_start", json!({ "name": "matrix" }), 120));
    if let Err(e) = setup {
        let c = if e.contains("not installed") || e.contains("download") { Cell::NoTool(e) } else { Cell::Fail(format!("start: {e}")) };
        return FEATURES.iter().map(|_| c.clone()).collect();
    }
    // 1. Stops at the breakpoint.
    let st = ui.tool("debug_wait", json!({ "timeout_ms": 120_000 }), 130).unwrap_or_else(|e| json!({ "error": e }));
    let at_stop = paused_line(&st) == Some(stop);
    let log = if at_stop { String::new() } else { ui.tool("run_output", json!({ "lines": 15 }), 10).map(|o| o.to_string()).unwrap_or_default() };
    if !at_stop {
        let _ = ui.tool("debug_stop", json!({ "name": "*" }), 20);
        // macOS without Developer Mode: LLDB waits for an administrator password.
        let first = if log.contains("Developer Mode is off") {
            Cell::NoTool("macOS Developer Mode is off: LLDB needs `sudo DevToolsSecurity -enable` once (or an administrator password at each session)".into())
        } else {
            Cell::Fail(format!("expected a stop at line {stop}: {st} — Run window: {log}"))
        };
        let rest = if matches!(first, Cell::NoTool(_)) { first.clone() } else { Cell::Fail("no stop at the breakpoint".into()) };
        cells.push(first);
        while cells.len() < FEATURES.len() - 1 {
            cells.push(rest.clone());
        }
        cells.push(declaration(ui, &f, &text, call));
        return cells;
    }
    cells.push(Cell::Pass);
    // The language's own concepts (concepts.json): checked here, reported apart.
    let roots = ui.tool("debug_variables", json!({}), 30).map(|v| vars_of(&v)).unwrap_or_default();
    concepts_out.extend(check_concepts(ui, &src, &roots));
    // 6. Evaluate.
    cells.push(match ui.tool("debug_evaluate", json!({ "expression": lang.exprs.plus_one }), 30) {
        Ok(r) if r.to_string().contains('4') => Cell::Pass,
        Ok(r) => Cell::Fail(format!("count + 1 = {r}")),
        Err(e) => Cell::Fail(e),
    });
    // 7. Watch.
    cells.push(match ui.tool("debug_watch_add", json!({ "expression": lang.exprs.twice }), 30) {
        Err(e) if e.contains("not supported") => Cell::NotSupported(e),
        Err(e) => Cell::Fail(e),
        Ok(_) => {
            let mut seen = String::new();
            for _ in 0..40 {
                seen = ui.tool("debug_watches", json!({}), 10).map(|w| w.to_string()).unwrap_or_default();
                if seen.contains('6') {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let removed = ui.tool("debug_watch_remove", json!({ "expression": lang.exprs.twice }), 10).map(|w| !w.to_string().contains(lang.exprs.twice)).unwrap_or(false);
            if !seen.contains('6') { Cell::Fail(format!("count * 2 watched as {seen}")) } else if !removed { Cell::Fail("not removed".into()) } else { Cell::Pass }
        }
    });
    // 8–10. Stepping.
    // The line it stopped on — and where, when it is not this file.
    let step = |ui: &mut Ui, kind: &str| -> Result<Option<u64>, String> {
        ui.tool("debug_step", json!({ "kind": kind }), 20)?;
        let st = ui.tool("debug_wait", json!({ "timeout_ms": 30_000 }), 40)?;
        let path = st["location"]["path"].as_str().unwrap_or("");
        if !path.is_empty() && !path.ends_with(lang.file.rsplit('/').next().unwrap_or(lang.file)) {
            return Err(format!("stopped in {path}:{} ({})", st["location"]["line"], st["top_frames"]));
        }
        if std::env::var_os("KERNWAY_MATRIX_TRACE").is_some() {
            eprintln!("[step {kind}] {st}");
        }
        Ok(paused_line(&st))
    };
    cells.push(match step(ui, "over") {
        Ok(Some(l)) if l == call => Cell::Pass,
        r => Cell::Fail(format!("step over: expected line {call}, got {r:?}")),
    });
    cells.push(match step(ui, "into") {
        // The function's first line (some debuggers stop on its signature line first).
        Ok(Some(l)) if l == into || l + 1 == into || l + 2 == into => Cell::Pass,
        r => Cell::Fail(format!("step into: expected line {into}, got {r:?}")),
    });
    cells.push(match step(ui, "out") {
        Ok(Some(l)) if l == call || l == call + 1 => Cell::Pass,
        r => Cell::Fail(format!("step out: expected line {call} or {}, got {r:?}", call + 1)),
    });
    // 11. Conditional breakpoint in the loop: stops when i == 2.
    let _ = ui.tool("debug_breakpoint_remove", json!({ "path": f, "line": stop }), 10);
    cells.push(match ui.tool("debug_breakpoint_set", json!({ "path": f, "line": lp, "condition": lang.exprs.cond }), 10) {
        Err(e) => Cell::Fail(e),
        Ok(_) => {
            // Back into total() for the loop: restart is not needed — the program goes on from
            // here; total() already ran, so run it again from the start.
            let _ = ui.tool("debug_stop", json!({ "name": "*" }), 30);
            let _ = wait_detached(ui);
            match ui.tool("debug_start", json!({ "name": "matrix" }), 120).and_then(|_| ui.tool("debug_wait", json!({ "timeout_ms": 120_000 }), 130)) {
                Ok(st) if paused_line(&st) == Some(lp) => match ui.tool("debug_evaluate", json!({ "expression": lang.exprs.i }), 30) {
                    Ok(r) if r.to_string().contains('2') => Cell::Pass,
                    r => Cell::Fail(format!("stopped in the loop with i = {r:?}, not 2")),
                },
                r => Cell::Fail(format!("expected a stop at line {lp}: {r:?}")),
            }
        }
    });
    // 12. Stop.
    let _ = ui.tool("debug_stop", json!({ "name": "*" }), 30);
    cells.push(if wait_detached(ui) { Cell::Pass } else { Cell::Fail("still running after Stop".into()) });
    let _ = ui.tool("debug_breakpoints_clear", json!({}), 10);
    // 13. Go to declaration (the language's server), whatever the debugger did.
    cells.push(declaration(ui, &f, &text, call));
    cells
}

/// Go to Declaration on `total` in the CALL line: the line declaring it.
fn declaration(ui: &mut Ui, f: &str, text: &str, call: u64) -> Cell {
    // `total(items)`, Lisp's `(total items)`, F#'s `total items`: a column inside the name.
    let col = text.lines().nth(call as usize - 1).and_then(|l| l.find("otal")).map(|c| c as u64).unwrap_or(1);
    let def = text
        .lines()
        .position(|l| ((l.contains("total(") || l.contains("Total(")) && !l.contains("CALL") && !l.contains(" = ")) || l.contains("(defn total") || l.contains("let total "))
        .map(|i| i as u64 + 1)
        .unwrap_or(0);
    match ui.tool("code_navigate", json!({ "path": f, "action": "declaration", "line": call, "column": col, "timeout_ms": 90_000 }), 100) {
        Ok(r) => {
            let s = r.to_string();
            if s.contains(&format!("\"line\":{def}")) || s.contains(&format!(":{def}")) { Cell::Pass } else { Cell::Fail(format!("declaration of total at line {def}, answered {}", &s[..s.len().min(300)])) }
        }
        Err(e) if e.contains("no language server") || e.contains("not installed") => Cell::NoTool(e),
        Err(e) => Cell::Fail(e),
    }
}

fn wait_detached(ui: &mut Ui) -> bool {
    for _ in 0..100 {
        if ui.tool("debug_state", json!({}), 5).is_ok_and(|s| s["state"] == "detached") {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

#[test]
fn every_language_through_the_same_scenario() {
    let only: Option<Vec<String>> = std::env::var("KERNWAY_MATRIX").ok().map(|s| s.split(',').map(|x| x.trim().to_string()).collect());
    let langs: Vec<Lang> = langs().into_iter().filter(|l| only.as_ref().is_none_or(|o| o.iter().any(|x| x == l.id))).collect();
    let mut ui = Ui::start();
    let mut table: Vec<(&str, Vec<Cell>)> = vec![];
    let mut per_lang: Vec<(&str, Vec<ConceptResult>)> = vec![];
    for l in &langs {
        eprintln!("== {}", l.title);
        let mut concepts = vec![];
        let mut cells = scenario(&mut ui, l, &mut concepts);
        per_lang.push((l.title, concepts));
        for (feat, why) in l.lacks {
            if let Some(i) = FEATURES.iter().position(|f| f.name == *feat) {
                cells[i] = Cell::NotSupported(why.to_string());
            }
        }
        table.push((l.title, cells));
    }
    // The table: features down, languages across.
    let mut md = String::from("# Language matrix\n\n✓ works · ✗ broken · — not supported · · toolchain not installed\n\n| Feature |");
    for (t, _) in &table {
        md.push_str(&format!(" {t} |"));
    }
    md.push_str("\n|---|");
    for _ in &table {
        md.push_str(":-:|");
    }
    md.push('\n');
    for (i, f) in FEATURES.iter().enumerate() {
        md.push_str(&format!("| {} |", f.name));
        for (_, cells) in &table {
            md.push_str(&format!(" {} |", cells.get(i).map(Cell::mark).unwrap_or_default()));
        }
        md.push('\n');
    }
    let mut notes = String::new();
    for (t, cells) in &table {
        for (i, c) in cells.iter().enumerate() {
            let why = match c {
                Cell::Fail(w) => format!("✗ {w}"),
                Cell::NotSupported(w) => format!("— {w}"),
                Cell::NoTool(w) => format!("· {w}"),
                Cell::Pass => continue,
            };
            notes.push_str(&format!("* **{t} — {}**: {}\n", FEATURES[i].name, why.replace('\n', " ")));
        }
    }
    // Each language's own concepts.
    for (t, rows) in &per_lang {
        if rows.is_empty() {
            continue;
        }
        let ok = rows.iter().filter(|r| matches!(r.cell, Cell::Pass)).count();
        md.push_str(&format!("\n## {t} — its own concepts ({ok}/{} shown right)\n\n| | Concept | Purpose | Input | Expected | Seen |\n|:-:|---|---|---|---|---|\n", rows.len()));
        for r in rows {
            let seen = r.seen.replace('|', "\\|");
            let seen = if seen.chars().count() > 120 { format!("{}…", seen.chars().take(120).collect::<String>()) } else { seen };
            md.push_str(&format!("| {} | {} | {} | `{}` | {} | {} |\n", r.cell.mark(), r.concept, r.purpose, r.input.replace('|', "\\|"), r.expect.replace('|', "\\|"), seen));
        }
        for r in rows {
            if let Cell::Fail(w) = &r.cell {
                notes.push_str(&format!("* **{t} — {}**: ✗ {}\n", r.concept, w.replace('\n', " ")));
            }
        }
    }
    md.push_str("\n## What each row checks\n\n| Feature | Purpose | Input | Expected |\n|---|---|---|---|\n");
    for f in FEATURES {
        md.push_str(&format!("| {} | {} | {} | {} |\n", f.name, f.purpose, f.input, f.expect));
    }
    if !notes.is_empty() {
        md.push_str("\n## Why\n\n");
        md.push_str(&notes);
    }
    eprintln!("\n{md}");
    let out = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/language-matrix.md");
    let _ = std::fs::write(&out, &md);
    let _ = std::fs::remove_dir_all(&ui.home);
    let fails: usize = table.iter().map(|(_, c)| c.iter().filter(|x| matches!(x, Cell::Fail(_))).count()).sum::<usize>()
        + per_lang.iter().map(|(_, r)| r.iter().filter(|x| matches!(x.cell, Cell::Fail(_))).count()).sum::<usize>();
    assert_eq!(fails, 0, "{fails} broken cells — see the table above ({})", out.display());
}
