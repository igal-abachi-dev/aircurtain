//! Host/Origin guard, token auth, WebSocket auth, no CORS, security headers.

#[path = "support.rs"]
mod support;

use std::time::Duration;

use futures::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};

#[tokio::test]
async fn rejects_foreign_host_header() {
    let hub = support::start().await;
    let port = hub.addr.port();
    for host in [
        format!("evil.example:{port}"),
        format!("attacker.test:{port}"),
        "127.0.0.1".into(),
    ] {
        let reply = support::request(hub.addr, "GET", "/api/v1/health", &host, &[]).await;
        assert_eq!(reply.status, 403, "{host}");
        assert_eq!(
            reply.headers.get("x-frame-options").map(String::as_str),
            Some("DENY"),
            "403s carry the headers too"
        );
    }
    let reply = support::request(
        hub.addr,
        "GET",
        "/api/v1/health",
        &format!("localhost:{port}"),
        &[],
    )
    .await;
    assert_eq!(reply.status, 200);
}

#[tokio::test]
async fn rejects_foreign_origin() {
    let hub = support::start().await;
    let host = support::host(&hub);
    for origin in [
        "http://evil.example",
        "null",
        "https://127.0.0.1",
        &format!("https://{host}"),
    ] {
        let reply = support::request(
            hub.addr,
            "GET",
            "/api/v1/health",
            &host,
            &[("Origin", origin)],
        )
        .await;
        assert_eq!(reply.status, 403, "{origin}");
    }
    let reply = support::request(
        hub.addr,
        "GET",
        "/api/v1/health",
        &host,
        &[("Origin", &format!("http://{host}"))],
    )
    .await;
    assert_eq!(reply.status, 200);
}

#[tokio::test]
async fn requires_token_for_api() {
    let hub = support::start().await;
    let host = support::host(&hub);
    let reply = support::request(hub.addr, "GET", "/api/v1/sessions", &host, &[]).await;
    assert_eq!(reply.status, 401);
    let reply = support::request(
        hub.addr,
        "GET",
        "/api/v1/sessions",
        &host,
        &[("Authorization", "Bearer nope")],
    )
    .await;
    assert_eq!(reply.status, 401);
    let bearer = format!("Bearer {}", hub.state.token);
    let reply = support::request(
        hub.addr,
        "GET",
        "/api/v1/no-such-endpoint",
        &host,
        &[("Authorization", &bearer)],
    )
    .await;
    assert_eq!(reply.status, 404, "past auth: {}", reply.body);
    assert!(reply.body.contains("not_found"));
    assert!(
        hub.state
            .browser_url()
            .starts_with(&format!("http://127.0.0.1:{}/#t=", hub.addr.port()))
    );
}

async fn connect(
    hub: &support::Hub,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://127.0.0.1:{}/api/v1/stream", hub.addr.port());
    tokio_tungstenite::connect_async(url).await.unwrap().0
}

async fn close_code(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Option<CloseCode> {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap()
        {
            Some(Ok(Message::Close(frame))) => return frame.map(|f| f.code),
            Some(Ok(_)) => {}
            _ => return None,
        }
    }
}

#[tokio::test]
async fn ws_requires_auth_message() {
    let hub = support::start().await;
    // Wrong token.
    let mut ws = connect(&hub).await;
    ws.send(Message::text(r#"{"type":"auth","token":"wrong"}"#))
        .await
        .unwrap();
    assert_eq!(close_code(&mut ws).await, Some(CloseCode::from(4401)));
    // Not an auth message.
    let mut ws = connect(&hub).await;
    ws.send(Message::text(r#"{"type":"subscribe"}"#))
        .await
        .unwrap();
    assert_eq!(close_code(&mut ws).await, Some(CloseCode::from(4401)));
    // Silence for 5 s.
    let mut ws = connect(&hub).await;
    assert_eq!(close_code(&mut ws).await, Some(CloseCode::from(4401)));
    // The right token.
    let mut ws = connect(&hub).await;
    ws.send(Message::text(format!(
        r#"{{"type":"auth","token":"{}"}}"#,
        hub.state.token
    )))
    .await
    .unwrap();
    let ready = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(ready.into_text().unwrap().as_str(), r#"{"type":"ready"}"#);
}

#[tokio::test]
async fn no_cors_headers() {
    let hub = support::start().await;
    let host = support::host(&hub);
    let origin = format!("http://{host}");
    let preflight = support::request(
        hub.addr,
        "OPTIONS",
        "/api/v1/health",
        &host,
        &[
            ("Origin", &origin),
            ("Access-Control-Request-Method", "GET"),
        ],
    )
    .await;
    assert_eq!(preflight.status, 405);
    let get = support::request(
        hub.addr,
        "GET",
        "/api/v1/health",
        &host,
        &[("Origin", &origin)],
    )
    .await;
    for reply in [preflight, get] {
        assert!(
            !reply
                .headers
                .keys()
                .any(|k| k.starts_with("access-control-")),
            "{:?}",
            reply.headers
        );
    }
}

#[tokio::test]
async fn security_headers_present() {
    let hub = support::start().await;
    let port = hub.addr.port();
    for path in ["/api/v1/health", "/api/v1/sessions", "/"] {
        let reply = support::request(hub.addr, "GET", path, &support::host(&hub), &[]).await;
        assert_eq!(
            reply.headers.get("content-security-policy").map(String::as_str),
            Some(format!("default-src 'self'; connect-src 'self' ws://127.0.0.1:{port} ws://localhost:{port}; img-src 'self' data:; style-src 'self' 'unsafe-inline'").as_str()),
            "{path}"
        );
        assert_eq!(
            reply.headers.get("x-frame-options").map(String::as_str),
            Some("DENY")
        );
        assert_eq!(
            reply.headers.get("referrer-policy").map(String::as_str),
            Some("no-referrer")
        );
        assert_eq!(
            reply
                .headers
                .get("x-content-type-options")
                .map(String::as_str),
            Some("nosniff")
        );
    }
}
