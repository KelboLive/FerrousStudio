# Ferrous Game Capture GPU trace (repeatable).
#
# Prepares an isolated copy of the Release Candidate config, replaces its scene
# collection with one "Game Capture" source (WGC window capture with auto
# follow), launches target\release\ferrous.exe against that config, resizes the
# client to 1280x760, samples GPU engines with tools/gpu-watch.ps1 for 60 s,
# writes the CSV + summary, then closes the app.
#
# This is a *window* capture trace (Ferrous Game Capture == WGC window capture,
# not an OBS-style graphics hook). It does not touch the monitor mode, HDR,
# the real profile, or anything outside %TEMP%. Run it when the GPU is idle.
#
# The scene is written with `program: ""` (auto-follow). If no -Program and no
# -Title are given, a deterministic borderless 2560x1440 stand-in window is
# started first (tools\standin-1440p.ps1), titled "Ferrous 1440p Stand-in", so
# the trace never needs a real game. With -Program/-Title you can point it at
# an external window instead (for example a maximised/full-screen terminal).
#
# Usage:
#   pwsh -File tools/game-capture-trace.ps1
#   pwsh -File tools/game-capture-trace.ps1 -Seconds 120 -Warn3D 25
#   pwsh -File tools/game-capture-trace.ps1 -Program "game.exe" -Title "My Game"
#   pwsh -File tools/game-capture-trace.ps1 -Title "Ferrous 1440p Stand-in"
#   pwsh -File tools/game-capture-trace.ps1 -NoStandIn            # real game, auto-detect
#   pwsh -File tools/game-capture-trace.ps1 -DryRun               # config only, no app
#
# Exit codes:
#   0  trace completed (or -DryRun wrote the config)
#   1  preflight/setup error (missing exe, wrong refresh rate, another Ferrous,
#      the app/window did not start, or the wrong window would be captured)
#   2  gpu-watch reported the 3D engine above -Warn3D
#
# Output defaults to %TEMP%\ferrous-game-trace-<timestamp>\
#   gpu.csv          per-sample, per-engine utilisation (from gpu-watch.ps1)
#   summary.txt      gpu-watch summary + run header
#   ferrous-studio.log  copy of the isolated app log, if it exists
#
# Config defaults:
#   source: %TEMP%\ferrous-rc-config   (copied, never modified)
#   target: %TEMP%\ferrous-game-config (deleted and recreated each run)

#Requires -Version 7.0

