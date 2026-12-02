//! What Java tooling is installed on this machine — the data behind the JDK /
//! Maven / application-server pickers of the Run/Debug Configurations dialog.
//!
//! Detection must be instant (the dialog calls it while rendering), so it never
//! spawns `java -version`: a JDK's version is read from its `release` file,
//! and everything else is a handful of `stat`s in well-known places. Results
//! are cached for the process lifetime ([`OnceLock`]); a picked folder that is
//! not in the list still works — the lists are only suggestions.
//!
//! Where we look (all platforms; missing folders are simply skipped):
//! * JDKs: `JAVA_HOME`, `/Library/Java/JavaVirtualMachines`,
//!   `~/Library/Java/JavaVirtualMachines`, Homebrew `openjdk*`, `/usr/lib/jvm`,
//!   SDKMAN, IntelliJ's `~/.jdks`, `C:\Program Files\{Java,Eclipse Adoptium,…}`;
//! * Maven: the project's `mvnw`, `MAVEN_HOME`/`M2_HOME`, `mvn` on `PATH`,
//!   SDKMAN, Homebrew; Gradle: `gradlew` or `gradle` on `PATH`;
//! * servers: `CATALINA_HOME`, `JBOSS_HOME`/`WILDFLY_HOME`,
//!   `PAYARA_HOME`/`GLASSFISH_HOME`, Homebrew, and folders named like
//!   `apache-tomcat-*`, `wildfly-*`, `jboss-eap-*`, `payara*` in the home
//!   folder, `~/Downloads`, `~/opt`, `/opt`, `/usr/local`, `C:\`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// A JDK found on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Jdk {
    pub home: PathBuf,
    /// `JAVA_VERSION` from the `release` file, e.g. "21.0.7".
    pub version: String,
    /// `IMPLEMENTOR`, e.g. "Oracle Corporation", "Eclipse Adoptium".
    pub vendor: String,
}

impl Jdk {
    pub fn label(&self) -> String {
        let v = if self.vendor.is_empty() { String::new() } else { format!(" · {}", self.vendor) };
        format!("{}{v} — {}", self.version, self.home.display())
    }
    pub fn major(&self) -> u32 {
        let v = self.version.strip_prefix("1.").unwrap_or(&self.version);
        v.split(['.', '-', '+']).next().and_then(|m| m.parse().ok()).unwrap_or(0)
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

/// `KEY="value"` lines of a JDK `release` file.
fn release_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('=').map(|v| v.trim().trim_matches('"').to_string()))
}

/// Inspect a folder: is it a JDK home (or a macOS bundle containing one)?
pub fn jdk_at(dir: &Path) -> Option<Jdk> {
    let home = if dir.join("Contents/Home").is_dir() { dir.join("Contents/Home") } else { dir.to_path_buf() };
    let java = home.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" });
    if !java.is_file() {
        return None;
    }
    let rel = std::fs::read_to_string(home.join("release")).unwrap_or_default();
    Some(Jdk {
        version: release_value(&rel, "JAVA_VERSION").unwrap_or_else(|| "unknown version".into()),
        vendor: release_value(&rel, "IMPLEMENTOR").unwrap_or_default(),
        home,
    })
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    v.sort();
    v
}

/// All JDKs found, newest first (deduplicated by real path).
pub fn jdks() -> &'static [Jdk] {
    static CACHE: OnceLock<Vec<Jdk>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut dirs: Vec<PathBuf> = vec![];
        if let Some(j) = std::env::var_os("JAVA_HOME") {
            dirs.push(j.into());
        }
        let mut parents: Vec<PathBuf> = vec!["/Library/Java/JavaVirtualMachines".into(), "/usr/lib/jvm".into(), "/usr/java".into()];
        if let Some(h) = home_dir() {
            parents.extend([h.join("Library/Java/JavaVirtualMachines"), h.join(".sdkman/candidates/java"), h.join(".jdks")]);
        }
        for pf in ["C:\\Program Files", "C:\\Program Files (x86)"] {
            for vendor in ["Java", "Eclipse Adoptium", "Amazon Corretto", "Microsoft", "Zulu", "BellSoft"] {
                parents.push(Path::new(pf).join(vendor));
            }
        }
        for p in &parents {
            dirs.extend(children(p));
        }
        for brew in ["/opt/homebrew/opt", "/usr/local/opt"] {
            for d in children(Path::new(brew)) {
                if d.file_name().is_some_and(|n| n.to_string_lossy().starts_with("openjdk")) {
                    dirs.push(d.join("libexec/openjdk.jdk"));
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        let mut out: Vec<Jdk> = dirs
            .iter()
            .filter_map(|d| jdk_at(d))
            .filter(|j| seen.insert(j.home.canonicalize().unwrap_or_else(|_| j.home.clone())))
            .collect();
        out.sort_by(|a, b| b.major().cmp(&a.major()).then_with(|| b.version.cmp(&a.version)));
        out
    })
}

