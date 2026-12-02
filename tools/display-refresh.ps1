# Ferrous display-refresh probe.
#
# Reads and, when explicitly asked, changes the refresh rate of one display at
# its current resolution. It exists so the Display Capture GPU cost can be A/B
# tested at 60/120/240 Hz while tools/gpu-watch.ps1 samples the same scene.
#
# Safety:
# - The primary display is used unless -DisplayIndex N is passed on purpose.
# - The change is session-only (ChangeDisplaySettings with no CDS_UPDATEREGISTRY
#   flag). Nothing is written to the registry and no driver/INF is touched.
# - The original mode is snapshotted to %TEMP% and restored in a finally block,
#   so Ctrl+C and terminating errors still restore it.
# - If the process is force-killed, run -Restore to reapply the snapshot.
# - -List is read-only and never changes anything.
#
# Usage:
#   pwsh -File tools/display-refresh.ps1 -List
#   pwsh -File tools/display-refresh.ps1 -Refresh 60 -Hold 60
#   pwsh -File tools/display-refresh.ps1 -Refresh 120          # hold until Enter
#   pwsh -File tools/display-refresh.ps1 -Restore              # after a crash
#   pwsh -File tools/display-refresh.ps1 -Refresh 60 -Hold 30 -DisplayIndex 1
#
# Exit codes:
#   0  success (including -List and a verified restore)
#   1  usage or unexpected error
#   2  requested refresh is not available at the current resolution
#   3  the driver rejected the mode (ChangeDisplaySettings test/apply failed)
#   4  the mode did not verify, or the restore failed
#   5  -Restore was requested but there is no usable snapshot
#   6  an old snapshot exists; run -Restore first (or pass -Force to overwrite)
#
# 240 Hz panels often enumerate as 239 Hz (or 240), so a match within 2 Hz is
# accepted and the actual applied rate is printed.

#Requires -Version 5.1

[CmdletBinding(DefaultParameterSetName = 'List')]
param(
    [Parameter(ParameterSetName = 'Refresh', Mandatory = $true)]
    [ValidateRange(1, 1000)]
    [int]$Refresh,

    # Seconds to hold the requested mode. 0 (default) waits for Enter.
    [Parameter(ParameterSetName = 'Refresh')]
    [ValidateRange(0, 86400)]
    [int]$Hold = 0,

    # Overwrite a leftover snapshot from a crashed run.
    [Parameter(ParameterSetName = 'Refresh')]
    [switch]$Force,

    [Parameter(ParameterSetName = 'Restore', Mandatory = $true)]
    [switch]$Restore,

    [Parameter(ParameterSetName = 'List')]
    [switch]$List,

    # -1 = primary (default). 0..63 = explicit EnumDisplayDevices index.
    [ValidateRange(-1, 63)]
    [int]$DisplayIndex = -1
)

$ErrorActionPreference = 'Stop'

$script:ToleranceHz = 2
$script:StatePath = Join-Path $env:TEMP 'ferrous-display-refresh-state.json'
$script:RestoreFailed = $false

$nativeSource = @'
using System;
using System.Runtime.InteropServices;

namespace FerrousDisplay
{
    public static class Native
    {
        public const int ENUM_CURRENT_SETTINGS = -1;
        public const int ENUM_REGISTRY_SETTINGS = -2;

        public const int CDS_TEST = 0x02;

        public const int DM_PELSWIDTH = 0x00080000;
        public const int DM_PELSHEIGHT = 0x00100000;
        public const int DM_BITSPERPEL = 0x00040000;
        public const int DM_DISPLAYFREQUENCY = 0x00400000;

