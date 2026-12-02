//! Reformat Code (⌥⌘L / Ctrl+Alt+L, editor right-click) for every language.
//!
//! The formatter is picked per file, best first:
//!
//! 1. kernway's own for JSON, XML and SQL (`src/format.rs`), at once;
//! 2. the language's command-line formatter when it is installed (prettier,
//!    ruff / black, gofmt, rustfmt, clang-format, shfmt… — `format::external`),
//!    on a worker thread: it reads the project's own settings;
//! 3. the file's language server (`textDocument/formatting`), started if
//!    needed — Java (jdtls), C# , Kotlin, Swift, Go, TypeScript…;
//! 4. kernway's own for CSS / SCSS / Less when prettier is not there, and
//!    for Groovy / Gradle (groovy-language-server does not format).
//!
//! Unsaved edits are formatted, not the file on disk. The result replaces
//! only the part that changed, as one undo step (⌘Z). If the text changes
//! while a formatter runs, its answer is dropped.

use crate::app::App;
use super::code_nav::Ask;
use crate::format::{self, Builtin};
use crate::lsp::servers::Server;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

/// A formatter at work on a tab's text.
struct Job {
    path: PathBuf,
    version: u64,
    via: String,
    rx: Receiver<Result<String, Option<String>>>,
}

#[derive(Default)]
pub(in crate::app) struct Reformat {
    job: Option<Job>,
}

impl App {
    /// Reformat Code on the active tab.
    pub(in crate::app) fn reformat_active(&mut self) {
        let Some(t) = self.tabs.get(self.active) else { return };
        let Some(path) = t.path.clone() else {
            self.status = "Reformat Code: save the file first".into();
            return;
        };
        let Some(text) = t.doc.rope().map(|r| r.to_string()) else {
            self.status = "Reformat Code: large files are not formatted".into();
            return;
        };
        let version = t.doc.version;
        let project = self.project.as_ref().map(|p| p.root.clone());
        let own = format::builtin(&path);
        // 1. kernway's own (SQL: the dialect of the file's connection).
        if let Some(b @ (Builtin::Json | Builtin::Xml | Builtin::Sql)) = own {
            let dialect = if b == Builtin::Sql { crate::module::services::db::dialect(self, &path, &text) } else { Default::default() };
            self.reformat_spawn(path, version, String::new(), move || format::run_builtin(b, &text, dialect).map_err(Some));
            return;
        }
        // 2. the language's own formatter.
        if let Ok(tool) = format::external::available(&path, project.as_deref()) {
            let root = project.clone();
            let p = path.clone();
            self.reformat_spawn(path, version, tool, move || format::external::format(&p, &text, root.as_deref()));
            return;
        }
        // 3. the language server.
        if let Some(server) = Server::for_path(&path)
            && server.installed()
        {
            self.nav_ask(Ask::Format { path, version });
            return;
        }
        // 4. kernway's own CSS / Groovy.
        if let Some(b @ (Builtin::Css | Builtin::Groovy)) = own {
            self.reformat_spawn(path, version, String::new(), move || format::run_builtin(b, &text, Default::default()).map_err(Some));
            return;
        }
        let what = path.extension().and_then(|e| e.to_str()).map(|e| format!(".{e} files")).unwrap_or_else(|| "this file".into());
        self.status = match (format::external::available(&path, project.as_deref()), Server::for_path(&path)) {
            (Err(tools), Some(s)) if !tools.is_empty() => format!("Reformat Code: no formatter for {what} — install {tools} or {}", s.name()),
            (Err(tools), _) if !tools.is_empty() => format!("Reformat Code: no formatter for {what} — install {tools}"),
            (_, Some(s)) => format!("Reformat Code: no formatter for {what} — install {}", s.name()),
            _ => format!("Reformat Code: no formatter for {what}"),
        };
    }

    /// Format on a worker thread (big files take a second; the UI keeps going).
    fn reformat_spawn(&mut self, path: PathBuf, version: u64, via: String, f: impl FnOnce() -> Result<String, Option<String>> + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
        self.status = if via.is_empty() { "Reformatting…".into() } else { format!("Reformatting with {via}…") };
        self.reformat.job = Some(Job { path, version, via, rx });
    }

