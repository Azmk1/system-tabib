# Phase 2D foreground memory and cleanup-cycle profiling. Not shipped.
#
# Requires the test-hook build so the cleanup journal can be isolated:
#
#   npx tauri build --no-bundle --features "custom-protocol,cleanup-faults"
#   powershell -ExecutionPolicy Bypass -File scripts/measure-foreground-memory.ps1
#
# Each run creates a disposable quarantine data directory. Measurements are
# deliberately staged: cold launch, dashboard idle, Storage tab open, after a
# scan, after cleanup preview, after quarantine, after restore, and after the
# dashboard is destroyed. The host Rust process and each WebView2 child are
# reported separately. Closing the dashboard is followed by a fresh launch, so
# this is a release check for WebView2 release, not a claim that the same
# process was reopened (the native-tray script covers that path).

param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [string]$Out = 'artifacts/p2d-foreground-memory.json',
    [int]$Port = 9248,
    [int]$RunCount = 3,
    [int]$IdleSeconds = 10,
    [int]$CleanupCycles = 2
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

$exePath = (Resolve-Path -LiteralPath $Exe).Path
$outPath = [System.IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
New-Item -ItemType Directory -Force -Path (Split-Path $outPath) | Out-Null
$existing = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue
if ($existing) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it before measuring"
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$base = "C:\temp\system-doctor-p2d-memory-$stamp"
$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$previousData = $env:SYSTEM_DOCTOR_CLEANUP_DATA_DIR
$previousFault = $env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
Remove-Item Env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR -ErrorAction SilentlyContinue
$app = $null
$runResults = @()

function Invoke-Cdp {
    param([string]$Action, [string[]]$Extra = @())
    $arguments = @('scripts/spike-cdp.mjs', '--port', "$Port", '--action', $Action) + $Extra
    $raw = & node @arguments 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $raw) { return $null }
    $text = ($raw | Out-String).Trim()
    try { return ($text | ConvertFrom-Json) } catch { return $text }
}

function Get-WebViewScopes {
    $values = @()
    foreach ($id in @(Get-AppWebViewProcessIds)) {
        $process = Get-Process -Id $id -ErrorAction SilentlyContinue
        if (-not $process) { continue }
        $cim = Get-CimInstance Win32_Process -Filter "ProcessId=$id" -ErrorAction SilentlyContinue
        $type = 'browser'
        if ($cim -and $cim.CommandLine -and $cim.CommandLine -match '--type=([a-z-]+)') {
            $type = $matches[1]
        }
        $values += [ordered]@{
            pid = $id
            type = $type
            privateMb = [Math]::Round([double]$process.PrivateMemorySize64 / 1MB, 2)
            workingSetMb = [Math]::Round([double]$process.WorkingSet64 / 1MB, 2)
            cpuSeconds = try { [Math]::Round([double]$process.TotalProcessorTime.TotalSeconds, 3) } catch { 0 }
        }
    }
    return $values
}

