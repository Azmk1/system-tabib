param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [ValidateSet('background', 'foreground')][string]$Mode = 'background',
    [int]$Seconds = 600,
    [int]$Warmup = 15,
    [int]$Port = 9224,
    [string]$Out = '',
    [switch]$OpenProcess
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

$exePath = (Resolve-Path -LiteralPath $Exe).Path
if (-not $Out) { $Out = "artifacts/spike-budget-$Mode.json" }
$outPath = [System.IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
New-Item -ItemType Directory -Force -Path (Split-Path $outPath) | Out-Null

$existing = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue
if ($existing) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it before measuring"
}

function Get-EngineSamples {
    param([int]$DevToolsPort)
    try {
        $raw = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $DevToolsPort --action status 2>$null
        if ($LASTEXITCODE -ne 0 -or -not $raw) { return -1 }
        $status = $raw | ConvertFrom-Json
        if ($status.engine -match 'Samples\s+([0-9]+)') { return [int]$Matches[1] }
    } catch {
        return -1
    }
    return -1
}

function Get-ProcessCpuSeconds {
        param([int]$ProcessId)
        $process = Get-CimInstance Win32_Process -Filter "ProcessId=$ProcessId" -ErrorAction SilentlyContinue
        if (-not $process) { return $null }
        return ([double]$process.UserModeTime + [double]$process.KernelModeTime) / 10000000.0
    }

function Get-StoreSizes {
    if (-not $env:LOCALAPPDATA) {
        return [ordered]@{ main = [uint64]0; wal = [uint64]0; shm = [uint64]0; total = [uint64]0 }
    }
    $dbPath = Join-Path (Join-Path $env:LOCALAPPDATA 'SystemDoctor') 'metrics.db'
    $sizeOf = {
        param([string]$Path)
        if (Test-Path -LiteralPath $Path) { [uint64](Get-Item -LiteralPath $Path).Length } else { [uint64]0 }
    }
    $main = & $sizeOf $dbPath
    $wal = & $sizeOf "$dbPath-wal"
    $shm = & $sizeOf "$dbPath-shm"
    return [ordered]@{
        main = $main
        wal = $wal
        shm = $shm
        total = ($main + $wal + $shm)
    }
}

function Get-TreeMemoryMb {
    param([int]$HostId)
    $values = @()
    $hostProcess = Get-Process -Id $HostId -ErrorAction SilentlyContinue
    if ($hostProcess) { $values += [double]$hostProcess.PrivateMemorySize64 }
    foreach ($webviewId in @(Get-AppWebViewProcessIds)) {
        $webview = Get-Process -Id $webviewId -ErrorAction SilentlyContinue
        if ($webview) { $values += [double]$webview.PrivateMemorySize64 }
    }
    return [ordered]@{
        totalBytes = ($values | Measure-Object -Sum).Sum
        processes  = $values.Count
    }
}

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"

$app = $null
$second = $null
$failures = New-Object System.Collections.Generic.List[string]
$privateSamples = New-Object System.Collections.Generic.List[double]
$workingSetSamples = New-Object System.Collections.Generic.List[double]
$treeSamples = New-Object System.Collections.Generic.List[double]
$startedAt = (Get-Date).ToString('o')
$dbStart = Get-StoreSizes

