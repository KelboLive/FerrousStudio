# bench-all.ps1 -- one command for the measurable suite (Quick / Full / Soak).
#
# Runs the existing measurement tools in a fixed order, serializes them (only one Ferrous
# process at a time), reads their schema-versioned JSON results (`--json` / `-Json`) and writes
# one machine-readable result plus a Markdown report. It is a GATE: exit 0 only when every
# executed phase passes.
#
# Source of truth: every phase reads a result document, not prose. The two exceptions are the Qt
# preview cadence and soak-av, which have no JSON of their own yet (they still parse their
# log/report). The schemas consumed here:
#   render_bench       ferrous.render-bench v1        (--json, one file per scene x run)
#   vertical-cost      ferrous.vertical-cost v1       (-Json)
#   gpu-encode-budget  ferrous.gpu-encode-budget v1   (-Json)
#   soak-link          ferrous.soak-link v1           (report.json beside report.txt)
# The human text (render_bench's console lines, each tool's table, report.txt) stays in
# logs\<stamp>\ for people; nothing here re-parses it.
#
# Phases and what each one really measures:
#
#   Quick  render_bench  7 scenes at "<MeasureSec> gpu --warmup <WarmupSec> --json <file>":
#                        light, static, filters, heavy, 4k, encode, studio. The per-scene row
#                        (work mean/p95/p99/max, frame interval, lagged, compose GPU, passes,
#                        copies, read-backs, sessions, VRAM) comes from ferrous.render-bench v1;
#                        each run's `--json` file is kept under logs\<stamp>\ and listed in the
#                        run JSON. Gated against this tool's baseline -- NOT against
#                        tools/pipeline-budget-baseline.json.
#   Quick  pipeline_budget  full six-scene gate via tools/pipeline-budget.ps1. Its exit code
#                        and its final PASS/REGRESSIONS summary are the gate; the tool owns
#                        the comparison logic and its own machine-specific baseline.
#   Quick  preview        `ferrous_qt.exe --bench` (8 s, its own moving Test Pattern fixture)
#                        with FERROUS_PERF_LOG=1. Parses `[qml] compositor fps N` and
#                        `[shared-preview-stats] path=... fps=... frames=... gen=...`.
#                        Gates: compositor fps <= 1.15 x ring fps (AUDIT-PREVIEW C1), and the
#                        ring's frame counter must advance through the run (C2 must not freeze).
#
#   Full   adds vertical_cost  tools/vertical-cost.ps1 -Scene animated -Seconds 20 -OutDir ...
#                        -Json ... Reads ferrous.vertical-cost v1: the three states' 3D
#                        avg/max, H-live/V-frames, the engine's vertical canvas ms and the
#                        verdict. Exit 2 ("not measured") is INVALID, never a regression.
#   Full   adds encode_budget  tools/gpu-encode-budget.ps1 -Rows nvenc,x264 -Seconds 40
#                        -OutDir ... -WorkDir ... -Json ... Reads ferrous.gpu-encode-budget v1
#                        rows[] (valid, d3d/VideoEncode, engineSessions, soakResult). Exit 1 =
#                        INVALID rows (gate); exit 2 = setup error.
#   Full   adds link_soak      tools/soak-link.ps1 -Minutes 2 -Codec jpeg85 -Keep -Json ...
#                        Reads ferrous.soak-link v1 (checks[], numbers.handoff/queue/audio,
#                        verdict) and first validates it against the run it was asked for
#                        (run.{minutes,seconds}, the audio denominator's wall span); a document
#                        that describes another/shorter run is re-read once, then fails the phase.
#                        report.txt stays as the human evidence.
#
#   Soak   adds soak_av     tools/soak-av.ps1 -Shell qt -Exe ui-qt\build\ferrous_qt.exe
#                        -Minutes 30 (+ -HidePanel when this run was asked for one). Parses
#                        <Output>.report.txt: duration, frames vs expected, PTS gaps, A/V
#                        delta, host-quiet and RESULT:.
#
# Usage:
#   pwsh -File tools/bench-all.ps1                       # Quick, 3 runs, 10 s measured
#   pwsh -File tools/bench-all.ps1 -Mode Full            # + vertical, encode rows, 2 min Link
#   pwsh -File tools/bench-all.ps1 -Mode Soak            # Full + the 30 min A/V recording
#   pwsh -File tools/bench-all.ps1 -Runs 1 -MeasureSec 5 # cheap smoke of the harness itself
#   pwsh -File tools/bench-all.ps1 -DryRun               # print the plan, execute nothing
#   pwsh -File tools/bench-all.ps1 -UpdateBaseline       # record this machine's baseline
#   pwsh -File tools/bench-all.ps1 -AllowMachineChange   # compare across a GPU/driver change
#   pwsh -File tools/bench-all.ps1 -Pending preview      # preview's threshold is reported PENDING
#
# Exit codes:
#   0  PASS -- every executed phase passed (or -DryRun printed the plan); a PENDING phase never
#              fails the run
#   1  FAIL -- a phase hit a gate threshold (render_bench/work, preview cadence, Link, soak)
#   2  error -- missing binary, build failed, another ferrous_qt is running, bad config
#               (including an unknown -Pending phase name)
#   3  INVALID -- the host was busy, or a phase could not produce a valid measurement
#                 (e.g. vertical-cost never showed the engine ring, soak RESULT: INVALID)
#
# -Pending <phase[,phase]> explicitly pends phases: they still run and their numbers are
# recorded, but the threshold outcome is PENDING instead of PASS/FAIL and never fails the run.
# The final line always carries `pending=<names|none>`. Never use it for a release run.
#
# Isolation: every app launch gets a fresh profile/config/log directory under -OutDir (never
# the user profile), --theme graphite and the same --window-size. render_bench builds its own
# scenes; soak-av's Qt mode records the engine default scene (the shell has no scene argv).
#
# tools/gpu-probe.ps1 is deliberately NOT automated: it is a key-marked, interactive probe
# (you press I/H/D/C/O/Q in its console). Automating it would only sample the idle desktop.
# Run it by hand when you need per-phase GPU attribution; see docs/BENCH-AUTOMATION.md.

#Requires -Version 7.0

[CmdletBinding()]
param(
    # Quick = render_bench matrix + pipeline-budget + preview bench.
    # Full  = Quick + vertical-cost + gpu-encode-budget + a 2-minute Link soak.
    # Soak  = Full + the A/V recording soak (30 minutes by default).
    [ValidateSet('Quick', 'Full', 'Soak')]
    [string]$Mode = 'Quick',

    # Runs per render_bench scene and per preview bench; the median row is kept.
    # 1..5 to match tools/pipeline-budget.ps1's own -Runs range.
    [ValidateRange(1, 5)]
    [int]$Runs = 3,

    # Warm-up seconds: passed to render_bench as `--warmup` (its internal pre-counter sleep)
    # and dropped from the preview bench's samples. Same value for every phase.
    [ValidateRange(0, 60)]
    [int]$WarmupSec = 3,

    # Measured seconds for render_bench, forwarded to pipeline-budget as -Seconds. The preview
    # bench is fixed at 8 s by `--bench` itself; the encode rows keep their 40 s sampling window.
    [ValidateRange(1, 120)]
    [int]$MeasureSec = 10,

    # Result folder: run-<utcstamp>-<gitsha>.json / .md, logs, and (unless -Baseline) the
    # baseline.json. Relative paths resolve against the repository root.
    [string]$OutDir = 'ui-qt\build\bench',

    # Baseline document. Default: <OutDir>\baseline.json.
    [string]$Baseline = '',

    # Re-record the baseline from this run. Prints a warning: a baseline change is a product
    # decision, not a way to make a regression pass.
    [switch]$UpdateBaseline,

    # Print every command, the result documents it reads, and the baseline path; execute nothing.
    # No nvidia-smi, no cargo, no git, no app. Works while a soak is running.
    [switch]$DryRun,

    # Do not build. Every required binary must already exist.
    [switch]$NoRebuild,

    # Proceed even though another ferrous_qt.exe is running (it holds the single-instance lock
    # and the global recording hotkey; the measurement will be noisy and possibly wrong).
    [switch]$AllowRunning,

    # Compare against a baseline recorded on different hardware. Without this, a machine-key
    # mismatch prints "not comparable" and the baseline-relative checks are skipped, not failed.
    [switch]$AllowMachineChange,

    # Explicitly pend phases. A listed phase still runs and its measured numbers are recorded,
    # but its threshold outcome is reported PENDING instead of PASS/FAIL (one of: render_bench,
    # pipeline_budget, preview, vertical_cost, encode_budget, link_soak, soak_av; comma list).
    # PENDING never fails the run. Never use this for a release run.
    [string[]]$Pending = @(),

    # Keep the per-run profile/config directories (default: removed after the run).
    [switch]$KeepTemp,

    # Link soak length for -Mode Full (the documented first pass is 2 minutes).
    [ValidateRange(1, 120)]
    [int]$LinkMinutes = 2,

    # A/V soak length for -Mode Soak (the product gate is a 30-minute record).
    [ValidateRange(1, 600)]
    [int]$AvMinutes = 30,

    # Close this Qt panel once the startup layout is applied, for the A/V soak
    # (`soak-av -HidePanel <name>`, e.g. "preview": an unshown preview must not compose).
    # Empty = show every panel. Qt only; the soak-av argument is a Qt-shell flag.
    [string]$HidePanel = '',

    # Window client size for every Qt launch. --window-size is client pixels (main.cpp).
    [string]$WindowSize = '1440x725',

    # Theme for every Qt launch: graphite|glass|broadcast.
    [ValidateSet('graphite', 'glass', 'broadcast')]
    [string]$Theme = 'graphite',

    # Qt runtime bin directory added to PATH for the shell (windeployqt layout, docs/QT-CI.md).
    [string]$QtBinDir = 'D:\Qt\6.8.3\msvc2022_64\bin',

    # Tool overrides. Empty = resolve from PATH.
    [string]$CargoExe = '',
    [string]$PwshExe = ''
)

$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv
[Threading.Thread]::CurrentThread.CurrentUICulture = $inv

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

# ===========================================================================
# THRESHOLD TABLE -- every gate number in this tool lives here and nowhere else.
# Change a number here, not at a call site. Absolute limits are the tool's own
# contract (AUDIT-PREVIEW / AUDIT-ENCODE / AUDIT-LINK / GPU-BUDGET); the *rise*
# allowances are the documented run-to-run noise, not optimisations.
# ===========================================================================
$script:T = [ordered]@{
    # render_bench (Quick). A scene's median work mean may rise by this much before the gate
    # fails; AUDIT-ENCODE §D and PLAN-STUDIO-RENDER measure ±5 % run-to-run on this box.
    RenderWorkMeanRisePct  = 5.0
    # Extra per-frame passes/copies/read-backs tolerated against the baseline. 0 = any new
    # pass/copy/read-back in a scene fails (same rule as pipeline-budget's counters).
    RenderCounterSlack     = 0.0
    # The work/compose checks are skipped (reported n/a, counters still gated) when the host
    # is busier than this -- exactly pipeline-budget's -MaxCpuLoad default.
    RenderMaxCpuLoadPct    = 25

    # Preview (Quick). AUDIT-PREVIEW C1/C2 acceptance: presents per painted frame <= 1.15.
    # A build before the C1 fix reports ~2.0 and fails here *by design*.
    PreviewRatioMax        = 1.15
    # A ring publish counter that does not move for more than this many consecutive 250 ms
    # stats samples is "frozen" (the C2 cadence regression).
    PreviewFrozenPairsMax  = 2
    # Minimum measured samples after warm-up. Fewer means the run cannot be judged.
    PreviewMinSamples      = 3

    # Vertical preview (Full). GPU-BUDGET: per-run counter noise is ±2 pp; the engine's own
    # compose time is the stable number and may rise by 5 %.
    Vertical3dRisePp       = 2.0
    VerticalMsRisePct      = 5.0

    # Encode rows (Full). Same ±2 pp counter noise for the app's 3D engine instance.
    Encode3dRisePp         = 2.0

    # Link soak (Full). Enforced limits are tools/soak-link.ps1's own defaults; the advisory
    # line is AUDIT-LINK §3's "investigate if" bound on loopback.
    LinkP95Ms              = 250
    LinkMaxMs              = 500
    LinkP95AdvisoryMs      = 60
    LinkMaxAdvisoryMs      = 120

    # Host-quiet guard (preflight and soak-av's rule): a sample is busy above 60 % 3D or
    # encoder; a sustained stretch is >= 6 of the 10 sampled seconds.
    BusyGpuPct             = 60
    BusySampleSeconds      = 10
    BusySamplesMin         = 6
}

# Per-phase process timeouts (seconds). Generous on purpose: a timeout is an error, not a
# measurement, and the full suite pays for a cold DLL load once.
$script:Limits = [ordered]@{
    Build             = 1800
    RenderBench       = 300
    PipelineBudget    = 2400
    Preview           = 120
    VerticalCost      = 900
    EncodeBudget      = 1800
    LinkSoak          = 900
    SoakAvBase        = 900     # plus AvMinutes * 60
    PreflightGpu      = 60
}

# render_bench scenes. 'studio' is not in pipeline-budget's six-scene set; the matrix runs it
# here because it is the reference row for the studio-mode work (AUDIT-ENCODE A1/B4).
$script:RenderScenes = @('light', 'static', 'filters', 'heavy', '4k', 'encode', 'studio')

# `--bench` exits after 8 s (Main.qml's bench timer). The preview phase is therefore 8 s.
$script:PreviewBenchSeconds = 8

# Phase names -Pending accepts (the order the suite runs them). A listed phase still runs, but
# its threshold outcome is PENDING and never fails the run.
$script:PhaseNames = @('render_bench', 'pipeline_budget', 'preview', 'vertical_cost', 'encode_budget', 'link_soak', 'soak_av')

