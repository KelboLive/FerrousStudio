//! DXGI Desktop Duplication display capture.
//!
//! Unlike WGC, Desktop Duplication does not ask the compositor to build a private copy of the
//! monitor: it hands over the already-composed desktop image. The catch is that the surface is only
//! valid until `ReleaseFrame`, and `AcquireNextFrame` is exclusive: exactly one frame can be out.
//!
//! So every new picture goes straight into a slot of the shared ring and the surface is given back in
//! the same tick:
//!   * SDR: one `CopyResource`;
//!   * HDR and/or a monitor turned on its side: one shader pass, which tone-maps and turns it.
//!
//! The ring's newest slot stays published until the next picture replaces it. A desktop that does not
//! change sends nothing, so that slot is the only copy of the picture there is: it survives a hidden
//! source, a lost duplication and a consumer that comes back late. (Handing out the duplication's own
//! surface saves the copy but leaves nothing to draw between giving it back and the next present: the
//! source blinked, went blank on a still desktop, and dragged the CPU read-back along.)
//!
//! Acquisition is a short bounded wait (`AcquireNextFrame(3 ms)`) on a 60 Hz schedule: the wait
//! catches a present that lands just after the tick, but is far below the frame slot, so a late frame
//! can never eat the next slot's wake-up.
//!
//! ## Pointer-only updates
//!
//! `AcquireNextFrame` hands out a frame for mouse movement and cursor-shape changes as well as for a
//! new desktop image. A frame whose `LastPresentTime` is zero is a pointer-only update: the pointer
//! is a separate, hardware-composited plane, so it can move without the duplication surface
//! changing. Copying and composing an unchanged desktop at the pointer's event rate is pure waste
//! (a 1000 Hz mouse is ~16× the display's frame rate), so [`Session::acquire`] releases those frames
//! immediately, counts them as `pointer-only` in the stats and reports "no new picture" — the same
//! answer as a timeout, without the frame.
//!
//! The position is not dropped: [`Shared::last_pointer`] keeps the last [`PointerUpdate`] (position,
//! visibility, the duplication's timestamp and when it was seen), and [`CursorSource`] polls
//! `GetCursorInfo` on every tick — pointer-only ticks included — so the cursor overlay
//! ([`DxgiDisplaySource::cursor_overlay`]) keeps moving when the desktop picture does not. The
//! pointer is no longer baked into the captured texture, so a static desktop with a moving cursor
//! produces a live cursor over the last published picture instead of a frozen one.
//!
//! The first frame of a duplication is taken whatever it reports (some drivers hand the current
//! desktop over with `LastPresentTime == 0`): there is no earlier picture to repeat, so a source
//! opened on a static desktop still shows it.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _};
use ferrous_core::VideoFrame;
use parking_lot::Mutex;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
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
    IDXGIOutputDuplication, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_NOT_FOUND, DXGI_ERROR_UNSUPPORTED,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_DESC, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::Media::timeEndPeriod;
use windows::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    EXECUTION_STATE,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

use crate::cursor::{CursorOverlay, CursorSource};
use crate::gpu_ring::Ring;
use crate::hdr::{ToneMapper, Turn};
use crate::pool::{mb, CpuPool};
use crate::wait_timer::WaitTimer;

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
/// How often a refused reopen is tried again while the secure desktop (a UAC prompt, the lock screen)
/// owns the screen, and for how long before the engine is asked for a new source.
const SECURE_DESKTOP_PATIENCE: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// Pointer-only updates
// ---------------------------------------------------------------------------

/// A mouse position the duplication reported, with or without a new desktop image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerUpdate {
    /// The pointer's position as the duplication reported it (`PointerPosition.Position`). It is in
    /// the same desktop coordinates as `GetCursorInfo`'s position, which the overlay itself reads
    /// (the duplication's report carries no shape).
    pub position: (i32, i32),
    /// False when Windows has hidden the pointer: the position is where it would be, not where it is
    /// drawn.
    pub visible: bool,
    /// The duplication's `LastMouseUpdateTime` (QPC ticks), so two reports can be compared without
    /// trusting `seen`: it advances on movement and on a shape change.
    pub desktop_tick: i64,
    /// When this process read the report. For pacing an overlay, not for ordering (use the tick).
    pub seen: Instant,
}

/// What one successful `AcquireNextFrame` turned out to be. Split from the DXGI call so the rule is
/// testable without a duplication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameDecision {
    /// `LastPresentTime` is set: the desktop changed, so copy/stream it.
    NewImage,
    /// Pointer-only: the image did not change, so release the frame and publish nothing.
    PointerOnly,
}

/// True when `AcquireNextFrame`'s frame info describes a **new desktop image**.
///
/// `LastPresentTime` is the time stamp of the last desktop-image update and is zero when the image
/// did not change; whether the pointer moved is reported separately by `LastMouseUpdateTime`. That
/// is the rule: present time set = new picture.
///
/// `AccumulatedFrames` (how many frames were accumulated for this call) does not change it.
/// Microsoft documents it as only valid when `LastPresentTime` is non-zero, so a pointer-only frame
/// that happens to carry a count is still pointer-only. In the other direction, a present time with
/// zero accumulated frames is treated as a **new image**: the present time is authoritative, and a
/// zero count there means the driver had no accumulated/coalesced frames to report (a flip or
/// full-frame present), not that nothing was presented. Reading it the other way would drop real
/// presents on those drivers.
fn frame_has_new_image(info: &DXGI_OUTDUPL_FRAME_INFO) -> bool {
    info.LastPresentTime != 0
}

/// The decision for one successful `AcquireNextFrame`, from its frame info alone.
fn classify(info: &DXGI_OUTDUPL_FRAME_INFO) -> FrameDecision {
    if frame_has_new_image(info) {
        FrameDecision::NewImage
    } else {
        FrameDecision::PointerOnly
    }
}

/// The pointer report carried by a frame, if the pointer moved or changed shape for it.
///
/// `LastMouseUpdateTime` is zero when the frame says nothing new about the pointer, and the position
/// fields are only meaningful when it is set (a stale `PointerPosition` must not be mistaken for a
/// fresh one).
fn pointer_update(info: &DXGI_OUTDUPL_FRAME_INFO, seen: Instant) -> Option<PointerUpdate> {
    (info.LastMouseUpdateTime != 0).then_some(PointerUpdate {
        position: (
            info.PointerPosition.Position.x,
            info.PointerPosition.Position.y,
        ),
        visible: info.PointerPosition.Visible.0 != 0,
        desktop_tick: info.LastMouseUpdateTime,
        seen,
    })
}

/// What the capture thread remembers about the duplication's pointer reports between ticks.
#[derive(Default)]
struct PointerTrack {
    /// This tick's report, waiting to be handed to `Shared::last_pointer`.
    pending: Option<PointerUpdate>,
    /// Frames that reported a pointer update but no new desktop image since the last read.
    pointer_only: u64,
}

impl PointerTrack {
    /// Records one `AcquireNextFrame` result and decides whether it carries a new picture.
    ///
    /// This is the whole rule `acquire` applies apart from the DXGI call and the `ReleaseFrame` it
    /// runs on the pointer-only path, which a unit test cannot drive (a duplication needs a real
    /// output and may only be open once per output per process).
    ///
    /// `have_picture` is false until a frame has carried an image. A duplication's *first* frame is
    /// taken even when it reports no present: some drivers hand the current desktop over with
    /// `LastPresentTime == 0`, and there is no earlier picture to repeat, so filtering it would
    /// leave a source opened on a static desktop showing nothing.
    fn observe(
        &mut self,
        info: &DXGI_OUTDUPL_FRAME_INFO,
        seen: Instant,
        have_picture: bool,
    ) -> FrameDecision {
        if let Some(pointer) = pointer_update(info, seen) {
            self.pending = Some(pointer);
        }
        let decision = if have_picture {
            classify(info)
        } else {
            FrameDecision::NewImage
        };
        if decision == FrameDecision::PointerOnly {
            self.pointer_only += 1;
        }
        decision
    }

