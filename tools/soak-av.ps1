# Ferrous A/V soak test.
#
# Launches a Ferrous build against an isolated copy of a config, records a
# deterministic test scene for N minutes (default 30), stops it the same way a
# user would (the app's own global hotkey), then uses ffprobe to report:
#
#   - container duration and file size
#   - the measured video stream (codec/profile, size, r_frame_rate and
#     avg_frame_rate, duration) and audio stream (codec, sample rate, channels,
#     duration), as ffprobe reports them; the requested settings are never used
#     as evidence
#   - media start and last PTS for video and audio
#   - expected frames = measured video duration x measured avg_frame_rate
#   - three separate checks: the A/V stream-duration mismatch (the gate), the
#     timestamp discontinuity (PTS gaps > 1.5 frame: count, largest gap, the
#     frame slots the gaps represent), and the frame-count shortfall (the drop
#     metric: measured packets vs avg_fps x duration)
#   - host quiet: GPU utilisation sampled every 3 s with nvidia-smi (3D, memory
#     and encoder) and written to <output>.gpu.csv. A sustained stretch above
#     60% for more than 60 s means another application was using the GPU, so the
#     run is INVALID (exit 6) - neither PASS nor FAIL - and the report says the
#     media numbers are listed but are not a valid gate. A legitimately heavy
#     scene can also trip it; re-run on a quiet host. Without nvidia-smi the
#     guard is reported as unavailable and does not fail the run.
#
# Two shells are supported:
#
#   -Shell egui (the shipping app): writes an isolated profiles/Default.json and
#   collections/Default.json (deterministic test scene) and starts recording
#   through the hotkey in that profile.
#
#   -Shell qt (the Qt shell): the shell reads its own profile store, so the soak
#   points FERROUS_QT_PROFILE_DIR at a fresh temp store (empty first run) and
#   seeds settings through a --settings file only when an encoder is requested.
#   Nothing at launch is asserted as the run's settings: the shell applies the
#   engine's compiled Settings::default() and, on a fresh profile, may auto-select
#   NVENC, so the report prints the measured stream from ffprobe instead. The
#   scene is the default "Scene" with a Display Capture source, desktop/mic audio,
#   MKV in the engine's default recording folder (the Videos known folder), named
#   with the default "%Y-%m-%d %H-%M-%S" pattern. The script polls that folder for
#   a new .mkv/.mp4 and moves the finished file to -Output. FERROUS_CONFIG_DIR
#   (preset store), FERROUS_LOG_DIR (engine log) and the Qt profile are all inside
#   the temp work folder; %APPDATA%\Ferrous\Ferrous Studio Qt Shell is not touched
#   by the soak.
#
# -Shell auto (default) picks qt when the -Exe is/contains ferrous_qt, otherwise
# egui. The live profile is never modified: -ConfigDir is only a source that is
# copied to %TEMP%. The app is always stopped before the script exits, even on
# failure. The pid this script started is killed, and so are the encoder children it spawned: an
# interrupted run used to leave ffmpeg.exe behind, holding the file and the port (18 were found on
# 2026-12-05). Stale soak encoders from an earlier interrupted run are swept at start; the sweep only
# matches the soak's own output names, never 'any ffmpeg'.
#
# Usage:
#   pwsh -File tools/soak-av.ps1
#   pwsh -File tools/soak-av.ps1 -Minutes 30
#   pwsh -File tools/soak-av.ps1 -Exe .\target\release\ferrous.exe -Output "$env:TEMP\soak.mkv"
#   pwsh -File tools/soak-av.ps1 -Minutes 2 -Width 1280 -Height 720 -Fps 30
#   pwsh -File tools/soak-av.ps1 -ConfigDir "$env:TEMP\ferrous-rc-config" -Keep
#   pwsh -File tools/soak-av.ps1 -SelfTest
#   pwsh -File tools/soak-av.ps1 -Shell qt -Exe .\ui-qt\build\ferrous_qt.exe -Minutes 30
#   pwsh -File tools/soak-av.ps1 -Shell qt -Exe .\ui-qt\build\ferrous_qt.exe -Minutes 0.5
#
# Device losses (egui debug builds only):
#   pwsh -File tools/soak-av.ps1 -Minutes 3 -DeviceLoss "300,600"
#   pwsh -File tools/soak-av.ps1 -Minutes 2 -DeviceLoss "240,480" -Fps 60
#   pwsh -File tools/soak-av.ps1 -Minutes 3 -DeviceLoss "300,600" -Exe .\target\debug\ferrous.exe
#   pwsh -File tools/soak-av.ps1 -SelfTest -DeviceLoss "300,600"
#
# -DeviceLoss exports FERROUS_FORCE_DEVICE_LOSS=N[,M] (the compositor device is
# destroyed on render frame N and every M frames after it) and, after the run,
# verifies every segment the recording produced: name.mkv, name (recovered).mkv,
# name (recovered 2).mkv, ... It also checks that the failed segment was not
# rewritten (SHA-256 captured when it was finalised), that no ffmpeg.exe from
# the run remains, and that the app exited 0. The hook is compiled only with
# debug_assertions, so this mode refuses a release build and the Qt shell. When
# -Exe is not given it uses target\debug\ferrous.exe; when -Encoder is not given
# it uses h264_nvenc so the in-process path rolls (recovered) segments (libx264
# is an FFmpeg-process output and keeps one file, bridging the gap).
#
# Exit codes:
#   0  pass
#   1  setup/launch error (bad exe/config/output, another Ferrous, no window)
#   2  recording is shorter than the requested duration
#   3  a stream integrity gate failed: the A/V stream duration delta is above
#      -AvDeltaSec, or the frame-count shortfall is above -MaxMissingPct. The
#      report names the gate, its measured basis and its threshold.
#   4  -FailOnGaps found a PTS discontinuity (no discontinuity gate by default)
#   5  recording never started, stayed at 0 bytes, did not stop cleanly, or has
#      no audio stream
#   6  the host was not quiet: GPU utilisation stayed above 60% for more than
#      60 s (RESULT: INVALID; the media numbers are printed but not gated), or
#      ffprobe could not read the recording. Without nvidia-smi the host guard is
#      unavailable and this code only means the ffprobe failure.
#   7  device-loss verification failed (hook never fired, a segment is missing
#      or unreadable, the segment sum is short, a failed segment was rewritten,
#      an ffmpeg.exe orphan remains, or the app did not exit 0)
#
# The recording format follows -Output's extension: .mkv (default), .mp4, .mov,
# .ts, .flv. For egui the test scene is a Test Pattern plus a generated 10 s
# 440 Hz WAV looped as a Media source, so both streams exist without a game,
# camera or microphone. For qt the scene is the engine default (Display Capture
# + desktop audio).

#Requires -Version 7.0

[CmdletBinding()]
param(
    # Ferrous executable. Relative paths resolve against the repo root.
    [string]$Exe = "target\release\ferrous.exe",

    # Which shell is launched. auto: ferrous_qt in the exe name -> qt, else egui.
    [ValidateSet("auto", "qt", "egui")]
    [string]$Shell = "auto",

    # Recording length in minutes (fractions are allowed for short runs: 0.5 = 30 s).
    [ValidateRange(0.01, 10080)]
    [double]$Minutes = 30,

    # Recording file. Its extension chooses the container.
    [string]$Output = "",

    # Config folder to COPY (read-only). Defaults to the live profile.
    [string]$ConfigDir = (Join-Path $env:APPDATA "Ferrous Studio"),

    # Keep the isolated temp config and logs after a successful run. The app is
    # still stopped; -Keep never leaves Ferrous running.
    # Evidence: close this panel after the layout applies (e.g. "preview"). Qt shell only; it
    # applies to every Qt soak, with or without -Encoder (it used to be dropped without one).
    [string]$HidePanel = "",
    # Evidence: record this collection instead of the shell's default (schema: collections/Default.json).
    [string]$CollectionFile = "",
    # Evidence: B-frames for the seeded NVENC settings (-1 keeps the engine default, 2).
    [int]$BFrames = -1,
    [switch]$Keep,

    # Overwrite an existing -Output file.
    [switch]$Force,

    # Where to put the isolated config. Defaults under %TEMP%.
    [string]$WorkDir = "",

    # Canvas/recording size. 1280x720 keeps a 30-minute run small; raise it for
    # a 1440p/4K soak.
    [ValidateRange(320, 7680)][int]$Width = 1280,
    [ValidateRange(200, 4320)][int]$Height = 720,
    [ValidateRange(1, 240)][int]$Fps = 30,

    # Portable software encoder by default; pass h264_nvenc/hevc_nvenc etc. to
    # exercise a hardware path.
    [string]$Encoder = "libx264",
    [string]$Preset = "veryfast",
    [ValidateRange(1, 51)][int]$Quality = 28,

    # A/V duration difference that fails the run, in seconds.
    [ValidateRange(0.0, 60.0)][double]$AvDeltaSec = 0.5,

    # How much shorter than the measured recording window the file may be.
    [ValidateRange(0.0, 300.0)][double]$DurationToleranceSec = 2.0,

    # Missing-frame budget as a percentage of expected frames (0 disables).
    [ValidateRange(0.0, 100.0)][double]$MaxMissingPct = 0.1,

    # Fail on any PTS gap larger than 1.5 frame intervals, not just on a short
    # tail. Off by default because some hardware encoders legitimately use VFR.
    [switch]$FailOnGaps,

    # Accept a video-only file instead of failing on a missing audio stream.
    [switch]$AllowVideoOnly,

    # Global hotkey the recording is started and stopped with. Both shells use
    # Ctrl+Alt+Shift+F12 by default (the Qt shell registers it as its built-in
    # toggle_recording chord when settings.hotkeys has no recording binding).
    [string]$Hotkey = "Ctrl+Alt+Shift+F12",

    # Debug-only GPU device-loss soak: destroy the compositor's device on render
    # frame N and every M frames after it (FERROUS_FORCE_DEVICE_LOSS=N[,M]), then
    # verify every recording segment. egui only; requires a debug build.
    [string]$DeviceLoss = "",

    # Qt only: folder to poll for the new recording. Empty = the engine default
    # (the Videos known folder, where the Qt shell records).
    [string]$RecordFolder = "",

    # Check this script's prerequisites (exe, hotkey, ffprobe, Qt DLLs/record
    # folder) without launching or recording. Exits 0 when all hard checks pass.
    [switch]$SelfTest,

    # Minimise the test window so a soak on a shared desktop does not steal
    # focus. Recording and compositing continue.
    [switch]$Minimize,

    # Allow another Ferrous process to stay open. Only the pid started here is
    # touched. Measurements may be affected by the other instance.
    [switch]$AllowOtherFerrous,

    [ValidateRange(10, 300)][int]$StartupTimeoutSec = 90,
    [ValidateRange(5, 120)][int]$StartTimeoutSec = 25,

    # Do not launch: write the isolated config and print what would run.
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$PwshPath = (Get-Command pwsh -ErrorAction Stop).Source
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Report = [System.Collections.Generic.List[string]]::new()
$script:Status = 0
$script:AppProcess = $null
$script:AppPid = 0
$script:AppExitCode = $null
$script:AppWindowHandle = [IntPtr]::Zero
$script:ActualRecording = $null
$script:IsolatedConfig = $null
$script:KeepArtifacts = [bool]$Keep
$script:SegmentHashes = @{}
$script:SegmentSizes = @{}
$script:SegmentFolder = ""
$script:SegmentStem = ""
$script:SegmentExt = ""
$script:LogOffsetAtRecordingStart = [long]0
$script:FfmpegBefore = @()

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Add-Report([string]$Text = "") {
    $script:Report.Add($Text)
    Write-Host $Text
}

function Get-FullPath([string]$Path, [string]$Base = "") {
    if ([System.IO.Path]::IsPathRooted($Path)) {
        return [System.IO.Path]::GetFullPath($Path)
    }
    if (-not $Base) { $Base = (Get-Location).Path }
    return [System.IO.Path]::GetFullPath((Join-Path $Base $Path))
}

function Test-InTemp([string]$Path) {
    $full = Get-FullPath $Path
    $temp = Get-FullPath $env:TEMP
    return $full.StartsWith($temp + [System.IO.Path]::DirectorySeparatorChar,
        [System.StringComparison]::OrdinalIgnoreCase)
}

function Reset-TempDir([string]$Path) {
    $full = Get-FullPath $Path
    if (-not (Test-InTemp $full)) {
        throw "refusing to delete a directory outside %TEMP%: $full"
    }
    if (Test-Path -LiteralPath $full) {
        Remove-Item -LiteralPath $full -Recurse -Force
    }
    New-Item -ItemType Directory -Path $full -Force | Out-Null
    return $full
}

function Set-JsonProp($Object, [string]$Name, $Value) {
    if ($null -eq $Object.PSObject.Properties[$Name]) {
        $Object | Add-Member -NotePropertyName $Name -NotePropertyValue $Value -Force
    } else {
        $Object.$Name = $Value
    }
}

function Ensure-JsonObject($Object, [string]$Name) {
    if ($null -eq $Object.PSObject.Properties[$Name] -or $null -eq $Object.$Name) {
        $Object | Add-Member -NotePropertyName $Name -NotePropertyValue ([pscustomobject]@{}) -Force
    }
    return $Object.$Name
}

function Write-JsonFile([string]$Path, $Value, [int]$Depth = 100) {
    [System.IO.File]::WriteAllText($Path, ($Value | ConvertTo-Json -Depth $Depth), $Utf8NoBom)
}

function Find-Tool([string]$Name, [string]$Fallback) {
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    if ($Fallback -and (Test-Path -LiteralPath $Fallback)) { return $Fallback }
    return $null
}

function Get-FileInfoLine([string]$Path) {
    $item = Get-Item -LiteralPath $Path
    $hash = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    return ("{0} | {1:N0} bytes | {2} | SHA-256 {3}" -f
        $item.FullName, $item.Length, $item.VersionInfo.FileVersion, $hash)
}

function Get-Sha256Short([string]$Path) {
    try { return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.Substring(0, 16) }
    catch { return "unknown" }
}

# --- Device-loss mode helpers ----------------------------------------------
# FERROUS_FORCE_DEVICE_LOSS takes N or N,M with positive integers (health.rs,
# ForceLoss::parse). Rejecting it here means a typo fails before the app runs.
function Resolve-DeviceLoss([string]$Text) {
    if (-not $Text) { return $null }
    if ($Text -notmatch '^\s*(?<first>\d+)\s*(?:,\s*(?<every>\d+)\s*)?$') {
        throw "invalid -DeviceLoss '$Text': use N or N,M with positive integers (for example 300,600)"
    }
    $first = [uint64]::Parse($Matches.first, $inv)
    if ($first -lt 1) {
        throw "invalid -DeviceLoss '$Text': the first frame must be at least 1"
    }
    $every = $null
    if ($Matches.every) {
        $every = [uint64]::Parse($Matches.every, $inv)
        if ($every -lt 1) {
            throw "invalid -DeviceLoss '$Text': the repeat interval must be at least 1"
        }
    }
    return [pscustomobject]@{
        First = $first
        Every = $every
        Text  = $(if ($null -ne $every) { "$first,$every" } else { "$first" })
    }
}

# The PE subsystem tells a debug build (console) from a release build (GUI):
# app/src/main.rs sets windows_subsystem = "windows" only when not(debug_assertions).
# Returns 2 (GUI), 3 (console), or $null when the header cannot be read.
function Get-PeSubsystem([string]$Path) {
    try {
        $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            $reader = New-Object System.IO.BinaryReader($stream)
            $stream.Position = 0x3C
            $peOffset = $reader.ReadInt32()
            if ($peOffset -le 0 -or $peOffset -ge ($stream.Length - 0x60)) { return $null }
            $stream.Position = $peOffset
            if ($reader.ReadUInt32() -ne 0x00004550) { return $null }   # "PE\0\0"
            $stream.Position = $peOffset + 0x5C
            return [int]$reader.ReadUInt16()
        } finally { $stream.Dispose() }
    } catch { return $null }
}

# Rust string literals are UTF-8, so a Latin-1 byte view finds them without a
# byte-at-a-time scan. Used by the self-test to prove the hook is in the build.
function Test-BinaryContainsText([string]$Path, [string]$Text) {
    try {
        $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            $buffer = New-Object byte[] (4MB)
            $carry = ""
            while (($read = $stream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                $chunk = $carry + [System.Text.Encoding]::Latin1.GetString($buffer, 0, $read)
                if ($chunk.IndexOf($Text, [System.StringComparison]::Ordinal) -ge 0) { return $true }
                $carry = if ($chunk.Length -gt 64) { $chunk.Substring($chunk.Length - 64) } else { $chunk }
            }
            return $false
        } finally { $stream.Dispose() }
    } catch { return $false }
}

# True for a debug build, false for a release build. The subsystem is the hard
# signal; the cargo layout and a sidecar .pdb are fallbacks for a copied exe.
function Test-DebugBuild([string]$Path) {
    $subsystem = Get-PeSubsystem $Path
    if ($subsystem -eq 3) { return $true }    # console: debug_assertions build
    if ($subsystem -eq 2) { return $false }   # GUI: release build
    $dir = Split-Path -Parent $Path
    if ((Split-Path -Leaf $dir) -ieq "debug") { return $true }
    $pdb = Join-Path $dir ([System.IO.Path]::GetFileNameWithoutExtension($Path) + ".pdb")
    return (Test-Path -LiteralPath $pdb)
}

