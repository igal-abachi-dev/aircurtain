//! E11-EN03-T02: a held approval keeps the host waiting with `notifications/progress`
//! (plan §8.5) while the request carries a `progressToken`.

mod support;

use std::time::Duration;

use serde_json::{Value, json};
use support::{Harness, HoldSlow, Options, text_of};

#[tokio::test]
async fn held_request_emits_progress_every_interval() {
    let mut h = Harness::with(Options {
        extra: vec![HoldSlow::approval(Some(Duration::from_millis(450)))],
        hold_progress: Some(Duration::from_millis(100)),
        ..Options::default()
    });
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    h.send_request(
        json!("held"),
        "tools/call",
        json!({"name": "slow", "arguments": {"ms": 1}, "_meta": {"progressToken": "tok-1"}}),
    )
    .await;
    let mut progress: Vec<Value> = Vec::new();
    let response = loop {
        let frame = h.recv().await;
        if frame["method"] == "notifications/progress" {
            progress.push(frame["params"].clone());
        } else {
            break frame;
        }
    };
    assert_eq!(response["id"], "held");
    assert_eq!(text_of(&response), "done");
    // About four ticks in 450 ms, numbered from 1, all for the request's token.
    assert!((3..=5).contains(&progress.len()), "{progress:?}");
    for (n, params) in progress.iter().enumerate() {
        assert_eq!(params["progressToken"], "tok-1");
        assert_eq!(params["progress"], json!(n + 1));
        assert_eq!(params["message"], "awaiting approval (aircurtain)");
    }
    // The keep-alive stops with the hold.
    h.assert_silent(Duration::from_millis(300)).await;

    // Without a progressToken, nothing is sent while held.
    h.send_request(
        json!("quiet"),
        "tools/call",
        json!({"name": "slow", "arguments": {"ms": 1}}),
    )
    .await;
    let first = h.recv().await;
    assert_eq!(first["id"], "quiet", "{first}");
}
