//! Which language server serves which file, where it is, and how kernway
//! installs it (into `<config dir>/kernway/tools/<server>/`, never globally):
//!
//! | Language | Server | Installed with |
//! |---|---|---|
//! | Rust | rust-analyzer | its GitHub release binary |
//! | Python | pyright | `npm install` (Node.js) |
//! | TypeScript / JavaScript | typescript-language-server | `npm install` (Node.js) |
//! | Java | Eclipse JDT LS (jdtls) | the eclipse.org tarball (Java 21+) |
//! | C# | csharp-ls | `dotnet tool install` (.NET SDK) |
//! | Go | gopls | `go install` (Go) |
//! | Swift | sourcekit-lsp | comes with Swift (Xcode / Command Line Tools on macOS) |
//! | C / C++ / Objective-C | clangd | comes with LLVM (Xcode / Command Line Tools on macOS) |
//! | kernway-lang | `kwl lsp` | built from the kernway-lang repository (`cargo build --release -p kwl_cli`) |
//!
//! A server already on PATH (or named by `KERNWAY_LSP_<SERVER>`) is used as is.
//! kernway-lang's `kwl` can also be named per project, in the person's own
//! config folder (`<config dir>/kernway-studio/kwl-paths.json`, keyed by the
//! project's canonical path) — never in the project: a cloned repository
//! must not choose a program that kernway runs on opening it. Used by the
//! editor and the code index alike, ahead of PATH ([`Server::configured`]).

use std::path::{Path, PathBuf};
use std::process::Command;

type Found = std::collections::HashMap<(Server, String), (std::time::Instant, Option<PathBuf>)>;
/// [`Server::find`]'s answers.
static CACHE: std::sync::Mutex<Option<Found>> = std::sync::Mutex::new(None);
/// The open project (its `.kernway/workspace.json` may name the servers).
static PROJECT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// The project now open: [`Server::find`] reads its server paths.
pub fn set_project(root: Option<&Path>) {
    *PROJECT.lock().unwrap_or_else(|e| e.into_inner()) = root.map(Path::to_path_buf);
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn project() -> Option<PathBuf> {
    PROJECT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// `KERNWAY_LSP_<SERVER>` when set and not empty.
fn env_path(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|p| !p.is_empty())
}

#[cfg(test)]
thread_local! {
    /// A test's own per-project paths file (the real one is the person's).
    static PATHS_FILE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// The person's per-project server paths: `{ "<canonical root>": { "kwl": "/abs/kwl" } }`.
fn paths_file() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(p) = PATHS_FILE.with(|f| f.borrow().clone()) {
        return Some(p);
    }
    Some(crate::settings::config_dir()?.join("kwl-paths.json"))
}

fn root_key(root: &Path) -> String {
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf()).to_string_lossy().into_owned()
}

/// Name (or forget, `None`) the `kwl` of the project at `root`, in the
/// person's config folder.
pub fn set_project_kwl(root: &Path, kwl: Option<&Path>) -> std::io::Result<()> {
    let f = paths_file().ok_or_else(|| std::io::Error::other("no config directory"))?;
    let mut all: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    match kwl {
        Some(p) => {
            all.insert(root_key(root), serde_json::json!({ "kwl": p }));
        }
        None => {
            all.remove(&root_key(root));
        }
    }
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&f, serde_json::to_string_pretty(&serde_json::Value::Object(all)).unwrap_or_default())?;
    *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Server {
    RustAnalyzer,
    Pyright,
    TypeScript,
    Jdtls,
    CSharpLs,
    Gopls,
    /// Swift: part of the Swift toolchain, never downloaded.
    SourceKit,
    /// C, C++, Objective-C: part of LLVM, never downloaded.
    Clangd,
    /// Assembly (GNU as, NASM, MASM…; x86, ARM, RISC-V…).
    AsmLsp,
    /// JetBrains' kotlin-lsp (IntelliJ's Kotlin plugin as a language server).
    KotlinLsp,
    /// groovy-language-server: Groovy, Gradle build scripts, Jenkinsfiles.
    GroovyLs,
    /// kernway-lang's own compiler: `kwl lsp`.
    Kwl,
}

impl Server {
    pub const ALL: [Server; 12] = [Server::RustAnalyzer, Server::Pyright, Server::TypeScript, Server::Jdtls, Server::CSharpLs, Server::Gopls, Server::SourceKit, Server::Clangd, Server::AsmLsp, Server::KotlinLsp, Server::GroovyLs, Server::Kwl];

    /// Comes with a toolchain (Swift, LLVM): found, not installed by kernway.
    pub fn bundled_with_toolchain(self) -> bool {
        matches!(self, Server::SourceKit | Server::Clangd)
    }

