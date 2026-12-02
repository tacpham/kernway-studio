//! JDWP → DAP adapter. kernway's UI only speaks DAP; Java is "just another
//! adapter", served in-process (zero IPC) or over stdio (`kernway --jdwp-dap`)
//! so other editors can use it too.
//!
//! # The translation problem
//! DAP talks about *files and lines*; JDWP talks about *classes, methods and
//! bytecode indexes*. Most of this file is that mapping:
//! * a breakpoint at `com/acme/Foo.java:42` → find loaded classes whose
//!   source is `Foo.java` (including nested/anonymous `Foo$1`), look up each
//!   method's line table, and set a JDWP BREAKPOINT EventRequest at the first
//!   code index of line 42. Classes that are not loaded yet get a
//!   CLASS_PREPARE request; the breakpoint is installed when the JVM loads
//!   them (that is how breakpoints in startup code work);
//! * a stop → `stopped` event; `stackTrace` → JDWP frames + line tables +
//!   source path mapping (via `sourceRoots`); `variables` → frame slots,
//!   object fields, array regions — all paged so huge stacks/arrays stay cheap;
//! * steps → SINGLE_STEP requests with class exclusion filters (JDK and
//!   framework code is skipped, like IntelliJ's "Do not step into").
//!
//! # Launch vs attach
//! *Attach* connects to a JVM already started with `-agentlib:jdwp=…`.
//! *Launch* ("debug from startup") spawns the program itself with
//! `suspend=y` (the `${jdwpAgent}` placeholder), connects in the background,
//! sets breakpoints while the VM is frozen, and only then lets it run.
//!
//! Implements the generic [`DebugAdapter`] interface. Supported requests:
//! initialize, launch, attach, setBreakpoints, setExceptionBreakpoints,
//! configurationDone, threads, stackTrace (paged), scopes, variables (paged),
//! evaluate, continue, next, stepIn, stepOut, pause, disconnect.
//!
//! Breakpoint conditions, hit counts and logpoints: JDWP has no expression
//! evaluator, so the breakpoint always suspends the thread and the adapter
//! decides ([`BpOptions::decide`], evaluated against the frame by
//! [`super::eval::JavaEnv`]) whether to report a stop, print a log line, or
//! silently resume.

use super::client::{Client, Event, Incoming, LineTable, MethodInfo, Modifier};
use super::protocol::{event_kind as ek, step, suspend, tag, tag_for_signature, *};
use crate::dap::expr::{self, BpOptions, Decision};
use crate::dap::server::{self, AdapterCtx, BackendSender, DebugAdapter};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value as J, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// Default step filters (framework/JDK code is skipped when stepping).
pub const DEFAULT_STEP_FILTERS: &[&str] = &[
    "java.*", "javax.*", "jakarta.*", "jdk.*", "sun.*", "com.sun.*", "org.springframework.*", "org.jboss.*",
    "org.wildfly.*", "io.undertow.*", "org.hibernate.*", "org.apache.*", "net.bytebuddy.*",
    // Other JVM languages' runtimes: Kotlin puts `Intrinsics.checkNotNullParameter`
    // first in every function, Groovy and Scala their own call sites.
    "kotlin.*", "kotlinx.*", "groovy.*", "org.codehaus.groovy.*", "scala.*",
];

/// Everything that can wake the adapter besides DAP requests.
pub enum Backend {
    Jdwp(Incoming),
    /// Debuggee process output (launch mode).
    Output { line: String, stderr: bool },
    /// Background connect finished (launch mode).
    Connected(Result<Arc<Client>, String>),
    /// Debuggee process exited (launch mode).
    Exited(Option<i32>),
}

/// Run the JDWP adapter in-process. Returns the sender for DAP requests.
pub fn spawn(out: impl Fn(J) + Send + 'static, closed: impl FnOnce(String) + Send + 'static) -> Sender<J> {
    server::spawn::<JdwpAdapter>(JdwpAdapter::new, out, closed)
}

/// This adapter for a debug session: in-process ([`crate::dap::transport::AdapterSpec::Builtin`]).
pub fn spec() -> crate::dap::transport::AdapterSpec {
    crate::dap::transport::AdapterSpec::Builtin(crate::dap::transport::BuiltinAdapter { name: "built-in JDWP adapter", spawn: |out, closed| spawn(out, closed) })
}

/// `kernway --jdwp-dap`: standard DAP over stdio for other editors.
pub fn serve_stdio() {
    server::serve_stdio::<JdwpAdapter>(JdwpAdapter::new);
}

#[derive(Default)]
struct ClassInfo {
    signature: String,
    source_file: Option<String>,
    methods: Option<Vec<MethodInfo>>,
    lines: HashMap<MethodId, Option<LineTable>>,
}

struct Bp {
    rel_path: String,
    line: u32,
    /// condition / hit count / log message — evaluated here, JDWP has no expressions.
    opts: BpOptions,
    requests: Vec<i32>,
    installed_on: HashSet<RefTypeId>,
}

/// A smart-log probe point (see `crate::probes`): a method whose entry is
/// observed with a non-suspending breakpoint.
struct ProbePoint {
    def: J,
    class: String,
    method: String,
    args: Option<usize>,
    signature: Option<String>,
    installed_on: HashSet<RefTypeId>,
}

#[derive(Clone)]
enum VarRef {
    Locals { thread: ThreadId, frame: FrameId, loc: Location },
    Object(ObjectId),
    /// A java.util.Collection / Map shown as its elements (IntelliJ's view),
    /// not its fields (`elementData`, `modCount`…).
    Collection { obj: ObjectId, map: bool },
}

/// What a class is, for the collection view.
#[derive(Clone, Copy, PartialEq, Debug)]
enum CollKind {
    Collection,
    Map,
    /// Scala's own collections (`scala.collection.Iterable` / `Map`): no
    /// `toArray()` without arguments, read through their `iterator()`.
    ScalaSeq,
    ScalaMap,
    Other,
}

pub struct JdwpAdapter {
    backend: BackendSender<Backend>,
    /// Process we started in launch mode (killed on disconnect).
    process: Option<Arc<std::sync::Mutex<std::process::Child>>>,
    /// JDWP events that raced ahead of `Connected` (e.g. VM_START) — replayed once connected.
    early_events: Vec<Vec<u8>>,
    c: Option<Arc<Client>>,
    step_filters: Vec<String>,
    /// `com/acme/Foo.java` -> local file, from sourceRoots and breakpoint files.
    sources: HashMap<String, PathBuf>,
    bps: HashMap<i64, Bp>,
    probes: Vec<ProbePoint>,
    /// BREAKPOINT request id → probe index.
    probe_requests: HashMap<i32, usize>,
    /// CLASS_PREPARE requests armed for probe classes, by class name.
    probe_prepare: HashMap<String, i32>,
    by_file: HashMap<PathBuf, Vec<i64>>,
    next_bp: i64,
    prepare: HashMap<String, Vec<i32>>,
    classes: HashMap<RefTypeId, ClassInfo>,
    exception_requests: Vec<i32>,
    step_request: Option<i32>,
    /// Step Into's second request: the first entry, on the stepping thread,
    /// into a method of a class the step filters keep. A call that goes
    /// through a filtered runtime (Groovy's call sites, a Clojure var, a
    /// proxy) makes the JVM step *out* of the filtered frame — it never
    /// reaches the user's method; this request catches it on the way in.
    entry_request: Option<i32>,
    /// Step Over / Out: the JVM is not given the step filters (returning into
    /// a filtered caller — Groovy's call sites — it would step out of that
    /// too, up and out of the program); a step that lands in a filtered class
    /// steps out again from there, here.
    stepping_out_of_filtered: bool,
    /// A step that landed before a method's first line goes on to it with this
    /// one-shot breakpoint; when it is hit, the step ends there.
    step_bp: Option<i32>,
    frames: HashMap<i64, (ThreadId, FrameId, Location)>,
    /// DAP frame handle → depth, so ids can be re-resolved after a method invocation.
    frame_depth: HashMap<i64, i32>,
    refs: HashMap<i64, VarRef>,
    obj_refs: HashMap<ObjectId, i64>,
    /// The paused thread whose locals were shown last: where the collection
    /// view calls size() / toArray().
    view_thread: Option<ThreadId>,
    /// Collection / Map / neither, per class (asked once).
    coll_kinds: HashMap<RefTypeId, CollKind>,
    /// Every type a class is (itself, its superclasses, all their interfaces), by signature.
    type_sigs: HashMap<RefTypeId, Vec<(RefTypeId, String)>>,
    /// A value being summed up from its children (a Clojure record): how deep, so nested ones stop.
    glance_depth: u8,
    next_handle: i64,
    suspended: HashSet<ThreadId>,
    thread_names: HashMap<ThreadId, String>,
    vm_suspended_at_start: bool,
    configured: bool,
}

impl JdwpAdapter {
    pub fn new(backend: BackendSender<Backend>) -> Self {
        Self {
            backend,
            process: None,
            early_events: vec![],
            c: None,
            step_filters: DEFAULT_STEP_FILTERS.iter().map(|s| s.to_string()).collect(),
            sources: HashMap::new(),
            bps: HashMap::new(),
            probes: vec![],
            probe_requests: HashMap::new(),
            probe_prepare: HashMap::new(),
            by_file: HashMap::new(),
            next_bp: 1,
            prepare: HashMap::new(),
            classes: HashMap::new(),
            exception_requests: vec![],
            step_request: None,
            entry_request: None,
            stepping_out_of_filtered: false,
            step_bp: None,
            frames: HashMap::new(),
            frame_depth: HashMap::new(),
            refs: HashMap::new(),
            obj_refs: HashMap::new(),
            view_thread: None,
            coll_kinds: HashMap::new(),
            type_sigs: HashMap::new(),
            glance_depth: 0,
            next_handle: 1,
            suspended: HashSet::new(),
            thread_names: HashMap::new(),
            vm_suspended_at_start: false,
            configured: false,
        }
    }

    fn c(&self) -> Result<Arc<Client>> {
        self.c.clone().ok_or_else(|| anyhow!("not attached"))
    }

    // ---------------- attach ----------------

