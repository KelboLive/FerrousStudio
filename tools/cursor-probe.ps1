# Cursor-overlay probe for the classic app (docs/archive/wip/perf/CURSOR-OVERLAY.md).
#
# Answers one question on a live desktop: with the pointer moving over a *static* desktop, does the
# DXGI source keep publishing nothing while the cursor still moves in the picture?
#
# It launches target\release\ferrous.exe if the app is not already running (with
# FERROUS_CAPTURE_STATS=1), waits for the foreground check the other probes use, sweeps the pointer
# in a square at ~200 Hz for -SweepSeconds over an empty part of the captured monitor, then parses
# the bytes the app appended to %APPDATA%\Ferrous Studio\ferrous-studio.log:
#
#   pointer-only N/s > 0        the pointer-only filter is seeing the moving mouse
#   published 0/s               no desktop frame is copied/composed for it
#   copies 0.0/frame            the captured picture is not republished
#   no POINTER_STALL line       the old "baked cursor holds still" warning (removed with the bake)
#   no cursor: line             the overlay reader had no GDI/shape failure
#
# Prints PASS/FAIL rows like tools/idle-probe.ps1 and a final RESULT=PASS|FAIL, then takes a
# PrintWindow (PW_RENDERFULLCONTENT) screenshot so the cursor can be seen in the app's preview.
#
# The sweep must be over a static part of the captured desktop: moving over the app itself makes the
# UI repaint (hover), which would legitimately publish frames and fail the published=0 gate. The
# script therefore refuses to sweep when the app covers the whole captured monitor (unmaximize it and
# leave some empty desktop visible), and reports which monitor/rect it picked.
#
# The app must have a DXGI display capture source running on that monitor; a WGC source publishes on
# cursor moves and returns no overlay stats. Without any `dxgi capture: ...` line the probe reports
# SETUP with that reason (the source is not DXGI / FERROUS_CAPTURE_STATS was not set before launch).
#
# Usage:
#   pwsh -File tools/cursor-probe.ps1 -DryRun
#   pwsh -File tools/cursor-probe.ps1
#   pwsh -File tools/cursor-probe.ps1 -SweepSeconds 30 -OutDir D:\perf\cursor
#   pwsh -File tools/cursor-probe.ps1 -Exe "D:\FerrousStudio-Pins\1.1.6\ferrous.exe"
#
# Exit codes: 0 PASS, 1 WARN, 2 FAIL, 3 setup (exe/window/static area/log), 4 refused.

#Requires -Version 7.0

[CmdletBinding()]
param(
    # The classic app. Relative paths resolve against the current directory.
    [string]$Exe = "target\release\ferrous.exe",

    # How long the pointer square runs. The capture stats line prints every 5 s, so a few samples fit.
    [ValidateRange(6, 300)][int]$SweepSeconds = 20,

    # Settle after the window appears and before sweeping (engine, GPU device, first capture frames).
    [ValidateRange(2, 120)][int]$SettleSeconds = 10,

    # SetCursorPos calls per second. The owner's mouse is ~1000 Hz; 200 keeps the loop cheap while
    # still producing many pointer-only frames between capture ticks.
    [ValidateRange(50, 1000)][int]$RateHz = 200,

    # Artifact folder (screenshot + parsed stats). Empty = a fresh %TEMP%\ferrous-cursor-probe-<stamp>.
    [string]$OutDir = "",

    # Config folder whose ferrous-studio.log is read. Empty = FERROUS_CONFIG_DIR if set, else
    # %APPDATA%\Ferrous Studio.
    [string]$ConfigDir = "",

    # Print the resolved plan and gates, execute nothing, write nothing.
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
# The real top-level window: the tray wrapper makes Process.MainWindowHandle the 0x0 helper.
. (Join-Path $PSScriptRoot "lib\window.ps1")
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Checks = [System.Collections.Generic.List[object]]::new()
$script:Fail = 0
$script:Warn = 0
$script:Launched = $null
$script:SavedCursor = $null

# ---------------------------------------------------------------- helpers

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Add-Check([string]$Name, [string]$Status, [string]$Detail) {
    $line = "{0,-6} {1,-32} {2}" -f $Status, $Name, $Detail
    $color = switch ($Status) {
        "PASS" { "Gray" }
        "INFO" { "Gray" }
        "WARN" { "Yellow" }
        default { "Red" }
    }
    Write-Host $line -ForegroundColor $color
    $script:Checks.Add([pscustomobject]@{ name = $Name; status = $Status; detail = $Detail })
    if ($Status -eq "FAIL") { $script:Fail = 1 }
    if ($Status -eq "WARN") { $script:Warn = 1 }
}

function Exit-Setup([string]$Message) {
    Add-Check "setup" "FAIL" $Message
    Write-Host ""
    # SETUP, not FAIL: the wrapper treats this as SKIPPED (the app could not be exercised), and a
    # RESULT= line that says FAIL for a gap is exactly what let a real FAIL be downgraded once.
    Write-Host ("RESULT=SETUP ({0})" -f $Message) -ForegroundColor Yellow
    exit 3
}

Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class CursorProbeNative {
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT point);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int command);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT point);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll")] public static extern IntPtr MonitorFromWindow(IntPtr hWnd, uint flags);
    [DllImport("user32.dll")] public static extern bool GetMonitorInfo(IntPtr hMonitor, ref MONITORINFO info);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint attach, uint attachTo, bool attachFlag);
    [DllImport("user32.dll")] public static extern void keybd_event(byte virtualKey, byte scan, uint flags, UIntPtr extraInfo);

    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] public struct MONITORINFO { public int cbSize; public RECT rcMonitor; public RECT rcWork; public uint dwFlags; }
}
"@

