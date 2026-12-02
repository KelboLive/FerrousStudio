# Ferrous capture frame-time A/B.
#
# Measures a running game with PresentMon under three conditions:
#   baseline  - no Ferrous running
#   wgc       - Ferrous Game Capture (WGC window) of the game process
#   dxgi      - Ferrous Display Capture (DXGI)
#
# The game must already be running in a repeatable, GPU-bound scene (a built-in
# benchmark loop, a replay, or a fixed spot). Keep that scene identical for all
# three phases; the script only starts/stops Ferrous and records frame times.
#
# Usage:
#   pwsh -File tools/capture-fps-ab.ps1 -ProcessName cs2.exe
#   pwsh -File tools/capture-fps-ab.ps1 -ProcessName cs2.exe -Seconds 60
#   pwsh -File tools/capture-fps-ab.ps1 -ProcessName cs2.exe -Phases baseline
#
# It does not change the display mode, the game, or any profile outside %TEMP%.

[CmdletBinding()]
param(
    # Process name of the running game, e.g. cs2.exe, 3DMark.exe, game.exe.
    [Parameter(Mandatory = $true)]
    [string]$ProcessName,

    # Seconds of PresentMon recording per phase.
    [ValidateRange(10, 600)]
    [int]$Seconds = 30,

    # Warm-up after Ferrous reports the capture is live.
    [ValidateRange(0, 60)]
    [int]$WarmupSeconds = 8,

    # Phases to run, in this order.
    [ValidateSet("baseline", "wgc", "dxgi")]
    [string[]]$Phases = @("baseline", "wgc", "dxgi"),

    [string]$BaseConfig = (Join-Path $env:TEMP "ferrous-rc-config"),
    [string]$OutDir = "",
    [string]$FerrousExe = "",

    # Optional PresentMon override.
    [string]$PresentMon = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path $PSScriptRoot -Parent

if (-not $FerrousExe) { $FerrousExe = Join-Path $RepoRoot "target\release\ferrous.exe" }
if (-not (Test-Path -LiteralPath $FerrousExe)) {
    throw "Ferrous not built: $FerrousExe (cargo build --release -p ferrous)"
}

if (-not $OutDir) {
    $stamp = Get-Date -Format "yyyyMMdd-HHmmss"
    $OutDir = Join-Path $env:TEMP "ferrous-fps-ab-$stamp"
}
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null

# ---------------------------------------------------------------------------
# PresentMon
# ---------------------------------------------------------------------------

function Find-PresentMon {
    if ($PresentMon) {
        if (-not (Test-Path -LiteralPath $PresentMon)) { throw "PresentMon not found: $PresentMon" }
        return $PresentMon
    }
    $candidates = @(
        "C:\Program Files\NVIDIA Corporation\FrameViewSDK\bin\PresentMon_x64.exe",
        "C:\Program Files (x86)\RivaTuner Statistics Server\Plugins\Client\PresentMonDataProvider\PresentMon-2.3.1-x64.exe",
        "C:\Program Files (x86)\RivaTuner Statistics Server\Plugins\Client\PresentMonDataProvider\PresentMon-1.10.0-x64.exe"
    )
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c) { return $c }
    }
    $cmd = Get-Command PresentMon* -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) { return $cmd.Source }
    throw "PresentMon was not found. Pass -PresentMon <path>."
}

$PmExe = Find-PresentMon

# ---------------------------------------------------------------------------
# Config helpers
# ---------------------------------------------------------------------------

$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Write-Json($Path, $Object) {
    $json = $Object | ConvertTo-Json -Depth 100
    [System.IO.File]::WriteAllText($Path, $json, $Utf8NoBom)
}

function Set-JsonProp($Object, [string]$Name, $Value) {
    if ($null -eq $Object.PSObject.Properties[$Name]) {
        $Object | Add-Member -NotePropertyName $Name -NotePropertyValue $Value -Force
    } else {
        $Object.$Name = $Value
    }
}

