# Encode-path GPU budget: the measured A/Bs in one repeatable tool.
#
# Answers "where does the 3D cost during a recording go" without hand-run sampling. Each row is a
# 1080p60 recording driven by tools/soak-av.ps1; 3D/VideoEncode are read from the app pid's single
# engine instance (never the Task Manager column, never a sum across instances).
#
# Row validity is enforced: an NVENC row without an encoder session, or with VideoEncode == 0, is
# marked INVALID and the tool exits 1 - that is exactly the harness flake that produced a bogus
# "look-ahead saves 5 pp" reading on 2026-12-05.
#
# Every row's soak is given an explicit working folder (`-WorkDir`, default <OutDir>\work). The
# engine log is read from <work>\<row>\logs, so a leftover or concurrent soak can no longer be
# picked up by scanning %TEMP%\ferrous-soak-config-* (the old behaviour: newest by LastWriteTime).
# The FERROUS_* overrides a row needs are set inside the row's own job process, never in this
# process, so one row's look-ahead flag cannot leak into the next.
#
#   pwsh -File tools/gpu-encode-budget.ps1
#   pwsh -File tools/gpu-encode-budget.ps1 -Seconds 40 -Rows nvenc,nvenc-no-lookahead
#   pwsh -File tools/gpu-encode-budget.ps1 -Exe ui-qt\build\ferrous_qt.exe -Csv .\encode-rows.csv
#   pwsh -File tools/gpu-encode-budget.ps1 -OutDir D:\bench\encode -Json D:\bench\encode\rows.json
#
# Rows: x264, nvenc, nvenc-no-lookahead, nvenc-b0, nvenc-lowgpu, nvenc-no-vp, nvenc-d1b.
#
# Output:
#   - stdout: the human row table, unchanged. tools/bench-all.ps1 parses these lines:
#       `nvenc                ok   3D  10.0% avg /  12.0% max | VideoEncode  40.0% | RESULT: PASS`
#       and the final `INVALID ROWS: ...` line.
#   - <OutDir>\gpu-encode-budget.json (schema `ferrous.gpu-encode-budget`, version 1): the same
#     rows as objects, the resolved -WorkDir, each row's soak RESULT line and the verdict.
#   - <OutDir>\<row>-attempt<n>.soak.log and <WorkDir>\<row>\ (the soak's isolated config/logs).
#
# Exit codes:
#   0  PASS: every row is a valid measurement
#   1  INVALID: at least one row is not a valid measurement (see `INVALID ROWS`)
#   2  setup error: exe missing, unknown row name (written to the JSON when possible)
param(
    [string]$Exe = "ui-qt\build\ferrous_qt.exe",
    [ValidateRange(20, 300)][int]$Seconds = 40,
    [ValidateRange(1, 10)][int]$Minutes = 1,
    [string[]]$Rows = @("x264", "nvenc", "nvenc-no-lookahead", "nvenc-no-vp"),
    [string]$Csv = "",
    # Artifacts (row soak logs + the JSON result). Empty: %TEMP%\gpu-encode-budget-<stamp>.
    [string]$OutDir = "",
    # Explicit soak-av working folder, one subfolder per row. Empty: <OutDir>\work. It is printed
    # and recorded in the JSON; nothing is discovered by scanning %TEMP% any more.
    [string]$WorkDir = "",
    # Machine-readable result. Empty: <OutDir>\gpu-encode-budget.json.
    [string]$Json = "",
    # Qt bin folder to prepend to PATH. Empty: discover it (QT6_DIR/QTDIR/qmake), else rely on the
    # Qt DLLs next to the exe.
    [string]$QtBinDir = ""
)

