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
    [ValidateRange(2, 600)]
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
#
# There are two incompatible PresentMon CLIs on a typical gaming box:
#
#   1.10.0        single-dash flags: -process_id, -output_file, -timed,
#                 -no_top, -terminate_after_timed, msBetweenPresents column
#   2.3.1 (DLSS4) double-dash flags: --process_id, --output_file, --timed,
#                 --no_console_stats, --terminate_after_timed,
#                 MsBetweenPresents column (also with --v1_metrics)
#   FrameViewSDK  accepts the 2.x flags but exits 1 without printing anything
#                 and without writing a CSV on this machine, so it is only
#                 used when a probe capture actually produces frames.
#
# Two things are essential and were missing before:
#   * --terminate_after_timed. Without it --timed stops recording but
#     PresentMon keeps running, which looked like a hang.
#   * a unique --session_name (plus --stop_existing_session) so a stale ETW
#     session from a killed run does not make every later run fail - the
#     FrameView build fails silently in that case.
#
# The CLI is detected from --help and each candidate is verified with a 1 s
# probe capture against the target pid. The first candidate that writes frames
# wins; otherwise the script fails with the reason for every candidate.

$PmSessionName = "FerrousFpsAB"

$IsAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $IsAdmin) {
    Write-Warning "not elevated: PresentMon needs an ETW kernel session, so the capture will probably fail"
}

function Get-PresentMonCandidates {
    if ($PresentMon) {
        if (-not (Test-Path -LiteralPath $PresentMon)) { throw "PresentMon not found: $PresentMon" }
        return @((Resolve-Path -LiteralPath $PresentMon).Path)
    }
    $rtss = "C:\Program Files (x86)\RivaTuner Statistics Server\Plugins\Client\PresentMonDataProvider"
    $candidates = @(
        "C:\Program Files\NVIDIA Corporation\FrameViewSDK\bin\PresentMon_x64.exe",
        (Join-Path $rtss "PresentMon-2.3.1-x64.exe"),
        (Join-Path $rtss "PresentMon-2.3.1-x64-DLSS4.exe"),
        (Join-Path $rtss "PresentMon-1.10.0-x64.exe")
    )
    $found = @($candidates | Where-Object { Test-Path -LiteralPath $_ })
    if ($found.Count -eq 0) {
        $cmd = Get-Command PresentMon* -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($cmd) { $found = @($cmd.Source) }
    }
    if ($found.Count -eq 0) { throw "PresentMon was not found. Pass -PresentMon <path>." }
    return $found
}

function Read-PmOutput([string]$Base) {
    $text = ""
    foreach ($f in @("$Base.out", "$Base.err")) {
        if (Test-Path -LiteralPath $f) { $text += (Get-Content -LiteralPath $f -Raw) + "`n" }
    }
    return $text.Trim()
}

