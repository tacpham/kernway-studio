//! Java / Kotlin: kernway's built-in JDWP adapter (in-process, no install).
//!
//! Unlike the other providers there is nothing to locate on PATH: the adapter
//! is `crate::jdwp::adapter`, run on a thread ([`AdapterSpec::Builtin`]).
//! Two styles of configuration are supported:
//!
//! * **attach** ("Remote JVM Debug") – connect to a JVM already started with
//!   `-agentlib:jdwp=transport=dt_socket,server=y,…`; defaults to
//!   `localhost:5005`.
//! * **launch** ("debug from startup") – kernway starts the program itself.
//!   `command` is any shell command containing the `${jdwpAgent}` placeholder,
//!   which the adapter replaces with a `suspend=y` agent on a free port, so
//!   breakpoints in startup code (Spring context initialisation, static
//!   initialisers…) are hit. `jar` or `mainClass` + `classPaths` are shortcuts
//!   that build a plain `java` command.
//!
//! * **launch an application server** – `"server": "tomcat" | "wildfly" |
//!   "payara"` + `"serverHome"` (+ optional `"javaHome"`, `"vmArgs"`,
//!   `"portOffset"` for WildFly, `"domain"` for Payara). [`server_launch`]
//!   expands this into the right command / environment for each server, so a
//!   user only fills in a folder in the Form tab (see the module docs of
//!   `tests/java_servers.rs` for what is verified end to end):
//!   - Tomcat: `catalina.sh run` with `CATALINA_OPTS=${jdwpAgent}`;
//!   - WildFly / JBoss EAP: `standalone.sh` with `JAVA_OPTS=${jdwpAgent} …`;
//!   - Payara / GlassFish: `asadmin start-domain --verbose --debug <domain>`;
//!     the server opens its own debug port (read from `domain.xml`) — set
//!     `suspend=y` in the domain's debug-options to also stop in startup code.
//!
//! [`DebuggerProvider::detect`] recognises Spring Boot projects (Maven
//! `pom.xml` or Gradle build files mentioning Spring Boot) and offers a
//! ready-made launch configuration, like IntelliJ does.

use super::{DebuggerProvider, kind_in};
use crate::dap::config::{DebugConfig, VarContext};
use super::java_env;
use crate::dap::form::{Field, Issue, Kind, Suggestion};
use std::path::{Path, PathBuf};
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};

/// Provider for `"type": "java"` (also `kotlin`, `jdwp`).
pub struct Java;

