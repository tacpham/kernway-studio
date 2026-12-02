//! HotSwap, as in IntelliJ's Reload Changed Classes: while a Java (or
//! Kotlin) program is being debugged, compile the project with its own build
//! (Maven `compile`, Gradle `classes`), then hand the class files that
//! changed to the JVM (JDWP `RedefineClasses`, `kernway/redefineClasses` in
//! `crate::jdwp::adapter`). Changed method bodies take effect at once, in a
//! local JVM or one in a container; a new / removed method or field is
//! refused by the JVM, and kernway says so.
//!
//! The build runs on its own process, not as the Run console's task: that
//! task may be the very program being debugged.

use super::Debug;
use crate::module::Host;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, SystemTime};

#[derive(Default)]
pub(super) struct HotSwap {
    /// The build, and when it started (the class files written after it are the new ones).
    build: Option<(SystemTime, Receiver<Result<(), String>>)>,
    /// The reload request sent to the debugger.
    request: Option<u64>,
    /// The last outcome (tests, MCP).
    pub last: Option<Result<String, String>>,
    /// The build's output, for the Run window (written by its thread).
    out: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

/// The folders compiled classes go to, under `root` (Maven, Gradle, IntelliJ).
fn class_dirs(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let parent = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // target/classes, build/classes/{java,kotlin}/main, out/production/<module>
            let is_classes = (name == "classes" && parent == "target") || (name == "main" && d.parent().and_then(|g| g.file_name()).is_some_and(|g| g == "classes")) || parent == "production";
            if is_classes {
                out.push(p);
            } else if depth < 6 && !name.starts_with('.') && name != "node_modules" && name != "src" {
                stack.push((p, depth + 1));
            }
        }
    }
    out
}

/// Class files under `dirs` written after `since`: (class name, file).
pub fn changed_classes(dirs: &[PathBuf], since: SystemTime) -> Vec<(String, PathBuf)> {
    let mut out = vec![];
    for base in dirs {
        let mut stack = vec![base.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "class")
                    && e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t >= since)
                    && let Ok(rel) = p.strip_prefix(base)
                {
                    let name = rel.with_extension("").to_string_lossy().replace(['/', '\\'], ".");
                    // module-info / package-info are not classes to reload.
                    if !name.ends_with("module-info") && !name.ends_with("package-info") {
                        out.push((name, p));
                    }
                }
            }
        }
    }
    out.sort();
    out
}

impl Debug {
    /// Is a Java / Kotlin program being debugged?
    pub(super) fn hotswap_java_session(&self, _host: &dyn Host) -> bool {
        self.dbg.is_active() && self.dbg.selected_config().is_some_and(|c| matches!(c.kind(), "java" | "jdwp" | "kotlin"))
    }

