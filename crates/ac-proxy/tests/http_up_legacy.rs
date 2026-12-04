//! `HttpUp`, legacy era: session ids, the GET stream, cancellation, DELETE.

mod support;

use std::time::Duration;

use serde_json::json;
use support::{Harness, call, text_of};

#[tokio::test]
async fn http_up_legacy_session_header_roundtrip() {
    let mut h = Harness::http(&["--era", "legacy"]);
    let init = h.initialize_legacy().await;
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25", "{init}");
    h.log_line("SESSION=fx-session-1").await;
    // The fixture answers 400/404 without the session id; these succeed only with it.
    let list = h.request(json!(1), "tools/list", json!({})).await;
    assert!(list["result"]["tools"].is_array(), "{list}");
    let add = h
        .request(
            json!(2),
            "tools/call",
            call("add", json!({"a": 2, "b": 40})),
        )
        .await;
    assert_eq!(text_of(&add), "42");
}

#[tokio::test]
async fn http_up_legacy_get_stream_delivers_server_requests() {
    let mut h = Harness::http(&["--era", "legacy", "--behaviour", "server-ping"]);
    h.initialize_legacy().await;
    h.log_line("GET_STREAM_OPEN").await;
    let ping = h.recv().await;
    assert_eq!(ping["method"], "ping", "{ping}");
    assert_eq!(ping["id"], "srv-ping-1");
    h.send_value(json!({"jsonrpc":"2.0","id":"srv-ping-1","result":{}}))
        .await;
    h.log_line("PONG=\"srv-ping-1\"").await;
}

#[tokio::test]
async fn http_up_legacy_cancel_posts_notification() {
    let mut h = Harness::http(&["--era", "legacy"]);
    h.initialize_legacy().await;
    h.send_request(json!(4), "tools/call", call("slow", json!({"ms": 30_000})))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.notify("notifications/cancelled", json!({"requestId": 4}))
        .await;
    h.log_line("CANCELLED=4").await;
}

#[tokio::test]
async fn http_up_legacy_delete_on_shutdown() {
    let mut h = Harness::http(&["--era", "legacy"]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    h.handle.shutdown().await;
    h.log_line("SESSION_DELETED=fx-session-1").await;
}

#[tokio::test]
async fn http_up_legacy_expired_session_is_32014() {
    let mut h = Harness::http(&["--era", "legacy"]);
    h.initialize_legacy().await;
    // End the session behind the proxy's back.
    let url = h.http.as_ref().unwrap().url();
    let client = ac_proxy::http::build_client(ac_proxy::http::ClientOpts::default()).unwrap();
    client
        .delete(url)
        .header("Mcp-Session-Id", "fx-session-1")
        .send()
        .await
        .unwrap();
    let reply = h.request(json!(7), "tools/list", json!({})).await;
    assert_eq!(reply["error"]["code"], -32014, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("session expired")
    );
}