impl DebuggerProvider for Java {
    fn id(&self) -> &'static str {
        "java"
    }
    fn display_name(&self) -> &'static str {
        "Java / Kotlin (JDWP)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["java", "jdwp", "kotlin"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        Ok(crate::jdwp::adapter::spec())
    }
    /// Expand the high-level keys a user fills in the Form tab
    /// (`framework`, `server`, `javaHome`…) into a concrete `command` / `env`,
    /// then default `sourceRoots` to the workspace, `hostName`/`port` to
    /// `localhost:5005` for attach and `cwd` to the workspace for launch.
    fn complete_args(&self, mut args: J, cx: &VarContext) -> J {
        if args["request"] != "attach" {
            if args.get("cwd").is_none()
                && let Some(ws) = &cx.workspace
            {
                args["cwd"] = json!(ws);
            }
            spring_launch(&mut args);
            server_launch(&mut args);
            java_home(&mut args);
        }
        if args.get("sourceRoots").is_none()
            && args.get("sourcePaths").is_none()
            && let Some(ws) = &cx.workspace
        {
            args["sourceRoots"] = json!([ws]);
        }
        if args["request"] == "attach" {
            if args.get("hostName").is_none() && args.get("host").is_none() {
                args["hostName"] = json!("localhost");
            }
            if args.get("port").is_none() {
                args["port"] = json!(5005);
            }
        }
        args
    }
    fn form(&self, raw: &J, cx: &VarContext) -> Vec<Field> {
        java_form(raw, cx)
    }
    fn group(&self, raw: &J) -> String {
        group_of(raw).to_string()
    }
    fn check(&self, raw: &J, cx: &VarContext) -> Vec<Issue> {
        java_check(&crate::dap::config::substitute(raw, cx), cx)
    }
    fn suggest(&self, key: &str, raw: &J, _cx: &VarContext) -> Vec<Suggestion> {
        java_suggest(key, raw)
    }
    /// One starter per configuration type, named like IntelliJ's types.
    /// Server homes are pre-filled when an installation is found.
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        let home = |s: &str| java_env::server_homes(s).first().map(|p| p.display().to_string()).unwrap_or_default();
        vec![
            json!({ "name": "Spring Boot", "type": "java", "request": "launch", "framework": "spring-boot", "buildTool": "maven" }),
            json!({ "name": "Tomcat Server", "type": "java", "request": "launch", "server": "tomcat", "serverHome": home("tomcat") }),
            json!({ "name": "WildFly / JBoss", "type": "java", "request": "launch", "server": "wildfly", "serverHome": home("wildfly") }),
            json!({ "name": "Payara / GlassFish", "type": "java", "request": "launch", "server": "payara", "serverHome": home("payara"), "domain": "domain1" }),
            json!({ "name": "Application", "type": "java", "request": "launch", "mainClass": "", "classPaths": ["${workspaceFolder}/target/classes"] }),
            json!({ "name": "JAR Application", "type": "java", "request": "launch", "jar": "" }),
            json!({ "name": "Shell Command", "type": "java", "request": "launch", "command": "java ${jdwpAgent} -jar app.jar" }),
            json!({ "name": "Remote JVM Debug", "type": "java", "request": "attach", "hostName": "localhost", "port": 5005 }),
        ]
    }
    /// Spring Boot auto-detection: a `pom.xml` mentioning `spring-boot` (named
    /// after the project's `artifactId`), or a Gradle build using
    /// `org.springframework.boot`. Like IntelliJ, the configuration is ready
    /// to run without opening the dialog.
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        let mut out = vec![];
        // Docker Compose services started with a JDWP agent → attach configurations
        // (the compose model is cached in .kernway/project.json by the project scan).
        let pd = crate::workspace::ProjectDir::new(ws);
        if let Some(model) = pd.get_key(crate::workspace::PROJECT, "project").map(|p| p["compose"]["model"].clone()).filter(|m| m.is_object()) {
            out.extend(crate::docker::attach_configs(&crate::docker::jdwp_services(&model, ws)));
        }
        // Multi-module Maven: one Spring Boot configuration per application module.
        let info = crate::build::detect(ws);
        let apps: Vec<_> = info.modules.iter().filter(|m| m.app && m.path != ".").collect();
        if info.tool == crate::build::Tool::Maven && !apps.is_empty() {
            for m in apps {
                out.push(json!({ "name": format!("Spring Boot: {}", m.name), "type": "java", "request": "launch",
                                 "framework": "spring-boot", "buildTool": "maven", "module": m.path, "cwd": "${workspaceFolder}" }));
            }
            return out;
        }
        if let Ok(pom) = std::fs::read_to_string(ws.join("pom.xml"))
            && pom.contains("spring-boot")
        {
            // The first <artifactId> after </parent> is the project's own, not the parent's.
            let name = tag_after(&pom, "</parent>", "artifactId").unwrap_or_else(|| "app".into());
            out.push(json!({ "name": format!("Spring Boot: {name}"), "type": "java", "request": "launch",
                             "framework": "spring-boot", "buildTool": "maven", "cwd": "${workspaceFolder}" }));
        }
        for g in ["build.gradle", "build.gradle.kts"] {
            if let Ok(b) = std::fs::read_to_string(ws.join(g))
                && b.contains("org.springframework.boot")
            {
                let name = ws.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "app".into());
                out.push(json!({ "name": format!("Spring Boot: {name}"), "type": "java", "request": "launch",
                                 "framework": "spring-boot", "buildTool": "gradle", "cwd": "${workspaceFolder}" }));
                break;
            }
        }
        out
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["java", "kt", "jsp"]
    }
    fn install_hint(&self) -> &'static str {
        "Built in. Start the JVM with -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005"
    }
}

