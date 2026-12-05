//! E10-EN03-T07: monitor mode (plan §4.4 rule 5, §9.3.0): the policy layer never
//! changes traffic, it records what it would have done; the floor still blocks.

mod support;

use std::sync::Arc;

use ac_engine::{
    Action, Interceptor, PolicyMode,
    catalog::{BlockReason, ItemKind},
    floor::{AskCorrelation, AskLedger, AskRecorder, CallTargetGuard, CatalogCommit, EgressGuard},
    policy::{
        capability_filter::CapabilityFilter, cel_rules::CelRules, param_lock::ParamLock,
        roots_filter::RootsFilter, server_ask::ServerAskPolicy, tool_access::ToolAccess,
        virtualizer::CatalogVirtualizer,
    },
};
use ac_proto::Method;
use serde_json::{Value, json};
use support::{Harness, Sent, policy, tool};

const POLICY: &str = r#"version: 1
mode: monitor
servers:
  srv:
    tools:
      query:
        when:
          - id: read-only
            rule: 'sql_read_only(args.sql, "postgres")'
        params:
          tenant_id: { lock: acme, hide: true }
        strict_args: true
      fetch: { allow: true }
    prompts: { allow: [] }
    client_features:
      sampling: deny
      elicitation: { url: deny }
"#;

fn interceptors(ledger: &Arc<AskLedger>) -> Vec<Arc<dyn Interceptor>> {
    vec![
        // Floor.
        Arc::new(AskCorrelation::new(ledger.clone())),
        Arc::new(CallTargetGuard),
        Arc::new(EgressGuard::default()),
        Arc::new(CatalogCommit),
        Arc::new(AskRecorder::new(ledger.clone())),
        // Policy.
        Arc::new(ToolAccess::new()),
        Arc::new(CelRules::new()),
        Arc::new(ParamLock::new()),
        Arc::new(CatalogVirtualizer::new()),
        Arc::new(CapabilityFilter::new()),
        Arc::new(ServerAskPolicy::new()),
        Arc::new(RootsFilter::new()),
    ]
}

fn harness() -> Harness {
    let h = Harness::new(policy(POLICY), interceptors(&AskLedger::new()));
    assert_eq!(h.policy.mode, PolicyMode::Monitor);
    h.list_tools(&[
        tool(
            "query",
            json!({"type": "object",
                   "properties": {"sql": {"type": "string"}, "tenant_id": {"type": "string"}}}),
        ),
        tool(
            "fetch",
            json!({"type": "object", "properties": {"url": {"type": "string"}}}),
        ),
        tool("export_all", json!({"type": "object"})),
    ]);
    h
}

/// Forwarded byte-for-byte as sent, with a would-deny finding.
fn unchanged(sent: &Sent, body: &Value, rule: &str) {
    assert_eq!(
        sent.got.forwarded(),
        body,
        "{rule}: rewritten in monitor mode"
    );
    let finding = sent
        .findings
        .iter()
        .find(|f| f.action == Action::WouldDeny && f.rule.as_str() == rule)
        .unwrap_or_else(|| panic!("no would-deny {rule}: {:?}", sent.findings));
    assert_eq!(finding.layer.as_str(), "policy");
    assert!(
        !sent.findings.iter().any(|f| f.action == Action::Denied),
        "{rule}: {:?}",
        sent.findings
    );
}

fn call_body(name: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
           "params": {"name": name, "arguments": args}})
}

