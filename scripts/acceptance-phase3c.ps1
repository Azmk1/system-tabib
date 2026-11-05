param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [int]$Trials = 5,
    [string]$Out = 'artifacts/phase3c-acceptance.json'
)

# Standard Phase 3C acceptance gate. It runs the harness safety self-test, the
# native tray Quit trials gated by scripts/tray-evidence.ps1, and the repaired
# controlled slowdown session. No step terminates a process. A trial that leaves
# the host running stops further trials and is reported for manual review.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'tray-evidence.ps1')

$projectRoot = Split-Path -Parent $PSScriptRoot
$startedAt = (Get-Date).ToString('o')
if ($Trials -lt 1) { throw 'at least one tray trial is required' }

$existing = @(Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue)
if ($existing.Count -gt 0) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it through its own Quit first"
}

$exeInput = if ([System.IO.Path]::IsPathRooted($Exe)) { $Exe } else { Join-Path $projectRoot $Exe }
$exePath = (Resolve-Path -LiteralPath $exeInput).Path
$artifactRoot = Join-Path $projectRoot 'artifacts'
if (-not (Test-Path -LiteralPath $artifactRoot -PathType Container)) {
    $null = New-Item -ItemType Directory -Path $artifactRoot
}
$work = Join-Path $artifactRoot ("phase3c-acceptance-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
$null = New-Item -ItemType Directory -Path $work
$outPath = if ([System.IO.Path]::IsPathRooted($Out)) {
    [System.IO.Path]::GetFullPath($Out)
} else {
    [System.IO.Path]::GetFullPath((Join-Path $projectRoot $Out))
}
$null = New-Item -ItemType Directory -Path (Split-Path -Parent $outPath) -Force

$failures = New-Object System.Collections.Generic.List[string]
$trialRecords = New-Object System.Collections.Generic.List[object]
$selfTest = $null
$session = $null
$sessionExitCode = $null

function Quote-Argument {
    param([string]$Value)
    if ($Value -match '[\s"]') {
        return '"' + ($Value -replace '"', '\"') + '"'
    }
    return $Value
}

function Invoke-Captured {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [string[]]$Arguments = @(),
        [Parameter(Mandatory)][string]$Name
    )
    $stdout = Join-Path $work "$Name.out"
    $stderr = Join-Path $work "$Name.err"
    $quoted = @($Arguments | ForEach-Object { Quote-Argument $_ })
    $process = Start-Process -FilePath $FilePath -ArgumentList $quoted -Wait -PassThru `
        -WindowStyle Hidden -WorkingDirectory $projectRoot `
        -RedirectStandardOutput $stdout -RedirectStandardError $stderr
    $outText = if (Test-Path -LiteralPath $stdout) { Get-Content -LiteralPath $stdout -Raw } else { '' }
    $errText = if (Test-Path -LiteralPath $stderr) { Get-Content -LiteralPath $stderr -Raw } else { '' }
    return [pscustomobject]@{ ExitCode = $process.ExitCode; Stdout = $outText; Stderr = $errText }
}

