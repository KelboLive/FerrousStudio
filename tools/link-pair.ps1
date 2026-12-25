#Requires -Version 7.0
<#
.SYNOPSIS
    Two-machine Ferrous Link validation (the release's [2PC] gate).

.DESCRIPTION
    Runs the nine configurations from docs/archive/wip/perf/AUDIT-LINK-FULL.md section 11 through the
    existing link_soak binary on two machines, collects both sides' JSONL, and writes
    link-pair.md + link-pair.json with one verdict per configuration.

    The two roles coordinate through a shared folder (-State, the same path on both PCs) and a
    small TCP clock exchange (-ClockPort) that reports the clock offset before any timing.
    Neither side reimplements the Link protocol: the sender and receiver are link_soak processes.

    Run -Role sender on one PC and -Role receiver on the other, in either order. -Role both runs
    the pair on one machine (loopback) as a dry run of the orchestration, not as a two-machine
    claim.

.PARAMETER Role
    sender (coordinator), receiver, or both (loopback convenience).

.PARAMETER Peer
    The other machine's host/IP: the receiver's PC for the sender, the sender's PC for the
    receiver. Used for the clock exchange; the receiver also learns the sender's link address
    from the shared pair.json.

.PARAMETER State
    Shared folder both PCs can read and write (e.g. \\nas\evidence\link-pair-2026-12-08).
    Required for sender/receiver; defaults to a local temp folder for -Role both.

.PARAMETER Link
    1gbe, wifi or auto. Rows whose declared link does not match are SKIPPED (INCOMPLETE); run
    once per link if the pair has both. -Quick runs its three rows on any link.

.PARAMETER Configs
    Subset of the nine ids, e.g. -Configs 1,2,3 or 4,5.

.PARAMETER Quick
    The three decision-heavy configurations (baseline, scaled 720p, GPU path off) at 90 s each.
    A pair sanity check, not the 10-minute release matrix.

.PARAMETER AvReport
    The recorded-clip/lip-sync CHECKLIST report for row 9. It must contain RESULT=PASS; without
    it row 9 is SKIPPED and the result INCOMPLETE.

.PARAMETER L17
    Also run the decode-priority A/B on the receiver (the escape-hatch round with
    FERROUS_LINK_DECODE_PRIORITY=normal, 120 s, against the below-normal default in row 1) and
    report decode p50/p99. Needs the receiver to
    also run the app's encoder load for the audit's exact trial; link_soak alone is reported as a
    harness-only comparison.

.PARAMETER NoGpuFrames
    Row 3 normally passes `--gpu-frames` to the receiver, which is what decides L9/L10 on the 2070S.
    This switch turns it off, so the same row measures the memory path for an A/B (receiver CPU and
    working set against the GPU path). It changes nothing else.

.PARAMETER MaxMemorySlopeMbPerMin
    Row 8's gate, in MB per minute of settled receiver working set. Default 1.0 (60 MB/h) for the
    2 h row. `tools/soak-link.ps1` uses 3.0 for its 30 min run; this file is the pair's authority
    because 2 h is where a leak shows, and the report prints the number it used.

.PARAMETER DryRun
    Print the matrix, the exact commands, the gates, the firewall ports and the artefacts. Runs
    nothing.

.NOTES
    Firewall, both directions: TCP 47900 (the link), TCP 47951 (`-ClockPort`, the clock exchange),
    UDP 47777 (discovery, optional). Without 47951 the report's clock row says "unmeasured"; the
    hand-off numbers are still valid (they are differences on the receiver's own clock).

    PASS requires every row in scope to be PASS and the pair to be one build (same `git HEAD`,
    change hash and `link_soak.exe` SHA-256). Rows that belong to the other link are
    OUT-OF-SCOPE and do not count; a row that could not be measured stays INCOMPLETE, and the
    report lists why. There is no way to force a PASS.

.EXAMPLE
    # sender PC
    pwsh -NoProfile -File tools/link-pair.ps1 -Role sender   -Peer 192.168.1.42 -State \\nas\evidence\link-pair -Link 1gbe

.EXAMPLE
    # receiver PC
    pwsh -NoProfile -File tools/link-pair.ps1 -Role receiver -Peer 192.168.1.10 -State \\nas\evidence\link-pair -Link 1gbe

.EXAMPLE
    pwsh -NoProfile -File tools/link-pair.ps1 -Role both -Quick -DryRun
#>
[CmdletBinding()]
param(
    [ValidateSet('sender', 'receiver', 'both')]
    [string]$Role = 'both',

    [string]$Peer = '127.0.0.1',
    [string]$State = '',

    [string]$OutDir = '',

    [ValidateSet('1gbe', 'wifi', 'auto')]
    [string]$Link = 'auto',

    [string[]]$Configs = @(),

    [ValidateRange(1, 65535)]
    [int]$Port = 47900,

    [ValidateRange(1, 65535)]
    [int]$ClockPort = 47951,

    [ValidateRange(10, 86400)]
    [int]$Seconds = 600,

    [ValidateRange(60, 86400)]
    [int]$LongSeconds = 7200,

    [ValidateRange(1, 10)]
    [int]$Repeat = 1,

    # Row 8's gate. The pair's authority: 2 h is long enough for a leak to show, so it is tighter
    # than soak-link.ps1's 3.0 MB/min for its 30 min run (see .PARAMETER).
    [ValidateRange(0.1, 200)]
    [double]$MaxMemorySlopeMbPerMin = 1.0,

    [string]$AvReport = '',

    [string]$RunId = '',

    [switch]$L17,
    [switch]$NoGpuFrames,
    [switch]$Quick,
    [switch]$Keep,
    [switch]$SkipClock,
    [switch]$Force,
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$script:RepoRoot = Split-Path -Parent $PSScriptRoot
$script:LinkExe = Join-Path $script:RepoRoot 'target\release\examples\link_soak.exe'
$script:Rows = New-Object System.Collections.Generic.List[object]
$script:LogPath = $null
$script:Started = Get-Date
$script:SecondsGiven = $PSBoundParameters.ContainsKey('Seconds')
$script:Role = $Role
$script:Clock = $null
$script:HostFacts = $null
$script:StateDir = ''
$script:Child = $null
$script:Children = New-Object System.Collections.Generic.List[object]
$script:SuspendOk = $null
$script:NextBeat = Get-Date
$script:PeerFacts = $null
$script:RowsById = @{}

function Write-Log {
    param([string]$Text = "", [string]$Color = "Gray")
    Write-Host $Text -ForegroundColor $Color
    if (-not $DryRun -and $script:LogPath) { Add-Content -LiteralPath $script:LogPath -Value $Text -Encoding utf8 }
}

function Write-Utf8 {
    param([string]$Path, [string]$Text)
    $dir = Split-Path -Parent $Path
    if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [IO.File]::WriteAllText($Path, $Text, [Text.UTF8Encoding]::new($false))
}

function Write-Json {
    param([string]$Path, $Object)
    $tmp = "$Path.tmp"
    Write-Utf8 $tmp (($Object | ConvertTo-Json -Depth 14) + "`n")
    Move-Item -LiteralPath $tmp -Destination $Path -Force
}

function Read-Json {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    try { return Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json } catch { return $null }
}

function Quote-Arg {
    param([string]$Value)
    if ($Value -match '^[A-Za-z0-9_./:\\=+,-]+$') { return $Value }
    return ('"' + $Value.Replace('"', '\"') + '"')
}

function Get-Sha256 {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
}

function Get-ExeFact {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $null }
    $item = Get-Item -LiteralPath $Path
    [pscustomobject]@{
        path = $Path; length = $item.Length; lastWrite = $item.LastWriteTime.ToString('o')
        sha256 = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    }
}

function Get-GitFact {
    # Cached: the receiver calls Get-HostFacts once per row (its done file carries the host facts),
    # and `git diff --binary HEAD` on a dirty tree is the expensive part. The tree cannot change
    # during a run — the tool refuses to write inside it — so one sample is correct and keeps the
    # per-row work off the CPU right after a measurement.
    if ($script:GitFactCache) { return $script:GitFactCache }
    $head = (& git -C $script:RepoRoot rev-parse HEAD 2>$null)
    $status = @(& git -C $script:RepoRoot status --porcelain 2>$null) -join "`n"
    # D7: the porcelain text alone names the changed files, it does not identify their content, so
    # two different dirty trees with the same file list hashed equal. Hash the tracked diff too
    # (`--binary` so a binary change is not compared as a text diff, and `--no-color` so the hash
    # does not depend on the terminal). Untracked file *contents* are still not covered — a pair
    # run that wants to prove one build must commit or stash first (the report says dirty).
    $diff = @(& git -C $script:RepoRoot diff --no-color --binary HEAD 2>$null) -join "`n"
    $untracked = @(& git -C $script:RepoRoot ls-files --others --exclude-standard 2>$null) -join "`n"
    $changeText = ($status + "`n--diff--`n" + $diff + "`n--untracked--`n" + $untracked)
    $script:GitFactCache = [pscustomobject]@{
        head = ([string]$head).Trim(); dirty = @($status -split "`n" | Where-Object { $_ }).Count
        statusHash = (Get-Sha256Text $changeText)
        diffBytes = [Text.Encoding]::UTF8.GetByteCount($diff)
    }
    $script:GitFactCache
}

function Get-Sha256Text {
    param([string]$Text)
    $bytes = [Text.Encoding]::UTF8.GetBytes($Text)
    ([BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($bytes))).Replace('-', '').ToLowerInvariant()
}

function Get-LocalIPv4 {
    try {
        $names = [Net.Dns]::GetHostAddresses([Net.Dns]::GetHostName()) |
            Where-Object { $_.AddressFamily -eq [Net.Sockets.AddressFamily]::InterNetwork -and -not $_.IsLoopback }
        if ($names) { return ([string]($names | Select-Object -First 1)) }
    }
    catch { }
    return '127.0.0.1'
}

function Get-LinkFacts {
    $adapters = @()
    try {
        $adapters = @(Get-NetAdapter -Physical -ErrorAction SilentlyContinue | Where-Object Status -eq 'Up')
    }
    catch { }
    $wifi = @($adapters | Where-Object { $_.PhysicalMediaType -match '802.11|Wireless|Wi-Fi' -or $_.InterfaceDescription -match 'Wi-Fi|Wireless|802.11' })
    $wired = @($adapters | Where-Object { $_.PhysicalMediaType -match 'Ethernet' -or $_.MediaType -match '802.3' })
    $kind = if ($wifi.Count -gt 0) { 'wifi' } elseif ($wired.Count -gt 0) { '1gbe' } else { 'unknown' }
    $speed = 0
    foreach ($a in $adapters) {
        try {
            $n = [double]($a.LinkSpeed -replace '[^0-9.]', '')
            if ($a.LinkSpeed -match 'Gbps') { $n *= 1000 }
            if ($n -gt $speed) { $speed = $n }
        }
        catch { }
    }
    [pscustomobject]@{
        kind = $kind; linkSpeedMbps = $speed
        adapters = @($adapters | ForEach-Object {
            [pscustomobject]@{ name = $_.Name; description = $_.InterfaceDescription; speed = $_.LinkSpeed; type = $_.PhysicalMediaType }
        })
    }
}

function Get-HostFacts {
    $cpu = $null; $os = $null; $mem = $null
    try { $cpu = (Get-CimInstance Win32_Processor -ErrorAction SilentlyContinue | Select-Object -First 1).Name } catch { }
    try { $os = (Get-CimInstance Win32_OperatingSystem -ErrorAction SilentlyContinue).Caption } catch { }
    try { $mem = [Math]::Round((Get-CimInstance Win32_ComputerSystem -ErrorAction SilentlyContinue).TotalPhysicalMemory / 1GB, 1) } catch { }
    $gpu = @()
    try {
        $gpu = @(Get-CimInstance Win32_VideoController -ErrorAction SilentlyContinue | ForEach-Object {
            [pscustomobject]@{ name = $_.Name; driver = $_.DriverVersion }
        })
    }
    catch { }
    [pscustomobject]@{
        machine = $env:COMPUTERNAME; os = $os; cpu = $cpu; memoryGB = $mem
        gpu = $gpu; link = Get-LinkFacts; utc = (Get-Date).ToUniversalTime().ToString('o')
        exe = Get-ExeFact $script:LinkExe; git = Get-GitFact
    }
}

# ---------------------------------------------------------------------------------------------
# Matrix: docs/archive/wip/perf/AUDIT-LINK-FULL.md §11, nine configurations.
# ---------------------------------------------------------------------------------------------
function Get-ConfigFilter {
    $ids = @()
    foreach ($c in @($Configs)) {
        foreach ($part in ([string]$c -split ',')) {
            $t = $part.Trim()
            if ($t -match '^\d+$') { $ids += [int]$t }
        }
    }
    $ids
}

function Get-Matrix {
    $m = @(
        [pscustomobject]@{ id = 1; key = 'baseline'; name = '1 GbE, jpeg85, 1080p60, 10 min'; link = '1gbe'; codec = 'jpeg85'; width = 1920; height = 1080; fps = 60; seconds = $Seconds; pin = ''; killAt = 0; suspendAt = 0; suspendSec = 0; manual = $false; decides = 'the honest baseline; L1 kernel buffer capacity; the adaptive ring; 1.5 s stall on the Wi-Fi row' }
        [pscustomobject]@{ id = 2; key = 'scaled-720p'; name = '1 GbE, jpeg85, 720p60'; link = '1gbe'; codec = 'jpeg85'; width = 1280; height = 720; fps = 60; seconds = $Seconds; pin = ''; killAt = 0; suspendAt = 0; suspendSec = 0; manual = $false; decides = 'L3: the YCbCr plane path (row 2 runs link_soak --nv12; frames_from_gpu_yuv > 0, frames_from_bgra == 0)' }
        [pscustomobject]@{ id = 3; key = 'nvenc'; name = '1 GbE, nvenc:20000, 1080p60 (GPU frames on)'; link = '1gbe'; codec = 'nvenc:20000'; width = 1920; height = 1080; fps = 60; seconds = $Seconds; pin = ''; killAt = 0; suspendAt = 0; suspendSec = 0; manual = $false; decides = 'L9/L10 + the 2070S decode capability; --gpu-frames decides the GPU-resident half (L9/L10)' }
        [pscustomobject]@{ id = 4; key = 'wifi-jpeg85'; name = 'Wi-Fi, jpeg85, 1080p60 + a 2 s silent drop'; link = 'wifi'; codec = 'jpeg85'; width = 1920; height = 1080; fps = 60; seconds = $Seconds; pin = ''; killAt = 0; suspendAt = 60; suspendSec = 2; manual = $false; decides = 'L1 post-stall loss, loss recovery, L15 rtt/2, and the 1.5 s stalled threshold' }
        [pscustomobject]@{ id = 5; key = 'wifi-nvenc'; name = 'Wi-Fi, nvenc:20000'; link = 'wifi'; codec = 'nvenc:20000'; width = 1920; height = 1080; fps = 60; seconds = $Seconds; pin = ''; killAt = 0; suspendAt = 0; suspendSec = 0; manual = $false; decides = 'the product claim "on Wi-Fi use Hardware"; hardware decode on the 2070S' }
        [pscustomobject]@{ id = 6; key = 'pin'; name = '1 GbE, jpeg85, 1080p60, --pin 1234'; link = 'either'; codec = 'jpeg85'; width = 1920; height = 1080; fps = 60; seconds = $Seconds; pin = '1234'; killAt = 0; suspendAt = 0; suspendSec = 0; manual = $false; decides = "L2's AEAD cost at the real rate" }
        [pscustomobject]@{ id = 7; key = 'kill'; name = '1 GbE, jpeg85, 1080p60, kill sender at 300 s'; link = 'either'; codec = 'jpeg85'; width = 1920; height = 1080; fps = 60; seconds = [Math]::Max([double]$Seconds, 360.0); pin = ''; killAt = 300; suspendAt = 0; suspendSec = 0; manual = $false; decides = "C10's 250 ms reconnect step and the state timeline on a real network" }
        [pscustomobject]@{ id = 8; key = '2h'; name = '1 GbE, jpeg85, 1080p60, 2 h'; link = '1gbe'; codec = 'jpeg85'; width = 1920; height = 1080; fps = 60; seconds = $LongSeconds; pin = ''; killAt = 0; suspendAt = 0; suspendSec = 0; manual = $false; decides = 'L8: memory slope, no plateau' }
        [pscustomobject]@{ id = 9; key = 'av'; name = 'recorded clip, both PCs, soundboard/lip-sync'; link = 'either'; codec = ''; width = 0; height = 0; fps = 60; seconds = 0; pin = ''; killAt = 0; suspendAt = 0; suspendSec = 0; manual = $true; decides = 'the only real A/V offset check (CHECKLIST.md)' }
    )
    if ($Quick) {
        $m = @($m | Where-Object { $_.id -in @(1, 2, 3) })
        $quickSeconds = if ($script:SecondsGiven) { [double]$Seconds } else { 90.0 }
        foreach ($r in $m) {
            $r.seconds = $quickSeconds
            $r.link = 'either'
            $r.suspendAt = 0
            $r.name = "QUICK: $($r.name)"
        }
    }
    $filter = Get-ConfigFilter
    if ($filter.Count -gt 0) {
        $m = @($m | Where-Object { $_.id -in $filter })
    }
    # D2: row 3 is the GPU row. `link_soak --gpu-frames` exists (link_soak.rs:309-311, measured in
    # §14.17), so the row passes it and is judged on the decoder's GPU path. -NoGpuFrames runs the
    # same row on the memory path, for the L9/L10 CPU/working-set A/B.
    foreach ($r in $m) {
        $r | Add-Member -NotePropertyName gpuFrames -NotePropertyValue ($r.id -eq 3) -Force
        # L3: row 2 hands the sender CPU-built JFIF NV12 planes (--nv12), so `jpeg_source` takes the
        # same encode_jfif_nv12 path the engine's GPU compositor feeds. The pair can then gate the
        # *plane path* even though link_soak has no GPU texture to prove provenance.
        $r | Add-Member -NotePropertyName nv12 -NotePropertyValue ($r.id -eq 2) -Force
    }
    if ($NoGpuFrames) {
        foreach ($r in $m) {
            $r.gpuFrames = $false
            if ($r.id -eq 3) { $r.name = $r.name.Replace('(GPU frames on)', '(GPU frames off)') }
        }
    }
    # D5: never drop row 4's stimulus. If -Seconds cannot hold 60 s + the 2 s drop + a 20 s tail, the
    # row is extended to fit it and the reason is carried into the row's notes and the log, instead
    # of silently measuring nothing and reporting INCOMPLETE.
    foreach ($r in $m) {
        if ($r.suspendAt -gt 0 -and ($r.suspendAt + $r.suspendSec + 20.0) -gt $r.seconds) {
            $need = [double]$r.suspendAt + [double]$r.suspendSec + 20.0
            $r | Add-Member -NotePropertyName stimulusNote -NotePropertyValue `
                ("the {0:F0} s silent drop at t={1:F0} s needs a 20 s tail; the row was extended from {2:F0} s to {3:F0} s (pass -Seconds {3:F0} or more to keep the default length)" -f `
                    $r.suspendSec, $r.suspendAt, $r.seconds, $need) -Force
            $r.seconds = $need
        }
    }
    $m
}

# ---------------------------------------------------------------------------------------------
# Clock exchange (NTP-style over one TCP connection each way).
# ---------------------------------------------------------------------------------------------
function Measure-ClockOffset {
    param([string]$PeerHost, [int]$Port, [int]$TimeoutMs = 6000)
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Any, $Port)
    $listener.Start()
    try {
        $accept = $listener.AcceptTcpClientAsync()
        Start-Sleep -Milliseconds 500
        $client = [Net.Sockets.TcpClient]::new()
        $client.ReceiveTimeout = $TimeoutMs
        $client.SendTimeout = $TimeoutMs
        $connect = $client.ConnectAsync($PeerHost, $Port)
        if (-not $connect.Wait($TimeoutMs)) { throw "clock: could not connect to ${PeerHost}:$Port within $TimeoutMs ms (firewall?)" }
        $stream = $client.GetStream()
        $writer = [IO.StreamWriter]::new($stream)
        $reader = [IO.StreamReader]::new($stream)
        $t0 = [DateTime]::UtcNow.Ticks
        $writer.WriteLine("$t0"); $writer.Flush()
        $line = $reader.ReadLine()
        $t2 = [DateTime]::UtcNow.Ticks
        if (-not $line) { throw 'clock: peer closed without a timestamp' }
        $t1 = [long]$line
        $offset = ((($t1 - $t0) + ($t1 - $t2)) / 2.0) / [TimeSpan]::TicksPerMillisecond
        $rtt = ($t2 - $t0) / [TimeSpan]::TicksPerMillisecond
        # Answer the peer's own exchange on the accepted connection.
        if ($accept.Wait($TimeoutMs)) {
            $peerClient = $accept.Result
            try {
                $ps = $peerClient.GetStream()
                $pr = [IO.StreamReader]::new($ps)
                $pw = [IO.StreamWriter]::new($ps)
                $theirT0 = $pr.ReadLine()
                if ($theirT0) {
                    $pw.WriteLine("$([DateTime]::UtcNow.Ticks)"); $pw.Flush()
                }
                $pw.Dispose(); $pr.Dispose(); $ps.Dispose()
            }
            finally { $peerClient.Close() }
        }
        $writer.Dispose(); $reader.Dispose(); $stream.Dispose(); $client.Close()
        [pscustomobject]@{ offsetMs = [Math]::Round($offset, 2); rttMs = [Math]::Round($rtt, 2); peer = $PeerHost }
    }
    finally { $listener.Stop() }
}

