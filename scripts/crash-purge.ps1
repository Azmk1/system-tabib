# Phase 2E irreversible-purge acceptance. Not shipped.
#
# Build the shell with the fault hooks, then run:
#
#   npx tauri build --no-bundle --features "custom-protocol,cleanup-faults"
#   powershell -ExecutionPolicy Bypass -File scripts/crash-purge.ps1
#
# The harness uses disposable fixtures, a disposable quarantine data directory
# and a disposable fault directory. It never purges a real project, personal
# folder, or system directory. It kills the real process at deterministic pause
# points before and during deletion, restarts it, and requires the durable audit
# and filesystem to reconcile conservatively. A third uninterrupted scenario
# records the observed free-space delta for a disposable fixture purge.

param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [string]$Out = 'artifacts/p2e-purge.json',
    [int]$Port = 9247,
    [int]$TimeoutSeconds = 120
)

throw 'Permanent-purge acceptance is disabled: destructive scenarios are retained for design review only.'

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

$exePath = (Resolve-Path -LiteralPath $Exe).Path
$outPath = [System.IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
New-Item -ItemType Directory -Force -Path (Split-Path $outPath) | Out-Null
$existing = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue
if ($existing) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it before testing"
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$base = Join-Path (Get-Location) "artifacts/system-doctor-p2e-purge-$stamp"
$app = $null
$runner = $null
$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$previousData = $env:SYSTEM_DOCTOR_CLEANUP_DATA_DIR
$previousFault = $env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$results = @()

function New-Fixture {
    param([string]$Name, [int]$Files = 200, [int]$Bytes = 4096)
    $root = Join-Path $base "$Name-fixture"
    $project = Join-Path $root 'project'
    $target = Join-Path $project 'target'
    $debug = Join-Path $target 'debug'
    New-Item -ItemType Directory -Force -Path $debug | Out-Null
    Set-Content -LiteralPath (Join-Path $project 'Cargo.toml') -Value "[package]`nname = `"$Name`"`n" -Encoding UTF8
    $payload = New-Object byte[] $Bytes
    for ($index = 0; $index -lt $Files; $index++) {
        [System.IO.File]::WriteAllBytes((Join-Path $debug "chunk-$index.bin"), $payload)
    }
    return [ordered]@{ root = $root; target = $target }
}

function Invoke-Cdp {
    param([string]$Action, [string[]]$Extra = @())
    $arguments = @('scripts/spike-cdp.mjs', '--port', "$Port", '--action', $Action) + $Extra
    $raw = & node @arguments 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $raw) { return $null }
    $text = ($raw | Out-String).Trim()
    try { return ($text | ConvertFrom-Json) } catch { return $text }
}

function Start-App {
    param([string]$DataDir, [string]$FaultDir = '')
    $env:SYSTEM_DOCTOR_CLEANUP_DATA_DIR = $DataDir
    if ($FaultDir) {
        $env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR = $FaultDir
    } else {
        Remove-Item Env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR -ErrorAction SilentlyContinue
    }
    New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
    $stderrPath = Join-Path $DataDir 'app-stderr.log'
    $stdoutPath = Join-Path $DataDir 'app-stdout.log'
    $script:app = Start-Process -FilePath $exePath -PassThru -RedirectStandardError $stderrPath -RedirectStandardOutput $stdoutPath
    if (-not (Wait-Condition 40 { $script:app.Refresh(); if ($script:app.HasExited) { return $false }; Test-DashboardWindow -ProcessId $script:app.Id })) {
        throw 'dashboard window did not appear'
    }
    Start-Sleep -Seconds 2
    $null = Invoke-Cdp -Action openStorage
    Start-Sleep -Milliseconds 500
}

function Stop-AppHard {
    if ($null -eq $script:app) { return }
    $script:app.Refresh()
    if (-not $script:app.HasExited) {
        Stop-Process -Id $script:app.Id -Force -ErrorAction SilentlyContinue
    }
    $null = Wait-Condition 20 { -not (Get-Process -Id $script:app.Id -ErrorAction SilentlyContinue) }
    if (Get-Process -Id $script:app.Id -ErrorAction SilentlyContinue) {
        throw "system-doctor host $($script:app.Id) survived the forced kill"
    }
    $script:app = $null
    Start-Sleep -Milliseconds 800
}

