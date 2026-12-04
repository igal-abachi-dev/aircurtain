//! `wrap --url`: a stdio host bridged to a Streamable HTTP server, both eras.

mod support;

use ac_testkit::host::MODERN_VERSION;
use serde_json::{Value, json};
use support::{HttpFixture, Sandbox, bridge_host, eventually};

fn text(reply: &Value) -> String {
    reply["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn modern_meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": MODERN_VERSION,
        "io.modelcontextprotocol/clientInfo": {"name": "scripted-host", "version": "0"},
        "io.modelcontextprotocol/clientCapabilities": {},
    })
}

#[tokio::test]
async fn e2e_bridge_legacy() {
    let fixture = HttpFixture::start(&["--era", "legacy"]);
    let sandbox = Sandbox::new();
    let mut host = bridge_host(&sandbox, &fixture.url());
    let init = host.initialize_legacy().await.unwrap();
    assert!(init["serverInfo"].is_object(), "{init}");
    let tools = host.request("tools/list", json!({})).await.unwrap();
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "echo")
    );
    let echo = host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "over http"}}),
        )
        .await
        .unwrap();
    assert_eq!(text(&echo), "over http");

    // Cancel: legacy POSTs the notification upstream.
    host.send(&json!({"jsonrpc": "2.0", "id": "slow-1", "method": "tools/call", "params": {"name": "slow", "arguments": {"ms": 30000}}}))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    host.notify("notifications/cancelled", json!({"requestId": "slow-1"}))
        .await
        .unwrap();
    assert!(eventually(10, || fixture.saw("notification notifications/cancelled")).await);

    host.close_stdin();
    assert_eq!(host.wait().await.unwrap().code(), Some(0));
}

#[tokio::test]
async fn e2e_bridge_modern() {
    let fixture = HttpFixture::start(&["--era", "modern"]);
    let sandbox = Sandbox::new();
    let mut host = bridge_host(&sandbox, &fixture.url());
    host.discover_modern().await.unwrap();
    let tools = host.request("tools/list", json!({})).await.unwrap();
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "ask")
    );

    // MRTR: input_required, then the retry with the answer.
    let first = host
        .request("tools/call", json!({"name": "ask", "arguments": {}}))
        .await
        .unwrap();
    assert_eq!(first["resultType"], "input_required", "{first}");
    let done = host
        .request(
            "tools/call",
            json!({
                "name": "ask", "arguments": {},
                "inputResponses": {"name": {"action": "accept", "content": {"name": "Ada"}}},
                "requestState": first["requestState"],
            }),
        )
        .await
        .unwrap();
    assert_eq!(text(&done), "hello Ada", "{done}");

    // Cancel: modern closes the stream instead of posting a notification.
    host.send(&json!({"jsonrpc": "2.0", "id": "slow-2", "method": "tools/call", "params": {"name": "slow", "arguments": {"ms": 30000}, "_meta": modern_meta()}}))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    host.notify("notifications/cancelled", json!({"requestId": "slow-2"}))
        .await
        .unwrap();
    assert!(
        eventually(10, || fixture.saw("CANCELLED=")).await,
        "the upstream stream closed"
    );
    assert!(!fixture.saw("notification notifications/cancelled"));

    host.close_stdin();
    assert_eq!(host.wait().await.unwrap().code(), Some(0));
}

#[tokio::test]
async fn e2e_bridge_redirect_never_followed() {
    let mut fixture = HttpFixture::start(&["--era", "legacy", "--behaviour", "redirect=307"]);
    let sandbox = Sandbox::new();
    let mut host = bridge_host(&sandbox, &fixture.url());
    let error = host
        .request("initialize", json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("-32014"), "{error}");
    host.close_stdin();
    let _ = host.wait().await;
    fixture.stop();
    assert!(
        fixture.saw("ELSEWHERE_HITS=0"),
        "{:?}",
        fixture.lines.lock().unwrap()
    );
}
