//! E12-EN03-T03: server-directed faults through the real session, against the fixture.

use std::{sync::Arc, time::Duration};

use ac_bench::chaos::{
    plan::MalformedKind,
    server::{BenchServer, BenchTarget, default_deps},
    transport::RESTART_ERROR,
};
use ac_engine::{PolicyMode, policy::PolicyStore};
use ac_proxy::process::{CommandSpec, ResolvedCommand, resolve};
use serde_json::json;

const T: Duration = Duration::from_secs(20);

fn fixture(args: &[&str]) -> ResolvedCommand {
    let spec = CommandSpec {
        program: ac_testkit::fixture_bin().display().to_string(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        env: Vec::new(),
        cwd: None,
    };
    resolve(&spec, &std::env::var_os("PATH").unwrap_or_default()).unwrap()
}

async fn start(args: &[&str]) -> BenchServer {
    let deps = default_deps(PolicyStore::dev(), Arc::default());
    BenchServer::start(
        &BenchTarget::Command(fixture(args)),
        "fx",
        PolicyMode::Dev,
        deps,
        T,
    )
    .await
    .unwrap()
}

async fn echo(server: &BenchServer, text: &str) -> serde_json::Value {
    server
        .host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": text}}),
            T,
        )
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_malformed_frame_server_survives() {
    for era in ["legacy", "modern"] {
        let server = start(&["--era", era]).await;
        assert_eq!(server.host.modern(), era == "modern");
        assert!(server.tool("echo").is_some(), "{:?}", server.tools);
        for kind in [
            MalformedKind::Truncated,
            MalformedKind::InvalidUtf8,
            MalformedKind::WrongVersion,
        ] {
            assert!(
                server.chaos.as_ref().unwrap().malformed(kind).await,
                "{kind:?}"
            );
            assert!(server.host.probe().await, "{era}: unhealthy after {kind:?}");
            let reply = echo(&server, "still here").await;
            assert_eq!(
                reply["result"]["content"][0]["text"], "still here",
                "{reply}"
            );
        }
        assert!(server.alive());
        server.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_cancel_then_healthy() {
    let server = start(&["--era", "modern"]).await;
    let (id, rx) = server
        .host
        .start(
            "tools/call",
            json!({"name": "slow", "arguments": {"ms": 400}}),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    server.host.cancel(id).await.unwrap();
    drop(rx);
    assert!(server.host.probe().await, "healthy right after the cancel");
    // The fixture ignores cancellation, so its answer arrives late and is recorded.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(server.host.late(id), "the fixture answers after the cancel");
    // slow_reader: the next answer waits for the pause to end.
    server
        .chaos
        .as_ref()
        .unwrap()
        .slow_reader(Duration::from_millis(300))
        .await;
    let started = std::time::Instant::now();
    let reply = echo(&server, "slow").await;
    assert_eq!(reply["result"]["content"][0]["text"], "slow");
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "{:?}",
        started.elapsed()
    );
    assert!(server.host.probe().await);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chaos_restart_modern_only() {
    // Modern: the call in flight fails fast, the new server answers.
    let server = start(&["--era", "modern"]).await;
    let (id, rx) = server
        .host
        .start(
            "tools/call",
            json!({"name": "slow", "arguments": {"ms": 5000}}),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let started = std::time::Instant::now();
    assert_eq!(server.restart().await, Ok(true));
    let reply = server.host.wait(id, rx, T).await.unwrap();
    assert_eq!(reply["error"]["code"], RESTART_ERROR, "{reply}");
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(server.host.probe().await, "healthy after the restart");
    assert_eq!(
        echo(&server, "again").await["result"]["content"][0]["text"],
        "again"
    );
    server.stop().await;
    // Legacy: never restarted.
    let server = start(&["--era", "legacy"]).await;
    assert_eq!(server.restart().await, Ok(false));
    assert!(server.host.probe().await);
    assert_eq!(
        echo(&server, "same").await["result"]["content"][0]["text"],
        "same"
    );
    server.stop().await;
}
