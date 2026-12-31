//! Frame: the main window frame and render loop integration.
//!
//! This file implements the main window frame: render loop integration,
//! frame timing, and window updates. Agents working on the render loop
//! should read this first.
// Moved verbatim from app/mod.rs (APP-SPLIT-PLAN-2, commit 3).
use super::*;

static WINDOW_PACE: std::sync::OnceLock<std::sync::Weak<FramePace>> = std::sync::OnceLock::new();

pub(super) fn track_window_presents(pace: &Arc<FramePace>) {
    let _ = WINDOW_PACE.set(Arc::downgrade(pace));
}

pub(crate) fn note_window_present() {
    if let Some(pace) = WINDOW_PACE.get().and_then(std::sync::Weak::upgrade) {
        pace.window_presented();
    }
}

/// The window's frame cap, shared with the threads that wake the UI (the engine's preview
/// frames).
///
/// The cap used to be a `std::thread::sleep` on the UI thread at the start of every frame, which
/// held input, window resizes and shutdown back by up to a frame. It is now a deadline: a frame
/// that starts too soon asks egui to wake it again when the cap has elapsed instead of sleeping,
/// and the preview notifier asks for the time remaining on the window's frame budget.
pub(super) struct FramePace {
    /// Nanoseconds from `base` to the last frame that started (0 until the first).
    last: AtomicU64,
    /// Nanoseconds between the last two frames, for the UI-rate log line.
    frame_gap: AtomicU64,
    /// Actual root window presents, including picture-only repaints that skip the app's UI pass.
    last_present: AtomicU64,
    presents: AtomicU64,
    longest_present_gap: AtomicU64,
    /// `ui.max_fps`; 0 = the display rate (60).
    max_fps: AtomicU32,
    /// The preview publication serial the last drawn frame made available to egui.
    drawn_preview: AtomicU64,
    /// Which textures the last drawn frame shows them in (see `PreviewSerial::textures`).
    drawn_textures: AtomicU64,
    /// Whether the picture the preview shows can change on its own (a capture, media, browser,
    /// test pattern…). A still scene publishes new (identical) rings at the preview rate, so its
    /// serial alone is not a change signal; it is compared only while this is true.
    preview_live: AtomicBool,
    /// Nanoseconds of the last pointer poll scheduled.
    pointer_last: AtomicU64,
    /// The last pass's pointer state, read by the pointer-move hook.
    pointer_down: AtomicBool,
    pointer_tracking: AtomicBool,
    /// Whether the hovered widget set changed in the last pass (diagnostics and the pure decision).
    pointer_hover: AtomicBool,
    base: Instant,
}

/// The shortest wait `FramePace` will ask for.
///
/// It used to be 1 ms, which turned an overrun into a spin: a frame that took longer than its
/// interval scheduled the next one "already due" and went straight back round. 4 ms keeps the clock
/// from asking faster than 250 Hz while leaving room for a genuinely fast frame.
pub(super) const MIN_WAKE: Duration = Duration::from_millis(4);

/// A preview publisher already has its own cadence. Wait only for the remainder of the window's
/// frame budget. A small tolerance keeps sub-millisecond jitter from missing a display refresh
/// when the preview and the window run at the same rate.
fn picture_delay(interval: Duration, since_present: Duration) -> Duration {
    let remaining = interval.saturating_sub(since_present);
    if remaining <= Duration::from_millis(1) {
        Duration::ZERO
    } else {
        remaining
    }
}

#[test]
fn an_animation_keeps_to_the_window_frame_rate() {
    let pace = FramePace::new();
    let fps = |p: &FramePace| (1.0 / p.repaint_floor().as_secs_f64()).round() as u32;
    assert_eq!(fps(&pace), 120, "Automatic");
    for cap in [30, 60, 120, 144, 240] {
        pace.set_max_fps(cap);
        assert_eq!(fps(&pace), cap);
    }
    // A drag still follows the display, as before.
    pace.set_pointer_state(true, false);
    assert_eq!(pace.repaint_floor(), MIN_WAKE);
}

/// A window whose presents never wait for the display, with something in it that is always moving:
/// how many passes a second it draws, and how much time the animation believes went by.
#[cfg(test)]
fn passes_in_a_second(floor: Duration) -> (u32, f32) {
    let ctx = egui::Context::default();
    ctx.set_repaint_floor(floor);
    let due = Arc::new(parking_lot::Mutex::new(Some(Instant::now())));
    let wake = due.clone();
    ctx.set_request_repaint_callback(move |info| {
        let at = Instant::now() + info.delay;
        let mut due = wake.lock();
        *due = Some(due.map_or(at, |d| d.min(at)));
    });
    let start = Instant::now();
    let (mut passes, mut believed) = (0, 0.0);
    while start.elapsed() < Duration::from_secs(1) {
        if !due.lock().is_some_and(|d| d <= Instant::now()) {
            std::thread::sleep(Duration::from_micros(100));
            continue;
        }
        *due.lock() = None;
        let input = egui::RawInput {
            time: Some(start.elapsed().as_secs_f64()),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            believed += ui.input(|i| i.stable_dt);
            ui.ctx().request_repaint();
        });
        out.textures_delta.clear();
        passes += 1;
    }
    (passes, believed)
}