# `pwsh -File` passes `-Pending a,b` as one token; split it, and reject a typo before anything
# runs (a misspelt phase must not silently leave a gate armed).
$Pending = @($Pending | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$unknownPending = @($Pending | Where-Object { $script:PhaseNames -notcontains $_ })
if ($unknownPending.Count -gt 0) {
    Write-Host ("bench-all: error: unknown -Pending phase(s): {0}" -f ($unknownPending -join ', ')) -ForegroundColor Red
    Write-Host ("  known phases: {0}" -f ($script:PhaseNames -join ', '))
    exit 2
}
$script:PendingPhases = @($Pending | ForEach-Object { $_.ToLowerInvariant() } | Select-Object -Unique)   # requested (canonical case)
$script:PendedPhases = [System.Collections.Generic.List[string]]::new()   # actually pended (ran)
$script:PendingNotes = [System.Collections.Generic.List[string]]::new()   # what would have gated
$script:CurrentPhase = ''
$script:PhasePended = $false

$script:Failures = [System.Collections.Generic.List[string]]::new()
$script:Invalid = [System.Collections.Generic.List[string]]::new()
$script:PhaseResults = [ordered]@{}

# ===========================================================================
# Small helpers
# ===========================================================================
function Format-Num($Value, [string]$Format = '0.00') {
    if ($null -eq $Value) { return 'n/a' }
    return ([double]$Value).ToString($Format, $inv)
}

function Round-Metric([double]$Value, [int]$Digits) {
    return [Math]::Round($Value, $Digits, [MidpointRounding]::AwayFromZero)
}

function To-Double([string]$Text) {
    return [double]::Parse($Text, [Globalization.NumberStyles]::Float, $inv)
}

function Get-Median([double[]]$Values) {
    if ($null -eq $Values -or $Values.Count -eq 0) { return $null }
    $sorted = @($Values | Sort-Object)
    $mid = [int][Math]::Floor($sorted.Count / 2)
    if ($sorted.Count % 2 -eq 1) { return [double]$sorted[$mid] }
    return ([double]$sorted[$mid - 1] + [double]$sorted[$mid]) / 2.0
}

# One argv token for a ProcessStartInfo.Arguments string. Values are engine paths and
# numbers only; nothing here is ever evaluated as code.
function Quote-Arg([string]$Value) {
    if ($Value -match '[\s"]') { return '"' + ($Value -replace '"', '\"') + '"' }
    return $Value
}

function Get-FullPath([string]$Path, [string]$Base = $RepoRoot) {
    if ([IO.Path]::IsPathRooted($Path)) { return [IO.Path]::GetFullPath($Path) }
    return [IO.Path]::GetFullPath((Join-Path $Base $Path))
}

# git HEAD is read from .git directly so -DryRun spawns nothing and a worktree (where .git is
# a file with `gitdir:`) resolves too. Short (12 hex) SHA, or 'unknown'.
function Get-GitShortSha([string]$Root) {
    try {
        $gitPath = Join-Path $Root '.git'
        $gitDir = $null
        if (Test-Path -LiteralPath $gitPath -PathType Leaf) {
            $line = [string](Get-Content -LiteralPath $gitPath -TotalCount 1)
            if ($line -match '^gitdir:\s*(.+)$') {
                $target = $Matches[1].Trim()
                $gitDir = if ([IO.Path]::IsPathRooted($target)) { $target } else { [IO.Path]::GetFullPath((Join-Path $Root $target)) }
            }
        } elseif (Test-Path -LiteralPath $gitPath -PathType Container) {
            $gitDir = (Resolve-Path -LiteralPath $gitPath).Path
        }
        if (-not $gitDir) { return 'unknown' }

        # A worktree's refs live in the common dir named by `commondir`.
        $refRoot = $gitDir
        $commonFile = Join-Path $gitDir 'commondir'
        if (Test-Path -LiteralPath $commonFile) {
            $common = [string](Get-Content -LiteralPath $commonFile -TotalCount 1)
            $common = $common.Trim()
            if ($common -and $common -ne '.') {
                $refRoot = [IO.Path]::GetFullPath((Join-Path $gitDir $common))
            }
        }

        $headFile = Join-Path $gitDir 'HEAD'
        if (-not (Test-Path -LiteralPath $headFile)) { return 'unknown' }
        $head = [string](Get-Content -LiteralPath $headFile -TotalCount 1)
        $head = $head.Trim()
        if (-not $head) { return 'unknown' }
        if ($head -match '^[0-9a-fA-F]{40}$') { return $head.Substring(0, 12) }

        if ($head -match '^ref:\s*(.+)$') {
            $ref = $Matches[1].Trim()
            $refFile = Join-Path $refRoot ($ref -replace '/', '\')
            $sha = $null
            if (Test-Path -LiteralPath $refFile) {
                $sha = ([string](Get-Content -LiteralPath $refFile -TotalCount 1)).Trim()
            } else {
                $packed = Join-Path $refRoot 'packed-refs'
                if (Test-Path -LiteralPath $packed) {
                    $pattern = '^([0-9a-fA-F]{40})\s+' + [regex]::Escape($ref) + '$'
                    $hit = Select-String -LiteralPath $packed -Pattern $pattern -ErrorAction SilentlyContinue |
                        Select-Object -First 1
                    if ($hit) { $sha = $hit.Matches[0].Groups[1].Value }
                }
            }
            if ($sha -and $sha -match '^[0-9a-fA-F]{40}$') { return $sha.Substring(0, 12) }
        }
    } catch { }
    return 'unknown'
}

function Write-Utf8([string]$Path, [string]$Text) {
    $dir = Split-Path -Parent $Path
    if ($dir -and -not (Test-Path -LiteralPath $dir)) {
        New-Item -ItemType Directory -Path $dir -Force | Out-Null
    }
    [IO.File]::WriteAllText($Path, $Text, $Utf8NoBom)
}

function Add-Failure([string]$Text) {
    if ($script:PhasePended) {
        $script:PendingNotes.Add(("[{0}] {1}" -f $script:CurrentPhase, $Text))
        Write-Host ("  PENDING: {0}" -f $Text) -ForegroundColor DarkYellow
        return
    }
    $script:Failures.Add($Text)
    Write-Host ("  FAIL: {0}" -f $Text) -ForegroundColor Red
}

function Add-Invalid([string]$Text) {
    if ($script:PhasePended) {
        $script:PendingNotes.Add(("[{0}] INVALID: {1}" -f $script:CurrentPhase, $Text))
        Write-Host ("  PENDING: {0}" -f $Text) -ForegroundColor DarkYellow
        return
    }
    $script:Invalid.Add($Text)
    Write-Host ("  INVALID: {0}" -f $Text) -ForegroundColor Yellow
}

# Marks which phase's Add-Failure/Add-Invalid calls belong to. A phase listed in -Pending records
# its threshold outcome as PENDING (kept as a note and in the phase status) instead of gating.
function Set-PhaseGate([string]$Name) {
    $script:CurrentPhase = $Name
    $script:PhasePended = $script:PendingPhases -contains $Name
    if ($script:PhasePended) {
        Write-Host ("  [pending] {0}: explicitly pended by -Pending; the numbers are kept, the threshold is not gated" -f $Name) -ForegroundColor DarkYellow
    }
}

function Add-Phase([string]$Name, [string]$Status, [double]$Seconds, [string]$Log, $Data, [string]$Detail = '') {
    $pended = $script:PendingPhases -contains $Name
    if ($pended) {
        $Status = 'PENDING'
        if (-not $script:PendedPhases.Contains($Name)) { $script:PendedPhases.Add($Name) }
        $Detail = if ($Detail) { "$Detail; explicitly pended by -Pending" } else { 'explicitly pended by -Pending' }
    }
    $script:PhaseResults[$Name] = [ordered]@{
        status  = $Status
        pending = $pended
        seconds = $Seconds
        log     = $Log
        detail  = $Detail
        data    = $Data
    }
    $color = switch ($Status) {
        'PASS' { 'Green' }
        'FAIL' { 'Red' }
        'INVALID' { 'Yellow' }
        'PENDING' { 'DarkYellow' }
        default { 'Gray' }
    }
    Write-Host ("  [{0}] {1} ({2:N1} s){3}" -f $Status, $Name, $Seconds, $(if ($Detail) { " -- $Detail" } else { '' })) -ForegroundColor $color
}

# ===========================================================================
# Child-process runner: one call = one process, captured, timed, optionally killed.
# The environment is passed explicitly, so no FERROUS_* value leaks from this
# script into a phase that must not have it (e.g. FERROUS_PERF_LOG).
# ===========================================================================
function Invoke-Captured {
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [string[]]$Arguments = @(),
        [string]$LogPath = '',
        [hashtable]$EnvironmentOverrides = @{},
        [int]$TimeoutSec = 300,
        [string]$PriorityClass = '',
        [string]$WorkingDirectory = $RepoRoot
    )

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.Arguments = (($Arguments | ForEach-Object { Quote-Arg $_ }) -join ' ')
    $psi.WorkingDirectory = $WorkingDirectory
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $psi.StandardOutputEncoding = [Text.Encoding]::UTF8
    $psi.StandardErrorEncoding = [Text.Encoding]::UTF8
    foreach ($key in $EnvironmentOverrides.Keys) {
        # Windows environment names are case-insensitive; reuse the inherited spelling so the
        # child does not end up with both "Path" and "PATH".
        $existing = @($psi.Environment.Keys | Where-Object { $_ -ieq [string]$key }) | Select-Object -First 1
        $targetKey = if ($existing) { $existing } else { [string]$key }
        $psi.Environment[$targetKey] = [string]$EnvironmentOverrides[$key]
    }

    $sw = [Diagnostics.Stopwatch]::StartNew()
    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    [void]$proc.Start()
    if ($PriorityClass) {
        # Same idea as pipeline-budget: a High-priority bench is less disturbed by the desktop.
        try { $proc.PriorityClass = $PriorityClass } catch { }
    }
    $outTask = $proc.StandardOutput.ReadToEndAsync()
    $errTask = $proc.StandardError.ReadToEndAsync()

    $timedOut = $false
    if (-not $proc.WaitForExit($TimeoutSec * 1000)) {
        $timedOut = $true
        Write-Host ("  timeout after {0} s; stopping pid {1}" -f $TimeoutSec, $proc.Id) -ForegroundColor Yellow
        try { $proc.Kill($true) } catch { try { $proc.Kill() } catch { } }
        [void]$proc.WaitForExit(10000)
    }

    $stdout = ''
    $stderr = ''
    try { $stdout = $outTask.GetAwaiter().GetResult() } catch { }
    try { $stderr = $errTask.GetAwaiter().GetResult() } catch { }
    $code = $null
    try { if ($proc.HasExited) { $code = $proc.ExitCode } } catch { }
    $sw.Stop()

    $text = ($stdout + "`n" + $stderr)
    if ($LogPath) {
        $header = ("# command: `"{0}`" {1}`n# cwd: {2}`n# exit: {3}  timedOut: {4}  seconds: {5}`n`n" -f
            $FilePath, $psi.Arguments, $WorkingDirectory, $code, $timedOut, (Format-Num $sw.Elapsed.TotalSeconds '0.00'))
        Write-Utf8 $LogPath ($header + $text)
    }
    $proc.Dispose()

    return [pscustomobject]@{
        ExitCode = $code
        TimedOut = $timedOut
        Seconds  = [Math]::Round($sw.Elapsed.TotalSeconds, 2)
        StdOut   = $stdout
        StdErr   = $stderr
        Text     = $text
        Log      = $LogPath
    }
}

# ===========================================================================
# Host / GPU preflight
# ===========================================================================
# Host CPU load, sampled twice (same shape as tools/pipeline-budget.ps1). Used to mark a
# work/compose timing comparison n/a on a busy desktop; the counter checks still gate.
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
    try { $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop } catch { }
    try { $cpu = Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1 } catch { }

    $osText = [Environment]::OSVersion.VersionString
    $osBuild = [Environment]::OSVersion.Version.Build.ToString($inv)
    if ($os) {
        $osText = ("{0} {1}" -f $os.Caption, $os.BuildNumber).Trim()
        $osBuild = [string]$os.BuildNumber
    }
    return [pscustomobject]@{
        Machine = if ($env:COMPUTERNAME) { $env:COMPUTERNAME } else { 'unknown' }
        Os      = $osText
        OsBuild = $osBuild
        Cpu     = if ($cpu) { $cpu.Name.Trim() } else { 'unknown' }
    }
}

# GPU name/driver from nvidia-smi (the same source as the utilisation guard), falling back to
# the Win32 adapter list when nvidia-smi is absent.
function Get-GpuIdentity([string]$NvidiaSmi) {
    if ($NvidiaSmi) {
        try {
            $line = @(& $NvidiaSmi --query-gpu=name,driver_version,memory.total --format=csv,noheader 2>$null) |
                Where-Object { $_ } | Select-Object -First 1
            if ($line -and $line -match '^\s*(?<name>.+?),\s*(?<driver>[^,]+?),\s*(?<mem>[0-9]+)\s*MiB\s*$') {
                return [pscustomobject]@{
                    Name      = $Matches['name'].Trim()
                    Driver    = $Matches['driver'].Trim()
                    MemoryMB  = [int]$Matches['mem']
                    Source    = 'nvidia-smi'
                }
            }
        } catch { }
    }
    try {
        $adapters = @(Get-CimInstance Win32_VideoController -ErrorAction Stop | Where-Object { $_.Name })
        $virtual = 'Microsoft Basic|Remote|Parsec|Virtual|Meta|Oculus|Idd'
        $physical = @($adapters | Where-Object { $_.Name -notmatch $virtual })
        if ($physical.Count -eq 0) { $physical = @($adapters) }
        $gpu = $physical | Select-Object -First 1
        if ($gpu) {
            return [pscustomobject]@{
                Name     = [string]$gpu.Name
                Driver   = if ($gpu.DriverVersion) { [string]$gpu.DriverVersion } else { 'unknown' }
                MemoryMB = $null
                Source   = 'Win32_VideoController'
            }
        }
    } catch { }
    return [pscustomobject]@{ Name = 'unknown'; Driver = 'unknown'; MemoryMB = $null; Source = 'none' }
}

# ~10 s of nvidia-smi samples. Same rule as tools/soak-av.ps1's host guard: >60 % 3D (or
# encoder) is busy; a sustained stretch (>= BusySamplesMin of the samples) invalidates a run.
function Get-HostBusySample {
    param([string]$NvidiaSmi, [int]$Seconds = 10)
    $result = [ordered]@{
        available    = $false
        samples      = 0
        busySamples  = 0
        gpuMax       = $null
        encoderMax   = $null
        longestBusy  = 0
        busy         = $false
        note         = ''
    }
    if (-not $NvidiaSmi) {
        $result.note = 'nvidia-smi not found; the host-quiet guard is off'
        return [pscustomobject]$result
    }
    $samples = [System.Collections.Generic.List[object]]::new()
    for ($i = 0; $i -lt $Seconds; $i++) {
        $line = ''
        try {
            $line = @(& $NvidiaSmi --query-gpu=utilization.gpu,utilization.encoder --format=csv,noheader,nounits 2>$null) |
                Where-Object { $_ } | Select-Object -First 1
        } catch { }
        if ($line -match '^\s*(?<gpu>\d+)\s*,\s*(?<enc>\d+)\s*$') {
            $samples.Add([pscustomobject]@{ gpu = [int]$Matches['gpu']; enc = [int]$Matches['enc'] })
        }
        if ($i -lt ($Seconds - 1)) { Start-Sleep -Milliseconds 1000 }
    }
    if ($samples.Count -eq 0) {
        $result.note = 'nvidia-smi produced no usable sample; the guard is off'
        return [pscustomobject]$result
    }
    $result.available = $true
    $result.samples = $samples.Count
    $result.gpuMax = ($samples | Measure-Object -Property gpu -Maximum).Maximum
    $result.encoderMax = ($samples | Measure-Object -Property enc -Maximum).Maximum

    $busy = 0
    $longest = 0
    $run = 0
    foreach ($sample in $samples) {
        if ($sample.gpu -gt $script:T.BusyGpuPct -or $sample.enc -gt $script:T.BusyGpuPct) {
            $busy++
            $run++
            if ($run -gt $longest) { $longest = $run }
        } else {
            $run = 0
        }
    }
    $result.busySamples = $busy
    $result.longestBusy = $longest
    $result.busy = ($busy -ge $script:T.BusySamplesMin)
    if (-not $result.busy) {
        $result.note = ("{0} of {1} samples above {2}% (longest {3} s)" -f
            $busy, $samples.Count, $script:T.BusyGpuPct, $longest)
    } else {
        $result.note = ("{0} of {1} samples above {2}% (longest {3} s): another process is using the GPU" -f
            $busy, $samples.Count, $script:T.BusyGpuPct, $longest)
    }
    return [pscustomobject]$result
}

# ===========================================================================
# JSON helpers -- the tool result documents are the source of truth.
# A missing required field is schema drift and throws; a present null stays null
# (an unmeasured number is never coerced to 0).
# ===========================================================================
function Get-JsonValue($Document, [string]$Path) {
    $current = $Document
    foreach ($part in $Path.Split('.')) {
        if ($null -eq $current) { return $null }
        if ($current -is [System.Collections.IDictionary]) {
            if (-not $current.Contains($part)) { return $null }
            $current = $current[$part]
        } elseif ($null -ne $current.PSObject -and $null -ne $current.PSObject.Properties[$part]) {
            $current = $current.$part
        } else {
            return $null
        }
    }
    return $current
}

function Get-JsonNumber($Document, [string]$Path, [string]$Who) {
    $value = Get-JsonValue $Document $Path
    if ($null -eq $value) {
        throw ("{0}: JSON field '{1}' is missing (schema drift?)" -f $Who, $Path)
    }
    return [double]$value
}

function Get-JsonNumberOrNull($Document, [string]$Path) {
    $value = Get-JsonValue $Document $Path
    if ($null -eq $value) { return $null }
    return [double]$value
}

function Read-ToolJson {
    param([string]$Path, [string]$Schema, [string]$Who)
    if (-not (Test-Path -LiteralPath $Path)) {
        throw ("{0} wrote no JSON result at {1} (expected schema {2})" -f $Who, $Path, $Schema)
    }
    try {
        $doc = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    } catch {
        throw ("{0} JSON is not valid JSON: {1} ({2})" -f $Who, $Path, $_.Exception.Message)
    }
    if ($null -eq $doc -or $null -eq $doc.PSObject.Properties['schema'] -or [string]$doc.schema -ne $Schema) {
        throw ("{0} JSON has an unexpected schema (expected {1}): {2}" -f $Who, $Schema, $Path)
    }
    $version = Get-JsonValue $doc 'version'
    if ($null -ne $version -and [int]$version -ne 1) {
        throw ("{0} JSON has an unsupported version {1}: {2}" -f $Who, $version, $Path)
    }
    return $doc
}

# ===========================================================================
# render_bench (schema ferrous.render-bench v1, written by `--json <path>`)
# The console header / `compose GPU` / `pipe/frame` lines stay in the text log for
# people; every number below comes from the JSON:
#   frame.intervalMs.{mean,sd,p99,max,over25ms}    frame.workMs.{mean,p95,p99,max}
#   frame.lagged                                   composeGpuMs.{meanMs,p95Ms,maxMs,samples}
#   pipe.available / pipe.frames                   pipe.passesPerFrame.{compose,filter,nv12,sourceNv12,total}
#   pipe.layerDrawsPerFrame                        pipe.copiesPerFrame.{canvas,slot,repeat}
#   pipe.readbacksPerFrame.{total,bgra}            pipe.vpBlitsPerFrame / pipe.encodeSubmitsPerFrame
#   pipe.sessions / pipe.vramMB.total              studio.{held,previewGpuMs} (studio scene only)
# The row's property names are this tool's own (ferrous.bench-all.baseline v1 keys), so an
# existing baseline keeps comparing; the mapping is the left-hand side of the return below.
# ===========================================================================
function ConvertFrom-RenderBenchJson {
    param([string]$Path, [string]$Scene, [string]$LogPath)

    if (-not (Test-Path -LiteralPath $Path)) {
        throw ("render_bench {0}: no JSON result at {1}; rebuild it (cargo build --release -p ferrous-engine --example render_bench) and see {2}" -f
            $Scene, $Path, $LogPath)
    }
    $doc = Read-ToolJson -Path $Path -Schema 'ferrous.render-bench' -Who 'render_bench'
    $who = "render_bench $Scene"
    if ((Get-JsonValue $doc 'pipe.available') -ne $true) {
        throw ("{0}: pipe.available is false (render thread not sampling); {1}" -f $who, $Path)
    }
    $sceneName = Get-JsonValue $doc 'scene'
    $sessions = Get-JsonValue $doc 'pipe.sessions'
    $slotCopies = Get-JsonValue $doc 'pipe.copiesPerFrame.slot'
    $studioHeld = Get-JsonValue $doc 'studio.held'
    return [pscustomobject]@{
        Scene                = if ($sceneName) { [string]$sceneName } else { $Scene }
        Json                 = $Path
        Log                  = $LogPath
        Renderer             = [string](Get-JsonValue $doc 'renderer')
        WarmupSec            = Get-JsonNumberOrNull $doc 'warmupSec'
        MeasureSec           = Get-JsonNumberOrNull $doc 'measureSec'
        FrameSamples         = Get-JsonNumberOrNull $doc 'frames'
        WorkMeanMs           = Get-JsonNumber $doc 'frame.workMs.mean' $who
        WorkP95Ms            = Get-JsonNumber $doc 'frame.workMs.p95' $who
        WorkP99Ms            = Get-JsonNumber $doc 'frame.workMs.p99' $who
        WorkMaxMs            = Get-JsonNumber $doc 'frame.workMs.max' $who
        ComposeGpuMeanMs     = Get-JsonNumber $doc 'composeGpuMs.meanMs' $who
        ComposeGpuP95Ms      = Get-JsonNumber $doc 'composeGpuMs.p95Ms' $who
        ComposeGpuMaxMs      = Get-JsonNumber $doc 'composeGpuMs.maxMs' $who
        FrameIntervalMs      = Get-JsonNumber $doc 'frame.intervalMs.mean' $who
        LaggedFrames         = [int](Get-JsonNumber $doc 'frame.lagged' $who)
        ComposePassesPerFrame = Get-JsonNumber $doc 'pipe.passesPerFrame.compose' $who
        FilterPassesPerFrame = Get-JsonNumber $doc 'pipe.passesPerFrame.filter' $who
        Nv12PassesPerFrame   = Get-JsonNumber $doc 'pipe.passesPerFrame.nv12' $who
        SourceNv12PassesPerFrame = Get-JsonNumber $doc 'pipe.passesPerFrame.sourceNv12' $who
        TotalPassesPerFrame  = Get-JsonNumber $doc 'pipe.passesPerFrame.total' $who
        LayerDrawsPerFrame   = Get-JsonNumber $doc 'pipe.layerDrawsPerFrame' $who
        CanvasCopiesPerFrame = Get-JsonNumber $doc 'pipe.copiesPerFrame.canvas' $who
        EncoderSlotCopiesPerFrame = if ($null -eq $slotCopies) { $null } else { [double]$slotCopies }
        RepeatCopiesPerFrame = Get-JsonNumber $doc 'pipe.copiesPerFrame.repeat' $who
        ReadbacksPerFrame    = Get-JsonNumber $doc 'pipe.readbacksPerFrame.total' $who
        BgraReadbacksPerFrame = Get-JsonNumberOrNull $doc 'pipe.readbacksPerFrame.bgra'
        VpBlitsPerFrame      = Get-JsonNumber $doc 'pipe.vpBlitsPerFrame' $who
        EncodeSubmitsPerFrame = Get-JsonNumber $doc 'pipe.encodeSubmitsPerFrame' $who
        EncoderSessions      = if ($null -eq $sessions) { $null } else { [int]$sessions }
        VramMB               = Get-JsonNumberOrNull $doc 'pipe.vramMB.total'
        StudioHeld           = if ($null -eq $studioHeld) { $null } else { [bool]$studioHeld }
        PreviewGpuMs         = Get-JsonNumberOrNull $doc 'studio.previewGpuMs'
    }
}

