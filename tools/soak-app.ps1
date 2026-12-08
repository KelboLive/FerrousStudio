# Ferrous Studio -- daily-driver soak.
#
# Runs ONE real shell through a long, self-driving session and writes one verdict:
#   - `-Shell classic` (the default) drives target\release\ferrous.exe, the **shipping** egui app;
#     `-Shell qt` drives ui-qt\build\ferrous_qt.exe, the in-progress Qt shell. Both host the same
#     obs-websocket v5 server, so the same cycle drives scene switches, source visibility toggles
#     and record start/stop (checked back through GetCurrentProgramScene / the recording files);
#   - record start/stop and every replay action go through the app's **global hotkeys** (SendInput),
#     which is what a user does; global hotkeys work unfocused, so no window focus is required;
#   - the seeded collection gives each scene its own transition (cut / fade / swipe), so a scene
#     switch plays a real transition;
#   - record.vertical_too seeds a vertical companion file, so both canvases are exercised;
#   - the replay buffer is started, filled, saved twice in one second (the case that used to
#     collide on one file name), saved again after the ring has wrapped, and every clip is probed;
#   - process health is sampled every 5 s and the log's own counters are tailed;
#   - the harness owns the app's lifetime. It never exits while the app is alive, and an app that
#     has to be killed is a FAIL, not a silent success.
#
# The failure this exists to prevent (docs/wip/ui-parity/HANDOFF.md, 2026-12-07): a wrapper exited 1
# while the app kept recording for 25.7 minutes and only the app's hotkey finalised the file. Here
# the process is stopped in a finally block, graceful close is a gate, and an orphan shell at the
# end is a FAIL.
#
# What each shell can be driven with (read `docs/wip/perf/SOAK-APP.md` before adding a step):
#   classic: obs-websocket (scenes, sources, stats) + global hotkeys (record, replay, save, stream);
#   qt:      obs-websocket (scenes, sources, stats) + the same hotkeys; its remote host answers no
#            replay request, so replay is hotkey-only and is reported per shell.
#
# Output:
#   <OutDir>\soak.json     ferrous.soak v1: gates, numbers, samples summary, recordings, clips
#   <OutDir>\soak.md       the human summary (same gates, the working-set curve, recordings, clips)
#   <OutDir>\samples.csv   every 5 s sample plus one row per cycle (so a stall is a visible gap)
#   <OutDir>\compare.json  soak-compare result (only with -CompareTo)
#   <OutDir>\compare.md    soak-compare table (only with -CompareTo); its verdict is appended to soak.md
#
# -CompareTo <accepted soak.json> runs tools/soak-compare.ps1 at the end and appends the table to
# soak.md. The comparison is advisory: it does not change this run's PASS/FAIL or exit code, but a
# REGRESSED verdict is printed in red and should block accepting the run as the next baseline.
#
# On PASS without -Keep the heavy evidence (recordings, profile, engine log, raw app logs, the
# stream capture) is deleted; the three report files, the seed documents and compare.json/compare.md
# stay. On FAIL, or with -Keep, everything stays.
#
# Usage:
#   pwsh -File tools/soak-app.ps1 -DryRun
#   pwsh -File tools/soak-app.ps1 -Minutes 120 -Keep
#   pwsh -File tools/soak-app.ps1 -Minutes 120 -CompareTo D:\soak\accepted\soak.json -Keep
#   pwsh -File tools/soak-app.ps1 -Minutes 3 -CycleSeconds 20 -RecordSeconds 8 -RecordEveryCycles 1 -Keep
#   pwsh -File tools/soak-app.ps1 -Shell qt -Exe "D:\...\ferrous_qt.exe" -Minutes 120 -OutDir D:\soak\packaged
#   pwsh -File tools/soak-app.ps1 -Minutes 30 -StreamPreset loopback -Keep
#
# Exit codes:
#   0  PASS
#   1  setup/launch failure (exe missing, seed rejected, no window, app died during startup)
#   2  lifecycle failure (app died early, survived the script, needed a kill, orphan left behind)
#   3  refused (another shell or another soak-app is live)
#   4  wedge (cycle gap or window not responding)
#   5  growth (working set, threads or handles)
#   6  recording (missing file, container duration, video span, A/V drift, audio drops, stream count)
#   7  stream (loopback receiver missing/empty/wrong duration)
#   8  log health (AcquireSync timeout, engine shared stalled, GPU device lost)
#   9  internal harness/report failure

#Requires -Version 7.0

[CmdletBinding()]
param(
    # Which shell. `classic` is the shipping egui app and the default: every soak report should be
    # evidence about the binary that ships.
    [ValidateSet("classic", "qt")][string]$Shell = "classic",

    # The shell executable. Empty = the default for -Shell (classic: target\release\ferrous.exe,
    # qt: ui-qt\build\ferrous_qt.exe). Relative paths resolve against the repo root.
    [string]$Exe = "",

    # Soak length in minutes. Fractions are allowed for a short validation run (3 = 3 min).
    [ValidateRange(0.5, 10080)][double]$Minutes = 120,

    # Artifact folder. Empty = a fresh %TEMP%\ferrous-soak-app-<stamp>.
    [string]$OutDir = "",

    # Throwaway profile/config store for this run. Default <OutDir>\profile. Relative paths resolve
    # under OutDir. The harness writes profiles/Default.json, collections/Default.json and active.json
    # there; the operator's %APPDATA%\Ferrous Studio is never read or written.
    [string]$ProfileDir = "",

    # One cycle: switch scene, toggle a source, (every N cycles) record. A cycle gap above
    # 2 x CycleSeconds is a wedge.
    [ValidateRange(5, 3600)][int]$CycleSeconds = 60,

    # Recording length. Must be <= CycleSeconds so a record cycle cannot trip the cycle-gap gate.
    [ValidateRange(2, 3600)][int]$RecordSeconds = 20,

    # Record on cycles 1, 1+N, 1+2N ... (a record start/stop every N cycles).
    [ValidateRange(1, 1000)][int]$RecordEveryCycles = 5,

    # Replay buffer soak. `soak` starts the buffer on cycle 1, lets it fill, saves twice in one
    # second (the case that used to collide on one file name), lets the ring wrap, saves once more,
    # then stops it. `off` leaves replay alone (the old report shape).
    [ValidateSet("soak", "off")][string]$ReplayPreset = "soak",

    # Replay history to keep. Small on purpose: the ring wraps every ~2 x (seconds/2 + 3) s, so a
    # 3-cycle run sees a wrap during the save window.
    [ValidateRange(4, 600)][int]$ReplaySeconds = 8,

    # Replay saves per soak (the first two are pressed inside the same second).
    [ValidateRange(2, 10)][int]$ReplaySaves = 3,

    # off = no stream. loopback = start an ffmpeg RTMP listener on a free loopback port, point the
    # seeded stream settings at it, and start streaming for the whole session (the STREAM-PROBE
    # convention: ffmpeg -listen 1 -i rtmp://127.0.0.1:<port>/live/<key> -c copy out.flv).
    [ValidateSet("off", "loopback")][string]$StreamPreset = "off",

    # How recording is started/stopped: the remote channel, the global hotkey, or alternate (remote
    # on even record cycles, hotkey on odd). Empty = the shell's default (hotkey for both shells:
    # it is the user path and the only one the Qt host and the classic app share for every action).
    [ValidateSet("", "remote", "hotkey", "alternate")][string]$RecordVia = "",

    # Do not ask for the vertical companion recording (record.vertical_too). On by default: it makes
    # the engine compose the vertical canvas, which is the second canvas this soak is meant to drive.
    [switch]$NoVerticalRecord,

    # Start the shell with --studio-mode (the only startup hook that enables studio mode; the Qt
    # remote host refuses the studio requests). Off by default: normal daily-driver composition.
    [switch]$StudioMode,

    # Accept a video-only recording (a machine with no audio endpoints). By default a recording must
    # have one video and one audio stream, which is the shipping shape.
    [switch]$AllowVideoOnly,

    # Keep the heavy evidence after a passing run. A failing run always keeps it.
    [switch]$Keep,

    # Print the resolved plan, seed, cycle timeline and gate table. Never launches ferrous_qt.
    [switch]$DryRun,

    # Startup waits.
    [ValidateRange(10, 900)][int]$StartupTimeoutSec = 120,
    [ValidateRange(10, 900)][int]$WarmupSeconds = 90,

    # Sampling and remote deadlines.
    [ValidateRange(1, 60)][int]$SampleSeconds = 5,
    [ValidateRange(2, 60)][int]$RemoteTimeoutSec = 8,

    # Gate thresholds (the task's numbers; override only with a stated reason).
    [ValidateRange(1, 100)][double]$MaxWorkingSetGrowthPct = 10,
    [ValidateRange(1, 500)][int]$MaxThreadGrowth = 20,
    [ValidateRange(1, 5000)][int]$MaxHandleGrowth = 500,
    [ValidateRange(1, 120)][double]$MaxWindowHungSeconds = 10,
    [ValidateRange(0.1, 50)][double]$MaxRecordDurationDeviationPct = 5,
    # A/V drift at each recording's stop, from the engine's own stop report (`drift_ms`: video
    # timeline minus audio). 150 ms is one 60 fps frame plus a couple of AAC frames of slack; the
    # 20 s -> 9.7 s class of failure showed ~2000 ms here.
    [ValidateRange(1, 10000)][int]$MaxRecordDriftMs = 150,

    # Optional tools. Empty = search PATH and beside the exe.
    [string]$Ffprobe = "",
    [string]$Ffmpeg = "",

    # Compare the new soak.json against this accepted baseline at the end, append the verdict to
    # soak.md, and write compare.json / compare.md beside it. Empty = no comparison. The path is
    # validated before launch, so a bad baseline cannot waste a long run.
    [string]$CompareTo = ""
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Checks = [System.Collections.Generic.List[object]]::new()
$script:Samples = [System.Collections.Generic.List[object]]::new()
$script:Cycles = [System.Collections.Generic.List[object]]::new()
$script:Recordings = [System.Collections.Generic.List[object]]::new()
$script:ReplayClips = [System.Collections.Generic.List[object]]::new()
$script:OutputStops = @()
$script:HotkeyFailures = [System.Collections.Generic.List[string]]::new()
$script:ReplayFailures = [System.Collections.Generic.List[string]]::new()
$script:ReplayVerticalRequested = $false
$script:ReplayStartWall = 0
# The chords this run seeds into the profile and presses. Kept here so the seed, the sends and the
# report cannot drift apart.
$script:Hotkeys = [ordered]@{
    Recording   = "Ctrl+Alt+Shift+F12"
    Replay      = "Ctrl+Alt+Shift+F11"
    SaveReplay  = "Ctrl+Alt+Shift+F10"
    Streaming   = "Ctrl+Alt+Shift+F9"
}
$script:RecordFailures = [System.Collections.Generic.List[string]]::new()
$script:CycleFailures = [System.Collections.Generic.List[string]]::new()
$script:Notes = [System.Collections.Generic.List[string]]::new()
$script:Fail = 0
$script:Fatal = ""
$script:App = $null
$script:AppId = 0
$script:AppWindow = [IntPtr]::Zero
$script:StartWall = 0
$script:WarmupEndWall = 0
$script:NextCycleAt = 0
$script:NextSampleAt = 0
$script:LastCpuSample = $null
$script:AppDiedEarly = $false
$script:AppAliveAtEnd = $false
$script:ExitForced = $false
$script:ExitCode = $null
$script:ClosedByScript = $false
$script:MaxHungSpanMs = 0
$script:HungSince = 0
$script:LogCounters = @{
    AcquireTimeouts   = 0
    AcquireLast       = 0
    SharedStalls      = 0
    DeviceLosses      = 0
    QueueOverflows    = 0
    QueueOverflowLast = 0
    LayoutSaves       = 0
    EpochChanges      = 0
    LuidMismatches    = 0
    D3dErrors         = 0
    PerfMissed        = 0
    PerfWindows       = 0
    TransitionWindows = 0
}
$script:LogOffsets = @{ Qt = [long]0; Engine = [long]0 }
$script:LogCountersReady = $false
$script:ScenesMissingNoted = $false
$script:Remote = @{
    Socket        = $null
    Connected     = $false
    Port          = 0
    Requests      = 0
    Failures      = 0
    Disconnects   = 0
    LastError     = ""
    LastStats     = $null
    SceneNames    = @()
    CurrentScene  = ""
    TransitionSet = $null
    Version       = ""
}
$script:Stream = @{
    Enabled    = $false
    Listener   = $null
    Port       = 0
    File       = ""
    StartWall  = 0
    StopWall   = 0
    Started    = $false
    StopResult = $null
    OutLog     = ""
    ErrLog     = ""
}
$script:Numbers = [ordered]@{
    wallSeconds               = $null
    cycles                    = 0
    recordCycles              = 0
    sceneSwitches             = 0
    sourceToggles             = 0
    remoteRequests            = 0
    remoteFailures            = 0
    remoteDisconnects         = 0
    maxCycleGapSec            = $null
    maxCycleGapAtCycle        = $null
    maxWindowHungSec          = $null
    workingSetBaselineMb      = $null
    workingSetFinalMb         = $null
    workingSetGrowthPct       = $null
    threadBaseline            = $null
    threadFinal               = $null
    threadGrowth              = $null
    handleBaseline            = $null
    handleFinal               = $null
    handleGrowth              = $null
    acquireSyncTimeouts       = $null
    engineSharedStalls        = $null
    gpuDeviceLosses           = $null
    ffiQueueOverflows         = $null
    previewFpsLast            = $null
    previewFramesLast         = $null
    previewPathLast           = $null
    engineFpsLast             = $null
    engineMissedTotal         = $null
    renderSkippedLast         = $null
    layoutSaves               = $null
    transitionWindows         = $null
    recordingFiles            = 0
    recordingExpectedFiles    = 0
    recordingDurationWorstPct = $null
    recordingVideoWorstPct    = $null
    recordingDriftWorstMs     = $null
    recordingAudioDrops       = $null
    recordingStreamOk         = $null
    replayRuns                = 0
    replaySavesRequested      = 0
    replayClips               = 0
    replayClipWorstSec        = $null
    streamDurationSec         = $null
    streamStreams             = $null
}

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Add-Note([string]$Message) {
    $script:Notes.Add($Message)
    Write-Host "note: $Message" -ForegroundColor DarkYellow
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

function Format-Num($Value, [string]$Format = "{0:F1}") {
    if ($null -eq $Value) { return "n/a" }
    return ($Format -f [double]$Value)
}

function Round-Num($Value, [int]$Digits = 2) {
    if ($null -eq $Value) { return $null }
    return [Math]::Round([double]$Value, $Digits)
}

function Csv-Field($Value) {
    if ($null -eq $Value) { return "" }
    $text = [string]$Value
    if ($text -match '[",\r\n]') {
        return '"' + ($text -replace '"', '""') + '"'
    }
    return $text
}

function Add-Check([string]$Name, [string]$Status, [string]$Measured, [string]$Limit,
    [string]$Detail, [int]$Code = 0) {
    $script:Checks.Add([pscustomobject]@{
            Name     = $Name
            Status   = $Status
            Measured = $Measured
            Limit    = $Limit
            Detail   = $Detail
        })
    $line = "{0,-11} {1,-36} {2}" -f $Status, $Name, $Detail
    Write-Host $line
    if ($Status -eq "FAIL" -and $script:Fail -eq 0 -and $Code -gt 0) {
        $script:Fail = $Code
    }
}

function Unmeasured([string]$Name, [string]$Detail) {
    Add-Check $Name "UNMEASURED" "n/a" "n/a" $Detail 0
}

function Get-FileLength([string]$Path) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return [long]0 }
    try { return [long](Get-Item -LiteralPath $Path).Length } catch { return [long]0 }
}

function Read-TextFrom([string]$Path, [long]$Offset) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) {
        return [pscustomobject]@{ Text = ""; Offset = $Offset }
    }
    try {
        $fs = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            if ($fs.Length -lt $Offset) { $Offset = 0 }
            [void]$fs.Seek($Offset, [System.IO.SeekOrigin]::Begin)
            $length = [int]($fs.Length - $Offset)
            if ($length -le 0) {
                return [pscustomobject]@{ Text = ""; Offset = $fs.Length }
            }
            $buffer = New-Object byte[] $length
            $read = 0
            while ($read -lt $length) {
                $n = $fs.Read($buffer, $read, $length - $read)
                if ($n -le 0) { break }
                $read += $n
            }
            $text = [System.Text.Encoding]::UTF8.GetString($buffer, 0, $read)
            return [pscustomobject]@{ Text = $text; Offset = $fs.Length }
        } finally { $fs.Dispose() }
    } catch {
        return [pscustomobject]@{ Text = ""; Offset = $Offset }
    }
}

