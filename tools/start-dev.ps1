<#
.SYNOPSIS
  Memory Atlas local development startup (Windows side).

.DESCRIPTION
  Codifies the sequence in docs/implementation/MVP-03B-OPERATIONAL-GUIDE.md
  and docs/operations/LOCAL-DEVELOPMENT-STARTUP.md: Windows Ollama check ->
  Ollama relay -> Python AI worker -> ma-auth serve, waiting on /healthz,
  /health and /ready. The frontend is skipped by default; pass -WithFrontend
  to also start `pnpm dev --host 127.0.0.1` after the backend is healthy and
  ready.

  Stop with Ctrl-C or `-Stop`. Shutdown runs in reverse order: frontend (if
  started), server (with >=12s graceful drain), Python worker, relay.

  The script never builds by default. Pass -Build to run the mandated
  one-job build for BOTH ma-auth and ma-mcp with --features vector-index.
  Note: on this host native Windows Rust execution is blocked by Application
  Control; building/running inside WSL with tools/start-dev.sh is the
  supported path (see LOCAL-INSTALL.md).

  When no Windows ma-auth.exe is found, the server and Python worker are
  delegated automatically to tools/start-dev.sh inside WSL (Ubuntu-24.04);
  the Ollama relay still starts here on Windows. Pass -NoWSL to force the
  native Windows path (and its prerequisite failure when no ma-auth.exe
  exists). Before starting anything, endpoints are probed: an already
  healthy and ready deployment serving the SAME data root exits 0 as already
  running; a server serving a DIFFERENT data root or a foreign/broken
  process fails closed without killing it.

.PARAMETER DataRoot
  Deployment root. In WSL delegation mode, omit to use the WSL default
  (~/.memory-atlas/dev or ~/.memory-atlas/dev3), or pass a single-quoted
  WSL path such as '~/.memory-atlas/dev3' or '/home/<user>/.memory-atlas/dev3'.

.PARAMETER Port
  Server port (default 9013; alias: -BackendPort).

.PARAMETER FrontendPort
  Frontend Vite port override (default from -Origin or 9003).

.PARAMETER AiPort
  Python AI worker port (default 14320; alias: -WorkerPort).

.PARAMETER RelayPort
  Windows Ollama relay listen port (default 11435).

.PARAMETER Build
  Build both ma-auth and ma-mcp with --features vector-index first (one job).

.PARAMETER Stop
  Stop only the tracked Memory Atlas stack on the requested backend port
  and wait for clean port release.

.PARAMETER Restart
  Stop the tracked stack on the requested backend port, wait for clean port
  release, and start it cleanly.

.PARAMETER Python
  Python interpreter for the AI worker (default: venv under the user profile).

.PARAMETER Gateway
  Host address the Ollama relay binds (the WSL vEthernet/gateway address).
  Auto-detected when omitted.

.PARAMETER NoRelay
  Do not start the Ollama relay (assume it is already running).

.PARAMETER NoAI
  Do not start the Python worker or the relay.

.PARAMETER NoWSL
  Never delegate to WSL. Only the native Windows path runs; without a
  Windows ma-auth.exe this fails at the prerequisite stage.

.EXAMPLE
  powershell -File tools\start-dev.ps1 -DataRoot '~/.memory-atlas/dev3' -WithFrontend
.EXAMPLE
  powershell -File tools\start-dev.ps1 -BackendPort 9213 -FrontendPort 9203 -WorkerPort 14420 -RelayPort 11535 -DataRoot '/tmp/ma-iso' -NoAI
.EXAMPLE
  powershell -File tools\start-dev.ps1 -BackendPort 9213 -Stop
#>
[CmdletBinding()]
param(
    [string]$DataRoot = '',
    [Alias('BackendPort')][string]$Port = '9013',
    [string]$Origin = 'http://127.0.0.1:9003',
    [int]$FrontendPort = 0,
    [Alias('WorkerPort')][string]$AiPort = '14320',
    [string]$RelayPort = '',
    [string]$Python = '',
    [string]$AiVenv = '',
    [string]$Gateway = '',
    [string]$Token = '',
    [switch]$Build,
    [switch]$Stop,
    [switch]$Restart,
    [switch]$WithFrontend,
    [switch]$SkipFrontend,
    [switch]$NoRelay,
    [switch]$NoAI,
    [switch]$NoWSL
)

$ErrorActionPreference = 'Stop'
$RepoRoot = Split-Path -Parent $PSScriptRoot

$ExplicitDataRoot = if ($DataRoot) { $DataRoot } elseif ($env:MA_DATA_ROOT) { $env:MA_DATA_ROOT } else { '' }
$ExplicitDataRoot = $ExplicitDataRoot.Trim()
if ($ExplicitDataRoot.Length -ge 2 -and $ExplicitDataRoot.StartsWith("'") -and $ExplicitDataRoot.EndsWith("'")) {
    $ExplicitDataRoot = $ExplicitDataRoot.Substring(1, $ExplicitDataRoot.Length - 2)
}
if (-not $Token) {
    $Token = if ($env:AI_INTERNAL_TOKEN) { $env:AI_INTERNAL_TOKEN } else { 'local-dev-token' }
}
if (-not $RelayPort) {
    $RelayPort = if ($env:MA_OLLAMA_RELAY_PORT) { $env:MA_OLLAMA_RELAY_PORT } else { '11435' }
}
$OllamaTargetPort = if ($env:MA_OLLAMA_PORT) { $env:MA_OLLAMA_PORT } else { '11434' }
$LogDir = if ($env:MA_LOG_DIR) { $env:MA_LOG_DIR } else { Join-Path $HOME '.cache\memory-atlas\logs' }
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null

$OriginWasExplicit = $PSBoundParameters.ContainsKey('Origin')
$FrontendPortWasExplicit = ($PSBoundParameters.ContainsKey('FrontendPort') -and $FrontendPort -gt 0)
if ($FrontendPortWasExplicit -and -not $OriginWasExplicit) {
    $Origin = "http://127.0.0.1:${FrontendPort}"
}
$OriginUri = [Uri]$Origin
$ResolvedFrontendPort = if ($FrontendPortWasExplicit) {
    $FrontendPort
} elseif ($OriginUri.Port -gt 0) {
    $OriginUri.Port
} else {
    9003
}
$WantFrontend = ($WithFrontend -and -not $SkipFrontend)

$EnvStateFile = Join-Path $LogDir "state-${Port}.env"
$WinStateFile = Join-Path $LogDir "state-${Port}.win.json"

function Fail([string]$Message) {
    Write-Host "start-dev.ps1: $Message" -ForegroundColor Red
    exit 1
}

