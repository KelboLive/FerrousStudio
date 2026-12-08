# Per-process GPU by window state: foreground vs background vs minimised.
# The owner reports a spike when the app is in the foreground; this isolates whether the window's
# state changes the app's own GPU work (repaint rate / preview rate) or whether it is another
# process (DWM, a game) that the Task Manager total attributes to the app's window being on top.
param(
    [string]$Exe = "target\release\ferrous.exe",
    [int]$SettleSeconds = 12,
    [int]$SampleSeconds = 15,
    [string]$OutDir = "D:\perf\focus"
)
$ErrorActionPreference = "Stop"
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class F {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
}
"@
New-Item -ItemType Directory -Force $OutDir | Out-Null
$cfg = Join-Path $OutDir "config"
if (-not (Test-Path $cfg)) { robocopy (Join-Path $env:APPDATA "Ferrous Studio") $cfg /E /NFL /NDL /NJH /NJS /NP | Out-Null }
$env:FERROUS_CONFIG_DIR = $cfg
$exePath = (Resolve-Path $Exe).Path
"exe: $exePath ($((Get-Item $exePath).LastWriteTime))"
$p = Start-Process -FilePath $exePath -PassThru
try {
    $deadline = (Get-Date).AddSeconds(30); $h = [IntPtr]::Zero
    while ((Get-Date) -lt $deadline -and $h -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 400; $p.Refresh(); if ($p.MainWindowHandle -ne 0) { $h = $p.MainWindowHandle } }
    if ($h -eq [IntPtr]::Zero) { throw "no main window" }
    Start-Sleep -Seconds $SettleSeconds

    function Sample([string]$name, [int]$secs) {
        $vals = New-Object System.Collections.Generic.List[double]
        $end = (Get-Date).AddSeconds($secs)
        while ((Get-Date) -lt $end) {
            $s = (Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction SilentlyContinue).CounterSamples |
                 Where-Object { $_.InstanceName -like "*pid_$($p.Id)*" } |
                 Measure-Object -Property CookedValue -Sum
            $vals.Add([math]::Round($s.Sum, 2))
            Start-Sleep -Milliseconds 250
        }
        $m = ($vals | Measure-Object -Average).Average; $mx = ($vals | Measure-Object -Maximum).Maximum
        [pscustomobject]@{ phase = $name; n = $vals.Count; mean = [math]::Round($m,2); max = $mx }
    }

    [F]::SetForegroundWindow($h) | Out-Null
    Start-Sleep -Seconds 2
    $fg = Sample "foreground-idle" $SampleSeconds

    # Background: give the foreground to the console that launched us (or any other top-level window).
    $other = (Get-Process | Where-Object { $_.MainWindowHandle -ne 0 -and $_.Id -ne $p.Id } | Select-Object -First 1)
    if ($other) { [F]::SetForegroundWindow($other.MainWindowHandle) | Out-Null }
    Start-Sleep -Seconds 2
    $bg = Sample "background-idle" $SampleSeconds

    [F]::ShowWindow($h, 6) | Out-Null   # SW_MINIMIZE
    Start-Sleep -Seconds 2
    $min = Sample "minimised-idle" $SampleSeconds

    [F]::ShowWindow($h, 9) | Out-Null   # SW_RESTORE
    Start-Sleep -Seconds 1
    [F]::SetForegroundWindow($h) | Out-Null
    Start-Sleep -Seconds 1
    $fg2 = Sample "foreground-idle-again" $SampleSeconds

    $rows = @($fg, $bg, $min, $fg2)
    $rows | Format-Table -AutoSize | Out-String
    "foreground - background: $([math]::Round($fg.mean - $bg.mean,2)) pp (max $([math]::Round($fg.max - $bg.max,2)) pp)"
    "foreground - minimised : $([math]::Round($fg.mean - $min.mean,2)) pp"
    "foreground run 1 vs 2  : $([math]::Round($fg.mean - $fg2.mean,2)) pp (stability)"
    ($rows | ConvertTo-Json -Depth 5) | Set-Content (Join-Path $OutDir "focus.json")
}
finally {
    if ($p -and -not $p.HasExited) {
        [F]::PostMessage($p.MainWindowHandle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
        Start-Sleep -Seconds 2
        if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue }
    }
}
