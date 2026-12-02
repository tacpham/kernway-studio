//! Blocking JDWP client: one background reader thread demultiplexes replies
//! (matched by packet id) and forwards composite events to a callback.
//!
//! ## Design
//! JDWP is a request/reply protocol over one TCP socket, interleaved with
//! asynchronous event packets from the VM. The client therefore splits the
//! socket:
//!
//! * **Writers** (any thread) allocate a packet id, register a one-shot
//!   channel for it in `pending`, write the packet under a mutex and wait on
//!   the channel ([`Client::raw`], with a timeout so a dead VM cannot hang the
//!   adapter).
//! * **The `jdwp-reader` thread** reads every packet. Replies are routed to
//!   the waiting channel by id; `Event.Composite` command packets (set 64,
//!   command 100) are handed to the owner's callback as raw bytes, to be
//!   parsed later with [`Client::parse_events`] (parsing needs the ID sizes,
//!   which are only known after the connection is established).
//!
//! Because replies are matched by id, several commands can be in flight at
//! once; [`Client::thread_names`] uses that to fetch many names in one round
//! trip, which matters on high-latency SSH tunnels.
//!
//! ## Connecting
//! [`Client::connect`] opens the socket, exchanges the `JDWP-Handshake`, starts
//! the reader and then negotiates [`IdSizes`] (VirtualMachine.IDSizes) before
//! any other command.
//!
//! The typed methods below are thin wrappers named after JDWP commands; the
//! numbers in their docs are `command set / command`.

use super::protocol::*;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Reply {
    error: u16,
    data: Vec<u8>,
}

/// Packet id → channel of the thread waiting for that reply.
type Pending = Arc<Mutex<HashMap<u32, Sender<Reply>>>>;

/// A connection to one JVM's JDWP agent. Shared as `Arc<Client>`.
pub struct Client {
    stream: Arc<Mutex<TcpStream>>,
    next_id: Arc<AtomicU32>,
    /// Thread currently running an `invoke_method` for us (0 = none) and the
    /// object-ID width the reader needs to recognise it. See [`Client::connect`].
    invoking: Arc<AtomicU64>,
    object_id_size: Arc<std::sync::atomic::AtomicUsize>,
    pending: Pending,
    alive: Arc<AtomicBool>,
    /// ID widths negotiated with this VM.
    pub ids: IdSizes,
    /// Maximum wait for a reply.
    timeout: Duration,
}

// ---------------- Reply types ----------------

/// A method as listed by ReferenceType.Methods.
#[derive(Clone, Debug)]
pub struct MethodInfo {
    pub id: MethodId,
    pub name: String,
    pub signature: String,
    pub modifiers: i32,
}

/// A field as listed by ReferenceType.Fields.
#[derive(Clone, Debug)]
pub struct FieldInfo {
    pub id: FieldId,
    pub name: String,
    pub signature: String,
    pub modifiers: i32,
}

/// Method.LineTable: the bytecode range of a method and its line entries.
#[derive(Clone, Debug, Default)]
pub struct LineTable {
    pub start: u64,
    pub end: u64,
    /// (code index, source line)
    pub lines: Vec<(u64, i32)>,
}

/// One entry of Method.VariableTable: a local is live in `slot` for
/// `length` bytecodes starting at `code_index`.
#[derive(Clone, Debug)]
pub struct LocalVar {
    pub code_index: u64,
    pub name: String,
    pub signature: String,
    pub length: u32,
    pub slot: i32,
}

/// EventRequest modifiers (filters) supported by [`Client::set_event`].
pub enum Modifier {
    /// Fire only on the n-th occurrence, then expire.
    Count(i32),
    ThreadOnly(ThreadId),
    ClassMatch(String),
    ClassExclude(String),
    /// ClassPrepare only: classes whose SourceFile attribute matches (`Shop.kt`).
    SourceNameMatch(String),
    LocationOnly(Location),
    ExceptionOnly { ref_type: RefTypeId, caught: bool, uncaught: bool },
    Step { thread: ThreadId, size: i32, depth: i32 },
}

