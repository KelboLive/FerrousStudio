# Ferrous A/V soak test.
#
# Launches a Ferrous build against an isolated copy of a config, records a
# deterministic test scene for N minutes (default 30), stops it the same way a
# user would (the app's own global hotkey), then uses ffprobe to report:
#
#   - container duration
#   - video stream duration, fps, frame count
#   - audio stream duration
#   - start/end PTS for video and audio
#   - A/V duration delta
#   - file size
#   - missing frames: packet count vs the duration x fps expectation, plus the
#     largest PTS gap (a gap is a hole, not just a short tail)
#
# Two shells are supported:
#
#   -Shell egui (the shipping app): writes an isolated profiles/Default.json and
#   collections/Default.json (deterministic test scene) and starts recording
#   through the hotkey in that profile.
#
#   -Shell qt (the Qt shell): the Qt shell does NOT read profiles, active.json or
#   a settings document from disk. EngineBridge starts the engine with the
#   compiled Settings::default() and applies ferrous_engine_settings_json back;
#   so the recording uses the engine defaults: the default "Scene" with a
#   Display Capture source, desktop/mic audio, 1920x1080@60, libx264 quality 20,
#   MKV in the engine's default recording folder (the Videos known folder),
#   named with the default "%Y-%m-%d %H-%M-%S" pattern. The script therefore
#   polls that folder for a new .mkv/.mp4 and moves the finished file to
#   -Output. FERROUS_CONFIG_DIR (preset store) and FERROUS_LOG_DIR (engine log)
#   are pointed at the temp work folder; the shell's own AppData folder
#   (%APPDATA%\Ferrous\Ferrous Studio Qt Shell: dock layout, WebView2 profile)
#   is not touched by the soak.
#
# -Shell auto (default) picks qt when the -Exe is/contains ferrous_qt, otherwise
# egui. The live profile is never modified: -ConfigDir is only a source that is
# copied to %TEMP%. The app is always stopped before the script exits, even on
# failure. Only the pid this script started is ever killed.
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
# Exit codes:
#   0  pass
#   1  setup/launch error (bad exe/config/output, another Ferrous, no window)
#   2  recording is shorter than the requested duration
#   3  A/V duration delta is above -AvDeltaSec
#   4  missing frames above -MaxMissingPct, or -FailOnGaps found a PTS hole
#   5  recording never started, stayed at 0 bytes, did not stop cleanly, or has
#      no audio stream
#   6  ffprobe could not read the recording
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
$script:ActualRecording = $null
$script:IsolatedConfig = $null
$script:KeepArtifacts = [bool]$Keep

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
    public static extern uint SendInput(uint nInputs, INPUT[] inputs, int cbSize);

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

