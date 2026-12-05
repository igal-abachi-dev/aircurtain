# aircurtain hub API (`ac-api`)

**Version:** v1 · **Base URL:** `http://127.0.0.1:{port}/api/v1` · **Default port:** 6274 (the next ten are tried when it is taken) · **Format:** JSON

The hub is the local HTTP and WebSocket server behind the aircurtain UI. Everything the UI shows and does goes through this API, so scripts and other tools can use it too: list sessions, search frames, replay a call, approve a held call, pin a catalog item, edit the policy.

The request and response types are Rust structs in `crates/ac-api/src/dto.rs`. `cargo xtask gen-ts` generates `ui/src/lib/api/types.ts` from them, so the UI and this page describe the same shapes. The examples below were recorded from a real hub.

- [How the hub attaches to MCP sessions](#how-the-hub-attaches-to-mcp-sessions)
- [Authentication and security](#authentication-and-security)
- [Conventions](#conventions)
- Endpoints: [Health](#health) · [Sessions](#sessions) · [Frames](#frames) · [Replay](#replay) · [Approvals](#approvals) · [Mocks](#mocks) · [Catalog and lock](#catalog-and-lock) · [Policy](#policy) · [Bench](#bench)
- [WebSocket: the live feed](#websocket-the-live-feed)
- [The control API (per process)](#the-control-api-per-process)
- [Schemas](#schemas)
- [Errors the MCP client sees](#errors-the-mcp-client-sees)

## How the hub attaches to MCP sessions

aircurtain sits between an MCP host and an MCP server. Each `wrap` (stdio) or `proxy` (Streamable HTTP) process runs one or more **sessions**. A session never talks to the hub directly. The two connect through the trace database and a small control API:

```
 MCP host ──stdio──► aircurtain wrap ──────► MCP server        MCP client ─HTTP─► aircurtain proxy ──► MCP server
                      │  session actor                                             │  session actor
                      │  ControlEndpoint ◄──────────────┐                          │  ControlEndpoint ◄──┐
                      ▼                                 │                          ▼                     │
              ┌───────────────────── traces.db (SQLite, WAL) ─────────────────────────┐                  │
              │ sessions (control_addr, control_token) · frames · findings · holds …  │                  │
              └───────────────────────────────┬───────────────────────────────────────┘                  │
                                              │ read (pool) + tail (75 ms)                               │
                                              ▼                                                          │
                     hub: 127.0.0.1:6274  /api/v1/**  /api/v1/stream  SPA ── replay · approve · mocks ───┘
                                              ▲
                                 browser UI · scripts · aircurtain CLI
```

1. **Every process writes the same database.** Each session writes its row, frames, findings, catalog snapshots and holds into `<data dir>/traces.db`. Its row includes the address and token of the process's **control endpoint**.
2. **One process hosts the hub.** The first `wrap` started without `--headless`, or `aircurtain inspect`, binds port 6274 (or one of the next ten) and records itself in `<data dir>/hub.json`. A later process finds that hub through `hub.json` and a `GET /api/v1/health` probe, and uses it instead of starting another. `proxy` never hosts a hub; run `aircurtain inspect` to watch proxy sessions.
3. **Reads come from the database.** The hub answers queries from a pool of read-only connections and polls for new frames every 75 ms, so it sees sessions from every process, including ones it didn't start and ones that have ended.
4. **Actions go to the owning process.** Replay, approval decisions and mocks need the running session. The hub looks up the session's `control_addr` and `control_token`, then forwards the request to that process's [control API](#the-control-api-per-process). When the process is gone, the hub answers `409 session_not_live`.

What the hub's **policy endpoints** work on depends on which process hosts it. A `wrap` hub serves that wrap's policy and lockfile. An `inspect` hub uses `mcp-policy.yaml` and `mcp.lock.json` in the directory it was started from.

## Authentication and security

The hub listens on loopback only. Every response carries security headers, and a request must pass these checks in order:

| Check | Applies to | On failure |
| --- | --- | --- |
| `Host` must be `127.0.0.1:{port}` or `localhost:{port}`; an `Origin`, when present, must be `http://` plus one of those | everything | `403` (blocks DNS rebinding and cross-site calls) |
| `Authorization: Bearer <token>` | `/api/**`, except `/api/v1/health` and `/api/v1/stream` | `401 unauthorized` |
| No `OPTIONS` | everything | `405 method_not_allowed` (there is no CORS, ever) |

**Getting the token.** Each hub generates a random 32-byte token when it starts. It's never written to disk; it only appears in the UI link the hub prints on stderr:

```
aircurtain: UI at http://127.0.0.1:6274/#t=65d79c6289d9a89ff2f437d7b53ba45cd7dadbe3987e064588d54eb152dd7b6b
```

The part after `#t=` is the token. It is in the fragment, so a browser never sends it to a server. The WebSocket can't carry an `Authorization` header, so it [authenticates with its first message](#websocket-the-live-feed) instead.

**Response headers** on every answer:

```
Content-Security-Policy: default-src 'self'; connect-src 'self' ws://127.0.0.1:{port} ws://localhost:{port}; img-src 'self' data:; style-src 'self' 'unsafe-inline'
X-Frame-Options: DENY
Referrer-Policy: no-referrer
X-Content-Type-Options: nosniff
```

Any `Access-Control-*` header is removed.

```bash
TOKEN=65d79c62...           # from the printed URL
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:6274/api/v1/sessions
```

## Conventions

- **Times** are microseconds since the Unix epoch (`started_at`, `ts_us`, `expires_at`). Durations are microseconds too (`latency_us`).
- **Ids:** sessions, findings and holds use ULIDs (sortable by time); frames use integers that only grow, which is how paging and the live feed resume.
- **Payloads are redacted.** Frames are stored after secrets are blanked (`[REDACTED]`, `[REDACTED:<kind>]`); the API never returns more than the store has. A session's `control_token` is never returned.
- **Errors** always have this body; `code` is stable, `error` is for people. Store failures never include SQL text.

```json
{ "error": "no such frame", "code": "not_found" }
```

| Status | `code` | When |
| --- | --- | --- |
| 400 | `bad_request` | A malformed query, path or body. |
| 401 | `unauthorized` | Missing or wrong token. |
| 404 | `not_found` | Unknown endpoint, or an unknown session, frame, hold or mock. |
| 405 | `method_not_allowed` | `OPTIONS`. |
| 409 | `session_not_live`, `use_sandbox`, `hold_not_pending`, `no_policy`, `conflict` | The action needs a running session, a pending hold or a policy; or a compare-and-swap lost. |
| 422 | `invalid_op`, `not_surgical`, `invalid_lockfile`, `not_a_tool_call` | The request is well-formed but can't be applied. |
| 500 | `store_error`, `io_error`, `internal` | Something failed inside the hub. |
| 502 | `control_error` | The session's process gave an unexpected answer. |
| 503 | `store_unavailable`, `no_lockfile` | The hub has no trace database, or no lockfile path. |

---

## Health

### `GET /api/v1/health`

Identifies the hub. No token needed; other aircurtain processes use it to find a running hub.

**200**

```json
{ "name": "aircurtain", "version": "0.0.1", "pid": 20364 }
```

---

## Sessions

### `GET /api/v1/sessions`

Sessions, newest first.

| Query | Type | Default | Description |
| --- | --- | --- | --- |
| `live` | boolean | `false` | Only sessions that haven't ended. |
| `limit` | integer | 100 | At most this many. |

**200** · [`Session`](#session)`[]`

```json
[
  {
    "id": "01M93T2NHJ2QJFEG3Y8S5ZR6CH",
    "name": "fixture",
    "mode": "wrap",
    "policy_mode": "policy",
    "down_transport": "stdio",
    "up_transport": "stdio",
    "upstream": "D:\\aircurtain\\target\\debug\\ac-fixture.exe",
    "era": "legacy",
    "protocol_version": "2025-11-25",
    "client_info": { "name": "docs-demo", "version": "1.0" },
    "server_info": { "name": "ac-fixture", "version": "0.0.1" },
    "pid": 37452,
    "live": false,
    "replayable": false,
    "unsafe_flags": null,
    "started_at": 1796498085496129,
    "ended_at": 1796498085508398,
    "exit_code": 0
  }
]
```

### `GET /api/v1/sessions/{id}`

One session. **200** · [`Session`](#session) · **404** `not_found`

---

## Frames

A frame is one JSON-RPC message as aircurtain saw it, in either direction.

### `GET /api/v1/frames`

Searches frames, newest first, a page at a time. All filters are optional and combine with AND.

| Query | Type | Description |
| --- | --- | --- |
| `session` | string | One session's frames. |
| `q` | string | Full-text search over method, name and body (SQLite FTS5; the first 64 KiB of each payload are indexed). |
| `method` | string | Exact method, e.g. `tools/call`. |
| `name` | string | Exact tool, prompt or resource URI. |
| `status` | string | `allowed`, `mutated`, `denied`, `held`, `mocked`, `synthetic` or `dropped`. |
| `before` | integer | Paging cursor: pass the previous page's `next_before`. |
| `limit` | integer | Page size; default 100, at most 500. |

**200** · [`FramePage`](#framepage)

```bash
curl -s -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:6274/api/v1/frames?q=slow&status=denied"
```

```json
{
  "items": [
    {
      "id": 8,
      "session_id": "01M93T2NHJ2QJFEG3Y8S5ZR6CH",
      "seq": 7,
      "ts_us": 1796498085504721,
      "direction": "host_to_server",
      "kind": "request",
      "method": "tools/call",
      "rpc_id": "4",
      "name": "slow",
      "status": "denied",
      "origin": "live",
      "pair_id": null,
      "latency_us": null,
      "size": 103
    }
  ],
  "next_before": null
}
```

### `GET /api/v1/frames/{id}`

One frame with its payloads, the request or response it pairs with, and its findings.

**200** · [`FrameDetail`](#framedetail) · **400** the id isn't a number · **404** `not_found`

This example is a call whose locked parameter was rewritten: `raw` is what the host sent, `final` what the server received.

```json
{
  "frame": {
    "id": 6, "session_id": "01M93T2NHJ2QJFEG3Y8S5ZR6CH", "seq": 5, "ts_us": 1796498085504121,
    "direction": "host_to_server", "kind": "request", "method": "tools/call", "rpc_id": "3",
    "name": "add", "status": "mutated", "origin": "live", "pair_id": 7, "latency_us": null, "size": 109
  },
  "raw": "{\"jsonrpc\": \"2.0\", \"id\": 3, \"method\": \"tools/call\", \"params\": {\"name\": \"add\", \"arguments\": {\"a\": 5, \"b\": 7}}}",
  "body": { "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "add", "arguments": { "a": 5, "b": 7 } } },
  "final": "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"add\",\"arguments\":{\"a\":5,\"b\":1}}}",
  "pair": { "id": 7, "direction": "server_to_host", "kind": "response", "status": "allowed", "latency_us": 706, "...": "..." },
  "findings": [
    {
      "id": "01M93T2NKZZJ2RCF270FYN125T",
      "frame_id": 6,
      "session_id": "01M93T2NHJ2QJFEG3Y8S5ZR6CH",
      "layer": "policy",
      "rule": "param_override_overwritten",
      "severity": "medium",
      "action": "mutated",
      "message": "tool 'add': the host's value for locked parameter 'b' was replaced",
      "detail": { "tool": "add", "param": "b" }
    }
  ]
}
```

---

## Replay

### `POST /api/v1/sessions/{id}/replay`

Sends a recorded request again, optionally edited, and returns the server's answer. The hub forwards it to the session's process. The replayed request runs through the same pipeline as a live call (floor, policy, holds), gets a fresh id, and is recorded with `origin: "replay"`. Its answer goes only to the caller, never to the host.

| Target | What happens |
| --- | --- |
| `live` (default) | Through the running session, on its existing connection to the server. |
| `sandbox` | In a fresh copy of the server, started by the session's process and set up with the recorded era and capabilities. Use it for lifecycle methods such as `initialize`, or to keep the live server's state untouched. |

Both targets need the session's process to be running.

**Body** · [`ReplayRequest`](#replayrequest)

```json
{
  "frame_id": 6,
  "request": { "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "add", "arguments": { "a": 1, "b": 2 } } },
  "target": "live"
}
```

**200** · [`ReplayResponse`](#replayresponse)

```json
{
  "synthetic_id": "ac~1f3a9c20~7",
  "response": { "jsonrpc": "2.0", "id": 3, "result": { "content": [{ "type": "text", "text": "2" }] } },
  "pid": null
}
```

| Status | `code` | When |
| --- | --- | --- |
| 400 | `bad_request` | The body isn't a `ReplayRequest`, or the request isn't valid JSON-RPC. |
| 404 | `not_found` | No such session. |
| 409 | `session_not_live` | The session has ended, or its process can't be reached. |
| 409 | `use_sandbox` | A lifecycle method was sent to `live`. |
| 502 | `control_error` | The process gave an unexpected answer, or the replay failed or timed out there. |

---

## Approvals

A `tools/call` whose policy rule has `hold:` waits for a person. These endpoints list and decide the waiting calls; `aircurtain approve` and `aircurtain deny` do the same from a terminal.

### `GET /api/v1/approvals`

Pending holds of live sessions, oldest first.

**200** · `{ "items": `[`Approval`](#approval)`[] }`

```json
{
  "items": [
    {
      "hold_id": "01M93V8Q4C6W0Z9R2K7T1B5XJE",
      "session_id": "01M93T2NHJ2QJFEG3Y8S5ZR6CH",
      "server": "github",
      "tool": "create_pull_request",
      "args": { "owner": "acme-corp", "repo": "api", "title": "Fix login", "token": "[REDACTED]" },
      "rule": "create_pull_request",
      "on_timeout": "deny",
      "created_at": 1796498085504121,
      "expires_at": 1796498205504121
    }
  ]
}
```

### `POST /api/v1/approvals/{hold_id}`

Decides one hold. The hub forwards the decision to the session's process.

**Body**

| Field | Type | Description |
| --- | --- | --- |
| `decision` | `"approve"` \| `"deny"` | Required. |
| `edited_args` | object | With `approve`: send these arguments instead. The edited call goes through every floor and policy check again, so it can still be denied. |

`args` in the list are the stored, redacted copy. If you send back a `[REDACTED]` placeholder untouched, the original value is restored. A placeholder you changed, or one that no longer matches, is refused with `400`, so a placeholder never reaches the server.

```json
{ "decision": "approve", "edited_args": { "owner": "acme-corp", "repo": "api", "title": "Fix login (reviewed)", "token": "[REDACTED]" } }
```

| Status | `code` | When |
| --- | --- | --- |
| 204 | | Decided. |
| 400 | `bad_request` | Bad body, `edited_args` not an object, or a changed placeholder. |
| 404 | `not_found` | No such hold. |
| 409 | `hold_not_pending` | Already decided or timed out. |
| 409 | `session_not_live` | The session's process is gone. |
| 502 | `control_error` | Unexpected answer from the process. |

---

## Mocks

A mock answers a matching `tools/call` without contacting the server; the frame is recorded with status `mocked`. Mocks live in the session's process: these endpoints change them at run time, and `--mocks FILE` loads them at startup.

### `POST /api/v1/sessions/{id}/mocks`

Adds, toggles or removes a mock in a running session. A body without `op` adds one; the hub fills in a generated `id` and the session's server name.

**Body** (add)

| Field | Type | Description |
| --- | --- | --- |
| `tool` | string | Required. The tool to answer. |
| `result` | object | Required. The `tools/call` result to answer with. |
| `args` | `{ "exact": {...} }` \| `{ "subset": {...} }` | Which arguments match; absent matches every call. |
| `server` | string | Defaults to the session's server. |
| `id` | string | Defaults to `mock_<ULID>`; an existing id is replaced. |
| `enabled` | boolean | Default `true`. |

Other operations: `{ "op": "toggle", "id": "...", "enabled": false }` (flips the state when `enabled` is absent) and `{ "op": "remove", "id": "..." }`.

```json
{ "tool": "get_weather", "args": { "subset": { "city": "Oslo" } }, "result": { "content": [{ "type": "text", "text": "-3 °C, snow" }] } }
```

**200** `{ "id": "mock_01M93W..." }` · **400** `bad_request` · **404** no such session · **409** `session_not_live`

### `DELETE /api/v1/mocks/{id}`

Removes a mock from whichever live session has it. **204** · **404** `not_found`

---

## Catalog and lock

### `GET /api/v1/catalog/{server}`

A server's catalog from the latest recorded definitions, with each item's pin state against `mcp.lock.json` and what the hub's policy does with it.

**200** · [`Catalog`](#catalog)

```json
{
  "server": "fixture",
  "lock_sha": "35c12955e0b195025bbc16445bd8bf7c57aaca8b794f4d32e2c2e3ccf2483465",
  "items": [
    {
      "kind": "tool",
      "key": "echo",
      "definition": { "name": "echo", "description": "Echo text back", "inputSchema": { "...": "..." } },
      "pinned_definition": { "name": "echo", "description": "Echo the text", "inputSchema": { "...": "..." } },
      "lock": { "state": "mismatch", "fields": ["description"] },
      "policy": "allowed",
      "token_estimate": null,
      "lint": []
    }
  ]
}
```

`lock.state` is `pinned`, `mismatch` (with the changed `fields`), `new` (the server is pinned but this item isn't) or `unpinned`. `policy` is `allowed`, `hidden` (not listed) or `denied` (`allow: false`). It reflects the policy of the process hosting the hub, which can differ from the policy a session runs with; a hub without a policy reports `allowed` for everything.

### `POST /api/v1/lock/pin`

Pins, re-pins or unpins items in `mcp.lock.json` from the latest recorded definitions. This is what the UI's **Pin** button does after you review a change. The write is a compare-and-swap: send the `lock_sha` you were shown, and the write is refused if the file changed since.

**Body** · [`PinRequest`](#pinrequest)

```json
{ "server": "fixture", "kind": "tool", "name": "echo", "base_sha": "35c12955e0b1...", "unpin": false }
```

`"name": "*"` pins every item of the server. Use `"base_sha": null` when there is no lockfile yet.

**200** `{ "sha": "<new file hash>", "changed": 1 }`

| Status | `code` | When |
| --- | --- | --- |
| 404 | `not_found` | Nothing recorded for that server or item. |
| 409 | `conflict` | The file no longer hashes to `base_sha`; reload and retry. |
| 422 | `invalid_lockfile` | The existing file doesn't parse. |
| 503 | `no_lockfile` | The hub has no lockfile path. |

The file is written atomically. A running session verifies against the lockfile it loaded at startup, so restart it to enforce the new pins.

---

## Policy

### `GET /api/v1/policy`

The policy the hub is serving.

**200** · [`Policy`](#policy-1)

```json
{
  "path": "D:\\work\\project\\mcp-policy.yaml",
  "sha": "9b1f...",
  "mode": "policy",
  "servers": [{ "name": "github", "tool_rules": ["get_*", "create_pull_request"], "allows_everything": false }],
  "errors": []
}
```

`mode` is `dev`, `policy`, `locked` or `monitor`. `errors` holds the diagnostics of a file that failed to load, each with `file`, `line`, `column`, `message` and `rule`. Without a policy file, `mode` is `dev` and the other fields are empty.

### `POST /api/v1/policy/preview`

Shows what a list of edits would do to `mcp-policy.yaml`, without writing anything. The edits are text splices that keep comments and formatting. When the file's shape doesn't allow a safe splice, the answer is a snippet to paste by hand.

**Body** `{ "ops": `[`PolicyOp`](#policyop)`[] }`

```json
{ "ops": [{ "op": "allow_tool", "server": "fixture", "tool": "slow" }] }
```

**200**, either:

```json
{ "kind": "patch", "new_text": "version: 1\n...", "diff": "--- mcp-policy.yaml\n+++ mcp-policy.yaml\n@@ ...", "base_sha": "9b1f..." }
```

```json
{ "kind": "snippet", "yaml": "slow:
  allow: true
", "reason": "<why no safe splice was possible>", "base_sha": "9b1f..." }
```

**409** `no_policy` (dev mode: create `mcp-policy.yaml` first) · **422** `invalid_op`

### `POST /api/v1/policy/apply`

Writes the edits, but only if the file still hashes to `base_sha` from the preview. The old file is backed up first, and the new one is written atomically. The running policy then reloads.

**Body** `{ "ops": PolicyOp[], "base_sha": "9b1f..." }` · **200** `{ "sha": "<new hash>" }`

**409** `conflict` (the file changed since the preview) or `no_policy` · **422** `not_surgical` (no safe splice: use the preview's snippet) or `invalid_op`

### `POST /api/v1/policy/explain`

A dry run of one `tools/call` through the real floor and policy interceptors, against the latest recorded catalog. Nothing reaches a server. The CLI equivalent is `aircurtain policy explain`.

**Body** `{ "server": "fixture", "tool": "add", "args": { "a": 1, "b": 2 } }`

**200** · [`ExplainResponse`](#explainresponse)

```json
{
  "steps": [
    { "stage": "floor_pre", "interceptor": "frame_guard", "verdict": "allow", "rule": null, "message": null },
    { "stage": "policy", "interceptor": "tool_access", "verdict": "allow", "rule": null, "message": null },
    { "stage": "policy", "interceptor": "cel_rules", "verdict": "deny", "rule": "small-numbers", "message": "a must be under 100" }
  ],
  "final": {
    "outcome": "answered",
    "reply": { "jsonrpc": "2.0", "id": "explain-call", "result": { "content": [{ "type": "text", "text": "a must be under 100" }], "isError": true } }
  },
  "findings": [
    { "id": "01M93T86CNCASNRWF0DXCD3JTD", "layer": "policy", "rule": "small-numbers", "severity": "medium", "action": "denied", "message": "a must be under 100" }
  ],
  "visible_tools": ["echo", "add"]
}
```

`final.outcome` is `forwarded` (with the `request` the server would receive), `answered` (with the `reply` the host would get), `dropped` or `held`.

---

## Bench

### `GET /api/v1/bench/runs`

Chaos and model benchmark runs, newest first. `?limit=` defaults to 50, at most 500. **200** `[ BenchRun ]`, where each run has `id`, `suite`, `kind` (`chaos` or `llm`), `git_sha`, `seed`, `n`, `k`, `config`, `summary`, `started_at` and `ended_at`.

### `GET /api/v1/bench/runs/{id}`

One run and its trials (by case, then attempt). Each trial has `case_id`, `attempt`, `passed`, `outcome`, `latency_us`, `faults`, `failure` and `frame_ids`. **404** `not_found`

### `POST /api/v1/bench/export-case`

Turns a recorded `tools/call` (the request frame, or its response) into a `bench.yaml` case to paste into a suite.

**Body** `{ "frame_id": 6 }`

**200**

```json
{
  "yaml": "- id: add-6\n  call: { tool: \"add\", args: {\"a\":5,\"b\":7} }\n  expect: { no_error: true, output_schema_valid: true }\n",
  "case": { "id": "add-6", "call": { "tool": "add", "args": { "a": 5, "b": 7 } }, "expect": { "no_error": true, "output_schema_valid": true } },
  "server": "fixture"
}
```

**404** `not_found` · **422** `not_a_tool_call`

---

## WebSocket: the live feed

### `GET /api/v1/stream` (upgrade)

New frames, findings, sessions, holds and policy reloads as they happen, from every process writing the database.

1. Connect to `ws://127.0.0.1:{port}/api/v1/stream`. The connection needs no header, but `Host` and `Origin` are still checked.
2. Within **5 seconds**, send the token. Otherwise the socket closes with code **4401**.

   ```json
   { "type": "auth", "token": "65d79c62..." }
   ```

3. The hub answers `{ "type": "ready" }`.
4. Subscribe to one session, or to all of them with `null`. `since` asks for the stored frames above that id first, so a reconnecting client misses nothing:

   ```json
   { "type": "subscribe", "session": null, "since": 120 }
   ```

5. The backlog arrives, then `{ "type": "subscribed", "last": 128 }`, then live events.

**Events** (hub to client, tagged by `type`):

| `type` | Fields | Meaning |
| --- | --- | --- |
| `ready` | | Authenticated; send `subscribe`. |
| `subscribed` | `last` | The backlog is done; `last` is the highest frame id so far. |
| `frame` | `frame` ([`FrameRow`](#framerow)) | A frame was stored. |
| `finding` | `finding` ([`Finding`](#finding)) | A finding was recorded. |
| `session_up` | `session` ([`Session`](#session)) | A session started or changed. |
| `session_down` | `session_id`, `ended_at`, `exit_code` | A session ended. |
| `hold_pending` | `hold_id`, `session_id`, `frame_id`, `summary` | A call waits for approval (`summary` is `server.tool`). |
| `hold_resolved` | `hold_id`, `session_id`, `decision` | `approved`, `edited`, `denied`, `timed_out` or `cancelled`. |
| `catalog_changed` | `server`, `kind` | A server's `tools`, `prompts` or `resources` changed. |
| `lock_alert` | `session_id`, `message` | Locked mode blocked a drifted item. |
| `policy_reloaded` | `ok`, `message` | The policy file reloaded; `message` holds the error when `ok` is false. |
| `dropped` | `n` | The client fell behind and `n` events were lost. The hub re-reads from the database after the client's last frame, so frames still arrive. |

Frames are de-duplicated per client (by the last 4,096 ids), so the backlog and the live feed never repeat one.

```js
const ws = new WebSocket(`ws://127.0.0.1:6274/api/v1/stream`);
ws.onopen = () => ws.send(JSON.stringify({ type: 'auth', token }));
ws.onmessage = ({ data }) => {
  const event = JSON.parse(data);
  if (event.type === 'ready') ws.send(JSON.stringify({ type: 'subscribe', session: null, since: null }));
  if (event.type === 'hold_pending') console.log('approval needed:', event.summary);
};
```

---

## The control API (per process)

Every `wrap` and `proxy` process serves a small control API for its own sessions. The hub and the CLI (`replay`, `approve`, `deny`) call it, and its address and token are in the session's database row. It is internal: use the hub endpoints above, which find the right process for you. It is documented here because it is what the hub forwards to.

- **Bind:** `127.0.0.1:<random port>`, one per process.
- **Auth:** `Authorization: Bearer <control_token>`, compared in constant time. A random token per process, stored in the session row (the hub API never returns it). A wrong `Host` header gets `403`.

| Endpoint | Body | Answers |
| --- | --- | --- |
| `POST /control/v1/replay` | `{ "request": {...}, "target": "live" \| "sandbox", "original_frame_id": n }` | `200` [`ReplayResponse`](#replayresponse) · `400` invalid request · `409` lifecycle method sent live · `501` sandbox unavailable · `502` failed · `504` timed out |
| `POST /control/v1/holds/{id}` | `{ "decision": "approve" \| "deny", "edited_args": {...} }` | `204` · `400` · `404` unknown hold · `503` session ended |
| `POST /control/v1/mocks` | a mock rule, or `{ "op": "toggle" \| "remove", "id": ... }` | `202` · `400` · `503` session ended |
| `POST /control/v1/shutdown` | none | `202`: the process shuts down in order (stop reading the host, stop the server tree, flush the trace) |

---

## Schemas

### Session

| Field | Type | Description |
| --- | --- | --- |
| `id` | string | ULID. |
| `name` | string? | The server name (`--name` or the host config key). |
| `mode` | string | `wrap`, `bridge`, `proxy` or `bench`. |
| `policy_mode` | string | `dev`, `policy`, `locked` or `monitor`. |
| `down_transport`, `up_transport` | string? | `stdio` or `http`. |
| `upstream` | string? | The server command or URL, with secrets redacted. |
| `era` | string? | `legacy` or `modern`. |
| `protocol_version` | string? | The negotiated version. |
| `client_info`, `server_info` | object? | As the host and server sent them. |
| `pid` | integer? | The aircurtain process. |
| `live` | boolean | Hasn't ended. |
| `replayable` | boolean | Live and registered a control endpoint. |
| `unsafe_flags` | any? | `--unsafe-*` flags in effect. |
| `started_at`, `ended_at` | integer, integer? | µs since the epoch; `ended_at` is `null` while live. |
| `exit_code` | integer? | The server's exit code. |

### FrameRow

| Field | Type | Description |
| --- | --- | --- |
| `id` | integer | Grows monotonically; the paging and live-feed cursor. |
| `session_id` | string | |
| `seq` | integer | Order within the session. |
| `ts_us` | integer | When it was seen. |
| `direction` | string | `host_to_server` or `server_to_host`. |
| `kind` | string | `request`, `response`, `notification`, `batch` or `invalid`. |
| `method` | string? | For a response, the method of its request. |
| `rpc_id` | string? | The JSON-RPC id, as text. |
| `name` | string? | Tool, prompt or resource URI. |
| `status` | string | `allowed`, `mutated`, `denied`, `held`, `mocked`, `synthetic` or `dropped`. |
| `origin` | string | `live`, `replay`, `bench`, `mock` or `refresh`. |
| `pair_id` | integer? | The matching request or response. |
| `latency_us` | integer? | On responses: time since the request. |
| `size` | integer | Bytes as received. |

### FramePage

`{ "items": FrameRow[], "next_before": integer | null }`

### FrameDetail

| Field | Type | Description |
| --- | --- | --- |
| `frame` | FrameRow | |
| `raw` | string | The received bytes, redacted; truncated above 1 MiB with a marker. |
| `body` | any? | `raw` parsed, when it is complete JSON. |
| `final` | string? | The bytes actually forwarded, when they differ (a mutated frame). |
| `pair` | FrameRow? | The linked request or response. |
| `findings` | Finding[] | In the order they were recorded. |

### Finding

| Field | Type | Description |
| --- | --- | --- |
| `id` | string | ULID; also returned to the MCP client in `error.data.aircurtain.finding`. |
| `frame_id` | integer? | |
| `session_id` | string | |
| `layer` | string | `floor`, `policy`, `callout` or `internal`. |
| `rule` | string | e.g. `call_target_hidden`, `lock_mismatch`, `mrtr_tamper`, or a CEL rule's `id`. |
| `severity` | string | `info`, `low`, `medium`, `high` or `critical`. |
| `action` | string | What was done: `allowed`, `mutated`, `denied`, `held`, `dropped`, `would_deny`, `redacted`, `annotated` or `stripped`. |
| `message` | string | |
| `detail` | any? | Rule-specific data. |

### ReplayRequest

| Field | Type | Description |
| --- | --- | --- |
| `request` | object | Required. The JSON-RPC request to send, edited or not. |
| `target` | `"live"` \| `"sandbox"` | Default `live`. |
| `frame_id` | integer? | The recorded frame it replays; links the two in the trace. |

### ReplayResponse

| Field | Type | Description |
| --- | --- | --- |
| `synthetic_id` | string \| number \| null | The id the request carried upstream (`ac~<salt>~<n>`). |
| `response` | object | The server's response frame. |
| `pid` | integer? | The sandbox server's process id. |

### Approval

| Field | Type | Description |
| --- | --- | --- |
| `hold_id`, `session_id` | string | |
| `server`, `tool` | string | |
| `args` | object | The call's arguments, redacted. |
| `rule` | string | The policy tool rule that asked for approval: its name or glob. |
| `on_timeout` | `"allow"` \| `"deny"` | What happens when nobody decides. |
| `created_at`, `expires_at` | integer? | µs since the epoch. |

### Catalog

`{ "server": string, "items": CatalogItem[], "lock_sha": string | null }`, where each `CatalogItem` has `kind` (`tool`, `prompt`, `resource`, `resource_template`), `key`, `definition`, `pinned_definition`, `lock` (`{ "state": "pinned" | "new" | "unpinned" }` or `{ "state": "mismatch", "fields": string[] }`), `policy` (`allowed`, `hidden`, `denied`), `token_estimate` and `lint`.

### PinRequest

| Field | Type | Description |
| --- | --- | --- |
| `server` | string | Required. |
| `kind` | string? | `tool`, `prompt`, `resource` or `resource_template`; ignored for `*`. |
| `name` | string | The item, or `*` for all of them. |
| `base_sha` | string \| null | The `lock_sha` you saw; `null` when there is no lockfile. |
| `unpin` | boolean | Remove the pin instead. Default `false`. |

### Policy

`{ "path": string?, "sha": string?, "mode": string, "servers": [{ "name", "tool_rules": string[], "allows_everything": boolean }], "errors": [{ "file", "line", "column", "message", "rule"? }] }`

### PolicyOp

Tagged by `op`:

| `op` | Fields | Effect |
| --- | --- | --- |
| `allow_tool` | `server`, `tool` | `servers.<server>.tools.<tool>.allow: true` |
| `deny_tool` | `server`, `tool` | `…allow: false` |
| `lock_param` | `server`, `tool`, `param`, `value`, `hide` | `…params.<param>: { lock: <value>, hide: <hide> }`; `param` may be a JSON Pointer (`/filter/tenant`) |
| `add_cel_rule` | `server`, `tool`, `id`, `rule`, `message`? | Appends to `…when` |
| `add_server` | `server`, `block_yaml` | Adds `servers.<server>` with that body (comments kept) |

### ExplainResponse

| Field | Type | Description |
| --- | --- | --- |
| `steps` | `{ stage, interceptor, verdict, rule?, message? }[]` | Every interceptor call in order. `stage` is `floor_pre`, `policy`, `floor_post` or `callout`; `verdict` is `allow`, `mutate`, `deny`, `respond` or `hold`. |
| `final` | object | `{ outcome: "forwarded", request }`, `{ outcome: "answered", reply }`, `{ outcome: "dropped" }` or `{ outcome: "held" }`. |
| `findings` | object[] | The call's findings. |
| `visible_tools` | string[] | The tools the host would see after the policy. |

---

## Errors the MCP client sees

This section isn't about the hub API. It covers what aircurtain returns **on the MCP connection** when it refuses something, so a host, an agent or a test can tell its refusals from the server's own errors. Codes come from the JSON-RPC implementation range; `data.aircurtain` names the rule, the layer and the finding to look up in the trace.

```json
{
  "jsonrpc": "2.0",
  "id": 4,
  "error": {
    "code": -32010,
    "message": "slow is hidden by mcp-policy.yaml",
    "data": { "aircurtain": { "rule": "call_target_hidden", "layer": "floor", "finding": "01M93T2NM08EERXKDVF320NC08" } }
  }
}
```

| Code | Name | Meaning |
| --- | --- | --- |
| -32700 | parse error | Not strict JSON: duplicate keys, invalid UTF-8, too deep. |
| -32600 | invalid request | Duplicate in-flight id, a batch outside protocol 2025-03-26, a bad envelope. |
| -32602 | invalid params | |
| -32603 | internal error | For example, a panic inside an interceptor (the frame is denied, the session continues). |
| -32010 | `AC_POLICY_DENIED` | Denied by the policy, or the item is hidden from this host. |
| -32011 | `AC_LOCK_VIOLATION` | A call to an item that changed since it was pinned, isn't pinned in locked mode, or was blocked. |
| -32012 | `AC_FRAME_LIMIT` | A size, depth or in-flight cap was exceeded. |
| -32013 | `AC_TIMEOUT` | An approval timed out, or `--upstream-timeout` passed. |
| -32014 | `AC_UPSTREAM_UNAVAILABLE` | The server process died, an HTTP request failed, or a catalog refresh failed. Over HTTP, `data.aircurtain` adds `httpStatus` and `wwwAuthenticate`. |
| -32015 | `AC_EGRESS_BLOCKED` | A URL argument points somewhere private, or a path is outside its allowlist. |
| -32020 | header mismatch | Modern HTTP: an `Mcp-*` header disagrees with the body (HTTP 400). |

With `defaults.deny_style: tool_error` (the default), a policy deny of a `tools/call` (an unlisted tool, a failed `when:` rule, a locked parameter, a denied approval) is delivered as a tool result with `isError: true` instead, so the model reads the reason and can adjust. Floor denies, such as a call to a hidden or drifted tool, are always JSON-RPC errors.