function Get-Snapshot {
    param([string]$Name)
    $hostProcess = Get-Process -Id $app.Id -ErrorAction SilentlyContinue
    $webviews = @(Get-WebViewScopes)
    $hostPrivate = if ($hostProcess) { [Math]::Round([double]$hostProcess.PrivateMemorySize64 / 1MB, 2) } else { 0 }
    $hostWorking = if ($hostProcess) { [Math]::Round([double]$hostProcess.WorkingSet64 / 1MB, 2) } else { 0 }
    $hostCpu = if ($hostProcess) { [Math]::Round([double]$hostProcess.TotalProcessorTime.TotalSeconds, 3) } else { 0 }
    $webviewPrivate = 0.0
    $webviewWorking = 0.0
    $webviewCpu = 0.0
    foreach ($view in $webviews) {
        $webviewPrivate += [double]$view.privateMb
        $webviewWorking += [double]$view.workingSetMb
        $webviewCpu += [double]$view.cpuSeconds
    }
    $memory = $null
    if ($Name -ne 'dashboard-closed') {
        $memory = Invoke-Cdp -Action memory
    }
    return [ordered]@{
        name = $Name
        sampledAt = (Get-Date).ToString('o')
        host = [ordered]@{
            privateMb = $hostPrivate
            workingSetMb = $hostWorking
            cpuSeconds = $hostCpu
        }
        webviews = $webviews
        tree = [ordered]@{
            privateMb = [Math]::Round($hostPrivate + $webviewPrivate, 2)
            workingSetMb = [Math]::Round($hostWorking + $webviewWorking, 2)
            cpuSeconds = [Math]::Round($hostCpu + $webviewCpu, 3)
            processCount = 1 + $webviews.Count
            webviewCount = $webviews.Count
            webviewPrivateMb = [Math]::Round($webviewPrivate, 2)
        }
        js = if ($memory) {
            [ordered]@{
                usedMb = [Math]::Round([double]$memory.heap.used / 1MB, 2)
                totalMb = [Math]::Round([double]$memory.heap.total / 1MB, 2)
                limitMb = [Math]::Round([double]$memory.heap.limit / 1MB, 2)
                nodes = $memory.nodes
                panels = $memory.panels
            }
        } else { $null }
    }
}

function Add-Stage {
    param([System.Collections.Generic.List[object]]$Stages, [string]$Name)
    Start-Sleep -Milliseconds 500
    $Stages.Add((Get-Snapshot -Name $Name))
}

function New-Fixtures {
    param([string]$Root)
    $payload = New-Object byte[] 8192
    foreach ($name in @('project-a', 'project-b')) {
        $project = Join-Path $Root $name
        $target = Join-Path $project 'target'
        $debug = Join-Path $target 'debug'
        New-Item -ItemType Directory -Force -Path $debug | Out-Null
        Set-Content -LiteralPath (Join-Path $project 'Cargo.toml') -Value "[package]`nname = `"$name`"`n" -Encoding UTF8
        for ($index = 0; $index -lt 300; $index++) {
            [System.IO.File]::WriteAllBytes((Join-Path $debug "chunk-$index.bin"), $payload)
        }
    }
}

function Start-IsolatedApp {
    param([string]$DataDir)
    $env:SYSTEM_DOCTOR_CLEANUP_DATA_DIR = $DataDir
    New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
    $script:app = Start-Process -FilePath $exePath -PassThru `
        -RedirectStandardOutput (Join-Path $DataDir 'stdout.log') `
        -RedirectStandardError (Join-Path $DataDir 'stderr.log')
    if (-not (Wait-Condition 40 { $script:app.Refresh(); if ($script:app.HasExited) { return $false }; Test-DashboardWindow -ProcessId $script:app.Id })) {
        throw 'dashboard window did not appear'
    }
}

function Scan-Fixture {
    param([string]$Root)
    $null = Invoke-Cdp -Action openStorage
    Start-Sleep -Milliseconds 500
    $launch = Invoke-Cdp -Action startStorage -Extra @('--root', $Root)
    if ($launch -ne 'started') { throw "could not start scan: $launch" }
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt 60) {
        $scan = Invoke-Cdp -Action storageRaw
        if ($null -ne $scan -and $scan.progress.state -ne 'running') { return $scan }
        Start-Sleep -Milliseconds 250
    }
    throw 'fixture scan did not finish'
}

function Wait-CandidateRendered {
    for ($index = 0; $index -lt 50; $index++) {
        $status = Invoke-Cdp -Action storageStatus
        if ($null -ne $status -and $status.candidateCount -ge 1) { return $true }
        Start-Sleep -Milliseconds 200
    }
    return $false
}

function Wait-SelectedOne {
    for ($index = 0; $index -lt 50; $index++) {
        $status = Invoke-Cdp -Action storageStatus
        if ($null -ne $status -and $status.selectedCount -eq 1) { return $true }
        Start-Sleep -Milliseconds 200
    }
    return $false
}