function Stop-Runner {
    if ($null -eq $script:runner) { return }
    $script:runner.Refresh()
    if (-not $script:runner.HasExited) {
        Stop-Process -Id $script:runner.Id -Force -ErrorAction SilentlyContinue
    }
    $script:runner = $null
}

function Open-Operation {
    param([string]$Root, [string]$TargetRelative)
    $launch = Invoke-Cdp -Action startStorage -Extra @('--root', $Root)
    if ($launch -ne 'started') { throw "could not start the fixture scan: $launch" }
    $scan = $null
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $scan = Invoke-Cdp -Action storageRaw
        if ($null -ne $scan -and $scan.progress.state -ne 'running') { break }
        Start-Sleep -Milliseconds 250
    }
    if ($null -eq $scan -or $scan.progress.state -eq 'running') { throw 'fixture scan did not finish' }
    $candidateReady = $false
    for ($index = 0; $index -lt 50; $index++) {
        $status = Invoke-Cdp -Action storageStatus
        if ($null -ne $status -and $status.candidateCount -ge 1) { $candidateReady = $true; break }
        Start-Sleep -Milliseconds 200
    }
    if (-not $candidateReady) { throw "fixture candidate did not render (scan root $Root)" }
    $null = Invoke-Cdp -Action storageSelect -Extra @('--count', '1')
    $ready = $false
    for ($index = 0; $index -lt 50; $index++) {
        $status = Invoke-Cdp -Action storageStatus
        if ($null -ne $status -and $status.selectedCount -eq 1) { $ready = $true; break }
        Start-Sleep -Milliseconds 200
    }
    if (-not $ready) { throw 'fixture candidate was not selected' }
    if ((Invoke-Cdp -Action cleanupPrepare) -ne 'clicked') { throw 'cleanup preview was not issued' }
    $preview = $null
    for ($index = 0; $index -lt 50; $index++) {
        $preview = Invoke-Cdp -Action cleanupState
        if ($preview -and $preview.preview) { break }
        Start-Sleep -Milliseconds 200
    }
    if ($null -eq $preview -or -not $preview.preview) { throw "cleanup preview failed: $($preview.error)" }
    if ((Invoke-Cdp -Action cleanupConsent) -ne 'checked') { throw 'consent could not be checked' }
    if ((Invoke-Cdp -Action cleanupExecute) -ne 'clicked') { throw 'execute could not be clicked' }
}

function Wait-OperationTerminal {
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $raw = Invoke-Cdp -Action cleanupRaw
        if ($null -ne $raw -and $null -eq $raw.active) {
            $operations = @($raw.operations)
            if ($operations.Count -gt 0 -and $operations[-1].state -ne 'running') { return $operations[-1] }
        }
        Start-Sleep -Milliseconds 250
    }
    throw 'cleanup operation did not reach a terminal state'
}

function Wait-Marker {
    param([string]$FaultDir, [string]$Stage)
    $marker = Join-Path $FaultDir "$Stage.ready"
    if (-not (Wait-Condition $TimeoutSeconds { Test-Path -LiteralPath $marker })) {
        throw "fault marker $Stage.ready did not appear"
    }
    return (Get-Content -LiteralPath $marker -Raw).Trim()
}

function Start-PurgeRunner {
    param([string]$PreviewId, [string]$Token)
    $arguments = @(
        'scripts/spike-cdp.mjs', '--port', "$Port", '--action', 'purgeExecuteRaw',
        '--preview', $PreviewId, '--token', $Token
    )
    return Start-Process -FilePath 'node' -ArgumentList $arguments -PassThru -NoNewWindow
}

function Wait-PurgeTerminal {
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $raw = Invoke-Cdp -Action purgeRaw
        if ($null -ne $raw -and $null -eq $raw.active) {
            $attempts = @($raw.attempts)
            if ($attempts.Count -gt 0 -and $attempts[-1].state -notin @('pending', 'running')) {
                return $attempts[-1]
            }
        }
        Start-Sleep -Milliseconds 250
    }
    throw 'purge did not reach a terminal state'
}

