# Ferrous Studio classic app -- idle proof and the price of a moving mouse.
#
# One run answers two questions the polish ledger (docs/archive/POLISH-LEDGER.md section 3) asks:
#   1. is the app idle when nothing happens? (idle-closed, expected 0.0 % GPU)
#   2. what does a moving mouse cost? (idle-open -> mouse-sweep)
#
# Three phases, per-process counters only (no card-wide numbers). The first two differ by exactly one
# boolean (the preview switch); the third is the same idle-open window with the cursor moving:
#   idle-closed  launch with the live preview off, settle 20 s, sample 20 s
#   idle-open    launch with the live preview on (the app default), settle 20 s, sample 20 s
#   mouse-sweep  the same idle-open window, cursor driven across its client rect for 20 s
#
# How "preview closed" is done: the classic app has NO command-line switch for the preview or the
# dock layout (app/src/main.rs only understands --scan-vst3), and Layout::ensure_preview puts a
# canvas back on screen whenever none is open, so a dock cannot be launched closed. The app's own
# switch is Settings > UI > "Show the live preview" (ui.preview_enabled in the active profile),
# which sync_preview_config turns into PreviewConfig { enabled: false }: no preview target, no
# compose. This tool therefore clones the active profile into <OutDir>\config\<phase>, sets
# preview_enabled there, and launches with FERROUS_CONFIG_DIR. The operator's %APPDATA% profile is
# never modified. setup_done/tour_done are forced true in the clone so the first-run wizard never
# draws during a measurement. Without a readable profile the clone is a minimal profile with the
# same two switches (empty scene; the numbers still show UI + preview cost, not source capture).
#
# The mouse: SetCursorPos() is called on a ~1 ms cadence (1000 Hz, the owner's mouse) along a
# Lissajous path over the window's client rect, so every dock is crossed. The measured calls/s is
# reported. The cursor position is saved and restored in a finally block.
#
# Per 1 s sample: per-process GPU (sum of \GPU Engine(*)\Utilization Percentage over every engine
# instance whose pid_<n> matches -- the sum is what showed 3.9 % against 0.0 %), the same sum for
# DWM as context, process CPU % (TotalProcessorTime delta / cores), working set MB. With
# FERROUS_PERF_LOG=1 (set for every phase) the app log's 5 s lines are parsed too: UI redraws/s,
# preview uploads/s, engine fps, "main canvas rendered", compose passes/frame and readbacks/frame.
# Log lines written during settling are excluded by reading only the bytes appended after each
# phase's sample window starts.
#
# Output (always):
#   <OutDir>\idle.json   ferrous.idle v1: exe, plan, per-phase stats, deltas, gates, verdict
#   <OutDir>\idle.md     the human summary (same numbers) with the exact command
#   <OutDir>\samples.csv every sample, all phases, one row per second
# A setup failure writes the same two files with verdict SETUP and the error in them.
# The cloned phase configs (and with them the per-phase app logs) are deleted unless -Keep; they
# contain a copy of the operator's profile, including the stream key, so they are never kept by
# default (not even on a failure).
#
# Gates:
#   idle-closed GPU mean <= 0.25 %      PASS          (the ledger's target: 0.0 %)
#                          <= 1.0 %     WARN
#                          >  1.0 %     FAIL
#   gpu counters readable               setup         (GPU Engine category / instance enumeration)
#   the run completes (app alive)       setup         (a mid-run exit writes idle.md with the error)
#   window focused in each phase        WARN          (an unfocused preview caps at 30 fps)
#   pointer calls/s in the sweep < 200  WARN          (SetCursorPos loop was slowed)
#   idle-open - idle-closed, sweep - idle-open      INFO, printed and in idle.json/md
#
# Refuses to run while another ferrous.exe is live (its frames would land on the same GPU and, with
# the same window title, confuse the foreground check), or while another idle-probe holds its lock.
#
# Usage:
#   pwsh -File tools/idle-probe.ps1 -DryRun
#   pwsh -File tools/idle-probe.ps1
#   pwsh -File tools/idle-probe.ps1 -Minutes 2 -OutDir D:\perf\idle -Keep
#   pwsh -File tools/idle-probe.ps1 -Exe "D:\FerrousStudio-Pins\1.1.6\ferrous.exe"
#   pwsh -File tools/idle-probe.ps1 -SelfTest
#
# -Minutes is the sampled time for ALL THREE phases together (default 1 -> 20 s each); settling
# (20 s per launch) is on top. -SelfTest exercises the counter path against this PowerShell process
# and DWM (a positive control), checks the profile rewrite in a temporary clone, and launches nothing.
#
# Exit codes: 0 PASS, 1 WARN, 2 FAIL (a gate), 3 setup (exe/counters/window), 4 refused.

#Requires -Version 7.0

[CmdletBinding()]
param(
    # The classic app. Relative paths resolve against the repo root.
    [string]$Exe = "target\release\ferrous.exe",

    # Sampled seconds for all three phases together: per-phase seconds = Minutes * 60 / 3.
    [ValidateRange(0.25, 720)][double]$Minutes = 1,

    # Artifact folder. Empty = a fresh %TEMP%\ferrous-idle-probe-<stamp>.
    [string]$OutDir = "",

    # Settle after the window appears, before sampling, per launch (the engine, fonts, GPU device
    # and any update check finish here).
    [ValidateRange(5, 300)][int]$SettleSeconds = 20,

    # Keep the cloned phase configs and their per-phase app logs. Off by default because the
    # clone includes the profile's stream key; idle.json/idle.md/samples.csv are always kept.
    [switch]$Keep,

    # Print the resolved plan, the three launch command lines and the gates. Executes nothing and
    # writes nothing.
    [switch]$DryRun,

    # Profile to clone for each phase. Empty = the app's own config dir (%APPDATA%\Ferrous Studio,
    # or FERROUS_CONFIG_DIR if it is set in this shell).
    [string]$ConfigDir = "",

    # Validate the counter path only: sample this PowerShell process (PID filter) and DWM (positive
    # control) twice, one second apart, then exit. It also clones the profile into %TEMP% to prove
    # the preview switch rewrite, then deletes the clone. Never launches the app.
    [switch]$SelfTest
)

$ErrorActionPreference = "Stop"
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

# The real top-level window: the tray wrapper makes Process.MainWindowHandle the 0x0 helper.
. (Join-Path $PSScriptRoot "lib\window.ps1")
# GPU sampling: status-checked per-engine counters, re-enumerated every sample, plus whole-GPU
# nvidia-smi. See the header of lib/gpu.ps1 for why both are reported.
. (Join-Path $PSScriptRoot "lib\gpu.ps1")

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$script:Checks = [System.Collections.Generic.List[object]]::new()
$script:Fail = 0
$script:Warn = 0
$script:Apps = [System.Collections.Generic.List[object]]::new()
$script:LockPath = Join-Path ([IO.Path]::GetTempPath()) "ferrous-idle-probe.lock"
$script:SavedCursor = $null
$script:WholeSeries = $null
$script:WholeInfo = $null
$script:OldPerfLog = $null
$script:OldConfigDir = $null

# ---------------------------------------------------------------- helpers

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Get-FullPath([string]$Path, [string]$Base = "") {
    if ([IO.Path]::IsPathRooted($Path)) { return [IO.Path]::GetFullPath($Path) }
    if (-not $Base) { $Base = (Get-Location).Path }
    return [IO.Path]::GetFullPath((Join-Path $Base $Path))
}

function Round3($Value) {
    if ($null -eq $Value) { return $null }
    return [Math]::Round([double]$Value, 3)
}

function Format-Num($Value, [string]$Format = "{0:F2}") {
    if ($null -eq $Value) { return "n/a" }
    return ($Format -f [double]$Value)
}

function Quote-Arg([string]$Value) {
    if ($Value -match '[\s"]') { return '"' + ($Value -replace '"', '\"') + '"' }
    return $Value
}

function Add-Check([string]$Name, [string]$Status, [string]$Detail) {
    $line = "{0,-6} {1,-30} {2}" -f $Status, $Name, $Detail
    $script:Checks.Add([pscustomobject]@{ name = $Name; status = $Status; detail = $Detail })
    $color = switch ($Status) {
        "PASS" { "Gray" }
        "INFO" { "Gray" }
        "WARN" { "Yellow" }
        default { "Red" }
    }
    Write-Host $line -ForegroundColor $color
    if ($Status -eq "FAIL") { $script:Fail = 1 }
    if ($Status -eq "WARN") { $script:Warn = 1 }
}

function Write-SetupFailure([string]$Message, [string]$Verdict = "SETUP") {
    if (-not $OutDir) { return }
    try {
        New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
        $doc = [ordered]@{
            schema     = "ferrous.idle"
            version    = 1
            capturedAt = (Get-Date).ToString("o")
            exe        = $ExePath
            outDir     = $OutDir
            verdict    = $Verdict
            error      = $Message
            plan       = [ordered]@{
                minutes       = $Minutes
                phaseSeconds  = $phaseSeconds
                settleSeconds = $SettleSeconds
                configSource  = $ConfigDir
            }
        }
        [IO.File]::WriteAllText((Join-Path $OutDir "idle.json"), (($doc | ConvertTo-Json -Depth 10) + "`n"), $Utf8NoBom)
        $text = @"
# Idle probe — $($Verdict.ToLower())

RESULT=$Verdict

$Message

No numbers were taken. idle.json beside this file has the same error. Re-run with ``-Keep`` to keep
the phase configs and their app logs, and ``-DryRun`` to see the plan without launching.
"@
        [IO.File]::WriteAllText((Join-Path $OutDir "idle.md"), $text, $Utf8NoBom)
    } catch { }
}

function Exit-Setup([string]$Message) {
    Write-Host ""
    Write-Host ("RESULT=SETUP  {0}" -f $Message) -ForegroundColor Yellow
    Write-SetupFailure $Message
    Write-Host "exit code: 3"
    exit 3
}

