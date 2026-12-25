# Pipeline budget gate for Ferrous Studio (D8 / P2-4).
#
# Runs the existing GPU render_bench for a scene list, parses the per-frame work
# times and PipelineCounters, and compares the result with a machine-specific
# baseline. It is a non-regression gate, not a benchmark browser: use
# tools/gpu-probe.ps1 for per-engine GPU utilisation and PIX for blit cost.
#
#   pwsh -File tools/pipeline-budget.ps1
#   pwsh -File tools/pipeline-budget.ps1 -Seconds 20 -Scenes light,heavy
#   pwsh -File tools/pipeline-budget.ps1 -Csv .\pipeline-rows.csv
#   pwsh -File tools/pipeline-budget.ps1 -Exe target\release\examples\render_bench.exe
#   pwsh -File tools/pipeline-budget.ps1 -DryRun -Scenes light
#   pwsh -File tools/pipeline-budget.ps1 -Update
#   pwsh -File tools/pipeline-budget.ps1 -Projectors
#   pwsh -File tools/pipeline-budget.ps1 -Projectors -Scenes light,projector1
#   pwsh -File tools/pipeline-budget.ps1 -Help
#
# Scenes: light, heavy, 4k, static, filters, encode (render_bench's full set),
# plus the projector rows added by -Projectors:
#   projector-idle  projector set configured, no consumer holding it (must equal
#                   light: no compose, no copies, no read-backs)
#   projector1      1 projector on a scene distinct from the program
#   projector2      2 such projectors (only 1 is expressible before the
#                   scene:{name} target lands; reported as modeled/unavailable)
#   projector3      3 such projectors
#   multiview       the grid compose (unavailable in this build)
#
# -Projectors runs the projector rows *and* the six existing scenes (the
# regression check) unless -Scenes names an explicit list. projector rows are
# feature measurements, not baseline rows: they are never written by -Update and
# are gated only by the flat projector-idle-vs-light rule.
#
# A baseline scene may be marked "pending": true while it has no measured row.
# The gate refuses to compare a requested scene that is pending or absent and
# prints the exact -Update command needed to record it. A baseline also records
# the scene list it measured; comparing an unrecorded scene is refused, while a
# deliberate subset (-Scenes light) is still allowed.
#
# Accepted trades ("this increase was proven and taken"). A baseline may carry an
# `accepted` array; each entry is
#
#   { "scene": "heavy", "metric": "nv12PassesPerFrame", "max": 2,
#     "reason": "L3: scaled JPEG Link is converted on the GPU instead of a BGRA read-back",
#     "doc": "docs/GPU-BUDGET.md#2" }
#
# and it turns ONE currently-failing gated check of that scene into `accepted`
# (exit 0) -- never disables the check:
#   * scene and metric must match exactly (metric is one of the gated camelCase
#     keys listed in $AcceptedMetrics below); a typo is a configuration error,
#     not a silently ignored entry;
#   * `reason` must be non-empty;
#   * `doc` must point at a file under docs/ that exists AND contains the exact
#     marker "pipeline-budget:accepts <scene>/<metric>", so the document the entry
#     cites really states this trade;
#   * `max` caps the measured value: above it the check is still a regression;
#   * a check with no accepted entry still fails as before, and two entries for
#     the same scene+metric are a configuration error.
#
# Exit codes:
#   0  clean (or baseline updated, or -DryRun/-Help succeeded, or only accepted
#      trades failed)
#   2  at least one unaccepted regression against the baseline
#   1  tool/configuration error (bench failed, baseline missing/corrupt/pending,
#      scene list mismatch, wrong GPU, invalid accepted entry)
#
# The baseline is machine-specific. Regenerate it with -Update when the GPU,
# driver, OS/power profile, bench duration or render_bench scene definitions
# change -- not to make a regression disappear. See docs/PIPELINE-BUDGET.md.

[CmdletBinding()]
param(
    # Seconds of measured rendering per scene (the bench also spends ~5 s on startup/warm-up).
    [ValidateRange(1, 600)]
    [int]$Seconds = 10,

    # Scenes understood by crates/ferrous-engine/examples/render_bench.rs.
    # The default is the full scene set: the three original scenes plus the
    # static/B4+B3, filters and in-process NVENC coverage scenes.
    # The list is validated after the param block, not with [ValidateSet]: with
    # `pwsh -File` a `-Scenes light,heavy` list arrives as one literal token and
    # ValidateSet would reject it before anything can split it.
    [string[]]$Scenes = @('light', 'heavy', '4k', 'static', 'filters', 'encode'),

    # Repeat each scene this many times and keep the median run by work mean.
    # A transient desktop hiccup then cannot fail the gate; a real regression raises every run.
    [ValidateRange(1, 5)]
    [int]$Runs = 3,

    # Baseline document. Defaults to the file next to this script.
    [string]$BaselinePath = (Join-Path $PSScriptRoot 'pipeline-budget-baseline.json'),

    # Allow mean render work to rise by this fraction (0.20 = +20 %). Run-to-run
    # noise on a desktop is easily 10 %; the pass/copy/readback checks are the strict gate.
    [ValidateRange(0.0, 10.0)]
    [double]$WorkTolerance = 0.20,

    # Allow the compose GPU timestamp to rise by this many milliseconds.
    [ValidateRange(0.0, 1000.0)]
    [double]$ComposeToleranceMs = 0.5,

    # Allow this many extra copies/readbacks/blits per frame. 0 means any increase fails.
    [ValidateRange(0.0, 1000.0)]
    [double]$CopyTolerance = 0.0,

    # Allow this many extra passes per frame. 0 means any new pass fails.
    [ValidateRange(0.0, 1000.0)]
    [double]$PassTolerance = 0.0,

    # Allow the damaged-tile percentage to rise by this many percentage points.
    [ValidateRange(0.0, 100.0)]
    [double]$DamageTolerancePct = 5.0,

    # Allow a scene's VRAM gauge to rise by this fraction of its baseline before the scene fails
    # (AUDIT-VRAM 6.3: the gauge is arithmetic over the allocations a frame makes, so a same-build run
    # is identical to the byte; +10 % still catches one 1080p canvas on every scene). An absolute
    # floor of $VramGateFloorMB also applies, so a 0-baseline scene does not fail on a few KB.
    [ValidateRange(0.0, 10.0)]
    [double]$VramTolerance = 0.10,

    # Write the parsed per-scene rows to this CSV (raw counters, not the bench log).
    [string]$Csv = '',

    # Stop a hung bench. Includes compilation, so keep it generous on a cold target dir.
    [ValidateRange(30, 3600)]
    [int]$TimeoutSeconds = 600,

    # Bench process priority. High reduces scheduler noise from other desktop work;
    # the baseline records the value so runs with different priorities are not mixed.
    [ValidateSet('Normal', 'AboveNormal', 'High')]
    [string]$PriorityClass = 'High',

    # Retry a crashed/transient run this many times. Timeouts are not retried.
    [ValidateRange(0, 3)]
    [int]$Retries = 1,

    # If the host is busier than this (percent CPU), the work/compose timing checks
    # are reported n/a for that run. The pass/copy/readback checks still run.
    [ValidateRange(1, 100)]
    [int]$MaxCpuLoad = 25,

    # Optional prebuilt render_bench executable. The default runs it through `cargo run`;
    # pass this when the workspace is mid-build, or to measure one already-built binary.
    [string]$Exe = '',

    # Re-measure and replace the baseline instead of comparing.
    [switch]$Update,

    # Also run the projector feature rows and gate projector-idle against light.
    # Without -Scenes this adds the projector rows to the six-scene regression run.
    [switch]$Projectors,

    # Compare even if the baseline names another GPU/driver (rough check only).
    [switch]$SkipHardwareCheck,

    # Validate the configuration and baseline, and print the bench commands that
    # would run, then exit 0 without starting the GPU bench. With -Update, report
    # what would be rewritten without touching the baseline file.
    [switch]$DryRun,

    # Print usage and exit 0.
    [Alias('h')]
    [switch]$Help
)

$ErrorActionPreference = 'Stop'

# `pwsh -File tools/pipeline-budget.ps1 -Scenes light,heavy` passes the whole list as one
# token, so split it before validating (see the [string[]]$Scenes comment above).
$ProjectorKnownScenes = @('projector-idle', 'projector1', 'projector2', 'projector3', 'multiview')
$KnownScenes = @('light', 'heavy', '4k', 'static', 'filters', 'encode') + $ProjectorKnownScenes
$ScenesExplicit = $PSBoundParameters.ContainsKey('Scenes')
$Scenes = @($Scenes |
    ForEach-Object { "$_" -split ',' } |
    ForEach-Object { $_.Trim() } |
    Where-Object { $_ })
$UnknownScenes = @($Scenes | Where-Object { $_ -notin $KnownScenes })
if ($UnknownScenes.Count -gt 0) {
    throw ("Unknown scene(s): " + ($UnknownScenes -join ', ') +
        ". Known scenes: " + ($KnownScenes -join ', ') + '.')
}
if ($Projectors -and -not $ScenesExplicit) {
    $Scenes = @($Scenes) + $ProjectorKnownScenes
}
$ProjectorRequested = @($Scenes | Where-Object { $_ -in $ProjectorKnownScenes })
if ($ProjectorRequested.Count -gt 0 -and -not $Projectors) {
    throw ("projector row(s) " + ($ProjectorRequested -join ', ') +
        " need -Projectors: they model a projector consumer and report availability separately from the six-scene gate.")
}
if ($Update -and $ProjectorRequested.Count -gt 0) {
    throw ('projector rows are feature measurements, not non-regression baseline rows; run -Projectors without -Update.')
}
if (($ProjectorRequested -contains 'projector-idle') -and ($Scenes -notcontains 'light')) {
    $Scenes = @('light') + $Scenes
    Write-Host "  note: adding light to the run; projector-idle is gated against it." -ForegroundColor Yellow
}
$Scenes = @($Scenes | Select-Object -Unique)
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv
[Threading.Thread]::CurrentThread.CurrentUICulture = $inv
# UTF-8 output: the accepted-trade label carries a section sign ("GPU-BUDGET §2"),
# which a CP437/CP850 console would otherwise write as 0x15 into a redirected
# artefact (evidence.ps1 captures this script's stdout).
try { [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false) } catch { }
$RepoRoot = Split-Path -Parent $PSScriptRoot

function Format-Metric([double]$Value, [string]$Format = '0.00') {
    return $Value.ToString($Format, $inv)
}

function To-Double([string]$Text) {
    return [double]::Parse($Text, [Globalization.NumberStyles]::Float, $inv)
}

function Round-Metric([double]$Value, [int]$Digits) {
    return [Math]::Round($Value, $Digits, [MidpointRounding]::AwayFromZero)
}

function Get-FirstMetric([string]$Text, [string]$Pattern, [string]$Label) {
    $m = [regex]::Match($Text, $Pattern)
    if (-not $m.Success) {
        throw "could not parse $Label from render_bench output"
    }
    return (To-Double $m.Groups[1].Value)
}

function Format-Delta([double]$Value, [string]$Suffix, [string]$Format = '0.###') {
    if ($Value -eq 0.0) { return 'no increase' }
    return '+' + (Format-Metric $Value $Format) + $Suffix
}

function Get-PlannedBenchCommand([string]$Scene, [int]$Seconds, [string]$BenchExe) {
    if ($BenchExe) { return ('"' + $BenchExe + '" ' + $Seconds + ' gpu ' + $Scene) }
    return "cargo run --quiet --release -p ferrous-engine --example render_bench -- $Seconds gpu $Scene"
}