    fn do_attach(&mut self, ctx: &mut AdapterCtx, a: &J) -> Result<J> {
        let host = a["hostName"].as_str().or(a["host"].as_str()).unwrap_or("localhost").to_string();
        let port = a["port"].as_u64().or_else(|| a["port"].as_str().and_then(|s| s.parse().ok())).unwrap_or(5005);
        if let Some(f) = a["stepFilters"].as_array() {
            self.step_filters = f.iter().filter_map(|s| s.as_str().map(String::from)).collect();
        }
        let mut roots: Vec<PathBuf> = vec![];
        for key in ["sourceRoots", "sourcePaths"] {
            if let Some(arr) = a[key].as_array() {
                roots.extend(arr.iter().filter_map(|v| v.as_str().map(PathBuf::from)));
            }
        }
        if let Some(r) = a["projectRoot"].as_str().or(a["cwd"].as_str()) {
            roots.push(PathBuf::from(r));
        }
        for r in roots {
            index_sources(&r, &mut self.sources);
        }
        let addr = format!("{host}:{port}");
        let backend = self.backend.clone();
        let c = Client::connect(&addr, move |inc| {
            backend.send(Backend::Jdwp(inc));
        })?;
        let vm = c.version().unwrap_or_else(|_| "JVM".into());
        self.c = Some(c);
        ctx.log(format!("Connected to {addr} ({vm})"));
        Ok(json!({}))
    }

    // ---------------- launch ----------------

