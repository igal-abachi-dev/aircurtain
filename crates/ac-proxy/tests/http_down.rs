//! `HttpDown`: Host/Origin checks, request validation, reply types.

mod support;

use serde_json::json;
use support::down::{Upstream, initialize, modern, send, start};

#[tokio::test]
async fn http_down_rejects_bad_origin_403() {
    let down = start(Upstream::Stdio(&["--era", "modern"])).await;
    let body = modern(json!(1), "tools/list", json!({}));
    for origin in [
        "http://evil.example",
        "null",
        &format!("https://{}", down.host()),
    ] {
        let reply = send(&down, "POST", &[("Origin", origin)], Some(&body)).await;
        assert_eq!(reply.status, 403, "{origin}");
    }
    let same = format!("http://{}", down.host());
    let reply = send(&down, "POST", &[("Origin", &same)], Some(&body)).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
}

#[tokio::test]
async fn http_down_rejects_foreign_host_403() {
    let down = start(Upstream::Stdio(&["--era", "modern"])).await;
    let body = modern(json!(1), "tools/list", json!({}));
    let port = down.addr.port();
    for host in [
        format!("evil.example:{port}"),
        "127.0.0.1".to_owned(),
        format!("127.0.0.1:{}", port.wrapping_add(1)),
    ] {
        let reply = send(&down, "POST", &[("Host", &host)], Some(&body)).await;
        assert_eq!(reply.status, 403, "{host}");
    }
    let reply = send(
        &down,
        "POST",
        &[("Host", &format!("localhost:{port}"))],
        Some(&body),
    )
    .await;
    assert_eq!(reply.status, 200);
}

#[tokio::test]
async fn http_down_notification_202() {
    let down = start(Upstream::Stdio(&["--era", "legacy"])).await;
    // initialize() asserts the 202 for notifications/initialized.
    let session = initialize(&down).await;
    let reply = send(
        &down,
        "POST",
        &[("Mcp-Session-Id", &session)],
        Some(&json!({"jsonrpc":"2.0","method":"notifications/roots/list_changed"})),
    )
    .await;
    assert_eq!(reply.status, 202);
    assert!(reply.body.is_empty());
}