/// A decoded event from an Event.Composite packet.
#[derive(Clone, Debug)]
pub enum Event {
    VmStart { thread: ThreadId },
    VmDeath,
    Breakpoint { request: i32, thread: ThreadId, location: Location },
    Step { request: i32, thread: ThreadId, location: Location },
    /// A method was entered (the step into's companion request, see the adapter).
    MethodEntry { request: i32, thread: ThreadId, location: Location },
    Exception { request: i32, thread: ThreadId, location: Location, exception: ObjectId, catch: Option<Location> },
    ClassPrepare { request: i32, thread: ThreadId, ref_type: RefTypeId, signature: String },
    ThreadStart { thread: ThreadId },
    ThreadDeath { thread: ThreadId },
    /// An event kind we do not decode; parsing stops there.
    Other { kind: u8 },
}

/// All events of one composite packet, plus what the VM suspended for them.
#[derive(Clone, Debug)]
pub struct EventSet {
    pub suspend_policy: u8,
    pub events: Vec<Event>,
}

/// What the reader thread delivers to the owner.
pub enum Incoming {
    /// Raw Event.Composite payload; decode with [`Client::parse_events`].
    Events(Vec<u8>),
    /// The connection ended; carries the reason. Sent once.
    Disconnected(String),
}

impl Client {
    /// Connects, performs the handshake and negotiates ID sizes.
    pub fn connect(
        addr: &str,
        on_incoming: impl Fn(Incoming) + Send + 'static,
    ) -> Result<Arc<Client>> {
        // `localhost` resolves to both ::1 and 127.0.0.1; a JVM started with
        // `address=5005` listens on IPv4 only, so try every address in turn.
        let addrs: Vec<_> = addr.to_socket_addrs().with_context(|| format!("cannot resolve {addr}"))?.collect();
        if addrs.is_empty() {
            bail!("cannot resolve {addr}");
        }
        let mut last_err = None;
        let mut stream = None;
        for sock in &addrs {
            match TcpStream::connect_timeout(sock, Duration::from_secs(3)) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        let mut stream = match stream {
            Some(s) => s,
            None => {
                return Err(last_err.unwrap())
                    .with_context(|| format!("cannot connect to {addr} — is the JVM started with -agentlib:jdwp?"));
            }
        };
        stream.set_nodelay(true).ok();
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.write_all(HANDSHAKE)?;
        let mut hs = [0u8; 14];
        stream.read_exact(&mut hs).context("JDWP handshake failed (port is open but not a JDWP agent?)")?;
        if hs != HANDSHAKE {
            bail!("bad JDWP handshake reply: {:?}", String::from_utf8_lossy(&hs));
        }
        stream.set_read_timeout(None)?;

        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let mut reader = stream.try_clone()?;
        let stream = Arc::new(Mutex::new(stream));
        let next_id = Arc::new(AtomicU32::new(1));
        let invoking = Arc::new(AtomicU64::new(0));
        let object_id_size = Arc::new(std::sync::atomic::AtomicUsize::new(8));
        {
            let pending = pending.clone();
            let alive = alive.clone();
            let (writer, next_id, invoking, oid) = (stream.clone(), next_id.clone(), invoking.clone(), object_id_size.clone());
            std::thread::Builder::new().name("jdwp-reader".into()).spawn(move || {
                let reason = loop {
                    match read_packet(&mut reader) {
                        Ok((id, flags, a, b, data)) => {
                            if flags & FLAG_REPLY != 0 {
                                let error = u16::from_be_bytes([a, b]);
                                if let Some(tx) = pending.lock().unwrap().remove(&id) {
                                    let _ = tx.send(Reply { error, data });
                                }
                            } else if a == 64 && b == 100 {
                                // Event.Composite: the only command the VM sends us.
                                //
                                // While we run a method in the debuggee (toString() for a
                                // probe, a condition…) that thread may hit a breakpoint or
                                // load a class. Its event would suspend it, the invoke would
                                // never return, and the adapter — blocked waiting for that
                                // reply — could not handle the event: a deadlock. So, like
                                // IntelliJ ("breakpoint skipped during evaluation"), resume
                                // such a thread right here; breakpoints/steps are dropped,
                                // class-prepare events still go through (resuming twice is harmless).
                                let busy = invoking.load(Ordering::SeqCst);
                                if busy != 0
                                    && let Some((kind, thread)) = first_event_thread(&data, oid.load(Ordering::SeqCst))
                                    && thread == busy
                                {
                                    let sizes = IdSizes { object: oid.load(Ordering::SeqCst), ..IdSizes::default() };
                                    let mut w = Writer::new(&sizes);
                                    w.object(thread);
                                    let id = next_id.fetch_add(1, Ordering::SeqCst);
                                    let _ = writer.lock().unwrap().write_all(&packet(id, 11, 3, &w.buf)); // ThreadReference.Resume
                                    if kind != event_kind::CLASS_PREPARE {
                                        continue;
                                    }
                                }
                                on_incoming(Incoming::Events(data));
                            }
                        }
                        Err(e) => break e.to_string(),
                    }
                };
                alive.store(false, Ordering::SeqCst);
                pending.lock().unwrap().clear();
                on_incoming(Incoming::Disconnected(reason));
            })?;
        }

        let mut client = Client {
            stream,
            next_id,
            invoking,
            object_id_size,
            pending,
            alive,
            ids: IdSizes::default(),
            timeout: Duration::from_secs(15),
        };
        // VirtualMachine.IDSizes (1/7). Sent with the 8-byte defaults, which is
        // fine: the request has no payload and the reply contains only i32s.
        let d = client.raw(1, 7, Vec::new())?;
        let r = &mut Reader::new(&d, &client.ids);
        client.ids = IdSizes {
            field: r.i32()? as usize,
            method: r.i32()? as usize,
            object: r.i32()? as usize,
            reference_type: r.i32()? as usize,
            frame: r.i32()? as usize,
        };
        client.object_id_size.store(client.ids.object, Ordering::SeqCst);
        Ok(Arc::new(client))
    }

    /// False once the reader thread has seen the connection drop.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// A payload writer using this VM's ID sizes.
    pub fn w(&self) -> Writer<'_> {
        Writer::new(&self.ids)
    }