# ---------------------------------------------------------------------------------------------
# JSONL and metrics
# ---------------------------------------------------------------------------------------------
function Read-Jsonl {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    $out = New-Object System.Collections.Generic.List[object]
    foreach ($line in (Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue)) {
        if (-not $line.Trim()) { continue }
        try { $out.Add(($line | ConvertFrom-Json)) } catch { }
    }
    $out.ToArray()
}

function Get-Percentile {
    param([double[]]$Values, [double]$P)
    if (-not $Values -or $Values.Count -eq 0) { return $null }
    $s = @($Values | Sort-Object)
    $i = [Math]::Min($s.Count - 1, [Math]::Max(0, [Math]::Ceiling($P * $s.Count) - 1))
    [Math]::Round([double]$s[$i], 2)
}

function Get-Slope {
    param([double[]]$X, [double[]]$Y)
    if ($X.Count -lt 2 -or $X.Count -ne $Y.Count) { return $null }
    $n = $X.Count; $sx = 0.0; $sy = 0.0; $sxx = 0.0; $sxy = 0.0
    for ($i = 0; $i -lt $n; $i++) {
        $sx += $X[$i]; $sy += $Y[$i]; $sxx += $X[$i] * $X[$i]; $sxy += $X[$i] * $Y[$i]
    }
    $den = $n * $sxx - $sx * $sx
    if ([Math]::Abs($den) -lt 1e-9) { return $null }
    [Math]::Round(($n * $sxy - $sx * $sy) / $den, 3)
}

function Get-CpuStats {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    $rows = @(Import-Csv -LiteralPath $Path)
    if ($rows.Count -eq 0) { return $null }
    $cpu = @($rows | ForEach-Object { [double]$_.cpu_s })
    $ws = @($rows | ForEach-Object { [double]$_.ws_mb })
    $maxCpu = ($cpu | Measure-Object -Maximum).Maximum
    $maxWs = ($ws | Measure-Object -Maximum).Maximum
    $slope = $null
    if ($rows.Count -ge 30) {
        $settled = @($rows | Where-Object { [double]$_.t_s -ge 20.0 })
        if ($settled.Count -ge 2) {
            $slope = Get-Slope @($settled | ForEach-Object { [double]$_.t_s / 60.0 }) @($settled | ForEach-Object { [double]$_.ws_mb })
        }
    }
    [pscustomobject]@{ cpuSeconds = [Math]::Round($maxCpu, 1); seconds = [double]$rows[-1].t_s; wsMaxMB = [Math]::Round($maxWs, 1); wsSlopeMBPerMin = $slope; samples = $rows.Count }
}

function Measure-Run {
    param($Config, [string]$SenderJsonl, [string]$ReceiverJsonl, [string]$SenderCpu, [string]$ReceiverCpu)
    $send = @(Read-Jsonl $SenderJsonl)
    $recv = @(Read-Jsonl $ReceiverJsonl)
    if ($recv.Count -eq 0) { return [pscustomobject]@{ ok = $false; note = 'no receiver JSONL' } }
    $lastS = if ($send.Count) { $send[-1] } else { $null }
    $lastR = $recv[-1]
    $p95s = @($recv | Where-Object { $null -ne $_.handoff_ms_p95 } | ForEach-Object { [double]$_.handoff_ms_p95 })
    $maxs = @($recv | Where-Object { $null -ne $_.handoff_ms_max } | ForEach-Object { [double]$_.handoff_ms_max })
    $p50s = @($recv | Where-Object { $null -ne $_.handoff_ms_p50 } | ForEach-Object { [double]$_.handoff_ms_p50 })
    $p95 = if ($p95s.Count) { ($p95s | Measure-Object -Maximum).Maximum } else { $null }
    $max = if ($maxs.Count) { ($maxs | Measure-Object -Maximum).Maximum } else { $null }
    $p50 = if ($p50s.Count) { Get-Percentile ([double[]]$p50s) 0.5 } else { $null }
    $timeline = New-Object System.Collections.Generic.List[string]
    $prev = ''
    foreach ($l in $recv) {
        if ($null -ne $l.state -and $l.state -ne $prev) {
            $timeline.Add(('{0}@{1:N1}s' -f $l.state, ([double]$l.t_ms / 1000.0)))
            $prev = $l.state
        }
    }
    $connections = @($recv | Where-Object { $_.event -eq 'connected' })
    $disconnects = @($recv | Where-Object { $_.event -eq 'disconnected' })
    $reconnects = [Math]::Max(0, $connections.Count - 1)
    $first = $recv[0]
    $last = $lastR
    # The receiver's own clock: both phases are differences, so a clock offset between the PCs
    # never enters these numbers (the exchange only labels the logs).
    $spanSec = [Math]::Max(0.0, ([double]$last.t_ms - [double]$first.t_ms) / 1000.0)
    $connectedSecs = $spanSec
    $stateFlipSec = $null; $reconnectSec = $null; $retryMs = $null
    $killMs = [double]$Config.killAt * 1000.0
    if ($Config.killAt -gt 0) {
        # First line after the scheduled kill that no longer says live; the anchor is the line
        # immediately before it. The difference is on the receiver's own clock, so the offset
        # between the PCs never enters it (a 1 Hz state line bounds the sampling error).
        $dead = @($recv | Where-Object {
            [double]$_.t_ms -ge ($killMs - 3000.0) -and $_.state -and $_.state -ne 'live'
        } | Select-Object -First 1)
        if ($dead.Count) {
            $anchor = @($recv | Where-Object {
                [double]$_.t_ms -lt [double]$dead[0].t_ms -and $_.state -eq 'live'
            } | Select-Object -Last 1)
            if ($anchor.Count) {
                $stateFlipSec = [Math]::Round(([double]$dead[0].t_ms - [double]$anchor[0].t_ms) / 1000.0, 2)
            }
            $back = @($recv | Where-Object {
                [double]$_.t_ms -gt [double]$dead[0].t_ms -and $_.state -eq 'live'
            } | Select-Object -First 1)
            if ($back.Count) {
                $reconnectSec = [Math]::Round(([double]$back[0].t_ms - [double]$dead[0].t_ms) / 1000.0, 2)
            }
            elseif ([double]$lastR.t_ms -gt [double]$dead[0].t_ms + 5000.0) {
                # Five seconds without live after the dead state: it never reconnected.
                $reconnectSec = 999.0
            }
            $retryLine = @($recv | Where-Object {
                [double]$_.t_ms -gt [double]$dead[0].t_ms -and [double]$_.retry_in_ms -gt 0
            } | Select-Object -First 1)
            if ($retryLine.Count) { $retryMs = [int]$retryLine[0].retry_in_ms }
        }
    }
    # Stall phase (row 4): a suspended sender sends no FIN/RST/PING, so the receiver must reach
    # `stalled` at ~1.5 s, shed no more than two pictures, and recover in the same session.
    $droppedDelta = $null; $stallDelaySec = $null; $stallRecoverSec = $null
    $stallDrops = $null; $stallReconnects = $null
    if ($Config.suspendAt -gt 0) {
        $at = [double]$Config.suspendAt * 1000.0
        $beforeDrop = @($recv | Where-Object { [double]$_.t_ms -le $at })
        if ($beforeDrop.Count) {
            $baseDropped = [double]$beforeDrop[-1].frames_dropped
            $droppedDelta = [Math]::Max(0, [int](([double]$lastR.frames_dropped) - $baseDropped))
        }
        $windowEnd = $at + ([double]$Config.suspendSec + 15.0) * 1000.0
        $stallDrops = @($recv | Where-Object {
            $_.event -eq 'disconnected' -and [double]$_.t_ms -ge $at -and [double]$_.t_ms -le $windowEnd
        }).Count
        $stallReconnects = @($recv | Where-Object {
            $_.event -eq 'connected' -and [double]$_.t_ms -ge $at -and [double]$_.t_ms -le $windowEnd
        }).Count
        $stall = @($recv | Where-Object { $_.state -eq 'stalled' -and [double]$_.t_ms -ge $at } | Select-Object -First 1)
        if ($stall.Count) {
            $stallDelaySec = [Math]::Round(([double]$stall[0].t_ms - $at) / 1000.0, 2)
            $live = @($recv | Where-Object { $_.state -eq 'live' -and [double]$_.t_ms -gt [double]$stall[0].t_ms } | Select-Object -First 1)
            if ($live.Count) { $stallRecoverSec = [Math]::Round(([double]$live[0].t_ms - [double]$stall[0].t_ms) / 1000.0, 2) }
        }
    }
    $ringMax = 0.0; $capMax = 0.0
    foreach ($l in $recv) {
        if ($null -ne $l.timeline_frames -and [double]$l.timeline_frames -gt $ringMax) { $ringMax = [double]$l.timeline_frames }
        if ($null -ne $l.timeline_cap -and [double]$l.timeline_cap -gt $capMax) { $capMax = [double]$l.timeline_cap }
    }
    if ($capMax -le 0) { $capMax = $null; $ringMax = $null }
    $stalled = @($recv | Where-Object { $_.state -eq 'stalled' }).Count
    $audioSamples = [double]$lastR.audio_samples
    $nominal = 48000.0 * 2.0 * [Math]::Max(1.0, $connectedSecs)
    $audioRatio = if ($nominal -gt 0) { [Math]::Round($audioSamples / $nominal, 3) } else { $null }
    $effectiveKbps = $null
    if ($lastS) {
        $bytes = [double]$lastS.bytes_sent
        $dur = [Math]::Max(1.0, ([double]$lastS.t_ms / 1000.0))
        $effectiveKbps = [Math]::Round($bytes * 8.0 / $dur / 1000.0, 0)
    }
    $ringFrames = [double]$lastR.timeline_frames; $ringCap = [double]$lastR.timeline_cap
    if ($null -eq $lastR.timeline_cap -or [double]$lastR.timeline_cap -le 0) { $ringFrames = $null; $ringCap = $null }
    $ringBytes = [double]$lastR.timeline_bytes / 1MB
    $kernel = $null
    if ($lastS) {
        $snd = if ($null -ne $lastS.kernel_sndbuf_bytes) { [double]$lastS.kernel_sndbuf_bytes } else { 0.0 }
        $rcv = if ($null -ne $lastR.socket_recv_bytes) { [double]$lastR.socket_recv_bytes } else { 0.0 }
        if ($snd + $rcv -gt 0) { $kernel = $snd + $rcv }
    }
    $quality = $lastR.quality
    # D2: the GPU-resident path's own counters, present only when the receiver ran --gpu-frames
    # (link_soak.rs:983-995). A missing block means the row did not ask for the path, not that the
    # path failed.
    $gpu = $null
    if ($null -ne $lastR.gpu_state -and "$($lastR.gpu_state)" -ne '') {
        $gpu = [pscustomobject]@{
            state = [string]$lastR.gpu_state
            direct = [int]$lastR.gpu_direct
            copies = [int]$lastR.gpu_slot_copies
            onGpu = [int]$lastR.gpu_pictures_on_gpu
            inMemory = [int]$lastR.gpu_pictures_in_memory
            failures = [int]$lastR.gpu_failures
            rebuilds = [int]$lastR.gpu_rebuilds
            error = [string]$lastR.gpu_last_error
        }
    }
    [pscustomobject]@{
        ok = $true
        handoffP50 = $p50; handoffP95 = $p95; handoffMax = $max
        dropped = [int]$lastR.frames_dropped; idle = [int]$lastR.frames_idle_skipped
        stale = [int]$lastR.stale_frame_polls; decodeErrors = [int]$lastR.decode_errors
        decodeBacklog = [int]$lastR.decode_backlog_drops
        ordererStalls = [int]$lastR.orderer_stalls; ordererStallMs = [int]$lastR.orderer_stall_ms
        reconnects = $reconnects; disconnects = $disconnects.Count
        attempts = if ($lastR.attempts) { [int]$lastR.attempts } else { 0 }
        stateTimeline = ($timeline -join ' -> ')
        stateFlipSec = $stateFlipSec; reconnectSec = $reconnectSec; retryMs = $retryMs
        stallDelaySec = $stallDelaySec; stallRecoverSec = $stallRecoverSec
        stallDrops = $stallDrops; stallReconnects = $stallReconnects
        droppedDelta = $droppedDelta
        ringFrames = $ringFrames; ringFramesMax = $ringMax; ringCap = $ringCap; ringCapMax = $capMax
        capP95Ms = if ($null -ne $lastR.timeline_cap_p95_ms) { [double]$lastR.timeline_cap_p95_ms } else { $null }
        capReason = [string]$lastR.timeline_cap_reason
        ringMB = $ringBytes
        kernelBytes = $kernel; kbps = if ($lastS) { [int]$lastS.kbps } else { $null }; effectiveKbps = $effectiveKbps
        queueCuts = if ($lastS) { [int]$lastS.queue_cuts } else { 0 }
        queueBytesMax = if ($lastS) { [double]$lastS.queue_bytes_max } else { $null }
        queueFramesMax = if ($lastS) { [double]$lastS.queue_frames_max } else { $null }
        framesReceived = [int]$lastR.frames_received; framesDecoded = [int]$lastR.frames_decoded
        framesDisplayed = [int]$lastR.frames_displayed
        connectedSecs = [Math]::Round($spanSec, 1)
        error = [string]$lastR.error
        audioChunks = [int]$lastR.audio_chunks; audioDropped = [int]$lastR.audio_chunks_dropped
        audioCut = [int]$lastR.audio_samples_cut; audioRatio = $audioRatio
        decodeP50 = $quality.decode_p50_ms; decodeP95 = $quality.decode_p95_ms; decodeP99 = $quality.decode_p99_ms
        stalledTransitions = $stalled
        senderCpu = Get-CpuStats $SenderCpu; receiverCpu = Get-CpuStats $ReceiverCpu
        gpuYuv = if ($lastS) { [int]$lastS.frames_from_gpu_yuv } else { $null }
        gpuBgra = if ($lastS) { [int]$lastS.frames_from_bgra } else { $null }
        senderSndbuf = if ($lastS) { [double]$lastS.kernel_sndbuf_bytes } else { $null }
        receiverRcvbuf = [double]$lastR.socket_recv_bytes
        gpu = $gpu
        note = ''
    }
}

