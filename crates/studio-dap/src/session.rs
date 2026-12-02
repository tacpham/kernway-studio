//! The one and only debugger client. Language-agnostic: it talks DAP to any
//! adapter through a [`Transport`] and turns it into UI [`Update`]s.
//!
//! Smoothness strategy (applies to every language):
//! * fully asynchronous — no request ever blocks the UI thread or this loop;
//! * stack traces are paged (`startFrame`/`levels`), more frames on demand;
//! * indexed children are paged (`start`/`count`), grouped by the UI;
//! * every stop bumps an *epoch*; late responses from an older stop are
//!   dropped, so holding F8 never queues up stale work;
//! * on stop we pipeline stackTrace → scopes → variables of the top frame
//!   without waiting for the UI; `expensive` scopes are never auto-loaded.

use super::config::DebugConfig;
use super::transport::{self, AdapterSpec, Incoming, Transport};
use super::wire;
use serde_json::{Value as J, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

pub const FRAME_PAGE: i64 = 20;
pub const CHILD_PAGE: i64 = 100;

#[derive(Clone, Debug)]
pub struct FrameView {
    pub id: i64,
    pub name: String,
    pub source_name: String,
    pub path: Option<PathBuf>,
    pub line: i64,
    /// Library / no-source frame (shown dimmed).
    pub subtle: bool,
}

#[derive(Clone, Debug)]
pub struct VarNode {
    pub name: String,
    pub value: String,
    pub type_name: String,
    /// > 0 when expandable.
    pub var_ref: i64,
    /// Number of indexed children (arrays/lists) — enables paging.
    pub indexed: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct ExceptionFilter {
    pub id: String,
    pub label: String,
    pub default: bool,
    pub supports_condition: bool,
    pub condition_hint: String,
}

/// One DAP `SourceBreakpoint` plus kernway's id for it. Disabled breakpoints
/// are simply not sent (IntelliJ / VS Code behaviour).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceBp {
    pub id: u64,
    /// 1-based
    pub line: u32,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    pub log_message: Option<String>,
}

impl SourceBp {
    pub fn at(id: u64, line: u32) -> Self {
        Self { id, line, ..Default::default() }
    }
    fn to_dap(&self) -> J {
        let mut j = json!({ "line": self.line });
        for (k, v) in [("condition", &self.condition), ("hitCondition", &self.hit_condition), ("logMessage", &self.log_message)] {
            if let Some(v) = v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                j[k] = json!(v);
            }
        }
        j
    }
}

#[derive(Clone)]
pub enum Command {
    /// Full set of (enabled) breakpoints for one file.
    SetBreakpoints { path: PathBuf, bps: Vec<SourceBp> },
    /// (filter id, optional condition)
    SetExceptionFilters(Vec<(String, Option<String>)>),
    Continue,
    StepOver,
    StepInto,
    StepOut,
    Pause,
    SelectFrame(usize),
    LoadMoreFrames,
    Expand { node: u64, var_ref: i64, start: Option<i64>, count: Option<i64> },
    /// Evaluate an expression in loaded frame `frame` (index; `None` = top
    /// frame, or no frame at all when not paused). Answered by `Update::Evaluated`.
    Evaluate { id: u64, expr: String, frame: Option<usize>, context: String },
    /// Any DAP request, verbatim (`disassemble`, `readMemory`, `setVariable`,
    /// `modules`, `goto`…): the escape hatch that makes every adapter
    /// capability scriptable. Answered by `Update::RawResponse`.
    Raw { id: u64, command: String, args: J },
    /// Replace the smart-log probe points.
    SetProbes(Vec<J>),
    Disconnect,
}

pub enum Update {
    Output { category: String, text: String },
    Capabilities { exception_filters: Vec<ExceptionFilter> },
    Running,
    Disconnected(String),
    BreakpointVerified { id: u64, verified: bool, line: Option<u32>, message: Option<String> },
    Paused { thread_id: i64, thread: String, reason: String, frames: Vec<FrameView>, total: Option<usize> },
    MoreFrames { frames: Vec<FrameView>, total: Option<usize> },
    ThreadName { id: i64, name: String },
    Variables { frame: usize, vars: Vec<VarNode> },
    Children { node: u64, children: Vec<VarNode> },
    Resumed,
    /// Result of `Command::Evaluate`: the value (expandable via `var_ref`) or an error.
    Evaluated { id: u64, result: Result<VarNode, String> },
    /// Response to `Command::Raw`: `success` and the DAP `body` (or error text).
    RawResponse { id: u64, ok: bool, body: J },
    /// A smart-log event (SQL, HTTP…) captured by a probe.
    Probe(J),
    /// The adapter asked for a child session (`startDebugging`, e.g.
    /// js-debug for each Node process): connect again to `endpoint` and
    /// `request` (launch / attach) with `configuration`.
    StartChild { request: String, configuration: J, endpoint: (String, u16) },
}

/// A step run on the session thread before the adapter starts (build the
/// program, install the debugger…). It reports progress lines through the
/// callback; an `Err` ends the session with that message.
pub type Prep = Box<dyn FnOnce(&dyn Fn(String)) -> Result<(), String> + Send>;

/// Prep step: run a shell command in `cwd`, streaming its output.
pub fn shell_prep(cmd: String, cwd: PathBuf) -> Prep {
    Box::new(move |log: &dyn Fn(String)| {
        use std::io::BufRead;
        log(format!("$ {cmd}"));
        let mut child = studio_sys::process::shell_command(&cmd)
            .current_dir(&cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot run `{cmd}`: {e}"))?;
        let err = child.stderr.take().map(|e| std::thread::spawn(move || std::io::BufReader::new(e).lines().map_while(Result::ok).collect::<Vec<_>>()));
        if let Some(out) = child.stdout.take() {
            for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                log(l);
            }
        }
        for l in err.and_then(|h| h.join().ok()).unwrap_or_default() {
            log(l);
        }
        let st = child.wait().map_err(|e| e.to_string())?;
        if st.success() { Ok(()) } else { Err(format!("build failed ({st}) — see the console; the debugger was not started")) }
    })
}

pub struct StartOptions {
    /// Configuration with variables substituted and provider defaults applied.
    pub config: DebugConfig,
    pub spec: AdapterSpec,
    pub breakpoints: Vec<(PathBuf, Vec<SourceBp>)>,
    /// `None` = adapter defaults.
    pub exception_filters: Option<Vec<(String, Option<String>)>>,
    /// Smart-log probe points (`crate::probes::flatten`), sent to adapters that
    /// advertise `supportsKernwayProbes`.
    pub probes: Vec<J>,
    /// Steps before the adapter starts (build, debugger install), in order.
    pub prepare: Vec<Prep>,
}

enum Msg {
    Cmd(Command),
    In(Incoming),
}

/// Cheap to clone: every clone sends to the same session. When the last
/// clone is dropped the session disconnects (terminating a launched program),
/// so a forgotten session can never leave a server running.
#[derive(Clone)]
pub struct DebugHandle {
    inner: std::sync::Arc<HandleInner>,
}

struct HandleInner {
    tx: Sender<Msg>,
}

impl Drop for HandleInner {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Cmd(Command::Disconnect));
    }
}

impl DebugHandle {
    pub fn send(&self, c: Command) {
        let _ = self.inner.tx.send(Msg::Cmd(c));
    }
}

pub fn start(opts: StartOptions, updates: Sender<Update>, notify: impl Fn() + Send + Sync + 'static) -> DebugHandle {
    let (tx, rx) = mpsc::channel::<Msg>();
    let in_tx = tx.clone();
    std::thread::Builder::new()
        .name("dap-client".into())
        .spawn(move || {
            let out = Out { tx: updates, notify: Box::new(notify) };
            let mut opts = opts;
            for step in std::mem::take(&mut opts.prepare) {
                let log = |l: String| out.send(Update::Output { category: "console".into(), text: l });
                if let Err(e) = step(&log) {
                    out.send(Update::Disconnected(e));
                    return;
                }
            }
            let t = match transport::open(&opts.spec, move |m| {
                let _ = in_tx.send(Msg::In(m));
            }) {
                Ok(t) => t,
                Err(e) => {
                    out.send(Update::Disconnected(format!("{e:#}")));
                    return;
                }
            };
            out.send(Update::Output { category: "console".into(), text: format!("Debug adapter: {}", opts.spec.describe()) });
            let mut s = Session::new(t, out, opts);
            s.run(rx);
        })
        .expect("spawn dap client");
    DebugHandle { inner: std::sync::Arc::new(HandleInner { tx }) }
}

struct Out {
    tx: Sender<Update>,
    notify: Box<dyn Fn() + Send>,
}

impl Out {
    fn send(&self, u: Update) {
        let _ = self.tx.send(u);
        (self.notify)();
    }
}

