//! Windows Graphics Capture (Windows 10 1903+), the same API OBS uses for
//! its "Windows 10 (1903 and up)" capture method.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use ferrous_core::VideoFrame;
use parking_lot::Mutex;
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

use crate::gpu_ring::Ring;
use crate::{MonitorInfo, Source, WindowInfo};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// The two adapters involved in GPU-resident capture. Read-only: logged on capture start and
/// available to the diagnostics report once `ferrous-capture` re-exports it (this module is
/// private today).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptureAdapterInfo {
    /// The adapter WGC's D3D11 device (and so its frames) runs on.
    pub capture_luid: Option<i64>,
    /// The renderer's adapter, when the app supplies it via
    /// [`set_compositor_adapter_luid`].
    pub compositor_luid: Option<i64>,
}

impl CaptureAdapterInfo {
    /// `Some(true)` when both LUIDs are known and differ: a shared texture from the capture
    /// adapter cannot be opened on the compositor's, so that source falls back to CPU frames.
    /// `None` while either LUID is unknown.
    pub fn cross_adapter(self) -> Option<bool> {
        Some(self.capture_luid? != self.compositor_luid?)
    }
}

static CAPTURE_ADAPTER: Mutex<CaptureAdapterInfo> = Mutex::new(CaptureAdapterInfo {
    capture_luid: None,
    compositor_luid: None,
});

/// Supplies the compositor's adapter LUID so a capture on a different GPU can say why its shared
/// frames will be refused instead of just falling back. (The app has no route to this module yet;
/// see the note on [`capture_adapter_info`].)
#[allow(dead_code)] // no caller until `ferrous-capture` re-exports this module
pub fn set_compositor_adapter_luid(luid: Option<i64>) {
    let mut info = CAPTURE_ADAPTER.lock();
    if info.compositor_luid == luid {
        return;
    }
    info.compositor_luid = luid;
    report_adapters(&info);
}

/// The LUIDs known to GPU capture, for the diagnostics report.
#[allow(dead_code)] // no caller until `ferrous-capture` re-exports this module
pub fn capture_adapter_info() -> CaptureAdapterInfo {
    *CAPTURE_ADAPTER.lock()
}

/// Notes the adapter a source's frames come from, logging once per distinct LUID and saying
/// whether it matches the compositor's. Never changes whether GPU capture is used.
fn observe_capture_adapter(luid: i64) {
    let mut info = CAPTURE_ADAPTER.lock();
    if info.capture_luid == Some(luid) {
        return;
    }
    info.capture_luid = Some(luid);
    report_adapters(&info);
}

fn report_adapters(info: &CaptureAdapterInfo) {
    let Some(capture) = info.capture_luid else {
        return;
    };
    match info.cross_adapter() {
        Some(true) => log::warn!(
            "GPU capture: capture adapter LUID {capture:#x} is not the compositor's {:#x}; shared \
             textures cannot cross adapters, so this source's GPU frames will be refused and it \
             will use CPU frames",
            info.compositor_luid.unwrap_or(0)
        ),
        Some(false) => {
            log::info!("GPU capture: capture and compositor share adapter LUID {capture:#x}")
        }
        None => log::info!(
            "GPU capture: capture adapter LUID {capture:#x} (compositor adapter not supplied)"
        ),
    }
}

/// Packs a LUID the way the renderer and shared frames do: high part in the top 32 bits.
fn luid_value(luid: windows::Win32::Foundation::LUID) -> i64 {
    (i64::from(luid.HighPart) << 32) | i64::from(luid.LowPart)
}

/// The adapter a capture D3D11 device runs on; `None` if DXGI will not say.
fn adapter_luid(device: &ID3D11Device) -> Option<i64> {
    use windows::core::Interface as _;
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    let dxgi: IDXGIDevice = device.cast().ok()?;
    // SAFETY: plain COM calls on live objects.
    unsafe {
        dxgi.GetAdapter()
            .ok()?
            .GetDesc()
            .ok()
            .map(|desc| luid_value(desc.AdapterLuid))
    }
}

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

