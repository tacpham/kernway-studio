//! Language Server Protocol client: the code intelligence of every language
//! that has a language server — Go to Declaration, Find Usages, Call
//! Hierarchy, Go to Implementation — the same keys and windows as SQL.
//!
//! * [`Client`] — one server process per (server, project root): JSON-RPC
//!   over stdio (`Content-Length` frames), a reader thread, requests answered
//!   through channels; documents synced as full text (`didOpen` / `didChange`).
//! * [`servers`] — which server serves which file (rust-analyzer, pyright,
//!   jdtls, csharp-ls, gopls, typescript-language-server), how to find it,
//!   and how kernway installs it in its own tools folder.
//!
//! Positions: LSP lines and characters are 0-based, characters in UTF-16
//! code units; [`utf16_col`] / [`char_col`] convert from / to the editor's
//! char columns.

pub mod servers;

use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A place in a file: 0-based line, char column (the editor's unit).
#[derive(Clone, Debug, PartialEq)]
pub struct Location {
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

/// A call hierarchy node (a function / method), kept whole to ask its callers / callees.
#[derive(Clone, Debug, PartialEq)]
pub struct CallItem {
    pub name: String,
    pub detail: String,
    pub kind: u32,
    pub loc: Location,
    /// The server's item, sent back as is.
    pub raw: J,
}

type Pending = Arc<Mutex<HashMap<u64, Sender<Result<J, String>>>>>;

/// A running language server.
pub struct Client {
    pub name: String,
    pub root: PathBuf,
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Pending,
    next: u64,
    /// URI → version of the text the server has.
    open: HashMap<String, (i32, u64)>,
    /// Server → client notifications (diagnostics, progress), for whoever wants them.
    pub notes: Receiver<J>,
    pub capabilities: J,
    /// Last lines the server wrote on stderr (shown when it fails).
    pub stderr: Arc<Mutex<Vec<String>>>,
    /// The server's program (symlinks followed) and when it was last
    /// built, as it was when started: a rebuild makes it outdated.
    binary: Option<(PathBuf, std::time::SystemTime)>,
}

fn frame(msg: &J) -> Vec<u8> {
    let body = serde_json::to_vec(msg).unwrap_or_default();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend(body);
    out
}

/// Read one `Content-Length` framed message.
fn read_msg(r: &mut impl BufRead) -> Option<J> {
    let mut len = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.strip_prefix("Content-Length:") {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut buf = vec![0; len?];
    r.read_exact(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

pub fn uri(p: &Path) -> String {
    let p = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let s = p.to_string_lossy().replace('\\', "/");
    let s = if s.starts_with('/') { s } else { format!("/{s}") };
    // Percent-encode what is not allowed in a URI path.
    let mut out = String::from("file://");
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The path of a `file:` URI: `file:///p`, `file://localhost/p`, and the short
/// `file:/p` some servers send (groovy-language-server: Java's `File.toURI()`).
pub fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file:")?;
    let rest = match rest.strip_prefix("//") {
        Some(r) => r.strip_prefix("localhost").unwrap_or(r),
        None => rest,
    };
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(&rest[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    let s = String::from_utf8_lossy(&out).into_owned();
    // file:///C:/x on Windows.
    let s = if cfg!(windows) { s.trim_start_matches('/').to_string() } else { s };
    Some(PathBuf::from(s))
}

/// Char column → UTF-16 column in `line`.
pub fn utf16_col(line: &str, col: usize) -> u32 {
    line.chars().take(col).map(|c| c.len_utf16() as u32).sum()
}

/// UTF-16 column → char column in `line`.
pub fn char_col(line: &str, u16col: u32) -> u32 {
    let mut n = 0u32;
    for (i, c) in line.chars().enumerate() {
        if n >= u16col {
            return i as u32;
        }
        n += c.len_utf16() as u32;
    }
    line.chars().count() as u32
}

fn line_of(path: &Path, line: u32, cache: &mut HashMap<PathBuf, Vec<String>>) -> String {
    let lines = cache.entry(path.to_path_buf()).or_insert_with(|| std::fs::read_to_string(path).map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default());
    lines.get(line as usize).cloned().unwrap_or_default()
}

/// An LSP `Location` / `LocationLink` → ours (columns as chars, read from the file).
pub fn location(v: &J, cache: &mut HashMap<PathBuf, Vec<String>>) -> Option<Location> {
    let (u, range) = if v.get("targetUri").is_some() {
        (v["targetUri"].as_str()?, v.get("targetSelectionRange").or(v.get("targetRange"))?)
    } else {
        (v["uri"].as_str()?, v.get("range")?)
    };
    let path = path_of(u)?;
    let p = |k: &str| (range[k]["line"].as_u64().unwrap_or(0) as u32, range[k]["character"].as_u64().unwrap_or(0) as u32);
    let (sl, sc) = p("start");
    let (el, ec) = p("end");
    let sc = char_col(&line_of(&path, sl, cache), sc);
    let ec = char_col(&line_of(&path, el, cache), ec);
    Some(Location { path, line: sl, col: sc, end_line: el, end_col: ec })
}

fn call_item(v: &J, cache: &mut HashMap<PathBuf, Vec<String>>) -> Option<CallItem> {
    let loc = location(&json!({ "uri": v["uri"], "range": v.get("selectionRange").unwrap_or(&v["range"]) }), cache)?;
    Some(CallItem {
        name: v["name"].as_str().unwrap_or("").to_string(),
        detail: v["detail"].as_str().unwrap_or("").to_string(),
        kind: v["kind"].as_u64().unwrap_or(0) as u32,
        loc,
        raw: v.clone(),
    })
}

/// A language id for `didOpen` from the file name.
pub fn language_id(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "py" | "pyi" => "python",
        "java" => "java",
        "cs" => "csharp",
        "go" => "go",
        "ts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "kt" | "kts" => "kotlin",
        "groovy" | "gradle" | "gvy" | "gy" | "gsh" => "groovy",
        "swift" => "swift",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => "cpp",
        "m" => "objective-c",
        "mm" => "objective-cpp",
        "s" | "asm" | "nasm" | "yasm" => "asm",
        _ => "plaintext",
    }
}

impl Client {
    /// Start `cmd args` in `root` and run the `initialize` handshake.
    pub fn start(name: &str, cmd: &Path, args: &[String], root: &Path, env: &[(String, String)], init_options: J) -> Result<Self, String> {
        // A Java server indexing a big project takes its time.
        Self::start_within(Duration::from_secs(60), name, cmd, args, root, env, init_options)
    }

    /// [`Self::start`], giving up when the server has not answered `initialize` in `wait`.
    pub fn start_within(wait: Duration, name: &str, cmd: &Path, args: &[String], root: &Path, env: &[(String, String)], init_options: J) -> Result<Self, String> {
        let mut c = studio_sys::process::command(cmd);
        c.args(args).current_dir(root).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, v) in env {
            c.env(k, v);
        }
        let mut child = c.spawn().map_err(|e| format!("{name}: cannot start {}: {e}", cmd.display()))?;
        let stdin = Arc::new(Mutex::new(child.stdin.take().ok_or("no stdin")?));
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr_pipe = child.stderr.take().ok_or("no stderr")?;
        let pending: Pending = Arc::default();
        let (note_tx, notes) = channel();
        let stderr: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let stderr = stderr.clone();
            std::thread::spawn(move || {
                for l in BufReader::new(stderr_pipe).lines().map_while(Result::ok) {
                    let mut s = stderr.lock().unwrap();
                    s.push(l);
                    let n = s.len();
                    if n > 200 {
                        s.drain(..n - 200);
                    }
                }
            });
        }
        {
            let pending = pending.clone();
            let stdin = stdin.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(stdout);
                while let Some(m) = read_msg(&mut r) {
                    match (m.get("id"), m.get("method")) {
                        // A response.
                        (Some(id), None) => {
                            if let Some(tx) = id.as_u64().and_then(|id| pending.lock().unwrap().remove(&id)) {
                                let res = match m.get("error") {
                                    Some(e) => Err(e["message"].as_str().unwrap_or("error").to_string()),
                                    None => Ok(m.get("result").cloned().unwrap_or(J::Null)),
                                };
                                let _ = tx.send(res);
                            }
                        }
                        // A request from the server (workspace/configuration, progress create…): answer simply.
                        (Some(id), Some(method)) => {
                            let result = match method.as_str().unwrap_or("") {
                                "workspace/configuration" => J::Array(m["params"]["items"].as_array().map(|v| v.iter().map(|_| J::Null).collect()).unwrap_or_default()),
                                // The editor applies it (it gets the request below).
                                "workspace/applyEdit" => json!({ "applied": true }),
                                _ => J::Null,
                            };
                            let reply = frame(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
                            let _ = stdin.lock().unwrap().write_all(&reply);
                            // The editor may act on it too (workspace/diagnostic/refresh: ask for problems again).
                            let _ = note_tx.send(m);
                        }
                        (None, Some(_)) => {
                            let _ = note_tx.send(m);
                        }
                        _ => {}
                    }
                }
                // The server ended: fail whatever waits.
                for (_, tx) in pending.lock().unwrap().drain() {
                    let _ = tx.send(Err("the language server stopped".into()));
                }
            });
        }
        let binary = program_path(cmd).and_then(|p| std::fs::metadata(&p).and_then(|m| m.modified()).ok().map(|t| (p, t)));
        let mut cl = Client { name: name.into(), root: root.to_path_buf(), child, stdin, pending, next: 1, open: HashMap::new(), notes, capabilities: J::Null, stderr, binary };
        let root_uri = uri(root);
        let params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri,
            "rootPath": root,
            "workspaceFolders": [{ "uri": root_uri, "name": root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default() }],
            "initializationOptions": init_options,
            "capabilities": {
                "general": { "positionEncodings": ["utf-16"] },
                "workspace": { "configuration": true, "workspaceFolders": true, "applyEdit": true, "workspaceEdit": { "documentChanges": true } },
                "textDocument": {
                    "synchronization": { "didSave": true },
                    "definition": { "linkSupport": true },
                    "declaration": { "linkSupport": true },
                    "implementation": { "linkSupport": true },
                    "typeDefinition": { "linkSupport": true },
                    "references": {},
                    "callHierarchy": {},
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "completion": {
                        "completionItem": { "snippetSupport": true, "documentationFormat": ["markdown", "plaintext"], "insertReplaceSupport": false },
                        "contextSupport": true,
                    },
                    "publishDiagnostics": { "relatedInformation": false, "versionSupport": false, "codeDescriptionSupport": true, "dataSupport": true },
                    // Quick fixes (Alt+Enter): CodeAction literals of every kind, resolved lazily.
                    "codeAction": {
                        "codeActionLiteralSupport": { "codeActionKind": { "valueSet": ["", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source", "source.organizeImports", "source.fixAll"] } },
                        "isPreferredSupport": true,
                        "disabledSupport": true,
                        "dataSupport": true,
                        "resolveSupport": { "properties": ["edit"] },
                    },
                    "diagnostic": { "dynamicRegistration": false, "relatedDocumentSupport": false },
                    "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                },
                "window": { "workDoneProgress": true },
            },
        });
        let rx = cl.send("initialize", params)?;
        let caps = rx.recv_timeout(wait).map_err(|_| cl.failure("initialize timed out"))??;
        cl.capabilities = caps["capabilities"].clone();
        cl.notify("initialized", json!({}))?;
        Ok(cl)
    }

    fn failure(&self, what: &str) -> String {
        let tail = self.stderr.lock().unwrap().iter().rev().take(5).cloned().collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
        if tail.is_empty() { format!("{}: {what}", self.name) } else { format!("{}: {what}\n{tail}", self.name) }
    }

    /// The server's last stderr lines (for error reports).
    pub fn stderr_tail(&self, n: usize) -> String {
        let s = self.stderr.lock().unwrap();
        s[s.len().saturating_sub(n)..].join("\n")
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// The server's program was rebuilt (or replaced) since it was started:
    /// the running server still holds the old code.
    pub fn outdated(&self) -> bool {
        self.binary.as_ref().is_some_and(|(p, t)| std::fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|now| now != *t))
    }

    /// Send a request; the answer arrives on the returned channel.
    pub fn send(&mut self, method: &str, params: J) -> Result<Receiver<Result<J, String>>, String> {
        let id = self.next;
        self.next += 1;
        let (tx, rx) = channel();
        self.pending.lock().unwrap().insert(id, tx);
        let msg = frame(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        self.stdin.lock().unwrap().write_all(&msg).map_err(|e| format!("{}: {e}", self.name))?;
        Ok(rx)
    }

    pub fn notify(&mut self, method: &str, params: J) -> Result<(), String> {
        let msg = frame(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
        self.stdin.lock().unwrap().write_all(&msg).map_err(|e| format!("{}: {e}", self.name))
    }

    /// Make the server see `text` as the content of `path` (open / change).
    /// `version`: the editor's text version (nothing sent when unchanged).
    pub fn sync(&mut self, path: &Path, text: &str, version: u64) -> Result<(), String> {
        let u = uri(path);
        match self.open.get(&u).copied() {
            Some((_, v)) if v == version => Ok(()),
            Some((n, _)) => {
                self.open.insert(u.clone(), (n + 1, version));
                self.notify("textDocument/didChange", json!({ "textDocument": { "uri": u, "version": n + 1 }, "contentChanges": [{ "text": text }] }))
            }
            None => {
                self.open.insert(u.clone(), (1, version));
                self.notify("textDocument/didOpen", json!({ "textDocument": { "uri": u, "languageId": language_id(path), "version": 1, "text": text } }))
            }
        }
    }

    /// Send the open text of `path` again as a change: some servers analyse a
    /// file only after a change (csharp-ls reports nothing for didOpen).
    pub fn touch(&mut self, path: &Path, text: &str) -> Result<(), String> {
        let u = uri(path);
        let Some((n, v)) = self.open.get(&u).copied() else { return Ok(()) };
        self.open.insert(u.clone(), (n + 1, v));
        self.notify("textDocument/didChange", json!({ "textDocument": { "uri": u, "version": n + 1 }, "contentChanges": [{ "text": text }] }))
    }

    pub fn close_doc(&mut self, path: &Path) {
        let u = uri(path);
        if self.open.remove(&u).is_some() {
            let _ = self.notify("textDocument/didClose", json!({ "textDocument": { "uri": u } }));
        }
    }

    pub fn shutdown(&mut self) {
        if let Ok(rx) = self.send("shutdown", J::Null) {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
        let _ = self.notify("exit", J::Null);
        std::thread::sleep(Duration::from_millis(50));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Where `cmd` is on disk: itself when it is a path, else found on `PATH`.
fn program_path(cmd: &Path) -> Option<PathBuf> {
    if cmd.components().count() > 1 {
        return Some(cmd.to_path_buf());
    }
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(cmd)).find(|p| p.is_file())
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `textDocument/position` params for a char position in `text`.
pub fn position_params(path: &Path, text: &str, line: usize, col: usize) -> J {
    let l = text.lines().nth(line).unwrap_or("");
    json!({ "textDocument": { "uri": uri(path) }, "position": { "line": line, "character": utf16_col(l, col) } })
}

/// `textDocument/formatting` params: 4 spaces (IntelliJ's), unless the
/// project's own settings say otherwise (servers read those themselves).
pub fn formatting_params(path: &Path) -> J {
    json!({
        "textDocument": { "uri": uri(path) },
        "options": { "tabSize": 4, "insertSpaces": true, "trimTrailingWhitespace": true, "insertFinalNewline": true, "trimFinalNewlines": true },
    })
}

/// `text` with a `TextEdit[]` answer applied (positions in UTF-16 units).
/// None when an edit is out of order or overlaps another.
pub fn apply_text_edits(text: &str, edits: &J) -> Option<String> {
    let Some(list) = edits.as_array() else { return Some(text.to_string()) };
    // Byte offset of each line start.
    let mut starts = vec![0usize];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let offset = |p: &J| -> Option<usize> {
        let line = p["line"].as_u64()? as usize;
        let ch = p["character"].as_u64()? as u32;
        let Some(&s) = starts.get(line) else { return Some(text.len()) };
        let end = starts.get(line + 1).map(|e| e - 1).unwrap_or(text.len());
        let l = &text[s..end];
        let l = l.strip_suffix('\r').unwrap_or(l);
        let mut n = 0u32;
        for (i, c) in l.char_indices() {
            if n >= ch {
                return Some(s + i);
            }
            n += c.len_utf16() as u32;
        }
        Some(s + l.len())
    };
    let mut v: Vec<(usize, usize, &str)> = vec![];
    for e in list {
        let a = offset(&e["range"]["start"])?;
        let b = offset(&e["range"]["end"])?;
        if b < a {
            return None;
        }
        v.push((a, b, e["newText"].as_str().unwrap_or("")));
    }
    // Stable: edits at the same position apply in the order given.
    v.sort_by_key(|e| (e.0, e.1));
    let mut out = String::with_capacity(text.len() + 64);
    let mut at = 0;
    for (a, b, t) in v {
        if a < at {
            return None;
        }
        out.push_str(&text[at..a]);
        out.push_str(t);
        at = b;
    }
    out.push_str(&text[at..]);
    Some(out)
}

/// Locations from a definition / references / implementation answer
/// (`Location`, `Location[]`, `LocationLink[]` or null).
pub fn locations(v: &J) -> Vec<Location> {
    let mut cache = HashMap::new();
    match v {
        J::Array(a) => a.iter().filter_map(|x| location(x, &mut cache)).collect(),
        J::Object(_) => location(v, &mut cache).into_iter().collect(),
        _ => vec![],
    }
}

/// Items of `textDocument/prepareCallHierarchy`.
pub fn call_items(v: &J) -> Vec<CallItem> {
    let mut cache = HashMap::new();
    v.as_array().map(|a| a.iter().filter_map(|x| call_item(x, &mut cache)).collect()).unwrap_or_default()
}

/// `callHierarchy/incomingCalls` (the `from` items) or `outgoingCalls` (`to`),
/// each with the lines of the calls.
pub fn calls(v: &J, incoming: bool) -> Vec<(CallItem, Vec<Location>)> {
    let mut cache = HashMap::new();
    let key = if incoming { "from" } else { "to" };
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    let item = call_item(&c[key], &mut cache)?;
                    // fromRanges are in the caller's file (incoming) / the current item's file (outgoing).
                    let ranges = c["fromRanges"].as_array().map(|rs| rs.iter().filter_map(|r| location(&json!({ "uri": if incoming { &c["from"]["uri"] } else { &J::Null }, "range": r }), &mut cache)).collect()).unwrap_or_default();
                    Some((item, ranges))
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A server whose program is rebuilt while it runs is seen as outdated
    /// (the editor restarts it then), one left alone is not; a stopped one
    /// is not alive.
    #[test]
    fn a_server_rebuilt_on_disk_is_outdated() {
        let dir = std::env::temp_dir().join(format!("kw-lsp-outdated-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let prog = dir.join("fake-lsp");
        // Answers `initialize`, then reads until its input closes.
        std::fs::write(
            &prog,
            "#!/bin/sh\nread -r h; read -r b; n=${h#Content-Length: }; n=${n%?}; dd bs=1 count=$n >/dev/null 2>&1\nbody='{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"capabilities\":{}}}'\nprintf 'Content-Length: %d\\r\\n\\r\\n%s' ${#body} \"$body\"\ncat >/dev/null\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut c = Client::start("fake", &prog, &[], &dir, &[], J::Null).expect("starts");
        assert!(c.alive() && !c.outdated(), "just started: current");
        let later = std::fs::metadata(&prog).unwrap().modified().unwrap() + Duration::from_secs(10);
        std::fs::File::options().write(true).open(&prog).unwrap().set_modified(later).unwrap();
        assert!(c.outdated(), "rebuilt on disk: outdated");
        let _ = c.child.kill();
        let _ = c.child.wait();
        assert!(!c.alive(), "stopped: not alive");
        drop(c);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_edits_apply_in_utf16_units() {
        let text = "fn  ä(){\n  x\n}";
        let edits = json!([
            { "range": { "start": { "line": 0, "character": 2 }, "end": { "line": 0, "character": 4 } }, "newText": " " },
            { "range": { "start": { "line": 0, "character": 5 }, "end": { "line": 0, "character": 7 } }, "newText": "() " },
            { "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 2 } }, "newText": "    " },
            { "range": { "start": { "line": 2, "character": 1 }, "end": { "line": 2, "character": 1 } }, "newText": "\n" },
        ]);
        assert_eq!(apply_text_edits(text, &edits).unwrap(), "fn ä() {\n    x\n}\n");
        assert_eq!(apply_text_edits(text, &J::Null).unwrap(), text, "null: nothing to change");
    }

    #[test]
    fn uris_and_columns() {
        let u = uri(Path::new("/tmp/a b/ü.rs"));
        assert!(u.starts_with("file:///"));
        assert!(u.contains("a%20b") && u.contains("%C3%BC"), "{u}");
        assert!(path_of(&u).unwrap().to_string_lossy().ends_with("a b/ü.rs"));
        if !cfg!(windows) {
            assert_eq!(path_of("file:/tmp/a%20b/X.groovy"), Some(PathBuf::from("/tmp/a b/X.groovy")));
            assert_eq!(path_of("file://localhost/tmp/x.rs"), Some(PathBuf::from("/tmp/x.rs")));
        }
        assert_eq!(path_of("untitled:Untitled-1"), None);
        // 😀 is two UTF-16 units.
        let l = "let 😀 = x;";
        assert_eq!(utf16_col(l, 5), 6);
        assert_eq!(char_col(l, 6), 5);
    }

    #[test]
    fn framing_round_trip() {
        let m = json!({ "jsonrpc": "2.0", "id": 1, "result": { "x": "é" } });
        let bytes = frame(&m);
        let mut r = BufReader::new(&bytes[..]);
        assert_eq!(read_msg(&mut r).unwrap(), m);
    }
}
