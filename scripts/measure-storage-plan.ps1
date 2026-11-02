# Real-machine Storage Investigator cleanup-plan acceptance. Not shipped.
#
# Drives the shipped release dashboard through WebView2 DevTools: scans a
# folder, selects candidates, revalidates them, exports a plan, then asks the
# Rust command to validate the exported document. Read-only.

param(
    [Parameter(Mandatory = $true)][string]$Root,
    [string]$Exe = 'target/release/system-doctor.exe',
    [string]$Out = 'artifacts/storage-plan-acceptance.json',
    [int]$Port = 9236,
    [int]$TimeoutSeconds = 180,
    [int]$Count = 3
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

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$app = $null
$report = $null
$startedAt = (Get-Date).ToString('o')

try {
    $app = Start-Process -FilePath $exePath -PassThru
    if (-not (Wait-Condition 40 { $app.Refresh(); if ($app.HasExited) { return $false }; Test-DashboardWindow -ProcessId $app.Id })) {
        throw 'dashboard window did not appear'
    }
    Start-Sleep -Seconds 5

    $null = Invoke-Cdp -Action openStorage
    Start-Sleep -Milliseconds 800
    $launch = Invoke-Cdp -Action startStorage -Extra @('--root', $rootPath)
    if ($launch -ne 'started') { throw "could not start the scan: $launch" }

    $scanWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $raw = $null
    while ($scanWatch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $raw = Invoke-Cdp -Action storageRaw
        if ($null -ne $raw -and $raw.progress.state -ne 'running') { break }
        Start-Sleep -Milliseconds 500
    }
    if ($null -eq $raw -or $raw.progress.state -eq 'running') {
        throw "scan did not finish within $TimeoutSeconds s"
    }
    $result = $raw.result
    $scanSeconds = [Math]::Round($scanWatch.Elapsed.TotalSeconds, 2)

    $selectedCount = Invoke-Cdp -Action storageSelect -Extra @('--count', "$Count")
    if ($null -eq $selectedCount) { throw 'could not select candidates' }
    Start-Sleep -Seconds 1

    $before = Invoke-Cdp -Action storagePlan
    $revalidateClick = Invoke-Cdp -Action storageRevalidate
    $revalidateWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $after = $before
    while ($revalidateWatch.Elapsed.TotalSeconds -lt 90) {
        $after = Invoke-Cdp -Action storagePlan
        if ($null -ne $after -and -not $after.revalidating) { break }
        Start-Sleep -Milliseconds 500
    }

    $exportClick = Invoke-Cdp -Action storageExport
    $exportWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $planState = $after
    while ($exportWatch.Elapsed.TotalSeconds -lt 20) {
        $planState = Invoke-Cdp -Action storagePlan
        if ($null -ne $planState -and ($planState.exported -or $planState.error)) { break }
        Start-Sleep -Milliseconds 400
    }

    $planPath = $null
    $match = [regex]::Match([string]$planState.exportText, 'Written locally:\s*(.+?\.json)')
    if ($match.Success) { $planPath = $match.Groups[1].Value.Trim() }
    if (-not $planPath -or -not (Test-Path -LiteralPath $planPath)) {
        throw "export did not produce a readable plan: $($planState.exportText)"
    }

    $validation = Invoke-Cdp -Action validatePlanFile -Extra @('--plan', $planPath)
    $document = Get-Content -LiteralPath $planPath -Raw | ConvertFrom-Json
    $fileInfo = Get-Item -LiteralPath $planPath
    $documentSummary = [ordered]@{
        schemaVersion = $document.schemaVersion
        tool = $document.tool
        readOnly = $document.readOnly
        candidates = @($document.candidates).Count
        excluded = @($document.excluded).Count
        scanComplete = $document.scan.complete
        scanTermination = $document.scan.termination
        reclaimLowBytes = $document.reclaim.lowBytes
        reclaimUpperBytes = $document.reclaim.upperBytes
        reclaimConfirmedBytes = $document.reclaim.confirmedBytes
        warnings = @($document.warnings)
    }

    $report = [ordered]@{
        startedAt = $startedAt
        finishedAt = (Get-Date).ToString('o')
        root = $rootPath
        binary = [ordered]@{
            path = $exePath
            bytes = [uint64](Get-Item -LiteralPath $exePath).Length
            sha256 = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
        }
        scan = [ordered]@{
            state = $raw.progress.state
            termination = $result.termination
            complete = $result.complete
            durationMs = $result.durationMs
            observedSeconds = $scanSeconds
            files = $result.filesExamined
            directories = $result.directoriesExamined
            candidates = @($result.candidates).Count
            logicalBytes = $result.logicalBytes
            allocatedBytes = $result.allocatedBytes
            inaccessible = $result.inaccessible
            linkLimited = $result.linkTrackingLimited
            issues = @($result.issues)
        }
        selection = [ordered]@{
            requested = $Count
            actionResult = $selectedCount
            before = $before
            afterRevalidate = $after
            revalidateClick = $revalidateClick
            exportClick = $exportClick
        }
        export = [ordered]@{
            path = $planPath
            bytes = [uint64]$fileInfo.Length
            sha256 = (Get-FileHash -LiteralPath $planPath -Algorithm SHA256).Hash.ToLowerInvariant()
            document = $documentSummary
        }
        validation = $validation
        ui = $planState
    }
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

$report | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $outPath -Encoding UTF8
$report | ConvertTo-Json -Depth 8
