//! Data formats, shared by the format modules (json, csv, yaml, toml,
//! properties) and the database export / import: parsing with the line of
//! each problem, and converting between formats through one model
//! (`serde_json::Value`).

pub mod convert;
pub mod json;
pub mod yaml;
pub mod schemas;

/// A problem in a data file: 0-based line and column, and whether it is only a warning.
#[derive(Clone, Debug, PartialEq)]
pub struct DataProblem {
    pub line: usize,
    pub col: usize,
    pub message: String,
    pub warning: bool,
}

impl DataProblem {
    pub fn error(line: usize, col: usize, message: impl Into<String>) -> Self {
        DataProblem { line, col, message: message.into(), warning: false }
    }
    pub fn warning(line: usize, col: usize, message: impl Into<String>) -> Self {
        DataProblem { line, col, message: message.into(), warning: true }
    }
}