    /// Start the program ourselves with the JDWP agent (`suspend=y`), so even
    /// startup code (constructors, @PostConstruct, static init) can be debugged.
    /// `command` is any shell command containing `${jdwpAgent}`; `jar` or
    /// `mainClass` + `classPaths` build a plain `java` command instead.
    /// Start the program and connect to it. Two ways to get a debug port:
    /// * `${jdwpAgent}` in `command` or in an `env` value (e.g. Tomcat's
    ///   `CATALINA_OPTS`, WildFly's `JAVA_OPTS`): kernway picks a free port and
    ///   injects `-agentlib:jdwp=…,suspend=y` — the VM waits for breakpoints, so
    ///   startup code (servlet `init`, Spring beans…) can be debugged;
    /// * no placeholder but a `port`: the program opens its own debug port
    ///   (`asadmin start-domain --debug`, `catalina.sh jpda run`,
    ///   `standalone.sh --debug`); kernway connects as soon as it listens.
    fn do_launch(&mut self, ctx: &mut AdapterCtx, a: &J) -> Result<J> {
        let free_port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let port = free_port;
        let agent = format!("-agentlib:jdwp=transport=dt_socket,server=y,suspend=y,address=127.0.0.1:{port}");
        let java = a["javaExec"].as_str().unwrap_or("java");
        let args = a["args"].as_array().map(|v| v.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let vm_args = a["vmArgs"].as_str().unwrap_or("");
        let template = if let Some(c) = a["command"].as_str() {
            c.to_string()
        } else if let Some(jar) = a["jar"].as_str() {
            format!("{java} ${{jdwpAgent}} {vm_args} -jar \"{jar}\" {args}")
        } else if let Some(main) = a["mainClass"].as_str() {
            let sep = if cfg!(windows) { ";" } else { ":" };
            let cp = a["classPaths"].as_array().map(|v| v.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(sep)).unwrap_or_else(|| ".".into());
            format!("{java} ${{jdwpAgent}} {vm_args} -cp \"{cp}\" {main} {args}")
        } else {
            bail!("launch needs \"command\" (with ${{jdwpAgent}}), \"jar\" or \"mainClass\"");
        };
        let env_has_agent = a["env"].as_object().is_some_and(|e| e.values().any(|v| v.as_str().is_some_and(|v| v.contains("${jdwpAgent}"))));
        let own_port = a["port"].as_u64().filter(|p| *p > 0 && *p < 65536).map(|p| p as u16);
        let port = if template.contains("${jdwpAgent}") || env_has_agent {
            port
        } else if let Some(p) = own_port {
            p
        } else {
            bail!(
                "put ${{jdwpAgent}} where the debug agent goes (in \"command\" or an \"env\" value, e.g. java ${{jdwpAgent}} -jar app.jar), \
                 or set \"port\" if the program opens its own debug port"
            );
        };
        let host = if own_port == Some(port) && port != free_port {
            a["hostName"].as_str().unwrap_or("127.0.0.1").to_string()
        } else {
            "127.0.0.1".to_string()
        };
        let cmd = template.replace("${jdwpAgent}", &agent);
        if let Some(f) = a["stepFilters"].as_array() {
            self.step_filters = f.iter().filter_map(|s| s.as_str().map(String::from)).collect();
        }
        let cwd = a["cwd"].as_str().or(a["projectRoot"].as_str()).map(PathBuf::from);
        let mut roots: Vec<PathBuf> = vec![];
        for key in ["sourceRoots", "sourcePaths"] {
            if let Some(arr) = a[key].as_array() {
                roots.extend(arr.iter().filter_map(|v| v.as_str().map(PathBuf::from)));
            }
        }
        roots.extend(cwd.clone());
        for r in roots {
            index_sources(&r, &mut self.sources);
        }

        let mut command = crate::console::shell_command(&cmd);
        command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        if let Some(d) = &cwd {
            command.current_dir(d);
        }
        if let Some(env) = a["env"].as_object() {
            for (k, v) in env {
                let v = v.as_str().map(String::from).unwrap_or_else(|| v.to_string());
                command.env(k, v.replace("${jdwpAgent}", &agent));
            }
        }
        let mut child = command.spawn().map_err(|e| anyhow!("cannot start `{cmd}`: {e}"))?;
        ctx.log(format!("$ {cmd}"));
        for (pipe, stderr) in [
            (child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), false),
            (child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), true),
        ] {
            let Some(pipe) = pipe else { continue };
            let b = self.backend.clone();
            std::thread::spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
                    if !b.send(Backend::Output { line, stderr }) {
                        break;
                    }
                }
            });
        }
        let child = Arc::new(std::sync::Mutex::new(child));
        self.process = Some(child.clone());

        // Connect in the background (Maven may build/download for minutes);
        // output keeps streaming meanwhile. `initialized` is sent once connected.
        let b = self.backend.clone();
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
            loop {
                if let Ok(Some(st)) = child.lock().unwrap().try_wait() {
                    b.send(Backend::Connected(Err(format!("process exited ({st}) before the debugger could connect"))));
                    b.send(Backend::Exited(st.code()));
                    return;
                }
                let b2 = b.clone();
                match Client::connect(&format!("{host}:{port}"), move |inc| {
                    b2.send(Backend::Jdwp(inc));
                }) {
                    Ok(c) => {
                        b.send(Backend::Connected(Ok(c)));
                        break;
                    }
                    Err(e) if std::time::Instant::now() > deadline => {
                        b.send(Backend::Connected(Err(format!("{e:#}"))));
                        return;
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(250)),
                }
            }
            // Report the exit code when the program finishes.
            loop {
                std::thread::sleep(std::time::Duration::from_millis(300));
                match child.lock().unwrap().try_wait() {
                    Ok(Some(st)) => {
                        b.send(Backend::Exited(st.code()));
                        return;
                    }
                    Ok(None) => {}
                    Err(_) => return,
                }
            }
        });
        Ok(json!({}))
    }

    /// Stop the program we launched — the whole process tree, because servers
    /// are usually started through scripts (catalina.sh, standalone.sh, asadmin).
    fn kill_process(&mut self) {
        if let Some(p) = self.process.take() {
            crate::console::kill_tree(&mut p.lock().unwrap());
        }
    }

    // ---------------- breakpoints ----------------

    fn class_base(rel_path: &str) -> String {
        let stem = rel_path.rsplit_once('.').filter(|(_, e)| crate::project::JVM_SOURCE_EXTS.contains(e)).map(|(s, _)| s).unwrap_or(rel_path);
        stem.replace(['/', '\\'], ".")
    }

    fn do_set_breakpoints(&mut self, a: &J) -> Result<J> {
        let path = PathBuf::from(a["source"]["path"].as_str().ok_or_else(|| anyhow!("source.path required"))?);
        let rel = crate::project::rel_path_from_file(&path)
            .unwrap_or_else(|| path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        self.sources.entry(rel.clone()).or_insert_with(|| path.clone());

        // Replace all breakpoints of this file (DAP semantics).
        for id in self.by_file.remove(&path).unwrap_or_default() {
            if let Some(bp) = self.bps.remove(&id)
                && let Some(c) = &self.c
            {
                for r in bp.requests {
                    let _ = c.clear_event(ek::BREAKPOINT, r);
                }
            }
        }
        // DAP `breakpoints` (SourceBreakpoint objects) or the legacy `lines` array.
        let specs: Vec<J> = a["breakpoints"]
            .as_array()
            .cloned()
            .or_else(|| a["lines"].as_array().map(|v| v.iter().map(|l| json!({ "line": l })).collect()))
            .unwrap_or_default();
        let mut out = vec![];
        let mut ids = vec![];
        for spec in specs {
            let Some(line) = spec["line"].as_u64().map(|l| l as u32) else { continue };
            let id = self.next_bp;
            self.next_bp += 1;
            let opts = match BpOptions::from_dap(&spec) {
                Ok(o) => o,
                Err(e) => {
                    // Invalid condition: report it, do not install a breakpoint that would misbehave.
                    out.push(json!({ "id": id, "verified": false, "line": line, "message": format!("{e:#}") }));
                    continue;
                }
            };
            self.bps.insert(id, Bp { rel_path: rel.clone(), line, opts, requests: vec![], installed_on: HashSet::new() });
            ids.push(id);
            self.resolve_bp(id);
            let bp = &self.bps[&id];
            let verified = !bp.requests.is_empty();
            let mut j = json!({ "id": id, "verified": verified, "line": line });
            if !verified {
                // Class loaded but no code on that line → it can never hit (IntelliJ says the same).
                j["message"] = json!(if !bp.installed_on.is_empty() {
                    format!("No executable code at line {line} (declarations, blank lines and comments cannot stop)")
                } else if self.c.is_some() {
                    "Class not loaded yet — the breakpoint is set as soon as the JVM loads it".to_string()
                } else {
                    "Waiting for the debugger to connect".to_string()
                });
            }
            out.push(j);
        }
        self.by_file.insert(path, ids);
        Ok(json!({ "breakpoints": out }))
    }

    /// Install in loaded classes and arm CLASS_PREPARE for future ones.
    fn resolve_bp(&mut self, id: i64) {
        let Some(c) = self.c.clone() else { return };
        let rel = self.bps[&id].rel_path.clone();
        let base = Self::class_base(&rel);
        // The classes a file compiles to: `Shop.java` → Shop (and its nested
        // classes); `Shop.kt` also → ShopKt, where Kotlin puts the file's
        // top-level functions (`fun main`).
        let mut bases = vec![base.clone()];
        if rel.ends_with(".kt") {
            bases.push(format!("{base}Kt"));
        }
        // …and any class compiled from this file whatever its name (a Kotlin
        // file's classes, a second top-level class in a Java file): by the
        // source file name the class records.
        let file_name = rel.rsplit(['/', '\\']).next().unwrap_or(&rel).to_string();
        let key = format!("source:{file_name}");
        if let std::collections::hash_map::Entry::Vacant(e) = self.prepare.entry(key) {
            e.insert(c.set_event(ek::CLASS_PREPARE, suspend::EVENT_THREAD, &[Modifier::SourceNameMatch(file_name.clone())]).into_iter().collect());
        }
        for b in &bases {
            if !self.prepare.contains_key(b) {
                let mut reqs = vec![];
                for pat in [b.clone(), format!("{b}$*")] {
                    if let Ok(r) = c.set_event(ek::CLASS_PREPARE, suspend::EVENT_THREAD, &[Modifier::ClassMatch(pat)]) {
                        reqs.push(r);
                    }
                }
                self.prepare.insert(b.clone(), reqs);
            }
        }
        let mut types = vec![];
        for b in &bases {
            let sig = format!("L{};", b.replace('.', "/"));
            if let Ok(found) = c.classes_by_signature(&sig) {
                for (_, rt) in found {
                    types.push(rt);
                    collect_nested(&c, rt, &mut types, 0);
                }
            }
        }
        for rt in types {
            self.install(id, rt);
        }
    }

    fn install(&mut self, id: i64, rt: RefTypeId) {
        let Some(c) = self.c.clone() else { return };
        let Some(bp) = self.bps.get(&id) else { return };
        if bp.installed_on.contains(&rt) {
            return;
        }
        let line = bp.line as i32;
        let file_name = bp.rel_path.rsplit('/').next().unwrap_or("").to_string();
        if let Some(src) = self.class(rt).source_file.clone()
            && src != file_name
        {
            return;
        }
        let mut locs = vec![];
        for m in self.methods(rt) {
            if let Some(lt) = self.line_table(rt, m.id)
                && let Some(idx) = lt.lines.iter().filter(|(_, l)| *l == line).map(|(i, _)| *i).min()
            {
                locs.push(Location { type_tag: 1, class_id: rt, method_id: m.id, index: idx });
            }
        }
        let mut reqs = vec![];
        for loc in locs {
            if let Ok(r) = c.set_event(ek::BREAKPOINT, suspend::EVENT_THREAD, &[Modifier::LocationOnly(loc)]) {
                reqs.push(r);
            }
        }
        let bp = self.bps.get_mut(&id).unwrap();
        bp.installed_on.insert(rt);
        bp.requests.extend(reqs);
    }

    fn do_set_exception_breakpoints(&mut self, a: &J) -> Result<J> {
        let c = self.c()?;
        for r in self.exception_requests.drain(..) {
            let _ = c.clear_event(ek::EXCEPTION, r);
        }
        let mut wanted: Vec<(String, Option<String>)> = vec![];
        if let Some(f) = a["filters"].as_array() {
            wanted.extend(f.iter().filter_map(|x| x.as_str().map(|s| (s.to_string(), None))));
        }
        if let Some(f) = a["filterOptions"].as_array() {
            wanted.extend(f.iter().filter_map(|o| {
                Some((o["filterId"].as_str()?.to_string(), o["condition"].as_str().map(String::from)))
            }));
        }
        for (id, cond) in wanted {
            match id.as_str() {
                "uncaught" => {
                    let m = [Modifier::ExceptionOnly { ref_type: 0, caught: false, uncaught: true }];
                    self.exception_requests.push(c.set_event(ek::EXCEPTION, suspend::EVENT_THREAD, &m)?);
                }
                "thrown-in" => {
                    let pats = cond.unwrap_or_else(|| "*".into());
                    for p in pats.split([',', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
                        let m = [
                            Modifier::ExceptionOnly { ref_type: 0, caught: true, uncaught: true },
                            Modifier::ClassMatch(p.to_string()),
                        ];
                        self.exception_requests.push(c.set_event(ek::EXCEPTION, suspend::EVENT_THREAD, &m)?);
                    }
                }
                _ => {}
            }
        }
        Ok(json!({}))
    }

    // ---------------- class metadata cache ----------------

    fn class(&mut self, rt: RefTypeId) -> &ClassInfo {
        if !self.classes.contains_key(&rt) {
            let c = self.c.clone();
            let info = ClassInfo {
                signature: c.as_ref().and_then(|c| c.signature(rt).ok()).unwrap_or_default(),
                source_file: c.as_ref().and_then(|c| c.source_file(rt).ok()),
                ..Default::default()
            };
            self.classes.insert(rt, info);
        }
        &self.classes[&rt]
    }

    fn methods(&mut self, rt: RefTypeId) -> Vec<MethodInfo> {
        self.class(rt);
        let c = self.c.clone();
        let info = self.classes.get_mut(&rt).unwrap();
        info.methods.get_or_insert_with(|| c.and_then(|c| c.methods(rt).ok()).unwrap_or_default()).clone()
    }

    fn line_table(&mut self, rt: RefTypeId, m: MethodId) -> Option<LineTable> {
        self.class(rt);
        let c = self.c.clone();
        let info = self.classes.get_mut(&rt).unwrap();
        info.lines.entry(m).or_insert_with(|| c.and_then(|c| c.line_table(rt, m).ok())).clone()
    }

    fn line_of(&mut self, loc: &Location) -> i32 {
        self.line_table(loc.class_id, loc.method_id)
            .and_then(|lt| lt.lines.iter().filter(|(i, _)| *i <= loc.index).max_by_key(|(i, _)| *i).map(|(_, l)| *l))
            .unwrap_or(-1)
    }

    // ---------------- probes (smart logging) ----------------

    /// HotSwap: `classes` = [{ name: "com.acme.Order", file: "/…/Order.class" }].
    /// The loaded ones are redefined at once; the others are not loaded yet
    /// (the new class file is what the JVM will load anyway).
    fn redefine_classes(&mut self, a: &J) -> Result<J> {
        let c = self.c()?;
        let mut batch = vec![];
        let mut not_loaded = vec![];
        for x in a["classes"].as_array().into_iter().flatten() {
            let (Some(name), Some(file)) = (x["name"].as_str(), x["file"].as_str()) else { continue };
            let sig = format!("L{};", name.replace('.', "/"));
            let bytes = std::fs::read(file).with_context(|| format!("reading {file}"))?;
            match c.classes_by_signature(&sig)?.first() {
                Some((_, id)) => batch.push((name.to_string(), *id, bytes)),
                None => not_loaded.push(name.to_string()),
            }
        }
        if !batch.is_empty() {
            let pairs: Vec<(RefTypeId, Vec<u8>)> = batch.iter().map(|(_, id, b)| (*id, b.clone())).collect();
            if let Err(e) = c.redefine_classes(&pairs) {
                let msg = format!("{e:#}");
                // JDWP's "schema change" errors: what HotSwap cannot do.
                let why = if ["62", "63", "64", "66", "67", "70", "71", "72"].iter().any(|code| msg.contains(&format!("({code})"))) || msg.to_lowercase().contains("unsupported") {
                    "the change adds, removes or renames a method or field — HotSwap reloads changed method bodies only; restart the debug session for this one"
                } else {
                    "the JVM refused the new classes"
                };
                bail!("{why} ({msg})");
            }
            // The JVM drops the breakpoints of a redefined class, and its
            // line tables changed: forget them and set the breakpoints again
            // (IntelliJ does the same after HotSwap).
            for (_, rt, _) in &batch {
                if let Some(ci) = self.classes.get_mut(rt) {
                    ci.methods = None;
                    ci.lines.clear();
                }
                let ids: Vec<i64> = self.bps.iter().filter(|(_, b)| b.installed_on.contains(rt)).map(|(id, _)| *id).collect();
                for id in ids {
                    let Some(bp) = self.bps.get_mut(&id) else { continue };
                    let on: Vec<RefTypeId> = bp.installed_on.drain().collect();
                    for r in bp.requests.drain(..) {
                        let _ = c.clear_event(ek::BREAKPOINT, r);
                    }
                    for t in on {
                        self.install(id, t);
                    }
                }
                for i in 0..self.probes.len() {
                    if self.probes[i].installed_on.remove(rt) {
                        self.install_probe(i, *rt);
                    }
                }
            }
        }
        Ok(json!({ "reloaded": batch.iter().map(|(n, _, _)| n.clone()).collect::<Vec<_>>(), "notLoaded": not_loaded }))
    }

    /// `kernway/setProbes` `{probes: [point…]}`: replace all probe points.
    fn set_probes(&mut self, a: &J) -> Result<J> {
        if let Some(c) = self.c.clone() {
            for (r, _) in self.probe_requests.drain() {
                let _ = c.clear_event(ek::BREAKPOINT, r);
            }
            for (_, r) in self.probe_prepare.drain() {
                let _ = c.clear_event(ek::CLASS_PREPARE, r);
            }
        }
        self.probes = a["probes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some(ProbePoint {
                    class: p["class"].as_str()?.to_string(),
                    method: p["method"].as_str()?.to_string(),
                    args: p["args"].as_u64().map(|n| n as usize),
                    signature: p["signature"].as_str().map(String::from),
                    def: p.clone(),
                    installed_on: HashSet::new(),
                })
            })
            .collect();
        let Some(c) = self.c.clone() else { return Ok(json!({ "probes": self.probes.len() })) };
        let mut classes: Vec<String> = self.probes.iter().map(|p| p.class.clone()).collect();
        classes.sort();
        classes.dedup();
        for class in classes {
            if let Ok(r) = c.set_event(ek::CLASS_PREPARE, suspend::EVENT_THREAD, &[Modifier::ClassMatch(class.clone())]) {
                self.probe_prepare.insert(class.clone(), r);
            }
            let sig = format!("L{};", class.replace('.', "/"));
            for (_, rt) in c.classes_by_signature(&sig).unwrap_or_default() {
                for i in 0..self.probes.len() {
                    if self.probes[i].class == class {
                        self.install_probe(i, rt);
                    }
                }
            }
        }
        let installed = self.probes.iter().filter(|p| !p.installed_on.is_empty()).count();
        Ok(json!({ "probes": self.probes.len(), "installed": installed }))
    }

    /// Breakpoint at the first instruction of the matching method(s) of `rt`.
    fn install_probe(&mut self, i: usize, rt: RefTypeId) {
        let Some(c) = self.c.clone() else { return };
        if self.probes[i].installed_on.contains(&rt) {
            return;
        }
        self.probes[i].installed_on.insert(rt);
        let (name, args, sig) = (self.probes[i].method.clone(), self.probes[i].args, self.probes[i].signature.clone());
        let methods: Vec<MethodInfo> = self
            .methods(rt)
            .into_iter()
            .filter(|m| m.name == name && m.modifiers & 0x0500 == 0) // not native / abstract
            .filter(|m| sig.as_deref().is_none_or(|s| m.signature == s))
            .filter(|m| args.is_none_or(|n| super::eval::param_sigs(&m.signature).len() == n))
            .collect();
        for m in methods {
            let index = self.line_table(rt, m.id).and_then(|lt| lt.lines.iter().map(|(i, _)| *i).min()).unwrap_or(0);
            let loc = Location { type_tag: 1, class_id: rt, method_id: m.id, index };
            if let Ok(r) = c.set_event(ek::BREAKPOINT, suspend::EVENT_THREAD, &[Modifier::LocationOnly(loc)]) {
                self.probe_requests.insert(r, i);
            }
        }
    }

    /// Evaluate a probe's templates on the stopped thread → event body.
    fn probe_event(&mut self, c: &Client, thread: ThreadId, i: usize) -> J {
        let def = self.probes[i].def.clone();
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let mut body = json!({
            "ts": ts, "kind": def["kind"], "pack": def["pack"],
            "probe": format!("{}.{}", self.probes[i].class, self.probes[i].method),
        });
        // JDWP rejects a length beyond the stack depth: ask for what exists (≤ 40).
        let depth = c.frame_count(thread).unwrap_or(1).clamp(1, 40);
        let frames = c.frames(thread, 0, depth).unwrap_or_default();
        if let Some(&(frame, loc)) = frames.first() {
            let mut env = super::eval::JavaEnv::new(c, thread, frame, 0, loc);
            body["message"] = json!(expr::format_log(def["message"].as_str().unwrap_or(""), &mut env));
            let mut fields = serde_json::Map::new();
            for (k, t) in def["fields"].as_object().into_iter().flatten() {
                let v = expr::format_log(t.as_str().unwrap_or(""), &mut env);
                if v != "null" && !v.is_empty() {
                    fields.insert(k.clone(), json!(v));
                }
            }
            if !fields.is_empty() {
                body["fields"] = J::Object(fields);
            }
        }
        // The caller in the user's code: first frame whose source is in the project.
        for (_, loc) in frames.iter().skip(1) {
            let sig = self.class(loc.class_id).signature.clone();
            let internal = sig.trim_start_matches('L').trim_end_matches(';').to_string();
            let outer = internal.split('$').next().unwrap_or(&internal).to_string();
            let file = self.class(loc.class_id).source_file.clone().unwrap_or_else(|| format!("{}.java", outer.rsplit('/').next().unwrap_or("")));
            let rel = match outer.rfind('/') {
                Some(k) => format!("{}/{file}", &outer[..k]),
                None => file,
            };
            if let Some(path) = self.sources.get(&rel).cloned() {
                let line = self.line_of(loc);
                let method = self.methods(loc.class_id).into_iter().find(|m| m.id == loc.method_id).map(|m| m.name).unwrap_or_default();
                // Plumbing is not "who caused it": servlet filters and lambdas of
                // shared infrastructure (an HTTP client interceptor) are skipped,
                // so an outgoing call points at the controller/service that made it.
                if method.starts_with("lambda$") || method.starts_with("doFilter") || method == "intercept" {
                    continue;
                }
                body["caller"] = json!({ "name": format!("{}.{method}", internal.replace('/', ".")), "line": line, "path": path });
                break;
            }
        }
        let name = match self.thread_names.get(&thread) {
            Some(n) => n.clone(),
            None => {
                let n = c.thread_name(thread).unwrap_or_else(|_| format!("thread-{thread}"));
                self.thread_names.insert(thread, n.clone());
                n
            }
        };
        body["thread"] = json!(name);
        body
    }

    // ---------------- events ----------------

    fn jdwp_events(&mut self, ctx: &mut AdapterCtx, data: &[u8]) -> Result<()> {
        let c = self.c()?;
        let set = c.parse_events(data)?;
        let mut to_resume = vec![];
        for ev in set.events {
            match ev {
                Event::VmStart { .. } => {
                    if set.suspend_policy == suspend::ALL {
                        if self.configured {
                            c.resume_all()?;
                        } else {
                            self.vm_suspended_at_start = true;
                        }
                    }
                }
                Event::VmDeath => {
                    ctx.event("exited", json!({ "exitCode": 0 }));
                }
                Event::ClassPrepare { thread, ref_type, signature, .. } => {
                    let base = signature.trim_start_matches('L').trim_end_matches(';').replace('/', ".");
                    for i in 0..self.probes.len() {
                        if self.probes[i].class == base {
                            self.install_probe(i, ref_type);
                        }
                    }
                    let outer = base.split('$').next().unwrap_or(&base).to_string();
                    // The breakpoints of this class's file: by the class's name
                    // (Shop, ShopKt for Shop.kt) or by its recorded source file.
                    let src = c.source_file(ref_type).ok();
                    let ids: Vec<i64> = self
                        .bps
                        .iter()
                        .filter(|(_, b)| {
                            let cb = Self::class_base(&b.rel_path);
                            let file = b.rel_path.rsplit(['/', '\\']).next().unwrap_or(&b.rel_path);
                            cb == outer || (b.rel_path.ends_with(".kt") && format!("{cb}Kt") == outer) || src.as_deref() == Some(file)
                        })
                        .map(|(i, _)| *i)
                        .collect();
                    for id in ids {
                        let before = self.bps[&id].requests.len();
                        self.install(id, ref_type);
                        let line = self.bps[&id].line;
                        if before == 0 && !self.bps[&id].requests.is_empty() {
                            ctx.breakpoint_changed(id, true, line, None);
                        } else if self.bps[&id].requests.is_empty() && !base.contains('$') && Self::class_base(&self.bps[&id].rel_path) == outer {
                            // (Only the file's own class says so: another class of the same file, loaded
                            // first, has no code there but the breakpoint's class may.)
                            // The top-level class is loaded and has no code on that line.
                            let msg = format!("No executable code at line {line} (declarations, blank lines and comments cannot stop)");
                            ctx.breakpoint_changed(id, false, line, Some(&msg));
                        }
                    }
                    if set.suspend_policy != suspend::NONE {
                        to_resume.push(thread);
                    }
                }
                Event::Breakpoint { thread, request, .. } if self.step_bp == Some(request) => {
                    self.step_bp = None;
                    self.stopped(ctx, thread, "step", None, vec![]);
                }
                Event::Breakpoint { thread, request, .. } if self.probe_requests.contains_key(&request) => {
                    let i = self.probe_requests[&request];
                    let ev = self.probe_event(&c, thread, i);
                    // An empty rendering carries no information (e.g. pgjdbc's internal
                    // executeWithFlags("") inside a prepared statement): skip it.
                    if ev["message"].as_str().is_some_and(|m| !m.trim().is_empty()) {
                        ctx.event("kernway/probe", ev);
                    }
                    to_resume.push(thread);
                }
                Event::Breakpoint { thread, location, .. } => {
                    let line = self.line_of(&location);
                    let hit: Vec<i64> = self
                        .bps
                        .iter()
                        .filter(|(_, b)| b.installed_on.contains(&location.class_id) && b.line as i32 == line)
                        .map(|(i, _)| *i)
                        .collect();
                    match self.decide(ctx, &c, thread, &hit) {
                        Some(text) => self.stopped(ctx, thread, "breakpoint", text, hit),
                        None => to_resume.push(thread), // condition false / hit count not reached / logpoint
                    }
                }
                // Entered a method on the way of a Step Into: compiler plumbing
                // in the user's own classes (Groovy's `$getCallSiteArray`, bridges,
                // accessors without lines) is passed through.
                Event::MethodEntry { thread, location, .. } if self.plumbing(&location) => to_resume.push(thread),
                // Over / Out landed in a filtered runtime frame: out of it, again.
                Event::Step { thread, location, .. } if self.stepping_out_of_filtered && self.filtered(location.class_id) => {
                    self.clear_step_requests();
                    match self.step_request_for(thread, step::OUT) {
                        Ok(r) => {
                            self.step_request = Some(r);
                            to_resume.push(thread);
                        }
                        Err(_) => self.stopped(ctx, thread, "step", None, vec![]),
                    }
                }
                Event::Step { thread, location, .. } | Event::MethodEntry { thread, location, .. } => {
                    self.clear_step_requests();
                    // A step that ends where the code has no line (Kotlin's
                    // parameter checks before a function's first line) goes on to
                    // the method's first line, as IntelliJ does — not "line 0".
                    // A breakpoint there, not another step: the JVM counts the
                    // unlined start as part of the first line and would step past it.
                    let first = (self.line_of(&location) <= 0)
                        .then(|| self.line_table(location.class_id, location.method_id))
                        .flatten()
                        .and_then(|lt| lt.lines.iter().map(|(i, _)| *i).filter(|i| *i > location.index).min());
                    match first.map(|index| c.set_event(ek::BREAKPOINT, suspend::EVENT_THREAD, &[Modifier::LocationOnly(Location { index, ..location }), Modifier::ThreadOnly(thread), Modifier::Count(1)])) {
                        Some(Ok(r)) => {
                            self.step_bp = Some(r);
                            to_resume.push(thread);
                        }
                        _ => self.stopped(ctx, thread, "step", None, vec![]),
                    }
                }
                Event::Exception { thread, exception, catch, .. } => {
                    let name = c
                        .object_type(exception)
                        .and_then(|(_, rt)| c.signature(rt))
                        .map(|s| java_type_name(&s))
                        .unwrap_or_else(|_| "exception".into());
                    let how = if catch.is_some() { "caught" } else { "uncaught" };
                    self.stopped(ctx, thread, "exception", Some(format!("{name} ({how})")), vec![]);
                }
                Event::ThreadStart { .. } | Event::Other { .. } => {}
                Event::ThreadDeath { thread } => {
                    self.thread_names.remove(&thread);
                }
            }
        }
        // Once per thread: one event set suspended it once, however many of its
        // events (a class prepared by name *and* by source file) ask to go on —
        // a second resume would release the VM's start-up suspension too early.
        to_resume.sort_unstable();
        to_resume.dedup();
        for t in to_resume {
            // A step that ended on a skipped breakpoint line still stops.
            if !self.suspended.contains(&t) {
                let _ = c.thread_resume(t);
            }
        }
        Ok(())
    }

    /// Evaluate conditions, hit counts and log messages of the breakpoints hit
    /// at once. `Some(text)` = stop (text explains a failed condition), `None` = resume.
    fn decide(&mut self, ctx: &mut AdapterCtx, c: &Client, thread: ThreadId, hit: &[i64]) -> Option<Option<String>> {
        if hit.is_empty() || hit.iter().all(|id| self.bps[id].opts.is_plain()) {
            return Some(None);
        }
        let Ok(Some((frame, loc))) = c.frames(thread, 0, 1).map(|f| f.into_iter().next()) else { return Some(None) };
        let mut env = super::eval::JavaEnv::new(c, thread, frame, 0, loc);
        let mut stop = None;
        for id in hit {
            let bp = self.bps.get_mut(id).unwrap();
            match bp.opts.decide(&mut env) {
                Decision::Skip => {}
                Decision::Log(text) => ctx.event("output", json!({ "category": "console", "output": text + "\n" })),
                Decision::Stop(text) => {
                    if let Some(t) = &text {
                        ctx.log(t.clone());
                    }
                    stop = Some(stop.flatten().or(text));
                }
            }
        }
        stop
    }

    /// Whether a class (`Lorg/codehaus/groovy/Foo;`) is under a step filter (`org.codehaus.groovy.*`).
    fn filtered(&mut self, class_id: RefTypeId) -> bool {
        let name = java_type_name(&self.class(class_id).signature);
        self.step_filters.iter().any(|f| match f.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => name == *f,
        })
    }

    /// A method no one wrote: synthetic or bridge, named with `$` (Groovy's
    /// and Scala's generated helpers), or without a line to stop on.
    fn plumbing(&mut self, loc: &Location) -> bool {
        let m = self.methods(loc.class_id).into_iter().find(|m| m.id == loc.method_id);
        let Some(m) = m else { return true };
        m.modifiers & (0x1000 | 0x0040) != 0
            || m.name.starts_with('$')
            || m.name.contains("$getCallSiteArray")
            || self.line_table(loc.class_id, loc.method_id).is_none_or(|lt| lt.lines.is_empty())
    }

    fn stopped(&mut self, ctx: &mut AdapterCtx, thread: ThreadId, reason: &str, text: Option<String>, hit: Vec<i64>) {
        self.clear_step_requests();
        self.suspended.insert(thread);
        ctx.stopped(reason, thread as i64, text, &hit);
    }

    /// After InvokeMethod the JVM invalidates the thread's frame ids; map the
    /// handles the client holds (frames and their Locals scopes) to fresh ones.
    fn refresh_frame_ids(&mut self, c: &Client, t: ThreadId) {
        let Ok(fresh) = c.frames(t, 0, c.frame_count(t).unwrap_or(0)) else { return };
        let mut remap = HashMap::new();
        for (h, (th, fid, _)) in self.frames.iter_mut() {
            if *th == t
                && let Some(d) = self.frame_depth.get(h)
                && let Some((nf, _)) = fresh.get(*d as usize)
            {
                remap.insert(*fid, *nf);
                *fid = *nf;
            }
        }
        for r in self.refs.values_mut() {
            if let VarRef::Locals { thread, frame, .. } = r
                && *thread == t
                && let Some(n) = remap.get(frame)
            {
                *frame = *n;
            }
        }
    }

    fn resume_thread(&mut self, t: ThreadId) -> Result<()> {
        let c = self.c()?;
        self.suspended.remove(&t);
        // Handles referring to this thread's frames are now invalid.
        self.frames.retain(|_, (th, _, _)| *th != t);
        let frames = &self.frames;
        self.frame_depth.retain(|h, _| frames.contains_key(h));
        if self.suspended.is_empty() {
            self.refs.clear();
            self.obj_refs.clear();
        }
        c.thread_resume(t)
    }

    fn clear_step_requests(&mut self) {
        let Some(c) = self.c.clone() else { return };
        if let Some(r) = self.step_request.take() {
            let _ = c.clear_event(ek::SINGLE_STEP, r);
        }
        if let Some(r) = self.entry_request.take() {
            let _ = c.clear_event(ek::METHOD_ENTRY, r);
        }
    }

    fn do_step(&mut self, a: &J, depth: i32) -> Result<J> {
        let t = a["threadId"].as_i64().unwrap_or(0) as ThreadId;
        self.step_request = Some(self.step_request_for(t, depth)?);
        if depth == step::INTO {
            let c = self.c()?;
            let mut mods = vec![Modifier::ThreadOnly(t)];
            mods.extend(self.step_filters.iter().map(|f| Modifier::ClassExclude(f.clone())));
            self.entry_request = c.set_event(ek::METHOD_ENTRY, suspend::EVENT_THREAD, &mods).ok();
        }
        self.resume_thread(t)?;
        Ok(json!({}))
    }

    /// A one-shot line step of `t` (`depth`: into / over / out), with the step filters.
    fn step_request_for(&mut self, t: ThreadId, depth: i32) -> Result<i32> {
        let c = self.c()?;
        let mut mods = vec![Modifier::Step { thread: t, size: step::LINE, depth }, Modifier::Count(1)];
        self.stepping_out_of_filtered = depth != step::INTO;
        if depth == step::INTO {
            for f in &self.step_filters {
                mods.push(Modifier::ClassExclude(f.clone()));
            }
        }
        c.set_event(ek::SINGLE_STEP, suspend::EVENT_THREAD, &mods)
    }

    // ---------------- threads / stack ----------------

    fn do_threads(&mut self) -> Result<J> {
        let c = self.c()?;
        let all = c.all_threads()?;
        let missing: Vec<ThreadId> = all.iter().copied().filter(|t| !self.thread_names.contains_key(t)).collect();
        // One pipelined round trip for all unknown names.
        for (t, n) in missing.iter().zip(c.thread_names(&missing)) {
            self.thread_names.insert(*t, n.unwrap_or_else(|| format!("thread-{t}")));
        }
        let threads: Vec<J> = all.iter().map(|t| json!({ "id": *t as i64, "name": self.thread_names[t] })).collect();
        Ok(json!({ "threads": threads }))
    }

    fn handle(&mut self, r: VarRef) -> i64 {
        if let VarRef::Object(o) = r
            && let Some(&h) = self.obj_refs.get(&o)
        {
            return h;
        }
        let h = self.next_handle;
        self.next_handle += 1;
        if let VarRef::Object(o) = r {
            self.obj_refs.insert(o, h);
        }
        self.refs.insert(h, r);
        h
    }

    fn do_stack_trace(&mut self, a: &J) -> Result<J> {
        let c = self.c()?;
        let t = a["threadId"].as_i64().unwrap_or(0) as ThreadId;
        let start = a["startFrame"].as_i64().unwrap_or(0).max(0) as i32;
        let total = c.frame_count(t)?;
        let levels = match a["levels"].as_i64().unwrap_or(0) {
            0 => total - start,
            n => (n as i32).min(total - start),
        };
        let frames = if levels > 0 { c.frames(t, start, levels)? } else { vec![] };
        let mut out = Vec::with_capacity(frames.len());
        for (fid, loc) in frames {
            let line = self.line_of(&loc);
            let info = self.class(loc.class_id);
            let sig = info.signature.clone();
            let src = info.source_file.clone();
            let internal = sig.trim_start_matches('L').trim_end_matches(';').to_string();
            let (pkg, simple) = match internal.rfind('/') {
                Some(i) => (internal[..i].to_string(), internal[i + 1..].to_string()),
                None => (String::new(), internal.clone()),
            };
            let file = src.unwrap_or_else(|| format!("{}.java", simple.split('$').next().unwrap_or(&simple)));
            let rel = if pkg.is_empty() { file.clone() } else { format!("{pkg}/{file}") };
            let method = self.methods(loc.class_id).into_iter().find(|m| m.id == loc.method_id).map(|m| m.name).unwrap_or_else(|| "?".into());
            let id = self.next_handle;
            self.next_handle += 1;
            self.frames.insert(id, (t, fid, loc));
            self.frame_depth.insert(id, start + out.len() as i32);
            let qualified = if pkg.is_empty() { simple.clone() } else { format!("{}.{}", pkg.replace('/', "."), simple) };
            let mut f = json!({ "id": id, "name": format!("{qualified}.{method}"), "line": line.max(0), "column": 1 });
            match self.sources.get(&rel) {
                Some(p) => f["source"] = json!({ "name": file, "path": p }),
                None => {
                    f["source"] = json!({ "name": file });
                    f["presentationHint"] = json!("subtle");
                }
            }
            out.push(f);
        }
        Ok(json!({ "stackFrames": out, "totalFrames": total }))
    }

    // ---------------- variables ----------------

    fn do_variables(&mut self, a: &J) -> Result<J> {
        let h = a["variablesReference"].as_i64().unwrap_or(0);
        let r = self.refs.get(&h).cloned().ok_or_else(|| anyhow!("stale variable reference"))?;
        let start = a["start"].as_i64();
        let count = a["count"].as_i64();
        let vars = match r {
            VarRef::Locals { thread, frame, loc } => self.locals(thread, frame, loc)?,
            VarRef::Object(o) => self.children(o, start, count)?,
            VarRef::Collection { obj, map } => match self.collection_children(obj, map, start, count) {
                Ok(v) => v,
                // The view could not be built (the call threw…): its fields, as before.
                Err(_) => self.children(obj, start, count)?,
            },
        };
        Ok(json!({ "variables": vars }))
    }

    fn locals(&mut self, thread: ThreadId, frame: FrameId, loc: Location) -> Result<Vec<J>> {
        // The paused thread the collection view may call size() / toArray() on.
        self.view_thread = Some(thread);
        let c = self.c()?;
        let mut vars = vec![];
        if let Ok(this) = c.frame_this(thread, frame)
            && !matches!(this, Value::Object(_, 0))
        {
            vars.push(self.var("this", &this, None));
        }
        match c.variable_table(loc.class_id, loc.method_id) {
            Ok(table) => {
                let visible: Vec<_> = table
                    .into_iter()
                    .filter(|v| v.name != "this" && v.code_index <= loc.index && loc.index < v.code_index + v.length as u64)
                    .collect();
                let slots: Vec<(i32, u8)> = visible.iter().map(|v| (v.slot, tag_for_signature(&v.signature))).collect();
                if !slots.is_empty() {
                    let values = c.frame_values(thread, frame, &slots)?;
                    for (v, val) in visible.iter().zip(values) {
                        vars.push(self.var(&v.name, &val, Some(&v.signature)));
                    }
                }
            }
            Err(_) => vars.push(json!({
                "name": "(no local variable info)", "value": "compile with -g (Maven: <debug>true</debug>)",
                "variablesReference": 0
            })),
        }
        Ok(vars)
    }

    fn children(&mut self, obj: ObjectId, start: Option<i64>, count: Option<i64>) -> Result<Vec<J>> {
        let c = self.c()?;
        let (type_tag, rt) = c.object_type(obj)?;
        let sig = self.class(rt).signature.clone();
        if type_tag == 3 || sig.starts_with('[') {
            let len = c.array_length(obj)? as i64;
            let first = start.unwrap_or(0).clamp(0, len);
            let n = count.unwrap_or(100).min(len - first).max(0);
            let vals = if n > 0 { c.array_values(obj, first as i32, n as i32)? } else { vec![] };
            let elem_sig = sig.strip_prefix('[').unwrap_or("");
            return Ok(vals
                .iter()
                .enumerate()
                .map(|(i, v)| self.var(&format!("[{}]", first + i as i64), v, Some(elem_sig)))
                .collect());
        }
        let mut out = vec![];
        let mut cur = rt;
        let mut depth = 0;
        while cur != 0 && depth < 12 {
            let fields: Vec<_> = c.fields(cur)?.into_iter().filter(|f| f.modifiers & 0x0008 == 0).collect();
            if !fields.is_empty() {
                let ids: Vec<FieldId> = fields.iter().map(|f| f.id).collect();
                let vals = c.object_values(obj, &ids)?;
                for (f, v) in fields.iter().zip(vals) {
                    out.push(self.var(&f.name, &v, Some(&f.signature)));
                }
            }
            cur = c.superclass(cur).unwrap_or(0);
            depth += 1;
        }
        Ok(out)
    }

    fn var(&mut self, name: &str, v: &Value, declared: Option<&str>) -> J {
        let (ty, value, obj, indexed) = self.describe(v);
        let ty = if ty.is_empty() { declared.map(java_type_name).unwrap_or_default() } else { ty };
        let mut j = json!({ "name": name, "value": value, "type": ty, "variablesReference": 0 });
        if let Some(o) = obj {
            // A collection or map expands into its elements; anything else into its fields.
            let kind = self.c.clone().and_then(|c| c.object_type(o).ok().map(|(_, rt)| self.coll_kind(&c, rt)));
            let r = match kind {
                Some(CollKind::Collection) if indexed.is_some() => VarRef::Collection { obj: o, map: false },
                Some(CollKind::Map | CollKind::ScalaMap) if indexed.is_some() => VarRef::Collection { obj: o, map: true },
                Some(CollKind::ScalaSeq) if indexed.is_some() => VarRef::Collection { obj: o, map: false },
                _ => VarRef::Object(o),
            };
            j["variablesReference"] = json!(self.handle(r));
        }
        if let Some(n) = indexed {
            j["indexedVariables"] = json!(n);
        }
        j
    }

    /// (type, display value, expandable object, array length)
    /// The class or one of its superclasses (below Object) declares
    /// `toString()` — so it is worth calling.
    fn declares_to_string(&mut self, c: &Client, rt: RefTypeId) -> bool {
        let mut t = rt;
        for _ in 0..16 {
            if self.methods(t).iter().any(|m| m.name == "toString" && m.signature == "()Ljava/lang/String;") {
                return true;
            }
            match c.superclass(t) {
                Ok(sup) if sup != 0 && c.signature(sup).ok().as_deref() != Some("Ljava/lang/Object;") => t = sup,
                _ => return false,
            }
        }
        false
    }

    /// `[4, 5, 6]`, `["vip", "new"]`, `[1, 2, …]  (25)`: up to 10 elements,
    /// strings quoted, objects by their type (no deeper reads).
    fn array_preview(c: &Client, id: ObjectId, len: i32) -> String {
        const SHOWN: i32 = 10;
        let vals = c.array_values(id, 0, len.min(SHOWN)).unwrap_or_default();
        let one = |v: &Value| -> String {
            match *v {
                Value::Boolean(b) => b.to_string(),
                Value::Byte(b) => b.to_string(),
                Value::Char(ch) => format!("'{}'", char::from_u32(ch as u32).unwrap_or('?')),
                Value::Short(x) => x.to_string(),
                Value::Int(x) => x.to_string(),
                Value::Long(x) => format!("{x}L"),
                Value::Float(f) => format!("{f:?}"),
                Value::Double(d) => format!("{d:?}"),
                Value::Object(_, 0) => "null".into(),
                Value::Object(t, oid) if t == tag::STRING => {
                    let s = c.string_value(oid).unwrap_or_default();
                    let short: String = s.chars().take(40).collect();
                    format!("\"{}{}\"", short.escape_debug(), if short.len() < s.len() { "…" } else { "" })
                }
                Value::Object(_, oid) => c
                    .object_type(oid)
                    .ok()
                    .and_then(|(_, rt)| c.signature(rt).ok())
                    .map(|sig| java_type_name(&sig).rsplit('.').next().unwrap_or("Object").to_string())
                    .map(|t| format!("{t}@{oid:x}"))
                    .unwrap_or_else(|| format!("@{oid:x}")),
                Value::Void => "void".into(),
            }
        };
        let items: Vec<String> = vals.iter().map(one).collect();
        if len > SHOWN { format!("[{}, …]  ({len})", items.join(", ")) } else { format!("[{}]", items.join(", ")) }
    }

    fn describe(&mut self, v: &Value) -> (String, String, Option<ObjectId>, Option<i64>) {
        let p = |t: &str, s: String| (t.to_string(), s, None, None);
        let Some(c) = self.c.clone() else { return p("", "?".into()) };
        match *v {
            Value::Void => p("void", "void".into()),
            Value::Boolean(b) => p("boolean", b.to_string()),
            Value::Byte(b) => p("byte", b.to_string()),
            Value::Char(ch) => p("char", format!("'{}'", char::from_u32(ch as u32).unwrap_or('?'))),
            Value::Short(s) => p("short", s.to_string()),
            Value::Int(i) => p("int", i.to_string()),
            Value::Long(l) => p("long", format!("{l}L")),
            // Debug formatting keeps the ".0" like Java/IntelliJ (610.0, 1.5E-7…).
            Value::Float(f) => p("float", format!("{f:?}")),
            Value::Double(d) => p("double", format!("{d:?}")),
            Value::Object(_, 0) => (String::new(), "null".into(), None, None),
            Value::Object(t, id) if t == tag::STRING => {
                let s = c.string_value(id).unwrap_or_default();
                let mut shown: String = s.chars().take(300).collect();
                if shown.len() < s.len() {
                    shown.push('…');
                }
                ("java.lang.String".into(), format!("\"{}\"", shown.escape_debug()), None, None)
            }
            Value::Object(_, id) => {
                let Ok((_, rt)) = c.object_type(id) else {
                    return ("Object".into(), format!("@{id:x}"), None, None);
                };
                let sig = self.class(rt).signature.clone();
                let ty = java_type_name(&sig);
                if sig.starts_with('[') {
                    let len = c.array_length(id).unwrap_or(0);
                    // Its first elements, as IntelliJ shows an array: `[4, 5, 6]`,
                    // `["vip", "new"]` — in the Variables, inline and on hover.
                    let shown = Self::array_preview(&c, id, len);
                    return (ty, shown, Some(id), Some(len as i64));
                }
                if let Some(s) = self.boxed_value(&c, id, rt, &sig) {
                    return (ty, s, Some(id), None);
                }
                let simple = ty.rsplit('.').next().unwrap_or(&ty).to_string();
                // A collection or map: its size, and its elements when expanded.
                let kind = self.coll_kind(&c, rt);
                if kind != CollKind::Other
                    && let Some(n) = self.call_int(&c, id, "size")
                {
                    // Its contents at a glance, as Java prints it (`[10, 20, 30]`,
                    // `{tea=4}`), cut when long; the size stays. Opened: one row each.
                    let text = self
                        .call_value(&c, id, "toString")
                        .and_then(|v| if let Value::Object(_, sid) = v { (sid != 0).then_some(sid) } else { None })
                        .and_then(|sid| c.string_value(sid).ok());
                    // A class that prints nothing useful (a Clojure record is a map
                    // without its own toString): its first entries instead.
                    let text = match text {
                        Some(t) if !self.declares_to_string(&c, rt) => {
                            let map = matches!(kind, CollKind::Map | CollKind::ScalaMap);
                            self.glance_from_children(id, map, &simple, n).or(Some(t))
                        }
                        t => t,
                    };
                    let shown = match text {
                        Some(t) if t.chars().count() <= 120 => format!("{t}  size = {n}"),
                        Some(t) => format!("{}…  size = {n}", t.chars().take(120).collect::<String>()),
                        None => format!("{simple}@{id:x}  size = {n}"),
                    };
                    return (ty, shown, Some(id), Some(n as i64));
                }
                // A record: its generated toString() — `Line[sku=B, qty=3, price=250.0]` —
                // still expandable into its components.
                if c.superclass(rt).ok().and_then(|sup| c.signature(sup).ok()).as_deref() == Some("Ljava/lang/Record;")
                    && let Some(Value::Object(_, sid)) = self.call_value(&c, id, "toString")
                    && sid != 0
                    && let Ok(text) = c.string_value(sid)
                {
                    let text: String = text.chars().take(200).collect();
                    return (ty, text, Some(id), None);
                }
                // Clojure's references (atom, volatile, ref, agent): the value they hold.
                let sigs = self.type_sigs(&c, rt);
                let is = |s: &str| sigs.iter().any(|(_, x)| x == s);
                if ["Lclojure/lang/Atom;", "Lclojure/lang/Volatile;", "Lclojure/lang/Ref;", "Lclojure/lang/Agent;"].iter().any(|s| is(s))
                    && let Some(v) = self.call_value(&c, id, "deref")
                {
                    let inner = self.describe(&v).1;
                    return (ty, format!("{simple}({inner})"), Some(id), None);
                }
                // A Clojure function: its name as written (`fn square in shop/-main`).
                if is("Lclojure/lang/AFunction;") {
                    return (ty.clone(), format!("{} @{id:x}", Self::clojure_fn_name(&ty)), Some(id), None);
                }
                // A Groovy closure: its class is `shop$_run_closure1`, said so.
                if is("Lgroovy/lang/Closure;") {
                    let owner = ty.split('$').next().unwrap_or("").rsplit('.').next().unwrap_or("");
                    return (ty.clone(), format!("Closure in {owner} @{id:x}"), Some(id), None);
                }
                // A lambda: its hidden class `Shop$$Lambda/0x…`, said so.
                if ty.contains("$$Lambda") {
                    let owner = ty.split("$$Lambda").next().unwrap_or("").rsplit('.').next().unwrap_or("");
                    return (ty.clone(), format!("lambda in {owner} @{id:x}"), Some(id), None);
                }
                // A class with its own toString() (an enum's constant, Optional,
                // LocalDate, BigDecimal, the project's own classes…): what it
                // prints, as IntelliJ's "toString() object view" shows it; still
                // expandable into its fields.
                if self.declares_to_string(&c, rt)
                    && let Some(Value::Object(_, sid)) = self.call_value(&c, id, "toString")
                    && sid != 0
                    && let Ok(text) = c.string_value(sid)
                {
                    let mut shown: String = text.chars().take(200).collect();
                    if shown.len() < text.len() {
                        shown.push('…');
                    }
                    return (ty, shown, Some(id), None);
                }
                (ty, format!("{simple}@{id:x}"), Some(id), None)
            }
        }
    }

    /// Every type `rt` is — itself and its superclasses (in that order), then
    /// every interface they implement and those extend — with its signature,
    /// cached per class.
    fn type_sigs(&mut self, c: &Client, rt: RefTypeId) -> Vec<(RefTypeId, String)> {
        if let Some(v) = self.type_sigs.get(&rt) {
            return v.clone();
        }
        let mut classes = vec![];
        let mut cur = rt;
        for _ in 0..16 {
            if cur == 0 {
                break;
            }
            classes.push(cur);
            cur = c.superclass(cur).unwrap_or(0);
        }
        let mut out = vec![];
        let mut seen = HashSet::new();
        let mut todo: std::collections::VecDeque<RefTypeId> = classes.into_iter().collect();
        while let Some(t) = todo.pop_front() {
            if !seen.insert(t) {
                continue;
            }
            out.push((t, c.signature(t).unwrap_or_default()));
            todo.extend(c.interfaces(t).unwrap_or_default());
        }
        self.type_sigs.insert(rt, out.clone());
        out
    }

    /// Whether class `rt` is a java.util.Collection / Map, a Scala collection
    /// / map, or none of them, cached per class.
    fn coll_kind(&mut self, c: &Client, rt: RefTypeId) -> CollKind {
        if let Some(k) = self.coll_kinds.get(&rt) {
            return *k;
        }
        let sigs = self.type_sigs(c, rt);
        let has = |s: &str| sigs.iter().any(|(_, x)| x == s);
        let kind = if has("Ljava/util/Map;") {
            CollKind::Map
        } else if has("Ljava/util/Collection;") {
            CollKind::Collection
        } else if has("Lscala/collection/Map;") {
            CollKind::ScalaMap
        } else if has("Lscala/collection/Iterable;") {
            CollKind::ScalaSeq
        } else {
            CollKind::Other
        };
        self.coll_kinds.insert(rt, kind);
        kind
    }

    /// Call `obj.method()` (no arguments) on the paused thread shown last;
    /// `None` when there is none or the call fails or throws. The JVM
    /// resumes the thread for the call, so the frame handles are refreshed.
    fn call_value(&mut self, c: &Client, obj: ObjectId, method: &str) -> Option<Value> {
        let thread = self.view_thread?;
        let (_, rt) = c.object_type(obj).ok()?;
        // The class, its superclasses, then the interfaces' default methods
        // (Scala's collections keep most of theirs in traits).
        for (t, _) in self.type_sigs(c, rt) {
            let m = c.methods(t).ok()?.into_iter().find(|m| m.name == method && m.signature.starts_with("()") && m.modifiers & 0x0408 == 0);
            if let Some(m) = m {
                let r = c.invoke_method(obj, thread, t, m.id, &[]);
                self.refresh_frame_ids(c, thread);
                let (v, exc) = r.ok()?;
                return (exc == 0).then_some(v);
            }
        }
        None
    }

    fn call_int(&mut self, c: &Client, obj: ObjectId, method: &str) -> Option<i32> {
        match self.call_value(c, obj, method)? {
            Value::Int(n) => Some(n),
            _ => None,
        }
    }

    /// A collection's elements as `[0]`, `[1]`… (`toArray()`); a map's entries
    /// as `key → value` rows (`entrySet().toArray()`, then `getKey()` /
    /// `getValue()`), the value expandable.
    fn collection_children(&mut self, obj: ObjectId, map: bool, start: Option<i64>, count: Option<i64>) -> Result<Vec<J>> {
        let c = self.c()?;
        if let Ok((_, rt)) = c.object_type(obj)
            && matches!(self.coll_kind(&c, rt), CollKind::ScalaSeq | CollKind::ScalaMap)
        {
            return self.scala_children(obj, map, start, count);
        }
        let arr = if map {
            let Some(Value::Object(_, set)) = self.call_value(&c, obj, "entrySet") else { bail!("no entrySet()") };
            self.call_value(&c, set, "toArray")
        } else {
            self.call_value(&c, obj, "toArray")
        };
        let Some(Value::Object(_, arr)) = arr else { bail!("no toArray()") };
        let len = c.array_length(arr)? as i64;
        let first = start.unwrap_or(0).clamp(0, len);
        let n = count.unwrap_or(100).min(len - first).max(0);
        let vals = if n > 0 { c.array_values(arr, first as i32, n as i32)? } else { vec![] };
        let mut out = vec![];
        for (i, v) in vals.iter().enumerate() {
            if !map {
                out.push(self.var(&format!("[{}]", first + i as i64), v, None));
                continue;
            }
            let Value::Object(_, e) = *v else { continue };
            let key = self.call_value(&c, e, "getKey").map(|k| self.describe(&k).1).unwrap_or_else(|| "?".into());
            let value = self.call_value(&c, e, "getValue").unwrap_or(Value::Object(0, 0));
            out.push(self.var(&key, &value, None));
        }
        Ok(out)
    }

    /// A Scala collection's elements through its `iterator()` (`[0]`, `[1]`…);
    /// a map's entries are tuples: `key → value` rows.
    fn scala_children(&mut self, obj: ObjectId, map: bool, start: Option<i64>, count: Option<i64>) -> Result<Vec<J>> {
        let c = self.c()?;
        let Some(Value::Object(_, it)) = self.call_value(&c, obj, "iterator") else { bail!("no iterator()") };
        let first = start.unwrap_or(0).max(0);
        let end = first + count.unwrap_or(100).max(0);
        let mut out = vec![];
        let mut i = 0i64;
        while i < end {
            if !matches!(self.call_value(&c, it, "hasNext"), Some(Value::Boolean(true))) {
                break;
            }
            let Some(v) = self.call_value(&c, it, "next") else { break };
            if i >= first {
                match v {
                    Value::Object(_, t) if map && t != 0 => {
                        let key = self.call_value(&c, t, "_1").map(|k| self.describe(&k).1).unwrap_or_else(|| "?".into());
                        let value = self.call_value(&c, t, "_2").unwrap_or(Value::Object(0, 0));
                        out.push(self.var(&key, &value, None));
                    }
                    _ => out.push(self.var(&format!("[{i}]"), &v, None)),
                }
            }
            i += 1;
        }
        Ok(out)
    }

    /// A function as Clojure names it: `shop$_main$square__169` → `fn square in shop/-main`,
    /// `shop$total` → `fn shop/total`.
    fn clojure_fn_name(class: &str) -> String {
        let demunge = |s: &str| {
            let s = s.trim_end_matches(|c: char| c.is_ascii_digit());
            let s = s.strip_suffix("__").unwrap_or(s);
            s.replace("_QMARK_", "?").replace("_BANG_", "!").replace("_STAR_", "*").replace("_GT_", ">").replace("_LT_", "<").replace("_EQ_", "=").replace('_', "-")
        };
        let mut parts = class.split('$');
        let ns = parts.next().unwrap_or("").replace('_', "-");
        let rest: Vec<String> = parts.map(demunge).collect();
        match rest.as_slice() {
            [] => format!("fn {ns}"),
            [f] => format!("fn {ns}/{f}"),
            [outer @ .., f] => format!("fn {f} in {ns}/{}", outer.join("/")),
        }
    }

    /// The first few children of a collection or map whose class prints
    /// nothing useful (`shop.Order@666999a0`, a Clojure record): `Order{:id 7L, :customer "ann"}`.
    fn glance_from_children(&mut self, obj: ObjectId, map: bool, simple: &str, n: i32) -> Option<String> {
        if self.glance_depth > 1 {
            return None;
        }
        self.glance_depth += 1;
        let kids = self.collection_children(obj, map, Some(0), Some(5));
        self.glance_depth -= 1;
        let kids = kids.ok()?;
        let one = |k: &J| {
            let v = k["value"].as_str().unwrap_or("");
            if map { format!("{} {v}", k["name"].as_str().unwrap_or("")) } else { v.to_string() }
        };
        let mut body: Vec<String> = kids.iter().map(one).collect();
        if n as usize > kids.len() {
            body.push("…".into());
        }
        let (open, close) = if map { ('{', '}') } else { ('[', ']') };
        Some(format!("{simple}{open}{}{close}", body.join(", ")))
    }

    fn boxed_value(&mut self, c: &Client, obj: ObjectId, rt: RefTypeId, sig: &str) -> Option<String> {
        const BOXED: &[&str] = &[
            "Ljava/lang/Integer;", "Ljava/lang/Long;", "Ljava/lang/Short;", "Ljava/lang/Byte;", "Ljava/lang/Double;",
            "Ljava/lang/Float;", "Ljava/lang/Boolean;", "Ljava/lang/Character;",
            "Ljava/util/concurrent/atomic/AtomicInteger;", "Ljava/util/concurrent/atomic/AtomicLong;",
        ];
        if !BOXED.contains(&sig) {
            return None;
        }
        let f = c.fields(rt).ok()?.into_iter().find(|f| f.name == "value")?;
        let v = c.object_values(obj, &[f.id]).ok()?.pop()?;
        Some(self.describe(&v).1)
    }
}

