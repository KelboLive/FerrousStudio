# Ferrous capture matrix (WGC window vs DXGI display).
#
# Runs the comparison the WGC/DXGI decision needs: for each capture source,
# sample the Ferrous process's GPU engines in four pointer states while
# recording the app's own UI redraw rate from FERROUS_PERF_LOG:
#
#   outside_still  pointer parked off the window, no motion
#   inside_still   pointer over the window, no motion
#   inside_moving  pointer over the window moved with real relative injection
#                  (SendInput MOUSEEVENTF_MOVE + NOCOALESCE, not SetCursorPos)
#   inside_drag    left button held and moved the same way
#
# Sources:
#   - WGC window capture of a borderless animated stand-in window
#     (tools\standin-1440p.ps1), which is the same WGC path as Game Capture
#   - DXGI display capture of the primary monitor showing that stand-in
#   - or one or more -Scene JSON files you provide
#
# GPU sampling is delegated to the hardened tools\gpu-watch.ps1 (per-pid 3D,
# Copy, VideoEncode, VideoDecode). Capture health and copy counts come from
# FERROUS_CAPTURE_STATS=1; readbacks and missed frames come from the
# FERROUS_PERF_LOG perf line. One CSV is written: one row per measured phase.
#
# The script never edits the live profile: -ConfigDir is copied to %TEMP%. It
# refuses to run while another Ferrous is open (pass -AllowOtherFerrous only
# when you accept the interference) and only stops the pid it started.
#
# Usage:
#   pwsh -File tools/capture-matrix.ps1
#   pwsh -File tools/capture-matrix.ps1 -Seconds 60
#   pwsh -File tools/capture-matrix.ps1 -Source wgc
#   pwsh -File tools/capture-matrix.ps1 -Source dxgi -Output "$env:TEMP\dxgi.csv"
#   pwsh -File tools/capture-matrix.ps1 -Scene .\my-scene.json -Exe .\target\release\ferrous.exe
#   pwsh -File tools/capture-matrix.ps1 -DryRun
#   pwsh -File tools/capture-matrix.ps1 -Manual        # print human steps only
#
# Exit codes:
#   0  matrix completed (all requested sources measured)
#   1  setup/launch error
#   2  one or more sources could not be measured (see summary)
#   3  manual intervention required (non-interactive desktop, pointer injection
#      blocked, no app log, or -Manual); no rows are invented
#
# Limitations that need a person at the PC are printed and written to
# <output>.manual.txt: a remote/headless session cannot inject a real pointer,
# and a source that is not delivering frames is reported as unavailable rather
# than measured.

#Requires -Version 7.0

[CmdletBinding()]
param(
    [string]$Exe = "target\release\ferrous.exe",

    # Config folder to COPY (read-only).
    [string]$ConfigDir = (Join-Path $env:APPDATA "Ferrous Studio"),

    # One or more scene JSON files. When present they replace the generated
    # WGC/DXGI scenes. Each file's base name becomes the source label.
    [string[]]$Scene = @(),

    # Generated sources: auto (both), wgc, dxgi.
    [ValidateSet("auto", "wgc", "dxgi")]
    [string]$Source = "auto",

    # Seconds of GPU sampling per phase. 60 matches the established baseline.
    [ValidateRange(3, 3600)]
    [int]$Seconds = 20,

    [ValidateRange(1, 30)]
    [int]$Interval = 1,

    # Settle time after the app window appears, and between phases.
    [ValidateRange(0, 120)]
    [int]$WarmupSeconds = 8,
    [ValidateRange(1, 60)]
    [int]$SettleSeconds = 3,

    # Canvas and app client size. The GPU baseline is 2560x1440; the app is
    # 1280x760 like the existing capture tests.
    [ValidateRange(320, 7680)][int]$Width = 2560,
    [ValidateRange(200, 4320)][int]$Height = 1440,
    [ValidateRange(1, 240)][int]$Fps = 60,
    [ValidateRange(640, 3840)][int]$ClientWidth = 1280,
    [ValidateRange(480, 2160)][int]$ClientHeight = 760,

    # Borderless stand-in window used as the WGC target and as the DXGI content.
    [string]$StandInTitle = "Ferrous Capture Matrix Stand-in",
    [ValidateRange(1, 240)][int]$StandInFps = 60,

    # Skip the stand-in and use the current desktop as DXGI content. A generated
    # WGC source then has no target and is skipped.
    [switch]$NoStandIn,

    [string]$Output = "",
    [string]$WorkDir = "",
    [switch]$Force,

    # Keep the raw per-phase gpu-watch CSVs. The isolated configs and app logs
    # are kept either way; the matrix CSV and summary are always written.
    [switch]$KeepRaw,

    # Allow another Ferrous process to stay open. Only this run's pid is
    # stopped; the other instance can distort the per-pid numbers.
    [switch]$AllowOtherFerrous,

    # Debug builds log to stderr instead of ferrous-studio.log. Redirect stderr
    # to <config>\ferrous-studio.log so the matrix can parse it. Do not combine
    # this with a release build that already writes that file.
    [switch]$RedirectStderr,

    # Prepare configs and print the manual procedure without launching.
    [switch]$Manual,

    # Prepare configs, print them, and exit without launching.
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$PwshPath = (Get-Command pwsh -ErrorAction Stop).Source
$WatchScript = Join-Path $PSScriptRoot "gpu-watch.ps1"
$StandInScript = Join-Path $PSScriptRoot "standin-1440p.ps1"
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:AppProcess = $null
$script:AppPid = 0
$script:StandInProcess = $null
$script:PhaseRows = [System.Collections.Generic.List[object]]::new()
$script:Skipped = [System.Collections.Generic.List[string]]::new()
$script:MetaLines = [System.Collections.Generic.List[string]]::new()
$script:ExitStatus = 0

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Add-Meta([string]$Text = "") {
    $script:MetaLines.Add($Text)
    Write-Host $Text
}

function Get-FullPath([string]$Path, [string]$Base = "") {
    if ([System.IO.Path]::IsPathRooted($Path)) { return [System.IO.Path]::GetFullPath($Path) }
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
    if (Test-Path -LiteralPath $full) { Remove-Item -LiteralPath $full -Recurse -Force }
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

function Quote-Arg([string]$Value) {
    if ($Value -match '[\s"]') { return '"' + ($Value -replace '"', '\"') + '"' }
    return $Value
}

function Get-FileInfoLine([string]$Path) {
    $item = Get-Item -LiteralPath $Path
    $hash = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    return ("{0} | {1:N0} bytes | {2} | SHA-256 {3}" -f
        $item.FullName, $item.Length, $item.VersionInfo.FileVersion, $hash)
}

# ---------------------------------------------------------------------------
# Win32 helpers: window lookup/resize/focus, real mouse injection.
# ---------------------------------------------------------------------------
$nativeSource = @'
using System;
using System.Text;
using System.Runtime.InteropServices;

public static class FerrousMatrixNative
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

    [StructLayout(LayoutKind.Explicit)]
    public struct INPUTUNION
    {
        [FieldOffset(0)] public MOUSEINPUT mi;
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
    public static extern bool GetClientRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("user32.dll")]
    public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int command);
    [DllImport("user32.dll")]
    public static extern bool GetCursorPos(out POINT point);
    [DllImport("user32.dll")]
    public static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll", SetLastError = true)]
    public static extern uint SendInput(uint nInputs, INPUT[] inputs, int cbSize);
    [DllImport("kernel32.dll")]
    public static extern uint SetThreadExecutionState(uint flags);

    public const uint INPUT_MOUSE = 0;
    public const uint MOUSEEVENTF_MOVE = 0x0001;
    public const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
    public const uint MOUSEEVENTF_LEFTUP = 0x0004;
    public const uint MOUSEEVENTF_ABSOLUTE = 0x8000;
    public const uint MOUSEEVENTF_VIRTUALDESK = 0x4000;
    public const uint MOUSEEVENTF_MOVE_NOCOALESCE = 0x2000;

    private static bool Send(INPUT input)
    {
        INPUT[] one = new INPUT[1];
        one[0] = input;
        return SendInput(1, one, Marshal.SizeOf(typeof(INPUT))) == 1;
    }

    private static INPUT Mouse(int dx, int dy, uint flags)
    {
        INPUT i = new INPUT();
        i.type = INPUT_MOUSE;
        i.u.mi.dx = dx;
        i.u.mi.dy = dy;
        i.u.mi.dwFlags = flags;
        return i;
    }

    public static bool MoveRelative(int dx, int dy)
    {
        return Send(Mouse(dx, dy, MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE));
    }

    public static bool MoveAbsolute(int x, int y)
    {
        int vx = GetSystemMetrics(76);
        int vy = GetSystemMetrics(77);
        int vw = Math.Max(1, GetSystemMetrics(78));
        int vh = Math.Max(1, GetSystemMetrics(79));
        int nx = (int)Math.Round((x - vx) * 65535.0 / Math.Max(1, vw - 1));
        int ny = (int)Math.Round((y - vy) * 65535.0 / Math.Max(1, vh - 1));
        return Send(Mouse(nx, ny,
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK));
    }

    public static bool LeftDown()
    {
        return Send(Mouse(0, 0, MOUSEEVENTF_LEFTDOWN));
    }

    public static bool LeftUp()
    {
        return Send(Mouse(0, 0, MOUSEEVENTF_LEFTUP));
    }

    public static int CursorX() { POINT p; GetCursorPos(out p); return p.X; }
    public static int CursorY() { POINT p; GetCursorPos(out p); return p.Y; }
    public static void DisplayRequired() { SetThreadExecutionState(0x80000003); }
    public static void DisplayRelease() { SetThreadExecutionState(0x80000000); }
}
'@

