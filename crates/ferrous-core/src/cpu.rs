//! X3D-aware CPU scheduling for the whole Ferrous process tree.
//!
//! A Ryzen X3D has two CCDs: one with the extra 3D V-Cache (where games belong) and one with the
//! higher clocks. Windows exposes each CCD as its own L3 cache group, so the smaller-L3 group is the
//! frequency CCD. On `Auto`, while a fullscreen game is focused every Ferrous process and child is
//! confined to that frequency CCD; when the game loses focus all CPUs are restored. `Always` keeps
//! Ferrous on the frequency CCD permanently and `Off` never touches affinity.
//!
//! Detection is deliberately conservative: only processors that report two different L3 sizes are
//! split (an X3D and a frequency CCD). Anything else, or another operating system, keeps all cores.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
#[cfg(windows)]
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// How Ferrous places itself when the CPU has a cache/frequency CCD split.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum CpuMode {
    /// Follow the foreground fullscreen game: confine while it is focused, restore afterwards.
    #[default]
    Auto,
    /// Always keep Ferrous on the frequency CCD.
    Always,
    /// Never change affinity.
    Off,
}

impl CpuMode {
    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Always,
            2 => Self::Off,
            _ => Self::Auto,
        }
    }
}

/// The logical CPUs of processor group 0, split by CCD: the game (largest L3) and the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Topology {
    /// Mask of the CCD with the largest L3 cache (where games belong).
    pub game: u64,
    /// Mask of the remaining CPUs (the frequency CCD).
    pub background: u64,
}

/// The selected mode. Written by [`configure`], read by the watcher.
static MODE: AtomicU8 = AtomicU8::new(CpuMode::Auto as u8);
/// Whether Ferrous is currently confined to [`Topology::background`].
static SPLIT: AtomicBool = AtomicBool::new(false);
/// The affinity mask Ferrous had before the first split, restored when the game loses focus.
#[cfg(windows)]
static ORIGINAL: OnceLock<Option<usize>> = OnceLock::new();
/// Cached L3/CCD detection result.
#[cfg(windows)]
static TOPOLOGY: OnceLock<Option<Topology>> = OnceLock::new();

/// The detected X3D/frequency CCD split, if this CPU has one.
fn topology() -> Option<Topology> {
    #[cfg(windows)]
    {
        *TOPOLOGY.get_or_init(detect_topology)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// A human-readable description of the split, e.g. `game CPUs 0-15, Ferrous CPUs 16-31`.
pub fn describe() -> Option<String> {
    topology().map(|t| describe_topology(&t))
}

/// Applies a mode. Called at startup and whenever the setting changes; safe to call repeatedly.
pub fn configure(mode: CpuMode) {
    MODE.store(mode as u8, Ordering::Relaxed);
    log_topology_once(mode);
    match mode {
        CpuMode::Auto => {
            #[cfg(windows)]
            {
                ensure_watcher();
                evaluate();
            }
        }
        CpuMode::Always => apply(true),
        CpuMode::Off => apply(false),
    }
}

/// The number of logical CPUs on the frequency CCD, capped at `cap`.
fn background_cpu_count(cap: usize) -> usize {
    match topology() {
        Some(t) => background_count_for(t, cap),
        None => available_cpu_count(cap),
    }
}

/// How many software workers should run: the frequency CCD minus two for the rest of the app.
pub fn software_worker_count(cap: usize) -> usize {
    background_cpu_count(cap).saturating_sub(2).max(2)
}

/// Lowers the calling thread to below-normal priority on Windows; no-op elsewhere.
pub fn background_thread_priority() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

fn mode() -> CpuMode {
    CpuMode::from_u8(MODE.load(Ordering::Relaxed))
}

fn background_count_for(t: Topology, cap: usize) -> usize {
    (t.background.count_ones() as usize).min(cap.max(1))
}

fn available_cpu_count(cap: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(cap.max(1))
}

fn describe_topology(t: &Topology) -> String {
    format!(
        "game CPUs {}, Ferrous CPUs {}",
        cpu_ranges(t.game),
        cpu_ranges(t.background)
    )
}

/// Formats a mask as logical CPU ranges, e.g. `0-15` or `0-3, 8-15`.
fn cpu_ranges(mask: u64) -> String {
    let mut parts = Vec::new();
    let mut start: Option<u32> = None;
    for bit in 0..64u32 {
        let set = mask & (1u64 << bit) != 0;
        match (set, start) {
            (true, None) => start = Some(bit),
            (false, Some(first)) => {
                parts.push(range_label(first, bit - 1));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(first) = start {
        parts.push(range_label(first, 63));
    }
    parts.join(", ")
}

fn range_label(first: u32, last: u32) -> String {
    if first == last {
        first.to_string()
    } else {
        format!("{first}-{last}")
    }
}

fn log_topology_once(mode: CpuMode) {
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        if let Some(t) = topology() {
            log::info!("X3D: {} (mode {mode:?})", describe_topology(&t));
        }
    });
}

fn apply(split: bool) {
    #[cfg(windows)]
    apply_windows(split);
    #[cfg(not(windows))]
    let _ = split;
}

#[cfg(windows)]
fn ensure_watcher() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("x3d-watch".into())
            .spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(2));
                // The thread outlives mode changes, so switching Away from and back to Auto needs no
                // second thread.
                if mode() != CpuMode::Auto {
                    continue;
                }
                evaluate();
            });
    });
}

