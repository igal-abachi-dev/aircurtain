//! E12-EN02-T03: reporters (JUnit, SARIF, Markdown, JSON redaction, GitHub annotations).

use std::time::Duration;

use ac_bench::{
    gate::{GateResult, Violation},
    lint::{LintFinding, LintReport, Severity},
    report::{
        CaseReport, Format, Reporter, RunKind, RunMeta, RunReport, TrialReport, case_line,
        github::GithubReporter, sarif::SarifReporter,
    },
    score::CaseScore,
};
use serde_json::Value;

fn case(id: &str, results: &[bool], base_ms: u64) -> CaseReport {
    let latencies: Vec<Duration> = (0..results.len() as u64)
        .map(|i| Duration::from_millis(base_ms + i * 10))
        .collect();
    CaseReport {
        id: id.into(),
        tool: Some("echo".into()),
        line: Some(12),
        k: 2,
        score: CaseScore::new(results, &latencies),
        trials: results
            .iter()
            .enumerate()
            .map(|(i, passed)| TrialReport {
                attempt: i as u32,
                passed: *passed,
                outcome: if *passed { "ok".into() } else { "error".into() },
                latency_ms: Some((base_ms + i as u64 * 10) as f64),
                faults: if *passed {
                    vec![]
                } else {
                    vec!["malformed_frame:truncated".into()]
                },
                reasons: if *passed {
                    vec![]
                } else {
                    vec!["no_error: got -32603 internal error <boom> & \"quoted\"".into()]
                },
            })
            .collect(),
    }
}

fn sample() -> RunReport {
    let mut report = RunReport {
        suite: "bench.yaml".into(),
        kind: RunKind::Chaos,
        server: "fixture".into(),
        seed: 42,
        n: 4,
        k: 2,
        model: None,
        effort: None,
        summary: Default::default(),
        cases: vec![
            case("echo-ok", &[true, true, true, true], 10),
            case("echo-flaky", &[true, false, true, false], 20),
        ],
        lint: Some(LintReport {
            findings: vec![LintFinding {
                rule: "AC-L004".into(),
                severity: Severity::Warn,
                location: "mcp://fixture/tool/echo#/inputSchema/properties/text".into(),
                message: "parameter text has no description".into(),
            }],
            tool_tokens: vec![("fixture".into(), 120)],
            rules: vec![("AC-L004".into(), "Parameter without a description".into())],
        }),
        gates: Some(GateResult {
            passed: false,
            violations: vec![Violation {
                gate: "pass_hat_k".into(),
                message: "suite pass^2 is 0.583, below the minimum 0.95".into(),
            }],
        }),
        baseline: vec![],
        meta: Some(RunMeta {
            run_id: "run_01J0000000000000000000000".into(),
            started_at: 1,
            ended_at: 2,
            git_sha: None,
        }),
    };
    let all: Vec<Duration> = (0..8).map(|i| Duration::from_millis(10 + i * 5)).collect();
    report.summarize(&all);
    report
}

fn render(format: Format, report: &RunReport) -> String {
    let mut out = Vec::new();
    format
        .reporter("bench.yaml", false)
        .write(report, &mut out)
        .unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn junit_snapshot() {
    let mut report = sample();
    report.redact_timing();
    let xml = render(Format::Junit, &report);
    insta::assert_snapshot!(xml);
    // Well-formed: quick-xml reads it back.
    let mut reader = quick_xml::Reader::from_str(&xml);
    loop {
        match reader.read_event().unwrap() {
            quick_xml::events::Event::Eof => break,
            _ => continue,
        }
    }
}

#[test]
fn sarif_validates_against_schema() {
    let schema: Value = serde_json::from_str(
        &std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("testdata/sarif-2.1.0-schema.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let report = sample();
    let run: Value = serde_json::from_str(&render(Format::Sarif, &report)).unwrap();
    let lint = SarifReporter { artifact: None }.lint_log(report.lint.as_ref().unwrap());
    for log in [&run, &lint] {
        let errors: Vec<String> = validator.iter_errors(log).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{errors:#?}\n{log:#}");
    }
    let results = run["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "one lint finding and one failing case");
    assert_eq!(results[0]["level"], "warning");
    assert_eq!(
        results[0]["locations"][0]["logicalLocations"][0]["fullyQualifiedName"],
        "mcp://fixture/tool/echo#/inputSchema/properties/text"
    );
    assert_eq!(results[1]["ruleId"], "AC-B001");
    assert_eq!(results[1]["level"], "error");
    assert_eq!(
        results[1]["locations"][0]["physicalLocation"]["artifactLocation"]["uri"],
        "bench.yaml"
    );
    assert_eq!(
        run["runs"][0]["tool"]["driver"]["rules"][0]["id"],
        "AC-L004"
    );
}

#[test]
fn markdown_snapshot() {
    let mut report = sample();
    report.redact_timing();
    insta::assert_snapshot!(render(Format::Markdown, &report));
}

#[test]
fn redact_timing_nulls_latencies() {
    let mut report = sample();
    let before: Value = serde_json::from_str(&render(Format::Json, &report)).unwrap();
    assert!(before["meta"]["run_id"].is_string());
    assert!(before["cases"][0]["trials"][0]["latency_ms"].is_number());
    report.redact_timing();
    let json = render(Format::Json, &report);
    let after: Value = serde_json::from_str(&json).unwrap();
    assert!(after.get("meta").is_none(), "no run id or timestamps");
    assert!(after["summary"]["latency"]["p95"].is_null());
    for case in after["cases"].as_array().unwrap() {
        assert!(case["score"]["latency"]["p50"].is_null());
        assert!(
            case["trials"]
                .as_array()
                .unwrap()
                .iter()
                .all(|t| t["latency_ms"].is_null())
        );
    }
    // And it round-trips.
    assert_eq!(RunReport::from_json(&json).unwrap(), report);
}

#[test]
fn github_annotations_and_case_lines() {
    let report = sample();
    let mut out = Vec::new();
    GithubReporter {
        file: "suites\\bench.yaml".into(),
    }
    .write(&report, &mut out)
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].starts_with("::error file=suites/bench.yaml,line=12::case echo-flaky: 2/4"),
        "{text}"
    );
    assert!(lines[1].starts_with("::error file=suites/bench.yaml::gate failed"));
    let suite = "version: 1\ncases:\n  - id: alpha\n    call: {tool: a}\n  - id: \"beta\"\n";
    assert_eq!(case_line(suite, "alpha"), Some(3));
    assert_eq!(case_line(suite, "beta"), Some(5));
    assert_eq!(case_line(suite, "gamma"), None);
}
