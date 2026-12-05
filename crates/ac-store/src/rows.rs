//! Row types for every table of plan §13.

use serde::Serialize;

pub use ac_engine::telemetry::SessionRow;

/// The listing columns of a `frames` row (no payloads).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FrameRow {
    /// Monotonic id; the tail cursor.
    pub id: i64,
    /// The session.
    pub session_id: String,
    /// Per-session sequence number.
    pub seq: i64,
    /// Microseconds since the epoch.
    pub ts_us: i64,
    /// `host_to_server` or `server_to_host`.
    pub direction: String,
    /// `request`, `notification`, `response`, `error_response`, `batch` or `invalid`.
    pub kind: String,
    /// The method.
    pub method: Option<String>,
    /// The JSON-RPC id, as JSON text.
    pub rpc_id: Option<String>,
    /// Tool, prompt or URI.
    pub name: Option<String>,
    /// What happened.
    pub status: String,
    /// Where it came from.
    pub origin: String,
    /// The linked request or response.
    pub pair_id: Option<i64>,
    /// Response latency.
    pub latency_us: Option<i64>,
    /// The original payload size in bytes.
    pub size: i64,
}

/// A `findings` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FindingRow {
    /// ULID.
    pub id: String,
    /// The frame.
    pub frame_id: Option<i64>,
    /// The session.
    pub session_id: String,
    /// `floor`, `policy`, `callout` or `internal`.
    pub layer: String,
    /// The rule.
    pub rule: String,
    /// `info` … `critical`.
    pub severity: String,
    /// What happened.
    pub action: String,
    /// Human-readable text.
    pub message: String,
    /// JSON text.
    pub detail: Option<String>,
}

/// A `catalog_snapshots` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SnapshotRow {
    /// The server.
    pub server: String,
    /// `tool`, `prompt`, `resource` or `resource_template`.
    pub kind: String,
    /// The item name or URI.
    pub item: String,
    /// Hex SHA-256 of the canonical form.
    pub sha256: String,
    /// The canonical JSON.
    pub canonical: String,
    /// Microseconds since the epoch.
    pub first_seen: i64,
    /// Microseconds since the epoch.
    pub last_seen: i64,
}

pub use ac_engine::telemetry::HoldRow;

pub use ac_engine::telemetry::{BenchRunRow, BenchTrialRow};
