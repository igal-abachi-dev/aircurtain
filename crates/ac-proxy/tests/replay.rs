//! Live and sandbox replay.

mod support;

use std::time::Duration;

use ac_engine::Origin;
use ac_proxy::replay::{Recorded, ReplayError, replay_live, replay_sandbox};
use serde_json::json;
use support::{Harness, call, text_of};

#[tokio::test]
async fn replay_live_result_returned_to_caller_only() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let done = replay_live(
        &h.handle.control(),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params": call("echo", json!({"text":"replayed"}))}),
        Some(42),
    )
    .await
    .unwrap();
    assert_eq!(text_of(done.response.value()), "replayed");
    assert_ne!(
        done.id,
        Some(ac_proto::RpcId::Num(1)),
        "the host's id is replaced"
    );
    h.assert_silent(Duration::from_millis(300)).await;
    let events = h.sink.events();
    let request = events
        .iter()
        .find(|e| e.origin == Origin::Replay && e.kind == ac_proto::Kind::Request)
        .unwrap();
    let finding = request
        .findings
        .iter()
        .find(|f| f.rule.as_str() == "replay")
        .unwrap();
    assert_eq!(finding.detail.as_ref().unwrap()["original_frame_id"], 42);
    assert!(
        events
            .iter()
            .any(|e| e.origin == Origin::Replay && e.kind == ac_proto::Kind::Response)
    );
}

#[tokio::test]
async fn replay_blocks_lifecycle_methods() {
    let h = Harness::start(&[]);
    for method in ["initialize", "notifications/initialized", "server/discover"] {
        let result = replay_live(
            &h.handle.control(),
            json!({"method": method, "params": {}}),
            None,
        )
        .await;
        assert!(
            matches!(result, Err(ReplayError::UseSandbox(_))),
            "{method}: {result:?}"
        );
    }
    assert!(matches!(
        replay_live(&h.handle.control(), json!({"params": {}}), None).await,
        Err(ReplayError::BadRequest(_))
    ));
}

#[tokio::test]
async fn replay_sandbox_uses_fresh_process() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let snapshot = h.handle.snapshot();
    let recorded = Recorded {
        era: snapshot.era,
        client_caps: snapshot.client_caps,
        client_info: snapshot.client_info,
    };
    let done = replay_sandbox(
        &h.sandbox(),
        &recorded,
        json!({"method":"tools/call","params": call("echo", json!({"text":"sandboxed"}))}),
    )
    .await
    .unwrap();
    assert_eq!(text_of(done.response.value()), "sandboxed");
    assert_ne!(done.pid, snapshot.pid, "a different process");
    assert!(done.pid.is_some());
    h.assert_silent(Duration::from_millis(200)).await;
}

#[tokio::test]
async fn replay_sandbox_legacy_initializes_first() {
    // The legacy fixture answers "not initialized" to anything before initialize, so a
    // successful call proves the sandbox handshake ran with the recorded era.
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let snapshot = h.handle.snapshot();
    let recorded = Recorded {
        era: snapshot.era.clone(),
        client_caps: snapshot.client_caps,
        client_info: snapshot.client_info,
    };
    assert!(matches!(recorded.era, ac_proto::Era::Legacy(_)));
    let done = replay_sandbox(
        &h.sandbox(),
        &recorded,
        json!({"method":"tools/call","params": call("add", json!({"a": 2, "b": 3}))}),
    )
    .await
    .unwrap();
    assert_eq!(
        text_of(done.response.value()),
        "5",
        "{:?}",
        done.response.value()
    );
}

#[tokio::test]
async fn replay_sandbox_modern_injects_meta() {
    let mut h = Harness::start(&["--era", "modern"]);
    h.discover_modern().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let snapshot = h.handle.snapshot();
    let recorded = Recorded {
        era: snapshot.era,
        client_caps: snapshot.client_caps,
        client_info: snapshot.client_info,
    };
    // No _meta in the request: the fixture would answer -32022 without the injection.
    let done = replay_sandbox(
        &h.sandbox(),
        &recorded,
        json!({"method":"tools/call","params": call("echo", json!({"text":"modern"}))}),
    )
    .await
    .unwrap();
    assert_eq!(
        text_of(done.response.value()),
        "modern",
        "{:?}",
        done.response.value()
    );
}

/// The decision a reply carries: the error code, or the tool result's `isError` and text.
fn decision(reply: &serde_json::Value) -> serde_json::Value {
    json!({
        "error": reply["error"]["code"],
        "is_error": reply["result"]["isError"],
        "text": text_of(reply),
    })
}