function Wait-CleanupTerminal {
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt 60) {
        $raw = Invoke-Cdp -Action cleanupRaw
        if ($null -ne $raw -and $null -eq $raw.active) {
            $operations = @($raw.operations)
            if ($operations.Count -gt 0 -and $operations[-1].state -ne 'running') { return $operations[-1] }
        }
        Start-Sleep -Milliseconds 250
    }
    throw 'cleanup did not reach a terminal state'
}

function Restore-Newest {
    $newest = $null
    for ($index = 0; $index -lt 40; $index++) {
        $newest = Invoke-Cdp -Action cleanupNewestRestorable
        if ($newest -and [int]$newest -ge 1) { break }
        Start-Sleep -Milliseconds 250
    }
    if (-not $newest -or [int]$newest -lt 1) { throw 'no restorable target rendered' }
    if ((Invoke-Cdp -Action cleanupRestorePrompt) -ne 'clicked') { throw 'restore prompt did not open' }
    Start-Sleep -Milliseconds 300
    if ((Invoke-Cdp -Action cleanupRestoreConfirm) -ne 'clicked') { throw 'restore confirm did not click' }
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt 60) {
        $raw = Invoke-Cdp -Action cleanupRaw
        $operations = @($raw.operations)
        if ($operations.Count -gt 0) {
            $restored = @($operations[-1].targets | Where-Object { $_.outcome -eq 'restored' })
            if ($restored.Count -gt 0) { return $operations[-1] }
        }
        Start-Sleep -Milliseconds 250
    }
    throw 'restore did not complete'
}

function Close-Dashboard {
    $null = Send-CloseToDashboard -ProcessId $app.Id
    $closed = Wait-Condition 20 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        (-not (Test-DashboardWindow -ProcessId $app.Id)) -and (@(Get-AppWebViewProcessIds).Count -eq 0)
    }
    if (-not $closed) {
        throw "dashboard did not close and release WebView2 processes (webviews=$(@(Get-AppWebViewProcessIds).Count))"
    }
    Start-Sleep -Seconds 2
}