if (-not ("FerrousMatrixNative" -as [type])) {
    Add-Type -TypeDefinition $nativeSource -Language CSharp
}

$script:WindowList = $null

function Get-VisibleWindows {
    $script:WindowList = [System.Collections.Generic.List[object]]::new()
    $callback = {
        param([IntPtr]$hWnd, [IntPtr]$lParam)
        if ([FerrousMatrixNative]::IsWindowVisible($hWnd)) {
            $text = [System.Text.StringBuilder]::new(512)
            [void][FerrousMatrixNative]::GetWindowTextW($hWnd, $text, 512)
            if ($text.Length -gt 0) {
                $rect = New-Object FerrousMatrixNative+RECT
                [void][FerrousMatrixNative]::GetWindowRect($hWnd, [ref]$rect)
                $processId = [uint32]0
                [void][FerrousMatrixNative]::GetWindowThreadProcessId($hWnd, [ref]$processId)
                $script:WindowList.Add([pscustomobject]@{
                    Handle    = $hWnd
                    Title     = $text.ToString()
                    ProcessId = $processId
                    Left      = $rect.Left
                    Top       = $rect.Top
                    Width     = $rect.Right - $rect.Left
                    Height    = $rect.Bottom - $rect.Top
                    Right     = $rect.Right
                    Bottom    = $rect.Bottom
                })
            }
        }
        return $true
    }
    [void][FerrousMatrixNative]::EnumWindows($callback, [IntPtr]::Zero)
    return $script:WindowList
}

function Find-WindowByProcess([int]$ProcessId) {
    return Get-VisibleWindows |
        Where-Object { $_.ProcessId -eq $ProcessId } |
        Sort-Object { $_.Width * $_.Height } -Descending |
        Select-Object -First 1
}

function Find-WindowByTitle([string]$Substring) {
    return Get-VisibleWindows |
        Where-Object { $_.Title.IndexOf($Substring, [System.StringComparison]::OrdinalIgnoreCase) -ge 0 } |
        Sort-Object { $_.Width * $_.Height } -Descending |
        Select-Object -First 1
}

function Resize-Client([IntPtr]$Handle, [int]$Width, [int]$Height) {
    $outer = New-Object FerrousMatrixNative+RECT
    $client = New-Object FerrousMatrixNative+RECT
    [void][FerrousMatrixNative]::ShowWindow($Handle, 9)   # SW_RESTORE
    for ($attempt = 0; $attempt -lt 4; $attempt++) {
        [void][FerrousMatrixNative]::GetWindowRect($Handle, [ref]$outer)
        [void][FerrousMatrixNative]::GetClientRect($Handle, [ref]$client)
        $nonW = ($outer.Right - $outer.Left) - ($client.Right - $client.Left)
        $nonH = ($outer.Bottom - $outer.Top) - ($client.Bottom - $client.Top)
        $targetW = $Width + $nonW
        $targetH = $Height + $nonH
        if ((($outer.Right - $outer.Left) -eq $targetW) -and
            (($outer.Bottom - $outer.Top) -eq $targetH)) { break }
        # SWP_NOZORDER | SWP_NOACTIVATE; a visible position well inside the monitor.
        [void][FerrousMatrixNative]::SetWindowPos($Handle, [IntPtr]::Zero, 80, 80, $targetW, $targetH, [uint32]0x0014)
        Start-Sleep -Milliseconds 150
    }
    [void][FerrousMatrixNative]::GetClientRect($Handle, [ref]$client)
    return [pscustomobject]@{
        Width = $client.Right - $client.Left
        Height = $client.Bottom - $client.Top
    }
}

function Stop-ProcessTree([System.Diagnostics.Process]$Process, [string]$Label) {
    if (-not $Process) { return }
    try {
        $Process.Refresh()
        if ($Process.HasExited) { return }
        Write-Step "closing $Label (pid $($Process.Id))"
        [void]$Process.CloseMainWindow()
        if (-not $Process.WaitForExit(12000)) {
            Stop-Process -Id $Process.Id -Force -ErrorAction SilentlyContinue
        }
    } catch { }
}

function Test-InteractivePointer {
    $x0 = [FerrousMatrixNative]::CursorX()
    $y0 = [FerrousMatrixNative]::CursorY()
    $ok = [FerrousMatrixNative]::MoveRelative(2, 2)
    Start-Sleep -Milliseconds 120
    $x1 = [FerrousMatrixNative]::CursorX()
    $y1 = [FerrousMatrixNative]::CursorY()
    [void][FerrousMatrixNative]::MoveRelative(-2, -2)
    if (-not $ok) { return "SendInput rejected the synthetic move" }
    if ($x0 -eq $x1 -and $y0 -eq $y1) { return "the cursor did not move (non-interactive desktop or pointer blocked)" }
    return $null
}

function Set-Pointer([int]$X, [int]$Y) {
    [void][FerrousMatrixNative]::MoveAbsolute($X, $Y)
    Start-Sleep -Milliseconds 60
}

