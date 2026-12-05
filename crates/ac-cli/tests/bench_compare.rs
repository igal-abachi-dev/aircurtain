//! E12-S01-T01: `aircurtain bench compare A B` over report files and stored run ids.

mod support;

use ac_store::Store;
use serde_json::Value;
use support::{Sandbox, stderr, stdout};

fn suite(sandbox: &Sandbox, name: &str, fixture_args: &str) -> String {
    let fixture = ac_testkit::fixture_bin().display().to_string();
    let text = format!(
        "version: 1
server: {{ name: fx, command: ['{fixture}'{fixture_args}] }}
defaults: {{ n: 3, k: 3, timeout: 10s, seed: 7 }}
cases:
  - id: echo
    call: {{ tool: echo, args: {{ text: hi }} }}
  - id: add
    call: {{ tool: add, args: {{ a: 1, b: 2 }} }}
"
    );
    sandbox.write(name, &text).display().to_string()
}

/// Runs the suite and writes its JSON report to `out`.
fn report(sandbox: &Sandbox, suite: &str, out: &str) -> String {
    let path = sandbox.path(out).display().to_string();
    let output = sandbox.run(&[
        "bench", "chaos", "-f", suite, "--format", "json", "--out", &path,
    ]);
    assert!(
        matches!(output.status.code(), Some(0 | 1)),
        "{}",
        stderr(&output)
    );
    path
}

#[test]
fn compare_detects_regression() {
    let sandbox = Sandbox::new();
    let good = report(&sandbox, &suite(&sandbox, "good.yaml", ""), "good.json");
    let bad = report(
        &sandbox,
        &suite(&sandbox, "bad.yaml", ", '--behaviour', 'crash-on=echo'"),
        "bad.json",
    );
    // B regresses: exit 1, a table naming the case, the reason on stderr.
    let output = sandbox.run(&["bench", "compare", &good, &bad]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let table = stdout(&output);
    let header = table.lines().next().unwrap();
    assert!(
        header.starts_with("case") && header.contains("pass^k A") && header.contains("p95 B"),
        "{table}"
    );
    let echo = table.lines().find(|l| l.starts_with("echo")).unwrap();
    assert!(
        echo.contains("1.00") && echo.contains("0.00") && echo.contains("-1.00"),
        "{echo}"
    );
    assert!(echo.trim_end().ends_with("REGRESSED"), "{echo}");
    let add = table.lines().find(|l| l.starts_with("add")).unwrap();
    assert!(!add.contains("REGRESSED"), "{add}");
    assert!(
        stderr(&output).contains("regressed: echo: pass^3 1.00 → 0.00"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("1 of 2 cases regressed"),
        "{}",
        stderr(&output)
    );
    // A run against itself: no regression, exit 0.
    let output = sandbox.run(&["bench", "compare", &good, &good]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("no regressions in 2 cases"),
        "{}",
        stderr(&output)
    );
    // The other way round, pass^k improves (latencies of crashed trials are too noisy
    // to assert an exit code on).
    let output = sandbox.run(&["bench", "compare", &bad, &good]);
    let echo = stdout(&output)
        .lines()
        .find(|l| l.starts_with("echo"))
        .unwrap()
        .to_owned();
    assert!(echo.contains("+1.00"), "{echo}");
    // JSON.
    let output = sandbox.run(&["bench", "compare", &good, &bad, "--format", "json"]);
    assert_eq!(output.status.code(), Some(1));
    let doc: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(doc["regressed"], true);
    assert_eq!(doc["cases"][0]["case"], "echo");
    assert_eq!(doc["cases"][0]["regressed"], true);
    assert_eq!(doc["thresholds"]["pass_hat_k_drop"], 0.1);
    // Stored run ids work too (both runs were saved to the trace database).
    let store = Store::open(&sandbox.data().join("traces.db")).unwrap();
    let runs = store.bench_runs(10).unwrap();
    assert_eq!(runs.len(), 2);
    let (newest, oldest) = (runs[0].id.clone(), runs[1].id.clone());
    drop(store);
    let output = sandbox.run(&["bench", "compare", &oldest, &newest]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stdout(&output).contains("REGRESSED"), "{}", stdout(&output));
    // A run id and a file mix.
    let output = sandbox.run(&["bench", "compare", &good, &newest]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    // Neither a file nor a run: exit 2.
    let output = sandbox.run(&["bench", "compare", &good, "no-such-run"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("no-such-run: neither a report file nor a stored bench run"),
        "{}",
        stderr(&output)
    );
    let output = sandbox.run(&["bench", "compare", &good, &bad, "--format", "pdf"]);
    assert_eq!(output.status.code(), Some(2));
}
