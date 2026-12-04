# ADR-0006 · Host configuration editing

## Status

Proposed. Format-preserving edits were verified using repository fixtures. Live Windows configuration paths, Claude Code's 10-minute rewrite observation, and Codex's installed trust state require a run with access to those host files.

## Context

An install must wrap the selected server entry and preserve interpolation, comments, and unrelated settings.

## Consequences

The fixtures are synthetic and contain no local account data. The live host path and scope checks are required before treating these paths as confirmed on the Windows reference machine.

## Evidence

```powershell
cargo run --manifest-path spikes/hosts/Cargo.toml
```

| Host | Windows paths from plan §14.1 | Fixture shape |
|---|---|---|
| Claude Desktop | `%APPDATA%\Claude\claude_desktop_config.json` | JSON `mcpServers` |
| Claude Code | project `.mcp.json`, user/local `%USERPROFILE%\.claude.json` | JSON top-level `mcpServers` and `projects[absolutePath].mcpServers` |
| Cursor | project `.cursor\mcp.json`, user `%USERPROFILE%\.cursor\mcp.json` | JSON `mcpServers`, including `${env:DEMO_DIRECTORY}` |
| VS Code | workspace `.vscode\mcp.json`, user/profile `%APPDATA%\Code\User\mcp.json`, portable root `.mcp.json` | JSONC `servers` and `inputs`. The portable format uses `mcpServers`. |
| OpenAI Codex | user `%USERPROFILE%\.codex\config.toml`, project `.codex\config.toml` | TOML `[mcp_servers.demo]` |

The fixtures are under [the CLI host test data](../../crates/ac-cli/testdata/hosts/). The JSONC demo used `CstRootNode::parse`, `object_value`, and `CstObjectProp::set_value` to edit two properties. It preserved the workspace inputs, comments, trailing commas, and key order.

```diff
       // Local documentation server.
       "type": "stdio",
-      "command": "node",
-      "args": ["${input:directory}"],
+      "command": "aircurtain",
+      "args": ["wrap", "--name", "demo", "--", "node", "${input:directory}"],
```

The TOML demo used `toml_edit::DocumentMut`, retained the command value's decoration, and inserted the wrapping arguments before the existing array entries.

```diff
 [mcp_servers.demo]
-command = "node" # Keep the command comment.
-args = ["demo.mjs", "workspace"]
+command = "aircurtain" # Keep the command comment.
+args = ["wrap", "--name", "demo", "--","demo.mjs", "workspace"]
```

## Decision

Use the JSONC CST for JSON/JSONC hosts and `toml_edit` for Codex. Reparse each edited document. Preserve the plan's compare-and-swap requirement for Claude Code and defer a trust-detection rule until the installed Codex config has been verified.