/// If the client goes away without a `disconnect` (crash, dropped session), a
/// server we launched must not be left running and holding its ports.
impl Drop for JdwpAdapter {
    fn drop(&mut self) {
        self.kill_process();
    }
}

impl DebugAdapter for JdwpAdapter {
    type Backend = Backend;

    fn capabilities(&self) -> J {
        json!({
            "supportsConfigurationDoneRequest": true,
            "supportsKernwayProbes": true,
            "supportsConditionalBreakpoints": true,
            "supportsHitConditionalBreakpoints": true,
            "supportsLogPoints": true,
            "supportsEvaluateForHovers": true,
            "supportsDelayedStackTraceLoading": true,
            "supportsExceptionFilterOptions": true,
            "exceptionBreakpointFilters": [
                {
                    "filter": "thrown-in", "label": "Exceptions thrown in", "default": false,
                    "description": "Break when an exception is thrown from matching classes (caught or not)",
                    "supportsCondition": true, "conditionDescription": "Class pattern, e.g. com.acme.*"
                },
                { "filter": "uncaught", "label": "Uncaught exceptions", "default": false }
            ]
        })
    }

    fn launch(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_launch(ctx, args)
    }

    fn attach(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_attach(ctx, args)
    }

    fn configuration_done(&mut self, _ctx: &mut AdapterCtx) -> Result<J> {
        self.configured = true;
        if self.vm_suspended_at_start {
            self.vm_suspended_at_start = false;
            self.c()?.resume_all()?;
        }
        Ok(json!({}))
    }

