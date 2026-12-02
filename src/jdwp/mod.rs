//! Pure-Rust Java Debug Wire Protocol implementation (no JDK/JDI needed).
//!
//! IDEs usually debug Java through JDI, a Java API that itself runs on a JVM.
//! kernway instead speaks the underlying wire protocol directly, so debugging
//! Java needs no JDK on the editor side and no extra process. The layers, from
//! the socket up:
//!
//! * [`protocol`] – binary encoding: big-endian integers, VM-negotiated ID
//!   sizes, tagged values, constants for events / suspend policies / steps.
//! * [`client`] – a connection to one JVM: handshake, packet framing, reply
//!   demultiplexing on a reader thread, typed wrappers for the commands used.
//! * [`eval`] – evaluates breakpoint conditions and logpoint `{expr}`s against
//!   a suspended frame (locals, fields, simple method calls), using the
//!   language-neutral expression engine in `crate::dap::expr`.
//! * [`adapter`] – the JDWP → DAP translation (files/lines ↔ classes/methods/
//!   bytecode indexes), implementing `crate::dap::server::DebugAdapter`. It runs
//!   in-process for kernway's own UI, or over stdio via `kernway --jdwp-dap`
//!   for any other DAP client.
pub mod adapter;
pub mod client;
pub mod eval;
pub mod protocol;