[CmdletBinding()]
param(
    # Game Capture program (exe name, e.g. "game.exe"). Empty = auto-follow.
    [string]$Program = "",

    # Window title substring used to pick/verify an external stand-in window.
    # With an empty -Program, the window's process exe becomes the program.
    [string]$Title = "",

    [ValidateRange(2, 3600)]
    [int]$Seconds = 60,

    [ValidateRange(1, 60)]
    [int]$Interval = 2,

    # Borderless stand-in size; 0 = the primary monitor's current resolution.
    [int]$Width = 0,
    [int]$Height = 0,

    # Stand-in damage rate. 60 matches the capture standard; 30 is cheaper.
    [ValidateRange(1, 240)]
    [int]$StandInFps = 60,

    # Ferrous client area after launch (the baseline uses 1280x760).
    [ValidateRange(640, 3840)]
    [int]$ClientWidth = 1280,
    [ValidateRange(480, 2160)]
    [int]$ClientHeight = 760,

    [string]$ConfigSource = (Join-Path $env:TEMP "ferrous-rc-config"),
    [string]$ConfigDir = (Join-Path $env:TEMP "ferrous-game-config"),
    [string]$OutDir = "",

    # Do not start the built-in stand-in. With no -Program/-Title this leaves
    # Game Capture auto-detecting a real full-screen/borderless app.
    [switch]$NoStandIn,

    # Force-start the built-in stand-in even when -Title is set.
    [switch]$StandIn,

    # gpu-watch exits 2 if 3D average or max exceeds this; 0 = no check.
    [double]$Warn3D = 0,

    # Also log capture delivered/accepted rates and the perf breakdown.
    [switch]$CaptureStats,

    # Require the primary display at this refresh rate (0 = do not check).
    [int]$RequireHz = 240,
    [switch]$AllowOtherRefresh,

    # Allow another ferrous.exe to be running (not recommended).
    [switch]$Force,

    # Prepare the config and print the scene, then exit without launching.
    [switch]$DryRun,

    # Leave the app and stand-in running after the measurement.
    [switch]$KeepOpen
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$ExePath = Join-Path $RepoRoot "target\release\ferrous.exe"
$WatchScript = Join-Path $PSScriptRoot "gpu-watch.ps1"
$StandInScript = Join-Path $PSScriptRoot "standin-1440p.ps1"
$StandInTitle = "Ferrous 1440p Stand-in"
$PwshPath = (Get-Command pwsh -ErrorAction Stop).Source
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Get-FullPath([string]$Path) {
    return [System.IO.Path]::GetFullPath($Path)
}

function Reset-TempDir([string]$Path) {
    $full = Get-FullPath $Path
    $temp = Get-FullPath $env:TEMP
    if (-not $full.StartsWith($temp + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "refusing to delete a config dir outside %TEMP%: $full"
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
    $json = $Value | ConvertTo-Json -Depth $Depth
    [System.IO.File]::WriteAllText($Path, $json, $Utf8NoBom)
}

# ---------------------------------------------------------------------------
# Win32 helpers: window lookup, foreground, client resize.
# ---------------------------------------------------------------------------

$nativeSource = @'
using System;
using System.Text;
using System.Runtime.InteropServices;

public static class FerrousTraceNative
{
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc callback, IntPtr lParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowTextW(IntPtr hWnd, StringBuilder text, int maxCount);
    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")]
    public static extern bool GetClientRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("user32.dll")]
    public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int command);
}
'@

if (-not ("FerrousTraceNative" -as [type])) {
    Add-Type -TypeDefinition $nativeSource -Language CSharp
}

$script:WindowList = $null

function Get-VisibleWindows {
    $script:WindowList = [System.Collections.Generic.List[object]]::new()
    $callback = {
        param([IntPtr]$hWnd, [IntPtr]$lParam)

        if ([FerrousTraceNative]::IsWindowVisible($hWnd)) {
            $text = [System.Text.StringBuilder]::new(512)
            [void][FerrousTraceNative]::GetWindowTextW($hWnd, $text, 512)
            if ($text.Length -gt 0) {
                $rect = New-Object FerrousTraceNative+RECT
                [void][FerrousTraceNative]::GetWindowRect($hWnd, [ref]$rect)
                $processId = [uint32]0
                [void][FerrousTraceNative]::GetWindowThreadProcessId($hWnd, [ref]$processId)
                $process = Get-Process -Id $processId -ErrorAction SilentlyContinue
                $script:WindowList.Add([pscustomobject]@{
                    Handle      = $hWnd
                    Title       = $text.ToString()
                    ProcessId   = $processId
                    ProcessName = if ($process) { $process.ProcessName } else { "" }
                    Path        = if ($process) { $process.Path } else { $null }
                    Left        = $rect.Left
                    Top         = $rect.Top
                    Width       = $rect.Right - $rect.Left
                    Height      = $rect.Bottom - $rect.Top
                })
            }
        }
        return $true
    }
    [void][FerrousTraceNative]::EnumWindows($callback, [IntPtr]::Zero)
    return $script:WindowList
}

function Find-WindowByTitle([string]$Substring) {
    return Get-VisibleWindows |
        Where-Object { $_.Title.IndexOf($Substring, [System.StringComparison]::OrdinalIgnoreCase) -ge 0 } |
        Sort-Object { $_.Width * $_.Height } -Descending |
        Select-Object -First 1
}

function Find-WindowByProcess([int]$ProcessId) {
    return Get-VisibleWindows |
        Where-Object { $_.ProcessId -eq $ProcessId } |
        Sort-Object { $_.Width * $_.Height } -Descending |
        Select-Object -First 1
}

function Resize-Client([IntPtr]$Handle, [int]$Width, [int]$Height) {
    $outer = New-Object FerrousTraceNative+RECT
    $client = New-Object FerrousTraceNative+RECT
    # SW_RESTORE: clear a maximized state eframe may have restored.
    [void][FerrousTraceNative]::ShowWindow($Handle, 9)
    for ($attempt = 0; $attempt -lt 3; $attempt++) {
        [void][FerrousTraceNative]::GetWindowRect($Handle, [ref]$outer)
        [void][FerrousTraceNative]::GetClientRect($Handle, [ref]$client)
        $nonClientWidth = ($outer.Right - $outer.Left) - ($client.Right - $client.Left)
        $nonClientHeight = ($outer.Bottom - $outer.Top) - ($client.Bottom - $client.Top)
        $targetOuterWidth = $Width + $nonClientWidth
        $targetOuterHeight = $Height + $nonClientHeight
        if (($outer.Right - $outer.Left) -eq $targetOuterWidth -and
            ($outer.Bottom - $outer.Top) -eq $targetOuterHeight) {
            break
        }
        # SWP_NOZORDER (0x0004) | SWP_NOACTIVATE (0x0010): move to a visible
        # corner on the primary monitor, but do not steal focus.
        [void][FerrousTraceNative]::SetWindowPos(
            $Handle, [IntPtr]::Zero, 80, 80, $targetOuterWidth, $targetOuterHeight,
            [uint32]0x0014)
        Start-Sleep -Milliseconds 150
    }

    [void][FerrousTraceNative]::GetClientRect($Handle, [ref]$client)
    $actualWidth = $client.Right - $client.Left
    $actualHeight = $client.Bottom - $client.Top
    return [pscustomobject]@{ Width = $actualWidth; Height = $actualHeight }
}

# ---------------------------------------------------------------------------
# Preflight.
# ---------------------------------------------------------------------------

Write-Step "Ferrous Game Capture GPU trace"
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "app not found: $ExePath (build release first)"
}
if (-not (Test-Path -LiteralPath $WatchScript)) {
    throw "gpu-watch not found: $WatchScript"
}

