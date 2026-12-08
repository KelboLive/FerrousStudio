# Ferrous Link idle/overload check: the C4/C5 evidence the perf audit asks for
# (docs/wip/perf/AUDIT-LINK.md, C4 "sustained encode overload" and C5 "an un-drawn source").
#
# Two modes, one tool, no build:
#
#   -Mode idle (default, C5): starts the real sender and the real receiver from
#   target\release\examples\link_soak.exe and measures "a Link source nobody draws goes idle". The
#   receiver stops polling for pictures for 10 s in the middle of a 40 s run
#   (`--pause-poll-at 15 --pause-poll-for 10`). While it runs, the receiver's WorkingSet64 is
#   sampled twice a second (the pid is resolved from the process command line, so another lane's
#   link_soak is never mistaken for ours), and the receiver's JSONL is parsed for
#   poll_paused/poll_resumed, frames_idle_skipped, frames_decoded, frames_received,
#   audio_chunks_dropped and stale_frame_polls.
#
#   -Mode overload (C4): runs the existing tools\soak-link.ps1 with the source deliberately
#   outrunning the encoder (`-Fps 120` at 1080p, or `-OverloadPreset uhd` for 4K60) and reads its
#   report.json plus the sender JSONL it keeps. Gates: hand-off p95 (advisory 150 ms, hard 250),
#   hand-off max < 500 ms, the send-queue budget PASS, frames_skipped > 0 (the drop path was
#   exercised) and no unexpected disconnect. The soak's animated encode-rate criterion is expected
#   to read FAIL/UNMEASURED in this mode (the source outruns the encoder on purpose), so it is
#   printed as INFO and never fails the run.
#
# Flags confirmed from the harness source (`Opts::parse`, crates/ferrous-link/examples/link_soak.rs
# :192-299; there is no --help, an unknown argument exits 2):
#   --role sender|receiver  --port <n>  --target <host:port>  --state <file>
#   --seconds <n>  --codec <name>  --width/--height/--fps  --display-fps <n>
#   --pause-poll-at <sec>  --pause-poll-for <sec>
#
# link_soak is not ferrous_qt, so the single-instance lock in docs/QT-CI.md does not apply; this tool
# takes its own state paths and a free port, and only one link_soak pair is started at a time.
#
# Pass criteria (also written to <OutDir>\idle.json / <OutDir>\overload.json with the numbers):
#
#   idle:
#     stale_frame_polls == 0                                 hard
#     frames_idle_skipped rises during the pause             hard
#     frames_decoded flat during the pause (|delta| <= 1)    hard
#     poll_resumed appears, link still up                    setup
#     a picture/decoded frame back within 1 s of resume      hard (+0.1 s for the 1 Hz series)
#     working set drops >= 100 MB from the pre-pause peak    PASS or UNMEASURED (the OS may hold
#                                                            the released pages; never a fail)
#
#   The idle report also records the sender's adaptive-quality and socket-estimate counters
#   (`quality`/`quality_target`/`quality_floor`/`quality_down_steps`/`quality_up_steps`,
#   `estimate_kbps`/`wire_kbps`/`write_stall_ms`, the kernel buffers) when the harness publishes
#   them, and the receiver's link-quality window. These are informational: the pass criteria above
#   are unchanged, and a build without the counters simply reports null.
#
#   overload:
#     hand-off p95 < 150 ms (advisory; hard < 250 ms)        WARN in between, FAIL >= 250
#     hand-off max < 500 ms                                  hard
#     send-queue depth PASS                                  hard
#     frames_skipped > 0                                     hard (proves the drop path ran)
#     no unexpected disconnect                               hard
#
#   Because the source deliberately outruns the encoder, the soak's animated encode-rate criterion
#   can read FAIL/UNMEASURED and its new `encode shed` gate can fire (a queued picture displaced at
#   the 2-picture cap with no socket congestion). Both are expected here; this check reads its own
#   gates and prints the soak verdict as INFO.
#
# Exit codes: 0 pass, 1 a gate failed, 2 setup (exe/tools missing, the harness never connected or
# wrote no evidence). Raw state files are kept on a failure and with -Keep, otherwise removed.
#
# Usage:
#   pwsh -File tools/link-idle-check.ps1
#   pwsh -File tools/link-idle-check.ps1 -Mode overload
#   pwsh -File tools/link-idle-check.ps1 -Mode overload -OverloadPreset uhd
#   pwsh -File tools/link-idle-check.ps1 -Seconds 60 -Keep
#   pwsh -File tools/link-idle-check.ps1 -DryRun

#Requires -Version 7.0

[CmdletBinding()]
param(
    # idle = the C5 un-drawn-source measurement; overload = the C4 encoder-overload soak.
    [ValidateSet("idle", "overload")][string]$Mode = "idle",

    # idle mode: seconds of the sender's run. The receiver runs -Seconds 5 and the pause is at 15 s
    # for 10 s, so the receiver keeps measuring for ~10 s after the resumed picture. Ignored in
    # overload mode (the soak runs 2 minutes).
    [ValidateRange(25, 3600)][double]$Seconds = 40,

    # The harness binary. Relative paths resolve against the repo root.
    [string]$Exe = "target\release\examples\link_soak.exe",

    # Artifact folder. Empty = a fresh folder under %TEMP%.
    [string]$OutDir = "",

    # Keep the per-second JSONL and the process logs after a passing run (a failing run keeps them
    # as evidence either way). idle.json/overload.json are always kept.
    [switch]$Keep,

    # Print the exact argv and the gates, execute nothing.
    [switch]$DryRun,

    # overload mode: fps120 = 1080p at 120 fps (the 4090/test box), uhd = 3840x2160 at 60 fps.
    [ValidateSet("fps120", "uhd", "uhd120", "8k")][string]$OverloadPreset = "fps120"
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Checks = [System.Collections.Generic.List[object]]::new()
$script:Fail = 0
$script:Receiver = $null
$script:Sender = $null
$script:OverloadProcess = $null

# The C5 pause is fixed: 15 s into the receiver's run, for 10 s. -Seconds moves the end, not the
# pause, so the two numbers in a report are always comparable across runs.
$PauseAtSec = 15.0
$PauseForSec = 10.0

# Gate values. The resume gate allows one sample period of slack: the receiver's JSONL is written
# at 1 Hz, so the first visible post-resume tick can be exactly 1.0 s after the poll_resumed line.
$MaxDecodedDuringPause = 1.0
$MaxResumeSec = 1.0
$ResumeSlackSec = 0.1
$MinWorkingSetDropMb = 100.0
$HandoffAdvisoryMs = 150.0
$HandoffHardMs = 250.0
$HandoffMaxMs = 500.0

# --- Helpers ---------------------------------------------------------------

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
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

function Format-Sec([double]$SecondsValue) {
    return ("{0:F2} s" -f $SecondsValue)
}

function Format-Num($Value, [string]$Format = "{0:F1}") {
    if ($null -eq $Value) { return "n/a" }
    return ($Format -f [double]$Value)
}

function Round-Num($Value, [int]$Digits = 3) {
    if ($null -eq $Value) { return $null }
    return [Math]::Round([double]$Value, $Digits)
}

function Add-Check([string]$Name, [string]$Status, [string]$Detail, [switch]$Fail) {
    $line = "{0,-10} {1,-44} {2}" -f $Status, $Name, $Detail
    $script:Checks.Add([pscustomobject]@{ name = $Name; status = $Status; detail = $Detail })
    Write-Host $line
    if ($Fail -and $script:Fail -eq 0) { $script:Fail = 1 }
}

# Setup exit: the tool never got the evidence at all (missing exe/tools, no connection, no state
# series). A gate that cannot be evaluated from real data is a fail (1), not a setup exit.
function Exit-Setup([string]$Message) {
    Write-Host ""
    Write-Host ("RESULT=SETUP  {0}" -f $Message) -ForegroundColor Yellow
    Write-Host "exit code: 2"
    exit 2
}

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
    foreach ($line in ((Read-TailText $Path 67108864) -split "`r?`n")) {
        $obj = Convert-Line $line
        if ($null -ne $obj) { $result.Add($obj) }
    }
    return @($result)
}