function Read-TailText([string]$Path, [int]$Bytes = 131072) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return "" }
    try {
        $fs = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            $length = $fs.Length
            $start = [Math]::Max(0, $length - $Bytes)
            [void]$fs.Seek($start, [System.IO.SeekOrigin]::Begin)
            $buffer = New-Object byte[] ([int]($length - $start))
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

function Find-Tool([string]$Name, [string]$Explicit, [string]$ExeDir) {
    if ($Explicit) {
        $full = Get-FullPath $Explicit $RepoRoot
        if (Test-Path -LiteralPath $full -PathType Leaf) { return $full }
        return $null
    }
    $where = Get-Command $Name -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($where) { return $where.Source }
    if ($ExeDir) {
        $beside = Join-Path $ExeDir $Name
        if (Test-Path -LiteralPath $beside -PathType Leaf) { return $beside }
    }
    return $null
}

function Get-FreePort {
    $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { return ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port }
    finally { $listener.Stop() }
}

function Test-PortOpen([int]$Port, [int]$TimeoutMs = 500) {
    if ($Port -le 0) { return $false }
    $client = [System.Net.Sockets.TcpClient]::new()
    try {
        $task = $client.ConnectAsync("127.0.0.1", $Port)
        if (-not $task.Wait($TimeoutMs)) { return $false }
        return $client.Connected
    } catch {
        return $false
    } finally {
        try { $client.Dispose() } catch { }
    }
}

function Get-EngineLogPath {
    # The engine's own logger writes `<FERROUS_LOG_DIR>/ferrous-studio.log` (the Qt shell honours
    # it), and the classic app writes the same file into its config dir instead. Read whichever is
    # newest, so the log gates are real for both shells; a missing file is not a silent pass.
    $files = @()
    foreach ($dir in @($script:EngineDir, $script:ConfigDir)) {
        if (-not $dir -or -not (Test-Path -LiteralPath $dir)) { continue }
        $files += @(Get-ChildItem -LiteralPath $dir -Filter "ferrous-studio*.log" -File -ErrorAction SilentlyContinue)
    }
    if ($files.Count -gt 0) {
        return ($files | Sort-Object LastWriteTime -Descending)[0].FullName
    }
    return Join-Path $script:EngineDir "ferrous-studio.log"
}

function Get-Sha256Short([string]$Path) {
    try {
        return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.Substring(0, 16).ToUpperInvariant()
    } catch { return "n/a" }
}

# --- Seed documents ---------------------------------------------------------

function New-SoakItem([int]$Id, [string]$Name, $Source) {
    return [ordered]@{
        id              = $Id
        name            = $Name
        source          = $Source
        visible         = $true
        locked          = $false
        keep_running    = $false
        transform       = [ordered]@{
            x        = 0.0
            y        = 0.0
            scale_x  = 1.0
            scale_y  = 1.0
            crop     = @(0, 0, 0, 0)
            opacity  = 1.0
        }
        video_filters   = @()
        audio_filters   = @()
        audio_tracks    = 1
        audio_monitor   = 0
        audio_volume    = 1.0
        audio_muted     = $false
        audio_balance   = 0.0
        audio_sync_ms   = 0
    }
}

function New-SoakCollection {
    $bars = { param($w, $h) [ordered]@{ kind = "test_pattern"; width = $w; height = $h } }
    $text = [ordered]@{
        kind        = "text"
        text        = "Ferrous soak"
        from_file   = $null
        font        = ""
        size        = 48.0
        bgra        = @(255, 255, 255, 255)
        outline     = @(@(0, 0, 0, 0), 0)
        background  = @(0, 0, 0, 0)
        align       = "Left"
        wrap_width  = 0
    }
    $display = [ordered]@{
        kind          = "display_capture"
        monitor_index = 0
        capture_cursor = $true
        max_fps       = 0
    }

    $scenes = @(
        [ordered]@{
            name       = "Soak Cut"
            items      = @(
                (New-SoakItem 1 "Bars 1080p" (& $bars 1920 1080)),
                (New-SoakItem 2 "Title" $text)
            )
            vertical   = @()
            transition = [ordered]@{ kind = [ordered]@{ kind = "cut" }; duration_ms = 0 }
        },
        [ordered]@{
            name       = "Soak Fade"
            items      = @(
                (New-SoakItem 3 "Bars 720p" (& $bars 1280 720)),
                (New-SoakItem 4 "Title" $text)
            )
            vertical   = @()
            transition = [ordered]@{ kind = [ordered]@{ kind = "fade" }; duration_ms = 450 }
        },
        [ordered]@{
            name       = "Soak Swipe"
            items      = @(
                (New-SoakItem 5 "Display" $display),
                (New-SoakItem 6 "Bars 1080p" (& $bars 1920 1080))
            )
            vertical   = @()
            transition = [ordered]@{ kind = [ordered]@{ kind = "swipe"; direction = "Left" }; duration_ms = 300 }
        }
    )

    return [ordered]@{
        scenes     = $scenes
        current    = 0
        next_id    = 100
        transition = [ordered]@{ kind = [ordered]@{ kind = "fade" }; duration_ms = 300 }
    }
}

function New-SoakSettings([int]$RemotePort, [string]$RecordFolder, [string]$StreamServer,
    [string]$StreamKey, [bool]$VerticalRecord, [string]$FfmpegPath = "", [bool]$ReplayOn = $true,
    [int]$ReplaySeconds = 8, [bool]$ReplayVertical = $false) {
    $encoder = [ordered]@{
        encoder              = "libx264"
        rate_control         = "Quality"
        bitrate_kbps         = 40000
        quality              = 20
        preset               = "veryfast"
        keyframe_interval_secs = 2
        b_frames             = 2
        custom_args          = ""
        effort               = "auto"
    }
    $streamEncoder = [ordered]@{
        encoder              = "libx264"
        rate_control         = "Cbr"
        bitrate_kbps         = 6000
        quality              = 23
        preset               = "veryfast"
        keyframe_interval_secs = 2
        b_frames             = 2
        custom_args          = ""
        effort               = "auto"
    }

    return [ordered]@{
        video    = [ordered]@{
            base_width        = 1920
            base_height       = 1080
            output_width      = 1920
            output_height     = 1080
            fps               = 60
            renderer          = "Auto"
            vertical          = @(1080, 1920)
            gpu_priority      = $true
            zero_copy_encoding = $true
            gpu_preview       = $false
            gpu_link_frames   = $false
        }
        stream   = [ordered]@{
            service           = "Custom"
            server            = $StreamServer
            key               = $StreamKey
            encoder           = $streamEncoder
            audio_bitrate_kbps = 160
            audio_track       = 0
        }
        record   = [ordered]@{
            folder                  = $RecordFolder
            format                  = "Mkv"
            same_as_stream          = $false
            encoder                 = $encoder
            audio_codec             = "Aac"
            audio_bitrate_kbps      = 192
            filename_format         = "%Y-%m-%d %H-%M-%S"
            audio_tracks            = 1
            output_size             = $null
            join_recovered_segments = $true
            vertical_too            = $VerticalRecord
        }
        audio    = [ordered]@{
            desktop_device  = $null
            desktop_enabled = $true
            mic_device      = $null
            mic_enabled     = $false
            desktop_volume  = 1.0
            mic_volume      = 1.0
            desktop_name    = ""
            mic_name        = ""
            desktop_muted   = $false
            mic_muted       = $false
            desktop_filters = @()
            mic_filters     = @()
            desktop_tracks  = 1
            mic_tracks      = 1
            desktop_monitor = 0
            mic_monitor     = 0
            desktop_delay_ms = 0
            mic_delay_ms    = 0
            monitor_device  = $null
            extra_inputs    = @()
        }
        ffmpeg_path = $FfmpegPath
        replay   = [ordered]@{
            seconds     = $ReplaySeconds
            format      = "Mp4"
            vertical_too = $ReplayVertical
        }
        # Every action this harness presses. The chords are the ones in `$script:Hotkeys`, so a
        # changed binding is changed in one place. Scene/source bindings are per seeded scene:
        # `HotkeyAction` is an internally tagged enum, flattened into the same JSON object.
        hotkeys  = @(
            [ordered]@{ keys = $script:Hotkeys.Recording; action = "toggle_recording" }
            [ordered]@{ keys = $script:Hotkeys.Replay; action = "toggle_replay_buffer" }
            [ordered]@{ keys = $script:Hotkeys.SaveReplay; action = "save_replay" }
            [ordered]@{ keys = $script:Hotkeys.Streaming; action = "toggle_streaming" }
            [ordered]@{ keys = "Ctrl+Alt+1"; action = "switch_scene"; scene = "Soak Cut" }
            [ordered]@{ keys = "Ctrl+Alt+2"; action = "switch_scene"; scene = "Soak Fade" }
            [ordered]@{ keys = "Ctrl+Alt+3"; action = "switch_scene"; scene = "Soak Swipe" }
            [ordered]@{ keys = "Ctrl+Alt+Shift+P"; action = "toggle_source_visibility"; scene = "Soak Cut"; source = "Bars 1080p" }
        )
        remote   = [ordered]@{
            enabled       = $true
            port          = $RemotePort
            password      = ""
            allow_network = $false
        }
        destinations = @()
        links        = @()
        cpu_mode     = "auto"
        ui       = [ordered]@{
            docks                  = [ordered]@{}
            hidden_stats           = @()
            recent_sources         = @()
            perf_current_scene_only = $false
            setup_done             = $true
            layout                 = ""
            saved_layouts          = [ordered]@{}
            lock_layout            = $false
            mixer_vertical         = $true
            custom_docks           = @()
            preview_enabled        = $true
            preview_max_fps        = 0
            vertical_preview_detail = 0
            preview_slow_when_inactive = $true
            layout_rev             = 2
            theme                  = "graphite"
            glass                  = 2
            motion                 = 0
            simple_mode            = $false
            advanced_layout        = $null
            ui_scale               = 1.0
            high_contrast          = $false
            meter_patterns         = $false
            tour_done              = $true
            preflight              = $false
            max_fps                = 60
            mixer_collapsed_groups = @()
            check_updates          = $false
        }
        recording_presets = @()
        soundboard = [ordered]@{
            pads           = @()
            duck_db        = 0.0
            duck_channels  = @("mic")
            starters_added = $false
        }
    }
}

# --- Remote control (obs-websocket v5) --------------------------------------

function Close-Remote {
    if ($null -ne $script:Remote.Socket) {
        try { $script:Remote.Socket.Dispose() } catch { }
    }
    $script:Remote.Socket = $null
    $script:Remote.Connected = $false
}

function Receive-RemoteText([int]$TimeoutSec) {
    $ws = $script:Remote.Socket
    if ($null -eq $ws -or $ws.State -ne [System.Net.WebSockets.WebSocketState]::Open) {
        throw "remote socket is not open"
    }
    $buffer = New-Object byte[] 65536
    $stream = [System.IO.MemoryStream]::new()
    $cts = [System.Threading.CancellationTokenSource]::new([TimeSpan]::FromSeconds([Math]::Max(1, $TimeoutSec)))
    try {
        do {
            $segment = [System.ArraySegment[byte]]::new($buffer)
            $result = $ws.ReceiveAsync($segment, $cts.Token).GetAwaiter().GetResult()
            if ($result.MessageType -eq [System.Net.WebSockets.WebSocketMessageType]::Close) {
                throw "remote closed the connection"
            }
            $stream.Write($buffer, 0, $result.Count)
        } until ($result.EndOfMessage)
        return [System.Text.Encoding]::UTF8.GetString($stream.ToArray())
    } finally {
        $stream.Dispose()
        $cts.Dispose()
    }
}

function Send-RemoteText([string]$Text) {
    $ws = $script:Remote.Socket
    if ($null -eq $ws -or $ws.State -ne [System.Net.WebSockets.WebSocketState]::Open) {
        throw "remote socket is not open"
    }
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($Text)
    $segment = [System.ArraySegment[byte]]::new($bytes)
    [void]$ws.SendAsync($segment, [System.Net.WebSockets.WebSocketMessageType]::Text, $true,
        [System.Threading.CancellationToken]::None).GetAwaiter().GetResult()
}

function Connect-Remote {
    if ($script:Remote.Connected) { return $true }
    if (-not (Test-PortOpen $script:Remote.Port 500)) { return $false }

    $ws = [System.Net.WebSockets.ClientWebSocket]::new()
    $cts = [System.Threading.CancellationTokenSource]::new([TimeSpan]::FromSeconds(5))
    try {
        [void]$ws.ConnectAsync([Uri]"ws://127.0.0.1:$($script:Remote.Port)/", $cts.Token).GetAwaiter().GetResult()
        $script:Remote.Socket = $ws
        $helloText = Receive-RemoteText 5
        $hello = $helloText | ConvertFrom-Json
        if ($hello.op -ne 0) { throw "expected Hello (op 0), got op $($hello.op)" }
        if ($null -ne $hello.d.authentication) {
            throw "the remote asked for a password; the soak seeds an empty password on loopback"
        }
        Send-RemoteText (@{ op = 1; d = @{ rpcVersion = 1; eventSubscriptions = 0 } } |
            ConvertTo-Json -Compress)
        $identifiedText = Receive-RemoteText 5
        $identified = $identifiedText | ConvertFrom-Json
        if ($identified.op -ne 2) { throw "expected Identified (op 2), got op $($identified.op)" }
        $script:Remote.Connected = $true
        $script:Remote.LastError = ""
        return $true
    } catch {
        $script:Remote.LastError = $_.Exception.Message
        Close-Remote
        return $false
    } finally {
        $cts.Dispose()
    }
}

function Invoke-Remote([string]$Type, $Data = $null, [int]$TimeoutSec = 0) {
    if (-not $script:Remote.Connected) {
        if (-not (Connect-Remote)) {
            $script:Remote.Failures++
            return [pscustomobject]@{ Ok = $false; Code = -1; Comment = "remote unavailable: $($script:Remote.LastError)"; Data = $null }
        }
    }
    if ($TimeoutSec -le 0) { $TimeoutSec = $RemoteTimeoutSec }

    $id = [guid]::NewGuid().ToString("N")
    $d = [ordered]@{ requestType = $Type; requestId = $id }
    if ($null -ne $Data) { $d.requestData = $Data }
    $text = (@{ op = 6; d = $d } | ConvertTo-Json -Depth 10 -Compress)

    $attempt = 0
    while ($true) {
        try {
            Send-RemoteText $text
            $deadline = (Get-Date).AddSeconds($TimeoutSec)
            while ((Get-Date) -lt $deadline) {
                $remaining = [Math]::Max(1, [int][Math]::Ceiling(($deadline - (Get-Date)).TotalSeconds))
                $replyText = Receive-RemoteText $remaining
                $reply = $replyText | ConvertFrom-Json
                if ($reply.op -eq 5) { continue }
                if ($reply.op -eq 7 -and $reply.d.requestId -eq $id) {
                    $script:Remote.Requests++
                    return [pscustomobject]@{
                        Ok      = [bool]$reply.d.requestStatus.result
                        Code    = [int]$reply.d.requestStatus.code
                        Comment = [string]$reply.d.requestStatus.comment
                        Data    = $reply.d.responseData
                    }
                }
            }
            throw "no reply to $Type within $TimeoutSec s"
        } catch {
            $script:Remote.LastError = $_.Exception.Message
            $script:Remote.Disconnects++
            Close-Remote
            if ($attempt -eq 0 -and (Connect-Remote)) {
                $attempt++
                continue
            }
            $script:Remote.Failures++
            return [pscustomobject]@{ Ok = $false; Code = -1; Comment = $_.Exception.Message; Data = $null }
        }
    }
}

function Update-RemoteScenes {
    $reply = Invoke-Remote "GetSceneList"
    if (-not $reply.Ok) { return $false }
    $names = @($reply.Data.scenes | ForEach-Object { [string]$_.sceneName })
    if ($names.Count -eq 0) { return $false }
    $script:Remote.SceneNames = $names
    $script:Remote.CurrentScene = [string]$reply.Data.currentProgramSceneName
    return $true
}

# --- Native helpers ---------------------------------------------------------

$nativeSource = @'
using System;
using System.Text;
using System.Runtime.InteropServices;

public static class FerrousSoakAppNative
{
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)]
    public struct MOUSEINPUT
    {
        public int dx;
        public int dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct KEYBDINPUT
    {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public IntPtr dwExtraInfo;
    }

    [StructLayout(LayoutKind.Explicit)]
    public struct INPUTUNION
    {
        [FieldOffset(0)] public MOUSEINPUT mi;
        [FieldOffset(0)] public KEYBDINPUT ki;
        [FieldOffset(0)] public long padding;
    }

    [StructLayout(LayoutKind.Sequential)]
    public struct INPUT
    {
        public uint type;
        public INPUTUNION u;
    }

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc callback, IntPtr lParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowTextW(IntPtr hWnd, StringBuilder text, int maxCount);
    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern bool IsHungAppWindow(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll", SetLastError = true)]
    public static extern uint SendInput(uint nInputs, INPUT[] inputs, int cbSize);

    public const uint WM_CLOSE = 0x0010;
    public const uint INPUT_KEYBOARD = 1;
    public const uint KEYEVENTF_KEYUP = 0x0002;

    private static INPUT Key(ushort vk, bool up)
    {
        INPUT i = new INPUT();
        i.type = INPUT_KEYBOARD;
        i.u.ki.wVk = vk;
        i.u.ki.wScan = 0;
        i.u.ki.dwFlags = up ? KEYEVENTF_KEYUP : 0;
        return i;
    }

    public static bool SendCombo(ushort[] keys)
    {
        if (keys == null || keys.Length == 0) return false;
        INPUT[] inputs = new INPUT[keys.Length * 2];
        int n = 0;
        for (int i = 0; i < keys.Length; i++) inputs[n++] = Key(keys[i], false);
        for (int i = keys.Length - 1; i >= 0; i--) inputs[n++] = Key(keys[i], true);
        return SendInput((uint)n, inputs, Marshal.SizeOf(typeof(INPUT))) == (uint)n;
    }

    public static bool SendRecordingHotkey()
    {
        ushort vk = 0x7B; // F12
        INPUT[] inputs = new INPUT[6];
        int n = 0;
        inputs[n++] = Key(0x11, false); // Ctrl
        inputs[n++] = Key(0x12, false); // Alt
        inputs[n++] = Key(0x10, false); // Shift
        inputs[n++] = Key(vk, false);
        inputs[n++] = Key(vk, true);
        inputs[n++] = Key(0x10, true);
        // Alt/Ctrl/Shift releases are not strictly needed for RegisterHotKey, but send them so a
        // stuck modifier cannot leak into the rest of the session.
        INPUT[] full = new INPUT[9];
        Array.Copy(inputs, full, n);
        full[n++] = Key(0x12, true);
        full[n++] = Key(0x11, true);
        full[n++] = Key(0x00, true); // no-op release slot kept for symmetry
        INPUT[] trimmed = new INPUT[n - 1];
        Array.Copy(full, trimmed, n - 1);
        return SendInput((uint)trimmed.Length, trimmed, Marshal.SizeOf(typeof(INPUT))) == (uint)trimmed.Length;
    }
}
'@

if (-not ("FerrousSoakAppNative" -as [type])) {
    Add-Type -TypeDefinition $nativeSource -Language CSharp
}

$script:WindowList = $null

function Get-VisibleWindows {
    $script:WindowList = [System.Collections.Generic.List[object]]::new()
    $callback = {
        param([IntPtr]$hWnd, [IntPtr]$lParam)
        if ([FerrousSoakAppNative]::IsWindowVisible($hWnd)) {
            $text = [System.Text.StringBuilder]::new(512)
            [void][FerrousSoakAppNative]::GetWindowTextW($hWnd, $text, 512)
            if ($text.Length -gt 0) {
                $rect = New-Object FerrousSoakAppNative+RECT
                [void][FerrousSoakAppNative]::GetWindowRect($hWnd, [ref]$rect)
                $processId = [uint32]0
                [void][FerrousSoakAppNative]::GetWindowThreadProcessId($hWnd, [ref]$processId)
                $script:WindowList.Add([pscustomobject]@{
                        Handle    = $hWnd
                        Title     = $text.ToString()
                        ProcessId = $processId
                        Width     = $rect.Right - $rect.Left
                        Height    = $rect.Bottom - $rect.Top
                    })
            }
        }
        return $true
    }
    [void][FerrousSoakAppNative]::EnumWindows($callback, [IntPtr]::Zero)
    return $script:WindowList
}

function Find-AppWindow([int]$ProcessId) {
    $window = Get-VisibleWindows |
        Where-Object { $_.ProcessId -eq $ProcessId } |
        Sort-Object { $_.Width * $_.Height } -Descending |
        Select-Object -First 1
    if ($window) { return [IntPtr]$window.Handle }
    return [IntPtr]::Zero
}

function Test-AppAlive {
    if ($script:AppId -le 0) { return $false }
    return [bool](Get-Process -Id $script:AppId -ErrorAction SilentlyContinue)
}

# Parses "Ctrl+Alt+Shift+F12" into virtual-key codes (Ctrl/Alt/Shift/Win, F1..F12, A..Z, 0..9).
function Convert-HotkeyToVks([string]$Keys) {
    $modifiers = @{ ctrl = 0x11; control = 0x11; alt = 0x12; shift = 0x10; win = 0x5B; super = 0x5B }
    $vks = [System.Collections.Generic.List[uint16]]::new()
    foreach ($part in ($Keys -split '\+')) {
        $p = $part.Trim().ToLowerInvariant()
        if (-not $p) { continue }
        if ($modifiers.ContainsKey($p)) { $vks.Add([uint16]$modifiers[$p]); continue }
        if ($p -match '^f([1-9]|1[0-2])$') { $vks.Add([uint16](0x70 + [int]$Matches[1] - 1)); continue }
        if ($p -match '^[a-z]$') { $vks.Add([uint16]([int][char]$p.ToUpperInvariant())); continue }
        if ($p -match '^\d$') { $vks.Add([uint16](0x30 + [int]$p)); continue }
        throw "unsupported hotkey part '$part' in '$Keys'"
    }
    return , $vks.ToArray()
}

# Presses one global hotkey chord with SendInput. The app registers it with RegisterHotKey, so it
# fires whether or not the window has focus (this harness never needs to steal focus).
function Send-Hotkey([string]$Keys) {
    try {
        $vks = Convert-HotkeyToVks $Keys
        if ($vks.Count -eq 0) { return $false }
        return [FerrousSoakAppNative]::SendCombo([uint16[]]$vks)
    } catch {
        $script:HotkeyFailures.Add("$Keys ($_)")
        return $false
    }
}

function Send-RecordingHotkey {
    return Send-Hotkey $script:Hotkeys.Recording
}

# --- Logs -------------------------------------------------------------------

function Get-LatestMatch([string]$Path, [string]$Pattern) {
    $text = Read-TailText $Path 262144
    if (-not $text) { return $null }
    $matches = [regex]::Matches($text, $Pattern)
    if ($matches.Count -eq 0) { return $null }
    return $matches[$matches.Count - 1].Value
}

function Initialize-LogCounters {
    $script:LogOffsets.Qt = Get-FileLength $script:QtStderr
    $script:LogOffsets.Engine = Get-FileLength (Get-EngineLogPath)
    $script:LogCountersReady = $true
    $script:LogCounters = @{
        AcquireTimeouts   = 0
        AcquireLast       = 0
        SharedStalls      = 0
        DeviceLosses      = 0
        QueueOverflows    = 0
        QueueOverflowLast = 0
        LayoutSaves       = 0
        EpochChanges      = 0
        LuidMismatches    = 0
        D3dErrors         = 0
        PerfMissed        = 0
        PerfWindows       = 0
        TransitionWindows = 0
    }
}

function Update-LogCounters {
    if (-not $script:LogCountersReady) { return }

    $qt = Read-TextFrom $script:QtStderr $script:LogOffsets.Qt
    $script:LogOffsets.Qt = $qt.Offset
    if ($qt.Text) {
        $script:LogCounters.AcquireTimeouts += ([regex]::Matches($qt.Text, 'AcquireSync\(1\) timed out')).Count
        $m = [regex]::Matches($qt.Text, 'timeouts=(\d+)')
        if ($m.Count -gt 0) {
            $script:LogCounters.AcquireLast = [int]$m[$m.Count - 1].Groups[1].Value
        }
        $script:LogCounters.SharedStalls += ([regex]::Matches($qt.Text, 'stalled')).Count
        $script:LogCounters.LayoutSaves += ([regex]::Matches($qt.Text, '\[layout\] saved')).Count
        $script:LogCounters.EpochChanges += ([regex]::Matches($qt.Text, 'engine epoch changed')).Count
        $script:LogCounters.LuidMismatches += ([regex]::Matches($qt.Text, 'LUID mismatch')).Count
        $script:LogCounters.D3dErrors += ([regex]::Matches($qt.Text, 'D3D11 error')).Count
        $qm = [regex]::Matches($qt.Text, 'FFI event queue overflow:\s*(\d+)')
        if ($qm.Count -gt 0) {
            $script:LogCounters.QueueOverflows += $qm.Count
            $script:LogCounters.QueueOverflowLast = [int]$qm[$qm.Count - 1].Groups[1].Value
        }
    }

    $enginePath = Get-EngineLogPath
    if ($enginePath -ne $script:EngineLogPath) {
        $script:EngineLogPath = $enginePath
        $script:LogOffsets.Engine = 0
    }
    $engine = Read-TextFrom $enginePath $script:LogOffsets.Engine
    $script:LogOffsets.Engine = $engine.Offset
    if ($engine.Text) {
        $script:LogCounters.DeviceLosses += ([regex]::Matches($engine.Text, 'GPU device lost')).Count
        $script:LogCounters.TransitionWindows += ([regex]::Matches($engine.Text, 'perf:[^\r\n]*scene transition')).Count
        foreach ($perf in [regex]::Matches($engine.Text, 'perf:\s*[\d.]+ fps[^\r\n]*missed (\d+)')) {
            $script:LogCounters.PerfWindows++
            $script:LogCounters.PerfMissed += [int]$perf.Groups[1].Value
        }
    }
}

# --- GPU / process sampling -------------------------------------------------

function Get-GpuSample {
    if (-not $script:NvidiaSmi) {
        return [pscustomobject]@{ TotalMb = $null; ProcMb = $null; UtilPct = $null }
    }
    $total = $null
    $util = $null
    $procMb = $null
    try {
        $line = (& $script:NvidiaSmi --query-gpu=memory.used,utilization.gpu --format=csv,noheader,nounits 2>$null |
            Select-Object -First 1)
        if ($line -and $line -match '^\s*(\d+)\s*,\s*(\d+)\s*$') {
            $total = [double]$Matches[1]
            $util = [double]$Matches[2]
        }
        $apps = @(& $script:NvidiaSmi --query-compute-apps=pid,used_memory --format=csv,noheader,nounits 2>$null)
        $sum = 0.0
        $found = $false
        foreach ($row in $apps) {
            if ($row -match '^\s*(\d+)\s*,\s*(\d+)\s*$' -and [int]$Matches[1] -eq $script:AppId) {
                $sum += [double]$Matches[2]
                $found = $true
            }
        }
        if ($found) { $procMb = $sum }
        $script:GpuFailures = 0
    } catch {
        $script:GpuFailures++
        if ($script:GpuFailures -ge 3) {
            Add-Note "nvidia-smi stopped answering; GPU memory will be reported as n/a for the rest of the run"
            $script:NvidiaSmi = $null
        }
    }
    return [pscustomobject]@{ TotalMb = $total; ProcMb = $procMb; UtilPct = $util }
}

function Get-PreviewSnapshot {
    $fps = $null
    $frames = $null
    $path = $null
    $active = $null
    $childFps = $null
    $childFrames = $null
    $uiMaxGap = $null

    $line = Get-LatestMatch $script:QtStderr '\[shared-preview-stats\][^\r\n]*'
    if ($line) {
        $m = [regex]::Match($line, 'fps=([\d.]+)\s+frames=(\d+).*?active=(\d)')
        if ($m.Success) {
            $fps = [double]$m.Groups[1].Value
            $frames = [long]$m.Groups[2].Value
            $active = [int]$m.Groups[3].Value
        }
        $p = [regex]::Match($line, 'path=(.*?)\s+fps=')
        if ($p.Success) { $path = $p.Groups[1].Value.Trim() }
    }
    $child = Get-LatestMatch $script:QtStderr '\[preview-stats\][^\r\n]*'
    if ($child) {
        $m = [regex]::Match($child, 'childFPS=([\d.]+)\s+frames=(\d+)\s+uiMaxGap=([\d.]+)')
        if ($m.Success) {
            $childFps = [double]$m.Groups[1].Value
            $childFrames = [long]$m.Groups[2].Value
            $uiMaxGap = [double]$m.Groups[3].Value
        }
    }
    $engineFps = $null
    $engineMissed = $null
    $perf = Get-LatestMatch (Get-EngineLogPath) 'perf:\s*[\d.]+ fps[^\r\n]*'
    if ($perf) {
        $m = [regex]::Match($perf, 'perf:\s*([\d.]+) fps,.*?missed (\d+)')
        if ($m.Success) {
            $engineFps = [double]$m.Groups[1].Value
            $engineMissed = [int]$m.Groups[2].Value
        }
    }
    return [pscustomobject]@{
        PreviewFps    = $fps
        PreviewFrames = $frames
        PreviewPath   = $path
        PreviewActive = $active
        ChildFps      = $childFps
        ChildFrames   = $childFrames
        UiMaxGapMs    = $uiMaxGap
        EngineFps     = $engineFps
        EngineMissed  = $engineMissed
    }
}

$script:CsvHeader = "elapsed_s,wall_iso,event,cycle,cpu_pct,cpu_seconds,working_set_mb,private_mb,handles,threads,gpu_total_mb,gpu_proc_mb,gpu_util_pct,remote_fps,render_skipped,render_ms,output_skipped,preview_fps,preview_frames,preview_path,preview_active,child_fps,child_frames,ui_max_gap_ms,engine_fps,engine_missed_window,acquire_timeouts,shared_stalls,device_losses,queue_overflows,layout_saves,window_hung"

function Add-CsvRow([string]$Event, $Cycle, $SampleRow) {
    if (-not $script:Csv) { return }
    $fields = @(
        $SampleRow.ElapsedSec, $SampleRow.WallIso, $Event, $Cycle,
        $SampleRow.CpuPct, $SampleRow.CpuSeconds, $SampleRow.WorkingSetMb, $SampleRow.PrivateMb,
        $SampleRow.Handles, $SampleRow.Threads, $SampleRow.GpuTotalMb, $SampleRow.GpuProcMb,
        $SampleRow.GpuUtilPct, $SampleRow.RemoteFps, $SampleRow.RenderSkipped, $SampleRow.RenderMs,
        $SampleRow.OutputSkipped, $SampleRow.PreviewFps, $SampleRow.PreviewFrames, $SampleRow.PreviewPath,
        $SampleRow.PreviewActive, $SampleRow.ChildFps, $SampleRow.ChildFrames, $SampleRow.UiMaxGapMs,
        $SampleRow.EngineFps, $SampleRow.EngineMissedWindow, $SampleRow.AcquireTimeouts,
        $SampleRow.SharedStalls, $SampleRow.DeviceLosses, $SampleRow.QueueOverflows,
        $SampleRow.LayoutSaves, $SampleRow.WindowHung
    )
    $line = ($fields | ForEach-Object { Csv-Field $_ }) -join ","
    $script:Csv.WriteLine($line)
}

function New-BlankSampleRow([string]$Event, $Cycle) {
    $now = Now-Ms
    return [pscustomobject]@{
        WallMs = $now
        ElapsedSec = Round-Num (($now - $script:StartWall) / 1000.0) 2
        WallIso = (Get-Date).ToString("o")
        CpuPct = $null; CpuSeconds = $null; WorkingSetMb = $null; PrivateMb = $null
        Handles = $null; Threads = $null; GpuTotalMb = $null; GpuProcMb = $null; GpuUtilPct = $null
        RemoteFps = $null; RenderSkipped = $null; RenderMs = $null; OutputSkipped = $null
        PreviewFps = $null; PreviewFrames = $null; PreviewPath = $null; PreviewActive = $null
        ChildFps = $null; ChildFrames = $null; UiMaxGapMs = $null
        EngineFps = $null; EngineMissedWindow = $null
        AcquireTimeouts = if ($script:LogCountersReady) { $script:LogCounters.AcquireLast } else { $null }
        SharedStalls = if ($script:LogCountersReady) { $script:LogCounters.SharedStalls } else { $null }
        DeviceLosses = if ($script:LogCountersReady) { $script:LogCounters.DeviceLosses } else { $null }
        QueueOverflows = if ($script:LogCountersReady) { $script:LogCounters.QueueOverflows } else { $null }
        LayoutSaves = if ($script:LogCountersReady) { $script:LogCounters.LayoutSaves } else { $null }
        WindowHung = $null
    }
}

function Sample-Once([string]$Event = "sample") {
    $wall = Now-Ms
    $elapsed = Round-Num (($wall - $script:StartWall) / 1000.0) 2

    $cpuPct = $null
    $cpuSec = $null
    $wsMb = $null
    $privMb = $null
    $handles = $null
    $threads = $null
    $proc = Get-Process -Id $script:AppId -ErrorAction SilentlyContinue
    if ($proc) {
        try {
            $cpuSec = [double]$proc.TotalProcessorTime.TotalSeconds
            if ($null -ne $script:LastCpuSample -and $wall -gt $script:LastCpuSample.Ms) {
                $seconds = ($wall - $script:LastCpuSample.Ms) / 1000.0
                if ($seconds -gt 0) {
                    $cpuPct = Round-Num (($cpuSec - $script:LastCpuSample.Cpu) / $seconds /
                        [Math]::Max(1, [Environment]::ProcessorCount) * 100.0) 1
                }
            }
            $script:LastCpuSample = @{ Ms = $wall; Cpu = $cpuSec }
            $wsMb = Round-Num ($proc.WorkingSet64 / 1MB) 1
            $privMb = Round-Num ($proc.PrivateMemorySize64 / 1MB) 1
            $handles = [int]$proc.HandleCount
            $threads = [int]$proc.Threads.Count
        } catch { }
    }

    $gpu = Get-GpuSample
    if ($script:LogCountersReady) { Update-LogCounters }
    $preview = Get-PreviewSnapshot

    $remoteFps = $null
    $renderSkipped = $null
    $renderMs = $null
    $outputSkipped = $null
    if ($script:Remote.Connected) {
        $stats = Invoke-Remote "GetStats"
        if ($stats.Ok) {
            $script:Remote.LastStats = $stats.Data
            $remoteFps = $stats.Data.activeFps
            $renderSkipped = $stats.Data.renderSkippedFrames
            $renderMs = $stats.Data.averageFrameRenderTime
            $outputSkipped = $stats.Data.outputSkippedFrames
        }
    }

    $hung = $false
    if ($script:AppWindow -ne [IntPtr]::Zero) {
        try { $hung = [bool][FerrousSoakAppNative]::IsHungAppWindow($script:AppWindow) } catch { }
    }

    $row = [pscustomobject]@{
        WallMs            = $wall
        ElapsedSec        = $elapsed
        WallIso           = (Get-Date).ToString("o")
        CpuPct            = $cpuPct
        CpuSeconds        = Round-Num $cpuSec 2
        WorkingSetMb      = $wsMb
        PrivateMb         = $privMb
        Handles           = $handles
        Threads           = $threads
        GpuTotalMb        = $gpu.TotalMb
        GpuProcMb         = $gpu.ProcMb
        GpuUtilPct        = $gpu.UtilPct
        RemoteFps         = $remoteFps
        RenderSkipped     = $renderSkipped
        RenderMs          = $renderMs
        OutputSkipped     = $outputSkipped
        PreviewFps        = $preview.PreviewFps
        PreviewFrames     = $preview.PreviewFrames
        PreviewPath       = $preview.PreviewPath
        PreviewActive     = $preview.PreviewActive
        ChildFps          = $preview.ChildFps
        ChildFrames       = $preview.ChildFrames
        UiMaxGapMs        = $preview.UiMaxGapMs
        EngineFps         = $preview.EngineFps
        EngineMissedWindow = $preview.EngineMissed
        AcquireTimeouts   = if ($script:LogCountersReady) { $script:LogCounters.AcquireLast } else { $null }
        SharedStalls      = if ($script:LogCountersReady) { $script:LogCounters.SharedStalls } else { $null }
        DeviceLosses      = if ($script:LogCountersReady) { $script:LogCounters.DeviceLosses } else { $null }
        QueueOverflows    = if ($script:LogCountersReady) { $script:LogCounters.QueueOverflows } else { $null }
        LayoutSaves       = if ($script:LogCountersReady) { $script:LogCounters.LayoutSaves } else { $null }
        WindowHung        = [int]$hung
    }
    $script:Samples.Add($row)
    Add-CsvRow $Event $null $row
    $script:NextSampleAt = $wall + $SampleSeconds * 1000
    return $row
}

function Check-WindowHung {
    if ($script:AppWindow -eq [IntPtr]::Zero) { return }
    $hung = $false
    try { $hung = [bool][FerrousSoakAppNative]::IsHungAppWindow($script:AppWindow) } catch { }
    if ($hung) {
        if ($script:HungSince -eq 0) { $script:HungSince = Now-Ms }
        $span = (Now-Ms) - $script:HungSince
        if ($span -gt $script:MaxHungSpanMs) { $script:MaxHungSpanMs = $span }
    } else {
        $script:HungSince = 0
    }
}

function Wait-WithSampling([double]$Seconds, [string]$Event) {
    $end = (Now-Ms) + [long]($Seconds * 1000)
    while ((Now-Ms) -lt $end) {
        if (-not (Test-AppAlive)) { break }
        if ((Now-Ms) -ge $script:NextSampleAt) { [void](Sample-Once $Event) }
        Check-WindowHung
        Start-Sleep -Milliseconds 200
    }
}

# --- Recording --------------------------------------------------------------

$script:RecordExtensions = @(".mkv", ".mp4", ".mov", ".flv", ".ts")

function Get-RecordingSet([string]$Folder) {
    $set = @{}
    if (Test-Path -LiteralPath $Folder) {
        foreach ($file in @(Get-ChildItem -LiteralPath $Folder -File -Force -ErrorAction SilentlyContinue)) {
            if ($script:RecordExtensions -contains $file.Extension.ToLowerInvariant()) {
                $set[$file.FullName.ToLowerInvariant()] = $true
            }
        }
    }
    return $set
}

function Get-NewRecordingFiles([string]$Folder, $Before, [datetime]$Since) {
    $new = [System.Collections.Generic.List[object]]::new()
    if (-not (Test-Path -LiteralPath $Folder)) { return @() }
    foreach ($file in @(Get-ChildItem -LiteralPath $Folder -File -Force -ErrorAction SilentlyContinue)) {
        if ($script:RecordExtensions -notcontains $file.Extension.ToLowerInvariant()) { continue }
        if ($Before.ContainsKey($file.FullName.ToLowerInvariant())) { continue }
        if ($file.LastWriteTime -lt $Since.AddSeconds(-5)) { continue }
        $new.Add($file)
    }
    return @($new | Sort-Object LastWriteTime)
}

function Wait-FilesStable($Files, [int]$TimeoutSeconds) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    $last = @{}
    $stable = 0
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        $allGood = $true
        $sizes = @{}
        foreach ($file in $Files) {
            $item = Get-Item -LiteralPath $file.FullName -ErrorAction SilentlyContinue
            if (-not $item -or $item.Length -le 0) { $allGood = $false; break }
            $sizes[$file.FullName] = $item.Length
            if (-not $last.ContainsKey($file.FullName) -or $last[$file.FullName] -ne $item.Length) {
                $allGood = $false
            }
        }
        if ($allGood) { $stable++ } else { $stable = 0 }
        $last = $sizes
        if ($stable -ge 3) { break }
    }
    return $Files
}

