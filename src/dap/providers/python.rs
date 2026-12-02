//! Python via debugpy (Microsoft, MIT).
//!
//! * **The interpreter** is found like an IDE does, first match wins:
//!   the configuration's `"python"`, `KERNWAY_PYTHON`, the active
//!   `VIRTUAL_ENV`, the project's own `.venv` / `venv` / `env`, its pyenv
//!   version (`.python-version`), the active conda environment, then
//!   `python3` / `python` on PATH (and the usual install places).
//! * **debugpy**: the one installed in that interpreter, else kernway's own
//!   copy in its tools folder, installed on the first debug session with
//!   that interpreter's pip (`pip install --target`, pinned version).
//!   kernway runs it as `python <copy>/debugpy/adapter`, so nothing is
//!   installed into the project's environment.
//! * **Before Debug** ([`check`](DebuggerProvider::check)): no interpreter,
//!   Python older than 3.8, or a missing program are errors.
//! * **Configurations** for the project ([`detect`](DebuggerProvider::detect)):
//!   Django (`manage.py`), FastAPI (uvicorn), Flask, pytest, `main.py`.

use super::{DebuggerProvider, kind_in, missing, which};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::form::Issue;
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};
use std::path::{Path, PathBuf};

/// Provider for `"type": "debugpy"` (also `python`).
pub struct Python;

/// kernway's own debugpy (when the interpreter has none).
pub const DEBUGPY_VERSION: &str = "1.8.14";

const HINT: &str = "Install Python 3.8 or newer (https://python.org), or create a virtual environment in the project (python3 -m venv .venv) — kernway installs the debugger (debugpy) itself";

fn exe(dir: &Path) -> PathBuf {
    if cfg!(windows) { dir.join("Scripts").join("python.exe") } else { dir.join("bin").join("python") }
}

/// The interpreter for a project, and where it was found.
pub fn interpreter(raw: &J, ws: Option<&Path>) -> Option<(PathBuf, &'static str)> {
    if let Some(p) = raw["python"].as_str().filter(|p| !p.is_empty() && !p.contains("${")) {
        return Some((PathBuf::from(p), "the configuration"));
    }
    if let Ok(p) = std::env::var("KERNWAY_PYTHON")
        && !p.is_empty()
    {
        return Some((PathBuf::from(p), "KERNWAY_PYTHON"));
    }
    if let Ok(v) = std::env::var("VIRTUAL_ENV")
        && exe(Path::new(&v)).is_file()
    {
        return Some((exe(Path::new(&v)), "VIRTUAL_ENV"));
    }
    if let Some(ws) = ws {
        for d in [".venv", "venv", "env", ".env"] {
            let p = exe(&ws.join(d));
            if p.is_file() {
                return Some((p, "the project's virtual environment"));
            }
        }
        // pyenv: `.python-version` names a version installed under ~/.pyenv.
        if let Ok(v) = std::fs::read_to_string(ws.join(".python-version"))
            && let Some(root) = std::env::var_os("PYENV_ROOT").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".pyenv")))
        {
            let v = v.lines().next().unwrap_or("").trim().to_string();
            let p = exe(&root.join("versions").join(&v));
            if !v.is_empty() && p.is_file() {
                return Some((p, "pyenv (.python-version)"));
            }
        }
    }
    if let Ok(c) = std::env::var("CONDA_PREFIX") {
        let p = if cfg!(windows) { PathBuf::from(&c).join("python.exe") } else { PathBuf::from(&c).join("bin").join("python") };
        if p.is_file() {
            return Some((p, "the conda environment"));
        }
    }
    if let Some(p) = which(&["python3", "python"], "") {
        return Some((p, "PATH"));
    }
    // A GUI app starts with a short PATH: the usual places.
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut dirs = vec![PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin"), home.join(".local/bin"), home.join(".pyenv/shims")];
    if let Ok(rd) = std::fs::read_dir("/Library/Frameworks/Python.framework/Versions") {
        let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path().join("bin")).collect();
        v.sort();
        dirs.extend(v.into_iter().rev());
    }
    dirs.into_iter().map(|d| d.join("python3")).find(|p| p.is_file()).map(|p| (p, "a usual install location"))
}

