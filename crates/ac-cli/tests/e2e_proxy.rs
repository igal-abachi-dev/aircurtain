//! `proxy` against the official MCP TypeScript SDK client (plan §17 conformance), plus
//! DNS-rebinding spoofs (threat model #24). The interop part skips when Node or the
//! SDK (`pnpm install` in crates/ac-testkit/interop) is missing.

mod support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::{Child, HttpFixture, Sandbox, bin, free_port, spawn_in};

fn interop_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../ac-testkit/interop")
}

fn node() -> Option<PathBuf> {
    let sdk = interop_dir().join("node_modules/@modelcontextprotocol/sdk");
    if !sdk.is_dir() {
        eprintln!("skipping interop: run `pnpm install` in crates/ac-testkit/interop");
        return None;
    }
    let node = which::which("node").ok();
    if node.is_none() {
        eprintln!("skipping interop: node is not on PATH");
    }
    node
}

/// Starts `aircurtain proxy` and waits until it answers.
async fn proxy(sandbox: &Sandbox, upstream: &[&str]) -> (Child, String) {
    let listen = format!("127.0.0.1:{}", free_port());
    let db = sandbox.path("traces.db");
    let mut args = vec![
        "--db",
        db.to_str().unwrap(),
        "proxy",
        "--listen",
        &listen,
        "--client-token",
        "interop-token",
    ];
    args.extend(upstream);
    let child = spawn_in(&bin(), &args, &sandbox.env(), &sandbox.project());
    let url = format!("http://{listen}/mcp");
    let client = support::client();
    for _ in 0..200 {
        if client.post(&url).send().await.is_ok() {
            return (child, url);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the proxy did not start");
}

async fn run_client(node: PathBuf, url: String) -> Value {
    let output = tokio::task::spawn_blocking(move || {
        support::run_in(
            &node,
            &["client.mjs", &url, "interop-token"],
            &[],
            &interop_dir(),
        )
    })
    .await
    .unwrap();
    let out = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "{out}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_str(out.lines().last().unwrap()).unwrap()
}

#[tokio::test]
async fn e2e_proxy_ts_sdk_client_stdio_upstream() {
    let Some(node) = node() else { return };
    let sandbox = Sandbox::new();
    let fixture = ac_testkit::fixture_bin();
    let (_proxy, url) = proxy(
        &sandbox,
        &[
            "--upstream",
            "--",
            fixture.to_str().unwrap(),
            "--era",
            "legacy",
        ],
    )
    .await;
    let result = run_client(node, url).await;
    assert!(
        result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "echo"),
        "{result}"
    );
    assert_eq!(result["echo"]["content"][0]["text"], "interop", "{result}");
}

#[tokio::test]
async fn e2e_proxy_ts_sdk_client_http_upstream() {
    let Some(node) = node() else { return };
    let upstream = HttpFixture::start(&["--era", "legacy"]);
    let sandbox = Sandbox::new();
    let (_proxy, url) = proxy(&sandbox, &["--upstream-url", &upstream.url()]).await;
    let result = run_client(node, url).await;
    assert_eq!(result["echo"]["content"][0]["text"], "interop", "{result}");
}

#[tokio::test]
async fn e2e_proxy_spoofed_host_origin_403() {
    let sandbox = Sandbox::new();
    let fixture = ac_testkit::fixture_bin();
    let (_proxy, url) = proxy(&sandbox, &["--upstream", "--", fixture.to_str().unwrap()]).await;
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}});
    let client = support::client();
    let spoofed_host = client
        .post(&url)
        .bearer_auth("interop-token")
        .header("Host", "evil.com")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(spoofed_host.status(), 403);
    let spoofed_origin = client
        .post(&url)
        .bearer_auth("interop-token")
        .header("Origin", "http://evil.com")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(spoofed_origin.status(), 403);
}
