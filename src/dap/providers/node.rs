//! Node.js and TypeScript via vscode-js-debug (Microsoft, MIT): the debugger
//! VS Code itself uses, run as a standalone DAP server on Node.js.
//!
//! * The adapter is `node dapDebugServer.js <port>` over TCP
//!   ([`AdapterSpec::SpawnTcp`]); kernway downloads js-debug into its tools
//!   store on the first debug session (pinned, SHA-256 verified).
//! * js-debug runs every Node process in its own *child* session, asked for
//!   with the `startDebugging` reverse request; kernway connects again to the
//!   same server for each (see [`crate::dap::session`]), and the child shows
//!   as a session tab ("Node: app.ts › app.ts [1234]") where breakpoints stop.
//! * TypeScript: source maps (tsc, ts-node, tsx, Jest, Vitest) map back to the
//!   `.ts` files, and Node 22.18+ runs `.ts` files itself.

use super::{DebuggerProvider, kind_in, missing, which};
use crate::dap::config::{DebugConfig, VarContext};
use crate::dap::transport::AdapterSpec;
use anyhow::Result;
use serde_json::{Value as J, json};
use std::path::PathBuf;

/// Provider for `"type": "node"` / `"pwa-node"` (also `javascript`, `typescript`).
pub struct Node;

const HINT: &str = "Install Node.js (https://nodejs.org) — kernway downloads the JavaScript debugger (vscode-js-debug) itself on the first debug session";

/// `<config dir>/tools/js-debug/<version>` (the archive unpacks a `js-debug/` folder).
fn tools_dir() -> Option<PathBuf> {
    let v = crate::tools::version("js-debug")?;
    Some(crate::settings::config_dir()?.join("tools").join("js-debug").join(v))
}

/// js-debug's DAP server script in kernway's copy.
pub fn server_script() -> Option<PathBuf> {
    let entry = crate::tools::tool("js-debug")?["entry"].as_str()?;
    Some(tools_dir()?.join(entry))
}

pub fn node_exe() -> Option<PathBuf> {
    which(&["node"], "KERNWAY_NODE")
}

/// Download and unpack js-debug (once).
pub fn install(log: &dyn Fn(String)) -> Result<PathBuf, String> {
    let script = server_script().ok_or("js-debug missing from the tools manifest")?;
    if script.is_file() {
        return Ok(script);
    }
    let dir = tools_dir().ok_or("no config directory")?;
    let cache = dir.parent().ok_or("bad tools path")?.join("downloads");
    log("Downloading the JavaScript debugger (vscode-js-debug) — once…".into());
    let f = crate::tools::fetch("js-debug", "any", &cache, log)?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ok = studio_sys::process::command("tar").arg("-xzf").arg(&f).arg("-C").arg(&dir).status().is_ok_and(|s| s.success());
    let _ = std::fs::remove_dir_all(&cache);
    if !ok || !script.is_file() {
        return Err(format!("could not unpack js-debug into {}", dir.display()));
    }
    log(format!("js-debug {} installed: {}", crate::tools::version("js-debug").unwrap_or(""), dir.display()));
    Ok(script)
}

/// npm scripts worth a configuration, in this order.
const SCRIPTS: &[&str] = &["start", "dev", "serve", "test"];

