# Exact-instance GPU Engine sampler for one process.
#
# The broad '\GPU Engine(*)\Utilization Percentage' query can abort on this
# machine ("data in one of the performance counter samples is not valid")
# because stale engine instances exist for exited processes. This sampler
# enumerates the instance paths once, keeps only the target pid's
# "Utilization Percentage" counters, and then takes all samples from one PDH
# query (-MaxSamples), so the rate counters are never restarted mid-run.
#
# Usage:
#   pwsh -File gpu-sample.ps1 -ProcessId 1234 -Seconds 34 -Csv out.csv
param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [int]$Seconds = 34,
    [int]$Interval = 1,
    [Parameter(Mandatory = $true)][string]$Csv
)

$ErrorActionPreference = 'Stop'

$set = Get-Counter -ListSet 'GPU Engine' -ErrorAction Stop
$paths = @($set.PathsWithInstances | Where-Object {
        $_ -match "pid_${ProcessId}_" -and $_ -match 'Utilization Percentage'
    })
if ($paths.Count -eq 0) {
    throw "no GPU Engine utilisation counters for pid $ProcessId"
}
$n3dPaths = @($paths | Where-Object { $_ -match '_engtype_3D\)' }).Count
Write-Host "pid ${ProcessId}: $($paths.Count) utilisation counters ($n3dPaths 3D instances)"

$rows = [System.Collections.Generic.List[object]]::new()
$samples = @()
try {
    $samples = @(Get-Counter -Counter $paths -SampleInterval $Interval -MaxSamples $Seconds -ErrorAction Stop)
} catch {
    Write-Warning "counter query ended early: $_"
}

foreach ($s in $samples) {
    $byType = @{}
    $sum3d = 0.0
    $n3d = 0
    $max = 0.0
    foreach ($c in $s.CounterSamples) {
        if ($c.Status -ne 0) { continue }
        $v = [double]$c.CookedValue
        if ($v -lt 0 -or $v -gt 100) { continue }
        $type = (($c.Path -split '_engtype_')[-1] -split '\)')[0]
        $key = switch -Regex ($type) {
            '^3d$' { '3D' }
            '^copy$' { 'Copy' }
            '^videoencode$' { 'VideoEncode' }
            '^videodecode$' { 'VideoDecode' }
            default { $type }
        }
        if ($key -eq '3D') { $sum3d += $v; $n3d++ }
        if (-not $byType.ContainsKey($key) -or $v -gt $byType[$key]) { $byType[$key] = $v }
        if ($v -gt $max) { $max = $v }
    }
    $rows.Add([pscustomobject]@{
            EpochMs     = ([DateTimeOffset]$s.Timestamp).ToUnixTimeMilliseconds()
            Time        = ([DateTimeOffset]$s.Timestamp).ToString('HH:mm:ss.fff')
            PID         = $ProcessId
            '3D'        = [math]::Round([double]$byType['3D'], 3)
            '3Dsum'     = [math]::Round($sum3d, 3)
            '3Dn'       = $n3d
            Copy        = [math]::Round([double]$byType['Copy'], 3)
            VideoEncode = [math]::Round([double]$byType['VideoEncode'], 3)
            VideoDecode = [math]::Round([double]$byType['VideoDecode'], 3)
            Max         = [math]::Round($max, 3)
        }) | Out-Null
}

$rows | Export-Csv -Path $Csv -Encoding utf8
$m = $rows | Measure-Object -Property '3D' -Minimum -Maximum -Average
Write-Host ("3D over {0} samples: min={1:N2}% avg={2:N2}% max={3:N2}%" -f $m.Count, $m.Minimum, $m.Average, $m.Maximum)
Write-Host "CSV: $Csv"
