//! Codex: TOML `[mcp_servers.<name>]`.

mod support;

use ac_cli::hosts::{HostId, Scope, adapter, codex::TRUST_WARNING};
use support::{
    Sandbox, fixture,
    hosts::{assert_roundtrip, entries, env, install, toml_file},
    stderr,
};

#[test]
fn codex_toml_wrap_preserves_comments() {
    let text = fixture("codex/config.toml");
    let out = install(&toml_file(), &text);
    assert!(out.starts_with("# Codex fixture\n[mcp_servers.demo]\n"));
    assert!(
        out.contains(r"command = 'C:\Tools\aircurtain.exe' # Keep the command comment."),
        "{out}"
    );
    assert!(
        out.contains(r#"args = ["wrap", "--name", "demo", "--", "node", "demo.mjs", "workspace"]"#),
        "{out}"
    );
    assert!(entries(&toml_file(), &out)[0].is_wrapped());
    let _: toml_edit::DocumentMut = out.parse().unwrap();
}

#[test]
fn codex_unwrap_restores_bytes() {
    assert_roundtrip(&toml_file(), &fixture("codex/config.toml"));
    // Inline tables, no args (with and without a final newline), multi-line arrays.
    assert_roundtrip(
        &toml_file(),
        "[mcp_servers]\ndemo = { command = \"node\", args = ['a b'] }\nother = { command = \"uvx\" }\n",
    );
    assert_roundtrip(
        &toml_file(),
        "[mcp_servers.x]\ncommand = \"uvx\" # c\nenv = { A = \"1\" }\n",
    );
    assert_roundtrip(&toml_file(), "[mcp_servers.x]\ncommand = \"uvx\"");
    assert_roundtrip(
        &toml_file(),
        "[mcp_servers.x]\ncommand = \"node\"\nargs = [\n  \"one\",\n  \"two\", # trailing\n]\n\n[other]\nkeep = true\n",
    );
}

#[test]
fn codex_project_scope_warns_about_trust() {
    let dir = tempfile::tempdir().unwrap();
    let project = &adapter(HostId::Codex).locate(Scope::Project, &env(dir.path()))[0];
    assert!(project.warnings.iter().any(|w| w == TRUST_WARNING));
    let user = &adapter(HostId::Codex).locate(Scope::User, &env(dir.path()))[0];
    assert!(user.warnings.is_empty());

    let sandbox = Sandbox::new();
    sandbox.write("project/.codex/config.toml", &fixture("codex/config.toml"));
    let output = sandbox.run(&[
        "install",
        "--host",
        "codex",
        "--scope",
        "project",
        "--dry-run",
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains(TRUST_WARNING));
}
