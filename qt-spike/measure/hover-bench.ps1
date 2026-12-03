# Injects real relative mouse motion into a target window and records phase
# boundaries, so GPU samples can be attributed to idle / hover / drag / after.
#
# Method (matches the egui measurements):
#   * mouse_event(MOUSEEVENTF_MOVE, +2/+1, -2/-1) about once per millisecond,
#     i.e. real raw input, alternating so the pointer stays put
#   * SetCursorPos(anchor) once per second to undo any drift (no raw motion)
#   * the window is raised and made foreground before each phase; the pointer
#     is verified with WindowFromPoint on every recentre
#
# Usage:
#   pwsh -File hover-bench.ps1 -ProcessId 1234 -Anchor controls -OutDir out
param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [ValidateSet('center', 'controls', 'sidebar', 'toolbar', 'mixer')][string]$Anchor = 'controls',
    [ValidateSet('jitter', 'sweep')][string]$HoverMotion = 'jitter',
    [int]$IdleSeconds = 8,
    [int]$HoverSeconds = 10,
    [int]$DragSeconds = 8,
    [int]$AfterSeconds = 6,
    [string]$OutDir = (Join-Path $env:TEMP 'ferrous-qt-bench')
)

$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

Add-Type -TypeDefinition @'
using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

public static class FerrousBench
{
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }

    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] static extern IntPtr GetAncestor(IntPtr h, uint flags);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern bool AttachThreadInput(uint attach, uint attachTo, bool on);
    [DllImport("winmm.dll")] static extern uint timeBeginPeriod(uint ms);
    [DllImport("winmm.dll")] static extern uint timeEndPeriod(uint ms);
    [DllImport("user32.dll")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);

    const uint MOUSEEVENTF_MOVE = 0x0001;
    const uint MOUSEEVENTF_LEFTDOWN = 0x0002;
    const uint MOUSEEVENTF_LEFTUP = 0x0004;
    const uint SWP_NOSIZE = 0x0001, SWP_NOMOVE = 0x0002, SWP_NOACTIVATE = 0x0010;
    static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
    static readonly IntPtr HWND_NOTOPMOST = new IntPtr(-2);

    public static bool ClientRect(IntPtr hwnd, out RECT rect, out POINT origin)
    {
        bool ok = GetClientRect(hwnd, out rect);
        origin = new POINT();
        ClientToScreen(hwnd, ref origin);
        return ok;
    }

    public static bool HitTest(IntPtr hwnd, int screenX, int screenY)
    {
        POINT p = new POINT(); p.X = screenX; p.Y = screenY;
        IntPtr w = WindowFromPoint(p);
        return w != IntPtr.Zero && GetAncestor(w, 2) == hwnd; // GA_ROOT
    }

    public static void Raise(IntPtr hwnd)
    {
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE);
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE);
    }

    public static bool EnsureFront(IntPtr hwnd)
    {
        for (int i = 0; i < 10; i++)
        {
            if (GetForegroundWindow() == hwnd) return true;
            uint fgThread = GetWindowThreadProcessId(GetForegroundWindow(), out _);
            uint me = GetCurrentThreadId();
            bool attached = fgThread != 0 && fgThread != me && AttachThreadInput(me, fgThread, true);
            ShowWindow(hwnd, 9); // SW_RESTORE
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            if (attached) AttachThreadInput(me, fgThread, false);
            if (GetForegroundWindow() == hwnd) return true;
            // Release the foreground lock (the classic ALT tap), then retry.
            keybd_event(0x12, 0, 0, UIntPtr.Zero);
            keybd_event(0x12, 0, 2, UIntPtr.Zero);
            Thread.Sleep(120);
        }
        return GetForegroundWindow() == hwnd;
    }

    // mode: parked | hover | drag | sweep. x,y are screen coordinates; for
    // parked they are the off-window park position.
    // Returns {events, recentres, foregroundRepairs, hitTestFailures}.
    public static long[] RunPhase(IntPtr hwnd, int x, int y, int durationMs, string mode)
    {
        long events = 0, recentres = 0, repairs = 0, hitFails = 0;
        bool dragging = mode == "drag";
        bool moving = mode == "hover" || mode == "drag" || mode == "sweep";

        timeBeginPeriod(1);
        SetCursorPos(x, y);
        Thread.Sleep(150);
        if (GetForegroundWindow() != hwnd) EnsureFront(hwnd);
        if (dragging) { mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, UIntPtr.Zero); Thread.Sleep(30); }

        Stopwatch sw = Stopwatch.StartNew();
        long nextRecent = 0;
        int dir = 1;
        while (true)
        {
            long el = sw.ElapsedMilliseconds;
            if (el >= durationMs) break;

            if (moving && el >= nextRecent)
            {
                SetCursorPos(x, y);
                recentres++;
                nextRecent += 1000;
                if (GetForegroundWindow() != hwnd) { repairs++; EnsureFront(hwnd); }
                if (!HitTest(hwnd, x, y)) { hitFails++; Raise(hwnd); SetCursorPos(x, y); }
            }

            if (!moving) { Thread.Sleep(10); continue; }

            if (mode == "hover")
            {
                mouse_event(MOUSEEVENTF_MOVE, dir * 2, dir * 1, 0, UIntPtr.Zero);
                dir = -dir;
            }
            else if (mode == "sweep")
            {
                // Real relative motion that crosses controls, so hover feedback
                // has to keep re-animating: the worst case for a retained UI.
                mouse_event(MOUSEEVENTF_MOVE, 0, dir * 2, 0, UIntPtr.Zero);
                if ((events % 20) == 0) dir = -dir;
            }
            else // drag: slide back and forth along the control
            {
                mouse_event(MOUSEEVENTF_MOVE, dir * 1, 0, 0, UIntPtr.Zero);
                if ((events % 30) == 0) dir = -dir;
            }
            events++;
            Thread.Sleep(1);
        }

        if (dragging) mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, UIntPtr.Zero);
        sw.Stop();
        timeEndPeriod(1);
        return new long[] { events, recentres, repairs, hitFails };
    }
}
'@

