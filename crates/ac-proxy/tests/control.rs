//! `ControlEndpoint`: Host and token checks, replay round trip.

mod support;

use std::{net::SocketAddr, time::Duration};

use ac_proxy::control::ControlEndpoint;
use serde_json::{Value, json};
use support::{Harness, call, text_of};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn post(
    addr: SocketAddr,
    host: &str,
    token: Option<&str>,
    path: &str,
    body: &Value,
) -> (u16, Value) {
    let body = body.to_string();
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{auth}\r\n{body}",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(40), stream.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&response);
    let status = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or_default();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

async fn endpoint(h: &Harness) -> ControlEndpoint {
    ControlEndpoint::serve(h.handle.control(), h.handle.shared(), Some(h.sandbox()))
        .await
        .unwrap()
}

#[tokio::test]
async fn control_rejects_missing_token() {
    let h = Harness::start(&[]);
    let control = endpoint(&h).await;
    let host = control.addr().to_string();
    let (status, _) = post(
        control.addr(),
        &host,
        None,
        "/control/v1/shutdown",
        &json!({}),
    )
    .await;
    assert_eq!(status, 401);
    let (status, _) = post(
        control.addr(),
        &host,
        Some("00ff"),
        "/control/v1/shutdown",
        &json!({}),
    )
    .await;
    assert_eq!(status, 401);
    let wrong_same_length = "0".repeat(control.token().len());
    let (status, _) = post(
        control.addr(),
        &host,
        Some(&wrong_same_length),
        "/control/v1/shutdown",
        &json!({}),
    )
    .await;
    assert_eq!(status, 401);
    assert!(!h.handle.is_finished(), "nothing was executed");
}

#[tokio::test]
async fn control_rejects_foreign_host_header() {
    let h = Harness::start(&[]);
    let control = endpoint(&h).await;
    let port = control.addr().port();
    for host in [
        format!("evil.example:{port}"),
        "127.0.0.1".to_owned(),
        format!("127.0.0.1:{}", port.wrapping_add(1)),
    ] {
        let (status, _) = post(
            control.addr(),
            &host,
            Some(control.token()),
            "/control/v1/shutdown",
            &json!({}),
        )
        .await;
        assert_eq!(status, 403, "{host}");
    }
    let (status, _) = post(
        control.addr(),
        &format!("localhost:{port}"),
        Some(control.token()),
        "/control/v1/mocks",
        &json!({}),
    )
    .await;
    // localhost passes the Host check; the empty mock body is then refused as a bad
    // request (mocks exist since E11-EN02), not as a foreign host.
    assert_eq!(status, 400, "localhost is accepted");
}

#[tokio::test]
async fn control_replay_roundtrip() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let control = endpoint(&h).await;
    let host = control.addr().to_string();
    let (status, body) = post(
        control.addr(),
        &host,
        Some(control.token()),
        "/control/v1/replay",
        &json!({"request": {"method":"tools/call","params": call("echo", json!({"text":"again"}))}, "target": "live", "original_frame_id": 9}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["synthetic_id"].as_str().unwrap().starts_with("ac~"));
    assert_eq!(text_of(&body["response"]), "again");
    h.assert_silent(Duration::from_millis(300)).await;
    // Lifecycle methods are refused live.
    let (status, _) = post(
        control.addr(),
        &host,
        Some(control.token()),
        "/control/v1/replay",
        &json!({"request": {"method":"initialize","params":{}}}),
    )
    .await;
    assert_eq!(status, 409);
    // Holds without a broker are unknown.
    let (status, _) = post(
        control.addr(),
        &host,
        Some(control.token()),
        "/control/v1/holds/h1",
        &json!({"decision":"approve"}),
    )
    .await;
    assert_eq!(status, 404);
    // The address and token are on the session row.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let registered = h.store.records().into_iter().any(|r| match r {
        ac_engine::StoreRecord::Session(row) => {
            row.control_addr.as_deref() == Some(host.as_str())
                && row.control_token.as_deref() == Some(control.token())
        }
        _ => false,
    });
    assert!(registered);
    // Shutdown ends the session.
    let (status, _) = post(
        control.addr(),
        &host,
        Some(control.token()),
        "/control/v1/shutdown",
        &json!({}),
    )
    .await;
    assert_eq!(status, 202);
    let exit = tokio::time::timeout(Duration::from_secs(10), h.handle.join())
        .await
        .unwrap();
    assert_eq!(exit.reason, ac_proxy::ExitReason::Shutdown);
}
