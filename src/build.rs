//! What kind of project is open, what its modules are, and how to build them.
//!
//! On open, kernway [`detect`]s the build system from marker files and reads
//! the module structure from the build files themselves (no build tool is run,
//! so it is instant):
//!
//! | Build system | Marker | Modules from | Build one module |
//! |---|---|---|---|
//! | Maven | `pom.xml` | `<modules>` (recursively) | `mvn -pl <path> -am <goal>` (also builds what it depends on) |
//! | Gradle | `settings.gradle(.kts)` / `build.gradle(.kts)` | `include(…)` | `gradlew :<name>:<task>` |
//! | Cargo | `Cargo.toml` | `[workspace] members` | `cargo build -p <name>` |
//! | npm / pnpm / yarn | `package.json` | `workspaces` | `npm run build -w <path>` |
//! | Go | `go.mod` | — | `go build ./...` |
//! | .NET | `*.sln` / `*.csproj` | the solution's projects ([`crate::dotnet`]) | `dotnet build <project dir>` |
//!
//! Each module records whether it is a runnable application (a Spring Boot
//! module, …) so kernway can offer run/debug configurations per service.
//! [`parse_problems`] turns compiler output (javac via Maven/Gradle, rustc,
//! tsc…) into `file:line: message` entries the UI and agents can jump to.

use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Maven,
    Gradle,
    Cargo,
    Npm,
    Go,
    Dotnet,
    /// Swift Package Manager (`Package.swift`).
    Swift,
    /// `make` (`Makefile`): C, C++, assembly…
    Make,
    None,
}

impl Tool {
    pub fn name(self) -> &'static str {
        match self {
            Tool::Maven => "maven",
            Tool::Gradle => "gradle",
            Tool::Cargo => "cargo",
            Tool::Npm => "npm",
            Tool::Go => "go",
            Tool::Dotnet => "dotnet",
            Tool::Swift => "swift",
            Tool::Make => "make",
            Tool::None => "none",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Module {
    /// Maven artifactId / Gradle project name / package name.
    pub name: String,
    /// Path relative to the project root (`.` for the root).
    pub path: String,
    /// Runnable application (Spring Boot plugin, `main`, …).
    pub app: bool,
    /// Maven packaging (`jar`, `war`, `pom`…).
    pub packaging: String,
}

#[derive(Clone, Debug)]
pub struct ProjectInfo {
    pub root: PathBuf,
    pub tool: Tool,
    pub modules: Vec<Module>,
    /// `docker-compose.yml` / `compose.yaml` at the root, if any.
    pub compose: Option<PathBuf>,
    pub frameworks: Vec<String>,
}

impl ProjectInfo {
    pub fn to_json(&self) -> J {
        json!({
            "root": self.root, "buildTool": self.tool.name(), "frameworks": self.frameworks, "compose": self.compose,
            "modules": self.modules.iter().map(|m| json!({ "name": m.name, "path": m.path, "app": m.app, "packaging": m.packaging })).collect::<Vec<_>>(),
        })
    }
    pub fn module(&self, name_or_path: &str) -> Option<&Module> {
        self.modules.iter().find(|m| m.name == name_or_path || m.path == name_or_path || m.path.trim_end_matches('/') == name_or_path.trim_end_matches('/'))
    }
}

// ---------------------------------------------------------------- tiny XML helpers (pom.xml)

/// Text of the first `<tag>` at the top level of `xml` (skips `<parent>`,
/// `<dependencies>`, `<build>`… so `artifactId` is the project's own).
fn top_tag(xml: &str, tag: &str) -> Option<String> {
    let mut depth = 0usize;
    let mut i = 0;
    let open = format!("<{tag}>");
    while i < xml.len() {
        let rest = &xml[i..];
        let lt = rest.find('<')?;
        let at = i + lt;
        let r = &xml[at..];
        if r.starts_with("<!--") {
            i = at + r.find("-->").map(|e| e + 3).unwrap_or(r.len());
            continue;
        }
        if r.starts_with("<?") || r.starts_with("<!") {
            i = at + r.find('>').map(|e| e + 1).unwrap_or(r.len());
            continue;
        }
        if r.starts_with("</") {
            depth = depth.saturating_sub(1);
            i = at + r.find('>').map(|e| e + 1).unwrap_or(r.len());
            continue;
        }
        let end = r.find('>')?;
        let self_closing = r[..end].ends_with('/');
        // depth 1 = children of <project>
        if depth == 1 && r.starts_with(&open) {
            let body = &r[open.len()..];
            return Some(body[..body.find('<')?].trim().to_string());
        }
        if !self_closing {
            depth += 1;
        }
        i = at + end + 1;
    }
    None
}

fn all_tags(xml: &str, tag: &str) -> Vec<String> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = vec![];
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        rest = &rest[i + open.len()..];
        let Some(j) = rest.find(&close) else { break };
        out.push(rest[..j].trim().to_string());
        rest = &rest[j..];
    }
    out
}

