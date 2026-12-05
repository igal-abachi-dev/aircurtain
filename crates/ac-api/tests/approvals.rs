//! E11-EN03-T03: `GET /api/v1/approvals` and `POST /api/v1/approvals/{id}`, plus the
//! `hold_pending` / `hold_resolved` live events.

mod support;

use std::sync::{Arc, Mutex};

use ac_api::dto::WsEvent;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use serde_json::{Value, json};
use support::data::{db, hub};

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// A stand-in `/control/v1/holds/{id}`: knows the hold `h1` only.
async fn control() -> (String, Seen) {
    async fn decide(
        State(seen): State<Seen>,
        Path(id): Path<String>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> axum::response::Response {
        assert_eq!(
            headers.get("authorization").unwrap().to_str().unwrap(),
            "Bearer ctl"
        );
        seen.lock().unwrap().push((id.clone(), body));
        if id == "h1" {
            StatusCode::NO_CONTENT.into_response()
        } else {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error": format!("unknown hold {id}")})),
            )
                .into_response()
        }
    }
    let seen = Seen::default();
    let app = Router::new()
        .route("/control/v1/holds/{id}", post(decide))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, seen)
}

#[tokio::test]
async fn approvals_route_lists_pending() {
    let (addr, seen) = control().await;
    let db = db();
    db.session("s1", Some((&addr, "ctl")));
    db.session("ended", Some((&addr, "ctl")));
    db.end("ended");
    db.hold("old", "s1", "approved");
    db.hold("orphan", "ended", "pending");
    db.flush();
    let hub = hub(&db, true).await;
    let mut ws = hub.ws().await;
    ws.subscribe(None, None).await;
    // Calls are held while the UI watches.
    db.hold("h1", "s1", "pending");
    db.hold("h2", "s1", "pending");
    db.flush();

    // Only pending holds of live sessions, with what the UI shows.
    let reply = hub.get("/api/v1/approvals").await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let list: Value = serde_json::from_str(&reply.body).unwrap();
    let items = list["items"].as_array().unwrap();
    let ids: Vec<&str> = items
        .iter()
        .map(|i| i["hold_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["h1", "h2"]);
    assert_eq!(items[0]["tool"], "write_file");
    assert_eq!(items[0]["server"], "fixture");
    assert_eq!(items[0]["args"], json!({"path": "/tmp/a"}));
    assert_eq!(items[0]["rule"], "write_file");
    assert_eq!(items[0]["expires_at"], 121_500);

    // The live feed announced them.
    let mut announced = Vec::new();
    while announced.len() < 2 {
        if let WsEvent::HoldPending {
            hold_id, summary, ..
        } = ws.next().await
        {
            assert_eq!(summary, "fixture.write_file");
            announced.push(hold_id);
        }
    }
    announced.sort();
    assert_eq!(announced, ["h1", "h2"]);

    // A decision is forwarded to the owning process.
    let reply = hub
        .post(
            "/api/v1/approvals/h1",
            &json!({"decision": "approve", "edited_args": {"path": "/tmp/b"}}),
        )
        .await;
    assert_eq!(reply.status, 204, "{}", reply.body);
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "h1");
        assert_eq!(
            seen[0].1,
            json!({"decision": "approve", "edited_args": {"path": "/tmp/b"}})
        );
    }
    // The process no longer knows h2: a conflict, not a server error.
    let reply = hub
        .post("/api/v1/approvals/h2", &json!({"decision": "deny"}))
        .await;
    assert_eq!(reply.status, 409, "{}", reply.body);

    // Refusals.
    for (path, body, status) in [
        ("/api/v1/approvals/h1", json!({"decision": "maybe"}), 400),
        (
            "/api/v1/approvals/h1",
            json!({"decision": "approve", "edited_args": [1]}),
            400,
        ),
        ("/api/v1/approvals/nope", json!({"decision": "deny"}), 404),
        ("/api/v1/approvals/old", json!({"decision": "deny"}), 409),
        ("/api/v1/approvals/orphan", json!({"decision": "deny"}), 409),
    ] {
        let reply = hub.post(path, &body).await;
        assert_eq!(reply.status, status, "{path} {body}: {}", reply.body);
    }

    // The process records the decision; the feed reports it and the list drops it.
    db.hold("h1", "s1", "edited");
    db.flush();
    loop {
        if let WsEvent::HoldResolved {
            hold_id, decision, ..
        } = ws.next().await
        {
            assert_eq!((hold_id.as_str(), decision.as_str()), ("h1", "edited"));
            break;
        }
    }
    let list: Value = serde_json::from_str(&hub.get("/api/v1/approvals").await.body).unwrap();
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
}