        public const int DISPLAY_DEVICE_ATTACHED_TO_DESKTOP = 0x1;
        public const int DISPLAY_DEVICE_PRIMARY_DEVICE = 0x4;

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Auto)]
        public struct DEVMODE
        {
            private const int CCHDEVICENAME = 32;
            private const int CCHFORMNAME = 32;

            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = CCHDEVICENAME)]
            public string dmDeviceName;
            public short dmSpecVersion;
            public short dmDriverVersion;
            public short dmSize;
            public short dmDriverExtra;
            public int dmFields;
            public int dmPositionX;
            public int dmPositionY;
            public int dmDisplayOrientation;
            public int dmDisplayFixedOutput;
            public short dmColor;
            public short dmDuplex;
            public short dmYResolution;
            public short dmTTOption;
            public short dmCollate;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = CCHFORMNAME)]
            public string dmFormName;
            public short dmLogPixels;
            public int dmBitsPerPel;
            public int dmPelsWidth;
            public int dmPelsHeight;
            public int dmDisplayFlags;
            public int dmDisplayFrequency;
            public int dmICMMethod;
            public int dmICMIntent;
            public int dmMediaType;
            public int dmDitherType;
            public int dmReserved1;
            public int dmReserved2;
            public int dmPanningWidth;
            public int dmPanningHeight;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Auto)]
        public struct DISPLAY_DEVICE
        {
            public int cb;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)]
            public string DeviceName;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
            public string DeviceString;
            public int StateFlags;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
            public string DeviceID;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)]
            public string DeviceKey;
        }

        [DllImport("user32.dll", EntryPoint = "EnumDisplayDevicesW", CharSet = CharSet.Unicode)]
        public static extern bool EnumDisplayDevices(
            IntPtr lpDevice, uint iDevNum, ref DISPLAY_DEVICE lpDisplayDevice, uint dwFlags);

        [DllImport("user32.dll", CharSet = CharSet.Auto)]
        public static extern bool EnumDisplaySettings(
            string lpszDeviceName, int iModeNum, ref DEVMODE lpDevMode);

        [DllImport("user32.dll", CharSet = CharSet.Auto)]
        public static extern int ChangeDisplaySettings(ref DEVMODE lpDevMode, int dwFlags);

        [DllImport("user32.dll", CharSet = CharSet.Auto)]
        public static extern int ChangeDisplaySettingsEx(
            string lpszDeviceName, ref DEVMODE lpDevMode, IntPtr hwnd, int dwFlags, IntPtr lParam);

        public static int DevModeSize()
        {
            return Marshal.SizeOf(typeof(DEVMODE));
        }

        public static int DisplayDeviceSize()
        {
            return Marshal.SizeOf(typeof(DISPLAY_DEVICE));
        }
    }
}
'@

if (-not ('FerrousDisplay.Native' -as [type])) {
    Add-Type -TypeDefinition $nativeSource -Language CSharp -ErrorAction Stop
}

function New-DevMode {
    $dm = New-Object FerrousDisplay.Native+DEVMODE
    $dm.dmSize = [int16][FerrousDisplay.Native]::DevModeSize()
    return $dm
}

function Get-DisplayList {
    $list = New-Object System.Collections.Generic.List[object]
    for ($i = 0; $i -lt 64; $i++) {
        $dd = New-Object FerrousDisplay.Native+DISPLAY_DEVICE
        $dd.cb = [FerrousDisplay.Native]::DisplayDeviceSize()
        if (-not [FerrousDisplay.Native]::EnumDisplayDevices([IntPtr]::Zero, [uint32]$i, [ref]$dd, 0)) {
            break
        }
        $list.Add([pscustomobject]@{
            Index       = $i
            Name        = $dd.DeviceName
            Description = $dd.DeviceString
            Primary     = (($dd.StateFlags -band [FerrousDisplay.Native]::DISPLAY_DEVICE_PRIMARY_DEVICE) -ne 0)
            Attached    = (($dd.StateFlags -band [FerrousDisplay.Native]::DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) -ne 0)
        })
    }
    return $list.ToArray()
}

function Get-CurrentMode([string]$device) {
    $dm = New-DevMode
    if (-not [FerrousDisplay.Native]::EnumDisplaySettings(
            $device, [FerrousDisplay.Native]::ENUM_CURRENT_SETTINGS, [ref]$dm)) {
        return $null
    }
    return $dm
}

function Get-DisplayModes([string]$device) {
    $modes = New-Object System.Collections.Generic.List[object]
    $seen = @{}
    for ($i = 0; $i -lt 4096; $i++) {
        $dm = New-DevMode
        if (-not [FerrousDisplay.Native]::EnumDisplaySettings($device, $i, [ref]$dm)) {
            break
        }
        if ($dm.dmPelsWidth -le 0 -or $dm.dmPelsHeight -le 0) { continue }
        $key = '{0}x{1}x{2}@{3}' -f $dm.dmPelsWidth, $dm.dmPelsHeight, $dm.dmBitsPerPel, $dm.dmDisplayFrequency
        if ($seen.ContainsKey($key)) { continue }
        $seen[$key] = $true
        $modes.Add($dm)
    }
    return $modes.ToArray()
}

function Format-Mode($mode) {
    return ('{0}x{1} @ {2} Hz, {3} bpp' -f $mode.dmPelsWidth, $mode.dmPelsHeight,
        $mode.dmDisplayFrequency, $mode.dmBitsPerPel)
}