# A measurement that cannot be trusted (the app's window was never a real rectangle): the run is a
# FAIL, not a silent pass and not an infrastructure SETUP.
function Exit-RunFail([string]$Message) {
    Add-Check "window client" "FAIL" $Message
    Write-SetupFailure $Message "FAIL"
    Write-Host ""
    Write-Host ("RESULT=FAIL  {0}" -f $Message) -ForegroundColor Red
    Write-Host "exit code: 2"
    exit 2
}

function Get-Stats($Values) {
    $values2 = @($Values | Where-Object { $null -ne $_ } | ForEach-Object { [double]$_ })
    if ($values2.Count -eq 0) { return $null }
    $sorted = @($values2 | Sort-Object)
    $n = $sorted.Count
    $median = if ($n % 2 -eq 1) {
        $sorted[[int][Math]::Floor(($n - 1) / 2)]
    } else {
        ($sorted[($n / 2) - 1] + $sorted[$n / 2]) / 2.0
    }
    $p95Index = [Math]::Min($n - 1, [Math]::Max(0, [int][Math]::Ceiling($n * 0.95) - 1))
    return [ordered]@{
        samples = $n
        mean    = Round3 (($values2 | Measure-Object -Average).Average)
        median  = Round3 $median
        min     = Round3 $sorted[0]
        max     = Round3 $sorted[$n - 1]
        p95     = Round3 $sorted[$p95Index]
    }
}

# ---------------------------------------------------------------- native

$nativeSource = @'
using System;
using System.Runtime.InteropServices;

public static class FerrousIdleNative
{
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    [StructLayout(LayoutKind.Sequential)]
    public struct POINT { public int X, Y; }

    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT point);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT point);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int command);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint attach, uint attachTo, bool attachFlag);
    [DllImport("user32.dll")] public static extern void keybd_event(byte virtualKey, byte scan, uint flags, UIntPtr extraInfo);
}
'@

if (-not ("FerrousIdleNative" -as [type])) {
    Add-Type -TypeDefinition $nativeSource -Language CSharp
}

function Get-ClientScreenRect([IntPtr]$Handle) {
    $client = New-Object FerrousIdleNative+RECT
    if (-not [FerrousIdleNative]::GetClientRect($Handle, [ref]$client)) {
        throw "GetClientRect failed for window $Handle"
    }
    $origin = New-Object FerrousIdleNative+POINT
    $origin.X = 0
    $origin.Y = 0
    [void][FerrousIdleNative]::ClientToScreen($Handle, [ref]$origin)
    return [pscustomobject]@{
        Left   = $origin.X
        Top    = $origin.Y
        Right  = $origin.X + ($client.Right - $client.Left)
        Bottom = $origin.Y + ($client.Bottom - $client.Top)
        Width  = $client.Right - $client.Left
        Height = $client.Bottom - $client.Top
    }
}

function Save-Cursor {
    $p = New-Object FerrousIdleNative+POINT
    if ([FerrousIdleNative]::GetCursorPos([ref]$p)) {
        return [pscustomobject]@{ X = $p.X; Y = $p.Y }
    }
    return $null
}

function Restore-Cursor($Point) {
    if ($null -ne $Point) {
        [void][FerrousIdleNative]::SetCursorPos($Point.X, $Point.Y)
    }
}

function Test-PointInRect([int]$X, [int]$Y, $Rect, [int]$Margin = 0) {
    return ($X -ge ($Rect.Left - $Margin) -and $X -le ($Rect.Right + $Margin) -and
        $Y -ge ($Rect.Top - $Margin) -and $Y -le ($Rect.Bottom + $Margin))
}

# Bring the app forward for real. SetForegroundWindow() alone fails when the probe was started from a
# background console (Windows' foreground lock), which would cap the preview at 30 fps and make the
# idle-open / sweep numbers describe a window the app thinks is hidden. Tries the raise, an ALT tap
# (the documented input-unlock) and a thread-input attach, in that order.
function Set-AppForeground([IntPtr]$Handle) {
    [void][FerrousIdleNative]::ShowWindow($Handle, 9)          # SW_RESTORE
    [void][FerrousIdleNative]::SetWindowPos($Handle, [IntPtr](-1), 0, 0, 0, 0, 0x0043)  # TOPMOST, NOMOVE|NOSIZE|SHOWWINDOW
    [void][FerrousIdleNative]::SetWindowPos($Handle, [IntPtr](-2), 0, 0, 0, 0, 0x0043)  # NOTOPMOST
    [void][FerrousIdleNative]::SetForegroundWindow($Handle)
    Start-Sleep -Milliseconds 150
    if ([FerrousIdleNative]::GetForegroundWindow() -eq $Handle) { return $true }

    [FerrousIdleNative]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)   # ALT down
    [FerrousIdleNative]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)   # ALT up
    [void][FerrousIdleNative]::SetForegroundWindow($Handle)
    Start-Sleep -Milliseconds 150
    if ([FerrousIdleNative]::GetForegroundWindow() -eq $Handle) { return $true }

    $foreground = [FerrousIdleNative]::GetForegroundWindow()
    $foregroundPid = [uint32]0
    $foregroundThread = [FerrousIdleNative]::GetWindowThreadProcessId($foreground, [ref]$foregroundPid)
    $ourThread = [FerrousIdleNative]::GetCurrentThreadId()
    if ($foregroundThread -ne 0 -and $foregroundThread -ne $ourThread) {
        [void][FerrousIdleNative]::AttachThreadInput($ourThread, $foregroundThread, $true)
        [void][FerrousIdleNative]::SetForegroundWindow($Handle)
        [void][FerrousIdleNative]::AttachThreadInput($ourThread, $foregroundThread, $false)
    }
    Start-Sleep -Milliseconds 150
    return ([FerrousIdleNative]::GetForegroundWindow() -eq $Handle)
}

# A point on the same monitor that is never inside the app's client rect, so phases 1-2 are measured
# with the pointer away from the UI (a stationary pointer over a dock is not "nothing happening").
function Get-ParkPoint($Rect) {
    $w = [FerrousIdleNative]::GetSystemMetrics(0)
    $h = [FerrousIdleNative]::GetSystemMetrics(1)
    if ($w -le 0) { $w = 1920 }
    if ($h -le 0) { $h = 1080 }
    $candidates = @(
        @(5, 5),
        @(($w - 5), ($h - 5)),
        @(($w - 5), 5),
        @(5, ($h - 5)),
        @([Math]::Min($w - 5, $Rect.Right + 60), $Rect.Top + 10),
        @([Math]::Max(5, $Rect.Left - 60), $Rect.Top + 10)
    )
    foreach ($p in $candidates) {
        if ($p[0] -lt 0 -or $p[1] -lt 0) { continue }
        if (-not (Test-PointInRect $p[0] $p[1] $Rect 20)) { return $p }
    }
    return @(($w - 5), ($h - 5))
}

# ---------------------------------------------------------------- GPU counters
# The sampler itself is lib/gpu.ps1: one PerformanceCounter per GPU Engine instance path, the
# instance set re-enumerated on every sample, and every sample validated (provider rejection, short
# delta window, value outside 0..100) and counted as invalid when discarded. The old summed
# `Get-Counter '\GPU Engine(*)'` reading is gone: when its instances churned it returned 88 % for a
# second and 99 % for 4 % of work (docs/archive/wip/perf/IDLE-PROBE.md, "Counter validity").
# A whole-GPU nvidia-smi series runs beside it (Start-WholeGpuSeries).

function New-GpuCounterSet([int]$ProcessId, [string]$Label) {
    return (New-GpuEngineSampler $ProcessId)
}

function Update-GpuCounterSet($Set) {
    return [void](Update-GpuEngineSampler $Set)
}

function Read-GpuCounterSet($Set) {
    return (Read-GpuEngineSampler $Set)
}

function Dispose-GpuCounterSet($Set) {
    Dispose-GpuEngineSampler $Set
}

# ---------------------------------------------------------------- whole-GPU series
# nvidia-smi cannot be called from the sampling loop without stalling a pointer sweep, so it runs
# in a job at 1 Hz and the phase stats are taken from its rows inside the phase's sample window.

function Start-WholeGpuSeries([string]$Directory) {
    $exe = Get-NvidiaSmiPath
    if (-not $exe) { return $null }
    $csv = Join-Path $Directory "whole-gpu.csv"
    if (Test-Path -LiteralPath $csv) { Remove-Item -LiteralPath $csv -Force }
    $job = Start-Job -ArgumentList $exe, $csv -ScriptBlock {
        param($smi, $out)
        'ticks,util,encoder' | Set-Content -LiteralPath $out
        while ($true) {
            $util = ''; $enc = ''
            try {
                $line = @(& $smi --query-gpu=utilization.gpu,utilization.encoder --format=csv,noheader,nounits 2>$null | Select-Object -First 1)
                if ($line -and $line[0]) {
                    $f = @($line[0] -split ',' | ForEach-Object { $_.Trim() })
                    if ($f.Count -ge 2) { $util = $f[0]; $enc = $f[1] }
                }
            } catch { }
            if ($util -ne '') {
                try {
                    Add-Content -LiteralPath $out -Value ("{0},{1},{2}" -f [DateTime]::UtcNow.Ticks, $util, $enc)
                } catch { }
            }
            Start-Sleep -Milliseconds 1000
        }
    }
    Start-Sleep -Milliseconds 400
    return [pscustomobject]@{ Job = $job; Csv = $csv; Available = $true }
}

function Stop-WholeGpuSeries($Series) {
    if ($null -eq $Series) { return }
    try { Stop-Job -Job $Series.Job -ErrorAction SilentlyContinue } catch { }
    try { Remove-Job -Job $Series.Job -Force -ErrorAction SilentlyContinue } catch { }
}

