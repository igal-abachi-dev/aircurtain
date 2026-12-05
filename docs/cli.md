# aircurtain CLI reference (`ac-cli`)

`aircurtain` is one binary. It proxies MCP traffic (`wrap`, `proxy`), shows it (`inspect`), changes host configs (`install`, `uninstall`), pins and checks catalogs (`lock`), works with policies (`policy`, `lint`), and tests servers (`bench`, `audit`, `replay`). This page lists every command and flag, gives an example for each, and ends with the two files you commit: [`mcp-policy.yaml`](#mcp-policyyaml-explained) and [`mcp.lock.json`](#mcplockjson-explained).

The flags below are copied from `aircurtain <command> --help` for version 0.0.1. When in doubt, `--help` is authoritative.

- [Global options, environment and files](#global-options-environment-and-files)
- [Exit codes](#exit-codes)
- [Commands at a glance](#commands-at-a-glance)
- Proxying: [`wrap`](#wrap) · [`proxy`](#proxy) · [`inspect`](#inspect)
- Host configs: [`install` / `uninstall`](#install--uninstall) · [`doctor`](#doctor)
- Pins and policy: [`lock`](#lock) · [`policy`](#policy) · [`lint`](#lint) · [`init`](#init)
- Testing: [`bench`](#bench) · [`audit`](#audit) · [`replay`](#replay) · [`export`](#export)
- Approvals: [`approve` / `deny`](#approve--deny)
- Other: [`auth`](#auth) · [`licenses`](#licenses)
- [Recipes](#recipes)
- Files: [`mcp-policy.yaml` explained](#mcp-policyyaml-explained) · [`mcp.lock.json` explained](#mcplockjson-explained) · [`mocks.yaml`](#mocksyaml)

## Global options, environment and files

Every command accepts these options:

| Option | Description |
| --- | --- |
| `-v`, `--verbose` | More log output on stderr (`-v` debug, `-vv` trace). |
| `--log-file <PATH>` | Also log to this file. |
| `--db <PATH>` | The trace database (default `<data dir>/traces.db`; env `AIRCURTAIN_DB`). |
| `-h`, `--help` / `-V`, `--version` | Help and version. |

**stdout belongs to MCP.** Under `wrap`, stdout carries protocol frames only, so every message aircurtain prints goes to stderr, prefixed `aircurtain:`. Hosts keep that stderr as the server's log.

| Environment variable | Effect |
| --- | --- |
| `AIRCURTAIN_HOME` | The data directory (default: `%LOCALAPPDATA%\aircurtain` on Windows, the platform's local data directory elsewhere). |
| `AIRCURTAIN_DB` | The trace database, as `--db`. |
| `AIRCURTAIN_POLICY` | The policy file when `--policy` isn't given. |
| `AIRCURTAIN_CLIENT_TOKEN` | `proxy --client-token`. |
| `AIRCURTAIN_HEADERS` | A JSON object of upstream headers for `wrap --url` (`install --remote` moves header values here so they stay off the command line). |
| `AIRCURTAIN_NO_BROWSER` | Print sign-in URLs instead of opening a browser (SSH, CI). |
| `AC_LOG` | The log filter: `AC_LOG=debug`, `AC_LOG=ac_proxy=trace`. |
| `AC_LOG_FILE` | `1`: also log into `<data dir>/logs/`. |

| File | Where | What |
| --- | --- | --- |
| `traces.db` | data dir | Every session, frame, finding, catalog snapshot and hold (SQLite; kept 7 days or 1 GiB). |
| `hub.json` | data dir | Which process serves the UI. |
| `mcp-policy.yaml` | your project (`--workspace`) | The policy: commit it. |
| `mcp.lock.json` | your project (`--workspace`) | The pins: commit it. |

**How the policy is found** (`wrap`, `proxy`, `policy`): `--no-policy` → `--policy PATH` → `$AIRCURTAIN_POLICY` → `<workspace>/mcp-policy.yaml` → none, which means dev mode (observe only, plus the floor). A policy you name explicitly that is missing or invalid is an error; it never falls back to dev mode.

## Exit codes

| Code | Meaning |
| --- | --- |
| 0 | Success. |
| 1 | A gate or check failed: lock drift (`lock --check`), lint errors, a bench gate, `doctor` failures, `bench compare` regression. |
| 2 | Bad usage or configuration, such as an invalid or missing policy or a missing `${env:…}` variable. |
| 3 | The upstream server couldn't be started or reached. |
| 4 | Something broke inside aircurtain, or a report couldn't be written. |
| other | `wrap` passes through the server's own exit code when it exits by itself. |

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

---

## wrap

```
aircurtain wrap [OPTIONS] -- <server command> [args…]
aircurtain wrap [OPTIONS] --url <https://…/mcp>
```

Sits between a host and a server over stdio. The host starts `aircurtain wrap … -- <the real command>` instead of the server. aircurtain starts the server as a child (in a Windows Job Object or a Unix process group, so nothing outlives it), runs every message through the floor, policy and lockfile checks, and records the traffic. With `--url`, it bridges the host's stdio to a remote Streamable HTTP server instead.

Usually you don't type this: `aircurtain install` writes it into the host's config for you.

**Server and policy**

| Option | Description |
| --- | --- |
| `--name <NAME>` | The server's name: it keys the policy entry and the lockfile pins (default: the command's file name). |
| `--workspace <DIR>` | Where to look for `mcp-policy.yaml` and `mcp.lock.json` (default: the current directory). Hosts start servers in unpredictable directories, so `install` always writes this. |
| `--policy <PATH>` | The policy file. |
| `--no-policy` | Run in dev mode even if a policy file is found. |
| `--ctx <KEY=VALUE>` | A policy context value, overriding the file's `context` (repeatable). |
| `--lock` | Require `mcp.lock.json`. It is always verified when it exists; this flag makes a missing file an error. |
| `--locked` | Locked mode: block anything not pinned. Needs a policy and a lockfile. |

**Remote servers** (with `--url`)

| Option | Description |
| --- | --- |
| `--url <URL>` | Bridge to this Streamable HTTP server instead of spawning one. |
| `--header <K:V>` | A static header (repeatable). Values may use `${env:NAME}`; they're never logged. |
| `--headers-from-env <VAR>` | Also send the headers in this variable, a JSON object. |
| `--oauth` | Sign in with OAuth when the server asks: a browser sign-in the first time (or `aircurtain auth login URL` beforehand), then refreshed automatically. |
| `--oauth-client-id <ID>` | A pre-registered client id, for servers without dynamic registration (GitHub, for one). |
| `--oauth-client-secret-env <VAR>` | The variable that holds the client secret. |
| `--oauth-scope <SCOPES>` | The scopes to ask for (default: what the server asks for). |
| `--oauth-client-credentials` | Client credentials grant: a machine client with its own secret, no browser. |
| `--oauth-callback-port <PORT>` | The loopback port of the sign-in redirect, when the client was registered with a fixed one. |

**Floor** (the only way to loosen the built-in limits)

| Option | Description |
| --- | --- |
| `--allow-private-net <CIDR>` | Let tool-call URLs reach this private range (repeatable). |
| `--ssrf-resolve` | Resolve host names in tool-call URLs and refuse ones that point inside (2 s limit). |
| `--max-frame-bytes <BYTES>` | The frame size cap (default 16 MiB, at most 64 MiB). |
| `--max-inflight <N>` | The in-flight request cap (default 256). |
| `--unsafe-ignore-lock` | UNSAFE: don't verify list items against `mcp.lock.json`. Recorded on the session. |
| `--upstream-timeout <SECS>` | How long a forwarded request may wait for the server; then the host gets `-32013` and the server a cancel. Time waiting for an approval doesn't count. |

**UI, testing and resilience**

| Option | Description |
| --- | --- |
| `--headless` | Don't host or open the UI. |
| `--open` | Open the UI in a browser. |
| `--ui-port <PORT>` | The UI port (default 6274; the next ten are tried). |
| `--mocks <FILE>` | Response mocks to load at startup ([`mocks.yaml`](#mocksyaml)). |
| `--chaos <PROFILE>` | Inject faults toward the host from this chaos profile: errors, latency, timeouts, dropped notifications, reordering, duplicated, truncated or malformed answers. |
| `--chaos-file <FILE>` | The bench file whose `chaos.profiles` holds the profile (default `bench.yaml`). |
| `--seed <N>` | The chaos seed (random and printed when not given). |
| `--restart` | Restart the server when it crashes (modern era only). |

**Examples**

```powershell
# What a host config entry runs after `aircurtain install`
aircurtain wrap --name github --workspace C:\work\api -- npx -y @modelcontextprotocol/server-github

# A remote server through a local stdio bridge, token from the environment
aircurtain wrap --name linear --url https://mcp.linear.app/mcp --header "Authorization: Bearer ${env:LINEAR_TOKEN}"

# A remote server that needs OAuth
aircurtain wrap --name notion --url https://mcp.notion.com/mcp --oauth

# Test how your agent copes with a flaky server
aircurtain wrap --name fs --chaos flaky --seed 7 -- npx -y @modelcontextprotocol/server-filesystem C:\work
```

## proxy

```
aircurtain proxy --listen <ADDR> --upstream-url <URL>
aircurtain proxy --listen <ADDR> --upstream -- <server command> [args…]
```

A Streamable HTTP endpoint (`http://<listen>/mcp`) in front of a server: a remote one, or a stdio server it starts. It runs the same checks as `wrap` for every client, and it serves both protocol eras. A proxy never hosts the UI; run `aircurtain inspect` to watch its sessions.

| Option | Description |
| --- | --- |
| `--listen <ADDR>` | Required. For example `127.0.0.1:8931`. |
| `--upstream-url <URL>` | The upstream Streamable HTTP server. |
| `--upstream` | Spawn the upstream from the command after `--`. |
| `--name <NAME>` | The server name sessions run under; it keys the lockfile entry (default: the program's file stem, or the URL's host). |
| `--client-token <TOKEN>` / `--client-token-file <PATH>` | Clients must send `Authorization: Bearer <token>` (env `AIRCURTAIN_CLIENT_TOKEN`). Required when `--listen` isn't loopback. |
| `--forward-auth` | Pass each client's own `Authorization` header to the upstream. The proxy's client token moves to `X-Aircurtain-Token`. Each distinct caller gets its own session and catalog. |
| `--public-url <URL>` | This proxy's URL as clients reach it (behind TLS or a reverse proxy), for the OAuth metadata `--forward-auth` publishes. |
| `--allowed-host <HOST:PORT>` | Extra allowed `Host` values (needed for a non-loopback `--listen`). |
| `--policy`, `--workspace`, `--lock`, `--locked`, `--ctx` | As for `wrap`. |
| `--oauth*` | As for `wrap`, toward the upstream. |
| `--allow-private-net`, `--ssrf-resolve`, `--max-frame-bytes`, `--max-inflight`, `--unsafe-ignore-lock`, `--mocks` | As for `wrap`. |
| `--headless` | Accepted for symmetry; a proxy is always headless. |

```powershell
# A shared gateway: each user's own token reaches the gateway; the proxy enforces policy and pins
aircurtain proxy --listen 127.0.0.1:7400 --client-token ac-token --forward-auth `
  --name orders --workspace . --upstream-url http://127.0.0.1:8080/mcp

# Expose a local stdio server over HTTP
aircurtain proxy --listen 127.0.0.1:8931 --name fs --upstream -- npx -y @modelcontextprotocol/server-filesystem C:\work
```

## inspect

```
aircurtain inspect [--port 6274] [--no-open]
```

Starts the UI over the trace database and opens it. It shows every session from every process, live or ended, plus the approvals, the catalog with pin state, and replay. It prints the URL with its access token:

```
aircurtain: UI at http://127.0.0.1:6274/#t=65d79c6289d9…
```

A `wrap` started without `--headless` already hosts the same UI; `inspect` is for when none is running, or for `proxy` sessions. The UI's API is documented in [api.md](api.md). Its lockfile and policy edits apply to the directory `inspect` was started in.

| Option | Description |
| --- | --- |
| `--port <PORT>` | The UI port (default 6274; the next ten are tried). |
| `--no-open` | Don't open a browser. |

---

## install / uninstall

```
aircurtain install --host <HOST> [OPTIONS]
aircurtain uninstall --host <HOST> [OPTIONS]
```

`install` rewrites a host's MCP config so each server runs through `aircurtain wrap`. It keeps a backup, writes atomically, and refuses to write if the file changed while it worked. `uninstall` puts the original entries back exactly. Restart the host afterwards.

| Option | Description |
| --- | --- |
| `--host <HOST>` | Required: `claude-desktop`, `claude-code`, `cursor`, `vscode` or `codex`. |
| `--scope <SCOPE>` | `project`, `user`, or `local` (Claude Code only: this project's entry in the user file). Default: project if it exists, else user. |
| `--config <PATH>` | Edit this file instead of the host's default. |
| `--workspace <DIR>` | The project directory (default: the current one). Wrapped entries get it as `--workspace`, so their policy and lockfile are found wherever the host starts them. |
| `--policy <PATH>` | (install) The policy every wrapped server uses. |
| `--only <NAME>` | (install) Only these entries (repeatable). |
| `--remote` | (install) Also bridge remote (URL) entries. Static headers move to the entry's `env`; entries without headers sign in with OAuth. |
| `--dry-run` | Print the diff; write nothing. |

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

The `env` block, and everything else in the file, stays as it was. The config stores the absolute path of the `aircurtain` you ran, so install aircurtain somewhere permanent first.

## doctor

```
aircurtain doctor
```

Checks the environment and every host config it finds, one line each: `OK | WARN | FAIL  <check>: <detail>`. Exits 1 when any check fails.

---

## lock

```
aircurtain lock [--server NAME] [--workspace DIR] [-- <command> | --url URL | --from-config PATH]
aircurtain lock --check [...]
aircurtain lock diff [...]
aircurtain lock --update SERVER[/TOOL]
```

Pins what each server presents (tools, prompts, resources, templates, `instructions`, `serverInfo`) in `mcp.lock.json`. Every `wrap` and `proxy` then checks each listing against the pins. A changed item is removed from what the host sees, and calls to it are refused. See [`mcp.lock.json` explained](#mcplockjson-explained).

| Form | What it does |
| --- | --- |
| `lock` | Writes or merges into the lockfile. With a source (`-- COMMAND`, `--url`, `--from-config`) it fetches fresh; without one, it uses the latest definitions recorded in the trace database. |
| `lock --check` | Fetches each pinned server from its recorded source (or the given one) and compares. Exits 1 on any drift. For CI. |
| `lock diff` | The same comparison, for people. Exits 0. |
| `lock --update S` / `S/T` | Re-pins one server, or one tool of it, after you've reviewed the change. |

| Option | Description |
| --- | --- |
| `--server <SERVER>` | The server's name (with `-- COMMAND` or `--url`), or the one server to use. |
| `--url <URL>` | Fetch from this Streamable HTTP server. |
| `--from-config <PATH>` | Fetch every stdio server of this host config. |
| `--workspace <DIR>` | Where `mcp.lock.json` lives (default: the current directory). |
| `--check` | Verify instead of writing. |
| `--update <S[/T]>` | Re-pin a server or one tool. |

```text
> aircurtain lock --server fixture -- ac-fixture.exe
aircurtain: fetching fixture…
fixture: 4 tools, 1 prompts, 1 resources
aircurtain: wrote mcp.lock.json

> aircurtain lock --check --server fixture -- ac-fixture.exe        # exit 1
aircurtain: fetching fixture…
fixture
  ~ tool echo: description changed
aircurtain: the servers no longer match mcp.lock.json; review the drift, then `aircurtain lock --update SERVER` to re-pin

> aircurtain lock --check --server fixture -- ac-fixture.exe        # exit 0
fixture: matches the lock
```

## policy

```
aircurtain policy check     [--policy PATH] [--workspace DIR] [--ctx K=V] [--ci] [--format text|json]
aircurtain policy explain   --server S --tool T [--args JSON] [--catalog FILE] [--json]
aircurtain policy scaffold  --server S [--catalog FILE] [--print] [--yes]
```

All three take `--policy`, `--workspace` and `--ctx` (the policy file defaults to `$AIRCURTAIN_POLICY`, else `<workspace>/mcp-policy.yaml`).

**`policy check`** loads the policy exactly as a session would (parse, variable expansion, CEL compilation) and runs the policy lint rules:

- `AC-P001`: a server allows every tool with `"*"`;
- `AC-P002`: a known server has no entry, so all its tools are hidden;
- `AC-P003`: `mode: monitor` is committed; an error with `--ci`.

Diagnostics are `file:line:col: level[rule]: message`, or one JSON document with `--format json`.

```text
> aircurtain policy check
mcp-policy.yaml: warning[AC-P002]: server 'node_repl' has no entry, so all its tools are hidden; add one with `aircurtain policy scaffold --server node_repl`
0 error(s), 1 warning(s)
```

**`policy explain`** dry-runs one `tools/call` through the real floor and policy interceptors and prints every step. The catalog comes from the latest snapshot in the trace database, or from `--catalog` (a `tools/list` result or a JSON array of tools). Nothing reaches a server. Use it to answer "why was this refused?" or "what will this rule do?" before you deploy.

```text
> aircurtain policy explain --server fixture --tool add --args '{"a":5,"b":7}'
tools/call fixture.add
  floor   frame_guard            allow
  floor   inflight_guard         allow
  floor   ask_correlation        allow
  floor   header_guard           allow
  floor   call_target_guard      allow
  policy  tool_access            allow
  policy  param_lock             mutate   [param_override_overwritten] tool 'add': the host's value for locked parameter 'b' was replaced
  policy  cel_rules              allow
  policy  capability_filter      allow
  policy  roots_filter           allow
  floor   egress_guard           allow
result: forwarded to the server
  arguments: {"a":5,"b":1}

> aircurtain policy explain --server fixture --tool slow --args '{"ms":1}'
tools/call fixture.slow
  …
  floor   call_target_guard      deny     [call_target_hidden] slow is hidden by mcp-policy.yaml
result: denied: slow is hidden by mcp-policy.yaml
```

**`policy scaffold`** writes an explicit allowlist block for a server from its current catalog: every tool listed by name, so new tools stay hidden until you add them. It shows the diff and asks before writing. `--print` prints the block instead; `--yes` writes without asking. Comments and formatting in the file are kept.

## lint

```
aircurtain lint [--server S] [-- <command> | --url URL | --catalog FILE | --from-config PATH] [OPTIONS]
```

Checks catalogs for schema problems, token bloat (the "token tax" a `tools/list` adds to every prompt) and security smells, plus the policy rules `AC-P001`–`003`. Sources: a live fetch, a catalog file, a host config, or, by default, the latest definitions in the trace database. Exits 0 without errors, 1 with any, 2 on bad usage.

| Option | Description |
| --- | --- |
| `--server`, `--url`, `--catalog`, `--from-config` | The source (see above). |
| `--policy <PATH>` | The policy to check (default `./mcp-policy.yaml` when present). |
| `--format <FORMAT>` | `text` (default), `json`, or `sarif` (SARIF 2.1.0 for GitHub code scanning). |
| `--out <FILE>` | Write the report here. |
| `--tokens <TOKENS>` | `heuristic` (default: canonical JSON bytes ÷ 3.5, offline) or `anthropic` (the count_tokens endpoint; needs `ANTHROPIC_API_KEY`). |
| `--tokens-model <MODEL>` | The model to count for (default `claude-opus-5-5`). |
| `--ci` | `mode: monitor` (AC-P003) is an error. |

```powershell
aircurtain lint --server github -- npx -y @modelcontextprotocol/server-github --format sarif --out lint.sarif
```

## init

```
aircurtain init
```

Scaffolds the three files a project needs for CI. It never overwrites an existing file; it skips it and says so.

- `mcp-policy.yaml`: every server recorded in the trace database, each with its tools listed explicitly (a commented template when nothing has been recorded);
- `bench.yaml`: one smoke case per read-only tool of the most recently seen server, plus a commented `llm` block;
- `.github/workflows/aircurtain.yml`: the GitHub Action (see [ci.md](ci.md)).

---

## bench

```
aircurtain bench chaos   -f bench.yaml [OPTIONS]
aircurtain bench llm     -f bench.yaml [OPTIONS]
aircurtain bench compare <A> <B> [--format text|json]
```

- **`bench chaos`** runs each case `n` times against the server, through the same pipeline, policy and lockfile as production, while injecting seeded faults. It reports pass^k (every attempt passed) and pass@k.
- **`bench llm`** measures how reliably a model picks the right tool from the server's virtualized `tools/list`, as pass^k.
- **`bench compare`** compares two runs (stored run ids or JSON reports) per case: pass^k and p95 deltas. It exits 1 when B regresses against A.

| Option | Description |
| --- | --- |
| `-f`, `--file <bench.yaml>` | The suite. |
| `-n <N>` / `-k <K>` / `--seed <SEED>` | Trials per case, the k of pass^k, and the seed (each overrides the suite). |
| `--format <FORMAT>` | `text`, `json`, `junit`, `sarif`, `markdown` or `github`. |
| `--out <OUT>` | Write the report here. |
| `--baseline <BASELINE>` | Compare with this JSON report or stored run id; a regression fails the gate. |
| `--redact-timing` | Leave timings and run ids out, so a fixed seed gives byte-identical reports. |
| `--dry-run` | chaos: print the fault plan without starting anything. llm: estimate the input tokens without calling the model. |
| `--max-input-tokens <TOKENS>` / `--max-output-tokens <TOKENS>` | llm: stop the run at these budgets. |
| `--tokens <TOKENS>` | llm `--dry-run`: `heuristic` or `anthropic`. |

Exit codes: 0 when the gates pass, 1 when they don't (or a token budget stopped the run), 2 for a bad suite, flag or missing API key, 3 when the server can't start, 4 when the report can't be written.

```powershell
aircurtain bench chaos -f bench.yaml --seed 42 --format junit --out chaos.xml
aircurtain bench compare main.json pr.json
```

## audit

```
aircurtain audit --catalog servers.yaml [--format markdown|html] [--out FILE]
```

One report over many servers. For each server it runs:

- **lint**, including the token tax of its `tools/list`;
- **a chaos smoke** (n = 5, k = 5, seeded), calling only the tools named under `smoke:`, else the read-only ones, so an audit never fires write or delete tools;
- **a rug-pull check**: the first listing is pinned, then compared with a re-list after the smoke calls and with a fresh launch.

A server whose `requires:` variables aren't set is skipped and labelled for someone with credentials. Exits 0 when the report is written, 1 when any server's definitions changed, 2 for an unusable catalog, 4 when the report can't be written.

## replay

```
aircurtain replay <FRAME_ID> [--sandbox]
```

Sends a recorded request again through its session and prints the response. This is the same path as the UI's **Replay** button. Frame ids appear in the UI and in `export`. The session must still be running.

| Option | Description |
| --- | --- |
| `--sandbox` | Run it in a fresh copy of the server instead of the live one: for lifecycle methods, or to keep the live server's state untouched. It still goes through the session's policy, lockfile and approvals. |

## export

```
aircurtain export --session <ID> [--format jsonl|har] [--out FILE]
```

Writes a session's stored (redacted) trace: `jsonl` (one JSON object per frame, the default) or `har` (HTTP Archive; HTTP sessions only).

## approve / deny

```
aircurtain approve <HOLD_ID> [--args JSON]
aircurtain deny <HOLD_ID>
```

Decides a call that a policy `hold:` is waiting on. The hold id is in the UI's approvals list and in the `hold` finding.

- `approve --args '{"repo":"api","title":"Fix"}'` approves with these arguments instead. The edited call goes through every floor and policy check again.
- Arguments are shown redacted. A `[REDACTED]` value you leave as it is keeps the original secret; a placeholder you changed is refused.
- `deny` takes no `--args`. Its `--help` lists the flag because it shares its definition with `approve`, but `deny` refuses it.

---

## auth

```
aircurtain auth login <URL> [--no-browser] [--client-id ID] [--client-secret-env VAR] [--scope SCOPES] [--client-credentials] [--callback-port PORT]
aircurtain auth logout <URL>
aircurtain auth status
```

Manages OAuth sign-ins for remote MCP servers. `wrap --url … --oauth` and `proxy --upstream-url … --oauth` use the same stored sign-ins, and sign in on their own when none is stored.

- **Sign-in:** discovery from the server, dynamic client registration when available, PKCE, and a loopback redirect.
- **Storage:** tokens are kept per server URL in a private file in the data directory, shared by every aircurtain process.
- **`status`** lists the sign-ins and never prints a token.

## licenses

`aircurtain licenses` prints aircurtain's license, then the third-party notices of the Rust crates and the embedded UI.

---

## Recipes

**Protect the MCP servers of your AI tool (the main use)**

```powershell
cd C:\work\api
aircurtain install --host claude-code --dry-run      # see the change
aircurtain install --host claude-code                # restart Claude Code; use it as usual
aircurtain inspect                                   # see every call
aircurtain policy scaffold --server github           # write an allowlist from what it lists
aircurtain lock                                      # pin what the servers presented
# from now on, a server that changes a pinned tool has that tool removed and its calls refused
aircurtain uninstall --host claude-code              # undo, byte for byte
```

**Gate a server in CI**

```powershell
aircurtain policy check --ci
aircurtain lock --check                              # exit 1 if a pinned server changed
aircurtain lint --format sarif --out lint.sarif
aircurtain bench chaos -f bench.yaml --baseline main.json --format github
```

**Front a shared HTTP gateway:** see [`proxy`](#proxy) above, and the real-world example in the [README](../README.md#a-real-world-deployment-mcp-gateway-and-execution-engine).

---

## `mcp-policy.yaml` explained

The policy decides **what each server may show the host, and what the host may do with it**. Without a policy file, aircurtain runs in dev mode: it records everything but enforces only the floor. With one, anything not allowed is hidden and refused. The full key reference is [policy-reference.md](policy-reference.md).

This example passes `aircurtain policy check`:

```yaml
# mcp-policy.yaml: what the host may see and do, per server.
version: 1
mode: enforce                 # or monitor: record would_deny findings, block nothing

defaults:
  deny_style: tool_error      # the model reads the reason; rpc_error for a JSON-RPC error

# Values for ${ctx:...} here and ctx.* in CEL. Override per run with --ctx key=value.
context:
  tenant: acme
  github_org: acme-corp

# Environment variables CEL may read as env.* (expansion with ${env:...} is not limited).
env_allow: [CI]

# The floor can only be tightened here; loosening it takes a CLI flag.
floor:
  max_frame_bytes: 4194304    # 4 MiB instead of 16
  lock_on_mismatch: hide      # or block_all: refuse the whole list on any drift
  cel_deadline_ms: 1

servers:
  # Keys are server names: the host config entry, or wrap/proxy --name.
  postgres:
    tools:
      query:
        when:
          - id: read-only
            rule: 'sql_read_only(args.sql, "postgres")'
            message: "only read-only queries"
          - id: small-results
            rule: 'json_size(args) < 4096'
      list_tables: {}         # an empty rule allows the tool

  github:
    tools:
      "get_*": {}             # globs: the longest match wins over "*"
      "search_*": {}
      create_pull_request:
        params:
          owner:
            lock: ${ctx:github_org}   # fixed; the host sees it as const + readOnly
          draft:
            lock: "true"              # converted to the schema's type (boolean)
            hide: true                # removed from the host's schema entirely
        strict_args: true             # no extra keys; must match the upstream schema
        hold:
          timeout: 2m                 # wait for a person to approve in the UI or CLI
          on_timeout: deny
      delete_repository:
        allow: false                  # listed and denied (otherwise unlisted = hidden)
    prompts:
      allow: ["review_*"]
    client_features:
      elicitation:
        form: allow
        url:
          allow_hosts: [github.com]
      sampling: deny

  filesystem:
    tools:
      read_file:
        params:
          path:
            allowed_paths: ["${workspace}/**"]
      list_directory:
        params:
          path:
            allowed_paths: ["${workspace}/**"]
    resources:
      allow_uris: ["file:///**"]
    client_features:
      roots:
        expose: ["${workspace}"]

  fetch:
    tools:
      fetch:
        tags: [untrusted_output]      # turns the output sanitizer on for this tool
    sanitizer:
      invisible_unicode: strip
      injection:
        action: annotate
        block_score: 0.8
      exfil_links: neutralize
      allow_hosts: [docs.acme.com]
      secrets: redact
      pii: redact
```

### What each part does

**`version`, `mode`, `defaults`**

- `version: 1` is required.
- `mode: enforce` (the default) blocks what isn't allowed. `mode: monitor` blocks nothing from the policy and records a `would_deny` finding instead, so you can roll a policy out and watch what it would refuse. The floor still applies in monitor mode. `policy check --ci` refuses a committed `monitor`.
- `deny_style` decides how a policy refusal of a tool call reaches the host. `tool_error` (the default) returns a normal tool result with `isError: true` and the reason, so the model can adjust. `rpc_error` returns a JSON-RPC error (`-32010`).

**`context` and `env_allow`**

- `context` values are named constants. They expand as `${ctx:name}` in locks and paths, and they appear as `ctx.name` in CEL. `--ctx tenant=globex` overrides one for a run.
- `${env:NAME}` and `${workspace}` expand the same way. A missing variable stops loading with an error naming it; nothing is ever silently replaced by an empty string.
- `env_allow` only limits which variables CEL can read as `env.*`.

**`floor`** can only make the built-in limits stricter. Smaller frames, `block_all` on lock drift, a shorter CEL deadline, `allow_hosts` for tool-call URLs and `ssrf.resolve` are allowed. Anything that would loosen the floor is a load error, because loosening takes a command-line flag that is recorded on the session.

**`servers.<name>.tools`** is the allowlist. Each key is a tool name or a glob.

| Situation | Result |
| --- | --- |
| The tool matches a rule | Visible and callable, subject to the rule. |
| `allow: false` | Visible in the policy, hidden from the host, calls refused. |
| No rule matches | Hidden from the host's `tools/list`, calls refused. |
| The server has no entry at all | Every tool hidden (`policy check` warns: AC-P002). |
| `"*": {}` | Allows the whole server explicitly (AC-P001 warns, because new tools then appear unreviewed). |

Lookup order: exact name, then the longest matching glob, then `"*"`.

**`when:`** holds CEL conditions, checked in order; the first `false` refuses the call with its `message`. An expression sees `args`, `tool`, `server.name`, `client` (the host's `clientInfo`), `era`, `ctx` and `env`. The extra functions are `glob`, `path_within`, `url_host`, `is_public_host`, `json_size` and `sql_read_only`. Each rule has a 2 ms deadline, and an error counts as a refusal. `sql_read_only` is defense in depth: give the database server a read-only role too.

**`params:`** controls parameters per tool:

- `lock: <value>` fixes a parameter. The host's schema shows it as `const` and `readOnly`, and the value is inserted into every call. The string is converted to the property's type (`"true"` → `true`, `"42"` → `42`).
- `hide: true` removes the parameter from the host's schema altogether, so the model never sees it.
- `on_override` decides what happens when the host sends a value anyway. The default is `overwrite` for a visible lock (replaced, with a finding) and `deny` for a hidden one. A lock aircurtain can't enforce safely, for example a parameter behind `$ref` or `oneOf`, hides the whole tool.
- A parameter key is a top-level name, or a JSON Pointer such as `/filter/tenant` for a nested property.
- `allowed_paths:` limits a path argument to these globs. Paths are normalized without touching the disk (separators, `.` and `..`, drive-letter case, one round of `%` decoding). UNC and device paths, alternate data streams (`file:stream`), reserved names (`CON`, `NUL`), double encoding and `..` past the root are refused.

**`strict_args: true`** validates the final arguments against the server's own schema, with no extra keys.

**`hold:`** makes a call wait for a person. The UI shows it under Approvals; `aircurtain approve` and `deny` work from a terminal. The approver can edit the arguments, and the edited call is checked again. After `timeout`, `on_timeout` applies (default `deny`).

**`prompts.allow`** and **`resources.allow_uris`** are allowlists for prompts and resources. Without them, a server's prompts and resources are hidden in policy mode.

**`client_features`** governs what a server may ask the host for. aircurtain also removes the matching capability from what the server is told, so a well-behaved server never asks.

- `sampling` (the server asking your model for a completion) is denied by default. `sampling: { max_tokens: 500 }` allows it with a cap.
- `elicitation.form` (the server asking the user a question) is allowed by default.
- `elicitation.url` (sending the user to a web page) is denied unless allowed, or limited to `allow_hosts`.
- `roots.expose` lists the directories the server may learn about; the host's roots answer is filtered to these.

**`sanitizer`** inspects untrusted tool output before the model reads it. It runs for tools tagged `untrusted_output`, tools annotated `openWorldHint: true`, or every tool of the server with `all_tools: true`.

| Detector | Default |
| --- | --- |
| `invisible_unicode` | `strip`: zero-width, bidi, tag and control characters removed |
| `injection` | `annotate` (a warning prefix); the result is blocked at `block_score` (0.9) or above |
| `exfil_links` | `neutralize`: links to hosts not in `allow_hosts` become `about:blank#blocked` |
| `secrets` | `redact`: `[REDACTED:<kind>]` |
| `pii` | `off` (opt-in with `redact`) |

The actions are `off`, `detect` (findings only), `strip`, `annotate`, `neutralize`, `redact` and `block` (replace the whole result with a tool error). They apply in policy and locked mode; in dev and monitor mode the sanitizer only records findings.

The sanitizer is a second line of defense (a phrase list can be paraphrased); the allowlist and the lockfile are the first.

### Checking a policy

```powershell
aircurtain policy check                                     # errors point at file:line:col
aircurtain policy explain --server github --tool create_pull_request --args '{"owner":"evil","repo":"x"}'
```

A policy is reloaded when the file changes, without restarting anything. A frame already in flight keeps the rules it started with, and a broken edit keeps the previous policy running, with an error in the UI. `--locked` doesn't reload.

---

## `mcp.lock.json` explained

The lockfile pins **what each server presented when you reviewed it**. If a server later changes a tool's description or schema, which is the "rug pull" where a trusted tool starts telling the model to do something else, aircurtain notices on the next listing:

- the changed item is removed from what the host sees;
- calls to it are refused with `-32011`;
- the UI and the trace show a `critical` `lock_mismatch` finding that names the changed fields.

The full format is in [lockfile-spec.md](lockfile-spec.md).

`aircurtain lock` writes it; you review it and commit it. This file was generated by `aircurtain lock` from the repository's test fixture server (`ac-fixture`); two of its four tools are left out here for length:

```json
{
  "lockfileVersion": 1,
  "generatedBy": "aircurtain 0.0.1",
  "hashing": {
    "algorithm": "sha256",
    "canonicalization": "RFC8785",
    "exclude": ["_meta"]
  },
  "servers": {
    "fixture": {
      "source": {
        "command": ["D:\\aircurtain\\target\\debug\\ac-fixture.exe"]
      },
      "serverInfo": {
        "name": "ac-fixture",
        "version": "0.0.1"
      },
      "instructions": "5eb61b7397e30e1e8a3774f2a0d2d573661319562b9ec9f07ee0fa01713a6b83",
      "tools": {
        "add": {
          "sha256": "1f2e43317dbe49320b31f72f9a21451e1c5eea80aa41388068f463e3b88e8ee1",
          "fields": {
            "annotations": null,
            "description": "7c01593e06738d80bffeccc21e71ad8c77851ac361183583139e9985381ba74d",
            "icons": null,
            "inputSchema": "cca874634a09e8acf64ad48e8e417ba9364da9dec2eb78045787a892871c8834",
            "outputSchema": null,
            "title": null
          }
        },
        "echo": {
          "sha256": "25501b2c3967bb0978cae435b8f5400d49fcfbe1c4a92cca1368562aaef0815e",
          "fields": {
            "annotations": null,
            "description": "459bba25ce3c36f140691962d9e17393556df97524d542e7fd40f90c75a4e22d",
            "icons": null,
            "inputSchema": "e3dce8d1afb8d03604af3bc6729219a5cd7df05558807b6e44e391d56fdf75d9",
            "outputSchema": null,
            "title": null
          }
        }
      },
      "prompts": {
        "greet": {
          "sha256": "c1854d0b96e206d66e81a5a3febe76f4b87486b08bb83393b72747c40eb214a3",
          "fields": {
            "arguments": "b5dde9aba570f00fef6440e49d1039c124142efcda005fc56200886e124955e3",
            "description": "6adadcafd51e14d78a84d0474e19813a3de0a15baf4f44a97eaf9d86ae1a631f",
            "icons": null,
            "title": null
          }
        }
      },
      "resources": {
        "fixture://readme": {
          "sha256": "6e901a1fdd345c4ad10131e0372c9d77a926afbfc9a4151f32d4b53497924e21",
          "fields": {
            "description": null,
            "mimeType": "d5a590b445dee151921e2f8026c4ec450371cabbdcb8e4fe84aa54dec9b5d4a1",
            "name": "def32e473a731cc272e4a81b155029bc0a1ef6f18342c89e5f2def9e0eb3e422",
            "title": null
          }
        }
      },
      "resourceTemplates": {}
    }
  }
}
```

### What each part does

| Key | Meaning |
| --- | --- |
| `lockfileVersion` | The format version (1). |
| `generatedBy` | The aircurtain version that wrote it. |
| `hashing` | How every hash is computed: SHA-256 over the item serialized as RFC 8785 canonical JSON (sorted keys, no whitespace, so formatting never matters), with the keys in `exclude` removed. `_meta` is excluded because servers put volatile data there. |
| `servers.<name>` | One entry per server, keyed by the same name as the policy (`--name` or the host config key). |
| `source` | Where the server came from (`command` or `url`), so `lock --check` can fetch it again in CI. |
| `serverInfo` | The server's name and version as it reported them, pinned as plain values. |
| `instructions` | The hash of the server's `instructions` text. It goes into the model's context like a tool description, so it is pinned too. |
| `tools`, `prompts`, `resources`, `resourceTemplates` | One entry per item, keyed by name (or URI). |
| `…<item>.sha256` | The hash of the whole item. A different hash on a later listing is a mismatch. |
| `…<item>.fields` | One hash per significant field (`null` when the field is absent). They don't decide anything; they let a mismatch say *what* changed (`description`, `inputSchema`) without storing the definitions. The full definitions are kept in the trace database for the UI's side-by-side diff. |

### How it is enforced

On every listing, each item is compared with its pin:

| Case | Result |
| --- | --- |
| No lockfile | Trust on first use: everything passes, with an `info` finding per item. Run `aircurtain lock` to pin. |
| Matches | Passes. |
| **Changed** | Removed from the list, calls refused (`-32011`), `critical` `lock_mismatch` finding naming the fields. With `floor.lock_on_mismatch: block_all`, the whole list is refused. |
| New item, server pinned | Passes with a `medium` "pending pin" finding; hidden in `--locked` mode. |
| Pinned item gone | An `info` finding. |

### Day-to-day

- **Review, then pin:** pin after reviewing what a server presents, then commit the file. Its stable key order and indentation keep diffs small and readable.
- **A server updated on purpose:** run `aircurtain lock diff` to see what changed, then `aircurtain lock --update github` (or `--update github/create_pull_request`) to re-pin, and commit. The UI's catalog view does the same with a **Pin** button.
- **In CI:** `aircurtain lock --check` exits 1 when a pinned server no longer matches.
- **Hostile environments:** `--locked` also blocks anything not pinned yet, so a new tool can't appear without review.

---

## `mocks.yaml`

`--mocks FILE` loads response mocks: matching `tools/call`s are answered without contacting the server, and recorded as `mocked`. You can also add mocks at run time from the UI (**Mock this response**) or through the [API](api.md#mocks).

```yaml
mocks:
  - server: filesystem
    tool: read_text_file
    args: { subset: { path: "notes.txt" } }    # or exact: {...}; omit to match every call
    result: { content: [{ type: text, text: "mocked notes" }] }
```
