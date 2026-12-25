# Ferrous Link loopback soak.
#
# Runs the real Link sender and the real Link receiver as two processes on this machine and
# enforces the reliability/cost criteria the two Link audits ask for
# (docs/archive/wip/link-protocol/AUDIT.md, docs/archive/wip/link-reliability/AUDIT.md):
#
#   - the receiver connects, and a forced sender exit clears `connected` within 5 s
#   - the restarted sender is reconnected within 3 s of it listening, and a new picture arrives
#   - the last picture never outlives the connection (the T1 assertion: `latest_frame()` must
#     return None while disconnected, past a 500 ms grace)
#   - a static scene costs one real encode/s (the documented target; a window may add one boundary
#     frame and the run may add one) and an animated one ~fps/s (receiver decoded-picture rate;
#     for the FFmpeg Hardware path also the sender's `frames_static_skipped`)
#   - picture latency stays bounded (the enforced proxy for a bounded send queue)
#   - the receiver's working set does not grow monotonically (least-squares slope)
#   - no disconnect other than the scheduled one
#   - no already-queued picture is shed on a sender the socket was not pushing back on (the
#     `frames_encode_shed` half of the old `frames_skipped`; in-flight skips are printed, not gated)
#   - adaptive quality that backed off comes back up within the controller's own hold time, and a
#     link that hunts (many down/up transitions in a window) is called out instead of averaged away
#   - the sender's own write stalls and bandwidth estimate stay inside its hard limits
#   - audio the mixer had to cut, and a receiver that ends a run recovering/stalled, fail the run
#

# The harness itself is crates/ferrous-link/examples/link_soak.rs. It writes one JSON object per
# second (plus one per connection transition) to a state file; this script reads those files and
# never parses stdout.
#
# Not measured, by construction (see docs/archive/wip/link-soak/REPORT.md):
#   - the true A/V offset: the receiver's audio sink gets PCM with no timestamp and no presentation
#     instant, so the example reports only the pacer hold as a labelled proxy (now in ms) and this
#     script prints the criterion as UNMEASURED instead of passing it;
#   - whether a backlog is sender- or receiver-side on a *network*: the loopback has one clock and
#     no NIC, so the send-queue gauge (C2) and per-picture hand-off latency (C3) are bounded here
#     but their networked behaviour still needs the two-PC checklist.
#   - the split counters (`frames_skipped_in_flight`/`frames_encode_shed`), the adaptive-quality band
#     (`quality_target`/`quality_floor`/`quality_down_steps`/`quality_up_steps`) and the socket
#     estimate (`estimate_kbps`/`wire_kbps`/`write_stall_ms`) live in `ferrous_link::SenderStats`.
#     `link_soak`'s sender state line publishes them as additive keys (and mirrors the receiver's
#     `stats_line`); an older harness/log that predates them prints those assertions as
#     `SKIPPED (field absent)` rather than failing. A run that never adapts cannot exercise the
#     flapping/recovery gates either: the first real two-machine pair run is where they get numbers.
#
# The audio denominator is the summed connected span from the receiver's event lines, not wall time
# since the first connection: `audio_samples` only advances inside a session, so the forced-kill and
# reconnect gap must not be counted against it (C1). The latency criterion is enforced on the
# receiver's per-picture hand-off series (`handoff_ms_*`); the old 1 Hz `latency_ms` snapshot of the
# pacer's scheduled time is still printed for comparison, but it under-reads by up to one consumer
# tick.
#
# It never reads or writes a Ferrous profile: both processes are told where to write their state
# and log files, and nothing else. The default work folder is a fresh one under %TEMP%.
#
# Output:
#   - <Output>\report.txt: the human report (checks, thresholds, RESULT=), unchanged.
#   - <Output>\report.json (-Json moves it): the same checks as objects, the numbers behind each
#     one and RESULT. Both paths are printed when the run starts, so a caller never has to guess
#     where the evidence landed.
#
# Usage:
#   pwsh -File tools/soak-link.ps1
#   pwsh -File tools/soak-link.ps1 -Minutes 5 -Keep
#   pwsh -File tools/soak-link.ps1 -Minutes 1 -Codec lossless
#   pwsh -File tools/soak-link.ps1 -Minutes 10 -Codec x264:12000
#   pwsh -File tools/soak-link.ps1 -Minutes 2 -Pin 1234 -Width 1280 -Height 720 -Fps 30
#   pwsh -File tools/soak-link.ps1 -Minutes 2 -SuspendSec 8
#
# Build the harness first (release, because a debug 1080p60 JPEG soak measures the debug build):
#   cargo build --release -p ferrous-link --example link_soak
#
# Exit codes:
#   0  pass
#   1  setup/launch failure (exe missing, no first connection, a process died unexpectedly)
#   2  connection criteria (disconnect clears, reconnect, stale frame)
#   3  cost criteria (static/animated encode rate)
#   4  memory criterion
#   5  latency/boundedness criterion
#   7  internal error while analysing the run

#Requires -Version 7.0

[CmdletBinding()]
param(
    # Soak length in minutes. Fractions are allowed (0.5 = 30 s); a meaningful run is >= 2 min.
    [ValidateRange(0.25, 10080)][double]$Minutes = 30,

    # The harness binary. Relative paths resolve against the repo root.
    [string]$Exe = "target\release\examples\link_soak.exe",

    # Artifact folder. Empty = a fresh folder under %TEMP%. report.txt always lands here.
    [string]$Output = "",

    # Machine-readable verdict: every check's status, the key numbers behind it and RESULT.
    # Empty = report.json beside report.txt. The human report is unchanged either way.
    [string]$Json = "",

    # Keep the per-second JSONL and the process logs after a passing run. A failing run always
    # keeps them as evidence. report.txt is always kept.
    [switch]$Keep,

    # jpeg85, jpeg95, jpeg85-444, lossless, or a hardware encoder: x264:<kbps>, nvenc:<kbps>,
    # hevc:<kbps>, av1:<kbps>. Hardware needs ffmpeg reachable by the engine's locator.
    [string]$Codec = "jpeg85",

    # L3 harness capability: send CPU-built JFIF NV12 planes (--nv12) instead of the BGRA picture, so
    # the sender's encode_jfif_nv12 path runs with no GPU and no read-back. BGRA by default. JPEG only.
    [switch]$Nv12,

    [ValidateRange(160, 7680)][int]$Width = 1920,
    [ValidateRange(90, 4320)][int]$Height = 1080,
    [ValidateRange(1, 240)][int]$Fps = 60,

    # Sender port. 0 = pick a free one for this run.
    [ValidateRange(0, 65535)][int]$Port = 0,

    # Pairing PIN. Empty = the open (unauthenticated) link, which is the product default.
    [string]$Pin = "",

    # When to kill the sender, in seconds from the start of the soak. -1 = 40% into the run,
    # leaving at least 20 s after the restart.
    [double]$KillAtSec = -1,

    # Optional silent-drop phase: suspend the sender process for N seconds (no FIN, no RST, no
    # PING/PONG), which is the Wi-Fi-drop shape the loopback otherwise cannot produce. 0 = off.
    # If the suspend call is refused, the phase is reported UNMEASURED, not failed.
    [ValidateRange(0, 120)][double]$SuspendSec = 0,

    # Congestion exercise: a receiver-side token bucket on the sender->receiver path at this
    # kbit/s after -ThrottleAfterSec for -ThrottleForSec, then released. 0 = off. Schedule it after
    # the forced restart so the quality counters live in the last sender run; the report header
    # prints the phases and warns if the release is too short for the 10 s clean hold + climb.
    [ValidateRange(0, 1000000)][int]$ThrottleKbps = 0,
    [ValidateRange(0, 100000)][double]$ThrottleAfterSec = 20,
    [ValidateRange(1, 100000)][double]$ThrottleForSec = 45,

    # Pass criteria. Defaults are the numbers in the task; the report prints them with the result.
    [ValidateRange(0.5, 60)][double]$MaxDisconnectSec = 5.0,
    [ValidateRange(0.5, 60)][double]$MaxReconnectSec = 3.0,
    [ValidateRange(0.5, 60)][double]$MaxReconnectPictureSec = 5.0,
    [ValidateRange(0.5, 60)][double]$MaxStaticEncodesPerSec = 2.0,
    [ValidateRange(0.0, 1.0)][double]$MinAnimatedFpsRatio = 0.5,
    # Fraction of nominal PCM that must reach the audio sink over the summed *connected* span.
    # Nominal is 1.0; the playout queue (<= 0.4 s per session) and the first chunk are discarded by
    # design at a session boundary, so a clean run lands just under 1.0 and 0.99 is a real gate.
    [ValidateRange(0.1, 1.0)][double]$MinAudioRatio = 0.99,
    [ValidateRange(1, 5000)][int]$MaxLatencyP95Ms = 250,
    [ValidateRange(1, 20000)][int]$MaxLatencyMs = 500,
    [ValidateRange(0.1, 200)][double]$MaxMemorySlopeMbPerMin = 3.0,
    [ValidateRange(1, 600)][int]$ConnectTimeoutSec = 20,
    # `write_stall_ms` is the sender's longest single record write in the last 1 s window. 100 ms is
    # BLOCK_HARD_MS in crates/ferrous-link/src/sender.rs ("the path cannot take a frame's worth of
    # bytes in a frame period"). The throttled run deliberately pushes it above 0; `-MaxWriteStallMs
    # 1` is the deliberate-failure proof that the gate can fail.
    [ValidateRange(0, 10000)][int]$MaxWriteStallMs = 100
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Checks = [System.Collections.Generic.List[object]]::new()
$script:Report = [System.Collections.Generic.List[string]]::new()
# Key numbers behind each check, in JSON order. A null means "not measured" (the matching check
# is UNMEASURED or never ran), never a fabricated zero.
$script:Numbers = [ordered]@{
    connectSec              = $null
    pictureMeanBgra         = $null
    disconnectClearSec      = $null
    reconnectSec            = $null
    pictureAfterReconnectSec = $null
    silentDropClearSec      = $null
    silentDropResumeSec     = $null
    staleFramePolls         = $null
    staticRate              = $null
    animatedRate            = $null
    senderStaticSkips       = $null
    handoff                 = $null
    scheduledLatency        = $null
    queue                   = $null
    unexpectedDisconnects   = $null
    memory                  = $null
    audio                   = $null
    avProxyP95Ms            = $null
    skips                   = $null
    quality                 = $null
    socket                  = $null
    receiverEndState        = $null
}
$script:RunInfo = [ordered]@{}
$script:Fail = 0
$script:Receiver = $null
$script:Sender = $null

# --- Link-quality gate values (AUDIT-LINK-FULL L11/L13) ----------------------
# Each threshold is justified where its check runs; these are the numbers so the JSON report and the
# human report cannot disagree.
#
# The adaptive controller needs `CONGESTED_TICKS` = 2 congested seconds per step down and
# `CLEAN_HOLD_TICKS` = 10 clean seconds before the first step up. Recovery then steps by
# `QUALITY_UP_STEP` (3 points) a second, so one deep back-off climbs in a burst: that is one
# recovery, not flapping. The gate therefore counts *direction reversals* (down run -> up run or the
# reverse), not raw steps. One back-off + recovery = 1 reversal; two independent episodes = 3; a
# third full cycle inside a minute is 5. More than 4 reversals in any 60 s window is hunting.
# PLACEHOLDER: set from the first real two-machine pair run (loopback has no congestion, so this
# run cannot produce a reversal at all).
$MaxQualityTransitionsPerWindow = 4
# One minute: the controller samples at 1 Hz, so 60 samples cover repeated cycles without hiding a
# slow settle in a short run.
$QualityFlapWindowSec = 60
# A down step with no up step is only conclusive if the run left the controller its hold time. 12 s =
# `CLEAN_HOLD_TICKS` (10 s) + 2 s of 1 Hz state sampling.
$QualityRecoveryWindowSec = 12
# L6: `audio_samples_cut` counts interleaved samples the mixer removed because it could not hold a
# 60 ms batch. Any cut is an audible gap the old 0.99 audio-ratio gate cannot see, so 0.
$MaxAudioSamplesCut = 0
# L13: an already-queued picture displaced at the 2-picture JPEG cap is a real gap (its sequence is
# answered empty). Under congestion that is the backpressure design; with no congestion it is an
# encoder/queue regression. 0 while the sender is uncongested.
$MaxEncodeShedWhenUncongested = 0
# Encode rates are `frames / seconds`, both accumulated as doubles. A run exactly at a limit can
# compute 2.0000000000000004 and fail a `mean <= 2.0` gate. 1e-9 is far below any real difference
# (one frame per ~31 years at 1 Hz), so it cannot hide a real excess; the limits do not move.
$RateEpsilon = 1e-9

function Test-RateAtMost([double]$Value, [double]$Limit) {
    return ($Value -le ($Limit + $RateEpsilon))
}

function Test-RateAtLeast([double]$Value, [double]$Limit) {
    return ($Value -ge ($Limit - $RateEpsilon))
}

# The documented static-scene target is **one real encode per second** (docs/archive/wip/link-soak/
# REPORT.md:80 and :170; docs/archive/wip/link-soak/CHECKLIST.md:75; docs/archive/wip/perf/AUDIT-LINK.md:522).
# `-MaxStaticEncodesPerSec` (default 2/s) is the hard ceiling, not the target: it catches the
# "encoder busy every frame" regression (CHECKLIST.md:75) while the target says what a still
# picture should cost. A window may contain the whole frames its span should produce plus one
# boundary frame; the run may contain target x seconds + one.
$StaticEncodesPerSecTarget = 1.0

# The per-window/total verdict for the static phase. `$Rate` is a Get-ReceiverPhaseRates result
# (Frames, Seconds, Max, Windows[{Frames,Seconds,Rate}]). Returns the worst window over its
# allowance and the run's overage, so the gate can name exactly which one failed.
function Get-StaticRateVerdict($Rate, [double]$Target = $StaticEncodesPerSecTarget, [double]$Ceiling = $MaxStaticEncodesPerSec) {
    $totalAllowed = $Target * [double]$Rate.Seconds + 1.0
    $worst = $null
    foreach ($window in @($Rate.Windows)) {
        $allowed = [Math]::Ceiling($Target * [double]$window.Seconds) + 1.0
        $excess = [double]$window.Frames - $allowed
        if ($excess -gt 0 -and ($null -eq $worst -or $excess -gt $worst.Excess)) {
            $worst = [pscustomobject]@{
                Frames  = [double]$window.Frames
                Seconds = [double]$window.Seconds
                Rate    = [double]$window.Rate
                Allowed = $allowed
                Excess  = $excess
            }
        }
    }
    $overTotal = [double]$Rate.Frames - $totalAllowed
    $ceilingOk = Test-RateAtMost ([double]$Rate.Max) $Ceiling
    return [pscustomobject]@{
        Ok           = ($overTotal -le 0) -and ($null -eq $worst) -and $ceilingOk
        TotalAllowed = $totalAllowed
        OverTotal    = $overTotal
        WorstWindow  = $worst
        CeilingOk    = $ceilingOk
    }
}

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Add-Report([string]$Text = "") {
    $script:Report.Add($Text)
    Write-Host $Text
}

function Now-Ms {
    return [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
}

function Get-FullPath([string]$Path, [string]$Base = "") {
    if ([System.IO.Path]::IsPathRooted($Path)) {
        return [System.IO.Path]::GetFullPath($Path)
    }
    if (-not $Base) { $Base = (Get-Location).Path }
    return [System.IO.Path]::GetFullPath((Join-Path $Base $Path))
}

function Format-Sec([double]$Seconds) {
    return ("{0:F2} s" -f $Seconds)
}

function Format-Num($Value, [string]$Format = "{0:F2}") {
    if ($null -eq $Value) { return "n/a" }
    return ($Format -f [double]$Value)
}

function Round-Num($Value, [int]$Digits = 3) {
    if ($null -eq $Value) { return $null }
    return [Math]::Round([double]$Value, $Digits)
}

function Add-Check([string]$Name, [string]$Status, [string]$Detail, [int]$Code = 0) {
    $line = "{0,-10} {1,-42} {2}" -f $Status, $Name, $Detail
    $script:Checks.Add([pscustomobject]@{
            Name   = $Name
            Status = $Status
            Detail = $Detail
            Line   = $line
        })
    Write-Host $line
    if ($Status -eq "FAIL" -and $script:Fail -eq 0 -and $Code -gt 0) {
        $script:Fail = $Code
    }
}

function Unmeasured([string]$Name, [string]$Detail) {
    Add-Check $Name "UNMEASURED" $Detail 0
}

# The machine-readable verdict, written beside the human report. Same checks, same gate numbers:
# nothing here re-derives a pass/fail, it records what Add-Check decided and the values behind it.
function Write-ResultJson([string]$Path, [string]$Verdict, [int]$ExitCode) {
    if (-not $Path) { return }
    $parent = Split-Path -Parent $Path
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    $checks = @(foreach ($check in $script:Checks) {
            [ordered]@{ name = $check.Name; status = $check.Status; detail = $check.Detail }
        })
    $doc = [ordered]@{
        schema     = 'ferrous.soak-link'
        version    = 1
        capturedAt = (Get-Date).ToString('o')
        binary     = $ExePath
        workDir    = $WorkDir
        report     = $reportPath
        run        = [ordered]@{
            minutes         = [Math]::Round($Minutes, 3)
            seconds         = $totalSec
            width           = $Width
            height          = $Height
            fps             = $Fps
            codec           = $Codec
            pin             = (-not [string]::IsNullOrEmpty($Pin))
            killAtSec       = [Math]::Round($KillAtSec, 3)
            suspendSec      = $SuspendSec
            receiverSamples = $script:RunInfo.receiverSamples
            senderSamples   = $script:RunInfo.senderSamples
            memorySamples   = $script:RunInfo.memorySamples
            senderRuns      = $script:RunInfo.senderRuns
        }
        thresholds = [ordered]@{
            maxDisconnectSec       = $MaxDisconnectSec
            maxReconnectSec        = $MaxReconnectSec
            maxReconnectPictureSec = $MaxReconnectPictureSec
            maxStaticEncodesPerSec = $MaxStaticEncodesPerSec
            staticTargetPerSec     = $StaticEncodesPerSecTarget
            minAnimatedFpsRatio    = $MinAnimatedFpsRatio
            minAudioRatio          = $MinAudioRatio
            maxLatencyP95Ms        = $MaxLatencyP95Ms
            maxLatencyMs           = $MaxLatencyMs
            maxMemorySlopeMbPerMin = $MaxMemorySlopeMbPerMin
            maxEncodeShedWhenUncongested = $MaxEncodeShedWhenUncongested
            maxWriteStallMs        = $MaxWriteStallMs
            maxQualityTransitionsPerWindow = $MaxQualityTransitionsPerWindow
            qualityFlapWindowSec   = $QualityFlapWindowSec
            qualityRecoveryWindowSec = $QualityRecoveryWindowSec
            maxAudioSamplesCut     = $MaxAudioSamplesCut
        }
        checks   = $checks
        numbers  = $script:Numbers
        verdict  = $Verdict
        exitCode = $ExitCode
    }
    try {
        [System.IO.File]::WriteAllText($Path, (($doc | ConvertTo-Json -Depth 8) + "`n"), $Utf8NoBom)
    } catch {
        Write-Host ("warning: could not write {0}: {1}" -f $Path, $_.Exception.Message)
    }
}

# --- State-file helpers -----------------------------------------------------
# The harness flushes every line, so a tail read is safe while the process runs. A partial last
# line (only possible on a forced kill mid-write) is skipped instead of failing the analysis.

function Read-TailText([string]$Path, [int]$Bytes = 65536) {
    if (-not (Test-Path -LiteralPath $Path)) { return "" }
    try {
        $fs = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            $length = $fs.Length
            $start = [Math]::Max(0, $length - $Bytes)
            [void]$fs.Seek($start, [System.IO.SeekOrigin]::Begin)
            $buffer = New-Object byte[] ($length - $start)
            $read = 0
            while ($read -lt $buffer.Length) {
                $n = $fs.Read($buffer, $read, $buffer.Length - $read)
                if ($n -le 0) { break }
                $read += $n
            }
            return [System.Text.Encoding]::UTF8.GetString($buffer, 0, $read)
        } finally { $fs.Dispose() }
    } catch { return "" }
}

function Convert-Line([string]$Line) {
    if (-not $Line.Trim()) { return $null }
    try { return ($Line.Trim() | ConvertFrom-Json -ErrorAction Stop) } catch { return $null }
}

function Read-JsonLines([string]$Path) {
    $result = [System.Collections.Generic.List[object]]::new()
    if (-not (Test-Path -LiteralPath $Path)) { return @() }
    $text = Read-TailText $Path 67108864
    foreach ($line in ($text -split "`r?`n")) {
        $obj = Convert-Line $line
        if ($null -ne $obj) { $result.Add($obj) }
    }
    return @($result)
}

function Get-LastState([string]$Path) {
    $lines = (Read-TailText $Path 16384) -split "`r?`n"
    for ($i = $lines.Count - 1; $i -ge 0; $i--) {
        $obj = Convert-Line $lines[$i]
        if ($null -ne $obj) { return $obj }
    }
    return $null
}

# The first line whose `event` matches and whose wall clock is at or after `AfterWall`.
# Returns the parsed object (so the caller keeps the observation instant).
function Get-EventAfter([string]$Path, [double]$AfterWall, [string]$Event, [double]$TimeoutSec) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ($true) {
        foreach ($line in ((Read-TailText $Path 262144) -split "`r?`n")) {
            $obj = Convert-Line $line
            if ($null -eq $obj) { continue }
            if ($obj.event -ne $Event) { continue }
            if ([double]$obj.wall_ms -lt $AfterWall) { continue }
            return $obj
        }
        if ((Get-Date) -ge $deadline) { return $null }
        Start-Sleep -Milliseconds 100
    }
}