# The exact command that records a baseline covering these scenes. Includes the
# non-default measurement flags of the current invocation so the regenerated
# baseline is comparable with the run that failed the coverage check.
function Get-UpdateCommand {
    param(
        [string[]]$SceneNames,
        [string]$BaselineFull,
        [int]$Seconds,
        [int]$Runs,
        [string]$PriorityClass,
        [string]$BenchExe
    )

    $parts = @('pwsh -NoProfile -File', 'tools\pipeline-budget.ps1', '-Update',
        '-Scenes', ($SceneNames -join ','))
    $defaultBaseline = Join-Path $PSScriptRoot 'pipeline-budget-baseline.json'
    if ([IO.Path]::GetFullPath($BaselineFull) -ne [IO.Path]::GetFullPath($defaultBaseline)) {
        $parts += @('-BaselinePath', ('"' + $BaselineFull + '"'))
    }
    if ($Seconds -ne 10) { $parts += @('-Seconds', "$Seconds") }
    if ($Runs -ne 3) { $parts += @('-Runs', "$Runs") }
    if ($PriorityClass -ne 'High') { $parts += @('-PriorityClass', $PriorityClass) }
    if ($BenchExe) { $parts += @('-Exe', ('"' + $BenchExe + '"')) }
    return ($parts -join ' ')
}

function Get-CpuLoadPercent {
    $max = $null
    for ($i = 0; $i -lt 2; $i++) {
        try {
            $sample = Get-CimInstance Win32_PerfFormattedData_PerfOS_Processor -ErrorAction Stop |
                Where-Object { $_.Name -eq '_Total' } | Select-Object -First 1
            if ($sample -and $null -ne $sample.PercentProcessorTime) {
                $value = [double]$sample.PercentProcessorTime
                if ($null -eq $max -or $value -gt $max) { $max = $value }
            }
        } catch { }
        if ($i -eq 0) { Start-Sleep -Milliseconds 250 }
    }
    return $max
}

function Get-HostInfo {
    $os = $null
    $cpu = $null
    $cs = $null
    try { $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop } catch { }
    try { $cpu = Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1 } catch { }
    try { $cs = Get-CimInstance Win32_ComputerSystem -ErrorAction Stop } catch { }

    $osText = [Environment]::OSVersion.VersionString
    if ($os) {
        $osText = ("{0} {1} (build {2})" -f $os.Caption, $os.Version, $os.BuildNumber).Trim()
    }
    $memoryGB = $null
    if ($cs -and $cs.TotalPhysicalMemory) {
        $memoryGB = [Math]::Round([double]$cs.TotalPhysicalMemory / 1GB, 1)
    }

    return [pscustomobject]@{
        Machine  = if ($env:COMPUTERNAME) { $env:COMPUTERNAME } else { 'unknown' }
        Os       = $osText
        Cpu      = if ($cpu) { $cpu.Name.Trim() } else { 'unknown' }
        MemoryGB = $memoryGB
    }
}

function Get-GpuAdapters {
    try {
        return @(Get-CimInstance Win32_VideoController -ErrorAction Stop |
            Where-Object { $_.Name })
    } catch {
        return @()
    }
}

function Get-PrimaryGpu($Adapters) {
    $virtual = 'Microsoft Basic|Remote|Parsec|Virtual|Meta|Oculus|Idd'
    $physical = @($Adapters | Where-Object { $_.Name -notmatch $virtual })
    if ($physical.Count -eq 0) { $physical = @($Adapters) }
    return ($physical | Select-Object -First 1)
}

function Format-DriverDate($Value) {
    if ($null -eq $Value) { return 'unknown' }
    if ($Value -is [datetime]) { return $Value.ToString('yyyy-MM-dd', $inv) }
    try { return ([datetime]$Value).ToString('yyyy-MM-dd', $inv) } catch { return 'unknown' }
}

function ConvertFrom-BenchOutput {
    param(
        [string[]]$Lines,
        [string]$Scene,
        [int]$Seconds
    )

    $header = @($Lines | Where-Object { $_ -match '^\s*GPU\s+\S+\s+\|' }) | Select-Object -First 1
    if (-not $header) {
        $tail = ($Lines | Select-Object -Last 25) -join "`n"
        throw "render_bench $Scene produced no result line`n$tail"
    }

    $m = [regex]::Match($header, 'work mean\s+([0-9.]+)\s+p95\s+([0-9.]+)\s+p99\s+([0-9.]+)\s+max\s+([0-9.]+)')
    if (-not $m.Success) { throw "render_bench ${Scene}: could not parse work mean/p95/p99/max" }
    $workMean = To-Double $m.Groups[1].Value
    $workP95 = To-Double $m.Groups[2].Value
    $workP99 = To-Double $m.Groups[3].Value
    $workMax = To-Double $m.Groups[4].Value

    $frameInterval = Get-FirstMetric $header 'frame interval\s+([0-9.]+)\s+ms' 'frame interval'
    $lagged = Get-FirstMetric $header 'lagged\s+(\d+)' 'lagged frames'

    $renderer = 'unknown'
    $backend = 'unknown'
    $rm = [regex]::Match($header, '^GPU\s+\S+\s+\|\s+GPU:\s+(.+?)\s+\|\s+frame interval')
    if ($rm.Success) {
        $renderer = $rm.Groups[1].Value.Trim()
        $bm = [regex]::Match($renderer, '\(([^()]+)\)\s*$')
        if ($bm.Success) { $backend = $bm.Groups[1].Value.Trim() }
    }

    $gpuLine = @($Lines | Where-Object { $_ -match 'compose GPU' }) | Select-Object -First 1
    if (-not $gpuLine) { throw "render_bench ${Scene}: no compose GPU timestamp (was the GPU renderer selected?)" }
    $m = [regex]::Match($gpuLine, 'compose GPU\s+mean\s+([0-9.]+)\s+ms\s+p95\s+([0-9.]+)\s+max\s+([0-9.]+)')
    if (-not $m.Success) { throw "render_bench ${Scene}: could not parse compose GPU time" }
    $composeMean = To-Double $m.Groups[1].Value
    $composeP95 = To-Double $m.Groups[2].Value
    $composeMax = To-Double $m.Groups[3].Value

    $pipeLine = @($Lines | Where-Object { $_ -match 'pipe/frame:' }) | Select-Object -First 1
    if (-not $pipeLine) { throw "render_bench ${Scene}: no pipe/frame line" }
    if ($pipeLine -match 'counters unavailable') {
        throw "render_bench ${Scene}: PipelineCounters were unavailable (render thread not sampling)"
    }

    $composePasses = Get-FirstMetric $pipeLine 'compose passes\s+([0-9.]+)' 'compose passes'
    $layerDraws = Get-FirstMetric $pipeLine 'layer draws\s+([0-9.]+)' 'layer draws'
    $filterPasses = Get-FirstMetric $pipeLine 'filter passes\s+([0-9.]+)' 'filter passes'
    $nv12Passes = Get-FirstMetric $pipeLine 'nv12 passes\s+([0-9.]+)' 'nv12 passes'
    $sourceNv12Passes = Get-FirstMetric $pipeLine 'source nv12\s+([0-9.]+)' 'source nv12 passes'
    $canvasCopies = Get-FirstMetric $pipeLine 'canvas copies\s+([0-9.]+)' 'canvas copies'
    # Encoder slot copies are the encode scene's defining work. Optional so an
    # older prebuilt render_bench that does not print the slot line still parses;
    # the comparison reports n/a for the slot check in that case.
    $slotCopies = $null
    $slotMatch = [regex]::Match($pipeLine, 'slot copies\s+([0-9.]+)')
    if ($slotMatch.Success) { $slotCopies = To-Double $slotMatch.Groups[1].Value }
    $repeatCopies = Get-FirstMetric $pipeLine 'repeat copies\s+([0-9.]+)' 'repeat copies'
    $readbacks = Get-FirstMetric $pipeLine 'readbacks\s+([0-9.]+)' 'readbacks'
    $vpBlits = Get-FirstMetric $pipeLine 'vp blits\s+([0-9.]+)' 'video processor blits'
    $encodeSubmits = Get-FirstMetric $pipeLine 'encode submits\s+([0-9.]+)' 'encode submits'
    $frameRepeats = Get-FirstMetric $pipeLine '\brepeats\s+([0-9.]+)' 'frame repeats'
    $idleHolds = Get-FirstMetric $pipeLine '\bidle\s+([0-9.]+)' 'idle holds'
    $skippedFrames = Get-FirstMetric $pipeLine '\bskipped\s+([0-9.]+)' 'skipped frames'
    $prefixHits = Get-FirstMetric $pipeLine 'prefix hits\s+([0-9.]+)' 'prefix hits'
    $prefixLayers = Get-FirstMetric $pipeLine '\((\d+) layers\)' 'prefix layers'
    $prefixMisses = Get-FirstMetric $pipeLine '\bmisses\s+([0-9.]+)' 'prefix misses'
    $prefixBuilds = Get-FirstMetric $pipeLine '\bbuilds\s+([0-9.]+)' 'prefix builds'

    $dm = [regex]::Match($pipeLine, 'damage\s+([0-9.]+) tiles/frame over\s+(\d+) frames \(([0-9.]+)% of (\d+) tiles\)')
    if (-not $dm.Success) { throw "render_bench ${Scene}: could not parse damage tile counters" }
    $damageTiles = To-Double $dm.Groups[1].Value
    $damageTileFrames = [int]$dm.Groups[2].Value
    $damagePercent = To-Double $dm.Groups[3].Value
    $damageCanvasTiles = [int]$dm.Groups[4].Value
    $damageFallbacks = Get-FirstMetric $pipeLine 'fallbacks\s+([0-9.]+)' 'damage fallbacks'

    $m = [regex]::Match($pipeLine, 'sessions\s+(\d+), vram\s+([0-9.]+) MB \(encoder ([0-9.]+) / nv12 ([0-9.]+) / spare ([0-9.]+)\)')
    if (-not $m.Success) { throw "render_bench ${Scene}: could not parse sessions/VRAM counters" }
    $encoderSessions = [int]$m.Groups[1].Value
    $vramMB = To-Double $m.Groups[2].Value
    $vramEncoderMB = To-Double $m.Groups[3].Value
    $vramNv12MB = To-Double $m.Groups[4].Value
    $vramSpareMB = To-Double $m.Groups[5].Value

    # Projector rows print one extra line. The fields are null for the six existing scenes.
    $projectorRequested = $null
    $projectorModeled = $null
    $projectorUnavailable = $null
    $projectorIdle = $null
    $projectorHeld = $null
    $projectorPrewarm = $null
    $projectorRingMB = $null
    $projectorComposeMeanMs = $null
    $projectorLine = @($Lines | Where-Object { $_ -match 'projectors: requested=' }) | Select-Object -First 1
    if ($projectorLine) {
        $m = [regex]::Match($projectorLine,
            'requested=(\d+)\s+modeled=(\d+)\s+unavailable=(\d+)\s+idle=(true|false)\s+held=(true|false)\s+prewarm=(true|false)')
        if (-not $m.Success) { throw "render_bench ${Scene}: could not parse the projectors line" }
        $projectorRequested = [int]$m.Groups[1].Value
        $projectorModeled = [int]$m.Groups[2].Value
        $projectorUnavailable = [int]$m.Groups[3].Value
        $projectorIdle = ($m.Groups[4].Value -eq 'true')
        $projectorHeld = ($m.Groups[5].Value -eq 'true')
        $projectorPrewarm = ($m.Groups[6].Value -eq 'true')
        $ring = [regex]::Match($projectorLine, 'ring vram\s+([0-9.]+)\s+MB')
        if ($ring.Success) { $projectorRingMB = To-Double $ring.Groups[1].Value }
        $side = [regex]::Match($projectorLine,
            'preview compose GPU\s+mean\s+([0-9.]+)\s+p95\s+([0-9.]+)\s+max\s+([0-9.]+)\s+ms')
        if ($side.Success) { $projectorComposeMeanMs = To-Double $side.Groups[1].Value }
    }

    return [pscustomobject]@{
        Scene                       = $Scene
        Run                         = 1
        DurationSeconds             = $Seconds
        RuntimeSeconds              = 0.0
        SystemCpuLoadPercent        = $null
        Renderer                    = $renderer
        Backend                     = $backend
        FrameIntervalMs             = $frameInterval
        LaggedFrames                = [int]$lagged
        WorkMeanMs                  = $workMean
        WorkP95Ms                   = $workP95
        WorkP99Ms                   = $workP99
        WorkMaxMs                   = $workMax
        ComposeGpuMeanMs            = $composeMean
        ComposeGpuP95Ms             = $composeP95
        ComposeGpuMaxMs             = $composeMax
        ComposePassesPerFrame       = $composePasses
        FilterPassesPerFrame        = $filterPasses
        Nv12PassesPerFrame          = $nv12Passes
        SourceNv12PassesPerFrame    = $sourceNv12Passes
        TotalPassesPerFrame         = $composePasses + $filterPasses + $nv12Passes + $sourceNv12Passes
        LayerDrawsPerFrame          = $layerDraws
        CanvasCopiesPerFrame        = $canvasCopies
        EncoderSlotCopiesPerFrame   = $slotCopies
        RepeatCopiesPerFrame        = $repeatCopies
        ReadbacksPerFrame           = $readbacks
        VpBlitsPerFrame             = $vpBlits
        EncodeSubmitsPerFrame       = $encodeSubmits
        FrameRepeatsPerFrame        = $frameRepeats
        IdleHoldsPerFrame           = $idleHolds
        SkippedFramesPerFrame       = $skippedFrames
        PrefixHitsPerFrame          = $prefixHits
        PrefixLayers                = [int]$prefixLayers
        PrefixMissesPerFrame        = $prefixMisses
        PrefixBuildsPerFrame        = $prefixBuilds
        DamageTilesPerFrame         = $damageTiles
        DamageTileFrames            = $damageTileFrames
        DamageTilesPercent          = $damagePercent
        DamageCanvasTiles           = $damageCanvasTiles
        DamageFullFallbacksPerFrame = $damageFallbacks
        EncoderSessions             = $encoderSessions
        VramMB                      = $vramMB
        VramEncoderMB               = $vramEncoderMB
        VramNv12MB                  = $vramNv12MB
        VramSpareMB                 = $vramSpareMB
        ProjectorRequested          = $projectorRequested
        ProjectorModeled            = $projectorModeled
        ProjectorUnavailable        = $projectorUnavailable
        ProjectorIdle               = $projectorIdle
        ProjectorHeld               = $projectorHeld
        ProjectorPrewarm            = $projectorPrewarm
        ProjectorRingMB             = $projectorRingMB
        ProjectorComposeMeanMs      = $projectorComposeMeanMs
    }
}