#[test]
fn monitor_mode_never_blocks_policy() {
    let h = harness();
    // ToolAccess: a tool the policy doesn't list.
    let args = json!({});
    unchanged(
        &h.call("export_all", args.clone()),
        &call_body("export_all", args),
        "tool_not_allowed",
    );
    // CelRules: a failing rule.
    let args = json!({"sql": "DROP TABLE users"});
    unchanged(
        &h.call("query", args.clone()),
        &call_body("query", args),
        "read-only",
    );
    // ParamLock: an override of a hidden lock...
    let args = json!({"sql": "select 1", "tenant_id": "evil"});
    unchanged(
        &h.call("query", args.clone()),
        &call_body("query", args),
        "param_override",
    );
    // ...and the injection of the locked value (a rewrite) is not done either.
    let args = json!({"sql": "select 1"});
    unchanged(
        &h.call("query", args.clone()),
        &call_body("query", args),
        "param_lock",
    );
    // CapabilityFilter.
    let params = json!({"protocolVersion": "2025-11-25", "capabilities": {"sampling": {}}});
    let body = json!({"jsonrpc": "2.0", "id": 7, "method": "initialize", "params": params});
    unchanged(&h.request("initialize", params), &body, "capability_filter");
    // ServerAskPolicy, legacy and MRTR.
    let params = json!({"messages": [], "maxTokens": 10});
    let body =
        json!({"jsonrpc": "2.0", "id": "a1", "method": "sampling/createMessage", "params": params});
    unchanged(
        &h.ask("sampling/createMessage", params),
        &body,
        "sampling_denied",
    );
    let result = json!({"resultType": "input_required", "requestState": "s",
        "inputRequests": {"s1": {"method": "sampling/createMessage", "params": {"messages": [], "maxTokens": 10}}}});
    let body = json!({"jsonrpc": "2.0", "id": 7, "result": result});
    let sent = h.result_for(
        Method::ToolsCall,
        &json!({"name": "fetch", "arguments": {}}),
        result,
    );
    unchanged(&sent, &body, "server_ask_policy");
    // RootsFilter (no roots exposed to srv).
    let result = json!({"roots": [{"uri": "file:///etc"}]});
    let body = json!({"jsonrpc": "2.0", "id": "a1", "result": result});
    unchanged(&h.answer(Method::RootsList, result), &body, "roots_filter");
    // CatalogVirtualizer: a listing with hidden items passes whole.
    let result = json!({"tools": [tool("export_all", json!({"type": "object"}))]});
    let body = json!({"jsonrpc": "2.0", "id": 7, "result": result});
    unchanged(
        &h.result(Method::ToolsList, result),
        &body,
        "catalog_would_hide",
    );
    let result = json!({"prompts": [{"name": "leak"}]});
    let body = json!({"jsonrpc": "2.0", "id": 7, "result": result});
    unchanged(
        &h.result(Method::PromptsList, result),
        &body,
        "catalog_would_hide",
    );
    // ...and the item stays callable (still a would-deny on the call).
    let catalog = h.catalog.read();
    assert!(
        !catalog
            .virtual_
            .blocked
            .contains_key(&(ItemKind::Tool, "export_all".to_owned()))
    );
}

#[test]
fn monitor_mode_floor_still_blocks() {
    let h = harness();
    // SSRF (EgressGuard).
    let sent = h.call("fetch", json!({"url": "http://169.254.169.254/latest"}));
    assert_eq!(sent.got.deny_code(), -32015, "{:?}", sent.got);
    // A lock mismatch (the floor withholds the item).
    h.catalog.write().block(
        ItemKind::Tool,
        "fetch",
        BlockReason::LockMismatch {
            fields_changed: vec!["description".to_owned()],
        },
    );
    let sent = h.call("fetch", json!({"url": "https://example.com"}));
    assert_eq!(sent.got.deny_code(), -32011, "{:?}", sent.got);
    assert!(sent.findings.iter().any(|f| f.action == Action::Denied));
    // MRTR tampering.
    let params = json!({"name": "query", "arguments": {"sql": "select 1"},
        "inputResponses": {"x": {}}, "requestState": "forged"});
    let sent = h.request("tools/call", params);
    assert!(sent.finding("mrtr_tamper").is_some());
    assert!(matches!(sent.got, support::Got::Reply(_)), "{:?}", sent.got);
}
