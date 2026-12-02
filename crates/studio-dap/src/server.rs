//! Generic DAP *server* side. Everything protocol-related (message loop,
//! sequence numbers, response/event framing, request dispatch, threading)
//! lives here once; a concrete debugger only implements [`DebugAdapter`].

use super::wire;
use anyhow::{Result, bail};
use serde_json::{Value as J, json};
use std::sync::mpsc::{self, Sender};

/// Handed to adapter methods so they can emit events.
pub struct AdapterCtx {
    out: Box<dyn Fn(J) + Send>,
    seq: i64,
}

impl AdapterCtx {
    fn next_seq(&mut self) -> i64 {
        self.seq += 1;
        self.seq
    }

    pub fn event(&mut self, name: &str, body: J) {
        let s = self.next_seq();
        (self.out)(wire::event(s, name, body));
    }

    /// `output` event shown in the client's debug console.
    pub fn log(&mut self, text: impl Into<String>) {
        self.event("output", json!({ "category": "console", "output": text.into() + "\n" }));
    }

    pub fn stopped(&mut self, reason: &str, thread: i64, text: Option<String>, hit_breakpoints: &[i64]) {
        let mut body = json!({ "reason": reason, "threadId": thread, "allThreadsStopped": false });
        if let Some(t) = text {
            body["description"] = json!(format!("{reason}: {t}"));
            body["text"] = json!(t);
        }
        if !hit_breakpoints.is_empty() {
            body["hitBreakpointIds"] = json!(hit_breakpoints);
        }
        self.event("stopped", body);
    }

    pub fn breakpoint_changed(&mut self, id: i64, verified: bool, line: u32, message: Option<&str>) {
        let mut bp = json!({ "id": id, "verified": verified, "line": line });
        if let Some(m) = message {
            bp["message"] = json!(m);
        }
        self.event("breakpoint", json!({ "reason": "changed", "breakpoint": bp }));
    }
}

