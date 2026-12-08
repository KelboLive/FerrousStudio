# GPU stress instrument for Ferrous Studio (egui shell).
#
# Drives the app the way a user does (global hotkeys, scene changes over obs-websocket), samples
# one row per second, and reports per-phase 3D / encoder / decoder / memory with the app's own
# pipeline counters beside them.
#
#   pwsh -File tools/gpu-stress.ps1 -Launch            # all 11 scenarios
#   pwsh -File tools/gpu-stress.ps1 -Launch -Scenarios 1,2 -Seconds 8    # a pilot
#   pwsh -File tools/gpu-stress.ps1 -PreviewFps 60 -Scenarios 4          # preview-rate A/B
#   pwsh -File tools/gpu-stress.ps1 -Scenarios 5 -RecordPreviewOff       # record with the preview off
#   pwsh -File tools/gpu-stress.ps1 -OutDir docs\wip\perf\gpu-stress-<stamp>
#
# Instruments (never mixed, always reported together):
#   * per-engine `GPU Engine(*)\Utilization Percentage` for the app's pid, via tools/lib/gpu.ps1:
#     every sample is validated (provider rejection, short window, range) and the discarded count
#     is carried through to the CSV/JSON. 3D is the busiest 3D engine (Max3D), as gpu-probe reads.
#   * whole-GPU nvidia-smi: utilization.gpu / memory / encoder / decoder + memory used/total.
#   * per-process VRAM: nvidia-smi --query-compute-apps (requested; Windows reports [N/A] for
#     D3D apps) *and* the validated `GPU Process Memory(*)\Dedicated Usage` counter for the pid.
#   * the app's own `perf:` and `pipe/frame:` log lines (FERROUS_PERF_LOG=1 / FERROUS_GPU_STATS=1),
#     merged onto each sample by timestamp, plus the 5 s `UI redraws:` line.
#   * process CPU (machine %) and working set from Get-Process.
#
# Phases are named and timestamped; analysis discards the first second of every phase. A scenario
# whose output never came up, whose hotkey never fired, or that produced too few samples is marked
# BLOCKED/UNMEASURED rather than substituted.
#
# Nothing under app/ or crates/** is modified. Settings that the profile does not already have are
# put in a cloned profile under FERROUS_CONFIG_DIR; the changed fields are printed and saved in the
# JSON.
#
# Outputs: gpu-stress.csv, gpu-stress.json, gpu-stress.md and raw\ (per-run samples + logs).

[CmdletBinding()]
param(
    [string]$ExePath = (Join-Path $PSScriptRoot '..\target\release\ferrous.exe'),
    [string]$OutDir = '',
    [string]$Scenarios = '1,2,3,4,5,6,7,8,9,10,11',
    [ValidateRange(3, 600)][int]$Seconds = 30,
    [ValidateRange(0, 120)][int]$SoakMinutes = 10,
    [ValidateRange(1, 65535)][int]$RemotePort = 4455,
    [ValidateRange(10, 60)][int]$PreviewFps = 30,
    [ValidateRange(1, 120)][int]$BuildWaitMinutes = 20,
    [switch]$StopExisting,
    [switch]$KeepRecordings,
    [switch]$RecordPreviewOff,
    [string]$BaseConfigDir = (Join-Path $env:APPDATA 'Ferrous Studio')
)

$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$ExePath = [IO.Path]::GetFullPath($ExePath)
if (-not $OutDir) {
    $OutDir = Join-Path $RepoRoot ('docs\wip\perf\gpu-stress-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
}
$OutDir = [IO.Path]::GetFullPath($OutDir)
$RawDir = Join-Path $OutDir 'raw'
New-Item -ItemType Directory -Path $OutDir, $RawDir -Force | Out-Null
$RunLog = Join-Path $OutDir 'run.log'
$Stamp = Get-Date -Format 'yyyy-MM-dd HH:mm:ss'

$script:ConsoleLines = [System.Collections.Generic.List[string]]::new()
function Write-Log([string]$text, [string]$color = '') {
    $line = '[{0}] {1}' -f (Get-Date -Format 'HH:mm:ss'), $text
    $script:ConsoleLines.Add($line)
    Add-Content -LiteralPath $RunLog -Value $line
    if ($color) { Write-Host $line -ForegroundColor $color } else { Write-Host $line }
}
function Fail([string]$text) {
    Write-Log "FAIL: $text" 'Red'
    throw $text
}
function Fmt([object]$v, [string]$f = 'F2') {
    if ($null -eq $v) { return '' }
    return ([double]$v).ToString($f, $inv)
}

# ---------------------------------------------------------------- native input / window
if (-not ('FerrousStressNative' -as [type])) {
    Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class FerrousStressNative
{
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr hWnd, int x, int y, int w, int h, bool repaint);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT p);
    [DllImport("winmm.dll")] public static extern uint timeBeginPeriod(uint ms);
    [DllImport("winmm.dll")] public static extern uint timeEndPeriod(uint ms);
}
"@
}

# 1 ms timer resolution so the 1000 Hz pointer phase really is ~1 kHz, not the default 15.6 ms tick.
[void][FerrousStressNative]::timeBeginPeriod(1)

. (Join-Path $PSScriptRoot 'lib\gpu.ps1')
. (Join-Path $PSScriptRoot 'lib\window.ps1')

function Get-AppWindow($Process) {
    try { $Process.Refresh() } catch { return $null }
    return (Find-FerrousTopWindow -ProcessId $Process.Id -Title 'Ferrous Studio')
}
function Get-ClientRect($Window) {
    $r = [FerrousStressNative+RECT]::new()
    if (-not [FerrousStressNative]::GetClientRect($Window.Handle, [ref]$r)) { return $null }
    $o = [FerrousStressNative+POINT]::new()
    if (-not [FerrousStressNative]::ClientToScreen($Window.Handle, [ref]$o)) { return $null }
    return [pscustomobject]@{
        Left = $o.X; Top = $o.Y; Width = ($r.Right - $r.Left); Height = ($r.Bottom - $r.Top)
    }
}
# A single click on the title bar is how a user brings the app forward; SetForegroundWindow alone is
# refused for a process that does not own the foreground.
function Set-AppForeground($Window, [int]$ProcessId) {
    if ([FerrousStressNative]::IsIconic($Window.Handle)) { [void][FerrousStressNative]::ShowWindow($Window.Handle, 9) }
    $clickX = [int](($Window.WindowLeft + $Window.WindowRight) / 2)
    $clickY = [int]($Window.WindowTop + 12)
    [void][FerrousStressNative]::SetCursorPos($clickX, $clickY)
    Start-Sleep -Milliseconds 120
    [FerrousStressNative]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 60
    [FerrousStressNative]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 350
    if ([FerrousStressNative]::GetForegroundWindow() -ne $Window.Handle) {
        [void][FerrousStressNative]::SetForegroundWindow($Window.Handle)
        Start-Sleep -Milliseconds 300
    }
    if ([FerrousStressNative]::GetForegroundWindow() -ne $Window.Handle) {
        try { (New-Object -ComObject WScript.Shell).AppActivate($ProcessId) } catch { }
        Start-Sleep -Milliseconds 400
    }
    return ([FerrousStressNative]::GetForegroundWindow() -eq $Window.Handle)
}

# ---------------------------------------------------------------- obs-websocket (v5)
$script:ObsWs = $null

function Connect-Obs([int]$Port, [int]$TimeoutSeconds = 30) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    $last = ''
    while ((Get-Date) -lt $deadline) {
        try {
            $ws = [System.Net.WebSockets.ClientWebSocket]::new()
            $cts = [Threading.CancellationTokenSource]::new(4000)
            try {
                $ws.ConnectAsync([Uri]("ws://127.0.0.1:{0}" -f $Port), $cts.Token).GetAwaiter().GetResult()
            } finally { $cts.Dispose() }
            $script:ObsWs = $ws
            $hello = Receive-Obs
            if ($hello.op -ne 0) { throw "expected Hello, got op $($hello.op)" }
            $identify = [ordered]@{ rpcVersion = 1; eventSubscriptions = 0 }
            $auth = $hello.d.authentication
            if ($auth) {
                $pass = ''
                $sha = [Security.Cryptography.SHA256]::Create()
                $a = [Text.Encoding]::UTF8.GetBytes($pass + [string]$auth.salt)
                $h1 = [Convert]::ToBase64String($sha.ComputeHash($a))
                $b = [Text.Encoding]::UTF8.GetBytes($h1 + [string]$auth.challenge)
                $identify.authentication = [Convert]::ToBase64String($sha.ComputeHash($b))
                $sha.Dispose()
            }
            Send-Obs 1 $identify
            $identified = Receive-Obs
            if ($identified.op -ne 2) { throw "expected Identified, got op $($identified.op)" }
            return $true
        } catch {
            $last = $_.Exception.Message
            if ($script:ObsWs) { try { $script:ObsWs.Dispose() } catch { } }
            $script:ObsWs = $null
            Start-Sleep -Milliseconds 400
        }
    }
    throw "obs-websocket did not answer on 127.0.0.1:$Port within $TimeoutSeconds s ($last)"
}

function Receive-Obs {
    if (-not $script:ObsWs) { throw 'obs-websocket is not connected' }
    $buffer = New-Object byte[] 65536
    $ms = [IO.MemoryStream]::new()
    do {
        $cts = [Threading.CancellationTokenSource]::new(8000)
        try {
            $seg = [ArraySegment[byte]]::new($buffer)
            $res = $script:ObsWs.ReceiveAsync($seg, $cts.Token).GetAwaiter().GetResult()
        } finally { $cts.Dispose() }
        if ($res.MessageType -eq [System.Net.WebSockets.WebSocketMessageType]::Close) {
            throw 'obs-websocket closed the connection'
        }
        $ms.Write($buffer, 0, $res.Count)
    } until ($res.EndOfMessage)
    $text = [Text.Encoding]::UTF8.GetString($ms.ToArray())
    return ($text | ConvertFrom-Json)
}
function Send-Obs([int]$op, $d) {
    $obj = [ordered]@{ op = $op; d = $d }
    $bytes = [Text.Encoding]::UTF8.GetBytes(($obj | ConvertTo-Json -Compress -Depth 12))
    $seg = [ArraySegment[byte]]::new($bytes)
    $cts = [Threading.CancellationTokenSource]::new(8000)
    try {
        $script:ObsWs.SendAsync($seg, [System.Net.WebSockets.WebSocketMessageType]::Text, $true, $cts.Token).GetAwaiter().GetResult()
    } finally { $cts.Dispose() }
}
function Invoke-Obs([string]$requestType, $data = $null) {
    $id = [guid]::NewGuid().ToString('N')
    $payload = [ordered]@{ requestType = $requestType; requestId = $id }
    if ($null -ne $data) { $payload.requestData = $data }
    Send-Obs 6 $payload
    $deadline = (Get-Date).AddSeconds(12)
    while ((Get-Date) -lt $deadline) {
        $msg = Receive-Obs
        if ($msg.op -ne 7) { continue }
        if ([string]$msg.d.requestId -ne $id) { continue }
        $status = $msg.d.requestStatus
        if (-not $status.result) {
            throw ("{0} failed ({1}): {2}" -f $requestType, $status.code, $status.comment)
        }
        return $msg.d.responseData
    }
    throw "$requestType timed out"
}
function Get-ObsBool([string]$requestType, [string]$field) {
    $r = Invoke-Obs $requestType
    return [bool]$r.$field
}
function Test-Recording { return (Get-ObsBool 'GetRecordStatus' 'outputActive') }
function Test-Replay { return (Get-ObsBool 'GetReplayBufferStatus' 'outputActive') }
function Test-Streaming { return (Get-ObsBool 'GetStreamStatus' 'outputActive') }
function Set-Scene([string]$name) {
    $cur = Invoke-Obs 'GetCurrentProgramScene'
    if ([string]$cur.sceneName -eq $name) { return }
    [void](Invoke-Obs 'SetCurrentProgramScene' @{ sceneName = $name })
    Start-Sleep -Milliseconds 120
    $cur = Invoke-Obs 'GetCurrentProgramScene'
    if ([string]$cur.sceneName -ne $name) { throw "scene switch to '$name' did not take (now '$($cur.sceneName)')" }
}

