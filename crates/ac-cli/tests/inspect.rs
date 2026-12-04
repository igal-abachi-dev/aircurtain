//! `inspect`: a standalone hub.

mod support;

use support::{Sandbox, bin, eventually, free_port, spawn_in};

#[tokio::test]
async fn inspect_serves_ui_and_health() {
    let sandbox = Sandbox::new();
    let port = free_port().to_string();
    let db = sandbox.path("traces.db");
    let _child = spawn_in(
        &bin(),
        &[
            "--db",
            db.to_str().unwrap(),
            "inspect",
            "--port",
            &port,
            "--no-open",
        ],
        &sandbox.env(),
        &sandbox.project(),
    );
    let base = format!("http://127.0.0.1:{port}");
    let mut healthy = false;
    for _ in 0..200 {
        if let Ok(reply) = support::http_get(format!("{base}/api/v1/health")).await
            && reply.status() == 200
        {
            healthy = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(healthy, "the hub answers /api/v1/health");
    let index = support::http_get(format!("{base}/")).await.unwrap();
    assert_eq!(index.status(), 200);
    assert!(
        index.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(eventually(5, || sandbox.data().join("hub.json").is_file()).await);
    // The API needs the token.
    let sessions = support::http_get(format!("{base}/api/v1/sessions"))
        .await
        .unwrap();
    assert_eq!(sessions.status(), 401);
}

/// A separate `wrap --headless` process shows up in the `inspect` hub (DB tail).
#[tokio::test]
async fn inspect_sees_headless_wrap_traffic() {
    use std::io::BufRead as _;

    use serde_json::{Value, json};

    let sandbox = Sandbox::new();
    let port = free_port().to_string();
    let db = sandbox.path("traces.db");
    let mut child = spawn_in(
        &bin(),
        &[
            "--db",
            db.to_str().unwrap(),
            "inspect",
            "--port",
            &port,
            "--no-open",
        ],
        &sandbox.env(),
        &sandbox.project(),
    );
    let stderr = child.0.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr)
            .lines()
            .map_while(Result::ok)
        {
            if let Some(url) = line.split("UI at ").nth(1) {
                let _ = tx.send(url.trim().to_owned());
            }
        }
    });
    let url = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the UI URL");
    let token = url.split("#t=").nth(1).unwrap().to_owned();
    let base = url.split("/#").next().unwrap().to_owned();

    let mut host = support::wrap_host(&sandbox, &["--headless", "--name", "tailed"]);
    host.initialize_legacy().await.unwrap();
    host.request(
        "tools/call",
        json!({"name": "echo", "arguments": {"text": "live"}}),
    )
    .await
    .unwrap();

    let client = support::client();
    let mut seen = Value::Null;
    for _ in 0..100 {
        let reply = client
            .get(format!("{base}/api/v1/frames?q=live"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        seen = reply.json().await.unwrap();
        if seen["items"]
            .as_array()
            .is_some_and(|items| !items.is_empty())
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(!seen["items"].as_array().unwrap().is_empty(), "{seen}");
    let sessions: Value = client
        .get(format!("{base}/api/v1/sessions?live=true"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let live = sessions.as_array().unwrap();
    assert!(
        live.iter()
            .any(|s| s["name"] == "tailed" && s["replayable"] == true),
        "{sessions}"
    );
    host.close_stdin();
    host.wait().await.unwrap();
}
