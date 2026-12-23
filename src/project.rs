//! The open project folder.
//!
//! Provides two things:
//! * a lazily loaded file tree for the Project panel (directories are read
//!   only when expanded, and cached until [`Project::refresh`]);
//! * a background index of Java/Kotlin sources keyed by package path
//!   (`com/acme/Foo.java`). JVMs report source locations relative to the
//!   package root, so [`Project::resolve`] can map such a path back to a local
//!   file regardless of the module layout. (The built-in Java adapter keeps an
//!   equivalent index of its own, built from the configuration's
//!   `sourceRoots`, which is what stack-frame navigation currently uses.)

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

// ---- Project and file tree ----

/// Directories skipped by the source indexer (build output, VCS, IDE metadata).
pub const IGNORED_DIRS: &[&str] =
    &[".git", ".svn", ".hg", "target", "build", "out", "node_modules", ".idea", ".gradle", ".vscode", "bin", ".codegraph"];

/// An open project folder.
pub struct Project {
    pub root: PathBuf,
    /// rel package path -> files (several modules may define the same class)
    pub sources: Arc<Mutex<HashMap<String, Vec<PathBuf>>>>,
    /// True while the background source index is still being built.
    pub indexing: Arc<std::sync::atomic::AtomicBool>,
    /// Cached directory listings for the file tree.
    children: HashMap<PathBuf, Vec<Entry>>,
    /// The folder is a linked git worktree (W1 of docs/WORKTREES.md): the
    /// title and the project switcher show its repository, branch and main checkout.
    pub worktree: Option<crate::git::Linked>,
}

/// One row of the file tree.
#[derive(Clone)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

impl Project {
    /// Open `root` and start indexing its sources on a background thread;
    /// `notify` is called once the index is ready.
    pub fn open(root: PathBuf, notify: impl Fn() + Send + 'static) -> Self {
        let sources = Arc::new(Mutex::new(HashMap::new()));
        let indexing = Arc::new(std::sync::atomic::AtomicBool::new(true));
        {
            let (root, sources, indexing) = (root.clone(), sources.clone(), indexing.clone());
            std::thread::spawn(move || {
                let mut map: HashMap<String, Vec<PathBuf>> = HashMap::new();
                walk(&root, 0, &mut |p| {
                    if is_jvm_source(p)
                        && let Some(rel) = rel_path_from_file(p) {
                            map.entry(rel).or_default().push(p.to_path_buf());
                        }
                });
                *sources.lock().unwrap() = map;
                indexing.store(false, std::sync::atomic::Ordering::Release);
                notify();
            });
        }
        let worktree = crate::git::linked_worktree(&root);
        Self { root, sources, indexing, children: HashMap::new(), worktree }
    }

    /// Entries of `dir`, directories first, then case-insensitive by name.
    /// Dotfiles are hidden except `.env`.
    pub fn children(&mut self, dir: &Path) -> &[Entry] {
        if !self.children.contains_key(dir) {
            let mut v: Vec<Entry> = std::fs::read_dir(dir)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| {
                            let path = e.path();
                            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
                            Entry { name: e.file_name().to_string_lossy().into_owned(), path, is_dir }
                        })
                        .filter(|e| !(e.name.starts_with('.') && e.name != ".env"))
                        .collect()
                })
                .unwrap_or_default();
            v.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
            self.children.insert(dir.to_path_buf(), v);
        }
        &self.children[dir]
    }

    /// Drop cached directory listings so the tree re-reads the disk.
    pub fn refresh(&mut self) {
        self.children.clear();
    }

    /// Resolve a debugger path like `com/acme/Foo.java` to a local file.
    pub fn resolve(&self, rel: &str) -> Option<PathBuf> {
        if let Some(v) = self.sources.lock().unwrap().get(rel) {
            // Prefer src/main over generated or test copies.
            return v
                .iter()
                .find(|p| p.components().zip(p.components().skip(1)).any(|(a, b)| a.as_os_str() == "src" && b.as_os_str() == "main"))
                .or_else(|| v.first())
                .cloned();
        }
        None
    }
}

// ---- Source indexing ----

