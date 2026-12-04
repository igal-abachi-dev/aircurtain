# aircurtain: Postman + WAF for MCP

Inspect, secure, and test Model Context Protocol traffic with one local proxy. **aircurtain** sits between an MCP host and its servers so you can see what happened, control what goes through, and test whether a change is ready to ship.

| Capability | What you can do |
| --- | --- |
| **RPC Optics** | Follow live requests and responses, inspect each frame, compare payloads, edit and replay calls, record mocks, and export traces. |
| **Security Gateway** | Pin server catalogs, control tool access, lock parameters, apply CEL rules, and approve sensitive calls locally. |
| **Chaos Harness** | Lint tool schemas, test server behavior under reproducible faults, measure model routing reliability, and enforce CI thresholds. |

## Project status

> **Pre-alpha: no release is published yet.** Built from source, the `aircurtain` command already wraps, inspects, replays, exports and installs into the five hosts (dev mode only). Package installs, `lock`, `policy`, `lint`, `bench`, `init`, `audit` and approvals are planned: those commands exit with code 2 and name the backlog task that will build them.

What exists today:

| Crate | State | What works today |
| --- | --- | --- |
| `ac-proto` | Done | The MCP wire model for both protocol eras: frames, strict JSON, NDJSON and SSE codecs, HTTP header encoding, error builders, and fuzz targets. |
| `ac-engine` | Done | The filtering pipeline (immutable floor, then policy, then callouts), the basic floor guards, and the server catalog with cold-start refresh. |
| `ac-store` | Done | The local SQLite trace store (WAL): a single batching writer, a reader pool, full-text search, secret redaction, retention, and a cross-process tail. |
| `ac-proxy` | Done | Sessions in both protocol eras over stdio and Streamable HTTP, in both directions: the Windows process tree (Job Object, no console windows, no orphans), request-ID multiplexing, cancellation mapped between eras, crash handling, live and sandbox replay, and a per-process control endpoint. The HTTP server side mints its own session ids and rejects foreign `Host` and `Origin` headers. The outbound HTTP client never follows redirects. |
| `ac-api` | Done | The UI hub server: port fallback, `hub.json` discovery, DNS-rebinding, CSRF and clickjacking defenses, and token authentication. It also serves REST endpoints for sessions, frame search and frame detail, and a WebSocket live feed that merges frames from every process and resumes after a gap. Replay is forwarded to the owning session. TypeScript types are generated with `cargo xtask gen-ts`. |
| `ac-testkit` | Done | `ac-fixture`, an independent MCP test server for both eras, golden traces recorded from the reference `server-everything` and `server-filesystem`, and an interop client built on the official TypeScript SDK. |
| `ac-cli` | Done (dev mode) | The `aircurtain` binary and the `ac` launcher: `wrap` (stdio, or `--url` to bridge a remote server), `proxy` (Streamable HTTP sidecar with a client token), `inspect`, `install`/`uninstall` for Claude Desktop, Claude Code, Cursor, VS Code and Codex (byte-identical restore), `replay`, `export --format jsonl`, `doctor` and `licenses`. A policy file found or named refuses to start until the policy engine lands, rather than running unprotected. |
| `ui/` | Done | RPC Optics: Svelte 5 with bits-ui and Tailwind, embedded in the binary (under 200 KB gzipped). Sessions sidebar, a virtualized live timeline with filters, frame detail with an invisible-character reveal and a diff, and Edit & Replay (live or sandbox). |

The lockfile and policy engine, the sanitizer, approval holds and the benchmark harness haven't started. The passthrough overhead is 170 µs at p99 on the reference machine ([docs/perf.md](docs/perf.md)). [backlog.md](backlog.md) tracks every task with its acceptance tests.

| Release | Planned content |
| --- | --- |
| v0.1-preview | Transparent proxy, the RPC Optics inspector, and `install` for five hosts, shipped as an unsigned Windows preview |
| v0.2-gateway | Lockfile, policy engine, sanitizer, approval holds, and `proxy` mode |
| v0.3-harness | Linter, `bench chaos`, `bench llm`, and a GitHub Action |
| v1.0 | Hardening, signed packages, and documentation |

## Get started (planned)

Windows 10 and 11 are the primary platforms, with Linux and macOS support. A release will be a single `aircurtain` executable with the browser UI embedded. It will be available as a signed Windows release through winget or Scoop, as platform binaries on GitHub Releases, and through the package commands below.

```powershell
npx aircurtain --help
cargo install aircurtain
```

Use a persistent installation when configuring a host, since host configs store an absolute executable path. Distribution packages also provide the interactive alias `ac`.

Start with a server you already run locally. Everything after `--` is the original upstream command and its arguments. This example gives the Filesystem server access to the current directory.

```powershell
aircurtain wrap --name filesystem -- npx -y @modelcontextprotocol/server-filesystem .
```

A host uses the same command as its stdio server entry. Once the host sends traffic, open RPC Optics to inspect the session.

```powershell
aircurtain inspect
```

The UI binds to loopback and starts with port `6274`. Run `aircurtain doctor` to diagnose upstream command resolution, host paths, database placement, and port selection.

### Connect an MCP host

aircurtain supports **Claude Desktop, Claude Code, Cursor, VS Code, and OpenAI Codex**. Preview the config change with `--dry-run`, then apply it.

