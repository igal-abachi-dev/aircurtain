//! `HttpDown`, legacy clients: our own session ids, the GET stream, DELETE; modern 405.

mod support;

use serde_json::json;
use support::down::{Upstream, initialize, open, read_until, send, start};

#[tokio::test]
async fn http_down_legacy_mints_own_session_id() {
    let mut down = start(Upstream::Http(&["--era", "legacy"])).await;
    let first = initialize(&down).await;
    assert_eq!(first.len(), 26, "a ULID: {first}");
    assert!(ulid::Ulid::from_string(&first).is_ok());
    down.log_line("SESSION=fx-session-1").await;
    assert_ne!(first, "fx-session-1", "never the upstream's id");
    let list = send(
        &down,
        "POST",
        &[("Mcp-Session-Id", &first)],
        Some(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
    )
    .await;
    assert!(
        list.message()["result"]["tools"].is_array(),
        "{}",
        list.body
    );
    // A second client gets its own session (and its own upstream session).
    let second = initialize(&down).await;
    assert_ne!(first, second);
    down.log_line("SESSION=fx-session-2").await;
}

#[tokio::test]
async fn http_down_legacy_unknown_session_404() {
    let down = start(Upstream::Stdio(&["--era", "legacy"])).await;
    initialize(&down).await;
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    assert_eq!(
        send(
            &down,
            "POST",
            &[("Mcp-Session-Id", "01ARZ3NDEKTSV4RRFFQ69G5FAV")],
            Some(&body)
        )
        .await
        .status,
        404
    );
    assert_eq!(
        send(&down, "POST", &[], Some(&body)).await.status,
        400,
        "missing session id"
    );
}

#[tokio::test]
async fn http_down_legacy_get_stream() {
    let down = start(Upstream::Stdio(&[
        "--era",
        "legacy",
        "--behaviour",
        "notify-after=1",
    ]))
    .await;
    let session = initialize(&down).await;
    let (mut stream, head) = open(
        &down,
        "GET",
        &[
            ("Mcp-Session-Id", &session),
            ("Accept", "text/event-stream"),
        ],
        None,
    )
    .await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(head.to_ascii_lowercase().contains("text/event-stream"));
    let call = send(&down, "POST", &[("Mcp-Session-Id", &session)], Some(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"text":"x"}}}))).await;
    assert_eq!(call.message()["result"]["content"][0]["text"], "x");
    // The server's list_changed is tied to no request: it goes to the GET stream.
    read_until(&mut stream, "notifications/tools/list_changed").await;
    // DELETE ends the session.
    assert_eq!(
        send(&down, "DELETE", &[("Mcp-Session-Id", &session)], None)
            .await
            .status,
        204
    );
    let after = send(
        &down,
        "POST",
        &[("Mcp-Session-Id", &session)],
        Some(&json!({"jsonrpc":"2.0","id":3,"method":"tools/list"})),
    )
    .await;
    assert_eq!(after.status, 404);
}

#[tokio::test]
async fn http_down_modern_get_405() {
    let down = start(Upstream::Stdio(&["--era", "modern"])).await;
    assert_eq!(
        send(&down, "GET", &[("Accept", "text/event-stream")], None)
            .await
            .status,
        405
    );
    assert_eq!(send(&down, "DELETE", &[], None).await.status, 405);
}
