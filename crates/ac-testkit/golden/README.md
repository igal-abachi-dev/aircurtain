# Golden traces

Recorded from real MCP servers with `record-golden` (E00-EN04-T04). One JSON object per
line: `{"dir":"c2s"|"s2c","t_ms":<offset>,"frame":<JSON-RPC frame>}`. Usernames, the home
folder and the temporary folder are scrubbed to `<USER>`, `<HOME>` and `<TMP>`.

Record on Windows from the repository root (npm shims need the `.cmd` name):

```powershell
cargo build -p aircurtain-testkit --bins
.\target\debug\record-golden.exe server-everything -- npx.cmd -y @modelcontextprotocol/server-everything
.\target\debug\record-golden.exe server-filesystem -- npx.cmd -y @modelcontextprotocol/server-filesystem "<TMP>"
cargo nextest run -p aircurtain-testkit golden
```

`<TMP>` is replaced by a fresh temporary folder holding `hello.txt`.