# ---------------------------------------------------------------------------------------------
# link_soak processes, sampled CPU/working set
# ---------------------------------------------------------------------------------------------
function Start-SoakProcess {
    param([string[]]$Arguments, [string]$Stdout, [string]$Stderr, [hashtable]$Environment = @{})
    $saved = @{}
    if ($Environment) {
        foreach ($key in $Environment.Keys) {
            $saved[$key] = [Environment]::GetEnvironmentVariable($key)
            [Environment]::SetEnvironmentVariable($key, [string]$Environment[$key])
        }
    }
    try {
        # CreateNoWindow, not -WindowStyle Hidden: link_soak is a console program, and this is the
        # documented guarantee that it gets no console window (a visible one reached a desktop from a
        # similar launch). Stdio is pumped asynchronously and written by Save-ChildOutput at wait time.
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $script:LinkExe
        $psi.UseShellExecute = $false
        $psi.CreateNoWindow = $true
        $psi.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        $psi.RedirectStandardOutput = $true
        $psi.RedirectStandardError = $true
        foreach ($value in $Arguments) { [void]$psi.ArgumentList.Add([string]$value) }
        $p = New-Object System.Diagnostics.Process
        $p.StartInfo = $psi
        [void]$p.Start()
        $p | Add-Member -NotePropertyName OutTask -NotePropertyValue $p.StandardOutput.ReadToEndAsync() -Force
        $p | Add-Member -NotePropertyName ErrTask -NotePropertyValue $p.StandardError.ReadToEndAsync() -Force
        $p | Add-Member -NotePropertyName OutPath -NotePropertyValue $Stdout -Force
        $p | Add-Member -NotePropertyName ErrPath -NotePropertyValue $Stderr -Force
        $script:Child = $p
        $script:Children.Add($p)
        return $p
    }
    finally {
        foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
    }
}

# Flushes a Start-SoakProcess child's async stdout/stderr to its .out/.err files after it exits.
function Save-ChildOutput {
    param($Process)
    foreach ($pair in @(@('OutTask', 'OutPath'), @('ErrTask', 'ErrPath'))) {
        $task = $Process.PSObject.Properties[$pair[0]].Value
        $path = $Process.PSObject.Properties[$pair[1]].Value
        if (-not $task -or -not $path) { continue }
        try { [IO.File]::WriteAllText($path, [string]$task.GetAwaiter().GetResult()) } catch { }
    }
}

function Wait-Sampled {
    param($Processes, [hashtable]$CpuCsv, [hashtable]$StopAfter = @{}, [int]$TimeoutSec = 300,
        [double]$SuspendAt = 0, [double]$SuspendSec = 0,
        [double]$ReturnAfterSec = 0, [object[]]$ReturnKill = @())
    $started = @{}
    $data = @{}
    foreach ($p in $Processes) {
        $started[$p.Id] = Get-Date
        $data[$p.Id] = New-Object System.Collections.Generic.List[object]
    }
    $suspendTarget = if ($SuspendAt -gt 0 -and @($Processes).Count -gt 0) { @($Processes)[0] } else { $null }
    $suspended = $false
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    $killed = @{}
    while ($true) {
        if ((Get-Date) -gt $script:NextBeat) {
            try { Write-Heartbeat $Role } catch { }
            $script:NextBeat = (Get-Date).AddSeconds(20)
        }
        $alive = 0
        foreach ($p in @($Processes)) {
            $p.Refresh()
            if ($p.HasExited) { continue }
            $alive++
            $t = ((Get-Date) - $started[$p.Id]).TotalSeconds
            try {
                $cpu = $p.TotalProcessorTime.TotalSeconds
                $ws = $p.WorkingSet64 / 1MB
                $data[$p.Id].Add([pscustomobject]@{
                    t_s = [Math]::Round($t, 2); cpu_s = [Math]::Round($cpu, 2); ws_mb = [Math]::Round($ws, 1)
                })
            }
            catch { }
            if ($StopAfter.ContainsKey($p.Id) -and $t -ge [double]$StopAfter[$p.Id]) {
                try { $p.Kill($true) } catch { }
                $killed[$p.Id] = $true
            }
        }
        # A silent drop: every thread stopped, so the socket stays open and only the 1.5 s stall
        # watchdog can notice. NtSuspendProcess is not public API; a refusal is reported, not failed.
        if ($suspendTarget -and -not $suspended -and $alive -gt 0) {
            $targetT = ((Get-Date) - $started[$suspendTarget.Id]).TotalSeconds
            if ($targetT -ge $SuspendAt) {
                $suspended = $true
                $script:SuspendOk = $true
                if (-not ('FerrousLinkPairNative' -as [type])) {
                    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FerrousLinkPairNative
{
    [DllImport("ntdll.dll")] public static extern int NtSuspendProcess(IntPtr process);
    [DllImport("ntdll.dll")] public static extern int NtResumeProcess(IntPtr process);
}
'@ -Language CSharp
                }
                try {
                    $target = Get-Process -Id $suspendTarget.Id
                    if ([FerrousLinkPairNative]::NtSuspendProcess($target.Handle) -ne 0) { $script:SuspendOk = $false }
                }
                catch { $script:SuspendOk = $false }
                if ($script:SuspendOk) {
                    Write-Log ("  silent drop: sender suspended for {0:N0} s" -f $SuspendSec) "DarkGray"
                    Start-Sleep -Milliseconds ([int]($SuspendSec * 1000.0))
                    try {
                        $target = Get-Process -Id $suspendTarget.Id
                        [void][FerrousLinkPairNative]::NtResumeProcess($target.Handle)
                    }
                    catch { }
                }
                else {
                    Write-Log "  silent drop: NtSuspendProcess was refused; the stall phase is unmeasured" "Yellow"
                }
            }
        }
        if ($ReturnAfterSec -gt 0) {
            $ref = @($Processes)[0]
            if ($started.ContainsKey($ref.Id)) {
                $elapsed = ((Get-Date) - $started[$ref.Id]).TotalSeconds
                if ($elapsed -ge $ReturnAfterSec) {
                    foreach ($p in @($ReturnKill)) {
                        try { if (-not $p.HasExited) { $p.Kill($true); $killed[$p.Id] = $true } } catch { }
                    }
                    break
                }
            }
        }
        if ($alive -eq 0) { break }
        if ((Get-Date) -gt $deadline) {
            foreach ($p in @($Processes)) {
                try { if (-not $p.HasExited) { $p.Kill($true); $killed[$p.Id] = $true } } catch { }
            }
            break
        }
        Start-Sleep -Milliseconds 1000
    }
    foreach ($p in @($Processes)) {
        try { [void]$p.WaitForExit(10000) } catch { }
        Save-ChildOutput $p
        $path = $CpuCsv[$p.Id]
        if ($path -and $data[$p.Id].Count) {
            $data[$p.Id] | Export-Csv -LiteralPath $path -Encoding utf8
        }
        elseif ($path) {
            Write-Utf8 $path "t_s,cpu_s,ws_mb`n"
        }
    }
    $exits = @{}
    foreach ($p in @($Processes)) {
        try { $exits[$p.Id] = $p.ExitCode } catch { $exits[$p.Id] = $null }
    }
    [pscustomobject]@{ exits = $exits; killed = $killed; data = $data }
}

function Merge-CpuCsv {
    param([string[]]$Paths, [string]$Out)
    $rows = New-Object System.Collections.Generic.List[object]
    $offset = 0.0
    foreach ($path in $Paths) {
        if (-not (Test-Path -LiteralPath $path)) { continue }
        $part = @(Import-Csv -LiteralPath $path)
        if ($part.Count -eq 0) { continue }
        $base = [double]$part[0].t_s
        foreach ($r in $part) {
            $rows.Add([pscustomobject]@{
                t_s = [Math]::Round([double]$r.t_s - $base + $offset, 2)
                cpu_s = $r.cpu_s
                ws_mb = $r.ws_mb
            })
        }
        $offset += [double]$part[-1].t_s - $base + 11.0
    }
    $rows | Export-Csv -LiteralPath $Out -Encoding utf8
}

function Send-Wave {
    param([string]$Prefix)
    $key = "$($Prefix)-$($script:RunId)"
    $path = Join-Path $script:StateDir "$key.json"
    Write-Json $path ([pscustomobject]@{ runId = $script:RunId; utc = (Get-Date).ToUniversalTime().ToString('o'); wave = $Prefix })
}

function Wait-File {
    param([string]$Path, [int]$TimeoutSec, [string]$What)
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while (-not (Test-Path -LiteralPath $Path)) {
        if ((Get-Date) -gt $deadline) { throw "timed out waiting for $What ($Path)" }
        Start-Sleep -Milliseconds 250
    }
    $deadline = (Get-Date).AddSeconds(5)
    while ($true) {
        $doc = Read-Json $Path
        if ($doc) { return $doc }
        if ((Get-Date) -gt $deadline) { throw "$What is not valid JSON ($Path)" }
        Start-Sleep -Milliseconds 100
    }
}

function Test-RunningMarker {
    param([string]$Path, [int]$MaxAgeSec = 30)
    $doc = Read-Json $Path
    if (-not $doc -or -not $doc.utc) { return $false }
    try {
        $age = ((Get-Date).ToUniversalTime() - [DateTime]::Parse($doc.utc).ToUniversalTime()).TotalSeconds
        return ($age -ge -5 -and $age -le $MaxAgeSec)
    }
    catch { return $false }
}


# ---------------------------------------------------------------------------------------------
# Aggregation and gates (docs/archive/wip/perf/AUDIT-LINK-FULL.md section 11 and the criteria it quotes)
# ---------------------------------------------------------------------------------------------
function Get-Median {
    param([object[]]$Values)
    $v = @($Values | Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ } | Sort-Object)
    if ($v.Count -eq 0) { return $null }
    $mid = [int][Math]::Floor($v.Count / 2)
    if ($v.Count % 2 -eq 1) { return [Math]::Round($v[$mid], 2) }
    [Math]::Round(($v[$mid - 1] + $v[$mid]) / 2.0, 2)
}

function Get-Aggregate {
    param([object[]]$Runs)
    if ($Runs.Count -eq 0) { return $null }
    if ($Runs.Count -eq 1) { return $Runs[0] }
    $last = $Runs[-1]
    $agg = [ordered]@{}
    foreach ($prop in $last.PSObject.Properties.Name) {
        $vals = @($Runs | ForEach-Object { $_.$prop })
        if ($prop -in @('stateTimeline', 'capReason', 'error', 'note')) {
            $agg[$prop] = ($vals | Where-Object { $_ } | Select-Object -Unique) -join ' | '
        }
        elseif ($prop -in @('senderCpu', 'receiverCpu')) {
            $agg[$prop] = $vals[0]
        }
        elseif ($vals[0] -is [bool] -or $prop -eq 'ok') {
            $agg[$prop] = ($vals -notcontains $false)
        }
        elseif ($null -ne (Get-Median $vals)) {
            $agg[$prop] = Get-Median $vals
        }
        else { $agg[$prop] = $vals[0] }
    }
    $agg.repeats = $Runs.Count
    $agg.spread = [pscustomobject]@{
        handoffP95 = @($Runs | ForEach-Object { $_.handoffP95 }) -join '/' 
        handoffMax = @($Runs | ForEach-Object { $_.handoffMax }) -join '/'
    }
    [pscustomobject]$agg
}

function New-RowCheck {
    param([string]$Name, [string]$Status, [string]$Detail, [string]$Criterion = '')
    [pscustomobject]@{ name = $Name; status = $Status; detail = $Detail; criterion = $Criterion }
}

function Get-ExpectedCap {
    param($Metrics, [int]$Fps)
    $p95 = if ($null -ne $Metrics.capP95Ms) { [double]$Metrics.capP95Ms } elseif ($null -ne $Metrics.handoffP95) { [double]$Metrics.handoffP95 } else { return $null }
    $period = 1000.0 / [Math]::Max(1, $Fps)
    $raw = [Math]::Ceiling(($p95 * 1.5) / $period) + 2
    [int][Math]::Min(32, [Math]::Max(4, $raw))
}