/// (major, minor) of an interpreter.
pub fn version(py: &Path) -> Option<(u32, u32)> {
    let o = studio_sys::process::command(py).args(["-c", "import sys; print(sys.version_info[0], sys.version_info[1])"]).output().ok()?;
    let t = String::from_utf8_lossy(&o.stdout);
    let mut it = t.split_whitespace().filter_map(|x| x.parse().ok());
    Some((it.next()?, it.next()?))
}

/// Answers about interpreters, kept a little (the toolbar asks every frame).
fn cached(key: String, f: impl FnOnce() -> J) -> J {
    use std::collections::HashMap;
    use std::sync::Mutex;
    type Answers = HashMap<String, (std::time::Instant, J)>;
    static C: Mutex<Option<Answers>> = Mutex::new(None);
    if let Some((t, v)) = C.lock().unwrap().as_ref().and_then(|m| m.get(&key))
        && t.elapsed() < std::time::Duration::from_secs(30)
    {
        return v.clone();
    }
    let v = f();
    C.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, (std::time::Instant::now(), v.clone()));
    v
}

fn has_debugpy(py: &Path) -> bool {
    cached(format!("debugpy {}", py.display()), || J::Bool(studio_sys::process::command(py).args(["-c", "import debugpy"]).output().is_ok_and(|o| o.status.success()))) == J::Bool(true)
}

fn version_cached(py: &Path) -> Option<(u32, u32)> {
    let v = cached(format!("version {}", py.display()), || version(py).map(|(a, b)| json!([a, b])).unwrap_or(J::Null));
    Some((v[0].as_u64()? as u32, v[1].as_u64()? as u32))
}

/// `<config dir>/tools/debugpy/<version>` (a `pip install --target` folder).
pub fn tools_dir() -> Option<PathBuf> {
    Some(crate::settings::config_dir()?.join("tools").join("debugpy").join(DEBUGPY_VERSION))
}

/// kernway's debugpy adapter (`<copy>/debugpy/adapter`).
fn own_adapter() -> Option<PathBuf> {
    Some(tools_dir()?.join("debugpy").join("adapter"))
}

/// Install kernway's copy of debugpy with `py`'s pip (once).
pub fn install(py: &Path, log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let dir = tools_dir().ok_or("no config directory")?;
    let adapter = dir.join("debugpy").join("adapter");
    if adapter.is_dir() {
        return Ok(adapter);
    }
    log(format!("Installing the Python debugger (debugpy {DEBUGPY_VERSION}) into kernway's tools — once…"));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let o = studio_sys::process::command(py)
        .args(["-m", "pip", "install", "--disable-pip-version-check", "--no-input", "--quiet", "--upgrade", "--target"])
        .arg(&dir)
        .arg(format!("debugpy=={DEBUGPY_VERSION}"))
        .output()
        .map_err(|e| format!("{}: {e}", py.display()))?;
    if !o.status.success() || !adapter.is_dir() {
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        let _ = std::fs::remove_dir_all(&dir);
        if err.contains("No module named pip") {
            return Err(format!("{} has no pip: run `{} -m ensurepip` (or install debugpy into it), then debug again", py.display(), py.display()));
        }
        return Err(format!("could not install debugpy: {}", err.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("pip failed")));
    }
    log(format!("debugpy {DEBUGPY_VERSION} installed: {}", dir.display()));
    Ok(adapter)
}

