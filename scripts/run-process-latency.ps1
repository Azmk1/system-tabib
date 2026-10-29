param(
    [string]$Exe = 'target/release/examples/process_latency.exe',
    [int]$Passes = 120,
    [int]$IntervalMs = 800,
    [string]$Out = 'artifacts/process-latency-final.txt'
)

$ErrorActionPreference = 'Stop'
$exePath = (Resolve-Path -LiteralPath $Exe).Path
$outPath = [System.IO.Path]::GetFullPath((Join-Path (Get-Location) $Out))
New-Item -ItemType Directory -Force -Path (Split-Path $outPath) | Out-Null

$churn = Start-Job -ArgumentList ($Passes * $IntervalMs) -ScriptBlock {
    param([int]$DurationMs)
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.ElapsedMilliseconds -lt $DurationMs) {
        $null = Start-Process -FilePath "$env:SystemRoot\System32\cmd.exe" -ArgumentList '/c', 'exit' -WindowStyle Hidden
        Start-Sleep -Milliseconds 400
    }
}

try {
    $lines = & $exePath $Passes $IntervalMs
    if ($LASTEXITCODE -ne 0) { throw "process_latency exited with $LASTEXITCODE" }
    $lines | Set-Content -LiteralPath $outPath -Encoding UTF8
    $lines
}
finally {
    Stop-Job $churn -ErrorAction SilentlyContinue
    Remove-Job $churn -Force -ErrorAction SilentlyContinue
}