$existing = Get-Process -Name ferrous -ErrorAction SilentlyContinue
if ($existing -and -not $Force) {
    throw ("ferrous.exe is already running (pid {0}); close it or pass -Force" -f
        (($existing | ForEach-Object Id) -join ", "))
}

$video = Get-CimInstance Win32_VideoController |
    Where-Object { $_.CurrentRefreshRate -gt 0 } |
    Sort-Object CurrentHorizontalResolution -Descending |
    Select-Object -First 1
if ($video) {
    $displayWidth = [int]$video.CurrentHorizontalResolution
    $displayHeight = [int]$video.CurrentVerticalResolution
    $displayHz = [int]$video.CurrentRefreshRate
    Write-Step ("display: {0}x{1} @ {2} Hz" -f $displayWidth, $displayHeight, $displayHz)
    if ($RequireHz -gt 0 -and $displayHz -gt 0 -and
        [Math]::Abs($displayHz - $RequireHz) -gt 2 -and -not $AllowOtherRefresh) {
        throw ("display is at {0} Hz, not {1} Hz; restore the mode or pass -AllowOtherRefresh" -f
            $displayHz, $RequireHz)
    }
} else {
    $displayWidth = 0
    $displayHeight = 0
    $displayHz = 0
    Write-Warning "could not read the display mode from Win32_VideoController"
}

if ($Width -le 0) { $Width = if ($displayWidth -gt 0) { $displayWidth } else { 2560 } }
if ($Height -le 0) { $Height = if ($displayHeight -gt 0) { $displayHeight } else { 1440 } }

# Game Capture matches the process exe name, not a full path.
if ($Program) { $Program = Split-Path -Leaf ($Program.Trim()) }

# ---------------------------------------------------------------------------
# Isolated config: copy the RC config, force Glass/preview/no-Link, write scene.
# ---------------------------------------------------------------------------

$ConfigSource = Get-FullPath $ConfigSource
$ConfigDir = Get-FullPath $ConfigDir
if ($ConfigSource -eq $ConfigDir) {
    throw "ConfigSource and ConfigDir must differ"
}

Write-Step "preparing config: $ConfigDir"
[void](Reset-TempDir $ConfigDir)

$profileSrc = Join-Path $ConfigSource "profiles\Default.json"
if (Test-Path -LiteralPath $profileSrc) {
    Copy-Item -Path (Join-Path $ConfigSource "*") -Destination $ConfigDir -Recurse -Force
    Write-Step "copied profile from $ConfigSource"
} else {
    Write-Step "no $profileSrc; writing a fresh Glass profile"
}

$profilesDir = Join-Path $ConfigDir "profiles"
$collectionsDir = Join-Path $ConfigDir "collections"
New-Item -ItemType Directory -Path $profilesDir, $collectionsDir -Force | Out-Null