impl DebuggerProvider for Python {
    fn id(&self) -> &'static str {
        "python"
    }
    fn display_name(&self) -> &'static str {
        "Python (debugpy)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["python", "debugpy"])
    }
    fn adapter(&self, cfg: &DebugConfig) -> Result<AdapterSpec> {
        let ws = cfg.raw["cwd"].as_str().map(PathBuf::from);
        let (py, _) = interpreter(&cfg.raw, ws.as_deref()).ok_or_else(|| missing("python", HINT))?;
        let cmd = py.display().to_string();
        if has_debugpy(&py) {
            return Ok(AdapterSpec::Stdio { command: cmd, args: vec!["-m".into(), "debugpy.adapter".into()], cwd: None });
        }
        // kernway's copy (installed by `prepare` before the adapter starts).
        let a = own_adapter().ok_or_else(|| missing("debugpy", HINT))?;
        Ok(AdapterSpec::Stdio { command: cmd, args: vec![a.display().to_string()], cwd: None })
    }
    fn prepare(&self, cfg: &DebugConfig) -> Vec<crate::dap::session::Prep> {
        let ws = cfg.raw["cwd"].as_str().map(PathBuf::from);
        let Some((py, _)) = interpreter(&cfg.raw, ws.as_deref()) else { return vec![] };
        if has_debugpy(&py) || own_adapter().is_some_and(|a| a.is_dir()) {
            return vec![];
        }
        vec![Box::new(move |log: &dyn Fn(String)| install(&py, log).map(|_| ()))]
    }
    fn complete_args(&self, mut args: J, cx: &VarContext) -> J {
        // Functions held in variables (`square = lambda x: …`) among the other
        // variables, as PyCharm shows them — debugpy's default puts them in a
        // "function variables" group.
        if args.get("variablePresentation").is_none() {
            args["variablePresentation"] = json!({ "function": "inline" });
        }
        if args["request"] == "launch" {
            // Program output through DAP `output` events into kernway's console.
            if args.get("console").is_none() {
                args["console"] = json!("internalConsole");
            }
            if args.get("cwd").is_none()
                && let Some(ws) = &cx.workspace
            {
                args["cwd"] = json!(ws);
            }
            // The program runs under the interpreter that was found.
            if args["python"].as_str().is_none_or(|p| p.is_empty())
                && let Some((py, _)) = interpreter(&args, cx.workspace.as_deref())
            {
                args["python"] = json!(py.display().to_string());
            }
        }
        args
    }
    fn check(&self, raw: &J, cx: &VarContext) -> Vec<Issue> {
        let mut v = vec![];
        let Some((py, from)) = interpreter(raw, cx.workspace.as_deref()) else {
            v.push(Issue::error("python", "Python was not found — install Python 3.8+ (https://python.org) or create a virtual environment in the project (python3 -m venv .venv)"));
            return v;
        };
        match version_cached(&py) {
            None => v.push(Issue::error("python", format!("{} (from {from}) does not run", py.display()))),
            Some((maj, min)) if (maj, min) < (3, 8) => v.push(Issue::error("python", format!("{} is Python {maj}.{min}; the debugger needs Python 3.8 or newer", py.display()))),
            Some(_) => {}
        }
        if raw["request"] == "launch" && raw["module"].as_str().is_none_or(|m| m.is_empty()) {
            let program = crate::dap::config::substitute(&raw["program"], cx);
            match program.as_str() {
                Some(p) if p.contains("${") => {}
                Some(p) if !p.is_empty() && !Path::new(p).is_file() => v.push(Issue::error("program", format!("{p} does not exist"))),
                None | Some("") => v.push(Issue::error("program", "the script to run (or \"module\")")),
                _ => {}
            }
        }
        if v.is_empty() && !has_debugpy(&py) && !own_adapter().is_some_and(|a| a.is_dir()) {
            v.push(Issue::warning("", format!("the debugger (debugpy {DEBUGPY_VERSION}) will be installed into kernway's tools on the first debug session, with {}", py.display())));
        }
        v
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![
            json!({ "name": "Python: Current File", "type": "debugpy", "request": "launch", "program": "${file}", "justMyCode": true }),
            json!({ "name": "Python: Module", "type": "debugpy", "request": "launch", "module": "app", "justMyCode": true }),
            json!({ "name": "Python: Attach (5678)", "type": "debugpy", "request": "attach", "connect": { "host": "localhost", "port": 5678 } }),
        ]
    }
    /// The project's entry points: Django, FastAPI, Flask, pytest, a main script.
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        let markers = ["pyproject.toml", "requirements.txt", "setup.py", "setup.cfg", "Pipfile", "manage.py", "main.py", "app.py"];
        if !markers.iter().any(|m| ws.join(m).is_file()) {
            return vec![];
        }
        let read = |f: &str| std::fs::read_to_string(ws.join(f)).unwrap_or_default();
        let deps = format!("{}\n{}\n{}", read("requirements.txt"), read("pyproject.toml"), read("Pipfile")).to_ascii_lowercase();
        let mut v = vec![];
        if ws.join("manage.py").is_file() {
            v.push(json!({ "name": "Django", "type": "debugpy", "request": "launch", "program": "${workspaceFolder}/manage.py", "args": ["runserver", "--noreload"], "django": true, "justMyCode": true }));
        }
        for f in ["main.py", "app.py", "src/main.py", "app/main.py", "server.py"] {
            let text = read(f);
            if text.is_empty() {
                continue;
            }
            let module = f.trim_end_matches(".py").replace('/', ".");
            if text.contains("FastAPI(") {
                v.push(json!({ "name": format!("FastAPI ({f})"), "type": "debugpy", "request": "launch", "module": "uvicorn", "args": [format!("{module}:app")], "justMyCode": true }));
            } else if text.contains("Flask(") {
                v.push(json!({ "name": format!("Flask ({f})"), "type": "debugpy", "request": "launch", "module": "flask", "args": ["run", "--no-debugger", "--no-reload"], "env": { "FLASK_APP": f }, "jinja": true, "justMyCode": true }));
            } else if text.contains("__main__") || f == "main.py" {
                v.push(json!({ "name": format!("Python: {f}"), "type": "debugpy", "request": "launch", "program": format!("${{workspaceFolder}}/{f}"), "justMyCode": true }));
            }
        }
        if deps.contains("pytest") || ws.join("pytest.ini").is_file() || ws.join("conftest.py").is_file() {
            v.push(json!({ "name": "pytest", "type": "debugpy", "request": "launch", "module": "pytest", "args": ["-q"], "justMyCode": false }));
        }
        v
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["py"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kw-py-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (p, t) in files {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        d
    }

    #[test]
    fn the_projects_virtual_environment_wins() {
        let d = project("venv", &[("main.py", "print(1)\n")]);
        let venv_py = exe(&d.join(".venv"));
        std::fs::create_dir_all(venv_py.parent().unwrap()).unwrap();
        std::fs::write(&venv_py, "").unwrap();
        if std::env::var("VIRTUAL_ENV").is_err() && std::env::var("KERNWAY_PYTHON").is_err() {
            assert_eq!(interpreter(&J::Null, Some(&d)).unwrap(), (venv_py, "the project's virtual environment"));
        }
        assert_eq!(interpreter(&json!({ "python": "/x/python" }), Some(&d)).unwrap(), (PathBuf::from("/x/python"), "the configuration"));
    }

    #[test]
    fn configurations_for_the_project() {
        let d = project("detect", &[("manage.py", ""), ("main.py", "from fastapi import FastAPI\napp = FastAPI()\n"), ("requirements.txt", "fastapi\npytest==8\n")]);
        let names: Vec<String> = Python.detect(&VarContext { workspace: Some(d.clone()), file: None }).iter().map(|c| c["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["Django", "FastAPI (main.py)", "pytest"]);
        let none = project("none", &[("README.md", "")]);
        assert!(Python.detect(&VarContext { workspace: Some(none), file: None }).is_empty());
    }

    #[test]
    fn checks_before_debug() {
        let d = project("check", &[("main.py", "")]);
        let cx = VarContext { workspace: Some(d.clone()), file: None };
        let bad = Python.check(&json!({ "type": "debugpy", "request": "launch", "program": "${workspaceFolder}/nope.py", "python": "/no/such/python" }), &cx);
        let msgs: Vec<&str> = bad.iter().map(|i| i.message.as_str()).collect();
        assert!(bad.iter().any(|i| i.error && i.message.contains("does not run")), "{msgs:?}");
        assert!(bad.iter().any(|i| i.error && i.message.contains("nope.py does not exist")), "{msgs:?}");
        // This machine's Python (if any) is fine.
        if let Some((py, _)) = interpreter(&J::Null, None)
            && version(&py).is_some_and(|v| v >= (3, 8))
        {
            let ok = Python.check(&json!({ "type": "debugpy", "request": "launch", "program": "${workspaceFolder}/main.py" }), &cx);
            assert!(ok.iter().all(|i| !i.error), "{:?}", ok.iter().map(|i| &i.message).collect::<Vec<_>>());
        }
    }
}