    /// Send a command without waiting; the reply arrives on the returned channel.
    fn send_async(&self, set: u8, cmd: u8, payload: Vec<u8>) -> Result<mpsc::Receiver<Reply>> {
        if !self.is_alive() {
            bail!("debugger disconnected");
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let pkt = packet(id, set, cmd, &payload);
        self.stream.lock().unwrap().write_all(&pkt)?;
        Ok(rx)
    }

    /// Sends a command and blocks until its reply arrives.
    pub fn raw(&self, set: u8, cmd: u8, payload: Vec<u8>) -> Result<Vec<u8>> {
        let rx = self.send_async(set, cmd, payload)?;
        let reply = rx
            .recv_timeout(self.timeout)
            .map_err(|_| anyhow!("JDWP command {set}/{cmd} timed out or connection closed"))?;
        if reply.error != 0 {
            bail!("JDWP {set}/{cmd}: {} ({})", error_name(reply.error), reply.error);
        }
        Ok(reply.data)
    }

    /// [`Client::raw`] plus parsing of the reply payload.
    fn cmd<T>(&self, set: u8, cmd: u8, payload: Vec<u8>, parse: impl FnOnce(&mut Reader) -> Result<T>) -> Result<T> {
        let data = self.raw(set, cmd, payload)?;
        parse(&mut Reader::new(&data, &self.ids))
    }

    /// Dispose the session (the VM resumes and drops our requests) and close the socket.
    pub fn disconnect(&self) {
        let _ = self.raw(1, 6, Vec::new()); // VirtualMachine.Dispose: resumes VM, removes requests
        let _ = self.stream.lock().unwrap().shutdown(Shutdown::Both);
    }

    // ---------------- VirtualMachine ----------------

    /// VirtualMachine.Version (1/1): the VM version string.
    pub fn version(&self) -> Result<String> {
        self.cmd(1, 1, vec![], |r| {
            let _desc = r.string()?;
            let _major = r.i32()?;
            let _minor = r.i32()?;
            let vm_version = r.string()?;
            let vm_name = r.string()?;
            Ok(format!("{vm_name} {vm_version}"))
        })
    }

    /// VirtualMachine.ClassesBySignature (1/2): loaded classes matching a JNI signature, as (type tag, id).
    pub fn classes_by_signature(&self, sig: &str) -> Result<Vec<(u8, RefTypeId)>> {
        let mut w = self.w();
        w.string(sig);
        self.cmd(1, 2, w.buf, |r| {
            let n = r.i32()?;
            (0..n)
                .map(|_| {
                    let tag = r.u8()?;
                    let id = r.ref_type()?;
                    let _status = r.i32()?;
                    Ok((tag, id))
                })
                .collect()
        })
    }

    /// VirtualMachine.RedefineClasses (1/18): new class files for loaded
    /// classes (HotSwap). The JVM accepts changed method bodies only: a new
    /// or removed method / field, or a changed signature, is refused.
    pub fn redefine_classes(&self, classes: &[(RefTypeId, Vec<u8>)]) -> Result<()> {
        let mut w = self.w();
        w.i32(classes.len() as i32);
        for (id, bytes) in classes {
            w.ref_type(*id);
            w.i32(bytes.len() as i32);
            w.buf.extend_from_slice(bytes);
        }
        self.raw(1, 18, w.buf).map(|_| ())
    }

    /// VirtualMachine.AllThreads (1/4).
    pub fn all_threads(&self) -> Result<Vec<ThreadId>> {
        self.cmd(1, 4, vec![], |r| (0..r.i32()?).map(|_| r.object()).collect())
    }

    /// VirtualMachine.Suspend (1/8).
    pub fn suspend_all(&self) -> Result<()> {
        self.raw(1, 8, vec![]).map(|_| ())
    }

    /// VirtualMachine.Resume (1/9).
    pub fn resume_all(&self) -> Result<()> {
        self.raw(1, 9, vec![]).map(|_| ())
    }

    // ---------------- ReferenceType ----------------

    /// ReferenceType.Signature (2/1): JNI signature such as `Lcom/acme/Foo;`.
    pub fn signature(&self, rt: RefTypeId) -> Result<String> {
        let mut w = self.w();
        w.ref_type(rt);
        self.cmd(2, 1, w.buf, |r| r.string())
    }

    /// ReferenceType.Fields (2/4): declared fields only (not inherited).
    pub fn fields(&self, rt: RefTypeId) -> Result<Vec<FieldInfo>> {
        let mut w = self.w();
        w.ref_type(rt);
        self.cmd(2, 4, w.buf, |r| {
            (0..r.i32()?)
                .map(|_| {
                    Ok(FieldInfo { id: r.field()?, name: r.string()?, signature: r.string()?, modifiers: r.i32()? })
                })
                .collect()
        })
    }

    /// ReferenceType.Interfaces (2/10): the interfaces a class implements
    /// directly (for an interface: the ones it extends).
    pub fn interfaces(&self, rt: RefTypeId) -> Result<Vec<RefTypeId>> {
        let mut w = self.w();
        w.ref_type(rt);
        self.cmd(2, 10, w.buf, |r| (0..r.i32()?).map(|_| r.ref_type()).collect())
    }

    /// ReferenceType.Methods (2/5): declared methods only.
    pub fn methods(&self, rt: RefTypeId) -> Result<Vec<MethodInfo>> {
        let mut w = self.w();
        w.ref_type(rt);
        self.cmd(2, 5, w.buf, |r| {
            (0..r.i32()?)
                .map(|_| {
                    Ok(MethodInfo { id: r.method()?, name: r.string()?, signature: r.string()?, modifiers: r.i32()? })
                })
                .collect()
        })
    }

    /// ReferenceType.GetValues (2/6): values of static fields.
    pub fn static_values(&self, rt: RefTypeId, fields: &[FieldId]) -> Result<Vec<Value>> {
        let mut w = self.w();
        w.ref_type(rt).i32(fields.len() as i32);
        for f in fields {
            w.field(*f);
        }
        self.cmd(2, 6, w.buf, |r| (0..r.i32()?).map(|_| r.tagged_value()).collect())
    }

    /// ReferenceType.SourceFile (2/7): e.g. `Foo.java` (fails with ABSENT_INFORMATION without debug info).
    pub fn source_file(&self, rt: RefTypeId) -> Result<String> {
        let mut w = self.w();
        w.ref_type(rt);
        self.cmd(2, 7, w.buf, |r| r.string())
    }

    /// ReferenceType.NestedTypes (2/8).
    pub fn nested_types(&self, rt: RefTypeId) -> Result<Vec<RefTypeId>> {
        let mut w = self.w();
        w.ref_type(rt);
        self.cmd(2, 8, w.buf, |r| {
            (0..r.i32()?)
                .map(|_| {
                    r.u8()?;
                    r.ref_type()
                })
                .collect()
        })
    }

    // ---------------- ClassType ----------------

    /// ClassType.Superclass (3/1); 0 for `java.lang.Object`.
    pub fn superclass(&self, class: RefTypeId) -> Result<RefTypeId> {
        let mut w = self.w();
        w.ref_type(class);
        self.cmd(3, 1, w.buf, |r| r.ref_type())
    }

    // ---------------- Method ----------------

    /// Method.LineTable (6/1): maps bytecode indexes to source lines.
    pub fn line_table(&self, rt: RefTypeId, m: MethodId) -> Result<LineTable> {
        let mut w = self.w();
        w.ref_type(rt).method(m);
        self.cmd(6, 1, w.buf, |r| {
            let start = r.u64()?;
            let end = r.u64()?;
            let lines = (0..r.i32()?).map(|_| Ok((r.u64()?, r.i32()?))).collect::<Result<_>>()?;
            Ok(LineTable { start, end, lines })
        })
    }

    /// Method.VariableTable (6/2): local variable slots (requires `-g` debug info).
    pub fn variable_table(&self, rt: RefTypeId, m: MethodId) -> Result<Vec<LocalVar>> {
        let mut w = self.w();
        w.ref_type(rt).method(m);
        self.cmd(6, 2, w.buf, |r| {
            let _arg_cnt = r.i32()?;
            (0..r.i32()?)
                .map(|_| {
                    Ok(LocalVar {
                        code_index: r.u64()?,
                        name: r.string()?,
                        signature: r.string()?,
                        length: r.i32()? as u32,
                        slot: r.i32()?,
                    })
                })
                .collect()
        })
    }

    // ---------------- ObjectReference ----------------

    /// ObjectReference.ReferenceType (9/1): runtime class of an object.
    pub fn object_type(&self, obj: ObjectId) -> Result<(u8, RefTypeId)> {
        let mut w = self.w();
        w.object(obj);
        self.cmd(9, 1, w.buf, |r| Ok((r.u8()?, r.ref_type()?)))
    }

    /// ObjectReference.GetValues (9/2): instance field values.
    pub fn object_values(&self, obj: ObjectId, fields: &[FieldId]) -> Result<Vec<Value>> {
        let mut w = self.w();
        w.object(obj).i32(fields.len() as i32);
        for f in fields {
            w.field(*f);
        }
        self.cmd(9, 2, w.buf, |r| (0..r.i32()?).map(|_| r.tagged_value()).collect())
    }

    /// ObjectReference.InvokeMethod, single-threaded. Thread must be suspended by an event.
    /// Returns (result, thrown exception id or 0).
    pub fn invoke_method(
        &self,
        obj: ObjectId,
        thread: ThreadId,
        class: RefTypeId,
        method: MethodId,
        args: &[Value],
    ) -> Result<(Value, ObjectId)> {
        let mut w = self.w();
        w.object(obj).object(thread).ref_type(class).method(method).i32(args.len() as i32);
        for a in args {
            w.tagged_value(a);
        }
        w.i32(1); // INVOKE_SINGLE_THREADED
        self.invoking.store(thread, Ordering::SeqCst);
        let r = self.cmd(9, 6, w.buf, |r| {
            let v = r.tagged_value()?;
            let _t = r.u8()?;
            let exc = r.object()?;
            Ok((v, exc))
        });
        self.invoking.store(0, Ordering::SeqCst);
        r
    }

    /// VirtualMachine.CreateString
    pub fn create_string(&self, s: &str) -> Result<ObjectId> {
        let mut w = self.w();
        w.string(s);
        self.cmd(1, 11, w.buf, |r| r.object())
    }

    // ---------------- String / Thread / Array / Frame ----------------

    /// StringReference.Value (10/1).
    pub fn string_value(&self, s: ObjectId) -> Result<String> {
        let mut w = self.w();
        w.object(s);
        self.cmd(10, 1, w.buf, |r| r.string())
    }

    /// ThreadReference.Name (11/1).
    pub fn thread_name(&self, t: ThreadId) -> Result<String> {
        let mut w = self.w();
        w.object(t);
        self.cmd(11, 1, w.buf, |r| r.string())
    }

    /// ThreadReference.Suspend (11/2).
    pub fn thread_suspend(&self, t: ThreadId) -> Result<()> {
        let mut w = self.w();
        w.object(t);
        self.raw(11, 2, w.buf).map(|_| ())
    }

    /// ThreadReference.FrameCount (11/7); the thread must be suspended.
    pub fn frame_count(&self, t: ThreadId) -> Result<i32> {
        let mut w = self.w();
        w.object(t);
        self.cmd(11, 7, w.buf, |r| r.i32())
    }

    /// Names of many threads with all requests in flight at once (one round
    /// trip instead of N — matters over SSH tunnels to remote servers).
    pub fn thread_names(&self, threads: &[ThreadId]) -> Vec<Option<String>> {
        let rxs: Vec<_> = threads
            .iter()
            .map(|t| {
                let mut w = self.w();
                w.object(*t);
                self.send_async(11, 1, w.buf)
            })
            .collect();
        rxs.into_iter()
            .map(|rx| {
                let reply = rx.ok()?.recv_timeout(self.timeout).ok()?;
                if reply.error != 0 {
                    return None;
                }
                Reader::new(&reply.data, &self.ids).string().ok()
            })
            .collect()
    }

    /// ThreadReference.Resume (11/3).
    pub fn thread_resume(&self, t: ThreadId) -> Result<()> {
        let mut w = self.w();
        w.object(t);
        self.raw(11, 3, w.buf).map(|_| ())
    }

    /// (thread status, suspend status)
    pub fn thread_status(&self, t: ThreadId) -> Result<(i32, i32)> {
        let mut w = self.w();
        w.object(t);
        self.cmd(11, 4, w.buf, |r| Ok((r.i32()?, r.i32()?)))
    }

    /// ThreadReference.Frames (11/6): `len` frames from `start` (`-1` = all remaining). Used for paged stack traces.
    pub fn frames(&self, t: ThreadId, start: i32, len: i32) -> Result<Vec<(FrameId, Location)>> {
        let mut w = self.w();
        w.object(t).i32(start).i32(len);
        self.cmd(11, 6, w.buf, |r| (0..r.i32()?).map(|_| Ok((r.frame()?, r.location()?))).collect())
    }

    /// ArrayReference.Length (13/1).
    pub fn array_length(&self, a: ObjectId) -> Result<i32> {
        let mut w = self.w();
        w.object(a);
        self.cmd(13, 1, w.buf, |r| r.i32())
    }

    /// ArrayReference.GetValues (13/2): a region of an array (paged by the adapter).
    pub fn array_values(&self, a: ObjectId, first: i32, len: i32) -> Result<Vec<Value>> {
        let mut w = self.w();
        w.object(a).i32(first).i32(len);
        self.cmd(13, 2, w.buf, |r| {
            let t = r.u8()?;
            let n = r.i32()?;
            (0..n)
                .map(|_| if is_object_tag(t) { r.tagged_value() } else { r.untagged_value(t) })
                .collect()
        })
    }

    /// StackFrame.GetValues (16/1): locals by (slot, tag).
    pub fn frame_values(&self, t: ThreadId, f: FrameId, slots: &[(i32, u8)]) -> Result<Vec<Value>> {
        let mut w = self.w();
        w.object(t).frame(f).i32(slots.len() as i32);
        for (slot, tag) in slots {
            w.i32(*slot).u8(*tag);
        }
        self.cmd(16, 1, w.buf, |r| (0..r.i32()?).map(|_| r.tagged_value()).collect())
    }

    /// StackFrame.ThisObject (16/3): `this`, or null in static methods.
    pub fn frame_this(&self, t: ThreadId, f: FrameId) -> Result<Value> {
        let mut w = self.w();
        w.object(t).frame(f);
        self.cmd(16, 3, w.buf, |r| r.tagged_value())
    }

    // ---------------- EventRequest ----------------

    /// EventRequest.Set (15/1): register an event request and return its id.
    /// Modifiers narrow it down (location, class filters, step parameters…).
    pub fn set_event(&self, kind: u8, suspend_policy: u8, mods: &[Modifier]) -> Result<i32> {
        let mut w = self.w();
        w.u8(kind).u8(suspend_policy).i32(mods.len() as i32);
        for m in mods {
            match m {
                Modifier::Count(n) => {
                    w.u8(1).i32(*n);
                }
                Modifier::ThreadOnly(t) => {
                    w.u8(3).object(*t);
                }
                Modifier::ClassMatch(p) => {
                    w.u8(5).string(p);
                }
                Modifier::SourceNameMatch(p) => {
                    w.u8(12).string(p);
                }
                Modifier::ClassExclude(p) => {
                    w.u8(6).string(p);
                }
                Modifier::LocationOnly(l) => {
                    w.u8(7).location(l);
                }
                Modifier::ExceptionOnly { ref_type, caught, uncaught } => {
                    w.u8(8).ref_type(*ref_type).u8(*caught as u8).u8(*uncaught as u8);
                }
                Modifier::Step { thread, size, depth } => {
                    w.u8(10).object(*thread).i32(*size).i32(*depth);
                }
            }
        }
        self.cmd(15, 1, w.buf, |r| r.i32())
    }

    /// EventRequest.Clear (15/2).
    pub fn clear_event(&self, kind: u8, request: i32) -> Result<()> {
        let mut w = self.w();
        w.u8(kind).i32(request);
        self.raw(15, 2, w.buf).map(|_| ())
    }

    /// Parse an Event.Composite payload received via [`Incoming::Events`].
    pub fn parse_events(&self, data: &[u8]) -> Result<EventSet> {
        use event_kind::*;
        let r = &mut Reader::new(data, &self.ids);
        let suspend_policy = r.u8()?;
        let n = r.i32()?;
        let mut events = Vec::with_capacity(n as usize);
        for _ in 0..n {
            let kind = r.u8()?;
            let request = r.i32()?;
            let ev = match kind {
                VM_START => Event::VmStart { thread: r.object()? },
                VM_DEATH => Event::VmDeath,
                BREAKPOINT => Event::Breakpoint { request, thread: r.object()?, location: r.location()? },
                SINGLE_STEP => Event::Step { request, thread: r.object()?, location: r.location()? },
                METHOD_ENTRY => Event::MethodEntry { request, thread: r.object()?, location: r.location()? },
                EXCEPTION => {
                    let thread = r.object()?;
                    let location = r.location()?;
                    let _tag = r.u8()?;
                    let exception = r.object()?;
                    let catch = r.location()?;
                    let catch = if catch.class_id == 0 { None } else { Some(catch) };
                    Event::Exception { request, thread, location, exception, catch }
                }
                CLASS_PREPARE => {
                    let thread = r.object()?;
                    let _tag = r.u8()?;
                    let ref_type = r.ref_type()?;
                    let signature = r.string()?;
                    let _status = r.i32()?;
                    Event::ClassPrepare { request, thread, ref_type, signature }
                }
                THREAD_START => Event::ThreadStart { thread: r.object()? },
                THREAD_DEATH => Event::ThreadDeath { thread: r.object()? },
                other => {
                    // Unknown layout: we cannot continue parsing safely.
                    events.push(Event::Other { kind: other });
                    break;
                }
            };
            events.push(ev);
        }
        Ok(EventSet { suspend_policy, events })
    }
}

/// Read one packet: returns (id, flags, b9, b10, data). For replies b9/b10 are
/// the error code; for commands they are the command set and command.
fn read_packet(s: &mut TcpStream) -> Result<(u32, u8, u8, u8, Vec<u8>)> {
    let mut h = [0u8; 11];
    s.read_exact(&mut h)?;
    let len = u32::from_be_bytes(h[0..4].try_into()?) as usize;
    let id = u32::from_be_bytes(h[4..8].try_into()?);
    if len < 11 {
        bail!("bad JDWP packet length {len}");
    }
    let mut data = vec![0u8; len - 11];
    s.read_exact(&mut data)?;
    Ok((id, h[8], h[9], h[10], data))
}

/// A command packet: length, id, flags = 0, command set, command, payload.
fn packet(id: u32, set: u8, cmd: u8, payload: &[u8]) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(11 + payload.len());
    pkt.extend_from_slice(&((11 + payload.len()) as u32).to_be_bytes());
    pkt.extend_from_slice(&id.to_be_bytes());
    pkt.extend_from_slice(&[0, set, cmd]);
    pkt.extend_from_slice(payload);
    pkt
}

/// Kind and thread of the first event of an Event.Composite, for the events
/// that carry a thread right after the request id.
fn first_event_thread(data: &[u8], oid: usize) -> Option<(u8, u64)> {
    use event_kind::*;
    let kind = *data.get(5)?; // suspendPolicy(1) count(4) kind(1)
    if !matches!(kind, BREAKPOINT | SINGLE_STEP | METHOD_ENTRY | EXCEPTION | CLASS_PREPARE) {
        return None;
    }
    let at = 1 + 4 + 1 + 4;
    let bytes = data.get(at..at + oid)?;
    Some((kind, bytes.iter().fold(0u64, |acc, b| acc << 8 | *b as u64)))
}
