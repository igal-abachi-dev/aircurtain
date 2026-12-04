//! `DbTail` and retention.

mod support;

use std::{sync::Arc, time::Duration};

use ac_engine::TelemetrySink;
use ac_store::{DbTail, RetentionPolicy, SessionRow, Store, StoreMsg, retention};
use support::{count, db, flush, trace, writer};

fn session(id: &str, started_at: i64, ended_at: Option<i64>) -> StoreMsg {
    StoreMsg::SessionUpsert(SessionRow {
        id: id.into(),
        mode: "wrap".into(),
        policy_mode: "dev".into(),
        started_at,
        ended_at,
        ..SessionRow::default()
    })
}

#[test]
fn db_tail_returns_new_rows_only() {
    let (_dir, path) = db();
    let handle = writer(&path);
    for seq in 0..5 {
        handle.emit(trace("s1", seq, "{}"));
    }
    flush(&handle);
    let store = Arc::new(Store::open(&path).unwrap());
    let tail = DbTail::new(store.clone());
    let first = tail.poll(0, 100).unwrap();
    assert_eq!(first.len(), 5);
    assert!(first.windows(2).all(|w| w[0].id < w[1].id), "ascending");
    let cursor = first.last().unwrap().id;
    assert!(tail.poll(cursor, 100).unwrap().is_empty());
    for seq in 5..8 {
        handle.emit(trace("s1", seq, "{}"));
    }
    flush(&handle);
    let next = tail.poll(cursor, 2).unwrap();
    assert_eq!(next.iter().map(|r| r.seq).collect::<Vec<_>>(), [5, 6]);
    assert_eq!(store.max_frame_id().unwrap(), cursor + 3);
}

#[test]
fn retention_deletes_old_sessions_cascades() {
    let (_dir, path) = db();
    let handle = writer(&path);
    let day = 86_400_000_000_i64;
    let now = 100 * day;
    handle
        .control(session("old", now - 10 * day, Some(now - 9 * day)))
        .unwrap();
    handle
        .control(session("recent", now - day, Some(now - day)))
        .unwrap();
    handle
        .control(session("live-old", now - 30 * day, None))
        .unwrap();
    for (id, seq) in [("old", 1), ("old", 2), ("recent", 3), ("live-old", 4)] {
        let mut event = trace(id, seq, r#"{"text":"needle"}"#);
        event.findings = vec![ac_engine::Finding::new(
            ac_engine::Layer::Floor,
            "r",
            ac_engine::Severity::Info,
            ac_engine::Action::Annotated,
            "m",
        )];
        handle.emit(event);
    }
    handle
        .control(StoreMsg::ServerLog {
            session_id: "old".into(),
            ts_us: 1,
            line: "log".into(),
        })
        .unwrap();
    flush(&handle);
    handle.shutdown().unwrap();

    let conn = ac_store::open_writer(&path).unwrap();
    let report = retention::enforce(
        &conn,
        RetentionPolicy {
            max_bytes: u64::MAX,
            max_age: Duration::from_secs(7 * 86_400),
        },
        now,
    )
    .unwrap();
    assert_eq!(report.aged_out, 1);
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM sessions WHERE id = 'old'"),
        0
    );
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM frames WHERE session_id = 'old'"
        ),
        0
    );
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM findings WHERE session_id = 'old'"
        ),
        0
    );
    assert_eq!(count(&path, "SELECT COUNT(*) FROM server_logs"), 0);
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM frames"),
        2,
        "recent and live sessions stay"
    );
    assert_eq!(
        count(
            &path,
            "SELECT COUNT(*) FROM frames_fts WHERE frames_fts MATCH '\"needle\"'"
        ),
        2,
        "FTS rows of deleted frames are gone"
    );
}

#[test]
fn retention_respects_size_cap() {
    let (_dir, path) = db();
    let handle = writer(&path);
    let big = format!(r#"{{"text":"{}"}}"#, "y".repeat(50_000));
    for (i, id) in ["a", "b", "c", "d"].iter().enumerate() {
        let start = i64::try_from(i).unwrap() * 10;
        handle.control(session(id, start, Some(start + 1))).unwrap();
        for seq in 0..10 {
            handle.emit(trace(id, seq, &big));
        }
    }
    flush(&handle);
    handle.shutdown().unwrap();
    let conn = ac_store::open_writer(&path).unwrap();
    let before = retention::used_bytes(&conn).unwrap();
    let cap = before / 2;
    let report = retention::enforce(
        &conn,
        RetentionPolicy {
            max_bytes: cap,
            max_age: Duration::from_secs(365 * 86_400),
        },
        100,
    )
    .unwrap();
    assert!(report.evicted >= 2, "{report:?}");
    assert!(retention::used_bytes(&conn).unwrap() <= cap);
    // Oldest sessions go first.
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM sessions WHERE id = 'a'"),
        0
    );
    assert_eq!(
        count(&path, "SELECT COUNT(*) FROM sessions WHERE id = 'd'"),
        1
    );
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .unwrap();
    let page_size: i64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get(0))
        .unwrap();
    assert!(
        u64::try_from(pages * page_size).unwrap() < before,
        "incremental vacuum shrank the file"
    );
}