function Find-Mode([object[]]$modes, [int]$width, [int]$height, [int]$bits, [int]$refresh) {
    $atResolution = @($modes | Where-Object {
        $_.dmPelsWidth -eq $width -and $_.dmPelsHeight -eq $height
    })
    if ($atResolution.Count -eq 0) { return $null }

    $sameDepth = @($atResolution | Where-Object { $_.dmBitsPerPel -eq $bits })
    $pool = if ($sameDepth.Count -gt 0) { $sameDepth } else { $atResolution }

    $candidates = @($pool | Where-Object {
        [Math]::Abs([int]$_.dmDisplayFrequency - $refresh) -le $script:ToleranceHz
    })
    if ($candidates.Count -eq 0) { return $null }

    return ($candidates | Sort-Object {
        [Math]::Abs([int]$_.dmDisplayFrequency - $refresh)
    } | Select-Object -First 1)
}

function Get-RefreshRates([object[]]$modes, [int]$width, [int]$height, [int]$bits) {
    $atResolution = @($modes | Where-Object {
        $_.dmPelsWidth -eq $width -and $_.dmPelsHeight -eq $height -and $_.dmBitsPerPel -eq $bits
    })
    return @($atResolution | ForEach-Object { [int]$_.dmDisplayFrequency } |
        Sort-Object -Unique)
}

function Invoke-Change($display, $mode, [int]$flags) {
    $dm = $mode
    $dm.dmFields = [FerrousDisplay.Native]::DM_PELSWIDTH -bor
                   [FerrousDisplay.Native]::DM_PELSHEIGHT -bor
                   [FerrousDisplay.Native]::DM_BITSPERPEL -bor
                   [FerrousDisplay.Native]::DM_DISPLAYFREQUENCY

    if ($display.Primary) {
        return [FerrousDisplay.Native]::ChangeDisplaySettings([ref]$dm, $flags)
    }

    # Explicit non-primary request: target that device, never the primary.
    return [FerrousDisplay.Native]::ChangeDisplaySettingsEx(
        $display.Name, [ref]$dm, [IntPtr]::Zero, $flags, [IntPtr]::Zero)
}

function Test-CurrentMode([string]$device, [int]$width, [int]$height, [int]$refresh) {
    $now = Get-CurrentMode $device
    if (-not $now) { return $false }
    if ($now.dmPelsWidth -ne $width -or $now.dmPelsHeight -ne $height) { return $false }
    return ([Math]::Abs([int]$now.dmDisplayFrequency - $refresh) -le $script:ToleranceHz)
}

function Restore-Original($display, [int]$width, [int]$height, [int]$bits, [int]$refresh) {
    $modes = @(Get-DisplayModes $display.Name)
    $mode = Find-Mode $modes $width $height $bits $refresh
    if (-not $mode) {
        # The original mode disappeared (for example the user changed
        # resolution after a crash); build it from the snapshot values.
        $mode = New-DevMode
        $mode.dmPelsWidth = $width
        $mode.dmPelsHeight = $height
        $mode.dmBitsPerPel = $bits
        $mode.dmDisplayFrequency = $refresh
    }

    $rc = Invoke-Change $display $mode 0
    $ok = $false
    for ($attempt = 0; $attempt -lt 4 -and -not $ok; $attempt++) {
        if ($attempt -gt 0) { Start-Sleep -Milliseconds 300 }
        $ok = Test-CurrentMode $display.Name $width $height $refresh
    }
    return [pscustomobject]@{ Code = $rc; Ok = $ok }
}

function Write-Snapshot($display, $mode) {
    $snapshot = [pscustomobject]@{
        DeviceName = $display.Name
        Display    = $display.Description
        Width      = [int]$mode.dmPelsWidth
        Height     = [int]$mode.dmPelsHeight
        BitsPerPel = [int]$mode.dmBitsPerPel
        Frequency  = [int]$mode.dmDisplayFrequency
        CapturedAt = (Get-Date).ToString('o')
    }
    $snapshot | ConvertTo-Json | Set-Content -Path $script:StatePath -Encoding UTF8
    return $snapshot
}

# ---------------------------------------------------------------------------
# Discover the display and its current mode.
# ---------------------------------------------------------------------------

$displays = @(Get-DisplayList)
if ($displays.Count -eq 0) {
    Write-Host 'No displays reported by EnumDisplayDevices.'
    exit 1
}

