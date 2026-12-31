//! The graphics card's own utilisation from NVIDIA's driver library (`nvml.dll`), which is what
//! RTSS, MSI Afterburner and `nvidia-smi` report. Windows' per-engine counters can read far higher
//! for the same card, because they count time a queue holds work, not time the card spends busy.

use std::ffi::c_void;

type Handle = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

/// NVML handle for GPU utilisation, clocks and encoder sessions.
pub struct Nvml {
    // Keeps the library loaded while the function pointers are in use.
    _lib: libloading::Library,
    device: Handle,
    utilization: unsafe extern "C" fn(Handle, *mut Utilization) -> i32,
    // Looked up once here, not on every one-second sample.
    clock_now: Option<unsafe extern "C" fn(Handle, u32, *mut u32) -> i32>,
    clock_max: Option<unsafe extern "C" fn(Handle, u32, *mut u32) -> i32>,
    sessions: Option<unsafe extern "C" fn(Handle, *mut u32, *mut EncoderSession) -> i32>,
    encoder: Option<unsafe extern "C" fn(Handle, *mut u32, *mut u32) -> i32>,
}

/// nvmlEncoderSessionInfo_t: eight 32-bit fields (session id, pid, vGPU instance, codec, width,
/// height, average fps, average latency).
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct EncoderSession {
    id: u32,
    pid: u32,
    vgpu: u32,
    codec: u32,
    width: u32,
    height: u32,
    fps: u32,
    latency: u32,
}

impl Drop for Nvml {
    fn drop(&mut self) {
        // SAFETY: balances the nvmlInit_v2 in `new`; nothing uses the handle afterwards.
        unsafe {
            if let Ok(shutdown) = self
                ._lib
                .get::<unsafe extern "C" fn() -> i32>(b"nvmlShutdown\0")
            {
                let _ = shutdown();
            }
        }
    }
}

// SAFETY: NVML's query functions may be called from any thread; the handle is only read.
unsafe impl Send for Nvml {}

impl Nvml {
    /// Loads nvml.dll and opens the first GPU, or `None` if unavailable.
    pub fn new() -> Option<Self> {
        // SAFETY: loading NVIDIA's driver library and looking up its documented C entry points.
        unsafe {
            let lib = libloading::Library::new("nvml.dll")
                .or_else(|_| {
                    libloading::Library::new(r"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll")
                })
                .ok()?;
            let init: libloading::Symbol<unsafe extern "C" fn() -> i32> =
                lib.get(b"nvmlInit_v2\0").ok()?;
            let by_index: libloading::Symbol<unsafe extern "C" fn(u32, *mut Handle) -> i32> =
                lib.get(b"nvmlDeviceGetHandleByIndex_v2\0").ok()?;
            let utilization: libloading::Symbol<
                unsafe extern "C" fn(Handle, *mut Utilization) -> i32,
            > = lib.get(b"nvmlDeviceGetUtilizationRates\0").ok()?;
            if init() != 0 {
                return None;
            }
            let mut device: Handle = std::ptr::null_mut();
            if by_index(0, &mut device) != 0 || device.is_null() {
                return None;
            }
            let utilization = *utilization;
            let clock_now = lib
                .get::<unsafe extern "C" fn(Handle, u32, *mut u32) -> i32>(
                    b"nvmlDeviceGetClockInfo\0",
                )
                .ok()
                .map(|f| *f);
            let clock_max = lib
                .get::<unsafe extern "C" fn(Handle, u32, *mut u32) -> i32>(
                    b"nvmlDeviceGetMaxClockInfo\0",
                )
                .ok()
                .map(|f| *f);
            let sessions = lib
                .get::<unsafe extern "C" fn(Handle, *mut u32, *mut EncoderSession) -> i32>(
                    b"nvmlDeviceGetEncoderSessions\0",
                )
                .ok()
                .map(|f| *f);
            let encoder = lib
                .get::<unsafe extern "C" fn(Handle, *mut u32, *mut u32) -> i32>(
                    b"nvmlDeviceGetEncoderUtilization\0",
                )
                .ok()
                .map(|f| *f);
            Some(Self {
                _lib: lib,
                device,
                utilization,
                clock_now,
                clock_max,
                sessions,
                encoder,
            })
        }
    }

    /// Percent of the last sample period the card was running anything.
    pub fn percent(&self) -> Option<f32> {
        let mut u = Utilization::default();
        // SAFETY: `device` is a valid handle from NVML and `u` is a matching out-struct.
        (unsafe { (self.utilization)(self.device, &mut u) } == 0).then_some(u.gpu as f32)
    }

    /// Percent of the last sample period the card's video encoder was busy, for every program.
    pub fn encoder_percent(&self) -> Option<f32> {
        let f = self.encoder?;
        let (mut percent, mut period_us) = (0u32, 0u32);
        // SAFETY: documented NVML entry point; `device` is a valid handle and both outs are u32.
        (unsafe { f(self.device, &mut percent, &mut period_us) } == 0).then_some(percent as f32)
    }

    /// The graphics clock now and its maximum, in MHz.
    pub fn clock(&self) -> Option<(u32, u32)> {
        let (clock, max_clock) = (self.clock_now?, self.clock_max?);
        // SAFETY: documented NVML entry points with matching signatures; `device` is a valid handle.
        unsafe {
            let (mut now, mut max) = (0u32, 0u32);
            // Clock type 0 is the graphics clock.
            (clock(self.device, 0, &mut now) == 0
                && max_clock(self.device, 0, &mut max) == 0
                && max > 0)
                .then_some((now, max))
        }
    }

    /// One line on how hard the card is running, for the performance log: utilisation reads high
    /// when the card has dropped to a low clock, so the clock and power state say whether a busy
    /// card is really busy.
    pub fn describe(&self) -> Option<String> {
        type One = unsafe extern "C" fn(Handle, *mut u32) -> i32;
        type Enc = unsafe extern "C" fn(Handle, *mut u32, *mut u32) -> i32;
        let (now, max) = self.clock()?;
        // SAFETY: documented NVML entry points with matching signatures; `device` is a valid handle.
        unsafe {
            let mut text = format!("graphics clock {now} of {max} MHz");
            if let Ok(f) = self._lib.get::<One>(b"nvmlDeviceGetPerformanceState\0") {
                let mut p = 0u32;
                if f(self.device, &mut p) == 0 {
                    text.push_str(&format!(", power state P{p}"));
                }
            }
            if let Ok(f) = self._lib.get::<Enc>(b"nvmlDeviceGetEncoderUtilization\0") {
                let (mut u, mut period) = (0u32, 0u32);
                if f(self.device, &mut u, &mut period) == 0 {
                    text.push_str(&format!(", video encoder {u}%"));
                }
            }
            Some(text)
        }
    }

    /// The process ids of other programs' encoder sessions on the card (Discord's screen share,
    /// GeForce Experience, a second recorder): every session shares the card's encoder chip.
    pub fn encoder_session_pids(&self, own_pid: u32) -> Option<Vec<u32>> {
        let f = self.sessions?;
        // SAFETY: documented NVML entry point; the buffer holds `count` entries as passed.
        unsafe {
            let mut buf = [EncoderSession::default(); 32];
            let mut count = buf.len() as u32;
            if f(self.device, &mut count, buf.as_mut_ptr()) != 0 {
                return None;
            }
            Some(
                buf[..(count as usize).min(buf.len())]
                    .iter()
                    .map(|s| s.pid)
                    .filter(|p| *p != own_pid)
                    .collect(),
            )
        }
    }
}
