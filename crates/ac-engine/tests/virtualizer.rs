//! E10-EN03-T04: `CatalogVirtualizer`.

mod support;

use std::sync::Arc;

use ac_engine::{
    catalog::{BlockReason, ItemKind},
    floor::{CallTargetGuard, CatalogCommit},
    policy::virtualizer::CatalogVirtualizer,
};
use ac_proto::Method;
use serde_json::{Value, json};
use support::{Harness, policy, tool};

const POLICY: &str = r#"version: 1
servers:
  srv:
    tools:
      query:
        params:
          tenant_id: { lock: acme, hide: true }
          region: { lock: eu }
      echo: { allow: true }
      "admin_*": { allow: false }
      broken:
        params:
          secret: { lock: x }
    prompts: { allow: ["summarize"] }
    resources: { allow_uris: ["file:///docs/*"] }
"#;

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "sql": {"type": "string"},
            "tenant_id": {"type": "string"},
            "region": {"type": "string"}
        },
        "required": ["sql", "tenant_id"]
    })
}

fn tools() -> Vec<Value> {
    vec![
        tool("query", schema()),
        tool("echo", json!({"type": "object"})),
        tool("admin_reset", json!({"type": "object"})),
        tool("export_all", json!({"type": "object"})),
        tool(
            "broken",
            json!({"type": "object", "properties": {"secret": {"$ref": "#/$defs/s"}}}),
        ),
    ]
}

fn harness() -> Harness {
    Harness::new(
        policy(POLICY),
        vec![
            Arc::new(CallTargetGuard),
            Arc::new(CatalogVirtualizer::new()),
            Arc::new(CatalogCommit),
        ],
    )
}

fn names(result: &Value, field: &str, key: &str) -> Vec<String> {
    result[field]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t[key].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn virtualizer_hides_unlisted_tools() {
    let h = harness();
    let sent = h.result(Method::ToolsList, json!({"tools": tools()}));
    let result = &sent.got.forwarded()["result"];
    assert_eq!(names(result, "tools", "name"), ["query", "echo"]);
    // The unenforceable lock is reported; the plainly unlisted ones are just hidden.
    assert!(sent.finding("lock_unenforceable").is_some());
    // Prompts and resources too.
    let sent = h.result(
        Method::PromptsList,
        json!({"prompts": [{"name": "summarize"}, {"name": "leak_env"}]}),
    );
    assert_eq!(
        names(&sent.got.forwarded()["result"], "prompts", "name"),
        ["summarize"]
    );
    let sent = h.result(
        Method::ResourcesList,
        json!({"resources": [{"uri": "file:///docs/a.md", "name": "a"}, {"uri": "file:///etc/passwd", "name": "p"}]}),
    );
    assert_eq!(
        names(&sent.got.forwarded()["result"], "resources", "uri"),
        ["file:///docs/a.md"]
    );
}

#[test]
fn virtualizer_strips_hidden_param_and_required() {
    let h = harness();
    let sent = h.result(Method::ToolsList, json!({"tools": tools()}));
    let query = &sent.got.forwarded()["result"]["tools"][0];
    let schema = &query["inputSchema"];
    assert!(schema["properties"].get("tenant_id").is_none(), "{schema}");
    assert_eq!(schema["required"], json!(["sql"]));
    // The stored upstream truth keeps the real schema (ParamLock needs it).
    let catalog = h.catalog.read();
    let upstream = catalog.upstream.get(ItemKind::Tool, "query").unwrap();
    assert!(upstream.definition["inputSchema"]["properties"]["tenant_id"].is_object());
}

#[test]
fn virtualizer_const_readonly_when_not_hidden() {
    let h = harness();
    let sent = h.result(Method::ToolsList, json!({"tools": tools()}));
    let region = &sent.got.forwarded()["result"]["tools"][0]["inputSchema"]["properties"]["region"];
    assert_eq!(region["const"], "eu");
    assert_eq!(region["readOnly"], true);
    assert_eq!(region["type"], "string");
}

#[test]
fn virtualizer_sets_cache_scope_private_modern() {
    let h = harness().modern();
    let sent = h.result(
        Method::ToolsList,
        json!({"tools": [tool("echo", json!({"type": "object"}))]}),
    );
    assert_eq!(sent.got.forwarded()["result"]["cacheScope"], "private");
    // Legacy results have no cacheScope; an unchanged legacy list passes untouched.
    let h = harness();
    let sent = h.result(
        Method::ToolsList,
        json!({"tools": [tool("echo", json!({"type": "object"}))]}),
    );
    assert!(sent.got.forwarded()["result"].get("cacheScope").is_none());
    assert!(sent.finding("catalog_virtualizer").is_none(), "not mutated");
}

#[test]
fn virtualized_catalog_is_call_target_allowlist() {
    let h = harness();
    h.result(Method::ToolsList, json!({"tools": tools()}));
    {
        let catalog = h.catalog.read();
        assert_eq!(
            catalog
                .virtual_
                .blocked
                .get(&(ItemKind::Tool, "export_all".to_owned())),
            Some(&BlockReason::Hidden)
        );
    }
    h.call("echo", json!({})).got.forwarded();
    for hidden in ["export_all", "admin_reset", "broken"] {
        let sent = h.call(hidden, json!({}));
        assert_eq!(sent.got.deny_code(), -32010, "{hidden}");
        assert!(sent.finding("call_target_hidden").is_some(), "{hidden}");
    }
    // A reload that allows export_all un-hides it at the next listing.
    let mut h2 = Harness::new(
        policy(&POLICY.replace(
            "      echo: { allow: true }\n",
            "      echo: { allow: true }\n      export_all: { allow: true }\n",
        )),
        vec![
            Arc::new(CallTargetGuard),
            Arc::new(CatalogVirtualizer::new()),
            Arc::new(CatalogCommit),
        ],
    );
    h2.catalog = h.catalog.clone();
    h2.result(Method::ToolsList, json!({"tools": tools()}));
    h2.call("export_all", json!({})).got.forwarded();
}
