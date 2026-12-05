//! E12-EN05-T01: `ChaosCallout`, message-level faults toward the host.
#![allow(
    clippy::result_large_err,
    reason = "a held frame comes back as the error side"
)]

mod support;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use ac_engine::callouts::chaos::{
    CHAOS_429_CODE, CHAOS_ERROR_CODE, ChaosCallout, ChaosErrorKind, ChaosProfile, ErrorRate,
    LatencyFault,
};
use ac_proto::{Direction, Method};
use serde_json::json;
use support::{Got, Harness, policy};

fn harness(profile: ChaosProfile, seed: u64) -> Harness {
    Harness::new(
        policy("version: 1\nservers:\n  srv:\n    tools:\n      \"*\": { allow: true }\n"),
        vec![Arc::new(ChaosCallout::new(profile, seed))],
    )
}

fn call(h: &Harness, id: u64) -> Result<Got, ac_engine::Parked> {
    let body = json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                      "params": {"name": "query", "arguments": {}}});
    h.step(h.ctx(None), Direction::HostToServer, &body)
        .map(|sent| sent.got)
}

fn errors(kind: ChaosErrorKind, seed: u64) -> Vec<u64> {
    let h = harness(
        ChaosProfile {
            error_rate: Some(ErrorRate { p: 0.3, kind }),
            ..ChaosProfile::default()
        },
        seed,
    );
    (1..=300)
        .filter(|id| matches!(call(&h, *id), Ok(Got::Reply(_))))
        .collect()
}

#[test]
fn chaos_callout_error_rate_deterministic() {
    let first = errors(ChaosErrorKind::RpcError, 42);
    assert_eq!(
        first,
        errors(ChaosErrorKind::RpcError, 42),
        "same seed, same faults"
    );
    assert_ne!(
        first,
        errors(ChaosErrorKind::RpcError, 7),
        "another seed, other faults"
    );
    assert!(
        (60..=120).contains(&first.len()),
        "about 30 %: {}",
        first.len()
    );
    // The kinds.
    let h = harness(
        ChaosProfile {
            error_rate: Some(ErrorRate {
                p: 1.0,
                kind: ChaosErrorKind::RpcError,
            }),
            ..ChaosProfile::default()
        },
        1,
    );
    let sent = h.call("query", json!({}));
    assert_eq!(sent.got.deny_code(), i64::from(CHAOS_ERROR_CODE));
    assert!(sent.finding("chaos").unwrap().message.contains("rpc_error"));
    // Lifecycle and list requests are never faulted.
    h.request("tools/list", json!({})).got.forwarded();
    let h = harness(
        ChaosProfile {
            error_rate: Some(ErrorRate {
                p: 1.0,
                kind: ChaosErrorKind::ToolError,
            }),
            ..ChaosProfile::default()
        },
        1,
    );
    let reply = h.call("query", json!({})).got.reply().clone();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let h = harness(
        ChaosProfile {
            error_rate: Some(ErrorRate {
                p: 1.0,
                kind: ChaosErrorKind::Http429,
            }),
            ..ChaosProfile::default()
        },
        1,
    );
    let sent = h.call("query", json!({}));
    assert_eq!(sent.got.deny_code(), i64::from(CHAOS_429_CODE));
    assert!(sent.got.deny_message().contains("Retry-After"));
    // p = 0: nothing.
    let h = harness(
        ChaosProfile {
            error_rate: Some(ErrorRate {
                p: 0.0,
                kind: ChaosErrorKind::RpcError,
            }),
            ..ChaosProfile::default()
        },
        1,
    );
    h.call("query", json!({})).got.forwarded();
}

#[tokio::test]
async fn chaos_callout_latency_holds() {
    let h = harness(
        ChaosProfile {
            latency: Some(LatencyFault {
                p: 1.0,
                ms: [60, 80],
            }),
            ..ChaosProfile::default()
        },
        3,
    );
    let started = Instant::now();
    let parked = match call(&h, 1) {
        Err(parked) => parked,
        Ok(got) => panic!("not held: {got:?}"),
    };
    let sent = h.resume(parked).await;
    let waited = started.elapsed();
    assert!(waited >= Duration::from_millis(55), "{waited:?}");
    assert!(waited < Duration::from_secs(2), "{waited:?}");
    sent.got.forwarded();
    // reorder: a seeded delay within the window, also a hold.
    let h = harness(
        ChaosProfile {
            reorder: Some(1.0),
            ..ChaosProfile::default()
        },
        3,
    );
    let parked = call(&h, 2).expect_err("held");
    h.resume(parked).await.got.forwarded();
}

#[test]
fn chaos_callout_timeout_never_answers() {
    let h = harness(
        ChaosProfile {
            timeout: Some(1.0),
            drop_notification: Some(1.0),
            ..ChaosProfile::default()
        },
        5,
    );
    // The request still goes upstream…
    let sent = h.call("query", json!({}));
    sent.got.forwarded();
    assert!(
        sent.finding("chaos")
            .unwrap()
            .message
            .starts_with("timeout")
    );
    // …but its answer (id 7) never reaches the host.
    let answer = h.result(Method::ToolsCall, json!({"content": []}));
    assert!(matches!(answer.got, Got::Drop), "{:?}", answer.got);
    // Only once: another answer with that id is delivered.
    h.result(Method::ToolsCall, json!({"content": []}))
        .got
        .forwarded();
    // Server notifications are dropped; the host's are not.
    let note = json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"});
    let sent = h.run(h.ctx(None), Direction::ServerToHost, &note);
    assert!(matches!(sent.got, Got::Drop));
    let cancel =
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 3}});
    h.run(h.ctx(None), Direction::HostToServer, &cancel)
        .got
        .forwarded();
}
