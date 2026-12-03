# One-command reproducible run: start the Qt spike, sample GPU per second,
# inject idle/hover/drag/after phases, stop the app, print the report.
#
# Usage:
#   pwsh -File run-bench.ps1 -Anchor controls
#   pwsh -File run-bench.ps1 -Anchor center
param(
    [ValidateSet('center', 'controls', 'sidebar', 'toolbar', 'mixer')][string]$Anchor = 'controls',
    [ValidateSet('jitter', 'sweep')][string]$HoverMotion = 'jitter',
    [string]$OutDir = '',
    [string]$Exe = (Join-Path $PSScriptRoot '..\build\ferrous_qt_spike.exe'),
    [int]$IdleSeconds = 8,
    [int]$HoverSeconds = 10,
    [int]$DragSeconds = 8,
    [int]$AfterSeconds = 6
)

$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $here "runs\$Anchor-$HoverMotion" }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$Exe = (Resolve-Path $Exe).Path

$totalSeconds = $IdleSeconds + $HoverSeconds + $DragSeconds + $AfterSeconds
$gpuSeconds = $totalSeconds + 2
$framesCsv = Join-Path $OutDir 'frames.csv'
$gpuCsv = Join-Path $OutDir 'gpu.csv'
$phasesJson = Join-Path $OutDir "phases-$Anchor.json"
$reportPath = Join-Path $OutDir 'report.md'

Get-Process ferrous_qt_spike -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Milliseconds 300

$env:FERROUS_BENCH_LOG = $framesCsv
$app = Start-Process -FilePath $Exe -PassThru -RedirectStandardError (Join-Path $OutDir 'stderr.txt')
Write-Host "app pid $($app.Id), exe $Exe"

try {
    $deadline = (Get-Date).AddSeconds(20)
    do {
        $app.Refresh()
        if ($app.MainWindowHandle -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 200
    } while ((Get-Date) -lt $deadline)
    if ($app.MainWindowHandle -eq [IntPtr]::Zero) { throw 'Qt app did not open a window' }

    # Let the first paint and any startup exposure finish.
    Start-Sleep -Milliseconds 1500

    $gpuOut = Join-Path $OutDir 'gpu-sampler.log'
    $samplerArgs = "-NoProfile -File `"$(Join-Path $here 'gpu-sample.ps1')`" -ProcessId $($app.Id) -Seconds $gpuSeconds -Csv `"$gpuCsv`""
    $sampler = Start-Process -FilePath (Get-Command pwsh).Source -PassThru -WindowStyle Hidden -RedirectStandardOutput $gpuOut `
        -ArgumentList $samplerArgs
    Start-Sleep -Milliseconds 800

    & (Join-Path $here 'hover-bench.ps1') -ProcessId $app.Id -Anchor $Anchor -HoverMotion $HoverMotion -OutDir $OutDir `
        -IdleSeconds $IdleSeconds -HoverSeconds $HoverSeconds -DragSeconds $DragSeconds -AfterSeconds $AfterSeconds

    $sampler | Wait-Process -Timeout ($gpuSeconds + 30)
} finally {
    Get-Process -Id $app.Id -ErrorAction SilentlyContinue | Stop-Process -Force
}

$stderr = Get-Content (Join-Path $OutDir 'stderr.txt') -ErrorAction SilentlyContinue
if ($stderr) {
    Write-Host '--- app stderr ---'
    $stderr
}

if (-not (Test-Path $gpuCsv)) { throw "GPU sampler produced no CSV; see $gpuOut" }

$lines = & (Join-Path $here 'report.ps1') -PhasesJson $phasesJson -GpuCsv $gpuCsv -FramesCsv $framesCsv `
    -OutCsv (Join-Path $OutDir 'per-second.csv')
$lines | Set-Content -Path $reportPath -Encoding utf8
$lines
Write-Host ""
Write-Host "artifacts: $OutDir"
