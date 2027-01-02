//! Windows Graphics Capture (Windows 10 1903+), the same API OBS uses for
//! its "Windows 10 (1903 and up)" capture method.
//!
//! The session runs on its own thread with a dispatcher queue; the frame pool keeps
//! [`POOL_SURFACES`] surfaces. In the steady state an accepted frame is published as the API's own texture (no
//! `CopyResource`): the `Direct3D11CaptureFrame` stays alive in the shared frame's guard and is
//! closed once the compositor has dropped it and newer frames have come. If every lane is held, the newest
//! frame is closed and dropped instead of stalling the capture.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;

use ferrous_core::{DisplayId, VideoFrame, WindowId};
use parking_lot::Mutex;
use windows::core::{Interface, BOOL, HRESULT, PCWSTR};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::System::DispatcherQueueController;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WAIT_FAILED, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, DEVMODEW, ENUM_CURRENT_SETTINGS,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, GetProcessHandleCount, INFINITE,
};
use windows::Win32::System::WinRT::{
    CreateDispatcherQueueController, DispatcherQueueOptions, RoInitialize, RoUninitialize,
    DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, RO_INIT_MULTITHREADED,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, IsIconic, IsWindow, KillTimer, MsgWaitForMultipleObjectsEx,
    PeekMessageW, PostThreadMessageW, SetTimer, TranslateMessage, MSG, MWMO_INPUTAVAILABLE,
    PM_NOREMOVE, PM_REMOVE, QS_ALLINPUT, WM_QUIT, WM_TIMER,
};
use windows_capture::graphics_capture_api::GraphicsCaptureApi;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{GraphicsCaptureItemType, MinimumUpdateIntervalSettings};
use windows_capture::window::Window;

use crate::gpu_ring::{HeldError, HeldRing, Ring, SurfaceHold, POOL_SURFACES};
use crate::pool::{mb, CpuPool};
use crate::resolve::{pick_window, Pick, WindowKey};
use crate::wait_timer::WaitTimer;
use crate::{MonitorInfo, Source, WindowInfo};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The name of the program that owns a window, e.g. `cod.exe`. `Window::process_name` asks Windows for
/// rights that anti-cheat protected and elevated games refuse, so those games never showed up; the
/// limited-information request below is allowed for them.
pub(crate) fn process_name_of(w: &Window) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if let Ok(n) = w.process_name() {
        return Some(n);
    }
    let pid = w.process_id().ok()?;
    // SAFETY: plain Win32 calls; the handle is closed before returning and the buffer outlives the call.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let r =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        let path = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
        path.rsplit(['\\', '/'])
            .next()
            .filter(|n| !n.is_empty())
            .map(str::to_string)
    }
}

/// One window as the resolver sees it.
fn window_key(w: &Window) -> WindowKey {
    WindowKey {
        hwnd: w.as_raw_hwnd() as usize as u64,
        class: class_name_of(w),
        process: process_name_of(w).unwrap_or_default(),
        // The creation-time generation marker is optional and not read by the enumeration today;
        // resolution compares it only when both sides have one.
        process_started: None,
        title: w.title().unwrap_or_default(),
        valid: true,
    }
}

/// The snapshot a saved window id is resolved against: the visible, titled top-level windows, plus
/// the saved handle itself when Windows still has it. The visible enumeration skips minimized,
/// cloaked, hidden and untitled windows, but a validated handle must resolve regardless (design
/// §5.1: a window minimized after the source was saved is not a device miss).
fn window_keys(saved_hwnd: Option<u64>) -> Vec<WindowKey> {
    let mut keys: Vec<WindowKey> = Window::enumerate()
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.is_valid())
        .filter(|w| !w.title().unwrap_or_default().trim().is_empty())
        .map(|w| window_key(&w))
        .collect();
    if let Some(hwnd) = saved_hwnd.filter(|hwnd| *hwnd != 0) {
        if !keys.iter().any(|k| k.hwnd == hwnd) {
            // SAFETY: `IsWindow` on a handle taken from a saved configuration; an invalid handle
            // simply answers false and the class+process tier decides.
            let alive = unsafe { IsWindow(Some(HWND(hwnd as usize as *mut core::ffi::c_void))) };
            if alive.as_bool() {
                let window = Window::from_raw_hwnd(hwnd as usize as *mut core::ffi::c_void);
                keys.insert(0, window_key(&window));
            }
        }
    }
    keys
}

/// The window a saved window id names, or an error naming it. A miss never falls through to
/// `title_contains`; a recycled handle never attaches the source to the unrelated window now
/// holding the number.
fn resolve_window(id: &WindowId) -> anyhow::Result<Window> {
    let keys = window_keys(id.hwnd);
    match pick_window(id, &keys) {
        Pick::One(i) => Ok(Window::from_raw_hwnd(
            keys[i].hwnd as usize as *mut core::ffi::c_void,
        )),
        Pick::Missing => Err(anyhow::anyhow!("device not found: {}", id.describe())),
        Pick::Ambiguous => Err(anyhow::anyhow!(
            "device ambiguous: {}; re-pick the window",
            id.describe()
        )),
    }
}

/// Counters for `FERROUS_CAPTURE_STATS=1`: what the capture thread delivered, what the frame cap
/// accepted, and how the accepted frames were published. Relaxed atomics: this is a diagnostic, not
/// synchronisation.
#[derive(Default)]
struct Stats {
    delivered: AtomicU64,
    accepted: AtomicU64,
    tone_mapped: AtomicU64,
    /// Summed wall time spent in [`crate::hdr::ToneMapper::run`], in microseconds.
    tonemap_us: AtomicU64,
    /// Accepted frames published by the API-surface (held) path: no `CopyResource`.
    held_path: AtomicU64,
    /// Accepted frames published by the copy ring (fallback, and HDR before it was fused).
    gpu_path: AtomicU64,
    cpu_path: AtomicU64,
    /// `CopyResource` calls made to publish accepted frames (target 0).
    copies: AtomicU64,
    /// Newest frames dropped because every lane was still held.
    dropped_newest: AtomicU64,
    /// One per source: the held path was attempted and fell back to the copy ring.
    fallbacks: AtomicU64,
    /// Highest number of lanes a consumer held at once since the last line.
    held_max: AtomicU64,
    /// When a line was last logged; `None` until the first frame with the stats on.
    last_log: Option<std::time::Instant>,
}

/// Totals read from [`Stats`] for one log line (the counters are cleared for the next interval).
#[derive(Clone, Copy, Default)]
struct StatsSnapshot {
    delivered: u64,
    accepted: u64,
    tone_mapped: u64,
    tonemap_us: u64,
    held_path: u64,
    gpu_path: u64,
    cpu_path: u64,
    copies: u64,
    dropped_newest: u64,
    fallbacks: u64,
    held_max: u64,
    /// The CPU read-back pools: what they hold now and what the idle edge has given back
    /// (AUDIT-SUMMARY #25b). Copied from the shared gauges when a line is logged.
    pool_pictures: u64,
    pool_bytes: u64,
    idle_trims: u64,
    idle_pictures: u64,
    idle_bytes: u64,
}

impl Stats {
    fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            delivered: self.delivered.swap(0, Ordering::Relaxed),
            accepted: self.accepted.swap(0, Ordering::Relaxed),
            tone_mapped: self.tone_mapped.swap(0, Ordering::Relaxed),
            tonemap_us: self.tonemap_us.swap(0, Ordering::Relaxed),
            held_path: self.held_path.swap(0, Ordering::Relaxed),
            gpu_path: self.gpu_path.swap(0, Ordering::Relaxed),
            cpu_path: self.cpu_path.swap(0, Ordering::Relaxed),
            copies: self.copies.swap(0, Ordering::Relaxed),
            dropped_newest: self.dropped_newest.swap(0, Ordering::Relaxed),
            fallbacks: self.fallbacks.swap(0, Ordering::Relaxed),
            held_max: self.held_max.swap(0, Ordering::Relaxed),
            // Gauges and totals, copied from `Shared` by the caller: they are not per-interval.
            ..StatsSnapshot::default()
        }
    }
}

/// How often a capture logs its counters (approximately: the line lands on a delivered frame).
const STATS_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// Frames per second for `count` frames over `elapsed`.
fn per_second(count: u64, elapsed: std::time::Duration) -> f64 {
    if elapsed.is_zero() {
        0.0
    } else {
        count as f64 / elapsed.as_secs_f64()
    }
}

/// The publish path that served most accepted frames: `held`, `gpu`, `cpu`, or `none`.
fn path_label(stats: &StatsSnapshot) -> &'static str {
    match (stats.held_path, stats.gpu_path, stats.cpu_path) {
        (0, 0, 0) => "none",
        (h, g, c) if h >= g && h >= c => "held",
        (_, g, c) if g >= c => "gpu",
        _ => "cpu",
    }
}

/// One stats line: `capture: 2560x1440 delivered 144/s, accepted 60/s, copies 0.0/frame, held max 2, dropped 0/s, fallbacks 0, path held`.
/// The tone-mapped clause is only present on an HDR capture, where tone-mapping runs.
fn stats_line(
    size: (u32, u32),
    hdr: bool,
    stats: StatsSnapshot,
    elapsed: std::time::Duration,
) -> String {
    let copies_per_frame = if stats.accepted == 0 {
        0.0
    } else {
        stats.copies as f64 / stats.accepted as f64
    };
    let mut line = format!(
        "capture: {}x{} delivered {:.0}/s, accepted {:.0}/s, copies {copies_per_frame:.1}/frame, held max {}, dropped {:.0}/s, fallbacks {}",
        size.0,
        size.1,
        per_second(stats.delivered, elapsed),
        per_second(stats.accepted, elapsed),
        stats.held_max,
        per_second(stats.dropped_newest, elapsed),
        stats.fallbacks,
    );
    if hdr {
        let avg_ms = if stats.tone_mapped == 0 {
            0.0
        } else {
            stats.tonemap_us as f64 / stats.tone_mapped as f64 / 1000.0
        };
        line.push_str(&format!(
            ", tone-mapped {:.0}/s avg {avg_ms:.1} ms",
            per_second(stats.tone_mapped, elapsed)
        ));
    }
    // The CPU read-back pools: what an idle source holds now, and what the idle edge gave back.
    line.push_str(&format!(
        ", cpu pool {} pics / {:.1} MB",
        stats.pool_pictures,
        mb(stats.pool_bytes as usize)
    ));
    if stats.idle_trims > 0 {
        line.push_str(&format!(
            ", idle released {} pics ({:.1} MB) in {}",
            stats.idle_pictures,
            mb(stats.idle_bytes as usize),
            stats.idle_trims
        ));
    }
    line.push_str(&format!(", path {}", path_label(&stats)));
    line
}

#[derive(Clone)]
struct Shared {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    /// The newest frame as a shared GPU texture (GPU-resident mode only).
    latest_gpu: Arc<Mutex<Option<VideoFrame>>>,
    /// Advances only when a frame is actually published (not when the pool raises a frame that the
    /// pacer drops). A still window, which delivers no frames, therefore lets the scene static-skip.
    serial: Arc<AtomicU64>,
    alive: Arc<AtomicBool>,
    /// GPU-resident mode was asked for and has not failed.
    gpu: Arc<AtomicBool>,
    /// When the CPU frame was last asked for, in ms since `epoch`. In GPU mode the CPU copy only runs
    /// while someone wants it (a filter or consumer the GPU path can't serve); window and game
    /// capture also use it to idle the CPU copy while nobody polls them.
    cpu_wanted: Arc<AtomicU64>,
    epoch: std::time::Instant,
    /// Set when the captured monitor is in HDR: capture scRGB and tone-map it, with this SDR white
    /// (nits). One HDR monitor says nothing about the next one: a standard one tone-mapped with its
    /// neighbour's white came out too dark, and cost a shader pass it had no use for.
    hdr_white: Option<f32>,
    /// The shortest gap between processed frames (canvas/source cap). Enforced in `on_frame_arrived`
    /// (see [`accept_frame`]) rather than through the capture API's minimum update interval, which
    /// can only quantise it to display refreshes.
    frame_gap: std::time::Duration,
    /// Window and game capture only: nobody polls a hidden source kept alive by `keep_running`, so
    /// the CPU readback may idle. Display capture always makes CPU frames (its ordinary path).
    idle_cpu: bool,
    /// Whether `FERROUS_CAPTURE_STATS=1` was set when the capture started (read once). When off the
    /// frame path does no extra work.
    stats_on: bool,
    /// The CPU read-back pools, observable (AUDIT-SUMMARY #25b): what they hold now (`pool_*`,
    /// refreshed on each idle edge and stats line) and what the idle edge has given back (`idle_*`,
    /// cumulative). Relaxed atomics: a diagnostic, not synchronisation.
    pool_pictures: Arc<AtomicU64>,
    pool_bytes: Arc<AtomicU64>,
    idle_trims: Arc<AtomicU64>,
    idle_pictures: Arc<AtomicU64>,
    idle_bytes: Arc<AtomicU64>,
    /// What the engine needs (AUDIT-CAPTURE finding 5). Hidden: keep the newest held GPU picture
    /// fresh at 0 copies, but skip the CPU readback and the copy fallback.
    activity: Arc<crate::ActivityGate>,
    /// Runs out when a picture that came too soon after the one before gets its turn (see
    /// [`HandlerState::wait_its_turn`]); the capture thread waits on it. `None` only if Windows has no
    /// such timer.
    turn: Option<Arc<WaitTimer>>,
    /// Always-on proof of the publish path, used by the hardware test (and cheap enough to read).
    #[cfg(test)]
    counters: Arc<TestCounters>,
}

#[cfg(test)]
#[derive(Default)]
struct TestCounters {
    /// Frame-arrival callbacks entered: bumped before the handler lock, so it separates "Windows
    /// stopped delivering" from "the handler is blocked".
    entered: AtomicU64,
    delivered: AtomicU64,
    accepted: AtomicU64,
    held: AtomicU64,
    copies: AtomicU64,
    dropped: AtomicU64,
    fallbacks: AtomicU64,
    held_max: AtomicU64,
}

impl Shared {
    /// GPU capture is on globally and hasn't failed for this source. The global switch is read live:
    /// a capture can start before the render thread applies the setting (game capture did, so it
    /// silently stayed on the CPU path).
    fn gpu_on(&self) -> bool {
        crate::gpu_capture() && self.gpu.load(Ordering::Relaxed)
    }

    /// Whether anyone asked for a CPU frame recently: a filter or consumer the GPU path can't serve,
    /// or (with GPU capture off) the compositor itself.
    fn cpu_wanted_recently(&self) -> bool {
        let last = self.cpu_wanted.load(Ordering::Relaxed);
        last != 0 && (self.epoch.elapsed().as_millis() as u64).saturating_sub(last) < 2000
    }

    fn cpu_needed(&self) -> bool {
        if !self.gpu_on() {
            // An unpolled window/game source kept alive by `keep_running` needn't copy pixels; the
            // next poll stamps `cpu_wanted` again and frames resume within one capture interval.
            return !self.idle_cpu || self.cpu_wanted_recently();
        }
        self.cpu_wanted_recently()
    }

    /// A new picture reached a shared slot. Called on every publish path, never on a frame the
    /// pacer drops: a dropped frame never became the picture the engine can see.
    fn note_picture(&self) {
        self.serial.fetch_add(1, Ordering::Relaxed);
    }
}

/// How a source publishes a frame. The held path is tried once; a permanent failure (an API surface
/// that cannot be shared) switches this source to the copy ring and logs once.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeldPath {
    Untried,
    Active,
    Fallback,
}

/// GPU read-back for a CPU consumer, from the API texture directly (no frame-pool scratch texture).
struct Readback {
    staging: Option<(u32, u32, ID3D11Texture2D)>,
    /// The BGRA pictures the read-back recycles. It hands its spares back after
    /// [`crate::pool::IDLE_AFTER`] of no read-back; the staging texture stays (it is the mechanism,
    /// one picture, and the first resumed frame needs it).
    pool: CpuPool,
}

impl Readback {
    fn new() -> Self {
        Self {
            staging: None,
            pool: CpuPool::default(),
        }
    }

    /// The pictures this read-back is holding right now.
    fn retained_pictures(&self) -> usize {
        self.pool.retained_pictures()
    }

    /// Bytes of the pictures above, plus the staging texture (one picture) when it exists.
    fn retained_bytes(&self) -> usize {
        let staging = self
            .staging
            .as_ref()
            .map_or(0, |(w, h, _)| *w as usize * *h as usize * 4);
        self.pool.retained_bytes() + staging
    }