function Invoke-RenderBench {
    param(
        [string]$Scene,
        [int]$Seconds,
        [int]$TimeoutSeconds,
        [string]$BenchExe = '',
        [int]$Run = 1,
        [int]$Runs = 1,
        [string]$PriorityClass = 'High'
    )

    $outFile = Join-Path $env:TEMP ("ferrous-bench-" + [guid]::NewGuid().ToString('N') + '.out')
    $errFile = Join-Path $env:TEMP ("ferrous-bench-" + [guid]::NewGuid().ToString('N') + '.err')
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $runText = if ($Runs -gt 1) { " {0}/{1}" -f $Run, $Runs } else { '' }
    Write-Host ("  running {0}{2} for {1} s ..." -f $Scene, $Seconds, $runText)
    $loadBefore = Get-CpuLoadPercent

    try {
        if ($BenchExe) {
            $file = $BenchExe
            $args = @("$Seconds", 'gpu', $Scene)
        } else {
            $file = $CargoExe
            $args = @(
                'run', '--quiet', '--release',
                '-p', 'ferrous-engine',
                '--example', 'render_bench',
                '--', "$Seconds", 'gpu', $Scene
            )
        }
        $proc = Start-Process -FilePath $file -ArgumentList $args -WorkingDirectory $RepoRoot `
            -NoNewWindow -PassThru -RedirectStandardOutput $outFile -RedirectStandardError $errFile
        try { $proc.PriorityClass = $PriorityClass } catch { }
        $exited = $proc.WaitForExit($TimeoutSeconds * 1000)
        if (-not $exited) {
            try { $proc.Kill($true) } catch { try { $proc.Kill() } catch { } }
            throw "render_bench $Scene timed out after $TimeoutSeconds s"
        }
        $proc.WaitForExit()
        $code = $proc.ExitCode
        $loadAfter = Get-CpuLoadPercent

        $lines = @()
        if (Test-Path -LiteralPath $outFile) { $lines += @(Get-Content -LiteralPath $outFile) }
        if (Test-Path -LiteralPath $errFile) { $lines += @(Get-Content -LiteralPath $errFile) }

        if ($code -ne 0) {
            $tail = ($lines | Select-Object -Last 30) -join "`n"
            throw "render_bench $Scene exited $code`n$tail"
        }

        $row = ConvertFrom-BenchOutput -Lines $lines -Scene $Scene -Seconds $Seconds
        $sw.Stop()
        $row.Run = $Run
        $row.RuntimeSeconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
        $row.SystemCpuLoadPercent = if ($null -eq $loadBefore) {
            $loadAfter
        } elseif ($null -eq $loadAfter) {
            $loadBefore
        } else {
            [Math]::Max($loadBefore, $loadAfter)
        }
        Write-Host ("  {0} done in {1:N1} s" -f $Scene, $sw.Elapsed.TotalSeconds)
        return $row
    } finally {
        Remove-Item -LiteralPath $outFile, $errFile -ErrorAction SilentlyContinue
    }
}

# The gated metrics an accepted entry may name: the camelCase key (what the
# baseline's `accepted` list uses) -> the check name the gate prints. Only
# gated checks are listed; accepting an info/n\/a check would do nothing.
$AcceptedMetrics = [ordered]@{
    workMeanMs                = 'work mean (ms)'
    composeGpuMeanMs          = 'compose GPU mean (ms)'
    composePassesPerFrame     = 'compose passes/frame'
    filterPassesPerFrame      = 'filter passes/frame'
    nv12PassesPerFrame        = 'NV12 passes/frame'
    sourceNv12PassesPerFrame  = 'source NV12 passes/frame'
    canvasCopiesPerFrame      = 'canvas copies/frame'
    encoderSlotCopiesPerFrame = 'encoder slot copies/frame'
    repeatCopiesPerFrame      = 'repeat copies/frame'
    readbacksPerFrame         = 'readbacks/frame'
    vpBlitsPerFrame           = 'VP blits/frame'
    damageTilesPercent        = 'damage tiles %'
    encoderSessions           = 'encoder sessions'
    encodeSubmitsPerFrame     = 'encode submits/frame'
    # VRAM is gated per scene (AUDIT-VRAM 6.3), so a documented VRAM trade is recorded exactly like
    # the L3 NV12 trade: `{scene, metric: "vramMB", max, reason, doc}` with the marker
    # `pipeline-budget:accepts <scene>/vramMB` in the doc it cites. No separate field is needed.
    vramMB                    = 'VRAM (MB)'
}

# The VRAM check's absolute floor on top of -VramTolerance: fail when a scene's gauge exceeds
# max(baseline x (1 + tolerance), baseline + 2 MB). 2 MB is small enough that one 1080p canvas
# (8.29 MB) fails on any scene, and large enough that a few KB of churn on a 0-baseline scene
# (static/filters report 0 with no canvas) does not.
$VramGateFloorMB = 2.0

# What the VRAM gauge counts, recorded in the baseline as `vramBasis` and compared with this value.
# A baseline whose basis differs is reported **n/a, not failed**: its rows were measured against a
# gauge that missed a class of allocation (AUDIT-VRAM 6.1 added the live source textures, up to
# 253 MB), so they are an under-report and comparing against them would fail every scene. `-Update`
# stamps the current basis; until then the gate says why it cannot judge.
$VramBasis = 'sources'

# The one checkable claim a `doc` must make: the exact marker for this entry.
function Get-AcceptedMarker([string]$Scene, [string]$Metric) {
    return "pipeline-budget:accepts $Scene/$Metric"
}

# A short label for the report, derived from the entry: the doc's file name, its
# #anchor as a section sign, and the reason's leading tag ("L3: ..." -> "L3").
function Get-AcceptedLabel($Entry) {
    $doc = [string]$Entry.doc
    $parts = $doc -split '#', 2
    $name = if ($parts[0]) { [IO.Path]::GetFileNameWithoutExtension($parts[0]) } else { 'docs' }
    $anchor = if ($parts.Count -gt 1 -and $parts[1]) { ' §' + $parts[1] } else { '' }
    $tag = ''
    $reason = [string]$Entry.reason
    $colon = $reason.IndexOf(':')
    if ($colon -gt 0 -and $colon -le 12) { $tag = ': ' + $reason.Substring(0, $colon).Trim() }
    return ('{0}{1}{2}' -f $name, $anchor, $tag)
}

# Validates the baseline's `accepted` array. Returns the list of problems; an
# empty list means every entry is well-formed, names a measured scene and a
# gated metric, caps its value, and cites a docs file that carries the marker.
function Test-AcceptedEntries {
    param(
        [object[]]$Entries,
        [string[]]$Scenes,
        [string]$RepoRootPath
    )

    $errors = [System.Collections.Generic.List[string]]::new()
    if ($null -eq $Entries) { return ,@() }
    $index = 0
    $seen = @{}
    foreach ($entry in @($Entries)) {
        $index++
        $label = "accepted[$index]"
        if ($null -eq $entry -or $entry -is [string] -or $entry -is [ValueType]) {
            $errors.Add("$label is not an object")
            continue
        }
        $scene = if ($entry.PSObject.Properties['scene']) { [string]$entry.scene } else { '' }
        $metric = if ($entry.PSObject.Properties['metric']) { [string]$entry.metric } else { '' }
        if (-not $scene) {
            $errors.Add("$label has no scene")
        } elseif ($scene -in $ProjectorKnownScenes) {
            $errors.Add("$label scene '$scene' is a projector feature row, not a gated baseline row")
        } elseif ($Scenes -notcontains $scene) {
            $errors.Add("$label scene '$scene' is not a baseline scene (have: $($Scenes -join ', '))")
        }
        if (-not $metric) {
            $errors.Add("$label has no metric")
        } elseif (-not $AcceptedMetrics.Contains($metric)) {
            $errors.Add("$label metric '$metric' is not a gated metric (use one of: $($AcceptedMetrics.Keys -join ', '))")
        }
        if (-not $entry.PSObject.Properties['max']) {
            $errors.Add("$label has no max")
        } else {
            $value = $entry.max
            $numeric = $value -is [int] -or $value -is [long] -or $value -is [double] -or $value -is [decimal]
            if (-not $numeric -or [double]::IsNaN([double]$value) -or
                [double]::IsInfinity([double]$value) -or [double]$value -lt 0) {
                $errors.Add("$label max must be a finite number >= 0")
            }
        }
        $reason = if ($entry.PSObject.Properties['reason']) { [string]$entry.reason } else { '' }
        if (-not $reason.Trim()) { $errors.Add("$label has no reason") }
        $doc = if ($entry.PSObject.Properties['doc']) { [string]$entry.doc } else { '' }
        if (-not $doc.Trim()) {
            $errors.Add("$label has no doc")
        } else {
            $filePart = ($doc -split '#', 2)[0]
            if ($filePart -notmatch '^docs[\\/]') {
                $errors.Add("$label doc '$doc' must point at a file under docs/")
            } else {
                $full = Join-Path $RepoRootPath $filePart
                if (-not (Test-Path -LiteralPath $full -PathType Leaf)) {
                    $errors.Add("$label doc '$doc' does not exist on disk ($full)")
                } elseif ($scene -and $metric) {
                    $marker = Get-AcceptedMarker $scene $metric
                    $text = Get-Content -LiteralPath $full -Raw
                    if ($text -notlike "*$marker*") {
                        $errors.Add("$label doc '$doc' does not contain the marker '$marker'")
                    }
                }
            }
        }
        if ($scene -and $metric) {
            $key = "$scene/$metric"
            if ($seen.ContainsKey($key)) {
                $errors.Add("$label duplicates an accepted entry for $key")
            }
            $seen[$key] = $true
        }
    }
    return ,@($errors)
}

