# ADR-0004 · Strict JSON parser performance

## Status

Proposed. The Windows benchmark used Rust 1.100.0 and Criterion 0.8.2.

## Context

Policy and forwarding must agree on the meaning of a frame, including when object keys repeat. The plan sets a maximum overhead of 1.5× at 64 KiB for the duplicate-rejecting parser.

## Consequences

The production codec must apply the frame size cap before parsing. The spike measures parsing into a value and leaves raw-frame storage and canonical hashing to the later protocol work.

## Evidence

```powershell
cargo test --manifest-path spikes/strictjson/Cargo.toml
cargo bench --manifest-path spikes/strictjson/Cargo.toml --bench parse
```

Criterion central estimates for equal-sized JSON-RPC tool catalogs with repeated schemas and text padding.

| Bytes | Plain serde_json | Strict visitor | Ratio |
|---:|---:|---:|---:|
| 1,024 | 3.0204 µs | 3.4760 µs | 1.15× |
| 65,536 | 216.88 µs | 226.43 µs | 1.04× |
| 1,048,576 | 4.0134 ms | 4.8477 ms | 1.21× |
| 16,777,216 | 19.975 ms | 22.200 ms | 1.11× |

The test covers nested duplicate keys, trailing JSON data, and a comparable valid frame.

## Decision

Adopt a `DeserializeSeed` and `Visitor` over `serde_json::Deserializer`. Use `serde_json::Map` with `preserve_order`, reject duplicates in nested objects, and call `Deserializer::end` to reject trailing data. Measured overhead at 64 KiB was 1.04×.
