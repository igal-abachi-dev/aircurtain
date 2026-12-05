<#
.SYNOPSIS
  Times docs/quickstart.md on a clean Windows machine (E13-EN03-T01, E13-EN03 exit
  criterion): from install to seeing a tool call in RPC Optics in under 2 minutes.

.DESCRIPTION
  Hand this to someone new to the project, on a clean Windows 11 VM with Claude Desktop
  installed and at least one stdio MCP server in its config (for example the Filesystem
  server; Node.js needed for npx servers). They follow docs/quickstart.md while the script
  runs each command and keeps the time:

    1. Install aircurtain (-InstallWith installer|winget|scoop|none) timed
    2. ac install --host claude-desktop (--dry-run first)         timed
    3. Restart Claude Desktop                                     timed
    4. ac inspect (opens the browser)                             timed
    5. Ask Claude something that uses a tool; press Enter when    timed: the clock stops
       the call appears in the timeline                                  here
    6. ac lock --from-config <Claude config>   (in a scratch project folder)
    7. ac policy scaffold --server <first server> --yes

  Steps 1-5 are the measured "install to traffic" time (target: under 120 s). The report
  goes to the Desktop; paste its summary into the task's log.

.PARAMETER InstallWith
  installer (default, the main path): irm <release>/aircurtain-installer.ps1 | iex, from
  the -Tag release (or the latest release without -Tag).
  winget: winget install aircurtain (after the winget-pkgs pull request is merged).
  scoop: scoop install of the -Tag release (Scoop must be installed).
  none: aircurtain is already installed (the install isn't timed).

.PARAMETER Tag
  The release to install from, e.g. v0.1.0 (installer) or v0.1.0-preview.1 (scoop).

.PARAMETER Repo
  owner/name of the GitHub repository.

.PARAMETER Cleanup
  At the end, restore Claude Desktop's config (ac uninstall) and stop the UI hub.
#>
[CmdletBinding()]
param(
    [ValidateSet('installer', 'winget', 'scoop', 'none')][string]$InstallWith = 'installer',
    [string]$Tag,
    [string]$Repo = 'igal-abachi-dev/aircurtain',
    [switch]$Cleanup
)

$ErrorActionPreference = 'Continue'
Set-StrictMode -Version Latest
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$report = Join-Path ([Environment]::GetFolderPath('Desktop')) "aircurtain-quickstart-$stamp.txt"
$results = New-Object System.Collections.Generic.List[object]
$config = Join-Path $env:APPDATA 'Claude\claude_desktop_config.json'

function Log([string]$Text) {
    Write-Host $Text
    Add-Content -Path $report -Value $Text -Encoding UTF8
}

function Step([string]$Name, [scriptblock]$Body) {
    Log ''
    Log "== $Name"
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $ok = $false
    try {
        $out = & $Body
        $ok = $true
        if ($null -ne $out) { Log (($out | Out-String).Trim()) }
    } catch {
        Log $_.Exception.Message
    }
    $seconds = [math]::Round($watch.Elapsed.TotalSeconds, 1)
    $mark = if ($ok) { 'PASS' } else { 'FAIL' }
    Log "   $mark ($seconds s)"
    $results.Add([pscustomobject]@{ Step = $Name; Ok = $ok; Seconds = $seconds })
    return $ok
}

function Invoke-Aircurtain([string[]]$Arguments) {
    # Plain text of every line (Windows PowerShell wraps native stderr in error records).
    $output = (& aircurtain @Arguments 2>&1 | ForEach-Object {
            if ($_ -is [System.Management.Automation.ErrorRecord]) { $_.Exception.Message } else { "$_" }
        }) -join "`n"
    if ($LASTEXITCODE -ne 0) { throw "ac $($Arguments -join ' ') exited $LASTEXITCODE`n$output" }
    "ac $($Arguments -join ' ')`n$($output.Trim())"
}

function Refresh-Path {
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User') + ";$env:USERPROFILE\scoop\shims"
}

# Preconditions (not timed).
$os = Get-CimInstance Win32_OperatingSystem
Log "aircurtain quickstart timing, $(Get-Date -Format o)"
Log "machine: $($os.Caption) $($os.Version) build $($os.BuildNumber)"
if (-not (Test-Path $config)) {
    Write-Host "No Claude Desktop config at $config." -ForegroundColor Red
    Write-Host 'Install Claude Desktop and add one stdio MCP server (Settings > Developer > Edit Config), e.g.:'
    Write-Host '  { "mcpServers": { "filesystem": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "C:\\Users\\YOU\\Documents"] } } }'
    exit 2
}
$servers = @()
$parsed = Get-Content -Raw $config | ConvertFrom-Json
if ($parsed.PSObject.Properties.Name -contains 'mcpServers') {
    foreach ($p in $parsed.mcpServers.PSObject.Properties) {
        if ($p.Value.PSObject.Properties.Name -contains 'command') { $servers += $p.Name }
    }
}
if ($servers.Count -eq 0) {
    Write-Host "Claude Desktop's config has no stdio server (mcpServers.<name>.command). Add one first." -ForegroundColor Red
    exit 2
}
$server = $servers[0]
Log "Claude Desktop servers: $($servers -join ', ') (the policy step uses $server)"
if ($InstallWith -eq 'scoop' -and -not $Tag) {
    Write-Host '-InstallWith scoop needs -Tag (the release to install).' -ForegroundColor Red
    exit 2
}
Write-Host ''
Write-Host 'Open docs/quickstart.md (on GitHub) next to this window and follow along.' -ForegroundColor Cyan
Read-Host 'Press Enter to start the clock'

$clock = [Diagnostics.Stopwatch]::StartNew()

if ($InstallWith -eq 'installer') {
    $source = if ($Tag) { "https://github.com/$Repo/releases/download/$Tag" } else { "https://github.com/$Repo/releases/latest/download" }
    Step '1. irm aircurtain-installer.ps1 | iex' {
        $out = Invoke-RestMethod -UseBasicParsing "$source/aircurtain-installer.ps1" | Invoke-Expression 2>&1 | Out-String
        Refresh-Path
        $cargoBin = Join-Path $(if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }) 'bin'
        if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) { $env:Path = "$cargoBin;$env:Path" }
        if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) { throw "ac not on PATH after the installer`n$out" }
        $out.Trim()
    } | Out-Null
} elseif ($InstallWith -eq 'winget') {
    Step '1. winget install aircurtain' {
        $out = & winget install --exact --id aircurtain.aircurtain --accept-source-agreements --accept-package-agreements 2>&1 | Out-String
        Refresh-Path
        if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) { throw "ac not on PATH after winget install`n$out" }
        $out.Trim()
    } | Out-Null
} elseif ($InstallWith -eq 'scoop') {
    Step "1. scoop install ($Tag)" {
        $version = $Tag.TrimStart('v')
        $zip = "aircurtain-$version-x86_64-pc-windows-msvc.zip"
        $base = "https://github.com/$Repo/releases/download/$Tag"
        $manifest = Join-Path $env:TEMP "aircurtain-$stamp.json"
        Invoke-WebRequest -UseBasicParsing "https://raw.githubusercontent.com/$Repo/$Tag/packaging/scoop/aircurtain.json" -OutFile $manifest
        $hash = ((Invoke-WebRequest -UseBasicParsing "$base/$zip.sha256").Content.Trim() -split '\s+')[0].ToLower()
        $m = Get-Content -Raw $manifest | ConvertFrom-Json
        $m.version = $version
        $m.architecture.'64bit'.url = "$base/$zip"
        $m.architecture.'64bit'.hash = $hash
        $m | ConvertTo-Json -Depth 10 | Set-Content -Encoding UTF8 $manifest
        $out = & scoop install $manifest 2>&1 | Out-String
        Refresh-Path
        if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) { throw "ac not on PATH after scoop install`n$out" }
        $out.Trim()
    } | Out-Null
} else {
    Refresh-Path
    if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) {
        Write-Host 'ac is not on PATH; install aircurtain or use -InstallWith.' -ForegroundColor Red
        exit 2
    }
    Log ''
    Log '== 1. install: skipped (already installed)'
}