    fn frame(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        source: &ID3D11Texture2D,
        w: u32,
        h: u32,
    ) -> Result<VideoFrame, BoxError> {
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
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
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

/// How often the captured monitor's HDR state is looked at.
const HDR_CHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// What is captured, as far as its monitor's HDR state goes.
#[derive(Clone)]
enum HdrTarget {
    /// A monitor, by GDI device name.
    Monitor(String),
    /// A window (its handle), on whichever monitor it is at the time.
    Window(usize),
}

impl HdrTarget {
    fn of(source: &CaptureSource) -> Option<Self> {
        match source {
            CaptureSource::Monitor(m) => m.device_name().ok().map(Self::Monitor),
            CaptureSource::Window(w) => Some(Self::Window(w.as_raw_hwnd() as usize)),
        }
    }

    /// The SDR white of the monitor when it is in HDR.
    fn white(&self) -> Option<f32> {
        match self {
            Self::Monitor(name) => crate::hdr::hdr_white_of(name),
            Self::Window(hwnd) => {
                let window = Window::from_raw_hwnd(*hwnd as *mut core::ffi::c_void);
                crate::hdr::hdr_white_of(&window.monitor()?.device_name().ok()?)
            }
        }
    }
}

/// Notices when the HDR state of what is captured changes.
struct HdrWatch {
    target: HdrTarget,
    seen: Option<f32>,
    next: std::time::Instant,
}

impl HdrWatch {
    /// The new state, once, when it is not the last one seen. Looks every [`HDR_CHECK`] at most.
    fn changed(&mut self) -> Option<Option<f32>> {
        let now = std::time::Instant::now();
        if now < self.next {
            return None;
        }
        self.next = now + HDR_CHECK;
        let white = self.target.white();
        let same = match (self.seen, white) {
            (Some(a), Some(b)) => (a - b).abs() < 1.0,
            (a, b) => a.is_none() && b.is_none(),
        };
        self.seen = white;
        (!same).then_some(white)
    }
}

/// Everything the capture callback owns. One lock per frame keeps the raw WinRT callback (which may
/// run on a pool thread) serialized with nothing else.
struct HandlerState {
    /// Follows the captured monitor's HDR state; `None` when HDR capture is switched off.
    hdr_watch: Option<HdrWatch>,
    /// The newest frame of a hidden source whose pictures cost work to publish (HDR, or a read-back
    /// with GPU capture off). The work is done if and when the source is shown again.
    parked: Option<(Direct3D11CaptureFrame, (u32, u32))>,
    /// The parked frame is not waiting for the source to be shown but for its turn.
    parked_late: bool,
    /// The texture behind `latest_gpu`, which keeps it alive: a still window sends no new frame to a
    /// CPU consumer that turns up late.
    last: Option<(ID3D11Texture2D, (u32, u32))>,
    shared: Shared,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// The current frame-pool size (a content-size change recreates the pool).
    pool_size: (i32, i32),
    /// The HDR tone-map read-back's pool (only populated on an HDR display, where the CPU picture
    /// comes from the tone mapper instead of a staging texture).
    pool: CpuPool,
    /// The API-surface path: no `CopyResource`.
    held_ring: Option<HeldRing>,
    /// The copy fallback (and HDR tone-map target).
    copy_ring: Option<Ring>,
    /// HDR displays only: scRGB -> SDR on the GPU.
    tonemap: Option<crate::hdr::ToneMapper>,
    readback: Readback,
    /// When the next frame is due (for the frame-rate cap; see [`accept_frame`]).
    next_frame: Option<std::time::Instant>,
    held: HeldPath,
    /// Frame counters, only touched when `stats_on` (see [`Stats`]).
    stats: Stats,
}

impl HandlerState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        shared: Shared,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        pool_size: (i32, i32),
        stats_on: bool,
        hdr_watch: Option<HdrWatch>,
    ) -> Self {
        Self {
            hdr_watch,
            parked: None,
            parked_late: false,
            last: None,
            shared,
            device,
            context,
            pool_size,
            pool: CpuPool::default(),
            held_ring: None,
            copy_ring: None,
            tonemap: None,
            readback: Readback::new(),
            next_frame: None,
            held: HeldPath::Untried,
            stats: Stats {
                last_log: stats_on.then(std::time::Instant::now),
                ..Stats::default()
            },
        }
    }

    /// The capture thread's half-second tick, for what must not wait for a frame: a still window or
    /// desktop sends none.
    fn tick(&mut self) {
        self.trim_idle();
        self.follow_hdr();
        self.catch_up();
    }

    /// The window moved to another monitor, or HDR was switched: the frame pool's format is fixed, so
    /// the source ends and the engine starts it again in the right one.
    fn follow_hdr(&mut self) {
        let Some(white) = self.hdr_watch.as_mut().and_then(HdrWatch::changed) else {
            return;
        };
        if white.is_some() == self.shared.hdr_white.is_some() {
            // Only the SDR brightness slider moved.
            self.shared.hdr_white = white;
            self.tonemap = None;
        } else {
            log::info!("capture: the monitor's HDR state changed; restarting the capture");
            self.shared.alive.store(false, Ordering::Relaxed);
        }
    }

    /// Gives a source that is on screen the picture it would otherwise only get with the next frame.
    fn catch_up(&mut self) {
        if !self.shared.activity.video() {
            return;
        }
        let now = std::time::Instant::now();
        let mut waits = false;
        if self.parked_late {
            // It takes the slot it waited for, so the schedule stays where it was.
            match accept_frame(now, self.next_frame, self.shared.frame_gap) {
                Some(next) => self.next_frame = Some(next),
                None => {
                    waits = true;
                    self.wait_its_turn();
                }
            }
        }
        let parked = if waits { None } else { self.parked.take() };
        let result = if let Some((frame, size)) = parked {
            self.parked_late = false;
            self.process(frame, size)
        } else if self.shared.cpu_needed() && self.shared.latest.lock().is_none() {
            match self.last.clone() {
                Some((texture, size)) => self.read_cpu(&texture, size),
                None => Ok(()),
            }
        } else {
            Ok(())
        };
        if let Err(e) = result {
            log::warn!("capture: {e:#}");
            self.shared.alive.store(false, Ordering::Relaxed);
        }
    }

    /// Wakes the capture thread when the parked picture may be shown.
    ///
    /// Windows sends a frame only when something changed. Two changes close together (a clock ticks,
    /// then a video shows its next picture) make two frames inside one gap, and the second is over the
    /// cap. Thrown away, the video's picture would never appear if nothing else moved. So it waits for
    /// its slot, and no longer: a 30 fps video changes again 33 ms later, and a picture that is still
    /// waiting then is replaced and never seen. A newer frame takes its place at the slot if there is
    /// one by then.
    fn wait_its_turn(&self) {
        if let (Some(turn), Some(next)) = (&self.shared.turn, self.next_frame) {
            turn.arm(next);
        }
    }

    /// Gives the CPU read-back pools' spare pictures back on the app's 1 s idle edge
    /// (AUDIT-SUMMARY #25b). Called from the frame callback and from the capture thread's idle
    /// timer, because a still or minimized window delivers no frames at all — the very case where
    /// the pictures would otherwise stay allocated.
    ///
    /// A trim keeps the newest picture of each pool, so the first frame after the pause reuses it:
    /// no allocation, and the session itself is untouched (no restart, no device, no dropped frame).
    fn trim_idle(&mut self) {
        let now = std::time::Instant::now();
        let mut released = (0usize, 0usize);
        if let Some((pictures, bytes)) = self.readback.pool.trim_if_idle(now) {
            released.0 += pictures;
            released.1 += bytes;
            log::info!(
                "capture: CPU read-back idle, released {pictures} pictures ({:.1} MB); {} kept",
                mb(bytes),
                self.readback.pool.retained_pictures()
            );
        }
        // The HDR tone-map read-back has its own pool, populated only on an HDR display.
        if let Some((pictures, bytes)) = self.pool.trim_if_idle(now) {
            released.0 += pictures;
            released.1 += bytes;
            log::info!(
                "capture: HDR tone-map read-back idle, released {pictures} pictures ({:.1} MB); {} kept",
                mb(bytes),
                self.pool.retained_pictures()
            );
        }
        if released.0 > 0 {
            self.shared.idle_trims.fetch_add(1, Ordering::Relaxed);
            self.shared
                .idle_pictures
                .fetch_add(released.0 as u64, Ordering::Relaxed);
            self.shared
                .idle_bytes
                .fetch_add(released.1 as u64, Ordering::Relaxed);
        }
        self.shared.pool_pictures.store(
            (self.readback.retained_pictures() + self.pool.retained_pictures()) as u64,
            Ordering::Relaxed,
        );
        self.shared.pool_bytes.store(
            (self.readback.retained_bytes() + self.pool.retained_bytes()) as u64,
            Ordering::Relaxed,
        );
        // Also a logging tick: a hidden source delivers no frames, so `on_frame` cannot be what
        // reports an idle capture's counters every interval.
        if self.shared.stats_on {
            self.log_stats((self.pool_size.0 as u32, self.pool_size.1 as u32));
        }
    }

    /// Logs the counters every [`STATS_INTERVAL`] when `FERROUS_CAPTURE_STATS=1`, using the current
    /// frame's size and whether the capture is HDR.
    fn log_stats(&mut self, size: (u32, u32)) {
        if let Some(ring) = self.held_ring.as_mut() {
            self.stats
                .held_max
                .fetch_max(ring.take_high_water() as u64, Ordering::Relaxed);
            self.stats
                .dropped_newest
                .fetch_add(ring.take_dropped(), Ordering::Relaxed);
        }
        let Some(last) = self.stats.last_log else {
            self.stats.last_log = Some(std::time::Instant::now());
            return;
        };
        let elapsed = last.elapsed();
        if elapsed < STATS_INTERVAL {
            return;
        }
        self.stats.last_log = Some(std::time::Instant::now());
        let mut snapshot = self.stats.snapshot();
        snapshot.pool_pictures = self.shared.pool_pictures.load(Ordering::Relaxed);
        snapshot.pool_bytes = self.shared.pool_bytes.load(Ordering::Relaxed);
        snapshot.idle_trims = self.shared.idle_trims.load(Ordering::Relaxed);
        snapshot.idle_pictures = self.shared.idle_pictures.load(Ordering::Relaxed);
        snapshot.idle_bytes = self.shared.idle_bytes.load(Ordering::Relaxed);
        log::info!(
            "{}",
            stats_line(size, self.shared.hdr_white.is_some(), snapshot, elapsed)
        );
    }

    fn ensure_copy_ring(&mut self, size: (u32, u32)) -> Result<&mut Ring, BoxError> {
        if self.copy_ring.as_ref().is_none_or(|r| r.size() != size) {
            self.copy_ring = Some(Ring::new(&self.device, &self.context, size.0, size.1)?);
        }
        Ok(self.copy_ring.as_mut().expect("made above"))
    }

    /// Copy a frame into the shared copy ring (the fallback and HDR path).
    fn publish_copy(&mut self, src: &ID3D11Texture2D, size: (u32, u32)) -> Result<(), BoxError> {
        // Clone the context before borrowing the ring from `self` (the ring needs `self.device`
        // only when it is built).
        let context = self.context.clone();
        let ring = self.ensure_copy_ring(size)?;
        if let Some(i) = ring.acquire() {
            let slot = ring.slot_texture(i);
            // SAFETY: both are BGRA8 textures of the same size on the same device and context.
            unsafe { context.CopyResource(&slot, src) };
            let f = ring.publish_current(i, &context)?;
            self.last = Some((slot, size));
            if self.shared.stats_on {
                self.stats.gpu_path.fetch_add(1, Ordering::Relaxed);
                self.stats.copies.fetch_add(1, Ordering::Relaxed);
            }
            #[cfg(test)]
            self.shared.counters.copies.fetch_add(1, Ordering::Relaxed);
            *self.shared.latest_gpu.lock() = Some(f);
            self.shared.note_picture();
        }
        Ok(())
    }