function New-PhaseConfig([string]$Phase) {
    if (-not (Test-Path -LiteralPath (Join-Path $BaseConfig "profiles\Default.json"))) {
        throw "Base config has no profiles\Default.json: $BaseConfig"
    }
    $cfg = Join-Path $env:TEMP "ferrous-fps-$Phase"
    if (Test-Path -LiteralPath $cfg) { Remove-Item -LiteralPath $cfg -Recurse -Force }
    Copy-Item -LiteralPath $BaseConfig -Destination $cfg -Recurse

    $profilePath = Join-Path $cfg "profiles\Default.json"
    $profile = Get-Content -LiteralPath $profilePath -Raw | ConvertFrom-Json
    if ($null -eq $profile.PSObject.Properties["video"]) {
        $profile | Add-Member -NotePropertyName video -NotePropertyValue ([pscustomobject]@{}) -Force
    }
    Set-JsonProp $profile.video "fps" 60

    $source = if ($Phase -eq "wgc") {
        [ordered]@{
            kind           = "game_capture"
            program        = $ProcessName
            capture_cursor = $true
            capture_audio  = $false
            max_fps        = 0
        }
    } else {
        [ordered]@{
            kind           = "dxgi_display_capture"
            monitor_index  = 0
            capture_cursor = $false
            max_fps        = 0
        }
    }

    $scene = [ordered]@{
        scenes     = @(
            [ordered]@{
                name  = "FPS AB"
                items = @(
                    [ordered]@{
                        id        = 1
                        name      = $(if ($Phase -eq "wgc") { "Game Capture" } else { "Display Capture (DXGI)" })
                        source    = $source
                        visible   = $true
                        transform = [ordered]@{ x = 0; y = 0; scale_x = 1; scale_y = 1 }
                    }
                )
            }
        )
        current    = 0
        next_id    = 2
        transition = [ordered]@{ kind = [ordered]@{ kind = "fade" }; duration_ms = 300 }
    }

    Write-Json $profilePath $profile
    New-Item -ItemType Directory -Path (Join-Path $cfg "collections") -Force | Out-Null
    Write-Json (Join-Path $cfg "collections\Default.json") $scene
    return $cfg
}

# ---------------------------------------------------------------------------
# PresentMon phase
# ---------------------------------------------------------------------------

function Measure-Phase([string]$Label, [string]$Csv, [int]$ProcessId) {
    $args = @(
        "--process_id", "$ProcessId",
        "--output_file", "`"$Csv`"",
        "--timed", "$Seconds",
        "--no_console_stats",
        "--v1_metrics"
    )
    Write-Host ("  recording {0} s -> {1}" -f $Seconds, $Csv)
    $p = Start-Process -FilePath $PmExe -ArgumentList $args -PassThru -NoNewWindow
    if (-not $p.WaitForExit(($Seconds + 30) * 1000)) {
        $p.Kill()
        throw "PresentMon did not finish for $Label"
    }
    if (-not (Test-Path -LiteralPath $Csv)) {
        throw "PresentMon wrote no CSV for $Label (exit $($p.ExitCode))"
    }
    return Get-FrameStats $Csv
}

function Get-FrameStats([string]$Csv) {
    $rows = Import-Csv -LiteralPath $Csv
    if (-not $rows -or $rows.Count -lt 10) {
        throw "too few frames in $Csv ($(@($rows).Count))"
    }
    $col = $rows[0].PSObject.Properties.Name | Where-Object { $_ -eq "MsBetweenPresents" } | Select-Object -First 1
    if (-not $col) {
        $col = $rows[0].PSObject.Properties.Name | Where-Object { $_ -match "MsBetween" } | Select-Object -First 1
    }
    if (-not $col) { throw "no MsBetweenPresents column in $Csv" }

    $times = foreach ($r in $rows) {
        $v = 0.0
        if ([double]::TryParse($r.$col, [ref]$v) -and $v -gt 0) { $v }
    }
    $times = @($times | Sort-Object)
    if ($times.Count -lt 10) { throw "too few valid frame times in $Csv" }

    $sum = ($times | Measure-Object -Sum).Sum
    $avgFps = $times.Count / ($sum / 1000.0)

    $slowCount = [Math]::Max(1, [int][Math]::Ceiling($times.Count * 0.01))
    $slow = $times[($times.Count - $slowCount)..($times.Count - 1)]
    $low1 = 1000.0 / (($slow | Measure-Object -Average).Average)

    $p999 = $times[[int][Math]::Floor(($times.Count - 1) * 0.999)]
    $worst = $times[$times.Count - 1]

    [pscustomobject]@{
        Frames      = $times.Count
        Seconds     = [Math]::Round($sum / 1000.0, 2)
        AvgFps      = [Math]::Round($avgFps, 1)
        Low1Fps     = [Math]::Round($low1, 1)
        P999Ms      = [Math]::Round($p999, 2)
        WorstMs     = [Math]::Round($worst, 2)
    }
}

# ---------------------------------------------------------------------------
# Ferrous phase
# ---------------------------------------------------------------------------

function Start-FerrousCapture([string]$ConfigDir, [string]$Phase) {
    $log = Join-Path $ConfigDir "ferrous-studio.log"
    if (Test-Path -LiteralPath $log) { Remove-Item -LiteralPath $log -Force }

    $app = Start-Process -FilePath $FerrousExe -PassThru -Environment @{
        FERROUS_CONFIG_DIR   = $ConfigDir
        FERROUS_CAPTURE_STATS = "1"
    }

    $deadline = (Get-Date).AddSeconds(30)
    $pattern = if ($Phase -eq "wgc") { "capturing |GPU capture: sharing" } else { "DXGI GPU capture: sharing" }
    $live = $false
    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
        $app.Refresh()
        if ($app.HasExited) { throw "Ferrous exited during startup (code $($app.ExitCode))" }
        if (Test-Path -LiteralPath $log) {
            $hit = Select-String -Path $log -Pattern $pattern -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($hit) { $live = $true; break }
        }
    }
    if (-not $live) {
        $tail = if (Test-Path -LiteralPath $log) { (Get-Content $log -Tail 15) -join "`n" } else { "no log" }
        Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue
        throw "capture did not start for $Phase. Log:`n$tail"
    }
    return $app
}

