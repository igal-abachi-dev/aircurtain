//! JSON hosts (Claude Desktop, Cursor): only `command` and `args` change.

mod support;

use support::{
    fixture,
    hosts::{BIN, assert_roundtrip, entries, install, json_file},
};

fn bin_json() -> String {
    serde_json::to_string(BIN).unwrap()
}

#[test]
fn claude_desktop_wrap_changes_only_command_and_args() {
    let text = fixture("claude-desktop/claude_desktop_config.json");
    let out = install(&json_file("mcpServers"), &text);
    let (old, new): (Vec<_>, Vec<_>) = (text.lines().collect(), out.lines().collect());
    assert_eq!(old.len(), new.len());
    let changed: Vec<usize> = (0..old.len()).filter(|&i| old[i] != new[i]).collect();
    assert_eq!(changed.len(), 1, "one line changed:\n{out}");
    let line = new[changed[0]];
    assert_eq!(
        line,
        format!(
            r#"    "demo": {{ "command": {}, "args": ["wrap", "--name", "demo", "--", "node", "demo.mjs", "workspace"] }}"#,
            bin_json()
        )
    );
    let diff = ac_cli::commands::install::diff(std::path::Path::new("c.json"), &text, &out);
    assert_eq!(
        diff.lines()
            .filter(|l| l.starts_with('-') && !l.starts_with("---"))
            .count(),
        1
    );
    assert_eq!(
        diff.lines()
            .filter(|l| l.starts_with('+') && !l.starts_with("+++"))
            .count(),
        1
    );
}

#[test]
fn cursor_preserves_env_interpolation() {
    let text = fixture("cursor/mcp.json");
    let file = json_file("mcpServers");
    let out = install(&file, &text);
    assert!(
        out.contains(r#""node", "demo.mjs", "${env:DEMO_DIRECTORY}"]"#),
        "{out}"
    );
    let entry = &entries(&file, &out)[0];
    assert!(entry.is_wrapped());
}

#[test]
fn json_unwrap_restores_bytes() {
    assert_roundtrip(
        &json_file("mcpServers"),
        &fixture("claude-desktop/claude_desktop_config.json"),
    );
    assert_roundtrip(&json_file("mcpServers"), &fixture("cursor/mcp.json"));
    // Comments, trailing commas, CRLF, multi-line arrays, escapes, no args, empty args.
    let jsonc = "{\r\n  // servers\r\n  \"mcpServers\": {\r\n    \"a\": {\r\n      \"command\": \"C:\\\\Program Files\\\\node.exe\", /* inline */\r\n      \"args\": [\r\n        \"x y\",\r\n        \"\\u0041\",\r\n      ],\r\n    },\r\n    \"b\": { \"command\": \"uvx\" },\r\n    \"c\": { \"args\": [ ], \"command\": \"npx\", \"env\": {} },\r\n  },\r\n}\r\n";
    assert_roundtrip(&json_file("mcpServers"), jsonc);
    let wrapped = install(&json_file("mcpServers"), jsonc);
    assert!(wrapped.contains("// servers") && wrapped.contains("/* inline */"));
    assert!(
        wrapped.contains(r#""--", "C:\\Program Files\\node.exe", "x y""#),
        "{wrapped}"
    );
}
