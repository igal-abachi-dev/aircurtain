//! Cancellation mapping between stdio and HTTP bindings.

mod support;

use std::time::Duration;

use ac_proto::{Era, ProtocolVersion, RpcId};
use ac_proxy::bridge::{UpstreamCancel, stream_closed, upstream_cancel};
use serde_json::json;
use support::{Harness, call, text_of};

#[tokio::test]
async fn bridge_stdio_cancel_modern_aborts_stream() {
    let mut h = Harness::http(&["--era", "modern"]);
    h.discover_modern().await;
    h.send_request(json!(11), "tools/call", call("slow", json!({"ms": 30_000})))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.notify("notifications/cancelled", json!({"requestId": 11}))
        .await;
    // The fixture sees its stream close (CANCELLED) and never a cancel notification.
    h.log_line("CANCELLED=11").await;
    let echo = h
        .request(
            json!(12),
            "tools/call",
            call("echo", json!({"text": "next"})),
        )
        .await;
    assert_eq!(text_of(&echo), "next");
    let posted = tokio::time::timeout(
        Duration::from_millis(500),
        h.log_line("notification notifications/cancelled"),
    )
    .await;
    assert!(posted.is_err(), "a modern cancel must not be POSTed");
    assert_eq!(
        upstream_cancel(&Era::Modern(ProtocolVersion::V2026_07_28)),
        UpstreamCancel::AbortStream
    );
}

#[tokio::test]
async fn bridge_stdio_cancel_legacy_posts_notification() {
    let mut h = Harness::http(&["--era", "legacy"]);
    h.initialize_legacy().await;
    h.send_request(json!(13), "tools/call", call("slow", json!({"ms": 30_000})))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.notify("notifications/cancelled", json!({"requestId": 13}))
        .await;
    // The fixture logs the abort, then the notification it received.
    h.log_line("CANCELLED=13").await;
    h.log_line("notification notifications/cancelled").await;
    assert_eq!(
        upstream_cancel(&Era::Legacy(ProtocolVersion::V2025_11_25)),
        UpstreamCancel::PostNotification
    );
}

#[test]
fn bridge_http_stream_close_maps_per_era() {
    let id = RpcId::Num(7);
    let modern = stream_closed(&Era::Modern(ProtocolVersion::V2026_07_28), &id).unwrap();
    assert_eq!(modern["method"], "notifications/cancelled");
    assert_eq!(modern["params"]["requestId"], 7);
    assert!(
        stream_closed(&Era::Legacy(ProtocolVersion::V2025_11_25), &id).is_none(),
        "closing a legacy stream is not a cancellation"
    );
}