$ErrorActionPreference = 'Stop'
# `pwsh -File` passes `-Rows a,b,c` as ONE literal token; split it the same way
# tools/pipeline-budget.ps1 handles -Scenes.
$Rows = @($Rows | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

function Resolve-FullPath([string]$Path) {
    if ([System.IO.Path]::IsPathRooted($Path)) { return [System.IO.Path]::GetFullPath($Path) }
    return [System.IO.Path]::GetFullPath((Join-Path (Get-Location).Path $Path))
}

# A folder counts as a Qt bin only if it holds Qt6Core.dll.
function Find-QtBinDir([string]$Explicit) {
    $tries = [System.Collections.Generic.List[string]]::new()
    if ($Explicit) { $tries.Add($Explicit) }
    foreach ($name in @('QT6_DIR', 'Qt6_DIR', 'QTDIR', 'QT_DIR')) {
        $value = [Environment]::GetEnvironmentVariable($name)
        if (-not $value) { continue }
        $tries.Add($value)
        $tries.Add((Join-Path $value 'bin'))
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

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
if (-not $OutDir) { $OutDir = Join-Path $env:TEMP ("gpu-encode-budget-" + $stamp) }
$OutDir = Resolve-FullPath $OutDir
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
if (-not $WorkDir) { $WorkDir = Join-Path $OutDir 'work' }
$WorkDir = Resolve-FullPath $WorkDir
New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null
if (-not $Json) { $Json = Join-Path $OutDir 'gpu-encode-budget.json' }
$Json = Resolve-FullPath $Json
$jsonParent = Split-Path -Parent $Json
if ($jsonParent) { New-Item -ItemType Directory -Path $jsonParent -Force | Out-Null }
$exePath = Resolve-FullPath $Exe

$knownRows = @('x264', 'nvenc', 'nvenc-no-lookahead', 'nvenc-b0', 'nvenc-lowgpu', 'nvenc-no-vp', 'nvenc-d1b')

function Write-Result {
    param([string]$Verdict, [int]$ExitCode, [string]$ErrorText, $RowObjects)
    $items = @($RowObjects | Where-Object { $null -ne $_ })
    $rowsJson = @(foreach ($r in $items) {
            [ordered]@{
                row            = $r.Row
                valid          = [bool]$r.Valid
                d3dAvgPct      = [double]$r.D3dAvg
                d3dMaxPct      = [double]$r.D3dMax
                videoEncodePct = [double]$r.VencAvg
                samples        = [int]$r.Samples
                attempts       = [int]$r.Attempts
                soakResult     = $r.SoakResult
                engineSessions = [int]$r.EngineSessions
                note           = $r.Note
                soakLog        = $r.SoakLog
                engineLog      = $r.EngineLog
            }
        })
    $doc = [ordered]@{
        schema      = 'ferrous.gpu-encode-budget'
        version     = 1
        capturedAt  = (Get-Date).ToString('o')
        exe         = $exePath
        seconds     = $Seconds
        minutes     = $Minutes
        outDir      = $OutDir
        workDir     = $WorkDir
        qtBinDir    = $qtBin
        rows        = $rowsJson
        rowCount    = $rowsJson.Count
        verdict     = $Verdict
        invalidRows = @($rowsJson | Where-Object { -not $_.valid } | ForEach-Object { $_.row })
        error       = $ErrorText
        exitCode    = $ExitCode
    }
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    try {
        [System.IO.File]::WriteAllText($Json, (($doc | ConvertTo-Json -Depth 6) + "`n"), $utf8)
    } catch {
        Write-Warning ("could not write {0}: {1}" -f $Json, $_.Exception.Message)
    }
}

Write-Host ("exe:  {0}" -f $exePath)
Write-Host ("out:  {0}" -f $OutDir)
Write-Host ("work: {0}" -f $WorkDir)
Write-Host ("json: {0}" -f $Json)

$qtBin = Find-QtBinDir $QtBinDir
if ($qtBin) {
    $env:PATH = "$qtBin;$env:PATH"
    Write-Host ("qt bin: {0}" -f $qtBin)
} elseif ($QtBinDir) {
    Write-Host ("warning: -QtBinDir '{0}' has no Qt6Core.dll; leaving PATH unchanged" -f $QtBinDir)
} else {
    Write-Host "warning: no Qt bin folder found (-QtBinDir, QT6_DIR/QTDIR/qmake); relying on the Qt DLLs next to the exe"
}
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"

$setupError = $null
if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
    $setupError = "exe not found: $exePath"
} elseif ($Rows.Count -eq 0) {
    $setupError = "no rows requested"
} else {
    $unknown = @($Rows | Where-Object { $knownRows -notcontains $_ })
    if ($unknown.Count) {
        $setupError = ("unknown row(s): {0} (known: {1})" -f ($unknown -join ', '), ($knownRows -join ', '))
    }
}
if ($setupError) {
    Write-Host ("gpu-encode-budget: error: {0}" -f $setupError)
    Write-Result -Verdict 'ERROR' -ExitCode 2 -ErrorText $setupError -RowObjects @()
    exit 2
}

function Get-RowConfig([string]$name) {
    switch ($name) {
        "x264" { @{ Encoder = "libx264"; Preset = "veryfast"; Env = @{}; NeedsNvenc = $false; BFrames = -1 } }
        "nvenc" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{}; NeedsNvenc = $true; BFrames = -1 } }
        "nvenc-no-lookahead" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{ FERROUS_NVENC_LOOKAHEAD = "0" }; NeedsNvenc = $true; BFrames = -1 } }
        "nvenc-b0" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{}; NeedsNvenc = $true; BFrames = 0 } }
        "nvenc-lowgpu" { @{ Encoder = "h264_nvenc"; Preset = "p3"; Env = @{ FERROUS_NVENC_LOOKAHEAD = "0" }; NeedsNvenc = $true; BFrames = 0 } }
        "nvenc-no-vp" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{ FERROUS_SKIP_VP_BLIT = "1" }; NeedsNvenc = $true; BFrames = -1 } }
        "nvenc-d1b" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{ FERROUS_ENCODER_SLOT_SHARED = "1" }; NeedsNvenc = $true; BFrames = -1 } }
        default { throw "unknown row '$name' ($($knownRows -join ', '))" }
    }
}