function Invoke-Probe([string]$Path) {
    $item = Get-Item -LiteralPath $Path -ErrorAction SilentlyContinue
    $bytes = if ($item) { $item.Length } else { 0 }
    if (-not $script:Ffprobe) {
        return [pscustomobject]@{
            Probed = $false; DurationSec = $null; VideoSpanSec = $null; AudioSpanSec = $null
            VideoStreams = $null; AudioStreams = $null; Bytes = $bytes; Error = "ffprobe not available"
        }
    }
    try {
        $text = & $script:Ffprobe -v error -show_entries "format=duration,size:stream=codec_type,duration" -of json $Path 2>$null | Out-String
        if ($LASTEXITCODE -ne 0 -or -not $text.Trim()) {
            return [pscustomobject]@{
                Probed = $false; DurationSec = $null; VideoSpanSec = $null; AudioSpanSec = $null
                VideoStreams = $null; AudioStreams = $null; Bytes = $bytes; Error = "ffprobe exit $LASTEXITCODE"
            }
        }
        $doc = $text | ConvertFrom-Json
        $duration = $null
        if ($doc.format -and $doc.format.duration) { $duration = [double]$doc.format.duration }
        if ($null -eq $duration) {
            $durations = @($doc.streams | ForEach-Object {
                    if ($_.duration) { [double]$_.duration }
                })
            if ($durations.Count -gt 0) {
                $duration = ($durations | Measure-Object -Maximum).Maximum
            }
        }
        $video = @($doc.streams | Where-Object { $_.codec_type -eq "video" }).Count
        $audio = @($doc.streams | Where-Object { $_.codec_type -eq "audio" }).Count
        # Player-style lengths: the container duration is whichever stream is longest (normally
        # the audio), so the video's own last packet is what shows whether the picture kept time.
        $videoSpan = if ($video -ge 1) { Get-LastPacketPts $Path "v:0" } else { $null }
        $audioSpan = if ($audio -ge 1) { Get-LastPacketPts $Path "a:0" } else { $null }
        return [pscustomobject]@{
            Probed = $null -ne $duration
            DurationSec = $duration
            VideoSpanSec = $videoSpan
            AudioSpanSec = $audioSpan
            VideoStreams = $video
            AudioStreams = $audio
            Bytes = $bytes
            Error = if ($null -eq $duration) { "no duration in ffprobe output" } else { "" }
        }
    } catch {
        return [pscustomobject]@{
            Probed = $false; DurationSec = $null; VideoSpanSec = $null; AudioSpanSec = $null
            VideoStreams = $null; AudioStreams = $null; Bytes = $bytes; Error = $_.Exception.Message
        }
    }
}

# Last displayed packet timestamp of one stream, in seconds (null when the file has none).
function Get-LastPacketPts([string]$Path, [string]$Stream) {
    if (-not $script:Ffprobe) { return $null }
    try {
        $lines = & $script:Ffprobe -v error -select_streams $Stream -show_entries "packet=pts_time" -of "csv=p=0" $Path 2>$null
        $max = $null
        foreach ($line in @($lines)) {
            $value = ([string]$line).Trim().TrimEnd(',')
            if (-not $value) { continue }
            $n = 0.0
            if ([double]::TryParse($value, [Globalization.NumberStyles]::Float, $inv, [ref]$n)) {
                if ($null -eq $max -or $n -gt $max) { $max = $n }
            }
        }
        return $max
    } catch { return $null }
}

# One `output stop:` line per finished output, from the engine log:
#   output stop: file <path> status=stopped bytes=.. frames=.. skipped=.. elapsed=..s drift=..ms audio_drops=N
# `drift` is the video timeline minus the audio (ferrous-output's `Output::stop_report`), and
# `audio_drops` counts 10 ms chunks the mixer discarded for that output because it fell behind.
function Get-OutputStops {
    $path = Get-EngineLogPath
    if (-not (Test-Path -LiteralPath $path)) { return @() }
    # The whole file: the sampling loop advances `LogOffsets.Engine` as it reads, so an offset
    # would start past the stops. Scope by the recording paths instead (only this run's files are
    # in `$script:Recordings`).
    $text = (Read-TextFrom $path 0).Text
    $list = [System.Collections.Generic.List[object]]::new()
    foreach ($line in ($text -split "`r?`n")) {
        $m = [regex]::Match($line, 'output stop: file (.*?) status=(\S+) .*?drift=(\S+) audio_drops=(\d+)')
        if (-not $m.Success) { continue }
        $drift = if ($m.Groups[3].Value -eq "n/a") { $null } else { [double]$m.Groups[3].Value.TrimEnd('m', 's') }
        $list.Add([pscustomobject]@{
            File       = $m.Groups[1].Value.Trim()
            Status     = $m.Groups[2].Value
            DriftMs    = $drift
            AudioDrops = [int]$m.Groups[4].Value
        })
    }
    return @($list)
}

