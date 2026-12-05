# probe-pid3d.ps1 — read one process's GPU time the way Task Manager does (busiest engine), and
# the engine's card-wide total, from the SAME counter interval. Read-only: samples the GPU Engine
# counter set, never touches the app, never launches anything.
#
# Why it exists: Task Manager's per-process GPU column is the busiest engine of that process,
# across GPUs (DirectX blog, "GPUs in the task manager", 2017-07-21). The GPU Engine counter set
# publishes one instance PER PROCESS PER ENGINE, so:
#   * per-pid value  = MAX over that pid's instances  (matches Task Manager)
#   * per-engine value = SUM over all pids on one (luid, phys, eng)  (matches the Performance tab)
#   * SUM over a pid's instances is NOT a GPU number (it adds engines, duplicate engine indices
#     and the software adapter) — this is the bug the old sampler had.
#
#   pwsh -File docs/wip/attribution/probe-pid3d.ps1                 # attach to ferrous_qt
#   pwsh -File docs/wip/attribution/probe-pid3d.ps1 -ProcessId 2324 -Seconds 10
#
# Output: per-instance %, the pid's busiest engine, that engine's card-wide total and who else
# is on it, plus a Running Time delta (ms of engine-busy per second) for the pid's 3D instance.

param(
    [int]$ProcessId = 0,
    [ValidateRange(2, 3600)][int]$Seconds = 10
)

$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

if ($ProcessId -eq 0) {
    $p = Get-Process ferrous_qt -ErrorAction SilentlyContinue | Sort-Object StartTime | Select-Object -Last 1
    if (-not $p) { throw 'ferrous_qt is not running; pass -ProcessId' }
    $ProcessId = $p.Id
}
$proc = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
$name = if ($proc) { $proc.ProcessName } else { 'exited' }

function Read-Instances([object[]]$samples) {
    foreach ($s in $samples) {
        if ($s.InstanceName -match '^pid_(\d+)_luid_(0x[0-9a-f]+)_(0x[0-9a-f]+)_phys_(\d+)_eng_(\d+)_engtype_(.+)$') {
            [pscustomobject]@{
                Pid  = [int]$Matches[1]
                Luid = $Matches[2] + ':' + $Matches[3]
                Phys = [int]$Matches[4]
                Eng  = [int]$Matches[5]
                Type = $Matches[6]
                Key  = $Matches[2] + ':' + $Matches[3] + '/phys' + $Matches[4] + '/eng' + $Matches[5]
                Pct  = [double]$s.CookedValue
            }
        }
    }
}

Write-Host ("pid {0} ({1}), {2} samples at 1 s" -f $ProcessId, $name, $Seconds)
Write-Host ''

$pidMaxSeen = 0.0
$verdicts = [System.Collections.Generic.List[string]]::new()

for ($i = 0; $i -lt $Seconds; $i++) {
    $sets = @(Get-Counter '\GPU Engine(*)\Utilization Percentage' -SampleInterval 1 -MaxSamples 2)
    $rows = @(Read-Instances $sets[-1].CounterSamples)

    $mine = @($rows | Where-Object { $_.Pid -eq $ProcessId })
    if ($mine.Count -eq 0) { Write-Host '  no GPU Engine instances (idle: the instance vanishes when nothing is submitted)'; continue }

    $best = $mine | Sort-Object Pct -Descending | Select-Object -First 1
    $best3d = $mine | Where-Object Type -eq '3d' | Sort-Object Pct -Descending | Select-Object -First 1
    $engineTotal = ($rows | Where-Object { $_.Key -eq $best.Key } | Measure-Object Pct -Sum).Sum
    $others = @($rows | Where-Object { $_.Key -eq $best.Key -and $_.Pid -ne $ProcessId } |
        Sort-Object Pct -Descending | Select-Object -First 4)

    $pidMaxSeen = [Math]::Max($pidMaxSeen, $best.Pct)

    Write-Host ("{0}  pid max {1,5:N1}% ({2} eng {3})   engine total {4,5:N1}%   pid 3D {5,5:N1}%   instances {6}" -f
        (Get-Date).ToString('HH:mm:ss'), $best.Pct, $best.Key, $best.Type, $engineTotal,
        $(if ($best3d) { $best3d.Pct } else { 0 }), $mine.Count)
    foreach ($o in $others) {
        $op = Get-Process -Id $o.Pid -ErrorAction SilentlyContinue
        Write-Host ("        also on that engine: {0,5:N1}%  pid {1} {2}" -f $o.Pct, $o.Pid, $(if ($op) { $op.ProcessName } else { 'gone' }))
    }

    if ($others.Count -gt 0 -and $best.Pct -lt 0.5 * $engineTotal) {
        $verdicts.Add('the engine is busy but this process is not the one holding it')
    }

    # The driver exposes some engines under more than one index (this box: videoencode on eng 6
    # and eng 7 both report the same value). Summing by engtype therefore double-counts.
    $dupes = $mine | Group-Object Type | Where-Object { $_.Count -gt 1 -and
        (($_.Group | Group-Object Pct).Count -eq 1) -and ($_.Group[0].Pct -gt 0) }
    foreach ($d in $dupes) {
        Write-Host ("        NOTE: {0} on {1} engine indices all report {2:N1}% - summing them inflates" -f $d.Name, $d.Count, $d.Group[0].Pct)
    }
}

# Interval-exact check on the 3D engine: ms of engine-busy per second of wall clock. A process
# BLOCKED on a keyed mutex / fence grows this by ~0 while it waits, whatever its last % said.
$rtPath = '\GPU Engine(*)\Running Time'
$names = @([System.Diagnostics.PerformanceCounterCategory]::new('GPU Engine').GetInstanceNames() |
    Where-Object { $_ -match "^pid_${ProcessId}_.*engtype_3D$" })
if ($names.Count -gt 0) {
    $want = $names[0]
    function Read-RunningTime([string]$instance) {
        $s = (Get-Counter $rtPath -ErrorAction Stop).CounterSamples |
            Where-Object { $_.InstanceName -eq $instance } | Select-Object -First 1
        if ($s) { [double]$s.CookedValue } else { $null }
    }
    $v0 = Read-RunningTime $want
    $t0 = Get-Date
    Start-Sleep -Seconds 3
    $v1 = Read-RunningTime $want
    $dt = ((Get-Date) - $t0).TotalSeconds
    if ($null -ne $v0 -and $null -ne $v1) {
        # Running Time is a raw 100 ns timer. On this driver the raw value is presented as an
        # unsigned 64-bit near 2^64, so only the difference is meaningful and it stays correct.
        $delta = $v1 - $v0
        $perSec = $delta / 1e7 / $dt          # 100 ns units -> seconds of busy per second
        if ([Math]::Abs($perSec) -le 1.2) {
            Write-Host ''
            Write-Host ("Running Time: {0:N0} x100ns over {1:N1} s = {2:N0} ms engine-busy per second ({3:N1}%)" -f
                $delta, $dt, ($perSec * 1000), ($perSec * 100))
            Write-Host '  (ground truth for this pid: busy time, not wall time spent waiting)'
        } else {
            Write-Host ("Running Time delta implausible ({0:N0}); instance created or reset in the window" -f $delta)
        }
    }
}

Write-Host ''
Write-Host ("pid max over the run: {0:N1}%  (Task Manager's GPU column for the same process)" -f $pidMaxSeen)
foreach ($v in ($verdicts | Select-Object -Unique)) { Write-Host ("  note: {0}" -f $v) }