    fn set_breakpoints(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_set_breakpoints(args)
    }

    fn set_exception_breakpoints(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_set_exception_breakpoints(args)
    }

    fn threads(&mut self, _ctx: &mut AdapterCtx) -> Result<J> {
        self.do_threads()
    }

    fn stack_trace(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_stack_trace(args)
    }

    fn scopes(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        let id = args["frameId"].as_i64().unwrap_or(0);
        let &(thread, frame, loc) = self.frames.get(&id).ok_or_else(|| anyhow!("unknown frame"))?;
        let h = self.handle(VarRef::Locals { thread, frame, loc });
        Ok(json!({ "scopes": [ { "name": "Locals", "presentationHint": "locals", "variablesReference": h, "expensive": false } ] }))
    }

    fn variables(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_variables(args)
    }

    fn continue_(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.resume_thread(args["threadId"].as_i64().unwrap_or(0) as ThreadId)?;
        Ok(json!({ "allThreadsContinued": false }))
    }

    fn next(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_step(args, step::OVER)
    }

    fn step_in(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_step(args, step::INTO)
    }

    fn step_out(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        self.do_step(args, step::OUT)
    }

    fn evaluate(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        let c = self.c()?;
        let src = args["expression"].as_str().unwrap_or("");
        let fid = args["frameId"].as_i64().ok_or_else(|| anyhow!("evaluate needs a paused frame"))?;
        let (thread, frame, loc) = *self.frames.get(&fid).ok_or_else(|| anyhow!("stale frame"))?;
        let depth = *self.frame_depth.get(&fid).unwrap_or(&0);
        let mut env = super::eval::JavaEnv::new(&c, thread, frame, depth, loc);
        let v = expr::eval(&expr::parse(src)?, &mut env);
        if env.invoked {
            self.refresh_frame_ids(&c, thread);
        }
        let v = v?;
        let text = match &v {
            expr::Val::Str(s) => format!("\"{}\"", s.escape_debug()),
            other => expr::display(other, &mut env),
        };
        let mut body = json!({ "result": text, "variablesReference": 0 });
        if let expr::Val::Obj { id, .. } = v {
            body["variablesReference"] = json!(self.handle(VarRef::Object(id)));
        }
        Ok(body)
    }

