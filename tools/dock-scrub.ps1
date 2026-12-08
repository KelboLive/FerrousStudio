# Per-dock GPU scrub for the egui shell.
#
# Opens exactly one dock per launch through the test-only FERROUS_DOCK_SCRUB hook in app/src/app.rs,
# samples the app's validated per-engine 3D counter and its own `gpu busy` line, the whole card, the
# per-process GPU cost of WebView2/DWM, process VRAM and working set, and captures the window for a
# visual pass.
#
#   pwsh -File tools/dock-scrub.ps1 -CloseExisting
#   pwsh -File tools/dock-scrub.ps1 -CloseExisting -Docks none,scenes,browser,multiview -Seconds 10
#
# The dock tree is normally persisted as the `ui.layout` string in the profile; eframe's app.ron
# holds window geometry/scroll state, not the dock tree. Hand-editing the serialized egui_stack tree
# is not practical, so the harness uses the env hook. With the hook off, nothing changes.

[CmdletBinding()]
param(
    [string]$ExePath = (Join-Path $PSScriptRoot '..\target\release\ferrous.exe'),
    [string]$OutDir = '',
    [string]$Docks = 'scenes,sources,controls,mixer,properties,stats,performance,tiktok-chat,tiktok,soundboard,vertical,browser,multiview,all,link,none,preview',
    [ValidateRange(10, 90)][int]$Seconds = 20,
    [ValidateRange(1, 120)][int]$BuildWaitMinutes = 20,
    [switch]$CloseExisting,
    [string]$BaseConfigDir = (Join-Path $env:APPDATA 'Ferrous Studio')
)

$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$ExePath = [IO.Path]::GetFullPath($ExePath)
if (-not $OutDir) {
    $OutDir = Join-Path $RepoRoot ('docs\wip\perf\dock-scrub-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
}
$OutDir = [IO.Path]::GetFullPath($OutDir)
$RawDir = Join-Path $OutDir 'raw'
$ShotDir = Join-Path $OutDir 'shots'
New-Item -ItemType Directory -Path $OutDir, $RawDir, $ShotDir -Force | Out-Null
$RunLog = Join-Path $OutDir 'run.log'

function Write-Log([string]$text, [string]$color = '') {
    $line = '[{0}] {1}' -f (Get-Date -Format 'HH:mm:ss'), $text
    Add-Content -LiteralPath $RunLog -Value $line
    if ($color) { Write-Host $line -ForegroundColor $color } else { Write-Host $line }
}
function Fail([string]$text) { Write-Log "FAIL: $text" 'Red'; throw $text }
function Fmt([object]$v, [string]$f = 'F1') {
    if ($null -eq $v -or $v -eq '') { return '' }
    return ([double]$v).ToString($f, $inv)
}

# ---------------------------------------------------------------- native helpers
if (-not ('DockScrubNative' -as [type])) {
    Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class DockScrubNative
{
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr hWnd, int x, int y, int w, int h, bool repaint);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT p);
    [DllImport("winmm.dll")] public static extern uint timeBeginPeriod(uint ms);
    [DllImport("winmm.dll")] public static extern uint timeEndPeriod(uint ms);
}
"@
}
Add-Type -AssemblyName System.Drawing
[void][DockScrubNative]::timeBeginPeriod(1)

. (Join-Path $PSScriptRoot 'lib\gpu.ps1')
. (Join-Path $PSScriptRoot 'lib\window.ps1')

function Get-AppWindow($Process, [string]$Title = 'Ferrous Studio') {
    try { $Process.Refresh() } catch { return $null }
    return (Find-FerrousTopWindow -ProcessId $Process.Id -Title $Title)
}
function Get-ClientRect($Window) {
    $r = [DockScrubNative+RECT]::new()
    if (-not [DockScrubNative]::GetClientRect($Window.Handle, [ref]$r)) { return $null }
    $o = [DockScrubNative+POINT]::new()
    if (-not [DockScrubNative]::ClientToScreen($Window.Handle, [ref]$o)) { return $null }
    return [pscustomobject]@{ Left = $o.X; Top = $o.Y; Width = ($r.Right - $r.Left); Height = ($r.Bottom - $r.Top) }
}
function Focus-App($Window, [int]$ProcessId) {
    if ([DockScrubNative]::IsIconic($Window.Handle)) { [void][DockScrubNative]::ShowWindow($Window.Handle, 9) }
    # The capture is a screen copy, so a covered window captures whatever is over it. Put the
    # app above other windows first: SetForegroundWindow is refused while another app owns the
    # foreground (the editor window in a shared desktop does), but a topmost placement is not.
    [void][DockScrubNative]::SetWindowPos($Window.Handle, [IntPtr](-1), 0, 0, 0, 0, 0x0003)
    $x = [int](($Window.WindowLeft + $Window.WindowRight) / 2)
    $y = [int]($Window.WindowTop + 12)
    [void][DockScrubNative]::SetCursorPos($x, $y)
    Start-Sleep -Milliseconds 100
    [DockScrubNative]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 50
    [DockScrubNative]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 300
    if ([DockScrubNative]::GetForegroundWindow() -ne $Window.Handle) {
        [void][DockScrubNative]::SetForegroundWindow($Window.Handle)
        Start-Sleep -Milliseconds 300
    }
    if ([DockScrubNative]::GetForegroundWindow() -ne $Window.Handle) {
        try { (New-Object -ComObject WScript.Shell).AppActivate($ProcessId) } catch { }
        Start-Sleep -Milliseconds 300
    }
    return ([DockScrubNative]::GetForegroundWindow() -eq $Window.Handle)
}
function Capture-Client($Window, [string]$Path) {
    $rect = Get-ClientRect $Window
    if (-not $rect -or $rect.Width -le 0 -or $rect.Height -le 0) { return $false }
    $bmp = New-Object System.Drawing.Bitmap $rect.Width, $rect.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    try {
        $g.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bmp.Size)
        $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally { $g.Dispose(); $bmp.Dispose() }
    return $true
}

