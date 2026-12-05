<#
.SYNOPSIS
  Builds Windows x64 release assets for manual upload to GitHub Releases.
.PARAMETER Tag
  The release tag. Defaults to v followed by the current Cargo package version.
#>
[CmdletBinding()]
param([string]$Tag)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$target = 'x86_64-pc-windows-msvc'
$zip = "aircurtain-$target.zip"
$installer = 'aircurtain-installer.ps1'
$buildLock = $null

Push-Location $root
try {
    $metadataJson = & cargo metadata --no-deps --locked --format-version=1
    if ($LASTEXITCODE -ne 0) { throw 'Could not read the Cargo workspace metadata.' }
    $metadata = $metadataJson | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'aircurtain').version
    if (-not $Tag) { $Tag = "v$version" }
    if ($Tag -cne "v$version") {
        throw "The installer tag must match the Cargo version. Use v$version or update the workspace version first."
    }
    if (-not (Get-Command dist -CommandType Application -ErrorAction SilentlyContinue)) {
        throw 'Install cargo-dist at the version specified in dist-workspace.toml first.'
    }

    $lockDir = Join-Path $root 'target'
    New-Item -ItemType Directory -Path $lockDir -Force | Out-Null
    $lockPath = Join-Path $lockDir 'manual-release.lock'
    $buildLock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')

    & cargo xtask build-ui
    if ($LASTEXITCODE -ne 0) { throw 'The UI build failed.' }

    # dist reads the build setup from GitHub's conventional path even for a local build.
    $github = Join-Path $root '.github'
    $workflows = Join-Path $github 'workflows'
    $setup = Join-Path $github 'build-setup.yml'
    $createdGithub = $false
    $createdWorkflows = $false
    $createdSetup = $false
    try {
        if (-not (Test-Path -LiteralPath $github -PathType Container)) {
            New-Item -ItemType Directory -Path $github | Out-Null
            $createdGithub = $true
        }
        if (-not (Test-Path -LiteralPath $workflows -PathType Container)) {
            New-Item -ItemType Directory -Path $workflows | Out-Null
            $createdWorkflows = $true
        }
        if (-not (Test-Path -LiteralPath $setup)) {
            [IO.File]::Copy((Join-Path $root 'git-hub\build-setup.yml'), $setup)
            $createdSetup = $true
        }

        & dist build --artifacts=host --installer=powershell --target $target --tag $Tag --allow-dirty
        if ($LASTEXITCODE -ne 0) { throw 'The local cargo-dist build failed.' }
    } finally {
        if ($createdSetup) { [IO.File]::Delete($setup) }
        if ($createdWorkflows) { [IO.Directory]::Delete($workflows) }
        if ($createdGithub) { [IO.Directory]::Delete($github) }
    }

    $distrib = Join-Path $metadata.target_directory 'distrib'
    $zipPath = Join-Path $distrib $zip
    $checksum = (Get-Content -Raw -LiteralPath "$zipPath.sha256").Trim() -split '\s+', 2
    if ((Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash -ne $checksum[0]) {
        throw "The SHA-256 checksum for $zip failed verification."
    }

    $releaseDir = Join-Path $metadata.target_directory "release-assets\$Tag"
    New-Item -ItemType Directory -Path $releaseDir -Force | Out-Null
    $run = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
    $output = Join-Path $releaseDir $run
    $staging = "$output.tmp"
    $assets = @($zip, "$zip.sha256", $installer)
    New-Item -ItemType Directory -Path $staging | Out-Null
    try {
        foreach ($asset in $assets) {
            Copy-Item -LiteralPath (Join-Path $distrib $asset) -Destination $staging
        }
        [IO.Directory]::Move($staging, $output)
    } finally {
        if (Test-Path -LiteralPath $staging) {
            foreach ($asset in $assets) { [IO.File]::Delete((Join-Path $staging $asset)) }
            [IO.Directory]::Delete($staging)
        }
    }

    Write-Host "Upload these assets to GitHub Releases under $Tag"
    foreach ($asset in $assets) { Write-Host (Join-Path $output $asset) }
} finally {
    if ($buildLock) { $buildLock.Dispose() }
    Pop-Location
}
