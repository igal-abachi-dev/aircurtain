//! E12-EN05: `wrap --chaos PROFILE` injects host-directed faults, deterministically per
//! seed, through the real binary and the fixture server.

mod support;

use ac_testkit::HostError;
use serde_json::json;
use support::{Sandbox, stderr, wrap_host};

const PROFILES: &str = "version: 1
chaos:
  profiles:
    flaky: { error_rate: { p: 0.5, kind: rpc_error }, burst: { p: 1, size: 2 } }
    calm: { latency: { p: 0, ms: [1, 2] } }
";

/// Calls `echo` 16 times under `wrap --chaos flaky --seed SEED`; returns which calls
/// failed with the injected error, plus wrap's stderr.
async fn failures(sandbox: &Sandbox, file: &str, seed: &str) -> (Vec<bool>, String) {
    let mut host = wrap_host(
        sandbox,
        &[
            "--headless",
            "--chaos",
            "flaky",
            "--chaos-file",
            file,
            "--seed",
            seed,
        ],
    );
    host.initialize_legacy().await.unwrap();
    let mut failed = Vec::new();
    for i in 0..16 {
        let reply = host
            .request(
                "tools/call",
                json!({"name": "echo", "arguments": {"text": format!("n{i}")}}),
            )
            .await;
        match reply {
            Ok(result) => {
                assert!(result.to_string().contains(&format!("n{i}")), "{result}");
                failed.push(false);
            }
            Err(HostError::Rpc { code, message, .. }) => {
                assert_eq!(code, -32603);
                assert!(message.contains("aircurtain chaos"), "{message}");
                failed.push(true);
            }
            Err(other) => panic!("{other}"),
        }
    }
    // tools/list is never faulted.
    host.request("tools/list", json!({})).await.unwrap();
    host.close_stdin();
    let status = host.wait().await.unwrap();
    let err = host.stderr_lines().join("\n");
    assert_eq!(status.code(), Some(0), "{err}");
    (failed, err)
}

#[tokio::test]
async fn wrap_chaos_injects_faults_deterministically() {
    let sandbox = Sandbox::new();
    let file = sandbox.write("bench.yaml", PROFILES).display().to_string();
    let (first, err) = failures(&sandbox, &file, "11").await;
    assert!(err.contains("chaos: profile flaky, seed 11"), "{err}");
    assert!(err.contains("burst only apply to bench chaos"), "{err}");
    let hits = first.iter().filter(|f| **f).count();
    assert!(
        (1..16).contains(&hits),
        "some but not all calls fail: {first:?}"
    );
    let (again, _) = failures(&sandbox, &file, "11").await;
    assert_eq!(first, again, "the same seed injects the same faults");
    let (other, _) = failures(&sandbox, &file, "12").await;
    assert_ne!(first, other, "another seed, other faults");
}

#[test]
fn wrap_chaos_unknown_profile_exits_2() {
    let sandbox = Sandbox::new();
    let file = sandbox.write("bench.yaml", PROFILES).display().to_string();
    let fixture = ac_testkit::fixture_bin().display().to_string();
    let output = sandbox.run(&[
        "wrap",
        "--headless",
        "--chaos",
        "nope",
        "--chaos-file",
        &file,
        "--",
        &fixture,
    ]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("no chaos profile \"nope\" (profiles: flaky, calm)"),
        "{}",
        stderr(&output)
    );
    // --seed needs --chaos.
    let output = sandbox.run(&["wrap", "--seed", "3", "--", &fixture]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
}
