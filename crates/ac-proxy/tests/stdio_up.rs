//! `StdioUp` against the fixture.

use std::{sync::Arc, time::Duration};

use ac_proto::{Kind, Limits};
use ac_proxy::{
    process::{ResolvedCommand, Via},
    stdio::{StdioUp, UpEvent},
};
use ac_testkit::fixture_bin;
use bytes::Bytes;

fn spawn(args: &[&str]) -> StdioUp {
    let cmd = ResolvedCommand {
        program: fixture_bin(),
        args: args.iter().map(Into::into).collect(),
        env: Vec::new(),
        cwd: None,
        via: Via::Native,
    };
    StdioUp::spawn(
        &cmd,
        &Limits::default(),
        Arc::default(),
        Arc::from("s1"),
        None,
    )
    .unwrap()
}

async fn next(up: &mut StdioUp) -> UpEvent {
    tokio::time::timeout(Duration::from_secs(10), up.events.recv())
        .await
        .unwrap()
        .unwrap()
}

const INITIALIZE: &[u8] = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;

#[tokio::test]
async fn stdio_up_roundtrip_with_fixture() {
    let mut up = spawn(&["--behaviour", "malformed-json"]);
    up.out.send(Bytes::from_static(INITIALIZE)).await.unwrap();
    // malformed-json: one invalid line comes before the response.
    assert!(matches!(next(&mut up).await, UpEvent::Malformed { .. }));
    let UpEvent::Frame(frame) = next(&mut up).await else {
        panic!()
    };
    assert_eq!(frame.kind(), &Kind::Response);
    assert_eq!(frame.dir(), ac_proto::Direction::ServerToHost);
    assert!(frame.result().unwrap().get("protocolVersion").is_some());
}

#[tokio::test]
async fn stdio_up_reports_closed_on_child_exit() {
    // Closing the child's stdin (dropping the only sender) makes the fixture exit.
    let StdioUp {
        mut events,
        out,
        tree,
    } = spawn(&[]);
    drop(out);
    let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(event, UpEvent::Closed), "{event:?}");
    let info = tree.unwrap().shutdown(Duration::from_secs(3)).await;
    assert_eq!(info.code, Some(0));
}