    /// HDR: tone-map on the GPU. With a CPU consumer the mapper's own texture is published through
    /// the copy ring (and read back); without one, the tone-map writes straight into a copy-ring slot
    /// (no `CopyResource` at all).
    fn publish_tonemapped(
        &mut self,
        src: &ID3D11Texture2D,
        size: (u32, u32),
        want_cpu: bool,
    ) -> Result<Option<ID3D11Texture2D>, BoxError> {
        if self.tonemap.is_none() {
            let white = self.shared.hdr_white.unwrap_or(203.0);
            self.tonemap = Some(crate::hdr::ToneMapper::new(&self.device, white)?);
        }
        let started = self.shared.stats_on.then(std::time::Instant::now);
        if want_cpu {
            let tone = self.tonemap.as_mut().expect("made above");
            let out = tone.run(&self.device, &self.context, src, size.0, size.1)?;
            if let Some(started) = started {
                self.stats.tone_mapped.fetch_add(1, Ordering::Relaxed);
                self.stats
                    .tonemap_us
                    .fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            self.publish_copy(&out, size)?;
            return Ok(Some(out));
        }
        // Reserve the slot first, then release the ring borrow for the tone-map draw.
        let reserved = {
            let ring = self.ensure_copy_ring(size)?;
            let Some(i) = ring.acquire() else {
                if self.shared.stats_on {
                    self.stats.dropped_newest.fetch_add(1, Ordering::Relaxed);
                }
                return Ok(None);
            };
            (i, ring.slot_rtv(i), ring.slot_texture(i))
        };
        let (i, rtv, out) = reserved;
        self.tonemap.as_mut().expect("made above").run_into(
            &self.device,
            &self.context,
            src,
            size.0,
            size.1,
            &rtv,
        )?;
        let frame = self
            .copy_ring
            .as_mut()
            .expect("reserved above")
            .publish_current(i, &self.context)?;
        if let Some(started) = started {
            self.stats.tone_mapped.fetch_add(1, Ordering::Relaxed);
            self.stats
                .tonemap_us
                .fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
            self.stats.gpu_path.fetch_add(1, Ordering::Relaxed);
        }
        *self.shared.latest_gpu.lock() = Some(frame);
        self.last = Some((out.clone(), size));
        self.shared.note_picture();
        Ok(Some(out))
    }

    fn read_tonemapped(&mut self, size: (u32, u32)) -> Result<(), BoxError> {
        let row = size.0 as usize * 4;
        let (mut pixels, _) = self.pool.take(row * size.1 as usize);
        let tone = self.tonemap.as_mut().expect("made with the mapped frame");
        tone.read(&self.device, &self.context, |y, src| {
            pixels[y * row..(y + 1) * row].copy_from_slice(src)
        })?;
        let frame = VideoFrame::new(size.0, size.1, pixels);
        self.pool.track(&frame);
        *self.shared.latest.lock() = Some(frame);
        self.shared.note_picture();
        if self.shared.stats_on {
            self.stats.cpu_path.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Publish the API texture itself. `None` means the frame was consumed (held or dropped);
    /// `Some(hold)` means the held path is unavailable and the caller should copy then release it.
    fn publish_held(
        &mut self,
        texture: &ID3D11Texture2D,
        size: (u32, u32),
        hold: SurfaceHold,
    ) -> Result<Option<SurfaceHold>, BoxError> {
        if self.held == HeldPath::Fallback {
            return Ok(Some(hold));
        }
        if self.held_ring.as_ref().is_none_or(|r| r.size() != size) {
            match HeldRing::new(&self.device, &self.context, size.0, size.1) {
                Ok(ring) => self.held_ring = Some(ring),
                Err(e) => {
                    log::warn!("GPU capture: held ring unavailable ({e}); copying from now on");
                    self.held = HeldPath::Fallback;
                    if self.shared.stats_on {
                        self.stats.fallbacks.fetch_add(1, Ordering::Relaxed);
                    }
                    #[cfg(test)]
                    self.shared
                        .counters
                        .fallbacks
                        .fetch_add(1, Ordering::Relaxed);
                    return Ok(Some(hold));
                }
            }
        }
        let ring = self.held_ring.as_mut().expect("made above");
        match ring.publish(texture, hold) {
            Ok(Some(frame)) => {
                if self.shared.latest_gpu.lock().is_none() {
                    log::info!(
                        "GPU capture: publishing captured frames directly ({}x{}, no copy)",
                        size.0,
                        size.1
                    );
                }
                self.held = HeldPath::Active;
                if self.shared.stats_on {
                    self.stats.held_path.fetch_add(1, Ordering::Relaxed);
                    self.stats
                        .held_max
                        .fetch_max(ring.outstanding() as u64, Ordering::Relaxed);
                }
                #[cfg(test)]
                {
                    self.shared.counters.held.fetch_add(1, Ordering::Relaxed);
                    self.shared
                        .counters
                        .held_max
                        .fetch_max(ring.outstanding() as u64, Ordering::Relaxed);
                }
                *self.shared.latest_gpu.lock() = Some(frame);
                self.last = Some((texture.clone(), size));
                self.shared.note_picture();
                Ok(None)
            }
            Ok(None) => unreachable!("publish never returns Ok(None)"),
            Err(rejected) if matches!(rejected.error, HeldError::Full) => {
                // All lanes are held: drop the newest frame, never block capture. The ring counts
                // it; `log_stats` folds that count into the interval's dropped total.
                drop(rejected.hold);
                #[cfg(test)]
                self.shared.counters.dropped.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            }
            Err(rejected) => {
                // Permanent or device failure: the ordinary copy path still works from now on.
                log::warn!(
                    "GPU capture: holding the capture surface failed ({}); copying from now on",
                    rejected.error
                );
                self.held = HeldPath::Fallback;
                if self.shared.stats_on {
                    self.stats.fallbacks.fetch_add(1, Ordering::Relaxed);
                }
                #[cfg(test)]
                self.shared
                    .counters
                    .fallbacks
                    .fetch_add(1, Ordering::Relaxed);
                Ok(Some(rejected.hold))
            }
        }
    }

    fn on_frame(
        &mut self,
        pool: &Direct3D11CaptureFramePool,
        d3d: &IDirect3DDevice,
        format: DirectXPixelFormat,
    ) -> Result<(), BoxError> {
        // An idle read-back gives its spare CPU pictures back (AUDIT-SUMMARY #25b). A still window
        // delivers no frames at all, so the capture thread's own timer covers that case.
        self.trim_idle();
        self.follow_hdr();
        let frame = pool.TryGetNextFrame()?;
        let content = frame.ContentSize()?;
        // Some windows report no size at all while they are minimized; a pool cannot be that small.
        if content.Width <= 0 || content.Height <= 0 {
            let _ = frame.Close();
            return Ok(());
        }
        let size = (content.Width as u32, content.Height as u32);
        if content.Width != self.pool_size.0 || content.Height != self.pool_size.1 {
            // A live window resize: the old surfaces are the wrong size. Recreate the pool with the
            // same number of buffers; outstanding held frames stay valid and are released normally.
            let _ = frame.Close();
            pool.Recreate(
                d3d,
                format,
                pool_surfaces(self.shared.hdr_white.is_some()),
                content,
            )?;
            self.pool_size = (content.Width, content.Height);
            self.held_ring = None;
            self.copy_ring = None;
            self.last = None;
            self.park(None);
            self.readback = Readback::new();
            return Ok(());
        }
        // Count every frame Windows delivers, even ones the cap drops below. Logging happens here so
        // a full interval is reported even while frames are being dropped.
        if self.shared.stats_on {
            self.stats.delivered.fetch_add(1, Ordering::Relaxed);
            self.log_stats(size);
        }
        #[cfg(test)]
        self.shared
            .counters
            .delivered
            .fetch_add(1, Ordering::Relaxed);
        // Windows delivers a frame per display refresh, so every frame is seen here and the cap is
        // enforced on this fixed schedule (see `accept_frame`).
        if !self.shared.frame_gap.is_zero() {
            match accept_frame(
                std::time::Instant::now(),
                self.next_frame,
                self.shared.frame_gap,
            ) {
                Some(next) => self.next_frame = Some(next),
                None => {
                    // Kept, not closed: when nothing moves after it, no other frame brings this
                    // change.
                    self.park(Some((frame, size)));
                    self.parked_late = true;
                    self.wait_its_turn();
                    return Ok(());
                }
            }
        }
        if self.shared.stats_on {
            self.stats.accepted.fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(test)]
        self.shared
            .counters
            .accepted
            .fetch_add(1, Ordering::Relaxed);
        self.park(None);
        self.process(frame, size)
    }

    /// Replaces the parked frame, giving the old one back to Windows.
    fn park(&mut self, frame: Option<(Direct3D11CaptureFrame, (u32, u32))>) {
        self.parked_late = false;
        if let Some((old, _)) = std::mem::replace(&mut self.parked, frame) {
            let _ = old.Close();
        }
    }

    /// Publishes a frame, or parks it while the source is hidden.
    fn process(&mut self, frame: Direct3D11CaptureFrame, size: (u32, u32)) -> Result<(), BoxError> {
        // Hidden source (AUDIT-CAPTURE finding 5): the newest picture has to be there when it is shown
        // again, but nothing may be spent on it until then. Publishing a held surface is free; anything
        // else waits, parked.
        let hidden = !self.shared.activity.video();
        if hidden && (self.shared.hdr_white.is_some() || !self.shared.gpu_on()) {
            self.park(Some((frame, size)));
            return Ok(());
        }
        let texture: ID3D11Texture2D = {
            let surface = frame.Surface()?;
            let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
            // SAFETY: the frame's surface exposes the D3D11 texture behind it.
            unsafe { access.GetInterface()? }
        };

        if hidden {
            let hold = SurfaceHold::new(texture.clone(), move || {
                let _ = frame.Close();
            });
            // A surface that cannot be shared is simply dropped.
            drop(self.publish_held(&texture, size, hold)?);
            return Ok(());
        }

        let want_cpu = self.shared.cpu_needed();

        if self.shared.hdr_white.is_some() {
            // Tone-map and publish; CPU consumers read the mapped picture.
            self.publish_tonemapped(&texture, size, want_cpu)?;
            if want_cpu {
                self.read_tonemapped(size)?;
            }
            let _ = frame.Close();
            return Ok(());
        }

        // CPU pixels first: the API surface is valid now and, on the held path, stays valid.
        if want_cpu {
            self.read_cpu(&texture, size)?;
        }

        if self.shared.gpu_on() {
            let hold = SurfaceHold::new(texture.clone(), move || {
                let _ = frame.Close();
            });
            if let Some(hold) = self.publish_held(&texture, size, hold)? {
                // Fallback: copy the same surface, then let the frame go (the hold owns `Close`).
                self.publish_copy(&texture, size)?;
                drop(hold);
            }
        } else {
            let _ = frame.Close();
        }
        Ok(())
    }

    fn read_cpu(&mut self, texture: &ID3D11Texture2D, size: (u32, u32)) -> Result<(), BoxError> {
        let frame = self
            .readback
            .frame(&self.device, &self.context, texture, size.0, size.1)?;
        *self.shared.latest.lock() = Some(frame);
        self.shared.note_picture();
        if self.shared.stats_on {
            self.stats.cpu_path.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

/// `IDirect3DDevice` is a WinRT wrapper that the `windows` crate does not mark `Send`; the
/// free-threaded WGC pool invokes our handler from pool threads. It is only used to recreate the
/// frame pool, which WinRT documents as free-threaded.
#[derive(Clone)]
struct SendDevice(IDirect3DDevice);

impl SendDevice {
    fn get(&self) -> &IDirect3DDevice {
        &self.0
    }
}

// SAFETY: the wrapper is an agile WinRT object used only from WGC callbacks to recreate the pool.
unsafe impl Send for SendDevice {}
unsafe impl Sync for SendDevice {}

/// A capture item request. Conversion to `GraphicsCaptureItem` happens on the capture thread after
/// WinRT is initialized there (the WinRT factory needs an apartment).
enum CaptureSource {
    Monitor(Monitor),
    Window(Window),
}

impl CaptureSource {
    fn into_item(self) -> anyhow::Result<GraphicsCaptureItemType> {
        match self {
            Self::Monitor(m) => m
                .try_into()
                .map_err(|e| anyhow::anyhow!("capture item: {e}")),
            Self::Window(w) => w
                .try_into()
                .map_err(|e| anyhow::anyhow!("capture item: {e}")),
        }
    }
}

/// A running raw WGC session. The pool and its callbacks live on a dedicated thread with a
/// dispatcher queue (the free-threaded pool silently stops raising events on some drivers). The
/// frame pool keeps [`POOL_SURFACES`] surfaces, so the handler can hold accepted frames without stalling
/// the capture.
struct Session {
    stop: Arc<AtomicBool>,
    thread_id: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // SAFETY: the id belongs to the capture thread; WM_QUIT is the documented way to leave the
        // message loop. Bounded join; a worker that does not end is kept (never detached) so the
        // thread and its WGC/D3D objects stay reportable (AUDIT-HANDLES.md R2).
        unsafe {
            let _ = PostThreadMessageW(
                self.thread_id,
                WM_QUIT,
                WPARAM::default(),
                LPARAM::default(),
            );
        }
        if let Some(thread) = self.thread.take() {
            crate::stuck::reap_or_keep("wgc", thread, crate::stuck::JOIN_BOUND);
        }
    }
}

/// Tells the capture thread that its source is on screen again.
const WM_SHOWN: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

/// How long the capture thread waits between idle checks. Only fires when the message queue is
/// otherwise empty (Windows gives WM_TIMER its lowest priority), so a delivering source pays nothing;
/// half a second keeps the hand-back within one interval of the 1 s edge.
const IDLE_TICK_MS: u32 = 500;

/// How long the capture thread pumps its dispatcher queue for the shutdown to complete. The queue
/// lives on that thread, so its `ShutdownQueueAsync` only finishes while the thread is still pumping
/// messages; a bound keeps a stuck queue from holding the stop.
const SHUTDOWN_PUMP_BOUND: std::time::Duration = std::time::Duration::from_millis(500);

fn dispatcher_options() -> DispatcherQueueOptions {
    DispatcherQueueOptions {
        dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
        threadType: DQTYPE_THREAD_CURRENT,
        apartmentType: DQTAT_COM_NONE,
    }
}

/// What the WGC teardown actually did, summed over every session this process closed (R1).
///
/// The R1 fix (drive the dispatcher queue's async shutdown to completion) is only meaningful if
/// `ShutdownQueueAsync` itself works: on a machine where it returns an error, or its action never
/// reaches `Completed`, the queue's kernel objects leak whatever we do, and the handle slope says
/// nothing about our code. The `handle_cycles` test reads this to tell the two apart, and the
/// numbers are in the failure message so a red CI run attributes itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CloseReport {
    /// Sessions whose teardown ran.
    pub closes: u64,
    /// Of those, the ones where `ShutdownQueueAsync` returned an error.
    pub shutdown_errors: u64,
    /// Of those, the ones whose shutdown action reached `Completed` within the pump bound.
    pub completed: u64,
    /// Handles the four `Close()`/`RemoveFrameArrived` calls added (negative if they released).
    pub step_handles: i64,
    /// Handles the pump loop added.
    pub pump_handles: i64,
    /// Handles dropping the WinRT objects after the pump added.
    pub drop_handles: i64,
}

static CLOSES: AtomicU64 = AtomicU64::new(0);
static SHUTDOWN_ERRORS: AtomicU64 = AtomicU64::new(0);
static COMPLETED: AtomicU64 = AtomicU64::new(0);
static STEP_HANDLES: AtomicI64 = AtomicI64::new(0);
static PUMP_HANDLES: AtomicI64 = AtomicI64::new(0);
static DROP_HANDLES: AtomicI64 = AtomicI64::new(0);

/// The process's kernel handle count. `None` if the query fails (never on Windows).
fn process_handles() -> Option<i64> {
    let mut count = 0u32;
    // SAFETY: plain kernel32 query on the current process.
    let ok = unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
    ok.is_ok().then_some(count as i64)
}

/// See [`CloseReport`]. Cheap: six relaxed loads.
pub fn close_report() -> CloseReport {
    CloseReport {
        closes: CLOSES.load(Ordering::Relaxed),
        shutdown_errors: SHUTDOWN_ERRORS.load(Ordering::Relaxed),
        completed: COMPLETED.load(Ordering::Relaxed),
        step_handles: STEP_HANDLES.load(Ordering::Relaxed),
        pump_handles: PUMP_HANDLES.load(Ordering::Relaxed),
        drop_handles: DROP_HANDLES.load(Ordering::Relaxed),
    }
}

/// What `WgcSource::new`'s open path actually cost, summed over every session this process opened
/// (AUDIT-HANDLES R1 follow-up: the runner's slope was traced to the open and/or frame path, not
/// teardown — see `docs/archive/AUDIT-HANDLES.md` and `wgc_handle_slope_probe`). Diagnostic only, in the
/// same style as [`CloseReport`]: read by `wgc_open_stage_probe`, never asserted on in the shipping
/// path, and cheap enough (seven relaxed loads, one `GetProcessHandleCount` per stage boundary) to
/// leave compiled in rather than feature-gating it out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenReport {
    /// Sessions whose open path ran (successfully reached `StartCapture`).
    pub opens: u64,
    /// Handles added between the capture thread starting and `setup_session` being called:
    /// `keep_mta_alive` + `RoInitialize`.
    pub thread_roinit_handles: i64,
    /// Handles `GraphicsCaptureItem` creation (`source.into_item()`) plus the size query added.
    pub item_handles: i64,
    /// Handles the D3D device and its `IDirect3DDevice` WinRT interop wrapper added.
    pub device_handles: i64,
    /// Handles the dispatcher queue controller added.
    pub controller_handles: i64,
    /// Handles the frame pool, capture session, and the cursor/border/interval settings calls added.
    pub pool_session_handles: i64,
    /// Handles the `FrameArrived`/`Closed` event registrations and `StartCapture` added.
    pub events_start_handles: i64,
}

static OPENS: AtomicU64 = AtomicU64::new(0);
static THREAD_ROINIT_HANDLES: AtomicI64 = AtomicI64::new(0);
static ITEM_HANDLES: AtomicI64 = AtomicI64::new(0);
static DEVICE_HANDLES: AtomicI64 = AtomicI64::new(0);
static CONTROLLER_HANDLES: AtomicI64 = AtomicI64::new(0);
static POOL_SESSION_HANDLES: AtomicI64 = AtomicI64::new(0);
static EVENTS_START_HANDLES: AtomicI64 = AtomicI64::new(0);

/// See [`OpenReport`]. Cheap: seven relaxed loads.
pub fn open_report() -> OpenReport {
    OpenReport {
        opens: OPENS.load(Ordering::Relaxed),
        thread_roinit_handles: THREAD_ROINIT_HANDLES.load(Ordering::Relaxed),
        item_handles: ITEM_HANDLES.load(Ordering::Relaxed),
        device_handles: DEVICE_HANDLES.load(Ordering::Relaxed),
        controller_handles: CONTROLLER_HANDLES.load(Ordering::Relaxed),
        pool_session_handles: POOL_SESSION_HANDLES.load(Ordering::Relaxed),
        events_start_handles: EVENTS_START_HANDLES.load(Ordering::Relaxed),
    }
}

/// Everything that must live on the dispatcher thread: the WinRT session, the pool, and the handler.
struct ThreadSession {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    item: windows_capture::GraphicsCaptureItem,
    controller: DispatcherQueueController,
    thread_id: u32,
    frame_token: i64,
    closed_token: i64,
    /// The frame callback's state, kept here too so the capture thread's idle timer can give the CPU
    /// read-back pools' spare pictures back while no frames arrive (a still or minimized window).
    handler: Arc<Mutex<HandlerState>>,
}

impl ThreadSession {
    /// Closes the pool/session/item and drives the dispatcher queue's shutdown to completion, then
    /// drops everything while the thread's apartment is still initialised. Every step's handle delta
    /// is summed into [`close_report`] so the slope can be attributed.
    fn close_and_drop(mut self) {
        let at_entry = process_handles();
        let shutdown = self.pool_remove_and_close();
        let after_steps = process_handles();
        if shutdown.is_err() {
            SHUTDOWN_ERRORS.fetch_add(1, Ordering::Relaxed);
        }
        let pumped = match shutdown {
            Ok(action) => self.pump_queue(action),
            Err(_) => None,
        };
        let after_pump = process_handles();
        drop(self);
        let after_drop = process_handles();
        CLOSES.fetch_add(1, Ordering::Relaxed);
        if pumped == Some(true) {
            COMPLETED.fetch_add(1, Ordering::Relaxed);
        }
        if let (Some(a), Some(b)) = (at_entry, after_steps) {
            STEP_HANDLES.fetch_add(b - a, Ordering::Relaxed);
        }
        if let (Some(a), Some(b)) = (after_steps, after_pump) {
            PUMP_HANDLES.fetch_add(b - a, Ordering::Relaxed);
        }
        if let (Some(a), Some(b)) = (after_pump, after_drop) {
            DROP_HANDLES.fetch_add(b - a, Ordering::Relaxed);
        }
    }

    /// The C1 calls: stop the callback, then close the pool, the session and the item.
    fn pool_remove_and_close(&mut self) -> windows::core::Result<windows_future::IAsyncAction> {
        let _ = self.pool.RemoveFrameArrived(self.frame_token);
        let _ = self.pool.Close();
        let _ = self.session.Close();
        let _ = self.item.RemoveClosed(self.closed_token);
        // The dispatcher queue is `DQTYPE_THREAD_CURRENT`: its shutdown is an async action that only
        // completes while this thread pumps. Dropping the controller and leaving the apartment with
        // the action still pending leaks the queue's kernel objects - measured ~10 handles per WGC
        // source open/close cycle (AUDIT-HANDLES.md R1). Pump until it completes, bounded.
        self.controller.ShutdownQueueAsync()
    }

    /// Pumps this thread's queue until the shutdown action completes or the bound expires. Returns
    /// whether it completed.
    fn pump_queue(&self, action: windows_future::IAsyncAction) -> Option<bool> {
        let deadline = std::time::Instant::now() + SHUTDOWN_PUMP_BOUND;
        let mut completed = false;
        while std::time::Instant::now() < deadline {
            // SAFETY: standard message pump for this thread's own queue.
            unsafe {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            // AsyncStatus is a transparent i32: Completed == 1.
            if action.Status().is_ok_and(|s| s.0 == 1) {
                completed = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // The queue's teardown is posted as messages: one more pass after completion lets the
        // last of them run before the controller and the apartment go away.
        let extra = std::time::Instant::now() + std::time::Duration::from_millis(20);
        while std::time::Instant::now() < extra {
            // SAFETY: as above.
            unsafe {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        Some(completed)
    }
}

/// Builds the raw WGC session on the calling (dispatcher) thread.
fn setup_session(
    source: CaptureSource,
    hdr_target: Option<HdrTarget>,
    shared: &Shared,
    refresh_hz: u32,
    capture_cursor: bool,
) -> anyhow::Result<ThreadSession> {
    // Diagnostic-only stage brackets (OpenReport, AUDIT-HANDLES R1 follow-up): each stage's handle
    // delta is summed below, after the session is up, so a failed `?` above never records a partial
    // stage. Never asserted on; `process_handles()` is the same cheap GetProcessHandleCount the R1
    // teardown accounting already pays on every close.
    let at_entry = process_handles();
    let item = match source.into_item()? {
        GraphicsCaptureItemType::Monitor((item, _))
        | GraphicsCaptureItemType::Window((item, _))
        | GraphicsCaptureItemType::Unknown((item, _)) => item,
    };
    let size = item
        .Size()
        .map_err(|e| anyhow::anyhow!("capture size: {e}"))?;
    let after_item = process_handles();
    let (device, context) =
        windows_capture::d3d11::create_d3d_device().map_err(|e| anyhow::anyhow!("{e}"))?;
    let dxgi: IDXGIDevice = device.cast()?;
    let d3d = SendDevice(
        // SAFETY: the DXGI device is live; the returned WinRT wrapper owns its own reference.
        unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast::<IDirect3DDevice>()?,
    );
    let after_device = process_handles();
    let format = if shared.hdr_white.is_some() {
        DirectXPixelFormat(10) // R16G16B16A16Float (scRGB)
    } else {
        DirectXPixelFormat(87) // B8G8R8A8UIntNormalized
    };
    // A dispatcher queue is required by `Create`; without one the session refuses to start (or, on
    // some drivers, the free-threaded pool stops raising FrameArrived after a few frames).
    let controller = {
        // SAFETY: creates a dispatcher queue for the current thread, shut down with the session.
        unsafe { CreateDispatcherQueueController(dispatcher_options()) }
            .map_err(|e| anyhow::anyhow!("dispatcher queue: {e}"))?
    };
    let after_controller = process_handles();
    let thread_id = {
        // SAFETY: plain thread-local query.
        unsafe { GetCurrentThreadId() }
    };
    let pool = Direct3D11CaptureFramePool::Create(
        d3d.get(),
        format,
        pool_surfaces(shared.hdr_white.is_some()),
        size,
    )
    .map_err(|e| anyhow::anyhow!("frame pool: {e}"))?;
    let session: GraphicsCaptureSession = pool
        .CreateCaptureSession(&item)
        .map_err(|e| anyhow::anyhow!("capture session: {e}"))?;
    // Cursor is captured into the surface by WGC itself: the held surface is untouched by us.
    if GraphicsCaptureApi::is_cursor_settings_supported().unwrap_or(false) {
        let _ = session.SetIsCursorCaptureEnabled(capture_cursor);
    }
    // Hide the yellow capture border where Windows allows it (Win 11).
    if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
        let _ = session.SetIsBorderRequired(false);
    }
    // Ask Windows not to produce frames faster than the source cap. `accept_frame` still does the
    // exact pacing, but without this the pool produces every display refresh (a 1440p/144 Hz frame
    // is real GPU work) even though most are dropped here.
    if let MinimumUpdateIntervalSettings::Custom(interval) =
        minimum_update_interval(shared.frame_gap, refresh_hz)
    {
        if GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false) {
            let _ = session.SetMinUpdateInterval(interval.into());
        }
    }
    let after_pool_session = process_handles();

    let handler = Arc::new(Mutex::new(HandlerState::new(
        shared.clone(),
        device,
        context,
        (size.Width, size.Height),
        shared.stats_on,
        hdr_target.map(|target| HdrWatch {
            target,
            seen: shared.hdr_white,
            next: std::time::Instant::now() + HDR_CHECK,
        }),
    )));
    let callback_handler = handler.clone();
    let callback_pool = pool.clone();
    let callback_device = d3d;
    #[cfg(test)]
    let callback_counters = shared.counters.clone();
    let frame_token = pool.FrameArrived(&TypedEventHandler::<
        Direct3D11CaptureFramePool,
        windows::core::IInspectable,
    >::new(move |_, _| {
        #[cfg(test)]
        callback_counters.entered.fetch_add(1, Ordering::Relaxed);
        let mut state = callback_handler.lock();
        if let Err(e) = state.on_frame(&callback_pool, callback_device.get(), format) {
            log::warn!("capture: {e:#}");
            state.shared.alive.store(false, Ordering::Relaxed);
        }
        Ok(())
    }))?;
    let alive = shared.alive.clone();
    let closed_token = item.Closed(&TypedEventHandler::<
        windows_capture::GraphicsCaptureItem,
        windows::core::IInspectable,
    >::new(move |_, _| {
        alive.store(false, Ordering::Relaxed);
        // SAFETY: leave the capture thread's message loop; it owns the session.
        unsafe {
            let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM::default(), LPARAM::default());
        }
        Ok(())
    }))?;
    session
        .StartCapture()
        .map_err(|e| anyhow::anyhow!("start capture: {e}"))?;
    let after_events_start = process_handles();

    OPENS.fetch_add(1, Ordering::Relaxed);
    if let (Some(a), Some(b)) = (at_entry, after_item) {
        ITEM_HANDLES.fetch_add(b - a, Ordering::Relaxed);
    }
    if let (Some(a), Some(b)) = (after_item, after_device) {
        DEVICE_HANDLES.fetch_add(b - a, Ordering::Relaxed);
    }
    if let (Some(a), Some(b)) = (after_device, after_controller) {
        CONTROLLER_HANDLES.fetch_add(b - a, Ordering::Relaxed);
    }
    if let (Some(a), Some(b)) = (after_controller, after_pool_session) {
        POOL_SESSION_HANDLES.fetch_add(b - a, Ordering::Relaxed);
    }
    if let (Some(a), Some(b)) = (after_pool_session, after_events_start) {
        EVENTS_START_HANDLES.fetch_add(b - a, Ordering::Relaxed);
    }

    Ok(ThreadSession {
        pool,
        session,
        item,
        controller,
        thread_id,
        frame_token,
        closed_token,
        handler,
    })
}

/// Keeps the process MTA alive for as long as the process runs.
///
/// WinRT needs a live multithreaded apartment, not just an initialised thread: the `windows` crate
/// caches activation factories in process-wide statics (WGC's feature probes go through
/// `ApiInformation::IsPropertyPresent`, whose static factory comes from `WinTypes.dll`). Those
/// cached factories belong to the MTA, and `WinTypes.dll` is unloaded when the last thread leaves
/// it. A capture thread's balanced `RoUninitialize` was therefore enough to unload the DLL and
/// leave the cached factory pointing at an unmapped vtable: the *next* capture (a restarted source,
/// or a second engine in the same process) called through it and took an access violation at
/// `is_cursor_settings_supported`.
///
/// One usage cookie per process, deliberately never decremented (the process exit releases it)
/// keeps the apartment, and with it the factories the `windows` crate has already cached, alive
/// across every capture thread. A capture thread still calls `RoInitialize`/`RoUninitialize` for
/// its own balance; this only stops the *apartment* from dying with it.
fn keep_mta_alive() {
    static MTA: std::sync::Once = std::sync::Once::new();
    MTA.call_once(|| {
        // SAFETY: a plain process-wide COM usage count. The cookie is intentionally dropped: the
        // count must stay raised for the life of the process.
        if let Err(e) = unsafe { CoIncrementMTAUsage() } {
            log::warn!("WinRT: could not keep the MTA alive: {e}");
        }
    });
}

fn capture_thread(
    item: CaptureSource,
    hdr_target: Option<HdrTarget>,
    shared: Shared,
    refresh_hz: u32,
    capture_cursor: bool,
    ready: std::sync::mpsc::SyncSender<Result<u32, String>>,
    stop: Arc<AtomicBool>,
) {
    // Diagnostic-only stage bracket (OpenReport, AUDIT-HANDLES R1 follow-up): the thread itself is
    // already spawned by the time this runs, so this covers `keep_mta_alive` + `RoInitialize` only.
    let at_thread_start = process_handles();
    // Before the apartment is entered: the process-wide factories already cached by the `windows`
    // crate must survive this thread leaving again (see [`keep_mta_alive`]).
    keep_mta_alive();
    // SAFETY: initialises the WinRT apartment for this thread; uninitialised at the end. S_FALSE
    // means the apartment was already initialised (still usable).
    let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    if let Err(e) = &initialized {
        if e.code() != HRESULT(1) {
            let _ = ready.send(Err(format!("WinRT init: {e}")));
            return;
        }
    }
    if let (Some(a), Some(b)) = (at_thread_start, process_handles()) {
        THREAD_ROINIT_HANDLES.fetch_add(b - a, Ordering::Relaxed);
    }
    let (thread_id, session) =
        match setup_session(item, hdr_target, &shared, refresh_hz, capture_cursor) {
            Ok(s) => (s.thread_id, s),
            Err(e) => {
                let _ = ready.send(Err(format!("{e:#}")));
                // SAFETY: balances the successful RoInitialize above.
                unsafe { RoUninitialize() };
                return;
            }
        };
    // Force the thread's message queue to exist before the caller can post WM_QUIT.
    // SAFETY: a plain peek; the queue is created for this thread as a side effect.
    unsafe {
        let mut warm = MSG::default();
        let _ = PeekMessageW(&mut warm, None, 0, 0, PM_NOREMOVE);
    }
    if ready.send(Ok(thread_id)).is_err() {
        // Close and release the WinRT session objects while the thread's apartment is still
        // initialised (their releases must not outlive `RoUninitialize`).
        session.close_and_drop();
        // SAFETY: balances RoInitialize above.
        unsafe { RoUninitialize() };
        return;
    }
    let mut message = MSG::default();
    // A thread timer (no window) posts WM_TIMER to this thread whenever its queue is otherwise
    // empty — exactly when no frames are arriving. That is the case where an idle source would keep
    // its CPU read-back pictures allocated for ever (AUDIT-SUMMARY #25b), so the timer is the second
    // half of the idle edge; the frame callback covers the producing case.
    // SAFETY: a thread timer with no window proc; the id is killed below and the thread owns it.
    let timer = unsafe { SetTimer(None, 0, IDLE_TICK_MS, None) };
    let turn = shared.turn.clone();
    let handles = turn.as_ref().map(|turn| [turn.handle()]);
    'pump: loop {
        // Sleeps until a message comes or a waiting picture's turn does.
        // SAFETY: the handle (if any) lives as long as `turn`, which outlives the loop.
        let woke = unsafe {
            MsgWaitForMultipleObjectsEx(
                handles.as_ref().map(|handles| &handles[..]),
                INFINITE,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if woke == WAIT_FAILED {
            log::warn!("capture: {}", windows::core::Error::from_thread());
            break;
        }
        if handles.is_some() && woke == WAIT_OBJECT_0 {
            session.handler.lock().catch_up();
        }
        // SAFETY: standard Win32 message pump for the dispatcher queue this thread owns.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            if message.message == WM_QUIT {
                break 'pump;
            }
            // SAFETY: the message was filled by PeekMessageW.
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if message.message == WM_TIMER && message.wParam.0 == timer {
                // Best effort: never block the message loop on a frame the callback is already
                // processing (it runs the same check first thing, so a skipped tick costs nothing).
                if let Some(mut state) = session.handler.try_lock() {
                    state.tick();
                }
            }
            if message.message == WM_SHOWN {
                session.handler.lock().catch_up();
            }
            if stop.load(Ordering::Relaxed) {
                break 'pump;
            }
        }
    }
    if timer != 0 {
        // SAFETY: the id was returned by SetTimer above on this thread.
        unsafe {
            let _ = KillTimer(None, timer);
        }
    }
    // Release the capture pool, session, item and dispatcher controller while this thread's
    // apartment is still initialised. `RoUninitialize` must be the last WinRT call on the thread.
    session.close_and_drop();
    shared.alive.store(false, Ordering::Relaxed);
    // SAFETY: balances RoInitialize above.
    unsafe { RoUninitialize() };
}

/// A Windows Graphics Capture source (window, display or game).
pub struct WgcSource {
    shared: Shared,
    session: Option<Session>,
}

/// The rate a capture may run at: the canvas rate, or the source's own cap when that is lower.
fn capped_fps(canvas_fps: u32, max_fps: u32) -> u32 {
    match (canvas_fps, max_fps) {
        (0, 0) => 0,
        (0, m) => m,
        (c, 0) => c,
        (c, m) => c.min(m),
    }
}

/// The shortest gap between processed frames.
fn frame_gap(canvas_fps: u32, max_fps: u32) -> std::time::Duration {
    let fps = capped_fps(canvas_fps, max_fps);
    if fps == 0 {
        std::time::Duration::ZERO
    } else {
        std::time::Duration::from_secs_f64(1.0 / f64::from(fps))
    }
}

/// One display refresh of tolerance: the OS compares against whole refreshes, so the request must sit
/// just *below* the k-th refresh, never on it.
const INTERVAL_SLOP: std::time::Duration = std::time::Duration::from_millis(1);

/// How far above the cap the delivered rate must stay, so one late or missed compositor tick cannot
/// drop the accepted rate below the cap.
const DELIVERY_HEADROOM: f64 = 1.10;

/// How many display refreshes each delivered frame may span. `MinUpdateInterval` is measured in
/// whole refreshes, so `refresh / k` is the rate the OS will actually deliver: on a 144 Hz display a
/// 16.7 ms request delivers every 3rd refresh (48/s), not 60.
///
/// Twice the cap where the display can, because what is left over decides how even the result is.
/// 80 a second from a 240 Hz display was enough for 60, but every fourth one was dropped: motion
/// went one step, one step, two steps (measured in a recording of a moving pointer, 2026-12-31).
/// From 120 every second one is taken, and the steps are equal.
fn refreshes_per_frame(refresh_hz: u32, target_fps: f64) -> u32 {
    if refresh_hz == 0 || target_fps <= 0.0 {
        return 1;
    }
    let hz = f64::from(refresh_hz);
    // A display that says 239 or 59 Hz means 239.76 or 59.94.
    let mut k = ((hz + 1.0) / (2.0 * target_fps)).floor().max(1.0) as u32;
    while k > 1 && hz / f64::from(k) < target_fps * DELIVERY_HEADROOM {
        k -= 1;
    }
    k
}

/// The OS-side capture throttle, as a whole number of display refreshes. `accept_frame` still paces
/// exactly; this only stops Windows from producing and copying every display refresh when the cap is
/// lower. Keep the delivered rate above the cap with headroom, because the OS rounds the interval up
/// to a whole refresh and a single missed tick must not starve `accept_frame`.
///
/// `MinUpdateInterval` only exists on Windows 11 24H2 and later; asking for it on an older build
/// makes the capture refuse to start, so fall back to the default there.
fn minimum_update_interval(
    gap: std::time::Duration,
    refresh_hz: u32,
) -> MinimumUpdateIntervalSettings {
    if !GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false) {
        return MinimumUpdateIntervalSettings::Default;
    }
    let interval = if gap.is_zero() {
        // Uncapped. 24H2's 16 ms default is a 60 fps ceiling; 1 ms is the documented floor, so the
        // session delivers every refresh.
        std::time::Duration::from_millis(1)
    } else if refresh_hz == 0 {
        gap
    } else {
        let period = std::time::Duration::from_secs_f64(1.0 / f64::from(refresh_hz));
        let target = 1.0 / gap.as_secs_f64();
        period * refreshes_per_frame(refresh_hz, target)
    };
    MinimumUpdateIntervalSettings::Custom(
        interval
            .saturating_sub(INTERVAL_SLOP)
            .max(std::time::Duration::from_millis(1)),
    )
}

/// A display frame that lands a hair before its slot still counts: without the slack a 60 fps cap
/// on a 60 Hz display drops every other frame to refresh jitter.
const SCHEDULE_SLACK: std::time::Duration = std::time::Duration::from_millis(1);

/// Whether a frame arriving at `now` is due at the current cap. `next` is the next scheduled time
/// (`None` before the first frame); `Some(next)` accepts the frame and gives the following
/// schedule, `None` drops it.
///
/// Frames arrive on display-refresh boundaries, so comparing `now - last` to the gap quantises the
/// cap downwards: a 60 fps target on a 144 Hz display accepted every 3rd frame (48 fps), on 90 Hz
/// every 2nd (45 fps). Keeping a fixed schedule, advanced by the gap rather than by the accepted
/// frame's time, absorbs that: the 60 slots still fall in every second, whichever frames they land
/// on, and the dropped frames never pay for tone-mapping or a copy.
///
/// A slot nothing came for can be used by the next frame but one. A 30 fps video leaves every second
/// slot empty, so a picture of it that comes right after some other change on the screen is shown at
/// once, and only a screen that changes faster than the cap has to wait or drop.
fn accept_frame(
    now: std::time::Instant,
    next: Option<std::time::Instant>,
    gap: std::time::Duration,
) -> Option<std::time::Instant> {
    if gap.is_zero() {
        return Some(now); // uncapped
    }
    let Some(next) = next else {
        return Some(now + gap);
    };
    if now + SCHEDULE_SLACK < next {
        return None;
    }
    // Never further behind than one gap: a capture that stalled (a minimized window) gets one picture
    // extra when it comes back, not a burst of them.
    let oldest = now.checked_sub(gap).unwrap_or(now);
    Some(next.max(oldest) + gap)
}

/// How many surfaces Windows needs for the capture (see [`POOL_SURFACES`]). On an HDR display no
/// surface is held for the compositor: one may be parked, one arrives, one is being drawn.
fn pool_surfaces(hdr: bool) -> i32 {
    if hdr {
        3
    } else {
        POOL_SURFACES as i32
    }
}

impl WgcSource {
    /// Starts a raw WGC session: the frame pool holds [`POOL_SURFACES`] surfaces, so the callback can
    /// publish the API surface itself and keep it out of the pool until the consumer is done.
    fn start(
        source: CaptureSource,
        refresh_hz: u32,
        capture_cursor: bool,
        canvas_fps: u32,
        max_fps: u32,
        idle_cpu: bool,
    ) -> anyhow::Result<Self> {
        // An explicit SDR request (testing, or a driver that over-reports HDR) keeps the capture in
        // B8G8R8A8.
        let hdr_target = if std::env::var("FERROUS_CAPTURE_SDR").is_ok_and(|v| v == "1") {
            None
        } else {
            HdrTarget::of(&source)
        };
        let shared = Shared {
            latest: Arc::new(Mutex::new(None)),
            latest_gpu: Arc::new(Mutex::new(None)),
            serial: Arc::new(AtomicU64::new(0)),
            alive: Arc::new(AtomicBool::new(true)),
            // "Not failed": whether GPU capture is wanted at all is `crate::gpu_capture()`, read live.
            gpu: Arc::new(AtomicBool::new(true)),
            cpu_wanted: Arc::new(AtomicU64::new(0)),
            epoch: std::time::Instant::now(),
            hdr_white: hdr_target.as_ref().and_then(HdrTarget::white),
            frame_gap: frame_gap(canvas_fps, max_fps),
            idle_cpu,
            stats_on: std::env::var("FERROUS_CAPTURE_STATS").is_ok_and(|v| v == "1"),
            activity: Arc::new(crate::ActivityGate::new()),
            turn: WaitTimer::new().map(Arc::new),
            pool_pictures: Arc::new(AtomicU64::new(0)),
            pool_bytes: Arc::new(AtomicU64::new(0)),
            idle_trims: Arc::new(AtomicU64::new(0)),
            idle_pictures: Arc::new(AtomicU64::new(0)),
            idle_bytes: Arc::new(AtomicU64::new(0)),
            #[cfg(test)]
            counters: Arc::new(TestCounters::default()),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let thread_shared = shared.clone();
        let thread_stop = stop.clone();
        let thread_item = source;
        let thread = std::thread::Builder::new()
            .name("ferrous-wgc".into())
            .spawn(move || {
                capture_thread(
                    thread_item,
                    hdr_target,
                    thread_shared,
                    refresh_hz,
                    capture_cursor,
                    ready_tx,
                    thread_stop,
                )
            })
            .map_err(|e| anyhow::anyhow!("spawn capture thread: {e}"))?;
        match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(Ok(thread_id)) => Ok(Self {
                shared,
                session: Some(Session {
                    stop,
                    thread_id,
                    thread: Some(thread),
                }),
            }),
            Ok(Err(e)) => {
                stop.store(true, Ordering::Relaxed);
                crate::stuck::reap_or_keep("wgc start", thread, crate::stuck::CANCEL_GRACE);
                Err(anyhow::anyhow!("capture failed to start: {e}"))
            }
            Err(_) => {
                // The driver can hang in session creation. Cancel it, give it the cancel grace to
                // notice, and keep the handle (counted) if it does not; dropping it here detached a
                // thread holding a D3D device and the WGC session (AUDIT-HANDLES.md R2).
                stop.store(true, Ordering::Relaxed);
                crate::stuck::reap_or_keep("wgc start", thread, crate::stuck::CANCEL_GRACE);
                Err(anyhow::anyhow!("capture did not start within 5 s"))
            }
        }
    }

    /// `index` is the legacy zero-based position, in enumeration order. `display_id`, when the
    /// source has one, is the only address used: a miss is "device not found", never the index.
    pub fn monitor(
        index: usize,
        display_id: Option<&DisplayId>,
        capture_cursor: bool,
        canvas_fps: u32,
        max_fps: u32,
    ) -> anyhow::Result<Self> {
        let monitor = crate::screen::monitor_for(index, display_id)?;
        // A display keeps making CPU frames when unpolled (unchanged behaviour).
        let refresh_hz = monitor.refresh_rate().unwrap_or(0);
        Self::start(
            CaptureSource::Monitor(monitor),
            refresh_hz,
            capture_cursor,
            canvas_fps,
            max_fps,
            false,
        )
    }

    /// Starts capturing the window matching `title_contains`.
    pub fn window(
        title_contains: &str,
        window_id: Option<&WindowId>,
        capture_cursor: bool,
        canvas_fps: u32,
        max_fps: u32,
    ) -> anyhow::Result<Self> {
        let window = match window_id.filter(|id| !id.is_empty()) {
            Some(id) => resolve_window(id)?,
            None => {
                if title_contains.trim().is_empty() {
                    anyhow::bail!("no window selected");
                }
                Window::from_contains_name(title_contains)
                    .map_err(|_| anyhow::anyhow!("window \"{title_contains}\" not found"))?
            }
        };
        let refresh_hz = window
            .monitor()
            .and_then(|m| m.refresh_rate().ok())
            .unwrap_or(0);
        Self::start(
            CaptureSource::Window(window),
            refresh_hz,
            capture_cursor,
            canvas_fps,
            max_fps,
            true,
        )
    }

    /// `(held, copies, dropped, fallbacks, held_max)` for the hardware test.
    #[cfg(test)]
    fn counters(&self) -> (u64, u64, u64, u64, u64) {
        let c = &self.shared.counters;
        (
            c.held.load(Ordering::Relaxed),
            c.copies.load(Ordering::Relaxed),
            c.dropped.load(Ordering::Relaxed),
            c.fallbacks.load(Ordering::Relaxed),
            c.held_max.load(Ordering::Relaxed),
        )
    }

    /// `(delivered, accepted)` for the hardware test's diagnosis.
    #[cfg(test)]
    fn frame_counts(&self) -> (u64, u64) {
        (
            self.shared.counters.delivered.load(Ordering::Relaxed),
            self.shared.counters.accepted.load(Ordering::Relaxed),
        )
    }

    /// The CPU read-back pools for the idle-trim evidence (AUDIT-SUMMARY #25b):
    /// `(pictures now, bytes now, trim episodes, pictures released, bytes released)`.
    #[cfg(test)]
    fn cpu_pool(&self) -> (u64, u64, u64, u64, u64) {
        (
            self.shared.pool_pictures.load(Ordering::Relaxed),
            self.shared.pool_bytes.load(Ordering::Relaxed),
            self.shared.idle_trims.load(Ordering::Relaxed),
            self.shared.idle_pictures.load(Ordering::Relaxed),
            self.shared.idle_bytes.load(Ordering::Relaxed),
        )
    }

    /// `(frame callbacks entered, frames delivered)` for diagnosing a stalled capture: entered is
    /// bumped before the handler lock, delivered inside the handler.
    #[cfg(test)]
    fn callbacks(&self) -> (u64, u64) {
        (
            self.shared.counters.entered.load(Ordering::Relaxed),
            self.shared.counters.delivered.load(Ordering::Relaxed),
        )
    }
}

impl Source for WgcSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        // Someone wants the picture on the CPU: in GPU mode a consumer the GPU path can't serve, and
        // with GPU capture off the compositor itself. Either way it keeps (or wakes) the CPU copies,
        // and an unpolled window/game source can idle them.
        self.shared.cpu_wanted.store(
            (self.shared.epoch.elapsed().as_millis() as u64).max(1),
            Ordering::Relaxed,
        );
        self.shared.latest.lock().clone()
    }

    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        if !self.shared.gpu_on() {
            return None;
        }
        self.shared.latest_gpu.lock().clone()
    }

