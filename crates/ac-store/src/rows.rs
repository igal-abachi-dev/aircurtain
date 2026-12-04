//! Row types for every table of plan §13.

use serde::Serialize;

/// A `sessions` row.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SessionRow {
    /// ULID.
    pub id: String,
    /// The server name.
    pub name: Option<String>,
    /// `wrap`, `bridge`, `proxy` or `bench`.
    pub mode: String,
    /// `dev`, `policy`, `locked` or `monitor`.
    pub policy_mode: String,
    /// Downstream transport.
    pub down_transport: Option<String>,
    /// Upstream transport.
    pub up_transport: Option<String>,
    /// The upstream command or URL, redacted.
    pub upstream: Option<String>,
    /// `legacy` or `modern`.
    pub era: Option<String>,
    /// The negotiated version.
    pub protocol_version: Option<String>,
    /// JSON text.
    pub client_info: Option<String>,
    /// JSON text.
    pub server_info: Option<String>,
    /// The proxy's process id.
    pub pid: Option<i64>,
    /// The `ControlEndpoint` address.
    pub control_addr: Option<String>,
    /// The `ControlEndpoint` bearer token (local-only; the DB is per-user).
    pub control_token: Option<String>,
    /// `--unsafe-*` flags in effect, JSON text.
    pub unsafe_flags: Option<String>,
    /// Microseconds since the epoch.
    pub started_at: i64,
    /// Microseconds since the epoch; `None` while live.
    pub ended_at: Option<i64>,
    /// The upstream's exit code.
    pub exit_code: Option<i64>,
}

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

/// A `holds` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HoldRow {
    /// ULID.
    pub id: String,
    /// The held frame.
    pub frame_id: Option<i64>,
    /// The session.
    pub session_id: String,
    /// `pending`, `approved`, `denied` or `timed_out`.
    pub status: String,
    /// Who decided.
    pub decided_by: Option<String>,
    /// Microseconds since the epoch.
    pub decided_at: Option<i64>,
    /// Edited arguments, JSON text.
    pub edited_args: Option<String>,
}

/// A `bench_runs` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BenchRunRow {
    /// ULID.
    pub id: String,
    /// The suite file.
    pub suite: String,
    /// `chaos` or `llm`.
    pub kind: String,
    /// The git commit.
    pub git_sha: Option<String>,
    /// The RNG seed.
    pub seed: i64,
    /// Trials per case.
    pub n: i64,
    /// The k of pass@k.
    pub k: i64,
    /// JSON text.
    pub config: String,
    /// JSON text.
    pub summary: Option<String>,
    /// Microseconds since the epoch.
    pub started_at: i64,
    /// Microseconds since the epoch.
    pub ended_at: Option<i64>,
}

/// A `bench_trials` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BenchTrialRow {
    /// The run.
    pub run_id: String,
    /// The case.
    pub case_id: String,
    /// The attempt number.
    pub attempt: i64,
    /// Passed.
    pub passed: bool,
    /// JSON text.
    pub outcome: String,
    /// Latency.
    pub latency_us: Option<i64>,
    /// JSON text.
    pub faults: Option<String>,
    /// Why it failed.
    pub failure: Option<String>,
    /// JSON array of frame ids.
    pub frame_ids: Option<String>,
}