    /// A worker formatter finished (every frame).
    pub(in crate::app) fn reformat_poll(&mut self) {
        let Some(j) = &self.reformat.job else { return };
        let Ok(r) = j.rx.try_recv() else { return };
        let j = self.reformat.job.take().expect("checked");
        self.reformat_done(&j.path, j.version, r, &j.via);
    }

    /// The language server's `TextEdit[]` answer.
    pub(in crate::app) fn reformat_lsp_answer(&mut self, path: &Path, version: u64, server: &str, r: Result<serde_json::Value, String>) {
        let Some(t) = self.tabs.iter().find(|t| t.path.as_deref() == Some(path)) else { return };
        // A server that does not format (groovy-language-server): kernway's own.
        if r.is_err()
            && let Some(b @ (Builtin::Css | Builtin::Groovy)) = format::builtin(path)
            && let Some(text) = t.doc.rope().map(|r| r.to_string())
        {
            self.reformat_spawn(path.to_path_buf(), version, String::new(), move || format::run_builtin(b, &text, Default::default()).map_err(Some));
            return;
        }
        let r = match r {
            Ok(edits) => t
                .doc
                .rope()
                .map(|r| r.to_string())
                .and_then(|text| crate::lsp::apply_text_edits(&text, &edits))
                .ok_or_else(|| Some(format!("{server}: edits that do not fit the file"))),
            Err(e) => Err(Some(e)),
        };
        self.reformat_done(path, version, r, server);
    }

    /// Put a formatter's result into the tab (if its text is still the one formatted).
    fn reformat_done(&mut self, path: &Path, version: u64, r: Result<String, Option<String>>, via: &str) {
        let Some(i) = self.tabs.iter().position(|t| t.path.as_deref() == Some(path)) else { return };
        let new = match r {
            Ok(s) => s,
            Err(e) => {
                self.status = format!("Reformat Code: {}", e.unwrap_or_else(|| "no formatter".into()));
                return;
            }
        };
        let t = &mut self.tabs[i];
        if t.doc.version != version {
            self.status = "Reformat Code: the text changed meanwhile — run it again".into();
            return;
        }
        let Some(old) = t.doc.rope().map(|r| r.to_string()) else { return };
        let by = if via.is_empty() { String::new() } else { format!(" with {via}") };
        if new == old {
            self.status = format!("Already formatted{by}");
            return;
        }
        // Replace only what changed: the caret and scroll stay put. Compared
        // as bytes (a char vector of a 40 MB file is hundreds of MB).
        let (o, n) = (old.as_bytes(), new.as_bytes());
        let mut pre = o.iter().zip(n).take_while(|(a, b)| a == b).count();
        while !old.is_char_boundary(pre) || !new.is_char_boundary(pre) {
            pre -= 1;
        }
        let max_suf = (o.len() - pre).min(n.len() - pre);
        let mut suf = o.iter().rev().zip(n.iter().rev()).take(max_suf).take_while(|(a, b)| a == b).count();
        while !old.is_char_boundary(o.len() - suf) || !new.is_char_boundary(n.len() - suf) {
            suf -= 1;
        }
        let Some(rope) = t.doc.rope() else { return };
        let (from, to) = (rope.byte_to_char(pre), rope.byte_to_char(o.len() - suf));
        let first = rope.byte_to_line(pre);
        let cursor = t.ed.cursor;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        t.doc.checkpoint(0, now, cursor);
        t.doc.remove(from, to);
        t.doc.insert(from, &new[pre..n.len() - suf]);
        t.ed.invalidate_from(first);
        let line = cursor.0.min(t.doc.line_count().saturating_sub(1));
        t.ed.cursor = (line, cursor.1.min(t.doc.line_len(line)));
        t.ed.anchor = None;
        // Back to typing (⌘Z undoes it at once).
        t.ed.request_focus = true;
        self.status = format!("Reformatted{by} ({} lines)", t.doc.line_count());
    }

    /// A formatter is still at work (tests wait on it).
    pub fn reformat_busy_for_test(&self) -> bool {
        self.reformat.job.is_some() || self.nav_formatting()
    }
}
