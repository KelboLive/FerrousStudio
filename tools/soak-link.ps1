# Ferrous Link loopback soak.
#
# Runs the real Link sender and the real Link receiver as two processes on this machine and
# enforces the reliability/cost criteria the two Link audits ask for
# (docs/wip/link-protocol/AUDIT.md, docs/wip/link-reliability/AUDIT.md):
#
#   - the receiver connects, and a forced sender exit clears `connected` within 5 s
#   - the restarted sender is reconnected within 3 s of it listening, and a new picture arrives
#   - the last picture never outlives the connection (the T1 assertion: `latest_frame()` must
#     return None while disconnected, past a 500 ms grace)
#   - a static scene costs ~1 encode/s and an animated one ~fps/s (receiver decoded-picture rate;
#     for the FFmpeg Hardware path also the sender's `frames_static_skipped`)
#   - picture latency stays bounded (the enforced proxy for a bounded send queue)
#   - the receiver's working set does not grow monotonically (least-squares slope)
#   - no disconnect other than the scheduled one
#
# The harness itself is crates/ferrous-link/examples/link_soak.rs. It writes one JSON object per
# second (plus one per connection transition) to a state file; this script reads those files and
# never parses stdout.
#
# Not measured, by construction (see docs/wip/link-soak/REPORT.md):
#   - the true A/V offset: the receiver's audio sink gets PCM with no timestamp and no presentation
#     instant, so the example reports only the pacer hold as a labelled proxy and this script prints
#     the criterion as UNMEASURED instead of passing it;
#   - per-client queue depth in bytes: `SenderStats` does not expose it, so boundedness is enforced
#     through "no budget-cut disconnect" plus the latency bound.
#
# It never reads or writes a Ferrous profile: both processes are told where to write their state
# and log files, and nothing else. The default work folder is a fresh one under %TEMP%.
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

    # Keep the per-second JSONL and the process logs after a passing run. A failing run always
    # keeps them as evidence. report.txt is always kept.
    [switch]$Keep,

    # jpeg85, jpeg95, jpeg85-444, lossless, or a hardware encoder: x264:<kbps>, nvenc:<kbps>,
    # hevc:<kbps>, av1:<kbps>. Hardware needs ffmpeg reachable by the engine's locator.
    [string]$Codec = "jpeg85",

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

    # Pass criteria. Defaults are the numbers in the task; the report prints them with the result.
    [ValidateRange(0.5, 60)][double]$MaxDisconnectSec = 5.0,
    [ValidateRange(0.5, 60)][double]$MaxReconnectSec = 3.0,
    [ValidateRange(0.5, 60)][double]$MaxReconnectPictureSec = 5.0,
    [ValidateRange(0.5, 60)][double]$MaxStaticEncodesPerSec = 2.0,
    [ValidateRange(0.0, 1.0)][double]$MinAnimatedFpsRatio = 0.5,
    [ValidateRange(1, 5000)][int]$MaxLatencyP95Ms = 250,
    [ValidateRange(1, 20000)][int]$MaxLatencyMs = 500,
    [ValidateRange(0.1, 200)][double]$MaxMemorySlopeMbPerMin = 3.0,
    [ValidateRange(1, 600)][int]$ConnectTimeoutSec = 20
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Checks = [System.Collections.Generic.List[object]]::new()
$script:Report = [System.Collections.Generic.List[string]]::new()
$script:Fail = 0
$script:Receiver = $null
$script:Sender = $null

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

function Quote-Arg([string]$Value) {
    if ($Value -match '[\s"]') {
        return '"' + ($Value -replace '"', '\"') + '"'
    }
    return $Value
}

function Format-Sec([double]$Seconds) {
    return ("{0:F2} s" -f $Seconds)
}

