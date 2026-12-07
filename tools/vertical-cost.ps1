# Vertical preview cost.
#
# Answers the binding question from GPU-BUDGET.md for the vertical shared ring: with the Vertical
# dock on screen, does the app cost one more ring publish (and nothing else), and does it cost
# nothing when the dock is closed?
#
# Controlled scene: one static colour source (no capture, no animation, no damage), so the only
# difference between states is the vertical canvas compose + its ring publish. The profile is
# written before launch (vertical canvas 1080x1920) so nothing rebuilds mid-run, and sampling
# starts only after the horizontal preview reports the engine texture (otherwise its local fallback
# would make the baseline incomparable).
#
# States:
#   V visible   --show-panel vertical   (V ring requested, H preview visible)
#   V closed                            (V ring withdrawn, H preview visible)
#   V+H closed  --hide-panel preview    (both rings withdrawn: idle floor)
#
# Output:
#   - stdout: the human table, unchanged. tools/bench-all.ps1 parses these lines:
#       `V visible (H visible)         3D  17.9% avg /  19.1% max  (20 samples)`
#       `    H live: yes (stable)`, `    V frames: yes (first frame received)`,
#       `    engine: vertical canvas 0.76 ms`
#   - <OutDir>\vertical-cost.json (schema `ferrous.vertical-cost`, version 1): the same numbers
#     per state plus the verdict, so a caller no longer has to parse prose.
#   - <OutDir>\v-cost-<state>-<stamp>\: the per-state profile store, config and logs. Removed
#     unless -Keep (the tool used to leave %TEMP%\v-cost-* behind on every run).
#
# Validity (exit code 2, not 0):
#   - the H preview is not on the engine ring at sampling time (V visible / V closed),
#   - the run ended off the engine ring in a state that needs H,
#   - the vertical pane never received a frame in the V-visible state,
#   - a state produced no 3D counter samples,
#   - fewer than three state rows were printed.
# The V+H closed state is *meant* to be off the H ring, so it is not judged on `H live`.
#
# Exit codes:
#   0  measured (three valid states)
#   2  not measured: ferrous_qt.exe missing, or a state is invalid as above
#
# Qt bin folder: pass -QtBinDir, or set QT6_DIR/QTDIR, or have qmake on PATH. Nothing is
# hard-coded to one machine any more.
param(
    [string]$Exe = "ui-qt\build\ferrous_qt.exe",
    [int]$Seconds = 20,
    # static: one colour (compose skipped by B3 damage after the first frame).
    # animated: the test pattern, so the vertical canvas recomposes every frame (the real case).
    [ValidateSet("static", "animated")][string]$Scene = "static",
    # Where the per-state work folders and the JSON result go. Empty: a fresh folder under %TEMP%.
    [string]$OutDir = "",
    # Machine-readable result path. Empty: <OutDir>\vertical-cost.json.
    [string]$Json = "",
    # Keep the per-state profile stores and logs (default: removed after the run).
    [switch]$Keep,
    # Qt bin folder to prepend to PATH. Empty: discover it (QT6_DIR/QTDIR/qmake), else use PATH.
    [string]$QtBinDir = ""
)

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Resolve-FullPath([string]$Path) {
    if ([System.IO.Path]::IsPathRooted($Path)) { return [System.IO.Path]::GetFullPath($Path) }
    return [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $Path))
}

$exePath = Resolve-FullPath $Exe
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    Write-Error "ferrous_qt.exe not found at $exePath"
    exit 2
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
if (-not $OutDir) { $OutDir = Join-Path $env:TEMP ("vertical-cost-" + $stamp) }
$OutDir = Resolve-FullPath $OutDir
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
if (-not $Json) { $Json = Join-Path $OutDir 'vertical-cost.json' }
$Json = Resolve-FullPath $Json
$jsonParent = Split-Path -Parent $Json
if ($jsonParent) { New-Item -ItemType Directory -Path $jsonParent -Force | Out-Null }

# Qt's DLLs must be on PATH for the shell. The old hard-coded `D:\Qt\6.8.3\msvc2022_64\bin`
# only worked on one machine; discover it instead. A folder counts only if it holds Qt6Core.dll.
function Find-QtBinDir([string]$Explicit) {
    $tries = [System.Collections.Generic.List[string]]::new()
    if ($Explicit) { $tries.Add($Explicit) }
    foreach ($name in @('QT6_DIR', 'Qt6_DIR', 'QTDIR', 'QT_DIR')) {
        $value = [Environment]::GetEnvironmentVariable($name)
        if (-not $value) { continue }
        $tries.Add($value)
        $tries.Add((Join-Path $value 'bin'))
        # QT6_DIR is usually the CMake package dir (…\lib\cmake\Qt6); walk up to the install root.
        $probe = $value
        for ($i = 0; $i -lt 4 -and $probe; $i++) {
            $probe = Split-Path -Parent $probe
            if ($probe) { $tries.Add((Join-Path $probe 'bin')) }
        }
    }
    $qmake = Get-Command qmake -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($qmake) { $tries.Add((Split-Path -Parent $qmake.Source)) }
    foreach ($dir in $tries) {
        if (-not $dir -or -not (Test-Path -LiteralPath $dir -PathType Container)) { continue }
        if (Test-Path -LiteralPath (Join-Path $dir 'Qt6Core.dll') -PathType Leaf) {
            return (Resolve-FullPath $dir)
        }
    }
    return $null
}