function Add-CommonChecks {
    param($Checks, $Config, $Metrics)
    $Checks.Add((New-RowCheck 'picture hand-off p95' `
        $(if ($null -eq $Metrics.handoffP95) { 'UNMEASURED' } elseif ($Metrics.handoffP95 -le 150.0) { 'PASS' } else { 'FAIL' }) `
        ("worst window p95 {0} ms (target <= 150 ms at 40 Mbps; loopback baseline is 50 ms)" -f $Metrics.handoffP95) `
        'AUDIT-LINK-FULL L1 acceptance: worst-window handoff_ms_p95 <= 150 ms at 40 Mbps'))
    $Checks.Add((New-RowCheck 'picture hand-off max' `
        $(if ($null -eq $Metrics.handoffMax) { 'UNMEASURED' } elseif ($Metrics.handoffMax -le 250.0) { 'PASS' } else { 'FAIL' }) `
        ("max {0} ms (hard bound 250 ms, tools/soak-link.ps1:119)" -f $Metrics.handoffMax) `
        'tools/soak-link.ps1 enforces 250 ms maximum picture latency'))
    $Checks.Add((New-RowCheck 'no stale picture' `
        $(if ($Metrics.stale -eq 0) { 'PASS' } else { 'FAIL' }) `
        ("{0} stale_frame_polls" -f $Metrics.stale) `
        'receiver audit T1: the last picture must not outlive the session'))
    $Checks.Add((New-RowCheck 'orderer did not freeze' `
        $(if ($Metrics.ordererStalls -eq 0) { 'PASS' } else { 'FAIL' }) `
        ("{0} stall(s), longest {1} ms" -f $Metrics.ordererStalls, $Metrics.ordererStallMs) `
        'L16: orderer stall bound is 1 s + up to 100 ms of tick'))
    $Checks.Add((New-RowCheck 'no decode failures' `
        $(if ($Metrics.decodeErrors -eq 0) { 'PASS' } else { 'FAIL' }) `
        ("{0} decode_errors, {1} decode_backlog_drops (backlog is not a decode error, L7)" -f $Metrics.decodeErrors, $Metrics.decodeBacklog) `
        'L7: decode_errors counts failed decodes only; a full decoder queue is decode_backlog_drops'))
    $capOk = ($null -ne $Metrics.ringCap) -and ($Metrics.ringCap -ge 4) -and ($Metrics.ringCap -le 32)
    $Checks.Add((New-RowCheck 'ring within its published cap' `
        $(if (-not $capOk) { 'UNMEASURED' } elseif ($Metrics.ringFramesMax -le $Metrics.ringCapMax) { 'PASS' } else { 'FAIL' }) `
        ("retained max {0} of cap {1} (bytes {2} MB)" -f $Metrics.ringFramesMax, $Metrics.ringCapMax, $Metrics.ringMB) `
        'L8: retained pictures must stay inside the published timeline cap'))
    $expected = Get-ExpectedCap $Metrics $Config.fps
    # The cap may lag the p95 because it lowers one frame per second; the invariant is that it is
    # never smaller than the formula (which would shed pictures the ring should keep) and never
    # above the ceiling. Equality is only expected after the ring has settled.
    $capFormulaOk = ($null -ne $expected) -and ($null -ne $Metrics.ringCap) -and
        ($Metrics.ringCap -ge $expected) -and ($Metrics.ringCap -le 32)
    $Checks.Add((New-RowCheck 'ring cap covers ceil(p95 x 1.5 / period) + 2' `
        $(if ($null -eq $expected -or $null -eq $Metrics.ringCap) { 'UNMEASURED' } elseif ($capFormulaOk) { 'PASS' } else { 'FAIL' }) `
        ("cap {0}, formula {1} from p95 {2} ms (floor 4, ceiling 32; lowering is one frame per second)" -f (Format-Num $Metrics.ringCap '{0:N0}'), (Format-Num $expected '{0:N0}'), (Format-Num $Metrics.capP95Ms)) `
        '14.12: target = clamp(ceil(p95_us x 1.5 / period_us) + 2, 4..=32), raise at once / lower one per second'))
    $cutAllowed = if ($Config.suspendAt -gt 0 -or $Config.killAt -gt 0) { 'WARN' } else { 'FAIL' }
    $cutStatus = if ($Metrics.audioCut -eq 0) { 'PASS' } elseif ($cutAllowed -eq 'WARN') { 'WARN' } else { 'FAIL' }
    $Checks.Add((New-RowCheck 'audio batch not cut' $cutStatus `
        ("{0} samples cut, {1} chunks dropped, {2} samples delivered" -f $Metrics.audioCut, $Metrics.audioDropped, $Metrics.audioChunks) `
        'L6: the mixer keeps ~60 ms; a post-stall batch is cut and counted (expected only after a stall)'))
    $wired = $Config.link -eq '1gbe'
    $dropRate = if ($Metrics.framesReceived -gt 0) { 100.0 * [double]$Metrics.dropped / [double]$Metrics.framesReceived } else { 0.0 }
    $dropStatus = if ($Metrics.dropped -eq 0 -or $dropRate -le 1.0) { 'PASS' } elseif ($dropRate -le 10.0) { 'WARN' } else { 'FAIL' }
    $Checks.Add((New-RowCheck 'dropped pictures stay a small fraction' $dropStatus `
        ("{0} dropped of {1} received ({2}%), backlog {3}, queue cuts {4}, idle skips {5}" -f
            $Metrics.dropped, $Metrics.framesReceived, (Format-Num $dropRate '{0:N1}'), $Metrics.decodeBacklog, $Metrics.queueCuts, $Metrics.idle) `
        'newest-wins queues may shed under overload; the bound that matters is hand-off latency, and >10 % means the link is not delivering'))
}

function Add-RowChecks {
    param($Checks, $Config, $Metrics, $All)
    switch ($Config.id) {
        2 {
            # L3: `jpeg_source` (sender.rs) takes the YCbCr plane path when the frame carries
            # `nv12_jfif` and `nv12` planes whose length is the Link's size (`w*h*3/2` for 4:2:0,
            # `w*h*3` for 4:4:4). It does not check GPU provenance. Row 2 passes `--nv12`, which
            # attaches CPU-built JFIF NV12 planes, so the same `encode_jfif_nv12` branch runs with no
            # GPU and no read-back, and `frames_from_gpu_yuv` (the counter's historical name) moves.
            # This gates the *plane path*; proving the engine's GPU texture fed it stays with the
            # app/render_bench evidence (AUDIT-LINK-FULL §14.16). `frames_from_bgra` is the
            # complement and must stay 0.
            $yuv = $Metrics.gpuYuv; $bgra = $Metrics.gpuBgra
            $base1 = $All[1]
            $baseYuv = if ($base1 -and $base1.median) { $base1.median.gpuYuv } else { $null }
            $nv12Wanted = [bool](($Config.PSObject.Properties.Name -contains 'nv12') -and $Config.nv12)
            $l3Name = 'scaled link encoded from the YCbCr plane path (L3)'
            $l3Source = 'L3 (§14.16): bgra == 0 and the YCbCr-plane counter > 0. Row 2 sends CPU JFIF NV12 (--nv12), so this proves the sender takes encode_jfif_nv12 without a BGRA read-back; the GPU-texture provenance is app/render_bench evidence.'
            $l3Detail = ("frames_from_gpu_yuv {0} (plane path), frames_from_bgra {1} (BGRA path) of {2} received" -f
                (Format-Num $yuv '{0:N0}'), (Format-Num $bgra '{0:N0}'), $Metrics.framesReceived)
            if ($null -eq $yuv -or $null -eq $bgra) {
                $Checks.Add((New-RowCheck $l3Name 'UNMEASURED' `
                    'the sender reported neither frames_from_gpu_yuv nor frames_from_bgra' $l3Source))
            }
            elseif ([int]$yuv -gt 0 -and [int]$bgra -eq 0) {
                $Checks.Add((New-RowCheck $l3Name 'PASS' ("the YCbCr plane path: {0}" -f $l3Detail) $l3Source))
            }
            elseif ([int]$yuv -gt 0 -and [int]$bgra -gt 0) {
                $Checks.Add((New-RowCheck $l3Name 'FAIL' `
                    ("split between the two paths: some pictures fell back to the BGRA read-back ({0})" -f $l3Detail) `
                    ($l3Source + '; bgra must stay 0 for the whole row')))
            }
            elseif ([int]$bgra -gt 0 -and $nv12Wanted) {
                $Checks.Add((New-RowCheck $l3Name 'FAIL' `
                    ("row 2 asked for --nv12 but every picture took the BGRA path ({0}): the CPU NV12 planes did not reach jpeg_source (check the harness build and that the codec is 4:2:0)" -f $l3Detail) `
                    $l3Source))
            }
            elseif ([int]$bgra -gt 0 -and $null -ne $baseYuv -and [int]$baseYuv -gt 0) {
                $Checks.Add((New-RowCheck $l3Name 'FAIL' `
                    ("the CPU path was taken while row 1 produced YCbCr-plane pictures: every picture was read back as BGRA and box-downscaled on the sender's CPU ({0}). Check the row passed --nv12, FERROUS_LINK_GPU_YUV is not 0, the link target is Program, and no video consumer took the single pass" -f $l3Detail) `
                    $l3Source))
            }
            elseif ([int]$bgra -gt 0) {
                # No --nv12 on this run: the harness's CPU BGRA frames cannot show the plane path.
                $Checks.Add((New-RowCheck $l3Name 'OUT-OF-SCOPE' `
                    ("every picture took the BGRA path ({0}) and this row did not run --nv12: the harness sent CPU BGRA, so it cannot show the plane path. The row config sets --nv12; a build without it fails setup. The engine's GPU-texture provenance remains app/render_bench evidence (AUDIT-LINK-FULL §14.16)." -f $l3Detail) `
                    ($l3Source + '; measured here only with --nv12')))
            }
            else {
                $Checks.Add((New-RowCheck $l3Name 'UNMEASURED' `
                    ("neither counter moved ({0}): no picture reached the sender's JPEG encoder" -f $l3Detail) $l3Source))
            }
            $base = $All[1]
            if ($base -and $base.median -and $base.median.senderCpu -and $Metrics.senderCpu) {
                $baseRate = [double]$base.median.senderCpu.cpuSeconds / [Math]::Max(1.0, [double]$base.median.senderCpu.seconds)
                $thisRate = [double]$Metrics.senderCpu.cpuSeconds / [Math]::Max(1.0, [double]$Metrics.senderCpu.seconds)
                $pct = if ($baseRate -gt 0) { [Math]::Round(100.0 * ($thisRate - $baseRate) / $baseRate, 1) } else { $null }
                $Checks.Add((New-RowCheck 'sender CPU lower than the 1080p baseline (L3)' `
                    $(if ($null -eq $pct) { 'UNMEASURED' } elseif ($pct -le -10.0) { 'PASS' } else { 'FAIL' }) `
                    ("{0}% vs row 1 (target about -15%; row 1 is BGRA at 1080p, row 2 is the NV12 plane path at 720p, so this compares the paths plus the smaller picture, not just the scaling)" -f $pct) `
                    'L3 cost: the engine pre-fix read back 1080p BGRA and box-downscaled to 720p; row 2 sends 720p NV12 planes. The harness generates at the link size, so it does not exercise the canvas-to-link downscale itself.'))
            }
            else {
                $Checks.Add((New-RowCheck 'sender CPU lower than the 1080p baseline (L3)' 'UNMEASURED' 'row 1 is not in this run' 'L3 cost comparison'))
            }
        }
        3 {
            $Checks.Add((New-RowCheck 'hardware decode delivered pictures' `
                $(if ($Metrics.framesDisplayed -gt 0 -and $Metrics.decodeErrors -eq 0) { 'PASS' } else { 'FAIL' }) `
                ("{0} pictures displayed, {1} decode errors, decode p50 {2} ms" -f $Metrics.framesDisplayed, $Metrics.decodeErrors, $Metrics.decodeP50) `
                'L9/L10 and the 2070S decode capability'))
            # D2: the row runs --gpu-frames, so the decoder's own GPU path is now measurable on the
            # pair (link_soak.rs:983-995; §14.17 measured it on loopback). A row run with
            # -NoGpuFrames measures the memory path and says so instead of pretending.
            $gpuWanted = [bool](($Config.PSObject.Properties.Name -contains 'gpuFrames') -and $Config.gpuFrames)
            $gpu = $Metrics.gpu
            if (-not $gpuWanted) {
                $Checks.Add((New-RowCheck 'GPU frames on the decoder (L9/L10)' 'UNMEASURED' `
                    'this row ran with -NoGpuFrames: the memory path is the measurement (an A/B against the default run)' `
                    'L9/L10: pass --gpu-frames (the default) to decide the GPU-resident path'))
            }
            elseif ($null -eq $gpu) {
                $Checks.Add((New-RowCheck 'GPU frames on the decoder (L9/L10)' 'UNMEASURED' `
                    'the receiver reported no gpu_* fields; rebuild link_soak (it has --gpu-frames)' `
                    'L9/L10: the receiver state line carries gpu_state/gpu_direct/gpu_slot_copies'))
            }
            else {
                $direct = [int]$gpu.direct; $copies = [int]$gpu.copies; $failures = [int]$gpu.failures
                $detail = ("state {0}; on-GPU {1}, in memory {2}; direct {3}, slot copies {4}; failures {5}, rebuilds {6}" -f
                    $gpu.state, $gpu.onGpu, $gpu.inMemory, $direct, $copies, $failures, $gpu.rebuilds)
                $ok = ($gpu.state -ne 'gave-up') -and ($direct -gt 0) -and ($copies -eq 0)
                $why = if ($gpu.state -eq 'gave-up') {
                    'the decoder gave up on the GPU path (six failed publications in a row) and is on the memory path'
                }
                elseif ($direct -le 0) {
                    ("no picture reached the GPU path (state {0}); the decoder never published a slot" -f $gpu.state)
                }
                elseif ($copies -gt 0) {
                    'the video processor blitted into a scratch texture and CopyResource brought it across (§L10)'
                }
                else { 'the blit wrote the ring slot itself: direct > 0, no slot copies' }
                $Checks.Add((New-RowCheck 'GPU frames on the decoder (L9/L10)' $(if ($ok) { 'PASS' } else { 'FAIL' }) `
                    ("{0} ({1}){2}" -f $detail, $why, $(if ($gpu.error) { "; last error: $($gpu.error)" } else { '' })) `
                    'L9/L10: with --gpu-frames the decoder must publish GPU pictures with direct > 0, slot copies == 0 and no give-up'))
            }
        }
        4 {
            if ($Config.suspendAt -gt 0) {
                if ($script:SuspendOk -ne $true) {
                    $Checks.Add((New-RowCheck 'silent drop reached stalled' 'UNMEASURED' 'NtSuspendProcess was refused, so no stall was induced' 'C10: stalled at 1.5 s of silence'))
                }
                else {
                    $Checks.Add((New-RowCheck 'silent drop reached stalled' `
                        $(if ($null -eq $Metrics.stallDelaySec) { 'FAIL' } elseif ($Metrics.stallDelaySec -le 2.5) { 'PASS' } else { 'FAIL' }) `
                        ("first stalled {0} s into the silence (STALL_AFTER 1.5 s + one 200 ms socket timeout)" -f $Metrics.stallDelaySec) `
                        'C10: stalled (connected false) at 1.5 s, not the old 5 s'))
                    $Checks.Add((New-RowCheck 'session survived the stall' `
                        $(if ($Metrics.stallDrops -eq 0 -and $Metrics.stallReconnects -eq 0) { 'PASS' } else { 'FAIL' }) `
                        ("{0} disconnect(s), {1} reconnect(s) in the phase" -f $Metrics.stallDrops, $Metrics.stallReconnects) `
                        'C10: data inside the 3 s session silence returns to live on the same session'))
                    $Checks.Add((New-RowCheck 'recovery burst sheds <= 2 pictures' `
                        $(if ($null -eq $Metrics.droppedDelta) { 'UNMEASURED' } elseif ($Metrics.droppedDelta -le 2) { 'PASS' } else { 'FAIL' }) `
                        ("{0} pictures dropped after the suspend (L1 budget 8.39 MB is 0.8 s at 40 Mbps)" -f $Metrics.droppedDelta) `
                        'L1 acceptance: after a deliberate stall the frames_dropped delta is <= 2, not ~30'))
                    $Checks.Add((New-RowCheck 'stall recovered within 3 s' `
                        $(if ($null -eq $Metrics.stallRecoverSec) { 'UNMEASURED' } elseif ($Metrics.stallRecoverSec -le 3.0) { 'PASS' } else { 'FAIL' }) `
                        ("{0} s from stalled to live" -f $Metrics.stallRecoverSec) `
                        'C10: 3 s session silence, same session if data resumes inside it'))
                }
            }
            else {
                $Checks.Add((New-RowCheck 'wireless stall phase' 'SKIP' 'run without -Quick to include the 2 s silent drop' 'C10 1.5 s stall on Wi-Fi'))
            }
        }
        5 {
            # D6: row 5 had no gate, so "on Wi-Fi use Hardware" could only be read by eye. It is now
            # judged against row 4 (the Wi-Fi JPEG row): hardware must deliver pictures, must not add
            # more than one consumer tick of latency, and must actually be the bandwidth win it is
            # sold as. `nvenc:20000` is ~20 Mbps where q85 JPEG at 1080p60 is ~70-120 Mbps.
            $Checks.Add((New-RowCheck 'hardware decode delivered pictures' `
                $(if ($Metrics.framesDisplayed -gt 0 -and $Metrics.decodeErrors -eq 0) { 'PASS' } else { 'FAIL' }) `
                ("{0} pictures displayed, {1} decode errors, decode p50 {2} ms" -f $Metrics.framesDisplayed, $Metrics.decodeErrors, $Metrics.decodeP50) `
                'the "on Wi-Fi use Hardware" claim needs a picture at all'))
            $base = $All[4]
            if ($base -and $base.median -and $null -ne $base.median.handoffP95 -and $null -ne $Metrics.handoffP95) {
                $delta = [Math]::Round([double]$Metrics.handoffP95 - [double]$base.median.handoffP95, 2)
                $Checks.Add((New-RowCheck 'hardware is no slower than JPEG on the same Wi-Fi' `
                    $(if ($delta -le 20.0) { 'PASS' } else { 'FAIL' }) `
                    ("p95 delta {0} ms vs row 4 (one consumer tick of slack)" -f $delta) `
                    'the product claim "on Wi-Fi use Hardware" must not cost latency'))
                $baseKbps = $base.median.effectiveKbps
                if ($null -ne $baseKbps -and [double]$baseKbps -gt 0 -and $null -ne $Metrics.effectiveKbps) {
                    $ratio = [Math]::Round([double]$Metrics.effectiveKbps / [double]$baseKbps, 3)
                    $Checks.Add((New-RowCheck 'hardware is the bandwidth win it is sold as' `
                        $(if ($ratio -le 0.5) { 'PASS' } else { 'FAIL' }) `
                        ("{0} kbps effective = {1} of row 4's {2} kbps (target <= 0.5)" -f $Metrics.effectiveKbps, $ratio, $baseKbps) `
                        'nvenc:20000 + PCM audio is ~22 Mbps; q85 JPEG at 1080p60 is ~70-120 Mbps'))
                }
                else {
                    $Checks.Add((New-RowCheck 'hardware is the bandwidth win it is sold as' 'UNMEASURED' `
                        'one of the two rows has no effective kbps' 'the bandwidth half of the Wi-Fi claim'))
                }
            }
            else {
                $Checks.Add((New-RowCheck 'hardware is no slower than JPEG on the same Wi-Fi' 'UNMEASURED' `
                    'row 4 is not in this run, so there is nothing to compare the Wi-Fi hardware row against' `
                    'run -Link wifi so rows 4 and 5 are measured together'))
                $Checks.Add((New-RowCheck 'hardware is the bandwidth win it is sold as' 'UNMEASURED' `
                    'row 4 is not in this run' 'the bandwidth half of the Wi-Fi claim'))
            }
        }
        6 {
            $base = $All[1]
            if ($base -and $base.median -and $null -ne $base.median.handoffP95 -and $null -ne $Metrics.handoffP95) {
                $delta = [Math]::Round([double]$Metrics.handoffP95 - [double]$base.median.handoffP95, 2)
                $Checks.Add((New-RowCheck 'AEAD cost vs the no-PIN baseline' `
                    $(if ($delta -le 20.0) { 'PASS' } else { 'WARN' }) `
                    ("p95 delta {0} ms, effective {1} kbps vs {2}" -f $delta, $Metrics.effectiveKbps, $base.median.effectiveKbps) `
                    'L2: the record layer must not add a visible latency step at the real rate'))
            }
            else {
                $Checks.Add((New-RowCheck 'AEAD cost vs the no-PIN baseline' 'UNMEASURED' 'row 1 is not in this run' 'L2 AEAD cost'))
            }
        }
        7 {
            $Checks.Add((New-RowCheck 'state leaves live within 2 s' `
                $(if ($null -eq $Metrics.stateFlipSec) { 'UNMEASURED' } elseif ($Metrics.stateFlipSec -le 2.0) { 'PASS' } else { 'FAIL' }) `
                ("first non-live state {0} s after the last live line (target <= 2 s)" -f $Metrics.stateFlipSec) `
                '14.9: first non-live state within 2 s of a forced exit'))
            $Checks.Add((New-RowCheck 'reconnect well under 3 s' `
                $(if ($null -eq $Metrics.reconnectSec) { 'UNMEASURED' } elseif ($Metrics.reconnectSec -lt 3.0) { 'PASS' } else { 'FAIL' }) `
                ("live again {0} s after the dead state (gate < 3 s)" -f $Metrics.reconnectSec) `
                'tools/soak-link.ps1 reconnect gate is 3 s; C10 expects well under it'))
            $Checks.Add((New-RowCheck 'fast retry step 250 ms in the first 10 s' `
                $(if ($null -eq $Metrics.retryMs) { 'UNMEASURED' } elseif ($Metrics.retryMs -le 300) { 'PASS' } else { 'FAIL' }) `
                ("published retry_in_ms {0} (250 ms + <= 20 % jitter)" -f $Metrics.retryMs) `
                '14.9: 250 ms fast step for the first 10 s, then 250/500/1000/2000'))
        }
        8 {
            # D3: one number, this one — the pair's 2 h run is the authority. `tools/soak-link.ps1`
            # gates 3.0 MB/min for its 30 min loopback run; 2 h at 3 MB/min would allow 360 MB of
            # growth and call it a plateau, so the pair's gate is tighter and the report prints it.
            $rc = $Metrics.receiverCpu
            $limit = [double]$MaxMemorySlopeMbPerMin
            if ($rc -and $null -ne $rc.wsSlopeMBPerMin) {
                $Checks.Add((New-RowCheck 'receiver working set plateaus' `
                    $(if ($rc.wsSlopeMBPerMin -le $limit) { 'PASS' } else { 'FAIL' }) `
                    ("{0} MB/min over the settled span ({1} MB/h), limit {2} MB/min = {3} MB/h; max {4} MB" -f `
                        $rc.wsSlopeMBPerMin, [Math]::Round([double]$rc.wsSlopeMBPerMin * 60.0, 1), $limit, [Math]::Round($limit * 60.0, 1), $rc.wsMaxMB) `
                    'L8: memory slope must flatten; 2 h is the pair authority (soak-link.ps1 gates 3.0 MB/min for 30 min)'))
            }
            else {
                $Checks.Add((new-RowCheck 'receiver working set plateaus' 'UNMEASURED' `
                    ("fewer than 30 settled samples (run longer than 2 min); limit {0} MB/min = {1} MB/h" -f $limit, [Math]::Round($limit * 60.0, 1)) `
                    'L8 memory slope'))
            }
        }
    }
}