#[cfg(windows)]
fn evaluate() {
    if topology().is_none() {
        return;
    }
    apply(is_fullscreen_game());
}

#[cfg(windows)]
fn apply_windows(split: bool) {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessAffinityMask};

    let Some(t) = topology() else {
        return;
    };
    if SPLIT.load(Ordering::Relaxed) == split {
        return;
    }
    let Some(original) = original_mask() else {
        return;
    };
    // SAFETY: plain Win32 calls on the current process; the target mask is never empty.
    unsafe {
        let target: usize = if split {
            (t.background & original as u64) as usize
        } else {
            original
        };
        if split && (target == 0 || target == original) {
            return;
        }
        if let Err(e) = SetProcessAffinityMask(GetCurrentProcess(), target) {
            log::warn!("X3D: could not set process affinity mask {target:#x}: {e}");
            return;
        }
        SPLIT.store(split, Ordering::Relaxed);
        pin_children(target);
        if split {
            log::info!(
                "X3D: Ferrous confined to CPUs {}",
                cpu_ranges(target as u64)
            );
        } else {
            log::info!("X3D: all CPUs restored");
        }
    }
}

#[cfg(windows)]
fn original_mask() -> Option<usize> {
    *ORIGINAL.get_or_init(|| {
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
        let mut process = 0usize;
        let mut system = 0usize;
        // SAFETY: the API writes both out-parameters when it succeeds.
        unsafe {
            GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system)
                .ok()
                .filter(|_| process != 0)
                .map(|_| process)
        }
    })
}

/// Confines every descendant of this process to `mask`, best effort.
///
/// Children inherit affinity when they are created, so this is only needed for processes that were
/// already running (FFmpeg, WebView2, ...) when the game gained focus.
#[cfg(windows)]
fn pin_children(mask: usize) {
    use std::collections::{HashMap, HashSet};

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, SetProcessAffinityMask, PROCESS_SET_INFORMATION,
    };

    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    // SAFETY: the snapshot handle is closed, and each entry is read only after the API fills it.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                children
                    .entry(entry.th32ParentProcessID)
                    .or_default()
                    .push(entry.th32ProcessID);
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);

        let mut seen = HashSet::new();
        let mut queue = vec![GetCurrentProcessId()];
        while let Some(parent) = queue.pop() {
            let Some(kids) = children.get(&parent) else {
                continue;
            };
            for &child in kids {
                if seen.insert(child) {
                    queue.push(child);
                }
            }
        }

        for pid in seen {
            let Ok(handle) = OpenProcess(PROCESS_SET_INFORMATION, false, pid) else {
                continue;
            };
            let _ = SetProcessAffinityMask(handle, mask);
            let _ = CloseHandle(handle);
        }
    }
}

/// True when the foreground window belongs to a visible, non-minimised, monitor-filling program that
/// is not one of the Windows shell/overlay processes.
#[cfg(windows)]
fn is_fullscreen_game() -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };

    /// Shell, search, lock screen and compositor windows that also cover the monitor.
    const IGNORED: [&str; 7] = [
        "explorer.exe",
        "searchhost.exe",
        "startmenuexperiencehost.exe",
        "shellexperiencehost.exe",
        "textinputhost.exe",
        "lockapp.exe",
        "dwm.exe",
    ];
    const SLACK: i32 = 4;

    // SAFETY: plain Win32 window queries; no pointers outlive their stack storage.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == GetCurrentProcessId() {
            return false;
        }
        let Some(name) = process_name(pid) else {
            return false;
        };
        if IGNORED.contains(&name.as_str()) {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_invalid() {
            return false;
        }
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return false;
        }
        let screen = info.rcMonitor;
        rect.left <= screen.left + SLACK
            && rect.top <= screen.top + SLACK
            && rect.right >= screen.right - SLACK
            && rect.bottom >= screen.bottom - SLACK
    }
}

/// The lowercase file name of `pid`'s executable, if Windows lets us ask.
#[cfg(windows)]
fn process_name(pid: u32) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: the process handle is closed before returning and the buffer outlives the call.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let result = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        result.ok()?;
        let path = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
        path.rsplit(['\\', '/'])
            .next()
            .filter(|name| !name.is_empty())
            .map(|name| name.to_ascii_lowercase())
    }
}