    pub fn name(self) -> &'static str {
        match self {
            Server::RustAnalyzer => "rust-analyzer",
            Server::Pyright => "pyright",
            Server::TypeScript => "typescript-language-server",
            Server::Jdtls => "jdtls",
            Server::CSharpLs => "csharp-ls",
            Server::Gopls => "gopls",
            Server::SourceKit => "sourcekit-lsp",
            Server::Clangd => "clangd",
            Server::AsmLsp => "asm-lsp",
            Server::KotlinLsp => "kotlin-lsp",
            Server::GroovyLs => "groovy-language-server",
            Server::Kwl => "kwl",
        }
    }

    pub fn language(self) -> &'static str {
        match self {
            Server::RustAnalyzer => "Rust",
            Server::Pyright => "Python",
            Server::TypeScript => "TypeScript / JavaScript",
            Server::Jdtls => "Java",
            Server::CSharpLs => "C#",
            Server::Gopls => "Go",
            Server::SourceKit => "Swift",
            Server::Clangd => "C / C++ / Objective-C",
            Server::AsmLsp => "Assembly",
            Server::KotlinLsp => "Kotlin",
            Server::GroovyLs => "Groovy / Gradle",
            Server::Kwl => "Kernway",
        }
    }

    /// The server of a file, by extension.
    pub fn for_path(p: &Path) -> Option<Server> {
        Some(match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "rs" => Server::RustAnalyzer,
            "py" | "pyi" => Server::Pyright,
            "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => Server::TypeScript,
            "java" => Server::Jdtls,
            "cs" => Server::CSharpLs,
            "go" => Server::Gopls,
            "swift" => Server::SourceKit,
            "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "m" | "mm" => Server::Clangd,
            "s" | "asm" | "nasm" | "yasm" => Server::AsmLsp,
            "kt" | "kts" => Server::KotlinLsp,
            "groovy" | "gradle" | "gvy" | "gy" | "gsh" => Server::GroovyLs,
            "kwl" | "kwli" => Server::Kwl,
            _ => return None,
        })
    }

    /// Files / folders marking a project root for this server (nearest wins).
    fn markers(self) -> &'static [&'static str] {
        match self {
            Server::RustAnalyzer => &["Cargo.toml"],
            Server::Pyright => &["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt", "pyrightconfig.json"],
            Server::TypeScript => &["tsconfig.json", "jsconfig.json", "package.json"],
            Server::Jdtls => &["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"],
            Server::CSharpLs => &["*.sln", "*.csproj"],
            Server::Gopls => &["go.work", "go.mod"],
            Server::SourceKit => &["Package.swift", "*.xcodeproj", "*.xcworkspace"],
            Server::Clangd => &["compile_commands.json", "compile_flags.txt", ".clangd", "CMakeLists.txt", "Makefile"],
            Server::GroovyLs => &["settings.gradle", "build.gradle", "pom.xml", ".git"],
            Server::KotlinLsp => &["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"],
            Server::AsmLsp => &[".asm-lsp.toml", "compile_flags.txt", "compile_commands.json", "Makefile", ".git"],
            // No project file yet: the opened folder is the root.
            Server::Kwl => &[],
        }
    }

    /// The project root of `file` for this server: for Cargo / Maven / Gradle
    /// the outermost marker under `top` (a workspace), else the nearest.
    pub fn root(self, file: &Path, top: Option<&Path>) -> PathBuf {
        let has = |d: &Path| {
            self.markers().iter().any(|m| match m.strip_prefix("*.") {
                Some(ext) => std::fs::read_dir(d).is_ok_and(|rd| rd.flatten().any(|e| e.path().extension().is_some_and(|x| x == ext))),
                None => d.join(m).exists(),
            })
        };
        let outermost = matches!(self, Server::RustAnalyzer | Server::Jdtls | Server::CSharpLs | Server::KotlinLsp | Server::GroovyLs);
        let mut found: Option<PathBuf> = None;
        let mut d = file.parent();
        while let Some(dir) = d {
            if has(dir) {
                found = Some(dir.to_path_buf());
                if !outermost {
                    break;
                }
            }
            if top.is_some_and(|t| t == dir) {
                break;
            }
            d = dir.parent();
        }
        found.or_else(|| top.map(Path::to_path_buf)).unwrap_or_else(|| file.parent().unwrap_or(file).to_path_buf())
    }

    /// The manifest's name of the tool (tools/manifest.json).
    fn tool_name(self) -> &'static str {
        self.name()
    }

    /// `<config dir>/kernway/tools/<server>/<pinned version>` — versions side by side.
    fn tools(self) -> Option<PathBuf> {
        let v = crate::tools::version(self.tool_name()).unwrap_or("current");
        Some(crate::settings::config_dir()?.join("tools").join(self.name()).join(v))
    }

    fn env_override(self) -> String {
        format!("KERNWAY_LSP_{}", self.name().to_ascii_uppercase().replace('-', "_"))
    }

    /// Node.js scripts (pyright, typescript-language-server): the script in kernway's copy.
    fn node_entry(self) -> Option<PathBuf> {
        let entry = crate::tools::tool(self.tool_name())?["entry"].as_str()?;
        Some(self.tools()?.join(entry)).filter(|p| p.is_file())
    }

    /// How to start it: program and arguments.
    pub fn command(self, root: &Path) -> Option<(PathBuf, Vec<String>)> {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        if let Some(p) = env_path(&self.env_override()).or_else(|| self.configured(root).map(|p| p.to_string_lossy().into_owned())) {
            let a = match self {
                Server::Pyright | Server::TypeScript | Server::KotlinLsp => args(&["--stdio"]),
                Server::Kwl => args(&["lsp"]),
                Server::Jdtls => vec!["-data".into(), jdtls_data(root).to_string_lossy().into()],
                _ => vec![],
            };
            return Some((PathBuf::from(p), a));
        }
        match self {
            Server::Pyright | Server::TypeScript => {
                // kernway's copy runs with node; else one on PATH.
                if let (Some(entry), Some(node)) = (self.node_entry(), node()) {
                    return Some((node, vec![entry.to_string_lossy().into(), "--stdio".into()]));
                }
                Some((self.find()?, args(&["--stdio"])))
            }
            Server::RustAnalyzer | Server::CSharpLs | Server::Gopls | Server::SourceKit | Server::Clangd | Server::AsmLsp => Some((self.find()?, vec![])),
            Server::KotlinLsp => Some((self.find()?, args(&["--stdio"]))),
            Server::Kwl => Some((self.find()?, args(&["lsp"]))),
            Server::GroovyLs => {
                let p = self.find()?;
                if p.extension().is_some_and(|e| e == "jar") {
                    let java = crate::dap::providers::which(&["java"], "KERNWAY_JAVA")?;
                    return Some((java, vec!["-jar".into(), p.to_string_lossy().into()]));
                }
                Some((p, vec![]))
            }
            Server::Jdtls => {
                // kernway's copy started with java, else a `jdtls` script on PATH.
                let home = self.tools()?;
                let Some(launcher) = std::fs::read_dir(home.join("plugins")).ok().and_then(|rd| {
                    rd.flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("org.eclipse.equinox.launcher_") && n.to_string_lossy().ends_with(".jar")))
                }) else {
                    let p = crate::dap::providers::which(&["jdtls"], "KERNWAY_JDTLS_SCRIPT")?;
                    return Some((p, vec!["-data".into(), jdtls_data(root).to_string_lossy().into()]));
                };
                let java = crate::dap::providers::which(&["java"], "KERNWAY_JAVA")?;
                // One configuration folder per OS (and CPU: *_arm on ARM).
                let arm = std::env::consts::ARCH == "aarch64";
                let config = match (std::env::consts::OS, arm) {
                    ("macos", true) if home.join("config_mac_arm").is_dir() => "config_mac_arm",
                    ("macos", _) => "config_mac",
                    ("windows", _) => "config_win",
                    (_, true) if home.join("config_linux_arm").is_dir() => "config_linux_arm",
                    _ => "config_linux",
                };
                let mut a = args(&[
                    "-Declipse.application=org.eclipse.jdt.ls.core.id1",
                    "-Dosgi.bundles.defaultStartLevel=4",
                    "-Declipse.product=org.eclipse.jdt.ls.core.product",
                    "-Dlog.level=WARNING",
                    "-Xmx1G",
                    "--add-modules=ALL-SYSTEM",
                    "--add-opens",
                    "java.base/java.util=ALL-UNNAMED",
                    "--add-opens",
                    "java.base/java.lang=ALL-UNNAMED",
                    "-jar",
                ]);
                a.push(launcher.to_string_lossy().into());
                a.push("-configuration".into());
                a.push(home.join(config).to_string_lossy().into());
                a.push("-data".into());
                a.push(jdtls_data(root).to_string_lossy().into());
                Some((java, a))
            }
        }
    }

    /// Work before the server starts in `root` (on the starting thread).
    /// C#: a project never restored (a fresh clone) has no `obj/project.assets.json`
    /// and csharp-ls would report every implicit `using` as missing: `dotnet restore`
    /// first, as Rider does when it opens a project.
    pub fn prepare(self, root: &Path) {
        if self != Server::CSharpLs {
            return;
        }
        let projects: Vec<PathBuf> = std::fs::read_dir(root)
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "csproj" || x == "sln")).collect())
            .unwrap_or_default();
        if projects.is_empty() || root.join("obj").join("project.assets.json").is_file() {
            return;
        }
        if let Some(dotnet) = crate::dap::providers::which(&["dotnet"], "KERNWAY_DOTNET") {
            let _ = studio_sys::process::command(dotnet).args(["restore", "--verbosity", "quiet"]).current_dir(root).output();
        }
    }

    /// `initializationOptions` of the `initialize` request.
    pub fn init_options(self) -> serde_json::Value {
        match self {
            // The TypeScript kernway installed (5.x), when the project has none of its own.
            Server::TypeScript => {
                let lib = crate::tools::version("typescript")
                    .and_then(|v| Some(crate::settings::config_dir()?.join("tools").join("typescript").join(v).join("package").join("lib")))
                    .filter(|p| p.is_dir());
                match lib {
                    Some(lib) => serde_json::json!({ "tsserver": { "path": lib.join("tsserver.js"), "fallbackPath": lib } }),
                    None => serde_json::Value::Null,
                }
            }
            _ => serde_json::Value::Null,
        }
    }

    /// An installed, working server (override, kernway's copy, or PATH).
    /// Where the server is (cached for 10 s: the UI asks every frame, and
    /// rustup's `rust-analyzer` proxy takes most of a second to answer).
    /// The open project's own path for it counts ([`set_project`]).
    pub fn find(self) -> Option<PathBuf> {
        self.find_at(project().as_deref())
    }

    /// [`Self::find`] for the project at `root` (the code index of a
    /// project that is not the open one).
    pub fn find_in(self, root: &Path) -> Option<PathBuf> {
        self.find_at(Some(root))
    }

    fn find_at(self, root: Option<&Path>) -> Option<PathBuf> {
        // Keyed by what changes the answer (tests switch HOME and overrides).
        let key = (self, format!("{:?}|{:?}|{root:?}", std::env::var_os("HOME"), std::env::var_os(self.env_override())));
        if let Some((at, p)) = CACHE.lock().unwrap().as_ref().and_then(|c| c.get(&key))
            && at.elapsed() < std::time::Duration::from_secs(10)
        {
            return p.clone();
        }
        let p = root.and_then(|r| self.configured(r)).filter(|_| env_path(&self.env_override()).is_none()).or_else(|| self.find_now());
        CACHE.lock().unwrap().get_or_insert_with(Default::default).insert(key, (std::time::Instant::now(), p.clone()));
        p
    }

    /// The `kwl` the person named for the project at `root` (in their own
    /// config folder, [`set_project_kwl`]), if it is an absolute path to a
    /// file. Only kwl; nothing the project's own files say is taken.
    pub fn configured(self, root: &Path) -> Option<PathBuf> {
        if self != Server::Kwl {
            return None;
        }
        let all: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(paths_file()?).ok()?).ok()?;
        let p = PathBuf::from(all.get(root_key(root))?.get("kwl")?.as_str()?.trim());
        (p.is_absolute() && p.is_file()).then_some(p)
    }

    /// Where the server is found for the project at `root`, and by what:
    /// `KERNWAY_LSP_…`, `project`, or `found` (kernway's copy / PATH).
    pub fn found_for(self, root: &Path) -> Option<(PathBuf, String)> {
        let p = self.find_in(root)?;
        let by = if env_path(&self.env_override()).is_some() {
            self.env_override()
        } else if self.configured(root).as_ref() == Some(&p) {
            "this project's kwl, set in kernway's config folder (kwl-paths.json)".into()
        } else {
            "PATH or kernway's tools".into()
        };
        Some((p, by))
    }

    fn find_now(self) -> Option<PathBuf> {
        let names: &[&str] = match self {
            Server::RustAnalyzer => &["rust-analyzer"],
            Server::Pyright => &["pyright-langserver"],
            Server::TypeScript => &["typescript-language-server"],
            Server::Jdtls => &["jdtls"],
            Server::CSharpLs => &["csharp-ls"],
            Server::Gopls => &["gopls"],
            Server::SourceKit => &["sourcekit-lsp"],
            Server::Clangd => &["clangd"],
            Server::AsmLsp => &["asm-lsp"],
            Server::KotlinLsp => &["kotlin-lsp"],
            Server::GroovyLs => &["groovy-language-server"],
            Server::Kwl => &["kwl"],
        };
        // An explicit override wins over everything.
        if let Ok(p) = std::env::var(self.env_override())
            && !p.is_empty()
        {
            return Some(PathBuf::from(p));
        }
        let own = self.tools().and_then(|t| match self {
            Server::RustAnalyzer => Some(t.join(exe("rust-analyzer"))),
            Server::Pyright | Server::TypeScript => self.node_entry(),
            Server::Jdtls => Some(t.join("plugins")),
            Server::CSharpLs => Some(t.join(exe("csharp-ls"))),
            Server::Gopls => Some(t.join(exe("gopls"))),
            Server::SourceKit | Server::Clangd | Server::Kwl => None,
            // the release archive holds the bare binary; `cargo install --root` puts it in bin/
            Server::AsmLsp => [t.join(exe("asm-lsp")), t.join("bin").join(exe("asm-lsp"))].into_iter().find(|p| p.exists()),
            // the archive unpacks to kotlin-server-<version>/bin/intellij-server
            Server::GroovyLs => Some(t.join("groovy-language-server-all.jar")),
            Server::KotlinLsp => Some(t.join(format!("kotlin-server-{}", crate::tools::version("kotlin-lsp").unwrap_or(""))).join("bin").join(exe("intellij-server"))),
        });
        if let Some(p) = own.filter(|p| p.exists()) {
            return Some(p);
        }
        // Swift and LLVM tools on macOS: `xcrun --find` (Xcode / Command Line Tools).
        if self.bundled_with_toolchain()
            && crate::dap::providers::which(names, "").is_none()
            && let Some(p) = xcrun_find(names[0])
        {
            return Some(p);
        }
        let p = crate::dap::providers::which(names, "")?;
        // rustup puts a `rust-analyzer` proxy on PATH even when the component is
        // not installed: make sure it really runs.
        if self == Server::RustAnalyzer && !studio_sys::process::command(&p).arg("--version").output().is_ok_and(|o| o.status.success()) {
            return None;
        }
        Some(p)
    }

    pub fn installed(self) -> bool {
        match self {
            Server::Pyright | Server::TypeScript if std::env::var(self.env_override()).is_err() && self.node_entry().is_some() => node().is_some(),
            _ => self.find().is_some(),
        }
    }

    /// What installing needs and takes, for the confirmation dialog.
    pub fn install_note(self) -> String {
        let v = crate::tools::version(self.tool_name()).unwrap_or("");
        let size = |name: &str| -> f64 {
            crate::tools::tool(name).and_then(|t| t["assets"].as_object()).map(|a| a.values().filter_map(|x| x["size"].as_f64()).fold(0.0, f64::max)).unwrap_or(0.0) / 1e6
        };
        match self {
            Server::RustAnalyzer => format!("Downloads rust-analyzer {v} for this computer (about {:.0} MB).", size("rust-analyzer")),
            Server::Pyright => format!("Downloads pyright {v} (about {:.0} MB). It runs on Node.js, which must be installed.", size("pyright")),
            Server::TypeScript => format!("Downloads typescript-language-server {v} and TypeScript {} (about {:.0} MB). They run on Node.js, which must be installed.", crate::tools::version("typescript").unwrap_or(""), size("typescript-language-server") + size("typescript")),
            Server::Jdtls => format!("Downloads Eclipse JDT Language Server {v} (about {:.0} MB). It needs Java 21 or newer.", size("jdtls")),
            Server::CSharpLs => "Downloads csharp-ls (the version for your .NET SDK) and installs it with dotnet tool.".into(),
            Server::Gopls => format!("Downloads gopls {v} from kernway's mirror, or builds it with go install (needs Go)."),
            Server::SourceKit => "sourcekit-lsp comes with Swift: install Xcode or the Command Line Tools (xcode-select --install) on macOS, or a toolchain from swift.org.".into(),
            Server::AsmLsp => format!("Downloads asm-lsp {v} (about {:.0} MB), or builds it with cargo where no build is published (needs Rust).", size("asm-lsp")),
            Server::KotlinLsp => format!("Downloads JetBrains' Kotlin language server {v} (about {:.0} MB, with its own Java runtime). Gradle and Maven projects are imported.", size("kotlin-lsp")),
            Server::GroovyLs => "Downloads the source of groovy-language-server and builds it with Gradle (needs a JDK, 17 or newer; Gradle and the libraries are downloaded once, about 200 MB).".into(),
            Server::Kwl => "kwl comes from the kernway-lang repository: build it with `cargo build --release -p kwl_cli` and put target/release/kwl on PATH, set KERNWAY_LSP_KWL to it, or name it for this project in kernway's config folder (kwl-paths.json: { \"<project path>\": { \"kwl\": \"/path/to/kwl\" } }).".into(),
            Server::Clangd => "clangd comes with LLVM: install Xcode or the Command Line Tools (xcode-select --install) on macOS, or clangd from your package manager.".into(),
        }
    }

    /// Install the pinned version into kernway's tools folder, verified
    /// against tools/manifest.json. `log` receives progress lines.
    pub fn install(self, log: &dyn Fn(String)) -> Result<PathBuf, String> {
        let r = self.install_now(log);
        // Look again next time.
        *CACHE.lock().unwrap() = None;
        r
    }

    fn install_now(self, log: &dyn Fn(String)) -> Result<PathBuf, String> {
        if self.bundled_with_toolchain() || self == Server::Kwl {
            return Err(self.install_note());
        }
        let dir = self.tools().ok_or("no config directory")?;
        let cache = dir.parent().ok_or("bad tools path")?.join("downloads");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let run = |c: &mut Command, what: &str| -> Result<(), String> {
            log(format!("{what}…"));
            let o = c.output().map_err(|e| format!("{what}: {e}"))?;
            if o.status.success() {
                Ok(())
            } else {
                let err = String::from_utf8_lossy(&o.stderr);
                let out = String::from_utf8_lossy(&o.stdout);
                Err(format!("{what} failed:\n{}", if err.trim().is_empty() { out.trim() } else { err.trim() }))
            }
        };
        let target = crate::tools::target();
        match self {
            Server::RustAnalyzer => {
                let f = crate::tools::fetch("rust-analyzer", &target, &cache, log)?;
                let bin = dir.join(exe("rust-analyzer"));
                let _ = std::fs::remove_file(&bin);
                if f.extension().is_some_and(|e| e == "zip") {
                    run(studio_sys::process::command("tar").arg("-xf").arg(&f).arg("-C").arg(&dir), "Unpacking")?;
                } else {
                    // .gz of the bare binary.
                    let out = std::fs::File::create(&bin).map_err(|e| e.to_string())?;
                    let st = studio_sys::process::command("gzip").arg("-dc").arg(&f).stdout(out).status().map_err(|e| format!("gzip: {e}"))?;
                    if !st.success() {
                        return Err("unpacking rust-analyzer failed".into());
                    }
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
                    }
                }
            }
            Server::Pyright | Server::TypeScript => {
                if node().is_none() {
                    return Err("Node.js was not found — install it from https://nodejs.org".into());
                }
                let f = crate::tools::fetch(self.tool_name(), "any", &cache, log)?;
                run(studio_sys::process::command("tar").arg("-xzf").arg(&f).arg("-C").arg(&dir), "Unpacking")?;
                if self == Server::TypeScript {
                    let v = crate::tools::version("typescript").ok_or("typescript missing from the manifest")?;
                    let tdir = dir.parent().and_then(Path::parent).ok_or("bad tools path")?.join("typescript").join(v);
                    std::fs::create_dir_all(&tdir).map_err(|e| e.to_string())?;
                    let t = crate::tools::fetch("typescript", "any", &cache, log)?;
                    run(studio_sys::process::command("tar").arg("-xzf").arg(&t).arg("-C").arg(&tdir), "Unpacking TypeScript")?;
                }
            }
            Server::Jdtls => {
                let java = crate::dap::providers::which(&["java"], "KERNWAY_JAVA").ok_or("java was not found — jdtls needs Java 21 or newer")?;
                let v = studio_sys::process::command(&java).arg("-version").output().map(|o| String::from_utf8_lossy(&o.stderr).to_string()).unwrap_or_default();
                if java_major(&v).is_some_and(|m| m < 21) {
                    return Err(format!("jdtls needs Java 21 or newer (found: {})", v.lines().next().unwrap_or("")));
                }
                let f = crate::tools::fetch("jdtls", "any", &cache, log)?;
                run(studio_sys::process::command("tar").arg("-xzf").arg(&f).arg("-C").arg(&dir), "Unpacking")?;
            }
            Server::CSharpLs => {
                let dotnet = crate::dap::providers::which(&["dotnet"], "KERNWAY_DOTNET").ok_or("dotnet was not found — install the .NET SDK (https://dot.net)")?;
                // The csharp-ls build for the newest SDK installed.
                let sdks = studio_sys::process::command(&dotnet).arg("--list-sdks").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
                let major = sdks.lines().filter_map(|l| l.split('.').next()?.trim().parse::<u32>().ok()).max().ok_or("no .NET SDK installed")?;
                let tool = crate::tools::tool("csharp-ls").ok_or("csharp-ls missing from the manifest")?;
                let key = (7..=major).rev().map(|m| format!("dotnet{m}")).find(|k| tool["assets"].get(k).is_some()).ok_or(format!("csharp-ls needs .NET SDK 7 or newer (found {major})"))?;
                let f = crate::tools::fetch("csharp-ls", &key, &cache, log)?;
                let ver = f.file_name().map(|n| n.to_string_lossy().trim_start_matches("csharp-ls.").trim_end_matches(".nupkg").to_string()).unwrap_or_default();
                // A local feed with just that package: dotnet installs it offline.
                let feed = cache.join("csharp-ls-feed");
                std::fs::create_dir_all(&feed).map_err(|e| e.to_string())?;
                std::fs::copy(&f, feed.join(format!("csharp-ls.{ver}.nupkg"))).map_err(|e| e.to_string())?;
                run(studio_sys::process::command(&dotnet).args(["tool", "install", "csharp-ls", "--version", &ver, "--tool-path"]).arg(&dir).arg("--add-source").arg(&feed), &format!("dotnet tool install csharp-ls {ver}"))?;
            }
            Server::AsmLsp => match crate::tools::fetch("asm-lsp", &target, &cache, log) {
                Ok(f) => run(studio_sys::process::command("tar").arg("-xzf").arg(&f).arg("-C").arg(&dir), "Unpacking")?,
                Err(mirror_err) => {
                    let Some(cargo) = crate::dap::providers::which(&["cargo"], "KERNWAY_CARGO") else {
                        return Err(format!("{mirror_err}\nand Rust is not installed to build it — install Rust (https://rustup.rs)"));
                    };
                    let v = crate::tools::version("asm-lsp").unwrap_or("0.10.1");
                    run(studio_sys::process::command(cargo).args(["install", "asm-lsp", "--version", v, "--locked", "--root"]).arg(&dir), &format!("cargo install asm-lsp {v}"))?;
                }
            },
            // .sit (macOS) and .zip (Windows) are zip archives, the rest .tar.gz: tar reads them all.
            Server::KotlinLsp => {
                let f = crate::tools::fetch("kotlin-lsp", &target, &cache, log)?;
                run(studio_sys::process::command("tar").arg("-xf").arg(&f).arg("-C").arg(&dir), "Unpacking")?;
            }
            // No published builds: the pinned source, built with its Gradle wrapper.
            Server::GroovyLs => {
                let java = crate::dap::providers::which(&["javac"], "").ok_or("a JDK was not found (javac) — groovy-language-server is built from source: install a JDK 17 or newer")?;
                let f = crate::tools::fetch("groovy-language-server", "any", &cache, log)?;
                // The jar is named after this folder: groovy-language-server-all.jar.
                let src = cache.join("groovy-language-server");
                let _ = std::fs::remove_dir_all(&src);
                std::fs::create_dir_all(&src).map_err(|e| e.to_string())?;
                run(studio_sys::process::command("tar").arg("-xzf").arg(&f).arg("-C").arg(&src).arg("--strip-components=1"), "Unpacking")?;
                let mut gradle = if cfg!(windows) {
                    let mut c = studio_sys::process::command("cmd");
                    c.arg("/C").arg(src.join("gradlew.bat"));
                    c
                } else {
                    let mut c = studio_sys::process::command("sh");
                    c.arg(src.join("gradlew"));
                    c
                };
                // Gradle's own files stay in the download folder (removed afterwards); JAVA_HOME = the JDK of javac.
                gradle.args(["--no-daemon", "-q", "shadowJar"]).current_dir(&src).env("GRADLE_USER_HOME", cache.join("gradle-home"));
                if std::env::var_os("JAVA_HOME").is_none()
                    && let Some(home) = jdk_home(&java)
                {
                    gradle.env("JAVA_HOME", home);
                }
                run(&mut gradle, "Building groovy-language-server with Gradle")?;
                std::fs::copy(src.join("build/libs/groovy-language-server-all.jar"), dir.join("groovy-language-server-all.jar")).map_err(|e| format!("the build made no jar: {e}"))?;
            }
            // Handled above (never downloaded).
            Server::SourceKit | Server::Clangd | Server::Kwl => unreachable!(),
            Server::Gopls => {
                let bin = dir.join(exe("gopls"));
                match crate::tools::fetch("gopls", &target, &cache, log) {
                    Ok(f) => {
                        std::fs::rename(&f, &bin).map_err(|e| e.to_string())?;
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
                        }
                    }
                    Err(mirror_err) => {
                        let Some(go) = crate::dap::providers::which(&["go"], "KERNWAY_GO") else {
                            return Err(format!("{mirror_err}\nand Go is not installed to build it — install Go (https://go.dev/dl)"));
                        };
                        let v = crate::tools::version("gopls").unwrap_or("latest");
                        run(studio_sys::process::command(go).args(["install", &format!("golang.org/x/tools/gopls@{v}")]).env("GOBIN", &dir), &format!("go install gopls@{v}"))?;
                    }
                }
            }
        }
        // The downloaded archives are not needed any more.
        let _ = std::fs::remove_dir_all(&cache);
        if !self.installed() {
            return Err(format!("{} was installed but cannot be found in {}", self.name(), dir.display()));
        }
        log(format!("{} installed in {}", self.name(), dir.display()));
        Ok(dir)
    }
}

