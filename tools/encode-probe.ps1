# Ferrous Studio — encode probe: E1/E3 acceptance on real hardware.
#
# One short zero-copy NVENC *recording* through the real Qt shell, then the file, the muxer's report
# and the encoder's own counters are compared. This is the hardware proof the audit owes:
#   docs/wip/perf/AUDIT-ENCODE-OUTPUT.md  §E1 (packet timestamps), §E3 (the tail on stop), §E2 (4K
#   canvas), §5 (dropped work).
#
# What it asserts, and why each threshold is what it is:
#
#   E1  the file's FIRST VIDEO PACKET pts is 0, the first audio packet pts is within one AAC frame
#       of 0, and the two start within one AAC frame of each other.
#       Thresholds: video exact 0 (1e-6 s of ffprobe rounding); audio and the A/V offset one AAC
#       frame (1024/48000 s = 21.33 ms), because the AAC encoder's priming shows up as a negative
#       first packet on EVERY container the engine writes — measured on four real zero-copy
#       recordings: video 0.000000, audio -0.021000 in Matroska.
#       IMPORTANT, measured on hardware: the shipped bundled FFmpeg subtracts each input's own
#       `start_time`, so a video elementary stream that starts at 0.5 s still lands at 0.000000 in
#       the file. Both the pre-fix and the post-fix build therefore pass these gates; they are the
#       container-level acceptance the audit asks for, not the discriminator for the ES-mux offset.
#       The discriminator is the unit test in `crates/ferrous-output/src/es_mux.rs`, which asserts the
#       PES timestamps themselves. This probe prints the raw numbers so a muxer/flag change that
#       stops re-basing is caught here.
#
#   E3  the END of the stream: the encoder's own `frames encoded` at teardown minus the muxer's
#       `frames` in the stop report must be 0, and the muxer's count minus the file's packet count
#       must be 0. Threshold: 0, exactly. Before the fix the encoder count was `pool - 1` (12 for
#       the record profile: look-ahead 8 + 3 B-frames) higher than the file, i.e. the tail was lost.
#       A positive gap must explain itself: this probe prints the encoder warnings that name the
#       cause ("did not finish its flush", "picture(s) left uncollected").
#
#   E3b the file's timeline: video (last packet pts - first) within 5 % of the requested duration
#       (soak-app's MaxRecordDurationDeviationPct, measured against the VIDEO timeline, which is the
#       S2 finding), and the engine's own stop-report drift within 150 ms (soak-app's
#       MaxRecordDriftMs: one 60 fps frame plus a couple of AAC frames of slack).
#
#   E2  the 4K row, through render_bench's own `encode4k` scene (never reimplemented here): compose
#       3840x2160 with an in-process encoder is the PRE-E2 state; 1920x1080 is POST-E2. Either passes
#       and is recorded, so the before/after is captured; anything else fails. `sessions` must be 1,
#       `slot copies/frame` must be 1.000 (one per conversion group), and the VRAM split is recorded
#       (3 x 3840x2160 BGRA slots = 94.95 MiB = 99.6 MB at 4K; 23.73 MiB = 24.9 MB once E2 composes
#       at 1080p). The numbers are asserted against those two documented values within 10 %.
#
#   drops  `audio_drops` in the stop report must be 0; `packets_dropped` (E4) is FAIL when present
#       and non-zero, UNMEASURED while the field does not exist yet.
#
# Safety:
#   - refuses to run while another `ferrous_qt` or `ferrous` is live (single-instance lock), exit 3;
#   - owns the app's lifetime (graceful close, then force), and an app that survives is a FAIL;
#   - snapshots `ffmpeg.exe` before launch and kills + fails any NEW ffmpeg whose command line names
#     this run's recording folder (an orphan muxer holds the file open);
#   - never touches %APPDATA%: a throwaway profile/config store under OutDir seeds the run;
#   - `-DryRun` prints the plan, the gate table and the resolved tools, validates them, and launches
#     nothing.
#
# Output:
#   <OutDir>\encode.json    ferrous.encode-probe v1: gates, file facts, report facts, 4K row, tools
#   <OutDir>\encode.md      the human summary (same table + the ffprobe commands to re-run by hand)
#   <OutDir>\seed-settings.json, seed-collection.json
#   <OutDir>\recordings\    the recording (deleted on a passing run unless -Keep)
#   <OutDir>\engine\        the engine log (deleted on a passing run unless -Keep)
#   <OutDir>\bench\         render_bench stdout/stderr and its --json
#
# Usage:
#   pwsh -NoProfile -File tools/encode-probe.ps1 -DryRun
#   pwsh -NoProfile -File tools/encode-probe.ps1 -Keep
#   pwsh -NoProfile -File tools/encode-probe.ps1 -Seconds 30 -Encoder h264_nvenc -Keep
#   pwsh -NoProfile -File tools/encode-probe.ps1 -Skip4k -OutDir D:\perf\enc
#
# Exit codes:
#   0  PASS
#   1  setup/launch failure (missing exe/ffprobe, seed rejected, no window, app died at startup)
#   2  lifecycle failure (app survived the close, needed a kill, or left an ffmpeg child behind)
#   3  refused (another ferrous_qt/ferrous is live, or a bad OutDir)
#   4  E1 (packet timestamps)
#   5  E3 (the tail: encoder vs muxer vs file, or the timeline gates)
#   6  dropped work (audio chunks / encoded packets)
#   7  the 4K row (compose/sessions/copies/VRAM outside what E2 predicts)
#   8  internal harness/report failure

#Requires -Version 7.0

[CmdletBinding()]
param(
    # The Qt shell. Relative paths resolve against the repo root.
    [string]$Exe = "target\release\ferrous.exe",

    # The built bench (cargo example). Empty or missing = `cargo run --release -p ferrous-engine
    # --example render_bench -- ...` is used instead. `-Skip4k` skips the row entirely.
    [string]$BenchExe = "target\release\examples\render_bench.exe",

    # Recording length. Long enough to cover several GOPs and the encoder's look-ahead.
    [ValidateRange(3, 300)][int]$Seconds = 20,

    # The encoder the recording must use. Only the NVENC family reaches the in-process path
    # (`zero_copy_config`), which is the whole point of this probe.
    [ValidateSet("h264_nvenc", "hevc_nvenc", "av1_nvenc")][string]$Encoder = "hevc_nvenc",

    # Container. MKV is the shipping default; FLV exists so the AAC-frame tolerance in the E1 gate can
    # be exercised (the FLV muxer aligns video to one AAC frame).
    [ValidateSet("Mkv", "Mp4", "Flv")][string]$Format = "Mkv",

    # Artifact folder. Empty = a fresh %TEMP%\ferrous-enc-probe-<stamp>.
    [string]$OutDir = "",

    # Keep the recording, the engine log and the bench logs after a passing run. A failing run always
    # keeps them.
    [switch]$Keep,

    # Print the plan, resolve and validate the tools, check the single-instance lock, launch nothing.
    [switch]$DryRun,

    # Fill the report with synthetic facts and write encode.json/encode.md, then exit. Proves the
    # report writer (all three table sections) without an app, a GPU or ffprobe.
    [switch]$SelfTest,

    # Skip the 4K row (a machine with no NVENC, or when only the file/timestamp gates matter).
    [switch]$Skip4k,

    # render_bench measurement seconds for the 4K row.
    [ValidateRange(3, 60)][int]$BenchSeconds = 10,

    # Startup waits.
    [ValidateRange(10, 900)][int]$StartupTimeoutSec = 120,
    [ValidateRange(0, 120)][int]$WarmupSeconds = 6,

    # How long to keep the app alive after the stop so the render thread can log the session's
    # teardown counters (`GPU encoder session ... stopped (N frames, ...)`) — E3's encoder-side number.
    [ValidateRange(1, 60)][int]$SettleAfterStopSec = 5,

    # Accept a video-only recording (a machine with no audio endpoints). The E1 audio gate then
    # reports UNMEASURED instead of failing.
    [switch]$AllowNoAudio,

    # Optional tools. Empty = search PATH and beside the exe.
    [string]$Ffprobe = "",
    [string]$Ffmpeg = "",

    # render_bench writes its own scratch files; keep them on a failing run for evidence.
    [switch]$KeepBenchFiles
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$Stamp = Get-Date -Format "yyyyMMdd-HHmmss"

$script:Checks = [System.Collections.Generic.List[object]]::new()
$script:Notes = [System.Collections.Generic.List[string]]::new()
$script:Commands = [System.Collections.Generic.List[string]]::new()
$script:Fail = 0
$script:Fatal = ""
$script:App = $null
$script:AppId = 0
$script:AppWindow = [IntPtr]::Zero
$script:ClosedByScript = $false
$script:ExitForced = $false
$script:AppExitCode = $null
$script:Ffprobe = $null
$script:Ffmpeg = $null
$script:FfmpegBefore = @()
$script:Numbers = [ordered]@{
    requestedSeconds = 0
    windowSeconds    = 0
    recordStartWall = 0
    recordStopWall = 0
    wallSeconds      = 0
    startupSeconds   = 0
}
$script:File = [ordered]@{}
$script:Report = [ordered]@{}
$script:Bench = $null

# --- Thresholds, each derived from the audit (see the header) ---------------

# E1: the video's first packet at exactly 0; the audio's within one AAC frame of 0; the two within
# one AAC frame of each other. The AAC priming makes the first audio packet -0.021 s on every
# container the engine writes (measured), and the FLV muxer adds the same one-frame alignment.
$E1VideoToleranceSec = 0.000001
$E1AudioToleranceSec = 1024.0 / 48000.0
# E3: exact. Any gap between what the encoder produced and what reached the file is the bug.
$E3GapFrames = 0
# E3b: soak-app's gates, applied to the video timeline (the S2 finding).
$MaxDurationDeviationPct = 5.0
$MaxDriftMs = 150.0
# E2: the two documented VRAM splits (3 canvas slots + the NV12 ring), in MiB, and 10 % of slack.
$Expected4kEncoderMiB = 3.0 * 3840 * 2160 * 4 / 1MB          # 94.95 MiB = 99.6 MB
$Expected1080EncoderMiB = 3.0 * 1920 * 1080 * 4 / 1MB         # 23.73 MiB = 24.9 MB
$VramTolerancePct = 10.0

# --- Small helpers ---------------------------------------------------------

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
    if (-not $Path) { return "" }
    if ([System.IO.Path]::IsPathRooted($Path)) { return [System.IO.Path]::GetFullPath($Path) }
    if (-not $Base) { $Base = (Get-Location).Path }
    return [System.IO.Path]::GetFullPath((Join-Path $Base $Path))
}

