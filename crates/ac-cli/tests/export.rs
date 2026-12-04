//! `export`: the stored trace as JSONL; HAR only for HTTP sessions.

mod support;

use ac_store::{SessionQuery, Store};
use serde_json::{Value, json};
use support::{Sandbox, stderr, stdout, wrap_host};

async fn recorded_session(sandbox: &Sandbox) -> String {
    let mut host = wrap_host(sandbox, &["--headless"]);
    host.initialize_legacy().await.unwrap();
    host.request(
        "tools/call",
        json!({"name": "echo", "arguments": {"text": "exported"}}),
    )
    .await
    .unwrap();
    host.close_stdin();
    host.wait().await.unwrap();
    let store = Store::open(&sandbox.path("traces.db")).unwrap();
    store.sessions(&SessionQuery::default()).unwrap()[0]
        .id
        .clone()
}

#[tokio::test]
async fn export_jsonl_roundtrip() {
    let sandbox = Sandbox::new();
    let session = recorded_session(&sandbox).await;
    let db = sandbox.path("traces.db");
    let output = sandbox.run(&[
        "--db",
        db.to_str().unwrap(),
        "export",
        "--session",
        &session,
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let lines: Vec<Value> = stdout(&output)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(
        lines.len() >= 4,
        "initialize, initialized, call and replies: {lines:?}"
    );
    for line in &lines {
        for key in [
            "ts_us", "dir", "method", "status", "raw", "final", "findings",
        ] {
            assert!(line.get(key).is_some(), "{key} in {line}");
        }
    }
    let ts: Vec<i64> = lines.iter().map(|l| l["ts_us"].as_i64().unwrap()).collect();
    assert!(ts.windows(2).all(|w| w[0] <= w[1]), "oldest first");
    let call = lines.iter().find(|l| l["method"] == "tools/call").unwrap();
    assert_eq!(call["raw"]["params"]["arguments"]["text"], "exported");

    // --out writes the same lines to a file.
    let out = sandbox.path("trace.jsonl");
    let to_file = sandbox.run(&[
        "--db",
        db.to_str().unwrap(),
        "export",
        "--session",
        &session,
        "--out",
        out.to_str().unwrap(),
    ]);
    assert!(to_file.status.success());
    assert!(to_file.stdout.is_empty());
    assert_eq!(std::fs::read_to_string(out).unwrap(), stdout(&output));
}

#[tokio::test]
async fn export_har_rejects_stdio_session() {
    let sandbox = Sandbox::new();
    let session = recorded_session(&sandbox).await;
    let db = sandbox.path("traces.db");
    let output = sandbox.run(&[
        "--db",
        db.to_str().unwrap(),
        "export",
        "--session",
        &session,
        "--format",
        "har",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("HAR needs an HTTP session"),
        "{}",
        stderr(&output)
    );
    let missing = sandbox.run(&["--db", db.to_str().unwrap(), "export", "--session", "nope"]);
    assert_eq!(missing.status.code(), Some(2));
}