function Read-WholeGpuSeries($Series) {
    if ($null -eq $Series -or -not (Test-Path -LiteralPath $Series.Csv)) { return @() }
    $rows = [System.Collections.Generic.List[object]]::new()
    foreach ($line in @(Get-Content -LiteralPath $Series.Csv -ErrorAction SilentlyContinue)) {
        if (-not $line -or $line -match '^ticks') { continue }
        $f = @($line -split ',')
        if ($f.Count -lt 2) { continue }
        $ticks = 0L
        if (-not [long]::TryParse($f[0], [ref]$ticks)) { continue }
        $util = 0.0
        if (-not [double]::TryParse($f[1], [Globalization.NumberStyles]::Float, $inv, [ref]$util)) { continue }
        $rows.Add([pscustomobject]@{ At = [datetime]::new($ticks, [DateTimeKind]::Utc); Percent = $util })
    }
    return $rows
}

function Get-WholeGpuStats($Series, [datetime]$From, [datetime]$To) {
    $all = @(Read-WholeGpuSeries $Series)
    $in = @($all | Where-Object { $_.At -ge $From -and $_.At -le $To })
    if ($in.Count -eq 0) { return $null }
    return (Get-Stats ($in | ForEach-Object { $_.Percent }))
}

function Get-LatestWholeGpu($Series) {
    $all = @(Read-WholeGpuSeries $Series)
    if ($all.Count -eq 0) { return $null }
    return $all[$all.Count - 1]
}

# ---------------------------------------------------------------- process sampler

function New-ProcessSampler([int]$ProcessId, [string]$Label) {
    $process = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if (-not $process) { return $null }
    $cpu = 0.0
    try { $cpu = [double]$process.TotalProcessorTime.TotalSeconds } catch { }
    $set = New-GpuCounterSet $ProcessId $Label
    [void](Update-GpuCounterSet $set)
    return [pscustomobject]@{
        Process   = $process
        Gpu       = $set
        CpuSeconds = $cpu
        At        = [datetime]::UtcNow
        Reads     = 0
        Label     = $Label
    }
}

function Read-ProcessSample($Sampler) {
    if ($null -eq $Sampler) { return $null }
    $process = $Sampler.Process
    try { $process.Refresh() } catch { return $null }
    if ($process.HasExited) { return $null }

    $now = [datetime]::UtcNow
    $cpu = [double]$process.TotalProcessorTime.TotalSeconds
    $dt = ($now - $Sampler.At).TotalSeconds
    $cpuPct = $null
    if ($dt -gt 0.05) {
        $cpuPct = (($cpu - $Sampler.CpuSeconds) / $dt) / [Environment]::ProcessorCount * 100.0
        if ($cpuPct -lt 0) { $cpuPct = 0.0 }
    }
    $Sampler.CpuSeconds = $cpu
    $Sampler.At = $now
    $Sampler.Reads++
    # Read-GpuCounterSet re-enumerates the instance set on every call: a churned engine path is
    # dropped/primed there, which is what keeps an invalid delta out of the sum.
    $gpu = Read-GpuCounterSet $Sampler.Gpu
    $ws = $null
    try { $ws = [Math]::Round($process.WorkingSet64 / 1MB, 2) } catch { }

    return [pscustomobject]@{
        At         = $now
        GpuPct     = [Math]::Round($gpu.Sum, 3)
        GpuMaxPct  = [Math]::Round($gpu.Max, 3)
        GpuEngines = $gpu.Engines
        GpuInvalid = $gpu.Invalid
        GpuSamples = $gpu.Total
        CpuPct     = if ($null -ne $cpuPct) { [Math]::Round($cpuPct, 3) } else { $null }
        WsMb       = $ws
        Available  = $gpu.Available
    }
}

# ---------------------------------------------------------------- exe info

function Get-FileInfo([string]$Path) {
    $version = "unknown"
    $size = $null
    $hash = "unknown"
    if ($Path -and (Test-Path -LiteralPath $Path)) {
        try {
            $file = Get-Item -LiteralPath $Path
            $size = $file.Length
            if ($file.VersionInfo.FileVersion) { $version = $file.VersionInfo.FileVersion }
        } catch { }
        try { $hash = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash } catch { }
    }
    return [ordered]@{ path = $Path; version = $version; size = $size; sha256 = $hash }
}

# ---------------------------------------------------------------- config clone

function ConvertTo-SafeName([string]$Name) {
    if (-not $Name) { return "Default" }
    $chars = foreach ($c in $Name.Trim().ToCharArray()) {
        if ('<>:"/\|?*'.Contains($c) -or [char]::IsControl($c)) { "_" } else { [string]$c }
    }
    $clean = (-join $chars).TrimEnd('.', ' ')
    if (-not $clean) { return "Untitled" }
    return $clean
}

function Get-ActiveProfileName([string]$Root) {
    $active = Join-Path $Root "active.json"
    if (Test-Path -LiteralPath $active) {
        try {
            $doc = Get-Content -LiteralPath $active -Raw | ConvertFrom-Json -ErrorAction Stop
            if ($doc.profile) { return [string]$doc.profile }
        } catch { }
    }
    return "Default"
}

function Set-ProfileUiSwitch($ProfileDocument, [string]$Name, $Value) {
    if ($null -eq $ProfileDocument.ui -or $ProfileDocument.ui -isnot [pscustomobject]) {
        $ProfileDocument | Add-Member -Force -NotePropertyName ui -NotePropertyValue ([pscustomobject]@{})
    }
    $ProfileDocument.ui | Add-Member -Force -NotePropertyName $Name -NotePropertyValue $Value
}

function Copy-PhaseConfig([string]$Source, [string]$Dest, [bool]$PreviewEnabled) {
    $profilesDir = Join-Path $Dest "profiles"
    $collectionsDir = Join-Path $Dest "collections"
    New-Item -ItemType Directory -Path $profilesDir, $collectionsDir -Force | Out-Null

    $profileName = "Default"
    if (Test-Path -LiteralPath $Source) {
        $profileName = Get-ActiveProfileName $Source
        foreach ($kind in @("profiles", "collections")) {
            $from = Join-Path $Source $kind
            if (-not (Test-Path -LiteralPath $from)) { continue }
            foreach ($file in @(Get-ChildItem -LiteralPath $from -File -Filter "*.json" -ErrorAction SilentlyContinue)) {
                Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $Dest "$kind\$($file.Name)") -Force
            }
        }
        $activePath = Join-Path $Source "active.json"
        if (Test-Path -LiteralPath $activePath) {
            Copy-Item -LiteralPath $activePath -Destination (Join-Path $Dest "active.json") -Force
        }
    }

    $safe = ConvertTo-SafeName $profileName
    $profilePath = Join-Path $profilesDir "$safe.json"
    if (-not (Test-Path -LiteralPath $profilePath)) {
        $fallback = Join-Path $profilesDir "Default.json"
        if (Test-Path -LiteralPath $fallback) {
            $profilePath = $fallback
        } else {
            $profilePath = Join-Path $profilesDir "Default.json"
            $seed = [ordered]@{
                ui = [ordered]@{
                    preview_enabled = $PreviewEnabled
                    setup_done      = $true
                    tour_done       = $true
                }
            }
            [IO.File]::WriteAllText($profilePath, (($seed | ConvertTo-Json -Depth 10) + "`n"), $Utf8NoBom)
        }
    }

    $doc = $null
    try { $doc = Get-Content -LiteralPath $profilePath -Raw | ConvertFrom-Json -ErrorAction Stop } catch { $doc = $null }
    if ($null -eq $doc) {
        $doc = [pscustomobject]@{ ui = [pscustomobject]@{} }
    }
    Set-ProfileUiSwitch $doc "preview_enabled" $PreviewEnabled
    Set-ProfileUiSwitch $doc "setup_done" $true
    Set-ProfileUiSwitch $doc "tour_done" $true
    [IO.File]::WriteAllText($profilePath, (($doc | ConvertTo-Json -Depth 100) + "`n"), $Utf8NoBom)

    return [ordered]@{
        dir            = $Dest
        source         = $Source
        profile        = $profileName
        profilePath    = $profilePath
        previewEnabled = $PreviewEnabled
    }
}

# ---------------------------------------------------------------- app log

function Get-LogOffset([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return [long]0 }
    try { return [long](Get-Item -LiteralPath $Path).Length } catch { return [long]0 }
}

