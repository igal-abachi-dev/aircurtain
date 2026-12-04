# ADR-0007 · Windows file replacement, excluded ports, and SQLite

## Status

Proposed. Tested on the local Windows MSVC runner.

## Context

Wrapper processes share a trace database. Policy and host-config writes need atomic replacement, and the inspector needs a fallback when Windows reserves a port.

## Consequences

File replacement needs bounded retry and a diagnostic that preserves the OS error. The database commit tail reinforces keeping storage off the forwarding path.

## Evidence

```powershell
cargo build --release --manifest-path spikes/winio/Cargo.toml
.\spikes\winio\target\release\winio-spike.exe locks
netsh int ipv4 show excludedportrange protocol=tcp
.\spikes\winio\target\release\winio-spike.exe bind 53397
.\spikes\winio\target\release\winio-spike.exe bind 53499
.\spikes\winio\target\release\winio-spike.exe sqlite 60
```

| Experiment | Result |
|---|---|
| Reader held the target open without delete sharing | `PermissionDenied`, os error **5**, on attempts 1 and 2. Persisted on attempt 3 after the reader exited. |
| Reader held the target open with ordinary Rust read access | `PermissionDenied`, os error **5**, on attempts 1 and 2. Persisted on attempt 3 after the reader exited. |
| Loopback binds within reported exclusions 53397–53496 and 53499–53598 | `PermissionDenied`, os error **10013**, for both tested ports. |

Both lock cases observed backoffs of 19 ms and 13 ms. A retry restricted to os error 32 would have stopped on the first attempt.

The 60-second run used five writers, one read-only process, WAL, `synchronous=NORMAL`, a 5-second busy timeout, and 512-row `BEGIN IMMEDIATE` batches on a 25 ms target cadence. It committed **5,244,416 rows** in **10,243 batches**, or **86,899.6 rows/s**, with **0 SQLITE_BUSY errors**. The commit call measured **99.778 ms p99** and the reader polled 1,187 times.

## Decision

Keep the SQLite connection and transaction settings in plan §13. Treat os error 10013 as a recoverable port-selection failure on the Windows loopback UI listener. Propose applying the plan's five-attempt, 10–30 ms jittered replacement retry to Windows os errors 5 and 32, preserving the final error for persistent access denials.