    fn pause(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        let t = args["threadId"].as_i64().unwrap_or(0) as ThreadId;
        self.c()?.thread_suspend(t)?;
        self.stopped(ctx, t, "pause", None, vec![]);
        Ok(json!({}))
    }

    fn custom(&mut self, _ctx: &mut AdapterCtx, command: &str, args: &J) -> Result<J> {
        match command {
            "kernway/setProbes" => self.set_probes(args),
            "kernway/redefineClasses" => self.redefine_classes(args),
            other => bail!("unsupported request: {other}"),
        }
    }

    fn disconnect(&mut self, _ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        if let Some(c) = self.c.take() {
            c.disconnect();
        }
        // Launched programs are stopped unless the client asks otherwise.
        if args["terminateDebuggee"].as_bool().unwrap_or(true) {
            self.kill_process();
        } else {
            self.process = None; // detach: leave it running (and skip the Drop below)
        }
        Ok(json!({}))
    }

    fn after_start(&mut self, ctx: &mut AdapterCtx) {
        if self.c.is_some() {
            ctx.event("initialized", json!({}));
        }
    }

    fn on_backend(&mut self, ctx: &mut AdapterCtx, msg: Backend) -> Option<String> {
        match msg {
            Backend::Output { line, stderr } => {
                let cat = if stderr { "stderr" } else { "stdout" };
                ctx.event("output", json!({ "category": cat, "output": line + "\n" }));
                None
            }
            Backend::Connected(Ok(c)) => {
                let vm = c.version().unwrap_or_else(|_| "JVM".into());
                self.c = Some(c);
                for data in std::mem::take(&mut self.early_events) {
                    if let Err(e) = self.jdwp_events(ctx, &data) {
                        ctx.log(format!("error: {e:#}"));
                    }
                }
                ctx.log(format!("Debugger connected ({vm}); VM is suspended until breakpoints are set"));
                ctx.event("initialized", json!({}));
                None
            }
            Backend::Connected(Err(e)) => {
                ctx.log(format!("Could not connect to the debuggee: {e}"));
                self.kill_process();
                Some(e)
            }
            Backend::Exited(code) => {
                ctx.log(format!("Process finished with exit code {}", code.map(|c| c.to_string()).unwrap_or_else(|| "?".into())));
                ctx.event("exited", json!({ "exitCode": code.unwrap_or(-1) }));
                self.process = None;
                Some("program exited".into())
            }
            Backend::Jdwp(Incoming::Events(data)) if self.c.is_none() => {
                self.early_events.push(data);
                None
            }
            Backend::Jdwp(Incoming::Events(data)) => {
                if let Err(e) = self.jdwp_events(ctx, &data) {
                    ctx.log(format!("error: {e:#}"));
                }
                None
            }
            Backend::Jdwp(Incoming::Disconnected(why)) => {
                ctx.log(format!("JVM connection closed: {why}"));
                self.kill_process();
                Some(why)
            }
        }
    }
}

