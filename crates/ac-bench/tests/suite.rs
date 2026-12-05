//! E12-EN02-T01: the `bench.yaml` model.

use std::{path::Path, time::Duration};

use ac_bench::suite::{FuzzStrategy, Suite, SuiteError};

fn testdata(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("testdata/suites")
        .join(name)
}

const MINIMAL: &str = "version: 1
server: { name: fixture, command: [ac-fixture] }
defaults: { n: 4, k: 2 }
chaos:
  profiles:
    fuzz: { arg_fuzz: { p: 0.5 } }
cases:
  - id: echo
    call: { tool: echo, args: { text: hi } }
";

#[test]
fn loads_plan_example_suite() {
    let suite = Suite::load(&testdata("plan_example.yaml")).unwrap();
    assert_eq!(suite.server.name, "postgres");
    assert_eq!(suite.server.policy.as_deref(), Some("./mcp-policy.yaml"));
    assert_eq!(
        (suite.defaults.n, suite.defaults.k, suite.defaults.seed),
        (10, 5, 42)
    );
    let gate = suite.gates.pass_hat_k.as_ref().unwrap();
    assert_eq!((gate.k, gate.min), (5, 0.95));
    assert_eq!(suite.gates.latency_p95_ms, Some(500));
    assert_eq!(
        suite.gates.lint.as_ref().unwrap().max_tool_tokens,
        Some(8000)
    );
    let fuzz = suite.chaos.profiles["fuzz"].arg_fuzz.as_ref().unwrap();
    assert_eq!(fuzz.p, 0.3);
    assert!(fuzz.strategies.contains(&FuzzStrategy::MissingRequired));
    assert_eq!(
        suite.chaos.profiles["hostile"]
            .cancel_midflight
            .as_ref()
            .unwrap()
            .after_ms,
        [5, 200]
    );
    assert_eq!(
        suite.chaos.profiles["load"].burst.as_ref().unwrap().size,
        16
    );
    let case = &suite.cases[0];
    assert_eq!(case.call.tool, "query");
    assert_eq!(case.call.args["sql"], "select 1");
    assert_eq!(case.expect.latency_ms.as_ref().unwrap().max, 300);
    assert_eq!(
        case.expect.deterministic.as_ref().unwrap().ignore,
        ["/content/0/text/elapsed"]
    );
    // Defaults merge into each case.
    let resolved = suite.resolved();
    assert_eq!((resolved[0].n, resolved[0].k), (10, 5));
    assert_eq!(resolved[0].timeout, Duration::from_secs(10));
    let llm = suite.llm.as_ref().unwrap();
    assert_eq!(llm.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(llm.cases[0].expect.forbid_tools, ["drop_*"]);
}

#[test]
fn rejects_k_greater_than_n() {
    let text = MINIMAL.replace("{ n: 4, k: 2 }", "{ n: 3, k: 5 }");
    let error = Suite::parse(&text, "bench.yaml").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("k (5) must be between 1 and n (3)"),
        "{error}"
    );
    // A case override is checked too.
    let text = format!("{MINIMAL}    n: 1\n");
    let error = Suite::parse(&text, "bench.yaml").unwrap_err();
    assert!(error.to_string().contains("echo"), "{error}");
}

#[test]
fn rejects_unknown_profile() {
    let text = format!("{MINIMAL}    chaos: [fuzz, hostile]\n");
    let error = Suite::parse(&text, "bench.yaml").unwrap_err();
    assert!(error.to_string().contains("\"hostile\""), "{error}");
    // Sanity: the minimal suite is fine.
    Suite::parse(MINIMAL, "bench.yaml").unwrap();
}

#[test]
fn rejects_unknown_fields_with_position() {
    let text = MINIMAL.replace(
        "defaults: { n: 4, k: 2 }",
        "defaults: { n: 4, k: 2, retries: 3 }",
    );
    match Suite::parse(&text, "bench.yaml").unwrap_err() {
        SuiteError::Parse { line, message, .. } => {
            assert_eq!(line, 3);
            assert!(message.contains("retries"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn rejects_duplicate_ids_and_missing_llm_model() {
    let text = format!("{MINIMAL}  - id: echo\n    call: {{ tool: echo }}\n");
    assert!(
        Suite::parse(&text, "b")
            .unwrap_err()
            .to_string()
            .contains("used twice")
    );
    let text = format!("{MINIMAL}llm:\n  provider: anthropic\n  cases: []\n");
    assert!(
        Suite::parse(&text, "b")
            .unwrap_err()
            .to_string()
            .contains("llm.model is required")
    );
}