#[derive(Clone)]
struct Shared {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    /// The newest frame as a shared GPU texture (GPU-resident mode only).
    latest_gpu: Arc<Mutex<Option<VideoFrame>>>,
    alive: Arc<AtomicBool>,
    /// GPU-resident mode was asked for and has not failed.
    gpu: Arc<AtomicBool>,
    /// When the CPU frame was last asked for, in ms since `epoch`. In GPU mode the CPU copy only runs
    /// while someone wants it (a filter or consumer the GPU path can't serve); window and game
    /// capture also use it to idle the CPU copy while nobody polls them.
    cpu_wanted: Arc<AtomicU64>,
    epoch: std::time::Instant,
    /// Set when the display is in HDR: capture scRGB and tone-map it, with this SDR white (nits).
    hdr_white: Option<f32>,
    /// The shortest gap between processed frames (canvas/source cap). Enforced in `on_frame_arrived`
    /// (see [`accept_frame`]) rather than through the capture API's minimum update interval, which
    /// can only quantise it to display refreshes.
    frame_gap: std::time::Duration,
    /// Window and game capture only: nobody polls a hidden source kept alive by `keep_running`, so
    /// the CPU readback may idle. Display capture always makes CPU frames (its ordinary path).
    idle_cpu: bool,
}

/// The shortest time between GPU ring rebuilds while the capture keeps changing size. A live window
/// resize reports a new size every frame, and each ring keeps four shared textures alive for as long
/// as the compositor holds its slots, so rebuilding per frame is not affordable.
const RESIZE_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether a frame at a new size should rebuild the ring now. `previous` is the size of the last
/// frame (a size that repeats has settled, so it is taken at once) and `since_rebuild` how long ago
/// the last ring was built (a churn of changing sizes rebuilds at most every [`RESIZE_SETTLE`]).
fn resize_confirmed(
    previous: Option<(u32, u32)>,
    size: (u32, u32),
    since_rebuild: std::time::Duration,
) -> bool {
    previous == Some(size) || since_rebuild >= RESIZE_SETTLE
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
}

struct Handler {
    shared: Shared,
    pool: ferrous_core::FramePool,
    ring: Option<Ring>,
    /// HDR displays only: scRGB -> SDR on the GPU.
    tonemap: Option<crate::hdr::ToneMapper>,
    /// When the next frame is due (for the frame-rate cap; see [`accept_frame`]).
    next_frame: Option<std::time::Instant>,
    /// The size of the last frame handled, and when the ring was last built (see
    /// [`resize_confirmed`]); together they keep a live resize from building a ring per frame.
    resize_prev: Option<(u32, u32)>,
    ring_built: Option<std::time::Instant>,
}

