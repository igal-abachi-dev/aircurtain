//! Claude Code: project, user and local scopes; compare-and-swap writes.

mod support;

use std::path::PathBuf;

use ac_cli::{
    commands::install::{Mode, rewrite},
    hosts::{HostError, HostId, Scope, adapter, entry::WrapOpts, write_cas},
};
use support::{
    fixture,
    hosts::{BIN, entries, env, install, install_mode, rows},
};

#[test]
fn claude_code_project_scope_wrap() {
    let dir = tempfile::tempdir().unwrap();
    let env = env(dir.path());
    let files = adapter(HostId::ClaudeCode).locate(Scope::Project, &env);
    assert_eq!(files.len(), 1);
    let file = &files[0];
    assert_eq!(file.path, env.project.join(".mcp.json"));
    assert_eq!(file.hosts, [HostId::ClaudeCode, HostId::Vscode]);
    let text = r#"{
  "mcpServers": {
    "docs": { "command": "npx", "args": ["-y", "docs-mcp"], "alwaysLoad": true, "timeout": 30000 }
  }
}
"#;
    let out = install(file, text);
    assert!(
        out.contains(r#""alwaysLoad": true, "timeout": 30000"#),
        "{out}"
    );
    assert!(entries(file, &out)[0].is_wrapped());
}

#[test]
fn claude_code_local_scope_under_projects() {
    let dir = tempfile::tempdir().unwrap();
    let mut env = env(dir.path());
    env.project = PathBuf::from(if cfg!(windows) {
        r"C:\workspace\sample"
    } else {
        "C:/workspace/sample"
    });
    let text = fixture("claude-code/claude.json");
    let code = adapter(HostId::ClaudeCode);

    let local = &code.locate(Scope::Local, &env)[0];
    assert_eq!(local.path, env.home.join(".claude.json"));
    assert!(
        local
            .warnings
            .iter()
            .any(|w| w.contains("Claude Code may rewrite this file"))
    );
    let found = entries(local, &text);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].entry.name, "local-demo");
    assert_eq!(
        found[0].container,
        ["projects", "C:/workspace/sample", "mcpServers"]
    );
    let out = install(local, &text);
    assert!(
        out.contains(
            r#""user-demo": { "type": "stdio", "command": "node", "args": ["user.mjs"] }"#
        ),
        "user entry untouched: {out}"
    );
    assert!(out.contains(r#""--", "node", "local.mjs"]"#), "{out}");

    let user = &code.locate(Scope::User, &env)[0];
    let user_entries = entries(user, &text);
    assert_eq!(user_entries.len(), 1);
    assert_eq!(user_entries[0].entry.name, "user-demo");
}

#[test]
fn claude_code_cas_retries_on_concurrent_change() {
    let dir = tempfile::tempdir().unwrap();
    let env = env(dir.path());
    let file = adapter(HostId::ClaudeCode)
        .locate(Scope::User, &env)
        .remove(0);
    std::fs::create_dir_all(&env.home).unwrap();
    std::fs::write(
        &file.path,
        r#"{"mcpServers": {"a": {"command": "node", "args": ["a.js"]}}, "numStartups": 1}"#,
    )
    .unwrap();
    let code = adapter(HostId::ClaudeCode);
    let mut computed = 0;
    let (_, written) = write_cas(
        &file.path,
        |text| {
            computed += 1;
            rewrite(code.as_ref(), &file, text, &install_mode())
        },
        |attempt| {
            if attempt == 0 {
                // Claude Code writes the file between our read and our write.
                std::fs::write(&file.path, r#"{"mcpServers": {"a": {"command": "node", "args": ["a.js"]}}, "numStartups": 2}"#).unwrap();
            }
        },
    )
    .unwrap();
    assert_eq!(computed, 2, "recomputed after the concurrent change");
    let on_disk = std::fs::read_to_string(&file.path).unwrap();
    assert_eq!(on_disk, written);
    assert!(
        on_disk.contains(r#""numStartups": 2"#),
        "their change survives: {on_disk}"
    );
    assert!(on_disk.contains(r#""--", "node", "a.js""#));

    // A file that never settles gives up after three attempts.
    let mut n = 0;
    let error = write_cas(
        &file.path,
        |text| Ok(text.to_owned()),
        |_| {
            n += 1;
            std::fs::write(&file.path, format!("{{\"n\": {n}}}")).unwrap();
        },
    )
    .unwrap_err();
    assert!(matches!(error, HostError::Contended(_)));
}

#[test]
fn claude_code_ws_entry_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let file = adapter(HostId::ClaudeCode)
        .locate(Scope::Project, &env(dir.path()))
        .remove(0);
    let text = r#"{"mcpServers": {
  "live": {"type": "ws", "url": "ws://localhost:9000/mcp"},
  "helper": {"type": "http", "url": "https://example.com/mcp", "headersHelper": "get-token.sh"},
  "oauth": {"type": "http", "url": "https://example.com/mcp"},
  "static": {"type": "sse", "url": "https://example.com/sse", "headers": {"Authorization": "Bearer ${env:T}"}}
}}"#;
    let remote = Mode::Install {
        opts: WrapOpts {
            binary_abs: PathBuf::from(BIN),
            workspace: None,
            policy: None,
        },
        only: Vec::new(),
        remote: true,
    };
    let reasons: Vec<(String, String, String)> = rows(&file, text, &remote)
        .into_iter()
        .map(|r| (r.entry, r.action.to_owned(), r.reason))
        .collect();
    let row = |name: &str| {
        let (_, action, reason) = reasons.iter().find(|(n, _, _)| n == name).unwrap();
        (action.clone(), reason.clone())
    };
    let skipped = |name: &str, why: &str| {
        let (action, reason) = row(name);
        assert_eq!(action, "skipped", "{name}");
        assert!(reason.contains(why), "{name}: {reason}");
    };
    skipped("live", "WebSocket");
    skipped("helper", "helper");
    skipped("static", "HTTP+SSE");
    // A Streamable HTTP entry without headers is bridged with OAuth.
    let (action, reason) = row("oauth");
    assert_eq!(action, "bridged");
    assert!(reason.contains("OAuth"), "{reason}");
    assert_eq!(
        install(&file, text),
        text,
        "without --remote nothing changes"
    );
}