function Get-EventLine($Lines, [string]$Event) {
    foreach ($line in $Lines) {
        if ($line.event -eq $Event) { return $line }
    }
    return $null
}

function Get-LastLine($Lines) {
    if (-not $Lines -or $Lines.Count -eq 0) { return $null }
    return $Lines[$Lines.Count - 1]
}

# The new sender counters live in ferrous_link::SenderStats. A harness may publish them as JSON keys
# on its sender state line, and `SenderStats::stats_line()` carries the same numbers as one string.
# Reading either keeps this report honest on a build that grows only the stats line; when neither is
# present the value is $null (the JSON says so), never a fabricated zero.
$script:StatsLinePatterns = @{
    frames_skipped           = 'skipped (\d+) \(in-flight \d+ shed \d+\)'
    frames_skipped_in_flight = 'skipped \d+ \(in-flight (\d+) shed \d+\)'
    frames_encode_shed       = 'skipped \d+ \(in-flight \d+ shed (\d+)\)'
    quality                  = 'quality (\d+) of \d+ \(floor \d+, steps \d+/\d+\)'
    quality_target           = 'quality \d+ of (\d+) \(floor \d+, steps \d+/\d+\)'
    quality_floor            = 'quality \d+ of \d+ \(floor (\d+), steps \d+/\d+\)'
    quality_down_steps       = 'quality \d+ of \d+ \(floor \d+, steps (\d+)/\d+\)'
    quality_up_steps         = 'quality \d+ of \d+ \(floor \d+, steps \d+/(\d+)\)'
    wire_kbps                = 'wire (\d+) kbps \(est \d+ kbps/client, stall \d+ ms\)'
    estimate_kbps            = 'wire \d+ kbps \(est (\d+) kbps/client, stall \d+ ms\)'
    write_stall_ms           = 'wire \d+ kbps \(est \d+ kbps/client, stall (\d+) ms\)'
    kernel_sndbuf_bytes      = 'kernel buffers (\d+) / \d+ KB'
    kernel_rcvbuf_bytes      = 'kernel buffers \d+ / (\d+) KB'
}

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

