//! GPU scheduling and capture diagnostics (read-only).
//!
//! Nothing here changes a setting: it only reads what the machine and the process are already
//! using, so a bug report can answer "is HAGS on?", "which driver?", "which adapter?", "what
//! GPU scheduling class did we actually get?" and "are capture and compositor on the same GPU?".
//!
//! - HAGS: the `HwSchMode` registry value when it exists, else the adapter's WDDM 2.7 caps
//!   (`HwSchSupported` / `HwSchEnabled` / `HwSchEnabledByDefault`), which is what OBS reads.
//! - Identity: `nvidia-smi` (NVML's own tool) first, then DXGI (`IDXGIAdapter::GetDesc1` and the
//!   UMD file version from `CheckInterfaceSupport`).
//! - Priorities: the Windows process class and current-thread priority, the granted WDDM GPU
//!   scheduling class (`D3DKMTGetProcessSchedulingPriorityClass`), and the MMCSS `GPU Priority`
//!   value (reported, never set: Microsoft documents it as unused).
//! - NVENC: the session count from NVML (via the existing [`crate::nvml`] wrapper); the driver
//!   does not expose a session limit, so that field stays `None` instead of guessing.
//! - Cross-adapter: the caller supplies the two LUIDs it knows (see [`CrossAdapter`]).
//!
//! Every Windows query is best effort: a failure leaves the field `None` (or empty), needs no
//! administrator rights, and never fails [`GpuDiagnostics::collect`].

use std::fmt::Write as _;

/// Where a reported value came from, so the report can say measured vs inferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measured {
    /// A Windows registry value.
    Registry,
    /// The graphics adapter's WDDM capabilities (D3DKMT).
    AdapterCaps,
    /// NVIDIA's driver: NVML or `nvidia-smi`.
    Nvidia,
    /// DXGI.
    Dxgi,
    /// A Windows process/thread API.
    Process,
}

impl Measured {
    pub fn label(self) -> &'static str {
        match self {
            Measured::Registry => "registry",
            Measured::AdapterCaps => "adapter caps",
            Measured::Nvidia => "nvidia-smi",
            Measured::Dxgi => "DXGI",
            Measured::Process => "process",
        }
    }
}

/// Hardware-accelerated GPU scheduling (HAGS) as the registry or the driver reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hags {
    pub enabled: bool,
    /// Whether the driver supports HAGS (`None` when the registry supplied the value).
    pub supported: Option<bool>,
    /// Whether the driver enables HAGS by default (`None` when unknown).
    pub enabled_by_default: Option<bool>,
}

impl Hags {
    fn describe(self) -> String {
        let mut out = if self.enabled {
            "enabled".to_string()
        } else {
            "disabled".to_string()
        };
        if let Some(supported) = self.supported {
            out.push_str(if supported {
                ", driver-supported"
            } else {
                ", driver-unsupported"
            });
        }
        if let Some(default) = self.enabled_by_default {
            out.push_str(if default {
                ", default on"
            } else {
                ", default off"
            });
        }
        out
    }
}

/// Interprets the `HwSchMode` registry value: `1` is off and `2` is on. Anything else (including
/// a missing value) is unknown.
pub fn parse_hwsch_mode(value: Option<u32>) -> Option<Hags> {
    match value? {
        1 => Some(Hags {
            enabled: false,
            supported: None,
            enabled_by_default: None,
        }),
        2 => Some(Hags {
            enabled: true,
            supported: None,
            enabled_by_default: None,
        }),
        _ => None,
    }
}

/// The documented range of the MMCSS `GPU Priority` value is 0–31; outside it the value is
/// reported as unknown rather than printed as if it meant something.
pub fn parse_mmcss_gpu_priority(value: Option<u32>) -> Option<u32> {
    value.filter(|v| *v <= 31)
}

/// First GPU of `nvidia-smi --query-gpu=name,driver_version --format=csv,noheader`:
/// `"NVIDIA GeForce RTX 4070 Ti SUPER, 621.01"` -> `("NVIDIA GeForce RTX 4070 Ti SUPER", "621.01")`.
pub fn parse_smi_identity(text: &str) -> Option<(String, String)> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut fields = line.split(',').map(str::trim);
    let name = fields.next().filter(|f| !f.is_empty())?;
    let driver = fields.next().filter(|f| !f.is_empty())?;
    Some((name.to_string(), driver.to_string()))
}