function Wait-StateWhere([string]$Path, [scriptblock]$Test, [double]$TimeoutSec) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ($true) {
        $state = Get-LastState $Path
        if ($null -ne $state -and (& $Test $state)) { return $state }
        if ((Get-Date) -ge $deadline) { return $null }
        Start-Sleep -Milliseconds 100
    }
}

function Get-WorkingSetMb([int]$ProcessId) {
    if ($ProcessId -le 0) { return $null }
    $process = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if (-not $process) { return $null }
    try {
        return [Math]::Round($process.WorkingSet64 / 1MB, 1)
    } catch {
        return $null
    }
}

function Test-Exited($Process) {
    if ($null -eq $Process) { return $true }
    try {
        $Process.Refresh()
        return [bool]$Process.HasExited
    } catch {
        return $true
    }
}

function Get-ExitCode($Process) {
    if ($null -eq $Process) { return $null }
    try {
        if ($Process.HasExited) { return $Process.ExitCode }
    } catch { }
    return $null
}

function Start-Child([string]$FilePath, [string[]]$Arguments, [string]$OutPath, [string]$ErrPath) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WorkingDirectory = $RepoRoot
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    foreach ($value in $Arguments) { [void]$psi.ArgumentList.Add([string]$value) }
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    [void]$p.Start()
    $p | Add-Member -NotePropertyName OutTask -NotePropertyValue $p.StandardOutput.ReadToEndAsync() -Force
    $p | Add-Member -NotePropertyName ErrTask -NotePropertyValue $p.StandardError.ReadToEndAsync() -Force
    $p | Add-Member -NotePropertyName OutPath -NotePropertyValue $OutPath -Force
    $p | Add-Member -NotePropertyName ErrPath -NotePropertyValue $ErrPath -Force
    return $p
}

function Save-ChildOutput($Process) {
    if (-not $Process) { return }
    foreach ($pair in @(@('OutTask', 'OutPath'), @('ErrTask', 'ErrPath'))) {
        $task = $Process.PSObject.Properties[$pair[0]].Value
        $path = $Process.PSObject.Properties[$pair[1]].Value
        if (-not $task -or -not $path) { continue }
        if (-not $task.Wait(5000)) { continue }
        try { [IO.File]::WriteAllText($path, [string]$task.GetAwaiter().GetResult()) } catch { }
    }
}

function Get-FreePort {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try {
        return ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port
    } finally {
        $listener.Stop()
    }
}

# --- Analysis helpers -------------------------------------------------------

function Get-Percentile([double[]]$Values, [double]$P) {
    if ($null -eq $Values -or $Values.Count -eq 0) { return $null }
    $sorted = @($Values | Sort-Object)
    $index = [int][Math]::Round(($sorted.Count - 1) * $P)
    return [double]$sorted[[Math]::Max(0, [Math]::Min($sorted.Count - 1, $index))]
}

# Contiguous stretches of one sender phase, built from consecutive state lines. A gap over 1.6 s
# means the sender was restarted (a new process starts its own series), so no run spans it.
function Get-PhaseIntervals($SenderLines, [string]$Phase) {
    $runs = [System.Collections.Generic.List[object]]::new()
    $current = $null
    $sorted = @($SenderLines | Sort-Object { [double]$_.wall_ms })
    foreach ($line in $sorted) {
        $w = [double]$line.wall_ms
        if ($line.phase -ne $Phase) {
            if ($null -ne $current) { $runs.Add($current); $current = $null }
            continue
        }
        if ($null -ne $current -and ($w - [double]$current.End) -le 1600) {
            $current.End = $w
        } else {
            if ($null -ne $current) { $runs.Add($current) }
            $current = [pscustomobject]@{ Phase = $Phase; Start = $w; End = $w }
        }
    }
    if ($null -ne $current) { $runs.Add($current) }
    return @($runs)
}

# Decoded-picture rate per second inside a phase, skipping the first and last second of every
# phase so the transition frames belong to neither number.
function Get-ReceiverPhaseRates($SenderLines, $ReceiverLines, [string]$Phase) {
    $intervals = @(Get-PhaseIntervals $SenderLines $Phase)
    $rates = [System.Collections.Generic.List[double]]::new()
    $windows = [System.Collections.Generic.List[object]]::new()
    $seconds = 0.0
    $frames = 0.0
    for ($i = 0; $i -lt $ReceiverLines.Count - 1; $i++) {
        $a = $ReceiverLines[$i]
        $b = $ReceiverLines[$i + 1]
        $w1 = [double]$a.wall_ms
        $w2 = [double]$b.wall_ms
        $dt = ($w2 - $w1) / 1000.0
        if ($dt -lt 0.5 -or $dt -gt 2.0) { continue }
        $inside = @($intervals | Where-Object {
                $w1 -ge ($_.Start + 1100) -and $w2 -le ($_.End - 100)
            })
        if ($inside.Count -eq 0) { continue }
        $delta = [double]$b.frames_decoded - [double]$a.frames_decoded
        if ($delta -lt 0) { continue }
        $rates.Add($delta / $dt)
        $windows.Add([pscustomobject]@{ Frames = $delta; Seconds = $dt; Rate = $delta / $dt })
        $seconds += $dt
        $frames += $delta
    }
    if ($rates.Count -eq 0) {
        return [pscustomobject]@{ Samples = 0; Mean = $null; Max = $null; P95 = $null; Frames = $null; Seconds = $null; Windows = @() }
    }
    return [pscustomobject]@{
        Samples = $rates.Count
        Mean    = $frames / $seconds
        Max     = ($rates | Measure-Object -Maximum).Maximum
        P95     = (Get-Percentile $rates.ToArray() 0.95)
        Frames  = $frames
        Seconds = $seconds
        Windows = @($windows)
    }
}

# Same windowing, for a monotonic counter in the sender's own state lines (the FFmpeg Hardware
# path's `frames_static_skipped`).
function Get-SenderPhaseRates($SenderLines, [string]$Phase, [string]$Field) {
    $sorted = @($SenderLines | Sort-Object { [double]$_.wall_ms })
    $rates = [System.Collections.Generic.List[double]]::new()
    for ($i = 0; $i -lt $sorted.Count - 1; $i++) {
        $a = $sorted[$i]
        $b = $sorted[$i + 1]
        if ($a.phase -ne $Phase -or $b.phase -ne $Phase) { continue }
        if ($a.cycle -ne $b.cycle) { continue }
        $dt = ([double]$b.wall_ms - [double]$a.wall_ms) / 1000.0
        if ($dt -lt 0.5 -or $dt -gt 2.0) { continue }
        $delta = [double]$b.$Field - [double]$a.$Field
        if ($delta -lt 0) { continue }
        $rates.Add($delta / $dt)
    }
    if ($rates.Count -eq 0) {
        return [pscustomobject]@{ Samples = 0; Mean = $null; Max = $null }
    }
    return [pscustomobject]@{
        Samples = $rates.Count
        Mean    = ($rates | Measure-Object -Average).Average
        Max     = ($rates | Measure-Object -Maximum).Maximum
    }
}