# ---------------------------------------------------------------- input driving
$VK = @{ Ctrl = 0x11; Alt = 0x12; Shift = 0x10; F9 = 0x78; F10 = 0x79; F11 = 0x7A; F12 = 0x7B }
function Send-Chord([string[]]$keys) {
    $vks = @($keys | ForEach-Object { [byte]$VK[$_] })
    foreach ($k in $vks) { [FerrousStressNative]::keybd_event($k, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 25 }
    Start-Sleep -Milliseconds 40
    for ($i = $vks.Count - 1; $i -ge 0; $i--) {
        [FerrousStressNative]::keybd_event($vks[$i], 0, 2, [UIntPtr]::Zero); Start-Sleep -Milliseconds 25
    }
}
function Send-Hotkey([string]$name) {
    switch ($name) {
        'stream' { Send-Chord @('F9') }
        'record' { Send-Chord @('Ctrl', 'Alt', 'Shift', 'F12') }
        'replay' { Send-Chord @('F11') }
        'save' { Send-Chord @('F10') }
        default { throw "unknown hotkey $name" }
    }
}
function Wait-State([string]$what, [bool]$want, [int]$TimeoutSeconds = 25) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    $last = $false
    while ((Get-Date) -lt $deadline) {
        try {
            $last = switch ($what) {
                'record' { Test-Recording }
                'replay' { Test-Replay }
                'stream' { Test-Streaming }
            }
        } catch { $last = $false }
        if ($last -eq $want) { return $true }
        Start-Sleep -Milliseconds 250
    }
    return $false
}
function Set-Output([string]$what, [bool]$want, [string]$phaseNote) {
    $now = switch ($what) {
        'record' { Test-Recording }
        'replay' { Test-Replay }
        'stream' { Test-Streaming }
    }
    if ($now -eq $want) { return }
    Send-Hotkey $what
    if (-not (Wait-State $what $want)) {
        throw ("{0} did not turn {1} after its hotkey ({2})" -f $what, $(if ($want) { 'on' } else { 'off' }), $phaseNote)
    }
}

# The engine flips `is_recording`/`is_replay_active` off before FFmpeg has finished writing its
# trailer. Starting the next scenario immediately would share the previous phase's sessions (seen:
# scenario 8 measured scenario 7's recording), so a phase boundary waits for the app's ffmpeg
# children to exit and all three outputs to read inactive.
function Get-AppFfmpeg([int]$AppPid) {
    try {
        return @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue |
                Where-Object { $_.ParentProcessId -eq $AppPid })
    } catch { return @() }
}
function Wait-OutputsDrained([int]$AppPid, [int]$TimeoutSeconds = 40, [string]$Where = '') {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        $active = $false
        try { $active = (Test-Recording) -or (Test-Replay) -or (Test-Streaming) } catch { }
        $kids = @(Get-AppFfmpeg $AppPid)
        if (-not $active -and $kids.Count -eq 0) {
            Start-Sleep -Milliseconds 600
            return $true
        }
        Start-Sleep -Milliseconds 500
    }
    Write-Log ("outputs still draining after {0} s{1}" -f $TimeoutSeconds, $(if ($Where) { " ($Where)" } else { '' })) 'Yellow'
    return $false
}

function Invoke-Sweep([double]$DurationSeconds, $Rect, [double]$SwitchEverySeconds = 0) {
    $moves = 0
    $switches = [System.Collections.Generic.List[object]]::new()
    $sw = [Diagnostics.Stopwatch]::StartNew()
    $nextSwitch = if ($SwitchEverySeconds -gt 0) { $SwitchEverySeconds } else { [double]::MaxValue }
    $sceneNames = @('Filters A', 'Filters B')
    $sceneIndex = 0
    $cx = $Rect.Left + $Rect.Width * 0.50
    $cy = $Rect.Top + $Rect.Height * 0.50
    $nextMove = 0.0
    while ($sw.Elapsed.TotalSeconds -lt $DurationSeconds) {
        $t = $sw.Elapsed.TotalSeconds
        if ($t -ge $nextMove) {
            $x = [int]($cx + [Math]::Sin($t * 2.3) * ($Rect.Width * 0.40))
            $y = [int]($cy + [Math]::Sin($t * 3.1) * ($Rect.Height * 0.40))
            [void][FerrousStressNative]::SetCursorPos($x, $y)
            $moves++
            # 1000 Hz, the pointer path this phase is named for; timeBeginPeriod(1) is held by main.
            $nextMove += 0.001
            $wait = $nextMove - $sw.Elapsed.TotalSeconds
            if ($wait -gt 0.0005) { Start-Sleep -Milliseconds ([Math]::Max(1, [int]($wait * 1000))) }
        }
        if ($t -ge $nextSwitch) {
            $sceneIndex = 1 - $sceneIndex
            $at = Get-Date
            try {
                Set-Scene $sceneNames[$sceneIndex]
                $switches.Add([pscustomobject]@{ time = $at.ToString('o'); scene = $sceneNames[$sceneIndex]; result = 'ok' })
            } catch {
                $switches.Add([pscustomobject]@{ time = $at.ToString('o'); scene = $sceneNames[$sceneIndex]; result = $_.Exception.Message })
            }
            $nextSwitch = $t + $SwitchEverySeconds
        }
    }
    $sw.Stop()
    $rate = if ($sw.Elapsed.TotalSeconds -gt 0) { $moves / $sw.Elapsed.TotalSeconds } else { 0 }
    return [pscustomobject]@{ Moves = $moves; Seconds = $sw.Elapsed.TotalSeconds; Rate = $rate; Switches = $switches }
}

# ---------------------------------------------------------------- config clone
function Get-Json($path) { return (Get-Content -LiteralPath $path -Raw | ConvertFrom-Json) }

function New-StressConfig {
    param(
        [string]$Dir, [bool]$Preview, [int]$RecordW, [int]$RecordH,
        [int]$BaseW, [int]$BaseH, [int]$Port, [string]$RecordDir, [int]$PreviewFps = 30
    )
    $profiles = Join-Path $Dir 'profiles'
    $collections = Join-Path $Dir 'collections'
    New-Item -ItemType Directory -Path $profiles, $collections, $RecordDir -Force | Out-Null

    $src = Join-Path $BaseConfigDir 'profiles\Default.json'
    if (Test-Path -LiteralPath $src) {
        $settings = Get-Json $src
    } else {
        Fail "no base profile at $src (pass -BaseConfigDir)"
    }
    $changed = [System.Collections.Generic.List[string]]::new()

    $settings.schema_version = 1
    $settings.video.base_width = $BaseW
    $settings.video.base_height = $BaseH
    $settings.video.output_width = 1920
    $settings.video.output_height = 1080
    $settings.video.fps = 60
    $settings.video.renderer = 'Auto'
    $settings.video.zero_copy_encoding = $true
    $settings.video.gpu_preview = $true
    $settings.video.gpu_priority = $true
    $changed.Add("video.base=$($BaseW)x$($BaseH), video.output=1920x1080, video.fps=60, gpu_preview=true")

    $settings.record.same_as_stream = $false
    $settings.record.format = 'Mkv'
    $settings.record.folder = $RecordDir
    $settings.record.output_size = @($RecordW, $RecordH)
    $settings.record.encoder.encoder = 'hevc_nvenc'
    $settings.record.encoder.rate_control = 'Quality'
    $settings.record.encoder.quality = 22
    $settings.record.encoder.preset = 'p5'
    $settings.record.encoder.keyframe_interval_secs = 2
    $settings.record.encoder.b_frames = 2
    $changed.Add("record.output_size=$($RecordW)x$($RecordH), record.encoder=hevc_nvenc, record.folder=<temp>")

    $settings.stream.server = 'rtmp://127.0.0.1:1935/live/stress'
    $settings.stream.key = 'stress'
    $settings.stream.encoder.encoder = 'h264_nvenc'
    $changed.Add('stream.server=rtmp://127.0.0.1:1935/live/stress, stream.key=stress (local listener)')

    $settings.replay.seconds = 30
    $settings.replay.format = 'Mp4'
    $settings.replay.vertical_too = $false

    $settings.remote.enabled = $true
    $settings.remote.port = $Port
    $settings.remote.password = ''
    $settings.remote.allow_network = $false
    $changed.Add("remote.enabled=true, remote.port=$Port, remote.allow_network=false")

    $settings.ffmpeg_path = ''

    $settings.ui.preview_enabled = $Preview
    $settings.ui.preview_max_fps = $PreviewFps
    $settings.ui.preview_slow_when_inactive = $true
    $settings.ui.layout = $null
    $settings.ui.docks = @{}
    $settings.ui.simple_mode = $false
    $settings.ui.setup_done = $true
    $settings.ui.onboarding_done = $true
    $settings.ui.tour_done = $true
    $settings.ui.preflight = $false
    $settings.ui.max_fps = 60
    $changed.Add("ui.preview_enabled=$($Preview.ToString().ToLower()), ui.preview_max_fps=$PreviewFps, ui.layout=<default>, ui.preflight=false")

    $settings.hotkeys = @(
        [pscustomobject]@{ keys = 'F9'; action = 'toggle_streaming' },
        [pscustomobject]@{ keys = 'Ctrl+Alt+Shift+F12'; action = 'toggle_recording' },
        [pscustomobject]@{ keys = 'F11'; action = 'toggle_replay_buffer' },
        [pscustomobject]@{ keys = 'F10'; action = 'save_replay' }
    )
    $changed.Add('hotkeys: F9=stream, Ctrl+Alt+Shift+F12=record, F11=replay, F10=save')

    $settings | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath (Join-Path $profiles 'Default.json') -Encoding UTF8

    # Scenes. One live display capture, one static colour, two filtered live scenes, one 4K test
    # pattern. Captures use the real display (monitor 0); the 4K scene is a true 4K source because
    # this machine's display is 2560x1440.
    function New-StressItem([int]$id, [string]$name, $source, $filters = @()) {
        [ordered]@{
            id = $id; name = $name; source = $source; visible = $true; locked = $false; keep_running = $false
            transform = [ordered]@{ x = 0.0; y = 0.0; scale_x = 1.0; scale_y = 1.0; crop = @(0, 0, 0, 0); opacity = 1.0 }
            video_filters = @($filters)
            audio_filters = @(); audio_tracks = 1; audio_monitor = 0; audio_volume = 1.0
            audio_muted = $false; audio_balance = 0.0; audio_sync_ms = 0
        }
    }
    $display = { [ordered]@{ kind = 'display_capture'; monitor_index = 0; capture_cursor = $true; max_fps = 0 } }
    function New-Scene([string]$name, $items) {
        [ordered]@{ name = $name; items = @($items); vertical = @() }
    }
    $cc = {
        param([double]$brightness)
        [ordered]@{
            enabled = $true; kind = 'color_correction'; gamma = 0.0; contrast = 0.1
            brightness = $brightness; saturation = 0.5; hue_shift = 0.0; opacity = 1.0
        }
    }
    $scenes = @(
        (New-Scene 'Static' @((New-StressItem 1 'Static Colour' ([ordered]@{ kind = 'color'; bgra = @(40, 70, 110, 255); width = $BaseW; height = $BaseH })))),
        (New-Scene 'Live' @((New-StressItem 1 'Display Capture' (& $display)))),
        (New-Scene 'Filters A' @((New-StressItem 1 'Display Capture' (& $display) @((& $cc -0.12))))),
        (New-Scene 'Filters B' @((New-StressItem 1 'Display Capture' (& $display) @((& $cc 0.12))))),
        (New-Scene 'FourK' @((New-StressItem 1 'Test Pattern 4K' ([ordered]@{ kind = 'test_pattern'; width = 3840; height = 2160 }))))
    )
    $collection = [ordered]@{
        scenes = $scenes
        current = 1
        next_id = 2
        transition = [ordered]@{ kind = [ordered]@{ kind = 'fade' }; duration_ms = 300 }
    }
    $collection | ConvertTo-Json -Depth 20 | Set-Content -LiteralPath (Join-Path $collections 'Default.json') -Encoding UTF8
    [ordered]@{ profile = 'Default'; collection = 'Default' } |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $Dir 'active.json') -Encoding UTF8

    return [pscustomobject]@{ Dir = $Dir; Changed = $changed; RecordDir = $RecordDir }
}