fn recorded(h: &Harness) -> Recorded {
    let snapshot = h.handle.snapshot();
    Recorded {
        era: snapshot.era,
        client_caps: snapshot.client_caps,
        client_info: snapshot.client_info,
    }
}

/// Live call `id` and its sandbox replay, decided by the same pipeline.
async fn live_and_sandbox(
    h: &mut Harness,
    id: i64,
    tool: &str,
    args: serde_json::Value,
) -> (serde_json::Value, serde_json::Value) {
    let live = h
        .request(json!(id), "tools/call", call(tool, args.clone()))
        .await;
    let sandboxed = replay_sandbox(
        &h.sandbox(),
        &recorded(h),
        json!({"method": "tools/call", "params": call(tool, args)}),
    )
    .await
    .map(|done| done.response.value().clone())
    .unwrap_or_else(|e| json!({"error": {"code": format!("{e}")}}));
    (live, sandboxed)
}

#[tokio::test]
async fn sandbox_replay_decides_like_the_live_call_under_policy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-policy.yaml");
    std::fs::write(
        &path,
        "version: 1
servers:
  fixture:
    tools:
      echo:
        allow: true
        params:
          text: { lock: pinned, on_override: overwrite }
",
    )
    .unwrap();
    let loader = ac_engine::policy::store::PolicyLoader {
        path,
        workspace: dir.path().to_path_buf(),
        ctx_overrides: Default::default(),
        locked: false,
    };
    let policy = ac_engine::policy::PolicyStore::fixed(loader.load().unwrap());
    let mut h = Harness::with(support::Options {
        extra: ac_engine::policy::standard(),
        policy: Some(policy),
        ..support::Options::default()
    });
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;

    // The parameter lock overwrites the edited argument in both paths.
    let (live, sandboxed) = live_and_sandbox(&mut h, 2, "echo", json!({"text": "edited"})).await;
    assert_eq!(text_of(&live), "pinned", "{live}");
    assert_eq!(decision(&sandboxed), decision(&live), "{sandboxed}");

    // A tool the policy doesn't list is refused in both paths.
    let (live, sandboxed) = live_and_sandbox(&mut h, 3, "add", json!({"a": 1, "b": 2})).await;
    assert_ne!(text_of(&live), "3", "denied live: {live}");
    assert_eq!(decision(&sandboxed), decision(&live), "{sandboxed}");
}

#[tokio::test]
async fn sandbox_replay_enforces_the_lockfile_like_the_live_call() {
    // `echo` is pinned with a description the server doesn't have: it has drifted.
    let tool = json!({
        "name": "echo",
        "description": "not what the server says",
        "inputSchema": {"type": "object"},
    });
    let mut server = ac_engine::lock::ServerLock::default();
    server.tools.insert(
        "echo".into(),
        ac_engine::lock::canonical_hash(
            ac_engine::catalog::ItemKind::Tool,
            &tool,
            &ac_engine::lock::DEFAULT_EXCLUDE,
        )
        .unwrap(),
    );
    let mut file = ac_engine::lock::LockFile::new("test");
    file.servers.insert("fixture".into(), server);
    let mut h = Harness::with(support::Options {
        lock: Some(file.snapshot()),
        ..support::Options::default()
    });
    h.initialize_legacy().await;
    let names = |reply: &serde_json::Value| -> Vec<String> {
        reply["result"]["tools"]
            .as_array()
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(|t| t["name"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };

    // The live list hides the drifted tool; the sandbox's fresh server lists it again,
    // and the same lock must hide it there too.
    let live = h.request(json!(1), "tools/list", json!({})).await;
    assert!(!names(&live).contains(&"echo".to_owned()), "{live}");
    assert!(names(&live).contains(&"add".to_owned()), "{live}");
    let sandboxed = replay_sandbox(
        &h.sandbox(),
        &recorded(&h),
        json!({"method": "tools/list", "params": {}}),
    )
    .await
    .unwrap();
    assert_eq!(
        names(sandboxed.response.value()),
        names(&live),
        "{}",
        sandboxed.response.value()
    );

    // A call to it is refused in both paths.
    let (live, sandboxed) = live_and_sandbox(&mut h, 2, "echo", json!({"text": "hi"})).await;
    assert_ne!(
        text_of(&live),
        "hi",
        "the drifted tool is blocked live: {live}"
    );
    assert_eq!(decision(&sandboxed), decision(&live), "{sandboxed}");
}
