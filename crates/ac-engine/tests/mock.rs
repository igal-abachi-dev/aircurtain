//! E11-EN02-T01: `MockStore` and `MockCallout`.

mod support;

use std::sync::Arc;

use ac_engine::callouts::mock::{ArgsMatch, MockCallout, MockCmd, MockRule, MockStore};
use serde_json::{Value, json};
use support::{Harness, policy};

fn harness(store: &MockStore) -> Harness {
    Harness::new(
        policy("version: 1\nservers:\n  srv:\n    tools:\n      \"*\": { allow: true }\n"),
        vec![Arc::new(MockCallout::new(store.clone()))],
    )
}

fn rule(args: ArgsMatch, text: &str) -> MockRule {
    MockRule {
        id: format!("m-{text}"),
        server: Some("srv".into()),
        tool: "query".into(),
        args_match: args,
        result: json!({"content": [{"type": "text", "text": text}]}),
        enabled: true,
    }
}

fn answer(h: &Harness, args: Value) -> Option<String> {
    let sent = h.call("query", args);
    match &sent.got {
        support::Got::Reply(reply) => {
            assert!(sent.finding("mocked").is_some());
            Some(
                reply["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            )
        }
        support::Got::Forward(_) => None,
        support::Got::Drop => panic!("dropped"),
    }
}

#[test]
fn mock_exact_args_responds() {
    let store = MockStore::new();
    store.add(rule(ArgsMatch::Exact(json!({"sql": "select 1"})), "one"));
    let h = harness(&store);
    let sent = h.call("query", json!({"sql": "select 1"}));
    let reply = sent.got.reply();
    assert_eq!(reply["id"], 7);
    assert_eq!(reply["result"]["content"][0]["text"], "one");
    assert!(sent.finding("mocked").unwrap().message.contains("m-one"));
    // Other arguments, another tool or another server: forwarded.
    assert_eq!(answer(&h, json!({"sql": "select 1", "limit": 5})), None);
    h.call("other", json!({"sql": "select 1"})).got.forwarded();
    let mut elsewhere = harness(&store);
    elsewhere.server = "db2";
    elsewhere
        .call("query", json!({"sql": "select 1"}))
        .got
        .forwarded();
}

#[test]
fn mock_subset_match() {
    let store = MockStore::new();
    store.add(rule(
        ArgsMatch::Subset(json!({"filter": {"region": "eu"}})),
        "eu",
    ));
    store.add(rule(ArgsMatch::Any, "fallback"));
    let h = harness(&store);
    assert_eq!(
        answer(
            &h,
            json!({"sql": "x", "filter": {"region": "eu", "day": 3}})
        )
        .as_deref(),
        Some("eu")
    );
    // Rules match in order; the catch-all answers the rest.
    assert_eq!(
        answer(&h, json!({"filter": {"region": "us"}})).as_deref(),
        Some("fallback")
    );
    assert_eq!(answer(&h, json!({})).as_deref(), Some("fallback"));
}

#[test]
fn mock_disabled_passes_through() {
    let store = MockStore::new();
    let id = store.add(rule(ArgsMatch::Any, "mocked"));
    let h = harness(&store);
    assert!(answer(&h, json!({})).is_some());
    // Control commands, as the endpoint receives them.
    let cmd: MockCmd = serde_json::from_value(json!({"op": "toggle", "id": id})).unwrap();
    store.apply(cmd).unwrap();
    assert_eq!(answer(&h, json!({})), None);
    store
        .apply(
            serde_json::from_value(json!({"op": "toggle", "id": "m-mocked", "enabled": true}))
                .unwrap(),
        )
        .unwrap();
    assert!(answer(&h, json!({})).is_some());
    store
        .apply(serde_json::from_value(json!({"op": "remove", "id": "m-mocked"})).unwrap())
        .unwrap();
    assert_eq!(answer(&h, json!({})), None);
    assert!(store.apply(MockCmd::Remove { id: "nope".into() }).is_err());
    // `add` from JSON: args default to any, enabled to true, the id is generated.
    let id = store
        .apply(
            serde_json::from_value(json!({"op": "add", "tool": "query",
                "args": {"exact": {"a": 1}}, "result": {"content": []}}))
            .unwrap(),
        )
        .unwrap();
    assert!(id.starts_with("mock_"));
    assert!(store.find("srv", "query", &json!({"a": 1})).is_some());
}

#[test]
fn mocks_yaml_loads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mocks.yaml");
    std::fs::write(
        &path,
        "mocks:\n  - id: weather\n    tool: get_weather\n    args: { subset: { city: Paris } }\n    result: { content: [ { type: text, text: \"18C\" } ] }\n  - tool: ping\n    result: { content: [] }\n    enabled: false\n",
    )
    .unwrap();
    let store = MockStore::load(&path).unwrap();
    let rules = store.list();
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].id, "weather");
    assert!(!rules[1].enabled);
    assert!(
        store
            .find(
                "any",
                "get_weather",
                &json!({"city": "Paris", "units": "c"})
            )
            .is_some()
    );
    std::fs::write(&path, "mocks:\n  - tool: x\n").unwrap();
    assert!(
        MockStore::load(&path)
            .unwrap_err()
            .to_string()
            .contains("mocks.yaml")
    );
}
