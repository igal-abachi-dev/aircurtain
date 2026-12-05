//! E10-EN04-T01: `aircurtain policy check`.

mod support;

use serde_json::Value;
use support::{Sandbox, stderr, stdout};

const STAR: &str = "version: 1
servers:
  github:
    tools:
      # Everything, for now.
      \"*\": { allow: true }
  db:
    tools:
      query: { allow: true }
";

#[test]
fn policy_check_reports_p001() {
    let sandbox = Sandbox::new();
    sandbox.write("project/mcp-policy.yaml", STAR);
    // A host config naming a server without an entry (AC-P002).
    sandbox.write(
        "project/.mcp.json",
        r#"{"mcpServers": {"files": {"command": "files-server"}}}"#,
    );
    let output = sandbox.run(&["policy", "check"]);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    let p001 = out
        .lines()
        .find(|l| l.contains("warning[AC-P001]"))
        .unwrap_or_else(|| panic!("{out}"));
    // file:line:col of the "*" rule (line 6).
    assert!(p001.contains("mcp-policy.yaml:6:"), "{p001}");
    assert!(p001.contains("'github'"), "{p001}");
    assert!(!out.contains("'db' allows"), "{out}");
    assert!(
        out.lines()
            .any(|l| l.contains("warning[AC-P002]") && l.contains("'files'")),
        "{out}"
    );
    // JSON output.
    let output = sandbox.run(&["policy", "check", "--format", "json"]);
    let body: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(body["errors"], 0);
    assert!(
        body["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["rule"] == "AC-P001" && d["line"] == 6 && d["level"] == "warning")
    );
}

#[test]
fn policy_check_ci_fails_on_monitor() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "project/mcp-policy.yaml",
        "version: 1\nmode: monitor\nservers:\n  db:\n    tools:\n      query: { allow: true }\n",
    );
    let output = sandbox.run(&["policy", "check"]);
    assert_eq!(output.status.code(), Some(0), "a warning without --ci");
    assert!(stdout(&output).contains("mcp-policy.yaml:2:1: warning[AC-P003]"));
    let output = sandbox.run(&["policy", "check", "--ci"]);
    assert_eq!(output.status.code(), Some(1), "{}", stdout(&output));
    assert!(stdout(&output).contains("error[AC-P003]"));
    // A clean policy passes --ci.
    sandbox.write(
        "project/mcp-policy.yaml",
        "version: 1\nservers:\n  db:\n    tools:\n      query: { allow: true }\n",
    );
    let output = sandbox.run(&["policy", "check", "--ci"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    assert!(stdout(&output).contains("0 error(s), 0 warning(s)"));
}

#[test]
fn policy_check_load_error_exit_2() {
    let sandbox = Sandbox::new();
    sandbox.write(
        "project/mcp-policy.yaml",
        "version: 1\nservers:\n  db:\n    tools:\n      query: { allow: true, alow: false }\n",
    );
    let output = sandbox.run(&["policy", "check"]);
    assert_eq!(output.status.code(), Some(2));
    let out = stdout(&output);
    assert!(out.contains("mcp-policy.yaml:5:"), "{out}");
    assert!(out.contains("error[load]"), "{out}");
    // No policy at all: a usage error too.
    let empty = Sandbox::new();
    let output = empty.run(&["policy", "check"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("no policy file found"));
    // A named file that doesn't exist.
    let output = empty.run(&["policy", "check", "--policy", "nope.yaml"]);
    assert_eq!(output.status.code(), Some(2));
}
