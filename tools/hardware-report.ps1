#requires -Version 7.0
<#
.SYNOPSIS
    One read-only command that captures the machine facts a hardware validation day needs.

.DESCRIPTION
    Writes a single Markdown + JSON report for a beta hardware validation session: the
    Windows build, CPU/RAM/board, every GPU adapter (and which one the app renders on),
    per-display mode/DPI/HDR, the encoders this PC would offer, the default audio
    endpoints, the packaged executable and staged DLL hashes, the log file, and the
    FERROUS_* evidence flags in the environment.

    It is a report, not a gate: it never changes a setting, starts no capture, records
    nothing and exits 0 even when a check fails. A short checklist at the top and at the
    end says what to look at; anything that would block or change a validation block is
    printed as an ATTENTION line on the console too.

    Read-only means: CIM/registry queries, EnumDisplayDevices/EnumDisplaySettings,
    QueryDisplayConfig (HDR + SDR white level), GetDpiForMonitor, one transient D3D11
    device for the feature level (created and released, nothing is drawn), the default
    audio endpoints through the MMDevice API, `ffmpeg -encoders`/`-version`, and
    `nvidia-smi` when present. No admin, no downloads, no display-mode change.

.PARAMETER OutDir
    Where to write `hardware-report-<host>-<date>.md` and `.json`. Default: %TEMP%.

.PARAMETER Exe
    The packaged executable to report. Default: the newest of
    target\qt-package\FerrousStudio-Qt\ferrous_qt.exe, dist\Ferrous Studio.exe, and
    target\release\ferrous.exe that exists.

.PARAMETER ConfigDir
    Settings folder, used to find a configured FFmpeg path, the portable log and the
    profile files. Default: %APPDATA%\Ferrous Studio.

.EXAMPLE
    pwsh -File tools/hardware-report.ps1

.EXAMPLE
    pwsh -File tools/hardware-report.ps1 -Exe "D:\pkg\FerrousStudio-Qt\ferrous_qt.exe" -OutDir D:\evidence

.NOTES
    The encoder list is intersected with crates/ferrous-encode/src/catalog.rs; keep
    $encoderCatalog in sync when the catalog changes. A listed encoder is not a working
    encoder: the app test-encodes each one at startup, this script only lists them.
#>
[CmdletBinding()]
param(
    [string]$OutDir = $env:TEMP,
    [string]$Exe,
    [string]$ConfigDir = (Join-Path $env:APPDATA 'Ferrous Studio')
)

$ErrorActionPreference = 'Stop'
$inv = [Globalization.CultureInfo]::InvariantCulture
[Threading.Thread]::CurrentThread.CurrentCulture = $inv

$repoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$started = Get-Date
$script:attention = [System.Collections.Generic.List[string]]::new()

# The staged payload list is installer/payload.manifest.json; the report must not
# keep its own (historically nine-of-fifteen) copy. If the manifest cannot be
# read, fall back to no expected-file check rather than failing the report.
$script:payloadManifest = $null
try {
    . (Join-Path $PSScriptRoot 'payload-manifest.ps1')
    $script:payloadManifest = Import-PayloadManifest -Path (Get-PayloadManifestPath -RepoRoot $repoRoot)
} catch {
    Write-Warning "Payload manifest unavailable: $($_.Exception.Message)"
}

function Add-Attention([string]$text) {
    if (-not $script:attention.Contains($text)) { $script:attention.Add($text) }
}

function Format-Bytes($bytes) {
    if ($null -eq $bytes) { return 'unknown' }
    $n = [double]$bytes
    if ($n -ge 1GB) { return ('{0:N2} GiB' -f ($n / 1GB)) }
    if ($n -ge 1MB) { return ('{0:N2} MiB' -f ($n / 1MB)) }
    if ($n -ge 1KB) { return ('{0:N0} KiB' -f ($n / 1KB)) }
    return ('{0:N0} B' -f $n)
}

function Format-Age($time) {
    if (-not $time) { return 'unknown age' }
    $age = (Get-Date) - $time
    if ($age.TotalMinutes -lt 2) { return 'updated just now' }
    if ($age.TotalHours -lt 1) { return ('updated {0:N0} min ago' -f $age.TotalMinutes) }
    if ($age.TotalDays -lt 1) { return ('updated {0:N1} h ago' -f $age.TotalHours) }
    return ('updated {0:N0} days ago' -f $age.TotalDays)
}

function Get-CimOrEmpty([string]$class, [string]$namespace = 'root\cimv2') {
    try { return @(Get-CimInstance -ClassName $class -Namespace $namespace -ErrorAction Stop) }
    catch { return @() }
}

# ---------------------------------------------------------------------------
# Win32 interop: displays/HDR/DPI, the D3D feature level, default audio endpoints.
# Each is optional: a failure is reported as "unavailable" and the rest runs.
# ---------------------------------------------------------------------------

$nativeSource = @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