/// First `<tag>` value appearing after `marker` (falls back to the whole text).
fn tag_after(text: &str, marker: &str, tag: &str) -> Option<String> {
    let from = text.find(marker).map(|i| i + marker.len()).unwrap_or(0);
    let open = format!("<{tag}>");
    let i = text[from..].find(&open)? + from + open.len();
    let j = text[i..].find('<')? + i;
    Some(text[i..j].trim().to_string())
}

/// Build the boot JAR with Gradle, then run it under the debug agent.
/// (bootRun forks its own JVM and has no portable way to inject our agent.)
fn gradle_boot_command(gradlew: &str) -> String {
    if cfg!(windows) {
        format!("{gradlew} -q bootJar && for %f in (build\\libs\\*.jar) do (echo %f | findstr /v plain >nul && java ${{jdwpAgent}} -jar %f)")
    } else {
        format!("{gradlew} -q bootJar && java ${{jdwpAgent}} -jar \"$(ls build/libs/*.jar | grep -v -- -plain | head -1)\"")
    }
}

// ---------------------------------------------------------------- servers

pub const SERVERS: &[(&str, &str)] =
    &[("", "None (plain Java program)"), ("tomcat", "Apache Tomcat"), ("wildfly", "WildFly / JBoss EAP"), ("payara", "Payara / GlassFish")];

fn script(home: &str, name: &str) -> String {
    let ext = if cfg!(windows) { ".bat" } else if name == "asadmin" { "" } else { ".sh" };
    let p = Path::new(home).join("bin").join(format!("{name}{ext}"));
    format!("\"{}\"", p.display())
}

/// Expand `"server"` + `"serverHome"` into `command` / `env` / `port` / `cwd`
/// (only when the user has not written a `command` of their own).
pub fn server_launch(args: &mut J) {
    let Some(server) = args["server"].as_str().map(str::to_lowercase) else { return };
    if args.get("command").is_some() {
        return;
    }
    let home = args["serverHome"].as_str().unwrap_or("").trim().to_string();
    if home.is_empty() {
        return; // the adapter reports the missing command
    }
    let vm = args["vmArgs"].as_str().unwrap_or("").trim().to_string();
    let mut env = args["env"].as_object().cloned().unwrap_or_default();
    let with_vm = |base: &str| if vm.is_empty() { base.to_string() } else { format!("{base} {vm}") };
    match server.as_str() {
        "tomcat" => {
            args["command"] = json!(format!("{} run", script(&home, "catalina")));
            env.insert("CATALINA_OPTS".into(), json!(with_vm("${jdwpAgent}")));
        }
        "wildfly" | "jboss" | "eap" => {
            let offset = args["portOffset"].as_u64().map(|o| format!(" -Djboss.socket.binding.port-offset={o}")).unwrap_or_default();
            args["command"] = json!(format!("{}{offset}", script(&home, "standalone")));
            // JAVA_OPTS replaces standalone.conf's defaults: keep the ones that matter.
            env.insert(
                "JAVA_OPTS".into(),
                json!(with_vm("${jdwpAgent} -Djava.net.preferIPv4Stack=true -Djboss.modules.system.pkgs=org.jboss.byteman -Djava.awt.headless=true")),
            );
        }
        "payara" | "glassfish" => {
            let domain = args["domain"].as_str().filter(|d| !d.trim().is_empty()).unwrap_or("domain1").to_string();
            args["command"] = json!(format!("{} start-domain --verbose --debug {domain}", script(&home, "asadmin")));
            if args.get("port").is_none() {
                args["port"] = json!(payara_debug_port(Path::new(&home), &domain).unwrap_or(9009));
            }
        }
        _ => return,
    }
    args["env"] = J::Object(env);
    if args.get("cwd").is_none() {
        args["cwd"] = json!(home);
    }
}