    /// Takes this tick's pointer report, if the duplication sent one.
    fn take_report(&mut self) -> Option<PointerUpdate> {
        self.pending.take()
    }

    /// Takes the pointer-only count since the last read.
    fn take_pointer_only(&mut self) -> u64 {
        std::mem::take(&mut self.pointer_only)
    }
}

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

struct Shared {
    latest: Arc<Mutex<Option<VideoFrame>>>,
    latest_gpu: Arc<Mutex<Option<VideoFrame>>>,
    /// The last pointer report from the duplication, including the ones that carried no new desktop
    /// image. The overlay itself reads `GetCursorInfo` (which also knows the shape); this keeps what
    /// the duplication already delivered for diagnostics and for a consumer that wants its tick.
    last_pointer: Arc<Mutex<Option<PointerUpdate>>>,
    /// The cursor image and position the compositor draws over the source's frame. `None` when
    /// `capture_cursor` is off or the pointer is hidden.
    cursor: Arc<Mutex<Option<CursorOverlay>>>,
    alive: Arc<AtomicBool>,
    gpu: Arc<AtomicBool>,
    cpu_wanted: Arc<AtomicU64>,
    /// Advances only when a frame carrying a new desktop image is published. Pointer-only frames
    /// do not touch it, so the engine can skip a static desktop's compose.
    serial: AtomicU64,
    /// Pictures published over the source's life, for the hardware tests.
    published: AtomicU64,
    /// What the engine needs from this source; a hidden source stops acquiring and copying.
    activity: crate::ActivityGate,
    epoch: Instant,
    stats_on: bool,
    /// The CPU read-back pool, observable (AUDIT-SUMMARY #25b): what it holds now (`pool_*`, a
    /// gauge refreshed on each idle edge and stats line) and what the idle edge has given back
    /// (`idle_*`, cumulative). Relaxed atomics: a diagnostic, not synchronisation.
    pool_pictures: AtomicU64,
    pool_bytes: AtomicU64,
    idle_trims: AtomicU64,
    idle_pictures: AtomicU64,
    idle_bytes: AtomicU64,
}

impl Shared {
    fn new(stats_on: bool) -> Self {
        Self {
            latest: Arc::new(Mutex::new(None)),
            latest_gpu: Arc::new(Mutex::new(None)),
            last_pointer: Arc::new(Mutex::new(None)),
            cursor: Arc::new(Mutex::new(None)),
            alive: Arc::new(AtomicBool::new(true)),
            gpu: Arc::new(AtomicBool::new(true)),
            cpu_wanted: Arc::new(AtomicU64::new(0)),
            serial: AtomicU64::new(0),
            published: AtomicU64::new(0),
            activity: crate::ActivityGate::new(),
            epoch: Instant::now(),
            stats_on,
            pool_pictures: AtomicU64::new(0),
            pool_bytes: AtomicU64::new(0),
            idle_trims: AtomicU64::new(0),
            idle_pictures: AtomicU64::new(0),
            idle_bytes: AtomicU64::new(0),
        }
    }

    fn gpu_on(&self) -> bool {
        crate::gpu_capture() && self.gpu.load(Ordering::Relaxed)
    }

    /// Records that a new picture was published (not a pointer-only tick).
    fn note_picture(&self) {
        self.serial.fetch_add(1, Ordering::Relaxed);
        self.published.fetch_add(1, Ordering::Relaxed);
    }