/// The JDK used when none is chosen: `JAVA_HOME`, else what `java` on `PATH`
/// really is. On macOS `/usr/bin/java` is only a launcher stub, so ask
/// `/usr/libexec/java_home` (once — cached).
pub fn system_jdk() -> Option<Jdk> {
    static CACHE: OnceLock<Option<Jdk>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            if let Some(j) = std::env::var_os("JAVA_HOME").and_then(|j| jdk_at(Path::new(&j))) {
                return Some(j);
            }
            if cfg!(target_os = "macos")
                && let Ok(o) = studio_sys::process::command("/usr/libexec/java_home").output()
                && o.status.success()
                && let Some(j) = jdk_at(Path::new(String::from_utf8_lossy(&o.stdout).trim()))
            {
                return Some(j);
            }
            let java = super::which(&["java"], "")?;
            let real = java.canonicalize().unwrap_or(java);
            // …/bin/java → JDK home; a stub without a `release` file is not a JDK home.
            real.parent()
                .and_then(Path::parent)
                .filter(|h| h.join("release").is_file())
                .and_then(jdk_at)
                .or_else(|| jdks().first().cloned())
        })
        .clone()
}

// ---------------------------------------------------------------- build tools

/// How a Maven project will be built: the wrapper, an explicit home, or PATH.
pub fn maven(project: Option<&Path>, maven_home: Option<&str>) -> Option<PathBuf> {
    let exe = if cfg!(windows) { "mvn.cmd" } else { "mvn" };
    if let Some(h) = maven_home.map(str::trim).filter(|h| !h.is_empty()) {
        let p = Path::new(h).join("bin").join(exe);
        return p.is_file().then_some(p);
    }
    if let Some(dir) = project {
        let w = dir.join(if cfg!(windows) { "mvnw.cmd" } else { "mvnw" });
        if w.is_file() {
            return Some(w);
        }
    }
    for var in ["MAVEN_HOME", "M2_HOME"] {
        if let Some(h) = std::env::var_os(var) {
            let p = Path::new(&h).join("bin").join(exe);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    super::which(&[exe], "").or_else(|| {
        let h = home_dir()?;
        [h.join(".sdkman/candidates/maven/current/bin/mvn"), "/opt/homebrew/bin/mvn".into(), "/usr/local/bin/mvn".into()]
            .into_iter()
            .find(|p| p.is_file())
    })
}

/// Maven installations to offer in the "Maven home" picker.
pub fn maven_homes() -> Vec<PathBuf> {
    let mut out = vec![];
    for var in ["MAVEN_HOME", "M2_HOME"] {
        if let Some(h) = std::env::var_os(var) {
            out.push(PathBuf::from(h));
        }
    }
    if let Some(h) = home_dir() {
        out.extend(children(&h.join(".sdkman/candidates/maven")).into_iter().filter(|p| !p.ends_with("current")));
    }
    out.extend(children(Path::new("/opt/homebrew/Cellar/maven")).into_iter().map(|p| p.join("libexec")));
    out.retain(|p| p.join("bin/mvn").is_file());
    out.dedup();
    out
}

pub fn gradle(project: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = project {
        let w = dir.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" });
        if w.is_file() {
            return Some(w);
        }
    }
    super::which(&[if cfg!(windows) { "gradle.bat" } else { "gradle" }], "")
}

// ---------------------------------------------------------------- application servers

/// The script that proves a folder is a home of `server` (`bin/catalina.sh`…).
pub fn server_marker(server: &str) -> &'static str {
    match (server, cfg!(windows)) {
        ("tomcat", false) => "bin/catalina.sh",
        ("tomcat", true) => "bin/catalina.bat",
        ("wildfly", false) => "bin/standalone.sh",
        ("wildfly", true) => "bin/standalone.bat",
        ("payara", false) => "bin/asadmin",
        ("payara", true) => "bin/asadmin.bat",
        _ => "bin",
    }
}

pub fn is_server_home(server: &str, dir: &Path) -> bool {
    dir.join(server_marker(server)).is_file()
}

/// Installations of `server` found on this machine.
pub fn server_homes(server: &str) -> Vec<PathBuf> {
    let (vars, prefixes, brew): (&[&str], &[&str], &[&str]) = match server {
        "tomcat" => (&["CATALINA_HOME", "TOMCAT_HOME"], &["apache-tomcat", "tomcat"], &["tomcat/libexec", "tomcat@10/libexec", "tomcat@9/libexec"]),
        "wildfly" => (&["JBOSS_HOME", "WILDFLY_HOME"], &["wildfly", "jboss-eap", "jboss"], &["wildfly-as/libexec"]),
        "payara" => (&["PAYARA_HOME", "GLASSFISH_HOME"], &["payara", "glassfish"], &["glassfish/libexec"]),
        _ => return vec![],
    };
    let mut cands: Vec<PathBuf> = vars.iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
    for b in brew {
        cands.push(Path::new("/opt/homebrew/opt").join(b));
        cands.push(Path::new("/usr/local/opt").join(b));
    }
    let mut parents: Vec<PathBuf> = vec!["/opt".into(), "/usr/local".into(), "/Applications".into(), "C:\\".into()];
    if let Some(h) = home_dir() {
        parents.extend([h.clone(), h.join("Downloads"), h.join("opt"), h.join("Applications"), h.join("servers")]);
    }
    for p in parents {
        for d in children(&p) {
            let n = d.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if prefixes.iter().any(|pre| n.starts_with(pre)) {
                cands.push(d.clone());
                cands.push(d.join(&n)); // zip that unpacked into a same-named folder (payara7/payara7)
                cands.extend(children(&d)); // payara.zip → payara7/
            }
        }
    }
    let mut out = vec![];
    for c in cands {
        if is_server_home(server, &c) && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

/// Server version from its files (best effort, for labels).
pub fn server_version(server: &str, home: &Path) -> Option<String> {
    let read = |p: &str| std::fs::read_to_string(home.join(p)).ok();
    match server {
        "tomcat" => read("RELEASE-NOTES")?.lines().find_map(|l| l.split("Apache Tomcat Version ").nth(1).map(|v| v.trim().to_string())),
        "wildfly" => read("version.txt").map(|v| v.trim().trim_start_matches("JBoss Version:").trim().to_string()),
        "payara" => home.file_name().map(|n| n.to_string_lossy().into_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jdk_release_file() {
        let dir = std::env::temp_dir().join(format!("kw-jdk-{}", std::process::id()));
        let home = dir.join("Contents/Home");
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" }), "").unwrap();
        std::fs::write(home.join("release"), "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"21.0.7\"\n").unwrap();
        let j = jdk_at(&dir).expect("macOS bundle layout");
        assert_eq!((j.version.as_str(), j.vendor.as_str(), j.major()), ("21.0.7", "Eclipse Adoptium", 21));
        assert_eq!(j.home, home);
        assert!(jdk_at(&dir.join("nope")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Jdk { home: "/x".into(), version: "1.8.0_392".into(), vendor: String::new() }.major(), 8);
    }

    #[test]
    fn server_homes_by_marker() {
        let dir = std::env::temp_dir().join(format!("kw-srv-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join(server_marker("tomcat")), "").unwrap();
        assert!(is_server_home("tomcat", &dir));
        assert!(!is_server_home("wildfly", &dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
