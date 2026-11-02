param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [string]$DataRoot = 'artifacts/soak-store/LocalAppData',
    [int]$Port = 9226,
    [string]$Out = 'artifacts/restart-recovery.json'
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

$exePath = (Resolve-Path -LiteralPath $Exe).Path
$dataPath = (Resolve-Path -LiteralPath $DataRoot).Path
$outPath = [System.IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
$statusPath = Join-Path $env:TEMP 'system-doctor-restart-status.json'
Remove-Item -LiteralPath $statusPath -ErrorAction SilentlyContinue

$previousData = $env:LOCALAPPDATA
$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$previousStatus = $env:SYSTEM_DOCTOR_SPIKE_STATUS
$env:LOCALAPPDATA = $dataPath
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$env:SYSTEM_DOCTOR_SPIKE_STATUS = $statusPath

$app = $null
$failures = New-Object System.Collections.Generic.List[string]
try {
    $app = Start-Process -FilePath $exePath -PassThru
    $windowUp = Wait-Condition 40 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        Test-DashboardWindow -ProcessId $app.Id
    }
    if (-not $windowUp) { $failures.Add('dashboard did not appear') }

    $restored = Wait-Condition 20 {
        $status = Read-SpikeStatus $statusPath
        $null -ne $status -and $null -ne $status.store -and $status.store.rows -gt 0
    }
    if (-not $restored) { $failures.Add('store did not report restored rows') }

    Start-Sleep -Seconds 6
    $ui = (& node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action status 2>&1) | ConvertFrom-Json
    $status = Read-SpikeStatus $statusPath
    $engine = [string]$ui.engine
    $spark = @($ui.sparklinePoints | ForEach-Object { [int]$_ })
    if ($engine -notmatch 'History\s+([0-9,]+)\s+rows') {
        $failures.Add("engine panel did not show persisted row count: $engine")
    }
    if ($spark.Count -eq 0 -or ($spark | Measure-Object -Maximum).Maximum -lt 10) {
        $failures.Add("sparkline did not contain the restored history: $($spark -join ',')")
    }

    $result = [ordered]@{
        checkedAt = (Get-Date).ToString('o')
        dataRoot = $dataPath
        storeBeforeOpenRows = if ($status) { $status.store.rows } else { 0 }
        engine = $engine
        sparklinePoints = $spark
        failures = $failures
        passed = ($failures.Count -eq 0)
    }
    $result | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $outPath -Encoding UTF8
    $result | ConvertTo-Json -Depth 5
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
        $null = Stop-OwnedProcess $app
    }
    if ($null -eq $previousData) { Remove-Item Env:LOCALAPPDATA -ErrorAction SilentlyContinue } else { $env:LOCALAPPDATA = $previousData }
    if ($null -eq $previousArgs) { Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue } else { $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs }
    if ($null -eq $previousStatus) { Remove-Item Env:SYSTEM_DOCTOR_SPIKE_STATUS -ErrorAction SilentlyContinue } else { $env:SYSTEM_DOCTOR_SPIKE_STATUS = $previousStatus }
}
