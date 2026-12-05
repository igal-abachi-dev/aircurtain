//! E10-EN03-T05: `CapabilityFilter` (legacy `initialize`, modern `_meta`).

mod support;

use std::sync::Arc;

use ac_engine::policy::capability_filter::{CapabilityFilter, META_CAPS};
use serde_json::{Value, json};
use support::{Harness, policy};

const POLICY: &str = r#"version: 1
servers:
  srv:
    tools: { "*": { allow: true } }
    client_features:
      sampling: deny
      elicitation: { form: allow, url: deny }
      roots: { expose: ["${workspace}"] }
  open:
    tools: { "*": { allow: true } }
    client_features:
      sampling: { max_tokens: 500 }
      elicitation: { url: { allow_hosts: ["auth.example.com"] } }
"#;

fn caps() -> Value {
    json!({
        "sampling": {},
        "elicitation": {"form": {}, "url": {}},
        "roots": {"listChanged": true},
        "experimental": {"x": {}}
    })
}

fn harness() -> Harness {
    Harness::new(policy(POLICY), vec![Arc::new(CapabilityFilter::new())])
}

#[test]
fn legacy_initialize_capabilities_filtered() {
    let h = harness();
    let sent = h.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": caps(),
               "clientInfo": {"name": "host", "version": "1"}}),
    );
    let filtered = &sent.got.forwarded()["params"]["capabilities"];
    assert!(filtered.get("sampling").is_none(), "{filtered}");
    assert_eq!(filtered["elicitation"], json!({"form": {}}));
    assert_eq!(filtered["roots"], json!({"listChanged": true}));
    assert_eq!(filtered["experimental"], json!({"x": {}}));
    assert_eq!(sent.got.forwarded()["params"]["clientInfo"]["name"], "host");

    // Another server's rules: capped sampling stays, URL elicitation stays (hosts are
    // checked per ask), roots go (nothing exposed).
    let mut h = harness();
    h.server = "open";
    let sent = h.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": caps()}),
    );
    let filtered = &sent.got.forwarded()["params"]["capabilities"];
    assert_eq!(filtered["sampling"], json!({}));
    assert_eq!(filtered["elicitation"], json!({"form": {}, "url": {}}));
    assert!(filtered.get("roots").is_none());

    // No entry: none of the three.
    let mut h = harness();
    h.server = "stranger";
    let sent = h.request(
        "initialize",
        json!({"protocolVersion": "2025-11-25", "capabilities": caps()}),
    );
    assert_eq!(
        sent.got.forwarded()["params"]["capabilities"],
        json!({"experimental": {"x": {}}})
    );
}

#[test]
fn modern_meta_capabilities_filtered_every_request() {
    let h = harness().modern();
    for (method, extra) in [
        ("tools/list", json!({})),
        ("tools/call", json!({"name": "q", "arguments": {}})),
        ("server/discover", json!({})),
    ] {
        let mut params = extra.clone();
        params["_meta"] = json!({META_CAPS: caps(), "other": 1});
        let sent = h.request(method, params);
        let meta = &sent.got.forwarded()["params"]["_meta"];
        let filtered = &meta[META_CAPS];
        assert!(filtered.get("sampling").is_none(), "{method}: {filtered}");
        assert_eq!(filtered["elicitation"], json!({"form": {}}), "{method}");
        assert_eq!(meta["other"], 1);
        if method == "tools/call" {
            assert_eq!(sent.got.forwarded()["params"]["name"], "q");
        }
    }
    // Already compliant: forwarded untouched (no mutation finding).
    let sent = h.request("tools/list", json!({"_meta": {META_CAPS: {"roots": {}}}}));
    assert!(sent.finding("capability_filter").is_none());
}
