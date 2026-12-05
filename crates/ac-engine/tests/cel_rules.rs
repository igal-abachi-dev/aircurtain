//! E10-EN03-T02: `CelRules`.

mod support;

use std::sync::Arc;

use ac_engine::{
    Severity,
    policy::{cel_rules::CelRules, tool_access::ToolAccess},
};
use serde_json::json;
use support::{Harness, policy};

const POLICY: &str = r#"version: 1
env_allow: [TENANT]
context:
  region: eu
servers:
  srv:
    tools:
      query:
        allow: true
        when:
          - id: read-only-sql
            rule: 'sql_read_only(args.sql, "postgres")'
            message: "only read-only SQL is allowed"
          - id: row-cap
            rule: "!has(args.limit) || args.limit <= 1000"
      broken:
        when:
          - id: needs-missing
            rule: "args.missing <= 5"
      scoped:
        when:
          - id: tenant-and-era
            rule: 'env.TENANT == "acme" && ctx.region == "eu" && era == "legacy" && server.name == "srv" && client.name == "test-host" && tool.name == "scoped"'
"#;

fn harness() -> Harness {
    Harness::new(
        policy(POLICY),
        vec![
            Arc::new(ToolAccess::new()),
            Arc::new(CelRules::with_env(Arc::new(|name| {
                (name == "TENANT").then(|| "acme".to_owned())
            }))),
        ],
    )
}

#[test]
fn read_only_sql_rule_blocks_delete() {
    let h = harness();
    h.call("query", json!({"sql": "SELECT * FROM users"}))
        .got
        .forwarded();
    let sent = h.call("query", json!({"sql": "DELETE FROM users"}));
    assert_eq!(sent.got.deny_code(), -1);
    assert_eq!(sent.got.deny_message(), "only read-only SQL is allowed");
    let finding = sent
        .finding("read-only-sql")
        .expect("rule id is the finding rule");
    assert_eq!(finding.layer.as_str(), "policy");
    // A write hidden in a CTE.
    let cte = h.call(
        "query",
        json!({"sql": "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d"}),
    );
    assert_eq!(cte.got.deny_code(), -1);
}

#[test]
fn row_cap_rule() {
    let h = harness();
    h.call("query", json!({"sql": "SELECT 1", "limit": 1000}))
        .got
        .forwarded();
    h.call("query", json!({"sql": "SELECT 1"})).got.forwarded();
    let sent = h.call("query", json!({"sql": "SELECT 1", "limit": 5000}));
    assert_eq!(sent.got.deny_message(), "rule row-cap failed");
    assert!(sent.finding("row-cap").is_some());
    // Every variable the plan lists is visible to rules.
    h.call("scoped", json!({})).got.forwarded();
}

#[test]
fn cel_error_fails_closed() {
    let h = harness();
    let sent = h.call("broken", json!({"present": 1}));
    assert_eq!(sent.got.deny_code(), -1);
    assert!(sent.got.deny_message().contains("could not be evaluated"));
    let error = sent.finding("cel_error").expect("cel_error finding");
    assert_eq!(error.severity, Severity::High);
    assert!(error.message.contains("needs-missing"), "{}", error.message);
    // A non-string where sql_read_only wants one is an error too, not an allow.
    let sent = h.call("query", json!({"sql": 42}));
    assert_eq!(sent.got.deny_code(), -1);
    assert!(sent.finding("cel_error").is_some());
}