function Read-PurgeRaw {
    for ($index = 0; $index -lt 40; $index++) {
        $raw = Invoke-Cdp -Action purgeRaw
        if ($null -ne $raw) { return $raw }
        Start-Sleep -Milliseconds 250
    }
    throw 'purge status was not readable after restart'
}

function Get-CapturedItem {
    $inventory = Invoke-Cdp -Action quarantineInventory
    if ($null -eq $inventory) { throw 'quarantine inventory was unavailable' }
    $item = @($inventory.items | Where-Object { $_.status -eq 'captured' })[0]
    if ($null -eq $item) { throw 'no captured quarantine item was found' }
    return $item
}

function Get-InventoryPurge {
    param([string]$OperationId, [string]$Path)
    $inventory = Invoke-Cdp -Action quarantineInventory
    $item = @($inventory.items | Where-Object { $_.operationId -eq $OperationId -and $_.path -eq $Path })[0]
    if ($null -eq $item) { return $null }
    return $item.purge
}

function Invoke-PurgeScenario {
    param([string]$Name, [string]$KillStage = '', [int]$Files = 200, [int]$Bytes = 4096)

    $fixture = New-Fixture -Name $Name -Files $Files -Bytes $Bytes
    $data = Join-Path $base "data-$Name"
    $fault = Join-Path $base "fault-$Name"

    Start-App -DataDir $data
    Open-Operation -Root $fixture.root -TargetRelative 'project\target'
    $operation = Wait-OperationTerminal
    $item = Get-CapturedItem
    $quarantine = $item.quarantinePath
    Stop-AppHard

    Start-App -DataDir $data -FaultDir $fault
    $preview = Invoke-Cdp -Action purgePreviewFromInventory
    if ($null -eq $preview -or $preview.items.Count -lt 1) {
        throw "purge preview did not issue for $Name (preview=$($preview | ConvertTo-Json -Compress))"
    }
    if ($preview.consentStatement -notlike 'I understand these selected quarantine entries*') {
        throw 'purge preview did not carry the exact consent statement'
    }

    if ($KillStage) {
        $script:runner = Start-PurgeRunner -PreviewId $preview.previewId -Token $preview.authorizationToken
        $markerPath = Wait-Marker -FaultDir $fault -Stage $KillStage
        Stop-AppHard
        Stop-Runner
        Start-App -DataDir $data
        $raw = Read-PurgeRaw
        $attempts = @($raw.attempts)
        if ($attempts.Count -ne 1) { throw "$Name expected exactly one durable attempt, saw $($attempts.Count)" }
        $attempt = $attempts[0]
        $restore = Invoke-Cdp -Action cleanupRestoreRaw -Extra @('--operation', $operation.id, '--path', 'project\target')
        $purgeState = Get-InventoryPurge -OperationId $operation.id -Path 'project\target'
        $remaining = @(Get-ChildItem -LiteralPath $quarantine -Recurse -File -ErrorAction SilentlyContinue).Count
        $record = [ordered]@{
            scenario = $Name
            killStage = $KillStage
            killedAt = $markerPath
            attemptState = $attempt.state
            itemOutcome = $attempt.items[0].outcome
            verification = $attempt.items[0].verification
            note = $attempt.note
            quarantineExists = (Test-Path -LiteralPath $quarantine)
            filesRemaining = $remaining
            originalExists = (Test-Path -LiteralPath $fixture.target)
            inventoryPurgeOutcome = if ($purgeState) { $purgeState.outcome } else { $null }
            restoreRejected = ($null -eq $restore)
            auditFilePresent = (Test-Path -LiteralPath (Join-Path $data 'purge-audit.json'))
        }
        if ($record.attemptState -ne 'interrupted') { throw "$Name did not reconcile as interrupted: $($record.attemptState)" }
        if ($record.itemOutcome -ne 'uncertain') { throw "$Name did not keep the item uncertain: $($record.itemOutcome)" }
        if (-not $record.quarantineExists) { throw "$Name lost the quarantine evidence" }
        if (-not $record.inventoryPurgeOutcome -or $record.inventoryPurgeOutcome -ne 'uncertain') {
            throw "$Name did not expose the uncertain purge state in inventory: $($record.inventoryPurgeOutcome)"
        }
        if (-not $record.restoreRejected) { throw "$Name allowed a restore after an interrupted purge" }
        if (-not $record.auditFilePresent) { throw "$Name has no durable purge audit" }
        if ($KillStage -eq 'before-purge' -and $remaining -ne $Files) {
            throw "$Name deleted files before the first item crossed the gate ($remaining of $Files remain)"
        }
        if ($KillStage -eq 'purge-mid' -and $remaining -ge $Files) {
            throw "$Name did not delete anything before the mid-purge kill"
        }
        return $record
    }

    $script:runner = Start-PurgeRunner -PreviewId $preview.previewId -Token $preview.authorizationToken
    $attempt = Wait-PurgeTerminal
    Stop-Runner
    $purgeState = Get-InventoryPurge -OperationId $operation.id -Path 'project\target'
    $record = [ordered]@{
        scenario = $Name
        killStage = ''
        attemptState = $attempt.state
        itemOutcome = $attempt.items[0].outcome
        removedFiles = $attempt.items[0].removedFiles
        logicalBytesRemoved = $attempt.items[0].removedLogicalBytes
        beforeAvailableBytes = $attempt.beforeAvailableBytes
        afterAvailableBytes = $attempt.afterAvailableBytes
        observedReclaimedBytes = $attempt.observedReclaimedBytes
        quarantineExists = (Test-Path -LiteralPath $quarantine)
        originalExists = (Test-Path -LiteralPath $fixture.target)
        inventoryPurgeOutcome = if ($purgeState) { $purgeState.outcome } else { $null }
        auditFilePresent = (Test-Path -LiteralPath (Join-Path $data 'purge-audit.json'))
    }
    if ($record.attemptState -ne 'completed') { throw "$Name did not complete: $($record.attemptState)" }
    if ($record.itemOutcome -ne 'purged') { throw "$Name did not purge the item: $($record.itemOutcome)" }
    if ($record.quarantineExists) { throw "$Name left the quarantine entry behind" }
    if ($record.removedFiles -ne $Files) { throw "$Name removed $($record.removedFiles) of $Files files" }
    if ($record.originalExists) { throw "$Name touched the original project path" }
    if ($null -eq $record.observedReclaimedBytes) { throw "$Name did not record a measured free-space delta" }
    if (-not $record.auditFilePresent) { throw "$Name has no durable purge audit" }
    return $record
}