/// Recursively visit every file under `dir`, skipping ignored/hidden directories.
fn walk(dir: &Path, depth: usize, f: &mut dyn FnMut(&Path)) {
    // Depth guard against symlink loops and pathological trees.
    if depth > 24 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if !IGNORED_DIRS.contains(&name.as_ref()) && !name.starts_with('.') {
                walk(&p, depth + 1, f);
            }
        } else if ft.is_file() {
            f(&p);
        }
    }
}

/// Extract `package a.b.c;` from Java/Kotlin source text. Skips leading block
/// comments (license headers) and gives up at the first import or class
/// declaration, since the package must come before them.
pub fn package_of(text: &str) -> Option<String> {
    // Clojure: `(ns acme.shop-core)` compiles to classes in package `acme`
    // (the last segment is the file), `-` written `_` as the compiler does.
    if let Some(ns) = clojure_ns(text) {
        let pkg = ns.rsplit_once('.').map(|(p, _)| p.replace('-', "_"));
        return pkg;
    }
    let mut in_comment = false;
    // Scala may chain clauses (`package acme` then `package shop` = acme.shop).
    let mut parts: Vec<String> = vec![];
    for line in text.lines().take(300) {
        let t = line.trim();
        if in_comment {
            if t.contains("*/") {
                in_comment = false;
            }
            continue;
        }
        if t.starts_with("/*") {
            in_comment = !t.contains("*/");
            continue;
        }
        if let Some(rest) = t.strip_prefix("package ") {
            // `package object x` (Scala) declares an object, not a package.
            if rest.starts_with("object ") {
                break;
            }
            let pkg = rest.trim_end_matches(['{', ';']).trim();
            parts.push(pkg.to_string());
            continue;
        }
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        break;
    }
    (!parts.is_empty()).then(|| parts.join("."))
}

/// The namespace a Clojure file declares: `(ns acme.core …)`.
fn clojure_ns(text: &str) -> Option<String> {
    for line in text.lines().take(300) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("(ns ") {
            let name: String = rest.trim().chars().take_while(|c| !c.is_whitespace() && *c != ')').collect();
            return (!name.is_empty()).then_some(name);
        }
        if !t.is_empty() && !t.starts_with(';') {
            return None;
        }
    }
    None
}

/// Sources the JVM debugger maps classes back to: their `SourceFile`
/// attribute names a file in a package folder, whatever the language.
pub const JVM_SOURCE_EXTS: &[&str] = &["java", "kt", "scala", "groovy", "clj", "cljc"];

/// True for a source file of a JVM language ([`JVM_SOURCE_EXTS`]).
pub fn is_jvm_source(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| JVM_SOURCE_EXTS.contains(&e))
}

/// `com/acme/Foo.java` for a source file (reads its package declaration).
pub fn rel_path_from_file(p: &Path) -> Option<String> {
    use std::io::Read;
    // The package declaration is near the top; reading 16 KiB keeps indexing fast.
    let mut buf = vec![0u8; 16 * 1024];
    let n = std::fs::File::open(p).ok()?.read(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf[..n]);
    let name = p.file_name()?.to_str()?;
    Some(rel_path(package_of(&text).as_deref(), name))
}

/// Join a package name and a file name into a package-relative path.
pub fn rel_path(pkg: Option<&str>, file_name: &str) -> String {
    match pkg {
        Some(p) if !p.is_empty() => format!("{}/{}", p.replace('.', "/"), file_name),
        _ => file_name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_parsing() {
        let src = "/*\n * License\n */\npackage com.acme.web;\n\nimport x.Y;\nclass A {}";
        assert_eq!(package_of(src).as_deref(), Some("com.acme.web"));
        assert_eq!(package_of("import a.B;\nclass A{}"), None);
        assert_eq!(rel_path(Some("com.acme"), "Foo.java"), "com/acme/Foo.java");
        // Scala: chained clauses; Groovy like Java without `;`; Clojure's ns.
        assert_eq!(package_of("// x\npackage acme\npackage shop\n\nobject Main").as_deref(), Some("acme.shop"));
        assert_eq!(package_of("package acme.shop\nclass Order {}").as_deref(), Some("acme.shop"));
        assert_eq!(package_of(";; shop\n(ns acme.shop-core\n  (:require [x]))").as_deref(), Some("acme"));
        assert_eq!(package_of("(ns core)"), None);
    }
}
