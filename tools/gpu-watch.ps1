# Ferrous GPU watchdog.
#
# Samples the same Windows "GPU Engine" counters Task Manager uses, for one
# Ferrous process, and writes a CSV plus a per-engine summary. Task Manager's
# single GPU figure is the busiest engine across the whole card; this reads
# only this process and keeps the engine types apart, so a high total can be
# attributed to rendering, texture copies/read-backs, or the codec engines:
#
#   3D            drawing the scene, filters and preview, compositing the
#                 picture, and the HDR tone-map pass
#   Copy          texture copies and read-backs (GPU -> preview/capture/encoder,
#                 or a CPU read-back on a software path)
#   Video Encode  the hardware H.264/HEVC codec, used by recording, streaming
#                 and a Hardware Ferrous Link
#   Video Decode  the hardware decoder, used by a received Link or media
#
# A still or idle scene should sit near zero. A moving scene raises 3D first;
# Copy follows only if frames are copied or read back. Read the columns
# together: a high Copy figure means copies/read-backs, a high 3D figure means
# render/composite/tone-map.
#
# Usage:
#   pwsh -File tools/gpu-watch.ps1 -ProcessName "Ferrous Studio" -Seconds 180
#   pwsh -File tools/gpu-watch.ps1 -ProcessId 1234 -Seconds 300 -Interval 2
#   pwsh -File tools/gpu-watch.ps1 -ProcessName "Ferrous Studio" -Seconds 180 -Warn3D 30
#
# The CSV defaults to %TEMP%\ferrous-gpu-watch-<pid>.csv and its path is printed
# at the end of the run.
#
# Notes:
# - A single PDH query is used for the whole run (two samples are required
#   before Windows reports a rate); do not poll with separate Get-Counter
#   calls, which can report bogus first-sample spikes.
# - Values outside 0..100 are discarded as invalid samples.
# - Exit code: 0 normally, 1 if the process disappears, 2 if 3D stays above
#   -Warn3D (average or maximum) when -Warn3D is set above 0.
#
# Early reading (1.1.6, 2560x1440 Display Capture, 240 Hz HDR display):
# about 19-23% 3D with Copy/Encode/Decode at 0, and lowering the source or
# canvas cap did not reduce it. Use it as a baseline, not a diagnosis.

param(
    [int]$ProcessId = 0,
    [string]$ProcessName = "Ferrous Studio",
    [int]$Seconds = 180,
    [int]$Interval = 2,
    [string]$Csv = "",
    [double]$Warn3D = 0
)

$ErrorActionPreference = "Stop"

if ($ProcessId -eq 0) {
    $p = Get-Process -Name $ProcessName -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $p) { throw "process '$ProcessName' is not running" }
    $ProcessId = $p.Id
}

if (-not $Csv) {
    $Csv = Join-Path $env:TEMP "ferrous-gpu-watch-$ProcessId.csv"
}

$samples = [Math]::Max(2, [Math]::Ceiling($Seconds / $Interval))
Write-Host "Watching pid $ProcessId for $Seconds s at $Interval s -> $Csv"

$raw = Get-Counter '\GPU Engine(*)\Utilization Percentage' `
    -SampleInterval $Interval `
    -MaxSamples $samples `
    -ErrorAction Stop

$rows = foreach ($set in $raw) {
    $engines = @{}
    foreach ($c in $set.CounterSamples) {
        if ($c.InstanceName -notlike "*pid_${ProcessId}_*") { continue }
        if ($c.CookedValue -lt 0 -or $c.CookedValue -gt 100) { continue }

        $type = ($c.InstanceName -split "engtype_")[-1]
        $key = switch -Regex ($type) {
            '^3d$'            { '3D' }
            '^copy$'          { 'Copy' }
            '^videoencode$'   { 'VideoEncode' }
            '^videodecode$'   { 'VideoDecode' }
            default           { $type }
        }
        if (-not $engines.ContainsKey($key) -or $c.CookedValue -gt $engines[$key]) {
            $engines[$key] = $c.CookedValue
        }
    }

    $max = if ($engines.Count -gt 0) {
        ($engines.Values | Measure-Object -Maximum).Maximum
    } else { 0 }

    [pscustomobject]@{
        Time        = $set.Timestamp.ToString("HH:mm:ss")
        PID         = $ProcessId
        '3D'        = [Math]::Round(($engines['3D']), 2)
        Copy        = [Math]::Round(($engines['Copy']), 2)
        VideoEncode = [Math]::Round(($engines['VideoEncode']), 2)
        VideoDecode = [Math]::Round(($engines['VideoDecode']), 2)
        Max         = [Math]::Round($max, 2)
    }
}

$rows | Export-Csv -Path $Csv -NoTypeInformation

$proc = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
$state = if ($proc) { "alive" } else { "gone" }

function Stat($name, $values) {
    $m = $values | Measure-Object -Minimum -Maximum -Average
    "{0}: min={1:N2}% avg={2:N2}% max={3:N2}%" -f $name, $m.Minimum, $m.Average, $m.Maximum
}

"--- GPU engine summary (pid $ProcessId, $($rows.Count) samples, $state) ---"
Stat '3D' $rows.'3D'
Stat 'Copy' $rows.Copy
Stat 'Video Encode' $rows.VideoEncode
Stat 'Video Decode' $rows.VideoDecode
Stat 'Max engine' $rows.Max
"CSV: $Csv"

if ($Warn3D -gt 0) {
    $m = $rows.'3D' | Measure-Object -Maximum -Average
    if ($m.Average -gt $Warn3D -or $m.Maximum -gt $Warn3D) {
        Write-Warning ("3D engine exceeded {0:N0}% (avg {1:N1}%, max {2:N1}%)" -f $Warn3D, $m.Average, $m.Maximum)
        exit 2
    }
}

if (-not $proc) { exit 1 }
exit 0