impl Handler {
    /// Copies the captured texture into the shared ring (GPU to GPU) and publishes it.
    fn publish_gpu(
        &mut self,
        frame: &Frame,
        tex: Option<&ID3D11Texture2D>,
    ) -> Result<(), BoxError> {
        let size = (frame.width(), frame.height());
        // Read-only: say which GPU the capture is on (and whether that is the compositor's) once
        // per source, so a cross-adapter fallback is not silent.
        if self.ring.is_none() {
            if let Some(luid) = adapter_luid(frame.device()) {
                observe_capture_adapter(luid);
            }
        }
        if self.ring.as_ref().is_none_or(|r| r.size() != size) {
            if self.ring.is_some() {
                let now = std::time::Instant::now();
                let since = self
                    .ring_built
                    .map_or(std::time::Duration::MAX, |t| now.duration_since(t));
                let confirmed = resize_confirmed(self.resize_prev, size, since);
                self.resize_prev = Some(size);
                if !confirmed {
                    return Ok(()); // keep the old ring (and its last frame) until the size settles
                }
                self.ring_built = Some(now);
            } else {
                self.ring_built = Some(std::time::Instant::now());
            }
            self.ring = Some(Ring::new(
                frame.device(),
                frame.device_context(),
                size.0,
                size.1,
            )?);
        }
        self.resize_prev = Some(size);
        let ring = self.ring.as_mut().expect("ring just made");
        if let Some(f) = ring.publish(
            frame.device_context(),
            tex.unwrap_or(frame.as_raw_texture()),
        )? {
            if self.shared.latest_gpu.lock().is_none() {
                log::info!(
                    "GPU capture: sharing captured frames on the GPU ({}x{})",
                    size.0,
                    size.1
                );
            }
            *self.shared.latest_gpu.lock() = Some(f);
        }
        Ok(())
    }
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Shared;
    type Error = BoxError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            shared: ctx.flags,
            pool: ferrous_core::FramePool::default(),
            ring: None,
            tonemap: None,
            next_frame: None,
            resize_prev: None,
            ring_built: None,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        // Windows delivers a frame per display refresh, so every frame is seen here and the cap is
        // enforced on this fixed schedule (see `accept_frame`).
        if !self.shared.frame_gap.is_zero() {
            match accept_frame(
                std::time::Instant::now(),
                self.next_frame,
                self.shared.frame_gap,
            ) {
                Some(next) => self.next_frame = Some(next),
                None => return Ok(()),
            }
        }
        // On an HDR display the capture is scRGB: tone-map it to an ordinary BGRA picture first.
        let mapped = match self.shared.hdr_white {
            Some(white) => {
                if self.tonemap.is_none() {
                    self.tonemap = Some(crate::hdr::ToneMapper::new(frame.device(), white)?);
                }
                let (w, h) = (frame.width(), frame.height());
                let tm = self.tonemap.as_mut().expect("made above");
                Some(tm.run(
                    frame.device(),
                    frame.device_context(),
                    frame.as_raw_texture(),
                    w,
                    h,
                )?)
            }
            None => None,
        };
        if self.shared.gpu_on() {
            if let Err(e) = self.publish_gpu(frame, mapped.as_ref()) {
                // Whatever went wrong, the ordinary CPU path still works: use it from now on.
                log::warn!("GPU capture failed, using the CPU path: {e}");
                self.shared.gpu.store(false, Ordering::Relaxed);
                *self.shared.latest_gpu.lock() = None;
                self.ring = None;
            }
        }
        if !self.shared.cpu_needed() {
            return Ok(());
        }
        if mapped.is_some() {
            let (w, h) = (frame.width(), frame.height());
            let row = w as usize * 4;
            // SAFETY: every byte of the buffer is written by the tone mapper's readback below:
            // `read` calls back once per row of this same height, and each call copies that row's
            // whole `row` bytes into it, so nothing is read before it has been overwritten.
            let mut pixels = unsafe { self.pool.take_uninit(row * h as usize) };
            let tm = self.tonemap.as_mut().expect("made with `mapped`");
            tm.read(frame.device(), frame.device_context(), |y, src| {
                pixels[y * row..(y + 1) * row].copy_from_slice(src)
            })?;
            let f = VideoFrame::new(w, h, pixels);
            self.pool.track(&f);
            *self.shared.latest.lock() = Some(f);
            return Ok(());
        }
        let mut buffer = frame.buffer()?;
        let (w, h) = (buffer.width(), buffer.height());
        let (row, pitch) = (w as usize * 4, buffer.row_pitch() as usize);
        // One copy, row by row from the mapped texture (dropping any row
        // padding) into a recycled buffer: no scratch copy, no fresh 8 MB
        // allocation per frame.
        // SAFETY: every byte of the buffer is written by the row copy below: its length is exactly
        // `row * h`, so the chunks cover it with no remainder, and each chunk is overwritten whole.
        let mut pixels = unsafe { self.pool.take_uninit(row * h as usize) };
        let raw = buffer.as_raw_buffer();
        for (y, dst) in pixels.chunks_exact_mut(row).enumerate() {
            dst.copy_from_slice(&raw[y * pitch..y * pitch + row]);
        }
        let f = VideoFrame::new(w, h, pixels);
        self.pool.track(&f);
        *self.shared.latest.lock() = Some(f);
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.shared.alive.store(false, Ordering::Relaxed);
        Ok(())
    }
}