function Get-RowVerdict {
    param([object[]]$Checks)
    if (@($Checks | Where-Object { $_.status -eq 'FAIL' }).Count -gt 0) { return 'FAIL' }
    if (@($Checks | Where-Object { $_.status -in @('UNMEASURED', 'SKIP', 'WARN') }).Count -gt 0) { return 'INCOMPLETE' }
    'PASS'
}

# ---------------------------------------------------------------------------------------------
# Command lines and one local round (role both, and the sender side of role sender)
# ---------------------------------------------------------------------------------------------
function Build-Args {
    param($Config, [string]$Role, [string]$StatePath, [string]$Target, [double]$Seconds = 0, [double]$Fps = 0)
    $list = @('--role', $Role)
    if ($Role -eq 'sender') {
        $list += @('--port', "$Port")
        # L3: CPU-built JFIF NV12 planes, so the sender takes encode_jfif_nv12 without a GPU.
        if (($Config.PSObject.Properties.Name -contains 'nv12') -and $Config.nv12) {
            $list += @('--nv12')
        }
    }
    else {
        $list += @('--target', $Target, '--display-fps', "$([int]$(if ($Fps -gt 0) { $Fps } else { $Config.fps }))")
        # D2: the receiver keeps hardware-link pictures on the GPU. Sender-side only would be wrong:
        # the flag changes how the *decoder* publishes and how the harness polls (link_soak.rs:695).
        if (($Config.PSObject.Properties.Name -contains 'gpuFrames') -and $Config.gpuFrames) {
            $list += @('--gpu-frames')
        }
    }
    $list += @('--state', $StatePath, '--codec', $Config.codec)
    if ($Config.width -gt 0) {
        $list += @('--width', "$($Config.width)", '--height', "$($Config.height)", '--fps', "$($Config.fps)")
    }
    if ($Config.pin) { $list += @('--pin', $Config.pin) }
    $sec = if ($Seconds -gt 0) { $Seconds } else { $Config.seconds }
    $list += @('--seconds', ("{0:F0}" -f $sec))
    $list
}

function Format-Command {
    param([string[]]$Arguments)
    'link_soak.exe ' + (($Arguments | ForEach-Object { Quote-Arg $_ }) -join ' ')
}

function Invoke-LocalRound {
    param($Config, [int]$Rep, [string]$Dir)
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
    $rxJsonl = Join-Path $Dir 'receiver.jsonl'
    $txJsonl = Join-Path $Dir 'sender.jsonl'
    $rxCpu = Join-Path $Dir 'receiver-cpu.csv'
    $txCpu = Join-Path $Dir 'sender-cpu.csv'
    $target = "127.0.0.1:$Port"
    $rxSec = [double]$Config.seconds
    $txSec = $rxSec + 10.0
    $script:SuspendOk = $null
    $rx = Start-SoakProcess (Build-Args $Config 'receiver' $rxJsonl $target $rxSec) `
        (Join-Path $Dir 'receiver.out') (Join-Path $Dir 'receiver.err')
    Start-Sleep -Milliseconds 400
    $tx = Start-SoakProcess (Build-Args $Config 'sender' $txJsonl '' $txSec) `
        (Join-Path $Dir 'sender.out') (Join-Path $Dir 'sender.err')
    $cpu = @{ $rx.Id = $rxCpu; $tx.Id = $txCpu }
    if ($Config.killAt -gt 0) {
        $null = Wait-Sampled @($rx, $tx) $cpu @{ $tx.Id = [double]$Config.killAt } `
            ([int]($Config.killAt + 90.0)) 0 0 ($Config.killAt + 1.0) @($tx)
        Write-Log ("  k sat: sender killed at {0:N0} s; restarting after 2 s" -f $Config.killAt) 'DarkGray'
        Start-Sleep -Seconds 2
        $tx2Jsonl = Join-Path $Dir 'sender-restart.jsonl'
        $tx2Cpu = Join-Path $Dir 'sender-restart-cpu.csv'
        $sec2 = [Math]::Max(10.0, $rxSec - $Config.killAt - 2.0)
        $tx2 = Start-SoakProcess (Build-Args $Config 'sender' $tx2Jsonl '' $sec2) `
            (Join-Path $Dir 'sender-restart.out') (Join-Path $Dir 'sender-restart.err')
        $null = Wait-Sampled @($rx, $tx2) @{ $tx2.Id = $tx2Cpu } @{} ([int]($rxSec - $Config.killAt + 90.0))
        Merge-CpuCsv @($txCpu, $tx2Cpu) $txCpu
    }
    else {
        $null = Wait-Sampled @($rx, $tx) $cpu @{} ([int]($rxSec + 90.0)) $Config.suspendAt $Config.suspendSec
    }
    foreach ($p in @($rx, $tx)) {
        try { if (-not $p.HasExited) { $p.Kill($true) } } catch { }
    }
    [pscustomobject]@{
        ok = ((Test-Path -LiteralPath $rxJsonl) -and (Test-Path -LiteralPath $txJsonl))
        senderJsonl = $txJsonl; receiverJsonl = $rxJsonl
        senderCpu = $txCpu; receiverCpu = $rxCpu
        exitReceiver = $(try { $rx.ExitCode } catch { $null })
        exitSender = $(try { $tx.ExitCode } catch { $null })
    }
}

# ---------------------------------------------------------------------------------------------
# Shared row/plan state
# ---------------------------------------------------------------------------------------------
function Initialize-Rows {
    $script:RowsById = @{}
    foreach ($cfg in (Get-Matrix)) {
        $notes = @()
        if (($cfg.PSObject.Properties.Name -contains 'stimulusNote') -and $cfg.stimulusNote) { $notes = @([string]$cfg.stimulusNote) }
        $script:RowsById[$cfg.id] = [pscustomobject]@{
            id = $cfg.id; key = $cfg.key; name = $cfg.name; link = $cfg.link; decides = $cfg.decides
            codec = $cfg.codec; width = $cfg.width; height = $cfg.height; fps = $cfg.fps
            seconds = $cfg.seconds; pin = $cfg.pin; killAt = $cfg.killAt
            suspendAt = $cfg.suspendAt; suspendSec = $cfg.suspendSec
            gpuFrames = [bool](($cfg.PSObject.Properties.Name -contains 'gpuFrames') -and $cfg.gpuFrames)
            verdict = 'INCOMPLETE'; inScope = $true; checks = @(); runs = @(); median = $null; notes = $notes
        }
    }
}

function Set-RowSkipped {
    param($Row, [string]$Reason, [switch]$OutOfScope)
    if ($OutOfScope) {
        # Not a gap in this run: the row belongs to the other link. It is excluded from the suite
        # verdict but stays visible in the matrix with the reason, never as a silent PASS.
        $Row.verdict = 'OUT-OF-SCOPE'
        $Row.inScope = $false
        $Row.notes = @($Row.notes) + @("OUT OF SCOPE: $Reason")
        $Row.checks = @(New-RowCheck 'configuration in this run' 'OUT-OF-SCOPE' $Reason '')
        return
    }
    $Row.verdict = 'INCOMPLETE'
    $Row.inScope = $true
    $Row.notes = @($Row.notes) + @("SKIPPED: $Reason")
    $Row.checks = @(New-RowCheck 'configuration ran' 'SKIP' $Reason '')
}

function Set-ManualRow {
    param($Row)
    if ($AvReport -and (Test-Path -LiteralPath $AvReport)) {
        $text = Get-Content -LiteralPath $AvReport -Raw
        if ($text -match 'RESULT\s*=\s*PASS') {
            $Row.verdict = 'PASS'
            $Row.checks = @(New-RowCheck 'recorded-clip A/V offset' 'PASS' `
                ("the CHECKLIST report says RESULT=PASS: {0}" -f $AvReport) `
                'CHECKLIST.md section 4: |offset| p95 <= 40 ms, no single event > 80 ms')
            return
        }
        Set-RowSkipped $Row ("{0} does not contain RESULT=PASS" -f $AvReport)
        return
    }
    Set-RowSkipped $Row 'recorded-clip A/V offset can only be measured by hand (CHECKLIST.md); pass -AvReport <report with RESULT=PASS>'
}

function Test-LinkMatch {
    param($Config)
    if ($Link -eq 'auto' -or $Config.link -eq 'either') { return $true }
    if ($Role -eq 'both') { return $true }
    return ($Config.link -eq $Link)
}

function Get-LinkAddress {
    param([string]$Kind)
    try {
        $adapters = @(Get-NetAdapter -Physical -ErrorAction SilentlyContinue | Where-Object Status -eq 'Up')
        $pick = if ($Kind -eq 'wifi') {
            @($adapters | Where-Object { $_.PhysicalMediaType -match '802.11|Wireless|Wi-Fi' -or $_.InterfaceDescription -match 'Wi-Fi|Wireless|802.11' })
        }
        elseif ($Kind -eq '1gbe') {
            @($adapters | Where-Object { $_.PhysicalMediaType -match 'Ethernet' -or $_.MediaType -match '802.3' })
        }
        else { @() }
        foreach ($a in $pick) {
            $ip = @(Get-NetIPAddress -InterfaceIndex $a.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue |
                Where-Object { $_.IPAddress -notmatch '^169\.254\.' })
            if ($ip.Count) { return [string]$ip[0].IPAddress }
        }
    }
    catch { }
    Get-LocalIPv4
}

function Write-Heartbeat {
    param([string]$RoleName)
    $path = Join-Path $script:StateDir ("running-{0}-{1}.json" -f $env:COMPUTERNAME, $RoleName)
    Write-Json $path ([pscustomobject]@{ machine = $env:COMPUTERNAME; role = $RoleName; pid = $PID; utc = (Get-Date).ToUniversalTime().ToString('o'); runId = $script:RunId })
}

function Remove-Heartbeat {
    if (-not $script:StateDir -or -not $script:RunId) { return }
    $path = Join-Path $script:StateDir ("running-{0}-{1}.json" -f $env:COMPUTERNAME, $Role)
    $doc = Read-Json $path
    if ($doc -and $doc.runId -eq $script:RunId) {
        Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    }
}

function Assert-NoSoak {
    if ($Force) { return }
    $local = @(Get-Process -Name link_soak -ErrorAction SilentlyContinue)
    if ($local.Count -gt 0) {
        throw ("a link_soak is already running here (pid {0}); stop it or pass -Force" -f (($local | ForEach-Object Id) -join ', '))
    }
    $others = @(Get-ChildItem -LiteralPath $script:StateDir -Filter 'running-*.json' -File -ErrorAction SilentlyContinue)
    foreach ($f in $others) {
        $doc = Read-Json $f.FullName
        if (-not $doc -or -not $doc.utc) { continue }
        if ($doc.machine -eq $env:COMPUTERNAME) { continue }
        try {
            $age = ((Get-Date).ToUniversalTime() - [DateTime]::Parse($doc.utc).ToUniversalTime()).TotalSeconds
            if ($age -ge -5 -and $age -le 90) {
                throw ("{0} reports a live link-pair soak ({1}, pid {2}, {3:N0} s old); pass -Force only if it is dead" -f
                    $doc.machine, $doc.role, $doc.pid, $age)
            }
        }
        catch [System.Management.Automation.RuntimeException] { throw }
        catch { }
    }
}

# ---------------------------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------------------------
function Get-BuildIdentity {
    # D8: the pair is one build or it is two experiments. `git HEAD` misses a dirty tree, the exe
    # hash misses nothing but is easy to rebuild away, and the change hash covers the tracked diff.
    # Compare all three and name which one differs; `ok = $null` means "not provable yet" (the peer
    # had not started when this was asked), which is never a pass.
    $local = $script:HostFacts
    if (-not $local) { return $null }
    if ($Role -eq 'both') {
        return [pscustomobject]@{
            ok = $true; checked = $true; reasons = @()
            localHead = $local.git.head; peerHead = $local.git.head
            localExe = $(if ($local.exe) { $local.exe.sha256 } else { $null })
            peerExe = $(if ($local.exe) { $local.exe.sha256 } else { $null })
            localStatus = $local.git.statusHash; peerStatus = $local.git.statusHash
            note = 'one machine (-Role both): the two roles ran the same exe by construction'
        }
    }
    $peer = $script:PeerFacts
    $localExe = $(if ($local.exe) { $local.exe.sha256 } else { $null })
    $peerExe = $(if ($peer -and $peer.exe) { $peer.exe.sha256 } else { $null })
    $localHead = [string]$local.git.head
    $peerHead = $(if ($peer -and $peer.git) { [string]$peer.git.head } else { '' })
    $localStatus = [string]$local.git.statusHash
    $peerStatus = $(if ($peer -and $peer.git) { [string]$peer.git.statusHash } else { '' })
    $id = [pscustomobject]@{
        ok = $null; checked = $false; reasons = @()
        localHead = $localHead; peerHead = $peerHead; localExe = $localExe; peerExe = $peerExe
        localStatus = $localStatus; peerStatus = $peerStatus
        note = $(if ($peer) { '' } else { 'the peer did not report its host facts (no host-*.json in the shared folder)' })
    }
    if (-not $peer) { return $id }
    $reasons = @()
    if (-not $localExe -or -not $peerExe) { $reasons += 'one side did not report link_soak.exe SHA-256' }
    elseif ($localExe -ne $peerExe) { $reasons += ("link_soak.exe differs: {0} here, {1} on {2}" -f $localExe, $peerExe, $peer.machine) }
    if (-not $localHead -or -not $peerHead) { $reasons += 'one side did not report git HEAD' }
    elseif ($localHead -ne $peerHead) { $reasons += ("git HEAD differs: {0} here, {1} on {2}" -f $localHead, $peerHead, $peer.machine) }
    if (-not $localStatus -or -not $peerStatus) { $reasons += 'one side did not report its change hash' }
    elseif ($localStatus -ne $peerStatus) { $reasons += ("the tree differs beyond the commit (dirty change hash): {0} here, {1} on {2}" -f $localStatus, $peerStatus, $peer.machine) }
    $id.reasons = $reasons
    $id.checked = $true
    $id.ok = ($reasons.Count -eq 0)
    $id
}

function Format-Num {
    param($Value, [string]$Format = '{0:N1}', [string]$Unit = '')
    if ($null -eq $Value -or "$Value" -eq '') { return 'n/a' }
    try { return (($Format -f [double]$Value) + $Unit) } catch { return [string]$Value }
}

function Format-Text {
    param($Value)
    if ($null -eq $Value -or "$Value" -eq '') { return 'n/a' }
    ([string]$Value).Replace('|', '\|').Replace("`r", ' ').Replace("`n", ' ')
}

function Get-MedianLine {
    param($Row)
    $m = $Row.median
    if (-not $m) { return 'no metrics (the round did not produce JSONL)' }
    ("p50 {0} / p95 {1} / max {2} ms; dropped {3}, idle {4}, stale {5}; decode errors {6} / backlog {7}; orderer {8} ({9} ms); ring {10}/{11} ({12} MB); kernel {13} KB; {14} kbps (effective {15}); audio cut {16}" -f
        (Format-Num $m.handoffP50), (Format-Num $m.handoffP95), (Format-Num $m.handoffMax),
        $m.dropped, $m.idle, $m.stale, $m.decodeErrors, $m.decodeBacklog, $m.ordererStalls, $m.ordererStallMs,
        (Format-Num $m.ringFramesMax '{0:N0}'), (Format-Num $m.ringCapMax '{0:N0}'), (Format-Num $m.ringMB), (Format-Num ([double]$m.kernelBytes / 1KB) '{0:N0}'),
        $m.kbps, $m.effectiveKbps, $m.audioCut)
}

function Update-PeerFacts {
    if ($Role -eq 'both' -or -not $script:StateDir) { return }
    $files = @(Get-ChildItem -LiteralPath $script:StateDir -Filter 'host-*.json' -File -ErrorAction SilentlyContinue)
    foreach ($f in $files) {
        $doc = Read-Json $f.FullName
        if ($doc -and $doc.machine -and $doc.machine -ne $env:COMPUTERNAME) {
            $script:PeerFacts = $doc
            break
        }
    }
    if ($script:PeerFacts) {
        $offset = if ($script:Clock) { -1.0 * [double]$script:Clock.offsetMs } else { $null }
        $script:PeerFacts | Add-Member -NotePropertyName clockOffsetMs -NotePropertyValue $offset -Force
    }
}

