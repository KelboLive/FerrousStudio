#Requires -Version 7.0
<#
.SYNOPSIS
    One command that produces the Ferrous Studio release evidence.

.DESCRIPTION
    Runs the release evidence in order (gate -> bench -> budget -> probe -> link -> soak ->
    summary), refuses up front if the machine is not quiet or the tree/build is stale, pins every
    stage to one git revision and one set of binaries, and writes EVIDENCE.md + evidence.json with
    every raw artefact path.

    The probes/soaks bring the app up themselves. Do not launch ferrous.exe or ferrous_qt.exe
    while this runs.

.PARAMETER OutDir
    Evidence folder. Must be outside the repository (a file written inside it would change git
    status and invalidate the run). Default: D:\perf\evidence\<yyyyMMdd-HHmmss>.

.PARAMETER Stages
    Subset of gate,bench,budget,probe,link,soak,summary. Default: all. summary, when selected, must
    be last. A list may be passed as one comma-separated token with -File.

.PARAMETER BenchSeconds
    Measured seconds per render_bench row (warm-up is 3 s on top). The pipeline-budget tool keeps
    its own default (10 s, 3 runs) so it compares with its committed baseline.

.PARAMETER SoakMinutes
    Minutes for tools/soak-app.ps1 and tools/soak-link.ps1 in the long `soak` stage. 10 for a
    normal run, 30 for a release.

.PARAMETER LinkMinutes
    Minutes for the `link` stage's loopback soak (default 1, about 1-1.5 minutes wall clock
    including the build). This is the Link check a merge can afford; the `soak` stage's link row is
    the long sample. A run that cannot build or start the soak is SKIPPED with the reason, never
    PASS.

.PARAMETER LinkSmokeExe
    The `link` stage's binary (default `target\debug\examples\link_soak.exe`). The workspace's dev
    profile is `[optimized + debuginfo]`, so a loopback smoke does not need a release build; the
    long `soak` stage still uses `-LinkSoakExe` (release).

.PARAMETER TwoMachineLink
    Optional report from the two-PC Ferrous Link checklist. Without it the Link two-machine row is
    SKIPPED and the summary is INCOMPLETE, never PASS.

.PARAMETER SkipGpuCheck
    Escape hatch for a non-NVIDIA host: the GPU-idle/NVENC prerequisite is SKIPPED and the summary
    can only be INCOMPLETE. The normal path requires nvidia-smi and an idle encoder.

.PARAMETER Force
    Continue after a failed gate/stage. The summary still reports FAIL; this only keeps collecting
    later evidence.

.PARAMETER DryRun
    Print every stage, command, gate source and expected artefact. Runs nothing, creates nothing.

.EXAMPLE
    pwsh -NoProfile -File tools/evidence.ps1
    pwsh -NoProfile -File tools/evidence.ps1 -SoakMinutes 30 -OutDir D:\perf\evidence\release-1.1.6
    pwsh -NoProfile -File tools/evidence.ps1 -Stages gate,budget
    pwsh -NoProfile -File tools/evidence.ps1 -DryRun
#>
[CmdletBinding()]
param(
    [string]$OutDir = "",

    [string[]]$Stages = @('gate', 'bench', 'budget', 'probe', 'link', 'soak', 'summary'),

    [ValidateRange(1, 600)]
    [int]$BenchSeconds = 10,

    [ValidateRange(0.5, 10080)]
    [double]$SoakMinutes = 10,

    [ValidateRange(0.5, 60)]
    [double]$LinkMinutes = 1,

    [string]$ClassicExe = "target\release\ferrous.exe",
    [string]$QtExe = "ui-qt\build\ferrous_qt.exe",
    [string]$BenchExe = "target\release\examples\render_bench.exe",
    [string]$LinkSoakExe = "target\release\examples\link_soak.exe",
    # The `link` stage's binary: the dev profile is [optimized + debuginfo], so a loopback smoke does
    # not need release. The long `soak` stage keeps the release binary above.
    [string]$LinkSmokeExe = "target\debug\examples\link_soak.exe",
    [string]$BaselinePath = "tools\pipeline-budget-baseline.json",

    # Attach the two-PC Link report; without it the two-machine row is SKIPPED.
    [string]$TwoMachineLink = "",

    # Operator note included in EVIDENCE.md/evidence.json (e.g. "pass +1 copy explained by X").
    [string]$Note = "",

    [switch]$SkipGpuCheck,
    [switch]$Force,
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$script:KnownStages = @('gate', 'bench', 'budget', 'probe', 'link', 'soak', 'summary')
$script:RepoRoot = Split-Path -Parent $PSScriptRoot
# GPU cross-check helpers: whole-GPU nvidia-smi plus the process list, and the per-engine sampler
# the probes use. See the header of tools/lib/gpu.ps1.
. (Join-Path $PSScriptRoot 'lib\gpu.ps1')
$script:LogPath = $null
$script:Checks = New-Object System.Collections.Generic.List[object]
$script:Results = [ordered]@{}
$script:Invalidated = $false
$script:GpuSkipped = [bool]$SkipGpuCheck
$script:StartGit = $null
$script:StartExe = @{}
$script:AppPidsAtStart = @()
$script:BoolForce = [bool]$Force
$script:BoolDry = [bool]$DryRun

function Write-Log {
    param([string]$Text = "", [string]$Color = "Gray")
    Write-Host $Text -ForegroundColor $Color
    if (-not $script:BoolDry -and $script:LogPath) {
        Add-Content -LiteralPath $script:LogPath -Value $Text -Encoding utf8
    }
}

function Write-Utf8 {
    param([string]$Path, [string]$Text)
    $dir = Split-Path -Parent $Path
    if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    [IO.File]::WriteAllText($Path, $Text, [Text.UTF8Encoding]::new($false))
}

function Resolve-RepoPath {
    param([string]$Path)
    if ([IO.Path]::IsPathRooted($Path)) { return [IO.Path]::GetFullPath($Path) }
    return [IO.Path]::GetFullPath((Join-Path $script:RepoRoot $Path))
}

function Quote-Arg {
    param([string]$Value)
    if ($Value -match '^[A-Za-z0-9_./:\\=+,-]+$') { return $Value }
    return ('"' + $Value.Replace('"', '\"') + '"')
}

function Format-Command {
    param([string]$Command, [string[]]$Arguments = @())
    return ((@($Command) + @($Arguments)) | ForEach-Object { Quote-Arg $_ }) -join ' '
}

function Strip-Ansi {
    param([string]$Text)
    if (-not $Text) { return "" }
    return [regex]::Replace($Text, "`e\[[0-9;]*m", "")
}

function Invoke-Native {
    param(
        [string]$Command,
        [string[]]$Arguments = @(),
        [string]$LogFile = "",
        [hashtable]$Environment = @{}
    )
    $display = Format-Command $Command $Arguments
    $saved = @{}
    foreach ($key in $Environment.Keys) {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key)
        [Environment]::SetEnvironmentVariable($key, [string]$Environment[$key])
    }
    $outPath = if ($LogFile) { $LogFile } else { Join-Path ([IO.Path]::GetTempPath()) ("evidence-" + [guid]::NewGuid().ToString('N') + ".txt") }
    $errPath = "$outPath.err"
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $lines = @()
    $code = 127
    try {
        # No `&`: an in-process child of a console-less parent allocates its own console window.
        $p = Start-HiddenChild -FilePath $Command -Arguments $Arguments -OutPath $outPath -ErrPath $errPath -WorkingDirectory $script:RepoRoot
        $done = Wait-HiddenChild -Process $p -OutPath $outPath -ErrPath $errPath
        $code = $done.Exit
        $lines = @(@([string]$done.Out, [string]$done.Err) -join "`n" -split "`n")
    }
    catch {
        $lines = @("$($_.Exception.Message)")
        $code = 127
    }
    finally {
        foreach ($key in $saved.Keys) {
            [Environment]::SetEnvironmentVariable($key, $saved[$key])
        }
        $sw.Stop()
    }
    $text = ($lines -join "`n")
    if ($LogFile) { Write-Utf8 $LogFile ($text + "`n") }
    [pscustomobject]@{
        Command = $display
        Exit    = $code
        Seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
        Lines   = $lines
        Output  = $text
        Log     = $LogFile
    }
}

# Every child these stages start is a console program (pwsh, link_soak), and this repo's proven
# windowless pattern is the one `encode-probe.ps1` already uses: ProcessStartInfo with
# UseShellExecute=$false and CreateNoWindow=$true, stdio pumped asynchronously. `Start-Process
# -WindowStyle Hidden` is NOT a guarantee (with redirected stdio the window style is not applied).
#
# Limit of this layer: CreateNoWindow gives the child *no console*, so a grandchild started by a tool
# that does not itself pass CreateNoWindow allocates its own console. The launch sites that do that are
# audit items for their owners (tools/soak-link.ps1:Start-Child, tools/link-idle-check.ps1); until they
# are fixed, the stages that call them are not run here (see docs/EVIDENCE.md, "Windowless launches").
function Start-HiddenChild {
    param(
        [string]$FilePath,
        [string[]]$Arguments = @(),
        [string]$OutPath = "",
        [string]$ErrPath = "",
        [string]$WorkingDirectory = ""
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $FilePath
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    if ($WorkingDirectory) { $psi.WorkingDirectory = $WorkingDirectory }
    if ($OutPath) { $psi.RedirectStandardOutput = $true }
    if ($ErrPath) { $psi.RedirectStandardError = $true }
    foreach ($value in $Arguments) { [void]$psi.ArgumentList.Add([string]$value) }
    $p = New-Object System.Diagnostics.Process
    $p.StartInfo = $psi
    [void]$p.Start()
    $p | Add-Member -NotePropertyName OutTask -NotePropertyValue $(if ($OutPath) { $p.StandardOutput.ReadToEndAsync() } else { $null }) -Force
    $p | Add-Member -NotePropertyName ErrTask -NotePropertyValue $(if ($ErrPath) { $p.StandardError.ReadToEndAsync() } else { $null }) -Force
    return $p
}

# Reads a Start-HiddenChild stdio task, but never blocks forever: after the child exits, a grandchild
# may still hold the inherited pipe. Returns "" when the task had not completed in the bound.
function Read-ChildStream {
    param($Task, [int]$TimeoutMs = 5000)
    if (-not $Task) { return "" }
    try {
        if ($Task.Wait($TimeoutMs)) { return [string]$Task.GetAwaiter().GetResult() }
    }
    catch { }
    return ""
}

# Waits for a Start-HiddenChild process, kills its tree on timeout, and writes its stdio to the paths
# it was started with. Exit 124 and TimedOut=$true mean the budget expired.
function Wait-HiddenChild {
    param($Process, [string]$OutPath = "", [string]$ErrPath = "", [int]$TimeoutSec = 0)
    $timedOut = $false
    if ($TimeoutSec -gt 0) { $timedOut = -not $Process.WaitForExit($TimeoutSec * 1000) }
    else { $Process.WaitForExit() }
    if ($timedOut) {
        try { $Process.Kill($true) } catch { }
        try { [void]$Process.WaitForExit(10000) } catch { }
    }
    # Bounded read: the parent is gone, but a grandchild that inherited the pipe can still hold it
    # open, and an unbounded Wait would hang the stage (and skip the caller's stray sweep). Five
    # seconds is enough for the OS to flush; anything held longer belongs to a process the caller is
    # about to kill.
    $out = Read-ChildStream $Process.OutTask
    $err = Read-ChildStream $Process.ErrTask
    if ($OutPath) { Write-Utf8 $OutPath ($out + "`n") }
    if ($ErrPath) { Write-Utf8 $ErrPath ($err + "`n") }
    $exit = 124
    if (-not $timedOut) { try { $exit = $Process.ExitCode } catch { $exit = 127 } }
    [pscustomobject]@{ TimedOut = $timedOut; Exit = $exit; Out = $out; Err = $err }
}

# Same result shape as Invoke-Native, with a wall-clock bound: a stage that must not hang (the Link
# soak) passes TimeoutSec and gets exit 124 plus TimedOut=$true when the child had to be killed.
# TimeoutSec 0 is exactly Invoke-Native, so callers opt in.
function Invoke-NativeTimed {
    param(
        [string]$Command,
        [string[]]$Arguments = @(),
        [string]$LogFile = "",
        [int]$TimeoutSec = 0
    )
    if ($TimeoutSec -le 0) {
        $plain = Invoke-Native $Command $Arguments $LogFile
        $plain | Add-Member -NotePropertyName TimedOut -NotePropertyValue $false -Force
        return $plain
    }
    $display = Format-Command $Command $Arguments
    $outPath = if ($LogFile) { $LogFile } else { Join-Path ([IO.Path]::GetTempPath()) ("evidence-" + [guid]::NewGuid().ToString('N') + ".txt") }
    $errPath = "$outPath.err"
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-HiddenChild -FilePath $Command -Arguments $Arguments -OutPath $outPath -ErrPath $errPath -WorkingDirectory $script:RepoRoot
    $done = Wait-HiddenChild -Process $p -OutPath $outPath -ErrPath $errPath -TimeoutSec $TimeoutSec
    $timedOut = [bool]$done.TimedOut
    $sw.Stop()
    $exit = $done.Exit
    $lines = @()
    if (Test-Path -LiteralPath $outPath) { $lines += @(Get-Content -LiteralPath $outPath) }
    if (Test-Path -LiteralPath $errPath) { $lines += @(Get-Content -LiteralPath $errPath) }
    $text = Strip-Ansi (($lines -join "`n"))
    if ($LogFile) { Write-Utf8 $LogFile ($text + "`n") }
    if (Test-Path -LiteralPath $errPath) { Remove-Item -LiteralPath $errPath -Force -ErrorAction SilentlyContinue }
    [pscustomobject]@{
        Command  = $display
        Exit     = $exit
        Seconds  = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
        Lines    = @($text -split "`n")
        Output   = $text
        Log      = $outPath
        TimedOut = $timedOut
    }
}

function Get-GitState {
    # Hidden child, not `&`: a console-less parent would give git its own console window.
    $headRun = Invoke-Native 'git' @('-C', $script:RepoRoot, 'rev-parse', 'HEAD')
    $head = $headRun.Lines
    if ($headRun.Exit -ne 0) { throw "git is not usable in $($script:RepoRoot)" }
    $statusRun = Invoke-Native 'git' @('-C', $script:RepoRoot, 'status', '--porcelain')
    $statusLines = @($statusRun.Lines)
    $status = ($statusLines -join "`n")
    $hash = [BitConverter]::ToString(
        [Security.Cryptography.SHA256]::Create().ComputeHash(
            [Text.Encoding]::UTF8.GetBytes($status)
        )
    ).Replace('-', '').ToLowerInvariant()
    [pscustomobject]@{
        Head       = ([string]$head).Trim()
        DirtyCount = $statusLines.Count
        DirtyHash  = $hash
        Status     = $status
    }
}

function Get-ExeFacts {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $null }
    $item = Get-Item -LiteralPath $Path
    $hash = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    [pscustomobject]@{
        Path        = $Path
        Length      = $item.Length
        LastWrite   = $item.LastWriteTime.ToString('o')
        Sha256      = $hash
    }
}

