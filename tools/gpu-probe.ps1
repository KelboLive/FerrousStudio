# GPU probe for Ferrous Studio.
#
# Samples the same per-engine Windows GPU counters as Task Manager for one Ferrous
# process (and DWM), while you mark what you are doing with the keyboard. It
# writes a CSV and prints a per-phase summary: GPU time, whether the window was
# drawing at its cap, and the last UI redraw causes the app logged.
#
# Run it, switch to Ferrous, reproduce the problem, press a key to mark each
# phase, then press Q. The summary shows which action costs the GPU.
#
#   pwsh -File tools/gpu-probe.ps1                 # attach to a running Ferrous
#   pwsh -File tools/gpu-probe.ps1 -Launch         # start it with FERROUS_PERF_LOG=1
#   pwsh -File tools/gpu-probe.ps1 -ProcessId 1234 -ConfigDir "$env:TEMP\ferrous-real"
#
# Keys (press in this console, then go back to Ferrous):
#   I  idle / nothing moving
#   H  hover / move the mouse with the button up
#   D  click + hold + move (drag)
#   C  single click, then move
#   O  pointer outside the window / app in the background
#   M  mark a single event (keeps the current label)
#   Q  stop and print the summary
#
# The app only logs UI redraw rates every 5 s when FERROUS_PERF_LOG=1. Without
# that, the GPU columns still work; the redraw/cause columns stay empty.
#
# Columns: ferrous3d is the busiest 3D engine of the Ferrous process, dwm3d the
# same for DWM, ferrousAnyMax the busiest engine of any type (3D, Copy, Encode...)
# for Ferrous, wholeGpu the whole card's nvidia-smi utilisation, and invalid/total
# the per-engine samples the validation discarded. A run that discards more than
# 5 % of engine samples is not a pass. The old allProc3dSum column is gone: a sum
# of Windows GPU Engine counters across processes is not a card-wide percentage,
# and instance churn made it report 88 % for 4 % of work (see lib/gpu.ps1).
#
# The executable's path, version, size, SHA-256 and start time are printed at startup
# and repeated in the summary, so an old copy is visible in the output.
#
# CSV: %TEMP%\ferrous-probe-<yyyyMMdd-HHmmss>.csv (also printed at the end).

param(
    [string]$ExePath = (Join-Path $PSScriptRoot '..\dist\Ferrous Studio.exe'),
    [int]$ProcessId = 0,
    [string]$ConfigDir = (Join-Path $env:APPDATA 'Ferrous Studio'),
    [ValidateRange(1, 86400)][int]$MaxSeconds = 600,
    [ValidateRange(1, 60)][int]$Interval = 1,
    [string]$Csv = "",
    [switch]$Launch,
    [switch]$NoKeys
)

$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

function Find-Ferrous {
    $p = Get-Process -Name 'Ferrous Studio', 'ferrous' -ErrorAction SilentlyContinue |
        Where-Object { $_.MainWindowHandle -ne 0 } |
        Select-Object -First 1
    if ($p) { return $p }
    return Get-Process -Name 'Ferrous Studio', 'ferrous' -ErrorAction SilentlyContinue | Select-Object -First 1
}

function Shorten([string]$text, [int]$length = 110) {
    if (-not $text) { return '' }
    $text = ($text -replace '\s+', ' ').Trim()
    if ($text.Length -le $length) { return $text }
    return $text.Substring(0, $length - 3) + '...'
}

function Get-ExecutableInfo($process) {
    $path = ''
    try { $path = $process.Path } catch { }
    if (-not $path) {
        try {
            $path = (Get-CimInstance Win32_Process -Filter "ProcessId=$($process.Id)" -ErrorAction Stop).ExecutablePath
        } catch { }
    }

    $version = 'unknown'
    $product = 'unknown'
    $size = $null
    $hash = 'unknown'
    if ($path -and (Test-Path -LiteralPath $path)) {
        try {
            $file = Get-Item -LiteralPath $path -ErrorAction Stop
            $size = $file.Length
            if ($file.VersionInfo.FileVersion) { $version = $file.VersionInfo.FileVersion }
            if ($file.VersionInfo.ProductVersion) { $product = $file.VersionInfo.ProductVersion }
        } catch { }
        try { $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256 -ErrorAction Stop).Hash } catch { }
    }

    $start = $null
    try { $start = $process.StartTime } catch { }

    [pscustomobject]@{
        Path           = $path
        Version        = $version
        ProductVersion = $product
        Size           = $size
        Sha256         = $hash
        StartTime      = $start
    }
}

