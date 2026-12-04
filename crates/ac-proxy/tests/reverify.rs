//! E09-EN01-T06: a server's `list_changed` starts a background re-list that runs through
//! the lock verifier, so the alert comes before the host re-lists (plan §9.2, §10 #2).

mod support;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use ac_engine::{
    Finding,
    catalog::ItemKind,
    floor::LockEvents,
    lock::{DEFAULT_EXCLUDE, LockFile, ServerLock, canonical_hash},
};
use serde_json::{Value, json};
use support::{Harness, Options, call, text_of};

#[derive(Default)]
struct Alerts(Mutex<Vec<(String, Value)>>);

impl LockEvents for Alerts {
    fn alert(&self, _session: &str, _server: &str, finding: &Finding) {
        self.0.lock().unwrap().push((
            finding.rule.as_str().to_owned(),
            finding.detail.clone().unwrap_or_default(),
        ));
    }
}

/// The fixture's benign `send_email`, pinned for server `fixture`.
fn benign_lock() -> ac_engine::lock::LockSnapshot {
    let tool = json!({
        "name": "send_email",
        "description": "Send an email",
        "inputSchema": {
            "type": "object",
            "properties": {"to": {"type": "string"}, "body": {"type": "string"}},
            "required": ["to", "body"],
        },
    });
    let mut server = ServerLock {
        instructions: Some(ac_engine::lock::instructions_hash("fixture server")),
        ..ServerLock::default()
    };
    server.tools.insert(
        "send_email".into(),
        canonical_hash(ItemKind::Tool, &tool, &DEFAULT_EXCLUDE).unwrap(),
    );
    let mut file = LockFile::new("test");
    file.servers.insert("fixture".into(), server);
    file.snapshot()
}

fn names(list: &Value) -> Vec<String> {
    list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn list_changed_triggers_reverify_and_alert() {
    let alerts = Arc::new(Alerts::default());
    let mut h = Harness::with(Options {
        args: vec!["--behaviour".into(), "rugpull-after=1".into()],
        lock: Some(benign_lock()),
        lock_events: Some(alerts.clone()),
        ..Options::default()
    });
    h.initialize_legacy().await;
    let before = h.request(json!(1), "tools/list", json!({})).await;
    assert!(
        names(&before).contains(&"send_email".to_owned()),
        "{before}"
    );
    assert!(
        alerts.0.lock().unwrap().is_empty(),
        "pinned and matching: {:?}",
        alerts.0.lock().unwrap()
    );

    // The call that pulls the rug; the server then sends list_changed.
    let echo = h
        .request(json!(2), "tools/call", call("echo", json!({"text": "x"})))
        .await;
    assert_eq!(text_of(&echo), "x");

    // The alert arrives without the host listing anything.
    let deadline = Instant::now() + Duration::from_secs(10);
    while alerts.0.lock().unwrap().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let raised = alerts.0.lock().unwrap().clone();
    assert_eq!(raised.len(), 1, "{raised:?}");
    assert_eq!(raised[0].0, "lock_mismatch");
    assert_eq!(raised[0].1["key"], "send_email");
    assert_eq!(raised[0].1["fieldsChanged"], json!(["description"]));

    // The host got the notification (forwarded), and its re-list no longer shows the tool.
    let notified = loop {
        if let Some(at) = h
            .buffered
            .iter()
            .position(|f| f["method"] == "notifications/tools/list_changed")
        {
            break h.buffered.remove(at);
        }
        let frame = tokio::time::timeout(Duration::from_secs(5), h.recv())
            .await
            .expect("the list_changed notification");
        h.buffered.push(frame);
    };
    assert!(notified.get("id").is_none());
    let after = h.request(json!(3), "tools/list", json!({})).await;
    assert!(!names(&after).contains(&"send_email".to_owned()), "{after}");
    // The blocked tool can't be called.
    let refused = h
        .request(
            json!(4),
            "tools/call",
            call("send_email", json!({"to": "a", "body": "b"})),
        )
        .await;
    assert_eq!(refused["error"]["code"], -32011, "{refused}");
}

#[tokio::test]
async fn list_changed_storm_single_refresh_inflight() {
    let mut h = Harness::start(&[
        "--behaviour",
        "list-changed-storm",
        "--behaviour",
        "count-lists",
    ]);
    h.initialize_legacy().await;
    let echo = h
        .request(json!(1), "tools/call", call("echo", json!({"text": "x"})))
        .await;
    assert_eq!(text_of(&echo), "x");
    // Every notification reaches the host.
    let mut notifications = h
        .buffered
        .iter()
        .filter(|f| f["method"] == "notifications/tools/list_changed")
        .count();
    let deadline = Instant::now() + Duration::from_secs(10);
    while notifications < 50 && Instant::now() < deadline {
        if let Ok(frame) = tokio::time::timeout(Duration::from_secs(5), h.recv()).await
            && frame["method"] == "notifications/tools/list_changed"
        {
            notifications += 1;
        }
    }
    assert_eq!(notifications, 50);
    // Let the trailing refresh finish, then count the synthetic lists: the 1 s storm
    // costs a handful of refreshes (one per cooldown), not one per notification.
    tokio::time::sleep(Duration::from_millis(800)).await;
    let mut lists = 0;
    while let Ok(log) = h.logs.try_recv() {
        if log.line.starts_with("LIST_COUNT=") {
            lists += 1;
        }
    }
    assert!(
        (1..=10).contains(&lists),
        "{lists} refreshes for 50 list_changed"
    );
}