    /// Run ▸ Reload Changed Classes: build, then reload what changed.
    pub(super) fn hotswap_start(&mut self, host: &mut dyn Host) {
        if !self.hotswap_java_session(host) {
            host.set_status("Reload Changed Classes: debug a Java program first");
            return;
        }
        if self.hotswap.build.is_some() || self.hotswap.request.is_some() {
            host.set_status("Reload Changed Classes: already running");
            return;
        }
        let Some(root) = host.project_root() else { return };
        let info = crate::build::detect(&root);
        let q = |p: &Path| format!("\"{}\"", p.display());
        let cmd = match info.tool {
            crate::build::Tool::Maven => format!("{} -B -q -DskipTests compile", crate::dap::providers::java_env::maven(Some(&root), None).map(|p| q(&p)).unwrap_or_else(|| "mvn".into())),
            crate::build::Tool::Gradle => format!("{} -q classes", crate::dap::providers::java_env::gradle(Some(&root)).map(|p| q(&p)).unwrap_or_else(|| "gradle".into())),
            _ => {
                host.set_status("Reload Changed Classes: a Maven or Gradle project is needed to compile");
                return;
            }
        };
        host.save_all("before Reload Changed Classes");
        // A second earlier: file systems keep whole seconds on some disks.
        let since = SystemTime::now() - Duration::from_secs(1);
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = host.ctx().clone();
        host.log(&format!("$ {cmd}   (Reload Changed Classes)"));
        let console = self.hotswap.out.clone();
        std::thread::spawn(move || {
            let r = crate::console::shell_command(&cmd).current_dir(&root).stdin(std::process::Stdio::null()).output().map_err(|e| e.to_string()).and_then(|o| {
                let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
                for l in text.lines().filter(|l| !l.trim().is_empty()) {
                    console.lock().unwrap().push(l.to_string());
                }
                if o.status.success() { Ok(()) } else { Err(text.lines().rev().find(|l| l.contains("ERROR") || l.contains("error")).unwrap_or("the build failed — see the Run console").trim().to_string()) }
            });
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.hotswap.build = Some((since, rx));
        self.hotswap.last = None;
        host.set_status("Reload Changed Classes: compiling…");
    }

    /// Each frame: the build's end, then the debugger's answer.
    pub(super) fn hotswap_poll(&mut self, host: &mut dyn Host) {
        for l in std::mem::take(&mut *self.hotswap.out.lock().unwrap()) {
            host.log(&l);
        }
        if let Some((since, rx)) = &self.hotswap.build
            && let Ok(r) = rx.try_recv()
        {
            let since = *since;
            self.hotswap.build = None;
            match r {
                Err(e) => self.hotswap_done(host, Err(format!("compilation failed: {e}"))),
                Ok(()) => {
                    let root = host.project_root().unwrap_or_default();
                    let classes = changed_classes(&class_dirs(&root), since);
                    if classes.is_empty() {
                        self.hotswap_done(host, Ok("nothing changed".into()));
                        return;
                    }
                    let list: Vec<serde_json::Value> = classes.iter().map(|(n, f)| serde_json::json!({ "name": n, "file": f })).collect();
                    match self.dbg.raw_request("kernway/redefineClasses", serde_json::json!({ "classes": list })) {
                        Some(id) => {
                            self.hotswap.request = Some(id);
                            host.set_status(&(format!("Reload Changed Classes: reloading {} class{}…", classes.len(), if classes.len() == 1 { "" } else { "es" })));
                        }
                        None => self.hotswap_done(host, Err("the debug session ended".into())),
                    }
                }
            }
        }
        if let Some(id) = self.hotswap.request
            && let Some(res) = self.dbg.take_result(id)
        {
            self.hotswap.request = None;
            // `{ success, body }`; a failure's body is `{ error }`.
            let body = &res["body"];
            if let Some(e) = body["error"].as_str().or((res["success"] == false).then_some("the debugger refused the request")) {
                self.hotswap_done(host, Err(e.to_string()));
            } else {
                let n = body["reloaded"].as_array().map(|a| a.len()).unwrap_or(0);
                let names: Vec<&str> = body["reloaded"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(|s| s.rsplit('.').next().unwrap_or(s)).take(4).collect();
                let waiting: Vec<&str> = body["notLoaded"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).collect();
                self.hotswap_done(host, Ok(if n == 0 { format!("no loaded class changed{}", if waiting.is_empty() { String::new() } else { format!(" ({} not loaded yet: the JVM will load the new version)", waiting.join(", ")) }) } else { format!("{n} class{} reloaded ({}{})", if n == 1 { "" } else { "es" }, names.join(", "), if n > 4 { ", …" } else { "" }) }));
            }
        }
        if self.hotswap.build.is_some() || self.hotswap.request.is_some() {
            host.ctx().request_repaint_after(Duration::from_millis(200));
        }
    }

    pub(super) fn hotswap_done(&mut self, host: &mut dyn Host, r: Result<String, String>) {
        let status = match &r {
            Ok(m) => format!("Reload Changed Classes: {m}"),
            Err(e) => format!("Reload Changed Classes failed: {e}"),
        };
        host.set_status(&status);
        host.log(&status);
        self.hotswap.last = Some(r);
    }

    /// The last outcome, for the tests.
    pub fn hotswap_for_test(&self, _host: &dyn Host) -> Option<Result<String, String>> {
        self.hotswap.last.clone()
    }

    pub fn hotswap_start_for_test(&mut self, host: &mut dyn Host) {
        self.hotswap_start(host);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    pub(super) fn class_folders_and_changed_classes() {
        let d = std::env::temp_dir().join(format!("kw-hotswap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for p in ["svc/target/classes/com/acme/Order.class", "svc/target/classes/com/acme/Order$Line.class", "svc/target/classes/module-info.class", "lib/build/classes/java/main/x/Y.class", "svc/src/main/java/com/acme/Order.java"] {
            let f = d.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        let dirs = class_dirs(&d);
        assert_eq!(dirs.len(), 2, "{dirs:?}");
        let names: Vec<String> = changed_classes(&dirs, SystemTime::now() - Duration::from_secs(60)).into_iter().map(|c| c.0).collect();
        assert_eq!(names, ["com.acme.Order", "com.acme.Order$Line", "x.Y"]);
        assert!(changed_classes(&dirs, SystemTime::now() + Duration::from_secs(60)).is_empty(), "nothing newer");
        let _ = std::fs::remove_dir_all(&d);
    }
}
