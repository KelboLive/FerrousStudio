<#
.SYNOPSIS
    Sample per-process, per-engine GPU utilisation alongside nvidia-smi and write a CSV.

.DESCRIPTION
    The Windows "GPU Engine" performance counters are what Task Manager's GPU column
    reads. On this machine they are demonstrably not calibrated:

      * a single process instance has been seen reading 164 % (impossible for a share);
      * the sum across all 3D instances read 4.1 % while nvidia-smi read 17-23 %.

    So neither the per-process value nor the sum is trustworthy on its own. This script
    records both, side by side, with nvidia-smi, so a session can be judged on the
    comparison rather than on one number.

    It is meant to be run while the app is doing the thing under investigation
    (e.g. one preview open), then again with the thing turned off, and the two CSVs
    compared.

.PARAMETER ProcessName
    Process name (without .exe) to highlight. Defaults to 'Ferrous Studio'. Pass '*' to
    record every GPU process.

.PARAMETER Seconds
    How long to sample. Default 30.

.PARAMETER OutCsv
    Where to write the samples. Defaults to tools\gpu-engine-<timestamp>.csv.

.PARAMETER Label
    Free-text label written into every row (e.g. 'preview-open'), so two runs can be
    told apart after the fact.

.EXAMPLE
    pwsh -File tools/gpu-engine-sample.ps1 -Label preview-open -Seconds 30

.EXAMPLE
    pwsh -File tools/gpu-engine-sample.ps1 -Label preview-hidden -Seconds 30
#>
[CmdletBinding()]
param(
    [string] $ProcessName = 'Ferrous Studio',
    [int]    $Seconds = 30,
    [string] $OutCsv,
    [string] $Label = ''
)

$ErrorActionPreference = 'Stop'

if (-not $OutCsv) {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $OutCsv = Join-Path $PSScriptRoot "gpu-engine-$stamp.csv"
}

function Get-TargetPids {
    param([string] $Name)
    if ($Name -eq '*') { return @() }
    @(Get-Process -ErrorAction SilentlyContinue |
        Where-Object { $_.ProcessName -eq $Name -or $_.ProcessName -like "$Name*" } |
        ForEach-Object { $_.Id })
}

$pids = Get-TargetPids -Name $ProcessName
if ($ProcessName -ne '*' -and $pids.Count -eq 0) {
    Write-Warning "no process matching '$ProcessName' is running — sampling every GPU process instead"
}

Write-Host ("sampling {0}s -> {1}" -f $Seconds, $OutCsv)
if ($Label) { Write-Host ("label: {0}" -f $Label) }

$rows = [System.Collections.Generic.List[object]]::new()
$smiOk = $null -ne (Get-Command nvidia-smi -ErrorAction SilentlyContinue)
$deadline = (Get-Date).AddSeconds($Seconds)
$sample = 0

while ((Get-Date) -lt $deadline) {
    $sample++
    $stamp = (Get-Date).ToString('o')

    $smi = $null
    if ($smiOk) {
        $raw = (& nvidia-smi --query-gpu=utilization.gpu,utilization.memory,power.draw --format=csv,noheader,nounits 2>$null) -join ''
        if ($raw -match '^\s*(\d+)\s*,\s*(\d+)\s*,\s*([\d.]+)') {
            $smi = [pscustomobject]@{ gpu = [int]$Matches[1]; mem = [int]$Matches[2]; watts = [double]$Matches[3] }
        }
    }

    $c = Get-Counter '\GPU Engine(*)\Utilization Percentage' -SampleInterval 1 -MaxSamples 1 -ErrorAction SilentlyContinue
    $instances = 0
    $sum3d = 0.0
    foreach ($s in $c.CounterSamples) {
        if ($s.InstanceName -notmatch 'engtype_([A-Za-z0-9]+)') { continue }
        $engine = $Matches[1]
        $pidValue = if ($s.InstanceName -match 'pid_(\d+)_') { [int]$Matches[1] } else { 0 }
        $value = [double]$s.CookedValue
        if ($engine -eq '3d') { $sum3d += $value }
        $instances++

        $procName = ''
        if ($pidValue -gt 0) {
            $procName = (Get-Process -Id $pidValue -ErrorAction SilentlyContinue).ProcessName
        }

        $rows.Add([pscustomobject]@{
            label        = $Label
            sample       = $sample
            timestamp    = $stamp
            pid          = $pidValue
            process      = $procName
            engine       = $engine
            util_percent = [math]::Round($value, 3)
            target       = ($pids -contains $pidValue)
            smi_gpu      = if ($smi) { $smi.gpu } else { $null }
            smi_mem      = if ($smi) { $smi.mem } else { $null }
            smi_watts    = if ($smi) { $smi.watts } else { $null }
        })
    }

    # One synthetic row per sample: the summed 3D instances vs nvidia-smi's whole-GPU figure.
    $rows.Add([pscustomobject]@{
        label        = $Label
        sample       = $sample
        timestamp    = $stamp
        pid          = -1
        process      = '(all processes)'
        engine       = '3d_sum'
        util_percent = [math]::Round($sum3d, 3)
        target       = $false
        smi_gpu      = if ($smi) { $smi.gpu } else { $null }
        smi_mem      = if ($smi) { $smi.mem } else { $null }
        smi_watts    = if ($smi) { $smi.watts } else { $null }
    })

    Write-Progress -Activity 'GPU engine sampling' -Status ("sample {0}/{1}  all-3D {2:N1}%  smi {3}%" -f $sample, $Seconds, $sum3d, $(if ($smi) { $smi.gpu } else { '?' })) `
        -PercentComplete ([math]::Min(100, 100 * $sample / [math]::Max(1, $Seconds)))
}

Write-Progress -Activity 'GPU engine sampling' -Completed

$rows | Export-Csv -Path $OutCsv -Encoding UTF8

Write-Host ''
Write-Host '--- per process, 3D engine (mean / max) ---'
$rows |
    Where-Object { $_.engine -eq '3d' -and $_.util_percent -gt 0 } |
    Group-Object pid, process |
    ForEach-Object {
        $vals = $_.Group.util_percent
        [pscustomobject]@{
            pid   = $_.Group[0].pid
            proc  = $_.Group[0].process
            mean  = [math]::Round(($vals | Measure-Object -Average).Average, 2)
            max   = [math]::Round(($vals | Measure-Object -Maximum).Maximum, 2)
            target = $_.Group[0].target
        }
    } | Sort-Object mean -Descending | Select-Object -First 12 |
    Format-Table -AutoSize | Out-String | Write-Host

$sumRows = $rows | Where-Object { $_.engine -eq '3d_sum' }
if ($sumRows) {
    $sumMean = ($sumRows.util_percent | Measure-Object -Average).Average
    $smiMean = ($sumRows | Where-Object { $null -ne $_.smi_gpu } | ForEach-Object { $_.smi_gpu } | Measure-Object -Average).Average
    Write-Host ("--- calibration ---")
    Write-Host ("  all-3D instances summed : {0:N2} %" -f $sumMean)
    Write-Host ("  nvidia-smi whole GPU    : {0:N2} %" -f $smiMean)
    if ($smiMean -gt 0) {
        Write-Host ("  ratio (OS / smi)        : {0:N2}x" -f ($sumMean / $smiMean))
    }
    $over100 = $rows | Where-Object { $_.engine -eq '3d' -and $_.util_percent -gt 100 }
    Write-Host ("  instances above 100 %   : {0}" -f @($over100).Count)
}

Write-Host ''
Write-Host ("wrote {0} rows to {1}" -f $rows.Count, $OutCsv)