function Print-BuildCommands {
    @"
Build the standalone server and stdio bridge (one job, from the repo core\ directory):

  `$env:CARGO_BUILD_JOBS = '1'
  `$env:CARGO_TARGET_DIR = '$HOME\.cache\memory-atlas\cargo-target'
  `$env:CARGO_PROFILE_DEV_DEBUG = '0'
  `$env:CARGO_PROFILE_TEST_DEBUG = '0'
  `$env:CARGO_INCREMENTAL = '0'
  cargo build --locked -p ma-server --bin ma-auth --bin ma-mcp --features vector-index

or re-run this script with -Build. On this host, prefer the WSL build
(tools/start-dev.sh --build); native Windows Rust may be blocked.
"@
}

function Find-Binary {
    if ($env:MA_AUTH_BIN -and (Test-Path $env:MA_AUTH_BIN)) { return $env:MA_AUTH_BIN }
    $targetDir = $env:CARGO_TARGET_DIR
    $candidates = @()
    if ($targetDir) { $candidates += (Join-Path $targetDir 'debug\ma-auth.exe') }
    $candidates += (Join-Path $HOME '.cache\memory-atlas\cargo-target\debug\ma-auth.exe')
    $candidates += (Join-Path $RepoRoot 'core\target\debug\ma-auth.exe')
    $candidates += (Join-Path $RepoRoot 'core\target\release\ma-auth.exe')
    foreach ($candidate in $candidates) {
        if (Test-Path $candidate) { return $candidate }
    }
    return $null
}

function Verify-VectorIndexBinary([string]$BinPath) {
    if ($NoAI) { return }
    $hasLance = $false
    try {
        $hasLance = [bool](Select-String -LiteralPath $BinPath -SimpleMatch 'lancedb' -Quiet -ErrorAction SilentlyContinue)
    } catch {
        $hasLance = $false
    }
    if (-not $hasLance) {
        Fail "server binary '$BinPath' does not include --features vector-index (no lancedb symbols found); rebuild both binaries with -Build (cargo build --locked -p ma-server --bin ma-auth --bin ma-mcp --features vector-index) or pass -NoAI for keyword-only mode"
    }
}

function Invoke-Build {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Fail 'cargo not found on PATH; install Rust via rustup (https://rustup.rs)'
    }
    if (-not $env:CARGO_TARGET_DIR) {
        $env:CARGO_TARGET_DIR = Join-Path $HOME '.cache\memory-atlas\cargo-target'
    }
    $env:CARGO_BUILD_JOBS = '1'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_INCREMENTAL = '0'
    Write-Host 'Building ma-auth and ma-mcp with --features vector-index (one job; this can take a while) ...'
    Push-Location (Join-Path $RepoRoot 'core')
    try {
        cargo build --locked -p ma-server --bin ma-auth --bin ma-mcp --features vector-index
        if ($LASTEXITCODE -ne 0) { Fail 'cargo build failed' }
    } finally {
        Pop-Location
    }
}

function Get-LogTail([string]$LogPath, [int]$MaxLines = 6) {
    if (-not $LogPath -or -not (Test-Path -LiteralPath $LogPath)) { return '' }
    try {
        $lines = Get-Content -LiteralPath $LogPath -Tail $MaxLines -ErrorAction SilentlyContinue |
            Where-Object { $_ -and $_.Trim().Length -gt 0 }
        if (-not $lines) { return '' }
        $joined = ($lines | ForEach-Object { $_.Trim() }) -join ' | '
        $joined = $joined -replace '(?i)(Bearer\s+)\S+', '$1<REDACTED>'
        $joined = $joined -replace '(?i)(token|secret|password)=\S+', '$1=<REDACTED>'
        if ($joined.Length -gt 400) { $joined = $joined.Substring(0, 400) + '...' }
        return $joined
    } catch {
        return ''
    }
}

function Wait-Http([string]$Label, [string]$Url, [int]$TimeoutSec = 30, $Process = $null, [string]$ErrorLog = '') {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if ($Process -and $Process.HasExited) {
            Start-Sleep -Milliseconds 200
            $detail = Get-LogTail $ErrorLog
            $codeText = if ($null -ne $Process.ExitCode) { " (exit $($Process.ExitCode))" } else { '' }
            $suffix = if ($detail) { " : $detail" } else { '' }
            Fail "$Label failed because the process exited early$codeText$suffix (logs: $LogDir)"
        }
        try {
            $response = Invoke-WebRequest -UseBasicParsing -Uri $Url -TimeoutSec 2
            if ($response.StatusCode -eq 200) {
                Write-Host "$Label is up: $Url"
                return
            }
        } catch {
            Start-Sleep -Milliseconds 500
        }
    }
    $detail = Get-LogTail $ErrorLog
    $suffix = if ($detail) { " : $detail" } else { '' }
    Fail "$Label did not become healthy within ${TimeoutSec}s: $Url$suffix (see logs in $LogDir)"
}

function Invoke-TaskKill([int]$ProcessId) {
    # A child that is already exiting makes taskkill write to stderr, which
    # Windows PowerShell turns into a terminating error when redirected here.
    & $env:ComSpec /d /c "taskkill.exe /PID $ProcessId /T /F >nul 2>&1"
}

function Stop-PidTree([int]$ProcessId) {
    if ($ProcessId -le 0) { return }
    $existing = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if (-not $existing) { return }
    $taskkill = Get-Command taskkill.exe -ErrorAction SilentlyContinue
    if ($taskkill) {
        Invoke-TaskKill $ProcessId
    } else {
        Stop-Process -Id $ProcessId -Force -ErrorAction SilentlyContinue
    }
}

function Stop-Proc($Process) {
    if ($Process -and -not $Process.HasExited) {
        # Terminate the spawned process tree on Windows so wrappers like
        # pnpm.cmd -> cmd.exe -> vite(node.exe) never leave stale listeners.
        $taskkill = Get-Command taskkill.exe -ErrorAction SilentlyContinue
        if ($taskkill) {
            Invoke-TaskKill $Process.Id
            $null = $Process.WaitForExit(5000)
        } else {
            Stop-Process -Id $Process.Id -ErrorAction SilentlyContinue
            $null = $Process.WaitForExit(5000)
            if (-not $Process.HasExited) {
                Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
            }
        }
    }
}

function Find-Gateway {
    if ($Gateway) { return $Gateway }
    $preferred = Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue |
        Where-Object { $_.IPAddress -notlike '127.*' -and ($_.InterfaceAlias -like '*vEthernet*' -or $_.InterfaceAlias -like '*WSL*') } |
        Select-Object -First 1 -ExpandProperty IPAddress
    if ($preferred) { return $preferred }
    return (Get-NetIPAddress -AddressFamily IPv4 -ErrorAction SilentlyContinue |
        Where-Object { $_.IPAddress -notlike '127.*' -and $_.IPAddress -notlike '169.254.*' } |
        Select-Object -First 1 -ExpandProperty IPAddress)
}

function Get-HttpResult([string]$Url) {
    try {
        $response = Invoke-WebRequest -UseBasicParsing -Uri $Url -TimeoutSec 2 -MaximumRedirection 0
        return [PSCustomObject]@{ Status = [int]$response.StatusCode; Body = [string]$response.Content }
    } catch {
        $resp = $_.Exception.Response
        if ($resp) {
            return [PSCustomObject]@{ Status = [int]$resp.StatusCode; Body = '' }
        }
        return [PSCustomObject]@{ Status = 0; Body = '' }
    }
}

function Get-HttpBody([string]$Url) {
    $res = Get-HttpResult $Url
    if ($res.Status -eq 200) { return $res.Body }
    return $null
}

function Assert-WindowsOllamaReachable {
    if ($NoAI) { return }
    $ollamaUrl = "http://127.0.0.1:${OllamaTargetPort}/api/version"
    $res = Get-HttpResult $ollamaUrl
    if ($res.Status -ne 200) {
        Fail "stage=ollama-precheck url=$ollamaUrl logs=$LogDir : Windows Ollama is not reachable (HTTP $($res.Status)). Start Ollama on Windows (verify with: Invoke-WebRequest $ollamaUrl) or pass -NoAI to run without semantic indexing"
    }
    Write-Host "Windows Ollama is reachable: $ollamaUrl"
}

function Test-BackendReady([string]$HealthUrl, [string]$ReadyUrl) {
    $healthBody = Get-HttpBody $HealthUrl
    if (-not ($healthBody -and $healthBody -match 'memory-atlas')) { return $false }
    $readyBody = Get-HttpBody $ReadyUrl
    return ($readyBody -and $readyBody -match 'ready')
}

function Test-FrontendProxyReady([string]$OriginUrl) {
    $base = $OriginUrl.TrimEnd('/')
    $html = Get-HttpResult "$base/"
    if ($html.Status -ne 200 -or $html.Body -notmatch 'Memory Atlas') { return $false }
    $auth = Get-HttpResult "$base/api/auth/me"
    # 200 (signed in) or 401 (signed out) proves Vite reached the Rust backend.
    # 500/502/503 or 0 indicates a stale frontend with an unreachable backend.
    return ($auth.Status -eq 200 -or $auth.Status -eq 401)
}

function Wait-FrontendReady([string]$OriginUrl, [int]$TimeoutSec = 30, $Process = $null, [string]$ErrorLog = '', $BackendProcess = $null) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if ($BackendProcess -and $BackendProcess.HasExited) {
            Fail "Backend exited while waiting for frontend readiness at $OriginUrl (logs: $LogDir)"
        }
        if ($Process -and $Process.HasExited) {
            Start-Sleep -Milliseconds 200
            $detail = Get-LogTail $ErrorLog
            $codeText = if ($null -ne $Process.ExitCode) { " (exit $($Process.ExitCode))" } else { '' }
            $suffix = if ($detail) { " : $detail" } else { '' }
            Fail "Frontend exited early$codeText$suffix (logs: $LogDir)"
        }
        if (Test-FrontendProxyReady $OriginUrl) {
            Write-Host "Frontend is up and proxy-verified: $OriginUrl"
            return
        }
        Start-Sleep -Milliseconds 500
    }
    $detail = Get-LogTail $ErrorLog
    $suffix = if ($detail) { " : $detail" } else { '' }
    Fail "Frontend did not become ready with working /api/auth/me proxy within ${TimeoutSec}s: $OriginUrl$suffix (logs: $LogDir)"
}

function Test-PortFree([int]$CheckPort) {
    $listener = $null
    try {
        $listener = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, $CheckPort)
        $listener.ExclusiveAddressUse = $true
        $listener.Start()
        return $true
    } catch {
        return $false
    } finally {
        if ($listener) { $listener.Stop() }
    }
}

function Wait-PortFree([int]$CheckPort, [int]$TimeoutSec = 15) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if (Test-PortFree $CheckPort) { return $true }
        Start-Sleep -Milliseconds 200
    }
    return (Test-PortFree $CheckPort)
}

function Test-TcpOpen([string]$HostAddr, [int]$CheckPort) {
    $client = $null
    try {
        $client = New-Object System.Net.Sockets.TcpClient
        $async = $client.BeginConnect($HostAddr, $CheckPort, $null, $null)
        if ($async.AsyncWaitHandle.WaitOne(500, $false) -and $client.Connected) {
            $client.EndConnect($async)
            return $true
        }
        return $false
    } catch {
        return $false
    } finally {
        if ($client) { $client.Close() }
    }
}

function Quote-Bash([string]$Value) {
    $sq = [string][char]39
    $bs = [string][char]92
    $escaped = $Value.Replace($sq, $sq + $bs + $sq + $sq)
    return $sq + $escaped + $sq
}

function Quote-WindowsArg([string]$Value) {
    if ($Value -eq '') { return '""' }
    if ($Value -notmatch '[\s"]') { return $Value }
    $dq = [string][char]34
    $bs = [string][char]92
    $result = $dq
    $i = 0
    while ($i -lt $Value.Length) {
        if ($Value[$i] -eq $bs) {
            $run = 0
            while ($i -lt $Value.Length -and $Value[$i] -eq $bs) { $run++; $i++ }
            if ($i -ge $Value.Length) {
                $result += $bs * ($run * 2)
            } elseif ($Value[$i] -eq $dq) {
                $result += ($bs * ($run * 2 + 1)) + $dq
                $i++
            } else {
                $result += $bs * $run
            }
        } elseif ($Value[$i] -eq $dq) {
            $result += $bs + $dq
            $i++
        } else {
            $result += $Value[$i]
            $i++
        }
    }
    return $result + $dq
}

$script:CachedWslHome = $null
function Get-WslHome {
    if ($script:CachedWslHome) { return $script:CachedWslHome }
    $wslExe = Get-Command wsl.exe -ErrorAction SilentlyContinue
    if (-not $wslExe) { return $null }
    try {
        $out = (& $wslExe.Source -d Ubuntu-24.04 --exec bash -c 'printf %s "$HOME"' 2>$null)
        if ($LASTEXITCODE -eq 0 -and $out) {
            $script:CachedWslHome = ([string]$out).Trim()
            return $script:CachedWslHome
        }
    } catch {
        return $null
    }
    return $null
}

function ConvertTo-WslPath([string]$Path, [string]$WslHome = '') {
    if (-not $Path) { return $null }
    if ($Path -match '^/') { return $Path.TrimEnd('/') }
    if ($Path -eq '~') {
        if ($WslHome) { return $WslHome.TrimEnd('/') }
        return $null
    }
    if ($Path -match '^~[/\\](.*)$') {
        if (-not $WslHome) { return $null }
        return ($WslHome.TrimEnd('/') + '/' + ($Matches[1] -replace '\\', '/')).TrimEnd('/')
    }
    $posix = $Path -replace '\\', '/'
    if ($posix -match '^([A-Za-z]):/(.*)$') {
        return ('/mnt/' + $Matches[1].ToLower() + '/' + $Matches[2]).TrimEnd('/')
    }
    if ($posix -match '^([A-Za-z]):$') {
        return '/mnt/' + $Matches[1].ToLower()
    }
    return $null
}

function Read-EnvState([string]$Path) {
    $map = @{}
    if (-not (Test-Path -LiteralPath $Path)) { return $map }
    try {
        foreach ($line in (Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue)) {
            if (-not $line) { continue }
            $idx = $line.IndexOf('=')
            if ($idx -gt 0) {
                $k = $line.Substring(0, $idx).Trim()
                $v = $line.Substring($idx + 1).Trim()
                $map[$k] = $v
            }
        }
    } catch {
        return @{}
    }
    return $map
}

function Read-WinState([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    try {
        return (Get-Content -LiteralPath $Path -Raw -ErrorAction Stop | ConvertFrom-Json)
    } catch {
        return $null
    }
}

function Write-WinState($Payload) {
    $json = $Payload | ConvertTo-Json -Depth 4
    [System.IO.File]::WriteAllText($WinStateFile, $json + "`n", (New-Object System.Text.UTF8Encoding($false)))
}