function Stop-OwnApp {
    if (-not $script:AppProcess) { return }
    try {
        $script:AppProcess.Refresh()
        if ($script:AppProcess.HasExited) { return }
        Write-Step "closing Ferrous (pid $($script:AppPid))"
        [void]$script:AppProcess.CloseMainWindow()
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
    }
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
    $maxGap = 0.0
    if ($NominalStep -gt 0) {
        $limit = $NominalStep * 1.5
        for ($i = 1; $i -lt $times.Count; $i++) {
            $delta = $times[$i] - $times[$i - 1]
            if ($delta -gt $limit) {
                $gapCount++
                if ($delta -gt $maxGap) { $maxGap = $delta }
            }
        }
    }
    return [pscustomobject]@{
        Count   = $times.Count
        Start   = $times[0]
        LastPts = $times[$times.Count - 1]
        GapCount = $gapCount
        MaxGap  = $maxGap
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

    $videoDuration = $null
    $videoFps = $null
    $videoStart = $null
    $videoEnd = $null
    $videoPackets = $null
    $missingFrames = $null
    $gapCount = $null
    $maxGap = $null
    $expectedFrames = $null
    $nbFrames = $null

    if ($v) {
        $videoFps = Convert-Rate ([string]$v.avg_frame_rate)
        if ($null -eq $videoFps) { $videoFps = Convert-Rate ([string]$v.r_frame_rate) }
        $videoDuration = Get-StreamDuration $v
        $videoStart = Convert-DurationText ([string]$v.start_time)

        if ($videoFps -and $videoFps -gt 0) {
            $span = Get-PacketSpan $Path "v:0" (1.0 / $videoFps)
            if ($span) {
                $videoPackets = $span.Count
                if ($null -eq $videoStart) { $videoStart = $span.Start }
                $videoEnd = $span.LastPts + (1.0 / $videoFps)
                if ($null -eq $videoDuration) { $videoDuration = $videoEnd - $span.Start }
                $gapCount = $span.GapCount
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
        }
        if ($null -ne $videoDuration -and $videoFps -and $videoFps -gt 0) {
            $expectedFrames = [int64][Math]::Round($videoDuration * $videoFps)
            if ($null -ne $videoPackets) {
                $missingFrames = [Math]::Max(0, $expectedFrames - [int64]$videoPackets)
            }
        }
        if ($null -ne $videoStart -and $null -ne $videoDuration) {
            $videoEnd = $videoStart + $videoDuration
        }
    }

    $audioDuration = $null
    $audioStart = $null
    $audioEnd = $null
    if ($a) {
        $audioDuration = Get-StreamDuration $a
        $audioStart = Convert-DurationText ([string]$a.start_time)
        $span = Get-PacketSpan $Path "a:0" 0
        if ($span) {
            if ($null -eq $audioStart) { $audioStart = $span.Start }
            if ($null -eq $audioDuration) { $audioDuration = $span.LastPts - $span.Start }
            $audioEnd = $span.LastPts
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
        ContainerDuration = $containerDuration
        VideoDuration     = $videoDuration
        VideoFps          = $videoFps
        VideoFrames       = $videoPackets
        VideoExpected     = $expectedFrames
        VideoStart        = $videoStart
        VideoEnd          = $videoEnd
        AudioDuration     = $audioDuration
        AudioStart        = $audioStart
        AudioEnd          = $audioEnd
        AvDelta           = $avDelta
        StartDelta        = $startDelta
        MissingFrames     = $missingFrames
        GapCount          = $gapCount
        MaxGap            = $maxGap
    }
}

# ---------------------------------------------------------------------------
# Preflight.
# ---------------------------------------------------------------------------
$ExePath = Get-FullPath $Exe $RepoRoot
$script:Ffprobe = Find-Tool "ffprobe" (Join-Path $RepoRoot "dist\ffprobe.exe")
$Ffmpeg = Find-Tool "ffmpeg" (Join-Path $RepoRoot "dist\ffmpeg.exe")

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

    if ($HotkeySpec) {
        Write-Host ("[ok]   hotkey: {0} (VK 0x{1:X2}, Ctrl={2} Alt={3} Shift={4})" -f
            $HotkeySpec.Chord, $HotkeySpec.Vk, $HotkeySpec.Ctrl, $HotkeySpec.Alt, $HotkeySpec.Shift)
    } else {
        $fails.Add($HotkeyError)
        Write-Host ("[FAIL] hotkey: {0}" -f $HotkeyError) -ForegroundColor Red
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
    # -Force, clear every match so the new run can never detect the old one.
    $oldMatches = @(Get-ChildItem -LiteralPath $outDir -File -Force -ErrorAction SilentlyContinue |
        Where-Object { Test-RecordingName $_.Name $safeStem $ext })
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
if ($ShellMode -eq "egui") {
    Add-Report ("config:    {0} (copied from {1})" -f $WorkDir, $ConfigDir)
    Add-Report ("scene:     {0}" -f $scenePath)
    Add-Report ("expected:  {0} min at {1}x{2}, {3} fps, {4}" -f $Minutes, $Width, $Height, $Fps, $Encoder)
} else {
    Add-Report ("config:    {0} (isolated preset store + engine log; no profile is read)" -f $WorkDir)
    Add-Report ("scene:     engine default (Scene / Display Capture, desktop + mic audio)")
    Add-Report ("encoding:  engine default (libx264 quality 20, 1920x1080@60, MKV)")
    Add-Report ("record dir: {0}" -f $recordDir)
    Add-Report ("expected:  {0} min (recorded with the Qt shell defaults)" -f $Minutes)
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
    if ($ShellMode -eq "qt") {
        # Keep the engine's rotating log inside the work folder, and capture the
        # Qt shell's own qInfo/qWarning lines (hotkey registration) when the
        # platform allows a redirected stderr. The GUI subsystem has no console,
        # so Qt otherwise sends qInfo to OutputDebugString only.
        $appEnv.FERROUS_LOG_DIR = $script:QtLogDir
        $appEnv.QT_ASSUME_STDERR_HAS_CONSOLE = "1"
        $startParams.RedirectStandardError = $script:QtStdErr
        $startParams.RedirectStandardOutput = $script:QtStdOut
        $logPath = Join-Path $script:QtLogDir "ferrous-studio.log"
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

    # Count down in short steps so Ctrl+C and an unexpected app exit are noticed.
    $duration = [TimeSpan]::FromMinutes($Minutes)
    $remaining = $duration
    while ($remaining.TotalSeconds -gt 0) {
        $slice = [Math]::Min(10, $remaining.TotalSeconds)
        Start-Sleep -Seconds $slice
        $remaining = $remaining.Subtract([TimeSpan]::FromSeconds($slice))
        $script:AppProcess.Refresh()
        if ($script:AppProcess.HasExited) {
            throw ("Ferrous exited while recording (code {0}); see {1}" -f
                $script:AppProcess.ExitCode, $logPath)
        }
    }

    Write-Step ("sending {0} to stop recording" -f $HotkeySpec.Chord)
    $ok = [FerrousSoakNative]::SendHotkey($HotkeySpec.Vk, $HotkeySpec.Ctrl, $HotkeySpec.Alt, $HotkeySpec.Shift)
    $recordingStop = Get-Date

    # Finalising can take a few seconds. Usually the stop hotkey finalises it;
    # closing the app is the fallback if that did not happen.
    if ($ShellMode -eq "egui") {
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

function Fmt-Sec($Value) {
    if ($null -eq $Value) { return "n/a" }
    return ("{0:F3} s" -f [double]$Value)
}
function Fmt-Num($Value, [string]$Format) {
    if ($null -eq $Value) { return "n/a" }
    return ($Format -f [double]$Value)
}

Add-Report ""
Add-Report "--- ffprobe ---"
Add-Report ("file:                 {0}" -f $Output)
Add-Report ("size:                 {0:N0} bytes ({1:N2} MiB)" -f $fileInfo.Length, ($fileInfo.Length / 1MB))
Add-Report ("container duration:   {0}" -f (Fmt-Sec $probe.ContainerDuration))
Add-Report ("video duration:       {0}" -f (Fmt-Sec $probe.VideoDuration))
Add-Report ("video fps:            {0}" -f (Fmt-Num $probe.VideoFps "{0:F3}"))
Add-Report ("video frames:         {0}" -f $(if ($null -ne $probe.VideoFrames) { $probe.VideoFrames } else { "n/a" }))
Add-Report ("expected frames:      {0}" -f $(if ($null -ne $expectedFrames) { $expectedFrames } else { "n/a" }))
Add-Report ("missing frames:       {0} ({1:F3}% of expected)" -f
    $(if ($null -ne $probe.MissingFrames) { $probe.MissingFrames } else { "n/a" }), $missingPct)
Add-Report ("PTS gaps > 1.5 frame: {0}" -f $(if ($null -ne $probe.GapCount) { $probe.GapCount } else { "n/a" }))
Add-Report ("largest PTS gap:      {0}" -f (Fmt-Sec $probe.MaxGap))
Add-Report ("video start / end:    {0} / {1}" -f (Fmt-Sec $probe.VideoStart), (Fmt-Sec $probe.VideoEnd))
Add-Report ("audio duration:       {0}" -f (Fmt-Sec $probe.AudioDuration))
Add-Report ("audio start / end:    {0} / {1}" -f (Fmt-Sec $probe.AudioStart), (Fmt-Sec $probe.AudioEnd))
Add-Report ("A/V duration delta:   {0}" -f (Fmt-Sec $probe.AvDelta))
Add-Report ("A/V start offset:     {0}" -f (Fmt-Sec $probe.StartDelta))
Add-Report ("measured wall clock:  {0}" -f (Fmt-Sec $measuredSeconds))
Add-Report ""

# ---------------------------------------------------------------------------
# Verdict.
# ---------------------------------------------------------------------------
$failures = [System.Collections.Generic.List[string]]::new()
$warnings = [System.Collections.Generic.List[string]]::new()

$primaryDuration = $probe.VideoDuration
if ($null -eq $primaryDuration) { $primaryDuration = $probe.ContainerDuration }
$shortBy = $null
if ($null -ne $primaryDuration) {
    $shortBy = $measuredSeconds - $primaryDuration
    if ($shortBy -gt $DurationToleranceSec) {
        $failures.Add(("recording is {0:F1} s short of the {1:F1} s measurement window (tolerance {2:F1} s)" -f
            $shortBy, $measuredSeconds, $DurationToleranceSec))
    }
}
if ($null -ne $probe.ContainerDuration -and $null -ne $probe.VideoDuration) {
    $muxGap = [Math]::Abs($probe.ContainerDuration - $probe.VideoDuration)
    if ($muxGap -gt [Math]::Max($DurationToleranceSec, 2.0)) {
        $warnings.Add(("container duration differs from video by {0:F1} s" -f $muxGap))
    }
}

if ($null -eq $probe.AudioDuration) {
    if (-not $AllowVideoOnly) {
        $failures.Add("no audio stream/duration; pass -AllowVideoOnly to accept a video-only file")
    }
} elseif ($null -ne $probe.AvDelta) {
    if ([Math]::Abs($probe.AvDelta) -gt $AvDeltaSec) {
        $failures.Add(("A/V duration delta {0:F3} s exceeds {1:F3} s" -f $probe.AvDelta, $AvDeltaSec))
    }
}

if ($MaxMissingPct -gt 0 -and $null -ne $probe.MissingFrames) {
    if ($missingPct -gt $MaxMissingPct) {
        $failures.Add(("missing frames {0:F3}% exceeds the {1:F3}% budget" -f $missingPct, $MaxMissingPct))
    }
}
if ($FailOnGaps -and $probe.GapCount -and $probe.GapCount -gt 0) {
    $failures.Add(("found {0} PTS gap(s); largest {1:F3} s" -f $probe.GapCount, $probe.MaxGap))
}
if ($null -ne $shortBy -and $shortBy -gt 0 -and $shortBy -le $DurationToleranceSec) {
    $warnings.Add(("recording ended {0:F2} s before the wall clock (within tolerance)" -f $shortBy))
}

foreach ($w in $warnings) { Add-Report ("WARN: {0}" -f $w) }

if ($failures.Count -eq 0) {
    Add-Report "RESULT: PASS"
    $script:Status = 0
} else {
    Add-Report "RESULT: FAIL"
    foreach ($f in $failures) { Add-Report ("reason: {0}" -f $f) }
    if ($failures[0] -match 'short of the') { $script:Status = 2 }
    elseif ($failures[0] -match 'A/V duration delta') { $script:Status = 3 }
    elseif ($failures[0] -match 'missing frames|PTS gap') { $script:Status = 4 }
    elseif ($failures[0] -match 'no audio') { $script:Status = 5 }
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