#[tokio::test]
async fn http_down_request_sse_reply_for_stdio_upstream() {
    let down = start(Upstream::Stdio(&["--era", "modern"])).await;
    let reply = send(
        &down,
        "POST",
        &[],
        Some(&modern(
            json!("c-1"),
            "tools/call",
            json!({"name":"echo","arguments":{"text":"via sse"}}),
        )),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(reply.headers["content-type"].starts_with("text/event-stream"));
    assert_eq!(reply.headers["x-accel-buffering"], "no");
    let last = reply.message();
    assert_eq!(last["id"], "c-1", "the client's id is restored");
    assert_eq!(last["result"]["content"][0]["text"], "via sse");
}

#[tokio::test]
async fn http_down_mirrors_json_reply_for_http_upstream() {
    let down = start(Upstream::Http(&["--era", "modern"])).await;
    let reply = send(
        &down,
        "POST",
        &[],
        Some(&modern(json!(7), "tools/list", json!({}))),
    )
    .await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert!(
        reply.headers["content-type"].starts_with("application/json"),
        "{:?}",
        reply.headers
    );
    assert_eq!(reply.json()["id"], 7);
    assert!(reply.json()["result"]["tools"].is_array());
    // A streamed upstream reply (progress, then the result) is mirrored as SSE.
    let down = start(Upstream::Http(&[
        "--era",
        "modern",
        "--behaviour",
        "sse-replies",
    ]))
    .await;
    let mut body = modern(
        json!(8),
        "tools/call",
        json!({"name":"echo","arguments":{"text":"s"}}),
    );
    body["params"]["_meta"]["progressToken"] = json!("p-8");
    let reply = send(&down, "POST", &[], Some(&body)).await;
    assert!(
        reply.headers["content-type"].starts_with("text/event-stream"),
        "{:?}",
        reply.headers
    );
    let events = reply.events();
    assert_eq!(events[0]["method"], "notifications/progress");
    assert_eq!(events[0]["params"]["progressToken"], "p-8");
    assert_eq!(events.last().unwrap()["id"], 8);
}

#[tokio::test]
async fn http_down_rejects_bad_requests() {
    let down = start(Upstream::Stdio(&["--era", "modern"])).await;
    let body = modern(json!(1), "tools/list", json!({}));
    let reply = send(
        &down,
        "POST",
        &[("Content-Type", "text/plain")],
        Some(&body),
    )
    .await;
    assert_eq!(reply.status, 415);
    // Over the (test) 1 MiB cap: refused from the Content-Length alone, before any body
    // is read (sending the body too would deadlock against a server that stopped reading).
    let mut stream = tokio::net::TcpStream::connect(down.addr).await.unwrap();
    let huge = format!(
        "POST /mcp HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        down.host(),
        2 << 20
    );
    tokio::io::AsyncWriteExt::write_all(&mut stream, huge.as_bytes())
        .await
        .unwrap();
    // The connection stays open for the announced body: read just the status line.
    let mut head = [0u8; 64];
    let n = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::io::AsyncReadExt::read(&mut stream, &mut head),
    )
    .await
    .unwrap()
    .unwrap();
    let text = String::from_utf8_lossy(&head[..n]);
    assert!(text.starts_with("HTTP/1.1 413"), "{text}");
    drop(stream);
    let mut stream = tokio::net::TcpStream::connect(down.addr).await.unwrap();
    let malformed = r#"{"a":1,}"#;
    let bad = format!(
        "POST /mcp HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{malformed}",
        down.host(),
        malformed.len()
    );
    tokio::io::AsyncWriteExt::write_all(&mut stream, bad.as_bytes())
        .await
        .unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut raw),
    )
    .await
    .unwrap()
    .unwrap();
    let text = String::from_utf8_lossy(&raw);
    assert!(text.starts_with("HTTP/1.1 400"), "{text}");
    assert!(text.contains("-32700"));
}

#[tokio::test]
async fn http_down_client_token_required() {
    use std::sync::Arc;

    use ac_proxy::http::ClientToken;
    use support::down::start_with;

    let token = |forward_auth| ClientToken {
        token: Arc::from("s3cret"),
        forward_auth,
    };
    let down = start_with(Upstream::Stdio(&["--era", "modern"]), |cfg| {
        cfg.client_token = Some(token(false));
    })
    .await;
    let body = modern(json!(1), "tools/list", json!({}));
    for headers in [
        &[][..],
        &[("Authorization", "Bearer wrong")],
        &[("Authorization", "s3cret")],
        &[("X-Aircurtain-Token", "s3cret")],
    ] {
        let reply = send(&down, "POST", headers, Some(&body)).await;
        assert_eq!(reply.status, 401, "{headers:?}");
    }
    let ok = send(
        &down,
        "POST",
        &[("Authorization", "Bearer s3cret")],
        Some(&body),
    )
    .await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    // Host/Origin checks still come first.
    let foreign = send(
        &down,
        "POST",
        &[
            ("Authorization", "Bearer s3cret"),
            ("Origin", "http://evil.example"),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(foreign.status, 403);

    // --forward-auth: Authorization belongs to the upstream; the token moves.
    let forwarding = start_with(Upstream::Stdio(&["--era", "modern"]), |cfg| {
        cfg.client_token = Some(token(true));
    })
    .await;
    let moved = send(
        &forwarding,
        "POST",
        &[
            ("Authorization", "Bearer upstream-token"),
            ("X-Aircurtain-Token", "s3cret"),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    let bearer_only = send(
        &forwarding,
        "POST",
        &[("Authorization", "Bearer s3cret")],
        Some(&body),
    )
    .await;
    assert_eq!(bearer_only.status, 401);
}