fn strip_comments(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(i) = rest.find("<!--") {
        out.push_str(&rest[..i]);
        rest = rest[i..].find("-->").map(|j| &rest[i + j + 3..]).unwrap_or("");
    }
    out.push_str(rest);
    out
}

fn maven_modules(root: &Path, rel: &str, out: &mut Vec<Module>, depth: usize) {
    let dir = if rel == "." { root.to_path_buf() } else { root.join(rel) };
    let Ok(pom) = std::fs::read_to_string(dir.join("pom.xml")) else { return };
    let pom = strip_comments(&pom);
    let packaging = top_tag(&pom, "packaging").unwrap_or_else(|| "jar".into());
    out.push(Module {
        name: top_tag(&pom, "artifactId").unwrap_or_else(|| rel.to_string()),
        path: rel.to_string(),
        app: pom.contains("spring-boot-maven-plugin") && packaging != "pom",
        packaging: packaging.clone(),
    });
    if depth > 6 {
        return;
    }
    // <modules> of this pom (only the top-level block, not profiles' — good enough).
    if let Some(block) = pom.find("<modules>").and_then(|i| pom[i..].find("</modules>").map(|j| &pom[i..i + j])) {
        for m in all_tags(block, "module") {
            let child = if rel == "." { m.clone() } else { format!("{rel}/{m}") };
            maven_modules(root, &child, out, depth + 1);
        }
    }
}

/// Extra `swift test` flags when only Apple's Command Line Tools are
/// installed (no Xcode): SwiftPM then does not find the Swift Testing
/// framework they ship, so point the compiler and the linker at it.
pub fn swift_test_flags() -> String {
    if !cfg!(target_os = "macos") {
        return String::new();
    }
    let dev = studio_sys::process::command("xcode-select").arg("-p").output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    if !dev.ends_with("CommandLineTools") {
        return String::new();
    }
    let fw = format!("{dev}/Library/Developer/Frameworks");
    let lib = format!("{dev}/Library/Developer/usr/lib");
    if !Path::new(&fw).join("Testing.framework").is_dir() {
        return String::new();
    }
    format!(" -Xswiftc -F -Xswiftc \"{fw}\" -Xlinker -F -Xlinker \"{fw}\" -Xlinker -rpath -Xlinker \"{fw}\" -Xlinker -rpath -Xlinker \"{lib}\"")
}

/// The products of a Swift package, read from `Package.swift` without running
/// Swift: `.executableTarget(name: "x"` / `.executable(name: "x"` are
/// applications, `.target(name:` / `.library(name:` libraries.
pub fn swift_targets(root: &Path) -> Vec<Module> {
    let text = std::fs::read_to_string(root.join("Package.swift")).unwrap_or_default();
    let mut out: Vec<Module> = vec![];
    for (marker, app) in [(".executableTarget(", true), (".executable(", true), (".target(", false), (".library(", false)] {
        let mut rest = text.as_str();
        while let Some(i) = rest.find(marker) {
            rest = &rest[i + marker.len()..];
            let Some(name) = rest.trim_start().strip_prefix("name:").map(str::trim_start).and_then(|r| r.strip_prefix('"')).and_then(|r| r.split('"').next()) else { continue };
            if out.iter().any(|m| m.name == name) {
                continue;
            }
            let dir = format!("Sources/{name}");
            out.push(Module { name: name.to_string(), path: if root.join(&dir).is_dir() { dir } else { ".".into() }, app, packaging: if app { "executable".into() } else { "library".into() } });
        }
    }
    if out.is_empty() {
        out.push(Module { name: ".".into(), path: ".".into(), app: false, packaging: String::new() });
    }
    out
}

/// The project's makefile (GNU make's search order).
pub fn makefile(root: &Path) -> Option<PathBuf> {
    ["GNUmakefile", "makefile", "Makefile"].iter().map(|f| root.join(f)).find(|p| p.is_file())
}

