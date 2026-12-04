//! Sublayer 2: the user's policy (plan §9.3). Phase 1 only has the `dev` placeholder;
//! E10 fills this in.

/// The operating mode resolved at startup (plan §9.3.0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PolicyMode {
    /// No policy file: observe everything, enforce only the floor.
    #[default]
    Dev,
    /// A policy file is enforced.
    Policy,
    /// Policy plus a lock file; unpinned items are blocked.
    Locked,
    /// Policy denies become `would_deny` findings (plan §4.4 rule 5).
    Monitor,
}

/// A compiled policy snapshot, pinned for a whole frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledPolicy {
    /// The mode.
    pub mode: PolicyMode,
}

impl CompiledPolicy {
    /// Dev mode with no rules.
    pub fn dev() -> Self {
        Self {
            mode: PolicyMode::Dev,
        }
    }
}
