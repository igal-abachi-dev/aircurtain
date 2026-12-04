//! The `ac` launcher.

mod support;

use support::{Sandbox, ac_bin, run_in, stderr, stdout};

#[test]
fn ac_launcher_forwards_args_and_exit_code() {
    let sandbox = Sandbox::new();
    let version = run_in(
        &ac_bin(),
        &["--version"],
        &sandbox.env(),
        &sandbox.project(),
    );
    assert!(version.status.success(), "{}", stderr(&version));
    assert!(stdout(&version).contains(env!("CARGO_PKG_VERSION")));

    let unimplemented = run_in(
        &ac_bin(),
        &["bench", "compare", "a", "b"],
        &sandbox.env(),
        &sandbox.project(),
    );
    assert_eq!(unimplemented.status.code(), Some(2));
    assert!(stderr(&unimplemented).contains("E12-S01-T01"));
}

#[test]
fn ac_without_aircurtain_exits_4() {
    let sandbox = Sandbox::new();
    let lonely = sandbox.path(&format!("ac{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(ac_bin(), &lonely).unwrap();
    let output = run_in(&lonely, &["--version"], &sandbox.env(), &sandbox.project());
    assert_eq!(output.status.code(), Some(4));
    assert!(stderr(&output).contains("aircurtain binary not found next to ac"));
}
