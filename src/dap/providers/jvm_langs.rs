//! Scala, Groovy and Clojure: they compile to JVM classes, so kernway's own
//! JDWP debugger (`crate::jdwp`, the one Java and Kotlin use) debugs them
//! with no adapter to install. Breakpoints find their classes by the
//! `SourceFile` attribute every compiler writes (`Main.scala`,
//! `deploy.groovy`, `core.clj`), the stack and variables look exactly as
//! they do for Java.
//!
//! What differs is how the program starts: each language has its runner
//! (scala-cli / sbt, groovy, clojure / Leiningen), and the debug agent goes
//! where that runner passes JVM options. A configuration names the runner
//! and the program (the Form tab); [`launch_command`] writes the concrete
//! `command` with `${jdwpAgent}`, which the JDWP adapter fills in.

use super::{DebuggerProvider, kind_in, which};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::{Field, Issue, Kind, Suggestion};
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};
use std::path::Path;

/// Provider for `"type": "scala" | "groovy" | "clojure"`.
pub struct JvmLangs;

const HINT: &str = "Debugged by kernway's own JVM debugger (nothing to install for it). The program runs with its usual tool: \
scala-cli or sbt (https://scala-lang.org/download), groovy (https://groovy-lang.org/install.html), \
clojure or lein (https://clojure.org/guides/install_clojure).";

/// The runners each language can start with (configuration key `runner`),
/// the first one is the default.
fn runners(lang: &str) -> &'static [(&'static str, &'static str)] {
    match lang {
        "scala" => &[("scala", "scala-cli (scala run)"), ("sbt", "sbt (sbt run)")],
        "groovy" => &[("groovy", "groovy")],
        "clojure" => &[("clojure", "Clojure CLI (clojure -M)"), ("lein", "Leiningen (lein run)")],
        _ => &[],
    }
}

/// The configuration's language (its `type`, lower case).
fn lang_of(raw: &J) -> String {
    raw["type"].as_str().unwrap_or("").to_ascii_lowercase()
}

/// The runner a configuration uses (`runner`, else the language's first).
fn runner_of(raw: &J) -> String {
    let lang = lang_of(raw);
    raw["runner"].as_str().filter(|r| !r.is_empty()).map(String::from).unwrap_or_else(|| runners(&lang).first().map(|r| r.0.to_string()).unwrap_or_default())
}

/// The executable a runner needs (scala-cli also installs as `scala`).
fn tool_names(runner: &str) -> &'static [&'static str] {
    match runner {
        "scala" => &["scala-cli", "scala"],
        "sbt" => &["sbt"],
        "groovy" => &["groovy"],
        "clojure" => &["clojure", "clj"],
        "lein" => &["lein"],
        _ => &[],
    }
}

fn quote(s: &str) -> String {
    if s.contains([' ', '"', '\'', '$', '(', ')']) { format!("\"{}\"", s.replace('"', "\\\"")) } else { s.to_string() }
}

