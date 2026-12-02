# Borderless, animated stand-in window for the Game Capture GPU trace.
#
# Launched by tools\game-capture-trace.ps1 when no real game is available.
# It is a plain WinForms window at the primary monitor's size (2560x1440 by
# default), with no frame, that repaints a small moving block about 30 times a
# second. That gives Windows Graphics Capture a continuous stream of damaged
# frames without a game, without a GPU workload of its own beyond compositing.
#
# The window is a normal HWND owned by pwsh.exe, so Ferrous Game Capture's
# auto-follow sees a non-shell window covering the monitor. It exits when the
# parent runner exits (-ParentPid), or on its own after -Seconds if set.
#
# Usage (usually through game-capture-trace.ps1):
#   pwsh -Sta -File tools/standin-1440p.ps1 -Title "Ferrous 1440p Stand-in"
#   pwsh -Sta -File tools/standin-1440p.ps1 -Width 2560 -Height 1440 -Fps 30
#   pwsh -Sta -File tools/standin-1440p.ps1 -CompileOnly
#
# Deliberately does not touch display modes, HDR or any file.

#Requires -Version 7.0

[CmdletBinding()]
param(
    [string]$Title = "Ferrous 1440p Stand-in",
    # 0 = primary monitor's physical size.
    [int]$Width = 0,
    [int]$Height = 0,
    # Frames of damage per second. 30 is enough for WGC and cheap on the CPU.
    [ValidateRange(1, 240)]
    [int]$Fps = 30,
    # Exit when this process disappears (the trace runner).
    [int]$ParentPid = 0,
    # Auto-exit after this many seconds; 0 = until the parent/form closes.
    [int]$Seconds = 0,
    # Compile the WinForms type and exit without showing a window.
    [switch]$CompileOnly
)

$ErrorActionPreference = "Stop"

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$dpiSource = @'
using System;
using System.Runtime.InteropServices;

public static class FerrousStandInDpi
{
    [DllImport("user32.dll")]
    public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")]
    public static extern int GetSystemMetrics(int index);
}
'@

if (-not ("FerrousStandInDpi" -as [type])) {
    Add-Type -TypeDefinition $dpiSource -Language CSharp
}

[void][FerrousStandInDpi]::SetProcessDPIAware()
if ($Width -le 0) { $Width = [FerrousStandInDpi]::GetSystemMetrics(0) }
if ($Height -le 0) { $Height = [FerrousStandInDpi]::GetSystemMetrics(1) }
if ($Width -le 0 -or $Height -le 0) {
    throw "could not determine the primary monitor size; pass -Width and -Height"
}

$formSource = @'
using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Windows.Forms;

public sealed class FerrousStandInForm : Form
{
    private readonly Bitmap _background;
    private readonly Timer _timer;
    private Timer _watch;
    private float _x;
    private float _y;
    private float _vx;
    private float _vy;
    private Rectangle _lastBox = Rectangle.Empty;

    public FerrousStandInForm(string title, int width, int height, int fps)
    {
        Text = title;
        FormBorderStyle = FormBorderStyle.None;
        StartPosition = FormStartPosition.Manual;
        Bounds = new Rectangle(0, 0, width, height);
        ShowInTaskbar = true;
        BackColor = Color.FromArgb(8, 10, 16);
        DoubleBuffered = true;
        SetStyle(ControlStyles.AllPaintingInWmPaint |
                 ControlStyles.OptimizedDoubleBuffer |
                 ControlStyles.UserPaint, true);

        _background = new Bitmap(width, height);
        using (var g = Graphics.FromImage(_background))
        using (var gradient = new LinearGradientBrush(
            new Rectangle(0, 0, width, height),
            Color.FromArgb(12, 16, 28), Color.FromArgb(30, 12, 38), 35f))
        {
            g.FillRectangle(gradient, 0, 0, width, height);

            using (var grid = new Pen(Color.FromArgb(22, 80, 150, 210), 2f))
            {
                for (int x = 0; x < width; x += 160) g.DrawLine(grid, x, 0, x, height);
                for (int y = 0; y < height; y += 160) g.DrawLine(grid, 0, y, width, y);
            }

            using (var heading = new Font("Segoe UI",
                       Math.Max(20f, height / 26f), FontStyle.Bold))
            using (var sub = new Font("Segoe UI",
                       Math.Max(11f, height / 64f), FontStyle.Regular))
            using (var headingBrush = new SolidBrush(Color.FromArgb(235, 245, 255)))
            using (var subBrush = new SolidBrush(Color.FromArgb(150, 195, 220)))
            {
                var format = new StringFormat
                {
                    Alignment = StringAlignment.Center,
                    LineAlignment = StringAlignment.Center
                };
                g.DrawString(title, heading, headingBrush,
                    new RectangleF(0, height * 0.39f, width, height * 0.12f), format);
                g.DrawString(
                    width + " x " + height + " borderless -- animated WGC target",
                    sub, subBrush,
                    new RectangleF(0, height * 0.53f, width, height * 0.06f), format);
            }
        }

        _x = width * 0.12f;
        _y = height * 0.28f;
        // A few seconds to cross the screen; enough continuous damage for WGC.
        _vx = width / 7.0f;
        _vy = height / 5.0f;

        _timer = new Timer { Interval = Math.Max(8, 1000 / Math.Max(1, fps)) };
        _timer.Tick += (sender, args) => Step();
        _timer.Start();
    }

