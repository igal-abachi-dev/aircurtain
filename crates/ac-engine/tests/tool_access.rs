//! E10-EN03-T01: `ToolAccess` (plan §9.3.0, D3).

mod support;

use std::sync::Arc;

use ac_engine::{PolicyMode, policy::tool_access::ToolAccess};
use serde_json::json;
use support::{Harness, policy};

const POLICY: &str = r#"version: 1
servers:
  srv:
    tools:
      query: { allow: true }
      "q*": { allow: false }
      "query_*": { allow: true }
      drop_table: { allow: false }
    prompts: { allow: ["summarize", "report_*"] }
  open:
    tools:
      "*": { allow: true }
"#;

fn harness(text: &str) -> Harness {
    Harness::new(policy(text), vec![Arc::new(ToolAccess::new())])
}

#[test]
fn unlisted_tool_denied_in_policy_mode() {
    let h = harness(POLICY);
    assert_eq!(h.policy.mode, PolicyMode::Policy);
    let sent = h.call("send_email", json!({}));
    // The default deny style is a tool error the model can read.
    assert_eq!(sent.got.deny_code(), -1);
    assert!(
        sent.got
            .deny_message()
            .contains("tool 'send_email' is not allowed by mcp-policy.yaml (unlisted)"),
        "{:?}",
        sent.got
    );
    let finding = sent.finding("tool_not_allowed").unwrap();
    assert_eq!(finding.layer.as_str(), "policy");
    // An explicit allow: false.
    let sent = h.call("drop_table", json!({}));
    assert!(sent.got.deny_message().contains("rule 'drop_table'"));
    // rpc_error style.
    let h = harness(&POLICY.replace(
        "version: 1\n",
        "version: 1\ndefaults: { deny_style: rpc_error }\n",
    ));
    assert_eq!(h.call("send_email", json!({})).got.deny_code(), -32010);
    // Prompts: listed patterns only.
    let h = harness(POLICY);
    h.request("prompts/get", json!({"name": "report_daily"}))
        .got
        .forwarded();
    assert_eq!(
        h.request("prompts/get", json!({"name": "leak"}))
            .got
            .deny_code(),
        -32010
    );
}

#[test]
fn server_star_rule_allows_explicitly() {
    let mut h = harness(POLICY);
    h.server = "open";
    h.call("anything", json!({})).got.forwarded();
    h.call("rm_rf", json!({})).got.forwarded();
    // Prompts still need their own allowlist.
    assert_eq!(
        h.request("prompts/get", json!({"name": "p"}))
            .got
            .deny_code(),
        -32010
    );
}

#[test]
fn exact_beats_glob_beats_star() {
    let text = r#"version: 1
servers:
  srv:
    tools:
      "*": { allow: true }
      "q*": { allow: false }
      "query_*": { allow: true }
      query: { allow: true }
"#;
    let h = harness(text);
    h.call("query", json!({})).got.forwarded(); // exact
    h.call("query_rows", json!({})).got.forwarded(); // longest glob (query_* over q*)
    assert_eq!(h.call("quit", json!({})).got.deny_code(), -1); // glob q*
    h.call("list", json!({})).got.forwarded(); // star
}

#[test]
fn server_without_entry_denies_all() {
    let mut h = harness(POLICY);
    h.server = "unknown";
    let first = h.call("query", json!({}));
    assert!(
        first
            .got
            .deny_message()
            .contains("server 'unknown' has no entry")
    );
    let warning = first.finding("AC-P002").expect("warned");
    assert!(warning.message.contains("policy scaffold --server unknown"));
    // Warned once per server.
    let second = h.call("other", json!({}));
    assert_eq!(second.got.deny_code(), -1);
    assert!(second.finding("AC-P002").is_none());
}

#[test]
fn new_tool_tomorrow_is_denied() {
    // Plan §9.3.0: today the server has query and drop_table; tomorrow an update adds
    // export_all. Nothing in the policy mentions it, so it is denied without an edit.
    let h = harness(POLICY);
    h.call("query", json!({"sql": "select 1"})).got.forwarded();
    let tomorrow = h.call("export_all", json!({}));
    assert!(tomorrow.got.deny_message().contains("(unlisted)"));
    // Dev mode enforces nothing.
    let dev = Harness::new(
        Arc::new(ac_engine::CompiledPolicy::dev()),
        vec![Arc::new(ToolAccess::new())],
    );
    dev.call("export_all", json!({})).got.forwarded();
}
