//! Cancellation and crash semantics over stdio (plan §8.5).

mod support;

use std::time::Duration;

use ac_proxy::ExitReason;
use serde_json::json;
use support::{Harness, HoldSlow, Options, call, text_of};

#[tokio::test]
async fn cancel_forwards_to_child() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    h.send_request(json!("s"), "tools/call", call("slow", json!({"ms": 2000})))
        .await;
    h.notify(
        "notifications/cancelled",
        json!({"requestId": "s", "reason": "user"}),
    )
    .await;
    h.log_line("notification notifications/cancelled").await;
}

#[tokio::test]
async fn cancel_of_parked_request_drops_silently() {
    let mut h = Harness::with(Options {
        extra: vec![HoldSlow::new(None)],
        ..Options::default()
    });
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    h.send_request(json!(7), "tools/call", call("slow", json!({"ms": 1})))
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    h.notify("notifications/cancelled", json!({"requestId": 7}))
        .await;
    h.assert_silent(Duration::from_millis(400)).await;
    // Neither the request nor the cancel reached the server.
    while let Ok(log) = h.logs.try_recv() {
        assert!(!log.line.contains("cancelled"), "{}", log.line);
    }
    // The id is free again.
    let echo = h
        .request(
            json!(7),
            "tools/call",
            call("echo", json!({"text":"again"})),
        )
        .await;
    assert_eq!(text_of(&echo), "again", "{echo}");
}

#[tokio::test]
async fn late_response_forwarded_with_finding_modern() {
    let mut h = Harness::start(&["--era", "modern"]);
    h.discover_modern().await;
    h.request(json!(1), "tools/list", json!({})).await;
    h.send_request(
        json!("late"),
        "tools/call",
        call("slow", json!({"ms": 300})),
    )
    .await;
    h.notify("notifications/cancelled", json!({"requestId": "late"}))
        .await;
    let response = h.response(&json!("late")).await;
    assert_eq!(
        text_of(&response),
        "done",
        "the late response is still forwarded"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    let flagged = h.sink.events().into_iter().any(|e| {
        e.kind == ac_proto::Kind::Response
            && e.findings
                .iter()
                .any(|f| f.rule.as_str() == ac_proxy::session::RULE_LATE_MESSAGE)
    });
    assert!(flagged, "a late_message finding is recorded");
}

#[tokio::test]
async fn child_crash_fails_inflight_with_32014() {
    let mut h = Harness::start(&["--behaviour", "crash-on=echo"]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    h.send_request(json!("a"), "tools/call", call("slow", json!({"ms": 5000})))
        .await;
    h.send_request(
        json!("b"),
        "tools/call",
        call("echo", json!({"text":"boom"})),
    )
    .await;
    let mut failed = Vec::new();
    for _ in 0..2 {
        let frame = h.recv().await;
        assert_eq!(frame["error"]["code"], -32014, "{frame}");
        failed.push(frame["id"].clone());
    }
    failed.sort_by_key(ToString::to_string);
    assert_eq!(failed, [json!("a"), json!("b")]);
    let exit = tokio::time::timeout(Duration::from_secs(10), h.handle.join())
        .await
        .unwrap();
    assert_eq!(exit.reason, ExitReason::ChildExited);
    assert_eq!(
        exit.child.unwrap().code,
        Some(3),
        "the legacy session exits with the child's code"
    );
}

#[tokio::test]
async fn modern_restart_respawns_child() {
    let mut h = Harness::with(Options {
        args: vec![
            "--era".into(),
            "modern".into(),
            "--behaviour".into(),
            "crash-on=echo".into(),
        ],
        restart: true,
        ..Options::default()
    });
    h.discover_modern().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let first = h.handle.snapshot().pid.unwrap();
    let crashed = h
        .request(json!(2), "tools/call", call("echo", json!({"text":"x"})))
        .await;
    assert_eq!(crashed["error"]["code"], -32014, "{crashed}");
    for _ in 0..100 {
        if h.handle.snapshot().pid.is_some_and(|p| p != first) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let second = h.handle.snapshot().pid.unwrap();
    assert_ne!(first, second, "a new process");
    let add = h
        .request(json!(3), "tools/call", call("add", json!({"a": 1, "b": 2})))
        .await;
    assert_eq!(text_of(&add), "3", "{add}");
    assert!(!h.handle.is_finished());
}

#[tokio::test]
async fn upstream_timeout_answers_the_host_and_cancels_upstream() {
    let mut h = Harness::with(Options {
        upstream_timeout: Some(Duration::from_secs(1)),
        ..Options::default()
    });
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    let started = std::time::Instant::now();
    h.send_request(json!("t"), "tools/call", call("slow", json!({"ms": 30000})))
        .await;
    let reply = h.response(&json!("t")).await;
    assert_eq!(reply["error"]["code"], -32013, "{reply}");
    assert_eq!(reply["error"]["data"]["aircurtain"]["code"], "AC_TIMEOUT");
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(900) && waited < Duration::from_secs(10),
        "{waited:?}"
    );
    // The server was told to stop.
    h.log_line("notification notifications/cancelled").await;
    // The session goes on; nothing else arrives for the timed-out request.
    let echo = h
        .request(
            json!(2),
            "tools/call",
            call("echo", json!({"text": "still here"})),
        )
        .await;
    assert_eq!(text_of(&echo), "still here");
    h.assert_silent(Duration::from_millis(500)).await;
}

#[tokio::test]
async fn upstream_timeout_does_not_count_the_approval_wait() {
    let mut h = Harness::with(Options {
        extra: vec![HoldSlow::new(Some(Duration::from_millis(1500)))],
        upstream_timeout: Some(Duration::from_secs(1)),
        ..Options::default()
    });
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    // Held 1.5 s, longer than the limit, then answered at once by the server.
    let reply = h
        .request(json!(2), "tools/call", call("slow", json!({"ms": 10})))
        .await;
    assert!(reply.get("error").is_none(), "{reply}");
}