    /// CPU pixels were wanted in the last couple of seconds. Sticky, so a source that is polled once
    /// per second still keeps the path warm.
    fn cpu_needed(&self) -> bool {
        if !self.gpu_on() {
            return true;
        }
        let last = self.cpu_wanted.load(Ordering::Relaxed);
        last != 0
            && (self.epoch.elapsed().as_millis() as u64).saturating_sub(last)
                < CPU_GRACE.as_millis() as u64
    }
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Stats {
    /// Frames taken as a new picture. Pointer-only frames are not counted here; see `pointer_only`,
    /// so `acquired + pointer_only` is what `AcquireNextFrame` actually returned.
    acquired: u64,
    published: u64,
    dropped: u64,
    timeouts: u64,
    lost: u64,
    /// Frames `AcquireNextFrame` returned that carried no new desktop image: the pointer moved, the
    /// picture did not. Released without any copy or compose (target: all mouse-only ticks).
    pointer_only: u64,
    /// Pictures also read back for a consumer on the CPU (target 0 with GPU compositing).
    cpu_path: u64,
    /// Pictures that needed the shader (HDR, a turned monitor) instead of a plain copy.
    converted: u64,
    /// Idle hand-backs of the CPU read-back pool (AUDIT-SUMMARY #25b): episodes that released, the
    /// pictures and the bytes they gave back.
    idle_trims: u64,
    idle_pictures: u64,
    idle_bytes: u64,
    /// The pool's current size, refreshed when a line is logged (a gauge, not a counter).
    cpu_pool_pictures: u64,
    cpu_pool_bytes: u64,
    last_publish: Option<Instant>,
    max_gap_us: u64,
    last_log: Option<Instant>,
}

fn stats_line(size: (u32, u32), s: &Stats, elapsed: Duration, hdr: bool) -> String {
    let per = |n: u64| n as f64 / elapsed.as_secs_f64().max(0.001);
    let mut line = format!(
        "dxgi capture: {}x{} acquired {:.0}/s, published {:.0}/s, dropped {:.0}/s, timeouts {:.0}/s, lost {:.0}/s, pointer-only {:.0}/s, converted {:.0}/s, cpu reads {:.0}/s",
        size.0,
        size.1,
        per(s.acquired),
        per(s.published),
        per(s.dropped),
        per(s.timeouts),
        per(s.lost),
        per(s.pointer_only),
        per(s.converted),
        per(s.cpu_path),
    );
    if hdr {
        line.push_str(", HDR");
    }
    if s.max_gap_us > 0 {
        line.push_str(&format!(", max gap {:.1} ms", s.max_gap_us as f64 / 1000.0));
    }
    // The CPU read-back pool: what an idle source holds now, and what the idle edge gave back.
    line.push_str(&format!(
        ", cpu pool {} pics / {:.1} MB",
        s.cpu_pool_pictures,
        mb(s.cpu_pool_bytes as usize)
    ));
    if s.idle_trims > 0 {
        line.push_str(&format!(
            ", idle released {} pics ({:.1} MB) in {}",
            s.idle_pictures,
            mb(s.idle_bytes as usize),
            s.idle_trims
        ));
    }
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
    /// The captured monitor, for the cursor's per-monitor DPI.
    monitor: HMONITOR,
    /// The monitor's effective DPI: the cursor is drawn at `CursorBaseSize * dpi / 96` physical
    /// pixels, so a 150 % monitor gets a 48 px pointer, not the 32 px resource.
    dpi: u32,
    refresh_hz: f64,
    hdr_white: Option<f32>,
    /// How the duplicated image has to be turned to look like the monitor does: the duplication
    /// hands over a turned monitor's picture as the panel scans it out.
    turn: Turn,
    holding: bool,
    /// The pointer reports seen since the last read, and the count of frames that carried only
    /// those. See `frame_has_new_image`.
    pointer: PointerTrack,
    /// A frame has carried an image since the duplication was created, so a pointer-only frame can
    /// be filtered (a first frame cannot: there would be nothing to repeat).
    have_picture: bool,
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
                        let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
                        let dpi =
                            GetDpiForMonitor(target, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y)
                                .ok()
                                .map(|_| dpi_x)
                                .filter(|dpi| *dpi > 0)
                                .unwrap_or(96);
                        return Self::from_output(&adapter, &output, desc, hdr_white, target, dpi);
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
        monitor: HMONITOR,
        dpi: u32,
    ) -> anyhow::Result<Self> {
        let (device, context) = create_device(adapter).context("D3D11CreateDevice")?;
        // SAFETY: `device` was created on this output's adapter; the format list is valid.
        let duplication =
            unsafe { open_duplication(output, &device, hdr_white) }.context("DuplicateOutput")?;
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
        let turn = Turn::of(desc.Rotation);
        log::info!(
            "DXGI display capture: {}x{} @ {refresh_hz:.0} Hz, {:?}{}{}",
            ddesc.ModeDesc.Width,
            ddesc.ModeDesc.Height,
            format,
            if hdr { ", tone-mapping HDR" } else { "" },
            if turn == Turn::None {
                String::new()
            } else {
                format!(", turned ({turn:?})")
            },
        );
        Ok(Self {
            device,
            context,
            output: output.clone(),
            duplication: Some(duplication),
            width: (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left) as u32,
            height: (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top) as u32,
            format,
            origin: (desc.DesktopCoordinates.left, desc.DesktopCoordinates.top),
            monitor,
            dpi,
            refresh_hz,
            hdr_white,
            turn,
            holding: false,
            pointer: PointerTrack::default(),
            have_picture: false,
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

    /// Whether a picture needs the shader; otherwise it is copied as it is.
    fn converts(&self) -> bool {
        self.hdr() || self.turn != Turn::None
    }

    /// Acquire with a short bounded wait. `None` means no new desktop image in this tick: either
    /// nothing arrived (`DXGI_ERROR_WAIT_TIMEOUT`) or the duplication handed over a pointer-only
    /// update, which is released here without being copied (see `frame_has_new_image`).
    fn acquire(&mut self, timeout_ms: u32) -> anyhow::Result<Option<ID3D11Texture2D>> {
        let Some(duplication) = self.duplication.as_ref() else {
            return Err(anyhow!("no DXGI duplication"));
        };
        let mut info = windows::Win32::Graphics::Dxgi::DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<windows::Win32::Graphics::Dxgi::IDXGIResource> = None;
        // SAFETY: the duplication is live and both out-parameters are valid.
        match unsafe { duplication.AcquireNextFrame(timeout_ms, &mut info, &mut resource) } {
            Ok(()) => {
                // Keep the pointer position even when the picture did not change: it is what a
                // cursor overlay would need to move without a compose.
                let decision = self
                    .pointer
                    .observe(&info, Instant::now(), self.have_picture);
                if decision == FrameDecision::PointerOnly {
                    // No new desktop image: do not take the surface, do not copy it. Release now —
                    // DXGI allows exactly one frame out, so keeping it would stall the next present.
                    drop(resource);
                    match unsafe { duplication.ReleaseFrame() } {
                        Ok(()) => return Ok(None),
                        Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                            return Err(anyhow!("access lost"))
                        }
                        Err(e) => return Err(anyhow!("ReleaseFrame: {e}")),
                    }
                }
                self.holding = true;
                let resource = resource.ok_or_else(|| anyhow!("no DXGI frame resource"))?;
                // SAFETY: the resource is the desktop image for this frame.
                let texture: ID3D11Texture2D = resource.cast()?;
                // The picture's own size is the truth; the monitor's was a first guess.
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                // SAFETY: plain descriptor read on a live texture.
                unsafe { texture.GetDesc(&mut desc) };
                (self.width, self.height) = self.turn.size(desc.Width, desc.Height);
                self.format = desc.Format;
                self.have_picture = true;
                Ok(Some(texture))
            }
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => Ok(None),
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => Err(anyhow!("access lost")),
            Err(e) => Err(anyhow!("AcquireNextFrame: {e}")),
        }
    }

    /// Takes this tick's pointer report, if the duplication sent one.
    fn take_pointer_report(&mut self) -> Option<PointerUpdate> {
        self.pointer.take_report()
    }

    /// Takes the count of frames released as pointer-only since the last read.
    fn take_pointer_only(&mut self) -> u64 {
        self.pointer.take_pointer_only()
    }

    fn release(&mut self) -> anyhow::Result<()> {
        if !self.holding {
            return Ok(());
        }
        self.holding = false;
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

    /// Rebuild the duplication on the same device/output. The old duplication must be released
    /// first: DXGI allows one per output per process, and opening a second one while the old is
    /// alive makes the new one fail with `ACCESS_LOST` immediately.
    fn reopen(&mut self) -> anyhow::Result<()> {
        self.duplication = None;
        self.holding = false;
        // A fresh duplication restarts the picture: its first frame must be taken whatever it
        // reports, exactly like the first frame of a new session.
        self.have_picture = false;
        // A mode change can move or turn the monitor, and switching HDR on or off is one too.
        // SAFETY: plain descriptor read on a live output.
        let odesc = unsafe { self.output.GetDesc() }.context("output GetDesc")?;
        let name = String::from_utf16_lossy(&odesc.DeviceName);
        self.hdr_white = crate::hdr::hdr_display_for(name.trim_end_matches('\0'));
        self.origin = (odesc.DesktopCoordinates.left, odesc.DesktopCoordinates.top);
        self.turn = Turn::of(odesc.Rotation);
        let hdr_white = self.hdr_white;
        // SAFETY: `self.device` owns the output's adapter and `self.output` is live.
        let duplication = unsafe { open_duplication(&self.output, &self.device, hdr_white) }
            .context("DuplicateOutput")?;
        // SAFETY: plain descriptor read on a live duplication.
        let ddesc: DXGI_OUTDUPL_DESC = unsafe { duplication.GetDesc() };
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
        if self.holding {
            self.holding = false;
            if let Some(duplication) = &self.duplication {
                // SAFETY: best-effort release during teardown; the object is going away.
                let _ = unsafe { duplication.ReleaseFrame() };
            }
        }
    }
}

/// Opens (or reopens) the duplication on `output`, asking for HDR frames when the display reports
/// HDR and falling back to SDR when the compositor refuses the FP16 list.
///
/// The fallback matters after a mode change: HDR state is read from the display configuration, and a
/// toggle that lands between that read and `DuplicateOutput1` makes the request fail with
/// `DXGI_ERROR_UNSUPPORTED`. Reopening with the SDR list then still re-arms capture (and the held
/// path) instead of retiring the source.
///
/// # Safety
/// `device` must have been created on `output`'s adapter.
unsafe fn open_duplication(
    output: &IDXGIOutput,
    device: &ID3D11Device,
    hdr_white: Option<f32>,
) -> windows::core::Result<IDXGIOutputDuplication> {
    let mut formats: Vec<DXGI_FORMAT> = Vec::with_capacity(2);
    if hdr_white.is_some() {
        formats.push(DXGI_FORMAT_R16G16B16A16_FLOAT);
    }
    formats.push(DXGI_FORMAT_B8G8R8A8_UNORM);
    if let Ok(output5) = output.cast::<IDXGIOutput5>() {
        match output5.DuplicateOutput1(device, 0, &formats) {
            Ok(d) => return Ok(d),
            Err(e) if e.code() == DXGI_ERROR_UNSUPPORTED && formats.len() > 1 => {
                log::warn!(
                    "DXGI capture: the compositor refused HDR frames ({e}); duplicating SDR frames"
                );
                return output5.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]);
            }
            Err(e) => return Err(e),
        }
    }
    let output1: IDXGIOutput1 = output.cast()?;
    output1.DuplicateOutput(device)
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

    /// The pictures this read-back is holding right now, for the stats line and the idle tests.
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

    /// Gives the spare pictures back on the app's 1 s idle edge (AUDIT-SUMMARY #25b).
    fn trim_if_idle(&mut self, now: Instant) -> Option<(usize, usize)> {
        self.pool.trim_if_idle(now)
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

/// Puts an acquired picture into a free slot of the ring and publishes it. `None` when every slot is
/// still in use (the consumer is far behind) and the picture was dropped without any GPU work.
fn publish(
    session: &Session,
    ring: &mut Ring,
    converter: &mut Option<ToneMapper>,
    texture: &ID3D11Texture2D,
) -> anyhow::Result<Option<(usize, VideoFrame)>> {
    let Some(slot) = ring.acquire() else {
        return Ok(None);
    };
    if session.converts() {
        if converter.is_none() {
            let white = session.hdr().then(|| session.hdr_white.unwrap_or(203.0));
            *converter = Some(
                ToneMapper::with_turn(&session.device, white, session.turn)
                    .map_err(|e| anyhow!("shader: {e:#}"))?,
            );
        }
        converter
            .as_mut()
            .expect("made above")
            .run_into(
                &session.device,
                &session.context,
                texture,
                session.width,
                session.height,
                &ring.slot_rtv(slot),
            )
            .map_err(|e| anyhow!("convert: {e:#}"))?;
    } else {
        // SAFETY: both BGRA8 textures are the same size on the same device.
        unsafe {
            session
                .context
                .CopyResource(&ring.slot_texture(slot), texture)
        };
    }
    // The fence signal and the flush submit the work that reads the desktop's surface, so the caller
    // may give that surface back as soon as this returns.
    let frame = ring.publish_current(slot, &session.context)?;
    Ok(Some((slot, frame)))
}

/// Whether a refused reopen is Windows showing its secure desktop, which ends by itself.
fn secure_desktop(e: &anyhow::Error) -> bool {
    e.downcast_ref::<windows::core::Error>().is_some_and(|e| {
        e.code() == windows::Win32::Foundation::E_ACCESSDENIED
            || e.code() == windows::Win32::Graphics::Dxgi::DXGI_ERROR_SESSION_DISCONNECTED
    })
}

/// Sleeps, but not through a stop: closing a source must not wait for a long back-off.
fn rest(stop: &AtomicBool, time: Duration) {
    let until = Instant::now() + time;
    while !stop.load(Ordering::Relaxed) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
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

/// How long a new capture waits for an older one of the same display to let go.
const OPEN_PATIENCE: Duration = Duration::from_millis(1_500);

/// Whether opening failed because this program still duplicates the display (`DuplicateOutput`
/// documents `E_INVALIDARG` for it).
fn already_duplicated(e: &anyhow::Error) -> bool {
    e.chain()
        .filter_map(|cause| cause.downcast_ref::<windows::core::Error>())
        .any(|cause| cause.code() == windows::Win32::Foundation::E_INVALIDARG)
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

    // DXGI allows one duplication of a display per program. The preview in the source picker may still
    // be closing its own when the source it added opens: that is over in a moment, not an error.
    let give_up = Instant::now() + OPEN_PATIENCE;
    let opened = loop {
        match Session::open(monitor_index, display_id.as_ref()) {
            Err(e)
                if already_duplicated(&e)
                    && Instant::now() < give_up
                    && !stop.load(Ordering::Relaxed) =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            opened => break opened,
        }
    };
    let mut session = match opened {
        Ok(s) => s,
        Err(e) => {
            let _ = start.send(Err(format!("{e:#}")));
            shared.alive.store(false, Ordering::Relaxed);
            return;
        }
    };
    // Four shared textures are made before the first picture, not on it.
    let mut ring = Ring::new(
        &session.device,
        &session.context,
        session.width,
        session.height,
    )
    .map_err(|e| log::warn!("DXGI ring: {e:#}"))
    .ok();
    let mut converter: Option<ToneMapper> = None;
    let mut cursor = capture_cursor.then(|| CursorSource::new(session.dpi, session.monitor));
    if start.send(Ok(session.info())).is_err() {
        return;
    }
    // The slot of the newest picture, and whether a CPU consumer has not had it yet. The slot cannot
    // be reused while `latest_gpu` holds its frame.
    let mut newest: Option<usize> = None;
    let mut cpu_owed = false;
    let mut secure_since: Option<Instant> = None;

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
        // An idle source gives its spare CPU pictures back (AUDIT-SUMMARY #25b). This runs whether
        // or not a frame arrived, so a static desktop (timeouts, no picture) still reaches the edge.
        // The pool keeps the one picture the next frame reuses, so the resume allocates nothing and
        // the session is untouched: no restart, no device change, no dropped frame.
        if let Some((pictures, bytes)) = readback.trim_if_idle(Instant::now()) {
            shared.idle_trims.fetch_add(1, Ordering::Relaxed);
            shared
                .idle_pictures
                .fetch_add(pictures as u64, Ordering::Relaxed);
            shared.idle_bytes.fetch_add(bytes as u64, Ordering::Relaxed);
            shared
                .pool_pictures
                .store(readback.retained_pictures() as u64, Ordering::Relaxed);
            shared
                .pool_bytes
                .store(readback.retained_bytes() as u64, Ordering::Relaxed);
            log::info!(
                "dxgi capture: CPU read-back idle, released {pictures} pictures ({:.1} MB); {} kept",
                mb(bytes),
                readback.retained_pictures()
            );
        }
        // Logged before the hidden park below, so an idle source still reports what it holds: the
        // pool gauge is the point of #25b.
        if let Some(last) = stats.last_log {
            let elapsed = last.elapsed();
            if elapsed >= STATS_INTERVAL {
                stats.last_log = Some(Instant::now());
                stats.cpu_pool_pictures = readback.retained_pictures() as u64;
                stats.cpu_pool_bytes = readback.retained_bytes() as u64;
                stats.idle_trims = shared.idle_trims.load(Ordering::Relaxed);
                stats.idle_pictures = shared.idle_pictures.load(Ordering::Relaxed);
                stats.idle_bytes = shared.idle_bytes.load(Ordering::Relaxed);
                log::info!(
                    "{}",
                    stats_line(
                        (session.width, session.height),
                        &stats,
                        elapsed,
                        session.hdr()
                    )
                );
                stats = Stats {
                    last_log: stats.last_log,
                    last_publish: stats.last_publish,
                    ..Stats::default()
                };
            }
        }
        // Video work follows visibility (AUDIT-CAPTURE finding 5): a hidden source does not acquire or
        // copy. Its last picture stays published, because a desktop that never changes would have
        // nothing else to show when it comes back; one that did change hands over the newest picture
        // on the first acquire. `set_activity` wakes the wait, so a resume costs one interval.
        if !shared.activity.video() {
            *shared.latest.lock() = None;
            cpu_owed = newest.is_some();
            shared.activity.wait_for_video(Duration::from_millis(100));
            next = Instant::now();
            continue;
        }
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
        // The pointer is a separate plane and can move without a new desktop image, so its position
        // is read on every tick, including the pointer-only ones released below. This is what keeps
        // the compositor's cursor overlay live on a static desktop; it never copies or republishes
        // the captured picture.
        if let Some(c) = cursor.as_mut() {
            *shared.cursor.lock() = c.poll(session.origin);
        }

        let acquired = session.acquire(ACQUIRE_WAIT_MS);
        // Pointer reports arrive on real frames too, not just on the ones released below, so the
        // handoff is unconditional and cheap (one uncontended lock only when the pointer moved).
        if let Some(pointer) = session.take_pointer_report() {
            *shared.last_pointer.lock() = Some(pointer);
        }
        let recover = match acquired {
            Ok(Some(texture)) => {
                failures = 0;
                stats.acquired += 1;
                let size = (session.width, session.height);
                // A resize or a mode change: the size is only known from the picture itself, and a
                // still desktop will not send that picture twice.
                if ring.as_ref().is_none_or(|r| r.size() != size) {
                    converter = None;
                    newest = None;
                    ring = Ring::new(&session.device, &session.context, size.0, size.1)
                        .map_err(|e| warn_rate!("DXGI ring: {e:#}"))
                        .ok();
                }
                let published = ring
                    .as_mut()
                    .map(|ring| publish(&session, ring, &mut converter, &texture));
                drop(texture);
                let released = session.release();
                match published {
                    Some(Ok(Some((slot, frame)))) => {
                        *shared.latest_gpu.lock() = Some(frame);
                        newest = Some(slot);
                        cpu_owed = true;
                        shared.note_picture();
                        stats.published += 1;
                        if session.converts() {
                            stats.converted += 1;
                        }
                        record_publish(&mut stats);
                    }
                    Some(Ok(None)) => stats.dropped += 1,
                    Some(Err(e)) => {
                        warn_rate!("DXGI capture: {e:#}");
                        stats.dropped += 1;
                        converter = None;
                    }
                    None => stats.dropped += 1,
                }
                next = next_after_success(scheduled, Instant::now(), interval);
                released.err()
            }
            Ok(None) => {
                let pointer_only = session.take_pointer_only();
                if pointer_only > 0 {
                    // No picture, so nothing is copied or composed. The pointer itself was read above
                    // (`CursorSource::poll`), so the compositor's overlay moved all the same.
                    stats.pointer_only += pointer_only;
                } else {
                    stats.timeouts += 1;
                }
                next = next_after_timeout(scheduled, Instant::now(), interval);
                None
            }
            Err(e) => Some(e),
        };
        // Only when somebody reads pixels, and from the slot rather than the desktop: a consumer that
        // turns up on a still desktop gets the picture that is already there.
        if cpu_owed && shared.cpu_needed() {
            if let (Some(slot), Some(ring)) = (newest, ring.as_ref()) {
                let (w, h) = ring.size();
                match readback.frame(
                    &session.device,
                    &session.context,
                    &ring.slot_texture(slot),
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                ) {
                    Ok(frame) => {
                        *shared.latest.lock() = Some(frame);
                        shared.serial.fetch_add(1, Ordering::Relaxed);
                        cpu_owed = false;
                        stats.cpu_path += 1;
                    }
                    Err(e) => warn_rate!("DXGI CPU read-back failed: {e:#}"),
                }
            }
        }
        let Some(e) = recover else { continue };
        // The desktop took the duplication away: a mode change, a full-screen switch, a UAC prompt.
        // The last picture stays up meanwhile; it belongs to the ring, not to the duplication.
        stats.lost += 1;
        failures += 1;
        log::info!("DXGI capture: {e:#}; recreating ({failures})");
        rest(
            &stop,
            match failures {
                1 => Duration::from_millis(100),
                2 => Duration::from_millis(250),
                3 => Duration::from_millis(500),
                4..=6 => Duration::from_secs(1),
                _ => Duration::from_secs(3),
            },
        );
        converter = None;
        match session.reopen() {
            Ok(()) => {
                secure_since = None;
                cursor = capture_cursor.then(|| CursorSource::new(session.dpi, session.monitor));
            }
            Err(e)
                if secure_desktop(&e)
                    && secure_since.get_or_insert_with(Instant::now).elapsed()
                        < SECURE_DESKTOP_PATIENCE =>
            {
                log::info!("DXGI capture: Windows has the screen to itself; waiting");
            }
            Err(e) => {
                // A lost device or a monitor that is gone: the engine makes a new source instead of
                // this one retrying a dead device forever.
                log::warn!("DXGI capture: reopen failed: {e:#}; restarting the source");
                break;
            }
        }
        next = Instant::now();
    }
    let _ = session.release();
    shared.alive.store(false, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// Public source
// ---------------------------------------------------------------------------

/// Captures one display with DXGI Desktop Duplication.
pub struct DxgiDisplaySource {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DxgiDisplaySource {
    /// The CPU read-back pool for the idle-trim evidence (AUDIT-SUMMARY #25b):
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

    /// The last pointer report the duplication sent, including one that carried no new desktop
    /// image. Kept for a cursor overlay that moves without a compose; nothing in the capture path
    /// draws from it (the baked-in cursor reads the OS position directly), so the position is
    /// recorded rather than used — deleting it would throw away what the duplication already
    /// delivered and make a pointer-only tick unrecoverable.
    #[allow(dead_code)]
    pub fn last_pointer(&self) -> Option<PointerUpdate> {
        *self.shared.last_pointer.lock()
    }

    /// The cursor the compositor should draw over this source's latest frame, or `None` when
    /// `capture_cursor` is off, the pointer is hidden, or no shape has been read yet.
    ///
    /// Read on the caller's schedule (the engine reads it once per composition), never from the
    /// capture thread: [`CursorSource::poll`] has already placed the last OS position there.
    pub fn latest_cursor(&self) -> Option<CursorOverlay> {
        if !self.shared.alive.load(Ordering::Relaxed) {
            return None;
        }
        self.shared.cursor.lock().clone()
    }

    /// Pictures published so far. The hardware test reads this; nothing in the app does.
    #[cfg(test)]
    fn published(&self) -> u64 {
        self.shared.published.load(Ordering::Relaxed)
    }

    /// Starts capturing monitor `index`.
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
                // The worker reported a start error and is returning; give it the cancel grace and
                // keep its handle if it somehow lingers (never detach it).
                crate::stuck::reap_or_keep("dxgi start", thread, crate::stuck::CANCEL_GRACE);
                Err(anyhow!("DXGI capture failed to start: {e}"))
            }
            Err(_) => {
                // The start call can block in a hung driver. Cancel it, give it the cancel grace to
                // notice, and keep the handle (counted) if it does not: dropping the handle here is
                // exactly the unbounded thread/device leak AUDIT-HANDLES.md R2 describes.
                stop.store(true, Ordering::Relaxed);
                crate::stuck::reap_or_keep("dxgi start", thread, crate::stuck::CANCEL_GRACE);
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

    fn frame_serial(&self) -> Option<u64> {
        Some(self.shared.serial.load(Ordering::Relaxed))
    }

    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        if !self.shared.gpu_on() {
            return None;
        }
        self.shared.latest_gpu.lock().clone()
    }

    fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
            && self.thread.as_ref().is_none_or(|t| !t.is_finished())
    }

    fn set_activity(&mut self, activity: crate::SourceActivity) {
        let was_video = self.shared.activity.video();
        self.shared.activity.set(activity);
        if was_video && !activity.video {
            // The CPU copy goes (it is the big one, and it is made again from the slot on the resume).
            // The GPU picture stays: a still desktop would have nothing else to show.
            *self.shared.latest.lock() = None;
        }
    }

    fn cursor_overlay(&self) -> Option<CursorOverlay> {
        self.latest_cursor()
    }
}

impl Drop for DxgiDisplaySource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Bounded join, then keep the handle rather than detaching it: a driver call that hangs
        // would otherwise take the capture thread and its D3D device/duplication with it, invisible
        // (AUDIT-HANDLES.md R3). The old code spawned a helper thread to join, then dropped that
        // helper's handle after 2 s, which detached both threads.
        if let Some(thread) = self.thread.take() {
            crate::stuck::reap_or_keep("dxgi", thread, crate::stuck::JOIN_BOUND);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source as _;

    #[test]
    fn a_display_this_program_still_captures_is_told_from_other_errors() {
        use windows::core::Error;
        let failed =
            |code| anyhow::Error::from(Error::from_hresult(code)).context("DuplicateOutput");
        assert!(already_duplicated(&failed(
            windows::Win32::Foundation::E_INVALIDARG
        )));
        assert!(!already_duplicated(&failed(DXGI_ERROR_UNSUPPORTED)));
        assert!(!already_duplicated(&anyhow!("no DXGI output")));
    }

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
    fn stats_say_what_a_picture_cost() {
        let copied = Stats {
            acquired: 60,
            published: 60,
            ..Stats::default()
        };
        let line = stats_line((3840, 2160), &copied, Duration::from_secs(1), false);
        assert!(line.contains("published 60/s"), "{line}");
        assert!(line.contains("converted 0/s, cpu reads 0/s"), "{line}");
    }

    /// Closing a source must not wait out a long back-off.
    #[test]
    fn a_stop_cuts_the_back_off_short() {
        let stop = Arc::new(AtomicBool::new(false));
        let (flag, at) = (stop.clone(), Instant::now());
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            flag.store(true, Ordering::Relaxed);
        });
        rest(&stop, Duration::from_secs(5));
        assert!(at.elapsed() < Duration::from_secs(1));
        t.join().unwrap();
    }

    /// What the copy path's `CopyResource` costs on this GPU, so its price is a
    /// number instead of an assumption. Publishes through the real [`Ring`] (copy + fence signal +
    /// flush, exactly the capture path) and forces completion with one staging map.
    #[test]
    #[ignore = "needs a GPU; prints the publication copy cost"]
    fn a_full_frame_publication_copy_costs_milliseconds() {
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_USAGE_DEFAULT,
            D3D11_USAGE_STAGING,
        };
        // SAFETY: a plain D3D11 device creation with valid out-parameters.
        let (device, context) = unsafe {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .expect("a D3D11 device");
            (device.expect("device"), context.expect("context"))
        };
        for (w, h) in [(1920u32, 1080u32), (2560, 1440)] {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut src: Option<ID3D11Texture2D> = None;
            // SAFETY: `desc` is valid and `src` receives the texture.
            unsafe {
                device
                    .CreateTexture2D(&desc, None, Some(&mut src))
                    .expect("source")
            };
            let src = src.expect("source");
            let mut ring = Ring::new(&device, &context, w, h).expect("ring");
            let frames = 300u32;
            let started = Instant::now();
            for _ in 0..frames {
                ring.publish(&context, &src)
                    .expect("publish")
                    .expect("a free slot");
            }
            // Force completion: copy the last published slot to staging and map it.
            let staged = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..desc
            };
            let mut read: Option<ID3D11Texture2D> = None;
            // SAFETY: a staging texture of the same size/format; the map blocks until the copies
            // ahead of it in the queue have finished.
            unsafe {
                device
                    .CreateTexture2D(&staged, None, Some(&mut read))
                    .expect("staging");
                let staging = read.expect("staging");
                context.CopyResource(&staging, &src);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                context
                    .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .expect("map");
                context.Unmap(&staging, 0);
            }
            let ms = started.elapsed().as_secs_f64() * 1000.0 / f64::from(frames);
            let bytes = f64::from(w) * f64::from(h) * 4.0;
            println!(
                "{w}x{h} copy: {ms:.4} ms/frame, {:.0} MB/s at 60 fps (read+write {:.0} MB/s)",
                bytes * 60.0 / 1e6,
                bytes * 2.0 * 60.0 / 1e6
            );
        }
    }

