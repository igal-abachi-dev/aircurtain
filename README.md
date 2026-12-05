# aircurtain: Postman + WAF for MCP

Inspect, secure, and test Model Context Protocol traffic with one local proxy. 

**aircurtain** sits between an MCP host and its servers so you can see what happened, control what goes through, and test whether a change is ready to ship.

**See what your AI agent does with MCP servers, and stop them from changing under you.**

You install third-party MCP servers into AI tools that can read your code, your credentials and your mail. Then you can't see what those servers are asked to do, and nothing stops a server from changing its tools after you approved it. aircurtain is a local proxy between your AI tools (Claude Code, Claude Desktop, Cursor, VS Code, Codex) and the MCP servers they start. It shows every call your agent makes, pins each server's tools so a changed tool is blocked, and lets a server do only what you allow. One command wraps a tool's servers, and one command puts the config back byte for byte. Nothing runs in the cloud.

to install On Windows x64, run the PowerShell installer. (It works without admin rights)

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/igal-abachi-dev/aircurtain/releases/latest/download/aircurtain-installer.ps1 | iex"
```
see [Get started](#get-started) on how to use it

download this mcp example to test it:

[https://github.com/igal-abachi-dev/aircurtain/releases/download/v0.0.1/aircurtain-realworld-mcp-demo-windows-x64.zip](https://github.com/igal-abachi-dev/aircurtain/releases/download/v0.0.1/aircurtain-realworld-mcp-demo-windows-x64.zip)

## What it's for

Adding MCP support to an agent leaves one problem open: **visibility, immutability and least privilege** for the servers the agent actually talks to. You need to see what it asks them, to know their tools didn't change since you approved them, and to let each one do only what the job needs. aircurtain is that missing layer, on the machine where the agent runs.

### 1. Your AI tools' MCP servers, on your machine (start here)

This is the main use case: a firewall and debugger for the servers you use. One person sets it up in a few minutes, with no infrastructure, and if aircurtain stops, `uninstall` puts your config back exactly as it was. The loop has three steps:

- **See it.** `install` routes a tool's servers through aircurtain, and `inspect` shows every request and response live. You can search old sessions and compare two calls.
- **Pin it.** `lock` records each server's tools, prompts and resources in `mcp.lock.json`. If a server later changes one, for example by swapping a tool description for a prompt injection (a *rug pull*), the changed tool is hidden from the model, calls to it are refused, and the inspector raises an alert.
- **Restrict it.** `mcp-policy.yaml` allows only the tools you need, locks parameters (always this tenant, only paths under the workspace), adds conditions, and asks you before risky calls. The sanitizer flags prompt-injection text in tool output and redacts secrets and personal data.

```powershell
cd C:\path\to\your\project                    # policy and lockfile live here (install to project .mcp.json)
aircurtain install --host claude-code           # can be: claude-desktop, claude-code, cursor, vscode or codex
aircurtain inspect                              # restart the tool, use it, watch the calls
aircurtain lock                                 # pin what the servers showed
aircurtain policy scaffold --server filesystem  # an allowlist from what the server offers; trim it
aircurtain uninstall --host claude-code         # back to the original config, byte for byte
```
What `install` changes in a Claude Code `.mcp.json` (recorded with `--dry-run`):

```diff
   "mcpServers": {
     "github": {
-      "command": "npx",
-      "args": ["-y", "@modelcontextprotocol/server-github"],
+      "command": "C:\\Users\\you\\.cargo\\bin\\aircurtain.exe",
+      "args": ["wrap", "--name", "github", "--workspace", "C:\\work\\api", "--", "npx", "-y", "@modelcontextprotocol/server-github"],
       "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}" }
     }
