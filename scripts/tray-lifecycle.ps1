param(
    [string]$Exe = 'target/release/system-doctor.exe',
    [int]$Port = 9234,
    [string]$Out = 'artifacts/tray-lifecycle.json'
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'spike-lib.ps1')

. (Join-Path $PSScriptRoot 'acceptance-lib.ps1')
. (Join-Path $PSScriptRoot 'tray-evidence.ps1')

$run = New-AcceptanceRun -Name 'tray'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
if (-not ('NativeTrayMenu' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class NativeTrayMenu {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct NOTIFYICONIDENTIFIER {
        public uint cbSize;
        public IntPtr hWnd;
        public uint uID;
        public Guid guidItem;
    }
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder name, int max);
    [DllImport("shell32.dll")] static extern int Shell_NotifyIconGetRect(ref NOTIFYICONIDENTIFIER id, out RECT rect);
    [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern int GetMenuItemCount(IntPtr hMenu);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetMenuString(IntPtr hMenu, uint item, StringBuilder text, int max, uint flags);
    [DllImport("user32.dll")] public static extern uint GetMenuItemID(IntPtr hMenu, int pos);
    [DllImport("user32.dll")] public static extern bool GetMenuItemRect(IntPtr hWnd, IntPtr hMenu, uint item, out RECT rect);
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr hWnd, ref POINT pt);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    public static int WindowProcessId(IntPtr hWnd) {
        uint pid;
        GetWindowThreadProcessId(hWnd, out pid);
        return (int)pid;
    }
    public static bool DispatchMenuClick(IntPtr menuWindow, int screenX, int screenY) {
        var point = new POINT { X = screenX, Y = screenY };
        if (!ScreenToClient(menuWindow, ref point)) { return false; }
        var lParam = new IntPtr((point.Y << 16) | (point.X & 0xFFFF));
        SendMessage(menuWindow, 0x0201, new IntPtr(0x0001), lParam);
        SendMessage(menuWindow, 0x0202, IntPtr.Zero, lParam);
        return true;
    }
    public static void RightClick(int x, int y) {
        SetCursorPos(x, y);
        mouse_event(0x0008, 0, 0, 0, UIntPtr.Zero);
        System.Threading.Thread.Sleep(60);
        mouse_event(0x0010, 0, 0, 0, UIntPtr.Zero);
    }
    public static void LeftClick(int x, int y) {
        SetCursorPos(x, y);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
    }
    public static void PressEscape() {
        keybd_event(0x1B, 0, 0, UIntPtr.Zero);
        keybd_event(0x1B, 0, 2, UIntPtr.Zero);
    }
    public static IntPtr FindTrayWindow(uint wantedPid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            uint pid;
            GetWindowThreadProcessId(h, out pid);
            if (pid == wantedPid) {
                var name = new StringBuilder(64);
                GetClassName(h, name, 64);
                if (name.ToString() == "tray_icon_app") { found = h; return false; }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static bool GetTrayRect(IntPtr hwnd, out int x, out int y) {
        for (uint id = 1; id <= 8; id++) {
            var ident = new NOTIFYICONIDENTIFIER {
                cbSize = (uint)Marshal.SizeOf(typeof(NOTIFYICONIDENTIFIER)),
                hWnd = hwnd,
                uID = id
            };
            RECT rect;
            if (Shell_NotifyIconGetRect(ref ident, out rect) == 0 && rect.Right > rect.Left && rect.Bottom > rect.Top) {
                x = (rect.Left + rect.Right) / 2;
                y = (rect.Top + rect.Bottom) / 2;
                return true;
            }
        }
        x = 0;
        y = 0;
        return false;
    }
    public static void OpenTrayMenu(IntPtr trayWindow, int x, int y) {
        SetCursorPos(x, y);
        PostMessage(trayWindow, 6002, IntPtr.Zero, new IntPtr(0x0205));
    }
}
'@
}

$exePath = (Resolve-Path -LiteralPath $Exe).Path
$outPath = if ([System.IO.Path]::IsPathRooted($Out)) {
    [System.IO.Path]::GetFullPath($Out)
} else {
    Join-Path $run.Artifacts (Split-Path -Leaf $Out)
}
$null = New-Item -ItemType Directory -Path (Split-Path -Parent $outPath) -Force

$existing = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue
if ($existing) {
    throw "system-doctor is already running (pid $($existing.Id -join ', ')); stop it before testing the tray"
}

$previousArgs = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=$Port"

$app = $null
$failures = New-Object System.Collections.Generic.List[string]
$startedAt = (Get-Date).ToString('o')
$menuTexts = New-Object System.Collections.Generic.List[string]

function Get-TrayBar {
    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ClassNameProperty,
        'Shell_TrayWnd'
    )
    return $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $condition)
}