if ($DisplayIndex -ge 0) {
    $display = $displays | Where-Object { $_.Index -eq $DisplayIndex } | Select-Object -First 1
    if (-not $display) {
        Write-Host ("Display index {0} was not found (0..{1})." -f $DisplayIndex, ($displays.Count - 1))
        exit 1
    }
    if (-not $display.Primary) {
        Write-Warning ("Display index {0} is not the primary display; changing it because -DisplayIndex was explicit." -f $DisplayIndex)
    }
} else {
    $display = $displays | Where-Object { $_.Primary } | Select-Object -First 1
    if (-not $display) {
        $display = $displays | Where-Object { $_.Attached } | Select-Object -First 1
    }
    if (-not $display) {
        $display = $displays[0]
    }
}

$current = Get-CurrentMode $display.Name
if (-not $current) {
    Write-Host ("Could not read the current mode of {0} ({1})." -f $display.Name, $display.Description)
    exit 1
}

$modes = @(Get-DisplayModes $display.Name)
$primaryTag = if ($display.Primary) { 'primary' } else { 'non-primary' }

Write-Host ("Display {0}: {1} - {2} ({3})" -f $display.Index, $display.Name, $display.Description, $primaryTag)
Write-Host ("Current: {0}" -f (Format-Mode $current))

# ---------------------------------------------------------------------------
# -List / no arguments: read-only.
# ---------------------------------------------------------------------------

if ($PSCmdlet.ParameterSetName -eq 'List') {
    $rates = Get-RefreshRates $modes $current.dmPelsWidth $current.dmPelsHeight $current.dmBitsPerPel
    Write-Host ("Refresh rates at {0}x{1} ({2} bpp): {3}" -f
        $current.dmPelsWidth, $current.dmPelsHeight, $current.dmBitsPerPel,
        (($rates | ForEach-Object { "$_ Hz" }) -join ', '))

    Write-Host ("Available modes ({0} distinct):" -f $modes.Count)
    $modes | Sort-Object dmPelsWidth, dmPelsHeight, dmBitsPerPel, dmDisplayFrequency |
        ForEach-Object {
            Write-Host ("  {0,5} x {1,-5} {2,2} bpp  {3,4} Hz" -f
                $_.dmPelsWidth, $_.dmPelsHeight, $_.dmBitsPerPel, $_.dmDisplayFrequency)
        }

    if (Test-Path $script:StatePath) {
        Write-Host ("Saved snapshot: {0} (use -Restore to reapply it)" -f $script:StatePath)
    }
    exit 0
}

# ---------------------------------------------------------------------------
# -Restore: reapply the snapshot left behind by an interrupted run.
# ---------------------------------------------------------------------------

