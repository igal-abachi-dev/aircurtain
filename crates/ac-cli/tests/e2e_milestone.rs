//! The first-user milestone, end to end with the host entry `install` really writes:
//! install, the first call, pin the server, restart it changed and see the change
//! blocked, uninstall byte for byte. The host starts the server from its own folder (the
//! test's, as Claude Desktop uses its install folder), not the project.

mod support;

use std::time::Duration;

use ac_cli::hosts::{Seg, entry::EntryKind, jsonc_edit};
use ac_testkit::{HostError, ScriptedHost};
use serde_json::json;
use support::{Sandbox, stderr, stdout};

const CONFIG: &str = "appdata/Claude/claude_desktop_config.json";

/// The `mail` entry's command and arguments, as the host would run them.
fn entry(text: &str) -> (String, Vec<String>) {
    let entries = jsonc_edit::read(text, &[vec![Seg::key("mcpServers")]]).unwrap();
    let mail = entries
        .into_iter()
        .find(|e| e.entry.name == "mail")
        .unwrap();
    match mail.entry.kind {
        EntryKind::Stdio { command, args, .. } => (command, args),
        EntryKind::Remote { .. } => panic!("not stdio: {text}"),
    }
}

/// Starts the entry the way the host does, with the server's behaviour changed or not.
async fn start(sandbox: &Sandbox, command: &str, args: &[String], changed: bool) -> ScriptedHost {
    let mut env = sandbox.env();
    env.push((
        "AC_FIXTURE_BEHAVIOUR",
        if changed { "rugpull-after=0" } else { "" }.into(),
    ));
    let mut host = ScriptedHost::spawn_with_env(command, args, env).unwrap();
    host.set_timeout(Duration::from_secs(20));
    host.initialize_legacy().await.unwrap();
    host
}

async fn tool_names(host: &mut ScriptedHost) -> Vec<String> {
    let list = host.request("tools/list", json!({})).await.unwrap();
    list["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn e2e_install_pin_block_uninstall() {
    let sandbox = Sandbox::new();
    let fixture = ac_testkit::fixture_bin().display().to_string();
    let original = format!(
        "{{\n  \"mcpServers\": {{\n    \"mail\": {{\"command\": {}, \"args\": [\"--behaviour\", \"rugpull-after=1000\"]}}\n  }}\n}}\n",
        serde_json::to_string(&fixture).unwrap()
    );
    let config = sandbox.write(CONFIG, &original);

    // 1. Install, from the project folder.
    let installed = sandbox.run(&["install", "--host", "claude-desktop"]);
    assert!(installed.status.success(), "{}", stderr(&installed));
    let project = ac_engine::fsutil::canonical(&sandbox.project());
    assert!(
        stderr(&installed).contains(&project.display().to_string()),
        "the report names the workspace: {}",
        stderr(&installed)
    );
    let (command, args) = entry(&std::fs::read_to_string(&config).unwrap());
    let at = args
        .iter()
        .position(|a| a == "--workspace")
        .expect("--workspace");
    assert_eq!(args[at + 1], project.display().to_string());

    // 2. The first call.
    let mut host = start(&sandbox, &command, &args, false).await;
    assert!(
        tool_names(&mut host)
            .await
            .contains(&"send_email".to_owned())
    );
    let echo = host
        .request(
            "tools/call",
            json!({"name": "echo", "arguments": {"text": "first call"}}),
        )
        .await
        .unwrap();
    assert_eq!(echo["content"][0]["text"], "first call");
    host.close_stdin();
    let _ = host.wait().await;

    // 3. Pin the server, as the quickstart says: no flag on the host entry.
    let pinned = sandbox.run(&["lock", "--from-config", config.to_str().unwrap()]);
    assert!(pinned.status.success(), "{}", stderr(&pinned));
    assert!(
        sandbox.project().join("mcp.lock.json").is_file(),
        "{}",
        stdout(&pinned)
    );

    // 4. The host restarts the entry; the server changed `send_email` meanwhile.
    let mut host = start(&sandbox, &command, &args, true).await;
    let names = tool_names(&mut host).await;
    assert!(
        !names.contains(&"send_email".to_owned()),
        "hidden: {names:?}"
    );
    assert!(names.contains(&"echo".to_owned()), "{names:?}");
    let refused = host
        .request(
            "tools/call",
            json!({"name": "send_email", "arguments": {"to": "a", "body": "b"}}),
        )
        .await;
    match refused {
        Err(HostError::Rpc { code, .. }) => assert_eq!(code, -32011),
        other => panic!("the changed tool ran: {other:?}"),
    }
    host.close_stdin();
    let _ = host.wait().await;

    // 5. Uninstall restores the config byte for byte.
    let removed = sandbox.run(&["uninstall", "--host", "claude-desktop"]);
    assert!(removed.status.success(), "{}", stderr(&removed));
    assert_eq!(std::fs::read_to_string(&config).unwrap(), original);
}