# ---------------------------------------------------------------- guard / config
function Test-BuildLaneBusy {
    $busy = @()
    foreach ($n in 'cargo', 'rustc') {
        $p = @(Get-Process -Name $n -ErrorAction SilentlyContinue)
        if ($p.Count -gt 0) { $busy += ("{0} (pid {1})" -f $n, ($p.Id -join ',')) }
    }
    foreach ($l in @(Get-ChildItem -LiteralPath $env:TEMP -Filter '*ferrous*lock*' -ErrorAction SilentlyContinue)) {
        $busy += $l.FullName
    }
    return $busy
}
function Wait-BuildClear([int]$Minutes, [int]$QuietSeconds = 30) {
    $deadline = (Get-Date).AddMinutes($Minutes)
    $quietSince = $null
    while ((Get-Date) -lt $deadline) {
        $busy = @(Test-BuildLaneBusy)
        if ($busy.Count -eq 0) {
            if (-not $quietSince) { $quietSince = Get-Date }
            if (((Get-Date) - $quietSince).TotalSeconds -ge $QuietSeconds) { return }
        } else {
            $quietSince = $null
            Write-Log ("waiting for the build lane: {0}" -f ($busy -join ', ')) 'Yellow'
        }
        Start-Sleep -Seconds 5
    }
    Fail "a build lane still holds the machine after $Minutes min"
}
function Assert-Clear {
    $apps = @(Get-Process -Name 'ferrous', 'Ferrous Studio', 'ferrous_qt', 'render_bench', 'nv12-harness' -ErrorAction SilentlyContinue)
    if ($apps.Count -gt 0) {
        $keep = @($apps | Where-Object { $_.ProcessName -in @('ferrous_qt', 'render_bench', 'nv12-harness') })
        if ($keep.Count -gt 0) { Fail ("a bench/verify process is running: " + (($keep | ForEach-Object { "$($_.ProcessName)($($_.Id))" }) -join ', ')) }
        if (-not $CloseExisting) { Fail ("another Ferrous instance is running: " + (($apps | ForEach-Object { "$($_.ProcessName)($($_.Id))" }) -join ', ') + '; pass -CloseExisting') }
        foreach ($p in $apps) {
            Write-Log "closing existing app pid $($p.Id)" 'Yellow'
            try { [void]$p.CloseMainWindow() } catch { }
            if (-not $p.WaitForExit(10000)) { try { Stop-Process -Id $p.Id -Force } catch { } }
        }
        Start-Sleep -Seconds 2
    }
    $enc = @(Get-Process -Name 'ffmpeg', 'ffprobe', 'obs64', 'obs32', 'HandBrakeCLI' -ErrorAction SilentlyContinue)
    if ($enc.Count -gt 0) { Fail ("an encoder/consumer is running: " + (($enc | ForEach-Object { "$($_.ProcessName)($($_.Id))" }) -join ', ')) }
    $smi = Get-NvidiaSmiPath
    if (-not $smi) { Fail 'nvidia-smi not found' }
    $row = @(& $smi --query-gpu=utilization.encoder,utilization.decoder --format=csv,noheader,nounits 2>$null | Select-Object -First 1)
    if ($row -and $row[0]) {
        $f = @($row[0] -split ',' | ForEach-Object { $_.Trim() })
        if ($f.Count -ge 2 -and (($f[0] -match '^\d+$' -and [int]$f[0] -gt 2) -or ($f[1] -match '^\d+$' -and [int]$f[1] -gt 2))) {
            Fail ("an encoder/decoder holds the GPU (encoder $($f[0]) %, decoder $($f[1]) %)")
        }
    }
}
function New-DockConfig([string]$Dir, [bool]$Preview) {
    $profiles = Join-Path $Dir 'profiles'
    $collections = Join-Path $Dir 'collections'
    New-Item -ItemType Directory -Path $profiles, $collections -Force | Out-Null
    $src = Join-Path $BaseConfigDir 'profiles\Default.json'
    if (-not (Test-Path -LiteralPath $src)) { Fail "no base profile at $src" }
    $settings = Get-Content -LiteralPath $src -Raw | ConvertFrom-Json
    $settings.ui.preview_enabled = $Preview
    $settings.ui.preview_max_fps = 30
    $settings.ui.layout = $null
    $settings.ui.docks = @{}
    $settings.ui.simple_mode = $false
    $settings.ui.setup_done = $true
    $settings.ui.onboarding_done = $true
    $settings.ui.tour_done = $true
    $settings.ui.preflight = $false
    $settings.ui.max_fps = 60
    $settings.ui.custom_docks = @([pscustomobject]@{
            id   = 1
            name = 'Browser (WebView2)'
            url  = $script:WebUrl
        })
    $settings.hotkeys = @()
    $settings.remote.enabled = $false
    $settings | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath (Join-Path $profiles 'Default.json') -Encoding UTF8

    # Nine scenes so the Scenes dock and the multiview grid have a realistic shape: one live
    # display capture plus eight static colours.
    function New-Item9([int]$id, [string]$name, $source) {
        [ordered]@{
            id = $id; name = $name; source = $source; visible = $true; locked = $false; keep_running = $false
            transform = [ordered]@{ x = 0.0; y = 0.0; scale_x = 1.0; scale_y = 1.0; crop = @(0, 0, 0, 0); opacity = 1.0 }
            video_filters = @(); audio_filters = @(); audio_tracks = 1; audio_monitor = 0; audio_volume = 1.0
            audio_muted = $false; audio_balance = 0.0; audio_sync_ms = 0
        }
    }
    $scenes = @()
    $scenes += [ordered]@{
        name = 'Scene 1'; vertical = @()
        items = @((New-Item9 1 'Display Capture' ([ordered]@{ kind = 'display_capture'; monitor_index = 0; capture_cursor = $true; max_fps = 0 })))
    }
    for ($i = 2; $i -le 9; $i++) {
        $scenes += [ordered]@{
            name = "Scene $i"; vertical = @()
            items = @((New-Item9 $i "Pattern $i" ([ordered]@{ kind = 'test_pattern'; width = 1280; height = 720 })))
        }
    }
    $collection = [ordered]@{ scenes = $scenes; current = 0; next_id = 10; transition = [ordered]@{ kind = [ordered]@{ kind = 'fade' }; duration_ms = 300 } }
    $collection | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath (Join-Path $collections 'Default.json') -Encoding UTF8
    [ordered]@{ profile = 'Default'; collection = 'Default' } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Dir 'active.json') -Encoding UTF8
}