function Find-OverflowFlyout {
    $root = [System.Windows.Automation.AutomationElement]::RootElement
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ClassNameProperty,
        'TopLevelWindowForOverflowXamlIsland'
    )
    return $root.FindFirst([System.Windows.Automation.TreeScope]::Children, $condition)
}

function Show-Overflow {
    $flyout = Find-OverflowFlyout
    if ($null -ne $flyout) { return $flyout }

    $trayBar = Get-TrayBar
    if ($null -eq $trayBar) { return $null }
    $showHidden = $null
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        $elements = @($trayBar.FindAll(
            [System.Windows.Automation.TreeScope]::Descendants,
            [System.Windows.Automation.Condition]::TrueCondition
        ))
        $showHidden = $elements |
            Where-Object { $_.Current.Name -match 'Show Hidden Icons|Hidden icons' } |
            Select-Object -First 1
        if ($null -ne $showHidden) { break }
        Start-Sleep -Milliseconds 500
    }
    if ($null -eq $showHidden) { return $null }

    for ($attempt = 0; $attempt -lt 4; $attempt++) {
        $flyout = Find-OverflowFlyout
        if ($null -ne $flyout) { return $flyout }
        try {
            $showHidden.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
        } catch { }
        Start-Sleep -Seconds 1
    }
    return Find-OverflowFlyout
}

function Get-TrayIcon {
    param($Flyout)
    $items = @($Flyout.FindAll(
        [System.Windows.Automation.TreeScope]::Descendants,
        [System.Windows.Automation.Condition]::TrueCondition
    ))
    $matches = @($items | Where-Object { $_.Current.Name -like 'System Doctor*' })
    $script:trayIconCount = $matches.Count
    # A process killed during a previous run can leave a stale shell icon. The
    # newest registration is last and is the one whose menu belongs to this app.
    return $matches | Select-Object -Last 1
}

function Close-TrayOverflow {
    for ($attempt = 0; $attempt -lt 4; $attempt++) {
        if ($null -eq (Find-OverflowFlyout)) { return $true }
        [NativeTrayMenu]::PressEscape()
        Start-Sleep -Milliseconds 400
    }
    return ($null -eq (Find-OverflowFlyout))
}

function Wait-TrayMenuWindow {
    param([int]$Seconds)
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        $window = [NativeTrayMenu]::FindWindow('#32768', $null)
        if ($window -ne [IntPtr]::Zero) { return $window }
        Start-Sleep -Milliseconds 100
    }
    return [IntPtr]::Zero
}

function Get-MenuHandle {
    param([IntPtr]$Window)
    if ($Window -eq [IntPtr]::Zero) { return [IntPtr]::Zero }
    return [NativeTrayMenu]::SendMessage($Window, 0x01E1, [IntPtr]::Zero, [IntPtr]::Zero)
}