if ($PSCmdlet.ParameterSetName -eq 'Restore') {
    if (-not (Test-Path $script:StatePath)) {
        Write-Host ("No snapshot at {0}; nothing to restore." -f $script:StatePath)
        Write-Host ("Current mode is still: {0}" -f (Format-Mode $current))
        exit 5
    }

    $snapshot = Get-Content -Path $script:StatePath -Raw | ConvertFrom-Json
    $savedDisplay = $displays | Where-Object { $_.Name -eq $snapshot.DeviceName } | Select-Object -First 1
    if (-not $savedDisplay) {
        Write-Host ("Snapshot is for {0}, which is not present now." -f $snapshot.DeviceName)
        exit 5
    }

    Write-Host ("Snapshot: {0}x{1} @ {2} Hz, {3} bpp (captured {4})" -f
        $snapshot.Width, $snapshot.Height, $snapshot.Frequency, $snapshot.BitsPerPel, $snapshot.CapturedAt)
    Write-Host ("Restoring: {0}" -f (Format-Mode ([pscustomobject]@{
        dmPelsWidth = $snapshot.Width; dmPelsHeight = $snapshot.Height
        dmBitsPerPel = $snapshot.BitsPerPel; dmDisplayFrequency = $snapshot.Frequency
    })))

    $result = Restore-Original $savedDisplay ([int]$snapshot.Width) ([int]$snapshot.Height) `
        ([int]$snapshot.BitsPerPel) ([int]$snapshot.Frequency)

    if ($result.Ok) {
        Remove-Item -Path $script:StatePath -Force -ErrorAction SilentlyContinue
        Write-Host ("Restored and verified: {0}" -f (Format-Mode (Get-CurrentMode $savedDisplay.Name)))
        exit 0
    }

    Write-Host ("Restore failed (ChangeDisplaySettings code {0}); snapshot kept at {1}." -f
        $result.Code, $script:StatePath)
    exit 4
}

# ---------------------------------------------------------------------------
# -Refresh: snapshot, change, verify, hold, always restore.
# ---------------------------------------------------------------------------

if ((Test-Path $script:StatePath) -and -not $Force) {
    Write-Host ("A snapshot from an earlier run exists: {0}" -f $script:StatePath)
    Write-Host 'Run -Restore to put the original mode back, or pass -Force to overwrite it.'
    exit 6
}

$target = Find-Mode $modes $current.dmPelsWidth $current.dmPelsHeight $current.dmBitsPerPel $Refresh
if (-not $target) {
    $rates = Get-RefreshRates $modes $current.dmPelsWidth $current.dmPelsHeight $current.dmBitsPerPel
    Write-Host ("Requested {0} Hz is not available at {1}x{2} ({3} bpp)." -f
        $Refresh, $current.dmPelsWidth, $current.dmPelsHeight, $current.dmBitsPerPel)
    Write-Host ("Available: {0}" -f (($rates | ForEach-Object { "$_ Hz" }) -join ', '))
    exit 2
}

if ([Math]::Abs([int]$current.dmDisplayFrequency - [int]$target.dmDisplayFrequency) -le $script:ToleranceHz) {
    Write-Host ("Already at {0}; nothing to change." -f (Format-Mode $current))
    exit 0
}

Write-Host ("Target : {0}" -f (Format-Mode $target))

$testCode = Invoke-Change $display $target ([FerrousDisplay.Native]::CDS_TEST)
if ($testCode -ne 0) {
    $rates = Get-RefreshRates $modes $current.dmPelsWidth $current.dmPelsHeight $current.dmBitsPerPel
    Write-Host ("The driver rejected that mode (ChangeDisplaySettings TEST code {0})." -f $testCode)
    Write-Host ("Available: {0}" -f (($rates | ForEach-Object { "$_ Hz" }) -join ', '))
    exit 3
}

$original = Write-Snapshot $display $current
Write-Host ("Saved original mode to {0}" -f $script:StatePath)

$snapshotWritten = $true
try {
    $rc = Invoke-Change $display $target 0
    if ($rc -ne 0) {
        Write-Host ("ChangeDisplaySettings failed (code {0})." -f $rc)
        exit 3
    }

    $verified = $false
    for ($attempt = 0; $attempt -lt 5 -and -not $verified; $attempt++) {
        if ($attempt -gt 0) { Start-Sleep -Milliseconds 200 }
        $verified = Test-CurrentMode $display.Name $target.dmPelsWidth $target.dmPelsHeight $target.dmDisplayFrequency
    }
    if (-not $verified) {
        Write-Host 'Verification failed: the display did not report the requested mode.'
        exit 4
    }

    Write-Host ("Verified: {0}" -f (Format-Mode (Get-CurrentMode $display.Name)))

    if ($Hold -gt 0) {
        Write-Host ("Holding {0} Hz for {1} s (Ctrl+C restores early)..." -f
            $target.dmDisplayFrequency, $Hold)
        Start-Sleep -Seconds $Hold
    } elseif ([Console]::IsInputRedirected -or -not [Environment]::UserInteractive) {
        Write-Host 'Input is not interactive; restoring immediately.'
    } else {
        Read-Host ("Holding {0} Hz. Press Enter to restore" -f $target.dmDisplayFrequency) | Out-Null
    }
}
finally {
    if ($snapshotWritten) {
        Write-Host ("Restoring original mode: {0}" -f
            ("{0}x{1} @ {2} Hz, {3} bpp" -f $original.Width, $original.Height,
                $original.Frequency, $original.BitsPerPel))
        $restore = Restore-Original $display $original.Width $original.Height `
            $original.BitsPerPel $original.Frequency

        if ($restore.Ok) {
            Remove-Item -Path $script:StatePath -Force -ErrorAction SilentlyContinue
            Write-Host ("Restored and verified: {0}" -f (Format-Mode (Get-CurrentMode $display.Name)))
        } else {
            $script:RestoreFailed = $true
            Write-Host ("RESTORE FAILED (ChangeDisplaySettings code {0})." -f $restore.Code)
            Write-Host ("The snapshot was kept at {0}; run -Restore." -f $script:StatePath)
        }
    }
}

if ($script:RestoreFailed) { exit 4 }
exit 0
