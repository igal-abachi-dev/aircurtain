# Fuzzing

Every parser and evaluator that sees untrusted input has a [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html)
target under `fuzz/fuzz_targets/`. A target fails on a panic, a stack overflow, a timeout
(10 s per input in CI) or a violated assertion.

| Target | What it exercises |
|---|---|
| `strict_json` | The strict JSON parser, with default and tight limits |
| `frame_decode` | Frame decoding in both directions, normalization, re-encoding, batch splitting |
| `ndjson_decode` | The stdio NDJSON codec over chunked streams |
| `sse_decode` | The SSE codec over chunked streams |
| `header_decode` | MCP header value encoding and decoding (round trip) |
| `cel_compile_eval` | CEL compilation and evaluation: the expression, a newline, then the `args` JSON |
| `pathnorm` | Windows-aware path normalization (idempotent) and `path_within`; a NUL separates path and root |
| `netclass_url` | URL and host classification for SSRF and egress |
| `mrtr_normalize` | MRTR `inputRequests` and `inputResponses` through the normalizer and the ask helpers |
| `policy_yaml_load` | Policy loading: YAML, variable expansion, compilation |

## When it runs

- **Every pull request** (`fuzz-smoke` in `git-hub/workflows/ci.yml`): each target for 60 s.
- **Nightly** (`git-hub/workflows/fuzz-nightly.yml`): each target for 30 minutes, with
  the corpus cached between nights. A crash uploads the reproducer as the
  `fuzz-crash-<target>` artifact and opens an issue labelled `fuzz-crash` (or comments on
  the open one).
- **Before a release:** a 24-hour campaign per target on a large or self-hosted runner,
  started by hand (`workflow_dispatch` with `seconds: 86400`, or locally).

## Run a target locally

Linux or macOS, nightly toolchain:

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run cel_compile_eval -- -max_total_time=300
```

Windows (MSVC) needs AddressSanitizer on, and its runtime DLL on `PATH` (see
`fuzz/README.md`).

## Triage a crash

1. Download the `fuzz-crash-<target>` artifact from the failed run. It contains
   `crash-<sha1>` (or `timeout-…`, `oom-…`).
2. Reproduce:

   ```bash
   cargo +nightly fuzz run <target> path/to/crash-<sha1>
   ```

3. Shrink it to the smallest input that still fails:

   ```bash
   cargo +nightly fuzz tmin <target> path/to/crash-<sha1>
   ```

4. Read the input: `xxd`, or `cargo +nightly fuzz fmt <target> <file>`.
5. Fix the bug in the crate, not in the target. A target is never weakened to make a crash
   go away; if an assertion in the target is wrong, change it in a separate, reviewed
   commit that says why.

## Add the regression test

Every fixed crash gets a test in the crate that owns the code, next to its other tests,
named after what broke (not after the fuzzer):

```rust
#[test]
fn cel_deeply_nested_ternary_is_rejected_not_overflowed() {
    // fuzz: cel_compile_eval crash-4f1c… (issue #123)
    let expr = "true ? ".repeat(200) + "1" + &" : 0".repeat(200);
    assert!(CelProgram::compile("r", &expr).is_err());
}
```

The test is the durable record: `fuzz/corpus/` is not committed (CI keeps it in its
cache), so a reproducer lives on only as a test.

Close the `fuzz-crash` issue from the pull request that adds the test. If the crash is a
security issue (a bypass rather than a crash), follow [SECURITY.md](../SECURITY.md)
instead of a public issue.
