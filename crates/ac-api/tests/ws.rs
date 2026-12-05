//! The live feed: DB tail, resume, cross-process merge, lag recovery.

mod support;

use std::time::Duration;

use ac_api::{WsHub, dto::WsEvent};
use ac_engine::telemetry::TelemetrySink;
use ac_store::StoreWriter;
use support::data::{db, hub, trace};

#[tokio::test]
async fn ws_streams_live_frames() {
    let db = db();
    db.session("a", None);
    db.frame("a", 1, r#"{"old":true}"#);
    db.flush();
    let hub = hub(&db, true).await;
    let mut ws = hub.ws().await;
    // No `since`: start at "now"; the stored frame is not replayed.
    assert!(ws.subscribe(None, None).await.is_empty());
    db.frame("a", 2, r#"{"jsonrpc":"2.0","id":2,"method":"tools/call"}"#);
    db.flush();
    let frame = ws.next_frame().await;
    assert_eq!(frame.session_id, "a");
    assert_eq!(frame.seq, 2);
    assert_eq!(frame.method.as_deref(), Some("tools/call"));
    // Each frame is delivered once.
    ws.quiet(Duration::from_millis(400)).await;
}

#[tokio::test]
async fn ws_resume_since_sends_backlog() {
    let db = db();
    db.session("a", None);
    for seq in 1..=3 {
        db.frame("a", seq, r#"{"n":1}"#);
    }
    db.flush();
    let ids = db.ids();
    let hub = hub(&db, true).await;
    let mut ws = hub.ws().await;
    let backlog = ws.subscribe(None, Some(ids[0])).await;
    let seqs: Vec<i64> = backlog
        .iter()
        .map(|e| match e {
            WsEvent::Frame { frame } => frame.seq,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(seqs, [2, 3], "frames above `since`, ascending");
    db.frame("a", 4, r#"{"n":1}"#);
    db.flush();
    assert_eq!(ws.next_frame().await.seq, 4);
    ws.quiet(Duration::from_millis(400)).await;
}

#[tokio::test]
async fn ws_merges_foreign_process_frames() {
    let db = db();
    db.session("mine", None);
    db.flush();
    let hub = hub(&db, true).await;
    let mut all = hub.ws().await;
    all.subscribe(None, None).await;
    let mut only_theirs = hub.ws().await;
    only_theirs.subscribe(Some("theirs"), None).await;

    // A second writer stands in for another `wrap` process on the same database.
    let foreign = StoreWriter::spawn(&db.path).unwrap();
    foreign.emit(trace("theirs", 1, r#"{"from":"elsewhere"}"#));
    foreign.flush(Duration::from_secs(10)).unwrap();
    db.frame("mine", 1, r#"{"from":"here"}"#);
    db.flush();

    let mut sessions = vec![
        all.next_frame().await.session_id,
        all.next_frame().await.session_id,
    ];
    sessions.sort();
    assert_eq!(sessions, ["mine", "theirs"]);
    assert_eq!(only_theirs.next_frame().await.session_id, "theirs");
    only_theirs.quiet(Duration::from_millis(400)).await;
    foreign.shutdown().unwrap();
}

#[tokio::test]
async fn ws_lagged_client_resyncs() {
    let db = db();
    db.session("a", None);
    db.flush();
    // A tiny channel and no tail: frames can only arrive through the resync's DB read.
    let store = db.store.clone();
    let hub = support::start_state(|port| {
        let mut state = ac_api::AppState::new(port).with_store(store);
        state.hub = WsHub::new(4);
        state
    })
    .await;
    let mut ws = hub.ws().await;
    ws.subscribe(None, None).await;
    db.frame("a", 1, r#"{"missed":1}"#);
    db.frame("a", 2, r#"{"missed":2}"#);
    db.flush();
    // The test runtime is single-threaded: the socket task can't drain while this loop
    // runs, so the receiver falls behind.
    for n in 0..64 {
        hub.state.hub.publish(WsEvent::CatalogChanged {
            server: format!("s{n}"),
            kind: "tools".into(),
        });
    }
    let dropped = loop {
        if let WsEvent::Dropped { n } = ws.next().await {
            break n;
        }
    };
    assert!(dropped >= 60, "dropped {dropped}");
    // Then the DB re-read from the last frame the client had.
    assert_eq!(ws.next_frame().await.seq, 1);
    assert_eq!(ws.next_frame().await.seq, 2);
}

#[tokio::test]
async fn ws_streams_findings_and_lock_alerts() {
    use ac_engine::{Action, Finding, Layer, Severity};
    let db = db();
    db.session("a", None);
    db.flush();
    let hub = hub(&db, true).await;
    let mut ws = hub.ws().await;
    ws.subscribe(None, None).await;
    let mut event = trace("a", 1, r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[]}}"#);
    event.findings = vec![
        Finding::new(
            Layer::Floor,
            "lock_mismatch".to_owned(),
            Severity::Critical,
            Action::Stripped,
            "send_email changed since it was pinned; hidden",
        ),
        Finding::new(
            Layer::Floor,
            "unicode_invisible_stripped".to_owned(),
            Severity::Medium,
            Action::Mutated,
            "stripped",
        ),
    ];
    db.writer.emit(event);
    db.flush();
    let mut got = Vec::new();
    while got.len() < 4 {
        got.push(ws.next().await);
    }
    assert!(matches!(got[0], WsEvent::Frame { .. }), "{got:?}");
    let WsEvent::LockAlert {
        session_id,
        message,
    } = &got[1]
    else {
        panic!("{got:?}")
    };
    assert_eq!(session_id, "a");
    assert!(message.contains("send_email"));
    assert!(
        matches!(&got[2], WsEvent::Finding { finding } if finding.rule == "lock_mismatch"),
        "{got:?}"
    );
    assert!(
        matches!(&got[3], WsEvent::Finding { finding } if finding.rule == "unicode_invisible_stripped"),
        "{got:?}"
    );
    ws.quiet(Duration::from_millis(400)).await;
}
