//! E09-EN02-T06: HeaderGuard on HttpDown (header/body mismatch → 400 + -32020) and
//! HeaderSync on HttpUp (mirrored headers recomputed from the final body).

mod support;

use serde_json::{Value, json};
use support::down::{Down, Upstream, mirror_headers, modern, send, start, start_policy};

/// The reply's JSON-RPC message (a JSON body or the last SSE event).
fn message(reply: &support::down::Reply) -> Value {
    if reply.headers["content-type"].starts_with("text/event-stream") {
        reply.message()
    } else {
        reply.json()
    }
}

/// POSTs `body` with its derived headers, replacing `overrides`.
async fn post(down: &Down, body: &Value, overrides: &[(&str, &str)]) -> support::down::Reply {
    let mut headers: Vec<(String, String)> = mirror_headers(&body.to_string())
        .into_iter()
        .filter(|(k, _)| !overrides.iter().any(|(o, _)| o.eq_ignore_ascii_case(k)))
        .collect();
    headers.extend(
        overrides
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    let pairs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    send(down, "POST", &pairs, Some(body)).await
}

#[tokio::test]
async fn header_guard_rejects_name_mismatch_400() {
    let down = start(Upstream::Stdio(&["--era", "modern"])).await;
    let call = modern(
        json!("c-1"),
        "tools/call",
        json!({"name": "echo", "arguments": {"text": "hi"}}),
    );
    // Consistent headers: answered.
    let ok = post(&down, &call, &[]).await;
    assert_eq!(ok.status, 200, "{}", ok.body);
    assert_eq!(message(&ok)["result"]["content"][0]["text"], "hi");
    // Routed as one tool, executing another: refused before it reaches the server.
    let reply = post(&down, &call, &[("Mcp-Name", "delete_everything")]).await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    let error = &reply.json()["error"];
    assert_eq!(error["code"], -32020);
    assert!(error["message"].as_str().unwrap().contains("Mcp-Name"));
    assert_eq!(reply.json()["id"], "c-1");
    // A method mismatch, too.
    let reply = post(&down, &call, &[("Mcp-Method", "tools/list")]).await;
    assert_eq!(reply.status, 400, "{}", reply.body);
}

#[tokio::test]
async fn header_guard_rejects_param_mismatch_400() {
    let down = start(Upstream::Http(&["--era", "modern"])).await;
    let list = post(&down, &modern(json!(1), "tools/list", json!({})), &[]).await;
    assert_eq!(list.status, 200, "{}", list.body);
    let call = modern(
        json!(2),
        "tools/call",
        json!({"name": "locate", "arguments": {"region": "eu-west1"}}),
    );
    let ok = post(&down, &call, &[]).await;
    assert_eq!(
        message(&ok)["result"]["content"][0]["text"],
        "found in eu-west1"
    );
    let reply = post(&down, &call, &[("Mcp-Param-Region", "us-east1")]).await;
    assert_eq!(reply.status, 400, "{}", reply.body);
    let error = &reply.json()["error"];
    assert_eq!(error["code"], -32020);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("Mcp-Param-Region")
    );
}

#[tokio::test]
async fn header_sync_after_param_lock() {
    let down = start_policy(
        Upstream::Http(&["--era", "modern"]),
        "version: 1
servers:
  fixture:
    tools:
      locate:
        allow: true
        params:
          region: { lock: eu-west1, on_override: overwrite }
      \"*\": { allow: true }
",
    )
    .await;
    let list = post(&down, &modern(json!(1), "tools/list", json!({})), &[]).await;
    assert_eq!(list.status, 200, "{}", list.body);
    // The host asks for us-east1 (body and header agree); the policy overwrites the body,
    // and the upstream request's Mcp-Param-Region follows the final body. The fixture
    // answers 400 + -32020 if the header still said us-east1.
    let call = modern(
        json!(2),
        "tools/call",
        json!({"name": "locate", "arguments": {"region": "us-east1"}}),
    );
    let reply = post(&down, &call, &[]).await;
    assert_eq!(reply.status, 200, "{}", reply.body);
    let answer = message(&reply);
    assert_eq!(
        answer["result"]["content"][0]["text"], "found in eu-west1",
        "{answer}"
    );
}
