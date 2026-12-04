//! `ScriptedHost` driving `ac-fixture` in both eras.

use std::time::{Duration, Instant};

use ac_testkit::{HostError, LineDir, ScriptedHost, fixture_bin};
use serde_json::{Value, json};

#[tokio::test]
async fn scripted_host_drives_legacy_fixture() {
    let mut host =
        ScriptedHost::spawn(fixture_bin(), ["--behaviour", "notify-after=1"]).expect("spawn");
    let init = host.initialize_legacy().await.expect("initialize");
    assert_eq!(init["protocolVersion"], "2025-11-25");

    let tools = host
        .request("tools/list", json!({}))
        .await
        .expect("tools/list");
    assert_eq!(tools["tools"].as_array().expect("tools").len(), 4);

    let echo = host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "hi"}}),
        )
        .await
        .expect("echo");
    assert_eq!(echo["content"][0]["text"], "hi");
    host.expect_notification("notifications/tools/list_changed", Duration::from_secs(5))
        .await
        .expect("list_changed after one call");

    let error = host
        .request("nope/unknown", json!({}))
        .await
        .expect_err("unknown method");
    assert!(
        matches!(error, HostError::Rpc { code: -32601, .. }),
        "{error}"
    );

    // Every raw stdout line is JSON, and the transcript holds both directions in order.
    let raw = host.stdout_raw_lines();
    assert!(
        raw.iter()
            .all(|line| serde_json::from_str::<Value>(line).is_ok())
    );
    let transcript = host.transcript();
    assert_eq!(
        transcript.first().map(|line| line.dir),
        Some(LineDir::ClientToServer)
    );
    assert!(
        transcript
            .iter()
            .any(|line| line.dir == LineDir::ServerToClient)
    );

    host.close_stdin();
    let status = host.wait().await.expect("exit after EOF");
    assert!(status.success());
    assert!(
        host.stderr_lines()
            .iter()
            .any(|line| line.contains("stdin closed"))
    );
}

#[tokio::test]
async fn scripted_host_drives_modern_fixture() {
    let mut host = ScriptedHost::spawn(fixture_bin(), ["--era", "modern"]).expect("spawn");
    let discover = host.discover_modern().await.expect("discover");
    assert_eq!(discover["supportedVersions"], json!(["2026-07-28"]));

    let first = host
        .request("tools/call", json!({"name": "ask", "arguments": {}}))
        .await
        .expect("ask");
    assert_eq!(first["resultType"], "input_required");
    let request_state = first["requestState"].clone();
    let retry = host
        .request(
            "tools/call",
            json!({
                "name": "ask",
                "arguments": {},
                "inputResponses": {"name": {"action": "accept", "content": {"name": "Ada"}}},
                "requestState": request_state,
            }),
        )
        .await
        .expect("retry");
    assert_eq!(retry["content"][0]["text"], "hello Ada");

    host.send(&json!({
        "jsonrpc": "2.0", "id": "listen-1", "method": "subscriptions/listen",
        "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}},
    }))
    .await
    .expect("send listen");
    let ack = host
        .expect_notification(
            "notifications/subscriptions/acknowledged",
            Duration::from_secs(5),
        )
        .await
        .expect("ack");
    assert_eq!(
        ack["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        "listen-1"
    );
    host.kill().await.expect("kill");
}

#[tokio::test]
async fn scripted_host_times_out_cleanly() {
    let mut host = ScriptedHost::spawn(fixture_bin(), std::iter::empty::<&str>()).expect("spawn");
    host.initialize_legacy().await.expect("initialize");
    let started = Instant::now();
    let error = host
        .request_with_timeout(
            "tools/call",
            json!({"name": "slow", "arguments": {"ms": 10_000}}),
            Duration::from_millis(200),
        )
        .await
        .expect_err("must time out");
    assert!(started.elapsed() < Duration::from_secs(3));
    let message = error.to_string();
    assert!(matches!(error, HostError::Timeout { .. }), "{message}");
    assert!(message.contains("tools/call"), "{message}");
    assert!(message.contains("200ms"), "{message}");
    host.kill().await.expect("kill");
}