function Write-Report {
    param([string]$PathMd, [string]$PathJson, [bool]$Complete)
    # The suite verdict is over the rows *in scope for this run*, plus the build identity gate
    # (D8). Rows that belong to the other link are OUT-OF-SCOPE, not gaps, so a `-Link 1gbe` run can
    # be PASS over its own six rows; a row that could not be measured stays INCOMPLETE and the
    # section below says which and why. `ok = $null` (the peer never reported) is never a pass.
    $identity = Get-BuildIdentity
    $inScope = @($script:RowsById.Values | Where-Object { $_.inScope })
    $outOfScope = @($script:RowsById.Values | Where-Object { -not $_.inScope })
    $failed = @($inScope | Where-Object { $_.verdict -eq 'FAIL' })
    $gaps = @($inScope | Where-Object { $_.verdict -ne 'PASS' -and $_.verdict -ne 'FAIL' })
    $suite = if (($identity -and $identity.ok -eq $false) -or $failed.Count -gt 0) { 'FAIL' }
        elseif (-not $identity -or $identity.ok -eq $null) { 'INCOMPLETE' }
        elseif ($gaps.Count -gt 0) { 'INCOMPLETE' }
        elseif ($inScope.Count -eq 0) { 'INCOMPLETE' }
        else { 'PASS' }
    # A same-box rehearsal can now reach every gate, because row 3's GPU check is real. It must not
    # become the [2PC] evidence: one CPU, one clock and one NIC cannot answer the pair's questions.
    $rehearsal = ($Role -eq 'both' -and $suite -eq 'PASS')
    if ($rehearsal) { $suite = 'INCOMPLETE' }
    $md = New-Object System.Text.StringBuilder
    $nl = { param($t = '') [void]$md.AppendLine($t) }
    & $nl '# Ferrous Link two-machine report'
    & $nl
    & $nl ("RESULT={0}  " -f $suite)
    & $nl ("Run ``{0}`` - {1} role, started {2:o}, finished {3:o}  " -f $script:RunId, $Role, $script:Started, (Get-Date))
    & $nl ("Tree ``{0}`` at ``{1}``{2}; harness ``{3}`` (sha256 ``{4}``)  " -f
        $script:RepoRoot, $script:HostFacts.git.head,
        $(if ($script:HostFacts.git.dirty -gt 0) { " with $($script:HostFacts.git.dirty) dirty file(s)" } else { ', clean' }),
        $script:LinkExe, $script:HostFacts.exe.sha256)
    & $nl ("Repeat: {0}; Quick: {1}; link filter: {2}; configs: {3}  " -f $Repeat, [bool]$Quick, $Link,
        $(if ($Configs.Count) { $Configs -join ',' } else { 'all' }))
    $scopeText = (@($inScope | Sort-Object id | ForEach-Object { $_.id }) -join ',')
    $outText = if ($outOfScope.Count) { (@($outOfScope | Sort-Object id | ForEach-Object { $_.id }) -join ',') } else { 'none' }
    & $nl ("Scope: {0} row(s) in this run ({1}); out of scope: {2}; memory gate {3} MB/min ({4} MB/h)  " -f
        $inScope.Count, $scopeText, $outText, $MaxMemorySlopeMbPerMin, [Math]::Round([double]$MaxMemorySlopeMbPerMin * 60.0, 1))
    & $nl
    & $nl '## The pair'
    & $nl
    & $nl '| role | machine | CPU | GPU | link | speed | clock offset | RTT |'
    & $nl '|---|---|---|---|---|---|---|---|'
    $hb = $script:HostFacts
    $linkText = (@($hb.link.adapters | ForEach-Object { "$($_.name) $($_.type) $($_.speed)" }) -join '; ')
    $gpuText = (@($hb.gpu | ForEach-Object { $_.name }) -join '; ')
    $clockText = if ($script:Clock) { "{0} ms" -f (Format-Num $script:Clock.offsetMs '{0:N1}') } else { 'unmeasured' }
    $rttText = if ($script:Clock) { "{0} ms" -f (Format-Num $script:Clock.rttMs '{0:N1}') } else { 'n/a' }
    & $nl ("| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} |" -f $Role, $hb.machine, (Format-Text $hb.cpu),
        (Format-Text $gpuText), (Format-Text $linkText), (Format-Num $hb.link.linkSpeedMbps '{0:N0} Mbps'), $clockText, $rttText)
    if ($script:PeerFacts) {
        $p = $script:PeerFacts
        & $nl ("| peer | {0} | {1} | {2} | {3} | {4} | {5} | |" -f
            (Format-Text $p.machine), (Format-Text $p.cpu), (Format-Text (@($p.gpu | ForEach-Object { $_.name }) -join '; ')),
            (Format-Text (@($p.link.adapters | ForEach-Object { "$($_.name) $($_.type) $($_.speed)" }) -join '; ')),
            (Format-Num $p.link.linkSpeedMbps '{0:N0} Mbps'), (Format-Text $p.clockOffsetMs))
    }
    & $nl
    & $nl '> The clock offset is measured over TCP and reported, never corrected (positive = the peer''s'
    & $nl '> clock is ahead). Every receiver timing is a difference on the receiver clock, so an offset'
    & $nl '> cannot change a hand-off number. It matters only when lining the two JSONL files up by'
    & $nl '> wall time.'
    & $nl
    & $nl '## Build identity'
    & $nl
    & $nl '| | local | peer |'
    & $nl '|---|---|---|'
    & $nl ("| git HEAD | ``{0}`` | ``{1}`` |" -f (Format-Text $(if ($identity) { $identity.localHead } else { '' })), (Format-Text $(if ($identity) { $identity.peerHead } else { '' })))
    & $nl ("| change hash | ``{0}`` | ``{1}`` |" -f (Format-Text $(if ($identity) { $identity.localStatus } else { '' })), (Format-Text $(if ($identity) { $identity.peerStatus } else { '' })))
    & $nl ("| link_soak.exe sha256 | ``{0}`` | ``{1}`` |" -f (Format-Text $(if ($identity) { $identity.localExe } else { '' })), (Format-Text $(if ($identity) { $identity.peerExe } else { '' })))
    & $nl
    $idStatus = if (-not $identity -or $null -eq $identity.ok) { 'UNMEASURED' } elseif ($identity.ok) { 'PASS' } else { 'FAIL' }
    $idWhy = if (-not $identity) { 'no host facts' }
        elseif ($identity.reasons -and $identity.reasons.Count -gt 0) { ($identity.reasons -join '; ') }
        elseif ($identity.note) { $identity.note }
        else { 'the two PCs ran the same commit, the same change hash and the same link_soak.exe' }
    & $nl ("**{0}** - {1}. A mismatch fails the whole run: it is two experiments, not one." -f $idStatus, (Format-Text $idWhy))
    if ($rehearsal) {
        & $nl
        & $nl '**Rehearsal** - `-Role both` runs both roles on one machine (one CPU, one clock, one NIC), so a'
        & $nl 'clean result is still INCOMPLETE: this report is orchestration evidence, not the two-machine gate.'
    }
    & $nl
    & $nl '## Matrix'
    & $nl
    & $nl '| # | configuration | p50 / p95 / max (ms) | drops / idle / stale | decode err / backlog | orderer | ring | wire kbps | verdict |'
    & $nl '|---|---|---|---|---|---|---|---|---|'
    foreach ($row in ($script:RowsById.Values | Sort-Object id)) {
        $m = $row.median
        $lat = if ($m) { "$(Format-Num $m.handoffP50) / $(Format-Num $m.handoffP95) / $(Format-Num $m.handoffMax)" } else { 'n/a' }
        $drops = if ($m) { "$($m.dropped) / $($m.idle) / $($m.stale)" } else { 'n/a' }
        $decode = if ($m) { "$($m.decodeErrors) / $($m.decodeBacklog)" } else { 'n/a' }
        $order = if ($m) { "$($m.ordererStalls) $($m.ordererStallMs) ms" } else { 'n/a' }
        $ring = if ($m) { "$(Format-Num $m.ringFramesMax '{0:N0}')/$(Format-Num $m.ringCapMax '{0:N0}')" } else { 'n/a' }
        $kbps = if (-not $m) { 'n/a' } elseif ($m.effectiveKbps) { "$($m.effectiveKbps)" } else { "$($m.kbps)" }
        & $nl ("| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} | **{8}** |" -f
            $row.id, (Format-Text $row.name), $lat, $drops, $decode, $order, $ring, $kbps, $row.verdict)
    }
    & $nl
    & $nl 'Verdicts: **PASS** = every quoted criterion passed; **FAIL** = a quoted criterion failed;'
    & $nl '**INCOMPLETE** = not run, a sub-check could not be measured on this pair, or a WARN/UNMEASURED'
    & $nl 'check exists (WARN never counts as PASS); **OUT-OF-SCOPE** = the row belongs to the other link'
    & $nl 'and this run did not include it - it is not a pass and not a gap in this run.'
    & $nl
    & $nl ("Rows: {0} in scope - **{1} PASS**, **{2} FAIL**, **{3} INCOMPLETE**; {4} out of scope. Build identity: **{5}**." -f
        $inScope.Count,
        @($inScope | Where-Object { $_.verdict -eq 'PASS' }).Count,
        $failed.Count, $gaps.Count, $outOfScope.Count, $idStatus)
    & $nl
    & $nl '## Verdicts'
    & $nl
    & $nl '| # | verdict | why |'
    & $nl '|---|---|---|'
    foreach ($row in ($script:RowsById.Values | Sort-Object id)) {
        if (-not $row.inScope) {
            $why = if (@($row.notes).Count -gt 0) { @($row.notes) -join '; ' }
                elseif (@($row.checks).Count -gt 0) { $row.checks[0].detail }
                else { 'not in this run' }
        }
        elseif ($row.verdict -eq 'PASS') {
            $why = 'every quoted check passed'
        }
        else {
            $bad = @($row.checks | Where-Object { $_.status -ne 'PASS' } | ForEach-Object { "$($_.status): $($_.name) - $($_.detail)" })
            $why = if ($bad.Count -gt 0) { $bad -join '; ' } elseif (@($row.notes).Count -gt 0) { @($row.notes) -join '; ' } else { 'no checks recorded' }
        }
        & $nl ("| {0} | **{1}** | {2} |" -f $row.id, $row.verdict, (Format-Text $why))
    }
    & $nl
    & $nl '## Per configuration'
    & $nl
    foreach ($row in ($script:RowsById.Values | Sort-Object id)) {
        & $nl ("### {0}. {1} - **{2}**" -f $row.id, $row.name, $row.verdict)
        & $nl
        & $nl ("Decides: {0}" -f $row.decides)
        & $nl ("Codec ``{0}``, {1}x{2} at {3} fps, {4} s, link {5}{6}{7}" -f $row.codec, $row.width, $row.height, $row.fps,
            $row.seconds, $row.link,
            $(if ($row.pin) { ", --pin set" } else { '' }),
            $(if ($row.killAt -gt 0) { ", sender killed at $($row.killAt) s" } elseif ($row.suspendAt -gt 0) { ", sender suspended for $($row.suspendSec) s at $($row.suspendAt) s" } else { '' }))
        & $nl
        if ($row.checks.Count -gt 0) {
            & $nl '| criterion | status | measured | source |'
            & $nl '|---|---|---|---|'
            foreach ($c in $row.checks) {
                & $nl ("| {0} | **{1}** | {2} | {3} |" -f (Format-Text $c.name), $c.status, (Format-Text $c.detail), (Format-Text $c.criterion))
            }
            & $nl
        }
        & $nl ("Median: {0}" -f (Get-MedianLine $row))
        if ($row.runs.Count -gt 1) {
            & $nl ("Runs: {0}; p95 spread {1} ms; max spread {2} ms" -f $row.runs.Count, $row.median.spread.handoffP95, $row.median.spread.handoffMax)
        }
        if ($row.median -and $row.median.stateTimeline) {
            & $nl ("State timeline: {0}" -f (Format-Text $row.median.stateTimeline))
        }
        if ($row.median -and $row.median.capReason) {
            & $nl ("Ring cap: {0}" -f (Format-Text $row.median.capReason))
        }
        if ($row.median -and $row.median.senderCpu) {
            & $nl ("Sender CPU: {0} s over {1} s; working set max {2} MB" -f
                $row.median.senderCpu.cpuSeconds, $row.median.senderCpu.seconds, $row.median.senderCpu.wsMaxMB)
        }
        if ($row.median -and $row.median.receiverCpu) {
            & $nl ("Receiver CPU: {0} s over {1} s; working set max {2} MB, slope {3} MB/min" -f
                $row.median.receiverCpu.cpuSeconds, $row.median.receiverCpu.seconds, $row.median.receiverCpu.wsMaxMB,
                (Format-Num $row.median.receiverCpu.wsSlopeMBPerMin '{0:N2}'))
        }
        foreach ($n in @($row.notes)) { & $nl ("Note: {0}" -f $n) }
        & $nl
    }
    & $nl '## What this run does not decide'
    & $nl
    & $nl '- The true A/V offset (no timestamp on the audio sink) and JPEG decode offload (does not exist).'
    & $nl '  Row 9 can only come from the recorded clip; without `-AvReport` it is INCOMPLETE.'
    & $nl '  With `-NoGpuFrames` row 3 measures the memory path, so the GPU half is UNMEASURED by choice.'
    & $nl '- A loopback `-Role both` run is orchestration evidence only: both roles share one CPU and one'
    & $nl '  clock, so it can never decide a Wi-Fi, L1, L15 or L17 question.'
    & $nl '- Packet loss: the link is TCP, so "dropped" is an app backlog, not a lost datagram.'
    & $nl '- Rows for the other link: they are OUT-OF-SCOPE here. The nine are covered by the two runs'
    & $nl '  (`-Link 1gbe` and `-Link wifi`); PASS in one run says nothing about the other link.'
    & $nl
    & $nl '## Artefacts'
    & $nl
    & $nl ("Local output: ``{0}``; shared state: ``{1}``" -f $script:OutDir, $script:StateDir)
    & $nl
    & $nl 'The Markdown is generated from the JSON next to it; both are rewritten on Ctrl+C with the rows'
    & $nl 'that completed.'
    Write-Utf8 $PathMd $md.ToString()

    $rowsJson = @()
    foreach ($row in ($script:RowsById.Values | Sort-Object id)) {
        $rowsJson += [ordered]@{
            id = $row.id; key = $row.key; name = $row.name; link = $row.link; decides = $row.decides
            codec = $row.codec; width = $row.width; height = $row.height; fps = $row.fps
            seconds = $row.seconds; pin = $(if ($row.pin) { '****' } else { '' }); killAt = $row.killAt
            suspendAt = $row.suspendAt; suspendSec = $row.suspendSec
            gpuFrames = [bool]$row.gpuFrames; inScope = [bool]$row.inScope
            verdict = $row.verdict; checks = @($row.checks); median = $row.median; runs = @($row.runs)
            notes = @($row.notes)
        }
    }
    $doc = [ordered]@{
        schema = 1; tool = 'tools/link-pair.ps1'; runId = $script:RunId; role = $Role
        started = $script:Started.ToString('o'); finished = (Get-Date).ToString('o')
        verdict = $suite; quick = [bool]$Quick; repeat = $Repeat; link = $Link
        memoryGateMbPerMin = $MaxMemorySlopeMbPerMin
        scope = [ordered]@{
            inScope = @($inScope | Sort-Object id | ForEach-Object { $_.id })
            outOfScope = @($outOfScope | Sort-Object id | ForEach-Object { $_.id })
        }
        buildIdentity = $identity
        configs = @($Configs); clock = $script:Clock; hosts = [ordered]@{
            local = $script:HostFacts; peer = $script:PeerFacts
        }
        rows = $rowsJson; outDir = $script:OutDir; stateDir = $script:StateDir
        exe = $script:HostFacts.exe; git = $script:HostFacts.git
    }
    Write-Json $PathJson $doc
    return $suite
}

# ---------------------------------------------------------------------------------------------
# Rounds: local pair (both) and the sender half of a network pair
# ---------------------------------------------------------------------------------------------
function Get-GoName {
    param($Config, [int]$Rep)
    "go-$($script:RunId)-$($Config.id)-r$Rep.json"
}

function Get-GoDoc {
    param($Config, [int]$Rep)
    [ordered]@{
        runId = $script:RunId; id = $Config.id; key = $Config.key; rep = $Rep
        codec = $Config.codec; width = $Config.width; height = $Config.height; fps = $Config.fps
        seconds = $Config.seconds; pin = $Config.pin; killAt = $Config.killAt
        port = $Port; senderAddress = $script:HostFacts.link.addressForLink
        gpuFrames = [bool](($Config.PSObject.Properties.Name -contains 'gpuFrames') -and $Config.gpuFrames)
        env = $(if ($Config.PSObject.Properties.Name -contains 'env') { $Config.env } else { @{} })
        utc = (Get-Date).ToUniversalTime().ToString('o')
    }
}

function Get-ConfigEnv {
    param($Config)
    $hash = @{}
    if ($Config -and $Config.PSObject.Properties.Name -contains 'env' -and $Config.env) {
        foreach ($p in $Config.env.PSObject.Properties) { $hash[$p.Name] = [string]$p.Value }
    }
    $hash
}