/// The JDWP port in `<home>/glassfish/domains/<domain>/config/domain.xml`
/// (`debug-options="…address=9009"` of the first config).
fn payara_debug_port(home: &Path, domain: &str) -> Option<u16> {
    let xml = ["glassfish/domains", "domains"]
        .iter()
        .find_map(|d| std::fs::read_to_string(home.join(d).join(domain).join("config/domain.xml")).ok())?;
    let i = xml.find("debug-options=\"")?;
    let opts = &xml[i..i + xml[i..].find("\" ")?.min(400)];
    let a = opts.find("address=")? + "address=".len();
    let digits: String = opts[a..].chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// `"javaHome"` → `JAVA_HOME` (and Payara's `AS_JAVA`) for scripts, and the
/// `java` executable for `jar` / `mainClass` launches.
fn java_home(args: &mut J) {
    let Some(jh) = args["javaHome"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from) else { return };
    let mut env = args["env"].as_object().cloned().unwrap_or_default();
    env.entry("JAVA_HOME").or_insert(json!(jh));
    env.entry("AS_JAVA").or_insert(json!(jh));
    args["env"] = J::Object(env);
    if args.get("javaExec").is_none() {
        args["javaExec"] = json!(Path::new(&jh).join("bin").join("java").display().to_string());
    }
}

// ---------------------------------------------------------------- Spring Boot

/// `"framework": "spring-boot"` → run through the build tool so the
/// project's classpath, resources and devtools behave exactly as in a terminal.
pub fn spring_launch(args: &mut J) {
    if args["framework"] != "spring-boot" || args.get("command").is_some() {
        return;
    }
    let dir = args["cwd"].as_str().map(PathBuf::from);
    let vm = args["vmArgs"].as_str().unwrap_or("").trim().to_string();
    let agent = if vm.is_empty() { "${jdwpAgent}".to_string() } else { format!("${{jdwpAgent}} {vm}") };
    let quote = |p: &Path| format!("\"{}\"", p.display());
    let cmd = if args["buildTool"] == "gradle" {
        let g = java_env::gradle(dir.as_deref()).map(|p| quote(&p)).unwrap_or_else(|| "gradle".into());
        gradle_boot_command(&g).replace("java ${jdwpAgent}", &format!("java {agent}"))
    } else {
        let m = java_env::maven(dir.as_deref(), args["mavenHome"].as_str())
            .map(|p| quote(&p))
            .unwrap_or_else(|| (if cfg!(windows) { "mvn.cmd" } else { "mvn" }).into());
        match args["module"].as_str().filter(|m| !m.is_empty() && *m != ".") {
            // A module of a multi-module build: install what it depends on, then run it.
            Some(module) => format!(
                "{m} -q -pl {module} -am -DskipTests install && {m} -q -pl {module} spring-boot:run \"-Dspring-boot.run.jvmArguments={agent}\""
            ),
            None => format!("{m} -q spring-boot:run \"-Dspring-boot.run.jvmArguments={agent}\""),
        }
    };
    args["command"] = json!(cmd);
    if let Some(p) = args["profiles"].as_str().map(str::trim).filter(|p| !p.is_empty()) {
        let mut env = args["env"].as_object().cloned().unwrap_or_default();
        env.insert("SPRING_PROFILES_ACTIVE".into(), json!(p));
        args["env"] = J::Object(env);
    }
}

// ---------------------------------------------------------------- dialog: groups, form, checks

/// Tree group of a configuration, named like IntelliJ's configuration types.
pub fn group_of(raw: &J) -> &'static str {
    if raw["request"] == "attach" {
        return "Remote JVM Debug";
    }
    if raw["framework"] == "spring-boot" {
        return "Spring Boot";
    }
    match raw["server"].as_str().unwrap_or("") {
        "tomcat" => return "Tomcat Server",
        "wildfly" | "jboss" | "eap" => return "WildFly / JBoss",
        "payara" | "glassfish" => return "Payara / GlassFish",
        _ => {}
    }
    if raw.get("command").is_some_and(|c| c.as_str().is_some_and(|c| !c.is_empty())) {
        // e.g. older "Spring Boot: …" configurations written as commands.
        if raw["command"].as_str().is_some_and(|c| c.contains("spring-boot") || c.contains("bootJar")) {
            return "Spring Boot";
        }
        return "Shell Command";
    }
    if raw.get("jar").is_some() {
        return "JAR Application";
    }
    "Application"
}

