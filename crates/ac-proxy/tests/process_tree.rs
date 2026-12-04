//! `ProcessTree`: spawn, kill-on-drop of the whole tree, graceful shutdown, exit codes.

use std::time::{Duration, Instant};

use ac_proxy::process::{ProcessTree, ResolvedCommand, Via};
use ac_testkit::fixture_bin;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn fixture(args: &[&str]) -> ResolvedCommand {
    ResolvedCommand {
        program: fixture_bin(),
        args: args.iter().map(Into::into).collect(),
        env: Vec::new(),
        cwd: None,
        via: Via::Native,
    }
}

const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
const ECHO: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"text":"x"}}}"#;

fn alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut system = System::new().unwrap();
    let pid = Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).is_some()
}

#[tokio::test]
async fn spawn_fixture_and_roundtrip_initialize() {
    let (tree, mut stdio) = ProcessTree::spawn(&fixture(&[])).unwrap();
    assert!(tree.pid().is_some());
    stdio
        .stdin
        .write_all(format!("{INITIALIZE}\n").as_bytes())
        .await
        .unwrap();
    stdio.stdin.flush().await.unwrap();
    let mut line = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        BufReader::new(stdio.stdout).read_line(&mut line),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        line.contains(r#""id":1"#) && line.contains("protocolVersion"),
        "{line}"
    );
}

#[tokio::test]
async fn kill_on_drop_kills_grandchild() {
    let (tree, stdio) = ProcessTree::spawn(&fixture(&["--behaviour", "spawn-grandchild"])).unwrap();
    let mut stderr = BufReader::new(stdio.stderr).lines();
    let pid: u32 = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let line = stderr.next_line().await.unwrap().unwrap();
            if let Some(pid) = line.strip_prefix("GRANDCHILD_PID=") {
                break pid.trim().parse().unwrap();
            }
        }
    })
    .await
    .unwrap();
    assert!(alive(pid));
    drop(tree);
    let started = Instant::now();
    while alive(pid) {
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "grandchild {pid} survived"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(windows)]
#[test]
fn windows_creation_flags_include_no_window() {
    use process_wrap::tokio::{CreationFlags, JobObject, KillOnDrop};
    let command = ProcessTree::command(&fixture(&[]));
    let flags = command.get_wrap::<CreationFlags>().unwrap().0;
    assert_eq!(
        flags & ac_proxy::process::tree::CREATE_NO_WINDOW,
        ac_proxy::process::tree::CREATE_NO_WINDOW
    );
    assert!(command.has_wrap::<JobObject>());
    assert!(command.has_wrap::<KillOnDrop>());
}

#[tokio::test]
async fn shutdown_graceful_when_child_exits_on_eof() {
    let (tree, stdio) = ProcessTree::spawn(&fixture(&[])).unwrap();
    drop(stdio.stdin);
    let info = tree.shutdown(Duration::from_secs(3)).await;
    assert!(!info.killed);
    assert_eq!(info.code, Some(0));
}

#[tokio::test]
async fn shutdown_kills_after_grace() {
    let (tree, stdio) = ProcessTree::spawn(&fixture(&["--behaviour", "ignore-eof"])).unwrap();
    let pid = tree.pid().unwrap();
    drop(stdio.stdin);
    let started = Instant::now();
    let grace = Duration::from_millis(500);
    let info = tree.shutdown(grace).await;
    assert!(info.killed);
    assert!(started.elapsed() < grace + Duration::from_secs(2));
    assert!(!alive(pid));
}

#[tokio::test]
async fn exit_code_propagates() {
    let (mut tree, mut stdio) =
        ProcessTree::spawn(&fixture(&["--behaviour", "crash-on=echo"])).unwrap();
    stdio
        .stdin
        .write_all(format!("{INITIALIZE}\n").as_bytes())
        .await
        .unwrap();
    stdio
        .stdin
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();
    stdio
        .stdin
        .write_all(format!("{ECHO}\n").as_bytes())
        .await
        .unwrap();
    stdio.stdin.flush().await.unwrap();
    let info = tokio::time::timeout(Duration::from_secs(10), tree.wait())
        .await
        .unwrap();
    assert_eq!(info.code, Some(3));
    assert!(!info.killed);
}
