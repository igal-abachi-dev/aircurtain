//! E11-EN03-T01: approval holds (`HoldCallout` + `LocalUiBroker`), plan §15.6.

mod support;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use ac_engine::{
    Action, PolicyMode,
    approvals::{DecideError, Decision, HoldEvent, LocalUiBroker},
    callouts::{self, mock::MockStore},
    floor, policy,
    telemetry::{HoldRow, StoreControl, StoreRecord},
};
use ac_proto::Method;
use futures::future::{AbortHandle, Abortable};
use serde_json::{Value, json};
use support::{Got, Harness, Sent, tool, with_mode};

const POLICY: &str = r#"
version: 1
defaults:
  deny_style: tool_error
servers:
  srv:
    tools:
      write_file:
        allow: true
        hold: { timeout: 2s }
        when:
          - id: no-etc
            rule: '!args.path.startsWith("/etc")'
            message: "no writes under /etc"
      quick_write:
        allow: true
        hold: { timeout: 200ms }
      "*": { allow: true }
"#;

/// Records hold rows.
#[derive(Default)]
struct Rows(Mutex<Vec<HoldRow>>);

impl Rows {
    fn statuses(&self, id: &str) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.id == id)
            .map(|r| r.status.clone())
            .collect()
    }
}

impl StoreControl for Rows {
    fn record(&self, rec: StoreRecord) -> bool {
        if let StoreRecord::Hold(row) = rec {
            self.0.lock().unwrap().push(*row);
        }
        true
    }

    fn try_record(&self, rec: StoreRecord) -> bool {
        self.record(rec)
    }

    fn flush(&self, _timeout: Duration) -> bool {
        true
    }
}

struct Setup {
    h: Harness,
    broker: LocalUiBroker,
    rows: Arc<Rows>,
}

fn setup(mode: PolicyMode) -> Setup {
    let rows = Arc::new(Rows::default());
    let broker = LocalUiBroker::new(rows.clone());
    let h = Harness::new(
        with_mode(POLICY, mode),
        floor::standard()
            .into_iter()
            .chain(policy::standard())
            .chain(callouts::standard_full(
                &MockStore::new(),
                Some(Arc::new(broker.clone())),
            ))
            .collect(),
    );
    let tools: Vec<Value> = ["write_file", "quick_write", "read_file"]
        .iter()
        .map(|name| {
            tool(
                name,
                json!({"type": "object", "properties": {"path": {"type": "string"}}}),
            )
        })
        .collect();
    h.result(Method::ToolsList, json!({"tools": tools}))
        .got
        .forwarded();
    Setup { h, broker, rows }
}

/// Calls `tool`, expects it held, and returns the parked run plus the hold id.
fn held(s: &Setup, tool: &str, args: Value) -> (ac_engine::Parked, String) {
    let Err(parked) = s.h.call_step(tool, args) else {
        panic!("{tool} was not held");
    };
    let id = parked.hold().id.to_string();
    assert_eq!(s.broker.pending_ids(), vec![id.clone()]);
    (parked, id)
}

fn denied(sent: &Sent) -> String {
    assert!(matches!(sent.got, Got::Reply(_)), "{:?}", sent.got);
    assert_eq!(sent.got.deny_code(), -1, "a tool error: {:?}", sent.got);
    sent.got.deny_message()
}

#[tokio::test]
async fn hold_approve_forwards() {
    let s = setup(PolicyMode::Policy);
    let mut events = s.broker.subscribe();
    let (parked, id) = held(&s, "write_file", json!({"path": "/tmp/a.txt"}));
    let pending = events.recv().await.unwrap();
    assert!(
        matches!(&pending, HoldEvent::HoldPending { hold_id, tool, .. } if *hold_id == id && tool == "write_file"),
        "{pending:?}"
    );
    let run = tokio::spawn({
        let pipeline = s.h.pipeline.clone();
        async move { parked.resume(pipeline).await }
    });
    s.broker.decide(&id, Decision::Approve, "ui").unwrap();
    let sent = s.h.sent(run.await.unwrap());
    assert_eq!(
        sent.got.forwarded()["params"]["arguments"],
        json!({"path": "/tmp/a.txt"})
    );
    assert_eq!(
        sent.finding("hold_approved").unwrap().action,
        Action::Allowed
    );
    assert_eq!(s.rows.statuses(&id), ["pending", "approved"]);
    assert!(s.broker.pending_ids().is_empty());
    assert!(matches!(
        events.recv().await.unwrap(),
        HoldEvent::HoldResolved { decision, .. } if decision == "approved"
    ));
    // The row carries what the approvals list shows.
    let rows = s.rows.0.lock().unwrap();
    let detail: Value = serde_json::from_str(rows[0].detail.as_deref().unwrap()).unwrap();
    assert_eq!(detail["tool"], "write_file");
    assert_eq!(detail["args"], json!({"path": "/tmp/a.txt"}));
    assert_eq!(detail["rule"], "write_file");
    assert_eq!(detail["on_timeout"], "deny");
    assert!(rows[0].expires_at.unwrap() > rows[0].created_at.unwrap());
}