/// Decodes the UMD file version from `IDXGIAdapter::CheckInterfaceSupport`:
/// `aa.bb.ccccc.ddddd` from the four 16-bit halves, the way OBS prints it.
pub fn decode_umd_version(version: i64) -> [u16; 4] {
    let v = version as u64;
    [
        ((v >> 48) & 0xffff) as u16,
        ((v >> 32) & 0xffff) as u16,
        ((v >> 16) & 0xffff) as u16,
        (v & 0xffff) as u16,
    ]
}

/// [`decode_umd_version`] as a dotted string, e.g. `31.0.15.4680`.
pub fn format_umd_version(version: i64) -> String {
    let [a, b, c, d] = decode_umd_version(version);
    format!("{a}.{b}.{c}.{d}")
}

/// The Windows CPU process priority class (`GetPriorityClass`).
pub fn process_priority_class_name(value: u32) -> Option<&'static str> {
    Some(match value {
        0x40 => "idle",
        0x4000 => "below normal",
        0x20 => "normal",
        0x8000 => "above normal",
        0x80 => "high",
        0x100 => "realtime",
        _ => return None,
    })
}

/// The current thread's priority relative to its class (`GetThreadPriority`).
pub fn thread_priority_name(value: i32) -> Option<&'static str> {
    Some(match value {
        -15 => "idle",
        -2 => "lowest",
        -1 => "below normal",
        0 => "normal",
        1 => "above normal",
        2 => "highest",
        15 => "time critical",
        _ => return None,
    })
}

/// The WDDM GPU scheduling class a process was granted
/// (`D3DKMTGetProcessSchedulingPriorityClass`).
pub fn gpu_priority_class_name(value: u32) -> Option<&'static str> {
    Some(match value {
        0 => "idle",
        1 => "below normal",
        2 => "normal",
        3 => "above normal",
        4 => "high",
        5 => "realtime",
        _ => return None,
    })
}

/// The capture and compositor adapters, supplied by the caller because only it knows both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CrossAdapter {
    /// The adapter Windows Graphics Capture delivers frames from.
    pub capture_luid: Option<i64>,
    /// The adapter Ferrous' compositor draws on.
    pub compositor_luid: Option<i64>,
}

impl CrossAdapter {
    /// `Some(true)` when both LUIDs are known and differ (shared textures cannot cross adapters,
    /// so the compositor falls back to CPU frames); `None` when either is unknown.
    pub fn differs(self) -> Option<bool> {
        Some(self.capture_luid? != self.compositor_luid?)
    }
}

/// One DXGI adapter, with its LUID packed the way the compositor and shared frames pack it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdapterInfo {
    pub name: String,
    pub luid: i64,
    pub dedicated_vram: u64,
    /// The adapter driver's UMD file version, when DXGI reports it.
    pub driver_version: Option<String>,
}

/// A read-only snapshot of GPU scheduling and capture state.
#[derive(Clone, Debug, Default)]
pub struct GpuDiagnostics {
    pub gpu_name: Option<String>,
    pub gpu_name_source: Option<Measured>,
    pub driver_version: Option<String>,
    pub driver_version_source: Option<Measured>,
    pub hags: Option<Hags>,
    pub hags_source: Option<Measured>,
    /// The raw `HwSchMode` registry value when it exists (absent is normal when the OS default
    /// applies; the adapter caps then supply the state).
    pub hwsch_mode: Option<u32>,
    pub adapters: Vec<AdapterInfo>,
    /// The Windows CPU process priority class (not the GPU class).
    pub process_priority_class: Option<String>,
    /// The priority of the thread that collected this snapshot.
    pub thread_priority: Option<String>,
    /// The GPU scheduling class the process was actually granted.
    pub gpu_priority_class: Option<String>,
    /// MMCSS `GPU Priority` under `...\SystemProfile\Tasks\Games`, when present.
    pub mmcss_gpu_priority: Option<u32>,
    pub elevated: Option<bool>,
    /// Active NVENC sessions on the card (Ferrous' and other programs').
    pub nvenc_sessions: Option<u32>,
    /// The NVENC session limit; always `None` because neither NVML nor `nvidia-smi` exposes it.
    pub nvenc_session_limit: Option<u32>,
    pub cross_adapter: CrossAdapter,
}