function Save-Cursor {
    $p = New-Object CursorProbeNative+POINT
    if ([CursorProbeNative]::GetCursorPos([ref]$p)) { return [pscustomobject]@{ X = $p.X; Y = $p.Y } }
    return $null
}

function Restore-Cursor($Point) {
    if ($null -ne $Point) { [void][CursorProbeNative]::SetCursorPos($Point.X, $Point.Y) }
}

# Bring the app forward for real: SetForegroundWindow alone fails when the probe starts from a
# background console (the foreground lock). Same ALT-tap / AttachThreadInput fallback as
# tools/idle-probe.ps1, and the same GetForegroundWindow() check decides whether it worked.
function Set-AppForeground([IntPtr]$Handle) {
    [void][CursorProbeNative]::ShowWindow($Handle, 9)          # SW_RESTORE
    [void][CursorProbeNative]::SetWindowPos($Handle, [IntPtr](-1), 0, 0, 0, 0, 0x0043)  # TOPMOST
    [void][CursorProbeNative]::SetWindowPos($Handle, [IntPtr](-2), 0, 0, 0, 0, 0x0043)  # NOTOPMOST
    [void][CursorProbeNative]::SetForegroundWindow($Handle)
    Start-Sleep -Milliseconds 150
    if ([CursorProbeNative]::GetForegroundWindow() -eq $Handle) { return $true }

    [CursorProbeNative]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)   # ALT down
    [CursorProbeNative]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)   # ALT up
    [void][CursorProbeNative]::SetForegroundWindow($Handle)
    Start-Sleep -Milliseconds 150
    if ([CursorProbeNative]::GetForegroundWindow() -eq $Handle) { return $true }

    $foreground = [CursorProbeNative]::GetForegroundWindow()
    $foregroundPid = [uint32]0
    $foregroundThread = [CursorProbeNative]::GetWindowThreadProcessId($foreground, [ref]$foregroundPid)
    $ourThread = [CursorProbeNative]::GetCurrentThreadId()
    if ($foregroundThread -ne 0 -and $foregroundThread -ne $ourThread) {
        [void][CursorProbeNative]::AttachThreadInput($ourThread, $foregroundThread, $true)
        [void][CursorProbeNative]::SetForegroundWindow($Handle)
        [void][CursorProbeNative]::AttachThreadInput($ourThread, $foregroundThread, $false)
    }
    Start-Sleep -Milliseconds 150
    return ([CursorProbeNative]::GetForegroundWindow() -eq $Handle)
}

function Get-MonitorInfoFor([IntPtr]$Handle) {
    $monitor = [CursorProbeNative]::MonitorFromWindow($Handle, 2)  # MONITOR_DEFAULTTONEAREST
    $info = New-Object CursorProbeNative+MONITORINFO
    $info.cbSize = [Runtime.InteropServices.Marshal]::SizeOf($info)
    if ($monitor -eq [IntPtr]::Zero -or -not [CursorProbeNative]::GetMonitorInfo($monitor, [ref]$info)) {
        return $null
    }
    return $info
}

function Test-Overlaps($A, $B, [int]$Margin = 0) {
    return -not ($A.R + $Margin -le $B.L -or $A.L - $Margin -ge $B.R -or
        $A.B + $Margin -le $B.T -or $A.T - $Margin -ge $B.B)
}