function Write-ExecutableInfo($info) {
    if (-not $info.Path) {
        Write-Host "Executable: unknown (could not read the process path)"
        Write-Host "  version/size/SHA-256 unavailable"
        return
    }
    Write-Host "Executable: $($info.Path)"
    $sizeText = if ($null -ne $info.Size) {
        '{0:N0} bytes ({1:N1} MB)' -f $info.Size, ($info.Size / 1MB)
    } else {
        'size unknown'
    }
    $startText = if ($info.StartTime) {
        $info.StartTime.ToString('yyyy-MM-dd HH:mm:ss')
    } else {
        'start time unknown'
    }
    Write-Host ("  version {0} (product {1}), {2}, started {3}" -f `
        $info.Version, $info.ProductVersion, $sizeText, $startText)
    Write-Host ("  SHA-256 {0}" -f $info.Sha256)
}

if (Test-Path -LiteralPath $ConfigDir) {
    $ConfigDir = (Resolve-Path -LiteralPath $ConfigDir).Path
} else {
    $ConfigDir = [IO.Path]::GetFullPath($ConfigDir)
}
$ExePath = [IO.Path]::GetFullPath($ExePath)

# ---------------------------------------------------------------- the process
$startedHere = $false
if ($ProcessId -eq 0) {
    $proc = Find-Ferrous
    if (-not $proc -and $Launch) {
        if (-not (Test-Path -LiteralPath $ExePath)) { throw "not found: $ExePath" }
        Write-Host "Starting $ExePath with FERROUS_PERF_LOG=1 ..."
        $env:FERROUS_PERF_LOG = '1'
        $env:FERROUS_CONFIG_DIR = $ConfigDir
        $proc = Start-Process -FilePath $ExePath -WorkingDirectory (Split-Path -Parent $ExePath) -PassThru
        $startedHere = $true
        $deadline = (Get-Date).AddSeconds(30)
        while ((Get-Date) -lt $deadline) {
            Start-Sleep -Milliseconds 250
            $proc.Refresh()
            if ($proc.HasExited) { throw "Ferrous exited during startup (code $($proc.ExitCode))" }
            if ($proc.MainWindowHandle -ne 0) { break }
        }
        if ($proc.MainWindowHandle -eq 0) {
            Write-Warning "Ferrous is running (pid $($proc.Id)) but no main window appeared within 30 s; probing anyway."
        }
        Start-Sleep -Seconds 2
    }
    if (-not $proc) { throw "Ferrous Studio is not running. Start it, or pass -Launch." }
    $ProcessId = $proc.Id
    if ($Launch -and -not $startedHere) {
        Write-Host "Using the running Ferrous pid $ProcessId; FERROUS_PERF_LOG must already have been set at launch."
    }
} else {
    $proc = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if (-not $proc) { throw "no process with pid $ProcessId" }
}

# Capture this now: the process may exit before the summary, and the point is to
# rule out an old copy from the output alone.
$exeInfo = Get-ExecutableInfo $proc

$dwm = Get-Process -Name dwm -ErrorAction SilentlyContinue |
    Where-Object { $_.SessionId -eq $proc.SessionId } |
    Sort-Object -Property WorkingSet64 -Descending |
    Select-Object -First 1
$dwmId = if ($dwm) { $dwm.Id } else { 0 }

# ---------------------------------------------------------------- output files
if (-not $Csv) {
    $Csv = Join-Path $env:TEMP ("ferrous-probe-" + (Get-Date -Format 'yyyyMMdd-HHmmss') + ".csv")
}
$Csv = [IO.Path]::GetFullPath($Csv)
$csvDir = Split-Path -Parent $Csv
if ($csvDir -and -not (Test-Path -LiteralPath $csvDir)) {
    New-Item -ItemType Directory -Path $csvDir -Force | Out-Null
}

$sampleFile = Join-Path $env:TEMP ("ferrous-probe-raw-" + $PID + ".csv")
$phaseFile = Join-Path $env:TEMP ("ferrous-probe-phases-" + $PID + ".csv")
Remove-Item -LiteralPath $sampleFile, $phaseFile -ErrorAction SilentlyContinue
Set-Content -LiteralPath $sampleFile -Value 'time,ferrous3d,ferrousAnyMax,dwm3d,wholeGpu,invalid,total'
Set-Content -LiteralPath $phaseFile -Value 'time,label'

$logPath = Join-Path $ConfigDir 'ferrous-studio.log'
if (-not (Test-Path -LiteralPath $logPath)) {
    $alt = Join-Path $env:LOCALAPPDATA 'Ferrous Studio\logs\ferrous-studio.log'
    if (Test-Path -LiteralPath $alt) { $logPath = $alt }
}

# The shared sampler (lib/gpu.ps1): per-engine counters, instance set re-enumerated every sample,
# invalid samples discarded and counted, plus whole-GPU nvidia-smi. The old summed
# `Get-Counter '\GPU Engine(*)'` read is gone: churn made it report 88 % for 4 % of work.
$gpuLib = Join-Path $PSScriptRoot 'lib\gpu.ps1'
. $gpuLib
$gpuInfo = Read-WholeGpu $ProcessId

Write-Host ""
Write-Host "Probing pid $ProcessId (DWM $dwmId) every $Interval s for up to $MaxSeconds s."
Write-Host ("GPU method: {0}" -f (Select-GpuMethod $gpuInfo))
Write-Host ("Other GPU processes: {0}" -f (Format-OtherGpuProcesses $gpuInfo))
Write-ExecutableInfo $exeInfo
Write-Host "Keys: I idle | H hover | D drag | C click | O outside | M mark | Q stop"
Write-Host "Log:  $logPath"
$otherFerrous = @(Get-Process -Name 'Ferrous Studio', 'ferrous' -ErrorAction SilentlyContinue |
    Where-Object { $_.Id -ne $ProcessId })
if ($otherFerrous.Count -gt 0) {
    Write-Host ("Note: {0} other Ferrous process(es) running; the log has no pid, so use a" -f $otherFerrous.Count)
    Write-Host "separate -ConfigDir per instance or the redraw lines may belong to the other one."
}
if (-not (Test-Path -LiteralPath $logPath)) {
    Write-Host "  (no log yet; start the app with FERROUS_PERF_LOG=1)"
}
Write-Host ""

# ---------------------------------------------------------------- phase marks
$started = Get-Date
$labels = [System.Collections.Generic.List[object]]::new()
$marks = [System.Collections.Generic.List[object]]::new()

function Add-Label([string]$label) {
    if ($labels.Count -gt 0 -and $labels[$labels.Count - 1].Label -eq $label) {
        Write-Host ("  ({0} already active)" -f $label)
        return
    }
    $now = Get-Date
    Add-Content -LiteralPath $phaseFile -Value ("{0},{1}" -f $now.ToString('HH:mm:ss'), $label)
    $labels.Add([pscustomobject]@{ Time = $now; Label = $label })
    Write-Host ("  {0}  {1}" -f $now.ToString('HH:mm:ss'), $label)
}

function Add-Mark {
    $now = Get-Date
    Add-Content -LiteralPath $phaseFile -Value ("{0},#mark" -f $now.ToString('HH:mm:ss'))
    $marks.Add($now)
    $current = if ($labels.Count -gt 0) { $labels[$labels.Count - 1].Label } else { 'start' }
    Write-Host ("  {0}  mark (still {1})" -f $now.ToString('HH:mm:ss'), $current)
}

Add-Label 'start'

# ---------------------------------------------------------------- sampler job
# Rows are appended as they arrive, so Q (or a stopped job) keeps everything
# collected so far. The GPU Engine instance paths are cached and each is read
# with its own PerformanceCounter: a stale path only drops that engine instead
# of aborting the wildcard query with "The data in one of the performance
# counter samples is not valid". Paths are re-enumerated every few seconds so
# a newly engaged engine type is picked up.
$job = Start-Job -ArgumentList $ProcessId, $dwmId, $sampleFile, $gpuLib, ($MaxSeconds + 1), $Interval -ScriptBlock {
    param($ferrousPid, $dwmPid, $out, $lib, $sampleCount, $sampleInterval)
    $inv = [Globalization.CultureInfo]::InvariantCulture
    $ErrorActionPreference = 'Stop'
    . $lib
    $ferrousSampler = New-GpuEngineSampler $ferrousPid
    $dwmSampler = if ($dwmPid -gt 0) { New-GpuEngineSampler $dwmPid } else { $null }

    $category = [System.Diagnostics.PerformanceCounterCategory]::new('GPU Engine')
    $counters = [System.Collections.Generic.Dictionary[string, object]]::new([StringComparer]::OrdinalIgnoreCase)
    $enumerateEvery = [Math]::Max(1, [int][Math]::Ceiling(5 / $sampleInterval))

    function Get-InstancePid([string]$name) {
        if ($name -match '^pid_(\d+)_') { return [int]$Matches[1] }
        return 0
    }

    function Get-InstanceType([string]$name) {
        if ($name -match 'engtype_([^#]+)') { return $Matches[1] }
        return ($name -split 'engtype_')[-1]
    }

    function Update-Counters {
        try {
            $names = @($category.GetInstanceNames())
        } catch {
            return $false
        }

        $wanted = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
        foreach ($name in $names) {
            $instancePid = Get-InstancePid $name
            if ($instancePid -eq 0) { continue }
            $type = Get-InstanceType $name
            $is3d = ($type -eq '3D')
            if ($instancePid -ne $ferrousPid -and -not $is3d) { continue }

            [void]$wanted.Add($name)
            if ($counters.ContainsKey($name)) { continue }

            $counter = $null
            try {
                $counter = [System.Diagnostics.PerformanceCounter]::new(
                    'GPU Engine', 'Utilization Percentage', $name, $true)
                [void]$counter.NextValue()   # prime: the first call has no delta
                $counters[$name] = [pscustomobject]@{
                    Counter = $counter
                    Pid     = $instancePid
                    Type    = $type
                    Is3D    = $is3d
                }
            } catch {
                if ($counter) { try { $counter.Dispose() } catch { } }
            }
        }

        foreach ($name in @($counters.Keys)) {
            if ($wanted.Contains($name)) { continue }
            try { $counters[$name].Counter.Dispose() } catch { }
            [void]$counters.Remove($name)
        }
        return $true
    }

    for ($i = 0; $i -lt $sampleCount; $i++) {
        Start-Sleep -Seconds $sampleInterval
        $ferrous = Read-GpuEngineSampler $ferrousSampler
        $dwmSample = if ($dwmSampler) { Read-GpuEngineSampler $dwmSampler } else { $null }
        $whole = Read-WholeGpu $ferrousPid

        $fields = @(
            (Get-Date).ToString('yyyy-MM-dd HH:mm:ss', $inv)
            $ferrous.Max3D.ToString('F2', $inv)
            $ferrous.Max.ToString('F2', $inv)
            ($(if ($dwmSample) { $dwmSample.Max3D } else { 0.0 })).ToString('F2', $inv)
            $(if ($whole.Available) { $whole.Percent.ToString('F0', $inv) } else { '' })
            $ferrous.Invalid
            $ferrous.Total
        )
        Add-Content -LiteralPath $out -Value ($fields -join ',')
    }

    Dispose-GpuEngineSampler $ferrousSampler
    if ($dwmSampler) { Dispose-GpuEngineSampler $dwmSampler }
}

# ---------------------------------------------------------------- key loop
$keysOn = -not $NoKeys
if ($keysOn) {
    try {
        if ([Console]::IsInputRedirected) { $keysOn = $false }
        else { [void][Console]::KeyAvailable }   # throws in hosts with no console
    } catch { $keysOn = $false }
}
if (-not $keysOn) {
    if ($NoKeys) {
        Write-Host "Keys disabled (-NoKeys); running until $MaxSeconds s (or Ctrl+C)."
    } else {
        Write-Host "Key input is not an interactive console; running until $MaxSeconds s (or Ctrl+C)."
    }
}

$jobErrors = @()
$stop = $false
try {
    while (-not $stop -and ((Get-Date) - $started).TotalSeconds -lt $MaxSeconds) {
        if ($keysOn) {
            try {
                while ([Console]::KeyAvailable) {
                    $k = [Console]::ReadKey($true)
                    switch ($k.Key) {
                        'I' { Add-Label 'idle' }
                        'H' { Add-Label 'hover' }
                        'D' { Add-Label 'drag' }
                        'C' { Add-Label 'click' }
                        'O' { Add-Label 'outside' }
                        'M' { Add-Mark }
                        'Q' { $stop = $true; break }
                        default { }
                    }
                    if ($stop) { break }
                }
            } catch {
                $keysOn = $false
                Write-Host "Key input stopped: $($_.Exception.Message)"
            }
        }
        if (-not $stop) { Start-Sleep -Milliseconds 100 }
    }
} finally {
    Stop-Job -Job $job -ErrorAction SilentlyContinue
    $jobErrors = @($job.ChildJobs | ForEach-Object { @($_.Error) } | Where-Object { $_ })
    Remove-Job -Job $job -Force -ErrorAction SilentlyContinue
}
$elapsed = ((Get-Date) - $started).TotalSeconds

# ---------------------------------------------------------------- read samples
$samples = @()
if (Test-Path -LiteralPath $sampleFile) {
    $samples = @(
        Get-Content -LiteralPath $sampleFile | ForEach-Object {
            $line = $_
            if ($line -notmatch '^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2},') { return }
            $f = $line -split ','
            if ($f.Count -lt 7) { return }   # partial line from a killed sampler
            [pscustomobject]@{
                Time       = [datetime]::ParseExact($f[0], 'yyyy-MM-dd HH:mm:ss', $inv)
                Ferrous3D  = [double]::Parse($f[1], $inv)
                FerrousMax = [double]::Parse($f[2], $inv)
                Dwm3D      = [double]::Parse($f[3], $inv)
                WholeGpu   = if ($f[4] -ne '') { [double]::Parse($f[4], $inv) } else { $null }
                Invalid    = [int]::Parse($f[5], $inv)
                Total      = [int]::Parse($f[6], $inv)
                Phase      = ''
                Rate       = $null
                Causes     = ''
            }
        }
    )
}

# ---------------------------------------------------------------- redraw rates
# The app's log clock is UTC (env_logger); sample timestamps are local.
$rates = @()
$logError = ''
$logExists = Test-Path -LiteralPath $logPath
if ($logExists) {
    try {
        $rates = @(
            Select-String -LiteralPath $logPath -Pattern '^\s*\[(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.\d+)?Z[^\]]*\]\s+UI redraws:\s+([\d.]+)/s(?:.*?\bcauses:\s*(.*))?$' |
                ForEach-Object {
                    $m = $_.Matches[0]
                    $utc = [datetime]::ParseExact($m.Groups[1].Value, 'yyyy-MM-ddTHH:mm:ss', $inv)
                    [pscustomobject]@{
                        Time   = [datetime]::SpecifyKind($utc, 'Utc').ToLocalTime()
                        Rate   = [double]::Parse($m.Groups[2].Value, $inv)
                        Causes = if ($m.Groups[3].Success) { $m.Groups[3].Value.Trim() } else { '' }
                    }
                } |
                Sort-Object Time
        )
    } catch {
        $logError = $_.Exception.Message
    }
}

# Last label at or before the sample. A 5 s log line describes the window that
# just ended, so attach it to the following samples for at most 6 s.
$labels = @($labels | Sort-Object Time)
$rateWindow = 6.0
foreach ($s in $samples) {
    $phase = 'start'
    foreach ($l in $labels) {
        if ($l.Time -le $s.Time) { $phase = $l.Label } else { break }
    }
    $s.Phase = $phase

    $rate = $rates | Where-Object { $_.Time -le $s.Time } | Select-Object -Last 1
    if ($rate -and ($s.Time - $rate.Time).TotalSeconds -le $rateWindow) {
        $s.Rate = $rate.Rate
        $s.Causes = $rate.Causes
    }
}

# ---------------------------------------------------------------- CSV
$csvFields = @(
    @{ n = 'time'; e = { $_.Time.ToString('HH:mm:ss') } }
    @{ n = 'phase'; e = { $_.Phase } }
    @{ n = 'ferrous3d'; e = { $_.Ferrous3D } }
    @{ n = 'ferrousAnyMax'; e = { $_.FerrousMax } }
    @{ n = 'dwm3d'; e = { $_.Dwm3D } }
    @{ n = 'wholeGpu'; e = { $_.WholeGpu } }
    @{ n = 'invalid'; e = { $_.Invalid } }
    @{ n = 'total'; e = { $_.Total } }
    @{ n = 'redraws'; e = { $_.Rate } }
    @{ n = 'causes'; e = { $_.Causes } }
)
$csvError = ''
try {
    if ($samples.Count -gt 0) {
        $samples | Select-Object $csvFields | Export-Csv -LiteralPath $Csv -Encoding utf8
    } else {
        Set-Content -LiteralPath $Csv -Value 'time,phase,ferrous3d,ferrousAnyMax,dwm3d,wholeGpu,invalid,total,redraws,causes'
    }
} catch {
    $csvError = $_.Exception.Message
}

# ---------------------------------------------------------------- summary
Write-Host ""
Write-Host ("Collected {0:N1} s / {1} samples (pid {2}, DWM {3})" -f $elapsed, $samples.Count, $ProcessId, $dwmId)
Write-ExecutableInfo $exeInfo
if (-not (Get-Process -Id $ProcessId -ErrorAction SilentlyContinue)) {
    Write-Host "Note: pid $ProcessId exited during the probe; later rows read 0."
}

if ($samples.Count -eq 0) {
    if ($jobErrors.Count -gt 0) {
        Write-Host "Sampler error: $(Shorten $jobErrors[0].ToString() 300)"
        Write-Host "GPU Engine counters may be unavailable (remote session, no WDDM adapter, or the job failed)."
    }
    Write-Host "No samples. Is Ferrous still running? Try again with -MaxSeconds 10."
} else {
    $byPhase = @{}
    $order = [System.Collections.Generic.List[string]]::new()
    foreach ($s in $samples) {
        if (-not $byPhase.ContainsKey($s.Phase)) {
            $byPhase[$s.Phase] = [System.Collections.Generic.List[object]]::new()
            $order.Add($s.Phase)
        }
        $byPhase[$s.Phase].Add($s)
    }

    $rows = foreach ($name in $order) {
        $v = @($byPhase[$name])
        $seen = @($v | Where-Object { $null -ne $_.Rate } | ForEach-Object { $_.Rate })
        [pscustomobject]@{
            Phase      = $name
            Samples    = $v.Count
            '3D avg'   = [Math]::Round((($v | Measure-Object -Property Ferrous3D -Average).Average), 1)
            '3D max'   = [Math]::Round((($v | Measure-Object -Property Ferrous3D -Maximum).Maximum), 1)
            'DWM avg'  = [Math]::Round((($v | Measure-Object -Property Dwm3D -Average).Average), 1)
            'Whole avg' = [Math]::Round((($v | Where-Object { $null -ne $_.WholeGpu } | Measure-Object -Property WholeGpu -Average).Average), 1)
            'Discarded' = (($v | Measure-Object -Property Invalid -Sum).Sum)
            'Redraws/s' = if ($seen.Count -gt 0) { [Math]::Round((($seen | Measure-Object -Average).Average), 1) } else { $null }
        }
    }
    $rows | Format-Table -AutoSize | Out-String | Write-Host

    # A run that cannot measure is not a PASS: > 5 % discarded engine samples means the
    # per-process figure cannot be trusted (whole-GPU nvidia-smi is the fallback when the app is
    # the only non-system GPU process).
    $discarded = 0
    $engineSamples = 0
    foreach ($s in $samples) { $discarded += $s.Invalid; $engineSamples += $s.Total }
    $invalidPct = if ($engineSamples -gt 0) { 100.0 * $discarded / $engineSamples } else { 100.0 }
    $validityStatus = if ($invalidPct -le 5.0) { 'PASS' } elseif ($gpuInfo.OnlyUserApp) { 'WARN (whole-GPU fallback)' } else { 'FAIL' }
    Write-Host ("Counter validity: {0} - discarded {1} of {2} engine samples ({3:N1} %)" -f $validityStatus, $discarded, $engineSamples, $invalidPct)
    $wholeSeen = @($samples | Where-Object { $null -ne $_.WholeGpu } | ForEach-Object { $_.WholeGpu })
    if ($wholeSeen.Count -gt 0) {
        Write-Host ("Whole-GPU nvidia-smi: mean {0:N1} %, max {1:N0} % ({2} samples)" -f
            ($wholeSeen | Measure-Object -Average).Average, ($wholeSeen | Measure-Object -Maximum).Maximum, $wholeSeen.Count)
    }
    Write-Host ("GPU method: {0}" -f (Select-GpuMethod $gpuInfo))
    Write-Host ("Other GPU processes: {0}" -f (Format-OtherGpuProcesses $gpuInfo))

    foreach ($name in $order) {
        $cause = ($byPhase[$name] | Where-Object { $_.Causes } | Select-Object -Last 1).Causes
        if ($cause) { Write-Host ("  {0,-7} causes: {1}" -f $name, (Shorten $cause 110)) }
    }
    if ($marks.Count -gt 0) {
        $markTimes = ($marks | ForEach-Object { $_.ToString('HH:mm:ss') }) -join ', '
        Write-Host ("  marks: {0}" -f $markTimes)
    }

    Write-Host ""
    Write-Host "Hottest seconds (Ferrous 3D):"
    $matched = @($samples | Where-Object { $null -ne $_.Rate })
    if ($order.Count -le 1 -and $matched.Count -gt 0) {
        Write-Host ("  overall app redraws: {0:N1}/s over {1} of {2} samples" -f `
            (($matched | Measure-Object -Property Rate -Average).Average), $matched.Count, $samples.Count)
    }
    $samples | Sort-Object Ferrous3D -Descending | Select-Object -First 5 | ForEach-Object {
        $redraws = if ($null -ne $_.Rate) { '{0:N1}/s' -f $_.Rate } else { '-' }
        Write-Host ("  {0}  {1,-7}  3D {2,5:N1}%  DWM {3,4:N1}%  redraws {4,8}  {5}" -f `
            $_.Time.ToString('HH:mm:ss'), $_.Phase, $_.Ferrous3D, $_.Dwm3D, $redraws,
            (Shorten $_.Causes 70))
    }
}

if ($logError) {
    Write-Host ""
    Write-Host "Could not read $logPath : $logError"
} elseif (-not $logExists) {
    Write-Host ""
    Write-Host "No log at $logPath. Start Ferrous with FERROUS_PERF_LOG=1 (or pass -Launch),"
    Write-Host "or pass -ConfigDir if the app uses an isolated config."
} elseif ($rates.Count -eq 0) {
    Write-Host ""
    Write-Host "No UI redraw lines in $logPath. Start Ferrous with FERROUS_PERF_LOG=1"
    Write-Host "(or pass -Launch) to see whether it is drawing at its cap and why."
} elseif ($samples.Count -gt 0 -and -not ($samples | Where-Object { $null -ne $_.Rate })) {
    $lastRate = $rates[-1]
    Write-Host ""
    Write-Host ("Found {0} UI redraw lines, but none within {1:N0} s of a sample. The last was" -f $rates.Count, $rateWindow)
    Write-Host ("{0} at {1:N1}/s. The app logs every 5 s only while the window draws;" -f $lastRate.Time.ToString('HH:mm:ss'), $lastRate.Rate)
    Write-Host "check that Ferrous is visible and was started with FERROUS_PERF_LOG=1."
}

Write-Host ""
if ($csvError) {
    Write-Host "CSV not written ($Csv): $csvError"
} else {
    Write-Host "CSV: $Csv"
}
Remove-Item -LiteralPath $sampleFile, $phaseFile -ErrorAction SilentlyContinue
