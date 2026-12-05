//! The session actor: passthrough in both eras, byte identity, holds, synthetic routing,
//! backpressure.

mod support;

use std::time::{Duration, Instant};

use ac_engine::{FrameStatus, Origin};
use ac_proto::Direction;
use serde_json::json;
use support::{Harness, HoldSlow, Options, call, text_of};

async fn list_and_echo(h: &mut Harness) {
    let tools = h.request(json!(1), "tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"echo"), "{tools}");
    let echo = h
        .request(
            json!("two"),
            "tools/call",
            call("echo", json!({"text":"hi"})),
        )
        .await;
    assert_eq!(text_of(&echo), "hi", "{echo}");
}

#[tokio::test]
async fn session_passthrough_legacy() {
    let mut h = Harness::start(&[]);
    let init = h.initialize_legacy().await;
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    list_and_echo(&mut h).await;
    let snapshot = h.handle.snapshot();
    assert!(matches!(snapshot.era, ac_proto::Era::Legacy(_)));
    assert!(snapshot.initialized);
}

#[tokio::test]
async fn session_passthrough_modern() {
    let mut h = Harness::start(&["--era", "modern"]);
    let discover = h.discover_modern().await;
    assert_eq!(discover["result"]["supportedVersions"][0], "2026-07-28");
    list_and_echo(&mut h).await;
    assert!(matches!(h.handle.snapshot().era, ac_proto::Era::Modern(_)));
}

#[tokio::test]
async fn session_bytes_identical_when_no_mutation() {
    let mut h = Harness::start(&[]);
    // Key order and spacing the session must not normalize.
    h.send_raw(bytes::Bytes::from_static(
        br#"{"id":0, "jsonrpc":"2.0","method":"initialize","params":{"protocolVersion":"2025-11-25","clientInfo":{"version":"0","name":"t"},"capabilities":{}}}"#,
    ))
    .await;
    let mut received = vec![h.recv_raw().await];
    h.notify("notifications/initialized", json!({})).await;
    h.send_request(json!(1), "tools/list", json!({})).await;
    received.push(h.recv_raw().await);
    h.send_request(
        json!(2),
        "tools/call",
        call("echo", json!({"text":"ünïcode ✓"})),
    )
    .await;
    received.push(h.recv_raw().await);
    // What the fixture wrote: the raw ingress bytes of every server→host frame.
    let mut written: Vec<bytes::Bytes> = Vec::new();
    for _ in 0..50 {
        written = h
            .sink
            .events()
            .into_iter()
            .filter(|e| e.dir == Direction::ServerToHost)
            .map(|e| e.raw)
            .collect();
        if written.len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(received, written);
    // The host→server side is byte-identical too: the trace shows no rewrite.
    for event in h.sink.events() {
        assert_eq!(event.status, FrameStatus::Allowed, "{event:?}");
        assert!(event.final_.is_none());
    }
}

#[tokio::test]
async fn session_held_request_does_not_block_others() {
    let mut h = Harness::with(Options {
        extra: vec![HoldSlow::new(Some(Duration::from_millis(500)))],
        ..Options::default()
    });
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let started = Instant::now();
    h.send_request(json!("held"), "tools/call", call("slow", json!({"ms": 1})))
        .await;
    h.send_request(
        json!("quick"),
        "tools/call",
        call("echo", json!({"text":"fast"})),
    )
    .await;
    let first = h.recv().await;
    assert_eq!(
        first["id"], "quick",
        "echo must not wait for the held call: {first}"
    );
    assert!(started.elapsed() < Duration::from_millis(450));
    let held = h.recv().await;
    assert_eq!(held["id"], "held");
    assert_eq!(text_of(&held), "done");
    assert!(started.elapsed() >= Duration::from_millis(500));
}

#[tokio::test]
async fn session_synthetic_response_never_reaches_host() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    let reply = h
        .handle
        .synthetic(
            json!({"method":"tools/list","params":{}}),
            Origin::Replay,
            Vec::new(),
        )
        .await
        .unwrap();
    let ac_proto::RpcId::Str(id) = &reply.id else {
        panic!()
    };
    assert!(id.starts_with("ac~"));
    let frame = tokio::time::timeout(Duration::from_secs(10), reply.response)
        .await
        .unwrap()
        .unwrap();
    assert!(frame.result().unwrap()["tools"].is_array());
    h.assert_silent(Duration::from_millis(300)).await;
    let events = h.sink.events();
    let traced = events.iter().filter(|e| e.origin == Origin::Replay).count();
    assert_eq!(
        traced, 2,
        "the synthetic request and its response are traced as replay"
    );
}

fn rss_bytes() -> u64 {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut system = System::new().unwrap();
    let pid = Pid::from_u32(std::process::id());
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).map_or(0, sysinfo::Process::memory)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_backpressure_is_bounded() {
    let mut h = Harness::start(&["--behaviour", "oversize=4096"]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let before = rss_bytes();
    let inbox = h.inbox.clone();
    let seq = h.seq.clone();
    // Flood: 3000 calls whose 4 KiB answers nobody reads for 2 s.
    let sender = tokio::spawn(async move {
        for n in 0..3000 {
            let raw = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":format!("f{n}"),"method":"tools/call","params":{"name":"echo","arguments":{"text":"x"}}})).unwrap();
            let meta = ac_proto::FrameMeta::new(
                seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                ac_proto::Transport::Stdio,
            );
            let frame = ac_proto::Frame::decode(
                raw.into(),
                Direction::HostToServer,
                meta,
                &ac_proto::Limits::default(),
            )
            .unwrap();
            if inbox
                .send(ac_proxy::stdio::Inbound::Frame(frame))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    let growth = rss_bytes().saturating_sub(before);
    assert!(growth < 20 << 20, "memory grew by {} MiB", growth >> 20);
    // Reading again drains the backlog; the session is still healthy.
    let mut drained = 0;
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_secs(2), h.out.recv()).await {
        drained += 1;
    }
    assert!(drained >= 1024, "only {drained} frames drained");
    sender.abort();
    let ping = h.request(json!("ping"), "ping", json!({})).await;
    assert_eq!(ping["result"], json!({}));
}

/// Threat rows 10 and 16 at the link level: a host line that isn't strict JSON gets
/// `-32700`, one over the frame cap gets `-32012`, both with `id: null`; nothing reaches
/// the server and the session keeps serving.
#[tokio::test]
async fn host_malformed_and_oversize_lines_answered() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.inbox
        .send(ac_proxy::stdio::Inbound::Malformed {
            raw: bytes::Bytes::from_static(br#"{"id":1,"id":2}"#),
            error: "duplicate key id".into(),
        })
        .await
        .unwrap();
    let reply = h.recv().await;
    assert_eq!(reply["error"]["code"], -32700, "{reply}");
    assert!(reply["id"].is_null(), "{reply}");
    h.inbox
        .send(ac_proxy::stdio::Inbound::Oversize { len: 64 << 20 })
        .await
        .unwrap();
    let reply = h.recv().await;
    assert_eq!(reply["error"]["code"], -32012, "{reply}");
    assert!(reply["id"].is_null(), "{reply}");
    let echo = h
        .request(
            json!(5),
            "tools/call",
            call("echo", json!({"text": "still"})),
        )
        .await;
    assert!(text_of(&echo).contains("still"), "{echo}");
}
