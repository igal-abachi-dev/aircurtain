//! `Supervisor`: shutdown triggers, tree cleanup, exit codes.

mod support;

use std::{sync::Arc, time::Duration};

use ac_engine::StoreControl;
use ac_proxy::{
    process::CommandSpec,
    stdio::Inbound,
    supervisor::{WrapOptions, code, run_stdio, supervise},
};
use serde_json::json;
use support::{Harness, call};

fn alive(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessesToUpdate, System};
    let mut system = System::new().unwrap();
    let pid = Pid::from_u32(pid);
    system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
    system.process(pid).is_some()
}

#[tokio::test]
async fn host_eof_shuts_down_child_and_exits() {
    let mut h = Harness::start(&[]);
    h.initialize_legacy().await;
    let pid = h.handle.snapshot().pid.unwrap();
    let Harness {
        handle,
        inbox,
        store,
        ..
    } = h;
    inbox.send(Inbound::Eof).await.unwrap();
    let code = tokio::time::timeout(
        Duration::from_secs(10),
        supervise(
            handle,
            std::future::pending(),
            store.clone() as Arc<dyn StoreControl>,
        ),
    )
    .await
    .unwrap();
    assert_eq!(code, code::OK);
    assert!(!alive(pid), "the child exited");
    assert!(
        store.records().iter().any(|r| matches!(
            r,
            ac_engine::StoreRecord::SessionEnd {
                exit_code: Some(0),
                ..
            }
        )),
        "the session end is recorded"
    );
}

#[tokio::test]
async fn internal_shutdown_kills_tree() {
    // The child ignores stdin EOF, so it must be killed after the grace period.
    let mut h = Harness::start(&[
        "--behaviour",
        "ignore-eof",
        "--behaviour",
        "spawn-grandchild",
    ]);
    h.initialize_legacy().await;
    let grandchild: u32 = h
        .log_line("GRANDCHILD_PID=")
        .await
        .trim_start_matches("GRANDCHILD_PID=")
        .trim()
        .parse()
        .unwrap();
    let pid = h.handle.snapshot().pid.unwrap();
    let Harness {
        handle,
        inbox: _inbox,
        store,
        ..
    } = h;
    let (trigger, shutdown) = tokio::sync::oneshot::channel::<()>();
    let supervised = tokio::spawn(supervise(
        handle,
        async move {
            let _ = shutdown.await;
        },
        store as Arc<dyn StoreControl>,
    ));
    trigger.send(()).unwrap();
    let code = tokio::time::timeout(Duration::from_secs(10), supervised)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(code, code::OK, "we initiated the shutdown");
    assert!(!alive(pid));
    assert!(!alive(grandchild), "the whole tree is gone");
}

#[tokio::test]
async fn exit_code_mirrors_child() {
    let mut h = Harness::start(&["--behaviour", "crash-on=echo"]);
    h.initialize_legacy().await;
    h.request(json!(1), "tools/list", json!({})).await;
    h.send_request(json!(2), "tools/call", call("echo", json!({"text":"x"})))
        .await;
    let Harness {
        handle,
        inbox: _inbox,
        store,
        out: _out,
        ..
    } = h;
    let code = tokio::time::timeout(
        Duration::from_secs(10),
        supervise(
            handle,
            std::future::pending(),
            store as Arc<dyn StoreControl>,
        ),
    )
    .await
    .unwrap();
    assert_eq!(code, 3, "the fixture's crash code");
}

#[tokio::test]
async fn upstream_start_failure_exits_3() {
    let mut cfg = ac_proxy::SessionConfig::new("s", "missing");
    cfg.grace = Duration::from_millis(100);
    let code = run_stdio(WrapOptions {
        spec: CommandSpec {
            program: "aircurtain-no-such-server".into(),
            ..CommandSpec::default()
        },
        path_env: std::ffi::OsString::new(),
        cfg,
        deps: ac_proxy::SessionDeps {
            pipeline: Arc::new(arc_swap::ArcSwap::from_pointee(
                ac_engine::Pipeline::builder().build(),
            )),
            sink: Arc::new(ac_engine::NullSink),
            store_ctl: Arc::new(ac_engine::NullStore),
            catalog: ac_engine::catalog::CatalogHandle::default(),
            holds: None,
            lock: Default::default(),
            policy: ac_engine::policy::PolicyStore::dev(),
            mocks: Default::default(),
        },
    })
    .await;
    assert_eq!(code, code::UPSTREAM);
}
