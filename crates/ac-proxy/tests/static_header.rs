//! `--header` parsing, `${env:NAME}` expansion, and delivery on every upstream request.

use std::sync::{Arc, Mutex};

use ac_engine::catalog::CatalogHandle;
use ac_proto::{Direction, Era, Frame, FrameMeta, Transport};
use ac_proxy::http::{HttpUp, HttpUpConfig, StaticHeaderError, StaticHeaders};
use axum::{Router, http::HeaderMap, routing::post};
use serde_json::json;

fn env(var: &str) -> Option<String> {
    match var {
        "AC_TEST_TOKEN" => Some("s3cr3t".into()),
        "AC_TEST_TENANT" => Some("acme".into()),
        _ => None,
    }
}

#[test]
fn static_header_env_expansion() {
    let raw = vec![
        "Authorization: Bearer ${env:AC_TEST_TOKEN}".to_owned(),
        "X-Tenant:${env:AC_TEST_TENANT}-${env:AC_TEST_TENANT}".to_owned(),
        "X-Plain: literal value".to_owned(),
    ];
    let headers = StaticHeaders::parse(&raw, env).unwrap();
    assert_eq!(headers.names(), ["authorization", "x-tenant", "x-plain"]);
    let debug = format!("{headers:?}");
    assert!(
        !debug.contains("s3cr3t") && debug.contains("<redacted>"),
        "{debug}"
    );
    let pairs = headers.into_pairs();
    assert_eq!(pairs[0].1, "Bearer s3cr3t");
    assert_eq!(pairs[1].1, "acme-acme");
    assert_eq!(pairs[2].1, "literal value");
    assert!(pairs.iter().all(|(_, v)| v.is_sensitive()));
    // Syntax errors.
    assert_eq!(
        StaticHeaders::parse(&["NoColon".into()], env).unwrap_err(),
        StaticHeaderError::Syntax { index: 1 }
    );
    assert!(matches!(
        StaticHeaders::parse(&["Bad Name: x".into()], env),
        Err(StaticHeaderError::InvalidName { .. })
    ));
    assert!(matches!(
        StaticHeaders::parse(&["X: ${env:AC_TEST_TOKEN".into()], env),
        Err(StaticHeaderError::Unterminated { .. })
    ));
}

#[test]
fn missing_env_refuses_start() {
    let error = StaticHeaders::parse(
        &["Authorization: Bearer ${env:AC_TEST_MISSING}".into()],
        env,
    )
    .unwrap_err();
    assert_eq!(
        error,
        StaticHeaderError::MissingEnv {
            name: "authorization".into(),
            var: "AC_TEST_MISSING".into()
        }
    );
    let message = error.to_string();
    assert!(message.contains("AC_TEST_MISSING"), "{message}");
    assert!(
        !message.contains("Bearer"),
        "the value never appears: {message}"
    );
    assert_eq!(StaticHeaderError::EXIT_CODE, 2);
}

#[tokio::test]
async fn static_header_sent_on_every_request() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = seen.clone();
    let router = Router::new().route(
        "/mcp",
        post(move |headers: HeaderMap| {
            let record = record.clone();
            async move {
                let auth = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                record.lock().unwrap().push(auth);
                axum::Json(json!({"jsonrpc":"2.0","id":1,"result":{}}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut cfg = HttpUpConfig::new(format!("http://127.0.0.1:{port}/mcp"));
    cfg.headers = StaticHeaders::parse(&["Authorization: Bearer ${env:AC_TEST_TOKEN}".into()], env)
        .unwrap()
        .into_pairs();
    let mut up = HttpUp::new(cfg, CatalogHandle::default()).unwrap();
    for _ in 0..2 {
        let frame = Frame::from_value(
            json!({"jsonrpc":"2.0","id":1,"method":"ping"}),
            Direction::HostToServer,
            FrameMeta::new(0, Transport::Http),
        );
        up.send(frame, &Era::Unknown);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), up.events.recv())
            .await
            .unwrap();
    }
    assert_eq!(*seen.lock().unwrap(), ["Bearer s3cr3t", "Bearer s3cr3t"]);
}
