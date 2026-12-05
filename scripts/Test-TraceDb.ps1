<#
.SYNOPSIS
  Checks a SQLite database using sqlite3.exe from PATH. Opens the database read-only.

.PARAMETER DbPath
  Database path. Defaults to the aircurtain trace database in LocalAppData.

.PARAMETER Quick
  Runs SQLite quick_check instead of the full integrity_check.

.PARAMETER Generic
  Runs SQLite checks without requiring the aircurtain trace schema.

.EXAMPLE
  .\scripts\Test-TraceDb.ps1 -DbPath '.\traces.db'

.EXAMPLE
  .\scripts\Test-TraceDb.ps1 -DbPath '.\other.sqlite' -Generic -Quick

.OUTPUTS
  Diagnostics go to stderr. Exit code 0 means the checks passed. Exit code 1 means a failure.
#>
[CmdletBinding()]
param(
    [string]$DbPath = (Join-Path $env:LOCALAPPDATA 'aircurtain\traces.db'),
    [switch]$Quick,
    [switch]$Generic
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$OutputEncoding = [Text.UTF8Encoding]::new($false)
$previousConsoleEncoding = [Console]::OutputEncoding

try {
    [Console]::OutputEncoding = $OutputEncoding
    $db = Get-Item -LiteralPath $DbPath -Force
    if ($db -isnot [IO.FileInfo] -or $db.Length -eq 0) {
        throw "Expected a nonempty database file at '$DbPath'."
    }
    $sqlite = Get-Command sqlite3.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $sqlite) {
        throw 'sqlite3.exe was not found on PATH. Add its directory to PATH and open a new terminal.'
    }

    $sqlDir = Join-Path $PSScriptRoot 'trace-db'
    $checkFile = if ($Quick) { 'quick-check.sql' } else { 'integrity-check.sql' }
    $sqlFiles = @('database.sql', $checkFile, 'foreign-keys.sql')
    if (-not $Generic) {
        $sqlFiles += 'aircurtain.sql'
    }
    $sqlPaths = $sqlFiles | ForEach-Object { Join-Path $sqlDir $_ }

    $queries = @(
        '.timeout 5000'
        'PRAGMA query_only = ON;'
        'PRAGMA trusted_schema = OFF;'
        'BEGIN;'
        Get-Content -LiteralPath $sqlPaths -Raw -Encoding UTF8
        'COMMIT;'
    )
    [Console]::Error.WriteLine("INFO Database: $($db.FullName) ($($db.Length) bytes)")
    # NUL suppresses the user's .sqliterc, which can change the output or run commands.
    $report = @($queries | & $sqlite.Source -batch -bail -init NUL -noheader -list -readonly $db.FullName)
    $sqliteExitCode = $LASTEXITCODE
    foreach ($line in $report) {
        [Console]::Error.WriteLine($line)
    }
    if ($sqliteExitCode -ne 0) {
        throw "sqlite3 could not complete the checks (exit code $sqliteExitCode)."
    }
    if ($report -like 'FAIL *') { exit 1 }
    [Console]::Error.WriteLine('OK Database checks passed')
    exit 0
} catch {
    [Console]::Error.WriteLine("FAIL $($_.Exception.Message)")
    exit 1
} finally {
    [Console]::OutputEncoding = $previousConsoleEncoding
}
