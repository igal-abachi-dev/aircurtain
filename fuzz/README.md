# Fuzz targets

`cargo-fuzz` targets for every `ac-proto` parser. Each one only checks that nothing panics; `header_decode` also checks that encoding and decoding round-trip.

| Target | Input |
|---|---|
| `strict_json` | raw bytes, parsed with the default and with tight limits |
| `frame_decode` | raw bytes, decoded in both directions, then normalized, re-encoded and batch-split |
| `ndjson_decode` | byte 0 sets the chunk size, byte 1 sets the line cap, the rest is the stream |
| `sse_decode` | byte 0 sets the chunk size, byte 1 sets the event cap, the rest is the stream |
| `header_decode` | UTF-8 text, decoded and encoded as an MCP header value |

```bash
cargo +nightly fuzz run strict_json -- -max_total_time=60
```

CI runs each target for 60 s in the `fuzz-smoke` job (Linux, nightly).

**Windows (MSVC):** `-s none` fails to link (`__start___sancov_pcs`), so you must keep ASan on. The ASan runtime DLL then has to be on `PATH`:

```bash
export PATH="/c/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/<ver>/bin/Hostx64/x64:$PATH"
cargo +nightly fuzz run strict_json -- -max_total_time=60
```
