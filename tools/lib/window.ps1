# Shared window lookup for the measurement probes.
#
# The tray wrapper (app/src/tray.rs) owns a hidden message window; .NET's
# Process.MainWindowHandle can resolve to that 0x0 window instead of the real eframe viewport, which
# is why the earlier probes parked the cursor at (0,0) and the "mouse-sweep" never crossed the UI.
#
# Dot-source this file and use Wait-FerrousTopWindow: it enumerates the process's top-level windows,
# keeps the visible ones with a non-empty client rect, prefers the one whose title is the app's
# ("Ferrous Studio"), and otherwise takes the largest. Assert-FerrousClient turns a 0x0 client into a
# loud failure; a sweep over nothing must never be reported as a pass.

if (-not ("FerrousWindowNative" -as [type])) {
    Add-Type @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;

public class FerrousWindowInfo
{
    public IntPtr Handle;
    public int Width;
    public int Height;
    public int OriginX;
    public int OriginY;
    public int WindowLeft;
    public int WindowTop;
    public int WindowRight;
    public int WindowBottom;
    public bool Visible;
    public string Title;
    public string ClassName;
}

public static class FerrousWindowNative
{
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    public struct POINT { public int X, Y; }

    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT point);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int max);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassName(IntPtr hWnd, StringBuilder text, int max);

    /// Every top-level window owned by `pid`, with its client/window rectangles.
    public static FerrousWindowInfo[] Windows(int pid)
    {
        var list = new List<FerrousWindowInfo>();
        EnumWindows((hWnd, lParam) =>
        {
            uint owner;
            GetWindowThreadProcessId(hWnd, out owner);
            if (owner != (uint)pid)
                return true;

            RECT client;
            RECT window;
            GetClientRect(hWnd, out client);
            GetWindowRect(hWnd, out window);
            var origin = new POINT { X = 0, Y = 0 };
            ClientToScreen(hWnd, ref origin);
            var title = new StringBuilder(512);
            var cls = new StringBuilder(256);
            GetWindowText(hWnd, title, 512);
            GetClassName(hWnd, cls, 256);
            list.Add(new FerrousWindowInfo
            {
                Handle = hWnd,
                Width = client.Right - client.Left,
                Height = client.Bottom - client.Top,
                OriginX = origin.X,
                OriginY = origin.Y,
                WindowLeft = window.Left,
                WindowTop = window.Top,
                WindowRight = window.Right,
                WindowBottom = window.Bottom,
                Visible = IsWindowVisible(hWnd),
                Title = title.ToString(),
                ClassName = cls.ToString(),
            });
            return true;
        }, IntPtr.Zero);
        return list.ToArray();
    }
}
"@
}

# The app's real top-level window: visible, with a non-empty client rect, preferring the exact title.
function Find-FerrousTopWindow {
    param(
        [int]$ProcessId,
        [string]$Title = "Ferrous Studio"
    )
    if ($ProcessId -le 0) { return $null }
    $all = @([FerrousWindowNative]::Windows($ProcessId))
    $usable = @($all | Where-Object { $_.Visible -and $_.Width -gt 0 -and $_.Height -gt 0 })
    if ($usable.Count -eq 0) { return $null }
    $exact = $usable | Where-Object { $_.Title -eq $Title } |
        Sort-Object { $_.Width * $_.Height } -Descending | Select-Object -First 1
    if ($exact) { return $exact }
    $named = $usable | Where-Object { $_.Title -like "$Title*" } |
        Sort-Object { $_.Width * $_.Height } -Descending | Select-Object -First 1
    if ($named) { return $named }
    # The largest visible client area. The tray's message window is hidden or 0x0, so it never wins.
    return $usable | Sort-Object { $_.Width * $_.Height } -Descending | Select-Object -First 1
}

# Waits for the app's window; returns $null on timeout or exit (the caller decides how loud to be).
function Wait-FerrousTopWindow {
    param(
        $Process,
        [int]$TimeoutSeconds = 90,
        [string]$Title = "Ferrous Studio"
    )
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        try { $Process.Refresh() } catch { break }
        if ($Process.HasExited) { break }
        $win = Find-FerrousTopWindow -ProcessId $Process.Id -Title $Title
        if ($win) { return $win }
        Start-Sleep -Milliseconds 250
    }
    return $null
}

# Fails loudly rather than let a probe measure a 0x0 window.
function Assert-FerrousClient {
    param(
        $Window,
        [string]$Probe = "probe"
    )
    if ($null -eq $Window) {
        throw ("{0}: no visible top-level window with a non-empty client rect" -f $Probe)
    }
    if ($Window.Width -le 0 -or $Window.Height -le 0) {
        throw ("{0}: the top-level window '{1}' has a {2}x{3} client rect; refusing to measure" -f
            $Probe, $Window.Title, $Window.Width, $Window.Height)
    }
    return $Window
}
