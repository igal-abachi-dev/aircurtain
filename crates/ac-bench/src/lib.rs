//! MCP reliability benchmarks and linting.
#![forbid(unsafe_code)]

pub mod assert;
pub mod chaos;
pub mod gate;
pub mod lint;
pub mod llm;
pub mod persist;
pub mod report;
pub mod score;
pub mod suite;
pub mod tokens;

pub use suite::{Suite, SuiteError};
