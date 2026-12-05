# Quickstart (Windows)

Two minutes from install to a pinned, policed MCP server. Windows 10 and 11 come first; the
same commands work on Linux and macOS. The packages also install `ac`, a short name for
`aircurtain`, for cmd.exe, Git Bash and other shells. In PowerShell, `ac` is the built-in
alias of `Add-Content` and wins over the program, so type `aircurtain` (or `ac.exe`) there,
as the commands below do.

> **Pre-release.** Until the first release is published, build from source instead of
> step 1: `cargo install --path crates/ac-cli --locked` (Rust from `rust-toolchain.toml`),
> then continue with step 2.

## 1. Install

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/igal-abachi-dev/aircurtain/releases/latest/download/aircurtain-installer.ps1 | iex"
```

The installer puts `aircurtain.exe` and `ac.exe` in `%USERPROFILE%\.cargo\bin` and adds
that folder to your user `PATH`; no admin rights needed. Open a new terminal afterwards.

Other ways: `winget install aircurtain`, Scoop, or `npx aircurtain --help` to try it without
installing. Configure hosts from a persistent install (the installer, winget, Scoop or
cargo): a host config stores the absolute path of the executable.

## 2. Wrap your Claude Desktop servers

Run it from your project folder: that's where the policy (`mcp-policy.yaml`) and the
lockfile (`mcp.lock.json`) of the later steps will live.

```powershell
cd C:\path\to\your\project
aircurtain install --host claude-desktop --dry-run   # shows the change
aircurtain install --host claude-desktop
```

Each stdio server entry now starts through `aircurtain wrap --name <key> --workspace
<your project> -- <original command>`. The host starts servers in a folder of its own
choosing, so `--workspace` tells aircurtain where to find the policy and the lockfile.
Only `command` and `args` change; a backup is written next to the config, and
`aircurtain uninstall --host claude-desktop` restores it byte for byte. Remote (URL)
entries are listed and skipped; `--remote` bridges them too.

The other hosts are `claude-code`, `cursor`, `vscode` and `codex`
(`--scope project|user|local`).

## 3. Restart Claude Desktop

Quit it from the tray icon (closing the window leaves it running) and start it again. The
wrapped servers start under aircurtain; nothing changes for the model yet. With no policy,
aircurtain runs in **dev mode**: every tool stays visible and only the immutable guards
apply (frame limits, Unicode smuggling, SSRF and path checks, the lockfile if one exists).

## 4. Open RPC Optics

```powershell
aircurtain inspect
```

The browser opens `http://127.0.0.1:6274/` with a one-time token. Ask Claude something
that uses a tool.

## 5. See the traffic

The timeline shows both directions of every session: `initialize`, `tools/list`, each
`tools/call` and its result, with timings. Select a frame for its JSON, an
invisible-character reveal, and a diff against another frame. **Edit & Replay** sends a
modified call to the live server or to a fresh sandbox instance.

## 6. Pin the catalogs

In the same project folder:

```powershell
aircurtain lock --from-config "$env:APPDATA\Claude\claude_desktop_config.json"
```

`mcp.lock.json` now pins every tool, prompt, resource and server instruction by its
RFC 8785 hash ([lockfile spec](lockfile-spec.md)). **Restart Claude Desktop** so the
servers load it. From then on a changed description or schema (a rug-pull) is hidden and
blocked, and the UI raises an alert. A lockfile in the workspace is always verified; it
needs no flag. Re-pin intended
changes with `aircurtain lock --update SERVER[/TOOL]`; see what changed with `aircurtain lock diff`.

## 7. Write a policy

```powershell
aircurtain policy scaffold --server filesystem
```

This writes an explicit allowlist of the server's current tools into `mcp-policy.yaml`
(after showing the diff). Tighten it: remove tools, lock parameters, add CEL conditions,
put `hold:` on the calls you want to approve by hand. Then:

```powershell
aircurtain policy check
aircurtain policy explain --server filesystem --tool write_file --args '{\"path\":\"C:/Windows/x\"}'
```

With a policy present, unlisted tools are hidden and denied (**policy mode**). The
[policy reference](policy-reference.md) lists every field.

## Next

- [CI guide](ci.md): `lock --check`, `lint` and `bench chaos` on every pull request.
- [Security](security.md): what aircurtain does and does not protect against.
- `aircurtain doctor` diagnoses command resolution, host paths, the database and the UI port.
