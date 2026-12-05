//! `wrap` end to end: dev mode, pass-through, the hub, headless, refusal.

mod support;

use ac_store::{SessionQuery, Store};
use serde_json::json;
use support::{Sandbox, eventually, free_port, stderr, wrap_host};

#[tokio::test]
async fn wrap_starts_in_dev_mode_and_passes_through() {
    let sandbox = Sandbox::new();
    let mut host = wrap_host(&sandbox, &["--headless"]);
    let init = host.initialize_legacy().await.unwrap();
    assert!(init["serverInfo"]["name"].is_string(), "{init}");
    let tools = host.request("tools/list", json!({})).await.unwrap();
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "echo"),
        "{tools}"
    );
    let echoed = host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "through"}}),
        )
        .await
        .unwrap();
    assert!(echoed.to_string().contains("through"), "{echoed}");
    host.close_stdin();
    let status = host.wait().await.unwrap();
    assert_eq!(status.code(), Some(0), "{:?}", host.stderr_lines());
    let err = host.stderr_lines().join("\n");
    assert!(
        err.contains("aircurtain: dev mode — no policy, all tools visible"),
        "{err}"
    );

    // Recorded as a dev-mode wrap session.
    let store = Store::open(&sandbox.path("traces.db")).unwrap();
    let sessions = store.sessions(&SessionQuery::default()).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].mode, "wrap");
    assert_eq!(sessions[0].policy_mode, "dev");
    assert!(sessions[0].ended_at.is_some());
}

#[tokio::test]
async fn wrap_prints_ui_url_to_stderr_only() {
    let sandbox = Sandbox::new();
    let port = free_port();
    let port_arg = port.to_string();
    let mut host = wrap_host(&sandbox, &["--ui-port", &port_arg]);
    host.initialize_legacy().await.unwrap();
    assert!(
        eventually(10, || host
            .stderr_lines()
            .iter()
            .any(|l| l.contains("UI at http://127.0.0.1:")))
        .await,
        "{:?}",
        host.stderr_lines()
    );
    let line = host
        .stderr_lines()
        .into_iter()
        .find(|l| l.contains("UI at"))
        .unwrap();
    assert!(line.contains("/#t="), "{line}");
    // Every stdout line is a JSON-RPC frame.
    for raw in host.stdout_raw_lines() {
        let frame: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(frame["jsonrpc"], "2.0", "{raw}");
    }
    assert!(sandbox.data().join("hub.json").is_file());
    let url = line
        .split("UI at ")
        .nth(1)
        .unwrap()
        .split("/#")
        .next()
        .unwrap()
        .to_owned();
    let health = support::http_get(format!("{url}/api/v1/health"))
        .await
        .unwrap();
    assert_eq!(health.status(), 200);
    host.close_stdin();
    assert_eq!(host.wait().await.unwrap().code(), Some(0));
    assert!(
        !sandbox.data().join("hub.json").exists(),
        "hub.json removed on exit"
    );
}

#[tokio::test]
async fn wrap_headless_does_not_bind() {
    let sandbox = Sandbox::new();
    let mut host = wrap_host(&sandbox, &["--headless"]);
    host.initialize_legacy().await.unwrap();
    host.close_stdin();
    host.wait().await.unwrap();
    assert!(
        !host.stderr_lines().iter().any(|l| l.contains("UI at")),
        "{:?}",
        host.stderr_lines()
    );
    assert!(!sandbox.data().join("hub.json").exists());
}

#[test]
fn wrap_missing_policy_exits_2() {
    let sandbox = Sandbox::new();
    let fixture = ac_testkit::fixture_bin();
    let output = sandbox.run(&[
        "wrap",
        "--policy",
        "missing.yaml",
        "--",
        fixture.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("policy file not found"),
        "{}",
        stderr(&output)
    );
    assert!(output.stdout.is_empty());
}

#[test]
fn wrap_found_invalid_policy_refuses() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "project/mcp-policy.yaml",
        "version: 1\nservers:\n  fx:\n    tools:\n      echo: { allow: maybe }\n",
    );
    let fixture = ac_testkit::fixture_bin();
    let output = sandbox.run(&["wrap", "--", fixture.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    let err = stderr(&output);
    assert!(err.contains("mcp-policy.yaml:5:"), "{err}");
    assert!(
        err.contains("will not start with an invalid policy"),
        "{err}"
    );
    assert!(output.stdout.is_empty());
}

#[tokio::test]
async fn wrap_with_policy_runs_in_policy_mode() {
    let sandbox = Sandbox::new();
    let policy = sandbox.write(
        "project/p.yaml",
        "version: 1\nservers:\n  fx:\n    tools:\n      echo: { allow: true }\n",
    );
    let policy_arg = policy.display().to_string();
    let mut host = wrap_host(
        &sandbox,
        &["--headless", "--name", "fx", "--policy", &policy_arg],
    );
    host.initialize_legacy().await.unwrap();
    host.close_stdin();
    let status = host.wait().await.unwrap();
    assert_eq!(status.code(), Some(0), "{:?}", host.stderr_lines());
    let err = host.stderr_lines().join("\n");
    assert!(err.contains("aircurtain: policy mode — "), "{err}");
    assert!(!err.contains("dev mode"), "{err}");
    let store = Store::open(&sandbox.path("traces.db")).unwrap();
    let sessions = store.sessions(&SessionQuery::default()).unwrap();
    assert_eq!(sessions[0].policy_mode, "policy");
}
