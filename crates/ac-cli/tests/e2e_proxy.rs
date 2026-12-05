//! `proxy` against the official MCP TypeScript SDK clients (plan §17 conformance), plus
//! DNS-rebinding spoofs (threat model #24). The legacy era (2025-11-25) uses SDK v1
//! (`@modelcontextprotocol/sdk`, client.mjs); the modern era (2026-07-28) uses SDK v2
//! (`@modelcontextprotocol/client`, client-v2.mjs). The interop part skips when Node or
//! the SDKs (`pnpm install` in crates/ac-testkit/interop) are missing.

mod support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::{Child, HttpFixture, Sandbox, bin, free_port, spawn_in};

fn interop_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../ac-testkit/interop")
}

/// The official SDK packages: v1 for the legacy era, v2 for the modern era, and the
/// official reference server (built on SDK v2, both eras).
const SDK_V1: &str = "sdk";
const SDK_V2: &str = "client";
const EVERYTHING: &str = "server-everything";

/// `node <server-everything> stdio`, from the pinned interop dependency.
fn everything_upstream() -> Vec<String> {
    let entry =
        interop_dir().join("node_modules/@modelcontextprotocol/server-everything/dist/index.js");
    vec![
        "--upstream".into(),
        "--".into(),
        "node".into(),
        entry.to_string_lossy().into_owned(),
        "stdio".into(),
    ]
}

