# Two-phase GPU probe that dwells on controls, so hover states and tooltips fire.
#   idle   : pointer parked outside the window
#   hover  : pointer dwells 350 ms on points over the mixer dock / right column, cycling
# Samples the per-process \GPU Engine sum at 4 Hz (so short spikes are not averaged away) and
# reports mean and max for both phases, plus the delta.
param(
    [string]$Exe = "target\release\ferrous.exe",
    [int]$SettleSeconds = 15,
    [int]$SampleSeconds = 20,
    [string]$OutDir = "D:\perf\hover"
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class H {
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
"@
New-Item -ItemType Directory -Force $OutDir | Out-Null
$cfg = Join-Path $OutDir "config"
if (-not (Test-Path $cfg)) {
    robocopy (Join-Path $env:APPDATA "Ferrous Studio") $cfg /E /NFL /NDL /NJH /NJS /NP | Out-Null
}
$env:FERROUS_CONFIG_DIR = $cfg
$exePath = (Resolve-Path $Exe).Path
"exe: $exePath ($((Get-Item $exePath).Length) bytes, $((Get-Item $exePath).LastWriteTime))"
$p = Start-Process -FilePath $exePath -PassThru
try {
    $deadline = (Get-Date).AddSeconds(30)
    $h = [IntPtr]::Zero
    while ((Get-Date) -lt $deadline -and $h -eq [IntPtr]::Zero) {
        Start-Sleep -Milliseconds 400; $p.Refresh()
        if ($p.MainWindowHandle -ne 0) { $h = $p.MainWindowHandle }
    }
    if ($h -eq [IntPtr]::Zero) { throw "no main window" }
    [H]::SetForegroundWindow($h) | Out-Null
    $r = New-Object H+RECT; [H]::GetClientRect($h, [ref]$r) | Out-Null
    $pt = New-Object H+POINT; $pt.X = 0; $pt.Y = 0
    [H]::ClientToScreen($h, [ref]$pt) | Out-Null
    $x0 = $pt.X; $y0 = $pt.Y; $w = $r.R; $hh = $r.B
    "window: ${w}x${hh} at $x0,$y0"
    Start-Sleep -Seconds $SettleSeconds

    function Sample-Phase([string]$name, [scriptblock]$move) {
        $vals = New-Object System.Collections.Generic.List[double]
        $end = (Get-Date).AddSeconds($SampleSeconds)
        $i = 0
        while ((Get-Date) -lt $end) {
            & $move $i
            $i++
            $s = (Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction SilentlyContinue).CounterSamples |
                 Where-Object { $_.InstanceName -like "*pid_$($p.Id)*" } |
                 Measure-Object -Property CookedValue -Sum
            $vals.Add([math]::Round($s.Sum, 2))
            Start-Sleep -Milliseconds 250
        }
        $m = ($vals | Measure-Object -Average).Average
        $mx = ($vals | Measure-Object -Maximum).Maximum
        [pscustomobject]@{ phase = $name; samples = $vals.Count; mean = [math]::Round($m, 2); max = $mx }
        $vals | ForEach-Object { "$name,$_" } | Set-Content (Join-Path $OutDir "samples-$name.csv")
    }

    $parked = { param($i) }
    [H]::SetCursorPos(5, 5) | Out-Null
    $idle = Sample-Phase "idle" $parked

    # Dwell points over the right column (mixer dock, its strips, the dock header, the
    # Advanced/Simple segments, the Controls buttons) - the places a user actually hovers.
    $points = @(
        @([int]($x0 + $w - 260), [int]($y0 + 90)),   # Simple / Advanced
        @([int]($x0 + $w - 250), [int]($y0 + 130)),  # Start Recording
        @([int]($x0 + $w - 250), [int]($y0 + 210)),  # Go Live
        @([int]($x0 + $w - 250), [int]($y0 + 290)),  # Settings
        @([int]($x0 + $w - 230), [int]($y0 + 385)),  # Audio Mixer title
        @([int]($x0 + $w - 250), [int]($y0 + 420)),  # loudness meter
        @([int]($x0 + $w - 150), [int]($y0 + 422)),  # target chip
        @([int]($x0 + $w - 240), [int]($y0 + 455)),  # Details
        @([int]($x0 + $w - 90), [int]($y0 + 600)),   # mixer strip fader
        @([int]($x0 + $w - 90), [int]($y0 + 690)),   # mixer M/S buttons
        @([int]($x0 + 120), [int]($y0 + 110)),       # Scenes card
        @([int]($x0 + 700), [int]($y0 + 300))        # Preview area
    )
    $hover = Sample-Phase "hover" { param($i) $pt = $points[$i % $points.Count]; [H]::SetCursorPos($pt[0], $pt[1]) | Out-Null; Start-Sleep -Milliseconds 200 }

    "idle : mean $($idle.mean) %  max $($idle.max) %"
    "hover: mean $($hover.mean) %  max $($hover.max) %"
    "delta: mean $([math]::Round($hover.mean - $idle.mean,2)) pp  max $([math]::Round($hover.max - $idle.max,2)) pp"
}
finally {
    [H]::SetCursorPos(5, 5) | Out-Null
    if ($p -and -not $p.HasExited) {
        [H]::PostMessage($p.MainWindowHandle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
        Start-Sleep -Seconds 2
        if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    }
}