function Quote-Arg([string]$Value) {
    if ($Value -match '[\s"]') { return '"' + ($Value -replace '"', '\"') + '"' }
    return $Value
}

function Round-Num($Value, [int]$Digits = 3) {
    if ($null -eq $Value) { return $null }
    return [Math]::Round([double]$Value, $Digits)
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
    Write-Host ("{0,-11} {1,-40} {2}" -f $Status, $Name, $Detail)
    if ($Status -eq "FAIL" -and $script:Fail -eq 0 -and $Code -gt 0) { $script:Fail = $Code }
}

function Unmeasured([string]$Name, [string]$Detail) {
    Add-Check $Name "UNMEASURED" "n/a" "n/a" $Detail 0
}

function Find-Tool([string]$Name, [string]$Explicit, [string]$ExeDir, [switch]$PreferBeside) {
    if ($Explicit) {
        $full = Get-FullPath $Explicit $RepoRoot
        if (Test-Path -LiteralPath $full -PathType Leaf) { return $full }
        return $null
    }
    # The shipping engine resolves FFmpeg as: configured path, then beside our exe, then PATH. The
    # probe seeds `ffmpeg_path`, so it must resolve the same way — otherwise it measures a muxer the
    # product does not ship (and the E1 re-basing behaviour is the muxer's, not ours).
    if ($PreferBeside -and $ExeDir) {
        $beside = Join-Path $ExeDir $Name
        if (Test-Path -LiteralPath $beside -PathType Leaf) { return $beside }
    }
    $where = Get-Command $Name -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($where) { return $where.Source }
    if ($ExeDir) {
        $beside = Join-Path $ExeDir $Name
        if (Test-Path -LiteralPath $beside -PathType Leaf) { return $beside }
    }
    return $null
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
        $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            $length = $stream.Length
            if ($Offset -gt $length) { $Offset = 0 }
            $null = $stream.Seek($Offset, [System.IO.SeekOrigin]::Begin)
            $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::UTF8)
            $text = $reader.ReadToEnd()
            return [pscustomobject]@{ Text = $text; Offset = $length }
        } finally { $stream.Dispose() }
    } catch {
        return [pscustomobject]@{ Text = ""; Offset = $Offset }
    }
}

function Read-TailText([string]$Path, [int]$Bytes = 262144) {
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return "" }
    try {
        $stream = [System.IO.File]::Open($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            $length = $stream.Length
            $start = [Math]::Max(0, $length - $Bytes)
            $null = $stream.Seek($start, [System.IO.SeekOrigin]::Begin)
            $reader = New-Object System.IO.StreamReader($stream, [System.Text.Encoding]::UTF8)
            return $reader.ReadToEnd()
        } finally { $stream.Dispose() }
    } catch { return "" }
}