/// Node, when it and the SDK `package` are installed. Otherwise the interop test skips,
/// unless `AC_REQUIRE_INTEROP` is set (CI), where a missing SDK is a failure.
fn node(package: &str) -> Option<PathBuf> {
    let required = std::env::var_os("AC_REQUIRE_INTEROP").is_some();
    let sdk = interop_dir()
        .join("node_modules/@modelcontextprotocol")
        .join(package);
    let reason = if !sdk.is_dir() {
        Some("run `pnpm install` in crates/ac-testkit/interop")
    } else {
        None
    };
    let node = which::which("node").ok();
    let reason = reason.or(node.is_none().then_some("node is not on PATH"));
    if let Some(reason) = reason {
        assert!(!required, "AC_REQUIRE_INTEROP is set but {reason}");
        eprintln!("skipping interop: {reason}");
        return None;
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
    run_script(node, vec!["client.mjs".into(), url, "interop-token".into()]).await
}

/// Runs the SDK v2 client; `mode` is `pin` (2026-07-28 only) or `auto` (probe, then fall
/// back to the legacy handshake).
async fn run_client_v2(node: PathBuf, url: String, mode: &str) -> Value {
    run_script(
        node,
        vec![
            "client-v2.mjs".into(),
            url,
            "interop-token".into(),
            mode.into(),
        ],
    )
    .await
}

/// The v2 client with a plan for server-everything's tools.
async fn run_client_v2_everything(node: PathBuf, url: String, mode: &str) -> Value {
    let plan = json!({
        "echo": {"name": "echo", "arguments": {"message": "interop"}},
        "ask": "trigger-elicitation-request",
    });
    run_script(
        node,
        vec![
            "client-v2.mjs".into(),
            url,
            "interop-token".into(),
            mode.into(),
            plan.to_string(),
        ],
    )
    .await
}

async fn run_script(node: PathBuf, args: Vec<String>) -> Value {
    let output = tokio::task::spawn_blocking(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        support::run_in(&node, &args, &[], &interop_dir())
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
    let Some(node) = node(SDK_V1) else { return };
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
    let Some(node) = node(SDK_V1) else { return };
    let upstream = HttpFixture::start(&["--era", "legacy"]);
    let sandbox = Sandbox::new();
    let (_proxy, url) = proxy(&sandbox, &["--upstream-url", &upstream.url()]).await;
    let result = run_client(node, url).await;
    assert_eq!(result["echo"]["content"][0]["text"], "interop", "{result}");
}

/// The modern-era checks: 2026-07-28 negotiated, the catalog and a plain call pass, and
/// the fixture's multi-round-trip `ask` tool comes back `input_required`, the SDK answers
/// its elicitation and retries, and the retry (carrying `inputResponses` and the
/// `requestState`) succeeds through the proxy.
fn assert_modern(result: &Value) {
    assert_eq!(result["protocolVersion"], "2026-07-28", "{result}");
    let tools = result["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t == "echo"), "{result}");
    assert_eq!(result["echo"]["content"][0]["text"], "interop", "{result}");
    assert_eq!(
        result["ask"]["result"]["content"][0]["text"], "hello interop",
        "{result}"
    );
    assert_eq!(
        result["ask"]["elicitations"],
        json!(["Your name?"]),
        "{result}"
    );
}

#[tokio::test]
async fn e2e_proxy_ts_sdk_v2_modern_stdio_upstream() {
    let Some(node) = node(SDK_V2) else { return };
    let sandbox = Sandbox::new();
    let fixture = ac_testkit::fixture_bin();
    let (_proxy, url) = proxy(
        &sandbox,
        &[
            "--upstream",
            "--",
            fixture.to_str().unwrap(),
            "--era",
            "modern",
        ],
    )
    .await;
    assert_modern(&run_client_v2(node.clone(), url.clone(), "pin").await);
    // Auto negotiation finds the modern era too.
    assert_modern(&run_client_v2(node, url, "auto").await);
}

#[tokio::test]
async fn e2e_proxy_ts_sdk_v2_modern_http_upstream() {
    let Some(node) = node(SDK_V2) else { return };
    let upstream = HttpFixture::start(&["--era", "modern"]);
    let sandbox = Sandbox::new();
    let (_proxy, url) = proxy(&sandbox, &["--upstream-url", &upstream.url()]).await;
    assert_modern(&run_client_v2(node.clone(), url.clone(), "pin").await);
    assert_modern(&run_client_v2(node, url, "auto").await);
}

/// SDK v2 in auto mode against a legacy server: the server/discover probe fails through
/// the proxy and the client falls back to the 2025-11-25 initialize handshake.
#[tokio::test]
async fn e2e_proxy_ts_sdk_v2_falls_back_to_legacy() {
    let Some(node) = node(SDK_V2) else { return };
    let upstream = HttpFixture::start(&["--era", "legacy"]);
    let sandbox = Sandbox::new();
    let (_proxy, url) = proxy(&sandbox, &["--upstream-url", &upstream.url()]).await;
    let result = run_client_v2(node, url, "auto").await;
    assert_eq!(result["protocolVersion"], "2025-11-25", "{result}");
    assert_eq!(result["echo"]["content"][0]["text"], "interop", "{result}");
    assert_eq!(result["ask"], Value::Null, "{result}");
}

/// The official reference server (`@modelcontextprotocol/server-everything` 2.4.0, built on
/// SDK v2) behind `proxy`, with the official v2 client on 2026-07-28: the catalog, a
/// call, and the server's form elicitation answered through a multi-round-trip retry.
/// Neither end is our code, so this checks the proxy against independent
/// implementations of both sides of the modern protocol.
#[tokio::test]
async fn e2e_proxy_official_server_everything_modern() {
    let (Some(node), Some(_)) = (node(SDK_V2), node(EVERYTHING)) else {
        return;
    };
    let sandbox = Sandbox::new();
    let upstream = everything_upstream();
    let upstream: Vec<&str> = upstream.iter().map(String::as_str).collect();
    let (_proxy, url) = proxy(&sandbox, &upstream).await;
    let result = run_client_v2_everything(node, url, "pin").await;
    assert_eq!(result["protocolVersion"], "2026-07-28", "{result}");
    let tools = result["tools"].as_array().unwrap();
    assert!(
        tools.iter().any(|t| t == "trigger-elicitation-request"),
        "{result}"
    );
    assert_eq!(
        result["echo"]["content"][0]["text"], "Echo: interop",
        "{result}"
    );
    assert_eq!(
        result["ask"]["elicitations"],
        json!(["Please provide inputs for the following fields:"]),
        "{result}"
    );
    let summary = result["ask"]["result"]["content"][1]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(summary.contains("Name: interop"), "{result}");
}

/// The same reference server with the official v1 client, on 2025-11-25.
#[tokio::test]
async fn e2e_proxy_official_server_everything_legacy() {
    let (Some(node), Some(_)) = (node(SDK_V1), node(EVERYTHING)) else {
        return;
    };
    let sandbox = Sandbox::new();
    let upstream = everything_upstream();
    let upstream: Vec<&str> = upstream.iter().map(String::as_str).collect();
    let (_proxy, url) = proxy(&sandbox, &upstream).await;
    let plan = json!({"echo": {"name": "echo", "arguments": {"message": "interop"}}});
    let result = run_script(
        node,
        vec![
            "client.mjs".into(),
            url,
            "interop-token".into(),
            plan.to_string(),
        ],
    )
    .await;
    assert_eq!(result["protocolVersion"], "2025-11-25", "{result}");
    assert_eq!(
        result["echo"]["content"][0]["text"], "Echo: interop",
        "{result}"
    );
}

/// One of the three servers the comparison runs: the same three roles (a lookup, a
/// question for the user, a failure) under each server's own tool names.
struct Peer {
    label: &'static str,
    /// The `--upstream -- …` command, or `None` when its runtime isn't installed.
    command: Option<Vec<String>>,
    lookup: Value,
    lookup_text: &'static str,
    ask: &'static str,
    fail: &'static str,
}

/// The Python interop server's interpreter, from `uv sync` in crates/ac-testkit/interop-py.
fn python() -> Option<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ac-testkit/interop-py");
    let venv = dir.join(".venv");
    let python = [venv.join("Scripts/python.exe"), venv.join("bin/python")]
        .into_iter()
        .find(|p| p.is_file());
    if python.is_none() {
        assert!(
            std::env::var_os("AC_REQUIRE_INTEROP").is_none(),
            "AC_REQUIRE_INTEROP is set but the Python interop server isn't installed (uv sync in crates/ac-testkit/interop-py)"
        );
        eprintln!("skipping the Python server: run `uv sync` in crates/ac-testkit/interop-py");
    }
    python
}

fn peers() -> Vec<Peer> {
    let fixture = ac_testkit::fixture_bin().to_string_lossy().into_owned();
    let node_ok = node(SDK_V2).is_some();
    let py_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ac-testkit/interop-py");
    vec![
        Peer {
            label: "ac-fixture (Rust, ours)",
            command: Some(vec![fixture, "--era".into(), "modern".into()]),
            lookup: json!({"name": "echo", "arguments": {"text": "interop"}}),
            lookup_text: "interop",
            ask: "ask",
            fail: "fail",
        },
        Peer {
            label: "TypeScript SDK v2 (@modelcontextprotocol/server)",
            command: node_ok.then(|| {
                vec![
                    "node".into(),
                    interop_dir()
                        .join("server-ts.mjs")
                        .to_string_lossy()
                        .into_owned(),
                    "stdio".into(),
                ]
            }),
            lookup: json!({"name": "find_customer", "arguments": {"email": "ada@example.com"}}),
            lookup_text: "Ada",
            ask: "greet",
            fail: "fail",
        },
        Peer {
            label: "Python SDK v2 (mcp MCPServer)",
            command: python().map(|python| {
                vec![
                    python.to_string_lossy().into_owned(),
                    py_dir.join("server.py").to_string_lossy().into_owned(),
                    "stdio".into(),
                ]
            }),
            lookup: json!({"name": "find_customer", "arguments": {"email": "ada@example.com"}}),
            lookup_text: "Ada",
            ask: "greet",
            fail: "fail",
        },
    ]
}

/// The same scenario against our Rust fixture and against servers built on the official
/// TypeScript and Python SDKs v2, each behind `proxy` (stdio upstream), with the official
/// v2 client pinned to 2026-07-28 and the v1 client on 2025-11-25. Every server must
/// behave the same way through the proxy: the catalog, a lookup, a question answered
/// through a multi-round-trip retry (modern), and a failure that arrives as an `isError`
/// result. What differs by SDK (optional-field schemas, error wording, cache hints) is
/// printed as a comparison table.
#[tokio::test]
async fn e2e_proxy_three_servers_compared() {
    let (Some(node_v2), Some(node_v1)) = (node(SDK_V2), node(SDK_V1)) else {
        return;
    };
    let mut table = vec![format!(
        "{:<50} | {:<12} | {:<44} | {}",
        "server", "era", "optional param schema", "error text"
    )];
    for peer in peers() {
        let Some(command) = peer.command.clone() else {
            continue;
        };
        let sandbox = Sandbox::new();
        let mut upstream = vec!["--upstream".to_owned(), "--".to_owned()];
        upstream.extend(command);
        let upstream: Vec<&str> = upstream.iter().map(String::as_str).collect();
        let (_proxy, url) = proxy(&sandbox, &upstream).await;
        let label = peer.label;

        // Modern era, the official v2 client.
        let plan = json!({"echo": peer.lookup, "ask": peer.ask, "fail": peer.fail});
        let modern = run_script(
            node_v2.clone(),
            vec![
                "client-v2.mjs".into(),
                url.clone(),
                "interop-token".into(),
                "pin".into(),
                plan.to_string(),
            ],
        )
        .await;
        assert_eq!(modern["protocolVersion"], "2026-07-28", "{label}: {modern}");
        check_common(label, &peer, &modern);
        assert_eq!(
            modern["ask"]["result"]["content"][0]["text"], "hello interop",
            "{label}: the multi-round-trip question: {modern}"
        );
        assert_eq!(
            modern["ask"]["elicitations"],
            json!(["Your name?"]),
            "{label}: {modern}"
        );
        table.push(row(label, "2026-07-28", &peer, &modern));

        // Legacy era, the official v1 client (the fixture answers it on its modern build
        // only for the modern era, so it is skipped there).
        if label.starts_with("ac-fixture") {
            continue;
        }
        let plan = json!({"echo": peer.lookup, "fail": peer.fail});
        let legacy = run_script(
            node_v1.clone(),
            vec![
                "client.mjs".into(),
                url,
                "interop-token".into(),
                plan.to_string(),
            ],
        )
        .await;
        assert_eq!(legacy["protocolVersion"], "2025-11-25", "{label}: {legacy}");
        check_common(label, &peer, &legacy);
        table.push(row(label, "2025-11-25", &peer, &legacy));
    }
    eprintln!("\n{}\n", table.join("\n"));
}

/// What every server must do the same way, in either era.
fn check_common(label: &str, peer: &Peer, result: &Value) {
    let tools = result["tools"].as_array().unwrap();
    for name in [peer.lookup["name"].as_str().unwrap(), peer.fail] {
        assert!(
            tools.iter().any(|t| t == name),
            "{label}: no {name}: {result}"
        );
    }
    for def in result["toolDefs"].as_array().unwrap() {
        assert_eq!(
            def["inputSchema"]["type"], "object",
            "{label}: inputSchema must be an object schema: {def}"
        );
    }
    assert_ne!(result["echo"]["isError"], true, "{label}: {result}");
    let text = result["echo"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(text.contains(peer.lookup_text), "{label}: lookup: {result}");
    assert_eq!(result["fail"]["isError"], true, "{label}: fail: {result}");
    let error = result["fail"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        !error.is_empty(),
        "{label}: an error without text: {result}"
    );
}

fn row(label: &str, era: &str, peer: &Peer, result: &Value) -> String {
    let lookup = peer.lookup["name"].as_str().unwrap_or_default();
    let def = result["toolDefs"]
        .as_array()
        .and_then(|defs| defs.iter().find(|d| d["name"] == lookup))
        .cloned()
        .unwrap_or_default();
    let optional = def["inputSchema"]["properties"]
        .as_object()
        .and_then(|props| {
            let required = def["inputSchema"]["required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            props
                .iter()
                .find(|(name, _)| !required.iter().any(|r| r == *name))
                .map(|(name, schema)| format!("{name}: {schema}"))
        })
        .unwrap_or_else(|| "(none)".into());
    let optional: String = optional.chars().take(44).collect();
    let error = result["fail"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    format!("{label:<50} | {era:<12} | {optional:<44} | {error}")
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
