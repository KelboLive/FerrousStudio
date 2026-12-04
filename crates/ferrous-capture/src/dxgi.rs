//! DXGI Desktop Duplication display capture.
//!
//! Unlike WGC, Desktop Duplication does not ask the compositor to build a private copy of the
//! monitor: it hands over the already-composed desktop image. The catch is that the surface is only
//! valid until `ReleaseFrame`, and `AcquireNextFrame` is exclusive: exactly one frame can be out.
//!
//! The default path processes the frame straight into the shared ring slot:
//!   * HDR: tone-map the FP16 duplication texture into the slot's render target;
//!   * SDR: `CopyResource` into the slot;
//!   * then draw the cursor, publish (fence + flush), and optionally read back for CPU consumers.
//!
//! `FERROUS_CAPTURE_HOLD_DXGI=1` opts into publishing the acquired surface itself (no copy). It is
//! off by default because the duplication frame must be held until the compositor has taken it and
//! let go, and holding a duplication frame can starve DirectFlip; the watchdog bounds it, but WGC is
//! the path that can hold 2–3 surfaces without stalling the source.
//!
//! Acquisition is a short bounded wait (`AcquireNextFrame(3 ms)`) on a 60 Hz schedule: the wait
//! catches a present that lands just after the tick, but is far below the frame slot, so a late frame
//! can never eat the next slot's wake-up.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _};
use ferrous_core::{FramePool, VideoFrame};
use parking_lot::Mutex;
use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1, IDXGIOutput, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_WAIT_TIMEOUT,
    DXGI_OUTDUPL_DESC,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::Media::timeEndPeriod;
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    EXECUTION_STATE,
};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};

use crate::cursor::CursorCapture;
use crate::gpu_ring::{HeldError, HeldRing, Rejected, Ring, SurfaceHold, DXGI_HOLD_LIMIT};
use crate::hdr::ToneMapper;

/// The acquisition rate. 60 is the capture standard; a higher canvas keeps 60 unique desktop images
/// per second and repeats them, which is what a 60 fps stream needs.
const MAX_ACQUIRE_FPS: u32 = 60;
const DEFAULT_ACQUIRE_FPS: u32 = 60;
const STATS_INTERVAL: Duration = Duration::from_secs(5);
/// How long a tick waits for the next desktop present. A zero timeout misses a frame that lands
/// 1–4 ms after the tick (one 240 Hz refresh), which shows up as a 33 ms gap between publishes and a
/// duplicated tick in Link. Three milliseconds is well inside the 16.7 ms slot.
const ACQUIRE_WAIT_MS: u32 = 3;
/// A frame that lands a hair before its slot still counts (same slack as the WGC source).
const SCHEDULE_SLACK: Duration = Duration::from_millis(1);
const CPU_GRACE: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

struct Shared {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    latest_gpu: Arc<Mutex<Option<VideoFrame>>>,
    alive: Arc<AtomicBool>,
    gpu: Arc<AtomicBool>,
    cpu_wanted: Arc<AtomicU64>,
    /// Set when a consumer has taken the latest held frame. Its own clone keeps the surface alive;
    /// only then may the source drop its reference and release the duplication frame.
    gpu_polled: Arc<AtomicBool>,
    epoch: Instant,
    stats_on: bool,
}

impl Shared {
    fn new(stats_on: bool) -> Self {
        Self {
            latest: Arc::new(Mutex::new(None)),
            latest_gpu: Arc::new(Mutex::new(None)),
            alive: Arc::new(AtomicBool::new(true)),
            gpu: Arc::new(AtomicBool::new(true)),
            cpu_wanted: Arc::new(AtomicU64::new(0)),
            gpu_polled: Arc::new(AtomicBool::new(false)),
            epoch: Instant::now(),
            stats_on,
        }
    }

    fn gpu_on(&self) -> bool {
        crate::gpu_capture() && self.gpu.load(Ordering::Relaxed)
    }

