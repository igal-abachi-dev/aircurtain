//! The command tree, exit codes and stdout discipline.

mod support;

use support::{Sandbox, stderr, stdout};

#[test]
fn cli_help_lists_all_commands() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(&["--help"]);
    assert!(output.status.success());
    let help = stdout(&output).replace("aircurtain.exe", "aircurtain");
    insta::assert_snapshot!(help);
}

#[test]
fn every_command_parses() {
    let sandbox = Sandbox::new();
    for command in [
        &["wrap", "--help"][..],
        &["proxy", "--help"],
        &["inspect", "--help"],
        &["install", "--help"],
        &["uninstall", "--help"],
        &["lock", "--help"],
        &["lock", "diff", "--help"],
        &["policy", "check", "--help"],
        &["policy", "explain", "--help"],
        &["policy", "scaffold", "--help"],
        &["lint", "--help"],
        &["bench", "chaos", "--help"],
        &["bench", "llm", "--help"],
        &["bench", "compare", "--help"],
        &["audit", "--help"],
        &["replay", "--help"],
        &["approve", "--help"],
        &["deny", "--help"],
        &["export", "--help"],
        &["init", "--help"],
        &["doctor", "--help"],
        &["licenses", "--help"],
    ] {
        let output = sandbox.run(command);
        assert!(output.status.success(), "{command:?}: {}", stderr(&output));
    }
}

#[test]
fn unimplemented_command_exits_2_with_key() {
    let sandbox = Sandbox::new();
    for (args, key) in [
        (&["bench", "chaos", "-f", "bench.yaml"][..], "E12-EN03-T05"),
        (&["policy", "check"], "E10-EN04-T01"),
        (&["approve", "h1"], "E11-EN03-T03"),
        (&["init"], "E12-S01-T03"),
    ] {
        let output = sandbox.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        let err = stderr(&output);
        assert!(err.contains("not implemented yet"), "{err}");
        assert!(err.contains(key), "{args:?}: {err}");
        assert!(output.stdout.is_empty(), "{args:?} wrote to stdout");
    }
}

#[test]
fn version_flag_prints_version() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(&["--version"]);
    assert!(output.status.success());
    assert_eq!(
        stdout(&output).trim(),
        format!("aircurtain {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn bad_usage_exits_2() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(&["install", "--host", "notepad"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
}