```powershell
aircurtain install --host vscode --scope project --only filesystem --dry-run
aircurtain install --host vscode --scope project --only filesystem
```

The installer changes only each entry's `command` and `args`, so host comments, interpolation, and unrelated settings stay as they were. It writes a backup and uses an absolute path to aircurtain. To restore the original server commands byte for byte, use `aircurtain uninstall --host vscode --scope project`. Remote entries are listed with the reason they were skipped; bridging static-header remote entries with `--remote` is planned.

## Inspect and replay traffic

RPC Optics shows both directions of a session in one timeline. Select a frame to examine its JSON, its timing, and any policy findings. Compare what the upstream catalog offered with what the host was allowed to see.

Use **Edit & Replay** to test a modified request against the active server, or select sandbox replay to start a fresh server instance. Replay responses appear in the inspector. A replay can still invoke the selected server's side effects.

```powershell
aircurtain replay FRAME_ID --sandbox
aircurtain export --session SESSION_ID --format jsonl
```

## Pin and enforce policy

Keep the gateway configuration in two reviewable files.

| File | Purpose |
| --- | --- |
| `mcp.lock.json` | Pins the upstream catalog, including tool definitions, prompts, resources, templates, and instructions. Review and re-pin intentional changes. |
| `mcp-policy.yaml` | Declares allowed tools, parameter locks, CEL conditions, server requests, and approval rules. |

Without an active policy, **dev mode** exposes the upstream catalog for inspection. With an active policy, tools omitted from its allowlist are hidden and denied. The immutable guards still apply in either mode. In CI, locked mode requires a lockfile and a policy.

For example, this policy allows one Filesystem tool and limits its path to the workspace.

```yaml
version: 1
mode: enforce
defaults:
  deny_style: tool_error
servers:
  filesystem:
    tools:
      read_text_file:
        allow: true
        params:
          path:
            allowed_paths: ["${workspace}/**"]
```

```powershell
aircurtain policy check
aircurtain lock --server filesystem
aircurtain lock diff
aircurtain lock --check
```

Pinning, hiding tools, and locking parameters in the inspector write back to the same files that the CLI and CI use.

### Choose a transport

| Workflow | Invocation |
| --- | --- |
| Local program over stdio | `aircurtain wrap --name NAME -- COMMAND ARGUMENTS` |
| Stdio host with a remote Streamable HTTP server | `aircurtain wrap --url https://mcp.example.com/mcp` |
| Streamable HTTP gateway | `aircurtain proxy --listen 127.0.0.1:7400 --upstream-url https://mcp.example.com/mcp` |

The proxy supports legacy MCP sessions that begin with `initialize` and modern MCP requests that use `server/discover`. The inspection and policy pipeline works in both directions, including when a server asks the host for input.

## Test a server or model in CI

Run `aircurtain init` to scaffold a policy, benchmark suite, and GitHub workflow. Configure `bench.yaml` with an upstream server, representative calls, expected results, and the thresholds that should fail the build.

```powershell
aircurtain lint --format sarif
aircurtain bench chaos -f bench.yaml --seed 42 --format junit --out results.xml
aircurtain bench llm -f bench.yaml --dry-run
```

`bench chaos` exercises a server directly with seeded faults and reports correctness, recovery, and latency. It runs without an LLM API key. The optional `bench llm` checks whether a configured model repeatedly selects the expected tool with valid arguments from the catalog that the host sees.

**pass@k** measures the chance of succeeding at least once in *k* attempts. **pass^k** measures the chance of succeeding every time. Use the latter when a tool or model must behave consistently across retries. Reports include per-case evidence and latency percentiles, with machine-readable formats for CI.

## Architecture and data

```mermaid
flowchart LR
    Host[MCP host] -->|stdio or HTTP| Proxy[aircurtain]
    Proxy -->|stdio or HTTP| Server[Upstream MCP server]
    Proxy --> Pipeline[Frame guards, policy, and callouts]
    Pipeline --> Store[(Local SQLite)]
    Store --> UI[RPC Optics]
```

Each wrapper records traces into local SQLite. The UI reads those traces on loopback, and the runtime uses a bounded telemetry queue so capture and disk activity stay off the request path. Terminal diagnostics go to stderr so stdout can carry MCP frames in stdio mode.

See the [architecture overview](docs/architecture.md) and [implementation plan](plan.md) for the transport, policy, and storage designs.

## Build and contribute

Use the Rust toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml). These commands work on this checkout today.

```powershell
cargo build --workspace
cargo nextest run --workspace
cargo xtask backlog check
cargo xtask ci
cargo xtask build-ui          # needs Node and pnpm; embeds ui/dist in the next build
cargo xtask perf overhead     # added latency of wrap, release build
```

The build needs no Node toolchain: without a built `ui/dist`, the hub embeds a placeholder page.

`cargo xtask ci` uses `cargo-nextest` and `cargo-deny`. The `windows` and `linux` jobs must be required checks under branch protection. macOS CI is non-blocking.

See [CONTRIBUTING.md](CONTRIBUTING.md) for the DCO and review workflow, [backlog.md](backlog.md) for the implementation work, and [docs/adr](docs/adr/) for experimental results and decisions. For private vulnerability reports, see [SECURITY.md](SECURITY.md).

## License

aircurtain is released under the [BSD-3-Clause license](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.txt) for dependency licenses.
