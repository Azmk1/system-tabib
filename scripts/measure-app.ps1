# Dev helper: measures the running System Doctor process tree (app + WebView2
# children), because the Rust process alone understates a desktop app's footprint.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/measure-app.ps1 -Seconds 20

param(
  [int]$AppPid = 0,
  [int]$Seconds = 20
)

if ($AppPid -eq 0) {
  $app = Get-Process -Name 'system-doctor' -ErrorAction SilentlyContinue | Select-Object -First 1
  if (-not $app) { Write-Error 'System Doctor is not running.'; exit 1 }
  $AppPid = $app.Id
}

function Get-Descendants([int]$Root) {
  $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name
  $ids = New-Object System.Collections.Generic.List[int]
  $ids.Add($Root)
  $queue = New-Object System.Collections.Generic.Queue[int]
  $queue.Enqueue($Root)
  while ($queue.Count -gt 0) {
    $current = $queue.Dequeue()
    foreach ($child in $all | Where-Object { $_.ParentProcessId -eq $current }) {
      $ids.Add($child.ProcessId)
      $queue.Enqueue($child.ProcessId)
    }
  }
  return $ids
}

function Snapshot([int]$Root) {
  $ids = Get-Descendants $Root
  $procs = Get-Process -Id $ids -ErrorAction SilentlyContinue
  $ws = ($procs | ForEach-Object { $_.WorkingSet64 } | Measure-Object -Sum).Sum
  $priv = ($procs | ForEach-Object { $_.PrivateMemorySize64 } | Measure-Object -Sum).Sum
  $cpu = ($procs | ForEach-Object { $_.TotalProcessorTime.TotalSeconds } | Measure-Object -Sum).Sum
  return [pscustomobject]@{
    processes = $procs.Count
    workingSetMb = [math]::Round($ws / 1MB, 1)
    privateMb = [math]::Round($priv / 1MB, 1)
    cpuSeconds = $cpu
    details = ($procs | Sort-Object -Property WorkingSet64 -Descending |
      ForEach-Object { '  {0,-28} pid={1,-7} ws={2,7:N1} MB  priv={3,7:N1} MB' -f $_.ProcessName, $_.Id, ($_.WorkingSet64 / 1MB), ($_.PrivateMemorySize64 / 1MB) })
  }
}

Write-Output "app pid: $AppPid"
$before = Snapshot $AppPid
Write-Output ("processes: {0}, working set: {1} MB, private: {2} MB" -f $before.processes, $before.workingSetMb, $before.privateMb)
$before.details | ForEach-Object { Write-Output $_ }

Start-Sleep -Seconds $Seconds
$after = Snapshot $AppPid
$cpuDelta = $after.cpuSeconds - $before.cpuSeconds
$oneCore = ($cpuDelta / $Seconds) * 100
$totalCores = [Environment]::ProcessorCount
Write-Output ''
Write-Output ("after {0}s: working set {1} MB, private {2} MB" -f $Seconds, $after.workingSetMb, $after.privateMb)
Write-Output ("cpu: {0:N2} ms per second  =>  {1:N2}% of one core, {2:N3}% of {3} cores" -f (($cpuDelta / $Seconds) * 1000), $oneCore, ($oneCore / $totalCores), $totalCores)
