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
    assert!(line("oauth").contains("bridged"), "{remote}");
    assert!(line("oauth").contains("OAuth"), "{remote}");
    assert!(line("keyed").contains("bridged"), "{remote}");
    assert!(line("keyed").contains("static headers"), "{remote}");
    assert!(line("local").contains("wrapped"), "{remote}");
}

/// The Cursor config with remote entries of every kind.
const REMOTE_CONFIG: &str = r#"{
  // remote servers
  "mcpServers": {
    "linear": {"url": "https://mcp.linear.app/mcp"},
    "keyed": {"type": "http", "url": "URL", "headers": {"Authorization": "Bearer tokA", "X-Tenant": "${env:TENANT}"}},
    "old-sse": {"type": "sse", "url": "https://old.example.com/sse"},
    "socket": {"type": "ws", "url": "wss://ws.example.com/mcp"},
    "local": {"command": "node", "args": ["l.js"]},
  }
}"#;

#[tokio::test]
async fn install_remote_bridges_and_uninstall_restores() {
    let fixture =
        support::HttpFixture::start(&["--era", "modern", "--behaviour", "bearer-users=alice:tokA"]);
    let sandbox = Sandbox::new();
    let text = REMOTE_CONFIG.replace("URL", &fixture.url());
    let path = cursor(&sandbox, &text);

    let out = sandbox.run(&["install", "--host", "cursor", "--remote"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let report = stdout(&out);
    let line = |name: &str| {
        report
            .lines()
            .find(|l| l.trim_start().starts_with(name))
            .unwrap_or_else(|| panic!("{name}: {report}"))
            .to_owned()
    };
    assert!(line("linear").contains("bridged"), "{report}");
    assert!(line("keyed").contains("bridged"), "{report}");
    assert!(line("old-sse").contains("HTTP+SSE"), "{report}");
    assert!(line("socket").contains("WebSocket"), "{report}");
    assert!(line("local").contains("wrapped"), "{report}");

    let bridged = std::fs::read_to_string(&path).unwrap();
    assert!(
        bridged.starts_with(
            "{
  // remote servers
"
        ),
        "comments survive: {bridged}"
    );
    assert!(
        !bridged.contains("Bearer tokA\", \"--"),
        "no token in args: {bridged}"
    );
    let entries = ac_cli::hosts::jsonc_edit::read(
        &bridged,
        &[vec![ac_cli::hosts::Seg::Key("mcpServers".into())]],
    )
    .unwrap();
    let entry = |name: &str| {
        entries
            .iter()
            .find(|e| e.entry.name == name)
            .unwrap()
            .entry
            .kind
            .clone()
    };
    let ac_cli::hosts::entry::EntryKind::Stdio { args, .. } = entry("linear") else {
        panic!("linear is not bridged: {bridged}");
    };
    assert!(args.contains(&"--oauth".to_owned()), "{args:?}");
    let ac_cli::hosts::entry::EntryKind::Stdio {
        command, args, env, ..
    } = entry("keyed")
    else {
        panic!("keyed is not bridged: {bridged}");
    };
    assert!(bridged.contains("\"type\": \"stdio\""), "{bridged}");
    let headers = env.unwrap()["AIRCURTAIN_HEADERS"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(headers.contains("Bearer tokA") && headers.contains("${env:TENANT}"));

    // The bridged entry runs: the host's command, args and env reach the server.
    let mut vars = sandbox.env();
    vars.push(("AIRCURTAIN_HEADERS", headers.clone().into()));
    vars.push(("TENANT", "acme".into()));
    let mut host = ac_testkit::ScriptedHost::spawn_with_env(&command, &args, vars).unwrap();
    host.set_timeout(std::time::Duration::from_secs(20));
    host.discover_modern().await.unwrap();
    let who = host
        .request(
            "tools/call",
            serde_json::json!({"name": "whoami", "arguments": {}}),
        )
        .await
        .unwrap_or_else(|e| panic!("{e}: {:?}", host.stderr_lines()));
    assert_eq!(who["content"][0]["text"], "alice");
    host.close_stdin();
    let _ = host.wait().await;

    let again = sandbox.run(&["install", "--host", "cursor", "--remote"]);
    assert!(
        stdout(&again).contains("already wrapped"),
        "{}",
        stdout(&again)
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        bridged,
        "idempotent"
    );

    let removed = sandbox.run(&["uninstall", "--host", "cursor"]);
    assert!(removed.status.success(), "{}", stderr(&removed));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        text,
        "byte-identical restore"
    );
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
