# Self-test for scripts/acceptance-lib.ps1. Not shipped.
#
# Proves the harness refuses an unverified fixture root, a preexisting fixture,
# a reparse-point substitution, an unrelated process, a foreign app-data
# location and any irreversible purge action, without touching anything outside
# the verified run directory.

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')
. (Join-Path $PSScriptRoot 'acceptance-lib.ps1')
. (Join-Path $PSScriptRoot 'tray-evidence.ps1')

$failures = New-Object System.Collections.Generic.List[string]
$checks = New-Object System.Collections.Generic.List[object]

function Test-Refused {
    param([string]$Name, [scriptblock]$Action)
    $refused = $false
    $message = ''
    try { $null = & $Action } catch { $refused = $true; $message = $_.Exception.Message }
    $checks.Add([ordered]@{ check = $Name; refused = $refused; message = $message })
    if (-not $refused) { $failures.Add("$Name was not refused") }
    return $message
}

$run = New-AcceptanceRun -Name 'self-test'

$null = Test-Refused 'unverified fixture root (workspace)' {
    Assert-LocalFixtureRoot -Root (Get-Location).Path
}
$null = Test-Refused 'unverified fixture root (system temp)' {
    Assert-LocalFixtureRoot -Root $env:TEMP
}
$null = Test-Refused 'relative fixture root' {
    Assert-LocalFixtureRoot -Root '.\fixtures'
}

$null = New-FixtureDirectory -Parent $run.Path -Name 'preexisting'
Set-Content -LiteralPath (Join-Path $run.Path 'preexisting\keep.txt') -Value 'keep'
$null = Test-Refused 'preexisting nonempty fixture' {
    New-FixtureDirectory -Parent $run.Path -Name 'preexisting'
}
if (-not (Test-Path -LiteralPath (Join-Path $run.Path 'preexisting\keep.txt'))) {
    $failures.Add('preexisting fixture content was modified')
}

$linkTarget = New-FixtureDirectory -Parent $run.Path -Name 'link-target'
$linkPath = Join-Path $run.Path 'link'
$createdLink = $false
try {
    $null = & cmd /C mklink /J "$linkPath" "$linkTarget" 2>$null
    $createdLink = Test-Path -LiteralPath $linkPath
} catch {
    $createdLink = $false
}
$null = Test-Refused 'reparse-point fixture' {
    Assert-RunPath -Path (Join-Path $linkPath 'nested')
}
if ($createdLink) {
    $null = Test-Refused 'reparse-point fixture creation' {
        New-FixtureDirectory -Parent $linkPath -Name 'child'
    }
}

$unrelated = Get-Process -Id $PID
$null = Test-Refused 'unrelated process id' {
    Stop-OwnedProcess -Process $unrelated
}
if ($null -eq (Get-Process -Id $PID -ErrorAction SilentlyContinue)) {
    $failures.Add('the self-test terminated a process it did not launch')
}
foreach ($id in @(Get-Process -Name 'msedgewebview2' -ErrorAction SilentlyContinue | Select-Object -First 1)) {
    $null = Test-Refused 'unrelated WebView2 process' {
        Stop-OwnedProcess -Process $id
    }
    if ($null -eq (Get-Process -Id $id.Id -ErrorAction SilentlyContinue)) {
        $failures.Add('the self-test terminated an unrelated WebView2 process')
    }
}

$outside = [System.IO.Path]::GetFullPath((Join-Path $env:TEMP 'system-doctor-foreign-data'))
$null = Test-Refused 'unexpected application-data location' {
    Set-AcceptanceEnvironment -DataDir $outside
}
$null = Test-Refused 'tampered environment isolation' {
    Set-AcceptanceEnvironment -DataDir $run.Data
    $env:LOCALAPPDATA = $outside
    Assert-AppDataIsolation -DataDir $run.Data
}
$env:LOCALAPPDATA = $run.Data

$null = Test-Refused 'irreversible purge action' {
    Assert-NoPurgeAction -Action 'purgeExecuteRaw'
}
$null = Test-Refused 'irreversible purge preview' {
    Assert-NoPurgeAction -Action 'purgePreviewFromInventory'
}
$null = Test-Refused 'permanent purge naming' {
    Assert-NoPurgeAction -Action 'execute_permanent_purge'
}

$libraryText = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'acceptance-lib.ps1') -Raw
if ($libraryText -match 'Stop-Process') {
    $failures.Add('acceptance-lib.ps1 still terminates processes')
}
foreach ($name in @('spike-lifecycle.ps1', 'tray-lifecycle.ps1', 'measure-spike.ps1')) {
    $text = Get-Content -LiteralPath (Join-Path $PSScriptRoot $name) -Raw
    if ($text -match 'Stop-Process\s+-Id[^\r\n]*-Force') {
        $failures.Add("$name still force-terminates processes")
    }
}

# The tray trial must not pass unless the activation was observed to dismiss
# the menu, the process exited and the exit code was read. This guards the
# regression where an unverified synthetic click made a Quit that never reached
# the application look like an application shutdown failure.
$undispatched = Test-TrayQuitEvidence -Trial @{
    quitDispatch = [ordered]@{ dispatched = $false; method = $null }
    exited = $true
    exitCode = 0
    dispatchObserved = $false
}
$checks.Add([ordered]@{
    check = 'tray Quit without an observed dispatch fails'
    refused = ($undispatched.Count -gt 0)
    message = ($undispatched -join '; ')
})
if ($undispatched.Count -eq 0) {
    $failures.Add('tray evidence accepted a Quit that was never dispatched')
}

$survived = Test-TrayQuitEvidence -Trial @{
    quitDispatch = [ordered]@{ dispatched = $true; method = 'menu-message' }
    exited = $false
    exitCode = $null
    dispatchObserved = $true
}
$checks.Add([ordered]@{
    check = 'tray Quit with a surviving process fails'
    refused = [bool]($survived -match 'did not exit')
    message = ($survived -join '; ')
})
if (-not ($survived -match 'did not exit')) {
    $failures.Add('tray evidence accepted a surviving process')
}

$noMethod = Test-TrayQuitEvidence -Trial @{
    quitDispatch = [ordered]@{ dispatched = $true; method = $null }
    exited = $true
    exitCode = 0
}
$checks.Add([ordered]@{
    check = 'tray Quit without a recorded dispatch method fails'
    refused = ($noMethod.Count -gt 0)
    message = ($noMethod -join '; ')
})
if ($noMethod.Count -eq 0) {
    $failures.Add('tray evidence accepted a dispatch with no recorded method')
}

$complete = Test-TrayQuitEvidence -Trial @{
    quitDispatch = [ordered]@{ dispatched = $true; method = 'physical-click' }
    exited = $true
    exitCode = 0
    dispatchObserved = $true
}
$checks.Add([ordered]@{
    check = 'complete tray Quit trial passes'
    refused = ($complete.Count -eq 0)
    message = ($complete -join '; ')
})
if ($complete.Count -ne 0) {
    $failures.Add('tray evidence rejected a complete Quit trial: ' + ($complete -join '; '))
}

$result = [ordered]@{
    mode = 'harness-self-test'
    run = $run.Path
    checks = $checks
    failures = $failures
    passed = ($failures.Count -eq 0)
}
$outPath = Join-Path $run.Artifacts 'harness-self-test.json'
$result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $outPath -Encoding UTF8
$result | ConvertTo-Json -Depth 6
if ($failures.Count -ne 0) { exit 1 }
