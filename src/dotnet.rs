//! The structure of a .NET solution, read from the files themselves (no
//! `dotnet` process is run, so opening a project stays instant).
//!
//! * **Projects** come from the `.sln` (`Project("{…}") = "Name", "path\\X.csproj", …`)
//!   or, without one, from the `*.csproj` / `*.fsproj` / `*.vbproj` files found up to three
//!   folders deep (skipping `bin/`, `obj/`, `node_modules/`, dot-folders).
//! * **Each project file** gives its SDK (`Microsoft.NET.Sdk.Web` = ASP.NET Core),
//!   `OutputType` (Exe = console app), `TargetFramework(s)`, `AssemblyName` and
//!   whether it is a test project (`Microsoft.NET.Test.Sdk`).
//! * **`Properties/launchSettings.json`** — what `dotnet run` uses — gives the
//!   URL and environment variables of the first `"commandName": "Project"` profile.
//!
//! From this kernway builds run/debug configurations ([`crate::dap::providers::dotnet`]),
//! per-project build commands ([`crate::build`]) and SDK checks ([`sdks`]).

use serde_json::Value as J;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    pub name: String,
    /// Project file relative to the root, `/` separators (`src/Api/Api.csproj`).
    pub file: String,
    /// Its folder relative to the root (`.` for the root).
    pub dir: String,
    /// First target framework (`net8.0`).
    pub tfm: String,
    pub assembly: String,
    /// ASP.NET Core (`Microsoft.NET.Sdk.Web`).
    pub web: bool,
    /// `OutputType` Exe/WinExe (console apps, workers).
    pub exe: bool,
    pub test: bool,
    /// From launchSettings.json: `applicationUrl` and `environmentVariables`.
    pub url: Option<String>,
    pub env: Vec<(String, String)>,
}

impl Project {
    /// Something you run (and debug), not a library or a test project.
    pub fn runnable(&self) -> bool {
        (self.web || self.exe) && !self.test
    }
    /// `bin/Debug/<tfm>/<assembly>.dll`, relative to the root.
    pub fn output_dll(&self) -> String {
        let base = if self.dir == "." { String::new() } else { format!("{}/", self.dir) };
        format!("{base}bin/Debug/{}/{}.dll", self.tfm, self.assembly)
    }
    pub fn kind(&self) -> &'static str {
        if self.test {
            "test"
        } else if self.web {
            "web"
        } else if self.exe {
            "exe"
        } else {
            "library"
        }
    }
}

/// Does this folder look like a .NET project?
pub fn is_dotnet(root: &Path) -> bool {
    std::fs::read_dir(root)
        .map(|r| r.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.ends_with(".sln") || n.ends_with(".csproj") || n.ends_with(".fsproj") || n.ends_with(".vbproj")
        }))
        .unwrap_or(false)
}

/// All projects of the solution at `root`.
pub fn projects(root: &Path) -> Vec<Project> {
    let mut files = sln_projects(root);
    if files.is_empty() {
        find_projects(root, root, 0, &mut files);
    }
    files.sort();
    files.dedup();
    files.iter().filter_map(|f| read_project(root, f)).collect()
}

/// Project paths listed in the first `.sln` of `root`.
fn sln_projects(root: &Path) -> Vec<String> {
    let Some(sln) = std::fs::read_dir(root).ok().and_then(|r| r.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "sln"))) else {
        return vec![];
    };
    let text = std::fs::read_to_string(sln).unwrap_or_default();
    text.lines()
        .filter(|l| l.starts_with("Project("))
        .filter_map(|l| l.split('"').nth(5).map(|p| p.replace('\\', "/")))
        .filter(|p| p.ends_with("proj") && root.join(p).is_file())
        .collect()
}