function Test-DeviceLossName([string]$Name, [string]$Stem, [string]$Extension) {
    $pattern = '^' + [regex]::Escape($Stem) +
        '(?: \(\d+\)| \(recovered(?: \d+)?\)| \(joined(?: \d+)?\))?\.' +
        [regex]::Escape($Extension) + '$'
    return [regex]::IsMatch($Name, $pattern, [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
}

# The base segment followed by (recovered), (recovered 2), ... in numeric order.
# The base may itself carry a numeric suffix if recording_path added one.
function Get-DeviceLossSegments([string]$Folder, [string]$Stem, [string]$Extension) {
    if (-not (Test-Path -LiteralPath $Folder)) { return @() }
    $result = [System.Collections.Generic.List[object]]::new()
    $basePath = Join-Path $Folder ("{0}.{1}" -f $Stem, $Extension)
    if (Test-Path -LiteralPath $basePath -PathType Leaf) {
        $result.Add([pscustomobject]@{ Path = $basePath; Kind = "base"; Number = 0 })
    }
    $pattern = '^' + [regex]::Escape($Stem) + ' \(recovered(?: (?<n>\d+))?\)\.' +
        [regex]::Escape($Extension) + '$'
    $recovered = [System.Collections.Generic.List[object]]::new()
    foreach ($file in @(Get-ChildItem -LiteralPath $Folder -File -Force -ErrorAction SilentlyContinue)) {
        if ($file.Name -notmatch $pattern) { continue }
        $number = if ($Matches.n) { [int]$Matches.n } else { 1 }
        $recovered.Add([pscustomobject]@{ Path = $file.FullName; Kind = "recovered"; Number = $number })
    }
    foreach ($entry in @($recovered | Sort-Object Number)) { $result.Add($entry) }
    return @($result)
}

function Get-DeviceLossJoined([string]$Folder, [string]$Stem, [string]$Extension) {
    if (-not (Test-Path -LiteralPath $Folder)) { return @() }
    $pattern = '^' + [regex]::Escape($Stem) + ' \(joined(?: (?<n>\d+))?\)\.' +
        [regex]::Escape($Extension) + '$'
    return @(Get-ChildItem -LiteralPath $Folder -File -Force -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match $pattern } |
        Sort-Object LastWriteTime)
}

function Get-LatestSegment([string]$Folder, [string]$Stem, [string]$Extension) {
    $segments = @(Get-DeviceLossSegments $Folder $Stem $Extension)
    if ($segments.Count -eq 0) { return $null }
    return ($segments | Sort-Object { (Get-Item -LiteralPath $_.Path).LastWriteTime } -Descending |
        Select-Object -First 1)
}

# Waits until the newest segment stops growing. The failed segments are already
# closed; only the one the stop hotkey finalises changes at the end.
function Wait-SegmentFinalized([string]$Folder, [string]$Stem, [string]$Extension, [int]$TimeoutSeconds) {
    $lastSize = -1
    $stable = 0
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        $latest = Get-LatestSegment $Folder $Stem $Extension
        if (-not $latest) { continue }
        $file = Get-Item -LiteralPath $latest.Path -ErrorAction SilentlyContinue
        if (-not $file) { continue }
        if ($file.Length -gt 0) {
            if ($file.Length -eq $lastSize) { $stable++ } else { $stable = 0; $lastSize = $file.Length }
            if ($stable -ge 4) { return $file }
        } else {
            $stable = 0
            $lastSize = -1
        }
    }
    $latest = Get-LatestSegment $Folder $Stem $Extension
    if ($latest) { return (Get-Item -LiteralPath $latest.Path) }
    return $null
}

# Hashes every segment that is no longer the newest. At that point the output
# that wrote it has been retired, so the bytes are final; a later loss must not
# change them. Run from the recording loop (once a second).
function Update-DeviceLossHashes([switch]$Final) {
    if (-not $script:DeviceLossActive) { return }
    $segments = @(Get-DeviceLossSegments $script:SegmentFolder $script:SegmentStem $script:SegmentExt)
    if ($segments.Count -lt 2) { return }
    for ($i = 0; $i -lt $segments.Count - 1; $i++) {
        $path = $segments[$i].Path
        if ($script:SegmentHashes.ContainsKey($path)) { continue }
        $file = Get-Item -LiteralPath $path -ErrorAction SilentlyContinue
        if (-not $file -or $file.Length -le 0) { continue }
        if (-not $Final) {
            # Two equal sizes a second apart: the file is closed and no longer grows.
            $previous = $script:SegmentSizes[$path]
            $script:SegmentSizes[$path] = $file.Length
            if ($previous -ne $file.Length) { continue }
        }
        $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
        $script:SegmentHashes[$path] = $hash
        Add-Report ("pre-loss hash: {0} | {1:N0} bytes | SHA-256 {2}" -f
            $file.Name, $file.Length, $hash)
    }
}

function Get-FfmpegPids {
    return @(Get-Process -Name "ffmpeg" -ErrorAction SilentlyContinue | ForEach-Object Id)
}

# New ffmpeg.exe processes whose command line names this run's recording, after
# the app and its outputs have stopped. Unrelated ffmpeg processes (other tests,
# encoders) are ignored; before/after pid snapshots keep pid reuse out of it.
function Get-FfmpegOrphans([int[]]$Before, [string]$Stem) {
    $orphans = [System.Collections.Generic.List[object]]::new()
    foreach ($process in @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue)) {
        if ($Before -contains $process.ProcessId) { continue }
        $commandLine = [string]$process.CommandLine
        if ($commandLine -and
            $commandLine.IndexOf($Stem, [System.StringComparison]::OrdinalIgnoreCase) -ge 0) {
            $orphans.Add([pscustomobject]@{ ProcessId = $process.ProcessId; CommandLine = $commandLine })
        }
    }
    return @($orphans)
}

# Reads the debug build's stderr log from a byte offset (the file stays open for
# the app), so the report can count only the losses that happened while recording.
function Get-LogTextFrom([string]$Path, [long]$Offset) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return "" }
    try {
        $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            if ($Offset -lt 0 -or $Offset -gt $stream.Length) { $Offset = 0 }
            [void]$stream.Seek($Offset, [System.IO.SeekOrigin]::Begin)
            $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::UTF8, $true, 4096, $true)
            try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
        } finally { $stream.Dispose() }
    } catch { return "" }
}

function Get-DeviceLossLogFacts([string]$Path, [long]$Offset) {
    $whole = Get-LogTextFrom $Path 0
    $recent = Get-LogTextFrom $Path $Offset
    $hook = [regex]::Matches($recent, 'FERROUS_FORCE_DEVICE_LOSS: destroying the GPU device on frame (\d+)')
    $allHook = [regex]::Matches($whole, 'FERROUS_FORCE_DEVICE_LOSS: destroying the GPU device on frame (\d+)')
    $frames = @($hook | ForEach-Object { [int64]$_.Groups[1].Value })
    $allFrames = @($allHook | ForEach-Object { [int64]$_.Groups[1].Value })
    $lost = [regex]::Matches($recent, 'GPU device lost \(([^)]+)\): ([^\r\n]+)')
    $recovered = [regex]::Matches($recent, 'Recording recovered \([^)]+\) as ([^\r\n]+) \(attempt ([^)]+)\)')
    $renderers = [regex]::Matches($whole, '(?m)^.*renderer: ([^\r\n]+)$')
    $renderer = if ($renderers.Count -gt 0) { $renderers[$renderers.Count - 1].Groups[1].Value.Trim() } else { $null }
    $zeroCopy = [regex]::Matches($whole, 'encoding on the GPU inside Ferrous Studio \(zero copy\)')
    return [pscustomobject]@{
        Renderer       = $renderer
        HookFrames     = $frames
        AllHookFrames  = $allFrames
        LossCount      = $lost.Count
        LossDetails    = @($lost | ForEach-Object { $_.Groups[2].Value.Trim() })
        RecoveredCount = $recovered.Count
        RecoveredPaths = @($recovered | ForEach-Object { $_.Groups[1].Value.Trim() })
        ZeroCopyCount  = $zeroCopy.Count
    }
}

# The whole -DeviceLoss verdict, run after the app has stopped. It probes every
# segment, checks the sum against the wall clock minus the 5 s-per-loss repeat
# budget, compares the hashes captured when each segment was retired, looks for
# an ffmpeg.exe orphan and checks the exit code. Exits 0 (pass) or 7 (fail).
function Invoke-DeviceLossVerification {
    $formatSeconds = { param($Value) if ($null -eq $Value) { "n/a" } else { "{0:F3} s" -f [double]$Value } }
    $failures = [System.Collections.Generic.List[string]]::new()
    $warnings = [System.Collections.Generic.List[string]]::new()

    $outputBase = Join-Path $script:SegmentFolder ("{0}.{1}" -f $script:SegmentStem, $script:SegmentExt)
    if ($outputBase -ne $Output) {
        Add-Report ("note: recording_path used {0} (requested {1})" -f $outputBase, $Output)
    }
    $reportPath = $outputBase + ".report.txt"

    $measuredSeconds = 0.0
    if ($recordingStart -and $recordingStop) {
        $measuredSeconds = ($recordingStop - $recordingStart).TotalSeconds
    }
    if ($measuredSeconds -le 0) { $measuredSeconds = $Minutes * 60.0 }

    $segments = @(Get-DeviceLossSegments $script:SegmentFolder $script:SegmentStem $script:SegmentExt)
    if ($segments.Count -eq 0) {
        $failures.Add(("no recording segment found for '{0}' in {1}" -f $script:SegmentStem, $script:SegmentFolder))
    }

    $facts = Get-DeviceLossLogFacts $logPath $script:LogOffsetAtRecordingStart
    $lossesDuringRecording = $facts.HookFrames.Count
    if ($facts.AllHookFrames.Count -eq 0) {
        $failures.Add("FERROUS_FORCE_DEVICE_LOSS never fired: this is not a debug build, the hook is missing, or the compositor had no GPU device")
    } elseif ($lossesDuringRecording -eq 0) {
        $failures.Add("the hook fired only before recording started; the recording did not run through a device loss")
    }
    if ($facts.Renderer -and $facts.Renderer -match '^CPU') {
        $failures.Add(("the compositor ran on the CPU ({0}); the hook has no device to destroy" -f $facts.Renderer))
    }
    if ($script:DeviceLossEncoderDefaulted -and $facts.ZeroCopyCount -eq 0) {
        $warnings.Add("the in-process zero-copy encoder did not start; the recording used the FFmpeg-process path (one file, no (recovered) segments)")
    }
    $budgetLosses = [Math]::Max(1, $lossesDuringRecording)
    $repeatBudget = 5.0 * $budgetLosses

    $sumDuration = 0.0
    $totalFrames = 0
    $worstGap = $null
    $segmentLines = [System.Collections.Generic.List[string]]::new()

    foreach ($segment in $segments) {
        try {
            $probe = Get-ProbeReport $segment.Path
        } catch {
            $failures.Add(("ffprobe cannot read {0}: {1}" -f $segment.Path, $_.Exception.Message))
            continue
        }
        $duration = $probe.VideoDuration
        if ($null -eq $duration) { $duration = $probe.ContainerDuration }
        $hasVideo = ($null -ne $probe.VideoDuration -and $probe.VideoDuration -gt 0) -or
            ($null -ne $probe.VideoFrames -and $probe.VideoFrames -gt 0)
        if (-not $hasVideo) {
            $failures.Add(("{0}: no video stream/duration" -f (Split-Path -Leaf $segment.Path)))
        }
        if ($null -eq $probe.AudioDuration) {
            # This mode is an A/V soak: a video-only segment does not prove the
            # audio side survived the rebuild, so -AllowVideoOnly does not apply.
            $failures.Add(("{0}: no audio stream/duration" -f (Split-Path -Leaf $segment.Path)))
        }
        if ($null -ne $duration) { $sumDuration += $duration }
        if ($null -ne $probe.VideoFrames) { $totalFrames += [int64]$probe.VideoFrames }
        if ($null -ne $probe.MaxGap -and ($null -eq $worstGap -or $probe.MaxGap -gt $worstGap)) {
            $worstGap = $probe.MaxGap
        }
        $hash = (Get-FileHash -LiteralPath $segment.Path -Algorithm SHA256).Hash
        $segmentLines.Add(("  {0,-36} {1,10} {2,7} frames (expected {3}, missing {4})  max gap {5}  SHA-256 {6}" -f
            (Split-Path -Leaf $segment.Path), (& $formatSeconds $duration),
            $(if ($null -ne $probe.VideoFrames) { $probe.VideoFrames } else { "n/a" }),
            $(if ($null -ne $probe.VideoExpected) { $probe.VideoExpected } else { "n/a" }),
            $(if ($null -ne $probe.MissingFrames) { $probe.MissingFrames } else { "n/a" }),
            (& $formatSeconds $probe.MaxGap), $hash))
        if ($null -ne $probe.MaxGap -and $probe.MaxGap -gt 5.0) {
            $failures.Add(("{0}: a {1:F3} s PTS gap exceeds the 5 s repeat budget" -f
                (Split-Path -Leaf $segment.Path), $probe.MaxGap))
        }
    }

    $shortBy = $measuredSeconds - $sumDuration
    if ($segments.Count -gt 0 -and $shortBy -gt ($repeatBudget + $DurationToleranceSec)) {
        $failures.Add(("segments total {0:F3} s, {1:F3} s short of the {2:F3} s window (budget {3:F3} s = 5 s x {4} loss(es), tolerance {5:F1} s)" -f
            $sumDuration, $shortBy, $measuredSeconds, $repeatBudget, $budgetLosses, $DurationToleranceSec))
    }
    if ($segments.Count -gt 0 -and $sumDuration -gt ($measuredSeconds + $DurationToleranceSec + 2.0)) {
        $warnings.Add(("segments total {0:F3} s, {1:F3} s longer than the {2:F3} s window (duplicate content?)" -f
            $sumDuration, ($sumDuration - $measuredSeconds), $measuredSeconds))
    }

    $joined = @(Get-DeviceLossJoined $script:SegmentFolder $script:SegmentStem $script:SegmentExt)
    $joinedLines = [System.Collections.Generic.List[string]]::new()
    foreach ($join in $joined) {
        try {
            $probe = Get-ProbeReport $join.FullName
            $duration = $probe.VideoDuration
            if ($null -eq $duration) { $duration = $probe.ContainerDuration }
            if ($null -eq $duration -or $duration -le 0) {
                $failures.Add(("{0}: no video duration" -f $join.Name))
            }
            if ($null -eq $probe.AudioDuration) {
                $failures.Add(("{0}: no audio stream/duration" -f $join.Name))
            }
            $joinedLines.Add(("  {0} | {1} | {2} frames" -f $join.Name, (& $formatSeconds $duration),
                $(if ($null -ne $probe.VideoFrames) { $probe.VideoFrames } else { "n/a" })))
        } catch {
            $failures.Add(("ffprobe cannot read the joined file {0}: {1}" -f $join.Name, $_.Exception.Message))
        }
    }

    # The hashes captured while recording: a later loss must not rewrite a file
    # that was already retired, and no segment may disappear.
    $hashChecks = 0
    $hashFailures = 0
    foreach ($path in @($script:SegmentHashes.Keys)) {
        if (-not (Test-Path -LiteralPath $path)) {
            $hashFailures++
            $failures.Add(("a failed segment disappeared: {0}" -f $path))
            continue
        }
        $now = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
        $before = $script:SegmentHashes[$path]
        if ($now -ne $before) {
            $hashFailures++
            $failures.Add(("a failed segment was rewritten after its loss: {0} (SHA-256 {1} -> {2})" -f
                (Split-Path -Leaf $path), $before, $now))
        } else {
            $hashChecks++
        }
    }

    # An ffmpeg.exe started by this run must be gone after the app stopped.
    $orphans = @()
    $orphanDeadline = (Get-Date).AddSeconds(15)
    do {
        $orphans = @(Get-FfmpegOrphans $script:FfmpegBefore $script:SegmentStem)
        if ($orphans.Count -eq 0) { break }
        Start-Sleep -Milliseconds 500
    } while ((Get-Date) -lt $orphanDeadline)
    if ($orphans.Count -gt 0) {
        $failures.Add(("ffmpeg.exe orphan(s) from this run: {0}" -f
            (($orphans | ForEach-Object { "pid $($_.ProcessId)" }) -join ", ")))
    }

    if ($null -eq $script:AppExitCode) {
        $failures.Add("the app's exit code was not observed (it may have been force-stopped)")
    } elseif ($script:AppExitCode -ne 0) {
        $failures.Add(("the app exited with code {0}; a normal stop is 0" -f $script:AppExitCode))
    }

    Add-Report ""
    Add-Report "--- device loss ---"
    Add-Report ("hook:                FERROUS_FORCE_DEVICE_LOSS={0}" -f $DeviceLossSpec.Text)
    Add-Report ("renderer:            {0}" -f $(if ($facts.Renderer) { $facts.Renderer } else { "not logged (check the stderr log)" }))
    Add-Report ("output path:         {0}" -f $(if ($facts.ZeroCopyCount -gt 0) {
        "in-process zero-copy (NVENC), {0} session(s): each loss rolls a (recovered) segment" -f $facts.ZeroCopyCount
    } elseif ($Encoder -match 'nvenc') {
        "FFmpeg process (NVENC, zero-copy did not start): one file, no (recovered) segments"
    } else {
        "FFmpeg process ({0}): one file, the gap is bridged with repeated frames" -f $Encoder
    }))
    Add-Report ("forced loss frames:  {0}" -f $(if ($facts.AllHookFrames.Count -gt 0) { ($facts.AllHookFrames -join ", ") } else { "none" }))
    Add-Report ("losses while on:     {0} (of {1} total)" -f $lossesDuringRecording, $facts.AllHookFrames.Count)
    Add-Report ("GPU loss events:     {0}" -f $facts.LossCount)
    Add-Report ("recoveries logged:   {0}{1}" -f $facts.RecoveredCount,
        $(if ($facts.RecoveredPaths.Count -gt 0) { " (last: " + (Split-Path -Leaf $facts.RecoveredPaths[$facts.RecoveredPaths.Count - 1]) + ")" } else { "" }))
    Add-Report ("segments:            {0}" -f $segments.Count)
    foreach ($line in $segmentLines) { Add-Report $line }
    foreach ($line in $joinedLines) { Add-Report ("joined:              {0}" -f $line.TrimStart()) }
    Add-Report ("sum of segments:     {0}" -f (& $formatSeconds $sumDuration))
    Add-Report ("total video frames:  {0}" -f $totalFrames)
    Add-Report ("measured wall clock: {0}" -f (& $formatSeconds $measuredSeconds))
    Add-Report ("repeat budget:       {0:F1} s (5 s x {1} loss(es) while recording)" -f $repeatBudget, $budgetLosses)
    Add-Report ("worst PTS gap:       {0}" -f (& $formatSeconds $worstGap))
    Add-Report ("pre-loss hashes:     {0} checked, {1}" -f $hashChecks,
        $(if ($hashFailures -eq 0) { "all unchanged" } else { "$hashFailures changed or missing" }))
    Add-Report ("app exit code:       {0}" -f $(if ($null -ne $script:AppExitCode) { $script:AppExitCode } else { "unknown" }))
    Add-Report ("ffmpeg orphans:      {0}" -f $(if ($orphans.Count -eq 0) { "none" } else { $orphans.Count }))
    if ($joined.Count -gt 0) {
        Add-Report ("keep:                {0} (one playable file); the segments are the originals" -f $joined[0].Name)
    } elseif ($segments.Count -gt 1) {
        Add-Report "keep:                the segments in order (the shell's Join action creates (joined).mkv)"
    } else {
        Add-Report "keep:                the single recording (the FFmpeg-process path bridged the gap in place)"
    }
    Add-Report ""
    foreach ($warning in $warnings) { Add-Report ("WARN: {0}" -f $warning) }

    if ($failures.Count -eq 0) {
        Add-Report "RESULT: PASS"
        $script:Status = 0
    } else {
        Add-Report "RESULT: FAIL"
        foreach ($failure in $failures) { Add-Report ("reason: {0}" -f $failure) }
        $script:Status = 7
    }
    Add-Report ""
    Add-Report ("elapsed: {0:F1} s" -f $stopwatch.Elapsed.TotalSeconds)
    Add-Report ("recording: {0}" -f $outputBase)
    Add-Report ("config/log: {0} (kept: the stderr log is the loss evidence)" -f $WorkDir)
    $script:Report | Set-Content -LiteralPath $reportPath -Encoding utf8
    Write-Host ("Report:    {0}" -f $reportPath)
    exit $script:Status
}