Step '2. ac install --host claude-desktop' {
    $dry = Invoke-Aircurtain @('install', '--host', 'claude-desktop', '--dry-run')
    $real = Invoke-Aircurtain @('install', '--host', 'claude-desktop')
    "$dry`n$real"
} | Out-Null

Step '3. Restart Claude Desktop' {
    $running = @(Get-Process -Name 'claude' -ErrorAction SilentlyContinue)
    $exe = $null
    foreach ($p in $running) {
        try { if ($p.Path) { $exe = $p.Path } } catch { }
    }
    if (-not $exe) {
        $candidate = Join-Path $env:LOCALAPPDATA 'AnthropicClaude\claude.exe'
        if (Test-Path $candidate) { $exe = $candidate }
    }
    if ($running.Count -gt 0) { $running | Stop-Process -Force; Start-Sleep -Seconds 2 }
    if ($exe) {
        Start-Process $exe
        "restarted $exe"
    } else {
        Read-Host 'Could not find Claude Desktop: start it yourself, then press Enter'
        'started by hand'
    }
} | Out-Null

$hub = $null
Step '4. ac inspect' {
    $script:hub = Start-Process -FilePath (Get-Command aircurtain).Source -ArgumentList 'inspect' -PassThru -WindowStyle Minimized
    Start-Sleep -Seconds 2
    if ($script:hub.HasExited) { throw "ac inspect exited with code $($script:hub.ExitCode)" }
    "UI hub started (pid $($script:hub.Id)); the browser should open on http://127.0.0.1:6274/"
} | Out-Null

