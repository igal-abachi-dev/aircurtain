//! Frame size and nesting limits.

/// Hard limits applied while decoding untrusted frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest accepted frame in bytes (default 16 MiB).
    pub max_frame_bytes: usize,
    /// Deepest accepted array/object nesting (default 128).
    pub max_depth: usize,
}

impl Limits {
    /// The default frame cap: 16 MiB.
    pub const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
    /// The default nesting cap: 128.
    pub const DEFAULT_MAX_DEPTH: usize = 128;
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_bytes: Self::DEFAULT_MAX_FRAME_BYTES,
            max_depth: Self::DEFAULT_MAX_DEPTH,
        }
    }
}