#[test]
fn an_animation_cannot_outrun_the_cap() {
    let (free, _) = passes_in_a_second(Duration::ZERO);
    let (capped, believed) = passes_in_a_second(Duration::from_secs(1) / 120);
    assert!(free > 400, "nothing held it back before: {free}");
    assert!((40..=125).contains(&capped), "{capped} passes at 120");
    // Animations step by the time that really passed, not by egui's guess of a 60th.
    assert!((0.8..1.2).contains(&believed), "{believed} s in one second");
    eprintln!("PASSES {free} -> {capped}, {believed} s");
}

#[test]
fn preview_repaints_are_paced_from_the_previous_window_present() {
    let interval = Duration::from_micros(16_667);
    assert_eq!(picture_delay(interval, Duration::MAX), Duration::ZERO);
    assert_eq!(picture_delay(interval, interval), Duration::ZERO);
    assert_eq!(
        picture_delay(interval, Duration::from_micros(16_100)),
        Duration::ZERO
    );
    assert_eq!(
        picture_delay(interval, Duration::from_millis(5)),
        Duration::from_micros(11_667)
    );
}

/// The rate `frame_interval` describes when `max_fps` is 0 (uncapped): the display rate.
pub(super) const UNCAPPED_FPS: u32 = 60;

/// The slowest a still window samples the pointer while it keeps moving, in milliseconds.
///
/// Pointer motion cannot be hit-tested against the last pass's widgets from the window thread
/// (the new position only reaches egui with the next frame), so a moving pointer is sampled: one
/// frame per 50 ms (20 Hz) keeps hover entry under a frame on a 240 Hz display while costing far
/// less than the frame-cap repaint. Hover *animations* and tooltip deadlines request their own
/// frames from egui.
pub(super) const POINTER_POLL_MS: u64 = 50;

/// If the window already draws faster than this, a pointer move adds no frame: the frames that
/// are coming sample the pointer anyway (a live preview at 30 fps, a hover animation, a drag, a
/// visible Eric at 60 fps). It sits just below the poll (40 ms = 25 Hz) so the poll's own 50 ms
/// frames do not suppress the next poll; at the old 10 Hz poll it was 75 ms, and keeping that
/// value at 20 Hz would let one frame stop every later poll.
pub(super) const POINTER_SUPPRESS_MS: u64 = POINTER_POLL_MS - 10;

/// Eric's card tracks the cursor with its pupils; while it is visible and nothing else draws,
/// sample at 20 Hz. Decorative motion, capped on purpose (the same rate as the poll).
pub(super) const POINTER_TRACK_MS: u64 = 50;

/// What one pointer move asks the frame clock for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PointerNeed {
    /// The pointer is sampled by a frame that is already coming (or by one due sooner than the
    /// poll): this move cannot change that frame, so it asks for nothing.
    None,
    /// Draw no sooner than this many milliseconds (the poll / the cursor tracker).
    After(u64),
    /// Draw at the window's cap: a drag, or the poll deadline already being due.
    Now,
}

