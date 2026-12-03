# Joins the per-phase timeline (hover-bench.ps1), the 1 s GPU Engine samples
# (gpu-sample.ps1) and the app's cumulative frameSwapped log, then reports 3D
# utilisation and the implied GPU cost of one full-window pass.
#
# Usage:
#   pwsh -File report.ps1 -PhasesJson out\phases-controls.json `
#        -GpuCsv out\gpu-controls.csv -FramesCsv out\frames-controls.csv
param(
    [Parameter(Mandatory = $true)][string]$PhasesJson,
    [Parameter(Mandatory = $true)][string]$GpuCsv,
    [Parameter(Mandatory = $true)][string]$FramesCsv,
    [string]$OutCsv = ''
)

$ErrorActionPreference = 'Stop'

$doc = Get-Content -Path $PhasesJson -Raw | ConvertFrom-Json
$gpu = @(Import-Csv -Path $GpuCsv | ForEach-Object {
        [pscustomobject]@{
            EpochMs = [int64]$_.EpochMs
            Time    = $_.Time
            D3      = [double]$_.'3D'
            Copy    = [double]$_.Copy
            Max     = [double]$_.Max
        }
    } | Sort-Object EpochMs)

$frames = @(Get-Content -Path $FramesCsv | ForEach-Object {
        $p = $_ -split ','
        if ($p.Count -ge 2) {
            [pscustomobject]@{
                t = [int64]$p[0]
                f = [double]$p[1]
                m = if ($p.Count -ge 3) { [double]$p[2] } else { 0 }
            }
        }
    } | Sort-Object t)

if ($frames.Count -eq 0) { throw "no frame samples in $FramesCsv" }
if ($gpu.Count -eq 0) { throw "no GPU samples in $GpuCsv" }
if (-not $OutCsv) { $OutCsv = Join-Path (Split-Path -Parent $GpuCsv) 'per-second.csv' }

function Get-FramesAt([double]$t) {
    if ($t -le $frames[0].t) { return $frames[0].f }
    if ($t -ge $frames[$frames.Count - 1].t) { return $frames[$frames.Count - 1].f }
    for ($i = 1; $i -lt $frames.Count; $i++) {
        if ($frames[$i].t -ge $t) {
            $a = $frames[$i - 1]
            $b = $frames[$i]
            if ($b.t -eq $a.t) { return $b.f }
            return $a.f + ($b.f - $a.f) * (($t - $a.t) / ($b.t - $a.t))
        }
    }
    return $frames[$frames.Count - 1].f
}

function Get-MovesAt([double]$t) {
    if ($t -le $frames[0].t) { return $frames[0].m }
    if ($t -ge $frames[$frames.Count - 1].t) { return $frames[$frames.Count - 1].m }
    for ($i = 1; $i -lt $frames.Count; $i++) {
        if ($frames[$i].t -ge $t) {
            $a = $frames[$i - 1]
            $b = $frames[$i]
            if ($b.t -eq $a.t) { return $b.m }
            return $a.m + ($b.m - $a.m) * (($t - $a.t) / ($b.t - $a.t))
        }
    }
    return $frames[$frames.Count - 1].m
}

function Get-PhaseAt([int64]$t) {
    foreach ($ph in $doc.phases) {
        if ($t -ge $ph.startEpochMs -and $t -lt $ph.endEpochMs) { return $ph.name }
    }
    return 'outside'
}

$psRows = [System.Collections.Generic.List[object]]::new()
foreach ($s in $gpu) {
    $t1 = [double]$s.EpochMs
    $frames1 = Get-FramesAt $t1
    $frames0 = Get-FramesAt ($t1 - 1000)
    $framesInWindow = $frames1 - $frames0
    $moves1 = Get-MovesAt $t1
    $moves0 = Get-MovesAt ($t1 - 1000)
    $movesInWindow = $moves1 - $moves0
    $fps = $framesInWindow  # 1 s window
    $msPass = if ($fps -gt 0) { $s.D3 * 10.0 / $fps } else { 0 }
    $psRows.Add([pscustomobject]@{
            Time    = $s.Time
            EpochMs = $s.EpochMs
            Phase   = Get-PhaseAt $s.EpochMs
            '3D'    = $s.D3
            Copy    = $s.Copy
            Frames  = [math]::Round($framesInWindow, 0)
            Fps     = [math]::Round($fps, 1)
            Moves   = [math]::Round($movesInWindow, 0)
            MsPass  = [math]::Round($msPass, 3)
        }) | Out-Null
}
$psRows | Export-Csv -Path $OutCsv -Encoding utf8

