# Phase 2C controlled cleanup acceptance. Not shipped.
#
# Creates disposable fixtures under C:\temp, drives the shipped release binary
# through WebView2 DevTools, selects candidates, prepares a fresh preview,
# consents, moves the targets to quarantine, restores every moved target, and
# records the UI / audit evidence. No real project, download or personal folder
# is used.

param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [string]$Out = 'artifacts/cleanup-acceptance.json',
    [int]$Port = 9242,
    [int]$TimeoutSeconds = 90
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
$base = "C:\temp\system-doctor-p2c-acceptance-$stamp"
$root = Join-Path $base 'fixture'
New-Item -ItemType Directory -Force -Path $root | Out-Null
$payload = New-Object byte[] 8192

function New-RustProject {
    param([string]$Name, [bool]$WithManifest = $true, [int]$Files = 400)
    $project = Join-Path $root $Name
    $target = Join-Path $project 'target'
    $debug = Join-Path $target 'debug'
    New-Item -ItemType Directory -Force -Path $debug | Out-Null
    if ($WithManifest) {
        Set-Content -LiteralPath (Join-Path $project 'Cargo.toml') -Value "[package]`nname = `"$Name`"`n" -Encoding UTF8
    }
    for ($index = 0; $index -lt $Files; $index++) {
        [System.IO.File]::WriteAllBytes((Join-Path $debug "chunk-$index.bin"), $payload)
    }
    return $target
}

