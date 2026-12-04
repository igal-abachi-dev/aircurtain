//! `subscriptions/listen` over HTTP (modern): the stream is relayed until cancelled.

mod support;

use ac_engine::catalog::ItemKind;
use serde_json::json;
use support::{Harness, call};

#[tokio::test]
async fn listen_stream_forwards_notifications() {
    let mut h = Harness::http(&["--era", "modern", "--behaviour", "notify-after=1"]);
    h.discover_modern().await;
    h.request(json!(1), "tools/list", json!({})).await;
    assert!(h.catalog.read().is_fresh(ItemKind::Tool));
    h.send_request(
        json!("L1"),
        "subscriptions/listen",
        json!({"notifications": {"toolsListChanged": true}}),
    )
    .await;
    let ack = h.recv().await;
    assert_eq!(
        ack["method"], "notifications/subscriptions/acknowledged",
        "{ack}"
    );
    assert_eq!(
        ack["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        "L1"
    );
    h.request(json!(2), "tools/call", call("echo", json!({"text": "x"})))
        .await;
    // It may already be buffered (it can overtake the tools/call reply).
    let is_changed = |f: &serde_json::Value| f["method"] == "notifications/tools/list_changed";
    let changed = match h.buffered.iter().position(is_changed) {
        Some(at) => h.buffered.remove(at),
        None => loop {
            let frame = h.recv().await;
            if is_changed(&frame) {
                break frame;
            }
        },
    };
    assert_eq!(
        changed["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        "L1"
    );
    assert!(
        !h.catalog.read().is_fresh(ItemKind::Tool),
        "list_changed marks the catalog stale"
    );
}

#[tokio::test]
async fn listen_cancel_closes_stream() {
    let mut h = Harness::http(&["--era", "modern"]);
    h.discover_modern().await;
    h.send_request(
        json!("L2"),
        "subscriptions/listen",
        json!({"notifications": {"toolsListChanged": true}}),
    )
    .await;
    let ack = h.recv().await;
    assert_eq!(
        ack["method"], "notifications/subscriptions/acknowledged",
        "{ack}"
    );
    h.notify("notifications/cancelled", json!({"requestId": "L2"}))
        .await;
    h.log_line("LISTEN_CLOSED=\"L2\"").await;
}
