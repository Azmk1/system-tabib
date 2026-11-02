param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [int]$Runs = 6,
    [int]$Port = 9228,
    [string]$Out = 'artifacts/startup-final.json'
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

$exePath = (Resolve-Path -LiteralPath $Exe).Path
$outPath = [System.IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
New-Item -ItemType Directory -Force -Path (Split-Path $outPath) | Out-Null
$tracePath = Join-Path $env:TEMP 'system-doctor-startup-trace.txt'

$existing = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue
if ($existing) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it before measuring"
}

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$previousTrace = $env:SYSTEM_DOCTOR_STARTUP_TRACE
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$env:SYSTEM_DOCTOR_STARTUP_TRACE = $tracePath

$failures = New-Object System.Collections.Generic.List[string]
$samples = New-Object System.Collections.Generic.List[object]
$app = $null

function Get-StartupTrace {
    param([string]$Path)
    $stages = [ordered]@{}
    if (-not (Test-Path -LiteralPath $Path)) { return $stages }
    foreach ($line in Get-Content -LiteralPath $Path) {
        if ($line.StartsWith('#')) { continue }
        $parts = $line -split "`t"
        if ($parts.Count -eq 2) {
            $stages[$parts[0]] = [Math]::Round(([double]$parts[1] / 1000), 1)
        }
    }
    return $stages
}

function Get-DashboardReadyMs {
    param([System.Diagnostics.Stopwatch]$Watch)
    for ($attempt = 0; $attempt -lt 100; $attempt++) {
        try {
            $raw = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action status 2>$null
            if ($LASTEXITCODE -eq 0 -and $raw) {
                $status = $raw | ConvertFrom-Json
                if ($null -ne $status.panels -and [int]$status.panels -ge 6) {
                    return $Watch.ElapsedMilliseconds
                }
            }
        } catch { }
        Start-Sleep -Milliseconds 100
    }
    return $null
}

try {
    for ($run = 1; $run -le $Runs; $run++) {
        Remove-Item -LiteralPath $tracePath -ErrorAction SilentlyContinue
        $watch = [System.Diagnostics.Stopwatch]::StartNew()
        $app = Start-Process -FilePath $exePath -PassThru
        $windowUp = Wait-Condition 40 {
            $app.Refresh()
            if ($app.HasExited) { return $false }
            Test-DashboardWindow -ProcessId $app.Id
        }
        $windowMs = $watch.ElapsedMilliseconds
        if (-not $windowUp) {
            $failures.Add("run ${run}: window did not appear")
            break
        }
        $readyMs = Get-DashboardReadyMs -Watch $watch
        if ($null -eq $readyMs) {
            $failures.Add("run ${run}: dashboard did not render")
            break
        }
        $trace = Get-StartupTrace -Path $tracePath
        $samples.Add([ordered]@{
            run = $run
            kind = if ($run -eq 1) { 'cold-ish first launch' } else { 'warm relaunch' }
            windowMs = $windowMs
            readyMs = $readyMs
            renderMs = $readyMs - $windowMs
            trace = $trace
        })

        $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action quit 2>$null
        $quit = Wait-Condition 15 { $app.HasExited }
        if (-not $quit) { $failures.Add("run ${run}: quit did not exit") }
        $null = Wait-Condition 10 { @(Get-AppWebViewProcessIds).Count -eq 0 }
        if ($run -lt $Runs) { Start-Sleep -Seconds 2 }
    }

    $cold = @($samples | Where-Object { $_.run -eq 1 })
    $warm = @($samples | Where-Object { $_.run -gt 1 })
    $result = [ordered]@{
        startedAt = (Get-Date).ToString('o')
        exe = $exePath
        runs = $samples
        coldFirstLaunchMs = if ($cold.Count -gt 0) { $cold[0].readyMs } else { $null }
        warmReadyMs = @($warm | ForEach-Object { $_.readyMs })
        warmMedianMs = if ($warm.Count -gt 0) {
            [Math]::Round((Get-Percentile -Values @($warm | ForEach-Object { [double]$_.readyMs }) -Percent 50), 1)
        } else { $null }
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
    $null = Stop-OwnedProcess $app
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
    if ($null -eq $previousTrace) {
        Remove-Item Env:SYSTEM_DOCTOR_STARTUP_TRACE -ErrorAction SilentlyContinue
    } else {
        $env:SYSTEM_DOCTOR_STARTUP_TRACE = $previousTrace
    }
}
