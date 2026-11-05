# Evidence rules for the native tray acceptance trial. Not shipped.
#
# A trial may only pass when the menu activation was observed to dismiss the
# menu (so the dispatch demonstrably reached the application), the process
# exited, the exit code was zero, and no owned WebView2 descendant remained.
# These rules live in their own file so the
# harness self-test can exercise them without launching the application. They
# exist because an earlier harness reported `clicked = true` after a synthetic
# pointer click that the menu never received, which made a Quit that never
# happened look like an application shutdown failure.

function Test-TrayItemDispatch {
    param($Dispatch, [string]$Name = 'menu item')
    $failures = @()
    if ($null -eq $Dispatch) {
        return @("$Name dispatch evidence is missing")
    }
    if (-not $Dispatch.dispatched) {
        $failures += "$Name activation was never observed to dismiss the menu"
    }
    if (-not $Dispatch.method) {
        $failures += "$Name dispatch method was not recorded"
    }
    return $failures
}

function Test-TrayQuitEvidence {
    param([hashtable]$Trial)
    $failures = @()
    if ($null -eq $Trial) {
        return @('native tray Quit trial evidence is missing')
    }
    $failures += @(Test-TrayItemDispatch -Dispatch $Trial.quitDispatch -Name 'native Quit')
    # A verified activation plus exit code 0 is the application-side proof.
    # The optional shutdown-trace marker is recorded separately and is not a gate.
    if (-not $Trial.exited) {
        $failures += 'native tray Quit did not exit the application'
    } elseif ($Trial.exitCode -ne 0) {
        $failures += "native tray Quit exited with $($Trial.exitCode), expected 0"
    }
    # A missing count is not evidence of zero descendants. The harness must
    # report the owned WebView2 count it observed after the process exited.
    if ($null -eq $Trial.webviewsRemaining) {
        $failures += 'native tray Quit did not report remaining WebView2 descendants'
    } elseif ([int]$Trial.webviewsRemaining -ne 0) {
        $failures += "$($Trial.webviewsRemaining) WebView2 descendant(s) survived native tray Quit"
    }
    return $failures
}