# The largest free square (at least 160 px) on the app's monitor outside the window. Moving over the
# app would repaint UI on hover and legitimately publish desktop frames, which is not what this probe
# measures, so a run with no free desktop area is a setup failure, not a wrong PASS.
function Get-StaticSquare($Monitor, $Window) {
    $work = $Monitor.rcWork
    $side = [Math]::Min(260, [Math]::Min($work.R - $work.L, $work.B - $work.T) - 40)
    if ($side -lt 160) { return $null }
    $candidates = @(
        [pscustomobject]@{ L = $work.L + 20; T = $work.T + 20; R = $work.L + 20 + $side; B = $work.T + 20 + $side },
        [pscustomobject]@{ L = $work.R - 20 - $side; T = $work.T + 20; R = $work.R - 20; B = $work.T + 20 + $side },
        [pscustomobject]@{ L = $work.L + 20; T = $work.B - 20 - $side; R = $work.L + 20 + $side; B = $work.B - 20 },
        [pscustomobject]@{ L = $work.R - 20 - $side; T = $work.B - 20 - $side; R = $work.R - 20; B = $work.B - 20 }
    )
    foreach ($c in $candidates) {
        if (-not (Test-Overlaps $c $Window 16)) { return $c }
    }
    return $null
}

function Get-LogOffset([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return [long]0 }
    try { return [long](Get-Item -LiteralPath $Path).Length } catch { return [long]0 }
}

