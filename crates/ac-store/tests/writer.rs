//! `StoreWriter`: batching, non-blocking emit, findings, flush.

mod support;

use std::time::{Duration, Instant};

use ac_engine::{Action, Finding, Layer, Severity, TelemetrySink};
use ac_store::{SessionRow, StoreMsg, StoreWriter};
use support::{count, db, flush, response, trace, writer};

#[test]
fn writer_batches_and_commits() {
    let (_dir, path) = db();
    let handle = writer(&path);
    handle
        .control(StoreMsg::SessionUpsert(SessionRow {
            id: "s1".into(),
            name: Some("srv".into()),
            mode: "wrap".into(),
            policy_mode: "dev".into(),
            started_at: 1,
            ..SessionRow::default()
        }))
        .unwrap();
    for seq in 0..1_500 {
        handle.emit(trace(
            "s1",
            seq,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#,
        ));
    }
    flush(&handle);
    assert_eq!(count(&path, "SELECT COUNT(*) FROM frames"), 1_500);
    assert_eq!(count(&path, "SELECT COUNT(*) FROM frames_fts"), 1_500);
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM sessions WHERE name = 'srv'"),
        1
    );
    assert_eq!(handle.dropped(), 0);
    // Frames for an unknown session get a placeholder session instead of failing.
    handle.emit(trace("unknown-session", 1, "{}"));
    flush(&handle);
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM sessions WHERE id = 'unknown-session'"
        ),
        1
    );
    // A later upsert fills the placeholder without deleting its frames.
    handle
        .control(StoreMsg::SessionUpsert(SessionRow {
            id: "unknown-session".into(),
            mode: "wrap".into(),
            policy_mode: "dev".into(),
            started_at: 5,
            ..SessionRow::default()
        }))
        .unwrap();
    flush(&handle);
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM frames WHERE session_id = 'unknown-session'"
        ),
        1
    );
    handle.shutdown().unwrap();
}

#[test]
fn emit_never_blocks_when_channel_full() {
    let (_dir, path) = db();
    let (handle, release) = StoreWriter::spawn_stalled(&path).unwrap();
    let event = trace("s1", 1, "{}");
    let started = Instant::now();
    for _ in 0..10_000 {
        handle.emit(event.clone());
    }
    let took = started.elapsed();
    assert!(took < Duration::from_millis(50), "10k emits took {took:?}");
    assert!(handle.dropped() > 0, "the stalled queue must overflow");
    drop(release);
    flush(&handle);
    let stored = count(&path, "SELECT COUNT(*) FROM frames");
    assert_eq!(u64::try_from(stored).unwrap() + handle.dropped(), 10_000);
}

#[test]
fn findings_linked_to_frames() {
    let (_dir, path) = db();
    let handle = writer(&path);
    let mut request = trace("s1", 1, r#"{"id":1}"#);
    request.findings = vec![
        Finding::new(
            Layer::Policy,
            "no_sql",
            Severity::Medium,
            Action::Denied,
            "denied",
        ),
        Finding::new(
            Layer::Floor,
            "other",
            Severity::Info,
            Action::Annotated,
            "note",
        ),
    ];
    handle.emit(trace("s1", 0, "{}"));
    handle.emit(request);
    handle.emit(response("s1", 1, r#"{"id":1,"result":{}}"#));
    flush(&handle);
    let conn = ac_store::open_reader(&path).unwrap();
    let (frame_id, layer, severity): (i64, String, String) = conn
        .query_row(
            "SELECT frame_id, layer, severity FROM findings WHERE rule = 'no_sql'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let seq: i64 = conn
        .query_row("SELECT seq FROM frames WHERE id = ?1", [frame_id], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(seq, 1);
    assert_eq!((layer.as_str(), severity.as_str()), ("policy", "medium"));
    assert_eq!(count(&path, "SELECT COUNT(*) FROM findings"), 2);
    // The response is paired with its request, both ways.
    let (req_pair, resp_id): (i64, i64) = conn
        .query_row(
            "SELECT r.pair_id, p.id FROM frames r JOIN frames p ON p.pair_id = r.id WHERE r.id = ?1",
            [frame_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(req_pair, resp_id);
}

#[test]
fn flush_waits_for_commit() {
    let (_dir, path) = db();
    let handle = writer(&path);
    for round in 0..5 {
        for seq in 0..100 {
            handle.emit(trace("s1", round * 100 + seq, "{}"));
        }
        flush(&handle);
        // Visible to a separate read-only connection right after flush returns.
        assert_eq!(
            count(&path, "SELECT COUNT(*) FROM frames"),
            i64::try_from((round + 1) * 100).unwrap()
        );
    }
    handle.shutdown().unwrap();
    assert!(
        handle.control(StoreMsg::Shutdown).is_err(),
        "a stopped writer refuses work"
    );
}

#[test]
fn flush_reports_a_lost_write() {
    use ac_engine::telemetry::{BenchTrialRow, StoreControl as _, StoreRecord};
    let (_dir, path) = db();
    let handle = writer(&path);
    // A trial of a run that doesn't exist breaks a foreign key: its batch is dropped.
    let orphan = BenchTrialRow {
        run_id: "no-such-run".into(),
        case_id: "c".into(),
        attempt: 1,
        passed: true,
        outcome: "{}".into(),
        latency_us: None,
        faults: None,
        failure: None,
        frame_ids: None,
    };
    assert!(handle.record(StoreRecord::BenchTrial(Box::new(orphan.clone()))));
    let error = handle
        .flush(Duration::from_secs(10))
        .expect_err("the lost write is reported");
    assert!(
        matches!(error, ac_store::StoreError::WriteFailed(_)),
        "{error}"
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM bench_trials"), 0);

    // What `bench` persistence calls: the trait's flush says false.
    assert!(handle.record(StoreRecord::BenchTrial(Box::new(orphan))));
    assert!(!ac_engine::telemetry::StoreControl::flush(
        &handle,
        Duration::from_secs(10)
    ));

    // Reported once: the next flush, with nothing lost since, succeeds.
    handle.emit(trace("s1", 1, "{}"));
    flush(&handle);
    assert_eq!(count(&path, "SELECT COUNT(*) FROM frames"), 1);
}
