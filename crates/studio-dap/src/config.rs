//! Debug configurations (VS Code `launch.json` compatible) and variable
//! substitution. Language-specific behaviour lives in `providers`.
//!
//! ## Why reuse `launch.json`?
//! Many projects already ship a `.vscode/launch.json`, and its format is
//! effectively the de-facto standard for describing a DAP session: `type`
//! picks the debugger, `request` is `launch` or `attach`, and every other key
//! is passed verbatim to the adapter as the request `arguments`. kernway
//! therefore keeps each configuration as the raw JSON object ([`DebugConfig`])
//! instead of a typed struct, so adapter-specific keys it has never heard of
//! still work.
//!
//! ## Data flow
//! 1. [`load`] reads `.kernway/launch.json` (kernway's own, editable in the UI)
//!    and `.vscode/launch.json` (read-only here). Both may be JSONC — comments
//!    and trailing commas are removed by [`strip_jsonc`].
//! 2. When a session starts, [`substitute`] expands `${workspaceFolder}`,
//!    `${file}`, `${env:NAME}` … (the VS Code variable set) in every string.
//! 3. The provider may fill in defaults (`complete_args`), then
//!    [`adapter_arguments`] removes client-only keys such as `preLaunchTask`
//!    or `kernway.adapter` before the JSON is sent as `launch`/`attach` arguments.

use serde_json::{Map, Value as J, json};
use std::path::{Path, PathBuf};

// ---- Configuration model ----

/// Where a configuration came from (decides whether the UI may edit it).
#[derive(Clone, Debug, PartialEq)]
pub enum Origin {
    Builtin,
    /// `.vscode/launch.json`
    VsCode(PathBuf),
    /// `.kernway/launch.json` (kernway's own, editable from the UI)
    Kernway(PathBuf),
}

/// One debug configuration, kept as the raw `launch.json` object.
#[derive(Clone, Debug)]
pub struct DebugConfig {
    /// The whole configuration object (`name`, `type`, `request`, adapter args…).
    pub raw: J,
    pub origin: Origin,
}

impl DebugConfig {
    pub fn new(raw: J, origin: Origin) -> Self {
        Self { raw, origin }
    }
    /// The `name` shown in the configuration selector.
    pub fn name(&self) -> &str {
        self.raw["name"].as_str().unwrap_or("Unnamed")
    }
    /// The `type` (e.g. `java`, `coreclr`, `debugpy`) used to pick a provider.
    /// A .NET configuration (netcoredbg): its values need kernway's previews.
    pub fn kind_is_net(&self) -> bool {
        matches!(self.kind(), "coreclr" | "clr" | "dotnet" | "csharp" | "netcoredbg")
    }

    /// An LLDB configuration (Rust, C, C++, Swift, Zig, Nim, Objective-C):
    /// lists show only their size (`size=3`, `int[3] @ 0x…`), so kernway
    /// reads their first elements.
    pub fn kind_is_lldb(&self) -> bool {
        matches!(self.kind(), "lldb" | "lldb-dap" | "codelldb" | "rust" | "cpp" | "c" | "swift" | "zig" | "nim" | "objc" | "objective-c")
    }

    /// A Nim configuration: its C names (`count_1`, `items_p0`) read as Nim's.
    pub fn kind_is_nim(&self) -> bool {
        self.kind() == "nim"
    }

    /// An Objective-C configuration: objects read through their `description`,
    /// a nil pointer says `nil`.
    pub fn kind_is_objc(&self) -> bool {
        matches!(self.kind(), "objc" | "objective-c")
    }

    pub fn kind(&self) -> &str {
        self.raw["type"].as_str().unwrap_or("")
    }
    /// `launch` (default) or `attach`.
    pub fn request(&self) -> &str {
        self.raw["request"].as_str().unwrap_or("launch")
    }
}

/// Keys that configure kernway itself and must not be sent to the adapter.
pub const CLIENT_ONLY_KEYS: &[&str] =
    &["preLaunchTask", "postDebugTask", "presentation", "internalConsoleOptions", "kernway.adapter", "buildCommand"];

// ---- Loading and saving ----