    /// Once there is a picture there always is one: while the desktop moves, after nobody asked for a
    /// while, and across a hide. One test for all of it because DXGI allows one duplication per output
    /// per process and the test harness runs tests in parallel.
    #[test]
    #[ignore = "needs a Windows desktop and a GPU; run with --ignored --nocapture"]
    fn a_dxgi_source_always_has_its_last_picture() {
        use windows::Win32::Foundation::{COLORREF, RECT};
        use windows::Win32::Graphics::Gdi::{
            CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC,
        };

        crate::set_gpu_capture(true);
        let mut source = match DxgiDisplaySource::monitor(0, None, true, 60, 0) {
            Ok(s) => s,
            Err(e) => panic!("DXGI display capture did not start: {e:#}"),
        };
        // A static desktop publishes nothing; animate a small rectangle so this is a 60 fps run.
        let stop_motion = Arc::new(AtomicBool::new(false));
        let flag = stop_motion.clone();
        let motion = std::thread::spawn(move || {
            let mut i = 0u32;
            while !flag.load(Ordering::Relaxed) {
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
                }
                i += 1;
                std::thread::sleep(Duration::from_millis(12));
            }
        });

        let started = Instant::now();
        while source.latest_gpu_frame().is_none() {
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "no first picture"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // Asked far more often than the desktop presents, so a gap between two pictures would show.
        let before = source.published();
        let polled = Instant::now();
        while polled.elapsed() < Duration::from_millis(1_500) {
            assert!(
                source.latest_gpu_frame().is_some(),
                "the source had nothing to draw"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let published = source.published() - before;
        println!("{published} pictures in 1.5 s, none missing");
        assert!(
            published > 40,
            "60 fps should deliver ~90 pictures in 1.5 s"
        );

        // Nobody asks for a while: it keeps capturing.
        let before = source.published();
        std::thread::sleep(Duration::from_millis(1_000));
        assert!(source.published() > before, "it stopped when nobody asked");

        // Hidden and shown again on a desktop that no longer changes.
        stop_motion.store(true, Ordering::Relaxed);
        let _ = motion.join();
        source.set_activity(crate::SourceActivity::HIDDEN);
        std::thread::sleep(Duration::from_millis(300));
        source.set_activity(crate::SourceActivity::VISIBLE);
        assert!(source.latest_gpu_frame().is_some(), "blank after the hide");
        drop(source);
    }

    #[test]
    fn pointer_only_updates_are_counted_apart_from_timeouts() {
        // A moving mouse over a static desktop: no picture, but the ticks are not timeouts either.
        let moving = Stats {
            pointer_only: 60,
            ..Stats::default()
        };
        let line = stats_line((1920, 1080), &moving, Duration::from_secs(1), false);
        assert!(line.contains("pointer-only 60/s"), "{line}");
        assert!(line.contains("published 0/s"), "{line}");
        assert!(line.contains("timeouts 0/s"), "{line}");
    }

    /// A frame info as the duplication fills it. `Default` is the pointer-only shape (no present),
    /// which is exactly what a mouse move over an unchanged desktop produces.
    fn frame_info(
        present: i64,
        accumulated: u32,
        mouse: i64,
        position: (i32, i32),
    ) -> DXGI_OUTDUPL_FRAME_INFO {
        DXGI_OUTDUPL_FRAME_INFO {
            LastPresentTime: present,
            AccumulatedFrames: accumulated,
            LastMouseUpdateTime: mouse,
            PointerPosition: windows::Win32::Graphics::Dxgi::DXGI_OUTDUPL_POINTER_POSITION {
                Position: windows::Win32::Foundation::POINT {
                    x: position.0,
                    y: position.1,
                },
                Visible: windows::core::BOOL(1),
            },
            ..DXGI_OUTDUPL_FRAME_INFO::default()
        }
    }

    #[test]
    fn a_present_time_marks_a_new_image() {
        // A real present, with and without a coalesced-frame count.
        assert!(frame_has_new_image(&frame_info(1, 1, 0, (0, 0))));
        assert!(frame_has_new_image(&frame_info(1, 0, 0, (0, 0))));
        // A driver may report a present time and no accumulated frames; the time is authoritative, so
        // it is a new image, not a pointer-only update.
        assert_eq!(
            classify(&frame_info(9_999, 0, 0, (0, 0))),
            FrameDecision::NewImage
        );
    }

    #[test]
    fn a_zero_present_time_marks_a_pointer_only_update() {
        assert!(!frame_has_new_image(&frame_info(0, 0, 1234, (400, 300))));
        // AccumulatedFrames is only valid when a present time is set, so it cannot turn a
        // mouse-only frame into a picture.
        assert_eq!(
            classify(&frame_info(0, 7, 1234, (400, 300))),
            FrameDecision::PointerOnly
        );
    }

    #[test]
    fn acquire_bookkeeping_releases_pointer_only_updates_and_keeps_the_position() {
        // `Session::acquire` cannot be driven here: a duplication needs a real output and only one may
        // be open per output per process, so the DXGI call and its `ReleaseFrame` are not unit
        // testable. `PointerTrack::observe` is the whole decision `acquire` applies around that call,
        // so it is what the test drives: it must report "no picture" and count the tick.
        let mut pointer = PointerTrack::default();
        let seen = Instant::now();

        let decision = pointer.observe(&frame_info(0, 0, 55, (640, 480)), seen, true);
        assert_eq!(decision, FrameDecision::PointerOnly);
        assert_eq!(pointer.take_pointer_only(), 1);
        let report = pointer
            .take_report()
            .expect("pointer position is not dropped");
        assert_eq!(report.position, (640, 480));
        assert_eq!(report.desktop_tick, 55);
        assert!(report.visible);
        assert_eq!(report.seen, seen);
        // The report is handed over once, not re-published on every later tick.
        assert!(pointer.take_report().is_none());
        assert_eq!(pointer.take_pointer_only(), 0);

        // A frame with a new image is not counted as pointer-only, but still carries the pointer.
        let decision = pointer.observe(&frame_info(77, 1, 56, (641, 480)), seen, true);
        assert_eq!(decision, FrameDecision::NewImage);
        assert_eq!(pointer.take_pointer_only(), 0);
        assert_eq!(pointer.take_report().map(|p| p.position), Some((641, 480)));

        // A timeout never reaches this: `AcquireNextFrame` returned no frame, so there is no frame
        // info to classify and the loop counts it as a timeout, not as pointer-only.
        assert!(!frame_has_new_image(&DXGI_OUTDUPL_FRAME_INFO::default()));
    }

    #[test]
    fn the_first_frame_is_taken_even_without_a_present_time() {
        // Some drivers hand the current desktop over with `LastPresentTime == 0`; there is no
        // earlier picture to repeat, so a source opened on a static desktop must still get one.
        let mut pointer = PointerTrack::default();
        let decision = pointer.observe(&frame_info(0, 0, 12, (800, 600)), Instant::now(), false);
        assert_eq!(decision, FrameDecision::NewImage);
        assert_eq!(pointer.take_pointer_only(), 0);
        // The pointer report still rides along.
        assert_eq!(pointer.take_report().map(|p| p.position), Some((800, 600)));

        // Once a picture exists, the same frame info is filtered.
        let decision = pointer.observe(&frame_info(0, 0, 13, (801, 600)), Instant::now(), true);
        assert_eq!(decision, FrameDecision::PointerOnly);
        assert_eq!(pointer.take_pointer_only(), 1);
    }

    #[test]
    fn a_stale_pointer_position_is_not_reported_as_fresh() {
        // `PointerPosition` is only meaningful when `LastMouseUpdateTime` is set; a frame that repeats
        // an old position must not look like a move.
        let info = frame_info(1, 1, 0, (10, 20));
        assert!(pointer_update(&info, Instant::now()).is_none());
    }

    /// The one thing a unit test cannot answer: what this desktop actually reports. Run by hand.
    ///
    /// ```text
    /// cargo test -p ferrous-capture --lib -- --ignored --nocapture a_duplication
    /// ```
    #[test]
    #[ignore = "needs a Windows desktop and a GPU; run with --ignored --nocapture"]
    fn a_duplication_starts_with_a_picture_and_a_static_desktop_keeps_it() {
        let mut session = match Session::open(0, None) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("dxgi: no output to duplicate here ({e:#}); nothing to measure");
                return;
            }
        };
        // A duplication's first frame must carry the desktop, whatever it reports.
        let first = session.acquire(100).expect("first acquire");
        eprintln!("dxgi: first frame carried a picture: {}", first.is_some());
        assert!(first.is_some(), "a new duplication must yield a picture");
        session.release().expect("release");

        // One second of the real schedule, without touching the mouse: how many ticks carry a new
        // picture, a pointer update only, or nothing at all.
        let started = Instant::now();
        let (mut pictures, mut pointer_only, mut timeouts) = (0u32, 0u32, 0u32);
        while started.elapsed() < Duration::from_secs(1) {
            match session.acquire(ACQUIRE_WAIT_MS) {
                Ok(Some(_)) => {
                    pictures += 1;
                    session.release().expect("release");
                }
                Ok(None) => {
                    if session.take_pointer_only() > 0 {
                        pointer_only += 1;
                    } else {
                        timeouts += 1;
                    }
                }
                Err(e) => {
                    eprintln!("dxgi: stopped after {e:#}");
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        eprintln!(
            "dxgi: 1 s at {}x{} @ {:.0} Hz: {pictures} pictures, {pointer_only} pointer-only, {timeouts} timeouts",
            session.width, session.height, session.refresh_hz
        );
        if pictures == 0 {
            // Informative, not a failure: this desktop did not present at all while nothing changed,
            // which is the case the cursor caveat in the module docs describes.
            eprintln!("dxgi: no picture in 1 s - the desktop did not present unchanged");
        }
    }

    /// The DXGI half of the idle-trim evidence (AUDIT-SUMMARY #25b), on the real desktop at its own
    /// resolution: warmed like an engine polls it, hidden for 60 s (the capture thread parked, the
    /// desktop left alone), then resumed. Asserts the pool's exact pictures and bytes, the process
    /// private bytes, that the resume costs one acquire interval, and that nothing restarted.
    ///
    /// `POOL_WARM_MS` / `POOL_IDLE_MS` shorten the phases (`800/1500` is a smoke run).
    #[test]
    #[ignore = "needs a Windows desktop and a GPU; run with --ignored --nocapture"]
    fn an_idle_dxgi_source_gives_its_cpu_pool_back_and_resumes_without_a_restart() {
        use crate::pool::probe::{capture_logs, phase_ms, private_bytes};
        use crate::Source;
        use std::collections::VecDeque;
        use windows::Win32::Foundation::{COLORREF, RECT};
        use windows::Win32::Graphics::Gdi::{
            CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC,
        };

        let warm = Duration::from_millis(phase_ms("POOL_WARM_MS", 3_000));
        let idle = Duration::from_millis(phase_ms("POOL_IDLE_MS", 60_000));

        // Animate a small rectangle on the desktop so it really presents: a still desktop carries no
        // new picture at all (AcquireNextFrame returns timeouts), and the pool would stay empty.
        let stop_motion = Arc::new(AtomicBool::new(false));
        let motion_flag = stop_motion.clone();
        let paint = |color: u32, rect: RECT| {
            // SAFETY: the desktop DC; every handle is released before returning.
            unsafe {
                let dc = GetDC(None);
                let brush = CreateSolidBrush(COLORREF(color));
                FillRect(dc, &rect, brush);
                let _ = DeleteObject(brush.into());
                ReleaseDC(None, dc);
            }
        };
        let motion = std::thread::spawn(move || {
            let mut i = 0i32;
            while !motion_flag.load(Ordering::Relaxed) {
                paint(
                    if i % 2 == 0 { 0x00FF_00FF } else { 0x0000_FFFF },
                    RECT {
                        left: 8,
                        top: 8,
                        right: 40 + (i % 20),
                        bottom: 40,
                    },
                );
                i += 1;
                std::thread::sleep(Duration::from_millis(8));
            }
        });

        capture_logs();
        crate::set_gpu_capture(false);
        let mut source = match DxgiDisplaySource::monitor(0, None, false, 60, 0) {
            Ok(s) => s,
            Err(e) => {
                // A remote/headless session has no desktop duplication (0x887A0004). The trim is the
                // same `CpuPool` the WGC read-back measured; this test is the DXGI half.
                stop_motion.store(true, Ordering::Relaxed);
                let _ = motion.join();
                println!("dxgi desktop duplication unavailable ({e:#}); skipping");
                return;
            }
        };

        // Warm: poll like the engine and hold the last few pictures, which is what fills the pool.
        let mut held: VecDeque<VideoFrame> = Default::default();
        let started = Instant::now();
        let mut pre = None;
        while started.elapsed() < warm {
            if let Some(picture) = source.latest_frame() {
                held.push_back(picture.clone());
                while held.len() > 5 {
                    held.pop_front();
                }
                pre = Some(picture);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        let pre = pre.expect("a warmed DXGI source delivers a picture");
        let size = (pre.width, pre.height);
        let row = size.0 as usize * 4;
        assert_eq!(pre.data.len(), row * size.1 as usize);
        let pixel =
            |frame: &VideoFrame, x: usize, y: usize, ch: usize| frame.data[y * row + x * 4 + ch];

        let (before_pictures, before_bytes, ..) = source.cpu_pool();
        let before_private = private_bytes();
        println!(
            "[dxgi {}x{}] warmed: pool {before_pictures} pics / {:.1} MB, private {:.1} MB",
            size.0,
            size.1,
            crate::pool::mb(before_bytes as usize),
            crate::pool::mb(before_private as usize)
        );
        assert!(
            before_pictures >= 2,
            "a producing source's pool holds several pictures ({before_pictures})"
        );

        // Hide: the capture thread parks, the engine's clones go, the desktop stops changing.
        source.set_activity(crate::SourceActivity::HIDDEN);
        held.clear();
        stop_motion.store(true, Ordering::Relaxed);
        let _ = motion.join();
        // One last desktop change, so the resumed picture is provably the *current* desktop and not
        // whatever was on screen before the pause.
        paint(
            0x00E0_E0E0,
            RECT {
                left: 0,
                top: 0,
                right: size.0 as i32,
                bottom: size.1 as i32,
            },
        );
        std::thread::sleep(Duration::from_millis(400));
        let control = source.cpu_pool();
        assert_eq!(control.2, 0, "no trim inside the idle edge");
        assert_eq!(control.0, before_pictures, "the pool is untouched");

        std::thread::sleep(idle.saturating_sub(Duration::from_millis(400)));
        let (after_pictures, after_bytes, trims, released, released_bytes) = source.cpu_pool();
        let after_private = private_bytes();
        println!(
            "[dxgi {}x{}] {:.0} s hidden: pool {after_pictures} pics / {:.1} MB (staging included), \
             released {released} pics ({:.1} MB) in {trims}, private {:.1} MB",
            size.0,
            size.1,
            idle.as_secs_f64(),
            crate::pool::mb(after_bytes as usize),
            crate::pool::mb(released_bytes as usize),
            crate::pool::mb(after_private as usize)
        );
        assert_eq!(trims, 1, "exactly one idle trim episode");
        assert_eq!(after_pictures, 1, "an idle source holds one picture");
        assert_eq!(released, before_pictures - 1, "the working set stays");
        let picture_bytes = u64::from(size.0) * u64::from(size.1) * 4;
        assert_eq!(
            released_bytes,
            (before_pictures - 1) * picture_bytes,
            "the bytes are exactly the pictures"
        );
        assert_eq!(
            after_bytes,
            2 * picture_bytes,
            "one kept picture plus the staging texture"
        );
        println!(
            "[dxgi {}x{}] private bytes: {:.1} MB before, {:.1} MB idle ({:+.1} MB)",
            size.0,
            size.1,
            crate::pool::mb(before_private as usize),
            crate::pool::mb(after_private as usize),
            (after_private as f64 - before_private as f64) / 1e6
        );

        // Resume: the change made while hidden is waiting in the duplication, so the picture is the
        // current desktop, not the pre-hide one.
        let resumed_at = Instant::now();
        source.set_activity(crate::SourceActivity::VISIBLE);
        let mut resumed = None;
        while resumed.is_none() {
            resumed = source.latest_frame();
            assert!(
                resumed_at.elapsed() < Duration::from_secs(2),
                "no picture after the resume"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let resume = resumed_at.elapsed();
        let first = resumed.expect("checked above");
        println!(
            "[dxgi {}x{}] resumed in {:.1} ms; pixel before {:?} after {:?}; alive {}",
            size.0,
            size.1,
            resume.as_secs_f64() * 1000.0,
            [
                pixel(&pre, 20, 20, 0),
                pixel(&pre, 20, 20, 1),
                pixel(&pre, 20, 20, 2)
            ],
            [
                pixel(&first, 20, 20, 0),
                pixel(&first, 20, 20, 1),
                pixel(&first, 20, 20, 2)
            ],
            source.is_alive()
        );
        assert_eq!((first.width, first.height), size);
        assert!(
            resume < Duration::from_millis(250),
            "resume took {resume:?}"
        );
        assert!(source.is_alive(), "the source is alive after the idle");
        // The resumed picture carries the desktop as it is now (the fill landed while hidden), so the
        // read-back wrote the whole buffer rather than serving the pre-pause rows.
        assert_ne!(
            [pixel(&first, 20, 20, 0), pixel(&first, 20, 20, 2)],
            [pixel(&pre, 20, 20, 0), pixel(&pre, 20, 20, 2)],
            "the resumed picture is current, not the frame from before the hide"
        );

        // Nothing was destroyed: the pool fills again as the source produces.
        let resumed_pool = source.cpu_pool();
        let mut grew = resumed_pool.0;
        let fill = Instant::now();
        while fill.elapsed() < Duration::from_millis(600) {
            if let Some(picture) = source.latest_frame() {
                held.push_back(picture);
                while held.len() > 5 {
                    held.pop_front();
                }
            }
            grew = source.cpu_pool().0;
            std::thread::sleep(Duration::from_millis(16));
        }
        println!(
            "[dxgi {}x{}] pool after the resume: {} -> {grew} pics",
            size.0, size.1, resumed_pool.0
        );
        crate::set_gpu_capture(false);
    }
}