function Stop-App($Proc, [string]$ConfigDir) {
    if (-not $Proc) { return }
    try { [void]$Proc.CloseMainWindow() } catch { }
    if (-not $Proc.WaitForExit(12000)) { try { Stop-Process -Id $Proc.Id -Force } catch { } }
    Start-Sleep -Seconds 2
    # Kill only the WebView2 processes that belong to this config's user-data folder.
    $wv = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
            Where-Object { $_.CommandLine -and $_.CommandLine -like "*$ConfigDir*" })
    foreach ($p in $wv) { try { Stop-Process -Id $p.ProcessId -Force } catch { } }
    if ($wv.Count -gt 0) { Write-Log ("closed {0} WebView2 process(es) for this profile" -f $wv.Count) }
}

# ---------------------------------------------------------------- sampler
$SamplerHeader = 'time,app3d_max,app3d_sum,app_all_max,app_engines,app_engine_types,engine_invalid,engine_total,card_gpu,card_enc,card_dec,mem_used,mem_total,proc_vram,webview2_count,webview2_3d_max,webview2_3d_sum,webview2_vram,dwm3d,cpu_pct,ws_mb,threads,handles,other_gpu'

function Start-Sampler([int]$AppPid, [string]$ConfigDir, [string]$File, [double]$Interval) {
    Set-Content -LiteralPath $File -Value $SamplerHeader
    $dwm = Get-Process -Name dwm -ErrorAction SilentlyContinue | Sort-Object WorkingSet64 -Descending | Select-Object -First 1
    $dwmPid = if ($dwm) { $dwm.Id } else { 0 }
    $job = Start-Job -ArgumentList @($AppPid, $ConfigDir, $File, (Join-Path $PSScriptRoot 'lib\gpu.ps1'), $Interval, $SamplerHeader, $dwmPid) -ScriptBlock {
        param($appPid, $configDir, $out, $lib, $interval, $header, $dwmPid)
        $inv = [Globalization.CultureInfo]::InvariantCulture
        [Threading.Thread]::CurrentThread.CurrentCulture = $inv
        . $lib
        function F2($v) { if ($null -eq $v) { return '' }; return ([double]$v).ToString('F2', $inv) }
        $app = New-GpuEngineSampler $appPid
        $dwm = if ($dwmPid -gt 0) { New-GpuEngineSampler $dwmPid } else { $null }
        $wv = [System.Collections.Generic.Dictionary[int, object]]::new()
        $cache = [System.Collections.Generic.Dictionary[string, object]]::new([StringComparer]::OrdinalIgnoreCase)
        $cat = $null
        try { $cat = [System.Diagnostics.PerformanceCounterCategory]::new('GPU Process Memory') } catch { }
        $smi = Get-NvidiaSmiPath
        $prevCpu = $null; $prevTime = $null
        $clock = [Diagnostics.Stopwatch]::StartNew(); $next = 0.0
        while ($true) {
            $next += $interval
            $wait = $next - $clock.Elapsed.TotalSeconds
            if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]($wait * 1000)) }
            while ($clock.Elapsed.TotalSeconds -lt $next) { Start-Sleep -Milliseconds 5 }
            $now = Get-Date
            $proc = Get-Process -Id $appPid -ErrorAction SilentlyContinue
            if (-not $proc) { break }
            $gpu = $null; $enc = ''; $dec = ''; $mu = ''; $mt = ''
            try {
                $row = @(& $smi --query-gpu=utilization.gpu,utilization.encoder,utilization.decoder,memory.used,memory.total --format=csv,noheader,nounits 2>$null | Select-Object -First 1)
                if ($row -and $row[0]) {
                    $f = @($row[0] -split ',' | ForEach-Object { $_.Trim() })
                    if ($f.Count -ge 5) {
                        if ($f[0] -match '^\d+$') { $gpu = [int]$f[0] }
                        if ($f[1] -match '^\d+$') { $enc = [int]$f[1] }
                        if ($f[2] -match '^\d+$') { $dec = [int]$f[2] }
                        if ($f[3] -match '^\d+$') { $mu = [int]$f[3] }
                        if ($f[4] -match '^\d+$') { $mt = [int]$f[4] }
                    }
                }
            } catch { }
            $eng = $null
            try { $eng = Read-GpuEngineSampler $app } catch { }
            if ($null -eq $eng) { $eng = [pscustomobject]@{ Sum = 0; Max = 0; Sum3D = 0; Max3D = 0; Engines = 0; Invalid = 0; Total = 0 } }
            $types = @(Get-GpuEngineInstanceNames $appPid | ForEach-Object { if ($_ -match 'engtype_([^#]+)') { $Matches[1] } } | Sort-Object -Unique) -join ';'
            $dwm3d = 0.0
            if ($dwm) { try { $dwm3d = (Read-GpuEngineSampler $dwm).Max3D } catch { } }

            $wvPids = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
                    Where-Object { $_.CommandLine -and $_.CommandLine -like "*$configDir*" } | ForEach-Object { [int]$_.ProcessId })
            foreach ($p in @($wv.Keys)) { if ($wvPids -notcontains $p) { Dispose-GpuEngineSampler $wv[$p]; [void]$wv.Remove($p) } }
            foreach ($p in $wvPids) { if (-not $wv.ContainsKey($p)) { $wv[$p] = New-GpuEngineSampler $p } }
            $wvMax = 0.0; $wvSum = 0.0
            foreach ($p in @($wv.Keys)) {
                try { $r = Read-GpuEngineSampler $wv[$p]; $wvSum += $r.Sum3D; if ($r.Max3D -gt $wvMax) { $wvMax = $r.Max3D } } catch { }
            }
            $wvVram = ''
            if ($cat -and $wvPids.Count -gt 0) {
                try {
                    $sum = 0.0
                    foreach ($inst in @($cat.GetInstanceNames())) {
                        $pid2 = if ($inst -match '^pid_(\d+)_') { [int]$Matches[1] } else { 0 }
                        if ($wvPids -notcontains $pid2) { continue }
                        if (-not $cache.ContainsKey($inst)) { $cache[$inst] = [System.Diagnostics.PerformanceCounter]::new('GPU Process Memory', 'Dedicated Usage', $inst, $true) }
                        $sum += [double]$cache[$inst].NextValue()
                    }
                    $wvVram = [math]::Round($sum / 1MB, 1)
                } catch { }
            }
            $procVram = ''
            if ($cat) {
                try {
                    $sum = 0.0
                    foreach ($inst in @($cat.GetInstanceNames())) {
                        if ($inst -notmatch ('^pid_' + $appPid + '_')) { continue }
                        if (-not $cache.ContainsKey($inst)) { $cache[$inst] = [System.Diagnostics.PerformanceCounter]::new('GPU Process Memory', 'Dedicated Usage', $inst, $true) }
                        $sum += [double]$cache[$inst].NextValue()
                    }
                    $procVram = [math]::Round($sum / 1MB, 1)
                } catch { }
            }

            $other = @()
            try {
                $rows = @(& $smi --query-compute-apps=pid,process_name --format=csv,noheader 2>$null)
                foreach ($r in $rows) {
                    if (-not $r) { continue }
                    $p = @($r -split ',' | ForEach-Object { $_.Trim() })
                    if ($p.Count -lt 2 -or -not ($p[0] -match '^\d+$')) { continue }
                    if ([int]$p[0] -eq $appPid) { continue }
                    $leaf = Split-Path -Leaf $p[1]
                    if ($leaf -match '^(dwm|explorer|ShellHost|StartMenuExperienceHost|SearchHost|TextInputHost|ApplicationFrameHost|Taskmgr|OpenCode|claude|msedgewebview2)') {
                        $other += ("{0}({1})" -f $leaf, $p[0])
                    }
                }
            } catch { }
            $other = @($other | Select-Object -Unique -First 6) -join ';'

            try { $proc.Refresh() } catch { }
            $cpu = $proc.TotalProcessorTime.TotalSeconds
            $cpuPct = ''
            if ($null -ne $prevCpu -and $null -ne $prevTime) {
                $dt = ($now - $prevTime).TotalSeconds
                if ($dt -gt 0) { $cpuPct = [math]::Round((($cpu - $prevCpu) / ($dt * [Environment]::ProcessorCount)) * 100, 1) }
            }
            $prevCpu = $cpu; $prevTime = $now
            $fields = @(
                $now.ToString('yyyy-MM-dd HH:mm:ss.fff', $inv)
                (F2 $eng.Max3D); (F2 $eng.Sum3D); (F2 $eng.Max); $eng.Engines; $types; $eng.Invalid; $eng.Total
                $gpu; $enc; $dec; $mu; $mt; $procVram
                $wvPids.Count; (F2 $wvMax); (F2 $wvSum); $wvVram; (F2 $dwm3d)
                $cpuPct; ([math]::Round($proc.WorkingSet64 / 1MB, 1)); $proc.Threads.Count; $proc.HandleCount; $other
            )
            Add-Content -LiteralPath $out -Value ($fields -join ',')
        }
        Dispose-GpuEngineSampler $app
        if ($dwm) { Dispose-GpuEngineSampler $dwm }
        foreach ($s in $wv.Values) { Dispose-GpuEngineSampler $s }
        foreach ($c in $cache.Values) { try { $c.Dispose() } catch { } }
    }
    return $job
}

