//! install → snapshot → uninstall (byte-identical) → dry run (untouched), for every
//! host format, through the real binary with `APPDATA`/`USERPROFILE` in a temp dir.

mod support;

use support::{Sandbox, fixture, stderr};

struct Case {
    host: &'static str,
    fixture: &'static str,
    target: &'static str,
    args: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        host: "claude-desktop",
        fixture: "claude-desktop/claude_desktop_config.json",
        target: "appdata/Claude/claude_desktop_config.json",
        args: &[],
    },
    Case {
        host: "claude-code",
        fixture: "claude-code/claude.json",
        target: "home/.claude.json",
        args: &["--scope", "user"],
    },
    Case {
        host: "cursor",
        fixture: "cursor/mcp.json",
        target: "home/.cursor/mcp.json",
        args: &["--scope", "user"],
    },
    Case {
        host: "vscode",
        fixture: "vscode/mcp.json",
        target: "appdata/Code/User/mcp.json",
        args: &["--scope", "user"],
    },
    Case {
        host: "codex",
        fixture: "codex/config.toml",
        target: "home/.codex/config.toml",
        args: &["--scope", "user"],
    },
];

fn normalize(text: &str, sandbox: &Sandbox) -> String {
    let bin = dunce::canonicalize(support::bin())
        .unwrap()
        .display()
        .to_string();
    let json_bin = serde_json::to_string(&bin).unwrap();
    let json_bin = json_bin.trim_matches('"');
    let mut text = text
        .replace(json_bin, "<AIRCURTAIN>")
        .replace(&bin, "<AIRCURTAIN>");
    // The sandbox path, as written (canonical) and as created, raw and JSON-escaped:
    // installed entries name the project folder as `--workspace`.
    let forms = |path: &std::path::Path| {
        [
            dunce::canonicalize(path).unwrap().display().to_string(),
            path.display().to_string(),
        ]
    };
    let project = sandbox.project();
    for (path, placeholder) in forms(&project).into_iter().map(|p| (p, "<PROJECT>")).chain(
        forms(sandbox.dir.path())
            .into_iter()
            .map(|p| (p, "<SANDBOX>")),
    ) {
        let json = serde_json::to_string(&path).unwrap();
        text = text
            .replace(json.trim_matches('"'), placeholder)
            .replace(&path, placeholder);
    }
    text
        // TOML quotes a Windows path as a literal string and a Unix one as a basic string.
        .replace("'<AIRCURTAIN>'", "\"<AIRCURTAIN>\"")
        .replace("'<PROJECT>'", "\"<PROJECT>\"")
}

#[test]
fn e2e_install_roundtrip_all_hosts() {
    for case in CASES {
        if case.host == "claude-desktop" && !(cfg!(windows) || cfg!(target_os = "macos")) {
            continue;
        }
        let sandbox = Sandbox::new();
        let original = fixture(case.fixture);
        let path = sandbox.write(case.target, &original);
        let mut install = vec!["install", "--host", case.host];
        install.extend(case.args);

        let mut dry = install.clone();
        dry.push("--dry-run");
        let output = sandbox.run(&dry);
        assert!(
            output.status.success(),
            "{}: {}",
            case.host,
            stderr(&output)
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original,
            "{}: dry run touched the file",
            case.host
        );

        let output = sandbox.run(&install);
        assert!(
            output.status.success(),
            "{}: {}",
            case.host,
            stderr(&output)
        );
        let installed = std::fs::read_to_string(&path).unwrap();
        insta::assert_snapshot!(
            format!("install_{}", case.host.replace('-', "_")),
            normalize(&installed, &sandbox)
        );

        let mut uninstall = vec!["uninstall", "--host", case.host];
        uninstall.extend(case.args);
        let output = sandbox.run(&uninstall);
        assert!(
            output.status.success(),
            "{}: {}",
            case.host,
            stderr(&output)
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            original.as_bytes(),
            "{}: not byte-identical",
            case.host
        );
    }
}

#[cfg(windows)]
#[test]
fn e2e_install_claude_code_local_scope() {
    let sandbox = Sandbox::new();
    let original = fixture("claude-code/claude.json");
    let path = sandbox.write("home/.claude.json", &original);
    let scope = [
        "--host",
        "claude-code",
        "--scope",
        "local",
        "--workspace",
        r"C:\workspace\sample",
    ];
    let output = sandbox.run(&[&["install"][..], &scope].concat());
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("Claude Code may rewrite this file"));
    let installed = std::fs::read_to_string(&path).unwrap();
    assert!(
        installed.contains(r#""--", "node", "local.mjs"]"#),
        "{installed}"
    );
    assert!(installed.contains(r#""command": "node", "args": ["user.mjs"]"#));
    let output = sandbox.run(&[&["uninstall"][..], &scope].concat());
    assert!(output.status.success());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}