# 1. Safety rules first. If they cannot be proven, no trial is started.
$selfTestRun = Invoke-Captured -FilePath 'powershell.exe' -Name 'self-test' -Arguments @(
    '-NoProfile', '-ExecutionPolicy', 'Bypass',
    '-File', (Join-Path $PSScriptRoot 'validate-acceptance-harness.ps1')
)
$selfTest = [ordered]@{
    exitCode = $selfTestRun.ExitCode
    passed = ($selfTestRun.ExitCode -eq 0)
    detail = $null
}
try { $selfTest.detail = $selfTestRun.Stdout | ConvertFrom-Json } catch { $selfTest.detail = $null }
if (-not $selfTest.passed) {
    $failures.Add("harness self-test failed (exit $($selfTestRun.ExitCode)): $($selfTestRun.Stderr.Trim())")
    $failures.Add('tray and session trials were not started because the safety self-test failed')
} else {
    # 2. Native tray Quit trials. Each result is checked again here against the
    #    evidence rule, so the gate does not depend on the child's own verdict.
    for ($index = 1; $index -le $Trials; $index++) {
        $trialPath = Join-Path $work "tray-$index.json"
        $trialRun = Invoke-Captured -FilePath 'powershell.exe' -Name "tray-$index" -Arguments @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass',
            '-File', (Join-Path $PSScriptRoot 'tray-lifecycle.ps1'),
            '-Exe', $exePath,
            '-Port', [string](9234 + $index),
            '-Out', $trialPath
        )
        $trial = $null
        if (Test-Path -LiteralPath $trialPath) {
            try { $trial = Get-Content -LiteralPath $trialPath -Raw | ConvertFrom-Json } catch { $trial = $null }
        }
        if ($null -eq $trial) {
            $failures.Add("tray trial $index produced no readable result (exit $($trialRun.ExitCode)): $($trialRun.Stderr.Trim())")
            break
        }

        $evidence = @(Test-TrayQuitEvidence -Trial @{
            quitDispatch = $trial.quitDispatch
            exited = (-not [bool]$trial.leftRunningAfterQuit)
            exitCode = $trial.quitExitCode
            webviewsRemaining = $trial.webviewsAfterQuit
        })
        $record = [ordered]@{
            trial = $index
            passed = ([bool]$trial.passed -and $evidence.Count -eq 0)
            failures = @(@($trial.failures) + $evidence | Where-Object { $_ })
            pid = $trial.pid
            processCreatedAt = $trial.processCreatedAt
            openMenuMethod = $trial.openMenuMethod
            quitMenuMethod = $trial.quitMenuMethod
            quitMs = $trial.quitMs
            quitExitCode = $trial.quitExitCode
            quitDispatch = $trial.quitDispatch
            quitMenuVisible = $trial.quitMenuVisible
            quitMenuForeground = $trial.quitMenuForeground
            leftRunningAfterQuit = [bool]$trial.leftRunningAfterQuit
            webviewsAfterQuit = $trial.webviewsAfterQuit
        }
        $trialRecords.Add($record)

        if (-not $record.passed) {
            $failures.Add("tray trial $index failed: $($record.failures -join '; ')")
        }
        if ($record.leftRunningAfterQuit) {
            $failures.Add("tray trial $index left pid $($record.pid) running; further trials were stopped and it was left untouched")
            break
        }
        $stray = @(Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue)
        if ($stray.Count -gt 0) {
            $failures.Add("tray trial $index left $($stray.Count) host process(es) running; further trials were stopped and nothing was terminated")
            break
        }
    }

    # 3. Controlled slowdown session. The workload stops through its control
    #    file; the host is only asked to Quit.
    $sessionPath = Join-Path $work 'session.json'
    $node = (Get-Command node -ErrorAction Stop).Source
    $sessionRun = Invoke-Captured -FilePath $node -Name 'session' -Arguments @(
        (Join-Path $PSScriptRoot 'acceptance-session.mjs'),
        '--exe', $exePath,
        '--port', '9260',
        '--out', $sessionPath
    )
    $sessionExitCode = $sessionRun.ExitCode
    $sessionDoc = $null
    if (Test-Path -LiteralPath $sessionPath) {
        try { $sessionDoc = Get-Content -LiteralPath $sessionPath -Raw | ConvertFrom-Json } catch { $sessionDoc = $null }
    }
    if ($null -eq $sessionDoc) {
        $failures.Add("controlled slowdown acceptance produced no readable result (exit $sessionExitCode): $($sessionRun.Stderr.Trim())")
    } else {
        $session = [ordered]@{
            passed = [bool]$sessionDoc.passed
            failures = @($sessionDoc.failures)
            quit = $sessionDoc.quit
            workload = $sessionDoc.workload
            appLeftRunning = [bool]$sessionDoc.appLeftRunning
            workloadDelta = $sessionDoc.workloadDelta
            ui = $sessionDoc.ui
            session = $sessionDoc.session
        }
        if (-not $sessionDoc.passed) {
            $failures.Add("controlled slowdown acceptance failed: $((@($sessionDoc.failures)) -join '; ')")
        }
        if ($sessionDoc.appLeftRunning) {
            $failures.Add('controlled slowdown acceptance left the host running; it was left untouched')
        }
    }
}

$passed = $failures.Count -eq 0
$result = [ordered]@{
    mode = 'phase3c-acceptance'
    startedAt = $startedAt
    finishedAt = (Get-Date).ToString('o')
    exe = $exePath
    sizeBytes = (Get-Item -LiteralPath $exePath).Length
    sha256 = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLowerInvariant()
    trialsRequested = $Trials
    trialsCompleted = $trialRecords.Count
    trials = $trialRecords
    sessionExitCode = $sessionExitCode
    session = $session
    selfTest = $selfTest
    failures = $failures
    passed = $passed
}
$result | ConvertTo-Json -Depth 10 | Set-Content -LiteralPath $outPath -Encoding UTF8
$result | ConvertTo-Json -Depth 10
if (-not $passed) { exit 1 }
