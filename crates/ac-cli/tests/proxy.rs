//! `proxy`: the Streamable HTTP sidecar.

mod support;

use serde_json::json;
use support::{Sandbox, bin, free_port, spawn_in, stderr};

#[test]
fn proxy_requires_token_for_non_loopback() {
    let sandbox = Sandbox::new();
    let fixture = ac_testkit::fixture_bin();
    let output = sandbox.run(&[
        "proxy",
        "--listen",
        "0.0.0.0:0",
        "--upstream",
        "--",
        fixture.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("needs --client-token"),
        "{}",
        stderr(&output)
    );

    let no_upstream = sandbox.run(&["proxy", "--listen", "127.0.0.1:0"]);
    assert_eq!(no_upstream.status.code(), Some(2));
}

#[tokio::test]
async fn proxy_starts_with_stdio_upstream() {
    let sandbox = Sandbox::new();
    let port = free_port();
    let listen = format!("127.0.0.1:{port}");
    let fixture = ac_testkit::fixture_bin();
    let db = sandbox.path("traces.db");
    let _child = spawn_in(
        &bin(),
        &[
            "--db",
            db.to_str().unwrap(),
            "proxy",
            "--listen",
            &listen,
            "--client-token",
            "s3cret",
            "--upstream",
            "--",
            fixture.to_str().unwrap(),
        ],
        &sandbox.env(),
        &sandbox.project(),
    );
    let url = format!("http://{listen}/mcp");
    let client = support::client();
    let initialize = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}},
    });
    let post = |token: Option<&'static str>| {
        let mut request = client
            .post(&url)
            .header("Accept", "application/json, text/event-stream")
            .json(&initialize);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send()
    };
    let mut up = false;
    for _ in 0..200 {
        if post(None).await.is_ok() {
            up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(up, "the proxy listens");
    assert_eq!(post(None).await.unwrap().status(), 401);
    assert_eq!(post(Some("wrong")).await.unwrap().status(), 401);
    let reply = post(Some("s3cret")).await.unwrap();
    assert_eq!(reply.status(), 200);
    assert!(reply.headers().get("mcp-session-id").is_some());
    let body = reply.text().await.unwrap();
    assert!(body.contains("serverInfo"), "{body}");
}
