# Phase 2D real process-kill recovery acceptance. Not shipped.
#
# Build the shell with the `cleanup-faults` feature, then run:
#
#   npx tauri build --no-bundle --features "custom-protocol,cleanup-faults"
#   powershell -ExecutionPolicy Bypass -File scripts/crash-cleanup.ps1
#
# The harness uses disposable fixtures and a disposable cleanup data directory.
# It kills the real process at deterministic pause points around quarantine and
# restore, restarts, reconciles, and verifies what the UI and journal report.
# No real project, download, or personal folder is touched.

param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [string]$Out = 'artifacts/p2d-crash-recovery.json',
    [int]$Port = 9246,
    [int]$TimeoutSeconds = 90
)

throw 'Crash acceptance is disabled until fixture isolation and process ownership are verified.'

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

. (Join-Path $PSScriptRoot 'acceptance-lib.ps1')

$run = New-AcceptanceRun -Name 'crash-cleanup'

$exePath = (Resolve-Path -LiteralPath $Exe).Path
$outPath = [System.IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
New-Item -ItemType Directory -Force -Path (Split-Path $outPath) | Out-Null
$existing = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue
if ($existing) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it before testing"
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$base = New-FixtureDirectory -Parent $run.Path -Name 'crash'
$payload = New-Object byte[] 4096
$app = $null
$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$previousData = $env:SYSTEM_DOCTOR_CLEANUP_DATA_DIR
$previousFault = $env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$results = @()

function New-Fixture {
    param([string]$Name)
    $root = New-FixtureDirectory -Parent $base -Name "$Name-fixture"
    $project = New-FixtureDirectory -Parent $root -Name 'project'
    $target = New-FixtureDirectory -Parent $project -Name 'target'
    $debug = New-FixtureDirectory -Parent $target -Name 'debug'
    Set-Content -LiteralPath (Join-Path $project 'Cargo.toml') -Value "[package]`nname = `"$Name`"`n" -Encoding UTF8
    for ($index = 0; $index -lt 200; $index++) {
        [System.IO.File]::WriteAllBytes((Join-Path $debug "chunk-$index.bin"), $payload)
    }
    return [ordered]@{ root = $root; operationRoot = (Join-Path $root 'project'); target = $target }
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
    $null = New-FixtureDirectory -Parent $run.Path -Name (Split-Path -Leaf $DataDir)
    $stderrPath = Join-Path $DataDir 'app-stderr.log'
    $stdoutPath = Join-Path $DataDir 'app-stdout.log'
    $script:app = Start-OwnedApp -Exe $exePath -DataDir $DataDir -WebViewDir $run.WebView -StderrPath $stderrPath -StdoutPath $stdoutPath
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
    $null = Stop-OwnedProcess $script:app
    $null = Wait-Condition 20 { -not (Get-Process -Id $script:app.Id -ErrorAction SilentlyContinue) }
    Start-Sleep -Milliseconds 800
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
    if (-not $preview.executeDisabled) { throw 'execute was enabled before consent' }
    if ((Invoke-Cdp -Action cleanupConsent) -ne 'checked') { throw 'consent could not be checked' }
    if ((Invoke-Cdp -Action cleanupExecute) -ne 'clicked') { throw 'execute could not be clicked' }
    return $scan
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
    throw 'operation did not reach a terminal state'
}

function Wait-Marker {
    param([string]$FaultDir, [string]$Stage)
    $marker = Join-Path $FaultDir "$Stage.ready"
    if (-not (Wait-Condition $TimeoutSeconds { Test-Path -LiteralPath $marker })) {
        throw "fault marker $Stage.ready did not appear"
    }
    return (Get-Content -LiteralPath $marker -Raw).Trim()
}

function Start-RestoreRaw {
    param([string]$OperationId, [string]$Path)
    $arguments = @('scripts/spike-cdp.mjs', '--port', "$Port", '--action', 'cleanupRestoreRaw', '--operation', $OperationId, '--path', $Path)
    return Start-Process -FilePath 'node' -ArgumentList $arguments -PassThru -NoNewWindow
}

function Read-JournalEvidence {
    param([string]$OperationId, [string]$Path)
    $raw = Invoke-Cdp -Action cleanupRaw
    $operation = @($raw.operations | Where-Object { $_.id -eq $OperationId })[0]
    if ($null -eq $operation) { throw "operation $OperationId disappeared after restart" }
    $target = @($operation.targets | Where-Object { $_.path -eq $Path })[0]
    if ($null -eq $target) { throw "target $Path disappeared after restart" }
    $inventory = Invoke-Cdp -Action quarantineInventory
    $item = @($inventory.items | Where-Object { $_.operationId -eq $OperationId -and $_.path -eq $Path })[0]
    $ui = Invoke-Cdp -Action cleanupState
    return [ordered]@{
        available = $raw.available
        detail = $raw.detail
        uiError = if ($ui) { $ui.error } else { $null }
        operationState = $operation.state
        targetOutcome = $target.outcome
        targetNote = $target.note
        quarantinePath = $target.quarantinePath
        inventoryStatus = if ($item) { $item.status } else { $null }
        inventoryCanRestore = if ($item) { $item.canRestore } else { $false }
        inventoryDetail = if ($item) { $item.detail } else { $null }
    }
}

try {
    # A. Kill after the journal says Moving but before the handle-based rename.
    $moveBefore = New-Fixture -Name 'move-before'
    $dataBefore = Join-Path $base 'data-move-before'
    $faultBefore = Join-Path $base 'fault-move-before'
    Start-App -DataDir $dataBefore -FaultDir $faultBefore
    $null = Open-Operation -Root $moveBefore.root -TargetRelative 'project\target'
    $null = Wait-Marker -FaultDir $faultBefore -Stage 'before-move'
    Stop-AppHard
    Start-App -DataDir $dataBefore
    Start-Sleep -Seconds 2
    $rawBefore = Invoke-Cdp -Action cleanupRaw
    $operationBefore = @($rawBefore.operations)[-1]
    $recordBefore = Read-JournalEvidence -OperationId $operationBefore.id -Path 'project\target'
    $quarantineBefore = Join-Path $dataBefore 'quarantine'
    $results += [ordered]@{
        scenario = 'kill before quarantine rename'
        operationId = $operationBefore.id
        journal = $recordBefore
        originalExists = Test-Path -LiteralPath $moveBefore.target
        quarantineEntries = @(Get-ChildItem -LiteralPath $quarantineBefore -ErrorAction SilentlyContinue).Count
        noSilentRetry = ($recordBefore.targetOutcome -eq 'failed' -and (Test-Path -LiteralPath $moveBefore.target))
    }
    if ($recordBefore.targetOutcome -ne 'failed' -or -not (Test-Path -LiteralPath $moveBefore.target)) {
        throw 'before-move crash did not reconcile to a failed target with the original intact'
    }
    $null = Invoke-Cdp -Action quit
    Stop-AppHard

    # B. Kill after the rename and quarantine identity verification, before the
    # completion record is written.
    $moveAfter = New-Fixture -Name 'move-after'
    $dataAfter = Join-Path $base 'data-move-after'
    $faultAfter = Join-Path $base 'fault-move-after'
    Start-App -DataDir $dataAfter -FaultDir $faultAfter
    $null = Open-Operation -Root $moveAfter.root -TargetRelative 'project\target'
    $null = Wait-Marker -FaultDir $faultAfter -Stage 'before-move'
    Set-Content -LiteralPath (Join-Path $faultAfter 'continue') -Value 'go'
    $markerPath = Wait-Marker -FaultDir $faultAfter -Stage 'after-move'
    Stop-AppHard
    Start-App -DataDir $dataAfter
    Start-Sleep -Seconds 2
    $rawAfter = Invoke-Cdp -Action cleanupRaw
    $operationAfter = @($rawAfter.operations)[-1]
    $recordAfter = Read-JournalEvidence -OperationId $operationAfter.id -Path 'project\target'
    $quarantineExists = Test-Path -LiteralPath $markerPath
    $results += [ordered]@{
        scenario = 'kill after quarantine rename'
        operationId = $operationAfter.id
        journal = $recordAfter
        originalExists = Test-Path -LiteralPath $moveAfter.target
        quarantineExists = $quarantineExists
        recoveredMoved = ($recordAfter.targetOutcome -eq 'moved' -and $recordAfter.inventoryStatus -eq 'captured')
    }
    if ($recordAfter.targetOutcome -ne 'moved' -or $recordAfter.inventoryStatus -ne 'captured' -or -not $quarantineExists) {
        throw 'after-move crash did not recover the captured entry from its verified identity'
    }
    if (Test-Path -LiteralPath $moveAfter.target) { throw 'after-move crash left the original path present' }
    $restore = Invoke-Cdp -Action cleanupRestoreRaw -Extra @('--operation', $operationAfter.id, '--path', 'project\target')
    if ($null -eq $restore) { throw 'restore after move-crash did not answer' }
    $afterRestore = Read-JournalEvidence -OperationId $operationAfter.id -Path 'project\target'
    if (-not (Test-Path -LiteralPath $moveAfter.target) -or $afterRestore.inventoryStatus -ne 'restored') {
        throw "restore after move-crash did not restore the original (status=$($afterRestore.inventoryStatus) detail=$($afterRestore.detail) ui=$($afterRestore.uiError))"
    }
    $results[-1].restoreAfterRecovery = [ordered]@{
        originalExists = $true
        quarantineExists = Test-Path -LiteralPath $markerPath
        inventoryStatus = $afterRestore.inventoryStatus
    }
    $null = Invoke-Cdp -Action quit
    Stop-AppHard

    # C. Kill while restore holds the pre-rename fault. The quarantine entry
    # must remain intact and a second explicit restore must be possible.
    $restoreBefore = New-Fixture -Name 'restore-before'
    $dataRestoreBefore = Join-Path $base 'data-restore-before'
    $faultRestoreBefore = Join-Path $base 'fault-restore-before'
    Start-App -DataDir $dataRestoreBefore
    $null = Open-Operation -Root $restoreBefore.root -TargetRelative 'project\target'
    $moved = Wait-OperationTerminal
    if ($moved.state -ne 'completed') { throw "setup move ended as $($moved.state)" }
    Remove-Item Env:SYSTEM_DOCTOR_CLEANUP_FAULT_DIR -ErrorAction SilentlyContinue
    Stop-AppHard
    Start-App -DataDir $dataRestoreBefore -FaultDir $faultRestoreBefore
    $null = Start-RestoreRaw -OperationId $moved.id -Path 'project\target'
    $null = Wait-Marker -FaultDir $faultRestoreBefore -Stage 'before-restore'
    Stop-AppHard
    Start-App -DataDir $dataRestoreBefore
    Start-Sleep -Seconds 2
    $recordRestoreBefore = Read-JournalEvidence -OperationId $moved.id -Path 'project\target'
    $results += [ordered]@{
        scenario = 'kill before restore rename'
        operationId = $moved.id
        journal = $recordRestoreBefore
        originalExists = Test-Path -LiteralPath $restoreBefore.target
        quarantineExists = Test-Path -LiteralPath $moved.targets[0].quarantinePath
        retryPossible = $recordRestoreBefore.inventoryCanRestore
    }
    if (Test-Path -LiteralPath $restoreBefore.target) { throw 'before-restore crash unexpectedly wrote the original path' }
    if (-not (Test-Path -LiteralPath $moved.targets[0].quarantinePath)) { throw 'before-restore crash lost the quarantine entry' }
    if (-not $recordRestoreBefore.inventoryCanRestore) { throw 'before-restore crash did not offer a confirmed retry' }
    $retry = Invoke-Cdp -Action cleanupRestoreRaw -Extra @('--operation', $moved.id, '--path', 'project\target')
    if ($null -eq $retry -or -not (Test-Path -LiteralPath $restoreBefore.target)) {
        throw 'explicit retry after before-restore crash did not restore the original'
    }
    $results[-1].retry = [ordered]@{
        originalExists = Test-Path -LiteralPath $restoreBefore.target
        quarantineExists = Test-Path -LiteralPath $moved.targets[0].quarantinePath
        inventoryAfter = (Read-JournalEvidence -OperationId $moved.id -Path 'project\target').inventoryStatus
    }
    $null = Invoke-Cdp -Action quit
    Stop-AppHard

    # D. Kill after the restore rename but before the journal outcome. The
    # original identity must be checked; a recreated path is not accepted.
    $restoreAfter = New-Fixture -Name 'restore-after'
    $dataRestoreAfter = Join-Path $base 'data-restore-after'
    $faultRestoreAfter = Join-Path $base 'fault-restore-after'
    Start-App -DataDir $dataRestoreAfter
    $null = Open-Operation -Root $restoreAfter.root -TargetRelative 'project\target'
    $movedAfter = Wait-OperationTerminal
    if ($movedAfter.state -ne 'completed') { throw "setup move ended as $($movedAfter.state)" }
    Stop-AppHard
    Start-App -DataDir $dataRestoreAfter -FaultDir $faultRestoreAfter
    $null = Start-RestoreRaw -OperationId $movedAfter.id -Path 'project\target'
    $null = Wait-Marker -FaultDir $faultRestoreAfter -Stage 'before-restore'
    Set-Content -LiteralPath (Join-Path $faultRestoreAfter 'continue') -Value 'go'
    $null = Wait-Marker -FaultDir $faultRestoreAfter -Stage 'after-restore'
    Stop-AppHard
    Start-App -DataDir $dataRestoreAfter
    Start-Sleep -Seconds 2
    $recordRestoreAfter = Read-JournalEvidence -OperationId $movedAfter.id -Path 'project\target'
    $results += [ordered]@{
        scenario = 'kill after restore rename'
        operationId = $movedAfter.id
        journal = $recordRestoreAfter
        originalExists = Test-Path -LiteralPath $restoreAfter.target
        quarantineExists = Test-Path -LiteralPath $movedAfter.targets[0].quarantinePath
        recoveredRestored = ($recordRestoreAfter.inventoryStatus -eq 'restored')
    }
    if (-not (Test-Path -LiteralPath $restoreAfter.target)) { throw 'after-restore crash lost the original path' }
    if ($recordRestoreAfter.inventoryStatus -ne 'restored') {
        throw "after-restore crash did not verify the restored original identity (got $($recordRestoreAfter.inventoryStatus))"
    }
    if (Test-Path -LiteralPath $movedAfter.targets[0].quarantinePath) { throw 'after-restore crash left a quarantine duplicate' }
    $null = Invoke-Cdp -Action quit
    Stop-AppHard

    $journalPath = Join-Path $dataAfter 'cleanup-journal.json'
    $report = [ordered]@{
        startedAt = $stamp
        finishedAt = (Get-Date).ToString('o')
        binary = [ordered]@{
            path = $exePath
            bytes = [uint64](Get-Item -LiteralPath $exePath).Length
            sha256 = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
        }
        base = $base
        results = $results
        checks = [ordered]@{
            beforeMoveNoSilentRetry = $results[0].noSilentRetry
            afterMoveRecoveredByIdentity = $results[1].recoveredMoved
            beforeRestoreKeptEntryAndRetried = $results[2].retryPossible -and $results[2].retry.originalExists
            afterRestoreVerifiedByIdentity = $results[3].recoveredRestored
            auditJournalPresent = Test-Path -LiteralPath $journalPath
        }
    }
}
finally {
    if ($null -ne $app) {
        $app.Refresh()
        if (-not $app.HasExited) {
            try { $null = Invoke-Cdp -Action quit; $null = Wait-Condition 10 { $app.HasExited } } catch { }
        }
    }
    Stop-AppHard
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
    foreach ($name in @('SYSTEM_DOCTOR_CLEANUP_DATA_DIR', 'SYSTEM_DOCTOR_CLEANUP_FAULT_DIR')) {
        $previous = if ($name -eq 'SYSTEM_DOCTOR_CLEANUP_DATA_DIR') { $previousData } else { $previousFault }
        if ($null -eq $previous) {
            Remove-Item "Env:$name" -ErrorAction SilentlyContinue
        } else {
            Set-Item "Env:$name" $previous
        }
    }
}

$report | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $outPath -Encoding UTF8
$report | ConvertTo-Json -Depth 8
