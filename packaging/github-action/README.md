# aircurtain GitHub Action

Checks your MCP servers on every pull request:

1. **`lock --check`**: `mcp.lock.json` still matches what the servers serve (rug-pull and drift detection).
2. **`bench chaos`**: your `bench.yaml` cases run n times each under seeded faults, through the same pipeline, policy and lock as production. The gates (`pass_hat_k`, `latency_p95_ms`, `lint`, a baseline) decide pass or fail.
3. **`lint`**: the schema, bloat and security linter over the catalogs the benchmark saw.

The results show up as:

- a **step summary**: a pass@k / pass^k table and the top failures;
- **`::error` annotations** on the failing `bench.yaml` cases and gates;
- **code scanning alerts** from the lint SARIF;
- a **JUnit check** with one test per trial.

The job fails when any of the three steps fails. Every step still runs, so you always get all the reports.

## Usage

```yaml
# .github/workflows/aircurtain.yml
name: aircurtain
on: [pull_request, push]

permissions:
  contents: read
  checks: write           # the JUnit check
  security-events: write  # lint SARIF upload

jobs:
  mcp:
    runs-on: ubuntu-latest   # or windows-latest
    steps:
      - uses: actions/checkout@v6
      - uses: aircurtain/action@v1
        with:
          suite: bench.yaml
```

`aircurtain init` writes this workflow, plus a starter `bench.yaml` and `mcp-policy.yaml`.

## Inputs

| input | default | what |
|---|---|---|
| `version` | `latest` | The release to download, e.g. `0.3.0`. |
| `repository` | `aircurtain/aircurtain` | Where releases are downloaded from. |
| `suite` | `bench.yaml` | The bench suite; empty skips the benchmark. |
| `policy` | | The policy file for the linter's AC-P rules (default `./mcp-policy.yaml` when present). |
| `lock` | `mcp.lock.json` | The lockfile to verify; skipped when it doesn't exist. |
| `lint` | `true` | Run the linter. |
| `sarif` | `true` | Upload the lint SARIF to code scanning. |
| `junit` | `true` | Publish the trials as a JUnit check. |
| `working-directory` | `.` | Where the paths above are resolved. |
| `binary-path` | | Use this binary instead of downloading (self-tests). |

## Outputs

These outputs are empty when their step was skipped:

- `bench-exit`: the `bench chaos` exit code (0 pass, 1 gate failure, 2 config, 3 server, 4 report).
- `lint-exit`: the `lint` exit code.
- `lock-exit`: the `lock --check` exit code.

## How the binary is installed

The action downloads `aircurtain-<target>.zip` (Windows) or `aircurtain-<target>.tar.xz` (Linux, macOS) from the release, together with its `.sha256` file. It verifies the SHA-256 before extracting and stops with an error if the checksums don't match.

Runners on x64 and ARM64 are supported for Windows, Linux (musl builds) and macOS.

## Fork pull requests

On pull requests from forks, `GITHUB_TOKEN` is read-only, so set `sarif: false` and `junit: false` there. The step summary and the annotations still work. The self-test workflow shows one way to do this.

## Secrets

`bench chaos` needs no API keys. If your suite starts servers that need credentials, pass them as `env:` on the step. aircurtain never logs header or environment values.

## Self-test

In this repository the self-test workflow is `git-hub/workflows/action-selftest.yml`. It builds aircurtain from source and runs the action through `binary-path` on `windows-latest` and `ubuntu-latest`, in two cases:

- the example suite, which must pass;
- a server that crashes on a call, where the action must fail with `bench-exit` 1.
