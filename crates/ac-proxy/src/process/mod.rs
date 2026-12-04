//! Spawning the upstream server: command resolution, the process tree and the stderr
//! pump (plan §8.7, ADR-0001).

pub mod resolve;
pub mod stderr;
pub mod tree;

pub use resolve::{CommandSpec, ResolveError, ResolvedCommand, Via, resolve};
pub use stderr::{ServerLog, spawn_stderr_pump};
pub use tree::{ChildStdio, ExitInfo, ProcessTree, SpawnError};