$profilePath = Join-Path $profilesDir "Default.json"
$profile = $null
if (Test-Path -LiteralPath $profilePath) {
    try { $profile = Get-Content -LiteralPath $profilePath -Raw | ConvertFrom-Json } catch { $profile = $null }
}
if ($null -eq $profile) { $profile = [pscustomobject]@{} }

# Video: the trace is defined at 2560x1440, like the Display Capture baseline.
$videoSettings = Ensure-JsonObject $profile "video"
Set-JsonProp $videoSettings "base_width" 2560
Set-JsonProp $videoSettings "base_height" 1440
Set-JsonProp $videoSettings "output_width" 2560
Set-JsonProp $videoSettings "output_height" 1440
if ($null -eq $videoSettings.PSObject.Properties["fps"]) { Set-JsonProp $videoSettings "fps" 60 }
if ($null -eq $videoSettings.PSObject.Properties["renderer"]) { Set-JsonProp $videoSettings "renderer" "Auto" }
Set-JsonProp $videoSettings "gpu_priority" $true
Set-JsonProp $videoSettings "zero_copy_encoding" $true
Set-JsonProp $videoSettings "gpu_preview" $true
Set-JsonProp $videoSettings "gpu_link_frames" $false

# UI: Studio Glass, preview on, no setup wizard/tour, no update check.
$ui = Ensure-JsonObject $profile "ui"
Set-JsonProp $ui "theme" "glass"
Set-JsonProp $ui "glass" 2
Set-JsonProp $ui "preview_enabled" $true
Set-JsonProp $ui "preview_slow_when_inactive" $false
Set-JsonProp $ui "setup_done" $true
Set-JsonProp $ui "tour_done" $true
Set-JsonProp $ui "check_updates" $false
if ($null -eq $ui.PSObject.Properties["preview_max_fps"]) { Set-JsonProp $ui "preview_max_fps" 15 }
if ($null -eq $ui.PSObject.Properties["max_fps"]) { Set-JsonProp $ui "max_fps" 30 }
if ($null -eq $ui.PSObject.Properties["simple_mode"]) { Set-JsonProp $ui "simple_mode" $false }

# No Link outputs, no remote server: keep the trace isolated.
if ($null -eq $profile.PSObject.Properties["links"]) { Set-JsonProp $profile "links" @() }
foreach ($link in @($profile.links)) {
    if ($null -ne $link) { Set-JsonProp $link "enabled" $false }
}
$remote = Ensure-JsonObject $profile "remote"
Set-JsonProp $remote "enabled" $false

Write-JsonFile $profilePath $profile

Write-JsonFile (Join-Path $ConfigDir "active.json") ([ordered]@{
    profile    = "Default"
    collection = "Default"
})

$scene = [ordered]@{
    scenes    = @(
        [ordered]@{
            name  = "Game Capture Trace"
            items = @(
                [ordered]@{
                    id        = 1
                    name      = "Game Capture"
                    source    = [ordered]@{
                        kind           = "game_capture"
                        program        = $Program
                        capture_cursor = $true
                        capture_audio  = $false
                        max_fps        = 0
                    }
                    visible   = $true
                    transform = [ordered]@{
                        x       = 0
                        y       = 0
                        scale_x = 1
                        scale_y = 1
                    }
                }
            )
        }
    )
    current   = 0
    next_id   = 2
    transition = [ordered]@{
        kind        = [ordered]@{ kind = "fade" }
        duration_ms = 300
    }
}
$scenePath = Join-Path $collectionsDir "Default.json"
Write-JsonFile $scenePath $scene -Depth 30

$sceneJson = Get-Content -LiteralPath $scenePath -Raw
Write-Step "scene written: $scenePath"

if ($DryRun) {
    Write-Host ""
    Write-Host $sceneJson
    Write-Host ""
    Write-Step "dry run: config ready, app not launched"
    Write-Host ("Config: {0}" -f $ConfigDir)
    exit 0
}

# ---------------------------------------------------------------------------
# Optional stand-in window.
# ---------------------------------------------------------------------------