#[tokio::test]
async fn hold_deny_returns_tool_error() {
    let s = setup(PolicyMode::Policy);
    let (parked, id) = held(&s, "write_file", json!({"path": "/tmp/a.txt"}));
    let run = tokio::spawn({
        let pipeline = s.h.pipeline.clone();
        async move { parked.resume(pipeline).await }
    });
    s.broker.decide(&id, Decision::Deny, "cli").unwrap();
    let sent = s.h.sent(run.await.unwrap());
    assert_eq!(denied(&sent), "denied by user");
    assert_eq!(s.rows.statuses(&id), ["pending", "denied"]);
    // A second decision finds nothing.
    assert_eq!(
        s.broker.decide(&id, Decision::Approve, "ui"),
        Err(DecideError::Unknown(id))
    );
}

#[tokio::test]
async fn hold_timeout_denies() {
    let s = setup(PolicyMode::Policy);
    let (parked, id) = held(&s, "quick_write", json!({"path": "/tmp/a.txt"}));
    let sent = s.h.resume(parked).await;
    assert!(denied(&sent).contains("approval timed out"), "{sent:?}");
    // The broker marks the row once the pipeline has applied the timeout.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(s.rows.statuses(&id), ["pending", "timed_out"]);
    assert!(s.broker.pending_ids().is_empty());
    assert!(s.broker.decide(&id, Decision::Approve, "ui").is_err());
}