impl DebuggerProvider for Node {
    fn id(&self) -> &'static str {
        "node"
    }
    fn display_name(&self) -> &'static str {
        "Node.js / TypeScript (js-debug)"
    }
    fn handles(&self, cfg: &DebugConfig) -> bool {
        kind_in(cfg, &["node", "pwa-node", "javascript", "typescript", "js-debug"])
    }
    fn adapter(&self, _cfg: &DebugConfig) -> Result<AdapterSpec> {
        let node = node_exe().ok_or_else(|| missing("node", HINT))?;
        // Not installed yet: kernway's copy, which `prepare` downloads first.
        let script = server_script().ok_or_else(|| missing("js-debug", HINT))?;
        Ok(AdapterSpec::SpawnTcp { command: node.display().to_string(), args: vec![script.display().to_string(), "${port}".into(), "127.0.0.1".into()], cwd: None })
    }
    fn prepare(&self, cfg: &DebugConfig) -> Vec<crate::dap::session::Prep> {
        let mut v: Vec<crate::dap::session::Prep> = vec![];
        if !server_script().is_some_and(|p| p.is_file()) {
            v.push(Box::new(|log: &dyn Fn(String)| install(log).map(|_| ())));
        }
        // A `.ts` program compiled first (see complete_args).
        if let (Some(src), Some(root), Some(out)) = (cfg.raw["kernway.tsSource"].as_str(), cfg.raw["kernway.tsRoot"].as_str(), cfg.raw["kernway.tsOut"].as_str()) {
            let (src, root, out) = (PathBuf::from(src), PathBuf::from(root), PathBuf::from(out));
            v.push(Box::new(move |log: &dyn Fn(String)| compile_ts(&src, &root, &out, log)));
        }
        v
    }
    fn complete_args(&self, mut args: J, cx: &VarContext) -> J {
        // js-debug's own name for Node targets.
        args["type"] = json!("pwa-node");
        if args["request"] == "launch" {
            if args.get("cwd").is_none()
                && let Some(ws) = &cx.workspace
            {
                args["cwd"] = json!(ws);
            }
            // Program output through DAP `output` events into kernway's console.
            if args.get("console").is_none() {
                args["console"] = json!("internalConsole");
            }
            if args.get("outputCapture").is_none() {
                args["outputCapture"] = json!("std");
            }
        }
        // A `.ts` program run by node itself: Node strips the types (lines
        // unchanged, breakpoints exact). TypeScript of its own that Node cannot
        // strip (`constructor(public id…)`, `enum`, `namespace`) is compiled
        // with the TypeScript in kernway's tools store into .kernway/ts-out
        // (source maps) and that is run.
        if args["request"] == "launch"
            && args.get("runtimeExecutable").is_none()
            && let Some(src) = args["program"].as_str().map(PathBuf::from).filter(|p| p.extension().is_some_and(|e| e == "ts" || e == "mts" || e == "cts"))
            && ts_compiler().is_some()
            && !node_strips(&src)
        {
            let root = cx.workspace.clone().filter(|w| src.starts_with(w)).or_else(|| src.parent().map(PathBuf::from)).unwrap_or_default();
            let out = root.join(".kernway").join("ts-out");
            let rel = src.strip_prefix(&root).map(PathBuf::from).unwrap_or_else(|_| src.file_name().map(PathBuf::from).unwrap_or_default());
            let js = out.join(rel).with_extension(match src.extension().and_then(|e| e.to_str()) {
                Some("mts") => "mjs",
                Some("cts") => "cjs",
                _ => "js",
            });
            args["kernway.tsSource"] = json!(src);
            args["kernway.tsRoot"] = json!(root);
            args["kernway.tsOut"] = json!(out);
            args["program"] = json!(js);
            if args.get("outFiles").is_none() {
                args["outFiles"] = json!([format!("{}/**/*.js", out.display())]);
            }
            // Wait for each compiled script's map before it runs, so the .ts
            // breakpoints are in place (js-debug's prediction from outFiles alone
            // missed them: the program ran past).
            if args.get("pauseForSourceMap").is_none() {
                args["pauseForSourceMap"] = json!(true);
            }
            // …which Node 26 does not honour: the script ran before its map was
            // read, past the breakpoints. So it starts paused on its first line
            // — by then the map is read and the .ts breakpoints are on the .js
            // lines — and kernway continues at once (the session never shows
            // that stop) unless the configuration asked to stop on entry.
            if args["stopOnEntry"] != true {
                args["stopOnEntry"] = json!(true);
                args["kernway.continueEntry"] = json!(true);
            }
            // The compiled files' maps count: named outright, as `**` skips
            // folders starting with a dot (`.kernway`).
            args["resolveSourceMapLocations"] = json!([format!("{}/**", out.display()), format!("{}/**", root.display()), "!**/node_modules/**"]);
        }
        if args.get("sourceMaps").is_none() {
            args["sourceMaps"] = json!(true);
        }
        // Source maps of the project only (VS Code's default): no noise about
        // the maps npm or other installed tools do not ship.
        if args.get("resolveSourceMapLocations").is_none()
            && let Some(ws) = &cx.workspace
        {
            args["resolveSourceMapLocations"] = json!([format!("{}/**", ws.display()), "!**/node_modules/**"]);
        }
        if args.get("skipFiles").is_none() {
            args["skipFiles"] = json!(["<node_internals>/**"]);
        }
        args
    }
    fn templates(&self, _cx: &VarContext) -> Vec<J> {
        vec![
            json!({ "name": "Node: Current File", "type": "node", "request": "launch", "program": "${file}" }),
            json!({ "name": "Node: npm start", "type": "node", "request": "launch", "runtimeExecutable": "npm", "runtimeArgs": ["run-script", "start"] }),
            json!({ "name": "Node: Attach (9229)", "type": "node", "request": "attach", "port": 9229 }),
        ]
    }
    /// One configuration per npm script that runs the app or its tests.
    fn detect(&self, cx: &VarContext) -> Vec<J> {
        let Some(ws) = &cx.workspace else { return vec![] };
        let Some(pkg) = std::fs::read_to_string(ws.join("package.json")).ok().and_then(|t| serde_json::from_str::<J>(&t).ok()) else { return vec![] };
        SCRIPTS
            .iter()
            .filter(|s| pkg["scripts"][**s].as_str().is_some_and(|c| !c.contains("no test specified")))
            .map(|s| json!({ "name": format!("npm {s}"), "type": "node", "request": "launch", "runtimeExecutable": "npm", "runtimeArgs": ["run-script", s] }))
            .collect()
    }
    fn extensions(&self) -> &'static [&'static str] {
        &["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"]
    }
    fn install_hint(&self) -> &'static str {
        HINT
    }
}