/// Rules of a makefile as modules: a rule whose recipe writes `-o $@` (or
/// `-o <its own name>`) builds a program (`app`); `all`, `clean`, `test`,
/// pattern rules and `.PHONY` names are not modules.
pub fn make_targets(makefile: &Path) -> Vec<Module> {
    let text = std::fs::read_to_string(makefile).unwrap_or_default();
    let phony: Vec<&str> = text.lines().filter_map(|l| l.strip_prefix(".PHONY:")).flat_map(str::split_whitespace).collect();
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Module> = vec![];
    for (i, l) in lines.iter().enumerate() {
        if l.starts_with(['\t', ' ', '#', '.']) || l.contains(":=") || l.contains("::") || l.contains('=') && l.find('=') < l.find(':') {
            continue;
        }
        let Some((names, _)) = l.split_once(':') else { continue };
        let recipe: String = lines[i + 1..].iter().take_while(|r| r.starts_with('\t')).copied().collect::<Vec<_>>().join("\n");
        for name in names.split_whitespace() {
            if name.contains(['%', '$', '/']) || phony.contains(&name) || matches!(name, "all" | "clean" | "test" | "check" | "install" | "run" | "debug") {
                continue;
            }
            if name.ends_with(".o") || name.ends_with(".a") || name.ends_with(".so") || name.ends_with(".dylib") {
                continue;
            }
            let app = recipe.contains("-o $@") || recipe.contains(&format!("-o {name}"));
            if !out.iter().any(|m| m.name == name) {
                out.push(Module { name: name.to_string(), path: ".".into(), app, packaging: if app { "executable".into() } else { String::new() } });
            }
        }
    }
    out
}

fn gradle_modules(root: &Path) -> Vec<Module> {
    let settings = ["settings.gradle.kts", "settings.gradle"].iter().find_map(|f| std::fs::read_to_string(root.join(f)).ok()).unwrap_or_default();
    let mut out = vec![Module { name: root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), path: ".".into(), app: false, packaging: String::new() }];
    for line in settings.lines().map(str::trim).filter(|l| l.starts_with("include")) {
        for q in line.split(['"', '\'']).skip(1).step_by(2) {
            let name = q.trim_start_matches(':').to_string();
            let path = name.replace(':', "/");
            let build = ["build.gradle.kts", "build.gradle"].iter().find_map(|f| std::fs::read_to_string(root.join(&path).join(f)).ok()).unwrap_or_default();
            out.push(Module { app: build.contains("org.springframework.boot") || build.contains("application"), name, path, packaging: String::new() });
        }
    }
    out
}