$summary = foreach ($ph in $doc.phases) {
    # only samples whose whole 1 s window lies inside the phase, so boundary
    # seconds are not smeared across two phases
    $in = @($gpu | Where-Object {
            $_.EpochMs - 1000 -ge $ph.startEpochMs -and $_.EpochMs -le $ph.endEpochMs
        })
    $d3 = @($in | ForEach-Object { $_.D3 })
    $copy = @($in | ForEach-Object { $_.Copy })
    $st = $d3 | Measure-Object -Minimum -Maximum -Average
    $cp = $copy | Measure-Object -Average
    $framesPhase = (Get-FramesAt $ph.endEpochMs) - (Get-FramesAt $ph.startEpochMs)
    $movesPhase = (Get-MovesAt $ph.endEpochMs) - (Get-MovesAt $ph.startEpochMs)
    $fps = if ($ph.durationS -gt 0) { $framesPhase / $ph.durationS } else { 0 }
    $avgD3 = if ($st.Count -gt 0) { $st.Average } else { 0 }
    $msPass = if ($fps -gt 0) { $avgD3 * 10.0 / $fps } else { 0 }
    [pscustomobject]@{
        Phase    = $ph.name
        Duration = [double]$ph.durationS
        Samples  = $st.Count
        Min      = if ($st.Count) { [math]::Round($st.Minimum, 3) } else { 0 }
        Avg      = [math]::Round($avgD3, 3)
        Max      = if ($st.Count) { [math]::Round($st.Maximum, 3) } else { 0 }
        CopyAvg  = if ($cp.Count) { [math]::Round($cp.Average, 3) } else { 0 }
        Frames   = [math]::Round($framesPhase, 0)
        Fps      = [math]::Round($fps, 1)
        Moves    = if ($ph.durationS -gt 0) { [math]::Round($movesPhase / $ph.durationS, 0) } else { 0 }
        MsPass   = [math]::Round($msPass, 3)
        CpuPct   = [double]$ph.cpuPct
        Events   = [int64]$ph.events
        Repairs  = [int64]$ph.repairs
        HitFails = [int64]$ph.hitFailures
    }
}

Write-Output "## Qt/QML hover benchmark — anchor '$($doc.anchor)', hover '$($doc.hoverMotion)', pid $($doc.pid)"
Write-Output ""
Write-Output ("Window client {0}x{1} at {2},{3}; CPU cores {4}; anchor {5},{6} (client)" -f `
        $doc.clientWidth, $doc.clientHeight, $doc.clientOrigin.x, $doc.clientOrigin.y, `
        $doc.cpuCores, $doc.checks.anchorClient.x, $doc.checks.anchorClient.y)
$repairs = ($doc.phases | Measure-Object -Property repairs -Sum).Sum
$hitFails = ($doc.phases | Measure-Object -Property hitFailures -Sum).Sum
$fgPhaseStarts = ($doc.phases | Where-Object foreground).Count
Write-Output ("Foreground at phase start: {0}/{1} phases; pointer repairs {2}; hit-test failures {3}. Pointer parked off-window for idle/after." -f `
        $fgPhaseStarts, $doc.phases.Count, $repairs, $hitFails)
Write-Output ""
Write-Output '| phase | dur s | samples | 3D min % | 3D avg % | 3D max % | Copy avg % | frames | fps | moves/s | GPU ms/pass | CPU % | events | hit fail |'
Write-Output '|---|---|---|---|---|---|---|---|---|---|---|---|---|---|'
foreach ($r in $summary) {
    Write-Output ("| {0} | {1:N1} | {2} | {3:N3} | {4:N3} | {5:N3} | {6:N3} | {7:N0} | {8:N1} | {9:N0} | {10:N3} | {11:N3} | {12} | {13} |" -f `
            $r.Phase, $r.Duration, $r.Samples, $r.Min, $r.Avg, $r.Max, $r.CopyAvg, `
            $r.Frames, $r.Fps, $r.Moves, $r.MsPass, $r.CpuPct, $r.Events, $r.HitFails)
}
Write-Output ""
Write-Output 'Hottest seconds by 3D (whole run):'
Write-Output ""
Write-Output '| time | phase | 3D % | frames/s | moves/s | GPU ms/pass |'
Write-Output '|---|---|---|---|---|---|'
foreach ($r in ($psRows | Sort-Object '3D' -Descending | Select-Object -First 5)) {
    Write-Output ("| {0} | {1} | {2:N3} | {3:N0} | {4:N0} | {5:N3} |" -f $r.Time, $r.Phase, $r.'3D', $r.Frames, $r.Moves, $r.MsPass)
}

# Per-phase frame counts are the clearest retained-mode evidence: an idle
# retained UI should present almost no frames at all.
Write-Output ""
$idle = $summary | Where-Object Phase -eq 'idle'
if ($idle) {
    Write-Output ("Idle presented {0:N0} frames in {1:N1}s at {2:N1} fps, 3D was {3:N3}% avg / {4:N3}% max." -f `
            $idle.Frames, $idle.Duration, $idle.Fps, $idle.Avg, $idle.Max)
}
Write-Output "per-second table: $OutCsv"
