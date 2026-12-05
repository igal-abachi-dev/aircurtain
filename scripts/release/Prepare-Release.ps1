<#
.SYNOPSIS
  Checks that a release tag is ready to push, then prints the Sourcetree steps.
  Read-only: it never commits, tags, fetches or pushes; you do those in Sourcetree.

.DESCRIPTION
  Two kinds of tag start two different GitHub workflows:

    v0.1.0-preview.N  -> .github/workflows/release-preview.yml (E13-EN02-T01):
                         an unsigned Windows zip + checksums, published as a prerelease.
    vX.Y.Z            -> .github/workflows/release.yml (dist, E13-EN02-T02): every
                         platform, the PowerShell and shell installers, checksums, the
                         SBOM and build attestations.

  The checks:
    - GitHub only runs workflows from .github/workflows (not git-hub/).
    - A dist tag's version must equal the workspace version in Cargo.toml.
    - The tag doesn't exist yet; the working tree is committed and pushed (a tag only
      contains committed work).
    - Optionally (-RunChecks) the local gates: cargo xtask ci, and dist plan.

  Then verify the result on a clean Windows VM with scripts\release\Test-Release.cmd.

.PARAMETER Tag
  The tag to check, e.g. v0.1.0-preview.1 or v0.1.0. Default: the next preview tag.

.PARAMETER RunChecks
  Also run cargo xtask ci (and dist plan for a dist tag). Takes several minutes.

.EXAMPLE
  Prepare-Release.cmd
  Prepare-Release.cmd -Tag v0.1.0 -RunChecks
#>
[CmdletBinding()]
param(
    [string]$Tag,
    [switch]$RunChecks
)

$ErrorActionPreference = 'Continue'
Set-StrictMode -Version Latest

$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$repo = 'igal-abachi-dev/aircurtain'
$problems = New-Object System.Collections.Generic.List[string]
$warnings = New-Object System.Collections.Generic.List[string]

function Ok([string]$Text) { Write-Host "  [ok]   $Text" -ForegroundColor Green }
function Bad([string]$Text) { Write-Host "  [FAIL] $Text" -ForegroundColor Red; $problems.Add($Text) }
function Warn([string]$Text) { Write-Host "  [warn] $Text" -ForegroundColor Yellow; $warnings.Add($Text) }

