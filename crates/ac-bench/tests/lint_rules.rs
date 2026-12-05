//! E12-EN01-T02: AC-L001 … AC-L012, each with a positive and a negative case from
//! testdata/lint/<rule>.json.
#![allow(non_snake_case, reason = "test names follow the rule ids")]

use std::path::Path;

use ac_bench::{
    lint::{LintCtx, LintFinding, Linter, Severity, rules, source},
    tokens::Heuristic,
};
use ac_engine::catalog::UpstreamCatalog;
use serde_json::json;

fn fixture(name: &str) -> UpstreamCatalog {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("testdata/lint/{name}.json"));
    source::from_file(&path).unwrap()
}

fn run_on(rule: &str, catalog: &UpstreamCatalog) -> Vec<LintFinding> {
    let cx = LintCtx {
        server: "srv",
        catalog,
        policy: None,
        source: None,
        tokens: &Heuristic,
        ci: false,
        other_tools: &[],
    };
    Linter::new(vec![rules::by_id(rule).unwrap()]).run(&cx)
}

fn run(rule: &str) -> Vec<LintFinding> {
    run_on(rule, &fixture(rule.trim_start_matches("AC-")))
}

/// The tool names flagged (the location's last segment, without a pointer).
fn flagged(findings: &[LintFinding]) -> Vec<String> {
    let mut out: Vec<String> = findings
        .iter()
        .map(|f| {
            let path = f.location.split('#').next().unwrap();
            path.rsplit('/').next().unwrap().to_owned()
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

fn small() -> UpstreamCatalog {
    source::from_json(&json!({"tools": [
        {"name": "echo", "description": "Echoes the given text back unchanged.", "inputSchema": {"type": "object"}}
    ]}))
    .unwrap()
}

#[test]
fn lint_rule_L001() {
    let warn = run("AC-L001");
    assert_eq!(warn.len(), 1, "{warn:?}");
    assert_eq!(
        (warn[0].severity, warn[0].location.as_str()),
        (Severity::Warn, "mcp://srv")
    );
    let error = run_on("AC-L001", &fixture("L001-error"));
    assert_eq!(error[0].severity, Severity::Error);
    assert!(run_on("AC-L001", &small()).is_empty());
}

#[test]
fn lint_rule_L002() {
    assert_eq!(flagged(&run("AC-L002")), ["huge_tool"]);
    assert!(run_on("AC-L002", &small()).is_empty());
}

#[test]
fn lint_rule_L003() {
    assert_eq!(flagged(&run("AC-L003")), ["long", "missing", "short"]);
}

#[test]
fn lint_rule_L004() {
    let findings = run("AC-L004");
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].location,
        "mcp://srv/tool/t#/inputSchema/properties/bare"
    );
}

#[test]
fn lint_rule_L005() {
    let findings = run("AC-L005");
    let at: Vec<&str> = findings
        .iter()
        .map(|f| f.location.rsplit('/').next().unwrap())
        .collect();
    assert_eq!(at, ["limit", "user_id"], "{findings:?}");
    assert!(findings.iter().all(|f| f.severity == Severity::Info));
}

#[test]
fn lint_rule_L006() {
    let findings = run("AC-L006");
    assert_eq!(flagged(&findings), ["search_tickets"]);
    assert!(findings[0].message.contains("search_issues"));
}

#[test]
fn lint_rule_L007() {
    // "get user" is invalid; it and "Get-User" duplicate "get_user"; list_users is fine.
    assert_eq!(flagged(&run("AC-L007")), ["Get-User", "get%20user"]);
    assert!(run("AC-L007").iter().all(|f| f.severity == Severity::Error));
}

#[test]
fn lint_rule_L008() {
    let findings = run("AC-L008");
    assert_eq!(
        flagged(&findings),
        ["bad_header", "bad_output", "bad_required", "bad_type"],
        "{findings:#?}"
    );
    assert!(
        findings
            .iter()
            .any(|f| f.location.ends_with("bad_required#/inputSchema/required/1"))
    );
}

#[test]
fn lint_rule_L009() {
    assert_eq!(
        flagged(&run("AC-L009")),
        ["delete_file", "exec_command", "send_email"]
    );
}

#[test]
fn lint_rule_L010() {
    let findings = run("AC-L010");
    assert_eq!(flagged(&findings), ["deep", "many"], "{findings:#?}");
}

#[test]
fn lint_rule_L011() {
    assert_eq!(flagged(&run("AC-L011")), ["stats"]);
}

#[test]
fn lint_rule_L012() {
    let findings = run("AC-L012");
    assert_eq!(findings.len(), 1);
    assert!(findings[0].message.contains("41 tools"));
    assert!(run_on("AC-L012", &fixture("L009")).is_empty());
}
