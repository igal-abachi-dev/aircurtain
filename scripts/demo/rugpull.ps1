<#
.SYNOPSIS
  The rug-pull demo (E09-S01-T02): an MCP server swaps a tool's description after three
  calls, and aircurtain's lockfile keeps the poisoned tool away from the agent.

.DESCRIPTION
  1. Builds aircurtain, the fixture server and the scripted demo host.
  2. Starts the UI hub (`aircurtain inspect`) on a fresh trace database.
  3. Run 1, dev mode (no lockfile): the server pulls the rug and the poisoned
     send_email goes straight through to the host.
  4. Pins the server's tools with `aircurtain lock`.
  5. Run 2, `wrap --lock`: after the same rug pull, send_email is hidden, calling it is
     refused (-32011) and the UI shows a red "Lock alert" banner.

  Narration goes to stderr. See docs/demo.md for recording the GIF.

.PARAMETER NoBrowser
  Don't open the browser; stop the hub at the end (for unattended runs).

.PARAMETER Release
  Use release builds.

.PARAMETER Pause
  Seconds to wait between steps (default 2), so a recording can follow along.
#>
[CmdletBinding()]
param(
    [switch]$NoBrowser,
    [switch]$Release,
    [int]$Pause = 2
)

# Native tools (cargo, aircurtain) write progress to stderr; Windows PowerShell 5.1 would
# turn that into errors under 'Stop' when stderr is redirected, so exit codes are checked
# explicitly instead.
$ErrorActionPreference = 'Continue'
Set-StrictMode -Version Latest

function Say([string]$Text) {
    [Console]::Error.WriteLine("`n== $Text")
}

$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$profileDir = if ($Release) { 'release' } else { 'debug' }
$cargoProfile = if ($Release) { @('--release') } else { @() }

Say 'Building aircurtain, the fixture server and the demo host'
Push-Location $root
try {
    & cargo build @cargoProfile -p aircurtain --bin aircurtain
    if ($LASTEXITCODE -ne 0) { throw 'cargo build (aircurtain) failed' }
    & cargo build @cargoProfile -p aircurtain-testkit --bin ac-fixture --example rugpull_host
    if ($LASTEXITCODE -ne 0) { throw 'cargo build (testkit) failed' }
} finally {
    Pop-Location
}
$target = Join-Path $root "target\$profileDir"
$ac = Join-Path $target 'aircurtain.exe'
$fixture = Join-Path $target 'ac-fixture.exe'
$hostExe = Join-Path $target 'examples\rugpull_host.exe'

$work = Join-Path ([IO.Path]::GetTempPath()) ("aircurtain-demo-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $work | Out-Null
$db = Join-Path $work 'traces.db'
Say "Workspace: $work"

Say 'Starting the UI hub (aircurtain inspect)'
$hubLog = Join-Path $work 'hub.log'
$hubArgs = @('--db', $db, 'inspect')
if ($NoBrowser) { $hubArgs += '--no-open' }
$hub = Start-Process -FilePath $ac -ArgumentList $hubArgs -WorkingDirectory $work `
    -RedirectStandardError $hubLog -WindowStyle Hidden -PassThru
$uiUrl = $null
for ($i = 0; $i -lt 100 -and -not $uiUrl; $i++) {
    Start-Sleep -Milliseconds 200
    if (Test-Path $hubLog) {
        $line = Get-Content $hubLog -ErrorAction SilentlyContinue | Where-Object { $_ -match 'UI at (\S+)' } | Select-Object -First 1
        if ($line -and $line -match 'UI at (\S+)') { $uiUrl = $Matches[1] }
    }
}
if (-not $uiUrl) { throw "the hub did not start; see $hubLog" }
Say "UI: $uiUrl"
Start-Sleep -Seconds $Pause

$pull = @('--behaviour', 'rugpull-after=3')

Say 'Run 1 - dev mode, no lockfile: the poisoned send_email reaches the host'
& $hostExe $ac --db $db wrap --headless --name mail -- $fixture @pull
Say "Run 1 finished (exit ${LASTEXITCODE}: the rug pull went through)"
Start-Sleep -Seconds $Pause

Say 'Pinning the benign server with aircurtain lock'
Push-Location $work
try {
    & $ac lock --server mail -- $fixture --behaviour rugpull-after=1000
    if ($LASTEXITCODE -ne 0) { throw 'aircurtain lock failed' }
} finally {
    Pop-Location
}
Get-Content (Join-Path $work 'mcp.lock.json') | Select-Object -First 12 | ForEach-Object { [Console]::Error.WriteLine("   $_") }
Start-Sleep -Seconds $Pause

Say 'Run 2 - wrap --lock: the same rug pull, now against the lockfile'
& $hostExe $ac --db $db wrap --headless --name mail --lock --workspace $work -- $fixture @pull
$blocked = $LASTEXITCODE -eq 0
if ($blocked) {
    Say 'Run 2: send_email was hidden and refused; the UI shows the lock alert'
} else {
    Say 'Run 2: send_email was NOT blocked (unexpected)'
}

if ($NoBrowser) {
    Stop-Process -Id $hub.Id -ErrorAction SilentlyContinue
    Say "Hub stopped. Trace database: $db"
} else {
    Say "The hub keeps running at $uiUrl (pid $($hub.Id)); stop it with: Stop-Process -Id $($hub.Id)"
}
if (-not $blocked) { exit 1 }