function Open-TrayMenuViaCallback {
    param([int]$AppId)
    $script:trayStage = 'callback'
    $trayWindow = [NativeTrayMenu]::FindTrayWindow([uint32]$AppId)
    if ($trayWindow -eq [IntPtr]::Zero) { return $null }
    $x = 0
    $y = 0
    if (-not [NativeTrayMenu]::GetTrayRect($trayWindow, [ref]$x, [ref]$y)) { return $null }
    [NativeTrayMenu]::OpenTrayMenu($trayWindow, $x, $y)
    $script:trayStage = 'callback-menu-window'
    $menuWindow = Wait-TrayMenuWindow -Seconds 5
    if ($menuWindow -eq [IntPtr]::Zero) { return $null }
    $menu = Get-MenuHandle -Window $menuWindow
    if ($menu -eq [IntPtr]::Zero) { return $null }
    return [ordered]@{ window = $menuWindow; handle = $menu; method = 'tray-callback' }
}

function Open-TrayMenuOnce {
    param([int]$AppId)
    $script:trayStage = 'flyout'
    if ($env:SYSTEM_DOCTOR_FORCE_CALLBACK -eq '1') { return Open-TrayMenuViaCallback -AppId $AppId }
    $flyout = Show-Overflow
    if ($null -eq $flyout) { return Open-TrayMenuViaCallback -AppId $AppId }
    Start-Sleep -Milliseconds 500
    $flyout = Find-OverflowFlyout
    if ($null -eq $flyout) { return Open-TrayMenuViaCallback -AppId $AppId }
    $script:trayStage = 'icon'
    $icon = Get-TrayIcon -Flyout $flyout
    if ($null -eq $icon) { return Open-TrayMenuViaCallback -AppId $AppId }
    Start-Sleep -Milliseconds 300
    $icon = Get-TrayIcon -Flyout $flyout
    if ($null -eq $icon) { return Open-TrayMenuViaCallback -AppId $AppId }
    $rect = $icon.Current.BoundingRectangle
    if ($rect.Width -le 0 -or $rect.Height -le 0) { return Open-TrayMenuViaCallback -AppId $AppId }
    [NativeTrayMenu]::RightClick(
        [int]($rect.X + $rect.Width / 2),
        [int]($rect.Y + $rect.Height / 2)
    )
    $script:trayStage = 'menu-window'
    $menuWindow = Wait-TrayMenuWindow -Seconds 2
    if ($menuWindow -eq [IntPtr]::Zero) { return Open-TrayMenuViaCallback -AppId $AppId }
    $script:trayStage = 'menu-handle'
    $menu = Get-MenuHandle -Window $menuWindow
    if ($menu -eq [IntPtr]::Zero) { return Open-TrayMenuViaCallback -AppId $AppId }
    return [ordered]@{ window = $menuWindow; handle = $menu; method = 'overflow-right-click' }
}

function Open-TrayMenu {
    param([int]$AppId)
    $script:trayStage = 'start'
    $script:trayMenuMethod = $null
    for ($attempt = 0; $attempt -lt 4; $attempt++) {
        # Close any menu or overflow left by a failed attempt, then reopen fresh.
        $null = Close-TrayOverflow
        [NativeTrayMenu]::PressEscape()
        Start-Sleep -Milliseconds 400
        $menu = Open-TrayMenuOnce -AppId $AppId
        if ($null -ne $menu) {
            $script:trayMenuMethod = $menu.method
            return $menu
        }
        [NativeTrayMenu]::PressEscape()
        Start-Sleep -Milliseconds 500
    }
    return $null
}

function Get-TrayMenuItems {
    param($Menu)
    $items = New-Object System.Collections.Generic.List[object]
    $count = [NativeTrayMenu]::GetMenuItemCount($Menu.handle)
    for ($i = 0; $i -lt $count; $i++) {
        $text = New-Object System.Text.StringBuilder 256
        $null = [NativeTrayMenu]::GetMenuString($Menu.handle, [uint32]$i, $text, 256, 0x400)
        $rect = New-Object NativeTrayMenu+RECT
        $hasRect = [NativeTrayMenu]::GetMenuItemRect(
            $Menu.window,
            $Menu.handle,
            [uint32]$i,
            [ref]$rect
        )
        $items.Add([ordered]@{
            index = $i
            id = [NativeTrayMenu]::GetMenuItemID($Menu.handle, $i)
            text = $text.ToString()
            hasRect = $hasRect
            rect = $rect
        })
    }
    return $items
}