function Get-OutsidePoint($AppRect) {
    $vx = [int][FerrousMatrixNative]::GetSystemMetrics(76)
    $vy = [int][FerrousMatrixNative]::GetSystemMetrics(77)
    $vw = [int][FerrousMatrixNative]::GetSystemMetrics(78)
    $vh = [int][FerrousMatrixNative]::GetSystemMetrics(79)
    $appLeft = [int]$AppRect.Left
    $appTop = [int]$AppRect.Top
    $appRight = [int]$AppRect.Right
    $appBottom = [int]$AppRect.Bottom
    $right = $vx + $vw - 4
    $bottom = $vy + $vh - 4
    $c1x = [Math]::Min($right, $appRight + 70)
    $c1y = [Math]::Max($vy + 4, $appTop + 40)
    $c2x = [Math]::Max($vx + 4, $appLeft - 70)
    $c2y = [Math]::Max($vy + 4, $appTop + 40)
    $c3x = $vx + 4
    $c3y = $vy + 4
    $c4x = $right
    $c4y = $bottom
    $candidates = @(
        @($c1x, $c1y),
        @($c2x, $c2y),
        @($c3x, $c3y),
        @($c4x, $c4y)
    )
    foreach ($c in $candidates) {
        $x = [int]$c[0]; $y = [int]$c[1]
        $inside = $x -ge $appLeft -and $x -le $appRight -and
                  $y -ge $appTop -and $y -le $appBottom
        if (-not $inside -and $x -ge $vx -and $x -le $right -and $y -ge $vy -and $y -le $bottom) {
            return [pscustomobject]@{ X = $x; Y = $y }
        }
    }
    return [pscustomobject]@{ X = 2; Y = 2 }
}

function Invoke-Motion([System.Diagnostics.Process]$Watch, [bool]$Drag, [int]$MinX, [int]$MaxX, [int]$MinY, [int]$MaxY) {
    $deadline = (Get-Date).AddSeconds($Seconds + 20)
    $dirX = 1
    $dirY = 1
    if ($Drag) { [void][FerrousMatrixNative]::LeftDown() }
    try {
        while (-not $Watch.HasExited -and (Get-Date) -lt $deadline) {
            $x = [FerrousMatrixNative]::CursorX()
            $y = [FerrousMatrixNative]::CursorY()
            if ($x -ge $MaxX) { $dirX = -1 } elseif ($x -le $MinX) { $dirX = 1 }
            if ($y -ge $MaxY) { $dirY = -1 } elseif ($y -le $MinY) { $dirY = 1 }
            # 9 px every ~8 ms is in the range of a real gaming mouse's packet
            # stream and still generates non-coalesced relative motion.
            [void][FerrousMatrixNative]::MoveRelative(9 * $dirX, 4 * $dirY)
            Start-Sleep -Milliseconds 8
        }
    } finally {
        if ($Drag) { [void][FerrousMatrixNative]::LeftUp() }
    }
}

# ---------------------------------------------------------------------------
# Config/scene helpers.
# ---------------------------------------------------------------------------
function Copy-BaseConfig([string]$Destination) {
    if (Test-Path -LiteralPath $Destination) {
        if (Test-InTemp $Destination) { Remove-Item -LiteralPath $Destination -Recurse -Force }
        else { throw "refusing to replace a non-temp config directory: $Destination" }
    }
    New-Item -ItemType Directory -Path $Destination -Force | Out-Null
    if (Test-Path -LiteralPath $ConfigDir) {
        Copy-Item -Path (Join-Path $ConfigDir "*") -Destination $Destination -Recurse -Force
    }
    foreach ($stale in @("ferrous-studio.log", "ferrous-studio.previous.log")) {
        $p = Join-Path $Destination $stale
        if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Force }
    }
    New-Item -ItemType Directory -Path (Join-Path $Destination "profiles"), (Join-Path $Destination "collections") -Force | Out-Null
    return $Destination
}

function Write-MatrixProfile([string]$ConfigRoot) {
    $profilePath = Join-Path $ConfigRoot "profiles\Default.json"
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
    Set-JsonProp $video "gpu_preview" $true

    $ui = Ensure-JsonObject $profile "ui"
    Set-JsonProp $ui "theme" "glass"
    Set-JsonProp $ui "glass" 2
    Set-JsonProp $ui "preview_enabled" $true
    Set-JsonProp $ui "preview_slow_when_inactive" $false
    Set-JsonProp $ui "preview_max_fps" 15
    Set-JsonProp $ui "max_fps" 30
    Set-JsonProp $ui "setup_done" $true
    Set-JsonProp $ui "tour_done" $true
    Set-JsonProp $ui "check_updates" $false

    if ($null -eq $profile.PSObject.Properties["links"]) { Set-JsonProp $profile "links" @() }
    foreach ($link in @($profile.links)) {
        if ($null -ne $link) { Set-JsonProp $link "enabled" $false }
    }
    $remote = Ensure-JsonObject $profile "remote"
    Set-JsonProp $remote "enabled" $false
    Set-JsonProp $profile "hotkeys" @()

    Write-JsonFile $profilePath $profile
    Write-JsonFile (Join-Path $ConfigRoot "active.json") ([ordered]@{
        profile    = "Default"
        collection = "Default"
    })
}