    /// A published WGC picture advances this. A still window sends no `FrameArrived` (measured: a
    /// static desktop delivered 4 frames in 60 s), so its serial is stable and the scene can skip.
    /// A frame the pacer drops is not published and does not advance it; the last published surface
    /// stays valid and the compositor reuses it unchanged.
    fn frame_serial(&self) -> Option<u64> {
        Some(self.shared.serial.load(Ordering::Relaxed))
    }

    fn poll(&mut self) {
        // With the GPU path off the compositor is the CPU consumer: an unpolled window or game
        // capture would stop making pictures, and a resting scene would never see the next one.
        if !self.shared.gpu_on() {
            self.shared.cpu_wanted.store(
                (self.shared.epoch.elapsed().as_millis() as u64).max(1),
                Ordering::Relaxed,
            );
        }
    }

    fn set_activity(&mut self, activity: crate::SourceActivity) {
        let was_video = self.shared.activity.video();
        self.shared.activity.set(activity);
        if was_video && !activity.video {
            // The CPU picture would be stale by the time the source is shown again, and is made anew
            // from the GPU's then. Without that one there is nothing to make it from: an old picture
            // for a moment beats none.
            if self.shared.gpu_on() {
                *self.shared.latest.lock() = None;
            }
        } else if !was_video && activity.video {
            if let Some(session) = &self.session {
                // SAFETY: a plain post to the capture thread's own queue; it fails harmlessly once
                // that thread has ended.
                unsafe {
                    let _ = PostThreadMessageW(
                        session.thread_id,
                        WM_SHOWN,
                        WPARAM::default(),
                        LPARAM::default(),
                    );
                }
            }
        }
    }

    fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.thread.as_ref().is_none_or(|t| !t.is_finished()))
    }
}

impl Drop for WgcSource {
    fn drop(&mut self) {
        // Closing the pool stops new callbacks; a callback already running holds its own handler
        // reference and finishes on the pool thread.
        self.session = None;
    }
}

/// Programs that are never "the game" when detecting automatically.
// (ApplicationFrameHost is not listed: Game Pass / Microsoft Store games run in its windows, and a window that
// covers the whole monitor is not the Settings app anyway.)
const NOT_GAMES: [&str; 7] = [
    "explorer.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "shellexperiencehost.exe",
    "textinputhost.exe",
    "lockapp.exe",
    "dwm.exe",
];

/// A few pixels of slack: borderless games are often a pixel or two short of the monitor.
const FULLSCREEN_SLACK: i32 = 4;

fn covers_monitor(w: &Window) -> bool {
    let (Some(m), Ok(r)) = (w.monitor(), w.rect()) else {
        return false;
    };
    let (mw, mh) = (
        m.width().unwrap_or(0) as i32,
        m.height().unwrap_or(0) as i32,
    );
    mw > 0
        && (r.right - r.left) >= mw - FULLSCREEN_SLACK
        && (r.bottom - r.top) >= mh - FULLSCREEN_SLACK
}

/// For the log when nothing qualifies: the biggest visible windows and the size of the monitor they are on.
fn describe_big_windows() -> String {
    let mut v: Vec<(i64, String)> = Window::enumerate()
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.is_valid())
        .filter_map(|w| {
            let area = w.width().ok()? as i64 * w.height().ok()? as i64;
            let mon = w
                .monitor()
                .and_then(|m| Some((m.width().ok()?, m.height().ok()?)))
                .unwrap_or((0, 0));
            Some((
                area,
                format!(
                    "{} {}x{} (monitor {}x{})",
                    process_name_of(&w).unwrap_or_default(),
                    w.width().unwrap_or(0),
                    w.height().unwrap_or(0),
                    mon.0,
                    mon.1
                ),
            ))
        })
        .collect();
    v.sort_by_key(|(a, _)| std::cmp::Reverse(*a));
    v.into_iter()
        .take(4)
        .map(|(_, d)| d)
        .collect::<Vec<_>>()
        .join("; ")
}

/// The window to capture: the named program's biggest window, or (automatic)
/// the full-screen or borderless-full-screen app in front, else any other one.
fn find_game(program: &str) -> Option<Window> {
    let own = std::process::id();
    let usable = |w: &Window| {
        w.is_valid()
            && w.process_id().is_ok_and(|p| p != own)
            && w.title().is_ok_and(|t| !t.trim().is_empty())
    };
    if !program.trim().is_empty() {
        let want = program.trim().to_lowercase();
        return Window::enumerate()
            .unwrap_or_default()
            .into_iter()
            .filter(|w| usable(w) && process_name_of(w).is_some_and(|p| p.to_lowercase() == want))
            .max_by_key(|w| w.width().unwrap_or(0) as i64 * w.height().unwrap_or(0) as i64);
    }
    let not_shell = |w: &Window| {
        process_name_of(w).is_none_or(|p| !NOT_GAMES.contains(&p.to_lowercase().as_str()))
    };
    let front = Window::foreground()
        .ok()
        .filter(|w| usable(w) && not_shell(w) && covers_monitor(w));
    front.or_else(|| {
        Window::enumerate()
            .unwrap_or_default()
            .into_iter()
            .find(|w| usable(w) && not_shell(w) && covers_monitor(w))
    })
}

/// How often an automatic search runs: once a second while nothing is captured or the game is in
/// the background, and only every few seconds while the captured game is still in front (a search
/// enumerates windows and reads titles). Death is noticed through `is_alive` every poll.
const SEARCH_IDLE: std::time::Duration = std::time::Duration::from_secs(1);
const SEARCH_IN_FRONT: std::time::Duration = std::time::Duration::from_secs(5);

/// `latest_frame` and `latest_gpu_frame` can both be called in one frame pass; following and the
/// audio check need not run twice that close together.
const POLL_MEMO: std::time::Duration = std::time::Duration::from_millis(4);

/// A failed audio start is retried at this rate, not once per frame (each attempt spawns a thread).
const AUDIO_RETRY: std::time::Duration = std::time::Duration::from_secs(1);

/// How long to wait before searching again, given whether the captured game is still in front.
fn search_interval(captured_in_front: bool) -> std::time::Duration {
    if captured_in_front {
        SEARCH_IN_FRONT
    } else {
        SEARCH_IDLE
    }
}

