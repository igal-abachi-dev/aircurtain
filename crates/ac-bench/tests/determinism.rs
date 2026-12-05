//! E12-EN03-T06: the same seed gives a byte-identical `--format json --redact-timing`
//! report.

use std::sync::Arc;

use ac_bench::{
    chaos::{
        runner::{ChaosOptions, run},
        server::{BenchTarget, default_deps},
    },
    report::Format,
    suite::Suite,
};
use ac_engine::policy::PolicyStore;
use ac_proxy::process::{CommandSpec, resolve};

const SUITE: &str = r#"version: 1
server: { name: fx, command: [fx] }
defaults: { n: 10, k: 3, timeout: 10s, seed: 1, concurrency: 4 }
chaos:
  profiles:
    fuzz:    { arg_fuzz: { p: 0.5 } }
    hostile: { malformed_frame: { p: 0.3 }, slow_reader: { p: 0.2, ms: 20 } }
    load:    { burst: { p: 0.3, size: 4 }, duplicate_request: { p: 0.3 } }
    restart: { restart: { p: 0.2 } }
cases:
  - id: echo
    call: { tool: echo, args: { text: same } }
    chaos: [fuzz, hostile, load, restart]
    expect: { no_error: true, deterministic: {}, healthy_after: true }
  - id: add
    call: { tool: add, args: { a: 40, b: 2 } }
    chaos: [fuzz, load]
    expect: { result: { cel: 'result.content[0].text == "42"' } }
  - id: fail
    call: { tool: fail }
    expect: { is_error: true }
"#;

async fn report_bytes(run_id: &str) -> Vec<u8> {
    let spec = CommandSpec {
        program: ac_testkit::fixture_bin().display().to_string(),
        args: vec!["--era".into(), "modern".into()],
        env: Vec::new(),
        cwd: None,
    };
    let target = BenchTarget::Command(
        resolve(&spec, &std::env::var_os("PATH").unwrap_or_default()).unwrap(),
    );
    let suite = Suite::parse(SUITE, "bench.yaml").unwrap();
    let opts = ChaosOptions {
        suite_file: "bench.yaml".into(),
        suite_text: SUITE.into(),
        seed: Some(42),
        run_id: run_id.into(),
        ..ChaosOptions::default()
    };
    let deps = Arc::new(|| default_deps(PolicyStore::dev(), Arc::default()));
    let mut report = run(&suite, &target, deps, &opts).await.unwrap().report;
    assert!(report.meta.is_some());
    report.redact_timing();
    let mut bytes = Vec::new();
    Format::Json
        .reporter("bench.yaml", false)
        .write(&report, &mut bytes)
        .unwrap();
    bytes
}

#[tokio::test(flavor = "multi_thread")]
async fn same_seed_byte_identical_report() {
    let first = report_bytes("run-a").await;
    let second = report_bytes("run-b").await;
    let text = String::from_utf8(first.clone()).unwrap();
    assert_eq!(text, String::from_utf8(second).unwrap());
    // No run ids, timestamps or latencies with --redact-timing.
    for absent in ["run-a", "\"meta\"", "started_at", "ended_at", "git_sha"] {
        assert!(!text.contains(absent), "{absent} in {text}");
    }
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["seed"], 42);
    let trials = report["cases"][0]["trials"].as_array().unwrap();
    assert!(trials.iter().all(|t| t["latency_ms"].is_null()));
    // The faults really varied, so the equality means something.
    assert!(trials.iter().any(|t| t.get("faults").is_some()));
    assert!(trials.iter().any(|t| t.get("faults").is_none()));
}
