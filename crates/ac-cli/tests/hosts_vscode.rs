//! VS Code: `servers`, JSONC, profiles, Insiders, and the shared root `.mcp.json`.

mod support;

use ac_cli::hosts::{HostId, Scope, adapter};
use support::{
    Sandbox, fixture,
    hosts::{assert_roundtrip, entries, env, install},
    stdout,
};

#[test]
fn vscode_servers_format_wrap_preserves_inputs_and_comments() {
    let dir = tempfile::tempdir().unwrap();
    let env = env(dir.path());
    let file = &adapter(HostId::Vscode).locate(Scope::Project, &env)[0];
    assert_eq!(file.path, env.project.join(".vscode").join("mcp.json"));
    let text = fixture("vscode/mcp.json");
    let out = install(file, &text);
    let inputs = r#"  "inputs": [
    { "id": "directory", "type": "promptString", "description": "Local demo directory" },
  ],"#;
    assert!(out.contains(inputs), "{out}");
    assert!(out.contains("// Local documentation server."));
    assert!(out.contains(r#""type": "stdio","#));
    assert!(
        out.contains(r#""--", "node", "${input:directory}"],"#),
        "{out}"
    );
    assert!(out.ends_with("  },\n}\n"), "trailing commas kept");
    assert!(entries(file, &out)[0].is_wrapped());
    assert_roundtrip(file, &text);
}

#[test]
fn vscode_profiles_enumerated() {
    let dir = tempfile::tempdir().unwrap();
    let env = env(dir.path());
    for profile in ["work", "play"] {
        std::fs::create_dir_all(env.app_config.join("Code/User/profiles").join(profile)).unwrap();
    }
    let paths: Vec<_> = adapter(HostId::Vscode)
        .locate(Scope::User, &env)
        .into_iter()
        .map(|f| f.path)
        .collect();
    let user = env.app_config.join("Code").join("User");
    assert!(paths.contains(&user.join("mcp.json")));
    assert!(paths.contains(&user.join("profiles").join("work").join("mcp.json")));
    assert!(paths.contains(&user.join("profiles").join("play").join("mcp.json")));
    assert!(
        paths.contains(
            &env.app_config
                .join("Code - Insiders")
                .join("User")
                .join("mcp.json")
        )
    );
}

#[test]
fn root_mcp_json_reported_for_both_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let env = env(dir.path());
    let vscode = adapter(HostId::Vscode).locate(Scope::Project, &env);
    let root = vscode
        .iter()
        .find(|f| f.path == env.project.join(".mcp.json"))
        .unwrap();
    assert!(root.hosts.contains(&HostId::ClaudeCode) && root.hosts.contains(&HostId::Vscode));

    // The CLI names both readers and wraps the entry once.
    let sandbox = Sandbox::new();
    sandbox.write(
        "project/.mcp.json",
        r#"{"mcpServers": {"docs": {"command": "node", "args": ["d.js"]}}}"#,
    );
    let output = sandbox.run(&["install", "--host", "vscode", "--dry-run"]);
    assert!(output.status.success());
    let report = stdout(&output);
    assert!(report.contains("(Claude Code + VS Code)"), "{report}");
    assert_eq!(report.matches("  docs").count(), 1, "{report}");
}
