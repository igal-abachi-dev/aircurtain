# ADR-0008 · Windows release optimization and binary size

## Status

Proposed. Measured with Rust 1.100.0 on x86_64 Windows MSVC.

## Context

The planned release must stay below 25 MB with the embedded UI and support the parse-and-hash latency budget.

## Consequences

The spike exercises major runtime dependencies and includes a 500,000-byte asset. The final binary still needs its own size and latency gates as features land.

## Evidence

```powershell
foreach ($level in @('3', 's', 'z')) {
    $env:CARGO_PROFILE_RELEASE_OPT_LEVEL = $level
    cargo build --release --manifest-path spikes/size/Cargo.toml
    (Get-Item spikes/size/target/release/size-spike.exe).Length
    .\spikes\size\target\release\size-spike.exe 'SELECT 1'
    .\spikes\size\target\release\size-spike.exe
}
```

All three profiles used fat LTO, one codegen unit, stripping, unwind panics, and overflow checks. The smoke test exercised each runtime library. The benchmark parsed, serialized, and SHA-256 hashed a 14,935-byte 100-tool catalog over 10,000 samples.

| `opt-level` | Bytes | p50 | p99 |
|---|---:|---:|---:|
| `3` | 18,969,088 | 136.7 µs | 230.0 µs |
| `"s"` | 13,867,520 | 184.6 µs | 271.3 µs |
| `"z"` | 12,792,320 | 239.9 µs | 345.2 µs |

## Decision

Use `opt-level = 3` for the release. It leaves about 6 MB of headroom against the 25 MB target and had the lowest measured p99.