function Wait-LaunchClear {
    $deadline = (Get-Date).AddMinutes(15)
    $quietSince = $null
    while ((Get-Date) -lt $deadline) {
        $busy = @(Get-Process cargo, rustc -ErrorAction SilentlyContinue)
        if ($busy.Count -eq 0) {
            if (-not $quietSince) { $quietSince = Get-Date }
            if (((Get-Date) - $quietSince).TotalSeconds -ge 30) { break }
        } else {
            $quietSince = $null
            Write-Log ("waiting for the build lane before launch: " + (($busy | ForEach-Object { "$($_.ProcessName)($($_.Id))" }) -join ', ')) 'Yellow'
        }
        Start-Sleep -Seconds 5
    }
    $others = @(Get-Process -Name 'ferrous', 'Ferrous Studio' -ErrorAction SilentlyContinue)
    foreach ($p in $others) {
        Write-Log "closing existing app pid $($p.Id) before launch" 'Yellow'
        try { [void]$p.CloseMainWindow() } catch { }
        if (-not $p.WaitForExit(10000)) { try { Stop-Process -Id $p.Id -Force } catch { } }
    }
    $nowHash = (Get-FileHash -LiteralPath $ExePath -Algorithm SHA256).Hash
    if ($nowHash -ne $script:ExeHash) {
        Fail "the exe changed during the scrub ($($script:ExeHash) -> $nowHash); results would mix builds"
    }
}

