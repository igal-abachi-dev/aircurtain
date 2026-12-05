//! E10-EN03-T03: `ParamLock` (plan §9.3.2, threat model #8 #9 #11).

mod support;

use std::sync::Arc;

use ac_engine::{
    Severity,
    policy::{
        param_lock::{ParamLock, analyze, fold},
        tool_access::ToolAccess,
    },
};
use serde_json::{Value, json};
use support::{Harness, policy, tool};

fn query_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "sql": {"type": "string"},
            "tenant_id": {"type": "string"},
            "limit": {"type": "integer"},
            "filter": {"type": "object", "properties": {"region": {"type": "string"}}}
        },
        "required": ["sql", "tenant_id"]
    })
}

fn harness(params: &str, strict: bool) -> Harness {
    let text = format!(
        "version: 1\nservers:\n  srv:\n    tools:\n      query:\n        strict_args: {strict}\n        params:\n{params}"
    );
    let h = Harness::new(
        policy(&text),
        vec![Arc::new(ToolAccess::new()), Arc::new(ParamLock::new())],
    );
    h.list_tools(&[tool("query", query_schema())]);
    h
}

const HIDDEN: &str = "          tenant_id: { lock: acme, hide: true }\n";

#[test]
fn locked_value_injected_when_hidden() {
    let h = harness(HIDDEN, false);
    let sent = h.call("query", json!({"sql": "select 1"}));
    let body = sent.got.forwarded();
    assert_eq!(body["params"]["arguments"]["tenant_id"], "acme", "{body}");
    assert_eq!(body["params"]["arguments"]["sql"], "select 1");
    assert_eq!(body["params"]["name"], "query");
    assert_eq!(body["id"], 7);
    // Typed values and nested pointers.
    let h = harness(
        "          limit: { lock: \"50\" }\n          /filter/region: { lock: eu, hide: true }\n",
        false,
    );
    let body = h.call("query", json!({"sql": "x"})).got.forwarded().clone();
    assert_eq!(body["params"]["arguments"]["limit"], 50);
    assert_eq!(body["params"]["arguments"]["filter"]["region"], "eu");
}

#[test]
fn override_deny_by_default_when_hidden() {
    let h = harness(HIDDEN, false);
    let sent = h.call("query", json!({"sql": "x", "tenant_id": "other-tenant"}));
    assert_eq!(sent.got.deny_code(), -1);
    assert!(
        sent.got
            .deny_message()
            .contains("parameter 'tenant_id' is locked by policy")
    );
    assert!(sent.finding("param_override").is_some());
    // Even the locked value itself: a hidden parameter must not be sent.
    let sent = h.call("query", json!({"sql": "x", "tenant_id": "acme"}));
    assert_eq!(sent.got.deny_code(), -1);
}

#[test]
fn override_overwrite_records_finding() {
    let h = harness(
        "          tenant_id: { lock: acme, hide: true, on_override: overwrite }\n",
        false,
    );
    let sent = h.call("query", json!({"sql": "x", "tenant_id": "other-tenant"}));
    assert_eq!(
        sent.got.forwarded()["params"]["arguments"]["tenant_id"],
        "acme"
    );
    let finding = sent.finding("param_override_overwritten").unwrap();
    assert_eq!(finding.severity, Severity::Medium);
    // Visible locks default to overwrite.
    let h = harness("          tenant_id: { lock: acme }\n", false);
    let sent = h.call("query", json!({"sql": "x", "tenant_id": "zzz"}));
    assert_eq!(
        sent.got.forwarded()["params"]["arguments"]["tenant_id"],
        "acme"
    );
}

#[test]
fn variant_key_override_denied() {
    let h = harness(HIDDEN, false);
    for key in [
        "Tenant_ID",
        "tenant\u{200b}_id",
        "\u{ff54}\u{ff45}\u{ff4e}\u{ff41}\u{ff4e}\u{ff54}_\u{ff49}\u{ff44}",
        "TENANT_ID\u{e0041}",
    ] {
        assert_eq!(fold(key), "tenant_id", "{key:?}");
        let mut args = json!({"sql": "x"});
        args[key] = json!("evil");
        let sent = h.call("query", args);
        assert_eq!(sent.got.deny_code(), -1, "{key:?}");
        assert!(
            sent.got
                .deny_message()
                .contains("parameter override attempt"),
            "{key:?}: {}",
            sent.got.deny_message()
        );
    }
    // Nested levels are scanned too.
    let h = harness(
        "          /filter/region: { lock: eu, hide: true }\n",
        false,
    );
    let sent = h.call("query", json!({"sql": "x", "filter": {"Region": "us"}}));
    assert_eq!(sent.got.deny_code(), -1);
    let sent = h.call("query", json!({"sql": "x", "FILTER": {"region": "us"}}));
    assert_eq!(sent.got.deny_code(), -1);
}

#[test]
fn lock_unenforceable_hides_tool() {
    let text = "version: 1\nservers:\n  srv:\n    tools:\n      query:\n        params:\n          tenant_id: { lock: acme, hide: true }\n";
    let pol = policy(text);
    let rule = pol.allowed_rule("srv", "query").unwrap();
    // The parameter sits behind $ref: not a plain properties chain.
    let behind_ref = tool(
        "query",
        json!({"type": "object", "properties": {"tenant_id": {"$ref": "#/$defs/t"}},
               "$defs": {"t": {"type": "string"}}}),
    );
    let why = analyze(rule, &behind_ref).unwrap_err();
    assert!(why.reason.contains("$ref"), "{}", why.reason);
    let via_all_of = tool(
        "query",
        json!({"allOf": [{"type": "object", "properties": {"tenant_id": {"type": "string"}}}]}),
    );
    assert!(
        analyze(rule, &via_all_of)
            .unwrap_err()
            .reason
            .contains("allOf")
    );
    let missing = tool("query", json!({"type": "object", "properties": {}}));
    assert!(analyze(rule, &missing).is_err());
    let wrong_type = tool(
        "query",
        json!({"type": "object", "properties": {"tenant_id": {"type": "integer"}}}),
    );
    assert!(
        analyze(rule, &wrong_type)
            .unwrap_err()
            .reason
            .contains("type")
    );
    // A call to such a tool is denied with a High finding.
    let h = Harness::new(pol.clone(), vec![Arc::new(ParamLock::new())]);
    h.list_tools(&[behind_ref]);
    let sent = h.call("query", json!({}));
    assert_eq!(sent.got.deny_code(), -1);
    let finding = sent.finding("lock_unenforceable").unwrap();
    assert_eq!(finding.severity, Severity::High);
}

#[test]
fn strict_args_blocks_extra_params() {
    let h = harness(HIDDEN, true);
    h.call("query", json!({"sql": "x"})).got.forwarded();
    let sent = h.call("query", json!({"sql": "x", "smuggled": "y"}));
    assert_eq!(sent.got.deny_code(), -1);
    assert!(sent.got.deny_message().contains("strict_args"));
    // Wrong types fail too.
    let sent = h.call("query", json!({"sql": 5}));
    assert_eq!(sent.got.deny_code(), -1);
}
