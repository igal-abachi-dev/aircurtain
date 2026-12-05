//! E12-EN01-T01: the lint framework and catalog sources.

use std::path::Path;

use ac_bench::{
    lint::{
        LintCtx, LintFinding, LintRule, Linter, Override, Severity, location, server_location,
        source,
    },
    tokens::Heuristic,
};
use ac_engine::catalog::ItemKind;
use serde_json::Value;

/// Flags every tool parameter without a description.
struct ParamDocs;

impl LintRule for ParamDocs {
    fn id(&self) -> &'static str {
        "TEST-001"
    }
    fn description(&self) -> &'static str {
        "parameters have descriptions"
    }
    fn default_severity(&self) -> Severity {
        Severity::Warn
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let mut out = Vec::new();
        for tool in cx.tools() {
            let Some(props) = tool
                .definition
                .pointer("/inputSchema/properties")
                .and_then(Value::as_object)
            else {
                continue;
            };
            for (name, schema) in props {
                if schema.get("description").is_none() {
                    out.push(cx.at(
                        self,
                        ItemKind::Tool,
                        &tool.key,
                        Some(&format!("/inputSchema/properties/{name}")),
                        format!("parameter {name} has no description"),
                    ));
                }
            }
        }
        out
    }
}

/// One server-wide finding counting the prompts.
struct CountPrompts;

impl LintRule for CountPrompts {
    fn id(&self) -> &'static str {
        "TEST-002"
    }
    fn description(&self) -> &'static str {
        "prompt count"
    }
    fn default_severity(&self) -> Severity {
        Severity::Info
    }
    fn check(&self, cx: &LintCtx<'_>) -> Vec<LintFinding> {
        let n = cx.catalog.items(ItemKind::Prompt).count();
        vec![cx.server_wide(self, format!("{n} prompts"))]
    }
}

fn ctx<'a>(catalog: &'a ac_engine::catalog::UpstreamCatalog) -> LintCtx<'a> {
    LintCtx {
        server: "fixture",
        catalog,
        policy: None,
        source: None,
        tokens: &Heuristic,
        ci: false,
        other_tools: &[],
    }
}

#[test]
fn lint_runs_rules_over_catalog_file() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/lint/framework.json");
    let catalog = source::from_file(&path).unwrap();
    assert_eq!(catalog.items(ItemKind::Tool).count(), 2);
    assert_eq!(catalog.items(ItemKind::Resource).count(), 1);
    let linter = Linter::new(vec![Box::new(ParamDocs), Box::new(CountPrompts)]);
    let findings = linter.run(&ctx(&catalog));
    let rules: Vec<_> = findings
        .iter()
        .map(|f| (f.rule.as_str(), f.severity))
        .collect();
    assert_eq!(
        rules,
        [
            ("TEST-002", Severity::Info),
            ("TEST-001", Severity::Warn),
            ("TEST-001", Severity::Warn),
        ],
        "{findings:#?}"
    );
    assert_eq!(findings[0].location, "mcp://fixture");
    assert_eq!(findings[0].message, "1 prompts");
    // Severity overrides, and `off`.
    let linter = Linter::new(vec![Box::new(ParamDocs), Box::new(CountPrompts)])
        .with_override("TEST-001", Override::Level(Severity::Error))
        .with_override("TEST-002", Override::Off);
    let findings = linter.run(&ctx(&catalog));
    assert_eq!(findings.len(), 2);
    assert!(findings.iter().all(|f| f.severity == Severity::Error));
    // A malformed catalog file is a clear error.
    assert!(
        source::from_json(&serde_json::json!({"tools": {}}))
            .unwrap_err()
            .contains("tools")
    );
}

#[test]
fn lint_location_format() {
    assert_eq!(
        location(
            "fixture",
            ItemKind::Tool,
            "add",
            Some("/inputSchema/properties/a")
        ),
        "mcp://fixture/tool/add#/inputSchema/properties/a"
    );
    assert_eq!(
        location("fs", ItemKind::Prompt, "greet", None),
        "mcp://fs/prompt/greet"
    );
    // Structure characters in names are percent-encoded.
    assert_eq!(
        location("fs", ItemKind::Resource, "file:///a b#c", None),
        "mcp://fs/resource/file:%2F%2F%2Fa%20b%23c"
    );
    assert_eq!(
        location("my server", ItemKind::ResourceTemplate, "x", None),
        "mcp://my%20server/resource-template/x"
    );
    assert_eq!(server_location("fixture"), "mcp://fixture");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/lint/framework.json");
    let catalog = source::from_file(&path).unwrap();
    let findings = Linter::new(vec![Box::new(ParamDocs)]).run(&ctx(&catalog));
    assert_eq!(
        findings[0].location,
        "mcp://fixture/tool/add#/inputSchema/properties/a"
    );
}