# ---------------------------------------------------------------- app log
function Read-AppSnapshots([string]$LogPath) {
    $out = [System.Collections.Generic.List[object]]::new()
    if (-not (Test-Path -LiteralPath $LogPath)) { return $out }
    $rx = '^\[(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.\d+)?Z[^\]]*\]\s+perf:'
    foreach ($line in [IO.File]::ReadLines($LogPath)) {
        if ($line -match $rx) {
            $t = [datetime]::Parse($Matches[1] + 'Z', $inv, [Globalization.DateTimeStyles]::RoundtripKind).ToLocalTime()
            $s = [ordered]@{
                time = $t; busy = $null; ui = $null; compose = $null; encode = $null; other = $null
                per_pass = ''; canvas_pct = $null; kept = ''; compose_passes = $null
                readbacks = $null; preview_targets = $null; ui_redraws = $null; frame_ms = $null
            }
            if ($line -match 'gpu busy ([\d.]+) ms/s \(ui ([\d.]+), compose ([\d.]+), encode ([\d.]+), other ([\d.]+)\), ts pairs (\d+)') {
                $s.busy = [double]$Matches[1]; $s.ui = [double]$Matches[2]; $s.compose = [double]$Matches[3]
                $s.encode = [double]$Matches[4]; $s.other = [double]$Matches[5]
            }
            if ($line -match 'GPU per pass: (.*?) \| gpu busy') { $s.per_pass = $Matches[1].Trim() }
            if ($line -match 'main canvas rendered (\d+)% of frames; kept on by: ([^|]*)') { $s.canvas_pct = [int]$Matches[1]; $s.kept = $Matches[2].Trim() }
            if ($line -match 'compose passes ([\d.]+)') { $s.compose_passes = [double]$Matches[1] }
            if ($line -match 'readbacks ([\d.]+) \(bgra') { $s.readbacks = [double]$Matches[1] }
            if ($line -match 'preview targets (\d+)') { $s.preview_targets = [int]$Matches[1] }
            if ($line -match 'vram ([\d.]+) MB \(encoder') { $s.vram_mb = [double]$Matches[1] }
            $out.Add([pscustomobject]$s)
        } elseif ($line -match '^\[(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.\d+)?Z[^\]]*\]\s+UI redraws: ([\d.]+)/s; frame ([\d.]+) ms') {
            $t = [datetime]::Parse($Matches[1] + 'Z', $inv, [Globalization.DateTimeStyles]::RoundtripKind).ToLocalTime()
            $out.Add([pscustomobject]@{
                    time = $t; busy = $null; ui = $null; compose = $null; encode = $null; other = $null
                    per_pass = ''; canvas_pct = $null; kept = ''; compose_passes = $null
                    readbacks = $null; preview_targets = $null; vram_mb = $null
                    ui_redraws = [double]$Matches[2]; frame_ms = [double]$Matches[3]
                })
        }
    }
    return @($out | Sort-Object time)
}

function Merge-App($Base, $Snaps) {
    $t = [datetime]::Parse($Base.timestamp, $inv)
    $best = @{}
    for ($i = $Snaps.Count - 1; $i -ge 0; $i--) {
        $s = $Snaps[$i]
        if (($t - $s.time).TotalSeconds -gt 7) { break }
        if ($s.time -gt $t) { continue }
        foreach ($k in @('busy', 'ui', 'compose', 'encode', 'other', 'per_pass', 'canvas_pct', 'kept',
                'compose_passes', 'readbacks', 'preview_targets', 'vram_mb', 'ui_redraws', 'frame_ms')) {
            if ($null -eq $s.$k -and $s.$k -ne 0) { continue }
            if (-not $best.ContainsKey($k)) { $best[$k] = $s.$k }
        }
    }
    foreach ($k in @('busy', 'ui', 'compose', 'encode', 'other', 'per_pass', 'canvas_pct', 'kept',
            'compose_passes', 'readbacks', 'preview_targets', 'vram_mb', 'ui_redraws', 'frame_ms')) {
        $Base | Add-Member -NotePropertyName $k -NotePropertyValue $(if ($best.ContainsKey($k)) { $best[$k] } else { $null }) -Force
    }
    return $Base
}
function Get-Stats($Values) {
    $v = @($Values | Where-Object { $null -ne $_ -and -not ($_ -is [string] -and $_.Trim() -eq '') } | ForEach-Object { [double]$_ })
    if ($v.Count -eq 0) { return $null }
    $s = @($v | Sort-Object)
    $p95 = $s[[Math]::Min($s.Count - 1, [int][Math]::Ceiling(0.95 * $s.Count) - 1)]
    return [ordered]@{ count = $v.Count; mean = [math]::Round(($v | Measure-Object -Average).Average, 2); max = [math]::Round($s[-1], 2); p95 = [math]::Round($p95, 2) }
}

# ---------------------------------------------------------------- main
$dockList = @($Docks -split '[,; ]+' | Where-Object { $_ } | ForEach-Object { $_.Trim().ToLowerInvariant() } | Select-Object -Unique)
$exeInfo = Get-Item -LiteralPath $ExePath
$exeHash = (Get-FileHash -LiteralPath $ExePath -Algorithm SHA256).Hash
$script:ExeHash = $exeHash
$appRon = Join-Path $env:APPDATA 'Ferrous\data\app.ron'
$appRonBackup = $appRon + '.dock-scrub-backup'
$appRonExisted = Test-Path -LiteralPath $appRon
if ($appRonExisted) { Copy-Item -LiteralPath $appRon -Destination $appRonBackup -Force }

