//! The pure wrap/unwrap rewrite, and its byte-exact text form.

mod support;

use std::path::PathBuf;

use ac_cli::hosts::entry::{EntryKind, ServerEntry, WrapOpts, unwrap, wrap};
use proptest::prelude::*;
use serde_json::{Map, Value, json};
use support::hosts::{BIN, assert_roundtrip, install, json_file, toml_file};

fn opts() -> WrapOpts {
    WrapOpts {
        binary_abs: PathBuf::from(BIN),
        workspace: Some(PathBuf::from(r"C:\work space")),
        policy: None,
    }
}

fn stdio(command: &str, args: &[String]) -> ServerEntry {
    let mut extra = Map::new();
    extra.insert("timeout".into(), json!(30));
    ServerEntry {
        name: "srv".into(),
        kind: EntryKind::Stdio {
            command: command.to_owned(),
            args: args.to_vec(),
            env: Some(Map::from_iter([(
                "TOKEN".to_owned(),
                json!("${env:TOKEN}"),
            )])),
            extra,
        },
    }
}

fn arg() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z0-9 ./-]{0,10}",
        Just("${VAR}".to_owned()),
        Just("${env:X}".to_owned()),
        Just("${input:y}".to_owned()),
        Just("${workspaceFolder}/src".to_owned()),
        "[\"' a-z\\\\]{0,6}",
        Just("--".to_owned()),
        Just("wrap".to_owned()),
    ]
}

fn command() -> impl Strategy<Value = String> {
    prop_oneof![
        "[a-z][a-z0-9 .\"'-]{0,10}",
        Just(r"C:\Program Files\nodejs\node.exe".to_owned()),
        Just("${env:HOME}/bin/server".to_owned()),
    ]
}

proptest! {
    #[test]
    fn wrap_unwrap_roundtrip(command in command(), args in prop::collection::vec(arg(), 0..5), with_args in any::<bool>()) {
        let entry = stdio(&command, &args);
        let wrapped = wrap(&entry, &opts()).unwrap();
        prop_assert_eq!(unwrap(&wrapped).unwrap(), entry);

        // The same through the text layer, JSON and TOML: install then uninstall
        // restores every byte.
        let mut server = Map::new();
        server.insert("command".into(), json!(command));
        if with_args || !args.is_empty() {
            server.insert("args".into(), json!(args));
        }
        let value = json!({"mcpServers": {"srv": server}});
        assert_roundtrip(&json_file("mcpServers"), &serde_json::to_string_pretty(&value).unwrap());
        assert_roundtrip(&json_file("mcpServers"), &serde_json::to_string(&value).unwrap());

        let mut toml = format!("[mcp_servers.srv]\ncommand = {}\n", toml_edit::Value::from(command.as_str()));
        if with_args || !args.is_empty() {
            let array: toml_edit::Array = args.iter().map(String::as_str).collect();
            toml.push_str(&format!("args = {array}\n"));
        }
        assert_roundtrip(&toml_file(), &toml);
    }
}

#[test]
fn wrap_preserves_variables_verbatim() {
    let args = vec![
        "${input:dir}".to_owned(),
        "${env:DEMO}".to_owned(),
        "${workspaceFolder}".to_owned(),
    ];
    let entry = stdio("${env:NODE}", &args);
    let EntryKind::Stdio {
        command,
        args: wrapped,
        env,
        extra,
    } = wrap(&entry, &opts()).unwrap().kind
    else {
        panic!("stdio");
    };
    assert_eq!(command, BIN);
    assert_eq!(
        wrapped,
        [
            "wrap",
            "--name",
            "srv",
            "--workspace",
            r"C:\work space",
            "--",
            "${env:NODE}",
            "${input:dir}",
            "${env:DEMO}",
            "${workspaceFolder}"
        ]
    );
    assert_eq!(env.unwrap()["TOKEN"], "${env:TOKEN}");
    assert_eq!(extra["timeout"], 30);

    let doc = r#"{"mcpServers": {"srv": {"command": "node", "args": ["${input:dir}", "${env:DEMO}"], "env": {"K": "${env:K}"}}}}"#;
    let out = install(&json_file("mcpServers"), doc);
    for kept in [
        r#""${input:dir}""#,
        r#""${env:DEMO}""#,
        r#""env": {"K": "${env:K}"}"#,
    ] {
        assert!(out.contains(kept), "{kept} in {out}");
    }
}

#[test]
fn wrap_is_idempotent() {
    let entry = stdio("node", &["server.js".to_owned()]);
    let wrapped = wrap(&entry, &opts()).unwrap();
    assert_eq!(wrap(&wrapped, &opts()), None, "already wrapped");
    assert_eq!(unwrap(&entry), None, "not wrapped");
    let doc = r#"{"mcpServers": {"srv": {"command": "node", "args": ["server.js"]}}}"#;
    let file = json_file("mcpServers");
    let once = install(&file, doc);
    assert_eq!(install(&file, &once), once);
}

#[test]
fn remote_entries_skipped_by_default() {
    let remote = ServerEntry {
        name: "remote".into(),
        kind: EntryKind::Remote {
            url: "https://example.com/mcp".into(),
            transport_type: Some("http".into()),
            headers: None,
            has_headers_helper: false,
            extra: Map::new(),
        },
    };
    assert_eq!(wrap(&remote, &opts()), None);
    let doc = r#"{"mcpServers": {"remote": {"type": "http", "url": "https://example.com/mcp"}, "local": {"command": "node"}}}"#;
    let file = json_file("mcpServers");
    let rows = support::hosts::rows(&file, doc, &support::hosts::install_mode());
    let remote_row = rows.iter().find(|r| r.entry == "remote").unwrap();
    assert_eq!(remote_row.action, "skipped");
    assert!(
        remote_row.reason.contains("--remote"),
        "{}",
        remote_row.reason
    );
    let out = install(&file, doc);
    assert!(
        out.contains(r#""remote": {"type": "http", "url": "https://example.com/mcp"}"#),
        "{out}"
    );
    let _: Value = serde_json::from_str(&out).unwrap();
}