Write-Host ''
Write-Host "Now in Claude Desktop, ask something that uses a $server tool." -ForegroundColor Cyan
Step '5. See the traffic in RPC Optics' {
    $answer = Read-Host 'Press Enter the moment the tools/call shows in the timeline (or type "no" if it never does)'
    if ($answer -match '^\s*n') { throw 'the call never appeared in the timeline' }
    'tool call seen in the timeline'
} | Out-Null
$toTraffic = [math]::Round($clock.Elapsed.TotalSeconds, 1)
Log ''
Log "== Install to traffic: $toTraffic s (target: under 120 s)"

$project = Join-Path $env:TEMP "aircurtain-quickstart-$stamp"
New-Item -ItemType Directory -Force $project | Out-Null
Push-Location $project
try {
    Step '6. ac lock --from-config' { Invoke-Aircurtain @('lock', '--from-config', $config) } | Out-Null
    Step "7. ac policy scaffold --server $server" {
        $out = Invoke-Aircurtain @('policy', 'scaffold', '--server', $server, '--yes')
        if (-not (Test-Path (Join-Path $project 'mcp-policy.yaml'))) { throw "no mcp-policy.yaml written`n$out" }
        $out
    } | Out-Null
    Step '   ac policy check' { Invoke-Aircurtain @('policy', 'check') } | Out-Null
} finally {
    Pop-Location
}

if ($Cleanup) {
    Step 'Cleanup: ac uninstall --host claude-desktop, stop the hub' {
        $out = Invoke-Aircurtain @('uninstall', '--host', 'claude-desktop')
        if ($hub -and -not $hub.HasExited) { Stop-Process -Id $hub.Id -Force }
        $out
    } | Out-Null
}

$failed = @($results | Where-Object { -not $_.Ok })
$fast = $toTraffic -lt 120
Log ''
Log '== Summary'
foreach ($r in $results) {
    $mark = if ($r.Ok) { 'PASS' } else { 'FAIL' }
    Log ("   {0}  {1} ({2} s)" -f $mark, $r.Step, $r.Seconds)
}
$verdict = if ($fast -and $failed.Count -eq 0) { 'PASS' } else { 'FAIL' }
Log ("{0}: install to traffic {1} s (< 120 s: {2}), {3} of {4} steps passed, install via {5}, on {6} build {7}" -f $verdict, $toTraffic, $fast, ($results.Count - $failed.Count), $results.Count, $InstallWith, $os.Caption, $os.BuildNumber)
Log "scratch project (lockfile and policy): $project"
Log "report: $report"
if ($verdict -eq 'PASS') { exit 0 }
exit 1