function Get-NewestSource {
    $roots = @(
        @{ Path = (Join-Path $script:RepoRoot 'app\src'); Include = @('*.rs') },
        @{ Path = (Join-Path $script:RepoRoot 'crates'); Include = @('*.rs', '*.toml') },
        @{ Path = (Join-Path $script:RepoRoot 'ui-qt'); Include = @('*.cpp', '*.h', '*.hpp', '*.qml', '*.qrc', '*.js', 'CMakeLists.txt', '*.cmake') },
        @{ Path = (Join-Path $script:RepoRoot 'include'); Include = @('*.h') },
        @{ Path = (Join-Path $script:RepoRoot 'vendor'); Include = @('*.rs') }
    )
    $files = New-Object System.Collections.Generic.List[object]
    foreach ($root in $roots) {
        if (-not (Test-Path -LiteralPath $root.Path)) { continue }
        $found = Get-ChildItem -LiteralPath $root.Path -Recurse -File -Include $root.Include -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -notmatch '[\\/](target|build[^\\/]*|\.git|examples|tests)[\\/]' }
        foreach ($f in $found) { $files.Add($f) }
    }
    foreach ($name in @('app\build.rs', 'app\Cargo.toml', 'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'rust-toolchain')) {
        $p = Join-Path $script:RepoRoot $name
        if (Test-Path -LiteralPath $p) { $files.Add((Get-Item -LiteralPath $p)) }
    }
    $files | Sort-Object LastWriteTime -Descending | Select-Object -First 1
}

function Add-Check {
    param([string]$Name, [string]$Status, [string]$Detail)
    $script:Checks.Add([pscustomobject]@{ Name = $Name; Status = $Status; Detail = $Detail })
}

function New-Stage {
    param([string]$Name, [string]$Dir)
    [pscustomobject]@{
        Name      = $Name
        Status    = "PASS"
        Dir       = $Dir
        Started   = (Get-Date)
        Seconds   = 0
        Note      = ""
        Headers   = @()
        Rows      = New-Object System.Collections.Generic.List[object]
        Commands  = New-Object System.Collections.Generic.List[object]
        Artifacts = New-Object System.Collections.Generic.List[string]
    }
}

function Add-Row {
    param($Stage, [string[]]$Values)
    $Stage.Rows.Add($Values)
}

function Add-Command {
    param($Stage, $Result, [string]$Gate, [string]$Artifact = "")
    $Stage.Commands.Add([pscustomobject]@{
        Command  = $Result.Command
        Gate     = $Gate
        Exit     = $Result.Exit
        Seconds  = $Result.Seconds
        Artifact = $Artifact
    })
}

function Complete-Artifacts {
    param($Stage)
    if ($Stage.Dir -and (Test-Path -LiteralPath $Stage.Dir)) {
        Get-ChildItem -LiteralPath $Stage.Dir -Recurse -File -ErrorAction SilentlyContinue |
            ForEach-Object { $Stage.Artifacts.Add($_.FullName) }
    }
    $Stage.Seconds = [Math]::Round(((Get-Date) - $Stage.Started).TotalSeconds, 1)
}

function Status-Worst {
    param([string[]]$Statuses)
    if ($Statuses -contains 'FAIL') { return 'FAIL' }
    if ($Statuses -contains 'WARN') { return 'WARN' }
    if ($Statuses -contains 'SKIPPED') { return 'SKIPPED' }
    return 'PASS'
}

function Stop-StrayApps {
    param([string]$Why = "")
    $apps = @(Get-Process -Name ferrous, ferrous_qt -ErrorAction SilentlyContinue)
    if ($apps.Count -eq 0) { return }
    foreach ($app in $apps) {
        Write-Log ("  stopping stray {0} (pid {1}) {2}" -f $app.ProcessName, $app.Id, $Why) "Yellow"
        try {
            if ($app.MainWindowHandle -ne 0) { [void]$app.CloseMainWindow() }
            if (-not $app.WaitForExit(10000)) { Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue }
        }
        catch { }
    }
}

# ---------------------------------------------------------------------------------------------
# Screenshot of whichever Ferrous app the probe is driving.
# ---------------------------------------------------------------------------------------------
function Initialize-Shot {
    if (-not ('EvWin' -as [type])) {
        Add-Type -AssemblyName System.Drawing
        Add-Type -AssemblyName System.Windows.Forms
        Add-Type @'
using System;
using System.Runtime.InteropServices;
public class EvWin {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
}
'@
    }
}

function Save-ScreenRect {
    param([string]$Path, [int]$X, [int]$Y, [int]$W, [int]$H)
    $bmp = [System.Drawing.Bitmap]::new($W, $H)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.CopyFromScreen($X, $Y, 0, 0, $bmp.Size)
        $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    }
    finally {
        $g.Dispose()
        $bmp.Dispose()
    }
}

function Wait-AppShot {
    param([string]$Path, $Child = $null, [int]$TimeoutSec = 90)
    Initialize-Shot
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    $proc = $null
    while ((Get-Date) -lt $deadline) {
        $proc = @(Get-Process -Name ferrous, ferrous_qt -ErrorAction SilentlyContinue |
            Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1)[0]
        if ($proc) { break }
        if ($Child -and $Child.HasExited) { break }
        Start-Sleep -Milliseconds 500
    }
    if ($proc) {
        Start-Sleep -Seconds 3
        $h = $proc.MainWindowHandle
        [void][EvWin]::ShowWindow($h, 9)          # SW_RESTORE
        [void][EvWin]::BringWindowToTop($h)
        [void][EvWin]::SetForegroundWindow($h)
        Start-Sleep -Milliseconds 700
        $foreground = ([EvWin]::GetForegroundWindow() -eq $h)
        $r = New-Object EvWin+RECT
        if ([EvWin]::GetWindowRect($h, [ref]$r)) {
            $w = [Math]::Max(1, $r.Right - $r.Left)
            $hh = [Math]::Max(1, $r.Bottom - $r.Top)
            Save-ScreenRect $Path $r.Left $r.Top $w $hh
            return [pscustomobject]@{
                Path = $Path; Source = "app"; Foreground = $foreground
                Detail = "$($proc.ProcessName) pid $($proc.Id) ${w}x${hh}"
            }
        }
    }
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    Save-ScreenRect $Path $bounds.X $bounds.Y $bounds.Width $bounds.Height
    [pscustomobject]@{
        Path = $Path; Source = "desktop"; Foreground = $false
        Detail = "no Ferrous window captured; desktop only"
    }
}

function Invoke-ProbeProcess {
    param(
        [string]$Name,
        [string]$Script,
        [string[]]$Arguments,
        [string]$StageDir,
        [int]$TimeoutSec = 2400
    )
    $stdout = Join-Path $StageDir "$Name.stdout.txt"
    $stderr = Join-Path $StageDir "$Name.stderr.txt"
    $shotPath = Join-Path $StageDir "$Name-shot.png"
    $pwsh = (Get-Command pwsh).Source
    $childArgs = @('-NoProfile', '-File', $Script) + @($Arguments)
    $display = Format-Command $pwsh $childArgs
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $p = Start-HiddenChild -FilePath $pwsh -Arguments $childArgs -OutPath $stdout -ErrPath $stderr -WorkingDirectory $script:RepoRoot
    $shot = Wait-AppShot -Path $shotPath -Child $p -TimeoutSec 90
    $done = Wait-HiddenChild -Process $p -OutPath $stdout -ErrPath $stderr -TimeoutSec $TimeoutSec
    $sw.Stop()
    if ($done.TimedOut) {
        return [pscustomobject]@{
            Command = $display; Exit = 124; Seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
            Output = "probe exceeded $TimeoutSec s"; Log = $stdout; Shot = $shot; Result = "TIMEOUT"
        }
    }
    $text = @()
    if (Test-Path -LiteralPath $stdout) { $text += Get-Content -LiteralPath $stdout -Raw }
    if (Test-Path -LiteralPath $stderr) { $text += Get-Content -LiteralPath $stderr -Raw }
    $text = Strip-Ansi (($text -join "`n"))
    $result = ""
    $m = [regex]::Match($text, 'RESULT=([^\r\n]+)')
    if ($m.Success) { $result = $m.Groups[1].Value.Trim() }
    [pscustomobject]@{
        Command = $display; Exit = $done.Exit; Seconds = [Math]::Round($sw.Elapsed.TotalSeconds, 1)
        Output = $text; Log = $stdout; Shot = $shot; Result = $result
    }
}