    public void WatchParent(int parentPid)
    {
        if (parentPid <= 0) return;
        _watch = new Timer { Interval = 1000 };
        _watch.Tick += (sender, args) =>
        {
            try
            {
                var parent = Process.GetProcessById(parentPid);
                if (parent.HasExited) Application.Exit();
            }
            catch
            {
                Application.Exit();
            }
        };
        _watch.Start();
    }

    public void StopAfter(int seconds)
    {
        if (seconds <= 0) return;
        var limit = new Timer { Interval = Math.Max(1, seconds) * 1000 };
        limit.Tick += (sender, args) => { limit.Stop(); Close(); };
        limit.Start();
    }

    private int BoxWidth { get { return Math.Max(120, ClientSize.Width / 10); } }
    private int BoxHeight { get { return Math.Max(80, ClientSize.Height / 10); } }

    private void Step()
    {
        float dt = _timer.Interval / 1000f;
        int maxX = Math.Max(0, ClientSize.Width - BoxWidth);
        int maxY = Math.Max(0, ClientSize.Height - BoxHeight);

        _x += _vx * dt;
        _y += _vy * dt;
        if (_x < 0) { _x = 0; _vx = Math.Abs(_vx); }
        if (_y < 0) { _y = 0; _vy = Math.Abs(_vy); }
        if (_x > maxX) { _x = maxX; _vx = -Math.Abs(_vx); }
        if (_y > maxY) { _y = maxY; _vy = -Math.Abs(_vy); }

        var box = new Rectangle((int)_x, (int)_y, BoxWidth, BoxHeight);
        if (_lastBox != Rectangle.Empty) Invalidate(_lastBox);
        Invalidate(box);
        _lastBox = box;
    }

    protected override void OnPaint(PaintEventArgs e)
    {
        e.Graphics.DrawImageUnscaled(_background, 0, 0);
        var box = _lastBox == Rectangle.Empty
            ? new Rectangle((int)_x, (int)_y, BoxWidth, BoxHeight)
            : _lastBox;
        using (var fill = new LinearGradientBrush(
            box, Color.FromArgb(255, 78, 158), Color.FromArgb(38, 220, 255), 45f))
        {
            e.Graphics.FillRectangle(fill, box);
        }
        using (var outline = new Pen(Color.White, 3f))
        {
            e.Graphics.DrawRectangle(outline, box);
        }
    }
}
'@

# Add-Type needs the desktop assemblies and their immediate dependencies
# explicitly on .NET 11; locate the ones already loaded by PowerShell.
$referenceNames = @(
    "System.Windows.Forms",
    "System.Drawing.Common",
    "System.Drawing.Primitives",
    "System.Private.Windows.GdiPlus",
    "System.Private.Windows.Core",
    "System.Diagnostics.Process",
    "System.ComponentModel.Primitives",
    "System.ComponentModel.TypeConverter",
    "System.Runtime",
    "System.Collections"
)
$references = foreach ($name in $referenceNames) {
    $assembly = [System.AppDomain]::CurrentDomain.GetAssemblies() |
        Where-Object { $_.GetName().Name -eq $name } |
        Select-Object -First 1
    if ($assembly -and $assembly.Location) { $assembly.Location }
}

if (-not ("FerrousStandInForm" -as [type])) {
    Add-Type -TypeDefinition $formSource -ReferencedAssemblies $references -Language CSharp
}

if ($CompileOnly) {
    Write-Output "stand-in compiled: ${Width}x${Height} @ ${Fps} fps, title '$Title'"
    exit 0
}

$form = New-Object FerrousStandInForm -ArgumentList $Title, $Width, $Height, $Fps
$form.WatchParent($ParentPid)
$form.StopAfter($Seconds)
[System.Windows.Forms.Application]::Run($form)
