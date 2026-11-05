# Shared safety helpers for System Doctor acceptance harnesses. Not shipped.
#
# One authorized fixture root holds exclusively created run directories. Every
# fixture path must resolve inside the current run, and a harness may terminate
# only a process it started whose PID and creation time still match.

$script:AuthorizedFixtureRoot = 'C:\SystemDoctorTestFixtures'
$script:AcceptanceRun = $null
$script:OwnedProcesses = New-Object System.Collections.Generic.List[object]

# Textual mirror of the production protected-component list. Acceptance fixtures
# must never resolve into one of these locations.
$script:ProtectedComponents = @(
    'windows', 'program files', 'program files (x86)', 'programdata',
    '$recycle.bin', 'system volume information', 'recovery', 'perflogs',
    '$winreagent', 'config.msi', 'msocache', 'boot', 'efi', 'appdata',
    'documents', 'desktop', 'downloads', 'pictures', 'music', 'videos',
    'onedrive', 'saved games', 'contacts', 'favorites', 'searches', 'links',
    '3d objects', '.git'
)

function Test-PathProtected {
    param([Parameter(Mandatory)][string]$Path)
    $lowered = $Path.ToLowerInvariant()
    $rest = $lowered
    if ($rest.StartsWith('\\?\')) { $rest = $rest.Substring(4) }
    $components = @($rest.Split([char[]]@('\', '/')) | Where-Object { $_ })
    if ($components.Count -le 1) { return $true }
    foreach ($component in $components) {
        if ($script:ProtectedComponents -contains $component) { return $true }
    }
    $users = [Array]::IndexOf($components, 'users')
    if ($users -ge 0 -and $components.Count -le $users + 2) { return $true }
    return $false
}

function Assert-NoReparseChain {
    param(
        [Parameter(Mandatory)][string]$Root,
        [Parameter(Mandatory)][string]$Path
    )
    $rootFull = [System.IO.Path]::GetFullPath($Root).TrimEnd('\')
    $pathFull = [System.IO.Path]::GetFullPath($Path).TrimEnd('\')
    if (-not ($pathFull -eq $rootFull -or $pathFull.StartsWith($rootFull + '\'))) {
        throw "path $pathFull escapes the run directory $rootFull"
    }
    $relative = $pathFull.Substring($rootFull.Length).TrimStart('\')
    $current = $rootFull
    foreach ($component in @($relative.Split('\') | Where-Object { $_ })) {
        $current = Join-Path $current $component
        if (-not (Test-Path -LiteralPath $current)) { continue }
        $item = Get-Item -LiteralPath $current -Force
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "path $current is a reparse point"
        }
    }
}

function Assert-LocalFixtureRoot {
    param([string]$Root = $script:AuthorizedFixtureRoot)
    $expected = $script:AuthorizedFixtureRoot
    if (-not $Root.Equals($expected, [StringComparison]::OrdinalIgnoreCase)) {
        throw "fixture root $Root is not the authorized root $expected"
    }
    $full = [System.IO.Path]::GetFullPath($Root).TrimEnd('\')
    if ($full -ne $expected.TrimEnd('\')) {
        throw "fixture root resolved to $full"
    }
    if (-not (Test-Path -LiteralPath $full -PathType Container)) {
        throw "fixture root $full does not exist"
    }
    $item = Get-Item -LiteralPath $full -Force
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "fixture root $full is a reparse point"
    }
    $qualifier = Split-Path -Qualifier $full
    $drive = Get-CimInstance Win32_LogicalDisk -ErrorAction SilentlyContinue |
        Where-Object { $_.DeviceID -eq $qualifier } |
        Select-Object -First 1
    if ($null -eq $drive -or $drive.DriveType -ne 3) {
        throw "fixture root $full is not on a local fixed disk"
    }
    $owner = (Get-Acl -LiteralPath $full).Owner
    $ownerSid = (New-Object System.Security.Principal.NTAccount($owner)).Translate(
        [System.Security.Principal.SecurityIdentifier]
    ).Value
    $currentSid = [System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value
    if ($ownerSid -ne $currentSid) {
        throw "fixture root $full is owned by $owner, not the current user"
    }
    return $full
}

function New-AcceptanceRun {
    param([Parameter(Mandatory)][string]$Name)
    $script:AcceptanceRun = $null
    $root = Assert-LocalFixtureRoot
    $runId = [guid]::NewGuid().ToString('N')
    $run = Join-Path $root "run-$runId"
    if (Test-Path -LiteralPath $run) { throw "run directory $run already exists" }
    $null = New-Item -ItemType Directory -Path $run
    try {
        Assert-NoReparseChain -Root $root -Path $run
        Set-Content -LiteralPath (Join-Path $run 'run.marker') -Value $runId -NoNewline -Encoding ASCII
        $data = Join-Path $run 'LocalAppData'
        $webview = Join-Path $run 'WebView2'
        $artifacts = Join-Path $run 'artifacts'
        foreach ($directory in @($data, $webview, $artifacts)) {
            $null = New-FixtureDirectory -Parent $run -Name (Split-Path -Leaf $directory)
        }
        $script:AcceptanceRun = [pscustomobject]@{
            Id       = $runId
            Name     = $Name
            Path     = $run
            Data     = $data
            WebView  = $webview
            Artifacts = $artifacts
            Marker   = (Join-Path $run 'run.marker')
        }
        return $script:AcceptanceRun
    } catch {
        throw "could not establish run directory $run`: $_"
    }
}

function Assert-RunEstablished {
    if ($null -eq $script:AcceptanceRun) {
        throw 'no acceptance run was established'
    }
    Assert-LocalFixtureRoot | Out-Null
    Assert-NoReparseChain -Root $script:AcceptanceRun.Path -Path $script:AcceptanceRun.Path
    $marker = $script:AcceptanceRun.Marker
    if (-not (Test-Path -LiteralPath $marker -PathType Leaf)) {
        throw "run marker $marker is missing"
    }
    if ((Get-Content -LiteralPath $marker -Raw).Trim() -ne $script:AcceptanceRun.Id) {
        throw 'run marker does not match the established run'
    }
    return $script:AcceptanceRun
}

function Assert-RunPath {
    param([Parameter(Mandatory)][string]$Path)
    $run = Assert-RunEstablished
    $full = [System.IO.Path]::GetFullPath($Path)
    Assert-NoReparseChain -Root $run.Path -Path $full
    if (Test-PathProtected -Path $full) {
        throw "fixture path $full is a protected location"
    }
    return $full
}

function New-FixtureDirectory {
    param(
        [Parameter(Mandatory)][string]$Parent,
        [Parameter(Mandatory)][string]$Name
    )
    $full = [System.IO.Path]::GetFullPath((Join-Path $Parent $Name))
    if (Test-Path -LiteralPath $full) {
        $existing = @(Get-ChildItem -LiteralPath $full -Force -ErrorAction SilentlyContinue)
        throw "fixture $full already exists ($($existing.Count) entr(y/ies)); refusing to reuse it"
    }
    $null = New-Item -ItemType Directory -Path $full
    $item = Get-Item -LiteralPath $full -Force
    if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
        throw "fixture $full resolved to a reparse point"
    }
    if ($null -ne $script:AcceptanceRun) {
        Assert-NoReparseChain -Root $script:AcceptanceRun.Path -Path $full
    }
    return $full
}

function Assert-AppDataIsolation {
    param([Parameter(Mandatory)][string]$DataDir)
    $run = Assert-RunEstablished
    $full = Assert-RunPath -Path $DataDir
    if ($null -ne $env:LOCALAPPDATA) {
        $local = [System.IO.Path]::GetFullPath($env:LOCALAPPDATA)
        if ($local -ne $full) { throw "LOCALAPPDATA $local is not the run data directory $full" }
    }
    if ($null -ne $env:WEBVIEW2_USER_DATA_FOLDER) {
        $webview = [System.IO.Path]::GetFullPath($env:WEBVIEW2_USER_DATA_FOLDER)
        if (-not $webview.StartsWith($run.Path + '\')) {
            throw "WebView2 user data $webview is outside the run directory"
        }
    }
    return $full
}

function Set-AcceptanceEnvironment {
    param(
        [Parameter(Mandatory)][string]$DataDir,
        [string]$WebViewDir,
        [hashtable]$Extra = @{}
    )
    $full = Assert-RunPath -Path $DataDir
    $null = New-Item -ItemType Directory -Path $full -Force
    $env:LOCALAPPDATA = $full
    if ($WebViewDir) {
        $webviewFull = Assert-RunPath -Path $WebViewDir
        $null = New-Item -ItemType Directory -Path $webviewFull -Force
        $env:WEBVIEW2_USER_DATA_FOLDER = $webviewFull
    }
    foreach ($key in $Extra.Keys) {
        Set-Item -Path "Env:$key" -Value $Extra[$key]
    }
}

function Register-OwnedProcess {
    param(
        [Parameter(Mandatory)][System.Diagnostics.Process]$Process,
        [string]$Role = 'app'
    )
    $Process.Refresh()
    if ($Process.HasExited) { throw "process $($Process.Id) exited before it could be tracked" }
    $record = [pscustomobject]@{
        Id               = $Process.Id
        CreationUtcTicks = $Process.StartTime.ToUniversalTime().Ticks
        Name             = $Process.ProcessName
        Role             = $Role
        Process          = $Process
    }
    $script:OwnedProcesses.Add($record)
    return $record
}

function Start-OwnedApp {
    param(
        [Parameter(Mandatory)][string]$Exe,
        [Parameter(Mandatory)][string]$DataDir,
        [string]$WebViewDir,
        [hashtable]$Extra = @{},
        [string]$StderrPath,
        [string]$StdoutPath
    )
    $exePath = (Resolve-Path -LiteralPath $Exe).Path
    $info = Get-Item -LiteralPath $exePath
    if (-not $info.Name.Equals('system-doctor.exe', [StringComparison]::OrdinalIgnoreCase)) {
        throw "refusing to launch $exePath`: it is not the System Doctor host"
    }
    Set-AcceptanceEnvironment -DataDir $DataDir -WebViewDir $WebViewDir -Extra $Extra
    Assert-AppDataIsolation -DataDir $DataDir | Out-Null
    $arguments = @{ FilePath = $exePath; PassThru = $true }
    if ($StderrPath) { $arguments.RedirectStandardError = $StderrPath }
    if ($StdoutPath) { $arguments.RedirectStandardOutput = $StdoutPath }
    $process = Start-Process @arguments
    $null = $process.Handle
    Register-OwnedProcess -Process $process -Role 'app' | Out-Null
    return $process
}

function Get-OwnedProcessRecord {
    param([Parameter(Mandatory)][int]$ProcessId)
    foreach ($record in $script:OwnedProcesses) {
        if ($record.Id -eq $ProcessId) { return $record }
    }
    return $null
}

function Get-OwnedRootIds {
    $ids = @()
    foreach ($record in $script:OwnedProcesses) {
        $live = Get-Process -Id $record.Id -ErrorAction SilentlyContinue
        if ($null -eq $live) { continue }
        if ($live.StartTime.ToUniversalTime().Ticks -eq $record.CreationUtcTicks) {
            $ids += $record.Id
        }
    }
    return $ids
}

function Get-OwnedWebViewProcessIds {
    param([int[]]$RootIds)
    if ($null -eq $RootIds -or $RootIds.Count -eq 0) { return @() }
    $all = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue)
    if ($all.Count -eq 0) { return @() }
    $parents = @{}
    foreach ($process in $all) { $parents[[int]$process.ProcessId] = [int]$process.ParentProcessId }
    $rootSet = @{}
    foreach ($id in $RootIds) { $rootSet[[int]$id] = $true }
    $owned = @()
    foreach ($process in $all) {
        $id = [int]$process.ProcessId
        $current = $id
        for ($depth = 0; $depth -lt 8; $depth++) {
            if (-not $parents.ContainsKey($current)) { break }
            $parent = $parents[$current]
            if ($rootSet.ContainsKey($parent)) { $owned += $id; break }
            if ($parent -eq 0 -or $parent -eq $current) { break }
            $current = $parent
        }
    }
    return $owned
}

function Wait-ProcessExit {
    param(
        [Parameter(Mandatory)][System.Diagnostics.Process]$Process,
        [int]$TimeoutSeconds = 15
    )
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $Process.Refresh()
        if ($Process.HasExited) { return $true }
        Start-Sleep -Milliseconds 200
    }
    $Process.Refresh()
    return $Process.HasExited
}

# Graceful shutdown only. Requests that the tracked process's main window close
# and never terminates it. A request that does not succeed leaves the process
# untouched and says so; callers record the failure in their result.
function Stop-OwnedProcess {
    param($Process)
    $result = [pscustomobject]@{ Id = $null; Closed = $false; Requested = $false; Message = '' }
    if ($null -eq $Process) {
        $result.Message = 'no process was supplied'
        return $result
    }
    $id = [int]$Process.Id
    $result.Id = $id
    $record = Get-OwnedProcessRecord -ProcessId $id
    if ($null -eq $record) {
        throw ('refusing to stop process ' + $id + ': this harness did not launch it')
    }
    $Process.Refresh()
    if ($Process.HasExited) {
        $result.Closed = $true
        $result.Message = 'already exited'
        return $result
    }
    $live = Get-Process -Id $id -ErrorAction SilentlyContinue
    if ($null -eq $live) {
        $result.Closed = $true
        $result.Message = 'already exited'
        return $result
    }
    if ($live.StartTime.ToUniversalTime().Ticks -ne $record.CreationUtcTicks) {
        throw ('refusing to stop process ' + $id + ': creation time does not match the launched process')
    }
    if ($live.ProcessName -ne $record.Name) {
        throw ('refusing to stop process ' + $id + ': name ' + $live.ProcessName + ' does not match ' + $record.Name)
    }
    try {
        $result.Requested = $Process.CloseMainWindow()
    } catch {
        $result.Requested = $false
        $result.Message = ('graceful close request failed: ' + $_)
    }
    if ($result.Requested) {
        $result.Closed = Wait-ProcessExit -Process $Process -TimeoutSeconds 15
    }
    if ($result.Closed) {
        $result.Message = 'closed gracefully'
    } elseif (-not $result.Message) {
        $result.Message = ('graceful close did not exit process ' + $id + ' within 15s; process left untouched')
        Write-Warning $result.Message
    }
    return $result
}

function Assert-NoPurgeAction {
    param([string]$Action)
    if ($Action -like 'purge*' -or $Action -like '*permanent*') {
        throw "irreversible purge action '$Action' is not permitted in acceptance"
    }
}


# Ownership-scoped replacement for the marker-based enumeration in spike-lib.
# Callers may not fall back to matching unrelated WebView2 instances.
$script:KnownWebViewIds = @()

function Get-AppWebViewProcessIds {
    param([string]$Marker = '')
    foreach ($id in @(Get-OwnedWebViewProcessIds -RootIds @(Get-OwnedRootIds))) {
        if ($script:KnownWebViewIds -notcontains $id) { $script:KnownWebViewIds += $id }
    }
    $alive = @()
    foreach ($id in @($script:KnownWebViewIds)) {
        $live = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($null -ne $live -and $live.ProcessName -eq 'msedgewebview2') { $alive += $id }
    }
    return $alive
}