/// Whether a pointer move needs a frame.
///
/// The inputs are the last pass's state, not the new position: egui only sees the new position in
/// the next frame, so a per-move hit test is not available here. A hover-set change therefore
/// rides the next sampled frame (it does not escalate the rate — chasing every widget crossing
/// would recreate the 30-60 Hz repaint this exists to stop); `hover_changed` is passed for the
/// decision's diagnostics and the tests. A drag is immediate; a visible cursor tracker gets 20 Hz;
/// otherwise the window polls at 20 Hz unless its **last** frame started less than 40 ms ago (a
/// live preview, a hover animation, Eric) — that frame already sampled the pointer and the next
/// one is close behind. A still window's last frame is old, so it falls through to the poll.
///
/// A tooltip's deadline needs no input here: egui schedules it itself
/// (`containers/tooltip.rs`, `request_repaint_after_secs(time_til_tooltip)`), so the tooltip frame
/// is already requested at the moment it is due and our `After` cannot move it later (egui keeps
/// the earliest request).
pub(super) fn pointer_need(
    hover_changed: bool,
    dragging: bool,
    tracking: bool,
    since_frame: Duration,
    poll_wait: Duration,
) -> PointerNeed {
    if dragging {
        return PointerNeed::Now;
    }
    if tracking && since_frame >= Duration::from_millis(POINTER_TRACK_MS) {
        return PointerNeed::After(POINTER_TRACK_MS);
    }
    // A frame started less than 40 ms ago: a live preview (30 fps), a hover animation or Eric's
    // 60 fps frames are delivering the pointer. A still window's last frame is older and falls
    // through. This must be "time since the last frame", not the historic frame gap: with the gap,
    // one fast pair of frames (startup, a tooltip) suppressed the poll until something else drew,
    // which is exactly the 2-3 redraws/s a real sweep measured before this fix.
    if since_frame < Duration::from_millis(POINTER_SUPPRESS_MS) {
        return PointerNeed::None;
    }
    // A hover change is drawn by the poll frame that samples it; it never asks for an extra one.
    let _ = hover_changed;
    if poll_wait.is_zero() {
        PointerNeed::Now
    } else {
        PointerNeed::After(poll_wait.as_millis().min(u64::MAX as u128) as u64)
    }
}

impl FramePace {
    pub(super) fn new() -> Self {
        Self {
            last: AtomicU64::new(0),
            frame_gap: AtomicU64::new(0),
            last_present: AtomicU64::new(0),
            presents: AtomicU64::new(0),
            longest_present_gap: AtomicU64::new(0),
            max_fps: AtomicU32::new(0),
            drawn_preview: AtomicU64::new(0),
            drawn_textures: AtomicU64::new(0),
            preview_live: AtomicBool::new(false),
            pointer_last: AtomicU64::new(0),
            pointer_down: AtomicBool::new(false),
            pointer_tracking: AtomicBool::new(false),
            pointer_hover: AtomicBool::new(false),
            base: Instant::now(),
        }
    }

    pub(super) fn set_max_fps(&self, max_fps: u32) {
        self.max_fps.store(max_fps, Ordering::Relaxed);
    }

    /// One frame at the current cap. Uncapped means the display rate, not "as fast as possible":
    /// a 0 here used to be a 1 ms interval, which made the preview notifier an unthrottled loop.
    pub(super) fn frame_interval(&self) -> Duration {
        let max_fps = self.max_fps.load(Ordering::Relaxed);
        let fps = if max_fps == 0 { UNCAPPED_FPS } else { max_fps };
        Duration::from_secs_f64(1.0 / f64::from(fps))
    }

    /// One frame while something is being dragged: as often as the display shows one. The window
    /// is presented in step with the display, so asking sooner than it can show costs nothing more.
    /// Somebody who capped the window under 60 did it to save power, and keeps the cap.
    pub(super) fn drag_interval(&self) -> Duration {
        match self.max_fps.load(Ordering::Relaxed) {
            1..60 => self.frame_interval(),
            _ => MIN_WAKE,
        }
    }

    /// The shortest time between two frames an animation may ask for. The cap only governed the
    /// preview: everything that moves asked egui for "the next frame" and left the pace to the
    /// display, and on a PC where presenting did not wait a busy TikTok chat drew 500 to 670 a
    /// second. A window on Automatic may still animate at up to 120.
    pub(super) fn repaint_floor(&self) -> Duration {
        if self.pointer_down.load(Ordering::Relaxed) {
            return self.drag_interval();
        }
        match self.max_fps.load(Ordering::Relaxed) {
            0 => Duration::from_secs(1) / 120,
            _ => self.frame_interval(),
        }
    }

    /// Records the frame that is starting.
    pub(super) fn present(&self) {
        let now = self.now_nanos();
        let prev = self.last.swap(now, Ordering::Relaxed);
        if prev != 0 {
            self.frame_gap
                .store(now.saturating_sub(prev), Ordering::Relaxed);
        }
    }

    /// The measured gap between the last two frames, for the UI-rate log line.
    pub(super) fn frame_gap(&self) -> Duration {
        Duration::from_nanos(self.frame_gap.load(Ordering::Relaxed))
    }

    fn window_presented(&self) {
        let now = self.now_nanos();
        let last = self.last_present.swap(now, Ordering::Relaxed);
        self.presents.fetch_add(1, Ordering::Relaxed);
        if last != 0 {
            self.longest_present_gap
                .fetch_max(now.saturating_sub(last), Ordering::Relaxed);
        }
    }

    pub(super) fn present_samples(&self) -> (u64, Duration) {
        (
            self.presents.swap(0, Ordering::Relaxed),
            Duration::from_nanos(self.longest_present_gap.swap(0, Ordering::Relaxed)),
        )
    }