function Quote-Arg([string]$Value) {
    if ($Value -match '[\s"]') {
        return '"' + ($Value -replace '"', '\"') + '"'
    }
    return $Value
}

# ---------------------------------------------------------------------------
# Win32 helpers: window lookup, minimise, global hotkey.
# ---------------------------------------------------------------------------
$nativeSource = @'
using System;
using System.Text;
using System.Runtime.InteropServices;

public static class FerrousSoakNative
{
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)]
    public struct POINT { public int X, Y; }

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
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int command);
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

    // VK codes: Ctrl=0x11, Alt=0x12, Shift=0x10, F12=0x7B.
    public static bool SendHotkey(ushort vk, bool ctrl, bool alt, bool shift)
    {
        INPUT[] inputs = new INPUT[10];
        int n = 0;
        if (ctrl) inputs[n++] = Key(0x11, false);
        if (alt) inputs[n++] = Key(0x12, false);
        if (shift) inputs[n++] = Key(0x10, false);
        inputs[n++] = Key(vk, false);
        inputs[n++] = Key(vk, true);
        if (shift) inputs[n++] = Key(0x10, true);
        if (alt) inputs[n++] = Key(0x12, true);
        if (ctrl) inputs[n++] = Key(0x11, true);

        INPUT[] trimmed = new INPUT[n];
        Array.Copy(inputs, trimmed, n);
        return SendInput((uint)n, trimmed, Marshal.SizeOf(typeof(INPUT))) == (uint)n;
    }
}
'@

if (-not ("FerrousSoakNative" -as [type])) {
    Add-Type -TypeDefinition $nativeSource -Language CSharp
}

$script:WindowList = $null

function Get-VisibleWindows {
    $script:WindowList = [System.Collections.Generic.List[object]]::new()
    $callback = {
        param([IntPtr]$hWnd, [IntPtr]$lParam)
        if ([FerrousSoakNative]::IsWindowVisible($hWnd)) {
            $text = [System.Text.StringBuilder]::new(512)
            [void][FerrousSoakNative]::GetWindowTextW($hWnd, $text, 512)
            if ($text.Length -gt 0) {
                $rect = New-Object FerrousSoakNative+RECT
                [void][FerrousSoakNative]::GetWindowRect($hWnd, [ref]$rect)
                $processId = [uint32]0
                [void][FerrousSoakNative]::GetWindowThreadProcessId($hWnd, [ref]$processId)
                $script:WindowList.Add([pscustomobject]@{
                    Handle      = $hWnd
                    Title       = $text.ToString()
                    ProcessId   = $processId
                    Left        = $rect.Left
                    Top         = $rect.Top
                    Width       = $rect.Right - $rect.Left
                    Height      = $rect.Bottom - $rect.Top
                })
            }
        }
        return $true
    }
    [void][FerrousSoakNative]::EnumWindows($callback, [IntPtr]::Zero)
    return $script:WindowList
}

function Find-WindowByProcess([int]$ProcessId) {
    return Get-VisibleWindows |
        Where-Object { $_.ProcessId -eq $ProcessId } |
        Sort-Object { $_.Width * $_.Height } -Descending |
        Select-Object -First 1
}

# Kill encoder processes this run started that outlived the app. The FFmpeg-process output path
# spawns ffmpeg.exe; if the app is interrupted (crash, killed from outside, hotkey handler stuck) that
# child keeps running and holds the recording file. Only processes that did not exist before this run
# launched and that are either the app's own child or name our output are touched.
function Stop-OrphanEncoders {
    if (-not $script:AppPid) { return 0 }
    $stem = if ($script:Output) { [System.IO.Path]::GetFileNameWithoutExtension($script:Output) } else { "" }
    $killed = 0
    foreach ($process in @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue)) {
        if ($script:FfmpegBefore -contains $process.ProcessId) { continue }
        $isOurs = ([int]$process.ParentProcessId -eq [int]$script:AppPid)
        if (-not $isOurs -and $stem -and $process.CommandLine) {
            $isOurs = $process.CommandLine.IndexOf($stem, [System.StringComparison]::OrdinalIgnoreCase) -ge 0
        }
        if (-not $isOurs) { continue }
        try {
            Stop-Process -Id $process.ProcessId -Force -ErrorAction Stop
            $killed++
        } catch { }
    }
    if ($killed -gt 0) {
        Write-Warning ("stopped {0} encoder process(es) this run left behind" -f $killed)
    }
    return $killed
}

# Encoders from an earlier soak whose parent is gone: nothing will ever stop them, and they keep the
# file and port open for the next run. Matched only by the soak's own output names.
function Clear-StaleSoakEncoders {
    $stale = 0
    foreach ($process in @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue)) {
        $commandLine = [string]$process.CommandLine
        if (-not $commandLine) { continue }
        if ($commandLine.IndexOf("ferrous-ffi-record-", [System.StringComparison]::OrdinalIgnoreCase) -lt 0 -and
            $commandLine.IndexOf("ferrous-soak-", [System.StringComparison]::OrdinalIgnoreCase) -lt 0) { continue }
        if (Get-Process -Id $process.ParentProcessId -ErrorAction SilentlyContinue) { continue }
        try {
            Stop-Process -Id $process.ProcessId -Force -ErrorAction Stop
            $stale++
        } catch { }
    }
    if ($stale -gt 0) {
        Write-Step ("swept {0} stale soak encoder(s) from an interrupted run" -f $stale)
    }
    return $stale
}

function Stop-OwnApp {
    if (-not $script:AppProcess) { return }
    try {
        $script:AppProcess.Refresh()
        if ($script:AppProcess.HasExited) {
            if ($null -eq $script:AppExitCode) { $script:AppExitCode = $script:AppProcess.ExitCode }
            [void](Stop-OrphanEncoders)
            return
        }
        Write-Step "closing Ferrous (pid $($script:AppPid))"
        if ($script:DeviceLossActive -and $script:AppWindowHandle -ne [IntPtr]::Zero) {
            # A debug build is a console app; CloseMainWindow() would close the
            # console (a forced, non-zero exit). Post WM_CLOSE to the egui window.
            [void][FerrousSoakNative]::PostMessage($script:AppWindowHandle,
                [FerrousSoakNative]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
        } else {
            [void]$script:AppProcess.CloseMainWindow()
        }
        if (-not $script:AppProcess.WaitForExit(15000)) {
            Write-Warning "Ferrous did not close in 15 s; stopping pid $($script:AppPid) only"
            Stop-Process -Id $script:AppPid -Force -ErrorAction SilentlyContinue
            [void]$script:AppProcess.WaitForExit(5000)
        }
    } catch { }
    # Never leave our own process behind.
    $still = Get-Process -Id $script:AppPid -ErrorAction SilentlyContinue
    if ($still) {
        Write-Warning "forcing the test pid $($script:AppPid) to exit"
        Stop-Process -Id $script:AppPid -Force -ErrorAction SilentlyContinue
        $still.WaitForExit(5000)
    }
    try {
        $script:AppProcess.Refresh()
        if ($script:AppProcess.HasExited -and $null -eq $script:AppExitCode) {
            $script:AppExitCode = $script:AppProcess.ExitCode
        }
    } catch { }
    [void](Stop-OrphanEncoders)
}

function Test-RecordingName([string]$Name, [string]$Stem, [string]$Extension) {
    if ($Name.Equals("$Stem.$Extension", [System.StringComparison]::OrdinalIgnoreCase)) { return $true }
    $pattern = '^' + [regex]::Escape($Stem) + ' \(\d+\)\.' + [regex]::Escape($Extension) + '$'
    return [regex]::IsMatch($Name, $pattern, [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
}

function Get-RecordingFile([string]$Folder, [string]$Stem, [string]$Extension) {
    if (-not (Test-Path -LiteralPath $Folder)) { return $null }
    $safeStem = $Stem -replace '[<>:"/\\|?*]', '-'
    $files = @(Get-ChildItem -LiteralPath $Folder -File -Force -ErrorAction SilentlyContinue |
        Where-Object { Test-RecordingName $_.Name $safeStem $Extension } |
        Sort-Object LastWriteTime -Descending)
    if ($files.Count -eq 0) { return $null }
    return $files[0]
}

# The encoder keeps the file at 0 bytes until it finalises (seen with the
# in-process FFmpeg writer), so presence means "recording started" and a stable
# non-zero size means "finalised".
function Wait-RecordingFinalized([string]$Folder, [string]$Stem, [string]$Extension, [int]$TimeoutSeconds) {
    $lastSize = -1
    $stable = 0
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        $file = Get-RecordingFile $Folder $Stem $Extension
        if ($file -and $file.Length -gt 0) {
            if ($file.Length -eq $lastSize) { $stable++ } else { $stable = 0; $lastSize = $file.Length }
            if ($stable -ge 4) { return $file }
        } else {
            $stable = 0
            $lastSize = -1
        }
    }
    return (Get-RecordingFile $Folder $Stem $Extension)
}

# --- Qt shell helpers -------------------------------------------------------
# The Qt shell uses the engine's default recording folder/name, so there is no
# stem to predict. Snapshot the folder before launch and treat any new supported
# file as this run's recording.
$script:RecordExtensions = @("mkv", "mp4")

function Get-RecordingSnapshot([string]$Folder) {
    $set = @{}
    if (-not (Test-Path -LiteralPath $Folder)) { return $set }
    foreach ($extension in $script:RecordExtensions) {
        foreach ($file in @(Get-ChildItem -LiteralPath $Folder -File -Force `
            -Filter "*.$extension" -ErrorAction SilentlyContinue)) {
            $set[$file.FullName.ToLowerInvariant()] = $true
        }
    }
    return $set
}

function Get-NewRecording([string]$Folder, [hashtable]$Before, [datetime]$Since) {
    if (-not (Test-Path -LiteralPath $Folder)) { return $null }
    $new = [System.Collections.Generic.List[object]]::new()
    foreach ($extension in $script:RecordExtensions) {
        foreach ($file in @(Get-ChildItem -LiteralPath $Folder -File -Force `
            -Filter "*.$extension" -ErrorAction SilentlyContinue)) {
            if ($Before.ContainsKey($file.FullName.ToLowerInvariant())) { continue }
            if ($file.LastWriteTime -lt $Since.AddSeconds(-2)) { continue }
            $new.Add($file)
        }
    }
    if ($new.Count -eq 0) { return $null }
    return ($new | Sort-Object LastWriteTime -Descending | Select-Object -First 1)
}

# Waits until the file has data and its size has stopped changing. The encoder
# can keep the file at 0 bytes until it finalises, so "stable" is measured only
# after the first non-zero size.
function Wait-FileStable([string]$Path, [int]$TimeoutSeconds) {
    $lastSize = -1
    $stable = 0
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        if (-not (Test-Path -LiteralPath $Path)) { continue }
        $file = Get-Item -LiteralPath $Path -ErrorAction SilentlyContinue
        if (-not $file) { continue }
        if ($file.Length -gt 0) {
            if ($file.Length -eq $lastSize) { $stable++ } else { $stable = 0; $lastSize = $file.Length }
            if ($stable -ge 4) { return $file }
        } else {
            $stable = 0
            $lastSize = -1
        }
    }
    if (Test-Path -LiteralPath $Path) { return (Get-Item -LiteralPath $Path) }
    return $null
}

# Returns the last matching lines of a log file, for actionable failure text.
function Get-LogTail([string]$Path, [string]$Pattern, [int]$Count = 3) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return @() }
    try {
        return @(Select-String -LiteralPath $Path -Pattern $Pattern -ErrorAction SilentlyContinue |
            Select-Object -Last $Count | ForEach-Object { $_.Line.Trim() })
    } catch { return @() }
}

# Parses the simple modifier chords this script can inject (F1-F12, A-Z, 0-9).
# Throws with the same shape of message the hotkey loop used before, so a bad
# -Hotkey fails before the app is launched (and -SelfTest can report it).
function Resolve-Hotkey([string]$Chord) {
    if ($Chord -notmatch '^(?<mods>(Ctrl|Alt|Shift)(\+(Ctrl|Alt|Shift))*)\+(?<key>[A-Za-z0-9]+)$') {
        throw "this script can only inject simple modifier hotkeys such as Ctrl+Alt+Shift+F12 (got '$Chord')"
    }
    $mods = $Matches.mods -split '\+'
    $keyName = $Matches.key.ToUpperInvariant()
    $vk = switch ($keyName) {
        { $_ -match '^F([1-9]|1[0-2])$' } { 0x70 + ([int]$keyName.Substring(1) - 1); break }
        { $_ -match '^[A-Z]$' }           { [int][char]$keyName; break }
        { $_ -match '^[0-9]$' }           { [int][char]$keyName; break }
        default { throw "unsupported hotkey key '$keyName' (use F1-F12, A-Z or 0-9)" }
    }
    return [pscustomobject]@{
        Chord = $Chord
        Vk    = [uint16]$vk
        Ctrl  = ($mods -contains "Ctrl")
        Alt   = ($mods -contains "Alt")
        Shift = ($mods -contains "Shift")
    }
}

# ---------------------------------------------------------------------------
# ffprobe parsing helpers.
# ---------------------------------------------------------------------------
function Convert-Rate([string]$Text) {
    if (-not $Text -or $Text -eq "N/A") { return $null }
    if ($Text -match '^(?<n>\d+(?:\.\d+)?)/(?<d>\d+(?:\.\d+)?)$') {
        $d = [double]::Parse($Matches.d, $inv)
        if ($d -eq 0) { return $null }
        return [double]::Parse($Matches.n, $inv) / $d
    }
    $v = 0.0
    if ([double]::TryParse($Text, [Globalization.NumberStyles]::Float, $inv, [ref]$v)) { return $v }
    return $null
}