/// What a concrete debugger implements. Each method receives the request's
/// `arguments` and returns the response `body`. Defaults reply "unsupported",
/// so an adapter only implements what its debugger can do; the capabilities it
/// advertises in [`DebugAdapter::capabilities`] tell clients what to expect.
#[allow(unused_variables)]
pub trait DebugAdapter: Send + 'static {
    /// Messages from the debuggee backend (e.g. JDWP event packets).
    type Backend: Send + 'static;

    fn capabilities(&self) -> J;

    fn launch(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        bail!("launch is not supported by this adapter")
    }
    fn attach(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        bail!("attach is not supported by this adapter")
    }
    fn configuration_done(&mut self, ctx: &mut AdapterCtx) -> Result<J> {
        Ok(json!({}))
    }
    fn set_breakpoints(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    fn set_exception_breakpoints(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        Ok(json!({}))
    }
    fn threads(&mut self, ctx: &mut AdapterCtx) -> Result<J>;
    /// Must honour `startFrame` / `levels` (paging) and return `totalFrames`.
    fn stack_trace(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    fn scopes(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    /// Must honour `start` / `count` for indexed children (paging).
    fn variables(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    fn continue_(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    fn next(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    fn step_in(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    fn step_out(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    fn pause(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        bail!("pause is not supported by this adapter")
    }
    fn evaluate(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J> {
        bail!("evaluate is not supported by this adapter")
    }
    fn disconnect(&mut self, ctx: &mut AdapterCtx, args: &J) -> Result<J>;
    /// Requests outside the DAP spec (kernway extensions such as
    /// `kernway/setProbes`). Advertise them in [`DebugAdapter::capabilities`].
    fn custom(&mut self, ctx: &mut AdapterCtx, command: &str, args: &J) -> Result<J> {
        bail!("unsupported request: {command}")
    }

    /// Called after a successful `attach`/`launch` response; default sends `initialized`.
    fn after_start(&mut self, ctx: &mut AdapterCtx) {
        ctx.event("initialized", json!({}));
    }

    /// A message from the backend. Return `Some(reason)` to end the session.
    fn on_backend(&mut self, ctx: &mut AdapterCtx, msg: Self::Backend) -> Option<String>;
}

enum Msg<B> {
    Dap(J),
    Backend(B),
}

/// Lets an adapter hand its backend connection a way to post messages into
/// the adapter's event loop.
pub struct BackendSender<B>(Sender<Msg<B>>);

impl<B> Clone for BackendSender<B> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<B> BackendSender<B> {
    pub fn send(&self, b: B) -> bool {
        self.0.send(Msg::Backend(b)).is_ok()
    }
}

fn dispatch<A: DebugAdapter>(a: &mut A, ctx: &mut AdapterCtx, cmd: &str, args: &J) -> Result<J> {
    match cmd {
        "initialize" => Ok(a.capabilities()),
        "launch" => a.launch(ctx, args),
        "attach" => a.attach(ctx, args),
        "configurationDone" => a.configuration_done(ctx),
        "setBreakpoints" => a.set_breakpoints(ctx, args),
        "setExceptionBreakpoints" => a.set_exception_breakpoints(ctx, args),
        "threads" => a.threads(ctx),
        "stackTrace" => a.stack_trace(ctx, args),
        "scopes" => a.scopes(ctx, args),
        "variables" => a.variables(ctx, args),
        "continue" => a.continue_(ctx, args),
        "next" => a.next(ctx, args),
        "stepIn" => a.step_in(ctx, args),
        "stepOut" => a.step_out(ctx, args),
        "pause" => a.pause(ctx, args),
        "evaluate" => a.evaluate(ctx, args),
        "disconnect" | "terminate" => a.disconnect(ctx, args),
        other => a.custom(ctx, other, args),
    }
}

/// Run any [`DebugAdapter`] on its own thread. Returns the sender for DAP
/// requests; `out` receives responses/events, `closed` fires once at the end.
pub fn spawn<A: DebugAdapter>(
    make: impl FnOnce(BackendSender<A::Backend>) -> A + Send + 'static,
    out: impl Fn(J) + Send + 'static,
    closed: impl FnOnce(String) + Send + 'static,
) -> Sender<J> {
    let (tx, rx) = mpsc::channel::<Msg<A::Backend>>();
    let (dap_tx, dap_rx) = mpsc::channel::<J>();
    let fwd = tx.clone();
    std::thread::spawn(move || {
        while let Ok(v) = dap_rx.recv() {
            if fwd.send(Msg::Dap(v)).is_err() {
                break;
            }
        }
    });
    let backend = BackendSender(tx);
    std::thread::Builder::new()
        .name("dap-adapter".into())
        .spawn(move || {
            let mut adapter = make(backend);
            let mut ctx = AdapterCtx { out: Box::new(out), seq: 0 };
            let why = loop {
                let Ok(msg) = rx.recv() else { break "client gone".to_string() };
                match msg {
                    Msg::Dap(req) => {
                        if req["type"] != "request" {
                            continue;
                        }
                        let cmd = req["command"].as_str().unwrap_or("").to_string();
                        let r = dispatch(&mut adapter, &mut ctx, &cmd, &req["arguments"]);
                        let ok = r.is_ok();
                        let seq = ctx.next_seq();
                        let resp = match r {
                            Ok(body) => wire::response_ok(seq, &req, body),
                            Err(e) => wire::response_err(seq, &req, &format!("{e:#}")),
                        };
                        (ctx.out)(resp);
                        if ok && (cmd == "attach" || cmd == "launch") {
                            adapter.after_start(&mut ctx);
                        }
                        if cmd == "disconnect" || cmd == "terminate" {
                            ctx.event("terminated", json!({}));
                            break "disconnected".to_string();
                        }
                    }
                    Msg::Backend(b) => {
                        if let Some(why) = adapter.on_backend(&mut ctx, b) {
                            ctx.event("terminated", json!({}));
                            break why;
                        }
                    }
                }
            };
            closed(why);
        })
        .expect("spawn adapter thread");
    dap_tx
}

/// Serve any adapter over this process's stdin/stdout (standard DAP stdio mode).
pub fn serve_stdio<A: DebugAdapter>(make: impl FnOnce(BackendSender<A::Backend>) -> A + Send + 'static) {
    use std::io::Write;
    let out = std::sync::Mutex::new(std::io::stdout());
    let (done_tx, done_rx) = mpsc::channel::<()>();
    let tx = spawn::<A>(
        make,
        move |v| {
            let mut o = out.lock().unwrap();
            let _ = wire::write_message(&mut *o, &v);
        },
        move |_| {
            let _ = done_tx.send(());
        },
    );
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut r = stdin.lock();
        while let Ok(Some(v)) = wire::read_message(&mut r) {
            if tx.send(v).is_err() {
                break;
            }
        }
    });
    let _ = done_rx.recv();
    let _ = std::io::stdout().flush();
}
