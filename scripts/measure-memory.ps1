param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [int]$Port = 9227,
    [int]$PhaseSeconds = 30,
    [int]$NavigationCycles = 5,
    [string]$Out = 'artifacts/memory-navigation.json'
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

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"

$app = $null
$second = $null
$failures = New-Object System.Collections.Generic.List[string]
$startedAt = (Get-Date).ToString('o')

function Get-TreeBytes {
    param([int]$HostId)
    $hostProcess = Get-Process -Id $HostId -ErrorAction SilentlyContinue
    if (-not $hostProcess) { return $null }
    $privateBytes = [double]$hostProcess.PrivateMemorySize64
    $workingSetBytes = [double]$hostProcess.WorkingSet64
    $count = 1
    foreach ($webviewId in @(Get-AppWebViewProcessIds)) {
        $webview = Get-Process -Id $webviewId -ErrorAction SilentlyContinue
        if ($webview) {
            $privateBytes += [double]$webview.PrivateMemorySize64
            $workingSetBytes += [double]$webview.WorkingSet64
            $count++
        }
    }
    return [ordered]@{
        privateBytes   = $privateBytes
        workingSetBytes = $workingSetBytes
        processes      = $count
    }
}

function Get-TreeCpuSeconds {
    param([int]$HostId)
    $total = 0.0
    $hostProcess = Get-Process -Id $HostId -ErrorAction SilentlyContinue
    if ($hostProcess) { $total += [double]$hostProcess.TotalProcessorTime.TotalSeconds }
    foreach ($webviewId in @(Get-AppWebViewProcessIds)) {
        $webview = Get-Process -Id $webviewId -ErrorAction SilentlyContinue
        if ($webview) { $total += [double]$webview.TotalProcessorTime.TotalSeconds }
    }
    return $total
}

function Get-MemoryUi {
    try {
        $raw = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action memory 2>$null
        if ($LASTEXITCODE -ne 0 -or -not $raw) { return $null }
        return $raw | ConvertFrom-Json
    } catch {
        return $null
    }
}

function Measure-Phase {
    param([string]$Name, [int]$Seconds, [bool]$WindowOpen = $true)
    $private = New-Object System.Collections.Generic.List[double]
    $working = New-Object System.Collections.Generic.List[double]
    $processCounts = New-Object System.Collections.Generic.List[int]
    $cpuStart = Get-TreeCpuSeconds -HostId $app.Id
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $Seconds) {
        $app.Refresh()
        if ($app.HasExited) { throw "host exited during phase $Name" }
        $tree = Get-TreeBytes -HostId $app.Id
        if ($null -ne $tree) {
            $private.Add([double]$tree.privateBytes / 1MB)
            $working.Add([double]$tree.workingSetBytes / 1MB)
            $processCounts.Add([int]$tree.processes)
        }
        Start-Sleep -Seconds 2
    }
    $elapsed = $watch.Elapsed.TotalSeconds
    $cpuSeconds = [Math]::Max([double]0, ((Get-TreeCpuSeconds -HostId $app.Id) - $cpuStart))
    $logical = [Environment]::ProcessorCount
    $ui = if ($WindowOpen) { Get-MemoryUi } else { $null }
    return [ordered]@{
        name              = $Name
        seconds           = [Math]::Round($elapsed, 1)
        samples           = $private.Count
        cpuOneCorePct     = if ($elapsed -gt 0) { [Math]::Round(($cpuSeconds / $elapsed) * 100, 3) } else { $null }
        cpuTotalSystemPct = if ($elapsed -gt 0) { [Math]::Round((($cpuSeconds / $elapsed) * 100) / $logical, 4) } else { $null }
        cpuSeconds        = [Math]::Round($cpuSeconds, 3)
        privateMbP95      = [Math]::Round((Get-Percentile -Values $private.ToArray() -Percent 95), 2)
        privateMbMax      = [Math]::Round(($private | Measure-Object -Maximum).Maximum, 2)
        privateMbMin      = [Math]::Round(($private | Measure-Object -Minimum).Minimum, 2)
        workingSetMbP95   = [Math]::Round((Get-Percentile -Values $working.ToArray() -Percent 95), 2)
        webviewCountP95   = [Math]::Round((Get-Percentile -Values ($processCounts | ForEach-Object { [double]$_ }) -Percent 95), 0)
        ui                 = $ui
    }
}

try {
    $app = Start-Process -FilePath $exePath -PassThru
    $windowUp = Wait-Condition 40 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        Test-DashboardWindow -ProcessId $app.Id
    }
    if (-not $windowUp) { throw 'dashboard window did not appear' }
    Start-Sleep -Seconds 8

    $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action closeProcess 2>$null
    $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action scrollTop 2>$null
    $phases = New-Object System.Collections.Generic.List[object]
    $phases.Add((Measure-Phase -Name 'top_process_closed' -Seconds $PhaseSeconds))

    $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action openProcess 2>$null
    Start-Sleep -Seconds 1
    $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action scrollProcess 2>$null
    $phases.Add((Measure-Phase -Name 'process_visible' -Seconds $PhaseSeconds))

    $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action closeProcess 2>$null
    $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action scrollTop 2>$null
    $phases.Add((Measure-Phase -Name 'process_hidden' -Seconds $PhaseSeconds))

    # Repeated open/close exercises conditional mounting without a page reload.
    $beforeNav = Get-TreeBytes -HostId $app.Id
    for ($i = 0; $i -lt $NavigationCycles; $i++) {
        $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action openProcess 2>$null
        Start-Sleep -Milliseconds 500
        $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action closeProcess 2>$null
        Start-Sleep -Milliseconds 500
    }
    $phases.Add((Measure-Phase -Name 'after_repeated_open_close' -Seconds $PhaseSeconds))
    $afterNav = Get-TreeBytes -HostId $app.Id

    $null = Send-CloseToDashboard -ProcessId $app.Id
    $closed = Wait-Condition 20 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        (-not (Test-DashboardWindow -ProcessId $app.Id)) -and (@(Get-AppWebViewProcessIds).Count -eq 0)
    }
    if (-not $closed) { $failures.Add('dashboard did not fully close before the closed-window phase') }
    $phases.Add((Measure-Phase -Name 'dashboard_closed' -Seconds ([Math]::Max(10, $PhaseSeconds - 10)) -WindowOpen $false))

    $second = Start-Process -FilePath $exePath -PassThru
    $null = Wait-Condition 15 { $second.HasExited }
    $reopened = Wait-Condition 25 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        Test-DashboardWindow -ProcessId $app.Id
    }
    if (-not $reopened) { $failures.Add('dashboard did not reopen') } else { Start-Sleep -Seconds 8 }
    $phases.Add((Measure-Phase -Name 'reopened' -Seconds ([Math]::Max(10, $PhaseSeconds - 10))))

    $result = [ordered]@{
        startedAt = $startedAt
        exe = $exePath
        phases = $phases
        repeatedNavigation = [ordered]@{
            cycles = $NavigationCycles
            beforePrivateMb = [Math]::Round([double]$beforeNav.privateBytes / 1MB, 2)
            afterPrivateMb = [Math]::Round([double]$afterNav.privateBytes / 1MB, 2)
            deltaMb = [Math]::Round(([double]$afterNav.privateBytes - [double]$beforeNav.privateBytes) / 1MB, 2)
        }
        failures = $failures
        passed = ($failures.Count -eq 0)
    }
    $result | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $outPath -Encoding UTF8
    $result | ConvertTo-Json -Depth 8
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
    $null = Stop-OwnedProcess $second
    $null = Stop-OwnedProcess $app
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
}