# ---------------------------------------------------------------------------
# gpu-watch phase.
# ---------------------------------------------------------------------------
function Invoke-Phase([string]$ConfigRoot, [string]$RawCsv, [string]$Phase) {
    $appPid = $script:AppPid
    $log = Join-Path $ConfigRoot "ferrous-studio.log"
    $window = Find-WindowByProcess $appPid
    if (-not $window) { throw "the Ferrous window disappeared before phase $Phase" }
    $rect = New-Object FerrousMatrixNative+RECT
    [void][FerrousMatrixNative]::GetWindowRect($window.Handle, [ref]$rect)
    $appRect = [pscustomobject]@{
        Left = [int]$rect.Left; Top = [int]$rect.Top
        Right = [int]$rect.Right; Bottom = [int]$rect.Bottom
    }
    $centerX = [int](([int]$appRect.Left + [int]$appRect.Right) / 2)
    $centerY = [int](([int]$appRect.Top + [int]$appRect.Bottom) / 2)
    $minX = [int]$appRect.Left + 80
    $maxX = [int]$appRect.Right - 80
    $minY = [int]$appRect.Top + 80
    $maxY = [int]$appRect.Bottom - 80
    if ($minX -ge $maxX) { $minX = [int]$appRect.Left + 10; $maxX = [int]$appRect.Right - 10 }
    if ($minY -ge $maxY) { $minY = [int]$appRect.Top + 10; $maxY = [int]$appRect.Bottom - 10 }

    if ($Phase -eq "outside_still") {
        $p = Get-OutsidePoint $appRect
        Set-Pointer $p.X $p.Y
    } else {
        [void][FerrousMatrixNative]::ShowWindow($window.Handle, 9)
        [void][FerrousMatrixNative]::SetForegroundWindow($window.Handle)
        Start-Sleep -Milliseconds 250
        if ($Phase -eq "inside_drag") {
            Set-Pointer $centerX $centerY
        } else {
            $jitterX = [int](([Math]::Sin([DateTime]::Now.Millisecond / 100.0)) * 6)
            $jitterY = [int](([Math]::Cos([DateTime]::Now.Millisecond / 100.0)) * 6)
            Set-Pointer ($centerX + $jitterX) ($centerY + $jitterY)
        }
    }

    Write-Step ("phase {0}: sampling {1} s -> {2}" -f $Phase, $Seconds, $RawCsv)
    if (Test-Path -LiteralPath $RawCsv) { Remove-Item -LiteralPath $RawCsv -Force }
    $watchOut = "$RawCsv.out"
    $watchErr = "$RawCsv.err"
    $watchArgs = @(
        "-NoLogo", "-NoProfile", "-NonInteractive",
        "-File", (Quote-Arg $WatchScript),
        "-ProcessId", "$appPid",
        "-Seconds", "$Seconds",
        "-Interval", "$Interval",
        "-Csv", (Quote-Arg $RawCsv)
    )
    $phaseStart = Get-Date
    $watch = Start-Process -FilePath $PwshPath -ArgumentList $watchArgs -PassThru -WindowStyle Hidden `
        -RedirectStandardOutput $watchOut -RedirectStandardError $watchErr
    $deadline = (Get-Date).AddSeconds($Seconds + 30)
    try {
        if ($Phase -eq "inside_moving") {
            Invoke-Motion $watch $false $minX $maxX $minY $maxY
        } elseif ($Phase -eq "inside_drag") {
            Invoke-Motion $watch $true $minX $maxX $minY $maxY
        }
        while (-not $watch.HasExited -and (Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 150
        }
        if (-not $watch.HasExited) {
            Stop-Process -Id $watch.Id -Force -ErrorAction SilentlyContinue
            throw "gpu-watch did not finish for phase $Phase"
        }
    } finally {
        if ($Phase -eq "inside_drag") { [void][FerrousMatrixNative]::LeftUp() }
    }
    $phaseEnd = Get-Date
    if ($watch.ExitCode -ne 0) {
        $tail = if (Test-Path -LiteralPath $watchErr) { (Get-Content -LiteralPath $watchErr -Tail 5) -join " " } else { "" }
        throw ("gpu-watch exited {0} for {1}{2}" -f $watch.ExitCode, $Phase, $(if ($tail) { ": $tail" } else { "" }))
    }
    if (-not (Test-Path -LiteralPath $RawCsv)) { throw "gpu-watch wrote no CSV for $Phase" }

    Start-Sleep -Seconds $SettleSeconds
    return [pscustomobject]@{
        Phase     = $Phase
        Start     = $phaseStart
        End       = $phaseEnd
        RawCsv    = $RawCsv
        WatchOut  = $watchOut
        WatchErr  = $watchErr
    }
}

function Get-GpuStats([string]$Csv) {
    $rows = @(Import-Csv -LiteralPath $Csv)
    if ($rows.Count -eq 0) { throw "no samples in $Csv" }
    $g3 = @($rows | ForEach-Object { [double]$_."3D" })
    $copy = @($rows | ForEach-Object { [double]$_.Copy })
    $enc = @($rows | ForEach-Object { [double]$_.VideoEncode })
    $dec = @($rows | ForEach-Object { [double]$_.VideoDecode })
    $max = @($rows | ForEach-Object { [double]$_.Max })
    $s3 = $g3 | Measure-Object -Average -Minimum -Maximum
    $sc = $copy | Measure-Object -Average
    $se = $enc | Measure-Object -Average
    $sd = $dec | Measure-Object -Average
    $sm = $max | Measure-Object -Average
    return [pscustomobject]@{
        Samples = $rows.Count
        Gpu3dAvg = [Math]::Round($s3.Average, 2)
        Gpu3dMin = [Math]::Round($s3.Minimum, 2)
        Gpu3dMax = [Math]::Round($s3.Maximum, 2)
        CopyAvg = [Math]::Round($sc.Average, 2)
        EncodeAvg = [Math]::Round($se.Average, 2)
        DecodeAvg = [Math]::Round($sd.Average, 2)
        MaxAvg = [Math]::Round($sm.Average, 2)
    }
}

# ---------------------------------------------------------------------------
# Log parsing.
# ---------------------------------------------------------------------------
function Read-AppLog([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    $uiPattern = '^\s*\[(?<ts>\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.\d+)?Z[^\]]*\]\s+UI redraws:\s+(?<rate>[\d.]+)/s'
    $perfPattern = '^\s*\[(?<ts>\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.\d+)?Z[^\]]*\]\s+perf:\s+(?<body>.*)$'
    $wgcPattern = '^\s*\[(?<ts>\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.\d+)?Z[^\]]*\]\s+capture:\s+(?<w>\d+)x(?<h>\d+)\s+delivered\s+(?<del>[\d.]+)/s,\s+accepted\s+(?<acc>[\d.]+)/s,\s+copies\s+(?<cop>[\d.]+)/frame.*?dropped\s+(?<drop>[\d.]+)/s.*?path\s+(?<path>\w+)'
    $dxgiPattern = '^\s*\[(?<ts>\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.\d+)?Z[^\]]*\]\s+dxgi capture:\s+(?<w>\d+)x(?<h>\d+)\s+acquired\s+(?<acq>[\d.]+)/s,\s+published\s+(?<pub>[\d.]+)/s,\s+dropped\s+(?<drop>[\d.]+)/s,\s+timeouts\s+(?<to>[\d.]+)/s(?:,\s+lost\s+(?<lost>[\d.]+)/s)?.*?path\s+(?<path>[a-z+]+)'

    $events = [System.Collections.Generic.List[object]]::new()
    foreach ($line in (Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue)) {
        $m = [regex]::Match($line, $uiPattern)
        if ($m.Success) {
            $utc = [datetime]::ParseExact($m.Groups["ts"].Value, "yyyy-MM-ddTHH:mm:ss", $inv)
            $events.Add([pscustomobject]@{
                Kind = "ui"; Time = [datetime]::SpecifyKind($utc, "Utc").ToLocalTime()
                Rate = [double]::Parse($m.Groups["rate"].Value, $inv)
                Line = $line
            })
            continue
        }
        $m = [regex]::Match($line, $perfPattern)
        if ($m.Success) {
            $utc = [datetime]::ParseExact($m.Groups["ts"].Value, "yyyy-MM-ddTHH:mm:ss", $inv)
            $body = $m.Groups["body"].Value
            $missed = $null
            if ($body -match 'missed\s+(?<n>\d+)') { $missed = [int]$Matches.n }
            $readbacks = $null
            if ($body -match 'readbacks\s+(?<n>[\d.]+)') { $readbacks = [double]::Parse($Matches.n, $inv) }
            $copies = $null
            if ($body -match 'canvas copies\s+(?<n>[\d.]+)') { $copies = [double]::Parse($Matches.n, $inv) }
            $damageTiles = $null
            $damagePct = $null
            if ($body -match 'damage\s+(?<t>[\d.]+)\s+tiles/frame over\s+\d+\s+frames\s+\((?<p>[\d.]+)% of\s+\d+\s+tiles\)') {
                $damageTiles = [double]::Parse($Matches.t, $inv)
                $damagePct = [double]::Parse($Matches.p, $inv)
            }
            $fallbacks = $null
            if ($body -match 'fallbacks\s+(?<n>[\d.]+)') { $fallbacks = [double]::Parse($Matches.n, $inv) }
            $events.Add([pscustomobject]@{
                Kind = "perf"; Time = [datetime]::SpecifyKind($utc, "Utc").ToLocalTime()
                Missed = $missed; Readbacks = $readbacks; CanvasCopies = $copies
                DamageTiles = $damageTiles; DamagePct = $damagePct; Fallbacks = $fallbacks
                Line = $line
            })
            continue
        }
        $m = [regex]::Match($line, $wgcPattern, [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
        if ($m.Success) {
            $utc = [datetime]::ParseExact($m.Groups["ts"].Value, "yyyy-MM-ddTHH:mm:ss", $inv)
            $events.Add([pscustomobject]@{
                Kind = "wgc"; Time = [datetime]::SpecifyKind($utc, "Utc").ToLocalTime()
                Delivered = [double]::Parse($m.Groups["del"].Value, $inv)
                Accepted = [double]::Parse($m.Groups["acc"].Value, $inv)
                Copies = [double]::Parse($m.Groups["cop"].Value, $inv)
                Dropped = [double]::Parse($m.Groups["drop"].Value, $inv)
                Path = $m.Groups["path"].Value
                Line = $line
            })
            continue
        }
        $m = [regex]::Match($line, $dxgiPattern, [System.Text.RegularExpressions.RegexOptions]::IgnoreCase)
        if ($m.Success) {
            $utc = [datetime]::ParseExact($m.Groups["ts"].Value, "yyyy-MM-ddTHH:mm:ss", $inv)
            $events.Add([pscustomobject]@{
                Kind = "dxgi"; Time = [datetime]::SpecifyKind($utc, "Utc").ToLocalTime()
                Delivered = [double]::Parse($m.Groups["acq"].Value, $inv)
                Accepted = [double]::Parse($m.Groups["pub"].Value, $inv)
                Copies = $null
                Dropped = [double]::Parse($m.Groups["drop"].Value, $inv)
                Timeouts = [double]::Parse($m.Groups["to"].Value, $inv)
                Lost = if ($m.Groups["lost"].Success) { [double]::Parse($m.Groups["lost"].Value, $inv) } else { 0.0 }
                Path = $m.Groups["path"].Value
                Line = $line
            })
        }
    }
    return $events
}

function Get-PhaseMetrics($PhaseRecord, $Events) {
    $stats = Get-GpuStats $PhaseRecord.RawCsv
    $start = $PhaseRecord.Start
    $end = $PhaseRecord.End
    $windowEnd = $end.AddSeconds(6)
    $ui = @($Events | Where-Object { $_.Kind -eq "ui" -and $_.Time -ge $start -and $_.Time -le $windowEnd })
    $perf = @($Events | Where-Object { $_.Kind -eq "perf" -and $_.Time -ge $start -and $_.Time -le $windowEnd })
    $capture = @($Events | Where-Object {
        ($_.Kind -eq "wgc" -or $_.Kind -eq "dxgi") -and $_.Time -ge $start -and $_.Time -le $windowEnd
    } | Sort-Object Time)

    $redrawAvg = $null; $redrawMin = $null; $redrawMax = $null; $uiLines = $ui.Count
    if ($uiLines -gt 0) {
        $m = $ui | Measure-Object -Property Rate -Average -Minimum -Maximum
        $redrawAvg = [Math]::Round($m.Average, 2)
        $redrawMin = [Math]::Round($m.Minimum, 2)
        $redrawMax = [Math]::Round($m.Maximum, 2)
    }
    $readbacks = $null; $canvasCopies = $null; $missed = $null
    $damageTiles = $null; $damagePct = $null; $fallbacks = $null
    if ($perf.Count -gt 0) {
        $rb = @($perf | Where-Object { $null -ne $_.Readbacks } | ForEach-Object { $_.Readbacks })
        if ($rb.Count -gt 0) { $readbacks = [Math]::Round((($rb | Measure-Object -Average).Average), 4) }
        $cc = @($perf | Where-Object { $null -ne $_.CanvasCopies } | ForEach-Object { $_.CanvasCopies })
        if ($cc.Count -gt 0) { $canvasCopies = [Math]::Round((($cc | Measure-Object -Average).Average), 4) }
        $mi = @($perf | Where-Object { $null -ne $_.Missed } | ForEach-Object { $_.Missed })
        if ($mi.Count -gt 0) { $missed = ($mi | Measure-Object -Maximum).Maximum }
        $dt = @($perf | Where-Object { $null -ne $_.DamageTiles } | ForEach-Object { $_.DamageTiles })
        if ($dt.Count -gt 0) { $damageTiles = [Math]::Round((($dt | Measure-Object -Average).Average), 2) }
        $dp = @($perf | Where-Object { $null -ne $_.DamagePct } | ForEach-Object { $_.DamagePct })
        if ($dp.Count -gt 0) { $damagePct = [Math]::Round((($dp | Measure-Object -Average).Average), 3) }
        $fb = @($perf | Where-Object { $null -ne $_.Fallbacks } | ForEach-Object { $_.Fallbacks })
        if ($fb.Count -gt 0) { $fallbacks = [Math]::Round((($fb | Measure-Object -Average).Average), 3) }
    }
    $capPath = ""; $capDel = $null; $capAcc = $null; $capCopies = $null; $capDropped = $null
    $capTimeouts = $null; $capLost = $null; $capNote = ""
    if ($capture.Count -gt 0) {
        $last = $capture[$capture.Count - 1]
        $capPath = [string]$last.Path
        $capDel = [Math]::Round([double]$last.Delivered, 1)
        $capAcc = [Math]::Round([double]$last.Accepted, 1)
        if ($null -ne $last.Copies) { $capCopies = [Math]::Round([double]$last.Copies, 3) }
        $capDropped = [Math]::Round([double]$last.Dropped, 1)
        if ($last.PSObject.Properties["Timeouts"]) {
            $capTimeouts = [Math]::Round([double]$last.Timeouts, 1)
            $capLost = [Math]::Round([double]$last.Lost, 1)
        }
    } else {
        $capNote = "no capture stats in this phase"
    }

    return [pscustomobject]@{
        Samples = $stats.Samples
        Gpu3dAvg = $stats.Gpu3dAvg; Gpu3dMin = $stats.Gpu3dMin; Gpu3dMax = $stats.Gpu3dMax
        CopyAvg = $stats.CopyAvg; EncodeAvg = $stats.EncodeAvg; DecodeAvg = $stats.DecodeAvg
        RedrawAvg = $redrawAvg; RedrawMin = $redrawMin; RedrawMax = $redrawMax; UiLines = $uiLines
        CapturePath = $capPath; CaptureDelivered = $capDel; CaptureAccepted = $capAcc
        CaptureCopies = $capCopies; CaptureDropped = $capDropped
        CaptureTimeouts = $capTimeouts; CaptureLost = $capLost
        PipeReadbacks = $readbacks; PipeCanvasCopies = $canvasCopies; MissedFrames = $missed
        DamageTiles = $damageTiles; DamagePct = $damagePct; Fallbacks = $fallbacks
        CaptureNote = $capNote
    }
}

function Get-CaptureReady([string]$LogPath, [string]$Kind, [int]$TimeoutSeconds = 25) {
    if (-not (Test-Path -LiteralPath $LogPath)) { return @{ Ok = $false; Reason = "no app log at $LogPath (a debug build logs to stderr; use a release build)" } }
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        $tail = Get-Content -LiteralPath $LogPath -Tail 200 -ErrorAction SilentlyContinue
        if ($Kind -eq "wgc") {
            foreach ($line in $tail) {
                if ($line -match 'capture:\s+\d+x\d+\s+delivered\s+[\d.]+/s,\s+accepted\s+(?<n>[1-9][\d.]*)/s') {
                    return @{ Ok = $true; Reason = "" }
                }
            }
        } elseif ($Kind -eq "dxgi") {
            foreach ($line in $tail) {
                if ($line -match 'dxgi capture:\s+\d+x\d+\s+acquired\s+[\d.]+/s,\s+published\s+(?<n>[1-9][\d.]*)/s') {
                    return @{ Ok = $true; Reason = "" }
                }
            }
        }
        Start-Sleep -Milliseconds 500
    }
    return @{ Ok = $false; Reason = "no $Kind capture stats with frames in $LogPath within $TimeoutSeconds s" }
}

# ---------------------------------------------------------------------------
# Manual/fallback procedure.
# ---------------------------------------------------------------------------
function Get-ManualSteps([string[]]$ConfigRoots) {
    $roots = if ($ConfigRoots.Count -gt 0) { $ConfigRoots -join "`n  " } else { "<none prepared>" }
    return @(
        "Ferrous capture matrix: manual procedure (a person must be at the PC)",
        "",
        "This run was manual, or the automated run could not inject a real pointer or read the app log.",
        "Do not fill numbers in by hand: run the procedure below and keep the CSVs.",
        "",
        "1. Start the animated stand-in (leave it running):",
        "   pwsh -Sta -File `"$StandInScript`" -Title `"$StandInTitle`" -Width $Width -Height $Height -Fps $StandInFps",
        "",
        "2. Use an isolated config and launch Ferrous (never the live profile):",
        "   `$env:FERROUS_CONFIG_DIR = `"<one of the prepared configs>`"",
        "   `$env:FERROUS_PERF_LOG = `"1`"",
        "   `$env:FERROUS_CAPTURE_STATS = `"1`"",
        "   & `"$ExePath`"",
        "",
        "3. Resize the Ferrous client to ${ClientWidth}x${ClientHeight} and leave the preview on.",
        "",
        "4. Measure with the interactive probe (I idle, H hover, D drag, O outside, Q stop):",
        "   pwsh -File tools\gpu-probe.ps1 -ProcessId <pid> -ConfigDir <config> -MaxSeconds 600",
        "",
        "   Or run gpu-watch for one phase at a time while you reproduce it:",
        "   pwsh -File tools\gpu-watch.ps1 -ProcessId <pid> -Seconds $Seconds -Interval $Interval -Csv phase.csv",
        "   The app log's 'UI redraws: N/s' line gives the redraw rate when FERROUS_PERF_LOG=1.",
        "",
        "5. Use a REAL mouse for inside_moving and inside_drag. SetCursorPos produces no",
        "   relative/raw motion and will under-report the pointer path. Do not use it.",
        "",
        "6. Check the app log for WGC 'capture: ... copies X/frame' (expect 0) and the",
        "   perf line's 'readbacks' (expect 0). Keep the gpu-watch CSV and the log.",
        "",
        "Prepared configs:",
        "  $roots",
        ""
    )
}

