<#
.SYNOPSIS
  Verifies a published aircurtain release on a clean Windows machine (E13-EN02-T01,
  T02, T06). Run it on the VM, not your dev machine: it installs aircurtain.

.DESCRIPTION
  Copy the scripts\release folder to the VM (no repository or Rust needed), then:

    Test-Release.cmd -Tag v0.1.0-preview.1     preview: zip + checksum, then Scoop
    Test-Release.cmd -Tag v0.1.0               dist: PowerShell installer + checksums

  Preview tag (E13-EN02-T01):
    1. Downloads the zip and its .sha256 from the GitHub release; checks the hash.
    2. Runs aircurtain.exe and ac.exe from the zip (--version, doctor, licenses).
    3. Scoop: builds a manifest from packaging/scoop/aircurtain.json at that tag, with
       the release's real URL and hash, and runs `scoop install` on it; then checks the
       aircurtain and ac shims.
  dist tag (E13-EN02-T02, T06):
    1. Downloads the x64 zip, its .sha256 and sha256.sum; checks the hash.
    2. Runs the PowerShell installer the way users will: irm ... | iex.
    3. Checks the installed aircurtain and ac.
    4. With the GitHub CLI installed: gh attestation verify on the zip.

  Every step is logged to a report on the Desktop; paste its summary into the task's log.
  Exit code 0 when everything passed.

  It only changes things under your user (no admin, no services, no drivers), and puts
  back what it found: an existing Scoop install of aircurtain is left alone, and existing
  aircurtain.exe / ac.exe in the installer's folder are backed up and restored. So it is
  safe on a dev machine too, but only a clean machine proves a new user's experience.

  SmartScreen: files downloaded by a script carry no mark of the web, so this script
  never triggers SmartScreen. To check the documented "More info -> Run anyway" step,
  also download the zip once with a browser and run aircurtain.exe from Explorer.

.PARAMETER Tag
  The release tag, e.g. v0.1.0-preview.1 or v0.1.0.

.PARAMETER Repo
  owner/name of the GitHub repository.

.PARAMETER InstallScoop
  Install Scoop first if it is missing (runs the official get.scoop.sh installer).

.PARAMETER Keep
  Leave aircurtain installed afterwards (default: uninstall what this script installed).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Tag,
    [string]$Repo = 'igal-abachi-dev/aircurtain',
    [switch]$InstallScoop,
    [switch]$Keep
)

$ErrorActionPreference = 'Continue'
Set-StrictMode -Version Latest
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$version = $Tag.TrimStart('v')
$preview = $Tag -match '-preview\.'
$base = "https://github.com/$Repo/releases/download/$Tag"
$work = Join-Path $env:TEMP "aircurtain-release-check-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
New-Item -ItemType Directory -Force $work | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$report = Join-Path ([Environment]::GetFolderPath('Desktop')) "aircurtain-release-check-$Tag-$stamp.txt"
$results = New-Object System.Collections.Generic.List[object]
$clock = [Diagnostics.Stopwatch]::StartNew()

function Log([string]$Text) {
    Write-Host $Text
    Add-Content -Path $report -Value $Text -Encoding UTF8
}

function Step([string]$Name, [scriptblock]$Body) {
    Log ''
    Log "== $Name"
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $ok = $false
    $detail = ''
    try {
        $out = & $Body
        $ok = $true
        if ($null -ne $out) { $detail = ($out | Out-String).Trim() }
    } catch {
        $detail = $_.Exception.Message
    }
    $seconds = [math]::Round($watch.Elapsed.TotalSeconds, 1)
    if ($detail) { Log $detail }
    if ($ok) {
        Log "   PASS ($seconds s)"
    } else {
        Log "   FAIL ($seconds s)"
    }
    $results.Add([pscustomobject]@{ Step = $Name; Ok = $ok; Seconds = $seconds })
}

function Fetch([string]$Url, [string]$Path) {
    Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $Path
    "downloaded $Url ($((Get-Item $Path).Length) bytes)"
}

function Expect-Hash([string]$File, [string]$ShaFile) {
    $expected = ((Get-Content -Raw $ShaFile).Trim() -split '\s+')[0].ToLower()
    $actual = (Get-FileHash -Algorithm SHA256 $File).Hash.ToLower()
    if ($expected -ne $actual) { throw "SHA-256 mismatch: expected $expected, got $actual" }
    "SHA-256 $actual matches"
}

function Run-Exe([string]$Exe, [string[]]$Arguments, [switch]$AllowFailure) {
    $output = & $Exe @Arguments 2>&1 | Out-String
    $code = $LASTEXITCODE
    if (-not $AllowFailure -and $code -ne 0) { throw "$Exe $($Arguments -join ' ') exited $code`n$output" }
    "$(Split-Path -Leaf $Exe) $($Arguments -join ' ') -> exit $code`n$($output.Trim())"
}

