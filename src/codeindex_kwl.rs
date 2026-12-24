//! kernway-lang (`.kwl`, `.kwli`) files in the code index: their
//! declarations from kernway-lang's own compiler, `kwl lsp`
//! (`textDocument/documentSymbol`), so the index reads them exactly as the
//! compiler does — classes, interfaces, enums, `extend` blocks, functions,
//! methods, constructors, fields, constants — with their whole extent.
//!
//! One server per index update, started only when a `.kwl` file changed,
//! and stopped when the update ends. Each file is handed over on its own
//! under a scratch name in an empty folder outside the project: the server
//! re-checks every program it knows on each opened document, so giving it
//! the project folder (or the file's own path, inside a `kwl.toml`
//! project) would type-check the whole project once per file. Alone, a
//! file costs one parse and a check of that file; the outline itself is
//! parse-only, so the unresolved imports of a lone file change nothing in it.
//!
//! Without `kwl` (not built; not named by `KERNWAY_LSP_KWL`, by the person
//! for this project in kernway's config folder, or on PATH) or when it fails
//! (remembered: [`Fails`]), the file's names are read the generic way: kernway's
//! declaration table ([`STYLE`]: a keyword or a C-style `Type name(…) {`
//! head per line). Such files are marked in the index ([`GENERIC`]), the
//! index state says so, and they are read again once `kwl` is found.

use crate::lsp::Client;
use crate::outline::Sym;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime};
use std::time::Duration;

/// `files.lang` of a `.kwl` file whose names were read without `kwl`.
pub const GENERIC: &str = "Kernway (names only)";
/// `files.lang` of a `.kwl` file read by `kwl lsp`.
pub const EXACT: &str = "Kernway";

/// kernway-lang as the declaration table reads it (the fallback).
pub static STYLE: crate::langs::Style = crate::langs::Style {
    name: "kernway-lang",
    line: &["//"],
    block: Some(("/*", "*/")),
    decl: &["class", "interface", "enum", "extend", "const"],
    modifiers: &["public", "private", "protected", "internal", "static", "final", "abstract", "override", "async", "extern", "export"],
    shapes: &[crate::langs::Shape::CStyleFunction],
};

/// What went wrong with one `kwl` for one project, remembered (for the
/// life of the process) so that each code_search does not try it again:
/// keyed by the project, the program and the program's modification time —
/// a rebuilt `kwl` is tried again, and so is a changed file (it is read
/// again anyway); "Index now" forgets it ([`forget`]), and so do ten
/// minutes: a good `kwl` on a busy machine can answer too late once.
#[derive(Clone, Debug, Default)]
pub struct Fails {
    /// It did not start, or failed file after file: not started again.
    pub whole: Option<String>,
    /// Files (paths in the index) it failed on; the others were read.
    pub files: HashSet<String>,
    /// The last failure, for the index state.
    pub why: String,
    /// When it was remembered.
    at: Option<Instant>,
}

const TRY_AGAIN: Duration = Duration::from_secs(600);

type Key = (PathBuf, PathBuf, Option<SystemTime>);
static FAILS: Mutex<Option<HashMap<Key, Fails>>> = Mutex::new(None);

fn key(root: &Path, bin: &Path) -> Key {
    (root.to_path_buf(), bin.to_path_buf(), std::fs::metadata(bin).and_then(|m| m.modified()).ok())
}

/// The failures remembered for `bin` on the project at `root`.
pub fn fails(root: &Path, bin: &Path) -> Option<Fails> {
    FAILS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(&key(root, bin)).filter(|f| f.at.is_none_or(|t| t.elapsed() < TRY_AGAIN)).cloned()
}

/// Forget the failures on `root` (the person asked to index again).
pub fn forget(root: &Path) {
    if let Some(m) = FAILS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.retain(|k, _| k.0 != root);
    }
}

/// Failing on this many files one after the other: `kwl` is not restarted.
const GIVE_UP_AFTER: usize = 2;

