//! Can this project run (and so be debugged) on this computer at all?
//!
//! Some code only runs on one operating system: a Swift app that imports
//! AppKit needs macOS, a WinForms / WPF program needs Windows, C that
//! includes `<windows.h>` builds only with the Windows SDK. Debugging it
//! elsewhere fails after a long build. The checks here find that before
//! Debug is pressed: each problem names the file and line that ties the
//! project to another system, and is an error (Debug is not offered).
//!
//! The scan reads source and project files only (no build), at most a few
//! thousand files, skipping build output and dependencies.

use crate::form::Issue;
use std::path::{Path, PathBuf};

/// Which operating system kernway runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Windows,
    Linux,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::MacOs
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Os::MacOs => "macOS",
            Os::Windows => "Windows",
            Os::Linux => "Linux",
        }
    }
}

/// Apple frameworks with no Linux / Windows counterpart.
const APPLE_ONLY: &[&str] = &[
    "AppKit", "Cocoa", "UIKit", "SwiftUI", "CoreData", "CoreGraphics", "CoreImage", "CoreAnimation", "QuartzCore", "Metal", "MetalKit", "AVFoundation", "AVKit", "WebKit", "MapKit", "CoreLocation", "StoreKit", "CloudKit", "GameKit",
    "SpriteKit", "SceneKit", "ARKit", "RealityKit", "HealthKit", "HomeKit", "Photos", "PhotosUI", "Contacts", "EventKit", "UserNotifications", "AppIntents", "WidgetKit", "Security", "IOKit", "CoreBluetooth", "Network", "OSLog", "Combine", "CoreML", "Vision",
];
/// Of those, the ones that exist only on iOS / iPadOS / tvOS (not as a Mac executable).
const IOS_ONLY: &[&str] = &["UIKit", "ARKit", "HealthKit"];

/// Windows-only headers (C / C++).
const WINDOWS_HEADERS: &[&str] = &["windows.h", "winsock2.h", "windowsx.h", "tchar.h", "conio.h", "direct.h", "io.h", "shlobj.h", "atlbase.h", "comdef.h", "d3d11.h", "d3d12.h", "dxgi.h"];
/// Apple-only headers.
const APPLE_HEADERS: &[&str] = &["Cocoa/Cocoa.h", "AppKit/AppKit.h", "UIKit/UIKit.h", "Foundation/Foundation.h", "CoreFoundation/CoreFoundation.h", "IOKit/", "mach/", "Metal/Metal.h", "dispatch/dispatch.h"];
/// Linux-only headers.
const LINUX_HEADERS: &[&str] = &["sys/epoll.h", "linux/", "sys/inotify.h", "sys/prctl.h", "sys/sysinfo.h"];

const SKIP_DIRS: &[&str] = &[".git", ".build", "target", "build", "bin", "obj", "node_modules", "DerivedData", ".gradle", "Pods", "vendor", ".venv", "venv", "__pycache__", "dist", "out", ".kernway"];

