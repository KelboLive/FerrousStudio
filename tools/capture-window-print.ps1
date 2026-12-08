# Captures an ALREADY-RUNNING Ferrous Studio window with PrintWindow (PW_RENDERFULLCONTENT),
# which asks the window to render itself into a bitmap instead of copying screen pixels.
# CopyFromScreen was unreliable: Windows often refuses SetForegroundWindow, so the shot was
# whatever happened to be on top of the window's rectangle.
param(
    [int]$ProcessId = 0,
    [string]$Out = "docs\screenshots\classic-app.png"
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class P {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
}
"@
$proc = if ($ProcessId -ne 0) { Get-Process -Id $ProcessId } else { Get-Process ferrous | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1 }
if (-not $proc) { throw "no ferrous window" }
$h = $proc.MainWindowHandle
if ($h -eq [IntPtr]::Zero) { throw "process $($proc.Id) has no main window" }
$r = New-Object P+RECT
if (-not [P]::GetWindowRect($h, [ref]$r)) { throw "GetWindowRect failed" }
$w = $r.R - $r.L; $hh = $r.B - $r.T
if ($w -lt 64 -or $hh -lt 64) { throw "window too small: ${w}x${hh}" }
$bmp = New-Object System.Drawing.Bitmap $w, $hh
$g = [System.Drawing.Graphics]::FromImage($bmp)
$hdc = $g.GetHdc()
$ok = [P]::PrintWindow($h, $hdc, 2)   # PW_RENDERFULLCONTENT
$g.ReleaseHdc($hdc)
$g.Dispose()
$bmp.Save((Join-Path (Get-Location) $Out), [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
"saved $Out (${w}x${hh}) from pid $($proc.Id), PrintWindow=$ok"
