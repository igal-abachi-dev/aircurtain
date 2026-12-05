//! E11-EN02-T02: `POST /api/v1/sessions/{id}/mocks` and `DELETE /api/v1/mocks/{id}`
//! forward to the session's control endpoint.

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

/// A stand-in `/control/v1/mocks`: checks the token, records the body, answers 204
/// (404 for removing an unknown id, as `ControlEndpoint` does for an unknown rule: 400).
async fn control(token: &'static str, known: &'static [&'static str]) -> (String, Seen) {
    async fn mocks(
        State((token, known, seen)): State<(&'static str, &'static [&'static str], Seen)>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> axum::response::Response {
        let presented = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if presented != format!("Bearer {token}") {
            return (StatusCode::UNAUTHORIZED, Json(json!({"error": "token"}))).into_response();
        }
        seen.lock().unwrap().push(body.clone());
        if body["op"] == "remove" && !known.contains(&body["id"].as_str().unwrap_or_default()) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": "unknown mock"})),
            )
                .into_response();
        }
        StatusCode::NO_CONTENT.into_response()
    }
    let seen = Seen::default();
    let app = Router::new()
        .route("/control/v1/mocks", post(mocks))
        .with_state((token, known, seen.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, seen)
}

#[tokio::test]
async fn mock_route_forwards_to_control() {
    let (addr, seen) = control("ctl-token", &["mock_1"]).await;
    let db = db();
    db.session("s1", Some((&addr, "ctl-token")));
    db.session("headless", None);
    db.flush();
    let hub = hub(&db, false).await;

    let rule = json!({
        "tool": "echo",
        "args": {"exact": {"text": "hi"}},
        "result": {"content": [{"type": "text", "text": "mocked"}]}
    });
    let reply = hub.post("/api/v1/sessions/s1/mocks", &rule).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let id = serde_json::from_str::<Value>(&reply.body).unwrap()["id"].clone();
    assert!(id.as_str().unwrap().starts_with("mock_"));
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["op"], "add");
        assert_eq!(seen[0]["id"], id);
        assert_eq!(seen[0]["tool"], "echo");
        assert_eq!(seen[0]["args"], json!({"exact": {"text": "hi"}}));
        assert!(seen[0]["server"].is_string());
    }
    // Missing pieces, an unknown or headless session.
    assert_eq!(
        hub.post("/api/v1/sessions/s1/mocks", &json!({"tool": "x"}))
            .await
            .status,
        400
    );
    assert_eq!(
        hub.post("/api/v1/sessions/nope/mocks", &rule).await.status,
        404
    );
    assert_eq!(
        hub.post("/api/v1/sessions/headless/mocks", &rule)
            .await
            .status,
        409
    );

    // DELETE finds the live session that holds the rule.
    assert_eq!(hub.delete("/api/v1/mocks/mock_1").await.status, 204);
    assert_eq!(hub.delete("/api/v1/mocks/mock_unknown").await.status, 404);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.last().unwrap()["op"], "remove");
}
