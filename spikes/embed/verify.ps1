$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath "$PSScriptRoot/../..").Path
$experiment = Join-Path $repo ".cache/embed-verification-$PID"
New-Item -ItemType Directory -Path $experiment -Force | Out-Null
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$debug = Join-Path $PSScriptRoot 'target/debug/embed-spike.exe'
$release = Join-Path $PSScriptRoot 'target/release/embed-spike.exe'
$dist = Join-Path $PSScriptRoot 'ui/dist'
$offlineDist = Join-Path $experiment 'dist'
$env:AC_EMBED_PORT = '0'

function Build-Embed([switch]$ReleaseBuild) {
    $cargoArgs = @('build', '--manifest-path', $manifest)
    if ($ReleaseBuild) { $cargoArgs += '--release' }
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed ($LASTEXITCODE)" }
}

function Test-Embed([string]$Mode, [string]$Executable) {
    $stderr = Join-Path $experiment "$Mode.stderr"
    $parameters = @{
        FilePath = $Executable
        WindowStyle = 'Hidden'
        PassThru = $true
        RedirectStandardError = $stderr
    }
    if ($Mode -eq 'dev') { $parameters.ArgumentList = '--dev' }
    $server = Start-Process @parameters
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(10)
        do {
            if ($server.HasExited) { throw "$Mode server exited: $(Get-Content $stderr -Raw)" }
            $message = [string](Get-Content -LiteralPath $stderr -Raw)
            $address = [regex]::Match($message, 'Listening on (127\.0\.0\.1:\d+)')
            if ($address.Success) { break }
            Start-Sleep -Milliseconds 50
        } while ([DateTime]::UtcNow -lt $deadline)
        if (-not $address.Success) { throw "$Mode server startup timed out" }
        $base = "http://$($address.Groups[1].Value)"
        $index = Invoke-WebRequest -UseBasicParsing "$base/deep/session"
        if ($index.StatusCode -ne 200 -or $index.Headers['Content-Type'] -notmatch 'text/html') {
            throw "$Mode SPA fallback failed"
        }
        $assetPath = if ($Mode -eq 'dev') {
            '/src/main.js'
        } else {
            [regex]::Match($index.Content, 'src="(/assets/[^"]+)"').Groups[1].Value
        }
        if (-not $assetPath) { throw "$Mode index did not reference the compiled asset" }
        $asset = Invoke-WebRequest -UseBasicParsing "$base$assetPath"
        if ($asset.StatusCode -ne 200 -or $asset.Headers['Content-Type'] -notmatch 'javascript') {
            throw "$Mode JavaScript response failed"
        }
        $apiStatus = try {
            (Invoke-WebRequest -UseBasicParsing "$base/api/missing").StatusCode
        } catch {
            [int]$_.Exception.Response.StatusCode
        }
        if ($apiStatus -ne 404) { throw "$Mode API fallback returned $apiStatus" }
        Write-Output "$Mode SPA=$($index.StatusCode) $($index.Headers['Content-Type']); JS=$($asset.StatusCode) $($asset.Headers['Content-Type']); API=$apiStatus"
    } finally {
        if (-not $server.HasExited) { $server.Kill() }
        $server.Dispose()
    }
}

Build-Embed
Test-Embed 'debug' $debug

Build-Embed -ReleaseBuild
Write-Output "embedded bytes=$((Get-Item -LiteralPath $release).Length)"
$source = (Resolve-Path -LiteralPath $dist).Path
foreach ($path in @($source, [IO.Path]::GetFullPath($offlineDist))) {
    if (-not $path.StartsWith($repo + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Path leaves the repository: $path"
    }
}
Move-Item -LiteralPath $source -Destination $offlineDist
try {
    Test-Embed 'release' $release
    Build-Embed -ReleaseBuild
    Write-Output "placeholder bytes=$((Get-Item -LiteralPath $release).Length)"
} finally {
    Move-Item -LiteralPath $offlineDist -Destination $source
}
Build-Embed -ReleaseBuild

$viteArgs = @{
    FilePath = 'node.exe'
    ArgumentList = 'node_modules/vite/bin/vite.js'
    WorkingDirectory = Join-Path $PSScriptRoot 'ui'
    WindowStyle = 'Hidden'
    PassThru = $true
}
$vite = Start-Process @viteArgs
try {
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    do {
        if ($vite.HasExited) { throw 'Vite terminated before becoming ready' }
        $started = try { (Invoke-WebRequest -UseBasicParsing 'http://127.0.0.1:5173/').StatusCode -eq 200 } catch { $false }
        if ($started) { break }
        Start-Sleep -Milliseconds 50
    } while ([DateTime]::UtcNow -lt $deadline)
    if (-not $started) { throw 'Vite startup timed out' }
    Test-Embed 'dev' $debug
} finally {
    if (-not $vite.HasExited) { $vite.Kill() }
    $vite.Dispose()
}
