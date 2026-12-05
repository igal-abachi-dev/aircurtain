# Manual host checklist (Windows 10 / 11)

The automated suites (`e2e_install`, `e2e_wrap`, `e2e_bridge`) cover the file rewrites and
the protocol with scripted hosts. This checklist covers what only the real AI tools show:
that each host starts the wrapped server, that traffic reaches the UI, and that nothing
is left running when the host quits (plan §1.4 #1, §14.1, §17).

Run it on **Windows 10** and **Windows 11**, once per host, and fill in the results table
at the end. Use a release build installed somewhere stable (not an `npx` cache):
`aircurtain doctor` must not report `WARN binary path`.

**The guided way:** `Test-Host.cmd -HostName <h>` at the repository root runs these steps
for one host. It checks the config bytes, the backup, the command path, the processes
left after the host quits and the byte-for-byte restore by itself, asks yes/no only for
what you have to see (the host's tool list, the model's answers, the UI), restores the
original config if anything differs, and writes a report with the results-table row to
the Desktop. The steps below are what it does, for running them by hand.

The commands use `aircurtain`: in PowerShell, `ac` is the built-in alias of `Add-Content`.

## Before you start

1. Build and put the binaries on `PATH`: `cargo build --release`, then add
   `target\release` (or install with `cargo install --path crates/ac-cli`).
2. `aircurtain doctor` → no `FAIL` lines. Note any `WARN` lines in the results table.
3. Have the reference filesystem server available: `npx -y @modelcontextprotocol/server-filesystem <dir>`
   (Node 20+). Pick a small test folder, e.g. `C:\ac-test` with two text files.
4. Make sure the host has **one** stdio entry for the filesystem server in its config
   (paths below). Keep a copy of the file: `copy <config> <config>.orig`.

| Host | Config file (user scope unless noted) | Top-level key |
|---|---|---|
| Claude Desktop | `%APPDATA%\Claude\claude_desktop_config.json` | `mcpServers` |
| Claude Code | project `.mcp.json`, user/local `%USERPROFILE%\.claude.json` | `mcpServers` (local: `projects["<dir>"].mcpServers`) |
| Cursor | `%USERPROFILE%\.cursor\mcp.json` (project: `.cursor\mcp.json`) | `mcpServers` |
| VS Code | `%APPDATA%\Code\User\mcp.json` (project: `.vscode\mcp.json`) | `servers` |
| Codex | `%USERPROFILE%\.codex\config.toml` | `[mcp_servers.<name>]` |

## Steps (repeat for each host)

`<h>` is one of `claude-desktop`, `claude-code`, `cursor`, `vscode`, `codex`.

1. **Dry run.** `aircurtain install --host <h> --dry-run`
   - [ ] The report lists the filesystem entry as `wrapped`.
   - [ ] The diff touches only `command` and `args`; comments, `env` and `${…}` variables are unchanged.
   - [ ] The config file is unchanged (`fc /b <config> <config>.orig` → no differences).
2. **Install.** `aircurtain install --host <h>`
   - [ ] `backup: <config>.aircurtain.bak` is printed and the backup equals the original.
   - [ ] `command` is the absolute path of `aircurtain.exe`; `args` starts with
     `wrap --name <entry> --workspace <the folder you ran install from> --`.
3. **Restart the host** (quit it fully, including any tray icon; for Claude Code start a new session).
   - [ ] The host shows the filesystem server as connected, with its tools.
4. **Use the server for 10 minutes.** Ask the model to list the test folder and to read one file, a few times.
   - [ ] Every call succeeds; results match the files on disk.
5. **Open the UI.** Run `aircurtain inspect` (or open the URL `aircurtain` printed to the host's MCP log).
   - [ ] The session appears in the sidebar with the entry's name, mode `wrap`, live.
   - [ ] The timeline shows `initialize` (or `server/discover`), `tools/list` and every `tools/call`, with their responses.
   - [ ] A frame's detail shows the raw JSON; "Copy as CLI" gives an `aircurtain replay <id>` command that works while the host runs.
6. **Quit the host** and wait 5 seconds.
   - [ ] Task Manager (Details tab) shows no `aircurtain.exe` and no `node.exe` started by the host.
   - [ ] The session shows as ended in the UI.
7. **Uninstall.** `aircurtain uninstall --host <h>`
   - [ ] `fc /b <config> <config>.orig` → "no differences encountered".
8. **Codex only, project scope:** `aircurtain install --host codex --scope project --dry-run` prints
   "Codex loads project config only in trusted projects".
9. **Claude Code only:** repeat steps 1–7 with `--scope local --workspace <project dir>`; the
   warning "Claude Code may rewrite this file; close running sessions first" is printed.

## Results

Mark each cell ✅ (all checks pass), ⚠️ (passes with notes) or ❌ (a check failed), and add
the date, the host version and notes below the table.

| Host | Windows 10 | Windows 11 |
|---|---|---|
| Claude Desktop | | |
| Claude Code | | |
| Cursor | | |
| VS Code | | |
| Codex | | |

Notes (host versions, `doctor` warnings, anything unexpected):

-