function Convert-DurationText([string]$Text) {
    if (-not $Text -or $Text -eq "N/A") { return $null }
    $v = 0.0
    if ([double]::TryParse($Text, [Globalization.NumberStyles]::Float, $inv, [ref]$v)) { return $v }
    if ($Text -match '^(?<h>\d+):(?<m>\d+):(?<s>\d+(?:\.\d+)?)$') {
        return ([double]$Matches.h * 3600.0) + ([double]$Matches.m * 60.0) + [double]$Matches.s
    }
    return $null
}

function Get-StreamDuration($Stream) {
    if ($null -eq $Stream) { return $null }
    $d = Convert-DurationText ([string]$Stream.duration)
    if ($null -ne $d -and $d -gt 0) { return $d }
    $tag = $null
    if ($Stream.PSObject.Properties["tags"] -and $Stream.tags) {
        if ($Stream.tags.PSObject.Properties["DURATION"]) { $tag = $Stream.tags.DURATION }
        elseif ($Stream.tags.PSObject.Properties["duration"]) { $tag = $Stream.tags.duration }
    }
    if ($tag) {
        $d = Convert-DurationText $tag
        if ($null -ne $d -and $d -gt 0) { return $d }
    }
    return $null
}

function Get-PacketSpan([string]$Path, [string]$Selector, [double]$NominalStep) {
    $lines = & $script:Ffprobe -v error -select_streams $Selector `
        -show_entries packet=pts_time -of csv=p=0 $Path 2>$null
    if ($LASTEXITCODE -ne 0) { return $null }
    $times = [System.Collections.Generic.List[double]]::new()
    foreach ($line in @($lines)) {
        $s = ([string]$line).Trim().Trim(',').Trim('"')
        if (-not $s -or $s -eq "N/A") { continue }
        $v = 0.0
        if ([double]::TryParse($s, [Globalization.NumberStyles]::Float, $inv, [ref]$v)) {
            if ($v -ge 0) { $times.Add($v) }
        }
    }
    if ($times.Count -eq 0) { return $null }
    $times.Sort()

    $gapCount = 0
    $gapFrames = 0
    $maxGap = 0.0
    if ($NominalStep -gt 0) {
        $limit = $NominalStep * 1.5
        for ($i = 1; $i -lt $times.Count; $i++) {
            $delta = $times[$i] - $times[$i - 1]
            if ($delta -gt $limit) {
                $gapCount++
                if ($delta -gt $maxGap) { $maxGap = $delta }
                # Frame slots the hole skipped: a 3.0-frame delta is 2 missing frames.
                $missed = [int][Math]::Round($delta / $NominalStep) - 1
                if ($missed -gt 0) { $gapFrames += $missed }
            }
        }
    }
    return [pscustomobject]@{
        Count     = $times.Count
        Start     = $times[0]
        LastPts   = $times[$times.Count - 1]
        GapCount  = $gapCount
        GapFrames = $gapFrames
        MaxGap    = $maxGap
    }
}

function Get-ProbeReport([string]$Path) {
    # No -count_frames: packet PTS gives the count and gaps without decoding the
    # whole file (a 30-minute 1080p soak would otherwise take as long again).
    $json = & $script:Ffprobe -v error -print_format json -show_format -show_streams $Path 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $json) {
        throw "ffprobe could not read $Path"
    }
    $probe = ($json -join "`n") | ConvertFrom-Json
    $video = @($probe.streams | Where-Object { $_.codec_type -eq "video" } | Select-Object -First 1)
    $audio = @($probe.streams | Where-Object { $_.codec_type -eq "audio" } | Select-Object -First 1)
    $v = if ($video.Count -gt 0) { $video[0] } else { $null }
    $a = if ($audio.Count -gt 0) { $audio[0] } else { $null }

    $containerDuration = Convert-DurationText ([string]$probe.format.duration)
    $formatEncoder = $null
    if ($probe.format.PSObject.Properties["tags"] -and $probe.format.tags) {
        foreach ($name in @("encoder", "ENCODER")) {
            if ($probe.format.tags.PSObject.Properties[$name] -and $probe.format.tags.$name) {
                $formatEncoder = [string]$probe.format.tags.$name
                break
            }
        }
    }

    $videoCodec = $null
    $videoProfile = $null
    $videoWidth = $null
    $videoHeight = $null
    $videoRateRaw = $null
    $videoAvgRateRaw = $null
    $videoRFps = $null
    $videoAvgFps = $null
    $videoCodecTag = $null
    $videoEncoderTag = $null
    $videoFps = $null
    $videoFpsSource = $null
    $videoDuration = $null
    $videoDurationBasis = $null
    $videoStart = $null
    $videoEnd = $null
    $videoLastPts = $null
    $videoPackets = $null
    $missingFrames = $null
    $gapCount = $null
    $gapFrames = $null
    $maxGap = $null
    $expectedFrames = $null
    $nbFrames = $null

    if ($v) {
        $videoCodec = [string]$v.codec_name
        if ($v.PSObject.Properties["profile"] -and $v.profile) { $videoProfile = [string]$v.profile }
        if ($v.PSObject.Properties["width"] -and "$($v.width)" -match '^\d+$') { $videoWidth = [int]$v.width }
        if ($v.PSObject.Properties["height"] -and "$($v.height)" -match '^\d+$') { $videoHeight = [int]$v.height }
        $videoRateRaw = [string]$v.r_frame_rate
        $videoAvgRateRaw = [string]$v.avg_frame_rate
        $videoCodecTag = [string]$v.codec_tag_string
        if ($v.PSObject.Properties["tags"] -and $v.tags) {
            foreach ($name in @("encoder", "ENCODER")) {
                if ($v.tags.PSObject.Properties[$name] -and $v.tags.$name) {
                    $videoEncoderTag = [string]$v.tags.$name
                    break
                }
            }
        }

        # The measured average rate drives the expectation; r_frame_rate is only a
        # fallback for a file with no average (a hardcoded 30/60 is never used).
        $videoAvgFps = Convert-Rate $videoAvgRateRaw
        $videoRFps = Convert-Rate $videoRateRaw
        if ($null -ne $videoAvgFps -and $videoAvgFps -gt 0) {
            $videoFps = $videoAvgFps
            $videoFpsSource = "avg_frame_rate"
        } elseif ($null -ne $videoRFps -and $videoRFps -gt 0) {
            $videoFps = $videoRFps
            $videoFpsSource = "r_frame_rate (avg_frame_rate missing)"
        }

        $videoDuration = Get-StreamDuration $v
        if ($null -ne $videoDuration) { $videoDurationBasis = "ffprobe stream duration" }
        $videoStart = Convert-DurationText ([string]$v.start_time)

        if ($videoFps -and $videoFps -gt 0) {
            $span = Get-PacketSpan $Path "v:0" (1.0 / $videoFps)
            if ($span) {
                $videoPackets = $span.Count
                if ($null -eq $videoStart) { $videoStart = $span.Start }
                $videoLastPts = $span.LastPts
                $videoEnd = $span.LastPts + (1.0 / $videoFps)
                if ($null -eq $videoDuration) {
                    $videoDuration = $videoEnd - $span.Start
                    $videoDurationBasis = "packet span (last PTS - first PTS + one frame)"
                }
                $gapCount = $span.GapCount
                $gapFrames = $span.GapFrames
                $maxGap = $span.MaxGap
            }
        }

        if ($v.PSObject.Properties["nb_read_frames"] -and $v.nb_read_frames) {
            $nbFrames = [int64]$v.nb_read_frames
        } elseif ($v.PSObject.Properties["nb_frames"] -and $v.nb_frames) {
            $nbFrames = [int64]$v.nb_frames
        }
        if ($null -eq $videoPackets -and $null -ne $nbFrames) { $videoPackets = $nbFrames }

        if ($null -eq $videoDuration -and $null -ne $nbFrames -and $videoFps -and $videoFps -gt 0) {
            $videoDuration = $nbFrames / $videoFps
            $videoDurationBasis = "nb_frames / fps"
        }
        if ($null -ne $videoDuration -and $videoFps -and $videoFps -gt 0) {
            # expected = measured duration x measured average rate.
            $expectedFrames = [int64][Math]::Round($videoDuration * $videoFps)
            if ($null -ne $videoPackets) {
                $missingFrames = [Math]::Max(0, $expectedFrames - [int64]$videoPackets)
            }
        }
        if ($null -eq $videoLastPts -and $null -ne $videoStart -and $null -ne $videoDuration -and
            $videoFps -and $videoFps -gt 0) {
            $videoLastPts = $videoStart + $videoDuration - (1.0 / $videoFps)
        }
        if ($null -ne $videoStart -and $null -ne $videoDuration) {
            $videoEnd = $videoStart + $videoDuration
        }
    }

    $audioCodec = $null
    $audioSampleRate = $null
    $audioChannels = $null
    $audioDuration = $null
    $audioDurationBasis = $null
    $audioStart = $null
    $audioEnd = $null
    $audioLastPts = $null
    if ($a) {
        $audioCodec = [string]$a.codec_name
        if ("$($a.sample_rate)" -match '^\d+$') { $audioSampleRate = [int]$a.sample_rate }
        if ("$($a.channels)" -match '^\d+$') { $audioChannels = [int]$a.channels }
        $audioDuration = Get-StreamDuration $a
        if ($null -ne $audioDuration) { $audioDurationBasis = "ffprobe stream duration" }
        $audioStart = Convert-DurationText ([string]$a.start_time)
        $span = Get-PacketSpan $Path "a:0" 0
        if ($span) {
            if ($null -eq $audioStart) { $audioStart = $span.Start }
            if ($null -eq $audioDuration) {
                $audioDuration = $span.LastPts - $span.Start
                $audioDurationBasis = "packet span (last PTS - first PTS)"
            }
            $audioEnd = $span.LastPts
            $audioLastPts = $span.LastPts
        }
        if ($null -eq $audioEnd -and $null -ne $audioStart -and $null -ne $audioDuration) {
            $audioEnd = $audioStart + $audioDuration
        }
    }

    $avDelta = $null
    if ($null -ne $videoDuration -and $null -ne $audioDuration) {
        $avDelta = $videoDuration - $audioDuration
    }
    $startDelta = $null
    if ($null -ne $videoStart -and $null -ne $audioStart) {
        $startDelta = $audioStart - $videoStart
    }

    return [pscustomobject]@{
        ContainerDuration  = $containerDuration
        FormatEncoder      = $formatEncoder
        VideoCodec         = $videoCodec
        VideoProfile       = $videoProfile
        VideoWidth         = $videoWidth
        VideoHeight        = $videoHeight
        VideoRFrameRate    = $videoRateRaw
        VideoAvgFrameRate  = $videoAvgRateRaw
        VideoRFps          = $videoRFps
        VideoAvgFps        = $videoAvgFps
        VideoCodecTag      = $videoCodecTag
        VideoEncoderTag    = $videoEncoderTag
        VideoDuration      = $videoDuration
        VideoDurationBasis = $videoDurationBasis
        VideoFps           = $videoFps
        VideoFpsSource     = $videoFpsSource
        VideoFrames        = $videoPackets
        VideoExpected      = $expectedFrames
        VideoStart         = $videoStart
        VideoLastPts       = $videoLastPts
        VideoEnd           = $videoEnd
        AudioCodec         = $audioCodec
        AudioSampleRate    = $audioSampleRate
        AudioChannels      = $audioChannels
        AudioDuration      = $audioDuration
        AudioDurationBasis = $audioDurationBasis
        AudioStart         = $audioStart
        AudioLastPts       = $audioLastPts
        AudioEnd           = $audioEnd
        AvDelta            = $avDelta
        StartDelta         = $startDelta
        MissingFrames      = $missingFrames
        GapCount           = $gapCount
        GapFrames          = $gapFrames
        MaxGap             = $maxGap
    }
}

# ---------------------------------------------------------------------------
# Host-quiet guard (nvidia-smi).
#
# A media PASS only means something if the machine was not otherwise busy. On
# 2026-12-05 a 30-minute soak ran while a game held the GPU at 85-100% and the
# encoder input froze; the media numbers alone could not say whether the pipeline
# or the host was at fault. This guard samples the GPU once every 3 s and calls
# the run INVALID when another application sustained the GPU above 60% for more
# than 60 s. It is deliberately about 3D utilisation, not encoder utilisation: the
# app's own encode legitimately raises the encoder counter, so that column is
# recorded as context only and never gates. A genuinely heavy scene can also hold
# 3D above 60% for a minute; the fix is to re-run on a quiet host.
#
# Degradation is explicit and never fails the run: no nvidia-smi, or a query that
# times out, is reported as "unavailable" and the media gates stand alone.
# ---------------------------------------------------------------------------
$script:GpuProbe = $null
$script:GpuIdentity = $null
$script:GpuSamples = $null
$script:GpuCsvWork = $null
$script:GpuSampleWatch = $null
$script:GpuNextSampleAt = 0.0
$script:GpuSamplerActive = $false
$script:GpuSampleIntervalSec = 3.0
$script:GpuSampleTimeoutMs = 5000
$script:GpuBusyPct = 60.0
$script:GpuBusyLimitSec = 60.0

# A hard timeout matters: a wedged driver or nvidia-smi must not hang the soak.
function Invoke-GpuQuery([string]$Arguments, [int]$TimeoutMs = 5000) {
    if (-not $script:GpuProbe) { return $null }
    $process = $null
    try {
        $info = [System.Diagnostics.ProcessStartInfo]::new()
        $info.FileName = $script:GpuProbe
        $info.Arguments = $Arguments
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        $process = [System.Diagnostics.Process]::new()
        $process.StartInfo = $info
        if (-not $process.Start()) { return $null }
        if (-not $process.WaitForExit($TimeoutMs)) {
            try { $process.Kill($true) } catch { }
            return $null
        }
        if ($process.ExitCode -ne 0) { return $null }
        $text = $process.StandardOutput.ReadToEnd()
        return @($text -split "`r?`n" | ForEach-Object { $_.Trim() } | Where-Object { $_ })
    } catch {
        return $null
    } finally {
        if ($process) { $process.Dispose() }
    }
}

# Name and driver version for the report header (one line per adapter).
function Get-GpuIdentityText {
    if (-not $script:GpuProbe) {
        return "nvidia-smi not found (host-quiet guard unavailable; media gates stand alone)"
    }
    $lines = Invoke-GpuQuery "--query-gpu=name,driver_version --format=csv,noheader" $script:GpuSampleTimeoutMs
    if (-not $lines -or $lines.Count -eq 0) {
        return "nvidia-smi present but the identity query failed (host-quiet guard unavailable)"
    }
    return ($lines -join "; ")
}

# Starts the series and takes sample zero for the recorded window.
function Start-GpuSeries {
    $script:GpuSamples = [System.Collections.Generic.List[object]]::new()
    if (-not $script:GpuProbe) { return }
    $script:GpuCsvWork = Join-Path $WorkDir "gpu-samples.csv"
    $script:GpuSampleWatch = [System.Diagnostics.Stopwatch]::StartNew()
    $script:GpuSamplerActive = $true
    $header = "timestamp,elapsed_sec,gpu_util_pct,memory_used_mib,encoder_util_pct"
    try {
        [System.IO.File]::WriteAllText($script:GpuCsvWork, $header + "`r`n", $Utf8NoBom)
    } catch {
        # A guard that cannot write its series must not fail the soak: keep the
        # samples in memory for the summary and report the series as not written.
        $script:GpuCsvWork = $null
    }
    Add-GpuSample
}

# One sample: utilisation.gpu,memory.used,utilization.encoder. A failed query is
# still written (empty columns) so a hole in the series is visible.
function Add-GpuSample {
    if (-not $script:GpuSamplerActive) { return }
    $elapsed = $script:GpuSampleWatch.Elapsed.TotalSeconds
    $lines = Invoke-GpuQuery "--query-gpu=utilization.gpu,memory.used,utilization.encoder --format=csv,noheader,nounits" $script:GpuSampleTimeoutMs
    $gpu = $null
    $memory = $null
    $encoder = $null
    if ($lines -and $lines.Count -gt 0) {
        $fields = @(([string]$lines[0]) -split ',' | ForEach-Object { $_.Trim() })
        $value = 0.0
        if ($fields.Count -ge 1 -and
            [double]::TryParse($fields[0], [Globalization.NumberStyles]::Float, $inv, [ref]$value)) { $gpu = $value }
        if ($fields.Count -ge 2 -and
            [double]::TryParse($fields[1], [Globalization.NumberStyles]::Float, $inv, [ref]$value)) { $memory = $value }
        if ($fields.Count -ge 3 -and
            [double]::TryParse($fields[2], [Globalization.NumberStyles]::Float, $inv, [ref]$value)) { $encoder = $value }
    }
    $sample = [pscustomobject]@{
        Timestamp = (Get-Date).ToString("o")
        Elapsed   = $elapsed
        Gpu       = $gpu
        Memory    = $memory
        Encoder   = $encoder
    }
    $script:GpuSamples.Add($sample)
    $row = ("{0},{1:F1},{2},{3},{4}" -f
        $sample.Timestamp, $elapsed,
        $(if ($null -ne $gpu) { "{0:F0}" -f $gpu } else { "" }),
        $(if ($null -ne $memory) { "{0:F0}" -f $memory } else { "" }),
        $(if ($null -ne $encoder) { "{0:F0}" -f $encoder } else { "" }))
    try { [System.IO.File]::AppendAllText($script:GpuCsvWork, $row + "`r`n", $Utf8NoBom) } catch { }
    $script:GpuNextSampleAt = $elapsed + $script:GpuSampleIntervalSec
}

