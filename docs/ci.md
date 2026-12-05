# CI guide

aircurtain checks MCP servers in CI with three commands. The GitHub Action
(`packaging/github-action`) runs all three and turns the results into a step summary,
annotations, code-scanning alerts and a JUnit check; any other CI can run them directly.

| Check | Command | Fails when |
|---|---|---|
| Lockfile drift | `aircurtain lock --check` | a pinned tool, prompt, resource or instruction changed (exit 1) |
| Linter | `aircurtain lint --format sarif` | an error-level finding (exit 1) |
| Chaos benchmark | `aircurtain bench chaos -f bench.yaml --seed 42` | a gate fails (exit 1) |

## Set up

```powershell
aircurtain init
```

`init` writes a starter `mcp-policy.yaml`, `bench.yaml` and
`.github/workflows/aircurtain.yml`. Commit them together with `mcp.lock.json`
(`aircurtain lock`, see the [lockfile spec](lockfile-spec.md)).

## The GitHub Action

```yaml
name: aircurtain
on: [pull_request, push]

permissions:
  contents: read
  checks: write           # the JUnit check
  security-events: write  # the lint SARIF upload

jobs:
  mcp:
    runs-on: windows-latest   # or ubuntu-latest, macos-latest
    steps:
      - uses: actions/checkout@v6
      - uses: aircurtain/action@v1
        with:
          suite: bench.yaml
```

Every step runs even when an earlier one fails, so a pull request always gets all the
reports; the job fails when any step failed. The inputs (`version`, `suite`, `policy`,
`lock`, `lint`, `sarif`, `junit`, `working-directory`) and outputs (`bench-exit`,
`lint-exit`, `lock-exit`) are listed in [the Action's README](../packaging/github-action/README.md).

## The bench suite

`bench chaos` starts each server the suite names, runs each case `n` times under seeded
faults (`--seed` makes a run reproducible), through the same policy and lockfile as
production. It needs no model API key.

```yaml
version: 1
server: { name: fs, command: [npx, -y, "@modelcontextprotocol/server-filesystem@2025.11.25", "."] }
defaults: { n: 5, k: 5, timeout: 10s, seed: 42 }
gates:
  pass_hat_k: { k: 5, min: 1.0 }
  latency_p95_ms: 500
  lint: { max_errors: 0 }
chaos:
  profiles:
    hostile: { malformed_frame: { p: 0.2 }, slow_reader: { p: 0.1, ms: 50 } }
    load: { burst: { p: 0.2, size: 4 }, duplicate_request: { p: 0.1 } }
cases:
  - id: read-readme
    call: { tool: read_text_file, args: { path: README.md } }
    chaos: [hostile, load]
    expect:
      no_error: true
      healthy_after: true
      result: { cel: 'result.content[0].text.contains("aircurtain")' }
```

`expect` also takes `is_error`, `output_schema_valid`, `latency_ms: { max: N }`,
`deterministic` and `no_late_messages`.

- **pass@k** is the chance that at least one of *k* attempts succeeds; **pass^k** that all
  *k* succeed. Gate on pass^k when a tool must behave the same on every retry.
- `--format junit --out results.xml`, `--format json` and `--format markdown` write
  reports. `bench compare A B` exits 1 when run B regresses against A (per-case pass^k and
  p95).
- `bench llm -f bench.yaml` adds model trials (does the model pick the expected tool with
  valid arguments from the catalog the host sees?). It needs a model API key;
  `--dry-run` shows what it would send.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Passed. |
| 1 | A check failed: drift, an error finding, a failed gate. |
| 2 | Unusable input: a missing or invalid suite, policy, lockfile or catalog. |
| 3 | A server could not be started or did not answer. |
| 4 | A report could not be written, or an internal error. |

## Recommended pull-request flow

1. A dependency update changes a server's tool description: `lock --check` fails and the
   job summary names the changed fields.
2. Review the change (`aircurtain lock diff` locally). If it is intended, run
   `aircurtain lock --update SERVER` and commit the new `mcp.lock.json` in the same pull
   request, where the diff is reviewed.
3. `policy check --ci` also fails on a committed `mode: monitor` and on allow-all rules
   that slipped in.