/// Strip `//` and `/* */` comments and trailing commas (JSONC → JSON).
/// String literals are copied untouched, so `"http://x"` survives.
pub fn strip_jsonc(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        let c = b[i];
        if in_str {
            // Whole characters: names may be "Đặt hàng — Oracle".
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            if c == b'\\' && i < b.len() {
                let next = s[i..].chars().next().unwrap();
                out.push(next);
                i += next.len_utf8();
                continue;
            }
            if c == b'"' {
                in_str = false;
            }
            continue;
        }
        match c {
            b'"' => {
                in_str = true;
                out.push('"');
                i += 1;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i += 2;
            }
            b',' => {
                // Drop if the next non-space char closes an object/array.
                let mut j = i + 1;
                while j < b.len() && (b[j] as char).is_whitespace() {
                    j += 1;
                }
                if !matches!(b.get(j), Some(b'}') | Some(b']')) {
                    out.push(',');
                }
                i += 1;
            }
            _ => {
                // Keep multi-byte UTF-8 intact.
                let ch = s[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

/// Load configurations from `.kernway/launch.json` and `.vscode/launch.json`
/// (in that order). Returns the configurations plus parse errors per file.
pub fn load(workspace: &Path) -> (Vec<DebugConfig>, Vec<String>) {
    let mut out = vec![];
    let mut errors = vec![];
    for (rel, kernway) in [(".kernway/launch.json", true), (".vscode/launch.json", false)] {
        let p = workspace.join(rel);
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        match serde_json::from_str::<J>(&strip_jsonc(&text)) {
            Ok(v) => {
                for c in v["configurations"].as_array().cloned().unwrap_or_default() {
                    if c.is_object() {
                        let origin = if kernway { Origin::Kernway(p.clone()) } else { Origin::VsCode(p.clone()) };
                        out.push(DebugConfig::new(c, origin));
                    }
                }
            }
            Err(e) => errors.push(format!("{}: {e}", p.display())),
        }
    }
    (out, errors)
}

/// What `.kernway/launch.json` holds: the kernway-owned configurations (the
/// app writes it, with the rest of the project's `.kernway/` files).
pub fn kernway_json(configs: &[DebugConfig]) -> J {
    let list: Vec<J> = configs.iter().filter(|c| matches!(c.origin, Origin::Kernway(_))).map(|c| c.raw.clone()).collect();
    json!({ "version": "0.2.0", "configurations": list })
}

/// Values for `${…}` variables.
#[derive(Default, Clone)]
pub struct VarContext {
    pub workspace: Option<PathBuf>,
    pub file: Option<PathBuf>,
}

/// Expand the supported VS Code variables in one string. Unknown `${…}`
/// variables are left as they are (providers may handle their own, e.g. Java's
/// `${jdwpAgent}`).
fn substitute_str(s: &str, cx: &VarContext) -> String {
    if !s.contains("${") {
        return s.to_string();
    }
    let ws = cx.workspace.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
    let mut r = s
        .replace("${workspaceFolder}", &ws)
        .replace("${workspaceRoot}", &ws)
        .replace(
            "${workspaceFolderBasename}",
            &cx.workspace.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        )
        .replace("${pathSeparator}", std::path::MAIN_SEPARATOR_STR)
        .replace("${userHome}", &std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default());
    if let Some(f) = &cx.file {
        r = r
            .replace("${file}", &f.display().to_string())
            .replace("${fileDirname}", &f.parent().map(|p| p.display().to_string()).unwrap_or_default())
            .replace("${fileBasename}", &f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            .replace(
                "${fileBasenameNoExtension}",
                &f.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            );
    }
    while let Some(i) = r.find("${env:") {
        let Some(j) = r[i..].find('}') else { break };
        let name = &r[i + 6..i + j];
        let val = std::env::var(name).unwrap_or_default();
        r.replace_range(i..i + j + 1, &val);
    }
    r
}

/// Recursively substitute `${…}` variables in every string.
pub fn substitute(v: &J, cx: &VarContext) -> J {
    match v {
        J::String(s) => J::String(substitute_str(s, cx)),
        J::Array(a) => J::Array(a.iter().map(|x| substitute(x, cx)).collect()),
        J::Object(o) => J::Object(o.iter().map(|(k, x)| (k.clone(), substitute(x, cx))).collect::<Map<_, _>>()),
        other => other.clone(),
    }
}

/// The `arguments` of the launch/attach request: the configuration without
/// client-only keys (VS Code also sends `name`/`type`/`request`).
pub fn adapter_arguments(raw: &J) -> J {
    let mut a = raw.clone();
    if let Some(o) = a.as_object_mut() {
        for k in CLIENT_ONLY_KEYS {
            o.remove(*k);
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jsonc_keeps_non_ascii_strings() {
        let v: J = serde_json::from_str(&strip_jsonc("{ // c\n \"name\": \"Đặt hàng — Oracle\", }")).unwrap();
        assert_eq!(v["name"], "Đặt hàng — Oracle");
    }

    #[test]
    fn jsonc_and_vars() {
        let src = r#"{
          // comment with "quotes"
          "configurations": [
            { "name": "a // not a comment", "type": "coreclr", /* block */ "program": "${workspaceFolder}/bin/${env:KW_T}.dll", },
          ],
        }"#;
        let v: J = serde_json::from_str(&strip_jsonc(src)).unwrap();
        let c = &v["configurations"][0];
        assert_eq!(c["name"], "a // not a comment");
        // SAFETY: test-only env mutation.
        unsafe { std::env::set_var("KW_T", "App") };
        let cx = VarContext { workspace: Some(PathBuf::from("/w")), file: None };
        assert_eq!(substitute(c, &cx)["program"], "/w/bin/App.dll");
        let args = adapter_arguments(&json!({"name": "x", "preLaunchTask": "build", "port": 1}));
        assert!(args.get("preLaunchTask").is_none() && args["port"] == 1);
    }
}
