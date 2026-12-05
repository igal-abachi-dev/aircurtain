//! E11-EN03-T03: `aircurtain approve` / `deny` resolve a held call of a running `wrap`.

mod support;

use std::time::Duration;

use ac_store::{FrameQuery, Store};
use serde_json::{Value, json};
use support::{Sandbox, stderr, stdout, wrap_host};

const POLICY: &str = "version: 1
servers:
  fixture:
    tools:
      echo: { allow: true, hold: { timeout: 60s } }
      \"*\": { allow: true }
";

/// Waits for a pending hold in the trace database other than `seen` (a decided hold's
/// row may still read pending until the writer commits).
async fn pending_hold(db: &std::path::Path, seen: &[&str]) -> String {
    for _ in 0..200 {
        if let Ok(store) = Store::open(db)
            && let Ok(holds) = store.pending_holds()
            && let Some(hold) = holds.into_iter().find(|h| !seen.contains(&h.id.as_str()))
        {
            return hold.id;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no pending hold recorded");
}

async fn cli(sandbox: &Sandbox, args: &[&str]) -> std::process::Output {
    let db = sandbox.path("traces.db").display().to_string();
    let mut argv: Vec<String> = vec!["--db".into(), db];
    argv.extend(args.iter().map(|a| (*a).to_owned()));
    let env = sandbox.env();
    let project = sandbox.project();
    tokio::task::spawn_blocking(move || {
        let argv: Vec<&str> = argv.iter().map(String::as_str).collect();
        support::run_in(&support::bin(), &argv, &env, &project)
    })
    .await
    .unwrap()
}

fn text(response: &Value) -> &str {
    response["content"][0]["text"].as_str().unwrap_or_default()
}

#[tokio::test]
async fn approve_cli_resolves_hold() {
    let sandbox = Sandbox::new();
    let policy = sandbox.write("project/mcp-policy.yaml", POLICY);
    let policy = policy.display().to_string();
    let mut host = wrap_host(
        &sandbox,
        &["--headless", "--name", "fixture", "--policy", &policy],
    );
    host.initialize_legacy().await.unwrap();
    host.request("tools/list", json!({})).await.unwrap();
    let db = sandbox.path("traces.db");

    // Approve with edited arguments: the edited call reaches the server.
    let (response, output) = tokio::join!(
        host.request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "original"}})
        ),
        async {
            let id = pending_hold(&db, &[]).await;
            let output = cli(
                &sandbox,
                &["approve", &id, "--args", r#"{"text":"edited"}"#],
            )
            .await;
            (output, id)
        }
    );
    let (output, first) = output;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).starts_with("approved with edited arguments: "));
    let response = response.unwrap();
    assert_eq!(text(&response), "edited", "{response}");

    // Deny: a tool error the model can read.
    let (response, output) = tokio::join!(
        host.request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "again"}})
        ),
        async {
            let id = pending_hold(&db, &[&first]).await;
            let output = cli(&sandbox, &["deny", &id]).await;
            // Deciding twice is refused.
            let twice = cli(&sandbox, &["approve", &id]).await;
            (output, twice)
        }
    );
    let (output, twice) = output;
    assert!(output.status.success(), "{}", stderr(&output));
    let response = response.unwrap();
    assert_eq!(response["isError"], true, "{response}");
    assert!(text(&response).contains("denied by user"), "{response}");
    assert_eq!(twice.status.code(), Some(2));

    // Unknown ids and bad arguments are usage errors.
    let output = cli(&sandbox, &["approve", "nope"]).await;
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("no hold nope"));
    let output = cli(&sandbox, &["approve", "nope", "--args", "[1]"]).await;
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("JSON object"));

    host.close_stdin();
    host.wait().await.unwrap();
}

#[tokio::test]
async fn approve_cli_resolves_a_hold_from_sandbox_replay() {
    // A sandbox replay runs through the session's pipeline, so a hold rule parks it too;
    // the hold must belong to the live session, where `approve` can reach it.
    let sandbox = Sandbox::new();
    let policy = sandbox.write("project/mcp-policy.yaml", POLICY);
    let policy = policy.display().to_string();
    let mut host = wrap_host(
        &sandbox,
        &["--headless", "--name", "fixture", "--policy", &policy],
    );
    host.initialize_legacy().await.unwrap();
    host.request("tools/list", json!({})).await.unwrap();
    let db = sandbox.path("traces.db");

    // A live call, held and approved, gives a recorded request to replay.
    let (response, first) = tokio::join!(
        host.request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "recorded"}})
        ),
        async {
            let id = pending_hold(&db, &[]).await;
            let output = cli(&sandbox, &["approve", &id]).await;
            assert!(output.status.success(), "{}", stderr(&output));
            id
        }
    );
    assert_eq!(text(&response.unwrap()), "recorded");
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
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let frame = call.expect("the recorded call").id.to_string();

    // The sandbox replay is held; approving it from the CLI lets it finish.
    let replay_args = ["replay", "--sandbox", frame.as_str()];
    let (replayed, approved) = tokio::join!(cli(&sandbox, &replay_args), async {
        let id = pending_hold(&db, &[&first]).await;
        let reader = Store::open(&db).unwrap();
        let hold = reader.hold(&id).unwrap().unwrap();
        let live = reader
            .session(&hold.session_id)
            .unwrap()
            .expect("the hold belongs to a recorded session");
        assert!(
            live.control_addr.is_some(),
            "a live session with a control endpoint"
        );
        cli(&sandbox, &["approve", &id]).await
    });
    assert!(approved.status.success(), "{}", stderr(&approved));
    assert!(replayed.status.success(), "{}", stderr(&replayed));
    assert!(
        stdout(&replayed).contains("recorded"),
        "{}",
        stdout(&replayed)
    );

    host.close_stdin();
    host.wait().await.unwrap();
}