# Contiguous connected spans, from the receiver's own `connected`/`disconnected` event lines. This is
# the audio criterion's denominator (C1): `audio_samples` only advances while a session is live, so
# wall time across the forced-kill/reconnect gap would count time that cannot produce samples.
# A session still open on the last line is closed there (a `-Minutes` run ends the receiver while the
# sender may still be alive); `Samples0`/`Samples1` bracket its part of the sink counter.
function Get-ConnectedSessions($ReceiverLines) {
    $sessions = [System.Collections.Generic.List[object]]::new()
    $sorted = @($ReceiverLines | Sort-Object { [double]$_.wall_ms })
    $open = $null
    foreach ($line in $sorted) {
        $w = [double]$line.wall_ms
        $samples = if ($null -ne $line.audio_samples) { [double]$line.audio_samples } else { 0.0 }
        if ($line.event -eq "connected") {
            if ($null -ne $open) {
                $open.End = $w
                $open.Samples1 = $samples
                $sessions.Add($open)
            }
            $open = [pscustomobject]@{ Start = $w; End = $w; Samples0 = $samples; Samples1 = $samples }
        } elseif ($line.event -eq "disconnected" -and $null -ne $open) {
            $open.End = $w
            $open.Samples1 = $samples
            $sessions.Add($open)
            $open = $null
        }
    }
    if ($null -ne $open -and $sorted.Count -gt 0) {
        $last = $sorted[$sorted.Count - 1]
        $open.End = [double]$last.wall_ms
        if ($null -ne $last.audio_samples) { $open.Samples1 = [double]$last.audio_samples }
        $sessions.Add($open)
    }
    return @($sessions)
}

# Least-squares slope of the receiver's working set, MB per minute, after a warm-up.
function Get-MemorySlope($Samples, [double]$WarmupSec = 20.0, [double]$MinRunSec = 120.0) {
    if ($Samples.Count -lt 10) { return $null }
    $first = [double]$Samples[0].wall_ms
    $last = [double]$Samples[$Samples.Count - 1].wall_ms
    if (($last - $first) / 1000.0 -lt $MinRunSec) { return $null }
    $points = @($Samples | Where-Object { ([double]$_.wall_ms - $first) -ge ($WarmupSec * 1000.0) })
    if ($points.Count -lt 10) { return $null }
    $x0 = [double]$points[0].wall_ms
    $n = 0.0; $sx = 0.0; $sy = 0.0; $sxx = 0.0; $sxy = 0.0
    foreach ($p in $points) {
        $x = ([double]$p.wall_ms - $x0) / 60000.0
        $y = [double]$p.mb
        $n += 1.0; $sx += $x; $sy += $y; $sxx += $x * $x; $sxy += $x * $y
    }
    $denominator = ($n * $sxx) - ($sx * $sx)
    if ([Math]::Abs($denominator) -lt 1e-9) { return $null }
    return (($n * $sxy) - ($sx * $sy)) / $denominator
}

# --- Sender counter helpers (L11/L13) ---------------------------------------
# The new counters live in ferrous_link::SenderStats. A harness build may publish them as JSON keys
# on its sender state line, and `SenderStats::stats_line()` carries the same numbers as one string
# (`skipped N (in-flight X shed Y) | quality Q of T (floor F, steps D/U) | wire W kbps (est E
# kbps/client, stall S ms) | kernel buffers A / B KB`). Reading either means the script works with a
# harness that only grows the stats line; when neither is present every assertion is SKIPPED.

$script:StatsLinePatterns = @{
    frames_skipped            = 'skipped (\d+) \(in-flight \d+ shed \d+\)'
    frames_skipped_in_flight  = 'skipped \d+ \(in-flight (\d+) shed \d+\)'
    frames_encode_shed        = 'skipped \d+ \(in-flight \d+ shed (\d+)\)'
    quality                   = 'quality (\d+) of \d+ \(floor \d+, steps \d+/\d+\)'
    quality_target            = 'quality \d+ of (\d+) \(floor \d+, steps \d+/\d+\)'
    quality_floor             = 'quality \d+ of \d+ \(floor (\d+), steps \d+/\d+\)'
    quality_down_steps        = 'quality \d+ of \d+ \(floor \d+, steps (\d+)/\d+\)'
    quality_up_steps          = 'quality \d+ of \d+ \(floor \d+, steps \d+/(\d+)\)'
    wire_kbps                 = 'wire (\d+) kbps \(est \d+ kbps/client, stall \d+ ms\)'
    estimate_kbps             = 'wire \d+ kbps \(est (\d+) kbps/client, stall \d+ ms\)'
    write_stall_ms            = 'wire \d+ kbps \(est \d+ kbps/client, stall (\d+) ms\)'
    kernel_sndbuf_bytes       = 'kernel buffers (\d+) / \d+ KB'
    kernel_rcvbuf_bytes       = 'kernel buffers \d+ / (\d+) KB'
}

# One state line's value for a counter: the JSON key when the harness publishes it, else the same
# number parsed out of `stats_line`. $null means the field is absent (never a fabricated zero).
function Get-LineField($Line, [string]$Field) {
    if ($null -eq $Line) { return $null }
    $value = $Line.$Field
    if ($null -ne $value) { return [double]$value }
    if ($null -eq $Line.stats_line) { return $null }
    $pattern = $script:StatsLinePatterns[$Field]
    if (-not $pattern) { return $null }
    $match = [regex]::Match([string]$Line.stats_line, $pattern)
    if ($match.Success) { return [double]$match.Groups[1].Value }
    return $null
}

function Get-FieldLast($Lines, [string]$Field) {
    for ($i = $Lines.Count - 1; $i -ge 0; $i--) {
        $value = Get-LineField $Lines[$i] $Field
        if ($null -ne $value) { return $value }
    }
    return $null
}

function Test-FieldPresent($Lines, [string]$Field) {
    foreach ($line in $Lines) {
        if ($null -ne (Get-LineField $line $Field)) { return $true }
    }
    return $false
}

# A wall-clock instant inside one of the run's expected outage windows (the forced kill/restart and
# the optional silent drop). A counter sampled there describes the harness's own interruption, not
# the link, so the write-stall gate skips it.
function Test-InWindows([double]$Wall, $Windows) {
    foreach ($window in $Windows) {
        if ($Wall -ge [double]$window.Start -and $Wall -le [double]$window.End) { return $true }
    }
    return $false
}

# The down/up step counters are cumulative 1 Hz totals. A *transition* (the flapping signal) is a
# change of direction: a run of up increments after a back-off is one recovery, not N transitions,
# while down -> up -> down -> up is a link hunting. Returns the busiest `WindowSec` reversal count
# (the whole run when shorter), the raw step count for visibility, and the wall clock of the last
# down step so the caller can tell whether a missing up step had its `CLEAN_HOLD_TICKS`.
function Get-QualityTransitions($Lines, [double]$WindowSec = 60.0) {
    $points = [System.Collections.Generic.List[object]]::new()
    foreach ($line in @($Lines | Sort-Object { [double]$_.wall_ms })) {
        $down = Get-LineField $line 'quality_down_steps'
        $up = Get-LineField $line 'quality_up_steps'
        if ($null -eq $down -or $null -eq $up) { continue }
        $points.Add([pscustomobject]@{
                Wall = [double]$line.wall_ms
                Down = $down
                Up   = $up
            })
    }
    if ($points.Count -eq 0) {
        return [pscustomobject]@{ Samples = 0; MaxWindow = $null; MaxSteps = $null; LastDownWall = $null; EndWall = $null }
    }
    $lastDownWall = $null
    $events = [System.Collections.Generic.List[object]]::new()
    for ($i = 1; $i -lt $points.Count; $i++) {
        $down = $points[$i].Down - $points[$i - 1].Down
        $up = $points[$i].Up - $points[$i - 1].Up
        if ($down -lt 0 -or $up -lt 0) { continue }    # a counter reset (sender restart)
        if ($down -gt 0) {
            $lastDownWall = $points[$i].Wall
            $events.Add([pscustomobject]@{ Wall = $points[$i].Wall; Dir = -1 })
        }
        if ($up -gt 0) {
            $events.Add([pscustomobject]@{ Wall = $points[$i].Wall; Dir = 1 })
        }
    }
    # Collapse consecutive same-direction events; each direction change is one reversal.
    $reversals = [System.Collections.Generic.List[double]]::new()
    $previousDir = 0
    foreach ($event in $events) {
        if ($previousDir -ne 0 -and $event.Dir -ne $previousDir) { $reversals.Add($event.Wall) }
        $previousDir = $event.Dir
    }
    # Raw steps per window, kept for the report so "many steps" is visible even when they are one
    # recovery burst. The two-pointer window is shared by both measures.
    $maxSteps = 0.0
    $maxReversals = 0.0
    $j = 0
    $r = 0
    $rEnd = 0
    for ($i = 0; $i -lt $points.Count; $i++) {
        $floor = $points[$i].Wall - ($WindowSec * 1000.0)
        while ($j -lt $i -and $points[$j].Wall -lt $floor) { $j++ }
        $steps = ($points[$i].Down - $points[$j].Down) + ($points[$i].Up - $points[$j].Up)
        if ($steps -lt 0) { $steps = 0 }
        if ($steps -gt $maxSteps) { $maxSteps = $steps }
        while ($r -lt $reversals.Count -and $reversals[$r] -lt $floor) { $r++ }
        if ($rEnd -lt $r) { $rEnd = $r }
        while ($rEnd -lt $reversals.Count -and $reversals[$rEnd] -le $points[$i].Wall) { $rEnd++ }
        $count = $rEnd - $r
        if ($count -gt $maxReversals) { $maxReversals = $count }
    }
    return [pscustomobject]@{
        Samples      = $points.Count
        MaxWindow    = $maxReversals
        MaxSteps     = $maxSteps
        LastDownWall = $lastDownWall
        EndWall      = $points[$points.Count - 1].Wall
    }
}

# --- Setup ------------------------------------------------------------------

$totalSec = [Math]::Round($Minutes * 60.0, 3)
if ($KillAtSec -lt 0) {
    $KillAtSec = [Math]::Max(10.0, [Math]::Min($totalSec * 0.4, $totalSec - 20.0))
}
if ($KillAtSec -ge ($totalSec - 5.0)) {
    Write-Host ("-KillAtSec {0:F1} s leaves no room in a {1:F1} s run; use -Minutes 1 or more" -f $KillAtSec, $totalSec)
    exit 1
}
if ($SuspendSec -gt 0 -and $SuspendSec -ge ($totalSec - $KillAtSec - 10.0)) {
    Write-Host ("-SuspendSec {0:F0} s does not fit after the restart in a {1:F1} s run" -f $SuspendSec, $totalSec)
    exit 1
}
$throttleEnd = 0.0
if ($ThrottleKbps -gt 0) {
    # The quality counters reset on the sender restart, so the throttle must start in the last
    # sender run (after -KillAtSec) and the release must leave room for the controller's 10 s clean
    # hold plus the 3-point climb. Default the start to 10 s after the restart if the caller did not
    # name one.
    if (-not $PSBoundParameters.ContainsKey('ThrottleAfterSec')) {
        $ThrottleAfterSec = [Math]::Max(10.0, $KillAtSec + 10.0)
    }
    if ($ThrottleAfterSec -lt ($KillAtSec + 5.0)) {
        Write-Host ("-ThrottleAfterSec {0:F1} s starts before the restarted sender ({1:F1} s + 5 s); the quality counters reset at the restart" -f
            $ThrottleAfterSec, $KillAtSec)
        exit 1
    }
    $throttleEnd = $ThrottleAfterSec + $ThrottleForSec
    if (($throttleEnd + 30.0) -gt $totalSec) {
        Write-Host ("throttle ends at {0:F1} s but the run is {1:F1} s; the release needs 30 s for the 10 s clean hold and the climb" -f
            $throttleEnd, $totalSec)
        Write-Host "Use -Minutes $([Math]::Ceiling(($throttleEnd + 35.0) / 60.0)) or a shorter -ThrottleForSec."
        exit 1
    }
}

$ExePath = Get-FullPath $Exe $RepoRoot
if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    Write-Host "The Link soak harness is not built: $ExePath"
    Write-Host "Build it with: cargo build --release -p ferrous-link --example link_soak"
    exit 1
}