    /// CPU pixels were wanted in the last couple of seconds. Sticky, so a source that is polled once
    /// per second still keeps the path warm.
    fn cpu_needed(&self) -> bool {
        if !self.gpu_on() {
            return true;
        }
        let last = self.cpu_wanted.load(Ordering::Relaxed);
        last != 0 && self.epoch.elapsed().as_millis() as u64 - last < CPU_GRACE.as_millis() as u64
    }
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Stats {
    acquired: u64,
    published: u64,
    dropped: u64,
    timeouts: u64,
    lost: u64,
    gpu_path: u64,
    held_path: u64,
    cpu_path: u64,
    /// `CopyResource` calls made to publish accepted frames (target 0; DXGI cannot hold safely).
    copies: u64,
    /// Ticks that could not acquire because a held frame was still out.
    held_stalls: u64,
    /// Held frames released by the watchdog before the consumer let go.
    held_forced: u64,
    /// One per source if the held experiment gave up and returned to the copy path.
    fallbacks: u64,
    held_max: u64,
    tone_mapped: u64,
    tonemap_us: u64,
    last_publish: Option<Instant>,
    max_gap_us: u64,
    last_log: Option<Instant>,
}

fn stats_line(size: (u32, u32), s: &Stats, elapsed: Duration, hdr: bool) -> String {
    let per = |n: u64| n as f64 / elapsed.as_secs_f64().max(0.001);
    let copies_per_frame = if s.published == 0 {
        0.0
    } else {
        s.copies as f64 / s.published as f64
    };
    let path = match (s.held_path, s.gpu_path, s.cpu_path) {
        (0, 0, 0) => "none",
        (h, g, c) if h >= g && h >= c => "held",
        (_, g, c) if g >= c => "gpu",
        _ => "cpu",
    };
    let mut line = format!(
        "dxgi capture: {}x{} acquired {:.0}/s, published {:.0}/s, dropped {:.0}/s, timeouts {:.0}/s, lost {:.0}/s, copies {copies_per_frame:.1}/frame, held max {}, stalls {:.0}/s, forced {}, fallbacks {}",
        size.0,
        size.1,
        per(s.acquired),
        per(s.published),
        per(s.dropped),
        per(s.timeouts),
        per(s.lost),
        s.held_max,
        per(s.held_stalls),
        s.held_forced,
        s.fallbacks
    );
    if s.tone_mapped > 0 {
        line.push_str(&format!(
            ", tone-mapped {:.0}/s avg {:.2} ms",
            per(s.tone_mapped),
            s.tonemap_us as f64 / s.tone_mapped as f64 / 1000.0
        ));
    }
    if hdr {
        line.push_str(", HDR");
    }
    if s.max_gap_us > 0 {
        line.push_str(&format!(", max gap {:.1} ms", s.max_gap_us as f64 / 1000.0));
    }
    line.push_str(&format!(", path {path}"));
    line
}

// ---------------------------------------------------------------------------
// Pacing
// ---------------------------------------------------------------------------

fn acquire_interval(canvas_fps: u32, max_fps: u32) -> Duration {
    let fps = match (canvas_fps, max_fps) {
        (0, 0) => DEFAULT_ACQUIRE_FPS,
        (0, m) => m,
        (c, 0) => c,
        (c, m) => c.min(m),
    }
    .clamp(1, MAX_ACQUIRE_FPS);
    Duration::from_secs_f64(1.0 / f64::from(fps))
}

/// Advance from the *scheduled* time, not from when processing finished, or a 4 ms tone-map would
/// be added to every 16.7 ms slot and drop the rate. A long stall re-bases instead of bursting.
fn next_after_success(scheduled: Instant, now: Instant, gap: Duration) -> Instant {
    let mut next = scheduled + gap;
    if next <= now {
        if now.saturating_duration_since(next) > gap {
            return now + gap;
        }
        next += gap;
    }
    next
}

fn next_after_timeout(scheduled: Instant, now: Instant, gap: Duration) -> Instant {
    let mut next = scheduled + gap;
    while next <= now {
        next += gap;
    }
    next
}

// ---------------------------------------------------------------------------
// Display power
// ---------------------------------------------------------------------------

/// Desktop Duplication delivers nothing while the monitor is in a low-power/off state, unlike WGC,
/// which keeps composing the item off-screen. A display capture therefore has to keep the display on
/// while it runs; the request is cleared with the guard.
struct DisplayAwake;

impl DisplayAwake {
    fn new() -> Self {
        // SAFETY: a documented per-thread power request, balanced in `Drop`.
        unsafe {
            SetThreadExecutionState(EXECUTION_STATE(
                ES_CONTINUOUS.0 | ES_DISPLAY_REQUIRED.0 | ES_SYSTEM_REQUIRED.0,
            ));
        }
        Self
    }
}

impl Drop for DisplayAwake {
    fn drop(&mut self) {
        // SAFETY: clears this thread's request.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

// ---------------------------------------------------------------------------
// High-resolution timer
// ---------------------------------------------------------------------------

struct TimerResolution;

impl TimerResolution {
    fn new() -> Self {
        // SAFETY: balanced by the guard's `Drop`; process-wide but only while the source runs.
        unsafe { timeBeginPeriod(1) };
        Self
    }
}

impl Drop for TimerResolution {
    fn drop(&mut self) {
        // SAFETY: balances the call above.
        unsafe { timeEndPeriod(1) };
    }
}

struct WaitTimer {
    handle: HANDLE,
}

impl WaitTimer {
    fn new() -> Option<Self> {
        // SAFETY: anonymous, process-local timer; closed in `Drop`.
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                windows::core::PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok()?;
        Some(Self { handle })
    }

    fn wait_until(&self, deadline: Instant) {
        let now = Instant::now();
        let Some(remaining) = deadline.checked_duration_since(now) else {
            return;
        };
        let due = -((remaining.as_nanos() / 100).max(1) as i64);
        // SAFETY: the timer handle is valid for the guard's lifetime; no completion routine is used.
        let set = unsafe { SetWaitableTimer(self.handle, &due, 0, None, None, false) };
        if set.is_ok() {
            // SAFETY: same valid handle; the timer signals at the due time.
            unsafe { WaitForSingleObject(self.handle, u32::MAX) };
        } else {
            std::thread::sleep(remaining);
        }
    }
}

impl Drop for WaitTimer {
    fn drop(&mut self) {
        // SAFETY: the handle was created above and is closed only here.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

// ---------------------------------------------------------------------------
// Raw duplication session
// ---------------------------------------------------------------------------

struct Session {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// The DXGI output the session was opened on, kept so the duplication can be recreated without
    /// creating a second device (DXGI permits only one duplication per output per process).
    output: IDXGIOutput,
    duplication: Option<IDXGIOutputDuplication>,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    origin: (i32, i32),
    refresh_hz: f64,
    hdr_white: Option<f32>,
    /// False for a 90/180/270° output: the image and cursor would need rotating, which is not done.
    rotation_ok: bool,
    holding: bool,
    /// The surface acquired by `AcquireNextFrame`, when a frame is held.
    acquired: Option<ID3D11Texture2D>,
}

struct Info {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    refresh_hz: f64,
    origin: (i32, i32),
}

impl Session {
    fn open(
        monitor_index: usize,
        display_id: Option<&ferrous_core::DisplayId>,
    ) -> anyhow::Result<Self> {
        // `id -> index -> refuse`; the monitor opened is the entry the resolver picked (no second
        // enumeration, no primary-display fallback for an out-of-range index).
        let monitor = crate::screen::monitor_for(monitor_index, display_id)?;
        let target = HMONITOR(monitor.as_raw_hmonitor());
        // SAFETY: process-wide COM/Win32 calls; every returned interface is checked.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().context("CreateDXGIFactory1")?;
            let mut adapter_index = 0u32;
            loop {
                let adapter: IDXGIAdapter = match factory.EnumAdapters(adapter_index) {
                    Ok(a) => a,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(e).context("EnumAdapters"),
                };
                let mut output_index = 0u32;
                loop {
                    let output: IDXGIOutput = match adapter.EnumOutputs(output_index) {
                        Ok(o) => o,
                        Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                        Err(_) => break,
                    };
                    let desc = output.GetDesc().context("output GetDesc")?;
                    if desc.Monitor == target {
                        let hdr_white = match monitor.device_name() {
                            Ok(name) => crate::hdr::hdr_display_for(&name),
                            Err(_) => crate::hdr::hdr_display(),
                        };
                        return Self::from_output(&adapter, &output, desc, hdr_white);
                    }
                    output_index += 1;
                }
                adapter_index += 1;
            }
        }
        Err(anyhow!(
            "no DXGI output is attached to {}",
            match display_id {
                Some(id) => format!("display {}", id.describe()),
                None => format!("monitor index {monitor_index}"),
            }
        ))
    }

    fn from_output(
        adapter: &IDXGIAdapter,
        output: &IDXGIOutput,
        desc: windows::Win32::Graphics::Dxgi::DXGI_OUTPUT_DESC,
        hdr_white: Option<f32>,
    ) -> anyhow::Result<Self> {
        let (device, context) = create_device(adapter).context("D3D11CreateDevice")?;
        let mut formats: Vec<DXGI_FORMAT> = Vec::with_capacity(2);
        if hdr_white.is_some() {
            formats.push(DXGI_FORMAT_R16G16B16A16_FLOAT);
        }
        formats.push(DXGI_FORMAT_B8G8R8A8_UNORM);

        // SAFETY: `device` was created on this output's adapter; the format list is valid.
        let duplication = unsafe {
            if let Ok(output5) = output.cast::<IDXGIOutput5>() {
                output5
                    .DuplicateOutput1(&device, 0, &formats)
                    .context("DuplicateOutput1")?
            } else {
                let output1: IDXGIOutput1 = output.cast().context("IDXGIOutput1")?;
                output1
                    .DuplicateOutput(&device)
                    .context("DuplicateOutput")?
            }
        };
        // SAFETY: plain descriptor read on a live duplication.
        let ddesc: DXGI_OUTDUPL_DESC = unsafe { duplication.GetDesc() };
        let format = ddesc.ModeDesc.Format;
        let refresh_hz = if ddesc.ModeDesc.RefreshRate.Denominator == 0 {
            0.0
        } else {
            f64::from(ddesc.ModeDesc.RefreshRate.Numerator)
                / f64::from(ddesc.ModeDesc.RefreshRate.Denominator)
        };
        let hdr = format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        if desc.Rotation.0 != 1 {
            log::warn!(
                "DXGI capture: output rotation {} is not applied; the picture and cursor will be unrotated",
                desc.Rotation.0
            );
        }
        log::info!(
            "DXGI display capture: {}x{} @ {refresh_hz:.0} Hz, {:?}{}{}",
            ddesc.ModeDesc.Width,
            ddesc.ModeDesc.Height,
            format,
            if hdr { ", tone-mapping HDR" } else { "" },
            if desc.Rotation.0 != 1 {
                format!(", rotation {}", desc.Rotation.0)
            } else {
                String::new()
            },
        );
        Ok(Self {
            device,
            context,
            output: output.clone(),
            duplication: Some(duplication),
            width: ddesc.ModeDesc.Width,
            height: ddesc.ModeDesc.Height,
            format,
            origin: (desc.DesktopCoordinates.left, desc.DesktopCoordinates.top),
            refresh_hz,
            hdr_white,
            rotation_ok: desc.Rotation.0 == 1,
            holding: false,
            acquired: None,
        })
    }

    fn info(&self) -> Info {
        Info {
            width: self.width,
            height: self.height,
            format: self.format,
            refresh_hz: self.refresh_hz,
            origin: self.origin,
        }
    }

    fn hdr(&self) -> bool {
        self.format == DXGI_FORMAT_R16G16B16A16_FLOAT
    }

    /// Acquire with a short bounded wait. `None` means no new desktop image in this tick.
    fn acquire(&mut self, timeout_ms: u32) -> anyhow::Result<Option<ID3D11Texture2D>> {
        let Some(duplication) = self.duplication.as_ref() else {
            return Err(anyhow!("no DXGI duplication"));
        };
        let mut info = windows::Win32::Graphics::Dxgi::DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<windows::Win32::Graphics::Dxgi::IDXGIResource> = None;
        // SAFETY: the duplication is live and both out-parameters are valid.
        match unsafe { duplication.AcquireNextFrame(timeout_ms, &mut info, &mut resource) } {
            Ok(()) => {
                self.holding = true;
                let resource = resource.ok_or_else(|| anyhow!("no DXGI frame resource"))?;
                // SAFETY: the resource is the desktop image for this frame.
                let texture: ID3D11Texture2D = resource.cast()?;
                self.acquired = Some(texture.clone());
                Ok(Some(texture))
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(None),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => Err(anyhow!("access lost")),
            Err(e) => Err(anyhow!("AcquireNextFrame: {e}")),
        }
    }

    fn release(&mut self) -> anyhow::Result<()> {
        if !self.holding {
            return Ok(());
        }
        self.holding = false;
        self.acquired = None;
        let Some(duplication) = self.duplication.as_ref() else {
            return Ok(());
        };
        // SAFETY: releases the frame acquired above; exactly once.
        match unsafe { duplication.ReleaseFrame() } {
            Ok(()) => Ok(()),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => Err(anyhow!("access lost")),
            Err(e) => Err(anyhow!("ReleaseFrame: {e}")),
        }
    }

    /// Hands the acquired surface to the held-frame path: the returned `SurfaceHold` owns
    /// `ReleaseFrame`, so it runs only when the consumer drops the frame (or the watchdog fires).
    fn take_held(&mut self) -> Option<(ID3D11Texture2D, SurfaceHold)> {
        let texture = self.acquired.take()?;
        let duplication = self.duplication.clone()?;
        // The session no longer owns the release: the hold does.
        self.holding = false;
        let hold = SurfaceHold::new(texture.clone(), move || {
            // SAFETY: this releases the frame acquired for this surface, exactly once (the hold is
            // one-shot); the duplication is kept alive by this clone.
            let _ = unsafe { duplication.ReleaseFrame() };
        });
        Some((texture, hold))
    }

    /// Rebuild the duplication on the same device/output. The old duplication must be released
    /// first: DXGI allows one per output per process, and opening a second one while the old is
    /// alive makes the new one fail with `ACCESS_LOST` immediately.
    fn reopen(&mut self) -> anyhow::Result<()> {
        self.duplication = None;
        self.holding = false;
        self.acquired = None;
        let mut formats: Vec<DXGI_FORMAT> = Vec::with_capacity(2);
        if self.hdr_white.is_some() {
            formats.push(DXGI_FORMAT_R16G16B16A16_FLOAT);
        }
        formats.push(DXGI_FORMAT_B8G8R8A8_UNORM);
        // SAFETY: `self.device` owns the output's adapter and `self.output` is live.
        let duplication = unsafe {
            if let Ok(output5) = self.output.cast::<IDXGIOutput5>() {
                output5
                    .DuplicateOutput1(&self.device, 0, &formats)
                    .context("DuplicateOutput1")?
            } else {
                let output1: IDXGIOutput1 = self.output.cast().context("IDXGIOutput1")?;
                output1
                    .DuplicateOutput(&self.device)
                    .context("DuplicateOutput")?
            }
        };
        // SAFETY: plain descriptor read on a live duplication.
        let ddesc: DXGI_OUTDUPL_DESC = unsafe { duplication.GetDesc() };
        // A desktop reconfiguration can move the output: refresh the cursor origin too.
        let odesc = unsafe { self.output.GetDesc() }.context("output GetDesc")?;
        self.origin = (odesc.DesktopCoordinates.left, odesc.DesktopCoordinates.top);
        self.rotation_ok = odesc.Rotation.0 == 1;
        self.width = ddesc.ModeDesc.Width;
        self.height = ddesc.ModeDesc.Height;
        self.format = ddesc.ModeDesc.Format;
        self.refresh_hz = if ddesc.ModeDesc.RefreshRate.Denominator == 0 {
            0.0
        } else {
            f64::from(ddesc.ModeDesc.RefreshRate.Numerator)
                / f64::from(ddesc.ModeDesc.RefreshRate.Denominator)
        };
        self.duplication = Some(duplication);
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.acquired = None;
        if self.holding {
            self.holding = false;
            if let Some(duplication) = &self.duplication {
                // SAFETY: best-effort release during teardown; the object is going away.
                let _ = unsafe { duplication.ReleaseFrame() };
            }
        }
    }
}

fn create_device(
    adapter: &IDXGIAdapter,
) -> windows::core::Result<(ID3D11Device, ID3D11DeviceContext)> {
    let levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device = None;
    let mut context = None;
    let mut level = D3D_FEATURE_LEVEL::default();
    // SAFETY: `adapter` is live; the output parameters receive the new device.
    unsafe {
        D3D11CreateDevice(
            Some(adapter),
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            Some(&mut level),
            Some(&mut context),
        )?;
    }
    let device = device.ok_or_else(windows::core::Error::empty)?;
    let context = context.ok_or_else(windows::core::Error::empty)?;
    if level.0 < D3D_FEATURE_LEVEL_11_0.0 {
        return Err(windows::core::Error::empty());
    }
    Ok((device, context))
}

// ---------------------------------------------------------------------------
// CPU read-back
// ---------------------------------------------------------------------------

struct Readback {
    staging: Option<(u32, u32, ID3D11Texture2D)>,
    pool: FramePool,
}

impl Readback {
    fn new() -> Self {
        Self {
            staging: None,
            pool: FramePool::default(),
        }
    }

    fn frame(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        w: u32,
        h: u32,
        format: DXGI_FORMAT,
    ) -> anyhow::Result<VideoFrame> {
        if self
            .staging
            .as_ref()
            .is_none_or(|(sw, sh, _)| (*sw, *sh) != (w, h))
        {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut texture: Option<ID3D11Texture2D> = None;
            // SAFETY: the description is valid and `texture` receives the resource.
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
            self.staging = Some((w, h, texture.ok_or_else(windows::core::Error::empty)?));
        }
        let (_, _, staging) = self.staging.as_ref().expect("made above");
        // SAFETY: same size/format; a staging copy is synchronous at `Map`.
        unsafe { context.CopyResource(staging, source) };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the staging texture is not bound elsewhere, and `mapped` receives the rows.
        unsafe { context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))? };
        let row = w as usize * 4;
        let (mut pixels, _) = self.pool.take(row * h as usize);
        let pitch = mapped.RowPitch as usize;
        for y in 0..h as usize {
            // SAFETY: the mapped buffer is at least `RowPitch * height` bytes.
            let src = unsafe {
                std::slice::from_raw_parts((mapped.pData as *const u8).add(y * pitch), row)
            };
            pixels[y * row..(y + 1) * row].copy_from_slice(src);
        }
        // SAFETY: unmaps the texture mapped above.
        unsafe { context.Unmap(staging, 0) };
        let frame = VideoFrame::new(w, h, pixels);
        self.pool.track(&frame);
        Ok(frame)
    }
}

// ---------------------------------------------------------------------------
// Capture thread
// ---------------------------------------------------------------------------

fn prepare(
    session: &Session,
    capture_cursor: bool,
) -> (Option<Ring>, Option<ToneMapper>, Option<CursorCapture>) {
    let ring = Ring::new(
        &session.device,
        &session.context,
        session.width,
        session.height,
    )
    .map_err(|e| log::warn!("DXGI ring: {e:#}"))
    .ok();
    let tonemap = if session.hdr() {
        ToneMapper::new(&session.device, session.hdr_white.unwrap_or(203.0))
            .map_err(|e| log::warn!("DXGI tone-map: {e:#}"))
            .ok()
    } else {
        None
    };
    let cursor = if capture_cursor {
        CursorCapture::new(&session.device)
            .map_err(|e| log::warn!("DXGI cursor compositor unavailable: {e:#}"))
            .ok()
    } else {
        None
    };
    (ring, tonemap, cursor)
}

/// Copy an already-acquired surface straight into the copy ring (the DXGI fallback).
fn copy_to_ring(
    ring: &mut Ring,
    context: &ID3D11DeviceContext,
    src: &ID3D11Texture2D,
) -> anyhow::Result<Option<VideoFrame>> {
    let Some(i) = ring.acquire() else {
        return Ok(None);
    };
    // SAFETY: both BGRA8 textures are the same size on the same device.
    unsafe { context.CopyResource(&ring.slot_texture(i), src) };
    Ok(Some(ring.publish_current(i, context)?))
}

/// Record the publish time and the largest gap between publishes (a diagnostic).
fn record_publish(stats: &mut Stats) {
    let at = Instant::now();
    if let Some(last) = stats.last_publish {
        stats.max_gap_us = stats
            .max_gap_us
            .max(at.saturating_duration_since(last).as_micros() as u64);
    }
    stats.last_publish = Some(at);
}

#[allow(clippy::too_many_arguments)]
fn run(
    monitor_index: usize,
    display_id: Option<ferrous_core::DisplayId>,
    canvas_fps: u32,
    max_fps: u32,
    capture_cursor: bool,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    start: std::sync::mpsc::SyncSender<Result<Info, String>>,
) {
    let _timer = TimerResolution::new();
    let _display = DisplayAwake::new();
    let wait_timer = WaitTimer::new();
    let interval = acquire_interval(canvas_fps, max_fps);

    let mut session = match Session::open(monitor_index, display_id.as_ref()) {
        Ok(s) => s,
        Err(e) => {
            let _ = start.send(Err(format!("{e:#}")));
            shared.alive.store(false, Ordering::Relaxed);
            return;
        }
    };
    // Build the ring, tone mapper and cursor before the first frame: compiling shaders or allocating
    // four shared textures on the first captured frame would show up as a stutter at source start.
    let (mut ring, mut tonemap, mut cursor) =
        prepare(&session, capture_cursor && session.rotation_ok);
    // Held DXGI is opt-in and bounded to one frame: AcquireNextFrame is exclusive, so unlike WGC
    // there is no pool of 2–3 surfaces. Cursor overlays and HDR stay on the copy ring (the cursor is
    // drawn into that ring; tone-mapping already targets a ring slot).
    let hold_env = std::env::var("FERROUS_CAPTURE_HOLD_DXGI").is_ok_and(|v| v == "1");
    let mut held_mode = hold_env
        && crate::gpu_capture()
        && !session.hdr()
        && !capture_cursor
        && session.rotation_ok;
    let mut held = if held_mode {
        match HeldRing::new(
            &session.device,
            &session.context,
            session.width,
            session.height,
        ) {
            Ok(r) => Some(r),
            Err(e) => {
                log::warn!("DXGI held capture unavailable ({e}); copying frames");
                held_mode = false;
                None
            }
        }
    } else {
        None
    };
    if !hold_env {
        log::info!(
            "DXGI capture: copying frames into the ring (AcquireNextFrame is exclusive; set \
             FERROUS_CAPTURE_HOLD_DXGI=1 to try holding the surface)"
        );
    } else if capture_cursor && !session.hdr() {
        log::info!("DXGI capture: capturing the cursor, so frames are copied into the ring");
    }
    let mut next_ring_try = Instant::now();
    let mut next_tonemap_try = Instant::now();
    let mut next_cursor_try = Instant::now();
    if start.send(Ok(session.info())).is_err() {
        return;
    }

    let mut readback = Readback::new();
    let mut stats = Stats {
        last_log: shared.stats_on.then(Instant::now),
        ..Stats::default()
    };
    let mut next = Instant::now();
    let mut failures = 0u32;
    // Persistent per-frame failures must not write 60 log lines a second on the capture thread.
    let mut next_warn = Instant::now();
    macro_rules! warn_rate {
        ($($arg:tt)*) => {
            if Instant::now() >= next_warn {
                log::warn!($($arg)*);
                next_warn = Instant::now() + Duration::from_secs(5);
            }
        };
    }

    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next > now + SCHEDULE_SLACK {
            match &wait_timer {
                Some(timer) => timer.wait_until(next),
                None => std::thread::sleep(next - now),
            }
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let scheduled = next;
        let (w, h) = (session.width, session.height);

        let now = Instant::now();
        if ring.as_ref().is_none_or(|r| r.size() != (w, h)) && now >= next_ring_try {
            match Ring::new(&session.device, &session.context, w, h) {
                Ok(r) => ring = Some(r),
                Err(e) => {
                    log::warn!("DXGI ring: {e:#}");
                    next_ring_try = now + Duration::from_secs(1);
                }
            }
        }
        if held_mode && held.as_ref().is_none_or(|r| r.size() != (w, h)) {
            match HeldRing::new(&session.device, &session.context, w, h) {
                Ok(r) => held = Some(r),
                Err(e) => {
                    log::warn!("DXGI held ring: {e:#}; copying frames");
                    held_mode = false;
                    held = None;
                }
            }
        }
        if session.hdr() && tonemap.is_none() && now >= next_tonemap_try {
            match ToneMapper::new(&session.device, session.hdr_white.unwrap_or(203.0)) {
                Ok(t) => tonemap = Some(t),
                Err(e) => {
                    log::warn!("DXGI tone-map: {e:#}");
                    next_tonemap_try = now + Duration::from_secs(1);
                }
            }
        }
        if capture_cursor && session.rotation_ok && cursor.is_none() && now >= next_cursor_try {
            match CursorCapture::new(&session.device) {
                Ok(c) => cursor = Some(c),
                Err(e) => {
                    log::warn!("DXGI cursor compositor unavailable: {e:#}");
                    next_cursor_try = now + Duration::from_secs(1);
                }
            }
        }

        // DXGI allows one acquired frame at a time. Before acquiring, let go of a held frame whose
        // consumer has already taken its own clone, and skip ticks while a consumer still holds it:
        // `AcquireNextFrame` would fail otherwise.
        let mut skip_acquire = false;
        if held_mode && shared.gpu_on() {
            if let Some(held_ring) = held.as_mut() {
                if shared.gpu_polled.load(Ordering::Relaxed) {
                    // The consumer has its own clone; the source's reference is no longer needed.
                    let pending = shared.latest_gpu.lock().take();
                    if held_ring.consumer_outstanding() == 0 {
                        // Nobody but us: let go and release the duplication frame.
                        drop(pending);
                        held_ring.release_unheld();
                    } else {
                        // Still out: put the frame back so polls keep seeing it while we wait.
                        if pending.is_some() {
                            *shared.latest_gpu.lock() = pending;
                        }
                        let limit = DXGI_HOLD_LIMIT.max(interval * 2);
                        if held_ring.oldest_age().is_some_and(|age| age >= limit) {
                            stats.held_forced += held_ring.force_release_older_than(limit) as u64;
                            stats.fallbacks += 1;
                            held_mode = false;
                            log::warn!(
                                "DXGI capture: held frame outlived the watchdog; copying from now on"
                            );
                        } else {
                            stats.held_stalls += 1;
                            skip_acquire = true;
                        }
                    }
                } else {
                    // Published but not polled yet: keep it available for the next poll.
                    stats.held_stalls += 1;
                    skip_acquire = true;
                }
            }
        }

        if skip_acquire {
            next = next_after_timeout(scheduled, Instant::now(), interval);
        } else {
            match session.acquire(ACQUIRE_WAIT_MS) {
                Ok(Some(texture)) => {
                    failures = 0;
                    stats.acquired += 1;
                    if held_mode && shared.gpu_on() {
                        if let Some(held_ring) = held.as_mut() {
                            // CPU consumers read the held surface before it is handed off.
                            if shared.cpu_needed() {
                                match readback.frame(
                                    &session.device,
                                    &session.context,
                                    &texture,
                                    w,
                                    h,
                                    DXGI_FORMAT_B8G8R8A8_UNORM,
                                ) {
                                    Ok(frame) => {
                                        *shared.latest.lock() = Some(frame);
                                        stats.cpu_path += 1;
                                    }
                                    Err(e) => warn_rate!("DXGI CPU read-back failed: {e:#}"),
                                }
                            }
                            let Some((texture, hold)) = session.take_held() else {
                                stats.dropped += 1;
                                next = next_after_timeout(scheduled, Instant::now(), interval);
                                continue;
                            };
                            match held_ring.publish(&texture, hold) {
                                Ok(Some(frame)) => {
                                    *shared.latest_gpu.lock() = Some(frame);
                                    shared.gpu_polled.store(false, Ordering::Relaxed);
                                    stats.published += 1;
                                    stats.held_path += 1;
                                    stats.held_max = stats.held_max.max(1);
                                    record_publish(&mut stats);
                                }
                                Ok(None) => {
                                    stats.dropped += 1;
                                }
                                Err(Rejected {
                                    error: HeldError::Full,
                                    hold,
                                }) => {
                                    drop(hold);
                                    stats.dropped += 1;
                                }
                                Err(Rejected { error, hold }) => {
                                    log::warn!(
                                        "DXGI capture: holding the desktop surface failed ({error}); copying from now on"
                                    );
                                    held_mode = false;
                                    stats.fallbacks += 1;
                                    if let Some(ring_ref) = ring.as_mut() {
                                        match copy_to_ring(ring_ref, &session.context, &texture) {
                                            Ok(Some(frame)) => {
                                                *shared.latest_gpu.lock() = Some(frame);
                                                shared.gpu_polled.store(false, Ordering::Relaxed);
                                                stats.published += 1;
                                                stats.gpu_path += 1;
                                                stats.copies += 1;
                                                record_publish(&mut stats);
                                            }
                                            Ok(None) => stats.dropped += 1,
                                            Err(e) => warn_rate!("DXGI copy failed: {e:#}"),
                                        }
                                    }
                                    // ReleaseFrame after the copy is submitted.
                                    drop(hold);
                                }
                            }
                            next = next_after_success(scheduled, Instant::now(), interval);
                        } else {
                            next = next_after_timeout(scheduled, Instant::now(), interval);
                        }
                    } else {
                        // Take the ring so the borrow ends before any recovery path replaces it.
                        let mut ring_now = ring.take();
                        let slot = ring_now.as_mut().and_then(Ring::acquire);
                        let mut keep_ring = ring_now.is_some();
                        let mut copied = false;
                        if let (Some(i), Some(ring_ref)) = (slot, ring_now.as_mut()) {
                            let rtv = ring_ref.slot_rtv(i);
                            let mut ok = true;
                            if let Some(tm) = tonemap.as_mut() {
                                let started = shared.stats_on.then(Instant::now);
                                match tm.run_into(
                                    &session.device,
                                    &session.context,
                                    &texture,
                                    w,
                                    h,
                                    &rtv,
                                ) {
                                    Ok(()) => {
                                        if let Some(started) = started {
                                            stats.tone_mapped += 1;
                                            stats.tonemap_us +=
                                                started.elapsed().as_micros() as u64;
                                        }
                                    }
                                    Err(e) => {
                                        warn_rate!("DXGI tone-map failed: {e:#}");
                                        ok = false;
                                    }
                                }
                            } else if session.hdr() {
                                // HDR but the tone mapper is not ready yet: copying FP16 into a BGRA
                                // ring would be invalid, so drop this frame and retry next tick.
                                ok = false;
                            } else {
                                // SAFETY: both BGRA8 textures are the same size on the same device.
                                unsafe {
                                    session
                                        .context
                                        .CopyResource(&ring_ref.slot_texture(i), &texture);
                                }
                                copied = true;
                            }
                            if ok {
                                let origin = session.origin;
                                if let Some(c) = cursor.as_mut() {
                                    if c.update(&session.device) {
                                        c.draw(&session.context, &rtv, w, h, origin);
                                    }
                                }
                                // Publish (fence signal + flush) first, then release: the flush
                                // submits the tone-map/copy that samples the duplication surface,
                                // so DWM cannot recycle it under a draw that is only recorded, not
                                // submitted.
                                let published = ring_ref.publish_current(i, &session.context);
                                if let Err(e) = session.release() {
                                    log::info!("DXGI capture: {e:#}; recreating");
                                    stats.lost += 1;
                                    keep_ring = false;
                                }
                                match published {
                                    Ok(frame) => {
                                        *shared.latest_gpu.lock() = Some(frame);
                                        shared.gpu_polled.store(false, Ordering::Relaxed);
                                        stats.published += 1;
                                        stats.gpu_path += 1;
                                        if copied {
                                            stats.copies += 1;
                                        }
                                        record_publish(&mut stats);
                                        if shared.cpu_needed() {
                                            match readback.frame(
                                                &session.device,
                                                &session.context,
                                                &ring_ref.slot_texture(i),
                                                w,
                                                h,
                                                DXGI_FORMAT_B8G8R8A8_UNORM,
                                            ) {
                                                Ok(frame) => {
                                                    *shared.latest.lock() = Some(frame);
                                                    stats.cpu_path += 1;
                                                }
                                                Err(e) => {
                                                    warn_rate!("DXGI CPU read-back failed: {e:#}")
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        warn_rate!("DXGI publish failed: {e:#}");
                                        shared.gpu.store(false, Ordering::Relaxed);
                                        *shared.latest_gpu.lock() = None;
                                        keep_ring = false;
                                    }
                                }
                                // A failed release still leaves a usable published frame, and the
                                // next acquire reports ACCESS_LOST; the loop above recovers.
                            } else {
                                let _ = session.release();
                            }
                        } else {
                            // No free slot: drop the frame without any GPU work.
                            let _ = session.release();
                            stats.dropped += 1;
                        }
                        ring = if keep_ring { ring_now } else { None };
                        if !keep_ring {
                            tonemap = None;
                            cursor = None;
                            // Do not rebuild four shared textures every tick while publish fails.
                            next_ring_try = Instant::now() + Duration::from_secs(1);
                        }
                        next = next_after_success(scheduled, Instant::now(), interval);
                    }
                }
                Ok(None) => {
                    stats.timeouts += 1;
                    next = next_after_timeout(scheduled, Instant::now(), interval);
                }
                Err(e) => {
                    stats.lost += 1;
                    failures += 1;
                    log::info!("DXGI capture: {e:#}; recreating ({failures})");
                    ring = None;
                    tonemap = None;
                    cursor = None;
                    held = None;
                    held_mode = false;
                    *shared.latest_gpu.lock() = None;
                    shared.gpu_polled.store(false, Ordering::Relaxed);
                    let backoff = match failures {
                        1 => Duration::from_millis(100),
                        2 => Duration::from_millis(250),
                        3 => Duration::from_millis(500),
                        4..=6 => Duration::from_secs(1),
                        _ => Duration::from_secs(3),
                    };
                    std::thread::sleep(backoff);
                    // The new duplication is created on the same device/output. If that fails (a
                    // lost device), let the engine retire and recreate the source instead of
                    // retrying a dead device forever.
                    readback = Readback::new();
                    next_ring_try = Instant::now();
                    next_tonemap_try = Instant::now();
                    next_cursor_try = Instant::now();
                    if let Err(e) = session.reopen() {
                        log::warn!("DXGI capture: reopen failed: {e:#}; restarting the source");
                        shared.alive.store(false, Ordering::Relaxed);
                        break;
                    }
                    next = Instant::now();
                }
            }
        }

        if let Some(last) = stats.last_log {
            let elapsed = last.elapsed();
            if elapsed >= STATS_INTERVAL {
                stats.last_log = Some(Instant::now());
                log::info!("{}", stats_line((w, h), &stats, elapsed, session.hdr()));
                stats.acquired = 0;
                stats.published = 0;
                stats.dropped = 0;
                stats.timeouts = 0;
                stats.lost = 0;
                stats.gpu_path = 0;
                stats.held_path = 0;
                stats.cpu_path = 0;
                stats.copies = 0;
                stats.held_stalls = 0;
                stats.held_forced = 0;
                stats.fallbacks = 0;
                stats.held_max = 0;
                stats.tone_mapped = 0;
                stats.tonemap_us = 0;
                stats.max_gap_us = 0;
            }
        }
    }
    let _ = session.release();
    shared.alive.store(false, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Public source
// ---------------------------------------------------------------------------

pub struct DxgiDisplaySource {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DxgiDisplaySource {
    pub fn monitor(
        index: usize,
        display_id: Option<ferrous_core::DisplayId>,
        capture_cursor: bool,
        canvas_fps: u32,
        max_fps: u32,
    ) -> anyhow::Result<Self> {
        let stats_on = std::env::var("FERROUS_CAPTURE_STATS").is_ok_and(|v| v == "1");
        let shared = Arc::new(Shared::new(stats_on));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let thread_shared = shared.clone();
        let thread_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("ferrous-dxgi".into())
            .spawn(move || {
                run(
                    index,
                    display_id,
                    canvas_fps,
                    max_fps,
                    capture_cursor,
                    thread_shared,
                    thread_stop,
                    tx,
                )
            })
            .context("spawn DXGI capture thread")?;

        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(info)) => {
                log::info!(
                    "DXGI GPU capture: sharing captured frames on the GPU ({}x{} @ {:.0} Hz, {:?}, origin {:?})",
                    info.width,
                    info.height,
                    info.refresh_hz,
                    info.format,
                    info.origin
                );
                Ok(Self {
                    shared,
                    stop,
                    thread: Some(thread),
                })
            }
            Ok(Err(e)) => {
                stop.store(true, Ordering::Relaxed);
                Err(anyhow!("DXGI capture failed to start: {e}"))
            }
            Err(_) => {
                // The start call can block in a hung driver. Drop the handle rather than joining an
                // uncancellable thread; it checks `stop` and exits once the call returns.
                stop.store(true, Ordering::Relaxed);
                Err(anyhow!("DXGI capture did not start within 5 s"))
            }
        }
    }
}

impl crate::Source for DxgiDisplaySource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        self.shared.cpu_wanted.store(
            self.shared.epoch.elapsed().as_millis() as u64,
            Ordering::Relaxed,
        );
        self.shared.latest.lock().clone()
    }

    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        let frame = self.shared.latest_gpu.lock().clone();
        if frame.is_some() {
            self.shared.gpu_polled.store(true, Ordering::Relaxed);
        }
        frame
    }

    fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
            && self.thread.as_ref().is_none_or(|t| !t.is_finished())
    }
}

impl Drop for DxgiDisplaySource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Give the thread a moment to release the duplication, but never join a driver call that
        // can block: the engine retires sources on its own thread.
        if let Some(thread) = self.thread.take() {
            let finished = Arc::new(AtomicBool::new(false));
            let flag = finished.clone();
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            std::thread::spawn(move || {
                let _ = thread.join();
                flag.store(true, Ordering::Relaxed);
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquisition_is_paced_but_never_above_60_hz() {
        let ms = |fps: u32| Duration::from_secs_f64(1.0 / f64::from(fps));
        assert_eq!(acquire_interval(0, 0), ms(60));
        assert_eq!(acquire_interval(60, 0), ms(60));
        assert_eq!(acquire_interval(30, 0), ms(30));
        assert_eq!(acquire_interval(240, 0), ms(60));
        assert_eq!(acquire_interval(0, 144), ms(60));
        assert_eq!(acquire_interval(0, 30), ms(30));
    }

    #[test]
    fn the_schedule_does_not_drift_or_burst() {
        let t = Instant::now();
        let gap = Duration::from_millis(16);
        // Processing finishes early: the next slot is the scheduled one.
        assert_eq!(
            next_after_success(t, t + Duration::from_millis(4), gap),
            t + gap
        );
        // One overrun slot is skipped, not added to every later frame.
        assert_eq!(
            next_after_success(t, t + Duration::from_millis(20), gap),
            t + Duration::from_millis(32)
        );
        // A long stall re-bases from now.
        assert_eq!(
            next_after_success(t, t + Duration::from_millis(40), gap),
            t + Duration::from_millis(40) + gap
        );
        // Timeouts always land on the next slot, never in the past.
        assert_eq!(
            next_after_timeout(t, t + Duration::from_millis(20), gap),
            t + Duration::from_millis(32)
        );
    }

    #[test]
    fn stats_report_copies_per_published_frame_and_the_held_path() {
        let copied = Stats {
            acquired: 60,
            published: 60,
            copies: 60,
            gpu_path: 60,
            ..Stats::default()
        };
        let line = stats_line((3840, 2160), &copied, Duration::from_secs(1), false);
        assert!(line.contains("copies 1.0/frame"), "{line}");
        assert!(line.ends_with("path gpu"), "{line}");

        let held = Stats {
            acquired: 60,
            published: 60,
            held_path: 60,
            held_max: 1,
            ..Stats::default()
        };
        let line = stats_line((3840, 2160), &held, Duration::from_secs(1), false);
        assert!(line.contains("copies 0.0/frame"), "{line}");
        assert!(line.contains("held max 1"), "{line}");
        assert!(line.ends_with("path held"), "{line}");
    }
}