fn collect_nested(c: &Client, rt: RefTypeId, out: &mut Vec<RefTypeId>, depth: u32) {
    if depth > 4 {
        return;
    }
    if let Ok(nested) = c.nested_types(rt) {
        for n in nested {
            out.push(n);
            collect_nested(c, n, out, depth + 1);
        }
    }
}

/// Map `com/acme/Foo.java` → file for every JVM-language source under `root`
/// (Java, Kotlin, Scala, Groovy, Clojure: [`crate::project::JVM_SOURCE_EXTS`]).
fn index_sources(root: &Path, map: &mut HashMap<String, PathBuf>) {
    fn walk(dir: &Path, depth: usize, map: &mut HashMap<String, PathBuf>) {
        if depth > 24 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if !crate::project::IGNORED_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                    walk(&p, depth + 1, map);
                }
            } else if crate::project::is_jvm_source(&p)
                && let Some(rel) = crate::project::rel_path_from_file(&p)
            {
                // Prefer src/main over test or generated copies.
                let is_main = p.components().zip(p.components().skip(1)).any(|(a, b)| a.as_os_str() == "src" && b.as_os_str() == "main");
                if is_main || !map.contains_key(&rel) {
                    map.insert(rel, p);
                }
            }
        }
    }
    walk(root, 0, map);
}

/// `Ljava/lang/String;` -> `java.lang.String`, `[I` -> `int[]`.
pub fn java_type_name(sig: &str) -> String {
    let dims = sig.chars().take_while(|&c| c == '[').count();
    let base = &sig[dims..];
    let name = match base {
        "Z" => "boolean".into(),
        "B" => "byte".into(),
        "C" => "char".into(),
        "S" => "short".into(),
        "I" => "int".into(),
        "J" => "long".into(),
        "F" => "float".into(),
        "D" => "double".into(),
        "V" => "void".into(),
        s => s.trim_start_matches('L').trim_end_matches(';').replace('/', "."),
    };
    name + &"[]".repeat(dims)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn type_names() {
        assert_eq!(java_type_name("[[I"), "int[][]");
        assert_eq!(java_type_name("Ljava/util/Map;"), "java.util.Map");
        assert_eq!(JdwpAdapter::class_base("com/acme/OrderService.java"), "com.acme.OrderService");
    }
}