# ---------------------------------------------------------------- app lifecycle
function Test-BuildLaneBusy {
    $busy = @()
    foreach ($n in 'cargo', 'rustc', 'ferrous_qt') {
        $p = @(Get-Process -Name $n -ErrorAction SilentlyContinue)
        if ($p.Count -gt 0) { $busy += ("{0} (pid {1})" -f $n, ($p.Id -join ',')) }
    }
    $locks = @(Get-ChildItem -LiteralPath $env:TEMP -Filter '*ferrous*lock*' -ErrorAction SilentlyContinue)
    foreach ($l in $locks) { $busy += $l.FullName }
    return $busy
}
function Wait-GpuClear([int]$Minutes) {
    $deadline = (Get-Date).AddMinutes($Minutes)
    while ((Get-Date) -lt $deadline) {
        $busy = @(Test-BuildLaneBusy)
        if ($busy.Count -eq 0) { return }
        Write-Log ("waiting for the build/verify lane: {0}" -f ($busy -join ', ')) 'Yellow'
        Start-Sleep -Seconds 10
    }
    Fail "a build/verify lane still holds the machine after $Minutes min: $(@(Test-BuildLaneBusy) -join ', ')"
}
function Assert-GpuClear {
    $others = @(Get-Process -Name 'ferrous', 'Ferrous Studio', 'ferrous_qt', 'render_bench', 'nv12-harness' -ErrorAction SilentlyContinue)
    if ($others.Count -gt 0) {
        if ($StopExisting) {
            $keep = @($others | Where-Object { $_.ProcessName -in @('ferrous_qt', 'render_bench', 'nv12-harness') })
            if ($keep.Count -gt 0) { Fail ("a bench/verify process is running: {0}" -f (($keep | ForEach-Object { "$($_.ProcessName)($($_.Id))" }) -join ', ')) }
            foreach ($p in $others) {
                Write-Log "stopping the existing app pid $($p.Id) (-StopExisting)" 'Yellow'
                try { [void]$p.CloseMainWindow() } catch { }
                if (-not $p.WaitForExit(8000)) { try { Stop-Process -Id $p.Id -Force } catch { } }
            }
            Start-Sleep -Seconds 2
        } else {
            Fail ("another Ferrous instance is running: {0}; close it or pass -StopExisting" -f (($others | ForEach-Object { "$($_.ProcessName)($($_.Id))" }) -join ', '))
        }
    }
    $enc = @(Get-Process -Name 'ffmpeg', 'ffprobe', 'obs64', 'obs32', 'HandBrakeCLI' -ErrorAction SilentlyContinue)
    if ($enc.Count -gt 0) {
        Fail ("an encoder/consumer is running and would share the GPU: {0}" -f (($enc | ForEach-Object { "$($_.ProcessName)($($_.Id))" }) -join ', '))
    }
    $smi = Get-NvidiaSmiPath
    if (-not $smi) { Fail "nvidia-smi not found; this instrument reports NVIDIA's whole-GPU counters" }
    for ($i = 0; $i -lt 3; $i++) {
        $row = @(& $smi --query-gpu=utilization.gpu,utilization.encoder,utilization.decoder --format=csv,noheader,nounits 2>$null | Select-Object -First 1)
        if ($row -and $row[0]) {
            $f = @($row[0] -split ',' | ForEach-Object { $_.Trim() })
            if ($f.Count -ge 3) {
                $e = if ($f[1] -match '^\d+$') { [int]$f[1] } else { 0 }
                $d = if ($f[2] -match '^\d+$') { [int]$f[2] } else { 0 }
                if ($e -gt 2 -or $d -gt 2) {
                    Fail ("an encoder/decoder holds the GPU (encoder $e %, decoder $d %); refusing to measure")
                }
            }
        }
        Start-Sleep -Seconds 1
    }
}

function Start-StressApp([string]$ConfigDir, $Log) {
    if (-not (Test-Path -LiteralPath $ExePath)) { Fail "exe not found: $ExePath" }
    Write-Log "starting $ExePath"
    $env:FERROUS_CONFIG_DIR = $ConfigDir
    $env:FERROUS_PERF_LOG = '1'
    $env:FERROUS_GPU_STATS = '1'
    $proc = Start-Process -FilePath $ExePath -WorkingDirectory (Split-Path -Parent $ExePath) -PassThru
    $win = Wait-FerrousTopWindow -Process $proc -TimeoutSeconds 90
    if (-not $win) { Fail "the app (pid $($proc.Id)) never showed a window" }
    Assert-FerrousClient -Window $win -Probe 'gpu-stress' | Out-Null
    [void](Set-AppForeground $win $proc.Id)
    Start-Sleep -Seconds 2
    Connect-Obs -Port $RemotePort -TimeoutSeconds 40 | Out-Null
    $deadline = (Get-Date).AddSeconds(20)
    while ((Get-Date) -lt $deadline) {
        try { $s = Invoke-Obs 'GetSceneList'; if ($s.scenes.Count -ge 5) { break } } catch { }
        Start-Sleep -Seconds 1
    }
    $script:AppLog = Join-Path $ConfigDir 'ferrous-studio.log'
    return $proc
}
function Stop-StressApp($Proc) {
    if (-not $Proc) { return }
    $appPid = $Proc.Id
    try {
        foreach ($what in 'record', 'stream', 'replay') {
            try {
                $on = switch ($what) { 'record' { Test-Recording } 'stream' { Test-Streaming } 'replay' { Test-Replay } }
                if ($on) { Send-Hotkey $what; [void](Wait-State $what $false 25) }
            } catch { }
        }
    } catch { }
    try { [void]$Proc.CloseMainWindow() } catch { }
    if (-not $Proc.WaitForExit(15000)) { try { Stop-Process -Id $Proc.Id -Force } catch { } }
    if ($script:ObsWs) { try { $script:ObsWs.Dispose() } catch { } }
    $script:ObsWs = $null
    Start-Sleep -Seconds 2
    # A replay/segment muxer can outlive its parent when the app is killed or a stop races the
    # quit; that is measured (and reported), and cleared here so the next run is clean.
    $orphans = @(Get-CimInstance Win32_Process -Filter "Name='ffmpeg.exe'" -ErrorAction SilentlyContinue |
            Where-Object { $_.ParentProcessId -eq $appPid })
    foreach ($o in $orphans) { try { Stop-Process -Id $o.ProcessId -Force } catch { } }
    $script:OrphanedFfmpeg = $orphans.Count
    if ($orphans.Count -gt 0) { Write-Log ("killed {0} ffmpeg child(ren) left by pid {1}" -f $orphans.Count, $appPid) 'Yellow' }
}

# ---------------------------------------------------------------- sampler job
$SamplerHeader = 'time,gpu_util,gpu_mem_util,gpu_enc,gpu_dec,mem_used,mem_total,proc_vram_mb,smi_proc_vram_mb,app3d_max,app3d_sum,app_all_max,app_engines,app_engine_types,app_invalid,app_total,cpu_pct,ws_mb,threads,handles,ffmpeg_count,other_user_gpu'