function Get-EngineLogPath {
    if (-not (Test-Path -LiteralPath $script:EngineDir)) {
        return Join-Path $script:EngineDir "ferrous-studio.log"
    }
    $files = @(Get-ChildItem -LiteralPath $script:EngineDir -Filter "ferrous-studio*.log" -File `
            -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending)
    if ($files.Count -gt 0) { return $files[0].FullName }
    return Join-Path $script:EngineDir "ferrous-studio.log"
}

function Get-Sha256Short([string]$Path) {
    try { return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.Substring(0, 16).ToUpperInvariant() }
    catch { return "n/a" }
}

# Runs a process and returns its merged output; never throws on a non-zero exit.
function Invoke-Capture([string]$FilePath, [string[]]$Arguments, [int]$TimeoutSec = 60) {
    $line = (Quote-Arg $FilePath) + " " + (($Arguments | ForEach-Object { Quote-Arg $_ }) -join " ")
    $script:Commands.Add($line)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.Arguments = (($Arguments | ForEach-Object { Quote-Arg $_ }) -join " ")
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $psi
    $null = $process.Start()
    $stdout = $process.StandardOutput.ReadToEndAsync()
    $stderr = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit($TimeoutSec * 1000)) {
        try { $process.Kill($true) } catch { }
        return [pscustomobject]@{ ExitCode = -1; Out = ""; Err = "timed out after $TimeoutSec s"; Line = $line }
    }
    return [pscustomobject]@{
        ExitCode = $process.ExitCode
        Out      = $stdout.Result
        Err      = $stderr.Result
        Line     = $line
    }
}

# --- Native: window handling and the recording hotkey ----------------------

if (-not ("FerrousEncProbeNative" -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;

public static class FerrousEncProbeNative
{
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr dwExtraInfo; }
    [StructLayout(LayoutKind.Explicit)] public struct INPUTUNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; [FieldOffset(0)] public long padding; }
    [StructLayout(LayoutKind.Sequential)] public struct INPUT { public uint type; public INPUTUNION u; }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc callback, IntPtr lParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr hWnd, StringBuilder text, int maxCount);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll", SetLastError = true)] public static extern uint SendInput(uint nInputs, INPUT[] inputs, int cbSize);

    public const uint WM_CLOSE = 0x0010;
    public const uint INPUT_KEYBOARD = 1;
    public const uint KEYEVENTF_KEYUP = 0x0002;

    private static INPUT Key(ushort vk, bool up)
    {
        INPUT i = new INPUT();
        i.type = INPUT_KEYBOARD;
        i.u.ki.wVk = vk;
        i.u.ki.dwFlags = up ? KEYEVENTF_KEYUP : 0;
        return i;
    }

    // Ctrl+Alt+Shift+F12, the chord the seeded profile binds to toggle_recording (the same one
    // tools/soak-app.ps1 sends).
    public static bool SendRecordingHotkey()
    {
        ushort vk = 0x7B;
        INPUT[] seq = new INPUT[9];
        int n = 0;
        seq[n++] = Key(0x11, false);
        seq[n++] = Key(0x12, false);
        seq[n++] = Key(0x10, false);
        seq[n++] = Key(vk, false);
        seq[n++] = Key(vk, true);
        seq[n++] = Key(0x10, true);
        seq[n++] = Key(0x12, true);
        seq[n++] = Key(0x11, true);
        return SendInput((uint)n, seq, Marshal.SizeOf(typeof(INPUT))) == (uint)n;
    }
}
'@ -Language CSharp
}

function Find-AppWindow([int]$ProcessId) {
    $found = [IntPtr]::Zero
    $area = 0
    $callback = {
        param([IntPtr]$hWnd, [IntPtr]$lParam)
        if (-not [FerrousEncProbeNative]::IsWindowVisible($hWnd)) { return $true }
        $text = [System.Text.StringBuilder]::new(512)
        [void][FerrousEncProbeNative]::GetWindowTextW($hWnd, $text, 512)
        if ($text.Length -eq 0) { return $true }
        $owner = [uint32]0
        [void][FerrousEncProbeNative]::GetWindowThreadProcessId($hWnd, [ref]$owner)
        if ($owner -ne $ProcessId) { return $true }
        $rect = New-Object FerrousEncProbeNative+RECT
        [void][FerrousEncProbeNative]::GetWindowRect($hWnd, [ref]$rect)
        $a = ($rect.Right - $rect.Left) * ($rect.Bottom - $rect.Top)
        if ($a -gt $area) { $script:ProbeWindow = $hWnd; $script:ProbeArea = $a }
        return $true
    }
    $script:ProbeWindow = [IntPtr]::Zero
    $script:ProbeArea = 0
    [void][FerrousEncProbeNative]::EnumWindows($callback, [IntPtr]::Zero)
    return $script:ProbeWindow
}

function Send-RecordingHotkey {
    try { return [FerrousEncProbeNative]::SendRecordingHotkey() } catch { return $false }
}

# --- Seeding ---------------------------------------------------------------

function New-ProbeItem([int]$Id, [string]$Name, $Source) {
    return [ordered]@{
        id = $Id; name = $Name; source = $Source
        visible = $true; locked = $false; keep_running = $false
        transform = [ordered]@{
            x = 0.0; y = 0.0; scale_x = 1.0; scale_y = 1.0
            crop = @(0, 0, 0, 0); opacity = 1.0
        }
        video_filters = @(); audio_filters = @(); audio_tracks = 1; audio_monitor = 0
        audio_volume = 1.0; audio_muted = $false; audio_balance = 0.0; audio_sync_ms = 0
    }
}

# A moving picture: a full-canvas test pattern whose animation is what makes the encoder produce a
# stream rather than a static repeat, plus a timestamped text layer so a frozen frame is visible.
function New-ProbeCollection {
    $pattern = [ordered]@{ kind = "test_pattern"; width = 1920; height = 1080 }
    $text = [ordered]@{
        kind = "text"; text = "encode probe"; from_file = $null; font = ""
        size = 64.0; bgra = @(255, 255, 255, 255)
        outline = @(@(0, 0, 0, 0), 0); background = @(0, 0, 0, 0)
        align = "Left"; wrap_width = 0
    }
    return [ordered]@{
        scenes = @(
            [ordered]@{
                name    = "Probe"
                items   = @(
                    (New-ProbeItem 1 "Pattern" $pattern),
                    (New-ProbeItem 2 "Label" $text)
                )
                vertical   = @()
                transition = [ordered]@{ kind = [ordered]@{ kind = "cut" }; duration_ms = 0 }
            }
        )
        current = 0
        next_id = 100
        transition = [ordered]@{ kind = [ordered]@{ kind = "cut" }; duration_ms = 0 }
    }
}

function New-ProbeSettings([string]$RecordFolder, [string]$EncoderName, [string]$Container,
    [string]$FfmpegPath) {
    $encoder = [ordered]@{
        encoder = $EncoderName
        rate_control = "Quality"
        bitrate_kbps = 40000
        quality = 20
        preset = "p5"
        keyframe_interval_secs = 2
        b_frames = 2
        custom_args = ""
        effort = "auto"
    }
    $streamEncoder = [ordered]@{
        encoder = "libx264"; rate_control = "Cbr"; bitrate_kbps = 6000; quality = 23
        preset = "veryfast"; keyframe_interval_secs = 2; b_frames = 2
        custom_args = ""; effort = "auto"
    }
    return [ordered]@{
        video    = [ordered]@{
            base_width = 1920; base_height = 1080
            output_width = 1920; output_height = 1080
            fps = 60; renderer = "Auto"; vertical = $null
            gpu_priority = $true
            # The point of the probe: the encoder runs inside Ferrous, on the canvas.
            zero_copy_encoding = $true
            gpu_preview = $false; gpu_link_frames = $false
        }
        stream   = [ordered]@{
            service = "Custom"; server = ""; key = ""; encoder = $streamEncoder
            audio_bitrate_kbps = 160; audio_track = 0
        }
        record   = [ordered]@{
            folder = $RecordFolder
            # `format` is the enum's name; RecordingFormat::name()/serde uses the variant name.
            format = $Container
            same_as_stream = $false
            encoder = $encoder
            audio_codec = "Aac"
            audio_bitrate_kbps = 192
            filename_format = "probe-%Y%m%d-%H%M%S"
            audio_tracks = 1
            output_size = $null
            join_recovered_segments = $false
            vertical_too = $false
        }
        audio    = [ordered]@{
            desktop_device = $null; desktop_enabled = $true
            mic_device = $null; mic_enabled = $false
            desktop_volume = 1.0; mic_volume = 1.0
            desktop_name = ""; mic_name = ""
            desktop_muted = $false; mic_muted = $false
            desktop_filters = @(); mic_filters = @()
            desktop_tracks = 1; mic_tracks = 1
            desktop_monitor = 0; mic_monitor = 0
            desktop_delay_ms = 0; mic_delay_ms = 0
            monitor_device = $null; extra_inputs = @()
        }
        ffmpeg_path = $FfmpegPath
        replay   = [ordered]@{ seconds = 10; format = "Mkv"; vertical_too = $false }
        hotkeys  = @(
            [ordered]@{ keys = "Ctrl+Alt+Shift+F12"; action = "toggle_recording" }
        )
        # No remote server: the probe drives the hotkey, not the websocket, so a port conflict with a
        # soak on this machine cannot make the record silently not start.
        remote   = [ordered]@{ enabled = $false; port = 0; password = ""; allow_network = $false }
        destinations = @()
        links        = @()
        cpu_mode     = "auto"
        ui       = [ordered]@{
            docks = [ordered]@{}; hidden_stats = @(); recent_sources = @()
            perf_current_scene_only = $false; setup_done = $true
            layout = ""; saved_layouts = [ordered]@{}; lock_layout = $false
            mixer_vertical = $true; custom_docks = @(); preview_enabled = $true
            preview_max_fps = 0; vertical_preview_detail = 0; preview_slow_when_inactive = $true
            layout_rev = 2; theme = "graphite"; glass = 2; motion = 0; simple_mode = $false
            advanced_layout = $null; ui_scale = 1.0; high_contrast = $false
            meter_patterns = $false; tour_done = $true; preflight = $false; max_fps = 60
            mixer_collapsed_groups = @(); check_updates = $false
        }
        recording_presets = @()
        soundboard = [ordered]@{
            pads = @(); duck_db = 0.0; duck_channels = @("mic"); starters_added = $false
        }
    }
}

# --- ffprobe facts ---------------------------------------------------------

# First packet pts of one stream, in seconds, or $null. `-read_intervals %+#1` keeps it to the head of
# the file; the plain listing is the fallback if this ffprobe build ignores the option.
function Get-FirstPacketPts([string]$Path, [string]$Stream) {
    if (-not $script:Ffprobe) { return $null }
    $args = @("-v", "error", "-select_streams", $Stream, "-show_entries", "packet=pts_time",
        "-of", "csv=p=0", "-read_intervals", "%+#1", $Path)
    $probe = Invoke-Capture $script:Ffprobe $args 60
    $text = @($probe.Out -split "`r?`n" | ForEach-Object { ([string]$_).Trim().TrimEnd(',') } |
            Where-Object { $_ })
    if ($text.Count -eq 0) {
        $args = @("-v", "error", "-select_streams", $Stream, "-show_entries", "packet=pts_time",
            "-of", "csv=p=0", $Path)
        $probe = Invoke-Capture $script:Ffprobe $args 60
        $text = @($probe.Out -split "`r?`n" | ForEach-Object { ([string]$_).Trim().TrimEnd(',') } |
                Where-Object { $_ })
    }
    foreach ($value in $text) {
        $n = 0.0
        if ([double]::TryParse($value, [Globalization.NumberStyles]::Float, $inv, [ref]$n)) { return $n }
    }
    return $null
}

# Last packet pts of one stream, in seconds (the decoded timeline's end).
function Get-LastPacketPts([string]$Path, [string]$Stream) {
    if (-not $script:Ffprobe) { return $null }
    $args = @("-v", "error", "-select_streams", $Stream, "-show_entries", "packet=pts_time",
        "-of", "csv=p=0", $Path)
    $probe = Invoke-Capture $script:Ffprobe $args 120
    $max = $null
    foreach ($line in @($probe.Out -split "`r?`n")) {
        $value = ([string]$line).Trim().TrimEnd(',')
        if (-not $value) { continue }
        $n = 0.0
        if ([double]::TryParse($value, [Globalization.NumberStyles]::Float, $inv, [ref]$n)) {
            if ($null -eq $max -or $n -gt $max) { $max = $n }
        }
    }
    return $max
}

# Stream/container facts in one call: durations, start times, codecs, packet count of v:0.
function Get-FileFacts([string]$Path) {
    $facts = [ordered]@{
        probed = $false; bytes = (Get-FileLength $Path)
        format = $null; durationSec = $null
        videoStartTime = $null; audioStartTime = $null
        videoStreams = 0; audioStreams = 0; videoCodec = $null; audioCodec = $null
        videoPackets = $null; error = ""
    }
    if (-not $script:Ffprobe -or -not (Test-Path -LiteralPath $Path)) {
        $facts.error = "no ffprobe or file"
        return $facts
    }
    $probe = Invoke-Capture $script:Ffprobe @(
        "-v", "error", "-count_packets",
        "-show_entries", "format=format_name,duration:stream=index,codec_type,codec_name,start_time,duration,nb_read_packets",
        "-of", "json", $Path) 180
    if ($probe.ExitCode -ne 0) {
        $facts.error = ([string]$probe.Err).Trim()
        return $facts
    }
    try { $doc = $probe.Out | ConvertFrom-Json } catch {
        $facts.error = "ffprobe JSON did not parse: $($_.Exception.Message)"
        return $facts
    }
    $facts.probed = $null -ne $doc.format
    if ($doc.format) {
        $facts.format = [string]$doc.format.format_name
        $d = 0.0
        if ([double]::TryParse([string]$doc.format.duration, [Globalization.NumberStyles]::Float, $inv, [ref]$d)) {
            $facts.durationSec = $d
        }
    }
    foreach ($stream in @($doc.streams)) {
        if ($stream.codec_type -eq "video" -and $facts.videoStreams -eq 0) {
            $facts.videoStreams = 1
            $facts.videoCodec = [string]$stream.codec_name
            $start = 0.0
            if ([double]::TryParse([string]$stream.start_time, [Globalization.NumberStyles]::Float, $inv, [ref]$start)) {
                $facts.videoStartTime = $start
            }
            $count = 0
            if ([int]::TryParse([string]$stream.nb_read_packets, [ref]$count)) { $facts.videoPackets = $count }
        } elseif ($stream.codec_type -eq "audio" -and $facts.audioStreams -eq 0) {
            $facts.audioStreams = 1
            $facts.audioCodec = [string]$stream.codec_name
            $start = 0.0
            if ([double]::TryParse([string]$stream.start_time, [Globalization.NumberStyles]::Float, $inv, [ref]$start)) {
                $facts.audioStartTime = $start
            }
        }
    }
    return $facts
}

# --- Engine-log facts ------------------------------------------------------

# "encoding on the GPU inside Ferrous Studio (zero copy)" — the engine's own statement that the
# output reached the in-process NVENC path, without which every other gate here is meaningless.
function Test-ZeroCopyStart([string]$Text) {
    return [bool]([regex]::IsMatch($Text, 'encoding on the GPU inside Ferrous Studio \(zero copy'))
}

# The encoder's own cold-path line: "GPU encoder: H264 1920x1080 -> 1920x1080 at 60 fps, ...".
function Get-EncoderOpenLine([string]$Text) {
    $matches = [regex]::Matches($Text, 'GPU encoder: .*? at \d+ fps,[^`r`n]*')
    if ($matches.Count -eq 0) { return $null }
    return $matches[$matches.Count - 1].Value
}

# The muxer's stop report (ferrous-output), copied from `stop_log_line`
# (`crates/ferrous-output/src/lib.rs:987-1026`):
#   output stop: file <path> status=<status> outcome=<outcome> ended=<ended> bytes=N frames=N \
#     skipped=N elapsed=X.XXs drift=Y.Yms audio_drops=N packets_dropped=N[ — <sentence>]
# `outcome`/`ended` arrived on 2026-12-08 (E4/E7) between `status` and `bytes`; `skipped`,
# `audio_drops` and `packets_dropped` are optional so a pre-E4 line (e.g. the 2026-12-07 app soaks)
# still parses. A missing counter comes back as $null, never 0: the caller reports UNMEASURED and says
# which field was absent.
function Get-StopReport([string]$Text) {
    $matches = [regex]::Matches($Text,
        'output stop: file (?<path>.*?) status=(?<status>\S+)(?: outcome=(?<outcome>\S+))?(?: ended=(?<ended>\S+))? bytes=(?<bytes>\d+) frames=(?<frames>\d+)(?: skipped=(?<skipped>\d+))? elapsed=\S+ drift=(?<drift>\S+)(?: audio_drops=(?<audio>\d+))?(?: packets_dropped=(?<packets>\d+))?')
    if ($matches.Count -eq 0) { return $null }
    $m = $matches[$matches.Count - 1]
    $drift = $null
    if ($m.Groups["drift"].Value -ne "n/a") {
        $drift = [double]($m.Groups["drift"].Value.TrimEnd('m', 's'))
    }
    $skipped = $null
    if ($m.Groups["skipped"].Success) { $skipped = [long]$m.Groups["skipped"].Value }
    $audio = $null
    if ($m.Groups["audio"].Success) { $audio = [long]$m.Groups["audio"].Value }
    $packets = $null
    if ($m.Groups["packets"].Success) { $packets = [long]$m.Groups["packets"].Value }
    $outcome = $null
    if ($m.Groups["outcome"].Success) { $outcome = $m.Groups["outcome"].Value }
    $ended = $null
    if ($m.Groups["ended"].Success) { $ended = $m.Groups["ended"].Value }
    return [pscustomobject]@{
        Found         = $true
        Path          = $m.Groups["path"].Value.Trim()
        Status        = $m.Groups["status"].Value
        Outcome       = $outcome
        Ended         = $ended
        Bytes         = [long]$m.Groups["bytes"].Value
        MuxedFrames   = [long]$m.Groups["frames"].Value
        Skipped       = $skipped
        DriftMs       = $drift
        AudioDrops    = $audio
        PacketsDropped = $packets
    }
}

# The encoder session's own teardown counters (ferrous-render, once the worker has exited):
#   GPU encoder session <hash> stopped (N frames, R repeated, S skipped)
function Get-SessionStop([string]$Text) {
    $matches = [regex]::Matches($Text,
        'GPU encoder session (?<hash>\S+) stopped \((?<frames>\d+) frames, (?<repeats>\d+) repeated, (?<skipped>\d+) skipped\)')
    if ($matches.Count -eq 0) { return $null }
    $m = $matches[$matches.Count - 1]
    return [pscustomobject]@{
        Hash     = $m.Groups["hash"].Value
        Frames   = [long]$m.Groups["frames"].Value
        Repeats  = [long]$m.Groups["repeats"].Value
        Skipped  = [long]$m.Groups["skipped"].Value
    }
}

# The warnings E3 introduced, so a non-zero gap explains itself instead of just failing.
function Get-FlushWarnings([string]$Text) {
    return @([regex]::Matches($Text,
            'did not finish its flush|picture\(s\) left uncollected|bitstream\(s\) that still hold a picture|did not flush within') |
        ForEach-Object { $_.Value })
}

# --- render_bench (the 4K row) ---------------------------------------------

function Invoke-BenchRow([string]$JsonPath) {
    $row = [ordered]@{
        ran = $false; exitCode = $null; stdout = ""; stderr = ""
        composeWidth = $null; composeHeight = $null
        sessions = $null; slotCopiesPerFrame = $null; canvasCopiesPerFrame = $null
        vpBlitsPerFrame = $null; vramEncoderMiB = $null; vramNv12MiB = $null
        workMeanMs = $null; shape = $null; printed = $null; error = ""
    }
    $benchArgs = @(([string]$BenchSeconds), "gpu", "encode4k", "--json", $JsonPath)
    $run = $null
    if ($script:BenchPath -and (Test-Path -LiteralPath $script:BenchPath -PathType Leaf)) {
        $run = Invoke-Capture $script:BenchPath $benchArgs 600
    } else {
        # Fallback: build and run the example through cargo (the same command the audit publishes).
        $cargo = Get-Command "cargo" -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $cargo) { $row.error = "no render_bench.exe and no cargo on PATH"; return $row }
        $cargoArgs = @("run", "--release", "-p", "ferrous-engine", "--example", "render_bench", "--") + $benchArgs
        $run = Invoke-Capture $cargo.Source $cargoArgs 1200
    }
    $row.ran = $true
    $row.exitCode = $run.ExitCode
    $row.stdout = $run.Out
    $row.stderr = $run.Err
    if ($run.ExitCode -ne 0) {
        $row.error = "render_bench exited $($run.ExitCode)"
        return $row
    }
    # The printed row, echoed so the reader sees what was asserted (and so a hand re-run matches).
    $printed = [regex]::Match($run.Out, '    pipe/frame: .*')
    if ($printed.Success) { $row.printed = $printed.Value.Trim() }
    $encode = [regex]::Match($run.Out, '    encode: .*')
    if ($encode.Success) { $row.shape = $encode.Value.Trim() }
    $work = [regex]::Match($run.Out, 'work mean ([0-9.]+)')
    if ($work.Success) { $row.workMeanMs = [double]::Parse($work.Groups[1].Value, $inv) }

    if (-not (Test-Path -LiteralPath $JsonPath -PathType Leaf)) {
        $row.error = "render_bench wrote no JSON at $JsonPath"
        return $row
    }
    try { $doc = (Get-Content -LiteralPath $JsonPath -Raw) | ConvertFrom-Json } catch {
        $row.error = "bench JSON did not parse: $($_.Exception.Message)"
        return $row
    }
    if ($doc.encode) {
        $row.shape = [string]$doc.encode.shape
        $row.sessions = $doc.encode.sessions
        $row.composeWidth = $doc.encode.compose.width
        $row.composeHeight = $doc.encode.compose.height
        $row.slotCopiesPerFrame = $doc.encode.slotCopiesPerFrame
        $row.canvasCopiesPerFrame = $doc.encode.canvasCopiesPerFrame
        $row.vpBlitsPerFrame = $doc.encode.vpBlitsPerFrame
        $row.vramEncoderMiB = $doc.encode.vramMB.encoder
        $row.vramNv12MiB = $doc.encode.vramMB.nv12
    } elseif ($doc.pipe -and $doc.pipe.available) {
        $row.composeWidth = $doc.pipe.compose.width
        $row.composeHeight = $doc.pipe.compose.height
        $row.sessions = $doc.pipe.sessions
        $row.slotCopiesPerFrame = $doc.pipe.copiesPerFrame.slot
        $row.canvasCopiesPerFrame = $doc.pipe.copiesPerFrame.canvas
        $row.vpBlitsPerFrame = $doc.pipe.vpBlitsPerFrame
        $row.vramEncoderMiB = $doc.pipe.vramMB.encoder
        $row.vramNv12MiB = $doc.pipe.vramMB.nv12
    } else {
        $row.error = "the bench JSON has no encode or pipe section"
    }
    return $row
}

# --- Reporting -------------------------------------------------------------

function Write-Reports([string]$Verdict, [int]$ExitCode) {
    New-Item -ItemType Directory -Force $script:OutDir | Out-Null

    $gates = @(foreach ($check in $script:Checks) {
            [ordered]@{
                name = $check.Name; status = $check.Status
                measured = $check.Measured; limit = $check.Limit; detail = $check.Detail
            }
        })
    $doc = [ordered]@{
        schema = "ferrous.encode-probe"
        version = 1
        capturedAt = (Get-Date).ToString("o")
        verdict = $Verdict
        exitCode = $ExitCode
        exe = $script:ExePath
        exeSha256Prefix = $script:ExeSha
        outDir = $script:OutDir
        recordFolder = $script:RecordFolder
        run = [ordered]@{
            requestedSeconds = $Seconds
            recordWindowSeconds = Round-Num $script:Numbers.windowSeconds 2
            encoder = $Encoder
            format = $Format
            benchSeconds = if ($Skip4k) { 0 } else { $BenchSeconds }
            recordVia = "hotkey Ctrl+Alt+Shift+F12"
            startupSeconds = Round-Num $script:Numbers.startupSeconds 2
            wallSeconds = Round-Num $script:Numbers.wallSeconds 2
            appExitCode = $script:AppExitCode
            forcedStop = $script:ExitForced
        }
        thresholds = [ordered]@{
            firstVideoPtsSec = $E1VideoToleranceSec
            firstAudioPtsSec = Round-Num $E1AudioToleranceSec 6
            tailGapFrames = $E3GapFrames
            durationDeviationPct = $MaxDurationDeviationPct
            driftMs = $MaxDriftMs
            vramTolerancePct = $VramTolerancePct
            expected4kEncoderMiB = Round-Num $Expected4kEncoderMiB 2
            expected1080EncoderMiB = Round-Num $Expected1080EncoderMiB 2
            derivation = @(
                "E1 first video pts: exact 0 (1e-6); FFmpeg subtracts each input's start_time, so the ES-mux offset does not reach the file (measured on hardware: 0.000000 before and after the fix); the es_mux unit test is the discriminator (§E1)",
                "E1 first audio pts / A/V offset: one AAC frame (1024/48000 = 21.33 ms) — AAC priming, measured as -0.021 s in Matroska",
                "E3 tail gap: exact 0 between the encoder's frames at teardown and the muxer's frames (§E3)",
                "E3b duration: soak-app's MaxRecordDurationDeviationPct = 5, measured on the VIDEO timeline (the S2 finding)",
                "E3b drift: soak-app's MaxRecordDriftMs = 150 (one 60 fps frame plus a couple of AAC frames)",
                "E2 VRAM: 3 canvas slots; 4K = 94.95 MiB, 1080p = 23.73 MiB; 10% slack (§E2)"
            )
        }
        gates = $gates
        file = $script:File
        report = $script:Report
        bench4k = $script:Bench
        notes = @($script:Notes)
        commands = @($script:Commands)
        notTested = @(
            "A real RTMP/CDN ingest (the recording is local; streams are out of scope here)",
            "Two-machine Link and hardware other than this box (docs/VALIDATION.md)",
            "Long-run drift (this is -Seconds, not a soak; docs/wip/perf/SOAK-APP.md owns that)"
        )
    }
    $jsonPath = Join-Path $script:OutDir "encode.json"
    [System.IO.File]::WriteAllText($jsonPath, (($doc | ConvertTo-Json -Depth 16) + "`n"), $Utf8NoBom)

    $md = [System.Text.StringBuilder]::new()
    # A table cell must not carry a raw pipe: the E1 limits legitimately read `|pts| <= ...`.
    $cell = { param($value) ([string]$value) -replace '\|', '\|' }
    [void]$md.AppendLine("# Encode probe — $Verdict")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("- exe: ``$($script:ExePath)`` ($($script:ExeSha))")
    [void]$md.AppendLine("- encoder: $Encoder, $Format, $Seconds s requested, driven by the recording hotkey")
    [void]$md.AppendLine("- captured: $($doc.capturedAt)")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| gate | status | measured | limit | detail |")
    [void]$md.AppendLine("|---|---|---|---|---|")
    foreach ($check in $script:Checks) {
        [void]$md.AppendLine(("| {0} | **{1}** | {2} | {3} | {4} |" -f (& $cell $check.Name), $check.Status,
                (& $cell $check.Measured), (& $cell $check.Limit), (& $cell $check.Detail)))
    }
    [void]$md.AppendLine("")
    if ($script:File.Count -gt 0) {
        [void]$md.AppendLine("## The file")
        [void]$md.AppendLine("")
        [void]$md.AppendLine("| fact | value |")
        [void]$md.AppendLine("|---|---|")
        foreach ($key in $script:File.Keys) {
            [void]$md.AppendLine(("| {0} | {1} |" -f $key, $script:File[$key]))
        }
        [void]$md.AppendLine("")
    }
    if ($script:Report.Count -gt 0) {
        [void]$md.AppendLine("## The engine's own numbers (muxer + encoder)")
        [void]$md.AppendLine("")
        [void]$md.AppendLine("| fact | value |")
        [void]$md.AppendLine("|---|---|")
        foreach ($key in $script:Report.Keys) {
            [void]$md.AppendLine(("| {0} | {1} |" -f $key, $script:Report[$key]))
        }
        [void]$md.AppendLine("")
    }
    if ($script:Bench) {
        [void]$md.AppendLine("## The 4K row (render_bench encode4k)")
        [void]$md.AppendLine("")
        if ($script:Bench.printed) { [void]$md.AppendLine('```text'); [void]$md.AppendLine($script:Bench.printed); [void]$md.AppendLine('```') }
        if ($script:Bench.shape) { [void]$md.AppendLine('```text'); [void]$md.AppendLine($script:Bench.shape); [void]$md.AppendLine('```') }
        [void]$md.AppendLine("")
    }
    [void]$md.AppendLine("## Re-run the evidence by hand")
    [void]$md.AppendLine("")
    [void]$md.AppendLine('```powershell')
    foreach ($command in $script:Commands) { [void]$md.AppendLine($command) }
    [void]$md.AppendLine('```')
    [void]$md.AppendLine("")
    if ($script:Notes.Count -gt 0) {
        [void]$md.AppendLine("## Notes")
        [void]$md.AppendLine("")
        foreach ($note in $script:Notes) { [void]$md.AppendLine("- $note") }
        [void]$md.AppendLine("")
    }
    [System.IO.File]::WriteAllText((Join-Path $script:OutDir "encode.md"), $md.ToString(), $Utf8NoBom)
    return [pscustomobject]@{ Json = $jsonPath; Md = (Join-Path $script:OutDir "encode.md") }
}

function Clear-PassArtifacts([string]$Verdict) {
    if ($Verdict -ne "PASS" -or $Keep) { return }
    foreach ($path in @($script:RecordFolder, $script:EngineDir)) {
        if ($path -and (Test-Path -LiteralPath $path)) {
            try { Remove-Item -LiteralPath $path -Recurse -Force } catch { }
        }
    }
    if (-not $KeepBenchFiles -and $script:BenchDir -and (Test-Path -LiteralPath $script:BenchDir)) {
        try { Remove-Item -LiteralPath $script:BenchDir -Recurse -Force } catch { }
    }
}

# --- Paths, tools and the single-instance lock -----------------------------

$script:ExePath = Get-FullPath $Exe $RepoRoot
$script:ExeDir = if ($script:ExePath) { Split-Path -Parent $script:ExePath } else { $RepoRoot }
$script:OutDir = if ($OutDir) { Get-FullPath $OutDir $RepoRoot } else {
    Join-Path $env:TEMP "ferrous-enc-probe-$Stamp"
}
$script:RecordFolder = Join-Path $script:OutDir "recordings"
$script:ProfileDir = Join-Path $script:OutDir "profile"
$script:ConfigDir = Join-Path $script:OutDir "config"
$script:EngineDir = Join-Path $script:OutDir "engine"
$script:BenchDir = Join-Path $script:OutDir "bench"
$script:QtStdout = Join-Path $script:OutDir "app.stdout.log"
$script:QtStderr = Join-Path $script:OutDir "app.stderr.log"
$script:BenchJson = Join-Path $script:BenchDir "encode4k.json"
$script:BenchPath = if ($BenchExe) { Get-FullPath $BenchExe $RepoRoot } else { "" }
$script:ExeSha = if ($script:ExePath -and (Test-Path -LiteralPath $script:ExePath)) {
    Get-Sha256Short $script:ExePath
} else { "n/a" }
$script:Ffprobe = Find-Tool "ffprobe.exe" $Ffprobe $script:ExeDir
$script:Ffmpeg = Find-Tool "ffmpeg.exe" $Ffmpeg $script:ExeDir -PreferBeside
$script:Numbers.requestedSeconds = $Seconds

function Get-LiveShellProcesses {
    $names = @("ferrous_qt", "ferrous")
    if ($script:ExePath) {
        $exeName = [System.IO.Path]::GetFileNameWithoutExtension($script:ExePath)
        if ($exeName -and ($names -notcontains $exeName)) { $names += $exeName }
    }
    return @(Get-Process -Name $names -ErrorAction SilentlyContinue)
}

# --- Dry run ---------------------------------------------------------------

if ($SelfTest) {
    Write-Host "encode-probe — report self-test (synthetic facts, nothing launched)" -ForegroundColor White
    $script:Checks.Clear()
    foreach ($gate in @(
            @("zero-copy encoder", "PASS", "h264_nvenc 1920x1080 -> 1920x1080 at 60 fps", "in-process NVENC", "synthetic"),
            @("E1 first video pts", "PASS", "0.000000 s", "|pts| <= 0.000001 s", "synthetic"),
            @("E1 first audio pts", "PASS", "-0.021000 s", "|pts| <= 0.021333 s", "synthetic"),
            @("E3 encoder - muxer frames", "PASS", "0 (encoder 1207, muxed 1207)", "0 frames", "synthetic"),
            @("drops packets_dropped", "PASS", "0 packet(s)", "0", "synthetic: E4 stop line"),
            @("4K compose", "PASS", "3840x2160", "3840x2160 (pre-E2) or 1920x1080 (post-E2)", "synthetic")
        )) {
        Add-Check $gate[0] $gate[1] $gate[2] $gate[3] $gate[4] 0
    }

    # The stop-line parser, against lines the engine actually wrote (copied verbatim from engine logs):
    #  * post-E4 (2026-12-08, the ferrous-ffi harness): outcome/ended/packets_dropped present;
    #  * pre-E4 (2026-12-07 app soak): no outcome/ended/packets_dropped;
    #  * a short line with skipped/audio_drops absent too.
    # Each must parse, and a missing counter must be $null (the caller reports UNMEASURED), never 0.
    $stopCases = @(
        @{ name = 'post-E4'
            line = 'output stop: file C:\Users\ADMINI~1\AppData\Local\Temp\ferrous-ffi-record-4908-0\2026-12-08 17-24-16.mkv status=cancelled outcome=cancelled ended=exited bytes=769 frames=0 skipped=0 elapsed=0.29s drift=n/a audio_drops=0 packets_dropped=0'
            status = 'cancelled'; outcome = 'cancelled'; ended = 'exited'; bytes = 769; frames = 0; skipped = 0; drift = $null; audio = 0; packets = 0 },
        @{ name = 'pre-E4'
            line = 'output stop: file D:/soak/phase1-6m-b/recordings\2026-12-07 23-50-45.mkv status=stopped bytes=232326 frames=1233 skipped=5 elapsed=20.75s drift=-73.9ms audio_drops=0'
            status = 'stopped'; outcome = $null; ended = $null; bytes = 232326; frames = 1233; skipped = 5; drift = -73.9; audio = 0; packets = $null },
        @{ name = 'fields-absent'
            line = 'output stop: file C:\t\x.mkv status=stopped bytes=1 frames=1 elapsed=0.10s drift=0.0ms'
            status = 'stopped'; outcome = $null; ended = $null; bytes = 1; frames = 1; skipped = $null; drift = 0.0; audio = $null; packets = $null }
    )
    $parserBad = 0
    foreach ($case in $stopCases) {
        $parsed = Get-StopReport $case.line
        if (-not $parsed) {
            Write-Host ("  stop-line parser {0}: NO MATCH" -f $case.name) -ForegroundColor Red
            $parserBad++
            continue
        }
        $want = [ordered]@{ status = $case.status; outcome = $case.outcome; ended = $case.ended
            bytes = $case.bytes; frames = $case.frames; skipped = $case.skipped
            drift = $case.drift; audio = $case.audio; packets = $case.packets }
        $got = [ordered]@{ status = $parsed.Status; outcome = $parsed.Outcome; ended = $parsed.Ended
            bytes = $parsed.Bytes; frames = $parsed.MuxedFrames; skipped = $parsed.Skipped
            drift = $parsed.DriftMs; audio = $parsed.AudioDrops; packets = $parsed.PacketsDropped }
        foreach ($k in $want.Keys) {
            $a = $want[$k]; $b = $got[$k]
            $same = if ($null -eq $a -or $null -eq $b) { ($null -eq $a) -and ($null -eq $b) } else { "$a" -eq "$b" }
            if (-not $same) {
                Write-Host ("  stop-line parser {0}.{1}: got '{2}', want '{3}'" -f $case.name, $k, $b, $a) -ForegroundColor Red
                $parserBad++
            }
        }
    }
    if ($parserBad -eq 0) {
        Write-Host "  stop-line parser: post-E4, pre-E4 and field-absent lines all parse" -ForegroundColor Green
    }
    $script:File = [ordered]@{
        path = "C:\temp\selftest.mkv"; bytes = 668187; format = "matroska,webm"; durationSec = 21.221
        videoCodec = "h264"; audioCodec = "aac"; videoStreams = 1; audioStreams = 1
        firstVideoPacketPts = 0.0; firstAudioPacketPts = -0.021
        videoStartTime = 0.0; audioStartTime = 0.0
        lastVideoPacketPts = 21.0; videoTimelineSec = 21.0; videoPackets = 1260
    }
    $script:Report = [ordered]@{
        status = "stopped"; muxerFrames = 1260; muxerBytes = 668187; muxerSkipped = 0
        driftMs = 3.4; audioDrops = 0; packetsDropped = $null
        encoderFrames = 1260; encoderRepeats = 2; encoderSkipped = 0; encoderSession = "0x66dd0ed85d083715"
    }
    $script:Bench = [ordered]@{
        ran = $true; exitCode = 0; stdout = ""; stderr = ""
        composeWidth = 3840; composeHeight = 2160; sessions = 1
        slotCopiesPerFrame = 1.0; canvasCopiesPerFrame = 0.0; vpBlitsPerFrame = 1.0
        vramEncoderMiB = 99.6; vramNv12MiB = 12.4; workMeanMs = 2.12
        shape = "STREAM 3840x2160 -> 1920x1080 h264_nvenc p5, 60 fps, CBR 6000 kbps, live profile (zero copy)"
        printed = "pipe/frame: compose 3840x2160, ... sessions 1, vram 140 MB (encoder 100 / nv12 12 / spare 28)"
        error = ""
    }
    $paths = Write-Reports "PASS" 0
    $md = [System.IO.File]::ReadAllText($paths.Md)
    $missing = @()
    foreach ($needle in @("## The file", "## The engine's own numbers", "## The 4K row", "RESULT", "E3 encoder - muxer frames")) {
        if ($needle -eq "RESULT") { continue }
        if (-not $md.Contains($needle)) { $missing += $needle }
    }
    $json = (Get-Content -LiteralPath $paths.Json -Raw | ConvertFrom-Json)
    $ok = ($missing.Count -eq 0) -and ($parserBad -eq 0) -and ($json.schema -eq "ferrous.encode-probe") -and
    ($json.file.videoPackets -eq 1260) -and ($json.report.encoderFrames -eq 1260) -and
    ($json.bench4k.composeWidth -eq 3840)
    Write-Host ("  sections present: {0}" -f $(if ($missing.Count -eq 0) { "yes" } else { "MISSING " + ($missing -join ", ") }))
    Write-Host ("  json: {0}" -f $paths.Json)
    Write-Host ("  md:   {0}" -f $paths.Md)
    if ($ok) { Write-Host "RESULT=PASS (self-test)" -ForegroundColor Green; exit 0 }
    Write-Host "RESULT=FAIL (self-test)" -ForegroundColor Red
    exit 8
}

if ($DryRun) {
    Write-Host "encode-probe — dry run (nothing is launched)" -ForegroundColor White
    $ok = $true
    $report = {
        param([string]$What, [string]$Path, [bool]$Required)
        $state = if ($Path -and (Test-Path -LiteralPath $Path)) { "found" } elseif ($Required) { "MISSING" } else { "not found (optional)" }
        Write-Host ("  {0,-22} {1,-9} {2}" -f $What, $state, $Path)
        if ($Required -and $state -eq "MISSING") { $script:DryMissing = $true }
    }
    $script:DryMissing = $false
    & $report "app exe" $script:ExePath $true
    & $report "ffprobe" $script:Ffprobe $true
    & $report "ffmpeg" $script:Ffmpeg $false
    $benchState = if ($script:BenchPath -and (Test-Path -LiteralPath $script:BenchPath)) { "found" }
    elseif ($Skip4k) { "skipped" } else { "cargo fallback" }
    Write-Host ("  {0,-22} {1,-9} {2}" -f "render_bench", $benchState, $script:BenchPath)
    Write-Host ""
    Write-Host "plan:"
    Write-Host ("  out dir          {0}" -f $script:OutDir)
    Write-Host ("  recording        {0}\probe-*.{1} ({2} s, {3}, zero-copy {4})" -f
        $script:RecordFolder, $Format.ToLowerInvariant(), $Seconds, $Encoder, "on")
    Write-Host ("  drive            hotkey Ctrl+Alt+Shift+F12 (start, wait {0} s, stop), warm-up {1} s, settle {2} s" -f
        $Seconds, $WarmupSeconds, $SettleAfterStopSec)
    Write-Host ("  4K row           {0}" -f $(if ($Skip4k) { "skipped (-Skip4k)" } else {
                "render_bench -- {0} gpu encode4k (--json $script:BenchJson)" -f $BenchSeconds }))
    Write-Host ""
    Write-Host "gates (thresholds from docs/wip/perf/AUDIT-ENCODE-OUTPUT.md):"
    $plan = @(
        @("E1 first video pts", "0 (exact)", "§E1: the ES is exact; FFmpeg re-bases it to 0"),
        @("E1 first audio pts", "0 +-21.33 ms (one AAC frame)", "§E1: AAC priming, measured -0.021 s"),
        @("E1 A/V start offset", "+-21.33 ms", "video and audio start together in the container"),
        @("E3 encoder - muxer frames", "0", "§E3: pool-1 = 12 lost before the fix"),
        @("E3 muxer frames - file packets", "0", "the file is the report"),
        @("E3b video duration vs requested", "+-$MaxDurationDeviationPct %", "soak-app gate on the video timeline"),
        @("E3b stop-report drift", "|drift| <= $MaxDriftMs ms", "soak-app gate"),
        @("drops audio_drops", "0", "§5: a dropped chunk is audible"),
        @("drops packets_dropped", "0 (from the stop line's packets_dropped)", "§E4"),
        @("4K compose", "3840x2160 (pre-E2) or 1920x1080 (post-E2)", "§E2"),
        @("4K sessions / slot copies", "1 / 1.000", "one session, one copy per group"),
        @("4K vram encoder", "94.95 MiB (4K) or 23.73 MiB (1080p), +-$VramTolerancePct %", "3 canvas slots")
    )
    foreach ($row in $plan) {
        Write-Host ("  {0,-30} {1,-42} {2}" -f $row[0], $row[1], $row[2])
    }
    Write-Host ""
    Write-Host "checks:"
    $live = Get-LiveShellProcesses
    if ($live.Count -gt 0) {
        Write-Host ("  single instance        REFUSED  {0} live: {1}" -f $live.Count,
            (($live | ForEach-Object { "$($_.ProcessName)#$($_.Id)" }) -join ", ")) -ForegroundColor Red
    } else {
        Write-Host "  single instance        ok       no ferrous_qt/ferrous running"
    }
    $ffmpegNow = @(Get-Process -Name "ffmpeg" -ErrorAction SilentlyContinue)
    Write-Host ("  ffmpeg baseline        ok       {0} ffmpeg process(es) before" -f $ffmpegNow.Count)
    Write-Host ""
    if ($script:DryMissing) {
        Write-Host "RESULT=FAIL (a required path is missing)" -ForegroundColor Red
        exit 1
    }
    if ($live.Count -gt 0) {
        Write-Host "RESULT=REFUSED (another Ferrous Studio is live; close it and re-run)" -ForegroundColor Red
        exit 3
    }
    Write-Host "RESULT=DRYRUN (plan validated; nothing launched)" -ForegroundColor Green
    exit 0
}

# --- Run -------------------------------------------------------------------

$script:Started = Now-Ms
try {
    Write-Step "encode probe: $Encoder / $Format, $Seconds s, out $script:OutDir"
    foreach ($dir in @($script:OutDir, $script:RecordFolder, $script:ProfileDir, $script:ConfigDir,
            $script:EngineDir, $script:BenchDir,
            (Join-Path $script:ProfileDir "profiles"), (Join-Path $script:ProfileDir "collections"))) {
        New-Item -ItemType Directory -Force $dir | Out-Null
    }

    # 1. Preflight.
    if (-not $script:ExePath -or -not (Test-Path -LiteralPath $script:ExePath -PathType Leaf)) {
        throw "the app executable was not found: $script:ExePath"
    }
    if (-not $script:Ffprobe) { throw "ffprobe was not found (put it on PATH, beside the exe, or pass -Ffprobe)" }
    $live = Get-LiveShellProcesses
    if ($live.Count -gt 0) {
        Add-Check "single instance" "FAIL" "$($live.Count) live" "0" `
            ("close {0} first (the app holds a single-instance lock)" -f
                (($live | ForEach-Object { "$($_.ProcessName)#$($_.Id)" }) -join ", ")) 3
        throw "refused: another Ferrous Studio instance is live"
    }
    Add-Check "single instance" "PASS" "0 live" "0" "no ferrous_qt/ferrous running"
    try {
        $script:FfmpegBefore = @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" `
                -ErrorAction SilentlyContinue | ForEach-Object { $_.ProcessId })
    } catch { $script:FfmpegBefore = @() }

    # 2. Seed a throwaway profile: zero-copy NVENC, this run's record folder, the recording hotkey.
    $settings = New-ProbeSettings $script:RecordFolder $Encoder $Format $script:Ffmpeg
    $collection = New-ProbeCollection
    $settingsJson = $settings | ConvertTo-Json -Depth 20
    $collectionJson = $collection | ConvertTo-Json -Depth 20
    $seedSettings = Join-Path $script:OutDir "seed-settings.json"
    $seedCollection = Join-Path $script:OutDir "seed-collection.json"
    [System.IO.File]::WriteAllText($seedSettings, $settingsJson, $Utf8NoBom)
    [System.IO.File]::WriteAllText($seedCollection, $collectionJson, $Utf8NoBom)
    [System.IO.File]::WriteAllText((Join-Path $script:ProfileDir "profiles\Default.json"), $settingsJson, $Utf8NoBom)
    [System.IO.File]::WriteAllText((Join-Path $script:ProfileDir "collections\Default.json"), $collectionJson, $Utf8NoBom)
    [System.IO.File]::WriteAllText((Join-Path $script:ProfileDir "active.json"),
        "{`"profile`":`"Default`",`"collection`":`"Default`"}`n", $Utf8NoBom)

    # 3. Launch, foreground, wait for the engine.
    $appEnv = @{
        FERROUS_QT_PROFILE_DIR       = $script:ProfileDir
        FERROUS_CONFIG_DIR           = $script:ConfigDir
        FERROUS_LOG_DIR              = $script:EngineDir
        QT_ASSUME_STDERR_HAS_CONSOLE = "1"
        FERROUS_PERF_LOG             = "1"
        FERROUS_GPU_STATS            = "1"
    }
    $argumentLine = (@("--window-size", "1440x860", "--theme", "graphite", "--settings", $seedSettings) |
        ForEach-Object { Quote-Arg $_ }) -join " "
    $startParams = @{
        FilePath = $script:ExePath; ArgumentList = $argumentLine; WorkingDirectory = $script:ExeDir
        PassThru = $true; RedirectStandardOutput = $script:QtStdout
        RedirectStandardError = $script:QtStderr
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
            foreach ($key in $old.Keys) { [Environment]::SetEnvironmentVariable($key, $old[$key]) }
        }
    }
    $script:AppId = $script:App.Id
    Write-Step ("launched ferrous_qt (pid {0})" -f $script:AppId)

    $deadline = (Get-Date).AddSeconds($StartupTimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if ($script:App.HasExited) {
            throw "the app exited during startup (exit code $($script:App.ExitCode)); see $script:QtStderr"
        }
        if ($script:AppWindow -eq [IntPtr]::Zero) {
            $script:AppWindow = Find-AppWindow $script:AppId
            if ($script:AppWindow -ne [IntPtr]::Zero) {
                [void][FerrousEncProbeNative]::SetForegroundWindow($script:AppWindow)
                Write-Step ("window {0} foregrounded" -f $script:AppWindow)
            }
        }
        $logPath = Get-EngineLogPath
        if ($script:AppWindow -ne [IntPtr]::Zero -and (Test-Path -LiteralPath $logPath)) {
            $tail = Read-TailText $logPath 131072
            if ($tail -match 'engine status:\s*running' -or $tail -match 'ENGINE_STARTED' -or
                $tail -match 'engine starting:') {
                $script:Numbers.startupSeconds = ((Now-Ms) - $script:Started) / 1000.0
                break
            }
        }
        Start-Sleep -Milliseconds 250
    }
    if ($script:AppWindow -eq [IntPtr]::Zero) { throw "no visible ferrous_qt window within $StartupTimeoutSec s" }
    Start-Sleep -Seconds $WarmupSeconds

    $engineLog = Get-EngineLogPath
    if (-not (Test-Path -LiteralPath $engineLog)) { throw "the engine log never appeared at $engineLog" }
    # Everything from here on is this run's: parse only past this offset.
    $logOffset = Get-FileLength $engineLog

    # 4. Record: hotkey start, verify the zero-copy path from the engine log, wait, hotkey stop.
    Write-Step "starting the recording (Ctrl+Alt+Shift+F12)"
    if (-not (Send-RecordingHotkey)) { throw "SendInput refused the recording hotkey" }
    $script:Numbers.recordStartWall = Now-Ms
    $started = $false
    $deadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $deadline) {
        $text = (Read-TextFrom $engineLog $logOffset).Text
        if (Test-ZeroCopyStart $text) { $started = $true; break }
        if ($text -match 'GPU encoder not used') { break }
        Start-Sleep -Milliseconds 250
    }
    $textSoFar = (Read-TextFrom $engineLog $logOffset).Text
    if (-not $started) {
        $why = if ($textSoFar -match 'GPU encoder not used \((?<why>[^)]*)\)') { $Matches['why'] }
        else { "no 'encoding on the GPU inside Ferrous Studio (zero copy)' line within 20 s" }
        Add-Check "zero-copy encoder" "FAIL" "not in process" "in-process NVENC" $why 1
        throw "the recording did not reach the in-process NVENC path: $why"
    }
    $openLine = Get-EncoderOpenLine $textSoFar
    Add-Check "zero-copy encoder" "PASS" ($(if ($openLine) { $openLine } else { "in process" })) `
        "in-process NVENC" "the engine logged its zero-copy session" 0
    Write-Step ("recording for {0} s" -f $Seconds)
    Start-Sleep -Seconds $Seconds
    Write-Step "stopping the recording"
    if (-not (Send-RecordingHotkey)) { throw "SendInput refused the recording hotkey" }
    $script:Numbers.recordStopWall = Now-Ms

    # 5. Wait for the muxer's stop report (the file is finalised), then for the encoder's teardown line.
    $stop = $null
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline) {
        $text = (Read-TextFrom $engineLog $logOffset).Text
        $stop = Get-StopReport $text
        if ($stop) { break }
        Start-Sleep -Milliseconds 250
    }
    if (-not $stop) {
        # The `output stop:` line is newer than some builds (it carries the muxer's frames, drift and
        # drop counters). Without it the file is still evidence: degrade the report-based gates to
        # UNMEASURED instead of failing a run whose file may be perfect.
        Add-Note ("no 'output stop: file …' line matched within 30 s: this build may predate the stop " +
            "report, or the output ended under a different label; the muxer's own counters " +
            "(frames/drift/audio_drops/packets_dropped) are UNMEASURED and the file is probed directly")
        $stop = [pscustomobject]@{
            Found = $false; Path = ""; Status = "unknown"; Outcome = $null; Ended = $null
            Bytes = [long]0; MuxedFrames = $null; Skipped = $null
            DriftMs = $null; AudioDrops = $null; PacketsDropped = $null
        }
    }

    $session = $null
    $deadline = (Get-Date).AddSeconds($SettleAfterStopSec)
    while ((Get-Date) -lt $deadline) {
        $text = (Read-TextFrom $engineLog $logOffset).Text
        $session = Get-SessionStop $text
        if ($session) { break }
        Start-Sleep -Milliseconds 250
    }
    $runText = (Read-TextFrom $engineLog $logOffset).Text

    # 6. Close the app gracefully; an app that survives is a lifecycle failure.
    $script:ClosedByScript = $true
    Write-Step "closing the app"
    $posted = $false
    try { $posted = [bool]$script:App.CloseMainWindow() } catch { }
    if (-not $posted -and $script:AppWindow -ne [IntPtr]::Zero) {
        try {
            [void][FerrousEncProbeNative]::PostMessage($script:AppWindow,
                [FerrousEncProbeNative]::WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
            $posted = $true
        } catch { }
    }
    $exited = $false
    try { $exited = [bool]$script:App.WaitForExit(30000) } catch { $exited = $script:App.HasExited }
    if (-not $exited) {
        $script:ExitForced = $true
        Add-Check "app close" "FAIL" "did not exit in 30 s" "graceful close" "forced stop" 2
        try { Stop-Process -Id $script:AppId -Force -ErrorAction SilentlyContinue } catch { }
        try { $script:App.WaitForExit(10000) | Out-Null } catch { }
    } else {
        Add-Check "app close" "PASS" "exit $($script:App.ExitCode)" "graceful close" "closed by WM_CLOSE"
    }
    try { $script:AppExitCode = $script:App.ExitCode } catch { }

    # 7. Orphans: a new ffmpeg naming this run's folder is a leaked muxer (the file stays open).
    Start-Sleep -Milliseconds 750
    $leaked = @()
    try {
        $now = @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue)
        $folder = $script:RecordFolder.ToLowerInvariant()
        foreach ($process in $now) {
            if ($script:FfmpegBefore -contains $process.ProcessId) { continue }
            $commandLine = [string]$process.CommandLine
            if ($commandLine -and $commandLine.ToLowerInvariant().Contains($folder)) { $leaked += $process }
        }
    } catch { }
    foreach ($process in $leaked) {
        try { Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue } catch { }
    }
    $shells = Get-LiveShellProcesses
    if ($leaked.Count -gt 0 -or $shells.Count -gt 0) {
        Add-Check "no orphan children" "FAIL" ("{0} ffmpeg, {1} shell" -f $leaked.Count, $shells.Count) `
            "0" ("killed {0}" -f (($leaked | ForEach-Object { $_.ProcessId }) -join ", ")) 2
    } else {
        Add-Check "no orphan children" "PASS" "0 ffmpeg, 0 shell" "0" "the run cleaned up after itself"
    }

    # 8. E1: packet timestamps.
    $file = $stop.Path
    if (-not (Test-Path -LiteralPath $file)) {
        $candidates = @(Get-ChildItem -LiteralPath $script:RecordFolder -File -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending)
        if ($candidates.Count -eq 0) { throw "no recording file in $script:RecordFolder" }
        $file = $candidates[0].FullName
        Add-Note ("the stop report named {0}, which does not exist; probing {1}" -f $stop.Path, $file)
    }
    # Give FFmpeg a moment to release the file, then wait for its size to settle.
    $stable = (Get-FileLength $file)
    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 250
        $now = Get-FileLength $file
        if ($now -eq $stable -and $now -gt 0) { break }
        $stable = $now
    }
    $videoPts = Get-FirstPacketPts $file "v:0"
    $audioPts = Get-FirstPacketPts $file "a:0"
    $facts = Get-FileFacts $file
    $videoLast = Get-LastPacketPts $file "v:0"

    $script:File = [ordered]@{
        path = $file
        bytes = (Get-FileLength $file)
        format = $facts.format
        durationSec = Round-Num $facts.durationSec 3
        videoCodec = $facts.videoCodec
        audioCodec = $facts.audioCodec
        videoStreams = $facts.videoStreams
        audioStreams = $facts.audioStreams
        firstVideoPacketPts = Round-Num $videoPts 6
        firstAudioPacketPts = Round-Num $audioPts 6
        videoStartTime = Round-Num $facts.videoStartTime 6
        audioStartTime = Round-Num $facts.audioStartTime 6
        lastVideoPacketPts = Round-Num $videoLast 3
        videoTimelineSec = if ($null -ne $videoLast -and $null -ne $videoPts) {
            Round-Num ($videoLast - $videoPts) 3
        } else { $null }
        videoPackets = $facts.videoPackets
    }
    $script:Report = [ordered]@{
        status = $stop.Status
        outcome = $stop.Outcome
        ended = $stop.Ended
        muxerFrames = $stop.MuxedFrames
        muxerBytes = $stop.Bytes
        muxerSkipped = $stop.Skipped
        driftMs = Round-Num $stop.DriftMs 1
        audioDrops = $stop.AudioDrops
        packetsDropped = $stop.PacketsDropped
        encoderFrames = if ($session) { $session.Frames } else { $null }
        encoderRepeats = if ($session) { $session.Repeats } else { $null }
        encoderSkipped = if ($session) { $session.Skipped } else { $null }
        encoderSession = if ($session) { $session.Hash } else { $null }
    }

    Write-Host ("    first video pts {0} s, first audio pts {1} s" -f
        ($(if ($null -ne $videoPts) { "{0:F6}" -f $videoPts } else { "n/a" })),
        ($(if ($null -ne $audioPts) { "{0:F6}" -f $audioPts } else { "n/a" })))
    $vOk = ($null -ne $videoPts) -and ([Math]::Abs($videoPts) -le $E1VideoToleranceSec)
    $aOk = ($null -ne $audioPts) -and ([Math]::Abs($audioPts) -le $E1AudioToleranceSec)
    Add-Check "E1 first video pts" $(if ($vOk) { "PASS" } else { "FAIL" }) `
        ("{0:F6} s" -f $videoPts) ("|pts| <= {0:F6} s" -f $E1VideoToleranceSec) `
        ($(if ($vOk) { "the picture starts at 0 (the ES offset was 0.5 s; FFmpeg re-bases it)" }
            else { "the video does not start at 0" })) 4
    if ($facts.audioStreams -ge 1) {
        Add-Check "E1 first audio pts" $(if ($aOk) { "PASS" } else { "FAIL" }) `
            ("{0:F6} s" -f $audioPts) ("|pts| <= {0:F6} s (one AAC frame)" -f $E1AudioToleranceSec) `
            ($(if ($aOk) { "first audio packet at 0 apart from the AAC priming" } else { "audio does not start at 0" })) 4
        $offset = if ($null -ne $videoPts -and $null -ne $audioPts) { $videoPts - $audioPts } else { $null }
        if ($null -ne $offset) {
            Add-Check "E1 A/V start offset" $(if ([Math]::Abs($offset) -le $E1AudioToleranceSec) { "PASS" } else { "FAIL" }) `
                ("{0:F6} s" -f $offset) ("|offset| <= {0:F6} s" -f $E1AudioToleranceSec) `
                "video and audio start together in the container" 4
        }
    } elseif ($AllowNoAudio) {
        Unmeasured "E1 first audio pts" "the recording has no audio stream (-AllowNoAudio)"
    } else {
        Add-Check "E1 first audio pts" "FAIL" "no audio stream" "one audio stream" `
            "the shipping shape records audio; pass -AllowNoAudio for a video-only machine" 4
    }

    # 9. E3: the tail.
    $muxedFrames = $stop.MuxedFrames
    $muxedGap = if ($null -ne $script:Report.encoderFrames -and $null -ne $muxedFrames) {
        [long]$script:Report.encoderFrames - [long]$muxedFrames
    } else { $null }
    $fileGap = if ($null -ne $muxedFrames -and $null -ne $facts.videoPackets) {
        [long]$muxedFrames - [long]$facts.videoPackets
    } else { $null }
    if ($null -eq $session) {
        Unmeasured "E3 encoder - muxer frames" `
            "no 'GPU encoder session ... stopped (N frames' line within $SettleAfterStopSec s; the encoder count is unknown"
    } elseif ($null -eq $muxedFrames) {
        # No stop report: compare the encoder's own count with the file, which is the same gate with
        # the muxer's counter missing (the file *is* what the muxer wrote).
        if ($null -ne $facts.videoPackets) {
            $gap = [long]$session.Frames - [long]$facts.videoPackets
            Add-Check "E3 encoder - file frames" $(if ($gap -eq $E3GapFrames) { "PASS" } else { "FAIL" }) `
                ("{0} (encoder {1}, file {2})" -f $gap, $session.Frames, $facts.videoPackets) `
                "0 frames" "encoder count vs the file (the muxer's counter is unavailable)" 5
        } else {
            Add-Check "E3 encoder - file frames" "FAIL" "unreadable" "0" `
                "ffprobe could not count the file's video packets" 5
        }
    } else {
        Add-Check "E3 encoder - muxer frames" $(if ($muxedGap -eq $E3GapFrames) { "PASS" } else { "FAIL" }) `
            ("{0} (encoder {1}, muxed {2})" -f $muxedGap, $session.Frames, $muxedFrames) `
            "0 frames" "the encoder's tail reached the muxer" 5
    }
    if ($null -eq $muxedFrames) {
        Unmeasured "E3 muxer - file packets" "no stop report: the muxer's own frame count is unavailable"
    } elseif ($null -eq $facts.videoPackets) {
        Add-Check "E3 muxer - file packets" "FAIL" "unreadable" "0" "ffprobe could not count the file's video packets" 5
    } else {
        Add-Check "E3 muxer - file packets" $(if ($fileGap -eq 0) { "PASS" } else { "FAIL" }) `
            ("{0} (muxed {1}, file {2})" -f $fileGap, $muxedFrames, $facts.videoPackets) "0 packets" `
            "the file holds every packet the muxer wrote" 5
    }
    $warnings = Get-FlushWarnings $runText
    if ($warnings.Count -gt 0) {
        Add-Note ("the engine logged flush warnings: {0}" -f (($warnings | Select-Object -Unique) -join "; "))
    }

    # E3b: the timeline, against the video (the S2 finding), plus the engine's own drift.
    $windowSec = if ($script:Numbers.recordStopWall -gt 0 -and $script:Numbers.recordStartWall -gt 0) {
        ($script:Numbers.recordStopWall - $script:Numbers.recordStartWall) / 1000.0
    } else { [double]$Seconds }
    $script:Numbers.windowSeconds = $windowSec
    $duration = $script:File.videoTimelineSec
    if ($null -ne $duration) {
        $dev = [Math]::Abs($duration - $windowSec) / [Math]::Max(1, $windowSec) * 100.0
        Add-Check "E3b video duration" $(if ($dev -le $MaxDurationDeviationPct) { "PASS" } else { "FAIL" }) `
            ("{0:F2} s vs {1:F2} s window ({2:F1} %); {3} s requested" -f $duration, $windowSec, $dev, $Seconds) `
            ("<= {0} %" -f $MaxDurationDeviationPct) "the video timeline covers the recorded window" 5
    } else {
        Add-Check "E3b video duration" "FAIL" "no packet pts" "timeline" "the file has no readable video packets" 5
    }
    if ($null -ne $stop.DriftMs) {
        Add-Check "E3b stop-report drift" $(if ([Math]::Abs($stop.DriftMs) -le $MaxDriftMs) { "PASS" } else { "FAIL" }) `
            ("{0:F1} ms" -f $stop.DriftMs) ("|drift| <= {0} ms" -f $MaxDriftMs) `
            "the engine's own video-minus-audio figure" 5
    } else {
        Unmeasured "E3b stop-report drift" "the stop report carried no drift (video-only, or no audio reached the muxer)"
    }
    if ($null -ne $muxedFrames -and $stop.Bytes -ne (Get-FileLength $file)) {
        Add-Note ("the stop report's bytes ({0}) differ from the file on disk ({1})" -f
            $stop.Bytes, (Get-FileLength $file))
    }

    # 10. Dropped work.
    if ($null -eq $stop.AudioDrops) {
        Unmeasured "drops audio_drops" $(if ($stop.Found) {
                "the stop line carries no audio_drops field (this build's line predates it)"
            } else {
                "no 'output stop:' line matched, so the audio drop counter is unavailable"
            })
    } else {
        Add-Check "drops audio_drops" $(if ($stop.AudioDrops -eq 0) { "PASS" } else { "FAIL" }) `
            ("{0} chunk(s)" -f $stop.AudioDrops) "0" "a dropped chunk is audible silence (or a hole)" 6
    }
    if ($null -eq $stop.PacketsDropped) {
        Unmeasured "drops packets_dropped" $(if ($stop.Found) {
                "the stop line carries no packets_dropped field (a pre-E4 build; the file is probed directly)"
            } else {
                "no 'output stop:' line matched, so the encoded-packet drop counter is unavailable"
            })
    } else {
        Add-Check "drops packets_dropped" $(if ($stop.PacketsDropped -eq 0) { "PASS" } else { "FAIL" }) `
            ("{0} packet(s)" -f $stop.PacketsDropped) "0" "a dropped encoded packet is a hole in the file" 6
    }

    # 11. The 4K row.
    if ($Skip4k) {
        Unmeasured "4K row" "skipped (-Skip4k)"
    } else {
        Write-Step "4K row: render_bench encode4k ($BenchSeconds s)"
        $script:Bench = Invoke-BenchRow $script:BenchJson
        $bench = $script:Bench
        if (-not $bench.ran -or $bench.error) {
            Add-Check "4K row" "FAIL" "did not run" "one encode4k row" $bench.error 7
        } else {
            $compose = if ($null -ne $bench.composeWidth) { "$($bench.composeWidth)x$($bench.composeHeight)" } else { "?" }
            $expected = ($bench.composeWidth -eq 3840 -and $bench.composeHeight -eq 2160) -or
            ($bench.composeWidth -eq 1920 -and $bench.composeHeight -eq 1080)
            Add-Check "4K compose" $(if ($expected) { "PASS" } else { "FAIL" }) $compose `
                "3840x2160 (pre-E2) or 1920x1080 (post-E2)" `
                ($(if ($bench.composeWidth -eq 3840) { "still composing at base: E2 has not landed" }
                    else { "composing at the output size: E2 landed" })) 7
            Add-Check "4K sessions" $(if ($bench.sessions -eq 1) { "PASS" } else { "FAIL" }) `
                ("{0}" -f $bench.sessions) "1" "one NVENC session for one output" 7
            $slotOk = ($null -ne $bench.slotCopiesPerFrame) -and
            ([Math]::Abs([double]$bench.slotCopiesPerFrame - 1.0) -le 0.05)
            Add-Check "4K slot copies/frame" $(if ($slotOk) { "PASS" } else { "FAIL" }) `
                ("{0}" -f $bench.slotCopiesPerFrame) "1.000 (+-0.05)" "one canvas -> slot copy per group per frame" 7
            $expectEncoder = if ($bench.composeWidth -eq 3840) { $Expected4kEncoderMiB } else { $Expected1080EncoderMiB }
            $encOk = ($null -ne $bench.vramEncoderMiB) -and
            ([Math]::Abs([double]$bench.vramEncoderMiB - $expectEncoder) -le $expectEncoder * $VramTolerancePct / 100.0)
            Add-Check "4K vram encoder" $(if ($encOk) { "PASS" } else { "FAIL" }) `
                ("{0} MiB" -f $bench.vramEncoderMiB) ("{0:F2} MiB +-{1} %" -f $expectEncoder, $VramTolerancePct) `
                ("canvas slots when composing at {0}" -f $compose) 7
            Unmeasured "4K vram nv12" ("recorded: {0} MiB (the live profile's pool; not a gate)" -f $bench.vramNv12MiB)
            if ($bench.shape) { Write-Host ("    {0}" -f $bench.shape) -ForegroundColor DarkGray }
            if ($bench.printed) { Write-Host ("    {0}" -f $bench.printed) -ForegroundColor DarkGray }
        }
    }
}
catch {
    $script:Fatal = $_.Exception.Message
    Add-Check "probe" "FAIL" "exception" "completed" $script:Fatal 1
}
finally {
    if ($script:AppId -gt 0) {
        try {
            if (-not $script:App.HasExited) {
                try { $script:App.CloseMainWindow() | Out-Null } catch { }
                if (-not $script:App.WaitForExit(15000)) {
                    Stop-Process -Id $script:AppId -Force -ErrorAction SilentlyContinue
                    $script:ExitForced = $true
                }
            }
        } catch { }
    }
    # Never leave a muxer from this run behind (a second sweep, after the app is gone).
    try {
        $now = @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue)
        $folder = $script:RecordFolder.ToLowerInvariant()
        foreach ($process in $now) {
            if ($script:FfmpegBefore -contains $process.ProcessId) { continue }
            $commandLine = [string]$process.CommandLine
            if ($commandLine -and $commandLine.ToLowerInvariant().Contains($folder)) {
                try { Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue } catch { }
                Add-Note ("killed a leftover muxer (pid {0})" -f $process.ProcessId)
            }
        }
    } catch { }
}

$script:Numbers.wallSeconds = ((Now-Ms) - $script:Started) / 1000.0
$verdict = if ($script:Fail -eq 0 -and $script:Checks.Count -gt 0 -and -not $script:Fatal) { "PASS" } else { "FAIL" }
$exit = if ($verdict -eq "PASS") { 0 } else { [Math]::Max(1, $script:Fail) }
if ($verdict -eq "FAIL" -and $script:Fail -eq 0) { $exit = 8 }

try {
    $paths = Write-Reports $verdict $exit
    Write-Host ""
    Write-Host ("report: {0}" -f $paths.Md)
    Write-Host ("json:   {0}" -f $paths.Json)
} catch {
    Write-Host ("internal: could not write the report: {0}" -f $_.Exception.Message) -ForegroundColor Red
    if ($exit -eq 0) { $exit = 8 }
    $verdict = "FAIL"
}

try { Clear-PassArtifacts $verdict } catch { }
Write-Host ""
if ($verdict -eq "PASS") {
    Write-Host ("RESULT=PASS ({0} gates, {1:F1} s)" -f $script:Checks.Count, $script:Numbers.wallSeconds) -ForegroundColor Green
} else {
    $failed = @($script:Checks | Where-Object { $_.Status -eq "FAIL" } | ForEach-Object { $_.Name })
    Write-Host ("RESULT=FAIL ({0})" -f ($failed -join "; ")) -ForegroundColor Red
}
exit $exit

