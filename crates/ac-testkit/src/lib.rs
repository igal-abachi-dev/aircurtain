//! Independent fixtures and test drivers.
#![forbid(unsafe_code)]

pub mod bins;
pub mod host;

pub use bins::fixture_bin;
pub use host::{HostError, LineDir, ScriptedHost, TranscriptLine};