namespace FerrousHwReport
{
    public static class Native
    {
        // ---- GDI display enumeration ----
        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct DISPLAY_DEVICE
        {
            public int cb;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string DeviceName;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string DeviceString;
            public int StateFlags;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string DeviceID;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string DeviceKey;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct DEVMODE
        {
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string dmDeviceName;
            public short dmSpecVersion; public short dmDriverVersion; public short dmSize; public short dmDriverExtra;
            public int dmFields;
            public int dmPositionX; public int dmPositionY; public int dmDisplayOrientation; public int dmDisplayFixedOutput;
            public short dmColor; public short dmDuplex; public short dmYResolution; public short dmTTOption; public short dmCollate;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string dmFormName;
            public short dmLogPixels;
            public int dmBitsPerPel; public int dmPelsWidth; public int dmPelsHeight; public int dmDisplayFlags; public int dmDisplayFrequency;
            public int dmICMMethod; public int dmICMIntent; public int dmMediaType; public int dmDitherType;
            public int dmReserved1; public int dmReserved2; public int dmPanningWidth; public int dmPanningHeight;
        }

        [StructLayout(LayoutKind.Sequential)] public struct POINT { public int x; public int y; }
        [StructLayout(LayoutKind.Sequential)] public struct LUID { public uint LowPart; public int HighPart; }
        [StructLayout(LayoutKind.Sequential)] public struct RATIONAL { public uint Numerator; public uint Denominator; }

        [DllImport("user32.dll", EntryPoint = "EnumDisplayDevicesW", CharSet = CharSet.Unicode)]
        public static extern bool EnumDisplayDevices(string lpDevice, uint iDevNum, ref DISPLAY_DEVICE lpDisplayDevice, uint dwFlags);

        [DllImport("user32.dll", EntryPoint = "EnumDisplaySettingsW", CharSet = CharSet.Unicode)]
        public static extern bool EnumDisplaySettings(string lpszDeviceName, int iModeNum, ref DEVMODE lpDevMode);

        [DllImport("user32.dll")] public static extern IntPtr MonitorFromPoint(POINT pt, uint dwFlags);
        [DllImport("shcore.dll")] public static extern int GetDpiForMonitor(IntPtr hmonitor, int dpiType, out uint dpiX, out uint dpiY);
        [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr dpiContext);

        public static int DevModeSize() { return Marshal.SizeOf(typeof(DEVMODE)); }
        public static int DisplayDeviceSize() { return Marshal.SizeOf(typeof(DISPLAY_DEVICE)); }

        // ---- QueryDisplayConfig: per-monitor HDR ----
        [StructLayout(LayoutKind.Sequential)]
        public struct PATH_SOURCE_INFO { public LUID adapterId; public uint id; public uint modeInfoIdx; public uint statusFlags; }

        [StructLayout(LayoutKind.Sequential)]
        public struct PATH_TARGET_INFO
        {
            public LUID adapterId; public uint id; public uint modeInfoIdx;
            public uint outputTechnology; public uint rotation; public uint scaling;
            public RATIONAL refreshRate; public uint scanLineOrdering;
            public int targetAvailable; public uint statusFlags;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct PATH_INFO { public PATH_SOURCE_INFO sourceInfo; public PATH_TARGET_INFO targetInfo; public uint flags; }

        // 16-byte header plus a 48-byte union: the union is never read here, only sized.
        [StructLayout(LayoutKind.Explicit, Size = 64)]
        public struct MODE_INFO
        {
            [FieldOffset(0)] public uint infoType;
            [FieldOffset(4)] public uint id;
            [FieldOffset(8)] public LUID adapterId;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct DEVICE_INFO_HEADER { public uint type; public uint size; public LUID adapterId; public uint id; }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct SOURCE_DEVICE_NAME
        {
            public DEVICE_INFO_HEADER header;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string viewGdiDeviceName;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        public struct TARGET_DEVICE_NAME
        {
            public DEVICE_INFO_HEADER header;
            public uint flags;
            public uint outputTechnology;
            public ushort edidManufactureId;
            public ushort edidProductCodeId;
            public uint connectorInstance;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string monitorFriendlyDeviceName;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string monitorDevicePath;
        }

        // Windows SDK 26100: header + value + colorEncoding + bitsPerColorChannel = 32 bytes.
        // (The wider DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2 moved activeColorMode out; sending
        // 36 bytes for type 9 fails with ERROR_INVALID_PARAMETER.)
        [StructLayout(LayoutKind.Sequential)]
        public struct ADVANCED_COLOR_INFO
        {
            public DEVICE_INFO_HEADER header;
            public uint value;
            public uint colorEncoding;
            public uint bitsPerChannel;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct ADVANCED_COLOR_INFO_2
        {
            public DEVICE_INFO_HEADER header;
            public uint value;
            public uint colorEncoding;
            public uint bitsPerChannel;
            public uint activeColorMode;
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct SDR_WHITE_LEVEL { public DEVICE_INFO_HEADER header; public uint SDRWhiteLevel; }

        [DllImport("user32.dll")]
        public static extern int GetDisplayConfigBufferSizes(uint flags, out uint numPaths, out uint numModes);

        [DllImport("user32.dll")]
        public static extern int QueryDisplayConfig(uint flags, ref uint numPaths, [Out] PATH_INFO[] paths,
            ref uint numModes, [Out] MODE_INFO[] modes, IntPtr currentTopologyId);

        [DllImport("user32.dll", EntryPoint = "DisplayConfigGetDeviceInfo")]
        public static extern int DisplayConfigGetDeviceInfo(ref SOURCE_DEVICE_NAME request);

        [DllImport("user32.dll", EntryPoint = "DisplayConfigGetDeviceInfo")]
        public static extern int DisplayConfigGetDeviceInfo(ref TARGET_DEVICE_NAME request);

        [DllImport("user32.dll", EntryPoint = "DisplayConfigGetDeviceInfo")]
        public static extern int DisplayConfigGetDeviceInfo(ref ADVANCED_COLOR_INFO request);

        [DllImport("user32.dll", EntryPoint = "DisplayConfigGetDeviceInfo")]
        public static extern int DisplayConfigGetDeviceInfo(ref ADVANCED_COLOR_INFO_2 request);

        [DllImport("user32.dll", EntryPoint = "DisplayConfigGetDeviceInfo")]
        public static extern int DisplayConfigGetDeviceInfo(ref SDR_WHITE_LEVEL request);

        public class MonitorState
        {
            public string GdiName = "";
            public string FriendlyName = "";
            public bool Hdr;
            public bool HdrUserEnabled;
            public bool AdvancedColorSupported;
            public bool WideColorSupported;
            public bool AdvancedColorForceDisabled;
            public uint ColorEncoding;
            public uint BitsPerChannel;
            public uint SdrWhiteLevel;
            public uint ActiveColorMode;
            public double RefreshHz;
            public uint OutputTechnology;
            public string Error = "";
        }

        public static List<MonitorState> GetMonitorStates()
        {
            var result = new List<MonitorState>();
            uint np, nm;
            int rc = GetDisplayConfigBufferSizes(2 /* QDC_ONLY_ACTIVE_PATHS */, out np, out nm);
            if (rc != 0) throw new InvalidOperationException("GetDisplayConfigBufferSizes returned " + rc);
            var paths = new PATH_INFO[np];
            var modes = new MODE_INFO[nm];
            rc = QueryDisplayConfig(2, ref np, paths, ref nm, modes, IntPtr.Zero);
            if (rc != 0) throw new InvalidOperationException("QueryDisplayConfig returned " + rc);

            for (int i = 0; i < np; i++)
            {
                var m = new MonitorState();
                var src = new SOURCE_DEVICE_NAME();
                src.header.type = 1; // GET_SOURCE_NAME
                src.header.size = (uint)Marshal.SizeOf(typeof(SOURCE_DEVICE_NAME));
                src.header.adapterId = paths[i].sourceInfo.adapterId;
                src.header.id = paths[i].sourceInfo.id;
                if (DisplayConfigGetDeviceInfo(ref src) == 0) m.GdiName = (src.viewGdiDeviceName ?? "").TrimEnd('\0');

                var tgt = new TARGET_DEVICE_NAME();
                tgt.header.type = 2; // GET_TARGET_NAME
                tgt.header.size = (uint)Marshal.SizeOf(typeof(TARGET_DEVICE_NAME));
                tgt.header.adapterId = paths[i].targetInfo.adapterId;
                tgt.header.id = paths[i].targetInfo.id;
                if (DisplayConfigGetDeviceInfo(ref tgt) == 0)
                    m.FriendlyName = (tgt.monitorFriendlyDeviceName ?? "").TrimEnd('\0');

                m.OutputTechnology = paths[i].targetInfo.outputTechnology;
                if (paths[i].targetInfo.refreshRate.Denominator != 0)
                    m.RefreshHz = (double)paths[i].targetInfo.refreshRate.Numerator / paths[i].targetInfo.refreshRate.Denominator;

                var color = new ADVANCED_COLOR_INFO();
                color.header.type = 9; // GET_ADVANCED_COLOR_INFO
                color.header.size = (uint)Marshal.SizeOf(typeof(ADVANCED_COLOR_INFO));
                color.header.adapterId = paths[i].targetInfo.adapterId;
                color.header.id = paths[i].targetInfo.id;
                int colorRc = DisplayConfigGetDeviceInfo(ref color);
                if (colorRc == 0)
                {
                    m.AdvancedColorSupported = (color.value & 0x1) != 0;
                    m.Hdr = (color.value & 0x2) != 0;
                    m.WideColorSupported = (color.value & 0x4) != 0;
                    m.AdvancedColorForceDisabled = (color.value & 0x8) != 0;
                    m.ColorEncoding = color.colorEncoding;
                    m.BitsPerChannel = color.bitsPerChannel;
                }
                else m.Error = "advanced color info returned " + colorRc;

                var color2 = new ADVANCED_COLOR_INFO_2();
                color2.header.type = 15; // GET_ADVANCED_COLOR_INFO_2 (Windows 11)
                color2.header.size = (uint)Marshal.SizeOf(typeof(ADVANCED_COLOR_INFO_2));
                color2.header.adapterId = paths[i].targetInfo.adapterId;
                color2.header.id = paths[i].targetInfo.id;
                if (DisplayConfigGetDeviceInfo(ref color2) == 0)
                {
                    m.HdrUserEnabled = ((color2.value >> 5) & 1) != 0;
                    m.ActiveColorMode = color2.activeColorMode;
                    m.AdvancedColorForceDisabled = ((color2.value >> 3) & 1) != 0;
                }

                var white = new SDR_WHITE_LEVEL();
                white.header.type = 11; // GET_SDR_WHITE_LEVEL
                white.header.size = (uint)Marshal.SizeOf(typeof(SDR_WHITE_LEVEL));
                white.header.adapterId = paths[i].targetInfo.adapterId;
                white.header.id = paths[i].targetInfo.id;
                if (DisplayConfigGetDeviceInfo(ref white) == 0) m.SdrWhiteLevel = white.SDRWhiteLevel;

                result.Add(m);
            }
            return result;
        }

        // ---- D3D11 feature level (one transient device, released immediately) ----
        [DllImport("d3d11.dll")]
        private static extern int D3D11CreateDevice(IntPtr adapter, int driverType, IntPtr software, uint flags,
            int[] featureLevels, uint featureLevelCount, uint sdkVersion, out IntPtr device,
            out int featureLevel, out IntPtr context);

        public static string FeatureLevel()
        {
            IntPtr device, context;
            int level;
            int[] wanted = new int[] { 0xc200, 0xc100, 0xc000, 0xb100, 0xb000, 0xa100, 0xa000 };
            int hr = D3D11CreateDevice(IntPtr.Zero, 1 /* HARDWARE */, IntPtr.Zero, 0, wanted,
                (uint)wanted.Length, 7, out device, out level, out context);
            if (context != IntPtr.Zero) Marshal.Release(context);
            if (device != IntPtr.Zero) Marshal.Release(device);
            if (hr != 0) return "unavailable (hr 0x" + hr.ToString("X8") + ")";
            switch (level)
            {
                case 0xc200: return "12_2";
                case 0xc100: return "12_1";
                case 0xc000: return "12_0";
                case 0xb100: return "11_1";
                case 0xb000: return "11_0";
                case 0xa100: return "10_1";
                case 0xa000: return "10_0";
                default: return "0x" + level.ToString("X4");
            }
        }
    }

    public static class Audio
    {
        // MMDevice API: the default endpoint and its shared-mode mix format.
        [StructLayout(LayoutKind.Sequential)]
        private struct PROPERTYKEY { public Guid fmtid; public int pid; }

        [StructLayout(LayoutKind.Explicit)]
        private struct PROPVARIANT
        {
            [FieldOffset(0)] public ushort vt;
            [FieldOffset(8)] public IntPtr pointerValue;
        }

        [StructLayout(LayoutKind.Sequential, Pack = 1)]
        private struct WAVEFORMATEX
        {
            public ushort wFormatTag; public ushort nChannels; public uint nSamplesPerSec;
            public uint nAvgBytesPerSec; public ushort nBlockAlign; public ushort wBitsPerSample; public ushort cbSize;
        }

        [ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IPropertyStore
        {
            int GetCount(out uint cProps);
            int GetAt(uint iProp, out PROPERTYKEY pkey);
            int GetValue(ref PROPERTYKEY key, out PROPVARIANT pv);
            int SetValue(ref PROPERTYKEY key, ref PROPVARIANT pv);
            int Commit();
        }

        [ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IMMDevice
        {
            int Activate(ref Guid iid, int dwClsCtx, IntPtr pActivationParams,
                [MarshalAs(UnmanagedType.IUnknown)] out object ppInterface);
            int OpenPropertyStore(int stgmAccess, out IPropertyStore properties);
            int GetId([MarshalAs(UnmanagedType.LPWStr)] out string id);
        }

        [ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IMMDeviceEnumerator
        {
            int EnumAudioEndpoints(int dataFlow, int stateMask, out IntPtr devices);
            int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice device);
        }

        [ComImport, Guid("1CB9AD4C-DBFA-4C32-B178-C2F568A703B2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        private interface IAudioClient
        {
            int Initialize(IntPtr a, int b, long c, long d, IntPtr e, IntPtr f);
            int GetBufferSize(out uint frames);
            int GetStreamLatency(out long latency);
            int GetCurrentPadding(out uint frames);
            int IsFormatSupported(int shareMode, IntPtr format, out IntPtr closest);
            int GetMixFormat(out IntPtr format);
        }

        [DllImport("ole32.dll")]
        private static extern int PropVariantClear(ref PROPVARIANT pv);

        [DllImport("ole32.dll")]
        private static extern void CoTaskMemFree(IntPtr p);

        public class Endpoint
        {
            public string Name = "";
            public string Id = "";
            public string Format = "";
            public string Error = "";
        }

        private static string ReadString(IPropertyStore store, int pid)
        {
            var key = new PROPERTYKEY();
            key.fmtid = new Guid("a45c254e-df1c-4efd-8020-67d146a850e0");
            key.pid = pid;
            PROPVARIANT pv;
            if (store.GetValue(ref key, out pv) != 0) return "";
            try
            {
                if (pv.vt == 31 /* VT_LPWSTR */ && pv.pointerValue != IntPtr.Zero)
                    return Marshal.PtrToStringUni(pv.pointerValue);
                return "";
            }
            finally { PropVariantClear(ref pv); }
        }

        public static Endpoint Default(int dataFlow)
        {
            var ep = new Endpoint();
            object enumeratorObject = null;
            IMMDeviceEnumerator enumerator = null;
            IMMDevice device = null;
            IPropertyStore store = null;
            object clientObject = null;
            try
            {
                enumeratorObject = Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")));
                enumerator = (IMMDeviceEnumerator)enumeratorObject;
                int hr = enumerator.GetDefaultAudioEndpoint(dataFlow, 0 /* eConsole */, out device);
                if (hr != 0) { ep.Error = "no default endpoint (hr 0x" + hr.ToString("X8") + ")"; return ep; }
                string id;
                if (device.GetId(out id) == 0) ep.Id = id;

                if (device.OpenPropertyStore(0 /* STGM_READ */, out store) == 0)
                {
                    ep.Name = ReadString(store, 14);  // PKEY_Device_FriendlyName
                    if (string.IsNullOrEmpty(ep.Name)) ep.Name = ReadString(store, 2);  // PKEY_Device_DeviceDesc
                }

                Guid iid = new Guid("1CB9AD4C-DBFA-4C32-B178-C2F568A703B2");
                if (device.Activate(ref iid, 23 /* CLSCTX_ALL */, IntPtr.Zero, out clientObject) == 0)
                {
                    var client = (IAudioClient)clientObject;
                    IntPtr fmt;
                    if (client.GetMixFormat(out fmt) == 0 && fmt != IntPtr.Zero)
                    {
                        var wf = (WAVEFORMATEX)Marshal.PtrToStructure(fmt, typeof(WAVEFORMATEX));
                        string kind;
                        if (wf.wFormatTag == 3) kind = "float";
                        else if (wf.wFormatTag == 1) kind = "pcm";
                        else if (wf.wFormatTag == 0xFFFE)
                        {
                            Guid sub = Marshal.PtrToStructure<Guid>(IntPtr.Add(fmt, 24));
                            kind = (sub == new Guid("00000003-0000-0010-8000-00aa00389b71")) ? "float" : "pcm";
                        }
                        else kind = "0x" + wf.wFormatTag.ToString("X4");
                        ep.Format = string.Format("{0} Hz, {1} ch, {2}-bit {3}",
                            wf.nSamplesPerSec, wf.nChannels, wf.wBitsPerSample, kind);
                        CoTaskMemFree(fmt);
                    }
                    else ep.Error = "no mix format";
                }
                else ep.Error = "activating the audio client failed";
                return ep;
            }
            catch (Exception ex) { ep.Error = ex.GetType().Name + ": " + ex.Message; return ep; }
            finally
            {
                if (store != null) { try { Marshal.FinalReleaseComObject(store); } catch { } }
                if (device != null) { try { Marshal.FinalReleaseComObject(device); } catch { } }
                if (enumerator != null) { try { Marshal.FinalReleaseComObject(enumerator); } catch { } }
                if (clientObject != null) { try { Marshal.FinalReleaseComObject(clientObject); } catch { } }
            }
        }
    }
}
'@

$interop = $true
try {
    if (-not ('FerrousHwReport.Native' -as [type])) {
        Add-Type -TypeDefinition $nativeSource -Language CSharp -ErrorAction Stop
    }
} catch {
    $interop = $false
    $interopError = $_.Exception.Message -replace '\s+', ' '
    Add-Attention "Display/HDR/DPI/audio interop could not be compiled: $interopError (those sections report partial data)."
}

# ---------------------------------------------------------------------------
# 1. System
# ---------------------------------------------------------------------------

$system = [ordered]@{}
try {
    $os = Get-CimOrEmpty 'Win32_OperatingSystem' | Select-Object -First 1
    $cs = Get-CimOrEmpty 'Win32_ComputerSystem' | Select-Object -First 1
    $cpus = @(Get-CimOrEmpty 'Win32_Processor')
    $cpu = $cpus | Select-Object -First 1
    $board = Get-CimOrEmpty 'Win32_BaseBoard' | Select-Object -First 1
    $bios = Get-CimOrEmpty 'Win32_BIOS' | Select-Object -First 1

    $nt = Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -ErrorAction SilentlyContinue
    $system.ComputerName = $env:COMPUTERNAME
    $system.User = $env:USERNAME
    $system.OsCaption = if ($os.Caption) { $os.Caption } else { '' }
    $system.OsVersion = if ($os.Version) { $os.Version } else { [Environment]::OSVersion.Version.ToString() }
    $system.OsBuild = if ($nt.CurrentBuild) { $nt.CurrentBuild } else { $os.BuildNumber }
    $system.OsBuildRevision = if ($null -ne $nt.UBR) { [int]$nt.UBR } else { $null }
    $system.OsDisplayVersion = if ($nt.DisplayVersion) { $nt.DisplayVersion } else { '' }
    $system.OsArchitecture = if ($os.OSArchitecture) { $os.OSArchitecture } else { '' }
    $system.LastBoot = if ($os.LastBootUpTime) { ([datetime]$os.LastBootUpTime).ToString('yyyy-MM-dd HH:mm:ss') } else { '' }

    $system.CpuName = if ($cpu.Name) { ($cpu.Name -replace '\s+', ' ').Trim() } else { '' }
    $system.CpuCores = $cpu.NumberOfCores
    $system.CpuLogical = $cpu.NumberOfLogicalProcessors
    $system.CpuMaxClockMHz = $cpu.MaxClockSpeed
    $system.CpuL3KB = $cpu.L3CacheSize
    $system.CpuSocket = $cpu.SocketDesignation
    $system.ProcessorsVisible = [int][Environment]::ProcessorCount
    try {
        $affinity = [Diagnostics.Process]::GetCurrentProcess().ProcessorAffinity.ToInt64()
        $system.CpuAffinityMask = '0x{0:X}' -f $affinity
        $system.CpuAffinityCores = ([Convert]::ToString($affinity, 2).ToCharArray() | Where-Object { $_ -eq '1' }).Count
        $firstSet = -1
        $lastSet = -1
        for ($bit = 0; $bit -lt 64; $bit++) {
            if (($affinity -shr $bit) -band 1) {
                if ($firstSet -lt 0) { $firstSet = $bit }
                $lastSet = $bit
            }
        }
        if ($system.CpuLogical -and $system.CpuAffinityCores -lt $system.CpuLogical) {
            $system.CpuAffinityNote = "this process may run on $($system.CpuAffinityCores) of $($system.CpuLogical) logical processors (LP $firstSet..$lastSet); a dual-CCD Ryzen core-parking or affinity policy does this, and it is not the whole CPU's scheduling capacity"
        } else {
            $system.CpuAffinityNote = 'the whole CPU is available to this process; Windows exposes no CCD/CCX map'
        }
    } catch {
        $system.CpuAffinityMask = 'unreadable'
        $system.CpuAffinityCores = $null
        $system.CpuAffinityNote = 'affinity mask could not be read'
    }
    # Windows exposes no CCD/CCX map; the package count and the affinity mask are the closest evidence.
    $system.CpuPackages = $cpus.Count

    $ramModules = @(Get-CimOrEmpty 'Win32_PhysicalMemory')
    $system.RamTotalGiB = if ($cs.TotalPhysicalMemory) { [math]::Round($cs.TotalPhysicalMemory / 1GB, 2) } else { $null }
    $system.RamModules = @($ramModules | ForEach-Object {
            [ordered]@{
                Slot       = $_.DeviceLocator
                SizeGiB    = if ($_.Capacity) { [math]::Round($_.Capacity / 1GB, 0) } else { $null }
                SpeedMTps  = $_.Speed
                Configured = $_.ConfiguredClockSpeed
                Part       = "$($_.Manufacturer) $($_.PartNumber)".Trim()
            }
        })

    $system.Board = if ($board.Product) { "$($board.Manufacturer) $($board.Product) ($($board.Version))".Trim() } else { '' }
    $system.Bios = if ($bios.SMBIOSBIOSVersion) {
        "$($bios.Manufacturer) $($bios.SMBIOSBIOSVersion)".Trim()
    } else { '' }
    $system.BiosDate = if ($bios.ReleaseDate) { ([datetime]$bios.ReleaseDate).ToString('yyyy-MM-dd') } else { '' }
    $system.Error = ''
} catch {
    $system.Error = $_.Exception.Message
    Add-Attention "System inventory incomplete: $($_.Exception.Message)"
}

# ---------------------------------------------------------------------------
# 2. GPU
# ---------------------------------------------------------------------------

$gpu = [ordered]@{ Adapters = @(); Renderer = ''; RendererSource = ''; FeatureLevel = '' }

# nvidia-smi is the only cheap source of the real VRAM total (WMI caps AdapterRAM at 4 GiB) and
# of the driver version the user sees. One call, reused by the encoder section.
function Get-NvidiaInfo {
    $result = [ordered]@{ Path = 'not installed'; Gpus = @(); Error = '' }
    $smi = Get-Command 'nvidia-smi' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if (-not $smi) { return $result }
    try {
        $rows = & $smi.Source --query-gpu=index,name,driver_version,memory.total,memory.used --format=csv,noheader 2>$null
        if ($LASTEXITCODE -eq 0 -and $rows) {
            $result.Path = $smi.Source
            $result.Gpus = @($rows | ForEach-Object {
                    $fields = $_ -split ',\s*'
                    [ordered]@{
                        Index  = if ($fields.Count -gt 0) { $fields[0] } else { '' }
                        Name   = if ($fields.Count -gt 1) { $fields[1] } else { '' }
                        Driver = if ($fields.Count -gt 2) { $fields[2] } else { '' }
                        Vram   = if ($fields.Count -gt 3) { $fields[3] } else { '' }
                        Used   = if ($fields.Count -gt 4) { $fields[4] } else { '' }
                    }
                })
        } else {
            $result.Path = "$($smi.Source) (no output; the driver may not be loaded)"
        }
    } catch {
        $result.Path = "nvidia-smi query failed: $($_.Exception.Message)"
    }
    return $result
}

$nvidia = Get-NvidiaInfo

try {
    $vramByAdapter = @{}
    # The display class key's qwMemorySize is the accurate total when the driver reports one.
    # Some subkeys deny read access, so every read is optional rather than fatal.
    $classKey = 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}'
    foreach ($sub in @(Get-ChildItem $classKey -ErrorAction SilentlyContinue)) {
        try {
            $props = Get-ItemProperty $sub.PSPath -ErrorAction Stop
            if ($props.DriverDesc -and $props.'HardwareInformation.qwMemorySize') {
                $vramByAdapter[$props.DriverDesc] = [int64]$props.'HardwareInformation.qwMemorySize'
            }
        } catch { }
    }

    $controllers = @(Get-CimOrEmpty 'Win32_VideoController')
    $adapters = foreach ($c in $controllers) {
        $vram = $null
        $vramSource = ''
        $smiGpu = @($nvidia.Gpus | Where-Object {
                $_.Name -and ($c.Name -like "*$($_.Name)*" -or $_.Name -like "*$($c.Name)*")
            }) | Select-Object -First 1
        if ($smiGpu -and $smiGpu.Vram) {
            $mib = 0
            if ([int64]::TryParse(($smiGpu.Vram -replace '[^\d]', ''), [ref]$mib) -and $mib -gt 0) {
                $vram = $mib * 1MB
                $vramSource = 'nvidia-smi'
            }
        }
        if (-not $vram -and $vramByAdapter.ContainsKey($c.Name)) {
            $vram = $vramByAdapter[$c.Name]
            $vramSource = 'driver (qwMemorySize)'
        }
        if (-not $vram -and $c.AdapterRAM -and $c.AdapterRAM -gt 0) {
            $vram = [int64]$c.AdapterRAM
            $vramSource = 'WMI AdapterRAM (capped at 4 GiB)'
        }
        [ordered]@{
            Name           = $c.Name
            DriverVersion  = $c.DriverVersion
            DriverDate     = if ($c.DriverDate) { ([datetime]$c.DriverDate).ToString('yyyy-MM-dd') } else { '' }
            VramBytes      = $vram
            VramSource     = $vramSource
            Status         = $c.Status
            VideoProcessor = $c.VideoProcessor
            PnpId          = $c.PNPDeviceID
        }
    }
    $gpu.Adapters = @($adapters)
    $script:nvidiaInfo = $nvidia

    # Which adapter the app renders on: the app's own line is the evidence, otherwise the
    # Windows high-performance preference, otherwise the largest GPU.
    $renderer = ''
    $rendererSource = ''
    $logPathForRenderer = $null
    foreach ($candidate in @(
            (Join-Path $env:LOCALAPPDATA 'Ferrous\logs\ferrous-studio.log'),
            (Join-Path $ConfigDir 'ferrous-studio.log')
        )) {
        if (Test-Path -LiteralPath $candidate) {
            $logPathForRenderer = $candidate
            break
        }
    }
    if ($logPathForRenderer) {
        try {
            $line = Get-Content -LiteralPath $logPathForRenderer -Tail 4000 -ErrorAction Stop |
                Select-String -Pattern 'GPU compositor on (.+)$' | Select-Object -Last 1
            if ($line) {
                $renderer = ($line.Matches[0].Groups[1].Value -replace '\s+\(Dx12\)$', '').Trim()
                $rendererSource = 'app log (GPU compositor on ...)'
            }
        } catch { }
    }
    if (-not $renderer) {
        try {
            $prefs = Get-ItemProperty 'HKCU:\Software\Microsoft\DirectX\UserGpuPreferences' -ErrorAction Stop
            $exeNames = @('ferrous_qt.exe', 'Ferrous Studio.exe', 'ferrous.exe')
            foreach ($prop in $prefs.PSObject.Properties) {
                foreach ($n in $exeNames) {
                    if ($prop.Name -like "*\$n" -and $prop.Value -match 'GpuPreference=2') {
                        $renderer = $prop.Name
                        $rendererSource = 'Windows GPU preference (high performance) for ' + $n
                    }
                }
            }
        } catch { }
    }
    if (-not $renderer -and $gpu.Adapters.Count -gt 0) {
        $best = $gpu.Adapters | Sort-Object { if ($_.VramBytes) { $_.VramBytes } else { 0 } } -Descending |
            Select-Object -First 1
        $renderer = $best.Name
        $rendererSource = 'heuristic (largest adapter; the app had not logged a renderer)'
    }
    $gpu.Renderer = $renderer
    $gpu.RendererSource = $rendererSource

    if ($interop) {
        try { $gpu.FeatureLevel = [FerrousHwReport.Native]::FeatureLevel() }
        catch { $gpu.FeatureLevel = "unavailable: $($_.Exception.Message)" }
    } else {
        $gpu.FeatureLevel = 'unavailable: interop type failed to load'
    }

    $monitorStates = @()
    if ($interop) {
        $oldContext = [IntPtr]::Zero
        try {
            $oldContext = [FerrousHwReport.Native]::SetThreadDpiAwarenessContext([IntPtr](-4))
            $monitorStates = @([FerrousHwReport.Native]::GetMonitorStates())
        } catch {
            $gpu.HdrError = $_.Exception.Message
        } finally {
            if ($oldContext -ne [IntPtr]::Zero) {
                [void][FerrousHwReport.Native]::SetThreadDpiAwarenessContext($oldContext)
            }
        }
    }
    $script:monitorStates = $monitorStates
    $gpu.HdrEnabled = @($monitorStates | Where-Object { $_.Hdr } | ForEach-Object { $_.GdiName })
} catch {
    $gpu.Error = $_.Exception.Message
    Add-Attention "GPU inventory incomplete: $($_.Exception.Message)"
}

# ---------------------------------------------------------------------------
# 3. Displays
# ---------------------------------------------------------------------------

$displays = @()
try {
    if (-not $interop) { throw 'interop type failed to load' }

    $oldContext = [FerrousHwReport.Native]::SetThreadDpiAwarenessContext([IntPtr](-4))
    try {
        $hdrByGdi = @{}
        foreach ($state in @($script:monitorStates)) { $hdrByGdi[$state.GdiName] = $state }

        $index = 0
        $list = [System.Collections.Generic.List[object]]::new()
        for ($i = 0; $i -lt 64; $i++) {
            $adapter = New-Object FerrousHwReport.Native+DISPLAY_DEVICE
            $adapter.cb = [FerrousHwReport.Native]::DisplayDeviceSize()
            if (-not [FerrousHwReport.Native]::EnumDisplayDevices([NullString]::Value, [uint32]$i, [ref]$adapter, 0)) { break }
            if (($adapter.StateFlags -band 0x1) -eq 0) { continue }   # not attached to the desktop
            if (($adapter.StateFlags -band 0x8) -ne 0) { continue }   # mirroring driver

            $mode = New-Object FerrousHwReport.Native+DEVMODE
            $mode.dmSize = [int16][FerrousHwReport.Native]::DevModeSize()
            if (-not [FerrousHwReport.Native]::EnumDisplaySettings($adapter.DeviceName, -1, [ref]$mode)) { continue }

            $monitorName = ''
            $monitorId = ''
            $monitor = New-Object FerrousHwReport.Native+DISPLAY_DEVICE
            $monitor.cb = [FerrousHwReport.Native]::DisplayDeviceSize()
            if ([FerrousHwReport.Native]::EnumDisplayDevices($adapter.DeviceName, 0, [ref]$monitor, 0)) {
                $monitorId = $monitor.DeviceID
                # GDI's DeviceString is often just "Generic PnP Monitor"; the display-config
                # friendly name (EDID product name) is the one a human recognises.
                $monitorName = $monitor.DeviceString
            }
            $state = $hdrByGdi[$adapter.DeviceName]
            if ($state -and $state.FriendlyName) { $monitorName = $state.FriendlyName }

            $point = New-Object FerrousHwReport.Native+POINT
            $point.x = $mode.dmPositionX + 100
            $point.y = $mode.dmPositionY + 100
            $hmon = [FerrousHwReport.Native]::MonitorFromPoint($point, 2)  # MONITOR_DEFAULTTONEAREST
            $dpiX = 0; $dpiY = 0
            $dpiOk = ([FerrousHwReport.Native]::GetDpiForMonitor($hmon, 0, [ref]$dpiX, [ref]$dpiY) -eq 0)

            $primary = (($adapter.StateFlags -band 0x4) -ne 0)
            $list.Add([ordered]@{
                    Index            = $index
                    Device           = $adapter.DeviceName
                    Adapter          = $adapter.DeviceString
                    Monitor          = $monitorName
                    MonitorId        = $monitorId
                    Width            = $mode.dmPelsWidth
                    Height           = $mode.dmPelsHeight
                    RefreshHz        = $mode.dmDisplayFrequency
                    BitsPerPixel     = $mode.dmBitsPerPel
                    X                = $mode.dmPositionX
                    Y                = $mode.dmPositionY
                    Primary          = $primary
                    Dpi              = if ($dpiOk) { [int]$dpiX } else { $null }
                    ScalePercent     = if ($dpiOk -and $dpiX -gt 0) { [int][math]::Round(100 * $dpiX / 96) } else { $null }
                    Hdr              = if ($state) { [bool]$state.Hdr } else { $false }
                    HdrUserEnabled   = if ($state) { [bool]$state.HdrUserEnabled } else { $false }
                    HdrSupported     = if ($state) { [bool]$state.AdvancedColorSupported } else { $false }
                    ColorEncoding    = if ($state) { $state.ColorEncoding } else { $null }
                    BitsPerChannel   = if ($state) { $state.BitsPerChannel } else { $null }
                    SdrWhiteNits     = if ($state -and $state.SdrWhiteLevel -gt 0) {
                        [int][math]::Round($state.SdrWhiteLevel / 1000.0 * 80.0)
                    } else { $null }
                    Connection       = if ($state) { $state.OutputTechnology } else { $null }
                    HdrError         = if ($state) { $state.Error } else { 'no display config path' }
                })
            $index++
        }
        $displays = @($list)
    } finally {
        if ($oldContext -ne [IntPtr]::Zero) {
            [void][FerrousHwReport.Native]::SetThreadDpiAwarenessContext($oldContext)
        }
    }

    if ($displays.Count -eq 0) { Add-Attention 'No displays were enumerated (headless or remote session?).' }

    $scales = @($displays | Where-Object { $null -ne $_.ScalePercent } |
        ForEach-Object { $_.ScalePercent } | Sort-Object -Unique)
    $script:displayScales = $scales
    if ($scales.Count -gt 1) {
        Add-Attention ("Mixed DPI: {0} - this is the highest-risk visual case in block 2/5 of docs/VALIDATION.md; screenshot any clipping." -f
            (($displays | ForEach-Object { "$($_.Device) $($_.Width)x$($_.Height) at $($_.ScalePercent)%" }) -join ', '))
    }
    $maxRefresh = (@($displays | ForEach-Object { [int]$_.RefreshHz }) | Measure-Object -Maximum).Maximum
    if ($maxRefresh -and $maxRefresh -lt 144) {
        Add-Attention ("No display runs at 144 Hz or more (fastest is {0} Hz); the 240 Hz baseline and the 144->240 block cannot be measured." -f $maxRefresh)
    }
    if (-not ($displays | Where-Object { $_.Hdr })) {
        Add-Attention 'No display is in HDR; validation block 5 (SDR<->HDR) cannot be exercised and HDR capture stays untested.'
    }
} catch {
    Add-Attention "Display inventory incomplete: $($_.Exception.Message)"
}

# ---------------------------------------------------------------------------
# 4. Encoders
# ---------------------------------------------------------------------------

# Resolve the packaged executable first: FFmpeg is searched beside it, like the app does.
$exeCandidates = @()
if ($Exe) {
    $exeCandidates = @([pscustomobject]@{ Path = [IO.Path]::GetFullPath($Exe); Source = 'parameter' })
} else {
    $exeCandidates = @(
        [pscustomobject]@{ Path = (Join-Path $repoRoot 'target\qt-package\FerrousStudio-Qt\ferrous_qt.exe'); Source = 'Qt package (target\qt-package)' }
        [pscustomobject]@{ Path = (Join-Path $repoRoot 'dist\Ferrous Studio.exe'); Source = 'shipping dist' }
        [pscustomobject]@{ Path = (Join-Path $repoRoot 'target\release\ferrous.exe'); Source = 'local release build' }
    )
}
$script:exeChoice = $exeCandidates | Where-Object { Test-Path -LiteralPath $_.Path } | Select-Object -First 1

# Mirrors crates/ferrous-encode/src/catalog.rs (order and vendor labels).
$encoderCatalog = @(
    @{ Name = 'h264_nvenc'; Codec = 'H.264'; Vendor = 'NVIDIA NVENC' }
    @{ Name = 'hevc_nvenc'; Codec = 'HEVC'; Vendor = 'NVIDIA NVENC' }
    @{ Name = 'av1_nvenc'; Codec = 'AV1'; Vendor = 'NVIDIA NVENC' }
    @{ Name = 'h264_amf'; Codec = 'H.264'; Vendor = 'AMD AMF' }
    @{ Name = 'hevc_amf'; Codec = 'HEVC'; Vendor = 'AMD AMF' }
    @{ Name = 'av1_amf'; Codec = 'AV1'; Vendor = 'AMD AMF' }
    @{ Name = 'h264_qsv'; Codec = 'H.264'; Vendor = 'Intel Quick Sync' }
    @{ Name = 'hevc_qsv'; Codec = 'HEVC'; Vendor = 'Intel Quick Sync' }
    @{ Name = 'av1_qsv'; Codec = 'AV1'; Vendor = 'Intel Quick Sync' }
    @{ Name = 'h264_d3d12va'; Codec = 'H.264'; Vendor = 'DirectX 12 Video' }
    @{ Name = 'hevc_d3d12va'; Codec = 'HEVC'; Vendor = 'DirectX 12 Video' }
    @{ Name = 'av1_d3d12va'; Codec = 'AV1'; Vendor = 'DirectX 12 Video' }
    @{ Name = 'h264_vulkan'; Codec = 'H.264'; Vendor = 'Vulkan Video' }
    @{ Name = 'hevc_vulkan'; Codec = 'HEVC'; Vendor = 'Vulkan Video' }
    @{ Name = 'av1_vulkan'; Codec = 'AV1'; Vendor = 'Vulkan Video' }
    @{ Name = 'h264_mf'; Codec = 'H.264'; Vendor = 'Windows Media Foundation' }
    @{ Name = 'hevc_mf'; Codec = 'HEVC'; Vendor = 'Windows Media Foundation' }
    @{ Name = 'libx264'; Codec = 'H.264'; Vendor = 'Software (CPU)' }
    @{ Name = 'libx265'; Codec = 'HEVC'; Vendor = 'Software (CPU)' }
    @{ Name = 'libsvtav1'; Codec = 'AV1'; Vendor = 'Software (CPU)' }
    @{ Name = 'libaom-av1'; Codec = 'AV1'; Vendor = 'Software (CPU)' }
)

$encoders = [ordered]@{
    FfmpegPath     = ''
    FfmpegSource   = ''
    ConfiguredPath = ''
    Version        = ''
    Listed         = @()
    Catalog        = @()
    NvidiaSmi      = ''
    NvidiaGpus     = @()
    WorkingTest    = 'not run (a listing is not a test encode; the app test-encodes at startup)'
}

function Find-Ffmpeg([string]$exeDir) {
    # Same order as crates/ferrous-encode/src/ffmpeg.rs::locate: configured path, beside the
    # executable, exe_dir\ffmpeg\bin, then PATH. The repo dist\ copy is only reported as a hint:
    # the packaged app does not search there.
    $candidates = [System.Collections.Generic.List[object]]::new()
    if ($exeDir) {
        $candidates.Add(@{ Path = (Join-Path $exeDir 'ffmpeg.exe'); Source = 'beside the executable' })
        $candidates.Add(@{ Path = (Join-Path $exeDir 'ffmpeg\bin\ffmpeg.exe'); Source = 'exe_dir\ffmpeg\bin' })
    }
    foreach ($c in $candidates) {
        if ($c.Path -and (Test-Path -LiteralPath $c.Path)) {
            return [pscustomobject]@{ Path = [IO.Path]::GetFullPath($c.Path); Source = $c.Source; InAppPath = $true }
        }
    }
    $onPath = Get-Command 'ffmpeg' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($onPath) {
        return [pscustomobject]@{ Path = $onPath.Source; Source = 'PATH'; InAppPath = $true }
    }
    $distCopy = Join-Path $repoRoot 'dist\ffmpeg.exe'
    if (Test-Path -LiteralPath $distCopy) {
        return [pscustomobject]@{ Path = [IO.Path]::GetFullPath($distCopy); Source = 'repo dist\ (not in the app search path)'; InAppPath = $false }
    }
    return $null
}

try {
    $configuredFfmpeg = ''
    try {
        $profileDir = Join-Path $ConfigDir 'profiles'
        if (Test-Path -LiteralPath $profileDir) {
            foreach ($file in @(Get-ChildItem -LiteralPath $profileDir -Filter '*.json' -File -ErrorAction SilentlyContinue)) {
                $json = Get-Content -LiteralPath $file.FullName -Raw -ErrorAction SilentlyContinue | ConvertFrom-Json -ErrorAction SilentlyContinue
                if ($json -and $json.ffmpeg_path) { $configuredFfmpeg = [string]$json.ffmpeg_path; break }
            }
        }
    } catch { }
    $encoders.ConfiguredPath = $configuredFfmpeg

    $ffmpeg = $null
    if ($configuredFfmpeg -and (Test-Path -LiteralPath $configuredFfmpeg)) {
        $ffmpeg = [pscustomobject]@{ Path = [IO.Path]::GetFullPath($configuredFfmpeg); Source = 'profile setting'; InAppPath = $true }
    }
    if (-not $ffmpeg) {
        $exeDir = $null
        if ($script:exeChoice) { $exeDir = Split-Path -Parent $script:exeChoice.Path }
        $ffmpeg = Find-Ffmpeg $exeDir
    }

    if ($ffmpeg -and -not $ffmpeg.InAppPath) {
        Add-Attention ("FFmpeg was found only at {0}; the packaged app searches beside its exe and on PATH, so it may not find FFmpeg. Put ffmpeg.exe beside the app or on PATH." -f $ffmpeg.Path)
    }

    if ($ffmpeg) {
        $encoders.FfmpegPath = $ffmpeg.Path
        $encoders.FfmpegSource = $ffmpeg.Source
        try {
            $versionLine = & $ffmpeg.Path -hide_banner -version 2>$null | Select-Object -First 1
            $encoders.Version = [string]$versionLine
        } catch {
            $encoders.Version = "version query failed: $($_.Exception.Message)"
        }
        try {
            $raw = & $ffmpeg.Path -hide_banner -encoders 2>$null
            # Same parse as crates/ferrous-encode/src/probe.rs: table starts after the dashes,
            # each row's first field is six flag characters.
            $inTable = $false
            $listed = [System.Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
            foreach ($line in $raw) {
                if ($line.TrimStart().StartsWith('------')) { $inTable = $true; continue }
                if (-not $inTable) { continue }
                $parts = $line.Trim() -split '\s+'
                if ($parts.Count -lt 2) { continue }
                if ($parts[0].Length -eq 6) { [void]$listed.Add($parts[1]) }
            }
            $encoders.Listed = @($listed | Sort-Object)
            $encoders.Catalog = @($encoderCatalog | ForEach-Object {
                    [ordered]@{
                        Name    = $_.Name
                        Codec   = $_.Codec
                        Vendor  = $_.Vendor
                        Listed  = $listed.Contains($_.Name)
                    }
                })
        } catch {
            $encoders.Error = "ffmpeg -encoders failed: $($_.Exception.Message)"
        }
    } else {
        Add-Attention 'FFmpeg was not found in the app search path (beside the exe, exe\ffmpeg\bin, PATH); encoder checks were skipped.'
    }

    $smiResult = if ($script:nvidiaInfo) { $script:nvidiaInfo } else { Get-NvidiaInfo }
    $encoders.NvidiaSmi = $smiResult.Path
    $encoders.NvidiaGpus = @($smiResult.Gpus)
} catch {
    $encoders.Error = $_.Exception.Message
}

$nvencListed = @($encoders.Catalog | Where-Object { $_.Vendor -eq 'NVIDIA NVENC' -and $_.Listed } | ForEach-Object { $_.Name })
$amfListed = @($encoders.Catalog | Where-Object { $_.Vendor -eq 'AMD AMF' -and $_.Listed } | ForEach-Object { $_.Name })
$qsvListed = @($encoders.Catalog | Where-Object { $_.Vendor -eq 'Intel Quick Sync' -and $_.Listed } | ForEach-Object { $_.Name })
$softwareListed = @($encoders.Catalog | Where-Object { $_.Vendor -eq 'Software (CPU)' -and $_.Listed } | ForEach-Object { $_.Name })

# ---------------------------------------------------------------------------
# 5. Audio
# ---------------------------------------------------------------------------

$audio = [ordered]@{ Render = $null; Capture = $null; Error = '' }
try {
    if (-not $interop) { throw 'interop type failed to load' }
    $render = [FerrousHwReport.Audio]::Default(0)
    $capture = [FerrousHwReport.Audio]::Default(1)
    $audio.Render = [ordered]@{ Name = $render.Name; Format = $render.Format; Id = $render.Id; Error = $render.Error }
    $audio.Capture = [ordered]@{ Name = $capture.Name; Format = $capture.Format; Id = $capture.Id; Error = $capture.Error }
    if ($render.Error) { Add-Attention "Default output device: $($render.Error)" }
    if ($capture.Error) { Add-Attention "Default input device: $($capture.Error)" }
} catch {
    $audio.Error = $_.Exception.Message
    Add-Attention "Audio endpoints unavailable: $($_.Exception.Message)"
}

# ---------------------------------------------------------------------------
# 6. App (executable, staged files, log)
# ---------------------------------------------------------------------------

$app = [ordered]@{
    ExePath = ''; ExeSource = ''; ExeSha256 = ''; ExeVersion = ''; ExeProductVersion = ''
    ExeSize = $null; ExeModified = ''; PackageDir = ''; StagedFiles = @()
    StagedBytes = $null; MissingCoreFiles = @(); MissingOptionalFiles = @()
    LogPath = ''; LogExists = $false; LogSize = $null; LogModified = ''; LogAge = ''
    LogCandidates = @(); ConfigDir = $ConfigDir; ConfigDirExists = $false; ProfileCount = 0
}

try {
    $chosen = $script:exeChoice
    if (-not $chosen) {
        Add-Attention "No packaged executable found (tried $(($exeCandidates | ForEach-Object { $_.Path }) -join ', ')); pass -Exe."
    } else {
        $app.ExePath = $chosen.Path
        $app.ExeSource = $chosen.Source
        $app.PackageDir = Split-Path -Parent $chosen.Path
        $item = Get-Item -LiteralPath $chosen.Path
        $app.ExeSize = $item.Length
        $app.ExeModified = $item.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss')
        $app.ExeVersion = $item.VersionInfo.FileVersion
        $app.ExeProductVersion = $item.VersionInfo.ProductVersion
        try { $app.ExeSha256 = (Get-FileHash -LiteralPath $chosen.Path -Algorithm SHA256).Hash } catch {
            Add-Attention "Could not hash $($chosen.Path): $($_.Exception.Message)"
        }

        $staged = @(Get-ChildItem -LiteralPath $app.PackageDir -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Extension -in @('.dll', '.exe') } |
            Sort-Object Name)
        $app.StagedFiles = @($staged | ForEach-Object {
                $hash = ''
                try { $hash = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash } catch { $hash = 'hash failed' }
                [ordered]@{
                    Name     = $_.Name
                    Size     = $_.Length
                    Sha256   = $hash
                    Modified = $_.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss')
                }
            })
        $app.StagedBytes = ($staged | Measure-Object -Property Length -Sum).Sum

        $names = @($app.StagedFiles | ForEach-Object { $_.Name })
        if ($script:payloadManifest -and
            ($names -contains [string]$script:payloadManifest.executable)) {
            # Every DLL/EXE the manifest lists: the FFI bridges, the virtual
            # camera, the OBS host, WebView2Loader, KDDW, the Qt runtime and the
            # Qt platform plugin. Optional feature bridges are not optional any
            # more: the manifest requires them, so a missing one is a finding.
            $missing = New-Object System.Collections.Generic.List[string]
            foreach ($entry in @($script:payloadManifest.files)) {
                if (@('dll', 'exe') -notcontains [string]$entry.kind) { continue }
                $path = Join-Path $app.PackageDir ([string]$entry.path -replace '/', '\')
                if (-not (Test-Path -LiteralPath $path)) {
                    $missing.Add([string]$entry.path)
                }
            }
            $app.MissingCoreFiles = @($missing.ToArray())
            $app.MissingOptionalFiles = @()
            if ($app.MissingCoreFiles.Count -gt 0) {
                Add-Attention ("Staged package is missing $($app.MissingCoreFiles -join ', ') " +
                    '(installer/payload.manifest.json); run tools/package-qt.ps1 before the session.')
            }
        }
    }

    $logCandidates = [System.Collections.Generic.List[string]]::new()
    if ($env:FERROUS_LOG_DIR) { $logCandidates.Add((Join-Path $env:FERROUS_LOG_DIR 'ferrous-studio.log')) }
    $logCandidates.Add((Join-Path $env:LOCALAPPDATA 'Ferrous\logs\ferrous-studio.log'))
    $logCandidates.Add((Join-Path $ConfigDir 'ferrous-studio.log'))
    $logCandidates.Add((Join-Path $env:LOCALAPPDATA 'Ferrous Studio\logs\ferrous-studio.log'))

    $seenLogs = @()
    foreach ($candidate in $logCandidates) {
        if ($seenLogs -contains $candidate) { continue }
        $seenLogs += $candidate
        if (Test-Path -LiteralPath $candidate) {
            $logItem = Get-Item -LiteralPath $candidate
            $app.LogCandidates = @($app.LogCandidates) + [ordered]@{
                Path     = $candidate
                Size     = $logItem.Length
                Modified = $logItem.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss')
            }
        }
    }
    $app.LogCandidates = @($app.LogCandidates)
    if ($app.LogCandidates.Count -gt 0) {
        $newest = $app.LogCandidates | Sort-Object { [datetime]$_.Modified } -Descending | Select-Object -First 1
        $app.LogPath = $newest.Path
        $app.LogExists = $true
        $app.LogSize = $newest.Size
        $app.LogModified = $newest.Modified
        $app.LogAge = Format-Age ([datetime]$newest.Modified)
        $logAge = (Get-Date) - [datetime]$newest.Modified
        if ($logAge.TotalDays -gt 7) {
            Add-Attention "The newest Ferrous log is $($app.LogAge) ($($app.LogPath)); it does not describe this session yet."
        }
    } else {
        $app.LogExists = $false
        Add-Attention "No ferrous-studio.log found (checked FERROUS_LOG_DIR, %LOCALAPPDATA%\Ferrous\logs, and $ConfigDir); start the packaged app once before the session."
    }

    $app.ConfigDir = $ConfigDir
    $app.ConfigDirExists = Test-Path -LiteralPath $ConfigDir
    $profileDir = Join-Path $ConfigDir 'profiles'
    if (Test-Path -LiteralPath $profileDir) {
        $app.ProfileCount = @(Get-ChildItem -LiteralPath $profileDir -Filter '*.json' -File -ErrorAction SilentlyContinue).Count
    }
} catch {
    $app.Error = $_.Exception.Message
    Add-Attention "App inventory incomplete: $($_.Exception.Message)"
}

# ---------------------------------------------------------------------------
# 7. Flags
# ---------------------------------------------------------------------------

$evidenceFlags = @(
    'FERROUS_STARTUP_LOG', 'FERROUS_PERF_LOG', 'FERROUS_GPU_STATS', 'FERROUS_CAPTURE_STATS'
    'FERROUS_LOG_DIR', 'FERROUS_CONFIG_DIR', 'FERROUS_CAPTURE_HOLD_DXGI', 'FERROUS_CAPTURE_SDR'
    'FERROUS_NO_DAMAGE', 'FERROUS_DAMAGE_DEBUG', 'FERROUS_NO_STATIC_PREFIX', 'FERROUS_ENCODER_SLOT_SHARED'
    'FERROUS_NVENC_BREF', 'FERROUS_FORCE_GPU', 'FERROUS_FFMPEG_MEDIA', 'FERROUS_FFMPEG_CAMERA'
    'FERROUS_BROWSER_JPEG_QUALITY', 'FERROUS_AUTOTUNE'
)

$flags = [ordered]@{ Process = @(); User = @(); Machine = @(); Evidence = @(); Note = '' }
try {
    $sources = @(
        @{ Name = 'Process'; Table = [Environment]::GetEnvironmentVariables('Process') }
        @{ Name = 'User'; Table = [Environment]::GetEnvironmentVariables('User') }
        @{ Name = 'Machine'; Table = [Environment]::GetEnvironmentVariables('Machine') }
    )
    foreach ($source in $sources) {
        $entries = @($source.Table.GetEnumerator() |
            Where-Object { $_.Key -like 'FERROUS_*' } |
            Sort-Object Key |
            ForEach-Object {
                [pscustomobject]@{ Name = $_.Key; Value = [string]$_.Value; Scope = $source.Name }
            })
        $flags[$source.Name] = @($entries)
    }
    $flags.Evidence = @($evidenceFlags | Sort-Object -Unique | ForEach-Object {
            $name = $_
            $match = @(@($flags.Process) + @($flags.User) + @($flags.Machine) |
                Where-Object { $_.Name -eq $name }) | Select-Object -First 1
            [pscustomobject]@{
                Name  = $name
                Set   = [bool]$match
                Value = if ($match) { $match.Value } else { '' }
                Scope = if ($match) { $match.Scope } else { '' }
            }
        })
    $flags.Note = 'Process scope is inherited from the shell that ran this report; a flag set only in the shell that launches the app is not visible here.'
} catch {
    $flags.Error = $_.Exception.Message
}

# ---------------------------------------------------------------------------
# 8. Verdict
# ---------------------------------------------------------------------------

$maxRefresh = (@($displays | ForEach-Object { [int]$_.RefreshHz }) | Measure-Object -Maximum).Maximum
$scaleList = @($displays | Where-Object { $null -ne $_.ScalePercent } | ForEach-Object { $_.ScalePercent } | Sort-Object -Unique)
$hdrDisplays = @($displays | Where-Object { $_.Hdr })
$verdict = [System.Collections.Generic.List[object]]::new()

$verdict.Add([ordered]@{
        Check  = 'HDR present'
        Ok     = ($hdrDisplays.Count -gt 0)
        Result = if ($hdrDisplays.Count -gt 0) {
            ($hdrDisplays | ForEach-Object {
                    "$($_.Device) $($_.Monitor) ($($_.BitsPerChannel)-bit, SDR white $($_.SdrWhiteNits) nits)"
                }) -join '; '
        } else { 'no display is in HDR' }
    })
$verdict.Add([ordered]@{
        Check  = 'Mixed DPI'
        Ok     = ($scaleList.Count -le 1)
        Result = if ($scaleList.Count -le 1) { "no (all $($scaleList -join '%/')%)" } else { ($scaleList | ForEach-Object { "$_%" }) -join ', ' }
    })
$verdict.Add([ordered]@{
        Check  = 'Refresh >= 144 Hz'
        Ok     = ($maxRefresh -and $maxRefresh -ge 144)
        Result = if ($maxRefresh) {
            $fastest = $displays | Sort-Object { [int]$_.RefreshHz } -Descending | Select-Object -First 1
            "$maxRefresh Hz ($($fastest.Device) $($fastest.Width)x$($fastest.Height))"
        } else { 'no display mode read' }
    })
$verdict.Add([ordered]@{
        Check  = 'NVENC available'
        Ok     = ($nvencListed.Count -gt 0)
        Result = if ($nvencListed.Count -gt 0) { ($nvencListed -join ', ') } else { 'no *nvenc encoder listed' }
    })
$verdict.Add([ordered]@{
        Check  = 'FFmpeg found'
        Ok     = [bool]$encoders.FfmpegPath
        Result = if ($encoders.FfmpegPath) {
            "$($encoders.FfmpegPath) [$($encoders.FfmpegSource)]"
        } else { 'not found' }
    })
$verdict.Add([ordered]@{
        Check  = 'Log present'
        Ok     = [bool]$app.LogExists
        Result = if ($app.LogExists) { "$($app.LogPath) ($($app.LogAge))" } else { 'no ferrous-studio.log' }
    })
$verdict.Add([ordered]@{
        Check  = 'Packaged executable'
        Ok     = [bool]$app.ExePath
        Result = if ($app.ExePath) { "$($app.ExePath) [$($app.ExeSource)]" } else { 'not found' }
    })

foreach ($v in $verdict) {
    if (-not $v.Ok -and $v.Check -notin @('HDR present', 'Mixed DPI', 'Refresh >= 144 Hz', 'Packaged executable')) {
        Add-Attention "$($v.Check): $($v.Result)"
    }
}

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------

$hostName = if ($env:COMPUTERNAME) { $env:COMPUTERNAME } else { 'unknown' }
$stamp = (Get-Date).ToString('yyyyMMdd-HHmmss')
$safeHost = ($hostName -replace '[^\w.-]', '_')
if (-not (Test-Path -LiteralPath $OutDir)) { New-Item -ItemType Directory -Path $OutDir -Force | Out-Null }
$OutDir = [IO.Path]::GetFullPath($OutDir)
$baseName = "hardware-report-$safeHost-$stamp"
$mdPath = Join-Path $OutDir "$baseName.md"
$jsonPath = Join-Path $OutDir "$baseName.json"

$connectionName = {
    param($tech)
    switch ($tech) {
        0 { 'VGA' }
        1 { 'S-Video' }
        2 { 'Composite' }
        3 { 'Component' }
        4 { 'DVI' }
        5 { 'HDMI' }
        6 { 'LVDS' }
        8 { 'D-Jpn' }
        9 { 'SDI' }
        10 { 'DisplayPort' }
        11 { 'DisplayPort (embedded)' }
        12 { 'UDI' }
        13 { 'UDI (embedded)' }
        14 { 'SDTV dongle' }
        15 { 'Miracast' }
        16 { 'Indirect wired' }
        17 { 'Indirect virtual' }
        18 { 'DisplayPort over USB-C' }
        4294967295 { 'other' }
        2147483648 { 'Internal panel' }
        default { "technology $tech" }
    }
}
$escape = { param($text) ([string]$text) -replace '\|', '\|' }
$value = { param($v) if ($null -eq $v -or $v -eq '') { '-' } else { [string]$v } }

$md = [System.Collections.Generic.List[string]]::new()
$md.Add('# Ferrous Studio hardware report')
$md.Add('')
$md.Add(('Host **{0}**  ·  generated {1}  ·  `tools/hardware-report.ps1` (read-only)' -f
        $hostName, (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')))
$md.Add('')
if ($script:attention.Count -gt 0) {
    $md.Add('## ATTENTION')
    $md.Add('')
    foreach ($item in $script:attention) { $md.Add("- $item") }
    $md.Add('')
} else {
    $md.Add('No attention items: the machine matches the validation-day baseline.')
    $md.Add('')
}

# 1 System
$md.Add('## 1. System')
$md.Add('')
$md.Add('| Item | Value |')
$md.Add('|---|---|')
$md.Add("| Computer | $(& $value $system.ComputerName) |")
$md.Add("| Windows | $(& $value $system.OsCaption) $(& $value $system.OsVersion) build $(& $value $system.OsBuild).$(& $value $system.OsBuildRevision) ($(& $value $system.OsDisplayVersion)) |")
$md.Add("| Architecture | $(& $value $system.OsArchitecture) |")
$md.Add("| Last boot | $(& $value $system.LastBoot) |")
$md.Add("| CPU | $(& $value $system.CpuName) |")
$md.Add("| Cores / threads | $(& $value $system.CpuCores) / $(& $value $system.CpuLogical) |")
$md.Add("| CPU clock / L3 | $(& $value $system.CpuMaxClockMHz) MHz / $(& $value $system.CpuL3KB) KB |")
$md.Add("| CPU packages / visible processors | $(& $value $system.CpuPackages) package(s) / $(& $value $system.ProcessorsVisible); socket $(& $value $system.CpuSocket) |")
$md.Add("| Affinity mask (this process) | $(& $value $system.CpuAffinityMask) = $(& $value $system.CpuAffinityCores) cores — $(& $value $system.CpuAffinityNote) |")
$md.Add("| RAM | $(& $value $system.RamTotalGiB) GiB |")
$md.Add("| Board | $(& $value $system.Board) |")
$md.Add("| BIOS | $(& $value $system.Bios) ($(& $value $system.BiosDate)) |")
$md.Add('')
if (@($system.RamModules).Count -gt 0) {
    $md.Add('| RAM module | Slot | Size | Speed |')
    $md.Add('|---|---|---|---|')
    foreach ($m in $system.RamModules) {
        $md.Add(("| {0} | {1} | {2} GiB | {3} MT/s (configured {4}) |" -f
                (& $escape $m.Part), (& $escape $m.Slot), (& $value $m.SizeGiB), (& $value $m.SpeedMTps), (& $value $m.Configured)))
    }
    $md.Add('')
}
if ($system.Error) { $md.Add("_System probe error: $($system.Error)_"); $md.Add('') }

# 2 GPU
$md.Add('## 2. GPU')
$md.Add('')
$md.Add('| Adapter | Driver | VRAM | Status |')
$md.Add('|---|---|---|---|')
foreach ($a in $gpu.Adapters) {
    $vram = if ($a.VramBytes) { "$(Format-Bytes $a.VramBytes) ($($a.VramSource))" } else { 'unknown' }
    $md.Add(("| {0} | {1} ({2}) | {3} | {4} |" -f
            (& $escape $a.Name), (& $value $a.DriverVersion), (& $value $a.DriverDate),
            $vram, (& $value $a.Status)))
}
$md.Add('')
$md.Add("- App renderer: **$(& $value $gpu.Renderer)** — source: $(& $value $gpu.RendererSource)")
$md.Add("- DirectX feature level: **$(& $value $gpu.FeatureLevel)** (one transient D3D11 device on the default adapter, released immediately)")
if (@($gpu.Adapters).Count -gt 1) {
    $md.Add('- More than one adapter: confirm the app picked the intended one (log line `GPU compositor on ...`).')
}
if (@($gpu.HdrEnabled).Count -gt 0) {
    $md.Add("- HDR active on: $((@($gpu.HdrEnabled)) -join ', ')")
} else {
    $md.Add('- HDR active on: none')
}
if ($gpu.HdrError) { $md.Add("- HDR query error: $($gpu.HdrError)") }
$md.Add('')

# 3 Displays
$md.Add('## 3. Displays')
$md.Add('')
$md.Add('| Display | Monitor | Mode | Refresh | DPI | HDR | Primary | Position | Connection |')
$md.Add('|---|---|---|---|---|---|---|---|---|')
foreach ($d in $displays) {
    $hdr = if ($d.Hdr) {
        "on ($($d.BitsPerChannel)-bit, white $($d.SdrWhiteNits) nits)"
    } elseif ($d.HdrSupported) { 'supported, off' } else { 'no' }
    $md.Add(("| {0} | {1} | {2}x{3} {4}-bit | {5} Hz | {6} | {7} | {8} | {9},{10} | {11} |" -f
            $d.Device, (& $escape $d.Monitor), $d.Width, $d.Height, $d.BitsPerPixel,
            $d.RefreshHz, $(if ($d.ScalePercent) { "$($d.ScalePercent)% ($($d.Dpi) dpi)" } else { 'unknown' }),
            $hdr, $(if ($d.Primary) { 'yes' } else { 'no' }), $d.X, $d.Y, (& $connectionName $d.Connection)))
}
$md.Add('')
$leftToRight = @($displays | Sort-Object { [int]$_.X }, { [int]$_.Y } | ForEach-Object {
        "$($_.Device) $($_.Width)x$($_.Height)@$($_.ScalePercent)%$(if ($_.Primary) { ' (primary)' })"
    })
if ($leftToRight.Count -gt 0) {
    $md.Add("- Arrangement, left to right: $(($leftToRight) -join ' -> ')")
}
if ($script:displayScales.Count -gt 1) {
    $md.Add("- **Mixed DPI:** scales $((@($script:displayScales) | ForEach-Object { "$_%" }) -join ', '). Window moves between monitors exercise the highest-risk visual case; record any clipping or blurring against the display names above.")
} else {
    $uniform = if ($script:displayScales.Count -eq 1) { " ($(@($script:displayScales)[0])%)" } else { '' }
    $md.Add("- DPI: uniform across displays$uniform")
}
$md.Add('')

# 4 Encoders
$md.Add('## 4. Encoders')
$md.Add('')
$md.Add("| Item | Value |")
$md.Add('|---|---|')
$md.Add("| FFmpeg | $(& $value $encoders.FfmpegPath) |")
$md.Add("| FFmpeg found via | $(& $value $encoders.FfmpegSource) |")
$md.Add("| Configured path (profile) | $(& $value $encoders.ConfiguredPath) |")
$md.Add("| Version | $(& $value $encoders.Version) |")
$md.Add("| NVENC (catalog, listed) | $(& $value ($nvencListed -join ', ')) |")
$md.Add("| AMF (catalog, listed) | $(& $value ($amfListed -join ', ')) |")
$md.Add("| Quick Sync (catalog, listed) | $(& $value ($qsvListed -join ', ')) |")
$md.Add("| Software (catalog, listed) | $(& $value ($softwareListed -join ', ')) |")
$md.Add("| nvidia-smi | $(& $value $encoders.NvidiaSmi) |")
$md.Add("| Working encoders | $(& $value $encoders.WorkingTest) |")
$md.Add('')
if (@($encoders.NvidiaGpus).Count -gt 0) {
    $md.Add('| nvidia-smi GPU | Driver | VRAM total | VRAM used |')
    $md.Add('|---|---|---|---|')
    foreach ($g in $encoders.NvidiaGpus) {
        $md.Add(("| {0} | {1} | {2} | {3} |" -f (& $escape $g.Name), (& $value $g.Driver), (& $value $g.Vram), (& $value $g.Used)))
    }
    $md.Add('')
}
if (@($encoders.Catalog).Count -gt 0) {
    $md.Add('| Encoder | Codec | Vendor | Listed by FFmpeg |')
    $md.Add('|---|---|---|---|')
    foreach ($e in $encoders.Catalog) {
        $md.Add(("| `{0}` | {1} | {2} | {3} |" -f $e.Name, $e.Codec, $e.Vendor, $(if ($e.Listed) { 'yes' } else { 'no' })))
    }
    $md.Add('')
    $md.Add(("_{0} encoder name(s) in the FFmpeg build; {1} match the app catalog. A listed hardware encoder can still fail to start (no session, no hardware); the app test-encodes each one before offering it._" -f
            @($encoders.Listed).Count, @($encoders.Catalog | Where-Object { $_.Listed }).Count))
    $md.Add('')
}
if ($encoders.Error) { $md.Add("_Encoder probe error: $($encoders.Error)_"); $md.Add('') }

# 5 Audio
$md.Add('## 5. Audio')
$md.Add('')
$md.Add('| Endpoint | Device | Format |')
$md.Add('|---|---|---|')
foreach ($pair in @(@{ Label = 'Output (default)'; Endpoint = $audio.Render }, @{ Label = 'Input (default)'; Endpoint = $audio.Capture })) {
    $ep = $pair.Endpoint
    $name = if ($ep -and $ep.Name) { $ep.Name } elseif ($ep -and $ep.Error) { "unavailable ($($ep.Error))" } else { 'unavailable' }
    $fmt = if ($ep -and $ep.Format) { $ep.Format } else { '-' }
    $md.Add("| $($pair.Label) | $(& $escape $name) | $fmt |")
}
$md.Add('')
if ($audio.Render -and $audio.Render.Id) { $md.Add("- Output endpoint id: ``$($audio.Render.Id)``") }
if ($audio.Capture -and $audio.Capture.Id) { $md.Add("- Input endpoint id: ``$($audio.Capture.Id)``") }
$md.Add('')

# 6 App
$md.Add('## 6. App')
$md.Add('')
$md.Add('| Item | Value |')
$md.Add('|---|---|')
$shaText = if ($app.ExeSha256) { '`' + $app.ExeSha256 + '`' } else { '-' }
$logState = if ($app.LogExists) {
    '{0}, {1}, {2}' -f (Format-Bytes $app.LogSize), $app.LogModified, $app.LogAge
} else { 'missing' }
$md.Add("| Executable | $(& $value $app.ExePath) |")
$md.Add("| Chosen from | $(& $value $app.ExeSource) |")
$fileVersion = if ($app.ExeVersion) { $app.ExeVersion } else { 'none embedded' }
$productVersion = if ($app.ExeProductVersion) { $app.ExeProductVersion } else { 'none embedded' }
$md.Add("| File version | $fileVersion (product $productVersion) |")
$md.Add("| Size / modified | $(if ($app.ExeSize) { Format-Bytes $app.ExeSize } else { '-' }) / $(& $value $app.ExeModified) |")
$md.Add("| SHA-256 | $shaText |")
$md.Add("| Package folder | $(& $value $app.PackageDir) |")
$md.Add("| Log file | $(& $value $app.LogPath) |")
$md.Add("| Log state | $logState |")
$md.Add("| Config folder | $(& $value $app.ConfigDir) ($(if ($app.ConfigDirExists) { 'exists' } else { 'missing' }), $($app.ProfileCount) profile file(s)) |")
$md.Add('')
if (@($app.StagedFiles).Count -gt 0) {
    $md.Add("Staged files next to the executable ($(@($app.StagedFiles).Count) DLL/EXE, $(Format-Bytes $app.StagedBytes)); SHA-256 is the first 16 hex characters here, full value in the JSON.")
    $md.Add('')
    $md.Add('| File | Size | SHA-256 (16) |')
    $md.Add('|---|---|---|')
    foreach ($f in $app.StagedFiles) {
        $shortHash = if ($f.Sha256 -and $f.Sha256.Length -ge 16) { $f.Sha256.Substring(0, 16) } else { $f.Sha256 }
        $md.Add(("| {0} | {1} | ``{2}`` |" -f (& $escape $f.Name), (Format-Bytes $f.Size), $shortHash))
    }
    $md.Add('')
}
if (@($app.MissingOptionalFiles).Count -gt 0) {
    $md.Add("_Optional FFI DLLs not staged: $((@($app.MissingOptionalFiles)) -join ', ') (fine for a build older than those features; note it before filing a dock/plugin failure)._")
    $md.Add('')
}
if (@($app.LogCandidates).Count -gt 1) {
    $md.Add('| Log candidate | Size | Modified |')
    $md.Add('|---|---|---|')
    foreach ($l in $app.LogCandidates) {
        $md.Add(("| {0} | {1} | {2} |" -f (& $escape $l.Path), (Format-Bytes $l.Size), $l.Modified))
    }
    $md.Add('')
}
if ($app.Error) { $md.Add("_App probe error: $($app.Error)_"); $md.Add('') }

# 7 Flags
$md.Add('## 7. Flags')
$md.Add('')
$setEvidence = @($flags.Evidence | Where-Object { $_.Set })
$unsetEvidence = @($flags.Evidence | Where-Object { -not $_.Set } | ForEach-Object { $_.Name })
if ($setEvidence.Count -gt 0) {
    $md.Add('| Flag | Value | Scope |')
    $md.Add('|---|---|---|')
    foreach ($f in $setEvidence) {
        $md.Add(("| {0} | {1} | {2} |" -f $f.Name, (& $escape $f.Value), (& $value $f.Scope)))
    }
    $md.Add('')
} else {
    $md.Add('No evidence flag is set in the process, user or machine environment.')
    $md.Add('')
}
if ($unsetEvidence.Count -gt 0) {
    $md.Add("Not set: $(($unsetEvidence) -join ', ')")
    $md.Add('')
}
$extraFlags = @(@($flags.Process) + @($flags.User) + @($flags.Machine) |
    Where-Object { $_.Name -notin $evidenceFlags } |
    Group-Object Name |
    ForEach-Object { $_.Group[0] } |
    Sort-Object Name)
if ($extraFlags.Count -gt 0) {
    $md.Add('Other FERROUS_* variables set:')
    $md.Add('')
    foreach ($f in $extraFlags) { $md.Add(("- ``$($f.Name)=$($f.Value)`` ($($f.Scope))")) }
    $md.Add('')
}
$md.Add("_$($flags.Note)_")
$md.Add('')

# 8 Verdict
$md.Add('## 8. Verdict')
$md.Add('')
$md.Add('| Check | Result |')
$md.Add('|---|---|')
foreach ($v in $verdict) {
    $mark = if ($v.Ok) { 'ok' } else { 'ATTENTION' }
    $md.Add(("| {0} | {1} — {2} |" -f $v.Check, $mark, (& $escape $v.Result)))
}
$md.Add('')
if ($script:attention.Count -gt 0) {
    $md.Add('### ATTENTION')
    $md.Add('')
    foreach ($item in $script:attention) { $md.Add("- $item") }
    $md.Add('')
}
$md.Add('---')
$md.Add('')
$md.Add(('Generated in {0:N1} s. Read-only: no setting was changed, nothing was captured or rendered. Paired JSON: `{1}`.' -f
        ((Get-Date) - $started).TotalSeconds, (Split-Path -Leaf $jsonPath)))

$report = [ordered]@{
    generatedAt  = (Get-Date).ToString('o')
    host         = $hostName
    user         = $env:USERNAME
    script       = 'tools/hardware-report.ps1'
    readOnly     = $true
    elapsedSec   = [math]::Round(((Get-Date) - $started).TotalSeconds, 2)
    system       = $system
    gpu          = $gpu
    displays     = $displays
    encoders     = $encoders
    audio        = $audio
    app          = $app
    flags        = $flags
    verdict      = $verdict
    attention    = @($script:attention)
}

try {
    Set-Content -LiteralPath $mdPath -Value ($md -join [Environment]::NewLine) -Encoding utf8
    $json = $report | ConvertTo-Json -Depth 10
    Set-Content -LiteralPath $jsonPath -Value $json -Encoding utf8
} catch {
    Write-Host "Could not write the report: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}

$elapsed = ((Get-Date) - $started).TotalSeconds
Write-Host ''
Write-Host ('Hardware report ({0:N1} s, read-only)' -f $elapsed)
Write-Host "  markdown : $mdPath"
Write-Host "  json     : $jsonPath"
Write-Host ''
Write-Host ("  System   : {0} build {1}.{2}" -f $system.OsCaption, $system.OsBuild, $system.OsBuildRevision)
Write-Host ("  CPU/RAM  : {0} / {1} GiB" -f $system.CpuName, $system.RamTotalGiB)
Write-Host ("  GPU      : {0} (renderer: {1}, FL {2})" -f
    (($gpu.Adapters | ForEach-Object { $_.Name }) -join ' + '), $gpu.Renderer, $gpu.FeatureLevel)
Write-Host ("  Displays : {0}" -f (($displays | ForEach-Object {
                "$($_.Device) $($_.Width)x$($_.Height)@$($_.RefreshHz)Hz $($_.ScalePercent)%$(if ($_.Hdr) { ' HDR' } else { '' })"
            }) -join ' | '))
Write-Host ("  Encoders : {0}" -f $(if ($nvencListed.Count -gt 0) { "NVENC $($nvencListed -join ', ')" } else { 'no NVENC' }))
Write-Host ("  Audio    : {0}" -f $audio.Render.Name)
Write-Host ''
if ($script:attention.Count -gt 0) {
    Write-Host 'ATTENTION:' -ForegroundColor Yellow
    foreach ($item in $script:attention) { Write-Host "  - $item" }
} else {
    Write-Host 'ATTENTION: none - the machine matches the validation-day baseline.' -ForegroundColor Green
}
Write-Host ''
exit 0