# Mean/max of 3D utilisation, samples above the threshold, and the longest
# continuous stretch above it. A missed sample breaks a stretch (unknown is not
# "busy"). The tail is extended by one interval because a sample stands for the
# interval that follows it.
function Get-GpuSeriesSummary {
    $samples = @()
    if ($null -ne $script:GpuSamples) { $samples = @($script:GpuSamples) }
    $gpuValues = @($samples | Where-Object { $null -ne $_.Gpu })
    $encValues = @($samples | Where-Object { $null -ne $_.Encoder })
    $mean = $null
    $max = $null
    if ($gpuValues.Count -gt 0) {
        $mean = ($gpuValues | Measure-Object -Property Gpu -Average).Average
        $max = ($gpuValues | Measure-Object -Property Gpu -Maximum).Maximum
    }
    $encMax = $null
    if ($encValues.Count -gt 0) { $encMax = ($encValues | Measure-Object -Property Encoder -Maximum).Maximum }
    $overCount = @($gpuValues | Where-Object { $_.Gpu -gt $script:GpuBusyPct }).Count
    # Real spacing between samples (sleep + nvidia-smi latency), not just the
    # nominal 3 s: a stretch's tail is worth one interval because a sample stands
    # for the interval that follows it.
    $step = $script:GpuSampleIntervalSec
    if ($samples.Count -ge 2) {
        $spacing = $samples[$samples.Count - 1].Elapsed - $samples[0].Elapsed
        if ($spacing -gt 0) { $step = $spacing / ($samples.Count - 1) }
    }
    $longest = 0.0
    $runStart = $null
    $runLast = $null
    foreach ($sample in $samples) {
        $high = ($null -ne $sample.Gpu) -and ($sample.Gpu -gt $script:GpuBusyPct)
        if ($high) {
            if ($null -eq $runStart) { $runStart = $sample.Elapsed }
            $runLast = $sample.Elapsed
        } elseif ($null -ne $runStart) {
            $length = $runLast - $runStart + $step
            if ($length -gt $longest) { $longest = $length }
            $runStart = $null
            $runLast = $null
        }
    }
    if ($null -ne $runStart) {
        $length = $runLast - $runStart + $step
        if ($length -gt $longest) { $longest = $length }
    }
    return [pscustomobject]@{
        Available   = [bool]$script:GpuProbe
        Samples     = $samples.Count
        Valid       = $gpuValues.Count
        Missed      = $samples.Count - $gpuValues.Count
        Mean        = $mean
        Max         = $max
        EncoderMax  = $encMax
        OverCount   = $overCount
        Longest     = $longest
        InvalidHost = ($null -ne $script:GpuProbe -and $longest -gt $script:GpuBusyLimitSec)
    }
}

# -DeviceLoss is a debug-only mode. Resolve it before the shell/exe checks so
# the self-test and the normal path agree, and use the debug binary by default:
# a release build compiles the hook out (health.rs, ForceLoss::from_env).
$DeviceLossSpec = $null
$DeviceLossError = $null
if ($DeviceLoss) {
    try { $DeviceLossSpec = Resolve-DeviceLoss $DeviceLoss } catch { $DeviceLossError = $_.Exception.Message }
}
$script:DeviceLossActive = $null -ne $DeviceLossSpec
if ($script:DeviceLossActive -and -not $PSBoundParameters.ContainsKey('Exe')) {
    # The hook only exists in a debug build; point at it even before it is built
    # so the error says which command to run.
    $Exe = "target\debug\ferrous.exe"
}

# ---------------------------------------------------------------------------
# Preflight.
# ---------------------------------------------------------------------------
$ExePath = Get-FullPath $Exe $RepoRoot
$script:Ffprobe = Find-Tool "ffprobe" (Join-Path $RepoRoot "dist\ffprobe.exe")
$Ffmpeg = Find-Tool "ffmpeg" (Join-Path $RepoRoot "dist\ffmpeg.exe")
# Host-quiet guard. Optional by design: without nvidia-smi the run still measures
# media, and the report says the guard was unavailable.
$script:GpuProbe = Find-Tool "nvidia-smi" ""
$script:GpuIdentity = Get-GpuIdentityText

# Which shell is being soaked. Done before the self-test so both paths agree.
$shellLeaf = [System.IO.Path]::GetFileNameWithoutExtension($ExePath)
if ($Shell -eq "auto") {
    if ($shellLeaf -match '(?i)ferrous_qt') { $ShellMode = "qt" }
    elseif ($shellLeaf -match '(?i)^ferrous$|^Ferrous Studio$') { $ShellMode = "egui" }
    elseif (Test-Path -LiteralPath (Join-Path (Split-Path -Parent $ExePath) "ferrous_qt.exe")) { $ShellMode = "qt" }
    else { $ShellMode = "egui" }
} else {
    $ShellMode = $Shell
}
if ($ShellMode -eq "qt" -and $shellLeaf -notmatch '(?i)ferrous_qt') {
    Write-Warning ("-Shell qt was requested but '{0}' does not look like the Qt shell; expecting ui-qt\build\ferrous_qt.exe" -f $shellLeaf)
}

$HotkeySpec = $null
$HotkeyError = $null
try { $HotkeySpec = Resolve-Hotkey $Hotkey } catch { $HotkeyError = $_.Exception.Message }

if ($SelfTest) {
    Write-Step "self-test (nothing is launched, recorded or written)"
    $fails = [System.Collections.Generic.List[string]]::new()
    $warns = [System.Collections.Generic.List[string]]::new()

    Write-Host ("shell:      {0} ({1})" -f $ShellMode, $(if ($Shell -eq "auto") { "auto" } else { "explicit" }))
    Write-Host ("exe:        {0}" -f $ExePath)

    if (Test-Path -LiteralPath $ExePath) {
        Write-Host ("[ok]   exe present ({0:N0} bytes)" -f (Get-Item -LiteralPath $ExePath).Length)
    } else {
        $fails.Add("exe not found: $ExePath")
        Write-Host "[FAIL] exe not found: $ExePath" -ForegroundColor Red
    }

    if ($script:Ffprobe) {
        Write-Host ("[ok]   ffprobe: {0}" -f $script:Ffprobe)
    } else {
        $fails.Add("ffprobe not found in PATH or dist\ffprobe.exe")
        Write-Host "[FAIL] ffprobe not found in PATH or dist\ffprobe.exe" -ForegroundColor Red
    }
    if ($Ffmpeg) {
        Write-Host ("[ok]   ffmpeg: {0}" -f $Ffmpeg)
    } else {
        $warns.Add("ffmpeg not found; the egui scene falls back to a silent audio track")
        Write-Host "[warn] ffmpeg not found (egui falls back to a silent audio track)" -ForegroundColor Yellow
    }
    if ($script:GpuProbe) {
        Write-Host ("[ok]   nvidia-smi: {0} ({1}; host-quiet guard on)" -f $script:GpuProbe, $script:GpuIdentity)
    } else {
        $warns.Add("nvidia-smi not found; the host-quiet guard is unavailable, so a busy host cannot be told apart from a pipeline fault")
        Write-Host "[warn] nvidia-smi not found (host-quiet guard unavailable)" -ForegroundColor Yellow
    }

    if ($HotkeySpec) {
        Write-Host ("[ok]   hotkey: {0} (VK 0x{1:X2}, Ctrl={2} Alt={3} Shift={4})" -f
            $HotkeySpec.Chord, $HotkeySpec.Vk, $HotkeySpec.Ctrl, $HotkeySpec.Alt, $HotkeySpec.Shift)
    } else {
        $fails.Add($HotkeyError)
        Write-Host ("[FAIL] hotkey: {0}" -f $HotkeyError) -ForegroundColor Red
    }

    if ($DeviceLoss) {
        Write-Host ("mode:       device loss (FERROUS_FORCE_DEVICE_LOSS={0})" -f $DeviceLoss)
        if ($DeviceLossError) {
            $fails.Add($DeviceLossError)
            Write-Host ("[FAIL] {0}" -f $DeviceLossError) -ForegroundColor Red
        } elseif ($ShellMode -ne "egui") {
            $message = ("-DeviceLoss is egui only: the hook is debug_assertions-only and there is no Debug Qt shell with staged debug ferrous_ffi.dll. Use -Shell egui -Exe target\debug\ferrous.exe")
            $fails.Add($message)
            Write-Host ("[FAIL] {0}" -f $message) -ForegroundColor Red
        } elseif (Test-Path -LiteralPath $ExePath) {
            $subsystem = Get-PeSubsystem $ExePath
            if (Test-DebugBuild $ExePath) {
                $kind = if ($subsystem -eq 3) { "console subsystem (debug_assertions)" } else { "debug layout/sidecar PDB" }
                Write-Host ("[ok]   debug build: {0}" -f $kind)
            } else {
                $message = ("{0} is a release build (GUI subsystem); the hook is compiled only with debug_assertions. Run 'cargo build -p ferrous' and pass -Exe target\debug\ferrous.exe" -f $ExePath)
                $fails.Add($message)
                Write-Host ("[FAIL] {0}" -f $message) -ForegroundColor Red
            }
            if ((Test-BinaryContainsText $ExePath "FERROUS_FORCE_DEVICE_LOSS") -and
                (Test-BinaryContainsText $ExePath "destroying the GPU device on frame")) {
                Write-Host "[ok]   device-loss hook present in the exe"
            } else {
                $message = "device-loss hook not found in $ExePath; rebuild the debug app (cargo build -p ferrous)"
                $fails.Add($message)
                Write-Host ("[FAIL] {0}" -f $message) -ForegroundColor Red
            }
        }
        if ($script:DeviceLossActive -and -not $PSBoundParameters.ContainsKey('Encoder')) {
            Write-Host "[ok]   encoder: h264_nvenc (device-loss default; the in-process path rolls recovered segments)"
        } elseif ($script:DeviceLossActive -and $Encoder -notmatch 'nvenc') {
            $warns.Add("encoder '$Encoder' is an FFmpeg-process output: the recording continues in one file and does not produce (recovered) segments")
            Write-Host ("[warn] encoder '{0}' keeps one file (no (recovered) segments)" -f $Encoder) -ForegroundColor Yellow
        }
    }

    $exeDir = Split-Path -Parent $ExePath
    if ($ShellMode -eq "qt") {
        Write-Host "settings:   engine defaults (the Qt shell does not load profiles/settings.json)"
        foreach ($dll in @("ferrous_ffi.dll", "ferrous_hotkeys_ffi.dll")) {
            if (Test-Path -LiteralPath (Join-Path $exeDir $dll)) {
                Write-Host ("[ok]   {0} next to the exe" -f $dll)
            } else {
                $fails.Add("$dll missing next to $ExePath; the shell cannot register the recording hotkey")
                Write-Host ("[FAIL] {0} missing next to the exe" -f $dll) -ForegroundColor Red
            }
        }
        $videos = [Environment]::GetFolderPath("MyVideos")
        $testRecordDir = if ($RecordFolder) { Get-FullPath $RecordFolder } else { $videos }
        Write-Host ("record dir: {0}" -f $testRecordDir)
        if ($testRecordDir -and (Test-Path -LiteralPath $testRecordDir)) {
            Write-Host "[ok]   record folder exists (the shell writes <timestamp>.mkv here)"
        } elseif ($testRecordDir -and (Test-Path -LiteralPath (Split-Path -Parent $testRecordDir))) {
            $warns.Add("record folder does not exist yet; the engine creates it on the first recording")
            Write-Host "[warn] record folder missing; the engine creates it on the first recording" -ForegroundColor Yellow
        } else {
            $fails.Add("record folder is not resolvable: '$testRecordDir'")
            Write-Host "[FAIL] record folder is not resolvable" -ForegroundColor Red
        }
    } else {
        $testConfigDir = Get-FullPath $ConfigDir
        $testProfile = Join-Path $testConfigDir "profiles\Default.json"
        if (Test-Path -LiteralPath $testProfile) {
            Write-Host ("[ok]   source profile: {0}" -f $testProfile)
        } else {
            $warns.Add("no profiles\Default.json in $testConfigDir; a fresh isolated profile will be written")
            Write-Host ("[warn] no profiles\Default.json in {0}; a fresh profile will be written" -f $testConfigDir) -ForegroundColor Yellow
        }
        Write-Host ("[ok]   hotkey is written into the isolated profile as toggle_recording")
    }

    $testExt = [System.IO.Path]::GetExtension($Output).TrimStart('.').ToLowerInvariant()
    if (-not $testExt) { $testExt = "mkv" }
    if ($testExt -in @("mkv", "mp4", "mov", "ts", "flv")) {
        Write-Host ("[ok]   output container: .{0}" -f $testExt)
    } else {
        $fails.Add("unsupported -Output extension '.$testExt' (use .mkv, .mp4, .mov, .ts or .flv)")
        Write-Host ("[FAIL] unsupported output extension .{0}" -f $testExt) -ForegroundColor Red
    }

    $running = @(Get-Process -Name "Ferrous Studio", "ferrous", "ferrous_qt" -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        $warns.Add("Ferrous is already running (pid $((($running | ForEach-Object Id) -join ', '))); close it before a soak")
        Write-Host ("[warn] Ferrous already running (pid {0})" -f (($running | ForEach-Object Id) -join ", ")) -ForegroundColor Yellow
    }

    Write-Host ""
    foreach ($warning in $warns) { Write-Host ("WARN: {0}" -f $warning) -ForegroundColor Yellow }
    if ($fails.Count -gt 0) {
        foreach ($failure in $fails) { Write-Host ("FAIL: {0}" -f $failure) -ForegroundColor Red }
        Write-Host "SELF-TEST: FAIL"
        exit 1
    }
    Write-Host "SELF-TEST: PASS"
    exit 0
}

# ---------------------------------------------------------------------------
# Normal preflight (same checks as before; -SelfTest reports without throwing).
# ---------------------------------------------------------------------------
Write-Step "Ferrous A/V soak"
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "app not found: $ExePath (build it first, e.g. cargo build --release -p ferrous)"
}
if (-not $script:Ffprobe) {
    throw "ffprobe not found in PATH or dist\ffprobe.exe; install FFmpeg"
}
if (-not $HotkeySpec) { throw $HotkeyError }

if ($DeviceLoss) {
    if ($DeviceLossError) { throw $DeviceLossError }
    if ($ShellMode -ne "egui") {
        throw ("-DeviceLoss is egui only: the hook is compiled only with debug_assertions and there is no Debug Qt shell with staged debug ferrous_ffi.dll. Use -Shell egui -Exe target\debug\ferrous.exe")
    }
    if (-not (Test-DebugBuild $ExePath)) {
        throw ("-DeviceLoss needs a debug build (the hook is compiled only with debug_assertions): {0} is a release build. Run 'cargo build -p ferrous' and pass -Exe target\debug\ferrous.exe" -f $ExePath)
    }
    if (-not (Test-BinaryContainsText $ExePath "FERROUS_FORCE_DEVICE_LOSS") -or
        -not (Test-BinaryContainsText $ExePath "destroying the GPU device on frame")) {
        throw ("the device-loss hook is not in this build: {0}. Rebuild the debug app (cargo build -p ferrous)" -f $ExePath)
    }
    # The in-process (NVENC) path is the one that rolls a new (recovered) segment
    # per loss. libx264 runs through an FFmpeg process and keeps one file, so the
    # default exercises the M3 naming unless the caller chose an encoder.
    if (-not $PSBoundParameters.ContainsKey('Encoder')) {
        $Encoder = "h264_nvenc"
        if (-not $PSBoundParameters.ContainsKey('Preset')) { $Preset = "p5" }
        $script:DeviceLossEncoderDefaulted = $true
    }
}

$existing = @(Get-Process -Name "Ferrous Studio", "ferrous", "ferrous_qt" -ErrorAction SilentlyContinue)
if ($existing.Count -gt 0 -and -not $AllowOtherFerrous -and -not $DryRun) {
    throw ("Ferrous is already running (pid {0}); close it first, or pass -AllowOtherFerrous (only the pid started here is touched)" -f
        (($existing | ForEach-Object Id) -join ", "))
}
if ($existing.Count -gt 0 -and -not $DryRun) {
    Write-Warning ("another Ferrous is running (pid {0}); the soak uses an isolated config and only stops its own pid" -f
        (($existing | ForEach-Object Id) -join ", "))
}

