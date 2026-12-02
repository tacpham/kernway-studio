//! Ruby via the `debug` gem (rdbg, Ruby's own debugger since 3.1; MIT/BSD).
//!
//! * **rdbg is the program**: `rdbg --open --port <p> -- script.rb` starts
//!   Ruby, stops before the first line and speaks DAP on that port
//!   ([`AdapterSpec::SpawnTcp`]); kernway connects and sends `launch`.
//! * **The interpreter** is found like an IDE does: the configuration's
//!   `"ruby"`, `KERNWAY_RUBY`, the project's `.ruby-version` (rbenv / rvm /
//!   chruby folders), Homebrew's Ruby, then `ruby` on PATH. macOS's own
//!   Ruby (2.6) is too old for the gem: kernway says so before Debug.
//! * **rdbg**: the project's (Gemfile / installed gem), else kernway's own
//!   copy, installed on the first debug session with that Ruby's `gem`
//!   (`gem install --install-dir`, pinned version) into kernway's tools —
//!   nothing goes into the project or the Ruby installation.

use super::{DebuggerProvider, kind_in, missing, which};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::{Field, Issue, Kind};
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};

/// Provider for `"type": "rdbg"` (also `ruby`).
pub struct Ruby;

/// kernway's own copy of the debug gem.
pub const DEBUG_GEM_VERSION: &str = "1.11.0";

const HINT: &str = "Install Ruby 2.7 or newer (https://www.ruby-lang.org — Homebrew: brew install ruby; rbenv / rvm work too). kernway installs the debugger (the debug gem) itself";

/// The Ruby for a project, and where it was found.
pub fn interpreter(raw: &J, ws: Option<&Path>) -> Option<(PathBuf, &'static str)> {
    if let Some(p) = raw["ruby"].as_str().filter(|p| !p.is_empty() && !p.contains("${")) {
        return Some((PathBuf::from(p), "the configuration"));
    }
    if let Ok(p) = std::env::var("KERNWAY_RUBY")
        && !p.is_empty()
    {
        return Some((PathBuf::from(p), "KERNWAY_RUBY"));
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    // `.ruby-version`: rbenv, rvm, chruby / ruby-install keep versions in folders named after it.
    if let Some(ws) = ws
        && let Ok(v) = std::fs::read_to_string(ws.join(".ruby-version"))
    {
        let v = v.lines().next().unwrap_or("").trim().trim_start_matches("ruby-").to_string();
        for dir in [home.join(".rbenv/versions"), home.join(".rvm/rubies"), home.join(".rubies"), PathBuf::from("/opt/rubies")] {
            for name in [v.clone(), format!("ruby-{v}")] {
                let p = dir.join(&name).join("bin").join(exe("ruby"));
                if !v.is_empty() && p.is_file() {
                    return Some((p, "the project's .ruby-version"));
                }
            }
        }
    }
    // Homebrew's Ruby is keg-only (not on PATH by default): before macOS's old one.
    for p in ["/opt/homebrew/opt/ruby/bin/ruby", "/usr/local/opt/ruby/bin/ruby"] {
        if Path::new(p).is_file() {
            return Some((PathBuf::from(p), "Homebrew"));
        }
    }
    which(&["ruby"], "").map(|p| (p, "PATH"))
}

fn exe(name: &str) -> String {
    format!("{name}{}", if cfg!(windows) { ".exe" } else { "" })
}

/// (major, minor) of a Ruby.
pub fn version(ruby: &Path) -> Option<(u32, u32)> {
    let o = studio_sys::process::command(ruby).args(["-e", "print RUBY_VERSION"]).output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout).to_string();
    let mut it = t.split('.').filter_map(|x| x.parse().ok());
    Some((it.next()?, it.next()?))
}

/// `<config dir>/tools/rdbg/<version>` (a `gem install --install-dir` folder).
pub fn tools_dir() -> Option<PathBuf> {
    Some(crate::settings::config_dir()?.join("tools").join("rdbg").join(DEBUG_GEM_VERSION))
}

fn own_rdbg() -> Option<PathBuf> {
    Some(tools_dir()?.join("bin").join("rdbg"))
}

/// The rdbg next to the Ruby (its gem installed), if any.
fn installed_rdbg(ruby: &Path) -> Option<PathBuf> {
    let p = ruby.parent()?.join("rdbg");
    p.is_file().then_some(p)
}