# ---------------------------------------------------------------------------------------------
# Stages
# ---------------------------------------------------------------------------------------------
function Invoke-GateStage {
    $dir = Join-Path $OutDir 'gate'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $stage = New-Stage 'gate' $dir
    $stage.Headers = @('Command', 'Exit', 'Verdict', 'Artefact', 'Gate source')
    $checks = @(
        @{ Name = 'fmt'; Args = @('fmt', '--all', '--', '--check'); Gate = 'CLAUDE.md Commands: cargo fmt --all -- --check' },
        @{ Name = 'clippy'; Args = @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'); Gate = 'CLAUDE.md Commands: cargo clippy --workspace --all-targets -- -D warnings' },
        @{ Name = 'test'; Args = @('test', '--workspace'); Gate = 'CLAUDE.md Commands: cargo test --workspace' }
    )
    $stopped = $false
    foreach ($check in $checks) {
        $log = Join-Path $dir "$($check.Name).txt"
        if ($stopped) {
            Add-Row $stage @($check.Name, "-", "SKIPPED", $log, $check.Gate)
            continue
        }
        Write-Log ("  gate: {0}" -f $check.Name)
        $r = Invoke-Native 'cargo' $check.Args $log
        Add-Command $stage $r $check.Gate $log
        $verdict = if ($r.Exit -eq 0) { 'PASS' } else { 'FAIL' }
        Add-Row $stage @($r.Command, "$($r.Exit)", $verdict, $log, $check.Gate)
        if ($verdict -eq 'FAIL') {
            $stage.Status = 'FAIL'
            $stage.Note = "cargo $($check.Name) failed (exit $($r.Exit)); tail: " + (($r.Lines | Select-Object -Last 3) -join ' / ')
            $stopped = $true
        }
    }
    Complete-Artifacts $stage
    return $stage
}

function Invoke-BenchStage {
    $dir = Join-Path $OutDir 'bench'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $stage = New-Stage 'bench' $dir
    $stage.Headers = @('Row', 'Scene', 'FPS', 'Work baseline -> measured (ms)', 'Passes/frame', 'Copies/frame', 'Read-backs/frame', 'Verdict', 'Artefact')
    $benchBase = $null
    if (Test-Path -LiteralPath $script:BaselineFull) {
        try { $benchBase = Get-Content -LiteralPath $script:BaselineFull -Raw | ConvertFrom-Json } catch { }
    }
    $build = Invoke-Native 'cargo' @('build', '--release', '-p', 'ferrous-engine', '--example', 'render_bench') (Join-Path $dir 'build.txt')
    Add-Command $stage $build 'render_bench is the measured binary for docs/BENCHMARKS.md and docs/PIPELINE-BUDGET.md' (Join-Path $dir 'build.txt')
    if ($build.Exit -ne 0) {
        $stage.Status = 'FAIL'
        $stage.Note = "render_bench build failed (exit $($build.Exit))"
        Add-Row $stage @('(build)', '-', '-', '-', '-', '-', '-', 'FAIL', (Join-Path $dir 'build.txt'))
        Complete-Artifacts $stage
        return $stage
    }
    if (-not (Test-Path -LiteralPath $script:BenchFull)) {
        $stage.Status = 'FAIL'
        $stage.Note = "render_bench.exe not found at $($script:BenchFull) after the build"
        Add-Row $stage @('(build)', '-', '-', '-', '-', '-', '-', 'FAIL', (Join-Path $dir 'build.txt'))
        Complete-Artifacts $stage
        return $stage
    }
    $rows = @(
        @{ Row = 'static'; Scene = 'static'; Env = @{} },
        @{ Row = 'heavy'; Scene = 'heavy'; Env = @{} },
        @{ Row = 'filters'; Scene = 'filters'; Env = @{} },
        @{ Row = 'ring@60'; Scene = 'ring'; Env = @{ FERROUS_BENCH_RING_FPS = '60' } },
        @{ Row = 'ring@30'; Scene = 'ring'; Env = @{ FERROUS_BENCH_RING_FPS = '30' } },
        @{ Row = 'encode'; Scene = 'encode'; Env = @{} },
        @{ Row = 'encode4k'; Scene = 'encode4k'; Env = @{} }
    )
    $known = @('light', 'static', 'filters', 'heavy', '4k', 'encode', 'encode4k', 'ring', 'studio',
        'projector1', 'projector2', 'projector3', 'projector-idle', 'multiview', 'filters-ab')
    $stopped = $false
    foreach ($row in $rows) {
        $slug = ($row.Row -replace '[^A-Za-z0-9._-]', '-')
        $json = Join-Path $dir "$slug.json"
        $txt = Join-Path $dir "$slug.txt"
        if ($stopped) {
            Add-Row $stage @($row.Row, $row.Scene, '-', '-', '-', '-', '-', 'SKIPPED', $json)
            continue
        }
        if ($row.Scene -notin $known) {
            Add-Row $stage @($row.Row, $row.Scene, '-', '-', '-', '-', '-', 'SKIPPED', '(scene not in render_bench)')
            $stopped = $true
            $stage.Status = 'FAIL'
            $stage.Note = "render_bench has no scene named $($row.Scene)"
            continue
        }
        Write-Log ("  bench: {0}" -f $row.Row)
        $r = Invoke-Native $script:BenchFull @("$BenchSeconds", 'gpu', $row.Scene, '--warmup', '3', '--json', $json) $txt $row.Env
        Add-Command $stage $r 'render_bench row; baseline gate lives in tools/pipeline-budget.ps1 (docs/PIPELINE-BUDGET.md)' $json
        $fps = '-'; $work = '-'; $passes = '-'; $copies = '-'; $reads = '-'
        $ok = $false
        if ($r.Exit -eq 0 -and (Test-Path -LiteralPath $json)) {
            try {
                $doc = Get-Content -LiteralPath $json -Raw | ConvertFrom-Json
                $ok = $true
                if ($doc.frame.intervalMs.mean -gt 0) {
                    $fps = ('{0:N1}' -f (1000.0 / [double]$doc.frame.intervalMs.mean))
                }
                $work = ('{0:N2}' -f [double]$doc.frame.workMs.mean)
                if ($doc.pipe.available) {
                    $passes = ('{0:N2}' -f [double]$doc.pipe.passesPerFrame.total)
                    $copies = ('{0:N2}' -f (
                        [double]$doc.pipe.copiesPerFrame.canvas +
                        [double]$doc.pipe.copiesPerFrame.repeat +
                        ([double]($doc.pipe.copiesPerFrame.slot | ForEach-Object { if ($_ -eq $null) { 0 } else { $_ } }))
                    ))
                    $reads = ('{0:N2}' -f [double]$doc.pipe.readbacksPerFrame.total)
                }
            }
            catch { $ok = $false }
        }
        $verdict = if ($ok) { 'PASS' } else { 'FAIL' }
        $workCell = $work
        if ($ok -and $benchBase) {
            $names = @($benchBase.scenes.PSObject.Properties.Name)
            if ($names -contains $row.Scene) {
                $b = $benchBase.scenes.$row.Scene
                if ($b -and -not $b.pending -and $b.workMs) {
                    $workCell = ('{0:N2} -> {1}' -f [double]$b.workMs.mean, $work)
                }
                else {
                    $workCell = "NEW $work"
                }
            }
            else {
                $workCell = "NEW $work"
            }
        }
        elseif ($ok) {
            $workCell = "NEW $work"
        }
        Add-Row $stage @($row.Row, $row.Scene, $fps, $workCell, $passes, $copies, $reads, $verdict, $json)
        if ($verdict -eq 'FAIL') {
            $stage.Status = 'FAIL'
            $stage.Note = "$($row.Row) failed (exit $($r.Exit)); see $txt"
            $stopped = $true
        }
    }
    Complete-Artifacts $stage
    return $stage
}

function Invoke-BudgetStage {
    $dir = Join-Path $OutDir 'budget'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $stage = New-Stage 'budget' $dir
    $stage.Headers = @('Scene', 'Work baseline -> measured', 'Passes/frame b -> m', 'Copies/frame b -> m', 'Read-backs/frame b -> m', 'Row verdict')
    $csv = Join-Path $dir 'rows.csv'
    if (-not (Test-Path -LiteralPath $script:BenchFull)) {
        $build = Invoke-Native 'cargo' @('build', '--release', '-p', 'ferrous-engine', '--example', 'render_bench') (Join-Path $dir 'build.txt')
        Add-Command $stage $build 'render_bench is the measured binary for the budget gate' (Join-Path $dir 'build.txt')
        if ($build.Exit -ne 0) {
            $stage.Status = 'FAIL'
            $stage.Note = "render_bench build failed (exit $($build.Exit))"
            Complete-Artifacts $stage
            return $stage
        }
    }
    Write-Log "  budget: tools/pipeline-budget.ps1"
    $r = Invoke-Native (Get-Command pwsh).Source @(
        '-NoProfile', '-File', (Join-Path $script:RepoRoot 'tools\pipeline-budget.ps1'),
        '-Csv', $csv, '-BaselinePath', $script:BaselineFull
    ) (Join-Path $dir 'budget.txt')
    Add-Command $stage $r 'tools/pipeline-budget.ps1 vs tools/pipeline-budget-baseline.json (docs/PIPELINE-BUDGET.md; passes/copies/read-backs have zero tolerance; documented trades are capped in baseline.accepted and listed in accepted.json)' $csv
    if ($r.Exit -eq 2) {
        $stage.Status = 'FAIL'
        $stage.Note = "pipeline budget regressed against the baseline (exit 2)"
    }
    elseif ($r.Exit -ne 0) {
        $stage.Status = 'FAIL'
        $stage.Note = "pipeline budget refused or errored (exit $($r.Exit)); tail: " + (($r.Lines | Select-Object -Last 3) -join ' / ')
    }
    $baseline = $null
    if (Test-Path -LiteralPath $script:BaselineFull) {
        try { $baseline = Get-Content -LiteralPath $script:BaselineFull -Raw | ConvertFrom-Json } catch { }
    }
    # Accepted trades: documented, capped exceptions the gate reports as PASS. They
    # are part of the baseline's non-regression contract, so they are listed in the
    # artefact and in the stage note; the tool is the authority on whether they apply
    # (it validates the cap and the docs marker), this stage only surfaces them.
    $accepted = @()
    if ($baseline -and $baseline.PSObject.Properties['accepted'] -and $baseline.accepted) {
        $accepted = @($baseline.accepted | ForEach-Object {
            [pscustomobject]@{
                scene  = $_.scene
                metric = $_.metric
                max    = $_.max
                reason = $_.reason
                doc    = $_.doc
            }
        })
        ConvertTo-Json -InputObject @($accepted) -Depth 4 |
            Set-Content -LiteralPath (Join-Path $dir 'accepted.json') -Encoding utf8
        $names = ($accepted | ForEach-Object { '{0}/{1} <= {2}' -f $_.scene, $_.metric, $_.max }) -join '; '
        $acceptedNote = ("{0} accepted trade(s) recorded in the baseline (docs/PIPELINE-BUDGET.md): {1}" -f $accepted.Count, $names)
        $stage.Note = if ($stage.Note) { "$($stage.Note); $acceptedNote" } else { $acceptedNote }
    }
    $measured = @{}
    if (Test-Path -LiteralPath $csv) {
        try {
            $rows = @(Import-Csv -LiteralPath $csv)
            foreach ($group in ($rows | Group-Object Scene)) {
                $sorted = @($group.Group | Sort-Object { [double]$_.WorkMeanMs })
                $measured[$group.Name] = $sorted[[Math]::Floor($sorted.Count / 2)]
            }
        }
        catch { }
    }
    $scenes = @()
    if ($baseline -and $baseline.scenes) {
        $scenes += @($baseline.scenes.PSObject.Properties.Name | Where-Object { $_ })
    }
    foreach ($name in $measured.Keys) { if ($name -and $name -notin $scenes) { $scenes += $name } }
    if ($scenes.Count -eq 0) {
        Add-Row $stage @('(none)', '-', '-', '-', '-', 'NO RUN')
    }
    foreach ($scene in $scenes) {
        $base = $null
        if ($baseline -and ($baseline.scenes.PSObject.Properties.Name -contains $scene)) {
            $base = $baseline.scenes.$scene
        }
        $m = $measured[$scene]
        if (-not $m) {
            Add-Row $stage @($scene, 'baseline only', '-', '-', '-', 'NO RUN')
            continue
        }
        if (-not $base -or $base.pending -or -not $base.pipe) {
            Add-Row $stage @(
                $scene,
                ("NEW {0:N2} ms" -f [double]$m.WorkMeanMs),
                ("NEW {0:N2}" -f [double]$m.TotalPassesPerFrame),
                ("NEW {0:N2}" -f ([double]$m.CanvasCopiesPerFrame + [double]$m.RepeatCopiesPerFrame)),
                ("NEW {0:N2}" -f [double]$m.ReadbacksPerFrame),
                "NEW (no baseline row)"
            )
            continue
        }
        $workBase = [double]$base.workMs.mean
        $work = [double]$m.WorkMeanMs
        $passBase = [double]$base.pipe.totalPasses
        $pass = [double]$m.TotalPassesPerFrame
        $copyBase = [double]$base.pipe.canvasCopies + [double]$base.pipe.repeatCopies
        $copy = [double]$m.CanvasCopiesPerFrame + [double]$m.RepeatCopiesPerFrame
        $readBase = [double]$base.pipe.readbacks
        $read = [double]$m.ReadbacksPerFrame
        $tWork = if ($baseline.tolerances) { [double]$baseline.tolerances.workRelative } else { 0.20 }
        $tCopy = if ($baseline.tolerances) { [double]$baseline.tolerances.copiesAbsolutePerFrame } else { 0.0 }
        $tPass = if ($baseline.tolerances) { [double]$baseline.tolerances.passesAbsolutePerFrame } else { 0.0 }
        $delta = if ($workBase -gt 0) { ($work - $workBase) / $workBase * 100.0 } else { 0.0 }
        $bad = ($work -gt $workBase * (1.0 + $tWork)) -or
               ($pass - $passBase -gt $tPass) -or
               ($copy - $copyBase -gt $tCopy) -or
               ($read - $readBase -gt $tCopy)
        # An accepted trade is a PASS: the tool validated the entry's cap and its
        # docs marker before the run (exit 0). List the metric it covers in the cell
        # so the artefact never looks like an unexplained "PASS (accepted)".
        $acceptedHere = @($accepted | Where-Object { $_.scene -eq $scene })
        $verdict = if ($bad -and $acceptedHere.Count -gt 0) {
            'PASS (accepted: {0})' -f (($acceptedHere | ForEach-Object { $_.metric }) -join ', ')
        } elseif ($bad) {
            'REGRESSED'
        } else {
            'PASS'
        }
        Add-Row $stage @(
            $scene,
            ("{0:N2} -> {1:N2} ms ({2:+0.0;-0.0;0.0} %)" -f $workBase, $work, $delta),
            ("{0:N2} -> {1:N2}" -f $passBase, $pass),
            ("{0:N2} -> {1:N2}" -f $copyBase, $copy),
            ("{0:N2} -> {1:N2}" -f $readBase, $read),
            $verdict
        )
    }
    # A run that measured nothing is a gap, not a pass: the tool's exit 0 only says "no unaccepted
    # regressions among the scenes it compared".
    if ($stage.Status -ne 'FAIL' -and $measured.Count -eq 0) {
        $stage.Status = 'SKIPPED'
        $stage.Note = 'pipeline-budget measured no scene (see budget.txt); a run that measured nothing is a gap, not a pass'
    }
    Complete-Artifacts $stage
    return $stage
}

function Invoke-ProbeStage {
    $dir = Join-Path $OutDir 'probe'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $stage = New-Stage 'probe' $dir
    $stage.Headers = @('Probe', 'Verdict', 'Measured / key lines', 'Gate', 'Artefacts')
    $probes = @(
        @{
            Name = 'idle'; Script = (Join-Path $script:RepoRoot 'tools\idle-probe.ps1')
            Args = @('-Exe', $script:ClassicFull, '-Minutes', '1', '-OutDir', (Join-Path $dir 'idle'))
            Gate = 'idle-probe.ps1: idle-closed GPU mean <= 0.25 % PASS, <= 1.0 % WARN, > 1.0 % FAIL'
            Codes = @{ 0 = 'PASS'; 1 = 'WARN'; 2 = 'FAIL'; 3 = 'SKIPPED'; 4 = 'SKIPPED' }
        },
        @{
            Name = 'hover'; Script = (Join-Path $script:RepoRoot 'tools\hover-probe.ps1')
            Args = @('-Exe', $script:ClassicFull, '-OutDir', (Join-Path $dir 'hover'))
            Gate = 'hover-probe.ps1: informational (idle/hover GPU means and the delta); no pass/fail gate'
            Codes = @{ 0 = 'INFO'; default = 'FAIL' }
        },
        @{
            Name = 'cursor'; Script = (Join-Path $script:RepoRoot 'tools\cursor-probe.ps1')
            Args = @('-Exe', $script:ClassicFull, '-OutDir', (Join-Path $dir 'cursor'))
            Gate = 'cursor-probe.ps1: pointer-only publishes > 0, published 0/s, copies 0.0/frame, no POINTER_STALL/cursor: failure'
            Codes = @{ 0 = 'PASS'; 1 = 'WARN'; 2 = 'FAIL'; 3 = 'SKIPPED'; 4 = 'SKIPPED' }
        },
        @{
            Name = 'encode'; Script = (Join-Path $script:RepoRoot 'tools\encode-probe.ps1')
            Args = @('-Exe', $script:ClassicFull, '-BenchExe', $script:BenchFull, '-OutDir', (Join-Path $dir 'encode'), '-Keep')
            Gate = 'encode-probe.ps1: its own gates (record/report facts, 4K row, encode speed); docs/wip/perf/AUDIT-ENCODE-OUTPUT.md'
            Codes = @{ 0 = 'PASS'; default = 'FAIL' }
        }
    )
    foreach ($probe in $probes) {
        Write-Log ("  probe: {0}" -f $probe.Name)
        $r = Invoke-ProbeProcess -Name $probe.Name -Script $probe.Script -Arguments $probe.Args -StageDir $dir
        Add-Command $stage ([pscustomobject]@{ Command = $r.Command; Exit = $r.Exit; Seconds = $r.Seconds }) $probe.Gate $r.Log
        $verdict = Get-ProbeVerdict -Name $probe.Name -Exit $r.Exit -Result $r.Result -Codes $probe.Codes
        $measured = ''
        $out = $r.Output
        switch ($probe.Name) {
            'idle' {
                $measured = (@([regex]::Matches($out, '(?m)^(idle-closed|idle-open|mouse-sweep)[^\r\n]*') | ForEach-Object { $_.Value } | Select-Object -First 4) -join '; ')
            }
            'hover' {
                $measured = (@([regex]::Matches($out, '(?m)^(idle|hover|delta)\s*:[^\r\n]*') | ForEach-Object { $_.Value } | Select-Object -First 3) -join '; ')
            }
            'cursor' {
                $measured = (@([regex]::Matches($out, '(?m)^.*(pointer-only|published|copies)[^\r\n]*') | ForEach-Object { $_.Value } | Select-Object -First 4) -join '; ')
            }
            'encode' {
                $measured = @([regex]::Matches($out, '(?m)^RESULT=[^\r\n]*') | ForEach-Object { $_.Value }) -join '; '
            }
        }
        if ($probe.Name -eq 'idle' -or $probe.Name -eq 'hover') {
            # Every GPU stage records both instruments: the status-checked per-engine counters (with
            # the discarded count) and the whole-GPU nvidia-smi figure with the other GPU processes.
            $gpuLines = @([regex]::Matches($out, '(?m)^(gpu method|other GPU processes|whole-GPU|gpu counter validity)[^\r\n]*') |
                    ForEach-Object { $_.Value } | Select-Object -First 3)
            if ($gpuLines.Count -gt 0) {
                $measured = (@($measured, ($gpuLines -join '; ')) | Where-Object { $_ }) -join '; '
            }
        }
        if (-not $measured) { $measured = $r.Result }
        if ($measured.Length -gt 380) { $measured = $measured.Substring(0, 377) + '...' }
        $shot = if ($r.Shot) { $r.Shot.Path } else { '' }
        $artefact = (@($r.Log, $shot, (Join-Path $dir "$($probe.Name).json")) | Where-Object { $_ }) -join '; '
        Add-Row $stage @($probe.Name, $verdict, ($measured -replace '\|', '/'), $probe.Gate, $artefact)
        Stop-StrayApps "after $($probe.Name) probe"
    }
    $stage.Status = Status-Worst @($stage.Rows | ForEach-Object { $_[1] })
    Complete-Artifacts $stage
    return $stage
}

# A probe's verdict. The exit code is the probe's own category map; the RESULT= line can only
# *downgrade*: a tool that says FAIL is FAIL even if it exited 0, and a tool that declares a setup
# skip (SKIPPED/SETUP/REFUSED prefix) is SKIPPED. The old "(setup)" substring test is gone: it would
# turn a real `RESULT=FAIL (setup: ...)` into a gap. Only an exit code that maps to SKIPPED (3/4 on
# these tools) can be a gap when the result says FAIL.
function Get-ProbeVerdict {
    param([string]$Name, [int]$Exit, [string]$Result, [hashtable]$Codes)
    $verdict = if ($Codes.ContainsKey($Exit)) { [string]$Codes[$Exit] }
        elseif ($Codes.ContainsKey('default')) { [string]$Codes['default'] }
        else { 'FAIL' }
    if ($Result -match '^(SKIPPED|SETUP|REFUSED)\b') { return 'SKIPPED' }
    if ($Result -match '^FAIL\b' -and $verdict -ne 'SKIPPED') { return 'FAIL' }
    $verdict
}

# soak-app.ps1's report is the verdict (it writes soak.json with PASS/FAIL before it exits); the exit
# code is only a category when no report exists. Exit 3 is its pre-launch refusal (a live shell or the
# lock), but a failing check whose code is 3 also exits 3 - which is why the report must win.
function Get-SoakAppVerdict {
    param([int]$Exit, [string]$ReportPath)
    $verdict = $null
    if ($ReportPath -and (Test-Path -LiteralPath $ReportPath)) {
        try {
            $doc = Get-Content -LiteralPath $ReportPath -Raw | ConvertFrom-Json
            if ($doc.verdict) { $verdict = [string]$doc.verdict }
        }
        catch { }
    }
    if ($verdict) {
        switch ($verdict) {
            'PASS' {
                if ($Exit -eq 0) { return @{ Status = 'PASS'; Detail = 'soak.json verdict PASS' } }
                return @{ Status = 'FAIL'; Detail = "soak.json says PASS but soak-app exited $Exit (inconsistent; read soak.md)" }
            }
            'FAIL' { return @{ Status = 'FAIL'; Detail = 'soak.json verdict FAIL' } }
            'UNMEASURED' { return @{ Status = 'SKIPPED'; Detail = 'soak.json verdict UNMEASURED' } }
            'SETUP' { return @{ Status = 'SKIPPED'; Detail = 'soak.json verdict SETUP' } }
            default { return @{ Status = 'FAIL'; Detail = "soak.json verdict '$verdict' is not one soak-app writes" } }
        }
    }
    if ($Exit -eq 3) { return @{ Status = 'SKIPPED'; Detail = 'soak-app refused to start (live shell or lock held): exit 3, no report' } }
    if ($Exit -eq 0) { return @{ Status = 'FAIL'; Detail = 'soak-app exited 0 without writing soak.json (a missing report is not a pass)' } }
    return @{ Status = 'FAIL'; Detail = "soak-app exited $Exit without soak.json (crash or setup error; read the log)" }
}

# The attached two-PC report passes only on an anchored token: a sentence that merely mentions
# "RESULT=PASS" is not evidence of one, and a JSON snippet quoted inside prose is not a machine report.
function Test-TwoMachineReport {
    param([string]$Path)
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) {
        return @{ Pass = $false; Reason = "attached report not found: $Path" }
    }
    $text = ""
    try { $text = Get-Content -LiteralPath $Path -Raw } catch { }
    if ($text -match '(?m)^\s*RESULT\s*=\s*PASS\b') { return @{ Pass = $true; Reason = 'RESULT=PASS' } }
    if ($text -match '^\s*[\{\[]') {
        try {
            $doc = $text | ConvertFrom-Json
            $verdict = $null
            if ($doc.PSObject.Properties['result']) { $verdict = [string]$doc.result }
            elseif ($doc.PSObject.Properties['verdict']) { $verdict = [string]$doc.verdict }
            if ($verdict -eq 'PASS') { return @{ Pass = $true; Reason = 'JSON result/verdict PASS' } }
        }
        catch { }
    }
    return @{ Pass = $false; Reason = "attached report does not say RESULT=PASS: $Path" }
}

