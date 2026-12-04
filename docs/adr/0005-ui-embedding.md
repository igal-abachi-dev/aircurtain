# ADR-0005 · Serving the embedded UI

## Status

Proposed. Tested on Windows with Vite, Svelte 5, rust-embed 8.14.0, and axum 0.8.9.

## Context

A release carries the browser UI inside the binary. Developers also need to build Rust before building the frontend and iterate with Vite.

## Consequences

Cargo watches the output and placeholder directories. In dev mode, the browser can connect directly to Vite's loopback WebSocket on port 5173.

## Evidence

```powershell
cargo build --manifest-path spikes/embed/Cargo.toml
pnpm -C spikes/embed/ui install
pnpm -C spikes/embed/ui build
.\spikes\embed\verify.ps1
```

The initial debug build succeeded without `ui/dist`. The verifier also built the placeholder release with that directory temporarily moved aside.

| Mode | Asset source | Deep link | JavaScript | Unknown API |
|---|---|---|---|---|
| Debug | On-disk bundle | 200 `text/html` | 200 `text/javascript` | 404 |
| Release | Embedded bundle with `ui/dist` absent at runtime | 200 `text/html` | 200 `text/javascript` | 404 |
| Dev | Vite on `127.0.0.1:5173` | 200 `text/html` | 200 `text/javascript` | 404 |

The embedded release measured 2,312,192 bytes and the placeholder-only release measured 2,278,912 bytes. The bundle added **33,280 bytes**.

## Decision

In `build.rs`, select the built bundle when `ui/dist/index.html` exists and the checked-in placeholder otherwise. Pass the directory to rust-embed at compile time. Read live disk files in debug mode and proxy to Vite in dev mode. Use `mime_guess` for static files and return the SPA fallback outside `/api`.