pub struct WgcSource {
    shared: Shared,
    control: Option<CaptureControl<Handler, BoxError>>,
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
fn accept_frame(
    now: std::time::Instant,
    next: Option<std::time::Instant>,
    gap: std::time::Duration,
) -> Option<std::time::Instant> {
    if gap.is_zero() {
        return Some(now); // uncapped
    }
    let Some(mut next) = next else {
        return Some(now + gap);
    };
    if now + SCHEDULE_SLACK < next {
        return None;
    }
    // A frame more than a gap late means the capture stalled (a minimized window): re-base instead
    // of accepting a burst of catch-up frames. Otherwise skip only the slots that have passed.
    if now.saturating_duration_since(next) > gap {
        return Some(now + gap);
    }
    next += gap;
    while next <= now {
        next += gap;
    }
    Some(next)
}

fn cursor(on: bool) -> CursorCaptureSettings {
    if !GraphicsCaptureApi::is_cursor_settings_supported().unwrap_or(false) {
        return CursorCaptureSettings::Default;
    }
    if on {
        CursorCaptureSettings::WithCursor
    } else {
        CursorCaptureSettings::WithoutCursor
    }
}

impl WgcSource {
    fn start<T>(
        item: T,
        capture_cursor: bool,
        canvas_fps: u32,
        max_fps: u32,
        idle_cpu: bool,
    ) -> anyhow::Result<Self>
    where
        T: TryInto<windows_capture::settings::GraphicsCaptureItemType> + Send + 'static,
    {
        let shared = Shared {
            latest: Arc::new(Mutex::new(None)),
            latest_gpu: Arc::new(Mutex::new(None)),
            alive: Arc::new(AtomicBool::new(true)),
            // "Not failed": whether GPU capture is wanted at all is `crate::gpu_capture()`, read live.
            gpu: Arc::new(AtomicBool::new(true)),
            cpu_wanted: Arc::new(AtomicU64::new(0)),
            epoch: std::time::Instant::now(),
            hdr_white: crate::hdr::hdr_display(),
            frame_gap: frame_gap(canvas_fps, max_fps),
            idle_cpu,
        };
        let color = if shared.hdr_white.is_some() {
            ColorFormat::Rgba16F
        } else {
            ColorFormat::Bgra8
        };
        let settings = Settings::new(
            item,
            cursor(capture_cursor),
            // Hide the yellow capture border where Windows allows it (Win 11).
            if GraphicsCaptureApi::is_border_settings_supported().unwrap_or(false) {
                DrawBorderSettings::WithoutBorder
            } else {
                DrawBorderSettings::Default
            },
            SecondaryWindowSettings::Default,
            // Every display frame is delivered; the cap is enforced in `on_frame_arrived` (a
            // `MinimumUpdateIntervalSettings::Custom` here quantises the rate the same way a
            // `last + gap` check does, so it can't give a steady 60 on a 75/90/144 Hz display).
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            color,
            shared.clone(),
        );
        let control = Handler::start_free_threaded(settings)
            .map_err(|e| anyhow::anyhow!("failed to start capture: {e}"))?;
        Ok(Self {
            shared,
            control: Some(control),
        })
    }

    /// `index` is zero-based, in enumeration order.
    pub fn monitor(
        index: usize,
        capture_cursor: bool,
        canvas_fps: u32,
        max_fps: u32,
    ) -> anyhow::Result<Self> {
        let monitors = Monitor::enumerate().map_err(|e| anyhow::anyhow!("{e}"))?;
        let monitor = monitors
            .get(index)
            .copied()
            .or_else(|| Monitor::primary().ok())
            .ok_or_else(|| anyhow::anyhow!("no monitor found"))?;
        // A display keeps making CPU frames when unpolled (unchanged behaviour).
        Self::start(monitor, capture_cursor, canvas_fps, max_fps, false)
    }

