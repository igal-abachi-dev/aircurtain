<#
.SYNOPSIS
  Builds a seeded Aircurtain SQLite database and a standalone SQL script for DBeaver.

.PARAMETER OutputDirectory
  Output directory. Defaults to target\dbeaver-demo under the repo root.
  Choose a different output directory to create another copy.
#>
[CmdletBinding()]
param(
    [string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$OutputEncoding = [Text.UTF8Encoding]::new($false)

try {
    if (-not $OutputDirectory) {
        $OutputDirectory = Join-Path $PSScriptRoot '..\target\dbeaver-demo'
    }
    $sqlite = Get-Command sqlite3.exe -CommandType Application
    $migrationDir = Join-Path $PSScriptRoot '..\crates\ac-store\migrations'
    $demoDir = Join-Path $PSScriptRoot 'trace-db\demo'
    $migrations = @(Get-ChildItem -LiteralPath $migrationDir -Filter '*.sql' -File | Sort-Object Name)
    if ($migrations.Count -eq 0) { throw "No migrations found in '$migrationDir'." }

    $sqlParts = @(
        Get-Content -LiteralPath (Join-Path $demoDir 'setup.sql') -Raw -Encoding UTF8
        foreach ($migration in $migrations) {
            $version = [int]($migration.BaseName -split '_', 2)[0]
            Get-Content -LiteralPath $migration.FullName -Raw -Encoding UTF8
            "INSERT INTO schema_migrations (version, applied_at) VALUES ($version, unixepoch() * 1000000);"
        }
        Get-Content -LiteralPath (Join-Path $demoDir 'seed.sql') -Raw -Encoding UTF8
        'COMMIT;'
    )

    $output = New-Item -ItemType Directory -Path $OutputDirectory -Force
    $sqlPath = Join-Path $output.FullName 'create-trace-demo.sql'
    $dbPath = Join-Path $output.FullName 'trace-demo.db'
    $buildPath = Join-Path $output.FullName 'trace-demo.building.db'
    foreach ($path in @($sqlPath, $dbPath, $buildPath)) {
        if (Test-Path -LiteralPath $path) {
            throw "Output already exists at '$path'. Choose another -OutputDirectory."
        }
    }

    $bytes = $OutputEncoding.GetBytes(($sqlParts + '') -join [Environment]::NewLine)
    $file = [IO.File]::Open($sqlPath, [IO.FileMode]::CreateNew)
    try {
        $file.Write($bytes, 0, $bytes.Length)
    } finally {
        $file.Dispose()
    }

    Get-Content -LiteralPath $sqlPath -Raw -Encoding UTF8 |
        & $sqlite.Source -batch -bail -init NUL $buildPath | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "sqlite3 could not create the demo (exit code $LASTEXITCODE)." }

    [IO.File]::Move($buildPath, $dbPath)
    [Console]::Error.WriteLine("Demo database: $dbPath")
    [Console]::Error.WriteLine("Standalone SQL: $sqlPath")
    exit 0
} catch {
    [Console]::Error.WriteLine("FAIL $($_.Exception.Message)")
    exit 1
}