/// The shell command that starts the program with the debug agent, and the
/// environment it needs. `${jdwpAgent}` is where the agent goes (filled in
/// by the JDWP adapter with a free port and `suspend=y`, so code that runs at
/// start-up can be stopped in too).
pub fn launch_command(raw: &J) -> Option<(String, Vec<(String, String)>)> {
    let runner = runner_of(raw);
    let program = raw["program"].as_str().unwrap_or("").trim();
    let args: Vec<String> = raw["args"].as_array().map(|v| v.iter().filter_map(|a| a.as_str()).map(quote).collect()).unwrap_or_default();
    let args = args.join(" ");
    let vm = raw["vmArgs"].as_str().unwrap_or("").trim();
    let tool = which(tool_names(&runner), "").map(|p| quote(&p.display().to_string())).unwrap_or_else(|| tool_names(&runner).first().unwrap_or(&"").to_string());
    let with_vm = |opt: &str| -> String {
        // One JVM option per runner flag (`-J-Xmx1g`), the agent first.
        std::iter::once("${jdwpAgent}").chain(vm.split_whitespace()).map(|o| format!("{opt}{o}")).collect::<Vec<_>>().join(" ")
    };
    let tail = |s: String| if args.is_empty() { s } else { format!("{s} {args}") };
    let mut env = vec![];
    let cmd = match runner.as_str() {
        // scala-cli compiles (in its own build server), then starts the
        // program's JVM with these options.
        "scala" => {
            let opts = std::iter::once("${jdwpAgent}").chain(vm.split_whitespace()).map(|o| format!("--java-opt {o}")).collect::<Vec<_>>().join(" ");
            let target = if program.is_empty() { ".".to_string() } else { quote(program) };
            let s = format!("{tool} run {target} {opts}");
            if args.is_empty() { s } else { format!("{s} -- {args}") }
        }
        // sbt runs the program inside its own JVM (`fork := false`, the default).
        "sbt" => format!("{tool} {} \"run{}\"", with_vm("-J"), if args.is_empty() { String::new() } else { format!(" {args}") }),
        // groovy reads JVM options from JAVA_OPTS.
        "groovy" => {
            env.push(("JAVA_OPTS".into(), if vm.is_empty() { "${jdwpAgent}".into() } else { format!("${{jdwpAgent}} {vm}") }));
            tail(format!("{tool} {}", quote(program)))
        }
        "clojure" => tail(format!("{tool} {} -M {}", with_vm("-J"), quote(program))),
        // Leiningen reads JVM options from JVM_OPTS.
        "lein" => {
            env.push(("JVM_OPTS".into(), if vm.is_empty() { "${jdwpAgent}".into() } else { format!("${{jdwpAgent}} {vm}") }));
            tail(format!("{tool} run"))
        }
        _ => return None,
    };
    Some((cmd, env))
}

/// Whether a runner takes a program file (sbt and lein run the project).
fn takes_program(runner: &str) -> bool {
    !matches!(runner, "sbt" | "lein")
}

