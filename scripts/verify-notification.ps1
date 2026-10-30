# Windows notification acceptance check.
#
# Build the debug shell first:
#   cargo build -p system-doctor
# Then run from the repository root:
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-notification.ps1
#
# The app must use the same notification path as production, but the debug
# harness points the policy state at a temporary file so this check cannot
# consume the user's real cooldown or five-per-hour allowance.

param(
    [string]$Binary = "target/debug/system-doctor.exe",
    [string]$AppId = "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe",
    [string]$Shortcut = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\System Doctor.lnk",
    [switch]$LaunchShortcut,
    [int]$WaitSeconds = 7
)

$ErrorActionPreference = "Stop"
$binaryPath = (Resolve-Path $Binary).Path
$appId = $AppId

$shortcutPath = if ($Shortcut -and (Test-Path -LiteralPath $Shortcut)) {
    (Resolve-Path -LiteralPath $Shortcut).Path
} else {
    $null
}
$shortcutAumid = $null
$shortcutTarget = $null
if ($shortcutPath) {
    $shell = New-Object -ComObject Shell.Application
    $folder = $shell.Namespace((Split-Path -Parent $shortcutPath))
    $item = $folder.ParseName((Split-Path -Leaf $shortcutPath))
    if ($item) {
        $shortcutAumid = [string]$item.ExtendedProperty("System.AppUserModel.ID")
        $shortcutTarget = [string]$item.ExtendedProperty("System.Link.TargetParsingPath")
    }
}

$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime]

function Get-ToastHistory {
    param([string]$Id)
    try {
        return @([Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory($Id))
    } catch {
        return @()
    }
}

$before = Get-ToastHistory -Id $appId
$beforeMatching = @($before | Where-Object { $_.Content.GetXml() -match "System Doctor probe" }).Count
$env:SYSTEM_DOCTOR_NOTIFICATION_PROBE = "1"
$launchPath = if ($LaunchShortcut -and $shortcutPath) { $shortcutPath } else { $binaryPath }
$process = Start-Process -FilePath $launchPath -PassThru
Start-Sleep -Seconds $WaitSeconds
$after = Get-ToastHistory -Id $appId
$matching = @($after | Where-Object { $_.Content.GetXml() -match "System Doctor probe" })
$newMatching = [Math]::Max(0, $matching.Count - $beforeMatching)

if ($process -and -not $process.HasExited) {
    Stop-Process -Id $process.Id -Force
}

$result = [ordered]@{
    app_id               = $appId
    shortcut             = $shortcutPath
    shortcut_aumid       = $shortcutAumid
    shortcut_target      = $shortcutTarget
    before_count         = $before.Count
    after_count          = $after.Count
    new_count            = [Math]::Max(0, $after.Count - $before.Count)
    before_matching      = $beforeMatching
    matching_toasts      = $matching.Count
    new_matching_toasts  = $newMatching
    latest_matching      = if ($matching.Count -gt 0) { $matching[0].Content.GetXml() } else { $null }
    source               = "Windows.UI.Notifications.ToastNotificationManager.History"
    conclusion           = if ($newMatching -gt 0) { "submitted_and_retained_by_windows" } else { "not_found" }
}
$result | ConvertTo-Json -Depth 4

if ($newMatching -lt 1) {
    exit 1
}
