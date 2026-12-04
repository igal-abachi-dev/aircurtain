//! `mcp.lock.json` pins (plan §9.2): canonical hashing, the file model, and the
//! snapshot the floor verifies against.

pub mod file;
pub mod hash;

pub use file::{
    Hashing, ItemLocks, LOCKFILE_NAME, LOCKFILE_VERSION, LockFile, LockFileError, LockSnapshot,
    ServerInfo, ServerLock, Source,
};
pub use hash::{DEFAULT_EXCLUDE, HashError, ItemLock, canonical_hash, instructions_hash};
