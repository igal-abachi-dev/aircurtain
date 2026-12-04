//! Policy discovery order and fail-closed refusal (plan §9.3.0, threat model #34).

use std::{ffi::OsString, path::Path};

use ac_cli::policy_locator::{LocateArgs, LocateError, ModeChoice, locate, phase1};

fn no_env(_: &str) -> Option<OsString> {
    None
}

#[test]
fn explicit_missing_policy_refuses_start() {
    let dir = tempfile::tempdir().unwrap();
    let args = LocateArgs {
        policy: Some(Path::new("missing.yaml")),
        ..LocateArgs::default()
    };
    let error = locate(&args, no_env, dir.path()).unwrap_err();
    assert_eq!(error, LocateError::Missing(dir.path().join("missing.yaml")));
    assert!(error.to_string().contains("will not fall back to dev mode"));
    // Even with a workspace policy present, a named missing file is fatal.
    std::fs::write(dir.path().join("mcp-policy.yaml"), "version: 1").unwrap();
    assert!(locate(&args, no_env, dir.path()).is_err());
}

#[test]
fn env_policy_used_when_no_flag() {
    let dir = tempfile::tempdir().unwrap();
    let policy = dir.path().join("team.yaml");
    std::fs::write(&policy, "version: 1").unwrap();
    let env = |k: &str| (k == "AIRCURTAIN_POLICY").then(|| policy.clone().into_os_string());
    let choice = locate(&LocateArgs::default(), env, dir.path()).unwrap();
    assert_eq!(choice, ModeChoice::Policy(policy.clone()));
    // A missing env file is fatal too.
    let missing = |k: &str| (k == "AIRCURTAIN_POLICY").then(|| OsString::from("nope.yaml"));
    assert!(matches!(
        locate(&LocateArgs::default(), missing, dir.path()),
        Err(LocateError::Missing(_))
    ));
}

#[test]
fn workspace_policy_discovered() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        locate(&LocateArgs::default(), no_env, dir.path()).unwrap(),
        ModeChoice::Dev
    );
    let ws = dir.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    std::fs::write(ws.join("mcp-policy.yaml"), "version: 1").unwrap();
    let args = LocateArgs {
        workspace: Some(&ws),
        ..LocateArgs::default()
    };
    let choice = locate(&args, no_env, dir.path()).unwrap();
    assert_eq!(choice, ModeChoice::Policy(ws.join("mcp-policy.yaml")));
    // Phase 1 refuses policy mode instead of running dev mode.
    let refused = phase1(&choice).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("requires aircurtain v0.2 (backlog E10)")
    );
}

#[test]
fn no_policy_flag_forces_dev() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mcp-policy.yaml"), "version: 1").unwrap();
    let args = LocateArgs {
        no_policy: true,
        ..LocateArgs::default()
    };
    let env = |_: &str| Some(OsString::from("also-ignored.yaml"));
    assert_eq!(locate(&args, env, dir.path()).unwrap(), ModeChoice::Dev);
    assert!(phase1(&ModeChoice::Dev).is_ok());
}

#[test]
fn locked_without_policy_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let args = LocateArgs {
        locked: true,
        ..LocateArgs::default()
    };
    assert_eq!(
        locate(&args, no_env, dir.path()).unwrap_err(),
        LocateError::LockedNeedsPolicy
    );
}