function Test-TrayMenuDismissed {
    param([IntPtr]$Window)
    if ($Window -eq [IntPtr]::Zero) { return $true }
    return (-not [NativeTrayMenu]::IsWindowVisible($Window))
}

function Wait-TrayMenuDismissed {
    param([IntPtr]$Window, [int]$Seconds = 3)
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $Seconds) {
        if (Test-TrayMenuDismissed -Window $Window) { return $watch.ElapsedMilliseconds }
        Start-Sleep -Milliseconds 50
    }
    return $null
}

# Activate one item of an already open native tray menu and report exactly what
# was observed. A menu closes only after an item is activated, so the dismissal
# is the evidence that the activation reached the application. The synthetic
# pointer click is attempted first because it is the user path. If the menu
# ignores it, the same button messages are delivered to the menu window itself,
# which still exercises the menu hit testing and the application's handler. A
# menu that never dismisses is reported as not dispatched, never as a click.
function Invoke-TrayMenuItem {
    param($Menu, [string]$Text)
    $detail = [ordered]@{
        found = $false
        itemIndex = $null
        itemId = $null
        itemText = $null
        hasRect = $false
        menuVisible = $false
        menuForeground = $false
        foregroundPid = $null
        method = $null
        dispatched = $false
        dismissMs = $null
        physicalClickDismissed = $false
        menuMessageDismissed = $false
    }

    $items = @(Get-TrayMenuItems -Menu $Menu)
    $item = $items | Where-Object { $_.text -eq $Text } | Select-Object -First 1
    if ($null -eq $item) {
        # Locale-independent fallback: Open is first, Quit is second.
        $fallbackIndex = if ($Text -match 'Quit') { 1 } else { 0 }
        $item = $items | Where-Object { $_.index -eq $fallbackIndex } | Select-Object -First 1
    }
    if ($null -eq $item) { return $detail }
    $detail.found = $true
    $detail.itemIndex = $item.index
    $detail.itemId = $item.id
    $detail.itemText = [string]$item.text
    $detail.hasRect = [bool]$item.hasRect
    $detail.menuVisible = [NativeTrayMenu]::IsWindowVisible($Menu.window)
    $foreground = [NativeTrayMenu]::GetForegroundWindow()
    $detail.menuForeground = ($foreground -eq $Menu.window)
    if ($foreground -ne [IntPtr]::Zero) {
        $detail.foregroundPid = [NativeTrayMenu]::WindowProcessId($foreground)
    }
    if (-not $detail.hasRect -or -not $detail.menuVisible) { return $detail }

    $rect = $item.rect
    $centerX = [int](($rect.Left + $rect.Right) / 2)
    $centerY = [int](($rect.Top + $rect.Bottom) / 2)

    [NativeTrayMenu]::SetCursorPos($centerX, $centerY) | Out-Null
    [NativeTrayMenu]::LeftClick($centerX, $centerY)
    $detail.dismissMs = Wait-TrayMenuDismissed -Window $Menu.window -Seconds 3
    $detail.physicalClickDismissed = ($null -ne $detail.dismissMs)
    if ($detail.physicalClickDismissed) {
        $detail.method = 'physical-click'
        $detail.dispatched = $true
        return $detail
    }

    if ([NativeTrayMenu]::IsWindowVisible($Menu.window) -and
        [NativeTrayMenu]::DispatchMenuClick($Menu.window, $centerX, $centerY)) {
        $detail.dismissMs = Wait-TrayMenuDismissed -Window $Menu.window -Seconds 3
        $detail.menuMessageDismissed = ($null -ne $detail.dismissMs)
        if ($detail.menuMessageDismissed) {
            $detail.method = 'menu-message'
            $detail.dispatched = $true
        }
    }
    return $detail
}

