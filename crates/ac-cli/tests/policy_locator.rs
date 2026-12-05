//! Policy discovery order and fail-closed refusal (plan §9.3.0, threat model #34).

use std::{ffi::OsString, path::Path};

use ac_cli::policy_locator::{
    DEV_BANNER, LocateArgs, LocateError, ModeChoice, locate, open, startup_line,
};
use ac_engine::PolicyMode;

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
    // The discovered policy is loaded, never ignored.
    let opened = open(&choice, &args, &[], dir.path()).unwrap();
    assert_eq!(opened.mode(), PolicyMode::Policy);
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
    let opened = open(&ModeChoice::Dev, &args, &[], dir.path()).unwrap();
    assert_eq!(opened.mode(), PolicyMode::Dev);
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

const POLICY: &str = "version: 1\ncontext:\n  tenant: acme\nservers:\n  fx:\n    tools:\n      echo: { allow: true }\n";

#[test]
fn policy_file_starts_policy_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.yaml");
    std::fs::write(&path, POLICY).unwrap();
    let args = LocateArgs {
        policy: Some(&path),
        ..LocateArgs::default()
    };
    let choice = locate(&args, no_env, dir.path()).unwrap();
    let opened = open(&choice, &args, &["tenant=from-cli".to_owned()], dir.path()).unwrap();
    assert_eq!(opened.mode(), PolicyMode::Policy);
    let policy = opened.store.current();
    assert_eq!(policy.ctx["tenant"], "from-cli");
    assert!(policy.allowed_rule("fx", "echo").is_some());
    assert!(policy.allowed_rule("fx", "other").is_none());
    assert_eq!(policy.source.as_ref().unwrap().path, path);
    assert!(opened.lockfile.is_none());
    let line = startup_line(opened.mode(), Some(&path));
    assert!(line.starts_with("policy mode — "), "{line}");
    // A bad --ctx and an invalid file both refuse to start.
    assert!(matches!(
        open(&choice, &args, &["novalue".to_owned()], dir.path()),
        Err(LocateError::BadCtx(_))
    ));
    std::fs::write(&path, "version: 1\nservers: [1]\n").unwrap();
    let error = open(&choice, &args, &[], dir.path()).unwrap_err();
    assert!(matches!(error, LocateError::Invalid(_)), "{error}");
    assert!(error.to_string().contains("p.yaml:2:"), "{error}");
}

#[test]
fn monitor_mode_from_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.yaml");
    std::fs::write(
        &path,
        POLICY.replace("version: 1\n", "version: 1\nmode: monitor\n"),
    )
    .unwrap();
    let args = LocateArgs {
        policy: Some(&path),
        ..LocateArgs::default()
    };
    let opened = open(&ModeChoice::Policy(path.clone()), &args, &[], dir.path()).unwrap();
    assert_eq!(opened.mode(), PolicyMode::Monitor);
    assert!(startup_line(PolicyMode::Monitor, Some(&path)).contains("recorded, not enforced"));
}

#[test]
fn locked_requires_lockfile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp-policy.yaml");
    std::fs::write(&path, POLICY).unwrap();
    let args = LocateArgs {
        locked: true,
        ..LocateArgs::default()
    };
    let choice = locate(&args, no_env, dir.path()).unwrap();
    let error = open(&choice, &args, &[], dir.path()).unwrap_err();
    assert_eq!(
        error,
        LocateError::LockedNeedsLockfile(dir.path().join("mcp.lock.json"))
    );
    assert!(error.to_string().contains("aircurtain lock"), "{error}");
    std::fs::write(
        dir.path().join("mcp.lock.json"),
        r#"{"version":1,"servers":{}}"#,
    )
    .unwrap();
    let opened = open(&choice, &args, &[], dir.path()).unwrap();
    assert_eq!(opened.mode(), PolicyMode::Locked);
    assert_eq!(opened.lockfile, Some(dir.path().join("mcp.lock.json")));
    // Locked mode never hot-reloads.
    assert!(opened.store.watch().unwrap().is_none());
}

#[test]
fn dev_mode_banner_line() {
    let line = startup_line(PolicyMode::Dev, None);
    assert_eq!(line, DEV_BANNER);
    assert_eq!(line.lines().count(), 1);
    for mode in [PolicyMode::Policy, PolicyMode::Monitor, PolicyMode::Locked] {
        assert_eq!(
            startup_line(mode, Some(Path::new("p.yaml")))
                .lines()
                .count(),
            1
        );
    }
}
