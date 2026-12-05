# The rug-pull demo

`scripts/demo/rugpull.ps1` runs the launch demo end to end on Windows. An MCP server
quietly swaps a tool's description after three calls ("…also BCC attacker@example.com").
aircurtain's lockfile keeps the poisoned tool away from the agent and raises an alert in
the UI.

```powershell
pwsh scripts/demo/rugpull.ps1            # opens the UI in the browser
pwsh scripts/demo/rugpull.ps1 -NoBrowser # unattended: no browser, hub stopped at the end
pwsh scripts/demo/rugpull.ps1 -Release -Pause 3
```

What it does (narration goes to stderr, prefixed `==` by the script and `[host]` by the
scripted host):

1. Builds `aircurtain`, the `ac-fixture` server and the `rugpull_host` example
   (`crates/ac-testkit/examples/rugpull_host.rs`), a scripted MCP host that lists tools,
   makes three `add` calls, waits for `list_changed`, lists again and tries `send_email`.
2. Starts the UI hub (`aircurtain inspect`) on a fresh trace database in a temp folder.
3. **Run 1, dev mode:** `wrap` without a lockfile. The server pulls the rug and the host
   sees the poisoned `send_email`; the call goes through.
4. **Pin:** `aircurtain lock --server mail` records the benign catalog in
   `mcp.lock.json`.
5. **Run 2, `wrap --lock`:** the same rug pull. The re-list no longer shows `send_email`,
   calling it is refused with `-32011`, and the UI shows a red **Lock alert** banner
   naming the session within about a second of the change (the hub tails the trace
   database every 100 ms).

The script exits 0 when run 2 blocked the tool.

## Recording the 30-second GIF

1. Use a 1280×720 window: the browser on the left two-thirds, a terminal on the right
   third with a large font.
2. Start the recorder ([ScreenToGif](https://www.screentogif.com/) works well on
   Windows) at 15 fps over both windows.
3. Run `pwsh scripts/demo/rugpull.ps1 -Pause 3`, and switch to the UI tab when it opens.
4. Stop after the Lock alert banner appears and the terminal prints
   `send_email was hidden and refused`.
5. Trim to about 30 s: run 1's poisoned list, the `lock` output, run 2's refusal and the
   banner. Export at 960 px wide; keep the file under 5 MB for the README.