function Start-GpuStressSampler([int]$AppPid, [string]$File, [double]$IntervalSeconds) {
    Set-Content -LiteralPath $File -Value $SamplerHeader
    $job = Start-Job -ArgumentList @($AppPid, $File, (Join-Path $PSScriptRoot 'lib\gpu.ps1'), $IntervalSeconds, $SamplerHeader) -ScriptBlock {
        param($appPid, $out, $lib, $interval, $header)
        $inv = [Globalization.CultureInfo]::InvariantCulture
        [Threading.Thread]::CurrentThread.CurrentCulture = $inv
        $ErrorActionPreference = 'Continue'
        . $lib
        function Fmt2($v) {
            if ($null -eq $v) { return '' }
            return ([double]$v).ToString('F2', $inv)
        }
        $sampler = New-GpuEngineSampler $appPid
        $smi = Get-NvidiaSmiPath
        $prevCpu = $null
        $prevTime = $null
        $cache = [System.Collections.Generic.Dictionary[string, object]]::new([StringComparer]::OrdinalIgnoreCase)
        $category = $null
        try { $category = [System.Diagnostics.PerformanceCounterCategory]::new('GPU Process Memory') } catch { }
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $next = $clock.Elapsed.TotalSeconds
        while ($true) {
            $next += $interval
            $wait = $next - $clock.Elapsed.TotalSeconds
            if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]($wait * 1000)) }
            while ($clock.Elapsed.TotalSeconds -lt $next) { Start-Sleep -Milliseconds 5 }
            $now = Get-Date
            $proc = Get-Process -Id $appPid -ErrorAction SilentlyContinue
            if (-not $proc) { break }

            $gpu = $null; $gm = ''; $ge = ''; $gd = ''; $mu = ''; $mt = ''
            try {
                $row = @(& $smi --query-gpu=utilization.gpu,utilization.memory,utilization.encoder,utilization.decoder,memory.used,memory.total --format=csv,noheader,nounits 2>$null | Select-Object -First 1)
                if ($row -and $row[0]) {
                    $f = @($row[0] -split ',' | ForEach-Object { $_.Trim() })
                    if ($f.Count -ge 6) {
                        if ($f[0] -match '^\d+$') { $gpu = [int]$f[0] }
                        if ($f[1] -match '^\d+$') { $gm = [int]$f[1] }
                        if ($f[2] -match '^\d+$') { $ge = [int]$f[2] }
                        if ($f[3] -match '^\d+$') { $gd = [int]$f[3] }
                        if ($f[4] -match '^\d+$') { $mu = [int]$f[4] }
                        if ($f[5] -match '^\d+$') { $mt = [int]$f[5] }
                    }
                }
            } catch { }

            $smiProc = ''
            $otherUsers = 0
            try {
                $rows = @(& $smi --query-compute-apps=pid,used_memory --format=csv,noheader,nounits 2>$null)
                foreach ($r in $rows) {
                    if (-not $r) { continue }
                    $p = @($r -split ',' | ForEach-Object { $_.Trim() })
                    if ($p.Count -lt 2 -or -not ($p[0] -match '^\d+$')) { continue }
                    if ([int]$p[0] -eq $appPid -and $p[1] -match '^\d+$') { $smiProc = [int]$p[1] }
                    if ([int]$p[0] -ne $appPid -and [int]$p[0] -ne 4) { $otherUsers++ }
                }
            } catch { }

            $procVram = ''
            if ($category) {
                try {
                    $sum = [double]0
                    foreach ($inst in @($category.GetInstanceNames())) {
                        if ($inst -notmatch ('^pid_' + $appPid + '_')) { continue }
                        if (-not $cache.ContainsKey($inst)) {
                            $cache[$inst] = [System.Diagnostics.PerformanceCounter]::new('GPU Process Memory', 'Dedicated Usage', $inst, $true)
                        }
                        $sum += [double]$cache[$inst].NextValue()
                    }
                    $procVram = [math]::Round($sum / 1MB, 1)
                } catch { }
            }

            $eng = $null
            $types = ''
            try {
                $eng = Read-GpuEngineSampler $sampler
                $types = (@(Get-GpuEngineInstanceNames $appPid | ForEach-Object {
                            if ($_ -match 'engtype_([^#]+)') { $Matches[1] }
                        } | Sort-Object -Unique) -join ';')
            } catch { }
            if ($null -eq $eng) {
                $eng = [pscustomobject]@{ Sum = 0; Max = 0; Sum3D = 0; Max3D = 0; Engines = 0; Invalid = 0; Total = 0 }
            }

            try { $proc.Refresh() } catch { }
            $cpu = $proc.TotalProcessorTime.TotalSeconds
            $cpuPct = ''
            if ($null -ne $prevCpu -and $null -ne $prevTime) {
                $dt = ($now - $prevTime).TotalSeconds
                if ($dt -gt 0) { $cpuPct = [math]::Round((($cpu - $prevCpu) / ($dt * [Environment]::ProcessorCount)) * 100, 1) }
            }
            $prevCpu = $cpu
            $prevTime = $now
            $ff = @(Get-Process -Name 'ffmpeg' -ErrorAction SilentlyContinue).Count

            $fields = @(
                $now.ToString('yyyy-MM-dd HH:mm:ss.fff', $inv)
                $gpu; $gm; $ge; $gd; $mu; $mt; $procVram; $smiProc
                (Fmt2 $eng.Max3D); (Fmt2 $eng.Sum3D); (Fmt2 $eng.Max); $eng.Engines; $types; $eng.Invalid; $eng.Total
                $cpuPct; ([math]::Round($proc.WorkingSet64 / 1MB, 1)); $proc.Threads.Count; $proc.HandleCount; $ff; $otherUsers
            )
            Add-Content -LiteralPath $out -Value ($fields -join ',')
        }
        Dispose-GpuEngineSampler $sampler
        foreach ($c in $cache.Values) { try { $c.Dispose() } catch { } }
    }
    return $job
}

# ---------------------------------------------------------------- run definitions
function New-RunPlan {
    param([int[]]$Wanted, [switch]$RecordPreviewOff)
    $aScenarios = if ($RecordPreviewOff) { @(1, 5) } else { @(1) }
    $bScenarios = if ($RecordPreviewOff) { @(2, 3, 4, 7, 8, 9, 10, 11) } else { @(2, 3, 4, 5, 7, 8, 9, 10, 11) }
    $all = @(
        [pscustomobject]@{ Id = 'A'; Preview = $false; RecordW = 1920; RecordH = 1080; BaseW = 2560; BaseH = 1440; Scenarios = $aScenarios },
        [pscustomobject]@{ Id = 'B'; Preview = $true; RecordW = 1920; RecordH = 1080; BaseW = 2560; BaseH = 1440; Scenarios = $bScenarios },
        [pscustomobject]@{ Id = 'C'; Preview = $true; RecordW = 3840; RecordH = 2160; BaseW = 3840; BaseH = 2160; Scenarios = @(6) }
    )
    return @($all | Where-Object { @($_.Scenarios | Where-Object { $Wanted -contains $_ }).Count -gt 0 })
}

function Get-ScenarioDef([int]$id) {
    switch ($id) {
        1 { return [pscustomobject]@{ Id = 1; Name = 'idle, preview closed'; Scene = 'Live'; Duration = $Seconds; Start = @(); Stop = @(); Sweep = $false; Maximise = $false; Transition = 0; Note = 'preview_enabled=false (profile field), no outputs, no input' } }
        2 { return [pscustomobject]@{ Id = 2; Name = 'idle, preview open, static scene'; Scene = 'Static'; Duration = $Seconds; Start = @(); Stop = @(); Sweep = $false; Maximise = $false; Transition = 0; Note = 'static colour source at base size; preview paints it' } }
        3 { return [pscustomobject]@{ Id = 3; Name = 'idle, preview open, live display capture'; Scene = 'Live'; Duration = $Seconds; Start = @(); Stop = @(); Sweep = $false; Maximise = $false; Transition = 0; Note = 'display capture monitor 0, no input' } }
        4 { return [pscustomobject]@{ Id = 4; Name = 'pointer sweep over live preview'; Scene = 'Live'; Duration = $Seconds; Start = @(); Stop = @(); Sweep = $true; Maximise = $false; Transition = 0; Note = 'SetCursorPos as fast as the host allows inside the preview pane' } }
        5 { return [pscustomobject]@{ Id = 5; Name = 'record only 1080p60 NVENC'; Scene = 'Live'; Duration = $Seconds; Start = @('record'); Stop = @('record'); Sweep = $false; Maximise = $false; Transition = 0; Note = 'HEVC NVENC, record.output_size 1920x1080 at 60 fps' } }
        6 { return [pscustomobject]@{ Id = 6; Name = 'record only 4K60 NVENC'; Scene = 'FourK'; Duration = $Seconds; Start = @('record'); Stop = @('record'); Sweep = $false; Maximise = $false; Transition = 0; Note = 'HEVC NVENC, 3840x2160 canvas and output from a true 4K test-pattern source' } }
        7 { return [pscustomobject]@{ Id = 7; Name = 'record + replay buffer'; Scene = 'Live'; Duration = $Seconds; Start = @('record', 'replay'); Stop = @('replay', 'record'); Sweep = $false; Maximise = $false; Transition = 0; Note = 'F10 save exercised after the sampled window' } }
        8 { return [pscustomobject]@{ Id = 8; Name = 'record + replay + stream'; Scene = 'Live'; Duration = $Seconds; Start = @('record', 'replay', 'stream'); Stop = @('stream', 'replay', 'record'); Sweep = $false; Maximise = $false; Transition = 0; Note = 'stream to a local ffmpeg RTMP listener on 127.0.0.1:1935' } }
        9 { return [pscustomobject]@{ Id = 9; Name = 'filters + transition on a live source'; Scene = 'Filters A'; Duration = $Seconds; Start = @(); Stop = @(); Sweep = $false; Maximise = $false; Transition = 4; Note = 'colour-correction on two live scenes, program cut every 4 s through the 300 ms fade' } }
        10 { return [pscustomobject]@{ Id = 10; Name = 'maximised, record + replay + live preview + sweep'; Scene = 'Live'; Duration = $Seconds; Start = @('record', 'replay'); Stop = @('replay', 'record'); Sweep = $true; Maximise = $true; Transition = 0; Note = 'worst interactive case at 1080p60 record' } }
        11 { return [pscustomobject]@{ Id = 11; Name = 'soak: scenario 10'; Scene = 'Live'; Duration = [Math]::Max(60, $SoakMinutes * 60); Start = @('record', 'replay'); Stop = @('replay', 'record'); Sweep = $true; Maximise = $true; Transition = 0; Note = "$SoakMinutes min of scenario 10; memory/VRAM slope and session/ffmpeg leak check" } }
    }
    throw "unknown scenario $id"
}

# ---------------------------------------------------------------- phase execution
$script:Phases = [System.Collections.Generic.List[object]]::new()
$script:PhaseSeq = 0