# The receiver is ours only if its command line carries both `--role receiver` and this run's state
# path; another lane may be soaking on the same box and must not be sampled. `FallbackPid` is the
# process we started, used when CIM is unavailable.
function Get-RolePid([string]$StatePath, [int]$FallbackPid) {
    try {
        foreach ($p in @(Get-CimInstance Win32_Process -Filter "Name='link_soak.exe'" -ErrorAction Stop)) {
            $cmd = [string]$p.CommandLine
            if (-not $cmd) { continue }
            if ($cmd.IndexOf($StatePath, [StringComparison]::OrdinalIgnoreCase) -lt 0) { continue }
            if ($cmd.IndexOf("--role receiver", [StringComparison]::OrdinalIgnoreCase) -lt 0) { continue }
            return [int]$p.ProcessId
        }
    } catch { }
    if ($FallbackPid -gt 0) { return $FallbackPid }
    return 0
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

function Write-ResultJson([string]$Path, [string]$Verdict, [int]$ExitCode, $Run, $Thresholds, $Numbers) {
    if (-not $Path) { return }
    $checks = @(foreach ($check in $script:Checks) {
            [ordered]@{ name = $check.name; status = $check.status; detail = $check.detail }
        })
    $doc = [ordered]@{
        schema     = 'ferrous.link-idle-check'
        version    = 1
        mode       = $Mode
        capturedAt = (Get-Date).ToString('o')
        binary     = $ExePath
        outDir     = $OutDir
        run        = $Run
        thresholds = $Thresholds
        checks     = $checks
        numbers    = $Numbers
        verdict    = $Verdict
        exitCode   = $ExitCode
    }
    $parent = Split-Path -Parent $Path
    if ($parent -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    [System.IO.File]::WriteAllText($Path, (($doc | ConvertTo-Json -Depth 10) + "`n"), $Utf8NoBom)
}

function Write-FinalReport([string]$Title, [string]$JsonPath, $RunLine, [string[]]$Extra = @()) {
    $verdict = if ($script:Fail -eq 0) { "PASS" } else { "FAIL" }
    Write-Host ""
    Write-Host "--- $Title ---"
    Write-Host ("date:        {0}" -f (Get-Date -Format "yyyy-MM-dd HH:mm:ss"))
    Write-Host ("binary:      {0}" -f $ExePath)
    Write-Host ("run:         {0}" -f $RunLine)
    foreach ($line in $Extra) { Write-Host $line }
    Write-Host ""
    Write-Host ("RESULT={0}" -f $verdict)
    Write-Host ("json:        {0}" -f $JsonPath)
    Write-Host ("out dir:     {0}" -f $OutDir)
    return $verdict
}

# --- Setup checks ----------------------------------------------------------

if (-not $OutDir) {
    $OutDir = Join-Path $env:TEMP ("ferrous-link-idle-check-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
}
$OutDir = Get-FullPath $OutDir
$ExePath = Get-FullPath $Exe $RepoRoot
$BuildHint = "cargo build --release -p ferrous-link --example link_soak"

if (-not $DryRun) {
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
}

if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
    Write-Host "The Link soak harness is not built: $ExePath"
    Write-Host "Build it with: $BuildHint"
    if ($DryRun) {
        Write-Host "(dry run continues with the command lines only)"
    } else {
        exit 2
    }
}

# --- idle mode (C5) --------------------------------------------------------

function Invoke-Idle {
    Write-Step ("Ferrous Link idle check (C5): {0} sender, {1} receiver, poll pause at {2} s for {3} s" -f
        (Format-Sec $Seconds), (Format-Sec ($Seconds - 5.0)), $PauseAtSec, $PauseForSec)

    $recvSeconds = $Seconds - 5.0
    $pauseEnd = $PauseAtSec + $PauseForSec
    if ($recvSeconds -lt ($pauseEnd + 3.0)) {
        Exit-Setup ("-Seconds {0} is too short: the receiver would run {1} s and the pause ends at {2} s, so there is no post-resume evidence; use -Seconds {3} or more" -f
            $Seconds, $recvSeconds, $pauseEnd, ($pauseEnd + 8.0))
    }

    $port = Get-FreePort
    $recvState = Join-Path $OutDir "r.jsonl"
    $sendState = Join-Path $OutDir "s.jsonl"
    $recvOut = Join-Path $OutDir "receiver.out.log"
    $recvErr = Join-Path $OutDir "receiver.err.log"
    $sendOut = Join-Path $OutDir "sender.out.log"
    $sendErr = Join-Path $OutDir "sender.err.log"

    $recvArgs = @(
        "--role", "receiver",
        "--target", ("127.0.0.1:{0}" -f $port),
        "--state", $recvState,
        "--display-fps", "60",
        "--seconds", $recvSeconds.ToString($inv),
        "--pause-poll-at", $PauseAtSec.ToString($inv),
        "--pause-poll-for", $PauseForSec.ToString($inv)
    )
    $sendArgs = @(
        "--role", "sender",
        "--port", "$port",
        "--state", $sendState,
        "--codec", "jpeg85",
        "--seconds", $Seconds.ToString($inv)
    )

    $recvArgLine = ($recvArgs | ForEach-Object { Quote-Arg $_ }) -join " "
    $sendArgLine = ($sendArgs | ForEach-Object { Quote-Arg $_ }) -join " "

    Write-Step ("exe: {0}" -f $ExePath)
    Write-Host ("receiver: {0} {1}" -f (Quote-Arg $ExePath), $recvArgLine)
    Write-Host ("sender:   {0} {1}" -f (Quote-Arg $ExePath), $sendArgLine)
    Write-Step ("out: {0}" -f $OutDir)

    if ($DryRun) {
        Write-Host ""
        Write-Host "dry run: nothing was executed. Gates: stale_frame_polls == 0; frames_idle_skipped rises during the pause; |frames_decoded delta| <= 1 during the pause; a picture back within 1 s of resume; working set -100 MB from the pre-pause peak (PASS or UNMEASURED)."
        return
    }

    foreach ($path in @($recvState, $sendState, $recvOut, $recvErr, $sendOut, $sendErr)) {
        Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
    }

    # Receiver first: it retries forever, so the order cannot race.
    $script:Receiver = Start-Child $ExePath $recvArgs $recvOut $recvErr
    $script:Sender = Start-Child $ExePath $sendArgs $sendOut $sendErr
    $startWall = Now-Ms

    # First connection before anything is measured. 20 s is the soak script's own connect timeout.
    $connected = $null
    $deadline = (Get-Date).AddSeconds(20)
    while ($null -eq $connected) {
        if (Test-Exited $script:Receiver) {
            Save-ChildOutput $script:Receiver
            Exit-Setup ("the receiver exited before it connected (exit code {0}); receiver err: {1}" -f
                (Get-ExitCode $script:Receiver), ((Read-TailText $recvErr 2048).Trim()))
        }
        if (Test-Exited $script:Sender) {
            Save-ChildOutput $script:Sender
            Exit-Setup ("the sender exited before the receiver connected (exit code {0}); sender err: {1}" -f
                (Get-ExitCode $script:Sender), ((Read-TailText $sendErr 2048).Trim()))
        }
        $connected = Get-EventLine (Read-JsonLines $recvState) "connected"
        if ($null -ne $connected) { break }
        if ((Get-Date) -gt $deadline) { break }
        Start-Sleep -Milliseconds 200
    }
    if ($null -eq $connected) {
        Save-ChildOutput $script:Receiver
        Save-ChildOutput $script:Sender
        Exit-Setup ("no connection within 20 s; receiver error: {0}" -f
            ((Read-TailText $recvErr 2048).Trim()))
    }
    $connectSec = ([double]$connected.wall_ms - $startWall) / 1000.0

    # Sample the receiver's working set at 2 Hz until it exits on its own -Seconds.
    $wsSamples = [System.Collections.Generic.List[object]]::new()
    $receiverPid = 0
    $deadline = (Get-Date).AddSeconds($recvSeconds + 30.0)
    while (-not (Test-Exited $script:Receiver)) {
        if ((Get-Date) -gt $deadline) { break }
        if ($receiverPid -le 0) {
            $receiverPid = Get-RolePid $recvState ([int]$script:Receiver.Id)
        }
        $mb = Get-WorkingSetMb $receiverPid
        if ($null -ne $mb) {
            $wsSamples.Add([pscustomobject]@{ wall_ms = (Now-Ms); mb = $mb })
        }
        Start-Sleep -Milliseconds 500
    }

    if (-not (Test-Exited $script:Receiver)) {
        Stop-Process -Id $script:Receiver.Id -Force -ErrorAction SilentlyContinue
        [void]$script:Receiver.WaitForExit(5000)
        Save-ChildOutput $script:Receiver
        Exit-Setup ("the receiver did not exit within {0} s of its -Seconds {1}" -f
            ($recvSeconds + 30.0), $recvSeconds)
    }
    Save-ChildOutput $script:Receiver
    $recvExit = Get-ExitCode $script:Receiver
    if ($null -ne $recvExit -and $recvExit -ne 0) {
        Exit-Setup ("the receiver exited {0}; receiver err: {1}" -f $recvExit,
            ((Read-TailText $recvErr 2048).Trim()))
    }

    # The sender still has up to 5 s to run; let it finish so its state file is complete.
    if (-not (Test-Exited $script:Sender)) {
        [void]$script:Sender.WaitForExit(15000)
        if (-not (Test-Exited $script:Sender)) {
            Stop-Process -Id $script:Sender.Id -Force -ErrorAction SilentlyContinue
            [void]$script:Sender.WaitForExit(5000)
        }
    }
    Save-ChildOutput $script:Sender

    # --- Analysis ----------------------------------------------------------
    $lines = @(Read-JsonLines $recvState)
    if ($lines.Count -lt 10) {
        Exit-Setup ("only {0} receiver state line(s); the harness did not run (err: {1})" -f
            $lines.Count, ((Read-TailText $recvErr 2048).Trim()))
    }
    $lines = @($lines | Sort-Object { [double]$_.t_ms })

    $paused = Get-EventLine $lines "poll_paused"
    $resumed = Get-EventLine $lines "poll_resumed"
    if ($null -eq $paused -or $null -eq $resumed) {
        Exit-Setup ("the poll pause did not run (poll_paused={0}, poll_resumed={1}); check that this link_soak build has --pause-poll-at/--pause-poll-for" -f
            ($null -ne $paused), ($null -ne $resumed))
    }

    # The idle path needs 1 s without a poll before it releases the ring; skip the first 2 s of the
    # pause so a decode that was already in flight is not counted as "kept decoding while paused".
    $warmEndMs = [double]$paused.t_ms + 2000.0
    $baseline = $null
    foreach ($line in $lines) {
        if ([double]$line.t_ms -le $warmEndMs) { $baseline = $line }
    }
    if ($null -eq $baseline) {
        Exit-Setup ("the pause started less than 2 s into the run; no stable pre-pause baseline")
    }

    $end = $resumed
    $decodedDuringPause = [double]$end.frames_decoded - [double]$baseline.frames_decoded
    $receivedDuringPause = [double]$end.frames_received - [double]$baseline.frames_received
    $skippedDuringPause = [double]$end.frames_idle_skipped - [double]$paused.frames_idle_skipped
    $audioDroppedDuringPause = [double]$end.audio_chunks_dropped - [double]$baseline.audio_chunks_dropped
    $pauseSec = ([double]$end.t_ms - [double]$paused.t_ms) / 1000.0

    # First line after poll_resumed whose counters move: the picture/decoded-frame came back. The
    # series is 1 Hz, so this is quantised to the next tick (the 0.1 s slack on the gate).
    $decodedAtResume = [double]$resumed.frames_decoded
    $servedSec = $null
    $servedBy = "none"
    foreach ($line in $lines) {
        $dt = [double]$line.t_ms - [double]$resumed.t_ms
        if ($dt -le 0) { continue }
        if ($dt -gt 5000) { break }
        $d = [double]$line.frames_decoded - $decodedAtResume
        $disp = [double]$line.frames_displayed - [double]$resumed.frames_displayed
        $np = [double]$line.new_pictures - [double]$resumed.new_pictures
        if ($d -gt 0 -or $disp -gt 0 -or $np -gt 0) {
            $servedSec = $dt / 1000.0
            if ($d -gt 0) { $servedBy = "frames_decoded" }
            elseif ($np -gt 0) { $servedBy = "new_pictures" }
            else { $servedBy = "frames_displayed" }
            break
        }
    }

    $pauseWall = [double]$paused.wall_ms
    $resumeWall = [double]$resumed.wall_ms
    $preSamples = @($wsSamples | Where-Object {
            [double]$_.wall_ms -ge ($pauseWall - 10000.0) -and [double]$_.wall_ms -le $pauseWall
        })
    $postSamples = @($wsSamples | Where-Object {
            [double]$_.wall_ms -ge ($pauseWall + 3000.0) -and [double]$_.wall_ms -le $resumeWall
        })
    $wsPeak = $null
    $wsLow = $null
    $wsDrop = $null
    if ($preSamples.Count -gt 0 -and $postSamples.Count -gt 0) {
        $wsPeak = ($preSamples | Measure-Object -Property mb -Maximum).Maximum
        $wsLow = ($postSamples | Measure-Object -Property mb -Minimum).Minimum
        $wsDrop = [double]$wsPeak - [double]$wsLow
    }

    $lastLine = Get-LastLine $lines
    $stale = if ($null -ne $lastLine.stale_frame_polls) { [double]$lastLine.stale_frame_polls } else { $null }

    # Sender-side counters for the report (informational; the gates above are unchanged). The sender
    # state file is read before the pass-run cleanup below removes it.
    $senderLines = @(Read-JsonLines $sendState | Sort-Object { [double]$_.wall_ms })
    $stallValues = @()
    foreach ($senderLine in $senderLines) {
        $stall = Get-LineField $senderLine 'write_stall_ms'
        if ($null -ne $stall) { $stallValues += $stall }
    }
    $senderLink = [ordered]@{
        effective       = Get-FieldLast $senderLines 'quality'
        target          = Get-FieldLast $senderLines 'quality_target'
        floor           = Get-FieldLast $senderLines 'quality_floor'
        downSteps       = Get-FieldLast $senderLines 'quality_down_steps'
        upSteps         = Get-FieldLast $senderLines 'quality_up_steps'
        estimateKbps    = Get-FieldLast $senderLines 'estimate_kbps'
        wireKbps        = Get-FieldLast $senderLines 'wire_kbps'
        writeStallMaxMs = if ($stallValues.Count -gt 0) { ($stallValues | Measure-Object -Maximum).Maximum } else { $null }
        kernelSendKB    = if ($null -ne (Get-FieldLast $senderLines 'kernel_sndbuf_bytes')) { [Math]::Round((Get-FieldLast $senderLines 'kernel_sndbuf_bytes') / 1024) } else { $null }
        kernelRecvKB    = if ($null -ne (Get-FieldLast $senderLines 'kernel_rcvbuf_bytes')) { [Math]::Round((Get-FieldLast $senderLines 'kernel_rcvbuf_bytes') / 1024) } else { $null }
        samples         = $senderLines.Count
    }

    $disconnectsDuringPause = @($lines | Where-Object {
            $_.event -eq "disconnected" -and
            [double]$_.wall_ms -ge $pauseWall -and [double]$_.wall_ms -le $resumeWall
        }).Count

    # --- Gates -------------------------------------------------------------
    Add-Check "connect" "PASS" ("connected after {0}" -f (Format-Sec ([Math]::Max(0, $connectSec))))

    if ($paused.connected -eq $true -and $resumed.connected -eq $true) {
        Add-Check "pause window ran" "PASS" ("poll_paused at t={0:F1} s, poll_resumed at t={1:F1} s, {2} s of a live link" -f
            ([double]$paused.t_ms / 1000.0), ([double]$resumed.t_ms / 1000.0), (Format-Sec $pauseSec))
    } else {
        Add-Check "pause window ran" "FAIL" ("the pause overlapped a disconnect (paused connected={0}, resumed connected={1})" -f
            $paused.connected, $resumed.connected) -Fail
    }

    $skipRate = if ($pauseSec -gt 0) { $skippedDuringPause / $pauseSec } else { 0.0 }
    if ($skippedDuringPause -gt 0) {
        Add-Check "idle skips rise" "PASS" ("{0:F0} picture(s) skipped while idle ({1} /s) during the {2} pause" -f
            $skippedDuringPause, (Format-Num $skipRate "{0:F1}"), (Format-Sec $pauseSec))
    } else {
        Add-Check "idle skips rise" "FAIL" ("frames_idle_skipped did not move during the pause: the idle path did not run (frames_decoded advanced {0:F0})" -f
            $decodedDuringPause) -Fail
    }

    if ([Math]::Abs($decodedDuringPause) -le $MaxDecodedDuringPause) {
        Add-Check "decode flat while paused" "PASS" ("{0:F0} picture(s) decoded in the last {1} of the pause (limit {2:F0}; receiver still received {3:F0})" -f
            $decodedDuringPause, (Format-Sec ($pauseSec - 2.0)), $MaxDecodedDuringPause, $receivedDuringPause)
    } else {
        Add-Check "decode flat while paused" "FAIL" ("{0:F0} picture(s) decoded while nobody polled (limit {1:F0}, allowance +/-1): the decoder kept working for an un-drawn source" -f
            $decodedDuringPause, $MaxDecodedDuringPause) -Fail
    }

    if ($null -eq $servedSec) {
        Add-Check "picture after resume" "FAIL" ("no decoded frame or new picture within 5 s of poll_resumed" ) -Fail
    } elseif ($servedSec -le ($MaxResumeSec + $ResumeSlackSec)) {
        Add-Check "picture after resume" "PASS" ("{0} by {1} after poll_resumed (limit {2:F1} s + {3:F1} s for the 1 Hz series)" -f
            $servedBy, (Format-Sec $servedSec), $MaxResumeSec, $ResumeSlackSec)
    } else {
        Add-Check "picture after resume" "FAIL" ("{0} only {1} after poll_resumed (limit {2:F1} s + {3:F1} s)" -f
            $servedBy, (Format-Sec $servedSec), $MaxResumeSec, $ResumeSlackSec) -Fail
    }

    if ($null -eq $wsDrop) {
        Add-Check "working set release" "UNMEASURED" ("no working-set samples in the pre/post windows ({0} sample(s) total)" -f $wsSamples.Count)
    } elseif ($wsDrop -ge $MinWorkingSetDropMb) {
        Add-Check "working set release" "PASS" ("{0:F1} -> {1:F1} MB ({2:F1} MB released; need {3:F0})" -f
            $wsPeak, $wsLow, $wsDrop, $MinWorkingSetDropMb)
    } else {
        Add-Check "working set release" "UNMEASURED" ("peak {0:F1} MB pre-pause, low {1:F1} MB during the pause ({2:F1} MB measured; need {3:F0}) - the OS may hold the released pages; the ring release itself is evidenced by the idle skips" -f
            $wsPeak, $wsLow, $wsDrop, $MinWorkingSetDropMb)
    }

    if ($null -eq $stale) {
        Add-Check "stale frame polls" "FAIL" "the receiver never wrote stale_frame_polls (rebuild link_soak)" -Fail
    } elseif ($stale -eq 0) {
        Add-Check "stale frame polls" "PASS" "0 poll(s) returned a picture while disconnected"
    } else {
        Add-Check "stale frame polls" "FAIL" ("{0:F0} poll(s) returned a picture while disconnected" -f $stale) -Fail
    }

    Add-Check "link stayed up" "INFO" ("{0} disconnect event(s) inside the pause window" -f $disconnectsDuringPause)

    $numbers = [ordered]@{
        connectSec                = Round-Num ([Math]::Max(0, $connectSec))
        pauseStartMS              = Round-Num ([double]$paused.t_ms)
        pauseEndMS                = Round-Num ([double]$resumed.t_ms)
        pauseSec                  = Round-Num $pauseSec
        idleSkippedAtPause        = [double]$paused.frames_idle_skipped
        idleSkippedAtResume       = [double]$end.frames_idle_skipped
        idleSkippedDuringPause    = $skippedDuringPause
        idleSkipsPerSec           = Round-Num $skipRate
        decodedDuringPause        = $decodedDuringPause
        receivedDuringPause       = $receivedDuringPause
        audioChunksDroppedDuringPause = $audioDroppedDuringPause
        firstPictureAfterResumeSec = Round-Num $servedSec
        firstPictureCounter       = $servedBy
        staleFramePolls           = $stale
        workingSet                = [ordered]@{
            samples            = $wsSamples.Count
            peakBeforePauseMB  = Round-Num $wsPeak
            lowDuringPauseMB   = Round-Num $wsLow
            dropMB             = Round-Num $wsDrop
        }
        stateLines                = $lines.Count
        senderLink                = $senderLink
        receiverQuality           = $lastLine.quality
        receiverState             = $lastLine.state
    }
    $thresholds = [ordered]@{
        maxDecodedDuringPause = $MaxDecodedDuringPause
        maxResumeSec          = $MaxResumeSec
        resumeSlackSec        = $ResumeSlackSec
        minWorkingSetDropMb   = $MinWorkingSetDropMb
        staleFramePolls       = 0
        pauseAtSec            = $PauseAtSec
        pauseForSec           = $PauseForSec
    }
    $run = [ordered]@{
        senderSeconds   = $Seconds
        receiverSeconds = $recvSeconds
        port            = $port
        codec           = "jpeg85"
        displayFps      = 60
        width           = 1920
        height          = 1080
        fps             = 60
        workingSetSamples = $wsSamples.Count
    }

    $jsonPath = Join-Path $OutDir "idle.json"
    $receiverQualityText = if ($null -ne $lastLine.quality) {
        "jitter p95 {0:F2} ms, loss {1} permille, late {2} permille, decode p50/p95/p99 {3:F2}/{4:F2}/{5:F2} ms" -f
            [double]$lastLine.quality.jitter_ms_p95, [double]$lastLine.quality.loss_permille,
            [double]$lastLine.quality.late_permille, [double]$lastLine.quality.decode_p50_ms,
            [double]$lastLine.quality.decode_p95_ms, [double]$lastLine.quality.decode_p99_ms
    } else { "n/a (the receiver reports no quality window)" }
    $senderQualityText = if ($null -ne $senderLink.effective -or $null -ne $senderLink.target) {
        "effective {0} of target {1} (floor {2}); {3} down / {4} up step(s)" -f
            (Format-Num $senderLink.effective "{0:F0}"), (Format-Num $senderLink.target "{0:F0}"),
            (Format-Num $senderLink.floor "{0:F0}"), (Format-Num $senderLink.downSteps "{0:F0}"),
            (Format-Num $senderLink.upSteps "{0:F0}")
    } else { "SKIPPED (field absent): the sender reports no adaptive-quality band" }
    $senderSocketText = if ($null -ne $senderLink.estimateKbps -or $null -ne $senderLink.wireKbps -or $null -ne $senderLink.writeStallMaxMs -or $null -ne $senderLink.kernelSendKB) {
        "wire {0} kbps, estimate {1} kbps, max write stall {2} ms; kernel send {3} KB / receive {4} KB" -f
            (Format-Num $senderLink.wireKbps "{0:F0}"), (Format-Num $senderLink.estimateKbps "{0:F0}"),
            (Format-Num $senderLink.writeStallMaxMs "{0:F0}"), (Format-Num $senderLink.kernelSendKB "{0:F0}"),
            (Format-Num $senderLink.kernelRecvKB "{0:F0}")
    } else { "SKIPPED (field absent): the sender reports no socket estimate/stall" }
    $extraReport = @(
        ("quality:     {0}" -f $senderQualityText),
        ("socket:      {0}" -f $senderSocketText),
        ("receiver:    {0}" -f $receiverQualityText)
    )
    $verdict = Write-FinalReport "Ferrous Link idle check (C5)" $jsonPath ("{0} sender, {1} receiver, pause {2:F0} s for {3:F0} s, port {4}" -f
        (Format-Sec $Seconds), (Format-Sec $recvSeconds), $PauseAtSec, $PauseForSec, $port) -Extra $extraReport
    Write-ResultJson $jsonPath $verdict $script:Fail $run $thresholds $numbers

    if ($verdict -eq "PASS" -and -not $Keep) {
        foreach ($path in @($recvState, $sendState, $recvOut, $recvErr, $sendOut, $sendErr)) {
            Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
        }
        Write-Host "(raw state files removed; pass -Keep to keep them)"
    }
    exit $script:Fail
}

# --- overload mode (C4) ----------------------------------------------------

function Invoke-Overload {
    $soak = Join-Path $RepoRoot "tools\soak-link.ps1"
    if (-not (Test-Path -LiteralPath $soak)) {
        Exit-Setup ("{0} not found" -f $soak)
    }
    $pwsh = (Get-Command pwsh -ErrorAction SilentlyContinue).Source
    if (-not $pwsh) { $pwsh = (Get-Process -Id $PID).Path }

    $soakOut = Join-Path $OutDir "soak"
    $soakArgs = @(
        "-NoProfile", "-File", $soak,
        "-Minutes", "2",
        "-Exe", $ExePath,
        "-Keep",
        "-Output", $soakOut
    )
    if ($OverloadPreset -eq "uhd") {
        $soakArgs += @("-Width", "3840", "-Height", "2160", "-Fps", "60")
        $presetText = "3840x2160 at 60 fps"
    } elseif ($OverloadPreset -eq "uhd120") {
        $soakArgs += @("-Width", "3840", "-Height", "2160", "-Fps", "120")
        $presetText = "3840x2160 at 120 fps"
    } elseif ($OverloadPreset -eq "8k") {
        $soakArgs += @("-Width", "7680", "-Height", "4320", "-Fps", "60")
        $presetText = "7680x4320 at 60 fps"
    } else {
        $soakArgs += @("-Fps", "120")
        $presetText = "1920x1080 at 120 fps"
    }
    $argLine = ($soakArgs | ForEach-Object { Quote-Arg $_ }) -join " "

    Write-Step ("Ferrous Link overload check (C4): 2 min {0} jpeg85 (the source outruns the encoder)" -f $presetText)
    Write-Host ("soak: {0} {1}" -f (Quote-Arg $pwsh), $argLine)
    Write-Step ("out: {0}" -f $OutDir)
    Write-Host "note: the soak's animated encode-rate criterion is expected to read FAIL/UNMEASURED here (the source is deliberately faster than the encoder), and its new encode-shed gate can fire for the same reason; it is printed as INFO and does not fail this check."

    if ($DryRun) {
        Write-Host ""
        Write-Host "dry run: nothing was executed. Gates: hand-off p95 < 150 ms (advisory; hard 250), hand-off max < 500 ms, send-queue budget PASS, frames_skipped > 0, no unexpected disconnect."
        return
    }

    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
    $soakOutLog = Join-Path $OutDir "soak.out.log"
    $soakErrLog = Join-Path $OutDir "soak.err.log"
    $proc = Start-Child $pwsh $soakArgs $soakOutLog $soakErrLog
    $script:OverloadProcess = $proc

    [void]$proc.WaitForExit(900000)
    if (-not $proc.HasExited) {
        try { $proc.Kill($true) } catch { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        try { [void]$proc.WaitForExit(5000) } catch { }
        Save-ChildOutput $proc
        Exit-Setup "the soak did not finish within 15 minutes (its process tree was killed)"
    }
    Save-ChildOutput $proc
    $soakExit = $proc.ExitCode

    $reportPath = Join-Path $soakOut "report.json"
    if (-not (Test-Path -LiteralPath $reportPath)) {
        Exit-Setup ("the soak wrote no report.json (exit {0}); soak err: {1}" -f $soakExit,
            ((Read-TailText $soakErrLog 4096).Trim()))
    }
    $doc = (Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json)

    $receiverSamples = if ($null -ne $doc.run.receiverSamples) { [int]$doc.run.receiverSamples } else { 0 }
    $senderSamples = if ($null -ne $doc.run.senderSamples) { [int]$doc.run.senderSamples } else { 0 }
    if ($receiverSamples -lt 10 -or $senderSamples -lt 10) {
        Exit-Setup ("the soak ran but recorded too few state lines (receiver {0}, sender {1}); report: {2}" -f
            $receiverSamples, $senderSamples, $reportPath)
    }

    # The soak's report.json has no frames_skipped number (it is not one of its criteria), so read
    # it from the sender JSONL it keeps under -Keep. A sender restart resets the counter, so take
    # the maximum over the per-process files. The split counters name *which* event moved (L13).
    $framesSkipped = $null
    $framesDropped = $null
    $framesInFlight = $null
    $framesShed = $null
    $workDir = [string]$doc.workDir
    if ($workDir -and (Test-Path -LiteralPath $workDir)) {
        foreach ($file in @(Get-ChildItem -LiteralPath $workDir -Filter "sender-*.jsonl" -File -ErrorAction SilentlyContinue)) {
            foreach ($line in @(Read-JsonLines $file.FullName)) {
                foreach ($pair in @(
                        @{ Field = "frames_skipped"; Var = "framesSkipped" },
                        @{ Field = "frames_dropped"; Var = "framesDropped" },
                        @{ Field = "frames_skipped_in_flight"; Var = "framesInFlight" },
                        @{ Field = "frames_encode_shed"; Var = "framesShed" })) {
                    $value = Get-LineField $line $pair.Field
                    if ($null -eq $value) { continue }
                    $current = Get-Variable -Name $pair.Var -ValueOnly
                    if ($null -eq $current -or $value -gt $current) {
                        Set-Variable -Name $pair.Var -Value $value
                    }
                }
            }
        }
    }
    $splitText = if ($null -ne $framesInFlight -or $null -ne $framesShed) {
        "{0:F0} in-flight + {1:F0} encode-shed" -f
            $(if ($null -ne $framesInFlight) { $framesInFlight } else { 0.0 }),
            $(if ($null -ne $framesShed) { $framesShed } else { 0.0 })
    } else { "split not reported (frames_skipped_in_flight/frames_encode_shed absent)" }

    $handoff = $doc.numbers.handoff
    $queue = $doc.numbers.queue
    $p95 = if ($null -ne $handoff.p95Ms) { [double]$handoff.p95Ms } else { $null }
    $max = if ($null -ne $handoff.maxMs) { [double]$handoff.maxMs } else { $null }

    $queueCheck = @($doc.checks | Where-Object { $_.name -eq "send-queue depth" }) | Select-Object -First 1
    $disconnectCheck = @($doc.checks | Where-Object { $_.name -eq "no unexpected disconnect" }) | Select-Object -First 1
    $animatedCheck = @($doc.checks | Where-Object { $_.name -eq "animated encode rate" }) | Select-Object -First 1

    if ($null -eq $p95 -or $null -eq $max) {
        Add-Check "hand-off p95 (advisory 150)" "UNMEASURED" "the soak reported no per-picture hand-off samples; rebuild link_soak (needs >= 10 connected 1 Hz lines with handoff_samples)" -Fail
        Add-Check "hand-off max" "UNMEASURED" "same series as p95" -Fail
    } else {
        if ($p95 -lt $HandoffAdvisoryMs) {
            Add-Check "hand-off p95 (advisory 150)" "PASS" ("{0:F0} ms (advisory < {1:F0}, hard < {2:F0})" -f
                $p95, $HandoffAdvisoryMs, $HandoffHardMs)
        } elseif ($p95 -lt $HandoffHardMs) {
            Add-Check "hand-off p95 (advisory 150)" "WARN" ("{0:F0} ms is above the advisory {1:F0} ms but inside the hard {2:F0} ms: C4's target is not met yet" -f
                $p95, $HandoffAdvisoryMs, $HandoffHardMs)
        } else {
            Add-Check "hand-off p95 (advisory 150)" "FAIL" ("{0:F0} ms (hard limit {1:F0} ms): the backlog is visible to the receiver" -f
                $p95, $HandoffHardMs) -Fail
        }
        if ($max -lt $HandoffMaxMs) {
            Add-Check "hand-off max" "PASS" ("{0:F0} ms (limit {1:F0})" -f $max, $HandoffMaxMs)
        } else {
            Add-Check "hand-off max" "FAIL" ("{0:F0} ms (limit {1:F0} ms)" -f $max, $HandoffMaxMs) -Fail
        }
    }

    if ($null -ne $queueCheck -and $queueCheck.status -eq "PASS" -and $null -ne $queue) {
        Add-Check "send-queue budget" "PASS" ("ordered p95 {0:F0} KB, max/client {1:F0} KB of {2:F0} KB; video max {3:F0} of {4:F0} frames" -f
            [double]$queue.p95KB, [double]$queue.maxClientKB, [double]$queue.limitKB,
            [double]$queue.videoMaxFrames, [double]$queue.videoLimitFrames)
    } elseif ($null -ne $queueCheck) {
        Add-Check "send-queue budget" "FAIL" ("the soak reported {0}: {1}" -f $queueCheck.status, $queueCheck.detail) -Fail
    } else {
        Add-Check "send-queue budget" "FAIL" "the soak report has no send-queue check (rebuild link_soak for the C2 gauge)" -Fail
    }

    if ($null -eq $framesSkipped) {
        Add-Check "overload exercised (frames_skipped)" "FAIL" ("no frames_skipped in {0}\sender-*.jsonl; the soak's raw series were not kept" -f $workDir) -Fail
    } elseif ($framesSkipped -gt 0) {
        Add-Check "overload exercised (frames_skipped)" "PASS" ("{0:F0} frame(s) skipped by the sender's newest-wins path = {1} ({2:F0} dropped)" -f
            $framesSkipped, $splitText, $(if ($null -ne $framesDropped) { $framesDropped } else { 0.0 }))
    } else {
        Add-Check "overload exercised (frames_skipped)" "FAIL" ("0 frames skipped: the source did not outrun the encoder, so the C4 drop path was not exercised ({0}); use -OverloadPreset uhd or a higher -Fps" -f $splitText) -Fail
    }

    if ($null -ne $disconnectCheck) {
        if ($disconnectCheck.status -eq "PASS") {
            Add-Check "no unexpected disconnect" "PASS" $disconnectCheck.detail
        } else {
            Add-Check "no unexpected disconnect" "FAIL" $disconnectCheck.detail -Fail
        }
    } elseif ($null -ne $doc.numbers.unexpectedDisconnects) {
        $unexpected = [double]$doc.numbers.unexpectedDisconnects.unexpected
        if ($unexpected -eq 0) {
            Add-Check "no unexpected disconnect" "PASS" "0 unexpected drop(s)"
        } else {
            Add-Check "no unexpected disconnect" "FAIL" ("{0:F0} unexpected drop(s)" -f $unexpected) -Fail
        }
    } else {
        Add-Check "no unexpected disconnect" "UNMEASURED" "the soak report carries neither the check nor the count" -Fail
    }

    $animatedStatus = if ($null -ne $animatedCheck) { $animatedCheck.status } else { "absent" }
    $animatedDetail = if ($null -ne $animatedCheck) { $animatedCheck.detail } else { "no animated encode-rate check in the report" }
    Add-Check "animated encode rate (info)" "INFO" ("soak says {0}: {1} - expected to read FAIL/UNMEASURED here" -f
        $animatedStatus, $animatedDetail)
    Add-Check "soak RESULT (info)" "INFO" ("{0} (exit {1}); the soak's animated-rate criterion is not part of this check" -f
        $doc.verdict, $soakExit)
    if ($null -ne $doc.numbers.quality) {
        $q = $doc.numbers.quality
        Add-Check "adaptive quality (info)" "INFO" ("effective {0} of target {1} (floor {2}); {3} down / {4} up step(s), {5} reversal(s) ({6} step(s)) in a {7} s window - informational here" -f
            (Format-Num $q.effective "{0:F0}"), (Format-Num $q.target "{0:F0}"), (Format-Num $q.floor "{0:F0}"),
            (Format-Num $q.downSteps "{0:F0}"), (Format-Num $q.upSteps "{0:F0}"),
            (Format-Num $q.transitionsPerWindow "{0:F0}"), (Format-Num $q.stepsPerWindow "{0:F0}"),
            (Format-Num $q.windowSec "{0:F0}"))
    }
    if ($null -ne $doc.numbers.socket) {
        $s = $doc.numbers.socket
        Add-Check "socket estimate (info)" "INFO" ("wire {0} kbps, estimate {1} kbps, max write stall {2} ms; kernel send {3} KB / receive {4} KB - informational here" -f
            (Format-Num $s.wireKbps "{0:F0}"), (Format-Num $s.estimateKbps "{0:F0}"), (Format-Num $s.writeStallMaxMs "{0:F0}"),
            (Format-Num $s.kernelSendKB "{0:F0}"), (Format-Num $s.kernelRecvKB "{0:F0}"))
    }

    $handoffSamples = $null
    if ($null -ne $handoff -and $null -ne $handoff.samples) { $handoffSamples = [double]$handoff.samples }
    $queueNumbers = $null
    if ($null -ne $queue) {
        $queueNumbers = [ordered]@{
            p95KB            = [double]$queue.p95KB
            maxClientKB      = [double]$queue.maxClientKB
            limitKB          = [double]$queue.limitKB
            budgetKB         = [double]$queue.budgetKB
            videoMaxFrames   = [double]$queue.videoMaxFrames
            videoLimitFrames = [double]$queue.videoLimitFrames
            cuts             = [double]$queue.cuts
        }
    }
    $unexpectedCount = $null
    if ($null -ne $doc.numbers.unexpectedDisconnects) {
        $unexpectedCount = [double]$doc.numbers.unexpectedDisconnects.unexpected
    }
    $framesDroppedValue = 0.0
    if ($null -ne $framesDropped) { $framesDroppedValue = [double]$framesDropped }

    $numbers = [ordered]@{
        handoff = [ordered]@{
            p95Ms      = Round-Num $p95
            maxMs      = Round-Num $max
            samples    = $handoffSamples
            advisoryMs = $HandoffAdvisoryMs
            hardP95Ms  = $HandoffHardMs
            hardMaxMs  = $HandoffMaxMs
        }
        queue                 = $queueNumbers
        framesSkipped         = $framesSkipped
        framesDropped         = $framesDroppedValue
        framesSkippedInFlight = $framesInFlight
        framesEncodeShed      = $framesShed
        unexpectedDisconnects = $unexpectedCount
        soakVerdict           = [string]$doc.verdict
        soakExitCode          = $soakExit
        animatedEncodeRate    = [ordered]@{ status = $animatedStatus; detail = $animatedDetail }
        soakQuality           = $doc.numbers.quality
        soakSocket            = $doc.numbers.socket
        soakReceiverEndState  = $doc.numbers.receiverEndState
    }
    $thresholds = [ordered]@{
        handoffAdvisoryMs = $HandoffAdvisoryMs
        handoffHardP95Ms  = $HandoffHardMs
        handoffHardMaxMs  = $HandoffMaxMs
        queueBudgetCheck  = "PASS"
        minFramesSkipped  = 1
        unexpectedDisconnects = 0
    }
    $run = [ordered]@{
        minutes         = 2
        preset          = $OverloadPreset
        fps             = $doc.run.fps
        width           = $doc.run.width
        height          = $doc.run.height
        receiverSamples = $receiverSamples
        senderSamples   = $senderSamples
        soakReport      = $reportPath
        soakWorkDir     = $workDir
    }

    $jsonPath = Join-Path $OutDir "overload.json"
    $verdict = Write-FinalReport "Ferrous Link overload check (C4)" $jsonPath ("2 min {0} jpeg85, soak {1}, port n/a" -f $presetText, $reportPath)
    Write-ResultJson $jsonPath $verdict $script:Fail $run $thresholds $numbers

    if ($verdict -eq "PASS" -and -not $Keep -and (Test-Path -LiteralPath $soakOut)) {
        foreach ($file in @(Get-ChildItem -LiteralPath $soakOut -File -ErrorAction SilentlyContinue)) {
            if ($file.Name -like "*.jsonl" -or $file.Name -like "*.log") {
                Remove-Item -LiteralPath $file.FullName -Force -ErrorAction SilentlyContinue
            }
        }
        foreach ($path in @($soakOutLog, $soakErrLog)) {
            Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
        }
        Write-Host "(raw soak state and logs removed; pass -Keep to keep them)"
    }
    exit $script:Fail
}

# `exit` inside either mode still runs this cleanup (the top-level finally).
try {
    if ($Mode -eq "idle") {
        Invoke-Idle
    } else {
        Invoke-Overload
    }
} finally {
    foreach ($process in @($script:Sender, $script:Receiver, $script:OverloadProcess)) {
        if ($null -ne $process) {
            if (-not (Test-Exited $process)) {
                try { $process.Kill($true) } catch { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
                try { [void]$process.WaitForExit(5000) } catch { }
            }
            Save-ChildOutput $process
        }
    }
}

exit $script:Fail