function Write-ManualFile([string]$Path, [string[]]$ConfigRoots) {
    $steps = Get-ManualSteps $ConfigRoots
    $steps | Set-Content -LiteralPath $Path -Encoding utf8
    Write-Host ""
    $steps | ForEach-Object { Write-Host $_ }
}

# ---------------------------------------------------------------------------
# Preflight.
# ---------------------------------------------------------------------------
Write-Step "Ferrous capture matrix"

$ExePath = Get-FullPath $Exe $RepoRoot
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "app not found: $ExePath (build it first, e.g. cargo build --release -p ferrous)"
}
if (-not (Test-Path -LiteralPath $WatchScript)) { throw "gpu-watch not found: $WatchScript" }
if (-not $NoStandIn -and -not (Test-Path -LiteralPath $StandInScript)) {
    throw "stand-in helper not found: $StandInScript"
}

$existing = @(Get-Process -Name "Ferrous Studio", "ferrous" -ErrorAction SilentlyContinue)
if ($existing.Count -gt 0 -and -not $AllowOtherFerrous -and -not ($DryRun -or $Manual)) {
    throw ("Ferrous is already running (pid {0}); close it first, or pass -AllowOtherFerrous (the other instance will distort the per-pid GPU numbers)" -f
        (($existing | ForEach-Object Id) -join ", "))
}
if ($existing.Count -gt 0 -and -not ($DryRun -or $Manual)) {
    Write-Warning ("another Ferrous is running (pid {0}); only this run's pid is stopped" -f
        (($existing | ForEach-Object Id) -join ", "))
}

