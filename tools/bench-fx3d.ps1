# The 3D-engine cost matrix behind docs/archive/PERF-3D-ENGINE.md.
#
# Dev-profile `render_bench`, short rows (5 s measured after a 4 s warm-up), **sequential**: one
# process at a time. A row is retried (up to 3 attempts) while its frame interval is unstable or the
# engine reports a GPU reset / CPU-compositor fallback, because a contaminated row is not a GPU row.
# Every row writes its JSON and its verdict next to the log.
#
# Knobs (bench-only, added by this round; defaults reproduce the audit's `filters` row):
#   FERROUS_BENCH_FILTER_CHAIN      pointwise steps in one chain  (1, 3, 6)
#   FERROUS_BENCH_FILTER_LAYERS     filtered layers               (1, 3, 6)
#   FERROUS_BENCH_FILTER_IDENTITY   the chain's untouched defaults (must cost 0 passes)
#   FERROUS_BENCH_FILTER_OFFSCREEN  the filtered layers off-canvas (must cost 0 passes)
#   FERROUS_BENCH_FILTER_UNDER      still filtered layers below the moving one (prefix bakes them)
#   FERROUS_BENCH_PREVIEW_WIDTH     compose size with no output   (1280 = 720p, 1920 = 1080p)
#   FERROUS_BENCH_TRANSITION_HOLD   luma row: configured, never played
#   FERROUS_NO_FILTER_FUSION        per-pass reference for the fusion claim

param(
    [string]$Out = "$PSScriptRoot\..\docs\wip\fx3d",
    [int]$Secs = 5,
    [int]$Warmup = 4,
    [int]$Tries = 3
)

$ErrorActionPreference = "Stop"
$bench = Join-Path $PSScriptRoot "..\target\debug\examples\render_bench.exe"
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$log = Join-Path $Out "runs.txt"
Set-Content -Path $log -Value "# 3D-engine matrix, dev profile, sequential, $([DateTime]::Now.ToString('u'))"

$knobs = @(
    "FERROUS_BENCH_FILTER_CHAIN", "FERROUS_BENCH_FILTER_LAYERS",
    "FERROUS_BENCH_FILTER_IDENTITY", "FERROUS_BENCH_FILTER_OFFSCREEN",
    "FERROUS_BENCH_FILTER_UNDER", "FERROUS_BENCH_PREVIEW_WIDTH",
    "FERROUS_BENCH_TRANSITION_HOLD", "FERROUS_NO_FILTER_FUSION"
)

function Row([string]$name, [string]$scene, [hashtable]$env) {
    foreach ($k in $knobs) { Remove-Item "Env:\$k" -ErrorAction SilentlyContinue }
    foreach ($k in $env.Keys) { Set-Item "Env:\$k" $env[$k] }
    $json = Join-Path $Out "$name.json"
    for ($try = 1; $try -le $Tries; $try++) {
        $out = & $bench $Secs gpu $scene --warmup $Warmup --json $json 2>&1
        $j = Get-Content $json -Raw | ConvertFrom-Json
        $sd = $j.frame.intervalMs.sd
        $clean = ($sd -lt 1.5) -and (-not $j.gpuCpuFallback) -and ($j.gpuResets -eq 0)
        if ($clean) { break }
        Write-Host ("    retry {0}: sd {1:N2} resets {2} cpuFallback {3}" -f $name, $sd, $j.gpuResets, $j.gpuCpuFallback)
    }
    $verdict = if ($clean) { "uncontended" } else { "CONTENDED" }
    Add-Content -Path $log -Value ""
    Add-Content -Path $log -Value "=== $name ($scene) [$verdict, try $try] $($env.Keys | Sort-Object | ForEach-Object { "$_=$($env[$_])" } | Join-String -Separator ' ')"
    $out | Where-Object { $_ -match "filters:|pipe/frame|frame interval|compose GPU|GPU:" } |
        ForEach-Object { Add-Content -Path $log -Value $_ }
    Write-Host ("=== {0,-18} {1,-8} cp={2:N2} fp={3:N2} draws={4:N2} cgpu={5:N3} sd={6:N2} {7}" -f `
            $name, $verdict, $j.pipe.passesPerFrame.compose, $j.pipe.passesPerFrame.filter,
        $j.pipe.layerDrawsPerFrame, $j.composeGpuMs.meanMs, $sd, $verdict)
}

# 1. Pass count vs the number of steps in ONE chain: pointwise steps fuse.
Row "a-chain1"       "filters" @{ FERROUS_BENCH_FILTER_CHAIN = 1 }
Row "b-chain3"       "filters" @{ FERROUS_BENCH_FILTER_CHAIN = 3 }
Row "c-chain6"       "filters" @{ FERROUS_BENCH_FILTER_CHAIN = 6 }
Row "d-chain6-nofuse" "filters" @{ FERROUS_BENCH_FILTER_CHAIN = 6; FERROUS_NO_FILTER_FUSION = 1 }

# 2. Pass count vs the number of filtered LAYERS, at preview size and at 1080p.
Row "e-layers1-720"  "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 1; FERROUS_BENCH_PREVIEW_WIDTH = 1280 }
Row "f-layers3-720"  "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 3; FERROUS_BENCH_PREVIEW_WIDTH = 1280 }
Row "g-layers6-720"  "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 6; FERROUS_BENCH_PREVIEW_WIDTH = 1280 }
Row "h-layers1-1080" "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 1; FERROUS_BENCH_PREVIEW_WIDTH = 1920 }
Row "i-layers3-1080" "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 3; FERROUS_BENCH_PREVIEW_WIDTH = 1920 }
Row "j-layers6-1080" "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 6; FERROUS_BENCH_PREVIEW_WIDTH = 1920 }

# 3. Work that cannot change a pixel: identity chain, off-canvas layers, still layers in the prefix.
Row "k-identity6"    "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 6; FERROUS_BENCH_FILTER_IDENTITY = 1 }
Row "l-offscreen6"   "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 6; FERROUS_BENCH_FILTER_OFFSCREEN = 1 }
Row "u-under6-720"   "filters" @{ FERROUS_BENCH_FILTER_LAYERS = 6; FERROUS_BENCH_FILTER_UNDER = 1 }

# 4. Transitions: playing vs configured-and-idle, against the no-transition baseline.
Row "m-light"        "light"   @{}
Row "n-luma-play"    "luma"    @{}
Row "o-luma-idle"    "luma"    @{ FERROUS_BENCH_TRANSITION_HOLD = 1 }

foreach ($k in $knobs) { Remove-Item "Env:\$k" -ErrorAction SilentlyContinue }
Write-Host "rows written to $Out"