#[cfg(windows)]
fn detect_topology() -> Option<Topology> {
    use windows::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationCache, CACHE_RELATIONSHIP,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };

    // More than 64 logical CPUs needs processor-group scheduling, which this heuristic does not do.
    if std::thread::available_parallelism().is_ok_and(|n| n.get() > 64) {
        return None;
    }

    // SAFETY: the buffer is sized from the API's own length query and only read as the entries the
    // API wrote into it; every entry is bounds-checked before its union is read.
    unsafe {
        let mut len = 0u32;
        let _ = GetLogicalProcessorInformationEx(RelationCache, None, &mut len);
        if len == 0 {
            return None;
        }
        // u64 words keep the buffer aligned for SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        if GetLogicalProcessorInformationEx(
            RelationCache,
            Some(buf.as_mut_ptr() as *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX),
            &mut len,
        )
        .is_err()
        {
            return None;
        }

        // (cache bytes, logical-CPU mask) for each single-group L3 cache.
        let mut caches: Vec<(u64, u64)> = Vec::new();
        let end = (len as usize).min(buf.len() * 8);
        let base = buf.as_ptr() as *const u8;
        let mut off = 0usize;
        while off + 8 <= end {
            // SAFETY: off points inside the buffer and the entry is checked against `end` before use.
            let entry = &*(base.add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);
            let size = entry.Size as usize;
            if size < 8 || off + size > end {
                break;
            }
            if entry.Relationship == RelationCache {
                // SAFETY: the union is a cache entry for a cache Relationship.
                let cache: &CACHE_RELATIONSHIP = &entry.Anonymous.Cache;
                if cache.Level == 3 {
                    // Only processor group 0 fits in one 64-bit mask.
                    if cache.GroupCount != 1 {
                        return None;
                    }
                    // SAFETY: the union's GroupMask is valid for a single-group entry.
                    let affinity = cache.Anonymous.GroupMask;
                    if affinity.Group != 0 {
                        return None;
                    }
                    caches.push((u64::from(cache.CacheSize), affinity.Mask as u64));
                }
            }
            off += size;
        }

        // A cache/frequency split: more than one L3 group and the largest is clearly larger. The
        // larger one is the X3D CCD (games); Ferrous gets the rest.
        if caches.len() < 2 {
            return None;
        }
        let max = caches.iter().map(|c| c.0).max()?;
        let min = caches.iter().map(|c| c.0).min()?;
        // max >= 1.5 * min, without integer rounding.
        if u128::from(max) * 2 < u128::from(min) * 3 {
            return None;
        }
        let mut game = 0u64;
        let mut background = 0u64;
        for (size, mask) in caches {
            if size == max {
                game |= mask;
            } else {
                background |= mask;
            }
        }
        (game != 0 && background != 0).then_some(Topology { game, background })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_for_a_high_half_mask() {
        assert_eq!(cpu_ranges(0xFFFF_0000), "16-31");
        assert_eq!(cpu_ranges(0x0000_FFFF), "0-15");
        assert_eq!(cpu_ranges(0b1011), "0-1, 3");
        assert_eq!(cpu_ranges(0), "");
    }

    #[test]
    fn describe_uses_ranges() {
        let t = Topology {
            game: 0x0000_FFFF,
            background: 0xFFFF_0000,
        };
        assert_eq!(describe_topology(&t), "game CPUs 0-15, Ferrous CPUs 16-31");
    }

    #[test]
    fn counts_follow_a_synthetic_topology() {
        let t = Topology {
            game: 0x0000_FFFF,
            background: 0xFFFF_0000,
        };
        assert_eq!(background_count_for(t, 64), 16);
        assert_eq!(background_count_for(t, 8), 8);
        assert_eq!(background_count_for(t, 0), 1);
        assert_eq!(background_count_for(t, 64).saturating_sub(2).max(2), 14);

        let small = Topology {
            game: 0x00FF_FFFF,
            background: 0x0F00_0000,
        };
        assert_eq!(background_count_for(small, 64), 4);
        assert_eq!(background_count_for(small, 64).saturating_sub(2).max(2), 2);
    }

    #[test]
    fn default_mode_is_auto() {
        assert_eq!(CpuMode::default(), CpuMode::Auto);
        assert_eq!(mode(), CpuMode::Auto);
    }

    #[test]
    fn cpu_mode_serde_round_trips_as_snake_case() {
        for (text, mode) in [
            ("\"auto\"", CpuMode::Auto),
            ("\"always\"", CpuMode::Always),
            ("\"off\"", CpuMode::Off),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), text);
            assert_eq!(serde_json::from_str::<CpuMode>(text).unwrap(), mode);
        }
    }

    #[cfg(windows)]
    #[test]
    fn detected_topology_is_a_real_mask() {
        if let Some(t) = topology() {
            println!(
                "X3D topology: game mask {:#x} ({} CPUs), background mask {:#x} ({} CPUs)",
                t.game,
                t.game.count_ones(),
                t.background,
                t.background.count_ones()
            );
            println!("X3D topology: {}", describe_topology(&t));
            assert_eq!(t.game & t.background, 0);
            assert!(t.game.count_ones() >= 2);
            assert!(t.background.count_ones() >= 2);
            assert_eq!(describe(), Some(describe_topology(&t)));
        } else {
            println!("X3D topology: no cache/frequency CCD split on this machine");
        }
    }
}