enum Pending {
    Initialize,
    Start,
    SetBreakpoints { ids: Vec<u64>, conds: Vec<Option<String>> },
    /// Nim: a stop at a breakpoint with a condition kernway checks — its
    /// frame, then its scopes, its variables (for the names), the condition.
    CondStack { thread: i64, cond: String, reason: String },
    CondScopes { thread: i64, cond: String, reason: String, frame_id: i64 },
    CondVars { thread: i64, cond: String, reason: String, frame_id: i64 },
    CondEval { thread: i64, reason: String },
    Ignore,
    Threads,
    Stack { epoch: u64, first: bool },
    Scopes { epoch: u64, frame: usize },
    Vars { epoch: u64, frame: usize, extra: Vec<VarNode> },
    /// Register sets of an assembly frame: the first (general purpose) is
    /// shown flat, like locals; the others stay expandable.
    RegSets { epoch: u64, frame: usize, extra: Vec<VarNode> },
    Children { epoch: u64, node: u64 },
    /// A .NET `List<T>`'s elements (its `_items` array, `_size` long): the
    /// list's children, as Java's and Python's lists show.
    NetList { epoch: u64, node: u64, size: usize },
    /// A .NET `Dictionary<K,V>`'s entries (`_entries`), then each entry's
    /// key and value: the children become `key → value` rows.
    NetDictEntries { epoch: u64, node: u64, size: usize },
    NetDictEntry { epoch: u64, node: u64, idx: usize },
    /// A .NET array among a frame's variables: its first elements, for its
    /// value (`{int[3]}` → `[4, 5, 6]`), before the variables are shown.
    NetArrayPreview { epoch: u64, frame: usize, idx: usize },
    /// A .NET List / Dictionary among a frame's variables: its fields, then
    /// its elements (or entries, then each entry), for its value.
    NetPreviewFields { epoch: u64, frame: usize, idx: usize },
    NetPreviewItems { epoch: u64, frame: usize, idx: usize, size: usize },
    NetPreviewEntries { epoch: u64, frame: usize, idx: usize, size: usize },
    NetPreviewEntry { epoch: u64, frame: usize, idx: usize, i: usize },
    /// A .NET object shown as `{Type}`: its ToString() (a record's
    /// properties, a DateTime, a tuple), as Visual Studio shows it.
    NetToString { epoch: u64, frame: usize, idx: usize },
    /// An Objective-C object LLDB shows as its address: its `description`.
    ObjcDescription { epoch: u64, frame: usize, idx: usize },
    /// A List's elements shown as `{Order}`: each element's ToString().
    NetItemToString { epoch: u64, frame: usize, idx: usize, i: usize },
    Eval { id: u64 },
    Raw { id: u64 },
    Disconnect,
}

/// A Dictionary's preview being read: (its pairs so far, entries still to
/// come, its count).
type DictPreview = (Vec<Option<(String, String)>>, usize, usize);

struct Session {
    t: Box<dyn Transport>,
    out: Out,
    seq: i64,
    pending: HashMap<i64, Pending>,
    caps: J,
    config: DebugConfig,
    /// The entry stop of `kernway.continueEntry` was passed.
    entry_continued: bool,
    bps: HashMap<PathBuf, Vec<SourceBp>>,
    adapter_bp: HashMap<i64, u64>,
    exception_filters: Option<Vec<(String, Option<String>)>>,
    probes: Vec<J>,
    configured: bool,
    epoch: u64,
    /// Threads currently stopped, in arrival order; the first is shown.
    stopped: Vec<(i64, String)>,
    frames: Vec<FrameView>,
    total_frames: Option<usize>,
    loading_more: bool,
    thread_names: HashMap<i64, String>,
    pause_after_threads: bool,
    done: Option<String>,
    /// Dictionaries being read entry by entry: node → (rows so far, still to come).
    net_dicts: HashMap<u64, (Vec<Option<VarNode>>, usize)>,
    /// A frame's variables held until their arrays' previews arrive: (frame, vars, still to come).
    net_previews: Option<(usize, Vec<VarNode>, usize)>,
    /// Nim: each frame's names as written (`count`) → as compiled (`count_1`).
    nim_names: HashMap<usize, HashMap<String, String>>,
    /// Nim: breakpoint conditions kernway checks itself (LLDB would not know
    /// `i`, only `i_1`), by the adapter's breakpoint id.
    nim_conds: HashMap<i64, String>,
    /// A Dictionary's entries being read for its preview: var index → (pairs, still to come, count).
    net_preview_dicts: HashMap<usize, DictPreview>,
    /// A List's elements being turned into text: var index → (elements, still to come, count).
    net_preview_items: HashMap<usize, (Vec<String>, usize, usize)>,
}

fn parse_frame(f: &J) -> FrameView {
    let src = &f["source"];
    let path = src["path"].as_str().filter(|p| !p.is_empty()).map(PathBuf::from);
    // Some adapters (js-debug) send the whole path as the name: keep the file name.
    let source_name = src["name"]
        .as_str()
        .map(|n| n.rsplit(['/', '\\']).next().unwrap_or(n).to_string())
        .or_else(|| path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let subtle = matches!(f["presentationHint"].as_str(), Some("subtle") | Some("label"))
        || src["presentationHint"] == "deemphasize"
        || path.is_none();
    FrameView {
        id: f["id"].as_i64().unwrap_or(0),
        name: f["name"].as_str().unwrap_or("?").to_string(),
        source_name,
        path,
        line: f["line"].as_i64().unwrap_or(0),
        subtle,
    }
}

/// A value as Java's debugger shows it. LLDB adds its own decoration:
/// Swift `Bool` reads `0 false` / `1 true` (raw byte + summary), and an
/// evaluated expression reads `(Int) $R0 = 10800` (type and result variable).
fn clean_value(v: &str) -> String {
    let v = v.trim_end();
    // `(Type) $R12 = value` → `value`
    if v.starts_with('(')
        && let Some((head, rest)) = v.split_once(" = ")
        && head.rsplit_once(' ').is_some_and(|(_, r)| r.starts_with('$') && r[1..].chars().all(|c| c.is_ascii_alphanumeric()))
    {
        return clean_value(rest);
    }
    // `0 false` / `1 true` → `false` / `true`
    if let Some((n, word)) = v.split_once(' ')
        && n.chars().all(|c| c.is_ascii_digit())
        && !n.is_empty()
        && matches!(word, "true" | "false")
    {
        return word.to_string();
    }
    if let Some(g) = go_value(v) {
        return g;
    }
    v.to_string()
}

/// Delve's collections in the words every language uses here (as Java's
/// `[10, 20, 30]  size = 3`, C#'s `Count = 3`), with Go's own word, `len`:
/// `[]int len: 3, cap: 3, [10,20,30]` → `[10, 20, 30]  len = 3`;
/// `[3]int [4,5,6]` → `[4, 5, 6]`; `map[string]int ["tea": 4, ]` →
/// `{"tea": 4}  len = 1`. Delve's shapes are its own, so other debuggers'
/// values never match. None: not one of them.
fn go_value(v: &str) -> Option<String> {
    let list = |body: &str| split_top(body).join(", ");
    if let Some(rest) = v.strip_prefix("[]") {
        // `[]T len: 3, cap: 3, [10,20,30]` (or `nil`)
        let (_, after) = rest.split_once(" len: ")?;
        let (len, after) = after.split_once(", cap: ")?;
        let len: usize = len.parse().ok()?;
        let (_, elems) = after.split_once(", ")?;
        let body = elems.strip_prefix('[')?.strip_suffix(']')?;
        return Some(format!("[{}]  len = {len}", list(body)));
    }
    if let Some(rest) = v.strip_prefix("map[") {
        // `map[K]V ["tea": 4, ]`
        let at = rest.find(" [")?;
        let body = rest[at + 2..].strip_suffix(']')?;
        let items = split_top(body);
        let n = items.iter().filter(|i| !i.starts_with("...")).count();
        return Some(format!("{{{}}}  len = {n}", items.join(", ")));
    }
    if v.starts_with('[') {
        // `[3]int [4,5,6]`
        let (head, elems) = v.split_once(' ')?;
        let n = head.strip_prefix('[')?.split_once(']')?.0;
        n.parse::<usize>().ok()?;
        let body = elems.strip_prefix('[')?.strip_suffix(']')?;
        return Some(format!("[{}]", list(body)));
    }
    None
}

/// The items of a Delve list (`10,20,30`, `"a,b","c"`, `"tea": 4, `): split on
/// the commas outside quotes and brackets, trimmed, empty ones dropped.
fn split_top(body: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth, mut quote, mut esc) = (vec![], String::new(), 0i32, false, false);
    for c in body.chars() {
        if quote {
            cur.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                quote = false;
            }
            continue;
        }
        match c {
            '"' => {
                quote = true;
                cur.push(c);
            }
            '[' | '{' | '(' => {
                depth += 1;
                cur.push(c);
            }
            ']' | '}' | ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// Delve's thread `* [Go 1] main.main (Thread 3260633)` → `goroutine 1 main.main`
/// (the OS thread number tells the person nothing; Java's says `main`).
fn go_thread(name: &str) -> Option<String> {
    let rest = name.trim_start_matches('*').trim_start().strip_prefix("[Go ")?;
    let (n, rest) = rest.split_once(']')?;
    let func = rest.split_whitespace().next().unwrap_or("");
    Some(if func.is_empty() { format!("goroutine {n}") } else { format!("goroutine {n} {func}") })
}

/// An assembly source file (`.s`, `.S`, `.asm`…).
fn is_assembly(p: &std::path::Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "s" | "asm" | "nasm" | "yasm" | "inc"))
}