$startStandIn = $false
if ($StandIn) {
    $startStandIn = $true
} elseif (-not $NoStandIn -and [string]::IsNullOrWhiteSpace($Program) -and [string]::IsNullOrWhiteSpace($Title)) {
    $startStandIn = $true
} elseif (-not $NoStandIn -and $Title -and
    ($Title.IndexOf($StandInTitle, [System.StringComparison]::OrdinalIgnoreCase) -ge 0 -or
     $StandInTitle.IndexOf($Title, [System.StringComparison]::OrdinalIgnoreCase) -ge 0)) {
    $startStandIn = $true
}

$standInProcess = $null
$standInWindow = $null
if ($startStandIn) {
    if (-not (Test-Path -LiteralPath $StandInScript)) {
        throw "stand-in helper not found: $StandInScript"
    }
    Write-Step ("starting borderless stand-in window: '{0}' {1}x{2}" -f $StandInTitle, $Width, $Height)
    # Start-Process joins the array with spaces, so quote the paths/values
    # that may contain spaces (the repository path does).
    $standInArgs = @(
        "-NoLogo", "-NoProfile", "-NonInteractive", "-Sta",
        "-File", "`"$StandInScript`"",
        "-Title", "`"$StandInTitle`"",
        "-Width", "$Width",
        "-Height", "$Height",
        "-Fps", "$StandInFps",
        "-ParentPid", "$PID"
    )
    $standInProcess = Start-Process -FilePath $PwshPath -ArgumentList $standInArgs -PassThru -WindowStyle Hidden

    $deadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 250
        if ($standInProcess.HasExited) {
            throw ("stand-in exited during startup (code {0})" -f $standInProcess.ExitCode)
        }
        $standInWindow = Find-WindowByTitle $StandInTitle
        if ($standInWindow) { break }
    }
    if (-not $standInWindow) {
        throw "stand-in window '$StandInTitle' did not appear"
    }
    [void][FerrousTraceNative]::SetForegroundWindow($standInWindow.Handle)
    Write-Step ("stand-in window: {0}x{1} at {2},{3} (pid {4})" -f
        $standInWindow.Width, $standInWindow.Height, $standInWindow.Left, $standInWindow.Top,
        $standInWindow.ProcessId)
}

# ---------------------------------------------------------------------------
# Optional external window (-Title / -Program).
# ---------------------------------------------------------------------------

$selectedWindow = $null
if ($Title) {
    Write-Step "looking for window title containing '$Title'"
    $deadline = (Get-Date).AddSeconds(15)
    while ((Get-Date) -lt $deadline) {
        $selectedWindow = Find-WindowByTitle $Title
        if ($selectedWindow) { break }
        Start-Sleep -Milliseconds 250
    }
    if (-not $selectedWindow) {
        throw "no visible window title contains '$Title'"
    }
    Write-Step ("using window: '{0}' {1}x{2} ({3}, pid {4})" -f
        $selectedWindow.Title, $selectedWindow.Width, $selectedWindow.Height,
        $selectedWindow.ProcessName, $selectedWindow.ProcessId)
    if ([string]::IsNullOrWhiteSpace($Program)) {
        $Program = if ($selectedWindow.Path) {
            Split-Path -Leaf $selectedWindow.Path
        } else {
            "$($selectedWindow.ProcessName).exe"
        }
        Write-Step "Game Capture program resolved from the window: $Program"
    }
}

if ($Program -and -not $Program.Contains(".")) {
    $Program += ".exe"
}

# Rewrite the scene now that -Title may have resolved the program.
if ($scene["scenes"][0]["items"][0]["source"]["program"] -ne $Program) {
    $scene["scenes"][0]["items"][0]["source"]["program"] = $Program
    Write-JsonFile $scenePath $scene -Depth 30
    $sceneJson = Get-Content -LiteralPath $scenePath -Raw
}

# ---------------------------------------------------------------------------
# Output folder + summary header.
# ---------------------------------------------------------------------------

if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $OutDir = Join-Path $env:TEMP "ferrous-game-trace-$stamp"
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$OutDir = Get-FullPath $OutDir
$csvPath = Join-Path $OutDir "gpu.csv"
$summaryPath = Join-Path $OutDir "summary.txt"

