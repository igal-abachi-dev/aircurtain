param(
    [string]$NpmProject = '.cache/process-npm'
)
$ErrorActionPreference = 'Stop'
$executable = (Resolve-Path -LiteralPath "$PSScriptRoot/target/debug/process-spike.exe").Path
$project = (Resolve-Path -LiteralPath $NpmProject).Path
$start = New-Object System.Diagnostics.ProcessStartInfo
$start.FileName = $executable
$start.Arguments = 'parent "' + $project + '"'
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardOutput = $true
$parent = [Diagnostics.Process]::Start($start)

function Get-Descendants([uint32]$ProcessId) {
    foreach ($child in Get-CimInstance Win32_Process -Filter "ParentProcessId=$ProcessId") {
        $child
        Get-Descendants $child.ProcessId
    }
}

try {
    $read = $parent.StandardOutput.ReadLineAsync()
    if (-not $read.Wait(20000) -or -not $read.Result) {
        throw 'Parent did not report a successful initialize'
    }
    Write-Output $read.Result
    $descendants = @(Get-Descendants $parent.Id)
    if ($descendants.Count -lt 2) {
        throw 'Expected npm and at least one descendant after the handshake'
    }
    $descendants | ForEach-Object {
        $process = Get-Process -Id $_.ProcessId
        Write-Output "Before: $($_.Name) pid=$($_.ProcessId) mainWindow=$($process.MainWindowHandle)"
    }
    taskkill.exe /F /PID $parent.Id
    if ($LASTEXITCODE -ne 0 -or -not $parent.WaitForExit(5000)) {
        throw 'Could not terminate the spike parent'
    }
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    do {
        $alive = @($descendants | Where-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue })
        if ($alive.Count -eq 0) {
            Write-Output 'After: all recorded descendants exited'
            break
        }
        Start-Sleep -Milliseconds 50
    } while ([DateTime]::UtcNow -lt $deadline)
    if ($alive.Count -gt 0) { throw "Descendants survived: $($alive.ProcessId -join ', ')" }
} finally {
    if (-not $parent.HasExited) { $parent.Kill() }
    $parent.Dispose()
}