# A local, animated page for the WebView2 dock: no network, but the child process must composite.
$html = '<html><body style="margin:0;background:#0d0f18;overflow:hidden"><canvas id=c></canvas><script>const c=document.getElementById("c"),g=c.getContext("2d");let t=0;function f(){t+=0.03;c.width=innerWidth;c.height=innerHeight;g.fillStyle="hsl("+((t*30)%360)+",70%,35%)";g.fillRect(0,0,c.width,c.height);g.fillStyle="#fff";g.fillRect((Math.sin(t)*0.5+0.5)*(c.width-120),c.height/2-60,120,120);requestAnimationFrame(f)}f();</script></body></html>'
$script:WebUrl = 'data:text/html,' + [uri]::EscapeDataString($html)

Write-Log "dock scrub -> $OutDir"
Write-Log "exe: $ExePath ($exeHash)"
Wait-BuildClear -Minutes $BuildWaitMinutes
Assert-Clear

$samples = [System.Collections.Generic.List[object]]::new()
$dockResults = [System.Collections.Generic.List[object]]::new()
$visual = [System.Collections.Generic.List[object]]::new()

foreach ($dock in $dockList) {
    $safe = $dock -replace '[^a-z0-9-]', '_'
    $configDir = Join-Path $OutDir ("config-" + $safe)
    $rawFile = Join-Path $RawDir ("samples-" + $safe + ".csv")
    $shotA = Join-Path $ShotDir ($safe + '-a.png')
    $shotB = Join-Path $ShotDir ($safe + '-b.png')
    $preview = $dock -in @('vertical', 'all')
    New-DockConfig -Dir $configDir -Preview $preview
    $env:FERROUS_CONFIG_DIR = $configDir
    $env:FERROUS_PERF_LOG = '1'
    $env:FERROUS_GPU_STATS = '1'
    $env:FERROUS_DOCK_SCRUB = $dock
    $app = $null; $sampler = $null
    $phase = [ordered]@{ dock = $dock; status = 'PASS'; reason = ''; start = $null; end = $null; samples = 0; log = (Join-Path $configDir 'ferrous-studio.log') }
    try {
        Write-Log "launch: $dock"
        Wait-LaunchClear
        $app = Start-Process -FilePath $ExePath -WorkingDirectory (Split-Path -Parent $ExePath) -PassThru
        $win = Wait-FerrousTopWindow -Process $app -TimeoutSeconds 60
        if (-not $win) { throw 'no main window' }
        $deadline = (Get-Date).AddSeconds(25)
        $applied = $null
        while ((Get-Date) -lt $deadline) {
            if (Test-Path -LiteralPath $phase.log) {
                $m = Select-String -LiteralPath $phase.log -Pattern 'dock scrub: applied' | Select-Object -Last 1
                if ($m) { $applied = $m.Line; break }
                if (Select-String -LiteralPath $phase.log -Pattern 'dock scrub: link has no standalone dock' -Quiet) { $applied = 'link: no standalone dock'; break }
            }
            Start-Sleep -Milliseconds 300
        }
        if (-not $applied) {
            $phase.status = 'BLOCKED'; $phase.reason = 'hook did not apply a dock layout'
            throw $phase.reason
        }
        $phase.applied = $applied
        if ($dock -eq 'link') { $phase.status = 'BLOCKED'; $phase.reason = 'no standalone dock in this shell'; throw $phase.reason }
        if ($dock -eq 'multiview') {
            $mv = Find-FerrousTopWindow -ProcessId $app.Id -Title 'Ferrous Studio Multiview'
            if (-not $mv) { Start-Sleep -Seconds 2; $mv = Find-FerrousTopWindow -ProcessId $app.Id -Title 'Ferrous Studio Multiview' }
            if (-not $mv) { throw 'the multiview window did not open' }
            $target = $mv
            if ([DockScrubNative]::IsZoomed($mv.Handle) -or [DockScrubNative]::IsIconic($mv.Handle)) { [void][DockScrubNative]::ShowWindow($mv.Handle, 9) }
            [void][DockScrubNative]::MoveWindow($mv.Handle, 180, 120, 1000, 640, $true)
        } else {
            $target = $win
            if ([DockScrubNative]::IsZoomed($win.Handle) -or [DockScrubNative]::IsIconic($win.Handle)) { [void][DockScrubNative]::ShowWindow($win.Handle, 9) }
            [void][DockScrubNative]::MoveWindow($win.Handle, 80, 60, 1440, 880, $true)
        }
        Start-Sleep -Milliseconds 800
        $target = if ($dock -eq 'multiview') { Find-FerrousTopWindow -ProcessId $app.Id -Title 'Ferrous Studio Multiview' } else { Get-AppWindow $app }
        if (-not $target) { throw 'the target window disappeared' }
        $fg = Focus-App $target $app.Id
        Start-Sleep -Seconds $(if ($dock -in @('browser', 'tiktok', 'tiktok-chat')) { 6 } else { 4 })
        # Phase: one second discarded, then the requested duration.
        $phase.start = (Get-Date).ToString('o')
        $sampler = Start-Sampler -AppPid $app.Id -ConfigDir $configDir -File $rawFile -Interval 1.0
        Start-Sleep -Seconds 3
        [void](Capture-Client $target $shotA)
        Start-Sleep -Seconds ([Math]::Max(1, $Seconds - 3))
        [void](Capture-Client $target $shotB)
        $phase.end = (Get-Date).ToString('o')
        $phase.samples = @(Import-Csv -LiteralPath $rawFile -ErrorAction SilentlyContinue | Where-Object {
                    $t = [datetime]::ParseExact($_.time, 'yyyy-MM-dd HH:mm:ss.fff', $inv)
                    $t -ge ([datetime]::Parse($phase.start, $inv, [Globalization.DateTimeStyles]::RoundtripKind).ToLocalTime().AddSeconds(1)) -and
                    $t -le ([datetime]::Parse($phase.end, $inv, [Globalization.DateTimeStyles]::RoundtripKind).ToLocalTime())
                }).Count
        $phase.foreground = $fg
        $phase.window = [ordered]@{ width = (Get-ClientRect $target).Width; height = (Get-ClientRect $target).Height }
        $phase.shots = @($shotA, $shotB)
        $phase.shot_changed = ((Get-FileHash $shotA).Hash -ne (Get-FileHash $shotB).Hash)
        Write-Log ("{0}: {1} samples, window {2}x{3}, foreground {4}, shot changed {5}" -f $dock, $phase.samples, $phase.window.width, $phase.window.height, $fg, $phase.shot_changed) 'Green'
    } catch {
        if ($phase.status -eq 'PASS') { $phase.status = 'BLOCKED' }
        if (-not $phase.reason) { $phase.reason = $_.Exception.Message }
        if (-not $phase.start) { $phase.start = (Get-Date).ToString('o') }
        if (-not $phase.end) { $phase.end = (Get-Date).ToString('o') }
        Write-Log ("{0}: {1} ({2})" -f $dock, $phase.status, $phase.reason) 'Yellow'
    } finally {
        if ($sampler) { Stop-Job -Job $sampler -ErrorAction SilentlyContinue; Remove-Job -Job $sampler -Force -ErrorAction SilentlyContinue }
        Stop-App $app $configDir
        $phase | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $RawDir ("dock-" + $safe + ".json")) -Encoding UTF8
        $dockResults.Add([pscustomobject]$phase)
        if (Test-Path -LiteralPath $phase.log) { Copy-Item -LiteralPath $phase.log -Destination (Join-Path $RawDir ("app-" + $safe + ".log")) -Force }
    }
}