$video = Get-CimInstance Win32_VideoController |
    Where-Object { $_.CurrentRefreshRate -gt 0 } |
    Sort-Object CurrentHorizontalResolution -Descending |
    Select-Object -First 1
$display = if ($video) {
    "{0}x{1} @ {2} Hz" -f $video.CurrentHorizontalResolution, $video.CurrentVerticalResolution, $video.CurrentRefreshRate
} else { "unknown" }

if (-not $Output) {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $Output = Join-Path $env:TEMP "ferrous-capture-matrix-$stamp.csv"
}
$Output = Get-FullPath $Output
$outDir = Split-Path -Parent $Output
if (-not $outDir) { $outDir = (Get-Location).Path }
if (-not (Test-Path -LiteralPath $outDir)) { New-Item -ItemType Directory -Path $outDir -Force | Out-Null }
if (Test-Path -LiteralPath $Output) {
    if (-not $Force) { throw "output already exists: $Output (pass -Force to overwrite)" }
    Remove-Item -LiteralPath $Output -Force
}

if (-not $WorkDir) {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $WorkDir = Join-Path $env:TEMP "ferrous-capture-matrix-$stamp"
}
$WorkDir = Get-FullPath $WorkDir
if (Test-Path -LiteralPath $WorkDir) {
    if (Test-InTemp $WorkDir) { Remove-Item -LiteralPath $WorkDir -Recurse -Force }
    else { throw "WorkDir already exists and is outside %TEMP%: $WorkDir" }
}
New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null

$sourceDefs = [System.Collections.Generic.List[object]]::new()
if ($Scene.Count -gt 0) {
    foreach ($s in $Scene) {
        $path = Get-FullPath $s
        if (Test-Path -LiteralPath $path -PathType Container) {
            foreach ($f in @(Get-ChildItem -LiteralPath $path -Filter "*.json" -File | Sort-Object Name)) {
                $sourceDefs.Add([pscustomobject]@{ Label = $f.BaseName; Kind = "custom"; ScenePath = $f.FullName })
            }
        } elseif (Test-Path -LiteralPath $path) {
            $sourceDefs.Add([pscustomobject]@{ Label = [System.IO.Path]::GetFileNameWithoutExtension($path); Kind = "custom"; ScenePath = $path })
        } else {
            throw "scene not found: $path"
        }
    }
    if ($sourceDefs.Count -eq 0) { throw "no scene JSON files found in -Scene" }
} else {
    if ($Source -eq "auto" -or $Source -eq "wgc") {
        $sourceDefs.Add([pscustomobject]@{ Label = "wgc-window"; Kind = "wgc"; ScenePath = $null })
    }
    if ($Source -eq "auto" -or $Source -eq "dxgi") {
        $sourceDefs.Add([pscustomobject]@{ Label = "dxgi-display"; Kind = "dxgi"; ScenePath = $null })
    }
}

Add-Meta "Ferrous capture matrix"
Add-Meta ("started:   {0:o}" -f (Get-Date))
Add-Meta ("exe:       {0}" -f (Get-FileInfoLine $ExePath))
Add-Meta ("config:    {0} (copied per source)" -f $ConfigDir)
Add-Meta ("display:   {0}" -f $display)
Add-Meta ("canvas:    {0}x{1} at {2} fps; client {3}x{4}" -f $Width, $Height, $Fps, $ClientWidth, $ClientHeight)
Add-Meta ("sampling:  {0} s per phase every {1} s; warm-up {2} s, settle {3} s" -f $Seconds, $Interval, $WarmupSeconds, $SettleSeconds)
Add-Meta ("sources:   {0}" -f (($sourceDefs | ForEach-Object Label) -join ", "))
Add-Meta ""

$configRoots = [System.Collections.Generic.List[string]]::new()
foreach ($def in $sourceDefs) {
    $cfg = Join-Path $WorkDir $def.Label
    [void](Copy-BaseConfig $cfg)
    Write-MatrixProfile $cfg
    if ($def.Kind -eq "custom") {
        Copy-Item -LiteralPath $def.ScenePath -Destination (Join-Path $cfg "collections\Default.json") -Force
    } elseif ($def.Kind -eq "wgc") {
        $sceneDoc = [ordered]@{
            scenes = @(
                [ordered]@{
                    name  = "WGC Window Capture"
                    items = @(
                        [ordered]@{
                            id        = 1
                            name      = "WGC Window Capture"
                            source    = [ordered]@{
                                kind = "window_capture"; title_contains = $StandInTitle; capture_cursor = $true; max_fps = 0
                            }
                            visible   = $true
                            transform = [ordered]@{ x = 0; y = 0; scale_x = 1; scale_y = 1 }
                        }
                    )
                }
            )
            current    = 0
            next_id    = 2
            transition = [ordered]@{ kind = [ordered]@{ kind = "fade" }; duration_ms = 300 }
        }
        Write-JsonFile (Join-Path $cfg "collections\Default.json") $sceneDoc -Depth 30
    } else {
        $sceneDoc = [ordered]@{
            scenes = @(
                [ordered]@{
                    name  = "DXGI Display Capture"
                    items = @(
                        [ordered]@{
                            id        = 1
                            name      = "DXGI Display Capture"
                            source    = [ordered]@{
                                kind = "dxgi_display_capture"; monitor_index = 0; capture_cursor = $true; max_fps = 0
                            }
                            visible   = $true
                            transform = [ordered]@{ x = 0; y = 0; scale_x = 1; scale_y = 1 }
                        }
                    )
                }
            )
            current    = 0
            next_id    = 2
            transition = [ordered]@{ kind = [ordered]@{ kind = "fade" }; duration_ms = 300 }
        }
        Write-JsonFile (Join-Path $cfg "collections\Default.json") $sceneDoc -Depth 30
    }
    $configRoots.Add($cfg)
    Write-Step ("prepared config: {0}" -f $cfg)
}