impl DebuggerProvider for JvmLangs {
    fn id(&self) -> &'static str {
        "jvm-langs"
    }
    fn display_name(&self) -> &'static str {
        "Scala / Groovy / Clojure (JDWP)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["scala", "groovy", "clojure"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        Ok(crate::jdwp::adapter::spec())
    }
    /// The runner and program become the JDWP adapter's `command` (+ env);
    /// then the Java defaults (source roots, cwd, `javaHome`).
    fn complete_args(&self, mut args: J, cx: &VarContext) -> J {
        if args.get("request").is_none() {
            args["request"] = json!("launch");
        }
        if args["request"] == "launch" && args.get("command").is_none() {
            if args["program"].as_str().is_none_or(|p| p.is_empty())
                && takes_program(&runner_of(&args))
                && let Some(f) = &cx.file
            {
                args["program"] = json!(f.display().to_string());
            }
            if let Some((cmd, env)) = launch_command(&args) {
                args["command"] = json!(cmd);
                let mut e = args["env"].as_object().cloned().unwrap_or_default();
                for (k, v) in env {
                    // The person's own value of JAVA_OPTS keeps the agent too.
                    let v = match e.get(&k).and_then(|x| x.as_str()) {
                        Some(mine) if !mine.contains("${jdwpAgent}") => format!("{v} {mine}"),
                        _ => v,
                    };
                    e.insert(k, json!(v));
                }
                args["env"] = J::Object(e);
            }
        }
        super::java::Java.complete_args(args, cx)
    }
    fn form(&self, raw: &J, _cx: &VarContext) -> Vec<Field> {
        let lang = lang_of(raw);
        let runner = runner_of(raw);
        let mut f = vec![Field::new("name", "Name", Kind::Text).required()];
        if raw["request"] == "attach" {
            f.push(Field::new("hostName", "Host", Kind::Text).hint("localhost"));
            f.push(Field::new("port", "Port", Kind::Number).required().hint("5005").help("The JVM started with -agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=*:5005"));
            f.push(Field::new("sourceRoots", "Source roots", Kind::List).hint("one folder per line (default: the project folder)"));
            return f;
        }
        let choices: Vec<(&'static str, &'static str)> = runners(&lang).to_vec();
        if choices.len() > 1 {
            f.push(Field::new("runner", "Run with", Kind::Choice(choices)));
        }
        if takes_program(&runner) {
            let what = match lang.as_str() {
                "scala" => "the .scala file or the project folder (scala-cli)",
                "groovy" => "the .groovy script",
                _ => "the .clj file",
            };
            f.push(Field::new("program", if runner == "scala" { "Program" } else { "Script" }, Kind::File).required().hint(what));
        }
        f.push(Field::new("args", "Program arguments", Kind::List).hint("one per line"));
        f.push(Field::new("cwd", "Working directory", Kind::Dir).hint("the opened folder"));
        f.push(Field::new("vmArgs", "VM options", Kind::Text).hint("-Xmx1g -Dfoo=bar"));
        f.push(Field::new("javaHome", "JDK", Kind::Dir).help("Leave empty to use JAVA_HOME / java on PATH"));
        f.push(Field::new("env", "Environment", Kind::Env).hint("NAME=value, one per line"));
        f
    }
    fn group(&self, raw: &J) -> String {
        match lang_of(raw).as_str() {
            "scala" => "Scala",
            "groovy" => "Groovy",
            _ => "Clojure",
        }
        .to_string()
    }
    fn check(&self, raw: &J, cx: &VarContext) -> Vec<Issue> {
        let mut v = vec![];
        if raw["request"] == "attach" {
            return v;
        }
        let runner = runner_of(raw);
        if raw.get("command").is_none() {
            let names = tool_names(&runner);
            if names.is_empty() {
                v.push(Issue::error("runner", format!("unknown runner \"{runner}\"")));
            } else if which(names, "").is_none() {
                v.push(Issue::error("runner", format!("{} was not found on this computer. {HINT}", names[0])));
            }
            if takes_program(&runner) {
                let p = crate::dap::config::substitute(&raw["program"], cx);
                match p.as_str() {
                    Some(p) if p.contains("${") => {}
                    Some(p) if !p.is_empty() && !Path::new(p).exists() => v.push(Issue::error("program", format!("{p} does not exist"))),
                    None | Some("") if runner != "scala" => v.push(Issue::error("program", "the script to debug")),
                    _ => {}
                }
            }
        }
        if which(&["java"], "JAVA_HOME").is_none() && raw["javaHome"].as_str().is_none_or(|j| j.is_empty()) {
            v.push(Issue::error("javaHome", "No JDK found — install one or choose it here"));
        }
        v
    }
    fn suggest(&self, key: &str, raw: &J, _cx: &VarContext) -> Vec<Suggestion> {
        match key {
            "runner" => runners(&lang_of(raw)).iter().map(|(v, l)| Suggestion { value: v.to_string(), label: l.to_string() }).collect(),
            _ => vec![],
        }
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![
            json!({ "name": "Scala: Current File", "type": "scala", "request": "launch", "runner": "scala", "program": "${file}" }),
            json!({ "name": "Scala: sbt run", "type": "scala", "request": "launch", "runner": "sbt" }),
            json!({ "name": "Groovy: Current Script", "type": "groovy", "request": "launch", "program": "${file}" }),
            json!({ "name": "Clojure: Current File", "type": "clojure", "request": "launch", "runner": "clojure", "program": "${file}" }),
            json!({ "name": "Clojure: lein run", "type": "clojure", "request": "launch", "runner": "lein" }),
        ]
    }
    /// sbt / Leiningen / deps.edn projects get their run configuration.
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        let mut v = vec![];
        if ws.join("build.sbt").is_file() {
            v.push(json!({ "name": "sbt run", "type": "scala", "request": "launch", "runner": "sbt" }));
        }
        if ws.join("project.clj").is_file() {
            v.push(json!({ "name": "lein run", "type": "clojure", "request": "launch", "runner": "lein" }));
        }
        v
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["scala", "sc", "groovy", "gvy", "clj", "cljc"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: each runner puts the debug agent where that tool passes JVM
    /// options. Input: a configuration per runner. Expected: the command
    /// (tool path cut to its name) and environment.
    #[test]
    fn each_runner_gets_the_agent_where_it_reads_jvm_options() {
        let cmd = |raw: J| {
            let (c, env) = launch_command(&raw).unwrap();
            // The tool may be found with a full path: keep its name.
            let mut words = c.splitn(2, ' ');
            let tool = words.next().unwrap().trim_matches('"').rsplit('/').next().unwrap().to_string();
            (format!("{tool} {}", words.next().unwrap_or("")), env)
        };
        let (c, env) = cmd(json!({ "type": "scala", "program": "/p/Main.scala", "args": ["a b", "c"], "vmArgs": "-Xmx1g" }));
        assert!(c.starts_with("scala-cli run /p/Main.scala --java-opt ${jdwpAgent} --java-opt -Xmx1g -- \"a b\" c") || c.starts_with("scala run /p/Main.scala --java-opt ${jdwpAgent}"), "{c}");
        assert!(env.is_empty());
        let (c, _) = cmd(json!({ "type": "scala", "runner": "sbt" }));
        assert_eq!(c, "sbt -J${jdwpAgent} \"run\"");
        let (c, env) = cmd(json!({ "type": "groovy", "program": "/p/deploy.groovy", "vmArgs": "-Xmx1g" }));
        assert_eq!(c, "groovy /p/deploy.groovy");
        assert_eq!(env, vec![("JAVA_OPTS".to_string(), "${jdwpAgent} -Xmx1g".to_string())]);
        let (c, _) = cmd(json!({ "type": "clojure", "program": "/p/core.clj", "args": ["x"] }));
        assert!(c.starts_with("clojure -J${jdwpAgent} -M /p/core.clj x") || c.starts_with("clj -J${jdwpAgent}"), "{c}");
        let (c, env) = cmd(json!({ "type": "clojure", "runner": "lein" }));
        assert_eq!((c.as_str(), env[0].0.as_str()), ("lein run", "JVM_OPTS"));
    }

    /// Purpose: the configuration the session gets has a `command` the JDWP
    /// adapter can launch, keeps the person's JAVA_OPTS, and fills the
    /// current file. Input: a Groovy configuration without a program.
    /// Expected: program = current file, JAVA_OPTS = agent + theirs.
    #[test]
    fn completed_configuration_launches_through_jdwp() {
        let cx = VarContext { workspace: Some("/w".into()), file: Some("/w/a.groovy".into()) };
        let a = JvmLangs.complete_args(json!({ "type": "groovy", "env": { "JAVA_OPTS": "-Dx=1" } }), &cx);
        assert_eq!(a["program"], "/w/a.groovy");
        assert!(a["command"].as_str().unwrap().ends_with("/w/a.groovy"), "{a}");
        assert_eq!(a["env"]["JAVA_OPTS"], "${jdwpAgent} -Dx=1");
        assert_eq!(a["cwd"], "/w");
        assert_eq!(a["request"], "launch");
    }

    /// Purpose: problems shown before Debug. Input: unknown runner, missing
    /// script. Expected: red issues on those fields.
    #[test]
    fn checks_before_debug() {
        let cx = VarContext::default();
        let i = JvmLangs.check(&json!({ "type": "clojure", "runner": "boot" }), &cx);
        assert!(i.iter().any(|i| i.key == "runner" && i.error), "{:?}", i.iter().map(|i| &i.message).collect::<Vec<_>>());
        let i = JvmLangs.check(&json!({ "type": "groovy", "program": "/no/such.groovy" }), &cx);
        assert!(i.iter().any(|i| i.key == "program" && i.message.contains("does not exist")));
    }
}
