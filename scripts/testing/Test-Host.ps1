<#
.SYNOPSIS
  Guided run of docs/testing/manual-hosts.md for one AI tool (E03-S01-T04): checks that
  a real host starts its servers through aircurtain, that the traffic reaches RPC Optics,
  that nothing is left running when the host quits, and that uninstall restores the
  config byte for byte.

.DESCRIPTION
  Run it on your own machine, once per host you use. Everything a script can check is
  checked automatically (config bytes, the backup, the command path, leftover processes,
  the restore); for what only you can see (the host shows the tools, the model's answers,
  the UI) it asks a yes/no question.

  Before you start, the host needs one stdio MCP server in its config, for example the
  filesystem server; the script tells you how to add one when it finds none.

  Safety: it only changes the host's config file, through `ac install` / `ac uninstall`,
  and keeps its own copy of the original. If the final check finds any difference, it
  puts the original back itself. Nothing else on the machine is changed.

  The report (PASS/FAIL per check and a row for the results table in
  docs/testing/manual-hosts.md) is written to the Desktop.

.PARAMETER HostName
  claude-desktop, claude-code, cursor, vscode or codex.

.PARAMETER Scope
  user (default) or project; claude-code also takes local.

.PARAMETER Workspace
  The project folder, for -Scope project or local (default: the current folder).

.PARAMETER Config
  Test this config file instead of the host's default one.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('claude-desktop', 'claude-code', 'cursor', 'vscode', 'codex')]
    [string]$HostName,
    [ValidateSet('user', 'project', 'local')][string]$Scope = 'user',
    [string]$Workspace = (Get-Location).Path,
    [string]$Config
)

$ErrorActionPreference = 'Continue'
Set-StrictMode -Version Latest

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$report = Join-Path ([Environment]::GetFolderPath('Desktop')) "aircurtain-host-$HostName-$stamp.txt"
$results = New-Object System.Collections.Generic.List[object]
$names = @{
    'claude-desktop' = 'Claude Desktop'; 'claude-code' = 'Claude Code'; 'cursor' = 'Cursor'
    'vscode' = 'VS Code'; 'codex' = 'Codex'
}
$display = $names[$HostName]

function Log([string]$Text) {
    Write-Host $Text
    Add-Content -Path $report -Value $Text -Encoding UTF8
}

function Check([string]$Name, [bool]$Ok, [string]$Detail = '') {
    $mark = if ($Ok) { 'PASS' } else { 'FAIL' }
    $color = if ($Ok) { 'Green' } else { 'Red' }
    Write-Host ("   [{0}] {1}" -f $mark, $Name) -ForegroundColor $color
    Add-Content -Path $report -Value ("   [{0}] {1}" -f $mark, $Name) -Encoding UTF8
    if ($Detail) { Log "          $Detail" }
    $results.Add([pscustomobject]@{ Check = $Name; Ok = $Ok })
}

function Ask([string]$Question) {
    while ($true) {
        $answer = Read-Host "   $Question [y/n]"
        if ($null -eq $answer) { return $false }
        if ($answer -match '^\s*y') { return $true }
        if ($answer -match '^\s*n') { return $false }
    }
}

# Runs ac and returns its exit code and output. Windows PowerShell wraps each stderr line
# of a native program in an error record (and Out-String would line-wrap it), so take
# the plain text of every line.
function Invoke-Aircurtain([string[]]$Arguments) {
    $lines = & aircurtain @Arguments 2>&1 | ForEach-Object {
        if ($_ -is [System.Management.Automation.ErrorRecord]) { $_.Exception.Message } else { "$_" }
    }
    [pscustomobject]@{ Code = $LASTEXITCODE; Out = ($lines -join "`n").TrimEnd() }
}

function Same-Bytes([string]$A, [string]$B) {
    $x = [IO.File]::ReadAllBytes($A)
    $y = [IO.File]::ReadAllBytes($B)
    if ($x.Length -ne $y.Length) { return $false }
    for ($i = 0; $i -lt $x.Length; $i++) { if ($x[$i] -ne $y[$i]) { return $false } }
    return $true
}

function Default-Config {
    $home_ = $env:USERPROFILE
    switch ($HostName) {
        'claude-desktop' { return Join-Path $env:APPDATA 'Claude\claude_desktop_config.json' }
        'claude-code' {
            if ($Scope -eq 'project') { return Join-Path $Workspace '.mcp.json' }
            return Join-Path $home_ '.claude.json'
        }
        'cursor' {
            if ($Scope -eq 'project') { return Join-Path $Workspace '.cursor\mcp.json' }
            return Join-Path $home_ '.cursor\mcp.json'
        }
        'vscode' {
            if ($Scope -eq 'project') { return Join-Path $Workspace '.vscode\mcp.json' }
            return Join-Path $env:APPDATA 'Code\User\mcp.json'
        }
        'codex' {
            if ($Scope -eq 'project') { return Join-Path $Workspace '.codex\config.toml' }
            return Join-Path $home_ '.codex\config.toml'
        }
    }
}