try {
    for ($runIndex = 0; $runIndex -lt $RunCount; $runIndex++) {
        $runBase = Join-Path $base "run-$runIndex"
        $rootA = Join-Path $runBase 'fixture-a'
        $rootB = Join-Path $runBase 'fixture-b'
        $data = Join-Path $runBase 'data'
        New-Fixtures -Root $rootA
        New-Fixtures -Root $rootB
        $stages = [System.Collections.Generic.List[object]]::new()
        $started = Get-Date
        Start-IsolatedApp -DataDir $data
        $stages.Add((Get-Snapshot -Name 'cold-launch'))
        Start-Sleep -Seconds $IdleSeconds
        Add-Stage -Stages $stages -Name 'dashboard-idle'
        $null = Invoke-Cdp -Action openStorage
        Add-Stage -Stages $stages -Name 'storage-tab-open'

        $scanDurations = @()
        $operations = @()
        $scan = $null
        for ($cycle = 0; $cycle -lt $CleanupCycles; $cycle++) {
            $root = if ($cycle % 2 -eq 0) { $rootA } else { $rootB }
            if ($cycle -gt 0) {
                $null = Invoke-Cdp -Action storageClear
                Start-Sleep -Milliseconds 250
            }
            $scan = Scan-Fixture -Root $root
            $scanDurations += $scan.result.durationMs
            if (-not (Wait-CandidateRendered)) { throw "cycle ${cycle}: candidate did not render" }
            if ($cycle -eq 0) { Add-Stage -Stages $stages -Name 'after-scan' }
            $null = Invoke-Cdp -Action storageSelect -Extra @('--count', '1')
            if (-not (Wait-SelectedOne)) { throw "cycle ${cycle}: candidate did not select" }
            if ((Invoke-Cdp -Action cleanupPrepare) -ne 'clicked') { throw "cycle ${cycle}: cleanup preview did not start" }
            $preview = $null
            for ($index = 0; $index -lt 50; $index++) {
                $preview = Invoke-Cdp -Action cleanupState
                if ($preview -and $preview.preview) { break }
                Start-Sleep -Milliseconds 200
            }
            if ($null -eq $preview -or -not $preview.preview) { throw "cycle $cycle preview failed: $($preview.error)" }
            if ($cycle -eq 0) { Add-Stage -Stages $stages -Name 'after-cleanup-preview' }
            if ((Invoke-Cdp -Action cleanupConsent) -ne 'checked') { throw "cycle ${cycle}: consent did not check" }
            if ((Invoke-Cdp -Action cleanupExecute) -ne 'clicked') { throw "cycle ${cycle}: execute did not click" }
            $operation = Wait-CleanupTerminal
            if ($operation.state -ne 'completed') { throw "cycle $cycle cleanup ended as $($operation.state)" }
            $operations += $operation.id
            if ($cycle -eq 0) {
                Start-Sleep -Seconds 2
                Add-Stage -Stages $stages -Name 'after-quarantine'
            }
            $null = Restore-Newest
            if ($cycle -eq 0) { Add-Stage -Stages $stages -Name 'after-restore' }
            Start-Sleep -Seconds 1
            Add-Stage -Stages $stages -Name "after-cleanup-cycle-$($cycle + 1)"
        }

        Close-Dashboard
        $stages.Add((Get-Snapshot -Name 'dashboard-closed'))
        $closedWebviews = @(Get-AppWebViewProcessIds).Count
        $hostPrivate = (Get-Process -Id $app.Id).PrivateMemorySize64 / 1MB
        Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue
        $null = Wait-Condition 10 { -not (Get-Process -Id $app.Id -ErrorAction SilentlyContinue) }

        $runResults += [ordered]@{
            run = $runIndex
            startedAt = $started.ToString('o')
            finishedAt = (Get-Date).ToString('o')
            fixtureA = $rootA
            fixtureB = $rootB
            scan = [ordered]@{
                state = $scan.progress.state
                files = $scan.result.filesExamined
                directories = $scan.result.directoriesExamined
                durationMs = $scanDurations[0]
                durationsMs = $scanDurations
            }
            operations = $operations
            close = [ordered]@{
                webviewsAfterClose = $closedWebviews
                hostPrivateMb = [Math]::Round($hostPrivate, 2)
            }
            stages = $stages
        }
    }
}
finally {
    if ($null -ne $app) {
        $app.Refresh()
        if (-not $app.HasExited) { Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue }
    }
    Start-Sleep -Seconds 2
    foreach ($webviewId in @(Get-AppWebViewProcessIds)) {
        Stop-Process -Id $webviewId -Force -ErrorAction SilentlyContinue
    }
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
    foreach ($pair in @(
        @('SYSTEM_DOCTOR_CLEANUP_DATA_DIR', $previousData),
        @('SYSTEM_DOCTOR_CLEANUP_FAULT_DIR', $previousFault)
    )) {
        if ($null -eq $pair[1]) { Remove-Item "Env:$($pair[0])" -ErrorAction SilentlyContinue } else { Set-Item "Env:$($pair[0])" $pair[1] }
    }
}

$report = [ordered]@{
    startedAt = $stamp
    finishedAt = (Get-Date).ToString('o')
    binary = [ordered]@{
        path = $exePath
        bytes = [uint64](Get-Item -LiteralPath $exePath).Length
        sha256 = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
        testHooks = $true
    }
    note = 'The host Rust process and WebView2 children are reported separately. JS heap is the renderer performance.memory snapshot. Dashboard close releases WebView2; reopen in the same process is covered by scripts/tray-lifecycle.ps1.'
    runs = $runResults
}
$report | ConvertTo-Json -Depth 14 | Set-Content -LiteralPath $outPath -Encoding UTF8
$report | ConvertTo-Json -Depth 8
