//! Reformat Code with the formatter a language community uses, when it is
//! installed: prettier, gofmt, ruff / black, clang-format, shfmt…
//!
//! The text goes in on stdin and comes back on stdout, so unsaved edits are
//! formatted and the file on disk is not touched. The tool runs in the file's
//! folder, so it finds the project's own settings (`.prettierrc`,
//! `rustfmt.toml`, `pyproject.toml`, `.clang-format`…).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// A formatter for a kind of file: names tried in order, and its arguments
/// (`{file}` is the file's path, for tools that pick a parser by name).
struct Tool {
    names: &'static [&'static str],
    args: &'static [&'static str],
}

const PRETTIER: Tool = Tool { names: &["prettier"], args: &["--stdin-filepath", "{file}"] };

/// The formatters for a file, best first.
fn tools(path: &Path) -> Vec<Tool> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "rs" => vec![Tool { names: &["rustfmt"], args: &["--edition", "{edition}", "--emit", "stdout", "--quiet"] }],
        "go" => vec![Tool { names: &["gofmt"], args: &[] }],
        "py" | "pyi" => vec![Tool { names: &["ruff"], args: &["format", "--stdin-filename", "{file}", "-"] }, Tool { names: &["black"], args: &["-q", "--stdin-filename", "{file}", "-"] }],
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "vue" | "svelte" | "css" | "scss" | "less" | "html" | "htm" | "md" | "markdown" | "yaml" | "yml" | "graphql" | "gql" | "hbs" => vec![PRETTIER],
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "m" | "mm" | "proto" => vec![Tool { names: &["clang-format"], args: &["--assume-filename={file}"] }],
        "java" => vec![Tool { names: &["google-java-format"], args: &["-"] }, Tool { names: &["clang-format"], args: &["--assume-filename={file}"] }],
        "kt" | "kts" => vec![Tool { names: &["ktfmt"], args: &["-"] }, Tool { names: &["ktlint"], args: &["--format", "--stdin", "--log-level=none"] }],
        "swift" => vec![Tool { names: &["swift-format"], args: &["format"] }, Tool { names: &["swiftformat"], args: &["stdin", "--quiet"] }],
        "cs" => vec![Tool { names: &["csharpier"], args: &["format", "--write-stdout"] }],
        "sh" | "bash" | "zsh" | "ksh" => vec![Tool { names: &["shfmt"], args: &["-filename", "{file}"] }],
        "lua" => vec![Tool { names: &["stylua"], args: &["--stdin-filepath", "{file}", "-"] }],
        "toml" => vec![Tool { names: &["taplo"], args: &["fmt", "-"] }],
        "tf" | "tfvars" => vec![Tool { names: &["terraform"], args: &["fmt", "-"] }],
        "zig" => vec![Tool { names: &["zig"], args: &["fmt", "--stdin"] }],
        "dart" => vec![Tool { names: &["dart"], args: &["format", "--output=show", "--show=none"] }],
        "ex" | "exs" => vec![Tool { names: &["mix"], args: &["format", "-"] }],
        "rb" => vec![Tool { names: &["rubocop"], args: &["-a", "--stderr", "--stdin", "{file}", "--format", "quiet"] }],
        "php" => vec![Tool { names: &["php-cs-fixer"], args: &["fix", "-", "--quiet"] }],
        "nix" => vec![Tool { names: &["nixfmt"], args: &[] }],
        _ => vec![],
    }
}

/// The Rust edition of the crate holding `file` (its nearest Cargo.toml).
fn rust_edition(file: &Path) -> String {
    let mut d = file.parent();
    while let Some(dir) = d {
        if let Ok(t) = std::fs::read_to_string(dir.join("Cargo.toml")) {
            for l in t.lines() {
                let l = l.trim();
                if let Some(v) = l.strip_prefix("edition").map(str::trim).and_then(|r| r.strip_prefix('=')) {
                    let v = v.trim().trim_matches('"');
                    if v.len() == 4 && v.bytes().all(|b| b.is_ascii_digit()) {
                        return v.to_string();
                    }
                }
            }
        }
        d = dir.parent();
    }
    "2021".into()
}