if (-not $Output) {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $Output = Join-Path $env:TEMP "ferrous-soak-$stamp.mkv"
}
$Output = Get-FullPath $Output
$ext = [System.IO.Path]::GetExtension($Output).TrimStart('.').ToLowerInvariant()
if (-not $ext) {
    $ext = "mkv"
    $Output += ".mkv"
}
$format = switch ($ext) {
    "mkv"  { "Mkv" }
    "mp4"  { "Mp4" }
    "mov"  { "Mov" }
    "ts"   { "MpegTs" }
    "flv"  { "Flv" }
    default { throw "unsupported -Output extension '.$ext' (use .mkv, .mp4, .mov, .ts or .flv)" }
}
$outDir = Split-Path -Parent $Output
if (-not $outDir) { $outDir = (Get-Location).Path }
if (-not (Test-Path -LiteralPath $outDir)) {
    New-Item -ItemType Directory -Path $outDir -Force | Out-Null
}
if (Test-Path -LiteralPath $Output) {
    if (-not $Force) { throw "output already exists: $Output (pass -Force to overwrite)" }
    Remove-Item -LiteralPath $Output -Force
}

if ($ShellMode -eq "egui") {
    $stem = [System.IO.Path]::GetFileNameWithoutExtension($Output)
    $safeStem = $stem -replace '[<>:"/\\|?*]', '-'
    if ($safeStem -ne $stem) {
        Write-Warning "output name has characters Windows forbids; recording stem becomes '$safeStem'"
    }
    # A previous failed run can leave a 0-byte name or a suffixed "(2)" file. With
    # -Force, clear every match so the new run can never detect the old one. In
    # device-loss mode, previous (recovered)/(joined) segments must go too, or the
    # new run would produce (recovered 2) and mix two runs' files.
    $oldMatches = @(Get-ChildItem -LiteralPath $outDir -File -Force -ErrorAction SilentlyContinue |
        Where-Object {
            if ($script:DeviceLossActive) { Test-DeviceLossName $_.Name $safeStem $ext }
            else { Test-RecordingName $_.Name $safeStem $ext }
        })
    if ($oldMatches.Count -gt 0) {
        if (-not $Force) {
            throw ("old recording file(s) match {0}*{1}: {2}; pass -Force to remove them" -f
                $safeStem, $ext, (($oldMatches | ForEach-Object Name) -join ", "))
        }
        $oldMatches | Remove-Item -Force
    }
    # recording_path runs filename_format through chrono; %% is a literal percent.
    $chronoStem = $safeStem.Replace('%', '%%')

    $ConfigDir = Get-FullPath $ConfigDir
    if (-not (Test-Path -LiteralPath (Join-Path $ConfigDir "profiles\Default.json"))) {
        Write-Warning "no profiles\Default.json in $ConfigDir; writing a fresh isolated profile"
    }
}

$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
if (-not $WorkDir) {
    $WorkDir = Join-Path $env:TEMP "ferrous-soak-config-$stamp"
}
$WorkDir = Get-FullPath $WorkDir
if (Test-Path -LiteralPath $WorkDir) {
    if (Test-InTemp $WorkDir) {
        Remove-Item -LiteralPath $WorkDir -Recurse -Force
    } else {
        throw "WorkDir already exists and is outside %TEMP%: $WorkDir"
    }
}
New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null
$script:IsolatedConfig = $WorkDir

if ($ShellMode -eq "egui") {
    Write-Step "preparing isolated config: $WorkDir"
    if (Test-Path -LiteralPath $ConfigDir) {
        Copy-Item -Path (Join-Path $ConfigDir "*") -Destination $WorkDir -Recurse -Force
    }
    foreach ($stale in @("ferrous-studio.log", "ferrous-studio.previous.log")) {
        $p = Join-Path $WorkDir $stale
        if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Force }
    }
    $profilesDir = Join-Path $WorkDir "profiles"
    $collectionsDir = Join-Path $WorkDir "collections"
    New-Item -ItemType Directory -Path $profilesDir, $collectionsDir -Force | Out-Null

    $mediaPath = Join-Path $WorkDir "ferrous-soak-source.mp4"
    $haveMedia = $false
    if ($Ffmpeg) {
        Write-Step "generating a 10 s test source (testsrc2 + 440 Hz) with ffmpeg"
        $ffArgs = @(
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=${Width}x${Height}:rate=$Fps",
            "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000",
            "-t", "10", "-c:v", "libx264", "-preset", "veryfast", "-crf", "28",
            "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k", "-shortest",
            $mediaPath
        )
        & $Ffmpeg @ffArgs 2>$null
        $haveMedia = ($LASTEXITCODE -eq 0 -and (Test-Path -LiteralPath $mediaPath) -and (Get-Item $mediaPath).Length -gt 0)
        if (-not $haveMedia) { Write-Warning "ffmpeg could not make the test source; using a silent audio track" }
    } else {
        Write-Warning "ffmpeg not found; using a silent mixer audio track (no tone)"
    }
    if ($haveMedia) {
        Write-Step "generated test source: $mediaPath"
    }

    $items = [System.Collections.Generic.List[object]]::new()
    if ($haveMedia) {
        $items.Add([ordered]@{
            id           = 1
            name         = "Test Source"
            source       = [ordered]@{ kind = "media"; input = $mediaPath; looping = $true; hw_decode = $false }
            visible      = $true
            keep_running = $true
            transform    = [ordered]@{ x = 0; y = 0; scale_x = 1; scale_y = 1 }
            audio_tracks = 1
            audio_volume = 1.0
        })
    } else {
        $items.Add([ordered]@{
            id           = 1
            name         = "Test Pattern"
            source       = [ordered]@{ kind = "test_pattern"; width = $Width; height = $Height }
            visible      = $true
            transform    = [ordered]@{ x = 0; y = 0; scale_x = 1; scale_y = 1 }
            audio_tracks = 0
        })
    }

    $profilePath = Join-Path $profilesDir "Default.json"
    $profile = $null
    if (Test-Path -LiteralPath $profilePath) {
        try { $profile = Get-Content -LiteralPath $profilePath -Raw | ConvertFrom-Json } catch { $profile = $null }
    }
    if ($null -eq $profile) { $profile = [pscustomobject]@{} }

    $video = Ensure-JsonObject $profile "video"
    Set-JsonProp $video "base_width" $Width
    Set-JsonProp $video "base_height" $Height
    Set-JsonProp $video "output_width" $Width
    Set-JsonProp $video "output_height" $Height
    Set-JsonProp $video "fps" $Fps
    Set-JsonProp $video "renderer" "Auto"
    Set-JsonProp $video "gpu_priority" $true
    Set-JsonProp $video "zero_copy_encoding" $true

    $record = Ensure-JsonObject $profile "record"
    Set-JsonProp $record "folder" $outDir
    Set-JsonProp $record "format" $format
    Set-JsonProp $record "same_as_stream" $false
    Set-JsonProp $record "filename_format" $chronoStem
    Set-JsonProp $record "audio_codec" "Aac"
    Set-JsonProp $record "audio_bitrate_kbps" 192
    Set-JsonProp $record "audio_tracks" 1
    Set-JsonProp $record "output_size" $null
    $enc = Ensure-JsonObject $record "encoder"
    Set-JsonProp $enc "encoder" $Encoder
    Set-JsonProp $enc "rate_control" "Quality"
    Set-JsonProp $enc "bitrate_kbps" 40000
    Set-JsonProp $enc "quality" $Quality
    Set-JsonProp $enc "preset" $Preset
    Set-JsonProp $enc "keyframe_interval_secs" 2
    Set-JsonProp $enc "b_frames" 2
    Set-JsonProp $enc "custom_args" ""

    $audio = Ensure-JsonObject $profile "audio"
    Set-JsonProp $audio "desktop_enabled" $false
    Set-JsonProp $audio "mic_enabled" $false
    Set-JsonProp $audio "extra_inputs" @()

    $ui = Ensure-JsonObject $profile "ui"
    Set-JsonProp $ui "setup_done" $true
    Set-JsonProp $ui "tour_done" $true
    Set-JsonProp $ui "check_updates" $false
    Set-JsonProp $ui "preview_enabled" $false
    Set-JsonProp $ui "max_fps" 30

    if ($null -eq $profile.PSObject.Properties["links"]) { Set-JsonProp $profile "links" @() }
    foreach ($link in @($profile.links)) {
        if ($null -ne $link) { Set-JsonProp $link "enabled" $false }
    }
    $remote = Ensure-JsonObject $profile "remote"
    Set-JsonProp $remote "enabled" $false

    # Replace all hotkeys: the isolated instance must not grab the user's bindings.
    $hk = [pscustomobject]@{ keys = $Hotkey; action = "toggle_recording" }
    Set-JsonProp $profile "hotkeys" @($hk)

    Write-JsonFile $profilePath $profile

    $scene = [ordered]@{
        scenes = @(
            [ordered]@{
                name  = "Soak A/V"
                items = @($items)
            }
        )
        current    = 0
        next_id    = 3
        transition = [ordered]@{ kind = [ordered]@{ kind = "fade" }; duration_ms = 300 }
    }
    $scenePath = Join-Path $collectionsDir "Default.json"
    Write-JsonFile $scenePath $scene -Depth 30
    Write-JsonFile (Join-Path $WorkDir "active.json") ([ordered]@{
        profile    = "Default"
        collection = "Default"
    })
} else {
    # Qt shell: it reads no profile/settings document at startup (EngineBridge
    # applies the engine's compiled Settings::default() through
    # ferrous_engine_settings_json), so there is nothing to write. Isolate the
    # preset store and the engine's rotating log instead, and keep the scene and
    # record target the engine already has.
    Write-Step "preparing isolated Qt shell folders: $WorkDir"
    $qtLogDir = Join-Path $WorkDir "logs"
    New-Item -ItemType Directory -Path $qtLogDir -Force | Out-Null
    $script:QtLogDir = $qtLogDir
    $script:QtStdErr = Join-Path $WorkDir "ferrous-qt.stderr.log"
    $script:QtStdOut = Join-Path $WorkDir "ferrous-qt.stdout.log"

    $videos = [Environment]::GetFolderPath("MyVideos")
    $recordDir = if ($RecordFolder) { Get-FullPath $RecordFolder } else { $videos }
    if (-not $recordDir) {
        throw "could not resolve the Qt shell's default recording folder; pass -RecordFolder"
    }
    $recordDir = Get-FullPath $recordDir
    $script:QtRecordDir = $recordDir
    # Snapshot before launch: the shell names the file from the default
    # "%Y-%m-%d %H-%M-%S" pattern, so the new file is the one that was not there.
    $qtSnapshot = Get-RecordingSnapshot $recordDir
    $scenePath = $null
}

Add-Report "Ferrous A/V soak"
Add-Report ("started:   {0:o}" -f (Get-Date))
Add-Report ("shell:     {0}" -f $ShellMode)
Add-Report ("exe:       {0}" -f (Get-FileInfoLine $ExePath))
Add-Report ("ffprobe:   {0}" -f $script:Ffprobe)
Add-Report ("host gpu:  {0}" -f $script:GpuIdentity)
if ($ShellMode -eq "egui") {
    Add-Report ("config:    {0} (copied from {1})" -f $WorkDir, $ConfigDir)
    Add-Report ("scene:     {0}" -f $scenePath)
    Add-Report ("requested: {0} min at {1}x{2}, {3} fps, {4} (written to the isolated profile; NOT authoritative - the ffprobe section reports the measured stream)" -f
        $Minutes, $Width, $Height, $Fps, $Encoder)
} else {
    Add-Report ("config:    {0} (isolated preset store + engine log; no profile is read)" -f $WorkDir)
    Add-Report ("scene:     engine default (Scene / Display Capture, desktop + mic audio)")
    # The Qt shell ignores the profile but DOES apply the --settings seed, so the banner may name the
    # seed. Without one nothing at launch is asserted: on a fresh profile the shell auto-selects the
    # encoder (NVENC on this machine), so the report takes the encoder from ffprobe, not from here.
    $seeded = $PSBoundParameters.ContainsKey("Encoder")
    if ($seeded) {
        Add-Report ("requested: {0} min, seeded {1} preset {2} quality {3}, canvas {4}x{5}@{6} (the shell may adjust; NOT authoritative)" -f
            $Minutes, $Encoder, $Preset, $Quality, $Width, $Height, $Fps)
    } else {
        Add-Report ("requested: {0} min; no encoder, size or rate is asserted (the shell applies its compiled defaults and may auto-select NVENC on a fresh profile; NOT authoritative)" -f $Minutes)
    }
    Add-Report ("record dir: {0}" -f $recordDir)
    Add-Report ("expected:  {0} min of wall clock only; frames are counted from the measured stream, never from these settings" -f $Minutes)
}
if ($script:DeviceLossActive) {
    $totalFrames = [double]$Minutes * 60.0 * $Fps
    $expectedLosses = 0
    if ($totalFrames -ge $DeviceLossSpec.First) {
        $expectedLosses = if ($null -ne $DeviceLossSpec.Every) {
            1 + [int][Math]::Floor(($totalFrames - $DeviceLossSpec.First) / $DeviceLossSpec.Every)
        } else { 1 }
    }
    Add-Report ("device:    FERROUS_FORCE_DEVICE_LOSS={0} (frame {1}{2})" -f
        $DeviceLossSpec.Text, $DeviceLossSpec.First,
        $(if ($null -ne $DeviceLossSpec.Every) { ", then every $($DeviceLossSpec.Every) frames" } else { ", once" }))
    Add-Report ("losses:    up to {0} forced rebuild(s) in the run; 5 s repeat budget each" -f $expectedLosses)
    if ($script:DeviceLossEncoderDefaulted) {
        Add-Report ("encoder:   {0} (device-loss default: the in-process path rolls recovered segments)" -f $Encoder)
    }
}
Add-Report ("output:    {0}" -f $Output)
Add-Report ("hotkey:    {0}" -f $Hotkey)
Add-Report ""

if ($DryRun) {
    Write-Step "dry run: config ready; Ferrous was not launched"
    Write-Host ("Shell: {0}" -f $ShellMode)
    Write-Host ("Config: {0}" -f $WorkDir)
    if ($ShellMode -eq "qt") { Write-Host ("Record dir: {0}" -f $recordDir) }
    Write-Host ("Output: {0}" -f $Output)
    exit 0
}

# ---------------------------------------------------------------------------
# Launch and record.
# ---------------------------------------------------------------------------
$stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
$recordingStart = $null
$recordingStop = $null
$recordDetected = $false
$logPath = Join-Path $WorkDir "ferrous-studio.log"
$launchTime = Get-Date