/// Assembler and instruction set of an assembly project, as asm-lsp names
/// them (`gas` / `nasm` / `masm`; `x86/x86-64`, `arm64`, `arm`, `riscv`),
/// guessed from the source files at `root` (and one folder down).
pub fn asm_dialect(root: &Path) -> (&'static str, &'static str) {
    let mut files = vec![];
    let mut dirs = vec![(root.to_path_buf(), 0)];
    while let Some((d, depth)) = dirs.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() && depth < 1 && !e.file_name().to_string_lossy().starts_with('.') {
                dirs.push((p, depth + 1));
            } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "s" | "asm" | "nasm" | "yasm" | "inc")) {
                files.push(p);
            }
        }
    }
    let (mut x86, mut arm64, mut arm, mut riscv) = (0, 0, 0, 0);
    let (mut nasm, mut masm) = (0, 0);
    for f in files.iter().take(30) {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        for line in text.lines().take(2000) {
            let code = line.split([';', '#']).next().unwrap_or("").split("//").next().unwrap_or("").to_ascii_lowercase();
            let t = code.trim_start();
            if t.starts_with("section ") || t.starts_with("global ") || t.starts_with("extern ") || t.starts_with("%define") || t.starts_with("%macro") || t.starts_with("bits ") {
                nasm += 1;
            }
            if t.contains(" proc") || t.starts_with("end") && t.contains("endp") || t.starts_with(".model") || t.starts_with("includelib") {
                masm += 1;
            }
            for w in code.split(|c: char| !(c.is_ascii_alphanumeric())).filter(|w| !w.is_empty()) {
                let num = |p: &str| w.strip_prefix(p).and_then(|n| n.parse::<u32>().ok());
                match w {
                    "rax" | "rbx" | "rcx" | "rdx" | "rsi" | "rdi" | "rbp" | "rsp" | "rip" | "eax" | "ebx" | "ecx" | "edx" | "esp" | "ebp" => x86 += 1,
                    "xzr" | "wzr" | "adrp" | "stp" | "ldp" | "cbz" | "cbnz" | "svc" => arm64 += 1,
                    "ecall" | "addi" | "lui" | "auipc" | "jal" | "jalr" => riscv += 1,
                    _ if w.starts_with("xmm") || w.starts_with("ymm") || w.starts_with("zmm") => x86 += 1,
                    _ if num("x").is_some_and(|n| n <= 30) || num("w").is_some_and(|n| n <= 30) => arm64 += 1,
                    _ if num("a").is_some_and(|n| n <= 7) || num("t").is_some_and(|n| n <= 6) => riscv += 1,
                    _ if num("r").is_some_and(|n| n <= 7) => arm += 1,
                    _ => {}
                }
            }
        }
    }
    let arch = [(x86, "x86/x86-64"), (arm64, "arm64"), (riscv, "riscv"), (arm, "arm")].into_iter().max_by_key(|(n, _)| *n).filter(|(n, _)| *n > 0).map(|(_, a)| a);
    // nothing to go by: the computer's own instruction set
    let arch = arch.unwrap_or(if cfg!(target_arch = "aarch64") { "arm64" } else { "x86/x86-64" });
    let asm = if masm > nasm && masm > 0 {
        "masm"
    } else if nasm > 0 && arch == "x86/x86-64" {
        "nasm"
    } else {
        "gas"
    };
    (asm, arch)
}