if (-not $Output) {
    $Output = Join-Path $env:TEMP ("ferrous-link-soak-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
}
$WorkDir = Get-FullPath $Output
New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null

if ($Port -eq 0) {
    $Port = Get-FreePort
}

$recvState = Join-Path $WorkDir "receiver.jsonl"
$senderStates = [System.Collections.Generic.List[string]]::new()
$logFiles = [System.Collections.Generic.List[string]]::new()
$reportPath = Join-Path $WorkDir "report.txt"
if (-not $Json) { $Json = Join-Path $WorkDir "report.json" }
$resultPath = Get-FullPath $Json $RepoRoot
# The report and result paths are printed up front: the report is written even when the analysis
# throws, and the JSON always sits beside it unless -Json moves it.
Write-Step ("report: {0}" -f $reportPath)
Write-Step ("result: {0}" -f $resultPath)

$receiverArgs = @("--role", "receiver", "--target", "127.0.0.1:$Port",
    "--seconds", ($totalSec + 3.0).ToString($inv),
    "--state", $recvState, "--display-fps", "60")
if ($Pin) { $receiverArgs += @("--pin", $Pin) }
if ($ThrottleKbps -gt 0) {
    $receiverArgs += @("--throttle-kbps", "$ThrottleKbps",
        "--throttle-after", $ThrottleAfterSec.ToString($inv),
        "--throttle-for", $ThrottleForSec.ToString($inv))
}

function Get-SenderArgs([string]$StatePath) {
    $list = @("--role", "sender", "--port", "$Port", "--seconds", "0",
        "--state", $StatePath, "--codec", $Codec,
        "--width", "$Width", "--height", "$Height", "--fps", "$Fps")
    # The throttle run must stay in the animated phase: `new picture %` is the product signal, and a
    # static phase would read ~1 new picture/s for reasons that have nothing to do with congestion.
    if ($ThrottleKbps -gt 0) { $list += @("--static-secs", "0", "--animated-secs", "5") }
    if ($Nv12) { $list += @("--nv12") }
    if ($Pin) { $list += @("--pin", $Pin) }
    return $list
}

$startWall = 0
$killWall = 0
$finalStopWall = 0
$memSamples = [System.Collections.Generic.List[object]]::new()
$memoryStdout = Join-Path $WorkDir "receiver.out.log"
$memoryStderr = Join-Path $WorkDir "receiver.err.log"
$senderRun = 0

try {
    Write-Step ("Link soak: {0}  {1}x{2}@{3}  {4}  port {5}  {6}" -f
        (Format-Sec $totalSec), $Width, $Height, $Fps, $Codec, $Port,
        $(if ($Pin) { "PIN" } else { "open link" }))
    Write-Step ("work dir: {0}" -f $WorkDir)

    # Receiver first: it retries forever, so the order cannot race.
    $script:Receiver = Start-Child $ExePath $receiverArgs $memoryStdout $memoryStderr
    $logFiles.Add($memoryStdout)
    $logFiles.Add($memoryStderr)
    $startWall = Now-Ms

    $senderRun = 1
    $senderState1 = Join-Path $WorkDir "sender-$senderRun.jsonl"
    $senderStates.Add($senderState1)
    $script:Sender = Start-Child $ExePath (Get-SenderArgs $senderState1) `
        (Join-Path $WorkDir "sender-$senderRun.out.log") (Join-Path $WorkDir "sender-$senderRun.err.log")
    $logFiles.Add((Join-Path $WorkDir "sender-$senderRun.out.log"))
    $logFiles.Add((Join-Path $WorkDir "sender-$senderRun.err.log"))

    $firstConnect = Get-EventAfter $recvState 0 "connected" $ConnectTimeoutSec
    if ($null -eq $firstConnect) {
        $err = (Get-LastState $recvState).error
        Add-Check "connect" "FAIL" ("the receiver never connected within {0} s ({1})" -f
            $ConnectTimeoutSec, $(if ($err) { $err } else { "no error reported" })) 1
    } else {
        $connectSec = ([double]$firstConnect.wall_ms - $startWall) / 1000.0
        $script:Numbers.connectSec = Round-Num ([Math]::Max(0, $connectSec))
        Add-Check "connect" "PASS" ("connected after {0}" -f (Format-Sec ([Math]::Max(0, $connectSec)))) 0
    }

    # One real decoded picture (not an all-zero buffer) before the soak is trusted.
    if ($null -ne $firstConnect) {
        $pictured = Wait-StateWhere $recvState {
            param($s)
            $null -ne $s.picture_probe
        } 8
        if ($null -eq $pictured) {
            Add-Check "decoded picture" "FAIL" "no decoded picture reached the consumer within 8 s" 1
        } else {
            $probe = $pictured.picture_probe
            $mean = ([double]$probe[0] + [double]$probe[1] + [double]$probe[2] + [double]$probe[3]) / 4.0
            if ($mean -lt 8.0) {
                Add-Check "decoded picture" "FAIL" ("the decoded picture is blank (mean {0:F1})" -f $mean) 1
            } else {
                $script:Numbers.pictureMeanBgra = Round-Num $mean
                Add-Check "decoded picture" "PASS" ("mean BGRA {0:F1}" -f $mean) 0
            }
        }
    }

    # --- Main loop -----------------------------------------------------------
    $killed = $false
    $suspended = $false
    $downSince = $null
    $nextSample = 0.0
    $expectedWindows = [System.Collections.Generic.List[object]]::new()
    $resumeWall = 0.0

    while ($null -ne $firstConnect) {
        $now = Now-Ms
        $elapsed = ($now - $startWall) / 1000.0
        if ($elapsed -ge $totalSec) { break }

        if (Test-Exited $script:Receiver) {
            $code = Get-ExitCode $script:Receiver
            Add-Check "receiver alive" "FAIL" ("the receiver exited at t={0:F1} s (exit code {1})" -f
                $elapsed, $(if ($null -ne $code) { $code } else { "?" })) 1
            break
        }
        if (-not $killed -and (Test-Exited $script:Sender)) {
            $code = Get-ExitCode $script:Sender
            Add-Check "sender alive" "FAIL" ("the sender exited at t={0:F1} s before the scheduled kill (exit code {1})" -f
                $elapsed, $(if ($null -ne $code) { $code } else { "?" })) 1
            break
        }

        # Memory: the receiver is the long-lived process, so it is the one that would show a leak.
        if ($elapsed -ge $nextSample) {
            $nextSample = $elapsed + 1.0
            $mb = Get-WorkingSetMb $script:Receiver.Id
            if ($null -ne $mb) {
                $memSamples.Add([pscustomobject]@{ wall_ms = $now; mb = $mb })
            }
        }

        # Unexpected drop: fail fast rather than soak a dead link.
        $state = Get-LastState $recvState
        if ($null -ne $state -and $state.connected -eq $false -and -not $killed) {
            if ($null -eq $downSince) {
                $downSince = $now
            } elseif (($now - $downSince) / 1000.0 -ge 15.0) {
                Add-Check "link stayed up" "FAIL" ("disconnected for 15 s before the scheduled kill ({0})" -f
                    $(if ($state.error) { $state.error } else { "no error reported" })) 2
                break
            }
        } else {
            $downSince = $null
        }

        # The forced sender exit, then the restart.
        if (-not $killed -and $elapsed -ge $KillAtSec) {
            $killed = $true
            $killWall = Now-Ms
            $expectedWindows.Add(@{ Start = $killWall - 2000; End = $killWall + 15000 })
            Write-Step ("forced sender exit at t={0:F1} s (pid {1})" -f $elapsed, $script:Sender.Id)
            Stop-Process -Id $script:Sender.Id -Force -ErrorAction SilentlyContinue
            [void]$script:Sender.WaitForExit(5000)
            Save-ChildOutput $script:Sender

            $drop = Get-EventAfter $recvState $killWall "disconnected" ($MaxDisconnectSec + 2.0)
            if ($null -eq $drop) {
                Add-Check "disconnect clears" "FAIL" ("connected did not clear within {0} of the forced exit" -f
                    (Format-Sec $MaxDisconnectSec)) 2
            } else {
                $cleared = ([double]$drop.wall_ms - $killWall) / 1000.0
                $script:Numbers.disconnectClearSec = Round-Num $cleared
                $status = if ($cleared -le $MaxDisconnectSec) { "PASS" } else { "FAIL" }
                Add-Check "disconnect clears" $status ("cleared after {0} (limit {1})" -f
                    (Format-Sec $cleared), (Format-Sec $MaxDisconnectSec)) $(if ($status -eq "FAIL") { 2 } else { 0 })
            }

            # C10: the receiver must stop claiming "live" the moment the transport is dead. It
            # publishes `stalled` at 1.5 s of silence and `reconnecting` at 3 s, so with 1 Hz state
            # lines the first non-live state must appear within ~2 s of the forced exit. This is the
            # check the old 5 s reader timeout failed (the reader's cloned socket kept it, see C10).
            $outageEnd = $killWall + ($MaxDisconnectSec + 2.0) * 1000.0
            # `$recvLines` is populated by the post-run analysis, so read the live state file here
            # (the same tail read `Get-EventAfter` already uses). The old code indexed the
            # not-yet-built array and always reported "no state field".
            $outageLines = @(Read-JsonLines $recvState)
            $hasStateField = @($outageLines | Where-Object { $null -ne $_.state }).Count -gt 0
            $outage = @($outageLines | Where-Object {
                $null -ne $_.state -and [double]$_.wall_ms -ge $killWall -and [double]$_.wall_ms -le $outageEnd
            })
            if (-not $hasStateField) {
                Unmeasured "state flips on a dead transport" 'the harness reports no state field; rebuild link_soak'
            } elseif ($outage.Count -eq 0) {
                Unmeasured "state flips on a dead transport" 'no receiver state line landed inside the outage window'
            } else {
                $deadLine = @($outage | Where-Object { $_.state -ne 'live' } | Select-Object -First 1)
                if ($deadLine.Count -eq 0) {
                    Add-Check "state flips on a dead transport" "FAIL" `
                        ("the receiver reported live for the whole {0} outage" -f (Format-Sec (($outageEnd - $killWall) / 1000.0))) 2
                } else {
                    $flip = ([double]$deadLine[0].wall_ms - $killWall) / 1000.0
                    $script:Numbers.stateFlipSec = Round-Num $flip
                    $status = if ($flip -le 2.0) { "PASS" } else { "FAIL" }
                    Add-Check "state flips on a dead transport" $status `
                        ("first non-live state '{0}' after {1} (limit 2.0 s = 1.5 s stall + 1 Hz sampling)" -f
                        $deadLine[0].state, (Format-Sec $flip)) $(if ($status -eq "FAIL") { 2 } else { 0 })
                }
            }

            $senderRun += 1
            $statePath = Join-Path $WorkDir "sender-$senderRun.jsonl"
            $senderStates.Add($statePath)
            $script:Sender = Start-Child $ExePath (Get-SenderArgs $statePath) `
                (Join-Path $WorkDir "sender-$senderRun.out.log") (Join-Path $WorkDir "sender-$senderRun.err.log")
            $logFiles.Add((Join-Path $WorkDir "sender-$senderRun.out.log"))
            $logFiles.Add((Join-Path $WorkDir "sender-$senderRun.err.log"))

            $listening = Get-EventAfter $statePath 0 "listening" 15
            if ($null -eq $listening) {
                Add-Check "reconnect" "FAIL" "the restarted sender never reported listening (check its .err.log)" 2
            } else {
                $listenWall = [double]$listening.wall_ms
                $reconnect = Get-EventAfter $recvState $listenWall "connected" ($MaxReconnectSec + 3.0)
                if ($null -eq $reconnect) {
                    Add-Check "reconnect" "FAIL" ("no connection within {0} of the restarted sender listening" -f
                        (Format-Sec $MaxReconnectSec)) 2
                } else {
                    $delay = ([double]$reconnect.wall_ms - $listenWall) / 1000.0
                    $script:Numbers.reconnectSec = Round-Num $delay
                    $status = if ($delay -le $MaxReconnectSec) { "PASS" } else { "FAIL" }
                    Add-Check "reconnect" $status ("reconnected after {0} (limit {1})" -f
                        (Format-Sec $delay), (Format-Sec $MaxReconnectSec)) $(if ($status -eq "FAIL") { 2 } else { 0 })

                    $picturesAtConnect = [double]$reconnect.new_pictures
                    $shown = Wait-StateWhere $recvState {
                        param($s)
                        $s.connected -eq $true -and [double]$s.new_pictures -gt $picturesAtConnect
                    } $MaxReconnectPictureSec
                    if ($null -eq $shown) {
                        Add-Check "picture after reconnect" "FAIL" ("no new picture within {0} of reconnecting" -f
                            (Format-Sec $MaxReconnectPictureSec)) 2
                    } else {
                        $pictureDelay = ([double]$shown.wall_ms - $listenWall) / 1000.0
                        $script:Numbers.pictureAfterReconnectSec = Round-Num ([Math]::Max(0, $pictureDelay))
                        Add-Check "picture after reconnect" "PASS" ("first new picture {0} after the restart" -f
                            (Format-Sec ([Math]::Max(0, $pictureDelay)))) 0
                    }
                }
            }
        }

        # Optional silent drop: suspend every thread of the sender (no FIN, no RST, no PONG).
        if ($SuspendSec -gt 0 -and $killed -and -not $suspended -and
            $elapsed -ge ($KillAtSec + 10.0)) {
            $suspended = $true
            $suspendStart = Now-Ms
            $suspendOk = $true
            if (-not ("FerrousLinkSoakNative" -as [type])) {
                Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class FerrousLinkSoakNative
{
    [DllImport("ntdll.dll")] public static extern int NtSuspendProcess(IntPtr process);
    [DllImport("ntdll.dll")] public static extern int NtResumeProcess(IntPtr process);
}
'@ -Language CSharp
            }
            try {
                $handle = $script:Sender.Handle
                $rc = [FerrousLinkSoakNative]::NtSuspendProcess($handle)
                if ($rc -ne 0) { $suspendOk = $false }
            } catch {
                $suspendOk = $false
            }
            if (-not $suspendOk) {
                Unmeasured "silent drop clears" "NtSuspendProcess was refused; the silent-drop phase did not run"
            } else {
                Write-Step ("suspending the sender for {0:F0} s (silent drop)" -f $SuspendSec)
                $silentDropped = $false
                $drop = Get-EventAfter $recvState $suspendStart "disconnected" ($MaxDisconnectSec + 2.0)
                if ($null -eq $drop) {
                    Add-Check "silent drop clears" "FAIL" ("connected did not clear within {0} of the sender going silent" -f
                        (Format-Sec $MaxDisconnectSec)) 2
                } else {
                    $silentDropped = $true
                    $cleared = ([double]$drop.wall_ms - $suspendStart) / 1000.0
                    $script:Numbers.silentDropClearSec = Round-Num $cleared
                    $status = if ($cleared -le $MaxDisconnectSec) { "PASS" } else { "FAIL" }
                    Add-Check "silent drop clears" $status ("cleared after {0} (limit {1}, no FIN/RST)" -f
                        (Format-Sec $cleared), (Format-Sec $MaxDisconnectSec)) $(if ($status -eq "FAIL") { 2 } else { 0 })
                }
                $pause = [Math]::Max(0.0, $SuspendSec - ((Now-Ms - $suspendStart) / 1000.0))
                if ($pause -gt 0) { Start-Sleep -Milliseconds ([int]($pause * 1000.0)) }
                $resumeWall = Now-Ms
                $expectedWindows.Add(@{ Start = $suspendStart - 2000; End = $resumeWall + 15000 })
                try {
                    [void][FerrousLinkSoakNative]::NtResumeProcess($script:Sender.Handle)
                } catch { }
                if (-not $silentDropped) {
                    Unmeasured "silent drop resumes" "the link never went down, so there was nothing to resume"
                } else {
                    $back = Get-EventAfter $recvState $resumeWall "connected" 10.0
                    if ($null -eq $back) {
                        Add-Check "silent drop resumes" "FAIL" "the link did not come back within 10 s of resuming the sender" 2
                    } else {
                        $backSec = ([double]$back.wall_ms - $resumeWall) / 1000.0
                        $script:Numbers.silentDropResumeSec = Round-Num $backSec
                        Add-Check "silent drop resumes" "PASS" ("reconnected after {0}" -f (Format-Sec $backSec)) 0
                    }
                }
            }
        }

        Start-Sleep -Milliseconds 250
    }

    # --- Stop and analyse ----------------------------------------------------
    $finalStopWall = Now-Ms
    if (-not (Test-Exited $script:Sender)) {
        Stop-Process -Id $script:Sender.Id -Force -ErrorAction SilentlyContinue
        [void]$script:Sender.WaitForExit(5000)
    }
    Save-ChildOutput $script:Sender
    if (-not (Test-Exited $script:Receiver)) {
        # The receiver's own --seconds ends it a moment after the last sender is gone (so it
        # writes a summary); a forced stop only happens if that fails.
        [void]$script:Receiver.WaitForExit(10000)
        if (-not (Test-Exited $script:Receiver)) {
            Stop-Process -Id $script:Receiver.Id -Force -ErrorAction SilentlyContinue
            [void]$script:Receiver.WaitForExit(5000)
        }
    }
    Save-ChildOutput $script:Receiver

    $recvLines = @(Read-JsonLines $recvState)
    $senderLines = [System.Collections.Generic.List[object]]::new()
    foreach ($path in $senderStates) {
        foreach ($line in @(Read-JsonLines $path)) { $senderLines.Add($line) }
    }
    $senderLines = @($senderLines | Sort-Object { [double]$_.wall_ms })

    $script:RunInfo.receiverSamples = $recvLines.Count
    $script:RunInfo.senderSamples = $senderLines.Count
    $script:RunInfo.memorySamples = $memSamples.Count
    $script:RunInfo.senderRuns = $senderStates.Count

    if ($recvLines.Count -lt 10 -or $senderLines.Count -lt 10) {
        Add-Check "state series" "FAIL" ("too few state lines (receiver {0}, sender {1}); the harness did not run" -f
            $recvLines.Count, $senderLines.Count) 1
    }

    $connectedLines = @($recvLines | Where-Object { $_.connected -eq $true -and [double]$_.latency_ms -gt 0 })
    $lastState = if ($recvLines.Count -gt 0) { $recvLines[$recvLines.Count - 1] } else { $null }

    # T1: a picture must not be returned while the link is down.
    if ($connectedLines.Count -eq 0) {
        Unmeasured "stale frame after disconnect" "no connected state samples"
    } else {
        $stale = if ($null -ne $lastState.stale_frame_polls) { [double]$lastState.stale_frame_polls } else { 0.0 }
        $script:Numbers.staleFramePolls = [int]$stale
        $status = if ($stale -eq 0) { "PASS" } else { "FAIL" }
        Add-Check "stale frame after disconnect" $status ("{0:F0} poll(s) returned a picture while disconnected" -f $stale) `
            $(if ($status -eq "FAIL") { 2 } else { 0 })
    }

    # Static and animated encode rate, from the receiver's decoded-picture counter (REPEATs never
    # reach a decoder, so this is real encodes, not the sender's frame cadence).
    $static = Get-ReceiverPhaseRates $senderLines $recvLines "static"
    $animated = Get-ReceiverPhaseRates $senderLines $recvLines "animated"
    $staticVerdict = Get-StaticRateVerdict $static
    $staticWorst = $staticVerdict.WorstWindow
    $script:Numbers.staticRate = [ordered]@{
        samples            = [int]$static.Samples
        meanPerSec         = Round-Num $static.Mean
        maxPerSec          = Round-Num $static.Max
        p95PerSec          = Round-Num $static.P95
        limitPerSec        = $MaxStaticEncodesPerSec
        targetPerSec       = $StaticEncodesPerSecTarget
        totalFrames        = $static.Frames
        totalSeconds       = Round-Num $static.Seconds
        totalAllowedFrames = Round-Num $staticVerdict.TotalAllowed
        overTotalFrames    = Round-Num $staticVerdict.OverTotal
        worstWindowFrames  = if ($null -ne $staticWorst) { $staticWorst.Frames } else { $null }
        worstWindowSeconds = if ($null -ne $staticWorst) { Round-Num $staticWorst.Seconds } else { $null }
        worstWindowRate    = if ($null -ne $staticWorst) { Round-Num $staticWorst.Rate } else { $null }
        worstWindowAllowed = if ($null -ne $staticWorst) { $staticWorst.Allowed } else { $null }
    }
    if ($static.Samples -lt 5) {
        Unmeasured "static encode rate" ("only {0} static window(s) measured; run at least 2 minutes" -f $static.Samples)
    } else {
        $worstText = if ($null -ne $staticWorst) {
            "worst window {0:F0} frame(s) / {1} s = {2}/s (target {3}/s allows {4:F0})" -f
                $staticWorst.Frames, (Format-Sec $staticWorst.Seconds), (Format-Num $staticWorst.Rate),
                (Format-Num $StaticEncodesPerSecTarget), $staticWorst.Allowed
        } else {
            "no window over target + one frame"
        }
        $status = if ($staticVerdict.Ok) { "PASS" } else { "FAIL" }
        Add-Check "static encode rate" $status ("mean {0}/s, max {1}/s, p95 {2}/s over {3} windows; total {4:F0} frame(s) over {5} (target {6}/s => <= {7:F0}); {8}; hard ceiling {9}/s" -f
            (Format-Num $static.Mean), (Format-Num $static.Max), (Format-Num $static.P95), $static.Samples,
            $static.Frames, (Format-Sec $static.Seconds), (Format-Num $StaticEncodesPerSecTarget),
            $staticVerdict.TotalAllowed, $worstText, (Format-Num $MaxStaticEncodesPerSec)) `
            $(if ($status -eq "FAIL") { 3 } else { 0 })
    }
    $animatedFloor = $Fps * $MinAnimatedFpsRatio
    $script:Numbers.animatedRate = [ordered]@{
        samples     = [int]$animated.Samples
        meanPerSec  = Round-Num $animated.Mean
        floorPerSec = [Math]::Round($animatedFloor, 3)
        fps         = $Fps
    }
    if ($animated.Samples -lt 5) {
        Unmeasured "animated encode rate" ("only {0} animated window(s) measured; the harness cannot be validated" -f $animated.Samples)
    } elseif ($ThrottleKbps -gt 0) {
        # A stimulus check, not a product rate: the deliberate throttle sets how many pictures the
        # link can carry, so the decoded mean measures the throttle, not whether the motion phase is
        # real. Keep the number in the report (and in numbers.animatedRate) but do not fail on it.
        Add-Check "animated encode rate" "N/A" ("deliberate {0} kbps throttle sets the decoded rate; measured mean {1}/s (floor {2}/s) is the link, not the motion stimulus" -f
            $ThrottleKbps, (Format-Num $animated.Mean), (Format-Num $animatedFloor)) 0
    } else {
        $status = if (Test-RateAtLeast $animated.Mean $animatedFloor) { "PASS" } else { "FAIL" }
        Add-Check "animated encode rate" $status ("mean {0}/s (floor {1}/s): the motion phase is real" -f
            (Format-Num $animated.Mean), (Format-Num $animatedFloor)) $(if ($status -eq "FAIL") { 3 } else { 0 })
    }

    # The FFmpeg Hardware path is the one that has `frames_static_skipped`; JPEG/Lossless use REPEAT.
    if ($Codec -match '^(x264|nvenc|h264|hevc|av1)') {
        $skipped = Get-SenderPhaseRates $senderLines "static" "frames_static_skipped"
        $skipFloor = $Fps * 0.5
        $script:Numbers.senderStaticSkips = [ordered]@{
            samples     = [int]$skipped.Samples
            meanPerSec  = Round-Num $skipped.Mean
            floorPerSec = [Math]::Round($skipFloor, 3)
        }
        if ($skipped.Samples -lt 3) {
            Unmeasured "sender static skips" "no static sender windows; is this the FFmpeg Hardware path?"
        } else {
            $floor = $skipFloor
            $status = if (Test-RateAtLeast $skipped.Mean $floor) { "PASS" } else { "FAIL" }
            Add-Check "sender static skips" $status ("mean {0}/s skipped (floor {1}/s of {2} fps)" -f
                (Format-Num $skipped.Mean), (Format-Num $floor), $Fps) $(if ($status -eq "FAIL") { 3 } else { 0 })
        }
    } else {
        Add-Check "sender static skips" "N/A" "JPEG/Lossless use REPEAT; the receiver decode rate is the metric" 0
    }

    # Picture latency (C3). Two series, both skipping the first 3 s after every connect (the pacer
    # settling):
    #   * `handoff_*` is sampled per picture on the receiver: the pacer's scheduled latency plus how
    #     much later the consumer actually took the picture. Each 1 Hz line carries the p50/p95/max
    #     of the newest 512-picture window, so the worst window is enforced and `handoff_samples`
    #     says how many pictures the series covers. This is the criterion.
    #   * `latency_ms` is the old 1 Hz snapshot of the *scheduled* time; it under-reads by up to one
    #     consumer tick (~8 ms at 60 Hz) and is kept as a comparison, still bounded.
    $firstConnectWall = [double]$startWall
    $connectEvents = @($recvLines | Where-Object { $_.event -eq "connected" })
    if ($connectEvents.Count -gt 0) { $firstConnectWall = [double]$connectEvents[0].wall_ms }
    $settled = @()
    foreach ($line in @($recvLines | Where-Object { $_.connected -eq $true })) {
        $w = [double]$line.wall_ms
        if (($w - $firstConnectWall) -lt 3000) { continue }
        $settling = $false
        foreach ($ev in $connectEvents) {
            $ew = [double]$ev.wall_ms
            if ($w -ge $ew -and ($w - $ew) -lt 3000) { $settling = $true; break }
        }
        if (-not $settling) { $settled += $line }
    }

    $handoffLines = @($settled | Where-Object { $null -ne $_.handoff_samples -and [double]$_.handoff_samples -gt 0 })
    if ($handoffLines.Count -lt 10) {
        Unmeasured "picture hand-off latency" "the harness reports no per-picture hand-off samples; rebuild link_soak"
    } else {
        $p50s = @($handoffLines | ForEach-Object { [double]$_.handoff_ms_p50 })
        $p95s = @($handoffLines | ForEach-Object { [double]$_.handoff_ms_p95 })
        $maxs = @($handoffLines | ForEach-Object { [double]$_.handoff_ms_max })
        $p95 = ($p95s | Measure-Object -Maximum).Maximum
        $max = ($maxs | Measure-Object -Maximum).Maximum
        $samples = [double]$handoffLines[$handoffLines.Count - 1].handoff_samples
        $ok = ($p95 -le $MaxLatencyP95Ms) -and ($max -le $MaxLatencyMs)
        $script:Numbers.handoff = [ordered]@{
            p50Ms      = Round-Num (Get-Percentile ([double[]]$p50s) 0.5)
            p95Ms      = Round-Num $p95
            maxMs      = Round-Num $max
            samples    = $samples
            limitP95Ms = $MaxLatencyP95Ms
            limitMaxMs = $MaxLatencyMs
        }
        Add-Check "picture hand-off latency" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("p50 {0} ms, worst 512-picture p95 {1} ms, max {2} ms over {3:F0} picture(s) (limits p95 {4}, max {5})" -f
            (Format-Num (Get-Percentile ([double[]]$p50s) 0.5) "{0:F0}"), (Format-Num $p95 "{0:F0}"),
            (Format-Num $max "{0:F0}"), $samples, $MaxLatencyP95Ms, $MaxLatencyMs) $(if ($ok) { 0 } else { 5 })
    }

    $latencies = @($settled | Where-Object { [double]$_.latency_ms -gt 0 } | ForEach-Object { [double]$_.latency_ms })
    if ($latencies.Count -lt 10) {
        Unmeasured "picture latency (scheduled)" "fewer than 10 connected 1 Hz samples"
    } else {
        $p95 = Get-Percentile $latencies 0.95
        $max = ($latencies | Measure-Object -Maximum).Maximum
        $ok = ($p95 -le $MaxLatencyP95Ms) -and ($max -le $MaxLatencyMs)
        $script:Numbers.scheduledLatency = [ordered]@{
            p50Ms      = Round-Num (Get-Percentile $latencies 0.5)
            p95Ms      = Round-Num $p95
            maxMs      = Round-Num $max
            samples    = $latencies.Count
            limitP95Ms = $MaxLatencyP95Ms
            limitMaxMs = $MaxLatencyMs
        }
        Add-Check "picture latency (scheduled)" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("p50 {0} ms, p95 {1} ms, max {2} ms over {3} 1 Hz sample(s); the pacer's due time, under-reads the hand-off (limits p95 {4}, max {5})" -f
            (Format-Num (Get-Percentile $latencies 0.5) "{0:F0}"), (Format-Num $p95 "{0:F0}"),
            (Format-Num $max "{0:F0}"), $latencies.Count, $MaxLatencyP95Ms, $MaxLatencyMs) $(if ($ok) { 0 } else { 5 })
    }

    # Send-queue depth (C2): the sender samples each client's ordered-queue bytes and video deque once
    # a second. The bound is the sender's own ordered-queue budget (JPEG/Lossless: 2 s of PCM;
    # Hardware: 2 s of video at `-Codec`'s kbps + 1 s of PCM; see `queue_budget` in sender.rs) plus
    # one 64 KB stream chunk: the sender cuts a client above the budget, so a sample above
    # budget + one message means the gauge and the bound disagree. The video deques hold at most
    # VIDEO_QUEUE (3) per client. A budget cut is already a disconnect; its count is printed here so
    # the two are attributed the same way.
    $queueLines = @($senderLines | Where-Object { $null -ne $_.queue_bytes })
    if ($queueLines.Count -lt 10) {
        Unmeasured "send-queue depth" "the harness reports no queue gauge; rebuild link_soak"
    } else {
        $pcmBytes = 48000.0 * 2.0 * 2.0                 # 48 kHz, stereo, 16-bit: 192,000 B/s
        $queueBudget = 2.0 * $pcmBytes                  # JPEG/Lossless: 2 s of PCM
        if ($Codec -match '^[A-Za-z0-9_]+:([0-9]+)$') {
            # Hardware: 2 s of video at the configured bitrate + 1 s of PCM (sender `queue_budget`).
            $queueBudget = [double]$Matches[1] * 1000.0 / 8.0 * 2.0 + $pcmBytes
        }
        $queueBudget = [Math]::Max(64.0 * 1024.0, $queueBudget)
        $perClientLimit = $queueBudget + 64.0 * 1024.0   # the budget plus one stream chunk
        $qbytes = [double[]]@($queueLines | ForEach-Object { [double]$_.queue_bytes })
        $qmaxBytes = [double]($queueLines | Measure-Object -Property queue_bytes_max -Maximum).Maximum
        $qmaxFrames = [double]($queueLines | Measure-Object -Property queue_frames_max -Maximum).Maximum
        $maxClients = [Math]::Max(1.0, [double]($queueLines | Measure-Object -Property clients -Maximum).Maximum)
        $p95 = [double](Get-Percentile $qbytes 0.95)
        $lastQueue = $queueLines[$queueLines.Count - 1]
        $cuts = [double]$lastQueue.queue_cuts
        # AUDIT-LINK-FULL L1: the app queue is not the whole backlog. `kernel_sndbuf` is the sender's
        # send capacity; the receive end is the *receiver's* `socket_recv_bytes`, not the sender's
        # `kernel_rcvbuf` (that buffer is for the reverse direction: the receiver's control traffic).
        # Fall back to the sender's rcvbuf only for a harness that does not publish the receiver gauge.
        $kernelSend = if ($null -ne $lastQueue.kernel_sndbuf_bytes) { [double]$lastQueue.kernel_sndbuf_bytes } else { 0.0 }
        $kernelRecv = if ($null -ne $lastState -and $null -ne $lastState.socket_recv_bytes) {
            [double]$lastState.socket_recv_bytes
        } elseif ($null -ne $lastQueue.kernel_rcvbuf_bytes) {
            [double]$lastQueue.kernel_rcvbuf_bytes
        } else { 0.0 }
        $worstCase = $queueBudget + $kernelSend + $kernelRecv
        # `queue_bytes` is the sum over clients, `queue_bytes_max` the deepest single client.
        $ok = ($p95 -le ($perClientLimit * $maxClients)) -and ($qmaxBytes -le $perClientLimit) -and
              ($qmaxFrames -le (3.0 * $maxClients))
        $script:Numbers.queue = [ordered]@{            p95KB            = [Math]::Round($p95 / 1024)
            clients          = $maxClients
            maxClientKB      = [Math]::Round($qmaxBytes / 1024)
            limitKB          = [Math]::Round($perClientLimit / 1024)
            budgetKB         = [Math]::Round($queueBudget / 1024)
            videoMaxFrames   = $qmaxFrames
            videoLimitFrames = [Math]::Round(3.0 * $maxClients, 3)
            nowKB            = [Math]::Round([double]$lastQueue.queue_bytes / 1024)
            nowFrames        = [double]$lastQueue.queue_frames
            cuts             = $cuts
            kernelSendKB     = [Math]::Round($kernelSend / 1024)
            kernelRecvKB     = [Math]::Round($kernelRecv / 1024)
            worstCaseKB      = [Math]::Round($worstCase / 1024)
        }
        Add-Check "send-queue depth" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("ordered p95 {0} KB over {1:F0} client(s), max/client {2} KB (limit {3} KB/client = app budget {4} KB + one chunk); video max {5:F0} of {6:F0} frames/client; now {7} KB / {8:F0} frames; {9:F0} budget cut(s); worst-case backlog {10} KB = app budget + {11} KB kernel send + {12} KB kernel receive (autotuned)" -f
            [Math]::Round($p95 / 1024), $maxClients, [Math]::Round($qmaxBytes / 1024), [Math]::Round($perClientLimit / 1024),
            [Math]::Round($queueBudget / 1024), $qmaxFrames, (3.0 * $maxClients),
            [Math]::Round([double]$lastQueue.queue_bytes / 1024), [double]$lastQueue.queue_frames,
            $cuts, [Math]::Round($worstCase / 1024), [Math]::Round($kernelSend / 1024), [Math]::Round($kernelRecv / 1024)) $(if ($ok) { 0 } else { 5 })
    }

    # L16: a non-zero count means a decode/encode worker died and the picture skipped ahead instead
    # of freezing. Reported, never gated: the soak cannot kill a worker on purpose, so a non-zero
    # value here is always a finding worth reading, not a threshold to pass.
    $senderStalls = if ($senderLines.Count -gt 0) {
        [double]($senderLines | Measure-Object -Property orderer_stalls -Maximum).Maximum
    } else { 0.0 }
    $script:Numbers.orderer = [ordered]@{
        receiverStalls = [double]$lastState.orderer_stalls
        receiverMaxMs  = [double]$lastState.orderer_stall_ms
        senderStalls   = $senderStalls
    }
    if ($null -ne $lastState.orderer_stalls) {
        Add-Check "picture orderer" "PASS" `
            ("{0:F0} skipped sequence(s) at the receiver (longest wait {1:F0} ms), {2:F0} at the sender; a picture that is never produced is skipped, not frozen" -f
            [double]$lastState.orderer_stalls, [double]$lastState.orderer_stall_ms, $senderStalls) 0
    }

    # Receiver decode: a decoder that is merely behind is not a decoder that failed (L7). Both
    # counters are reported; `decode_errors` must stay 0 on a healthy link even when this PC cannot
    # keep up, and `decode_backlog_drops` explains the pictures that were skipped.
    if ($null -ne $lastState.decode_errors) {
        $decodeErrors = [double]$lastState.decode_errors
        $backlog = if ($null -ne $lastState.decode_backlog_drops) { [double]$lastState.decode_backlog_drops } else { 0.0 }
        $script:Numbers.decode = [ordered]@{
            errors        = $decodeErrors
            backlogDrops  = $backlog
            p50Ms         = $lastState.quality.decode_p50_ms
            p95Ms         = $lastState.quality.decode_p95_ms
            p99Ms         = $lastState.quality.decode_p99_ms
        }
        $ok = ($decodeErrors -eq 0)
        Add-Check "decoder failures" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("{0:F0} real decode failure(s); {1:F0} picture(s) skipped because every decoder was busy (backlog, not an error)" -f
            $decodeErrors, $backlog) $(if ($ok) { 0 } else { 5 })
    }

    # Receiver ring memory (L8): the timeline's retained pictures, sampled from the receiver's own
    # gauge. A 1080p BGRA picture is 8.29 MB, so the 32-picture cap is ~265 MB; an idle source holds
    # one. The gate is the documented cap plus one picture of slack.
    $timelineLines = @($recvLines | Where-Object { $null -ne $_.timeline_bytes -and $null -ne $_.timeline_frames })
    if ($timelineLines.Count -lt 10) {
        Unmeasured "receiver ring memory" "the harness reports no timeline gauge; rebuild link_soak"
    } else {
        $peakFrames = [double]($timelineLines | Measure-Object -Property timeline_frames -Maximum).Maximum
        $peakBytes = [double]($timelineLines | Measure-Object -Property timeline_bytes -Maximum).Maximum
        $lastMemory = $timelineLines[$timelineLines.Count - 1]
        # §14.12: the ring cap is adaptive, sized from the hand-off p95. Gate against the highest cap
        # the receiver published (+ the picture being shown); the ceiling of 33 is the fallback for a
        # harness that predates the field. The bytes are reported, not gated, because a 4K BGRA
        # picture is 33 MB and a 720p one is 3.7 MB.
        $caps = @($timelineLines | Where-Object { $null -ne $_.timeline_cap -and [double]$_.timeline_cap -gt 0 } |
            ForEach-Object { [double]$_.timeline_cap })
        $capMax = if ($caps.Count -gt 0) {
            [double]($caps | Measure-Object -Maximum).Maximum
        } else {
            33.0
        }
        $reason = if ($null -ne $lastMemory.timeline_cap_reason) { $lastMemory.timeline_cap_reason } else { "n/a" }
        $ok = ($peakFrames -le ($capMax + 1.0))
        $script:Numbers.timeline = [ordered]@{
            peakFrames   = $peakFrames
            peakMB       = [Math]::Round($peakBytes / 1MB, 1)
            nowFrames    = [double]$lastMemory.timeline_frames
            nowMB        = [Math]::Round([double]$lastMemory.timeline_bytes / 1MB, 1)
            capFrames    = $capMax
            capP95Ms     = [double]$lastMemory.timeline_cap_p95_ms
            capReason    = $reason
            limitFrames  = $capMax + 1.0
            # L1: the receiver end of the worst-case backlog, from its own socket.
            recvSocketKB = [Math]::Round([double]$lastMemory.socket_recv_bytes / 1024)
        }
        Add-Check "receiver ring memory" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("peak {0:F0} of {1:F0} pictures (cap {2:F0} + the picture shown; {3:F1} MB at {4}x{5} BGRA); now {6:F0} pictures / {7:F1} MB; cap reason: {8}" -f
            $peakFrames, ($capMax + 1.0), $capMax, [Math]::Round($peakBytes / 1MB, 1), $Width, $Height,
            [double]$lastMemory.timeline_frames, [Math]::Round([double]$lastMemory.timeline_bytes / 1MB, 1), $reason) `
            $(if ($ok) { 0 } else { 5 })
    }

    # Unexpected disconnects: the scheduled kill, the final stop, and the silent-drop phase are
    # expected; anything else means the link died on its own.
    $expectedWindows.Add(@{ Start = ($finalStopWall - 2000); End = ($finalStopWall + 20000) })
    $unexpected = 0
    $lastError = $null
    foreach ($line in @($recvLines | Where-Object { $_.event -eq "disconnected" })) {
        $w = [double]$line.wall_ms
        $expected = $false
        foreach ($window in $expectedWindows) {
            if ($w -ge $window.Start -and $w -le $window.End) { $expected = $true; break }
        }
        if (-not $expected -and $line.error) { $lastError = $line.error }
        if (-not $expected) { $unexpected += 1 }
    }
    $status = if ($unexpected -eq 0) { "PASS" } else { "FAIL" }
    $script:Numbers.unexpectedDisconnects = [ordered]@{
        unexpected = $unexpected
        lastError  = $lastError
    }
    Add-Check "no unexpected disconnect" $status ("{0} unexpected drop(s){1}" -f $unexpected,
        $(if ($lastError) { ": $lastError" } else { "" })) $(if ($status -eq "FAIL") { 5 } else { 0 })

    # Memory: slope after a 20 s warm-up. UNMEASURED (not passed) on a run too short to judge.
    $slope = Get-MemorySlope $memSamples
    if ($null -eq $slope) {
        Unmeasured "receiver memory" "run too short or too few samples (needs >= 2 min of 1 s samples)"
    } else {
        $firstMb = [double]$memSamples[0].mb
        $lastMb = [double]$memSamples[$memSamples.Count - 1].mb
        $maxMb = ($memSamples | Measure-Object -Property mb -Maximum).Maximum
        $ok = $slope -le $MaxMemorySlopeMbPerMin
        $script:Numbers.memory = [ordered]@{
            startMB        = [Math]::Round($firstMb, 3)
            endMB          = [Math]::Round($lastMb, 3)
            maxMB          = [Math]::Round([double]$maxMb, 3)
            slopeMBPerMin  = Round-Num $slope
            limitMBPerMin  = $MaxMemorySlopeMbPerMin
        }
        Add-Check "receiver memory" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("{0:F1} -> {1:F1} MB (max {2:F1}), slope {3} MB/min (limit {4})" -f
            $firstMb, $lastMb, $maxMb, (Format-Num $slope "{0:F2}"), $MaxMemorySlopeMbPerMin) $(if ($ok) { 0 } else { 4 })
    }

    # Audio reached the sink (C1). The denominator is the *summed connected span*: `audio_samples`
    # only advances inside a session, so the forced-kill/reconnect gap (and any time the receiver is
    # between sessions at the end of a run) must not count against it. Wall time since the first
    # connection is still printed so the exclusion is visible.
    $sessions = @(Get-ConnectedSessions $recvLines)
    if ($sessions.Count -eq 0) {
        Unmeasured "audio reached the sink" "no connected -> disconnected interval"
    } else {
        $audioSec = 0.0
        $delivered = 0.0
        foreach ($session in $sessions) {
            $audioSec += ($session.End - $session.Start) / 1000.0
            $delivered += [double]$session.Samples1 - [double]$session.Samples0
        }
        $wallSec = if ($null -ne $lastState) { ([double]$lastState.wall_ms - [double]$sessions[0].Start) / 1000.0 } else { $audioSec }
        $downSec = [Math]::Max(0.0, $wallSec - $audioSec)
        $expectedSamples = $audioSec * 48000.0 * 2.0
        $ratio = if ($expectedSamples -gt 0) { $delivered / $expectedSamples } else { 0.0 }
        $script:Numbers.audio = [ordered]@{
            ratio         = Round-Num $ratio 4
            connectedSec  = Round-Num $audioSec
            downSec       = Round-Num $downSec
            wallSec       = Round-Num $wallSec
            sessions      = $sessions.Count
            requiredRatio = $MinAudioRatio
            # L6: samples the playout line cut because the mixer could not hold them. Together with
            # `audio_chunks_dropped` this explains a gap; both must be 0 on a healthy run.
            samplesCut    = [double]$lastState.audio_samples_cut
            chunksDropped = [double]$lastState.audio_chunks_dropped
            # §14.14: the receive-side audio path, measured.
            chunksReceived = [double]$lastState.audio_chunks_received
            chunksPlayed   = [double]$lastState.audio_chunks_played
            lateChunks     = [double]$lastState.audio_late_chunks
            underruns      = [double]$lastState.audio_underruns
            silenceMs      = [double]$lastState.audio_silence_ms
        }
        # L6: a non-zero cut with a ratio that looks fine means audio was delivered to the sink and
        # then discarded by the mixer — the gap the ratio cannot see. Fail the run; it is a regression.
        $ok = ($ratio -ge $MinAudioRatio) -and (-not ($null -ne $lastState.audio_samples_cut -and [double]$lastState.audio_samples_cut -gt 0))
        Add-Check "audio reached the sink" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("{0:F3} x nominal PCM over {1} connected (corrected denominator; {2} down time excluded from {3} wall; {4} session(s); need >= {5:F3}); {6:F0} chunk(s) dropped / {7:F0} sample(s) cut before the mixer" -f `
            $ratio, (Format-Sec $audioSec), (Format-Sec $downSec), (Format-Sec $wallSec), $sessions.Count, $MinAudioRatio,
            [double]$lastState.audio_chunks_dropped, [double]$lastState.audio_samples_cut) `
            $(if ($ok) { 0 } else { 5 })
    }

    # §14.14: the audio jitter buffer and what it absorbed. The buffer depth (`audio_buffer_ms`) is
    # the number a 30-minute pair run plots for clock drift: the queue's span creeps when the two
    # machines' clocks disagree, and the 400 ms cap buys 2.2 h at 50 ppm.
    if ($null -ne $lastState.audio_underruns) {
        $bufferLines = @($recvLines | Where-Object { $null -ne $_.audio_buffer_ms })
        $depths = [double[]]@($bufferLines | ForEach-Object { [double]$_.audio_buffer_ms })
        $depthP95 = if ($depths.Count -gt 0) { [double](Get-Percentile $depths 0.95) } else { 0.0 }
        $underruns = [double]$lastState.audio_underruns
        $silence = [double]$lastState.audio_silence_ms
        $late = [double]$lastState.audio_late_chunks
        $hold = [double]$lastState.audio_hold_ms
        $jitter = [double]$lastState.audio_jitter_ms
        $latePlay = [double]$lastState.audio_late_play_ms
        $script:Numbers.audioBuffer = [ordered]@{
            depthP95Ms = [Math]::Round($depthP95, 1)
            depthMaxMs = if ($depths.Count -gt 0) { [double]($depths | Measure-Object -Maximum).Maximum } else { 0.0 }
            holdMs     = $hold
            jitterMs   = $jitter
            latePlayMs = $latePlay
            lateChunks = $late
            underruns  = $underruns
            silenceMs  = $silence
        }
        # A loopback link has one clock and no network jitter, so underruns there are scheduling
        # blips: a couple in ten minutes is tolerated, a burst is a regression. The pair run is where
        # the buffer earns its keep.
        $ok = ($underruns -le 2)
        Add-Check "audio buffer" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("depth p95 {0:F0} ms (max {1:F0}); hold {2:F0} ms of jitter p95 {3:F0} ms (the A/V offset the buffer adds); {4:F0} underrun(s), {5:F0} ms of silence; {6:F0} late chunk(s), newest sink call {7:F0} ms late; drift {8:F0} ppm (queue slope, one clock on loopback)" -f `
            [Math]::Round($depthP95, 1),
            $(if ($depths.Count -gt 0) { [double]($depths | Measure-Object -Maximum).Maximum } else { 0.0 }),
            $hold, $jitter, $underruns, $silence, $late, $latePlay, [double]$lastState.audio_drift_ppm) `
            $(if ($ok) { 0 } else { 5 })
    } else {
        Unmeasured "audio buffer" "the harness reports no audio buffer counters; rebuild link_soak"
    }

    # --- New Link-quality gates (AUDIT-LINK-FULL L11/L13) -------------------
    # Each sender process writes its own cumulative counters (a restart starts again at 0), so the
    # run totals are the sum of each file's final value and "at the end" is the last process's final.
    # A harness that predates a counter is not a failed run: its assertion is SKIPPED (field absent).
    $senderRunSeries = [System.Collections.Generic.List[object]]::new()
    foreach ($path in $senderStates) {
        $runLines = @(Read-JsonLines $path | Sort-Object { [double]$_.wall_ms })
        if ($runLines.Count -gt 0) { $senderRunSeries.Add($runLines) }
    }
    $hasSplit = $false
    $hasQualitySteps = $false
    $hasStallField = $false
    $skippedAllRuns = 0.0
    $inFlightTotal = 0.0
    $shedTotal = 0.0
    $shedUncongested = 0.0
    $shedCongested = 0.0
    $maxStallMs = $null
    $lastRunWithQuality = $null
    $lastRunWithEstimate = $null
    $hasPlaneCounters = $false
    $yuvPictures = 0.0
    $bgraPictures = 0.0
    $sentPictures = 0.0
    $offeredBytes = 0.0
    foreach ($runLines in $senderRunSeries) {
        $runShed = Get-FieldLast $runLines 'frames_encode_shed'
        $runStall = $null
        foreach ($line in $runLines) {
            $stall = Get-LineField $line 'write_stall_ms'
            if ($null -eq $stall) { continue }
            $hasStallField = $true
            if (Test-InWindows ([double]$line.wall_ms) $expectedWindows) { continue }
            if ($null -eq $runStall -or $stall -gt $runStall) { $runStall = $stall }
        }
        $runDown = Get-FieldLast $runLines 'quality_down_steps'
        if ($null -ne $runStall) {
            if ($null -eq $maxStallMs -or $runStall -gt $maxStallMs) { $maxStallMs = $runStall }
        }
        # A run was congested when the socket blocked a write for BLOCK_HARD_MS or the controller
        # actually stepped down. Either is the sender's own evidence that shedding was backpressure.
        $runCongested = (($null -ne $runStall -and $runStall -ge $MaxWriteStallMs) -or
            ($null -ne $runDown -and $runDown -gt 0))
        if ($null -ne $runShed) {
            $hasSplit = $true
            $shedTotal += $runShed
            if ($runShed -gt 0) {
                if ($runCongested) { $shedCongested += $runShed } else { $shedUncongested += $runShed }
            }
            $inFlight = Get-FieldLast $runLines 'frames_skipped_in_flight'
            if ($null -ne $inFlight) { $inFlightTotal += $inFlight }
        }
        $skippedFinal = Get-FieldLast $runLines 'frames_skipped'
        if ($null -ne $skippedFinal) { $skippedAllRuns += $skippedFinal }
        $runYuv = Get-FieldLast $runLines 'frames_from_gpu_yuv'
        $runBgra = Get-FieldLast $runLines 'frames_from_bgra'
        if ($null -ne $runYuv -or $null -ne $runBgra) { $hasPlaneCounters = $true }
        if ($null -ne $runYuv) { $yuvPictures += $runYuv }
        if ($null -ne $runBgra) { $bgraPictures += $runBgra }
        $runSent = Get-FieldLast $runLines 'frames_sent'
        if ($null -ne $runSent) { $sentPictures += $runSent }
        $runBytes = Get-FieldLast $runLines 'bytes_sent'
        if ($null -ne $runBytes) { $offeredBytes += $runBytes }
        if (Test-FieldPresent $runLines 'quality_down_steps') {
            $hasQualitySteps = $true
            $lastRunWithQuality = $runLines
        }
        if ((Test-FieldPresent $runLines 'estimate_kbps') -or (Test-FieldPresent $runLines 'wire_kbps')) {
            $lastRunWithEstimate = $runLines
        }
    }
    $qualityTarget = $null
    $qualityFloor = $null
    $qualityEffective = $null
    $qualityDown = $null
    $qualityUp = $null
    $qualityTransitions = $null
    $qualitySteps = $null
    $qualityEndWall = $null
    $lastDownWall = $null
    if ($null -ne $lastRunWithQuality) {
        $qualityTarget = Get-FieldLast $lastRunWithQuality 'quality_target'
        $qualityFloor = Get-FieldLast $lastRunWithQuality 'quality_floor'
        $qualityEffective = Get-FieldLast $lastRunWithQuality 'quality'
        $qualityDown = Get-FieldLast $lastRunWithQuality 'quality_down_steps'
        $qualityUp = Get-FieldLast $lastRunWithQuality 'quality_up_steps'
        $transitions = Get-QualityTransitions $lastRunWithQuality $QualityFlapWindowSec
        $qualityTransitions = $transitions.MaxWindow
        $qualitySteps = $transitions.MaxSteps
        $qualityEndWall = $transitions.EndWall
        $lastDownWall = $transitions.LastDownWall
    }
    $estimateKbps = $null
    $wireKbps = $null
    if ($null -ne $lastRunWithEstimate) {
        $estimateKbps = Get-FieldLast $lastRunWithEstimate 'estimate_kbps'
        $wireKbps = Get-FieldLast $lastRunWithEstimate 'wire_kbps'
    }

    # L13: `frames_encode_shed` is a picture that was already queued for an encode worker and was
    # displaced at the 2-picture JPEG cap; its sequence is answered empty, so it is a real gap. With
    # no sender congestion (no hard write stall and no down step) there is nothing to justify it.
    if (-not $hasSplit) {
        Add-Check "encode shed" "SKIPPED" "SKIPPED (field absent): this link_soak build reports no frames_encode_shed/frames_skipped_in_flight" 0
    } elseif ($shedTotal -le $MaxEncodeShedWhenUncongested) {
        Add-Check "encode shed" "PASS" ("0 picture(s) displaced at the 2-picture cap ({0:F0} in-flight skip(s), {1:F0} old frames_skipped over {2} sender run(s))" -f
            $inFlightTotal, $skippedAllRuns, $senderRunSeries.Count) 0
    } elseif ($shedUncongested -le 0) {
        Add-Check "encode shed" "PASS" ("{0:F0} picture(s) displaced while the sender was congested (max write stall {1}, {2:F0} down step(s)); the backpressure path, not a fault" -f
            $shedCongested, (Format-Num $maxStallMs "{0:F0} ms"), $(if ($null -ne $qualityDown) { $qualityDown } else { 0.0 })) 0
    } else {
        Add-Check "encode shed" "FAIL" ("{0:F0} already-queued picture(s) displaced at the 2-picture cap with no sender congestion (max write stall {1}, 0 down steps): their sequences were answered empty and the pictures never sent" -f
            $shedUncongested, (Format-Num $maxStallMs "{0:F0} ms")) 3
    }

    # L3 harness capability: `jpeg_source` (sender.rs) takes the YCbCr plane path when the frame has
    # `nv12_jfif` and its `nv12` length is the Link size (w*h*3/2 for 4:2:0, w*h*3 for 4:4:4); the
    # counter is `frames_from_gpu_yuv` even though the harness builds those planes on the CPU. The
    # BGRA path is the complement, `frames_from_bgra`. In BGRA mode the negative control must hold.
    if ($Codec -notmatch '^jpeg') {
        Add-Check "encode plane source" "N/A" ("the JPEG plane counters do not apply to '{0}'" -f $Codec) 0
    } elseif (-not $hasPlaneCounters) {
        Add-Check "encode plane source" "SKIPPED" "SKIPPED (field absent): this link_soak build reports no frames_from_gpu_yuv/frames_from_bgra" 0
    } else {
        $planeOk = if ($Nv12) { $yuvPictures -gt 0 -and $bgraPictures -eq 0 } else { $bgraPictures -gt 0 -and $yuvPictures -eq 0 }
        $planeDetail = ("{0:F0} picture(s) from the YCbCr planes, {1:F0} from BGRA; mode {2}" -f
            $yuvPictures, $bgraPictures, $(if ($Nv12) { "--nv12 (CPU JFIF NV12 planes)" } else { "BGRA (negative control)" }))
        Add-Check "encode plane source" $(if ($planeOk) { "PASS" } else { "FAIL" }) `
            ("{0}{1}" -f $planeDetail, $(if ($planeOk) { "" } else { "; the sender took the other path than the mode asked for" })) `
            $(if ($planeOk) { 0 } else { 3 })
    }

    # L11: the controller steps down after 2 congested seconds and only climbs after 10 clean ones.
    # A run that ended with a down step and no up step, with >= 12 s left after the last down, is a
    # link that never recovered; a run that ended too soon is not conclusive (SKIPPED, not a pass).
    if (-not $hasQualitySteps) {
        Add-Check "quality recovery" "SKIPPED" "SKIPPED (field absent): this link_soak build reports no quality_down_steps/quality_up_steps" 0
    } elseif ($null -eq $qualityDown -or $qualityDown -le 0) {
        Add-Check "quality recovery" "PASS" ("never backed off ({0:F0} down / {1:F0} up; effective {2} of target {3}, floor {4})" -f
            $qualityDown, $(if ($null -ne $qualityUp) { $qualityUp } else { 0.0 }),
            (Format-Num $qualityEffective "{0:F0}"), (Format-Num $qualityTarget "{0:F0}"), (Format-Num $qualityFloor "{0:F0}")) 0
    } elseif ($null -ne $qualityUp -and $qualityUp -gt 0) {
        Add-Check "quality recovery" "PASS" ("backed off {0:F0} step(s) and recovered {1:F0}; effective {2} of target {3} (floor {4})" -f
            $qualityDown, $qualityUp, (Format-Num $qualityEffective "{0:F0}"),
            (Format-Num $qualityTarget "{0:F0}"), (Format-Num $qualityFloor "{0:F0}")) 0
    } else {
        $sinceDown = if ($null -ne $lastDownWall -and $null -ne $qualityEndWall) { ($qualityEndWall - $lastDownWall) / 1000.0 } else { $null }
        if ($null -ne $sinceDown -and $sinceDown -ge $QualityRecoveryWindowSec) {
            Add-Check "quality recovery" "FAIL" ("quality went down {0:F0} step(s) and never came back up (0 up) with {1} after the last down; effective {2} of target {3} (floor {4})" -f
                $qualityDown, (Format-Sec $sinceDown), (Format-Num $qualityEffective "{0:F0}"),
                (Format-Num $qualityTarget "{0:F0}"), (Format-Num $qualityFloor "{0:F0}")) 3
        } else {
            Add-Check "quality recovery" "SKIPPED" ("down step(s) with no up step, but only {0} of run left after the last down (< {1} s hold); not conclusive" -f
                $(if ($null -ne $sinceDown) { Format-Sec $sinceDown } else { "n/a" }), $QualityRecoveryWindowSec) 0
        }
    }

    # Flapping is a change of direction, not a burst of steps. The controller needs 2 congested
    # seconds per down step and 11 clean seconds before the first up, then steps up 3 points a
    # second: one deep back-off + recovery is 1 reversal. More than 4 reversals in a 60 s window is a
    # third full cycle (hunting). Raw steps are printed alongside so a burst is still visible.
    if (-not $hasQualitySteps -or $null -eq $qualityTransitions) {
        Add-Check "quality flapping" "SKIPPED" "SKIPPED (field absent): this link_soak build reports no quality_down_steps/quality_up_steps" 0
    } elseif ($qualityTransitions -gt $MaxQualityTransitionsPerWindow) {
        Add-Check "quality flapping" "FAIL" ("{0:F0} down/up reversal(s) inside a {1:F0} s window (limit {2}; {3:F0} raw step(s) there): the controller is hunting instead of settling" -f
            $qualityTransitions, $QualityFlapWindowSec, $MaxQualityTransitionsPerWindow, $qualitySteps) 3
    } else {
        Add-Check "quality flapping" "PASS" ("at most {0:F0} down/up reversal(s) in any {1:F0} s window (limit {2}; {3:F0} raw step(s); a recovery burst counts once)" -f
            $qualityTransitions, $QualityFlapWindowSec, $MaxQualityTransitionsPerWindow, $qualitySteps) 0
    }

    # The socket's own congestion signal, `write_stall_ms` = the longest single record write in the
    # last window. 100 ms is BLOCK_HARD_MS: at 60 fps that is six frame periods, i.e. the path could
    # not take a frame's worth of bytes in time. Samples inside the scheduled outages are exempt.
    if (-not $hasStallField) {
        Add-Check "write stall" "SKIPPED" "SKIPPED (field absent): this link_soak build reports no write_stall_ms" 0
    } elseif ($null -eq $maxStallMs) {
        Add-Check "write stall" "SKIPPED" "field present, but every sample fell inside a scheduled outage window; no link-time stall to judge" 0
    } elseif ($maxStallMs -gt $MaxWriteStallMs) {
        Add-Check "write stall" "FAIL" ("longest single write blocked {0} ms (limit {1} = BLOCK_HARD_MS; the path could not take a frame's worth of bytes in time)" -f
            (Format-Num $maxStallMs "{0:F0}"), $MaxWriteStallMs) 5
    } else {
        Add-Check "write stall" "PASS" ("longest single write blocked {0} ms (limit {1})" -f
            (Format-Num $maxStallMs "{0:F0}"), $MaxWriteStallMs) 0
    }

    # L6: a sample the mixer cut is a gap the 0.99 audio ratio cannot see. 0 is the only healthy
    # value; the existing "audio reached the sink" check keeps its own (unchanged) version of this.
    $hasSamplesCut = ($null -ne $lastState -and $null -ne $lastState.audio_samples_cut)
    $samplesCut = if ($hasSamplesCut) { [double]$lastState.audio_samples_cut } else { $null }
    if (-not $hasSamplesCut) {
        Add-Check "audio samples cut" "SKIPPED" "SKIPPED (field absent): this link_soak receiver reports no audio_samples_cut" 0
    } elseif ($samplesCut -gt $MaxAudioSamplesCut) {
        Add-Check "audio samples cut" "FAIL" ("{0:F0} sample(s) cut by the mixer (limit {1}): a post-stall batch larger than the 60 ms it can hold, i.e. an audible gap" -f
            $samplesCut, $MaxAudioSamplesCut) 5
    } else {
        Add-Check "audio samples cut" "PASS" ("0 sample(s) cut by the mixer ({0:F0} chunk(s) dropped)" -f
            $(if ($null -ne $lastState.audio_chunks_dropped) { [double]$lastState.audio_chunks_dropped } else { 0.0 })) 0
    }

    # C10: a run that is supposed to be live at the end must not finish `recovering` (session up, no
    # picture handed over) or `stalled` (transport silent > STALL_AFTER = 1.5 s). The final stop kills
    # the sender on purpose, so the state is sampled before it, not from the post-stop lines.
    $preStopStates = @($recvLines | Where-Object {
            $null -ne $_.state -and [double]$_.wall_ms -le ($finalStopWall - 1000.0)
        })
    $endState = $null
    if ($preStopStates.Count -eq 0) {
        Add-Check "receiver end state" "SKIPPED" "SKIPPED (field absent): no state field before the scheduled stop" 0
    } else {
        $endState = [string]$preStopStates[$preStopStates.Count - 1].state
        $stateDetail = ("last state before the scheduled stop: '{0}' at t={1}" -f
            $endState, (Format-Sec (([double]$preStopStates[$preStopStates.Count - 1].wall_ms - $startWall) / 1000.0)))
        $badState = $endState -in @("recovering", "stalled")
        Add-Check "receiver end state" $(if ($badState) { "FAIL" } else { "PASS" }) `
            ("{0}{1}" -f $stateDetail, $(if ($badState) { "; the link did not reach live before the run ended" } else { "" })) `
            $(if ($badState) { 2 } else { 0 })
    }

    $script:Numbers.skips = [ordered]@{
        framesSkipped = $skippedAllRuns
        inFlight      = if ($hasSplit) { $inFlightTotal } else { $null }
        encodeShed    = if ($hasSplit) { $shedTotal } else { $null }
        shedUncongested = if ($hasSplit) { $shedUncongested } else { $null }
        senderCongested = if ($hasSplit) { $shedCongested -gt 0 } else { $null }
    }
    $script:Numbers.quality = [ordered]@{
        effective            = $qualityEffective
        target               = $qualityTarget
        floor                = $qualityFloor
        downSteps            = $qualityDown
        upSteps              = $qualityUp
        stepsPerWindow       = $qualitySteps
        transitionsPerWindow = $qualityTransitions
        windowSec            = $QualityFlapWindowSec
        maxTransitions       = $MaxQualityTransitionsPerWindow
    }
    $script:Numbers.socket = [ordered]@{
        estimateKbps    = $estimateKbps
        wireKbps        = $wireKbps
        writeStallMaxMs = $maxStallMs
        kernelSendKB    = if ($null -ne $lastQueue -and $null -ne $lastQueue.kernel_sndbuf_bytes) { [Math]::Round([double]$lastQueue.kernel_sndbuf_bytes / 1024) } else { $null }
        kernelRecvKB    = if ($null -ne $lastState -and $null -ne $lastState.socket_recv_bytes) { [Math]::Round([double]$lastState.socket_recv_bytes / 1024) } elseif ($null -ne $lastQueue -and $null -ne $lastQueue.kernel_rcvbuf_bytes) { [Math]::Round([double]$lastQueue.kernel_rcvbuf_bytes / 1024) } else { $null }
    }
    $script:Numbers.receiverEndState = $endState
    $bytesPerPicture = if ($sentPictures -gt 0) { $offeredBytes / $sentPictures } else { $null }
    $script:Numbers.encodePath = [ordered]@{
        nv12Mode            = [bool]$Nv12
        yuvPictures         = if ($hasPlaneCounters) { $yuvPictures } else { $null }
        bgraPictures        = if ($hasPlaneCounters) { $bgraPictures } else { $null }
        sentPictures        = $sentPictures
        offeredBytes        = if ($offeredBytes -gt 0) { $offeredBytes } else { $null }
        bytesPerSentPicture = Round-Num $bytesPerPicture 1
    }

    $script:Numbers.avProxyP95Ms = Round-Num $lastState.av_proxy_ms_p95
    Unmeasured "A/V offset (p95, +/-40 ms)" ("audio sink carries no timestamp; proxy (video pacer hold) p95 {0} ms" -f
        (Format-Num $(if ($null -ne $lastState.av_proxy_ms_p95) { $lastState.av_proxy_ms_p95 } else { $null }) "{0:F0}"))

    # The throttle phase table: join each 1 Hz receiver tick to the latest sender line by wall clock.
    # The receiver clock is the phase clock (it runs the proxy and receives the schedule).
    $throttleInfo = $null
    $throttleTable = @()
    if ($ThrottleKbps -gt 0) {
        $throttleEnd = $ThrottleAfterSec + $ThrottleForSec
        $senderSorted = @($senderLines | Sort-Object { [double]$_.wall_ms })
        $recvSorted = @($recvLines | Sort-Object { [double]$_.wall_ms })
        $allRows = [System.Collections.Generic.List[object]]::new()
        $sIdx = 0
        $prev = $null
        foreach ($r in $recvSorted) {
            if ($null -ne $r.event) { continue }
            $rw = [double]$r.wall_ms
            if ($senderSorted.Count -gt 0) {
                while ($sIdx + 1 -lt $senderSorted.Count -and [double]$senderSorted[$sIdx + 1].wall_ms -le $rw) {
                    $sIdx++
                }
                $s = $senderSorted[$sIdx]
            } else {
                $s = $null
            }
            $dt = if ($null -ne $prev) { ($rw - [double]$prev.wall_ms) / 1000.0 } else { 1.0 }
            $newPics = if ($null -ne $prev -and $null -ne $r.new_pictures) { [double]$r.new_pictures - [double]$prev.new_pictures } else { 0.0 }
            $polls = if ($null -ne $prev -and $null -ne $r.polls) { [double]$r.polls - [double]$prev.polls } else { 0.0 }
            $shown = if ($null -ne $prev -and $null -ne $r.frames_displayed) { [double]$r.frames_displayed - [double]$prev.frames_displayed } else { 0.0 }
            $t = [double]$r.t_ms / 1000.0
            $phase = if ($t -lt $ThrottleAfterSec) { "unlimited" } elseif ($t -lt $throttleEnd) { "throttle" } else { "release" }
            $allRows.Add([pscustomobject]@{
                    t        = Round-Num $t 1
                    phase    = $phase
                    quality  = if ($null -ne $s) { [double]$s.quality } else { $null }
                    down     = if ($null -ne $s) { [double]$s.quality_down_steps } else { $null }
                    up       = if ($null -ne $s) { [double]$s.quality_up_steps } else { $null }
                    estimate = if ($null -ne $s) { [double]$s.estimate_kbps } else { $null }
                    wire     = if ($null -ne $s) { [double]$s.wire_kbps } else { $null }
                    stall    = if ($null -ne $s) { [double]$s.write_stall_ms } else { $null }
                    recvFps  = if ($dt -gt 0) { Round-Num ($shown / $dt) 1 } else { 0.0 }
                    newPct   = if ($polls -gt 0) { Round-Num (100.0 * $newPics / $polls) 1 } else { 0.0 }
                })
            $prev = $r
        }
        $from = [Math]::Max(0.0, $ThrottleAfterSec - 5.0)
        $to = $throttleEnd + 60.0
        $throttleTable = @($allRows | Where-Object { $_.t -ge $from -and $_.t -le $to })
        $throttleInfo = [ordered]@{
            kbps       = $ThrottleKbps
            afterSec   = Round-Num $ThrottleAfterSec 1
            forSec     = Round-Num $ThrottleForSec 1
            releaseSec = Round-Num $throttleEnd 1
            allAnimated = $true
            series     = $throttleTable
        }
    }
    $script:Numbers.throttle = $throttleInfo

    # --- Report --------------------------------------------------------------
    $verdict = if ($script:Fail -eq 0) { "PASS" } else { "FAIL" }
    Add-Report ""
    Add-Report "--- Ferrous Link loopback soak ---"
    Add-Report ("date:        {0}" -f (Get-Date -Format "yyyy-MM-dd HH:mm:ss"))
    Add-Report ("binary:      {0}" -f $ExePath)
    Add-Report ("run:         {0}  {1}x{2}@{3}  codec {4}  {5}" -f (Format-Sec $totalSec), $Width, $Height,
        $Fps, $Codec, $(if ($Pin) { "PIN" } else { "open link" }))
    Add-Report ("kill at:     t={0:F1} s; receiver samples: {1}; memory samples: {2}" -f
        $KillAtSec, $recvLines.Count, $memSamples.Count)
    if ($ThrottleKbps -gt 0) {
        Add-Report ("throttle:    {0} kbps after {1:F1} s for {2:F1} s, released at {3:F1} s (receiver clock); all-animated so new-picture % is the product signal" -f
            $ThrottleKbps, $ThrottleAfterSec, $ThrottleForSec, $throttleEnd)
    }
    Add-Report ("last state:  {0}" -f $(if ($lastState.stats_line) { $lastState.stats_line } else { "n/a" }))
    Add-Report ("last quality:{0}" -f $(if ($lastState.quality) { " " + ($lastState.quality | ConvertTo-Json -Compress) } else { " n/a" }))
    # The sender-side numbers, one compact line each (the same style as `last state`/`last quality`).
    # A harness that does not publish a counter says so here and the matching check is SKIPPED.
    $skipsText = if ($hasSplit) {
        "{0:F0} encode-shed + {1:F0} in-flight = {2:F0} skipped ({3:F0} old frames_skipped; sender congested: {4})" -f
            $shedTotal, $inFlightTotal, ($shedTotal + $inFlightTotal), $skippedAllRuns,
            $(if ($shedCongested -gt 0) { "yes" } else { "no" })
    } else {
        "SKIPPED (field absent): split not published; {0:F0} old frames_skipped" -f $skippedAllRuns
    }
    Add-Report ("skips:       {0}" -f $skipsText)
    $qualityText = if ($hasQualitySteps) {
        "effective {0} of target {1} (floor {2}); {3:F0} down / {4:F0} up step(s); busiest {5:F0} s: {6:F0} reversal(s) ({7:F0} step(s))" -f
            (Format-Num $qualityEffective "{0:F0}"), (Format-Num $qualityTarget "{0:F0}"), (Format-Num $qualityFloor "{0:F0}"),
            $qualityDown, $qualityUp, $QualityFlapWindowSec, $qualityTransitions, $qualitySteps
    } else {
        "SKIPPED (field absent): target/floor/steps not published; effective {0}" -f (Format-Num $qualityEffective "{0:F0}")
    }
    Add-Report ("quality:     {0}" -f $qualityText)
    $socketParts = @()
    if ($null -ne $estimateKbps) { $socketParts += ("estimate {0:F0} kbps" -f $estimateKbps) }
    if ($null -ne $wireKbps) { $socketParts += ("wire {0:F0} kbps" -f $wireKbps) }
    if ($null -ne $maxStallMs) { $socketParts += ("max write stall {0:F0} ms" -f $maxStallMs) }
    if ($socketParts.Count -eq 0) { $socketParts += "SKIPPED (field absent)" }
    Add-Report ("socket:      {0}" -f ($socketParts -join ", "))
    $appQueueKB = if ($null -ne $lastQueue -and $null -ne $lastQueue.queue_bytes) { [double]$lastQueue.queue_bytes / 1024 } else { $null }
    $senderSndKB = if ($null -ne $lastQueue -and $null -ne $lastQueue.kernel_sndbuf_bytes) { [double]$lastQueue.kernel_sndbuf_bytes / 1024 } else { $null }
    $recvRcvKB = if ($null -ne $lastState -and $null -ne $lastState.socket_recv_bytes) { [double]$lastState.socket_recv_bytes / 1024 } elseif ($null -ne $lastQueue -and $null -ne $lastQueue.kernel_rcvbuf_bytes) { [double]$lastQueue.kernel_rcvbuf_bytes / 1024 } else { $null }
    $backlogText = if ($null -ne $appQueueKB -and $null -ne $senderSndKB -and $null -ne $recvRcvKB) {
        "{0:F0} KB app queue + {1:F0} KB kernel send + {2:F0} KB kernel receive = {3:F0} KB worst case" -f
            $appQueueKB, $senderSndKB, $recvRcvKB, ($appQueueKB + $senderSndKB + $recvRcvKB)
    } else {
        "n/a (queue/kernel gauges absent)"
    }
    Add-Report ("backlog:     {0}" -f $backlogText)
    $encodeText = if ($hasPlaneCounters) {
        "{0:F0} picture(s) from the YCbCr planes, {1:F0} from BGRA ({2}); {3} offered bytes per sent picture (audio/framing included)" -f
            $yuvPictures, $bgraPictures, $(if ($Nv12) { "--nv12" } else { "BGRA" }),
            (Format-Num $bytesPerPicture "{0:F0}")
    } else {
        "SKIPPED (field absent): this link_soak build reports no frames_from_gpu_yuv/frames_from_bgra"
    }
    Add-Report ("encode:      {0}" -f $encodeText)
    if ($null -ne $throttleInfo) {
        Add-Report ""
        Add-Report "throttle phase table (1 Hz, receiver clock; d/u = cumulative controller steps):"
        Add-Report "  t(s)  phase      q  d/u    est kbps  wire kbps  stall ms  recv fps  new%"
        foreach ($row in $throttleTable) {
            Add-Report ("  {0,5:F1}  {1,-9}  {2,2}  {3,2}/{4,2}  {5,6}  {6,6}  {7,5}  {8,6:F1}  {9,5:F1}" -f
                $row.t, $row.phase,
                (Format-Num $row.quality "{0:F0}"), (Format-Num $row.down "{0:F0}"), (Format-Num $row.up "{0:F0}"),
                (Format-Num $row.estimate "{0:F0}"), (Format-Num $row.wire "{0:F0}"), (Format-Num $row.stall "{0:F0}"),
                $row.recvFps, $row.newPct)
        }
    }
    Add-Report ""
    foreach ($check in $script:Checks) { Add-Report $check.Line }
    Add-Report ""
    Add-Report ("RESULT={0}" -f $verdict)
    if ($script:Fail -ne 0) {
        Add-Report ("exit code: {0}" -f $script:Fail)
    }
    Add-Report ("artifacts:  {0}" -f $WorkDir)
    Add-Report ("json:       {0}" -f $resultPath)

    $script:Report | Set-Content -LiteralPath $reportPath -Encoding utf8
    Write-ResultJson $resultPath $verdict $script:Fail
    Write-Host ""
    Write-Host ("Report: {0}" -f $reportPath)
    Write-Host ("Result: {0}" -f $resultPath)

    # Raw per-second series are evidence; keep them on a failure, and on -Keep.
    if ($verdict -eq "PASS" -and -not $Keep) {
        foreach ($path in @($recvState) + @($senderStates) + @($logFiles)) {
            if (Test-Path -LiteralPath $path) {
                Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
            }
        }
        Write-Host "(raw state files removed; pass -Keep to keep them)"
    }
} catch {
    Add-Report ""
    Add-Report ("RESULT=FAIL (internal error: {0})" -f $_.Exception.Message)
    $script:Fail = 7
    $script:Report | Set-Content -LiteralPath $reportPath -Encoding utf8 -ErrorAction SilentlyContinue
    Write-ResultJson $resultPath "FAIL" 7
} finally {
    foreach ($process in @($script:Sender, $script:Receiver)) {
        if ($null -ne $process) {
            if (-not (Test-Exited $process)) {
                Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
                try { [void]$process.WaitForExit(5000) } catch { }
            }
            Save-ChildOutput $process
        }
    }
}

exit $script:Fail