# ---------------------------------------------------------------- analysis
$all = [System.Collections.Generic.List[object]]::new()
foreach ($r in $dockResults) {
    $safe = $r.dock -replace '[^a-z0-9-]', '_'
    $rawFile = Join-Path $RawDir ("samples-" + $safe + ".csv")
    if (-not (Test-Path -LiteralPath $rawFile)) { continue }
    $snaps = @(Read-AppSnapshots (Join-Path $RawDir ("app-" + $safe + ".log")))
    $start = [datetime]::Parse($r.start, $inv, [Globalization.DateTimeStyles]::RoundtripKind).ToLocalTime()
    $end = [datetime]::Parse($r.end, $inv, [Globalization.DateTimeStyles]::RoundtripKind).ToLocalTime()
    foreach ($row in @(Import-Csv -LiteralPath $rawFile)) {
        $t = [datetime]::ParseExact($row.time, 'yyyy-MM-dd HH:mm:ss.fff', $inv)
        if ($t -lt $start.AddSeconds(1) -or $t -gt $end) { continue }
        $base = [pscustomobject]@{
            timestamp = $row.time; dock = $r.dock
            phase_time_s = [math]::Round(($t - $start).TotalSeconds, 2)
            app3d_pct = $row.app3d_max; app3d_sum = $row.app3d_sum; app_all_max = $row.app_all_max
            app_engines = $row.app_engines; app_engine_types = $row.app_engine_types
            engine_invalid = $row.engine_invalid; engine_total = $row.engine_total
            card_gpu = $row.card_gpu; card_enc = $row.card_enc; card_dec = $row.card_dec
            gpu_mem_used = $row.mem_used; gpu_mem_total = $row.mem_total
            proc_vram = $row.proc_vram; webview2_count = $row.webview2_count
            webview2_3d_max = $row.webview2_3d_max; webview2_3d_sum = $row.webview2_3d_sum
            webview2_vram = $row.webview2_vram; dwm3d = $row.dwm3d
            cpu_pct = $row.cpu_pct; ws_mb = $row.ws_mb; threads = $row.threads; handles = $row.handles
            other_gpu = $row.other_gpu
        }
        $all.Add((Merge-App $base $snaps))
    }
}

$outRows = [System.Collections.Generic.List[object]]::new()
foreach ($r in $dockResults) {
    $rows = @($all | Where-Object { $_.dock -eq $r.dock })
    $st = [ordered]@{}
    foreach ($k in @('app3d_pct', 'app_all_max', 'card_gpu', 'card_enc', 'card_dec', 'gpu_mem_used',
            'proc_vram', 'vram_mb', 'webview2_3d_max', 'webview2_3d_sum', 'webview2_vram', 'dwm3d', 'cpu_pct',
            'ws_mb', 'busy', 'ui', 'compose', 'encode', 'other', 'compose_passes', 'readbacks',
            'preview_targets', 'ui_redraws', 'frame_ms', 'canvas_pct')) {
        $st[$k] = Get-Stats @($rows | ForEach-Object { $_.$k })
    }
    $perPass = @($rows | ForEach-Object { $_.per_pass } | Where-Object { $_ } | Select-Object -Unique) -join ' || '
    $kept = @($rows | ForEach-Object { $_.kept } | Where-Object { $_ } | Select-Object -Unique) -join ' || '
    $other = @($rows | ForEach-Object { $_.other_gpu } | Where-Object { $_ } | Select-Object -First 1) -join ''
    $outRows.Add([ordered]@{
            dock = $r.dock; status = $r.status; reason = $r.reason
            samples = $rows.Count; window = $r.window; foreground = $r.foreground
            shots = $r.shots; shot_changed = $r.shot_changed; applied = $r.applied
            stats = $st; per_pass = $perPass; kept = $kept; other_gpu = $other
        })
}

    $columns = @('timestamp', 'dock', 'phase_time_s', 'app3d_pct', 'app_all_max', 'card_gpu', 'card_enc',
    'card_dec', 'gpu_mem_used', 'proc_vram', 'webview2_count', 'webview2_3d_max', 'webview2_3d_sum',
    'webview2_vram', 'dwm3d', 'busy', 'ui', 'compose', 'encode', 'other', 'compose_passes',
    'readbacks', 'preview_targets', 'vram_mb', 'ui_redraws', 'frame_ms', 'canvas_pct', 'kept', 'per_pass',
    'cpu_pct', 'ws_mb', 'threads', 'handles', 'other_gpu')