/// Environment for a server process. asm-lsp reads its settings from
/// `.asm-lsp.toml` in the project or in the user's config folder; without
/// one it only knows the computer's own instruction set. When the project has
/// none, kernway hands it a config for the project's dialect through a home
/// folder of its own (nothing is written into the project or the real home).
pub fn server_env(server: Server, root: &Path) -> Vec<(String, String)> {
    if server != Server::AsmLsp || root.join(".asm-lsp.toml").is_file() || cfg!(windows) {
        return vec![];
    }
    let (asm, arch) = asm_dialect(root);
    let Some(home) = crate::settings::config_dir().map(|d| d.join("tools").join("asm-lsp").join("home").join(format!("{asm}-{}", arch.replace('/', "_")))) else {
        return vec![];
    };
    let toml = format!("# Written by kernway for projects without their own .asm-lsp.toml\n[default_config]\nassembler = \"{asm}\"\ninstruction_set = \"{arch}\"\n\n[default_config.opts]\ndiagnostics = false\ndefault_diagnostics = false\n");
    // macOS: ~/Library/Application Support and ~/.config; Linux: $XDG_CONFIG_HOME
    for dir in [home.join("Library/Application Support/asm-lsp"), home.join(".config/asm-lsp")] {
        if std::fs::create_dir_all(&dir).is_err() || std::fs::write(dir.join(".asm-lsp.toml"), &toml).is_err() {
            return vec![];
        }
    }
    vec![("HOME".into(), home.display().to_string()), ("XDG_CONFIG_HOME".into(), home.join(".config").display().to_string())]
}