# ===========================================================================
# Parser: ferrous_qt --bench
#   [qml] compositor fps 63          (once a second, Main.qml)
#   [shared-preview-stats] path=engine shared texture fps=59.98 frames=492 size=1920x1080
#       format=BGRA8 gen=1 active=1   (4 Hz, sharedpreviewcontroller.cpp)
# The ring counter must advance: that is the C2 cadence fix's proof.
# ===========================================================================
function ConvertFrom-PreviewLog {
    param([string]$Text, [int]$Warmup, [string]$LogPath)

    $comp = [System.Collections.Generic.List[double]]::new()
    $stats = [System.Collections.Generic.List[object]]::new()
    foreach ($line in ($Text -split "`r?`n")) {
        $m = [regex]::Match($line, '\[qml\] compositor fps\s+(\d+)')
        if ($m.Success) { $comp.Add([double]$m.Groups[1].Value); continue }
        $m = [regex]::Match($line, '\[shared-preview-stats\] path=(?<path>.+?) fps=(?<fps>[0-9.]+) frames=(?<frames>\d+) size=(?<size>\d+x\d+) format=(?<format>\S+) gen=(?<gen>\d+) active=(?<active>\d+)')
        if ($m.Success) {
            $stats.Add([pscustomobject]@{
                path   = $m.Groups['path'].Value.Trim()
                fps    = To-Double $m.Groups['fps'].Value
                frames = [int64]$m.Groups['frames'].Value
                gen    = [int]$m.Groups['gen'].Value
                active = [int]$m.Groups['active'].Value
            })
        }
    }

    # Drop the warm-up. The compositor logs once a second, the stats line four times a second.
    # Keep at least 2 / 4 samples so a short or oddly timed run is still reportable.
    $dropComp = [Math]::Min($Warmup, [Math]::Max(0, $comp.Count - 2))
    $compMeasured = @($comp | Select-Object -Skip $dropComp)
    $dropStats = [Math]::Min($Warmup * 4, [Math]::Max(0, $stats.Count - 4))
    $statsMeasured = @($stats | Select-Object -Skip $dropStats)
    if ($statsMeasured.Count -eq 0) { $statsMeasured = @($stats) }

    # Freeze check: within the last generation only (a generation change resets the serial).
    $frozenPairs = 0
    $advanced = $false
    $framesFirst = $null
    $framesLast = $null
    if ($stats.Count -ge 2) {
        $lastGen = $stats[$stats.Count - 1].gen
        $genLines = @($stats | Where-Object { $_.gen -eq $lastGen })
        if ($genLines.Count -ge 2) {
            $framesFirst = $genLines[0].frames
            $framesLast = $genLines[$genLines.Count - 1].frames
            $advanced = ($framesLast -gt $framesFirst)
            $streak = 0
            for ($i = 1; $i -lt $genLines.Count; $i++) {
                if ($genLines[$i].frames -le $genLines[$i - 1].frames) {
                    $streak++
                    if ($streak -gt $frozenPairs) { $frozenPairs = $streak }
                } else {
                    $streak = 0
                }
            }
        }
    }

    $ringFps = @($statsMeasured | ForEach-Object { $_.fps })
    return [pscustomobject]@{
        Log            = $LogPath
        CompositorMean = if ($compMeasured.Count) { ($compMeasured | Measure-Object -Average).Average } else { $null }
        CompositorMax  = if ($compMeasured.Count) { ($compMeasured | Measure-Object -Maximum).Maximum } else { $null }
        CompositorSamples = $compMeasured.Count
        RingFpsMean    = if ($ringFps.Count) { ($ringFps | Measure-Object -Average).Average } else { $null }
        RingSamples    = $statsMeasured.Count
        StatsPath      = if ($stats.Count) { $stats[$stats.Count - 1].path } else { '' }
        EnginePathSeen = (@($stats | Where-Object { $_.path -eq 'engine shared texture' }).Count -gt 0)
        Generation     = if ($stats.Count) { $stats[$stats.Count - 1].gen } else { $null }
        FramesFirst    = $framesFirst
        FramesLast     = $framesLast
        FramesAdvanced = $advanced
        FrozenPairs    = $frozenPairs
        CompactSamples = $comp.Count
    }
}

# ===========================================================================
# vertical-cost (schema ferrous.vertical-cost v1)
# states.{vVisible,vClosed,vFloor}: d3dAvgPct / d3dMaxPct (%), samples, hLive,
# expectsH, vFrames, canvasMs (ms), ring, endedOffRing. Top level: verdict
# (PASS|INVALID), invalid[], exitCode. Exit 2 means "not measured" => INVALID.
# The human table (3D avg/max, H live, V frames, engine vertical canvas ms) stays
# in the text log.
# ===========================================================================
function ConvertFrom-VerticalCostJson {
    param([string]$Path, [string]$LogPath)

    $doc = Read-ToolJson -Path $Path -Schema 'ferrous.vertical-cost' -Who 'vertical-cost'
    $map = [ordered]@{}
    foreach ($slot in @('vVisible', 'vClosed', 'vFloor')) {
        $state = Get-JsonValue $doc ("states.{0}" -f $slot)
        if ($null -eq $state) { continue }
        $map[$slot] = [ordered]@{
            label        = [string](Get-JsonValue $state 'label')
            d3dAvg       = Get-JsonNumberOrNull $state 'd3dAvgPct'
            d3dMax       = Get-JsonNumberOrNull $state 'd3dMaxPct'
            samples      = Get-JsonNumberOrNull $state 'samples'
            hLive        = Get-JsonValue $state 'hLive'
            vFrames      = Get-JsonValue $state 'vFrames'
            canvasMs     = Get-JsonNumberOrNull $state 'canvasMs'
            ring         = Get-JsonValue $state 'ring'
            endedOffRing = Get-JsonValue $state 'endedOffRing'
        }
    }
    $map['verdict'] = [string](Get-JsonValue $doc 'verdict')
    $map['invalid'] = @((Get-JsonValue $doc 'invalid') | Where-Object { $null -ne $_ })
    $map['json'] = $Path
    $map['log'] = $LogPath
    return $map
}

# ===========================================================================
# gpu-encode-budget (schema ferrous.gpu-encode-budget v1)
# rows[]: row, valid, d3dAvgPct, d3dMaxPct, videoEncodePct, samples, attempts,
#         soakResult (PASS|FAIL|INVALID|null), engineSessions, note, soakLog,
#         engineLog. Top level: verdict (PASS|INVALID|ERROR), error, exitCode
#         (0|1|2), workDir. The human row table stays in the text log.
# ===========================================================================
function ConvertFrom-EncodeBudgetJson {
    param([string]$Path, [string]$LogPath)

    $doc = Read-ToolJson -Path $Path -Schema 'ferrous.gpu-encode-budget' -Who 'gpu-encode-budget'
    $rows = [System.Collections.Generic.List[object]]::new()
    foreach ($entry in @(Get-JsonValue $doc 'rows')) {
        if ($null -eq $entry) { continue }
        $rows.Add([pscustomobject]@{
            row            = [string](Get-JsonValue $entry 'row')
            valid          = [bool](Get-JsonValue $entry 'valid')
            d3dAvg         = Get-JsonNumber $entry 'd3dAvgPct' 'gpu-encode-budget'
            d3dMax         = Get-JsonNumber $entry 'd3dMaxPct' 'gpu-encode-budget'
            vencAvg        = Get-JsonNumber $entry 'videoEncodePct' 'gpu-encode-budget'
            samples        = Get-JsonNumberOrNull $entry 'samples'
            attempts       = Get-JsonNumberOrNull $entry 'attempts'
            soakResult     = Get-JsonValue $entry 'soakResult'
            engineSessions = Get-JsonNumberOrNull $entry 'engineSessions'
            note           = [string](Get-JsonValue $entry 'note')
            soakLog        = Get-JsonValue $entry 'soakLog'
            engineLog      = Get-JsonValue $entry 'engineLog'
        })
    }
    return [pscustomobject]@{
        rows     = @($rows)
        verdict  = Get-JsonValue $doc 'verdict'
        exitCode = Get-JsonNumberOrNull $doc 'exitCode'
        error    = Get-JsonValue $doc 'error'
        workDir  = Get-JsonValue $doc 'workDir'
        json     = $Path
        log      = $LogPath
    }
}

# ===========================================================================
# soak-link (schema ferrous.soak-link v1, report.json beside report.txt)
# checks[]: name/status/detail (the same Add-Check lines the report prints).
# numbers:  handoff {p50Ms,p95Ms,maxMs,samples,limitP95Ms,limitMaxMs}
#           queue {p95KB,clients,maxClientKB,limitKB,budgetKB,videoMaxFrames,
#                  videoLimitFrames,nowKB,nowFrames,cuts}
#           audio {ratio,connectedSec,downSec,wallSec,sessions,requiredRatio}
#           staticRate {meanPerSec,...} / animatedRate / senderStaticSkips
#           memory {startMB,endMB,maxMB,slopeMBPerMin,limitMBPerMin}
#           unexpectedDisconnects {unexpected,lastError}, connectSec, avProxyP95Ms
# verdict (PASS|FAIL) and exitCode (0|1|2|3|4|5|7).
# A status is looked up by check name, so a renamed number cannot borrow another's
# status. Unmeasured numbers are null here, never 0.
# ===========================================================================
function Get-LinkCheckStatus($Document, [string]$Name) {
    foreach ($check in @(Get-JsonValue $Document 'checks')) {
        if ($null -eq $check) { continue }
        if ([string](Get-JsonValue $check 'name') -eq $Name) {
            return [string](Get-JsonValue $check 'status')
        }
    }
    return $null
}

function ConvertFrom-LinkJson {
    param([string]$Path, [string]$ReportPath)

    $doc = Read-ToolJson -Path $Path -Schema 'ferrous.soak-link' -Who 'soak-link'
    $handoff = Get-JsonValue $doc 'numbers.handoff'
    $scheduled = Get-JsonValue $doc 'numbers.scheduledLatency'
    $queue = Get-JsonValue $doc 'numbers.queue'
    $audio = Get-JsonValue $doc 'numbers.audio'
    $static = Get-JsonValue $doc 'numbers.staticRate'
    $animated = Get-JsonValue $doc 'numbers.animatedRate'
    $memory = Get-JsonValue $doc 'numbers.memory'
    $disconnects = Get-JsonValue $doc 'numbers.unexpectedDisconnects'
    return [pscustomobject][ordered]@{
        report                = $ReportPath
        json                  = $Path
        result                = Get-JsonValue $doc 'verdict'
        exitCode              = Get-JsonNumberOrNull $doc 'exitCode'
        checks                = @((Get-JsonValue $doc 'checks') | Where-Object { $null -ne $_ })
        # run.{minutes,seconds}: the length the tool was asked to soak. The phase validates the
        # document against it before gating anything from it (Test-LinkReportMatchesRun).
        runMinutes            = Get-JsonNumberOrNull $doc 'run.minutes'
        runSeconds            = Get-JsonNumberOrNull $doc 'run.seconds'
        connectSec            = Get-JsonNumberOrNull $doc 'numbers.connectSec'
        handoffStatus         = Get-LinkCheckStatus $doc 'picture hand-off latency'
        handoffP50            = Get-JsonNumberOrNull $handoff 'p50Ms'
        handoffP95            = Get-JsonNumberOrNull $handoff 'p95Ms'
        handoffMax            = Get-JsonNumberOrNull $handoff 'maxMs'
        handoffSamples        = Get-JsonNumberOrNull $handoff 'samples'
        handoffLimitP95       = Get-JsonNumberOrNull $handoff 'limitP95Ms'
        handoffLimitMax       = Get-JsonNumberOrNull $handoff 'limitMaxMs'
        scheduledStatus       = Get-LinkCheckStatus $doc 'picture latency (scheduled)'
        scheduledP95          = Get-JsonNumberOrNull $scheduled 'p95Ms'
        scheduledMax          = Get-JsonNumberOrNull $scheduled 'maxMs'
        queueStatus           = Get-LinkCheckStatus $doc 'send-queue depth'
        queueP95KB            = Get-JsonNumberOrNull $queue 'p95KB'
        queueClients          = Get-JsonNumberOrNull $queue 'clients'
        queueMaxClientKB      = Get-JsonNumberOrNull $queue 'maxClientKB'
        queueLimitKB          = Get-JsonNumberOrNull $queue 'limitKB'
        queueBudgetKB         = Get-JsonNumberOrNull $queue 'budgetKB'
        queueVideoMaxFrames   = Get-JsonNumberOrNull $queue 'videoMaxFrames'
        queueVideoLimitFrames = Get-JsonNumberOrNull $queue 'videoLimitFrames'
        queueCuts             = Get-JsonNumberOrNull $queue 'cuts'
        audioStatus           = Get-LinkCheckStatus $doc 'audio reached the sink'
        audioRatio            = Get-JsonNumberOrNull $audio 'ratio'
        audioConnectedSec     = Get-JsonNumberOrNull $audio 'connectedSec'
        audioDownSec          = Get-JsonNumberOrNull $audio 'downSec'
        audioWallSec          = Get-JsonNumberOrNull $audio 'wallSec'
        audioSessions         = Get-JsonNumberOrNull $audio 'sessions'
        audioRequired         = Get-JsonNumberOrNull $audio 'requiredRatio'
        staticStatus          = Get-LinkCheckStatus $doc 'static encode rate'
        staticRate            = Get-JsonNumberOrNull $static 'meanPerSec'
        animatedStatus        = Get-LinkCheckStatus $doc 'animated encode rate'
        animatedRate          = Get-JsonNumberOrNull $animated 'meanPerSec'
        memoryStatus          = Get-LinkCheckStatus $doc 'receiver memory'
        memorySlope           = Get-JsonNumberOrNull $memory 'slopeMBPerMin'
        memoryStartMB         = Get-JsonNumberOrNull $memory 'startMB'
        memoryEndMB           = Get-JsonNumberOrNull $memory 'endMB'
        memoryMaxMB           = Get-JsonNumberOrNull $memory 'maxMB'
        memoryLimitMBPerMin   = Get-JsonNumberOrNull $memory 'limitMBPerMin'
        unexpectedDisconnects = Get-JsonNumberOrNull $disconnects 'unexpected'
        unexpectedLastError   = Get-JsonValue $disconnects 'lastError'
        avProxyP95Ms          = Get-JsonNumberOrNull $doc 'numbers.avProxyP95Ms'
        # Filled in by Test-LinkReportMatchesRun after the read: whether the document describes the
        # run this phase asked for, and why not when it does not. A parsed document starts as
        # unvalidated so a path that never reaches the check cannot look like a pass.
        matchesRun            = $false
        runMismatch           = @()
    }
}

# ---------------------------------------------------------------------------
# Is report.json the report of the run this phase just finished?
#
# A Full run printed "audio 3 x nominal over 1 s connected ... need >= 3" while the document on
# disk said 0.9994 x over 117.6 s (see docs/BENCH-AUTOMATION.md, "the document must describe the
# run"). Two things made that possible and both are fixed here:
#
#   * the printed numbers used an integer as a custom .NET format string, and "1"/"3" are literal
#     text in a format string, so every one of those fields printed the digit instead of a value
#     (the same call pattern existed on the preview/vertical/encode/soak lines; all are fixed);
#   * nothing checked that the parsed document belonged to this run at all, so a partial or other
#     document could gate the phase's numbers.
#
# The tool records the length it was asked for (`run.minutes` / `run.seconds`) and the audio
# denominator's own wall span (`numbers.audio.wallSec`). A document whose recorded length is not
# -LinkMinutes, or whose audio spans a fraction of it, belongs to a different measurement and is
# never gated: the phase re-reads the file once (the read can race the tool's result write) and
# then fails with the values it saw. Missing fields are a mismatch, never a pass; unmeasured
# numbers stay null (null is never coerced to 0).
#
# Returns the reasons it does not describe the run (empty array = it does).
# ---------------------------------------------------------------------------
function Test-LinkReportMatchesRun($Data, [double]$Minutes) {
    $reasons = New-Object System.Collections.Generic.List[string]
    if ($null -eq $Data) {
        $reasons.Add('no result document was read')
        return $reasons.ToArray()
    }
    $wantSeconds = [Math]::Round($Minutes * 60.0, 1)
    if ($null -eq $Data.runMinutes -and $null -eq $Data.runSeconds) {
        $reasons.Add('the document records no run length (run.minutes/run.seconds), so it cannot be tied to this run')
    } else {
        if ($null -ne $Data.runMinutes -and [Math]::Abs([double]$Data.runMinutes - $Minutes) -gt 0.001) {
            $reasons.Add(("it is a {0} min run, not the {1} min run requested" -f
                (Format-Num $Data.runMinutes '0.###'), (Format-Num $Minutes '0.###')))
        }
        if ($null -ne $Data.runSeconds -and [Math]::Abs([double]$Data.runSeconds - $wantSeconds) -gt 0.5) {
            $reasons.Add(("it soaked {0} s, not the {1} s requested" -f
                (Format-Num $Data.runSeconds '0.0'), (Format-Num $wantSeconds '0.0')))
        }
    }
    # The audio denominator spans the soak's wall clock (first session start to the last receiver
    # state). 117.6 s of a 120 s run is fine; 1 s is a partial/other document. Allow 10 % or 15 s,
    # whichever is larger, for a run that ends a little early; anything past a doubled length plus
    # two minutes is not this run either.
    if ($null -ne $Data.audioWallSec) {
        $wall = [double]$Data.audioWallSec
        $minWall = [Math]::Max(1.0, $wantSeconds - [Math]::Max(15.0, $wantSeconds * 0.1))
        $maxWall = ($wantSeconds * 2.0) + 120.0
        if ($wall -lt $minWall) {
            $reasons.Add(("its audio denominator spans {0} s, less than the {1} s a {2} min run needs" -f
                (Format-Num $wall '0.0'), (Format-Num $minWall '0.0'),
                (Format-Num $Minutes '0.###')))
        } elseif ($wall -gt $maxWall) {
            $reasons.Add(("its audio denominator spans {0} s, longer than the {1} s a {2} min run can" -f
                (Format-Num $wall '0.0'), (Format-Num $maxWall '0.0'),
                (Format-Num $Minutes '0.###')))
        }
    }
    return $reasons.ToArray()
}