/// Source files under `root` with one of `exts` (bounded).
fn files(root: &Path, exts: &[&str], max: usize) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') && !name.ends_with(".xcodeproj") && !name.ends_with(".xcworkspace") {
                    stack.push(p);
                }
            } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| exts.iter().any(|e| e.eq_ignore_ascii_case(x))) {
                out.push(p);
                if out.len() >= max {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

/// The first line of `text` matching `f`: (1-based line, the line).
fn first_line(text: &str, mut f: impl FnMut(&str) -> bool) -> Option<(usize, String)> {
    text.lines().enumerate().find(|(_, l)| f(l)).map(|(i, l)| (i + 1, l.trim().to_string()))
}

fn has_entry(root: &Path, suffix: &str) -> Option<String> {
    std::fs::read_dir(root).ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).find(|n| n.ends_with(suffix))
}

/// Swift: Apple frameworks off macOS; iOS-only ones as a Mac program;
/// an Xcode project without Xcode.
pub fn swift(root: &Path, os: Os) -> Vec<Issue> {
    let mut v = vec![];
    let xcode = has_entry(root, ".xcodeproj").or_else(|| has_entry(root, ".xcworkspace"));
    let spm = root.join("Package.swift").is_file();
    if let Some(x) = &xcode
        && !spm
    {
        if os != Os::MacOs {
            v.push(Issue::error("", format!("{x} is an Xcode project: it builds only with Xcode, on macOS. This project cannot be debugged on {}.", os.name())));
            return v;
        }
        if studio_sys::paths::which(&["xcodebuild"], "").is_none() {
            v.push(Issue::error("", format!("{x} is an Xcode project: install Xcode (the Command Line Tools alone cannot build it).")));
        }
    }
    for f in files(root, &["swift"], 3000) {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let hit = first_line(&text, |l| {
            let t = l.trim_start();
            let t = t.strip_prefix("@testable ").unwrap_or(t);
            t.strip_prefix("import ").is_some_and(|m| {
                let m = m.trim().split(['.', ' ']).next().unwrap_or("");
                APPLE_ONLY.contains(&m)
            })
        });
        // `#if canImport(AppKit)` guards: the file builds elsewhere too.
        let guarded = text.contains("#if canImport(") || text.contains("#if os(");
        if let Some((line, code)) = hit
            && !guarded
        {
            let module = code.split_whitespace().last().unwrap_or("").to_string();
            if os != Os::MacOs {
                v.push(Issue::error("", format!("{}:{line}: `{code}` — {module} exists only on Apple systems: this project cannot be built or debugged on {}.", rel(root, &f), os.name())));
                break;
            }
            if IOS_ONLY.contains(&module.as_str()) && xcode.is_none() {
                v.push(Issue::error("", format!("{}:{line}: `{code}` — {module} is iOS only: run the app in the iOS Simulator from Xcode; kernway debugs macOS and Linux programs.", rel(root, &f))));
                break;
            }
        }
    }
    v
}

/// .NET: Windows-only frameworks (WinForms, WPF, `net*-windows`, the .NET Framework) off Windows.
pub fn dotnet(root: &Path, os: Os) -> Vec<Issue> {
    if os == Os::Windows {
        return vec![];
    }
    let mut v = vec![];
    for f in files(root, &["csproj", "fsproj", "vbproj"], 500) {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let lower = text.to_ascii_lowercase();
        let why = if let Some((line, code)) = first_line(&text, |l| {
            let l = l.to_ascii_lowercase();
            (l.contains("<usewindowsforms>true") || l.contains("<usewpf>true")) && !l.contains("<!--")
        }) {
            Some((line, code, "Windows Forms / WPF run only on Windows"))
        } else if let Some((line, code)) = first_line(&text, |l| {
            let l = l.to_ascii_lowercase();
            (l.contains("<targetframework>") || l.contains("<targetframeworks>")) && l.contains("-windows") && !l.contains(';')
        }) {
            Some((line, code, "a `-windows` target framework runs only on Windows"))
        } else if let Some((line, code)) = first_line(&text, |l| {
            let l = l.to_ascii_lowercase();
            l.contains("<targetframeworkversion>v4") || ((l.contains("<targetframework>net4") || l.contains("<targetframework>net3")) && !l.contains("netstandard"))
        }) {
            Some((line, code, "the .NET Framework (4.x) runs only on Windows — move the project to .NET 6+ to debug it here"))
        } else {
            None
        };
        if let Some((line, code, what)) = why {
            // A multi-target project with a cross-platform target still works.
            let cross = lower.contains("<targetframeworks>") && lower.split("<targetframeworks>").nth(1).is_some_and(|t| t.split('<').next().unwrap_or("").split(';').any(|x| !x.contains("windows") && x.trim().starts_with("net") && !x.trim().starts_with("net4")));
            if !cross {
                v.push(Issue::error("", format!("{}:{line}: `{code}` — {what}; this project cannot be debugged on {}.", rel(root, &f), os.name())));
            }
        }
    }
    v
}

/// C / C++ / Objective-C: headers of another system; a Visual Studio-only project.
pub fn native(root: &Path, os: Os) -> Vec<Issue> {
    let mut v = vec![];
    let buildable = ["CMakeLists.txt", "Makefile", "makefile", "meson.build", "Cargo.toml", "Package.swift", "build.ninja"].iter().any(|m| root.join(m).is_file());
    if !buildable
        && let Some(sln) = has_entry(root, ".vcxproj").or_else(|| has_entry(root, ".sln").filter(|_| has_entry(root, ".csproj").is_none()))
        && os != Os::Windows
    {
        v.push(Issue::error("", format!("{sln} is a Visual Studio C++ project (MSBuild + MSVC): it builds only on Windows.")));
    }
    for f in files(root, &["c", "cc", "cpp", "cxx", "h", "hpp", "m", "mm"], 3000) {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let guarded = text.contains("#ifdef _WIN32") || text.contains("#if defined(_WIN32)") || text.contains("#ifdef __APPLE__") || text.contains("#if defined(__APPLE__)") || text.contains("#ifdef __linux__");
        if guarded {
            continue;
        }
        let include = |hs: &[&str]| {
            first_line(&text, |l| {
                let t = l.trim_start();
                (t.starts_with("#include") || t.starts_with("#import")) && hs.iter().any(|h| t.contains(&format!("<{h}")) || t.contains(&format!("\"{h}")))
            })
        };
        let (hs, needs): (&[&str], Os) = match os {
            Os::Windows => (APPLE_HEADERS, Os::MacOs),
            Os::MacOs => (WINDOWS_HEADERS, Os::Windows),
            Os::Linux => (WINDOWS_HEADERS, Os::Windows),
        };
        if let Some((line, code)) = include(hs) {
            v.push(Issue::error("", format!("{}:{line}: `{code}` — a {} header: this program builds only on {}.", rel(root, &f), needs.name(), needs.name())));
            break;
        }
        if os == Os::Linux
            && let Some((line, code)) = include(APPLE_HEADERS)
        {
            v.push(Issue::error("", format!("{}:{line}: `{code}` — an Apple header: this program builds only on macOS.", rel(root, &f))));
            break;
        }
        if os != Os::Linux
            && let Some((line, code)) = include(LINUX_HEADERS)
        {
            v.push(Issue::error("", format!("{}:{line}: `{code}` — a Linux header: this program builds only on Linux.", rel(root, &f))));
            break;
        }
    }
    v
}

/// PowerShell: Windows PowerShell only (`#Requires -PSEdition Desktop`,
/// Windows-only modules). The simulator still steps through it, but its
/// read-only cmdlets cannot run here: a warning.
pub fn powershell(script: &Path, os: Os) -> Vec<Issue> {
    if os == Os::Windows {
        return vec![];
    }
    let Ok(text) = std::fs::read_to_string(script) else { return vec![] };
    const WIN_MODULES: &[&str] = &["ActiveDirectory", "WebAdministration", "IISAdministration", "GroupPolicy", "Hyper-V", "DnsServer", "DhcpServer", "ScheduledTasks", "NetSecurity", "BitLocker", "Storage", "SqlServer"];
    let hit = first_line(&text, |l| {
        let t = l.trim_start().to_ascii_lowercase();
        (t.starts_with("#requires") && t.contains("desktop")) || ((t.starts_with("import-module") || t.starts_with("#requires -modules")) && WIN_MODULES.iter().any(|m| t.contains(&m.to_ascii_lowercase())))
    })
    .or_else(|| first_line(&text, |l| l.contains("Get-WmiObject") || l.contains("Get-CimInstance") || l.contains("HKLM:") || l.contains("HKCU:")));
    match hit {
        Some((line, code)) => vec![Issue::warning("", format!("line {line}: `{code}` — Windows only: the simulation steps through it, but these commands cannot run on {}.", os.name()))],
        None => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kw-compat-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (p, t) in files {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, t).unwrap();
        }
        d
    }

    #[test]
    fn swift_apple_frameworks() {
        let d = project("swift", &[("Package.swift", "// swift-tools-version:5.9"), ("Sources/App/main.swift", "import Foundation\nimport AppKit\nlet a = NSApplication.shared\n"), ("Sources/Lib/x.swift", "import Foundation\n")]);
        let w = swift(&d, Os::Windows);
        assert_eq!(w.len(), 1);
        assert!(w[0].error && w[0].message.starts_with("Sources/App/main.swift:2: `import AppKit` — AppKit exists only on Apple systems") && w[0].message.ends_with("on Windows."), "{}", w[0].message);
        assert!(swift(&d, Os::MacOs).is_empty(), "fine on a Mac");
        // Guarded imports build elsewhere.
        let g = project("swift-guard", &[("Package.swift", ""), ("Sources/a.swift", "#if canImport(AppKit)\nimport AppKit\n#endif\n")]);
        assert!(swift(&g, Os::Linux).is_empty());
        // iOS only, even on a Mac; an Xcode project off macOS.
        let i = project("ios", &[("Package.swift", ""), ("Sources/a.swift", "import UIKit\n")]);
        assert!(swift(&i, Os::MacOs)[0].message.contains("UIKit is iOS only"));
        let x = project("xcode", &[("App.xcodeproj/project.pbxproj", ""), ("App/a.swift", "import Foundation\n")]);
        assert!(swift(&x, Os::Linux)[0].message.starts_with("App.xcodeproj is an Xcode project"));
    }

    #[test]
    fn dotnet_windows_only() {
        let d = project("winforms", &[("App/App.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <TargetFramework>net8.0-windows</TargetFramework>\n    <UseWindowsForms>true</UseWindowsForms>\n  </PropertyGroup>\n</Project>\n")]);
        let v = dotnet(&d, Os::MacOs);
        assert_eq!(v.len(), 1);
        assert!(v[0].message.starts_with("App/App.csproj:4: `<UseWindowsForms>true</UseWindowsForms>` — Windows Forms / WPF run only on Windows"), "{}", v[0].message);
        assert!(dotnet(&d, Os::Windows).is_empty());
        let fw = project("netfx", &[("Old.csproj", "<Project>\n<PropertyGroup><TargetFrameworkVersion>v4.8</TargetFrameworkVersion></PropertyGroup></Project>")]);
        assert!(dotnet(&fw, Os::Linux)[0].message.contains(".NET Framework"));
        let ok = project("net8", &[("Api.csproj", "<Project Sdk=\"Microsoft.NET.Sdk.Web\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>")]);
        assert!(dotnet(&ok, Os::MacOs).is_empty());
        let multi = project("multi", &[("Lib.csproj", "<Project><PropertyGroup><TargetFrameworks>net8.0;net8.0-windows</TargetFrameworks><UseWPF>true</UseWPF></PropertyGroup></Project>")]);
        assert!(dotnet(&multi, Os::MacOs).is_empty(), "net8.0 also runs here");
    }

    #[test]
    fn native_headers_and_visual_studio() {
        let d = project("c-win", &[("Makefile", "all:"), ("src/main.c", "#include <stdio.h>\n#include <windows.h>\nint main(){}\n")]);
        let v = native(&d, Os::MacOs);
        assert!(v[0].message.starts_with("src/main.c:2: `#include <windows.h>` — a Windows header"), "{}", v[0].message);
        assert!(native(&d, Os::Windows).is_empty());
        let g = project("c-guard", &[("Makefile", ""), ("a.c", "#ifdef _WIN32\n#include <windows.h>\n#endif\n")]);
        assert!(native(&g, Os::Linux).is_empty());
        let vs = project("vs", &[("Game.vcxproj", "<Project/>"), ("main.cpp", "int main(){}")]);
        assert!(native(&vs, Os::MacOs)[0].message.contains("Visual Studio C++ project"));
        let m = project("objc", &[("Makefile", ""), ("a.m", "#import <Cocoa/Cocoa.h>\n")]);
        assert!(native(&m, Os::Linux)[0].message.contains("Apple header"));
    }

    #[test]
    fn powershell_windows_only() {
        let d = project("ps", &[("a.ps1", "#Requires -PSEdition Desktop\nGet-Service\n"), ("b.ps1", "Get-ChildItem\n")]);
        let v = powershell(&d.join("a.ps1"), Os::MacOs);
        assert!(!v[0].error && v[0].message.starts_with("line 1:"));
        assert!(powershell(&d.join("b.ps1"), Os::MacOs).is_empty());
    }
}
