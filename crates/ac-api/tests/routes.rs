//! Sessions and frames endpoints over a real store.

mod support;

use serde_json::Value;
use support::data::{db, hub};

#[tokio::test]
async fn routes_list_sessions() {
    let db = db();
    db.session("s-live", Some(("127.0.0.1:9", "control-secret")));
    db.session("s-ended", None);
    db.end("s-ended");
    db.flush();
    let hub = hub(&db, false).await;

    let all = hub.get("/api/v1/sessions").await;
    assert_eq!(all.status, 200, "{}", all.body);
    assert!(
        !all.body.contains("control-secret"),
        "the token never leaves"
    );
    let rows: Vec<Value> = serde_json::from_str(&all.body).unwrap();
    assert_eq!(rows.len(), 2);

    let live: Vec<Value> =
        serde_json::from_str(&hub.get("/api/v1/sessions?live=true").await.body).unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0]["id"], "s-live");
    assert_eq!(live[0]["live"], true);
    assert_eq!(live[0]["replayable"], true);

    let one = hub.get("/api/v1/sessions/s-ended").await;
    assert_eq!(one.status, 200);
    let one: Value = serde_json::from_str(&one.body).unwrap();
    assert_eq!(one["live"], false);
    assert_eq!(one["exit_code"], 0);

    let missing = hub.get("/api/v1/sessions/nope").await;
    assert_eq!(missing.status, 404);
    let error: Value = serde_json::from_str(&missing.body).unwrap();
    assert_eq!(error["code"], "not_found");
    assert_eq!(hub.get("/api/v1/sessions?live=maybe").await.status, 400);
}

#[tokio::test]
async fn routes_search_frames() {
    let db = db();
    db.session("a", None);
    db.session("b", None);
    db.frame("a", 1, r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query","arguments":{"q":"needle"}}}"#);
    db.frame("a", 2, r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"query","arguments":{"q":"hay"}}}"#);
    db.frame("b", 1, r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query","arguments":{"q":"hay"}}}"#);
    db.flush();
    let hub = hub(&db, false).await;

    let page = |body: &str| serde_json::from_str::<Value>(body).unwrap();
    let only_a = page(&hub.get("/api/v1/frames?session=a").await.body);
    assert_eq!(only_a["items"].as_array().unwrap().len(), 2);
    assert!(
        only_a["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["session_id"] == "a")
    );

    let needle = page(&hub.get("/api/v1/frames?q=needle").await.body);
    assert_eq!(needle["items"].as_array().unwrap().len(), 1);
    assert_eq!(needle["items"][0]["session_id"], "a");
    assert_eq!(needle["items"][0]["seq"], 1);

    // Paging: newest first, with a stable cursor.
    let first = page(&hub.get("/api/v1/frames?limit=2").await.body);
    assert_eq!(first["items"].as_array().unwrap().len(), 2);
    let cursor = first["next_before"].as_i64().expect("a next page");
    let second = page(
        &hub.get(&format!("/api/v1/frames?limit=2&before={cursor}"))
            .await
            .body,
    );
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert!(second["next_before"].is_null());

    // Filters that match nothing, and FTS syntax in user text, are just empty.
    let none = page(&hub.get("/api/v1/frames?method=nope").await.body);
    assert!(none["items"].as_array().unwrap().is_empty());
    let syntax = hub.get("/api/v1/frames?q=%22%20OR%20*").await;
    assert_eq!(syntax.status, 200, "{}", syntax.body);

    assert_eq!(hub.get("/api/v1/frames?before=abc").await.status, 400);
}

#[tokio::test]
async fn routes_frame_detail_404() {
    let db = db();
    db.session("a", None);
    db.frame(
        "a",
        1,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"query"}}"#,
    );
    db.flush();
    let id = db.ids()[0];
    let hub = hub(&db, false).await;

    let detail = hub.get(&format!("/api/v1/frames/{id}")).await;
    assert_eq!(detail.status, 200, "{}", detail.body);
    let detail: Value = serde_json::from_str(&detail.body).unwrap();
    assert_eq!(detail["frame"]["id"], id);
    assert_eq!(detail["body"]["params"]["name"], "query");
    assert!(detail["raw"].as_str().unwrap().contains("tools/call"));
    assert!(detail["findings"].as_array().unwrap().is_empty());

    let missing = hub.get("/api/v1/frames/999999").await;
    assert_eq!(missing.status, 404);
    let error: Value = serde_json::from_str(&missing.body).unwrap();
    assert_eq!(error["code"], "not_found");
    assert_eq!(hub.get("/api/v1/frames/abc").await.status, 400);
}

#[tokio::test]
async fn routes_without_store_503() {
    let hub = support::start().await;
    let auth = format!("Bearer {}", hub.state.token);
    let host = format!("127.0.0.1:{}", hub.addr.port());
    let reply = support::request(
        hub.addr,
        "GET",
        "/api/v1/sessions",
        &host,
        &[("Authorization", &auth)],
    )
    .await;
    assert_eq!(reply.status, 503);
    assert!(reply.body.contains("store_unavailable"));
    // Unauthorized stays 401 before anything else.
    let anonymous = support::request(hub.addr, "GET", "/api/v1/frames", &host, &[]).await;
    assert_eq!(anonymous.status, 401);
}
