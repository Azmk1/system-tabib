# Real-machine Storage Investigator acceptance. Not shipped.
#
# Drives the shipped release binary through WebView2 DevTools, starts a scan
# from the dashboard, and samples the process tree until the scan finishes.
# Read-only with respect to the scanned folder; the app itself is launched with
# the normal production configuration.

param(
    [Parameter(Mandatory = $true)][string]$Root,
    [string]$Exe = 'target/release/system-doctor.exe',
    [string]$Out = 'artifacts/storage-scan.json',
    [int]$Port = 9235,
    [int]$TimeoutSeconds = 600,
    [int]$SampleMs = 250,
    [int]$CancelAfterSeconds = 0,
    [switch]$SkipBaseline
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

function Get-CpuSeconds {
    param($Process)
    if ($null -eq $Process) { return 0.0 }
    try { return [double]$Process.TotalProcessorTime.TotalSeconds } catch { return 0.0 }
}

function Get-Tree {
    param([int]$HostId, [int[]]$WebviewIds = $null)
    $private = 0.0
    $working = 0.0
    $cpu = 0.0
    $count = 0
    $hostProcess = Get-Process -Id $HostId -ErrorAction SilentlyContinue
    if ($hostProcess) {
        $private += $hostProcess.PrivateMemorySize64
        $working += $hostProcess.WorkingSet64
        $cpu += Get-CpuSeconds -Process $hostProcess
        $count += 1
    }
    if ($null -eq $WebviewIds) { $WebviewIds = @(Get-AppWebViewProcessIds) }
    foreach ($webviewId in $WebviewIds) {
        $webview = Get-Process -Id $webviewId -ErrorAction SilentlyContinue
        if ($webview) {
            $private += $webview.PrivateMemorySize64
            $working += $webview.WorkingSet64
            $cpu += Get-CpuSeconds -Process $webview
            $count += 1
        }
    }
    return [ordered]@{
        privateMb = [Math]::Round($private / 1MB, 2)
        workingSetMb = [Math]::Round($working / 1MB, 2)
        cpuSeconds = [Math]::Round($cpu, 3)
        processes = $count
        webviews = $WebviewIds.Count
    }
}

function Get-DriveStats {
    param([string]$Path)
    $letters = [System.IO.Path]::GetPathRoot($Path).TrimEnd('\')
    $disk = Get-CimInstance Win32_LogicalDisk -Filter "DeviceID='$letters'" -ErrorAction SilentlyContinue
    if (-not $disk) { return $null }
    return [ordered]@{
        device = $disk.DeviceID
        totalBytes = [uint64]$disk.Size
        availableBytes = [uint64]$disk.FreeSpace
        measuredAt = (Get-Date).ToString('o')
    }
}

$drive = [System.IO.Path]::GetPathRoot($rootPath)
$driveStatsBefore = Get-DriveStats -Path $rootPath

# Independent logical-size baseline for the same folder. File lengths only.
if ($SkipBaseline) {
    $baseline = $null
} else {
    $baselineWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $measured = Get-ChildItem -LiteralPath $rootPath -Recurse -Force -File -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum
    $baselineMs = $baselineWatch.ElapsedMilliseconds
    $baseline = [ordered]@{
        files = [int]$measured.Count
        logicalBytes = [int64]($measured.Sum)
        method = 'Get-ChildItem -Recurse -Force -File | Measure-Object Length'
        durationMs = $baselineMs
        caveat = 'PowerShell may traverse junctions; used as an order-of-magnitude logical-size check only'
    }
}

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"

$exeInfo = Get-Item -LiteralPath $exePath
$binary = [ordered]@{
    path = $exePath
    bytes = [uint64]$exeInfo.Length
    sha256 = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
    lastWriteTimeUtc = $exeInfo.LastWriteTimeUtc.ToString('o')
}

$app = $null
$privateSamples = New-Object System.Collections.Generic.List[double]
$workingSamples = New-Object System.Collections.Generic.List[double]
$probeMs = New-Object System.Collections.Generic.List[double]
$progressTrail = New-Object System.Collections.Generic.List[string]
$startedAt = (Get-Date).ToString('o')

try {
    $app = Start-Process -FilePath $exePath -PassThru
    if (-not (Wait-Condition 40 { $app.Refresh(); if ($app.HasExited) { return $false }; Test-DashboardWindow -ProcessId $app.Id })) {
        throw 'dashboard window did not appear'
    }
    Start-Sleep -Seconds 5

    $null = Invoke-Cdp -Action openStorage
    Start-Sleep -Milliseconds 800
    $webviewIds = @(Get-AppWebViewProcessIds)

    $idleProbes = @()
    for ($i = 0; $i -lt 3; $i++) {
        $watch = [System.Diagnostics.Stopwatch]::StartNew()
        $null = Invoke-Cdp -Action storageProgress
        $idleProbes += $watch.Elapsed.TotalMilliseconds
        Start-Sleep -Milliseconds 250
    }

    $treeStart = Get-Tree -HostId $app.Id -WebviewIds $webviewIds

    $launch = Invoke-Cdp -Action startStorage -Extra @('--root', $rootPath)
    if ($null -eq $launch -or $launch -ne 'started') {
        throw "could not start the scan through the dashboard: $launch"
    }

    $scanWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $scanStartedAt = (Get-Date).ToString('o')
    $nextProbeAt = 0.0
    $lastState = ''
    $lastCounts = ''
    $cancelAt = $CancelAfterSeconds
    $cancelRequestedAt = $null

    while ($scanWatch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $app.Refresh()
        if ($app.HasExited) { throw 'host exited during the scan' }
        if ($cancelAt -gt 0 -and $scanWatch.Elapsed.TotalSeconds -ge $cancelAt) {
            $cancelAt = 0
            $cancelRequestedAt = $scanWatch.Elapsed.TotalSeconds
            $cancelResult = Invoke-Cdp -Action cancelStorage
            if ($cancelResult -ne 'cancelled') {
                throw "cancel request was not accepted: $cancelResult"
            }
        }
        $tree = Get-Tree -HostId $app.Id -WebviewIds $webviewIds
        $privateSamples.Add($tree.privateMb)
        $workingSamples.Add($tree.workingSetMb)

        if ($scanWatch.Elapsed.TotalSeconds -ge $nextProbeAt) {
            $nextProbeAt = $scanWatch.Elapsed.TotalSeconds + 1.0
            $probeWatch = [System.Diagnostics.Stopwatch]::StartNew()
            $progress = Invoke-Cdp -Action storageProgress
            $probeMs.Add($probeWatch.Elapsed.TotalMilliseconds)
            if ($null -ne $progress) {
                $lastState = [string]$progress.state
                if ($progress.counts -and $progress.counts -ne $lastCounts) {
                    $lastCounts = [string]$progress.counts
                    $progressTrail.Add(("{0:N1}s {1}" -f $scanWatch.Elapsed.TotalSeconds, $lastCounts))
                }
                if (-not $progress.running) { break }
            }
        }
        Start-Sleep -Milliseconds $SampleMs
    }
    $scanSeconds = $scanWatch.Elapsed.TotalSeconds
    $cancellationLatencyMs = if ($null -ne $cancelRequestedAt) {
        [Math]::Round(($scanSeconds - $cancelRequestedAt) * 1000, 1)
    } else { $null }
    $scanEndedAt = (Get-Date).ToString('o')

    $app.Refresh()
    $treeAfter = Get-Tree -HostId $app.Id
    $cpuSeconds = [Math]::Max([double]0, $treeAfter.cpuSeconds - $treeStart.cpuSeconds)
    $cpuOneCore = if ($scanSeconds -gt 0) { ($cpuSeconds / $scanSeconds) * 100 } else { 0 }
    $cpuTotalSystem = $cpuOneCore / [Environment]::ProcessorCount

    # The scan may have completed between probes; wait briefly for the result.
    $raw = $null
    for ($i = 0; $i -lt 10; $i++) {
        $raw = Invoke-Cdp -Action storageRaw
        if ($null -ne $raw -and $raw.progress.state -ne 'running') { break }
        Start-Sleep -Milliseconds 500
    }
    $ui = Invoke-Cdp -Action storageStatus
    $driveStatsAfter = Get-DriveStats -Path $rootPath
    $webviewsAtEnd = @(Get-AppWebViewProcessIds).Count

    $result = if ($null -ne $raw) { $raw.result } else { $null }
    $wrongState = $null -eq $raw -or $raw.progress.state -eq 'running'
    if ($wrongState) {
        throw "scan did not reach a terminal state within $TimeoutSeconds s; last state '$lastState'"
    }
    $expectedState = if ($CancelAfterSeconds -gt 0) { 'cancelled' } else { 'complete' }
    if ($raw.progress.state -ne $expectedState) {
        throw "expected state '$expectedState' but the scan ended '$($raw.progress.state)'"
    }

    # After a terminal state the worker must be gone: no measurable CPU and a
    # stable memory footprint over a short idle window.
    Start-Sleep -Milliseconds 500
    $idleCpuStart = (Get-Tree -HostId $app.Id).cpuSeconds
    $idleMemoryStart = (Get-Tree -HostId $app.Id).privateMb
    $idleWatch = [System.Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds 3
    $idleCpuEnd = (Get-Tree -HostId $app.Id).cpuSeconds
    $idleMemoryEnd = (Get-Tree -HostId $app.Id).privateMb
    $idleSeconds = $idleWatch.Elapsed.TotalSeconds
    $idleCpuOneCore = if ($idleSeconds -gt 0) { (($idleCpuEnd - $idleCpuStart) / $idleSeconds) * 100 } else { 0 }

    $logical = if ($null -ne $result) { [int64]$result.logicalBytes } else { 0 }
    $logicalDelta = if ($null -ne $baseline -and $baseline.logicalBytes -gt 0) {
        [Math]::Round((($logical - $baseline.logicalBytes) / $baseline.logicalBytes) * 100, 2)
    } else { $null }

    $report = [ordered]@{
        startedAt = $startedAt
        cancelAfterSeconds = $CancelAfterSeconds
        scanStartedAt = $scanStartedAt
        scanEndedAt = $scanEndedAt
        finishedAt = (Get-Date).ToString('o')
        root = $rootPath
        drive = $drive
        binary = $binary
        environment = [ordered]@{
            os = (Get-CimInstance Win32_OperatingSystem | ForEach-Object { "$($_.Caption) $($_.Version) build $($_.BuildNumber)" })
            cpu = ((Get-CimInstance Win32_Processor | Select-Object -First 1).Name).Trim()
            logicalProcessors = [Environment]::ProcessorCount
            rust = (& rustc --version)
        }
        scan = [ordered]@{
            state = $raw.progress.state
            termination = if ($null -ne $result) { $result.termination } else { $null }
            limits = if ($null -ne $result) { $result.limits } else { $null }
            rootIdentity = if ($null -ne $result) { $result.rootIdentity } else { $null }
            startedAtUnixMs = if ($null -ne $result) { $result.startedAtUnixMs } else { $null }
            finishedAtUnixMs = if ($null -ne $result) { $result.finishedAtUnixMs } else { $null }
            durationMs = if ($null -ne $result) { $result.durationMs } else { [Math]::Round($scanSeconds * 1000) }
            observedSeconds = [Math]::Round($scanSeconds, 2)
            filesExamined = if ($null -ne $result) { $result.filesExamined } else { $null }
            directoriesExamined = if ($null -ne $result) { $result.directoriesExamined } else { $null }
            logicalBytes = $logical
            allocatedBytes = if ($null -ne $result) { $result.allocatedBytes } else { $null }
            complete = if ($null -ne $result) { $result.complete } else { $null }
            truncated = if ($null -ne $result) { $result.truncated } else { $null }
            duplicateLinks = if ($null -ne $result) { $result.duplicateLinks } else { $null }
            skippedReparse = if ($null -ne $result) { $result.skippedReparse } else { $null }
            skippedCloud = if ($null -ne $result) { $result.skippedCloud } else { $null }
            inaccessible = if ($null -ne $result) { $result.inaccessible } else { $null }
            disappeared = if ($null -ne $result) { $result.disappeared } else { $null }
            issues = if ($null -ne $result) { @($result.issues) } else { @() }
            categories = if ($null -ne $result) { @($result.categories) } else { @() }
            candidates = if ($null -ne $result) { @($result.candidates | Select-Object -First 20) } else { @() }
            retainedFolders = if ($null -ne $result) { @($result.folders | Select-Object -First 12) } else { @() }
        }
        volume = if ($null -ne $result) { $result.volume } else { $null }
        driveStatsBefore = $driveStatsBefore
        driveStatsAfter = $driveStatsAfter
        baseline = $baseline
        reconciliation = [ordered]@{
            logicalVsPowerShellBytes = if ($null -ne $baseline) { [int64]($logical - $baseline.logicalBytes) } else { $null }
            logicalVsPowerShellPercent = $logicalDelta
            note = 'PowerShell sums logical lengths; the scanner deduplicates hard links and excludes reparse points and cloud placeholders, so a small delta is expected.'
        }
        resources = [ordered]@{
            sampleMs = $SampleMs
            samples = $privateSamples.Count
            privateMbMax = [Math]::Round(($privateSamples | Measure-Object -Maximum).Maximum, 2)
            privateMbP95 = [Math]::Round((Get-Percentile -Values $privateSamples.ToArray() -Percent 95), 2)
            workingSetMbMax = [Math]::Round(($workingSamples | Measure-Object -Maximum).Maximum, 2)
            workingSetMbP95 = [Math]::Round((Get-Percentile -Values $workingSamples.ToArray() -Percent 95), 2)
            cpuSeconds = [Math]::Round($cpuSeconds, 3)
            cpuOneCorePct = [Math]::Round($cpuOneCore, 2)
            cpuTotalSystemPct = [Math]::Round($cpuTotalSystem, 3)
            webviewsDuringScan = $webviewsAtEnd
            idleProbeMs = @($idleProbes | ForEach-Object { [Math]::Round($_, 1) })
            statusProbeMsP50 = [Math]::Round((Get-Percentile -Values $probeMs.ToArray() -Percent 50), 1)
            statusProbeMsP95 = [Math]::Round((Get-Percentile -Values $probeMs.ToArray() -Percent 95), 1)
            statusProbeMsMax = [Math]::Round(($probeMs | Measure-Object -Maximum).Maximum, 1)
            progressTrail = @($progressTrail)
            cancelAfterSeconds = $CancelAfterSeconds
            cancellationLatencyMs = $cancellationLatencyMs
            idleAfterScanSeconds = [Math]::Round($idleSeconds, 2)
            idleAfterScanCpuOneCorePct = [Math]::Round($idleCpuOneCore, 2)
            idleAfterScanPrivateMbStart = [Math]::Round($idleMemoryStart, 2)
            idleAfterScanPrivateMbEnd = [Math]::Round($idleMemoryEnd, 2)
        }
        ui = [ordered]@{
            stateChip = if ($null -ne $ui) { $ui.stateText } else { '' }
            coverage = if ($null -ne $ui) { $ui.coverage } else { '' }
            capacity = if ($null -ne $ui) { $ui.capacity } else { '' }
            stats = if ($null -ne $ui) { @($ui.stats) } else { @() }
            categories = if ($null -ne $ui) { @($ui.categories) } else { @() }
            folders = if ($null -ne $ui) { @($ui.folders) } else { @() }
            files = if ($null -ne $ui) { @($ui.files) } else { @() }
            candidates = if ($null -ne $ui) { @($ui.candidates) } else { @() }
            footer = if ($null -ne $ui) { $ui.footer } else { '' }
            candidateCount = if ($null -ne $ui) { $ui.candidateCount } else { 0 }
            filters = if ($null -ne $ui) { @($ui.filters) } else { @() }
            plan = if ($null -ne $ui) { $ui.plan } else { '' }
            panelHeight = if ($null -ne $ui) { $ui.panelHeight } else { 0 }
        }
    }

    $report | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $outPath -Encoding UTF8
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