try {
    $launchWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $app = Start-Process -FilePath $exePath -PassThru
    $windowUp = Wait-Condition 40 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        Test-DashboardWindow -ProcessId $app.Id
    }
    $startupMs = $launchWatch.ElapsedMilliseconds
    if (-not $windowUp) { throw 'dashboard window did not appear' }

    Start-Sleep -Seconds 5
    if ($OpenProcess) {
        $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action openProcess 2>$null
        Start-Sleep -Seconds 1
    }
    $samplesBefore = Get-EngineSamples -DevToolsPort $Port

    if ($Mode -eq 'background') {
        $null = Send-CloseToDashboard -ProcessId $app.Id
        $closed = Wait-Condition 20 {
            $app.Refresh()
            if ($app.HasExited) { return $false }
            (-not (Test-DashboardWindow -ProcessId $app.Id)) -and (@(Get-AppWebViewProcessIds).Count -eq 0)
        }
        if (-not $closed) { throw 'could not reach the closed-window configuration' }
        if ($app.HasExited) { throw 'host exited when the dashboard closed' }
    }

    Start-Sleep -Seconds $Warmup

    $background = $Mode -eq 'background'
    if ($background -and @(Get-AppWebViewProcessIds).Count -ne 0) {
        $failures.Add('WebView2 still present after warmup; measurement would be invalid')
    }

    $app.Refresh()
    $cpuStart = Get-ProcessCpuSeconds -ProcessId $app.Id
    $ioStart = Get-ProcessIoCumulative -ProcessId $app.Id
    $webviewWritesStart = [uint64]0
    $webviewCpuStart = [double]0
    if (-not $background) {
        foreach ($webviewId in @(Get-AppWebViewProcessIds)) {
            $io = Get-ProcessIoCumulative -ProcessId $webviewId
            if ($io) { $webviewWritesStart += $io.writeBytes }
            $cpu = Get-ProcessCpuSeconds -ProcessId $webviewId
            if ($null -ne $cpu) { $webviewCpuStart += $cpu }
        }
    }

    $measureWatch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($measureWatch.Elapsed.TotalSeconds -lt $Seconds) {
        $app.Refresh()
        if ($app.HasExited) { throw 'host exited during measurement' }
        $privateSamples.Add([double]$app.PrivateMemorySize64 / 1MB)
        $workingSetSamples.Add([double]$app.WorkingSet64 / 1MB)
        $tree = Get-TreeMemoryMb -HostId $app.Id
        $treeSamples.Add([double]$tree.totalBytes / 1MB)
        Start-Sleep -Seconds 10
    }
    $elapsed = $measureWatch.Elapsed.TotalSeconds

    $app.Refresh()
    $cpuEnd = Get-ProcessCpuSeconds -ProcessId $app.Id
    $ioEnd = Get-ProcessIoCumulative -ProcessId $app.Id
    $dbEnd = Get-StoreSizes

    # Capture the closed-window process state before reopening to read the UI.
    $webviewsAtMeasurementEnd = @(Get-AppWebViewProcessIds).Count
    $webviewWritesEnd = [uint64]0
    $webviewCpuEnd = [double]0
    if (-not $background) {
        foreach ($webviewId in @(Get-AppWebViewProcessIds)) {
            $io = Get-ProcessIoCumulative -ProcessId $webviewId
            if ($io) { $webviewWritesEnd += $io.writeBytes }
            $cpu = Get-ProcessCpuSeconds -ProcessId $webviewId
            if ($null -ne $cpu) { $webviewCpuEnd += $cpu }
        }
    }

    # Force the double overload: [Math]::Max(0, 0.0156) binds to int and truncates.
    $cpuSeconds = [Math]::Max([double]0, ([double]$cpuEnd - [double]$cpuStart))
    $webviewCpuSeconds = [Math]::Max([double]0, ([double]$webviewCpuEnd - [double]$webviewCpuStart))
    $treeCpuSeconds = $cpuSeconds + $webviewCpuSeconds
    $cpuOneCore = ($cpuSeconds / $elapsed) * 100
    $treeCpuOneCore = ($treeCpuSeconds / $elapsed) * 100
    $logical = [Environment]::ProcessorCount
    $cpuTotal = $cpuOneCore / $logical
    $treeCpuTotal = $treeCpuOneCore / $logical
    $cpuForBudget = if ($background) { $cpuOneCore } else { $treeCpuOneCore }

    $writeBytes = if ($ioStart -and $ioEnd) { $ioEnd.writeBytes - $ioStart.writeBytes } else { 0 }
    $webviewWriteBytes = $webviewWritesEnd - $webviewWritesStart
    $bytesPerDay = if ($elapsed -gt 0) { ($writeBytes / $elapsed) * 86400 } else { 0 }

    $privateP95 = Get-Percentile -Values $privateSamples.ToArray() -Percent 95
    $workingSetP95 = Get-Percentile -Values $workingSetSamples.ToArray() -Percent 95
    $treeP95 = Get-Percentile -Values $treeSamples.ToArray() -Percent 95

    if ($background) {
        $samplesAfter = -1
        $openWatch = [System.Diagnostics.Stopwatch]::StartNew()
        $second = Start-Process -FilePath $exePath -PassThru
        $null = Wait-Condition 15 { $second.HasExited }
        $reopened = Wait-Condition 25 {
            $app.Refresh()
            if ($app.HasExited) { return $false }
            Test-DashboardWindow -ProcessId $app.Id
        }
        $reopenMs = $openWatch.ElapsedMilliseconds
        if (-not $reopened) {
            $failures.Add('could not reopen the dashboard after the background measurement')
        } else {
            Start-Sleep -Seconds 2
            $samplesAfter = Get-EngineSamples -DevToolsPort $Port
        }
    } else {
        $reopenMs = $null
        Start-Sleep -Seconds 1
        $samplesAfter = Get-EngineSamples -DevToolsPort $Port
    }

    if ($samplesBefore -ge 0 -and $samplesAfter -ge 0) {
        $samplesDelta = $samplesAfter - $samplesBefore
        $expected = [Math]::Floor($elapsed * 0.8)
        if ($samplesDelta -lt $expected) {
            $failures.Add("sample counter advanced by $samplesDelta, expected at least $expected")
        }
    } else {
        $samplesDelta = $null
        $failures.Add('could not read the sample counter through the UI')
    }

    $processUi = $null
    # Open the conditional process view only to verify that it renders; the
    # measured window above ran with the compact summary, as a user would see it.
    try {
        $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action openProcess 2>$null
        Start-Sleep -Seconds 1
        $processUi = (& node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action status 2>$null) | ConvertFrom-Json
    } catch {
        $processUi = $null
    }
    $processRows = if ($null -ne $processUi -and $null -ne $processUi.processRows) { @($processUi.processRows).Count } else { 0 }
    if ($processRows -eq 0) {
        $failures.Add('Memory Investigator rendered no process rows after the measurement')
    }

    $webviewsDuring = $webviewsAtMeasurementEnd
    if ($background -and $webviewsDuring -ne 0) {
        $failures.Add("$webviewsDuring WebView2 process(es) present at the end of the background run")
    }

    $cpuLimit = if ($background) { 1.0 } else { 3.0 }
    $cpuPass = $cpuForBudget -le $cpuLimit
    $memoryLimit = if ($background) { 100.0 } else { $null }
    $memoryPass = if ($background) { $privateP95 -le $memoryLimit } else { $null }
    if (-not $cpuPass) {
        $failures.Add(("CPU {0:N3}% of one core exceeds the {1:N1}% budget" -f $cpuForBudget, $cpuLimit))
    }
    if ($background -and -not $memoryPass) {
        $failures.Add(("private memory p95 {0:N1} MB exceeds the {1:N0} MB budget" -f $privateP95, $memoryLimit))
    }

    $processor = Get-CimInstance Win32_Processor | Select-Object -First 1
    $os = Get-CimInstance Win32_OperatingSystem
    $powerPlan = (powercfg /getactivescheme 2>$null) -join ''

    $result = [ordered]@{
        mode = $Mode
        startedAt = $startedAt
        exe = $exePath
        sampledSeconds = [Math]::Round($elapsed, 1)
        warmupSeconds = $Warmup
        environment = [ordered]@{
            os = "$($os.Caption) $($os.Version) build $($os.BuildNumber)"
            cpu = "$($processor.Name)".Trim()
            logicalProcessors = $logical
            powerPlan = $powerPlan
            rust = (& rustc --version)
        }
        startupMs = $startupMs
        host = [ordered]@{
            cpuOneCorePct = [Math]::Round($cpuOneCore, 3)
            cpuTotalSystemPct = [Math]::Round($cpuTotal, 4)
            cpuSeconds = [Math]::Round($cpuSeconds, 3)
            privateMbP95 = [Math]::Round($privateP95, 2)
            privateMbMax = [Math]::Round(($privateSamples | Measure-Object -Maximum).Maximum, 2)
            workingSetMbP95 = [Math]::Round($workingSetP95, 2)
            writeBytes = [uint64]$writeBytes
            writeBytesPerDay = [Math]::Round($bytesPerDay, 0)
        }
        tree = [ordered]@{
            memoryMbP95 = [Math]::Round($treeP95, 2)
            cpuOneCorePct = [Math]::Round($treeCpuOneCore, 3)
            cpuTotalSystemPct = [Math]::Round($treeCpuTotal, 4)
            cpuSeconds = [Math]::Round($treeCpuSeconds, 3)
            webviewProcessesDuringMeasurement = if ($background) { 0 } else { @(Get-AppWebViewProcessIds).Count }
            webviewWriteBytes = [uint64]$webviewWriteBytes
        }
        database = [ordered]@{
            mainBytesStart = [uint64]$dbStart.main
            mainBytesEnd = [uint64]$dbEnd.main
            walBytesStart = [uint64]$dbStart.wal
            walBytesEnd = [uint64]$dbEnd.wal
            shmBytesEnd = [uint64]$dbEnd.shm
            mainGrowthBytes = [int64]($dbEnd.main - $dbStart.main)
            walGrowthBytes = [int64]($dbEnd.wal - $dbStart.wal)
            totalBytesStart = [uint64]$dbStart.total
            totalBytesEnd = [uint64]$dbEnd.total
            totalGrowthBytes = [int64]($dbEnd.total - $dbStart.total)
        }
        ui = [ordered]@{
            samplesBefore = $samplesBefore
            samplesAfter = $samplesAfter
            samplesDelta = $samplesDelta
            reopenMs = $reopenMs
            processUiRows = $processRows
            processPanel = if ($null -ne $processUi) { [string]$processUi.processPanel } else { '' }
        }
        budget = [ordered]@{
            cpuLimitOneCorePct = $cpuLimit
            cpuPass = $cpuPass
            memoryLimitMb = $memoryLimit
            memoryPass = $memoryPass
            webviewReleased = if ($background) { $webviewsDuring -eq 0 } else { $null }
            overall = ($failures.Count -eq 0)
        }
        failures = $failures
        passed = ($failures.Count -eq 0)
    }

    $result | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath $outPath -Encoding UTF8
    $result | ConvertTo-Json -Depth 7
}
finally {
    if ($null -ne $app) {
        $app.Refresh()
        if (-not $app.HasExited) {
            try {
                $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action quit 2>$null
                $null = Wait-Condition 10 { $app.HasExited }
            } catch { }
        }
    }
    Stop-OwnedProcess $second
    Stop-OwnedProcess $app
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
}
