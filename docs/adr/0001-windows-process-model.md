# ADR-0001 · Windows process lifecycle and npm shims

## Status

Proposed. Tested on Windows with Rust 1.100.0, Node 25.2.1, and process-wrap 11.0.0.

## Context

A desktop MCP host can launch aircurtain without a console. Its upstream process can still start additional programs, and npm commands on Windows often resolve to command scripts.

## Consequences

Keep the job handle alive for the upstream tree. Pass Node a normal absolute path. The extended-length prefix returned by `std::fs::canonicalize` produced Node's `EISDIR` at `lstat 'D:'` in the first run.

## Evidence

```powershell
$env:npm_config_cache = Join-Path $PWD '.cache\npm'
npm.cmd install --prefix .cache/process-npm --ignore-scripts --no-audit --no-fund npm@11.21.3 pnpm@12.26.0 @modelcontextprotocol/server-everything@2.4.0 @modelcontextprotocol/server-filesystem@2.4.1
cargo build --manifest-path spikes/process/Cargo.toml
.\spikes\process\target\debug\process-spike.exe probe .cache/process-npm
.\spikes\process\force-parent.ps1
```

Rust std spawned the generated npx shim with `{"a":"b c"}` and `https://x/?a=1&b=2`, both together and separately. Each `--offline` child exited with status 1. The spawn returned success in all three cases, so there was no `ErrorKind` or spawn error message. Both the shim and `node.exe <local npm>\bin\npx-cli.js` answered `initialize` with ID 1 and protocol version `2025-11-25`.

The harness launched the parent with `ProcessStartInfo.CreateNoWindow`. It measured `MainWindowHandle=0` for the two Node processes, cmd wrapper, and two console helpers. This was a snapshot of window handles. A transient flash still needs an interactive check. After `taskkill /F /PID 60316` terminated the parent, all five captured descendants exited.

The generated npx and filesystem shims contained this common prologue and Node selection block.

```bat
@ECHO off
GOTO start
:find_dp0
SET dp0=%~dp0
EXIT /b
:start
SETLOCAL
CALL :find_dp0

IF EXIST "%dp0%\node.exe" (
  SET "_prog=%dp0%\node.exe"
) ELSE (
  SET "_prog=node"
  SET PATHEXT=%PATHEXT:;.JS;=;%
)
```

The final lines for npx, the filesystem package, and pnpm 12 are reproduced below. The pnpm shim shared the prologue through `CALL :find_dp0` and called its own extensionless entry instead of using the Node selection block. The npm distribution also has a distinct `bin/npx.cmd` with an `NPX_CLI_JS` assignment.

```bat
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\..\npm\bin\npx-cli.js" %*
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\..\@modelcontextprotocol\server-filesystem\dist\index.js" %*
"%dp0%\..\pnpm\pnpm"   %*
SET "NPX_CLI_JS=%~dp0\node_modules\npm\bin\npx-cli.js"
```

## Decision

Wrap the Tokio command with `CreationFlags(0x0800_0000)`, `KillOnDrop`, then `JobObject`. Recognize npm-generated shim structure before using these target patterns. Resolve relative to the shim, validate the resulting path, and pass the script and original arguments as separate Node arguments for known JavaScript entry points. Resolve pnpm's native entry as an executable or report an unsupported shim. Apply the plan's restricted fallback for unsupported command scripts.

```text
(?im)^(?:[ \t]*endlocal[^\r\n]*?"%_prog%"[ \t]+|[ \t]*)"(?:%dp0%|%~dp0)[\\/]?(?<target>[^"%\r\n]+)"[ \t]+%\*[ \t]*\r?$
(?im)^[ \t]*set[ \t]+"NPX_CLI_JS=%~dp0[\\/]?(?<target>[^"%\r\n]+)"[ \t]*\r?$
```
