# Ferrous raw DXGI display-capture check.
#
# Proves the DXGI display-capture source is actually receiving frames, including
# the hard case that starved the old windows-capture wrapper: a 2560x1440
# full-screen presenter (ffplay here) while the Ferrous client is 1280x760.
#
# What it does:
#   1. Refuses to run beside another ferrous.exe and requires the primary display
#      at 2560x1440 @ 240 Hz (override with -AllowOtherMode).
#   2. Optionally starts a full-screen ffplay testsrc2 window (the reproducer)
#      and verifies that its window really covers the monitor.
#   3. Copies -ConfigSource to %TEMP%\ferrous-dxgi-check-config, installs the
#      -Scene JSON as collections\Default.json, and forces video.fps=60.
#   4. Launches target\release\ferrous.exe with FERROUS_CAPTURE_STATS=1, waits
#      for "DXGI GPU capture: sharing" in the log, resizes the client to
#      1280x760, waits -Seconds, then closes the app gracefully.
#   5. Parses the "dxgi capture:" stats lines (one every 5 s) and prints a
#      per-sample table plus a pass/fail summary.
#
# Pass rule:
#   - average published >= 55/s across all "dxgi capture:" samples, and
#   - no run of 3 or more consecutive samples with 0 published.
#   With -WithFFplay the old wrapper produced 0 acquired / 61 timeouts/s, so any
#   steady zero run fails here as well.
#
# Everything it writes stays under %TEMP%. It never changes the display mode.
#
# Usage:
#   pwsh -File tools/dxgi-capture-check.ps1
#   pwsh -File tools/dxgi-capture-check.ps1 -Seconds 60
#   pwsh -File tools/dxgi-capture-check.ps1 -WithFFplay
#   pwsh -File tools/dxgi-capture-check.ps1 -WithFFplay -FFplaySize 2560x1440
#   pwsh -File tools/dxgi-capture-check.ps1 -DryRun      # prepare config only
#
# Exit codes:
#   0  preflight/dry run completed, or the capture passed
#   1  setup/launch error (missing exe/scene/config, another Ferrous, wrong
#      display mode, no capture-share log line, app exited early)
#   2  capture stats were collected but the pass rule failed

#Requires -Version 7.0