```


The [quickstart](docs/quickstart.md) walks through it with Claude Desktop, including seeing a changed tool blocked. The same path (install, first call, pin, a changed tool blocked, clean uninstall) runs as an end-to-end test on every build (`crates/ac-cli/tests/e2e_milestone.rs`). To check the core in ten seconds without an AI tool, see [Try the workflow](#try-the-workflow-in-ten-seconds).

**Where it pays off most:**

- **Third-party and internal servers you didn't write.** Engineers and agents pull in many servers: Linear, Sentry, community servers, experimental internal tools. Any of them can change a tool description after approval to slip instructions to the model (tool poisoning). The lockfile records each tool, prompt and resource as it was when you approved it, and refuses a changed one.
- **Agents with powerful tools.** Coding agents often get broad filesystem, shell, browser or internal-tool access. Allow only the tools a task needs, and lock the parameters that bound the damage: always this tenant, only paths under the workspace, only this cluster namespace. Then a tricked model can't reach wider. Require a person's approval for deletes, sending messages, payments and production changes.
- **An agent doing something unexpected.** The inspector shows exactly what the agent asked each server and what came back, live and for past sessions. It is an audit trail that doesn't depend on the host's own logging.
- **Evaluating a new server before a wider rollout.** Run it under aircurtain with a tight policy, see what it really does, then commit `mcp-policy.yaml` and `mcp.lock.json` to the repository, so the whole team gets the same limits and CI checks them.
- **Untrusted or fast-changing servers.** The lockfile alone blocks a tool that *changed*. A server can also *add* tools, and those are refused only when the policy is an allowlist (a tool it doesn't list is denied) or under `--locked` (anything not pinned is blocked). Use one of the two, and a server that grows can't quietly give the agent new powers.

### 2. Building an MCP server

The Postman side, for when you write a server rather than use one. You can replay a recorded call with edited arguments, live or against a fresh copy of the server. You can record answers as mocks, lint the tool schemas and descriptions, and test how the server behaves under seeded faults: errors, latency, timeouts, and truncated or malformed answers. See [Inspect and replay traffic](#inspect-and-replay-traffic) and [Test a server or model in CI](#test-a-server-or-model-in-ci).

### 3. A gate in CI

The policy and lockfile you use locally are plain files in the repository, so CI can check them as well:

- `lock --check` fails the build when a server changed.
- `lint` reports schema and security problems (SARIF).
- `bench chaos` tests recovery under faults.
- `bench llm` measures pass^k: does the model pick the right tool *every* time?

`aircurtain init` scaffolds the workflow. See [the CI guide](docs/ci.md).

### 4. In front of a shared MCP gateway (pilot)

`aircurtain proxy` runs as a Streamable HTTP sidecar with the same policy and lockfile. `--forward-auth` passes each user's own token through to the server. [A real-world deployment](#a-real-world-deployment-mcp-gateway-and-execution-engine) shows it in front of a TypeScript MCP gateway and a Go service, and the end-to-end test of that stack passes. In front of a production gateway, it adds a trace of every flow, control over which tools a deployment exposes, and a block on a gateway update that changes a tool. Treat it as a pilot with one or two teams for now, not as your production perimeter:

- **One instance per flow:** it tracks multi-round confirmations in memory, so both rounds must reach the same aircurtain, and a restart forgets pending ones.
- **Local trace only:** traces go to a local, unencrypted SQLite file. Set retention to suit your data. There's no central log shipping yet.
- **Latency under load isn't published:** the [published latency](docs/perf.md) comes from sequential stdio calls. Measure direct and proxied calls at your real concurrency (p95/p99) before you rely on it.
- **No independent security review yet.**
- **It doesn't replace the application's own security:** authentication, per-user authorization, idempotent writes and the audit identity stay the application's job.

### Under the hood

All four use cases run on one engine and two files, `mcp-policy.yaml` and `mcp.lock.json`. A policy you try out while debugging is the one CI checks, and the one a sidecar enforces.

| Capability | What you can do |
| --- | --- |
| **RPC Optics** | Follow live requests and responses, inspect each frame, compare payloads, edit and replay calls, record mocks, and export traces. |
| **Security Gateway** | Pin server catalogs, control tool access, lock parameters, apply CEL rules, and approve sensitive calls locally. |
| **Chaos Harness** | Lint tool schemas, test server behavior under reproducible faults, measure model routing reliability, and enforce CI thresholds. |

<!-- 30-second demo GIF: install into Claude Desktop, watch the traffic, catch a rug-pull.
     Record with scripts/demo/rugpull.ps1 and save as docs/media/demo.gif, then replace this
     comment with: ![aircurtain in 30 seconds](docs/media/demo.gif) -->
> **Demo:** a 30-second recording (install, inspect, rug-pull caught) will go here. Until then, [docs/demo.md](docs/demo.md) walks through the same demo.

**Docs:** [Quickstart](docs/quickstart.md) · [Policy reference](docs/policy-reference.md) · [Lockfile spec](docs/lockfile-spec.md) · [CI guide](docs/ci.md) · [Security](docs/security.md) · [Performance](docs/perf.md) · [Fuzzing](docs/fuzzing.md) · [Releasing](docs/releasing.md) · [Packaging](packaging/README.md) · [CLI reference](docs/cli.md) · [Hub API](docs/api.md) · [Architecture](docs/architecture.md)


## Commands at a glance

| Command | Purpose |
| --- | --- |
| `wrap` | stdio proxy around an MCP server, or a stdio-to-HTTP bridge to a remote one. |
| `proxy` | Streamable HTTP firewall in front of a server (a sidecar). |
| `inspect` | The UI over the trace database and every live session. |
| `install` / `uninstall` | Wrap the servers in a host's MCP config; restore them exactly. |
| `lock` | Generate, verify, diff and re-pin `mcp.lock.json`. |
| `policy` | Validate, explain and scaffold policies. |
| `lint` | Schema, bloat and security lint of a catalog. |
| `bench` | Chaos and model benchmarks with pass^k gates. |
| `audit` | Lint, a chaos smoke and a rug-pull check over many servers, as one report. |
| `replay` | Replay a recorded request. |
| `approve` / `deny` | Decide a held call. |
| `export` | Export a session's trace (JSONL or HAR). |
| `init` | Scaffold the policy, bench suite and CI workflow. |
| `doctor` | Check the environment and host configs. |
| `auth` | Sign in to remote MCP servers that use OAuth. |
| `licenses` | Print the license and third-party notices. |

wrap relays MCP messages in both directions. It records requests and responses for aircurtain inspect, applies built-in protocol checks, and enforces any policy or catalog pins you’ve configured. In your example, --name github identifies the server in traces and policy, --workspace C:\work\api tells aircurtain where to look for those files, and -- marks the start of the original server command.

proxy exposes the same MCP checks over a Streamable HTTP /mcp endpoint. Clients connect to that URL, and aircurtain forwards messages to an upstream HTTP server or a local server it starts.

## Project status

> **Windows x64 release available.** [Get started](#get-started) with the PowerShell installer or portable ZIP.

What exists today:

| Crate | State | What works today |
| --- | --- | --- |
| `ac-proto` | Done | The MCP wire model for both protocol eras: frames, strict JSON, NDJSON and SSE codecs, HTTP header encoding, error builders, and fuzz targets. |
| `ac-engine` | Done | The filtering pipeline (immutable floor, then policy, then callouts) with a per-frame evaluation budget, and the server catalog with cold-start refresh. Floor guards: frame and in-flight caps, response correlation, the lockfile verifier (RFC 8785 hashes per item; drifted items are hidden and blocked), Unicode smuggling and confusable tool names, calls to unlisted or blocked tools, egress, SSRF and path checks on tool arguments. The policy engine: tool allowlists, parameter locks, CEL conditions with extension functions, server-request rules, roots filtering and hot reload. Callouts: the output sanitizer, approval holds, mocks and chaos faults. |
| `ac-store` | Done | The local SQLite trace store (WAL): a single batching writer, a reader pool, full-text search, secret redaction, retention, and a cross-process tail. |
| `ac-proxy` | Done | Sessions in both protocol eras over stdio and Streamable HTTP, in both directions: the Windows process tree (Job Object, no console windows, no orphans), request-ID multiplexing, cancellation mapped between eras, crash handling, live and sandbox replay, and a per-process control endpoint. The HTTP server side mints its own session ids and rejects foreign `Host` and `Origin` headers. The outbound HTTP client never follows redirects. |
| `ac-api` | Done | The UI hub server: port fallback, `hub.json` discovery, DNS-rebinding, CSRF and clickjacking defenses, and token authentication. It also serves REST endpoints for sessions, frame search and frame detail, and a WebSocket live feed that merges frames from every process and resumes after a gap. Replay is forwarded to the owning session. TypeScript types are generated with `cargo xtask gen-ts`. |
| `ac-testkit` | Done | `ac-fixture`, an independent MCP test server for both eras, golden traces recorded from the official reference `server-everything` and `server-filesystem` in both protocol eras, and interop tests with the official TypeScript SDK clients (v1 for 2025-11-25, v2 for 2026-07-28) through `proxy`, against the fixture and against the real `server-everything`, and a [real-world stack](#a-real-world-deployment-mcp-gateway-and-execution-engine) (a TypeScript MCP v2 gateway in front of a Go/chi service) through `proxy --forward-auth`. |
| `ac-cli` | Done | The `aircurtain` binary and the `ac` launcher: `wrap` (stdio, or `--url` to bridge a remote server, with static headers or OAuth), `proxy` (Streamable HTTP sidecar, with per-user `--forward-auth`), `auth` (OAuth sign-in), `inspect`, `install`/`uninstall` for Claude Desktop, Claude Code, Cursor, VS Code and Codex (byte-identical restore), `lock`, `policy check/explain/scaffold`, `lint`, `bench chaos/llm/compare`, `audit`, `init`, `approve`/`deny`, `replay`, `export`, `doctor` and `licenses`. |
| `ac-bench` | Done | The linter (schema, bloat, security; SARIF), the seeded chaos runner, model trials with pass@k and pass^k, gates, baselines and reports (Markdown, HTML, JSON, JUnit). |
| `ui/` | Done | RPC Optics: Svelte 5 with bits-ui and Tailwind, embedded in the binary (about 213 KB gzipped). Sessions sidebar, a virtualized live timeline with filters, frame detail with an invisible-character reveal and a diff, Edit & Replay (live or sandbox), and lock alerts. |

[docs/demo.md](docs/demo.md) walks through the rug-pull demo (`scripts/demo/rugpull.ps1`). `cargo xtask perf gate` checks every performance budget ([docs/perf.md](docs/perf.md)). [backlog.md](backlog.md) tracks every task with its acceptance tests.

The content of all four releases is built and tested, except package signing for v1.0 (it waits on the code-signing decision, backlog E00-EN03-T03).

| Release | Content |
| --- | --- |
| v0.1-preview | Transparent proxy, the RPC Optics inspector, and `install` for five hosts, shipped as an unsigned Windows preview |
| v0.2-gateway | Lockfile, policy engine, sanitizer, approval holds, and `proxy` mode |
| v0.3-harness | Linter, `bench chaos`, `bench llm`, and a GitHub Action |
| v1.0 | Hardening, signed packages, and documentation |

## Get started

Windows 10 and 11 are the primary platforms, with Linux and macOS support. A release is a single `aircurtain` executable (plus `ac`, a short name for it in cmd.exe and other shells; in PowerShell `ac` is the built-in alias of `Add-Content`, so type `aircurtain` or `ac.exe` there) with the browser UI embedded and the C runtime linked in, so nothing else needs installing.

On Windows x64, run the PowerShell installer. It works without admin rights.

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/igal-abachi-dev/aircurtain/releases/latest/download/aircurtain-installer.ps1 | iex"
```