# Children of the given process ids, recursively (to find what the wrapped servers spawned).
function Descendants([int[]]$Roots) {
    $all = @(Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name)
    $found = New-Object System.Collections.Generic.List[object]
    $queue = New-Object System.Collections.Generic.Queue[int]
    foreach ($r in $Roots) { $queue.Enqueue($r) }
    while ($queue.Count -gt 0) {
        $parent = $queue.Dequeue()
        foreach ($p in $all | Where-Object { $_.ParentProcessId -eq $parent }) {
            $found.Add($p)
            $queue.Enqueue([int]$p.ProcessId)
        }
    }
    return $found
}

# ---------------------------------------------------------------- preconditions
$os = Get-CimInstance Win32_OperatingSystem
Log "aircurtain host test: $display, $(Get-Date -Format o)"
Log "machine: $($os.Caption) build $($os.BuildNumber)"
if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) {
    Write-Host 'ac is not on PATH. Install aircurtain (README, Get started), or build it and add target\release to PATH.' -ForegroundColor Red
    exit 2
}
$acPath = (Get-Command aircurtain).Source
Log "ac: $acPath"
$hostVersion = Read-Host "$display version (Help > About; Enter to skip)"
Log "host version: $hostVersion"

if (-not $Config) { $Config = Default-Config }
$scopeArgs = @('--host', $HostName, '--config', $Config)
if ($HostName -eq 'claude-code' -and $Scope -eq 'local') {
    $scopeArgs = @('--host', $HostName, '--scope', 'local', '--workspace', $Workspace)
}
Log "config: $Config"
if (-not (Test-Path $Config)) {
    Write-Host "No config file at $Config. Add one stdio MCP server to $display first; see docs/testing/manual-hosts.md." -ForegroundColor Red
    exit 2
}

$work = Join-Path $env:TEMP "aircurtain-host-$HostName-$stamp"
New-Item -ItemType Directory -Force $work | Out-Null
$original = Join-Path $work 'original'
Copy-Item -LiteralPath $Config $original
Log "a copy of the original config: $original"

Log ''
Log '== 0. aircurtain doctor'
$doctor = Invoke-Aircurtain @('doctor')
$fails = @($doctor.Out -split "`n" | Where-Object { $_ -match '\bFAIL\b' })
$warns = @($doctor.Out -split "`n" | Where-Object { $_ -match '\bWARN\b' })
Check 'doctor reports no FAIL lines' ($fails.Count -eq 0) ($fails -join ' | ')
foreach ($w in $warns) { Log "          note: $($w.Trim())" }

# ---------------------------------------------------------------- 1. dry run
Log ''
Log "== 1. ac install --host $HostName --dry-run"
$dry = Invoke-Aircurtain (@('install') + $scopeArgs + @('--dry-run'))
Log $dry.Out
$wrapped = @($dry.Out -split "`n" | Where-Object { $_ -match '^\s+\S+\s+wrapped\s*$' })
if ($wrapped.Count -eq 0) {
    Write-Host ''
    Write-Host "$display has no stdio server to wrap. Add one, for example the filesystem server:" -ForegroundColor Yellow
    Write-Host '  "filesystem": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "C:\\ac-test"] }'
    Write-Host '(under "mcpServers", or "servers" for VS Code; Codex: [mcp_servers.filesystem] in config.toml), then run this again.'
    exit 2
}
Check 'the dry run lists a stdio entry as wrapped' $true ($wrapped -join ', ').Trim()
$diffLines = @($dry.Out -split "`n" | Where-Object { $_ -match '^[+-][^+-]' })
$touchesOnlyCommand = @($diffLines | Where-Object { $_ -notmatch '"command"|"args"|command\s*=|args\s*=' }).Count -eq 0
Check 'the diff changes only command and args' $touchesOnlyCommand
Check 'the dry run wrote nothing' (Same-Bytes $Config $original)

# ---------------------------------------------------------------- 2. install
Log ''
Log "== 2. ac install --host $HostName"
$install = Invoke-Aircurtain (@('install') + $scopeArgs)
Log $install.Out
Check 'install succeeded' ($install.Code -eq 0)
$backupLine = @($install.Out -split "`n" | Where-Object { $_ -match 'backup: (.+)$' }) | Select-Object -First 1
$backup = if ($backupLine -match 'backup: (.+)$') { $Matches[1].Trim() } else { $null }
Check 'a backup was written and equals the original' ([bool]($backup -and (Test-Path -LiteralPath $backup) -and (Same-Bytes $backup $original))) "$backup"
$text = Get-Content -Raw -LiteralPath $Config
Check 'the entry now starts aircurtain.exe wrap by its absolute path' (($text -match 'aircurtain\.exe') -and ($text -match 'wrap'))