# One mapping for both Link runs: the verdict is soak-link.ps1's own report.json, never the exit code
# alone (exit 1 is FAIL in that script; only a run that never started has no report). The Link stage
# and the soak stage both call this, so they cannot disagree.
function Get-SoakLinkVerdict {
    param([int]$Exit, [string]$Output, [string]$ReportPath)
    $verdict = $null
    $doc = $null
    if ($ReportPath -and (Test-Path -LiteralPath $ReportPath)) {
        try {
            $doc = Get-Content -LiteralPath $ReportPath -Raw | ConvertFrom-Json
            if ($doc.verdict) { $verdict = [string]$doc.verdict }
        }
        catch { $doc = $null }
    }
    if ($verdict) {
        switch ($verdict) {
            'PASS' {
                if ($Exit -eq 0) { return @{ Status = 'PASS'; Detail = 'report.json verdict PASS' } }
                return @{ Status = 'FAIL'; Detail = "report.json says PASS but soak-link exited $Exit (inconsistent; read report.txt)" }
            }
            'FAIL' {
                $names = @()
                try { $names = @($doc.checks | Where-Object { $_.status -eq 'FAIL' } | ForEach-Object { $_.name }) } catch { }
                $tail = if ($names.Count -gt 0) { ($names | Select-Object -First 4) -join ', ' } else { 'see report.txt' }
                return @{ Status = 'FAIL'; Detail = "report.json verdict FAIL: $tail" }
            }
            'UNMEASURED' { return @{ Status = 'SKIPPED'; Detail = 'report.json verdict UNMEASURED' } }
            default { return @{ Status = 'FAIL'; Detail = "report.json verdict '$verdict' is not one soak-link writes" } }
        }
    }
    if ($Exit -eq 124) { return @{ Status = 'FAIL'; Detail = 'soak-link exceeded its time budget and was killed' } }
    if ($Exit -eq 1 -and $Output -match 'not built|Build it with') {
        return @{ Status = 'SKIPPED'; Detail = 'soak-link.ps1 did not find link_soak.exe (build it: cargo build -p ferrous-link --example link_soak)' }
    }
    return @{ Status = 'FAIL'; Detail = "soak-link.ps1 exited $Exit without report.json (crash or setup error; read the log)" }
}

