//! `mcp.lock.json` pins (plan §9.2). Phase 1 only has the empty placeholder; E06 fills
//! this in.

/// A lock-file snapshot, pinned for a whole frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LockSnapshot {}

impl LockSnapshot {
    /// No lock file.
    pub fn none() -> Self {
        Self {}
    }
}