$qtBin = Find-QtBinDir $QtBinDir
if ($qtBin) {
    $pathParts = @($env:PATH -split ';')
    if (-not ($pathParts | Where-Object { $_ -and ($_.TrimEnd('\') -ieq $qtBin.TrimEnd('\')) })) {
        $env:PATH = "$qtBin;$env:PATH"
    }
    Write-Host ("qt bin: {0}" -f $qtBin)
} elseif ($QtBinDir) {
    Write-Host ("warning: -QtBinDir '{0}' has no Qt6Core.dll; leaving PATH unchanged" -f $QtBinDir)
} else {
    Write-Host "warning: no Qt bin folder found (-QtBinDir, QT6_DIR/QTDIR/qmake); leaving PATH unchanged"
}
Write-Host ("output: {0}" -f $OutDir)
Write-Host ("json:   {0}" -f $Json)
$env:QT_ASSUME_STDERR_HAS_CONSOLE = '1'

$source = if ($Scene -eq "animated") { '{"kind":"test_pattern","width":1920,"height":1080}' } else { '{"kind":"color","bgra":[32,96,200,255],"width":1920,"height":1080}' }
$collection = '{"scenes":[{"name":"Scene","items":[{"id":1,"name":"Colour","source":' + $source + ',"visible":true,"locked":false,"keep_running":false,"transform":{"x":0.0,"y":0.0,"scale_x":1.0,"scale_y":1.0,"crop":[0,0,0,0],"opacity":1.0},"video_filters":[],"audio_filters":[],"audio_tracks":1,"audio_monitor":0,"audio_volume":1.0,"audio_muted":false,"audio_balance":0.0,"audio_sync_ms":0}]},{"name":"Interview","items":[]},{"name":"Gameplay","items":[]}],"current":0,"next_id":2,"transition":{"kind":{"kind":"fade"},"duration_ms":300}}'
$profile = '{"video":{"vertical":[1080,1920]}}'

# The three states, booked here so the JSON keys do not depend on the printed labels.
$script:States = [System.Collections.Generic.List[object]]::new()
$script:WorkDirs = [System.Collections.Generic.List[string]]::new()

# The LAST matching line, not any line: an early "engine shared texture" line followed by a
# device-rebuild fallback must not count as a live baseline.
function Last-Line([string]$path, [string]$pattern) {
    if (-not (Test-Path -LiteralPath $path)) { return "" }
    $hit = Select-String -Path $path -Pattern $pattern -EA SilentlyContinue | Select-Object -Last 1
    if ($hit) { return $hit.Line.Trim() }
    return ""
}

# Wait until the horizontal preview has been on the engine texture continuously for $StableSec,
# so a startup settings apply/rebuild (which re-requests the ring) has settled.
function Wait-StableH([string]$path, [int]$timeoutSec, [int]$StableSec = 3) {
    $deadline = (Get-Date).AddSeconds($timeoutSec)
    $since = $null
    while ((Get-Date) -lt $deadline) {
        $line = Last-Line $path 'shared-preview-stats.*path='
        if ($line -match 'path=engine shared texture') {
            if ($null -eq $since) { $since = Get-Date }
            elseif (((Get-Date) - $since).TotalSeconds -ge $StableSec) { return $line }
        } else {
            $since = $null
        }
        Start-Sleep -Milliseconds 500
    }
    return (Last-Line $path 'shared-preview-stats.*path=')
}

function Wait-Vertical([string]$path, [int]$timeoutSec) {
    $deadline = (Get-Date).AddSeconds($timeoutSec)
    while ((Get-Date) -lt $deadline) {
        if (Last-Line $path '\[vertical-preview\] first frame' -ne "") { return $true }
        Start-Sleep -Milliseconds 500
    }
    return $false
}

# Measures one state, prints its table rows (format unchanged: tools/bench-all.ps1 parses them)
# and records the same numbers for the JSON result.
function Measure-State {
    param(
        [Parameter(Mandatory)][string]$Slot,
        [Parameter(Mandatory)][string]$Label,
        [string[]]$Extra = @()
    )
    $slug = $Slot
    $w = Join-Path $OutDir ("v-cost-" + $slug + "-" + $stamp)
    $script:WorkDirs.Add($w)
    $store = Join-Path $w 'profile-store'
    New-Item -ItemType Directory -Force (Join-Path $store 'profiles') | Out-Null
    New-Item -ItemType Directory -Force (Join-Path $store 'collections') | Out-Null
    New-Item -ItemType Directory -Force (Join-Path $w 'config') | Out-Null
    New-Item -ItemType Directory -Force (Join-Path $w 'logs') | Out-Null
    # The Qt shell reads its profile from FERROUS_QT_PROFILE_DIR (ProfileStore), not from
    # FERROUS_CONFIG_DIR; seeding the wrong one silently measures a fresh default (no vertical
    # canvas, display-capture scene). Both are redirected so the operator's profile is untouched.
    Set-Content -Path (Join-Path $store 'profiles\Default.json') -Value $profile -Encoding UTF8
    Set-Content -Path (Join-Path $store 'collections\Default.json') -Value $collection -Encoding UTF8
    Set-Content -Path (Join-Path $store 'active.json') -Value '{"profile":"Default","collection":"Default"}' -Encoding UTF8
    $env:FERROUS_QT_PROFILE_DIR = $store
    $env:FERROUS_CONFIG_DIR = (Join-Path $w 'config')
    $env:FERROUS_LOG_DIR = (Join-Path $w 'logs')
    $env:FERROUS_PERF_LOG = '1'

    $err = Join-Path $w 'stderr.log'
    $procArgs = @('--quit-after', "$(($Seconds + 90) * 1000)") + @($Extra)
    $p = Start-Process -FilePath $exePath -ArgumentList $procArgs `
        -RedirectStandardError $err `
        -RedirectStandardOutput (Join-Path $w 'stdout.log') -PassThru

    # Every state that shows H must sample the same pipeline: H on the engine texture, settled.
    # The vertical state additionally waits for the first received frame, which is the positive
    # proof. The V+H closed state is meant to be off both rings.
    $expectsH = -not ($Extra -contains '--hide-panel')
    $expectsV = $Extra -contains '--show-panel' -and $Extra -contains 'vertical'
    $hLine = Wait-StableH $err 30
    $hLive = $hLine -match 'path=engine shared texture'
    $vLive = $true
    if ($expectsV) { $vLive = Wait-Vertical $err 20 }
    Start-Sleep -Seconds 1

    $acc = @()
    for ($i = 0; $i -lt $Seconds; $i++) {
        $s = @((Get-Counter '\GPU Engine(*)\Utilization Percentage' -EA SilentlyContinue).CounterSamples |
            Where-Object { $_.InstanceName -like "pid_$($p.Id)_*" -and $_.InstanceName -match 'engtype_3d' })
        if ($s.Count) { $acc += ($s | Measure-Object -Property CookedValue -Maximum).Maximum }
        Start-Sleep -Milliseconds 950
    }
    $avg = ($acc | Measure-Object -Average).Average
    $max = ($acc | Measure-Object -Maximum).Maximum
    "{0,-30} 3D {1,5:N1}% avg / {2,5:N1}% max  ({3} samples)" -f $label, $avg, $max, $acc.Count
    if ($hLive) { '    H live: yes (stable)' } else { '    H live: NO (baseline invalid): ' + $hLine }
    if ($expectsV) {
        '    V frames: ' + $(if ($vLive) { 'yes (first frame received)' } else { 'NO' })
    }

    if (-not $p.WaitForExit(150000)) { $p | Stop-Process -Force }

    $endedOffRing = $false
    $ringLine = ''
    $ring = Select-String -Path $err -Pattern '\[shared-preview-stats\].*path=' -EA SilentlyContinue | Select-Object -Last 1
    if ($ring) {
        $ringLine = $ring.Line.Trim()
        '    H: ' + $ringLine
        if ($ring.Line -notmatch 'path=engine shared texture') {
            $endedOffRing = $true
            '    H ENDED OFF THE ENGINE RING: this run''s 3D number is not a valid H-only baseline'
        }
    }
    $v = Select-String -Path $err -Pattern '\[vertical-preview\] live' -EA SilentlyContinue | Select-Object -Last 1
    if ($v) {
        '    V: ' + $v.Line.Trim()
    } else {
        $v = Select-String -Path $err -Pattern '\[vertical-preview\]' -EA SilentlyContinue | Select-Object -Last 1
        if ($v) { '    V: ' + $v.Line.Trim() }
    }
    $canvasMs = $null
    $ringState = $null
    $log = Get-ChildItem (Join-Path $w 'logs') -Filter *.log -EA SilentlyContinue | Select-Object -First 1
    if ($log) {
        $vc = Select-String -Path $log.FullName -Pattern 'vertical canvas' | Select-Object -Last 1
        if ($vc) {
            if ($vc.Line -match 'vertical canvas ([0-9.]+) ms') {
                $canvasMs = [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture)
                '    engine: vertical canvas ' + $Matches[1] + ' ms'
            } else { '    engine: ' + $vc.Line.Trim() }
        }
        $en = Select-String -Path $log.FullName -Pattern 'shared vertical target (enabled|disabled)' | Select-Object -Last 1
        if ($en) {
            if ($en.Line -match 'shared vertical target (enabled|disabled)') { $ringState = $Matches[1] }
            '    ring: ' + $en.Line.Trim()
        }
    }
    ''

    $script:States.Add([pscustomobject]@{
        Slot        = $Slot
        Label       = $Label
        D3dAvg      = $avg
        D3dMax      = $max
        Samples     = $acc.Count
        HLive       = $hLive
        HLine       = $hLine
        ExpectsH    = $expectsH
        VFrames     = $(if ($expectsV) { $vLive } else { $null })
        ExpectsV    = $expectsV
        EndedOffRing = $endedOffRing
        RingLine    = $ringLine
        CanvasMs    = $canvasMs
        Ring        = $ringState
        WorkDir     = $w
    })
}

Measure-State -Slot 'vVisible' -Label 'V visible (H visible)' -Extra @('--show-panel', 'vertical')
Measure-State -Slot 'vClosed' -Label 'V closed (H visible)' -Extra @()
Measure-State -Slot 'vFloor' -Label 'V closed (H closed)' -Extra @('--hide-panel', 'preview')

# --- Verdict ---------------------------------------------------------------
$invalid = [System.Collections.Generic.List[string]]::new()
if ($script:States.Count -ne 3) {
    $invalid.Add(("only {0} of 3 states produced a table row" -f $script:States.Count))
}
foreach ($state in $script:States) {
    if ($null -eq $state.D3dAvg -or $state.Samples -lt 1) {
        $invalid.Add(("{0}: no 3D counter samples" -f $state.Slot))
    }
    if ($state.ExpectsH -and -not $state.HLive) {
        $invalid.Add(("{0}: H preview is not on the engine ring (not comparable)" -f $state.Slot))
    }
    if ($state.ExpectsH -and $state.EndedOffRing) {
        $invalid.Add(("{0}: the run ended off the engine ring" -f $state.Slot))
    }
    if ($state.ExpectsV -and -not $state.VFrames) {
        $invalid.Add(("{0}: the vertical pane never received a frame" -f $state.Slot))
    }
}

$verdict = if ($invalid.Count -eq 0) { 'PASS' } else { 'INVALID' }
$exitCode = if ($verdict -eq 'PASS') { 0 } else { 2 }

$statesJson = [ordered]@{}
foreach ($state in $script:States) {
    $statesJson[$state.Slot] = [ordered]@{
        label       = $state.Label
        d3dAvgPct   = $(if ($null -ne $state.D3dAvg) { [Math]::Round([double]$state.D3dAvg, 2) } else { $null })
        d3dMaxPct   = $(if ($null -ne $state.D3dMax) { [Math]::Round([double]$state.D3dMax, 2) } else { $null })
        samples     = [int]$state.Samples
        hLive       = [bool]$state.HLive
        expectsH    = [bool]$state.ExpectsH
        vFrames     = $(if ($state.ExpectsV) { [bool]$state.VFrames } else { $null })
        canvasMs    = $(if ($null -ne $state.CanvasMs) { [Math]::Round([double]$state.CanvasMs, 3) } else { $null })
        ring        = $state.Ring
        endedOffRing = [bool]$state.EndedOffRing
        hLine       = $state.HLine
        ringLine    = $state.RingLine
        workDir     = $state.WorkDir
    }
}

$doc = [ordered]@{
    schema     = 'ferrous.vertical-cost'
    version    = 1
    capturedAt = (Get-Date).ToString('o')
    exe        = $exePath
    scene      = $Scene
    seconds    = $Seconds
    outDir     = $OutDir
    qtBinDir   = $qtBin
    states     = $statesJson
    verdict    = $verdict
    invalid    = @($invalid)
    exitCode   = $exitCode
}
$utf8 = New-Object System.Text.UTF8Encoding($false)
try {
    [System.IO.File]::WriteAllText($Json, (($doc | ConvertTo-Json -Depth 8) + "`n"), $utf8)
} catch {
    Write-Warning ("could not write {0}: {1}" -f $Json, $_.Exception.Message)
}

if (-not $Keep) {
    foreach ($dir in $script:WorkDirs) {
        if (Test-Path -LiteralPath $dir) {
            Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
    Write-Host "(per-state profile stores removed; pass -Keep to keep them)"
}

Write-Host ("RESULT: {0} ({1} of 3 states measured)" -f $verdict, $script:States.Count)
Write-Host ("json: {0}" -f $Json)
exit $exitCode
