# Shared helpers for the Phase 1 lifecycle/resource spike. Not shipped.

if (-not ('WindowFinder' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class WindowFinder {
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);

    public static IntPtr Find(uint pid) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, l) => {
            uint owner;
            GetWindowThreadProcessId(h, out owner);
            if (owner == pid && IsWindowVisible(h)) {
                var name = new StringBuilder(64);
                GetClassName(h, name, 64);
                if (name.ToString() == "Tauri Window") { found = h; return false; }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    public static bool HasClass(uint pid, string wanted) {
        bool found = false;
        EnumWindows((h, l) => {
            uint owner;
            GetWindowThreadProcessId(h, out owner);
            if (owner == pid) {
                var name = new StringBuilder(64);
                GetClassName(h, name, 64);
                if (name.ToString() == wanted) { found = true; return false; }
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
'@
}

function Get-DashboardWindowHandle {
    param([int]$ProcessId)
    return [WindowFinder]::Find([uint32]$ProcessId)
}

function Test-DashboardWindow {
    param([int]$ProcessId)
    return (Get-DashboardWindowHandle -ProcessId $ProcessId) -ne [IntPtr]::Zero
}

function Test-TrayWindow {
    param([int]$ProcessId)
    return [WindowFinder]::HasClass([uint32]$ProcessId, 'tray_icon_app')
}

function Send-CloseToDashboard {
    param([int]$ProcessId)
    $handle = Get-DashboardWindowHandle -ProcessId $ProcessId
    if ($handle -eq [IntPtr]::Zero) { return $false }
    return [WindowFinder]::PostMessage($handle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
}

function Get-AppWebViewProcessIds {
    param([string]$Marker = 'dev.systemdoctor.desktop')
    @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine -like "*$Marker*" } |
        Select-Object -ExpandProperty ProcessId)
}

function Wait-Condition {
    param([int]$TimeoutSeconds, [scriptblock]$Condition)
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($stopwatch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds 200
    }
    return $false
}

function Read-SpikeStatus {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    try { return (Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json) } catch { return $null }
}

function Get-ProcessIoCumulative {
    param([int]$ProcessId)
    $process = Get-CimInstance Win32_Process -Filter "ProcessId=$ProcessId" -ErrorAction SilentlyContinue
    if (-not $process) { return $null }
    return [ordered]@{
        readBytes  = [uint64]$process.ReadTransferCount
        writeBytes = [uint64]$process.WriteTransferCount
    }
}

function Get-Percentile {
    param([double[]]$Values, [double]$Percent)
    if ($Values.Count -eq 0) { return 0 }
    $sorted = @($Values | Sort-Object)
    $index = [Math]::Ceiling(($Percent / 100) * $sorted.Count) - 1
    if ($index -lt 0) { $index = 0 }
    return [double]$sorted[$index]
}

# Process shutdown lives in acceptance-lib.ps1 and is graceful-only.

# Fallback for harnesses that do not source acceptance-lib.ps1. Graceful only;
# tracked-ownership checks live in acceptance-lib.ps1, whose definition wins
# when both files are sourced.
function Stop-OwnedProcess {
    param($Process)
    $result = [pscustomobject]@{ Id = $null; Closed = $false; Requested = $false; Message = '' }
    if ($null -eq $Process) { return $result }
    $Process.Refresh()
    $result.Id = [int]$Process.Id
    if ($Process.HasExited) { $result.Closed = $true; $result.Message = 'already exited'; return $result }
    try { $result.Requested = $Process.CloseMainWindow() } catch { $result.Requested = $false }
    if ($result.Requested) {
        $watch = [System.Diagnostics.Stopwatch]::StartNew()
        while ($watch.Elapsed.TotalSeconds -lt 15) {
            $Process.Refresh()
            if ($Process.HasExited) { $result.Closed = $true; $result.Message = 'closed gracefully'; break }
            Start-Sleep -Milliseconds 200
        }
    }
    if (-not $result.Closed) {
        $result.Message = 'graceful close failed; process left untouched'
        Write-Warning $result.Message
    }
    return $result
}