function Invoke-Phase($Def) {
    $script:PhaseSeq++
    $phase = [ordered]@{
        run = $script:CurrentRun
        id = $Def.Id
        name = $Def.Name
        note = $Def.Note
        scene = $Def.Scene
        planned_seconds = $Def.Duration
        start = $null
        end = $null
        status = 'PASS'
        status_reason = ''
        verification = [ordered]@{}
        sweep = $null
        transitions = @()
    }
    try {
        Set-Scene $Def.Scene
        [void](Wait-OutputsDrained -AppPid $script:App.Id -TimeoutSeconds 40 -Where "start of scenario $($Def.Id)")
        foreach ($o in $Def.Start) {
            Set-Output $o $true "scenario $($Def.Id) start"
            $phase.verification[$o] = 'active'
        }
        if ($Def.Maximise) {
            $win = Get-AppWindow $script:App
            if (-not $win) { throw 'no window to maximise' }
            [void][FerrousStressNative]::ShowWindow($win.Handle, 3)
            Start-Sleep -Milliseconds 800
            if (-not [FerrousStressNative]::IsZoomed($win.Handle)) { throw 'the window did not maximise' }
        } else {
            $win = Get-AppWindow $script:App
            if (-not $win) { throw 'no window to measure' }
            [void][FerrousStressNative]::ShowWindow($win.Handle, 9)
            [void][FerrousStressNative]::MoveWindow($win.Handle, 80, 60, 1440, 880, $true)
            Start-Sleep -Milliseconds 500
        }
        Start-Sleep -Seconds 2
        $win = Get-AppWindow $script:App
        if (-not $win) { throw 'the app window disappeared' }
        $foreground = Set-AppForeground $win $script:App.Id
        if ($Def.Maximise -and -not [FerrousStressNative]::IsZoomed($win.Handle)) {
            [void][FerrousStressNative]::ShowWindow($win.Handle, 3)
            Start-Sleep -Milliseconds 600
        }
        $win = Get-AppWindow $script:App
        $rect = Get-ClientRect $win
        if (-not $foreground) { Write-Log "scenario $($Def.Id): the app is not the foreground window; preview may be paced down" 'Yellow' }
        $phase.window = [ordered]@{ width = $rect.Width; height = $rect.Height; foreground = $foreground; maximised = [FerrousStressNative]::IsZoomed($win.Handle) }

        $phase.start = (Get-Date).ToString('o')
        $sw = [Diagnostics.Stopwatch]::StartNew()
        if ($Def.Sweep) {
            $preview = [pscustomobject]@{
                Left = $rect.Left + [int]($rect.Width * 0.22)
                Top = $rect.Top + [int]($rect.Height * 0.12)
                Width = [int]($rect.Width * 0.50)
                Height = [int]($rect.Height * 0.76)
            }
            $sweep = Invoke-Sweep -DurationSeconds $Def.Duration -Rect $preview -SwitchEverySeconds $Def.Transition
            $phase.sweep = [ordered]@{
                moves = $sweep.Moves; seconds = [math]::Round($sweep.Seconds, 3)
                rate_hz = [math]::Round($sweep.Rate, 1); switches = @($sweep.Switches)
            }
        } else {
            $nextSwitch = if ($Def.Transition -gt 0) { [double]$Def.Transition } else { [double]::MaxValue }
            $sceneIndex = 0
            $names = @('Filters A', 'Filters B')
            while ($sw.Elapsed.TotalSeconds -lt $Def.Duration) {
                Start-Sleep -Milliseconds 200
                if ($sw.Elapsed.TotalSeconds -ge $nextSwitch) {
                    $sceneIndex = 1 - $sceneIndex
                    $at = (Get-Date).ToString('o')
                    try {
                        Set-Scene $names[$sceneIndex]
                        $phase.transitions += [ordered]@{ time = $at; scene = $names[$sceneIndex]; result = 'ok' }
                    } catch {
                        $phase.transitions += [ordered]@{ time = $at; scene = $names[$sceneIndex]; result = $_.Exception.Message }
                        $phase.status = 'FAIL'; $phase.status_reason = 'scene transition failed'
                    }
                    $nextSwitch = $sw.Elapsed.TotalSeconds + $Def.Transition
                }
            }
        }
        $sw.Stop()
        $phase.end = (Get-Date).ToString('o')
        $phase.actual_seconds = [math]::Round($sw.Elapsed.TotalSeconds, 2)
        if ($Def.Transition -gt 0 -and $phase.transitions.Count -eq 0) {
            $phase.status = 'FAIL'; $phase.status_reason = 'no transitions ran'
        }
        if ($Def.Id -eq 7) {
            # F10: save the buffer after the measured window so the write does not pollute it, but
            # before the replay buffer is stopped (a stopped buffer has nothing to save).
            $before = @(Get-ChildItem -LiteralPath $script:Config.RecordDir -Filter '*.mp4' -ErrorAction SilentlyContinue)
            Send-Hotkey 'save'
            $deadline = (Get-Date).AddSeconds(40)
            $saved = $null
            while ((Get-Date) -lt $deadline) {
                Start-Sleep -Seconds 2
                $after = @(Get-ChildItem -LiteralPath $script:Config.RecordDir -Filter '*.mp4' -ErrorAction SilentlyContinue)
                $saved = @($after | Where-Object { $before.FullName -notcontains $_.FullName } | Select-Object -First 1)
                if ($saved) { break }
            }
            if ($saved) {
                $phase.verification['save-replay'] = "ok: $($saved.FullName) ($([math]::Round($saved.Length / 1MB, 1)) MB)"
                $script:ReplaySave = $saved.FullName
            } else {
                $phase.verification['save-replay'] = 'no new mp4 appeared within 40 s'
                $phase.status = 'FAIL'; $phase.status_reason = ("{0}; F10 save produced no clip" -f $phase.status_reason).Trim('; ')
            }
        }
        foreach ($o in $Def.Stop) {
            try {
                Set-Output $o $false "scenario $($Def.Id) stop"
                $phase.verification["$o-stopped"] = 'ok'
            } catch {
                $phase.status = 'FAIL'
                $phase.status_reason = ("{0}; {1}" -f $phase.status_reason, $_.Exception.Message).Trim('; ')
            }
        }
        [void](Wait-OutputsDrained -AppPid $script:App.Id -TimeoutSeconds 45 -Where "end of scenario $($Def.Id)")
    } catch {
        $phase.status = 'BLOCKED'
        $phase.status_reason = $_.Exception.Message
        if (-not $phase.start) { $phase.start = (Get-Date).ToString('o') }
        if (-not $phase.end) { $phase.end = (Get-Date).ToString('o') }
        foreach ($o in @('record', 'replay', 'stream')) {
            try { Set-Output $o $false 'cleanup' } catch { }
        }
    }
    $script:Phases.Add($phase)
    $color = switch ($phase.status) { 'PASS' { 'Green' } 'FAIL' { 'Red' } default { 'Yellow' } }
    $sweepText = if ($phase.sweep) { ", sweep {0:N0} Hz" -f $phase.sweep.rate_hz } else { '' }
    Write-Log ("scenario {0} [{1}] {2} ({3:N1} s{4}){5}" -f
        $Def.Id, $phase.status, $Def.Name, [double]$phase.actual_seconds, $sweepText,
        $(if ($phase.status_reason) { ": $($phase.status_reason)" } else { '' })) $color
}

# ---------------------------------------------------------------- analysis
function Convert-Time([string]$iso) {
    return [datetime]::Parse($iso, $inv, [Globalization.DateTimeStyles]::RoundtripKind).ToLocalTime()
}

function Read-AppSnapshots([string]$LogPath) {
    $out = [System.Collections.Generic.List[object]]::new()
    if (-not (Test-Path -LiteralPath $LogPath)) { return $out }
    $rxStamp = '\s*\[(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.\d+)?Z'
    foreach ($line in [IO.File]::ReadLines($LogPath)) {
        if ($line -match ($rxStamp + '[^\]]*\]\s+perf: ([\d.]+) fps')) {
            $t = Convert-Time ($Matches[1] + 'Z')
            $snap = [ordered]@{
                time = $t.ToString('o'); fps = [double]$Matches[2]
                work_avg = $null; work_p95 = $null; work_max = $null; gpu_wait = $null; missed = $null
                frame_ms = $null; redraws = $null
                compose_w = $null; compose_h = $null; compose_passes = $null; readbacks = $null
                bgra_readbacks = $null; nv12_passes = $null; vp_blits = $null; encode_submits = $null
                sessions = $null; vram_mb = $null; encoder_vram_mb = $null; nv12_vram_mb = $null
                canvas_vram_mb = $null; cache_mb = $null; filter_passes = $null; source_nv12 = $null
                gpu_busy_ms_s = $null; ui_ms_s = $null; compose_gpu_ms_s = $null
                encode_gpu_ms_s = $null; other_gpu_ms_s = $null; ts_pairs = $null; ui_ts_pairs = $null
                line = $line
            }
            if ($line -match 'work avg ([\d.]+) ms / p95 ([\d.]+) ms / max ([\d.]+) ms') {
                $snap.work_avg = [double]$Matches[1]; $snap.work_p95 = [double]$Matches[2]; $snap.work_max = [double]$Matches[3]
            }
            if ($line -match 'gpu wait avg ([\d.]+) ms, missed (\d+)') {
                $snap.gpu_wait = [double]$Matches[1]; $snap.missed = [int]$Matches[2]
            }
            if ($line -match 'pipe/frame: compose (\d+)x(\d+)') {
                $snap.compose_w = [int]$Matches[1]; $snap.compose_h = [int]$Matches[2]
            }
            if ($line -match 'compose passes ([\d.]+)') { $snap.compose_passes = [double]$Matches[1] }
            if ($line -match 'filter passes ([\d.]+)') { $snap.filter_passes = [double]$Matches[1] }
            if ($line -match 'readbacks ([\d.]+) \(bgra ([\d.]+)\)') {
                $snap.readbacks = [double]$Matches[1]; $snap.bgra_readbacks = [double]$Matches[2]
            }
            if ($line -match 'nv12 passes ([\d.]+)') { $snap.nv12_passes = [double]$Matches[1] }
            if ($line -match 'source nv12 ([\d.]+)') { $snap.source_nv12 = [double]$Matches[1] }
            if ($line -match 'vp blits ([\d.]+)') { $snap.vp_blits = [double]$Matches[1] }
            if ($line -match 'encode submits ([\d.]+)') { $snap.encode_submits = [double]$Matches[1] }
            if ($line -match 'sessions (\d+)') { $snap.sessions = [int]$Matches[1] }
            if ($line -match 'gpu busy ([\d.]+) ms/s \(ui ([\d.]+), compose ([\d.]+), encode ([\d.]+), other ([\d.]+)\)') {
                $snap.gpu_busy_ms_s = [double]$Matches[1]; $snap.ui_ms_s = [double]$Matches[2]
                $snap.compose_gpu_ms_s = [double]$Matches[3]; $snap.encode_gpu_ms_s = [double]$Matches[4]
                $snap.other_gpu_ms_s = [double]$Matches[5]
            }
            if ($line -match 'ts pairs (\d+) \(ui (\d+)\)') {
                $snap.ts_pairs = [int]$Matches[1]; $snap.ui_ts_pairs = [int]$Matches[2]
            }
            if ($line -match 'vram ([\d.]+) MB \(encoder ([\d.]+) / nv12 ([\d.]+) / spare ([\d.]+)\) \+ canvas ([\d.]+) MB, cache ([\d.]+) MB') {
                $snap.vram_mb = [double]$Matches[1]; $snap.encoder_vram_mb = [double]$Matches[2]
                $snap.nv12_vram_mb = [double]$Matches[3]; $snap.canvas_vram_mb = [double]$Matches[5]
                $snap.cache_mb = [double]$Matches[6]
            }
            $out.Add([pscustomobject]$snap)
        } elseif ($line -match ($rxStamp + '[^\]]*\]\s+UI redraws: ([\d.]+)/s; frame ([\d.]+) ms')) {
            $t = Convert-Time ($Matches[1] + 'Z')
            $out.Add([pscustomobject]@{
                    time = $t.ToString('o'); fps = $null; work_avg = $null; work_p95 = $null
                    work_max = $null; gpu_wait = $null; missed = $null
                    frame_ms = [double]$Matches[3]; redraws = [double]$Matches[2]
                    compose_w = $null; compose_h = $null; compose_passes = $null; readbacks = $null
                    bgra_readbacks = $null; nv12_passes = $null; vp_blits = $null; encode_submits = $null
                    sessions = $null; vram_mb = $null; encoder_vram_mb = $null; nv12_vram_mb = $null
                    canvas_vram_mb = $null; cache_mb = $null; filter_passes = $null; source_nv12 = $null
                    gpu_busy_ms_s = $null; ui_ms_s = $null; compose_gpu_ms_s = $null
                    encode_gpu_ms_s = $null; other_gpu_ms_s = $null; ts_pairs = $null; ui_ts_pairs = $null
                    line = $line
                })
        }
    }
    return @($out | Sort-Object { [datetime]::Parse($_.time, $inv) })
}

function Merge-AppFields($Base, $Snaps) {
    # Latest snapshot that carries each field; the UI line and the perf line alternate.
    $t = [datetime]::Parse($Base.timestamp, $inv)
    $best = @{}
    for ($i = $Snaps.Count - 1; $i -ge 0; $i--) {
        $s = $Snaps[$i]
        $st = [datetime]::Parse($s.time, $inv)
        if ($st -gt $t) { continue }
        $age = ($t - $st).TotalSeconds
        if ($age -gt 6.0) { break }
        foreach ($p in $s.PSObject.Properties) {
            if ($p.Name -in @('time', 'line')) { continue }
            if ($null -eq $p.Value) { continue }
            if (-not $best.ContainsKey($p.Name)) { $best[$p.Name] = [pscustomobject]@{ Value = $p.Value; Age = $age } }
        }
    }
    foreach ($k in @('fps', 'work_avg', 'work_p95', 'work_max', 'gpu_wait', 'missed', 'frame_ms', 'redraws',
            'compose_w', 'compose_h', 'compose_passes', 'readbacks', 'bgra_readbacks', 'nv12_passes',
            'vp_blits', 'encode_submits', 'sessions', 'vram_mb', 'encoder_vram_mb', 'nv12_vram_mb',
            'canvas_vram_mb', 'cache_mb', 'filter_passes', 'source_nv12',
            'gpu_busy_ms_s', 'ui_ms_s', 'compose_gpu_ms_s', 'encode_gpu_ms_s', 'other_gpu_ms_s',
            'ts_pairs', 'ui_ts_pairs')) {
        $value = if ($best.ContainsKey($k)) { $best[$k].Value } else { $null }
        $name = switch ($k) {
            'redraws' { 'ui_redraws_per_s' }
            'work_p95' { 'work_p95_ms' }
            'work_max' { 'work_max_ms' }
            default { $k }
        }
        $Base | Add-Member -NotePropertyName $name -NotePropertyValue $value -Force
    }
    $ageValue = if ($best.ContainsKey('fps') -or $best.ContainsKey('frame_ms')) {
        [math]::Round((@($best.Values | Measure-Object -Property Age -Maximum).Maximum), 1)
    } else { $null }
    $Base | Add-Member -NotePropertyName 'app_log_age_s' -NotePropertyValue $ageValue -Force
    return $Base
}