# --help exits 1 on every build, so the exit code is ignored and only the text
# is used to learn which flag style this binary speaks.
function Get-PresentMonCli([string]$Exe) {
    $base = Join-Path $OutDir "presentmon-help"
    Remove-Item "$base.out", "$base.err" -Force -ErrorAction SilentlyContinue
    $p = Start-Process -FilePath $Exe -ArgumentList @("--help") -PassThru `
        -RedirectStandardOutput "$base.out" -RedirectStandardError "$base.err" -WindowStyle Hidden
    if (-not $p.WaitForExit(15000)) {
        try { $p.Kill() } catch { }
        Remove-Item "$base.out", "$base.err" -Force -ErrorAction SilentlyContinue
        return $null
    }
    $help = Read-PmOutput $base
    Remove-Item "$base.out", "$base.err" -Force -ErrorAction SilentlyContinue
    if (-not $help) { return $null }

    $style = $null
    if ($help -match "--process_id") { $style = 2 }
    elseif ($help -match "(?m)^\s+-process_id\b") { $style = 1 }
    if (-not $style) { return $null }

    $version = if ($help -match "PresentMon\s+([0-9][0-9A-Za-z.\-]*)") { $Matches[1] } else { "unknown" }
    $d = if ($style -eq 2) { "--" } else { "-" }
    [pscustomobject]@{
        Exe          = $Exe
        Version      = $version
        Style        = $style
        Terminate    = $help.Contains("${d}terminate_after_timed")
        NoStats      = $help.Contains("${d}no_console_stats")
        NoTop        = $help.Contains("${d}no_top")
        SessionName  = $help.Contains("${d}session_name")
        StopExisting = $help.Contains("${d}stop_existing_session")
    }
}

function New-PmArguments([pscustomobject]$Cli, [int]$ProcessId, [string]$Csv, [int]$Seconds) {
    $d = if ($Cli.Style -eq 2) { "--" } else { "-" }
    $pmArgs = @(
        "${d}process_id", "$ProcessId",
        "${d}output_file", "`"$Csv`"",
        "${d}timed", "$Seconds"
    )
    # Without terminate_after_timed, --timed stops recording but PresentMon
    # stays alive - the "hang" seen with the RTSS 2.3.1 builds.
    if ($Cli.Terminate) { $pmArgs += "${d}terminate_after_timed" }
    if ($Cli.NoStats) { $pmArgs += "${d}no_console_stats" }
    elseif ($Cli.NoTop) { $pmArgs += "${d}no_top" }
    if ($Cli.SessionName) { $pmArgs += @("${d}session_name", $PmSessionName) }
    if ($Cli.StopExisting) { $pmArgs += "${d}stop_existing_session" }
    return $pmArgs
}

function Invoke-PmCapture([pscustomobject]$Cli, [int]$ProcessId, [string]$Csv, [int]$Seconds, [string]$Tag) {
    if (Test-Path -LiteralPath $Csv) { Remove-Item -LiteralPath $Csv -Force }
    $base = Join-Path $OutDir "presentmon-$Tag"
    Remove-Item "$base.out", "$base.err" -Force -ErrorAction SilentlyContinue

    $pmArgs = New-PmArguments $Cli $ProcessId $Csv $Seconds
    Write-Verbose ("PresentMon: {0} {1}" -f $Cli.Exe, ($pmArgs -join " "))

    $p = Start-Process -FilePath $Cli.Exe -ArgumentList $pmArgs -PassThru `
        -RedirectStandardOutput "$base.out" -RedirectStandardError "$base.err" -WindowStyle Hidden
    if (-not $p.WaitForExit(($Seconds + 20) * 1000)) {
        try { $p.Kill(); [void]$p.WaitForExit(5000) } catch { }
        throw ("PresentMon did not stop within {0} s (pid {1}); killed it" -f ($Seconds + 20), $p.Id)
    }
    [void]$p.WaitForExit()

    [pscustomobject]@{
        ExitCode = $p.ExitCode
        Csv      = $Csv
        Output   = (Read-PmOutput $base)
    }
}

function Select-PresentMon([int]$ProcessId) {
    $failures = New-Object System.Collections.Generic.List[string]
    $n = 0
    foreach ($exe in (Get-PresentMonCandidates)) {
        $n++
        $cli = $null
        try { $cli = Get-PresentMonCli $exe } catch { }
        if (-not $cli) {
            $failures.Add(("{0}: --help did not describe a usable PresentMon CLI" -f $exe))
            continue
        }

        $probeCsv = Join-Path $OutDir "presentmon-probe.csv"
        try {
            $r = Invoke-PmCapture $cli $ProcessId $probeCsv 1 ("probe$n")
            if ($r.ExitCode -ne 0) {
                $tail = (@($r.Output -split "`r?`n" | Where-Object { $_.Trim() } | Select-Object -Last 2) -join " ").Trim()
                throw ("exit code {0}{1}" -f $r.ExitCode, $(if ($tail) { ": $tail" } else { "" }))
            }
            $rows = @()
            if (Test-Path -LiteralPath $probeCsv) {
                try { $rows = @(Import-Csv -LiteralPath $probeCsv) } catch { $rows = @() }
            }
            if ($rows.Count -lt 3) {
                throw ("{0} frame(s) in a 1 s probe; the target is not presenting frames" -f $rows.Count)
            }
            return [pscustomobject]@{ Cli = $cli; ProbeFrames = $rows.Count }
        } catch {
            $failures.Add(("{0}: {1}" -f $exe, $_.Exception.Message))
        } finally {
            Remove-Item -LiteralPath $probeCsv -Force -ErrorAction SilentlyContinue
        }
    }

    $msg = "No working PresentMon capture found:`n" + (($failures | ForEach-Object { "  - $_" }) -join "`n")
    $msg += "`nThe target process must be running and presenting frames (not paused, minimized or on a static menu)."
    if (-not $IsAdmin) {
        $msg += "`nThis shell is not elevated; PresentMon needs an ETW kernel session. Re-run from an elevated shell."
    }
    throw $msg
}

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
    Write-Host ("  recording {0} s -> {1}" -f $Seconds, $Csv)
    $r = Invoke-PmCapture $PmCli $ProcessId $Csv $Seconds $Label

    $output = (@($r.Output -split "`r?`n" |
                Where-Object { $_.Trim() -and $_ -notmatch "^(Started|Stopped) recording\.?$" } |
                Select-Object -Last 4) -join " ").Trim()
    if ($r.ExitCode -ne 0) {
        throw ("PresentMon exited {0} for {1}{2}" -f $r.ExitCode, $Label, $(if ($output) { ": $output" } else { "" }))
    }

    $stats = Get-FrameStats $Csv $Label
    # Guard against a truncated capture that would silently skew the A/B.
    if ($stats.Seconds -lt ($Seconds * 0.5)) {
        throw ("PresentMon recorded only {0} s of frames for {1} (expected {2} s)" -f $stats.Seconds, $Label, $Seconds)
    }
    return $stats
}

