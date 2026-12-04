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