/// Install kernway's copy of the debug gem with `ruby`'s gem command (once).
pub fn install(ruby: &Path, log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let dir = tools_dir().ok_or("no config directory")?;
    let rdbg = dir.join("bin").join("rdbg");
    if rdbg.is_file() {
        return Ok(rdbg);
    }
    log(format!("Installing the Ruby debugger (debug gem {DEBUG_GEM_VERSION}) into kernway's tools — once…"));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let gem = ruby.parent().map(|d| d.join("gem")).filter(|g| g.is_file()).unwrap_or_else(|| PathBuf::from("gem"));
    let o = studio_sys::process::command(ruby)
        .arg(&gem)
        .args(["install", "debug", "--no-document", "--version", DEBUG_GEM_VERSION, "--install-dir"])
        .arg(&dir)
        .arg("--bindir")
        .arg(dir.join("bin"))
        .output()
        .map_err(|e| format!("{}: {e}", gem.display()))?;
    if !o.status.success() || !rdbg.is_file() {
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("could not install the debug gem: {}", err.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("gem failed")));
    }
    log(format!("debug gem {DEBUG_GEM_VERSION} installed: {}", dir.display()));
    Ok(rdbg)
}

impl DebuggerProvider for Ruby {
    fn id(&self) -> &'static str {
        "ruby"
    }
    fn display_name(&self) -> &'static str {
        "Ruby (rdbg)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["rdbg", "ruby"])
    }
    /// `ruby rdbg --open --port <p> -- <program> <args>`: the program waits,
    /// stopped, until kernway connects.
    fn adapter(&self, cfg: &DebugConfig) -> Result<AdapterSpec> {
        let raw = &cfg.raw;
        let ws = raw["cwd"].as_str().map(PathBuf::from);
        let (ruby, _) = interpreter(raw, ws.as_deref()).ok_or_else(|| missing("ruby", HINT))?;
        let rdbg = installed_rdbg(&ruby).or_else(own_rdbg).ok_or_else(|| missing("rdbg", HINT))?;
        let mut args = vec![rdbg.display().to_string(), "--open".into(), "--host".into(), "127.0.0.1".into(), "--port".into(), "${port}".into()];
        if raw["stopOnEntry"].as_bool() != Some(true) {
            // Run to the first breakpoint (rdbg stops at the first line by default).
            args.push("--nonstop".into());
        }
        args.push("--".into());
        match raw["command"].as_str().filter(|c| !c.is_empty()) {
            // `rails server`, `rspec spec/x_spec.rb`: a command of the project (bin/ or a gem's).
            Some(c) => args.extend(c.split_whitespace().map(String::from)),
            None => args.push(raw["program"].as_str().unwrap_or("").to_string()),
        }
        args.extend(raw["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)));
        let cwd = raw["cwd"].as_str().map(PathBuf::from);
        Ok(AdapterSpec::SpawnTcp { command: ruby.display().to_string(), args, cwd })
    }
    fn prepare(&self, cfg: &DebugConfig) -> Vec<crate::dap::session::Prep> {
        let ws = cfg.raw["cwd"].as_str().map(PathBuf::from);
        let Some((ruby, _)) = interpreter(&cfg.raw, ws.as_deref()) else { return vec![] };
        if installed_rdbg(&ruby).is_some() || own_rdbg().is_some_and(|r| r.is_file()) {
            return vec![];
        }
        vec![Box::new(move |log: &dyn Fn(String)| install(&ruby, log).map(|_| ()))]
    }
    fn complete_args(&self, mut args: J, cx: &VarContext) -> J {
        if args.get("request").is_none() {
            args["request"] = json!("launch");
        }
        if args.get("cwd").is_none()
            && let Some(ws) = &cx.workspace
        {
            args["cwd"] = json!(ws);
        }
        if args["program"].as_str().is_none_or(|p| p.is_empty())
            && args["command"].as_str().is_none_or(|c| c.is_empty())
            && let Some(f) = &cx.file
        {
            args["program"] = json!(f.display().to_string());
        }
        // kernway's copy of the gem is found through GEM_PATH.
        if let Some(dir) = tools_dir().filter(|d| d.is_dir()) {
            let mut env = args["env"].as_object().cloned().unwrap_or_default();
            env.entry("GEM_PATH").or_insert(json!(dir.display().to_string()));
            args["env"] = J::Object(env);
        }
        args
    }
    fn form(&self, _raw: &J, _cx: &VarContext) -> Vec<Field> {
        vec![
            Field::new("name", "Name", Kind::Text).required(),
            Field::new("program", "Script", Kind::File).hint("the .rb file (or a command below)"),
            Field::new("command", "Command", Kind::Text).hint("bin/rails server · rspec spec/order_spec.rb").help("Run a command of the project instead of a script"),
            Field::new("args", "Arguments", Kind::List).hint("one per line"),
            Field::new("cwd", "Working directory", Kind::Dir).hint("the opened folder"),
            Field::new("ruby", "Ruby", Kind::File).hint("found automatically (.ruby-version, Homebrew, PATH)"),
            Field::new("env", "Environment", Kind::Env).hint("NAME=value, one per line"),
        ]
    }
    fn check(&self, raw: &J, cx: &VarContext) -> Vec<Issue> {
        let mut v = vec![];
        let Some((ruby, from)) = interpreter(raw, cx.workspace.as_deref()) else {
            v.push(Issue::error("ruby", format!("Ruby was not found. {HINT}")));
            return v;
        };
        match version(&ruby) {
            None => v.push(Issue::error("ruby", format!("{} (from {from}) does not run", ruby.display()))),
            Some((maj, min)) if (maj, min) < (2, 7) => v.push(Issue::error("ruby", format!("{} is Ruby {maj}.{min}; the debugger needs Ruby 2.7 or newer — {HINT}", ruby.display()))),
            Some(_) => {}
        }
        if raw["command"].as_str().is_none_or(|c| c.is_empty()) {
            let p = crate::dap::config::substitute(&raw["program"], cx);
            match p.as_str() {
                Some(p) if p.contains("${") => {}
                Some(p) if !p.is_empty() && !Path::new(p).is_file() => v.push(Issue::error("program", format!("{p} does not exist"))),
                None | Some("") => v.push(Issue::error("program", "the script to debug (or a command)")),
                _ => {}
            }
        }
        if v.is_empty() && installed_rdbg(&ruby).is_none() && !own_rdbg().is_some_and(|r| r.is_file()) {
            v.push(Issue::warning("", format!("the debugger (debug gem {DEBUG_GEM_VERSION}) will be installed into kernway's tools on the first debug session, with {}", ruby.display())));
        }
        v
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![
            json!({ "name": "Ruby: Current File", "type": "rdbg", "request": "launch", "program": "${file}" }),
            json!({ "name": "Ruby: Rails server", "type": "rdbg", "request": "launch", "command": "bin/rails server" }),
            json!({ "name": "Ruby: RSpec", "type": "rdbg", "request": "launch", "command": "bundle exec rspec" }),
        ]
    }
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        let mut v = vec![];
        if ws.join("bin/rails").is_file() {
            v.push(json!({ "name": "Rails server", "type": "rdbg", "request": "launch", "command": "bin/rails server" }));
        }
        if ws.join(".rspec").is_file() || ws.join("spec").is_dir() {
            v.push(json!({ "name": "RSpec", "type": "rdbg", "request": "launch", "command": "bundle exec rspec" }));
        }
        v
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["rb"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Purpose: rdbg starts the program itself, on the port kernway connects
    /// to. Input: a script with arguments; a command. Expected: `ruby rdbg
    /// --open --port ${port} --nonstop -- <program> <args>`.
    #[test]
    fn rdbg_runs_the_program_on_kernways_port() {
        let cfg = DebugConfig::new(json!({ "type": "rdbg", "program": "/w/shop.rb", "args": ["a"], "ruby": "/r/bin/ruby" }), crate::dap::config::Origin::Builtin);
        match Ruby.adapter(&cfg) {
            Ok(AdapterSpec::SpawnTcp { command, args, .. }) => {
                assert_eq!(command, "/r/bin/ruby");
                let a = args.join(" ");
                assert!(a.ends_with("--open --host 127.0.0.1 --port ${port} --nonstop -- /w/shop.rb a"), "{a}");
            }
            other => {
                // No rdbg anywhere on this computer and none in kernway's tools.
                assert!(own_rdbg().is_none_or(|r| !r.is_file()), "{other:?}");
            }
        }
    }

    /// Purpose: before Debug, a Ruby too old for the gem is refused. Input:
    /// a "ruby" that does not run; a missing script. Expected: red issues.
    #[test]
    fn checks_before_debug() {
        let cx = VarContext::default();
        let i = Ruby.check(&json!({ "type": "rdbg", "ruby": "/no/ruby", "program": "/no/x.rb" }), &cx);
        assert!(i.iter().any(|i| i.error && i.message.contains("does not run")), "{:?}", i.iter().map(|i| &i.message).collect::<Vec<_>>());
    }
}
