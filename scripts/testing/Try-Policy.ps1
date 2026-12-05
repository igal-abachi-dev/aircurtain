<#
.SYNOPSIS
  Tries the core workflow in a few seconds: a policy that allows one tool, enforced on
  real MCP traffic.

.DESCRIPTION
  Starts `aircurtain wrap` around the repository's test server (ac-fixture) with a policy
  that allows only its `echo` tool, then speaks MCP to it over stdio the way a host does,
  and checks each answer:

    1. the MCP handshake (initialize) completes;
    2. tools/list shows only `echo` (the fixture also has add, slow, fail, ...);
    3. calling `echo` returns the text that was sent;
    4. calling `add`, which the policy doesn't list, is refused.

  The session is recorded like any other, so `aircurtain inspect` shows it afterwards.
  The policy lives in a temporary folder that is deleted at the end; nothing else on the
  machine changes.

.PARAMETER Aircurtain
  The aircurtain executable. Default: target\debug or target\release in this checkout,
  else `aircurtain` on PATH.

.PARAMETER Fixture
  The test server. Default: target\debug\ac-fixture.exe (build it with
  `cargo build -p aircurtain-testkit --bin ac-fixture`).
#>
[CmdletBinding()]
param(
    [string]$Aircurtain,
    [string]$Fixture
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')

function Find-Exe([string]$given, [string[]]$candidates, [string]$onPath, [string]$hint) {
    if ($given) { return (Resolve-Path $given).Path }
    foreach ($c in $candidates) { if (Test-Path $c) { return (Resolve-Path $c).Path } }
    if ($onPath) {
        $cmd = Get-Command $onPath -CommandType Application -ErrorAction SilentlyContinue
        if ($cmd) { return $cmd[0].Source }
    }
    throw $hint
}
$Aircurtain = Find-Exe $Aircurtain @("$root\target\debug\aircurtain.exe", "$root\target\release\aircurtain.exe") 'aircurtain.exe' `
    'aircurtain not found: build it (cargo build -p aircurtain) or pass -Aircurtain PATH'
$Fixture = Find-Exe $Fixture @("$root\target\debug\ac-fixture.exe", "$root\target\release\ac-fixture.exe") $null `
    'ac-fixture not found: cargo build -p aircurtain-testkit --bin ac-fixture (or pass -Fixture PATH)'

# The policy: one server (the name `wrap --name` gives it), one allowed tool.
$work = Join-Path ([IO.Path]::GetTempPath()) ("aircurtain-try-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory $work | Out-Null
$policy = "version: 1`nservers:`n  fixture:`n    tools:`n      echo: { allow: true }`n"
[IO.File]::WriteAllText((Join-Path $work 'mcp-policy.yaml'), $policy, [Text.UTF8Encoding]::new($false))

Write-Host "aircurtain: $Aircurtain"
Write-Host "server:     $Fixture"
Write-Host "policy:     $work\mcp-policy.yaml (allows only echo)"
Write-Host ''

$psi = New-Object Diagnostics.ProcessStartInfo
$psi.FileName = $Aircurtain
$psi.Arguments = "wrap --headless --name fixture --workspace `"$work`" -- `"$Fixture`""
$psi.UseShellExecute = $false
$psi.RedirectStandardInput = $true
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$psi.CreateNoWindow = $true
# Windows PowerShell (.NET Framework) writes the console input encoding's byte-order mark
# to a child's stdin as soon as it starts, and aircurtain's strict JSON parser refuses
# it (a real host never sends one). UTF-8 without a BOM avoids that.
$utf8 = [Text.UTF8Encoding]::new($false)
$savedInput = [Console]::InputEncoding
try { [Console]::InputEncoding = $utf8 } catch { Write-Verbose "console input encoding unchanged: $_" }
try {
    $proc = [Diagnostics.Process]::Start($psi)
} finally {
    try { [Console]::InputEncoding = $savedInput } catch { Write-Verbose "$_" }
}
$stderr = $proc.StandardError.ReadToEndAsync()
$stdin = $proc.StandardInput.BaseStream
$script:pending = $null

function Send-Line([string]$json) {
    $bytes = $utf8.GetBytes($json + "`n")
    $stdin.Write($bytes, 0, $bytes.Length)
    $stdin.Flush()
}

function Receive-Answer([int]$id) {
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($null -eq $script:pending) { $script:pending = $proc.StandardOutput.ReadLineAsync() }
        if (-not $script:pending.Wait(250)) { continue }
        $line = $script:pending.Result
        $script:pending = $null
        if ($null -eq $line) { throw "aircurtain exited early:`n$($stderr.Result)" }
        $msg = $line | ConvertFrom-Json
        if ($msg.id -eq $id) { return $msg }
    }
    throw "no answer to request $id within 20 s"
}

$results = New-Object Collections.Generic.List[object]
function Check([string]$name, [bool]$ok, [string]$detail) {
    $results.Add([pscustomobject]@{ Check = $name; Ok = $ok })
    $mark = if ($ok) { 'PASS' } else { 'FAIL' }
    $color = if ($ok) { 'Green' } else { 'Red' }
    Write-Host ("{0}  {1}: {2}" -f $mark, $name, $detail) -ForegroundColor $color
}

try {
    Send-Line '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"try-policy","version":"0"}}}'
    $init = Receive-Answer 1
    $server = $init.result.serverInfo
    Check 'handshake' ($null -ne $server) ("server {0} {1}" -f $server.name, $server.version)
    Send-Line '{"jsonrpc":"2.0","method":"notifications/initialized"}'

    Send-Line '{"jsonrpc":"2.0","id":2,"method":"tools/list"}'
    $names = @((Receive-Answer 2).result.tools | ForEach-Object { $_.name })
    Check 'only the allowed tool is listed' (($names -join ',') -eq 'echo') ("tools: " + ($names -join ', '))

    Send-Line '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"echo","arguments":{"text":"hello through aircurtain"}}}'
    $echo = Receive-Answer 3
    $text = if ($echo.result) { $echo.result.content[0].text } else { $echo.error.message }
    Check 'the allowed tool works' ($text -eq 'hello through aircurtain') "echo answered '$text'"

    Send-Line '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"add","arguments":{"a":1,"b":2}}}'
    $add = Receive-Answer 4
    if ($add.error) {
        $refused = $true
        $why = "error {0}: {1}" -f $add.error.code, $add.error.message
    } else {
        $refused = [bool]$add.result.isError
        $why = "tool error: " + $add.result.content[0].text
    }
    Check 'an unlisted tool is refused' $refused $why
} catch {
    Check 'run' $false $_.Exception.Message
} finally {
    $stdin.Close()
    if (-not $proc.WaitForExit(10000)) { $proc.Kill() }
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}

$passed = @($results | Where-Object { $_.Ok }).Count
if ($passed -ne $results.Count -and $stderr.Wait(5000)) {
    Write-Host ''
    Write-Host 'aircurtain said (stderr):'
    Write-Host $stderr.Result
}
Write-Host ''
Write-Host ("{0} of {1} checks passed." -f $passed, $results.Count)
Write-Host "See the session (named fixture) in the browser: aircurtain inspect"
if ($passed -ne $results.Count) { exit 1 }
exit 0