function Get-FrameStats([string]$Csv, [string]$Context) {
    if (-not (Test-Path -LiteralPath $Csv)) {
        throw "PresentMon wrote no CSV for $Context"
    }
    $rows = @(Import-Csv -LiteralPath $Csv)
    if ($rows.Count -lt 10) {
        $hint = "the process has no active swapchain (not presenting, minimized, or on a loading screen?)"
        throw ("only {0} frame(s) recorded for {1}: {2}" -f $rows.Count, $Context, $hint)
    }

    $names = @($rows[0].PSObject.Properties.Name)
    # 2.x uses MsBetweenPresents, 1.10 uses msBetweenPresents.
    $col = $names | Where-Object { $_ -ieq "MsBetweenPresents" } | Select-Object -First 1
    if (-not $col) {
        $col = $names | Where-Object { $_ -match "(?i)msbetweenpresents" } | Select-Object -First 1
    }
    if (-not $col) {
        $col = $names | Where-Object { $_ -match "(?i)msbetween" } | Select-Object -First 1
    }
    if (-not $col) { throw "no MsBetweenPresents column in $Csv (columns: $($names -join ', '))" }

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

# Pick the PresentMon build/CLI by actually capturing a second of frames, so a
# broken build (FrameView SDK here) or a stale ETW session is skipped instead of
# failing the whole run.
$pm = Select-PresentMon $gamePid
$PmCli = $pm.Cli

Write-Host "game: $ProcessName (pid $gamePid)"
Write-Host "out:  $OutDir"
Write-Host ("pm:   {0} ({1}, {2}.x CLI, probe {3} frames/s)" -f $PmCli.Exe, $PmCli.Version, $PmCli.Style, $pm.ProbeFrames)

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
    $results.Add([pscustomobject]([ordered]@{
                Phase   = $phase
                Frames  = $stats.Frames
                Seconds = $stats.Seconds
                AvgFps  = $stats.AvgFps
                Low1Fps = $stats.Low1Fps
                P999Ms  = $stats.P999Ms
                WorstMs = $stats.WorstMs
            }))
}

$summaryCsv = Join-Path $OutDir "summary.csv"
$results | Select-Object Phase, Frames, Seconds, AvgFps, Low1Fps, P999Ms, WorstMs |
    Export-Csv -Path $summaryCsv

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