impl GpuDiagnostics {
    /// Reads the snapshot, with no adapter LUIDs supplied.
    pub fn collect() -> Self {
        Self::collect_with(CrossAdapter::default())
    }

    /// Reads the snapshot and records the adapter LUIDs the caller knows.
    pub fn collect_with(cross_adapter: CrossAdapter) -> Self {
        let mut diag = Self {
            cross_adapter,
            ..Default::default()
        };
        #[cfg(windows)]
        diag.collect_windows();
        diag
    }

    /// The GPU section of a diagnostics report (plain text).
    pub fn report(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "GPU");
        let _ = writeln!(
            out,
            "  Name: {}{}",
            self.gpu_name.as_deref().unwrap_or("unknown"),
            source_suffix(self.gpu_name_source)
        );
        let _ = writeln!(
            out,
            "  Driver: {}{}",
            self.driver_version.as_deref().unwrap_or("unknown"),
            source_suffix(self.driver_version_source)
        );
        let hags = match (&self.hags, self.hags_source) {
            (Some(hags), Some(source)) => format!("{} ({})", hags.describe(), source.label()),
            (Some(hags), None) => hags.describe(),
            (None, _) => {
                "unknown (HwSchMode not set and the adapter caps query failed)".to_string()
            }
        };
        let _ = writeln!(out, "  HAGS: {hags}");
        let _ = writeln!(
            out,
            "  HwSchMode: {}",
            self.hwsch_mode
                .map(|v| v.to_string())
                .unwrap_or_else(|| "not set".to_string())
        );
        let _ = writeln!(
            out,
            "  Process priority class: {}",
            self.process_priority_class.as_deref().unwrap_or("unknown")
        );
        let _ = writeln!(
            out,
            "  Current thread priority: {}",
            self.thread_priority.as_deref().unwrap_or("unknown")
        );
        let _ = writeln!(
            out,
            "  GPU scheduling class (granted): {}",
            self.gpu_priority_class
                .as_deref()
                .unwrap_or("unknown (D3DKMT query failed)")
        );
        let _ = writeln!(
            out,
            "  MMCSS \"GPU Priority\" (Tasks\\Games): {}",
            match self.mmcss_gpu_priority {
                Some(v) => format!("{v} (reported only; Windows documents it as unused)"),
                None => "not set".to_string(),
            }
        );
        let _ = writeln!(
            out,
            "  NVENC sessions: {} ({})",
            self.nvenc_sessions
                .map(|v| v.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            match self.nvenc_session_limit {
                Some(v) => format!("limit {v}"),
                None => "session limit not exposed by NVML/nvidia-smi".to_string(),
            }
        );
        let _ = writeln!(
            out,
            "  Administrator: {}",
            match self.elevated {
                Some(true) => "yes",
                Some(false) => "no",
                None => "unknown",
            }
        );
        if self.adapters.is_empty() {
            let _ = writeln!(out, "  Adapters: none enumerated");
        } else {
            let _ = writeln!(out, "  Adapters:");
            for a in &self.adapters {
                let _ = writeln!(
                    out,
                    "    {:#018x}: {} ({} MiB dedicated{})",
                    a.luid,
                    a.name,
                    a.dedicated_vram / (1024 * 1024),
                    match &a.driver_version {
                        Some(v) => format!(", driver {v}"),
                        None => String::new(),
                    }
                );
            }
        }
        let cross = match (
            self.cross_adapter.capture_luid,
            self.cross_adapter.compositor_luid,
        ) {
            (Some(capture), Some(compositor)) => format!(
                "capture {capture:#018x}, compositor {compositor:#018x}: {}",
                if capture == compositor {
                    "same adapter".to_string()
                } else {
                    "different adapters (shared textures cannot cross adapters)".to_string()
                }
            ),
            (Some(capture), None) => {
                format!("capture {capture:#018x}, compositor unknown")
            }
            (None, Some(compositor)) => format!("capture unknown, compositor {compositor:#018x}"),
            (None, None) => "unknown (neither LUID supplied)".to_string(),
        };
        let _ = writeln!(out, "  Cross-adapter: {cross}");
        out
    }
}