try {
    $results += Invoke-PurgeScenario -Name 'kill-before' -KillStage 'before-purge' -Files 200 -Bytes 4096
    $results += Invoke-PurgeScenario -Name 'kill-mid' -KillStage 'purge-mid' -Files 200 -Bytes 4096
    $results += Invoke-PurgeScenario -Name 'reclaim' -Files 200 -Bytes 32768

    $payload = [ordered]@{
        generatedAt = (Get-Date).ToString('o')
        exe = $exePath
        port = $Port
        fixtureBase = $base
        results = $results
        passed = $true
    }
    $payload | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $outPath -Encoding UTF8
    Write-Output "PASS: $outPath"
} catch {
    $payload = [ordered]@{
        generatedAt = (Get-Date).ToString('o')
        exe = $exePath
        port = $Port
        fixtureBase = $base
        results = $results
        passed = $false
        error = $_.Exception.Message
    }
    $payload | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $outPath -Encoding UTF8
    throw
} finally {
    Stop-Runner
    if ($null -ne $app) { Stop-AppHard }
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    if ($null -eq $previousData) { Remove-Item Env:SYSTEM_DOCTOR_CLEANUP_DATA_DIR -ErrorAction SilentlyContinue } else { $env:SYSTEM_DOCTOR_CLEANUP_DATA_DIR = $previousData }
    if ($null -eq $previousFault) { Remove-Item Env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR -ErrorAction SilentlyContinue } else { $env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR = $previousFault }
}