function Refresh-Path {
    $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::GetEnvironmentVariable('Path', 'User')
}

$os = Get-CimInstance Win32_OperatingSystem
Log "aircurtain release check: $Tag from $Repo"
Log "machine: $($os.Caption) $($os.Version) build $($os.BuildNumber), $env:PROCESSOR_ARCHITECTURE, PowerShell $($PSVersionTable.PSVersion)"
Log "started: $(Get-Date -Format o)"

if ($preview) {
    $zipName = "aircurtain-$version-x86_64-pc-windows-msvc.zip"
    $zip = Join-Path $work $zipName
    $sha = "$zip.sha256"
    $unpacked = Join-Path $work 'zip'

    Step 'Download the preview zip and checksum' {
        Fetch "$base/$zipName" $zip
        Fetch "$base/$zipName.sha256" $sha
        Fetch "$base/SHA256SUMS" (Join-Path $work 'SHA256SUMS')
    }
    Step 'Checksum matches' { Expect-Hash $zip $sha }
    Step 'Zip contents' {
        Expand-Archive -Force $zip $unpacked
        foreach ($f in 'aircurtain.exe', 'ac.exe', 'LICENSE', 'THIRD-PARTY-NOTICES.txt') {
            if (-not (Test-Path (Join-Path $unpacked $f))) { throw "missing $f" }
        }
        (Get-ChildItem $unpacked | ForEach-Object { "$($_.Name) $($_.Length)" }) -join "`n"
    }
    Step 'aircurtain.exe --version' { Run-Exe (Join-Path $unpacked 'aircurtain.exe') @('--version') }
    Step 'ac.exe --version' { Run-Exe (Join-Path $unpacked 'ac.exe') @('--version') }
    Step 'aircurtain licenses' {
        $text = & (Join-Path $unpacked 'aircurtain.exe') licenses 2>&1 | Out-String
        if ($text -notmatch 'BSD') { throw 'licenses output has no BSD license text' }
        "licenses: $($text.Length) characters"
    }
    Step 'aircurtain doctor (informational)' { Run-Exe (Join-Path $unpacked 'aircurtain.exe') @('doctor') -AllowFailure }

    if (-not (Get-Command scoop -ErrorAction SilentlyContinue) -and $InstallScoop) {
        Step 'Install Scoop (get.scoop.sh)' {
            Invoke-RestMethod -UseBasicParsing get.scoop.sh | Invoke-Expression
            Refresh-Path
            $env:Path = "$env:USERPROFILE\scoop\shims;$env:Path"
            (Get-Command scoop).Source
        }
    }
    if (Get-Command scoop -ErrorAction SilentlyContinue) {
        $manifest = Join-Path $work 'aircurtain.json'
        $scoopRoot = if ($env:SCOOP) { $env:SCOOP } else { Join-Path $env:USERPROFILE 'scoop' }
        $hadScoopInstall = Test-Path (Join-Path $scoopRoot 'appsircurtain')
        if ($hadScoopInstall) {
            Log ''
            Log '== Scoop already has aircurtain installed: it will be updated in place and left installed.'
        }
        Step 'Scoop manifest for this release' {
            Fetch "https://raw.githubusercontent.com/$Repo/$Tag/packaging/scoop/aircurtain.json" $manifest
            $m = Get-Content -Raw $manifest | ConvertFrom-Json
            $m.version = $version
            $m.architecture.'64bit'.url = "$base/$zipName"
            $m.architecture.'64bit'.hash = ((Get-Content -Raw $sha).Trim() -split '\s+')[0].ToLower()
            $m | ConvertTo-Json -Depth 10 | Set-Content -Encoding UTF8 $manifest
            "manifest $manifest points at $base/$zipName"
        }
        Step 'scoop install' {
            $out = & scoop install $manifest 2>&1 | Out-String
            if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) {
                $env:Path = "$env:USERPROFILE\scoop\shims;$env:Path"
            }
            if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) { throw "no aircurtain shim after scoop install`n$out" }
            $out.Trim()
        }
        Step 'Scoop shims: aircurtain --version and ac --version' {
            $a = Run-Exe (Get-Command aircurtain).Source @('--version')
            $b = Run-Exe (Get-Command ac.exe -CommandType Application).Source @('--version')
            "$a`n$b"
        }
        if (-not $Keep -and -not $hadScoopInstall) {
            Step 'scoop uninstall (cleanup)' { & scoop uninstall aircurtain 2>&1 | Out-String }
        }
    } else {
        Log ''
        Log '== Scoop: not installed, so the scoop install check was skipped.'
        Log '   Re-run with -InstallScoop, or install Scoop (https://scoop.sh) first.'
        $results.Add([pscustomobject]@{ Step = 'scoop install (skipped: no Scoop)'; Ok = $false; Seconds = 0 })
    }
} else {
    $zipName = 'aircurtain-x86_64-pc-windows-msvc.zip'
    $zip = Join-Path $work $zipName
    $sha = "$zip.sha256"

    Step 'Download the x64 zip and checksums' {
        Fetch "$base/$zipName" $zip
        Fetch "$base/$zipName.sha256" $sha
        Fetch "$base/sha256.sum" (Join-Path $work 'sha256.sum')
        Fetch "$base/aircurtain.cdx.xml" (Join-Path $work 'aircurtain.cdx.xml')
    }
    Step 'Checksum matches' { Expect-Hash $zip $sha }
    Step 'SBOM present' {
        $xml = [xml](Get-Content -Raw (Join-Path $work 'aircurtain.cdx.xml'))
        "CycloneDX SBOM with $(@($xml.bom.components.component).Count) components"
    }
    # Back up an existing aircurtain.exe / ac.exe in the installer's folder (e.g. from
    # cargo install), so cleanup restores it instead of deleting it.
    $cargoBin = Join-Path $(if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }) 'bin'
    $backup = Join-Path $work 'existing-bin'
    $backedUp = @()
    foreach ($f in 'aircurtain.exe', 'ac.exe') {
        $existing = Join-Path $cargoBin $f
        if (Test-Path $existing) {
            New-Item -ItemType Directory -Force $backup | Out-Null
            Copy-Item $existing (Join-Path $backup $f)
            $backedUp += $f
        }
    }
    if ($backedUp.Count -gt 0) {
        Log ''
        Log "== Backed up the existing $($backedUp -join ', ') from $cargoBin (restored at the end)"
    }
    Step 'Install: irm aircurtain-installer.ps1 | iex' {
        $out = Invoke-RestMethod -UseBasicParsing "$base/aircurtain-installer.ps1" | Invoke-Expression 2>&1 | Out-String
        Refresh-Path
        if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) { $env:Path = "$cargoBin;$env:Path" }
        if (-not (Get-Command aircurtain -ErrorAction SilentlyContinue)) { throw "aircurtain not found after the installer`n$out" }
        "$($out.Trim())`ninstalled: $((Get-Command aircurtain).Source)"
    }
    Step 'Installed: aircurtain --version and ac --version' {
        $a = Run-Exe (Get-Command aircurtain).Source @('--version')
        $b = Run-Exe (Get-Command ac.exe -CommandType Application).Source @('--version')
        if ($a -notmatch [regex]::Escape($version)) { throw "expected version $version`n$a" }
        "$a`n$b"
    }
    Step 'aircurtain doctor (informational)' { Run-Exe (Get-Command aircurtain).Source @('doctor') -AllowFailure }
    if (Get-Command gh -ErrorAction SilentlyContinue) {
        Step 'gh attestation verify' { Run-Exe (Get-Command gh).Source @('attestation', 'verify', $zip, '--repo', $Repo) }
    } else {
        Log ''
        Log '== gh attestation verify: skipped (install the GitHub CLI and run gh auth login to check it)'
    }
    if (-not $Keep) {
        Step 'Cleanup: remove the installed binaries, restore any backed-up ones' {
            $dir = Split-Path (Get-Command aircurtain).Source
            Remove-Item -Force (Join-Path $dir 'aircurtain.exe'), (Join-Path $dir 'ac.exe') -ErrorAction SilentlyContinue
            foreach ($f in $backedUp) { Copy-Item (Join-Path $backup $f) (Join-Path $cargoBin $f) -Force }
            if ($backedUp.Count -gt 0) {
                "removed the release binaries from $dir; restored $($backedUp -join ', ')"
            } else {
                "removed aircurtain.exe and ac.exe from $dir"
            }
        }
    }
}

Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
$failed = @($results | Where-Object { -not $_.Ok })
Log ''
Log '== Summary'
foreach ($r in $results) {
    $mark = if ($r.Ok) { 'PASS' } else { 'FAIL' }
    Log ("   {0}  {1} ({2} s)" -f $mark, $r.Step, $r.Seconds)
}
Log ("{0}: {1} of {2} steps passed in {3} s on {4} build {5}" -f $Tag, ($results.Count - $failed.Count), $results.Count, [math]::Round($clock.Elapsed.TotalSeconds), $os.Caption, $os.BuildNumber)
Log "report: $report"
if ($failed.Count -gt 0) { exit 1 }
exit 0