/// Inspect the project at `root` (fast: reads build files only).
pub fn detect(root: &Path) -> ProjectInfo {
    let has = |f: &str| root.join(f).is_file();
    let mut frameworks = vec![];
    let (tool, modules) = if has("pom.xml") {
        let mut m = vec![];
        maven_modules(root, ".", &mut m, 0);
        (Tool::Maven, m)
    } else if has("settings.gradle") || has("settings.gradle.kts") || has("build.gradle") || has("build.gradle.kts") {
        (Tool::Gradle, gradle_modules(root))
    } else if has("Cargo.toml") {
        let t = std::fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
        let mut m = vec![Module { name: ".".into(), path: ".".into(), app: t.contains("[[bin]]") || root.join("src/main.rs").is_file(), packaging: String::new() }];
        if let Some(i) = t.find("members") {
            let list = &t[i..t[i..].find(']').map(|j| i + j).unwrap_or(t.len())];
            for p in list.split('"').skip(1).step_by(2) {
                m.push(Module { name: p.rsplit('/').next().unwrap_or(p).into(), path: p.into(), app: root.join(p).join("src/main.rs").is_file(), packaging: String::new() });
            }
        }
        (Tool::Cargo, m)
    } else if has("package.json") {
        (Tool::Npm, vec![Module { name: ".".into(), path: ".".into(), app: true, packaging: String::new() }])
    } else if has("Package.swift") {
        (Tool::Swift, swift_targets(root))
    } else if has("go.mod") {
        (Tool::Go, vec![Module { name: ".".into(), path: ".".into(), app: true, packaging: String::new() }])
    } else if crate::dotnet::is_dotnet(root) {
        let projects = crate::dotnet::projects(root);
        if projects.iter().any(|p| p.web) {
            frameworks.push("aspnetcore".to_string());
        }
        let m = projects.iter().map(|p| Module { name: p.name.clone(), path: p.dir.clone(), app: p.runnable(), packaging: p.kind().into() }).collect();
        (Tool::Dotnet, m)
    } else if let Some(mf) = makefile(root) {
        (Tool::Make, make_targets(&mf))
    } else {
        (Tool::None, vec![])
    };
    if modules.iter().any(|m| m.app) && matches!(tool, Tool::Maven | Tool::Gradle) {
        frameworks.push("spring-boot".to_string());
    }
    let compose = ["docker-compose.yml", "docker-compose.yaml", "compose.yaml", "compose.yml"].iter().map(|f| root.join(f)).find(|p| p.is_file());
    if compose.is_some() {
        frameworks.push("docker-compose".to_string());
    }
    ProjectInfo { root: root.to_path_buf(), tool, modules, compose, frameworks }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goal {
    /// Compile + package (tests skipped): what you need before running.
    Build,
    Test,
    Clean,
}

impl Goal {
    pub fn parse(s: &str) -> Option<Goal> {
        match s {
            "build" | "package" | "compile" => Some(Goal::Build),
            "test" => Some(Goal::Test),
            "clean" => Some(Goal::Clean),
            _ => None,
        }
    }
}

/// Shell command that builds the whole project (`module = None`) or one
/// module together with the modules it depends on.
pub fn command(info: &ProjectInfo, module: Option<&Module>, goal: Goal) -> Option<String> {
    let q = |p: &Path| format!("\"{}\"", p.display());
    let sub = module.filter(|m| m.path != ".");
    Some(match info.tool {
        Tool::Maven => {
            let mvn = crate::dap::providers::java_env::maven(Some(&info.root), None).map(|p| q(&p)).unwrap_or_else(|| "mvn".into());
            let g = match goal {
                Goal::Build => "-DskipTests install",
                Goal::Test => "test",
                Goal::Clean => "clean",
            };
            match sub {
                Some(m) => format!("{mvn} -B -pl {} -am {g}", m.path),
                None => format!("{mvn} -B {g}"),
            }
        }
        Tool::Gradle => {
            let g = crate::dap::providers::java_env::gradle(Some(&info.root)).map(|p| q(&p)).unwrap_or_else(|| "gradle".into());
            let p = sub.map(|m| format!(":{}:", m.name)).unwrap_or_default();
            match goal {
                Goal::Build => format!("{g} {p}build -x {p}test"),
                Goal::Test => format!("{g} {p}test"),
                Goal::Clean => format!("{g} {p}clean"),
            }
        }
        Tool::Cargo => {
            let g = match goal {
                Goal::Build => "build",
                Goal::Test => "test",
                Goal::Clean => "clean",
            };
            match sub {
                Some(m) => format!("cargo {g} -p {}", m.name),
                None => format!("cargo {g}"),
            }
        }
        Tool::Npm => match goal {
            Goal::Build => "npm run build".into(),
            Goal::Test => "npm test".into(),
            Goal::Clean => return None,
        },
        Tool::Go => match goal {
            Goal::Build => "go build ./...".into(),
            Goal::Test => "go test ./...".into(),
            Goal::Clean => "go clean ./...".into(),
        },
        Tool::Swift => match goal {
            Goal::Build => match sub {
                Some(m) => format!("swift build --product {}", m.name),
                None => "swift build".into(),
            },
            Goal::Test => format!("swift test{}", swift_test_flags()),
            Goal::Clean => "swift package clean".into(),
        },
        Tool::Dotnet => {
            let dotnet = crate::dotnet::dotnet_exe().map(|p| q(&p)).unwrap_or_else(|| "dotnet".into());
            let g = match goal {
                Goal::Build => "build",
                Goal::Test => "test",
                Goal::Clean => "clean",
            };
            match sub {
                // `dotnet build <dir>` builds the project in that folder and what it references.
                Some(m) => format!("{dotnet} {g} \"{}\"", m.path),
                None => format!("{dotnet} {g}"),
            }
        }
        Tool::Make => match goal {
            Goal::Build => match module {
                Some(m) => format!("make {}", m.name),
                None => "make".into(),
            },
            Goal::Test => "make test".into(),
            Goal::Clean => "make clean".into(),
        },
        Tool::None => return None,
    })
}

/// A compiler problem found in build output.
#[derive(Clone, Debug, PartialEq)]
pub struct Problem {
    pub file: String,
    pub line: u32,
    pub message: String,
    pub error: bool,
}

/// Extract `file:line: message` problems from build output. Understands
/// Maven (`[ERROR] /p/A.java:[12,5] msg`), javac/Gradle (`/p/A.java:12: error: msg`),
/// Kotlin (`e: file:///p/A.kt:12:5 msg`) and rustc (`--> src/a.rs:12:5`).
pub fn parse_problems(lines: &[String]) -> Vec<Problem> {
    let mut out: Vec<Problem> = vec![];
    for (i, l) in lines.iter().enumerate() {
        let l = l.trim();
        // Maven
        if let Some(rest) = l.strip_prefix("[ERROR] ").or_else(|| l.strip_prefix("[WARNING] "))
            && let Some(b) = rest.find(":[")
            && (rest[..b].ends_with(".java") || rest[..b].ends_with(".kt"))
        {
            let file = rest[..b].to_string();
            let nums = &rest[b + 2..];
            let line = nums.split([',', ']']).next().and_then(|n| n.parse().ok()).unwrap_or(0);
            let message = nums.split_once("] ").map(|(_, m)| m.to_string()).unwrap_or_default();
            out.push(Problem { file, line, message, error: l.starts_with("[ERROR]") });
            continue;
        }
        // javac / gradle: /path/A.java:12: error: message
        if let Some(p) = l.find(".java:").or_else(|| l.find(".kt:"))
            && let Some(rest) = l.get(p..).and_then(|r| r.split_once(':')).map(|(_, r)| r)
            && let Some((num, msg)) = rest.split_once(':')
            && let Ok(line) = num.trim().parse::<u32>()
            && (msg.trim_start().starts_with("error") || msg.trim_start().starts_with("warning"))
        {
            let ext = if l[p..].starts_with(".java") { 5 } else { 3 };
            let file = l[..p + ext].trim_start_matches("e: ").trim_start_matches("file://").to_string();
            let err = msg.trim_start().starts_with("error");
            out.push(Problem { file, line, message: msg.trim_start().split_once(':').map(|(_, m)| m).unwrap_or(msg).trim().to_string(), error: err });
            continue;
        }
        // C# / F# (MSBuild): /path/File.cs(12,5): error CS1002: ; expected [/path/Api.csproj]
        if let Some(p) = l.find(".cs(").or_else(|| l.find(".fs(")).or_else(|| l.find(".vb("))
            && let Some(close) = l[p..].find("): ").map(|c| p + c)
            && let Some(kind) = l[close + 3..].split_whitespace().next()
            && (kind == "error" || kind == "warning")
        {
            let file = l[..p + 3].to_string();
            let line = l[p + 4..close].split(',').next().and_then(|n| n.parse().ok()).unwrap_or(0);
            let msg = l[close + 3 + kind.len()..].trim();
            let msg = msg.rsplit_once(" [").map(|(m, _)| m).unwrap_or(msg).trim().to_string();
            let p = Problem { file, line, message: msg, error: kind == "error" };
            if !out.contains(&p) {
                out.push(p);
            }
            continue;
        }
        // GCC / Clang / as / NASM / swiftc: path/a.s:12:5: error: msg
        if let Some(p) = gcc_style(l) {
            if !out.contains(&p) {
                out.push(p);
            }
            continue;
        }
        // rustc: error[E..]: msg \n --> src/a.rs:12:5
        if let Some(loc) = l.strip_prefix("--> ")
            && let Some(prev) = i.checked_sub(1).and_then(|j| lines.get(j))
        {
            let mut parts = loc.split(':');
            if let (Some(f), Some(n)) = (parts.next(), parts.next().and_then(|n| n.parse().ok())) {
                out.push(Problem { file: f.into(), line: n, message: prev.trim().to_string(), error: prev.trim_start().starts_with("error") });
            }
        }
    }
    out.dedup();
    out
}

/// `file:line[:col]: error|warning|fatal error: message` of C-family
/// compilers, assemblers and swiftc.
fn gcc_style(l: &str) -> Option<Problem> {
    const EXTS: &[&str] = &["c", "h", "cc", "cpp", "cxx", "hpp", "m", "mm", "s", "S", "asm", "nasm", "inc", "swift"];
    for kind in [": error: ", ": fatal error: ", ": warning: "] {
        let Some(k) = l.find(kind) else { continue };
        let mut parts = l[..k].rsplitn(3, ':');
        let (a, b, c) = (parts.next()?, parts.next(), parts.next());
        // file:line:col or file:line
        let (file, line) = match (b, c) {
            (Some(line), Some(file)) if a.parse::<u32>().is_ok() && line.parse::<u32>().is_ok() => (file, line),
            (Some(file), _) if a.parse::<u32>().is_ok() => (if c.is_some() { &l[..l[..k].rfind(':')?] } else { file }, a),
            _ => continue,
        };
        let ext = file.rsplit('.').next().unwrap_or("");
        if !EXTS.contains(&ext) {
            continue;
        }
        return Some(Problem { file: file.to_string(), line: line.parse().ok()?, message: l[k + kind.len()..].trim().to_string(), error: kind != ": warning: " });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_and_c_family_problems() {
        let dir = std::env::temp_dir().join(format!("kw-make-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Makefile"),
            "CC = clang\n.PHONY: all clean\nall: shop tool\n\nshop: main.s pricing.s\n\t$(CC) -g -o $@ main.s pricing.s\n\ntool: tool.c\n\tcc -o tool tool.c\n\nlib.o: lib.c\n\tcc -c lib.c\n%.o: %.c\n\tcc -c $<\nclean:\n\trm -f shop\n",
        )
        .unwrap();
        let info = detect(&dir);
        assert_eq!(info.tool, Tool::Make);
        let mods: Vec<_> = info.modules.iter().map(|m| (m.name.as_str(), m.app)).collect();
        assert_eq!(mods, [("shop", true), ("tool", true)]);
        assert_eq!(command(&info, info.module("shop"), Goal::Build).as_deref(), Some("make shop"));
        assert_eq!(command(&info, None, Goal::Clean).as_deref(), Some("make clean"));
        let _ = std::fs::remove_dir_all(&dir);
        let out: Vec<String> = [
            "pricing.s:12:9: error: unknown instruction",
            "main.asm:7: error: parser: instruction expected",
            "/w/src/a.c:3:5: warning: unused variable 'x' [-Wunused-variable]",
            "ld: warning: no platform load command found",
        ]
        .map(String::from)
        .to_vec();
        let p = parse_problems(&out);
        assert_eq!(p.len(), 3, "{p:?}");
        assert_eq!((p[0].file.as_str(), p[0].line, p[0].error), ("pricing.s", 12, true));
        assert_eq!((p[1].file.as_str(), p[1].line, p[1].message.as_str()), ("main.asm", 7, "parser: instruction expected"));
        assert_eq!((p[2].file.as_str(), p[2].line, p[2].error), ("/w/src/a.c", 3, false));
    }

    #[test]
    fn maven_multi_module() {
        let root = std::env::temp_dir().join(format!("kw-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("svc/order")).unwrap();
        std::fs::create_dir_all(root.join("common")).unwrap();
        std::fs::write(root.join("pom.xml"), "<project><parent><artifactId>spring-boot-starter-parent</artifactId></parent><artifactId>shop</artifactId><packaging>pom</packaging><modules><module>common</module><!-- <module>old</module> --><module>svc/order</module></modules></project>").unwrap();
        std::fs::write(root.join("common/pom.xml"), "<project><parent><artifactId>shop</artifactId></parent><artifactId>common</artifactId><dependencies><dependency><artifactId>x</artifactId></dependency></dependencies></project>").unwrap();
        std::fs::write(root.join("svc/order/pom.xml"), "<project><artifactId>order-service</artifactId><build><plugins><plugin><artifactId>spring-boot-maven-plugin</artifactId></plugin></plugins></build></project>").unwrap();
        let info = detect(&root);
        assert_eq!(info.tool, Tool::Maven);
        let names: Vec<_> = info.modules.iter().map(|m| (m.name.as_str(), m.path.as_str(), m.app)).collect();
        assert_eq!(names, [("shop", ".", false), ("common", "common", false), ("order-service", "svc/order", true)]);
        assert!(info.frameworks.contains(&"spring-boot".to_string()));
        let cmd = command(&info, info.module("order-service"), Goal::Build).unwrap();
        assert!(cmd.ends_with("-B -pl svc/order -am -DskipTests install"), "{cmd}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn problems() {
        let out: Vec<String> = [
            "[ERROR] /w/order/src/main/java/a/OrderService.java:[42,17] cannot find symbol",
            "/w/A.java:7: error: ';' expected",
            "error[E0425]: cannot find value `x`",
            "  --> src/main.rs:3:5",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let p = parse_problems(&out);
        assert_eq!(p[0], Problem { file: "/w/order/src/main/java/a/OrderService.java".into(), line: 42, message: "cannot find symbol".into(), error: true });
        assert_eq!((p[1].file.as_str(), p[1].line, p[1].message.as_str()), ("/w/A.java", 7, "';' expected"));
        assert_eq!((p[2].file.as_str(), p[2].line), ("src/main.rs", 3));
    }
}