try {
    $stderrPath = Join-Path $run.Artifacts 'tray-app-stderr.log'
    $app = Start-OwnedApp -Exe $exePath -DataDir $run.Data -WebViewDir $run.WebView -StderrPath $stderrPath
    $windowUp = Wait-Condition 40 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        Test-DashboardWindow -ProcessId $app.Id
    }
    if (-not $windowUp) { throw 'dashboard window did not appear' }
    Start-Sleep -Seconds 5

    $trayPresent = Test-TrayWindow -ProcessId $app.Id
    if (-not $trayPresent) { $failures.Add('tray host window not found') }
    $reopenMs = $null
    $readyMs = $null
    $webviewsAfterReopen = 0
    $openMethod = $null
    $openDispatch = $null
    $quitMethod = $null
    $script:trayIconCount = 0

    # Start from the tray configuration: close the dashboard using the same
    # WM_CLOSE path as the window's close button, then reopen from the native menu.
    $null = Send-CloseToDashboard -ProcessId $app.Id
    $closed = Wait-Condition 20 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        (-not (Test-DashboardWindow -ProcessId $app.Id)) -and (@(Get-AppWebViewProcessIds).Count -eq 0)
    }
    if (-not $closed) { $failures.Add('dashboard did not close before the tray test') }
    Start-Sleep -Seconds 1

    $menu = Open-TrayMenu -AppId $app.Id
    $openMethod = $script:trayMenuMethod
    if ($null -eq $menu) {
        $failures.Add("native tray menu did not open (stage $script:trayStage)")
    } else {
        foreach ($item in @(Get-TrayMenuItems -Menu $menu)) {
            $menuTexts.Add([string]$item.text)
            if ([string]$item.text -notmatch 'Open Dashboard|Quit System Doctor') {
                $failures.Add("unexpected tray menu item: $($item.text)")
            }
        }
        $reopenWatch = [System.Diagnostics.Stopwatch]::StartNew()
        $openDispatch = Invoke-TrayMenuItem -Menu $menu -Text 'Open Dashboard'
        foreach ($evidence in @(Test-TrayItemDispatch -Dispatch $openDispatch -Name 'native Open Dashboard')) {
            $failures.Add($evidence)
        }
        if ($openDispatch.dispatched) {
            $reopened = Wait-Condition 25 {
                $app.Refresh()
                if ($app.HasExited) { return $false }
                Test-DashboardWindow -ProcessId $app.Id
            }
            $reopenMs = $reopenWatch.ElapsedMilliseconds
            if (-not $reopened) { $failures.Add('native tray Open Dashboard did not reopen the window') }
            if (-not $app.HasExited -and -not (Test-TrayWindow -ProcessId $app.Id)) {
                $failures.Add('tray disappeared after native reopen')
            }
            $readyWatch = [System.Diagnostics.Stopwatch]::StartNew()
            $ready = Wait-Condition 15 {
                try {
                    $raw = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action status 2>$null
                    if ($LASTEXITCODE -ne 0 -or -not $raw) { return $false }
                    $status = $raw | ConvertFrom-Json
                    return ([int]$status.panels -ge 6)
                } catch { return $false }
            }
            $readyMs = $readyWatch.ElapsedMilliseconds
            if (-not $ready) { $failures.Add('native tray reopen did not render the dashboard within 15s') }
            $webviewsAfterReopen = @(Get-AppWebViewProcessIds).Count
            if ($webviewsAfterReopen -eq 0) { $failures.Add('native tray reopen created no WebView2 process') }
        }
    }

    # Put the dashboard away again so the native Quit menu is exercised against
    # the tray-resident state, without the open window competing for focus.
    $null = Send-CloseToDashboard -ProcessId $app.Id
    $closedForQuit = Wait-Condition 20 {
        $app.Refresh()
        if ($app.HasExited) { return $false }
        (-not (Test-DashboardWindow -ProcessId $app.Id)) -and (@(Get-AppWebViewProcessIds).Count -eq 0)
    }
    if (-not $closedForQuit) { $failures.Add('dashboard did not close before native Quit') }
    Start-Sleep -Seconds 1

    # Native Quit. The menu item must exit the process, not call a test-only function.
    $quitMenu = Open-TrayMenu -AppId $app.Id
    $quitMethod = $script:trayMenuMethod
    $quitMs = $null
    $quitDispatch = $null
    if ($null -eq $quitMenu) {
        $failures.Add("native tray Quit menu did not open (stage $script:trayStage)")
    } else {
        $quitWatch = [System.Diagnostics.Stopwatch]::StartNew()
        $quitDispatch = Invoke-TrayMenuItem -Menu $quitMenu -Text 'Quit System Doctor'
        if ($quitDispatch.dispatched) {
            $null = Wait-Condition 15 { $app.HasExited }
            $quitMs = $quitWatch.ElapsedMilliseconds
        }
    }

    $null = Wait-Condition 10 { @(Get-AppWebViewProcessIds).Count -eq 0 }
    $webviewsAfterQuit = @(Get-AppWebViewProcessIds).Count

    $leftRunningAfterQuit = ($null -ne $app -and -not $app.HasExited)
    $quitExitCode = if ($null -ne $app -and $app.HasExited) { $app.ExitCode } else { $null }
    $quitEventObserved = $null
    if (Test-Path -LiteralPath $stderrPath) {
        $stderrText = Get-Content -LiteralPath $stderrPath -Raw -ErrorAction SilentlyContinue
        if ($stderrText) { $quitEventObserved = [bool]($stderrText -match 'shutdown-trace \d+ exit-begin') }
    }
    foreach ($evidence in @(Test-TrayQuitEvidence -Trial @{
        quitDispatch = $quitDispatch
        exited = (-not $leftRunningAfterQuit)
        exitCode = $quitExitCode
        webviewsRemaining = $webviewsAfterQuit
    })) {
        $failures.Add($evidence)
    }

    $result = [ordered]@{
        mode = 'native-tray'
        startedAt = $startedAt
        exe = $exePath
        trayWindowPresent = $trayPresent
        menuItems = $menuTexts
        reopenMs = $reopenMs
        readyMs = $readyMs
        webviewsAfterReopen = $webviewsAfterReopen
        trayIconCandidates = $script:trayIconCount
        openMenuMethod = $openMethod
        quitMenuMethod = $quitMethod
        pid = if ($null -ne $app) { $app.Id } else { $null }
        processCreatedAt = if ($null -ne $app) { $app.StartTime.ToString('o') } else { $null }
        quitMs = $quitMs
        quitExitCode = $quitExitCode
        quitEventObserved = $quitEventObserved
        quitMenuVisible = if ($null -ne $quitDispatch) { $quitDispatch.menuVisible } else { $null }
        quitMenuForeground = if ($null -ne $quitDispatch) { $quitDispatch.menuForeground } else { $null }
        quitForegroundPid = if ($null -ne $quitDispatch) { $quitDispatch.foregroundPid } else { $null }
        quitDispatch = $quitDispatch
        openDispatch = $openDispatch
        leftRunningAfterQuit = $leftRunningAfterQuit
        webviewsAfterQuit = $webviewsAfterQuit
        failures = $failures
        passed = ($failures.Count -eq 0)
    }
    $result | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $outPath -Encoding UTF8
    $result | ConvertTo-Json -Depth 6
} finally {
    if ($null -ne $app) {
        $app.Refresh()
        if (-not $app.HasExited) {
            try {
                $null = & node (Join-Path $PSScriptRoot 'spike-cdp.mjs') --port $Port --action quit 2>$null
                $null = Wait-Condition 10 { $app.HasExited }
            } catch { }
        }
    }
    [NativeTrayMenu]::PressEscape()
    $null = Stop-OwnedProcess $app
    if ($null -eq $previousArgs) {
        Remove-Item Env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS -ErrorAction SilentlyContinue
    } else {
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $previousArgs
    }
}
