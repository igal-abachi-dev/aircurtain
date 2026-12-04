//! `doctor`: every check, unsafe `.cmd` arguments, exit 1 on failure.

mod support;

use support::{Sandbox, stderr, stdout};

fn cursor_with(sandbox: &Sandbox, command: &str, args: &[&str]) {
    let doc = serde_json::json!({"mcpServers": {"demo": {"command": command, "args": args}}});
    sandbox.write("home/.cursor/mcp.json", &doc.to_string());
}

#[test]
fn doctor_reports_all_checks() {
    let sandbox = Sandbox::new();
    let fixture = ac_testkit::fixture_bin();
    cursor_with(&sandbox, fixture.to_str().unwrap(), &[]);
    let output = sandbox.run(&[
        "--db",
        sandbox.path("traces.db").to_str().unwrap(),
        "doctor",
    ]);
    let report = stdout(&output);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{report}\n{}",
        stderr(&output)
    );
    let mut checks = vec![
        "command demo (Cursor)",
        if cfg!(windows) {
            "job object"
        } else {
            "process group"
        },
        "database location",
        "UI port",
        "unwrapped servers",
        "binary path",
        "ac shadowing",
        "codex trust",
    ];
    if cfg!(windows) {
        checks.push("excluded port ranges");
    }
    for check in checks {
        let line = report
            .lines()
            .find(|l| l.contains(&format!("{check}:")))
            .unwrap_or_else(|| panic!("{check} missing:\n{report}"));
        assert!(
            ["OK  ", "WARN", "FAIL"].iter().any(|p| line.starts_with(p)),
            "{line}"
        );
    }
    assert!(
        report
            .lines()
            .any(|l| l.starts_with("OK    command demo (Cursor):") && l.contains("via Native")),
        "{report}"
    );
    assert!(
        report
            .lines()
            .any(|l| l.starts_with("WARN  unwrapped servers: demo (Cursor)")),
        "{report}"
    );
}

#[cfg(windows)]
#[test]
fn doctor_flags_unsafe_cmd_args() {
    let sandbox = Sandbox::new();
    let tool = sandbox.write("tools/tool.cmd", "@echo off\r\necho hi\r\n");
    cursor_with(&sandbox, tool.to_str().unwrap(), &["a&calc"]);
    let output = sandbox.run(&[
        "--db",
        sandbox.path("traces.db").to_str().unwrap(),
        "doctor",
    ]);
    let report = stdout(&output);
    assert_eq!(output.status.code(), Some(1), "{report}");
    let line = report
        .lines()
        .find(|l| l.contains("command demo (Cursor)"))
        .unwrap();
    assert!(line.starts_with("FAIL"), "{line}");
    assert!(line.contains("Error:"), "{line}");
}

#[test]
fn doctor_exit_1_on_fail() {
    let sandbox = Sandbox::new();
    let share = if cfg!(windows) {
        r"\\fileserver\share\traces.db"
    } else {
        "//fileserver/share/traces.db"
    };
    let output = sandbox.run(&["--db", share, "doctor"]);
    assert_eq!(output.status.code(), Some(1));
    let report = stdout(&output);
    assert!(
        report
            .lines()
            .any(|l| l.starts_with("FAIL  database location:")),
        "{report}"
    );
}

#[test]
fn excluded_ranges_parse() {
    use ac_cli::commands::doctor::{overlapping, parse_excluded_ranges};
    let netsh = "\nProtocol tcp Port Exclusion Ranges\n\nStart Port    End Port\n----------    --------\n      5357        5357\n      6250        6349\n     50000       50059     *\n\n* - Administered port exclusions.\n";
    let ranges = parse_excluded_ranges(netsh);
    assert_eq!(ranges, [(5357, 5357), (6250, 6349), (50000, 50059)]);
    assert_eq!(overlapping(&ranges), [(6250, 6349)]);
}
