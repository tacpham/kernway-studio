//! Debug Adapter Protocol: the single debugging standard inside kernway.
//!
//! * [`session`]   – the generic client (one implementation for every language)
//! * [`server`]    – generic adapter side: implement [`server::DebugAdapter`]
//! * [`transport`] – [`transport::Transport`] + in-proc / stdio / TCP impls
//! * [`providers`] – [`providers::DebuggerProvider`] per language
//! * [`config`]    – `launch.json`-compatible configurations
//! * [`form`]      – Form view of a configuration (fields ↔ JSON keys)
//! * [`expr`]      – breakpoint conditions / hit counts / logpoints for adapters
//!   that evaluate them themselves (the JDWP adapter)

pub mod compat;
pub mod config;
pub mod expr;
pub mod form;
pub mod server;
pub mod session;
pub mod transport;
pub mod wire;