/// `tsc.js` of the TypeScript in kernway's tools store (installed with the
/// TypeScript language server).
fn ts_compiler() -> Option<PathBuf> {
    let v = crate::tools::version("typescript")?;
    Some(crate::settings::config_dir()?.join("tools").join("typescript").join(v).join("package").join("lib").join("tsc.js")).filter(|p| p.is_file())
}

/// Compile `src` (and what it imports) to `out`, with source maps; type
/// errors do not stop it (the program runs as Node would run it).
fn compile_ts(src: &std::path::Path, root: &std::path::Path, out: &std::path::Path, log: &dyn Fn(String)) -> Result<(), String> {
    let tsc = ts_compiler().ok_or("TypeScript is not in kernway's tools")?;
    let node = which(&["node"], "").ok_or("node was not found")?;
    log(format!("[typescript] compiling {} (TypeScript in kernway's tools)", src.display()));
    let o = studio_sys::process::command(node)
        .arg(tsc)
        .arg(src)
        .args(["--outDir"])
        .arg(out)
        .args(["--rootDir"])
        .arg(root)
        .args(["--inlineSourceMap", "--inlineSources", "--target", "es2022", "--module", "nodenext", "--moduleResolution", "nodenext", "--esModuleInterop", "--skipLibCheck", "--noCheck", "--pretty", "false"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("tsc: {e}"))?;
    let js_written = out.is_dir();
    if !o.status.success() && !js_written {
        return Err(format!("tsc: {}", String::from_utf8_lossy(&o.stdout).lines().take(5).collect::<Vec<_>>().join(" ")));
    }
    Ok(())
}

/// Node can run `src` by stripping its types (no `enum`, parameter
/// properties, `namespace`…): `module.stripTypeScriptTypes` accepts it.
fn node_strips(src: &std::path::Path) -> bool {
    let Some(node) = which(&["node"], "") else { return true };
    studio_sys::process::command(node)
        .args(["-e", "require('node:module').stripTypeScriptTypes(require('fs').readFileSync(process.argv[1], 'utf8'))"])
        .arg(src)
        .output()
        .is_ok_and(|o| o.status.success())
}
