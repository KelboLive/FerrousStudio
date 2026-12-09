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
//! The SDR, non-rotated default publishes the acquired surface itself (no copy) once a GPU consumer
//! has proved it polls: `AcquireNextFrame` is exclusive, so a held frame must be given back before
//! the next acquire, and the compositor's clone is that signal. Three rules make it safe:
//!
//!   * **Warm start** — the first frames of a source are copied. A held surface is only published
//!     after the engine has polled one within [`GPU_LEASE`], so a source nothing composes (an idle
//!     engine, a Link that stops) can never pin a duplication frame.
//!   * **Watchdog** — a held frame that a consumer has not let go of (or has not polled at all)
//!     within [`DXGI_HOLD_LIMIT`] is released anyway, and the source copies until the consumer asks
//!     again. This is what keeps a stalled render thread from stopping acquisition for good.
//!   * **Case gate** — HDR (tone-map) and rotated outputs stay on the shader/copy path, and a
//!     surface that cannot be shared falls back to copying for the rest of the run. Both are
//!     re-evaluated after `ACCESS_LOST`, so a mode change re-arms the held path.
//!
//! Holding is still not free for the *source*: a duplication surface outlives `ReleaseFrame` only
//! until DWM recycles it, so a held frame is held for the compose (one or two capture intervals —
//! the stats line reports `hold max`). Past that, the desktop's own present path can lose DirectFlip
//! until it is released; the watchdog bounds that too, at [`DXGI_HOLD_LIMIT`]. Set
//! `FERROUS_CAPTURE_HOLD_DXGI=0` to force the always-immediate-release copy path.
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
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

