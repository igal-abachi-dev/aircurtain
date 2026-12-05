# Golden traces

Recorded from the official reference servers with `record-golden` (E00-EN04-T04), in both
protocol eras: `server-everything` 2.4.0 and `server-filesystem` 2.4.1 (both built on the
TypeScript SDK v2), on 2025-11-25 (`<name>.jsonl`) and 2026-07-28 (`<name>-modern.jsonl`).
Two tests read them: `crates/ac-testkit/tests/golden.rs` checks the format and the
scrubbing, and `crates/ac-engine/tests/golden_traces.rs` runs every frame through our
strict parser, method table, `resultType` handling and lockfile hashing. One JSON object per
line: `{"dir":"c2s"|"s2c","t_ms":<offset>,"frame":<JSON-RPC frame>}`. Usernames, the home
folder and the temporary folder are scrubbed to `<USER>`, `<HOME>` and `<TMP>`.

Record on Windows from the repository root (npm shims need the `.cmd` name):

```powershell
cargo build -p aircurtain-testkit --bins
.\target\debug\record-golden.exe server-everything -- npx.cmd -y @modelcontextprotocol/server-everything
.\target\debug\record-golden.exe server-filesystem -- npx.cmd -y @modelcontextprotocol/server-filesystem "<TMP>"
.\target\debug\record-golden.exe --era modern server-everything-modern -- npx.cmd -y @modelcontextprotocol/server-everything@2.4.0
.\target\debug\record-golden.exe --era modern server-filesystem-modern -- npx.cmd -y @modelcontextprotocol/server-filesystem@2.4.1 "<TMP>"
cargo nextest run -p aircurtain-testkit -p aircurtain-engine golden
```

`<TMP>` is replaced by a fresh temporary folder holding `hello.txt`.

Re-record when a new reference-server or SDK release comes out: a change our parser or
lockfile hashing can't handle then fails `golden_traces`.
