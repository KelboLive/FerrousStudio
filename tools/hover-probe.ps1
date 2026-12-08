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
. (Join-Path $PSScriptRoot "lib\window.ps1")
# GPU sampling: status-checked per-engine counters (instance set re-enumerated every sample,
# invalid samples discarded and counted) plus whole-GPU nvidia-smi. The old summed
# `Get-Counter '\GPU Engine(*)'` read produced 88 % for 4 % of work when its instances churned.
. (Join-Path $PSScriptRoot "lib\gpu.ps1")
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
    $win = Wait-FerrousTopWindow -Process $p -TimeoutSeconds 30
    if ($null -eq $win) { throw "hover-probe: no visible top-level window with a non-empty client rect" }
    Assert-FerrousClient $win "hover-probe" | Out-Null
    $h = $win.Handle
    [H]::SetForegroundWindow($h) | Out-Null
    $x0 = $win.OriginX; $y0 = $win.OriginY; $w = $win.Width; $hh = $win.Height
    "window: ${w}x${hh} at $x0,$y0"
    $sampler = New-GpuEngineSampler $p.Id
    $gpuInfo = Read-WholeGpu $p.Id
    "gpu method: $(Select-GpuMethod $gpuInfo)"
    "other GPU processes: $(Format-OtherGpuProcesses $gpuInfo)"
    Start-Sleep -Seconds $SettleSeconds

    function Sample-Phase([string]$name, [scriptblock]$move) {
        $vals = New-Object System.Collections.Generic.List[double]
        $wholeVals = New-Object System.Collections.Generic.List[double]
        $discarded = 0
        $engineSamples = 0
        $end = (Get-Date).AddSeconds($SampleSeconds)
        $i = 0
        while ((Get-Date) -lt $end) {
            & $move $i
            $i++
            $gpu = Read-GpuEngineSampler $sampler
            $whole = Read-WholeGpu $p.Id
            $discarded += $gpu.Invalid
            $engineSamples += $gpu.Total
            $vals.Add([math]::Round($gpu.Sum, 2))
            if ($whole.Available) { $wholeVals.Add($whole.Percent) }
            Start-Sleep -Milliseconds 250
        }
        $m = ($vals | Measure-Object -Average).Average
        $mx = ($vals | Measure-Object -Maximum).Maximum
        $wholeMean = if ($wholeVals.Count -gt 0) { [math]::Round(($wholeVals | Measure-Object -Average).Average, 2) } else { $null }
        $pct = if ($engineSamples -gt 0) { [math]::Round(100.0 * $discarded / $engineSamples, 2) } else { 100.0 }
        [pscustomobject]@{
            phase = $name; samples = $vals.Count; mean = [math]::Round($m, 2); max = $mx
            wholeGpu = $wholeMean; discarded = $discarded; engineSamples = $engineSamples; invalidPct = $pct
        }
        $lines = for ($j = 0; $j -lt $vals.Count; $j++) {
            $wholeValue = if ($j -lt $wholeVals.Count) { $wholeVals[$j] } else { '' }
            "$name,$($vals[$j]),$wholeValue"
        }
        $lines | Set-Content (Join-Path $OutDir "samples-$name.csv")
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
    $discarded = $idle.discarded + $hover.discarded
    $engineSamples = $idle.engineSamples + $hover.engineSamples
    $invalidPct = if ($engineSamples -gt 0) { [math]::Round(100.0 * $discarded / $engineSamples, 2) } else { 100.0 }
    "whole-GPU: idle $($idle.wholeGpu) %  hover $($hover.wholeGpu) % (nvidia-smi)"
    "gpu counter validity: discarded $discarded of $engineSamples engine samples ($invalidPct %)"
    if ($invalidPct -gt 5.0) {
        if ($gpuInfo.OnlyUserApp -and $gpuInfo.Available) {
            "WARN: per-engine counters are not usable this run; the app is the only non-system GPU process, so use the whole-GPU figures above"
        } else {
            "FAIL: more than 5 % of engine samples were invalid and there is no attributable whole-GPU fallback"
            $script:HoverFail = $true
        }
    }
}
finally {
    [H]::SetCursorPos(5, 5) | Out-Null
    if ($p -and -not $p.HasExited) {
        $close = if ($h -and $h -ne [IntPtr]::Zero) { $h } else { $p.MainWindowHandle }
        if ($close -and $close -ne [IntPtr]::Zero) {
            [H]::PostMessage($close, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
        }
        Start-Sleep -Seconds 2
        if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    }
}
if ($script:HoverFail) { exit 2 }
