# Security

aircurtain is a **guardrail, not a sandbox**. It sees and controls the MCP messages between a
host and its servers. It does not contain what a server process does on its own: a
malicious server can still read your files, open network connections or run programs with
your user's rights, without sending a single MCP message. Run untrusted servers in a
container, a VM or a restricted account as well.

## What it protects against

The full checklist, with the test that covers each row, is [threat-model.md](threat-model.md);
`cargo xtask threat-check` fails CI when a row has no test.

| Threat | Defense |
|---|---|
| **Rug-pull**: a server changes a tool's description or schema after you approved it | `mcp.lock.json` pins every tool, prompt, resource and instruction; drifted items are hidden and blocked, on every listing path. |
| **New tools appearing** (`delete_database` tomorrow) | In policy mode, unlisted tools are hidden and denied until a person allows them. |
| **Tool poisoning and shadowing**: instructions hidden in descriptions, confusable names | Unicode smuggling and confusable-name guards in the floor; the linter's security rules. |
| **Indirect prompt injection** through tool results (web pages, tickets, files) | The sanitizer on `untrusted_output` tools: invisible characters, injection phrases, exfiltration links, secrets, PII. |
| **Parameter tampering**: a model sets `tenant_id`, `path` or `url` to something else | Parameter locks (hidden, look-alike keys denied), path allowlists (Windows-aware), CEL conditions, `strict_args`. |
| **SSRF and egress**: tool arguments that point at cloud metadata, private networks or unknown hosts | URL and address checks on every call (encoded and IPv6-mapped forms, optional DNS resolution), host allowlists. |
| **Server-initiated abuse**: sampling, URL elicitation phishing, roots | Sampling denied by default, URL elicitation denied or limited to hosts, roots filtered. |
| **Sensitive calls** | `hold:` waits for a local approval in the UI or `aircurtain approve`. |
| **Malformed or oversize traffic** | Strict JSON parsing, frame and in-flight limits, response correlation. |
| **A malicious web page** attacking the local UI (DNS rebinding, CSRF, clickjacking) | Loopback only, `Host` and `Origin` allowlists, a per-start token in the URL fragment, no cookies, no CORS, CSP and `X-Frame-Options: DENY`. |
| **A pull request that weakens the policy** | The policy and the lockfile are reviewable files; `policy check --ci` rejects `mode: monitor` and flags allow-all rules; the floor can't be loosened from the policy file. |

Failures are closed: a CEL error or timeout denies, a missing policy variable refuses to
start, an invalid policy never falls back to dev mode, and a lock that can't be enforced
hides the tool.

## What it does not protect against

- **The server process itself** (see above). aircurtain controls what reaches the model
  and what the model's calls may contain; not what the server does with its own access.
- **A compromised host or model provider.** The host sees everything the model sees.
- **Content that is malicious but looks normal.** The sanitizer is deterministic (phrases,
  scores, patterns). It reduces indirect prompt injection; it can't recognize every
  attack written in plain language.
- **Read-only SQL** (`sql_read_only`) is defense in depth: use a read-only database role.
- **Dev mode** (no policy) only applies the floor; every tool stays visible.
- **The trace database** is local and unencrypted. Secrets and authorization headers are
  redacted before they are written, but tool results are stored as they were sent.
  Protect your user profile, or set a retention period.

## Data and network

aircurtain makes no network connections of its own: no telemetry, no update checks. The
only outbound traffic is to the MCP servers you configure, and, when you run
`bench llm`, to the model provider you configure. Traces stay in the local SQLite
database; the UI is served on loopback.

## Reporting a vulnerability

Please report privately, not in a public issue. See [SECURITY.md](../SECURITY.md) for the
contact and the disclosure timeline (coordinated disclosure within 90 days). Include the
version (`aircurtain --version`), the platform, and steps to reproduce.

Security fixes target the latest release.