function Read-BytesFrom([string]$Path, [long]$Offset) {
    if (-not (Test-Path -LiteralPath $Path)) { return "" }
    try {
        $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read,
            ([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
        try {
            if ($stream.Length -le $Offset) { return "" }
            [void]$stream.Seek($Offset, [IO.SeekOrigin]::Begin)
            $buffer = New-Object byte[] ($stream.Length - $Offset)
            $read = 0
            while ($read -lt $buffer.Length) {
                $n = $stream.Read($buffer, $read, $buffer.Length - $read)
                if ($n -le 0) { break }
                $read += $n
            }
            return [Text.Encoding]::UTF8.GetString($buffer, 0, $read)
        } finally { $stream.Dispose() }
    } catch { return "" }
}

# ---------------------------------------------------------------- plan

$configSource = if ($ConfigDir) { $ConfigDir }
    elseif ($env:FERROUS_CONFIG_DIR) { $env:FERROUS_CONFIG_DIR }
    else { Join-Path $env:APPDATA "Ferrous Studio" }
$logPath = Join-Path $configSource "ferrous-studio.log"
if (-not $OutDir) {
    $OutDir = Join-Path ([IO.Path]::GetTempPath()) ("ferrous-cursor-probe-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
}
$shotPath = Join-Path $OutDir "cursor.png"
$statsPath = Join-Path $OutDir "stats.txt"
$exePath = if ([IO.Path]::IsPathRooted($Exe)) { $Exe } else { Join-Path (Get-Location).Path $Exe }

Write-Step "cursor overlay probe"
"exe:    $exePath"
"log:    $logPath"
"out:    $OutDir"
"plan:   $SweepSeconds s square sweep at ~$RateHz Hz, $SettleSeconds s settle"
"gates:  pointer-only > 0, published 0/s, copies 0.0/frame, no POINTER_STALL, no cursor: line"

if ($DryRun) {
    Add-Check "dry run" "INFO" "plan printed; nothing launched, moved or written"
    Write-Host ""
    Write-Host "RESULT=DRY-RUN" -ForegroundColor Gray
    exit 0
}

New-Item -ItemType Directory -Force $OutDir | Out-Null

# ---------------------------------------------------------------- app

$app = Get-Process ferrous -ErrorAction SilentlyContinue |
    Where-Object { $null -ne (Find-FerrousTopWindow -ProcessId $_.Id) } |
    Select-Object -First 1
if ($app) {
    Add-Check "app" "INFO" "attached to running ferrous.exe (pid $($app.Id)); it must have FERROUS_CAPTURE_STATS=1 from launch"
} else {
    if (-not (Test-Path -LiteralPath $exePath)) { Exit-Setup "exe not found: $exePath" }
    Write-Step "launching $exePath with FERROUS_CAPTURE_STATS=1"
    $oldStats = [Environment]::GetEnvironmentVariable("FERROUS_CAPTURE_STATS", "Process")
    try {
        [Environment]::SetEnvironmentVariable("FERROUS_CAPTURE_STATS", "1", "Process")
        $script:Launched = Start-Process -FilePath $exePath -WorkingDirectory (Split-Path -Parent $exePath) -PassThru
    } finally {
        [Environment]::SetEnvironmentVariable("FERROUS_CAPTURE_STATS", $oldStats, "Process")
    }
    $app = $script:Launched
    Add-Check "app" "INFO" "launched pid $($app.Id) with FERROUS_CAPTURE_STATS=1"
}

try {
    $win = Wait-FerrousTopWindow -Process $app -TimeoutSeconds 90
    if ($app.HasExited) { Exit-Setup "the app exited during startup (code $($app.ExitCode)); log: $logPath" }
    if ($null -eq $win) { Exit-Setup "no visible top-level window with a non-empty client rect within 90 s (pid $($app.Id))" }
    if ($win.Width -le 0 -or $win.Height -le 0) {
        Exit-Setup ("the top-level window '{0}' has a {1}x{2} client rect; refusing to measure" -f
            $win.Title, $win.Width, $win.Height)
    }
    $handle = $win.Handle

    $focused = Set-AppForeground $handle
    if ($focused) {
        Add-Check "foreground" "PASS" "GetForegroundWindow is the app"
    } else {
        Add-Check "foreground" "WARN" "could not raise the app; the preview may run at 30 fps (capture stats are unaffected)"
    }

    # The window rect in screen coordinates, and the monitor it is on (the captured monitor).
    $window = New-Object CursorProbeNative+RECT
    [void][CursorProbeNative]::GetWindowRect($handle, [ref]$window)
    $monitor = Get-MonitorInfoFor $handle
    if ($null -eq $monitor) { Exit-Setup "could not read the app window's monitor" }
    $square = Get-StaticSquare $monitor $window
    if ($null -eq $square) {
        $workW = $monitor.rcWork.R - $monitor.rcWork.L
        $workH = $monitor.rcWork.B - $monitor.rcWork.T
        Exit-Setup ("no static desktop area outside the app window on the captured monitor " +
            "(${workW}x${workH}); unmaximize or move/resize the app so some empty desktop is " +
            "visible, then rerun")
    }
    "monitor: $($monitor.rcWork.L),$($monitor.rcWork.T) $($monitor.rcWork.R)x$($monitor.rcWork.B) work area"
    "sweep:   $($square.L),$($square.T) $($square.R - $square.L)x$($square.B - $square.T) (static desktop)"

    Start-Sleep -Seconds $SettleSeconds
    $script:SavedCursor = Save-Cursor

    # ------------------------------------------------------------ sweep
    $offset = Get-LogOffset $logPath
    $side = [Math]::Min($square.R - $square.L, $square.B - $square.T) - 2
    $perimeter = 4 * $side
    $stopwatch = [Diagnostics.Stopwatch]::StartNew()
    $calls = 0
    $lastPts = @()
    Write-Step "sweeping a $side px square for $SweepSeconds s"
    while ($stopwatch.Elapsed.TotalSeconds -lt $SweepSeconds) {
        $pos = $calls % $perimeter
        $edge = [int][Math]::Floor($pos / $side)
        $along = $pos % $side
        switch ($edge) {
            0 { $x = $square.L + $along; $y = $square.T }
            1 { $x = $square.L + $side; $y = $square.T + $along }
            2 { $x = $square.L + $side - $along; $y = $square.T + $side }
            default { $x = $square.L; $y = $square.T + $side - $along }
        }
        [void][CursorProbeNative]::SetCursorPos($x, $y)
        $calls++
        if ($calls % 40 -eq 0) { $lastPts = @($x, $y) }
        # Pace to RateHz, but never sleep more than a few ms: SetCursorPos itself costs some time.
        $due = $calls / [double]$RateHz
        $slack = $due - $stopwatch.Elapsed.TotalSeconds
        if ($slack -gt 0) {
            if ($slack -ge 0.002) { Start-Sleep -Milliseconds ([int][Math]::Ceiling($slack * 1000)) }
            else { [Threading.Thread]::Sleep(0) }
        }
    }
    $stopwatch.Stop()
    $elapsed = [Math]::Max(0.001, $stopwatch.Elapsed.TotalSeconds)
    $actualHz = [Math]::Round($calls / $elapsed, 0)
    # Leave the pointer at the last swept point (still over the static desktop) so the screenshot
    # shows it in the picture, and give the compositor a frame to publish the new position.
    if ($lastPts.Count -eq 2) { [void][CursorProbeNative]::SetCursorPos($lastPts[0], $lastPts[1]) }
    Start-Sleep -Milliseconds 300

    Add-Check "sweep rate" $(if ($actualHz -ge 150) { "PASS" } else { "WARN" }) "$actualHz calls/s (target $RateHz)"
    Add-Check "pointer travel" $(if ($calls -gt 0) { "PASS" } else { "FAIL" }) "$calls SetCursorPos calls, $([Math]::Round($elapsed, 1)) s"

    # ------------------------------------------------------------ log
    $text = Read-BytesFrom $logPath $offset
    [IO.File]::WriteAllText($statsPath, $text, $Utf8NoBom)
    $lines = @($text -split "`r?`n" | Where-Object { $_.Trim() })
    $stats = @($lines | Where-Object { $_ -match 'dxgi capture:' })
    $pointerOnly = @()
    $published = @()
    $copies = @()
    foreach ($line in $stats) {
        if ($line -match 'pointer-only\s+([\d.]+)/s') { $pointerOnly += [double]$Matches[1] }
        if ($line -match 'published\s+([\d.]+)/s') { $published += [double]$Matches[1] }
        if ($line -match 'copies\s+([\d.]+)/frame') { $copies += [double]$Matches[1] }
    }
    if ($stats.Count -eq 0) {
        Exit-Setup ("no 'dxgi capture:' line in the log for this window. Start a DXGI display " +
            "capture source, set FERROUS_CAPTURE_STATS=1 before launching, and rerun. log: $logPath")
    }
    Add-Check "stats lines" "PASS" "$($stats.Count) 'dxgi capture:' lines in $([Math]::Round($elapsed,1)) s (plus settle)"

    $maxPointer = if ($pointerOnly.Count) { ($pointerOnly | Measure-Object -Maximum).Maximum } else { 0 }
    Add-Check "pointer-only frames" $(if ($maxPointer -gt 0) { "PASS" } else { "FAIL" }) "$maxPointer/s at the peak (must be > 0)"

    $maxPublished = if ($published.Count) { ($published | Measure-Object -Maximum).Maximum } else { 999 }
    $anyPublished = @($published | Where-Object { $_ -ge 1 }).Count
    $status = if ($anyPublished -eq 0) { "PASS" } elseif ($maxPublished -le 1) { "WARN" } else { "FAIL" }
    Add-Check "published" $status "peak $maxPublished/s across $($published.Count) lines (want 0, i.e. no desktop copy)"

    $maxCopies = if ($copies.Count) { ($copies | Measure-Object -Maximum).Maximum } else { 999 }
    Add-Check "copies/frame" $(if ($maxCopies -le 0.05) { "PASS" } else { "FAIL" }) "peak $maxCopies (want 0.0: the picture is not republished)"

    $stalls = @($lines | Where-Object { $_ -match 'POINTER_STALL|holding its last position' })
    Add-Check "stall warning" $(if ($stalls.Count) { "FAIL" } else { "PASS" }) $(if ($stalls.Count) { $stalls[-1] } else { "none" })

    $cursorErrors = @($lines | Where-Object { $_ -match '\bcursor:' })
    Add-Check "cursor errors" $(if ($cursorErrors.Count) { "FAIL" } else { "PASS" }) $(if ($cursorErrors.Count) { $cursorErrors[-1] } else { "no 'cursor:' line (GetCursorInfo/shape read clean)" })

    # ------------------------------------------------------------ screenshot
    try {
        $bmp = New-Object System.Drawing.Bitmap ($window.R - $window.L), ($window.B - $window.T)
        $graphics = [System.Drawing.Graphics]::FromImage($bmp)
        $hdc = $graphics.GetHdc()
        $shot = [CursorProbeNative]::PrintWindow($handle, $hdc, 2)   # PW_RENDERFULLCONTENT
        $graphics.ReleaseHdc($hdc)
        $graphics.Dispose()
        $bmp.Save($shotPath, [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose()
        Add-Check "screenshot" $(if ($shot) { "PASS" } else { "WARN" }) $shotPath
    } catch {
        Add-Check "screenshot" "WARN" "PrintWindow failed: $($_.Exception.Message)"
    }
} finally {
    Restore-Cursor $script:SavedCursor
    if ($script:Launched -and -not $script:Launched.HasExited) {
        [void]$script:Launched.CloseMainWindow()
        Start-Sleep -Seconds 3
        if (-not $script:Launched.HasExited) {
            Stop-Process -Id $script:Launched.Id -Force -ErrorAction SilentlyContinue
        }
    }
}

Write-Host ""
$verdict = if ($script:Fail) { "FAIL" } elseif ($script:Warn) { "WARN" } else { "PASS" }
Write-Host "RESULT=$verdict" -ForegroundColor $(if ($script:Fail) { "Red" } elseif ($script:Warn) { "Yellow" } else { "Green" })
if ($script:Fail) { exit 2 } elseif ($script:Warn) { exit 1 } else { exit 0 }
