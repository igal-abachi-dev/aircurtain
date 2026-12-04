//! Modern-era (2026-07-28) behaviour of `ac-fixture` over stdio.

mod support;

use serde_json::{Value, json};
use support::{Interactive, initialize, modern, request, response, run_fixture, stdout_frames};

#[test]
fn fixture_modern_discover() {
    let frames = stdout_frames(&run_fixture(
        &["--era", "modern"],
        &[request(1, "server/discover", modern(json!({})))],
    ));
    let result = &response(&frames, 1)["result"];
    assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(result["serverInfo"]["name"], "ac-fixture");
    assert_eq!(result["instructions"], "fixture server");
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 60_000);
    assert_eq!(result["cacheScope"], "public");
    assert!(result["capabilities"].is_object());
}

#[test]
fn fixture_modern_rejects_missing_meta() {
    let mut wrong_version = modern(json!({}));
    wrong_version["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2025-11-25");
    let frames = stdout_frames(&run_fixture(
        &["--era", "modern"],
        &[
            request(1, "tools/list", json!({})),
            request(2, "tools/list", wrong_version),
            initialize(3),
        ],
    ));
    for id in [1, 2, 3] {
        let error = &response(&frames, id)["error"];
        assert_eq!(error["code"], -32022, "id {id}");
        assert_eq!(error["message"], "UnsupportedProtocolVersion");
        assert_eq!(error["data"]["supported"], json!(["2026-07-28"]));
    }
}

#[test]
fn fixture_modern_results_carry_result_type_and_cache_fields() {
    let frames = stdout_frames(&run_fixture(
        &["--era", "modern"],
        &[
            request(1, "tools/list", modern(json!({}))),
            request(
                2,
                "tools/call",
                modern(json!({"name": "echo", "arguments": {"text": "hi"}})),
            ),
            request(3, "ping", modern(json!({}))),
        ],
    ));
    let list = &response(&frames, 1)["result"];
    assert_eq!(list["resultType"], "complete");
    assert_eq!(list["cacheScope"], "public");
    assert!(
        list["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .any(|tool| tool["name"] == "ask")
    );
    let call = &response(&frames, 2)["result"];
    assert_eq!(call["resultType"], "complete");
    assert!(call.get("ttlMs").is_none(), "only list results carry ttlMs");
    assert_eq!(
        response(&frames, 3)["error"]["code"],
        -32601,
        "ping was removed"
    );
}

#[test]
fn fixture_modern_mrtr_roundtrip() {
    let mut fixture = Interactive::spawn(&["--era", "modern"]);
    let first = fixture.call(&request(
        1,
        "tools/call",
        modern(json!({"name": "ask", "arguments": {}})),
    ));
    let result = &first["result"];
    assert_eq!(result["resultType"], "input_required");
    let ask = &result["inputRequests"]["name"];
    assert_eq!(ask["method"], "elicitation/create");
    assert_eq!(ask["params"]["mode"], "form");
    assert_eq!(
        ask["params"]["requestedSchema"]["required"],
        json!(["name"])
    );
    let request_state = result["requestState"].as_str().expect("requestState");
    assert!(request_state.starts_with("rs-"));

    let wrong = fixture.call(&request(
        2,
        "tools/call",
        modern(json!({
            "name": "ask",
            "arguments": {},
            "inputResponses": {"name": {"action": "accept", "content": {"name": "Ada"}}},
            "requestState": "rs-bogus",
        })),
    ));
    assert_eq!(wrong["error"]["code"], -32602);

    let retry = fixture.call(&request(
        3,
        "tools/call",
        modern(json!({
            "name": "ask",
            "arguments": {},
            "inputResponses": {"name": {"action": "accept", "content": {"name": "Ada"}}},
            "requestState": request_state,
        })),
    ));
    assert_eq!(retry["id"], 3);
    assert_eq!(retry["result"]["resultType"], "complete");
    assert_eq!(retry["result"]["content"][0]["text"], "hello Ada");
}

#[test]
fn fixture_modern_listen_acknowledges_and_notifies_after_n_calls() {
    let mut fixture = Interactive::spawn(&["--era", "modern", "--behaviour", "notify-after=2"]);
    let ack = fixture.call(&request(7, "subscriptions/listen", modern(json!({}))));
    assert_eq!(ack["method"], "notifications/subscriptions/acknowledged");
    assert_eq!(
        ack["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        7
    );

    let echo = |id| {
        request(
            id,
            "tools/call",
            modern(json!({"name": "echo", "arguments": {"text": "x"}})),
        )
    };
    assert_eq!(fixture.call(&echo(1))["id"], 1);
    assert_eq!(fixture.call(&echo(2))["id"], 2);
    let changed: Value = fixture.recv();
    assert_eq!(changed["method"], "notifications/tools/list_changed");
    assert_eq!(
        changed["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        7
    );
}

#[test]
fn fixture_legacy_rejects_discover_before_initialize() {
    let frames = stdout_frames(&run_fixture(
        &[],
        &[
            request(1, "server/discover", modern(json!({}))),
            initialize(2),
        ],
    ));
    assert_eq!(response(&frames, 1)["error"]["code"], -32601);
    assert_eq!(
        response(&frames, 2)["result"]["protocolVersion"],
        "2025-06-18"
    );
}
