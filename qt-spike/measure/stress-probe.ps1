# Supplementary probe: with FERROUS_BENCH_STRESS=1 the app runs one tiny
# looping animation (an 8 px dot crossing the window). Every frame still costs
# a scene-graph pass, but almost nothing in the scene changes, so this isolates
# the fixed per-frame cost and shows how it scales with window area.
#
# Usage:
#   pwsh -File stress-probe.ps1 -Sizes 1440x860,1920x1140 -Seconds 9
param(
    [string[]]$Sizes = @('1440x860'),
    [int]$Seconds = 9,
    [string]$Exe = (Join-Path $PSScriptRoot '..\build\ferrous_qt_spike.exe'),
    [string]$OutDir = (Join-Path $PSScriptRoot 'runs')
)

$ErrorActionPreference = 'Stop'
# Allow both "a,b" (from pwsh -File) and separate arguments.
$Sizes = @($Sizes | ForEach-Object { $_ -split ',' } | Where-Object { $_ })
$Exe = (Resolve-Path $Exe).Path
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$results = foreach ($size in $Sizes) {
    Get-Process ferrous_qt_spike -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep -Milliseconds 400

    $env:FERROUS_BENCH_SIZE = $size
    $env:FERROUS_BENCH_STRESS = '1'
    $env:FERROUS_BENCH_LOG = Join-Path $OutDir "stress-$size-frames.csv"
    Remove-Item $env:FERROUS_BENCH_LOG -ErrorAction SilentlyContinue

    $app = Start-Process -FilePath $Exe -PassThru
    try {
        $deadline = (Get-Date).AddSeconds(15)
        do {
            $app.Refresh()
            if ($app.MainWindowHandle -ne [IntPtr]::Zero) { break }
            Start-Sleep -Milliseconds 200
        } while ((Get-Date) -lt $deadline)
        Start-Sleep -Milliseconds 1200

        $csv = Join-Path $OutDir "stress-$size-gpu.csv"
        & (Join-Path $PSScriptRoot 'gpu-sample.ps1') -ProcessId $app.Id -Seconds $Seconds -Csv $csv |
            Select-Object -First 2 | Out-Host

        $d3 = @(Import-Csv $csv | ForEach-Object { [double]$_.'3D' })
        $m = $d3 | Measure-Object -Minimum -Maximum -Average
        $frames = @(Get-Content $env:FERROUS_BENCH_LOG | ForEach-Object {
                $p = $_ -split ','
                [pscustomobject]@{ t = [int64]$p[0]; f = [int64]$p[1] }
            })
        $first = $frames[0]
        $last = $frames[$frames.Count - 1]
        $fps = if ($last.t -gt $first.t) { ($last.f - $first.f) / (($last.t - $first.t) / 1000.0) } else { 0 }

        $wh = $size -split 'x'
        $areaMPx = [math]::Round(([double]$wh[0] * [double]$wh[1]) / 1e6, 2)
        [pscustomobject]@{
            Size    = $size
            AreaMPx = $areaMPx
            Min     = [string]::Format('{0:N3}', $m.Minimum)
            Avg     = [string]::Format('{0:N3}', $m.Average)
            Max     = [string]::Format('{0:N3}', $m.Maximum)
            Fps     = [string]::Format('{0:N1}', $fps)
            MsPass  = if ($fps -gt 0) { [string]::Format('{0:N3}', $m.Average * 10.0 / $fps) } else { '0' }
        }
    } finally {
        Get-Process -Id $app.Id -ErrorAction SilentlyContinue | Stop-Process -Force
        Remove-Item Env:FERROUS_BENCH_STRESS -ErrorAction SilentlyContinue
        Remove-Item Env:FERROUS_BENCH_SIZE -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 500
    }
}

$results | Format-Table -AutoSize | Out-Host
$results | Export-Csv -Path (Join-Path $OutDir 'stress-summary.csv') -Encoding utf8