try {
    [void](Clear-StaleSoakEncoders)
    $appEnv = @{
        FERROUS_CONFIG_DIR    = $WorkDir
        FERROUS_PERF_LOG      = "1"
        FERROUS_CAPTURE_STATS = "1"
        RUST_BACKTRACE        = "1"
    }
    $startParams = @{
        FilePath         = $ExePath
        WorkingDirectory = (Split-Path -Parent $ExePath)
        PassThru         = $true
    }
    if ($ShellMode -eq "qt" -and $PSBoundParameters.ContainsKey("Encoder")) {
        # The Qt profile store is a fresh temp store (below), so an encoder chosen here arrives as a
        # settings seed. The shell merges it over the live document and applies it through the same
        # call the Settings dialog uses.
        $encCommon = @{ encoder = $Encoder; preset = $Preset; quality = $Quality
            effort = $(if ($Encoder -like '*nvenc*') { 'balanced' } else { 'auto' }) }
        if ($BFrames -ge 0) { $encCommon.b_frames = $BFrames }
        $seed = @{
            stream = @{ encoder = $encCommon }
            record = @{ same_as_stream = $false
                encoder = $encCommon }
        } | ConvertTo-Json -Depth 6
        $seedPath = Join-Path $WorkDir "soak-settings.json"
        [System.IO.File]::WriteAllText($seedPath, $seed)
        $startParams.ArgumentList = @("--settings", $seedPath)
        Write-Step ("settings seed: {0} preset {1} quality {2} -> {3}" -f $Encoder, $Preset, $Quality, $seedPath)
    }
    # --hide-panel is a Qt-shell argument (ui-qt/main.cpp). This block used to sit inside the
    # encoder-seed branch above, so a `qt` soak without -Encoder silently dropped the flag; it now
    # applies to every Qt soak. The egui shell has no such argument, so it stays Qt-only, which is
    # also what the old code did for egui (ignore it).
    if ($ShellMode -eq "qt" -and $HidePanel) {
        $hideArgs = @("--hide-panel", $HidePanel)
        $startParams.ArgumentList = if ($startParams.ContainsKey("ArgumentList")) {
            @($startParams.ArgumentList) + $hideArgs
        } else {
            $hideArgs
        }
        Write-Step ("hidden panel: {0} (evidence: an unshown preview must not compose)" -f $HidePanel)
    }
    if ($script:DeviceLossActive) {
        # The hook is process environment and is read once at start. Keep the
        # designed cadence out of RebuildPolicy's storm rule (3 in 30 s): the
        # losses are the test, not a failing GPU. The debug app logs to stderr,
        # not ferrous-studio.log, so redirect it and parse the hook/recovery lines.
        $appEnv.FERROUS_FORCE_DEVICE_LOSS = $DeviceLossSpec.Text
        if ($null -ne $DeviceLossSpec.Every) {
            $stormWindow = [int][Math]::Ceiling([double]$DeviceLossSpec.Every / [double][Math]::Max(1, $Fps)) + 2
            $appEnv.FERROUS_REBUILD_STORM = "$stormWindow,3"
        }
        $script:EguiStdErr = Join-Path $WorkDir "ferrous-studio.stderr.log"
        $startParams.RedirectStandardError = $script:EguiStdErr
        $logPath = $script:EguiStdErr
    }
    if ($ShellMode -eq "qt") {
        # Keep the engine's rotating log inside the work folder, and capture the
        # Qt shell's own qInfo/qWarning lines (hotkey registration) when the
        # platform allows a redirected stderr. The GUI subsystem has no console,
        # so Qt otherwise sends qInfo to OutputDebugString only.
        $appEnv.FERROUS_LOG_DIR = $script:QtLogDir
        # Fresh Qt profile store: the shell now persists settings/collections, so without this the
        # soak would read (and potentially write) the operator's real profile.
        $appEnv.FERROUS_QT_PROFILE_DIR = (Join-Path $WorkDir "qt-profile")
        $appEnv.QT_ASSUME_STDERR_HAS_CONSOLE = "1"
        $startParams.RedirectStandardError = $script:QtStdErr
        $startParams.RedirectStandardOutput = $script:QtStdOut
        $logPath = Join-Path $script:QtLogDir "ferrous-studio.log"
    }
    # Snapshot before launch in every mode, so only ffmpeg.exe processes started
    # by this run are considered ours (the machine may already have unrelated ones).
    $script:FfmpegBefore = @(Get-FfmpegPids)
    if ($script:DeviceLossActive) {
        Write-Step ("device-loss mode: FERROUS_FORCE_DEVICE_LOSS={0}{1}" -f
            $DeviceLossSpec.Text,
            $(if ($appEnv.ContainsKey("FERROUS_REBUILD_STORM")) { " (FERROUS_REBUILD_STORM=$($appEnv.FERROUS_REBUILD_STORM))" } else { "" }))
    }
    if ((Get-Command Start-Process).Parameters.ContainsKey("Environment")) {
        $startParams.Environment = $appEnv
        $script:AppProcess = Start-Process @startParams
    } else {
        $old = @{}
        foreach ($k in $appEnv.Keys) {
            $old[$k] = [Environment]::GetEnvironmentVariable($k)
            [Environment]::SetEnvironmentVariable($k, $appEnv[$k])
        }
        try { $script:AppProcess = Start-Process @startParams }
        finally {
            foreach ($k in $old.Keys) {
                [Environment]::SetEnvironmentVariable($k, $old[$k])
            }
        }
    }
    $script:AppPid = $script:AppProcess.Id
    if ($CollectionFile) {
        $collDir = Join-Path $WorkDir 'collections'
        New-Item -ItemType Directory -Force -Path $collDir | Out-Null
        Copy-Item -LiteralPath $CollectionFile -Destination (Join-Path $collDir 'Default.json') -Force
        Write-Step ("collection: {0} -> {1}" -f $CollectionFile, (Join-Path $collDir 'Default.json'))
    }
    Write-Step ("launching {0} (pid {1}) with FERROUS_CONFIG_DIR={2}" -f $ShellMode, $script:AppPid, $WorkDir)

    $deadline = (Get-Date).AddSeconds($StartupTimeoutSec)
    $window = $null
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 250
        $script:AppProcess.Refresh()
        if ($script:AppProcess.HasExited) {
            $detail = ""
            if ($ShellMode -eq "qt") {
                $tail = @(Get-LogTail $script:QtStdErr 'failed|error|Error|unavailable|Cannot load|qrc:/' 4)
                if ($tail.Count -gt 0) { $detail = " Qt log: " + ($tail -join " | ") }
            }
            throw ("Ferrous exited during startup (code {0}).{1}" -f $script:AppProcess.ExitCode, $detail)
        }
        $window = Find-WindowByProcess $script:AppPid
        if ($window) { break }
    }
    if (-not $window) {
        throw "Ferrous did not create a visible window within $StartupTimeoutSec s"
    }
    Write-Step ("window: {0}x{1} at {2},{3}" -f $window.Width, $window.Height, $window.Left, $window.Top)
    $script:AppWindowHandle = $window.Handle
    if ($script:DeviceLossActive) {
        # A debug build also has a console window; close the egui one by title.
        $studioWindow = Get-VisibleWindows |
            Where-Object { $_.ProcessId -eq $script:AppPid -and $_.Title -eq "Ferrous Studio" } |
            Select-Object -First 1
        if ($studioWindow) { $script:AppWindowHandle = $studioWindow.Handle }
    }
    if ($Minimize) {
        [void][FerrousSoakNative]::ShowWindow($window.Handle, 6)   # SW_MINIMIZE
        Write-Step "window minimised (recording continues)"
    }

    # Let the engine, source and hotkey registration settle. The Qt shell
    # registers its built-in chord on ENGINE_STARTED, which lands a few seconds
    # after the window, so give it longer than the egui path.
    Start-Sleep -Seconds $(if ($ShellMode -eq "qt") { 8 } else { 4 })
    if (Test-Path -LiteralPath $logPath) {
        $problem = Select-String -LiteralPath $logPath -Pattern 'global hotkeys unavailable|Hotkey .* unavailable|hotkey .* isn.t valid' -ErrorAction SilentlyContinue |
            Select-Object -Last 1
        if ($problem) {
            throw ("global hotkey was not registered: {0}" -f $problem.Line.Trim())
        }
    }
    if ($ShellMode -eq "qt") {
        $qtProblems = @(Get-LogTail $script:QtStdErr 'hotkeys: unavailable|RegisterHotKey failed|no recording chord|hotkeys.*not available' 2)
        if ($qtProblems.Count -gt 0) {
            throw ("global hotkey was not registered: {0}" -f ($qtProblems -join " | "))
        }
    }

    Write-Step ("sending {0} to start recording" -f $HotkeySpec.Chord)
    $ok = [FerrousSoakNative]::SendHotkey($HotkeySpec.Vk, $HotkeySpec.Ctrl, $HotkeySpec.Alt, $HotkeySpec.Shift)
    if (-not $ok) { throw "SendInput could not send the start hotkey (not an interactive desktop?)" }

    $deadline = (Get-Date).AddSeconds($StartTimeoutSec)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        if ($ShellMode -eq "egui") {
            $file = Get-RecordingFile $outDir $safeStem $ext
        } else {
            $file = Get-NewRecording $script:QtRecordDir $qtSnapshot $launchTime
        }
        if ($file) {
            $script:ActualRecording = $file
            $recordingStart = Get-Date
            $recordDetected = $true
            break
        }
        $script:AppProcess.Refresh()
        if ($script:AppProcess.HasExited) {
            throw ("Ferrous exited while starting the recording (code {0}); see {1}" -f
                $script:AppProcess.ExitCode, $logPath)
        }
    }
    if (-not $recordDetected) {
        if ($ShellMode -eq "egui") {
            throw ("no recording appeared in {0} within {1} s; the global hotkey may be taken by another program" -f
                $outDir, $StartTimeoutSec)
        }
        $tail = @(Get-LogTail $script:QtStdErr 'hotkey|record|error' 3)
        $detail = if ($tail.Count -gt 0) { " Qt log: " + ($tail -join " | ") } else { "" }
        throw ("no recording appeared in {0} within {1} s; the global hotkey was not registered (another program may hold {2}), or the shell is not recording - confirm the Qt Settings > Hotkeys list shows {2} and that record.folder is {0}.{3}" -f
            $script:QtRecordDir, $StartTimeoutSec, $Hotkey, $detail)
    }
    Add-Report ("recording: {0}" -f $script:ActualRecording.FullName)
    Write-Step ("recording for {0} min (file detected at {1:HH:mm:ss})" -f $Minutes, $recordingStart)
    # Host-quiet series covers exactly the recorded window: sample zero now, then
    # every 3 s from the countdown loop, and one last sample before the stop key.
    Start-GpuSeries
    if ($script:DeviceLossActive) {
        $script:SegmentFolder = $outDir
        $script:SegmentStem = [System.IO.Path]::GetFileNameWithoutExtension($script:ActualRecording.FullName)
        $script:SegmentExt = $ext
        $script:LogOffsetAtRecordingStart = if (Test-Path -LiteralPath $logPath) {
            [long](Get-Item -LiteralPath $logPath).Length
        } else { [long]0 }
        Add-Report ("segments:  stem '{0}' (base, then (recovered), (recovered 2), ...)" -f $script:SegmentStem)
    }

    # Count down in short steps so Ctrl+C and an unexpected app exit are noticed.
    # Device-loss runs also poll once a second to hash a segment as soon as it is
    # retired (a later loss must not be able to change those bytes). The 3 s slice
    # is the host-quiet sampling cadence (2-5 s allowed); device-loss keeps 1 s
    # slices and samples when the next 3 s boundary is due.
    $duration = [TimeSpan]::FromMinutes($Minutes)
    $remaining = $duration
    while ($remaining.TotalSeconds -gt 0) {
        $slice = if ($script:DeviceLossActive) {
            [Math]::Min(1.0, $remaining.TotalSeconds)
        } else {
            [Math]::Min(3.0, $remaining.TotalSeconds)
        }
        Start-Sleep -Seconds $slice
        $remaining = $remaining.Subtract([TimeSpan]::FromSeconds($slice))
        if ($script:DeviceLossActive) { Update-DeviceLossHashes }
        if ($script:GpuSamplerActive -and
            $script:GpuSampleWatch.Elapsed.TotalSeconds -ge $script:GpuNextSampleAt) {
            Add-GpuSample
        }
        $script:AppProcess.Refresh()
        if ($script:AppProcess.HasExited) {
            throw ("Ferrous exited while recording (code {0}); see {1}" -f
                $script:AppProcess.ExitCode, $logPath)
        }
    }

    # Cover the tail up to the stop hotkey, then stop querying during finalise.
    Add-GpuSample
    $script:GpuSamplerActive = $false
    Write-Step ("sending {0} to stop recording" -f $HotkeySpec.Chord)
    $ok = [FerrousSoakNative]::SendHotkey($HotkeySpec.Vk, $HotkeySpec.Ctrl, $HotkeySpec.Alt, $HotkeySpec.Shift)
    $recordingStop = Get-Date

    # Finalising can take a few seconds. Usually the stop hotkey finalises it;
    # closing the app is the fallback if that did not happen.
    if ($script:DeviceLossActive) {
        $final = Wait-SegmentFinalized $outDir $script:SegmentStem $ext 30
        if (-not $final -or $final.Length -eq 0) {
            Stop-OwnApp
            $final = Wait-SegmentFinalized $outDir $script:SegmentStem $ext 30
        }
    } elseif ($ShellMode -eq "egui") {
        $final = Wait-RecordingFinalized $outDir $safeStem $ext 30
        if (-not $final -or $final.Length -eq 0) {
            Stop-OwnApp
            $final = Wait-RecordingFinalized $outDir $safeStem $ext 30
        }
    } else {
        $final = Wait-FileStable $script:ActualRecording.FullName 30
        if (-not $final -or $final.Length -eq 0) {
            Stop-OwnApp
            $final = Wait-FileStable $script:ActualRecording.FullName 30
        }
    }
    if ($final) { $script:ActualRecording = $final }
    if ($script:DeviceLossActive) { Update-DeviceLossHashes -Final }

    if ($script:ActualRecording -and $script:ActualRecording.Length -eq 0) {
        throw ("the recording file stayed at 0 bytes; the encoder or muxer produced no data (see {0})" -f $logPath)
    }

    Stop-OwnApp
} catch {
    Add-Report ""
    Add-Report ("ERROR: {0}" -f $_.Exception.Message)
    if ($_.Exception.Message -like "no recording appeared*" -or
        $_.Exception.Message -like "*stayed at 0 bytes*") {
        $script:Status = 5
    } else {
        $script:Status = 1
    }
    $script:KeepArtifacts = $true
} finally {
    Stop-OwnApp
    $stopwatch.Stop()
}

if ($script:Status -ne 0) {
    Add-Report ""
    Add-Report "The app was stopped. The isolated config and any partial recording were kept for inspection."
    Add-Report ("Config: {0}" -f $WorkDir)
    if ($script:ActualRecording) { Add-Report ("Recording: {0}" -f $script:ActualRecording.FullName) }
    $script:Report | Set-Content -LiteralPath ($Output + ".report.txt") -Encoding utf8
    exit $script:Status
}

if (-not $script:ActualRecording -or -not (Test-Path -LiteralPath $script:ActualRecording.FullName)) {
    Add-Report ""
    Add-Report "ERROR: recording file is missing after stop"
    $script:Report | Set-Content -LiteralPath ($Output + ".report.txt") -Encoding utf8
    exit 5
}

# The encoder can keep the file at 0 bytes until it finalises, so a 0-byte file
# after stop means nothing was ever written (or the muxer failed).
$finalItem = Get-Item -LiteralPath $script:ActualRecording.FullName
if ($finalItem.Length -le 0) {
    Add-Report ""
    Add-Report ("ERROR: the recording file stayed at 0 bytes: {0}" -f $finalItem.FullName)
    Add-Report ("The encoder or muxer produced no data. Check {0} for encoder/output errors." -f $logPath)
    $script:Report | Set-Content -LiteralPath ($Output + ".report.txt") -Encoding utf8
    exit 5
}

# Device-loss runs have a different shape: several segments, a wall-clock sum
# budget, hashes captured as each segment was retired, and the hook/recovery
# lines in the debug stderr log. This exits with its own report and status.
if ($script:DeviceLossActive) {
    Invoke-DeviceLossVerification
}

# The Qt shell writes the engine's default container (MKV), not -Output's
# extension. Follow the real file rather than mislabeling it.
if ($ShellMode -eq "qt" -and $finalItem.Extension) {
    $actualExt = $finalItem.Extension.TrimStart('.').ToLowerInvariant()
    if ($actualExt -ne $ext) {
        $adjusted = [System.IO.Path]::ChangeExtension($Output, $actualExt)
        Add-Report ("note: the Qt shell wrote a .{0} recording (engine default), so the output is {1}" -f $actualExt, $adjusted)
        $Output = $adjusted
        $ext = $actualExt
    }
}

# Move to the requested name if recording_path chose a suffixed name (egui) or
# the Qt shell recorded into its own folder/name.
if ($script:ActualRecording.FullName -ne $Output) {
    if ((Test-Path -LiteralPath $Output) -and -not $Force) {
        Add-Report ""
        Add-Report ("ERROR: output already exists: {0} (pass -Force to overwrite)" -f $Output)
        $script:Report | Set-Content -LiteralPath ($Output + ".report.txt") -Encoding utf8
        exit 1
    }
    Move-Item -LiteralPath $script:ActualRecording.FullName -Destination $Output -Force
    $script:ActualRecording = Get-Item -LiteralPath $Output
}

$measuredSeconds = 0.0
if ($recordingStart -and $recordingStop) {
    $measuredSeconds = ($recordingStop - $recordingStart).TotalSeconds
}
if ($measuredSeconds -le 0) { $measuredSeconds = $Minutes * 60.0 }

# ---------------------------------------------------------------------------
# ffprobe report.
# ---------------------------------------------------------------------------
Write-Step "probing the recording"
$probe = $null
try {
    $probe = Get-ProbeReport $Output
} catch {
    Add-Report ""
    Add-Report ("ERROR: {0}" -f $_.Exception.Message)
    $script:Report | Set-Content -LiteralPath ($Output + ".report.txt") -Encoding utf8
    exit 6
}

$fileInfo = Get-Item -LiteralPath $Output
$expectedFrames = $probe.VideoExpected
if ($null -eq $expectedFrames -and $probe.VideoDuration -and $probe.VideoFps) {
    $expectedFrames = [int64][Math]::Round($probe.VideoDuration * $probe.VideoFps)
}
$missingPct = 0.0
if ($null -ne $probe.MissingFrames -and $expectedFrames -and $expectedFrames -gt 0) {
    $missingPct = 100.0 * [double]$probe.MissingFrames / [double]$expectedFrames
}
# The discontinuity threshold in time: 1.5 frame intervals at the measured rate.
$frameStepSec = $null
$gapLimitSec = $null
if ($probe.VideoFps -and $probe.VideoFps -gt 0) {
    $frameStepSec = 1.0 / [double]$probe.VideoFps
    $gapLimitSec = $frameStepSec * 1.5
}

