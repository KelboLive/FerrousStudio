# Captures the classic app's window to a PNG, for UI evidence.
#
#   pwsh -File tools/capture-window.ps1 -Out shot.png
#   pwsh -File tools/capture-window.ps1 -Out shot.png -Exe target\release\ferrous.exe -WaitSeconds 12
#
# It launches the app with a throwaway profile/config dir (so an evidence capture never
# touches the operator's settings), waits for the main window, saves its client area with
# GDI, then closes the app with WM_CLOSE. The window must be on screen: this is CopyFromScreen
# over the window rect, not a PrintWindow of an occluded window.
param(
    [string]$Out = "ui-shot.png",
    [string]$Exe = "target\release\ferrous.exe",
    [int]$WaitSeconds = 12,
    [string]$ProfileDir = "",
    [switch]$KeepOpen
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class W {
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
"@

$exePath = (Resolve-Path $Exe).Path
if ([string]::IsNullOrEmpty($ProfileDir)) {
    $ProfileDir = Join-Path $env:TEMP ("ferrous-shot-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
}
New-Item -ItemType Directory -Force $ProfileDir | Out-Null
$env:FERROUS_QT_PROFILE_DIR = $null
$configDir = Join-Path $ProfileDir "config"
# Evidence must not touch the operator's settings: clone their config into the throwaway dir so the
# capture shows their real layout (docks open, collection, profile) without writing to it.
$operator = Join-Path $env:APPDATA "Ferrous Studio"
if ((-not (Test-Path $configDir)) -and (Test-Path $operator)) {
    robocopy $operator $configDir /E /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "copying the operator config failed ($LASTEXITCODE)" }
}
$env:FERROUS_CONFIG_DIR = $configDir
$env:APPDATA_OVERRIDE = $null
# Force setup_done/tour_done in the cloned profile so the first-run wizard and the tour card never
# draw over the thing we are photographing; everything else in the profile is left as it was.
$profilesDir = Join-Path $configDir "profiles"
if (Test-Path $profilesDir) {
    Get-ChildItem $profilesDir -Filter *.json | ForEach-Object {
        try {
            $doc = Get-Content $_.FullName -Raw | ConvertFrom-Json
            if (-not $doc.ui) { $doc | Add-Member -NotePropertyName ui -NotePropertyValue ([pscustomobject]@{}) -Force }
            $doc.ui | Add-Member -NotePropertyName setup_done -NotePropertyValue $true -Force
            $doc.ui | Add-Member -NotePropertyName tour_done -NotePropertyValue $true -Force
            ($doc | ConvertTo-Json -Depth 40) | Set-Content $_.FullName -Encoding utf8
        } catch { }
    }
}

$p = Start-Process -FilePath $exePath -PassThru
try {
    $deadline = (Get-Date).AddSeconds($WaitSeconds + 20)
    $h = [IntPtr]::Zero
    while ((Get-Date) -lt $deadline -and $h -eq [IntPtr]::Zero) {
        Start-Sleep -Milliseconds 500
        $p.Refresh()
        if ($p.MainWindowHandle -ne 0) { $h = $p.MainWindowHandle }
    }
    if ($h -eq [IntPtr]::Zero) { throw "no main window after $WaitSeconds s" }
    [W]::SetForegroundWindow($h) | Out-Null
    Start-Sleep -Seconds $WaitSeconds

    $r = New-Object W+RECT
    if (-not [W]::GetClientRect($h, [ref]$r)) { throw "GetClientRect failed" }
    $pt = New-Object W+POINT
    $pt.X = 0; $pt.Y = 0
    [W]::ClientToScreen($h, [ref]$pt) | Out-Null
    $w = $r.R - $r.L; $hh = $r.B - $r.T
    if ($w -lt 64 -or $hh -lt 64) { throw "window too small: ${w}x${hh}" }

    $bmp = New-Object System.Drawing.Bitmap $w, $hh
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($pt.X, $pt.Y, 0, 0, (New-Object System.Drawing.Size $w, $hh))
    $g.Dispose()
    $bmp.Save((Join-Path (Get-Location) $Out), [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    "saved $Out (${w}x${hh}) from pid $($p.Id)"
}
finally {
    if (-not $KeepOpen) {
        if ($p -and -not $p.HasExited) {
            [W]::PostMessage($p.MainWindowHandle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
            Start-Sleep -Seconds 2
            if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
        }
    }
}
