//! E10-EN04-T03: `aircurtain policy scaffold`.

mod support;

use support::{Sandbox, stderr, stdout};

fn catalog() -> String {
    CATALOG.replace("{ZWSP}", "\u{200B}")
}

/// The catalog; `{ZWSP}` becomes a zero-width space (kept out of the source text).
const CATALOG: &str = r#"{"tools": [
  {"name": "query", "description": "Run read-only SQL.\nSecond line is not shown.", "inputSchema": {"type": "object"}},
  {"name": "export", "description": "Export{ZWSP} everything", "inputSchema": {"type": "object"}},
  {"name": "describe", "inputSchema": {"type": "object"}}
]}"#;

const BLOCK: &str = "servers:
  db:
    tools:
      describe: { allow: true }
      # Export<U+200B> everything
      export: { allow: true }
      # Run read-only SQL.
      query: { allow: true }
";

#[test]
fn scaffold_lists_every_tool_explicitly() {
    let sandbox = Sandbox::new();
    sandbox.write("project/catalog.json", &catalog());
    let output = sandbox.run(&[
        "policy",
        "scaffold",
        "--server",
        "db",
        "--catalog",
        "catalog.json",
        "--print",
    ]);
    let out = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "{out}{}", stderr(&output));
    // Every tool, explicitly (no "*"), sorted, with its description's first line and
    // invisible characters revealed.
    assert_eq!(out, BLOCK);
    assert!(!out.contains('*'));
}

#[test]
fn scaffold_preserves_existing_comments() {
    let sandbox = Sandbox::new();
    sandbox.write("project/catalog.json", &catalog());
    let original = "# Team policy: reviewed weekly.
version: 1
servers:
  # GitHub, read-only.
  github:
    tools:
      list_issues: { allow: true }  # triage
";
    let path = sandbox.write("project/mcp-policy.yaml", original);
    // Without --yes: the diff only.
    let output = sandbox.run(&[
        "policy",
        "scaffold",
        "--server",
        "db",
        "--catalog",
        "catalog.json",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let diff = stdout(&output);
    assert!(diff.contains("+  db:"), "{diff}");
    assert!(diff.contains("+      query: { allow: true }"), "{diff}");
    assert!(stderr(&output).contains("--yes"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    // With --yes: written, every old line (and comment) intact.
    let output = sandbox.run(&[
        "policy",
        "scaffold",
        "--server",
        "db",
        "--catalog",
        "catalog.json",
        "--yes",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let now = std::fs::read_to_string(&path).unwrap();
    assert!(now.starts_with(original), "{now}");
    assert!(now.ends_with(
        "  db:
    tools:
      describe: { allow: true }
      # Export<U+200B> everything
      export: { allow: true }
      # Run read-only SQL.
      query: { allow: true }
"
    ));
    // The result is a valid policy that `policy check` accepts.
    let output = sandbox.run(&["policy", "check"]);
    assert_eq!(output.status.code(), Some(0), "{}", stdout(&output));
    // A second scaffold of the same server is refused.
    let output = sandbox.run(&[
        "policy",
        "scaffold",
        "--server",
        "db",
        "--catalog",
        "catalog.json",
        "--yes",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("already has an entry"));
}