/// Where command-line tools live besides PATH (a GUI app on macOS starts
/// with a short PATH).
fn extra_dirs(project: Option<&Path>, file: &Path) -> Vec<PathBuf> {
    let mut v = vec![];
    // The project's own node_modules/.bin (prettier pinned by the project).
    let mut d = file.parent();
    while let Some(dir) = d {
        v.push(dir.join("node_modules").join(".bin"));
        if project.is_some_and(|p| p == dir) {
            break;
        }
        d = dir.parent();
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for sub in [".cargo/bin", "go/bin", ".local/bin", ".dotnet/tools", ".npm-global/bin", ".bun/bin", ".deno/bin", ".pub-cache/bin"] {
            v.push(home.join(sub));
        }
    }
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/local/go/bin", "/usr/bin"] {
        v.push(PathBuf::from(d));
    }
    v.extend(login_path().iter().cloned());
    v
}

pub(crate) use studio_sys::paths::login_path;

fn find(names: &[&str], project: Option<&Path>, file: &Path) -> Option<PathBuf> {
    if let Some(p) = crate::dap::providers::which(names, "") {
        return Some(p);
    }
    for dir in extra_dirs(project, file) {
        for n in names {
            let p = dir.join(if cfg!(windows) { format!("{n}.cmd") } else { n.to_string() });
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// What would format this file: the tool's name, or the names to install.
pub fn available(path: &Path, project: Option<&Path>) -> Result<String, String> {
    let list = tools(path);
    for t in &list {
        if find(t.names, project, path).is_some() {
            return Ok(t.names[0].to_string());
        }
    }
    Err(list.iter().map(|t| t.names[0]).collect::<Vec<_>>().join(" or "))
}

/// Format `text` (the content of `path`) with the first installed tool.
/// Err(None): no tool is installed for this kind of file.
pub fn format(path: &Path, text: &str, project: Option<&Path>) -> Result<String, Option<String>> {
    for t in tools(path) {
        let Some(exe) = find(t.names, project, path) else { continue };
        let file = path.display().to_string();
        let args: Vec<String> = t.args.iter().map(|a| a.replace("{file}", &file).replace("{edition}", &rust_edition(path))).collect();
        let dir = path.parent().filter(|d| d.is_dir()).map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
        let mut cmd = studio_sys::process::command(&exe);
        cmd.args(&args).current_dir(&dir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Node tools from node_modules/.bin need node on PATH.
        if let Some(bin) = exe.parent() {
            let mut paths: Vec<PathBuf> = vec![bin.to_path_buf()];
            paths.extend(extra_dirs(project, path));
            if let Some(p) = std::env::var_os("PATH") {
                paths.extend(std::env::split_paths(&p));
            }
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
        }
        let name = t.names[0];
        let mut child = cmd.spawn().map_err(|e| Some(format!("{name}: {e}")))?;
        let mut stdin = child.stdin.take().expect("piped");
        let input = text.to_string();
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
        let out = child.wait_with_output().map_err(|e| Some(format!("{name}: {e}")))?;
        let _ = writer.join();
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("failed").trim().to_string();
            return Err(Some(format!("{name}: {err}")));
        }
        let s = String::from_utf8(out.stdout).map_err(|_| Some(format!("{name}: not UTF-8 output")))?;
        if s.trim().is_empty() && !text.trim().is_empty() {
            return Err(Some(format!("{name}: no output")));
        }
        return Ok(s);
    }
    Err(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_language_has_its_formatters() {
        let names = |f: &str| tools(Path::new(f)).iter().map(|t| t.names[0]).collect::<Vec<_>>();
        assert_eq!(names("a.py"), ["ruff", "black"]);
        assert_eq!(names("a.tsx"), ["prettier"]);
        assert_eq!(names("a.go"), ["gofmt"]);
        assert_eq!(names("a.sh"), ["shfmt"]);
        assert!(names("a.unknown").is_empty());
    }

    /// gofmt / rustfmt, when this machine has them: stdin → stdout.
    #[test]
    fn a_real_formatter_formats_from_stdin() {
        let dir = std::env::temp_dir();
        if find(&["rustfmt"], None, &dir.join("a.rs")).is_some() {
            assert_eq!(format(&dir.join("a.rs"), "fn  main( ){let x=1;}", None).unwrap(), "fn main() {\n    let x = 1;\n}\n");
        }
        if find(&["gofmt"], None, &dir.join("a.go")).is_some() {
            assert_eq!(format(&dir.join("a.go"), "package a\nfunc f( ){x:=1;_=x}", None).unwrap(), "package a\n\nfunc f() { x := 1; _ = x }\n");
        }
        assert!(matches!(format(&dir.join("a.unknown"), "x", None), Err(None)));
    }
}