function Format-Num($Value, [string]$Format = "{0:F2}") {
    if ($null -eq $Value) { return "n/a" }
    return ($Format -f [double]$Value)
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
    $argumentLine = ($Arguments | ForEach-Object { Quote-Arg $_ }) -join " "
    return Start-Process -FilePath $FilePath -ArgumentList $argumentLine -PassThru `
        -WorkingDirectory $RepoRoot -RedirectStandardOutput $OutPath -RedirectStandardError $ErrPath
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
        $seconds += $dt
        $frames += $delta
    }
    if ($rates.Count -eq 0) {
        return [pscustomobject]@{ Samples = 0; Mean = $null; Max = $null; P95 = $null }
    }
    return [pscustomobject]@{
        Samples = $rates.Count
        Mean    = $frames / $seconds
        Max     = ($rates | Measure-Object -Maximum).Maximum
        P95     = (Get-Percentile $rates.ToArray() 0.95)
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

$receiverArgs = @("--role", "receiver", "--target", "127.0.0.1:$Port",
    "--seconds", ($totalSec + 3.0).ToString($inv),
    "--state", $recvState, "--display-fps", "60")
if ($Pin) { $receiverArgs += @("--pin", $Pin) }

function Get-SenderArgs([string]$StatePath) {
    $list = @("--role", "sender", "--port", "$Port", "--seconds", "0",
        "--state", $StatePath, "--codec", $Codec,
        "--width", "$Width", "--height", "$Height", "--fps", "$Fps")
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

            $drop = Get-EventAfter $recvState $killWall "disconnected" ($MaxDisconnectSec + 2.0)
            if ($null -eq $drop) {
                Add-Check "disconnect clears" "FAIL" ("connected did not clear within {0} of the forced exit" -f
                    (Format-Sec $MaxDisconnectSec)) 2
            } else {
                $cleared = ([double]$drop.wall_ms - $killWall) / 1000.0
                $status = if ($cleared -le $MaxDisconnectSec) { "PASS" } else { "FAIL" }
                Add-Check "disconnect clears" $status ("cleared after {0} (limit {1})" -f
                    (Format-Sec $cleared), (Format-Sec $MaxDisconnectSec)) $(if ($status -eq "FAIL") { 2 } else { 0 })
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
    if (-not (Test-Exited $script:Receiver)) {
        # The receiver's own --seconds ends it a moment after the last sender is gone (so it
        # writes a summary); a forced stop only happens if that fails.
        [void]$script:Receiver.WaitForExit(10000)
        if (-not (Test-Exited $script:Receiver)) {
            Stop-Process -Id $script:Receiver.Id -Force -ErrorAction SilentlyContinue
            [void]$script:Receiver.WaitForExit(5000)
        }
    }

    $recvLines = @(Read-JsonLines $recvState)
    $senderLines = [System.Collections.Generic.List[object]]::new()
    foreach ($path in $senderStates) {
        foreach ($line in @(Read-JsonLines $path)) { $senderLines.Add($line) }
    }
    $senderLines = @($senderLines | Sort-Object { [double]$_.wall_ms })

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
        $status = if ($stale -eq 0) { "PASS" } else { "FAIL" }
        Add-Check "stale frame after disconnect" $status ("{0:F0} poll(s) returned a picture while disconnected" -f $stale) `
            $(if ($status -eq "FAIL") { 2 } else { 0 })
    }

    # Static and animated encode rate, from the receiver's decoded-picture counter (REPEATs never
    # reach a decoder, so this is real encodes, not the sender's frame cadence).
    $static = Get-ReceiverPhaseRates $senderLines $recvLines "static"
    $animated = Get-ReceiverPhaseRates $senderLines $recvLines "animated"
    if ($static.Samples -lt 5) {
        Unmeasured "static encode rate" ("only {0} static window(s) measured; run at least 2 minutes" -f $static.Samples)
    } else {
        $status = if ($static.Mean -le $MaxStaticEncodesPerSec) { "PASS" } else { "FAIL" }
        Add-Check "static encode rate" $status ("mean {0}/s, max {1}/s, p95 {2}/s over {3} windows (limit {4}/s)" -f
            (Format-Num $static.Mean), (Format-Num $static.Max), (Format-Num $static.P95),
            $static.Samples, (Format-Num $MaxStaticEncodesPerSec)) $(if ($status -eq "FAIL") { 3 } else { 0 })
    }
    $animatedFloor = $Fps * $MinAnimatedFpsRatio
    if ($animated.Samples -lt 5) {
        Unmeasured "animated encode rate" ("only {0} animated window(s) measured; the harness cannot be validated" -f $animated.Samples)
    } else {
        $status = if ($animated.Mean -ge $animatedFloor) { "PASS" } else { "FAIL" }
        Add-Check "animated encode rate" $status ("mean {0}/s (floor {1}/s): the motion phase is real" -f
            (Format-Num $animated.Mean), (Format-Num $animatedFloor)) $(if ($status -eq "FAIL") { 3 } else { 0 })
    }

    # The FFmpeg Hardware path is the one that has `frames_static_skipped`; JPEG/Lossless use REPEAT.
    if ($Codec -match '^(x264|nvenc|h264|hevc|av1)') {
        $skipped = Get-SenderPhaseRates $senderLines "static" "frames_static_skipped"
        if ($skipped.Samples -lt 3) {
            Unmeasured "sender static skips" "no static sender windows; is this the FFmpeg Hardware path?"
        } else {
            $floor = $Fps * 0.5
            $status = if ($skipped.Mean -ge $floor) { "PASS" } else { "FAIL" }
            Add-Check "sender static skips" $status ("mean {0}/s skipped (floor {1}/s of {2} fps)" -f
                (Format-Num $skipped.Mean), (Format-Num $floor), $Fps) $(if ($status -eq "FAIL") { 3 } else { 0 })
        }
    } else {
        Add-Check "sender static skips" "N/A" "JPEG/Lossless use REPEAT; the receiver decode rate is the metric" 0
    }

    # Picture latency: the enforced proxy for a bounded send/receive queue. Zero values are "no
    # sample yet", and the first 3 s after every connect are the pacer settling.
    $firstConnectWall = [double]$startWall
    $connectEvents = @($recvLines | Where-Object { $_.event -eq "connected" })
    if ($connectEvents.Count -gt 0) { $firstConnectWall = [double]$connectEvents[0].wall_ms }
    $latencies = @()
    foreach ($line in $connectedLines) {
        $w = [double]$line.wall_ms
        if (($w - $firstConnectWall) -lt 3000) { continue }
        $settling = $false
        foreach ($ev in $connectEvents) {
            $ew = [double]$ev.wall_ms
            if ($w -ge $ew -and ($w - $ew) -lt 3000) { $settling = $true; break }
        }
        if ($settling) { continue }
        $latencies += [double]$line.latency_ms
    }
    if ($latencies.Count -lt 10) {
        Unmeasured "picture latency" "fewer than 10 connected samples"
    } else {
        $p95 = Get-Percentile $latencies 0.95
        $max = ($latencies | Measure-Object -Maximum).Maximum
        $ok = ($p95 -le $MaxLatencyP95Ms) -and ($max -le $MaxLatencyMs)
        Add-Check "picture latency bounded" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("p50 {0} ms, p95 {1} ms, max {2} ms (limits p95 {3}, max {4})" -f
            (Format-Num (Get-Percentile $latencies 0.5) "{0:F0}"), (Format-Num $p95 "{0:F0}"),
            (Format-Num $max "{0:F0}"), $MaxLatencyP95Ms, $MaxLatencyMs) $(if ($ok) { 0 } else { 5 })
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
        Add-Check "receiver memory" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("{0:F1} -> {1:F1} MB (max {2:F1}), slope {3} MB/min (limit {4})" -f
            $firstMb, $lastMb, $maxMb, (Format-Num $slope "{0:F2}"), $MaxMemorySlopeMbPerMin) $(if ($ok) { 0 } else { 4 })
    }

    # Audio reached the sink. Not one of the task's criteria, but the A/V proxy and the audio
    # delay line are only meaningful if audio actually flowed; a low ratio is a finding.
    $audioFirst = @($recvLines | Where-Object { $_.event -eq "connected" } | Select-Object -First 1)
    if ($audioFirst.Count -eq 0) {
        Unmeasured "audio reached the sink" "no connected event"
    } else {
        $a0 = [double]$audioFirst[0].audio_samples
        $a1 = [double]$lastState.audio_samples
        $spanSec = ([double]$lastState.wall_ms - [double]$audioFirst[0].wall_ms) / 1000.0
        $expectedSamples = $spanSec * 48000.0 * 2.0
        $ratio = if ($expectedSamples -gt 0) { ($a1 - $a0) / $expectedSamples } else { 0.0 }
        $ok = $ratio -ge 0.3
        Add-Check "audio reached the sink" $(if ($ok) { "PASS" } else { "FAIL" }) `
            ("{0:F2} x nominal PCM over {1} (need >= 0.3)" -f $ratio, (Format-Sec $spanSec)) $(if ($ok) { 0 } else { 5 })
    }

    Unmeasured "A/V offset (p95, +/-40 ms)" ("audio sink carries no timestamp; proxy (video pacer hold) p95 {0} ms" -f
        (Format-Num $(if ($null -ne $lastState.av_proxy_ms_p95) { $lastState.av_proxy_ms_p95 } else { $null }) "{0:F0}"))
    Unmeasured "send-queue depth (bytes)" "SenderStats has no queue-depth counter; enforced via latency bound + no budget-cut disconnect"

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
    Add-Report ("last state:  {0}" -f $(if ($lastState.stats_line) { $lastState.stats_line } else { "n/a" }))
    Add-Report ("last quality:{0}" -f $(if ($lastState.quality) { " " + ($lastState.quality | ConvertTo-Json -Compress) } else { " n/a" }))
    Add-Report ""
    foreach ($check in $script:Checks) { Add-Report $check.Line }
    Add-Report ""
    Add-Report ("RESULT={0}" -f $verdict)
    if ($script:Fail -ne 0) {
        Add-Report ("exit code: {0}" -f $script:Fail)
    }
    Add-Report ("artifacts:  {0}" -f $WorkDir)

    $script:Report | Set-Content -LiteralPath $reportPath -Encoding utf8
    Write-Host ""
    Write-Host ("Report: {0}" -f $reportPath)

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
} finally {
    foreach ($process in @($script:Sender, $script:Receiver)) {
        if ($null -ne $process) {
            if (-not (Test-Exited $process)) {
                Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
                try { [void]$process.WaitForExit(5000) } catch { }
            }
        }
    }
}

exit $script:Fail