if ($DryRun) {
    Write-Host ""
    Write-Step "dry run: configs ready; neither the stand-in nor Ferrous was launched"
    foreach ($def in $sourceDefs) {
        Write-Host ""
        Write-Host ("--- {0} ---" -f $def.Label)
        Get-Content -LiteralPath (Join-Path $WorkDir "$($def.Label)\collections\Default.json")
    }
    Write-Host ""
    Write-Host ("WorkDir: {0}" -f $WorkDir)
    Write-Host ("Output would be: {0}" -f $Output)
    exit 0
}

$manualPath = $Output + ".manual.txt"
if ($Manual) {
    Write-Step "manual mode: no app launched"
    Write-ManualFile $manualPath $configRoots
    exit 3
}

if (-not [Environment]::UserInteractive) {
    Write-Step "non-interactive session: no pointer injection"
    Write-ManualFile $manualPath $configRoots
    exit 3
}
$pointerProblem = Test-InteractivePointer
if ($pointerProblem) {
    Write-Step "pointer injection unavailable: $pointerProblem"
    Write-ManualFile $manualPath $configRoots
    exit 3
}

# ---------------------------------------------------------------------------
# Stand-in.
# ---------------------------------------------------------------------------
if (-not $NoStandIn) {
    Write-Step ("starting borderless stand-in: '{0}' {1}x{2} @ {3} fps" -f $StandInTitle, $Width, $Height, $StandInFps)
    $standInArgs = @(
        "-NoLogo", "-NoProfile", "-NonInteractive", "-Sta",
        "-File", (Quote-Arg $StandInScript),
        "-Title", (Quote-Arg $StandInTitle),
        "-Width", "$Width", "-Height", "$Height", "-Fps", "$StandInFps",
        "-ParentPid", "$PID"
    )
    $standInErr = Join-Path $WorkDir "standin.err"
    $script:StandInProcess = Start-Process -FilePath $PwshPath -ArgumentList $standInArgs -PassThru -WindowStyle Hidden `
        -RedirectStandardError $standInErr -RedirectStandardOutput (Join-Path $WorkDir "standin.out")
    $deadline = (Get-Date).AddSeconds(25)
    $standInWindow = $null
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 300
        $script:StandInProcess.Refresh()
        if ($script:StandInProcess.HasExited) { break }
        $standInWindow = Find-WindowByTitle $StandInTitle
        if ($standInWindow) { break }
    }

    if (-not $standInWindow) {
        # tools/standin-1440p.ps1 needs WinForms; on a PowerShell/.NET build
        # where Add-Type cannot resolve System.Drawing.Drawing2D it exits. The
        # same WGC target can be made by ffplay without changing that tool.
        $reason = if (Test-Path -LiteralPath $standInErr) {
            $first = @(Get-Content -LiteralPath $standInErr -ErrorAction SilentlyContinue |
                Where-Object { $_.Trim() } | Select-Object -First 1)
            if ($first.Count -gt 0) { ([string]$first[0]).Trim() } else { "no window" }
        } else { "no window" }
        if ($reason.Length -gt 240) { $reason = $reason.Substring(0, 237) + "..." }
        Write-Warning ("stand-in helper unavailable ({0}); falling back to ffplay" -f $reason)
        $ffplay = Get-Command ffplay -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $ffplay) {
            throw "stand-in failed and ffplay is not in PATH; pass -NoStandIn and configure a -Scene with its own window"
        }
        if ($script:StandInProcess -and -not $script:StandInProcess.HasExited) {
            Stop-Process -Id $script:StandInProcess.Id -Force -ErrorAction SilentlyContinue
        }
        $ffArgs = @(
            "-f", "lavfi", "-i", "testsrc2=size=${Width}x${Height}:rate=$StandInFps",
            "-x", "$Width", "-y", "$Height", "-noborder", "-left", "0", "-top", "0",
            "-window_title", (Quote-Arg $StandInTitle)
        )
        $script:StandInProcess = Start-Process -FilePath $ffplay.Source -ArgumentList $ffArgs -PassThru -WindowStyle Hidden `
            -RedirectStandardError (Join-Path $WorkDir "ffplay.err") -RedirectStandardOutput (Join-Path $WorkDir "ffplay.out")
        $deadline = (Get-Date).AddSeconds(25)
        while ((Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 300
            $script:StandInProcess.Refresh()
            if ($script:StandInProcess.HasExited) {
                throw ("ffplay stand-in exited during startup (code {0})" -f $script:StandInProcess.ExitCode)
            }
            $standInWindow = Find-WindowByTitle $StandInTitle
            if ($standInWindow) { break }
        }
        if (-not $standInWindow) { throw "ffplay did not create a window titled '$StandInTitle'" }
    }
    Write-Step ("stand-in window: {0}x{1} at {2},{3} (pid {4})" -f
        $standInWindow.Width, $standInWindow.Height, $standInWindow.Left, $standInWindow.Top, $standInWindow.ProcessId)
}

# ---------------------------------------------------------------------------
# Run each source.
# ---------------------------------------------------------------------------
$allEventsByLog = @{}