/// A developer tool through `xcrun --find` (macOS only).
pub fn xcrun_find(name: &str) -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let o = studio_sys::process::command("xcrun").args(["--find", name]).output().ok().filter(|o| o.status.success())?;
    let p = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
    p.is_file().then_some(p)
}

/// Node.js (for pyright and typescript-language-server).
fn node() -> Option<PathBuf> {
    crate::dap::providers::which(&["node"], "KERNWAY_NODE")
}

fn exe(n: &str) -> String {
    if cfg!(windows) { format!("{n}.exe") } else { n.to_string() }
}

/// jdtls keeps an index per project: `<config dir>/kernway/lsp-data/jdtls/<hash of root>`.
fn jdtls_data(root: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut h);
    // A new jdtls version starts a fresh index (an old one can confuse it).
    crate::tools::version("jdtls").hash(&mut h);
    let base = crate::settings::config_dir().unwrap_or_else(std::env::temp_dir);
    base.join("lsp-data").join("jdtls").join(format!("{:016x}", h.finish()))
}

/// The JDK folder of `javac` (it holds a `release` file): through the
/// symlinks on Linux, `/usr/libexec/java_home` on macOS (whose /usr/bin/javac is a stub).
fn jdk_home(javac: &Path) -> Option<PathBuf> {
    let is_jdk = |h: &Path| h.join("release").is_file() && h.join("bin").join(exe("javac")).is_file();
    let h = std::fs::canonicalize(javac).ok()?.parent()?.parent()?.to_path_buf();
    if is_jdk(&h) {
        return Some(h);
    }
    let o = studio_sys::process::command("/usr/libexec/java_home").output().ok().filter(|o| o.status.success())?;
    Some(PathBuf::from(String::from_utf8_lossy(&o.stdout).trim())).filter(|h| is_jdk(h))
}