function Sample-Pid([int]$processId, [int]$seconds) {
    $d3d = [System.Collections.Generic.List[double]]::new()
    $venc = [System.Collections.Generic.List[double]]::new()
    for ($i = 0; $i -lt $seconds; $i++) {
        $samples = @((Get-Counter '\GPU Engine(*)\Utilization Percentage' -EA SilentlyContinue).CounterSamples |
            Where-Object { $_.InstanceName -like "pid_${processId}_*" })
        $d = @($samples | Where-Object { $_.InstanceName -match 'engtype_3d' })
        $v = @($samples | Where-Object { $_.InstanceName -match 'engtype_videoencode' })
        if ($d.Count) { $d3d.Add(($d | Measure-Object -Property CookedValue -Maximum).Maximum) }
        if ($v.Count) { $venc.Add(($v | Measure-Object -Property CookedValue -Maximum).Maximum) }
        Start-Sleep -Milliseconds 950
    }
    [pscustomobject]@{
        D3dAvg = if ($d3d.Count) { ($d3d | Measure-Object -Average).Average } else { 0 }
        D3dMax = if ($d3d.Count) { ($d3d | Measure-Object -Maximum).Maximum } else { 0 }
        VencAvg = if ($venc.Count) { ($venc | Measure-Object -Average).Average } else { 0 }
        Samples = $d3d.Count
    }
}

