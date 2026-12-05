//! E10-EN04-T02: `aircurtain policy explain`.

mod support;

use serde_json::Value;
use support::{Sandbox, stderr, stdout};

const POLICY: &str = "version: 1
servers:
  db:
    tools:
      query:
        params:
          tenant_id: { lock: acme, hide: true }
      export: { allow: false }
";

const CATALOG: &str = r#"{"tools": [
  {"name": "query", "description": "Run SQL", "inputSchema": {"type": "object",
    "properties": {"sql": {"type": "string"}, "tenant_id": {"type": "string"}},
    "required": ["sql", "tenant_id"]}},
  {"name": "export", "description": "Export everything", "inputSchema": {"type": "object"}},
  {"name": "drop_db", "description": "Drop it", "inputSchema": {"type": "object"}}
]}"#;

fn sandbox() -> Sandbox {
    let sandbox = Sandbox::new();
    sandbox.write("project/mcp-policy.yaml", POLICY);
    sandbox.write("project/catalog.json", CATALOG);
    sandbox
}

#[test]
fn explain_shows_deny_rule_and_stage() {
    let sandbox = sandbox();
    let output = sandbox.run(&[
        "policy",
        "explain",
        "--server",
        "db",
        "--tool",
        "drop_db",
        "--catalog",
        "catalog.json",
    ]);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    // The tool isn't in the policy: hidden, so the floor's call-target guard denies it.
    let deny = out
        .lines()
        .find(|l| l.contains(" deny "))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(deny.trim_start().starts_with("floor"), "{deny}");
    assert!(deny.contains("call_target_guard"), "{deny}");
    assert!(deny.contains("[call_target_hidden]"), "{deny}");
    assert!(
        out.contains("result: denied: drop_db is hidden by mcp-policy.yaml"),
        "{out}"
    );
    // An explicitly denied tool, as JSON.
    let output = sandbox.run(&[
        "policy",
        "explain",
        "--server",
        "db",
        "--tool",
        "export",
        "--catalog",
        "catalog.json",
        "--json",
    ]);
    let body: Value = serde_json::from_str(&stdout(&output)).unwrap();
    let deny = body["steps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["verdict"] == "deny")
        .unwrap();
    assert_eq!(deny["rule"], "call_target_hidden");
    assert_eq!(deny["stage"], "floor_pre");
    assert_eq!(body["final"]["outcome"], "answered");
    assert_eq!(body["visible_tools"], serde_json::json!(["query"]));
}

#[test]
fn explain_shows_param_lock_mutation() {
    let sandbox = sandbox();
    let output = sandbox.run(&[
        "policy",
        "explain",
        "--server",
        "db",
        "--tool",
        "query",
        "--args",
        r#"{"sql": "select 1"}"#,
        "--catalog",
        "catalog.json",
    ]);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    let lock = out
        .lines()
        .find(|l| l.contains("param_lock"))
        .unwrap_or_else(|| panic!("{out}"));
    assert!(lock.trim_start().starts_with("policy"), "{lock}");
    assert!(lock.contains("mutate"), "{lock}");
    assert!(out.contains("result: forwarded to the server"), "{out}");
    assert!(out.contains(r#""tenant_id":"acme""#), "{out}");
    // An override attempt is denied by the same interceptor.
    let output = sandbox.run(&[
        "policy",
        "explain",
        "--server",
        "db",
        "--tool",
        "query",
        "--args",
        r#"{"sql": "select 1", "Tenant_ID": "other"}"#,
        "--catalog",
        "catalog.json",
    ]);
    let out = stdout(&output);
    assert!(
        out.lines()
            .any(|l| l.contains("param_lock") && l.contains(" deny ")),
        "{out}"
    );
    // No catalog and no database: a usage error.
    let output = sandbox.run(&["policy", "explain", "--server", "db", "--tool", "query"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--catalog"));
}