[CmdletBinding()]
param(
    # Seconds to sample after the client has been resized. Stats log every 5 s.
    [ValidateRange(5, 3600)]
    [int]$Seconds = 30,

    # Scene JSON copied over collections\Default.json. The default is the
    # DXGI display-capture scene normally prepared by the main session.
    [string]$Scene = (Join-Path $env:TEMP "ferrous-dxgi-scene.json"),

    # Release Candidate config to copy (never modified in place).
    [string]$ConfigSource = (Join-Path $env:TEMP "ferrous-rc-config"),

    # Ferrous binary. Relative paths are resolved against the repo root.
    [string]$FerrousExe = "target\release\ferrous.exe",

    # Start ffplay full-screen on the primary monitor as the starvation
    # reproducer (the old wrapper saw 0 acquired / 61 timeouts in this state).
    [switch]$WithFFplay,

    # Full-screen ffplay window size, WxH.
    [ValidatePattern('^\d+x\d+$')]
    [string]$FFplaySize = "2560x1440",

    # Skip the 2560x1440 @ 240 Hz display requirement (e.g. a test laptop).
    [switch]$AllowOtherMode,

    # Prepare and validate the isolated config, print it, and exit without
    # launching ffplay or Ferrous.
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$ConfigDir = Join-Path $env:TEMP "ferrous-dxgi-check-config"
$LogName = "ferrous-studio.log"
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

# ---------------------------------------------------------------------------
# Small helpers
# ---------------------------------------------------------------------------

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Get-FullPath([string]$Path) {
    return [System.IO.Path]::GetFullPath($Path)
}

# Delete and recreate a directory, but only when it is inside %TEMP%.
function Reset-TempDir([string]$Path) {
    $full = Get-FullPath $Path
    $temp = Get-FullPath $env:TEMP
    if (-not $full.StartsWith($temp + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) {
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
    $json = $Value | ConvertTo-Json -Depth $Depth
    [System.IO.File]::WriteAllText($Path, $json, $Utf8NoBom)
}

# ---------------------------------------------------------------------------
# Win32 helpers: visible-window lookup, client resize.
# Same approach as tools/game-capture-trace.ps1 so the resize matches the
# established capture baseline.
# ---------------------------------------------------------------------------

$nativeSource = @'
using System;
using System.Text;
using System.Runtime.InteropServices;

public static class FerrousDxgiCheckNative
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
    public static extern bool ShowWindow(IntPtr hWnd, int command);
    [DllImport("kernel32.dll")]
    public static extern uint SetThreadExecutionState(uint flags);
    [DllImport("user32.dll")]
    public static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
}
'@

if (-not ("FerrousDxgiCheckNative" -as [type])) {
    Add-Type -TypeDefinition $nativeSource -Language CSharp
}

$script:WindowList = $null

# DXGI Desktop Duplication delivers nothing while the monitor is off/asleep, while WGC keeps
# composing off-screen. The app requests ES_DISPLAY_REQUIRED, but that prevents sleep rather than
# waking an already-off panel, so the check nudges the display first.
function Wake-Display {
    [void][FerrousDxgiCheckNative]::SetThreadExecutionState([uint32]2147483651)
    [FerrousDxgiCheckNative]::mouse_event(1, 4, 2, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 150
    [FerrousDxgiCheckNative]::mouse_event(1, -4, -2, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 300
}

function Get-VisibleWindows {
    $script:WindowList = [System.Collections.Generic.List[object]]::new()
    $callback = {
        param([IntPtr]$hWnd, [IntPtr]$lParam)

        if ([FerrousDxgiCheckNative]::IsWindowVisible($hWnd)) {
            $text = [System.Text.StringBuilder]::new(512)
            [void][FerrousDxgiCheckNative]::GetWindowTextW($hWnd, $text, 512)
            if ($text.Length -gt 0) {
                $rect = New-Object FerrousDxgiCheckNative+RECT
                [void][FerrousDxgiCheckNative]::GetWindowRect($hWnd, [ref]$rect)
                $processId = [uint32]0
                [void][FerrousDxgiCheckNative]::GetWindowThreadProcessId($hWnd, [ref]$processId)
                $process = Get-Process -Id $processId -ErrorAction SilentlyContinue
                $script:WindowList.Add([pscustomobject]@{
                    Handle      = $hWnd
                    Title       = $text.ToString()
                    ProcessId   = $processId
                    ProcessName = if ($process) { $process.ProcessName } else { "" }
                    Left        = $rect.Left
                    Top         = $rect.Top
                    Width       = $rect.Right - $rect.Left
                    Height      = $rect.Bottom - $rect.Top
                })
            }
        }
        return $true
    }
    [void][FerrousDxgiCheckNative]::EnumWindows($callback, [IntPtr]::Zero)
    return $script:WindowList
}

function Find-WindowByProcess([int]$ProcessId) {
    return Get-VisibleWindows |
        Where-Object { $_.ProcessId -eq $ProcessId } |
        Sort-Object { $_.Width * $_.Height } -Descending |
        Select-Object -First 1
}

function Resize-Client([IntPtr]$Handle, [int]$Width, [int]$Height) {
    $outer = New-Object FerrousDxgiCheckNative+RECT
    $client = New-Object FerrousDxgiCheckNative+RECT
    # SW_RESTORE: clear any maximized state eframe may have restored.
    [void][FerrousDxgiCheckNative]::ShowWindow($Handle, 9)
    for ($attempt = 0; $attempt -lt 3; $attempt++) {
        [void][FerrousDxgiCheckNative]::GetWindowRect($Handle, [ref]$outer)
        [void][FerrousDxgiCheckNative]::GetClientRect($Handle, [ref]$client)
        $nonClientWidth = ($outer.Right - $outer.Left) - ($client.Right - $client.Left)
        $nonClientHeight = ($outer.Bottom - $outer.Top) - ($client.Bottom - $client.Top)
        $targetOuterWidth = $Width + $nonClientWidth
        $targetOuterHeight = $Height + $nonClientHeight
        if (($outer.Right - $outer.Left) -eq $targetOuterWidth -and
            ($outer.Bottom - $outer.Top) -eq $targetOuterHeight) {
            break
        }
        # SWP_NOZORDER (0x0004) | SWP_NOACTIVATE (0x0010).
        [void][FerrousDxgiCheckNative]::SetWindowPos(
            $Handle, [IntPtr]::Zero, 80, 80, $targetOuterWidth, $targetOuterHeight,
            [uint32]0x0014)
        Start-Sleep -Milliseconds 150
    }

    [void][FerrousDxgiCheckNative]::GetClientRect($Handle, [ref]$client)
    return [pscustomobject]@{
        Width  = $client.Right - $client.Left
        Height = $client.Bottom - $client.Top
    }
}

function Stop-Ferrous($App) {
    if (-not $App) { return }
    try { $App.Refresh() } catch { return }
    if ($App.HasExited) { return }
    Write-Step "closing Ferrous"
    [void]$App.CloseMainWindow()
    if (-not $App.WaitForExit(10000)) {
        Stop-Process -Id $App.Id -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 500
}

# ---------------------------------------------------------------------------
# Preflight
# ---------------------------------------------------------------------------

Write-Step "Ferrous raw DXGI capture check"

if (-not [System.IO.Path]::IsPathRooted($FerrousExe)) {
    $FerrousExe = Join-Path $RepoRoot $FerrousExe
}
$ExePath = Get-FullPath $FerrousExe
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "app not found: $ExePath (build release first)"
}

# One capture instance only; a second Ferrous would have its own log/config and
# could steal GPU resources from the check.
$existing = Get-Process -Name ferrous -ErrorAction SilentlyContinue
if ($existing) {
    throw ("ferrous.exe is already running (pid {0}); close it first" -f
        (($existing | ForEach-Object Id) -join ", "))
}

$video = Get-CimInstance Win32_VideoController |
    Where-Object { $_.CurrentRefreshRate -gt 0 } |
    Sort-Object CurrentHorizontalResolution -Descending |
    Select-Object -First 1
if (-not $video) {
    throw "could not read the display mode from Win32_VideoController"
}
$displayWidth = [int]$video.CurrentHorizontalResolution
$displayHeight = [int]$video.CurrentVerticalResolution
$displayHz = [int]$video.CurrentRefreshRate

Write-Step ("display: {0}x{1} @ {2} Hz" -f $displayWidth, $displayHeight, $displayHz)
if (-not $AllowOtherMode) {
    if ($displayWidth -ne 2560 -or $displayHeight -ne 1440) {
        throw ("display is {0}x{1}, not 2560x1440; restore the mode or pass -AllowOtherMode" -f
            $displayWidth, $displayHeight)
    }
    if ([Math]::Abs($displayHz - 240) -gt 2) {
        throw ("display is at {0} Hz, not 240 Hz; restore the mode or pass -AllowOtherMode" -f
            $displayHz)
    }
}

if ($FFplaySize -notmatch '^(?<w>\d+)x(?<h>\d+)$') {
    throw "invalid -FFplaySize '$FFplaySize' (expected WxH, e.g. 2560x1440)"
}
$ffplayWidth = [int]$Matches["w"]
$ffplayHeight = [int]$Matches["h"]

$ScenePath = Get-FullPath $Scene
if (-not (Test-Path -LiteralPath $ScenePath)) {
    throw "scene not found: $ScenePath"
}

$ConfigSource = Get-FullPath $ConfigSource
$profileSrc = Join-Path $ConfigSource "profiles\Default.json"
if (-not (Test-Path -LiteralPath $profileSrc)) {
    throw "config source has no profiles\Default.json: $ConfigSource"
}

$FFplayExe = $null
if ($WithFFplay) {
    $ffplayCommand = Get-Command ffplay -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if (-not $ffplayCommand) {
        throw "ffplay not found in PATH; install FFmpeg or run without -WithFFplay"
    }
    $FFplayExe = $ffplayCommand.Source
}

# ---------------------------------------------------------------------------
# Isolated config: copy the RC config, install the scene, force 60 fps.
# ---------------------------------------------------------------------------

Write-Step "preparing config: $ConfigDir"
[void](Reset-TempDir $ConfigDir)
Copy-Item -Path (Join-Path $ConfigSource "*") -Destination $ConfigDir -Recurse -Force

# A copied stale log would satisfy the "sharing" wait and pollute the stats.
foreach ($stale in @($LogName, "ferrous-studio.previous.log")) {
    $stalePath = Join-Path $ConfigDir $stale
    if (Test-Path -LiteralPath $stalePath) {
        Remove-Item -LiteralPath $stalePath -Force
    }
}

$collectionsDir = Join-Path $ConfigDir "collections"
New-Item -ItemType Directory -Path $collectionsDir -Force | Out-Null
$sceneDest = Join-Path $collectionsDir "Default.json"
Copy-Item -LiteralPath $ScenePath -Destination $sceneDest -Force

$profilePath = Join-Path $ConfigDir "profiles\Default.json"
$profile = $null
try {
    $profile = Get-Content -LiteralPath $profilePath -Raw | ConvertFrom-Json
} catch {
    throw "config profile is not valid JSON: $profilePath`n$($_.Exception.Message)"
}
if ($null -eq $profile) { $profile = [pscustomobject]@{} }
$videoSettings = Ensure-JsonObject $profile "video"
Set-JsonProp $videoSettings "fps" 60
Write-JsonFile $profilePath $profile

# The copied scene lives at Default.json, so make Default the active collection.
Write-JsonFile (Join-Path $ConfigDir "active.json") ([ordered]@{
    profile    = "Default"
    collection = "Default"
})

Write-Step ("scene installed: {0}" -f $sceneDest)
Write-Step ("config ready: {0}" -f $profilePath)

if ($DryRun) {
    Write-Host ""
    Write-Host "--- collections\Default.json ---"
    Get-Content -LiteralPath $sceneDest
    Write-Host "--------------------------------"
    Write-Host ""
    Write-Step "dry run: config ready; ffplay and Ferrous were not launched"
    Write-Host ("Config: {0}" -f $ConfigDir)
    exit 0
}

# ---------------------------------------------------------------------------
# Output folder: summary + a copy of the app log.
# ---------------------------------------------------------------------------

$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$OutDir = Join-Path $env:TEMP "ferrous-dxgi-check-$stamp"
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$SummaryPath = Join-Path $OutDir "summary.txt"
$LogPath = Join-Path $ConfigDir $LogName

$SummaryLines = [System.Collections.Generic.List[string]]::new()
function Add-Line([string]$Text = "") {
    $script:SummaryLines.Add($Text)
    Write-Host $Text
}

Add-Line "Ferrous raw DXGI capture check"
Add-Line ("started:    {0:o}" -f (Get-Date))
Add-Line ("exe:        {0}" -f $ExePath)
Add-Line ("config:     {0}" -f $ConfigDir)
Add-Line ("scene:      {0}" -f $sceneDest)
Add-Line ("display:    {0}x{1} @ {2} Hz" -f $displayWidth, $displayHeight, $displayHz)
Add-Line ("client:     1280x760")
Add-Line ("duration:   {0} s" -f $Seconds)
Add-Line ("ffplay:     {0}" -f $(if ($WithFFplay) {
            "'{0}' {1}x{2} at 0,0 (-noborder)" -f $FFplayExe, $ffplayWidth, $ffplayHeight
        } else { "off" }))
Add-Line ""

$ffplayProcess = $null
$appProcess = $null
$fatal = $false
$status = 0

try {
    # -----------------------------------------------------------------------
    # Full-screen ffplay reproducer.
    # -----------------------------------------------------------------------
    Wake-Display
    if ($WithFFplay) {
        $inputSpec = "testsrc2=size={0}x{1}:rate=60" -f $ffplayWidth, $ffplayHeight
        $ffplayArgs = @(
            "-f", "lavfi",
            "-i", $inputSpec,
            "-x", "$ffplayWidth",
            "-y", "$ffplayHeight",
            "-noborder",
            "-left", "0",
            "-top", "0"
        )
        Write-Step ("starting full-screen ffplay: {0}" -f $inputSpec)
        $ffplayProcess = Start-Process -FilePath $FFplayExe -ArgumentList $ffplayArgs -PassThru

        $ffWindow = $null
        $ffDeadline = (Get-Date).AddSeconds(15)
        while ((Get-Date) -lt $ffDeadline) {
            Start-Sleep -Milliseconds 250
            $ffplayProcess.Refresh()
            if ($ffplayProcess.HasExited) {
                throw ("ffplay exited during startup (code {0})" -f $ffplayProcess.ExitCode)
            }
            $ffWindow = Find-WindowByProcess $ffplayProcess.Id
            if ($ffWindow -and
                $ffWindow.Left -le 8 -and $ffWindow.Top -le 8 -and
                ($ffWindow.Left + $ffWindow.Width) -ge ($displayWidth - 8) -and
                ($ffWindow.Top + $ffWindow.Height) -ge ($displayHeight - 8)) {
                break
            }
        }
        if (-not $ffWindow) {
            throw "ffplay did not create a visible window within 15 s"
        }
        if ($ffWindow.Left -gt 8 -or $ffWindow.Top -gt 8 -or
            ($ffWindow.Left + $ffWindow.Width) -lt ($displayWidth - 8) -or
            ($ffWindow.Top + $ffWindow.Height) -lt ($displayHeight - 8)) {
            throw ("ffplay window {0}x{1} at {2},{3} does not cover the {4}x{5} monitor" -f
                $ffWindow.Width, $ffWindow.Height, $ffWindow.Left, $ffWindow.Top,
                $displayWidth, $displayHeight)
        }
        Add-Line ("ffplay window: {0}x{1} at {2},{3} (pid {4})" -f
            $ffWindow.Width, $ffWindow.Height, $ffWindow.Left, $ffWindow.Top,
            $ffplayProcess.Id)
        Add-Line ""
    }

    # -----------------------------------------------------------------------
    # Launch Ferrous against the isolated config.
    # -----------------------------------------------------------------------
    Write-Step "launching Ferrous (FERROUS_CONFIG_DIR=$ConfigDir, FERROUS_CAPTURE_STATS=1)"
    $appEnv = @{
        FERROUS_CONFIG_DIR    = $ConfigDir
        FERROUS_CAPTURE_STATS = "1"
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
        # Windows PowerShell 7.0-7.3 has no -Environment; scope the variables.
        $previousConfigDir = $env:FERROUS_CONFIG_DIR
        $previousStats = $env:FERROUS_CAPTURE_STATS
        try {
            $env:FERROUS_CONFIG_DIR = $ConfigDir
            $env:FERROUS_CAPTURE_STATS = "1"
            $appProcess = Start-Process @startParams
        } finally {
            if ($null -eq $previousConfigDir) {
                Remove-Item Env:FERROUS_CONFIG_DIR -ErrorAction SilentlyContinue
            } else {
                $env:FERROUS_CONFIG_DIR = $previousConfigDir
            }
            if ($null -eq $previousStats) {
                Remove-Item Env:FERROUS_CAPTURE_STATS -ErrorAction SilentlyContinue
            } else {
                $env:FERROUS_CAPTURE_STATS = $previousStats
            }
        }
    }

    # Wait up to 20 s for the GPU sharing line, and for the window we resize.
    $shared = $false
    $appWindow = $null
    $shareDeadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $shareDeadline) {
        Start-Sleep -Milliseconds 500
        $appProcess.Refresh()
        if ($appProcess.HasExited) {
            throw ("Ferrous exited during startup (code {0})" -f $appProcess.ExitCode)
        }
        if (-not $shared -and (Test-Path -LiteralPath $LogPath)) {
            $hit = Select-String -LiteralPath $LogPath -SimpleMatch "DXGI GPU capture: sharing" `
                -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($hit) { $shared = $true }
        }
        if (-not $appWindow) {
            $appWindow = Find-WindowByProcess $appProcess.Id
        }
        if ($shared) { break }
    }
    if (-not $shared) {
        throw "DXGI GPU capture: sharing did not appear in $LogPath within 20 s"
    }

    # Sharing can be logged just before the main window settles.
    if (-not $appWindow) {
        $windowDeadline = (Get-Date).AddSeconds(15)
        while (-not $appWindow -and (Get-Date) -lt $windowDeadline) {
            Start-Sleep -Milliseconds 250
            $appProcess.Refresh()
            if ($appProcess.HasExited) {
                throw ("Ferrous exited before showing a window (code {0})" -f $appProcess.ExitCode)
            }
            $appWindow = Find-WindowByProcess $appProcess.Id
        }
    }
    if (-not $appWindow) {
        throw "Ferrous did not create a visible window"
    }

    # eframe restores the saved window size just after the window appears, so
    # apply the baseline client size twice with a pause in between.
    Start-Sleep -Seconds 2
    $client = Resize-Client $appWindow.Handle 1280 760
    Start-Sleep -Seconds 1
    $client = Resize-Client $appWindow.Handle 1280 760
    Write-Step ("client resized to {0}x{1}" -f $client.Width, $client.Height)
    if ($client.Width -ne 1280 -or $client.Height -ne 760) {
        Write-Warning ("requested client 1280x760, got {0}x{1}" -f $client.Width, $client.Height)
    }
    Add-Line ("client:     {0}x{1} (pid {2})" -f $client.Width, $client.Height, $appProcess.Id)
    Add-Line ""

    # -----------------------------------------------------------------------
    # Measure, then close gracefully so the final stats are flushed.
    # -----------------------------------------------------------------------
    Write-Step ("sampling for {0} s" -f $Seconds)
    Start-Sleep -Seconds $Seconds

    # The reproducer must have stayed up for the whole measurement.
    if ($WithFFplay) {
        $ffplayProcess.Refresh()
        if ($ffplayProcess.HasExited) {
            throw ("ffplay exited during the measurement (code {0}); the full-screen case was not tested" -f
                $ffplayProcess.ExitCode)
        }
    }

    Stop-Ferrous $appProcess

    if (-not (Test-Path -LiteralPath $LogPath)) {
        throw "no app log at $LogPath"
    }

    # Parse every "dxgi capture:" line. Current builds log:
    #   dxgi capture: 2560x1440 acquired 60/s, published 60/s, dropped 0/s,
    #   timeouts 0/s, lost 0/s, HDR, path gpu
    # Older builds called the same counter "skipped" and had no "lost" field;
    # accept both shapes and treat a missing lost counter as zero.
    $pattern = 'dxgi capture:\s+(?<w>\d+)x(?<h>\d+)\s+acquired\s+(?<acq>[\d.]+)/s,\s+published\s+(?<pub>[\d.]+)/s,\s+(?:dropped|skipped)\s+(?<drop>[\d.]+)/s,\s+timeouts\s+(?<to>[\d.]+)/s(?:,\s+lost\s+(?<lost>[\d.]+)/s)?(?<rest>.*)$'
    $invariant = [System.Globalization.CultureInfo]::InvariantCulture
    $samples = [System.Collections.Generic.List[object]]::new()

    foreach ($line in (Get-Content -LiteralPath $LogPath)) {
        $m = [regex]::Match($line, $pattern, [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
        if (-not $m.Success) { continue }

        $rest = $m.Groups["rest"].Value
        $pathMatch = [regex]::Match($rest, 'path\s+(?<path>[a-z+]+)',
            [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
        $samples.Add([pscustomobject]@{
            Index     = $samples.Count + 1
            Width     = [int]$m.Groups["w"].Value
            Height    = [int]$m.Groups["h"].Value
            Acquired  = [double]::Parse($m.Groups["acq"].Value, $invariant)
            Published = [double]::Parse($m.Groups["pub"].Value, $invariant)
            Dropped   = [double]::Parse($m.Groups["drop"].Value, $invariant)
            Timeouts  = [double]::Parse($m.Groups["to"].Value, $invariant)
            Lost      = if ($m.Groups["lost"].Success) {
                            [double]::Parse($m.Groups["lost"].Value, $invariant)
                        } else { 0.0 }
            Hdr       = $rest -match "\bHDR\b"
            Path      = if ($pathMatch.Success) { $pathMatch.Groups["path"].Value.ToLowerInvariant() } else { "?" }
        })
    }

    Add-Line "--- dxgi capture samples ---"
    Add-Line ("{0,3}  {1,8}  {2,9}  {3,7}  {4,8}  {5,5}  {6,-7} {7}" -f
        "#", "acquired", "published", "dropped", "timeouts", "lost", "path", "HDR")
    foreach ($s in $samples) {
        Add-Line ("{0,3}  {1,8:F0}  {2,9:F0}  {3,7:F0}  {4,8:F0}  {5,5:F0}  {6,-7} {7}" -f
            $s.Index, $s.Acquired, $s.Published, $s.Dropped, $s.Timeouts, $s.Lost,
            $s.Path, $(if ($s.Hdr) { "HDR" } else { "" }))
    }
    Add-Line ""

    # -----------------------------------------------------------------------
    # Summary and pass rule.
    # -----------------------------------------------------------------------
    $count = $samples.Count
    $avgAcquired = 0.0
    $avgPublished = 0.0
    $minPublished = 0.0
    $avgDropped = 0.0
    $avgTimeouts = 0.0
    $avgLost = 0.0
    $maxZeroRun = 0
    $paths = @()
    $anyHdr = $false

    if ($count -gt 0) {
        $avgAcquired = ($samples | Measure-Object -Property Acquired -Average).Average
        $avgPublished = ($samples | Measure-Object -Property Published -Average).Average
        $minPublished = ($samples | Measure-Object -Property Published -Minimum).Minimum
        $avgDropped = ($samples | Measure-Object -Property Dropped -Average).Average
        $avgTimeouts = ($samples | Measure-Object -Property Timeouts -Average).Average
        $avgLost = ($samples | Measure-Object -Property Lost -Average).Average
        $paths = @($samples | ForEach-Object { $_.Path } | Sort-Object -Unique)
        $anyHdr = @($samples | Where-Object { $_.Hdr }).Count -gt 0

        $zeroRun = 0
        foreach ($s in $samples) {
            if ($s.Published -eq 0) {
                $zeroRun++
                if ($zeroRun -gt $maxZeroRun) { $maxZeroRun = $zeroRun }
            } else {
                $zeroRun = 0
            }
        }
    }

    Add-Line "--- summary ---"
    Add-Line ("samples:       {0}" -f $count)
    Add-Line ("acquired:      {0:F1}/s average" -f $avgAcquired)
    Add-Line ("published:     {0:F1}/s average, {1:F0}/s minimum" -f $avgPublished, $minPublished)
    Add-Line ("dropped:       {0:F1}/s average" -f $avgDropped)
    Add-Line ("timeouts:      {0:F1}/s average" -f $avgTimeouts)
    Add-Line ("lost:          {0:F1}/s average" -f $avgLost)
    Add-Line ("longest 0 run: {0} sample(s)" -f $maxZeroRun)
    Add-Line ("HDR:           {0}" -f $(if ($anyHdr) { "yes" } else { "no" }))
    Add-Line ("path:          {0}" -f $(if ($count -gt 0) { $paths -join ", " } else { "none" }))
    Add-Line ""

    $avgOk = $count -gt 0 -and $avgPublished -ge 55.0
    $runOk = $maxZeroRun -lt 3
    $pass = $count -gt 0 -and $avgOk -and $runOk

    if ($pass) {
        Add-Line "RESULT: PASS"
        if ($WithFFplay) {
            Add-Line "The DXGI source kept publishing while ffplay covered the monitor."
        }
    } else {
        Add-Line "RESULT: FAIL"
        $reasons = @()
        if ($count -eq 0) {
            $reasons += "no 'dxgi capture:' stats lines in the log"
        } else {
            if (-not $avgOk) {
                $reasons += ("published average {0:F1}/s is below 55/s" -f $avgPublished)
            }
            if (-not $runOk) {
                $reasons += ("{0} consecutive samples at 0 published (limit 2)" -f $maxZeroRun)
            }
        }
        Add-Line ("reason: {0}" -f ($reasons -join "; "))
        if ($WithFFplay) {
            Add-Line "The old windows-capture wrapper produced 0 acquired / 61 timeouts in this state;"
            Add-Line "a steady zero here is a hard fail, not a startup artifact."
        }
        $status = 2
    }
} catch {
    $fatal = $true
    Add-Line ""
    Add-Line ("ERROR: {0}" -f $_.Exception.Message)
} finally {
    # ffplay must never outlive the check.
    if ($ffplayProcess -and -not $ffplayProcess.HasExited) {
        Write-Step "stopping ffplay"
        Stop-Process -Id $ffplayProcess.Id -Force -ErrorAction SilentlyContinue
        try { [void]$ffplayProcess.WaitForExit(5000) } catch { }
    }
    if ($appProcess -and -not $appProcess.HasExited) {
        Stop-Ferrous $appProcess
    }

    # Copy the log next to the summary for later inspection.
    if (Test-Path -LiteralPath $LogPath) {
        Copy-Item -LiteralPath $LogPath -Destination (Join-Path $OutDir $LogName) `
            -Force -ErrorAction SilentlyContinue
    }
}

if ($fatal) {
    $status = 1
    # Read the log only after the app has been stopped, so the tail is complete
    # and the file is not still being written.
    if (Test-Path -LiteralPath $LogPath) {
        Add-Line ""
        Add-Line "--- app log tail ---"
        foreach ($line in @(Get-Content -LiteralPath $LogPath -Tail 25 -ErrorAction SilentlyContinue)) {
            Add-Line $line
        }
        Add-Line "--------------------"
    }
}

Add-Line ""
Add-Line ("log: {0}" -f (Join-Path $OutDir $LogName))
$SummaryLines | Set-Content -LiteralPath $SummaryPath -Encoding utf8

Write-Host ""
Write-Host ("Summary: {0}" -f $SummaryPath)
Write-Host ("Config:  {0}" -f $ConfigDir)
exit $status
