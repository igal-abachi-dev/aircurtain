//! E12-EN02-T04: gates, baseline comparison and persistence.

use std::time::Duration;

use ac_bench::{
    gate::{Gate, compare},
    lint::{LintFinding, LintReport, Severity},
    persist::{persist, report_from_rows},
    report::{CaseReport, RunKind, RunMeta, RunReport, TrialReport},
    score::CaseScore,
    suite::{Gates, LintGate, PassHatKGate},
};

fn case(id: &str, results: &[bool], ms: u64) -> CaseReport {
    let latencies = vec![Duration::from_millis(ms); results.len()];
    CaseReport {
        id: id.into(),
        tool: Some("echo".into()),
        line: None,
        k: 3,
        score: CaseScore::new(results, &latencies),
        trials: results
            .iter()
            .enumerate()
            .map(|(i, passed)| TrialReport {
                attempt: i as u32,
                passed: *passed,
                outcome: "ok".into(),
                latency_ms: Some(ms as f64),
                faults: if *passed {
                    vec![]
                } else {
                    vec!["burst:16".into()]
                },
                reasons: if *passed {
                    vec![]
                } else {
                    vec!["no_error: got -32603".into()]
                },
            })
            .collect(),
    }
}

fn report(cases: Vec<CaseReport>) -> RunReport {
    let mut report = RunReport {
        suite: "bench.yaml".into(),
        kind: RunKind::Chaos,
        server: "fixture".into(),
        seed: 7,
        n: 5,
        k: 3,
        model: None,
        effort: None,
        summary: Default::default(),
        cases,
        lint: None,
        gates: None,
        baseline: vec![],
        meta: Some(RunMeta {
            run_id: "run_01JTEST0000000000000000000".into(),
            started_at: 1_000,
            ended_at: 2_000,
            git_sha: Some("abc123".into()),
        }),
    };
    let latencies: Vec<Duration> = report
        .cases
        .iter()
        .flat_map(|c| {
            c.trials
                .iter()
                .map(|t| Duration::from_millis(t.latency_ms.unwrap() as u64))
        })
        .collect();
    report.summarize(&latencies);
    report
}

fn gates(min: f64) -> Gates {
    Gates {
        pass_hat_k: Some(PassHatKGate { k: 3, min }),
        latency_p95_ms: Some(500),
        lint: Some(LintGate {
            max_errors: Some(0),
            max_tool_tokens: Some(1000),
        }),
    }
}

#[test]
fn gate_fails_below_threshold() {
    let perfect = report(vec![case("a", &[true; 5], 10), case("b", &[true; 5], 10)]);
    let verdict = Gate::evaluate(&perfect, &gates(0.95));
    assert!(verdict.passed, "{verdict:?}");
    // One flaky case: suite pass^3 = (1 + C(4,3)/C(5,3)) / 2 = (1 + 0.4) / 2 = 0.7.
    let flaky = report(vec![
        case("a", &[true; 5], 10),
        case("b", &[true, true, false, true, true], 10),
    ]);
    assert!((flaky.pass_hat_k(3) - 0.7).abs() < 1e-12);
    let verdict = Gate::evaluate(&flaky, &gates(0.95));
    assert!(!verdict.passed);
    assert_eq!(verdict.violations.len(), 1);
    assert_eq!(verdict.violations[0].gate, "pass_hat_k");
    assert!(
        verdict.violations[0].message.contains("0.700"),
        "{verdict:?}"
    );
    assert!(
        Gate::evaluate(&flaky, &gates(0.7)).passed,
        "min is inclusive"
    );
    // Latency and lint gates.
    let slow = report(vec![case("a", &[true; 5], 900)]);
    let verdict = Gate::evaluate(&slow, &gates(0.0));
    assert_eq!(verdict.violations[0].gate, "latency_p95_ms");
    let mut linted = perfect.clone();
    linted.lint = Some(LintReport {
        findings: vec![LintFinding {
            rule: "AC-S001".into(),
            severity: Severity::Error,
            location: "mcp://fixture/tool/echo".into(),
            message: "injection".into(),
        }],
        tool_tokens: vec![("fixture".into(), 4000)],
        rules: vec![],
    });
    let gates_hit: Vec<String> = Gate::evaluate(&linted, &gates(0.0))
        .violations
        .into_iter()
        .map(|v| v.gate)
        .collect();
    assert_eq!(gates_hit, ["lint.max_errors", "lint.max_tool_tokens"]);
}

#[test]
fn baseline_marks_regression() {
    let base = report(vec![
        case("stable", &[true; 5], 100),
        case("dropped", &[true; 5], 100),
        case("slower", &[true; 5], 100),
        case("removed", &[true; 5], 100),
    ]);
    let new = report(vec![
        case("stable", &[true; 5], 110),
        case("dropped", &[true, false, true, true, true], 100),
        case("slower", &[true; 5], 125),
        case("added", &[true; 5], 100),
    ]);
    let deltas = compare(&base, &new);
    let flags: Vec<(&str, bool)> = deltas
        .iter()
        .map(|d| (d.case.as_str(), d.regressed))
        .collect();
    assert_eq!(
        flags,
        [
            ("stable", false),
            ("dropped", true),
            ("slower", true),
            ("added", false),
            ("removed", false)
        ]
    );
    let dropped = &deltas[1];
    assert_eq!(dropped.base_pass_hat_k, Some(1.0));
    assert!((dropped.new_pass_hat_k.unwrap() - 0.4).abs() < 1e-12);
    assert!(
        dropped.describe().contains("pass^3 1.00 → 0.40"),
        "{}",
        dropped.describe()
    );
    assert_eq!(deltas[3].base_pass_hat_k, None);
    assert_eq!(deltas[4].new_pass_hat_k, None);
    // Regressions fail the gates.
    let mut gated = new;
    gated.baseline = deltas;
    let verdict = Gate::evaluate(&gated, &Gates::default());
    assert_eq!(
        verdict
            .violations
            .iter()
            .filter(|v| v.gate == "baseline")
            .count(),
        2
    );
}

#[test]
fn run_persisted_with_trials() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trace.db");
    let writer = ac_store::StoreWriter::spawn(&path).unwrap();
    let run = report(vec![case("a", &[true, false, true, true, true], 12)]);
    let config = serde_json::json!({"server": {"name": "fixture"}});
    assert!(persist(&run, &config, &writer));
    let store = ac_store::Store::open(&path).unwrap();
    let runs = store.bench_runs(10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, "run_01JTEST0000000000000000000");
    assert_eq!(
        (runs[0].kind.as_str(), runs[0].seed, runs[0].n, runs[0].k),
        ("chaos", 7, 5, 3)
    );
    assert_eq!(runs[0].git_sha.as_deref(), Some("abc123"));
    let trials = store.bench_trials(&runs[0].id).unwrap();
    assert_eq!(trials.len(), 5);
    assert!(!trials[1].passed);
    assert_eq!(trials[1].failure.as_deref(), Some("no_error: got -32603"));
    assert_eq!(trials[1].latency_us, Some(12_000));
    // The stored run reads back as a report usable as a baseline.
    let back = report_from_rows(&runs[0], &trials).unwrap();
    assert_eq!(back.server, "fixture");
    assert_eq!(back.cases[0].score, run.cases[0].score);
    assert_eq!(back.cases[0].trials, run.cases[0].trials);
    assert!(compare(&back, &run).iter().all(|d| !d.regressed));
    // A report without meta (redacted) isn't persisted.
    let mut redacted = run;
    redacted.redact_timing();
    assert!(!persist(&redacted, &config, &writer));
    writer.shutdown().unwrap();
}