function ConvertTo-BaselineScene($Row) {
    return [ordered]@{
        durationSeconds     = [int]$Row.DurationSeconds
        renderer            = $Row.Renderer
        # Which allocations `pipe.vramMB` counted when this row was measured (AUDIT-VRAM 6.1). A
        # compare run reads it per scene; a row without it (or with an older basis) is reported n/a.
        vramBasis           = $VramBasis
        hostCpuLoadPercent  = if ($null -eq $Row.SystemCpuLoadPercent) { $null } else { (Round-Metric $Row.SystemCpuLoadPercent 1) }
        frameIntervalMs     = (Round-Metric $Row.FrameIntervalMs 3)
        laggedFrames    = [int]$Row.LaggedFrames
        workMs          = [ordered]@{
            mean = (Round-Metric $Row.WorkMeanMs 3)
            p95  = (Round-Metric $Row.WorkP95Ms 3)
            p99  = (Round-Metric $Row.WorkP99Ms 3)
            max  = (Round-Metric $Row.WorkMaxMs 3)
        }
        composeGpuMs    = [ordered]@{
            mean = (Round-Metric $Row.ComposeGpuMeanMs 3)
            p95  = (Round-Metric $Row.ComposeGpuP95Ms 3)
            max  = (Round-Metric $Row.ComposeGpuMaxMs 3)
        }
        pipe            = [ordered]@{
            composePasses       = (Round-Metric $Row.ComposePassesPerFrame 3)
            filterPasses        = (Round-Metric $Row.FilterPassesPerFrame 3)
            nv12Passes          = (Round-Metric $Row.Nv12PassesPerFrame 3)
            sourceNv12Passes    = (Round-Metric $Row.SourceNv12PassesPerFrame 3)
            totalPasses         = (Round-Metric $Row.TotalPassesPerFrame 3)
            layerDraws          = (Round-Metric $Row.LayerDrawsPerFrame 3)
            canvasCopies        = (Round-Metric $Row.CanvasCopiesPerFrame 3)
            slotCopies          = if ($null -eq $Row.EncoderSlotCopiesPerFrame) { $null } else { (Round-Metric $Row.EncoderSlotCopiesPerFrame 3) }
            repeatCopies        = (Round-Metric $Row.RepeatCopiesPerFrame 3)
            readbacks           = (Round-Metric $Row.ReadbacksPerFrame 3)
            vpBlits             = (Round-Metric $Row.VpBlitsPerFrame 3)
            encodeSubmits       = (Round-Metric $Row.EncodeSubmitsPerFrame 3)
            frameRepeats        = (Round-Metric $Row.FrameRepeatsPerFrame 3)
            idleHolds           = (Round-Metric $Row.IdleHoldsPerFrame 3)
            skippedFrames       = (Round-Metric $Row.SkippedFramesPerFrame 3)
            prefixHits          = (Round-Metric $Row.PrefixHitsPerFrame 3)
            prefixLayers        = [int]$Row.PrefixLayers
            prefixMisses        = (Round-Metric $Row.PrefixMissesPerFrame 3)
            prefixBuilds        = (Round-Metric $Row.PrefixBuildsPerFrame 3)
            damageTiles         = (Round-Metric $Row.DamageTilesPerFrame 3)
            damageTileFrames    = [int]$Row.DamageTileFrames
            damageTilesPercent  = (Round-Metric $Row.DamageTilesPercent 3)
            damageCanvasTiles   = [int]$Row.DamageCanvasTiles
            damageFullFallbacks = (Round-Metric $Row.DamageFullFallbacksPerFrame 3)
            encoderSessions     = [int]$Row.EncoderSessions
            vramMB              = (Round-Metric $Row.VramMB 2)
            vramEncoderMB       = (Round-Metric $Row.VramEncoderMB 2)
            vramNv12MB          = (Round-Metric $Row.VramNv12MB 2)
            vramSpareMB         = (Round-Metric $Row.VramSpareMB 2)
        }
    }
}

function New-BaselineDocument {
    param(
        $Rows,
        $HostInfo,
        $Gpu,
        [string]$Backend,
        [int]$Seconds,
        [string[]]$Scenes,
        [string]$BenchCommand,
        [bool]$Prebuilt,
        [int]$Runs,
        [string]$PriorityClass,
        [int]$Retries,
        [int]$MaxCpuLoad,
        # The `accepted` array from the existing baseline (or empty). Accepted
        # trades are a document, not a measurement: -Update preserves them
        # after validating them against the new scene list.
        [object[]]$Accepted = @()
    )

    $sceneMap = [ordered]@{}
    foreach ($row in $Rows) {
        $sceneMap[$row.Scene] = ConvertTo-BaselineScene $row
    }

    $gpuName = if ($Gpu) { $Gpu.Name } else { 'unknown' }
    $driverVersion = if ($Gpu -and $Gpu.DriverVersion) { $Gpu.DriverVersion } else { 'unknown' }
    $driverDate = if ($Gpu) { Format-DriverDate $Gpu.DriverDate } else { 'unknown' }

    return [ordered]@{
        schema          = 'ferrous.pipeline-budget'
        schemaVersion   = 1
        kind            = 'render_bench non-regression baseline'
        capturedAt      = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
        machineSpecific = $true
        note            = 'Machine-specific. Regenerate with -Update only after a GPU, driver, OS/power or bench-scene change; never update the baseline just to make a regression pass.'
        host            = [ordered]@{
            machine  = $HostInfo.Machine
            os       = $HostInfo.Os
            cpu      = $HostInfo.Cpu
            memoryGB = $HostInfo.MemoryGB
        }
        gpu             = [ordered]@{
            name          = $gpuName
            driverVersion = $driverVersion
            driverDate    = $driverDate
            backend       = $Backend
        }
        bench           = [ordered]@{
            command         = $BenchCommand
            prebuilt        = $Prebuilt
            durationSeconds = [int]$Seconds
            runs            = [int]$Runs
            selection       = 'median work mean'
            priority        = $PriorityClass
            retries         = [int]$Retries
            maxCpuLoadPercent = [int]$MaxCpuLoad
            scenes          = [string[]]$Scenes
        }
        tolerances      = [ordered]@{
            workRelative          = $WorkTolerance
            composeAbsoluteMs     = $ComposeToleranceMs
            copiesAbsolutePerFrame = $CopyTolerance
            passesAbsolutePerFrame = $PassTolerance
            damageAbsolutePercent = $DamageTolerancePct
            vramRelative          = $VramTolerance
            vramFloorMB           = $VramGateFloorMB
        }
        # What the VRAM gauge counted when these rows were measured (AUDIT-VRAM 6.1); each scene row
        # also carries its own copy. A compare run whose basis differs reports VRAM as n/a, not a
        # failure: the rows are an under-report, not a regression to chase (docs/PIPELINE-BUDGET.md).
        vramBasis       = $VramBasis
        accepted        = @($Accepted)
        scenes          = $sceneMap
    }
}

function Write-Baseline([string]$Path, $Document) {
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    $json = $Document | ConvertTo-Json -Depth 12
    $tmp = $Path + '.tmp'
    $utf8 = [Text.UTF8Encoding]::new($false)
    [IO.File]::WriteAllText($tmp, $json + "`n", $utf8)
    Move-Item -LiteralPath $tmp -Destination $Path -Force
}

function New-Check {
    param(
        [string]$Name,
        [double]$Baseline,
        [double]$Current,
        [double]$Limit,
        [string]$LimitText,
        [string]$Format = '0.00',
        [bool]$Gate = $true,
        [bool]$Applicable = $true,
        # Minimum: fail when Current is below Limit (a coverage/fabric floor,
        # e.g. the encode scene must keep its NVENC session and submits), instead
        # of the usual maximum-increase check.
        [switch]$Minimum,
        # The camelCase key an `accepted` entry names ('' for info-only checks).
        [string]$Metric = ''
    )

    $ok = $true
    if ($Gate -and $Applicable) {
        if ($Minimum) {
            $ok = $Current -ge ($Limit - 1e-9)
        } else {
            $ok = $Current -le ($Limit + 1e-9)
        }
    }
    return [pscustomobject]@{
        Name       = $Name
        Baseline   = $Baseline
        Current    = $Current
        Limit      = $Limit
        LimitText  = $LimitText
        Format     = $Format
        Gate       = $Gate
        Applicable = $Applicable
        Minimum    = [bool]$Minimum
        Metric     = $Metric
        Ok         = $ok
    }
}