function Add-RecordingEntry([int]$Cycle, [string]$Kind, $File) {
    $probe = Invoke-Probe $File.FullName
    $videoSpan = $probe.VideoSpanSec
    $entry = [pscustomobject]@{
        Cycle       = $Cycle
        Kind        = $Kind
        File        = $File.FullName
        Name        = $File.Name
        Bytes       = $probe.Bytes
        Probed      = $probe.Probed
        DurationSec = $probe.DurationSec
        DeltaPct    = if ($null -ne $probe.DurationSec) {
            Round-Num ([Math]::Abs($probe.DurationSec - $RecordSeconds) / [Math]::Max(1, $RecordSeconds) * 100.0) 2
        } else { $null }
        VideoSpanSec = $videoSpan
        AudioSpanSec = $probe.AudioSpanSec
        VideoDeltaPct = if ($null -ne $videoSpan) {
            Round-Num ([Math]::Abs($videoSpan - $RecordSeconds) / [Math]::Max(1, $RecordSeconds) * 100.0) 2
        } else { $null }
        DriftMs     = $null
        AudioDrops  = $null
        VideoStreams = $probe.VideoStreams
        AudioStreams = $probe.AudioStreams
        Error        = $probe.Error
    }
    $script:Recordings.Add($entry)
    return $entry
}

# Attaches the engine's own stop line to each recording (path match), once the run is over.
function Add-OutputStopFacts {
    $stops = @(Get-OutputStops)
    if ($stops.Count -eq 0) { return }
    $byPath = @{}
    foreach ($stop in $stops) {
        try { $byPath[[IO.Path]::GetFullPath($stop.File).ToLowerInvariant()] = $stop } catch { }
    }
    foreach ($recording in $script:Recordings) {
        $key = $recording.File.ToLowerInvariant()
        if (-not $byPath.ContainsKey($key)) { continue }
        $stop = $byPath[$key]
        $recording.DriftMs = $stop.DriftMs
        $recording.AudioDrops = $stop.AudioDrops
    }
    $script:OutputStops = $stops
}

function Invoke-RecordCycle([int]$Cycle) {
    $script:Numbers.recordCycles++
    $script:Numbers.recordingExpectedFiles += $(if ($NoVerticalRecord) { 1 } else { 2 })

    $method = $RecordVia
    if ($RecordVia -eq "alternate") {
        $method = if (($script:Numbers.recordCycles % 2) -eq 0) { "remote" } else { "hotkey" }
    }
    if ($method -eq "remote" -and -not $script:Remote.Connected) { $method = "hotkey" }

    $before = Get-RecordingSet $script:RecordFolder
    $since = Get-Date
    $active = $false
    $recordStartWall = 0
    $remoteStarted = $false

    if ($method -eq "remote") {
        $reply = Invoke-Remote "StartRecord"
        if ($reply.Ok) {
            $remoteStarted = $true
            $wait = (Get-Date).AddSeconds(20)
            while ((Get-Date) -lt $wait) {
                $status = Invoke-Remote "GetRecordStatus"
                if ($status.Ok -and $status.Data.outputActive -eq $true) {
                    $active = $true
                    $recordStartWall = Now-Ms
                    break
                }
                Wait-WithSampling 1 "record-start"
            }
            if (-not $active) {
                $null = Invoke-Remote "StopRecord" -TimeoutSec 10
                $script:RecordFailures.Add("cycle ${Cycle}: StartRecord returned OK but the output never became active")
            }
        } else {
            Add-Note "cycle ${Cycle}: remote StartRecord failed ($($reply.Code) $($reply.Comment)); trying the global hotkey"
            $method = "hotkey"
        }
    }

    if ($method -eq "hotkey") {
        if (-not (Send-RecordingHotkey)) {
            $script:RecordFailures.Add("cycle ${Cycle}: SendInput could not send the recording hotkey")
            return
        }
        $wait = (Get-Date).AddSeconds(25)
        while ((Get-Date) -lt $wait) {
            $seen = Get-NewRecordingFiles $script:RecordFolder $before $since
            if ($seen.Count -gt 0) {
                $active = $true
                # The file is opened when the encoder starts, so its creation time is the true
                # recording start; using detection time would over-record by the poll latency.
                $first = @($seen | Sort-Object CreationTime | Select-Object -First 1)[0]
                $age = ((Get-Date) - $first.CreationTime).TotalSeconds
                $recordStartWall = (Now-Ms) - [long]([Math]::Max(0.0, $age) * 1000)
                break
            }
            Wait-WithSampling 1 "record-start"
        }
        if (-not $active) {
            $script:RecordFailures.Add("cycle ${Cycle}: no recording file appeared within 25 s of the hotkey")
            return
        }
    }

    if (-not $active) { return }

    # Wait the requested duration. On the remote path the engine's own outputDuration is the clock;
    # the wall-clock cap stops a stuck status read from doubling the cycle.
    $wallDeadline = (Get-Date).AddSeconds($RecordSeconds + 15)
    while ((Get-Date) -lt $wallDeadline) {
        $remaining = $RecordSeconds - (((Now-Ms) - $recordStartWall) / 1000.0)
        if ($remaining -le 0) { break }
        if ($method -eq "remote" -and $script:Remote.Connected) {
            $status = Invoke-Remote "GetRecordStatus"
            if ($status.Ok -and $status.Data.outputActive -eq $false) { break }
            if ($status.Ok -and $null -ne $status.Data.outputDuration -and
                [double]$status.Data.outputDuration -ge ($RecordSeconds * 1000)) { break }
        }
        Wait-WithSampling ([Math]::Min(1.0, $remaining)) "record"
    }

    if ($method -eq "remote" -and $script:Remote.Connected) {
        $reply = Invoke-Remote "StopRecord" -TimeoutSec 15
        if (-not $reply.Ok) {
            Add-Note "cycle ${Cycle}: remote StopRecord failed ($($reply.Code) $($reply.Comment)); sending the hotkey"
            [void](Send-RecordingHotkey)
        }
        $wait = (Get-Date).AddSeconds(30)
        while ((Get-Date) -lt $wait) {
            $status = Invoke-Remote "GetRecordStatus"
            if (-not $status.Ok -or $status.Data.outputActive -eq $false) { break }
            Start-Sleep -Milliseconds 500
        }
    } else {
        [void](Send-RecordingHotkey)
    }

    $files = @(Get-NewRecordingFiles $script:RecordFolder $before $since)
    if ($files.Count -eq 0) {
        $wait = (Get-Date).AddSeconds(20)
        while ((Get-Date) -lt $wait -and $files.Count -eq 0) {
            Start-Sleep -Milliseconds 500
            $files = @(Get-NewRecordingFiles $script:RecordFolder $before $since)
        }
    }
    if ($files.Count -eq 0) {
        $script:RecordFailures.Add("cycle ${Cycle}: recording stopped but no new file appeared in $($script:RecordFolder)")
        return
    }
    $files = @(Wait-FilesStable $files 30)

    $main = @($files | Where-Object { $_.Name -notmatch '-vertical\.' })
    $vertical = @($files | Where-Object { $_.Name -match '-vertical\.' })
    foreach ($file in $main) { [void](Add-RecordingEntry $Cycle "main" $file) }
    foreach ($file in $vertical) { [void](Add-RecordingEntry $Cycle "vertical" $file) }

    if ($NoVerticalRecord) {
        if ($main.Count -eq 0) {
            $script:RecordFailures.Add("cycle ${Cycle}: no main recording file")
        }
    } else {
        if ($main.Count -eq 0) { $script:RecordFailures.Add("cycle ${Cycle}: no main recording file") }
        if ($vertical.Count -eq 0) { $script:RecordFailures.Add("cycle ${Cycle}: no vertical companion file") }
    }
    Write-Step ("cycle {0}: recorded {1} file(s) for {2} s ({3})" -f
        $Cycle, $files.Count, $RecordSeconds, (($files | ForEach-Object { $_.Name }) -join ", "))
}

# --- Replay soak ------------------------------------------------------------

# Collects the clips this burst wrote: everything in the recording folder whose name starts with
# "Replay " and that was not there before.
function Get-NewReplayClips($Before) {
    $clips = [System.Collections.Generic.List[object]]::new()
    if (-not (Test-Path -LiteralPath $script:RecordFolder)) { return @() }
    foreach ($file in @(Get-ChildItem -LiteralPath $script:RecordFolder -File -Force -ErrorAction SilentlyContinue)) {
        if ($script:RecordExtensions -notcontains $file.Extension.ToLowerInvariant()) { continue }
        if ($Before.ContainsKey($file.FullName.ToLowerInvariant())) { continue }
        if ($file.Name -notmatch '^Replay ') { continue }
        $clips.Add($file)
    }
    return @($clips | Sort-Object Name)
}

function Invoke-ReplayCycle([int]$Cycle) {
    if ($ReplayPreset -ne "soak") { return }
    $script:Numbers.replayRuns++
    $perSave = if ($script:ReplayVerticalRequested) { 2 } else { 1 }
    $saves = 0
    # What is already on disk, so only this burst's clips are judged.
    $before = Get-RecordingSet $script:RecordFolder

    Write-Step ("cycle {0}: replay buffer, {1} s history, {2} saves (two in one second, one after the wrap)" -f
        $Cycle, $ReplaySeconds, $ReplaySaves)
    if (-not (Send-Hotkey $script:Hotkeys.Replay)) {
        $script:ReplayFailures.Add("cycle ${Cycle}: the replay toggle hotkey could not be sent")
        return
    }
    Wait-WithSampling ($ReplaySeconds + 3) "replay-fill"

    # The collision case: two saves inside the same wall-clock second. They must become two files.
    if ((Send-Hotkey $script:Hotkeys.SaveReplay) -and (Send-Hotkey $script:Hotkeys.SaveReplay)) {
        $saves += 2
    } else {
        $script:ReplayFailures.Add("cycle ${Cycle}: the two Save Replay hotkeys could not be sent")
    }

    # Let the ring wrap (count = ceil(seconds/2) + 3 two-second segments), then save again while it
    # is overwriting its oldest names.
    Wait-WithSampling ($ReplaySeconds + 4) "replay-wrap"
    if (Send-Hotkey $script:Hotkeys.SaveReplay) {
        $saves++
        if ($ReplaySaves -gt 3) {
            for ($i = 3; $i -lt $ReplaySaves; $i++) {
                Wait-WithSampling 1 "replay-save-more"
                if (Send-Hotkey $script:Hotkeys.SaveReplay) { $saves++ }
            }
        }
    } else {
        $script:ReplayFailures.Add("cycle ${Cycle}: the wrap Save Replay hotkey could not be sent")
    }
    $script:Numbers.replaySavesRequested += $saves
    $expected = $saves * $perSave

    # Saves are asynchronous (a muxer each): wait for every expected clip, then for the sizes to
    # settle before probing. Fewer clips than saves is exactly an overwrite.
    $deadline = (Get-Date).AddSeconds(45)
    $clips = @(Get-NewReplayClips $before)
    while ($clips.Count -lt $expected -and (Get-Date) -lt $deadline) {
        Wait-WithSampling 1 "replay-save"
        $clips = @(Get-NewReplayClips $before)
    }
    Wait-WithSampling 2 "replay-flush"
    $clips = @(Wait-FilesStable $clips 30)

    $null = Send-Hotkey $script:Hotkeys.Replay   # stop the buffer again

    if ($clips.Count -eq 0) {
        $script:ReplayFailures.Add("cycle ${Cycle}: no Replay clip appeared in $($script:RecordFolder)")
        return
    }
    foreach ($file in $clips) {
        $probe = Invoke-Probe $file.FullName
        $script:ReplayClips.Add([pscustomobject]@{
                Cycle       = $Cycle
                Kind        = if ($file.Name -match '\(vertical\)') { "vertical" } else { "main" }
                File        = $file.FullName
                Name        = $file.Name
                Bytes       = $probe.Bytes
                DurationSec = $probe.DurationSec
                VideoStreams = $probe.VideoStreams
                AudioStreams = $probe.AudioStreams
                Error       = $probe.Error
            })
        $script:Numbers.replayClips++
        if ($null -ne $probe.DurationSec) {
            if ($null -eq $script:Numbers.replayClipWorstSec -or
                $probe.DurationSec -lt $script:Numbers.replayClipWorstSec) {
                $script:Numbers.replayClipWorstSec = Round-Num $probe.DurationSec 2
            }
        }
    }
    Write-Step ("cycle {0}: {1} replay clip(s) for {2} requested save(s); durations {3} s" -f
        $Cycle, $clips.Count, $saves,
        (($script:ReplayClips | ForEach-Object { Format-Num $_.DurationSec "{0:F2}" }) -join "/"))
}

# --- Stream loopback --------------------------------------------------------

function Start-StreamListener([string]$FfmpegPath, [int]$Port, [string]$File, [string]$OutLog, [string]$ErrLog) {
    $url = "rtmp://127.0.0.1:$Port/live/soak"
    $arguments = @("-hide_banner", "-loglevel", "warning", "-listen", "1", "-i", $url,
        "-c", "copy", "-y", $File)
    $argumentLine = ($arguments | ForEach-Object { Quote-Arg $_ }) -join " "
    $process = Start-Process -FilePath $FfmpegPath -ArgumentList $argumentLine -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput $OutLog -RedirectStandardError $ErrLog
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline) {
        if ($process.HasExited) { return $null }
        if (Test-PortOpen $Port 250) { return $process }
        Start-Sleep -Milliseconds 250
    }
    try { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue } catch { }
    return $null
}

function Stop-StreamListener([int]$TimeoutSeconds = 30) {
    if (-not $script:Stream.Listener) { return }
    try {
        $process = $script:Stream.Listener
        try { $process.Refresh() } catch { }
        if (-not $process.HasExited) {
            if (-not $process.WaitForExit($TimeoutSeconds * 1000)) {
                Add-Note "the loopback RTMP listener did not exit within $TimeoutSeconds s; stopping it (the capture may be truncated)"
                try { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue } catch { }
            }
        }
    } catch { }
    $script:Stream.Listener = $null
}

# --- Lifecycle --------------------------------------------------------------

function Wait-ForStartup {
    $deadline = (Get-Date).AddSeconds($StartupTimeoutSec)
    $windowSeen = $false
    $windowSeenAt = $null
    while ((Get-Date) -lt $deadline) {
        if (-not (Test-AppAlive)) {
            $code = $null
            try { $script:App.Refresh(); $code = $script:App.ExitCode } catch { }
            throw "the app exited during startup (exit code $code); see $script:QtStderr"
        }
        if ($script:AppWindow -eq [IntPtr]::Zero) {
            $script:AppWindow = Find-AppWindow $script:AppId
            if ($script:AppWindow -ne [IntPtr]::Zero) {
                $windowSeen = $true
                $windowSeenAt = Get-Date
                Write-Step ("window: {0}" -f $script:AppWindow)
            }
        }
        if (-not $script:Remote.Connected -and $script:AppWindow -ne [IntPtr]::Zero -and
            (Test-PortOpen $script:Remote.Port 200)) {
            if (Connect-Remote) {
                Write-Step ("remote control: ws://127.0.0.1:{0} (obs-websocket v5)" -f $script:Remote.Port)
                $null = Update-RemoteScenes
            }
        }
        if ($script:Remote.Connected -and $script:Remote.SceneNames.Count -ge 2) { return }
        if ($script:ShellName -eq "classic" -and $windowSeen -and $null -ne $windowSeenAt -and
            ((Get-Date) - $windowSeenAt).TotalSeconds -ge 10) {
            # The classic app has no "engine status:" line on stderr; a window plus ten seconds is
            # the same evidence (the remote either connected above or is noted below).
            return
        }
        if ($windowSeen -and $null -ne $windowSeenAt -and
            ((Get-Date) - $windowSeenAt).TotalSeconds -ge 15) {
            $tail = Read-TailText $script:QtStderr 32768
            if ($tail -match 'engine status:\s*running') {
                # The window and the engine are up; the remote may still be starting. It is an
                # optional channel, so do not spend the whole startup timeout waiting for it.
                return
            }
        }
        if ((Now-Ms) -ge $script:NextSampleAt) { [void](Sample-Once "startup") }
        Start-Sleep -Milliseconds 250
    }
    if ($script:AppWindow -eq [IntPtr]::Zero) {
        throw "no visible $($script:ShellName) window within $StartupTimeoutSec s"
    }
    Add-Note "the remote command channel did not become ready within $StartupTimeoutSec s; scene/source actions will be UNMEASURED and recording falls back to the hotkey"
}

function Stop-RunEncoders {
    # Encoders from this run (the engine's FFmpeg child) can outlive a forced app stop and keep the
    # recording file open. Only processes that did not exist before launch and that name this run's
    # record folder are touched; the loopback listener is managed separately.
    if (-not $script:FfmpegBefore) { return }
    $folder = $script:RecordFolder.ToLowerInvariant()
    $processes = @()
    try {
        $processes = @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue)
    } catch {
        return
    }
    foreach ($process in $processes) {
        if ($script:FfmpegBefore -contains $process.ProcessId) { continue }
        if ($script:Stream.Listener -and $process.ProcessId -eq $script:Stream.Listener.Id) { continue }
        $commandLine = [string]$process.CommandLine
        if (-not $commandLine) { continue }
        if ($commandLine.ToLowerInvariant().IndexOf($folder) -lt 0 -and
            $commandLine.IndexOf("ferrous-ffi-record-", [System.StringComparison]::OrdinalIgnoreCase) -lt 0) {
            continue
        }
        try { Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue } catch { }
    }
}

