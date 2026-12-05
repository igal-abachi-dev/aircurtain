//! E09-EN02-T05: `CallTargetGuard` over the virtual catalog (policy and lock), and
//! `resources/read` URIs.

mod support;

use std::sync::Arc;

use ac_engine::{
    PolicyMode,
    catalog::{BlockReason, ItemKind},
    floor::{CallTargetGuard, CatalogCommit, call_target::template_matches},
    policy::virtualizer::CatalogVirtualizer,
};
use ac_proto::Method;
use serde_json::json;
use support::{Harness, policy, tool, with_mode};

const POLICY: &str = r#"version: 1
servers:
  srv:
    tools:
      echo: { allow: true }
      send_email: { allow: true }
    resources: { allow_uris: ["file:///docs/*", "db://*/schema/*"] }
"#;

fn harness_for(policy: Arc<ac_engine::CompiledPolicy>) -> Harness {
    let h = Harness::new(
        policy,
        vec![
            Arc::new(CallTargetGuard),
            Arc::new(CatalogVirtualizer::new()),
            Arc::new(CatalogCommit),
        ],
    );
    let schema = json!({"type": "object"});
    h.result(
        Method::ToolsList,
        json!({"tools": [tool("echo", schema.clone()), tool("send_email", schema.clone()), tool("secret", schema)]}),
    );
    h.result(
        Method::ResourcesList,
        json!({"resources": [
            {"uri": "file:///docs/a.md", "name": "a"},
            {"uri": "file:///etc/passwd", "name": "p"}
        ]}),
    );
    h.result(
        Method::ResourceTemplatesList,
        json!({"resourceTemplates": [{"uriTemplate": "file:///docs/{name}", "name": "docs"}]}),
    );
    h
}

#[test]
fn hidden_tool_call_denied_32010() {
    let h = harness_for(policy(POLICY));
    let sent = h.call("secret", json!({}));
    assert_eq!(sent.got.deny_code(), -32010);
    assert!(
        sent.got
            .deny_message()
            .contains("hidden by mcp-policy.yaml"),
        "{}",
        sent.got.deny_message()
    );
    // A listed, allowed tool goes through.
    h.call("echo", json!({})).got.forwarded();
}

#[test]
fn rugpulled_tool_call_denied_32011() {
    let h = harness_for(policy(POLICY));
    h.catalog.write().block(
        ItemKind::Tool,
        "send_email",
        BlockReason::LockMismatch {
            fields_changed: vec!["description".into()],
        },
    );
    let sent = h.call("send_email", json!({}));
    assert_eq!(sent.got.deny_code(), -32011, "{:?}", sent.got);
}

#[test]
fn resource_read_unlisted_uri_denied_in_policy_mode() {
    let h = harness_for(policy(POLICY));
    let read = |uri: &str| h.request("resources/read", json!({"uri": uri}));
    // Listed and allowed; a URI matching a listed template; an unlisted URI policy allows.
    read("file:///docs/a.md").got.forwarded();
    read("file:///docs/b.md").got.forwarded();
    read("db://prod/schema/users").got.forwarded();
    // Listed but hidden by policy.
    let hidden = read("file:///etc/passwd");
    assert_eq!(hidden.got.reply()["error"]["code"], -32010);
    // Neither listed nor allowed.
    let denied = read("db://prod/data/users");
    assert_eq!(denied.got.reply()["error"]["code"], -32010);
    assert!(denied.finding("resource_uri_not_allowed").is_some());
    // A template variable doesn't span path segments.
    assert!(!template_matches("file:///docs/{name}", "file:///docs/a/b"));
    assert!(template_matches(
        "file:///{dir}/{name}.md",
        "file:///docs/a.md"
    ));

    // Dev mode allows with a finding; monitor mode allows with a would-deny finding.
    let dev = harness_for(Arc::new(ac_engine::CompiledPolicy::dev()));
    let sent = dev.request("resources/read", json!({"uri": "db://prod/data/users"}));
    sent.got.forwarded();
    assert!(sent.finding("resource_uri_not_allowed").is_some());
    let monitor = harness_for(with_mode(POLICY, PolicyMode::Monitor));
    let sent = monitor.request("resources/read", json!({"uri": "db://prod/data/users"}));
    sent.got.forwarded();
    let finding = sent.finding("resource_uri_not_allowed").unwrap();
    assert_eq!(finding.action, ac_engine::Action::WouldDeny);
}