fn server_label(server: &str) -> &'static str {
    SERVERS.iter().find(|(v, _)| *v == server).map(|(_, l)| *l).unwrap_or("server")
}

/// IntelliJ-like form: the fields depend on the configuration type. Hints
/// show what is used when a field is left empty (detected JDK, Maven…).
fn java_form(raw: &J, cx: &VarContext) -> Vec<Field> {
    let mut f = vec![Field::new("name", "Name", Kind::Text).required()];
    let sys = java_env::system_jdk().map(|j| format!("System default: {} ({})", j.version, j.home.display())).unwrap_or_else(|| "No JDK found — choose one".into());
    let jdk = Field::new("javaHome", "JDK", Kind::Dir).hint(&sys).help("Leave empty to use JAVA_HOME / java on PATH");
    let roots = Field::new("sourceRoots", "Source roots", Kind::List)
        .hint("one folder per line (default: the project folder)")
        .help("Where to find .java files for stack frames");
    let env = Field::new("env", "Environment", Kind::Env).hint("NAME=value, one per line");
    let vm = Field::new("vmArgs", "VM options", Kind::Text).hint("-Xmx1g -Dfoo=bar");
    match group_of(raw) {
        "Remote JVM Debug" => {
            f.push(Field::new("hostName", "Host", Kind::Text).hint("localhost"));
            f.push(Field::new("port", "Port", Kind::Number).required().hint("5005").help(
                "JVM started with -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005\n\
                 Tomcat: catalina.sh jpda run (8000) · WildFly: standalone.sh --debug (8787) · Payara: asadmin start-domain --debug (9009)",
            ));
            f.push(roots);
        }
        "Spring Boot" if raw.get("command").is_none() => {
            f.push(Field::new("buildTool", "Build tool", Kind::Choice(vec![("maven", "Maven"), ("gradle", "Gradle")])));
            let project = crate::dap::config::substitute(&raw["cwd"], cx).as_str().map(PathBuf::from).or_else(|| cx.workspace.clone());
            if raw["buildTool"] == "gradle" {
                let g = java_env::gradle(project.as_deref()).map(|p| format!("auto: {}", p.display())).unwrap_or_else(|| "Gradle not found".into());
                f.push(Field::new("cwd", "Project folder", Kind::Dir).hint(&format!("the opened folder · {g}")));
            } else {
                let m = java_env::maven(project.as_deref(), None).map(|p| format!("auto: {}", p.display())).unwrap_or_else(|| "Maven not found — choose its folder".into());
                f.push(Field::new("mavenHome", "Maven home", Kind::Dir).hint(&m).help("Leave empty to use the project's ./mvnw or mvn on PATH"));
                f.push(Field::new("cwd", "Project folder", Kind::Dir).hint("the opened folder"));
            }
            f.push(jdk);
            f.push(Field::new("profiles", "Active profiles", Kind::Text).hint("dev,local"));
            f.push(vm);
            f.push(env);
            f.push(roots);
        }
        "Tomcat Server" | "WildFly / JBoss" | "Payara / GlassFish" => {
            f.push(Field::new("server", "Application server", Kind::Choice(SERVERS[1..].to_vec())));
            let server = raw["server"].as_str().unwrap_or("");
            f.push(Field::new("serverHome", "Server home", Kind::Dir).required().hint(match server {
                "tomcat" => "folder containing bin/catalina.sh",
                "wildfly" => "folder containing bin/standalone.sh",
                _ => "folder containing bin/asadmin",
            }));
            f.push(jdk);
            match server {
                "wildfly" => f.push(Field::new("portOffset", "Port offset", Kind::Number).hint("0").help("100 → HTTP 8180, management 10090")),
                "payara" => {
                    f.push(Field::new("domain", "Domain", Kind::Text).hint("domain1"));
                    f.push(Field::new("port", "Debug port", Kind::Number).hint("from domain.xml (9009)").help(
                        "Payara opens its own debug port. To stop in startup code set suspend=y:\n\
                         asadmin set configs.config.server-config.java-config.debug-options=\"-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=9009\"",
                    ));
                }
                _ => {}
            }
            f.push(vm);
            f.push(env);
            f.push(roots);
        }
        "Shell Command" | "Spring Boot" => {
            f.push(
                Field::new("command", "Command", Kind::Text)
                    .required()
                    .hint("mvn spring-boot:run \"-Dspring-boot.run.jvmArguments=${jdwpAgent}\"")
                    .help("Any shell command; ${jdwpAgent} is replaced by the debug agent (suspend=y on a free port)."),
            );
            f.push(Field::new("cwd", "Working directory", Kind::Dir).hint("the opened folder"));
            f.push(jdk);
            f.push(env);
            f.push(roots);
        }
        "JAR Application" => {
            f.push(Field::new("jar", "JAR", Kind::File).required().hint("target/app.jar"));
            f.push(vm);
            f.push(Field::new("args", "Program arguments", Kind::List).hint("one per line"));
            f.push(jdk);
            f.push(Field::new("cwd", "Working directory", Kind::Dir).hint("the opened folder"));
            f.push(env);
            f.push(roots);
        }
        _ => {
            f.push(Field::new("mainClass", "Main class", Kind::Text).required().hint("com.example.Main"));
            f.push(Field::new("classPaths", "Class path", Kind::List).hint("one entry per line (target/classes, libs…)"));
            f.push(vm);
            f.push(Field::new("args", "Program arguments", Kind::List).hint("one per line"));
            f.push(jdk);
            f.push(Field::new("cwd", "Working directory", Kind::Dir).hint("the opened folder"));
            f.push(env);
            f.push(roots);
        }
    }
    f
}

