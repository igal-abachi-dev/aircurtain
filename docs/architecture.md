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