$results = [System.Collections.Generic.List[object]]::new()
foreach ($name in $Rows) {
    $cfg = Get-RowConfig $name
    $attempt = 0
    $row = $null
    do {
        $attempt++
        # Each row gets its own soak folder, reset before launch: `-WorkDir` means the engine log
        # this row is judged on is always the one this row's app wrote.
        $rowDir = Join-Path $WorkDir $name
        if (Test-Path -LiteralPath $rowDir) {
            Remove-Item -LiteralPath $rowDir -Recurse -Force -ErrorAction SilentlyContinue
        }
        $log = Join-Path $OutDir ("{0}-attempt{1}.soak.log" -f $name, $attempt)
        # The row's FERROUS_* overrides travel as "K=V;K=V" into the job process, which sets them
        # for soak-av (and through it the app) and then exits. This process never carries them.
        $envSpec = (@($cfg.Env.GetEnumerator() | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join ';')
        $job = Start-Job -ArgumentList $log, $cfg.Encoder, $cfg.Preset, $Minutes, $repo, $exePath, $cfg.BFrames, $rowDir, $envSpec -ScriptBlock {
            param($l, $enc, $preset, $mins, $r, $exe, $bf, $wd, $envSpec)
            Set-Location -LiteralPath $r
            foreach ($pair in @($envSpec -split ';')) {
                if (-not $pair) { continue }
                $kv = $pair -split '=', 2
                Set-Item -Path ("env:" + $kv[0]) -Value $kv[1]
            }
            pwsh -NoProfile -File tools\soak-av.ps1 -Exe $exe -Shell qt -Minutes $mins -Fps 60 `
                -Width 1920 -Height 1080 -Encoder $enc -Preset $preset -Quality 20 -BFrames $bf `
                -HidePanel preview -Keep -WorkDir $wd *> $l
        }
        $pidQt = 0
        $deadline = (Get-Date).AddSeconds(60)
        while ((Get-Date) -lt $deadline -and $pidQt -eq 0) {
            Start-Sleep -Milliseconds 500
            $proc = Get-Process ferrous_qt -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($proc) { $pidQt = $proc.Id }
        }
        if ($pidQt -eq 0) {
            # Stop the failed soak too: leaving it running would let it start a second app while the
            # next row is sampling (two soaks, one GPU).
            Stop-Job $job -ErrorAction SilentlyContinue
            Remove-Job $job -Force -ErrorAction SilentlyContinue
            $row = [pscustomobject]@{
                Row = $name; Valid = $false; D3dAvg = 0; D3dMax = 0; VencAvg = 0; Samples = 0
                Attempts = $attempt; SoakResult = $null; EngineSessions = 0
                SoakLog = $log; EngineLog = $null; Note = "app did not start"
            }
        } else {
            Start-Sleep -Seconds 5
            $sample = Sample-Pid $pidQt $Seconds
            Receive-Job $job -Wait -AutoRemoveJob | Out-Null
            $logsDir = Join-Path $rowDir 'logs'
            $engineLog = Get-ChildItem -LiteralPath $logsDir -Filter *.log -File -ErrorAction SilentlyContinue |
                Sort-Object LastWriteTime -Descending | Select-Object -First 1
            $engineLogPath = $null
            $sessions = 0
            if ($engineLog) {
                $engineLogPath = $engineLog.FullName
                $sessions = (Select-String -LiteralPath $engineLog.FullName -Pattern 'GPU encoder session' -ErrorAction SilentlyContinue |
                    Measure-Object).Count
            }
            $soakResult = $null
            $hit = Select-String -LiteralPath $log -Pattern 'RESULT:\s*(PASS|FAIL|INVALID)' -ErrorAction SilentlyContinue |
                Select-Object -Last 1
            if ($hit -and $hit.Line -match 'RESULT:\s*(PASS|FAIL|INVALID)') { $soakResult = $Matches[1] }
            $valid = $true; $note = ""
            if ($cfg.NeedsNvenc -and $sessions -lt 1) { $valid = $false; $note = "no encoder session" }
            if ($cfg.NeedsNvenc -and $sample.VencAvg -le 0.1) { $valid = $false; $note = "VideoEncode 0 (not encoding)" }
            if ($sample.Samples -lt [Math]::Max(5, $Seconds / 3)) { $valid = $false; $note = "too few 3D samples" }
            if (-not $note) { $note = if ($soakResult) { "RESULT: $soakResult" } else { "no RESULT line" } }
            $row = [pscustomobject]@{
                Row = $name; Valid = $valid; D3dAvg = [math]::Round($sample.D3dAvg, 1); D3dMax = [math]::Round($sample.D3dMax, 1)
                VencAvg = [math]::Round($sample.VencAvg, 1); Samples = $sample.Samples
                Attempts = $attempt; SoakResult = $soakResult; EngineSessions = $sessions
                SoakLog = $log; EngineLog = $engineLogPath; Note = $note
            }
        }
    } while (-not $row.Valid -and $attempt -lt 2)
    $results.Add($row)
    "{0,-20} {1} 3D {2,5:N1}% avg / {3,5:N1}% max | VideoEncode {4,5:N1}% | {5}" -f `
        $row.Row, $(if ($row.Valid) { "ok  " } else { "BAD " }), $row.D3dAvg, $row.D3dMax, $row.VencAvg, $row.Note
}

if ($Csv) { $results | Export-Csv -Path $Csv }
$bad = @($results | Where-Object { -not $_.Valid })
if ($bad.Count) {
    Write-Result -Verdict 'INVALID' -ExitCode 1 -ErrorText $null -RowObjects $results
    "INVALID ROWS: " + (($bad | ForEach-Object Row) -join ", ")
    exit 1
}
Write-Result -Verdict 'PASS' -ExitCode 0 -ErrorText $null -RowObjects $results
exit 0
