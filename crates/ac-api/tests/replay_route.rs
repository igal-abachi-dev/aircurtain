//! `POST /api/v1/sessions/{id}/replay` forwards to the session's control endpoint.

mod support;

use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use serde_json::{Value, json};
use support::data::{db, hub};

type Seen = Arc<Mutex<Vec<Value>>>;

/// A stand-in `ControlEndpoint`: checks the bearer token and echoes the request method.
async fn control(token: &'static str) -> (String, Seen) {
    async fn replay(
        State((token, seen)): State<(&'static str, Seen)>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> axum::response::Response {
        let presented = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if presented != format!("Bearer {token}") {
            return (StatusCode::UNAUTHORIZED, Json(json!({"error":"token"}))).into_response();
        }
        let method = body["request"]["method"].clone();
        seen.lock().unwrap().push(body);
        Json(json!({
            "synthetic_id": "ac-replay-1",
            "response": {"jsonrpc":"2.0","id":"ac-replay-1","result":{"echo":method}},
            "pid": null,
        }))
        .into_response()
    }
    let seen = Seen::default();
    let app = Router::new()
        .route("/control/v1/replay", post(replay))
        .with_state((token, seen.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, seen)
}

fn replay_body() -> Value {
    json!({
        "frame_id": 7,
        "request": {"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"echo","arguments":{"text":"edited"}}},
        "target": "live",
    })
}

#[tokio::test]
async fn replay_route_forwards_to_control_endpoint() {
    let (addr, seen) = control("ctl-token").await;
    let db = db();
    db.session("s1", Some((&addr, "ctl-token")));
    db.flush();
    let hub = hub(&db, false).await;

    let reply = hub.post("/api/v1/sessions/s1/replay", &replay_body()).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let done: Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(done["synthetic_id"], "ac-replay-1");
    assert_eq!(done["response"]["result"]["echo"], "tools/call");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["original_frame_id"], 7);
    assert_eq!(seen[0]["target"], "live");
    assert_eq!(seen[0]["request"]["params"]["arguments"]["text"], "edited");
}

#[tokio::test]
async fn replay_route_ended_session_409() {
    let (addr, seen) = control("ctl-token").await;
    let db = db();
    db.session("ended", Some((&addr, "ctl-token")));
    db.end("ended");
    // Live in the store, but its process is gone (nothing listens on the port).
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let gone_addr = gone.local_addr().unwrap().to_string();
    drop(gone);
    db.session("vanished", Some((&gone_addr, "t")));
    db.session("headless", None);
    db.flush();
    let hub = hub(&db, false).await;

    for id in ["ended", "vanished", "headless"] {
        let reply = hub
            .post(&format!("/api/v1/sessions/{id}/replay"), &replay_body())
            .await;
        assert_eq!(reply.status, 409, "{id}: {}", reply.body);
        let error: Value = serde_json::from_str(&reply.body).unwrap();
        assert_eq!(error["error"], "session not live; use sandbox replay");
    }
    assert!(seen.lock().unwrap().is_empty(), "nothing was forwarded");

    let missing = hub
        .post("/api/v1/sessions/nope/replay", &replay_body())
        .await;
    assert_eq!(missing.status, 404);
    let bad = hub
        .post("/api/v1/sessions/ended/replay", &json!({"target":"live"}))
        .await;
    assert_eq!(bad.status, 400);
}
