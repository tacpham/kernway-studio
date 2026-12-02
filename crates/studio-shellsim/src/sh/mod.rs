//! sh / bash / zsh: parser ([`parse`] → [`ast`]) and the stepping
//! interpreter ([`engine`]).

pub mod arith;
pub mod ast;
pub mod engine;
pub mod glob;
pub mod parse;