function Get-Stats($Values) {
    $v = @($Values | Where-Object {
            if ($null -eq $_) { return $false }
            if ($_ -is [string]) { return $_.Trim() -ne '' }
            return $true
        } | ForEach-Object { [double]$_ })
    if ($v.Count -eq 0) { return $null }
    $sorted = @($v | Sort-Object)
    $p95 = $sorted[[Math]::Min($sorted.Count - 1, [int][Math]::Ceiling(0.95 * $sorted.Count) - 1)]
    return [ordered]@{
        count = $v.Count
        mean = [math]::Round(($v | Measure-Object -Average).Average, 2)
        min = [math]::Round($sorted[0], 2)
        max = [math]::Round($sorted[-1], 2)
        p95 = [math]::Round($p95, 2)
    }
}

function Get-Slope($Points) {
    # Least squares y per minute. $Points: @( @(minutes, value), ... )
    $n = $Points.Count
    if ($n -lt 3) { return $null }
    $sx = 0.0; $sy = 0.0; $sxx = 0.0; $sxy = 0.0
    foreach ($p in $Points) { $x = [double]$p[0]; $y = [double]$p[1]; $sx += $x; $sy += $y; $sxx += $x * $x; $sxy += $x * $y }
    $den = $n * $sxx - $sx * $sx
    if ([Math]::Abs($den) -lt 1e-9) { return $null }
    return [math]::Round(($n * $sxy - $sx * $sy) / $den, 3)
}

# ---------------------------------------------------------------- main
Write-Log "Ferrous GPU stress -> $OutDir"
Write-Log "exe: $ExePath"
Write-Log ("host: {0}; gpu: {1}" -f $env:COMPUTERNAME, (@(& (Get-NvidiaSmiPath) --query-gpu=name,driver_version,memory.total --format=csv,noheader) -join ' | '))
$scenariosWanted = @($Scenarios -split '[,; ]+' | Where-Object { $_ } | ForEach-Object { [int]$_ } | Sort-Object -Unique)
if (@($scenariosWanted | Where-Object { $_ -lt 1 -or $_ -gt 11 }).Count -gt 0) { Fail "scenarios must be 1..11, got '$Scenarios'" }
if ($scenariosWanted -contains 11 -and $SoakMinutes -eq 0) { $scenariosWanted = @($scenariosWanted | Where-Object { $_ -ne 11 }) }

Wait-GpuClear -Minutes $BuildWaitMinutes
Assert-GpuClear

# eframe keeps the window size/maximised state in a per-user storage file that FERROUS_CONFIG_DIR
# does not redirect. Preserve it: the stress run maximises the window for scenarios 10/11.
$appRon = Join-Path $env:APPDATA 'Ferrous\data\app.ron'
$appRonBackup = $appRon + '.gpu-stress-backup'
$appRonExisted = Test-Path -LiteralPath $appRon
if ($appRonExisted) { Copy-Item -LiteralPath $appRon -Destination $appRonBackup -Force }

$exeInfo = Get-Item -LiteralPath $ExePath
$exeHash = (Get-FileHash -LiteralPath $ExePath -Algorithm SHA256).Hash
$runs = @(New-RunPlan -Wanted $scenariosWanted -RecordPreviewOff:$RecordPreviewOff)
$runResults = [System.Collections.Generic.List[object]]::new()
$allSamples = [System.Collections.Generic.List[object]]::new()
$appSnapshots = [System.Collections.Generic.List[object]]::new()