function Fmt-Sec($Value) {
    if ($null -eq $Value) { return "n/a" }
    return ("{0:F3} s" -f [double]$Value)
}
function Fmt-Num($Value, [string]$Format) {
    if ($null -eq $Value) { return "n/a" }
    return ($Format -f [double]$Value)
}
# "60/1 (60.000 fps)" for a rate ffprobe reported as a rational.
function Fmt-Rate([string]$Raw, $Value) {
    if (-not $Raw -or $Raw -eq "N/A") { return "n/a" }
    if ($null -eq $Value) { return $Raw }
    return ("{0} ({1:F3} fps)" -f $Raw, [double]$Value)
}
function Fmt-Pct($Value) {
    if ($null -eq $Value) { return "n/a" }
    return ("{0:F1}%" -f [double]$Value)
}
# What ffprobe says the encoder was. Never inferred from the requested settings:
# a fresh Qt profile auto-selects the encoder, so a settings string is not evidence.
function Format-EncoderEvidence($Probe) {
    $parts = [System.Collections.Generic.List[string]]::new()
    if ($Probe.VideoEncoderTag) { $parts.Add(("stream tags.encoder '{0}'" -f $Probe.VideoEncoderTag)) }
    if ($Probe.FormatEncoder) { $parts.Add(("format tags.encoder '{0}'" -f $Probe.FormatEncoder)) }
    if ($Probe.VideoCodecTag -and $Probe.VideoCodecTag -ne "[0][0][0][0]") {
        $parts.Add(("codec_tag_string '{0}'" -f $Probe.VideoCodecTag))
    }
    if ($parts.Count -eq 0) {
        return "unknown (ffprobe exposed no encoder tag; the requested encoder is NOT evidence)"
    }
    return ($parts -join "; ")
}

$videoCodecText = if ($probe.VideoCodec) {
    if ($probe.VideoProfile) { "{0} (profile {1})" -f $probe.VideoCodec, $probe.VideoProfile } else { $probe.VideoCodec }
} else { "no video stream" }
$videoSizeText = if ($null -ne $probe.VideoWidth -and $null -ne $probe.VideoHeight) {
    "{0}x{1}" -f $probe.VideoWidth, $probe.VideoHeight
} else { "size n/a" }
$videoStreamLine = ("{0}, {1}, r_frame_rate {2}, avg_frame_rate {3}, duration {4} ({5})" -f
    $videoCodecText, $videoSizeText,
    (Fmt-Rate $probe.VideoRFrameRate $probe.VideoRFps),
    (Fmt-Rate $probe.VideoAvgFrameRate $probe.VideoAvgFps),
    (Fmt-Sec $probe.VideoDuration),
    $(if ($probe.VideoDurationBasis) { $probe.VideoDurationBasis } else { "duration basis n/a" }))
$audioStreamLine = if ($probe.AudioCodec) {
    ("{0}, {1}, {2}, duration {3} ({4})" -f $probe.AudioCodec,
        $(if ($null -ne $probe.AudioSampleRate) { "{0} Hz" -f $probe.AudioSampleRate } else { "sample rate n/a" }),
        $(if ($null -ne $probe.AudioChannels) { "{0} ch" -f $probe.AudioChannels } else { "channels n/a" }),
        (Fmt-Sec $probe.AudioDuration),
        $(if ($probe.AudioDurationBasis) { $probe.AudioDurationBasis } else { "duration basis n/a" }))
} else { "none (the file has no audio stream)" }
$expectedLine = if ($null -ne $expectedFrames -and $probe.VideoFps -and $probe.VideoDuration) {
    "{0} = {1} (video duration, {2}) x {3} fps ({4})" -f
        $expectedFrames, (Fmt-Sec $probe.VideoDuration),
        $(if ($probe.VideoDurationBasis) { $probe.VideoDurationBasis } else { "basis n/a" }),
        (Fmt-Num $probe.VideoFps "{0:F3}"),
        $(if ($probe.VideoFpsSource) { $probe.VideoFpsSource } else { "measured" })
} else {
    "n/a (no measured video duration x average frame rate)"
}

Add-Report ""
Add-Report "--- ffprobe (measured) ---"
Add-Report ("file:                  {0}" -f $Output)
Add-Report ("size:                  {0:N0} bytes ({1:N2} MiB)" -f $fileInfo.Length, ($fileInfo.Length / 1MB))
Add-Report ("container duration:    {0}" -f (Fmt-Sec $probe.ContainerDuration))
Add-Report ("video stream:          {0}" -f $videoStreamLine)
Add-Report ("video encoder:         {0}" -f (Format-EncoderEvidence $probe))
Add-Report ("audio stream:          {0}" -f $audioStreamLine)
Add-Report ("media start:           video {0}, audio {1}" -f (Fmt-Sec $probe.VideoStart), (Fmt-Sec $probe.AudioStart))
Add-Report ("last PTS:              video {0}, audio {1}" -f (Fmt-Sec $probe.VideoLastPts), (Fmt-Sec $probe.AudioLastPts))
Add-Report ("video frames:          {0} (packets with a PTS)" -f
    $(if ($null -ne $probe.VideoFrames) { $probe.VideoFrames } else { "n/a" }))
Add-Report ("expected frames:       {0}" -f $expectedLine)
Add-Report ("frame-count shortfall: {0} ({1:F3}% of expected; gate {2:F3}%) - measured packets vs average rate x duration" -f
    $(if ($null -ne $probe.MissingFrames) { $probe.MissingFrames } else { "n/a" }), $missingPct, $MaxMissingPct)
Add-Report ("PTS gaps > 1.5 frame:   {0} (largest {1}; the gaps represent {2} frame slots)" -f
    $(if ($null -ne $probe.GapCount) { $probe.GapCount } else { "n/a" }),
    (Fmt-Sec $probe.MaxGap),
    $(if ($null -ne $probe.GapFrames) { $probe.GapFrames } else { "n/a" }))
Add-Report ("A/V duration delta:    {0} (video {1} - audio {2})" -f
    (Fmt-Sec $probe.AvDelta), (Fmt-Sec $probe.VideoDuration), (Fmt-Sec $probe.AudioDuration))
Add-Report ("A/V start offset:      {0} (audio - video)" -f (Fmt-Sec $probe.StartDelta))
Add-Report ("measured wall clock:   {0}" -f (Fmt-Sec $measuredSeconds))

# ---------------------------------------------------------------------------
# Verdict: three separate checks, each printed with its basis and threshold.
#   (a) stream duration mismatch (video vs audio) - the A/V gate
#   (b) timestamp discontinuity (PTS gaps) - reported, gated only by -FailOnGaps
#   (c) frame-count shortfall (measured vs avg_fps x duration) - the drop metric
# ---------------------------------------------------------------------------
$failures = [System.Collections.Generic.List[string]]::new()
$warnings = [System.Collections.Generic.List[string]]::new()
$gateLines = [System.Collections.Generic.List[string]]::new()

$primaryDuration = $probe.VideoDuration
if ($null -eq $primaryDuration) { $primaryDuration = $probe.ContainerDuration }
$shortBy = $null
if ($null -ne $primaryDuration) {
    $shortBy = $measuredSeconds - $primaryDuration
    if ($shortBy -gt $DurationToleranceSec) {
        $failures.Add(("[window] recording is {0:F1} s short of the {1:F1} s measurement window (tolerance {2:F1} s)" -f
            $shortBy, $measuredSeconds, $DurationToleranceSec))
    }
}
if ($null -ne $probe.ContainerDuration -and $null -ne $probe.VideoDuration) {
    $muxGap = [Math]::Abs($probe.ContainerDuration - $probe.VideoDuration)
    if ($muxGap -gt [Math]::Max($DurationToleranceSec, 2.0)) {
        $warnings.Add(("container duration differs from video by {0:F1} s" -f $muxGap))
    }
}

# (a) A/V gate: the two streams must last about the same time.
if ($null -eq $probe.AudioDuration) {
    if (-not $AllowVideoOnly) {
        $failures.Add("no audio stream/duration; pass -AllowVideoOnly to accept a video-only file (basis: ffprobe found no audio stream)")
    }
    $gateLines.Add(("A/V gate (limit {0:F3} s):        n/a   no audio stream" -f $AvDeltaSec))
} elseif ($null -ne $probe.AvDelta) {
    $avPass = [Math]::Abs([double]$probe.AvDelta) -le $AvDeltaSec
    $avDetail = ("delta {0:F3} s = video {1} ({2}) - audio {3} ({4})" -f
        [Math]::Abs([double]$probe.AvDelta), (Fmt-Sec $probe.VideoDuration),
        $(if ($probe.VideoDurationBasis) { $probe.VideoDurationBasis } else { "basis n/a" }),
        (Fmt-Sec $probe.AudioDuration),
        $(if ($probe.AudioDurationBasis) { $probe.AudioDurationBasis } else { "basis n/a" }))
    $gateLines.Add(("A/V gate (limit {0:F3} s):        {1}  {2}" -f
        $AvDeltaSec, $(if ($avPass) { "PASS" } else { "FAIL" }), $avDetail))
    if (-not $avPass) {
        $failures.Add(("[A/V gate] stream duration mismatch: {0}; the limit is {1:F3} s" -f $avDetail, $AvDeltaSec))
    }
}

# (b) Timestamp discontinuity: gaps are holes in the timeline, not dropped encoder
# frames (the app repeats a frame across a hole). Reported always, gated optionally.
$gapFrames = if ($null -ne $probe.GapFrames) { [int64]$probe.GapFrames } else { 0 }
if ($null -eq $probe.GapCount) {
    $gapSummary = "n/a (no packet PTS)"
} elseif ($probe.GapCount -eq 0) {
    $gapSummary = "none"
} else {
    $gapSummary = ("{0} gap(s) > {1:F1} ms (1.5 x {2:F1} ms frame), largest {3}, representing {4} frame slots" -f
        $probe.GapCount, ($gapLimitSec * 1000.0), ($frameStepSec * 1000.0), (Fmt-Sec $probe.MaxGap), $gapFrames)
}
$gateLines.Add(("timestamp discontinuity:          {0}{1}" -f $gapSummary,
    $(if ($FailOnGaps) { " [gated by -FailOnGaps]" } else { " [report only; -FailOnGaps gates it]" })))
if ($FailOnGaps -and $probe.GapCount -and $probe.GapCount -gt 0) {
    $failures.Add(("[timestamp discontinuity] {0} PTS gap(s) exceed 1.5 frame ({1:F1} ms at {2:F3} fps); largest {3}; the gaps represent {4} frame slots" -f
        $probe.GapCount, ($gapLimitSec * 1000.0), [double]$probe.VideoFps, (Fmt-Sec $probe.MaxGap), $gapFrames))
}

# (c) Frame-count shortfall: the drop metric.
$frameState = "n/a"
if ($null -eq $probe.MissingFrames -or $null -eq $expectedFrames) {
    $frameState = "n/a"
} elseif ($MaxMissingPct -le 0) {
    $frameState = "off"
} elseif ($missingPct -gt $MaxMissingPct) {
    $frameState = "FAIL"
} else {
    $frameState = "PASS"
}
$frameBasis = ("shortfall {0} of {1} expected = {2:F3}% (measured {3} packets; expected = {4} x {5} fps)" -f
    $(if ($null -ne $probe.MissingFrames) { $probe.MissingFrames } else { "n/a" }),
    $(if ($null -ne $expectedFrames) { $expectedFrames } else { "n/a" }),
    $missingPct,
    $(if ($null -ne $probe.VideoFrames) { $probe.VideoFrames } else { "n/a" }),
    (Fmt-Sec $probe.VideoDuration),
    (Fmt-Num $probe.VideoFps "{0:F3}"))
$gateLines.Add(("frame-count gate (limit {0:F3}%): {1}  {2}" -f $MaxMissingPct, $frameState, $frameBasis))
if ($frameState -eq "FAIL") {
    $failures.Add(("[frame-count gate] {0}; the budget is {1:F3}%" -f $frameBasis, $MaxMissingPct))
}

if ($null -ne $shortBy -and $shortBy -gt 0 -and $shortBy -le $DurationToleranceSec) {
    $warnings.Add(("recording ended {0:F2} s before the wall clock (within tolerance)" -f $shortBy))
}

Add-Report ""
Add-Report "--- host GPU (nvidia-smi) ---"
Add-Report ("device:               {0}" -f $script:GpuIdentity)
Add-Report "rule:                 >60% 3D utilisation for >60 s invalidates the run (the app's own encode is not counted); a legitimately heavy scene can trip it, so re-run on a quiet host"
$gpuSummary = Get-GpuSeriesSummary
if (-not $gpuSummary.Available) {
    Add-Report "series:               n/a (nvidia-smi unavailable)"
    Add-Report "host quiet:           unavailable (the host-quiet guard is off; the media gates stand alone and the run is not failed for it)"
} else {
    $gpuCsvPath = $null
    if ($script:GpuCsvWork -and (Test-Path -LiteralPath $script:GpuCsvWork)) {
        $gpuCsvPath = $Output + ".gpu.csv"
        try {
            Copy-Item -LiteralPath $script:GpuCsvWork -Destination $gpuCsvPath -Force
        } catch {
            $gpuCsvPath = $null
            $warnings.Add(("could not write the GPU series next to the recording: {0}" -f $_.Exception.Message))
        }
    }
    Add-Report ("series:               {0}" -f $(if ($gpuCsvPath) { $gpuCsvPath } else { "not written" }))
    Add-Report ("sampling:             {0:F0} s, nvidia-smi utilization.gpu,memory.used,utilization.encoder" -f $script:GpuSampleIntervalSec)
    Add-Report ("samples:              {0} ({1} usable, {2} failed)" -f $gpuSummary.Samples, $gpuSummary.Valid, $gpuSummary.Missed)
    if ($gpuSummary.Valid -eq 0) {
        # nvidia-smi exists but never answered: unknown is not "quiet".
        Add-Report "host quiet:           unavailable (nvidia-smi produced no usable sample; the guard is off and the run is not failed for it)"
    } else {
        Add-Report ("gpu utilisation:      mean {0}, max {1}, samples > {2:F0}%: {3}, longest continuous > {2:F0}%: {4:F1} s" -f
            (Fmt-Pct $gpuSummary.Mean), (Fmt-Pct $gpuSummary.Max), $script:GpuBusyPct,
            $gpuSummary.OverCount, $gpuSummary.Longest)
        Add-Report ("encoder utilisation:  max {0} (context only; the app's own encode raises this, so it never gates)" -f
            (Fmt-Pct $gpuSummary.EncoderMax))
        if ($gpuSummary.InvalidHost) {
            Add-Report ("host quiet:           NO - {0:F1} s above {1:F0}% exceeds the {2:F0} s sustained limit" -f
                $gpuSummary.Longest, $script:GpuBusyPct, $script:GpuBusyLimitSec)
        } else {
            Add-Report ("host quiet:           yes - longest stretch above {0:F0}% is {1:F1} s (limit {2:F0} s)" -f
                $script:GpuBusyPct, $gpuSummary.Longest, $script:GpuBusyLimitSec)
        }
    }
}
Add-Report ""
Add-Report "--- checks ---"
foreach ($line in $gateLines) { Add-Report $line }
Add-Report ""
foreach ($w in $warnings) { Add-Report ("WARN: {0}" -f $w) }

if ($gpuSummary.InvalidHost) {
    # The host was busy: neither PASS nor FAIL. The media numbers above stay as
    # evidence, but they cannot attribute anything to the recording pipeline.
    Add-Report "RESULT: INVALID"
    Add-Report "reason: host GPU busy: the recording was captured while another application used the GPU"
    Add-Report ("note: the host held the GPU above {0:F0}% for {1:F1} s (limit {2:F0} s); the app's own encode cannot explain a sustained 3D load, so the media numbers are listed but are not a valid gate" -f
        $script:GpuBusyPct, $gpuSummary.Longest, $script:GpuBusyLimitSec)
    if ($failures.Count -gt 0) {
        foreach ($f in $failures) { Add-Report ("note: media check would have failed: {0}" -f $f) }
    } else {
        Add-Report "note: the media checks would have passed, but that result is not usable from this run"
    }
    Add-Report "note: a legitimately heavy scene can also hold the GPU above 60% for over 60 s; re-run on a quiet host for a valid gate"
    $script:Status = 6
} elseif ($failures.Count -eq 0) {
    Add-Report "RESULT: PASS"
    $script:Status = 0
} else {
    Add-Report "RESULT: FAIL"
    foreach ($f in $failures) { Add-Report ("reason: {0}" -f $f) }
    $first = $failures[0]
    if ($first -match 'no audio stream') { $script:Status = 5 }
    elseif ($first -match '^\[timestamp discontinuity\]') { $script:Status = 4 }
    elseif ($first -match '^\[A/V gate\]|^\[frame-count gate\]') { $script:Status = 3 }
    else { $script:Status = 2 }
}
Add-Report ""
Add-Report ("elapsed: {0:F1} s" -f $stopwatch.Elapsed.TotalSeconds)
Add-Report ("recording: {0}" -f $Output)
Add-Report ("config:    {0}" -f $WorkDir)

$reportPath = $Output + ".report.txt"
$script:Report | Set-Content -LiteralPath $reportPath -Encoding utf8
Write-Host ("Report:    {0}" -f $reportPath)

# Clean up only on success unless -Keep. The recording and its report stay.
if (-not $script:KeepArtifacts -and $script:Status -eq 0) {
    $outputInsideWork = (Get-FullPath $Output).StartsWith(
        (Get-FullPath $WorkDir) + [System.IO.Path]::DirectorySeparatorChar,
        [System.StringComparison]::OrdinalIgnoreCase)
    if ($outputInsideWork) {
        Write-Warning "recording is inside the work directory; keeping $WorkDir"
    } elseif (Test-InTemp $WorkDir) {
        Remove-Item -LiteralPath $WorkDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

exit $script:Status
