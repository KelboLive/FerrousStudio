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
# - The GPU Engine instance paths for this pid are discovered once, cached, and
#   then read with one PerformanceCounter per path. A stale or invalid instance
#   only drops that path; it cannot abort the run. (A wildcard Get-Counter query
#   intermittently fails here with "The data in one of the performance counter
#   samples is not valid" when the machine has many stale GPU Engine instances.)
# - The path list is re-enumerated every few seconds, so a new engine type is
#   picked up a little late instead of being missed for the whole run.
# - Each counter is primed at startup: Windows needs two samples before it
#   reports a rate, and priming keeps the first CSV row meaningful.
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
$enumerateEvery = [Math]::Max(1, [int][Math]::Ceiling(5 / $Interval))
Write-Host "Watching pid $ProcessId for $Seconds s at $Interval s -> $Csv"

try {
    $category = [System.Diagnostics.PerformanceCounterCategory]::new('GPU Engine')
} catch {
    throw "GPU Engine performance counters are unavailable: $($_.Exception.Message)"
}

# One PerformanceCounter per cached instance path. A stale path throws on
# NextValue and is dropped; the wildcard Get-Counter query used here before
# failed the whole sample when any one of the many engine instances was stale.
$counters = [System.Collections.Generic.Dictionary[string, object]]::new([StringComparer]::OrdinalIgnoreCase)

function Get-EngineKey([string]$instance) {
    $type = if ($instance -match 'engtype_([^#]+)') { $Matches[1] } else { ($instance -split 'engtype_')[-1] }
    switch -Regex ($type) {
        '^3d$'          { return '3D' }
        '^copy$'        { return 'Copy' }
        '^videoencode$' { return 'VideoEncode' }
        '^videodecode$' { return 'VideoDecode' }
        default         { return $type }
    }
}

function Update-EngineCounters {
    param($Category, [int]$TargetPid, $Counters)
    try {
        $names = @($Category.GetInstanceNames())
    } catch {
        return $false
    }

    $wanted = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($name in $names) {
        if ($name -notlike "*pid_${TargetPid}_*") { continue }
        [void]$wanted.Add($name)
        if ($Counters.ContainsKey($name)) { continue }

        $counter = $null
        try {
            $counter = [System.Diagnostics.PerformanceCounter]::new(
                'GPU Engine', 'Utilization Percentage', $name, $true)
            [void]$counter.NextValue()   # prime: the first call has no delta
            $Counters[$name] = [pscustomobject]@{
                Counter = $counter
                Key     = Get-EngineKey $name
            }
        } catch {
            if ($counter) { try { $counter.Dispose() } catch { } }
        }
    }

    foreach ($name in @($Counters.Keys)) {
        if ($wanted.Contains($name)) { continue }
        try { $Counters[$name].Counter.Dispose() } catch { }
        [void]$Counters.Remove($name)
    }
    return $true
}

$needEnumerate = -not (Update-EngineCounters $category $ProcessId $counters)
$rows = [System.Collections.Generic.List[object]]::new()

for ($i = 0; $i -lt $samples; $i++) {
    Start-Sleep -Seconds $Interval
    if ($needEnumerate -or ($i -gt 0 -and ($i % $enumerateEvery) -eq 0)) {
        $needEnumerate = -not (Update-EngineCounters $category $ProcessId $counters)
    }

    $engines = @{}
    foreach ($name in @($counters.Keys)) {
        $entry = $counters[$name]
        try {
            $value = [double]$entry.Counter.NextValue()
        } catch {
            try { $entry.Counter.Dispose() } catch { }
            [void]$counters.Remove($name)
            $needEnumerate = $true
            continue
        }
        if ($value -lt 0 -or $value -gt 100) { continue }

        if (-not $engines.ContainsKey($entry.Key) -or $value -gt $engines[$entry.Key]) {
            $engines[$entry.Key] = $value
        }
    }

    $max = if ($engines.Count -gt 0) {
        ($engines.Values | Measure-Object -Maximum).Maximum
    } else { 0 }

    $rows.Add([pscustomobject]@{
        Time        = (Get-Date).ToString("HH:mm:ss")
        PID         = $ProcessId
        '3D'        = [Math]::Round(($engines['3D']), 2)
        Copy        = [Math]::Round(($engines['Copy']), 2)
        VideoEncode = [Math]::Round(($engines['VideoEncode']), 2)
        VideoDecode = [Math]::Round(($engines['VideoDecode']), 2)
        Max         = [Math]::Round($max, 2)
    })
}

foreach ($entry in $counters.Values) {
    try { $entry.Counter.Dispose() } catch { }
}
$rows = $rows.ToArray()

$rows | Export-Csv -Path $Csv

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
