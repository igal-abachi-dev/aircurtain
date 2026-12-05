//! Trace persistence and queries (plan §13, §7.4).
//!
//! One [`StoreWriter`](writer::StoreWriter) thread per process owns the only writer
//! connection; queries go through a small read-only [`ReaderPool`](pool::ReaderPool).
#![forbid(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::unreachable
    )
)]

pub mod conn;
pub mod migrate;
pub mod pool;
pub mod read;
pub mod redact;
pub mod retention;
pub mod rows;
pub mod tail;
pub mod writer;

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub use conn::{default_db_path, open_reader, open_writer};
pub use read::{FrameDetail, FrameQuery, Page, SessionQuery, Store};
pub use redact::Redactor;
pub use retention::RetentionPolicy;
pub use rows::{
    BenchRunRow, BenchTrialRow, FindingRow, FrameRow, HoldRow, SessionRow, SnapshotRow,
};
pub use tail::DbTail;
pub use writer::{StoreMsg, StoreWriter, StoreWriterHandle, WriterConfig};

/// Store failures.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// SQLite failed.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// The journal mode couldn't be switched to WAL (for example on a network drive).
    #[error("could not enable WAL (got journal_mode={0}); is the database on a local drive?")]
    NotWal(String),
    /// A file operation failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path involved.
        path: PathBuf,
        /// The cause.
        source: std::io::Error,
    },
    /// The writer thread is gone or didn't answer in time.
    #[error("store writer unavailable: {0}")]
    Writer(&'static str),
    /// A queued write failed and was not stored.
    #[error("a write was lost: {0}")]
    WriteFailed(String),
}

/// Microseconds since the Unix epoch.
pub fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}
