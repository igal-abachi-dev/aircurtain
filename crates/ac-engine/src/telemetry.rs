//! Trace events and sinks (plan §7.2, §4.1 rule 4).

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use ac_proto::{Direction, Kind};
use bytes::Bytes;
use serde::Serialize;

use crate::{ctx::Origin, finding::Finding};

/// What finally happened to a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FrameStatus {
    /// Forwarded unchanged.
    Allowed,
    /// Forwarded with a mutated body.
    Mutated,
    /// Answered with a deny (error or tool error) instead of being forwarded.
    Denied,
    /// Still parked (only reported by sinks that record holds separately).
    Held,
    /// Answered by a `Respond` verdict (a mock).
    Mocked,
    /// A frame aircurtain synthesized itself.
    Synthetic,
    /// Dropped without a reply.
    Dropped,
}

/// One record per frame, emitted exactly once when the pipeline finishes with it.
#[derive(Clone, Debug)]
pub struct TraceEvent {
    /// The session id.
    pub session: Arc<str>,
    /// Per-session sequence number.
    pub seq: u64,
    /// Wall-clock time in microseconds since the Unix epoch.
    pub ts_us: i64,
    /// Direction of the ingress frame.
    pub dir: Direction,
    /// Kind of the ingress frame.
    pub kind: Kind,
    /// The method (for responses: of the correlated request).
    pub method: Option<String>,
    /// The JSON-RPC id, as JSON text.
    pub rpc_id: Option<String>,
    /// The target name (tool, prompt or resource), when known.
    pub name: Option<String>,
    /// The exact ingress bytes.
    pub raw: Bytes,
    /// The bytes actually sent, when they differ from `raw` (mutation or reply).
    pub final_: Option<Bytes>,
    /// What happened.
    pub status: FrameStatus,
    /// Where the frame came from.
    pub origin: Origin,
    /// Every finding.
    pub findings: Vec<Finding>,
    /// For responses: microseconds since the request was forwarded.
    pub latency_us: Option<i64>,
    /// A hint for pairing requests and responses in the UI.
    pub pair_hint: Option<String>,
}

/// Receives trace events. Implementations **must never block** the caller: the pipeline
/// emits on the frame path, so a slow sink would add latency to every frame. Use
/// `try_send` into a bounded channel and count drops instead.
pub trait TelemetrySink: Send + Sync {
    /// Records one event.
    fn emit(&self, ev: TraceEvent);
}

/// Discards everything.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullSink;

impl TelemetrySink for NullSink {
    fn emit(&self, _ev: TraceEvent) {}
}

/// Collects events in memory, for tests.
#[derive(Debug, Default)]
pub struct VecSink(Mutex<Vec<TraceEvent>>);

impl VecSink {
    /// An empty sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy of the events so far.
    pub fn events(&self) -> Vec<TraceEvent> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The number of events so far.
    pub fn len(&self) -> usize {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// True when nothing was emitted.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl TelemetrySink for VecSink {
    fn emit(&self, ev: TraceEvent) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(ev);
    }
}

/// Forwards every event to each inner sink, in order.
#[derive(Clone, Default)]
pub struct TeeSink(pub Vec<Arc<dyn TelemetrySink>>);

impl TelemetrySink for TeeSink {
    fn emit(&self, ev: TraceEvent) {
        let Some((last, rest)) = self.0.split_last() else {
            return;
        };
        for sink in rest {
            sink.emit(ev.clone());
        }
        last.emit(ev);
    }
}

/// A `sessions` row (plan §13). Defined here so the proxy (which records sessions) and
/// the store (which persists them) share it without depending on each other.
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

/// A `bench_runs` row (plan §13). Defined here, like [`HoldRow`], so `ac-bench`
/// can persist runs through [`StoreControl`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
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

/// A `holds` row (plan §8.5, §13). Defined here, like [`SessionRow`], so the approval
/// broker (which records holds) and the store (which persists them) share it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct HoldRow {
    /// ULID.
    pub id: String,
    /// The held frame.
    pub frame_id: Option<i64>,
    /// The session.
    pub session_id: String,
    /// `pending`, `approved`, `edited`, `denied`, `timed_out` or `cancelled`.
    pub status: String,
    /// Who decided.
    pub decided_by: Option<String>,
    /// Microseconds since the epoch.
    pub decided_at: Option<i64>,
    /// Edited arguments, JSON text.
    pub edited_args: Option<String>,
    /// Microseconds since the epoch.
    pub created_at: Option<i64>,
    /// When the hold times out, microseconds since the epoch.
    pub expires_at: Option<i64>,
    /// What is held, JSON text: `{server, tool, args, rule, on_timeout}`.
    pub detail: Option<String>,
}