function Stop-AppGracefully {
    if ($script:AppId -le 0) { return }
    if (-not (Test-AppAlive)) {
        try {
            $script:App.Refresh()
            $script:ExitCode = $script:App.ExitCode
        } catch { }
        return
    }

    $script:ClosedByScript = $true
    Write-Step ("closing {0} (pid {1})" -f $script:ShellName, $script:AppId)
    $posted = $false
    try { $posted = [bool]$script:App.CloseMainWindow() } catch { }
    if (-not $posted -and $script:AppWindow -ne [IntPtr]::Zero) {
        try {
            [void][FerrousSoakAppNative]::PostMessage($script:AppWindow,
                [FerrousSoakAppNative]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
            $posted = $true
        } catch { }
    }

    $exited = $false
    try { $exited = [bool]$script:App.WaitForExit(30000) } catch { $exited = -not (Test-AppAlive) }
    if (-not $exited) {
        $script:ExitForced = $true
        Write-Host "warning: $($script:ShellName) did not close within 30 s; forcing pid $($script:AppId)" -ForegroundColor Red
        try { Stop-Process -Id $script:AppId -Force -ErrorAction SilentlyContinue } catch { }
        try { $script:App.WaitForExit(10000) | Out-Null } catch { }
    }
    try {
        $script:App.Refresh()
        if ($script:App.HasExited) { $script:ExitCode = $script:App.ExitCode }
    } catch { }

    # The failure this harness exists for: the wrapper leaves and the app keeps running.
    Start-Sleep -Milliseconds 500
    $exeName = [System.IO.Path]::GetFileNameWithoutExtension($script:ExePath)
    $orphans = @(Get-Process -Name $exeName -ErrorAction SilentlyContinue)
    if ($orphans.Count -gt 0) {
        Add-Note ("a $exeName process is still live after the stop: {0}" -f
            (($orphans | ForEach-Object { "$($_.Id)" }) -join ", "))
    }
}

function Invoke-Cycle([int]$Index) {
    $start = Now-Ms
    $actions = [System.Collections.Generic.List[string]]::new()
    $scene = ""

    if (-not $script:Remote.Connected) { [void](Connect-Remote) }
    if ($script:Remote.Connected -and $script:Remote.SceneNames.Count -lt 2) {
        [void](Update-RemoteScenes)
        if ($script:Remote.SceneNames.Count -lt 2 -and -not $script:ScenesMissingNoted) {
            Add-Note ("the remote is connected but the shell exposes {0} scene(s); the seeded three-scene collection did not load" -f $script:Remote.SceneNames.Count)
            $script:ScenesMissingNoted = $true
        }
    }

    if ($script:Remote.Connected -and $script:Remote.SceneNames.Count -ge 2) {
        $current = $script:Remote.CurrentScene
        $next = $script:Remote.SceneNames | Where-Object { $_ -ne $current } | Select-Object -First 1
        if (-not $next) { $next = $script:Remote.SceneNames[0] }
        $reply = Invoke-Remote "SetCurrentProgramScene" @{ sceneName = $next }
        if ($reply.Ok) {
            $check = Invoke-Remote "GetCurrentProgramScene"
            if ($check.Ok -and [string]$check.Data.sceneName -eq $next) {
                $script:Remote.CurrentScene = $next
                $script:Numbers.sceneSwitches++
                $actions.Add("scene:$next")
                $scene = $next
            } else {
                $script:CycleFailures.Add("cycle ${Index}: SetCurrentProgramScene '$next' returned OK but GetCurrentProgramScene reads '$($check.Data.sceneName)'")
            }
        } else {
            $script:CycleFailures.Add("cycle ${Index}: SetCurrentProgramScene '$next' failed ($($reply.Code) $($reply.Comment))")
        }

        if ($null -eq $script:Remote.TransitionSet) {
            # The classic app and the Qt host both answer "request not found" for this; the seeded
            # per-scene transition is what actually plays. Record the answer once so the report is
            # honest.
            $t = Invoke-Remote "SetCurrentSceneTransition" @{ transitionName = "Fade" }
            $script:Remote.TransitionSet = [pscustomobject]@{ Ok = $t.Ok; Code = $t.Code; Comment = $t.Comment }
        }

        $items = Invoke-Remote "GetSceneItemList" @{ sceneName = $next }
        if ($items.Ok) {
            $list = @($items.Data.sceneItems)
            if ($list.Count -gt 0) {
                $item = $list[0]
                $wanted = -not [bool]$item.sceneItemEnabled
                $toggle = Invoke-Remote "SetSceneItemEnabled" @{
                    sceneName = $next; sceneItemId = $item.sceneItemId; sceneItemEnabled = $wanted
                }
                if ($toggle.Ok) {
                    $script:Numbers.sourceToggles++
                    $actions.Add("source:$($item.sourceName)=$wanted")
                } else {
                    $script:CycleFailures.Add("cycle ${Index}: SetSceneItemEnabled failed ($($toggle.Code) $($toggle.Comment))")
                }
            }
        }
    } elseif ($script:Numbers.cycles -lt 1 -and -not $script:Remote.Connected) {
        Add-Note "no remote command channel: scenes/sources/transitions will not be driven in this run"
    }

    $recordDue = ((($Index - 1) % $RecordEveryCycles) -eq 0)
    if ($recordDue) {
        Start-Sleep -Milliseconds 1500   # let a just-toggled source settle before the encoder attaches
        Invoke-RecordCycle $Index
    }
    elseif ($ReplayPreset -eq "soak" -and $script:Numbers.replayRuns -eq 0 -and $script:AppWindow -ne [IntPtr]::Zero) {
        # Replay runs on the first non-record cycle, so a short run exercises record *and* replay.
        Invoke-ReplayCycle $Index
    }

    $script:Numbers.cycles = $Index
    $end = Now-Ms
    $script:Cycles.Add([pscustomobject]@{
            Index   = $Index
            Start   = $start
            End     = $end
            Scene   = $scene
            Actions = ($actions -join ";")
        })

    $blank = New-BlankSampleRow "cycle" $Index
    Add-CsvRow "cycle" $Index $blank
}

# --- Gate evaluation --------------------------------------------------------

function Get-AverageWindow([long]$From, [long]$To, [string]$Field) {
    $values = @($script:Samples |
        Where-Object { $_.WallMs -ge $From -and $_.WallMs -lt $To -and $null -ne $_.$Field } |
        ForEach-Object { [double]$_.$Field })
    if ($values.Count -eq 0) { return $null }
    return ($values | Measure-Object -Average).Average
}

function Get-LastAverage([string]$Field, [int]$Count = 3) {
    $values = @($script:Samples |
        Where-Object { $null -ne $_.$Field } |
        Select-Object -Last $Count |
        ForEach-Object { [double]$_.$Field })
    if ($values.Count -eq 0) { return $null }
    return ($values | Measure-Object -Average).Average
}

function Get-LastSampleValue([string]$Field) {
    for ($i = $script:Samples.Count - 1; $i -ge 0; $i--) {
        $value = $script:Samples[$i].$Field
        if ($null -ne $value) { return $value }
    }
    return $null
}

function Evaluate-Gates {
    $script:Numbers.remoteRequests = $script:Remote.Requests
    $script:Numbers.remoteFailures = $script:Remote.Failures
    $script:Numbers.remoteDisconnects = $script:Remote.Disconnects
    $script:Numbers.recordingFiles = $script:Recordings.Count
    $script:Numbers.previewFpsLast = Get-LastSampleValue "PreviewFps"
    $script:Numbers.previewFramesLast = Get-LastSampleValue "PreviewFrames"
    $script:Numbers.previewPathLast = Get-LastSampleValue "PreviewPath"
    $script:Numbers.engineFpsLast = Get-LastSampleValue "EngineFps"
    $script:Numbers.renderSkippedLast = Get-LastSampleValue "RenderSkipped"
    $script:Numbers.engineMissedTotal = $script:LogCounters.PerfMissed
    $script:Numbers.layoutSaves = $script:LogCounters.LayoutSaves
    $script:Numbers.transitionWindows = $script:LogCounters.TransitionWindows
    $script:Numbers.acquireSyncTimeouts = [Math]::Max($script:LogCounters.AcquireLast, $script:LogCounters.AcquireTimeouts)
    $script:Numbers.engineSharedStalls = $script:LogCounters.SharedStalls
    $script:Numbers.gpuDeviceLosses = $script:LogCounters.DeviceLosses
    $script:Numbers.ffiQueueOverflows = $script:LogCounters.QueueOverflowLast

    if ($script:StartWall -gt 0) {
        $script:Numbers.wallSeconds = Round-Num (((Now-Ms) - $script:StartWall) / 1000.0) 1
    }

    if (-not $script:LaunchFailed) {
        # 1. Alive at the end.
        if ($script:AppAliveAtEnd) {
            Add-Check "app alive at end" "PASS" "alive" "alive" "the process was still running at the end of the soak window" 0
        } else {
            $detail = if ($script:AppDiedEarly) {
                "the app exited on its own before the end"
            } else {
                "the app was not running at the end"
            }
            Add-Check "app alive at end" "FAIL" "exited" "alive" $detail 2
        }

        # 2. Exited because the script asked, without a kill.
        if ($script:AppDiedEarly) {
            Add-Check "app exited by the script" "FAIL" "exited early" "graceful WM_CLOSE exit 0" `
                "the app exited before the script asked it to" 2
        } elseif ($script:ExitForced) {
            Add-Check "app exited by the script" "FAIL" "forced kill" "graceful WM_CLOSE exit 0" `
                "the app did not close within 30 s and had to be killed" 2
        } elseif ($script:ExitCode -eq 0) {
            Add-Check "app exited by the script" "PASS" "exit 0" "graceful WM_CLOSE exit 0" `
                "WM_CLOSE was accepted and the process exited 0 on its own" 0
        } else {
            Add-Check "app exited by the script" "FAIL" ("exit {0}" -f $script:ExitCode) "graceful WM_CLOSE exit 0" `
                "the app closed but returned a non-zero exit code" 2
        }

        # 3. No orphan process (the original failure class).
        $orphans = @(Get-LiveShellProcesses)
        if ($orphans.Count -eq 0) {
            Add-Check "no orphan ferrous_qt" "PASS" "0" "0" ("no {0} process survived the run" -f $script:ShellName) 0
        } else {
            Add-Check "no orphan ferrous_qt" "FAIL" ("{0} live" -f $orphans.Count) "0" `
                ("pids {0}" -f (($orphans | ForEach-Object { $_.Id }) -join ", ")) 2
        }
    }

    # 4. Cycle gap.
    $maxGap = $null
    $maxGapAt = $null
    if ($script:Cycles.Count -ge 2) {
        for ($i = 1; $i -lt $script:Cycles.Count; $i++) {
            $gap = ($script:Cycles[$i].Start - $script:Cycles[$i - 1].Start) / 1000.0
            if ($null -eq $maxGap -or $gap -gt $maxGap) {
                $maxGap = $gap
                $maxGapAt = $script:Cycles[$i].Index
            }
        }
    }
    $script:Numbers.maxCycleGapSec = Round-Num $maxGap 2
    $script:Numbers.maxCycleGapAtCycle = $maxGapAt
    if ($null -eq $maxGap) {
        Unmeasured "no wedge (cycle gap)" "fewer than two cycles ran; a gap cannot be measured"
    } else {
        $limit = 2.0 * $CycleSeconds
        $status = if ($maxGap -le $limit) { "PASS" } else { "FAIL" }
        Add-Check "no wedge (cycle gap)" $status ("{0} s (cycle {1})" -f (Format-Num $maxGap "{0:F1}"), $maxGapAt) `
            ("<= {0:F0} s" -f $limit) `
            ("largest gap between consecutive cycle starts; limit is 2 x CycleSeconds ({0} s)" -f $CycleSeconds) `
            $(if ($status -eq "FAIL") { 4 } else { 0 })
    }

    # 5. Window not responding.
    if ($script:AppWindow -eq [IntPtr]::Zero) {
        Unmeasured "no wedge (window hung)" "no window handle was captured"
    } else {
        $hungSec = $script:MaxHungSpanMs / 1000.0
        $script:Numbers.maxWindowHungSec = Round-Num $hungSec 2
        $status = if ($hungSec -le $MaxWindowHungSeconds) { "PASS" } else { "FAIL" }
        Add-Check "no wedge (window hung)" $status ("{0} s" -f (Format-Num $hungSec "{0:F1}")) `
            ("<= {0:F0} s" -f $MaxWindowHungSeconds) `
            "longest continuous IsHungAppWindow span; sampled every ${SampleSeconds} s" `
            $(if ($status -eq "FAIL") { 4 } else { 0 })
    }

    # 6-8. Growth between the 10-minute baseline and the final samples.
    if ($script:StartWall -gt 0) {
        $baselineFrom = $script:StartWall + 600000
        $baselineTo = $baselineFrom + 60000
        $baseWs = Get-AverageWindow $baselineFrom $baselineTo "WorkingSetMb"
        $baseThreads = Get-AverageWindow $baselineFrom $baselineTo "Threads"
        $baseHandles = Get-AverageWindow $baselineFrom $baselineTo "Handles"
        $finalWs = Get-LastAverage "WorkingSetMb" 3
        $finalThreads = Get-LastAverage "Threads" 3
        $finalHandles = Get-LastAverage "Handles" 3

        $script:Numbers.workingSetBaselineMb = Round-Num $baseWs 1
        $script:Numbers.workingSetFinalMb = Round-Num $finalWs 1
        $script:Numbers.threadBaseline = Round-Num $baseThreads 1
        $script:Numbers.threadFinal = Round-Num $finalThreads 1
        $script:Numbers.handleBaseline = Round-Num $baseHandles 1
        $script:Numbers.handleFinal = Round-Num $finalHandles 1

        if ($null -eq $baseWs -or $null -eq $finalWs -or $baseWs -le 0) {
            Unmeasured "working set growth" "the run has no 10-minute baseline (needs >= 11 minutes)"
        } else {
            $growth = ($finalWs - $baseWs) / $baseWs * 100.0
            $script:Numbers.workingSetGrowthPct = Round-Num $growth 2
            $status = if ($growth -lt $MaxWorkingSetGrowthPct) { "PASS" } else { "FAIL" }
            Add-Check "working set growth" $status ("{0}% ({1} -> {2} MB)" -f
                (Format-Num $growth "{0:F1}"), (Format-Num $baseWs "{0:F0}"), (Format-Num $finalWs "{0:F0}")) `
                ("< {0:F0}%" -f $MaxWorkingSetGrowthPct) `
                "baseline is the average of the 10:00-11:00 samples; final is the last three samples" `
                $(if ($status -eq "FAIL") { 5 } else { 0 })
        }

        if ($null -eq $baseThreads -or $null -eq $finalThreads) {
            Unmeasured "thread growth" "the run has no 10-minute baseline"
        } else {
            $growth = $finalThreads - $baseThreads
            $script:Numbers.threadGrowth = Round-Num $growth 1
            $status = if ($growth -lt $MaxThreadGrowth) { "PASS" } else { "FAIL" }
            Add-Check "thread growth" $status ("{0:+0.0;-0.0;0} threads ({1} -> {2})" -f
                $growth, (Format-Num $baseThreads "{0:F0}"), (Format-Num $finalThreads "{0:F0}")) `
                ("< {0}" -f $MaxThreadGrowth) "final minus the 10-minute baseline" `
                $(if ($status -eq "FAIL") { 5 } else { 0 })
        }

        if ($null -eq $baseHandles -or $null -eq $finalHandles) {
            Unmeasured "handle growth" "the run has no 10-minute baseline"
        } else {
            $growth = $finalHandles - $baseHandles
            $script:Numbers.handleGrowth = Round-Num $growth 1
            $status = if ($growth -lt $MaxHandleGrowth) { "PASS" } else { "FAIL" }
            Add-Check "handle growth" $status ("{0:+0;-0;0} handles ({1} -> {2})" -f
                [int][Math]::Round($growth), [int][Math]::Round($baseHandles), [int][Math]::Round($finalHandles)) `
                ("< {0}" -f $MaxHandleGrowth) "final minus the 10-minute baseline" `
                $(if ($status -eq "FAIL") { 5 } else { 0 })
        }
    } else {
        Unmeasured "working set growth" "the app never launched"
        Unmeasured "thread growth" "the app never launched"
        Unmeasured "handle growth" "the app never launched"
    }

    # 9-11. Log health, after the startup/warm-up window.
    if ($script:WarmupEndWall -eq 0) {
        Unmeasured "no AcquireSync timeout" "the warm-up window never completed"
        Unmeasured "no engine shared stalled" "the warm-up window never completed"
        Unmeasured "no GPU device loss" "the warm-up window never completed"
    } else {
        $acquire = $script:Numbers.acquireSyncTimeouts
        $status = if ($acquire -eq 0) { "PASS" } else { "FAIL" }
        Add-Check "no AcquireSync timeout" $status ("{0}" -f $acquire) "0" `
            "keyed-mutex AcquireSync(1) timeouts logged after the startup window" `
            $(if ($status -eq "FAIL") { 8 } else { 0 })

        $stalls = $script:Numbers.engineSharedStalls
        $status = if ($stalls -eq 0) { "PASS" } else { "FAIL" }
        Add-Check "no engine shared stalled" $status ("{0}" -f $stalls) "0" `
            "engine shared / preview ring stall lines logged after the startup window" `
            $(if ($status -eq "FAIL") { 8 } else { 0 })

        $losses = $script:Numbers.gpuDeviceLosses
        $status = if ($losses -eq 0) { "PASS" } else { "FAIL" }
        Add-Check "no GPU device loss" $status ("{0}" -f $losses) "0" `
            "GPU device-lost lines in the engine log after the startup window" `
            $(if ($status -eq "FAIL") { 8 } else { 0 })
    }

    # 12-14. Recordings.
    Add-OutputStopFacts
    $probed = @($script:Recordings | Where-Object { $_.Probed })
    $expected = $script:Numbers.recordingExpectedFiles
    if ($script:Numbers.recordCycles -eq 0) {
        Unmeasured "recording files" "no record cycle ran in this window"
        Unmeasured "recording duration" "no record cycle ran in this window"
        Unmeasured "recording video span" "no record cycle ran in this window"
        Unmeasured "recording drift" "no record cycle ran in this window"
        Unmeasured "recording audio drops" "no record cycle ran in this window"
        Unmeasured "recording stream count" "no record cycle ran in this window"
    } else {
        $actual = $script:Recordings.Count
        $status = if ($actual -eq $expected -and $script:RecordFailures.Count -eq 0) { "PASS" } else { "FAIL" }
        $detail = if ($script:RecordFailures.Count -gt 0) {
            $script:RecordFailures[0]
        } else {
            "one main file and (unless -NoVerticalRecord) one vertical companion per record cycle"
        }
        Add-Check "recording files" $status ("{0}/{1}" -f $actual, $expected) ("{0}" -f $expected) $detail `
            $(if ($status -eq "FAIL") { 6 } else { 0 })

        if ($probed.Count -eq 0) {
            if ($script:Ffprobe) {
                $first = @($script:Recordings | Where-Object { -not $_.Probed } | Select-Object -First 1)
                $why = if ($first.Count -gt 0) { $first[0].Error } else { "no file could be probed" }
                Add-Check "recording duration" "FAIL" "unreadable" ("+/- {0:F0}%" -f $MaxRecordDurationDeviationPct) `
                    "ffprobe is available but the recording could not be read: $why" 6
                Add-Check "recording video span" "FAIL" "unreadable" ("+/- {0:F0}%" -f $MaxRecordDurationDeviationPct) `
                    "ffprobe is available but the recording could not be read: $why" 6
                Add-Check "recording stream count" "FAIL" "unknown" "1 video + 1 audio" `
                    "ffprobe is available but the recording could not be read" 6
            } else {
                Unmeasured "recording duration" "ffprobe is not available; install FFmpeg or pass -Ffprobe"
                Unmeasured "recording video span" "ffprobe is not available"
                Unmeasured "recording stream count" "ffprobe is not available"
            }
        } else {
            $worst = ($probed | Measure-Object -Property DeltaPct -Maximum).Maximum
            $script:Numbers.recordingDurationWorstPct = Round-Num $worst 2
            $status = if ($worst -le $MaxRecordDurationDeviationPct) { "PASS" } else { "FAIL" }
            Add-Check "recording duration" $status ("worst {0}% (requested {1} s)" -f
                (Format-Num $worst "{0:F2}"), $RecordSeconds) `
                ("+/- {0:F0}%" -f $MaxRecordDurationDeviationPct) `
                ("{0} probed file(s); container duration against the requested record time (the container is the longer stream, in practice the audio)" -f $probed.Count) `
                $(if ($status -eq "FAIL") { 6 } else { 0 })

            # The video's own last timestamp: the container duration above is the audio's, so a
            # recording whose picture lost seconds passes it. This is the player's view of the
            # picture and is what the 20 s -> 9.7 s failure would have failed on.
            $withSpan = @($probed | Where-Object { $null -ne $_.VideoSpanSec })
            if ($withSpan.Count -eq 0) {
                Unmeasured "recording video span" "no recording reported a video packet timestamp"
            } else {
                $worstVideo = ($withSpan | Measure-Object -Property VideoDeltaPct -Maximum).Maximum
                $script:Numbers.recordingVideoWorstPct = Round-Num $worstVideo 2
                $status = if ($worstVideo -le $MaxRecordDurationDeviationPct) { "PASS" } else { "FAIL" }
                Add-Check "recording video span" $status ("worst {0}% (requested {1} s)" -f
                    (Format-Num $worstVideo "{0:F2}"), $RecordSeconds) `
                    ("+/- {0:F0}%" -f $MaxRecordDurationDeviationPct) `
                    ("{0} probed file(s); last video packet timestamp against the requested record time" -f $withSpan.Count) `
                    $(if ($status -eq "FAIL") { 6 } else { 0 })
            }

            $expectedAudio = if ($AllowVideoOnly) { 0 } else { 1 }
            $bad = @($probed | Where-Object {
                    [int]$_.VideoStreams -ne 1 -or [int]$_.AudioStreams -lt $expectedAudio
                })
            $script:Numbers.recordingStreamOk = ($bad.Count -eq 0)
            $status = if ($bad.Count -eq 0) { "PASS" } else { "FAIL" }
            $shape = if ($AllowVideoOnly) { "1 video (+ audio optional)" } else { "1 video + 1 audio" }
            $detail = if ($bad.Count -gt 0) {
                "first bad file: $($bad[0].Name) video=$($bad[0].VideoStreams) audio=$($bad[0].AudioStreams)"
            } else {
                "$($probed.Count) file(s) match"
            }
            Add-Check "recording stream count" $status ("{0}/{1} files" -f ($probed.Count - $bad.Count), $probed.Count) `
                $shape $detail $(if ($status -eq "FAIL") { 6 } else { 0 })
        }

        # What the engine itself measured at each stop (its `output stop:` line): A/V drift and
        # the mixer's dropped audio chunks. These come from the run, not from ffprobe, so they say
        # whether the *output* kept up, not only whether the file was written.
        $driftFiles = @($script:Recordings | Where-Object { $null -ne $_.DriftMs })
        if ($driftFiles.Count -eq 0) {
            Unmeasured "recording drift" "no 'output stop:' line in the engine log (a build from before the report, or no finished file)"
        } else {
            $worstDrift = 0.0
            $worstFile = $null
            foreach ($rec in $driftFiles) {
                $abs = [Math]::Abs([double]$rec.DriftMs)
                if ($abs -gt $worstDrift) { $worstDrift = $abs; $worstFile = $rec.Name }
            }
            $script:Numbers.recordingDriftWorstMs = Round-Num $worstDrift 1
            $status = if ($worstDrift -le $MaxRecordDriftMs) { "PASS" } else { "FAIL" }
            Add-Check "recording drift" $status ("worst {0} ms ({1})" -f (Format-Num $worstDrift "{0:F1}"), $worstFile) `
                ("<= {0} ms" -f $MaxRecordDriftMs) `
                ("{0} stop report(s) from the engine; video timeline minus audio (positive = picture ahead)" -f $driftFiles.Count) `
                $(if ($status -eq "FAIL") { 6 } else { 0 })
        }

        $dropFiles = @($script:Recordings | Where-Object { $null -ne $_.AudioDrops })
        if ($dropFiles.Count -eq 0) {
            Unmeasured "recording audio drops" "no 'output stop:' line in the engine log"
        } else {
            $drops = 0
            foreach ($rec in $dropFiles) { $drops += [int]$rec.AudioDrops }
            $script:Numbers.recordingAudioDrops = $drops
            $status = if ($drops -eq 0) { "PASS" } else { "FAIL" }
            $firstDrop = @($dropFiles | Where-Object { [int]$_.AudioDrops -gt 0 } | Select-Object -First 1)
            $detail = if ($drops -eq 0) {
                "$($dropFiles.Count) recording(s) consumed audio as fast as the mixer produced it"
            } else {
                "audio chunks the mixer discarded for an output that fell behind (the file keeps time; the gap is silence): first $($firstDrop[0].Name) = $($firstDrop[0].AudioDrops)"
            }
            Add-Check "recording audio drops" $status ("{0}" -f $drops) "0" $detail `
                $(if ($status -eq "FAIL") { 6 } else { 0 })
        }
    }

    # 15. Replay buffer (hotkey-driven: Qt's remote host implements no replay request, so this is
    # the only path both shells share and it is the user's own path).
    if ($ReplayPreset -eq "off") {
        Add-Check "replay clips" "N/A" "not requested" "n/a" "run with -ReplayPreset soak to exercise it" 0
        Add-Check "replay save" "N/A" "not requested" "n/a" "run with -ReplayPreset soak to exercise it" 0
    } elseif ($script:Numbers.replayRuns -eq 0) {
        Unmeasured "replay clips" "no replay cycle ran in this window"
        Unmeasured "replay save" "no replay cycle ran in this window"
    } else {
        $perSave = if ($script:ReplayVerticalRequested) { 2 } else { 1 }
        $expected = $script:Numbers.replaySavesRequested * $perSave
        $found = $script:ReplayClips.Count
        $playable = @($script:ReplayClips | Where-Object {
                $null -ne $_.DurationSec -and $_.DurationSec -gt 1.5 -and [int]$_.VideoStreams -ge 1
            })
        $unreadable = @($script:ReplayClips | Where-Object { $null -eq $_.DurationSec })
        $status = if ($found -eq $expected -and $playable.Count -eq $found -and
            $script:ReplayFailures.Count -eq 0) { "PASS" } else { "FAIL" }
        $detail = if ($script:ReplayFailures.Count -gt 0) {
            $script:ReplayFailures[0]
        } elseif ($found -ne $expected) {
            "fewer clips than saves: $found of $expected (a save replaced another?)"
        } elseif ($unreadable.Count -gt 0) {
            "unreadable clip: $($unreadable[0].Name) $($unreadable[0].Error)"
        } else {
            "$($script:Numbers.replayRuns) replay run(s); two saves inside one second and one after the wrap; every clip is its own file"
        }
        Add-Check "replay clips" $status ("{0}/{1}" -f $found, $expected) ("{0}" -f $expected) $detail `
            $(if ($status -eq "FAIL") { 6 } else { 0 })

        $durations = @($script:ReplayClips | ForEach-Object {
                if ($null -ne $_.DurationSec) { [double]$_.DurationSec }
            })
        $worst = if ($durations.Count -gt 0) { ($durations | Measure-Object -Minimum).Minimum } else { $null }
        if ($null -ne $worst) { $script:Numbers.replayClipWorstSec = Round-Num $worst 2 }
        $status = if ($durations.Count -eq $found -and $null -ne $worst -and $worst -gt 1.5) { "PASS" } else { "FAIL" }
        $detail = if ($durations.Count -eq 0) {
            "no clip could be probed"
        } else {
            "per clip: " + (($script:ReplayClips | ForEach-Object {
                        "{0} {1} s" -f $(if ($_.Kind -eq "vertical") { "v" } else { "m" }),
                        (Format-Num $_.DurationSec "{0:F2}")
                    }) -join ", ")
        }
        Add-Check "replay save" $status ("worst {0} s" -f (Format-Num $worst "{0:F2}")) "> 1.5 s" $detail `
            $(if ($status -eq "FAIL") { 6 } else { 0 })
    }

    # 16. Loopback stream.
    if ($StreamPreset -ne "loopback") {
        Add-Check "stream received (loopback)" "N/A" "not requested" "n/a" "run with -StreamPreset loopback to exercise it" 0
    } elseif (-not $script:Stream.Started) {
        Add-Check "stream received (loopback)" "FAIL" "not started" "a finalised FLV" `
            "the stream did not start; see the remote/stream log" 7
    } elseif (-not $script:Ffprobe) {
        Unmeasured "stream received (loopback)" "the FLV exists but ffprobe is not available"
    } elseif (-not (Test-Path -LiteralPath $script:Stream.File)) {
        Add-Check "stream received (loopback)" "FAIL" "no file" "a finalised FLV" `
            "the loopback listener wrote no $($script:Stream.File)" 7
    } else {
        $probe = Invoke-Probe $script:Stream.File
        $windowSec = if ($script:Stream.StopWall -gt $script:Stream.StartWall) {
            ($script:Stream.StopWall - $script:Stream.StartWall) / 1000.0
        } else { $null }
        $script:Numbers.streamDurationSec = Round-Num $probe.DurationSec 1
        $script:Numbers.streamStreams = if ($probe.Probed) { "video=$($probe.VideoStreams) audio=$($probe.AudioStreams)" } else { $null }
        if (-not $probe.Probed -or $null -eq $windowSec) {
            Add-Check "stream received (loopback)" "FAIL" "unreadable" "a finalised FLV with 2 streams" `
                "ffprobe could not read the capture: $($probe.Error)" 7
        } else {
            $deviation = if ($windowSec -gt 0) { [Math]::Abs($probe.DurationSec - $windowSec) / $windowSec * 100.0 } else { 100.0 }
            $ok = ($deviation -le 5.0 -and [int]$probe.VideoStreams -eq 1 -and [int]$probe.AudioStreams -ge 1)
            $status = if ($ok) { "PASS" } else { "FAIL" }
            Add-Check "stream received (loopback)" $status ("{0} s, video={1} audio={2}, {3}% vs session" -f
                (Format-Num $probe.DurationSec "{0:F1}"), $probe.VideoStreams, $probe.AudioStreams,
                (Format-Num $deviation "{0:F1}")) "+/- 5%, 1 video + 1 audio" `
                "the local RTMP listener's own FLV, finalised after StopStream" `
                $(if ($status -eq "FAIL") { 7 } else { 0 })
        }
    }

    # Harness-driving checks: if the remote was up, it must actually have driven the cycle.
    if ($script:Remote.Requests -gt 0) {
        $cycles = [Math]::Max(1, $script:Numbers.cycles)
        $sceneRatio = $script:Numbers.sceneSwitches / $cycles
        $status = if ($sceneRatio -ge 0.8) { "PASS" } else { "FAIL" }
        Add-Check "scene switching drove the shell" $status ("{0}/{1} cycles" -f
            $script:Numbers.sceneSwitches, $cycles) ">= 80%" `
            "SetCurrentProgramScene succeeded; the seeded per-scene transition plays on the switch" `
            $(if ($status -eq "FAIL") { 1 } else { 0 })

        $status = if ($script:Numbers.sourceToggles -ge [Math]::Floor($cycles * 0.8)) { "PASS" } else { "FAIL" }
        Add-Check "source toggles drove the shell" $status ("{0}/{1} cycles" -f
            $script:Numbers.sourceToggles, $cycles) ">= 80%" `
            "SetSceneItemEnabled succeeded on the active scene's first item" `
            $(if ($status -eq "FAIL") { 1 } else { 0 })
    } else {
        Unmeasured "scene switching drove the shell" "the remote command channel never connected"
        Unmeasured "source toggles drove the shell" "the remote command channel never connected"
    }

    if ($null -ne $script:Remote.TransitionSet) {
        $t = $script:Remote.TransitionSet
        Add-Check "SetCurrentSceneTransition (remote)" "UNMEASURED" ("code {0}" -f $t.Code) "n/a" `
            "the shell does not implement SetCurrentSceneTransition; transitions come from the seeded per-scene overrides ($($t.Comment))" 0
    }

    if ($script:Remote.Requests -gt 0) {
        Add-Note ("remote channel: {0} request(s), {1} failure(s), {2} reconnect(s)" -f
            $script:Remote.Requests, $script:Remote.Failures, $script:Remote.Disconnects)
    }
}

# --- Reports ----------------------------------------------------------------

function Get-CurveRows {
    $rows = [System.Collections.Generic.List[object]]::new()
    if ($script:StartWall -eq 0 -or $script:Samples.Count -eq 0) { return @() }
    $lastElapsed = ($script:Samples[$script:Samples.Count - 1].WallMs - $script:StartWall) / 60000.0
    $bucketCount = [int][Math]::Ceiling($lastElapsed / 10.0)
    for ($b = 0; $b -lt $bucketCount; $b++) {
        $from = $script:StartWall + $b * 600000
        $to = $from + 600000
        $slice = @($script:Samples | Where-Object { $_.WallMs -ge $from -and $_.WallMs -lt $to -and $null -ne $_.WorkingSetMb })
        if ($slice.Count -eq 0) { continue }
        $ws = @($slice | ForEach-Object { [double]$_.WorkingSetMb })
        $threads = @($slice | Where-Object { $null -ne $_.Threads } | ForEach-Object { [double]$_.Threads })
        $handles = @($slice | Where-Object { $null -ne $_.Handles } | ForEach-Object { [double]$_.Handles })
        $rows.Add([pscustomobject]@{
                Minute  = $b * 10
                Count   = $slice.Count
                WsMin   = ($ws | Measure-Object -Minimum).Minimum
                WsAvg   = ($ws | Measure-Object -Average).Average
                WsMax   = ($ws | Measure-Object -Maximum).Maximum
                Threads = if ($threads.Count -gt 0) { ($threads | Measure-Object -Average).Average } else { $null }
                Handles = if ($handles.Count -gt 0) { ($handles | Measure-Object -Average).Average } else { $null }
            })
    }
    return @($rows)
}

function Write-Reports([string]$Verdict, [int]$ExitCode) {
    $gates = @(foreach ($check in $script:Checks) {
            [ordered]@{
                name     = $check.Name
                status   = $check.Status
                measured = $check.Measured
                limit    = $check.Limit
                detail   = $check.Detail
            }
        })
    $recordings = @(foreach ($recording in $script:Recordings) {
            [ordered]@{
                cycle       = $recording.Cycle
                kind        = $recording.Kind
                file        = $recording.File
                bytes       = $recording.Bytes
                probed      = $recording.Probed
                durationSec = if ($null -ne $recording.DurationSec) { Round-Num $recording.DurationSec 3 } else { $null }
                requestedSec = $RecordSeconds
                deltaPct    = $recording.DeltaPct
                videoSpanSec = if ($null -ne $recording.VideoSpanSec) { Round-Num $recording.VideoSpanSec 3 } else { $null }
                audioSpanSec = if ($null -ne $recording.AudioSpanSec) { Round-Num $recording.AudioSpanSec 3 } else { $null }
                videoDeltaPct = $recording.VideoDeltaPct
                driftMs     = $recording.DriftMs
                audioDrops  = $recording.AudioDrops
                videoStreams = $recording.VideoStreams
                audioStreams = $recording.AudioStreams
                error       = $recording.Error
            }
        })
    $replayClips = @(foreach ($clip in $script:ReplayClips) {
            [ordered]@{
                cycle       = $clip.Cycle
                kind        = $clip.Kind
                file        = $clip.File
                bytes       = $clip.Bytes
                durationSec = if ($null -ne $clip.DurationSec) { Round-Num $clip.DurationSec 3 } else { $null }
                videoStreams = $clip.VideoStreams
                audioStreams = $clip.AudioStreams
                error       = $clip.Error
            }
        })
    $curve = @(foreach ($row in @(Get-CurveRows)) {
            [ordered]@{
                minute = $row.Minute
                samples = $row.Count
                workingSetMinMb = Round-Num $row.WsMin 1
                workingSetAvgMb = Round-Num $row.WsAvg 1
                workingSetMaxMb = Round-Num $row.WsMax 1
                threads = Round-Num $row.Threads 1
                handles = Round-Num $row.Handles 0
            }
        })

    $doc = [ordered]@{
        schema     = "ferrous.soak"
        version    = 1
        capturedAt = (Get-Date).ToString("o")
        verdict    = $Verdict
        exitCode   = $ExitCode
        exe        = $script:ExePath
        exeSha256Prefix = $script:ExeSha
        exeBytes   = $script:ExeBytes
        outDir     = $script:OutDir
        profileDir = $script:ProfileDir
        recordFolder = $script:RecordFolder
        run        = [ordered]@{
            requestedMinutes = $Minutes
            warmupSeconds    = $WarmupSeconds
            cycleSeconds     = $CycleSeconds
            recordSeconds    = $RecordSeconds
            recordEveryCycles = $RecordEveryCycles
            recordVia        = $RecordVia
            streamPreset     = $StreamPreset
            verticalRecord   = (-not $NoVerticalRecord)
            studioMode       = [bool]$StudioMode
            wallSeconds      = $script:Numbers.wallSeconds
            cycles           = $script:Numbers.cycles
            recordCycles     = $script:Numbers.recordCycles
            sceneSwitches    = $script:Numbers.sceneSwitches
            sourceToggles    = $script:Numbers.sourceToggles
            remoteRequests   = $script:Numbers.remoteRequests
            remoteFailures   = $script:Numbers.remoteFailures
            remoteDisconnects = $script:Numbers.remoteDisconnects
            remotePort       = $script:Remote.Port
            appExitCode      = $script:ExitCode
            forcedStop       = $script:ExitForced
            samples          = $script:Samples.Count
        }
        thresholds = [ordered]@{
            maxCycleGapSec            = 2.0 * $CycleSeconds
            maxWindowHungSec          = $MaxWindowHungSeconds
            maxWorkingSetGrowthPct    = $MaxWorkingSetGrowthPct
            maxThreadGrowth           = $MaxThreadGrowth
            maxHandleGrowth           = $MaxHandleGrowth
            maxRecordDurationDeviationPct = $MaxRecordDurationDeviationPct
            startupWindowSec          = $WarmupSeconds
        }
        gates      = $gates
        numbers    = $script:Numbers
        curve      = $curve
        recordings = $recordings
        replayClips = $replayClips
        shell      = $script:ShellName
        stream     = [ordered]@{
            preset      = $StreamPreset
            port        = $script:Stream.Port
            file        = $script:Stream.File
            started     = $script:Stream.Started
            durationSec = $script:Numbers.streamDurationSec
            streams     = $script:Numbers.streamStreams
        }
        cycleFailures = @($script:CycleFailures)
        recordFailures = @($script:RecordFailures)
        notes     = @($script:Notes)
    }

    $jsonPath = Join-Path $script:OutDir "soak.json"
    [System.IO.File]::WriteAllText($jsonPath, (($doc | ConvertTo-Json -Depth 14) + "`n"), $Utf8NoBom)

    $md = [System.Text.StringBuilder]::new()
    [void]$md.AppendLine("# Ferrous Studio $($script:ShellName) soak - $Verdict")
    [void]$md.AppendLine("")
    [void]$md.AppendLine(('Run: **{0}** requested, {1} wall; {2} ({3} bytes, sha256 prefix {4})' -f
        ("{0:0.##} min" -f $Minutes), ("{0:0.0} s" -f $(if ($null -ne $script:Numbers.wallSeconds) { $script:Numbers.wallSeconds } else { 0 })),
        $script:ExePath, $script:ExeBytes, $script:ExeSha))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| | |")
    [void]$md.AppendLine("|---|---|")
    [void]$md.AppendLine("| Shell | $($script:ShellName) |")
    [void]$md.AppendLine("| Cycles | $($script:Numbers.cycles) (record cycles: $($script:Numbers.recordCycles); record every $RecordEveryCycles) |")
    [void]$md.AppendLine("| Replay | $ReplayPreset$(if ($ReplayPreset -eq "soak") { " (${ReplaySeconds} s history, $ReplaySaves saves, $($script:Numbers.replayClips) clip(s))" }) |")
    [void]$md.AppendLine("| Scene switches | $($script:Numbers.sceneSwitches) |")
    [void]$md.AppendLine("| Source toggles | $($script:Numbers.sourceToggles) |")
    [void]$md.AppendLine("| Command channel | obs-websocket v5 on 127.0.0.1:$($script:Remote.Port), $($script:Numbers.remoteRequests) request(s), $($script:Numbers.remoteFailures) failure(s) |")
    [void]$md.AppendLine("| Stream | $StreamPreset$(if ($script:Stream.Port -gt 0) { " (loopback 127.0.0.1:$($script:Stream.Port))" }) |")
    [void]$md.AppendLine("| Warm-up / startup window | $WarmupSeconds s (log gates start here) |")
    [void]$md.AppendLine("| Artifacts | ``soak.json``, ``soak.md``, ``samples.csv`` |")
    [void]$md.AppendLine("")

    [void]$md.AppendLine("## Gates")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Status | Gate | Measured | Limit | Detail |")
    [void]$md.AppendLine("|---|---|---|---|---|")
    foreach ($check in $script:Checks) {
        $detail = ([string]$check.Detail) -replace '\|', '\|'
        [void]$md.AppendLine(("| {0} | {1} | {2} | {3} | {4} |" -f
            $check.Status, $check.Name, $check.Measured, $check.Limit, $detail))
    }
    [void]$md.AppendLine("")

    [void]$md.AppendLine("## Working set curve (10-minute buckets)")
    [void]$md.AppendLine("")
    if ($curve.Count -eq 0) {
        [void]$md.AppendLine("No samples. The app did not launch or the run was too short.")
    } else {
        [void]$md.AppendLine("| Minute | Samples | WS min MB | WS avg MB | WS max MB | Threads | Handles |")
        [void]$md.AppendLine("|---|---|---|---|---|---|---|")
        foreach ($row in $curve) {
            [void]$md.AppendLine(("| {0} | {1} | {2} | {3} | {4} | {5} | {6} |" -f
                $row.minute, $row.samples, $row.workingSetMinMb, $row.workingSetAvgMb,
                $row.workingSetMaxMb, (Format-Num $row.threads "{0:F0}"), (Format-Num $row.handles "{0:F0}")))
        }
    }
    [void]$md.AppendLine("")

    [void]$md.AppendLine("## Recordings")
    [void]$md.AppendLine("")
    if ($recordings.Count -eq 0) {
        [void]$md.AppendLine("No recording files were produced.")
    } else {
        [void]$md.AppendLine("``Duration`` is the container (the longest stream, in practice the audio) and ``Video`` is the last video packet timestamp - the picture's own length. ``Drift`` and ``Drops`` are the engine's stop report for that file: video minus audio at the stop, and 10 ms audio chunks the mixer discarded because the output fell behind.")
        [void]$md.AppendLine("")
        [void]$md.AppendLine("| Cycle | Kind | File | Duration s | Delta % | Video s | Video Delta % | Drift ms | Drops | Video | Audio | Bytes |")
        [void]$md.AppendLine("|---|---|---|---|---|---|---|---|---|---|---|---|")
        foreach ($recording in $recordings) {
            [void]$md.AppendLine(("| {0} | {1} | ``{2}`` | {3} | {4} | {5} | {6} | {7} | {8} | {9} | {10} | {11} |" -f
                $recording.cycle, $recording.kind, (Split-Path -Leaf $recording.file),
                (Format-Num $recording.durationSec "{0:F2}"),
                (Format-Num $recording.deltaPct "{0:F2}"),
                (Format-Num $recording.videoSpanSec "{0:F2}"),
                (Format-Num $recording.videoDeltaPct "{0:F2}"),
                (Format-Num $recording.driftMs "{0:F1}"),
                $recording.audioDrops,
                $recording.videoStreams, $recording.audioStreams, $recording.bytes))
        }
    }
    [void]$md.AppendLine("")

    [void]$md.AppendLine("## Replay clips")
    [void]$md.AppendLine("")
    if ($ReplayPreset -eq "off") {
        [void]$md.AppendLine("Replay was not requested ($ReplayPreset).")
    } elseif ($replayClips.Count -eq 0) {
        [void]$md.AppendLine("No replay clips were produced.")
    } else {
        [void]$md.AppendLine("Two saves were pressed inside one second (the case that used to collide on one file name) and one after the ring wrapped. Every clip is its own file; a duration under 1.5 s or a missing video stream is a failure.")
        [void]$md.AppendLine("")
        [void]$md.AppendLine("| Cycle | Kind | File | Duration s | Video | Audio | Bytes |")
        [void]$md.AppendLine("|---|---|---|---|---|---|---|")
        foreach ($clip in $replayClips) {
            [void]$md.AppendLine(("| {0} | {1} | ``{2}`` | {3} | {4} | {5} | {6} |" -f
                $clip.cycle, $clip.kind, (Split-Path -Leaf $clip.file),
                (Format-Num $clip.durationSec "{0:F2}"),
                $clip.videoStreams, $clip.audioStreams, $clip.bytes))
        }
    }
    [void]$md.AppendLine("")

    if ($script:CycleFailures.Count -gt 0 -or $script:RecordFailures.Count -gt 0) {
        [void]$md.AppendLine("## Cycle and recording failures")
        [void]$md.AppendLine("")
        foreach ($failure in @($script:CycleFailures | Select-Object -First 20)) {
            [void]$md.AppendLine("- cycle: $failure")
        }
        foreach ($failure in @($script:RecordFailures | Select-Object -First 20)) {
            [void]$md.AppendLine("- record: $failure")
        }
        if (($script:CycleFailures.Count + $script:RecordFailures.Count) -gt 40) {
            [void]$md.AppendLine("- ... (see the full arrays in soak.json)")
        }
        [void]$md.AppendLine("")
    }

    [void]$md.AppendLine("## Log counters (after the $WarmupSeconds s startup window)")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Counter | Value |")
    [void]$md.AppendLine("|---|---|")
    [void]$md.AppendLine("| AcquireSync(1) timeouts | $($script:Numbers.acquireSyncTimeouts) |")
    [void]$md.AppendLine("| engine shared / ring stalled lines | $($script:Numbers.engineSharedStalls) |")
    [void]$md.AppendLine("| GPU device-lost lines | $($script:Numbers.gpuDeviceLosses) |")
    [void]$md.AppendLine("| FFI event-queue overflows | $($script:Numbers.ffiQueueOverflows) |")
    [void]$md.AppendLine("| engine perf windows / missed frames | $($script:LogCounters.PerfWindows) / $($script:Numbers.engineMissedTotal) |")
    [void]$md.AppendLine("| perf windows that played a scene transition | $($script:Numbers.transitionWindows) |")
    [void]$md.AppendLine("| UI-thread layout saves | $($script:Numbers.layoutSaves) |")
    [void]$md.AppendLine("| GPU epoch changes / LUID mismatches | $($script:LogCounters.EpochChanges) / $($script:LogCounters.LuidMismatches) |")
    [void]$md.AppendLine("| Last preview fps / shared-preview frames | $(Format-Num $script:Numbers.previewFpsLast "{0:F1}") / $($script:Numbers.previewFramesLast) |")
    [void]$md.AppendLine("| Last engine fps / render skipped | $(Format-Num $script:Numbers.engineFpsLast "{0:F1}") / $($script:Numbers.renderSkippedLast) |")
    [void]$md.AppendLine("")

    [void]$md.AppendLine("## What was driven")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("- Scene switches via the obs-websocket v5 ``SetCurrentProgramScene``; each seeded scene has its own transition (Cut / Fade / Swipe), so the engine's GPU transition path runs on the switch. $($script:Numbers.transitionWindows) engine perf window(s) reported the ``scene transition`` main-canvas reason.")
    [void]$md.AppendLine("- Source visibility via ``SetSceneItemEnabled`` on the active scene's first item (a test pattern, or the display capture on the third scene).")
    [void]$md.AppendLine("- Both canvases: the program canvas is composed for the Preview dock and the encoder; ``record.vertical_too`` requests the vertical companion file.")
    [void]$md.AppendLine("- The Preview dock's shared-preview stats are sampled every $SampleSeconds s (fps, frame counter, path).")
    [void]$md.AppendLine("- Recording start/stop through $RecordVia, with ``$RecordSeconds`` s requested per record cycle.")
    if ($StreamPreset -eq "loopback") {
        [void]$md.AppendLine("- Local RTMP listener on 127.0.0.1:$($script:Stream.Port): the shell streamed to real FFmpeg ingest for the session; the FLV is probed at the end.")
    }
    [void]$md.AppendLine("")

    [void]$md.AppendLine("## Honest limits")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("- **No second machine.** Link over a real network, a second PC's ingest and multi-PC timing are not exercised. The Link loopback soak is ``tools/soak-link.ps1``.")
    [void]$md.AppendLine("- **No real stream key.** ``-StreamPreset loopback`` proves handshake, muxing and flush on loopback; it does not prove DNS/NAT/TLS, service auth, CDN rules or a real network drop.")
    [void]$md.AppendLine("- **Projects and Soundboard are not addressable over the remote protocol.** They are not driven. The Soundboard dock can be opened, but no pad is triggered (no request, and the seeded profile has no pads).")
    [void]$md.AppendLine("- **Studio mode is startup-only here.** The Qt remote host refuses the studio requests (205/506), so it is only driven with ``-StudioMode`` (``--studio-mode``). The default run is the normal composition.")
    [void]$md.AppendLine("- **``SetCurrentSceneTransition`` is refused by both shells.** The seeded per-scene transition is the transition actually played; a run cannot rotate transition kinds through the remote, only by editing the seed.")
    [void]$md.AppendLine("- **The 10-minute baseline gates need a run of at least 11 minutes.** Shorter validation runs report them UNMEASURED instead of inventing a pass.")
    [void]$md.AppendLine("- **ffprobe and nvidia-smi are optional.** Without ffprobe the recording duration/video-span/stream gates are UNMEASURED and a recording is still checked for existence; without nvidia-smi GPU memory is n/a.")
    [void]$md.AppendLine("- **The drift and audio-drops gates read the engine log, not ffprobe.** They need the ``output stop:`` line that ``ferrous-output`` writes when an output finalises; a build from before that line reports them UNMEASURED rather than inventing a pass.")
    [void]$md.AppendLine("- **Qt stderr has no timestamps.** Log counters are counted from a byte offset taken at the end of the startup window, not from wall-clock parsing.")
    [void]$md.AppendLine("- **The app is one process on one machine.** A GPU driver TDR, a locked desktop or an RDP session can fail a run for reasons outside the shell; the report keeps the exit code and the log tail so that is visible.")
    [void]$md.AppendLine("")

    [void]$md.AppendLine("## Artifacts")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("- ``soak.json`` - ferrous.soak v1 (gates, numbers, curve, recordings, notes)")
    [void]$md.AppendLine("- ``soak.md`` - this summary")
    [void]$md.AppendLine("- ``samples.csv`` - every $SampleSeconds s sample and every cycle timestamp")
    if ($Verdict -eq "PASS" -and -not $Keep) {
        [void]$md.AppendLine("- On this passing run the heavy evidence (recordings, profile, engine log, raw app logs, stream capture) was deleted; rerun with ``-Keep`` to keep it.")
    } else {
        [void]$md.AppendLine("- The heavy evidence was kept beside this report (failures always keep it).")
    }

    $mdPath = Join-Path $script:OutDir "soak.md"
    [System.IO.File]::WriteAllText($mdPath, $md.ToString(), $Utf8NoBom)
    Write-Step ("report: {0}" -f $jsonPath)
    Write-Step ("summary: {0}" -f $mdPath)
    Write-Step ("samples: {0}" -f $script:CsvPath)
}