function Write-NativeEnvState([hashtable]$Values) {
    $lines = @(
        "PORT=$($Values.Port)",
        "DATA_ROOT=$($Values.DataRoot)",
        "BIN=$($Values.Bin)",
        "SCRIPT_PID=$PID",
        "SERVER_PID=$($Values.ServerPid)",
        "WORKER_PID=$($Values.WorkerPid)",
        "RELAY_PID=$($Values.RelayPid)",
        "FRONTEND_PID=$($Values.FrontendPid)",
        "WORKER_PORT=$($Values.WorkerPort)",
        "FRONTEND_PORT=$($Values.FrontendPort)",
        "RELAY_PORT=$($Values.RelayPort)",
        "ORIGIN=$($Values.Origin)"
    )
    [System.IO.File]::WriteAllText($EnvStateFile, (($lines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
}

function Normalize-ComparableDataRoot([string]$RawPath) {
    if (-not $RawPath) { return '' }
    $trimmed = $RawPath.Trim()
    if ($trimmed -match '^/' -or $trimmed -match '^~') {
        $wslHome = Get-WslHome
        $converted = ConvertTo-WslPath $trimmed $wslHome
        if ($converted) { return $converted.TrimEnd('/') }
        return $trimmed.TrimEnd('/')
    }
    try {
        $full = [System.IO.Path]::GetFullPath($trimmed).TrimEnd('\', '/')
        return $full.ToLowerInvariant()
    } catch {
        return $trimmed.TrimEnd('\', '/').ToLowerInvariant()
    }
}

function Resolve-RequestedDataRootForCompare {
    if ($ExplicitDataRoot) {
        return Normalize-ComparableDataRoot $ExplicitDataRoot
    }
    $nativeBin = Find-Binary
    if ($nativeBin -or $NoWSL) {
        $devCandidate = Join-Path $HOME '.memory-atlas\dev'
        $dev3Candidate = Join-Path $HOME '.memory-atlas\dev3'
        if (Test-Path (Join-Path $devCandidate 'accounts.sqlite3')) { return Normalize-ComparableDataRoot $devCandidate }
        if (Test-Path (Join-Path $dev3Candidate 'accounts.sqlite3')) { return Normalize-ComparableDataRoot $dev3Candidate }
        return Normalize-ComparableDataRoot $devCandidate
    }
    $wslHome = Get-WslHome
    if ($wslHome) {
        $wslExe = Get-Command wsl.exe -ErrorAction SilentlyContinue
        if ($wslExe) {
            $detected = (& $wslExe.Source -d Ubuntu-24.04 --exec bash -c 'if [ -f "$HOME/.memory-atlas/dev/accounts.sqlite3" ]; then printf %s "$HOME/.memory-atlas/dev"; elif [ -f "$HOME/.memory-atlas/dev3/accounts.sqlite3" ]; then printf %s "$HOME/.memory-atlas/dev3"; else printf %s "$HOME/.memory-atlas/dev"; fi' 2>$null)
            if ($LASTEXITCODE -eq 0 -and $detected) {
                return Normalize-ComparableDataRoot ([string]$detected)
            }
        }
    }
    return ''
}

function Get-RunningDataRoot {
    $envState = Read-EnvState $EnvStateFile
    if ($envState.ContainsKey('DATA_ROOT') -and $envState['DATA_ROOT']) {
        return Normalize-ComparableDataRoot $envState['DATA_ROOT']
    }
    $winState = Read-WinState $WinStateFile
    if ($winState -and $winState.DataRoot) {
        return Normalize-ComparableDataRoot ([string]$winState.DataRoot)
    }
    if (-not $NoWSL) {
        $wslExe = Get-Command wsl.exe -ErrorAction SilentlyContinue
        if ($wslExe) {
            $probeCmd = "ps -eo args 2>/dev/null | awk -v pat='127\\.0\\.0\\.1:${Port}([[:space:]]|$)' '/ma-auth/ && /serve/ && `$0 ~ pat { for (i=1; i<NF; i++) { if (`$i == `"--data-root`") { print `$(i+1); exit } } }'"
            $out = (& $wslExe.Source -d Ubuntu-24.04 --exec bash -c $probeCmd 2>$null)
            if ($LASTEXITCODE -eq 0 -and $out) {
                return Normalize-ComparableDataRoot ([string]$out)
            }
        }
    }
    return ''
}

# Always use --exec: with "--" wsl.exe runs the command through the login shell
# first, which expands variables such as $waited to nothing. That made the drain
# loop end at once, so every stop sent SIGKILL instead of a graceful shutdown.
function Start-WslProcess {
    param(
        [Parameter(Mandatory = $true)][string[]]$WslArgumentList,
        [string]$StdOutLog = '',
        [string]$StdErrLog = ''
    )
    $wslExe = Get-Command wsl.exe -ErrorAction SilentlyContinue
    if (-not $wslExe) { return $null }
    $joinedArgs = ($WslArgumentList | ForEach-Object { Quote-WindowsArg $_ }) -join ' '
    $startParams = @{
        FilePath     = $wslExe.Source
        ArgumentList = @($joinedArgs)
        WindowStyle  = 'Hidden'
        PassThru     = $true
    }
    if ($StdOutLog) { $startParams.RedirectStandardOutput = $StdOutLog }
    if ($StdErrLog) { $startParams.RedirectStandardError = $StdErrLog }
    return Start-Process @startParams
}

function Stop-WslProcessGroup([string]$PidFileWin) {
    if (-not $PidFileWin -or -not (Test-Path -LiteralPath $PidFileWin)) { return }
    $pgidText = ''
    try { $pgidText = (Get-Content -LiteralPath $PidFileWin -Raw -ErrorAction Stop).Trim() } catch { return }
    if ($pgidText -notmatch '^\d+$') { return }
    Write-Host "Stopping the WSL run gracefully (leader/group $pgidText, up to 15s drain before SIGKILL) ..."
    # Signal the start-dev.sh leader with SIGTERM so its cleanup() trap drains
    # ma-auth serve (>=12s) and stops the setsid Python AI worker cleanly.
    $termCommand = "kill -TERM $pgidText 2>/dev/null || kill -TERM -- -$pgidText 2>/dev/null || true; waited=0; while [ `"`$waited`" -lt 150 ]; do if ! kill -0 $pgidText 2>/dev/null; then break; fi; sleep 0.1; waited=`$((waited + 1)); done; if kill -0 $pgidText 2>/dev/null; then kill -KILL -- -$pgidText 2>/dev/null || kill -KILL $pgidText 2>/dev/null || true; fi; true"
    $termProcess = Start-WslProcess -WslArgumentList @('-d', 'Ubuntu-24.04', '--exec', 'bash', '-c', $termCommand)
    if ($termProcess) {
        $null = $termProcess.WaitForExit(25000)
        if (-not $termProcess.HasExited) { Stop-Proc $termProcess }
    }
}

function Stop-WslRun {
    Stop-WslProcessGroup $wslPidFileWin
    if ($wslProcess -and -not $wslProcess.HasExited) {
        $null = $wslProcess.WaitForExit(15000)
    }
}

function Stop-TrackedStack {
    $winState = Read-WinState $WinStateFile
    $hasEnvState = Test-Path -LiteralPath $EnvStateFile

    if (-not $winState -and -not $hasEnvState) {
        if (-not (Test-PortFree ([int]$Port))) {
            Fail "stage=stop port=$Port logs=$LogDir : port $Port is in use, but no tracked state file ($WinStateFile or $EnvStateFile) exists; refusing to kill an untracked process"
        }
        Write-Host "No tracked Memory Atlas stack is running on port $Port."
        return
    }

    Write-Host "Stopping tracked Memory Atlas stack on port $Port ..."

    if ($winState -and $winState.FrontendPid) {
        Stop-PidTree ([int]$winState.FrontendPid)
    }

    if ($hasEnvState -and -not $NoWSL) {
        $wslExe = Get-Command wsl.exe -ErrorAction SilentlyContinue
        $wslHome = Get-WslHome
        $wslRepoRoot = ConvertTo-WslPath $RepoRoot $wslHome
        $wslLogDir = ConvertTo-WslPath $LogDir $wslHome
        if ($wslExe -and $wslRepoRoot -and $wslLogDir) {
            $stopCmd = 'MA_LOG_DIR=' + (Quote-Bash $wslLogDir) + ' bash ' + (Quote-Bash ($wslRepoRoot + '/tools/start-dev.sh')) + ' --stop --backend-port ' + (Quote-Bash ([string]$Port))
            $stopProc = Start-WslProcess -WslArgumentList @('-d', 'Ubuntu-24.04', '--exec', 'bash', '-c', $stopCmd)
            if ($stopProc) {
                $null = $stopProc.WaitForExit(30000)
                if (-not $stopProc.HasExited) { Stop-Proc $stopProc }
            }
        }
    }

    if ($winState) {
        if ($winState.WslPidFile) { Stop-WslProcessGroup ([string]$winState.WslPidFile) }
        if ($winState.ServerPid) { Stop-PidTree ([int]$winState.ServerPid) }
        if ($winState.WslPid) { Stop-PidTree ([int]$winState.WslPid) }
        if ($winState.WorkerPid) { Stop-PidTree ([int]$winState.WorkerPid) }
        if ($winState.RelayPid) { Stop-PidTree ([int]$winState.RelayPid) }
        if ($winState.WslWrapper) { Remove-Item -LiteralPath ([string]$winState.WslWrapper) -ErrorAction SilentlyContinue }
        if ($winState.WslPidFile) { Remove-Item -LiteralPath ([string]$winState.WslPidFile) -ErrorAction SilentlyContinue }
    }

    if (-not (Wait-PortFree ([int]$Port) 15)) {
        Fail "stage=stop port=$Port logs=$LogDir : port $Port remained in use after stopping tracked processes"
    }

    Remove-Item -LiteralPath $WinStateFile -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $EnvStateFile -ErrorAction SilentlyContinue
    Write-Host "Stopped tracked Memory Atlas stack on port $Port (port released)."
}

if ($Stop) {
    Stop-TrackedStack
    exit 0
}

if ($Restart) {
    Stop-TrackedStack
}

# --- port prechecks (before starting anything, including a build) --------
# Health + readiness probe first: a healthy and ready deployment serving the
# SAME data root converges to exit 0 without starting duplicate processes.
# A server serving a DIFFERENT data root fails closed.

$ServerHealthUrl = "http://127.0.0.1:${Port}/health"
$ServerReadyUrl = "http://127.0.0.1:${Port}/ready"
$AiHealthUrl = "http://127.0.0.1:${AiPort}/healthz"
$ServerReused = $false
$AiReused = $false
$FrontendReused = $false

if (Test-BackendReady $ServerHealthUrl $ServerReadyUrl) {
    $requestedNorm = Resolve-RequestedDataRootForCompare
    $runningNorm = Get-RunningDataRoot
    if ($runningNorm -and $requestedNorm -and ($runningNorm -ne $requestedNorm)) {
        Fail "stage=precheck port=$Port url=$ServerHealthUrl logs=$LogDir : port $Port is already serving a DIFFERENT data root ('$runningNorm'), requested '$requestedNorm'; refusing to reuse. Stop it with -Stop -BackendPort $Port or choose a different -BackendPort"
    } elseif ($ExplicitDataRoot -and -not $runningNorm) {
        Fail "stage=precheck port=$Port url=$ServerHealthUrl logs=$LogDir : port $Port is already serving Memory Atlas, but its data root could not be verified against requested '$requestedNorm' (no state file at $EnvStateFile); refusing to reuse"
    }

    if ($Build) {
        Fail "stage=precheck port=$Port url=$ServerHealthUrl logs=$LogDir : server already running; stop it (-Stop or -Restart) before -Build"
    }
    $ServerReused = $true
    if (-not $WantFrontend) {
        Write-Host "Memory Atlas backend is already running and ready: $ServerHealthUrl (ready: $ServerReadyUrl, logs: $LogDir)"
        exit 0
    }
    if (Test-FrontendProxyReady $Origin) {
        Write-Host "Memory Atlas is already running and ready: frontend=$Origin backend=$ServerHealthUrl (logs: $LogDir)"
        exit 0
    }
    if (-not (Test-PortFree $ResolvedFrontendPort)) {
        Fail "stage=precheck port=$ResolvedFrontendPort url=$Origin logs=$LogDir : port is in use, but frontend proxy check ($Origin/api/auth/me) failed; refusing to kill the existing owner"
    }
    Write-Host "Backend is already running and ready at $ServerHealthUrl; starting frontend only on $Origin ..."
} else {
    if (-not (Test-PortFree ([int]$Port))) {
        Fail "stage=precheck port=$Port url=$ServerHealthUrl logs=$LogDir : port is in use by a process that did not answer both /health and /ready for Memory Atlas; refusing to start and not killing it"
    }
    if (-not $NoAI) {
        $aiBody = Get-HttpBody $AiHealthUrl
        if ($aiBody) {
            $AiReused = $true
            Write-Host "Reusing the Python AI worker already healthy at $AiHealthUrl"
        } elseif (-not (Test-PortFree ([int]$AiPort))) {
            Fail "stage=precheck port=$AiPort url=$AiHealthUrl logs=$LogDir : port is in use by a process that did not answer the AI worker health endpoint; refusing to start and not killing it"
        }
    }
}

# --- prerequisites -------------------------------------------------------

$Bin = $null
$UseWsl = $false
$ResolvedDataRootDisplay = ''

if (-not $ServerReused) {
    $Bin = Find-Binary
    if ($Build -and ($Bin -or $NoWSL)) {
        Invoke-Build
        $Bin = Find-Binary
    }
    if (-not $Bin) {
        if ($NoWSL) {
            Print-BuildCommands | Write-Host
            Fail 'ma-auth binary not found (looked in CARGO_TARGET_DIR, the profile cache, and core\target)'
        }
        $UseWsl = $true
        Write-Host 'No Windows ma-auth.exe found; delegating server and Python worker to WSL (Ubuntu-24.04, tools/start-dev.sh). The relay stays on Windows.'
    } else {
        Write-Host "Using server binary: $Bin"
        Verify-VectorIndexBinary $Bin
    }

    if (-not $UseWsl) {
        if ($ExplicitDataRoot) {
            $DataRoot = $ExplicitDataRoot
        } else {
            $devCandidate = Join-Path $HOME '.memory-atlas\dev'
            $dev3Candidate = Join-Path $HOME '.memory-atlas\dev3'
            if (Test-Path (Join-Path $devCandidate 'accounts.sqlite3')) {
                $DataRoot = $devCandidate
            } elseif (Test-Path (Join-Path $dev3Candidate 'accounts.sqlite3')) {
                $DataRoot = $dev3Candidate
            } else {
                $DataRoot = $devCandidate
            }
        }
        if (-not (Test-Path $DataRoot)) {
            Fail "data root does not exist: $DataRoot (run ma-auth init first; see docs\operations\LOCAL-INSTALL.md)"
        }
        if (-not (Test-Path (Join-Path $DataRoot 'accounts.sqlite3'))) {
            Fail "no accounts.sqlite3 under $DataRoot; point -DataRoot at the deployment root or run ma-auth init"
        }
        $ResolvedDataRootDisplay = $DataRoot
    }
}

$relayProcess = $null
$workerProcess = $null
$frontendProcess = $null
$serverProcess = $null
$wslProcess = $null
$wslWrapperWin = $null
$wslPidFileWin = $null
$WinStateOwned = $false
$NativeEnvStateOwned = $false

function Save-CurrentWinState {
    if ($ServerReused) { return }
    $payload = [ordered]@{
        Port         = [int]$Port
        DataRoot     = $ResolvedDataRootDisplay
        Bin          = if ($Bin) { $Bin } else { '' }
        UseWsl       = $UseWsl
        WslPid       = if ($wslProcess) { $wslProcess.Id } else { 0 }
        WslPidFile   = if ($wslPidFileWin) { $wslPidFileWin } else { '' }
        WslWrapper   = if ($wslWrapperWin) { $wslWrapperWin } else { '' }
        FrontendPid  = if ($frontendProcess) { $frontendProcess.Id } else { 0 }
        ServerPid    = if ($serverProcess) { $serverProcess.Id } else { 0 }
        WorkerPid    = if ($workerProcess) { $workerProcess.Id } else { 0 }
        RelayPid     = if ($relayProcess) { $relayProcess.Id } else { 0 }
        FrontendPort = $ResolvedFrontendPort
        WorkerPort   = [int]$AiPort
        RelayPort    = [int]$RelayPort
        Origin       = $Origin
    }
    Write-WinState $payload
    $script:WinStateOwned = $true
    if (-not $UseWsl) {
        Write-NativeEnvState @{
            Port         = $Port
            DataRoot     = $ResolvedDataRootDisplay
            Bin          = if ($Bin) { $Bin } else { '' }
            ServerPid    = if ($serverProcess) { $serverProcess.Id } else { '' }
            WorkerPid    = if ($workerProcess) { $workerProcess.Id } else { '' }
            RelayPid     = if ($relayProcess) { $relayProcess.Id } else { '' }
            FrontendPid  = if ($frontendProcess) { $frontendProcess.Id } else { '' }
            WorkerPort   = $AiPort
            FrontendPort = $ResolvedFrontendPort
            RelayPort    = $RelayPort
            Origin       = $Origin
        }
        $script:NativeEnvStateOwned = $true
    }
}

try {
    if (-not $ServerReused) {
        # --- Windows Ollama reachability + Ollama relay ----------------------
        $bindHost = $null
        if (-not $NoAI) {
            Assert-WindowsOllamaReachable
            $bindHost = Find-Gateway
            if ($AiReused) {
                Write-Host 'Relay not started: the existing AI worker is reused, so its relay is left alone.'
            } elseif (-not $NoRelay) {
                if ($bindHost -and (Test-TcpOpen $bindHost ([int]$RelayPort))) {
                    Write-Host "Reusing existing Ollama relay on ${bindHost}:${RelayPort}"
                } else {
                    $node = Get-Command node -ErrorAction SilentlyContinue
                    if ($node -and $bindHost) {
                        Write-Host "Starting Ollama relay on ${bindHost}:${RelayPort} -> 127.0.0.1:${OllamaTargetPort} ..."
                        $relayArgs = (@((Join-Path $RepoRoot 'tools\ollama-relay.mjs'), $bindHost, [string]$RelayPort, [string]$OllamaTargetPort) | ForEach-Object { Quote-WindowsArg $_ }) -join ' '
                        $relayProcess = Start-Process -FilePath $node.Source `
                            -ArgumentList @($relayArgs) `
                            -RedirectStandardOutput (Join-Path $LogDir "ollama-relay-${RelayPort}.out.log") `
                            -RedirectStandardError (Join-Path $LogDir "ollama-relay-${RelayPort}.err.log") `
                            -WindowStyle Hidden -PassThru
                    } else {
                        Write-Host 'Relay not started (node or gateway address unavailable). Start it manually with:'
                        Write-Host "  node tools\ollama-relay.mjs <gateway> $RelayPort $OllamaTargetPort"
                        Write-Host 'Continuing; embeddings need the relay.'
                    }
                }
            }
        }

        # --- Python AI worker ---------------------------------------------------
        # In WSL mode tools/start-dev.sh inside WSL starts the worker. When a
        # worker is already healthy it is reused and never duplicated.
        if (-not $NoAI -and -not $UseWsl -and -not $AiReused) {
            if (-not $AiVenv) {
                $AiVenv = if ($env:MA_AI_VENV) { $env:MA_AI_VENV } else { Join-Path $HOME '.cache\memory-atlas\ai-venv' }
            }
            if (-not $Python) {
                $Python = Join-Path $AiVenv 'Scripts\python.exe'
                if (-not (Test-Path $Python)) { $Python = Join-Path $AiVenv 'bin\python.exe' }
            }
            if (-not (Test-Path $Python)) {
                Fail @"
Python worker environment not found: $Python
Create it with:
  uv venv `"$HOME\.cache\memory-atlas\ai-venv`" --python 3.12
  uv pip install --python `"$HOME\.cache\memory-atlas\ai-venv\bin\python`" -e `"$RepoRoot\ai`"
"@
            }
            $previousPythonPath = $env:PYTHONPATH
            $env:PYTHONPATH = if ($previousPythonPath) { "$RepoRoot\ai\src;$previousPythonPath" } else { "$RepoRoot\ai\src" }
            $env:AI_INTERNAL_TOKEN = $Token
            $env:AI_EMBEDDING_PROVIDER = 'ollama'
            $env:AI_OLLAMA_BASE_URL = "http://${bindHost}:${RelayPort}"
            $env:AI_OLLAMA_EMBEDDING_MODEL = 'nomic-embed-text'
            $env:AI_EMBEDDING_TIMEOUT_MS = '60000'
            $env:AI_HOST = '127.0.0.1'
            $env:AI_PORT = $AiPort
            $env:AI_ENVIRONMENT = if ($env:AI_ENVIRONMENT) { $env:AI_ENVIRONMENT } else { 'test' }

            $aiErrLog = Join-Path $LogDir "ai-worker-${AiPort}.err.log"
            Write-Host "Starting Python AI worker on 127.0.0.1:${AiPort} ..."
            $workerProcess = Start-Process -FilePath $Python -ArgumentList @('-m', 'memory_atlas_ai') `
                -RedirectStandardOutput (Join-Path $LogDir "ai-worker-${AiPort}.out.log") `
                -RedirectStandardError $aiErrLog `
                -WindowStyle Hidden -PassThru
            Wait-Http 'Python AI worker' "http://127.0.0.1:${AiPort}/healthz" 90 $workerProcess $aiErrLog
        }

        # --- server ---------------------------------------------------------------
        $serverWatchProc = $null
        $serverWatchErrLog = ''
        if ($UseWsl) {
            if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) {
                Fail "stage=wsl-start port=$Port url=$ServerHealthUrl logs=$LogDir : wsl.exe not found on PATH"
            }
            $wslHome = Get-WslHome
            $wslRepoRoot = ConvertTo-WslPath $RepoRoot $wslHome
            $wslLogDir = ConvertTo-WslPath $LogDir $wslHome
            if (-not $wslRepoRoot -or -not $wslLogDir) {
                Fail "stage=wsl-path port=$Port url=$ServerHealthUrl logs=$LogDir : repo and log paths must be Windows drive paths or WSL /... paths"
            }

            $wslDataRoot = $null
            if ($ExplicitDataRoot) {
                $winMaPrefix = Join-Path $HOME '.memory-atlas'
                if ($ExplicitDataRoot.StartsWith($winMaPrefix, [System.StringComparison]::OrdinalIgnoreCase) -and -not (Test-Path -LiteralPath $ExplicitDataRoot)) {
                    $leaf = Split-Path -Leaf $ExplicitDataRoot
                    Fail "stage=wsl-path port=$Port url=$ServerHealthUrl logs=$LogDir : Windows path '$ExplicitDataRoot' does not exist. In PowerShell, unquoted `$HOME expands to Windows $HOME; for a WSL deployment pass single-quoted -DataRoot '~/.memory-atlas/$leaf' or '$wslHome/.memory-atlas/$leaf'"
                }
                $wslDataRoot = ConvertTo-WslPath $ExplicitDataRoot $wslHome
                if (-not $wslDataRoot) {
                    Fail "stage=wsl-path port=$Port url=$ServerHealthUrl logs=$LogDir : -DataRoot '$ExplicitDataRoot' must be a Windows drive path, a WSL /... path, or a single-quoted '~/...' path"
                }
                $ResolvedDataRootDisplay = $wslDataRoot
            } else {
                $ResolvedDataRootDisplay = 'WSL default (~/.memory-atlas/dev or ~/.memory-atlas/dev3)'
            }

            $runId = [Guid]::NewGuid().ToString('N')
            $wslWrapperWin = Join-Path $LogDir "wsl-start-dev-$runId.sh"
            $wslPidFileWin = Join-Path $LogDir "wsl-start-dev-$runId.pid"
            $wslPidFile = ConvertTo-WslPath $wslPidFileWin $wslHome
            $wslWrapper = ConvertTo-WslPath $wslWrapperWin $wslHome
            $forwardArgs = '--backend-port ' + (Quote-Bash ([string]$Port)) +
                ' --frontend-port ' + (Quote-Bash ([string]$ResolvedFrontendPort)) +
                ' --worker-port ' + (Quote-Bash ([string]$AiPort)) +
                ' --relay-port ' + (Quote-Bash ([string]$RelayPort)) +
                ' --origin ' + (Quote-Bash $Origin)
            if ($wslDataRoot) { $forwardArgs = '--data-root ' + (Quote-Bash $wslDataRoot) + ' ' + $forwardArgs }
            if ($NoAI) { $forwardArgs += ' --no-ai' } else { $forwardArgs += ' --no-relay' }
            if ($Build) { $forwardArgs += ' --build' }

            $wslOutLog = Join-Path $LogDir 'wsl.out.log'
            $wslErrLog = Join-Path $LogDir 'wsl.err.log'
            $wrapperLines = @(
                '#!/usr/bin/env bash',
                ('echo $$ > ' + (Quote-Bash $wslPidFile)),
                ('cd ' + (Quote-Bash $wslRepoRoot) + ' || exit 1'),
                ('export AI_INTERNAL_TOKEN=' + (Quote-Bash $Token)),
                ('export MA_AI_PORT=' + (Quote-Bash ([string]$AiPort))),
                ('export MA_OLLAMA_RELAY_PORT=' + (Quote-Bash ([string]$RelayPort))),
                ('export MA_LOG_DIR=' + (Quote-Bash $wslLogDir))
            )
            if ($env:AI_TIMEOUT_MS) {
                $wrapperLines += ('export AI_TIMEOUT_MS=' + (Quote-Bash $env:AI_TIMEOUT_MS))
            }
            if ($env:MA_AUTH_BIN) {
                $wrapperLines += ('export MA_AUTH_BIN=' + (Quote-Bash $env:MA_AUTH_BIN))
            }
            $wrapperLines += ('exec bash ' + (Quote-Bash ($wslRepoRoot + '/tools/start-dev.sh')) + ' ' + $forwardArgs)

            [System.IO.File]::WriteAllText($wslWrapperWin, (($wrapperLines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
            Write-Host "Starting the server via WSL on 127.0.0.1:${Port} (data root: $ResolvedDataRootDisplay); logs in $LogDir ..."
            $wslProcess = Start-WslProcess -WslArgumentList @('-d', 'Ubuntu-24.04', '--exec', 'bash', $wslWrapper) `
                -StdOutLog $wslOutLog -StdErrLog $wslErrLog
            if (-not $wslProcess) {
                Fail "stage=wsl-start port=$Port url=$ServerHealthUrl logs=$LogDir : wsl.exe could not be started"
            }
            Save-CurrentWinState
            $serverWatchProc = $wslProcess
            $serverWatchErrLog = $wslErrLog
        } else {
            Write-Host "Starting ma-auth serve on 127.0.0.1:${Port} (data root: $DataRoot) ..."
            $env:AI_INTERNAL_TOKEN = $Token
            Remove-Item Env:MVP03A_AI_BASE_URL -ErrorAction SilentlyContinue
            if (-not $NoAI) {
                $env:AI_BASE_URL = "http://127.0.0.1:${AiPort}"
                if (-not $env:AI_TIMEOUT_MS) { $env:AI_TIMEOUT_MS = '120000' }
            } else {
                Remove-Item Env:AI_BASE_URL -ErrorAction SilentlyContinue
            }
            $serverLogWin = Join-Path $LogDir "server-${Port}.log"
            $serverErrLogWin = Join-Path $LogDir "server-${Port}.err.log"
            $serverArgs = (@('serve', '--data-root', $DataRoot, '--bind', "127.0.0.1:${Port}", '--origin', $Origin) | ForEach-Object { Quote-WindowsArg $_ }) -join ' '
            $serverProcess = Start-Process -FilePath $Bin `
                -ArgumentList @($serverArgs) `
                -RedirectStandardOutput $serverLogWin `
                -RedirectStandardError $serverErrLogWin `
                -WindowStyle Hidden -PassThru
            Save-CurrentWinState
            $serverWatchProc = $serverProcess
            $serverWatchErrLog = $serverErrLogWin
        }

        # In WSL mode this also covers the AI worker start (27 to 35 s measured,
        # 90 s limit in start-dev.sh). An early process exit still fails at once.
        $serverWaitSec = if ($Build) { 900 } elseif ($UseWsl -and -not $NoAI) { 120 } else { 30 }
        Wait-Http 'Server /health' $ServerHealthUrl $serverWaitSec $serverWatchProc $serverWatchErrLog
        Wait-Http 'Server /ready' $ServerReadyUrl 30 $serverWatchProc $serverWatchErrLog
    }

    # --- frontend (opt-in, started ONLY after backend is healthy and ready) ---
    if ($WantFrontend) {
        if (Test-FrontendProxyReady $Origin) {
            $FrontendReused = $true
            Write-Host "Reusing existing frontend at $Origin (proxy to backend verified)"
        } elseif (-not (Test-PortFree $ResolvedFrontendPort)) {
            Fail "stage=frontend-precheck port=$ResolvedFrontendPort url=$Origin logs=$LogDir : port is in use by a process that did not pass frontend/proxy verification ($Origin/api/auth/me); refusing to kill it"
        } else {
            $pnpm = Get-Command pnpm.cmd -ErrorAction SilentlyContinue
            if (-not $pnpm) { $pnpm = Get-Command pnpm -ErrorAction SilentlyContinue }
            if (-not $pnpm) {
                Fail "stage=frontend-start port=$ResolvedFrontendPort url=$Origin : pnpm not found; start the frontend manually with: pnpm dev --host 127.0.0.1"
            }
            $frontendOutLog = Join-Path $LogDir "frontend-${ResolvedFrontendPort}.out.log"
            $frontendErrLog = Join-Path $LogDir "frontend-${ResolvedFrontendPort}.err.log"
            $env:MEMORY_ATLAS_STANDALONE = "http://127.0.0.1:${Port}"
            Write-Host "Starting frontend (pnpm dev --host 127.0.0.1 --port $ResolvedFrontendPort --strictPort) ..."
            $frontendProcess = Start-Process -FilePath $pnpm.Source `
                -ArgumentList @('dev', '--host', '127.0.0.1', '--port', [string]$ResolvedFrontendPort, '--strictPort') `
                -WorkingDirectory $RepoRoot `
                -RedirectStandardOutput $frontendOutLog `
                -RedirectStandardError $frontendErrLog `
                -WindowStyle Hidden -PassThru
            Save-CurrentWinState
            Wait-FrontendReady $Origin 30 $frontendProcess $frontendErrLog $(if ($UseWsl) { $wslProcess } else { $serverProcess })
        }
    }

    $frontendStatusLine = if ($WantFrontend -and $frontendProcess) {
        "$Origin (started by this script, proxy verified)"
    } elseif ($WantFrontend -and $FrontendReused) {
        "$Origin (reused existing process, proxy verified)"
    } elseif (Test-FrontendProxyReady $Origin) {
        "$Origin (already running, proxy verified)"
    } else {
        "$Origin (not started; run: pnpm dev --host 127.0.0.1)"
    }
    $aiStatusLine = if ($NoAI) {
        'disabled (-NoAI)'
    } else {
        "http://127.0.0.1:${AiPort}/healthz (relay :${RelayPort})"
    }

    @"

Memory Atlas is running:
  Data root: $ResolvedDataRootDisplay
  Frontend:  $frontendStatusLine
  Backend:   http://127.0.0.1:${Port}/health
  Ready:     http://127.0.0.1:${Port}/ready
  MCP:       http://127.0.0.1:${Port}/mcp
  AI worker: $aiStatusLine
  State:     $WinStateFile
  Logs:      $LogDir

Press Ctrl-C to stop the services started by this run (or run tools\start-dev.ps1 -Stop -BackendPort $Port).
"@ | Write-Host

    if ($UseWsl -and $wslProcess) {
        $wslProcess.WaitForExit()
        Write-Host "The WSL start-dev.sh exited with status $($wslProcess.ExitCode); shutting down the rest."
    } elseif ($serverProcess) {
        $serverProcess.WaitForExit()
        Write-Host "Server exited with status $($serverProcess.ExitCode); shutting down the rest."
    } elseif ($frontendProcess) {
        $frontendProcess.WaitForExit()
        Write-Host "Frontend exited with status $($frontendProcess.ExitCode); shutting down."
    }
} finally {
    Write-Host ''
    Write-Host 'Stopping (reverse order): frontend, server (graceful drain), Python worker, relay ...'
    Stop-Proc $frontendProcess
    if ($UseWsl -and $wslProcess -and -not $wslProcess.HasExited) { Stop-WslRun }
    Stop-Proc $serverProcess
    if ($wslProcess -and -not $wslProcess.HasExited) { Stop-Proc $wslProcess }
    if ($wslWrapperWin) { Remove-Item -LiteralPath $wslWrapperWin -ErrorAction SilentlyContinue }
    if ($wslPidFileWin) { Remove-Item -LiteralPath $wslPidFileWin -ErrorAction SilentlyContinue }
    if ($WinStateOwned) { Remove-Item -LiteralPath $WinStateFile -ErrorAction SilentlyContinue }
    if ($NativeEnvStateOwned) { Remove-Item -LiteralPath $EnvStateFile -ErrorAction SilentlyContinue }
    Stop-Proc $workerProcess
    Stop-Proc $relayProcess
    Write-Host 'Stopped.'
}
