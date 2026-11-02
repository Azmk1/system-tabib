param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [int]$Cycles = 10,
    [int]$Port = 9223,
    [string]$Out = 'artifacts/spike-lifecycle.json'
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

. (Join-Path $PSScriptRoot 'acceptance-lib.ps1')

$run = New-AcceptanceRun -Name 'lifecycle'

$exePath = (Resolve-Path -LiteralPath $Exe).Path
$outPath = Join-Path $run.Artifacts (Split-Path -Leaf $Out)

$statusPath = Join-Path $run.Path 'spike-status.json'

$existing = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue
if ($existing) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it before running the spike"
}

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$previousStatus = $env:SYSTEM_DOCTOR_SPIKE_STATUS
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$env:SYSTEM_DOCTOR_SPIKE_STATUS = $statusPath

$failures = New-Object System.Collections.Generic.List[string]
$cyclesResult = New-Object System.Collections.Generic.List[object]
$app = $null
$second = $null
$startedAt = (Get-Date).ToString('o')
$stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
$firstCloseMs = $null

try {
    $app = Start-OwnedApp -Exe $exePath -DataDir $run.Data -WebViewDir $run.WebView
    $windowUp = Wait-Condition 40 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        Test-DashboardWindow -ProcessId $app.Id
    }
    $startupMs = $stopwatch.ElapsedMilliseconds
    if (-not $windowUp) { $failures.Add('window did not appear within 40s') }

    $statusReady = Wait-Condition 20 {
        $status = Read-SpikeStatus $statusPath
        $null -ne $status -and $status.samples -ge 2
    }
    if (-not $statusReady) { $failures.Add('status file did not report samples') }

    $webviews = @(Get-AppWebViewProcessIds)
    if ($webviews.Count -eq 0) { $failures.Add('no WebView2 process found while the dashboard was open') }

    $trayPresent = Test-TrayWindow -ProcessId $app.Id
    if (-not $trayPresent) { $failures.Add('tray host window not found') }

    $processReady = Wait-Condition 15 {
        $status = Read-SpikeStatus $statusPath
        $null -ne $status -and $null -ne $status.processes -and [int]$status.processes.collections -ge 1
    }
    if (-not $processReady) { $failures.Add('process sampler did not publish a first collection') }
    $processUi = $null
    if ($processReady) {
        $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action openProcess 2>$null
        Start-Sleep -Seconds 1
        try {
            $processUi = (& node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action status 2>&1) | ConvertFrom-Json
        } catch {
            $processUi = $null
        }
        if ($null -eq $processUi -or $null -eq $processUi.processRows -or @($processUi.processRows).Count -eq 0) {
            $failures.Add('Memory Investigator rendered no process rows')
        }
        if ($null -eq $processUi -or ([string]$processUi.processPanel) -notmatch 'Memory Investigator') {
            $failures.Add('Memory Investigator panel was not found in the dashboard')
        }
    }

    $samplesBeforeClose = if ($statusReady) { [int](Read-SpikeStatus $statusPath).samples } else { -1 }
    $processCollectionsBeforeClose = if ($processReady -and $null -ne (Read-SpikeStatus $statusPath).processes) {
        [int](Read-SpikeStatus $statusPath).processes.collections
    } else { -1 }

    $closeWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $null = Send-CloseToDashboard -ProcessId $app.Id
    $closed = Wait-Condition 20 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        (-not (Test-DashboardWindow -ProcessId $app.Id)) -and (@(Get-AppWebViewProcessIds).Count -eq 0)
    }
    $firstCloseMs = $closeWatch.ElapsedMilliseconds
    if (-not $closed) { $failures.Add('close did not destroy the window and WebView2 processes within 20s') }
    if ($app.HasExited) { $failures.Add('host process exited when the dashboard was closed') }
    $trayAfterClose = if ($app.HasExited) { $false } else { Test-TrayWindow -ProcessId $app.Id }
    if (-not $trayAfterClose) { $failures.Add('tray disappeared when the dashboard closed') }

    # The status writer runs every 5 s; wait for a post-close write instead of
    # judging the last pre-close snapshot.
    $statusClosed = Wait-Condition 12 {
        $status = Read-SpikeStatus $statusPath
        $null -ne $status -and $status.windowOpen -eq $false
    }
    if (-not $statusClosed) { $failures.Add('status never reported the window closed') }

    Start-Sleep -Seconds 11
    $statusLater = Read-SpikeStatus $statusPath
    $samplesAfterClose = if ($statusLater) { [int]$statusLater.samples } else { -1 }
    $samplingContinued = $samplesAfterClose -gt $samplesBeforeClose
    if (-not $samplingContinued) {
        $failures.Add("sample counter did not advance with the window closed ($samplesBeforeClose -> $samplesAfterClose)")
    }
    $processCollectionsAfterClose = if ($statusLater -and $null -ne $statusLater.processes) {
        [int]$statusLater.processes.collections
    } else { -1 }
    $processSamplingContinued = $processCollectionsAfterClose -gt $processCollectionsBeforeClose
    if (-not $processSamplingContinued) {
        $failures.Add("process sampler did not advance with the window closed ($processCollectionsBeforeClose -> $processCollectionsAfterClose)")
    }
    if ($null -eq $statusLater -or $null -eq $statusLater.processes -or [int]$statusLater.processes.tracked -le 0) {
        $failures.Add('process sampler reported no tracked rows while the window was closed')
    }

    for ($i = 1; $i -le $Cycles; $i++) {
        $openWatch = [System.Diagnostics.Stopwatch]::StartNew()
        $second = Start-OwnedApp -Exe $exePath -DataDir $run.Data -WebViewDir $run.WebView
        $secondExited = Wait-Condition 15 { $second.HasExited }
        $reopened = Wait-Condition 25 {
            $app.Refresh()
            if ($app.HasExited) { return $false }
            Test-DashboardWindow -ProcessId $app.Id
        }
        $openMs = $openWatch.ElapsedMilliseconds
        $newWebviews = @(Get-AppWebViewProcessIds).Count
        if ($i -eq 1) {
            $pageTargets = 0
            for ($attempt = 0; $attempt -lt 20; $attempt++) {
                try {
                    $pageTargets = @(Invoke-RestMethod "http://127.0.0.1:$Port/json/list" | Where-Object { $_.type -eq 'page' }).Count
                } catch {
                    $pageTargets = 0
                }
                if ($pageTargets -ge 1) { break }
                Start-Sleep -Milliseconds 500
            }
            if ($pageTargets -ne 1) { $failures.Add("cycle 1: $pageTargets page targets after reopen (duplicate window?)") }
        }

        if (-not $secondExited) { $failures.Add("cycle ${i}: second launch did not exit (single instance failed)") }
        if (-not $reopened) { $failures.Add("cycle ${i}: dashboard did not reopen") }
        if ($newWebviews -eq 0) { $failures.Add("cycle ${i}: no WebView2 process after reopen") }
        if ($app.HasExited) { $failures.Add("cycle ${i}: host process exited") }

        $cyclesResult.Add([ordered]@{
            cycle = $i
            reopenMs = $openMs
            webviews = $newWebviews
            secondExited = $secondExited
        })

        if ($i -lt $Cycles) {
            $closeWatch = [System.Diagnostics.Stopwatch]::StartNew()
            $null = Send-CloseToDashboard -ProcessId $app.Id
            $closed = Wait-Condition 20 {
                $app.Refresh()
                if ($app.HasExited) { return $false }
                (-not (Test-DashboardWindow -ProcessId $app.Id)) -and (@(Get-AppWebViewProcessIds).Count -eq 0)
            }
            $cyclesResult[$cyclesResult.Count - 1]['closeMs'] = $closeWatch.ElapsedMilliseconds
            if (-not $closed) { $failures.Add("cycle ${i}: close failed") }
            if ($app.HasExited) { $failures.Add("cycle ${i}: host exited on close") }
        }
    }

    $quitWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $quitReply = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action quit 2>&1
    if ($LASTEXITCODE -ne 0) { $failures.Add("quit command failed: $quitReply") }

    $quitOk = Wait-Condition 15 { $app.HasExited }
    $quitMs = $quitWatch.ElapsedMilliseconds
    if (-not $quitOk) { $failures.Add('explicit Quit did not exit the process within 15s') }
    # WebView2 teardown can trail host exit by a few hundred ms. The contract is
    # "no survivor after 10 s", not "no survivor in the first sample".
    $webviewsGone = Wait-Condition 10 { @(Get-AppWebViewProcessIds).Count -eq 0 }
    $webviewsAfterQuit = @(Get-AppWebViewProcessIds).Count
    if (-not $webviewsGone -or $webviewsAfterQuit -ne 0) {
        $failures.Add("$webviewsAfterQuit WebView2 process(es) survived quit after 10s")
    }
    if ($quitOk -and $app.ExitCode -ne 0) {
        $failures.Add("quit exit code was $($app.ExitCode), expected 0")
    }

    $result = [ordered]@{
        mode = 'lifecycle'
        startedAt = $startedAt
        exe = $exePath
        cyclesRequested = $Cycles
        startupMs = $startupMs
        firstCloseMs = $firstCloseMs
        trayWindowPresent = $trayPresent
        trayWindowAfterClose = $trayAfterClose
        samplesBeforeClose = $samplesBeforeClose
        samplesAfterClose = $samplesAfterClose
        samplingContinued = $samplingContinued
        processCollectionsBeforeClose = $processCollectionsBeforeClose
        processCollectionsAfterClose = $processCollectionsAfterClose
        processSamplingContinued = $processSamplingContinued
        processTrackedRows = if ($statusLater -and $null -ne $statusLater.processes) { [int]$statusLater.processes.tracked } else { 0 }
        processUiRows = if ($null -ne $processUi -and $null -ne $processUi.processRows) { @($processUi.processRows).Count } else { 0 }
        processPanelPresent = ($null -ne $processUi -and ([string]$processUi.processPanel) -match 'Memory Investigator')
        quitExitCode = if ($quitOk) { $app.ExitCode } else { $null }
        quitMs = $quitMs
        webviewsAfterQuit = $webviewsAfterQuit
        cycleResults = $cyclesResult
        failures = $failures
        passed = ($failures.Count -eq 0)
    }
    $result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $outPath -Encoding UTF8
    $result | ConvertTo-Json -Depth 6
}
finally {
    $null = Stop-OwnedProcess $second
    $null = Stop-OwnedProcess $app
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
    if ($null -eq $previousStatus) {
        Remove-Item Env:SYSTEM_DOCTOR_SPIKE_STATUS -ErrorAction SilentlyContinue
    } else {
        $env:SYSTEM_DOCTOR_SPIKE_STATUS = $previousStatus
    }
}
