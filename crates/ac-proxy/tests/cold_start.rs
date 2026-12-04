//! Cold-start catalog refreshes through the session (plan §8.9, §10 #35).

mod support;

use std::time::Duration;

use serde_json::json;
use support::{Harness, call, text_of};

async fn list_counts(h: &mut Harness) -> Vec<String> {
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut lines = Vec::new();
    while let Ok(log) = h.logs.try_recv() {
        if log.line.starts_with("LIST_COUNT=") {
            lines.push(log.line);
        }
    }
    lines
}

#[tokio::test]
async fn cold_start_call_before_list_legacy() {
    let mut h = Harness::start(&["--behaviour", "count-lists"]);
    h.initialize_legacy().await;
    let echo = h
        .request(json!(1), "tools/call", call("echo", json!({"text":"cold"})))
        .await;
    assert_eq!(text_of(&echo), "cold", "{echo}");
    h.assert_silent(Duration::from_millis(200)).await;
    assert_eq!(
        list_counts(&mut h).await,
        ["LIST_COUNT=1"],
        "one synthetic tools/list"
    );
}

#[tokio::test]
async fn cold_start_call_before_list_modern() {
    let mut h = Harness::start(&["--era", "modern", "--behaviour", "count-lists"]);
    h.discover_modern().await;
    // The fixture rejects requests without the modern _meta, so this only works if the
    // synthetic list copied it from the triggering call.
    let echo = h
        .request(json!(1), "tools/call", call("echo", json!({"text":"cold"})))
        .await;
    assert_eq!(text_of(&echo), "cold", "{echo}");
    h.assert_silent(Duration::from_millis(200)).await;
    assert_eq!(list_counts(&mut h).await, ["LIST_COUNT=1"]);
}

#[tokio::test]
async fn cold_start_burst_single_refresh() {
    let mut h = Harness::start(&["--behaviour", "count-lists"]);
    h.initialize_legacy().await;
    for n in 0..10 {
        h.send_request(
            json!(n),
            "tools/call",
            call("echo", json!({"text": format!("m{n}")})),
        )
        .await;
    }
    for n in 0..10 {
        let echo = h.response(&json!(n)).await;
        assert_eq!(text_of(&echo), format!("m{n}"), "{echo}");
    }
    assert_eq!(
        list_counts(&mut h).await,
        ["LIST_COUNT=1"],
        "ten cold calls share one refresh"
    );
}

#[tokio::test]
async fn cold_start_refresh_failure_returns_32014() {
    let mut h = Harness::start(&["--behaviour", "count-lists"]);
    // initialize, but no notifications/initialized: a legacy refresh is impossible.
    h.request(json!(0), "initialize", json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}})).await;
    let denied = h
        .request(json!(1), "tools/call", call("echo", json!({"text":"x"})))
        .await;
    assert_eq!(denied["error"]["code"], -32014, "{denied}");
    assert!(
        list_counts(&mut h).await.is_empty(),
        "nothing was sent upstream"
    );
}

#[test]
fn synthetic_meta_filters_ask_capabilities() {
    use ac_proxy::refresh::synthetic_meta;
    let trigger = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": {"name": "h"},
        "io.modelcontextprotocol/clientCapabilities": {"sampling": {}, "elicitation": {}, "roots": {}, "x": {}},
        "progressToken": "never-copied",
    });
    let meta = synthetic_meta(Some(&trigger), None).unwrap();
    assert_eq!(
        meta["io.modelcontextprotocol/clientCapabilities"],
        json!({"x": {}})
    );
    assert_eq!(
        meta["io.modelcontextprotocol/clientInfo"],
        json!({"name": "h"})
    );
    assert!(meta.get("progressToken").is_none());
    // Without a modern trigger, the latest seen _meta is used.
    assert!(synthetic_meta(Some(&json!({})), None).is_none());
    assert_eq!(
        synthetic_meta(Some(&json!({})), Some(&trigger)).unwrap()["io.modelcontextprotocol/protocolVersion"],
        "2026-07-28"
    );
}
