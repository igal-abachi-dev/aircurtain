//! Shared helpers for store tests.
#![allow(dead_code)]

use std::{path::PathBuf, sync::Arc, time::Duration};

use ac_engine::{FrameStatus, Origin, TraceEvent};
use ac_proto::{Direction, Kind};
use ac_store::{StoreWriter, StoreWriterHandle};
use bytes::Bytes;

pub fn db() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("traces.db");
    (dir, path)
}

pub fn writer(path: &std::path::Path) -> StoreWriterHandle {
    StoreWriter::spawn(path).unwrap()
}

pub fn flush(handle: &StoreWriterHandle) {
    handle.flush(Duration::from_secs(10)).unwrap();
}

/// A request trace with `raw` as its body.
pub fn trace(session: &str, seq: u64, raw: &str) -> TraceEvent {
    TraceEvent {
        session: Arc::from(session),
        seq,
        ts_us: 1_000 + i64::try_from(seq).unwrap(),
        dir: Direction::HostToServer,
        kind: Kind::Request,
        method: Some("tools/call".into()),
        rpc_id: Some(seq.to_string()),
        name: Some("query".into()),
        raw: Bytes::copy_from_slice(raw.as_bytes()),
        final_: None,
        status: FrameStatus::Allowed,
        origin: Origin::Live,
        findings: Vec::new(),
        latency_us: None,
        pair_hint: Some(seq.to_string()),
    }
}

/// The response to [`trace`] with the same seq/id.
pub fn response(session: &str, seq: u64, raw: &str) -> TraceEvent {
    TraceEvent {
        dir: Direction::ServerToHost,
        kind: Kind::Response,
        method: Some("tools/call".into()),
        latency_us: Some(42),
        seq: seq + 1_000_000,
        ..trace(session, seq, raw)
    }
}

pub fn count(path: &std::path::Path, sql: &str) -> i64 {
    let conn = ac_store::open_reader(path).unwrap();
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}