    /// Time since the frame that is currently being drawn started (`Duration::MAX` before the
    /// first frame). The pointer hook uses this, not [`Self::frame_gap`]: a still window must poll
    /// even if some earlier pair of frames happened to land 16 ms apart.
    pub(super) fn since_last_frame(&self) -> Duration {
        let last = self.last.load(Ordering::Relaxed);
        if last == 0 {
            Duration::MAX
        } else {
            Duration::from_nanos(self.now_nanos().saturating_sub(last))
        }
    }

    /// The preview publication serial the last drawn frame made available to egui.
    pub(super) fn drawn_preview(&self) -> u64 {
        self.drawn_preview.load(Ordering::Relaxed)
    }

    pub(super) fn mark_preview_drawn(&self, serial: u64, textures: u64) {
        self.drawn_textures.store(textures, Ordering::Relaxed);
        self.drawn_preview.store(serial, Ordering::Relaxed);
    }

    pub(super) fn preview_live(&self) -> bool {
        self.preview_live.load(Ordering::Relaxed)
    }

    pub(super) fn set_preview_live(&self, live: bool) {
        self.preview_live.store(live, Ordering::Relaxed);
    }

    /// Nanoseconds since this pace was created.
    pub(super) fn now_nanos(&self) -> u64 {
        self.base.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
    }

    /// Asks for the next frame no sooner than `interval` from **now**.
    ///
    /// Anchoring the deadline to the start of the frame that is already over (`due = last +
    /// interval`) turned every slow frame into a 1 ms spin: the deadline had passed, so the next
    /// frame was requested immediately and the rate became "as fast as this machine presents".
    /// A rate asked from now cannot be pulled forward by a frame that overran. Callers in the same
    /// pass still coalesce, because egui keeps the *minimum* of every request.
    pub(super) fn wake_in(&self, ctx: &egui::Context, interval: Duration) {
        ctx.request_repaint_after(interval.max(MIN_WAKE));
    }

    /// Wakes the UI as soon as the cap allows (preview frames arrive through this).
    pub(super) fn wake(&self, ctx: &egui::Context) {
        self.wake_in(ctx, self.frame_interval());
    }

    /// A preview picture arrived. When it is in a texture the window already shows, painting the
    /// window again is enough; the interface around it is neither laid out nor drawn anew.
    pub(super) fn picture(&self, ctx: &egui::Context, textures: u64) {
        let last = self.last_present.load(Ordering::Relaxed);
        let since_present = if last == 0 {
            Duration::MAX
        } else {
            Duration::from_nanos(self.now_nanos().saturating_sub(last))
        };
        let delay = picture_delay(self.frame_interval(), since_present);
        if textures == self.drawn_textures.load(Ordering::Relaxed) {
            ctx.request_picture_repaint(delay);
        } else {
            // A zero-delay ordinary egui request schedules a second pass too. The upload only
            // needs one, even when it is ready to paint immediately.
            ctx.request_repaint_after(delay.max(Duration::from_millis(1)));
        }
    }

    /// One pointer move: schedule a frame only when the next frame would not otherwise sample the
    /// pointer. See [`pointer_need`].
    pub(super) fn pointer_move(&self, ctx: &egui::Context) {
        let now = self.now_nanos();
        let since_poll =
            Duration::from_nanos(now.saturating_sub(self.pointer_last.load(Ordering::Relaxed)));
        let poll_wait = Duration::from_millis(POINTER_POLL_MS).saturating_sub(since_poll);
        let need = pointer_need(
            self.pointer_hover.load(Ordering::Relaxed),
            self.pointer_down.load(Ordering::Relaxed),
            self.pointer_tracking.load(Ordering::Relaxed),
            self.since_last_frame(),
            poll_wait,
        );
        match need {
            PointerNeed::None => {}
            PointerNeed::Now => {
                self.pointer_last.store(now, Ordering::Relaxed);
                if self.pointer_down.load(Ordering::Relaxed) {
                    self.wake_in(ctx, self.drag_interval());
                } else {
                    self.wake(ctx);
                }
            }
            PointerNeed::After(ms) => {
                self.pointer_last.store(now, Ordering::Relaxed);
                self.wake_in(ctx, Duration::from_millis(ms));
            }
        }
    }

    /// Records the last pass's pointer state for [`Self::pointer_move`].
    pub(super) fn set_pointer_state(&self, down: bool, tracking: bool) {
        self.pointer_down.store(down, Ordering::Relaxed);
        self.pointer_tracking.store(tracking, Ordering::Relaxed);
    }

    /// Records whether the hovered widget set changed in the last pass.
    pub(super) fn set_pointer_hover(&self, changed: bool) {
        self.pointer_hover.store(changed, Ordering::Relaxed);
    }
}
