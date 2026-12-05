# Performance

## Passthrough overhead (plan §16, E03-S01-T02)

`cargo xtask perf overhead [--calls 10000] [--max-p99-us 1000] [--warmup 500]` builds the
release binaries, then sends N sequential `tools/call echo` requests with a 1 KB argument:

1. **direct**: to `ac-fixture` over stdio;
2. **through**: to the same fixture behind `aircurtain wrap --headless --no-policy`, which
   records every frame in a scratch trace database.

Each request→response round trip is recorded in an HdrHistogram (µs). The command prints
p50, p99, p99.9 and max for both runs, plus the **added p99** (through p99 − direct p99),
and exits 1 when the added p99 exceeds `--max-p99-us`.

### Reference results

| Date | Machine | Build | Calls | Direct p50 / p99 / p99.9 | Through p50 / p99 / p99.9 | Added p99 | Budget |
|---|---|---|---|---|---|---|---|
| 2026-12-04 | AMD Ryzen 9 5900X (12 cores), 32 GB RAM, Windows 11 Pro for Workstations (build 26300) | release, Rust 1.100 | 10,000 (+500 warm-up) | 88 / 147 / 172 µs | 213 / 317 / 376 µs | **170 µs** | 1000 µs ✅ |

Raw output:

```text
run             p50      p99    p99.9      max  (µs, 10000 calls, 1 KB echo)
direct           88      147      172      220
through         213      317      376      408
added p99: 170 µs (budget 1000 µs)
```

The through run includes the Phase 1 floor pipeline (`floor::standard()`: frame guard,
in-flight guard, response correlation, `x-mcp` header filter, call-target guard, catalog
commit) and the trace store writer.

## Sanitizer (plan §9.5, §16; E11-EN01-T03)

`cargo bench -p aircurtain-engine --bench sanitizer` runs `sanitize()` with the default
settings (strip invisible, annotate/block injection, neutralize exfil links, redact
secrets; PII off) over a 1.02 MiB `tools/call` result: ~900 KiB of mixed prose, code,
markdown links and accented text in one `content` text item, plus 1,000 rows of
`structuredContent`, with one exfil image, one AWS key and one zero-width space. The
input clone is outside the measurement. Set `AC_BENCH_SPLIT=1` to also print each
detector's time on the text alone.

Budget: **≤ 5 ms per MiB**.

| Date | Machine | Build | Time per 1.02 MiB | Budget |
|---|---|---|---|---|
| 2026-12-04 | AMD Ryzen 9 5900X (12 cores), 32 GB RAM, Windows 11 Pro for Workstations (build 26300) | bench profile, Rust 1.100 | **4.19 ms** (4.11–4.26) | 5 ms ✅ |

Per detector on the 900 KiB text (`AC_BENCH_SPLIT=1`): invisible 0.46 ms, normalize
1.31 ms, injection (normalize + Aho-Corasick) 1.68 ms, exfil links 0.48 ms, secrets
0.10 ms, PII (opt-in) 1.84 ms.

What got it under budget (the first version took 30.7 ms):

- **NFKC only where needed.** Plain ASCII is copied to the normalized text in bulk
  (single spaces included); NFKC runs only on non-ASCII runs that fail the NFKC quick
  check.
- **Byte-level invisible scan.** Only candidate UTF-8 lead bytes are decoded.
- **Leftmost-longest Aho-Corasick DFA** instead of overlapping matching.
- **Links:** markdown link targets are found by scanning for `](`, and `Url::parse` runs
  only on URLs that may carry data.
- **ASCII word boundaries in the PII patterns.** A Unicode `\b` makes the regex crate
  fall back to its slowest engine on non-ASCII text.
- **`structuredContent` scanned once, joined.** A transform runs string by string only
  when it found something in the joined text.

## Injection corpus (E11-EN01-T03)

`cargo nextest run -p aircurtain-engine injection_corpus` scores
`crates/ac-engine/testdata/injection/{positive,negative}/*.txt`: 52 hand-written
injection samples and 50 ordinary ones (docs, code, emails, notes). A sample counts as
detected at score ≥ 0.3. On 2026-12-04: recall 1.000 (52/52), false-positive rate 0.000
(0/50); the thresholds are recall ≥ 0.8 and FPR ≤ 0.05.

The positives were written together with the phrase list, so the recall is optimistic.
Paraphrased or translated injections without any listed phrase are not detected. That
is the documented limit of a deterministic detector (plan §21).

## Performance gate (plan §16, E13-EN01-T02)

`cargo xtask perf gate` builds the release binaries (fat LTO, ADR-0008) and checks every
plan §16 budget, then compares each metric with `perf-baseline.json` for this machine
(`--machine`, else `$PERF_MACHINE`, else `local`): a value more than 20% over its
baseline, and over a per-metric noise floor, fails. `--update-baseline` records the
values, and refuses to while any metric is over budget. CI runs it on every pull request
(`git-hub/workflows/perf.yml`, machine `gh-windows-latest`).

| Metric | How | Budget |
|---|---|---|
| `overhead.passthrough.added_p50_us` / `_p99_us` | `perf overhead --profile passthrough` (`wrap --no-policy`) | p99 < 1 ms |
| `overhead.full_waf.added_p50_us` / `_p99_us` | `perf overhead --profile full-waf`: `examples/policy-heavy.yaml` (20 CEL rules, a hidden parameter lock, egress checks, the sanitizer) | p99 < 3 ms |
| `bench.sanitize_1mib_ms` | criterion `sanitize_1mib_mixed` | < 5 ms |
| `bench.strict_parse_hash_100_tools_ms` | criterion `strict_parse_hash_100_tools`: `Frame::decode` of a 69 KiB `tools/list` result, then each tool's lock pin | < 2 ms |
| `size.binary_mb` | `target/release/aircurtain.exe` | < 40 MB (ADR-0008 amendment) |
| `size.ui_gzip_kb` | `ui/scripts/size-check.mjs` | < 500 KB |
| `rss.wrap_idle_mb` | an idle `wrap --headless` after 5 s | < 30 MB |

### Reference results (2026-12-05)

Same machine as above, release with fat LTO, 3,000 calls (+300 warm-up) per profile:

| Metric | Value | Budget |
|---|---:|---|
| passthrough added p50 / p99 | 151 / 212 µs | ✅ |
| full WAF added p50 / p99 | 723 / 1,075 µs | ✅ |
| sanitizer, 1 MiB | 4.18 ms | ✅ |
| strict parse + hash, 100 tools | 1.87 ms | ✅ (was 2.96 ms; the lock pin now canonicalizes each member once) |
| binary | 34.07 MB | ✅ (budget raised from 25 to 40 MB, ADR-0008) |
| UI, gzip | 212.8 KB | ✅ |
| idle RSS of `wrap` | 16.7 MB | ✅ |

The binary was over the original 25 MB target even with fat LTO and stripping (39.4 MB
without them). Rather than trade latency (`opt-level = "s"`) or the TLS crypto provider
for size, the budget was raised to 40 MB (ADR-0008 amendment); the baseline comparison
still catches growth of more than 20%.