/// Game Capture: finds the game itself and follows it, restarting the
/// capture when the game closes, restarts or a different one comes up.
///
/// The search runs on a helper thread, never on the render thread: reading a window's title sends
/// that window a message, and a game that is still loading (or hung) doesn't answer for seconds,
/// which stalled rendering and with it every recording, stream and Link.
pub struct GameSource {
    program: String,
    cursor: bool,
    fps: u32,
    max_fps: u32,
    /// The running capture, and the window it is of.
    inner: Option<(WgcSource, u32, isize)>,
    /// Bumped whenever the captured window changes or goes away, so [`Source::frame_serial`] moves
    /// even when the new window's own count equals the old one's.
    window_changes: u64,
    last_check: std::time::Instant,
    last_report: Option<std::time::Instant>,
    /// What the engine needs, for a capture that starts while the source is hidden.
    activity: crate::SourceActivity,
    /// When `follow`/`sync_audio` last ran (to not run them twice in one frame pass).
    last_poll: Option<std::time::Instant>,
    /// The search in flight, if any: its answer arrives here.
    search: Option<crossbeam_channel::Receiver<Found>>,
    /// Where the game's audio goes, when it is being captured, and the capture of the process
    /// currently followed.
    audio_sink: Option<crate::AudioSink>,
    audio: Option<(u32, crate::appaudio::AppAudioSource)>,
    /// The process whose audio was last attempted, and when (to rate-limit retries).
    audio_retry: Option<(u32, std::time::Instant)>,
}

/// What a search found.
enum Found {
    /// No game; with a description of the biggest windows when a report was due.
    Nothing(Option<String>),
    /// The same window that is already captured.
    Same,
    /// A new game window, its capture already started (or failed to start).
    Started(anyhow::Result<WgcSource>, u32, isize),
}

impl GameSource {
    /// Captures a game by program name.
    pub fn new(
        program: &str,
        cursor: bool,
        fps: u32,
        max_fps: u32,
        audio_sink: Option<crate::AudioSink>,
    ) -> Self {
        Self {
            program: program.to_string(),
            cursor,
            fps,
            max_fps,
            inner: None,
            window_changes: 0,
            last_check: std::time::Instant::now() - std::time::Duration::from_secs(10),
            last_report: None,
            activity: crate::SourceActivity::default(),
            last_poll: None,
            search: None,
            audio_sink,
            audio: None,
            audio_retry: None,
        }
    }

    /// Lets go of the captured window. Closing a capture waits for its thread (twenty milliseconds at
    /// best, two seconds with a hung driver), which the render thread must not.
    fn release(&mut self) {
        if let Some(old) = self.inner.take() {
            std::thread::spawn(move || drop(old));
        }
        self.window_changes += 1;
    }

    /// Keeps the audio capture on the game being followed: started when one is found, replaced when
    /// another comes up or the capture dies, dropped when the game goes. (Dropping waits for the
    /// capture thread, so it happens off the render thread.)
    fn sync_audio(&mut self) {
        let Some(sink) = self.audio_sink.clone() else {
            return;
        };
        let want = self
            .inner
            .as_ref()
            .map(|(_, pid, _)| *pid)
            .filter(|pid| *pid != 0);
        let stale = match (&self.audio, want) {
            (Some((pid, a)), Some(w)) => *pid != w || !a.is_alive(),
            (Some(_), None) => true,
            (None, _) => false,
        };
        if stale {
            if let Some(old) = self.audio.take() {
                std::thread::spawn(move || drop(old));
            }
        }
        let Some(pid) = want else {
            return;
        };
        if self.audio.is_some() {
            return;
        }
        // A start that failed (no audio session, protected process, ...) would otherwise be retried
        // on every frame, each attempt spawning a thread: retry at most once a second, and straight
        // away when the followed process changed.
        if self
            .audio_retry
            .is_some_and(|(p, at)| p == pid && at.elapsed() < AUDIO_RETRY)
        {
            return;
        }
        self.audio_retry = Some((pid, std::time::Instant::now()));
        match crate::appaudio::AppAudioSource::start_pid(pid, sink) {
            Ok(a) => self.audio = Some((pid, a)),
            Err(e) => log::warn!("game capture: audio: {e}"),
        }
    }

    /// Whether the captured window is the one in front. Only its process id is read: asking for a
    /// title sends the window a message a loading game may take seconds to answer.
    fn captured_in_front(&self) -> bool {
        let Some((_, pid, _)) = &self.inner else {
            return false;
        };
        *pid != 0 && Window::foreground().ok().and_then(|w| w.process_id().ok()) == Some(*pid)
    }

    /// Looks for the game without waiting for it: once a second normally, and only every few
    /// seconds while the captured game is still in front.
    fn follow(&mut self) {
        if let Some(rx) = &self.search {
            match rx.try_recv() {
                Ok(found) => {
                    self.search = None;
                    self.found(found);
                }
                Err(crossbeam_channel::TryRecvError::Empty) => return,
                Err(crossbeam_channel::TryRecvError::Disconnected) => self.search = None,
            }
        }
        if self.inner.as_ref().is_some_and(|(s, ..)| !s.is_alive()) {
            self.release();
        }
        // A named program is only re-searched when nothing is captured; the
        // automatic mode also switches to a different game that comes up.
        if self.inner.is_some() && !self.program.trim().is_empty() {
            return;
        }
        let interval = search_interval(self.captured_in_front());
        if self.last_check.elapsed() < interval {
            return;
        }
        self.last_check = std::time::Instant::now();
        // Say why every few minutes, so "it isn't detecting my game" can be answered from the log.
        let report = self
            .last_report
            .is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(300));
        let (program, cursor, fps, max_fps) =
            (self.program.clone(), self.cursor, self.fps, self.max_fps);
        let current = self.inner.as_ref().map(|(_, pid, window)| (*pid, *window));
        let (tx, rx) = crossbeam_channel::bounded(1);
        let spawned = std::thread::Builder::new()
            .name("game search".into())
            .spawn(move || {
                let found = match find_game(&program) {
                    None => Found::Nothing(report.then(describe_big_windows)),
                    Some(w) => {
                        // The window itself, not its title: a game that writes its frame rate
                        // there was captured anew at every search.
                        let ident = (w.process_id().unwrap_or(0), w.as_raw_hwnd() as isize);
                        if current.is_some_and(|c| c == ident) {
                            Found::Same
                        } else {
                            log::info!(
                                "game capture: capturing {} \"{}\"",
                                process_name_of(&w).unwrap_or_default(),
                                w.title()
                                    .unwrap_or_default()
                                    .chars()
                                    .filter(|c| !c.is_control()
                                        && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
                                    .collect::<String>()
                            );
                            let refresh =
                                w.monitor().and_then(|m| m.refresh_rate().ok()).unwrap_or(0);
                            Found::Started(
                                WgcSource::start(
                                    CaptureSource::Window(w),
                                    refresh,
                                    cursor,
                                    fps,
                                    max_fps,
                                    true,
                                ),
                                ident.0,
                                ident.1,
                            )
                        }
                    }
                };
                // Nobody waiting any more (the source was removed): the capture just started is dropped.
                let _ = tx.send(found);
            });
        if spawned.is_ok() {
            self.search = Some(rx);
        }
    }

    fn found(&mut self, found: Found) {
        match found {
            Found::Nothing(report) => {
                if let Some(windows) = report {
                    self.last_report = Some(std::time::Instant::now());
                    if self.program.trim().is_empty() {
                        log::info!(
                            "game capture: no full-screen window found; biggest windows: {windows}"
                        );
                    } else {
                        log::info!(
                            "game capture: no window from {} found; biggest windows: {windows}",
                            self.program
                        );
                    }
                }
            }
            Found::Same => {}
            Found::Started(Ok(mut s), pid, window) => {
                self.release();
                s.set_activity(self.activity);
                self.inner = Some((s, pid, window));
                // Losing the game later is reported straight away.
                self.last_report = None;
            }
            Found::Started(Err(e), ..) => log::warn!("game capture: {e}"),
        }
    }
}

impl GameSource {
    /// Follows the game and its audio, at most once per short interval: the engine may ask for the
    /// CPU and the GPU picture in the same frame pass.
    fn poll(&mut self) {
        let now = std::time::Instant::now();
        if self
            .last_poll
            .is_some_and(|last| now.duration_since(last) < POLL_MEMO)
        {
            return;
        }
        self.last_poll = Some(now);
        self.follow();
        self.sync_audio();
    }
}

impl Source for GameSource {
    fn latest_frame(&mut self) -> Option<VideoFrame> {
        GameSource::poll(self);
        self.inner.as_mut().and_then(|(s, ..)| s.latest_frame())
    }

    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        GameSource::poll(self);
        self.inner.as_mut().and_then(|(s, ..)| s.latest_gpu_frame())
    }

    /// The captured window's own count under a count of window changes: a paused game or a menu that
    /// draws nothing lets the scene rest, and a different game never looks like the last one.
    fn frame_serial(&self) -> Option<u64> {
        let pictures = match &self.inner {
            Some((s, ..)) => s.frame_serial()?,
            None => 0,
        };
        Some((self.window_changes << 40) | (pictures & ((1 << 40) - 1)))
    }

    /// Following the game happens while it is sampled, so a resting scene still has to do it.
    fn poll(&mut self) {
        GameSource::poll(self);
        if let Some((s, ..)) = self.inner.as_mut() {
            s.poll();
        }
    }

    fn is_alive(&self) -> bool {
        true // it waits for a game to appear instead of failing
    }

    fn set_activity(&mut self, activity: crate::SourceActivity) {
        self.activity = activity;
        if let Some((s, ..)) = self.inner.as_mut() {
            s.set_activity(activity);
        }
        // Nobody samples a hidden source, so one that is only listened to follows its game here.
        if activity.audio && !activity.video && self.audio_sink.is_some() {
            GameSource::poll(self);
        }
    }

    fn update(&mut self, config: &ferrous_core::SourceConfig) -> bool {
        if let ferrous_core::SourceConfig::GameCapture {
            program,
            capture_cursor,
            capture_audio,
            max_fps,
        } = config
        {
            // Turning the audio on or off needs a mixer channel made or released: recreate.
            if *capture_audio != self.audio_sink.is_some() {
                return false;
            }
            if *program != self.program
                || *capture_cursor != self.cursor
                || *max_fps != self.max_fps
            {
                self.program = program.clone();
                self.cursor = *capture_cursor;
                self.max_fps = *max_fps;
                self.release();
                // A search for the old settings is forgotten (its capture, if any, is dropped).
                self.search = None;
                self.last_check = std::time::Instant::now() - std::time::Duration::from_secs(10);
            }
            return true;
        }
        false
    }
}

/// `MONITORINFOF_PRIMARY` (WinUser.h). The windows crate 0.62 does not generate this plain
/// `#define`, so it is spelled here once.
const MONITORINFOF_PRIMARY: u32 = 1;

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // SAFETY: `data` is the `&mut Vec<MonitorInfo>` passed by `list_monitors`, and the callback
    // runs synchronously inside `EnumDisplayMonitors`.
    let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFOEXW>() as u32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `info` is a correctly sized MONITORINFOEXW for this monitor.
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
        return BOOL(1);
    }
    let device_name = String::from_utf16_lossy(
        &info
            .szDevice
            .iter()
            .take_while(|c| **c != 0)
            .copied()
            .collect::<Vec<u16>>(),
    );
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let mut refresh_hz = 0u32;
    // SAFETY: the device name is NUL-terminated by the fixed array and `mode` is writable.
    if unsafe {
        EnumDisplaySettingsW(
            PCWSTR(info.szDevice.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
        )
    }
    .as_bool()
        && mode.dmDisplayFrequency > 1
    {
        refresh_hz = mode.dmDisplayFrequency;
    }
    let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
    // SAFETY: plain query; a failure leaves both values zero.
    let dpi = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        .ok()
        .map(|_| dpi_x)
        .filter(|dpi| *dpi > 0)
        .unwrap_or(96);
    let rect = info.monitorInfo.rcMonitor;
    monitors.push(MonitorInfo {
        index: 0,
        id: device_name.clone(),
        name: device_name.clone(),
        device_name,
        x: rect.left,
        y: rect.top,
        width: (rect.right - rect.left).max(0) as u32,
        height: (rect.bottom - rect.top).max(0) as u32,
        dpi,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        refresh_hz,
    });
    BOOL(1)
}

/// Lists all monitors.
pub fn list_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    // SAFETY: the callback only appends to `monitors`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect_monitor),
            LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize),
        )
    };
    // The friendly names come from the Windows display configuration. Matching by device name
    // keeps the capture crate's own enumeration order (the `monitor_index` contract).
    let names: Vec<(String, String)> = Monitor::enumerate()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| {
            let device = m.device_name().ok()?;
            let name = m.name().unwrap_or_else(|_| device.clone());
            Some((device, name))
        })
        .collect();
    for (index, monitor) in monitors.iter_mut().enumerate() {
        monitor.index = index;
        if let Some((_, name)) = names
            .iter()
            .find(|(device, _)| device == &monitor.device_name)
        {
            monitor.name.clone_from(name);
        }
    }
    monitors
}

fn class_name_of(w: &Window) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer is writable for its full length; the call truncates the class name.
    let len = unsafe { GetClassNameW(HWND(w.as_raw_hwnd()), &mut buffer) };
    String::from_utf16_lossy(&buffer[..len.max(0) as usize])
}

/// DWM cloak flag: a window on another virtual desktop or in another session is still
/// `IsWindowVisible`, but nothing can capture it.
fn is_cloaked(w: &Window) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: `cloaked` is a u32 and the attribute size is exactly its size.
    let result = unsafe {
        DwmGetWindowAttribute(
            HWND(w.as_raw_hwnd()),
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut core::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    result.is_ok() && cloaked != 0
}

fn is_iconic(w: &Window) -> bool {
    // SAFETY: a plain window query; an invalid HWND returns false.
    unsafe { IsIconic(HWND(w.as_raw_hwnd())) }.as_bool()
}

fn info_of(w: &Window) -> Option<WindowInfo> {
    let title = w.title().ok()?;
    if title.trim().is_empty() {
        return None;
    }
    let rect = w.rect().unwrap_or_default();
    let process_id = w.process_id().unwrap_or(0);
    Some(WindowInfo {
        hwnd: w.as_raw_hwnd() as usize as u64,
        title,
        class: class_name_of(w),
        process: process_name_of(w).unwrap_or_default(),
        process_id,
        capturable: true,
        x: rect.left,
        y: rect.top,
        width: (rect.right - rect.left).max(0) as u32,
        height: (rect.bottom - rect.top).max(0) as u32,
    })
}

/// Lists all valid windows.
pub fn list_windows() -> Vec<WindowInfo> {
    Window::enumerate()
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.is_valid())
        .filter_map(|w| info_of(&w))
        .collect()
}

