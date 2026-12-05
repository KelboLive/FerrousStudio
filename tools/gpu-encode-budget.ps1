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
#   pwsh -File tools/gpu-encode-budget.ps1
#   pwsh -File tools/gpu-encode-budget.ps1 -Seconds 40 -Rows nvenc,nvenc-no-lookahead
#   pwsh -File tools/gpu-encode-budget.ps1 -Exe ui-qt\build\ferrous_qt.exe -Csv .\encode-rows.csv
#
# Rows: x264, nvenc, nvenc-no-lookahead, nvenc-no-vp, nvenc-d1b.
param(
    [string]$Exe = "ui-qt\build\ferrous_qt.exe",
    [ValidateRange(20, 300)][int]$Seconds = 40,
    [ValidateRange(1, 10)][int]$Minutes = 1,
    [string[]]$Rows = @("x264", "nvenc", "nvenc-no-lookahead", "nvenc-no-vp"),
    [string]$Csv = ""
)

$ErrorActionPreference = 'Stop'
# `pwsh -File` passes `-Rows a,b,c` as ONE literal token; split it the same way
# tools/pipeline-budget.ps1 handles -Scenes.
$Rows = @($Rows | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo
if (-not (Test-Path $Exe)) { throw "exe not found: $Exe" }
$env:QT_ASSUME_STDERR_HAS_CONSOLE = "1"
$env:PATH = "D:\Qt\6.8.3\msvc2022_64\bin;$env:PATH"

function Get-RowConfig([string]$name) {
    switch ($name) {
        "x264" { @{ Encoder = "libx264"; Preset = "veryfast"; Env = @{}; NeedsNvenc = $false; BFrames = -1 } }
        "nvenc" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{}; NeedsNvenc = $true; BFrames = -1 } }
        "nvenc-no-lookahead" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{ FERROUS_NVENC_LOOKAHEAD = "0" }; NeedsNvenc = $true; BFrames = -1 } }
        "nvenc-b0" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{}; NeedsNvenc = $true; BFrames = 0 } }
        "nvenc-lowgpu" { @{ Encoder = "h264_nvenc"; Preset = "p3"; Env = @{ FERROUS_NVENC_LOOKAHEAD = "0" }; NeedsNvenc = $true; BFrames = 0 } }
        "nvenc-no-vp" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{ FERROUS_SKIP_VP_BLIT = "1" }; NeedsNvenc = $true; BFrames = -1 } }
        "nvenc-d1b" { @{ Encoder = "h264_nvenc"; Preset = "p4"; Env = @{ FERROUS_ENCODER_SLOT_SHARED = "1" }; NeedsNvenc = $true; BFrames = -1 } }
        default { throw "unknown row '$name' (x264, nvenc, nvenc-no-lookahead, nvenc-b0, nvenc-lowgpu, nvenc-no-vp, nvenc-d1b)" }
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
    do {
        $attempt++
        foreach ($k in $cfg.Env.Keys) { Set-Item -Path ("env:" + $k) -Value $cfg.Env[$k] }
        $log = Join-Path $env:TEMP ("gpu-budget-" + $name + "-" + $attempt + ".log")
        $job = Start-Job -ArgumentList $log, $cfg.Encoder, $cfg.Preset, $Minutes, $repo, $Exe, $cfg.BFrames -ScriptBlock {
            param($l, $enc, $preset, $mins, $r, $exe, $bf)
            Set-Location $r
            pwsh -NoProfile -File tools\soak-av.ps1 -Exe $exe -Shell qt -Minutes $mins -Fps 60 `
                -Width 1920 -Height 1080 -Encoder $enc -Preset $preset -Quality 20 -BFrames $bf -HidePanel preview -Keep *> $l
        }
        $pidQt = 0
        $deadline = (Get-Date).AddSeconds(60)
        while ((Get-Date) -lt $deadline -and $pidQt -eq 0) {
            Start-Sleep -Milliseconds 500
            $proc = Get-Process ferrous_qt -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($proc) { $pidQt = $proc.Id }
        }
        if ($pidQt -eq 0) {
            $row = [pscustomobject]@{ Row = $name; Valid = $false; D3dAvg = 0; D3dMax = 0; VencAvg = 0; Note = "app did not start" }
        } else {
            Start-Sleep -Seconds 5
            $sample = Sample-Pid $pidQt $Seconds
            Receive-Job $job -Wait -AutoRemoveJob | Out-Null
            $cfgDir = Get-ChildItem "$env:TEMP\ferrous-soak-config-*" -Directory | Sort-Object LastWriteTime | Select-Object -Last 1
            $engineLog = Get-ChildItem (Join-Path $cfgDir.FullName 'logs') -Filter *.log -ErrorAction SilentlyContinue | Select-Object -First 1
            $sessions = 0
            if ($engineLog) {
                $sessions = (Select-String -Path $engineLog.FullName -Pattern 'GPU encoder session' -ErrorAction SilentlyContinue | Measure-Object).Count
            }
            $result = (Select-String -Path $log -Pattern 'RESULT: (PASS|FAIL)' -ErrorAction SilentlyContinue | Select-Object -Last 1).Line
            $valid = $true; $note = ""
            if ($cfg.NeedsNvenc -and $sessions -lt 1) { $valid = $false; $note = "no encoder session" }
            if ($cfg.NeedsNvenc -and $sample.VencAvg -le 0.1) { $valid = $false; $note = "VideoEncode 0 (not encoding)" }
            if ($sample.Samples -lt [Math]::Max(5, $Seconds / 3)) { $valid = $false; $note = "too few 3D samples" }
            $row = [pscustomobject]@{
                Row = $name; Valid = $valid; D3dAvg = [math]::Round($sample.D3dAvg, 1); D3dMax = [math]::Round($sample.D3dMax, 1)
                VencAvg = [math]::Round($sample.VencAvg, 1); Note = if ($note) { $note } else { "$result" }
            }
        }
        foreach ($k in $cfg.Env.Keys) { Remove-Item -Path ("env:" + $k) -ErrorAction SilentlyContinue }
    } while (-not $row.Valid -and $attempt -lt 2)
    $results.Add($row)
    "{0,-20} {1} 3D {2,5:N1}% avg / {3,5:N1}% max | VideoEncode {4,5:N1}% | {5}" -f `
        $row.Row, $(if ($row.Valid) { "ok  " } else { "BAD " }), $row.D3dAvg, $row.D3dMax, $row.VencAvg, $row.Note
}

if ($Csv) { $results | Export-Csv -NoTypeInformation -Path $Csv }
$bad = @($results | Where-Object { -not $_.Valid })
if ($bad.Count) { "INVALID ROWS: " + (($bad | ForEach-Object Row) -join ", "); exit 1 }
exit 0