/// netcoredbg's value of an array: `{int[3]}`, `{string[2]}`.
fn is_net_array_value(v: &str) -> bool {
    v.starts_with('{') && v.ends_with("]}") && v.contains('[') && !v.contains(' ')
}

/// netcoredbg's value of a generic collection: `{System.Collections.Generic.List<int>}`.
fn is_net_collection_value(v: &str) -> bool {
    ["List<", "Dictionary<", "HashSet<"].iter().any(|k| v.starts_with(&format!("{{System.Collections.Generic.{k}")))
}

/// netcoredbg's value of an object it did not describe: `{Order}`,
/// `{System.DateTime}`, `{<>f__AnonymousType0<string, int>}`.
fn is_net_type_only(v: &str) -> bool {
    // (Generic arguments are written `<string, int>`: that space is part of the name.)
    v.starts_with('{') && v.ends_with('}') && !v.replace(", ", ",").contains(' ') && !v.ends_with("]}")
}

/// LLDB's value of a pointer it has no summary for: `0x0000000100578230`.
fn is_bare_pointer(v: &str) -> bool {
    v.strip_prefix("0x").is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Objective-C values as the language writes them: a nil object `nil`, a
/// block `block @ 0x…` (LLDB shows the null address and the block's fields).
fn objc_value(v: &mut VarNode) {
    // `0x00000001000040e8 @"tea"`: the summary says it, the address is noise.
    if let Some((addr, rest)) = v.value.split_once(' ')
        && is_bare_pointer(addr)
        && (rest.starts_with("@\"") || rest.starts_with('(') || rest.starts_with("@[") || rest.starts_with(|c: char| c.is_ascii_digit()))
    {
        v.value = rest.to_string();
    }
    let ptr = v.type_name.trim_end().ends_with('*') || v.type_name == "id";
    if ptr && is_bare_pointer(&v.value) && v.value.trim_start_matches("0x").chars().all(|c| c == '0') {
        v.value = "nil".into();
    } else if v.type_name.contains("(^)") {
        let at = if is_bare_pointer(&v.value) { format!(" @ {}", v.value) } else { String::new() };
        v.value = format!("block{at}");
    }
}

/// The text of an Objective-C `description` as LLDB returns it: `@"Order(7, ann)"`
/// (sometimes after the address) → `Order(7, ann)`.
fn objc_text(result: &str) -> Option<String> {
    let at = result.find("@\"")?;
    let t = result[at + 2..].strip_suffix('"')?;
    (!t.is_empty()).then(|| t.to_string())
}

/// Nim's C names in the Variables view: `count_1` / `items_p0` read as the
/// program wrote them; the compiler's temporaries (`colontmpD_`, `T2_`,
/// `TM__…`, `nimErr_`, `FR_`) are hidden; of two `i` (the loop's own and the
/// iterator's) the first stays. Returns written name → compiled name.
fn nim_tidy(vars: &mut Vec<VarNode>) -> HashMap<String, String> {
    let temp = |n: &str| {
        n.starts_with("colontmp") || n.starts_with("TM__") || n == "nimErr_" || n == "FR_" || n.starts_with("Result_")
            || (n.starts_with('T') && n.ends_with('_') && n[1..n.len() - 1].chars().all(|c| c.is_ascii_digit()) && n.len() > 2)
    };
    let mut names = HashMap::new();
    vars.retain_mut(|v| {
        // Groups (Globals, Registers) and anything with spaces are not variables.
        if !is_identifier(&v.name) {
            return true;
        }
        if temp(&v.name) {
            return false;
        }
        let written = nim_written(&v.name);
        if names.contains_key(&written) {
            return false;
        }
        names.insert(written.clone(), v.name.clone());
        v.name = written;
        true
    });
    names
}

/// `count_1` → `count`, `items_p0` → `items`, `result` stays.
fn nim_written(c: &str) -> String {
    let strip = |s: &str, sep: &str| s.rsplit_once(sep).filter(|(a, b)| !a.is_empty() && !b.is_empty() && b.chars().all(|c| c.is_ascii_digit())).map(|(a, _)| a.to_string());
    strip(c, "_p").or_else(|| strip(c, "_")).unwrap_or_else(|| c.to_string())
}

/// An expression with the frame's written names replaced by the compiled
/// ones (`count + 1` → `count_1 + 1`); strings and members (`a.len`) untouched.
fn nim_rewrite(expr: &str, names: &HashMap<String, String>) -> String {
    let mut out = String::new();
    let cs: Vec<char> = expr.chars().collect();
    let mut i = 0;
    let mut quote: Option<char> = None;
    while i < cs.len() {
        let c = cs[i];
        if let Some(q) = quote {
            out.push(c);
            if c == q && cs.get(i.wrapping_sub(1)) != Some(&'\\') {
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
            i += 1;
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == '_') {
                i += 1;
            }
            let word: String = cs[start..i].iter().collect();
            let member = start > 0 && (cs[start - 1] == '.' || (start > 1 && cs[start - 1] == '>' && cs[start - 2] == '-'));
            out.push_str(if member { &word } else { names.get(&word).map(String::as_str).unwrap_or(&word) });
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Whether LLDB's answer to a condition means true (`true`, `1`, `(bool) true`).
fn truthy(result: &str) -> bool {
    let r = result.trim().rsplit(' ').next().unwrap_or("").trim();
    !(r.is_empty() || r == "false" || r == "0" || r == "0x0000000000000000" || r == "NO")
}

fn is_identifier(n: &str) -> bool {
    !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_') && !n.starts_with(|c: char| c.is_ascii_digit())
}

/// LLDB's value of a list it only counts: Rust's `size=3` (a Vec, VecDeque…
/// through Rust's formatters) or a C array `int[3] @ 0x16fdfe360`. Not maps:
/// their elements are pairs, shown when expanded.
fn is_lldb_list(v: &VarNode) -> bool {
    let size = v.value.strip_prefix("size=").is_some_and(|n| n.parse::<usize>().is_ok());
    let map = v.type_name.contains("HashMap<") || v.type_name.contains("BTreeMap<") || v.type_name.contains("map<");
    let c_array = v.value.split_once(" @ 0x").is_some_and(|(t, _)| t.ends_with(']') && t.contains('[')) ;
    (size && !map) || c_array
}

/// `[4, 5, 6]` from an array's elements (the first 10; `…` and the length after).
fn array_preview(old: &str, elems: &[VarNode]) -> String {
    let shown: Vec<&str> = elems.iter().filter(|e| e.name.starts_with('[')).take(10).map(|e| e.value.as_str()).collect();
    // LLDB: a Rust list says its size as Java does (`[10, 20, 30]  size = 3`).
    if let Some(n) = old.strip_prefix("size=").and_then(|n| n.parse::<usize>().ok()) {
        let more = if n > shown.len() { ", …" } else { "" };
        return format!("[{}{more}]  size = {n}", shown.join(", "));
    }
    let len = old.rsplit_once('[').and_then(|(_, r)| r.trim_end_matches("]}").parse::<usize>().ok()).unwrap_or(shown.len());
    if len > shown.len() { format!("[{}, …]  ({len})", shown.join(", ")) } else { format!("[{}]", shown.join(", ")) }
}

fn parse_var(v: &J) -> VarNode {
    VarNode {
        name: v["name"].as_str().unwrap_or("").to_string(),
        value: clean_value(&v["value"].as_str().map(String::from).unwrap_or_else(|| v["value"].to_string())),
        type_name: v["type"].as_str().unwrap_or("").to_string(),
        var_ref: v["variablesReference"].as_i64().unwrap_or(0),
        indexed: v["indexedVariables"].as_i64().filter(|n| *n > 0),
    }
}

impl Session {
    fn new(t: Box<dyn Transport>, out: Out, o: StartOptions) -> Self {
        Self {
            entry_continued: false,
            t,
            out,
            seq: 0,
            pending: HashMap::new(),
            caps: J::Null,
            config: o.config,
            bps: o.breakpoints.into_iter().collect(),
            adapter_bp: HashMap::new(),
            exception_filters: o.exception_filters,
            probes: o.probes,
            configured: false,
            epoch: 0,
            stopped: vec![],
            frames: vec![],
            total_frames: None,
            loading_more: false,
            thread_names: HashMap::new(),
            pause_after_threads: false,
            done: None,
            net_dicts: HashMap::new(),
            net_previews: None,
            nim_names: HashMap::new(),
            nim_conds: HashMap::new(),
            net_preview_dicts: HashMap::new(),
            net_preview_items: HashMap::new(),
        }
    }

    /// One variable's preview is known (None: keep its value): the frame's
    /// variables go out once every preview is in.
    fn net_preview_done(&mut self, frame: usize, idx: usize, value: Option<String>) {
        let Some((f, vars, left)) = self.net_previews.as_mut().filter(|(f, ..)| *f == frame) else { return };
        if let (Some(v), Some(value)) = (vars.get_mut(idx), value) {
            v.value = value;
        }
        *left -= 1;
        if *left == 0 {
            let f = *f;
            let (_, vars, _) = self.net_previews.take().unwrap();
            self.out.send(Update::Variables { frame: f, vars });
        }
    }

    fn req(&mut self, command: &str, args: J, p: Pending) {
        self.seq += 1;
        let msg = wire::request(self.seq, command, args);
        if let Err(e) = self.t.send(&msg) {
            self.finish(format!("cannot reach debug adapter: {e:#}"));
            return;
        }
        self.pending.insert(self.seq, p);
    }

    fn finish(&mut self, why: String) {
        if self.done.is_none() {
            self.done = Some(why);
        }
    }

    fn run(&mut self, rx: Receiver<Msg>) {
        let kind = self.config.kind().to_string();
        self.req(
            "initialize",
            json!({
                "clientID": "kernway", "clientName": "kernway", "adapterID": kind, "locale": "en",
                "pathFormat": "path", "linesStartAt1": true, "columnsStartAt1": true,
                "supportsVariableType": true, "supportsVariablePaging": true,
                "supportsRunInTerminalRequest": false, "supportsProgressReporting": false,
                "supportsStartDebuggingRequest": self.t.endpoint().is_some()
            }),
            Pending::Initialize,
        );
        let mut deadline: Option<Instant> = None;
        while self.done.is_none() {
            let msg = match deadline {
                Some(d) => match rx.recv_timeout(d.saturating_duration_since(Instant::now())) {
                    Ok(m) => m,
                    Err(RecvTimeoutError::Timeout) => {
                        self.finish("detached".into());
                        break;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match rx.recv() {
                    Ok(m) => m,
                    Err(_) => break,
                },
            };
            match msg {
                Msg::Cmd(Command::Disconnect) => {
                    let terminate = self.config.request() == "launch";
                    self.req("disconnect", json!({ "terminateDebuggee": terminate, "restart": false }), Pending::Disconnect);
                    deadline = Some(Instant::now() + Duration::from_millis(1500));
                }
                Msg::Cmd(c) => self.command(c),
                Msg::In(Incoming::Message(m)) => self.message(m),
                Msg::In(Incoming::Stderr(line)) => {
                    self.out.send(Update::Output { category: "stderr".into(), text: line });
                }
                Msg::In(Incoming::Closed(why)) => self.finish(why),
            }
        }
        self.t.close();
        let why = self.done.take().unwrap_or_else(|| "debug session ended".into());
        self.out.send(Update::Disconnected(why));
    }

    // ---------------------------------------------------------------- UI commands

    fn current_thread(&self) -> Option<i64> {
        self.stopped.first().map(|(t, _)| *t)
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::SetBreakpoints { path, bps } => {
                self.bps.insert(path.clone(), bps.clone());
                if self.configured {
                    self.send_breakpoints(&path, &bps);
                }
            }
            Command::SetExceptionFilters(f) => {
                self.exception_filters = Some(f);
                if self.configured {
                    self.send_exception_filters();
                }
            }
            Command::Continue => self.resume("continue"),
            Command::StepOver => self.resume("next"),
            Command::StepInto => self.resume("stepIn"),
            Command::StepOut => self.resume("stepOut"),
            Command::Pause => match self.thread_names.keys().next().copied() {
                Some(t) => self.req("pause", json!({ "threadId": t }), Pending::Ignore),
                None => {
                    self.pause_after_threads = true;
                    self.req("threads", json!({}), Pending::Threads);
                }
            },
            Command::SelectFrame(i) => {
                if let Some(f) = self.frames.get(i) {
                    let id = f.id;
                    self.req("scopes", json!({ "frameId": id }), Pending::Scopes { epoch: self.epoch, frame: i });
                }
            }
            Command::LoadMoreFrames => {
                let loaded = self.frames.len();
                if let (Some(t), false) = (self.current_thread(), self.loading_more)
                    && self.total_frames.is_some_and(|n| n > loaded)
                {
                    self.loading_more = true;
                    self.req(
                        "stackTrace",
                        json!({ "threadId": t, "startFrame": loaded, "levels": FRAME_PAGE }),
                        Pending::Stack { epoch: self.epoch, first: false },
                    );
                }
            }
            Command::Expand { node, var_ref, start, count } => {
                let mut args = json!({ "variablesReference": var_ref });
                if let Some(s) = start {
                    args["start"] = json!(s);
                    args["count"] = json!(count.unwrap_or(CHILD_PAGE));
                    args["filter"] = json!("indexed");
                }
                self.req("variables", args, Pending::Children { epoch: self.epoch, node });
            }
            Command::Evaluate { id, expr, frame, context } => {
                // Nim: the names as compiled (`count + 1` → `count_1 + 1`).
                let expr = match self.nim_names.get(&frame.unwrap_or(0)) {
                    Some(names) if self.config.kind_is_nim() => nim_rewrite(&expr, names),
                    _ => expr,
                };
                let mut args = json!({ "expression": expr, "context": context });
                if let Some(f) = self.frames.get(frame.unwrap_or(0)) {
                    args["frameId"] = json!(f.id);
                }
                self.req("evaluate", args, Pending::Eval { id });
            }
            Command::Raw { id, command, args } => self.req(&command, args, Pending::Raw { id }),
            Command::SetProbes(p) => {
                self.probes = p;
                self.send_probes();
            }
            Command::Disconnect => unreachable!(),
        }
    }

    fn resume(&mut self, how: &str) {
        let Some(t) = self.current_thread() else { return };
        self.req(how, json!({ "threadId": t }), Pending::Ignore);
        self.stopped.remove(0);
        self.epoch += 1;
        self.frames.clear();
        self.out.send(Update::Resumed);
        if !self.stopped.is_empty() {
            self.show_current();
        }
    }

    fn send_probes(&mut self) {
        if self.caps["supportsKernwayProbes"].as_bool() == Some(true) {
            self.req("kernway/setProbes", json!({ "probes": self.probes }), Pending::Ignore);
        }
    }

    fn send_breakpoints(&mut self, path: &PathBuf, bps: &[SourceBp]) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Tell the user instead of silently stopping every time.
        for (cap, what, has) in [
            ("supportsConditionalBreakpoints", "conditions", bps.iter().any(|b| b.to_dap().get("condition").is_some())),
            ("supportsHitConditionalBreakpoints", "hit counts", bps.iter().any(|b| b.to_dap().get("hitCondition").is_some())),
            ("supportsLogPoints", "log messages", bps.iter().any(|b| b.to_dap().get("logMessage").is_some())),
        ] {
            if has && !self.caps[cap].as_bool().unwrap_or(false) && !self.caps.is_null() {
                self.out.send(Update::Output {
                    category: "console".into(),
                    text: format!("warning: this debugger does not support breakpoint {what}; they may be ignored\n"),
                });
            }
        }
        let nim = self.config.kind_is_nim();
        let list: Vec<J> = bps
            .iter()
            .map(|b| {
                let mut j = b.to_dap();
                // Nim: the condition is checked by kernway when LLDB stops there.
                if nim && let Some(o) = j.as_object_mut() {
                    o.remove("condition");
                }
                j
            })
            .collect();
        let ids = bps.iter().map(|b| b.id).collect();
        let conds = bps.iter().map(|b| if nim { b.condition.clone().filter(|c| !c.trim().is_empty()) } else { None }).collect();
        self.req(
            "setBreakpoints",
            json!({ "source": { "name": name, "path": path }, "breakpoints": list, "sourceModified": false }),
            Pending::SetBreakpoints { ids, conds },
        );
    }

    fn send_exception_filters(&mut self) {
        let Some(avail) = self.caps["exceptionBreakpointFilters"].as_array().cloned() else { return };
        let chosen: Vec<(String, Option<String>)> = match &self.exception_filters {
            Some(f) => f.clone(),
            None => avail
                .iter()
                .filter(|f| f["default"].as_bool().unwrap_or(false))
                .filter_map(|f| f["filter"].as_str().map(|s| (s.to_string(), None)))
                .collect(),
        };
        let mut args = json!({ "filters": chosen.iter().filter(|(_, c)| c.is_none()).map(|(f, _)| f).collect::<Vec<_>>() });
        let with_cond: Vec<J> = chosen
            .iter()
            .filter_map(|(f, c)| c.as_ref().map(|c| json!({ "filterId": f, "condition": c })))
            .collect();
        if !with_cond.is_empty() {
            if self.caps["supportsExceptionFilterOptions"].as_bool().unwrap_or(false) {
                args["filterOptions"] = json!(with_cond);
            } else {
                // Fallback: enable the filter without its condition.
                let mut f: Vec<J> = args["filters"].as_array().cloned().unwrap_or_default();
                f.extend(with_cond.iter().map(|o| o["filterId"].clone()));
                args["filters"] = json!(f);
            }
        }
        self.req("setExceptionBreakpoints", args, Pending::Ignore);
    }

    /// The program stopped (`stopped` event): show it, or keep it for after
    /// the current thread is resumed.
    fn on_stopped(&mut self, t: i64, reason: String, b: &J) {
        // A stop on entry kernway asked for only to have the breakpoints
        // in place before the program runs (`kernway.continueEntry`):
        // continued at once, unseen.
        if b["reason"] == "entry" && self.config.raw["kernway.continueEntry"] == true && !self.entry_continued {
            self.entry_continued = true;
            self.req("continue", json!({ "threadId": t }), Pending::Ignore);
            return;
        }
        let was_first = self.current_thread();
        self.stopped.retain(|(x, _)| *x != t);
        self.stopped.push((t, reason));
        if was_first.is_none() || was_first == Some(t) {
            // Show this one (moved to front if it was already current).
            let last = self.stopped.pop().unwrap();
            self.stopped.insert(0, last);
            self.show_current();
        } else {
            let n = self.thread_names.get(&t).cloned().unwrap_or_else(|| format!("#{t}"));
            self.out.send(Update::Output { category: "console".into(), text: format!("Thread {n} also stopped — shown after you resume") });
        }
    }

    fn show_current(&mut self) {
        let Some(t) = self.current_thread() else { return };
        self.epoch += 1;
        self.nim_names.clear();
        self.frames.clear();
        self.total_frames = None;
        self.loading_more = false;
        // Pipeline: stack page now; scopes+variables follow from the response.
        self.req(
            "stackTrace",
            json!({ "threadId": t, "startFrame": 0, "levels": FRAME_PAGE }),
            Pending::Stack { epoch: self.epoch, first: true },
        );
        if !self.thread_names.contains_key(&t) {
            self.req("threads", json!({}), Pending::Threads);
        }
    }

    // ---------------------------------------------------------------- adapter messages

    fn message(&mut self, m: J) {
        match m["type"].as_str() {
            Some("response") => {
                let seq = m["request_seq"].as_i64().unwrap_or(-1);
                if let Some(p) = self.pending.remove(&seq) {
                    self.response(p, &m);
                }
            }
            Some("event") => self.event(m["event"].as_str().unwrap_or(""), &m["body"]),
            Some("request") => {
                self.seq += 1;
                // startDebugging: a child session on the same TCP adapter
                // (js-debug runs each Node process in its own session).
                if m["command"] == "startDebugging"
                    && let Some(endpoint) = self.t.endpoint()
                {
                    let _ = self.t.send(&wire::response_ok(self.seq, &m, json!({})));
                    let a = &m["arguments"];
                    self.out.send(Update::StartChild { request: a["request"].as_str().unwrap_or("launch").to_string(), configuration: a["configuration"].clone(), endpoint });
                    return;
                }
                // Other reverse requests (runInTerminal…): not supported.
                let _ = self.t.send(&wire::response_err(self.seq, &m, "not supported by kernway"));
            }
            _ => {}
        }
    }

    fn response(&mut self, p: Pending, m: &J) {
        let ok = m["success"].as_bool().unwrap_or(false);
        let body = &m["body"];
        match p {
            Pending::Eval { id } => {
                let result = if ok {
                    Ok(VarNode {
                        name: String::new(),
                        value: clean_value(body["result"].as_str().unwrap_or("")),
                        type_name: body["type"].as_str().unwrap_or("").to_string(),
                        var_ref: body["variablesReference"].as_i64().unwrap_or(0),
                        indexed: body["indexedVariables"].as_i64(),
                    })
                } else {
                    Err(wire::error_text(m))
                };
                self.out.send(Update::Evaluated { id, result });
            }
            Pending::Raw { id } => {
                let body = if ok { body.clone() } else { json!({ "error": wire::error_text(m) }) };
                self.out.send(Update::RawResponse { id, ok, body });
            }
            Pending::Initialize => {
                if !ok {
                    return self.finish(format!("initialize failed: {}", wire::error_text(m)));
                }
                self.caps = body.clone();
                let filters = body["exceptionBreakpointFilters"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|f| ExceptionFilter {
                                id: f["filter"].as_str().unwrap_or("").into(),
                                label: f["label"].as_str().unwrap_or("").into(),
                                default: f["default"].as_bool().unwrap_or(false),
                                supports_condition: f["supportsCondition"].as_bool().unwrap_or(false),
                                condition_hint: f["conditionDescription"].as_str().unwrap_or("").into(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.out.send(Update::Capabilities { exception_filters: filters });
                let request = self.config.request().to_string();
                let args = super::config::adapter_arguments(&self.config.raw);
                self.req(&request, args, Pending::Start);
            }
            Pending::Start => {
                if !ok {
                    self.finish(format!("{} failed: {}", self.config.request(), wire::error_text(m)));
                }
            }
            Pending::SetBreakpoints { ids, conds } => {
                if let Some(arr) = body["breakpoints"].as_array() {
                    for (i, (bp, id)) in arr.iter().zip(ids).enumerate() {
                        if let Some(aid) = bp["id"].as_i64() {
                            self.adapter_bp.insert(aid, id);
                            match conds.get(i).cloned().flatten() {
                                Some(c) => self.nim_conds.insert(aid, c),
                                None => self.nim_conds.remove(&aid),
                            };
                        }
                        self.out.send(Update::BreakpointVerified {
                            id,
                            verified: bp["verified"].as_bool().unwrap_or(false),
                            line: bp["line"].as_u64().map(|l| l as u32),
                            message: bp["message"].as_str().map(String::from),
                        });
                    }
                }
            }
            Pending::Threads => {
                for t in body["threads"].as_array().cloned().unwrap_or_default() {
                    if let (Some(id), Some(name)) = (t["id"].as_i64(), t["name"].as_str()) {
                        let name = go_thread(name).unwrap_or_else(|| name.to_string());
                        let name = name.as_str();
                        if self.current_thread() == Some(id) && !self.thread_names.contains_key(&id) {
                            self.out.send(Update::ThreadName { id, name: name.into() });
                        }
                        self.thread_names.insert(id, name.into());
                    }
                }
                if self.pause_after_threads {
                    self.pause_after_threads = false;
                    if let Some(t) = self.thread_names.keys().next().copied() {
                        self.req("pause", json!({ "threadId": t }), Pending::Ignore);
                    }
                }
            }
            Pending::Stack { epoch, first } => {
                if epoch != self.epoch {
                    return; // stale: the program moved on
                }
                self.loading_more = false;
                let frames: Vec<FrameView> = body["stackFrames"].as_array().map(|a| a.iter().map(parse_frame).collect()).unwrap_or_default();
                let total = body["totalFrames"].as_u64().map(|n| n as usize).filter(|n| *n > 0);
                self.total_frames = total.or(Some(self.frames.len() + frames.len()));
                self.frames.extend(frames.iter().cloned());
                if first {
                    let thread_id = self.current_thread().unwrap_or(0);
                    let reason = self.stopped.first().map(|(_, r)| r.clone()).unwrap_or_default();
                    let thread = self.thread_names.get(&thread_id).cloned().unwrap_or_else(|| format!("#{thread_id}"));
                    self.out.send(Update::Paused { thread_id, thread, reason, frames, total: self.total_frames });
                    if let Some(f) = self.frames.first() {
                        let id = f.id;
                        self.req("scopes", json!({ "frameId": id }), Pending::Scopes { epoch, frame: 0 });
                    }
                } else {
                    self.out.send(Update::MoreFrames { frames, total: self.total_frames });
                }
            }
            Pending::Scopes { epoch, frame } => {
                if epoch != self.epoch {
                    return;
                }
                let scopes = body["scopes"].as_array().cloned().unwrap_or_default();
                // Assembly has no locals: its "variables" are the registers.
                let asm = self.frames.get(frame).and_then(|f| f.path.as_ref()).is_some_and(|p| is_assembly(p));
                if asm && let Some(regs) = scopes.iter().find(|s| s["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("registers"))) {
                    let r = regs["variablesReference"].as_i64().unwrap_or(0);
                    let extra = scopes.iter().filter(|s| !std::ptr::eq(*s, regs)).filter_map(|s| {
                        let r = s["variablesReference"].as_i64().filter(|r| *r > 0)?;
                        Some(VarNode { name: s["name"].as_str().unwrap_or("scope").into(), value: String::new(), type_name: String::new(), var_ref: r, indexed: None })
                    });
                    let extra: Vec<VarNode> = extra.collect();
                    if r > 0 {
                        self.req("variables", json!({ "variablesReference": r }), Pending::RegSets { epoch, frame, extra });
                        return;
                    }
                }
                // First cheap scope is flattened (IntelliJ-style locals); the rest become expandable nodes.
                let mut primary = None;
                let mut extra = vec![];
                for s in &scopes {
                    let r = s["variablesReference"].as_i64().unwrap_or(0);
                    let expensive = s["expensive"].as_bool().unwrap_or(false);
                    if primary.is_none() && !expensive && r > 0 {
                        primary = Some(r);
                    } else if r > 0 {
                        extra.push(VarNode {
                            name: s["name"].as_str().unwrap_or("scope").into(),
                            value: String::new(),
                            type_name: String::new(),
                            var_ref: r,
                            indexed: s["indexedVariables"].as_i64(),
                        });
                    }
                }
                match primary {
                    Some(r) => self.req("variables", json!({ "variablesReference": r }), Pending::Vars { epoch, frame, extra }),
                    None => self.out.send(Update::Variables { frame, vars: extra }),
                }
            }
            Pending::RegSets { epoch, frame, mut extra } => {
                if epoch != self.epoch {
                    return;
                }
                let sets: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().map(parse_var).collect()).unwrap_or_default();
                let mut sets = sets.into_iter();
                match sets.next() {
                    Some(gpr) if gpr.var_ref > 0 => {
                        let mut rest: Vec<VarNode> = sets.collect();
                        rest.append(&mut extra);
                        self.req("variables", json!({ "variablesReference": gpr.var_ref }), Pending::Vars { epoch, frame, extra: rest });
                    }
                    first => {
                        let mut v: Vec<VarNode> = first.into_iter().chain(sets).collect();
                        v.append(&mut extra);
                        self.out.send(Update::Variables { frame, vars: v });
                    }
                }
            }
            Pending::Vars { epoch, frame, extra } => {
                if epoch != self.epoch {
                    return;
                }
                let mut vars: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().map(parse_var).collect()).unwrap_or_default();
                vars.extend(extra);
                if self.config.kind_is_nim() {
                    let names = nim_tidy(&mut vars);
                    self.nim_names.entry(frame).or_default().extend(names);
                }
                let objc = self.config.kind_is_objc();
                if objc {
                    vars.iter_mut().for_each(objc_value);
                }
                // Objective-C objects LLDB has no summary for (the program's own
                // classes): what their `description` says, as Java's toString().
                let descs: Vec<(usize, String)> = if objc {
                    vars.iter().enumerate().filter(|(_, v)| v.var_ref > 0 && is_bare_pointer(&v.value) && v.type_name.ends_with('*') && is_identifier(&v.name)).map(|(i, v)| (i, v.name.clone())).collect()
                } else {
                    vec![]
                };
                // .NET arrays show `{int[3]}`: read their first elements first.
                // …and List / Dictionary show their type name: read their contents.
                let lldb = self.config.kind_is_lldb();
                let arrays: Vec<(usize, i64)> = vars.iter().enumerate().filter(|(_, v)| v.var_ref > 0 && (is_net_array_value(&v.value) || lldb && is_lldb_list(v))).map(|(i, v)| (i, v.var_ref)).collect();
                let colls: Vec<(usize, i64)> = vars.iter().enumerate().filter(|(_, v)| v.var_ref > 0 && is_net_collection_value(&v.value)).map(|(i, v)| (i, v.var_ref)).collect();
                // …and other objects show `{Type}`: their ToString().
                let objs: Vec<(usize, String)> = if self.config.kind_is_net() {
                    vars.iter().enumerate().filter(|(i, v)| !arrays.iter().any(|(a, _)| a == i) && !colls.iter().any(|(a, _)| a == i) && is_net_type_only(&v.value) && is_identifier(&v.name)).map(|(i, v)| (i, v.name.clone())).collect()
                } else {
                    vec![]
                };
                let frame_id = self.frames.get(frame).map(|f| f.id);
                if arrays.is_empty() && colls.is_empty() && ((objs.is_empty() && descs.is_empty()) || frame_id.is_none()) {
                    self.out.send(Update::Variables { frame, vars });
                    return;
                }
                let objs = if frame_id.is_some() { objs } else { vec![] };
                let descs = if frame_id.is_some() { descs } else { vec![] };
                self.net_previews = Some((frame, vars, arrays.len() + colls.len() + objs.len() + descs.len()));
                for (idx, name) in descs {
                    // "watch": lldb-dap runs code only for watches and the console, not hovers.
                    let args = json!({ "expression": format!("[{name} description]"), "frameId": frame_id, "context": "watch" });
                    self.req("evaluate", args, Pending::ObjcDescription { epoch, frame, idx });
                }
                for (idx, name) in objs {
                    let args = json!({ "expression": format!("{name}.ToString()"), "frameId": frame_id, "context": "hover" });
                    self.req("evaluate", args, Pending::NetToString { epoch, frame, idx });
                }
                for (idx, r) in arrays {
                    self.req("variables", json!({ "variablesReference": r }), Pending::NetArrayPreview { epoch, frame, idx });
                }
                for (idx, r) in colls {
                    self.req("variables", json!({ "variablesReference": r }), Pending::NetPreviewFields { epoch, frame, idx });
                }
            }
            Pending::Children { epoch, node } => {
                if epoch != self.epoch {
                    return;
                }
                let mut children: Vec<VarNode> = if ok {
                    body["variables"].as_array().map(|a| a.iter().map(parse_var).collect()).unwrap_or_default()
                } else {
                    vec![VarNode { name: "error".into(), value: wire::error_text(m), type_name: String::new(), var_ref: 0, indexed: None }]
                };
                if self.config.kind_is_objc() {
                    children.iter_mut().for_each(objc_value);
                }
                // An NSDictionary's elements are LLDB's key / value pairs, shown
                // by their type's name: one `key = value` row each, as a map.
                if self.config.kind_is_lldb() && !children.is_empty() && children.iter().all(|c| c.var_ref > 0 && (c.type_name.contains("nspair") || c.value.contains("nspair"))) {
                    let refs: Vec<i64> = children.iter().take(CHILD_PAGE as usize).map(|c| c.var_ref).collect();
                    self.net_dicts.insert(node, (vec![None; refs.len()], refs.len()));
                    for (idx, r) in refs.into_iter().enumerate() {
                        self.req("variables", json!({ "variablesReference": r }), Pending::NetDictEntry { epoch, node, idx });
                    }
                    return;
                }
                // .NET collections arrive as their implementation's fields
                // (netcoredbg has no type proxies): read their contents instead.
                let field = |n: &str| children.iter().find(|c| c.name == n);
                let count = |n: &str| field(n).and_then(|c| c.value.trim().parse::<i64>().ok());
                if let (Some(items), Some(size)) = (field("_items").filter(|c| c.var_ref > 0 && c.type_name.ends_with("[]")), count("_size")) {
                    // The whole backing array (netcoredbg pages no arrays), cut to the list's size.
                    let args = json!({ "variablesReference": items.var_ref });
                    self.req("variables", args, Pending::NetList { epoch, node, size: size.clamp(0, CHILD_PAGE) as usize });
                    return;
                }
                if let (Some(entries), Some(n)) = (field("_entries").filter(|c| c.var_ref > 0 && c.type_name.contains("Entry")), count("_count")) {
                    let args = json!({ "variablesReference": entries.var_ref });
                    self.req("variables", args, Pending::NetDictEntries { epoch, node, size: n.clamp(0, CHILD_PAGE) as usize });
                    return;
                }
                self.out.send(Update::Children { node, children });
            }
            Pending::NetArrayPreview { epoch, frame, idx } => {
                if epoch != self.epoch {
                    return;
                }
                let elems: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().map(parse_var).collect()).unwrap_or_default();
                let value = self.net_previews.as_ref().filter(|(f, ..)| *f == frame).and_then(|(_, vars, _)| vars.get(idx)).map(|v| array_preview(&v.value, &elems));
                self.net_preview_done(frame, idx, value);
            }
            Pending::NetItemToString { epoch, frame, idx, i } => {
                if epoch != self.epoch {
                    return;
                }
                let text = ok.then(|| body["result"].as_str().unwrap_or("").trim_matches('"').to_string()).filter(|t| !t.is_empty() && !is_net_type_only(t));
                let Some((shown, left, size)) = self.net_preview_items.get_mut(&idx) else { return };
                if let (Some(slot), Some(t)) = (shown.get_mut(i), text) {
                    *slot = t;
                }
                *left -= 1;
                if *left == 0 {
                    let size = *size;
                    let (shown, ..) = self.net_preview_items.remove(&idx).unwrap();
                    let more = if size > 10 { ", …" } else { "" };
                    self.net_preview_done(frame, idx, Some(format!("[{}{more}]  Count = {size}", shown.join(", "))));
                }
            }
            Pending::CondStack { thread, cond, reason } => {
                match body["stackFrames"][0]["id"].as_i64() {
                    Some(frame_id) if ok => self.req("scopes", json!({ "frameId": frame_id }), Pending::CondScopes { thread, cond, reason, frame_id }),
                    // Cannot check it: stop, as LLDB would on an unreadable condition.
                    _ => self.on_stopped(thread, reason, &json!({})),
                }
            }
            Pending::CondScopes { thread, cond, reason, frame_id } => match body["scopes"][0]["variablesReference"].as_i64() {
                Some(r) if ok => self.req("variables", json!({ "variablesReference": r }), Pending::CondVars { thread, cond, reason, frame_id }),
                _ => self.on_stopped(thread, reason, &json!({})),
            },
            Pending::CondVars { thread, cond, reason, frame_id } => {
                let mut vars: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().map(parse_var).collect()).unwrap_or_default();
                let names = nim_tidy(&mut vars);
                let expr = nim_rewrite(&cond, &names);
                self.req("evaluate", json!({ "expression": expr, "frameId": frame_id, "context": "watch" }), Pending::CondEval { thread, reason });
            }
            Pending::CondEval { thread, reason } => {
                if ok && !truthy(body["result"].as_str().unwrap_or("")) {
                    // False: the program goes on, as if no breakpoint were there.
                    self.req("continue", json!({ "threadId": thread }), Pending::Ignore);
                } else {
                    if !ok {
                        self.out.send(Update::Output { category: "console".into(), text: format!("breakpoint condition: {}\n", wire::error_text(m)) });
                    }
                    self.on_stopped(thread, reason, &json!({}));
                }
            }
            Pending::ObjcDescription { epoch, frame, idx } => {
                if epoch != self.epoch {
                    return;
                }
                let text = ok.then(|| objc_text(body["result"].as_str().unwrap_or(""))).flatten();
                self.net_preview_done(frame, idx, text);
            }
            Pending::NetToString { epoch, frame, idx } => {
                if epoch != self.epoch {
                    return;
                }
                // Kept only when it says more than the type's name.
                let text = ok.then(|| body["result"].as_str().unwrap_or("").trim_matches('"').to_string()).filter(|t| {
                    !t.is_empty() && !t.starts_with("System.") && !t.contains('`') && !is_net_type_only(t)
                });
                self.net_preview_done(frame, idx, text);
            }
            Pending::NetPreviewFields { epoch, frame, idx } => {
                if epoch != self.epoch {
                    return;
                }
                let fields: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().map(parse_var).collect()).unwrap_or_default();
                let field = |n: &str| fields.iter().find(|c| c.name == n);
                let count = |n: &str| field(n).and_then(|c| c.value.trim().parse::<i64>().ok());
                if let (Some(items), Some(size)) = (field("_items").filter(|c| c.var_ref > 0), count("_size")) {
                    self.req("variables", json!({ "variablesReference": items.var_ref }), Pending::NetPreviewItems { epoch, frame, idx, size: size.clamp(0, 1000) as usize });
                } else if let (Some(entries), Some(n)) = (field("_entries").filter(|c| c.var_ref > 0), count("_count")) {
                    self.req("variables", json!({ "variablesReference": entries.var_ref }), Pending::NetPreviewEntries { epoch, frame, idx, size: n.clamp(0, 1000) as usize });
                } else {
                    self.net_preview_done(frame, idx, None);
                }
            }
            Pending::NetPreviewItems { epoch, frame, idx, size } => {
                if epoch != self.epoch {
                    return;
                }
                let shown: Vec<String> = body["variables"].as_array().into_iter().flatten().take(size.min(10)).map(|v| parse_var(v).value).collect();
                // Elements that are objects (`{Order}`): their ToString() first.
                let name = self.net_previews.as_ref().and_then(|(_, vars, _)| vars.get(idx)).map(|v| v.name.clone()).unwrap_or_default();
                let frame_id = self.frames.get(frame).map(|f| f.id);
                let objects: Vec<usize> = shown.iter().enumerate().filter(|(_, v)| is_net_type_only(v)).map(|(i, _)| i).collect();
                if !objects.is_empty() && is_identifier(&name) && frame_id.is_some() {
                    self.net_preview_items.insert(idx, (shown, objects.len(), size));
                    for i in objects {
                        let args = json!({ "expression": format!("{name}[{i}].ToString()"), "frameId": frame_id, "context": "hover" });
                        self.req("evaluate", args, Pending::NetItemToString { epoch, frame, idx, i });
                    }
                    return;
                }
                let more = if size > 10 { ", …" } else { "" };
                self.net_preview_done(frame, idx, Some(format!("[{}{more}]  Count = {size}", shown.join(", "))));
            }
            Pending::NetPreviewEntries { epoch, frame, idx, size } => {
                if epoch != self.epoch {
                    return;
                }
                let refs: Vec<i64> = body["variables"].as_array().into_iter().flatten().take(size.min(10)).map(|v| parse_var(v).var_ref).filter(|r| *r > 0).collect();
                if refs.is_empty() {
                    self.net_preview_done(frame, idx, Some(format!("{{}}  Count = {size}")));
                    return;
                }
                self.net_preview_dicts.insert(idx, (vec![None; refs.len()], refs.len(), size));
                for (i, r) in refs.into_iter().enumerate() {
                    self.req("variables", json!({ "variablesReference": r }), Pending::NetPreviewEntry { epoch, frame, idx, i });
                }
            }
            Pending::NetPreviewEntry { epoch, frame, idx, i } => {
                if epoch != self.epoch {
                    return;
                }
                let kids: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().map(parse_var).collect()).unwrap_or_default();
                let get = |n: &str| kids.iter().find(|k| k.name.eq_ignore_ascii_case(n)).map(|k| k.value.clone());
                let free = get("next").and_then(|v| v.trim().parse::<i64>().ok()).is_some_and(|n| n < -1);
                // A Dictionary entry has key and value; a HashSet entry only a value.
                let pair = if free {
                    None
                } else {
                    match (get("key"), get("value")) {
                        (Some(k), Some(v)) => Some((k, v)),
                        (None, Some(v)) => Some((String::new(), v)),
                        _ => None,
                    }
                };
                let Some((pairs, left, size)) = self.net_preview_dicts.get_mut(&idx) else { return };
                if let Some(slot) = pairs.get_mut(i) {
                    *slot = pair;
                }
                *left -= 1;
                if *left == 0 {
                    let size = *size;
                    let (pairs, ..) = self.net_preview_dicts.remove(&idx).unwrap();
                    let shown: Vec<String> = pairs.into_iter().flatten().map(|(k, v)| if k.is_empty() { v } else { format!("{k}: {v}") }).collect();
                    let more = if size > 10 { ", …" } else { "" };
                    self.net_preview_done(frame, idx, Some(format!("{{{}{more}}}  Count = {size}", shown.join(", "))));
                }
            }
            Pending::NetList { epoch, node, size } => {
                if epoch != self.epoch {
                    return;
                }
                let children: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().take(size).map(parse_var).collect()).unwrap_or_default();
                self.out.send(Update::Children { node, children });
            }
            Pending::NetDictEntries { epoch, node, size } => {
                if epoch != self.epoch {
                    return;
                }
                let entries: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().take(size).map(parse_var).collect()).unwrap_or_default();
                let refs: Vec<i64> = entries.iter().map(|e| e.var_ref).filter(|r| *r > 0).collect();
                if refs.is_empty() {
                    self.out.send(Update::Children { node, children: vec![] });
                    return;
                }
                self.net_dicts.insert(node, (vec![None; refs.len()], refs.len()));
                for (idx, r) in refs.into_iter().enumerate() {
                    self.req("variables", json!({ "variablesReference": r }), Pending::NetDictEntry { epoch, node, idx });
                }
            }
            Pending::NetDictEntry { epoch, node, idx } => {
                if epoch != self.epoch {
                    return;
                }
                let kids: Vec<VarNode> = body["variables"].as_array().map(|a| a.iter().map(parse_var).collect()).unwrap_or_default();
                let get = |n: &str| kids.iter().find(|k| k.name.eq_ignore_ascii_case(n));
                // A removed entry (`next` < -1) is a free slot, not a row.
                let free = get("next").and_then(|k| k.value.trim().parse::<i64>().ok()).is_some_and(|n| n < -1);
                let row = match (get("key"), get("value")) {
                    (Some(k), Some(v)) if !free => Some(VarNode { name: k.value.clone(), value: v.value.clone(), type_name: v.type_name.clone(), var_ref: v.var_ref, indexed: v.indexed }),
                    _ => None,
                };
                // Objective-C: `@"tea" = (int)4`, not their addresses.
                let row = row.map(|mut r| {
                    if self.config.kind_is_objc() {
                        objc_value(&mut r);
                        let mut key = VarNode { name: String::new(), value: r.name.clone(), type_name: get("key").map(|k| k.type_name.clone()).unwrap_or_default(), var_ref: 0, indexed: None };
                        objc_value(&mut key);
                        r.name = key.value;
                    }
                    r
                });
                let Some((rows, left)) = self.net_dicts.get_mut(&node) else { return };
                if let Some(slot) = rows.get_mut(idx) {
                    *slot = row;
                }
                *left -= 1;
                if *left == 0 {
                    let (rows, _) = self.net_dicts.remove(&node).unwrap();
                    self.out.send(Update::Children { node, children: rows.into_iter().flatten().collect() });
                }
            }
            Pending::Disconnect => self.finish("detached".into()),
            Pending::Ignore => {
                if !ok {
                    let cmd = m["command"].as_str().unwrap_or("request");
                    self.out.send(Update::Output { category: "stderr".into(), text: format!("{cmd}: {}", wire::error_text(m)) });
                }
            }
        }
    }

    fn event(&mut self, name: &str, b: &J) {
        match name {
            "kernway/probe" => self.out.send(Update::Probe(b.clone())),
            "initialized" => {
                let files: Vec<(PathBuf, Vec<SourceBp>)> = self.bps.iter().map(|(p, v)| (p.clone(), v.clone())).collect();
                for (p, v) in files {
                    self.send_breakpoints(&p, &v);
                }
                self.send_exception_filters();
                self.send_probes();
                if self.caps["supportsConfigurationDoneRequest"].as_bool().unwrap_or(false) {
                    self.req("configurationDone", json!({}), Pending::Ignore);
                }
                self.configured = true;
                self.out.send(Update::Running);
            }
            "stopped" => {
                let reason = match (b["reason"].as_str(), b["text"].as_str()) {
                    (Some(r), Some(t)) => format!("{r}: {t}"),
                    (Some(r), None) => r.to_string(),
                    _ => "paused".into(),
                };
                let t = b["threadId"].as_i64().or_else(|| self.current_thread()).unwrap_or(0);
                // Nim: a breakpoint whose condition kernway checks — read it
                // in the stopped frame first; a false one goes on unseen.
                if let Some(cond) = b["hitBreakpointIds"].as_array().into_iter().flatten().filter_map(|i| i.as_i64()).find_map(|i| self.nim_conds.get(&i).cloned()) {
                    self.req("stackTrace", json!({ "threadId": t, "startFrame": 0, "levels": 1 }), Pending::CondStack { thread: t, cond, reason });
                    return;
                }
                self.on_stopped(t, reason, b);
            }
            "continued" => {
                let t = b["threadId"].as_i64();
                if b["allThreadsContinued"].as_bool().unwrap_or(false) {
                    self.stopped.clear();
                } else if let Some(t) = t {
                    self.stopped.retain(|(x, _)| *x != t);
                }
                if self.stopped.is_empty() {
                    self.epoch += 1;
                    self.out.send(Update::Resumed);
                }
            }
            "breakpoint" => {
                let bp = &b["breakpoint"];
                if let Some(id) = bp["id"].as_i64().and_then(|a| self.adapter_bp.get(&a).copied()) {
                    self.out.send(Update::BreakpointVerified {
                        id,
                        verified: bp["verified"].as_bool().unwrap_or(false),
                        line: bp["line"].as_u64().map(|l| l as u32),
                        message: bp["message"].as_str().map(String::from),
                    });
                }
            }
            "output" => {
                let cat = b["category"].as_str().unwrap_or("console");
                if cat == "telemetry" {
                    return;
                }
                let text = b["output"].as_str().unwrap_or("").trim_end_matches(['\n', '\r']).to_string();
                for line in text.lines() {
                    self.out.send(Update::Output { category: cat.into(), text: line.to_string() });
                }
            }
            "thread" => {
                if b["reason"] == "exited"
                    && let Some(t) = b["threadId"].as_i64()
                {
                    self.thread_names.remove(&t);
                }
            }
            "terminated" => self.finish("program terminated".into()),
            "exited" => {
                let code = b["exitCode"].as_i64().unwrap_or(0);
                self.out.send(Update::Output { category: "console".into(), text: format!("Process exited with code {code}") });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod go_tests {
    use super::*;

    /// Purpose: Go's values look like every other language's (they showed
    /// Delve's own text: `[]int len: 3, cap: 3, [10,20,30]`, `["tea": 4, ]`).
    /// Input: Delve's value strings, as seen in the real Debug window.
    /// Expected: the elements with ", ", Go's `len`, maps in braces, strings
    /// with commas kept whole; other debuggers' values untouched.
    #[test]
    fn delve_values_and_threads_read_like_the_other_languages() {
        assert_eq!(clean_value("[]int len: 3, cap: 3, [10,20,30]"), "[10, 20, 30]  len = 3");
        assert_eq!(clean_value("[3]int [4,5,6]"), "[4, 5, 6]");
        assert_eq!(clean_value(r#"map[string]int ["tea": 4, ]"#), r#"{"tea": 4}  len = 1"#);
        assert_eq!(clean_value(r#"[]string len: 2, cap: 2, ["a,b","c"]"#), r#"["a,b", "c"]  len = 2"#);
        assert_eq!(clean_value("[]int len: 100, cap: 100, [0,1,2,...+97 more]"), "[0, 1, 2, ...+97 more]  len = 100");
        assert_eq!(clean_value("[]int len: 0, cap: 0, []"), "[]  len = 0");
        // Not Delve's: left alone (Python, JavaScript, Java).
        for v in ["[10, 20, 30]", "{'tea': 4}", "Array(3) [10, 20, 30]", "[1] wrapped"] {
            assert_eq!(clean_value(v), v);
        }
        assert_eq!(go_thread("* [Go 1] main.main (Thread 3260633)").as_deref(), Some("goroutine 1 main.main"));
        assert_eq!(go_thread("main"), None);
    }

    /// Purpose: Rust / C lists under LLDB show their elements (they showed
    /// `size=3` and `int[3] @ 0x16fdfe360`). Input: those values and their
    /// first children. Expected: `[10, 20, 30]  size = 3`, `[4, 5, 6]`; a
    /// HashMap (pairs) and a plain value are not taken for lists.
    #[test]
    fn lldb_lists_show_their_elements() {
        let node = |v: &str, t: &str| VarNode { name: "x".into(), value: v.into(), type_name: t.into(), var_ref: 1, indexed: None };
        let elems: Vec<VarNode> = [10, 20, 30].iter().enumerate().map(|(i, n)| VarNode { name: format!("[{i}]"), value: n.to_string(), type_name: "int".into(), var_ref: 0, indexed: None }).collect();
        assert!(is_lldb_list(&node("size=3", "alloc::vec::Vec<int, alloc::alloc::Global>")));
        assert!(is_lldb_list(&node("int[3] @ 0x16fdfe360", "int[3]")));
        assert!(!is_lldb_list(&node("size=1", "std::collections::hash::map::HashMap<&str, int>")));
        assert!(!is_lldb_list(&node("3", "int")));
        assert_eq!(array_preview("size=3", &elems), "[10, 20, 30]  size = 3");
        assert_eq!(array_preview("size=12", &elems), "[10, 20, 30, …]  size = 12");
        assert_eq!(array_preview("int[3] @ 0x16fdfe360", &elems), "[10, 20, 30]");
    }
}

#[cfg(test)]
mod tests {
    use super::clean_value;

    /// Purpose: Nim's compiled names read as written, and expressions typed
    /// with the written names reach LLDB with the compiled ones. Input: a
    /// Nim frame's variables; `count + 1`, `i == 2`, a string, a member.
    /// Expected: `count`, temporaries gone, the first `i` kept; rewritten.
    #[test]
    fn nim_names_read_as_written() {
        use super::{VarNode, nim_rewrite, nim_tidy, truthy};
        let node = |n: &str| VarNode { name: n.into(), value: "1".into(), type_name: "NI".into(), var_ref: 0, indexed: None };
        let mut vars: Vec<VarNode> = ["count_1", "items_p0", "colontmpD__2", "T2_", "TM__fFGr_9", "nimErr_", "FR_", "i_1", "i_2", "result", "Globals"].iter().map(|n| node(n)).collect();
        let names = nim_tidy(&mut vars);
        let shown: Vec<&str> = vars.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(shown, ["count", "items", "i", "result", "Globals"]);
        assert_eq!(names["i"], "i_1");
        assert_eq!(nim_rewrite("count + 1", &names), "count_1 + 1");
        assert_eq!(nim_rewrite("i == 2 and items.len > count", &names), "i_1 == 2 and items_p0.len > count_1");
        assert_eq!(nim_rewrite("\"count\" == x", &names), "\"count\" == x");
        assert!(truthy("true") && truthy("(bool) true") && truthy("1"));
        assert!(!truthy("false") && !truthy("0") && !truthy("(bool) false"));
    }

    #[test]
    fn objective_c_values_read_as_written() {
        use super::{VarNode, objc_text, objc_value};
        let v = |value: &str, ty: &str| {
            let mut n = VarNode { name: "x".into(), value: value.into(), type_name: ty.into(), var_ref: 0, indexed: None };
            objc_value(&mut n);
            n.value
        };
        assert_eq!(v("0x0000000000000000", "NSString *"), "nil");
        assert_eq!(v("0x0000000100001164", "int (^)(int)"), "block @ 0x0000000100001164");
        assert_eq!(v("0x0000000100004088", "NSString *"), "0x0000000100004088", "an object: its description is asked for");
        assert_eq!(v("0", "int"), "0");
        assert_eq!(v("0x00000001000040e8 @\"tea\"", "NSString *"), "@\"tea\"");
        assert_eq!(v("0x0000000100004200 (int)4", "NSNumber *"), "(int)4");
        assert_eq!(v("0x00000001000042a8 1 key/value pair", "NSDictionary *"), "1 key/value pair");
        assert_eq!(objc_text("0x000000010065ff30 @\"Order(7, ann)\""), Some("Order(7, ann)".into()));
        assert_eq!(objc_text("@\"\""), None);
        assert_eq!(objc_text("error: no member"), None);
    }

    #[test]
    fn lldb_values_read_like_java() {
        assert_eq!(clean_value("0 false"), "false");
        assert_eq!(clean_value("1 true"), "true");
        assert_eq!(clean_value("(Int) $R0 = 10800"), "10800");
        assert_eq!(clean_value("(Bool) $R3 = 1 true"), "true");
        assert_eq!(clean_value("(String) $R1 = \"a = b\""), "\"a = b\"");
        // Left alone: real values that only look similar.
        assert_eq!(clean_value("12"), "12");
        assert_eq!(clean_value("\"0 false\""), "\"0 false\"");
        assert_eq!(clean_value("(x = 1, y = 2)"), "(x = 1, y = 2)");
        assert_eq!(clean_value("size=3"), "size=3");
    }
}