/// A row that must not be lost to the lossy telemetry channel.
#[derive(Clone, Debug, PartialEq)]
pub enum StoreRecord {
    /// Insert or update a session (the whole row).
    Session(Box<SessionRow>),
    /// Mark a session ended.
    SessionEnd {
        /// The session.
        id: String,
        /// Microseconds since the epoch.
        ended_at: i64,
        /// The upstream's exit code.
        exit_code: Option<i64>,
    },
    /// A catalog item definition as observed (plan §9.2: full snapshots live in the
    /// store for the UI diff and `aircurtain lock`).
    CatalogSnapshot {
        /// The server name.
        server: String,
        /// `tool`, `prompt`, `resource` or `resource_template`.
        kind: String,
        /// The item name or URI.
        item: String,
        /// Hex SHA-256 of the canonical form.
        sha256: String,
        /// The canonical (RFC 8785) JSON.
        canonical: String,
        /// Microseconds since the epoch.
        ts_us: i64,
    },
    /// One upstream stderr line.
    ServerLog {
        /// The session.
        session_id: String,
        /// Microseconds since the epoch.
        ts_us: i64,
        /// The sanitized line.
        line: String,
    },
    /// Insert or update a hold (the whole row; unset detail columns keep their value).
    Hold(Box<HoldRow>),
    /// Insert a bench run (`bench chaos`, `bench llm`).
    BenchRun(Box<BenchRunRow>),
    /// Insert a bench trial.
    BenchTrial(Box<BenchTrialRow>),
    /// A finding that belongs to no frame (a policy reload, a startup warning).
    Finding {
        /// The session.
        session_id: String,
        /// The finding.
        finding: Box<crate::finding::Finding>,
    },
}

/// Direct, reliable writes to the store (session rows, holds, server logs), as opposed
/// to [`TelemetrySink`]'s lossy per-frame events. `record` may wait briefly for queue
/// space, so async callers use `spawn_blocking` for it.
pub trait StoreControl: Send + Sync {
    /// Queues an important row, waiting up to about a second for space. False when it
    /// couldn't be queued.
    fn record(&self, rec: StoreRecord) -> bool;
    /// Queues a row only if there is space right now.
    fn try_record(&self, rec: StoreRecord) -> bool;
    /// Waits until everything queued so far is committed. False on timeout.
    fn flush(&self, timeout: Duration) -> bool;
}

/// Stores nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullStore;

impl StoreControl for NullStore {
    fn record(&self, _rec: StoreRecord) -> bool {
        true
    }
    fn try_record(&self, _rec: StoreRecord) -> bool {
        true
    }
    fn flush(&self, _timeout: Duration) -> bool {
        true
    }
}

/// Collects records in memory, for tests.
#[derive(Debug, Default)]
pub struct VecStore(Mutex<Vec<StoreRecord>>);

impl VecStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy of the records so far.
    pub fn records(&self) -> Vec<StoreRecord> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl StoreControl for VecStore {
    fn record(&self, rec: StoreRecord) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(rec);
        true
    }
    fn try_record(&self, rec: StoreRecord) -> bool {
        self.record(rec)
    }
    fn flush(&self, _timeout: Duration) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64) -> TraceEvent {
        TraceEvent {
            session: Arc::from("s"),
            seq,
            ts_us: 0,
            dir: Direction::HostToServer,
            kind: Kind::Notification,
            method: None,
            rpc_id: None,
            name: None,
            raw: Bytes::new(),
            final_: None,
            status: FrameStatus::Allowed,
            origin: Origin::Live,
            findings: Vec::new(),
            latency_us: None,
            pair_hint: None,
        }
    }

    #[test]
    fn tee_sink_forwards_to_all() {
        let a = Arc::new(VecSink::new());
        let b = Arc::new(VecSink::new());
        let tee = TeeSink(vec![a.clone(), Arc::new(NullSink), b.clone()]);
        tee.emit(event(1));
        tee.emit(event(2));
        assert_eq!(a.events().iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(b.len(), 2);
        TeeSink::default().emit(event(3));
    }
}