# A projector row is a feature measurement, not a baseline row. The one gate it
# carries is the flat idle rule: with the projector set configured and no
# consumer holding a target, per-frame work and counters must equal `light`.
function Test-ProjectorRow {
    param(
        $Row,
        $Rows,
        $Failures,
        [double]$WorkTolerance,
        [double]$ComposeToleranceMs,
        [double]$CopyTolerance,
        [int]$MaxCpuLoad
    )

    Write-Host ""
    Write-Host ("{0} (projector row)" -f $Row.Scene)
    Write-Host ("  projectors: requested {0}, modeled {1}, unavailable {2}, idle {3}, held {4}, prewarm {5}, ring VRAM {6} MB" -f `
        $Row.ProjectorRequested, $Row.ProjectorModeled, $Row.ProjectorUnavailable,
        $Row.ProjectorIdle, $Row.ProjectorHeld, $Row.ProjectorPrewarm,
        (Format-Metric ([double]$Row.ProjectorRingMB) '0.0'))
    $previewGpu = if ($null -eq $Row.ProjectorComposeMeanMs) {
        'n/a (no side compose sampled)'
    } else {
        (Format-Metric $Row.ProjectorComposeMeanMs '0.000') + ' ms'
    }
    Write-Host ("  cost: work mean {0} p95 {1} ms | program compose GPU {2} ms | preview compose GPU {3} | compose passes {4}/frame | layer draws {5}/frame | canvas copies {6}/frame | read-backs {7}/frame | lagged {8}" -f `
        (Format-Metric $Row.WorkMeanMs '0.00'),
        (Format-Metric $Row.WorkP95Ms '0.00'),
        (Format-Metric $Row.ComposeGpuMeanMs '0.00'),
        $previewGpu,
        (Format-Metric $Row.ComposePassesPerFrame '0.00'),
        (Format-Metric $Row.LayerDrawsPerFrame '0.00'),
        (Format-Metric $Row.CanvasCopiesPerFrame '0.00'),
        (Format-Metric $Row.ReadbacksPerFrame '0.00'),
        $Row.LaggedFrames)
    if ($Row.ProjectorUnavailable -gt 0 -and -not $Row.ProjectorIdle) {
        Write-Host ("  unavailable: {0} of {1} projector(s) have no target in this build; this row is a partial model, not the cost of {1}." -f `
            $Row.ProjectorUnavailable, $Row.ProjectorRequested) -ForegroundColor Yellow
    }
    if (-not $Row.ProjectorIdle) {
        Write-Host "  note: feature row, not gated; compare it with light and with the same row after the projector targets land."
        return
    }

    $light = @($Rows | Where-Object { $_.Scene -eq 'light' }) | Select-Object -First 1
    if (-not $light) {
        $Failures.Add('projector-idle: no light row was measured in this run; cannot prove the flat gate (add light to -Scenes)')
        return
    }
    if ($Row.ProjectorPrewarm) {
        Write-Host ("  note: prewarm=true requests a ring with no consumer. Requesting a ring sets any_shared_wanted, " +
            "which forces the program compose to the base size and studio's BGRA read-back, so this variant is not " +
            "comparable to light and is reported, not gated. The flat gate is the prewarm=false row.") -ForegroundColor Yellow
        return
    }

    $workApplicable = $true
    if ($null -ne $Row.SystemCpuLoadPercent -and [double]$Row.SystemCpuLoadPercent -gt $MaxCpuLoad) {
        $workApplicable = $false
    }
    $workLimitText = '+{0:N0}% of light' -f ($WorkTolerance * 100.0)
    $checks = [System.Collections.Generic.List[object]]::new()
    $checks.Add((New-Check 'work mean vs light (ms)' ([double]$light.WorkMeanMs) $Row.WorkMeanMs `
        ([double]$light.WorkMeanMs * (1.0 + $WorkTolerance)) $workLimitText '0.00' $true $workApplicable))
    $checks.Add((New-Check 'work p95 vs light (ms)' ([double]$light.WorkP95Ms) $Row.WorkP95Ms `
        ([double]$light.WorkP95Ms * (1.0 + $WorkTolerance)) $workLimitText '0.00' $false))
    $checks.Add((New-Check 'compose GPU mean vs light (ms)' ([double]$light.ComposeGpuMeanMs) $Row.ComposeGpuMeanMs `
        ([double]$light.ComposeGpuMeanMs + $ComposeToleranceMs) ('+' + (Format-Metric $ComposeToleranceMs '0.00') + ' ms') '0.00' $true $workApplicable))
    # The engine publishes one frame of a generation so a window can acquire it.
    # In a 10 s / 600 frame run that is one or two frames; 0.01 passes/frame is
    # six frames, and a real per-frame compose would show as +0.5 or more.
    $checks.Add((New-Check 'compose passes/frame vs light' ([double]$light.ComposePassesPerFrame) $Row.ComposePassesPerFrame `
        ([double]$light.ComposePassesPerFrame + 0.01) 'light + 0.01' '0.000'))
    $checks.Add((New-Check 'canvas copies/frame vs light' ([double]$light.CanvasCopiesPerFrame) $Row.CanvasCopiesPerFrame `
        ([double]$light.CanvasCopiesPerFrame + $CopyTolerance) (Format-Delta $CopyTolerance '/frame')))
    $checks.Add((New-Check 'read-backs/frame vs light' ([double]$light.ReadbacksPerFrame) $Row.ReadbacksPerFrame `
        ([double]$light.ReadbacksPerFrame + $CopyTolerance) (Format-Delta $CopyTolerance '/frame')))
    $checks.Add((New-Check 'VP blits/frame vs light' ([double]$light.VpBlitsPerFrame) $Row.VpBlitsPerFrame `
        ([double]$light.VpBlitsPerFrame + $CopyTolerance) (Format-Delta $CopyTolerance '/frame')))

    foreach ($check in $checks) {
        $status = if (-not $check.Gate) {
            'info'
        } elseif (-not $check.Applicable) {
            'n/a'
        } elseif ($check.Ok) {
            'ok'
        } else {
            'REGRESSION'
        }
        Write-Host ("  {0,-30} light {1,9}  idle {2,9}  limit {3,-16} {4}" -f `
            $check.Name,
            (Format-Metric $check.Baseline $check.Format),
            (Format-Metric $check.Current $check.Format),
            $check.LimitText,
            $status)
        if ($check.Gate -and $check.Applicable -and -not $check.Ok) {
            $Failures.Add(("projector-idle: {0} = {1} (limit {2}, light {3})" -f `
                $check.Name,
                (Format-Metric $check.Current $check.Format),
                $check.LimitText,
                (Format-Metric $check.Baseline $check.Format)))
        }
    }
    if (-not $workApplicable) {
        Write-Host ("  note: work/compose timing checks skipped; host CPU load {0:N0}% > {1}% (counters still gated)." -f `
            $Row.SystemCpuLoadPercent, $MaxCpuLoad) -ForegroundColor Yellow
    }
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------
if ($Help) {
    Write-Host @'
pipeline-budget.ps1 -- render_bench non-regression gate (D8 / P2-4)

Usage:
  pwsh -NoProfile -File tools/pipeline-budget.ps1 [-Scenes <list>] [options]

Scenes (default: all six):
  light   1080p60 moving full-screen source, overlay, text, preview
  heavy   light + vertical canvas + Link JPEG receiver
  4k      3840x2160 -> 1080p compose shape + 1080p recording
  static  still bottom layers + one small moving box (B4 prefix + B3 damage)
  filters static layout + colour correction, chroma key and LUT on the box
  encode  static layout + in-process NVENC recording (session, slot copies, submits)

Projector rows (-Projectors):
  projector-idle configured, no consumer holding it; must equal light (flat gate)
  projector1     1 projector on a scene distinct from the program
  projector2     2 such projectors (modeled/unavailable reported per row)
  projector3     3 such projectors
  multiview      the grid compose (unavailable in this build)

Options:
  -Seconds <1..600>        measured seconds per scene (default 10)
  -Runs <1..5>             runs per scene, median work mean kept (default 3)
  -BaselinePath <path>     baseline document (default tools/pipeline-budget-baseline.json)
  -WorkTolerance <0..10>   allowed relative rise in work mean (default 0.20)
  -ComposeToleranceMs <n>  allowed compose GPU rise in ms (default 0.5)
  -CopyTolerance <n>       allowed extra copies/readbacks/blits per frame (default 0)
  -PassTolerance <n>       allowed extra passes per frame (default 0)
  -DamageTolerancePct <n>  allowed extra damaged-tile percentage points (default 5)
  -Csv <path>              write the parsed per-scene rows
  -Exe <path>              use a prebuilt render_bench instead of cargo run
  -PriorityClass <name>    Normal, AboveNormal or High (default High)
  -MaxCpuLoad <1..100>     skip timing gates above this host CPU % (default 25)
  -Retries <0..3>          retry a crashed run (default 1; timeouts are not retried)
  -TimeoutSeconds <30..3600> per-run timeout (default 600)
  -SkipHardwareCheck       compare across GPU/driver (rough check only)
  -Projectors              run the projector rows and the flat idle gate
  -Update                  re-measure and rewrite the baseline
  -DryRun                  validate config/baseline and print the plan; run no bench
  -Help, -h                this text

-Projectors without -Scenes runs the six existing scenes (the regression check)
and the projector rows. Projector rows are never written by -Update: they are
feature measurements. The only projector gate is projector-idle vs light:
one generation-publish frame is allowed, anything else is a regression.
See docs/archive/MEASURE-PROJECTORS.md.

A baseline scene marked "pending": true has no measured row yet. The gate exits 1
for a pending or absent requested scene and prints the exact -Update command that
records it. A baseline records the scene list it measured; an unrecorded requested
scene is refused, while a deliberate subset (e.g. -Scenes light) is allowed.

Accepted trades: the baseline may carry an `accepted` array that excuses ONE
failing gated check of one scene up to a cap, e.g.
  { "scene": "heavy", "metric": "nv12PassesPerFrame", "max": 2,
    "reason": "L3: ...", "doc": "docs/GPU-BUDGET.md#2" }
The scene and metric must match exactly, `reason` must be non-empty, `max` caps the
measured value, and the doc must exist under docs/ and contain the marker
"pipeline-budget:accepts <scene>/<metric>". An entry never disables a check: above
the cap it is a regression, and a check with no entry still fails. -Update keeps
the list. See docs/PIPELINE-BUDGET.md ("Accepted trades").

Exit codes: 0 clean/updated/dry-run ok/accepted-only, 2 unaccepted regression,
1 tool/config/baseline error. See docs/PIPELINE-BUDGET.md.
'@
    exit 0
}

$exitCode = 1
try {
    if (-not (Test-Path -LiteralPath $RepoRoot)) {
        throw "repository root not found: $RepoRoot"
    }
    $CargoExe = ''
    $benchExeFull = ''
    if ($Exe) {
        $benchExeFull = if ([IO.Path]::IsPathRooted($Exe)) { $Exe } else { Join-Path $RepoRoot $Exe }
        $benchExeFull = [IO.Path]::GetFullPath($benchExeFull)
        if (-not (Test-Path -LiteralPath $benchExeFull)) {
            throw "prebuilt render_bench not found: $benchExeFull"
        }
    } else {
        try {
            $CargoExe = (Get-Command cargo -ErrorAction Stop).Path
        } catch {
            throw "cargo was not found on PATH (or pass -Exe <prebuilt render_bench>)"
        }
    }

    $sceneList = @($Scenes | Select-Object -Unique)
    if ($sceneList.Count -eq 0) { throw 'no scenes selected' }
    # Baselines are release numbers. The VRAM row is arithmetic and would agree in debug, but the
    # timing rows are not comparable, and a baseline captured in debug would then gate release runs
    # against the wrong process. A prebuilt -Exe is release only when its path says so; `-Update` from
    # anything else is refused (a warn-only update is how a debug row gets committed).
    $releaseBuild = $true
    if ($benchExeFull) {
        $releaseBuild = $benchExeFull -match '[\\/]release[\\/]'
    }
    if (-not $releaseBuild) {
        if ($Update) {
            throw ("-Update needs a release build: the baseline is release-only (timing rows are not comparable in debug, and the job would be stamped with debug numbers). '{0}' is not under a release directory; drop -Exe (the default runs cargo --release) or point it at target\\release\\examples\\render_bench.exe." -f $benchExeFull)
        }
    }    # Projector rows are feature measurements, not baseline rows: they never
    # participate in baseline coverage or the -Update document.
    $baselineSceneList = @($sceneList | Where-Object { $_ -notin $ProjectorKnownScenes })

    $baselineFull = [IO.Path]::GetFullPath($BaselinePath)
    $baseline = $null

    Write-Host ""
    Write-Host "Pipeline budget gate (D8 / P2-4)"
    Write-Host ("  baseline: {0}" -f $baselineFull)
    Write-Host ("  scenes:   {0}" -f ($sceneList -join ', '))
    Write-Host ("  duration: {0} s measured per scene" -f $Seconds)
    $runsText = if ($Runs -gt 1) { "$Runs (median work mean)" } else { '1' }
    Write-Host ("  runs:     {0}" -f $runsText)
    Write-Host ("  priority: {0}" -f $PriorityClass)
    if ($benchExeFull) {
        Write-Host ("  bench:    {0}" -f $benchExeFull)
    } else {
        Write-Host "  bench:    cargo run --release -p ferrous-engine --example render_bench"
    }
    if ($DryRun) {
        Write-Host "  mode:     dry run (no bench, no writes)"
    } elseif ($Update) {
        Write-Host "  mode:     update baseline"
    } else {
        Write-Host "  mode:     compare"
    }
    if (-not $releaseBuild) {
        Write-Host "  note:     debug build (-Exe is not under a release directory): the VRAM row is arithmetic and comparable, the timing rows are not (see above), and -Update is refused." -ForegroundColor Yellow
    }
    $acceptedEntries = @()

    if (-not $Update -and $baselineSceneList.Count -gt 0) {
        if (-not (Test-Path -LiteralPath $baselineFull)) {
            throw "baseline not found: $baselineFull (run with -Update to create it)"
        }
        try {
            $baseline = Get-Content -LiteralPath $baselineFull -Raw | ConvertFrom-Json
        } catch {
            throw "baseline is not valid JSON: $baselineFull ($($_.Exception.Message))"
        }
        if (-not $baseline.PSObject.Properties['schema'] -or $baseline.schema -ne 'ferrous.pipeline-budget') {
            throw "baseline has an unexpected schema (expected ferrous.pipeline-budget): $baselineFull"
        }
        if (-not $baseline.PSObject.Properties['schemaVersion'] -or [int]$baseline.schemaVersion -ne 1) {
            throw "baseline has an unsupported schemaVersion: $baselineFull"
        }
        if (-not $baseline.PSObject.Properties['scenes'] -or -not $baseline.scenes) {
            throw "baseline has no scenes: $baselineFull"
        }

        # Accepted trades: validate before any comparison, so a typo or a stale
        # doc marker is a configuration error, not a silently ignored entry.
        $acceptedEntries = @()
        if ($baseline.PSObject.Properties['accepted'] -and $baseline.accepted) {
            $acceptedEntries = @($baseline.accepted)
            $acceptedErrors = Test-AcceptedEntries -Entries $acceptedEntries `
                -Scenes @($baseline.scenes.PSObject.Properties.Name) -RepoRootPath $RepoRoot
            if ($acceptedErrors.Count -gt 0) {
                throw ("baseline accepted list is invalid (docs/PIPELINE-BUDGET.md):`n  " + ($acceptedErrors -join "`n  "))
            }
            Write-Host ("  accepted: {0} documented, capped trade(s); accepted entries never disable a check" -f $acceptedEntries.Count)
        }

        $adapters = @(Get-GpuAdapters)
        if ($SkipHardwareCheck) {
            Write-Host "  hardware: check skipped (-SkipHardwareCheck)"
        } else {
            if (-not $baseline.PSObject.Properties['gpu'] -or -not $baseline.gpu.name) {
                throw "baseline has no gpu.name; run -Update on this machine"
            }
            $gpuMatches = @($adapters | Where-Object { $_.Name -eq $baseline.gpu.name })
            if ($gpuMatches.Count -eq 0) {
                $gpuMatches = @($adapters | Where-Object {
                    $_.Name -like "*$($baseline.gpu.name)*" -or $baseline.gpu.name -like "*$($_.Name)*"
                })
            }
            if ($gpuMatches.Count -eq 0) {
                $current = if ($adapters.Count -gt 0) { ($adapters | ForEach-Object { $_.Name }) -join '; ' } else { 'none detected' }
                throw "baseline GPU '$($baseline.gpu.name)' is not present (found: $current). Run -Update on this machine, or pass -SkipHardwareCheck for a rough check."
            }
            $gpuNow = $gpuMatches[0]
            if ($baseline.gpu.driverVersion -and $baseline.gpu.driverVersion -notin @('unknown', '') -and
                $gpuNow.DriverVersion -and $gpuNow.DriverVersion -ne $baseline.gpu.driverVersion) {
                throw "baseline driver '$($baseline.gpu.driverVersion)' does not match '$($gpuNow.DriverVersion)'. Regenerate the baseline with -Update."
            }
            Write-Host ("  hardware: {0} (driver {1})" -f $gpuNow.Name, $gpuNow.DriverVersion)
        }
    }

    # Baseline coverage. A requested scene must have a measured row recorded by
    # -Update. The baseline's bench.scenes is the authoritative list it measured;
    # an unrecorded scene is refused (and the update command preserves the rows
    # that already exist), while a deliberate subset of recorded scenes is allowed.
    if (-not $Update -and $baselineSceneList.Count -gt 0) {
        $recordedScenes = @()
        if ($baseline.bench -and $baseline.bench.PSObject.Properties['scenes']) {
            $recordedScenes = @($baseline.bench.scenes | Where-Object { $_ })
        }
        $pendingScenes = @($baselineSceneList | Where-Object {
                $p = $baseline.scenes.PSObject.Properties[$_]
                $p -and $p.Value.PSObject.Properties['pending'] -and $p.Value.pending
            })
        $missingScenes = if ($recordedScenes.Count -gt 0) {
            @($baselineSceneList | Where-Object { $recordedScenes -notcontains $_ })
        } else {
            @($baselineSceneList | Where-Object { -not $baseline.scenes.PSObject.Properties[$_] })
        }

        $updateScenes = @(($recordedScenes + @($baseline.scenes.PSObject.Properties.Name) + $baselineSceneList) | Select-Object -Unique)
        if ($updateScenes.Count -eq 0) { $updateScenes = $baselineSceneList }
        $updateCommand = Get-UpdateCommand -SceneNames $updateScenes -BaselineFull $baselineFull `
            -Seconds $Seconds -Runs $Runs -PriorityClass $PriorityClass -BenchExe $benchExeFull

        if ($missingScenes.Count -gt 0) {
            $recordedText = if ($recordedScenes.Count -gt 0) { $recordedScenes -join ', ' } else { 'none' }
            $pendingText = if ($pendingScenes.Count -gt 0) {
                " (marked pending: $($pendingScenes -join ', '))"
            } else { '' }
            throw ("baseline was recorded with a different scene list: recorded [{0}], requested [{1}]; no measured row for [{2}]{3}.`n  regenerate with: {4}" -f `
                $recordedText, ($baselineSceneList -join ', '), ($missingScenes -join ', '), $pendingText, $updateCommand)
        }

        $extraScenes = @($recordedScenes | Where-Object { $baselineSceneList -notcontains $_ })
        if ($extraScenes.Count -gt 0) {
            Write-Host ("  note: baseline also records {0}; comparing the requested subset only." -f ($extraScenes -join ', ')) -ForegroundColor Yellow
        }

        foreach ($scene in $baselineSceneList) {
            $sceneProp = $baseline.scenes.PSObject.Properties[$scene]
            if (-not $sceneProp) {
                throw "baseline has no scene '$scene'; run: $updateCommand"
            }
            if ($sceneProp.Value.PSObject.Properties['pending'] -and $sceneProp.Value.pending) {
                throw "baseline scene '$scene' is pending (no measured row yet); run: $updateCommand"
            }
            $b = $sceneProp.Value
            if ($null -eq $b.workMs -or $null -eq $b.composeGpuMs -or $null -eq $b.pipe) {
                throw "baseline scene '$scene' is missing workMs, composeGpuMs or pipe; run: $updateCommand"
            }
        }
        if ($recordedScenes.Count -gt 0) {
            Write-Host ("  recorded: {0}" -f ($recordedScenes -join ', '))
        }
    }

    if ($DryRun) {
        Write-Host ""
        if ($Update) {
            Write-Host ("Dry run: -Update would rewrite {0} with {1} scene(s); no file was written." -f `
                $baselineFull, $sceneList.Count)
        } elseif ($baselineSceneList.Count -gt 0) {
            Write-Host ("  baseline: valid; all {0} requested baseline scene(s) have a measured row ({1} projector row(s) are feature measurements)." -f `
                $baselineSceneList.Count, ($sceneList.Count - $baselineSceneList.Count))
        } else {
            Write-Host "  baseline: not consulted; every requested scene is a projector feature row."
        }
        if ($acceptedEntries.Count -gt 0) {
            Write-Host ("  accepted: {0} capped trade(s) in the baseline:" -f $acceptedEntries.Count)
            foreach ($entry in $acceptedEntries) {
                Write-Host ("    {0} {1} <= {2} - {3} [{4}] ({5})" -f `
                    $entry.scene, $entry.metric, $entry.max, $entry.reason, $entry.doc, (Get-AcceptedLabel $entry))
            }
        } else {
            Write-Host "  accepted: none (every regression must fail)"
        }
        foreach ($scene in $sceneList) {
            Write-Host ("  plan: {0}" -f (Get-PlannedBenchCommand $scene $Seconds $benchExeFull))
        }
        Write-Host ""
        Write-Host ("Dry run OK: {0} scene(s), {1} run(s) each, {2} s per run; no bench was started." -f `
            $sceneList.Count, $Runs, $Seconds)
        exit 0
    }

    $rows = [System.Collections.Generic.List[object]]::new()
    $allRows = [System.Collections.Generic.List[object]]::new()
    $totalSw = [Diagnostics.Stopwatch]::StartNew()
    foreach ($scene in $sceneList) {
        $sceneRows = [System.Collections.Generic.List[object]]::new()
        for ($run = 1; $run -le $Runs; $run++) {
            $attempt = 0
            while ($true) {
                try {
                    $row = Invoke-RenderBench -Scene $scene -Seconds $Seconds -TimeoutSeconds $TimeoutSeconds `
                        -BenchExe $benchExeFull -Run $run -Runs $Runs -PriorityClass $PriorityClass
                    break
                } catch {
                    if ($attempt -ge $Retries -or $_.Exception.Message -match 'timed out') { throw }
                    $attempt++
                    Write-Host ("  retrying {0} run {1}/{2} after: {3}" -f $scene, $run, $Runs, $_.Exception.Message) -ForegroundColor Yellow
                }
            }
            $sceneRows.Add($row)
            $allRows.Add($row)
        }
        $sorted = @($sceneRows | Sort-Object -Property WorkMeanMs)
        $medianIndex = [Math]::Min($Runs - 1, [int][Math]::Floor(($Runs - 1) / 2))
        $best = $sorted[$medianIndex]
        $rows.Add($best)
        if ($Runs -gt 1) {
            Write-Host ("  {0}: kept run {1} ({2} ms); {3}" -f $scene, $best.Run,
                (Format-Metric $best.WorkMeanMs '0.00'),
                (($sceneRows | ForEach-Object { "{0:N2}" -f $_.WorkMeanMs }) -join ', '))
        }
    }
    $totalSw.Stop()

    if ($Csv) {
        $csvPath = [IO.Path]::GetFullPath($Csv)
        $csvDir = Split-Path -Parent $csvPath
        if ($csvDir -and -not (Test-Path -LiteralPath $csvDir)) {
            New-Item -ItemType Directory -Path $csvDir -Force | Out-Null
        }
        $columns = @(
            'Scene', 'Run', 'DurationSeconds', 'RuntimeSeconds', 'SystemCpuLoadPercent',
            'Renderer', 'Backend', 'FrameIntervalMs', 'LaggedFrames',
            'WorkMeanMs', 'WorkP95Ms', 'WorkP99Ms', 'WorkMaxMs',
            'ComposeGpuMeanMs', 'ComposeGpuP95Ms', 'ComposeGpuMaxMs',
            'ComposePassesPerFrame', 'FilterPassesPerFrame', 'Nv12PassesPerFrame',
            'SourceNv12PassesPerFrame', 'TotalPassesPerFrame', 'LayerDrawsPerFrame',
            'CanvasCopiesPerFrame', 'EncoderSlotCopiesPerFrame', 'RepeatCopiesPerFrame', 'ReadbacksPerFrame',
            'VpBlitsPerFrame', 'EncodeSubmitsPerFrame', 'FrameRepeatsPerFrame',
            'IdleHoldsPerFrame', 'SkippedFramesPerFrame',
            'PrefixHitsPerFrame', 'PrefixLayers', 'PrefixMissesPerFrame', 'PrefixBuildsPerFrame',
            'DamageTilesPerFrame', 'DamageTileFrames', 'DamageTilesPercent',
            'DamageCanvasTiles', 'DamageFullFallbacksPerFrame',
            'EncoderSessions', 'VramMB', 'VramEncoderMB', 'VramNv12MB', 'VramSpareMB',
            'ProjectorRequested', 'ProjectorModeled', 'ProjectorUnavailable',
            'ProjectorIdle', 'ProjectorHeld', 'ProjectorPrewarm',
            'ProjectorRingMB', 'ProjectorComposeMeanMs'
        )
        $allRows | Select-Object -Property $columns |
            Export-Csv -LiteralPath $csvPath -Encoding utf8
        Write-Host ("  CSV:      {0}" -f $csvPath)
    }

    if ($Update) {
        # Accepted trades are a document, not a measurement: keep them (validated
        # against the scene list being written) instead of dropping them on -Update.
        $keepAccepted = @()
        if (Test-Path -LiteralPath $baselineFull) {
            try {
                $oldBaseline = Get-Content -LiteralPath $baselineFull -Raw | ConvertFrom-Json
            } catch {
                throw "existing baseline is not valid JSON, so its accepted list cannot be preserved: $baselineFull ($($_.Exception.Message))"
            }
            if ($oldBaseline.PSObject.Properties['accepted'] -and $oldBaseline.accepted) {
                $keepAccepted = @($oldBaseline.accepted)
                $acceptedErrors = Test-AcceptedEntries -Entries $keepAccepted `
                    -Scenes $baselineSceneList -RepoRootPath $RepoRoot
                if ($acceptedErrors.Count -gt 0) {
                    throw ("existing baseline accepted list is invalid (docs/PIPELINE-BUDGET.md):`n  " + ($acceptedErrors -join "`n  "))
                }
            }
        }
        $hostInfo = Get-HostInfo
        $adapters = @(Get-GpuAdapters)
        $gpu = $null
        if ($rows.Count -gt 0) {
            $renderer = $rows[0].Renderer
            $gpu = $adapters | Where-Object { $renderer -like "*$($_.Name)*" } | Select-Object -First 1
        }
        if (-not $gpu) { $gpu = Get-PrimaryGpu $adapters }
        if (-not $gpu) {
            $gpu = [pscustomobject]@{ Name = 'unknown'; DriverVersion = 'unknown'; DriverDate = $null }
        }
        $backend = if ($rows.Count -gt 0) { $rows[0].Backend } else { 'unknown' }

        $benchCommand = if ($benchExeFull) {
            "$benchExeFull <seconds> gpu <scene>"
        } else {
            'cargo run --quiet --release -p ferrous-engine --example render_bench -- <seconds> gpu <scene>'
        }
        $document = New-BaselineDocument -Rows $rows -HostInfo $hostInfo -Gpu $gpu -Backend $backend `
            -Seconds $Seconds -Scenes $baselineSceneList -BenchCommand $benchCommand -Prebuilt ([bool]$benchExeFull) `
            -Runs $Runs -PriorityClass $PriorityClass -Retries $Retries -MaxCpuLoad $MaxCpuLoad `
            -Accepted $keepAccepted
        Write-Baseline -Path $baselineFull -Document $document
        if ($keepAccepted.Count -gt 0) {
            Write-Host ("  kept {0} accepted trade(s) (docs/PIPELINE-BUDGET.md)" -f $keepAccepted.Count)
        }

        Write-Host ""
        foreach ($row in $rows) {
            $slotText = if ($null -eq $row.EncoderSlotCopiesPerFrame) { 'n/a' } else { Format-Metric $row.EncoderSlotCopiesPerFrame '0.00' }
            Write-Host ("  {0,-5} work {1} ms (p95 {2}) | compose GPU {3} ms | passes {4}/frame | copies {5} | readbacks {6} | damage {7}% | sessions {8} | slot copies {9}/frame | VRAM {10} MB" -f `
                $row.Scene,
                (Format-Metric $row.WorkMeanMs '0.00'),
                (Format-Metric $row.WorkP95Ms '0.00'),
                (Format-Metric $row.ComposeGpuMeanMs '0.00'),
                (Format-Metric $row.TotalPassesPerFrame '0.00'),
                (Format-Metric $row.CanvasCopiesPerFrame '0.00'),
                (Format-Metric $row.ReadbacksPerFrame '0.00'),
                (Format-Metric $row.DamageTilesPercent '0.00'),
                $row.EncoderSessions,
                $slotText,
                (Format-Metric $row.VramMB '0.0'))
            if ($null -ne $row.SystemCpuLoadPercent -and $row.SystemCpuLoadPercent -gt $MaxCpuLoad) {
                Write-Host ("  warning: {0} was measured at {1:N0}% host CPU, above -MaxCpuLoad {2}%. Re-run on a quiet host for a meaningful work baseline." -f `
                    $row.Scene, $row.SystemCpuLoadPercent, $MaxCpuLoad) -ForegroundColor Yellow
            }
        }
        Write-Host ""
        Write-Host ("Wrote {0}" -f $baselineFull)
        Write-Host ("  captured in {0:N1} s on {1}" -f $totalSw.Elapsed.TotalSeconds, $hostInfo.Machine)
        Write-Host "  Baseline is machine-specific; the JSON is the authoritative record."
        $exitCode = 0
    } else {
        $failures = [System.Collections.Generic.List[string]]::new()
        # Accepted trades that were actually needed in this run (scene + metric + cap).
        $acceptedUsed = [System.Collections.Generic.List[object]]::new()

        foreach ($row in $rows) {
            if ($row.Scene -in $ProjectorKnownScenes) {
                Test-ProjectorRow -Row $row -Rows $rows -Failures $failures `
                    -WorkTolerance $WorkTolerance -ComposeToleranceMs $ComposeToleranceMs `
                    -CopyTolerance $CopyTolerance -MaxCpuLoad $MaxCpuLoad
                continue
            }
            $sceneProp = $baseline.scenes.PSObject.Properties[$row.Scene]
            if (-not $sceneProp) {
                throw "baseline has no scene '$($row.Scene)'; run -Update to add it"
            }
            $b = $sceneProp.Value
            if ($null -eq $b.workMs -or $null -eq $b.composeGpuMs -or $null -eq $b.pipe) {
                throw "baseline scene '$($row.Scene)' is missing workMs, composeGpuMs or pipe"
            }
            if (-not $SkipHardwareCheck -and $baseline.gpu.name -and
                $row.Renderer -notlike "*$($baseline.gpu.name)*") {
                throw "render_bench ran on '$($row.Renderer)' but the baseline is for '$($baseline.gpu.name)'"
            }

            Write-Host ""
            Write-Host ("{0}" -f $row.Scene)

            if ([int]$b.durationSeconds -ne $Seconds) {
                Write-Host ("  note: baseline was captured at {0} s, this run used {1} s" -f $b.durationSeconds, $Seconds) -ForegroundColor Yellow
            }

            $checks = [System.Collections.Generic.List[object]]::new()
            $workPercent = $WorkTolerance * 100.0
            $workLimitText = if ($workPercent -eq [Math]::Floor($workPercent)) {
                "+{0:N0}%" -f $workPercent
            } else {
                "+{0:N1}%" -f $workPercent
            }
            $workApplicable = $true
            if ($null -ne $row.SystemCpuLoadPercent -and [double]$row.SystemCpuLoadPercent -gt $MaxCpuLoad) {
                $workApplicable = $false
            }
            $checks.Add((New-Check 'work mean (ms)' ([double]$b.workMs.mean) $row.WorkMeanMs `
                ([double]$b.workMs.mean * (1.0 + $WorkTolerance)) $workLimitText '0.00' $true $workApplicable -Metric 'workMeanMs'))
            $checks.Add((New-Check 'work p95 (ms)' ([double]$b.workMs.p95) $row.WorkP95Ms `
                ([double]$b.workMs.p95 * (1.0 + $WorkTolerance)) $workLimitText '0.00' $false))
            $checks.Add((New-Check 'work max (ms)' ([double]$b.workMs.max) $row.WorkMaxMs 0 '' '0.00' $false))
            $checks.Add((New-Check 'compose GPU mean (ms)' ([double]$b.composeGpuMs.mean) $row.ComposeGpuMeanMs `
                ([double]$b.composeGpuMs.mean + $ComposeToleranceMs) `
                ('+' + (Format-Metric $ComposeToleranceMs '0.00') + ' ms') '0.00' $true $workApplicable -Metric 'composeGpuMeanMs'))
            $checks.Add((New-Check 'compose GPU p95 (ms)' ([double]$b.composeGpuMs.p95) $row.ComposeGpuP95Ms 0 '' '0.00' $false))
            $checks.Add((New-Check 'compose passes/frame' ([double]$b.pipe.composePasses) $row.ComposePassesPerFrame `
                ([double]$b.pipe.composePasses + $PassTolerance) (Format-Delta $PassTolerance '/frame') -Metric 'composePassesPerFrame'))
            $checks.Add((New-Check 'filter passes/frame' ([double]$b.pipe.filterPasses) $row.FilterPassesPerFrame `
                ([double]$b.pipe.filterPasses + $PassTolerance) (Format-Delta $PassTolerance '/frame') -Metric 'filterPassesPerFrame'))
            $checks.Add((New-Check 'NV12 passes/frame' ([double]$b.pipe.nv12Passes) $row.Nv12PassesPerFrame `
                ([double]$b.pipe.nv12Passes + $PassTolerance) (Format-Delta $PassTolerance '/frame') -Metric 'nv12PassesPerFrame'))
            $checks.Add((New-Check 'source NV12 passes/frame' ([double]$b.pipe.sourceNv12Passes) $row.SourceNv12PassesPerFrame `
                ([double]$b.pipe.sourceNv12Passes + $PassTolerance) (Format-Delta $PassTolerance '/frame') -Metric 'sourceNv12PassesPerFrame'))
            $checks.Add((New-Check 'canvas copies/frame' ([double]$b.pipe.canvasCopies) $row.CanvasCopiesPerFrame `
                ([double]$b.pipe.canvasCopies + $CopyTolerance) (Format-Delta $CopyTolerance '/frame') -Metric 'canvasCopiesPerFrame'))
            $slotBaseline = $null
            if ($b.pipe.PSObject.Properties['slotCopies'] -and $null -ne $b.pipe.slotCopies) {
                $slotBaseline = [double]$b.pipe.slotCopies
            }
            if ($null -ne $slotBaseline -and $null -ne $row.EncoderSlotCopiesPerFrame) {
                $checks.Add((New-Check 'encoder slot copies/frame' $slotBaseline $row.EncoderSlotCopiesPerFrame `
                    ($slotBaseline + $CopyTolerance) (Format-Delta $CopyTolerance '/frame') -Metric 'encoderSlotCopiesPerFrame'))
            }
            $checks.Add((New-Check 'repeat copies/frame' ([double]$b.pipe.repeatCopies) $row.RepeatCopiesPerFrame `
                ([double]$b.pipe.repeatCopies + $CopyTolerance) (Format-Delta $CopyTolerance '/frame') -Metric 'repeatCopiesPerFrame'))
            $checks.Add((New-Check 'readbacks/frame' ([double]$b.pipe.readbacks) $row.ReadbacksPerFrame `
                ([double]$b.pipe.readbacks + $CopyTolerance) (Format-Delta $CopyTolerance '/frame') -Metric 'readbacksPerFrame'))
            $checks.Add((New-Check 'VP blits/frame' ([double]$b.pipe.vpBlits) $row.VpBlitsPerFrame `
                ([double]$b.pipe.vpBlits + $CopyTolerance) (Format-Delta $CopyTolerance '/frame') -Metric 'vpBlitsPerFrame'))

            # Encoder fabric floor: a baseline that exercised NVENC must keep its
            # session and submits. Without this, a failed NVENC start (the scene
            # silently falls back to the static layout) would pass every
            # no-increase check. Only applies when the baseline recorded the path.
            $sessionBaseline = 0.0
            if ($b.pipe.PSObject.Properties['encoderSessions'] -and $null -ne $b.pipe.encoderSessions) {
                $sessionBaseline = [double]$b.pipe.encoderSessions
            }
            if ($sessionBaseline -gt 0) {
                $checks.Add((New-Check -Name 'encoder sessions' -Baseline $sessionBaseline `
                    -Current ([double]$row.EncoderSessions) -Limit $sessionBaseline `
                    -LimitText ('>= ' + (Format-Metric $sessionBaseline '0')) -Format '0' -Minimum -Metric 'encoderSessions'))
            }
            $encodeSubmitBaseline = 0.0
            if ($b.pipe.PSObject.Properties['encodeSubmits'] -and $null -ne $b.pipe.encodeSubmits) {
                $encodeSubmitBaseline = [double]$b.pipe.encodeSubmits
            }
            if ($encodeSubmitBaseline -gt 0) {
                $checks.Add((New-Check -Name 'encode submits/frame' -Baseline $encodeSubmitBaseline `
                    -Current $row.EncodeSubmitsPerFrame -Limit $encodeSubmitBaseline `
                    -LimitText ('>= ' + (Format-Metric $encodeSubmitBaseline '0.00')) -Format '0.00' -Minimum -Metric 'encodeSubmitsPerFrame'))
            }

            $damageApplicable = ([int]$b.pipe.damageTileFrames -gt 0)
            $checks.Add((New-Check 'damage tiles %' ([double]$b.pipe.damageTilesPercent) $row.DamageTilesPercent `
                ([double]$b.pipe.damageTilesPercent + $DamageTolerancePct) `
                ('+' + (Format-Metric $DamageTolerancePct '0.0') + ' pp') '0.00' $true $damageApplicable -Metric 'damageTilesPercent'))

            # VRAM (AUDIT-VRAM 6.3): the gauge is arithmetic over the allocations a frame makes (not a
            # driver counter), so a same-build run is identical to the byte. +VramTolerance still
            # catches one 1080p canvas on every scene (light 25 MB -> limit 27.5; 4k 77 -> 84.7) and
            # the +2 MB floor keeps a 0-baseline scene honest. A baseline from an older gauge basis is
            # n/a: its rows are an under-report, and failing every scene for that would be noise, not
            # a gate. `-Update` on a release build stamps the current basis and its measured rows.
            $vramBasisBaseline = if ($b.PSObject.Properties['vramBasis']) { [string]$b.vramBasis } elseif ($baseline.PSObject.Properties['vramBasis']) { [string]$baseline.vramBasis } else { '' }
            $vramApplicable = ($vramBasisBaseline -eq $VramBasis)
            $vramBaseline = [double]$b.pipe.vramMB
            $vramLimit = [Math]::Max($vramBaseline * (1.0 + $VramTolerance), $vramBaseline + $VramGateFloorMB)
            $vramLimitText = ('+{0:N0}% (or +{1:N1} MB)' -f ($VramTolerance * 100.0), $VramGateFloorMB)
            $checks.Add((New-Check 'VRAM (MB)' $vramBaseline ([double]$row.VramMB) $vramLimit `
                $vramLimitText '0.0' $true $vramApplicable -Metric 'vramMB'))

            foreach ($check in $checks) {
                $status = if (-not $check.Gate) {
                    'info'
                } elseif (-not $check.Applicable) {
                    'n/a'
                } elseif ($check.Ok) {
                    'ok'
                } else {
                    'REGRESSION'
                }
                $note = ''
                if ($status -eq 'REGRESSION' -and $check.Metric) {
                    $entry = @($acceptedEntries | Where-Object {
                        $_.scene -eq $row.Scene -and $_.metric -eq $check.Metric
                    }) | Select-Object -First 1
                    if ($entry) {
                        $cap = [double]$entry.max
                        if ($check.Current -le ($cap + 1e-9)) {
                            $status = Get-AcceptedLabel $entry
                            $note = ("{0} (cap {1}) - {2}" -f $check.Name, (Format-Metric $cap $check.Format), $entry.reason)
                            $acceptedUsed.Add([pscustomobject]@{
                                Scene    = $row.Scene
                                Metric   = $check.Metric
                                Name     = $check.Name
                                Baseline = $check.Baseline
                                Current  = $check.Current
                                Max      = $cap
                                Format   = $check.Format
                                Reason   = $entry.reason
                                Doc      = $entry.doc
                                Label    = $status
                            })
                        } else {
                            $status = 'REGRESSION (above accepted cap)'
                            $failures.Add(("scene {0}: {1} = {2} is above its accepted cap {3} ({4}) [{5}]" -f `
                                $row.Scene,
                                $check.Name,
                                (Format-Metric $check.Current $check.Format),
                                (Format-Metric $cap $check.Format),
                                $entry.reason,
                                $entry.doc))
                        }
                    }
                }
                Write-Host ("  {0,-28} base {1,9}  now {2,9}  limit {3,-16} {4}" -f `
                    $check.Name,
                    (Format-Metric $check.Baseline $check.Format),
                    (Format-Metric $check.Current $check.Format),
                    $check.LimitText,
                    $status)
                if ($note) {
                    Write-Host ("    accepted: {0}" -f $note)
                }

                if ($check.Gate -and $check.Applicable -and -not $check.Ok -and $status -eq 'REGRESSION') {
                    $failures.Add(("scene {0}: {1} = {2} (limit {3}, baseline {4})" -f `
                        $row.Scene,
                        $check.Name,
                        (Format-Metric $check.Current $check.Format),
                        $check.LimitText,
                        (Format-Metric $check.Baseline $check.Format)))
                }
            }

            if (-not $workApplicable) {
                Write-Host ("  note: work/compose timing checks skipped; host CPU load {0:N0}% > {1}% (counters still gated)." -f `
                    $row.SystemCpuLoadPercent, $MaxCpuLoad) -ForegroundColor Yellow
            }
            if (-not $damageApplicable) {
                Write-Host "  note: baseline had no damage-tile frames, so the B3 tile percentage is not gated for this scene."
            }
            if (-not $vramApplicable) {
                Write-Host ("  note: baseline VRAM was measured with an older gauge (basis '{0}', now '{1}'): the VRAM check is n/a for this scene. Re-baseline with -Update on a release build (docs/PIPELINE-BUDGET.md)." -f `
                    $vramBasisBaseline, $VramBasis) -ForegroundColor Yellow
            } elseif ([double]$row.VramMB -lt ($vramBaseline - 0.5)) {
                Write-Host ("  note: VRAM is {0} MB below the baseline ({1} MB): the gate is a ceiling, so a decrease passes; re-baseline when convenient." -f `
                    (Format-Metric ([double]$vramBaseline - [double]$row.VramMB) '0.0'), (Format-Metric $vramBaseline '0.0'))
            }
            if ($null -eq $slotBaseline -and $null -ne $row.EncoderSlotCopiesPerFrame -and $row.EncoderSlotCopiesPerFrame -gt 0) {
                Write-Host "  note: baseline has no slotCopies row (recorded before encoder copy accounting); encoder slot-copy check is n/a." -ForegroundColor Yellow
            }
            Write-Host ("  context: damage tile-frames {0}, tiles {1}/frame, prefix hits {2}/frame ({3} layers), encoder sessions {4}, VRAM {5} MB" -f `
                $row.DamageTileFrames,
                (Format-Metric $row.DamageTilesPerFrame '0.00'),
                (Format-Metric $row.PrefixHitsPerFrame '0.00'),
                $row.PrefixLayers,
                $row.EncoderSessions,
                (Format-Metric $row.VramMB '0.0'))
            $slotText = if ($null -eq $row.EncoderSlotCopiesPerFrame) { 'n/a' } else { Format-Metric $row.EncoderSlotCopiesPerFrame '0.00' }
            Write-Host ("  encoder: slot copies {0}/frame, submits {1}/frame, VRAM encoder {2} / nv12 {3} / spare {4} MB" -f `
                $slotText,
                (Format-Metric $row.EncodeSubmitsPerFrame '0.00'),
                (Format-Metric $row.VramEncoderMB '0.0'),
                (Format-Metric $row.VramNv12MB '0.0'),
                (Format-Metric $row.VramSpareMB '0.0'))
            $loadText = if ($null -eq $row.SystemCpuLoadPercent) { 'n/a' } else { '{0:N0}%' -f $row.SystemCpuLoadPercent }
            Write-Host ("  pacing:  interval {0} ms, lagged {1}, skipped {2}/frame, layer draws {3}/frame, encodes {4}/frame, host CPU {5}" -f `
                (Format-Metric $row.FrameIntervalMs '0.00'),
                $row.LaggedFrames,
                (Format-Metric $row.SkippedFramesPerFrame '0.00'),
                (Format-Metric $row.LayerDrawsPerFrame '0.00'),
                (Format-Metric $row.EncodeSubmitsPerFrame '0.00'),
                $loadText)
        }

        $projectorRows = @($rows | Where-Object { $_.Scene -in $ProjectorKnownScenes })
        if ($projectorRows.Count -gt 0) {
            Write-Host ""
            Write-Host "Projector rows (N distinct-scene projectors; docs/archive/MEASURE-PROJECTORS.md)"
            Write-Host ("  {0,-15} {1,3} {2,3} {3,4} {4,4} {5,9} {6,9} {7,9} {8,9} {9,10} {10,7} {11,6}" -f `
                'row', 'req', 'mod', 'unav', 'idle', 'work mean', 'work p95', 'compose/f', 'prog GPU', 'preview GPU', 'ring MB', 'lagged')
            foreach ($row in $projectorRows) {
                $previewGpu = if ($null -eq $row.ProjectorComposeMeanMs) { 'n/a' } else { Format-Metric $row.ProjectorComposeMeanMs '0.000' }
                $ringMB = if ($null -eq $row.ProjectorRingMB) { 'n/a' } else { Format-Metric $row.ProjectorRingMB '0.0' }
                $idle = if ($row.ProjectorIdle) { 'yes' } else { 'no' }
                Write-Host ("  {0,-15} {1,3} {2,3} {3,4} {4,4} {5,9} {6,9} {7,9} {8,9} {9,10} {10,7} {11,6}" -f `
                    $row.Scene, $row.ProjectorRequested, $row.ProjectorModeled, $row.ProjectorUnavailable,
                    $idle,
                    (Format-Metric $row.WorkMeanMs '0.00'), (Format-Metric $row.WorkP95Ms '0.00'),
                    (Format-Metric $row.ComposePassesPerFrame '0.00'), (Format-Metric $row.ComposeGpuMeanMs '0.00'),
                    $previewGpu, $ringMB, $row.LaggedFrames)
            }
            Write-Host "  ring MB is the engine's ring allocation computed from published metadata (structural), not process VRAM; use tools/gpu-probe.ps1 for the process counters."
            if (@($projectorRows | Where-Object { $_.ProjectorUnavailable -gt 0 }).Count -gt 0) {
                Write-Host "  Rows with unav > 0 are partial models: the scene:{name}/multiview targets are not in this build. Do not read them as the cost of N projectors." -ForegroundColor Yellow
            }
        }

        Write-Host ""
        if ($acceptedUsed.Count -gt 0) {
            Write-Host ("ACCEPTED ({0}):" -f $acceptedUsed.Count)
            foreach ($a in $acceptedUsed) {
                Write-Host ("  scene {0}: {1} = {2} (accepted cap {3}, baseline {4}) - {5} [{6}]" -f `
                    $a.Scene, $a.Name, (Format-Metric $a.Current $a.Format), (Format-Metric $a.Max $a.Format),
                    (Format-Metric $a.Baseline $a.Format), $a.Reason, $a.Doc)
            }
            Write-Host "  Accepted entries are documented, capped trades (docs/PIPELINE-BUDGET.md); the check is not disabled."
        }
        $measuredScenes = @($rows | Where-Object { $_.Scene -notin $ProjectorKnownScenes } | ForEach-Object { $_.Scene })
        $unusedAccepted = @($acceptedEntries | Where-Object {
            $e = $_
            ($measuredScenes -contains $e.scene) -and
            -not ($acceptedUsed | Where-Object { $_.Scene -eq $e.scene -and $_.Metric -eq $e.metric })
        })
        if ($unusedAccepted.Count -gt 0) {
            Write-Host ("  note: accepted entries not needed in this run: {0}" -f (($unusedAccepted | ForEach-Object { "$($_.scene)/$($_.metric)" }) -join ', ')) -ForegroundColor Yellow
        }
        if ($failures.Count -gt 0) {
            Write-Host ("REGRESSIONS ({0}):" -f $failures.Count) -ForegroundColor Red
            foreach ($failure in $failures) {
                Write-Host ("  {0}" -f $failure) -ForegroundColor Red
            }
            Write-Host ""
            Write-Host "FAIL: pipeline budget regressed."
            Write-Host "Do not lower the baseline to pass; prove the change against docs/GPU-BUDGET.md,"
            Write-Host "or record it as an accepted trade (max + reason + docs marker; docs/PIPELINE-BUDGET.md)."
            Write-Host ("Ran {0} scene(s) in {1:N1} s." -f $rows.Count, $totalSw.Elapsed.TotalSeconds)
            $exitCode = 2
        } else {
            $acceptedText = if ($acceptedUsed.Count -gt 0) { ' ({0} accepted)' -f $acceptedUsed.Count } else { '' }
            Write-Host ("PASS: no unaccepted regressions in {0} scene(s){1}; ran in {2:N1} s." -f `
                $rows.Count, $acceptedText, $totalSw.Elapsed.TotalSeconds)
            $exitCode = 0
        }
    }
} catch {
    Write-Host ""
    Write-Host ("pipeline-budget: error: {0}" -f $_.Exception.Message) -ForegroundColor Red
    $exitCode = 1
}

exit $exitCode
