//! `replay`: a recorded request replayed through the live session's control endpoint
//! (the path the UI's Replay button takes).

mod support;

use ac_store::{FrameQuery, Store};
use serde_json::json;
use support::{Sandbox, stderr, stdout, wrap_host};

#[tokio::test]
async fn replay_live_through_control_endpoint() {
    let sandbox = Sandbox::new();
    let mut host = wrap_host(&sandbox, &["--headless"]);
    host.initialize_legacy().await.unwrap();
    host.request(
        "tools/call",
        json!({"name": "echo", "arguments": {"text": "again"}}),
    )
    .await
    .unwrap();
    let db = sandbox.path("traces.db");
    let store = Store::open(&db).unwrap();
    let mut call = None;
    for _ in 0..100 {
        let page = store
            .frames(&FrameQuery {
                method: Some("tools/call".into()),
                ..FrameQuery::default()
            })
            .unwrap();
        call = page.items.into_iter().find(|f| f.kind == "request");
        if call.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let call = call.expect("the recorded call");

    let db_arg = db.display().to_string();
    let id = call.id.to_string();
    let output = tokio::task::spawn_blocking({
        let sandbox_env = sandbox.env();
        let project = sandbox.project();
        move || {
            support::run_in(
                &support::bin(),
                &["--db", &db_arg, "replay", &id],
                &sandbox_env,
                &project,
            )
        }
    })
    .await
    .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("again"), "{}", stdout(&output));

    host.close_stdin();
    host.wait().await.unwrap();
    // Ended: replay refuses with a hint.
    let ended = sandbox.run(&["--db", db.to_str().unwrap(), "replay", &call.id.to_string()]);
    assert_eq!(ended.status.code(), Some(2));
    assert!(
        stderr(&ended).contains("session not live"),
        "{}",
        stderr(&ended)
    );
}