function Invoke-BothMatrix {
    $matrix = Get-Matrix
    $index = 0
    foreach ($cfg in $matrix) {
        $index++
        $row = $script:RowsById[$cfg.id]
        if ($cfg.manual) { Set-ManualRow $row; continue }
        if (-not (Test-LinkMatch $cfg)) {
            Set-RowSkipped $row ("declared link is {0}, this run is {1}" -f $cfg.link, $Link) -OutOfScope
            continue
        }
        Write-Log ("[{0}/{1}] {2} ({3}s x {4})" -f $index, $matrix.Count, $cfg.name, $cfg.seconds, $Repeat) 'Cyan'
        if (($cfg.PSObject.Properties.Name -contains 'stimulusNote') -and $cfg.stimulusNote) {
            Write-Log ("  note: {0}" -f $cfg.stimulusNote) 'Yellow'
        }
        Write-Heartbeat $Role
        $rounds = @()
        for ($rep = 1; $rep -le $Repeat; $rep++) {
            if ($script:Interrupted) { break }
            $dir = Join-Path $script:OutDir ("both\{0}-r{1}" -f $cfg.key, $rep)
            $round = Invoke-LocalRound $cfg $rep $dir
            if (-not $round.ok) {
                $row.notes = @($row.notes) + @("round $rep produced no JSONL ($dir)")
                continue
            }
            $m = Measure-Run $cfg $round.senderJsonl $round.receiverJsonl $round.senderCpu $round.receiverCpu
            $m | Add-Member -NotePropertyName dir -NotePropertyValue $dir -Force
            $rounds += [pscustomobject]@{ metrics = $m; dir = $dir }
        }
        if ($rounds.Count -eq 0) {
            $row.verdict = 'INCOMPLETE'
            $row.checks = @(New-RowCheck 'configuration ran' 'SKIP' 'no round produced receiver JSONL' '')
            continue
        }
        $row.runs = @($rounds | ForEach-Object { $_.metrics })
        $row.median = Get-Aggregate $row.runs
        $checks = New-Object System.Collections.Generic.List[object]
        Add-CommonChecks $checks $cfg $row.median
        Add-RowChecks $checks $cfg $row.median $script:RowsById
        $row.checks = $checks.ToArray()
        $row.verdict = Get-RowVerdict $row.checks
        Write-Log ("  {0}: {1} (p95 {2} ms)" -f $cfg.key, $row.verdict, (Format-Num $row.median.handoffP95)) `
            $(if ($row.verdict -eq 'PASS') { 'Green' } elseif ($row.verdict -eq 'FAIL') { 'Red' } else { 'Yellow' })
    }
}

function Invoke-SenderRound {
    param($Config, [int]$Rep)
    $dir = Join-Path $script:OutDir ("sender\{0}-r{1}" -f $Config.key, $Rep)
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $txJsonl = Join-Path $dir 'sender.jsonl'
    $txCpu = Join-Path $dir 'sender-cpu.csv'
    $rxSec = [double]$Config.seconds
    $txSec = $rxSec + 10.0
    $script:SuspendOk = $null
    Write-Json (Join-Path $script:StateDir (Get-GoName $Config $Rep)) (Get-GoDoc $Config $Rep)
    $tx = Start-SoakProcess (Build-Args $Config 'sender' $txJsonl '' $txSec) `
        (Join-Path $dir 'sender.out') (Join-Path $dir 'sender.err') (Get-ConfigEnv $Config)
    if ($Config.killAt -gt 0) {
        $null = Wait-Sampled @($tx) @{ $tx.Id = $txCpu } @{ $tx.Id = [double]$Config.killAt } `
            ([int]($Config.killAt + 90.0)) 0 0 ($Config.killAt + 1.0) @($tx)
        Write-Log ("  kill: sender killed at {0:N0} s; restarting after 2 s" -f $Config.killAt) 'DarkGray'
        Start-Sleep -Seconds 2
        $tx2Jsonl = Join-Path $dir 'sender-restart.jsonl'
        $tx2Cpu = Join-Path $dir 'sender-restart-cpu.csv'
        $sec2 = [Math]::Max(10.0, $rxSec - $Config.killAt - 2.0)
        $tx2 = Start-SoakProcess (Build-Args $Config 'sender' $tx2Jsonl '' $sec2) `
            (Join-Path $dir 'sender-restart.out') (Join-Path $dir 'sender-restart.err') (Get-ConfigEnv $Config)
        $null = Wait-Sampled @($tx2) @{ $tx2.Id = $tx2Cpu } @{} ([int]($rxSec - $Config.killAt + 90.0))
        Merge-CpuCsv @($txCpu, $tx2Cpu) $txCpu
    }
    else {
        $null = Wait-Sampled @($tx) @{ $tx.Id = $txCpu } @{} ([int]($txSec + 90.0)) $Config.suspendAt $Config.suspendSec
    }
    try { if (-not $tx.HasExited) { $tx.Kill($true) } } catch { }
    $donePath = Join-Path $script:StateDir ("done-$($script:RunId)-$($Config.id)-r$Rep.json")
    $done = Wait-File $donePath ([int]($rxSec + 300.0)) 'the receiver result'
    $rxJsonl = [string]$done.receiverJsonl
    $rxCpu = [string]$done.receiverCpu
    if ($script:PeerFacts -and $done.host) { $script:PeerFacts.clockOffsetMs = $done.host.clockOffsetMs }
    [pscustomobject]@{
        ok = ((Test-Path -LiteralPath $txJsonl) -and (Test-Path -LiteralPath $rxJsonl))
        senderJsonl = $txJsonl; receiverJsonl = $rxJsonl
        senderCpu = $txCpu; receiverCpu = $rxCpu
        exitSender = $(try { $tx.ExitCode } catch { $null })
        exitReceiver = $done.exit
    }
}

function Write-Plan {
    # The receiver adopts the run id from this file and then follows go/stop markers. It is written
    # before any row and also before a refusal (a build mismatch), so the receiver joins, reads it,
    # sees the stop marker and exits cleanly instead of waiting out its 10-minute deadline.
    $matrix = Get-Matrix
    $plan = [ordered]@{
        runId = $script:RunId; tool = 'tools/link-pair.ps1'; utc = (Get-Date).ToUniversalTime().ToString('o')
        repeat = $Repeat; port = $Port; clockPort = $ClockPort
        sender = $script:HostFacts; link = $Link
        matrix = @($matrix)
    }
    Write-Json (Join-Path $script:StateDir 'plan.json') $plan
}

function Invoke-SenderMatrix {
    $matrix = Get-Matrix
    Write-Plan
    $index = 0
    foreach ($cfg in $matrix) {
        $index++
        $row = $script:RowsById[$cfg.id]
        if ($cfg.manual) { Set-ManualRow $row; continue }
        if (-not (Test-LinkMatch $cfg)) {
            Set-RowSkipped $row ("declared link is {0}, this run is {1}" -f $cfg.link, $Link) -OutOfScope
            continue
        }
        Write-Log ("[{0}/{1}] {2} ({3}s x {4})" -f $index, $matrix.Count, $cfg.name, $cfg.seconds, $Repeat) 'Cyan'
        if (($cfg.PSObject.Properties.Name -contains 'stimulusNote') -and $cfg.stimulusNote) {
            Write-Log ("  note: {0}" -f $cfg.stimulusNote) 'Yellow'
        }
        Write-Heartbeat $Role
        $rounds = @()
        for ($rep = 1; $rep -le $Repeat; $rep++) {
            if ($script:Interrupted) { break }
            $round = Invoke-SenderRound $cfg $rep
            if (-not $round.ok) {
                $row.notes = @($row.notes) + @("round $rep did not produce both JSONL sides")
                continue
            }
            $m = Measure-Run $cfg $round.senderJsonl $round.receiverJsonl $round.senderCpu $round.receiverCpu
            $rounds += [pscustomobject]@{ metrics = $m; dir = (Split-Path -Parent $round.senderJsonl) }
            if (-not $Keep) {
                Remove-Item -LiteralPath (Join-Path $script:StateDir (Get-GoName $cfg $rep)) -Force -ErrorAction SilentlyContinue
            }
        }
        if ($rounds.Count -eq 0) {
            $row.verdict = 'INCOMPLETE'
            $row.checks = @(New-RowCheck 'configuration ran' 'SKIP' 'the receiver did not return a usable pair of files' '')
            continue
        }
        $row.runs = @($rounds | ForEach-Object { $_.metrics })
        $row.median = Get-Aggregate $row.runs
        $checks = New-Object System.Collections.Generic.List[object]
        Add-CommonChecks $checks $cfg $row.median
        Add-RowChecks $checks $cfg $row.median $script:RowsById
        $row.checks = $checks.ToArray()
        $row.verdict = Get-RowVerdict $row.checks
        Write-Log ("  {0}: {1} (p95 {2} ms)" -f $cfg.key, $row.verdict, (Format-Num $row.median.handoffP95)) `
            $(if ($row.verdict -eq 'PASS') { 'Green' } elseif ($row.verdict -eq 'FAIL') { 'Red' } else { 'Yellow' })
    }
}

# ---------------------------------------------------------------------------------------------
# L17: decode-priority A/B on the receiver (escape hatch vs default, -L17)
# ---------------------------------------------------------------------------------------------
function Invoke-L17 {
    $row = $script:RowsById[1]
    if (-not $row -or -not $row.median) { return }
    $checks = New-Object System.Collections.Generic.List[object]
    foreach ($c in @($row.checks)) { $checks.Add($c) }
    if ($Role -eq 'both') {
        $checks.Add((New-RowCheck 'L17 decode priority A/B' 'UNMEASURED' `
            'loopback shares the decoder and encoder cores; run -L17 on the pair' `
            'L17 acceptance: the normal round must not beat the default by >= 1 ms, p50 unchanged, no drop increase, encoder frame rate kept'))
        $row.checks = $checks.ToArray()
        $row.verdict = Get-RowVerdict $row.checks
        return
    }
    Write-Log '  L17: receiver decode at normal priority for 120 s (escape hatch; the default is below-normal)' 'Cyan'
    $cfg = [pscustomobject]@{
        id = 0; key = 'l17'; codec = 'jpeg85'; width = 1920; height = 1080; fps = 60
        seconds = 120.0; pin = ''; killAt = 0; suspendAt = 0; suspendSec = 0; link = 'either'
        env = @{ FERROUS_LINK_DECODE_PRIORITY = 'normal' }
    }
    $round = Invoke-SenderRound $cfg 1
    if (-not $round.ok) {
        $checks.Add((New-RowCheck 'L17 decode priority A/B' 'UNMEASURED' 'the L17 round produced no JSONL pair' 'L17 acceptance'))
    }
    else {
        $m = Measure-Run $cfg $round.senderJsonl $round.receiverJsonl $round.senderCpu $round.receiverCpu
        $base = $row.median
        $p99 = if ($null -ne $m.decodeP99 -and $null -ne $base.decodeP99) { [Math]::Round([double]$m.decodeP99 - [double]$base.decodeP99, 2) } else { $null }
        $p50 = if ($null -ne $m.decodeP50 -and $null -ne $base.decodeP50) { [Math]::Round([double]$m.decodeP50 - [double]$base.decodeP50, 2) } else { $null }
        $checks.Add((New-RowCheck 'L17 p99 decode time: default not beaten' `
            $(if ($null -eq $p99) { 'UNMEASURED' } elseif ($p99 -ge -1.0) { 'PASS' } else { 'FAIL' }) `
            ("decode p99 {0} vs {1} ms (delta {2}; the normal round must not beat the below-normal default by >= 1.0 ms)" -f (Format-Num $m.decodeP99), (Format-Num $base.decodeP99), (Format-Num $p99)) `
            'L17 acceptance: the default (below-normal) p99 is not beaten by >= 1.0 ms'))
        $checks.Add((New-RowCheck 'L17 p50 decode time unchanged' `
            $(if ($null -eq $p50) { 'UNMEASURED' } elseif ([Math]::Abs($p50) -le 2.0) { 'PASS' } else { 'FAIL' }) `
            ("decode p50 {0} vs {1} ms (delta {2}; a priority change must not slow the common case)" -f (Format-Num $m.decodeP50), (Format-Num $base.decodeP50), (Format-Num $p50)) `
            'L17 acceptance: p50 unchanged'))
        $checks.Add((New-RowCheck 'L17 drops not up' `
            $(if ($m.dropped -le $base.dropped) { 'PASS' } else { 'FAIL' }) `
            ("{0} vs {1} dropped" -f $m.dropped, $base.dropped) `
            'L17 acceptance: no frames_dropped increase'))
        $checks.Add((New-RowCheck 'L17 encoder frame rate kept' 'UNMEASURED' `
            'link_soak does not run the app encoder; repeat with the app encoding on the receiver PC' `
            'L17 acceptance: the game/encoder keeps its frame rate'))
    }
    $row.checks = $checks.ToArray()
    $row.verdict = Get-RowVerdict $row.checks
}

# ---------------------------------------------------------------------------------------------
# Receiver role: follow the sender's go markers and hand the files back.
# ---------------------------------------------------------------------------------------------
function Wait-GoOrStop {
    param([string]$StateDir, [string]$RunId, [hashtable]$Processed, [int]$TimeoutSec)
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ($true) {
        $files = @(Get-ChildItem -LiteralPath $StateDir -Filter "go-$RunId-*.json" -File -ErrorAction SilentlyContinue |
            Sort-Object Name)
        foreach ($f in $files) {
            if (-not $Processed.ContainsKey($f.Name)) {
                $doc = Read-Json $f.FullName
                if ($doc) { return [pscustomobject]@{ doc = $doc; name = $f.Name } }
            }
        }
        if (Test-Path -LiteralPath (Join-Path $StateDir "stop-$RunId.json")) { return $null }
        if ((Get-Date) -gt $deadline) { throw "timed out waiting for the sender's next go marker ($StateDir)" }
        Start-Sleep -Milliseconds 250
    }
}