Push-Location $root
try {
    # The workspace version (first `version = "..."` under [workspace.package]).
    $cargo = Get-Content -Raw (Join-Path $root 'Cargo.toml')
    $version = $null
    if ($cargo -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        $version = $Matches[1]
    }

    if (-not $Tag) {
        $existing = @(& git tag --list 'v0.1.0-preview.*' 2>$null)
        $n = 1
        foreach ($t in $existing) {
            if ($t -match '^v0\.1\.0-preview\.(\d+)$' -and [int]$Matches[1] -ge $n) { $n = [int]$Matches[1] + 1 }
        }
        $Tag = "v0.1.0-preview.$n"
        Write-Host "No -Tag given: checking the next preview tag, $Tag"
    }

    $preview = $Tag -match '^v0\.1\.0-preview\.\d+$'
    $dist = (-not $preview) -and ($Tag -match '^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$')
    Write-Host ""
    Write-Host "Tag $Tag" -ForegroundColor Cyan
    if ($preview) {
        Write-Host "  kind: preview -> release-preview.yml (unsigned Windows zip, prerelease)"
    } elseif ($dist) {
        Write-Host "  kind: release -> release.yml (dist: all platforms, installers, SBOM, attestations)"
    } else {
        Bad "$Tag is neither v0.1.0-preview.N nor vX.Y.Z[-suffix]"
    }
    Write-Host ""
    Write-Host "Checks"

    # 1. Workflows where GitHub looks for them.
    $wf = Join-Path $root '.github\workflows'
    $needed = if ($preview) { @('release-preview.yml') } else { @('release.yml') }
    foreach ($file in $needed) {
        if (Test-Path (Join-Path $wf $file)) {
            Ok ".github\workflows\$file exists"
        } elseif (Test-Path (Join-Path $root "git-hub\workflows\$file")) {
            Bad "$file is in git-hub\workflows; GitHub only runs .github\workflows. Rename the git-hub folder to .github and commit"
        } else {
            Bad "$file not found"
        }
    }
    if ($dist -and -not (Test-Path (Join-Path $root '.github\build-setup.yml'))) {
        Bad '.github\build-setup.yml is missing (dist builds the UI with it)'
    }

    # 2. Versions.
    if ($dist) {
        $tagVersion = $Tag.Substring(1)
        if ($tagVersion -eq $version) {
            Ok "Cargo.toml version is $version"
        } else {
            Bad "dist needs the tag to match the workspace version: Cargo.toml says $version, the tag says $tagVersion. Bump [workspace.package] version (and commit) first"
        }
    } elseif ($preview) {
        Ok "preview tags take their version from the tag (Cargo.toml is $version)"
    }

    # 3. Files every archive ships.
    foreach ($file in @('LICENSE', 'THIRD-PARTY-NOTICES.txt')) {
        if (Test-Path (Join-Path $root $file)) { Ok "$file present" } else { Bad "$file missing" }
    }

    # 4. Git state (read only).
    $remote = (& git remote get-url origin 2>$null)
    if ($remote -match 'github\.com[:/](.+?)(\.git)?$') {
        Ok "origin is $($Matches[1])"
        if ($Matches[1] -ne $repo) { Warn "the packaging files point at $repo, not $($Matches[1])" }
    } else {
        Bad 'no GitHub origin remote'
    }
    if (@(& git tag --list $Tag).Count -gt 0) { Bad "tag $Tag already exists locally" } else { Ok "tag $Tag is new" }
    $dirty = @(& git status --porcelain 2>$null)
    if ($dirty.Count -gt 0) {
        Warn "$($dirty.Count) uncommitted change(s): the tag only contains committed work"
    } else {
        Ok 'working tree is clean'
    }
    # Read only: compares with the last fetched state of origin (it never fetches).
    $ahead = (& git rev-list --count '@{u}..HEAD' 2>$null)
    if ($LASTEXITCODE -eq 0 -and $ahead -and [int]$ahead -gt 0) {
        Warn "$ahead local commit(s) not pushed (as of your last fetch): push the branch before the tag"
    }

    # 5. Optional local gates.
    if ($RunChecks) {
        Write-Host ""
        Write-Host 'Running cargo xtask ci (several minutes)...'
        & cargo xtask ci
        if ($LASTEXITCODE -eq 0) { Ok 'cargo xtask ci' } else { Bad 'cargo xtask ci failed' }
        if ($dist) {
            if (Get-Command dist -ErrorAction SilentlyContinue) {
                & dist plan --tag $Tag | Out-Host
                if ($LASTEXITCODE -eq 0) { Ok 'dist plan' } else { Bad 'dist plan failed' }
            } else {
                Warn 'dist is not installed (cargo install cargo-dist --locked); skipped dist plan'
            }
        }
    }
} finally {
    Pop-Location
}

Write-Host ""
if ($problems.Count -gt 0) {
    Write-Host "Not ready: fix the $($problems.Count) problem(s) above, then run this again." -ForegroundColor Red
    exit 1
}

Write-Host 'Ready. In Sourcetree:' -ForegroundColor Green
Write-Host '  1. Commit everything, then Push the branch (main) to origin.'
Write-Host "  2. Repository > Tag... (or right-click the commit > Tag...): Tag name $Tag,"
Write-Host '     Commit: Working copy parent, tick "Push tag: origin", then Add Tag.'
Write-Host '     (If you forgot the tick: Push, and tick "Push all tags".)'
Write-Host "  3. Watch the run: https://github.com/$repo/actions"
if ($preview) {
    Write-Host "     When it's green: https://github.com/$repo/releases/tag/$Tag has the zip and SHA256SUMS."
} else {
    Write-Host "     When it's green: https://github.com/$repo/releases/tag/$Tag has every platform,"
    Write-Host '     aircurtain-installer.ps1, sha256.sum and aircurtain.cdx.xml.'
}
Write-Host '  4. On a clean Windows VM: copy the scripts\release folder over and run'
Write-Host "     Test-Release.cmd -Tag $Tag"
Write-Host ''
Write-Host 'A failed run: delete the tag on GitHub and locally (Sourcetree: right-click the tag >'
Write-Host 'Delete, tick "Remove tag from remotes"), fix, and tag again.'
exit 0