/// `java version "25" …` / `openjdk version "17.0.2"` → 25 / 17.
fn java_major(v: &str) -> Option<u32> {
    let q = v.split('"').nth(1)?;
    let first = q.split('.').next()?;
    let n: u32 = first.parse().ok()?;
    // Java 8 and older: "1.8.0".
    if n == 1 { q.split('.').nth(1)?.parse().ok() } else { Some(n) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: the person names a project's `kwl` (rarely on PATH), and
    /// the editor and the code index both use it — but a project cannot
    /// choose a program for kernway to run (a cloned repository's own
    /// `.kernway/workspace.json`). Input: a project whose workspace.json names
    /// an executable under `lsp.kwl`; then the same executable named for the
    /// project in a (test) config-folder file; a relative path there.
    /// Expected: the workspace.json one is never chosen; the config one is,
    /// by find_in, command (`kwl lsp`) and the index, said to come from the
    /// config folder; a relative one is not taken.
    #[test]
    fn a_project_kwl_comes_from_the_persons_config_not_the_project() {
        if env_path("KERNWAY_LSP_KWL").is_some() {
            eprintln!("skipped: KERNWAY_LSP_KWL is set and wins over the per-project path");
            return;
        }
        let root = std::env::temp_dir().join(format!("kw-kwl-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("tools")).unwrap();
        let bin = root.join("tools/kwl");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        PATHS_FILE.with(|f| *f.borrow_mut() = Some(root.join("config/kwl-paths.json")));
        // The project's own file names it: not taken.
        crate::workspace::ProjectDir::new(&root).set_key(crate::workspace::WORKSPACE, "lsp", serde_json::json!({ "kwl": "tools/kwl" })).unwrap();
        crate::workspace::ProjectDir::new(&root).set_key(crate::workspace::WORKSPACE, "lsp", serde_json::json!({ "kwl": bin })).unwrap();
        assert_eq!(Server::Kwl.configured(&root), None);
        assert_ne!(Server::Kwl.find_in(&root), Some(bin.clone()));
        assert_ne!(Server::Kwl.command(&root).map(|c| c.0), Some(bin.clone()));
        // The person names it for the project: taken, by the editor and the index.
        set_project_kwl(&root, Some(&bin)).unwrap();
        assert_eq!(Server::Kwl.configured(&root), Some(bin.clone()));
        assert_eq!(Server::Kwl.find_in(&root), Some(bin.clone()));
        assert_eq!(Server::Kwl.command(&root), Some((bin.clone(), vec!["lsp".to_string()])));
        assert!(Server::Kwl.found_for(&root).unwrap().1.contains("config folder"));
        assert_eq!(Server::RustAnalyzer.configured(&root), None, "only kwl");
        // A relative path is not taken (it would be the project's).
        set_project_kwl(&root, Some(Path::new("tools/kwl"))).unwrap();
        assert_eq!(Server::Kwl.configured(&root), None);
        PATHS_FILE.with(|f| *f.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn assembly_dialect_from_the_sources() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/code-nav");
        assert_eq!(asm_dialect(&samples.join("asm")), ("gas", "arm64"));
        assert_eq!(asm_dialect(&samples.join("asm-x86")), ("nasm", "x86/x86-64"));
        let d = std::env::temp_dir().join(format!("kw-asm-dialect-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // GNU as, AT&T syntax
        std::fs::write(d.join("a.S"), "#include <sys/syscall.h>\n.globl _start\n_start:\n  movq $60, %rax\n  xorq %rdi, %rdi\n  syscall\n").unwrap();
        assert_eq!(asm_dialect(&d), ("gas", "x86/x86-64"));
        // RISC-V
        std::fs::write(d.join("a.S"), "_start:\n  addi a0, zero, 1\n  li a7, 93\n  ecall\n").unwrap();
        assert_eq!(asm_dialect(&d), ("gas", "riscv"));
        // MASM
        std::fs::write(d.join("a.S"), "main PROC\n  mov rax, 1\n  ret\nmain ENDP\nEND\n").unwrap();
        assert_eq!(asm_dialect(&d).0, "masm");
        let _ = std::fs::remove_dir_all(&d);
        // the config asm-lsp is given lives outside the project
        let env = server_env(Server::AsmLsp, &samples.join("asm-x86"));
        let home = env.iter().find(|(k, _)| k == "HOME").map(|(_, v)| PathBuf::from(v)).expect("HOME");
        let cfg = std::fs::read_to_string(home.join(".config/asm-lsp/.asm-lsp.toml")).unwrap();
        assert!(cfg.contains("assembler = \"nasm\"") && cfg.contains("instruction_set = \"x86/x86-64\""), "{cfg}");
        assert!(!samples.join("asm-x86/.asm-lsp.toml").exists());
        assert!(server_env(Server::Clangd, &samples.join("asm")).is_empty());
    }

    #[test]
    fn servers_by_file_and_roots() {
        assert_eq!(Server::for_path(Path::new("a/b.rs")), Some(Server::RustAnalyzer));
        assert_eq!(Server::for_path(Path::new("x.PY")), Some(Server::Pyright));
        assert_eq!(Server::for_path(Path::new("x.sql")), None);
        assert_eq!(Server::for_path(Path::new("src/Main.kt")), Some(Server::KotlinLsp));
        assert_eq!(Server::for_path(Path::new("build.gradle.kts")), Some(Server::KotlinLsp));
        assert_eq!(Server::for_path(Path::new("build.gradle")), Some(Server::GroovyLs));
        assert_eq!(Server::for_path(Path::new("x/Tool.groovy")), Some(Server::GroovyLs));
        assert_eq!(Server::for_path(Path::new("src/main.kwl")), Some(Server::Kwl));
        assert_eq!(Server::for_path(Path::new("std/io.kwli")), Some(Server::Kwl));
        let d = std::env::temp_dir().join(format!("kw-lsp-root-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("crates/a/src")).unwrap();
        std::fs::write(d.join("Cargo.toml"), "[workspace]").unwrap();
        std::fs::write(d.join("crates/a/Cargo.toml"), "[package]").unwrap();
        let f = d.join("crates/a/src/lib.rs");
        // Cargo: the workspace (outermost).
        assert_eq!(Server::RustAnalyzer.root(&f, Some(&d)), d);
        std::fs::create_dir_all(d.join("py/pkg")).unwrap();
        std::fs::write(d.join("py/pyproject.toml"), "").unwrap();
        assert_eq!(Server::Pyright.root(&d.join("py/pkg/m.py"), Some(&d)), d.join("py"));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(java_major("java version \"25\" 2025-09-16 LTS"), Some(25));
        assert_eq!(java_major("openjdk version \"1.8.0_292\""), Some(8));
    }
}