$proc = Get-Process -Id $ProcessId -ErrorAction Stop
$deadline = (Get-Date).AddSeconds(15)
do {
    $proc.Refresh()
    $hwnd = $proc.MainWindowHandle
    if ($hwnd -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 250 }
} while ($hwnd -eq [IntPtr]::Zero -and (Get-Date) -lt $deadline)
if ($hwnd -eq [IntPtr]::Zero) { throw "process $ProcessId has no main window" }

$cr = New-Object FerrousBench+RECT
$origin = New-Object FerrousBench+POINT
[FerrousBench]::ClientRect($hwnd, [ref]$cr, [ref]$origin) | Out-Null
$cw = $cr.Right - $cr.Left
$ch = $cr.Bottom - $cr.Top

# Anchor in client coordinates. 'controls' is the Temperature slider handle in
# the right-hand Controls panel: hover + drag produce real hover animations and
# slider value changes there. 'center' is the inert preview area.
switch ($Anchor) {
    'center' { $ax = [int]($cw / 2); $ay = [int]($ch / 2) }
    'controls' { $ax = $cw - 185; $ay = [int]($ch * 0.40) }
    'sidebar' { $ax = 120; $ay = [int]($ch * 0.35) }
    'toolbar' { $ax = [int]($cw * 0.27); $ay = 27 }
    'mixer' { $ax = [int]($cw * 0.12); $ay = $ch - 90 }
}
$sx = $origin.X + $ax
$sy = $origin.Y + $ay

[FerrousBench]::Raise($hwnd)
$fgOk = [FerrousBench]::EnsureFront($hwnd)
[FerrousBench]::SetCursorPos($sx, $sy) | Out-Null
Start-Sleep -Milliseconds 350
$hitOk = [FerrousBench]::HitTest($hwnd, $sx, $sy)
$fgNow = ([FerrousBench]::GetForegroundWindow() -eq $hwnd)