$all | Select-Object -Property $columns | Export-Csv -LiteralPath (Join-Path $OutDir 'dock-scrub.csv') -NoTypeInformation -Encoding UTF8

$meta = [ordered]@{
    started = (Get-Date -Format 'yyyy-MM-dd HH:mm:ss')
    exe = $ExePath; sha256 = $exeHash; size = $exeInfo.Length; built = $exeInfo.LastWriteTime.ToString('o')
    head = (& git -C $RepoRoot rev-parse --short HEAD 2>$null)
    host = $env:COMPUTERNAME; gpu = (@(& (Get-NvidiaSmiPath) --query-gpu=name,driver_version,memory.total --format=csv,noheader) -join ' | ')
    seconds = $Seconds; docks = $dockList
    webview2_page = 'local animated data: URL (no network)'
    collection = '9 scenes: 1 live display capture + 8 animated 1280x720 test patterns (for a 1x9/3x3 multiview grid)'
    notes = @(
        'app3d_pct is the busiest 3D GPU Engine instance for the app pid (validated; discarded count in CSV).',
        'webview2_3d_* is the per-engine 3D of msedgewebview2 processes whose command line uses this run''s config/webview folder; sum is a scheduling sum, max is the busiest process.',
        'gpu busy ms/s is the app''s own timestamp measurement from the perf log (ui + compose + encode); it excludes the WebView2 child.',
        'card_gpu is whole-card nvidia-smi and includes DWM and every other process.'
    )
    window_state = [ordered]@{ path = $appRon; existed = $appRonExisted; restored = $false }
}
$doc = [ordered]@{ meta = $meta; docks = @($outRows) }
$doc | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath (Join-Path $OutDir 'dock-scrub.json') -Encoding UTF8

function S($stat, [string]$f = 'F1') { if (-not $stat) { return 'UNMEASURED' }; return ([double]$stat.mean).ToString($f, $inv) }
function SM($stat, [string]$f = 'F1') { if (-not $stat) { return 'UNMEASURED' }; return ("{0}/{1}" -f ([double]$stat.mean).ToString($f, $inv), ([double]$stat.max).ToString($f, $inv)) }
function P($stat, [string]$f = 'F1') { if (-not $stat) { return 'UNMEASURED' }; return ([double]$stat.p95).ToString($f, $inv) }

$md = [System.Collections.Generic.List[string]]::new()
$md.Add('# Dock scrub: one dock at a time')
$md.Add('')
$md.Add(('Generated {0} on {1}; exe `{2}` SHA-256 `{3}` (built {4}), HEAD `{5}`.' -f $meta.started, $meta.host, $meta.exe, $meta.sha256, $meta.built, $meta.head))
$md.Add('')
$md.Add('Each row is one launch with exactly one dock open, 20 s, first second discarded, at a fixed 1440x880 outer window. Preview is off except `vertical`/`all`. `gpu busy` is the app''s own measured GPU cost per second; `card` is the whole card and includes DWM/WebView2.')
$md.Add('')
$md.Add('| dock | status | app 3D % (mean/max) | card % (mean/max) | WebView2 3D (mean/max) | DWM 3D | app VRAM MB | process VRAM MB | WS MB | UI redraws/s | gpu busy ms/s | GPU per pass |')
$md.Add('|---|---|---|---|---|---|---|---|---|---|---|---|')
foreach ($r in $outRows) {
    $md.Add(("| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} | {8} | {9} | {10} | {11} |" -f
        $r.dock, $r.status, (SM $r.stats.app3d_pct), (SM $r.stats.card_gpu 'F0'), (SM $r.stats.webview2_3d_max),
        (S $r.stats.dwm3d), (S $r.stats.vram_mb 'F0'), (S $r.stats.proc_vram 'F0'), (S $r.stats.ws_mb 'F0'),
        (SM $r.stats.ui_redraws), (SM $r.stats.busy 'F2'), $(if ($r.per_pass) { $r.per_pass } else { 'not measured' })))
}
$md.Add('')
$md.Add('## Other GPU processes by name')
$md.Add('')
foreach ($r in $outRows) {
    if ($r.other_gpu) { $md.Add(("- **{0}**: {1}" -f $r.dock, $r.other_gpu)) }
}
$md.Add('')
$md.Add('## Raw')
$md.Add('')
$md.Add(('- `{0}`' -f (Join-Path $OutDir 'dock-scrub.csv')))
$md.Add(('- `{0}`' -f (Join-Path $OutDir 'dock-scrub.json')))
$md.Add(('- `{0}`' -f $RunLog))
$md.Add(('- screenshots: `{0}`' -f $ShotDir))
Set-Content -LiteralPath (Join-Path $OutDir 'dock-scrub.md') -Value $md -Encoding UTF8

if ($appRonExisted -and (Test-Path -LiteralPath $appRonBackup)) {
    Copy-Item -LiteralPath $appRonBackup -Destination $appRon -Force
    Remove-Item -LiteralPath $appRonBackup -Force
    $meta.window_state.restored = $true
    $doc | ConvertTo-Json -Depth 12 | Set-Content -LiteralPath (Join-Path $OutDir 'dock-scrub.json') -Encoding UTF8
}
[void][DockScrubNative]::timeEndPeriod(1)
Write-Log "wrote $OutDir\dock-scrub.csv / .json / .md" 'Green'
$sum = @($outRows | ForEach-Object { "  {0,-12} {1,-10} 3D {2,-10} busy {3}" -f $_.dock, $_.status, (SM $_.stats.app3d_pct), (SM $_.stats.busy 'F2') })
Write-Host ($sum -join [Environment]::NewLine)
