//! `HttpUp`, modern era: JSON and SSE replies, MRTR, header mirroring, cancellation,
//! redirects.

mod support;

use std::time::Duration;

use serde_json::{Value, json};
use support::{Harness, call, text_of};

#[tokio::test]
async fn http_up_modern_json_reply() {
    let mut h = Harness::http(&["--era", "modern"]);
    let discover = h.discover_modern().await;
    assert_eq!(
        discover["result"]["supportedVersions"][0], "2026-07-28",
        "{discover}"
    );
    let list = h.request(json!(1), "tools/list", json!({})).await;
    assert!(
        list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "echo")
    );
    let echo = h
        .request(
            json!(2),
            "tools/call",
            call("echo", json!({"text": "over http"})),
        )
        .await;
    assert_eq!(text_of(&echo), "over http", "{echo}");
    assert_eq!(
        h.handle.snapshot().pid,
        None,
        "no child process for an HTTP upstream"
    );
}

#[tokio::test]
async fn http_up_modern_sse_reply_with_progress() {
    let mut h = Harness::http(&["--era", "modern", "--behaviour", "sse-replies"]);
    h.discover_modern().await;
    let mut params = call("echo", json!({"text": "streamed"}));
    let mut meta = h.modern_meta.clone().unwrap();
    meta["progressToken"] = json!("tok-1");
    params["_meta"] = meta;
    h.send_value(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":params}))
        .await;
    let progress = h.recv().await;
    assert_eq!(progress["method"], "notifications/progress", "{progress}");
    assert_eq!(progress["params"]["progressToken"], "tok-1");
    let reply = h.response(&json!(3)).await;
    assert_eq!(text_of(&reply), "streamed");
}

#[tokio::test]
async fn http_up_modern_mrtr_roundtrip() {
    let mut h = Harness::http(&["--era", "modern"]);
    h.discover_modern().await;
    let first = h
        .request(json!(4), "tools/call", call("ask", json!({})))
        .await;
    assert_eq!(first["result"]["resultType"], "input_required", "{first}");
    let state = first["result"]["requestState"].clone();
    let mut retry = call("ask", json!({}));
    retry["inputResponses"] = json!({"name": {"action": "accept", "content": {"name": "Ada"}}});
    retry["requestState"] = state;
    let done = h.request(json!(5), "tools/call", retry).await;
    assert_eq!(text_of(&done), "hello Ada", "{done}");
}

#[tokio::test]
async fn http_up_sends_mcp_headers() {
    // The fixture answers 400 + -32020 when a mirrored header disagrees with the body.
    let mut h = Harness::http(&["--era", "modern"]);
    h.discover_modern().await;
    h.request(json!(1), "tools/list", json!({})).await;
    for region in ["eu-west", "zürich", " padded "] {
        let found = h
            .request(
                json!(region),
                "tools/call",
                call("locate", json!({"region": region})),
            )
            .await;
        assert_eq!(text_of(&found), format!("found in {region}"), "{found}");
    }
    let read = h
        .request(
            json!(9),
            "resources/read",
            json!({"uri": "fixture://readme"}),
        )
        .await;
    assert_eq!(
        read["result"]["contents"][0]["text"], "fixture readme",
        "{read}"
    );
    let prompt = h
        .request(json!(10), "prompts/get", json!({"name": "greet"}))
        .await;
    assert!(prompt["result"]["messages"].is_array(), "{prompt}");
}

#[tokio::test]
async fn http_up_cancel_closes_stream() {
    let mut h = Harness::http(&["--era", "modern"]);
    h.discover_modern().await;
    h.send_request(json!(5), "tools/call", call("slow", json!({"ms": 30_000})))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    h.notify(
        "notifications/cancelled",
        json!({"requestId": 5, "reason": "user"}),
    )
    .await;
    h.log_line("CANCELLED=5").await;
    h.assert_silent(Duration::from_millis(300)).await;
    // The connection keeps working.
    let echo = h
        .request(
            json!(6),
            "tools/call",
            call("echo", json!({"text": "after"})),
        )
        .await;
    assert_eq!(text_of(&echo), "after");
}

#[tokio::test]
async fn http_up_redirect_surfaces_32014() {
    let mut h = Harness::http(&["--era", "modern", "--behaviour", "redirect=307"]);
    let reply = h.discover_modern().await;
    assert_eq!(reply["error"]["code"], -32014, "{reply}");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("307")
            && message.contains("/elsewhere")
            && message.contains("never follows redirects"),
        "{message}"
    );
    assert_eq!(
        reply["error"]["data"]["aircurtain"]["code"],
        Value::from("AC_UPSTREAM_UNAVAILABLE")
    );
    // Nothing reached the redirect target.
    let hits =
        tokio::time::timeout(Duration::from_millis(500), h.log_line("ELSEWHERE_HITS=")).await;
    assert!(hits.is_err(), "the redirect target was contacted: {hits:?}");
}
