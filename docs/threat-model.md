# aircurtain threat model

This document tracks the threat model and WAF bypass checklist from [plan §10](../plan.md#10-threat-model-and-waf-bypass-checklist). Each row names the tests that prove its mitigation. `TBD (<key>)` names the [backlog](../backlog.md) sub-task expected to deliver the test. Replace it with the exact test function names when that sub-task lands. `cargo xtask threat-check` (E13-EN01-T03) will require a test for every row that isn't out of scope.

## Adversaries

- **A malicious or compromised MCP server.** Supply-chain attacks, rug-pulls, poisoned descriptions, abusive server asks and malformed frames.
- **Malicious content flowing through a benign server.** Indirect prompt injection and exfiltration links in tool results.
- **A malicious web page.** DNS rebinding, CSRF or clickjacking against the localhost UI hub, the control endpoint or `ac proxy`.
- **A tricked LLM.** Calls to hidden tools, attempts to override locked parameters and SSRF or path-traversal arguments.
- **A malicious pull request.** Attempts to weaken `mcp-policy.yaml`, the lockfile or the CI gates.

## Trust boundaries

| # | Boundary | Untrusted side | Enforced by |
|---|---|---|---|
| B1 | Host ↔ aircurtain (stdio NDJSON or Streamable HTTP downstream) | The LLM-driven host traffic | FrameGuard, InflightGuard, CallTargetGuard, policy (Sublayer 2), HeaderGuard and Host/Origin checks for HTTP |
| B2 | aircurtain ↔ upstream server (child process stdio or HTTPS) | The server and everything it returns | Strict parsing, ResponseCorrelation, LockVerifier, UnicodeGuard, CatalogVirtualizer, ServerAskPolicy and the sanitizer. Redirects are never followed. |
| B3 | Browser ↔ UI hub and ControlEndpoint (`127.0.0.1`) | Any web page in the user's browser | Host allowlist, Origin check, per-start bearer token, no cookies, no CORS, `X-Frame-Options: DENY` |
| B4 | Repository files ↔ engine (`mcp-policy.yaml`, `mcp.lock.json`, host configs) | A pull request or another local program | The floor is immune to YAML and only `--unsafe-*` CLI flags loosen it. Lockfile changes are reviewed in PRs, and writes are atomic. |
| B5 | Engine ↔ trace store (SQLite) and logs | Secrets inside frames | Redaction before persistence, and stripping of ANSI and control characters before terminal output |

## Checklist

| # | Attack | Layer | Mitigation | Test(s) |
|---|---|---|---|---|
| 1 | Rug-pull: tool description mutated after approval | Floor/Lock | Per-item JCS hash; hide + block + alert | TBD (E09-EN01-T04, E09-S01-T01) |
| 2 | Rug-pull via `list_changed` or a later page | Floor/Lock | Verify every page and every re-list; proactive re-verify | TBD (E09-EN01-T06, E09-S01-T01) |
| 3 | Different definitions via `server/discover` vs `tools/list` | Floor/Lock | Verify both paths | TBD (E09-EN01-T04, E09-S01-T01) |
| 4 | Poisoned prompts, resources, templates or instructions | Floor/Lock | Pinned like tools | TBD (E09-EN01-T03, E09-EN01-T04) |
| 5 | Tool shadowing (A's description instructs about B) | Lint + Sanitizer | `AC-S003` cross-reference lint; description scan | TBD (E12-EN01-T03) |
| 6 | Unicode smuggling (tags, zero-width, bidi) | Floor/UnicodeGuard | Block or strip | TBD (E09-EN02-T01, E09-S01-T01) |
| 7 | Homoglyph tool names colliding with a trusted server's names | Floor + Lint | Name charset rule; confusable-skeleton collision across servers | TBD (E09-EN02-T01) |
| 8 | LLM supplies a locked parameter | Policy/ParamLock | Deny or overwrite | TBD (E10-EN03-T03) |
| 9 | Case/Unicode-variant key override (`Tenant_ID`) | Policy/ParamLock | Variant scan → deny | TBD (E10-EN03-T03) |
| 10 | Duplicate JSON keys (parser differential) | Floor/FrameGuard | Strict parse rejects | `strict_json_rejects_duplicate_keys`, `strict_json_reports_path_of_duplicate`, `frame_strict_parse_errors_are_errors`, fuzz `strict_json`; `-32700` reply TBD (E03-EN02) |
| 11 | Hidden-param smuggling through `additionalProperties` | Policy | `strict_args` | TBD (E10-EN03-T03) |
| 12 | Calling hidden or unlisted tools by name | Floor/CallTarget | Verified virtual catalog | `cold_call_blocked_item_denied_after_refresh`, `policy_mode_unlisted_tool_denied`, `dev_mode_unknown_tool_allowed_with_finding`; hidden items TBD (E09-EN02-T05) |
| 13 | Header/body mismatch (route on header, execute body) | Floor/HeaderGuard + HeaderSync | Reject; recompute after mutation | TBD (E09-EN02-T06) |
| 14 | SSRF via args (encoded IPs, IPv6-mapped, metadata endpoint) | Floor/Egress | Literal checks; optional resolve | TBD (E09-EN02-T02) |
| 15 | Path traversal (`..`, encodings, UNC, ADS, device paths) | Floor/Egress | Normalize paths and enforce allowlists (Windows-aware) | TBD (E09-EN02-T03) |
| 16 | Oversized frames, deep nesting, huge arrays | Floor/FrameGuard | Caps | `strict_json_rejects_too_deep`, `strict_json_rejects_too_large`, `ndjson_oversize_emits_once_then_resyncs`, `sse_oversize_skips_event`, fuzz `strict_json`/`ndjson_decode`/`sse_decode`, `inflight_guard_denies_over_cap`; link-level `-32012` reply TBD (E03-EN02) |
| 17 | Unsolicited or duplicate responses; synthetic-response leaks | Floor + IdMux | Correlation; synthetic routing | `response_correlation_drops_unsolicited`, `response_correlation_allows_correlated`, `inflight_guard_denies_duplicates`; synthetic routing: `no_synthetic_response_routes_to_host` (proptest), `duplicate_host_id_rejected`, `session_synthetic_response_never_reaches_host` |
| 18 | Sampling abuse (server spends the host's LLM, exfiltrates context) | Policy/ServerAsk + CapabilityFilter | Deny by default; `includeContext: none` | TBD (E10-EN03-T06) |
| 19 | URL-elicitation phishing | Policy/ServerAsk | Deny or allowlist | TBD (E10-EN03-T06) |
| 20 | Roots over-exposure | Policy/RootsFilter | Expose an allowlist | TBD (E10-EN03-T06) |
| 21 | Indirect prompt injection in tool results | Callout/Sanitizer | Heuristics + annotate/block (best effort, documented) | TBD (E11-EN01-T02) |
| 22 | Data exfiltration via markdown images/links | Callout/Sanitizer | Neutralize | TBD (E11-EN01-T02) |
| 23 | MRTR tampering (keys, method swap on retry) | Floor/AskCorrelation | Match original + issued keys | TBD (E10-EN03-T06) |
| 24 | DNS rebinding against the UI or proxy | UI/API | Host + Origin + token | `guard_checks_host_and_origin`, `rejects_foreign_host_header`, `rejects_foreign_origin`, `requires_token_for_api`, `ws_requires_auth_message`; `http_down_rejects_bad_origin_403`, `http_down_rejects_foreign_host_403`, `http_down_client_token_required`; e2e: `e2e_proxy_spoofed_host_origin_403` (real `aircurtain proxy`) |
| 25 | CSRF or clickjacking on Approve | UI/API | Header token, no cookies, `X-Frame-Options` | `requires_token_for_api`, `no_cors_headers`, `security_headers_present` |
| 26 | Secrets in traces | Store/Redactor | Redact before write | `ac-store` tests `redacts_*`, `does_not_redact_benign_text`, `forwarded_frame_unchanged_by_redaction` (E05-EN01-T03) |
| 27 | Policy weakening via YAML (`allow: "*"`) | Floor | Floor immune; `--unsafe-*` only from the CLI | TBD (E09-EN02-T07) |
| 28 | ReDoS or CEL DoS (CVE-2025-62162 class) | Engine | `regex` crate (linear); cel ≥ 0.11.4; deadline; `catch_unwind`; fuzz | `panic_in_interceptor_becomes_internal_deny` (catch_unwind); CEL TBD (E10-EN02-T01) |
| 29 | Batch smuggling | Floor | Split, or reject outside 2025-03-26 | `batch_split_preserves_order`, `batch_empty_is_error`, `batch_allowed_only_2025_03_26`, `frame_guard_rejects_batch_outside_2025_03_26` |
| 30 | stdout pollution / protocol desync | Proxy | Single writer; lint ban | `only_one_stdout_site`, `stdout_writer_writes_one_line_per_frame`, `session_bytes_identical_when_no_mutation`; e2e TBD (E03-S01-T01) |
| 31 | Terminal log injection (ANSI) | CLI | Strip control characters | `stderr_lines_forwarded_and_sanitized`, `stderr_pump_handles_invalid_utf8` |
| 32 | Bypass by editing the host config to skip the proxy | Out of scope | `doctor` lists unwrapped servers; docs: a guardrail, not a sandbox | — (`doctor` reporting: E08-S03-T01) |
| 33 | Malicious server process attacking the machine directly | Out of scope | Future: sandboxing hook (plan §20) | — |
| 34 | Policy silently absent: the host spawns from another directory, `mcp-policy.yaml` isn't found, and the user believes the WAF is on | Engine/CLI | `install` writes `--policy`/`--workspace` explicitly; a missing `--policy` refuses to start; dev mode shows a banner and stores `policy_mode` on the session | TBD (E08-S01-T01, E10-EN01-T01) |
| 35 | Cold-start false deny, or a stale-catalog allow, when the host calls from a cached tool list | Floor/CallTarget | `Unknown ≠ No`; a single-flight verified refresh before evaluating (plan §8.9); expiry from `ttlMs` | `cold_call_parks_and_allows_after_refresh`, `refresh_failure_denies_with_32014`, `concurrent_ensure_fresh_calls_fetch_once`, `expired_catalog_is_unknown`, `ttl_capped_by_max_age`, `catalog_commit_marks_fresh_with_ttl`; session fetcher: `cold_start_call_before_list_legacy`, `cold_start_call_before_list_modern`, `cold_start_burst_single_refresh`, `cold_start_refresh_failure_returns_32014` |
| 36 | Auth headers (`Authorization`, `X-API-Key`, `Mcp-Param-*`) or request bodies leak through an upstream 3xx redirect | Proxy/HttpUp | `redirect::Policy::none()` on every outbound client; a 3xx becomes `-32014` | `client_does_not_follow_redirects` (clippy bans other `reqwest::Client` constructors) |