# Safety interlock for the two stages that invoke soak-link.ps1. That script starts the two link_soak
# processes itself; if its Start-Child uses Start-Process with no window style, each child gets a
# visible console (measured; the two-console incident). The harness cannot hide those from above, so it
# refuses to start a tool in that shape rather than put consoles on someone's desktop.
function Get-SoakLinkWindowRisk {
    param([string]$Path)
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return '' }
    $tokens = $null; $errors = $null
    try { $ast = [System.Management.Automation.Language.Parser]::ParseFile($Path, [ref]$tokens, [ref]$errors) }
    catch { return '' }
    $fn = $ast.Find({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -eq 'Start-Child' }, $true)
    if (-not $fn) { return '' }
    $body = $fn.Extent.Text
    if ($body -notmatch 'Start-Process') { return '' }
    if ($body -match 'CreateNoWindow' -or $body -match '-WindowStyle\s+Hidden') { return '' }
    return 'soak-link.ps1 Start-Child launches link_soak with Start-Process and no window style, which puts two visible consoles on the desktop; refusing to run it (docs/EVIDENCE.md section 8)'
}


# The link stage starts soak-link, which starts two link_soak processes. If that chain crashes or the
# stage's budget kills it, the children must not outlive the run (a leftover console is worse than a
# failed run). Only processes that appeared during the stage are touched, never a foreign one.
function Get-LinkSoakIds {
    @(Get-Process -Name link_soak -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
}

function Stop-NewLinkSoaks {
    param([int[]]$Before = @())
    $new = @(Get-LinkSoakIds | Where-Object { $_ -notin $Before })
    if ($new.Count -gt 0) {
        Write-Log ("  killing {0} leftover link_soak process(es): {1}" -f $new.Count, ($new -join ', ')) 'Yellow'
        foreach ($soakId in $new) { try { Stop-Process -Id $soakId -Force -ErrorAction SilentlyContinue } catch { } }
    }
    $new
}

function Invoke-LinkStage {
    $dir = Join-Path $OutDir 'link'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $stage = New-Stage 'link' $dir
    $stage.Headers = @('Run', 'Minutes', 'Verdict', 'Artefact / detail')
    # Refuse before spending a build: soak-link.ps1 owns the link_soak launch, and an unpatched
    # Start-Child puts two consoles on the desktop. SKIPPED with the reason, never a silent PASS/FAIL.
    $risk = Get-SoakLinkWindowRisk (Join-Path $script:RepoRoot 'tools\soak-link.ps1')
    if ($risk) {
        $stage.Status = 'SKIPPED'
        $stage.Note = $risk
        Add-Row $stage @('soak-link (loopback)', "$LinkMinutes", 'SKIPPED', $risk)
        Complete-Artifacts $stage
        return $stage
    }
    # Dev, not release: the workspace's dev profile is [optimized + debuginfo], so this loopback
    # smoke measures the same code without a release build. Gates are counts/ratios/percentiles and do
    # not depend on the profile. Only a real throughput measurement needs the release binary.
    $build = Invoke-Native 'cargo' @('build', '-p', 'ferrous-link', '--example', 'link_soak') (Join-Path $dir 'build.txt')
    Add-Command $stage $build 'the loopback soak must run this tree''s link_soak; a build failure is SKIPPED with the reason, never a silent pass' (Join-Path $dir 'build.txt')
    if ($build.Exit -ne 0) {
        $stage.Status = 'SKIPPED'
        $stage.Note = "link_soak could not be built (exit $($build.Exit); see build.txt)"
        Add-Row $stage @('soak-link (loopback)', "$LinkMinutes", 'SKIPPED', "build failed (exit $($build.Exit)); see build.txt")
        Complete-Artifacts $stage
        return $stage
    }
    if (-not (Test-Path -LiteralPath $script:LinkSmokeFull -PathType Leaf)) {
        $stage.Status = 'SKIPPED'
        $stage.Note = "cargo reported success but $($script:LinkSmokeFull) is missing"
        Add-Row $stage @('soak-link (loopback)', "$LinkMinutes", 'SKIPPED', 'link_soak.exe missing after the build')
        Complete-Artifacts $stage
        return $stage
    }
    $soakOut = Join-Path $dir 'soak'
    # The soak's own run is LinkMinutes * 60 s plus its restart; 3 minutes of slack covers process
    # start, the analysis and teardown. Exceeding it is FAIL (it ran and did not finish), not SKIP.
    $budget = [int][Math]::Ceiling($LinkMinutes * 60.0) + 180
    Write-Log ("  link: soak-link {0} min (budget {1} s)" -f $LinkMinutes, $budget)
    $before = Get-LinkSoakIds
    try {
        $run = Invoke-NativeTimed (Get-Command pwsh).Source @(
            '-NoProfile', '-File', (Join-Path $script:RepoRoot 'tools\soak-link.ps1'),
            '-Exe', $script:LinkSmokeFull, '-Minutes', "$LinkMinutes", '-Codec', 'jpeg85',
            '-Output', $soakOut, '-Keep'
        ) (Join-Path $dir 'soak-link.txt') $budget
    }
    finally {
        $left = @(Stop-NewLinkSoaks -Before $before)
    }
    $report = Join-Path $soakOut 'report.json'
    Add-Command $stage $run 'soak-link.ps1 own gates (docs/wip/link-soak/REPORT.md); this stage reads report.json and re-implements none of them' $report
    $v = Get-SoakLinkVerdict -Exit $run.Exit -Output $run.Output -ReportPath $report
    if ($left.Count -gt 0) {
        # The harness leaked a child; that is a failure of the run even when every gate passed.
        $v = @{ Status = 'FAIL'; Detail = ("{0}; the run left {1} link_soak process(es) running (killed: {2})" -f $v.Detail, $left.Count, ($left -join ', ')) }
    }
    Add-Row $stage @('soak-link (loopback)', "$LinkMinutes", $v.Status, ("{0}; {1}" -f $v.Detail, $report))
    $stage.Status = $v.Status
    if ($v.Status -ne 'PASS') { $stage.Note = $v.Detail }
    Complete-Artifacts $stage
    return $stage
}

# The two-machine row is one row in two places (the normal path and the early return after a failed
# link build), so it is written once.
function Add-TwoMachineRow {
    param($Stage)
    if ($TwoMachineLink) {
        $two = Test-TwoMachineReport -Path $TwoMachineLink
        if ($two.Pass) {
            Add-Row $Stage @('Link two-machine', '-', 'PASS', (Resolve-Path -LiteralPath $TwoMachineLink).Path)
        }
        else {
            Add-Row $Stage @('Link two-machine', '-', 'SKIPPED', $two.Reason)
        }
    }
    else {
        Add-Row $Stage @('Link two-machine', '-', 'SKIPPED', 'needs a second PC; pass -TwoMachineLink <report> to attach it')
    }
}

function Invoke-SoakStage {
    $dir = Join-Path $OutDir 'soak'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $stage = New-Stage 'soak' $dir
    $stage.Headers = @('Run', 'Minutes', 'Verdict', 'Artefact / detail')
    $appOut = Join-Path $dir 'app'
    Write-Log ("  soak: app {0} min" -f $SoakMinutes)
    $app = Invoke-Native (Get-Command pwsh).Source @(
        '-NoProfile', '-File', (Join-Path $script:RepoRoot 'tools\soak-app.ps1'),
        '-Exe', $script:ClassicFull, '-Minutes', "$SoakMinutes", '-OutDir', $appOut, '-Keep'
    ) (Join-Path $dir 'app.txt')
    $appReport = Join-Path $appOut 'soak.json'
    Add-Command $stage $app 'soak-app.ps1 own gates (docs/wip/perf/SOAK-APP.md)' $appReport
    $appVerdict = Get-SoakAppVerdict -Exit $app.Exit -ReportPath $appReport
    Add-Row $stage @('soak-app (classic)', "$SoakMinutes", $appVerdict.Status, ("{0}; {1}" -f $appVerdict.Detail, $appReport))
    if ($appVerdict.Status -ne 'PASS') { $stage.Note = "soak-app: $($appVerdict.Detail)" }

    $linkExe = $script:LinkSoakFull
    $risk = Get-SoakLinkWindowRisk (Join-Path $script:RepoRoot 'tools\soak-link.ps1')
    if ($risk) {
        Add-Row $stage @('soak-link (loopback)', "$SoakMinutes", 'SKIPPED', $risk)
        Add-TwoMachineRow $stage
        $stage.Status = Status-Worst @($stage.Rows | ForEach-Object { $_[2] })
        Complete-Artifacts $stage
        return $stage
    }
    $build = Invoke-Native 'cargo' @('build', '--release', '-p', 'ferrous-link', '--example', 'link_soak') (Join-Path $dir 'link-build.txt')
    Add-Command $stage $build 'soak-link needs the release link_soak example from this tree' (Join-Path $dir 'link-build.txt')
    if ($build.Exit -ne 0) {
        Add-Row $stage @('soak-link (loopback)', "$SoakMinutes", 'SKIPPED', "link_soak.exe could not be built (exit $($build.Exit))")
        Add-TwoMachineRow $stage
        # The worst row wins: a failed soak-app above must not be masked by this SKIPPED link row.
        $stage.Status = Status-Worst @($stage.Rows | ForEach-Object { $_[2] })
        Complete-Artifacts $stage
        return $stage
    }
    $linkOut = Join-Path $dir 'link'
    $linkBudget = [int][Math]::Ceiling($SoakMinutes * 60.0) + 300
    Write-Log ("  soak: link {0} min (budget {1} s)" -f $SoakMinutes, $linkBudget)
    $link = Invoke-NativeTimed (Get-Command pwsh).Source @(
        '-NoProfile', '-File', (Join-Path $script:RepoRoot 'tools\soak-link.ps1'),
        '-Exe', $script:LinkSoakFull, '-Minutes', "$SoakMinutes", '-Output', $linkOut, '-Keep'
    ) (Join-Path $dir 'link.txt') $linkBudget
    $linkReport = Join-Path $linkOut 'report.json'
    Add-Command $stage $link 'soak-link.ps1 own gates (docs/wip/link-soak/REPORT.md)' $linkReport
    # The verdict is the tool's report (PASS/FAIL); the exit code alone is not enough because
    # soak-link.ps1 exits 1 for both a failed check and a setup refusal.
    $linkVerdict = Get-SoakLinkVerdict -Exit $link.Exit -Output $link.Output -ReportPath $linkReport
    Add-Row $stage @('soak-link (loopback)', "$SoakMinutes", $linkVerdict.Status, ("{0}; {1}" -f $linkVerdict.Detail, $linkReport))
    if ($linkVerdict.Status -ne 'PASS') { $stage.Note = "loopback Link: $($linkVerdict.Detail)" }

    Add-TwoMachineRow $stage
    $stage.Status = Status-Worst @($stage.Rows | ForEach-Object { $_[2] })
    Complete-Artifacts $stage
    return $stage
}

# ---------------------------------------------------------------------------------------------
# Prerequisites
# ---------------------------------------------------------------------------------------------
function Test-Prerequisites {
    $failures = New-Object System.Collections.Generic.List[string]
    $outFull = [IO.Path]::GetFullPath($OutDir)
    $repoFull = [IO.Path]::GetFullPath($script:RepoRoot)
    if ($outFull.TrimEnd('\') -ieq $repoFull.TrimEnd('\') -or
        $outFull.StartsWith($repoFull + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw "OutDir must be outside the repository: a file written inside it changes git status and invalidates the run. Use D:\perf\evidence\..."
    }

    # One run at a time.
    $lock = Join-Path $outFull '.evidence.lock'
    if (Test-Path -LiteralPath $lock) {
        $holder = (Get-Content -LiteralPath $lock -TotalCount 1)
        if ($holder -match '^\d+$' -and (Get-Process -Id ([int]$holder) -ErrorAction SilentlyContinue)) {
            throw "another evidence run holds $lock (pid $holder)"
        }
        Remove-Item -LiteralPath $lock -Force
    }
    Set-Content -LiteralPath $lock -Value @("$PID", $outFull, (Get-Date -Format o)) -Encoding utf8
    $script:LockPath = $lock

    # Tools. Only what the selected stages actually use.
    $needGpu = @($Stages | Where-Object { $_ -in @('bench', 'budget', 'probe', 'soak') }).Count -gt 0
    $needMedia = @($Stages | Where-Object { $_ -in @('probe', 'soak') }).Count -gt 0
    $neededTools = @('cargo', 'git')
    if ($needGpu) { $neededTools += 'nvidia-smi' }
    if ($needMedia) { $neededTools += @('ffmpeg', 'ffprobe', 'robocopy') }
    foreach ($tool in $neededTools) {
        $cmd = Get-Command $tool -ErrorAction SilentlyContinue
        if ($cmd) {
            Add-Check "tool: $tool" 'PASS' ($cmd.Source)
        }
        else {
            Add-Check "tool: $tool" 'FAIL' 'not on PATH'
            $failures.Add("required tool missing: $tool")
        }
    }

    # No other Ferrous output / encoder.
    if ($needGpu) {
        $apps = @(Get-Process -Name ferrous, ferrous_qt -ErrorAction SilentlyContinue)
        if ($apps.Count -eq 0) {
            Add-Check 'no ferrous.exe / ferrous_qt.exe' 'PASS' 'none running'
        }
        else {
            $detail = ($apps | ForEach-Object { "$($_.ProcessName) pid $($_.Id)" }) -join ', '
            Add-Check 'no ferrous.exe / ferrous_qt.exe' 'FAIL' $detail
            $failures.Add("another Ferrous instance is live ($detail)")
        }
        $encoders = @(Get-Process -Name ffmpeg, obs64, obs32, HandBrakeCLI -ErrorAction SilentlyContinue)
        if ($encoders.Count -eq 0) {
            Add-Check 'no other encoder' 'PASS' 'no ffmpeg/OBS/HandBrake process'
        }
        else {
            $detail = ($encoders | ForEach-Object { "$($_.ProcessName) pid $($_.Id)" }) -join ', '
            Add-Check 'no other encoder' 'FAIL' $detail
            $failures.Add("another encoder is running ($detail)")
        }
    }
    else {
        Add-Check 'no ferrous.exe / ferrous_qt.exe' 'PASS' 'no GPU stage selected'
        Add-Check 'no other encoder' 'PASS' 'no GPU stage selected'
    }

    # GPU idle / NVENC free.
    if (-not $needGpu) {
        Add-Check 'GPU idle / NVENC free' 'PASS' 'no GPU stage selected'
    }
    elseif ($SkipGpuCheck) {
        Add-Check 'GPU idle / NVENC free' 'SKIPPED' 'user passed -SkipGpuCheck; the run cannot be PASS'
        $script:GpuSkipped = $true
    }
    else {
        try {
            $whole = Read-WholeGpu 0
            if (-not $whole.Available) { throw $whole.Error }
            $script:GpuInfo = [pscustomobject]@{
                Name           = $whole.Name
                Driver         = $whole.Driver
                GpuPercent     = $whole.Percent
                EncoderPercent = $whole.EncoderPercent
                OnlyUserApp    = $whole.OnlyUserApp
                OtherProcesses = @($whole.OtherProcesses | ForEach-Object {
                        [pscustomobject]@{ Pid = $_.Pid; Name = $_.Name; System = $_.IsSystem }
                    })
            }
            $otherUsers = @($whole.OtherUserProcesses)
            if ($otherUsers.Count -gt 0) {
                $list = (@($otherUsers | Select-Object -First 8 | ForEach-Object { "{0} ({1})" -f $_.Pid, (Split-Path -Leaf $_.Name) }) -join ', ')
                Add-Check 'GPU idle / NVENC free' 'FAIL' ("other GPU processes: {0}{1}" -f $list, $(if ($otherUsers.Count -gt 8) { " +$($otherUsers.Count - 8) more" } else { '' }))
                $failures.Add("other GPU processes are running: $list")
            }
            elseif ($whole.EncoderPercent -gt 1.0) {
                Add-Check 'GPU idle / NVENC free' 'FAIL' "encoder utilization $($whole.EncoderPercent) %"
                $failures.Add("the GPU encoder is busy ($($whole.EncoderPercent) %)")
            }
            else {
                Add-Check 'GPU idle / NVENC free' 'PASS' ("{0} {1}, encoder {2} %, whole-GPU {3} %, no other non-system GPU process" -f
                    $whole.Name, $whole.Driver, $whole.EncoderPercent, $whole.Percent)
            }
        }
        catch {
            Add-Check 'GPU idle / NVENC free' 'FAIL' "$($_.Exception.Message)"
            $failures.Add("nvidia-smi failed: $($_.Exception.Message)")
        }
    }

    # Builds newer than source (only the exes the selected stages use). The probes and the soak both
    # drive the classic app: the Qt shell is not measured by this script.
    $needClassic = ($Stages -contains 'probe') -or ($Stages -contains 'soak')
    $needQt = $false
    $newest = Get-NewestSource
    $script:NewestSource = $newest
    $exeChecks = @()
    if ($needClassic) { $exeChecks += @{ Name = 'classic app'; Path = $script:ClassicFull } }
    if ($needQt) { $exeChecks += @{ Name = 'Qt shell'; Path = $script:QtFull } }
    foreach ($exe in $exeChecks) {
        if (-not (Test-Path -LiteralPath $exe.Path -PathType Leaf)) {
            Add-Check "build: $($exe.Name)" 'FAIL' "missing $($exe.Path)"
            $failures.Add("$($exe.Name) is missing: $($exe.Path)")
            continue
        }
        $item = Get-Item -LiteralPath $exe.Path
        if ($newest -and $newest.LastWriteTime -gt $item.LastWriteTime) {
            Add-Check "build: $($exe.Name)" 'FAIL' "older than $($newest.FullName) ($($item.LastWriteTime.ToString('s')) < $($newest.LastWriteTime.ToString('s')))"
            $failures.Add("$($exe.Name) is older than the newest source file ($($newest.FullName)); rebuild it")
        }
        else {
            Add-Check "build: $($exe.Name)" 'PASS' "$($item.LastWriteTime.ToString('s'))"
        }
    }

    # Baseline for the budget stage.
    if ($Stages -contains 'budget') {
        if (Test-Path -LiteralPath $script:BaselineFull) {
            Add-Check 'pipeline budget baseline' 'PASS' $script:BaselineFull
        }
        else {
            Add-Check 'pipeline budget baseline' 'FAIL' "missing $($script:BaselineFull)"
            $failures.Add("pipeline budget baseline missing: $($script:BaselineFull)")
        }
    }

    # A dirty tree is allowed but must be recorded; a release claim needs it in the summary.
    if ($script:StartGit.DirtyCount -gt 0) {
        Add-Check 'git tree' 'WARN' "$($script:StartGit.DirtyCount) modified/untracked file(s); evidence is for this working tree"
    }
    else {
        Add-Check 'git tree' 'PASS' "clean at $($script:StartGit.Head.Substring(0, [Math]::Min(12, $script:StartGit.Head.Length)))"
    }

    if ($failures.Count -gt 0) {
        throw (($failures | ForEach-Object { " - $_" }) -join "`n")
    }
}

function Assert-TreeUnchanged {
    param([string]$StageName)
    $now = Get-GitState
    if ($now.Head -ne $script:StartGit.Head -or $now.DirtyHash -ne $script:StartGit.DirtyHash) {
        $script:Invalidated = $true
        throw "tree changed during the run (before $StageName): HEAD $($script:StartGit.Head.Substring(0, 8)) -> $($now.Head.Substring(0, 8)), dirty $($script:StartGit.DirtyCount) -> $($now.DirtyCount). Evidence is invalid."
    }
    foreach ($name in $script:StartExe.Keys) {
        $fact = $script:StartExe[$name]
        if (-not $fact) { continue }
        $item = Get-Item -LiteralPath $fact.Path -ErrorAction SilentlyContinue
        if (-not $item) { $script:Invalidated = $true; throw "the binary used by the run disappeared before $StageName`: $($fact.Path)" }
        if ($item.Length -ne $fact.Length -or $item.LastWriteTime.ToString('o') -ne $fact.LastWrite) {
            $script:Invalidated = $true
            throw "a binary was rebuilt during the run (before $StageName): $($fact.Path). Evidence is invalid."
        }
    }
}

# ---------------------------------------------------------------------------------------------
# Summary
# ---------------------------------------------------------------------------------------------
function Get-OverallResult {
    $statuses = @($script:Results.Values | ForEach-Object { $_.Status })
    if ($script:Invalidated) { return 'FAIL' }
    if ($statuses -contains 'FAIL') { return 'FAIL' }
    if ($statuses -contains 'WARN') { return 'FAIL' }       # a WARN is not a PASS
    if ($statuses -contains 'SKIPPED' -or $script:GpuSkipped) { return 'INCOMPLETE' }
    return 'PASS'
}

function Format-MdTable {
    param([string[]]$Headers, $Rows)
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.AppendLine('| ' + ($Headers -join ' | ') + ' |')
    [void]$sb.AppendLine('|' + (($Headers | ForEach-Object { '---' }) -join '|') + '|')
    foreach ($row in $Rows) {
        $cells = @($row | ForEach-Object { ([string]$_) -replace '\|', '/' -replace "`r?`n", ' ' })
        [void]$sb.AppendLine('| ' + ($cells -join ' | ') + ' |')
    }
    return $sb.ToString()
}

function Write-SummaryStage {
    $stage = New-Stage 'summary' $OutDir
    $result = Get-OverallResult
    $stage.Status = switch ($result) { 'PASS' { 'PASS' } 'FAIL' { 'FAIL' } default { 'SKIPPED' } }
    $md = New-Object System.Text.StringBuilder
    [void]$md.AppendLine('# Ferrous Studio evidence')
    [void]$md.AppendLine('')
    [void]$md.AppendLine("**RESULT=$result**")
    [void]$md.AppendLine('')
    [void]$md.AppendLine("Run: ``$OutDir``  ")
    [void]$md.AppendLine("Started: $($script:Started.ToString('o'))  ")
    [void]$md.AppendLine("Finished: $((Get-Date).ToString('o'))  ")
    [void]$md.AppendLine("Note: $($script:Note)")
    [void]$md.AppendLine('')
    [void]$md.AppendLine('## Build identity')
    [void]$md.AppendLine('')
    [void]$md.AppendLine('| Item | Value |')
    [void]$md.AppendLine('|---|---|')
    [void]$md.AppendLine("| git HEAD | $($script:StartGit.Head) |")
    [void]$md.AppendLine("| working tree | $($script:StartGit.DirtyCount) modified/untracked; status hash ``$($script:StartGit.DirtyHash.Substring(0, 16))`` |")
    foreach ($name in $script:StartExe.Keys | Sort-Object) {
        $fact = $script:StartExe[$name]
        if (-not $fact) { continue }
        [void]$md.AppendLine("| $name | ``$($fact.Path)``, $($fact.Length) bytes, $($fact.LastWrite), SHA-256 ``$($fact.Sha256)`` |")
    }
    $toolExes = [ordered]@{}
    foreach ($pair in @(@('render_bench', $script:BenchFull), @('link_soak', $script:LinkSoakFull), @('link_soak (dev)', $script:LinkSmokeFull))) {
        $fact = Get-ExeFacts $pair[1]
        if (-not $fact) { continue }
        $toolExes[$pair[0]] = $fact
        [void]$md.AppendLine("| tool: $($pair[0]) | ``$($fact.Path)``, $($fact.Length) bytes, $($fact.LastWrite), SHA-256 ``$($fact.Sha256)`` |")
    }
    if ($script:GpuInfo) {
        [void]$md.AppendLine("| GPU | $($script:GpuInfo.Name), driver $($script:GpuInfo.Driver) |")
    }
    [void]$md.AppendLine('')
    [void]$md.AppendLine('## Prerequisites')
    [void]$md.AppendLine('')
    [void]$md.AppendLine((Format-MdTable @('Check', 'Status', 'Detail') @($script:Checks | ForEach-Object { ,@($_.Name, $_.Status, $_.Detail) })))
    [void]$md.AppendLine('')
    foreach ($stageName in $script:Results.Keys) {
        $s = $script:Results[$stageName]
        [void]$md.AppendLine("## $stageName — $($s.Status)")
        [void]$md.AppendLine('')
        if ($s.Note) { [void]$md.AppendLine($s.Note); [void]$md.AppendLine('') }
        if ($s.Commands.Count -gt 0) {
            [void]$md.AppendLine('### Commands')
            [void]$md.AppendLine('')
            [void]$md.AppendLine((Format-MdTable @('Command', 'Exit', 'Gate source', 'Artefact') @($s.Commands | ForEach-Object {
                ,@($_.Command, $_.Exit, $_.Gate, $_.Artifact)
            })))
            [void]$md.AppendLine('')
        }
        if ($s.Rows.Count -gt 0) {
            [void]$md.AppendLine('### Results')
            [void]$md.AppendLine('')
            [void]$md.AppendLine((Format-MdTable $s.Headers $s.Rows))
            [void]$md.AppendLine('')
        }
        if ($s.Artifacts.Count -gt 0) {
            [void]$md.AppendLine('Raw artefacts: ' + (($s.Artifacts | ForEach-Object { '`' + $_ + '`' }) -join ', '))
            [void]$md.AppendLine('')
        }
    }
    [void]$md.AppendLine('## What this cannot prove on one machine')
    [void]$md.AppendLine('')
    [void]$md.AppendLine('- Platform authentication/ingest health: a TCP accept is not a valid RTMP/WHIP session; no platform API is used.')
    [void]$md.AppendLine('- Networked Ferrous Link: the soak is loopback; the two-PC checklist is not this run. Attach it with `-TwoMachineLink`.')
    [void]$md.AppendLine('- Other GPUs/drivers and long-duration stability: this is one machine and a sample, not the hardware matrix or a multi-day soak.')
    [void]$md.AppendLine('- OBS parity and subjective quality: those need the OBS run and the SSIM/VMAF procedure in `docs/BENCHMARKS.md`.')
    [void]$md.AppendLine('- A WARN is not a PASS. A skipped stage, missing baseline or skipped GPU check makes the result INCOMPLETE, never PASS.')
    [void]$md.AppendLine('')
    [void]$md.AppendLine('The rules, gates and audit cross-references are in `docs/EVIDENCE.md`.')
    $mdPath = Join-Path $OutDir 'EVIDENCE.md'
    Write-Utf8 $mdPath $md.ToString()

    $artifacts = New-Object System.Collections.Generic.List[string]
    Get-ChildItem -LiteralPath $OutDir -Recurse -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -ne '.evidence.lock' } |
        ForEach-Object { $artifacts.Add($_.FullName) }
    $newestPath = $null
    if ($script:NewestSource) { $newestPath = [string]$script:NewestSource.FullName }
    $stageDocs = @(foreach ($name in $script:Results.Keys) {
        $s = $script:Results[$name]
        $doc = [ordered]@{}
        $doc['name'] = $s.Name
        $doc['status'] = $s.Status
        $doc['seconds'] = $s.Seconds
        $doc['note'] = $s.Note
        $doc['headers'] = $s.Headers
        $doc['rows'] = $s.Rows.ToArray()
        $doc['commands'] = $s.Commands.ToArray()
        $doc['artifacts'] = $s.Artifacts.ToArray()
        $doc
    })
    $params = [ordered]@{}
    $params['outDir'] = $OutDir
    $params['stages'] = $Stages
    $params['benchSeconds'] = $BenchSeconds
    $params['linkMinutes'] = $LinkMinutes
    $params['soakMinutes'] = $SoakMinutes
    $params['classicExe'] = $script:ClassicFull
    $params['qtExe'] = $script:QtFull
    $params['benchExe'] = $script:BenchFull
    $params['baseline'] = $script:BaselineFull
    $params['twoMachineLink'] = $TwoMachineLink
    $params['force'] = [bool]$Force
    $params['skipGpuCheck'] = [bool]$SkipGpuCheck
    $gitDoc = [ordered]@{
        head = $script:StartGit.Head; dirtyCount = $script:StartGit.DirtyCount; dirtyHash = $script:StartGit.DirtyHash
    }
    $json = [ordered]@{}
    $json['schema'] = 'ferrous.evidence'
    $json['version'] = 1
    $json['result'] = $result
    $json['started'] = $script:Started.ToString('o')
    $json['finished'] = (Get-Date).ToString('o')
    $json['note'] = $script:Note
    $json['parameters'] = $params
    $json['git'] = $gitDoc
    $json['gpu'] = $script:GpuInfo
    $json['newestSource'] = $newestPath
    $json['exes'] = $script:StartExe
    $json['toolBinaries'] = $toolExes
    $json['prerequisites'] = $script:Checks.ToArray()
    $json['stages'] = $stageDocs
    $json['artifacts'] = @(($artifacts.ToArray() + @($mdPath, (Join-Path $OutDir 'evidence.json'))) | Select-Object -Unique)
    $jsonPath = Join-Path $OutDir 'evidence.json'
    Write-Utf8 $jsonPath (($json | ConvertTo-Json -Depth 12) + "`n")
    $stage.Artifacts.Add($mdPath)
    $stage.Artifacts.Add($jsonPath)
    $stage.Seconds = [Math]::Round(((Get-Date) - $stage.Started).TotalSeconds, 1)
    return $stage
}

# ---------------------------------------------------------------------------------------------
# Dry run
# ---------------------------------------------------------------------------------------------
function Show-Plan {
    $lines = New-Object System.Collections.Generic.List[string]
    $lines.Add('============================================================')
    $lines.Add(' Ferrous Studio evidence - DRY RUN (nothing will run)')
    $lines.Add('============================================================')
    $lines.Add("repo    : $($script:RepoRoot)")
    $lines.Add("out     : $OutDir")
    $lines.Add("stages  : $($Stages -join ', ')")
    $lines.Add("bench   : $BenchSeconds s x 7 rows (warm-up 3 s)")
    $lines.Add("link    : $LinkMinutes min loopback (soak-link.ps1; ~1-1.5 min with the build)")
    $lines.Add("soak    : $SoakMinutes min (soak-app + soak-link)")
    $lines.Add("baseline: $($script:BaselineFull)")
    if ($script:Note) { $lines.Add("note    : $script:Note") }
    $repoFull = [IO.Path]::GetFullPath($script:RepoRoot)
    if ($OutDir.TrimEnd('\').StartsWith($repoFull.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
        $lines.Add('WARNING : OutDir is inside the repository; the real run will refuse it (evidence must not change git status).')
    }
    $lines.Add('')
    $lines.Add('Prerequisites (checked up front; any failure refuses the run):')
    $planGpu = @($Stages | Where-Object { $_ -in @('bench', 'budget', 'probe', 'soak') }).Count -gt 0
    $planMedia = @($Stages | Where-Object { $_ -in @('probe', 'soak') }).Count -gt 0
    $planApps = @($Stages | Where-Object { $_ -in @('probe', 'soak') }).Count -gt 0
    if ($planGpu) {
        $lines.Add('  - no ferrous.exe / ferrous_qt.exe and no ffmpeg/OBS/HandBrake')
    }
    if ($planApps) {
        $lines.Add('  - each required exe is newer than the newest source file')
    }
    if ($planGpu) {
        $lines.Add('  - GPU idle: nvidia-smi encoder utilization <= 1 %, no compute apps' + $(if ($SkipGpuCheck) { ' (SKIPPED by -SkipGpuCheck)' } else { '' }))
    }
    $lines.Add('  - tools: cargo + git, plus nvidia-smi / ffmpeg / ffprobe / robocopy as the selected stages need')
    if ($Stages -contains 'budget') {
        $lines.Add('  - pipeline budget baseline exists')
    }
    $lines.Add('  - one evidence run at a time (.evidence.lock)')
    $lines.Add('  - git HEAD + status hash and every exe hash recorded; a mid-run change fails the run')
    $lines.Add('')
    $n = 0
    foreach ($stageName in $Stages) {
        $n++
        switch ($stageName) {
            'gate' {
                $lines.Add("[$n] gate")
                $lines.Add('    gate source: CLAUDE.md Commands (fmt, clippy --all-targets -D warnings, workspace tests)')
                $lines.Add('    cmd: cargo fmt --all -- --check')
                $lines.Add("    artefact: $(Join-Path $OutDir 'gate\fmt.txt')")
                $lines.Add('    cmd: cargo clippy --workspace --all-targets -- -D warnings')
                $lines.Add("    artefact: $(Join-Path $OutDir 'gate\clippy.txt')")
                $lines.Add('    cmd: cargo test --workspace')
                $lines.Add("    artefact: $(Join-Path $OutDir 'gate\test.txt')")
                $lines.Add('    stop on the first failed gate unless -Force; failures are recorded verbatim')
            }
            'bench' {
                $lines.Add("[$n] bench")
                $lines.Add('    gate source: render_bench rows (docs/BENCHMARKS.md); structural counters gated by the budget stage')
                $lines.Add('    cmd: cargo build --release -p ferrous-engine --example render_bench')
                $lines.Add("    artefact: $(Join-Path $OutDir 'bench\build.txt')")
                foreach ($row in @('static', 'heavy', 'filters', 'ring@60', 'ring@30', 'encode', 'encode4k')) {
                    $scene = if ($row -like 'ring@*') { 'ring' } else { $row }
                    $env = if ($row -eq 'ring@60') { '$env:FERROUS_BENCH_RING_FPS=60; ' } elseif ($row -eq 'ring@30') { '$env:FERROUS_BENCH_RING_FPS=30; ' } else { '' }
                    $slug = $row -replace '[^A-Za-z0-9._-]', '-'
                    $lines.Add(("    cmd: {0}{1} {2} gpu {3} --warmup 3 --json {4}" -f $env, $script:BenchFull, $BenchSeconds, $scene, (Join-Path $OutDir "bench\$slug.json")))
                    $lines.Add("    artefact: $(Join-Path $OutDir "bench\$slug.json") + .txt")
                }
                $lines.Add('    a row whose scene is not in render_bench is reported SKIPPED, not invented')
            }
            'budget' {
                $lines.Add("[$n] budget")
                $lines.Add('    gate source: tools/pipeline-budget.ps1 vs tools/pipeline-budget-baseline.json; passes/copies/read-backs zero tolerance, work +20 % (docs/PIPELINE-BUDGET.md)')
                $lines.Add("    cmd: pwsh -NoProfile -File tools\pipeline-budget.ps1 -Csv $(Join-Path $OutDir 'budget\rows.csv') -BaselinePath $($script:BaselineFull)")
                $lines.Add("    artefact: $(Join-Path $OutDir 'budget\budget.txt'), rows.csv")
                $lines.Add('    a scene without a baseline is reported NEW <measured>, never silently passed')
            }
            'probe' {
                $lines.Add("[$n] probe")
                $lines.Add('    each script forces its app to the foreground; the wrapper captures one screenshot per probe')
                $lines.Add('    gate source: the probes own gates (their headers)')
                $lines.Add("    cmd: pwsh -NoProfile -File tools\idle-probe.ps1 -Exe $($script:ClassicFull) -Minutes 1 -OutDir $(Join-Path $OutDir 'probe\idle')")
                $lines.Add("    artefact: $(Join-Path $OutDir 'probe\idle\idle.json') + idle.md + idle-shot.png")
                $lines.Add("    cmd: pwsh -NoProfile -File tools\hover-probe.ps1 -Exe $($script:ClassicFull) -OutDir $(Join-Path $OutDir 'probe\hover')")
                $lines.Add("    artefact: $(Join-Path $OutDir 'probe\hover\samples-*.csv') + hover-shot.png (INFO, no gate)")
                $lines.Add("    cmd: pwsh -NoProfile -File tools\cursor-probe.ps1 -Exe $($script:ClassicFull) -OutDir $(Join-Path $OutDir 'probe\cursor')")
                $lines.Add("    artefact: $(Join-Path $OutDir 'probe\cursor') + cursor-shot.png")
                $lines.Add("    cmd: pwsh -NoProfile -File tools\encode-probe.ps1 -Exe $($script:QtFull) -BenchExe $($script:BenchFull) -OutDir $(Join-Path $OutDir 'probe\encode') -Keep")
                $lines.Add("    artefact: $(Join-Path $OutDir 'probe\encode\encode.json') + encode.md + encode-shot.png")
                $lines.Add('    a setup/refused probe is SKIPPED (reason), never PASS')
            }
            'link' {
                $lines.Add("[$n] link")
                $lines.Add('    gate source: soak-link.ps1 own gates (docs/wip/link-soak/REPORT.md); the stage reads its report.json')
                $lines.Add("    cmd: cargo build -p ferrous-link --example link_soak   (dev profile: optimized + debuginfo)")
                $lines.Add("    artefact: $(Join-Path $OutDir 'link\build.txt')")
                $lines.Add(("    cmd: pwsh -NoProfile -File tools\soak-link.ps1 -Exe {0} -Minutes {1} -Codec jpeg85 -Output {2} -Keep" -f $script:LinkSmokeFull, $LinkMinutes, (Join-Path $OutDir 'link\soak')))
                $lines.Add("    budget: {0:N0} s; exceeding it is FAIL" -f ([Math]::Ceiling($LinkMinutes * 60.0) + 180))
                $lines.Add("    artefact: $(Join-Path $OutDir 'link\soak\report.json') + report.txt + build.txt")
                $lines.Add('    PASS only when report.json says PASS; a build failure or a run that cannot start is SKIPPED with the reason')
                $lines.Add('    needs no GPU, no app and no desktop: this is the Link check a merge can afford')
                $lines.Add('    evidence.ps1 starts every child with CreateNoWindow; soak-link.ps1 starts its own two link_soak processes')
                $lines.Add('    those two still need soak-link.ps1 Start-Child fixed (docs/EVIDENCE.md section 8); any link_soak left behind is killed and fails the stage')
            }
            'soak' {
                $lines.Add("[$n] soak")
                $lines.Add('    gate source: soak-app.ps1 and soak-link.ps1 own gates')
                $lines.Add("    cmd: pwsh -NoProfile -File tools\soak-app.ps1 -Exe $($script:ClassicFull) -Minutes $SoakMinutes -OutDir $(Join-Path $OutDir 'soak\app') -Keep")
                $lines.Add("    artefact: $(Join-Path $OutDir 'soak\app\soak.json') + soak.md + samples.csv")
                $lines.Add("    cmd: cargo build --release -p ferrous-link --example link_soak")
                $lines.Add("    cmd: pwsh -NoProfile -File tools\soak-link.ps1 -Exe $($script:LinkSoakFull) -Minutes $SoakMinutes -Output $(Join-Path $OutDir 'soak\link') -Keep")
                $lines.Add("    artefact: $(Join-Path $OutDir 'soak\link\report.json') + report.txt")
                if ($TwoMachineLink) {
                    $lines.Add("    two-machine Link: PASS (attached $TwoMachineLink)")
                }
                else {
                    $lines.Add('    two-machine Link: SKIPPED (needs a second PC); summary becomes INCOMPLETE')
                }
            }
            'summary' {
                $lines.Add("[$n] summary")
                $lines.Add('    gate source: this run (all stage verdicts; WARN is not PASS, SKIPPED makes INCOMPLETE)')
                $lines.Add("    cmd: write $(Join-Path $OutDir 'EVIDENCE.md')")
                $lines.Add("    cmd: write $(Join-Path $OutDir 'evidence.json') (every raw artefact path)")
                $lines.Add('    result: RESULT=PASS|FAIL|INCOMPLETE')
            }
        }
        $lines.Add('')
    }
    $lines.Add('Nothing was run and no file was created. Run without -DryRun on a quiet machine.')
    $lines | ForEach-Object { Write-Host $_ }
}

# ---------------------------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------------------------
$Stages = @($Stages | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
if ($Stages.Count -eq 0) { $Stages = @('gate', 'bench', 'budget', 'probe', 'link', 'soak', 'summary') }
$unknown = @($Stages | Where-Object { $_ -notin $script:KnownStages })
if ($unknown.Count -gt 0) {
    throw "unknown stage(s): $($unknown -join ', '); known: $($script:KnownStages -join ', ')"
}
if (($Stages -contains 'summary') -and ($Stages[-1] -ne 'summary')) {
    throw 'summary must be the last stage when selected'
}
if (($Stages -contains 'summary') -and (@($Stages | Where-Object { $_ -ne 'summary' }).Count -eq 0)) {
    throw 'summary needs at least one measured stage'
}
$script:Note = $Note

if (-not $OutDir) {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    if (Test-Path -LiteralPath 'D:\') { $OutDir = Join-Path 'D:\perf\evidence' $stamp }
    else { $OutDir = Join-Path ([IO.Path]::GetTempPath()) "ferrous-evidence-$stamp" }
}
$OutDir = [IO.Path]::GetFullPath($OutDir)
$script:ClassicFull = Resolve-RepoPath $ClassicExe
$script:QtFull = Resolve-RepoPath $QtExe
$script:BenchFull = Resolve-RepoPath $BenchExe
$script:LinkSoakFull = Resolve-RepoPath $LinkSoakExe
$script:LinkSmokeFull = Resolve-RepoPath $LinkSmokeExe
$script:BaselineFull = Resolve-RepoPath $BaselinePath

if ($DryRun) {
    Show-Plan
    exit 0
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$script:LogPath = Join-Path $OutDir 'run.log'
$script:Started = Get-Date
$script:LockPath = $null
$exitCode = 0
try {
    Write-Log "Ferrous Studio evidence run"
    Write-Log "out: $OutDir"
    Write-Log ""

    $script:StartGit = Get-GitState
    $script:StartExe = @{
        'classic' = Get-ExeFacts $script:ClassicFull
        'qt' = Get-ExeFacts $script:QtFull
    }
    Test-Prerequisites
    Write-Log ("prerequisites: PASS ({0} checks)" -f $script:Checks.Count) "Green"
    Write-Log ""

    $failed = $false
    foreach ($stageName in $Stages) {
        if ($stageName -eq 'summary') { continue }
        if ($failed -and -not $script:BoolForce) {
            $skipped = New-Stage $stageName (Join-Path $OutDir $stageName)
            $skipped.Status = 'SKIPPED'
            $skipped.Note = 'previous stage failed; pass -Force to continue'
            $script:Results[$stageName] = $skipped
            Write-Log ("[{0}] SKIPPED (previous stage failed)" -f $stageName) "Yellow"
            continue
        }
        try {
            Assert-TreeUnchanged $stageName
        }
        catch {
            $invalid = New-Stage $stageName (Join-Path $OutDir $stageName)
            $invalid.Status = 'FAIL'
            $invalid.Note = $_.Exception.Message
            $script:Results[$stageName] = $invalid
            $script:Invalidated = $true
            Write-Log ("[{0}] FAIL: {1}" -f $stageName, $_.Exception.Message) "Red"
            $failed = $true
            continue
        }
        Write-Log ("[{0}] started" -f $stageName) "Cyan"
        try {
            $stage = switch ($stageName) {
                'gate' { Invoke-GateStage }
                'bench' { Invoke-BenchStage }
                'budget' { Invoke-BudgetStage }
                'probe' { Invoke-ProbeStage }
                'link' { Invoke-LinkStage }
                'soak' { Invoke-SoakStage }
                default { throw "unknown stage $stageName" }
            }
        }
        catch {
            $stage = New-Stage $stageName (Join-Path $OutDir $stageName)
            $stage.Status = 'FAIL'
            $stage.Note = "stage error: $($_.Exception.Message)"
        }
        $script:Results[$stageName] = $stage
        $color = switch ($stage.Status) { 'PASS' { 'Green' } 'WARN' { 'Yellow' } 'SKIPPED' { 'Yellow' } default { 'Red' } }
        Write-Log ("[{0}] {1} ({2:N1} s) {3}" -f $stageName, $stage.Status, $stage.Seconds, $stage.Note) $color
        if ($stage.Status -in @('FAIL', 'WARN', 'SKIPPED')) { $failed = $true }
        Stop-StrayApps "after $stageName"
        Write-Log ""
    }

    if ($Stages -contains 'summary') {
        try { Assert-TreeUnchanged 'summary' | Out-Null }
        catch {
            $script:Invalidated = $true
            Write-Log ("summary: {0}" -f $_.Exception.Message) "Red"
        }
        $summary = Write-SummaryStage
        $script:Results['summary'] = $summary
        $result = Get-OverallResult
        Write-Log ""
        Write-Log ("RESULT={0}" -f $result) $(if ($result -eq 'PASS') { 'Green' } elseif ($result -eq 'FAIL') { 'Red' } else { 'Yellow' })
        Write-Log ("summary: {0}" -f (Join-Path $OutDir 'EVIDENCE.md'))
        if ($result -ne 'PASS') { $exitCode = 1 }
    }
    elseif ($failed) {
        $exitCode = 1
    }
}
catch {
    $reason = $_.Exception.Message
    Write-Log "REFUSED: $reason" "Red"
    $refused = Join-Path $OutDir 'REFUSED.txt'
    Write-Utf8 $refused ("REFUSED " + (Get-Date -Format o) + "`n" + $reason + "`n")
    $exitCode = 1
}
finally {
    if ($script:LockPath -and (Test-Path -LiteralPath $script:LockPath)) {
        Remove-Item -LiteralPath $script:LockPath -Force -ErrorAction SilentlyContinue
    }
    if (-not $DryRun) { Stop-StrayApps "at the end of the evidence run" }
}
exit $exitCode


