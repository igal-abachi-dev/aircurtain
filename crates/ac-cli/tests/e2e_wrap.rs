//! `aircurtain wrap --headless --no-policy -- ac-fixture`: passthrough in both eras,
//! stdout hygiene, process cleanup, crash exit code (plan §1.4 #1 #3, §17).

mod support;

use ac_testkit::ScriptedHost;
use serde_json::json;
use support::{Sandbox, bin};
use sysinfo::{Pid, ProcessesToUpdate, System};

fn wrapped(sandbox: &Sandbox, fixture_args: &[&str]) -> ScriptedHost {
    let db = sandbox.path("traces.db");
    let fixture = ac_testkit::fixture_bin();
    let mut args = vec![
        "--db",
        db.to_str().unwrap(),
        "wrap",
        "--headless",
        "--no-policy",
        "--",
        fixture.to_str().unwrap(),
    ];
    args.extend(fixture_args);
    let mut host = ScriptedHost::spawn_with_env(bin(), args, sandbox.env()).unwrap();
    host.set_timeout(std::time::Duration::from_secs(20));
    host
}

fn direct(fixture_args: &[&str]) -> ScriptedHost {
    ScriptedHost::spawn(ac_testkit::fixture_bin(), fixture_args).unwrap()
}

/// The responses a fixed script produces, as raw stdout lines.
async fn script(host: &mut ScriptedHost, modern: bool) -> Vec<String> {
    if modern {
        host.discover_modern().await.unwrap();
    } else {
        host.initialize_legacy().await.unwrap();
    }
    host.request("tools/list", json!({})).await.unwrap();
    host.request(
        "tools/call",
        json!({"name": "echo", "arguments": {"text": "ünïcödé \u{1F600} \"quoted\""}}),
    )
    .await
    .unwrap();
    host.request("resources/read", json!({"uri": "fixture://readme"}))
        .await
        .unwrap();
    host.close_stdin();
    host.wait().await.unwrap();
    host.stdout_raw_lines()
}

async fn passthrough(modern: bool) {
    let era = if modern { "modern" } else { "legacy" };
    let sandbox = Sandbox::new();
    let through = script(&mut wrapped(&sandbox, &["--era", era]), modern).await;
    let reference = script(&mut direct(&["--era", era]), modern).await;
    assert_eq!(through, reference, "byte-identical results");
}

#[tokio::test]
async fn e2e_wrap_legacy_passthrough() {
    passthrough(false).await;
}

#[tokio::test]
async fn e2e_wrap_modern_passthrough() {
    passthrough(true).await;
}

#[tokio::test]
async fn e2e_wrap_stdout_clean_with_stderr_noise() {
    let sandbox = Sandbox::new();
    let mut host = wrapped(&sandbox, &["--behaviour", "stderr-noise"]);
    let lines = script(&mut host, false).await;
    assert!(lines.len() >= 4);
    for line in lines {
        let frame: serde_json::Value =
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(frame["jsonrpc"], "2.0");
    }
}

fn descendants(system: &System, root: Pid) -> Vec<Pid> {
    let mut found = vec![root];
    let mut index = 0;
    while index < found.len() {
        let parent = found[index];
        for (pid, process) in system.processes() {
            if process.parent() == Some(parent) && !found.contains(pid) {
                found.push(*pid);
            }
        }
        index += 1;
    }
    found.remove(0);
    found
}

#[tokio::test]
async fn e2e_wrap_no_orphans_after_eof() {
    let sandbox = Sandbox::new();
    let mut host = wrapped(&sandbox, &["--behaviour", "spawn-grandchild"]);
    host.initialize_legacy().await.unwrap();
    let root = Pid::from_u32(host.pid().unwrap());
    let mut system = System::new().unwrap();
    let mut tree = Vec::new();
    for _ in 0..100 {
        system.refresh_processes(ProcessesToUpdate::All, true);
        tree = descendants(&system, root);
        if tree.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        tree.len() >= 2,
        "the fixture and its grandchild run: {tree:?}"
    );
    host.close_stdin();
    assert_eq!(host.wait().await.unwrap().code(), Some(0));
    let mut alive = tree.clone();
    for _ in 0..100 {
        system.refresh_processes(ProcessesToUpdate::All, true);
        alive.retain(|pid| system.process(*pid).is_some());
        if alive.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(alive.is_empty(), "orphans left: {alive:?}");
}

#[tokio::test]
async fn e2e_wrap_child_crash_exit_code() {
    let sandbox = Sandbox::new();
    let mut host = wrapped(&sandbox, &["--behaviour", "crash-on=echo"]);
    host.initialize_legacy().await.unwrap();
    let error = host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "boom"}}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("-32014"), "{error}");
    assert_eq!(host.wait().await.unwrap().code(), Some(3));
}