/// Checks run while the dialog is open (`raw` already has `${…}` substituted).
fn java_check(raw: &J, cx: &VarContext) -> Vec<Issue> {
    let mut out = vec![];
    let group = group_of(raw);
    if group == "Remote JVM Debug" {
        return out;
    }
    match raw["javaHome"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        Some(jh) if java_env::jdk_at(Path::new(jh)).is_none() => out.push(Issue::error("javaHome", "Not a JDK: bin/java not found in this folder")),
        None if java_env::system_jdk().is_none() => out.push(Issue::error("javaHome", "No JDK found on this machine — install one or choose its folder")),
        _ => {}
    }
    let project = raw["cwd"].as_str().map(PathBuf::from).or_else(|| cx.workspace.clone());
    match group {
        "Spring Boot" if raw.get("command").is_none() => {
            if raw["buildTool"] == "gradle" {
                if java_env::gradle(project.as_deref()).is_none() {
                    out.push(Issue::error("buildTool", "Gradle not found: add ./gradlew to the project or install Gradle"));
                }
            } else {
                match raw["mavenHome"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(h) if java_env::maven(None, Some(h)).is_none() => out.push(Issue::error("mavenHome", "Not a Maven installation: bin/mvn not found")),
                    None if java_env::maven(project.as_deref(), None).is_none() => {
                        out.push(Issue::error("mavenHome", "Maven not found: install it, add ./mvnw, or choose its folder"))
                    }
                    _ => {}
                }
            }
            if let Some(p) = &project
                && !p.join("pom.xml").is_file()
                && !p.join("build.gradle").is_file()
                && !p.join("build.gradle.kts").is_file()
            {
                out.push(Issue::error("cwd", "No pom.xml or build.gradle in this folder"));
            }
        }
        "Tomcat Server" | "WildFly / JBoss" | "Payara / GlassFish" => {
            let server = raw["server"].as_str().unwrap_or("");
            match raw["serverHome"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                None => out.push(Issue::error("serverHome", format!("Choose the {} folder", server_label(server)))),
                Some(h) if !java_env::is_server_home(server, Path::new(h)) => out.push(Issue::error(
                    "serverHome",
                    format!("Not a {} installation: {} not found", server_label(server), java_env::server_marker(server)),
                )),
                Some(h) if server == "payara" => {
                    let d = raw["domain"].as_str().filter(|d| !d.trim().is_empty()).unwrap_or("domain1");
                    if !Path::new(h).join("glassfish/domains").join(d).is_dir() {
                        out.push(Issue::error("domain", format!("Domain \"{d}\" not found in glassfish/domains")));
                    }
                }
                _ => {}
            }
        }
        "JAR Application" => {
            if let Some(j) = raw["jar"].as_str().filter(|j| !j.trim().is_empty()) {
                let p = project.as_deref().map(|d| d.join(j)).unwrap_or_else(|| PathBuf::from(j));
                if !p.is_file() {
                    out.push(Issue::warning("jar", "File not found (yet) — build the project first"));
                }
            }
        }
        "Shell Command" | "Spring Boot" => {
            let c = raw["command"].as_str().unwrap_or("");
            if !c.contains("${jdwpAgent}") && raw.get("port").is_none() && !raw["env"].to_string().contains("${jdwpAgent}") {
                out.push(Issue::error("command", "Put ${jdwpAgent} where the debug agent goes, e.g. java ${jdwpAgent} -jar app.jar"));
            }
        }
        _ => {}
    }
    out
}

