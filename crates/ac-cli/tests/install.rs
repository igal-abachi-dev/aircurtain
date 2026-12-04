//! `install` / `uninstall` safety: dry run, backup, reasons, npx warning.

mod support;

use support::{Sandbox, fixture, run_in, stderr, stdout};

fn cursor(sandbox: &Sandbox, text: &str) -> std::path::PathBuf {
    sandbox.write("home/.cursor/mcp.json", text)
}

#[test]
fn install_dry_run_writes_nothing() {
    let sandbox = Sandbox::new();
    let text = fixture("cursor/mcp.json");
    let path = cursor(&sandbox, &text);
    let output = sandbox.run(&[
        "install",
        "--host",
        "cursor",
        "--scope",
        "user",
        "--dry-run",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let report = stdout(&output);
    assert!(
        report.contains("demo") && report.contains("wrapped"),
        "{report}"
    );
    assert!(
        report.contains("+++ ") && report.contains("\"wrap\", \"--name\", \"demo\""),
        "{report}"
    );
    assert!(stderr(&output).contains("dry run: nothing was written"));
    let backups = std::fs::read_dir(path.parent().unwrap()).unwrap().count();
    assert_eq!(backups, 1, "no backup on a dry run");
}

#[test]
fn install_creates_backup() {
    let sandbox = Sandbox::new();
    let text = fixture("cursor/mcp.json");
    let path = cursor(&sandbox, &text);
    let output = sandbox.run(&["install", "--host", "cursor"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let backup = path.with_file_name("mcp.json.aircurtain.bak");
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), text);
    assert!(std::fs::read_to_string(&path).unwrap().contains("\"wrap\""));
    assert!(stderr(&output).contains("restart Cursor"));

    let again = sandbox.run(&["install", "--host", "cursor"]);
    assert!(
        stdout(&again).contains("already wrapped"),
        "{}",
        stdout(&again)
    );

    let removed = sandbox.run(&["uninstall", "--host", "cursor"]);
    assert!(removed.status.success());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn install_reports_skipped_remote_reasons() {
    let sandbox = Sandbox::new();
    cursor(
        &sandbox,
        r#"{"mcpServers": {
  "oauth": {"url": "https://example.com/mcp"},
  "keyed": {"url": "https://example.com/mcp", "headers": {"X-Key": "${env:KEY}"}},
  "local": {"command": "node", "args": ["l.js"]}
}}"#,
    );
    let plain = stdout(&sandbox.run(&["install", "--host", "cursor", "--dry-run"]));
    assert!(plain.contains("pass --remote"), "{plain}");
    let remote = stdout(&sandbox.run(&["install", "--host", "cursor", "--dry-run", "--remote"]));
    let line = |name: &str| {
        remote
            .lines()
            .find(|l| l.trim_start().starts_with(name))
            .unwrap()
            .to_owned()
    };
    assert!(line("oauth").contains("OAuth"), "{remote}");
    assert!(line("keyed").contains("not implemented yet"), "{remote}");
    assert!(line("local").contains("wrapped"), "{remote}");
}

#[test]
fn install_warns_on_npx_cache_path() {
    let sandbox = Sandbox::new();
    cursor(&sandbox, &fixture("cursor/mcp.json"));
    let npx = sandbox.path("npm-cache/_npx/1a2b3c/node_modules/.bin");
    std::fs::create_dir_all(&npx).unwrap();
    let copy = npx.join(format!("aircurtain{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(support::bin(), &copy).unwrap();
    let output = run_in(
        &copy,
        &["install", "--host", "cursor", "--dry-run"],
        &sandbox.env(),
        &sandbox.project(),
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("npx's temporary cache"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn install_without_config_exits_2() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(&["install", "--host", "cursor"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("no Cursor config found"));
}