fn find_projects(root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let n = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            if depth < 3 && !n.starts_with('.') && !["bin", "obj", "node_modules", "target"].contains(&n.as_str()) {
                find_projects(root, &p, depth + 1, out);
            }
        } else if n.ends_with(".csproj") || n.ends_with(".fsproj") || n.ends_with(".vbproj") {
            out.push(p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Text of the first `<tag>…</tag>` in an MSBuild file.
fn tag(text: &str, t: &str) -> Option<String> {
    let open = format!("<{t}>");
    let i = text.find(&open)? + open.len();
    let j = text[i..].find('<')? + i;
    Some(text[i..j].trim().to_string()).filter(|s| !s.is_empty())
}

fn read_project(root: &Path, rel: &str) -> Option<Project> {
    let path = root.join(rel);
    let text = std::fs::read_to_string(&path).ok()?;
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let dir = Path::new(rel).parent().map(|d| d.to_string_lossy().into_owned()).filter(|d| !d.is_empty()).unwrap_or_else(|| ".".into());
    let tfm = tag(&text, "TargetFramework")
        .or_else(|| tag(&text, "TargetFrameworks").map(|s| s.split(';').next().unwrap_or("").trim().to_string()))
        .unwrap_or_default();
    let output = tag(&text, "OutputType").unwrap_or_default().to_lowercase();
    let mut p = Project {
        name: stem.clone(),
        file: rel.to_string(),
        tfm,
        assembly: tag(&text, "AssemblyName").unwrap_or(stem),
        web: text.contains("Sdk=\"Microsoft.NET.Sdk.Web\""),
        exe: output == "exe" || output == "winexe" || text.contains("Sdk=\"Microsoft.NET.Sdk.Worker\""),
        test: text.contains("Microsoft.NET.Test.Sdk") || tag(&text, "IsTestProject").is_some_and(|v| v.eq_ignore_ascii_case("true")),
        dir,
        ..Default::default()
    };
    let settings = path.parent()?.join("Properties").join("launchSettings.json");
    if let Ok(t) = std::fs::read_to_string(settings)
        && let Ok(v) = serde_json::from_str::<J>(&crate::dap::config::strip_jsonc(&t))
        && let Some(profile) = v["profiles"].as_object().and_then(|m| m.values().find(|p| p["commandName"] == "Project"))
    {
        // "https://localhost:7001;http://localhost:5001" → prefer http (no dev certificate needed).
        p.url = profile["applicationUrl"].as_str().map(|u| {
            let list: Vec<&str> = u.split(';').map(str::trim).collect();
            list.iter().find(|u| u.starts_with("http://")).unwrap_or(&list[0]).to_string()
        });
        if let Some(env) = profile["environmentVariables"].as_object() {
            p.env = env.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string()))).collect();
        }
    }
    Some(p)
}

/// Installed .NET SDK versions (`dotnet --list-sdks`), newest last. Cached.
pub fn sdks() -> Vec<String> {
    static CACHE: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let Some(exe) = dotnet_exe() else { return vec![] };
            let out = studio_sys::process::command(exe).arg("--list-sdks").output();
            let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
            text.lines().filter_map(|l| l.split_whitespace().next().map(String::from)).collect()
        })
        .clone()
}

/// The `dotnet` host: PATH, `DOTNET_ROOT`, or the standard install folders.
pub fn dotnet_exe() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "dotnet.exe" } else { "dotnet" };
    if let Some(p) = crate::dap::providers::which(&["dotnet"], "KERNWAY_DOTNET") {
        return Some(p);
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("DOTNET_ROOT").map(PathBuf::from).into_iter().collect();
    if cfg!(windows) {
        dirs.push(PathBuf::from(r"C:\Program Files\dotnet"));
    } else {
        dirs.extend(["/usr/local/share/dotnet", "/usr/share/dotnet", "/usr/lib/dotnet", "/opt/dotnet"].map(PathBuf::from));
        if let Some(h) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(h).join(".dotnet"));
        }
    }
    dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file())
}