fn java_suggest(key: &str, raw: &J) -> Vec<Suggestion> {
    let s = |value: String, label: String| Suggestion { value, label };
    match key {
        "javaHome" => java_env::jdks().iter().map(|j| s(j.home.display().to_string(), j.label())).collect(),
        "serverHome" => {
            let server = raw["server"].as_str().unwrap_or("");
            java_env::server_homes(server)
                .into_iter()
                .map(|h| {
                    let v = java_env::server_version(server, &h).map(|v| format!("{v} — ")).unwrap_or_default();
                    s(h.display().to_string(), format!("{v}{}", h.display()))
                })
                .collect()
        }
        "mavenHome" => java_env::maven_homes().into_iter().map(|h| s(h.display().to_string(), h.display().to_string())).collect(),
        _ => vec![],
    }
}

#[cfg(test)]
mod server_tests {
    use super::*;

    #[test]
    fn expands_servers() {
        let mut t = json!({ "request": "launch", "server": "tomcat", "serverHome": "/srv/tc", "vmArgs": "-Xmx1g", "javaHome": "/jdk" });
        server_launch(&mut t);
        java_home(&mut t);
        assert!(t["command"].as_str().unwrap().contains("catalina") && t["command"].as_str().unwrap().ends_with(" run"));
        assert_eq!(t["env"]["CATALINA_OPTS"], "${jdwpAgent} -Xmx1g");
        assert_eq!(t["env"]["JAVA_HOME"], "/jdk");
        assert_eq!(t["cwd"], "/srv/tc");

        let mut w = json!({ "server": "wildfly", "serverHome": "/srv/wf", "portOffset": 100 });
        server_launch(&mut w);
        assert!(w["command"].as_str().unwrap().ends_with("-Djboss.socket.binding.port-offset=100"));
        assert!(w["env"]["JAVA_OPTS"].as_str().unwrap().starts_with("${jdwpAgent} "));

        let dir = std::env::temp_dir().join(format!("kw-payara-{}", std::process::id()));
        let cfg = dir.join("glassfish/domains/d1/config");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(cfg.join("domain.xml"), r#"<java-config debug-options="-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=20009" x="">"#).unwrap();
        let mut p = json!({ "server": "payara", "serverHome": dir, "domain": "d1" });
        server_launch(&mut p);
        assert_eq!(p["port"], 20009, "debug port read from domain.xml");
        assert!(p["command"].as_str().unwrap().ends_with("start-domain --verbose --debug d1"));
        let _ = std::fs::remove_dir_all(&dir);

        let mut sb = json!({ "framework": "spring-boot", "buildTool": "maven", "cwd": "/nowhere", "vmArgs": "-Xmx1g", "profiles": "dev" });
        spring_launch(&mut sb);
        let c = sb["command"].as_str().unwrap();
        assert!(c.contains("spring-boot:run") && c.contains("jvmArguments=${jdwpAgent} -Xmx1g"), "{c}");
        assert_eq!(sb["env"]["SPRING_PROFILES_ACTIVE"], "dev");

        let mut own = json!({ "server": "tomcat", "serverHome": "/x", "command": "my.sh" });
        server_launch(&mut own);
        assert_eq!(own["command"], "my.sh", "an explicit command wins");
    }

    #[test]
    fn form_depends_on_mode_and_server() {
        let keys = |raw: J| java_form(&raw, &VarContext::default()).into_iter().map(|f| f.key).collect::<Vec<_>>();
        assert!(keys(json!({ "request": "attach" })).contains(&"port".to_string()));
        let tomcat = keys(json!({ "request": "launch", "server": "tomcat" }));
        assert!(tomcat.contains(&"serverHome".to_string()) && !tomcat.contains(&"jar".to_string()));
        assert!(keys(json!({ "request": "launch", "server": "payara" })).contains(&"domain".to_string()));
        assert!(keys(json!({ "request": "launch", "mainClass": "" })).contains(&"mainClass".to_string()));
        assert!(keys(json!({ "request": "launch", "framework": "spring-boot" })).contains(&"mavenHome".to_string()));
    }

    #[test]
    fn groups_and_checks() {
        let cx = VarContext::default();
        assert_eq!(group_of(&json!({ "request": "attach" })), "Remote JVM Debug");
        assert_eq!(group_of(&json!({ "framework": "spring-boot" })), "Spring Boot");
        assert_eq!(group_of(&json!({ "command": "mvn -q spring-boot:run" })), "Spring Boot");
        assert_eq!(group_of(&json!({ "server": "wildfly" })), "WildFly / JBoss");
        assert_eq!(group_of(&json!({ "jar": "a.jar" })), "JAR Application");
        let keys = |raw: J| java_check(&raw, &cx).into_iter().filter(|i| i.error).map(|i| i.key).collect::<Vec<_>>();
        assert!(keys(json!({ "server": "tomcat" })).contains(&"serverHome".to_string()), "empty server home is red");
        assert!(keys(json!({ "server": "tomcat", "serverHome": "/definitely/not/here" })).contains(&"serverHome".to_string()));
        assert!(keys(json!({ "server": "tomcat", "javaHome": "/nope" })).contains(&"javaHome".to_string()));
        assert!(keys(json!({ "command": "java -jar x.jar" })).contains(&"command".to_string()), "missing ${{jdwpAgent}}");
        assert!(keys(json!({ "request": "attach" })).is_empty());
    }
}
