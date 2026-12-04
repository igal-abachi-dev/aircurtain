//! Live and sandbox replay.

mod support;

use std::time::Duration;

use ac_engine::Origin;
use ac_proxy::replay::{Recorded, ReplayError, replay_live, replay_sandbox};
use serde_json::json;
use support::{Harness, call, text_of};

#[tokio::test]
async fn replay_live_result_returned_to_caller_only() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let done = replay_live(
        &h.handle.control(),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params": call("echo", json!({"text":"replayed"}))}),
        Some(42),
    )
    .await
    .unwrap();
    assert_eq!(text_of(done.response.value()), "replayed");
    assert_ne!(
        done.id,
        Some(ac_proto::RpcId::Num(1)),
        "the host's id is replaced"
    );
    h.assert_silent(Duration::from_millis(300)).await;
    let events = h.sink.events();
    let request = events
        .iter()
        .find(|e| e.origin == Origin::Replay && e.kind == ac_proto::Kind::Request)
        .unwrap();
    let finding = request
        .findings
        .iter()
        .find(|f| f.rule.as_str() == "replay")
        .unwrap();
    assert_eq!(finding.detail.as_ref().unwrap()["original_frame_id"], 42);
    assert!(
        events
            .iter()
            .any(|e| e.origin == Origin::Replay && e.kind == ac_proto::Kind::Response)
    );
}

#[tokio::test]
async fn replay_blocks_lifecycle_methods() {
    let h = Harness::start(&[]);
    for method in ["initialize", "notifications/initialized", "server/discover"] {
        let result = replay_live(
            &h.handle.control(),
            json!({"method": method, "params": {}}),
            None,
        )
        .await;
        assert!(
            matches!(result, Err(ReplayError::UseSandbox(_))),
            "{method}: {result:?}"
        );
    }
    assert!(matches!(
        replay_live(&h.handle.control(), json!({"params": {}}), None).await,
        Err(ReplayError::BadRequest(_))
    ));
}

#[tokio::test]
async fn replay_sandbox_uses_fresh_process() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let snapshot = h.handle.snapshot();
    let recorded = Recorded {
        era: snapshot.era,
        client_caps: snapshot.client_caps,
        client_info: snapshot.client_info,
    };
    let done = replay_sandbox(
        &h.sandbox(),
        &recorded,
        json!({"method":"tools/call","params": call("echo", json!({"text":"sandboxed"}))}),
    )
    .await
    .unwrap();
    assert_eq!(text_of(done.response.value()), "sandboxed");
    assert_ne!(done.pid, snapshot.pid, "a different process");
    assert!(done.pid.is_some());
    h.assert_silent(Duration::from_millis(200)).await;
}

#[tokio::test]
async fn replay_sandbox_legacy_initializes_first() {
    // The legacy fixture answers "not initialized" to anything before initialize, so a
    // successful call proves the sandbox handshake ran with the recorded era.
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let snapshot = h.handle.snapshot();
    let recorded = Recorded {
        era: snapshot.era.clone(),
        client_caps: snapshot.client_caps,
        client_info: snapshot.client_info,
    };
    assert!(matches!(recorded.era, ac_proto::Era::Legacy(_)));
    let done = replay_sandbox(
        &h.sandbox(),
        &recorded,
        json!({"method":"tools/call","params": call("add", json!({"a": 2, "b": 3}))}),
    )
    .await
    .unwrap();
    assert_eq!(
        text_of(done.response.value()),
        "5",
        "{:?}",
        done.response.value()
    );
}

#[tokio::test]
async fn replay_sandbox_modern_injects_meta() {
    let mut h = Harness::start(&["--era", "modern"]);
    h.discover_modern().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let snapshot = h.handle.snapshot();
    let recorded = Recorded {
        era: snapshot.era,
        client_caps: snapshot.client_caps,
        client_info: snapshot.client_info,
    };
    // No _meta in the request: the fixture would answer -32022 without the injection.
    let done = replay_sandbox(
        &h.sandbox(),
        &recorded,
        json!({"method":"tools/call","params": call("echo", json!({"text":"modern"}))}),
    )
    .await
    .unwrap();
    assert_eq!(
        text_of(done.response.value()),
        "modern",
        "{:?}",
        done.response.value()
    );
}