foreach ($run in $runs) {
    $script:CurrentRun = $run.Id
    $configDir = Join-Path $OutDir ("config-" + $run.Id)
    $recordDir = Join-Path $env:TEMP ("ferrous-gpu-stress-record-" + $run.Id + "-" + (Get-Date -Format 'HHmmss'))
    New-Item -ItemType Directory -Path $recordDir -Force | Out-Null
    $config = New-StressConfig -Dir $configDir -Preview $run.Preview -RecordW $run.RecordW -RecordH $run.RecordH `
        -BaseW $run.BaseW -BaseH $run.BaseH -Port $RemotePort -RecordDir $recordDir -PreviewFps $PreviewFps
    $script:Config = $config
    Write-Log ("run {0}: preview={1}, record {2}x{3}, base {4}x{5}" -f $run.Id, $run.Preview, $run.RecordW, $run.RecordH, $run.BaseW, $run.BaseH) 'Cyan'

    $rawFile = Join-Path $RawDir ("samples-" + $run.Id + ".csv")
    $listener = $null
    $app = $null
    $sampler = $null
    $streamProof = $null
    $script:OrphanedFfmpeg = 0
    $script:ListenerLog = $null
    try {
        if ($scenariosWanted -contains 8 -and $run.Id -eq 'B') {
            $ffmpeg = (Get-Command ffmpeg -ErrorAction SilentlyContinue).Source
            if (-not $ffmpeg) { throw 'scenario 8 needs ffmpeg on PATH for the local RTMP listener' }
            $script:ListenerLog = Join-Path $RawDir 'rtmp-listener.log'
            $listener = Start-Process -FilePath $ffmpeg -ArgumentList @(
                '-hide_banner', '-nostdin', '-loglevel', 'info', '-listen', '1',
                '-i', 'rtmp://127.0.0.1:1935/live/stress', '-f', 'null', '-'
            ) -PassThru -WindowStyle Hidden -RedirectStandardError $script:ListenerLog -RedirectStandardOutput (Join-Path $RawDir 'rtmp-listener.out.log')
            Write-Log "local RTMP listener: ffmpeg pid $($listener.Id) on rtmp://127.0.0.1:1935/live/stress"
        }
        $app = Start-StressApp -ConfigDir $configDir -Log $null
        $script:App = $app
        $sampler = Start-GpuStressSampler -AppPid $app.Id -File $rawFile -IntervalSeconds 1.0
        Start-Sleep -Seconds 2

        $runScenarios = @($run.Scenarios | Where-Object { $scenariosWanted -contains $_ })
        foreach ($sid in $runScenarios) {
            $def = Get-ScenarioDef $sid
            Invoke-Phase $def
        }
    } catch {
        Write-Log "run $($run.Id) aborted: $($_.Exception.Message)" 'Red'
        $runResults.Add([ordered]@{ id = $run.Id; error = $_.Exception.Message })
        # A scenario with no phase row is still reported as BLOCKED.
        foreach ($sid in @($run.Scenarios | Where-Object { $scenariosWanted -contains $_ })) {
            if (-not ($script:Phases | Where-Object { $_.run -eq $run.Id -and $_.id -eq $sid })) {
                $d = Get-ScenarioDef $sid
                $script:Phases.Add([ordered]@{
                        run = $run.Id; id = $sid; name = $d.Name; note = $d.Note; scene = $d.Scene
                        planned_seconds = $d.Duration; start = (Get-Date).ToString('o'); end = (Get-Date).ToString('o')
                        status = 'BLOCKED'; status_reason = "run aborted: $($_.Exception.Message)"
                        verification = @{}; sweep = $null; transitions = @(); actual_seconds = 0
                    })
            }
        }
    } finally {
        if ($sampler) { Stop-Job -Job $sampler -ErrorAction SilentlyContinue; Remove-Job -Job $sampler -Force -ErrorAction SilentlyContinue }
        Stop-StressApp $app
        $streamProof = $null
        if ($listener) {
            if (-not $listener.HasExited) {
                if (-not $listener.WaitForExit(12000)) { try { Stop-Process -Id $listener.Id -Force } catch { } }
            }
            $proof = [ordered]@{ pid = $listener.Id; exited = $listener.HasExited; exit_code = $null; log = $script:ListenerLog; frames_seen = $false; input_seen = $false; tail = '' }
            if ($listener.HasExited) { try { $proof.exit_code = $listener.ExitCode } catch { } }
            if ($script:ListenerLog -and (Test-Path -LiteralPath $script:ListenerLog)) {
                $text = Get-Content -LiteralPath $script:ListenerLog -Raw
                $proof.input_seen = [bool]($text -match 'Input #0')
                $proof.frames_seen = [bool]($text -match 'frame=\s*\d+')
                $proof.tail = (@($text -split "`r?`n" | Where-Object { $_ -match 'Input #0|Stream #0|frame=' } | Select-Object -Last 4) -join ' | ')
            }
            $streamProof = $proof
            $script:StreamProof = $proof
        }
        $logPath = Join-Path $configDir 'ferrous-studio.log'
        if (Test-Path -LiteralPath $logPath) {
            Copy-Item -LiteralPath $logPath -Destination (Join-Path $RawDir ("app-" + $run.Id + ".log")) -Force
            $appSnapshots.AddRange(@(Read-AppSnapshots $logPath | ForEach-Object { $_ }))
        }
        # Sizes before cleanup, then remove the recordings unless asked to keep them.
        $files = @(Get-ChildItem -LiteralPath $recordDir -Recurse -File -ErrorAction SilentlyContinue)
        $runResults.Add([ordered]@{
                id = $run.Id
                preview = $run.Preview
                record = "$($run.RecordW)x$($run.RecordH)"
                base = "$($run.BaseW)x$($run.BaseH)"
                record_dir = $recordDir
                recording_files = @($files | ForEach-Object { [ordered]@{ path = $_.FullName; mb = [math]::Round($_.Length / 1MB, 1) } })
                recording_mb = [math]::Round((@($files | Measure-Object -Property Length -Sum).Sum) / 1MB, 1)
                config_changes = @($config.Changed)
                stream_receiver = $streamProof
                orphaned_ffmpeg_after_stop = $script:OrphanedFfmpeg
            })
        if (-not $KeepRecordings) {
            Start-Sleep -Seconds 1
            try { Remove-Item -LiteralPath $recordDir -Recurse -Force -ErrorAction SilentlyContinue } catch { }
        }
    }
}

# ---------------------------------------------------------------- assemble samples
$columns = @(
    'timestamp', 'run', 'phase_id', 'phase_name', 'phase_time_s', 'warmup_discarded',
    'gpu_util_pct', 'gpu_mem_util_pct', 'encoder_pct', 'decoder_pct', 'gpu_mem_used_mb', 'gpu_mem_total_mb',
    'proc_vram_mb', 'smi_proc_vram_mb', 'app3d_pct', 'app_all_max_pct', 'app_engines', 'app_engine_types',
    'engine_invalid', 'engine_total', 'cpu_pct', 'working_set_mb', 'threads', 'handles', 'ffmpeg_count',
    'ui_redraws_per_s', 'frame_ms', 'fps', 'work_p95_ms', 'work_max_ms',
    'compose_w', 'compose_h', 'compose_passes', 'readbacks', 'bgra_readbacks', 'nv12_passes', 'vp_blits',
    'encode_submits', 'sessions', 'vram_mb', 'encoder_vram_mb', 'nv12_vram_mb', 'canvas_vram_mb',
    'cache_mb', 'filter_passes', 'app_log_age_s',
    'gpu_busy_ms_s', 'ui_ms_s', 'compose_gpu_ms_s', 'encode_gpu_ms_s', 'other_gpu_ms_s',
    'ts_pairs', 'ui_ts_pairs'
)

foreach ($run in $runs) {
    $rawFile = Join-Path $RawDir ("samples-" + $run.Id + ".csv")
    if (-not (Test-Path -LiteralPath $rawFile)) { continue }
    $rows = @(Import-Csv -LiteralPath $rawFile)
    $orderedSnaps = @($appSnapshots | Sort-Object { [datetime]::Parse($_.time, $inv) })
    foreach ($row in $rows) {
        $t = [datetime]::ParseExact($row.time, 'yyyy-MM-dd HH:mm:ss.fff', $inv)
        $phase = $null
        foreach ($p in $script:Phases) {
            if ($p.run -ne $run.Id) { continue }
            $s = Convert-Time $p.start
            $e = Convert-Time $p.end
            if ($t -ge $s -and $t -le $e) { $phase = $p; break }
        }
        if (-not $phase) { continue }
        $warm = ($t - (Convert-Time $phase.start)).TotalSeconds -lt 1.0
        $base = [ordered]@{
            timestamp = $row.time; run = $run.Id; phase_id = $phase.id; phase_name = $phase.name
            phase_time_s = [math]::Round(($t - (Convert-Time $phase.start)).TotalSeconds, 2)
            warmup_discarded = $warm
            gpu_util_pct = $row.gpu_util; gpu_mem_util_pct = $row.gpu_mem_util
            encoder_pct = $row.gpu_enc; decoder_pct = $row.gpu_dec
            gpu_mem_used_mb = $row.mem_used; gpu_mem_total_mb = $row.mem_total
            proc_vram_mb = $row.proc_vram_mb; smi_proc_vram_mb = $row.smi_proc_vram_mb
            app3d_pct = $row.app3d_max; app_all_max_pct = $row.app_all_max
            app_engines = $row.app_engines; app_engine_types = $row.app_engine_types
            engine_invalid = $row.app_invalid; engine_total = $row.app_total
            cpu_pct = $row.cpu_pct; working_set_mb = $row.ws_mb; threads = $row.threads
            handles = $row.handles; ffmpeg_count = $row.ffmpeg_count
        }
        $merged = Merge-AppFields ([pscustomobject]$base) $orderedSnaps
        $allSamples.Add($merged)
    }
}

$allSamples | Select-Object -Property $columns | Export-Csv -LiteralPath (Join-Path $OutDir 'gpu-stress.csv') -NoTypeInformation -Encoding UTF8

# ---------------------------------------------------------------- per-phase stats
$scenarioResults = [System.Collections.Generic.List[object]]::new()
foreach ($p in $script:Phases) {
    $phaseSamples = @($allSamples | Where-Object { $_.run -eq $p.run -and $_.phase_id -eq $p.id -and -not $_.warmup_discarded })
    $pipes = @($appSnapshots | Where-Object {
            $st = [datetime]::Parse($_.time, $inv)
            $st -ge (Convert-Time $p.start) -and $st -le (Convert-Time $p.end) -and
            $st -ge ((Convert-Time $p.start).AddSeconds(1)) -and $null -ne $_.compose_passes
        })
    $status = $p.status
    $reason = $p.status_reason
    if ($phaseSamples.Count -lt [Math]::Max(5, [int]($p.planned_seconds / 6)) -and $status -eq 'PASS') {
        $status = 'UNMEASURED'; $reason = "only $($phaseSamples.Count) samples in the phase"
    }
    if ($status -eq 'PASS' -and $phaseSamples.Count -eq 0) { $status = 'UNMEASURED'; $reason = 'no samples in the phase' }

    $numeric = [ordered]@{}
    foreach ($k in @('gpu_util_pct', 'gpu_mem_util_pct', 'encoder_pct', 'decoder_pct', 'gpu_mem_used_mb',
            'proc_vram_mb', 'app3d_pct', 'app_all_max_pct', 'cpu_pct', 'working_set_mb', 'threads',
            'ui_redraws_per_s', 'frame_ms', 'fps', 'work_p95_ms', 'compose_passes', 'readbacks',
            'bgra_readbacks', 'nv12_passes', 'vp_blits', 'encode_submits', 'sessions', 'vram_mb',
            'encoder_vram_mb', 'nv12_vram_mb', 'canvas_vram_mb', 'cache_mb', 'filter_passes')) {
        $numeric[$k] = Get-Stats @($phaseSamples | ForEach-Object { $_.$k })
    }
    # Pipe counters come from the 5 s log lines, so they get their own count.
    $pipeFields = [ordered]@{}
    foreach ($k in @('fps', 'work_avg', 'work_p95', 'work_max', 'gpu_wait', 'missed', 'frame_ms', 'redraws',
            'compose_passes', 'readbacks', 'bgra_readbacks', 'nv12_passes', 'vp_blits', 'encode_submits',
            'sessions', 'vram_mb', 'encoder_vram_mb', 'nv12_vram_mb', 'canvas_vram_mb', 'cache_mb',
            'filter_passes', 'source_nv12', 'gpu_busy_ms_s', 'ui_ms_s', 'compose_gpu_ms_s',
            'encode_gpu_ms_s', 'other_gpu_ms_s', 'ts_pairs', 'ui_ts_pairs')) {
        $pipeFields[$k] = Get-Stats @($pipes | ForEach-Object { $_.$k })
    }
    $engineTypes = @{}
    foreach ($s in $phaseSamples) {
        foreach ($t in ([string]$s.app_engine_types -split ';')) {
            if ($t) { $engineTypes[$t] = 1 + $(if ($engineTypes.ContainsKey($t)) { $engineTypes[$t] } else { 0 }) }
        }
    }
    $required = @($script:Phases | Where-Object { $_.run -eq $p.run -and $_.id -eq $p.id } | Select-Object -First 1)
    $scenarioResults.Add([ordered]@{
            id = $p.id; run = $p.run; name = $p.name; note = $p.note
            status = $status; status_reason = $reason
            start = $p.start; end = $p.end; planned_seconds = $p.planned_seconds
            actual_seconds = $p.actual_seconds
            warmup_discarded_samples = @($allSamples | Where-Object { $_.run -eq $p.run -and $_.phase_id -eq $p.id -and $_.warmup_discarded }).Count
            samples = $phaseSamples.Count
            pipe_lines = $pipes.Count
            window = $p.window
            sweep = $p.sweep
            transitions = @($p.transitions)
            verification = $p.verification
            stream_receiver = $(if ($p.id -eq 8) { $script:StreamProof } else { $null })
            app_engine_types = [ordered]@{}
            app_engine_types_present = $engineTypes
            stats = $numeric
            pipe = $pipeFields
        })
}

# Soak slope + leak check (uses the raw samples and the last pipe line).
$soak = $null
$soakPhase = $scenarioResults | Where-Object { $_.id -eq 11 } | Select-Object -First 1
if ($soakPhase) {
    $s = @($allSamples | Where-Object { $_.phase_id -eq 11 -and -not $_.warmup_discarded })
    if ($s.Count -ge 3) {
        $t0 = [datetime]::Parse($s[0].timestamp, $inv)
        $wsPts = @(); $vramPts = @()
        foreach ($x in $s) {
            $m = ([datetime]::Parse($x.timestamp, $inv) - $t0).TotalMinutes
            if ($x.working_set_mb) { $wsPts += , @($m, [double]$x.working_set_mb) }
            if ($x.proc_vram_mb) { $vramPts += , @($m, [double]$x.proc_vram_mb) }
        }
        $lastPipe = $appSnapshots | Where-Object { [datetime]::Parse($_.time, $inv) -le (Convert-Time $soakPhase.end) -and $null -ne $_.sessions } | Select-Object -Last 1
        $ffAfter = @(Get-Process -Name 'ffmpeg' -ErrorAction SilentlyContinue)
        $soak = [ordered]@{
            minutes = [math]::Round((([datetime]::Parse($s[-1].timestamp, $inv) - $t0).TotalMinutes), 2)
            samples = $s.Count
            working_set_start_mb = [double]$s[0].working_set_mb
            working_set_end_mb = [double]$s[-1].working_set_mb
            working_set_slope_mb_per_min = Get-Slope $wsPts
            proc_vram_start_mb = if ($s[0].proc_vram_mb) { [double]$s[0].proc_vram_mb } else { $null }
            proc_vram_end_mb = if ($s[-1].proc_vram_mb) { [double]$s[-1].proc_vram_mb } else { $null }
            proc_vram_slope_mb_per_min = Get-Slope $vramPts
            sessions_last = if ($lastPipe) { $lastPipe.sessions } else { $null }
            sessions_line_time = if ($lastPipe) { $lastPipe.time } else { $null }
            ffmpeg_after_stop = $ffAfter.Count
            ffmpeg_children_left_by_app = $script:OrphanedFfmpeg
            replay_saved = $script:ReplaySave
        }
    }
}

# ---------------------------------------------------------------- JSON + markdown
$meta = [ordered]@{
    started = $Stamp
    finished = (Get-Date -Format 'yyyy-MM-dd HH:mm:ss')
    host = $env:COMPUTERNAME
    gpu = (@(& (Get-NvidiaSmiPath) --query-gpu=name,driver_version,memory.total --format=csv,noheader) -join ' | ')
    exe = $ExePath
    exe_sha256 = $exeHash
    exe_size = $exeInfo.Length
    exe_built = $exeInfo.LastWriteTime.ToString('o')
    repo_head = (& git -C $RepoRoot rev-parse --short HEAD 2>$null)
    base_profile = (Join-Path $BaseConfigDir 'profiles\Default.json')
    window_state = [ordered]@{
        path = $appRon
        existed = $appRonExisted
        restored = ($appRonExisted -and (Test-Path -LiteralPath $appRonBackup))
        forced_normal = '1440x880 outer for scenarios 1-9; SW_MAXIMIZE for 10/11'
    }
    remote_port = $RemotePort
    seconds = $Seconds
    soak_minutes = $SoakMinutes
    preview_max_fps = $PreviewFps
    scenarios_requested = @($scenariosWanted)
    instruments = @(
        'whole-GPU nvidia-smi utilization.gpu/memory/encoder/decoder + memory.used/total',
        'per-process GPU Engine counters (tools/lib/gpu.ps1, validated, discarded count kept)',
        'GPU Process Memory Dedicated Usage (per-process VRAM; nvidia-smi compute-apps is [N/A] for D3D apps)',
        'app perf/pipe line (FERROUS_PERF_LOG=1, FERROUS_GPU_STATS=1)',
        'app UI redraws line every 5 s',
        'Get-Process CPU (machine %) and working set'
    )
    notes = @(
        'Phases are driven with global hotkeys (F9/F10/F11/Ctrl+Alt+Shift+F12) and obs-websocket scene changes.',
        'The first second of every phase is discarded.',
        'app3d_pct is the busiest 3D GPU Engine instance for the app pid (scheduling counter, not card-wide).',
        'encoder/decoder are whole-GPU nvidia-smi engine utilisation; session count and engine-type presence attribute them to the app.'
    )
}
$doc = [ordered]@{
    meta = $meta
    config_changes = @($runResults | Where-Object { $_.config_changes } | ForEach-Object { $_.config_changes })
    runs = @($runResults)
    scenarios = @($scenarioResults)
    soak = $soak
    artifacts = [ordered]@{
        csv = (Join-Path $OutDir 'gpu-stress.csv')
        json = (Join-Path $OutDir 'gpu-stress.json')
        markdown = (Join-Path $OutDir 'gpu-stress.md')
        raw_samples = @(Get-ChildItem -LiteralPath $RawDir -Filter 'samples-*.csv' | ForEach-Object { $_.FullName })
        app_logs = @(Get-ChildItem -LiteralPath $RawDir -Filter 'app-*.log' | ForEach-Object { $_.FullName })
        run_log = $RunLog
    }
}
$doc | ConvertTo-Json -Depth 14 | Set-Content -LiteralPath (Join-Path $OutDir 'gpu-stress.json') -Encoding UTF8

function FmtStat($stat, [string]$f = 'F2') {
    if (-not $stat) { return 'UNMEASURED' }
    return ("{0} / {1} / {2}" -f ([double]$stat.mean).ToString($f, $inv), ([double]$stat.max).ToString($f, $inv), ([double]$stat.p95).ToString($f, $inv))
}
function FmtMean($stat, [string]$f = 'F1') {
    if (-not $stat) { return 'UNMEASURED' }
    return ([double]$stat.mean).ToString($f, $inv)
}
$md = [System.Collections.Generic.List[string]]::new()
$md.Add('# GPU stress — raw per-scenario report')
$md.Add('')
$md.Add(('Generated {0} on {1}; exe `{2}` ({3} bytes, SHA-256 `{4}`, built {5}); HEAD `{6}`.' -f
        $meta.finished, $meta.host, $meta.exe, $meta.exe_size, $meta.exe_sha256, $meta.exe_built, $meta.repo_head))
$md.Add('')
$md.Add('Each row is mean / max / p95 over the 1 s samples of that phase, first second discarded. `pipe` columns use the 5 s log lines inside the phase (count in the samples column).')
$md.Add('')
foreach ($r in $scenarioResults) {
    $md.Add(("## Scenario {0} — {1} (`{2}`)" -f $r.id, $r.name, $r.status))
    if ($r.status_reason) { $md.Add(''); $md.Add("**$($r.status_reason)**") }
    $md.Add('')
    $md.Add(($r.note))
    $md.Add('')
    $md.Add(('Samples: {0} (+{1} warm-up discarded), pipe lines: {2}, window: {3}x{4}, foreground: {5}, maximised: {6}.' -f
            $r.samples, $r.warmup_discarded_samples, $r.pipe_lines,
            $(if ($r.window) { $r.window.width } else { '?' }), $(if ($r.window) { $r.window.height } else { '?' }),
            $(if ($r.window) { $r.window.foreground } else { '?' }), $(if ($r.window) { $r.window.maximised } else { '?' })))
    if ($r.sweep) { $md.Add(('Pointer sweep: {0:N0} moves in {1:N1} s = {2:N0} Hz.' -f $r.sweep.moves, $r.sweep.seconds, $r.sweep.rate_hz)) }
    if ($r.transitions.Count -gt 0) { $md.Add(('Transitions: {0} ({1} ok).' -f $r.transitions.Count, @($r.transitions | Where-Object { $_.result -eq 'ok' }).Count)) }
    $md.Add('')
    $md.Add('| metric | mean / max / p95 | source |')
    $md.Add('|---|---|---|')
    $rows = @(
        [pscustomobject]@{ m = '3D (app, busiest engine %)'; v = (FmtStat $r.stats.app3d_pct); s = 'GPU Engine Max3D' }
        [pscustomobject]@{ m = '3D (all engines, app %)'; v = (FmtStat $r.stats.app_all_max_pct); s = 'GPU Engine Max' }
        [pscustomobject]@{ m = 'Card GPU %'; v = (FmtStat $r.stats.gpu_util_pct 'F0'); s = 'nvidia-smi utilization.gpu' }
        [pscustomobject]@{ m = 'Encoder %'; v = (FmtStat $r.stats.encoder_pct 'F0'); s = 'nvidia-smi utilization.encoder' }
        [pscustomobject]@{ m = 'Decoder %'; v = (FmtStat $r.stats.decoder_pct 'F0'); s = 'nvidia-smi utilization.decoder' }
        [pscustomobject]@{ m = 'GPU memory used MB'; v = (FmtStat $r.stats.gpu_mem_used_mb 'F0'); s = 'nvidia-smi memory.used' }
        [pscustomobject]@{ m = 'Process VRAM MB'; v = (FmtStat $r.stats.proc_vram_mb 'F1'); s = 'GPU Process Memory dedicated' }
        [pscustomobject]@{ m = 'App VRAM (pipe) MB'; v = (FmtStat $r.pipe.vram_mb 'F1'); s = 'pipe/frame vram' }
        [pscustomobject]@{ m = '  encoder / nv12 / canvas MB (mean)'; v = ("{0} / {1} / {2}" -f (FmtMean $r.pipe.encoder_vram_mb 'F0'), (FmtMean $r.pipe.nv12_vram_mb 'F0'), (FmtMean $r.pipe.canvas_vram_mb 'F0')); s = 'pipe/frame split' }
        [pscustomobject]@{ m = 'CPU (machine %)'; v = (FmtStat $r.stats.cpu_pct 'F1'); s = 'Get-Process delta' }
        [pscustomobject]@{ m = 'Working set MB'; v = (FmtStat $r.stats.working_set_mb 'F0'); s = 'Get-Process' }
        [pscustomobject]@{ m = 'Engine fps'; v = (FmtStat $r.pipe.fps 'F1'); s = 'app perf line' }
        [pscustomobject]@{ m = 'App GPU busy ms/s'; v = (FmtStat $r.pipe.gpu_busy_ms_s); s = 'app perf gpu busy (timestamp deltas)' }
        [pscustomobject]@{ m = '  ui / compose / encode / other ms/s'; v = ("{0} / {1} / {2} / {3}" -f (FmtMean $r.pipe.ui_ms_s), (FmtMean $r.pipe.compose_gpu_ms_s), (FmtMean $r.pipe.encode_gpu_ms_s), (FmtMean $r.pipe.other_gpu_ms_s)); s = 'app perf gpu busy split' }
        [pscustomobject]@{ m = 'Timestamp pairs (ui)'; v = ("{0} ({1})" -f (FmtStat $r.pipe.ts_pairs), (FmtStat $r.pipe.ui_ts_pairs)); s = 'app perf ts pairs' }
        [pscustomobject]@{ m = 'Frame ms (UI gap)'; v = (FmtStat ($r.pipe.frame_ms ?? $r.stats.frame_ms) 'F1'); s = 'UI redraws line' }
        [pscustomobject]@{ m = 'UI redraws/s'; v = (FmtStat $r.stats.ui_redraws_per_s 'F1'); s = 'UI redraws line' }
        [pscustomobject]@{ m = 'Compose passes/frame'; v = (FmtStat $r.pipe.compose_passes); s = 'pipe/frame' }
        [pscustomobject]@{ m = 'Read-backs/frame (bgra)'; v = ("{0} ({1})" -f (FmtStat $r.pipe.readbacks), (FmtStat $r.pipe.bgra_readbacks)); s = 'pipe/frame' }
        [pscustomobject]@{ m = 'NV12 passes/frame'; v = (FmtStat $r.pipe.nv12_passes); s = 'pipe/frame' }
        [pscustomobject]@{ m = 'VP blits/frame'; v = (FmtStat $r.pipe.vp_blits); s = 'pipe/frame' }
        [pscustomobject]@{ m = 'Encode submits/frame'; v = (FmtStat $r.pipe.encode_submits); s = 'pipe/frame' }
        [pscustomobject]@{ m = 'Sessions'; v = (FmtStat $r.stats.sessions 'F0'); s = 'pipe/frame' }
    )
    foreach ($row in $rows) { $md.Add(("| {0} | {1} | {2} |" -f $row.m, $row.v, $row.s)) }
    $md.Add('')
    $types = ($r.app_engine_types_present.Keys | ForEach-Object { "$_ ($($r.app_engine_types_present[$_]))" }) -join ', '
    $md.Add(("App GPU engine instances seen: {0}." -f $(if ($types) { $types } else { 'none' })))
    if ($r.verification.Count -gt 0) {
        $v = @($r.verification.Keys | ForEach-Object { "$_=$($r.verification[$_])" }) -join '; '
        $md.Add(("Verification: {0}." -f $v))
    }
    $md.Add('')
}
if ($soak) {
    $md.Add('## Soak check')
    $md.Add('')
    $md.Add(('{0:N1} min, {1} samples. Working set {2:N0} → {3:N0} MB ({4} MB/min). Process VRAM {5} → {6} MB ({7} MB/min). Encoder sessions at the end: {8}. ffmpeg.exe after stop: {9}.' -f
            $soak.minutes, $soak.samples, $soak.working_set_start_mb, $soak.working_set_end_mb,
            $(if ($null -ne $soak.working_set_slope_mb_per_min) { $soak.working_set_slope_mb_per_min } else { 'UNMEASURED' }),
            $(if ($null -ne $soak.proc_vram_start_mb) { $soak.proc_vram_start_mb } else { 'UNMEASURED' }),
            $(if ($null -ne $soak.proc_vram_end_mb) { $soak.proc_vram_end_mb } else { 'UNMEASURED' }),
            $(if ($null -ne $soak.proc_vram_slope_mb_per_min) { $soak.proc_vram_slope_mb_per_min } else { 'UNMEASURED' }),
            $(if ($null -ne $soak.sessions_last) { $soak.sessions_last } else { 'UNMEASURED' }), $soak.ffmpeg_after_stop))
    $md.Add('')
}
$md.Add('## Raw files')
$md.Add('')
$md.Add(('- `{0}`' -f $doc.artifacts.csv))
$md.Add(('- `{0}`' -f $doc.artifacts.json))
$md.Add(('- `{0}`' -f $doc.artifacts.run_log))
foreach ($f in $doc.artifacts.raw_samples) { $md.Add(('- `{0}`' -f $f)) }
foreach ($f in $doc.artifacts.app_logs) { $md.Add(('- `{0}`' -f $f)) }
Set-Content -LiteralPath (Join-Path $OutDir 'gpu-stress.md') -Value $md -Encoding UTF8

Write-Log "wrote $OutDir\gpu-stress.csv / gpu-stress.json / gpu-stress.md" 'Green'
if ($appRonExisted -and (Test-Path -LiteralPath $appRonBackup)) {
    Copy-Item -LiteralPath $appRonBackup -Destination $appRon -Force
    Remove-Item -LiteralPath $appRonBackup -Force
}
[void][FerrousStressNative]::timeEndPeriod(1)
$summary = @($scenarioResults | ForEach-Object { "  {0,2} {1,-10} {2}" -f $_.id, $_.status, $_.name })
Write-Host ''
Write-Host ($summary -join [Environment]::NewLine)
