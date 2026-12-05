//! E12-EN03-T05: the chaos runner against the fixture, through the real pipeline.

use std::sync::Arc;

use ac_bench::{
    chaos::{
        runner::{ChaosOptions, DepsFactory, run},
        server::{BenchTarget, default_deps},
    },
    report::RunReport,
    suite::Suite,
};
use ac_engine::policy::PolicyStore;
use ac_proxy::process::{CommandSpec, resolve};

fn target(args: &[&str]) -> BenchTarget {
    let spec = CommandSpec {
        program: ac_testkit::fixture_bin().display().to_string(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        env: Vec::new(),
        cwd: None,
    };
    BenchTarget::Command(resolve(&spec, &std::env::var_os("PATH").unwrap_or_default()).unwrap())
}

fn deps() -> DepsFactory {
    Arc::new(|| default_deps(PolicyStore::dev(), Arc::default()))
}

const ROBUST: &str = r#"version: 1
server: { name: fx, command: [fx] }
defaults: { n: 12, k: 3, timeout: 10s, seed: 42, concurrency: 4 }
chaos:
  profiles:
    fuzz:    { arg_fuzz: { p: 0.4 } }
    hostile: { malformed_frame: { p: 0.3 }, slow_reader: { p: 0.2, ms: 30 } }
    load:    { burst: { p: 0.3, size: 4 }, duplicate_request: { p: 0.3 } }
    restart: { restart: { p: 0.3 } }
cases:
  - id: echo
    call: { tool: echo, args: { text: hello } }
    chaos: [fuzz, hostile, load]
    expect:
      no_error: true
      result: { cel: 'result.content[0].text == "hello"' }
      deterministic: {}
      healthy_after: true
  - id: add
    call: { tool: add, args: { a: 2, b: 3 } }
    chaos: [fuzz, load, restart]
    expect:
      no_error: true
      result: { cel: 'result.content[0].text == "5"' }
      latency_ms: { max: 5000 }
      healthy_after: true
  - id: fail-is-error
    call: { tool: fail }
    expect: { is_error: true, healthy_after: true }
"#;

fn opts(text: &str) -> ChaosOptions {
    ChaosOptions {
        suite_file: "bench.yaml".into(),
        suite_text: text.into(),
        run_id: "run-1".into(),
        ..ChaosOptions::default()
    }
}

async fn bench(text: &str, args: &[&str]) -> RunReport {
    let suite = Suite::parse(text, "bench.yaml").unwrap();
    run(&suite, &target(args), deps(), &opts(text))
        .await
        .unwrap()
        .report
}

fn failures(report: &RunReport) -> Vec<String> {
    report
        .cases
        .iter()
        .flat_map(|c| {
            c.trials
                .iter()
                .filter(|t| !t.passed)
                .map(move |t| format!("{}#{} {:?} {:?}", c.id, t.attempt, t.faults, t.reasons))
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_runner_robust_fixture_passes() {
    for era in ["legacy", "modern"] {
        let report = bench(ROBUST, &["--era", era]).await;
        assert!(
            failures(&report).is_empty(),
            "{era}: {:#?}",
            failures(&report)
        );
        assert_eq!(report.summary.cases, 3);
        assert_eq!(report.summary.trials, 12 + 12 + 12);
        assert_eq!(report.pass_hat_k(3), 1.0);
        let faults: Vec<&String> = report
            .cases
            .iter()
            .flat_map(|c| c.trials.iter().flat_map(|t| t.faults.iter()))
            .collect();
        for prefix in [
            "arg_fuzz:",
            "malformed_frame:",
            "slow_reader:",
            "burst:",
            "duplicate_request",
            "restart",
        ] {
            assert!(
                faults.iter().any(|f| f.starts_with(prefix)),
                "{era}: no {prefix} fault in {faults:?}"
            );
        }
        let restarts: Vec<&&String> = faults.iter().filter(|f| f.starts_with("restart")).collect();
        if era == "legacy" {
            assert!(
                restarts.iter().all(|f| f.ends_with("(skipped: legacy)")),
                "{restarts:?}"
            );
        } else {
            assert!(
                restarts.iter().all(|f| f.as_str() == "restart"),
                "{restarts:?}"
            );
            let add = report.cases.iter().find(|c| c.id == "add").unwrap();
            assert!(add.trials.iter().any(|t| t.outcome == "restarted"));
        }
        // Fuzzed trials that broke the schema came back as errors.
        let echo = &report.cases[0];
        assert!(
            echo.trials.iter().any(
                |t| t.outcome == "error" && t.faults.iter().any(|f| f.starts_with("arg_fuzz:"))
            )
        );
        assert_eq!(echo.line, Some(11));
        assert_eq!(report.meta.as_ref().unwrap().run_id, "run-1");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_runner_crashing_fixture_fails_expected_cases() {
    let text = r#"version: 1
server: { name: fx, command: [fx] }
defaults: { n: 3, k: 3, timeout: 10s }
cases:
  - id: add-before
    call: { tool: add, args: { a: 1, b: 1 } }
  - id: echo
    call: { tool: echo, args: { text: boom } }
  - id: add-after
    call: { tool: add, args: { a: 2, b: 2 } }
"#;
    let report = bench(text, &["--behaviour", "crash-on=echo"]).await;
    let case = |id: &str| report.cases.iter().find(|c| c.id == id).unwrap();
    assert!(case("add-before").passed(), "{:#?}", case("add-before"));
    assert!(
        case("add-after").passed(),
        "the server was restarted: {:#?}",
        case("add-after")
    );
    let echo = case("echo");
    assert_eq!(echo.score.c, 0);
    for trial in &echo.trials {
        assert_eq!(trial.outcome, "crash", "{trial:?}");
        assert!(
            trial.reasons.iter().any(|r| r.starts_with("no_error:")),
            "{:?}",
            trial.reasons
        );
        assert!(
            trial
                .reasons
                .iter()
                .any(|r| r.starts_with("healthy_after:")),
            "{:?}",
            trial.reasons
        );
    }
    assert!(report.pass_hat_k(3) < 1.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn example_suites_parse_and_fixture_example_passes() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/bench");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("yaml") {
            continue;
        }
        let suite = Suite::load(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        ac_bench::chaos::runner::check_suite(&suite).unwrap();
        assert!(suite.server.command.is_some(), "{}", path.display());
        seen += 1;
    }
    assert!(seen >= 5, "fixture, everything, filesystem and two more");
    // The fixture example passes against the fixture (started directly, not through cargo).
    let path = dir.join("fixture.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    let suite = Suite::parse(&text, "fixture.yaml").unwrap();
    let report = run(&suite, &target(&["--era", "modern"]), deps(), &opts(&text))
        .await
        .unwrap()
        .report;
    assert!(failures(&report).is_empty(), "{:#?}", failures(&report));
}
