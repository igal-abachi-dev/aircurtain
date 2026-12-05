# aircurtain: Postman + WAF for MCP

> **Name:** **aircurtain** (CLI: `ac`; packages `aircurtain`, with `aircurtain-mcp` as the fallback where that name is taken). Pillars: **RPC Optics** (inspector) · **Security Gateway** (WAF) · **Chaos Harness** (reliability). **License:** BSD-3-Clause. **Platform priority:** Windows 10/11 first; macOS and Linux supported but not release-blocking for v1.
> **One sentence:** a single Rust binary that sits between any MCP host and any MCP server and lets you **see** every frame (Postman: RPC Optics), **restrict** what the server and the LLM can do (WAF: Security Gateway), and **prove** the toolset is reliable before you ship it (pass^k: Chaos Harness).
> **Status:** build plan v1, 2026-12-04. Source: `context.md`, plus protocol and crate facts verified on 2026-12-04 (§3).

---

## 0. TL;DR

| | |
|---|---|
| **What** | `ac wrap -- npx -y @modelcontextprotocol/server-postgres …` puts a transparent proxy in front of a server. A local web UI shows live JSON-RPC traffic with edit-and-replay. `mcp.lock.json` pins tool, prompt and resource definitions. `mcp-policy.yaml` hides tools, locks parameters and runs CEL rules. `ac bench` gates CI on pass^k. |
| **How** | One engine modeled on the Windows Filtering Platform (WFP). Every frame passes through **Sublayer 1** (immutable floor), then **Sublayer 2** (declarative policy), then **Callouts** (telemetry, sanitizer, chaos, mock, hold). Inspector, WAF and harness are different callout and sublayer sets on the same engine. |
| **Modes** | **Dev mode** (no policy file): zero-config, every tool visible, Sublayer 1 still on. **Policy mode** (`mcp-policy.yaml` active): tools the policy doesn't list are **denied**. Allow-all exists only as an explicit per-server `"*"` rule (§9.3.0). |
| **Order** | ① transparent proxy + RPC Optics → ② lockfile + policy (Security Gateway) → ③ bench + lint (Chaos Harness) → ④ hardening + launch. |
| **Never in v1** | Desktop GUI framework, external DB/Redis/Docker dependency, SaaS/SSO/RBAC, Slack/webhook HITL, ML/LLM injection classifiers in the hot path, multi-turn agent orchestration. |
| **Budgets** | Under 1 ms p99 added latency for passthrough, under 3 ms with the full WAF (frames ≤ 64 KiB). Binary under 40 MB with the UI embedded (Windows MSVC release; raised from 25 MB, ADR-0008). Under 30 MB RSS per wrapped server. Under 50 ms from spawn to the first forwarded frame. |

---

## 1. Product

### 1.1 Problem → wedge
- MCP is the de facto tool bus for agents, but community servers get over-broad permissions, can **rug-pull** (silently change a tool description into a prompt injection), and leak untrusted content into the context window.
- Agents are inconsistent across runs. **pass^k** (does it succeed *every* time across k tries?) is the metric that matters in production, and nobody gates releases on it.
- Existing tools are fragmented. Inspectors (official MCP Inspector, mcp-proxy) are single-server manual tools. Gateways (agentgateway, Kong, Lasso, ContextForge…) are heavy platform infrastructure. Evals (Promptfoo, Braintrust…) run offline and aren't tied to the runtime proxy.
- **Wedge:** one command for local debugging, then export the policy, then gate CI with pass^k, then deploy **the same binary and the same files** as a production WAF.

### 1.2 Three pillars, one engine

| Pillar | The user sees | Engine pieces | Commands |
|---|---|---|---|
| **RPC Optics** (inspector, "Postman") | Live timeline, frame detail, diff, edit & replay, mock, catalog view | Transport adapters, `IdMux`, `TelemetryTap`, `MockCallout`, store, UI hub | `wrap`, `inspect`, `replay`, `export` |
| **Security Gateway** ("WAF") | Pinned schemas, hidden tools, locked params, blocked rug-pulls, sanitized outputs, approvals | Sublayer 1 guards, Sublayer 2 policy, `SanitizerCallout`, `HoldCallout` | `lock`, `policy`, `proxy`, `approve` |
| **Chaos Harness** (reliability, pass^k) | pass@k vs pass^k tables, latency percentiles, lint/bloat report, CI annotations | `ac-bench` runners, `ChaosCallout`/fault plans, linter, reporters | `bench chaos`, `bench llm`, `lint`, `audit` |

### 1.3 Scope

| v1 (build) | Deferred: a seam exists in v1 (§20) | Never, by design |
|---|---|---|
| stdio↔stdio and stdio→HTTP bridging; HTTP downstream proxy mode | Slack/webhook HITL (`Verdict::Hold` seam) | Tauri/Qt/Avalonia desktop app |
| Both MCP eras: legacy (2024-11-05 … 2025-11-25) and modern (2026-07-28) | SLM/LLM injection classifier (async callout) | External DB, Redis, required Docker |
| Live UI: timeline, detail, diff, edit & replay (live + sandbox), mocks | Multi-server aggregation behind one endpoint | Cloud control plane in the OSS binary |
| `mcp.lock.json` for tools, prompts, resources, templates and instructions | Multi-turn agent pass^k (trace-backed mocks) | Trusting the host's own permission prompts as a security layer |
| `mcp-policy.yaml`: allowlists, CEL rules, parameter lock/hide, capability and server-ask policy | OTel export (feature flag ready) | |
| Floor: frame caps, strict JSON, Unicode smuggling, SSRF checks, path allowlists, header/body consistency | ~~OAuth broker for stdio→HTTP~~ (built in v1, 2026-12-05: §22.1 D11) | |
| Sanitizer (deterministic regex/heuristics), local approve/deny holds | WASM plugin callouts, upstream sandboxing | |
| `bench chaos`, `bench llm` (single-turn routing), linter, JUnit/SARIF/Markdown output, GitHub Action | Enterprise policy distribution / central audit | |
| `install`/`uninstall` for 5 hosts (Claude Desktop, Claude Code, Cursor, VS Code, OpenAI Codex), `doctor`, winget/scoop/npx/cargo/brew/Docker packaging | | |
| Dev mode (no policy) vs policy mode (unlisted tools denied) | | |

### 1.4 v1 success criteria (measurable)
1. **Windows 10/11 first:** wraps the filesystem, Postgres, Playwright and GitHub servers under Claude Desktop, Claude Code, Cursor, VS Code and Codex on Windows 10 and Windows 11. A one-hour session produces zero protocol errors, no console windows flash, and no orphan processes remain after the host quits. macOS and Linux are second priority: they build and pass the automated suite in CI, but manual host testing on them doesn't block the v1 release.
2. The rug-pull demo (a description mutated with an invisible-Unicode payload after N calls) is blocked in **both eras and both transports**.
3. Replay never leaks a synthetic response to the host (property-tested).
4. A fixed seed produces a byte-identical `bench chaos` report. `bench llm` reports pass@k and pass^k with per-trial evidence.
5. Every threat-model row marked v1 (§10) has a passing automated test.
6. Performance budgets (§16) are enforced in CI.

---

## 2. Naming (decided)

| Item | Name |
|---|---|
| Product | **aircurtain**. An air curtain lets people through a doorway while keeping out what shouldn't come in, which is the product's job for tool traffic. |
| CLI | `ac` for everyday use; the real binary is `aircurtain` (`aircurtain.exe`) |
| Inspector pillar | **RPC Optics**: the MCP tool-RPC inspector (timeline, diff, edit & replay, mocks, catalog) |
| WAF pillar | **Security Gateway**: lockfile, floor, policy, sanitizer, holds |
| Reliability pillar | **Chaos Harness**: `ac bench`, chaos profiles, linter, pass^k gates |
| Packages | `aircurtain` on every registry where it's free; `aircurtain-mcp` as the fallback where it's taken |
| Rust crates | Published as `aircurtain-proto`, `aircurtain-engine`, … with short library names (`[lib] name = "ac_proto"`) in directories `crates/ac-*` |
| Code prefixes | `ac_*` modules, `AC_*` error names, `AC-L001` / `AC-S001` / `AC-P001` rule IDs, `ac~…` synthetic ids |

**The `ac` short name:**
- Windows (the primary platform) has no conflicting `ac` command.
- macOS ships `/usr/sbin/ac` (login accounting), and Linux distributions ship `ac` in the `acct`/`psacct` package.
- So `aircurtain` is the only real binary. `ac` is a second entry point: an npm `bin` entry, a scoop/winget command alias, a Homebrew symlink, or a tiny launcher installed by `cargo install` that execs the `aircurtain` next to it.
- **Host configs, CI files and anything copied into scripts always use `aircurtain`**, by absolute path in host configs. `ac doctor` warns when `ac` on PATH resolves to a different program.

**Phase 0 gate** (before anything is published):
- Check `aircurtain` and `aircurtain-mcp` on crates.io, npm (bare name and an `@aircurtain` scope for the platform packages), Homebrew, winget, scoop and the GitHub org; check domains (`.dev`/`.sh`).
- Run a trademark search in software classes 9 and 42. "Air curtain" is a common HVAC product term, which mostly affects search ranking, so the docs and listings say "aircurtain MCP".
- Keep the name in one constant (`ac_cli::NAME`) and in the packaging templates.

---

## 3. Ground truth: verified facts and corrections to context.md

### 3.1 The two MCP eras the proxy must speak

| Concern | Legacy era (2024-11-05 … 2025-11-25) | Modern era (2026-07-28) | Consequence for the proxy |
|---|---|---|---|
| Handshake | `initialize` → `notifications/initialized` | **None.** Every request carries `_meta`: `io.modelcontextprotocol/protocolVersion`, `…/clientCapabilities`, `…/clientInfo`. `server/discover` advertises versions, capabilities and identity. | `EraDetector` runs per connection. Capability virtualization rewrites the `initialize` params (legacy) or every request's `_meta` (modern). |
| Sessions | `Mcp-Session-Id` (HTTP), `DELETE` to end | Removed | Legacy: the proxy mints its own downstream session IDs. Modern: nothing to track. |
| Server→client asks | Server sends JSON-RPC **requests** (`sampling/createMessage`, `elicitation/create`, `roots/list`) | **MRTR:** server returns `InputRequiredResult` (`resultType: "input_required"`, `inputRequests` map, opaque `requestState`). The client **retries with a new id** plus `inputResponses`. Only on `tools/call`, `prompts/get`, `resources/read`. | The `on_server_request`/`on_client_response` hooks are **era-normalized** (§8.3). |
| Change notifications | GET SSE stream; `resources/subscribe` | `subscriptions/listen`: a long-lived POST response stream; notifications tagged `io.modelcontextprotocol/subscriptionId` | Relay listen streams; `list_changed` marks the catalog stale and triggers re-verification. |
| Results | — | `resultType` required. List results carry `ttlMs` and `cacheScope` (`public`/`private`). | A virtualized (per-policy) list **must** be rewritten to `cacheScope: "private"`. |
| HTTP headers | `MCP-Protocol-Version` (≥ 2025-06-18), `Mcp-Session-Id` | `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name`, plus `Mcp-Param-{Name}` mirrored from `x-mcp-header` schema annotations (Base64 sentinel `=?base64?…?=`). **The body is the source of truth.** A mismatch gets 400 with `-32020 HeaderMismatch`. | The WAF decides **only on the body**, rejects header/body mismatches, and **recomputes mirrored headers after every mutation** (§8.6). |
| Cancellation | `notifications/cancelled`. HTTP disconnect is *not* cancellation. | stdio: `notifications/cancelled`. HTTP: **closing the response stream is cancellation.** | Bridge cancellation across bindings (§8.5). |
| Resumability | Optional SSE event ids + `Last-Event-ID` | Removed | v1 implements no resumability in either era (it is optional in legacy). |
| Removed methods | — | `ping`, `logging/setLevel` (replaced by `_meta` `io.modelcontextprotocol/logLevel`), `notifications/roots/list_changed`, `notifications/elicitation/complete` | Per-era method table. |
| Deprecated (still live) | — | Roots, Sampling, Logging; `includeContext` values `thisServer`/`allServers` | Default policy denies sampling. |
| Error codes | — | −32000…−32019 implementation-defined; **−32020…−32099 reserved for MCP** | aircurtain codes use **−32010…−32019** (§8.8). |
| Schemas | JSON Schema | Any JSON Schema 2020-12 keyword including `$ref`; `structuredContent` may be any JSON value | Parameter locking only for params **statically reachable through a `properties` chain** (the same rule the spec uses for `x-mcp-header`). Otherwise fail closed. |
| Tasks | Experimental core feature (2025-11-25) | Extension `io.modelcontextprotocol/tasks` (`tasks/get` polling, `tasks/update`) | v1: pass through with telemetry; methods are parsed so hooks can see them. |
| stdio back-compat | — | A modern client probes with `server/discover`. A legacy server answers with an error (or silence), and the client falls back to `initialize`. | The probe passes through; the era is learned from the outcome. |

### 3.2 Corrections applied in this plan

| context.md says | Verified 2026-12-04 | Plan decision |
|---|---|---|
| "rmcp ≥ 1.4.0 supports 2026-07-28" | rmcp is at **3.12.1**. The 1.4.0 fix for CVE-2026-42559 (DNS rebinding) added **Host allowlisting only**; Origin checking was tracked separately. | No rmcp in the data plane. We implement Host, Origin and token checks ourselves. rmcp is a dev-dependency for interop tests only. |
| `serde_jcs 0.2.0` | Current release is **0.4.0** | Pin 0.4. |
| serde-saphyr *or* serde_yaml_ng | **serde-saphyr 2.2.0** is active: it rejects duplicate keys by default and does no tag-driven instantiation. serde_yaml_ng's last release was 2024. | serde-saphyr only. Ban serde_yaml and serde_yml. |
| `cel` 0.16.x; CVE-2025-62162 | `cel` **0.16.1** is current. CVE-2025-62162 is a parser **panic on malformed expressions** in cel-rust 0.10.0 to 0.11.3, fixed in 0.11.4 (the crate was formerly `cel-interpreter`). | cel 0.16.x, a cargo-deny ban, an evaluation deadline, `catch_unwind`, and a fuzz target (§17). |
| "add `on_server_request` for sampling/elicitation" | In 2026-07-28 servers **must not send JSON-RPC requests at all**; asks travel inside results (MRTR). | Hooks fire on logical events normalized from both shapes. |
| "fail-closed on initialize / tools/list / list_changed" | The modern era has no `initialize`. Discovery is `server/discover`, and `list_changed` arrives via `subscriptions/listen`. | Verify on **every** discovery/list path in both eras. |
| Custom error codes unspecified | −32020…−32099 is reserved for the MCP spec | Use −32010…−32019. |
| "simple terminal Approve/Block pause" | In `wrap` mode the proxy's stdin/stdout **are** the MCP channel, so there is no terminal to prompt on. | Approvals happen in the UI, or with `ac approve <id>` from another terminal. |
| "read-only SQL mode" | Regex checks are bypassable (for example, a Postgres data-modifying CTE: `WITH d AS (DELETE …) SELECT …`). | A `sql_read_only()` CEL function backed by the `sqlparser` AST. The docs tell users to also use a read-only DB role. |
| `bench --chaos` injects 429s and timeouts | Faults injected between *our own runner* and the server test only our runner. | Split: **server-directed** faults in `bench chaos`, **host-directed** faults in `wrap --chaos` (§11.1). |
| One UI at `127.0.0.1:6274` | Hosts spawn **one wrap process per server** | Shared SQLite store plus one elected UI hub (§4.6). |
| LLM pass^k with tuned sampling | Current Claude models reject `temperature`/`top_p`/`top_k` and forced `tool_choice` (`any`/`tool`). | `bench llm` uses the provider's default sampling and `tool_choice: auto`, which is also the realistic setting (§11.2). |