The installer defaults to `%USERPROFILE%\.cargo\bin` and adds it to your user `PATH`. Open a fresh terminal, then run `aircurtain install --host claude-desktop` from your project directory. Use the [host name](#connect-an-mcp-host) that matches your setup.

For portable use, download the Windows x64 ZIP, extract it, and run `aircurtain.exe` directly. [GitHub Releases](https://github.com/igal-abachi-dev/aircurtain/releases)

To build from source, run this command.

```powershell
cargo install --path crates/ac-cli --locked
```

Use a persistent installation when configuring a host, since host configs store an absolute executable path. The [quickstart](docs/quickstart.md) goes from install to seeing traffic in two minutes.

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

aircurtain supports **Claude Desktop, Claude Code, Cursor, VS Code, and OpenAI Codex**. Run `install` from your project folder: each wrapped entry records it as `--workspace`, and that's where aircurtain looks for `mcp-policy.yaml` and `mcp.lock.json`, whatever folder the host starts the server in. Preview the config change with `--dry-run`, then apply it.

```powershell
aircurtain install --host vscode --scope project --only filesystem --dry-run
aircurtain install --host vscode --scope project --only filesystem
```

The installer changes only each entry's `command` and `args`, so host comments, interpolation, and unrelated settings stay as they were. It writes a backup and uses an absolute path to aircurtain. To restore the original server commands byte for byte, use `aircurtain uninstall --host vscode --scope project`. Remote (URL) entries are listed with the reason they were skipped. `--remote` bridges them through aircurtain too: an entry with static headers keeps them (they move to the entry's `env`, never onto the command line), and an entry without headers signs in with OAuth (see [Remote servers that sign in](#remote-servers-that-sign-in)). WebSocket and the old HTTP+SSE transport, `headersHelper` entries and Codex's TOML remote entries stay as they are. `uninstall` puts a bridged entry back byte for byte.

### Check it with your own AI tool

The automated tests drive aircurtain with scripted hosts and the official SDKs. What only a real host shows (that it starts the wrapped server, that traffic reaches the inspector, that nothing is left running when you quit it) needs one run per tool. Give the host one stdio server, for example the Filesystem server, then from the repository root:

```powershell
.\Test-Host.cmd -HostName claude-desktop     # or claude-code, cursor, vscode, codex
```

It walks through [the host checklist](docs/testing/manual-hosts.md): a dry run, the install, restarting the host, using the server, the inspector, quitting, and the uninstall. It checks the config bytes, the backup, the leftover processes and the byte-for-byte restore itself, and asks yes or no only for what you see on screen. If the restored config differs in any way, it puts your original back. The PASS/FAIL report goes to your Desktop, with the row for the checklist's results table.

### Try the workflow in ten seconds

The core loop is: see what your agent sent, turn what you learned into a policy, and run that policy on the same proxy. An outside review checked it on Windows with a release binary and the repository's test server: the MCP handshake completed, only the allowed `echo` tool was exposed, `echo` returned the expected text, and a call to the unlisted `add` tool was refused.

You can repeat that check from the repository root:

```powershell
cargo build -p aircurtain -p aircurtain-testkit --bin aircurtain --bin ac-fixture
.\Try-Policy.cmd
```

It starts `aircurtain wrap` around the test server (`ac-fixture`) with a policy that allows only `echo`, speaks MCP to it over stdio as a host does, and checks each answer:

```text
PASS  handshake: server ac-fixture 0.0.1
PASS  only the allowed tool is listed: tools: echo
PASS  the allowed tool works: echo answered 'hello through aircurtain'
PASS  an unlisted tool is refused: error -32010: add is hidden by mcp-policy.yaml

4 of 4 checks passed.
```

The session is recorded like any other, so `aircurtain inspect` shows it. With your own server, the same loop is: wrap it (`install`, or `wrap -- COMMAND`), watch its traffic in `aircurtain inspect`, write an allowlist with `aircurtain policy scaffold --server NAME`, tighten it, check a decision with `aircurtain policy explain`, and restart the host. The [quickstart](docs/quickstart.md) walks through it with Claude Desktop, including pinning the server and seeing a changed tool blocked.

## Inspect and replay traffic

RPC Optics shows both directions of a session in one timeline. Select a frame to examine its JSON, its timing, and any policy findings. Compare what the upstream catalog offered with what the host was allowed to see.

Use **Edit & Replay** to test a modified request against the active server, or select sandbox replay to start a fresh server instance. Replay responses appear in the inspector. A replay can still invoke the selected server's side effects.

```powershell
aircurtain replay FRAME_ID --sandbox
aircurtain export --session SESSION_ID --format jsonl   # or har, for HTTP sessions
```

**Mocks** answer chosen tool calls without reaching the server. Create them from a frame in the inspector, or load a file at startup with `--mocks` on `wrap` or `proxy`. A rule matches a tool, optionally a server, and the arguments (`exact`, `subset`, or any when `args` is absent):

```yaml
mocks:
  - server: filesystem
    tool: read_text_file
    args: { subset: { path: "notes.txt" } }
    result: { content: [{ type: text, text: "mocked notes" }] }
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

**Approvals.** A tool rule with `hold: { timeout: 120s, on_timeout: deny }` pauses the call until someone approves it in the inspector or from a terminal. `--args` approves an edited call, which goes through every check again:

```powershell
aircurtain approve HOLD_ID
aircurtain approve HOLD_ID --args '{\"path\":\"notes.txt\"}'
aircurtain deny HOLD_ID
```

**Guards on tool arguments** apply in every mode. URLs that point at private, loopback or link-local addresses are refused, and paths are normalized before they're checked. `--allow-private-net CIDR` opens a range, and `--ssrf-resolve` also resolves host names to catch ones that point inside. `--max-frame-bytes` and `--max-inflight` tune the frame size and in-flight request caps (16 MiB and 256 by default). `--unsafe-ignore-lock` skips the lockfile check, and the session records that it was skipped.

The [policy reference](docs/policy-reference.md) lists every field: tool and server rules, parameter locks, CEL conditions, the output sanitizer (prompt injection, exfiltration links, PII), server-request rules and roots filtering.

### Choose a transport

| Workflow | Invocation |
| --- | --- |
| Local program over stdio | `aircurtain wrap --name NAME -- COMMAND ARGUMENTS` |
| Stdio host with a remote Streamable HTTP server | `aircurtain wrap --url https://mcp.example.com/mcp` |
| Streamable HTTP gateway | `aircurtain proxy --listen 127.0.0.1:7400 --upstream-url https://mcp.example.com/mcp` |

The proxy supports legacy MCP sessions that begin with `initialize` and modern MCP requests that use `server/discover`. The inspection and policy pipeline works in both directions, including when a server asks the host for input.

`proxy` takes `--upstream-url URL`, or `--upstream -- COMMAND` to start a stdio server for each session. Clients authenticate with `--client-token` or `--client-token-file` (sent as a bearer token). On loopback the token is optional. A non-loopback `--listen` needs a token (without one `proxy` refuses to start), and `--allowed-host` must name the Host values clients use: any other `Host` or `Origin` header gets 403.

### Remote servers that sign in

Most remote MCP servers (GitHub, Linear, Notion, Atlassian and others) don't take a fixed key: they follow the MCP authorization spec, which is OAuth 2.1. The client finds the server's authorization server from a `401` answer, registers itself (dynamic client registration) unless you give it a client id, signs the user in through the browser (authorization code with PKCE), and refreshes the token on its own after that. aircurtain does all of this:

```powershell
aircurtain auth login https://mcp.linear.app/mcp        # once: the browser opens, you approve
aircurtain wrap --name linear --url https://mcp.linear.app/mcp --oauth
aircurtain auth status                                   # signed-in servers, never the tokens
aircurtain auth logout https://mcp.linear.app/mcp
```

Without `auth login`, `wrap --oauth` opens the browser itself the first time the server asks; signing in beforehand is better for hosts that give a server only a minute to start. A refused token is refreshed and the request sent again; a `403` that asks for more scope (step-up) signs in again with the larger scope. For servers without dynamic registration (GitHub, for one), register an OAuth app with the redirect `http://127.0.0.1:PORT/callback` and pass `--oauth-client-id` (plus `--oauth-client-secret-env VAR` if it has a secret, and `--oauth-callback-port PORT`). A machine client uses `--oauth-client-credentials` with its id and secret, and no browser. `proxy --upstream-url URL --oauth` signs the gateway itself in, once, for every client.

**A shared gateway where each user has their own token:** `proxy --forward-auth` passes each client's own `Authorization` header to the `--upstream-url` server, and gives each credential its own upstream session. The proxy's own client token then moves to the `X-Aircurtain-Token` header. When the server refuses a client, the client gets the server's `401` or `403` with its challenge, and the proxy republishes the server's OAuth metadata for its own URL (`--public-url` names that URL behind TLS or a reverse proxy), so an MCP client can sign in through the proxy. One limit: a server that checks a token's audience (RFC 8707) refuses tokens issued for the proxy's URL. If yours does, give each user `wrap --url URL --oauth` instead.

## A real-world deployment: MCP gateway and execution engine

A common way to put business tools behind MCP is two tiers. A **TypeScript MCP v2 gateway**, built on the official SDK (`@modelcontextprotocol/server`), speaks MCP to clients. A plain **HTTP/JSON service** behind it does the work. aircurtain goes in front of the gateway:

```text
MCP v2 client ──► aircurtain proxy ──► TypeScript MCP v2 gateway ──► execution engine API
 (2026-07-28)     --forward-auth        @modelcontextprotocol/server   Go (chi) · C# (Kestrel) · Rust (axum)
 Streamable HTTP  policy · lockfile      bearer auth · Zod schemas      internal HTTP/JSON, keep-alive
                  trace · retry checks   signed elicitation state        stateless, idempotent writes
```

**The gateway owns MCP**: version negotiation, tool schemas (Zod), user authentication, and the multi-round-trip flows. When a tool needs a confirmation, it returns `input_required` with an elicitation form and an HMAC-signed `requestState` (`createRequestStateCodec`), and it verifies the signature on the client's retry. The engine never holds MCP or elicitation state: it gets one internal call per confirmed action, so it stays stateless and easy to scale.

**The execution engine** can be any fast HTTP stack. All three common choices handle far more requests than a team of agents makes, so the choice comes down to tail latency, memory, and the team:

| Engine | Pick it when | Trade-offs |
| --- | --- | --- |
| **Go + chi** | The service is I/O-bound (databases, internal APIs, cloud services) and you want the shortest path to production. | Small static binary, cheap concurrency with goroutines and `errgroup`, fast builds. JSON contracts map cleanly to Zod (`*string` with `omitempty` for `.optional()`). GC pauses are small but present. |
| **C# + Kestrel** (ReadyToRun) | Your organization already runs on .NET, or the service reuses existing .NET domain code. | Mature tooling and libraries; ReadyToRun shortens startup. A heavier memory footprint than Go or Rust. |
| **Rust + axum** | You need the lowest tail latency and memory, or the service does CPU-heavy work per call. | No GC; the most predictable p99. Longer compile times and a steeper learning curve. |

**This example uses Go with chi.** The service is I/O-bound, and the gateway calls it once per action. Go gives the simplest code for that, with a tiny binary and no runtime to install.

**What aircurtain adds** in front of such a gateway:

- **One trace of the whole flow:** the lookup, a failed call, and both rounds of a confirmation. That's the `input_required` answer with its `requestState`, then the retry with the operator's answer.
- **The policy decides which tools a deployment exposes.** A back-office tool the gateway has stays hidden from clients.
- **Retry checks:** every retry must answer what was actually asked, in the same user's session, with the exact `requestState`. A retry with another user's state or a tampered one is refused before it reaches the gateway.
- **A lockfile pins the gateway's tool definitions.** An update that changes a tool takes that tool out of the client's list, and calls to it are refused until you review the change and re-pin it.
- **`--forward-auth` passes each user's own token through,** so the gateway still authenticates the user.

**What stays the application's job:**

- **Authorization per user and per customer,** in the gateway or the engine.
- **The audit identity comes from the authenticated principal,** not from a name typed into a confirmation form.
- **Idempotent writes:** the gateway mints an idempotency key with the signed state. A repeated confirmation (a lost response, a double click) then returns the first result and changes nothing twice.
- **Signed state with replicas:** share the signing key across gateway replicas. Keep both rounds of one confirmation on the same aircurtain instance, which tracks issued asks in memory.
- **Measuring the full path:** aircurtain's published latency figures come from sequential stdio calls. For a deployment like this, compare direct and proxied calls at your real concurrency (p95/p99), with trace writes on.
- **Retention:** the trace database is local and unencrypted. Set retention to suit customer data.

**The test:** the stack lives in [`crates/ac-testkit/realworld`](crates/ac-testkit/realworld/README.md) (a Go/chi orders service, the gateway, and a client on the official v2 SDK), with a step-by-step manual run. `cargo nextest run -p aircurtain --test e2e_realworld` starts all three processes behind `aircurtain proxy --forward-auth` and checks:

1. **Handshake and policy.** The 2026-07-28 handshake completes. Only the two allowed tools are listed, and the hidden `cancel_orders` is refused without reaching Go.
2. **Lookups.** A lookup returns Go's record as structured content, and Go's domain errors arrive as `isError` results.
3. **The confirmation.** The operator confirms through the elicitation, and Go records the change once, under the authenticated principal.
4. **Other users.** A read-only user gets the gateway's `FORBIDDEN`, and an unknown token gets the gateway's `401` through the proxy.
5. **The trace.** It holds both rounds of the confirmation.
6. **Retries.** Re-sending the confirmation returns the first result and changes nothing. Another operator's retry and a tampered state are refused by aircurtain, and by the gateway's signed state when sent to it directly.
7. **Pinning.** After `aircurtain lock` pins the gateway, everything still works. After the gateway is updated to a release that changes `expedite_orders`, that tool is hidden and refused, with the changed fields named, and nothing reaches Go.

It needs Go and Node, plus `pnpm install` in that folder. Without them it skips; CI sets `AC_REQUIRE_REALWORLD` so it runs there.

## Test a server or model in CI

Run `aircurtain init` to scaffold a policy, benchmark suite, and GitHub workflow. Configure `bench.yaml` with an upstream server, representative calls, expected results, and the thresholds that should fail the build.

```powershell
aircurtain lint --format sarif
aircurtain bench chaos -f bench.yaml --seed 42 --format junit --out results.xml
aircurtain bench llm -f bench.yaml --dry-run
```

`bench chaos` exercises a server directly with seeded faults and reports correctness, recovery, and latency. It runs without an LLM API key. To test how a *host* copes with a misbehaving server, `wrap --chaos PROFILE` injects the same kinds of faults into a live session (errors, latency, timeouts, dropped notifications, reordering, duplicated, truncated or malformed answers), using a profile from `bench.yaml` and a printed seed you can replay.

`aircurtain audit --catalog servers.yaml` runs lint and a chaos smoke test over many servers into one report. `lint --tokens anthropic` counts description tokens with Anthropic's `count_tokens` endpoint (needs `ANTHROPIC_API_KEY`); the default is an offline estimate. The optional `bench llm` checks whether a configured model repeatedly selects the expected tool with valid arguments from the catalog that the host sees.

**pass@k** measures the chance of succeeding at least once in *k* attempts. **pass^k** measures the chance of succeeding every time. Use the latter when a tool or model must behave consistently across retries. Reports include per-case evidence and latency percentiles, with machine-readable formats for CI.

## How it works

aircurtain is a man-in-the-middle that the host starts in place of the server. The host talks to aircurtain exactly as it would to the server, aircurtain talks to the real server, and every message in both directions passes through a filtering pipeline and into a local trace database.

```mermaid
flowchart LR
    Host[MCP host] -->|stdio or HTTP| Down[Host side]
    Down --> Pipeline
    subgraph aircurtain
        Down
        Pipeline["Pipeline: floor, policy, floor, callouts"]
        Up[Server side]
        Pipeline --> Up
        Pipeline -.->|trace events| Store[(SQLite traces.db)]
    end
    Up -->|stdio child or HTTPS| Server[Upstream MCP server]
    Store --> UI[RPC Optics in the browser]
```

### The pipeline

Each message runs through four stages in order. A deny or a direct answer at any stage stops it there.

| Stage | What runs | Can be turned off? |
| --- | --- | --- |
| **Floor, first pass** | Frame size and strict JSON checks, the in-flight cap, dropping answers nobody asked for, lockfile verification of every listed item, Unicode smuggling and confusable tool names, and the rule that a call may only name a tool the host was actually shown. | No. A few limits can be tuned from the command line, and lockfile checks only with the loud `--unsafe-ignore-lock`. |
| **Policy** (`mcp-policy.yaml`) | Tool allowlists and hiding, parameter locks, CEL conditions, approval holds, rules for what a server may ask the host (sampling, elicitation, roots), and roots filtering. `mode: monitor` records what *would* be denied without blocking. | Yes: it's your file. Without a policy, dev mode lets everything through to the floor. |
| **Floor, second pass** | Runs after the policy may have rewritten a call: SSRF checks on URL arguments, path allowlists, and recomputed HTTP headers. | No. |
| **Callouts** | Mocks, chaos faults, approval holds, the output sanitizer, and the trace tap. | Per feature. |

Because the floor runs both first and last, no policy can weaken it, and every check fails closed: an evaluation error or a time-out denies the call, and a panic in one message is caught and denied without taking down the session. The pipeline has a per-message time budget. A plain pass-through adds about 0.24 ms at p99, and the full policy, sanitizer and lockfile set about 1 ms ([performance](docs/perf.md)).

### Sessions and the protocol

- **Both MCP protocol versions.** aircurtain detects per connection whether the host speaks the `initialize`-based 2025-11-25 protocol or the stateless 2026-07-28 one (`server/discover`, multi-round-trip input requests), and can bridge between them: a stdio host can use a remote HTTP server, with cancellation and headers translated for each version.
- **Request IDs** are remapped, so replays and server questions never collide with the host's own requests.
- **Processes.** The server runs inside a Windows Job Object (a process group elsewhere): it opens no console windows and can't outlive aircurtain. A crash is reported to the host as an error, and `--restart` brings the server back (for servers on the 2026-07-28 protocol, which keeps no session state to lose).

### Many servers, one inspector

A host with five servers starts five `aircurtain wrap` processes. They share one SQLite database, which acts as the bus. The first process to bind port 6274 (or the next free one up to 6284) hosts the UI and records itself in `hub.json`; the others find it there. The UI reads every process's traces, and it sends replay, approve and mock commands to the process that owns the session, over a per-process loopback endpoint that requires a token. Writing traces never blocks traffic: events go through a bounded queue to a single writer thread, and stdout carries only MCP messages.

### Where it runs

| Mode | Command | Host side | Server side | For |
| --- | --- | --- | --- | --- |
| wrap | `aircurtain wrap --name pg -- COMMAND` | stdio | stdio child process | Local development; what `install` sets up |
| bridge | `aircurtain wrap --url https://… --oauth` (or `--header "Authorization: Bearer ${env:TOKEN}"`) | stdio | Streamable HTTP | Remote servers from stdio-only hosts |
| proxy | `aircurtain proxy --listen 127.0.0.1:7400 --upstream-url https://…` | Streamable HTTP | HTTP, or stdio with `--upstream -- COMMAND` | A sidecar gateway for shared or staging servers |
| bench | `aircurtain bench chaos -f bench.yaml` | built-in test client | stdio or HTTP | CI gates, with the same pipeline and policy |

### The browser UI

RPC Optics is a Svelte app embedded in the binary and served only on loopback. The browser gets a random token when it opens the UI, and every API call carries it in a header, never a cookie, so another website can't forge requests. Requests with a foreign `Host` or `Origin` header (DNS rebinding) are refused, and a Content-Security-Policy and `X-Frame-Options: DENY` stop other sites from framing it. A live WebSocket feed merges traffic from every process and resumes after a gap.

The code is split into crates by layer: `ac-proto` (the wire format), `ac-engine` (the pipeline, lockfile and policy), `ac-proxy` (sessions and transports), `ac-store` (traces), `ac-api` (the UI hub), `ac-bench` (lint, chaos and model trials) and `ac-cli` (the commands). The table under [Project status](#project-status) lists what each one does.

### Your data

Traces go to `traces.db` in the local data folder (`%LOCALAPPDATA%\aircurtain` on Windows); `--db` or `AIRCURTAIN_DB` picks another file. Before anything is stored, secrets are redacted: `Authorization`, `Cookie` and API-key headers, and JSON keys such as `apiKey`, `access_token` or `password`. The forwarded traffic itself is never changed by redaction. Traces are kept for 7 days or 1 GiB, whichever comes first. OAuth sign-ins (tokens, and the client registration) are stored one file per server in the `oauth` folder there, readable only by you: on Unix the folder is `0700` and the files `0600`, and on Windows the per-user folder's permissions keep other users out. They aren't in the OS keychain. Nothing is sent anywhere, except to your MCP servers and, only if you use them, the model provider for `bench llm` and `lint --tokens anthropic`.

See the [architecture overview](docs/architecture.md), the [threat model](docs/threat-model.md) and the [implementation plan](plan.md) for the transport, policy, and storage designs.

## Command reference

Every command has `--help`. `ac` is the same program under a shorter name, except in PowerShell, where `ac` is the built-in alias of `Add-Content`: type `aircurtain` or `ac.exe` there.

| Command | What it does |
| --- | --- |
| `wrap` | Stdio proxy around a server (`-- COMMAND`), or a bridge to a remote one (`--url`). What hosts run. |
| `proxy` | Streamable HTTP gateway in front of a server. |
| `inspect` | Opens RPC Optics on its own, over the trace database and live sessions. |
| `install` / `uninstall` | Wraps a host's servers (`--remote`: bridges remote ones too), or restores its config byte for byte. |
| `auth login` / `status` / `logout` | Signs in to a remote server that uses OAuth, lists sign-ins, or forgets one. |
| `lock` | Pins catalogs into `mcp.lock.json`; `--check` (CI), `diff`, `--update SERVER[/TOOL]`. |
| `policy check` / `explain` / `scaffold` | Validates a policy, traces how it decides one call, or writes an allowlist from a server's catalog. |
| `lint` | Schema, bloat and security findings; text, JSON or SARIF. |
| `bench chaos` / `llm` / `compare` | Seeded fault testing, model tool-selection trials, and baseline comparison. |
| `audit` | Lint and chaos smoke over many servers, in one report. |
| `approve` / `deny` | Releases or refuses a held call. |
| `replay` / `export` | Re-sends a recorded request; exports a session as JSONL or HAR. |
| `init` | Scaffolds a policy, a bench suite and a GitHub workflow. |
| `doctor` | Checks command resolution, host config paths, the database and the UI port. |
| `licenses` | Prints the license and third-party notices. |

**Exit codes:** `0` success, `1` a gate or lock check failed, `2` bad usage or configuration, `3` the upstream server couldn't be started or reached, `4` an internal error. When a wrapped server exits by itself, `wrap` exits with the server's code.

**Environment:** `AIRCURTAIN_HOME` (the data folder), `AIRCURTAIN_DB` (the trace database), `AIRCURTAIN_POLICY` (the policy file), `AIRCURTAIN_NO_BROWSER` (print OAuth sign-in URLs instead of opening the browser), `ANTHROPIC_API_KEY` and `ANTHROPIC_BASE_URL` (`bench llm`, `lint --tokens anthropic`), and `NO_COLOR`.

## Build and contribute

Use the Rust toolchain pinned in [rust-toolchain.toml](rust-toolchain.toml). These commands work on this checkout today.

```powershell
cargo build --workspace
cargo nextest run --workspace
cargo xtask backlog check
cargo xtask ci
cargo xtask build-ui          # needs Node and pnpm; embeds ui/dist in the next build
cargo xtask perf overhead     # added latency of wrap, release build (--profile full-waf)
cargo xtask perf gate         # every plan §16 budget, and no regression against perf-baseline.json
cargo xtask threat-check      # every threat-model row names an existing test
```

The build needs no Node toolchain: without a built `ui/dist`, the hub embeds a placeholder page.

`cargo xtask ci` uses `cargo-nextest` and `cargo-deny`. The `windows` and `linux` jobs must be required checks under branch protection. macOS CI is non-blocking. The workflows are kept in `git-hub/workflows/` for now; GitHub only runs them from `.github/workflows/`, so that folder is renamed before the first push that should run CI.

See [CONTRIBUTING.md](CONTRIBUTING.md) for the DCO and review workflow, [backlog.md](backlog.md) for the implementation work, and [docs/adr](docs/adr/) for experimental results and decisions. For private vulnerability reports, see [SECURITY.md](SECURITY.md).

## Release and demo scripts

Each script has a `.cmd` launcher, so it runs with a double-click or from `cmd`. None of them makes git changes: tags, commits and pushes are done by hand (for example in Sourcetree).

| Launcher | Run it on | What it does |
| --- | --- | --- |
| `Prepare-Release.cmd [-Tag vX.Y.Z] [-RunChecks]` | your dev machine | Read-only checks before you push a release tag: the workflows are in `.github/workflows`, the tag matches the `Cargo.toml` version (dist needs that), the tag is new, the work is committed. Prints the Sourcetree steps. `-RunChecks` also runs `cargo xtask ci` and `dist plan`. |
| `scripts\release\Test-Release.cmd -Tag <tag>` | a clean machine | Verifies a published release. A preview tag: downloads the zip, checks its SHA-256, runs both binaries, then installs with Scoop. A dist tag (the main path): checks the checksums and the SBOM, runs `irm aircurtain-installer.ps1 \| iex` exactly as users will, checks `aircurtain` and `ac`, and runs `gh attestation verify` when the GitHub CLI is installed. |
| `scripts\release\Test-Quickstart.cmd [-Tag <tag>]` | a clean machine with Claude Desktop | Times [the quickstart](docs/quickstart.md): installs (the PowerShell installer by default), wraps Claude Desktop's servers, restarts it, opens RPC Optics, and stops the clock when you see your tool call. The target is under 2 minutes. |
| `Test-Host.cmd -HostName <host>` | the machine where you use the AI tool | [Checks one real host](#check-it-with-your-own-ai-tool): Claude Desktop, Claude Code, Cursor, VS Code or Codex. |
| `Try-Policy.cmd` | your dev machine (after a build) | [Tries the core workflow](#try-the-workflow-in-ten-seconds): the test server behind an echo-only policy; checks the handshake, the tool list, the allowed call and the refused one. |
| `Rugpull-Demo.cmd [-Release] [-Pause N]` | your dev machine | The [rug-pull demo](docs/demo.md): the same rug pull runs without and with the lockfile; with it, the UI shows a red lock alert within seconds. |

`Test-Release` and `Test-Quickstart` write a PASS/FAIL report to the Desktop and need neither the repository nor Rust: copy the `scripts\release` folder to the machine.

### What the test scripts change

They are ordinary processes under your user account: no admin rights, no services, no drivers, nothing system-wide.

| Script | What it touches (all under your user) | Undone by |
| --- | --- | --- |
| `Test-Release` (preview) | Downloads to `%TEMP%`. Scoop puts the app in `%USERPROFILE%\scoop\apps` and adds `aircurtain` and `ac` shims. | `scoop uninstall` at the end, unless `-Keep`. An aircurtain that Scoop already had installed is left installed. |
| `Test-Release` (dist) | The installer copies `aircurtain.exe` and `ac.exe` into `%USERPROFILE%\.cargo\bin` and may add that folder to your user `PATH` (`HKCU\Environment`; already there on a machine with Rust). | The script removes the two files at the end, unless `-Keep`. Copies that were already there (for example from `cargo install`) are backed up first and restored. |
| `Test-Quickstart` | Rewrites Claude Desktop's config so its servers run through aircurtain (with a backup), and closes and restarts Claude Desktop. | `-Cleanup` runs `aircurtain uninstall`, which restores the config byte for byte. Without `-Cleanup` the servers stay wrapped. |

| `Test-Host` | The chosen host's config, through `aircurtain install` and `uninstall`; it starts `aircurtain inspect` for the UI step and stops it again. You restart and quit the host yourself. | `aircurtain uninstall` at the end; the script checks the result byte for byte and puts its own copy of the original back if anything differs. |

`Try-Policy` changes nothing: its policy lives in a temporary folder that it deletes, and its session goes to the trace database like any other.

They are safe on a dev machine, with one thing to know: `Test-Quickstart` and `Test-Host` really edit the host's config while they run.

### Why a clean machine

A dev machine already has Rust, Node, Visual Studio, `.cargo\bin` on `PATH` and years of installed runtimes, so a missing piece is invisible there. The acceptance runs therefore use a clean machine, which is the only way to see what a new user sees.

For example, a plain `cargo build` on Windows links the Visual C++ runtime dynamically: the exe needs `VCRUNTIME140.dll`, which a dev machine has through Visual Studio and a fresh Windows may not, and then the exe doesn't start at all. The release builds avoid it: dist links the C runtime statically by default, and the preview workflow sets `+crt-static` too. A clean machine is where a regression like that shows up.

Windows Sandbox is the quickest clean machine. It's built into Windows 10 and 11 Pro, Enterprise and Education: enable it under **Turn Windows features on or off**. Every launch is a fresh Windows that is wiped when closed. Copy `scripts\release` in and run `Test-Release.cmd`. `Test-Quickstart` needs Claude Desktop installed first, so a VM with a snapshot suits it better.

## The gaps it closes

aircurtain closes four of the biggest gaps in the MCP ecosystem:

- **Supply-chain "rug pulls."** A server can change a tool's description or schema after you approved it. The lockfile pins every tool, prompt and resource by hash, and a changed one is hidden from the model and its calls are refused.
- **Opaque stdio traffic.** Most servers talk to the host over a pipe that no one can see. aircurtain records every request and response, over stdio or HTTP, and lets you search it, compare calls and replay them.
- **Prompt injection in tool outputs.** A tool's answer can carry instructions aimed at the model. The sanitizer flags injection text, defuses exfiltration links and redacts secrets and personal data before the model reads the answer. It is pattern-based, a second line of defense behind the lockfile and the policy, which are the strong guarantees.
- **Fragmentation between the two protocol eras.** The session-based 2025-11-25 protocol (`initialize`) and the stateless 2026-07-28 protocol (`server/discover`) are both in use. aircurtain speaks both, on stdio and Streamable HTTP, maps cancellation between them, and is tested against the official TypeScript SDK (v1 and v2) and Python SDK (v2). One policy and one lockfile cover servers of either era.

## License

aircurtain is released under the [BSD-3-Clause license](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.txt) for dependency licenses.
