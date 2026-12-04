//! `HttpDown`: a client dropping its reply early cancels upstream only in the modern era.

mod support;

use std::time::Duration;

use serde_json::json;
use support::down::{Upstream, initialize, modern, open, send, start};

#[tokio::test]
async fn modern_client_disconnect_cancels_upstream() {
    let mut down = start(Upstream::Stdio(&["--era", "modern"])).await;
    // Warm the catalog first. On a cold catalog the call target guard parks the call
    // while it refreshes, and a cancel for a parked call is handled locally (the
    // upstream never saw the request), so under load the cancel would never reach it.
    let warm = send(
        &down,
        "POST",
        &[],
        Some(&modern(
            json!(4),
            "tools/call",
            json!({"name":"echo","arguments":{"text":"warm"}}),
        )),
    )
    .await;
    assert_eq!(warm.message()["result"]["content"][0]["text"], "warm");
    let body = modern(
        json!(5),
        "tools/call",
        json!({"name":"slow","arguments":{"ms":30000}}),
    );
    let (stream, head) = open(&down, "POST", &[], Some(&body)).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(stream);
    // The stdio child receives notifications/cancelled for the request.
    down.log_line("notification notifications/cancelled").await;
    // The proxy keeps serving.
    let echo = send(
        &down,
        "POST",
        &[],
        Some(&modern(
            json!(6),
            "tools/call",
            json!({"name":"echo","arguments":{"text":"ok"}}),
        )),
    )
    .await;
    assert_eq!(echo.message()["result"]["content"][0]["text"], "ok");
}

#[tokio::test]
async fn legacy_client_disconnect_does_not_cancel() {
    let mut down = start(Upstream::Stdio(&["--era", "legacy"])).await;
    let session = initialize(&down).await;
    let body = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"slow","arguments":{"ms":800}}});
    let (stream, head) = open(&down, "POST", &[("Mcp-Session-Id", &session)], Some(&body)).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(stream);
    down.no_log_line(
        "notification notifications/cancelled",
        Duration::from_millis(1500),
    )
    .await;
    // The late reply found no route and was dropped; the session still works.
    let echo = send(&down, "POST", &[("Mcp-Session-Id", &session)], Some(&json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"echo","arguments":{"text":"ok"}}}))).await;
    assert_eq!(echo.message()["result"]["content"][0]["text"], "ok");
}