# ===========================================================================
# Parser: tools/soak-av.ps1 <Output>.report.txt
#   container duration:    179.985 s
#   video frames:          5390 (packets with a PTS)
#   expected frames:       5400 = 180.000 s (video duration, ...) x 30.000 fps (...)
#   frame-count shortfall: 10 (0.185% of expected; gate 0.100%) ...
#   PTS gaps > 1.5 frame:   0 (largest none; the gaps represent 0 frame slots)
#   A/V duration delta:    0.012 s (video 179.985 s - audio 179.973 s)
#   host quiet:            yes - longest stretch above 60% is 0.0 s (limit 60 s)
#   RESULT: PASS
# ===========================================================================
function ConvertFrom-SoakReport {
    param([string]$Text, [string]$ReportPath)
    $data = [ordered]@{
        report        = $ReportPath
        result        = $null
        containerSec  = $null
        measuredSec   = $null
        videoFrames   = $null
        expectedFrames = $null
        shortfallFrames = $null
        shortfallPct  = $null
        ptsGaps       = $null
        maxPtsGapSec  = $null
        gapFrameSlots = $null
        avDeltaSec    = $null
        videoDurationSec = $null
        audioDurationSec = $null
        hostQuiet     = $null
        videoStream   = $null
    }
    $m = [regex]::Match($Text, '(?m)^RESULT:\s*(PASS|FAIL|INVALID)\s*$')
    if ($m.Success) { $data.result = $m.Groups[1].Value }

    $m = [regex]::Match($Text, '(?m)^container duration:\s+([0-9.]+) s')
    if ($m.Success) { $data.containerSec = To-Double $m.Groups[1].Value }
    $m = [regex]::Match($Text, '(?m)^measured wall clock:\s+([0-9.]+) s')
    if ($m.Success) { $data.measuredSec = To-Double $m.Groups[1].Value }
    $m = [regex]::Match($Text, '(?m)^video frames:\s+(\d+)')
    if ($m.Success) { $data.videoFrames = [int64]$m.Groups[1].Value }
    $m = [regex]::Match($Text, '(?m)^expected frames:\s+(\d+)')
    if ($m.Success) { $data.expectedFrames = [int64]$m.Groups[1].Value }
    $m = [regex]::Match($Text, '(?m)^frame-count shortfall:\s+(\d+|n/a) \((?<pct>[0-9.]+)% of expected')
    if ($m.Success) {
        if ($m.Groups[1].Value -ne 'n/a') { $data.shortfallFrames = [int64]$m.Groups[1].Value }
        $data.shortfallPct = To-Double $m.Groups['pct'].Value
    }
    $m = [regex]::Match($Text, '(?m)^PTS gaps > 1\.5 frame:\s+(?<gaps>\d+|n/a) \(largest (?<largest>[0-9.]+ s|none|n/a); the gaps represent (?<slots>\d+|n/a) frame slots\)')
    if ($m.Success) {
        if ($m.Groups['gaps'].Value -ne 'n/a') { $data.ptsGaps = [int]$m.Groups['gaps'].Value }
        if ($m.Groups['largest'].Value -match '^([0-9.]+) s$') { $data.maxPtsGapSec = To-Double $Matches[1] }
        if ($m.Groups['slots'].Value -ne 'n/a') { $data.gapFrameSlots = [int64]$m.Groups['slots'].Value }
    }
    $m = [regex]::Match($Text, '(?m)^A/V duration delta:\s+(?<delta>[0-9.]+ s) \(video (?<v>[0-9.]+ s) - audio (?<a>[0-9.]+ s)\)')
    if ($m.Success) {
        if ($m.Groups['delta'].Value -match '^([0-9.]+) s$') { $data.avDeltaSec = To-Double $Matches[1] }
        if ($m.Groups['v'].Value -match '^([0-9.]+) s$') { $data.videoDurationSec = To-Double $Matches[1] }
        if ($m.Groups['a'].Value -match '^([0-9.]+) s$') { $data.audioDurationSec = To-Double $Matches[1] }
    }
    $m = [regex]::Match($Text, '(?m)^host quiet:\s+(?<v>yes|NO|unavailable)')
    if ($m.Success) { $data.hostQuiet = $m.Groups['v'].Value }
    $m = [regex]::Match($Text, '(?m)^video stream:\s+(.*)$')
    if ($m.Success) { $data.videoStream = $m.Groups[1].Value.Trim() }
    return [pscustomobject]$data
}

# ===========================================================================
# Command builders (one place; -DryRun prints exactly these)
# ===========================================================================
function Get-RenderBenchExe {
    return (Join-Path $RepoRoot 'target\release\examples\render_bench.exe')
}
function Get-QtExe {
    return (Join-Path $RepoRoot 'ui-qt\build\ferrous_qt.exe')
}
function Get-LinkSoakExe {
    return (Join-Path $RepoRoot 'target\release\examples\link_soak.exe')
}

function Get-RenderBenchArgs([string]$Scene, [int]$Run = 1, [string]$JsonDir = '') {
    # `--warmup` replaces the example's old hard-coded 3 s sleep; `--json` is the row this
    # harness reads (the console lines stay for people only).
    $argList = @("$MeasureSec", 'gpu', $Scene, '--warmup', "$WarmupSec")
    if ($JsonDir) {
        $argList += @('--json', (Join-Path $JsonDir ("render-{0}-{1}.json" -f $Scene, $Run)))
    }
    return $argList
}

function Get-PipelineBudgetArgs {
    # Use the prebuilt example the suite just verified/built (avoids a second `cargo run` per row).
    return @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'pipeline-budget.ps1'),
        '-Seconds', "$MeasureSec", '-Runs', "$Runs", '-Exe', (Get-RenderBenchExe))
}

function Get-PreviewArgs([string]$VerifyDir, [int]$WatchdogMs) {
    return @('--bench', '--show-panel', 'preview', '--verify-dir', $VerifyDir, '--theme', $Theme,
        '--window-size', $WindowSize, '--quit-after', "$WatchdogMs")
}

function Get-VerticalCostArgs([string]$OutDir = '', [string]$JsonPath = '', [bool]$KeepRuns = $false, [string]$QtBinDir = '') {
    $argList = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'vertical-cost.ps1'),
        '-Scene', 'animated', '-Seconds', '20')
    if ($OutDir) { $argList += @('-OutDir', $OutDir) }
    if ($JsonPath) { $argList += @('-Json', $JsonPath) }
    if ($KeepRuns) { $argList += '-Keep' }
    if ($QtBinDir) { $argList += @('-QtBinDir', $QtBinDir) }
    return $argList
}

function Get-EncodeBudgetArgs([string]$OutDir = '', [string]$WorkDir = '', [string]$JsonPath = '', [string]$QtBinDir = '') {
    $argList = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'gpu-encode-budget.ps1'),
        '-Rows', 'nvenc,x264', '-Seconds', '40')
    if ($OutDir) { $argList += @('-OutDir', $OutDir) }
    if ($WorkDir) { $argList += @('-WorkDir', $WorkDir) }
    if ($JsonPath) { $argList += @('-Json', $JsonPath) }
    if ($QtBinDir) { $argList += @('-QtBinDir', $QtBinDir) }
    return $argList
}

function Get-LinkSoakArgs([string]$Output, [string]$JsonPath = '') {
    $argList = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'soak-link.ps1'),
        '-Minutes', "$LinkMinutes", '-Codec', 'jpeg85', '-Keep', '-Output', $Output)
    if ($JsonPath) { $argList += @('-Json', $JsonPath) }
    return $argList
}

function Get-SoakAvArgs([string]$Output, [string]$WorkDir = '') {
    $argList = @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'soak-av.ps1'),
        '-Shell', 'qt', '-Exe', (Get-QtExe), '-Minutes', "$AvMinutes", '-Output', $Output)
    if ($WorkDir) { $argList += @('-WorkDir', $WorkDir) }
    # soak-av's -HidePanel is a Qt-shell flag and now applies with or without -Encoder.
    if ($HidePanel) { $argList += @('-HidePanel', $HidePanel) }
    return $argList
}

# ===========================================================================
# Baseline
# ===========================================================================
function New-BaselineDocument {
    param($RenderScenes, $Preview, $Vertical, $Encode, $MachineKey, [string]$Sha)

    $sceneRows = [ordered]@{}
    foreach ($scene in $RenderScenes.Keys) {
        $row = $RenderScenes[$scene]
        $sceneRows[$scene] = [ordered]@{
            renderer          = $row.renderer
            workMeanMs        = (Round-Metric $row.workMeanMs 4)
            workP95Ms         = (Round-Metric $row.workP95Ms 4)
            workP99Ms         = (Round-Metric $row.workP99Ms 4)
            workMaxMs         = (Round-Metric $row.workMaxMs 4)
            composeGpuMeanMs  = (Round-Metric $row.composeGpuMeanMs 4)
            composeGpuP95Ms   = (Round-Metric $row.composeGpuP95Ms 4)
            frameIntervalMs   = (Round-Metric $row.frameIntervalMs 4)
            laggedFrames      = [int]$row.laggedFrames
            composePasses     = (Round-Metric $row.composePasses 4)
            totalPasses       = (Round-Metric $row.totalPasses 4)
            filterPasses      = (Round-Metric $row.filterPasses 4)
            nv12Passes        = (Round-Metric $row.nv12Passes 4)
            sourceNv12Passes  = (Round-Metric $row.sourceNv12Passes 4)
            canvasCopies      = (Round-Metric $row.canvasCopies 4)
            repeatCopies      = (Round-Metric $row.repeatCopies 4)
            encoderSlotCopies = if ($null -eq $row.encoderSlotCopies) { $null } else { (Round-Metric $row.encoderSlotCopies 4) }
            readbacks         = (Round-Metric $row.readbacks 4)
            vpBlits           = (Round-Metric $row.vpBlits 4)
            encodeSubmits     = (Round-Metric $row.encodeSubmits 4)
            encoderSessions   = $row.encoderSessions
            vramMB            = if ($null -eq $row.vramMB) { $null } else { (Round-Metric $row.vramMB 2) }
        }
    }

    $previewRow = $null
    if ($Preview) {
        $previewRow = [ordered]@{
            compositorFps = (Round-Metric $Preview.compositorFps 3)
            ringFps       = (Round-Metric $Preview.ringFps 3)
            ratio         = (Round-Metric $Preview.ratio 4)
        }
    }

    $verticalRows = [ordered]@{}
    if ($Vertical) {
        foreach ($slot in @('vVisible', 'vClosed', 'vFloor')) {
            if ($Vertical.Contains($slot) -and $Vertical[$slot]) {
                $state = $Vertical[$slot]
                $verticalRows[$slot] = [ordered]@{
                    d3dAvg   = (Round-Metric $state.d3dAvg 2)
                    d3dMax   = (Round-Metric $state.d3dMax 2)
                    canvasMs = if ($null -eq $state.canvasMs) { $null } else { (Round-Metric $state.canvasMs 4) }
                }
            }
        }
    }

    $encodeRows = [ordered]@{}
    if ($Encode) {
        foreach ($row in @($Encode)) {
            $encodeRows[$row.row] = [ordered]@{
                d3dAvg  = (Round-Metric $row.d3dAvg 2)
                d3dMax  = (Round-Metric $row.d3dMax 2)
                vencAvg = (Round-Metric $row.vencAvg 2)
            }
        }
    }

    return [ordered]@{
        schema           = 'ferrous.bench-all.baseline'
        schemaVersion    = 1
        kind             = 'bench-all non-regression baseline'
        capturedAt       = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
        gitSha           = $Sha
        machineSpecific  = $true
        note             = 'Machine-specific. Regenerate with -UpdateBaseline only after a GPU, driver, OS/power, theme or window-size change; a baseline change is a product decision, never a way to make a regression pass.'
        machineKey       = $MachineKey
        params           = [ordered]@{
            runs          = $Runs
            warmupSec     = $WarmupSec
            measureSec    = $MeasureSec
            windowSize    = $WindowSize
            theme         = $Theme
            previewSec    = $script:PreviewBenchSeconds
            renderBenchPriority = 'High'
        }
        thresholds       = $script:T
        renderBench      = $sceneRows
        preview          = $previewRow
        vertical         = $verticalRows
        encode           = $encodeRows
    }
}