function Invoke-ReceiverRole {
    $planPath = Join-Path $script:StateDir 'plan.json'
    $plan = $null
    $deadline = (Get-Date).AddSeconds(600)
    while (-not $plan) {
        $plan = Read-Json $planPath
        if ($plan -and $plan.runId -eq $script:RunId) { break }
        $plan = $null
        if ((Get-Date) -gt $deadline) { throw "no plan.json for run $($script:RunId) in $($script:StateDir)" }
        Start-Sleep -Milliseconds 500
    }
    if ($plan.sender) { $script:PeerFacts = $plan.sender }
    if ($SkipClock) {
        $script:Clock = [pscustomobject]@{ offsetMs = $null; rttMs = $null; peer = $Peer; skipped = $true }
    }
    else {
        try {
            $script:Clock = Measure-ClockOffset $Peer $ClockPort
            Write-Json (Join-Path $script:StateDir ("clock-{0}.json" -f $env:COMPUTERNAME)) $script:Clock
            Write-Log ("clock: peer is {0} ms ahead, RTT {1} ms (reported, not corrected)" -f $script:Clock.offsetMs, $script:Clock.rttMs) 'DarkGray'
        }
        catch {
            Write-Log ("clock: exchange failed ({0}); timings still stand, the header says unmeasured" -f $_.Exception.Message) 'Yellow'
        }
    }
    Write-Heartbeat $Role
    $processed = @{}
    while ($true) {
        $next = Wait-GoOrStop $script:StateDir $script:RunId $processed 3600
        if ($null -eq $next) { break }
        $processed[$next.name] = $true
        $go = $next.doc
        $cfg = [pscustomobject]@{
            id = $go.id; key = $go.key; codec = $go.codec; width = $go.width; height = $go.height; fps = $go.fps
            seconds = $go.seconds; pin = $go.pin; killAt = 0; suspendAt = 0; suspendSec = 0; link = 'either'
            gpuFrames = [bool]$go.gpuFrames
            env = if ($go.env) { $go.env } else { @{} }
        }
        $target = if ($go.senderAddress) { "{0}:{1}" -f $go.senderAddress, $go.port } else { "{0}:{1}" -f $Peer, $go.port }
        $dir = Join-Path $script:OutDir ("receiver\{0}-r{1}" -f $cfg.key, $go.rep)
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $jsonl = Join-Path $dir 'receiver.jsonl'
        $cpu = Join-Path $dir 'receiver-cpu.csv'
        Write-Log ("  cfg {0} rep {1}: {2} for {3}s -> {4}" -f $cfg.id, $go.rep, $cfg.codec, $cfg.seconds, $target) 'Cyan'
        $envHash = @{}
        foreach ($p in $cfg.env.PSObject.Properties) { $envHash[$p.Name] = [string]$p.Value }
        $rx = Start-SoakProcess (Build-Args $cfg 'receiver' $jsonl $target ([double]$cfg.seconds)) `
            (Join-Path $dir 'receiver.out') (Join-Path $dir 'receiver.err') $envHash
        $null = Wait-Sampled @($rx) @{ $rx.Id = $cpu } @{} ([int]([double]$cfg.seconds + 120.0))
        try { if (-not $rx.HasExited) { $rx.Kill($true) } } catch { }
        $shared = Join-Path $script:StateDir ("runs\{0}-r{1}" -f $cfg.key, $go.rep)
        New-Item -ItemType Directory -Force -Path $shared | Out-Null
        foreach ($f in @($jsonl, $cpu)) {
            if (Test-Path -LiteralPath $f) { Copy-Item -LiteralPath $f -Destination $shared -Force }
        }
        $thisFact = Get-HostFacts
        $done = [ordered]@{
            runId = $script:RunId; id = $cfg.id; rep = $go.rep; ok = (Test-Path -LiteralPath (Join-Path $shared 'receiver.jsonl'))
            receiverJsonl = (Join-Path $shared 'receiver.jsonl'); receiverCpu = (Join-Path $shared 'receiver-cpu.csv')
            exit = $(try { $rx.ExitCode } catch { $null })
            host = [ordered]@{
                machine = $thisFact.machine; cpu = $thisFact.cpu; gpu = $thisFact.gpu; link = $thisFact.link
                git = $thisFact.git; exe = $thisFact.exe
                clockOffsetMs = if ($script:Clock) { $script:Clock.offsetMs } else { $null }
            }
        }
        Write-Json (Join-Path $script:StateDir ("done-$($script:RunId)-$($cfg.id)-r$($go.rep).json")) $done
        Remove-Item -LiteralPath (Join-Path $script:StateDir $next.name) -Force -ErrorAction SilentlyContinue
    }
    Write-Json (Join-Path $script:StateDir ("receiver-done-{0}.json" -f $env:COMPUTERNAME)) `
        ([pscustomobject]@{ runId = $script:RunId; machine = $env:COMPUTERNAME; utc = (Get-Date).ToUniversalTime().ToString('o') })
}

# ---------------------------------------------------------------------------------------------
# Matrix/commands/gates for -DryRun
# ---------------------------------------------------------------------------------------------
function Show-DryRun {
    $matrix = Get-Matrix
    Write-Log ''
    Write-Log 'Ferrous Link two-machine matrix - docs/archive/wip/perf/AUDIT-LINK-FULL.md section 11' 'Cyan'
    Write-Log ''
    Write-Log '| # | configuration | codec | size | seconds | declares | decides |' 'Gray'
    Write-Log '|---|---|---|---|---|---|---|' 'Gray'
    foreach ($cfg in $matrix) {
        $size = if ($cfg.width -gt 0) { "$($cfg.width)x$($cfg.height)@$($cfg.fps)" } else { 'recorded clip' }
        Write-Log ("| {0} | {1} | {2} | {3} | {4} | {5} | {6} |" -f $cfg.id, $cfg.name, $cfg.codec, $size,
            $cfg.seconds, $cfg.link, $cfg.decides)
    }
    Write-Log ''
    $inIds = @($matrix | Where-Object { Test-LinkMatch $_ } | Sort-Object id | ForEach-Object { $_.id })
    $outIds = @($matrix | Where-Object { -not (Test-LinkMatch $_) } | Sort-Object id | ForEach-Object { $_.id })
    Write-Log ("Scope for -Link {0}: rows {1} in this run; {2} out of scope." -f $Link, ($inIds -join ','),
        $(if ($outIds.Count) { 'rows ' + ($outIds -join ',') + ' are' } else { 'none are' })) 'Cyan'
    Write-Log ''
    Write-Log 'Rows that can still be INCOMPLETE on a perfect pair, and why:' 'Yellow'
    Write-Log '  - row 3 with -NoGpuFrames: the memory path is the measurement, so the GPU half is UNMEASURED by choice.' 'Yellow'
    Write-Log '  - row 3 if the receiver reports no gpu_* fields: rebuild link_soak (it has --gpu-frames).' 'Yellow'
    Write-Log '  - row 9 A/V offset: pass -AvReport <CHECKLIST report with RESULT=PASS>; there is no API value.' 'Yellow'
    Write-Log '  - row 4 if NtSuspendProcess is refused: the stimulus is UNMEASURED, never failed.' 'Yellow'
    Write-Log ''
    Write-Log 'Verdicts: PASS = every in-scope row passed and the pair is one build; FAIL = a gate failed'
    Write-Log 'or the two PCs are not one build; INCOMPLETE = a row could not be measured (row 9 without'
    Write-Log '-AvReport, a refused stimulus, a missing counter); OUT-OF-SCOPE = the other link''s rows.'
    Write-Log ''
    Write-Log 'PASS requires:' 'Cyan'
    Write-Log '  - every in-scope row PASS (1,2,3,6,7,8 on -Link 1gbe; 4,5,6,7 on -Link wifi; 9 with -AvReport)' 'Gray'
    Write-Log '  - the pair on one build: same git HEAD, same change hash, same link_soak.exe SHA-256' 'Gray'
    Write-Log '  - no WARN/UNMEASURED/SKIP left in any in-scope row' 'Gray'
    Write-Log ''
    Write-Log 'Commands, one pair per configuration (run the sender command on the sender PC, the' 'Gray'
    Write-Log 'receiver command on the receiver PC; this script issues them itself when you do not use -DryRun):' 'Gray'
    foreach ($cfg in $matrix) {
        if ($cfg.manual) { continue }
        Write-Log ''
        Write-Log ("--- cfg {0} ({1}) ---" -f $cfg.id, $cfg.key) 'Cyan'
        $senderArgs = Build-Args $cfg 'sender' (Join-Path $StateDir ("runs\{0}-r1\sender.jsonl" -f $cfg.key)) '' ([double]$cfg.seconds + 10.0)
        $receiverArgs = Build-Args $cfg 'receiver' (Join-Path $StateDir ("runs\{0}-r1\receiver.jsonl" -f $cfg.key)) ('<sender-ip>:' + $Port) ([double]$cfg.seconds)
        Write-Log ('  sender:   ' + (Format-Command $senderArgs)) 'DarkGray'
        Write-Log ('  receiver: ' + (Format-Command $receiverArgs)) 'DarkGray'
        if ($cfg.id -eq 4) {
            Write-Log ('  (the sender process is suspended for {0:F0} s at t={1:F0} s; NtSuspendProcess, no FIN/RST)' -f $cfg.suspendSec, $cfg.suspendAt) 'DarkGray'
            if (($cfg.PSObject.Properties.Name -contains 'stimulusNote') -and $cfg.stimulusNote) {
                Write-Log ('  note: ' + $cfg.stimulusNote) 'Yellow'
            }
        }
        if ($cfg.id -eq 7) {
            Write-Log ('  (the sender is hard-killed at t={0} s, restarted 2 s later on the same port)' -f $cfg.killAt) 'DarkGray'
        }
    }
    Write-Log ''
    Write-Log 'Firewall, both directions (D4 - the clock port is the one that gets forgotten):' 'Cyan'
    Write-Log ("  TCP {0}  the link itself (sender listens)" -f $Port) 'Gray'
    Write-Log ("  TCP {0}  the clock exchange (-ClockPort; both sides listen once)" -f $ClockPort) 'Gray'
    Write-Log '  UDP 47777  discovery beacons (optional; the receiver dials an address, not a name)' 'Gray'
    Write-Log '  Closed 47951 -> the header says "unmeasured"; hand-off numbers are unaffected.' 'Gray'
    Write-Log ''
    Write-Log 'Gates (quoted in the report against each number):' 'Cyan'
    Write-Log '  hand-off p95 <= 150 ms; hand-off max <= 250 ms; 0 stale polls; 0 orderer stalls; 0 decode errors' 'Gray'
    Write-Log '  dropped 0 on 1 GbE (on Wi-Fi a drop needs a counted backlog/queue-cut cause); audio cut 0 on a quiet link' 'Gray'
    Write-Log '  ring retained <= published cap and cap == clamp(ceil(p95 x 1.5 / period) + 2, 4..=32)' 'Gray'
    Write-Log '  row 2: gpu_yuv > 0 and bgra == 0 on the --nv12 plane path; bgra > 0 fails (the plane path was not taken)' 'Gray'
    Write-Log '  row 3: with --gpu-frames, gpu_state != gave-up, gpu_direct > 0, gpu_slot_copies == 0' 'Gray'
    Write-Log '  row 4: stalled at <= 2.5 s of silence, no disconnect/reconnect in the phase, dropped delta <= 2, live <= 3 s' 'Gray'
    Write-Log '  row 5: pictures delivered, p95 <= row 4 + 20 ms, effective kbps <= 0.5 x row 4' 'Gray'
    Write-Log '  row 7: first non-live <= 2 s after the last live line, live again < 3 s, retry_in_ms <= 300' 'Gray'
    Write-Log ("  row 8: working-set slope <= {0} MB/min ({1} MB/h) after 20 s of settling" -f $MaxMemorySlopeMbPerMin, [Math]::Round([double]$MaxMemorySlopeMbPerMin * 60.0, 1)) 'Gray'
    Write-Log ''
    Write-Log 'Artefacts:' 'Cyan'
    Write-Log ("  {0}\link-pair.md      the report (this is the [2PC] evidence)" -f $script:OutDir) 'Gray'
    Write-Log ("  {0}\link-pair.json    the same rows, machine-readable" -f $script:OutDir) 'Gray'
    Write-Log ("  {0}\sender\<key>-r1\ sender.jsonl, sender-cpu.csv, stdout/err" -f $script:OutDir) 'Gray'
    Write-Log ("  {0}\both\<key>-r1\   receiver.jsonl and sender.jsonl for -Role both" -f $script:OutDir) 'Gray'
    Write-Log ("  {0}\runs\<key>-r1\   the receiver's JSONL and CPU CSV copied from its PC" -f $script:StateDir) 'Gray'
    Write-Log ''
    Write-Log 'Safety: refuses if a link_soak is already running here, or if another machine''s heartbeat in' 'Gray'
    Write-Log 'the shared folder is less than 90 s old (unless -Force). The clock offset is measured over' 'Gray'
    Write-Log 'TCP and reported, never corrected. Ctrl+C writes the partial report.' 'Gray'
    Write-Log ''
    Write-Log 'Nothing ran (-DryRun).' 'Yellow'
}

# ---------------------------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------------------------
function Resolve-RunId {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    if ($Role -eq 'receiver') {
        if ($RunId) { $script:RunId = $RunId; $script:AdoptRunId = $false }
        else {
            $script:RunId = "receiver-$stamp-$($env:COMPUTERNAME.ToLowerInvariant())"
            $script:AdoptRunId = $true
        }
        return
    }
    if ($RunId) { $script:RunId = $RunId; return }
    $script:RunId = "link-pair-$stamp-$($env:COMPUTERNAME.ToLowerInvariant())"
}

function Initialize-Directories {
    if (-not $OutDir) {
        $OutDir = Join-Path 'D:\link\pair' $script:RunId
    }
    $script:OutDir = [IO.Path]::GetFullPath($OutDir)
    $repo = [IO.Path]::GetFullPath($script:RepoRoot)
    if ($script:OutDir.TrimEnd('\') -ieq $repo.TrimEnd('\') -or
        $script:OutDir.StartsWith($repo + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw "OutDir must be outside the repository: a file written inside it changes git status and invalidates the run."
    }
    if (-not $State) { $State = Join-Path $script:OutDir 'state' }
    $script:StateDir = [IO.Path]::GetFullPath($State)
    $script:LogPath = Join-Path $script:OutDir 'link-pair.log'
    if ($DryRun) { return }
    New-Item -ItemType Directory -Force -Path $script:OutDir | Out-Null
    New-Item -ItemType Directory -Force -Path $script:StateDir | Out-Null
}

function Send-Stop {
    if ($DryRun -or -not $script:RunId) { return }
    $path = Join-Path $script:StateDir ("stop-{0}.json" -f $script:RunId)
    Write-Json $path ([pscustomobject]@{ runId = $script:RunId; utc = (Get-Date).ToUniversalTime().ToString('o'); interrupted = [bool]$script:Interrupted })
}

function Stop-OwnChildren {
    foreach ($p in $script:Children.ToArray()) {
        try { if ($p -and -not $p.HasExited) { $p.Kill($true) } } catch { }
        try { if ($p) { [void]$p.WaitForExit(5000); Save-ChildOutput $p } } catch { }
    }
}

try {
    Resolve-RunId
    Initialize-Directories
    if ($Role -eq 'receiver' -and -not $DryRun) {
        # Adopt the sender's run id unless the operator pinned it.
        $planPath = Join-Path $script:StateDir 'plan.json'
        $deadline = (Get-Date).AddSeconds(600)
        while ($true) {
            $plan = Read-Json $planPath
            if ($plan -and $plan.runId) {
                if ($script:AdoptRunId) {
                    $script:RunId = [string]$plan.runId
                    break
                }
                if ([string]$plan.runId -eq $script:RunId) { break }
            }
            if ((Get-Date) -gt $deadline) { throw "no plan.json for run $($script:RunId) in $($script:StateDir); is the sender running?" }
            Start-Sleep -Milliseconds 500
        }
        $script:AdoptRunId = $false
        $script:LogPath = Join-Path $script:OutDir 'link-pair-receiver.log'
        Write-Log ("adopted run {0} from the sender" -f $script:RunId) 'DarkGray'
    }
    $script:HostFacts = Get-HostFacts
    $script:HostFacts.link | Add-Member -NotePropertyName addressForLink -NotePropertyValue (Get-LinkAddress $Link) -Force
    Initialize-Rows

    if ($DryRun) {
        Show-DryRun
        exit 0
    }

    if (-not (Test-Path -LiteralPath $script:LinkExe -PathType Leaf)) {
        throw ("the Link soak harness is not built: {0}`n  cargo build --release -p ferrous-link --example link_soak" -f $script:LinkExe)
    }
    Assert-NoSoak
    Write-Heartbeat $Role
    Write-Json (Join-Path $script:StateDir ("host-{0}.json" -f $env:COMPUTERNAME)) $script:HostFacts
    Write-Log ("run {0} ({1}) - out {2}, state {3}" -f $script:RunId, $Role, $script:OutDir, $script:StateDir) 'Cyan'
    Write-Log ("firewall: TCP {0} (link) and TCP {1} (clock) must be open both ways; UDP 47777 only for discovery" -f $Port, $ClockPort) 'DarkGray'

    if ($Role -ne 'both' -and -not $SkipClock) {
        try {
            $script:Clock = Measure-ClockOffset $Peer $ClockPort
            Write-Log ("clock: {0} is {1} ms ahead, RTT {2} ms (reported, not corrected)" -f $Peer, $script:Clock.offsetMs, $script:Clock.rttMs) 'DarkGray'
            Write-Json (Join-Path $script:StateDir ("clock-{0}.json" -f $env:COMPUTERNAME)) $script:Clock
        }
        catch {
            Write-Log ("clock: exchange failed ({0}); timings still stand, the header says unmeasured" -f $_.Exception.Message) 'Yellow'
            Write-Log ("clock: the exchange needs TCP {0} open in both directions on both PCs" -f $ClockPort) 'Yellow'
        }
    }

    if ($Role -eq 'both') {
        Invoke-BothMatrix
        if ($L17) { Invoke-L17 }
    }
    elseif ($Role -eq 'sender') {
        # The receiver's own host facts and offset arrive with its clock file.
        $peerClock = $null
        $deadline = (Get-Date).AddSeconds(30)
        while (-not $peerClock -and (Get-Date) -lt $deadline) {
            $files = @(Get-ChildItem -LiteralPath $script:StateDir -Filter 'clock-*.json' -File -ErrorAction SilentlyContinue)
            foreach ($f in $files) {
                $doc = Read-Json $f.FullName
                if ($doc -and $f.BaseName -notlike ("clock-{0}" -f $env:COMPUTERNAME)) { $peerClock = $doc; break }
            }
            if (-not $peerClock) { Start-Sleep -Milliseconds 500 }
        }
        $peerHost = $null
        $files = @(Get-ChildItem -LiteralPath $script:StateDir -Filter 'host-*.json' -File -ErrorAction SilentlyContinue)
        foreach ($f in $files) {
            $doc = Read-Json $f.FullName
            if ($doc -and $doc.machine -ne $env:COMPUTERNAME) { $peerHost = $doc; break }
        }
        if ($peerHost) {
            $script:PeerFacts = $peerHost
            $script:PeerFacts | Add-Member -NotePropertyName clockOffsetMs -NotePropertyValue $(if ($peerClock) { $peerClock.offsetMs } else { $null }) -Force
        }
        # D8: refuse an evidence run on two different binaries before spending the owner's session on
        # it. If the receiver has not started yet the identity is unknown here; the report's final
        # check turns "not provable" into INCOMPLETE rather than a pass.
        $identity = Get-BuildIdentity
        if ($identity -and $identity.ok -eq $false) {
            $why = ($identity.reasons -join '; ')
            foreach ($row in $script:RowsById.Values) {
                Set-RowSkipped $row ("not run: the pair is not one build - $why")
            }
            # Let the receiver in before the refusal: plan.json gives it the run id, the stop marker
            # ends it, so it does not sit on its own timeout for ten minutes.
            Write-Plan
            Send-Stop
            throw ("build identity: $why. Nothing was measured; build both PCs from one commit and re-run.")
        }
        if ($identity -and $null -eq $identity.ok) {
            Write-Log ("build identity: not provable yet ({0}); the report fails the run to INCOMPLETE if it still is at the end" -f (($identity.reasons -join '; '))) 'Yellow'
        }
        Invoke-SenderMatrix
        if ($L17) { Invoke-L17 }
    }
    else {
        Invoke-ReceiverRole
    }
}
catch {
    $script:Interrupted = $true
    Write-Log ("error: {0}" -f $_.Exception.Message) 'Red'
}
finally {
    if ($Role -ne 'receiver') { Send-Stop }
    Stop-OwnChildren
    Remove-Heartbeat
    if ($DryRun) { exit 0 }
    if (-not $script:HostFacts -or -not $script:RowsById) { exit 3 }
    if ($Role -ne 'receiver') {
        Update-PeerFacts
        $md = Join-Path $script:OutDir 'link-pair.md'
        $json = Join-Path $script:OutDir 'link-pair.json'
        try {
            $suite = Write-Report $md $json $true
            $stateMd = Join-Path $script:StateDir 'link-pair.md'
            $stateJson = Join-Path $script:StateDir 'link-pair.json'
            if ([IO.Path]::GetFullPath($stateMd) -ne [IO.Path]::GetFullPath($md)) {
                try {
                    Copy-Item -LiteralPath $md -Destination $stateMd -Force
                    Copy-Item -LiteralPath $json -Destination $stateJson -Force
                }
                catch {
                    Write-Log ("warning: could not copy the report to the shared folder: {0}" -f $_.Exception.Message) 'Yellow'
                }
            }
            $counts = ($script:RowsById.Values | Group-Object verdict | ForEach-Object { "$($_.Name) $($_.Count)" }) -join ', '
            $gaps = @($script:RowsById.Values | Where-Object { $_.inScope -and $_.verdict -ne 'PASS' } | Sort-Object id)
            Write-Log ''
            Write-Log ("RESULT={0}  rows: {1}" -f $suite, $counts) $(if ($suite -eq 'PASS') { 'Green' } elseif ($suite -eq 'FAIL') { 'Red' } else { 'Yellow' })
            foreach ($row in $gaps) {
                $bad = @($row.checks | Where-Object { $_.status -ne 'PASS' } | ForEach-Object { "$($_.status) $($_.name)" })
                Write-Log ("  row {0} {1}: {2}" -f $row.id, $row.verdict, $(if ($bad.Count) { $bad -join '; ' } else { 'no checks' })) 'Yellow'
            }
            if ($suite -ne 'PASS') {
                $why = if ($gaps.Count -gt 0) { "row(s) {0} not PASS" -f (($gaps | ForEach-Object { $_.id }) -join ',') } else { 'build identity not proven' }
                Write-Log ("  not PASS because: {0}" -f $why) 'Yellow'
            }
            Write-Log ("report: {0}" -f $md) 'Gray'
            if ($suite -eq 'PASS') { exit 0 } elseif ($suite -eq 'FAIL') { exit 1 } else { exit 2 }
        }
        catch {
            Write-Log ("could not write the report: {0}`n{1}" -f $_.Exception.Message, $_.ScriptStackTrace) 'Red'
            exit 3
        }
    }
    else {
        # The receiver waits briefly for the sender's finished report and copies it home.
        $md = Join-Path $script:StateDir 'link-pair.md'
        $deadline = (Get-Date).AddSeconds(60)
        while (-not (Test-Path -LiteralPath $md) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
        if (Test-Path -LiteralPath $md) {
            Copy-Item -LiteralPath $md -Destination (Join-Path $script:OutDir 'link-pair.md') -Force
            Write-Log ("report copied to {0}" -f (Join-Path $script:OutDir 'link-pair.md')) 'Green'
        }
        exit $(if ($script:Interrupted) { 3 } else { 0 })
    }
}