Write-Host "window: client ${cw}x${ch} at $($origin.X),$($origin.Y)"
Write-Host "anchor: $Anchor -> client ($ax,$ay) screen ($sx,$sy)"
Write-Host "checks: foreground=$fgNow (ensure=$fgOk) pointHitsWindow=$hitOk"

if (-not ($fgNow -and $hitOk)) {
    throw "window is not foreground/under the pointer; measurements would be meaningless"
}

$schedule = @(
    @{ name = 'idle'; seconds = $IdleSeconds; mode = 'parked'; parked = $true },
    @{ name = 'hover'; seconds = $HoverSeconds; mode = $(if ($HoverMotion -eq 'sweep') { 'sweep' } else { 'hover' }); parked = $false },
    @{ name = 'drag'; seconds = $DragSeconds; mode = 'drag'; parked = $false },
    @{ name = 'after'; seconds = $AfterSeconds; mode = 'parked'; parked = $true }
)

# Cursor park position for idle/after: far outside the 1440x860 window.
$parkX = 20
$parkY = 20

$cores = [Environment]::ProcessorCount
$results = [System.Collections.Generic.List[object]]::new()

foreach ($ph in $schedule) {
    [FerrousBench]::Raise($hwnd)
    $front = [FerrousBench]::EnsureFront($hwnd)
    if (-not $ph.parked) {
        [FerrousBench]::SetCursorPos($sx, $sy) | Out-Null
        Start-Sleep -Milliseconds 120
    }
    $proc.Refresh()
    $cpu0 = $proc.TotalProcessorTime.TotalSeconds
    $startMs = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()

    if ($ph.parked) {
        $r = [FerrousBench]::RunPhase($hwnd, $parkX, $parkY, [int]($ph.seconds * 1000), $ph.mode)
    } else {
        $r = [FerrousBench]::RunPhase($hwnd, $sx, $sy, [int]($ph.seconds * 1000), $ph.mode)
    }

    $endMs = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $proc.Refresh()
    $cpu1 = $proc.TotalProcessorTime.TotalSeconds
    $dur = ($endMs - $startMs) / 1000.0
    $cpuPct = if ($dur -gt 0) { (($cpu1 - $cpu0) / $dur) / $cores * 100.0 } else { 0 }

    $row = [pscustomobject]@{
        name         = $ph.name
        mode         = $ph.mode
        startEpochMs = $startMs
        endEpochMs   = $endMs
        durationS    = [math]::Round($dur, 2)
        events       = $r[0]
        recentres    = $r[1]
        repairs      = $r[2]
        hitFailures  = $r[3]
        foreground   = $front
        cpuPct       = [math]::Round($cpuPct, 3)
        cpuSeconds   = [math]::Round($cpu1 - $cpu0, 3)
    }
    $results.Add($row)
    Write-Host ("phase {0,-6} {1,5:N1}s  events={2,-6} recentres={3,-2} repairs={4} hitFails={5} cpu={6:N3}%" -f `
            $ph.name, $dur, $r[0], $r[1], $r[2], $r[3], $cpuPct)
}

$after = [pscustomobject]@{
    fgAtEnd      = ([FerrousBench]::GetForegroundWindow() -eq $hwnd)
    pointAtEnd   = [FerrousBench]::HitTest($hwnd, $sx, $sy)
    anchorClient = @{ x = $ax; y = $ay }
    anchorScreen = @{ x = $sx; y = $sy }
}
Write-Host "end checks: foreground=$($after.fgAtEnd) pointHitsWindow=$($after.pointAtEnd)"

$doc = [ordered]@{
    pid          = $ProcessId
    anchor       = $Anchor
    hoverMotion  = $HoverMotion
    clientWidth  = $cw
    clientHeight = $ch
    clientOrigin = @{ x = $origin.X; y = $origin.Y }
    checks       = $after
    cpuCores     = $cores
    phases       = $results
}
$jsonPath = Join-Path $OutDir "phases-$Anchor.json"
$doc | ConvertTo-Json -Depth 6 | Set-Content -Path $jsonPath -Encoding utf8
Write-Host "phases: $jsonPath"
