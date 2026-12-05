//! E09-EN02-T07: `--unsafe-*` flags are loud and recorded; a policy `floor:` block that
//! loosens the floor refuses to start.

mod support;

use ac_store::{SessionQuery, Store};
use support::{Sandbox, eventually, stderr, wrap_host};

#[tokio::test]
async fn unsafe_flag_recorded_on_session() {
    let sandbox = Sandbox::new();
    let mut host = wrap_host(
        &sandbox,
        &["--headless", "--no-policy", "--unsafe-ignore-lock"],
    );
    host.initialize_legacy().await.unwrap();
    assert!(
        host.stderr_lines()
            .iter()
            .any(|l| l.contains("aircurtain: UNSAFE: --unsafe-ignore-lock is active")),
        "{:?}",
        host.stderr_lines()
    );
    let db = sandbox.path("traces.db");
    let recorded = eventually(10, || {
        Store::open(&db)
            .ok()
            .and_then(|store| {
                store
                    .sessions(&SessionQuery {
                        live_only: false,
                        limit: Some(10),
                    })
                    .ok()
            })
            .and_then(|rows| rows.into_iter().next())
            .and_then(|row| row.unsafe_flags)
            .is_some_and(|flags| flags == r#"["--unsafe-ignore-lock"]"#)
    })
    .await;
    assert!(recorded, "sessions.unsafe_flags records the flag");
    host.close_stdin();
    host.wait().await.unwrap();
}

#[test]
fn yaml_floor_cannot_loosen_at_startup() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "project/mcp-policy.yaml",
        "version: 1\nfloor:\n  max_frame_bytes: 67108864\nservers: {}\n",
    );
    let output = sandbox.run(&["wrap", "--headless", "--", "unused-server"]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("floor.max_frame_bytes"), "{err}");
    assert!(err.contains("use CLI flags"), "{err}");
    // A floor block that only tightens is accepted (the run then fails on the
    // missing server, not on the policy).
    sandbox.write(
        "project/mcp-policy.yaml",
        "version: 1\nfloor:\n  max_frame_bytes: 1048576\n  lock_on_mismatch: block_all\nservers: {}\n",
    );
    let output = sandbox.run(&["wrap", "--headless", "--", "unused-server"]);
    assert!(!stderr(&output).contains("floor."), "{}", stderr(&output));
}