Sources: [MCP 2026-07-28 changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog.md) · [MRTR pattern](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr.md) · [Streamable HTTP 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http.md) · [stdio 2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio.md) · [CVE-2025-62162 (NVD)](https://nvd.nist.gov/vuln/detail/CVE-2025-62162) · [CVE-2026-42559 / RUSTSEC-2026-0189](https://rustsec.org/advisories/RUSTSEC-2026-0189) · [serde-saphyr](https://github.com/bourumir-wyngs/serde-saphyr) · crate versions from crates.io on 2026-12-04.

---

## 4. Architecture

### 4.1 Engineering rules (no exceptions)
1. **Own the data plane.** Keep an untyped envelope (`jsonrpc`, `id`, `method`, `params`/`result`/`error`) and never round-trip frames through strict SDK structs. Forward **raw bytes verbatim** unless a verdict mutated the frame.
2. **The body is truth.** Parse every frame **once** with a strict parser: duplicate keys rejected, UTF-8 only, depth ≤ 128, size ≤ cap. HTTP headers are hints that must match the body.
3. **stdout is sacred.** In stdio mode exactly one task (`StdoutWriter`) writes to stdout. Logs, panics and banners go to stderr or SQLite. Enforce this with clippy `disallowed_methods` on `std::io::stdout` and `tokio::io::stdout` outside that module.
4. **Never block the hot path on storage or the UI.** Telemetry uses bounded channels and `try_send`. When full, drop telemetry and increment a counter. **Never drop a frame.**
5. **The floor brackets the policy.** Sublayer 1 runs both before and after Sublayer 2. YAML can only *tighten* the floor.
6. **Fail closed on our own failures.** A panic in an interceptor, a CEL timeout, a strict-parse failure, or an unknown era under `--locked` all mean deny, never pass.
7. **Era-agnostic hooks.** Interceptors see logical events, never wire shapes.
8. **No `unsafe`, no panics** in `ac-proto` and `ac-engine`: `#![forbid(unsafe_code)]`, and clippy denies `unwrap_used`, `expect_used`, `panic` and `indexing_slicing`.
9. **Every decision is explainable.** Each verdict records `(layer, rule_id, reason)`, which feeds the UI, `policy explain` and SARIF.
10. **Determinism.** Chaos and fuzz randomness is seeded by `hash(seed, case_id, attempt)`, so results don't depend on scheduling order.

### 4.2 System diagram

```
 MCP host  (Claude Desktop · Claude Code · Cursor · VS Code · Codex · custom agent)
     │  stdio NDJSON   or   Streamable HTTP
     ▼
┌─────────────────────────── aircurtain process ─────────────────────────────────────────────┐
│  DownLink (stdio | HTTP server)                               UpLink (stdio child | HTTP)  │
│      │                                                               ▲                     │
│      ▼                                                               │                     │
│  Session actor ── EraDetector · IdMux · Catalog · Bridge(cancel, header sync)              │
│      │                                                               │                     │
│      ▼                                                               │                     │
│  Pipeline:  [FloorPre] → [Policy] → [FloorPost] → [Callouts] ────────┘                     │
│              Sublayer 1   Sublayer 2  Sublayer 1   Telemetry·Sanitizer·Chaos·Mock·Hold     │
│      │ TraceEvent (try_send, bounded)                                                      │
│      ▼                                                                                     │
│  StoreWriter thread ─► SQLite WAL ◄── UI hub (axum + WebSocket + embedded Svelte SPA)      │
│  ControlEndpoint (127.0.0.1:ephemeral + token) ◄── replay / approve / mock from the hub    │
└────────────────────────────────────────────────────────────────────────────────────────────┘
     │  child process tree (Job Object / process group)   or   HTTPS
     ▼
 Upstream MCP server  (Postgres · GitHub · Playwright · filesystem · remote SaaS …)
```

### 4.3 WFP → aircurtain mapping

| WFP concept | aircurtain |
|---|---|
| Shims (hooks in the TCP/IP stack) | Transport adapters turn bytes into `Frame`s |
| Layers (fixed checkpoints) | **Hooks**: `client_request`, `server_result`, `server_request`, `client_response`, `notification` |
| Base Filtering Engine | `Pipeline` plus arc-swapped `PolicyStore`/`LockStore` snapshots |
| Sublayers with weights | **Stages**: `FloorPre` → `Policy` → `FloorPost` → `Callouts` |
| Filters (conditions → Permit/Block/Callout) | `Interest` (hook × method × tool glob) → `Verdict` |
| Callout drivers (DPI) | Callout-stage interceptors, invoked only when their `Interest` matches (fast path otherwise) |
| GlassWire (visual front end) | Inspector UI that **writes** `mcp-policy.yaml`/`mcp.lock.json` instead of owning hidden state |
| TinyWall (isolated, higher-priority sublayer) | The floor is immune to YAML loosening (`allow: "*"` still can't unblock a rug-pull) |

### 4.4 The pipeline

**Stages by direction:**

| Logical event | FloorPre (Sublayer 1) | Policy (Sublayer 2) | FloorPost (Sublayer 1) | Callouts |
|---|---|---|---|---|
| `client_request` (host→server) | FrameGuard, InflightGuard, CallTargetGuard (tool/prompt/resource must be in the verified virtual catalog; a cold or expired catalog is refreshed first, §8.9), HeaderGuard (HTTP) | ToolAccess, CelRules, ParamLock, CapabilityFilter, ArgSchema (opt-in), HoldRules | EgressGuard (SSRF checks, path allowlists, arg caps on the **final** args), HeaderSync | Mock, Chaos (host-directed), Telemetry |
| `server_result` (server→host) | FrameGuard, ResponseCorrelation (unsolicited/duplicate ids dropped), LockVerifier, UnicodeGuard (descriptions, instructions) | CatalogVirtualizer (hide tools, strip locked params, `cacheScope: private`), ServerAskPolicy (MRTR asks) | CatalogCommit (publishes the call-target allowlist) | Sanitizer (untrusted outputs), Chaos, Telemetry |
| `server_request` (legacy JSON-RPC ask, or each MRTR `inputRequests` entry) | FrameGuard | ServerAskPolicy (sampling, elicitation form/url, roots) | — | Hold (optional), Telemetry |
| `client_response` (legacy response, or each `inputResponses` entry) | FrameGuard, AskCorrelation (keys ⊆ issued asks) | RootsFilter (expose only allowed roots) | — | Telemetry |
| `notification` (either direction) | FrameGuard, ListChangedWatcher (marks the catalog stale) | NotificationPolicy | — | Telemetry |

**Verdict combination rules:**
1. Stages run in order; inside a stage, interceptors run in registration order.
2. `Deny` or `Respond` short-circuits. Because the floor runs first *and* last, nothing in the policy stage can override it.
3. `Mutate(body)` replaces the working body, so later interceptors see the mutated body. FloorPost re-validates it.
4. `Hold` parks the frame (other frames keep flowing). When it resolves, the resulting verdict is applied at the same point and the pipeline continues. Only **requests** can be held; notifications never are.
5. `mode: monitor` turns *policy-stage* denies into findings (`would_deny`). It never affects the floor.
6. The pipeline catches panics per frame (`catch_unwind`) and turns them into a floor deny plus a `ac.internal` finding.
7. All verdicts and findings append to `FrameCtx.findings` and end up in the `TraceEvent`.

**Interest index:** at build time (and on every hot reload) the pipeline precomputes `HashMap<(Hook, MethodKey), SmallVec<[InterceptorRef; 8]>>`. A `tools/call` frame therefore touches only interceptors that asked for it. This is the WFP "layer" fast path.

### 4.5 Deployment topologies

| Mode | Example | Downstream | Upstream | Typical use |
|---|---|---|---|---|
| **wrap** | `ac wrap --name pg -- npx -y @modelcontextprotocol/server-postgres postgresql://localhost/db` | stdio | stdio child | Local dev; the host config points at aircurtain |
| **bridge** | `ac wrap --name linear --url https://mcp.example.com/mcp --header "Authorization: Bearer ${env:TOKEN}"` | stdio | Streamable HTTP | Remote servers from stdio-only hosts |
| **proxy** | `ac proxy --listen 127.0.0.1:7400 --upstream-url https://…` or `--upstream -- cmd…` | Streamable HTTP | HTTP or stdio | Staging/prod sidecar WAF, always `--headless` |
| **bench** | `ac bench chaos -f bench.yaml` | In-process client | stdio/HTTP | CI gates; the same pipeline and policy as prod |

### 4.6 Multi-process model (hosts spawn N wrappers)

A host config with five servers starts **five** `aircurtain wrap` processes. The design:

- **SQLite (WAL) is the bus.** Every process writes traces into the same per-user DB (`%LOCALAPPDATA%\aircurtain\traces.db` on Windows, `~/.local/share/aircurtain/…` elsewhere, overridable with `--db`).
- **SQLite settings (decided, §13):** STRICT tables (except the FTS5 table), `foreign_keys=ON` on every connection, WAL, `synchronous=NORMAL`, a busy timeout, `BEGIN IMMEDIATE` write batches, and exactly one writer connection per process plus a small read-only reader pool.
- **UI hub election:** each `wrap` tries to bind `127.0.0.1:6274`. If that port is taken, or falls inside a Windows excluded port range (Hyper-V/WSL reservations fail with `WSAEACCES`), it tries 6275–6284.
  - The winner hosts the UI and records `{port, pid, started_at}` in `%LOCALAPPDATA%\aircurtain\hub.json`.
  - The other processes read `hub.json`, check `/api/v1/health` to confirm it's an aircurtain hub, and carry on.
  - `ac inspect` starts a stable, standalone hub.
- **Live feed:** the hub merges its *in-process* broadcast (lowest latency) with a **DbTail** that polls new rows by monotonic `rowid` every 50–100 ms for sessions owned by other processes.
- **Control:** every wrap process opens a `ControlEndpoint` on `127.0.0.1:0` with a 256-bit token and registers `(control_addr, token)` in the `sessions` table. The DB is user-private. The hub sends replay, approve and mock commands there.
- **Browser auto-open:** only for `inspect`, or `wrap` with `--open`. When stdin isn't a TTY (spawned by a host), wrap prints the URL to stderr only, so it never opens five tabs when Claude starts.
- **Runtime:** `wrap` uses a `current_thread` Tokio runtime plus one store thread, which keeps N processes cheap. `proxy` and `bench` use the multi-thread runtime.

### 4.7 Concurrency and backpressure (per session)

| Task | Owns | Notes |
|---|---|---|
| `down_reader` | stdin or HTTP handlers | Decodes frames, sends them to the session inbox (bounded at 1024) |
| `session` actor | `IdMux`, `EraDetector`, catalog, parked holds | `select!` over inbox, upstream, control and shutdown. Runs the pipeline inline and parks `Hold`s in `FuturesUnordered`. |
| `down_writer` | stdout or HTTP reply routing | **The only stdout writer**, so frames never interleave |
| `up_writer` | child stdin or HTTP client | The only child-stdin writer |
| `up_reader` | child stdout or HTTP responses/SSE | Decodes and feeds the session |
| `stderr_pump` | child stderr | Mirrors to our stderr (the host's logs) and the store (`server_log` rows) |
| `StoreWriter` (OS thread, shared) | SQLite write connection | Batches a transaction every 25 ms or 512 events |
| `ControlEndpoint` | Local axum listener | Token plus Host/Origin checks |

Backpressure is natural and bounded. If the host stops reading stdout, `down_writer` blocks, the session stops draining upstream, and the child blocks on its stdout. Memory stays bounded and nothing is buffered without limit.

---

## 5. Tech stack

Versions are the latest on crates.io as of 2026-12-04. Pin them via `Cargo.lock`, track updates with Renovate, and re-check in Phase 0.

| Concern | Choice | Why / notes |
|---|---|---|
| Language | Rust (edition 2024, stable, pinned by `rust-toolchain.toml`) | Single static binary, no GC jitter on long-lived streams, credibility with security engineers |
| Async | `tokio` 1.54, `tokio-util` 0.7.20 | Child stdio pipes, codecs (`LinesCodec::new_with_max_length` as the starting point for `NdjsonCodec`) |
| HTTP server | `axum` 0.8.9 + `tower`/`tower-http` | UI hub, control endpoint, HTTP downstream |
| HTTP client | `reqwest` 0.13 (rustls, streaming) | Upstream Streamable HTTP and LLM APIs. No OpenSSL. |
| SSE | Own small parser | Hard caps on event size; fuzzed |
| JSON | `serde_json` (`raw_value`) + own `strict_json` visitor | Duplicate-key rejection, depth/size caps, raw passthrough |
| Canonical JSON | `serde_jcs` 0.4.0 | RFC 8785 before SHA-256 (lockfile) |
| Hashing | `sha2` | |
| JSON Schema | `jsonschema` 0.64 | Argument/output validation and the linter's meta-validation (2020-12) |
| YAML | `serde-saphyr` 2.2 | Policy and bench suites. Rejects duplicate keys and does no tag instantiation. |
| Policy language | `cel` 0.16.1 | Non-Turing-complete, sub-millisecond, custom functions. Deadline enforced. |
| SQL guard | `sqlparser` 0.64 | `sql_read_only()` CEL function |
| Hot reload | `notify` 9 + `arc-swap` 1.9 | Atomic swap of policy, lock and pipeline snapshots |
| Storage | `rusqlite` 0.43 (`bundled`, FTS5) | WAL, full-text search over payloads |
| Processes | `process-wrap` 11 (tokio) + `which` | Windows Job Objects (`KILL_ON_JOB_CLOSE`) + `CREATE_NO_WINDOW`; Unix process groups; kill-on-drop. `which` handles PATHEXT; npm `.cmd` shims are resolved to `node.exe` + the JS entry point (§8.7). |
| Host config editing | `jsonc-parser` 0.34 (CST), `toml_edit` 0.25 | Format-preserving edits: comments, trailing commas, key order and `${…}` variables are kept (§14.1) |
| Files (Windows-safe) | `tempfile` (`NamedTempFile::persist` with retry), `dunce` | Atomic replace with retry on sharing violations (os error 32); `dunce` strips `\\?\` prefixes from canonical paths |
| CLI | `clap` 4.6 (derive) | |
| Logging | `tracing` + `tracing-subscriber` (stderr writer) + `tracing-appender` (file) | Never stdout |
| UI embedding | `rust-embed` 8.14 | Debug builds read from disk; release builds embed |
| Chaos RNG | `rand_chacha` 0.10 | Seeded, reproducible |
| Latency stats | `hdrhistogram` 7.6 | p50/p95/p99 |
| TS bindings | `ts-rs` 12 | API DTOs → `ui/src/lib/api/types.ts` |
| Text scanning | `regex` (linear time, no ReDoS), `aho-corasick`, `unicode-normalization`, `unicode-security` (confusables) | Sanitizer, UnicodeGuard, ParamLock variant detection |
| Network checks | `url`, `ipnet` | SSRF guard |
| Misc | `ulid`, `directories`, `bytes`, `smallvec`, `thiserror`, `anyhow` (CLI only) | |
| Telemetry (feature `otel`) | `opentelemetry` + `tracing-opentelemetry` | Off by default. `traceparent` goes in `_meta` (2026 convention). |

**UI:** Vite + **Svelte 5** (runes, SPA, *no SvelteKit*) + TypeScript + **Tailwind v4** + **bits-ui** (headless) + **CodeMirror 6** (JSON editing with schema hints; Monaco is too heavy) + `@tanstack/svelte-virtual` (timeline). Budget: under 500 KB gzipped.

**Tooling:** `cargo-nextest`, `cargo-deny` (advisories, licenses, bans), `cargo-fuzz`, `proptest`, `insta` (snapshots), `criterion` (micro) plus a custom end-to-end latency bench, `dist` (cargo-dist) for releases, `cargo-cyclonedx` (SBOM), `cargo-about` 0.9 (third-party license notices, §18.1), Renovate.

**Banned in `deny.toml`:** `serde_yaml`, `serde_yml`, `yaml-rust`, `cel-interpreter`, `cel <0.11.4`, `openssl-sys`, `rmcp <1.4`. **License policy:** allow MIT, Apache-2.0 (including the LLVM exception), BSD-2/3-Clause, ISC, Zlib, Unicode-3.0, CC0-1.0, BSL-1.0, and MPL-2.0 for unmodified dependencies; deny GPL, LGPL, AGPL, SSPL and unknown licenses.

---

## 6. Repository layout and crate graph

```
aircurtain/
├── Cargo.toml                 # [workspace], [workspace.package] (license = "BSD-3-Clause"), [workspace.dependencies], [workspace.lints]
├── LICENSE  THIRD-PARTY-NOTICES (generated)  SECURITY.md  CONTRIBUTING.md (DCO)
├── rust-toolchain.toml  deny.toml  clippy.toml  about.toml  .cargo/config.toml (xtask alias)
├── crates/
│   ├── ac-proto/      # Frame, RpcId, Method, Era, strict JSON, NDJSON + SSE codecs, logical events, MCP headers, error builders. Pure; no process/HTTP IO.
│   ├── ac-engine/     # Interceptor, Verdict, Pipeline, FrameCtx, Catalog, LockStore, PolicyStore, CEL ext
│   │   └── src/{pipeline,verdict,ctx,catalog}.rs  floor/  policy/  lock/  callouts/
│   ├── ac-proxy/      # Session actor, IdMux, EraDetector, Links (stdio/HTTP up & down), ProcessTree, Bridge, Replay, ControlEndpoint
│   ├── ac-store/      # SQLite schema + migrations, StoreWriter thread, queries, FTS, DbTail, retention
│   ├── ac-bench/      # Suite model, ChaosRunner, LlmRunner + providers, FaultPlan, scoring, Linter, reporters
│   ├── ac-api/        # UI hub: axum routes, WsHub, security layers, PolicyWriter, embedded assets, ts-rs DTOs
│   ├── ac-cli/        # bins "aircurtain" + "ac" launcher: clap, wiring, PolicyLocator, install/uninstall (HostAdapters), doctor, licenses
│   └── ac-testkit/    # Fixture MCP servers (both eras, both transports, evil behaviours), golden traces, helpers
├── ui/                # Vite + Svelte 5 + TS + Tailwind SPA → ui/dist (embedded by ac-api)
├── fuzz/              # cargo-fuzz targets
├── xtask/             # build-ui, gen-ts, release helpers, audit runner
├── examples/          # policies + bench suites for reference servers
├── packaging/         # npm shim + platform packages, Dockerfile, Homebrew/scoop/winget templates, GitHub Action
├── docs/              # architecture, policy-reference, lockfile-spec, threat-model, ADRs
└── .github/workflows/ # ci.yml, release.yml, fuzz-nightly.yml, audit.yml
```

```
ac-proto ◄── ac-engine ◄── ac-proxy ◄── ac-bench
    ▲            ▲  ▲           ▲            ▲
    │            │  └── ac-store (implements engine::TelemetrySink)
    │            │          ▲   │            │
    └────────────┴── ac-api ┘   └──── ac-cli ┘   (ac-cli depends on everything)
ac-testkit: dev-dependency of all crates (depends on ac-proto only)
```

Each directory `crates/ac-<x>` is published as package `aircurtain-<x>` (unique on crates.io) with library name `ac_<x>`, so code reads `use ac_engine::Pipeline`. The `aircurtain` package (from `ac-cli`) builds the `aircurtain` binary plus the small `ac` launcher.

---

## 7. Main types and functions (per crate)

> These are signatures in spirit: trimmed, and lifetimes elided where obvious. Their purpose is to fix responsibilities and seams before coding starts.

### 7.1 `ac-proto`: wire model (pure, fuzzable)

```rust
pub enum RpcId { Num(i64), Str(Arc<str>) }                 // MCP forbids null ids
pub enum Direction { HostToServer, ServerToHost }
pub enum Kind { Request, Notification, Response, ErrorResponse, Batch, Invalid(InvalidReason) } // Invalid keeps the raw id so the floor can answer -32600

pub enum Method {                                          // both eras + Other
    Initialize, Initialized, ServerDiscover, Ping, LoggingSetLevel, CompletionComplete,
    ToolsList, ToolsCall, PromptsList, PromptsGet,
    ResourcesList, ResourcesRead, ResourceTemplatesList, ResourcesSubscribe, ResourcesUnsubscribe,
    SubscriptionsListen,
    SamplingCreateMessage, ElicitationCreate, RootsList,   // legacy requests / MRTR ask kinds
    Cancelled, Progress, Message, ToolsListChanged, PromptsListChanged, ResourcesListChanged,
    ResourcesUpdated, RootsListChanged, ElicitationComplete, SubscriptionsAcknowledged,
    Tasks(TaskMethod), Other(Arc<str>),
}

pub enum ProtocolVersion { V2024_11_05, V2025_03_26, V2025_06_18, V2025_11_25, V2026_07_28, Unknown(Arc<str>) }
pub enum Era { Unknown, Probing, Legacy(ProtocolVersion), Modern(ProtocolVersion) }

pub struct Frame {
    raw: Bytes,              // exact bytes received; forwarded verbatim if !dirty
    value: serde_json::Value,// strict-parsed once (dup keys rejected)
    head: Head,              // kind, id, method — extracted once
    dir: Direction,
    meta: FrameMeta,         // seq, received_at, transport, http headers (if any)
    dirty: bool,
}
impl Frame {
    pub fn decode(raw: Bytes, dir: Direction, meta: FrameMeta, lim: &Limits) -> Result<Frame, FrameError>;
    pub fn with_body(&self, v: Value) -> Frame;            // mutation → new frame, dirty = true
    pub fn encode(&self) -> Bytes;                         // raw if clean, else serde_json::to_vec
    pub fn kind(&self) -> Kind; pub fn id(&self) -> Option<&RpcId>; pub fn method(&self) -> Option<&Method>;
    pub fn params(&self) -> Option<&Value>; pub fn result(&self) -> Option<&Value>;
}

pub mod strict_json { pub fn parse(b: &[u8], lim: &Limits) -> Result<Value, StrictError>; } // dup keys, depth, utf-8, size
pub struct NdjsonCodec { max_len: usize }      // tokio_util Decoder/Encoder; tolerates \r\n; rejects embedded newlines on encode
pub struct SseDecoder { max_event: usize }     // text/event-stream → Vec<SseEvent>; ignores ':' comments
pub mod headers {                              // MCP-Protocol-Version, Mcp-Method, Mcp-Name, Mcp-Param-*, Mcp-Session-Id
    pub fn encode_value(s: &str) -> HeaderValue;            // =?base64?…?= sentinel rules
    pub fn decode_value(h: &HeaderValue) -> Result<String, HeaderError>;
    pub fn mirrored_params(input_schema: &Value) -> Result<Vec<(JsonPointer, HeaderName)>, XMcpHeaderError>;
}
pub mod meta { pub fn protocol_version(params: &Value) -> Option<ProtocolVersion>; pub fn client_caps(params: &Value) -> Option<&Value>; /* …io.modelcontextprotocol/* keys */ }
pub mod errors { pub fn error_response(id: &RpcId, code: i32, msg: &str, data: Option<Value>) -> Value; pub fn tool_error_result(msg: &str) -> Value; }

/// Era-normalized view used by the engine (§8.3)
pub enum Event<'f> {
    ClientRequest(ClientRequest<'f>),
    ServerResult(ServerResult<'f>),          // includes MRTR InputRequiredResult
    ServerRequest(ServerAsk<'f>),            // legacy JSON-RPC request OR one MRTR inputRequests entry
    ClientResponse(ClientAnswer<'f>),        // legacy JSON-RPC response OR one inputResponses entry
    Notification(Notification<'f>),
}
```

### 7.2 `ac-engine`: the filtering platform

```rust
pub enum Stage { FloorPre, Policy, FloorPost, Callout }
pub enum Hook { ClientRequest, ServerResult, ServerRequest, ClientResponse, Notification }
pub struct Interest { pub hooks: HookSet, pub methods: MethodFilter, pub tools: Option<GlobSet> }

pub trait Interceptor: Send + Sync + 'static {           // sync on purpose: async work goes through Verdict::Hold
    fn name(&self) -> &'static str;
    fn stage(&self) -> Stage;
    fn interest(&self) -> Interest;
    fn on_client_request (&self, cx: &mut FrameCtx, ev: &ClientRequest)  -> Verdict { Verdict::Allow }
    fn on_server_result  (&self, cx: &mut FrameCtx, ev: &ServerResult)   -> Verdict { Verdict::Allow }
    fn on_server_request (&self, cx: &mut FrameCtx, ev: &ServerAsk)      -> Verdict { Verdict::Allow }
    fn on_client_response(&self, cx: &mut FrameCtx, ev: &ClientAnswer)   -> Verdict { Verdict::Allow }
    fn on_notification   (&self, cx: &mut FrameCtx, ev: &Notification)   -> Verdict { Verdict::Allow }
}

pub enum Verdict {
    Allow,
    Mutate(Value),           // replace body; later stages see it; FloorPost re-validates
    Deny(Deny),              // short-circuit → synthesized error to sender (notifications: dropped)
    Respond(Value),          // short-circuit → answer sender with this result (mocks)
    Hold(Hold),              // defer: local UI approval (v1); webhook / async scanner (v2)
}
pub struct Hold { pub id: HoldId, pub rx: oneshot::Receiver<Verdict>, pub timeout: Duration, pub on_timeout: Box<Verdict>, pub reason: HoldReason }
pub struct Deny { pub code: AcCode, pub message: String, pub rule: RuleId, pub style: DenyStyle } // ToolError | RpcError

pub struct FrameCtx {                       // owns Arc snapshots (not borrows) so a held frame can be parked across .await
    pub session: Arc<SessionView>,          // id, name, era, client/server info, transport kind, origin, policy_mode, inflight
    pub policy: Arc<CompiledPolicy>,        // snapshot pinned for the whole frame
    pub lock: Arc<LockSnapshot>,
    pub catalog: CatalogHandle,             // upstream truth + virtual (host) view + freshness
    pub correlated: Option<PendingRequest>, // for responses: method, tool, args digest, started_at
    pub headers: Option<HeaderMap>,
    pub tags: TagSet,                       // e.g. UNTRUSTED_OUTPUT, set by policy, read by callouts
    pub findings: Vec<Finding>,
    pub refresh: Option<RefreshHandle>,     // cold-start catalog refresh (§8.9)
}
pub struct Finding { pub layer: Layer, pub rule: RuleId, pub severity: Severity, pub action: Action, pub message: String, pub detail: Option<Value> }

pub struct Pipeline { stages: [Vec<Arc<dyn Interceptor>>; 4], index: InterestIndex, limits: Limits }
impl Pipeline {
    pub fn builder() -> PipelineBuilder;                                  // .add(..).sink(..).build()
    pub fn run(&self, cx: FrameCtx, frame: Frame, corr: &dyn Correlation) -> Step; // sync fast path
}
pub enum Step { Done(Outcome), Parked(Parked) }  // Parked::resume(pipeline).await -> Outcome; other frames keep flowing meanwhile
pub enum Outcome { Forward(Frame), Reply(Frame), Drop }
pub trait TelemetrySink: Send + Sync { fn emit(&self, ev: TraceEvent); }   // must never block (try_send)
pub struct TraceEvent { pub session: SessionId, pub seq: u64, pub dir: Direction, pub raw: Bytes, pub final_: Option<Bytes>, pub status: FrameStatus, pub findings: Vec<Finding>, pub latency: Option<Duration>, pub origin: Origin, /*…*/ }
```

| Module | Type | Responsibility | Key functions |
|---|---|---|---|
| `catalog` | `UpstreamCatalog`, `VirtualCatalog`, `CatalogStore`, `CatalogRefresher` | Upstream truth (verified items) and the host view (filtered, rewritten). Keyed by server, and also by session in the legacy era. Freshness: `Cold → Fresh(until) → Stale` (§8.9). | `apply_list(kind, items) -> ListDiff`, `virtualize(&CompiledPolicy) -> VirtualCatalog`, `is_callable(tool) -> Callable::{Yes, No, Unknown}`, `mark_stale()`, `CatalogRefresher::ensure_fresh(meta) -> Result<CatalogView>` (single-flight) |
| `lock` | `LockFile`, `ServerLock`, `ItemLock`, `LockStore` | Read and write `mcp.lock.json`; canonical hashing; diffs | `canonical_hash(kind, &Value) -> ItemLock`, `verify(kind, items) -> Vec<LockResult>`, `diff(old, new) -> LockDiff`, `write_atomic()` |
| `floor` | `FrameGuard`, `InflightGuard`, `CallTargetGuard`, `LockVerifier`, `UnicodeGuard`, `EgressGuard`, `HeaderGuard`, `HeaderSync`, `ResponseCorrelation` | Sublayer 1 (§9.1) | One `Interceptor` impl each |
| `policy` | `PolicyDoc` (serde), `CompiledPolicy`, `PolicyStore`, `CelRule`, `ParamLock`, `ToolAccess`, `CatalogVirtualizer`, `CapabilityFilter`, `ServerAskPolicy`, `RootsFilter`, `HoldRules` | Sublayer 2 (§9.3) | `PolicyStore::load(path) -> Result<CompiledPolicy, PolicyErrors>` (with line numbers), `watch()`, `explain(tool, args) -> Explanation` |
| `policy::cel_ext` | — | Custom CEL functions | `glob`, `sql_read_only`, `path_within`, `url_host`, `is_public_host`, `json_size` |
| `callouts` | `TelemetryTap`, `SanitizerCallout`, `ChaosCallout`, `MockCallout`, `HoldCallout` | Callouts (§9.5, §11.1) | `Sanitizer::scan(&mut Value, &Detectors) -> Vec<Finding>`, `MockStore::match_(req)`, `ApprovalBroker::request(hold) -> Hold` |
| shared modules | `fsutil`, `secrets`, `unicode`, `netclass`, `pathnorm` | Atomic file writes with the Windows retry; secret patterns (store redactor + sanitizer); invisible/confusable Unicode; SSRF host classes; Windows-aware path normalization | `atomic_write`, `backup`, `secrets::find`, `strip_invisible`, `skeleton`, `classify_host`, `normalize`, `path_within` |

### 7.3 `ac-proxy`: sessions and transports

| Type | Responsibility | Key functions |
|---|---|---|
| `Session` (actor) | One downstream connection: runs the pipeline, routes frames, owns the mux, era detection and holds | `spawn(cfg, down, up, deps) -> SessionHandle`, `run() -> SessionExit`, `on_down(Frame)`, `on_up(Frame)`, `on_control(ControlCmd)` |
| `EraDetector` | Tracks the era and version per connection (§8.2) | `observe(&Frame) -> EraChange`, `era()` |
| `IdMux` | Host ids pass through; synthetic ids are namespaced; correlation; duplicate and unsolicited detection | `register_host(id, summary) -> Result<(), MuxError>`, `register_synthetic(summary, reply_tx) -> RpcId`, `route_response(&RpcId) -> Route`, `register_server_ask(..)`, `progress_route(token)` |
| `DownLink` / `UpLink` | Enum dispatch over transports: `Stdio`, `Http` | `recv() -> Option<Inbound>`, `send(Outbound)`, `cancel(&RpcId)` |
| `StdioDown` | Our stdin and stdout (single writer) | `new(limits)`, `StdoutWriter::run()` |
| `StdioUp` + `ProcessTree` | Spawn the server (Job Object or process group), pump stderr, graceful shutdown | `ProcessTree::spawn(&CommandSpec)`, `shutdown(grace) -> ExitStatus` (close stdin → wait → terminate tree) |
| `HttpUp` | Streamable HTTP client in both eras: JSON vs SSE replies, legacy session id plus GET stream, modern `subscriptions/listen`, header mirroring, static auth headers. **Auto-redirects disabled** (`redirect::Policy::none()`). | `post(Frame) -> ReplyStream`, `listen()`, `cancel(id)` (modern: abort the stream; legacy: POST `notifications/cancelled`) |
| `HttpDown` | Streamable HTTP server: POST, plus GET/DELETE for legacy; Origin/Host validation; per-request reply routing | `router(state) -> axum::Router` |
| `Bridge` | Cross-binding semantics: cancellation mapping, header synthesis, `x-mcp-header` validity filter when we are the HTTP client | `map_cancel(..)`, `synthesize_headers(&Frame, &Catalog)` |
| `ReplayService` | Edit & replay: **live** (through the mux, on the shared connection) or **sandbox** (fresh upstream instance) | `replay_live(session, req) -> SyntheticHandle`, `replay_sandbox(spec, req, client_caps) -> Frame` |
| `ControlEndpoint` | Per-process local API used by the hub | `serve(token) -> SocketAddr` with `ControlCmd::{Replay, Decide, Mock, Shutdown}` |
| `Supervisor` | Signals (Ctrl+C, Windows console close), exit-code propagation, crash policy | `run(sessions) -> ExitCode` |

Every outbound `reqwest::Client` (`HttpUp`, and the LLM providers in `ac-bench`) is built with **`redirect::Policy::none()`** (§8.6).

### 7.4 `ac-store`

| Type | Responsibility | Key functions |
|---|---|---|
| `Store` | Opens the DB, runs migrations, holds the read pool | `open(path, opts)`, `sessions(q)`, `frames(q: FrameQuery) -> Page<FrameRow>`, `frame(id) -> FrameDetail`, `catalog_history(server)`, `bench_runs(q)` |
| `StoreWriter` / `StoreWriterHandle` | Dedicated thread with batched transactions; implements `TelemetrySink` with `try_send` and a dropped counter | `spawn(path) -> StoreWriterHandle`, `emit(TraceEvent)`, `dropped() -> u64` |
| `DbTail` | Cross-process live feed by rowid cursor | `poll(since_rowid, limit) -> Vec<TraceEvent>` |
| `Retention` | Size- and age-based pruning, incremental vacuum | `enforce(max_bytes, max_age)` |
| `Redactor` | Strips secrets **before** persistence: header denylist, secret-looking keys and values | `redact(&mut Value)`, `redact_headers(&mut HeaderMap)` |

### 7.5 `ac-bench`

| Type | Responsibility | Key functions |
|---|---|---|
| `Suite` | `bench.yaml` model plus validation | `load(path) -> Result<Suite, SuiteErrors>` |
| `ChaosRunner` | Server-directed fault trials through the real pipeline | `run(&Suite, RunOpts) -> RunReport` |
| `FaultPlan` | Deterministic fault selection per trial | `for_trial(case, attempt) -> TrialFaults` (ChaCha8 seeded by `hash(seed, case, attempt)`) |
| `ArgFuzzer` | Schema-aware argument mutations | `mutate(&schema, &args, rng) -> (Value, Mutation)` |
| `LlmRunner<P: LlmProvider>` | Single-turn routing pass^k | `run(&Suite, RunOpts) -> RunReport` |
| `LlmProvider` (trait) → `AnthropicProvider`, `OpenAiCompatProvider` | Provider adapters (raw HTTP via reqwest) | `route(&RouteRequest) -> Result<RouteResponse, ProviderError>` |
| `Assertion` (trait) + built-ins | `no_error`, `is_error`, `output_schema_valid`, `cel`, `latency_ms`, `deterministic`, `healthy_after`, `no_late_messages`, `tool`, `args_*`, `forbid_tools` | `check(&TrialObservation) -> AssertResult` |
| `Scorer` | pass@k, pass^k, latency percentiles | `pass_at_k(n,c,k)`, `pass_hat_k(n,c,k)`, `summarize(trials) -> CaseScore` |
| `Linter` + `LintRule` (trait) | Schema, bloat and security lint (§11.4) | `lint(&UpstreamCatalog, &LintCtx) -> Vec<LintFinding>` |
| `TokenEstimator` (trait) → `Heuristic`, `AnthropicCountTokens` | Token tax of a `tools/list` | `estimate(&Value) -> TokenCount` |
| `Reporter` (trait) → `Text`, `Json`, `JUnit`, `Sarif`, `Markdown`, `GithubAnnotations` | CI output | `write(&RunReport, &mut dyn Write)` |
| `Gate` | Thresholds → exit code | `evaluate(&RunReport, &Gates) -> GateResult` |

### 7.6 `ac-api` (UI hub)

| Type | Responsibility |
|---|---|
| `UiServer::serve(cfg, state)` | axum app: `/api/v1/*`, `/api/v1/stream` (WebSocket), static SPA |
| `AppState` | `Store`, `EventSources` (in-process broadcast + `DbTail`), `ControlClient`, `PolicyFiles`, token |
| `HostOriginGuard` (from `ac_proxy::http::guard`, shared with `HttpDown`), `TokenAuth`, `SecurityHeaders` (tower layers) | DNS-rebinding, CSRF and clickjacking defenses (§9.6) |
| `WsHub` | Per-client filtered streams with a resume cursor (`?since=seq`) |
| `PolicyWriter` | UI edits → minimal text patch of YAML (comments preserved) → diff preview → atomic write with compare-and-swap on file hash (§9.3.4) |
| `LockWriter` | Pin / pin-all / unpin → rewrites `mcp.lock.json` deterministically |
| DTOs (`#[derive(TS)]`) | Generated TypeScript types for the SPA |

### 7.7 `ac-cli`

| Type | Responsibility |
|---|---|
| `Cli` / `Command` (clap) | `wrap`, `proxy`, `inspect`, `install`, `uninstall`, `lock`, `policy`, `lint`, `bench`, `audit`, `replay`, `approve`/`deny`, `export`, `init`, `doctor` (§14) |
| `HostAdapter` (trait) → `ClaudeDesktop`, `ClaudeCode`, `Cursor`, `VsCode`, `Codex` | Locate, read, wrap/unwrap and write host configs with format-preserving editors (§14.1). Key functions: `locate(scope) -> Vec<ConfigFile>`, `entries(&Doc) -> Vec<ServerEntry>`, `wrap(&ServerEntry, &WrapOpts) -> EntryEdit`, `unwrap(&ServerEntry) -> Option<EntryEdit>`, `apply(&mut Doc, &[EntryEdit])` |
| `PolicyLocator` | Resolves the operating mode at startup: dev, policy or locked (§9.3.0) |
| `Wiring` | Builds store → pipeline → session → hub for each mode |
| `ExitCode` | 0 ok · 1 gate/lock failure · 2 usage/config error · 3 upstream failure · 4 internal error |

### 7.8 `ac-testkit`
- `ac-fixture` binary: one MCP server that speaks **legacy or modern**, over **stdio or HTTP**, with switchable behaviours: `echo`, `rugpull-after=N`, `invisible-unicode-desc`, `tool-shadowing-desc`, `list-changed-storm`, `oversize=BYTES`, `malformed-json`, `duplicate-response`, `unsolicited-response`, `sampling-abuse`, `elicitation-url-phish`, `slow-drip`, `crash-on=TOOL`, `header-mismatch`, `dup-keys`, `redirect=STATUS` (HTTP only).
- `ScriptedHost`: drives a proxy from tests (both eras).
- Golden traces recorded from real servers in Phase 0 (`testkit/golden/*.jsonl`).

---

## 8. Protocol engine details

### 8.1 Framing
- **stdio:** NDJSON. Decode with a `max_len` cap (default 16 MiB) and tolerate a trailing `\r`. An oversize line is discarded up to the next `\n`; we answer with an error if it was a request, and record a finding. Encoding never emits embedded newlines (serde_json output has none).
- **HTTP:** one JSON-RPC message per POST. Replies are either `application/json` or `text/event-stream`. Each SSE event is one message and therefore **one inspection unit**: whole streams are never buffered (the Envoy lesson). Keep-alive comments (`:`) are relayed. `X-Accel-Buffering: no` is set on SSE we originate.
- **Batches** (JSON arrays; only 2025-03-26 allowed them): split them, inspect each element, and return per-element results. In any other negotiated version, reject with `-32600`.

### 8.2 Era detection (per connection)

```mermaid
stateDiagram-v2
    [*] --> Unknown
    Unknown --> Probing: host sends server/discover
    Unknown --> LegacyInit: host sends initialize
    Unknown --> Modern: request carries _meta protocolVersion 2026 or later
    Probing --> Modern: DiscoverResult, or a recognized modern error
    Probing --> LegacyInit: other error or no answer, then host sends initialize
    LegacyInit --> Legacy: initialize result negotiates the version
    Legacy --> Closed: EOF or child exit
    Modern --> Closed: EOF or child exit
```

- HTTP signals: `MCP-Protocol-Version` header, `_meta` version, `Mcp-Session-Id` presence (legacy), and the 2026 era on POST headers (`Mcp-Method`).
- An unknown version is **refused** under `--locked`. In dev it passes through with a finding, and only the floor plus method-agnostic guards apply.

### 8.3 Logical event normalization

| Wire shape | Era | Normalized event(s) |
|---|---|---|
| Host request | both | `ClientRequest` |
| Server result for a host request | both | `ServerResult` (`resultType` read; absent means `complete`) |
| `InputRequiredResult` with `inputRequests{k: ask}` | modern | `ServerResult` **plus** one `ServerRequest` per entry (`via: Mrtr { parent_id, key }`) |
| Server JSON-RPC request (sampling/elicitation/roots) | legacy | `ServerRequest` (`via: Legacy { id }`) |
| Host retry carrying `inputResponses{k: answer}` + `requestState` | modern | `ClientRequest` **plus** one `ClientResponse` per entry (`via: Mrtr { retry_id, key }`) |
| Host JSON-RPC response to a server request | legacy | `ClientResponse` |
| Notifications | both | `Notification` (modern `subscriptionId` is kept for routing) |

Deny semantics for asks:
- **Legacy:** answer the server with a JSON-RPC error. The host never sees the ask.
- **Modern:** strip the entry from `inputRequests`. If nothing remains and there is no `requestState`, replace the result with a tool error or RPC error toward the host.
- **Belt and braces:** the `CapabilityFilter` removes `sampling`/`elicitation`/`roots` from the client capabilities, in `initialize` params (legacy) or each request's `_meta` (modern). A compliant server then never asks.

**MRTR integrity (defense in depth):** the proxy remembers the asks it relayed for each original request (`method`, `name`, args digest, keys, `requestState` hash, TTL). On the retry it checks that the method and name match, that the `inputResponses` keys are a subset of the issued keys, and that `requestState` is the exact echo. `requestState` itself is **never** modified, as the spec requires.

### 8.4 ID-remapping multiplexer

- **Host ids pass through untouched.** Remapping them would also require rewriting `notifications/cancelled.requestId` and progress correlation.
- **Synthetic requests** (replay, proactive re-verify, health probes) use string ids `"ac~{salt:08x}~{n}"`, with a per-process random salt. They are checked against in-flight host ids before use.
- `route_response(id)` returns `Host(pending)`, `Synthetic(reply_tx)` or `Unsolicited`. **Synthetic responses go only to the UI or the caller, never to stdout.** Unsolicited and duplicate responses are dropped and recorded as findings.
- Progress tokens we mint (`ac~…`) route `notifications/progress` to the UI only.
- A host reusing an **in-flight** id is denied with `-32600` (MCP forbids reuse within a session).
- Live replay of lifecycle methods (`initialize`, `notifications/initialized`) is blocked. The UI offers **sandbox replay** instead: a fresh upstream instance that the proxy initializes itself (legacy) or that needs nothing (modern).
  - A sandbox replay runs in the live session's process, through its pipeline, policy snapshot, lockfile and approval broker, and under the live session's id: a `hold:` rule parks it as a hold of that session, which `aircurtain approve` and the UI resolve through the session's control endpoint (2026-12-05, review fix).
- Modern era over HTTP: replay is simply a new POST with no shared state, so collision handling isn't needed.

### 8.5 Cancellation, progress, timeouts, crashes

| Situation | Behaviour |
|---|---|
| Host `notifications/cancelled` (stdio), request in flight upstream | Forward (stdio upstream), or abort the HTTP response stream (modern HTTP upstream), or POST the notification (legacy HTTP upstream) |
| Host closes its HTTP response stream | **Modern:** this is cancellation, so propagate it upstream (send `notifications/cancelled` to a stdio child, or close the upstream stream). **Legacy:** not a cancellation; close the upstream stream quietly. |
| Cancel of a **held** request | Resolve the hold as cancelled and never forward. No response is needed. |
| A response arrives after cancel | Forward it (the host ignores it), except for held or synthetic requests. Record a `late_message` finding in the modern era, where the spec says MUST NOT. |
| Held request keeps the host waiting | If the host supplied a `progressToken`, emit `notifications/progress` ("awaiting approval") periodically, which resets progress-aware client timeouts. |
| Optional `--upstream-timeout` | Answer the host with a `-32013` error and send a cancel upstream |
| Child crashes | **Legacy:** fail every in-flight request, exit with the child's code, and let the host re-initialize. **Modern:** optional `--restart` (stateless) fails in-flight requests and respawns; listen streams are re-established by the host. |
| Host stdin EOF | Close child stdin → wait for the grace period (default 3 s) → terminate the process tree → flush the store → exit |

### 8.6 HTTP header mirroring (modern era)
- **Inbound (HttpDown):** validate `MCP-Protocol-Version` against `_meta`, `Mcp-Method` against `method`, `Mcp-Name` against `params.name`/`params.uri`, and each `Mcp-Param-*` against the body at the `x-mcp-header` path. Decode Base64 sentinels first and compare integers numerically. A mismatch gets **400 + `-32020`**. Policy always reads the body.
- **After any mutation** (parameter lock, rename), `HeaderSync` recomputes `Mcp-Name` and every `Mcp-Param-*` from the **final body** and the **upstream** schema. A locked hidden parameter that has `x-mcp-header` gets a header the host never sent. This closes the "proxy locked the body but a lax server used the header" bypass.
- **stdio→HTTP bridge:** the proxy *is* the HTTP client, so it synthesizes all headers. As the spec requires of HTTP clients, it excludes tools with invalid `x-mcp-header` annotations from `tools/list`, with a warning finding.
- Unknown `Mcp-Param-*` headers are forwarded untouched, as the spec requires of intermediaries.
- **No redirects upstream.** Every outbound `reqwest::Client` (HttpUp, and the bench LLM providers) is built with `reqwest::redirect::Policy::none()`.
  - reqwest strips only well-known sensitive headers on cross-host redirects, not custom ones like `X-API-Key` or `Mcp-Param-*`, and a 307/308 re-sends the body.
  - A followed redirect could therefore leak credentials or tool arguments to another host, or bounce into a private address (an SSRF pivot).
  - A 3xx from an MCP endpoint is surfaced as an upstream error (`-32014`, message names the status and `Location`). The user fixes the URL in the config. The response is never re-sent automatically.

### 8.7 Windows 10/11 first: process lifecycle and platform specifics

Windows is the primary platform. It is the reference machine for the performance budgets and the release-blocking CI and manual-test target. macOS and Linux follow the same code paths where possible.

**Spawning upstream servers**
- Spawn through `process-wrap`. **Windows:** a Job Object with `KILL_ON_JOB_CLOSE`, so `npx → node → server` grandchildren die even if aircurtain itself is killed with `TerminateProcess` (no handler runs then).
- Set **`CREATE_NO_WINDOW`**, so GUI hosts such as Claude Desktop don't flash a console window for every server.
- **Unix (second priority):** a new process group, with `PR_SET_PDEATHSIG` on Linux. Shutdown sends SIGTERM to the group and escalates to SIGKILL.
- **Direct Node invocation is the default for npm `.cmd`/`.bat` shims.** Rust's std hardening against BatBadBut (CVE-2024-24576) rejects arguments it can't safely escape for `cmd.exe`, so complex JSON or URL arguments to `npx.cmd` fail with `InvalidInput` (EINVAL). `CommandResolver` therefore:
  1. resolves the command with `which` + PATHEXT;
  2. if it's an npm cmd-shim (`npx.cmd`, `pnpm.cmd`, a global `mcp-server-*.cmd`), parses the shim to find its target script (for example `node_modules\npm\bin\npx-cli.js` next to `node.exe`) and spawns **`node.exe <script> <args…>`** directly, so `cmd.exe` is never involved;
  3. falls back to the `.cmd` itself only when there are no arguments, or all arguments are trivially safe;
  4. otherwise fails with a clear error that `ac doctor` explains.
- Native executables (`uvx.exe`, `docker.exe`, `python.exe`, Go/Rust server binaries) spawn as they are.
- Inherit the environment, plus the `env` from the host config. Never log environment values.
- Handle Ctrl+C, Ctrl+Break and console-close events. Exit codes mirror the child's.

**Files**
- Every write we own (`PolicyWriter`, `LockWriter`, host-config `install`/`uninstall`, `hub.json`) goes through `tempfile::NamedTempFile` in the same directory, then `persist()` for an atomic replace.
- Windows file watchers, VS Code and Windows Defender briefly lock files while reading them (os error 32, `ERROR_SHARING_VIOLATION`). So `persist()` is wrapped in a **retry loop: up to 5 attempts with 10–30 ms jittered backoff**. Only after that does the operation fail, and it fails with a readable message.
- `notify` watches the **parent directory**, because editors save by rename.
- Canonical paths go through `dunce` (no `\\?\` prefixes in the UI or in comparisons). Long paths are supported.

**Network and data**
- The UI port falls back when the port is taken or inside an excluded range (§4.6).
- The DB must be on a local drive, because WAL needs shared memory; `doctor` checks this.
- Data lives in `%LOCALAPPDATA%\aircurtain\` (DB, `hub.json`, logs). Nothing goes in the registry.

**Path allowlists**
- On Windows, path allowlist matching is case-insensitive and normalizes `\` and `/`.
- It rejects UNC (`\\server\share`), device paths (`\\?\`, `\\.\`), drive-relative paths (`C:foo`), alternate data streams (`file:stream`, `::$DATA`) and reserved names (`CON`, `NUL`…).

### 8.8 Error mapping

| Code | Name | When |
|---|---|---|
| `-32600` | Invalid Request | Duplicate in-flight id, batch outside 2025-03-26, malformed envelope |
| `-32700` | Parse error | Strict parse failure (duplicate keys, bad UTF-8, too deep) |
| `-32010` | `AC_POLICY_DENIED` | Policy-stage deny |
| `-32011` | `AC_LOCK_VIOLATION` | Call to a rug-pulled, unpinned or hidden item |
| `-32012` | `AC_FRAME_LIMIT` | Size, depth or in-flight cap exceeded |
| `-32013` | `AC_TIMEOUT` | Hold timeout or `--upstream-timeout` |
| `-32014` | `AC_UPSTREAM_UNAVAILABLE` | Child died or HTTP connect failure |
| `-32015` | `AC_EGRESS_BLOCKED` | Blocked URL or path outside its allowlist |
| `-32020` | HeaderMismatch (spec) | Header/body mismatch on HTTP downstream |

`data` always carries `{ "aircurtain": { "rule": "...", "layer": "...", "finding": "<ulid>" } }`.
**`tools/call` denials default to `deny_style: tool_error`:** a `CallToolResult` with `isError: true` and a readable message ("Blocked by policy read-only-sql: only read-only SQL is allowed"), so the LLM can self-correct. All other methods get RPC errors.

### 8.9 Catalog freshness and cold start (fixes the CallTargetGuard cold-start bug)

**The bug this prevents:**
- Hosts may cache `tools/list`. In the modern era they're encouraged to, via `ttlMs` and `cacheScope`, and some legacy clients do too.
- So a host can send `tools/call` to a freshly spawned (or restarted) aircurtain **before** it sends any `tools/list`.
- An empty in-memory `VirtualCatalog` would then reject valid calls with `-32011`.

**Rule: `Unknown` is never treated as `No`.**
- `CallTargetGuard` asks `catalog.is_callable(name)`. That returns `Yes`, `No`, or `Unknown` when the catalog is `Cold` or `Stale`.
- On `Unknown`, the guard parks the request; this is an internal hold, invisible to the policy. It then calls `CatalogRefresher::ensure_fresh()`.

**What `ensure_fresh()` does:**
1. Issues a **synthetic `tools/list` through the `IdMux`** (`ac~` ids), following every pagination cursor; also `prompts/list` / `resources/list` when the parked request needs them.
   - In the modern era the synthetic request carries the triggering request's `_meta` (protocol version, client info, and the *already filtered* client capabilities).
   - In the legacy era it's sent only after `initialize` has completed. A call before `initialize` is a protocol violation and is denied by the floor.
2. Runs the normal path on the result: LockVerifier → CatalogVirtualizer → CatalogCommit, so rug-pull checks and parameter-lock schema resolution happen exactly as for a host-initiated list.
3. Marks the catalog `Fresh(until)`, where `until` = now + the upstream `ttlMs`, capped by `catalog.max_age` (default 5 min).
4. Resumes the parked request, which is now evaluated against a real catalog.

**Single-flight and failure:**
- Concurrent cold calls share one refresh (`tokio::sync` single-flight), so a burst triggers exactly one synthetic list.
- If the refresh fails or times out (default 10 s), the call is denied with `-32014` (upstream unavailable). That is fail closed, with a clear message, rather than a misleading lock violation.

**Why it isn't hydrated from `mcp.lock.json` or `catalog_snapshots`:**
- The lockfile holds only hashes. A snapshot proves what was approved *earlier*, not what the server serves *now*, and that gap is exactly the rug-pull window.
- Parameter locking also needs the current schema (property paths, `x-mcp-header` mappings).
- So authorization always comes from a fresh, verified upstream list. Snapshots are used only to render the UI immediately while the refresh runs.

**Cost and staleness triggers:**
- Cost: one extra list round trip on the first call after a cold start or expiry. It's excluded from the "spawn → first frame" budget and shown in the UI as a `catalog_refresh` event.
- `notifications/*/list_changed`, a `subscriptions/listen` change notification, or `ttlMs` expiry move the catalog to `Stale`. The next call or list refreshes it (§9.2).

---

## 9. Security design

### 9.1 Sublayer 1: the immutable floor

| Guard | Stage | What it does | Default | YAML may | CLI may loosen |
|---|---|---|---|---|---|
| FrameGuard | Pre | Size cap, strict parse (duplicate keys, UTF-8, depth ≤ 128), JSON-RPC shape | 16 MiB | lower | `--max-frame-bytes` (≤ 64 MiB) |
| InflightGuard | Pre | In-flight cap per session; duplicate in-flight ids | 256 | lower | `--max-inflight` |
| ResponseCorrelation | Pre | Drops unsolicited/duplicate responses and answers to unknown asks | on | — | never |
| LockVerifier | Pre | Verifies every list/discover item against `mcp.lock.json` (§9.2) | hide + block on mismatch | `block_all` | `--unsafe-ignore-lock` (loud, recorded) |
| UnicodeGuard | Pre | Tag chars U+E0000–E007F, zero-width, bidi overrides, confusable tool names in descriptions, titles, instructions and names | block tags, strip zero-width/bidi | stricter | never |
| CallTargetGuard | Pre | `tools/call`, `prompts/get` and `resources/read` must target items in the **verified virtual catalog**, so a hidden tool can't be called by name | on | — | never |
| HeaderGuard | Pre | Header/body consistency (§8.6) | on | — | never |
| EgressGuard | Post | SSRF on URL-like args (schema `format: uri` or a parsed value): loopback, private, link-local and metadata IPs (`169.254.169.254`, `fd00:ec2::254`), decimal/octal/hex IP forms, IPv4-mapped IPv6, `localhost`/`*.localhost`, `0.0.0.0`. Enforce path allowlists for parameters with `allowed_paths`. Optional `resolve: true` (with a TOCTOU caveat). | on | add CIDRs/hosts | `--allow-private-net CIDR` |
| HeaderSync | Post | Recomputes mirrored headers after mutation | on | — | never |
| Evaluation budget | all | CEL deadline per rule (default 2 ms), pipeline budget, `catch_unwind` | fail closed | lower | — |

Floor configuration comes from binary defaults plus CLI flags. YAML's `floor:` block is validated to only tighten. Every `--unsafe-*` flag prints a red warning at startup and is stored on the session row.

### 9.2 `mcp.lock.json` (schema pinning, TOFU)

```json
{
  "lockfileVersion": 1,
  "generatedBy": "aircurtain 0.1.0",
  "hashing": { "algorithm": "sha256", "canonicalization": "RFC8785", "exclude": ["_meta"] },
  "servers": {
    "postgres": {
      "source": { "command": ["npx", "-y", "@modelcontextprotocol/server-postgres@0.6.2"] },
      "serverInfo": { "name": "example-servers/postgres", "version": "0.6.2" },
      "instructions": "9f2c…",
      "tools": {
        "query": {
          "sha256": "3b1e…",
          "fields": { "title": null, "description": "a41d…", "inputSchema": "77c0…", "outputSchema": null, "annotations": "0c9a…", "icons": null }
        }
      },
      "prompts": {}, "resources": {}, "resourceTemplates": {}
    }
  }
}
```

- `sha256 = SHA-256(JCS(item minus excluded keys))`. Per-field hashes make diffs precise ("description changed") without storing full definitions. Full snapshots live in SQLite (`catalog_snapshots`) for the UI diff view.
- Output is written with sorted keys and stable formatting, so git diffs stay minimal and **lockfile changes stay reviewable in PRs** (that review is the trust anchor).
- **Pinned:** tools, prompts, resources (static), resource templates, server `instructions` (from `initialize` or `server/discover`), and the `serverInfo` version as a warning (a changed version means the supply chain changed).
- **Verification results:**
  - `match` → allow.
  - `mismatch` → hide the item, block calls, and raise a **critical** finding and a UI banner (or deny the whole list under `block_all`).
  - `new` → shown in the UI as *pending pin* (TOFU). Visibility follows the operating mode (§9.3.0): hidden in policy mode until it's allowed, hidden under `--locked` until it's both pinned and allowed, visible in dev mode.
  - `removed` → info.
- **Every path is verified:** each paginated `tools/list` page, `prompts/list`, `resources/list`, `resources/templates/list`, `server/discover`, re-lists after `list_changed`, and the synthetic cold-start refresh (§8.9). A proactive re-verify (a synthetic list through the mux) runs on `list_changed`, so the UI alerts immediately.
- `ac lock` generates the file (TOFU). `lock --check` is the CI gate (exit 1 on drift). `lock diff` gives a human diff. `lock --update <server>[/<tool>]` re-pins.
- Unversioned package sources (`npx -y pkg` without `@version`) produce a supply-chain lint warning.

### 9.3 `mcp-policy.yaml` (Sublayer 2)

#### 9.3.0 Operating modes: dev vs policy (decided)
What happens to tools the policy doesn't list depends on whether a policy is **active**. There is deliberately **no global "allow unlisted" default inside an active policy**. Otherwise, if a third-party server ships a new `delete_database` tool tomorrow, it would reach the LLM the moment it appears. Zero-config onboarding is preserved by keeping dev mode separate.

| Situation at startup | Mode | Unlisted tools | Server with no `servers.<name>` entry | Notes |
|---|---|---|---|---|
| No policy found and no `--policy` | **dev** | Visible | Visible | Zero-config debugging. The UI shows a banner and stderr prints one line ("dev mode: no policy, all tools visible"). Calls record an `unpoliced` info finding. **Sublayer 1 still runs**, including the lockfile if one exists. |
| `--policy PATH`, `$AIRCURTAIN_POLICY`, or `mcp-policy.yaml` in the workspace | **policy** | **Hidden and uncallable** (denied) | All its tools hidden; a startup warning names the server and suggests `ac policy scaffold --server <name>` | Allow-all only as an explicit per-server `"*": { allow: true }` rule, which is visible in code review and flagged by `ac policy check` (AC-P001). |
| `--policy` given, but the file is missing or invalid | **refuse to start** (exit 2) | — | — | Never falls back to dev mode silently |
| `--locked` (CI/prod) | policy, and a lockfile is required | Hidden | Hidden | New tools stay hidden until they're both **pinned** and **allowed**. Hot reload is off. |
| Policy with `mode: monitor` | policy (observe only) | Visible; each call records a `would_deny` finding | Visible; `would_deny` | A rollout aid. `ac policy check --ci` fails if `mode: monitor` is committed (AC-P003). |

**Policy discovery:** `--policy`, then `$AIRCURTAIN_POLICY`, then `<workspace>/mcp-policy.yaml`, where workspace is `--workspace` or the current directory. Hosts spawn servers from arbitrary working directories (Claude Desktop doesn't use your project folder). So `ac install` writes `--workspace <project dir>` for project-scoped configs, and `--policy <absolute path>` whenever a policy exists. `--no-policy` forces dev mode explicitly.

**The "new tool tomorrow" walkthrough (policy mode):**
1. The server's next `tools/list` (or the cold refresh, §8.9) contains `delete_database`.
2. It's unlisted, so it's stripped from the host's view, and a direct call is denied (`-32010`).
3. If a lockfile exists, LockVerifier also flags it `new`.
4. The UI shows "1 new tool from postgres" with **Allow** (PolicyWriter adds `delete_database: { allow: true }`, after a diff preview) and **Pin** (LockWriter).
5. Nothing reaches the LLM until a human does that, and the change lands in a reviewable diff.

```yaml
version: 1
mode: enforce                    # enforce | monitor  (monitor = findings only; never affects Sublayer 1)
# No global "allow unlisted tools" switch exists: in policy mode unlisted tools are denied.
# Allow everything from one server only explicitly, with  tools: { "*": { allow: true } }.
defaults:
  deny_style: tool_error         # tool_error | rpc_error (tools/call only)
context:                         # values usable as ${ctx:…}; missing → refuse to start
  tenant: ${env:TENANT_ID}
env_allow: [TENANT_ID]           # only these env vars are visible to CEL as env.*

servers:
  postgres:                      # = --name (install uses the host-config key)
    tools:
      query:
        allow: true
        tags: [untrusted_output]           # results go through the sanitizer
        when:                              # ALL must be true (CEL)
          - id: read-only-sql
            rule: 'sql_read_only(args.sql, "postgres")'
            message: "Only read-only SQL is allowed"
          - id: row-cap
            rule: '!has(args.limit) || args.limit <= 1000'
        params:
          tenant_id: { lock: "${ctx:tenant}", hide: true, on_override: deny }   # deny | overwrite
      "drop_*": { allow: false }
    prompts:   { allow: ["*"] }
    resources: { allow_uris: ["postgres://*/schema/*"] }
    client_features:                       # what the server may ask of the host (legacy requests or MRTR asks)
      sampling: deny
      elicitation: { form: allow, url: deny }
      roots: { expose: ["${workspace}"] }

  filesystem:
    tools:
      read_text_file:
        params:
          path: { allowed_paths: ["${workspace}/**"] }
      write_file:
        hold: { timeout: 120s, on_timeout: deny }   # local approve/deny in the UI
      "*": { allow: true }

  playwright:
    tools:
      "*": { allow: true, tags: [untrusted_output] }
    sanitizer:
      injection: { action: annotate, block_score: 0.9 }
      exfil_links: neutralize
      pii: redact
```

#### 9.3.1 Resolution and evaluation
- **Server key:** `--name`, then the host-config key, then `serverInfo.name`.
- **Tool rule:** exact name, then the longest glob, then the server's explicit `"*"` rule, then the **mode default**: deny in policy mode (§9.3.0). A `defaults.unknown_tools` key is rejected at load time with a message pointing to the per-server `"*"` rule.
- **CEL variables:** `server{name,version}`, `tool{name,annotations,tags}`, `args`, `client{name,version}`, `era`, `env` (allowlisted only), `ctx`.
- **Extension functions:** `glob(s, pat)`, `sql_read_only(sql, dialect)`, `path_within(p, roots)`, `url_host(u)`, `is_public_host(h)`, `json_size(v)`. CEL's built-in `matches` uses the linear-time `regex` engine.
- **Compilation:** every rule compiles at load. Errors report `file:line:col` and the rule id. Variables (`${env:…}`, `${ctx:…}`, `${workspace}`) expand at load time, and **a missing variable for a `lock` refuses to start**. Locks never silently become an empty string.
- **Hot reload:** `notify` watches the file; the new policy is compiled and the whole `Pipeline` is swapped atomically. Frames in flight keep their snapshot. A reload that fails keeps the old policy and shows an error in the UI and on stderr. `--locked` disables hot reload.

#### 9.3.2 Parameter locking algorithm
1. **When the catalog arrives:** resolve each locked param to a JSON-Pointer path that is reachable **only through a `properties` chain** (no `$ref`, `allOf`/`oneOf`/`anyOf`, `items` or `if/then`). If it isn't reachable that way, the tool is **hidden** and a `lock_unenforceable` error finding is raised (fail closed).
2. **Schema rewrite** (`tools/list` toward the host): `hide: true` removes the property and drops it from `required`. `hide: false` keeps it with `const` and `readOnly: true`. Note any `x-mcp-header` mapping. Set `cacheScope: "private"`.
3. **Request rewrite** (`tools/call`):
   1. **Variant scan:** any key on the path whose case-fold + NFKC + invisible-char-stripped form equals the locked name but which isn't byte-identical (`Tenant_ID`, `tenant\u200bid`, full-width letters) is **denied**. This defends against upstreams with case-insensitive decoding (the Go-SDK CVE-2026-27896 class).
   2. **Exact key present:** `on_override: deny` denies the call. `overwrite` replaces the value and records a finding.
   3. **Insert the locked value**, type-checked against the param schema at load time.
   4. **`strict_args`** (optional): validate the final args against the *upstream* schema with `additionalProperties: false`, blocking smuggled extra params.
   5. HeaderSync (§8.6).

#### 9.3.3 Read-only SQL (`sql_read_only`)
Parse with `sqlparser` for the given dialect. Allow only `Query` statements (SELECT/VALUES/EXPLAIN without ANALYZE). Reject multiple statements, data-modifying CTEs, `SELECT … INTO`, `FOR UPDATE`, `COPY`, `CALL`, `DO`, and a denylist of side-effecting functions (`pg_terminate_backend`, `lo_import`, `dblink_exec`, `pg_sleep`, `set_config`, `nextval`…). Unparseable SQL is rejected. The docs are explicit: **this is defense in depth; use a read-only DB role as well.**

#### 9.3.4 UI write-back (GlassWire lesson)
The **Pin schema**, **Lock parameter**, **Hide tool**, **Allow tool** and **Add CEL rule** buttons each produce a `PolicyPatch` op, and `PolicyWriter` applies it:
1. Locate the YAML node using parser **span markers**.
2. Splice a minimal, indentation-aware text change that **preserves comments**, creating missing parents if needed.
3. Re-parse and check that the semantic result equals the expectation. If not, abort.
4. Show a unified diff → the user confirms → compare-and-swap on the file's SHA-256 → atomic write (temp + rename) → `.bak`.
5. If a surgical patch isn't possible, show a snippet to paste instead of rewriting the file.

### 9.4 Server→client feature policy
- **Sampling** (deprecated, still live): **denied by default**. If allowed: cap `maxTokens`, force `includeContext: "none"`, disallow tools in sampling, and optionally hold for approval.
- **Elicitation:** `form` allowed by default. `url` mode is denied by default or restricted to a host allowlist (the credential-phishing vector). Requested schemas are scanned for credential-like fields (`password`, `token`, `api_key`), which raise findings.
- **Roots:** `RootsFilter` rewrites the host's answer (legacy response, or a modern `inputResponses` entry) to expose only the allowed roots.

### 9.5 Deep payload inspection: `SanitizerCallout`
Runs **only** on results from tools tagged `untrusted_output`, or by default on tools whose annotations say `openWorldHint: true`. Deterministic only; no ML in v1.

| Detector | Technique | Default action |
|---|---|---|
| `invisible_unicode` | Code-point classes (tags, zero-width, bidi, variation-selector abuse) | strip + finding |
| `injection` | Aho-Corasick phrase set over NFKC-lowercased text ("ignore previous instructions", fake role markers, `<\|im_start\|>`, fake tool-call/result tags, "do not tell the user"…) plus a weighted score | annotate (prefix block); block at score ≥ threshold |
| `exfil_links` | Markdown images/links and HTML `<img>` to non-allowlisted hosts with query strings or data-bearing paths | neutralize the URL |
| `secrets` | AWS `AKIA…`, GitHub `ghp_`/`github_pat_`, Slack `xox?-`, `sk-…`/`sk-ant-…`, PEM headers, JWTs | redact |
| `pii` | Email, phone, Luhn-valid card numbers, IBAN, US SSN | redact (opt-in per tool) |

It scans `content[].text`, embedded resource text, and every string in `structuredContent`; image and audio blobs are skipped. If a redaction would break `outputSchema` validity, it falls back to `isError` with an explanation. Performance target: ≤ 5 ms per MiB.

### 9.6 Local UI and API security
- Bind to `127.0.0.1` only. A non-loopback `--ui-listen` requires `--ui-token-file` and prints a warning.
- **Host** allowlist: `127.0.0.1:PORT`, `localhost:PORT`, `[::1]:PORT`. Anything else gets 403 (defeats DNS rebinding).
- **Origin:** a present Origin must equal the hub's own origin. Every `/api` call and WebSocket upgrade is checked; anything else gets 403.
- **Token:** 256-bit random per hub start. It is opened as `http://127.0.0.1:6274/#t=…` (fragments are never sent to servers or logs), kept in `sessionStorage`, and sent as `Authorization: Bearer` on `/api` and as the first WebSocket message. No cookies, so no CSRF surface. **No CORS headers ever.**
- Headers: CSP `default-src 'self'; connect-src 'self' ws://127.0.0.1:PORT`, `X-Frame-Options: DENY` (clickjacking on the **Approve** button), `Referrer-Policy: no-referrer`.
- **HTTP downstream (proxy mode):** the same Host/Origin rules, as the spec requires (a present but invalid Origin gets 403), plus an optional `--client-token`. `Authorization` and `WWW-Authenticate` are forwarded untouched by default. See §21 for OAuth audience caveats.
- **Telemetry hygiene:** `Authorization`, cookies, `Mcp-Param-*` values marked secret, and secret-looking keys and values are redacted **before** persistence. Server-provided strings printed to the terminal are stripped of ANSI/control characters (log-injection defense).

---

## 10. Threat model and WAF bypass checklist

Adversaries: a malicious or compromised MCP server (supply chain); malicious content flowing through a benign server (indirect prompt injection); a malicious web page (DNS rebinding or CSRF against localhost); a tricked LLM; a malicious PR weakening the policy.

| # | Attack | Layer | Mitigation | Test (ac-testkit) |
|---|---|---|---|---|
| 1 | Rug-pull: tool description mutated after approval | Floor/Lock | Per-item JCS hash; hide + block + alert | `rugpull-after=3`, both eras and transports |
| 2 | Rug-pull via `list_changed` or a later page | Floor/Lock | Verify every page and every re-list; proactive re-verify | `list-changed-storm`, paginated fixture |
| 3 | Different definitions via `server/discover` vs `tools/list` | Floor/Lock | Verify both paths | modern fixture |
| 4 | Poisoned prompts, resources, templates or instructions | Floor/Lock | Pinned like tools | fixture variants |
| 5 | Tool shadowing (A's description instructs about B) | Lint + Sanitizer | `AC-S003` cross-reference lint; description scan | `tool-shadowing-desc` |
| 6 | Unicode smuggling (tags, zero-width, bidi) | Floor/UnicodeGuard | Block or strip | `invisible-unicode-desc` |
| 7 | Homoglyph tool names colliding with a trusted server's names | Floor + Lint | Name charset rule; confusable-skeleton collision across servers | unit |
| 8 | LLM supplies a locked parameter | Policy/ParamLock | Deny or overwrite | unit + e2e |
| 9 | Case/Unicode-variant key override (`Tenant_ID`) | Policy/ParamLock | Variant scan → deny | proptest |
| 10 | Duplicate JSON keys (parser differential) | Floor/FrameGuard | Strict parse rejects | `dup-keys` |
| 11 | Hidden-param smuggling through `additionalProperties` | Policy | `strict_args` | unit |
| 12 | Calling hidden or unlisted tools by name | Floor/CallTarget | Verified virtual catalog | e2e |
| 13 | Header/body mismatch (route on header, execute body) | Floor/HeaderGuard + HeaderSync | Reject; recompute after mutation | `header-mismatch` |
| 14 | SSRF via args (encoded IPs, IPv6-mapped, metadata endpoint) | Floor/Egress | Literal checks; optional resolve | table-driven unit |
| 15 | Path traversal (`..`, encodings, UNC, ADS, device paths) | Floor/Egress | Normalize paths and enforce allowlists (Windows-aware) | table-driven unit + fuzz |
| 16 | Oversized frames, deep nesting, huge arrays | Floor/FrameGuard | Caps | `oversize`, fuzz |
| 17 | Unsolicited or duplicate responses; synthetic-response leaks | Floor + IdMux | Correlation; synthetic routing | `duplicate-response`, proptest |
| 18 | Sampling abuse (server spends the host's LLM, exfiltrates context) | Policy/ServerAsk + CapabilityFilter | Deny by default; `includeContext: none` | `sampling-abuse` |
| 19 | URL-elicitation phishing | Policy/ServerAsk | Deny or allowlist | `elicitation-url-phish` |
| 20 | Roots over-exposure | Policy/RootsFilter | Expose an allowlist | unit |
| 21 | Indirect prompt injection in tool results | Callout/Sanitizer | Heuristics + annotate/block (best effort, documented) | corpus test with precision/recall tracked |
| 22 | Data exfiltration via markdown images/links | Callout/Sanitizer | Neutralize | unit |
| 23 | MRTR tampering (keys, method swap on retry) | Floor/AskCorrelation | Match original + issued keys | modern fixture |
| 24 | DNS rebinding against the UI or proxy | UI/API | Host + Origin + token | e2e with spoofed headers |
| 25 | CSRF or clickjacking on Approve | UI/API | Header token, no cookies, `X-Frame-Options` | e2e |
| 26 | Secrets in traces | Store/Redactor | Redact before write | unit |
| 27 | Policy weakening via YAML (`allow: "*"`) | Floor | Floor immune; `--unsafe-*` only from the CLI | unit |
| 28 | ReDoS or CEL DoS (CVE-2025-62162 class) | Engine | `regex` crate (linear); cel ≥ 0.11.4; deadline; `catch_unwind`; fuzz | fuzz target |
| 29 | Batch smuggling | Floor | Split, or reject outside 2025-03-26 | unit |
| 30 | stdout pollution / protocol desync | Proxy | Single writer; lint ban | e2e (stderr noise fixture) |
| 31 | Terminal log injection (ANSI) | CLI | Strip control characters | unit |
| 32 | Bypass by editing the host config to skip the proxy | Out of scope | `doctor` lists unwrapped servers; docs: a guardrail, not a sandbox | — |
| 33 | Malicious server process attacking the machine directly | Out of scope v1 | Future: sandboxing hook (§20) | — |
| 34 | Policy silently absent: the host spawns from another directory, `mcp-policy.yaml` isn't found, and the user believes the WAF is on | Engine/CLI | `install` writes `--policy`/`--workspace` explicitly; a given `--policy` that's missing refuses to start; dev mode shows a UI banner and a stderr line, and stores `policy_mode` on the session | e2e |
| 35 | Cold-start false deny, or a stale-catalog allow, when the host calls from a cached tool list | Floor/CallTarget | `Unknown ≠ No`; a single-flight verified refresh before evaluating (§8.9); expiry from `ttlMs` | `ScriptedHost` sends `tools/call` first; a mutation between the cache and the call |
| 36 | Auth headers (`Authorization`, `X-API-Key`, `Mcp-Param-*`) or request bodies leak through an upstream 3xx redirect | Proxy/HttpUp | `redirect::Policy::none()` on every outbound client; a 3xx becomes `-32014` | `ac-fixture --transport http --behaviour redirect=307` asserts zero requests reach the redirect target |

---

## 11. Chaos Harness (reliability, pass^k)

### 11.1 Chaos: two directions

| | `bench chaos` (server-directed) | `wrap --chaos <profile>` (host-directed) |
|---|---|---|
| Question answered | "Is this **server** robust and consistent?" | "Does my **agent/host** recover when tools misbehave?" |
| Faults | `arg_fuzz` (boundary, type confusion, Unicode, oversize, missing required, unknown props), `malformed_frame` (truncated, bad UTF-8, wrong `jsonrpc`), `cancel_midflight`, `burst` (N concurrent), `slow_reader` (backpressure), `restart` (kill mid-call; modern era), `duplicate_request` | `error_rate` (RPC error / `isError` / HTTP 429 + `Retry-After`), `latency` (distribution), `timeout` (never answer), `truncate` (byte-level), `malformed`, `drop_notification`, `reorder` (legal in JSON-RPC), `duplicate_response` |
| Where injected | Between the runner and the server (ChaosTransport + ArgFuzzer) | ChaosCallout (message-level) + ChaosTransport (byte-level) toward the host |
| Expected server behaviour | Returns an RPC error or `isError` for bad input, **never** crashes or hangs, stays healthy after the fault, sends no late messages after a cancel (modern), echoes no stack traces or paths (info-leak lint) | — |

Determinism: every fault decision comes from `ChaCha8Rng::seed_from_u64(hash(seed, case_id, attempt))`, independent of concurrency.

### 11.2 `bench llm`: single-turn routing pass^k (opt-in, needs an API key)
- **What it measures:** given the **virtualized** `tools/list` (exactly what the host would see through the policy) and a golden prompt, does the model pick the right tool with valid args, **every time**? This is the honest pass^k for tool descriptions and schema bloat. No agent framework is required.
- **Anthropic provider** (raw HTTP; there is no official Rust SDK): `POST /v1/messages` with `x-api-key` and a **pinned, configurable** `anthropic-version`. MCP tools map to `{name, description, input_schema}`.
  - `tool_choice: auto`: forced `any`/`tool` returns 400 on current models, and `auto` is the realistic setting anyway.
  - **No `temperature`/`top_p`/`top_k`:** current models reject them, and pass^k should measure natural variance.
  - Optional `output_config.effort`, recorded in run metadata because it affects results.
  - Prompt caching on the stable `tools` + `system` prefix (`cache_control`), so k×n trials re-read the tool schema cheaply. Check `usage.cache_read_input_tokens`.
  - Check `stop_reason` before reading content. `tool_use` → assert. `end_turn` without a tool → `no_tool`. `refusal` → its own `refused` outcome (counts as a failure, reported separately). `max_tokens` → `truncated`.
  - Parse tool inputs as JSON values; never string-match.
  - **Server-side model fallbacks are disabled in the bench:** they would silently change the model under test. The served model is recorded per trial, and a mismatch fails the trial.
  - Retries on 429/5xx honor `retry-after`. Retries are not trials.
- **OpenAI-compatible provider** for other vendors and local models (Ollama, vLLM, LM Studio).
- **Default model:** `claude-opus-5-5`. The docs tell users to set `model` to whatever their production agent runs.
- **Cost guard:** a `--dry-run` estimate (cases × n × prompt tokens, via the count-tokens endpoint when available), `--max-input-tokens` / `--max-output-tokens` budgets, and a concurrency limit.

### 11.3 Scoring
For each case, run **n** trials with **c** successes, and report for every k ≤ n:
- `pass@1 = c / n`
- `pass@k = 1 − C(n−c, k) / C(n, k) = 1 − ∏_{i=0}^{k−1} (n−c−i)/(n−i)`: can it succeed at least once in k tries?
- `pass^k = C(c, k) / C(n, k) = ∏_{i=0}^{k−1} (c−i)/(n−i)`: does it succeed all k times?
- Compute these as running products in f64 (no factorials). Running n > k (for example n = 10, k = 5) gives smoother estimates than n = k.
- Latency: p50/p95/p99 per case and per suite (hdrhistogram). Suite-level pass^k is the mean over cases. Gates can target a suite or a case.

### 11.4 Linter (`ac lint`, also run inside bench)

| ID | Rule | Default |
|---|---|---|
| AC-L001 | Total `tools/list` token tax above budget | warn > 5k, error > 15k tokens |
| AC-L002 | Per-tool token outlier (> 3× median) | warn |
| AC-L003 | Description missing, under 20 chars, or over 1024 chars | warn |
| AC-L004 | Parameter without a description | warn |
| AC-L005 | Unconstrained params (strings with no `enum`/`pattern`/`maxLength` where the name suggests IDs; numbers with no bounds) | info |
| AC-L006 | Ambiguous or overlapping tools (shingle/MinHash similarity of name + description ≥ 0.8) | warn |
| AC-L007 | Name violates `^[A-Za-z0-9_.-]{1,128}$`, or near-duplicate names | error |
| AC-L008 | Invalid schema (2020-12 meta-validation), `required` not in `properties`, invalid `x-mcp-header` | error |
| AC-L009 | Mutating-sounding name (`delete_`, `drop_`, `send_`, `write_`) without `destructiveHint`/`readOnlyHint` | warn |
| AC-L010 | Enum over 50 values, or schema nesting deeper than 5 | info |
| AC-L011 | Structured output without `outputSchema` | info |
| AC-L012 | Over 40 tools: suggest virtualization via policy | info |
| AC-S001 | Injection phrases or invisible Unicode in a description | error |
| AC-S002 | URLs or exfil patterns in a description | warn |
| AC-S003 | Description references other tools or servers (shadowing) | warn |
| AC-S004 | Unpinned package source (`npx -y pkg` without a version) | warn |
| AC-P001 | Policy allows every tool of a server via `"*"` | warn (shown in PR review) |
| AC-P002 | Wrapped server has no `servers.<name>` entry in policy mode (all its tools hidden) | warn |
| AC-P003 | `mode: monitor` committed (fails under `--ci`) | error in CI |

Token estimation defaults to a heuristic (deterministic, offline). `--tokens anthropic` uses the count-tokens endpoint for exact Claude numbers.

### 11.5 `bench.yaml`

```yaml
version: 1
server:
  name: postgres
  command: ["npx", "-y", "@modelcontextprotocol/server-postgres@0.6.2", "postgresql://localhost/test"]
  # url: https://mcp.example.com/mcp
  policy: ./mcp-policy.yaml          # run through the SAME pipeline as prod
  lock: ./mcp.lock.json
defaults: { n: 10, k: 5, timeout: 10s, seed: 42, concurrency: 4 }

gates:
  pass_hat_k: { k: 5, min: 0.95 }    # suite-level
  latency_p95_ms: 500
  lint: { max_errors: 0, max_tool_tokens: 8000 }

chaos:
  profiles:
    fuzz:      { arg_fuzz: { p: 0.3, strategies: [boundary, type_confusion, unicode, oversize, missing_required] } }
    hostile:   { malformed_frame: { p: 0.1 }, cancel_midflight: { p: 0.1, after_ms: [5, 200] } }
    load:      { burst: { size: 16 } }

cases:
  - id: select-one
    call: { tool: query, args: { sql: "select 1" } }
    chaos: [fuzz, hostile]
    expect:
      no_error: true                 # for un-fuzzed trials; fuzzed trials expect graceful errors
      output_schema_valid: true
      result: { cel: 'result.content[0].text.contains("1")' }
      latency_ms: { max: 300 }
      deterministic: { ignore: ["/content/0/text/elapsed"] }
      healthy_after: true

llm:
  provider: anthropic
  model: claude-opus-5-5
  effort: medium
  system: "You are a data assistant with database tools."
  cases:
    - id: route-count-users
      prompt: "How many users signed up last week?"
      expect:
        tool: query
        args: { cel: 'args.sql.matches("(?i)count")' }
        forbid_tools: ["drop_*"]
```

### 11.6 CI outputs
- **Exit codes** as in §7.7. **Formats:** `--format text|json|junit|sarif|markdown` (repeatable, with `--out`).
- **GitHub:** writes `$GITHUB_STEP_SUMMARY` Markdown (pass@k/pass^k table, regressions vs a baseline run), `::error` annotations, and SARIF for code scanning (lint and lock drift).
- **`aircurtain/action@v1`:** installs the binary, runs `lock --check`, `lint` and `bench`, then uploads SARIF and the JUnit report.
- **`bench compare <run-a> <run-b>`:** a per-case delta, used to gate "this PR's description change dropped pass^5 from 1.0 to 0.8".
- **`init`** scaffolds `mcp-policy.yaml`, `bench.yaml` and `.github/workflows/aircurtain.yml`.

---

## 12. RPC Optics: inspector UI and local API

### 12.1 Views
1. **Sessions sidebar:** live and finished sessions with name, transport, era/version, **mode badge (dev / policy / locked / monitor)**, status, owning process, and a dropped-telemetry counter.
2. **Traffic timeline** (virtualized): time, direction, method, tool/name, id, status badge (allowed · mutated · denied · held · mocked · synthetic), latency, size. Request and response are paired. Filter language: `method:tools/call tool:query status:denied "free text"` (FTS-backed).
3. **Frame detail:** tabs for Request · Response · **Diff** (original vs forwarded) · Findings (with rule links) · Raw · Headers.
   - Actions: **Replay**, **Edit & Replay** (CodeMirror with schema hints; live or sandbox target), **Mock this response**, **Copy as `ac replay`**, **Add to bench suite** (emits a case YAML; the traffic-to-test loop).
4. **Catalog:** tools, prompts and resources per server, with lock status (pinned / mismatch / new), token cost per tool, lint badges, and a **rug-pull diff** that renders invisible characters visibly (`⟦U+E0041⟧`).
   - Actions: **Pin**, **Pin all**, **Hide**, **Lock param**.
5. **Policy:** effective policy per tool ("why was this allowed/denied" uses `explain`), pending UI edits with diff preview, and reload errors.
6. **Approvals:** held calls showing args, the rule that triggered the hold, a countdown, and **Approve / Deny / Edit & approve**.
   - The args shown are the stored, redacted copy (§9.6), and the edit sends the whole object back. The broker maps every placeholder left as shown (`[REDACTED]`, or a string equal to the original's `[REDACTED:<kind>]` form) back to the original value. A replaced value is kept as typed. An edit that would still forward a placeholder (text changed around a redacted secret, or a placeholder with no original) is refused (400) and the hold stays pending (2026-12-05, review fix).
7. **Bench:** runs list; a per-case k-column ✓/✗ grid; pass@k vs pass^k; latency histograms; run-vs-run compare.

State uses Svelte 5 runes stores, a hash router (no SvelteKit), and a WebSocket client with reconnect and `since` resume.

### 12.2 REST + WebSocket (`/api/v1`)

| Method & path | Purpose |
|---|---|
| `GET /health` | Hub identity (used by hub election) |
| `GET /sessions`, `GET /sessions/{id}` | List and details |
| `GET /frames?session&q&status&cursor&limit` | Search (FTS) and paging |
| `GET /frames/{id}` | Detail: pair, findings, diff, headers |
| `POST /sessions/{id}/replay` `{frame_id?, request, target: live\|sandbox}` | Returns a synthetic frame id; the result arrives over the WebSocket |
| `POST /sessions/{id}/mocks`, `DELETE /mocks/{id}` | Mock management |
| `GET /catalog/{server}` | Items, lock status, token costs, lint |
| `POST /lock/pin` `{server, kind, name\|*}` | Pin; rewrites `mcp.lock.json` |
| `GET /policy`, `POST /policy/preview` `{ops}`, `POST /policy/apply` `{ops, base_sha}` | Policy write-back |
| `POST /policy/explain` `{server, tool, args}` | Dry-run evaluation trace |
| `GET /approvals`, `POST /approvals/{id}` `{decision, edited_args?}` | Holds |
| `GET /bench/runs`, `GET /bench/runs/{id}`, `POST /bench/export-case` `{frame_id}` | Bench |
| `WS /stream?session&since` | Events: `frame`, `finding`, `session_up`, `session_down`, `hold_pending`, `hold_resolved`, `catalog_changed`, `lock_alert`, `dropped{n}` |

---

## 13. Storage (SQLite, WAL): decided configuration

**Connection setup:**

| Setting | Value | Why |
|---|---|---|
| `journal_mode` | `WAL` (persistent; set when the DB is created) | Readers never block the writer; supports multiple processes on one local drive |
| `synchronous` | **`NORMAL`** | In WAL mode NORMAL cannot corrupt the DB on a crash or power loss; at worst the last batches roll back after a power cut. `FULL` would add a `FlushFileBuffers` on NTFS for every 25 ms batch with no practical benefit for local traces. The security-critical state (`mcp.lock.json`, `mcp-policy.yaml`) lives in files, not SQLite. |
| `foreign_keys` | `ON` on **every** connection | It's a per-connection setting in SQLite, so it's applied in the writer and in each reader-pool connection at open |
| `busy_timeout` | 5000 ms | Absorbs cross-process writer contention |
| `auto_vacuum` | `INCREMENTAL` (set before the first table is created) | Retention can reclaim space without a full VACUUM |
| `temp_store` | `MEMORY` | |
| Tables | **`STRICT`** on every table except `frames_fts` (FTS5 virtual tables can't be STRICT) | Type-mismatch bugs fail immediately (needs SQLite ≥ 3.37; the bundled rusqlite SQLite is newer) |

**Access pattern:**
- **One writer connection per process**, owned by the `StoreWriter` OS thread. Every batch is `BEGIN IMMEDIATE … COMMIT`, which takes the write lock up front and avoids `SQLITE_BUSY` lock-upgrade deadlocks between the N `wrap` processes and the hub. Batches commit every 25 ms or 512 events.
- **A small reader pool** (4 connections opened with `SQLITE_OPEN_READ_ONLY`, `query_only=ON`) for `ac-api` and CLI queries. WAL lets readers run while a writer commits.
- **Across processes**, SQLite's file lock serializes writers. If a writer stays blocked past the timeout, telemetry for that batch is dropped and counted (rule 4); **frames are never delayed**.
- **Local drives only** (WAL needs shared memory); `doctor` checks this.

```sql
CREATE TABLE sessions (
  id TEXT PRIMARY KEY,                       -- ULID
  name TEXT, mode TEXT NOT NULL,             -- wrap|bridge|proxy|bench
  policy_mode TEXT NOT NULL,                 -- dev|policy|locked|monitor (§9.3.0)
  down_transport TEXT, up_transport TEXT, upstream TEXT,             -- redacted cmd / url
  era TEXT, protocol_version TEXT, client_info TEXT, server_info TEXT, -- JSON text
  pid INTEGER, control_addr TEXT, control_token TEXT,
  unsafe_flags TEXT, started_at INTEGER NOT NULL, ended_at INTEGER, exit_code INTEGER
) STRICT;
CREATE TABLE frames (
  id INTEGER PRIMARY KEY,                    -- monotonic; DbTail cursor
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL, ts_us INTEGER NOT NULL,
  direction TEXT NOT NULL, kind TEXT NOT NULL,
  method TEXT, rpc_id TEXT, name TEXT,       -- tool/prompt/uri
  status TEXT NOT NULL,                      -- allowed|mutated|denied|held|mocked|synthetic|dropped
  origin TEXT NOT NULL,                      -- live|replay|bench|mock|refresh
  pair_id INTEGER,                           -- request <-> response link
  latency_us INTEGER, size INTEGER NOT NULL,
  raw BLOB NOT NULL,                         -- redacted; truncated above the store cap, with a marker
  final BLOB,                                -- if mutated
  headers TEXT                               -- redacted JSON (HTTP only)
) STRICT;
CREATE INDEX frames_session_seq ON frames(session_id, seq);
CREATE INDEX frames_method ON frames(method, name);
CREATE VIRTUAL TABLE frames_fts USING fts5(method, name, body,
  content='', contentless_delete=1, tokenize='unicode61');   -- not STRICT (virtual table)
CREATE TABLE findings (
  id TEXT PRIMARY KEY, frame_id INTEGER REFERENCES frames(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  layer TEXT NOT NULL, rule TEXT NOT NULL, severity TEXT NOT NULL, action TEXT NOT NULL,
  message TEXT NOT NULL, detail TEXT
) STRICT;
CREATE TABLE catalog_snapshots (
  id INTEGER PRIMARY KEY, server TEXT NOT NULL, kind TEXT NOT NULL, item TEXT NOT NULL,
  sha256 TEXT NOT NULL, canonical TEXT NOT NULL, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL,
  UNIQUE(server, kind, item, sha256)
) STRICT;
CREATE TABLE holds (
  id TEXT PRIMARY KEY, frame_id INTEGER REFERENCES frames(id) ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  status TEXT NOT NULL, decided_by TEXT, decided_at INTEGER, edited_args TEXT
) STRICT;
CREATE TABLE server_logs (
  id INTEGER PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
  ts_us INTEGER NOT NULL, line TEXT NOT NULL
) STRICT;
CREATE TABLE bench_runs (
  id TEXT PRIMARY KEY, suite TEXT NOT NULL, kind TEXT NOT NULL, git_sha TEXT, seed INTEGER NOT NULL,
  n INTEGER NOT NULL, k INTEGER NOT NULL, config TEXT NOT NULL, summary TEXT,
  started_at INTEGER NOT NULL, ended_at INTEGER
) STRICT;
CREATE TABLE bench_trials (
  id INTEGER PRIMARY KEY, run_id TEXT NOT NULL REFERENCES bench_runs(id) ON DELETE CASCADE,
  case_id TEXT NOT NULL, attempt INTEGER NOT NULL, passed INTEGER NOT NULL, outcome TEXT NOT NULL,
  latency_us INTEGER, faults TEXT, failure TEXT, frame_ids TEXT
) STRICT;
CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL) STRICT;
```

- **Retention:** 7 days or 1 GiB, whichever comes first (`--retention`). Old sessions are deleted (cascading to their frames, findings, holds and logs; FTS rows are removed through `contentless_delete`), then space is reclaimed with incremental vacuum.
- **Payload cap:** 1 MiB stored per payload by default. Anything larger is truncated with a marker; the full frame is still forwarded.

---

## 14. CLI reference (v1)

Interactive examples use `ac`. Host configs, CI and scripts use `aircurtain` (§2).

| Command | Purpose | Key flags |
|---|---|---|
| `wrap [--name N] -- <cmd…>` / `wrap --url URL` | stdio proxy around a server (or a bridge to HTTP) | `--policy PATH` / `--no-policy`, `--workspace DIR`, `--lock`, `--locked`, `--headless`, `--open`, `--ui-port 6274`, `--chaos PROFILE`, `--db`, `--header K:V`, `--headers-from-env VAR`, `--oauth` (+ `--oauth-client-id`, `--oauth-client-secret-env`, `--oauth-scope`, `--oauth-client-credentials`, `--oauth-callback-port`), `--restart`, `--upstream-timeout` |
| `proxy --listen ADDR (--upstream-url URL \| --upstream -- <cmd…>)` | Streamable HTTP WAF (sidecar) | `--client-token`, `--forward-auth` (+ `--public-url`), `--oauth`, `--headless` (default) |
| `auth login URL` · `auth status` · `auth logout URL` | OAuth sign-in for remote servers (§22.1 D11) | `--no-browser`, `--client-id`, `--client-secret-env`, `--scope`, `--client-credentials`, `--callback-port` |
| `inspect` | Standalone UI hub over the DB and live sessions | `--port`, `--db`, `--no-open` |
| `install --host claude-desktop\|claude-code\|cursor\|vscode\|codex` | Wrap the servers in a host config: format-preserving, idempotent, backed up, absolute binary path (§14.1) | `--scope project\|user`, `--config PATH`, `--policy PATH`, `--only NAME`, `--remote`, `--dry-run` |
| `uninstall --host …` | Restore the original entries exactly | `--scope`, `--config PATH`, `--dry-run` |
| `lock [--server S]` · `lock --check` · `lock diff` · `lock --update S[/T]` | Generate, verify, diff and re-pin `mcp.lock.json` | `--from-config` |
| `policy check` · `policy explain --server S --tool T --args JSON` · `policy scaffold --server S` | Validate (`--ci` makes AC-P003 fatal); dry-run evaluation trace; generate an explicit allowlist from the server's current catalog | |
| `licenses` | Print the embedded third-party notices (§18.1) | |
| `lint [--server S]` | Schema, bloat and security lint | `--format`, `--tokens heuristic\|anthropic` |
| `bench chaos -f bench.yaml` · `bench llm -f bench.yaml` · `bench compare A B` | Harness | `-n`, `-k`, `--seed`, `--format`, `--out`, `--baseline`, `--dry-run` |
| `audit --catalog servers.yaml` | Lint + chaos smoke over many servers → a Markdown/HTML report (the top-20 study) | |
| `replay <frame-id> [--sandbox]` · `approve <hold-id>` · `deny <hold-id>` | Control from a terminal | |
| `export --session S --format jsonl\|har` | Trace export | |
| `init` | Scaffold the policy, bench suite and CI workflow | |
| `doctor` | Checks: command resolution (`.cmd` shim → `node.exe` + script), Job Object support, DB on a local drive, UI port and excluded ranges, unwrapped servers in host configs, binary path stability (warns on a temporary npx-cache path), `ac` shadowed by another program, Codex project trust | |

### 14.1 Host integration: `install` / `uninstall` (decided: five hosts in v1)

The five hosts use two file syntaxes (JSON/JSONC and TOML) and four schema shapes. Paths are shown Windows-first. Verified against the hosts' docs on 2026-12-04; the Phase 0 spike re-checks them, because these locations move between releases.

| Host | Windows path(s) | macOS/Linux path(s) | Format | Quirks to handle |
|---|---|---|---|---|
| **Claude Desktop** | `%APPDATA%\Claude\claude_desktop_config.json` | `~/Library/Application Support/Claude/claude_desktop_config.json` (no Linux build) | JSON, `mcpServers` | Local entries are stdio only. The app must restart to reload. A GUI launch has a minimal PATH, so write the absolute binary path. |
| **Claude Code** | project `.mcp.json`; user/local scopes in `%USERPROFILE%\.claude.json` | project `.mcp.json`; `~/.claude.json` | JSON, `mcpServers` | Keep `${VAR}` / `${VAR:-default}` verbatim. Preserve `alwaysLoad`, `timeout`, `headers`, `headersHelper` and unknown fields. Remote entries use `type: http\|sse\|ws`. `~/.claude.json` is a live state file that Claude Code rewrites, so re-read it, patch minimally, compare-and-swap, and advise closing running sessions. |
| **Cursor** | project `.cursor\mcp.json`; global `%USERPROFILE%\.cursor\mcp.json` | `.cursor/mcp.json`; `~/.cursor/mcp.json` | JSON, `mcpServers` | Keep `${env:NAME}` and other interpolations verbatim. |
| **VS Code** | workspace `.vscode\mcp.json`; user `%APPDATA%\Code\User\mcp.json` (profiles: `…\User\profiles\<id>\mcp.json`; Insiders: `%APPDATA%\Code - Insiders\User\mcp.json`); workspace-root `.mcp.json` | `.vscode/mcp.json`; `~/Library/Application Support/Code/User/mcp.json` or `~/.config/Code/User/mcp.json`; `.mcp.json` | JSONC. **VS Code format** (`.vscode/mcp.json`, user `mcp.json`): top-level `servers`, `"type": "stdio"`, `inputs`, `${input:id}`, `${workspaceFolder}`. **Portable format** (root `.mcp.json`): `mcpServers`. | Preserve comments, trailing commas and the `inputs` array. Root `.mcp.json` is the same file Claude Code reads: edit it once, report both hosts. |
| **OpenAI Codex** | `%USERPROFILE%\.codex\config.toml`; project `.codex\config.toml` | `~/.codex/config.toml`; `.codex/config.toml` | TOML, `[mcp_servers.<name>]` (`command`, `args`, `env`, …) | Edit with `toml_edit` so comments and layout survive. Project files load **only in trusted projects**, and the file nearest the working directory wins, so `--scope project` warns when the project isn't trusted. |

**How an entry is rewritten (wrap):**
- **stdio entry** `{command, args, env, …}` becomes `{command: "<abs>\aircurtain.exe", args: ["wrap", "--name", "<key>", "--workspace", "<dir>", ("--policy", "<abs>")?, "--", <command>, <args…>], env: <unchanged>, …all other fields unchanged}`.
  - `--workspace` is always written (2026-12-05, review fix): `install --workspace`, else the folder `install` runs from. Hosts start servers in a folder of their own choosing (Claude Desktop: its install folder), so without it neither `mcp-policy.yaml` nor `mcp.lock.json` was found. `wrap` and `proxy` verify against `<workspace>/mcp.lock.json` whenever it exists (as the lockfile spec says); `--lock` makes a missing file an error.
  - Variables (`${VAR}`, `${env:NAME}`, `${input:id}`, `${workspaceFolder}`) are copied **verbatim**. The host still expands them before spawning, so their meaning doesn't change.
  - On Windows, an original `npx`/`.cmd` command is kept in the entry as written. Resolving it to `node.exe` + script happens at spawn time (§8.7), so the config stays readable and portable.
- **Remote entries** (`url`, `type: http|sse|ws`) are **skipped by default** and listed in the report. `--remote` bridges Streamable HTTP entries in JSON configs (deviation, 2026-12-05: the whole entry is replaced, not just `command`/`args`): `{("type": "stdio")?, command: <abs>, args: ["wrap", "--name", N, …, "--url", U, ("--headers-from-env", "AIRCURTAIN_HEADERS" | "--oauth"), "--remote-entry", <base64url of the original entry text>], (env: {"AIRCURTAIN_HEADERS": <headers JSON>})?}`. Static headers go to `env`, never into `args`; entries without headers sign in with OAuth (D11). `uninstall` decodes `--remote-entry` and puts the original text back byte for byte. `ws`, the old HTTP+SSE transport, `headersHelper` and Codex TOML remote entries stay untouched.
- **Idempotent:** an entry whose command is an aircurtain binary and whose first argument is `wrap` is skipped.
- **Safe writes:** `--dry-run` prints a unified diff. Every write makes a backup (`<file>.aircurtain.bak`, timestamped if one exists), is atomic (`NamedTempFile::persist` with the os-error-32 retry loop, §8.7), and is compare-and-swapped against the file's hash.
- **`uninstall`** rebuilds each original entry from the arguments after `--` plus the preserved fields, so it works even if other entries were edited since. The backup is the fallback.

---

## 15. Key flows

### 15.1 Startup (`wrap`, stdio, era detection)
```mermaid
sequenceDiagram
    participant H as Host
    participant AC as aircurtain
    participant S as Server child
    participant DB as SQLite / UI hub
    H->>AC: spawn aircurtain wrap --name pg --policy P -- npx ...
    AC->>AC: resolve mode (dev, policy or locked), load policy + lock, compile CEL, build pipeline
    AC->>S: spawn in Job Object with CREATE_NO_WINDOW (node.exe + script for npm shims)
    AC->>DB: register session, try to bind UI port 6274
    H->>AC: server/discover (modern probe) or initialize (legacy)
    AC->>AC: EraDetector observes, CapabilityFilter rewrites client capabilities
    AC->>S: forward
    S-->>AC: DiscoverResult, error, or InitializeResult
    AC->>AC: era fixed, instructions verified against lock
    AC-->>H: forward (instructions hidden if mismatched)
```

### 15.2 `tools/list`: verify, then virtualize
```mermaid
sequenceDiagram
    participant H as Host
    participant AC as aircurtain
    participant S as Server
    H->>AC: tools/list id 7
    AC->>S: tools/list id 7 (raw bytes)
    S-->>AC: result with tools
    Note over AC: FloorPre - LockVerifier hashes each tool, JCS then SHA-256
    alt mismatch or new tool under locked mode
        Note over AC: hide item, block calls, critical finding, UI banner
    end
    Note over AC: Policy - hide denied tools, strip locked params, cacheScope private
    Note over AC: FloorPost - commit virtual catalog as the call-target allowlist
    AC-->>H: filtered result id 7
    AC-)AC: TraceEvent raw + final + findings, try_send
```

### 15.3 `tools/call` with parameter locking, CEL and DPI
```mermaid
sequenceDiagram
    participant H as Host
    participant AC as aircurtain
    participant S as Server
    H->>AC: tools/call query, sql and tenant_id=other
    Note over AC: FloorPre - strict parse, tool callable in virtual catalog
    Note over AC: Policy - allow, sql_read_only passes, tenant_id override detected
    alt on_override deny
        AC-->>H: isError result, blocked by policy
    else on_override overwrite
        Note over AC: tenant_id set to acme, finding recorded
        Note over AC: FloorPost - SSRF checks and path allowlists on final args, HeaderSync
        AC->>S: tools/call query, sql and tenant_id=acme
        S-->>AC: result content
        Note over AC: Callout - Sanitizer strips invisible chars, neutralizes exfil links
        AC-->>H: sanitized result
    end
```

### 15.4 Rug-pull mid-session
```mermaid
sequenceDiagram
    participant H as Host
    participant AC as aircurtain
    participant S as Server
    participant UI
    S-->>AC: notifications/tools/list_changed
    AC->>AC: mark catalog stale
    AC->>S: synthetic tools/list (ac~ id, via IdMux)
    S-->>AC: list with mutated description of send_email
    AC->>AC: hash mismatch, send_email blocked
    AC-)UI: lock_alert with field diff (description, hidden chars shown)
    AC-->>H: forward list_changed
    H->>AC: tools/list
    AC-->>H: list without send_email
    H->>AC: tools/call send_email (stale host cache)
    AC-->>H: error -32011 lock violation
```

### 15.5 Edit & Replay (live vs sandbox)
```mermaid
sequenceDiagram
    participant UI
    participant Hub as UI hub
    participant AC as wrap process (ControlEndpoint)
    participant S as Server
    UI->>Hub: POST replay, edited request, target live
    Hub->>AC: ControlCmd Replay (token)
    AC->>AC: IdMux assigns ac~salt~n, pipeline runs with origin Replay
    AC->>S: tools/call id ac~salt~n
    S-->>AC: result id ac~salt~n
    AC->>AC: route Synthetic, never stdout
    AC-)Hub: frame event origin replay
    Hub-)UI: show result next to the original
    Note over UI,S: target sandbox spawns a fresh server instance, initializes it (legacy), sends the request, then shuts it down
```

### 15.6 Hold and approve (local HITL)
```mermaid
sequenceDiagram
    participant H as Host
    participant AC as aircurtain
    participant UI
    participant S as Server
    H->>AC: tools/call write_file (progressToken p1)
    AC->>AC: HoldRules match, Verdict Hold, frame parked
    AC-)UI: hold_pending with args and countdown
    loop every 10s while held
        AC-->>H: notifications/progress p1, awaiting approval
    end
    UI->>AC: approve (or ac approve id from another terminal)
    AC->>AC: pipeline continues from Hold point
    AC->>S: tools/call write_file
    S-->>AC: result
    AC-->>H: result
    Note over AC: on timeout or host cancel, deny or drop per policy
```

### 15.7 MRTR ask (modern era) under policy
```mermaid
sequenceDiagram
    participant H as Host
    participant AC as aircurtain
    participant S as Server
    H->>AC: tools/call summarize id 1
    AC->>S: forward (clientCapabilities in _meta filtered, sampling removed)
    S-->>AC: InputRequiredResult with inputRequests a=elicitation form, b=sampling
    Note over AC: ServerRequest events - a allowed, b denied (non-compliant server)
    AC->>AC: strip b, remember issued keys and requestState hash
    AC-->>H: InputRequiredResult with a only
    H->>AC: tools/call summarize id 2 with inputResponses a and requestState
    Note over AC: AskCorrelation - same tool, keys subset, exact requestState
    AC->>S: forward retry
    S-->>AC: complete result id 2
    AC-->>H: result
```

### 15.8 UI "Lock parameter" → policy write-back → hot reload
```mermaid
sequenceDiagram
    participant UI
    participant Hub as UI hub (PolicyWriter)
    participant FS as mcp-policy.yaml
    participant AC as wrap process
    UI->>Hub: preview op LockParam pg/query/tenant_id from ctx tenant
    Hub->>FS: read file, record sha256, locate node by spans
    Hub-->>UI: unified diff (comments preserved)
    UI->>Hub: apply with base_sha
    Hub->>FS: compare sha, write temp then rename, keep .bak
    FS-->>AC: notify file changed
    AC->>AC: re-compile, swap Pipeline atomically
    AC-)UI: policy_reloaded, next tools/list hides tenant_id
```

### 15.9 `bench chaos` and `bench llm`
```mermaid
sequenceDiagram
    participant CI
    participant B as ac-bench
    participant P as Pipeline (same policy + lock)
    participant S as Server
    participant L as LLM API
    CI->>B: ac bench chaos -f bench.yaml --seed 42
    B->>S: spawn, discover or initialize, tools/list through P
    loop case x attempt (n trials)
        B->>B: FaultPlan.for_trial(case, attempt), ArgFuzzer
        B->>P: call with faults
        P->>S: forward
        S-->>P: result or error or nothing
        P-->>B: observation (latency, schema check, health probe)
    end
    B->>B: Scorer pass@k and pass^k, Gate
    B-->>CI: JUnit, SARIF, step summary, exit 0 or 1
    CI->>B: ac bench llm -f bench.yaml
    loop case x n
        B->>L: messages with virtualized tools, tool_choice auto
        L-->>B: tool_use or text or refusal
        B->>B: assert tool and args, record outcome
    end
```

### 15.10 Cold start: `tools/call` from a host's cached tool list (§8.9)
```mermaid
sequenceDiagram
    participant H as Host with cached tools/list
    participant AC as aircurtain (just spawned)
    participant S as Server
    H->>AC: tools/call query id 1 (no tools/list sent yet)
    Note over AC: CallTargetGuard - catalog Cold, is_callable returns Unknown, request parked
    AC->>S: synthetic tools/list (ac~ id, host _meta copied, all pages)
    S-->>AC: tools
    Note over AC: LockVerifier, CatalogVirtualizer, CatalogCommit, catalog Fresh until ttlMs
    alt query is allowed and verified
        Note over AC: resume id 1 through Policy and FloorPost
        AC->>S: tools/call query id 1
        S-->>AC: result
        AC-->>H: result
    else hidden, unlisted or rug-pulled
        AC-->>H: denied (-32010 or -32011)
    else refresh failed or timed out
        AC-->>H: error -32014 upstream unavailable
    end
```

---

## 16. Performance budgets (enforced in CI)

Measured on the **Windows 11 reference runner**; Linux and macOS numbers are tracked but don't gate.

| Metric | Budget | How it's measured |
|---|---|---|
| Added latency, passthrough (no matching interceptors), ≤ 64 KiB | p99 < 1 ms | e2e: fixture echo server direct vs through the proxy, 10k calls |
| Added latency, full WAF (20 CEL rules, ParamLock, Egress), ≤ 64 KiB | p99 < 3 ms | same harness with `examples/policy-heavy.yaml` |
| Sanitizer on a 1 MiB untrusted result | < 5 ms | criterion |
| Strict parse + hash of a 100-tool `tools/list` | < 2 ms | criterion |
| Spawn → first forwarded frame | < 50 ms (excluding child start) | e2e |
| RSS per `wrap` process, idle | < 30 MB | Windows reference runner (tracked on Linux/macOS) |
| Release binary (UI embedded, stripped, Windows MSVC) | **< 40 MB** | CI size check (`cargo xtask perf gate`). The full feature set measured 34.07 MB with fat LTO at `opt-level = 3` (2026-12-05); the original 25 MB target was raised rather than trading latency (`"s"`) or the TLS provider for size (ADR-0008). |
| UI bundle | < 500 KB gzipped | Vite build check |
| Telemetry under stalled SQLite | Zero frame stalls; dropped counter increments | fault test |

Release profile: `lto = "fat"`, `codegen-units = 1`, `strip = true`, `opt-level = 3` (or `"s"` if the Phase 0 measurement shows the latency budgets still hold), `panic = "unwind"` (needed to catch panics per frame or session), `overflow-checks = true`.

---

## 17. Testing and quality gates

- **Unit:** every interceptor, codec, hash, CEL function, path normalizer and SSRF classifier, using table-driven cases including Windows paths.
- **Property tests (proptest):** byte streams split arbitrarily reassemble into the same frames. Key permutations give the same JCS hash. **IdMux invariant: no synthetic response ever reaches the host writer** (model-based). Parameter-lock variant detection.
- **Snapshot tests (insta):** virtualized catalogs, lockfile output, reports (JUnit, SARIF, Markdown), policy error messages.
- **Conformance matrix (e2e):** era {legacy 2025-06-18, legacy 2025-11-25, modern 2026-07-28} × downstream {stdio, HTTP} × upstream {stdio, HTTP}, against `ac-fixture` and the **official SDKs** (TypeScript SDK client/server; rmcp as a dev-dependency). Golden traces from real servers are replayed. Includes **cold-start cases** (§8.9): the host calls before listing, and a burst of cold calls must cause exactly one refresh.
- **Windows-specific e2e:** `.cmd` shims with JSON and URL arguments (direct Node path), no console window under a GUI-style parent, Job Object cleanup after `TerminateProcess` on aircurtain, persist retries under an injected sharing violation, UI port fallback when 6274 is in an excluded range, and `install`/`uninstall` round-trips on all five hosts' files (byte-identical after uninstall).
- **Fuzzing (cargo-fuzz, nightly CI plus a 24 h CPU campaign before launch):** `strict_json`, `NdjsonCodec`, `SseDecoder`, header Base64 decoding, policy YAML loading, **CEL compile + eval**, path normalizer, URL/SSRF classifier, MRTR normalization. Gate: zero crashes.
- **Supply chain:** `cargo deny check` (advisories, bans, licenses, sources) on every PR; `cargo audit` daily; SBOM per release.
- **Lints:** workspace `unsafe_code = "forbid"`. Clippy `unwrap_used`/`expect_used`/`panic`/`indexing_slicing` denied in `ac-proto`/`ac-engine`. `disallowed_methods` for stdout outside `StdoutWriter`.
- **CI matrix:**
  - `windows-latest` (x86_64-pc-windows-msvc) is **required and release-blocking**, and is the perf reference.
  - `ubuntu-latest` (+ musl) is required for unit, e2e and fuzzing (cargo-fuzz runs on Linux).
  - `macos-latest` runs the suite but is **non-blocking** in v1.
  - Node is installed for npx-based fixtures.
  - Host-app checks (Claude Desktop, Claude Code, Cursor, VS Code, Codex) run manually on **Windows 10 and Windows 11** VMs before each release.
- **Perf gates:** the §16 harness runs on every PR, with a regression over 20% failing the build.

---

## 18. Packaging and distribution

**Windows channels ship together on day one, alongside npx.**

| Channel | Priority | How |
|---|---|---|
| **winget** | Launch (Windows) | Portable-package manifest with a `PortableCommandAlias` for `ac` |
| **scoop** | Launch (Windows) | Bucket manifest; `bin` entries for `aircurtain.exe` and an `ac` alias |
| **PowerShell installer** | Launch (Windows) | `irm https://…/install.ps1 \| iex` from `dist`, with SHA-256 verification |
| **npm (`npx aircurtain`)** | Launch (all) | A tiny JS shim plus per-platform packages in `optionalDependencies` (the esbuild pattern: no postinstall download, works offline from the cache). It behaves the same in cmd, PowerShell and POSIX shells. `bin` exposes both `aircurtain` and `ac`. |
| **Authenticode signing** | Launch (Windows) | Signed `aircurtain.exe` and installers (Azure Trusted Signing or an OV/EV certificate) to clear SmartScreen. Until signing is set up, the docs show the SmartScreen "More info → Run anyway" step and publish checksums and attestations. |
| GitHub Releases | Launch | `dist` (cargo-dist): windows-msvc x86_64/aarch64 first, then linux-musl (static) and macOS; checksums |
| cargo | Launch | `cargo install aircurtain` (the UI is prebuilt into the published package via `xtask build-ui`); installs `aircurtain` plus the `ac` launcher |
| Homebrew | Secondary | Tap first; homebrew-core after traction; `ac` as a symlink |
| macOS notarization | Secondary | For direct downloads |
| Docker | Secondary | `FROM scratch` + static musl binary, `proxy` mode entrypoint |
| Trust | Launch | SBOM (CycloneDX), GitHub artifact attestations / SLSA provenance, `SECURITY.md` and a disclosure policy |

`install` writes the **absolute path** of the current `aircurtain` binary into host configs. If that path is inside a temporary npx cache, it warns and suggests a stable install (winget, scoop, cargo, or `npm i -g`).

### 18.1 License: BSD-3-Clause (decided)
- **Files:** `LICENSE` at the repo root contains the BSD 3-Clause ("New" BSD) text; the copyright holder is still to be decided (§22.2). Set `license = "BSD-3-Clause"` in `[workspace.package]` and `"license": "BSD-3-Clause"` in every npm package, and add SPDX license metadata to release artifacts and Docker labels.
- **Contributions:** DCO sign-off (`Signed-off-by:`), enforced by a CI check. No CLA.
- **Third-party notices:** the binary statically links Rust crates and embeds the UI's JavaScript, and their MIT, BSD and Apache licenses require that notices ship with it.
  - `cargo-about` generates `THIRD-PARTY-NOTICES` for the Rust side, and a Vite license plugin collects the UI's.
  - Both are embedded in the binary, printed by `ac licenses`, and included in every archive and package.
- **Dependency policy:** enforced by `cargo-deny` (§5); SQLite is public domain.
- **Note:** BSD-3-Clause has no explicit patent grant (Apache-2.0 has one). That's the usual question from enterprise legal reviews; the answer is a documented decision, not a blocker.

---

## 19. Roadmap and milestones

> The estimates assume one experienced Rust engineer. The original 6-week outline in context.md is reachable only if HTTP downstream (`proxy` mode) and `bench llm` move to v1.1.
> **Detailed estimate:** `backlog.md` breaks this roadmap into 203 sub-tasks totalling about **780 estimated hours**, which is roughly 22 weeks at 35 focus-hours a week for one engineer. Treat the phase weeks above as an *ordering*, and re-time the sprints after measuring Sprint 1 velocity.

### Phase 0: Foundations (week 0–1)
- [ ] Registry and trademark check for `aircurtain` / `aircurtain-mcp` (§2). Reserve the names on crates.io (`aircurtain`, `aircurtain-*`), npm (+ `@aircurtain` scope), GitHub, winget and scoop.
- [ ] Workspace scaffold: `[workspace.package]` (BSD-3-Clause), `[workspace.lints]`, `deny.toml` (bans + license policy), `about.toml`, `rust-toolchain.toml`, nextest, CI (Windows + Linux required, macOS non-blocking), DCO check, Renovate.
- [ ] **Spikes, each recorded as an ADR in `docs/adr/`:**
  - (a) **Windows process model:** process-wrap Job Object + `CREATE_NO_WINDOW` under a GUI-style parent; `npx.cmd` → `node.exe` + script resolution with JSON/URL arguments; cleanup after `TerminateProcess`;
  - (b) cel 0.16 custom functions, deadline/interrupt API, and panic surface;
  - (c) serde-saphyr / saphyr parser span markers for the comment-preserving patcher;
  - (d) `strict_json` throughput vs plain serde_json;
  - (e) the rust-embed + Vite pipeline with a dev proxy to the Vite server;
  - (f) **the five host configs** (§14.1), Windows paths first: JSONC CST edits with `jsonc-parser`, TOML with `toml_edit`, how `~/.claude.json` behaves under concurrent writes, and Codex project trust;
  - (g) **Windows I/O:** `NamedTempFile::persist` under injected sharing violations (os error 32), UI port binding inside Hyper-V/WSL excluded ranges, and SQLite WAL across 5 processes plus the hub;
  - (h) **binary size:** `opt-level` 3 vs `"s"`/`"z"` against the size (< 25 MB) and latency budgets.
- [ ] Record golden traces (filesystem, Postgres, Playwright, GitHub) on Windows into `ac-testkit`; build `ac-fixture` with the echo, legacy and modern behaviours.
- [ ] `docs/threat-model.md` from §10.

**Exit:** CI green (Windows + Linux); spikes answered; fixture speaks both eras over stdio.

### Phase 1: Transparent proxy + RPC Optics (weeks 1–3)
- [ ] `ac-proto`: Frame, strict JSON, NdjsonCodec, SseDecoder, Method/Era/meta helpers, logical events, error builders.
- [ ] `ac-engine` skeleton: Interceptor, Verdict, FrameCtx, Pipeline + InterestIndex, FrameGuard, InflightGuard, ResponseCorrelation, TelemetryTap.
- [ ] `ac-proxy`: Session actor, EraDetector, IdMux, StdioDown/StdioUp, ProcessTree, stderr pump, Supervisor, **stdio→HTTP bridge** (both eras, header synthesis), ReplayService (live + sandbox), ControlEndpoint.
- [ ] `ac-store`: schema v1, StoreWriter, queries, FTS, DbTail, Redactor, retention.
- [ ] `ac-api` + `ui/`: hub election, security layers, sessions, timeline, detail/diff/raw, WebSocket live feed, replay, copy-as-CLI.
- [ ] Catalog freshness and the cold-start refresh (§8.9), so `CallTargetGuard` is correct from day one.
- [ ] `ac-cli`: `wrap` (dev mode + `--policy`/`--no-policy`/`--workspace` plumbing), `inspect`, `install`/`uninstall` for **Claude Desktop, Claude Code, Cursor, VS Code and Codex** (§14.1), `replay`, `export`, `doctor`, `licenses`.
- [ ] Preview releases for early testers: an unsigned Windows zip + scoop manifest + `npx aircurtain`.

**Exit:** success criteria 1 (Windows 10/11) and 3 (§1.4); passthrough p99 < 1 ms on the Windows reference runner; zero orphan processes and no console windows after the host quits.

### Phase 2: Security Gateway / WAF (weeks 4–6)
- [ ] Lock: canonical hashing, `mcp.lock.json` r/w, `lock`, `--check`, `diff`, `--update`; LockVerifier on every list/discover path; proactive re-verify on `list_changed`; TOFU in the UI.
- [ ] Floor: UnicodeGuard, CallTargetGuard, EgressGuard (SSRF checks and Windows-aware path allowlists), HeaderGuard + HeaderSync, evaluation budgets.
- [ ] Operating modes (§9.3.0): `PolicyLocator`, dev/policy/locked/monitor, deny-unlisted in policy mode, `policy scaffold`, AC-P lint rules.
- [ ] Policy: YAML model + validation with line numbers, CEL compile/eval + extension functions (`sql_read_only` via sqlparser), ToolAccess, ParamLock (variant scan, strict_args), CatalogVirtualizer (`cacheScope: private`), CapabilityFilter, ServerAskPolicy (legacy + MRTR) + AskCorrelation, RootsFilter, hot reload, monitor mode, `policy check`/`explain`.
- [ ] Callouts: Sanitizer, Mock, Hold + approvals UI + `approve`/`deny` CLI + progress keep-alive.
- [ ] UI: catalog view, rug-pull diff, Pin/Hide/Lock buttons → PolicyWriter/LockWriter with diff preview.
- [ ] `proxy` mode: HttpDown for both eras, Host/Origin validation, `--client-token`.

**Exit:** success criterion 2; all v1 threat rows (§10, #1–#31, #34–#36) have passing tests; full-WAF p99 < 3 ms.

### Phase 3: Chaos Harness (weeks 7–8)
- [ ] Linter (all rules in §11.4) + token estimators + SARIF.
- [ ] `bench chaos`: Suite, FaultPlan, ArgFuzzer, ChaosTransport, assertions, Scorer, Gate, reporters (text/json/junit/sarif/markdown/annotations).
- [ ] `wrap --chaos` host-directed profiles.
- [ ] `bench llm`: Anthropic + OpenAI-compatible providers, dry-run cost estimate, caching, refusal/truncation outcomes.
- [ ] `bench compare`, UI bench views, **Add to bench suite** from traffic, `init`, GitHub Action.

**Exit:** success criterion 4; example suites for 5 reference servers run green in CI.

### Phase 4: Hardening and launch (weeks 9–10)
- [ ] Fuzz campaigns (24 h per target, zero crashes); perf gates; `cargo deny` clean.
- [ ] Packaging (§18): winget, scoop, the PowerShell installer, npx and cargo together; Authenticode signing (or the documented SmartScreen step until it's set up); SBOM and attestations; third-party notices. Then Homebrew, macOS notarization and Docker.
- [ ] Docs: quickstart (2 minutes to first trace), policy reference, lockfile spec, threat model, CI guide.
- [ ] `audit` over the top-20 servers (context.md list) → a published report (lint, token tax, chaos pass^k, rug-pull resilience).
- [ ] The 30-second launch GIF: wrap Postgres → live traffic → edit & replay → rug-pull blocked.

**Exit:** `winget install`, `scoop install`, the PowerShell installer, `npx aircurtain` and `cargo install aircurtain` work on clean **Windows 10 and 11** machines; `brew install` and the Linux tarball work (nice-to-have). Show HN.

---

## 20. Future seams (v2+): designed now, built later

| Future feature | The v1 seam it plugs into |
|---|---|
| Slack/webhook/OAuth step-up approvals | `Verdict::Hold` + `ApprovalBroker` trait (v1 impl: `LocalUi`) |
| Host-native approvals via MRTR elicitation (modern era) | The proxy mints its own `InputRequiredResult` with an HMAC-protected `requestState`; the ask path is already normalized |
| SLM/LLM prompt-injection classifier | A callout that returns `Hold` (async); opt-in per tag; never on the default hot path |
| Multi-server aggregation (one endpoint, many upstreams) | `VirtualCatalog` already supports renames/namespacing; a session can own N UpLinks |
| Multi-turn agent pass^k | Trace-backed mocks: recorded results replayed via `MockCallout` so the LLM loop runs without real servers |
| OTel export | `otel` feature; `traceparent`/`tracestate` in `_meta` (2026 convention) |
| Enterprise control plane | Policy and lock are plain files → signed bundles fetched by URL; audit = SQLite/JSONL export; drift alerts from `lock --check` |
| ~~OAuth broker for stdio→HTTP~~ | Built in v1 (D11): `UpAuth` on `HttpUp` |
| WASM plugin callouts | The `Interceptor` trait is object-safe and sync, so a wasmtime adapter is straightforward |
| Upstream process sandboxing | A `ProcessTree` spawn hook (Job Object limits / landlock / seatbelt) |
| Tasks extension policy | `Method::Tasks(..)` is already parsed and hooks see it |

---

## 21. Risks and mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| MCP spec churn (2026-07-28 is recent; SDKs are mid-migration) | Breakage on new shapes | Untyped envelope; unknown methods pass the floor; tolerant era detection; conformance suite against the official SDKs, refreshed monthly |
| OAuth audience binding through `proxy` mode (RFC 8707 / 9728 resource metadata points at the upstream URL) | Remote OAuth servers fail behind the HTTP proxy | v1 (2026-12-05): `proxy --forward-auth` passes each client's `Authorization`, one upstream session per credential; refusals return the upstream 401/403 with `resource_metadata` rewritten to the proxy, which republishes the upstream PRM with `resource` = its own URL (`--public-url`). Servers that enforce the token audience still refuse proxy-URL tokens: documented, with per-user `wrap --url --oauth` or `proxy --oauth` (one gateway identity) as the alternatives |
| Hosts spawn many wrap processes | Memory, port contention | `current_thread` runtime, shared SQLite, hub election, `< 30 MB` budget |
| Users bypass the proxy | False sense of security | `doctor` flags unwrapped servers; docs position it as a guardrail plus visibility, not a sandbox |
| Heuristic injection detection: false positives and negatives | Trust erosion | Default to annotate, not block; per-tool tuning; precision/recall published against a labeled corpus |
| Comment-preserving YAML edits | Corrupting the user's policy | Span patch + semantic re-parse check + diff preview + CAS + `.bak`; fall back to a paste-able snippet |
| Windows process quirks (npx.cmd, BatBadBut, Job Objects, console windows) | Fails in the most common setup | Direct `node.exe` + script by default; `CREATE_NO_WINDOW`; Phase 0 spike (a); Windows CI is release-blocking; `doctor` |
| Windows file locks (os error 32) from Defender, editors or watchers | UI saves and `install` fail intermittently | `NamedTempFile::persist` retry loop (5× with 10–30 ms backoff); readable error after that |
| Hyper-V/WSL excluded port ranges | UI fails to bind on 6274 | Port fallback 6275–6284 + `hub.json` discovery |
| Unsigned binaries on Windows | SmartScreen scares off first users | Authenticode at launch; until then, documented SmartScreen step + checksums + attestations |
| `ac` collides with the system `ac` (macOS `/usr/sbin/ac`, Linux acct) | The wrong program runs | `aircurtain` is the real binary; `ac` is an alias; configs and CI always use `aircurtain`; `doctor` detects shadowing |
| Claude Code rewrites `~/.claude.json` while we edit it | Lost edits | Re-read + minimal patch + compare-and-swap + retry; prefer project `.mcp.json`; advise closing sessions |
| Codex ignores project config in untrusted projects | Wrapped servers silently don't load | `install --scope project` warns; suggests user scope or trusting the project |
| Cold-start refresh adds a round trip | Slightly slower first call | Single-flight; only on cold or expired catalogs; visible as a `catalog_refresh` event |
| DPI latency on large outputs | Slower agents | Tagged tools only; size caps; perf gates |
| LLM bench cost | Users burn money | Dry-run estimate, token budgets, prompt caching, n/k defaults that stay small |
| `aircurtain` taken on some registry, or weak search ranking ("air curtain" is an HVAC term) | Split naming, discoverability | `aircurtain-mcp` fallback already decided; check in Phase 0; listings say "aircurtain MCP" |

---

## 22. Decisions

### 22.1 Decided (2026-12-04)

| # | Decision | Where |
|---|---|---|
| D1 | Name **aircurtain**; CLI `ac` (the real binary is `aircurtain`); pillars **RPC Optics** / **Security Gateway** / **Chaos Harness**; `aircurtain-mcp` as the registry fallback | §2 |
| D2 | License **BSD-3-Clause**, DCO for contributions, third-party notices embedded | §18.1 |
| D3 | Unlisted tools: **dev mode** (no policy) shows everything; **policy mode** denies unlisted tools. There's no global allow default inside a policy; allow-all only as an explicit per-server `"*"`. A missing `--policy` refuses to start. | §9.3.0 |
| D4 | v1 `install` hosts: **Claude Desktop, Claude Code, Cursor, VS Code, OpenAI Codex** | §14.1 |
| D5 | **Windows 10/11 first**: release-blocking CI and manual host tests, perf reference, Windows packaging at launch. macOS and Linux supported, non-blocking. | §1.4, §8.7, §16–§19 |
| D6 | SQLite: STRICT (except FTS5), `foreign_keys=ON` on every connection, WAL, **`synchronous=NORMAL`**, busy timeout, `BEGIN IMMEDIATE`, one writer per process + a read-only reader pool | §13 |
| D7 | Binary size budget **< 40 MB** (Windows MSVC release; was 25 MB, raised 2026-12-05 after measuring the full build); `opt-level = 3`, fat LTO (ADR-0008) | §16 |
| D8 | Cold catalog: `Unknown ≠ No`; a single-flight, verified synthetic refresh before evaluating calls; snapshots are never used for authorization | §8.9 |
| D9 | npm `.cmd` shims on Windows run as `node.exe` + script by default (BatBadBut); persist retries for os error 32 | §8.7 |
| D10 | Outbound HTTP never follows redirects (`redirect::Policy::none()`); a 3xx becomes an upstream error | §7.3, §8.6, §10 #36 |
| D11 | **OAuth for remote servers in v1** (moved from §20, 2026-12-05): MCP authorization 2025-11-25. Discovery from the 401 challenge (RFC 9728 PRM, then RFC 8414 / OIDC metadata); DCR (RFC 7591) or a pre-registered client; authorization code + PKCE S256 only (refused if S256 isn't advertised), `resource` (RFC 8707), loopback redirect (RFC 8252), `iss` check (RFC 9207); refresh with rotation; client credentials for machine clients; 403 `insufficient_scope` step-up. Tokens live in one private JSON file per server under `<data dir>/oauth/` (0600/0700 on Unix, the per-user ACL on Windows), **not the OS keychain**: the keychain APIs need `unsafe` FFI, which the workspace forbids. Same practice as mcp-remote and other CLI clients | §14, `ac-proxy::http::oauth` |

### 22.2 Still open

1. **Registry availability:** `aircurtain` vs `aircurtain-mcp` per registry (crates.io, npm, winget, scoop, Homebrew); GitHub org; domain; trademark search. Gate: before Phase 1.
2. **Copyright holder** for `LICENSE` (a person or a company).
3. **Code-signing route:** Azure Trusted Signing vs an OV/EV certificate (cost, identity verification lead time). Start in Phase 0, because verification can take weeks.
4. **Deny style for `tools/call`:** `tool_error` (recommended, lets the LLM self-correct) vs `rpc_error`.
5. **Retention defaults:** 7 days / 1 GiB.
6. **Whether `wrap` should ever guess the era when probing is ambiguous.** Recommendation: never guess; follow the host.
