param([Parameter(Mandatory)][int]$ProcessId)

# Closes the dashboard through the same WM_CLOSE path as the window's close
# button. Closing the window does not quit the application, so this is the
# supported way to return the host to its tray-resident state.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

if (-not (Send-CloseToDashboard -ProcessId $ProcessId)) {
    Write-Error "no dashboard window was found for process $ProcessId"
    exit 1
}
exit 0
