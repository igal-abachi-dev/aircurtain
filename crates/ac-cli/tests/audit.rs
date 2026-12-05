//! E13-EN03-T02: `audit --catalog servers.yaml` over fixture servers: lint with the
//! token tax, the chaos smoke, the rug-pull check, a skipped credentialed server and one
//! that can't start.

mod support;

use support::{Sandbox, stderr, stdout};

/// The catalog: `{fx}` is the fixture binary.
const CATALOG: &str = "version: 1
servers:
  - name: fixture
    command: ['{fx}']
    smoke: [echo, add]
    note: the test fixture
  - name: pulled
    command: ['{fx}', '--behaviour', 'rugpull-after=3']
    smoke: [echo, nope]
  - name: shadow
    command: ['{fx}', '--behaviour', 'tool-shadowing-desc']
  - name: credentialed
    command: ['{fx}']
    requires: [AC_AUDIT_TEST_TOKEN_UNSET]
  - name: templated
    command: ['{fx}', '--behaviour', '${AC_AUDIT_TEST_BEHAVIOUR_UNSET}']
  - name: broken
    command: ['ac-no-such-server-binary']
";

fn catalog(sandbox: &Sandbox) -> (String, String) {
    let fixture = ac_testkit::fixture_bin().display().to_string();
    let text = CATALOG.replace("{fx}", &fixture.replace('\\', "/"));
    let path = sandbox.write("servers.yaml", &text).display().to_string();
    (path, fixture)
}

/// The report without what varies by machine and release.
fn stable(report: &str, fixture: &str) -> String {
    report
        .replace(&fixture.replace('\\', "/"), "[fixture]")
        .replace(env!("CARGO_PKG_VERSION"), "[version]")
}

#[test]
fn audit_cmd_markdown_snapshot() {
    let sandbox = Sandbox::new();
    let (path, fixture) = catalog(&sandbox);
    let output = sandbox.run(&["audit", "--catalog", &path]);
    // The rug-pulled server's definitions changed: exit 1.
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let err = stderr(&output);
    assert!(
        err.contains("audit: 3 audited, 2 skipped, 1 failed"),
        "{err}"
    );
    assert!(err.contains("definitions changed: pulled"), "{err}");
    let report = stable(&stdout(&output), &fixture);
    insta::assert_snapshot!(report);
}

#[test]
fn audit_cmd_html_and_out_file() {
    let sandbox = Sandbox::new();
    let fixture = ac_testkit::fixture_bin().display().to_string();
    let text = format!(
        "version: 1\nservers:\n  - name: fixture\n    command: ['{}']\n    smoke: [echo]\n",
        fixture.replace('\\', "/")
    );
    let path = sandbox.write("servers.yaml", &text).display().to_string();
    let out = sandbox.path("report.html");
    let output = sandbox.run(&[
        "audit",
        "--catalog",
        &path,
        "--format",
        "html",
        "--out",
        &out.display().to_string(),
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(output.stdout.is_empty(), "the report went to the file");
    let html = std::fs::read_to_string(&out).unwrap();
    assert!(html.starts_with("<!doctype html>"), "{html}");
    assert!(html.contains("<th>Chaos pass^5</th>"), "{html}");
    assert!(html.contains("<td>fixture</td>"), "{html}");
    assert!(html.contains("<td>stable</td>"), "{html}");
    assert!(html.contains("<h2>fixture</h2>"), "{html}");
}

#[test]
fn audit_cmd_rejects_bad_catalogs() {
    let sandbox = Sandbox::new();
    for (text, message) in [
        ("version: 1\nservers: []\n", "servers is empty"),
        (
            "version: 1\nservers:\n  - name: a\n",
            "server a: give exactly one of a non-empty command or a url",
        ),
        (
            "version: 1\nservers:\n  - { name: a, url: 'http://127.0.0.1:1/mcp' }\n  - { name: a, url: 'http://127.0.0.1:1/mcp' }\n",
            "server a is listed twice",
        ),
        (
            "version: 2\nservers:\n  - { name: a, url: x }\n",
            "version must be 1",
        ),
        (
            "version: 1\nservers:\n  - { name: a, url: x, bogus: 1 }\n",
            "bogus",
        ),
    ] {
        let path = sandbox.write("bad.yaml", text).display().to_string();
        let output = sandbox.run(&["audit", "--catalog", &path]);
        assert_eq!(output.status.code(), Some(2), "{text}");
        assert!(
            stderr(&output).contains(message),
            "{text}: {}",
            stderr(&output)
        );
        assert!(output.stdout.is_empty());
    }
    let output = sandbox.run(&["audit", "--catalog", "missing.yaml"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("missing.yaml"),
        "{}",
        stderr(&output)
    );
}
