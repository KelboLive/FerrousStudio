//! What this process holds in kernel handles, threads and dedicated video memory.
//!
//! The device-rebuild path logs these around each of its phases (M2 stage 2), and the device-loss
//! probe uses them for its 2 % resource gate, so both read the numbers the same way: the process
//! handle count (`Get-Process`.HandleCount) and the DXGI video-memory budget's current usage of the
//! local segment, summed over the hardware adapters (the GPU process-memory "dedicated" counter).

/// One reading of the process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessUsage {
    /// Open kernel handles.
    pub handles: u32,
    /// Live threads (a thread that is never joined or detached shows up here and as a handle).
    pub threads: u32,
    /// Dedicated video memory in use, in bytes.
    pub vram_bytes: u64,
}

impl ProcessUsage {
    /// Dedicated video memory in MB.
    pub fn vram_mb(&self) -> f64 {
        self.vram_bytes as f64 / (1024.0 * 1024.0)
    }

    /// `self - earlier`, as signed numbers (handles, threads, MB).
    pub fn since(&self, earlier: &Self) -> (i64, i64, f64) {
        (
            i64::from(self.handles) - i64::from(earlier.handles),
            i64::from(self.threads) - i64::from(earlier.threads),
            self.vram_mb() - earlier.vram_mb(),
        )
    }
}

impl std::fmt::Display for ProcessUsage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "handles={} threads={} vram={:.1} MB",
            self.handles,
            self.threads,
            self.vram_mb()
        )
    }
}

/// The process's handles, threads and dedicated video memory now. `None` off Windows or when a
/// query fails. Creates and drops a DXGI factory, so call it on rare paths (a rebuild), not per frame.
#[cfg(windows)]
pub fn process_usage() -> Option<ProcessUsage> {
    use windows::core::Interface;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
        DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetProcessHandleCount,
    };

    let mut vram_bytes = 0u64;
    {
        // SAFETY: plain DXGI queries on objects created and dropped here.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.ok()?;
        let mut index = 0;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
            index += 1;
            let hardware = unsafe { adapter.GetDesc1() }
                .map(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
                .unwrap_or(false);
            if !hardware {
                continue;
            }
            let Ok(adapter) = adapter.cast::<IDXGIAdapter3>() else {
                continue;
            };
            let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            if unsafe {
                adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
            }
            .is_ok()
            {
                vram_bytes += info.CurrentUsage;
            }
        }
    }

    let mut handles = 0u32;
    // SAFETY: a pseudo-handle for this process and a plain out parameter.
    unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut handles) }.ok()?;

    // The snapshot itself is one handle: it is opened after the count and closed before returning.
    let mut threads = 0u32;
    // SAFETY: the snapshot handle is closed below; `entry` is sized as the API requires.
    unsafe {
        if let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) {
            let me = GetCurrentProcessId();
            let mut entry = THREADENTRY32 {
                dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut more = Thread32First(snapshot, &mut entry).is_ok();
            while more {
                if entry.th32OwnerProcessID == me {
                    threads += 1;
                }
                more = Thread32Next(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
    }
    Some(ProcessUsage {
        handles,
        threads,
        vram_bytes,
    })
}

/// Off Windows there is nothing to read.
#[cfg(not(windows))]
pub fn process_usage() -> Option<ProcessUsage> {
    None
}