try {
    foreach ($def in $sourceDefs) {
        $cfg = Join-Path $WorkDir $def.Label
        $log = Join-Path $cfg "ferrous-studio.log"
        Write-Step ("=== {0} ===" -f $def.Label)
        $script:AppProcess = $null
        $script:AppPid = 0

        try {
            $appEnv = @{
                FERROUS_CONFIG_DIR    = $cfg
                FERROUS_PERF_LOG      = "1"
                FERROUS_CAPTURE_STATS = "1"
            }
            $startParams = @{
                FilePath         = $ExePath
                WorkingDirectory = (Split-Path -Parent $ExePath)
                PassThru         = $true
            }
            if ($RedirectStderr) {
                $startParams.RedirectStandardError = $log
                $startParams.RedirectStandardOutput = "$log.stdout"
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
                    foreach ($k in $old.Keys) { [Environment]::SetEnvironmentVariable($k, $old[$k]) }
                }
            }
            $script:AppPid = $script:AppProcess.Id
            Write-Step ("launched Ferrous pid {0}" -f $script:AppPid)

            $deadline = (Get-Date).AddSeconds(90)
            $window = $null
            while ((Get-Date) -lt $deadline) {
                Start-Sleep -Milliseconds 250
                $script:AppProcess.Refresh()
                if ($script:AppProcess.HasExited) {
                    throw ("Ferrous exited during startup (code {0})" -f $script:AppProcess.ExitCode)
                }
                $window = Find-WindowByProcess $script:AppPid
                if ($window) { break }
            }
            if (-not $window) { throw "Ferrous did not create a visible window" }

            Start-Sleep -Seconds 2
            $client = Resize-Client $window.Handle $ClientWidth $ClientHeight
            Start-Sleep -Seconds 1
            $client = Resize-Client $window.Handle $ClientWidth $ClientHeight
            Write-Step ("client {0}x{1}" -f $client.Width, $client.Height)
            if ($client.Width -ne $ClientWidth -or $client.Height -ne $ClientHeight) {
                Write-Warning ("requested {0}x{1}, got {2}x{3}" -f $ClientWidth, $ClientHeight, $client.Width, $client.Height)
            }
            if ($WarmupSeconds -gt 0) { Start-Sleep -Seconds $WarmupSeconds }

            $readyKind = if ($def.Kind -eq "custom") { "" } else { $def.Kind }
            if ($readyKind) {
                $ready = Get-CaptureReady $log $readyKind 30
                if (-not $ready.Ok) {
                    $script:Skipped.Add(("{0}: {1}" -f $def.Label, $ready.Reason))
                    Write-Warning ("{0}: {1}" -f $def.Label, $ready.Reason)
                    Stop-ProcessTree $script:AppProcess "Ferrous"
                    continue
                }
                Write-Step ("{0}: capture is delivering frames" -f $def.Label)
            } elseif (-not (Test-Path -LiteralPath $log)) {
                $script:Skipped.Add(("{0}: no app log; cannot read redraw/capture lines" -f $def.Label))
                Write-Warning ("{0}: no app log; a debug build logs to stderr" -f $def.Label)
                Stop-ProcessTree $script:AppProcess "Ferrous"
                continue
            }

            [void][FerrousMatrixNative]::DisplayRequired()
            $phaseRecords = [System.Collections.Generic.List[object]]::new()
            foreach ($phase in @("outside_still", "inside_still", "inside_moving", "inside_drag")) {
                $raw = Join-Path $WorkDir ("{0}-{1}.csv" -f $def.Label, $phase)
                $record = Invoke-Phase $cfg $raw $phase
                $phaseRecords.Add($record)
            }
            [void][FerrousMatrixNative]::DisplayRelease()

            Stop-ProcessTree $script:AppProcess "Ferrous"
            Start-Sleep -Seconds 2

            $events = Read-AppLog $log
            if ($null -eq $events) {
                $script:Skipped.Add(("{0}: app log disappeared before parsing" -f $def.Label))
                Write-Warning ("{0}: app log disappeared" -f $def.Label)
                continue
            }
            $allEventsByLog[$log] = $events
            $sceneFile = Join-Path $cfg "collections\Default.json"
            foreach ($pr in $phaseRecords) {
                $m = Get-PhaseMetrics $pr $events
                $row = [pscustomobject][ordered]@{
                    source                    = $def.Label
                    scene                     = $sceneFile
                    phase                     = $pr.Phase
                    seconds                   = [Math]::Round(($pr.End - $pr.Start).TotalSeconds, 2)
                    samples                   = $m.Samples
                    gpu3d_avg                 = $m.Gpu3dAvg
                    gpu3d_min                 = $m.Gpu3dMin
                    gpu3d_max                 = $m.Gpu3dMax
                    gpu_copy_avg              = $m.CopyAvg
                    gpu_encode_avg            = $m.EncodeAvg
                    gpu_decode_avg            = $m.DecodeAvg
                    gpu_max_avg               = $m.MaxAvg
                    redraws_avg               = $m.RedrawAvg
                    redraws_min               = $m.RedrawMin
                    redraws_max               = $m.RedrawMax
                    redraw_samples            = $m.UiLines
                    capture_path              = $m.CapturePath
                    capture_delivered         = $m.CaptureDelivered
                    capture_accepted          = $m.CaptureAccepted
                    capture_copies_per_frame  = $m.CaptureCopies
                    capture_dropped           = $m.CaptureDropped
                    capture_timeouts          = $m.CaptureTimeouts
                    capture_lost              = $m.CaptureLost
                    pipe_readbacks_per_frame  = $m.PipeReadbacks
                    pipe_canvas_copies_frame  = $m.PipeCanvasCopies
                    damage_tiles_per_frame    = $m.DamageTiles
                    damage_tiles_pct          = $m.DamagePct
                    fallbacks_per_frame       = $m.Fallbacks
                    missed_frames_max         = $m.MissedFrames
                    note                      = $m.CaptureNote
                }
                $script:PhaseRows.Add($row)
            }
        } catch {
            $script:Skipped.Add(("{0}: {1}" -f $def.Label, $_.Exception.Message))
            Write-Warning ("{0}: {1}" -f $def.Label, $_.Exception.Message)
            if ($_.ScriptStackTrace) { Write-Warning $_.ScriptStackTrace }
        } finally {
            [void][FerrousMatrixNative]::DisplayRelease()
            Stop-ProcessTree $script:AppProcess "Ferrous"
            $script:AppProcess = $null
            $script:AppPid = 0
        }
    }
} finally {
    if ($script:StandInProcess -and -not $script:StandInProcess.HasExited) {
        Stop-Process -Id $script:StandInProcess.Id -Force -ErrorAction SilentlyContinue
    }
}

# ---------------------------------------------------------------------------
# CSV + summary.
# ---------------------------------------------------------------------------
if ($script:PhaseRows.Count -eq 0) {
    Add-Meta ""
    Add-Meta "RESULT: NO MEASUREMENTS"
    foreach ($s in $script:Skipped) { Add-Meta ("skipped: {0}" -f $s) }
    $script:MetaLines | Set-Content -LiteralPath ($Output + ".summary.txt") -Encoding utf8
    Write-ManualFile $manualPath $configRoots
    exit 2
}

$script:PhaseRows | Export-Csv -LiteralPath $Output -Encoding utf8

$table = $script:PhaseRows | Select-Object source, phase, samples, gpu3d_avg, gpu3d_max, gpu_copy_avg,
    redraws_avg, capture_path, capture_copies_per_frame, pipe_readbacks_per_frame,
    damage_tiles_pct, missed_frames_max

Add-Meta "--- summary ---"
foreach ($line in ($table | Format-Table -AutoSize | Out-String -Width 240) -split "`r?`n") {
    if ($line.Trim()) { Add-Meta $line }
}
Add-Meta ""
Add-Meta "Reference points (empty scene, same build; this matrix's outside_still still"
Add-Meta "includes the capture floor): UI idle ~1% 3D; hover/drag ~2-5%; WGC 0"
Add-Meta "copies/frame; GPU media 0 readbacks/frame. Damage tiles ~2-3% of the"
Add-Meta "canvas only when fallbacks/frame is near 0; check damage_tiles_pct and"
Add-Meta "fallbacks_per_frame together."
Add-Meta ""

if ($script:Skipped.Count -gt 0) {
    Add-Meta "--- skipped / errors ---"
    foreach ($s in $script:Skipped) { Add-Meta ("  {0}" -f $s) }
    $script:ExitStatus = 2
} else {
    Add-Meta "RESULT: COMPLETE (all requested sources measured; compare the values, not this line)"
    $script:ExitStatus = 0
}

Add-Meta ""
Add-Meta ("csv:     {0}" -f $Output)
Add-Meta ("workdir: {0}" -f $WorkDir)
$script:MetaLines | Set-Content -LiteralPath ($Output + ".summary.txt") -Encoding utf8
Write-Host ("CSV:     {0}" -f $Output)
Write-Host ("Summary: {0}" -f ($Output + ".summary.txt"))

if ($script:Skipped.Count -gt 0) {
    Write-ManualFile $manualPath $configRoots
}

if (-not $KeepRaw -and $script:ExitStatus -eq 0) {
    # Keep the raw CSVs only when asked; the app logs are already parsed.
    foreach ($row in $script:PhaseRows) {
        $raw = Join-Path $WorkDir ("{0}-{1}.csv" -f $row.source, $row.phase)
        Remove-Item -LiteralPath $raw, "$raw.out", "$raw.err" -Force -ErrorAction SilentlyContinue
    }
}

exit $script:ExitStatus