function New-NodeProject {
    param([string]$Name, [int]$Files = 400)
    $project = Join-Path $root $Name
    $modules = Join-Path $project 'node_modules'
    $package = Join-Path $modules 'fixture-package'
    New-Item -ItemType Directory -Force -Path $package | Out-Null
    Set-Content -LiteralPath (Join-Path $project 'package.json') -Value "{`"name`":`"$Name`"}`n" -Encoding UTF8
    for ($index = 0; $index -lt $Files; $index++) {
        [System.IO.File]::WriteAllBytes((Join-Path $package "chunk-$index.bin"), $payload)
    }
    return $modules
}

$rustTarget = New-RustProject -Name 'rust-project'
$nodeModules = New-NodeProject -Name 'web-project'
$secondRust = New-RustProject -Name 'rust-second'
$personalTarget = New-RustProject -Name 'personal' -WithManifest $false -Files 200

function Invoke-Cdp {
    param([string]$Action, [string[]]$Extra = @())
    $arguments = @('scripts/spike-cdp.mjs', '--port', "$Port", '--action', $Action) + $Extra
    $raw = & node @arguments 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $raw) { return $null }
    $text = ($raw | Out-String).Trim()
    try { return ($text | ConvertFrom-Json) } catch { return $text }
}

function Get-Tree {
    $values = @()
    $hostProcess = Get-Process -Id $app.Id -ErrorAction SilentlyContinue
    if ($hostProcess) { $values += $hostProcess }
    foreach ($webviewId in @(Get-AppWebViewProcessIds)) {
        $webview = Get-Process -Id $webviewId -ErrorAction SilentlyContinue
        if ($webview) { $values += $webview }
    }
    $private = 0.0
    $working = 0.0
    $cpu = 0.0
    foreach ($process in $values) {
        $private += [double]$process.PrivateMemorySize64
        $working += [double]$process.WorkingSet64
        try { $cpu += [double]$process.TotalProcessorTime.TotalSeconds } catch { }
    }
    return [ordered]@{
        privateMb = [Math]::Round($private / 1MB, 2)
        workingSetMb = [Math]::Round($working / 1MB, 2)
        cpuSeconds = [Math]::Round($cpu, 3)
        processes = $values.Count
        webviews = @(Get-AppWebViewProcessIds).Count
    }
}

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"
$app = $null
$report = $null
$startedAt = (Get-Date).ToString('o')
$samples = @()

try {
    $app = Start-Process -FilePath $exePath -PassThru
    if (-not (Wait-Condition 40 { $app.Refresh(); if ($app.HasExited) { return $false }; Test-DashboardWindow -ProcessId $app.Id })) {
        throw 'dashboard window did not appear'
    }
    Start-Sleep -Seconds 5

    $null = Invoke-Cdp -Action openStorage
    Start-Sleep -Milliseconds 600
    $launch = Invoke-Cdp -Action startStorage -Extra @('--root', $root)
    if ($launch -ne 'started') { throw "could not start the scan: $launch" }

    $scanWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $scanRaw = $null
    while ($scanWatch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $scanRaw = Invoke-Cdp -Action storageRaw
        if ($null -ne $scanRaw -and $scanRaw.progress.state -ne 'running') { break }
        Start-Sleep -Milliseconds 300
    }
    if ($null -eq $scanRaw -or $scanRaw.progress.state -eq 'running') {
        throw "scan did not finish within $TimeoutSeconds s"
    }
    $scanResult = $scanRaw.result
    $scanSeconds = [Math]::Round($scanWatch.Elapsed.TotalSeconds, 2)
    if ($scanResult.candidates.Count -lt 3) {
        throw "fixture produced only $($scanResult.candidates.Count) candidate(s)"
    }

    $statusForSelect = $null
    for ($index = 0; $index -lt 50; $index++) {
        $statusForSelect = Invoke-Cdp -Action storageStatus
        if ($null -ne $statusForSelect -and $statusForSelect.candidateCount -ge 3) { break }
        Start-Sleep -Milliseconds 200
    }
    if ($null -eq $statusForSelect -or $statusForSelect.candidateCount -lt 3) {
        throw 'candidate controls did not render'
    }

    $selectCount = [Math]::Min(4, $scanResult.candidates.Count)
    $selected = Invoke-Cdp -Action storageSelect -Extra @('--count', "$selectCount")
    if ($null -eq $selected) { throw 'could not select candidates' }
    $selectionReady = $false
    for ($index = 0; $index -lt 50; $index++) {
        $statusForSelect = Invoke-Cdp -Action storageStatus
        if ($null -ne $statusForSelect -and $statusForSelect.selectedCount -eq $selectCount) {
            $selectionReady = $true
            break
        }
        Start-Sleep -Milliseconds 200
    }
    if (-not $selectionReady) {
        throw "selection did not reach $selectCount (saw $($statusForSelect.selectedCount))"
    }
    Start-Sleep -Milliseconds 500

    $treeBefore = Get-Tree
    $samples += $treeBefore
    $previewWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $prepare = Invoke-Cdp -Action cleanupPrepare
    if ($prepare -notin @('clicked', 'disabled')) { throw "cleanup prepare returned $prepare" }
    if ($prepare -eq 'disabled') { throw 'cleanup prepare was disabled' }

    $previewState = $null
    while ($previewWatch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $previewState = Invoke-Cdp -Action cleanupState
        $samples += Get-Tree
        if ($null -ne $previewState -and ($previewState.preview -or $previewState.error)) { break }
        Start-Sleep -Milliseconds 200
    }
    $previewSeconds = [Math]::Round($previewWatch.Elapsed.TotalSeconds, 2)
    if ($null -eq $previewState -or -not $previewState.preview) {
        throw "cleanup preview did not appear: $($previewState.error)"
    }
    if (-not $previewState.executeDisabled) {
        throw 'execute control was enabled before consent'
    }
    $consent = Invoke-Cdp -Action cleanupConsent
    if ($consent -ne 'checked') { throw "could not consent: $consent" }
    Start-Sleep -Milliseconds 250
    $afterConsent = Invoke-Cdp -Action cleanupState
    if ($afterConsent.executeDisabled) { throw 'execute control stayed disabled after consent' }

    $executeWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $executeClick = Invoke-Cdp -Action cleanupExecute
    if ($executeClick -ne 'clicked') { throw "cleanup execute returned $executeClick" }

    $cleanupRaw = $null
    while ($executeWatch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $cleanupRaw = Invoke-Cdp -Action cleanupRaw
        $samples += Get-Tree
        if ($null -ne $cleanupRaw -and $null -eq $cleanupRaw.active) {
            $operations = @($cleanupRaw.operations)
            if ($operations.Count -gt 0 -and $operations[-1].state -ne 'running') { break }
        }
        Start-Sleep -Milliseconds 200
    }
    $executeSeconds = [Math]::Round($executeWatch.Elapsed.TotalSeconds, 2)
    if ($null -eq $cleanupRaw -or $null -ne $cleanupRaw.active) {
        throw 'cleanup did not reach a terminal state'
    }
    $operations = @($cleanupRaw.operations)
    $operation = $operations[-1]
    if ($operation.state -notin @('completed', 'partial')) {
        throw "cleanup ended as $($operation.state): $($operation.note)"
    }
    $moved = @($operation.targets | Where-Object { $_.outcome -eq 'moved' })
    if ($moved.Count -lt 3) {
        throw "only $($moved.Count) target(s) moved; expected at least 3"
    }
    $auditState = $null
    for ($index = 0; $index -lt 50; $index++) {
        $auditState = Invoke-Cdp -Action cleanupState
        if ($null -ne $auditState -and @($auditState.operations).Count -gt 0) { break }
        Start-Sleep -Milliseconds 200
    }
    if ($null -eq $auditState -or @($auditState.operations).Count -eq 0) {
        throw 'cleanup audit did not render'
    }
    $sourceRemovedAfterMove = $true
    $quarantinePresentAfterMove = $true
    foreach ($target in $moved) {
        $source = Join-Path $operation.scanRoot $target.path
        if (Test-Path -LiteralPath $source) {
            $sourceRemovedAfterMove = $false
            throw "source still exists: $source"
        }
        if (-not (Test-Path -LiteralPath $target.quarantinePath)) {
            $quarantinePresentAfterMove = $false
            throw "quarantine missing: $($target.quarantinePath)"
        }
    }

    # The panel polls the newest operation while it is active. Wait for the
    # terminal state to render before restoring, or the first restore click can
    # target a previous operation whose row is already complete.
    $uiReady = $false
    for ($index = 0; $index -lt 40; $index++) {
        $newest = Invoke-Cdp -Action cleanupNewestRestorable
        if ($newest -and [int]$newest -ge 1) { $uiReady = $true; break }
        Start-Sleep -Milliseconds 250
    }
    if (-not $uiReady) { throw "the newest operation did not render a restorable target (got $newest)" }

    $restored = 0
    foreach ($target in $moved) {
        $prompt = Invoke-Cdp -Action cleanupRestorePrompt
        if ($prompt -ne 'clicked') { throw "could not open restore confirmation for $($target.path): $prompt" }
        Start-Sleep -Milliseconds 250
        $confirm = Invoke-Cdp -Action cleanupRestoreConfirm
        if ($confirm -ne 'clicked') { throw "could not confirm restore for $($target.path): $confirm" }
        $restoreWatch = [System.Diagnostics.Stopwatch]::StartNew()
        $record = $null
        while ($restoreWatch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
            $cleanupRaw = Invoke-Cdp -Action cleanupRaw
            $operations = @($cleanupRaw.operations)
            $current = @($operations | Where-Object { $_.id -eq $operation.id })[0]
            $record = @($current.targets | Where-Object { $_.path -eq $target.path })[0]
            if ($record -and $record.outcome -eq 'restored') { break }
            Start-Sleep -Milliseconds 250
        }
        if ($null -eq $record -or $record.outcome -ne 'restored') {
            $uiError = (Invoke-Cdp -Action cleanupState).error
            throw "restore did not complete for $($target.path): $($record.outcome) ui=$uiError note=$($record.note)"
        }
        $restored += 1
    }

    $uiState = Invoke-Cdp -Action cleanupState
    $finalState = Invoke-Cdp -Action cleanupRaw
    $treeAfter = Get-Tree
    $samples += $treeAfter
    $peakPrivate = ($samples | ForEach-Object { $_.privateMb } | Measure-Object -Maximum).Maximum
    $peakWorking = ($samples | ForEach-Object { $_.workingSetMb } | Measure-Object -Maximum).Maximum
    $cpuSeconds = [Math]::Round(([double]$treeAfter.cpuSeconds - [double]$treeBefore.cpuSeconds), 3)

    $report = [ordered]@{
        startedAt = $startedAt
        finishedAt = (Get-Date).ToString('o')
        fixture = [ordered]@{
            base = $base
            scanRoot = $root
            rustTarget = $rustTarget
            nodeModules = $nodeModules
            secondRust = $secondRust
            personalTarget = $personalTarget
        }
        binary = [ordered]@{
            path = $exePath
            bytes = [uint64](Get-Item -LiteralPath $exePath).Length
            sha256 = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
        }
        scan = [ordered]@{
            state = $scanRaw.progress.state
            termination = $scanResult.termination
            complete = $scanResult.complete
            durationMs = $scanResult.durationMs
            observedSeconds = $scanSeconds
            files = $scanResult.filesExamined
            directories = $scanResult.directoriesExamined
            candidates = @($scanResult.candidates).Count
            selected = $selectCount
        }
        preview = [ordered]@{
            state = $previewState
            seconds = $previewSeconds
            executeDisabledBeforeConsent = $previewState.executeDisabled
            executeEnabledAfterConsent = -not $afterConsent.executeDisabled
        }
        execution = [ordered]@{
            seconds = $executeSeconds
            state = $operation.state
            operationId = $operation.id
            moved = $moved.Count
            targets = @($operation.targets)
            audit = $finalState.operations
        }
        restore = [ordered]@{
            count = $restored
            operationState = @($finalState.operations)[-1].state
            targets = @(@($finalState.operations)[-1].targets)
        }
        resources = [ordered]@{
            treeBefore = $treeBefore
            treeAfter = $treeAfter
            peakPrivateMb = [Math]::Round([double]$peakPrivate, 2)
            peakWorkingSetMb = [Math]::Round([double]$peakWorking, 2)
            cpuSecondsDuringPreviewAndExecution = $cpuSeconds
            note = 'Tree includes the open dashboard and WebView2; this is an on-demand operation cost, not the tray-idle budget.'
        }
        ui = $uiState
        validation = [ordered]@{
            moveWithoutConsentBlocked = $previewState.executeDisabled
            sourceRemovedAfterMove = $sourceRemovedAfterMove
            quarantinePresentAfterMove = $quarantinePresentAfterMove
            everyMovedTargetRestored = ($restored -eq $moved.Count)
            sourcesExistAfterRestore = (@($moved | Where-Object { Test-Path -LiteralPath (Join-Path $operation.scanRoot $_.path) }).Count -eq $moved.Count)
            quarantineEmptyAfterRestore = (@($moved | Where-Object { Test-Path -LiteralPath $_.quarantinePath }).Count -eq 0)
        }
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
    Stop-OwnedProcess $app
    Start-Sleep -Seconds 2
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
}

$report | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath $outPath -Encoding UTF8
$report | ConvertTo-Json -Depth 8