#[tokio::test]
async fn hold_edit_reruns_policy() {
    let s = setup(PolicyMode::Policy);
    // Edited into a violation: the whole pipeline runs again and the policy denies it.
    let (parked, id) = held(&s, "write_file", json!({"path": "/tmp/a.txt"}));
    let run = tokio::spawn({
        let pipeline = s.h.pipeline.clone();
        async move { parked.resume(pipeline).await }
    });
    s.broker
        .decide(
            &id,
            Decision::EditAndApprove(json!({"path": "/etc/passwd"})),
            "ui",
        )
        .unwrap();
    let sent = s.h.sent(run.await.unwrap());
    assert_eq!(denied(&sent), "no writes under /etc");
    assert_eq!(s.rows.statuses(&id), ["pending", "edited"]);
    assert_eq!(
        s.rows.0.lock().unwrap()[1].edited_args.as_deref(),
        Some(r#"{"path":"/etc/passwd"}"#)
    );

    // Edited into an allowed call: forwarded with the new arguments, not held again.
    let (parked, id) = held(&s, "write_file", json!({"path": "/tmp/a.txt"}));
    let run = tokio::spawn({
        let pipeline = s.h.pipeline.clone();
        async move { parked.resume(pipeline).await }
    });
    s.broker
        .decide(
            &id,
            Decision::EditAndApprove(json!({"path": "/tmp/b.txt"})),
            "ui",
        )
        .unwrap();
    let sent = s.h.sent(run.await.unwrap());
    assert_eq!(
        sent.got.forwarded()["params"]["arguments"],
        json!({"path": "/tmp/b.txt"})
    );
    assert!(s.broker.pending_ids().is_empty(), "held only once");
    // Arguments that aren't an object are refused; the hold stays pending.
    let (_parked, id) = held(&s, "write_file", json!({"path": "/tmp/a.txt"}));
    assert_eq!(
        s.broker
            .decide(&id, Decision::EditAndApprove(json!([1])), "ui"),
        Err(DecideError::BadArgs)
    );
    assert_eq!(s.broker.pending_ids(), vec![id]);
}

#[tokio::test]
async fn hold_cancel_by_host_drops() {
    let s = setup(PolicyMode::Policy);
    let (parked, id) = held(&s, "write_file", json!({"path": "/tmp/a.txt"}));
    // The session aborts the parked run on the host's notifications/cancelled and tells
    // the broker.
    let (handle, registration) = AbortHandle::new_pair();
    let run = tokio::spawn({
        let pipeline = s.h.pipeline.clone();
        async move { Abortable::new(parked.resume(pipeline), registration).await }
    });
    assert!(s.broker.cancel(&id));
    handle.abort();
    assert!(run.await.unwrap().is_err(), "aborted: the frame is dropped");
    assert_eq!(s.rows.statuses(&id), ["pending", "cancelled"]);
    assert!(!s.broker.cancel(&id));
    assert!(s.broker.decide(&id, Decision::Approve, "ui").is_err());
}

#[tokio::test]
async fn hold_monitor_mode_only_records() {
    let s = setup(PolicyMode::Monitor);
    let Ok(sent) = s.h.call_step("write_file", json!({"path": "/tmp/a.txt"})) else {
        panic!("monitor mode never holds");
    };
    sent.got.forwarded();
    assert_eq!(
        sent.finding("hold_would_apply").unwrap().action,
        Action::WouldDeny
    );
    assert!(s.broker.pending_ids().is_empty());
    // Tools without a hold rule aren't held in policy mode either.
    let s = setup(PolicyMode::Policy);
    assert!(
        s.h.call_step("read_file", json!({"path": "/tmp/a"}))
            .is_ok()
    );
}

#[tokio::test]
async fn hold_edit_keeps_redacted_secrets() {
    // The approver edits the stored copy, where secrets are redacted, and sends the whole
    // object back: an untouched placeholder keeps the original value.
    let s = setup(PolicyMode::Policy);
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let note = format!("use {token} here");
    let shown_note = ac_engine::secrets::redact(&note).unwrap();
    let original = json!({
        "path": "/tmp/a.txt",
        "password": "hunter2",
        "auth": {"apiKey": "k-123", "user": "me"},
        "note": note,
    });
    let (parked, id) = held(&s, "write_file", original.clone());
    let run = tokio::spawn({
        let pipeline = s.h.pipeline.clone();
        async move { parked.resume(pipeline).await }
    });
    let edited = json!({
        "path": "/tmp/b.txt",
        "password": "[REDACTED]",
        "auth": {"apiKey": "[REDACTED]", "user": "you"},
        "note": shown_note,
    });
    s.broker
        .decide(&id, Decision::EditAndApprove(edited), "ui")
        .unwrap();
    let sent = s.h.sent(run.await.unwrap());
    assert_eq!(
        sent.got.forwarded()["params"]["arguments"],
        json!({
            "path": "/tmp/b.txt",
            "password": "hunter2",
            "auth": {"apiKey": "k-123", "user": "you"},
            "note": note,
        })
    );

    // A secret the approver replaced is sent as typed.
    let (parked, id) = held(&s, "write_file", original.clone());
    let run = tokio::spawn({
        let pipeline = s.h.pipeline.clone();
        async move { parked.resume(pipeline).await }
    });
    s.broker
        .decide(
            &id,
            Decision::EditAndApprove(json!({"path": "/tmp/a.txt", "password": "new-one"})),
            "ui",
        )
        .unwrap();
    let sent = s.h.sent(run.await.unwrap());
    assert_eq!(
        sent.got.forwarded()["params"]["arguments"]["password"],
        "new-one"
    );

    // Text changed around a redacted secret, or a placeholder with no original: refused,
    // never forwarded, and the hold stays pending.
    let (_parked, id) = held(&s, "write_file", original);
    for bad in [
        json!({"path": "/tmp/a.txt", "note": format!("{shown_note}!")}),
        json!({"path": "/tmp/a.txt", "extra": "[REDACTED]"}),
    ] {
        assert!(
            matches!(
                s.broker.decide(&id, Decision::EditAndApprove(bad), "ui"),
                Err(DecideError::Placeholder(_))
            ),
            "refused"
        );
    }
    assert_eq!(s.broker.pending_ids(), vec![id]);
}
