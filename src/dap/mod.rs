//! The Debug Adapter Protocol: the protocol itself — client, server
//! framework, transports, launch.json, expressions — is the `studio-dap`
//! crate (crates/studio-dap), re-exported here so `crate::dap::…` paths stay;
//! the [`providers`] (one per language: which adapter, how to install it)
//! are the app's, because they know its tools, settings and simulators.

pub use studio_dap::*;

pub mod providers;