fn source_suffix(source: Option<Measured>) -> String {
    source
        .map(|s| format!(" ({})", s.label()))
        .unwrap_or_default()
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;

    use windows::core::{Interface, PCWSTR};
    use windows::Win32::Foundation::{HANDLE, LUID};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
    };
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, GetPriorityClass, GetThreadPriority,
    };

    const GRAPHICS_DRIVERS: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";
    const MMCSS_GAMES: &str =
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile\Tasks\Games";

    /// `KMTQAITYPE_WDDM_2_7_CAPS` from `d3dkmthk.h`.
    const KMTQAITYPE_WDDM_2_7_CAPS: u32 = 70;

    #[repr(C)]
    struct OpenAdapterFromLuid {
        adapter_luid: LUID,
        adapter: u32,
    }

    #[repr(C)]
    struct QueryAdapterInfo {
        adapter: u32,
        kind: u32,
        data: *mut c_void,
        size: u32,
    }

    #[repr(C)]
    struct CloseAdapter {
        adapter: u32,
    }

    /// `D3DKMT_WDDM_2_7_CAPS`: bit 0 supported, bit 1 enabled, bit 2 enabled by default.
    #[repr(C)]
    #[derive(Default)]
    struct Wddm27Caps {
        value: u32,
    }

    // D3DKMT is the display driver's user-mode API, exported by gdi32; these are the documented
    // entry points OBS uses to read HAGS state and the granted GPU scheduling class.
    #[link(name = "gdi32")]
    extern "system" {
        fn D3DKMTOpenAdapterFromLuid(open: *mut OpenAdapterFromLuid) -> i32;
        fn D3DKMTQueryAdapterInfo(query: *mut QueryAdapterInfo) -> i32;
        fn D3DKMTCloseAdapter(close: *mut CloseAdapter) -> i32;
        fn D3DKMTGetProcessSchedulingPriorityClass(process: HANDLE, class: *mut i32) -> i32;
    }

    pub(super) fn luid_value(luid: LUID) -> i64 {
        (i64::from(luid.HighPart) << 32) | i64::from(luid.LowPart)
    }

    fn reg_dword(path: &str, value: &str) -> Option<u32> {
        let path: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let value: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let mut data = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: both strings are NUL-terminated and outlive the call; the buffer is a u32 and
        // its size is passed. A missing value/key simply returns an error.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(path.as_ptr()),
                PCWSTR(value.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut data as *mut u32 as *mut c_void),
                Some(&mut size),
            )
        };
        (status == windows::Win32::Foundation::ERROR_SUCCESS
            && size == std::mem::size_of::<u32>() as u32)
            .then_some(data)
    }

    fn dxgi_driver_version(adapter: &IDXGIAdapter1) -> Option<String> {
        // SAFETY: a documented query on a live adapter; the UMD version is what OBS prints.
        unsafe {
            adapter
                .CheckInterfaceSupport(&IDXGIDevice::IID)
                .ok()
                .map(format_umd_version)
        }
    }

    fn dxgi_adapters() -> Vec<AdapterInfo> {
        // SAFETY: plain DXGI factory/adapter COM calls; every failure just stops the listing.
        unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for index in 0..16 {
                let Ok(adapter) = factory.EnumAdapters1(index) else {
                    break;
                };
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                let name = String::from_utf16_lossy(&desc.Description);
                let name = name.trim_end_matches('\0').trim();
                if name.is_empty() {
                    continue;
                }
                out.push(AdapterInfo {
                    name: name.to_string(),
                    luid: luid_value(desc.AdapterLuid),
                    dedicated_vram: desc.DedicatedVideoMemory as u64,
                    driver_version: dxgi_driver_version(&adapter),
                });
            }
            out
        }
    }

    /// HAGS from the adapter's WDDM 2.7 caps (what OBS reads). `None` on any failure, including
    /// Windows 10 before 2004, where HAGS does not exist.
    fn adapter_hags(luid: i64) -> Option<Hags> {
        let mut open = OpenAdapterFromLuid {
            adapter_luid: LUID {
                LowPart: luid as u32,
                HighPart: (luid >> 32) as i32,
            },
            adapter: 0,
        };
        // SAFETY: the structures match d3dkmthk.h and the adapter handle is closed below.
        unsafe {
            if D3DKMTOpenAdapterFromLuid(&mut open) < 0 || open.adapter == 0 {
                return None;
            }
            let mut caps = Wddm27Caps::default();
            let mut query = QueryAdapterInfo {
                adapter: open.adapter,
                kind: KMTQAITYPE_WDDM_2_7_CAPS,
                data: &mut caps as *mut Wddm27Caps as *mut c_void,
                size: std::mem::size_of::<Wddm27Caps>() as u32,
            };
            let status = D3DKMTQueryAdapterInfo(&mut query);
            let _ = D3DKMTCloseAdapter(&mut CloseAdapter {
                adapter: open.adapter,
            });
            if status < 0 {
                return None;
            }
            Some(Hags {
                enabled: caps.value & 0b010 != 0,
                supported: Some(caps.value & 0b001 != 0),
                enabled_by_default: Some(caps.value & 0b100 != 0),
            })
        }
    }

    fn granted_gpu_class() -> Option<String> {
        let mut class = -1i32;
        // SAFETY: read-only query for our own process; the handle needs no closing.
        let status =
            unsafe { D3DKMTGetProcessSchedulingPriorityClass(GetCurrentProcess(), &mut class) };
        if status < 0 || class < 0 {
            return None;
        }
        gpu_priority_class_name(class as u32).map(str::to_string)
    }

    fn process_class() -> Option<String> {
        // SAFETY: read-only query for our own process; the pseudo-handle needs no closing.
        let value = unsafe { GetPriorityClass(GetCurrentProcess()) };
        if value == 0 {
            return None;
        }
        let name = process_priority_class_name(value).unwrap_or("unknown");
        Some(format!("{name} (0x{value:x})"))
    }

    fn thread_priority() -> Option<String> {
        // SAFETY: read-only query for the calling thread; the pseudo-handle needs no closing.
        let value = unsafe { GetThreadPriority(GetCurrentThread()) };
        if value == i32::MAX {
            return None;
        }
        let name = thread_priority_name(value)
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        Some(format!("{value}{name}"))
    }

    /// `nvidia-smi`'s first GPU identity line, from wherever the driver installer put it.
    fn nvidia_smi_identity() -> Option<(String, String)> {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        for exe in [
            "nvidia-smi.exe",
            r"C:\Windows\System32\nvidia-smi.exe",
            r"C:\Program Files\NVIDIA Corporation\NVSMI\nvidia-smi.exe",
        ] {
            let Ok(output) = std::process::Command::new(exe)
                .args(["--query-gpu=name,driver_version", "--format=csv,noheader"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            else {
                continue;
            };
            if !output.status.success() {
                continue;
            }
            if let Some(found) = parse_smi_identity(&String::from_utf8_lossy(&output.stdout)) {
                return Some(found);
            }
        }
        None
    }

    impl GpuDiagnostics {
        pub(super) fn collect_windows(&mut self) {
            self.adapters = dxgi_adapters();

            if let Some((name, driver)) = nvidia_smi_identity() {
                self.gpu_name = Some(name);
                self.gpu_name_source = Some(Measured::Nvidia);
                self.driver_version = Some(driver);
                self.driver_version_source = Some(Measured::Nvidia);
            } else if let Some(adapter) = self.adapters.iter().max_by_key(|a| a.dedicated_vram) {
                self.gpu_name = Some(adapter.name.clone());
                self.gpu_name_source = Some(Measured::Dxgi);
                if let Some(version) = &adapter.driver_version {
                    self.driver_version = Some(version.clone());
                    self.driver_version_source = Some(Measured::Dxgi);
                }
            }

            self.hwsch_mode = reg_dword(GRAPHICS_DRIVERS, "HwSchMode");
            if let Some(hags) = parse_hwsch_mode(self.hwsch_mode) {
                self.hags = Some(hags);
                self.hags_source = Some(Measured::Registry);
            } else if let Some(luid) = self
                .adapters
                .iter()
                .max_by_key(|a| a.dedicated_vram)
                .map(|a| a.luid)
            {
                if let Some(hags) = adapter_hags(luid) {
                    self.hags = Some(hags);
                    self.hags_source = Some(Measured::AdapterCaps);
                }
            }

            self.process_priority_class = process_class();
            self.thread_priority = thread_priority();
            self.gpu_priority_class = granted_gpu_class();
            self.mmcss_gpu_priority =
                parse_mmcss_gpu_priority(reg_dword(MMCSS_GAMES, "GPU Priority"));
            self.elevated = Some(crate::is_elevated());
            // Every session on the card, ours included: `u32::MAX` matches no process.
            self.nvenc_sessions = crate::nvml::Nvml::new()
                .and_then(|nvml| nvml.encoder_session_pids(u32::MAX))
                .map(|pids| pids.len() as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hags_registry_value_is_decoded_strictly() {
        assert_eq!(parse_hwsch_mode(None), None);
        assert!(!parse_hwsch_mode(Some(1)).expect("off").enabled);
        assert!(parse_hwsch_mode(Some(2)).expect("on").enabled);
        assert_eq!(parse_hwsch_mode(Some(0)), None);
        assert_eq!(parse_hwsch_mode(Some(3)), None);
    }

    #[test]
    fn mmcss_gpu_priority_is_within_the_documented_range() {
        assert_eq!(parse_mmcss_gpu_priority(None), None);
        assert_eq!(parse_mmcss_gpu_priority(Some(0)), Some(0));
        assert_eq!(parse_mmcss_gpu_priority(Some(8)), Some(8));
        assert_eq!(parse_mmcss_gpu_priority(Some(31)), Some(31));
        assert_eq!(parse_mmcss_gpu_priority(Some(32)), None);
    }

    #[test]
    fn nvidia_smi_identity_parses_the_first_gpu() {
        assert_eq!(
            parse_smi_identity("NVIDIA GeForce RTX 4070 Ti SUPER, 621.01\n"),
            Some((
                "NVIDIA GeForce RTX 4070 Ti SUPER".to_string(),
                "621.01".to_string()
            ))
        );
        // Tolerates extra query fields and a leading blank line.
        assert_eq!(
            parse_smi_identity("\n Not a GPU , 546.80 , 8192 MiB\n"),
            Some(("Not a GPU".to_string(), "546.80".to_string()))
        );
        assert_eq!(parse_smi_identity(""), None);
        assert_eq!(parse_smi_identity("only-a-name"), None);
    }

    #[test]
    fn umd_versions_decode_the_way_dxgi_packs_them() {
        // 31.0.15.4680 as four 16-bit halves.
        let packed = (31i64 << 48) | (0 << 32) | (15 << 16) | 4680;
        assert_eq!(decode_umd_version(packed), [31, 0, 15, 4680]);
        assert_eq!(format_umd_version(packed), "31.0.15.4680");
    }

    #[test]
    fn priority_names_cover_the_documented_values() {
        assert_eq!(process_priority_class_name(0x20), Some("normal"));
        assert_eq!(process_priority_class_name(0x80), Some("high"));
        assert_eq!(process_priority_class_name(0x100), Some("realtime"));
        assert_eq!(process_priority_class_name(0x1234), None);
        assert_eq!(thread_priority_name(0), Some("normal"));
        assert_eq!(thread_priority_name(15), Some("time critical"));
        assert_eq!(thread_priority_name(-15), Some("idle"));
        assert_eq!(thread_priority_name(7), None);
        assert_eq!(gpu_priority_class_name(4), Some("high"));
        assert_eq!(gpu_priority_class_name(5), Some("realtime"));
        assert_eq!(gpu_priority_class_name(6), None);
    }

    #[test]
    fn cross_adapter_needs_both_luids() {
        let unknown = CrossAdapter {
            capture_luid: Some(0x1234),
            compositor_luid: None,
        };
        assert_eq!(unknown.differs(), None);
        let same = CrossAdapter {
            capture_luid: Some(0x1234),
            compositor_luid: Some(0x1234),
        };
        assert_eq!(same.differs(), Some(false));
        let different = CrossAdapter {
            capture_luid: Some(0x1234),
            compositor_luid: Some(0x5678),
        };
        assert_eq!(different.differs(), Some(true));
    }

    #[test]
    fn report_lists_the_snapshot_even_when_everything_is_unknown() {
        let text = GpuDiagnostics::default().report();
        for expected in [
            "GPU",
            "Name: unknown",
            "Driver: unknown",
            "HAGS: unknown",
            "NVENC sessions: unknown",
            "Cross-adapter: unknown",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn collection_degrades_gracefully() {
        // No assertion on any particular value: this machine may or may not have a discrete GPU,
        // HAGS or NVML. It only has to come back without panicking or needing administrator rights.
        let diag = GpuDiagnostics::collect();
        eprintln!("{diag:#?}");
        assert!(diag.report().contains("GPU"));
    }
}