function Read-Baseline([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    try {
        $doc = Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json
    } catch {
        throw "baseline is not valid JSON: $Path ($($_.Exception.Message))"
    }
    if (-not $doc.PSObject.Properties['schema'] -or $doc.schema -ne 'ferrous.bench-all.baseline') {
        throw "baseline has an unexpected schema (expected ferrous.bench-all.baseline): $Path"
    }
    if (-not $doc.PSObject.Properties['schemaVersion'] -or [int]$doc.schemaVersion -ne 1) {
        throw "baseline has an unsupported schemaVersion: $Path"
    }
    return $doc
}

function Test-MachineKeyMatch($BaselineDoc, $MachineKey) {
    $diffs = [System.Collections.Generic.List[string]]::new()
    if (-not $BaselineDoc.PSObject.Properties['machineKey'] -or $null -eq $BaselineDoc.machineKey) {
        $diffs.Add('baseline has no machine key')
        return [pscustomobject]@{ Match = $false; Diffs = @($diffs) }
    }
    foreach ($field in @('gpu', 'driver', 'osBuild', 'theme', 'windowSize')) {
        $baseValue = [string]$BaselineDoc.machineKey.$field
        $nowValue = [string]$MachineKey.$field
        if (-not $baseValue -or -not $nowValue -or
            $baseValue.Trim() -ne $nowValue.Trim()) {
            $diffs.Add(("{0}: baseline '{1}' vs now '{2}'" -f $field, $baseValue, $nowValue))
        }
    }
    return [pscustomobject]@{ Match = ($diffs.Count -eq 0); Diffs = @($diffs) }
}

# ===========================================================================
# Markdown report
# ===========================================================================
function Add-MdTable {
    param([System.Collections.Generic.List[string]]$Lines, [string[]]$Headers, $Rows)
    $Lines.Add('| ' + ($Headers -join ' | ') + ' |')
    $Lines.Add('|' + (($Headers | ForEach-Object { '---' }) -join '|') + '|')
    foreach ($row in $Rows) {
        $Lines.Add('| ' + (($row | ForEach-Object { "$_" }) -join ' | ') + ' |')
    }
    $Lines.Add('')
}

# ===========================================================================
# -DryRun: print every command, its parsed fields and the baseline path.
# Nothing below this branch executes an external process.
# ===========================================================================
function Invoke-DryRun {
    Write-Host ''
    Write-Host 'bench-all.ps1 -- DRY RUN (nothing is executed)' -ForegroundColor Cyan
    Write-Host ("  mode:      {0}" -f $Mode)
    Write-Host ("  runs:      {0} (median row kept)" -f $Runs)
    Write-Host ("  pending:   {0}" -f $(if ($script:PendingPhases.Count -gt 0) {
                ($script:PendingPhases -join ', ') + ' (threshold outcomes reported PENDING; never fails the run; NOT a release run)'
            } else { 'none' }))
    Write-Host ("  measured:  {0} s per render_bench scene; preview {1} s fixed; warm-up {2} s (render_bench --warmup, preview samples dropped)" -f $MeasureSec, $script:PreviewBenchSeconds, $WarmupSec)
    Write-Host ("  out dir:   {0}" -f $OutDirFull)
    Write-Host ("  baseline:  {0}" -f $BaselinePath)
    if (Test-Path -LiteralPath $BaselinePath) {
        try {
            $doc = Get-Content -LiteralPath $BaselinePath -Raw | ConvertFrom-Json
            Write-Host ("             exists, captured {0}, git {1}" -f $doc.capturedAt, $doc.gitSha)
        } catch {
            Write-Host '             exists but is not valid JSON (a real run would refuse it)'
        }
    } else {
        Write-Host '             missing (a real run records only; -UpdateBaseline creates it)'
    }
    if ($UpdateBaseline) {
        Write-Host '  baseline:  -UpdateBaseline would REPLACE it (a product decision)' -ForegroundColor Yellow
    }
    Write-Host ''
    Write-Host 'Commands (serial; one Ferrous process at a time):'

    $pwsh = if ($PwshExe) { $PwshExe } else { '<pwsh>' }
    $bench = '<target>\release\examples\render_bench.exe'
    $dryLogs = '<out>\logs\<stamp>'
    $dryTemp = '<out>\temp\<stamp>'
    foreach ($scene in $script:RenderScenes) {
        Write-Host ('  {0} {1}' -f $bench, ((Get-RenderBenchArgs $scene 1 $dryLogs | ForEach-Object { Quote-Arg $_ }) -join ' '))
    }
    Write-Host ('  {0} {1}' -f $pwsh, ((Get-PipelineBudgetArgs | ForEach-Object { Quote-Arg $_ }) -join ' '))
    Write-Host ('  <ui-qt\build\ferrous_qt.exe> {0}' -f ((Get-PreviewArgs '<out>\logs\preview-1\verify' (($script:PreviewBenchSeconds + 30) * 1000) | ForEach-Object { Quote-Arg $_ }) -join ' '))
    Write-Host ('    env: FERROUS_PERF_LOG=1, QT_ASSUME_STDERR_HAS_CONSOLE=1, PATH={0};$env:PATH' -f $QtBinDir)
    Write-Host ('    x{0} runs, fresh --verify-dir each time (profile/log never the user profile)' -f $Runs)
    if ($Mode -in @('Full', 'Soak')) {
        Write-Host ('  {0} {1}' -f $pwsh, ((Get-VerticalCostArgs -OutDir "$dryLogs\vertical-cost" -JsonPath "$dryLogs\vertical-cost\vertical-cost.json" -KeepRuns ([bool]$KeepTemp) -QtBinDir $QtBinDir |
                    ForEach-Object { Quote-Arg $_ }) -join ' '))
        Write-Host ('  {0} {1}' -f $pwsh, ((Get-EncodeBudgetArgs -OutDir "$dryLogs\encode-budget" -WorkDir "$dryTemp\encode-budget" -JsonPath "$dryLogs\encode-budget\gpu-encode-budget.json" -QtBinDir $QtBinDir |
                    ForEach-Object { Quote-Arg $_ }) -join ' '))
        Write-Host ('  {0} {1}' -f $pwsh, (((Get-LinkSoakArgs '<out>\link\<stamp>' '<out>\link\<stamp>\report.json') | ForEach-Object { Quote-Arg $_ }) -join ' '))
    }
    if ($Mode -eq 'Soak') {
        Write-Host ('  {0} {1}' -f $pwsh, (((Get-SoakAvArgs '<out>\soak\<stamp>.mkv' "$dryTemp\soak-av") | ForEach-Object { Quote-Arg $_ }) -join ' '))
    }
    Write-Host ''
    Write-Host 'Environment / preconditions a real run would check (not executed here):'
    Write-Host '  - no ferrous_qt.exe running (single-instance lock + one global hotkey)'
    Write-Host ('  - nvidia-smi sampled for {0} s: another process above {1}% for >= {2} samples -> INVALID' -f
        $script:T.BusySampleSeconds, $script:T.BusyGpuPct, $script:T.BusySamplesMin)
    Write-Host '  - required release binaries exist (or are built unless -NoRebuild)'
    Write-Host ''
    Write-Host 'Result documents consumed (a tool that writes none fails its phase):'
    Write-Host '  render_bench  ferrous.render-bench v1, one --json file per scene x run under logs\<stamp>\'
    Write-Host '                frame.workMs mean/p95/p99/max; frame.intervalMs; frame.lagged;'
    Write-Host '                composeGpuMs.{meanMs,p95Ms,maxMs}; pipe.passesPerFrame (compose/filter/'
    Write-Host '                nv12/sourceNv12/total); pipe.copiesPerFrame (canvas/slot/repeat);'
    Write-Host '                pipe.readbacksPerFrame; pipe.vpBlitsPerFrame; pipe.encodeSubmitsPerFrame;'
    Write-Host '                pipe.sessions; pipe.vramMB.total; studio.{held,previewGpuMs}'
    Write-Host '  vertical      ferrous.vertical-cost v1'
    Write-Host '                states.{vVisible,vClosed,vFloor}.{d3dAvgPct,d3dMaxPct,samples,hLive,'
    Write-Host '                vFrames,canvasMs}; verdict PASS|INVALID (exit 2 => INVALID)'
    Write-Host '  encode        ferrous.gpu-encode-budget v1'
    Write-Host '                rows[].{row,valid,d3dAvgPct,d3dMaxPct,videoEncodePct,engineSessions,'
    Write-Host '                soakResult}; verdict (exit 1 = INVALID rows, exit 2 = setup error)'
    Write-Host '  link          ferrous.soak-link v1'
    Write-Host '                run.{minutes,seconds} (must match -LinkMinutes before anything is gated);'
    Write-Host '                checks[].{name,status}; numbers.handoff.{p50Ms,p95Ms,maxMs,samples};'
    Write-Host '                numbers.queue.{p95KB,maxClientKB,limitKB,cuts}; numbers.audio.{ratio,'
    Write-Host '                connectedSec,downSec,wallSec,requiredRatio}; staticRate/animatedRate; memory; verdict'
    Write-Host '  preview       \[qml\] compositor fps (\d+)  (1 Hz)'
    Write-Host '                \[shared-preview-stats\] path=(.+?) fps=([0-9.]+) frames=(\d+) ... gen=(\d+)  (4 Hz)'
    Write-Host '  pipeline      PASS: no regressions / REGRESSIONS (n) / exit code (the gate is the tool''s own)'
    Write-Host '  soak-av       ^RESULT: (PASS|FAIL|INVALID)$; container duration; video/expected frames;'
    Write-Host '                frame-count shortfall; PTS gaps > 1.5 frame; A/V duration delta; host quiet'
    Write-Host ''
    Write-Host 'Threshold table (the run gates on exactly these):'
    foreach ($key in $script:T.Keys) {
        Write-Host ('  {0,-24} {1}' -f $key, $script:T[$key])
    }
    Write-Host ''
    Write-Host 'Dry run OK: no process was started and no file was written.' -ForegroundColor Green
}

# ===========================================================================
# Main
# ===========================================================================
$OutDirFull = Get-FullPath $OutDir
$BaselinePath = if ($Baseline) { Get-FullPath $Baseline } else { Join-Path $OutDirFull 'baseline.json' }
$Stamp = (Get-Date).ToUniversalTime().ToString('yyyyMMdd-HHmmss', $inv) + 'Z'
$Sha = Get-GitShortSha $RepoRoot
$RunStem = "run-$Stamp-$Sha"

if ($DryRun) {
    Invoke-DryRun
    exit 0
}

$startedUtc = (Get-Date).ToUniversalTime()
$machine = $null
$machineKey = $null
$baselineDoc = $null
$baselineComparable = $false
$baselineReason = ''

try {
    if (-not (Test-Path -LiteralPath $RepoRoot)) { throw "repository root not found: $RepoRoot" }

    # --- Preconditions: no other shell, binaries present ---------------------
    Write-Host ''
    Write-Host 'bench-all: preflight' -ForegroundColor Cyan

    $running = @(Get-Process -Name 'ferrous_qt' -ErrorAction SilentlyContinue)
    if ($running.Count -gt 0) {
        if (-not $AllowRunning) {
            throw ("another ferrous_qt.exe is running (pid {0}). It holds the single-instance lock and the global hotkey, so the measurement would be wrong. Close it, or pass -AllowRunning." -f
                (($running | ForEach-Object { $_.Id }) -join ', '))
        }
        Write-Host ("  warning: {0} ferrous_qt.exe process(es) running (-AllowRunning); results may be noisy" -f $running.Count) -ForegroundColor Yellow
    }
    $otherSoaks = @(Get-Process -Name 'link_soak', 'ferrous', 'Ferrous Studio' -ErrorAction SilentlyContinue)
    if ($otherSoaks.Count -gt 0) {
        Write-Host ("  warning: other Ferrous/link_soak process(es) running: {0}" -f
            (($otherSoaks | ForEach-Object { "$($_.ProcessName)#$($_.Id)" }) -join ', ')) -ForegroundColor Yellow
    }

    $pwshExeFull = if ($PwshExe) { $PwshExe } else { (Get-Command pwsh -ErrorAction Stop).Source }
    $cargoExeFull = if ($CargoExe) { $CargoExe } else { '' }
    $nvidiaSmi = (Get-Command nvidia-smi -ErrorAction SilentlyContinue | Select-Object -First 1)

    $needLinkSoak = ($Mode -in @('Full', 'Soak'))
    $renderBenchExe = Get-RenderBenchExe
    $qtExe = Get-QtExe
    $linkSoakExe = Get-LinkSoakExe

    if (-not $NoRebuild) {
        $builds = [System.Collections.Generic.List[string]]::new()
        if (-not (Test-Path -LiteralPath $renderBenchExe)) {
            $builds.Add('render_bench') | Out-Null
        }
        if (-not (Test-Path -LiteralPath (Join-Path $RepoRoot 'target\release\ferrous_ffi.dll'))) {
            $builds.Add('ferrous-ffi') | Out-Null
        }
        if (-not (Test-Path -LiteralPath $qtExe)) {
            $builds.Add('ui-qt') | Out-Null
        }
        if ($needLinkSoak -and -not (Test-Path -LiteralPath $linkSoakExe)) {
            $builds.Add('link_soak') | Out-Null
        }
        $needsCargo = @($builds | Where-Object { $_ -in @('render_bench', 'ferrous-ffi', 'link_soak') }).Count -gt 0
        if ($needsCargo -and $cargoExeFull -eq '') {
            $cargoExeFull = (Get-Command cargo -ErrorAction Stop).Source
        }
        if ($builds -contains 'render_bench') {
            Write-Host '  building: cargo build --release -p ferrous-engine --example render_bench'
            $build = Invoke-Captured -FilePath $cargoExeFull `
                -Arguments @('build', '--release', '-p', 'ferrous-engine', '--example', 'render_bench') `
                -LogPath (Join-Path $OutDirFull 'logs\build-rust.log') -TimeoutSec $script:Limits.Build
            if ($build.TimedOut -or $build.ExitCode -ne 0) {
                throw ("cargo build render_bench failed (exit {0}); see {1}" -f $build.ExitCode, $build.Log)
            }
        }
        if ($builds -contains 'ferrous-ffi') {
            Write-Host '  building: cargo build --release -p ferrous-ffi'
            $build = Invoke-Captured -FilePath $cargoExeFull `
                -Arguments @('build', '--release', '-p', 'ferrous-ffi') `
                -LogPath (Join-Path $OutDirFull 'logs\build-ffi.log') -TimeoutSec $script:Limits.Build
            if ($build.TimedOut -or $build.ExitCode -ne 0) {
                throw ("cargo build ferrous-ffi failed (exit {0}); see {1}" -f $build.ExitCode, $build.Log)
            }
        }
        if ($builds -contains 'ui-qt') {
            Write-Host '  building: cmake --build ui-qt\build'
            $build = Invoke-Captured -FilePath (Get-Command cmake -ErrorAction Stop).Source `
                -Arguments @('--build', (Join-Path $RepoRoot 'ui-qt\build')) `
                -LogPath (Join-Path $OutDirFull 'logs\build-qt.log') -TimeoutSec $script:Limits.Build
            if ($build.TimedOut -or $build.ExitCode -ne 0) {
                throw ("cmake --build ui-qt\build failed (exit {0}); see {1}" -f $build.ExitCode, $build.Log)
            }
        }
        if ($builds -contains 'link_soak') {
            Write-Host '  building: cargo build --release -p ferrous-link --example link_soak'
            $build = Invoke-Captured -FilePath $cargoExeFull `
                -Arguments @('build', '--release', '-p', 'ferrous-link', '--example', 'link_soak') `
                -LogPath (Join-Path $OutDirFull 'logs\build-link.log') -TimeoutSec $script:Limits.Build
            if ($build.TimedOut -or $build.ExitCode -ne 0) {
                throw ("cargo build link_soak failed (exit {0}); see {1}" -f $build.ExitCode, $build.Log)
            }
        }
    }

    foreach ($required in @(
            @{ Path = $renderBenchExe; What = 'render_bench (build it with: cargo build --release -p ferrous-engine --example render_bench)' },
            @{ Path = $qtExe; What = 'ferrous_qt (build ui-qt with cmake --build ui-qt\build)' })) {
        if (-not (Test-Path -LiteralPath $required.Path)) {
            throw ("required binary missing: {0}. {1}" -f $required.Path, $required.What)
        }
    }
    if ($needLinkSoak -and -not (Test-Path -LiteralPath $linkSoakExe)) {
        throw ("required binary missing: {0}. Build it with: cargo build --release -p ferrous-link --example link_soak" -f $linkSoakExe)
    }

    # --- Machine identity and the host-quiet guard --------------------------
    $hostInfo = Get-HostInfo
    $smiPath = if ($nvidiaSmi) { $nvidiaSmi.Source } else { '' }
    $gpu = Get-GpuIdentity $smiPath
    $machine = [ordered]@{
        machine    = $hostInfo.Machine
        os         = $hostInfo.Os
        osBuild    = $hostInfo.OsBuild
        cpu        = $hostInfo.Cpu
        gpu        = $gpu.Name
        gpuDriver  = $gpu.Driver
        gpuMemoryMB = $gpu.MemoryMB
        gpuSource  = $gpu.Source
        theme      = $Theme
        windowSize = $WindowSize
        reduceMotion = 'unknown'
        nvidiaSmi  = if ($smiPath) { $smiPath } else { 'unavailable' }
    }
    $machineKey = [ordered]@{
        gpu        = $gpu.Name
        driver     = $gpu.Driver
        osBuild    = $hostInfo.OsBuild
        theme      = $Theme
        windowSize = $WindowSize
    }

    New-Item -ItemType Directory -Path $OutDirFull -Force | Out-Null

    Write-Host ("  machine:  {0} | {1} | {2}" -f $hostInfo.Machine, $hostInfo.Os, $hostInfo.Cpu)
    Write-Host ("  gpu:      {0} (driver {1}) [{2}]" -f $gpu.Name, $gpu.Driver, $gpu.Source)
    Write-Host ("  launch:   theme {0}, window {1}, runs {2}, measure {3} s, warm-up {4} s" -f $Theme, $WindowSize, $Runs, $MeasureSec, $WarmupSec)
    if ($script:PendingPhases.Count -gt 0) {
        Write-Host ("  pending:  {0} (explicit -Pending: threshold outcomes are PENDING and never fail the run; not a release run)" -f
            ($script:PendingPhases -join ', ')) -ForegroundColor DarkYellow
    }

    Write-Host ("  sampling nvidia-smi for {0} s (host-quiet guard) ..." -f $script:T.BusySampleSeconds)
    $busy = Get-HostBusySample -NvidiaSmi $smiPath -Seconds $script:T.BusySampleSeconds
    Write-Host ("  host:     {0}" -f $busy.note)
    if ($busy.busy) {
        Add-Invalid ("host GPU busy before the run: {0}" -f $busy.note)
        # Refusing is evidence too: record the machine and the guard, claim no phase, exit 3.
        $refusal = [ordered]@{
            schema        = 'ferrous.bench-all'
            schemaVersion = 1
            capturedAt    = $startedUtc.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
            gitSha        = $Sha
            mode          = $Mode
            machine       = $machine
            machineKey    = $machineKey
            hostBusy      = $busy
            phases        = [ordered]@{}
            pending       = @($script:PendedPhases)
            pendingNotes  = @($script:PendingNotes)
            gate          = [ordered]@{
                status   = 'INVALID'
                failures = @()
                invalid  = @($script:Invalid)
            }
            error         = 'refused to measure on a busy host; nothing was launched'
        }
        $refusalPath = Join-Path $OutDirFull ("{0}.json" -f $RunStem)
        Write-Utf8 $refusalPath (($refusal | ConvertTo-Json -Depth 12) + "`n")
        Write-Host ''
        Write-Host ("[bench] result=INVALID phases=none out={0} pending=none" -f $refusalPath) -ForegroundColor Yellow
        exit 3
    }

    # --- Baseline ------------------------------------------------------------
    if ($UpdateBaseline -and -not $DryRun) {
        Write-Host ''
        Write-Host '  WARNING: -UpdateBaseline replaces the recorded baseline.' -ForegroundColor Yellow
        Write-Host '           A baseline change is a product decision: it says "this machine''s expected cost changed",' -ForegroundColor Yellow
        Write-Host '           not "make the regression pass". Put the before/after table in the PR.' -ForegroundColor Yellow
    }
    if (-not $UpdateBaseline) {
        $baselineDoc = Read-Baseline $BaselinePath
        if ($null -eq $baselineDoc) {
            $baselineReason = 'no baseline recorded (run -UpdateBaseline on this machine); measuring and reporting only'
            Write-Host ("  baseline: missing ({0})" -f $BaselinePath) -ForegroundColor Yellow
        } else {
            $match = Test-MachineKeyMatch $baselineDoc $machineKey
            if ($match.Match) {
                $baselineComparable = $true
                $baselineReason = 'machine key matches'
            } elseif ($AllowMachineChange) {
                $baselineComparable = $true
                $baselineReason = 'machine key differs but -AllowMachineChange is set: ' + ($match.Diffs -join '; ')
            } else {
                $baselineComparable = $false
                $baselineReason = 'not comparable: ' + ($match.Diffs -join '; ')
            }
            Write-Host ("  baseline: {0} ({1})" -f $BaselinePath, $baselineReason) -ForegroundColor $(if ($baselineComparable) { 'Green' } else { 'Yellow' })
        }
    } else {
        $baselineReason = 'baseline is being re-recorded (-UpdateBaseline); comparisons skipped'
        Write-Host '  baseline: re-recording; baseline-relative checks are skipped'
    }

    # --- Shared output folders ----------------------------------------------
    $logRoot = Join-Path $OutDirFull (Join-Path 'logs' $Stamp)
    $tempRoot = Join-Path $OutDirFull (Join-Path 'temp' $Stamp)
    # Child tools write under %TEMP%; point it inside OutDir so their profile/config stores
    # and scratch files are this run's own and are removed with -KeepTemp absent.
    $childTemp = Join-Path $tempRoot 'tmp'
    New-Item -ItemType Directory -Path $logRoot, $childTemp -Force | Out-Null
    $tmpEnv = @{ TEMP = $childTemp; TMP = $childTemp }

    $renderData = [ordered]@{}
    $verticalData = $null
    $encodeRows = @()
    $encodeResult = $null
    $linkData = $null
    $soakData = $null
    $pipelineData = $null

    # =======================================================================
    # Phase 1: render_bench matrix
    # =======================================================================
    Write-Host ''
    Write-Host ("render_bench matrix ({0} scenes x {1} run(s), {2} s measured)" -f $script:RenderScenes.Count, $Runs, $MeasureSec) -ForegroundColor Cyan
    Set-PhaseGate 'render_bench'
    $phaseSw = [Diagnostics.Stopwatch]::StartNew()
    $renderStatus = 'PASS'
    $renderFailuresBefore = $script:Failures.Count

    foreach ($scene in $script:RenderScenes) {
        $rows = [System.Collections.Generic.List[object]]::new()
        $sceneLogs = [System.Collections.Generic.List[string]]::new()
        $sceneFailed = $false
        for ($run = 1; $run -le $Runs; $run++) {
            $log = Join-Path $logRoot ("render-{0}-{1}.log" -f $scene, $run)
            $json = Join-Path $logRoot ("render-{0}-{1}.json" -f $scene, $run)
            $sceneLogs.Add($log)
            # A JSON left by an earlier invocation must never stand in for this run's.
            Remove-Item -LiteralPath $json -Force -ErrorAction SilentlyContinue
            Write-Host ("  {0} run {1}/{2} ..." -f $scene, $run, $Runs)
            try {
                $cpuBefore = Get-CpuLoadPercent
                $result = Invoke-Captured -FilePath $renderBenchExe -Arguments (Get-RenderBenchArgs $scene $run $logRoot) `
                    -LogPath $log -EnvironmentOverrides $tmpEnv -PriorityClass 'High' -TimeoutSec $script:Limits.RenderBench
                $cpuAfter = Get-CpuLoadPercent
                if ($result.TimedOut) { throw "render_bench $scene timed out after $($script:Limits.RenderBench) s (no JSON result is written by a timed-out run); see $log" }
                if ($result.ExitCode -ne 0) { throw "render_bench $scene exited $($result.ExitCode); see $log" }
                # The JSON is the row; the text log is the human evidence.
                $benchRow = ConvertFrom-RenderBenchJson -Path $json -Scene $scene -LogPath $log
                $cpu = if ($null -eq $cpuBefore) { $cpuAfter } elseif ($null -eq $cpuAfter) { $cpuBefore } else { [Math]::Max($cpuBefore, $cpuAfter) }
                $benchRow | Add-Member -NotePropertyName HostCpuLoadPercent -NotePropertyValue $cpu
                $rows.Add($benchRow)
            } catch {
                $sceneFailed = $true
                Add-Failure ("render_bench {0}: {1}" -f $scene, $_.Exception.Message)
                break
            }
        }
        if ($sceneFailed -or $rows.Count -eq 0) {
            $renderStatus = 'FAIL'
            $renderData[$scene] = [ordered]@{ status = 'FAIL'; logs = @($sceneLogs); jsonFiles = @(); rows = @() }
            continue
        }

        # Median run by work mean (same selection as pipeline-budget).
        $sorted = @($rows | Sort-Object -Property WorkMeanMs)
        $medianIndex = [int][Math]::Floor(($sorted.Count - 1) / 2)
        $row = $sorted[$medianIndex]

        $hostCpu = $row.HostCpuLoadPercent
        $workApplicable = -not ($null -ne $hostCpu -and [double]$hostCpu -gt $script:T.RenderMaxCpuLoadPct)
        $entry = [ordered]@{
            status            = 'PASS'
            hostCpuLoadPercent = if ($null -eq $hostCpu) { $null } else { (Round-Metric $hostCpu 1) }
            renderer          = $row.Renderer
            workMeanMs        = (Round-Metric $row.WorkMeanMs 4)
            workP95Ms         = (Round-Metric $row.WorkP95Ms 4)
            workP99Ms         = (Round-Metric $row.WorkP99Ms 4)
            workMaxMs         = (Round-Metric $row.WorkMaxMs 4)
            composeGpuMeanMs  = (Round-Metric $row.ComposeGpuMeanMs 4)
            composeGpuP95Ms   = (Round-Metric $row.ComposeGpuP95Ms 4)
            composeGpuMaxMs   = (Round-Metric $row.ComposeGpuMaxMs 4)
            frameIntervalMs   = (Round-Metric $row.FrameIntervalMs 4)
            laggedFrames      = [int]$row.LaggedFrames
            composePasses     = (Round-Metric $row.ComposePassesPerFrame 4)
            totalPasses       = (Round-Metric $row.TotalPassesPerFrame 4)
            filterPasses      = (Round-Metric $row.FilterPassesPerFrame 4)
            nv12Passes        = (Round-Metric $row.Nv12PassesPerFrame 4)
            sourceNv12Passes  = (Round-Metric $row.SourceNv12PassesPerFrame 4)
            canvasCopies      = (Round-Metric $row.CanvasCopiesPerFrame 4)
            repeatCopies      = (Round-Metric $row.RepeatCopiesPerFrame 4)
            encoderSlotCopies = if ($null -eq $row.EncoderSlotCopiesPerFrame) { $null } else { (Round-Metric $row.EncoderSlotCopiesPerFrame 4) }
            readbacks         = (Round-Metric $row.ReadbacksPerFrame 4)
            vpBlits           = (Round-Metric $row.VpBlitsPerFrame 4)
            encodeSubmits     = (Round-Metric $row.EncodeSubmitsPerFrame 4)
            encoderSessions   = $row.EncoderSessions
            vramMB            = if ($null -eq $row.VramMB) { $null } else { (Round-Metric $row.VramMB 2) }
            studioHeld        = $row.StudioHeld
            previewGpuMs      = if ($null -eq $row.PreviewGpuMs) { $null } else { (Round-Metric $row.PreviewGpuMs 4) }
            baseline          = $null
            deltas            = $null
            logs              = @($sceneLogs)
            # The per-run tool documents are collected here by path and stay on disk under
            # logs\<stamp>\; the projectors/studio rows and unrounded numbers live in them.
            json              = $row.Json
            jsonFiles         = @($rows | ForEach-Object { $_.Json })
            runs              = @($rows | ForEach-Object { [ordered]@{ workMeanMs = (Round-Metric $_.WorkMeanMs 4); workP95Ms = (Round-Metric $_.WorkP95Ms 4); composeGpuMeanMs = (Round-Metric $_.ComposeGpuMeanMs 4); json = $_.Json } })
        }
        Write-Host ("    work mean {0} ms | compose GPU {1} ms | passes {2}/f | copies {3}/f | readbacks {4}/f | lagged {5}" -f
            (Format-Num $entry.workMeanMs), (Format-Num $entry.composeGpuMeanMs), (Format-Num $entry.totalPasses),
            (Format-Num $entry.canvasCopies), (Format-Num $entry.readbacks), $entry.laggedFrames)

        if ($baselineComparable -and $baselineDoc) {
            $baseRow = $null
            if ($baselineDoc.PSObject.Properties['renderBench'] -and $baselineDoc.renderBench.PSObject.Properties[$scene]) {
                $baseRow = $baselineDoc.renderBench.$scene
            }
            if ($null -eq $baseRow) {
                Write-Host '    note: no baseline row for this scene; reporting only' -ForegroundColor Yellow
            } else {
                $baselineWork = [double]$baseRow.workMeanMs
                $workLimit = $baselineWork * (1.0 + ($script:T.RenderWorkMeanRisePct / 100.0))
                $entry.baseline = [ordered]@{
                    workMeanMs       = $baselineWork
                    composeGpuMeanMs = [double]$baseRow.composeGpuMeanMs
                    totalPasses      = [double]$baseRow.totalPasses
                    canvasCopies     = [double]$baseRow.canvasCopies
                    readbacks        = [double]$baseRow.readbacks
                    repeatCopies     = [double]$baseRow.repeatCopies
                    encoderSlotCopies = $baseRow.encoderSlotCopies
                    vpBlits          = [double]$baseRow.vpBlits
                    encodeSubmits    = [double]$baseRow.encodeSubmits
                }
                $entry.deltas = [ordered]@{
                    workMeanPct = if ($baselineWork -gt 0) { (Round-Metric ((($entry.workMeanMs / $baselineWork) - 1.0) * 100.0) 2) } else { $null }
                }
                Write-Host ("    baseline work {0} ms (limit +{1}% = {2} ms)" -f
                    (Format-Num $baselineWork), $script:T.RenderWorkMeanRisePct, (Format-Num $workLimit))
                if (-not $workApplicable) {
                    Write-Host ("    note: host CPU {0:N0}% > {1}%; work mean is not compared (counters still gated)" -f
                        $hostCpu, $script:T.RenderMaxCpuLoadPct) -ForegroundColor Yellow
                } elseif ($entry.workMeanMs -gt ($workLimit + 1e-9)) {
                    Add-Failure ("render_bench {0}: work mean {1} ms is above the baseline {2} ms + {3}% (limit {4} ms)" -f
                        $scene, (Format-Num $entry.workMeanMs), (Format-Num $baselineWork),
                        $script:T.RenderWorkMeanRisePct, (Format-Num $workLimit))
                    $entry.status = 'FAIL'
                }
                $counterChecks = @(
                    @{ Name = 'compose passes/frame'; Base = [double]$baseRow.composePasses; Now = [double]$entry.composePasses },
                    @{ Name = 'total passes/frame'; Base = [double]$baseRow.totalPasses; Now = [double]$entry.totalPasses },
                    @{ Name = 'canvas copies/frame'; Base = [double]$baseRow.canvasCopies; Now = [double]$entry.canvasCopies },
                    @{ Name = 'repeat copies/frame'; Base = [double]$baseRow.repeatCopies; Now = [double]$entry.repeatCopies },
                    @{ Name = 'readbacks/frame'; Base = [double]$baseRow.readbacks; Now = [double]$entry.readbacks },
                    @{ Name = 'vp blits/frame'; Base = [double]$baseRow.vpBlits; Now = [double]$entry.vpBlits },
                    @{ Name = 'encode submits/frame'; Base = [double]$baseRow.encodeSubmits; Now = [double]$entry.encodeSubmits }
                )
                if ($null -ne $baseRow.encoderSlotCopies -and $null -ne $entry.encoderSlotCopies) {
                    $counterChecks += @{ Name = 'encoder slot copies/frame'; Base = [double]$baseRow.encoderSlotCopies; Now = [double]$entry.encoderSlotCopies }
                }
                foreach ($check in $counterChecks) {
                    if ($check.Now -gt ($check.Base + $script:T.RenderCounterSlack + 1e-9)) {
                        Add-Failure ("render_bench {0}: {1} = {2} is above the baseline {3} (any new pass/copy/read-back fails)" -f
                            $scene, $check.Name, (Format-Num $check.Now), (Format-Num $check.Base))
                        $entry.status = 'FAIL'
                    }
                }
            }
        }
        if ($entry.status -ne 'PASS') { $renderStatus = 'FAIL' }
        $renderData[$scene] = $entry
    }
    $phaseSw.Stop()
    if ($script:Failures.Count -gt $renderFailuresBefore) { $renderStatus = 'FAIL' }
    # A pended render_bench phase reports every per-scene threshold outcome as PENDING (not
    # PASS/FAIL); the numbers (work mean, counters, logs, JSON paths) are kept as measured.
    if ($script:PendingPhases -contains 'render_bench') {
        foreach ($pendedScene in @($renderData.Keys)) {
            $renderData[$pendedScene].status = 'PENDING'
        }
    }
    Add-Phase 'render_bench' $renderStatus $phaseSw.Elapsed.TotalSeconds (Join-Path $logRoot 'render-*.log') $renderData `
        ("{0} scenes, {1} run(s), median work mean" -f $script:RenderScenes.Count, $Runs)

    # =======================================================================
    # Phase 2: pipeline-budget (its own six-scene gate)
    # =======================================================================
    Write-Host ''
    Write-Host 'pipeline-budget (six scenes, its own baseline)' -ForegroundColor Cyan
    Set-PhaseGate 'pipeline_budget'
    $phaseSw = [Diagnostics.Stopwatch]::StartNew()
    $log = Join-Path $logRoot 'pipeline-budget.log'
    $result = Invoke-Captured -FilePath $pwshExeFull -Arguments (Get-PipelineBudgetArgs) `
        -LogPath $log -EnvironmentOverrides $tmpEnv -TimeoutSec $script:Limits.PipelineBudget
    $phaseSw.Stop()

    $summary = ''
    $regressions = $null
    $m = [regex]::Match($result.Text, '(?m)^PASS: no regressions in (\d+) scene')
    if ($m.Success) {
        $summary = "PASS: no regressions in $($m.Groups[1].Value) scene(s)"
    } else {
        $m = [regex]::Match($result.Text, '(?m)^REGRESSIONS \((\d+)\):')
        if ($m.Success) { $regressions = [int]$m.Groups[1].Value; $summary = "REGRESSIONS ($regressions)" }
        $m = [regex]::Match($result.Text, '(?m)^pipeline-budget: error: (.+)$')
        if ($m.Success) { $summary = 'tool error: ' + $m.Groups[1].Value.Trim() }
    }
    $pipelineStatus = 'PASS'
    if ($result.TimedOut) {
        $pipelineStatus = 'FAIL'
        Add-Failure ("pipeline-budget timed out after {0} s (see {1})" -f $script:Limits.PipelineBudget, $log)
    } elseif ($result.ExitCode -eq 2) {
        $pipelineStatus = 'FAIL'
        Add-Failure ("pipeline-budget regressed ({0}); see {1}" -f $summary, $log)
    } elseif ($result.ExitCode -ne 0) {
        $pipelineStatus = 'FAIL'
        Add-Failure ("pipeline-budget did not pass (exit {0}: {1}); see {2}" -f $result.ExitCode, $summary, $log)
    }
    $pipelineData = [ordered]@{
        exitCode    = $result.ExitCode
        summary     = $summary
        regressions = $regressions
        seconds     = $result.Seconds
    }
    Add-Phase 'pipeline_budget' $pipelineStatus $result.Seconds $log $pipelineData $summary

    # =======================================================================
    # Phase 3: Qt preview cadence (--bench, 8 s x Runs)
    # =======================================================================
    Write-Host ''
    Write-Host ("preview cadence (--bench, {0} s x {1})" -f $script:PreviewBenchSeconds, $Runs) -ForegroundColor Cyan
    Set-PhaseGate 'preview'
    $phaseSw = [Diagnostics.Stopwatch]::StartNew()
    $previewRuns = [System.Collections.Generic.List[object]]::new()
    $previewStatus = 'PASS'
    $previewFailuresBefore = $script:Failures.Count
    $watchdogMs = ($script:PreviewBenchSeconds + 30) * 1000
    $qtEnv = @{
        FERROUS_PERF_LOG           = '1'
        QT_ASSUME_STDERR_HAS_CONSOLE = '1'
        PATH                       = ("{0};{1}" -f $QtBinDir, $env:PATH)
        TEMP                       = $childTemp
        TMP                        = $childTemp
    }

    for ($run = 1; $run -le $Runs; $run++) {
        $runDir = Join-Path $tempRoot ("preview-{0}" -f $run)
        $verifyDir = Join-Path $runDir 'verify'
        New-Item -ItemType Directory -Path $verifyDir -Force | Out-Null
        $log = Join-Path $logRoot ("preview-{0}.log" -f $run)
        Write-Host ("  run {0}/{1} ..." -f $run, $Runs)
        try {
            $result = Invoke-Captured -FilePath $qtExe -Arguments (Get-PreviewArgs $verifyDir $watchdogMs) `
                -LogPath $log -EnvironmentOverrides $qtEnv -TimeoutSec $script:Limits.Preview
            if ($result.TimedOut) { throw "ferrous_qt --bench timed out after $($script:Limits.Preview) s" }
            if ($result.ExitCode -ne 0) { throw "ferrous_qt --bench exited $($result.ExitCode); see $log" }
            $parsed = ConvertFrom-PreviewLog -Text $result.Text -Warmup $WarmupSec -LogPath $log
            $parsed | Add-Member -NotePropertyName ExitCode -NotePropertyValue $result.ExitCode

            if ($parsed.CompositorSamples -lt $script:T.PreviewMinSamples -or $parsed.RingSamples -lt $script:T.PreviewMinSamples) {
                throw ("only {0} compositor / {1} ring sample(s); need >= {2} (did --bench log?)" -f
                    $parsed.CompositorSamples, $parsed.RingSamples, $script:T.PreviewMinSamples)
            }
            if (-not $parsed.EnginePathSeen) {
                Add-Failure ("preview run {0}: the pane never used the engine shared texture (path '{1}'); the cadence ratio is not meaningful" -f
                    $run, $parsed.StatsPath)
                $previewStatus = 'FAIL'
            }

            $ratio = $null
            if ($null -ne $parsed.CompositorMean -and $null -ne $parsed.RingFpsMean -and $parsed.RingFpsMean -gt 0) {
                $ratio = $parsed.CompositorMean / $parsed.RingFpsMean
                $parsed | Add-Member -NotePropertyName Ratio -NotePropertyValue $ratio
                $limit = $script:T.PreviewRatioMax * $parsed.RingFpsMean
                Write-Host ("    compositor {0} fps / ring {1} fps = {2} (limit {3} fps = {4} x ring)" -f
                    (Format-Num $parsed.CompositorMean), (Format-Num $parsed.RingFpsMean), (Format-Num $ratio '0.000'), (Format-Num $limit), $script:T.PreviewRatioMax)
                if ($parsed.CompositorMean -gt ($limit + 1e-9)) {
                    Add-Failure ("preview run {0}: compositor {1} fps is above {2} x ring {3} fps (limit {4} fps)" -f
                        $run, (Format-Num $parsed.CompositorMean), $script:T.PreviewRatioMax,
                        (Format-Num $parsed.RingFpsMean), (Format-Num $limit))
                    $previewStatus = 'FAIL'
                }
            } else {
                Add-Failure ("preview run {0}: no ring fps (the engine ring published nothing); cannot judge the cadence" -f $run)
                $previewStatus = 'FAIL'
            }
            if (-not $parsed.FramesAdvanced -or $parsed.FrozenPairs -gt $script:T.PreviewFrozenPairsMax) {
                Add-Failure ("preview run {0}: ring frames did not advance (first {1}, last {2}, {3} frozen stats pair(s), limit {4})" -f
                    $run, $parsed.FramesFirst, $parsed.FramesLast, $parsed.FrozenPairs, $script:T.PreviewFrozenPairsMax)
                $previewStatus = 'FAIL'
            }
            $previewRuns.Add($parsed)
        } catch {
            Add-Failure ("preview run {0}: {1}" -f $run, $_.Exception.Message)
            $previewStatus = 'FAIL'
        }
    }

    $previewSummary = $null
    if ($previewRuns.Count -gt 0) {
        $comps = @($previewRuns | ForEach-Object { [double]$_.CompositorMean })
        $rings = @($previewRuns | ForEach-Object { [double]$_.RingFpsMean })
        $ratios = @($previewRuns | Where-Object { $null -ne $_.Ratio } | ForEach-Object { [double]$_.Ratio })
        $previewSummary = [ordered]@{
            runs            = @($previewRuns | ForEach-Object {
                    [ordered]@{
                        log           = $_.Log
                        compositorFps = (Round-Metric $_.CompositorMean 3)
                        compositorMax = (Round-Metric $_.CompositorMax 3)
                        ringFps       = (Round-Metric $_.RingFpsMean 3)
                        ratio         = if ($null -eq $_.Ratio) { $null } else { (Round-Metric $_.Ratio 4) }
                        framesFirst   = $_.FramesFirst
                        framesLast    = $_.FramesLast
                        frozenPairs   = $_.FrozenPairs
                        path          = $_.StatsPath
                        generation    = $_.Generation
                        samples       = $_.CompositorSamples
                    }
                })
            compositorFps   = (Round-Metric (Get-Median ([double[]]$comps)) 3)
            ringFps         = (Round-Metric (Get-Median ([double[]]$rings)) 3)
            ratio           = if ($ratios.Count) { (Round-Metric (Get-Median ([double[]]$ratios)) 4) } else { $null }
            limitRatio      = $script:T.PreviewRatioMax
            status          = $previewStatus
        }
        # reduceMotion is an OS accessibility setting; the shell logs what it observed.
        if ((@($previewRuns)[0].Log) -and (Test-Path -LiteralPath (@($previewRuns)[0].Log))) {
            $line = Select-String -LiteralPath (@($previewRuns)[0].Log) -Pattern 'reduce motion:\s*(on|off)' -ErrorAction SilentlyContinue |
                Select-Object -First 1
            if ($line -and $line.Line -match 'reduce motion:\s*(?<v>on|off)') {
                $machine['reduceMotion'] = $Matches['v']
            }
        }
    } else {
        $previewSummary = [ordered]@{ status = 'FAIL'; runs = @(); ratio = $null; limitRatio = $script:T.PreviewRatioMax }
    }
    $phaseSw.Stop()
    if ($script:Failures.Count -gt $previewFailuresBefore) { $previewStatus = 'FAIL' }
    $previewSummary['status'] = if ($script:PendingPhases -contains 'preview') { 'PENDING' } else { $previewStatus }
    Add-Phase 'preview' $previewStatus $phaseSw.Elapsed.TotalSeconds $logRoot $previewSummary `
        ("compositor/ring ratio limit {0}; frames must advance" -f $script:T.PreviewRatioMax)

    # =======================================================================
    # Phase 4 (Full/Soak): vertical-cost
    # =======================================================================
    if ($Mode -in @('Full', 'Soak')) {
        Write-Host ''
        Write-Host 'vertical-cost (animated, 20 s per state)' -ForegroundColor Cyan
        Set-PhaseGate 'vertical_cost'
        $phaseSw = [Diagnostics.Stopwatch]::StartNew()
        $log = Join-Path $logRoot 'vertical-cost.log'
        $verticalDir = Join-Path $logRoot 'vertical-cost'
        $verticalJson = Join-Path $verticalDir 'vertical-cost.json'
        $result = Invoke-Captured -FilePath $pwshExeFull -Arguments (Get-VerticalCostArgs -OutDir $verticalDir -JsonPath $verticalJson -KeepRuns ([bool]$KeepTemp) -QtBinDir $QtBinDir) `
            -LogPath $log -EnvironmentOverrides $tmpEnv -TimeoutSec $script:Limits.VerticalCost
        $phaseSw.Stop()
        $verticalStatus = 'PASS'
        $verticalData = $null
        $verticalFailuresBefore = $script:Failures.Count
        if ($result.TimedOut) {
            $verticalStatus = 'FAIL'
            Add-Failure ("vertical-cost timed out after {0} s (see {1})" -f $script:Limits.VerticalCost, $log)
        } elseif ($result.ExitCode -notin @(0, 2)) {
            $verticalStatus = 'FAIL'
            Add-Failure ("vertical-cost exited {0} (see {1})" -f $result.ExitCode, $log)
        } elseif (-not (Test-Path -LiteralPath $verticalJson)) {
            # Exit 2 before the JSON is written is the tool refusing to measure (e.g. missing exe):
            # "not measured" is INVALID by its own contract, never a regression.
            if ($result.ExitCode -eq 2) {
                $verticalStatus = 'INVALID'
                Add-Invalid ("vertical-cost could not measure (exit 2, no JSON result); see {0}" -f $log)
            } else {
                $verticalStatus = 'FAIL'
                Add-Failure ("vertical-cost wrote no JSON at {0}; see {1}" -f $verticalJson, $log)
            }
        } else {
            try {
                $verticalData = ConvertFrom-VerticalCostJson -Path $verticalJson -LogPath $log
            } catch {
                $verticalStatus = 'FAIL'
                Add-Failure ("vertical-cost: {0} (see {1})" -f $_.Exception.Message, $log)
            }
        }
        if ($null -ne $verticalData) {
            $verticalVerdict = [string]$verticalData['verdict']
            $verticalInvalid = @($verticalData['invalid'] | Where-Object { $_ })
            $missingStates = @(@('vVisible', 'vClosed', 'vFloor') | Where-Object { -not $verticalData.Contains($_) })
            if ($result.ExitCode -eq 2 -or $verticalVerdict -ne 'PASS') {
                $verticalStatus = 'INVALID'
                $reason = if ($verticalInvalid.Count) { $verticalInvalid -join '; ' } else { "verdict {0} (exit {1})" -f $verticalVerdict, $result.ExitCode }
                Add-Invalid ("vertical-cost run is not comparable: {0} (see {1})" -f $reason, $log)
            } elseif ($missingStates.Count -gt 0) {
                $verticalStatus = 'INVALID'
                Add-Invalid ("vertical-cost JSON has {0} of 3 states ({1} missing); see {2}" -f
                    (3 - $missingStates.Count), ($missingStates -join ', '), $log)
            } else {
                $delta = $verticalData.vVisible.d3dAvg - $verticalData.vClosed.d3dAvg
                Write-Host ("    V visible {0}% / V closed {1}% / floor {2}% 3D; V-visible delta {3:+0.0;-0.0;0.0} pp; engine vertical canvas {4} ms" -f
                    (Format-Num $verticalData.vVisible.d3dAvg '0.0'), (Format-Num $verticalData.vClosed.d3dAvg '0.0'),
                    (Format-Num $verticalData.vFloor.d3dAvg '0.0'), $delta,
                    (Format-Num $verticalData.vVisible.canvasMs '0.000'))
                if ($baselineComparable -and $baselineDoc -and $baselineDoc.PSObject.Properties['vertical']) {
                    foreach ($slot in @('vVisible', 'vClosed', 'vFloor')) {
                        if (-not $baselineDoc.vertical.PSObject.Properties[$slot]) { continue }
                        $baseState = $baselineDoc.vertical.$slot
                        $limit = [double]$baseState.d3dAvg + $script:T.Vertical3dRisePp
                        if ($verticalData[$slot].d3dAvg -gt ($limit + 1e-9)) {
                            Add-Failure ("vertical-cost {0}: 3D {1}% avg is above the baseline {2}% + {3} pp (limit {4}%)" -f
                                $slot, (Format-Num $verticalData[$slot].d3dAvg '0.0'), (Format-Num $baseState.d3dAvg '0.0'),
                                $script:T.Vertical3dRisePp, (Format-Num $limit '0.0'))
                            $verticalStatus = 'FAIL'
                        }
                        if ($null -ne $baseState.canvasMs -and $null -ne $verticalData[$slot].canvasMs) {
                            $msLimit = [double]$baseState.canvasMs * (1.0 + ($script:T.VerticalMsRisePct / 100.0))
                            if ($verticalData[$slot].canvasMs -gt ($msLimit + 1e-9)) {
                                Add-Failure ("vertical-cost {0}: vertical canvas {1} ms is above the baseline {2} ms + {3}% (limit {4} ms)" -f
                                    $slot, (Format-Num $verticalData[$slot].canvasMs '0.000'), (Format-Num $baseState.canvasMs '0.000'),
                                    $script:T.VerticalMsRisePct, (Format-Num $msLimit '0.000'))
                                $verticalStatus = 'FAIL'
                            }
                        }
                    }
                }
            }
        }
        $phaseSw.Stop()
        if ($script:Failures.Count -gt $verticalFailuresBefore) { $verticalStatus = 'FAIL' }
        Add-Phase 'vertical_cost' $verticalStatus $phaseSw.Elapsed.TotalSeconds $log $verticalData `
            ("V visible/closed/floor 3D; 3D noise allowance {0} pp; exit 2 = INVALID" -f $script:T.Vertical3dRisePp)
        # The tool removes its own per-state profile stores unless -Keep was forwarded; nothing
        # in %TEMP% is left to sweep.

        # ===================================================================
        # Phase 5 (Full/Soak): gpu-encode-budget
        # ===================================================================
        Write-Host ''
        Write-Host 'gpu-encode-budget (nvenc, x264; 40 s of app-pid GPU sampling each)' -ForegroundColor Cyan
        Set-PhaseGate 'encode_budget'
        $phaseSw = [Diagnostics.Stopwatch]::StartNew()
        $log = Join-Path $logRoot 'gpu-encode-budget.log'
        $encodeDir = Join-Path $logRoot 'encode-budget'
        $encodeWork = Join-Path $tempRoot 'encode-budget'
        $encodeJson = Join-Path $encodeDir 'gpu-encode-budget.json'
        $result = Invoke-Captured -FilePath $pwshExeFull -Arguments (Get-EncodeBudgetArgs -OutDir $encodeDir -WorkDir $encodeWork -JsonPath $encodeJson -QtBinDir $QtBinDir) `
            -LogPath $log -EnvironmentOverrides $tmpEnv -TimeoutSec $script:Limits.EncodeBudget
        $phaseSw.Stop()
        $encodeStatus = 'PASS'
        $encodeRows = @()
        $encodeResult = $null
        $encodeFailuresBefore = $script:Failures.Count
        if ($result.TimedOut) {
            $encodeStatus = 'FAIL'
            Add-Failure ("gpu-encode-budget timed out after {0} s (see {1})" -f $script:Limits.EncodeBudget, $log)
        } elseif (-not (Test-Path -LiteralPath $encodeJson)) {
            $encodeStatus = 'FAIL'
            Add-Failure ("gpu-encode-budget wrote no JSON at {0}; see {1}" -f $encodeJson, $log)
        } else {
            try {
                $encodeResult = ConvertFrom-EncodeBudgetJson -Path $encodeJson -LogPath $log
                $encodeRows = @($encodeResult.rows)
            } catch {
                $encodeStatus = 'FAIL'
                Add-Failure ("gpu-encode-budget: {0} (see {1})" -f $_.Exception.Message, $log)
            }
        }
        if ($null -ne $encodeResult) {
            if ($result.ExitCode -eq 2) {
                # Missing exe / unknown row: a setup error, not a bad measurement.
                $encodeStatus = 'FAIL'
                $setupText = if ($encodeResult.error) { $encodeResult.error } else { 'no error text in the JSON' }
                Add-Failure ("gpu-encode-budget setup error (exit 2): {0}; see {1}" -f $setupText, $log)
            } elseif ($encodeResult.verdict -eq 'INVALID' -or $result.ExitCode -eq 1) {
                # Every row is named below; the tool's own verdict is the row-level gate.
                $encodeStatus = 'FAIL'
            }
        }
        if ($encodeRows.Count -eq 0 -and $encodeStatus -eq 'PASS') {
            $encodeStatus = 'FAIL'
            Add-Failure ("gpu-encode-budget JSON has no rows; see {0}" -f $log)
        }
        foreach ($row in $encodeRows) {
            $sessionsText = if ($null -ne $row.engineSessions) { [string][int]$row.engineSessions } else { 'n/a' }
            Write-Host ("    {0}: 3D {1}% avg / {2}% max, VideoEncode {3}%, sessions {4}{5}" -f
                $row.row, (Format-Num $row.d3dAvg '0.0'), (Format-Num $row.d3dMax '0.0'), (Format-Num $row.vencAvg '0.0'),
                $sessionsText,
                $(if ($row.valid) { '' } else { ' (INVALID: ' + $row.note + ')' }))
            if (-not $row.valid) {
                Add-Failure ("encode row {0} is INVALID: {1}" -f $row.row, $row.note)
                $encodeStatus = 'FAIL'
            } elseif ($row.soakResult -eq 'FAIL') {
                Add-Failure ("encode row {0}: the soak reported RESULT=FAIL ({1})" -f $row.row, $row.soakLog)
                $encodeStatus = 'FAIL'
            } elseif ($row.soakResult -eq 'INVALID') {
                Add-Invalid ("encode row {0}: the soak reported RESULT=INVALID (host busy); the counters are not a valid gate" -f $row.row)
                if ($encodeStatus -eq 'PASS') { $encodeStatus = 'INVALID' }
            }
            if ($null -ne $row.engineSessions -and $row.engineSessions -lt 1 -and
                $row.row -match 'nvenc' -and $row.valid) {
                Write-Host ("    note: {0} is marked valid but logged no encoder session; check the engine log" -f $row.row) -ForegroundColor Yellow
            }
            if ($baselineComparable -and $baselineDoc -and $baselineDoc.PSObject.Properties['encode'] -and
                $baselineDoc.encode.PSObject.Properties[$row.row]) {
                $baseRow = $baselineDoc.encode.($row.row)
                $limit = [double]$baseRow.d3dAvg + $script:T.Encode3dRisePp
                if ($row.d3dAvg -gt ($limit + 1e-9)) {
                    Add-Failure ("encode row {0}: 3D {1}% avg is above the baseline {2}% + {3} pp (limit {4}%)" -f
                        $row.row, (Format-Num $row.d3dAvg '0.0'), (Format-Num $baseRow.d3dAvg '0.0'),
                        $script:T.Encode3dRisePp, (Format-Num $limit '0.0'))
                    $encodeStatus = 'FAIL'
                }
            }
        }
        if ($script:Failures.Count -gt $encodeFailuresBefore) { $encodeStatus = 'FAIL' }
        Add-Phase 'encode_budget' $encodeStatus $phaseSw.Elapsed.TotalSeconds $log $encodeRows `
            ("{0} row(s); 3D allowance {1} pp over baseline; exit 1 = INVALID rows, 2 = setup error" -f
                $encodeRows.Count, $script:T.Encode3dRisePp)
        # The tool's soak logs live in $encodeDir and its isolated config in $encodeWork (under
        # tempRoot, removed unless -KeepTemp); nothing is written to %TEMP% root any more.

        # ===================================================================
        # Phase 6 (Full/Soak): Link loopback soak
        # ===================================================================
        Write-Host ''
        Write-Host ("Link loopback soak ({0} min, jpeg85)" -f $LinkMinutes) -ForegroundColor Cyan
        Set-PhaseGate 'link_soak'
        $phaseSw = [Diagnostics.Stopwatch]::StartNew()
        $linkDir = Join-Path $OutDirFull (Join-Path 'link' $Stamp)
        New-Item -ItemType Directory -Path $linkDir -Force | Out-Null
        $log = Join-Path $logRoot 'soak-link.log'
        $reportPath = Join-Path $linkDir 'report.txt'
        $linkJson = Join-Path $linkDir 'report.json'
        $result = Invoke-Captured -FilePath $pwshExeFull -Arguments (Get-LinkSoakArgs $linkDir $linkJson) `
            -LogPath $log -EnvironmentOverrides $tmpEnv -TimeoutSec $script:Limits.LinkSoak
        $phaseSw.Stop()
        $linkStatus = 'PASS'
        if ($result.TimedOut) {
            $linkStatus = 'FAIL'
            Add-Failure ("soak-link timed out after {0} s (see {1})" -f $script:Limits.LinkSoak, $log)
        } elseif (-not (Test-Path -LiteralPath $linkJson)) {
            $linkStatus = 'FAIL'
            Add-Failure ("soak-link wrote no JSON at {0} (report: {1}); see {2}" -f $linkJson, $reportPath, $log)
        } else {
            try {
                $linkData = ConvertFrom-LinkJson -Path $linkJson -ReportPath $reportPath
                $linkMismatch = @(Test-LinkReportMatchesRun -Data $linkData -Minutes $LinkMinutes)
                if ($linkMismatch.Count -gt 0) {
                    # The document does not describe this run (a partial read, or a result written
                    # by something other than the soak this phase just ran). Read it once more
                    # before failing: the tool writes report.json at its result step and the read
                    # can land against a file that is still being replaced.
                    Write-Host ("    note: {0} does not describe this run yet ({1}); re-reading it once" -f
                        $linkJson, ($linkMismatch -join '; ')) -ForegroundColor Yellow
                    Start-Sleep -Milliseconds 1500
                    $linkData = ConvertFrom-LinkJson -Path $linkJson -ReportPath $reportPath
                    $linkMismatch = @(Test-LinkReportMatchesRun -Data $linkData -Minutes $LinkMinutes)
                    if ($linkMismatch.Count -gt 0) {
                        # Fail with what it actually says; the phase is not gated on numbers that
                        # belong to another measurement. The document is still recorded as data so
                        # the evidence shows what was read.
                        $linkStatus = 'FAIL'
                        Add-Failure ("soak-link report.json at {0} does not describe the {1} min run it was asked for ({2}); nothing from it is gated (see {3})" -f
                            $linkJson, $LinkMinutes, ($linkMismatch -join '; '), $log)
                    }
                }
                if ($null -ne $linkData) {
                    $linkData.matchesRun = ($linkMismatch.Count -eq 0)
                    $linkData.runMismatch = @($linkMismatch)
                }
            } catch {
                $linkStatus = 'FAIL'
                Add-Failure ("soak-link: {0} (see {1})" -f $_.Exception.Message, $log)
            }
        }
        if ($null -ne $linkData -and $linkData.matchesRun) {
            $linkFailuresBefore = $script:Failures.Count
            if ($linkData.result -ne 'PASS') {
                $resultText = if ($linkData.result) { $linkData.result } else { 'missing verdict' }
                Add-Failure ("Link soak {0} (tool exit {1}); see {2}" -f $resultText, $result.ExitCode, $reportPath)
                $linkStatus = 'FAIL'
            }
            if ($null -ne $linkData.handoffP95) {
                Write-Host ("    hand-off p50 {0} ms, p95 {1} ms, max {2} ms over {3} picture(s) (limits p95 {4}, max {5})" -f
                    (Format-Num $linkData.handoffP50 0), (Format-Num $linkData.handoffP95 0), (Format-Num $linkData.handoffMax 0),
                    (Format-Num $linkData.handoffSamples 0), $script:T.LinkP95Ms, $script:T.LinkMaxMs)
                if ($linkData.handoffP95 -gt $script:T.LinkP95Ms) {
                    Add-Failure ("Link hand-off p95 {0} ms is over the {1} ms limit" -f (Format-Num $linkData.handoffP95 0), $script:T.LinkP95Ms)
                    $linkStatus = 'FAIL'
                }
                if ($linkData.handoffMax -gt $script:T.LinkMaxMs) {
                    Add-Failure ("Link hand-off max {0} ms is over the {1} ms limit" -f (Format-Num $linkData.handoffMax 0), $script:T.LinkMaxMs)
                    $linkStatus = 'FAIL'
                }
                if ($linkData.handoffP95 -gt $script:T.LinkP95AdvisoryMs -or $linkData.handoffMax -gt $script:T.LinkMaxAdvisoryMs) {
                    Write-Host ("    note: above AUDIT-LINK's advisory p95 {0} / max {1} ms; record it, investigate if it repeats" -f
                        $script:T.LinkP95AdvisoryMs, $script:T.LinkMaxAdvisoryMs) -ForegroundColor Yellow
                }
            } else {
                Write-Host '    note: the result document has no hand-off percentile series (rebuild link_soak)' -ForegroundColor Yellow
            }
            if ($null -ne $linkData.queueP95KB) {
                Write-Host ("    queue p95 {0} KB over {1} client(s), max/client {2} KB (limit {3} KB), video max {4}/{5} frames, {6} cut(s)" -f
                    $linkData.queueP95KB, (Format-Num $linkData.queueClients 0), $linkData.queueMaxClientKB,
                    $linkData.queueLimitKB, (Format-Num $linkData.queueVideoMaxFrames 0), (Format-Num $linkData.queueVideoLimitFrames 0),
                    (Format-Num $linkData.queueCuts 0))
            }
            if ($null -ne $linkData.audioRatio) {
                Write-Host ("    audio {0} x nominal over {1} s connected (denominator; {2} s down excluded of {3} s wall; need >= {4})" -f
                    (Format-Num $linkData.audioRatio '0.000'), (Format-Num $linkData.audioConnectedSec '0.0'),
                    (Format-Num $linkData.audioDownSec '0.0'), (Format-Num $linkData.audioWallSec '0.0'), (Format-Num $linkData.audioRequired '0.000'))
            }
            if ($script:Failures.Count -gt $linkFailuresBefore) { $linkStatus = 'FAIL' }
        }
        Add-Phase 'link_soak' $linkStatus $phaseSw.Elapsed.TotalSeconds $reportPath $linkData `
            ("{0} min, jpeg85; report in {1}{2}" -f $LinkMinutes, $linkDir,
                $(if ($null -ne $linkData -and -not $linkData.matchesRun) {
                    '; report.json did not describe this run: ' + (@($linkData.runMismatch) -join '; ')
                } else { '' }))

        # ===================================================================
        # Phase 7 (Soak only): A/V recording soak
        # ===================================================================
        if ($Mode -eq 'Soak') {
            Write-Host ''
            Write-Host ("A/V recording soak ({0} min, Qt shell)" -f $AvMinutes) -ForegroundColor Cyan
            Set-PhaseGate 'soak_av'
            $phaseSw = [Diagnostics.Stopwatch]::StartNew()
            $soakDir = Join-Path $OutDirFull (Join-Path 'soak' $Stamp)
            New-Item -ItemType Directory -Path $soakDir -Force | Out-Null
            $soakOutput = Join-Path $soakDir 'soak.mkv'
            $log = Join-Path $logRoot 'soak-av.log'
            $soakTimeout = $script:Limits.SoakAvBase + ($AvMinutes * 60)
            $result = Invoke-Captured -FilePath $pwshExeFull -Arguments (Get-SoakAvArgs $soakOutput (Join-Path $tempRoot 'soak-av')) `
                -LogPath $log -EnvironmentOverrides $tmpEnv -TimeoutSec $soakTimeout
            $phaseSw.Stop()
            $soakStatus = 'PASS'
            $soakReport = $soakOutput + '.report.txt'
            if (-not (Test-Path -LiteralPath $soakReport)) {
                # soak-av follows the Qt shell's actual container: an engine-default .mp4 makes
                # its report <stem>.mp4.report.txt. Both live in this run's soak folder.
                $candidate = Get-ChildItem -LiteralPath $soakDir -Filter 'soak.*.report.txt' -File -ErrorAction SilentlyContinue |
                    Sort-Object LastWriteTime -Descending | Select-Object -First 1
                if ($candidate) { $soakReport = $candidate.FullName }
            }
            if ($result.TimedOut) {
                $soakStatus = 'FAIL'
                Add-Failure ("soak-av timed out after {0} s (see {1})" -f $soakTimeout, $log)
            } elseif (-not (Test-Path -LiteralPath $soakReport)) {
                $soakStatus = 'FAIL'
                Add-Failure ("soak-av wrote no report at {0}; see {1}" -f $soakReport, $log)
            } else {
                $soakData = ConvertFrom-SoakReport -Text (Get-Content -LiteralPath $soakReport -Raw) -ReportPath $soakReport
                Write-Host ("    duration {0} s of {1} s wall; frames {2} of {3}; shortfall {4}%; PTS gaps {5}; A/V delta {6} s; host quiet {7}" -f
                    (Format-Num $soakData.containerSec '0.000'), (Format-Num $soakData.measuredSec '0.0'),
                    $soakData.videoFrames, $soakData.expectedFrames, (Format-Num $soakData.shortfallPct '0.000'),
                    $(if ($null -ne $soakData.ptsGaps) { $soakData.ptsGaps } else { 'n/a' }),
                    (Format-Num $soakData.avDeltaSec '0.000'), $soakData.hostQuiet)
                switch ($soakData.result) {
                    'PASS' { }
                    'INVALID' {
                        $soakStatus = 'INVALID'
                        Add-Invalid ("A/V soak RESULT=INVALID (the host was busy); media numbers are listed but not a gate: {0}" -f $soakReport)
                    }
                    default {
                        $soakStatus = 'FAIL'
                        Add-Failure ("A/V soak RESULT={0} (exit {1}); see {2}" -f $soakData.result, $result.ExitCode, $soakReport)
                    }
                }
            }
            Add-Phase 'soak_av' $soakStatus $phaseSw.Elapsed.TotalSeconds $soakReport $soakData `
                ("{0} min; engine-default scene, MKV" -f $AvMinutes)
        }
    }

    # Outside any phase now: anything added from here on gates the run normally.
    $script:CurrentPhase = ''
    $script:PhasePended = $false

    # =======================================================================
    # Baseline update
    # =======================================================================
    $baselineUpdated = $false
    $recordedBaseline = $null
    if ($UpdateBaseline) {
        $previewForBaseline = $null
        if ($previewSummary -and $null -ne $previewSummary.ratio) {
            $previewForBaseline = [pscustomobject]@{
                compositorFps = $previewSummary.compositorFps
                ringFps       = $previewSummary.ringFps
                ratio         = $previewSummary.ratio
            }
        }
        # Only successfully measured scenes belong in a baseline; a pended phase is not baseline
        # material at all (its threshold was explicitly not decided).
        $pended = $script:PendingPhases
        $measuredScenes = [ordered]@{}
        if ($pended -notcontains 'render_bench') {
            foreach ($scene in $renderData.Keys) {
                $entry = $renderData[$scene]
                if ($entry.status -ne 'FAIL' -and $null -ne $entry.workMeanMs) {
                    $measuredScenes[$scene] = [pscustomobject]@{
                        renderer         = $entry.renderer
                        workMeanMs       = $entry.workMeanMs
                        workP95Ms        = $entry.workP95Ms
                        workP99Ms        = $entry.workP99Ms
                        workMaxMs        = $entry.workMaxMs
                        composeGpuMeanMs = $entry.composeGpuMeanMs
                        composeGpuP95Ms  = $entry.composeGpuP95Ms
                        frameIntervalMs  = $entry.frameIntervalMs
                        laggedFrames     = $entry.laggedFrames
                        composePasses    = $entry.composePasses
                        totalPasses      = $entry.totalPasses
                        filterPasses     = $entry.filterPasses
                        nv12Passes       = $entry.nv12Passes
                        sourceNv12Passes = $entry.sourceNv12Passes
                        canvasCopies     = $entry.canvasCopies
                        repeatCopies     = $entry.repeatCopies
                        encoderSlotCopies = $entry.encoderSlotCopies
                        readbacks        = $entry.readbacks
                        vpBlits          = $entry.vpBlits
                        encodeSubmits    = $entry.encodeSubmits
                        encoderSessions  = $entry.encoderSessions
                        vramMB           = $entry.vramMB
                    }
                }
            }
        }
        # Only successfully measured phases belong in a baseline (docs/BENCH-AUTOMATION.md,
        # "Recorded only when valid"): a FAILed/invalid scene, an INVALID or pended vertical run
        # and an invalid or pended encode row are never recorded.
        $verticalForBaseline = if ($pended -notcontains 'vertical_cost' -and $null -ne $verticalData -and
            $verticalData['verdict'] -eq 'PASS' -and
            $verticalData.Contains('vVisible') -and $verticalData.Contains('vClosed') -and $verticalData.Contains('vFloor')) {
            $verticalData
        } else { $null }
        $encodeForBaseline = if ($pended -contains 'encode_budget') {
            @()
        } else {
            @($encodeRows | Where-Object { $_.valid -and $_.soakResult -ne 'INVALID' })
        }
        if ($pended -contains 'preview') { $previewForBaseline = $null }
        $recordedBaseline = New-BaselineDocument -RenderScenes $measuredScenes -Preview $previewForBaseline `
            -Vertical $verticalForBaseline -Encode $encodeForBaseline -MachineKey $machineKey -Sha $Sha
        Write-Utf8 $BaselinePath (($recordedBaseline | ConvertTo-Json -Depth 20) + "`n")
        $baselineUpdated = $true
        Write-Host ''
        Write-Host ("  baseline written: {0}" -f $BaselinePath) -ForegroundColor Yellow
        Write-Host '  This is a product decision, not a way to pass the gate: record the before/after table.' -ForegroundColor Yellow
    }

    # =======================================================================
    # Result document
    # =======================================================================
    $gateStatus = if ($script:Failures.Count -gt 0) { 'FAIL' } elseif ($script:Invalid.Count -gt 0) { 'INVALID' } else { 'PASS' }
    $phaseSummary = @($script:PhaseResults.Keys | ForEach-Object { "{0}={1}" -f $_, $script:PhaseResults[$_].status })

    $resultDoc = [ordered]@{
        schema        = 'ferrous.bench-all'
        schemaVersion = 1
        capturedAt    = $startedUtc.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
        finishedAt    = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
        gitSha        = $Sha
        mode          = $Mode
        params        = [ordered]@{
            runs       = $Runs
            warmupSec  = $WarmupSec
            measureSec = $MeasureSec
            linkMinutes = $LinkMinutes
            avMinutes  = $AvMinutes
            theme      = $Theme
            windowSize = $WindowSize
            hidePanel  = if ($HidePanel) { $HidePanel } else { $null }
            pending    = @($script:PendingPhases)
            outDir     = $OutDirFull
            renderBenchPriority = 'High'
        }
        machine       = $machine
        machineKey    = $machineKey
        hostBusy      = $busy
        # `pending` = phases whose threshold outcome was actually reported PENDING (they ran);
        # `params.pending` is what the caller asked for. `pendingNotes` keeps what would have
        # gated, so a PENDING phase never hides a number.
        pending       = @($script:PendedPhases)
        pendingNotes  = @($script:PendingNotes)
        baseline      = [ordered]@{
            path            = $BaselinePath
            found           = [bool]$baselineDoc
            updated         = $baselineUpdated
            comparable      = $baselineComparable
            allowMachineChange = [bool]$AllowMachineChange
            reason          = $baselineReason
        }
        phases        = $script:PhaseResults
        renderBench   = $renderData
        preview       = $previewSummary
        vertical      = $verticalData
        encode        = $encodeRows
        encodeBudget  = [ordered]@{
            verdict  = if ($null -ne $encodeResult) { $encodeResult.verdict } else { $null }
            exitCode = if ($null -ne $encodeResult) { $encodeResult.exitCode } else { $null }
            error    = if ($null -ne $encodeResult) { $encodeResult.error } else { $null }
            workDir  = if ($null -ne $encodeResult) { $encodeResult.workDir } else { $null }
            json     = if ($null -ne $encodeResult) { $encodeResult.json } else { $null }
        }
        link          = $linkData
        soak          = $soakData
        gate          = [ordered]@{
            status   = $gateStatus
            failures = @($script:Failures)
            invalid  = @($script:Invalid)
        }
    }

    $jsonPath = Join-Path $OutDirFull ("{0}.json" -f $RunStem)
    $mdPath = Join-Path $OutDirFull ("{0}.md" -f $RunStem)

    # ---- Markdown ----------------------------------------------------------
    $md = [System.Collections.Generic.List[string]]::new()
    $md.Add("# Benchmark run $($resultDoc.capturedAt)")
    $md.Add('')
    $md.Add(('- **mode:** {0} | **git:** `{1}` | **gate:** {2}' -f $Mode, $Sha, $gateStatus))
    $md.Add(("- **machine:** {0} | {1} | {2}" -f $machine.machine, $machine.os, $machine.cpu))
    $md.Add(("- **gpu:** {0} (driver {1})" -f $machine.gpu, $machine.gpuDriver))
    $md.Add(("- **launch:** theme {0}, window {1}, runs {2}, measured {3} s, preview {4} s" -f $Theme, $WindowSize, $Runs, $MeasureSec, $script:PreviewBenchSeconds))
    $md.Add(("- **host quiet at start:** {0}" -f $busy.note))
    $md.Add(('- **baseline:** {0} (`{1}`)' -f $baselineReason, $BaselinePath))
    if ($baselineUpdated) {
        $md.Add('- **baseline was re-recorded by this run (-UpdateBaseline): a product decision.**')
    }
    if ($script:PendedPhases.Count -gt 0) {
        $md.Add('')
        $md.Add(('> **PENDING: `-Pending {0}` was used.** These phases ran and their numbers are recorded, but their threshold outcomes were **not gated**. This is **not a release run**: a release must not use `-Pending`, and the release checklist asserts `pending[]` and `params.pending` are empty.' -f
            ($script:PendedPhases -join ', ')))
    }
    $md.Add('')
    $md.Add('## Phases')
    $md.Add('')
    $phaseRows = @()
    foreach ($name in $script:PhaseResults.Keys) {
        $p = $script:PhaseResults[$name]
        $phaseRows += , @($name, $p.status, (Format-Num $p.seconds '0.0'), $p.detail)
    }
    Add-MdTable -Lines $md -Headers @('phase', 'status', 'seconds', 'detail') -Rows $phaseRows

    $md.Add(('## render_bench (median run, gate: work mean <= baseline +{0} %, no new pass/copy/read-back)' -f $script:T.RenderWorkMeanRisePct))
    $md.Add('')
    $sceneRows = @()
    foreach ($scene in $renderData.Keys) {
        $e = $renderData[$scene]
        if ($null -eq $e.workMeanMs) {
            $sceneRows += , @($scene, $e.status, '-', '-', '-', '-', '-', '-', '-')
            continue
        }
        $baseWork = '-'
        $delta = '-'
        if ($e.baseline -and $null -ne $e.deltas -and $null -ne $e.deltas.workMeanPct) {
            $baseWork = Format-Num $e.baseline.workMeanMs
            $delta = ('{0:+0.0;-0.0;0.0} %' -f [double]$e.deltas.workMeanPct)
        }
        $sceneRows += , @(
            $scene,
            (Format-Num $e.workMeanMs),
            $baseWork,
            $delta,
            (Format-Num $e.composeGpuMeanMs),
            (Format-Num $e.totalPasses),
            (Format-Num $e.canvasCopies),
            (Format-Num $e.readbacks),
            $e.status
        )
    }
    Add-MdTable -Lines $md -Headers @('scene', 'work mean ms', 'baseline', 'delta', 'compose GPU ms', 'passes/f', 'copies/f', 'readbacks/f', 'status') -Rows $sceneRows

    $md.Add('## Preview cadence (--bench)')
    $md.Add('')
    if ($previewSummary -and $previewSummary.runs.Count -gt 0) {
        $previewRows = @()
        $i = 0
        foreach ($r in $previewSummary.runs) {
            $i++
            $previewRows += , @($i, (Format-Num $r.compositorFps), (Format-Num $r.ringFps),
                (Format-Num $r.ratio '0.000'), $r.framesFirst, $r.framesLast, $r.frozenPairs, $r.path)
        }
        Add-MdTable -Lines $md -Headers @('run', 'compositor fps', 'ring fps', 'ratio', 'frames first', 'frames last', 'frozen pairs', 'path') -Rows $previewRows
        $md.Add(("- **median ratio:** {0} (limit {1} x ring); **frames must advance through the run**" -f
            (Format-Num $previewSummary.ratio '0.000'), $script:T.PreviewRatioMax))
    } else {
        $md.Add('_no preview run produced samples_')
    }
    $md.Add('')

    if ($verticalData) {
        $md.Add('## Vertical preview cost (animated, 20 s per state)')
        $md.Add('')
        $verticalRows = @()
        foreach ($slot in @('vVisible', 'vClosed', 'vFloor')) {
            if (-not $verticalData.Contains($slot)) { continue }
            $s = $verticalData[$slot]
            $verticalRows += , @($s.label, (Format-Num $s.d3dAvg '0.0'), (Format-Num $s.d3dMax '0.0'), $s.samples, (Format-Num $s.canvasMs '0.000'), $s.hLive, $s.vFrames)
        }
        Add-MdTable -Lines $md -Headers @('state', '3D avg %', '3D max %', 'samples', 'vertical canvas ms', 'H live', 'V frames') -Rows $verticalRows
        if ($verticalData['json']) { $md.Add(('- schema: `{0}` (`{1}`)' -f 'ferrous.vertical-cost v1', $verticalData['json'])) }
        $md.Add('')
    }
    if ($encodeRows.Count -gt 0) {
        $md.Add('## Encode rows (app pid, 40 s each)')
        $md.Add('')
        $encodeTable = @()
        foreach ($row in $encodeRows) {
            $encodeTable += , @($row.row, $(if ($row.valid) { 'ok' } else { 'INVALID' }), (Format-Num $row.d3dAvg '0.0'), (Format-Num $row.d3dMax '0.0'), (Format-Num $row.vencAvg '0.0'), $row.note)
        }
        Add-MdTable -Lines $md -Headers @('row', 'valid', '3D avg %', '3D max %', 'VideoEncode %', 'note') -Rows $encodeTable
        if ($null -ne $encodeResult -and $encodeResult.json) {
            $md.Add(('- schema: `{0}` (`{1}`)' -f 'ferrous.gpu-encode-budget v1', $encodeResult.json))
        }
        $md.Add('')
    }
    if ($linkData) {
        $md.Add('## Link loopback soak')
        $md.Add('')
        if (-not $linkData.matchesRun) {
            # Numbers from a document that does not describe this run are not this run's numbers:
            # the phase failed above and the evidence is the mismatch plus the document path.
            $md.Add(("- **report.json did not describe this run:** {0}" -f
                (@($linkData.runMismatch) -join '; ')))
            $md.Add(('- report: `{0}`' -f $linkData.report))
            $md.Add(('- schema: `{0}` (`{1}`)' -f 'ferrous.soak-link v1', $linkData.json))
            $md.Add('')
        } else {
            $md.Add(("- RESULT={0}; hand-off p50/p95/max {1}/{2}/{3} ms over {4} picture(s) (limits p95 {5}, max {6})" -f
                $linkData.result,
                (Format-Num $linkData.handoffP50 0), (Format-Num $linkData.handoffP95 0), (Format-Num $linkData.handoffMax 0),
                (Format-Num $linkData.handoffSamples 0), $script:T.LinkP95Ms, $script:T.LinkMaxMs))
            $md.Add(("- send queue p95 {0} KB over {1} client(s), max/client {2} KB (limit {3} KB), {4} cut(s)" -f
                $linkData.queueP95KB, (Format-Num $linkData.queueClients 0), $linkData.queueMaxClientKB, $linkData.queueLimitKB, (Format-Num $linkData.queueCuts 0)))
            $md.Add(("- audio {0} x nominal over {1} s connected (denominator; need >= {2})" -f
                (Format-Num $linkData.audioRatio '0.000'), (Format-Num $linkData.audioConnectedSec '0.0'), (Format-Num $linkData.audioRequired '0.000')))
            $md.Add(('- report: `{0}`' -f $linkData.report))
            $md.Add(('- schema: `{0}` (`{1}`)' -f 'ferrous.soak-link v1', $linkData.json))
            $md.Add('')
        }
    }
    if ($soakData) {
        $md.Add('## A/V recording soak')
        $md.Add('')
        $md.Add(("- RESULT={0}; duration {1} s of {2} s wall; frames {3} of {4} ({5} % short); PTS gaps {6}; A/V delta {7} s; host quiet {8}" -f
            $soakData.result, (Format-Num $soakData.containerSec '0.000'), (Format-Num $soakData.measuredSec '0.0'),
            $soakData.videoFrames, $soakData.expectedFrames, (Format-Num $soakData.shortfallPct '0.000'),
            $(if ($null -ne $soakData.ptsGaps) { $soakData.ptsGaps } else { 'n/a' }),
            (Format-Num $soakData.avDeltaSec '0.000'), $soakData.hostQuiet))
        $md.Add(('- report: `{0}`' -f $soakData.report))
        $md.Add('')
    }

    $md.Add('## Gate')
    $md.Add('')
    if ($gateStatus -eq 'PASS') {
        if ($script:PendedPhases.Count -gt 0) {
            $md.Add(('PASS with {0} pended phase(s) ({1}): their threshold outcomes were not gated (explicit `-Pending`). Not a release run.' -f
                $script:PendedPhases.Count, ($script:PendedPhases -join ', ')))
        } else {
            $md.Add('PASS: every executed phase passed its threshold and the baseline comparison.')
        }
    } else {
        foreach ($failure in $script:Failures) { $md.Add(('- FAIL: {0}' -f $failure)) }
        foreach ($invalid in $script:Invalid) { $md.Add(('- INVALID: {0}' -f $invalid)) }
    }
    if ($script:PendedPhases.Count -gt 0) {
        $md.Add('')
        $md.Add('## Pended phases')
        $md.Add('')
        $md.Add(('- `pending[]`: {0}' -f ($script:PendedPhases -join ', ')))
        $md.Add('- These phases ran and their numbers are above; only their threshold outcome is PENDING.')
        foreach ($note in $script:PendingNotes) { $md.Add(('- {0}' -f $note)) }
    }
    $md.Add('')
    $md.Add('## Limits used')
    $md.Add('')
    $limitRows = @()
    foreach ($key in $script:T.Keys) { $limitRows += , @($key, $script:T[$key]) }
    Add-MdTable -Lines $md -Headers @('threshold', 'value') -Rows $limitRows
    $md.Add(('Raw logs: `{0}`' -f $logRoot))

    Write-Utf8 $jsonPath (($resultDoc | ConvertTo-Json -Depth 24) + "`n")
    Write-Utf8 $mdPath (($md -join "`n") + "`n")

    # --- Cleanup ------------------------------------------------------------
    if (-not $KeepTemp -and (Test-Path -LiteralPath $tempRoot)) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }

    Write-Host ''
    Write-Host ("Saved: {0}" -f $jsonPath)
    Write-Host ("       {0}" -f $mdPath)
    Write-Host ("Logs:  {0}" -f $logRoot)
    if ($script:Failures.Count -gt 0) {
        Write-Host ''
        Write-Host 'Failures:' -ForegroundColor Red
        foreach ($failure in $script:Failures) { Write-Host ("  - {0}" -f $failure) -ForegroundColor Red }
    }
    if ($script:Invalid.Count -gt 0) {
        Write-Host ''
        Write-Host 'Invalid (not PASS, not FAIL):' -ForegroundColor Yellow
        foreach ($invalid in $script:Invalid) { Write-Host ("  - {0}" -f $invalid) -ForegroundColor Yellow }
    }
    if ($script:PendedPhases.Count -gt 0) {
        Write-Host ''
        Write-Host 'Pended (explicit -Pending; numbers kept, thresholds not gated):' -ForegroundColor DarkYellow
        foreach ($phase in $script:PendedPhases) { Write-Host ("  - {0}" -f $phase) -ForegroundColor DarkYellow }
        foreach ($note in $script:PendingNotes) { Write-Host ("    {0}" -f $note) -ForegroundColor DarkYellow }
        Write-Host '  Not a release run: a release must not use -Pending (the release checklist asserts pending[] and params.pending are empty).' -ForegroundColor DarkYellow
    }

    $pendingText = if ($script:PendedPhases.Count -gt 0) { $script:PendedPhases -join ',' } else { 'none' }
    Write-Host ''
    Write-Host ("[bench] result={0} phases={1} out={2} pending={3}" -f $gateStatus, ($phaseSummary -join ','), $jsonPath, $pendingText) `
        -ForegroundColor $(switch ($gateStatus) { 'PASS' { 'Green' } 'FAIL' { 'Red' } default { 'Yellow' } })

    if ($gateStatus -eq 'FAIL') { exit 1 }
    if ($gateStatus -eq 'INVALID') { exit 3 }
    exit 0
} catch {
    $errText = $_.Exception.Message
    Write-Host ''
    Write-Host ("bench-all: error: {0}" -f $errText) -ForegroundColor Red
    if ($null -ne $machine -and (Test-Path -LiteralPath $OutDirFull)) {
        # A refusal after preflight is evidence too: write what was sampled, mark INVALID,
        # and never claim a phase ran.
        try {
            $refusal = [ordered]@{
                schema        = 'ferrous.bench-all'
                schemaVersion = 1
                capturedAt    = $startedUtc.ToString('yyyy-MM-ddTHH:mm:ssZ', $inv)
                gitSha        = $Sha
                mode          = $Mode
                machine       = $machine
                machineKey    = $machineKey
                phases        = $script:PhaseResults
                pending       = @($script:PendedPhases)
                pendingNotes  = @($script:PendingNotes)
                gate          = [ordered]@{
                    status   = 'INVALID'
                    failures = @($script:Failures)
                    invalid  = @($script:Invalid) + @($errText)
                }
                error         = $errText
            }
            $refusalPath = Join-Path $OutDirFull ("{0}.json" -f $RunStem)
            Write-Utf8 $refusalPath (($refusal | ConvertTo-Json -Depth 12) + "`n")
            Write-Host ("  wrote {0}" -f $refusalPath)
        } catch { }
        $pendingText = if ($script:PendedPhases.Count -gt 0) { $script:PendedPhases -join ',' } else { 'none' }
        Write-Host ("[bench] result=INVALID phases={0} out={1} pending={2}" -f (($script:PhaseResults.Keys | ForEach-Object { "{0}={1}" -f $_, $script:PhaseResults[$_].status }) -join ','), $OutDirFull, $pendingText)
    } else {
        Write-Host ("[bench] result=INVALID phases=none out={0} pending=none" -f $OutDirFull)
    }
    exit 2
}