/// Where the declarations of the `.kwl` files of one update come from.
pub struct Kwl {
    root: PathBuf,
    /// `kwl`, as found (None: not found).
    bin: Option<PathBuf>,
    client: Option<Client>,
    /// An empty folder of our own: the server's workspace root, and where
    /// each file's scratch name lives (no file is written there).
    scratch: PathBuf,
    started: bool,
    next: u64,
    /// Files failed on one after the other (a success sets it back to 0).
    in_a_row: usize,
    fails: Fails,
    /// Files read by `kwl` this time (no longer failures).
    read: HashSet<String>,
    /// Why `kwl` is not used for some files (not found, failed).
    pub why_not: Option<String>,
}

/// How long `kwl` may take to start, and to outline one file (it takes
/// milliseconds): a search waits for this, so one that hangs is given up on.
const ANSWER: Duration = Duration::from_secs(if cfg!(test) { 60 } else { 5 });

impl Kwl {
    /// `bin`: the `kwl` program for the project at `root` ([`Self::found_in`]
    /// in real use; a test gives its own, or None for the fallback). A `kwl`
    /// that failed as a whole before ([`fails`]) is not started again.
    pub fn new(root: &Path, bin: Option<PathBuf>) -> Self {
        let fails = bin.as_deref().and_then(|b| fails(root, b)).unwrap_or_default();
        let why_not = match (&bin, &fails.whole) {
            (None, _) => Some(crate::lsp::servers::Server::Kwl.install_note()),
            (Some(_), Some(w)) => Some(w.clone()),
            _ => None,
        };
        let started = fails.whole.is_some();
        let scratch = std::env::temp_dir().join(format!("kernway-kwl-index-{}-{:x}", std::process::id(), SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
        Kwl { root: root.to_path_buf(), bin, client: None, scratch, started, next: 0, in_a_row: 0, fails, read: HashSet::new(), why_not }
    }

    /// The real `kwl` for the project at `root`: `KERNWAY_LSP_KWL`, the
    /// person's path for this project (config folder), kernway's tools or
    /// PATH — the one the editor's language server uses too.
    pub fn found_in(root: &Path) -> Option<PathBuf> {
        crate::lsp::servers::Server::Kwl.find_in(root)
    }

    fn client(&mut self) -> Option<&mut Client> {
        if !self.started {
            self.started = true;
            if let Some(bin) = self.bin.clone() {
                let r = std::fs::create_dir_all(&self.scratch).map_err(|e| format!("{}: {e}", self.scratch.display())).and_then(|_| Client::start_within(ANSWER, "kwl", &bin, &["lsp".to_string()], &self.scratch, &[], serde_json::Value::Null));
                match r {
                    Ok(c) => self.client = Some(c),
                    Err(e) => {
                        let w = format!("kwl was found ({}) but `kwl lsp` did not start: {}.", bin.display(), e.lines().next().unwrap_or(""));
                        self.fails.whole = Some(w.clone());
                        self.fails.why = w.clone();
                        self.why_not = Some(w);
                    }
                }
            }
        }
        self.client.as_mut()
    }

    /// The declarations of the kernway-lang file `rel` (its path in the
    /// index), and whether `kwl` read them (false: the generic table did).
    /// Lines are 0-based, as in [`Sym`].
    pub fn symbols(&mut self, rel: &str, text: &str) -> (Vec<Sym>, bool) {
        if let Some(s) = self.exact(rel, text) {
            self.read.insert(rel.to_string());
            return (s, true);
        }
        (generic(text), false)
    }

    fn exact(&mut self, rel: &str, text: &str) -> Option<Vec<Sym>> {
        self.next += 1;
        let path = self.scratch.join(format!("f{}.kwl", self.next));
        let client = self.client()?;
        let asked = client.sync(&path, text, 1).and_then(|_| client.send("textDocument/documentSymbol", json!({ "textDocument": { "uri": crate::lsp::uri(&path) } })));
        let answer = asked.and_then(|rx| rx.recv_timeout(ANSWER).map_err(|_| "no answer in 5 s".to_string()).and_then(|r| r));
        client.close_doc(&path);
        // The diagnostics it published for the lone file are of no use here.
        while client.notes.try_recv().is_ok() {}
        match answer {
            Ok(v) => {
                self.in_a_row = 0;
                Some(from_lsp(&v))
            }
            Err(e) => {
                // This file stopped or stuck it: a fresh server for the next
                // one, unless it fails one file after the other.
                if let Some(mut c) = self.client.take() {
                    c.shutdown();
                }
                self.in_a_row += 1;
                let w = format!("kwl ({}) failed on {rel}: {e}.", self.bin.as_deref().map(|b| b.display().to_string()).unwrap_or_default());
                self.fails.files.insert(rel.to_string());
                self.fails.why = w.clone();
                if self.in_a_row >= GIVE_UP_AFTER {
                    self.fails.whole = Some(format!("{w} It failed on {GIVE_UP_AFTER} files in a row, so it is not started again."));
                } else {
                    self.started = false;
                }
                self.why_not = Some(self.fails.whole.clone().unwrap_or(w));
                None
            }
        }
    }

    /// Remember what failed (and forget what was read this time).
    fn remember(&mut self) {
        let Some(bin) = &self.bin else { return };
        let k = key(&self.root, bin);
        let mut g = FAILS.lock().unwrap_or_else(|e| e.into_inner());
        let m = g.get_or_insert_with(HashMap::new);
        let mut f = std::mem::take(&mut self.fails);
        f.files.retain(|p| !self.read.contains(p));
        if f.whole.is_none() && f.files.is_empty() {
            m.remove(&k);
        } else {
            // A failure known already keeps its time.
            f.at = f.at.or_else(|| Some(Instant::now()));
            m.insert(k, f);
        }
    }
}

impl Drop for Kwl {
    fn drop(&mut self) {
        self.remember();
        if let Some(mut c) = self.client.take() {
            c.shutdown();
        }
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

/// A `documentSymbol` answer of `kwl lsp` as the index's symbols: an
/// `extend Point` block is stored under the name it extends (`Point`, kind
/// `extension`), so the type's methods added there are found with it.
pub fn from_lsp(v: &serde_json::Value) -> Vec<Sym> {
    let mut syms = crate::outline::from_lsp(v);
    for s in &mut syms {
        if let Some(target) = s.name.strip_prefix("extend ") {
            let base: String = target.trim().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !base.is_empty() {
                s.name = base;
                s.kind = "extension";
            }
        }
    }
    syms.retain(|s| !s.name.is_empty());
    syms
}

/// The names of a kernway-lang file the generic way: the declaration table,
/// after taking the annotations (`@json`, `@test("…")`) off each line.
pub fn generic(text: &str) -> Vec<Sym> {
    let plain: Vec<String> = text.lines().map(strip_annotations).collect();
    let mut syms = crate::langs::symbols(&plain.join("\n"), &STYLE);
    // The table calls what it does not know a function: `extend` and `const` are not.
    for s in &mut syms {
        let head = plain[s.line].trim_start();
        let head = STYLE.modifiers.iter().fold(head, |h, m| h.strip_prefix(m).map(str::trim_start).unwrap_or(h));
        if head.starts_with("extend ") {
            s.kind = "extension";
        } else if head.starts_with("const ") {
            s.kind = "constant";
        }
    }
    syms
}

/// `  @json @tag("x") class A {` → `  class A {` (indentation kept).
fn strip_annotations(line: &str) -> String {
    let ind = line.len() - line.trim_start().len();
    let mut rest = &line[ind..];
    while let Some(r) = rest.strip_prefix('@') {
        let name = r.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).unwrap_or(r.len());
        if name == 0 {
            break;
        }
        let mut r = &r[name..];
        if r.starts_with('(') {
            let Some(close) = r.find(')') else { break };
            r = &r[close + 1..];
        }
        rest = r.trim_start();
    }
    format!("{}{rest}", &line[..ind])
}