# ---------------------------------------------------------------- 3-4. the host
Log ''
Log "== 3. Restart $display"
Write-Host ''
Write-Host "   Quit $display completely (also from the tray icon; for Claude Code start a new session), then start it again." -ForegroundColor Cyan
Read-Host '   Press Enter once it is running'
Check "$display shows the server as connected, with its tools" (Ask "Does $display show the server connected, with its tools?")
Log ''
Log '== 4. Use it'
Write-Host '   Ask the model to use the server a few times over ~10 minutes (for the filesystem server: list the folder, read a file).' -ForegroundColor Cyan
Check 'every call succeeded and the results were right' (Ask 'Did every call succeed with the right results?')

# The wrapped servers and what they started, while the host runs.
$wraps = @(Get-CimInstance Win32_Process -Filter "Name = 'aircurtain.exe'" | Where-Object { $_.CommandLine -match '\swrap\s' })
Check 'aircurtain wrap processes are running for the host' ($wraps.Count -gt 0) "$($wraps.Count) process(es)"
$tree = @($wraps | ForEach-Object { [pscustomobject]@{ ProcessId = $_.ProcessId; Name = $_.Name } }) + @(Descendants ([int[]]@($wraps | ForEach-Object { $_.ProcessId })))
Log "          processes under the wraps: $(($tree | ForEach-Object { "$($_.Name)#$($_.ProcessId)" }) -join ', ')"

# ---------------------------------------------------------------- 5. the UI
Log ''
Log '== 5. RPC Optics'
$hub = Start-Process -FilePath $acPath -ArgumentList 'inspect' -PassThru -WindowStyle Minimized
Start-Sleep -Seconds 2
Write-Host '   The browser opens RPC Optics (if not, open the URL ac inspect printed).' -ForegroundColor Cyan
Check 'the session is in the sidebar, live, under the entry''s name' (Ask 'Is the session in the sidebar, live, with the server''s name?')
Check 'the timeline shows the handshake, tools/list and every tools/call with responses' (Ask 'Does the timeline show initialize or server/discover, tools/list and each tools/call with its response?')
Check 'a frame''s detail shows its raw JSON' (Ask 'Does clicking a frame show its raw JSON?')

# ---------------------------------------------------------------- 6. quit
Log ''
Log "== 6. Quit $display"
Write-Host "   Quit $display completely (tray icon too)." -ForegroundColor Cyan
Read-Host '   Press Enter once it has quit'
Start-Sleep -Seconds 5
$alive = @($tree | Where-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue })
Check 'nothing aircurtain started is still running' ($alive.Count -eq 0) (($alive | ForEach-Object { "$($_.Name)#$($_.ProcessId)" }) -join ', ')
Check 'the session shows as ended in the UI' (Ask 'Does the UI show the session as ended?')
if ($hub -and -not $hub.HasExited) { Stop-Process -Id $hub.Id -Force -ErrorAction SilentlyContinue }

# ---------------------------------------------------------------- 7. uninstall
Log ''
Log "== 7. ac uninstall --host $HostName"
$uninstallArgs = @('uninstall') + $scopeArgs
$uninstall = Invoke-Aircurtain $uninstallArgs
Log $uninstall.Out
$restored = Same-Bytes $Config $original
Check 'uninstall restored the config byte for byte' $restored
if (-not $restored) {
    Copy-Item -LiteralPath $original $Config -Force
    Log "          the original was put back from $original"
}

# ---------------------------------------------------------------- 8-9. host specifics
if ($HostName -eq 'codex') {
    $codex = Invoke-Aircurtain @('install', '--host', 'codex', '--scope', 'project', '--workspace', $Workspace, '--dry-run')
    Check 'codex project scope warns about trusted projects' ($codex.Out -match 'trusted')
}
if ($HostName -eq 'claude-code') {
    $local = Invoke-Aircurtain @('install', '--host', 'claude-code', '--scope', 'local', '--workspace', $Workspace, '--dry-run')
    Check 'claude-code local scope warns that Claude Code may rewrite the file' ($local.Out -match 'may rewrite')
}

# ---------------------------------------------------------------- summary
$failed = @($results | Where-Object { -not $_.Ok })
$cell = if ($failed.Count -eq 0) { 'PASS' } else { 'FAIL' }
$win = if ([int]$os.BuildNumber -ge 22000) { 'Windows 11' } else { 'Windows 10' }
Log ''
Log '== Summary'
Log ("{0}: {1} on {2} (build {3}), {4} of {5} checks passed, {6} version {7}" -f $cell, $display, $win, $os.BuildNumber, ($results.Count - $failed.Count), $results.Count, $display, $hostVersion)
foreach ($f in $failed) { Log "   failed: $($f.Check)" }
Log "For docs/testing/manual-hosts.md, Results: | $display | ${win}: $(if ($failed.Count -eq 0) { 'ok' } else { 'failed' }) $(Get-Date -Format yyyy-MM-dd) |"
Log "report: $report"
if ($failed.Count -eq 0) { exit 0 }
exit 1