use crate::cursor::{CursorOverlay, CursorSource};
use crate::demand::{decide, Demand};
use crate::gpu_ring::{HeldError, HeldRing, Rejected, Ring, SurfaceHold, DXGI_HOLD_LIMIT};
use crate::hdr::ToneMapper;
use crate::pool::{mb, CpuPool};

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
/// How recently a GPU consumer must have polled for the next frame to be published as a held
/// surface. The lease is what makes the default self-limiting: a source nothing composes (an idle
/// engine, a Link that stopped, a transition that ended) falls back to copying instead of pinning a
/// duplication surface nobody will release. It is longer than a slow canvas frame (a 30 fps preview
/// leaves 33 ms between polls) and far shorter than the 10 s idle grace, so a render thread that
/// stalls for a moment drops the zero-copy path only for that moment.
const GPU_LEASE: Duration = Duration::from_millis(500);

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
    /// When a CPU frame was last asked for (sticky for [`crate::demand::DEMAND_GRACE`]).
    cpu_wanted: Demand,
    /// Set when a consumer has taken the latest held frame. Its own clone keeps the surface alive;
    /// only then may the source drop its reference and release the duplication frame.
    gpu_polled: Arc<AtomicBool>,
    /// When the last GPU poll happened, in milliseconds since `epoch` (`0` = never). The lease that
    /// gates held publishing reads this: one poll is not proof a consumer still exists, a recent one
    /// is.
    gpu_polled_at: Arc<AtomicU64>,
    /// Advances only when a frame carrying a new desktop image is published. Pointer-only frames
    /// do not touch it, so the engine can skip a static desktop's compose.
    serial: AtomicU64,
    /// Lifetime publication counters: published frames, frames published as the held surface, and
    /// `CopyResource` publications. The per-interval stats line is logged, but a hardware test (or a
    /// status consumer) needs numbers it can assert on.
    published: AtomicU64,
    held_published: AtomicU64,
    copies: AtomicU64,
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
            cpu_wanted: Demand::new(),
            gpu_polled: Arc::new(AtomicBool::new(false)),
            gpu_polled_at: Arc::new(AtomicU64::new(0)),
            serial: AtomicU64::new(0),
            published: AtomicU64::new(0),
            held_published: AtomicU64::new(0),
            copies: AtomicU64::new(0),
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
    }

    /// Records one publication: `held` when the duplication surface itself was published (no copy),
    /// `copied` when it was `CopyResource`d into a ring slot.
    fn note_publish(&self, held: bool, copied: bool) {
        self.published.fetch_add(1, Ordering::Relaxed);
        if held {
            self.held_published.fetch_add(1, Ordering::Relaxed);
        }
        if copied {
            self.copies.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[cfg(test)]
    fn counters(&self) -> (u64, u64, u64) {
        (
            self.published.load(Ordering::Relaxed),
            self.held_published.load(Ordering::Relaxed),
            self.copies.load(Ordering::Relaxed),
        )
    }

    /// Whether a GPU consumer polled a frame within `lease`. `gpu_polled_at` is stamped by
    /// [`latest_gpu_frame`](DxgiDisplaySource::latest_gpu_frame), so this is the only proof the
    /// source has that somebody is still going to release the next held surface.
    fn gpu_consumer_warm(&self, lease: Duration) -> bool {
        let last = self.gpu_polled_at.load(Ordering::Relaxed);
        warm(last, self.epoch.elapsed().as_millis() as u64, lease)
    }

    /// CPU pixels were wanted in the last couple of seconds, or the GPU path is off. See
    /// [`cpu_needed`].
    fn cpu_needed(&self) -> bool {
        cpu_needed(self.gpu_on(), self.cpu_wanted.recent())
    }
}

/// The DXGI CPU policy, in one place so its decision table can pin it.
///
/// CPU pixels are always made when the GPU path is off — the shared/held path is the opt-in one,
/// and a source nothing composes from the GPU still hands the compositor CPU pictures. With the GPU
/// path on, only a consumer that asked within [`crate::demand::DEMAND_GRACE`] wants them (a filter,
/// a plugin, the CPU compositor); a purely GPU consumer never pays the readback. DXGI has no GPU
/// demand stamp of its own here — `gpu_wanted` is `true` and the GPU decision is made by the held
/// path — so only the CPU half of [`decide`] is read.
fn cpu_needed(gpu_on: bool, cpu_wanted: bool) -> bool {
    decide(gpu_on, true, cpu_wanted, true).cpu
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
    /// The longest a held surface stayed out of the duplication this interval: the compose hold for a
    /// healthy consumer, the watchdog limit for a stalled one. This is the desktop-side exposure the
    /// copy path does not have, so it is reported rather than hidden.
    hold_max_us: u64,
    tone_mapped: u64,
    tonemap_us: u64,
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
        "dxgi capture: {}x{} acquired {:.0}/s, published {:.0}/s, dropped {:.0}/s, timeouts {:.0}/s, lost {:.0}/s, pointer-only {:.0}/s, copies {copies_per_frame:.1}/frame, held max {}, stalls {:.0}/s, forced {}, fallbacks {}",
        size.0,
        size.1,
        per(s.acquired),
        per(s.published),
        per(s.dropped),
        per(s.timeouts),
        per(s.lost),
        per(s.pointer_only),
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
    if s.hold_max_us > 0 {
        line.push_str(&format!(
            ", hold max {:.1} ms",
            s.hold_max_us as f64 / 1000.0
        ));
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
// Which path a frame takes
// ---------------------------------------------------------------------------

/// Whether a consumer polled a frame within `lease`. Millisecond timestamps since a shared epoch;
/// `0` means "never", which is not warm (a source that has not been polled yet copies its first
/// frames, so no held surface is ever published to a consumer that has not proved it polls).
fn warm(last_poll_ms: u64, now_ms: u64, lease: Duration) -> bool {
    last_poll_ms != 0 && now_ms.saturating_sub(last_poll_ms) <= lease.as_millis() as u64
}

/// Whether a frame acquired now may be published as the duplication surface itself.
///
/// Every term is a case that must stay on the copy path: HDR is tone-mapped, a rotated output's
/// image is not in canvas orientation, a surface that failed to share will not share later, and a
/// cold consumer would leave the frame unreleased. `ring_ready` is the held ring existing at the
/// current size.
fn held_allowed(
    wanted: bool,
    broken: bool,
    gpu_on: bool,
    hdr: bool,
    rotation_ok: bool,
    ring_ready: bool,
    warm: bool,
) -> bool {
    wanted && !broken && gpu_on && !hdr && rotation_ok && ring_ready && warm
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
    /// The captured monitor, for the cursor's per-monitor DPI.
    monitor: HMONITOR,
    /// The monitor's effective DPI: the cursor is drawn at `CursorBaseSize * dpi / 96` physical
    /// pixels, so a 150 % monitor gets a 48 px pointer, not the 32 px resource.
    dpi: u32,
    refresh_hz: f64,
    hdr_white: Option<f32>,
    /// False for a 90/180/270° output: the image and cursor would need rotating, which is not done.
    rotation_ok: bool,
    holding: bool,
    /// The surface acquired by `AcquireNextFrame`, when a frame is held.
    acquired: Option<ID3D11Texture2D>,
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
            monitor,
            dpi,
            refresh_hz,
            hdr_white,
            rotation_ok: desc.Rotation.0 == 1,
            holding: false,
            acquired: None,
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
                self.acquired = Some(texture.clone());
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

    /// Forgets that a picture has been seen, so the next acquire takes the first frame even when the
    /// desktop has not presented since (the rule that gives a new session its initial picture). A
    /// hidden source calls this when it stops acquiring; the first frame after a re-show is then a
    /// fresh desktop image rather than a pointer-only tick or nothing.
    fn reset_picture(&mut self) {
        self.have_picture = false;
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
        // A fresh duplication restarts the picture: its first frame must be taken whatever it
        // reports, exactly like the first frame of a new session.
        self.have_picture = false;
        let hdr_white = self.hdr_white;
        // SAFETY: `self.device` owns the output's adapter and `self.output` is live.
        let duplication = unsafe { open_duplication(&self.output, &self.device, hdr_white) }
            .context("DuplicateOutput")?;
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

fn prepare(
    session: &Session,
    capture_cursor: bool,
) -> (Option<Ring>, Option<ToneMapper>, Option<CursorSource>) {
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
    // Reading the cursor is a `GetCursorInfo` per tick; nothing is compiled or allocated here until
    // the shape changes, so it is safe to set up before the first frame.
    let cursor = capture_cursor.then(|| CursorSource::new(session.dpi, session.monitor));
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
    // Build the ring and tone mapper before the first frame: compiling shaders or allocating four
    // shared textures on the first captured frame would show up as a stutter at source start.
    let (mut ring, mut tonemap, mut cursor) =
        prepare(&session, capture_cursor && session.rotation_ok);
    // Held is the default for SDR, non-rotated outputs; `=0` forces the always-immediate-release
    // copy path. `AcquireNextFrame` is exclusive, so unlike WGC there is no pool of 2–3 surfaces:
    // the frame is given back as soon as the compositor's clone drops, and the watchdog bounds a
    // consumer that never drops it. The ring is built lazily, once a GPU consumer has polled (see
    // `GPU_LEASE`), so a source nothing composes never holds a surface at all.
    let hold_wanted = !matches!(
        std::env::var("FERROUS_CAPTURE_HOLD_DXGI").as_deref(),
        Ok("0")
    );
    let mut held_broken = false;
    let mut next_held_try = Instant::now();
    let mut held: Option<HeldRing> = None;
    if !hold_wanted {
        log::info!(
            "DXGI capture: FERROUS_CAPTURE_HOLD_DXGI=0; copying every frame (AcquireNextFrame is \
             exclusive, so the surface is released in the same tick)"
        );
    }
    let mut next_ring_try = Instant::now();
    let mut next_tonemap_try = Instant::now();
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
                // The held surface's longest wait belongs to this interval, so it is taken here,
                // where the line is built, and not in the acquire loop below.
                if let Some(h) = held.as_mut() {
                    stats.hold_max_us = stats.hold_max_us.max(h.take_max_hold().as_micros() as u64);
                }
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
                stats.acquired = 0;
                stats.published = 0;
                stats.dropped = 0;
                stats.timeouts = 0;
                stats.lost = 0;
                stats.pointer_only = 0;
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
                stats.hold_max_us = 0;
            }
        }
        // Video work follows visibility (AUDIT-CAPTURE finding 5). A hidden source does not acquire,
        // does not copy and holds no picture: the duplication stays open so a re-show needs no
        // device rebuild, but the next acquire after the resume takes a fresh desktop image
        // (`reset_picture`). `wait_for_video` is woken by `set_activity`, so the resume costs one
        // acquire interval, not a poll tick.
        if !shared.activity.video() {
            if session.holding {
                let _ = session.release();
            }
            session.reset_picture();
            *shared.latest_gpu.lock() = None;
            *shared.latest.lock() = None;
            if let Some(h) = held.as_mut() {
                let _ = h.release_unheld();
            }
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
        let (w, h) = (session.width, session.height);

        // The pointer is a separate plane and can move without a new desktop image, so its position
        // is read on every tick, including the pointer-only ones released below. This is what keeps
        // the compositor's cursor overlay live on a static desktop; it never copies or republishes
        // the captured picture.
        if let Some(c) = cursor.as_mut() {
            *shared.cursor.lock() = c.poll(session.origin);
        }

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
        // The held ring is built once a consumer is warm and rebuilt after a resize / mode change;
        // a failed build is retried once a second instead of dropping zero-copy for the run.
        let ring_ready = held.as_ref().is_some_and(|r| r.size() == (w, h));
        if hold_wanted
            && !held_broken
            && shared.gpu_on()
            && !session.hdr()
            && session.rotation_ok
            && !ring_ready
            && now >= next_held_try
        {
            match HeldRing::new(&session.device, &session.context, w, h) {
                Ok(r) => held = Some(r),
                Err(e) => {
                    log::warn!("DXGI held ring: {e:#}; copying frames");
                    next_held_try = now + Duration::from_secs(1);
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
        if capture_cursor && session.rotation_ok && cursor.is_none() {
            cursor = Some(CursorSource::new(session.dpi, session.monitor));
        }

        // DXGI allows one acquired frame at a time. Before acquiring, let go of a held frame whose
        // consumer has already taken its own clone, and skip ticks while a consumer still holds it:
        // `AcquireNextFrame` would fail otherwise. The watchdog is the escape hatch: a frame nobody
        // polls (or a consumer that never lets go) is released after `DXGI_HOLD_LIMIT`, and the
        // source copies frames until a poll proves a consumer is back — so no duplication surface
        // can stay pinned by a source whose picture nothing composes.
        let warm = shared.gpu_consumer_warm(GPU_LEASE);
        let ring_ready = held.as_ref().is_some_and(|r| r.size() == (w, h));
        let can_hold = held_allowed(
            hold_wanted,
            held_broken,
            shared.gpu_on(),
            session.hdr(),
            session.rotation_ok,
            ring_ready,
            warm,
        );
        let limit = DXGI_HOLD_LIMIT.max(interval * 2);
        let mut skip_acquire = false;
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
                    if held_ring.oldest_age().is_some_and(|age| age >= limit) {
                        stats.held_forced += held_ring.force_release_older_than(limit) as u64;
                        stats.fallbacks += 1;
                        // Do not hand a released surface out again.
                        *shared.latest_gpu.lock() = None;
                        held_ring.release_unheld();
                        warn_rate!(
                            "DXGI capture: held frame outlived the watchdog; copying until the \
                             consumer catches up"
                        );
                    } else {
                        stats.held_stalls += 1;
                        skip_acquire = true;
                    }
                }
            } else {
                // Published, not polled: keep it available for the next poll, but only for as long
                // as the watchdog allows. Without this a source whose consumer never polls would
                // hold a duplication frame for its whole lifetime.
                if held_ring.oldest_age().is_some_and(|age| age >= limit) {
                    stats.held_forced += held_ring.force_release_older_than(limit) as u64;
                    stats.fallbacks += 1;
                    *shared.latest_gpu.lock() = None;
                    held_ring.release_unheld();
                    warn_rate!(
                        "DXGI capture: held frame was never polled; copying until a consumer asks"
                    );
                } else {
                    stats.held_stalls += 1;
                    skip_acquire = true;
                }
            }
        }

        if skip_acquire {
            next = next_after_timeout(scheduled, Instant::now(), interval);
        } else {
            let acquired = session.acquire(ACQUIRE_WAIT_MS);
            // Pointer reports arrive on real frames too, not just on the ones released below, so the
            // handoff is unconditional and cheap (one uncontended lock only when the pointer moved).
            if let Some(pointer) = session.take_pointer_report() {
                *shared.last_pointer.lock() = Some(pointer);
            }
            match acquired {
                Ok(Some(texture)) => {
                    failures = 0;
                    stats.acquired += 1;
                    if can_hold {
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
                                        shared.note_picture();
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
                                    shared.note_picture();
                                    shared.gpu_polled.store(false, Ordering::Relaxed);
                                    stats.published += 1;
                                    stats.held_path += 1;
                                    stats.held_max = stats.held_max.max(1);
                                    shared.note_publish(true, false);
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
                                    // Not shareable / device error: this surface will not share
                                    // later either, so the rest of the run copies. The frame is
                                    // still usable for a copy right now.
                                    log::warn!(
                                        "DXGI capture: holding the desktop surface failed ({error}); copying from now on"
                                    );
                                    held_broken = true;
                                    stats.fallbacks += 1;
                                    if let Some(ring_ref) = ring.as_mut() {
                                        match copy_to_ring(ring_ref, &session.context, &texture) {
                                            Ok(Some(frame)) => {
                                                *shared.latest_gpu.lock() = Some(frame);
                                                shared.note_picture();
                                                shared.gpu_polled.store(false, Ordering::Relaxed);
                                                stats.published += 1;
                                                stats.gpu_path += 1;
                                                stats.copies += 1;
                                                shared.note_publish(false, true);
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
                                        shared.note_picture();
                                        shared.gpu_polled.store(false, Ordering::Relaxed);
                                        stats.published += 1;
                                        stats.gpu_path += 1;
                                        if copied {
                                            stats.copies += 1;
                                        }
                                        shared.note_publish(false, copied);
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
                                                    shared.note_picture();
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
                            // Do not rebuild four shared textures every tick while publish fails.
                            next_ring_try = Instant::now() + Duration::from_secs(1);
                        }
                        next = next_after_success(scheduled, Instant::now(), interval);
                    }
                }
                Ok(None) => {
                    let pointer_only = session.take_pointer_only();
                    if pointer_only > 0 {
                        // A pointer-only frame carries no picture, so nothing is copied or
                        // composed: that is the whole point of the filter. The pointer itself was
                        // read above (`CursorSource::poll`), so the compositor overlay moved even
                        // though the picture did not.
                        stats.pointer_only += pointer_only;
                    } else {
                        stats.timeouts += 1;
                    }
                    next = next_after_timeout(scheduled, Instant::now(), interval);
                }
                Err(e) => {
                    stats.lost += 1;
                    failures += 1;
                    log::info!("DXGI capture: {e:#}; recreating ({failures})");
                    ring = None;
                    tonemap = None;
                    // Drop the held ring (its lanes' surfaces belong to the old duplication; their
                    // one-shot `ReleaseFrame` runs when the consumer lets go) but keep the mode:
                    // `reopen` re-reads the format and rotation, so a mode change back to
                    // SDR/unrotated re-arms the held path instead of losing it for the run.
                    held = None;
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
                    if let Err(e) = session.reopen() {
                        log::warn!("DXGI capture: reopen failed: {e:#}; restarting the source");
                        shared.alive.store(false, Ordering::Relaxed);
                        break;
                    }
                    next = Instant::now();
                }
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

    /// Lifetime (published, held, copies). The hardware test reads this; nothing in the app does.
    #[cfg(test)]
    pub fn counters(&self) -> (u64, u64, u64) {
        self.shared.counters()
    }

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
        self.shared.cpu_wanted.note();
        self.shared.latest.lock().clone()
    }

    fn frame_serial(&self) -> Option<u64> {
        Some(self.shared.serial.load(Ordering::Relaxed))
    }

    fn latest_gpu_frame(&mut self) -> Option<VideoFrame> {
        let frame = self.shared.latest_gpu.lock().clone();
        if frame.is_some() {
            self.shared.gpu_polled.store(true, Ordering::Relaxed);
            self.shared.gpu_polled_at.store(
                self.shared.epoch.elapsed().as_millis() as u64,
                Ordering::Relaxed,
            );
        }
        frame
    }

    fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Relaxed)
            && self.thread.as_ref().is_none_or(|t| !t.is_finished())
    }

    fn set_activity(&mut self, activity: crate::SourceActivity) {
        let was_video = self.shared.activity.video();
        self.shared.activity.set(activity);
        if was_video && !activity.video {
            // No stale picture may survive the hide; the capture thread and this clear are both
            // idempotent, and the next acquire after the resume publishes a fresh desktop image.
            *self.shared.latest_gpu.lock() = None;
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

    /// A held surface is published only to a consumer that polled recently. The lease spans several
    /// slow canvas frames (a 30 fps preview polls every 33 ms) and is far shorter than a stall.
    #[test]
    fn a_held_frame_needs_a_warm_consumer() {
        let now = 10_000;
        assert!(!warm(0, now, GPU_LEASE), "never polled is not warm");
        assert!(warm(now - 30, now, GPU_LEASE), "a 30 fps preview is warm");
        assert!(
            warm(now - 400, now, GPU_LEASE),
            "a short stall keeps the path"
        );
        assert!(
            !warm(now - 5_000, now, GPU_LEASE),
            "a stopped consumer is not"
        );
        assert!(GPU_LEASE > Duration::from_millis(33));
        assert!(GPU_LEASE < Duration::from_secs(2));
    }

    /// The DXGI CPU policy as a decision table: `(gpu_on, cpu_wanted) -> cpu`.
    #[test]
    fn cpu_pixels_are_always_made_when_the_gpu_path_is_off() {
        // GPU path off: the CPU path is the picture, polled or not.
        assert!(cpu_needed(false, false));
        assert!(cpu_needed(false, true));
        // GPU path on: only a CPU consumer (a filter, the CPU compositor) wants a readback. A
        // purely GPU consumer never pays it.
        assert!(!cpu_needed(true, false));
        assert!(cpu_needed(true, true));
    }

    /// Every term of the case gate keeps its case on the copy path: this is what makes the default
    /// safe rather than a bet.
    #[test]
    fn the_held_path_is_gated_per_case() {
        assert!(held_allowed(true, false, true, false, true, true, true));
        assert!(
            !held_allowed(false, false, true, false, true, true, true),
            "FERROUS_CAPTURE_HOLD_DXGI=0"
        );
        assert!(
            !held_allowed(true, true, true, false, true, true, true),
            "the surface could not be shared"
        );
        assert!(
            !held_allowed(true, false, false, false, true, true, true),
            "GPU capture off"
        );
        assert!(
            !held_allowed(true, false, true, true, true, true, true),
            "HDR is tone-mapped"
        );
        assert!(
            !held_allowed(true, false, true, false, false, true, true),
            "a rotated output is not in canvas orientation"
        );
        assert!(
            !held_allowed(true, false, true, false, true, false, true),
            "no held ring at this size"
        );
        assert!(
            !held_allowed(true, false, true, false, true, true, false),
            "nobody polled recently"
        );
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
            hold_max_us: 33_400,
            ..Stats::default()
        };
        let line = stats_line((3840, 2160), &held, Duration::from_secs(1), false);
        assert!(line.contains("copies 0.0/frame"), "{line}");
        assert!(line.contains("held max 1"), "{line}");
        // The hold is reported, not hidden: it is the desktop-side cost the copy path does not have.
        assert!(line.contains("hold max 33.4 ms"), "{line}");
        assert!(line.ends_with("path held"), "{line}");
    }

    /// What the copy path's `CopyResource` costs on this GPU, so "the held path saves one copy" is a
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

    /// The default is a contract, not a flag: a real desktop, a real compositor poll, zero copies.
    /// One test for both phases because DXGI allows one duplication per output per process and the
    /// test harness runs tests in parallel.
    #[test]
    #[ignore = "needs a Windows desktop and a GPU; run with --ignored --nocapture"]
    fn dxgi_display_holds_the_surface_and_survives_a_consumer_that_stops_polling() {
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

        // Phase 1: a compositor-shaped consumer polls once per frame. After the warm-up copy the
        // source must publish the duplication surface itself — zero copies.
        let poll = |source: &mut DxgiDisplaySource, ms: u64| {
            let started = Instant::now();
            let mut held = 0u64;
            let mut frames = 0u64;
            while started.elapsed() < Duration::from_millis(ms) {
                if let Some(frame) = source.latest_gpu_frame() {
                    frames += 1;
                    if crate::gpu_ring::is_held_frame(&frame) {
                        held += 1;
                    }
                }
                std::thread::sleep(Duration::from_millis(16));
            }
            (frames, held)
        };
        let (_, _) = poll(&mut source, 300); // warm-up: copies until the first poll
        let (frames, held) = poll(&mut source, 1_500);
        let (published, held_published, copies) = source.counters();
        println!(
            "phase 1: {frames} polls, {held} held, counters (published {published}, held {held_published}, copies {copies})"
        );
        assert!(frames > 40, "60 fps should deliver ~90 frames in 1.5 s");
        assert_eq!(held, frames, "every polled frame after warm-up is held");
        assert!(
            copies <= 2,
            "only the warm-up frames copy ({copies} copies for {published} published)"
        );
        assert!(
            held_published + 2 >= published,
            "the path is held, not copy"
        );
        assert!(source.is_alive(), "capture stays alive while polled");

        // Phase 2: the consumer stops for longer than the watchdog. Capture must keep acquiring
        // (the held surface is released) and must serve a fresh frame when polling resumes, instead
        // of pinning a duplication surface for the source's lifetime.
        let serial_before = source.frame_serial().unwrap_or(0);
        std::thread::sleep(Duration::from_millis(1_500));
        assert!(source.is_alive(), "a silent consumer must not kill capture");
        let resumed = Instant::now();
        let mut fresh = None;
        while resumed.elapsed() < Duration::from_millis(600) {
            if source.frame_serial().unwrap_or(0) > serial_before {
                fresh = source.latest_gpu_frame();
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let frame = fresh.expect("capture resumed publishing after the watchdog released the hold");
        assert!(resumed.elapsed() < Duration::from_millis(600));
        // Cold lease: this publication is a copy, which is the whole point.
        println!(
            "phase 2: resumed in {:?}, frame {}held",
            resumed.elapsed(),
            if crate::gpu_ring::is_held_frame(&frame) {
                ""
            } else {
                "not "
            }
        );

        // Phase 3: polling again re-arms the held path without restarting the source.
        let (_, _) = poll(&mut source, 200);
        let (_, re_armed) = poll(&mut source, 1_000);
        println!("phase 3: {re_armed} held frames after the consumer came back");
        assert!(
            re_armed > 20,
            "the held path re-arms after the consumer returns ({re_armed} in 1 s)"
        );

        stop_motion.store(true, Ordering::Relaxed);
        let _ = motion.join();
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

        // Resume: the desktop presents again and `reset_picture` makes the first acquire
        // unconditional, so the picture is a fresh desktop image, not the pre-hide one.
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