function Read-BytesFrom([string]$Path, [long]$Offset) {
    if (-not (Test-Path -LiteralPath $Path)) { return "" }
    try {
        $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read,
            ([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
        try {
            if ($stream.Length -le $Offset) { return "" }
            [void]$stream.Seek($Offset, [IO.SeekOrigin]::Begin)
            $buffer = New-Object byte[] ($stream.Length - $Offset)
            $read = 0
            while ($read -lt $buffer.Length) {
                $n = $stream.Read($buffer, $read, $buffer.Length - $read)
                if ($n -le 0) { break }
                $read += $n
            }
            return [Text.Encoding]::UTF8.GetString($buffer, 0, $read)
        } finally { $stream.Dispose() }
    } catch {
        return ""
    }
}

function Read-LogWindow([string]$Path, [long]$Offset) {
    $text = Read-BytesFrom $Path $Offset
    $ui = @(); $uploads = @(); $mbps = @(); $fps = @(); $main = @()
    $compose = @(); $readbacks = @(); $bgra = @()
    $lines = 0
    if ($text) {
        foreach ($line in ($text -split "`r?`n")) {
            if (-not $line.Trim()) { continue }
            $lines++
            if ($line -match 'UI redraws:\s*([\d.]+)/s') { $ui += [double]$Matches[1] }
            if ($line -match 'program preview:\s*([\d.]+)\s*uploads/s,\s*([\d.]+)\s*MB/s') {
                $uploads += [double]$Matches[1]
                $mbps += [double]$Matches[2]
            }
            if ($line -match 'perf:\s*([\d.]+)\s*fps') { $fps += [double]$Matches[1] }
            if ($line -match 'main canvas rendered\s*([\d.]+)%') { $main += [double]$Matches[1] }
            if ($line -match 'pipe/frame:.*?compose passes\s+([\d.]+)') { $compose += [double]$Matches[1] }
            if ($line -match 'readbacks\s+([\d.]+)\s*\(bgra\s+([\d.]+)\)') {
                $readbacks += [double]$Matches[1]
                $bgra += [double]$Matches[2]
            }
        }
    }
    return [ordered]@{
        lines                 = $lines
        redrawLines           = $ui.Count
        perfLines             = $fps.Count
        previewLines          = $uploads.Count
        uiRedrawsPerSec       = Get-Stats $ui
        previewUploadsPerSec  = Get-Stats $uploads
        previewMBps           = Get-Stats $mbps
        engineFps             = Get-Stats $fps
        mainCanvasPct         = Get-Stats $main
        composePassesPerFrame = Get-Stats $compose
        readbacksPerFrame     = Get-Stats $readbacks
        bgraReadbacksPerFrame = Get-Stats $bgra
    }
}

# ---------------------------------------------------------------- phases

function Start-MeasuredInstance([string]$Name, [string]$Label, [bool]$Preview) {
    $config = Copy-PhaseConfig -Source $ConfigDir -Dest (Join-Path $OutDir "config\$Name") -PreviewEnabled $Preview
    $logPath = Join-Path $config.dir "ferrous-studio.log"

    # A silent rewrite failure would make phase 1 a second idle-open; check the file the app will read.
    $check = $null
    $checkError = ""
    try {
        $check = Get-Content -LiteralPath $config.profilePath -Raw | ConvertFrom-Json -ErrorAction Stop
    } catch { $checkError = $_.Exception.Message }
    if ($null -eq $check -or $null -eq $check.ui) {
        Exit-Setup ("could not read the cloned profile {0}{1}" -f
            $config.profilePath, $(if ($checkError) { ": $checkError" } else { "" }))
    }
    if ($check.ui.preview_enabled -ne $Preview) {
        Exit-Setup ("the cloned profile did not take preview_enabled={0}: {1}" -f $Preview, $config.profilePath)
    }

    $script:OldPerfLog = [Environment]::GetEnvironmentVariable("FERROUS_PERF_LOG", "Process")
    $script:OldConfigDir = [Environment]::GetEnvironmentVariable("FERROUS_CONFIG_DIR", "Process")
    try {
        [Environment]::SetEnvironmentVariable("FERROUS_PERF_LOG", "1", "Process")
        [Environment]::SetEnvironmentVariable("FERROUS_CONFIG_DIR", $config.dir, "Process")
        $process = Start-Process -FilePath $ExePath -WorkingDirectory (Split-Path -Parent $ExePath) -PassThru
    } finally {
        [Environment]::SetEnvironmentVariable("FERROUS_PERF_LOG", $script:OldPerfLog, "Process")
        [Environment]::SetEnvironmentVariable("FERROUS_CONFIG_DIR", $script:OldConfigDir, "Process")
    }
    $script:Apps.Add($process)

    $win = Wait-FerrousTopWindow -Process $process -TimeoutSeconds 90
    if ($process.HasExited) {
        Exit-Setup ("{0} exited during startup (code {1}); log: {2}" -f $Name, $process.ExitCode, $logPath)
    }
    if ($null -eq $win) {
        Exit-RunFail ("{0}: no visible top-level window with a non-empty client rect within 90 s (pid {1})" -f
            $Name, $process.Id)
    }
    if ($win.Width -le 0 -or $win.Height -le 0) {
        Exit-RunFail ("{0}: the top-level window '{1}' has a {2}x{3} client rect; refusing to sweep" -f
            $Name, $win.Title, $win.Width, $win.Height)
    }
    $handle = $win.Handle

    # Bring it forward once, visibly, and keep the title for the report.
    $focused = Set-AppForeground $handle
    $title = $win.Title
    $rect = Get-ClientScreenRect $handle
    if ($rect.Width -le 0 -or $rect.Height -le 0) {
        Exit-RunFail ("{0}: GetClientRect on the found window returned {1}x{2}; refusing to sweep" -f
            $Name, $rect.Width, $rect.Height)
    }

    Write-Host ("  {0}: pid {1}, window {2}x{3}{4}" -f
        $Name, $process.Id, $rect.Width, $rect.Height, $(if ($title) { ", `"$title`"" } else { "" }))
    Write-Host ("  settle {0} s ..." -f $SettleSeconds)
    $settleDeadline = (Get-Date).AddSeconds($SettleSeconds)
    while ((Get-Date) -lt $settleDeadline) {
        Start-Sleep -Milliseconds 500
        try { $process.Refresh() } catch { }
        if ($process.HasExited) {
            Exit-Setup ("{0} exited during the settle (code {1})" -f $Name, $process.ExitCode)
        }
    }

    $dwm = Get-Process -Name dwm -ErrorAction SilentlyContinue |
        Where-Object { $_.SessionId -eq $process.SessionId } |
        Sort-Object -Property WorkingSet64 -Descending |
        Select-Object -First 1
    $sampler = New-ProcessSampler $process.Id $Name
    if ($null -eq $sampler) { Exit-Setup ("{0}: the process disappeared before sampling" -f $Name) }
    if (-not $sampler.Gpu.Available) {
        Exit-Setup ("{0}: the GPU Engine counters could not be read: {1}" -f $Name, $sampler.Gpu.LastError)
    }
    $dwmSampler = if ($dwm) { New-ProcessSampler $dwm.Id "dwm" } else { $null }

    $foreground = $focused -and ([FerrousIdleNative]::GetForegroundWindow() -eq $handle)

    return [pscustomobject]@{
        Name       = $Name
        Label      = $Label
        Config     = $config
        Process    = $process
        Handle     = $handle
        Title      = $title
        Rect       = $rect
        LogPath    = $logPath
        LogOffset  = Get-LogOffset $logPath
        Sampler    = $sampler
        DwmSampler = $dwmSampler
        StartedAt  = (Get-Date)
        Focused    = $foreground
        Swept      = $false
        PointerCalls = 0
    }
}

function Move-PointerStep($Rect, [double]$ElapsedMs) {
    $t = $ElapsedMs / 1000.0
    $cx = ($Rect.Left + $Rect.Right) / 2.0
    $cy = ($Rect.Top + $Rect.Bottom) / 2.0
    $hx = ($Rect.Width / 2.0) * 0.90
    $hy = ($Rect.Height / 2.0) * 0.90
    # 2 s per horizontal cycle; the vertical component is 1.7x so the path covers every dock, not
    # one line. At a 1 ms cadence this is ~4 px per call on a 1440-wide client.
    $x = [int]($cx + ([Math]::Cos($t * [Math]::PI) * $hx))
    $y = [int]($cy + ([Math]::Sin($t * [Math]::PI * 1.7) * $hy))
    return [FerrousIdleNative]::SetCursorPos($x, $y)
}

function Measure-Instance($Context, [double]$Seconds, [bool]$Sweep) {
    $rect = Get-ClientScreenRect $Context.Handle
    $Context.Rect = $rect
    # Log lines written while settling are not part of this window.
    $Context.LogOffset = Get-LogOffset $Context.LogPath

    # Re-assert the foreground: Windows may have handed focus back to the console after the launch.
    $Context.Focused = Set-AppForeground $Context.Handle

    if ($Sweep) {
        $Context.Swept = $true
        $park = Get-ParkPoint $rect
        [void][FerrousIdleNative]::SetCursorPos($rect.Left + [int]($rect.Width / 2), $rect.Top + [int]($rect.Height / 2))
        Write-Host ("  mouse-sweep: SetCursorPos over {0}x{1} at ~1000 Hz for {2:N0} s" -f $rect.Width, $rect.Height, $Seconds)
    } else {
        $park = Get-ParkPoint $rect
        [void][FerrousIdleNative]::SetCursorPos($park[0], $park[1])
        Write-Host ("  sampling {0:N0} s with the pointer parked at ({1}, {2})" -f $Seconds, $park[0], $park[1])
    }

    $rows = [System.Collections.Generic.List[object]]::new()
    $watch = [Diagnostics.Stopwatch]::StartNew()
    $durationMs = $Seconds * 1000.0
    $nextSampleMs = 1000.0
    $lastMoveMs = -1.0
    $pointerCalls = 0
    while ($true) {
        $ms = $watch.Elapsed.TotalMilliseconds
        if ($ms -ge $durationMs) { break }

        if ($Sweep) {
            if ($ms - $lastMoveMs -ge 1.0) {
                if (Move-PointerStep $rect $ms) { $pointerCalls++ }
                $lastMoveMs = $ms
            }
        }

        if ($ms -ge $nextSampleMs) {
            $sample = Read-ProcessSample $Context.Sampler
            if ($null -eq $sample) {
                throw ("{0} exited during sampling (code {1})" -f $Context.Name, $Context.Process.ExitCode)
            }
            if (-not $sample.Available) {
                throw ("GPU Engine counters stopped being readable during {0}: {1}" -f
                    $Context.Name, $Context.Sampler.Gpu.LastError)
            }
            $dwmSample = Read-ProcessSample $Context.DwmSampler
            $whole = Get-LatestWholeGpu $script:WholeSeries
            $rows.Add([pscustomobject]@{
                Phase      = $Context.Name
                At         = $sample.At
                GpuPct     = $sample.GpuPct
                GpuMaxPct  = $sample.GpuMaxPct
                GpuEngines = $sample.GpuEngines
                GpuInvalid = $sample.GpuInvalid
                GpuSamples = $sample.GpuSamples
                WholeGpuPct = if ($whole) { $whole.Percent } else { $null }
                CpuPct     = $sample.CpuPct
                WsMb       = $sample.WsMb
                DwmGpuPct  = if ($null -ne $dwmSample) { $dwmSample.GpuPct } else { $null }
            })
            $nextSampleMs += 1000.0
            if ($nextSampleMs -lt ($ms - 2000.0)) {
                # Fell more than two seconds behind (a slow counter read): re-base instead of
                # emitting a burst of too-short deltas.
                $nextSampleMs = [Math]::Floor($ms / 1000.0) * 1000.0 + 1000.0
            }
        }

        if (-not $Sweep) { Start-Sleep -Milliseconds 100 }
    }
    $elapsed = $watch.Elapsed.TotalSeconds
    $watch.Stop()
    $Context.PointerCalls += $pointerCalls
    $Context.Focused = $Context.Focused -and ([FerrousIdleNative]::GetForegroundWindow() -eq $Context.Handle)

    return [pscustomobject]@{
        Rows         = $rows
        Seconds      = $elapsed
        PointerCalls = $pointerCalls
    }
}

function Close-MeasuredInstance($Context) {
    if ($null -eq $Context) { return }
    $process = $Context.Process
    $exited = $false
    try { $exited = $process.HasExited } catch { $exited = $true }
    if (-not $exited) {
        try { [void]$process.CloseMainWindow() } catch { }
        for ($i = 0; $i -lt 40 -and -not $exited; $i++) {
            Start-Sleep -Milliseconds 250
            try { $process.Refresh() } catch { }
            try { $exited = $process.HasExited } catch { $exited = $true }
        }
        if (-not $exited) {
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
            try { [void]$process.WaitForExit(5000) } catch { }
        }
    }
    Dispose-GpuCounterSet $Context.Sampler.Gpu
    if ($Context.DwmSampler) { Dispose-GpuCounterSet $Context.DwmSampler.Gpu }
}

function New-PhaseResult($Context, $Measurement, $LogSummary) {
    $rows = @($Measurement.Rows)
    $gpu = Get-Stats ($rows | ForEach-Object { $_.GpuPct })
    $cpu = Get-Stats ($rows | ForEach-Object { $_.CpuPct })
    $ws = Get-Stats ($rows | ForEach-Object { $_.WsMb })
    $dwm = Get-Stats ($rows | ForEach-Object { $_.DwmGpuPct })
    $engines = Get-Stats ($rows | ForEach-Object { $_.GpuEngines })
    $whole = Get-Stats ($rows | ForEach-Object { $_.WholeGpuPct })
    $discarded = 0
    $engineSamples = 0
    foreach ($row in $rows) {
        if ($null -ne $row.GpuInvalid) { $discarded += [int]$row.GpuInvalid }
        if ($null -ne $row.GpuSamples) { $engineSamples += [int]$row.GpuSamples }
    }
    $invalidFraction = if ($engineSamples -gt 0) { [Math]::Round($discarded / $engineSamples, 4) } else { $null }
    $pointerHz = $null
    if ($Measurement.Seconds -gt 0) {
        $pointerHz = [Math]::Round($Measurement.PointerCalls / $Measurement.Seconds, 1)
    }
    return [ordered]@{
        name          = $Context.Name
        label         = $Context.Label
        startedAt     = $Context.StartedAt.ToString("o")
        seconds       = [Math]::Round($Measurement.Seconds, 3)
        samples       = $rows.Count
        config        = $Context.Config
        window        = [ordered]@{
            title      = $Context.Title
            client     = [ordered]@{ width = $Context.Rect.Width; height = $Context.Rect.Height }
            focused    = $Context.Focused
        }
        gpu           = $gpu
        gpuEngines    = $engines
        gpuInvalid    = [ordered]@{
            discarded = $discarded
            engineSamples = $engineSamples
            fraction  = $invalidFraction
        }
        wholeGpu      = $whole
        cpu           = $cpu
        workingSetMB  = $ws
        dwmGpu        = $dwm
        pointer       = [ordered]@{
            swept = $Context.Swept
            hz    = $pointerHz
            calls = $Measurement.PointerCalls
        }
        log           = $LogSummary
        _rows         = $rows
    }
}

function Get-Delta($After, $Before, [string]$Field) {
    $a = $After.$Field
    $b = $Before.$Field
    if ($null -eq $a -or $null -eq $b -or $null -eq $a.mean -or $null -eq $b.mean) { return $null }
    return [Math]::Round([double]$a.mean - [double]$b.mean, 3)
}

# ---------------------------------------------------------------- self test

function Invoke-SelfTest {
    Write-Step "Idle probe counter self-test (launches nothing)"
    $exists = [System.Diagnostics.PerformanceCounterCategory]::Exists("GPU Engine")
    Write-Host ("GPU Engine category: {0}" -f $(if ($exists) { "present" } else { "MISSING" }))
    if (-not $exists) { exit 3 }
    try {
        $names = @([System.Diagnostics.PerformanceCounterCategory]::new("GPU Engine").GetInstanceNames())
        Write-Host ("GPU Engine instances: {0}" -f $names.Count)
    } catch {
        Write-Host ("GPU Engine instance enumeration failed: {0}" -f $_.Exception.Message)
        exit 3
    }

    $dwm = Get-Process -Name dwm -ErrorAction SilentlyContinue |
        Where-Object { $_.SessionId -eq (Get-Process -Id $PID).SessionId } |
        Sort-Object -Property WorkingSet64 -Descending |
        Select-Object -First 1
    $targets = @(
        @{ Pid = $PID; Label = "this PowerShell ($PID)" },
        @{ Pid = if ($dwm) { $dwm.Id } else { 0 }; Label = "DWM (positive control)" }
    )

    $samplers = @()
    foreach ($target in $targets) {
        if ($target.Pid -le 0) { continue }
        $sampler = New-ProcessSampler $target.Pid $target.Label
        if ($null -eq $sampler) {
            Write-Host ("{0}: process not found" -f $target.Label)
            continue
        }
        $samplers += [pscustomobject]@{ Label = $target.Label; Sampler = $sampler; Rows = [System.Collections.Generic.List[object]]::new() }
    }

    Write-Host "Sampling twice, 1 s apart ..."
    for ($i = 0; $i -lt 2; $i++) {
        foreach ($entry in $samplers) {
            $sample = Read-ProcessSample $entry.Sampler
            if ($null -eq $sample) {
                Write-Host ("  {0}: process gone" -f $entry.Label)
                continue
            }
            $entry.Rows.Add($sample)
            Write-Host ("  {0,-32} gpu {1,7:N2} % over {2} engine(s), cpu {3,5:N1} %, ws {4,7:N1} MB" -f
                $entry.Label, $sample.GpuPct, $sample.GpuEngines,
                $(if ($null -ne $sample.CpuPct) { $sample.CpuPct } else { 0.0 }),
                $(if ($null -ne $sample.WsMb) { $sample.WsMb } else { 0.0 }))
        }
        if ($i -eq 0) { Start-Sleep -Seconds 1 }
    }

    foreach ($entry in $samplers) {
        $paths = $entry.Sampler.Gpu.Counters.Count
        Dispose-GpuCounterSet $entry.Sampler.Gpu
        Write-Host ("{0}: {1} sample(s), {2} GPU engine path(s) matching the pid" -f
            $entry.Label, $entry.Rows.Count, $paths)
    }

    # Prove the preview switch rewrite the phases depend on, without launching the app.
    if (Test-Path -LiteralPath $ConfigDir) {
        $cloneDir = Join-Path ([IO.Path]::GetTempPath()) ("ferrous-idle-probe-selftest-" + $PID)
        try {
            $clone = Copy-PhaseConfig -Source $ConfigDir -Dest $cloneDir -PreviewEnabled $false
            $cloneDoc = Get-Content -LiteralPath $clone.profilePath -Raw | ConvertFrom-Json -ErrorAction Stop
            if ($cloneDoc.ui.preview_enabled -ne $false) {
                Write-Host "profile clone FAILED: ui.preview_enabled is not false" -ForegroundColor Red
                exit 2
            }
            Write-Host ("profile clone OK: {0} -> ui.preview_enabled=false, setup_done=true, tour_done=true" -f
                $clone.profilePath)
            Write-Host "  (the clone is deleted; the operator's profile was not modified)"
        } catch {
            Write-Host ("profile clone FAILED: {0}" -f $_.Exception.Message) -ForegroundColor Red
            exit 2
        } finally {
            Remove-Item -LiteralPath $cloneDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    } else {
        Write-Host ("profile clone: no config dir at {0}; each phase would seed a minimal profile" -f $ConfigDir)
    }
    Write-Host ""
    Write-Host "Counter path OK: the GPU Engine instances are filtered by pid and read one by one."
    Write-Host "A 0.00 % reading for this PowerShell process is the correct idle answer; DWM is the control."
    exit 0
}

# ---------------------------------------------------------------- plan / dry run

$ExePath = Get-FullPath $Exe $RepoRoot
if (-not $OutDir) {
    $OutDir = Join-Path $env:TEMP ("ferrous-idle-probe-" + (Get-Date -Format "yyyyMMdd-HHmmss"))
}
$OutDir = Get-FullPath $OutDir
if (-not $ConfigDir) {
    $ConfigDir = Join-Path $env:APPDATA "Ferrous Studio"
    if ($env:FERROUS_CONFIG_DIR) { $ConfigDir = $env:FERROUS_CONFIG_DIR }
}
$ConfigDir = Get-FullPath $ConfigDir

$phaseSeconds = [Math]::Round(($Minutes * 60.0) / 3.0, 1)
if ($phaseSeconds -lt 5) {
    $phaseSeconds = 5
}
$totalSeconds = [Math]::Round(($phaseSeconds * 3) + ($SettleSeconds * 2), 0)

function Write-Plan {
    Write-Host "Idle probe plan"
    Write-Host ("  exe:        {0}" -f $ExePath)
    if (Test-Path -LiteralPath $ExePath) {
        $info = Get-Item -LiteralPath $ExePath
        Write-Host ("              {0:N1} MB, version {1}" -f ($info.Length / 1MB), $info.VersionInfo.FileVersion)
    } else {
        Write-Host "              MISSING (build it: cargo build --release -p ferrous)"
    }
    Write-Host ("  config:     {0}{1}" -f $ConfigDir, $(if (Test-Path -LiteralPath $ConfigDir) { "" } else { " (not found; a minimal profile will be seeded)" }))
    Write-Host ("  out:        {0}" -f $OutDir)
    Write-Host ("  timing:     {0:N0} s sampled per phase, {1} s settle per launch, ~{2:N0} s plus two launches" -f
        $phaseSeconds, $SettleSeconds, $totalSeconds)
    Write-Host "  phases:"
    Write-Host "    idle-closed  preview_enabled=false (cloned profile), settle, sample"
    Write-Host "    idle-open    preview_enabled=true  (cloned profile), settle, sample"
    Write-Host "    mouse-sweep  the idle-open window, cursor over its client rect at ~1000 Hz"
    Write-Host "  environment per phase: FERROUS_PERF_LOG=1, FERROUS_CONFIG_DIR=<OutDir>\config\<phase>"
    Write-Host "  launch line (same exe and working dir every phase):"
    Write-Host ('    $env:FERROUS_PERF_LOG=''1''; $env:FERROUS_CONFIG_DIR=''{0}\config\idle-closed''; & {1}' -f
        $OutDir, (Quote-Arg $ExePath))
    Write-Host "  gates: idle-closed GPU mean <= 0.25 % PASS, <= 1.0 % WARN, above FAIL; counters/app-alive are FAIL;"
    Write-Host "         window focus and pointer rate are WARN; the two deltas are reported, not gated."
    Write-Host "  refuse:  another ferrous.exe or a live idle-probe lock (exit 4)"
}

if ($SelfTest) {
    Invoke-SelfTest   # exits
}

if ($DryRun) {
    Write-Plan
    Write-Host ""
    if (Get-Process -Name ferrous, "Ferrous Studio" -ErrorAction SilentlyContinue) {
        Write-Host "dry run: a ferrous.exe is running, so a real run would refuse (exit 4)."
    }
    if (Test-Path -LiteralPath $script:LockPath) {
        Write-Host ("dry run: lock file present ({0}); a real run would check it." -f $script:LockPath)
    }
    Write-Host "dry run: nothing was executed and nothing was written."
    exit 0
}

# ---------------------------------------------------------------- refusal + lock

$existing = @(Get-Process -Name ferrous, "Ferrous Studio" -ErrorAction SilentlyContinue)
if ($existing.Count -gt 0) {
    Write-Host ("Refusing: ferrous.exe is already running (pid {0}). Close it: a second instance draws" -f
        (($existing | ForEach-Object { $_.Id }) -join ", "))
    Write-Host "onto the same GPU and its window would break the per-process measurement."
    Write-Host "RESULT=REFUSED"
    exit 4
}

$lockStream = $null
try {
    try {
        $lockStream = [IO.File]::Open($script:LockPath, [IO.FileMode]::CreateNew,
            [IO.FileAccess]::Write, [IO.FileShare]::None)
    } catch {
        $stale = $false
        try {
            $owner = [int](Get-Content -LiteralPath $script:LockPath -ErrorAction Stop | Select-Object -First 1)
            $stale = -not (Get-Process -Id $owner -ErrorAction SilentlyContinue)
        } catch { $stale = $true }
        if (-not $stale) {
            Write-Host ("Refusing: another idle-probe holds {0} (pid {1})." -f $script:LockPath,
                (Get-Content -LiteralPath $script:LockPath -ErrorAction SilentlyContinue | Select-Object -First 1))
            Write-Host "RESULT=REFUSED"
            exit 4
        }
        Remove-Item -LiteralPath $script:LockPath -Force -ErrorAction SilentlyContinue
        $lockStream = [IO.File]::Open($script:LockPath, [IO.FileMode]::CreateNew,
            [IO.FileAccess]::Write, [IO.FileShare]::None)
    }
    $writer = [IO.StreamWriter]::new($lockStream)
    $writer.WriteLine("$PID")
    $writer.WriteLine((Get-Date).ToString("o"))
    $writer.Flush()
} catch {
    Exit-Setup ("could not take the probe lock {0}: {1}" -f $script:LockPath, $_.Exception.Message)
}

$reportWritten = $false
try {
    Write-Step ("Ferrous idle probe: {0:N0} s per phase, settle {1} s" -f $phaseSeconds, $SettleSeconds)
    Write-Host ("exe:    {0}" -f $ExePath)
    Write-Host ("config: {0}" -f $ConfigDir)
    Write-Host ("out:    {0}" -f $OutDir)
    Write-Host ""

    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        Exit-Setup ("the app is not built: {0} (cargo build --release -p ferrous)" -f $ExePath)
    }
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
    $script:SavedCursor = Save-Cursor
    # Whole-GPU nvidia-smi at 1 Hz for every phase (the per-process counters are the gate; this is
    # the independent absolute number, and the process list says whether it can be attributed).
    $script:WholeSeries = Start-WholeGpuSeries $OutDir
    $script:WholeInfo = $null

    $phases = [System.Collections.Generic.List[object]]::new()
    $allRows = [System.Collections.Generic.List[object]]::new()

    # --- phase 1: idle, preview off
    Write-Step "idle-closed (live preview off, cloned profile)"
    $closedCtx = Start-MeasuredInstance -Name "idle-closed" -Label "idle, preview off" -Preview $false
    try {
        $closedRun = Measure-Instance $closedCtx $phaseSeconds $false
        $closedLog = Read-LogWindow $closedCtx.LogPath $closedCtx.LogOffset
        $phases.Add((New-PhaseResult $closedCtx $closedRun $closedLog))
        foreach ($row in $closedRun.Rows) { $allRows.Add($row) }
    } finally {
        Close-MeasuredInstance $closedCtx
    }
    Write-Host ("  {0} samples, GPU mean {1} %" -f $phases[0].samples, (Format-Num $phases[0].gpu.mean))

    # --- phases 2 and 3: one idle-open instance, sampled still, then swept
    Write-Step "idle-open (live preview on, cloned profile)"
    $openCtx = Start-MeasuredInstance -Name "idle-open" -Label "idle, preview on" -Preview $true
    $openRun = $null
    $sweepRun = $null
    $openLog = $null
    $sweepLog = $null
    try {
        $openRun = Measure-Instance $openCtx $phaseSeconds $false
        $openLog = Read-LogWindow $openCtx.LogPath $openCtx.LogOffset
        $script:WholeInfo = Read-WholeGpu $openCtx.Process.Id
        $phases.Add((New-PhaseResult $openCtx $openRun $openLog))
        foreach ($row in $openRun.Rows) { $allRows.Add($row) }
        Write-Host ("  {0} samples, GPU mean {1} %" -f $phases[1].samples, (Format-Num $phases[1].gpu.mean))

        Write-Step "mouse-sweep (same window, pointer at ~1000 Hz)"
        # The sweep is its own phase: label the context before measuring so the rows, the log
        # window and the phase entry all say mouse-sweep rather than idle-open.
        $openCtx.Name = "mouse-sweep"
        $openCtx.Label = "idle, cursor sweeping"
        $sweepRun = Measure-Instance $openCtx $phaseSeconds $true
        $sweepLog = Read-LogWindow $openCtx.LogPath $openCtx.LogOffset
        $phases.Add((New-PhaseResult $openCtx $sweepRun $sweepLog))
        foreach ($row in $sweepRun.Rows) { $allRows.Add($row) }
        Write-Host ("  {0} samples, GPU mean {1} %, pointer {2} calls/s" -f
            $phases[2].samples, (Format-Num $phases[2].gpu.mean), (Format-Num $phases[2].pointer.hz "{0:F0}"))
    } finally {
        Close-MeasuredInstance $openCtx
    }
    Stop-WholeGpuSeries $script:WholeSeries
    $script:WholeSeries = $null

    # --- gates
    Write-Host ""
    $closed = $phases[0]
    $open = $phases[1]
    $sweep = $phases[2]
    $countersOk = ($closed.gpu -and $open.gpu -and $sweep.gpu)
    Add-Check "gpu counters" $(if ($countersOk) { "PASS" } else { "FAIL" }) `
        ("per-process GPU Engine sum read in all three phases ({0}/{1}/{2} samples)" -f
            $closed.samples, $open.samples, $sweep.samples)

    # Counter validity: every per-engine sample is checked before it is used. Discarded are
    # provider-rejected samples, delta windows under 0.2 s (the churn case that reads 99 % for 4 %
    # of work) and values outside 0..100. More than 5 % discarded means the run cannot measure.
    $discarded = [int]$closed.gpuInvalid.discarded + [int]$open.gpuInvalid.discarded + [int]$sweep.gpuInvalid.discarded
    $engineSamples = [int]$closed.gpuInvalid.engineSamples + [int]$open.gpuInvalid.engineSamples + [int]$sweep.gpuInvalid.engineSamples
    $invalidPct = if ($engineSamples -gt 0) { 100.0 * $discarded / $engineSamples } else { 100.0 }
    $validityDetail = ("discarded {0} of {1} engine samples ({2:N1} %); provider rejection, delta window < 0.2 s, value outside 0..100" -f
        $discarded, $engineSamples, $invalidPct)
    $wholeUsable = ($script:WholeInfo -and $script:WholeInfo.Available -and $script:WholeInfo.OnlyUserApp)
    if ($invalidPct -le 5.0) {
        Add-Check "gpu counter validity" "PASS" $validityDetail
    } elseif ($wholeUsable) {
        Add-Check "gpu counter validity" "WARN" ($validityDetail + "; above 5 %, so the whole-GPU nvidia-smi series is the fallback (the app is the only non-system GPU process)")
    } else {
        Add-Check "gpu counter validity" "FAIL" ($validityDetail + "; above 5 % and no attributable whole-GPU fallback")
    }

    Add-Check "gpu method" "INFO" (Select-GpuMethod $script:WholeInfo)
    $wholeText = if ($script:WholeInfo -and $script:WholeInfo.Available) {
        "whole-GPU nvidia-smi {0:N0} % during the open phase; other GPU processes: {1}" -f
            $script:WholeInfo.Percent, (Format-OtherGpuProcesses $script:WholeInfo)
    } else {
        "nvidia-smi unavailable ({0})" -f $(if ($script:WholeInfo) { $script:WholeInfo.Error } else { "not sampled" })
    }
    Add-Check "whole-GPU cross-check" "INFO" $wholeText

    $clientOk = $closed.window.client.width -gt 0 -and $closed.window.client.height -gt 0 -and
        $open.window.client.width -gt 0 -and $open.window.client.height -gt 0 -and
        $sweep.window.client.width -gt 0 -and $sweep.window.client.height -gt 0
    Add-Check "window client" $(if ($clientOk) { "PASS" } else { "FAIL" }) `
        ("closed {0}x{1}, open {2}x{3}, sweep {4}x{5} (a 0x0 sweep is not a pass)" -f
            $closed.window.client.width, $closed.window.client.height,
            $open.window.client.width, $open.window.client.height,
            $sweep.window.client.width, $sweep.window.client.height)

    if ($null -eq $closed.gpu) {
        Add-Check "idle-closed gpu" "FAIL" "no samples"
    } elseif ($closed.gpu.mean -le 0.25) {
        Add-Check "idle-closed gpu" "PASS" ("mean {0} % (target <= 0.25 %, the ledger's 0.0 %)" -f (Format-Num $closed.gpu.mean))
    } elseif ($closed.gpu.mean -le 1.0) {
        Add-Check "idle-closed gpu" "WARN" ("mean {0} % is above the 0.25 % target; max {1} %" -f
            (Format-Num $closed.gpu.mean), (Format-Num $closed.gpu.max))
    } else {
        Add-Check "idle-closed gpu" "FAIL" ("mean {0} % with nothing moving (max {1} %); idle is not idle" -f
            (Format-Num $closed.gpu.mean), (Format-Num $closed.gpu.max))
    }

    $focusOk = $closed.window.focused -and $open.window.focused -and $sweep.window.focused
    Add-Check "window focused" $(if ($focusOk) { "PASS" } else { "WARN" }) `
        ("closed={0}, open={1}, sweep={2}{3}" -f $closed.window.focused, $open.window.focused,
            $sweep.window.focused, $(if ($focusOk) { "" } else { " (an unfocused preview caps at 30 fps)" }))

    $hz = $sweep.pointer.hz
    if ($null -eq $hz) {
        Add-Check "pointer sweep" "WARN" "no pointer calls recorded"
    } elseif ($hz -ge 200) {
        Add-Check "pointer sweep" "INFO" ("{0:F0} SetCursorPos calls/s over the client rect" -f $hz)
    } else {
        Add-Check "pointer sweep" "WARN" ("only {0:F0} calls/s; the 1000 Hz path was slowed (counter reads?)" -f $hz)
    }

    Add-Check "app alive" "PASS" "all three phases completed; the process was closed deliberately after the sweep"

    $openClosedGpu = Get-Delta $open $closed "gpu"
    $sweepOpenGpu = Get-Delta $sweep $open "gpu"
    Add-Check "idle-open minus closed" "INFO" ("GPU {0} pp (preview on vs off)" -f (Format-Num $openClosedGpu "{0:+0.00;-0.00;0.00}"))
    Add-Check "mouse-sweep minus open" "INFO" ("GPU {0} pp (the moving pointer)" -f (Format-Num $sweepOpenGpu "{0:+0.00;-0.00;0.00}"))
    if ($null -ne $sweepOpenGpu -and $sweepOpenGpu -ge 2.0) {
        Add-Check "pointer cost" "INFO" ("the sweep adds {0} pp of GPU: a full-window repaint per pointer frame" -f (Format-Num $sweepOpenGpu))
    }

    $verdict = if ($script:Fail -eq 1) { "FAIL" } elseif ($script:Warn -eq 1) { "WARN" } else { "PASS" }
    $exitCode = switch ($verdict) { "PASS" { 0 } "WARN" { 1 } default { 2 } }

    # --- deltas
    $deltas = [ordered]@{
        openMinusClosed = [ordered]@{
            gpuMeanPct         = Get-Delta $open $closed "gpu"
            wholeGpuMeanPct    = Get-Delta $open $closed "wholeGpu"
            cpuMeanPct         = Get-Delta $open $closed "cpu"
            workingSetMeanMB   = Get-Delta $open $closed "workingSetMB"
            dwmGpuMeanPct      = Get-Delta $open $closed "dwmGpu"
        }
        sweepMinusOpen = [ordered]@{
            gpuMeanPct         = Get-Delta $sweep $open "gpu"
            wholeGpuMeanPct    = Get-Delta $sweep $open "wholeGpu"
            cpuMeanPct         = Get-Delta $sweep $open "cpu"
            workingSetMeanMB   = Get-Delta $sweep $open "workingSetMB"
            dwmGpuMeanPct      = Get-Delta $sweep $open "dwmGpu"
        }
    }

    # --- samples.csv
    $samplesPath = Join-Path $OutDir "samples.csv"
    $csvFields = @(
        @{ n = "phase"; e = { $_.Phase } }
        @{ n = "time"; e = { $_.At.ToString("yyyy-MM-dd HH:mm:ss") } }
        @{ n = "gpu_pct"; e = { $_.GpuPct } }
        @{ n = "gpu_max_engine_pct"; e = { $_.GpuMaxPct } }
        @{ n = "gpu_engines"; e = { $_.GpuEngines } }
        @{ n = "gpu_discarded"; e = { $_.GpuInvalid } }
        @{ n = "gpu_engine_samples"; e = { $_.GpuSamples } }
        @{ n = "whole_gpu_pct"; e = { $_.WholeGpuPct } }
        @{ n = "cpu_pct"; e = { $_.CpuPct } }
        @{ n = "ws_mb"; e = { $_.WsMb } }
        @{ n = "dwm_gpu_pct"; e = { $_.DwmGpuPct } }
    )
    $allRows | Select-Object $csvFields | Export-Csv -LiteralPath $samplesPath -Encoding utf8

    # --- idle.json
    $exeInfo = Get-FileInfo $ExePath

    $publicPhases = @(foreach ($phase in $phases) {
            $copy = [ordered]@{}
            foreach ($key in $phase.Keys) {
                if ($key -eq "_rows") { continue }
                $copy[$key] = $phase[$key]
            }
            $copy
        })

    $doc = [ordered]@{
        schema     = "ferrous.idle"
        version    = 1
        capturedAt = (Get-Date).ToString("o")
        exe        = $exeInfo
        outDir     = $OutDir
        plan       = [ordered]@{
            minutes        = $Minutes
            phaseSeconds   = $phaseSeconds
            settleSeconds  = $SettleSeconds
            sampleInterval = 1
            totalSeconds   = $totalSeconds
            exe            = $ExePath
            configSource   = $ConfigDir
            previewSwitch  = "ui.preview_enabled (no CLI flag exists; see docs/archive/wip/perf/IDLE-PROBE.md)"
            pointerHz      = "SetCursorPos on a ~1 ms cadence"
            perfLog        = $true
        }
        phases     = $publicPhases
        deltas     = $deltas
        gpu        = [ordered]@{
            method   = Select-GpuMethod $script:WholeInfo
            counters = [ordered]@{
                discarded     = $discarded
                engineSamples = $engineSamples
                fraction      = [Math]::Round($invalidPct / 100.0, 4)
            }
            whole    = if ($script:WholeInfo -and $script:WholeInfo.Available) {
                [ordered]@{
                    percent            = $script:WholeInfo.Percent
                    encoderPercent     = $script:WholeInfo.EncoderPercent
                    name               = $script:WholeInfo.Name
                    driver             = $script:WholeInfo.Driver
                    onlyUserApp        = $script:WholeInfo.OnlyUserApp
                    otherProcesses     = @($script:WholeInfo.OtherProcesses | ForEach-Object {
                            [ordered]@{ pid = $_.Pid; name = $_.Name; system = $_.IsSystem }
                        })
                }
            } else {
                [ordered]@{ available = $false; error = $(if ($script:WholeInfo) { $script:WholeInfo.Error } else { 'not sampled' }) }
            }
        }
        checks     = @(foreach ($check in $script:Checks) {
                [ordered]@{ name = $check.name; status = $check.status; detail = $check.detail }
            })
        verdict    = $verdict
        exitCode   = $exitCode
        samplesCsv = $samplesPath
    }
    $jsonPath = Join-Path $OutDir "idle.json"
    [IO.File]::WriteAllText($jsonPath, (($doc | ConvertTo-Json -Depth 25) + "`n"), $Utf8NoBom)

    # --- idle.md
    $mean = {
        param($stats, [string]$format = "{0:F2}")
        if ($null -eq $stats) { return "n/a" }
        return ($format -f [double]$stats.mean)
    }
    $num = {
        param($value, [string]$format = "{0:F2}")
        if ($null -eq $value) { return "n/a" }
        return ($format -f [double]$value)
    }
    $md = [Text.StringBuilder]::new()
    [void]$md.AppendLine("# Idle probe — classic app")
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("Captured {0} by tools/idle-probe.ps1." -f (Get-Date -Format "yyyy-MM-dd HH:mm:ss")))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("Command:")
    [void]$md.AppendLine("")
    [void]$md.AppendLine('```')
    [void]$md.AppendLine("pwsh -File tools/idle-probe.ps1 -Minutes $Minutes")
    [void]$md.AppendLine('```')
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("- exe: ``{0}`` (version {1}, SHA-256 {2})" -f $exeInfo.path, $exeInfo.version, $exeInfo.sha256))
    [void]$md.AppendLine(("- plan: {0:N0} s sampled per phase, {1} s settle, 1 s samples; phases: idle-closed (preview off), idle-open (preview on), mouse-sweep (~1000 Hz over the client rect)" -f $phaseSeconds, $SettleSeconds))
    [void]$md.AppendLine(("- config: each phase cloned ``{0}`` to ``<OutDir>\config\<phase>`` and set ``ui.preview_enabled``; the operator's profile was not modified. setup/tour are forced done so no wizard draws." -f $ConfigDir))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## Per phase")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Phase | Samples | GPU mean % | GPU median % | GPU max % | Whole-GPU mean % | CPU mean % | WS mean MB | DWM GPU mean % |")
    [void]$md.AppendLine("|---|---|---|---|---|---|---|---|---|")
    foreach ($phase in $phases) {
        [void]$md.AppendLine(("| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} | {8} |" -f
            $phase.label, $phase.samples,
            (& $mean $phase.gpu), (& $num $phase.gpu.median "{0:F2}"),
            (& $num $phase.gpu.max "{0:F2}"), (& $mean $phase.wholeGpu),
            (& $mean $phase.cpu),
            (& $mean $phase.workingSetMB "{0:F1}"), (& $mean $phase.dwmGpu)))
    }
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("GPU is the per-process ``GPU Engine(*)\Utilization Percentage`` sum over the app's pid, read one instance counter at a time with the instance set re-enumerated every sample. Every engine sample is validated before it is used: {0} of {1} were discarded ({2:N1} %) across the three phases (provider rejection, delta window under 0.2 s, value outside 0..100). A run discards more than 5 % only when it cannot measure." -f
        $discarded, $engineSamples, $invalidPct))
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("Whole-GPU is ``nvidia-smi --query-gpu=utilization.gpu`` (whole card, 1 s, integer percent), which is the only absolute number that does not depend on the engine counters; it includes every GPU process. Method: **{0}**. Other GPU processes: {1}." -f
        (Select-GpuMethod $script:WholeInfo), (Format-OtherGpuProcesses $script:WholeInfo)))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## Deltas")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Comparison | GPU mean pp | CPU mean pp | WS mean MB | DWM GPU mean pp |")
    [void]$md.AppendLine("|---|---|---|---|---|")
    [void]$md.AppendLine(("| idle-open - idle-closed | {0} | {1} | {2} | {3} |" -f
        (Format-Num $deltas.openMinusClosed.gpuMeanPct "{0:+0.00;-0.00;0.00}"),
        (Format-Num $deltas.openMinusClosed.cpuMeanPct "{0:+0.00;-0.00;0.00}"),
        (Format-Num $deltas.openMinusClosed.workingSetMeanMB "{0:+0.0;-0.0;0.0}"),
        (Format-Num $deltas.openMinusClosed.dwmGpuMeanPct "{0:+0.00;-0.00;0.00}")))
    [void]$md.AppendLine(("| mouse-sweep - idle-open | {0} | {1} | {2} | {3} |" -f
        (Format-Num $deltas.sweepMinusOpen.gpuMeanPct "{0:+0.00;-0.00;0.00}"),
        (Format-Num $deltas.sweepMinusOpen.cpuMeanPct "{0:+0.00;-0.00;0.00}"),
        (Format-Num $deltas.sweepMinusOpen.workingSetMeanMB "{0:+0.0;-0.0;0.0}"),
        (Format-Num $deltas.sweepMinusOpen.dwmGpuMeanPct "{0:+0.00;-0.00;0.00}")))
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("Whole-GPU delta: open - closed {0} pp, sweep - open {1} pp (nvidia-smi, 1 % resolution)." -f
        (Format-Num $deltas.openMinusClosed.wholeGpuMeanPct "{0:+0.00;-0.00;0.00}"),
        (Format-Num $deltas.sweepMinusOpen.wholeGpuMeanPct "{0:+0.00;-0.00;0.00}")))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## App log counters (FERROUS_PERF_LOG=1)")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Phase | UI redraw lines | UI redraws/s | Preview uploads/s | Engine fps | Main canvas % | Compose passes/frame | Readbacks/frame |")
    [void]$md.AppendLine("|---|---|---|---|---|---|---|---|")
    foreach ($phase in $phases) {
        $log = $phase.log
        [void]$md.AppendLine(("| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} |" -f
            $phase.label, $log.redrawLines,
            (& $mean $log.uiRedrawsPerSec "{0:F1}"), (& $mean $log.previewUploadsPerSec "{0:F1}"),
            (& $mean $log.engineFps "{0:F1}"), (& $mean $log.mainCanvasPct "{0:F1}"),
            (& $mean $log.composePassesPerFrame "{0:F2}"), (& $mean $log.readbacksPerFrame "{0:F2}")))
    }
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("The app log only prints while the window draws. 0 redraw lines means the UI drew nothing for at least 5 s; 0 ``perf:`` lines means nothing was composed. Sweep pointer rate: {0}." -f
        $(if ($null -ne $sweep.pointer.hz) { "{0:F0} calls/s" -f $sweep.pointer.hz } else { "n/a" })))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## Gates")
    [void]$md.AppendLine("")
    [void]$md.AppendLine("| Status | Check | Detail |")
    [void]$md.AppendLine("|---|---|---|")
    foreach ($check in $script:Checks) {
        [void]$md.AppendLine(("| {0} | {1} | {2} |" -f $check.status, $check.name, $check.detail))
    }
    [void]$md.AppendLine("")
    [void]$md.AppendLine("## Verdict")
    [void]$md.AppendLine("")
    [void]$md.AppendLine(("**RESULT={0}** - idle-closed GPU mean {1} % (target 0.0 %); idle-open {2} pp; mouse-sweep {3} pp; whole-GPU {4} / {5} / {6} %." -f
        $verdict,
        (& $mean $closed.gpu),
        (Format-Num $deltas.openMinusClosed.gpuMeanPct "{0:+0.00;-0.00;0.00}"),
        (Format-Num $deltas.sweepMinusOpen.gpuMeanPct "{0:+0.00;-0.00;0.00}"),
        (& $mean $closed.wholeGpu), (& $mean $open.wholeGpu), (& $mean $sweep.wholeGpu)))
    [void]$md.AppendLine("")
    [void]$md.AppendLine("Method: three phases, one ``ui.preview_enabled`` difference for the first two and the same window for the third; per-process GPU Engine sum (status-checked, re-enumerated every sample, invalid samples discarded and counted) plus whole-GPU nvidia-smi; CPU % from ``TotalProcessorTime``, working set; ``FERROUS_PERF_LOG=1`` for every phase so the log columns are comparable. ``samples.csv`` has every 1 s row including the discarded-engine count and the whole-GPU value.")
    if (-not $Keep) {
        [void]$md.AppendLine("")
        [void]$md.AppendLine("The cloned phase configs and per-phase app logs were removed (they contain a copy of the profile, stream key included). Use ``-Keep`` to keep them.")
    }
    $mdPath = Join-Path $OutDir "idle.md"
    [IO.File]::WriteAllText($mdPath, $md.ToString(), $Utf8NoBom)
    $reportWritten = $true

    Write-Host ""
    Write-Host ("--- idle probe: {0} ---" -f $verdict)
    Write-Host ("idle-closed GPU mean {0} % (max {1} %), idle-open {2} %, mouse-sweep {3} %" -f
        (Format-Num $closed.gpu.mean), (Format-Num $closed.gpu.max),
        (Format-Num $open.gpu.mean), (Format-Num $sweep.gpu.mean))
    Write-Host ("deltas: open-closed {0} pp GPU, sweep-open {1} pp GPU" -f
        (Format-Num $deltas.openMinusClosed.gpuMeanPct "{0:+0.00;-0.00;0.00}"),
        (Format-Num $deltas.sweepMinusOpen.gpuMeanPct "{0:+0.00;-0.00;0.00}"))
    Write-Host ("whole-GPU: closed {0} %, open {1} %, sweep {2} % (nvidia-smi); counters discarded {3}/{4} engine samples" -f
        (Format-Num $closed.wholeGpu.mean), (Format-Num $open.wholeGpu.mean), (Format-Num $sweep.wholeGpu.mean),
        $discarded, $engineSamples)
    Write-Host ("json: {0}" -f $jsonPath)
    Write-Host ("md:   {0}" -f $mdPath)
    Write-Host ("csv:  {0}" -f $samplesPath)
    Write-Host "exit code: $exitCode"

    exit $exitCode
} catch {
    $message = $_.Exception.Message
    Write-Host ""
    Write-Host ("RESULT=SETUP  the run did not complete: {0}" -f $message) -ForegroundColor Yellow
    if (-not $reportWritten) {
        Write-SetupFailure $message
    }
    exit 3
} finally {
    Restore-Cursor $script:SavedCursor
    Stop-WholeGpuSeries $script:WholeSeries
    foreach ($process in $script:Apps) {
        try {
            if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
        } catch { }
    }
    if (-not $Keep) {
        $configRoot = Join-Path $OutDir "config"
        if (Test-Path -LiteralPath $configRoot) {
            Remove-Item -LiteralPath $configRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
    if ($lockStream) {
        try { $lockStream.Dispose() } catch { }
        Remove-Item -LiteralPath $script:LockPath -Force -ErrorAction SilentlyContinue
    }
}
