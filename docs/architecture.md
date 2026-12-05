# Architecture

See [the implementation plan](../plan.md#4-architecture) for the engineering rules, pipeline and deployment topologies.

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

The rest of this page explains how the three core crates work inside: `ac-engine` (what decides about a frame), `ac-store` (where traces go) and `ac-proxy` (how frames move). It describes the code as built; where the code refines the plan, the code wins, and the module docs (`//!` at the top of each file) have the details.

**One frame's journey.** The host writes a request. The down link (`StdioDown` or `HttpDown`) parses it strictly and hands it to the session actor. The actor runs it through the engine's pipeline with a `FrameCtx`. The outcome is forward, reply, drop or park. A forwarded frame goes out on the up link (`StdioUp` or `HttpUp`), and the server's answer takes the same way back through the pipeline's server-to-host hooks. Every frame the pipeline sees becomes a `TraceEvent`, which the store writer saves.

## ac-engine: the pipeline and policy engine

`ac-engine` has no I/O of its own. It gets parsed frames and returns decisions, which makes it easy to test and lets `policy explain` run the real interceptors on a frame that never reaches a server.

### Frames, events and hooks

`ac-proto` parses every message with a strict JSON reader: duplicate keys, invalid UTF-8, excessive depth and oversized frames are refused before anything else sees them, and the link answers `-32700` itself. A parsed `Frame` is split into **events** by what it means, not by its JSON shape, and each event kind is a **hook** interceptors can subscribe to:

| Hook | Event |
| --- | --- |
| `ClientRequest` | a request from the host (`tools/call`, `tools/list`, …) |
| `ServerResult` | a server's result for one of those |
| `ServerRequest` | a server asking the host: a legacy JSON-RPC request (sampling, elicitation, roots) or one entry of a modern `input_required` result |
| `ClientResponse` | the host's answer: a legacy response or one `inputResponses` entry |
| `Notification` | a notification, either way |
| `Frame` | the whole frame once, before its events, including batches and invalid frames, which have no events |

The same event model covers both protocol eras: a legacy elicitation request and a modern `inputRequests` entry are both a `ServerRequest`, so one rule governs both.

### The pipeline

An `Interceptor` names a **stage**, declares its **interest** (which hooks, which methods) and implements the hooks it needs. Each call gets a `FrameCtx` (the session view, the catalog, the policy snapshot and lockfile pinned for this frame, the pending request a response answers, and the findings so far) and returns a **verdict**:

| Verdict | Effect |
| --- | --- |
| `Allow` | continue unchanged |
| `Mutate(body)` | replace the body; later interceptors see the new body |
| `Deny` | stop; answer the sender with an error (a JSON-RPC error, or a tool error the model can read, per `deny_style`); a denied notification is dropped |
| `Respond(result)` | stop; answer the sender with this result (mocks) |
| `Hold` | park the frame until a decision; requests only |

Stages run in a fixed order:

```
FloorPre ──► Policy ──► FloorPost ──► Callout
(sublayer 1)  (sublayer 2) (sublayer 1)  (sanitizer · hold · mock · chaos)
```

The rules that combine verdicts:

1. Stages run in order; inside a stage, interceptors run in registration order.
2. `Deny` and `Respond` short-circuit. The floor runs both **before and after** policy, so nothing in the policy can override it, and FloorPost re-validates whatever policy rewrote.
3. A `Mutate` replaces the working body for everyone after it.
4. A `Hold` parks the frame on its own task, and other frames keep flowing. When the hold resolves, its verdict is applied at the same point and the run continues from there. A hold on anything but a request applies its timeout verdict at once.
5. In `monitor` mode, policy-stage denies become `would_deny` findings. The floor is never relaxed.
6. A panic inside an interceptor is caught per frame (`catch_unwind`) and becomes a floor deny with an internal finding, so one bad rule can't take the session down.
7. Every non-`Allow` verdict leaves a finding, and its id is echoed to the client in `error.data.aircurtain.finding`, so a refusal can be traced to the exact rule.

**Fast path.** When the pipeline is built (and on every policy reload), it precomputes an index from (hook, method) to the interceptors that asked for it. A `tools/call` touches only the interceptors that care about `tools/call`.

**Budget.** `Pipeline::run` is synchronous. A frame that takes longer than the budget (5 ms in release builds) gets a `perf_budget_exceeded` finding. Nothing is denied for being slow; individual CEL rules have their own hard deadline (below).

**A deny on a response** in either direction still forwards an error with the same id, so the waiting side is never left hanging.

### Modes

| Mode | When | What it enforces |
| --- | --- | --- |
| `dev` | no policy file | only the floor; everything else is observed |
| `policy` | a policy file | the floor and the policy |
| `locked` | `--locked` | policy plus lockfile; anything not pinned is blocked, and the policy file isn't watched for changes |
| `monitor` | `mode: monitor` in the policy | the floor; policy denies are recorded as `would_deny` |

### Sublayer 1: the floor

The floor is the part no policy can relax. Its limits come from built-in defaults plus CLI flags (only flags can loosen it: `--max-frame-bytes`, `--max-inflight`, `--allow-private-net`, `--unsafe-ignore-lock`). A policy's `floor:` block may only tighten it; anything else is a load error naming the key.

| Interceptor | Stage | What it does |
| --- | --- | --- |
| `frame_guard` | FloorPre | Frames that parsed but aren't valid JSON-RPC, and batches outside protocol version 2025-03-26. |
| `inflight_guard` | FloorPre | Duplicate request ids and the in-flight cap. |
| `header_guard` | FloorPre | Modern HTTP: `MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name` and each mirrored `Mcp-Param-*` must agree with the body, which stays the source of truth. A mismatch is `-32020` (HTTP 400). |
| `call_target_guard` | FloorPre | A call may only name an item the verified virtual catalog lists. A cold or expired catalog is refreshed first; unknown is never treated as allowed. |
| `ask_correlation` | FloorPre | A modern retry (`inputResponses`, `requestState`) must answer what the server actually asked, for the same method, name and arguments, with the exact `requestState`; otherwise `mrtr_tamper`. |
| `response_correlation` | FloorPre | A response nobody is waiting for (unsolicited or duplicate) is dropped. |
| `lock_verifier` | FloorPre | Checks every listed item, the server's `instructions` and `serverInfo` against `mcp.lock.json` (below). |
| `unicode_guard` | FloorPre | Tag characters in names, descriptions or schemas: the item is removed and blocked. Zero-width, bidi and control characters: stripped. Invalid tool names and cross-server look-alike names: blocked. |
| `xmcp_header_filter` | FloorPre | Removes tools whose `x-mcp-header` annotations are invalid when the upstream is modern HTTP, as the spec requires of a client. |
| `list_changed_watcher` | FloorPre | A `*/list_changed` marks that kind stale and starts a background re-list through the lock verifier, so a rug pull raises its alert before the host even re-lists. |
| `egress_guard` | FloorPost | SSRF and path checks on the **final** arguments: URL-like arguments must point at the public internet (literal hosts; optional DNS resolution), and path arguments must fall within the allowlist (Windows-aware lexical normalization). |
| `ask_recorder` | FloorPost | Records each `input_required` result the host is about to receive (after policy removed what it denies), for `ask_correlation`. |
| `catalog_commit` | FloorPost | Publishes list results into the catalog, so the call-target allowlist only ever holds what the host was actually shown. |

### The lockfile

`mcp.lock.json` pins each server's tools, prompts, resources and templates, plus its `instructions` and `serverInfo`. An item's pin is `SHA-256(JCS(item minus excluded keys))`, using RFC 8785 canonical JSON, so key order and whitespace never matter, plus one hash per significant field. The per-field hashes let a mismatch say *what* changed (`description`, `inputSchema`) without storing the definitions. The file is written deterministically (sorted keys, two-space indent, trailing newline), so its diffs are small and reviewable.

On every list result, the verifier sorts each item into one of these cases:

- **no lockfile:** trust on first use; an `Info` finding per item, nothing blocked;
- **match:** kept, and unblocked if an earlier listing had drifted;
- **mismatch (a rug pull):** removed from the result and blocked in the catalog, so calls are denied with `-32011`, and a `Critical` finding names the changed fields;
- **new:** hidden in locked mode, otherwise kept with a `Medium` "pending pin" finding;
- **removed:** an `Info` finding.

### The catalog

Each session keeps two views of a server's catalog. The **upstream truth** holds the items as the server sent them, which the lockfile and the store need. The **virtual view** holds what the host was shown after the lock verifier, the Unicode guard and the policy. The call-target allowlist is the virtual view.

Freshness is tracked per item kind (`Cold → Fresh(until) → Stale`): a fresh tool list says nothing about prompts. When a call arrives and its kind's catalog is cold or stale, the session sends a synthetic list request through its own pipeline (single-flight, with a timeout), so the answer is verified like any other and never reaches the host.

### Sublayer 2: the policy

**Loading.** `mcp-policy.yaml` is parsed with serde-saphyr into a document model where every struct rejects unknown fields, and every value whose location matters is kept with its `file:line:col`. That way every error points into the file. Variables are expanded at load time: `${env:NAME}`, `${ctx:key}` and `${workspace}`. A missing variable is an error naming it, never an empty string. The result compiles into an immutable `CompiledPolicy`: lookup tables plus compiled CEL programs. A bad file never becomes a policy.

**Hot reload.** `PolicyStore` keeps the live `CompiledPolicy` behind an `ArcSwap` and reloads it when the file changes. Each frame pins `store.current()` once, so a reload never changes the rules under a frame in flight. A reload that fails keeps the previous policy and reports why. `--locked` doesn't watch the file.

**The interceptors** (all in the Policy stage):

| Interceptor | What it does |
| --- | --- |
| `tool_access` | A `tools/call` or `prompts/get` must be allowed. Resolution: exact name, then the longest matching glob, then the server's `"*"` rule, else **deny**. A server with no entry has every tool denied. |
| `cel_rules` | An allowed tool's `when:` conditions, in order. The first `false` denies with that rule's message; an evaluation error denies too (fail closed). |
| `param_lock` | Parameters the policy fixes. Look-alike keys (case, NFKC, invisible characters) are denied, `on_override` decides what happens to a value the model sent, and the locked value is inserted. With `strict_args`, the final arguments are validated against the upstream schema with no extra keys. A parameter is a top-level name or a JSON Pointer (`/filter/tenant`). |
| `catalog_virtualizer` | The host's view of list results: removes what the policy doesn't allow, and rewrites locked parameters (deleted with `hide: true`, otherwise `const` plus `readOnly`). A tool whose lock can't be enforced, because the parameter isn't reachable through plain `properties`, is removed (fail closed). Modern results get `cacheScope: "private"`. |
| `capability_filter` | The server never learns the host can do what the policy forbids (sampling, URL elicitation, roots). The capabilities are filtered in `initialize` (legacy) or in every request's `_meta` (modern). |
| `server_ask_policy` | What a server may ask the host for. Sampling is denied by default; when allowed, `maxTokens` is capped, `includeContext` forced to `none`, and tools removed. URL elicitation needs an allowed host. Credential-like form fields raise a finding. A denied modern ask is removed from the `input_required` result. |
| `roots_filter` | The host's roots answer keeps only `file://` roots within `roots.expose`. |

### CEL

`when:` rules are [CEL](https://cel.dev) expressions, compiled once at load and evaluated per call. An expression sees:

| Variable | Contents |
| --- | --- |
| `args` | the call's arguments (after parameter locks) |
| `tool` | the tool's definition |
| `server` | `{name}` |
| `client` | the host's `clientInfo` |
| `era` | `"legacy"`, `"modern"` or `"unknown"` |
| `ctx` | the policy's `context` values (strings) |
| `env` | environment variables, limited to `env_allow` |

Extension functions: `glob(s, pattern)`, `path_within(p, roots)` (Windows-aware), `url_host(u)`, `is_public_host(h)`, `json_size(v)` and `sql_read_only(sql, dialect)`. The last one is defense in depth, not a boundary: give a database server a read-only role as well.

```yaml
when:
  - id: tenant-only
    rule: 'args.tenant == ctx.tenant'
    message: "only this tenant"
  - id: no-writes
    rule: 'sql_read_only(args.query, "postgres")'
    message: "read-only queries"
```

CEL must never stall or crash the frame path, so it is bounded:

- **At load:** an expression is at most 16 KiB, 16 nesting levels and 4 nested comprehensions (`all`, `exists`, `map`, `filter`). Parsing runs on a separate thread with a large stack, because the parser recurses and a stack overflow can't be caught.
- **At run time:** each rule has a 2 ms deadline and a cap of one million interpreter steps.
- **On any error,** the rule denies.

### Callouts

Callouts run last, for work beyond a rule lookup.

**The sanitizer** inspects untrusted tool output. It is active for a tool tagged `untrusted_output`, a tool annotated `openWorldHint: true`, or every tool of a server with `sanitizer.all_tools`. It scans `content[].text`, embedded resource text and every string in `structuredContent`:

| Detector | Default action |
| --- | --- |
| `invisible_unicode` | strip |
| `injection` | annotate; block at a score of 0.9 |
| `exfil_links` | neutralize the link (`about:blank#blocked`) |
| `secrets` | redact (`[REDACTED:<kind>]`) |
| `pii` | off (opt-in) |

The injection detector is a weighted phrase list matched over normalized text: NFKC, lowercase, invisible characters removed, whitespace collapsed. Every finding names the phrase that matched. Actions apply in policy and locked mode; in dev and monitor mode the detectors only record findings. A redaction that would leave `structuredContent` invalid against the tool's `outputSchema` blocks the result instead.

This is a second line of defense. A paraphrase, another language, or an instruction spread across fields can get past a phrase list. The strong guarantees are the lockfile (what a server may present) and the policy (which tools and arguments are allowed at all).

**Holds.** A `tools/call` whose rule has `hold:` is parked, as a `Hold` verdict, until a person decides or the timeout applies `on_timeout` (default deny). The `ApprovalBroker` trait is the seam. v1 ships `LocalUiBroker`, which takes decisions from the UI and `aircurtain approve`/`deny` through the session's control endpoint. The broker keeps pending holds in memory, writes their rows to the store, and broadcasts hold events to the UI.

Edit-and-approve sends the whole edited argument object back. Because approvers edit the stored, redacted copy, the broker maps every placeholder left as shown back to the original value. An edit that would still send a placeholder is refused. An approved edit runs through the whole pipeline again, so it can still be denied.

**Mocks** answer a matching `tools/call` from a rule without contacting the server (`--mocks`, or set at run time from the UI). **Chaos** injects seeded faults toward the host (errors, latency, timeouts, reordering, dropped notifications) for `wrap --chaos`. Every decision is `sha256(seed, key, fault)`, so a run repeats exactly for a given seed.

### Telemetry

The pipeline reports through two interfaces:

- `TelemetrySink` receives one `TraceEvent` per frame: the raw and final bytes, status, findings and timing. It is lossy by design; a full queue drops the event rather than delay the frame.
- `StoreControl` carries the writes that must not be lost: session rows, hold rows, catalog snapshots. Its `flush` reports a failed write.

## ac-store: the trace database

Traces live in one SQLite file per user (`<data dir>/traces.db`), shared by every aircurtain process on the machine: each `wrap` a host starts, `proxy`, `bench`, and the UI hub.

### Connections

| Connection | Who | Settings |
| --- | --- | --- |
| **Writer** | one per process, owned by the `StoreWriter` thread | `journal_mode=WAL`, `synchronous=NORMAL`, `foreign_keys=ON`, `busy_timeout=5000`, `temp_store=MEMORY`; on a new file `auto_vacuum=INCREMENTAL` |
| **Readers** | `ReaderPool`, 4 connections | `query_only=ON`, `foreign_keys=ON`, `busy_timeout=5000` |

WAL lets readers work while a writer commits, and many processes can write the same file. `busy_timeout` makes a writer wait for another process's transaction instead of failing.

**The reader pool** is a mutex-guarded list of idle read-only connections. `with_conn(f)` takes one and puts it back afterwards. When all four are busy, it opens a temporary connection instead of waiting. The UI hub and the CLI queries (`inspect`, `export`, `lock` from the trace, `approve`) read through the pool.

**The writer thread** is the only code that writes. It blocks for the first message, then drains up to 511 more or until 25 ms pass, and commits the batch in one `BEGIN IMMEDIATE` transaction. That is one fsync for hundreds of frames. Two entry points feed it:

- `emit` (trace events) only ever `try_send`s into a queue of 8,192. When the queue is full, the event is dropped and counted, so a slow disk never slows a frame.
- `control` (session, hold and catalog rows) waits up to one second for space. `flush` waits until everything before it is committed, and reports an error if any batch since the previous flush failed.

**Before anything is written**, the `Redactor` blanks secrets. Secret headers (`Authorization`, cookies, `X-API-Key`, configured `--header` names) become `[REDACTED]`. So do the values of JSON keys that name a secret (`password`, `apiKey`, `client_secret`, `accessToken`…; matched as whole words, so `maxTokens` isn't), and secret-looking strings (`[REDACTED:<kind>]`). It applies to the raw and final payloads, the headers, and the arguments of held calls. The frames actually forwarded are never touched. Payloads above 1 MiB are truncated with a marker and a `store.truncated` finding; the first 64 KiB of each payload are indexed for search.

### Schema

Migrations are numbered SQL files compiled into the binary (`crates/ac-store/migrations/`). They are applied in order, all pending ones in one transaction, and each is recorded in `schema_migrations`. Every table is `STRICT`.

| Table | One row per | Key columns |
| --- | --- | --- |
| `sessions` | session (a `wrap`, `proxy` or `bench` connection) | `id` (ULID); `mode`; `policy_mode`; transports and the redacted upstream; `era`, `protocol_version`, `client_info`, `server_info`; `pid`; `control_addr`, `control_token` (how the hub reaches a live session); `started_at`, `ended_at`, `exit_code` |
| `frames` | message | `id` (monotonic; the live-feed cursor); `session_id`; `seq`, `ts_us`; `direction`, `kind`; `method`, `rpc_id`, `name` (tool, prompt or URI); `status` (`allowed`, `mutated`, `denied`, `held`, `mocked`, `synthetic`, `dropped`); `origin` (`live`, `replay`, `bench`, `mock`, `refresh`); `pair_id` (request ↔ response); `latency_us`, `size`; `raw` (redacted bytes); `final` (when mutated); `headers` (HTTP, redacted) |
| `frames_fts` | message | full-text index over method, name and body (FTS5, contentless) |
| `findings` | finding | `id`, `frame_id`, `session_id`, `layer`, `rule`, `severity`, `action`, `message`, `detail` |
| `catalog_snapshots` | distinct item definition | `server`, `kind`, `item`, `sha256`, `canonical`, `first_seen`, `last_seen`; unique per (server, kind, item, hash); what the UI's catalog diff and `aircurtain lock` read |
| `holds` | approval hold | `id`, `frame_id`, `session_id`, `status`, `decided_by`, `decided_at`, `edited_args`, `created_at`, `expires_at`, `detail` (redacted) |
| `server_logs` | line of a server's stderr | `session_id`, `ts_us`, `line` |
| `bench_runs` | bench run | `suite`, `kind`, `git_sha`, `seed`, `n`, `k`, `config`, `summary` |
| `bench_trials` | trial of a bench case | `run_id`, `case_id`, `attempt`, `passed`, `outcome`, `latency_us`, `faults`, `failure`, `frame_ids` |

Everything hangs off `sessions` with `ON DELETE CASCADE`, so deleting a session removes its frames, findings, holds and logs. Indexes: `frames(session_id, seq)`, `frames(method, name)`, `findings(frame_id)`, `holds(status)`.

### The live feed and retention

**`DbTail`** is how the UI sees every process at once: it polls for frames with an id above its cursor. Every process writes the same file, so the hub needs no connection to any of them for reading. It reaches a live session through that session's control endpoint only to act: replay, a hold decision, mocks.

**Retention** runs on the writer thread every 10 minutes. It deletes ended sessions older than 7 days, then the oldest ended sessions until the used size is under 1 GiB, then runs `PRAGMA incremental_vacuum` to return the space. A running session is never deleted. The file isn't encrypted, so set retention to suit what your servers return.

## ac-proxy: sessions and transports

`ac-proxy` moves frames. Its links are named by direction: **down** faces the host, **up** faces the server.

```
host ⇄ DownLink ⇄ Session actor ⇄ UpLink ⇄ server
       StdioDown   (pipeline,     StdioUp (child process tree)
       HttpDown     mux, era,     HttpUp  (Streamable HTTP client)
                    catalog)
```

### The session actor

One tokio task owns everything about one downstream connection: the id mux, the era detector, parked frames, deadlines and the up link. Nothing on the frame path is shared, so nothing is locked. Each turn it `select!`s, in this priority order:

1. **expired `--upstream-timeout` deadlines:** the host gets `-32013`, and the server gets a cancel;
2. **control commands:** replay, hold decisions, mocks, shutdown;
3. **resolved parked frames:** holds that were decided, catalog refreshes that finished;
4. **events from the server**;
5. **frames from the host**.

Every channel is bounded (1,024). If the host stops reading, the down writer blocks, the actor stops pulling from the server, and the child process blocks on its own stdout. That is the backpressure, end to end, with no unbounded buffer anywhere.

**`IdMux`.** Host request ids pass through untouched. Requests aircurtain makes itself (catalog refreshes, replays) get namespaced ids, `ac~<salt>~<n>`, which can't collide with a host's. Responses are routed back to whoever asked, and an id is forgotten once answered, which is how `response_correlation` knows a duplicate. Progress tokens are minted the same way, so progress notifications reach the right caller.

**`EraDetector`** works out the protocol era of each connection. A modern host sends `server/discover`, or requests carrying `_meta` with the protocol version. A legacy host sends `initialize`. A host that probes the modern era first and falls back to `initialize` is followed through each step. An unknown version passes with a finding in dev mode and is refused under `--locked`.

**`Bridge`** translates cancellation between bindings. Over HTTP, the modern era cancels by closing the response stream, while the legacy era POSTs `notifications/cancelled`; closing a stream is not a cancellation there.

**The list fetcher** sends cold-start catalog refreshes as synthetic requests through the session itself. Their answers pass the normal server-to-host pipeline, which commits them to the catalog, and never reach the host.

### The down links (toward the host)

- **`StdioDown`:** our stdin is read as NDJSON frames, and a single writer owns stdout. Stdout carries protocol frames only; every diagnostic goes to stderr.
- **`HttpDown`** (`aircurtain proxy`) is a Streamable HTTP server in front of the same actor:
  - Every POSTed request gets a reply route, with its id rewritten to an internal `d~N` (independent clients reuse ids) and restored on the way out.
  - A dispatcher sends each response to its route, progress to the route that minted the token, and anything else to the legacy `GET` stream.
  - **Legacy sessions:** `initialize` mints *our own* session id (a ULID); `GET` opens the server stream and `DELETE` ends the session.
  - **Modern:** one shared session; `GET` and `DELETE` are 405.
  - **Reply type:** a stdio upstream always gets SSE; an HTTP upstream's reply type is mirrored.
  - **`--forward-auth`:** each distinct client `Authorization` header gets a modern session of its own, so users never see each other's catalogs, and idle ones are reaped. An upstream 401 or 403 is answered with the same status and challenge.
  - **`HostOriginGuard`** (shared with the UI hub) refuses any `Host` that isn't configured, and any foreign `Origin`, with 403, which blocks DNS rebinding.

### The up links (toward the server)

**`StdioUp`** spawns the server as a child, with one writer on its stdin and a reader on its stdout.

- **`ProcessTree`** keeps the server and everything it starts together:
  - **Windows:** a Job Object with kill-on-close, no console window, kill-on-drop. The tree dies with aircurtain even if aircurtain itself is killed, so no orphans are left.
  - **Unix:** a process group, signalled as one.
- **`CommandResolver`:** on Windows, npm commands are `.cmd` shims, and running them through `cmd.exe` re-parses the arguments: a JSON or URL argument can break or inject. So a recognized npm shim is resolved to `node.exe` and its JavaScript entry, and any other `.cmd`/`.bat` runs only when every argument is plainly safe.
- **The stderr pump** reads the server's stderr line by line (lossy UTF-8, at most 64 KiB a line, sanitized). It echoes each line to our stderr, which the host keeps as its server log, and sends it to the `server_logs` table; when that queue is full, lines are dropped rather than slowing the server.

**`HttpUp`** is a Streamable HTTP client. Each frame for the server is one POST, on its own task, and whatever comes back (a JSON body or an SSE stream) becomes events for the actor. A failed request becomes a `-32014` error for its id, so the host always gets an answer.

- **Modern era:** the headers are recomputed from the final body (`MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name`, and `Mcp-Param-*` from the upstream tool schema), so a policy rewrite can't desync them. Cancelling drops the response stream.
- **Legacy era:** the `Mcp-Session-Id` from `initialize` goes on every later request, a `GET` stream carries server-initiated frames, cancellation is a POSTed notification, and shutdown sends `DELETE`.
- **Authorization:**
  - **Static `--header`s:** `${env:NAME}` is expanded once, the values are never logged, and their names go to the redactor.
  - **OAuth:** discovery from the 401 challenge, dynamic client registration, authorization code with PKCE and `resource`, a loopback redirect, refresh before expiry, one retry after a 401, and step-up on `insufficient_scope`. Tokens are shared between processes through a private file.
  - **The client's own header,** with `--forward-auth`.
- **The client** never follows redirects (the only way to build one in the workspace), so a server can't bounce requests and their credentials to another origin.

### Control, replay and shutdown

**`ControlEndpoint`.** Each process serves a small local API on `127.0.0.1:<ephemeral>` and records its address and token in its `sessions` row. Every request needs the right `Host` header and the bearer token, compared in constant time. The UI hub and the CLI use it to replay, decide holds, manage mocks and shut down.

**Replay:**

- **Live** replay sends a recorded request through the running session with a fresh id, and the result goes only to the caller.
- **Sandbox** replay starts a fresh copy of the server, runs the handshake with the recorded era and capabilities, and sends the request. It uses the session's pipeline, policy snapshot, lockfile and approval broker, under the session's id, so it is decided exactly as a live call would be.

Lifecycle methods (`initialize` and the like) can only be replayed in a sandbox.

**`Supervisor`** shuts down in a fixed order:

1. stop reading the host;
2. close the child's stdin, wait the grace period, then kill the tree;
3. stop the session;
4. flush telemetry (up to one second);
5. exit with a code that says what happened.