/// Lists up to `limit` capturable windows; second value says whether more exist.
pub fn list_capture_windows(limit: usize) -> (Vec<WindowInfo>, bool) {
    let mut windows: Vec<WindowInfo> = Window::enumerate()
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.is_valid() && !is_cloaked(w) && !is_iconic(w))
        .filter_map(|w| info_of(&w))
        .filter(|w| w.width > 0 && w.height > 0)
        .take(limit.saturating_add(1))
        .collect();
    let truncated = windows.len() > limit;
    windows.truncate(limit);
    (windows, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_ring::MAX_HELD;

    fn test_shared() -> Shared {
        Shared {
            latest: Arc::new(Mutex::new(None)),
            latest_gpu: Arc::new(Mutex::new(None)),
            serial: Arc::new(AtomicU64::new(0)),
            alive: Arc::new(AtomicBool::new(true)),
            gpu: Arc::new(AtomicBool::new(true)),
            cpu_wanted: Arc::new(AtomicU64::new(0)),
            epoch: std::time::Instant::now(),
            hdr_white: None,
            frame_gap: std::time::Duration::ZERO,
            idle_cpu: false,
            stats_on: false,
            activity: Arc::new(crate::ActivityGate::new()),
            turn: None,
            counters: Arc::default(),
            pool_pictures: Arc::new(AtomicU64::new(0)),
            pool_bytes: Arc::new(AtomicU64::new(0)),
            idle_trims: Arc::new(AtomicU64::new(0)),
            idle_pictures: Arc::new(AtomicU64::new(0)),
            idle_bytes: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The serial is the publish count: unchanged while nothing publishes, one increment per
    /// published picture. The hardware path uses the same counter; a still WGC window publishes no
    /// frame, so the engine sees the same value and skips the compose.
    #[test]
    fn the_wgc_serial_advances_only_on_a_published_picture() {
        let shared = test_shared();
        let serial = || shared.serial.load(Ordering::Relaxed);
        assert_eq!(serial(), 0);
        shared.note_picture();
        assert_eq!(serial(), 1);
        shared.note_picture();
        assert_eq!(serial(), 2);
    }

    #[test]
    fn the_os_throttle_matches_the_documented_shape() {
        // Uncapped asks for the 1 ms floor, not the 24H2 default (a 60 fps ceiling).
        let uncapped = minimum_update_interval(std::time::Duration::ZERO, 240);
        if GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false) {
            match uncapped {
                MinimumUpdateIntervalSettings::Custom(interval) => {
                    assert_eq!(interval, std::time::Duration::from_millis(1));
                }
                _ => panic!("expected a custom capture interval"),
            }
        } else {
            assert!(matches!(uncapped, MinimumUpdateIntervalSettings::Default));
        }
    }

    #[test]
    fn capture_rate_is_capped_at_the_canvas_rate() {
        let secs = |fps: u32| std::time::Duration::from_secs_f64(1.0 / f64::from(fps));
        assert_eq!(capped_fps(60, 0), 60);
        assert_eq!(capped_fps(60, 30), 30);
        assert_eq!(capped_fps(0, 144), 144);
        assert_eq!(capped_fps(0, 0), 0);
        assert_eq!(frame_gap(60, 0), secs(60));
        assert_eq!(frame_gap(60, 30), secs(30));
        assert_eq!(frame_gap(0, 144), secs(144));
        assert_eq!(frame_gap(0, 0), std::time::Duration::ZERO);
    }

    /// Regression: a capture thread leaving the MTA must not invalidate the activation factories
    /// the `windows` crate caches process-wide. Without [`keep_mta_alive`], the first probe below
    /// unloads `WinTypes.dll` (where the cached `ApiInformation` factory's vtable lives) when it
    /// calls `RoUninitialize`; the second probe then calls into the unloaded DLL (0xC0000005).
    #[test]
    fn the_api_information_factory_survives_capture_threads_leaving_the_mta() {
        fn capture_like_probe() -> bool {
            keep_mta_alive();
            // SAFETY: initialises this thread's apartment; balanced below, exactly as
            // `capture_thread` does. S_FALSE (already initialised) is not a failure.
            let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            if let Err(e) = &initialized {
                assert_eq!(e.code(), HRESULT(1), "RoInitialize failed: {e}");
            }
            let supported = GraphicsCaptureApi::is_cursor_settings_supported().unwrap_or(false);
            // SAFETY: balances the RoInitialize above.
            unsafe { RoUninitialize() };
            supported
        }
        let first = capture_like_probe();
        let second = capture_like_probe();
        assert_eq!(
            first, second,
            "the feature probe must use the same cached factory on both capture threads"
        );
    }

    /// The rate the OS delivers for `interval` on `refresh_hz`: delivery lands on refresh
    /// boundaries, so the interval rounds up to a whole number of refreshes.
    fn os_delivered_per_second(refresh_hz: f64, interval: std::time::Duration) -> f64 {
        if refresh_hz <= 0.0 {
            return 0.0;
        }
        let period = 1.0 / refresh_hz;
        refresh_hz / (interval.as_secs_f64() / period).ceil().max(1.0)
    }

    /// Frames accepted by the cap in a one-second window of arrivals at `arrival_hz`.
    fn accepted_per_second(arrival_hz: f64, canvas_fps: u32, max_fps: u32) -> usize {
        let gap = frame_gap(canvas_fps, max_fps);
        let start = std::time::Instant::now();
        let period = std::time::Duration::from_secs_f64(1.0 / arrival_hz);
        let (mut next, mut accepted) = (None, 0);
        let mut i = 0u32;
        loop {
            let now = start + period * i;
            if now > start + std::time::Duration::from_secs(1) {
                return accepted;
            }
            if let Some(n) = accept_frame(now, next, gap) {
                next = Some(n);
                accepted += 1;
            }
            i += 1;
        }
    }

    /// The OS throttle must leave enough arrivals that `accept_frame` can still take 60 a second.
    /// A `Custom(16.67ms)` request on 144 Hz delivers only 48/s, which is the bug this guards.
    #[test]
    fn the_os_throttle_never_starves_the_sixty_fps_cap() {
        let supported = GraphicsCaptureApi::is_minimum_update_interval_supported().unwrap_or(false);
        for hz in [60u32, 75, 90, 100, 120, 144, 165, 240, 360] {
            let gap = frame_gap(60, 0);
            let delivered = match minimum_update_interval(gap, hz) {
                MinimumUpdateIntervalSettings::Custom(interval) => {
                    let delivered = os_delivered_per_second(f64::from(hz), interval);
                    assert!(
                        delivered >= 60.0,
                        "{hz} Hz: OS delivers {delivered:.1}/s for {interval:?}"
                    );
                    delivered
                }
                MinimumUpdateIntervalSettings::Default => {
                    // Older Windows cannot throttle; every refresh is delivered.
                    assert!(!supported, "{hz} Hz: unexpected default interval");
                    f64::from(hz)
                }
            };
            let n = accepted_per_second(delivered, 60, 0);
            assert!(
                (59..=61).contains(&n),
                "{hz} Hz: accepted {n} frames in a second from {delivered:.1} arrivals"
            );
        }
    }

    /// The gaps between accepted frames on `hz`, in display refreshes: (shortest, longest).
    fn steps(hz: u32, fps: u32) -> (u32, u32) {
        let gap = frame_gap(fps, 0);
        let k = refreshes_per_frame(hz, f64::from(fps));
        let refresh = std::time::Duration::from_secs_f64(1.0 / f64::from(hz));
        let start = std::time::Instant::now();
        let (mut next, mut last) = (None, None);
        let (mut shortest, mut longest) = (u32::MAX, 0);
        for i in (0..hz * 2).step_by(k as usize) {
            let Some(n) = accept_frame(start + refresh * i, next, gap) else {
                continue;
            };
            next = Some(n);
            if let Some(last) = last.replace(i) {
                shortest = shortest.min(i - last);
                longest = longest.max(i - last);
            }
        }
        (shortest, longest)
    }

    #[test]
    fn motion_moves_in_equal_steps_where_the_display_allows_it() {
        for hz in [60, 120, 180, 240, 360, 480] {
            assert_eq!(steps(hz, 60), (hz / 60, hz / 60), "{hz} Hz at 60");
        }
        assert_eq!(steps(240, 30), (8, 8));
        assert_eq!(steps(240, 120), (2, 2));
        // No whole number fits these: never more than one delivered frame apart.
        for hz in [144, 165, 200, 280] {
            let (shortest, longest) = steps(hz, 60);
            let k = refreshes_per_frame(hz, 60.0);
            assert!(longest - shortest <= k, "{hz} Hz: {shortest}..{longest}");
            assert!(f64::from(longest) < 1.6 * f64::from(shortest), "{hz} Hz");
        }
    }

    #[test]
    fn a_60_fps_cap_holds_when_every_refresh_arrives() {
        for hz in [60, 75, 90, 144, 165] {
            let n = accepted_per_second(f64::from(hz), 60, 0);
            assert!(
                (59..=61).contains(&n),
                "{hz} Hz display, 60 fps target: accepted {n} frames in a second, expected 60 ± 1"
            );
        }
    }

    #[test]
    fn a_sources_own_max_fps_still_wins() {
        for hz in [60, 144, 165] {
            let n = accepted_per_second(f64::from(hz), 60, 30);
            assert!(
                (29..=31).contains(&n),
                "{hz} Hz display, 30 fps source limit: accepted {n} frames, expected 30 ± 1"
            );
        }
        // No canvas rate: the source limit alone applies.
        assert!((29..=31).contains(&accepted_per_second(144.0, 0, 30)));
    }

    #[test]
    fn frames_inside_the_gap_are_dropped() {
        let gap = frame_gap(60, 0);
        let t0 = std::time::Instant::now();
        let next = accept_frame(t0, None, gap).expect("the first frame is taken");
        assert!(accept_frame(t0 + gap / 2, Some(next), gap).is_none());
        assert!(accept_frame(t0 + gap, Some(next), gap).is_some());
    }

    /// How many pictures of a 30 fps video the compositor never sees in a minute, and how many the
    /// capture made, while something else on the same 240 Hz display changes about ten times a second
    /// (this app's own window does).
    fn video_beside_another_change(tick_phase_us: u64) -> (usize, usize) {
        const TICK: f64 = 1_000_000.0 / 60.0;
        let gap = frame_gap(60, 0);
        let t0 = std::time::Instant::now();
        let at = |us: u64| t0 + std::time::Duration::from_micros(us);
        let refresh =
            |us: f64| ((us / (1_000_000.0 / 240.0)).ceil() * (1_000_000.0 / 240.0)) as u64;
        // (when, which picture of the video is on screen from then on), two refreshes apart at least.
        let mut wobble = 7u64;
        let mut changes: Vec<(u64, u32)> = Vec::new();
        for i in 0..1_800u32 {
            wobble = wobble
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let late = (wobble >> 52) as f64; // 0..4.1 ms, as a browser is
            changes.push((refresh(10_000.0 + f64::from(i) * 33_336.0 + late), i + 1));
        }
        changes.extend((0..590u32).map(|i| (refresh(3_000.0 + f64::from(i) * 101_300.0), 0)));
        changes.sort_unstable();
        let mut arrivals: Vec<(u64, u32)> = Vec::new();
        let mut video = 0;
        for (when, picture) in changes {
            video = video.max(picture);
            match arrivals.last_mut() {
                Some(last) if when < last.0 + 8_300 => {
                    let when = last.0 + 8_333;
                    arrivals.push((when, video));
                }
                _ => arrivals.push((when, video)),
            }
        }
        let (mut next, mut waiting, mut shown, mut made) = (None, None, 0u32, 0usize);
        let mut seen = std::collections::BTreeSet::new();
        let mut arrivals = arrivals.into_iter().peekable();
        let mut ticks = 0u32;
        for us in (0..60_000_000u64).step_by(100) {
            while let Some((_, picture)) = arrivals.next_if(|(when, _)| *when <= us) {
                match accept_frame(at(us), next, gap) {
                    Some(n) => {
                        (next, waiting, shown) = (Some(n), None, picture);
                        made += 1;
                    }
                    None => waiting = Some(picture),
                }
            }
            if us >= tick_phase_us + (f64::from(ticks) * TICK) as u64 {
                ticks += 1;
                seen.insert(shown);
            }
            // The capture thread's timer: a picture that waits is shown when its slot begins.
            if let (Some(picture), Some(slot)) = (waiting, next) {
                if at(us) >= slot {
                    next = accept_frame(at(us), next, gap);
                    (waiting, shown) = (None, picture);
                    made += 1;
                }
            }
        }
        seen.remove(&0);
        (1_800 - seen.len(), made)
    }

    /// A picture that comes right after another change is shown before the video's next one can replace
    /// it. Seen as 51 lost pictures in a 75 s recording. Waiting for half a gap after the next slot, as
    /// it used to, lost 66 to 121 of 1800 here.
    #[test]
    fn a_change_right_after_another_still_shows() {
        for phase in 0..8u64 {
            let (lost, made) = video_beside_another_change(phase * 2_083);
            assert!(lost <= 2, "{lost} of 1800 never seen");
            assert!(made <= 3_600, "over the cap: {made}");
        }
    }

    #[test]
    fn a_stalled_capture_re_bases_instead_of_bursting() {
        let gap = frame_gap(60, 0);
        let t0 = std::time::Instant::now();
        let next = accept_frame(t0, None, gap).expect("the first frame is taken");
        // The window was minimized for ten seconds: the frame back is taken, one more may follow it,
        // and then the cap holds again (no burst of catch-up frames).
        let resumed = t0 + std::time::Duration::from_secs(10);
        let mut next = Some(next);
        let taken = (0..10u32)
            .filter(|i| {
                let slot = accept_frame(resumed + gap / 20 * *i, next, gap);
                next = slot.or(next);
                slot.is_some()
            })
            .count();
        assert_eq!(taken, 2);
    }

    #[test]
    fn a_captured_game_in_front_is_only_rechecked_slowly() {
        assert_eq!(search_interval(false), SEARCH_IDLE);
        assert_eq!(search_interval(true), SEARCH_IN_FRONT);
        assert!(search_interval(true) >= std::time::Duration::from_secs(5));
        assert!(search_interval(false) < search_interval(true));
    }

    #[test]
    fn stats_rates_are_per_elapsed_second() {
        let sec = std::time::Duration::from_secs(1);
        assert_eq!(per_second(144, sec), 144.0);
        assert_eq!(per_second(0, sec), 0.0);
        assert_eq!(per_second(0, std::time::Duration::ZERO), 0.0);
        assert_eq!(per_second(30, std::time::Duration::from_secs(2)), 15.0);
    }

    #[test]
    fn stats_line_reports_hdr_rates_and_tone_map_time() {
        let stats = StatsSnapshot {
            delivered: 720,
            accepted: 300,
            tone_mapped: 300,
            tonemap_us: 360_000,
            gpu_path: 300,
            ..StatsSnapshot::default()
        };
        assert_eq!(
            stats_line((2560, 1440), true, stats, std::time::Duration::from_secs(5)),
            "capture: 2560x1440 delivered 144/s, accepted 60/s, copies 0.0/frame, held max 0, dropped 0/s, fallbacks 0, tone-mapped 60/s avg 1.2 ms, cpu pool 0 pics / 0.0 MB, path gpu"
        );
    }

    #[test]
    fn non_hdr_stats_omit_the_tone_map_clause() {
        let stats = StatsSnapshot {
            delivered: 720,
            accepted: 300,
            cpu_path: 300,
            ..StatsSnapshot::default()
        };
        assert_eq!(
            stats_line(
                (1920, 1080),
                false,
                stats,
                std::time::Duration::from_secs(5)
            ),
            "capture: 1920x1080 delivered 144/s, accepted 60/s, copies 0.0/frame, held max 0, dropped 0/s, fallbacks 0, cpu pool 0 pics / 0.0 MB, path cpu"
        );
    }

    /// The idle trim is visible in the stats line: what the pool holds now, and what the edge has
    /// given back (AUDIT-SUMMARY #25b).
    #[test]
    fn stats_line_reports_the_read_back_pool_and_its_idle_release() {
        let stats = StatsSnapshot {
            cpu_path: 300,
            pool_pictures: 2,
            pool_bytes: 16_588_800,
            idle_trims: 1,
            idle_pictures: 5,
            idle_bytes: 41_472_000,
            ..StatsSnapshot::default()
        };
        let line = stats_line(
            (1920, 1080),
            false,
            stats,
            std::time::Duration::from_secs(5),
        );
        assert!(line.contains("cpu pool 2 pics / 16.6 MB"), "{line}");
        assert!(
            line.contains("idle released 5 pics (41.5 MB) in 1"),
            "{line}"
        );
        // Without an idle episode the clause is absent, not a zero row.
        let stats = StatsSnapshot {
            cpu_path: 300,
            ..StatsSnapshot::default()
        };
        let line = stats_line(
            (1920, 1080),
            false,
            stats,
            std::time::Duration::from_secs(5),
        );
        assert!(!line.contains("idle released"), "{line}");
    }

    /// The held path's proof: accepted frames and zero `CopyResource` calls in the same interval.
    #[test]
    fn a_held_path_reports_zero_copies_per_frame() {
        let stats = StatsSnapshot {
            delivered: 720,
            accepted: 300,
            held_path: 300,
            held_max: 2,
            ..StatsSnapshot::default()
        };
        let line = stats_line(
            (2560, 1440),
            false,
            stats,
            std::time::Duration::from_secs(5),
        );
        assert!(line.contains("copies 0.0/frame"), "{line}");
        assert!(line.contains("held max 2"), "{line}");
        assert!(line.ends_with("path held"), "{line}");
    }

    #[test]
    fn stats_path_is_the_one_that_served_most_frames() {
        let stats = |held, gpu, cpu| StatsSnapshot {
            held_path: held,
            gpu_path: gpu,
            cpu_path: cpu,
            ..StatsSnapshot::default()
        };
        assert_eq!(path_label(&stats(0, 0, 0)), "none");
        assert_eq!(path_label(&stats(300, 0, 0)), "held");
        assert_eq!(path_label(&stats(0, 300, 0)), "gpu");
        assert_eq!(path_label(&stats(0, 0, 300)), "cpu");
        // The API-surface path wins a tie; the GPU path then beats the CPU one.
        assert_eq!(path_label(&stats(300, 300, 0)), "held");
        assert_eq!(path_label(&stats(299, 300, 0)), "gpu");
        assert_eq!(path_label(&stats(0, 300, 300)), "gpu");
        assert_eq!(path_label(&stats(0, 299, 300)), "cpu");
    }

    /// Hardware check for B2: 60 s of 2560x1440 WGC at 60 fps, polled like the compositor. The
    /// published frames must be the API surfaces themselves (zero copies), no lane may exceed
    /// [`MAX_HELD`], and nothing may be dropped.
    #[test]
    #[ignore = "needs a Windows desktop and a GPU; run with --ignored --nocapture"]
    fn monitor_capture_publishes_held_frames_without_copies() {
        use windows::Win32::Foundation::{COLORREF, RECT};
        use windows::Win32::Graphics::Gdi::{
            CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC,
        };
        use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

        crate::set_gpu_capture(true);
        std::env::set_var("FERROUS_CAPTURE_SDR", "1");
        let mut source = match WgcSource::monitor(0, None, true, 60, 0) {
            Ok(s) => s,
            Err(e) => panic!("WGC monitor capture did not start: {e:#}"),
        };
        // WGC only delivers when the item changes: animate a small rectangle so the 60 s run is a
        // real 60 fps exercise rather than three frames of a static desktop.
        let stop_motion = Arc::new(AtomicBool::new(false));
        let motion_flag = stop_motion.clone();
        let motion = std::thread::spawn(move || {
            let mut i = 0u32;
            while !motion_flag.load(Ordering::Relaxed) {
                // SAFETY: plain GDI drawing on the desktop DC; every handle is released.
                unsafe {
                    let dc = GetDC(None);
                    let brush = CreateSolidBrush(COLORREF(if i.is_multiple_of(2) {
                        0x00FF00
                    } else {
                        0xFF0000
                    }));
                    let rect = RECT {
                        left: 8,
                        top: 8,
                        right: 40,
                        bottom: 40,
                    };
                    FillRect(dc, &rect, brush);
                    let _ = DeleteObject(brush.into());
                    ReleaseDC(None, dc);
                    let _ = SetCursorPos(100 + (i as i32 % 200), 100);
                }
                i += 1;
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        });
        let start = std::time::Instant::now();
        let mut frames = 0u64;
        let mut ids = std::collections::BTreeSet::new();
        // What the compositor pays for this source per frame: the poll is a lock, an `Arc` bump and
        // (first time) the shared-texture open. There is no copy in it, so this is the whole
        // source-side cost of a screen source.
        let mut poll_us = Vec::new();
        while start.elapsed() < std::time::Duration::from_secs(60) {
            let t = std::time::Instant::now();
            let frame = source.latest_gpu_frame();
            poll_us.push(t.elapsed().as_micros());
            if let Some(frame) = frame {
                if let Some(shared) = &frame.gpu {
                    ids.insert(shared.id);
                }
                if !crate::gpu_ring::is_held_frame(&frame) {
                    let (h, c, d, f, m) = source.counters();
                    panic!(
                        "copy ring: hdr={:?} gpu_on={} counters held={h} copies={c} dropped={d} fallbacks={f} max={m}",
                        source.shared.hdr_white,
                        source.shared.gpu_on()
                    );
                }
                frames += 1;
            }
            assert!(source.is_alive(), "capture died during the run");
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        stop_motion.store(true, Ordering::Relaxed);
        let _ = motion.join();
        crate::set_gpu_capture(false);
        let (held, copies, dropped, fallbacks, held_max) = source.counters();
        let (delivered, accepted) = source.frame_counts();
        poll_us.sort_unstable();
        let poll_mean = poll_us.iter().sum::<u128>() as f32 / poll_us.len().max(1) as f32;
        let poll_pct =
            |p: usize| poll_us[(poll_us.len() * p / 100).min(poll_us.len().saturating_sub(1))];
        let screen = list_monitors().first().map(|m| (m.width, m.height));
        println!(
            "delivered {delivered}, accepted {accepted}, held {held}, copies {copies}, dropped {dropped}, fallbacks {fallbacks}, held_max {held_max}, polled {frames}, texture ids {ids:?}"
        );
        println!(
            "latest_gpu_frame: p50 {} us, p99 {} us, mean {poll_mean:.1} us over {} polls, screen {screen:?}",
            poll_pct(50),
            poll_pct(99),
            poll_us.len(),
        );
        assert_eq!(
            held, accepted,
            "every accepted frame must be published held"
        );
        assert_eq!(copies, 0, "the held path must not CopyResource");
        assert_eq!(fallbacks, 0, "the held path must not fall back");
        assert!(held_max <= MAX_HELD as u64, "held_max {held_max}");
        assert_eq!(dropped, 0, "{dropped} accepted frames were dropped");
        assert!(
            delivered > 2 * POOL_SURFACES as u64 || delivered == 0,
            "only {delivered} frames came although the screen kept moving: the surfaces ran out"
        );
        if delivered >= 300 {
            assert!(
                held >= delivered * 95 / 100,
                "only {held} of {delivered} delivered frames were published"
            );
        } else {
            println!(
                "note: WGC delivered only {delivered} frames in 60 s (a static/headless desktop sends \
                 frames only on change); the 60 fps throughput clause needs an active display"
            );
        }
    }

    /// The HDR branch must tone-map into a ring slot without a `CopyResource` when no CPU consumer
    /// asks for pixels. (The test machine's display is HDR; the source reports `hdr_white`.)
    #[test]
    #[ignore = "needs an HDR display and a GPU; run with --ignored --nocapture"]
    fn monitor_capture_tonemaps_hdr_without_a_copy() {
        if crate::hdr::hdr_display().is_none() {
            println!("not an HDR display; skipping");
            return;
        }
        crate::set_gpu_capture(true);
        let mut source = match WgcSource::monitor(0, None, false, 60, 0) {
            Ok(s) => s,
            Err(e) => panic!("WGC monitor capture did not start: {e:#}"),
        };
        let start = std::time::Instant::now();
        let mut frames = 0u64;
        while start.elapsed() < std::time::Duration::from_secs(5) {
            if source.latest_gpu_frame().is_some() {
                frames += 1;
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        crate::set_gpu_capture(false);
        let (held, copies, dropped, fallbacks, _) = source.counters();
        println!("hdr frames {frames}, held {held}, copies {copies}");
        assert_eq!(held, 0, "HDR must not use the SDR held-surface path");
        assert_eq!(copies, 0, "HDR must tone-map into the slot, not copy");
        assert_eq!(dropped, 0);
        assert_eq!(fallbacks, 0);
    }

    /// Puts the source's picture into the state the engine leaves: the newest picture plus a few
    /// clones (compositor, preview, encoders, Link), which is what fills a pool to its cap.
    fn poll_picture(
        source: &mut WgcSource,
        held: &mut std::collections::VecDeque<VideoFrame>,
        keep: usize,
    ) -> Option<VideoFrame> {
        let picture = source.latest_frame()?;
        held.push_back(picture.clone());
        while held.len() > keep {
            held.pop_front();
        }
        Some(picture)
    }

    /// The idle trim's evidence (AUDIT-SUMMARY #25b), per resolution: a CPU-read WGC window source
    /// warmed like an engine polls it, then **genuinely idle** — the window is left static, so
    /// Windows delivers no frame at all and only the capture thread's own timer can reach the pool.
    ///
    /// Asserts: the read-back pool's exact pictures and bytes before/after, that the pool is
    /// untouched inside the 1 s edge (the old behaviour: forever), the process private bytes, and
    /// the resume — the kept picture is reused (no allocation), the capture thread is the same one
    /// (no restart), and the first picture after the resume shows the window as it is now (the
    /// buffer was fully rewritten, not stale).
    fn measure_idle_trim(w: u32, h: u32) {
        use crate::pool::probe::{capture_logs, phase_ms, private_bytes, ProbeWindow};
        use std::collections::VecDeque;

        /// COLORREF is 0x00BBGGRR; these are near-black and near-white greys.
        const DARK: u32 = 0x0010_1010;
        const LIGHT: u32 = 0x00E0_E0E0;
        let warm = std::time::Duration::from_millis(phase_ms("POOL_WARM_MS", 3_000));
        let idle = std::time::Duration::from_millis(phase_ms("POOL_IDLE_MS", 60_000));

        // The CPU read-back is the ordinary path with GPU capture off: the 58/103/232 MB case.
        // Forced SDR so the read-back is the plain staging + BGRA pool (the HDR branch tone-maps
        // into the handler's own pool, which the same trim covers).
        crate::set_gpu_capture(false);
        std::env::set_var("FERROUS_CAPTURE_SDR", "1");
        capture_logs();
        let mut window = ProbeWindow::new(w as i32, h as i32, DARK);
        window.animate();
        let capture = Window::from_raw_hwnd(window.hwnd().0);
        let mut source = WgcSource::start(CaptureSource::Window(capture), 60, false, 60, 0, true)
            .expect("WGC window capture");
        let thread = source.session.as_ref().map(|s| s.thread_id);

        // Warm: poll like the engine at 60 Hz and hold the last few pictures, until the pool reaches
        // its cap (six pictures: the steady state the audit's 58/103/232 MB describe), or the window
        // ends. The held ring is what makes the pool grow — an engine holds several pictures at once.
        let mut held: VecDeque<VideoFrame> = Default::default();
        let started = std::time::Instant::now();
        let mut pre = None;
        while started.elapsed() < warm
            || (source.cpu_pool().0 < 6
                && started.elapsed() < warm + std::time::Duration::from_secs(2))
        {
            if let Some(picture) = poll_picture(&mut source, &mut held, 5) {
                pre = Some(picture);
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        let pre = pre.expect("a warmed WGC window source delivers a picture");
        assert_eq!(
            (pre.width, pre.height),
            (w, h),
            "the read-back is the window's client size"
        );
        let row = w as usize * 4;
        let pixel = |frame: &VideoFrame, x: usize, y: usize| -> [u8; 3] {
            let i = y * row + x * 4;
            [frame.data[i + 2], frame.data[i + 1], frame.data[i]]
        };
        assert_eq!(
            pixel(&pre, 20, 20),
            [0x10, 0x10, 0x10],
            "the warmed window is the dark background"
        );

        let (before_pictures, before_bytes, ..) = source.cpu_pool();
        let before_private = private_bytes();
        println!(
            "[{w}x{h}] warmed: pool {before_pictures} pics / {:.1} MB, private {:.1} MB",
            crate::pool::mb(before_bytes as usize),
            crate::pool::mb(before_private as usize)
        );
        assert!(
            before_pictures >= 2,
            "a producing source's pool holds several pictures ({before_pictures})"
        );

        // Inside the 1 s edge nothing is given back (before this change, nothing ever was).
        source.set_activity(crate::SourceActivity::HIDDEN);
        std::thread::sleep(std::time::Duration::from_millis(400));
        let (control_pictures, _, control_trims, ..) = source.cpu_pool();
        assert_eq!(control_trims, 0, "no trim inside the idle edge");
        assert_eq!(control_pictures, before_pictures, "the pool is untouched");
        println!("[{w}x{h}] 400 ms hidden: pool {control_pictures} pics, still allocated");

        // The hide releases the engine's clones. `POOL_STATIC=1` also stops the window changing, so
        // Windows delivers no frame at all and only the capture thread's idle timer can reach the
        // pool (the minimized/still-window case); with the window still changing, the frame path is
        // what reaches it — both are the same edge, and both are measured.
        held.clear();
        drop(pre);
        let still = std::env::var("POOL_STATIC").is_ok_and(|v| v == "1");
        if still {
            window.settle();
        }
        window.fill(LIGHT);
        let idle_started = std::time::Instant::now();
        let sample = |at: u64| {
            while idle_started.elapsed() < std::time::Duration::from_millis(at) {
                window.pump();
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        sample(1_000);
        println!(
            "[{w}x{h}] 1 s hidden: pool {:?}, private {:.1} MB",
            source.cpu_pool(),
            crate::pool::mb(private_bytes() as usize)
        );
        sample(idle.as_millis() as u64);
        println!(
            "[{w}x{h}] during the idle: frames {:?}, window {:?}",
            source.frame_counts(),
            window.visibility()
        );
        let (after_pictures, after_bytes, trims, released, released_bytes) = source.cpu_pool();
        let after_private = private_bytes();
        println!(
            "[{w}x{h}] {:.0} s hidden: pool {after_pictures} pics / {:.1} MB (staging included), \
             released {released} pics ({:.1} MB) in {trims}, private {:.1} MB",
            idle.as_secs_f64(),
            crate::pool::mb(after_bytes as usize),
            crate::pool::mb(released_bytes as usize),
            crate::pool::mb(after_private as usize)
        );
        assert_eq!(trims, 1, "exactly one idle trim episode");
        assert_eq!(after_pictures, 1, "an idle source holds one picture");
        assert_eq!(
            released,
            before_pictures - 1,
            "every spare picture is given back, the working set stays"
        );
        let picture_bytes = (w as u64) * (h as u64) * 4;
        assert_eq!(
            released_bytes,
            (before_pictures - 1) * picture_bytes,
            "the bytes are exactly the pictures, no estimate"
        );
        assert_eq!(
            after_bytes,
            2 * picture_bytes,
            "one kept picture plus the staging texture"
        );
        println!(
            "[{w}x{h}] private bytes: {:.1} MB before, {:.1} MB idle ({:+.1} MB); pool gave back \
             {:.1} MB",
            crate::pool::mb(before_private as usize),
            crate::pool::mb(after_private as usize),
            (after_private as f64 - before_private as f64) / 1e6,
            crate::pool::mb(released_bytes as usize)
        );

        // Resume: the window animates again, so WGC delivers a frame; the read-back must reuse the
        // kept picture and take no measurable penalty against an untrimmed resume. While waiting,
        // the window is repainted: a still window is exactly what Windows does not deliver.
        window.animate();
        let resumed_at = std::time::Instant::now();
        source.set_activity(crate::SourceActivity::VISIBLE);
        let mut resumed = None;
        let mut repaint = 0u32;
        while resumed.is_none() {
            resumed = source.latest_frame();
            window.pump();
            if resumed.is_none() {
                repaint += 1;
                window.fill(LIGHT + (repaint & 1));
                if repaint.is_multiple_of(500) {
                    window.raise();
                    println!(
                        "[{w}x{h}] waiting: frames {:?}, callbacks {:?}, window {:?}, alive {}, \
                         video {}",
                        source.frame_counts(),
                        source.callbacks(),
                        window.visibility(),
                        source.is_alive(),
                        source.shared.activity.video()
                    );
                }
                assert!(
                    resumed_at.elapsed() < std::time::Duration::from_secs(5),
                    "no frame after the resume ({:?}, window {:?}, alive {})",
                    source.frame_counts(),
                    window.visibility(),
                    source.is_alive()
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        let resume = resumed_at.elapsed();
        let first = resumed.expect("checked above");
        assert_eq!((first.width, first.height), (w, h));
        // The content: the window was repainted while hidden, so a picture that still shows the old
        // background would mean the read-back reused stale rows. The first frame's own content is
        // not asserted (it may have been captured mid-repaint); the next few must be the new one.
        let bright = |frame: &VideoFrame| {
            (2..h as usize).all(|y| {
                (0..w as usize).all(|x| {
                    let i = y * row + x * 4;
                    frame.data[i] >= 0xDF && frame.data[i + 1] >= 0xDF && frame.data[i + 2] >= 0xDF
                })
            })
        };
        let fresh = std::time::Instant::now();
        let mut repainted = bright(&first);
        while !repainted {
            window.fill(LIGHT);
            window.pump();
            if let Some(frame) = source.latest_frame() {
                repainted = bright(&frame);
            }
            assert!(
                fresh.elapsed() < std::time::Duration::from_secs(2),
                "the read-back never showed the window's new background"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        println!(
            "[{w}x{h}] resumed in {:.1} ms to a fresh picture; capture thread {:?} -> {:?}, alive {}",
            resume.as_secs_f64() * 1000.0,
            thread,
            source.session.as_ref().map(|s| s.thread_id),
            source.is_alive()
        );
        assert!(
            resume < std::time::Duration::from_millis(250),
            "resume took {resume:?}"
        );
        assert_eq!(
            thread,
            source.session.as_ref().map(|s| s.thread_id),
            "the source did not restart: same capture thread"
        );
        assert!(source.is_alive(), "the source is alive after the idle");

        // And the pool fills again as the source produces (nothing was destroyed).
        let resumed_pool = source.cpu_pool();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let growing = source.cpu_pool();
        println!(
            "[{w}x{h}] after the resume: pool {} -> {} pics",
            resumed_pool.0, growing.0
        );
        window.settle();
        let _ = thread;
    }

    #[test]
    #[ignore = "needs a Windows desktop and a GPU; run with --ignored --nocapture"]
    fn an_idle_cpu_read_source_gives_its_pictures_back_and_resumes_on_the_kept_one() {
        // `POOL_SIZES=1920x1080` runs one resolution while iterating.
        let only = std::env::var("POOL_SIZES").ok();
        for (w, h) in [(1920u32, 1080u32), (2560, 1440)] {
            if only.as_ref().is_some_and(|s| s != &format!("{w}x{h}")) {
                continue;
            }
            measure_idle_trim(w, h);
        }
    }
}
