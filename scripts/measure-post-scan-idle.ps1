# Closed-dashboard idle cost after a storage scan. Not shipped.
#
# Starts the release binary, runs a bounded scan through the dashboard, closes
# the dashboard, waits for its WebView2 processes to exit, then samples the host
# process only. This is the check that a completed scan leaves no worker or
# WebView2 behind.

param(
    [string]$Root = '.',
    [string]$Exe = 'target/release/system-doctor.exe',
    [string]$Out = 'artifacts/p2b-post-scan-idle.json',
    [int]$Port = 9237,
    [int]$Seconds = 60,
    [int]$Warmup = 5
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

$exePath = (Resolve-Path -LiteralPath $Exe).Path
$rootPath = (Resolve-Path -LiteralPath $Root).Path
$outPath = [System.IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
New-Item -ItemType Directory -Force -Path (Split-Path $outPath) | Out-Null

$existing = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue
if ($existing) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it before measuring"
}

function Invoke-Cdp {
    param([string]$Action, [string[]]$Extra = @())
    $arguments = @('scripts/spike-cdp.mjs', '--port', "$Port", '--action', $Action) + $Extra
    $raw = & node @arguments 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $raw) { return $null }
    $text = ($raw | Out-String).Trim()
    try { return ($text | ConvertFrom-Json) } catch { return $text }
}

function Get-HostCpuSeconds {
    param([int]$ProcessId)
    $process = Get-CimInstance Win32_Process -Filter "ProcessId=$ProcessId" -ErrorAction SilentlyContinue
    if (-not $process) { return $null }
    return ([double]$process.UserModeTime + [double]$process.KernelModeTime) / 10000000.0
}

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$app = $null

try {
    $app = Start-Process -FilePath $exePath -PassThru
    if (-not (Wait-Condition 40 { $app.Refresh(); if ($app.HasExited) { return $false }; Test-DashboardWindow -ProcessId $app.Id })) {
        throw 'dashboard window did not appear'
    }
    Start-Sleep -Seconds 3

    $null = Invoke-Cdp -Action openStorage
    Start-Sleep -Milliseconds 500
    $launch = Invoke-Cdp -Action startStorage -Extra @('--root', $rootPath)
    if ($launch -ne 'started') { throw "could not start the scan: $launch" }

    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    $raw = $null
    while ($watch.Elapsed.TotalSeconds -lt 120) {
        $raw = Invoke-Cdp -Action storageRaw
        if ($null -ne $raw -and $raw.progress.state -ne 'running') { break }
        Start-Sleep -Milliseconds 500
    }
    if ($null -eq $raw -or $raw.progress.state -eq 'running') { throw 'scan did not finish' }
    if ($raw.progress.state -ne 'complete') { throw "expected complete, got $($raw.progress.state)" }

    $null = Invoke-Cdp -Action closeStorage
    $closed = Send-CloseToDashboard -ProcessId $app.Id
    if (-not $closed) { throw 'could not send the close request' }
    $gone = Wait-Condition 20 { @(Get-AppWebViewProcessIds).Count -eq 0 }
    if (-not $gone) { throw 'WebView2 processes survived the close' }

    Start-Sleep -Seconds $Warmup
    $private = New-Object System.Collections.Generic.List[double]
    $working = New-Object System.Collections.Generic.List[double]
    $cpuStart = Get-HostCpuSeconds -ProcessId $app.Id
    $measure = [System.Diagnostics.Stopwatch]::StartNew()
    while ($measure.Elapsed.TotalSeconds -lt $Seconds) {
        $process = Get-Process -Id $app.Id -ErrorAction SilentlyContinue
        if (-not $process) { throw 'host exited during measurement' }
        $private.Add([double]$process.PrivateMemorySize64 / 1MB)
        $working.Add([double]$process.WorkingSet64 / 1MB)
        Start-Sleep -Seconds 1
    }
    $cpuEnd = Get-HostCpuSeconds -ProcessId $app.Id
    $elapsed = $measure.Elapsed.TotalSeconds
    $cpuSeconds = [Math]::Max([double]0, ([double]$cpuEnd - [double]$cpuStart))

    $report = [ordered]@{
        startedAt = (Get-Date).ToString('o')
        root = $rootPath
        binary = [ordered]@{
            path = $exePath
            bytes = [uint64](Get-Item -LiteralPath $exePath).Length
            sha256 = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
        }
        scan = [ordered]@{
            state = $raw.progress.state
            durationMs = $raw.result.durationMs
            files = $raw.result.filesExamined
            directories = $raw.result.directoriesExamined
            complete = $raw.result.complete
            termination = $raw.result.termination
        }
        close = [ordered]@{
            webviewsGone = $gone
            measuredAt = (Get-Date).ToString('o')
        }
        idle = [ordered]@{
            seconds = [Math]::Round($elapsed, 1)
            samples = $private.Count
            cpuSeconds = [Math]::Round($cpuSeconds, 3)
            cpuOneCorePct = [Math]::Round(($cpuSeconds / $elapsed) * 100, 3)
            privateMbP95 = [Math]::Round((Get-Percentile -Values $private.ToArray() -Percent 95), 2)
            privateMbMax = [Math]::Round(($private | Measure-Object -Maximum).Maximum, 2)
            workingSetMbMax = [Math]::Round(($working | Measure-Object -Maximum).Maximum, 2)
            webviews = @(Get-AppWebViewProcessIds).Count
        }
    }
    $report | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $outPath -Encoding UTF8
    $report | ConvertTo-Json -Depth 6
}
finally {
    if ($null -ne $app) {
        $app.Refresh()
        if (-not $app.HasExited) {
            try {
                $null = Invoke-Cdp -Action quit
                $null = Wait-Condition 10 { $app.HasExited }
            } catch { }
        }
    }
    $null = Stop-OwnedProcess $app
    Start-Sleep -Seconds 2
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
}