function Stop-Ferrous($App) {
    if (-not $App) { return }
    $App.Refresh()
    if ($App.HasExited) { return }
    [void]$App.CloseMainWindow()
    if (-not $App.WaitForExit(10000)) {
        Stop-Process -Id $App.Id -Force -ErrorAction SilentlyContinue
    }
    Start-Sleep -Milliseconds 500
}

# ---------------------------------------------------------------------------
# Run
# ---------------------------------------------------------------------------

$game = Get-Process -Name ([System.IO.Path]::GetFileNameWithoutExtension($ProcessName)) -ErrorAction SilentlyContinue |
    Select-Object -First 1
if (-not $game) {
    throw "process '$ProcessName' is not running. Start the game in a repeatable scene first."
}
$gamePid = $game.Id
Write-Host "game: $ProcessName (pid $gamePid)"
Write-Host "out:  $OutDir"
Write-Host "pm:   $PmExe"

$results = New-Object System.Collections.Generic.List[object]
$started = Get-Date

foreach ($phase in $Phases) {
    Write-Host ""
    Write-Host "=== $phase ==="

    $app = $null
    if ($phase -eq "baseline") {
        if (Get-Process -Name ferrous -ErrorAction SilentlyContinue) {
            throw "Ferrous is running; close it before the baseline phase"
        }
    } else {
        if (Get-Process -Name ferrous -ErrorAction SilentlyContinue) {
            throw "Ferrous is already running; close it before the A/B"
        }
        $cfg = New-PhaseConfig $phase
        $app = Start-FerrousCapture $cfg $phase
        if ($WarmupSeconds -gt 0) {
            Write-Host ("  warm-up {0} s" -f $WarmupSeconds)
            Start-Sleep -Seconds $WarmupSeconds
        }
    }

    try {
        $csv = Join-Path $OutDir "$phase.csv"
        $stats = Measure-Phase $phase $csv $gamePid
    } finally {
        Stop-Ferrous $app
    }

    $stats | Add-Member -NotePropertyName Phase -NotePropertyValue $phase -PassThru |
        Select-Object Phase, Frames, Seconds, AvgFps, Low1Fps, P999Ms, WorstMs |
        Format-Table -AutoSize | Out-Host
    $results.Add([pscustomobject]@{ Phase = $phase } + $stats)
}

$summaryCsv = Join-Path $OutDir "summary.csv"
$results | Select-Object Phase, Frames, Seconds, AvgFps, Low1Fps, P999Ms, WorstMs |
    Export-Csv -Path $summaryCsv -NoTypeInformation

$summaryTxt = Join-Path $OutDir "summary.txt"
@(
    "Ferrous capture frame-time A/B",
    ("started:  {0:o}" -f $started),
    ("process:  {0} (pid {1})" -f $ProcessName, $gamePid),
    ("seconds:  {0} per phase" -f $Seconds),
    ("display:  {0}x{1} @ {2} Hz" -f ((Get-CimInstance Win32_VideoController | Select-Object -First 1).CurrentHorizontalResolution),
        ((Get-CimInstance Win32_VideoController | Select-Object -First 1).CurrentVerticalResolution),
        ((Get-CimInstance Win32_VideoController | Select-Object -First 1).CurrentRefreshRate)),
    "",
    ($results | Select-Object Phase, Frames, Seconds, AvgFps, Low1Fps, P999Ms, WorstMs | Format-Table -AutoSize | Out-String),
    "Interpretation: compare AvgFps and Low1Fps against baseline. The capture is only a win if the game",
    "keeps its frame rate and the lows do not collapse. A 60 fps source cap on the game will hide GPU",
    "headroom: use an uncapped/benchmark scene."
) | Set-Content -LiteralPath $summaryTxt -Encoding utf8

Write-Host ""
Write-Host "summary: $summaryTxt"
Write-Host "csv:     $summaryCsv"