function Clear-PassArtifacts([string]$Verdict) {
    if ($Verdict -ne "PASS" -or $Keep) { return }
    foreach ($target in @($script:RecordFolder, $script:ProfileDir, $script:ConfigDir, $script:EngineDir)) {
        if ($target -and (Test-Path -LiteralPath $target)) {
            try { Remove-Item -LiteralPath $target -Recurse -Force -ErrorAction Stop } catch { }
        }
    }
    foreach ($file in @($script:QtStdout, $script:QtStderr, $script:Stream.OutLog, $script:Stream.ErrLog)) {
        if ($file -and (Test-Path -LiteralPath $file)) {
            try { Remove-Item -LiteralPath $file -Force -ErrorAction Stop } catch { }
        }
    }
}

function Get-LiveShellProcesses {
    $names = @("ferrous_qt")
    if ($script:ExePath) {
        $exeName = [System.IO.Path]::GetFileNameWithoutExtension($script:ExePath)
        if ($exeName -and ($names -notcontains $exeName)) { $names += $exeName }
    }
    return @(Get-Process -Name $names -ErrorAction SilentlyContinue)
}

function Add-ComparisonToReport([string]$BaselinePath, [string]$CandidatePath) {
    $compareScript = Join-Path $PSScriptRoot "soak-compare.ps1"
    if (-not (Test-Path -LiteralPath $compareScript -PathType Leaf)) {
        Add-Note "comparison skipped: $compareScript is missing"
        return ""
    }
    if (-not (Test-Path -LiteralPath $CandidatePath -PathType Leaf)) {
        Add-Note "comparison skipped: $CandidatePath is missing"
        return ""
    }
    $compareJson = Join-Path $script:OutDir "compare.json"
    $compareMd = Join-Path $script:OutDir "compare.md"
    $output = @()
    $code = -1
    try {
        $output = @(& $compareScript -Baseline $BaselinePath -Path $CandidatePath `
                -OutJson $compareJson -Markdown $compareMd -Quiet -Embedded 2>&1)
        $code = [int]$LASTEXITCODE
    } catch {
        Add-Note ("comparison failed: {0}" -f $_.Exception.Message)
        return ""
    }
    if ($code -eq 4) {
        Add-Note ("comparison failed (exit 4): {0}" -f (($output | ForEach-Object { [string]$_ }) -join " | "))
        return ""
    }
    $verdict = "UNMEASURED"
    if (Test-Path -LiteralPath $compareJson) {
        try {
            $compareDoc = Get-Content -LiteralPath $compareJson -Raw | ConvertFrom-Json -ErrorAction Stop
            $verdict = [string]$compareDoc.overall
        } catch { }
    }
    $compareText = ""
    if (Test-Path -LiteralPath $compareMd) {
        try { $compareText = [System.IO.File]::ReadAllText($compareMd) } catch { }
    }
    $mdPath = Join-Path $script:OutDir "soak.md"
    if (Test-Path -LiteralPath $mdPath) {
        $existing = [System.IO.File]::ReadAllText($mdPath)
        $append = "`n## Comparison to baseline`n`n" +
            ("Compared against ``{0}``.`n`n" -f $BaselinePath) +
            ("Verdict: **{0}** (soak-compare exit {1}; see ``compare.json`` / ``compare.md``).`n`n" -f $verdict, $code) +
            $compareText
        [System.IO.File]::WriteAllText($mdPath, $existing + $append, $Utf8NoBom)
    }
    Add-Note ("comparison to baseline: {0} (soak-compare exit {1}; compare.json, compare.md)" -f $verdict, $code)
    return $verdict
}

# --- Main ------------------------------------------------------------------

$script:ExePath = if ($Exe) {
    Get-FullPath $Exe $RepoRoot
} else {
    Get-FullPath $(if ($Shell -eq "qt") { "ui-qt\build\ferrous_qt.exe" } else { "target\release\ferrous.exe" }) $RepoRoot
}
$script:ExeDir = Split-Path -Parent $script:ExePath
$script:ShellName = $Shell
$script:ReplayVerticalRequested = ($ReplayPreset -eq "soak")
if (-not $RecordVia) { $RecordVia = "hotkey" }
if (-not $OutDir) {
    $OutDir = Join-Path $env:TEMP ("ferrous-soak-app-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
}
$script:OutDir = Get-FullPath $OutDir $RepoRoot
if (-not $ProfileDir) {
    $script:ProfileDir = Join-Path $script:OutDir "profile"
} elseif ([System.IO.Path]::IsPathRooted($ProfileDir)) {
    $script:ProfileDir = [System.IO.Path]::GetFullPath($ProfileDir)
} else {
    $script:ProfileDir = [System.IO.Path]::GetFullPath((Join-Path $script:OutDir $ProfileDir))
}
$script:RecordFolder = Join-Path $script:OutDir "recordings"
$script:ConfigDir = Join-Path $script:OutDir "config"
# `profiles/`, `collections/` and `active.json` live in the engine config dir for the classic app
# (`FERROUS_CONFIG_DIR`) and in the Qt profile store for the Qt shell. Both shells read the same
# JSON; only the root differs.
$script:LibraryDir = if ($Shell -eq "qt") { $script:ProfileDir } else { $script:ConfigDir }
$script:EngineDir = Join-Path $script:OutDir "engine"
$script:QtStdout = Join-Path $script:OutDir "app.stdout.log"
$script:QtStderr = Join-Path $script:OutDir "app.stderr.log"
$script:CsvPath = Join-Path $script:OutDir "samples.csv"
$script:EngineLogPath = Join-Path $script:EngineDir "ferrous-studio.log"
$script:Csv = $null
$script:RunLock = $null
$script:LaunchFailed = $false
$script:FfmpegBefore = @()
$script:ExeSha = if (Test-Path -LiteralPath $script:ExePath) { Get-Sha256Short $script:ExePath } else { "n/a" }
$script:ExeBytes = if (Test-Path -LiteralPath $script:ExePath) { (Get-Item -LiteralPath $script:ExePath).Length } else { 0 }
$script:Ffprobe = Find-Tool "ffprobe.exe" $Ffprobe $script:ExeDir
$script:Ffmpeg = Find-Tool "ffmpeg.exe" $Ffmpeg $script:ExeDir
$script:NvidiaSmi = Find-Tool "nvidia-smi.exe" "" ""
if (-not $script:NvidiaSmi) { $script:NvidiaSmi = Find-Tool "nvidia-smi" "" "" }
$script:GpuFailures = 0
$script:CompareToPath = ""
$script:CompareBaselineDoc = $null
$script:CompareScript = Join-Path $PSScriptRoot "soak-compare.ps1"

# Validation before any side effect.
if ($RecordSeconds -gt $CycleSeconds) {
    Write-Host "-RecordSeconds $RecordSeconds is greater than -CycleSeconds $CycleSeconds; a record cycle would exceed the 2 x CycleSeconds wedge gate." -ForegroundColor Red
    Write-Host "Use a shorter recording or a longer cycle." -ForegroundColor Red
    exit 1
}
if (($Minutes * 60.0) -le ($WarmupSeconds + $CycleSeconds)) {
    Write-Host ("-Minutes {0} is too short: warm-up is {1} s and one cycle is {2} s." -f $Minutes, $WarmupSeconds, $CycleSeconds) -ForegroundColor Red
    exit 1
}

# Validate -CompareTo before the lock and the launch: a bad baseline must not waste a long run.
if ($CompareTo) {
    $script:CompareToPath = Get-FullPath $CompareTo $RepoRoot
    if (-not (Test-Path -LiteralPath $script:CompareToPath -PathType Leaf)) {
        Write-Host ("-CompareTo baseline not found: {0}" -f $script:CompareToPath) -ForegroundColor Red
        exit 1
    }
    if (-not (Test-Path -LiteralPath $script:CompareScript -PathType Leaf)) {
        Write-Host ("-CompareTo needs tools/soak-compare.ps1, which is missing: {0}" -f $script:CompareScript) -ForegroundColor Red
        exit 1
    }
    try {
        $baselineDoc = Get-Content -LiteralPath $script:CompareToPath -Raw | ConvertFrom-Json -ErrorAction Stop
        if ([string]$baselineDoc.schema -ne "ferrous.soak" -or [int]$baselineDoc.version -ne 1) {
            throw "not a ferrous.soak v1 document"
        }
        $script:CompareBaselineDoc = $baselineDoc
    } catch {
        Write-Host ("-CompareTo is not a valid ferrous.soak v1 document: {0} ({1})" -f
            $script:CompareToPath, $_.Exception.Message) -ForegroundColor Red
        exit 1
    }
}

# Refuse to run against a live single-instance shell (and serialize soak runs).
if (-not $DryRun) {
    $live = @(Get-LiveShellProcesses)
    if ($live.Count -gt 0) {
        Write-Host "refusing to start: another $($script:ShellName) shell is already running." -ForegroundColor Red
        Write-Host ("  live pid(s): {0}" -f (($live | ForEach-Object { "$($_.Id) ($($_.Path))" }) -join "; ")) -ForegroundColor Red
        Write-Host "  Both shells hold a single-instance profile lock and the global hotkeys." -ForegroundColor Red
        Write-Host "  Close it (or let the owning session finish) and rerun the soak." -ForegroundColor Red
        exit 3
    }
    $lockPath = Join-Path $env:TEMP "ferrous-soak-app.lock"
    try {
        $script:RunLock = [System.IO.File]::Open($lockPath, [System.IO.FileMode]::OpenOrCreate,
            [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
        $script:RunLock.SetLength(0)
        $lockBytes = [System.Text.Encoding]::UTF8.GetBytes("pid=$PID started=$(Get-Date -Format o)`n")
        $script:RunLock.Write($lockBytes, 0, $lockBytes.Length)
        $script:RunLock.Flush()
    } catch {
        Write-Host "refusing to start: another soak-app run holds $lockPath." -ForegroundColor Red
        Write-Host "  If no soak is running, delete that file and retry." -ForegroundColor Red
        exit 3
    }
}

# Dry run: state the plan without touching the profile or launching the shell.
$remotePort = 0
do { $remotePort = Get-FreePort } while ($remotePort -lt 1024)
$streamPort = if ($StreamPreset -eq "loopback") { Get-FreePort } else { 0 }
$streamServer = if ($StreamPreset -eq "loopback") { "rtmp://127.0.0.1:$streamPort/live" } else { "rtmp://127.0.0.1:1/live" }
$streamKey = if ($StreamPreset -eq "loopback") { "soak" } else { "off" }
$plannedCycles = [Math]::Max(0, [int][Math]::Floor((($Minutes * 60.0) - $WarmupSeconds) / $CycleSeconds))
$plannedRecords = if ($plannedCycles -gt 0) { [int][Math]::Ceiling($plannedCycles / $RecordEveryCycles) } else { 0 }
try {
    $outRoot = [System.IO.Path]::GetPathRoot($script:OutDir)
    $freeBytes = [System.IO.DriveInfo]::new($outRoot).AvailableFreeSpace
} catch { $freeBytes = $null }
if (-not $DryRun -and $null -ne $freeBytes -and $freeBytes -lt (3GB)) {
    Write-Host ("refusing to start: only {0:F1} GB free on {1}; a 2-hour run can write 2-5 GB of recordings." -f
        ($freeBytes / 1GB), $outRoot) -ForegroundColor Red
    if ($script:RunLock) { $script:RunLock.Dispose() }
    exit 1
}
if (-not $DryRun -and $plannedRecords -lt 1) {
    Write-Host ("this window has no record cycle ({0} planned cycles, one record every {1}); lower -RecordEveryCycles or lengthen -Minutes" -f $plannedCycles, $RecordEveryCycles) -ForegroundColor Red
    if ($script:RunLock) { $script:RunLock.Dispose() }
    exit 1
}

if ($DryRun) {
    Write-Host "Ferrous Studio soak - dry run ($($script:ShellName) shell was NOT launched)" -ForegroundColor Cyan
    Write-Host ""
    Write-Host ("shell:        {0}" -f $script:ShellName)
    Write-Host ("exe:          {0}" -f $script:ExePath)
    Write-Host ("              {0}" -f $(if (Test-Path -LiteralPath $script:ExePath) { "present, $($script:ExeBytes) bytes, sha256 $($script:ExeSha)" } else { "MISSING (a real run would exit 1)" }))
    Write-Host ("out dir:      {0}" -f $script:OutDir)
    Write-Host ("profile:      {0}" -f $script:LibraryDir)
    Write-Host ("recordings:   {0}" -f $script:RecordFolder)
    Write-Host ("remote:       ws://127.0.0.1:{0} (obs-websocket v5, loopback, no password)" -f $remotePort)
    Write-Host ("stream:       {0}{1}" -f $StreamPreset, $(if ($streamPort -gt 0) { " on 127.0.0.1:$streamPort" } else { "" }))
    Write-Host ("record via:   {0}; {1} s every {2} cycles; vertical companion: {3}" -f
        $RecordVia, $RecordSeconds, $RecordEveryCycles, (-not $NoVerticalRecord))
    Write-Host ("replay:       {0}{1}" -f $ReplayPreset, $(if ($ReplayPreset -eq "soak") {
                " ({0} s history, {1} saves: two in one second + one after the wrap, vertical clips: {2})" -f
                $ReplaySeconds, $ReplaySaves, $script:ReplayVerticalRequested
            } else { "" }))
    Write-Host ("hotkeys:      record={0} replay={1} save={2} stream={3} (SendInput, no focus needed)" -f
        $script:Hotkeys.Recording, $script:Hotkeys.Replay, $script:Hotkeys.SaveReplay, $script:Hotkeys.Streaming)
    Write-Host ("warm-up:      {0} s; sample every {1} s; cycle {2} s" -f $WarmupSeconds, $SampleSeconds, $CycleSeconds)
    Write-Host ("timeline:     ~{0} cycles, ~{1} recording cycle(s), ~{2:0} min of video requested" -f
        $plannedCycles, $plannedRecords, ($plannedRecords * $RecordSeconds / 60.0))
    if ($null -ne $freeBytes) {
        Write-Host ("disk free:    {0:F1} GB on {1} (the run refuses with < 3 GB)" -f ($freeBytes / 1GB), $outRoot)
    }
    Write-Host ("seed scenes:  Soak Cut (test pattern + title, cut), Soak Fade (720p bars + title, fade 450 ms), Soak Swipe (display + bars, swipe 300 ms)")
    Write-Host ("tools:        ffprobe={0} ffmpeg={1} nvidia-smi={2}" -f
        $(if ($script:Ffprobe) { $script:Ffprobe } else { "MISSING" }),
        $(if ($script:Ffmpeg) { $script:Ffmpeg } else { "MISSING" }),
        $(if ($script:NvidiaSmi) { $script:NvidiaSmi } else { "MISSING" }))
    Write-Host ("live shell:   {0}" -f $(if (@(Get-LiveShellProcesses).Count -gt 0) { "another $($script:ShellName) shell is live; a real run would refuse with exit 3" } else { "none" }))
    if ($CompareTo) {
        $template = ""
        if ($null -ne $script:CompareBaselineDoc -and $script:CompareBaselineDoc.measured -eq $false) {
            $template = " (template: measured=false -> all gates/metrics UNMEASURED)"
        }
        Write-Host ("compare to:   {0}{1}" -f $script:CompareToPath, $template)
        Write-Host ("              soak-compare: {0}" -f $script:CompareScript)
    } else {
        Write-Host "compare to:   off"
    }
    Write-Host ""
    Write-Host "Gates (same numbers the real run enforces):"
    Write-Host ("  app alive at end ............ process still running at the end")
    Write-Host ("  app exited by script ........ WM_CLOSE, exit 0, no force kill")
    Write-Host ("  no orphan ferrous_qt ........ no process survives the script")
    Write-Host ("  no wedge (cycle gap) ........ <= {0} s (2 x {1} s)" -f (2 * $CycleSeconds), $CycleSeconds)
    Write-Host ("  no wedge (window hung) ...... <= {0} s not responding" -f $MaxWindowHungSeconds)
    Write-Host ("  working set growth .......... < {0}% from the 10-minute baseline" -f $MaxWorkingSetGrowthPct)
    Write-Host ("  thread growth ............... < {0}" -f $MaxThreadGrowth)
    Write-Host ("  handle growth ............... < {0}" -f $MaxHandleGrowth)
    Write-Host ("  no AcquireSync timeout ...... 0 after the {0} s startup window" -f $WarmupSeconds)
    Write-Host ("  no engine shared stalled .... 0 after the startup window")
    Write-Host ("  no GPU device loss .......... 0 after the startup window")
    Write-Host ("  recording files ............. 1 main (+ 1 vertical unless -NoVerticalRecord) per record cycle")
    Write-Host ("  recording duration .......... within {0}% of {1} s (ffprobe: container = the audio's length)" -f $MaxRecordDurationDeviationPct, $RecordSeconds)
    Write-Host ("  recording video span ........ within {0}% of {1} s (ffprobe: last video packet = the picture's length)" -f $MaxRecordDurationDeviationPct, $RecordSeconds)
    Write-Host ("  recording drift ............. <= {0} ms per stop (engine output stop report: video minus audio)" -f $MaxRecordDriftMs)
    Write-Host ("  recording audio drops ....... 0 (engine output stop report: mixer chunks lost for this output)")
    Write-Host ("  recording stream count ...... 1 video + 1 audio (or -AllowVideoOnly)")
    if ($ReplayPreset -eq "soak") {
        Write-Host ("  replay clips ................ every requested save produced its own clip (no overwrite)")
        Write-Host ("  replay save ................. every clip > 1.5 s with a video stream")
    }
    if ($StreamPreset -eq "loopback") {
        Write-Host ("  stream received ............. finalised FLV within 5% of the session, 2 streams")
    }
    Write-Host ""
    Write-Host "dry run: no profile was written, no port was left bound, no shell was started." -ForegroundColor Cyan
    if ($script:RunLock) { $script:RunLock.Dispose() }
    exit 0
}

# --- Create the throwaway store and launch ---------------------------------

# The default OutDir is fresh, but an explicit -OutDir may be reused. Clear a throwaway profile
# that lives under it so a stale collection/lock cannot decide this run. A profile outside OutDir
# is never deleted; it is used as-is with a note.
if (Test-Path -LiteralPath $script:ProfileDir) {
    $profileFull = [System.IO.Path]::GetFullPath($script:ProfileDir)
    $outFull = [System.IO.Path]::GetFullPath($script:OutDir)
    $underOut = $profileFull.StartsWith($outFull + [System.IO.Path]::DirectorySeparatorChar,
        [System.StringComparison]::OrdinalIgnoreCase)
    if ($underOut) {
        try { Remove-Item -LiteralPath $profileFull -Recurse -Force -ErrorAction Stop } catch { }
    } else {
        Add-Note "the profile dir is outside the out dir; it is used as-is: $profileFull"
    }
}

New-Item -ItemType Directory -Path $script:OutDir -Force | Out-Null
foreach ($dir in @($script:RecordFolder, $script:ConfigDir, $script:EngineDir,
        (Join-Path $script:LibraryDir "profiles"), (Join-Path $script:LibraryDir "collections"))) {
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
}

if (-not (Test-Path -LiteralPath $script:ExePath -PathType Leaf)) {
    $script:LaunchFailed = $true
    Add-Check "launch" "FAIL" "missing" $script:ExePath "the executable does not exist: $($script:ExePath)" 1
} else {
    $settings = New-SoakSettings $remotePort ($script:RecordFolder.Replace('\', '/')) $streamServer $streamKey (-not $NoVerticalRecord) $script:Ffmpeg ($ReplayPreset -eq "soak") $ReplaySeconds ($ReplayPreset -eq "soak")
    $collection = New-SoakCollection
    $settingsJson = ($settings | ConvertTo-Json -Depth 20)
    $collectionJson = ($collection | ConvertTo-Json -Depth 20)

    [System.IO.File]::WriteAllText((Join-Path $script:LibraryDir "profiles\Default.json"), $settingsJson, $Utf8NoBom)
    [System.IO.File]::WriteAllText((Join-Path $script:LibraryDir "collections\Default.json"), $collectionJson, $Utf8NoBom)
    [System.IO.File]::WriteAllText((Join-Path $script:LibraryDir "active.json"),
        "{`"profile`":`"Default`",`"collection`":`"Default`"}`n", $Utf8NoBom)
    $seedSettingsPath = Join-Path $script:OutDir "seed-settings.json"
    $seedCollectionPath = Join-Path $script:OutDir "seed-collection.json"
    [System.IO.File]::WriteAllText($seedSettingsPath, $settingsJson, $Utf8NoBom)
    [System.IO.File]::WriteAllText($seedCollectionPath, $collectionJson, $Utf8NoBom)

    $script:Csv = [System.IO.StreamWriter]::new($script:CsvPath, $false, $Utf8NoBom)
    $script:Csv.AutoFlush = $true
    $script:Csv.WriteLine($script:CsvHeader)

    $script:Remote.Port = $remotePort
    $script:Stream.Enabled = ($StreamPreset -eq "loopback")
    $script:Stream.Port = $streamPort
    $script:Stream.File = Join-Path $script:OutDir "stream-capture.flv"
    $script:Stream.OutLog = Join-Path $script:OutDir "stream-ffmpeg.out.log"
    $script:Stream.ErrLog = Join-Path $script:OutDir "stream-ffmpeg.err.log"

    if ($script:Stream.Enabled) {
        if (-not $script:Ffmpeg) {
            $script:LaunchFailed = $true
            Add-Check "stream listener" "FAIL" "ffmpeg missing" "an ffmpeg.exe on PATH" `
                "-StreamPreset loopback needs ffmpeg for the local RTMP listener" 1
        } else {
            try {
                $listener = Start-StreamListener $script:Ffmpeg $streamPort $script:Stream.File $script:Stream.OutLog $script:Stream.ErrLog
            } catch {
                $listener = $null
            }
            if (-not $listener) {
                $script:LaunchFailed = $true
                Add-Check "stream listener" "FAIL" "did not bind" "127.0.0.1:$streamPort" `
                    "ffmpeg -listen 1 did not open the loopback RTMP port" 1
            } else {
                $script:Stream.Listener = $listener
                Write-Step ("stream listener: rtmp://127.0.0.1:{0}/live/soak -> {1}" -f $streamPort, $script:Stream.File)
            }
        }
    }

    if (-not $script:LaunchFailed) {
        try {
            try {
                $script:FfmpegBefore = @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue |
                    ForEach-Object { $_.ProcessId })
            } catch {
                $script:FfmpegBefore = @()
            }

            $appEnv = @{
                FERROUS_CONFIG_DIR          = $script:ConfigDir
                FERROUS_LOG_DIR             = $script:EngineDir
                FERROUS_PERF_LOG            = "1"
                FERROUS_GPU_STATS           = "1"
                FERROUS_CAPTURE_STATS       = "1"
            }
            if ($script:ShellName -eq "qt") {
                # The Qt shell reads its profile store itself and logs to stderr; the classic app
                # uses the engine's config dir only (same files, same library layout).
                $appEnv.FERROUS_QT_PROFILE_DIR = $script:ProfileDir
                $appEnv.QT_ASSUME_STDERR_HAS_CONSOLE = "1"
            }
            $arguments = if ($script:ShellName -eq "qt") {
                @("--window-size", "1440x860", "--theme", "graphite", "--settings", $seedSettingsPath)
            } else {
                @()
            }
            if ($StudioMode -and $script:ShellName -eq "qt") { $arguments += "--studio-mode" }
            $argumentLine = ($arguments | ForEach-Object { Quote-Arg $_ }) -join " "

            $startParams = @{
                FilePath               = $script:ExePath
                ArgumentList           = $argumentLine
                WorkingDirectory       = $script:ExeDir
                PassThru               = $true
                RedirectStandardOutput = $script:QtStdout
                RedirectStandardError  = $script:QtStderr
            }
            if ((Get-Command Start-Process).Parameters.ContainsKey("Environment")) {
                $startParams.Environment = $appEnv
                $script:App = Start-Process @startParams
            } else {
                $old = @{}
                foreach ($key in $appEnv.Keys) {
                    $old[$key] = [Environment]::GetEnvironmentVariable($key)
                    [Environment]::SetEnvironmentVariable($key, $appEnv[$key])
                }
                try { $script:App = Start-Process @startParams }
                finally {
                    foreach ($key in $old.Keys) {
                        [Environment]::SetEnvironmentVariable($key, $old[$key])
                    }
                }
            }
            $script:AppId = $script:App.Id
            $script:StartWall = Now-Ms
            $script:NextSampleAt = $script:StartWall
            Write-Step ("launching {0} (pid {1})" -f $script:ExePath, $script:AppId)
            Write-Step ("profile: {0}" -f $script:ProfileDir)
        } catch {
            $script:LaunchFailed = $true
            Add-Check "launch" "FAIL" "exception" "process started" $_.Exception.Message 1
        }
    }
}

# --- Run and stop -----------------------------------------------------------

if (-not $script:LaunchFailed) {
    try {
        Wait-ForStartup
        $elapsed = ((Now-Ms) - $script:StartWall) / 1000.0
        if ($elapsed -lt $WarmupSeconds) {
            Wait-WithSampling ($WarmupSeconds - $elapsed) "warmup"
        }
        $script:WarmupEndWall = Now-Ms
        Initialize-LogCounters
        Write-Step ("startup window closed at {0:0.0} s; log gates now count from here" -f
            (($script:WarmupEndWall - $script:StartWall) / 1000.0))

        if ($script:Stream.Enabled) {
            $start = Invoke-Remote "StartStream"
            if (-not $start.Ok) {
                Add-Check "stream start" "FAIL" "refused" "StartStream accepted" `
                    ("remote StartStream failed: {0} {1}" -f $start.Code, $start.Comment) 7
            } else {
                $wait = (Get-Date).AddSeconds(20)
                while ((Get-Date) -lt $wait) {
                    $status = Invoke-Remote "GetStreamStatus"
                    if ($status.Ok -and $status.Data.outputActive -eq $true) {
                        $script:Stream.Started = $true
                        $script:Stream.StartWall = Now-Ms
                        Write-Step "stream: local RTMP listener accepted the session"
                        break
                    }
                    Start-Sleep -Milliseconds 500
                }
                if (-not $script:Stream.Started) {
                    Add-Check "stream start" "FAIL" "never active" "StartStream active within 20 s" `
                        "the stream never became active; see the app/engine logs" 7
                }
            }
        }

        $script:NextCycleAt = $script:WarmupEndWall
        $script:DeadlineWall = $script:StartWall + [long]($Minutes * 60.0 * 1000.0)
        while ((Now-Ms) -lt $script:DeadlineWall) {
            if (-not (Test-AppAlive)) {
                $script:AppDiedEarly = $true
                break
            }
            if ((Now-Ms) -ge $script:NextCycleAt) {
                $cycleStart = Now-Ms
                $index = $script:Cycles.Count + 1
                Invoke-Cycle $index
                $script:NextCycleAt = $cycleStart + $CycleSeconds * 1000
                if ($script:NextCycleAt -lt (Now-Ms)) { $script:NextCycleAt = Now-Ms }
            }
            if ((Now-Ms) -ge $script:NextSampleAt) { [void](Sample-Once "sample") }
            Check-WindowHung
            Start-Sleep -Milliseconds 200
        }

        $script:AppAliveAtEnd = Test-AppAlive
        if (-not $script:AppAliveAtEnd) { $script:AppDiedEarly = $true }
        if ($script:Stream.Started) {
            Write-Step "stopping the stream"
            $stop = Invoke-Remote "StopStream" -TimeoutSec 20
            $script:Stream.StopWall = Now-Ms
            $script:Stream.StopResult = if ($stop.Ok) { "ok" } else { "code $($stop.Code) $($stop.Comment)" }
            Stop-StreamListener 30
        }
    } catch {
        $script:Fatal = $_.Exception.Message
        $failCode = if ($script:WarmupEndWall -eq 0) { 1 } else { 9 }
        Add-Check "run" "FAIL" "exception" "no exception" $script:Fatal $failCode
        $script:LaunchFailed = $true
    } finally {
        if ($script:Stream.Started -and $script:Stream.StopWall -eq 0) {
            try {
                $null = Invoke-Remote "StopStream" -TimeoutSec 10
                $script:Stream.StopWall = Now-Ms
            } catch { }
        }
        Stop-AppGracefully
        # Close the app before the listener: the publisher's disconnect is what lets ffmpeg
        # finalise the FLV. The normal path already stopped the listener inside the try.
        Stop-StreamListener 15
        Stop-RunEncoders
        if ($script:Csv) {
            try { $script:Csv.Flush(); $script:Csv.Dispose() } catch { }
            $script:Csv = $null
        }
    }
} else {
    if ($script:Csv) {
        try { $script:Csv.Flush(); $script:Csv.Dispose() } catch { }
        $script:Csv = $null
    }
    Stop-StreamListener 5
    Stop-RunEncoders
}

# --- Verdict, reports, cleanup ---------------------------------------------

if ($script:AppId -le 0) {
    # The launch never happened (missing exe, refused, failed to start). Gates that only run after a
    # launch would otherwise be absent, which reads like a pass; this is the one row that says so.
    Add-Check "setup" "FAIL" "nothing ran" "a run" "the harness did not reach the launch" 1
}
try {
    Evaluate-Gates
} catch {
    Add-Check "harness gates" "FAIL" "exception" "no exception" $_.Exception.Message 9
}
$verdict = if ($script:Fail -eq 0) { "PASS" } else { "FAIL" }
$exitCode = if ($script:Fail -eq 0) { 0 } else { $script:Fail }
$reportOk = $false
try {
    Write-Reports $verdict $exitCode
    $reportOk = $true
} catch {
    Write-Host ("report writing failed: {0}" -f $_.Exception.Message) -ForegroundColor Red
    $verdict = "FAIL"
    $exitCode = 9
}
$comparisonVerdict = ""
if ($reportOk -and $CompareTo) {
    $comparisonVerdict = Add-ComparisonToReport $script:CompareToPath (Join-Path $script:OutDir "soak.json")
}
if ($reportOk) { Clear-PassArtifacts $verdict }

if ($script:RunLock) {
    try { $script:RunLock.Dispose() } catch { }
    $lockPath = Join-Path $env:TEMP "ferrous-soak-app.lock"
    try { Remove-Item -LiteralPath $lockPath -Force -ErrorAction SilentlyContinue } catch { }
}
if ($verdict -eq "PASS") {
    Write-Host ""
    Write-Host ("SOAK-APP: PASS  ({0} cycles, {1} recording(s), {2} s)" -f
        $script:Numbers.cycles, $script:Recordings.Count, $script:Numbers.wallSeconds) -ForegroundColor Green
} else {
    Write-Host ""
    Write-Host ("SOAK-APP: FAIL (exit {0}); evidence kept in {1}" -f $exitCode, $script:OutDir) -ForegroundColor Red
}
if ($comparisonVerdict) {
    $color = if ($comparisonVerdict -eq "REGRESSED") { "Red" } elseif ($comparisonVerdict -in @("WORSE", "UNMEASURED")) { "Yellow" } else { "Green" }
    Write-Host ("SOAK-COMPARE: {0} vs {1} (compare.json, compare.md)" -f $comparisonVerdict, $script:CompareToPath) -ForegroundColor $color
}
exit $exitCode

