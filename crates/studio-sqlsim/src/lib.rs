//! SQL / PL/SQL program simulation: step through an Oracle package or a MySQL
//! stored procedure **without the database's debug mode**, seeing which
//! tables each statement reads and which it would write.
//!
//! # Why simulate
//! Production databases rarely allow `DBMS_DEBUG_JDWP` / debug privileges, and
//! a real run would write data. The simulator walks the source itself:
//! control flow, variables and exception handlers run here; expressions and
//! queries are evaluated **by the database** (so built-in functions, dates
//! and NULL rules behave exactly as on the server); data-changing statements
//! are **never executed** — they are previewed (the rows an UPDATE / DELETE
//! would touch, the values an INSERT would write) and reported.
//!
//! # Parts
//! * [`lex`] / [`parse`] → [`ast`]: the program tree (control flow, names, lines);
//! * [`access`]: which tables each line reads / writes (static, no database);
//! * `engine`: the stepping interpreter over a [`engine::SimDb`];
//! * `adapter`: the in-process debug adapter (breakpoints, step, variables);
//!   the database it reads comes from the app (`adapter::spawn`'s `open_db`).

pub mod access;
pub mod adapter;
pub mod ast;
pub mod engine;
pub mod lex;
pub mod parse;
pub mod value;