/// `net8.0` → 8 (`netcoreapp3.1` → 3, `netstandard2.0` → None: not runnable).
pub fn tfm_major(tfm: &str) -> Option<u32> {
    let v = tfm.strip_prefix("netcoreapp").or_else(|| tfm.strip_prefix("net").filter(|r| !r.starts_with("standard")))?;
    let v = v.split('-').next()?;
    v.split('.').next()?.parse().ok().filter(|m| *m >= 1 && *m < 40)
}

/// An installed SDK that can build `tfm` (an SDK builds its own and older versions).
pub fn sdk_for(tfm: &str, sdks: &[String]) -> Option<String> {
    let need = tfm_major(tfm)?;
    sdks.iter().rev().find(|s| s.split('.').next().and_then(|m| m.parse::<u32>().ok()).is_some_and(|m| m >= need)).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solution_projects_and_launch_settings() {
        let root = std::env::temp_dir().join(format!("kw-dotnet-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src/Api/Properties")).unwrap();
        std::fs::create_dir_all(root.join("src/Core")).unwrap();
        std::fs::create_dir_all(root.join("tests/Api.Tests")).unwrap();
        std::fs::write(
            root.join("Shop.sln"),
            "Project(\"{FAE04EC0}\") = \"Api\", \"src\\Api\\Api.csproj\", \"{1}\"\nEndProject\n\
             Project(\"{FAE04EC0}\") = \"Core\", \"src\\Core\\Core.csproj\", \"{2}\"\nEndProject\n\
             Project(\"{FAE04EC0}\") = \"Api.Tests\", \"tests\\Api.Tests\\Api.Tests.csproj\", \"{3}\"\nEndProject\n",
        )
        .unwrap();
        std::fs::write(root.join("src/Api/Api.csproj"), r#"<Project Sdk="Microsoft.NET.Sdk.Web"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>"#).unwrap();
        std::fs::write(
            root.join("src/Api/Properties/launchSettings.json"),
            r#"{ "profiles": { "Api": { "commandName": "Project", "applicationUrl": "https://localhost:7001;http://localhost:5001",
               "environmentVariables": { "ASPNETCORE_ENVIRONMENT": "Development" } } } }"#,
        )
        .unwrap();
        std::fs::write(root.join("src/Core/Core.csproj"), r#"<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFrameworks>net8.0;netstandard2.0</TargetFrameworks><AssemblyName>Shop.Core</AssemblyName></PropertyGroup></Project>"#).unwrap();
        std::fs::write(root.join("tests/Api.Tests/Api.Tests.csproj"), r#"<Project Sdk="Microsoft.NET.Sdk"><ItemGroup><PackageReference Include="Microsoft.NET.Test.Sdk" Version="17.0.0" /></ItemGroup><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>"#).unwrap();
        let ps = projects(&root);
        assert_eq!(ps.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Api", "Core", "Api.Tests"]);
        let api = &ps[0];
        assert!(api.web && api.runnable());
        assert_eq!(api.url.as_deref(), Some("http://localhost:5001"));
        assert_eq!(api.env, [("ASPNETCORE_ENVIRONMENT".to_string(), "Development".to_string())]);
        assert_eq!(api.output_dll(), "src/Api/bin/Debug/net8.0/Api.dll");
        assert_eq!((ps[1].assembly.as_str(), ps[1].tfm.as_str(), ps[1].runnable()), ("Shop.Core", "net8.0", false));
        assert!(ps[2].test && !ps[2].runnable());
        assert!(is_dotnet(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sdk_matching() {
        assert_eq!(tfm_major("net8.0"), Some(8));
        assert_eq!(tfm_major("netcoreapp3.1"), Some(3));
        assert_eq!(tfm_major("netstandard2.0"), None);
        assert_eq!(tfm_major("net8.0-windows"), Some(8));
        let installed = vec!["6.0.420".to_string(), "7.0.317".to_string()];
        assert_eq!(sdk_for("net6.0", &installed).as_deref(), Some("7.0.317"));
        assert_eq!(sdk_for("net8.0", &installed), None);
    }
}