$header = @(
    "Ferrous Game Capture GPU trace",
    ("started:   {0:o}" -f (Get-Date)),
    ("exe:       {0}" -f $ExePath),
    ("config:    {0}" -f $ConfigDir),
    ("scene:     {0}" -f $scenePath),
    ("program:   '{0}'" -f $Program),
    ("title:     '{0}'" -f $Title),
    ("stand-in:  {0}" -f ($(if ($standInWindow) { "'$StandInTitle' $($standInWindow.Width)x$($standInWindow.Height) @ $StandInFps fps" } else { "none" }))),
    ("display:   {0}x{1} @ {2} Hz" -f $displayWidth, $displayHeight, $displayHz),
    ("client:    {0}x{1}" -f $ClientWidth, $ClientHeight),
    ("sampling:  {0} s every {1} s" -f $Seconds, $Interval),
    ""
)
$header | Set-Content -LiteralPath $summaryPath -Encoding utf8

# ---------------------------------------------------------------------------
# Launch Ferrous against the isolated config.
# ---------------------------------------------------------------------------

$watchExit = 0
$appProcess = $null
try {
    Write-Step "launching $ExePath (FERROUS_CONFIG_DIR=$ConfigDir)"
    $appEnv = @{ FERROUS_CONFIG_DIR = $ConfigDir }
    if ($CaptureStats) {
        $appEnv.FERROUS_CAPTURE_STATS = "1"
        $appEnv.FERROUS_PERF_LOG = "1"
    }
    $startParams = @{
        FilePath         = $ExePath
        WorkingDirectory = $RepoRoot
        PassThru         = $true
    }
    if ((Get-Command Start-Process).Parameters.ContainsKey("Environment")) {
        $startParams.Environment = $appEnv
        $appProcess = Start-Process @startParams
    } else {
        $previousConfigDir = $env:FERROUS_CONFIG_DIR
        $previousStats = $env:FERROUS_CAPTURE_STATS
        $previousPerf = $env:FERROUS_PERF_LOG
        try {
            $env:FERROUS_CONFIG_DIR = $ConfigDir
            if ($CaptureStats) {
                $env:FERROUS_CAPTURE_STATS = "1"
                $env:FERROUS_PERF_LOG = "1"
            }
            $appProcess = Start-Process @startParams
        } finally {
            if ($null -eq $previousConfigDir) { Remove-Item Env:FERROUS_CONFIG_DIR -ErrorAction SilentlyContinue }
            else { $env:FERROUS_CONFIG_DIR = $previousConfigDir }
            if ($null -eq $previousStats) { Remove-Item Env:FERROUS_CAPTURE_STATS -ErrorAction SilentlyContinue }
            else { $env:FERROUS_CAPTURE_STATS = $previousStats }
            if ($null -eq $previousPerf) { Remove-Item Env:FERROUS_PERF_LOG -ErrorAction SilentlyContinue }
            else { $env:FERROUS_PERF_LOG = $previousPerf }
        }
    }

    $deadline = (Get-Date).AddSeconds(45)
    $appWindow = $null
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 250
        $appProcess.Refresh()
        if ($appProcess.HasExited) {
            throw ("Ferrous exited during startup (code {0}); see {1}" -f
                $appProcess.ExitCode, (Join-Path $ConfigDir "ferrous-studio.log"))
        }
        if ($appProcess.MainWindowHandle -ne 0) {
            $appWindow = [pscustomobject]@{
                Handle = $appProcess.MainWindowHandle
                Width  = 0
                Height = 0
            }
            break
        }
        $appWindow = Find-WindowByProcess $appProcess.Id
        if ($appWindow) { break }
    }
    if (-not $appWindow) {
        throw "Ferrous did not create a visible window within 45 s"
    }

    Write-Step ("Ferrous window: pid {0}" -f $appProcess.Id)
    # eframe restores the saved window size just after the window appears, so
    # apply the trace size twice with a pause in between.
    Start-Sleep -Seconds 2
    $client = Resize-Client $appWindow.Handle $ClientWidth $ClientHeight
    Start-Sleep -Seconds 1
    $client = Resize-Client $appWindow.Handle $ClientWidth $ClientHeight
    Write-Step ("client resized to {0}x{1}" -f $client.Width, $client.Height)
    if ($client.Width -ne $ClientWidth -or $client.Height -ne $ClientHeight) {
        Write-Warning ("requested client {0}x{1}, got {2}x{3}" -f
            $ClientWidth, $ClientHeight, $client.Width, $client.Height)
    }

    # Let the window, source and capture settle before sampling. Game Capture
    # searches on a helper thread once a second.
    Start-Sleep -Seconds 5

    # Game Capture's auto mode takes the first non-shell window that covers the
    # monitor. Show what that is, and refuse to sample the wrong window when the
    # built-in stand-in was supposed to be the target.
    if ($displayWidth -gt 0 -and $displayHeight -gt 0) {
        $notGames = @(
            "explorer", "searchhost", "startmenuexperiencehost",
            "shellexperiencehost", "textinputhost", "lockapp", "dwm"
        )
        $covers = @(Get-VisibleWindows | Where-Object {
            $_.ProcessId -ne $appProcess.Id -and
            $_.Width -ge ($displayWidth - 4) -and
            $_.Height -ge ($displayHeight - 4) -and
            $notGames -notcontains $_.ProcessName.ToLowerInvariant()
        })
        if ($covers.Count -gt 0) {
            Write-Host "--- monitor-covering windows (auto-detect order) ---"
            $covers | ForEach-Object {
                Write-Host ("  '{0}' {1}x{2} ({3}, pid {4})" -f
                    $_.Title, $_.Width, $_.Height, $_.ProcessName, $_.ProcessId)
            }
            Write-Host "----------------------------------------------------"
        }
        if ($standInWindow -and -not $Program -and $covers.Count -gt 0 -and
            $covers[0].Handle -ne $standInWindow.Handle) {
            throw ("Game Capture auto-detect would pick '{0}' ({1}) instead of the stand-in; close it or pass -Program/-Title" -f
                $covers[0].Title, $covers[0].ProcessName)
        }
    }

    $appLog = Join-Path $ConfigDir "ferrous-studio.log"
    if (Test-Path -LiteralPath $appLog) {
        $interesting = Get-Content -LiteralPath $appLog -Tail 40 |
            Where-Object { $_ -match "game capture|wgc|capture|error|warn" }
        if ($interesting) {
            Write-Host "--- app log (capture-related tail) ---"
            $interesting | ForEach-Object { Write-Host $_ }
            Write-Host "--------------------------------------"
        }
    }

    Write-Step ("sampling GPU for {0} s -> {1}" -f $Seconds, $csvPath)
    $watchArgs = @(
        "-NoLogo", "-NoProfile", "-NonInteractive",
        "-File", $WatchScript,
        "-ProcessId", $appProcess.Id,
        "-Seconds", $Seconds,
        "-Interval", $Interval,
        "-Csv", $csvPath
    )
    if ($Warn3D -gt 0) { $watchArgs += @("-Warn3D", $Warn3D) }

    & $PwshPath @watchArgs 2>&1 | Tee-Object -FilePath $summaryPath -Append
    $watchExit = $LASTEXITCODE
    Add-Content -LiteralPath $summaryPath -Value ("gpu-watch exit: {0}" -f $watchExit)
} catch {
    $_ | Out-String | Add-Content -LiteralPath $summaryPath
    throw
} finally {
    if (-not $KeepOpen) {
        if ($standInProcess -and -not $standInProcess.HasExited) {
            Stop-Process -Id $standInProcess.Id -Force -ErrorAction SilentlyContinue
        }
        if ($appProcess -and -not $appProcess.HasExited) {
            Write-Step "closing Ferrous"
            [void]$appProcess.CloseMainWindow()
            if (-not $appProcess.WaitForExit(10000)) {
                Stop-Process -Id $appProcess.Id -Force -ErrorAction SilentlyContinue
            }
        }
    } else {
        $appPid = if ($appProcess) { $appProcess.Id } else { "none" }
        Write-Step ("-KeepOpen: Ferrous pid {0}, stand-in pid {1}" -f
            $appPid, $(if ($standInProcess) { $standInProcess.Id } else { "none" }))
    }

    $appLog = Join-Path $ConfigDir "ferrous-studio.log"
    if (Test-Path -LiteralPath $appLog) {
        Copy-Item -LiteralPath $appLog -Destination (Join-Path $OutDir "ferrous-studio.log") -Force
    }
}

Write-Host ""
Write-Step "done"
Write-Host ("Config:  {0}" -f $ConfigDir)
Write-Host ("CSV:     {0}" -f $csvPath)
Write-Host ("Summary: {0}" -f $summaryPath)
exit $watchExit