    pub fn window(
        title_contains: &str,
        capture_cursor: bool,
        canvas_fps: u32,
        max_fps: u32,
    ) -> anyhow::Result<Self> {
        if title_contains.trim().is_empty() {
            anyhow::bail!("no window selected");
        }
        let window = Window::from_contains_name(title_contains)
            .map_err(|_| anyhow::anyhow!("window \"{title_contains}\" not found"))?;
        Self::start(window, capture_cursor, canvas_fps, max_fps, true)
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

    fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
            && self.control.as_ref().is_some_and(|c| !c.is_finished())
    }
}

impl Drop for WgcSource {
    fn drop(&mut self) {
        if let Some(control) = self.control.take() {
            if let Err(e) = control.stop() {
                log::warn!("capture stop: {e}");
            }
        }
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
    inner: Option<(WgcSource, u32, String)>,
    last_check: std::time::Instant,
    last_report: Option<std::time::Instant>,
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
    Started(anyhow::Result<WgcSource>, u32, String),
}

impl GameSource {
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
            last_check: std::time::Instant::now() - std::time::Duration::from_secs(10),
            last_report: None,
            last_poll: None,
            search: None,
            audio_sink,
            audio: None,
            audio_retry: None,
        }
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
            self.inner = None;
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
        let current = self
            .inner
            .as_ref()
            .map(|(_, pid, title)| (*pid, title.clone()));
        let (tx, rx) = crossbeam_channel::bounded(1);
        let spawned = std::thread::Builder::new()
            .name("game search".into())
            .spawn(move || {
                let found = match find_game(&program) {
                    None => Found::Nothing(report.then(describe_big_windows)),
                    Some(w) => {
                        let ident = (w.process_id().unwrap_or(0), w.title().unwrap_or_default());
                        if current.is_some_and(|c| c == ident) {
                            Found::Same
                        } else {
                            log::info!(
                                "game capture: capturing {} \"{}\"",
                                process_name_of(&w).unwrap_or_default(),
                                ident
                                    .1
                                    .chars()
                                    .filter(|c| !c.is_control()
                                        && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
                                    .collect::<String>()
                            );
                            Found::Started(
                                WgcSource::start(w, cursor, fps, max_fps, true),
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
            Found::Started(Ok(s), pid, title) => {
                self.inner = Some((s, pid, title));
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
        self.poll();
        self.inner.as_mut().and_then(|(s, ..)| s.latest_frame())
    }

    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        self.poll();
        self.inner.as_mut().and_then(|(s, ..)| s.latest_gpu_frame())
    }

    fn is_alive(&self) -> bool {
        true // it waits for a game to appear instead of failing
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
                self.inner = None;
                // A search for the old settings is forgotten (its capture, if any, is dropped).
                self.search = None;
                self.last_check = std::time::Instant::now() - std::time::Duration::from_secs(10);
            }
            return true;
        }
        false
    }
}

pub fn list_monitors() -> Vec<MonitorInfo> {
    Monitor::enumerate()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(index, m)| MonitorInfo {
            index,
            name: m.name().unwrap_or_else(|_| {
                m.device_name()
                    .unwrap_or_else(|_| format!("Display {}", index + 1))
            }),
            width: m.width().unwrap_or(0),
            height: m.height().unwrap_or(0),
        })
        .collect()
}

pub fn list_windows() -> Vec<WindowInfo> {
    Window::enumerate()
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.is_valid())
        .filter_map(|w| {
            let title = w.title().ok()?;
            if title.trim().is_empty() {
                return None;
            }
            Some(WindowInfo {
                title,
                process: process_name_of(&w).unwrap_or_default(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Frames accepted by the cap in a one-second window of arrivals on a `refresh_hz` display.
    fn accepted_per_second(refresh_hz: u32, canvas_fps: u32, max_fps: u32) -> usize {
        let gap = frame_gap(canvas_fps, max_fps);
        let start = std::time::Instant::now();
        let period = std::time::Duration::from_secs_f64(1.0 / f64::from(refresh_hz));
        let (mut next, mut accepted, mut i) = (None, 0, 0u32);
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

    #[test]
    fn a_60_fps_cap_holds_at_any_refresh_rate() {
        for hz in [60, 75, 90, 144, 165] {
            let n = accepted_per_second(hz, 60, 0);
            assert!(
                (59..=61).contains(&n),
                "{hz} Hz display, 60 fps target: accepted {n} frames in a second, expected 60 ± 1"
            );
        }
    }

    #[test]
    fn a_sources_own_max_fps_still_wins() {
        for hz in [60, 144, 165] {
            let n = accepted_per_second(hz, 60, 30);
            assert!(
                (29..=31).contains(&n),
                "{hz} Hz display, 30 fps source limit: accepted {n} frames, expected 30 ± 1"
            );
        }
        // No canvas rate: the source limit alone applies.
        assert!((29..=31).contains(&accepted_per_second(144, 0, 30)));
    }

    #[test]
    fn frames_inside_the_gap_are_dropped() {
        let gap = frame_gap(60, 0);
        let t0 = std::time::Instant::now();
        let next = accept_frame(t0, None, gap).expect("the first frame is taken");
        assert!(accept_frame(t0 + gap / 2, Some(next), gap).is_none());
        assert!(accept_frame(t0 + gap, Some(next), gap).is_some());
    }

    #[test]
    fn a_stalled_capture_re_bases_instead_of_bursting() {
        let gap = frame_gap(60, 0);
        let t0 = std::time::Instant::now();
        let next = accept_frame(t0, None, gap).expect("the first frame is taken");
        // The window was minimized for ten seconds: the first frame back is taken and the schedule
        // starts over from it (no burst of catch-up frames).
        let resumed = t0 + std::time::Duration::from_secs(10);
        let next = accept_frame(resumed, Some(next), gap).expect("the frame back is taken");
        assert!(next > resumed);
        assert!(next - resumed <= gap);
    }

    #[test]
    fn a_new_size_rebuilds_the_ring_once_it_settles() {
        let ms = std::time::Duration::from_millis;
        // The first size change after a quiet period is taken at once (no reason to drop a frame).
        assert!(resize_confirmed(None, (800, 600), std::time::Duration::MAX));
        assert!(resize_confirmed(
            Some((640, 480)),
            (800, 600),
            RESIZE_SETTLE
        ));
        // While a live resize keeps changing the size, one frame of a new size is held back...
        assert!(!resize_confirmed(None, (800, 600), ms(16)));
        assert!(!resize_confirmed(Some((1024, 768)), (800, 600), ms(16)));
        // ...but a size that repeats on the next frame (the resize stopped) is taken at once...
        assert!(resize_confirmed(Some((800, 600)), (800, 600), ms(16)));
        // ...and so is a churn that has lasted RESIZE_SETTLE, so the picture can never freeze.
        assert!(resize_confirmed(
            Some((801, 600)),
            (800, 600),
            RESIZE_SETTLE
        ));
    }

    #[test]
    fn a_captured_game_in_front_is_only_rechecked_slowly() {
        assert_eq!(search_interval(false), SEARCH_IDLE);
        assert_eq!(search_interval(true), SEARCH_IN_FRONT);
        assert!(search_interval(true) >= std::time::Duration::from_secs(5));
        assert!(search_interval(false) < search_interval(true));
    }

    #[test]
    fn cross_adapter_needs_both_luids() {
        let capture_only = CaptureAdapterInfo {
            capture_luid: Some(0x10),
            compositor_luid: None,
        };
        assert_eq!(capture_only.cross_adapter(), None);
        assert_eq!(
            CaptureAdapterInfo {
                capture_luid: Some(0x10),
                compositor_luid: Some(0x10),
            }
            .cross_adapter(),
            Some(false)
        );
        assert_eq!(
            CaptureAdapterInfo {
                capture_luid: Some(0x10),
                compositor_luid: Some(0x20),
            }
            .cross_adapter(),
            Some(true)
        );
    }
}
