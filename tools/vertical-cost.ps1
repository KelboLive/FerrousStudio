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
param(
    [string]$Exe = "ui-qt\build\ferrous_qt.exe",
    [int]$Seconds = 20,
    # static: one colour (compose skipped by B3 damage after the first frame).
    # animated: the test pattern, so the vertical canvas recomposes every frame (the real case).
    [ValidateSet("static", "animated")][string]$Scene = "static"
)

$ErrorActionPreference = 'Continue'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root
if (-not (Test-Path $Exe)) {
    Write-Error "ferrous_qt.exe not found at $Exe"
    exit 2
}
$env:QT_ASSUME_STDERR_HAS_CONSOLE = '1'
$env:PATH = "D:\Qt\6.8.3\msvc2022_64\bin;$env:PATH"

$source = if ($Scene -eq "animated") { '{"kind":"test_pattern","width":1920,"height":1080}' } else { '{"kind":"color","bgra":[32,96,200,255],"width":1920,"height":1080}' }
$collection = '{"scenes":[{"name":"Scene","items":[{"id":1,"name":"Colour","source":' + $source + ',"visible":true,"locked":false,"keep_running":false,"transform":{"x":0.0,"y":0.0,"scale_x":1.0,"scale_y":1.0,"crop":[0,0,0,0],"opacity":1.0},"video_filters":[],"audio_filters":[],"audio_tracks":1,"audio_monitor":0,"audio_volume":1.0,"audio_muted":false,"audio_balance":0.0,"audio_sync_ms":0}]},{"name":"Interview","items":[]},{"name":"Gameplay","items":[]}],"current":0,"next_id":2,"transition":{"kind":{"kind":"fade"},"duration_ms":300}}'
$profile = '{"video":{"vertical":[1080,1920]}}'

# The LAST matching line, not any line: an early "engine shared texture" line followed by a
# device-rebuild fallback must not count as a live baseline.
function Last-Line([string]$path, [string]$pattern) {
    if (-not (Test-Path $path)) { return "" }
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

function Measure-State([string]$label, [string[]]$extra) {
    $w = Join-Path $env:TEMP ("v-cost-" + ($label -replace '[^a-zA-Z0-9]', '') + "-" + (Get-Date -Format HHmmss))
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
    $procArgs = @('--quit-after', "$(($Seconds + 90) * 1000)") + $extra
    $p = Start-Process -FilePath $Exe -ArgumentList $procArgs `
        -RedirectStandardError $err `
        -RedirectStandardOutput (Join-Path $w 'stdout.log') -PassThru

    # Every state must sample the same pipeline: H on the engine texture, settled. The vertical
    # state additionally waits for the first received frame, which is the positive proof.
    $hLine = Wait-StableH $err 30
    $hLive = $hLine -match 'path=engine shared texture'
    $vLive = $true
    if ($extra -contains 'vertical') { $vLive = Wait-Vertical $err 20 }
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
    if ($extra -contains 'vertical') {
        '    V frames: ' + $(if ($vLive) { 'yes (first frame received)' } else { 'NO' })
    }

    if (-not $p.WaitForExit(150000)) { $p | Stop-Process -Force }

    $ring = Select-String -Path $err -Pattern '\[shared-preview-stats\].*path=' -EA SilentlyContinue | Select-Object -Last 1
    if ($ring) {
        '    H: ' + $ring.Line.Trim()
        if ($ring.Line -notmatch 'path=engine shared texture') {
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
    $log = Get-ChildItem (Join-Path $w 'logs') -Filter *.log -EA SilentlyContinue | Select-Object -First 1
    if ($log) {
        $vc = Select-String -Path $log.FullName -Pattern 'vertical canvas' | Select-Object -Last 1
        if ($vc) {
            if ($vc.Line -match 'vertical canvas ([0-9.]+) ms') { '    engine: vertical canvas ' + $matches[1] + ' ms' }
            else { '    engine: ' + $vc.Line.Trim() }
        }
        $en = Select-String -Path $log.FullName -Pattern 'shared vertical target (enabled|disabled)' | Select-Object -Last 1
        if ($en) { '    ring: ' + $en.Line.Trim() }
    }
    ''
}

Measure-State 'V visible (H visible)' @('--show-panel', 'vertical')
Measure-State 'V closed (H visible)' @()
Measure-State 'V closed (H closed)' @('--hide-panel', 'preview')
