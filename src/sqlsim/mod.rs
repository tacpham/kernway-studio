//! SQL / PL/SQL program simulation: the simulator is the `studio-sqlsim`
//! crate (crates/studio-sqlsim), re-exported here so `crate::sqlsim::…`
//! paths stay. [`db`] is the app's part: the simulator's database over the
//! project's connections and kernway's drivers.

pub use studio_sqlsim::*;

pub mod db;
