use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, Layout, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use ferrous_capture::{MonitorInfo, WindowInfo};
use ferrous_core::{
    HotkeyAction, OutputMode, SceneCollection, Settings, SourceConfig, TextAlign, Transform,
    TransitionDirection, TransitionKind,
};
use ferrous_engine::{Engine, EngineEvent};

use crate::icons::{self, Icon};
use crate::settings_ui::{self, ProbeState, SettingsAction, SettingsWindow, SharedProbe};
use crate::theme;
use crate::widgets::{self, fmt_duration, Tone};

mod commands;
mod controls;
mod dialogs;
mod multiview;
mod preview;
mod scenes;
mod sources;
mod status;

use controls::StartKind;
use preview::{
    gpu_preview_override, layout_for_mode_change, needs_preview_repaint, register_window_preview,
    set_canvas_layout, share_window_device, Drag,
};
use scenes::{Place, Rename};
use status::status_pill;

/// GoXLR detection backs off to a slow probe after this many misses in a row (a minute).
const GOXLR_MISSES_BEFORE_BACKOFF: u32 = 20;

/// The shortest a vertical mixer strip card may be. `mixer::strip` shrinks its
/// rack to whatever height it is given; below this the name, the readout and the
/// M/S row start to collide. A card must never be *taller* than the dock body it
/// is drawn in, or the dock clips its bottom (the `0.0 dB` readout) first.
const MIXER_STRIP_MIN_H: f32 = 108.0;

/// The widest a vertical mixer strip card is allowed to grow when the dock has
/// room to spare. Past this the card is mostly air (the fader, scale and meter
/// columns are fixed), so the extra width goes to the margins and the group is
/// centred instead.
const MIXER_STRIP_MAX_W: f32 = 140.0;

/// How a row of vertical mixer strips divides `available`:
/// `(card_width, leading_space)`.
///
/// Every card gets an equal share of what the headers and gaps leave, clamped to
/// `mixer::STRIP_MIN_W`..`MIXER_STRIP_MAX_W`; whatever is left over is split
/// evenly, so a dock wider than the cards need shows the group **centred**
/// rather than packed against the left edge (which read as an unfinished layout).
/// A dock too narrow for the floor returns the floor and no lead, and the
/// horizontal scroll bar takes over.
///
/// `headers_w` is the summed width of the group headers in the row and `slots`
/// the number of elements (headers + cards) that take a `SPACE_XS` gap between
/// them.
fn mixer_strip_row(available: f32, strips: usize, headers_w: f32, slots: usize) -> (f32, f32) {
    if strips == 0 || !available.is_finite() {
        return (0.0, 0.0);
    }
    let gaps = slots.saturating_sub(1) as f32 * theme::SPACE_XS;
    let room = (available - headers_w - gaps).max(0.0);
    let share = room / strips as f32;
    let card = if share > crate::mixer::STRIP_MAX_W {
        // Room to spare: let the card grow past the strip's own maximum (the
        // fader, scale and meter columns then sit in more air), but not past the
        // cap - beyond that the extra width is just margin between cards.
        share.min(MIXER_STRIP_MAX_W)
    } else {
        // Inside the strip's own range, let the mixer normalise it (its floor and
        // its maximum are its business).
        crate::mixer::strip_width(share)
    };
    let used = card * strips as f32 + headers_w + gaps;
    (card, ((available - used) / 2.0).max(0.0))
}

/// The window's frame cap, shared with the threads that wake the UI (the engine's preview
/// frames).
///
/// The cap used to be a `std::thread::sleep` on the UI thread at the start of every frame, which
/// held input, window resizes and shutdown back by up to a frame. It is now a deadline: a frame
/// that starts too soon asks egui to wake it again when the cap has elapsed instead of sleeping,
/// and the preview notifier asks for that delayed repaint rather than an immediate one, so
/// background frames can't redraw the window faster than `max_fps`.
struct FramePace {
    /// Nanoseconds from `base` to the last frame that started (0 until the first).
    last: AtomicU64,
    /// Nanoseconds between the last two frames, for the UI-rate log line.
    frame_gap: AtomicU64,
    /// `ui.max_fps`; 0 = the display rate (60).
    max_fps: AtomicU32,
    /// The preview publication serial the last drawn frame made available to egui.
    drawn_preview: AtomicU64,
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
const MIN_WAKE: Duration = Duration::from_millis(4);

/// The rate `frame_interval` describes when `max_fps` is 0 (uncapped): the display rate.
const UNCAPPED_FPS: u32 = 60;

/// The slowest a still window samples the pointer while it keeps moving, in milliseconds.
///
/// Pointer motion cannot be hit-tested against the last pass's widgets from the window thread
/// (the new position only reaches egui with the next frame), so a moving pointer is sampled: one
/// frame per 50 ms (20 Hz) keeps hover entry under a frame on a 240 Hz display while costing far
/// less than the frame-cap repaint. Hover *animations* and tooltip deadlines request their own
/// frames from egui.
const POINTER_POLL_MS: u64 = 50;

/// If the window already draws faster than this, a pointer move adds no frame: the frames that
/// are coming sample the pointer anyway (a live preview at 30 fps, a hover animation, a drag, a
/// visible Eric at 60 fps). It sits just below the poll (40 ms = 25 Hz) so the poll's own 50 ms
/// frames do not suppress the next poll; at the old 10 Hz poll it was 75 ms, and keeping that
/// value at 20 Hz would let one frame stop every later poll.
const POINTER_SUPPRESS_MS: u64 = POINTER_POLL_MS - 10;

/// Eric's card tracks the cursor with its pupils; while it is visible and nothing else draws,
/// sample at 20 Hz. Decorative motion, capped on purpose (the same rate as the poll).
const POINTER_TRACK_MS: u64 = 50;

/// What one pointer move asks the frame clock for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerNeed {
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
fn pointer_need(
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
    fn new() -> Self {
        Self {
            last: AtomicU64::new(0),
            frame_gap: AtomicU64::new(0),
            max_fps: AtomicU32::new(0),
            drawn_preview: AtomicU64::new(0),
            preview_live: AtomicBool::new(false),
            pointer_last: AtomicU64::new(0),
            pointer_down: AtomicBool::new(false),
            pointer_tracking: AtomicBool::new(false),
            pointer_hover: AtomicBool::new(false),
            base: Instant::now(),
        }
    }

    fn set_max_fps(&self, max_fps: u32) {
        self.max_fps.store(max_fps, Ordering::Relaxed);
    }

    /// One frame at the current cap. Uncapped means the display rate, not "as fast as possible":
    /// a 0 here used to be a 1 ms interval, which made the preview notifier an unthrottled loop.
    fn frame_interval(&self) -> Duration {
        let max_fps = self.max_fps.load(Ordering::Relaxed);
        let fps = if max_fps == 0 { UNCAPPED_FPS } else { max_fps };
        Duration::from_secs_f64(1.0 / f64::from(fps))
    }

    /// Records the frame that is starting.
    fn present(&self) {
        let now = self.now_nanos();
        let prev = self.last.swap(now, Ordering::Relaxed);
        if prev != 0 {
            self.frame_gap
                .store(now.saturating_sub(prev), Ordering::Relaxed);
        }
    }

    /// The measured gap between the last two frames, for the UI-rate log line.
    fn frame_gap(&self) -> Duration {
        Duration::from_nanos(self.frame_gap.load(Ordering::Relaxed))
    }

    /// Time since the frame that is currently being drawn started (`Duration::MAX` before the
    /// first frame). The pointer hook uses this, not [`Self::frame_gap`]: a still window must poll
    /// even if some earlier pair of frames happened to land 16 ms apart.
    fn since_last_frame(&self) -> Duration {
        let last = self.last.load(Ordering::Relaxed);
        if last == 0 {
            Duration::MAX
        } else {
            Duration::from_nanos(self.now_nanos().saturating_sub(last))
        }
    }

    /// The preview publication serial the last drawn frame made available to egui.
    fn drawn_preview(&self) -> u64 {
        self.drawn_preview.load(Ordering::Relaxed)
    }

    fn mark_preview_drawn(&self, serial: u64) {
        self.drawn_preview.store(serial, Ordering::Relaxed);
    }

    fn preview_live(&self) -> bool {
        self.preview_live.load(Ordering::Relaxed)
    }

    fn set_preview_live(&self, live: bool) {
        self.preview_live.store(live, Ordering::Relaxed);
    }

    /// Nanoseconds since this pace was created.
    fn now_nanos(&self) -> u64 {
        self.base.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
    }

    /// Asks for the next frame no sooner than `interval` from **now**.
    ///
    /// Anchoring the deadline to the start of the frame that is already over (`due = last +
    /// interval`) turned every slow frame into a 1 ms spin: the deadline had passed, so the next
    /// frame was requested immediately and the rate became "as fast as this machine presents".
    /// A rate asked from now cannot be pulled forward by a frame that overran. Callers in the same
    /// pass still coalesce, because egui keeps the *minimum* of every request.
    fn wake_in(&self, ctx: &egui::Context, interval: Duration) {
        ctx.request_repaint_after(interval.max(MIN_WAKE));
    }

    /// Wakes the UI as soon as the cap allows (preview frames arrive through this).
    fn wake(&self, ctx: &egui::Context) {
        self.wake_in(ctx, self.frame_interval());
    }

    /// One pointer move: schedule a frame only when the next frame would not otherwise sample the
    /// pointer. See [`pointer_need`].
    fn pointer_move(&self, ctx: &egui::Context) {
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
                self.wake(ctx);
            }
            PointerNeed::After(ms) => {
                self.pointer_last.store(now, Ordering::Relaxed);
                self.wake_in(ctx, Duration::from_millis(ms));
            }
        }
    }

    /// Records the last pass's pointer state for [`Self::pointer_move`].
    fn set_pointer_state(&self, down: bool, tracking: bool) {
        self.pointer_down.store(down, Ordering::Relaxed);
        self.pointer_tracking.store(tracking, Ordering::Relaxed);
    }

    /// Records whether the hovered widget set changed in the last pass.
    fn set_pointer_hover(&self, changed: bool) {
        self.pointer_hover.store(changed, Ordering::Relaxed);
    }
}

struct Toast {
    text: String,
    /// The raw message, when `text` is a plain-language version of it.
    detail: Option<String>,
    error: bool,
    action: Option<ToastAction>,
    at: Instant,
}

/// A button on a toast.
#[derive(Clone, PartialEq)]
enum ToastAction {
    Undo,
    Fix(crate::preflight::Fix),
    Open { label: String, url: String },
}

/// What one drained global-hotkey event asks the shell to do.
#[derive(Clone, Debug, PartialEq)]
enum HotkeyEvent {
    Perform(HotkeyAction),
    /// A Soundboard "Hold" pad's key came up.
    Release(String),
}

/// The action for one queued hotkey edge: press performs, a pad's release
/// releases it, every other release is ignored.
fn hotkey_event(action: &HotkeyAction, pressed: bool) -> Option<HotkeyEvent> {
    match (action, pressed) {
        (HotkeyAction::PlaySound { pad }, false) => Some(HotkeyEvent::Release(pad.clone())),
        (_, true) => Some(HotkeyEvent::Perform(action.clone())),
        (_, false) => None,
    }
}

pub struct FerrousApp {
    pub(crate) engine: Engine,
    pub(crate) settings: Settings,
    /// `settings` as last written to the active profile, so the autosave can skip unchanged writes.
    saved_settings: Option<String>,
    pub(crate) scenes: SceneCollection,
    saved_scenes: SceneCollection,
    history: crate::history::History,
    last_scene_save: Instant,
    ui_rate: Option<(Instant, u64)>,
    /// The window's FPS cap, shared with the engine's preview frames (see [`FramePace`]).
    pace: Arc<FramePace>,
    /// Whether the Stats/Performance docks are open (the system monitor samples only then).
    sysmon_active: bool,
    selected: Option<u64>,
    /// Which canvas the Sources list's eye/transform commands edit (the Preview dock follows it).
    /// The output mode's primary at launch, and only where a canvas exists; see
    /// [`FerrousApp::editing_vertical`].
    edit_vertical: bool,
    /// Last frame's content size, for layout decisions that need room (the `Both` split).
    viewport: Vec2,
    /// A mode applied while an output was live: that output keeps the canvas it started on, so the
    /// mode is for the next start. The status bar warns while this is set; a change back to the
    /// running mode clears it.
    output_mode_deferred: Option<OutputMode>,
    /// A canvas layout owed by a mode change. The switch runs inside the dock tree, which is moved
    /// out for the `DockArea` show; the change is applied right after the tree is back, so it edits
    /// the live tree and takes effect on the next frame.
    pending_canvas_layout: Option<Vec<crate::layout::Dock>>,
    preview_tex: Option<TextureHandle>,
    preview_serial: u64,
    /// The window's GPU state (eframe's), for showing the compositor's preview texture directly.
    render_state: Option<eframe::egui_wgpu::RenderState>,
    /// The shell's own UI-pass GPU cost (see [`crate::gpu_probe`]), reported to the engine's perf
    /// log while a stats consumer is watching.
    ui_gpu: crate::gpu_probe::UiGpuProbe,
    /// The compositor's preview texture registered with egui: (generation, id).
    window_preview: Option<(u64, egui::TextureId)>,
    /// The same for the vertical canvas.
    window_vertical: Option<(u64, egui::TextureId)>,
    /// The same for the Multiview tile sheet (BGRA8; the dock samples it with a uv per cell).
    window_multiview: Option<(u64, egui::TextureId)>,
    /// The live Multiview dock: its tile config and the request it has applied.
    multiview_dock: crate::docks::multiview::MultiviewDock,
    /// Program-preview pictures uploaded to egui since launch (updates, bytes) and the sample point
    /// for the rate line. Both stay flat while the preview comes from the compositor's texture.
    preview_uploads: (u64, u64),
    preview_rate: Option<(u64, u64)>,
    settings_win: SettingsWindow,
    probe: SharedProbe,
    toasts: Vec<Toast>,
    update_check: crate::update::Checker,
    drag: Option<Drag>,
    /// The transient placement `sync_drag_override` last published: (vertical, item). Kept so the
    /// end of a gesture can take exactly that entry away again; the engine also expires it.
    drag_override: Option<(bool, u64)>,
    rename: Option<Rename>,
    /// The audio mixer channel being renamed (its id) and the name being typed.
    mixer_rename: Option<(String, String)>,
    /// Source right-click Copy / Copy Filters.
    clip_item: Option<ferrous_core::SceneItem>,
    clip_filters: Option<(
        ferrous_core::filters::VideoFilters,
        ferrous_core::filters::AudioFilters,
    )>,
    /// The item shown in the source projector window, and its latest picture.
    source_projector: Option<u64>,
    source_tex: Option<(u64, TextureHandle)>,
    /// A source screenshot waiting for the engine's picture: item and when it was asked for.
    pending_shot: Option<(u64, std::time::Instant)>,
    /// "Resize output (source size)" waiting for confirmation: the new canvas size.
    confirm_resize: Option<(u32, u32)>,
    pending_fit: HashSet<u64>,
    add_source: crate::add_source::State,
    /// Help → Report a problem (see `crate::report`).
    report: crate::report::State,
    monitors: Vec<MonitorInfo>,
    /// Monitor and GoXLR enumeration wait until the shell has painted once: neither is needed to
    /// draw the window, and both can block on a sleeping display or a slow audio driver.
    startup_scan_done: bool,
    /// Update passes seen; used only to defer that first-frame work.
    frames_seen: u64,
    windows: Vec<WindowInfo>,
    video_devices: Vec<String>,
    dshow_audio_devices: Vec<String>,
    /// Mixer channel whose advanced properties window is open.
    audio_props: Option<String>,
    /// Sources whose Properties / Filters windows are open (right-click menu).
    props_win: Option<u64>,
    filters_win: Option<u64>,
    audio_apps: Vec<String>,
    hotkeys: crate::hotkeys::Hotkeys,
    smooth: crate::docks::Smooth,
    setup_dismissed: bool,
    perf_state: crate::docks::PerfState,
    /// Animated meter/fader state per mixer channel.
    strips: HashMap<String, crate::mixer::Strip>,
    /// The mixer meters' edge wake: a settled meter asks for no frame at all, and this wakes one
    /// when audio starts again (see `mixer::MeterWake`).
    meter_wake: Arc<crate::mixer::MeterWake>,
    /// The frame on which `mixer_dock` last drew, and whether its meters moved then. Both feed the
    /// `MeterMode` above; a frame the dock did not draw leaves it `Off`.
    meter_drawn: Option<u64>,
    meter_moving: bool,
    /// The shortest slow-tick wake a widget asked for this frame; `None` when nothing dynamic is
    /// on screen. The mixer meters keep their own paced wake (see `mixer_dock`).
    tick_wait: Option<Duration>,
    /// The modular dock layout (every card is a dock).
    layout: crate::layout::Layout,
    /// The (narrow, simple) shape the built-in layout was last built for (`None` = never). A change
    /// of either reflows it: a width class change, or Simple↔Advanced (which builds a preset).
    shaped_for: Option<(bool, bool)>,
    /// The loaded layout was the built-in default, not a saved one: only then is it reflowed by
    /// width (a saved arrangement is the user's).
    layout_from_preset: bool,
    /// Name typed into View → Saved layouts → Save current.
    layout_name: String,
    /// Test-only measurement affordance (`FERROUS_DOCK_SCRUB`): when set, the dock tree is replaced
    /// at startup and the layout is not written back. No user-facing path sets it.
    dock_scrub: Option<String>,
    /// Pixel widths the program and vertical previews were drawn at last
    /// frame (0 = not drawn), and the preview config last sent.
    preview_px: (u32, u32),
    preview_sent: Option<ferrous_engine::PreviewConfig>,
    /// Hovered widget ids from the last pass, for the pointer-frame decision.
    hover_ids: Vec<u64>,
    /// Custom browser docks drawn this frame, and their live pages.
    web_frames: Vec<crate::webdock::WebFrame>,
    webdocks: crate::webdock::WebDocks,
    /// Draft list while the Custom Browser Docks dialog is open.
    dock_editor: Option<Vec<ferrous_core::CustomDock>>,
    pub(crate) remote: Option<crate::remote::Remote>,
    library: ferrous_core::library::Library,
    active: ferrous_core::library::Active,
    wizard: Option<crate::wizard::Wizard>,
    setup: Option<crate::setup::Setup>,
    import_report: Option<(String, ferrous_core::import_obs::ImportReport)>,
    obs_wizard: Option<crate::obs_import::Wizard>,
    /// Last state reported to remote clients, to emit change events.
    remote_seen: (usize, bool, bool, bool),
    pub(crate) studio_mode: bool,
    pub(crate) studio_scene: usize,
    studio_tex: Option<TextureHandle>,
    /// Extra windows: a program projector and the scenes multiview.
    projector_open: bool,
    multiview_open: bool,
    /// The multiview window was on screen when it last drew. Its carousel composes and reads back a
    /// picture every 100 ms, so it is only asked for while someone can see it.
    multiview_visible: bool,
    multiview_tex: Vec<Option<(u64, TextureHandle)>>,
    logo: TextureHandle,
    studio_serial: u64,
    vertical_tex: Option<TextureHandle>,
    vertical_serial: u64,
    /// Go-live prompt for destinations needing this session's server/key.
    session_prompt: Option<Vec<(String, String, String)>>,
    /// The TikTok LIVE dock (None until something needs it, or if its background runtime
    /// couldn't start).
    tiktok: Option<crate::tiktok::TikTok>,
    /// TikTok's stack has been built (or its build failed): build it once, not every frame.
    tiktok_built: bool,
    /// Starts running on a helper thread (FFmpeg and the GPU encoder can take a few seconds to come
    /// up, and the window shouldn't freeze meanwhile): what is starting and where its message arrives.
    starting: Vec<(StartKind, std::sync::mpsc::Receiver<(String, bool)>)>,
    /// The Controls dock is short this frame: shorter buttons, Settings/Recordings beside the title.
    controls_compact: bool,
    palette: crate::palette::Palette,
    /// The pre-flight window: what was about to start, and what was found.
    preflight: Option<(crate::preflight::Kind, Vec<crate::preflight::Check>)>,
    /// Eric's current card; None = hidden.
    eric_advice: Option<Vec<crate::helper::Advice>>,
    /// The card came from "Check my setup": it may stay up during a stream.
    eric_on_demand: bool,
    /// The card is a Go Live gate, so it offers "Go live anyway".
    eric_gate: bool,
    /// This card is the ten-minute idle nudge, so Eric is Sleepy for it.
    eric_sleepy: bool,
    /// The ten-minute idle nudge has been shown this session.
    eric_nudged: bool,
    /// egui time of the last input event, for the idle nudge.
    eric_last_input: f64,
    /// The on-demand probe job, if one is running.
    eric_probe: Option<crate::preflight::Job>,
    /// Page of the first-run tour being shown.
    tour_step: usize,
    troubleshooting: bool,
    troubleshooting_filter: String,
    /// The interface zoom last given to egui (to notice Ctrl +/− presses).
    scale_applied: f32,
    /// The zoom the OS window minimum was last sent for. `MinInnerSize` is translated to physical
    /// pixels when it is sent, so a zoom change has to send it again (see `helpers`).
    min_sent_for: f32,
    /// The primary monitor's work area in points at startup: the ceiling for the window's default
    /// and minimum sizes, and for the secondary windows. `None` when it could not be read.
    work_area: Option<Vec2>,
    /// The point minimum the window may keep: 960 × 600, or the work area where that is smaller.
    window_floor: Vec2,
    /// When the squeezed-window restore was last sent, so the per-frame check cannot repeat the
    /// command while the OS applies it.
    restored_at: Option<Instant>,
    /// Where template sources go once their size is known.
    pending_place: HashMap<u64, Place>,
    /// Last GoXLR detection (device names only; cheap to re-check periodically) and when it ran.
    goxlr: Option<ferrous_audio::goxlr::GoxlrDevice>,
    goxlr_checked: std::time::Instant,
    /// Misses in a row: after a minute of them detection slows down (see `GOXLR_MISSES_BEFORE_BACKOFF`).
    goxlr_misses: u32,
    /// The last audio-device notice the shell turned into a toast (see `device_notice_toasts`), so
    /// a device that keeps failing says so once instead of every time the engine reports it again.
    last_device_notice: Option<(ferrous_audio::DeviceKind, String)>,
    /// The engine's per-slot device errors, in `device_states` order (input, output, monitoring).
    /// Refreshed when a notice says one changed and while one is up; the mixer's built-in strips
    /// show them (`audio_slot`). All `None` on a healthy machine.
    audio_device_errors: [Option<String>; 3],
    /// The Soundboard pad being edited (its id), and a staged color-picker string.
    pad_editor: Option<String>,
    /// "While held" pads whose mouse button is down right now, to notice when it's released.
    pads_holding: HashSet<String>,
}

/// A fresh, unique Soundboard pad id. Not shown to the user.
fn new_pad_id() -> String {
    format!(
        "pad-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    )
}

fn hex_to_color(s: &str) -> Option<Color32> {
    let s = s.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).ok();
    Some(Color32::from_rgb(byte(0)?, byte(2)?, byte(4)?))
}

fn color_to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// On a PC with an NVIDIA driver, a profile that was never set up uses the GPU encoder instead of
/// the CPU default (libx264): NVENC is a dedicated chip, x264 would take CPU from the game. Only
/// an untouched default is replaced; the setup wizard still makes the full recommendation.
fn prefer_gpu_encoder(settings: &mut ferrous_core::Settings) {
    if ferrous_render::ferrous_nvenc::Api::load().is_err() {
        return;
    }
    if settings.stream.encoder.encoder == "libx264" {
        settings.stream.encoder.encoder = "h264_nvenc".into();
        settings.stream.encoder.preset = "p5".into();
    }
    if settings.record.encoder.encoder == "libx264" {
        settings.record.encoder.encoder = "hevc_nvenc".into();
        settings.record.encoder.preset = "p5".into();
    }
}

/// Keeps the OS window minimum in step with the point floor: sends `MinInnerSize(floor)` when the
/// zoom the window is drawn at differs from the one the minimum was last translated with, and
/// returns the zoom it is now sent for. One comparison per frame; a command only on a change.
///
/// egui translates `MinInnerSize` to physical pixels (`points × pixels_per_point`) when it is sent
/// and never rescales it, so after a zoom change the OS minimum would still be the old ppp's — at
/// 150 % a 960×600 pt floor would silently become 640×400 pt of content.
fn sync_min_inner_size(ctx: &egui::Context, zoom: f32, sent_for: f32, floor: Vec2) -> f32 {
    if (zoom - sent_for).abs() <= 0.001 {
        return sent_for;
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(floor));
    zoom
}

impl FerrousApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        work_area: Option<Vec2>,
        window_floor: Vec2,
    ) -> Self {
        let library = ferrous_core::library::Library::default_root();
        let active = library.active();
        let mut settings = library.load_profile(&active.profile);
        if !settings.ui.setup_done {
            prefer_gpu_encoder(&mut settings);
        }
        let scenes = library.load_collection(&active.collection);
        let probe = settings_ui::start_probe(&settings.ffmpeg_path, cc.egui_ctx.clone());
        ferrous_link::discovery::start_listening();
        // `FERROUS_GPU_PREVIEW` forces the GPU preview for this launch without writing the choice
        // into the profile (a launch-time experiment switch, like `FERROUS_SHARED_CANVAS`).
        let gpu_preview = match gpu_preview_override() {
            Some(on) => {
                log::info!(
                    "GPU preview forced {} by FERROUS_GPU_PREVIEW (the profile's setting is unchanged)",
                    if on { "on" } else { "off" }
                );
                on
            }
            None => settings.video.gpu_preview,
        };
        share_window_device(cc, &settings, gpu_preview);
        // A vertical-only profile starts editing the canvas its output actually reads. A profile
        // with no vertical canvas always starts on the landscape one.
        let edit_vertical =
            settings.output.primary_is_vertical() && settings.video.vertical.is_some();
        // A saved "use TikTok for the next stream" has to work without opening the dock first.
        let tiktok_enabled = crate::tiktok::saved_enabled();
        // GoXLR and monitor enumeration are deferred until after the first frame (see `tick`):
        // both enumerate drivers and can block on a sleeping display or a remote session.
        let goxlr = None;
        let goxlr_misses = 0;
        let pace = Arc::new(FramePace::new());
        pace.set_max_fps(settings.ui.max_fps);
        let engine = Engine::start(settings.clone(), scenes.clone());
        {
            // Preview frames wake the UI through the cap instead of immediately (see `FramePace`),
            // and only when the picture this window samples is new. A still scene publishes no new
            // serial, so the preview stops driving 30 full-window repaints a second.
            let ctx = cc.egui_ctx.clone();
            let pace = pace.clone();
            let preview_serial = engine.preview_serial_handle();
            engine.set_frame_notify(Arc::new(move || {
                let current = preview_serial.get();
                // A still scene republishes an identical ring at the preview rate; compare the
                // serial only while the picture can actually change. A live scene keeps its rate.
                let current = if pace.preview_live() {
                    current
                } else {
                    pace.drawn_preview()
                };
                if needs_preview_repaint(pace.drawn_preview(), current, false, false) {
                    pace.wake(&ctx);
                }
            }));
        }
        {
            // Pointer motion asks the same clock for its next frame. The gate used to run its own
            // timer, which drifted against the cap and made the window repaint twice per frame.
            let ctx = cc.egui_ctx.clone();
            let pace = pace.clone();
            egui_winit::set_pointer_wake(Some(Arc::new(move || pace.pointer_move(&ctx))));
        }
        // The mixer meters are demand-driven now: this thread is what notices audio starting while
        // the window is asleep (see `mixer::MeterWake` for why it is not a UI probe).
        let meter_wake = crate::mixer::MeterWake::spawn(cc.egui_ctx.clone(), engine.mixer());
        let layout = crate::layout::Layout::load_migrated(&mut settings.ui);
        // A profile that has never saved a layout gets the width-appropriate built-in one on the
        // first frame; an existing custom layout is the user's and is not reflowed (Simple mode,
        // which is locked to the preset, always is). See `fit_builtin_layout`.
        let layout_from_preset = settings.ui.layout.is_none();
        let mut app = Self {
            layout,
            shaped_for: None,
            layout_from_preset,
            layout_name: String::new(),
            dock_scrub: None,
            preview_px: (0, 0),
            hover_ids: Vec::new(),
            preview_sent: None,
            web_frames: Vec::new(),
            webdocks: Default::default(),
            dock_editor: None,
            strips: HashMap::new(),
            meter_wake,
            meter_drawn: None,
            meter_moving: false,
            engine,
            saved_scenes: scenes.clone(),
            history: crate::history::History::new(&scenes),
            scenes,
            settings,
            saved_settings: None,
            last_scene_save: Instant::now(),
            ui_rate: None,
            pace,
            selected: None,
            edit_vertical,
            viewport: Vec2::new(1440.0, 880.0),
            output_mode_deferred: None,
            pending_canvas_layout: None,
            preview_tex: None,
            preview_serial: 0,
            render_state: cc.wgpu_render_state.clone(),
            ui_gpu: crate::gpu_probe::UiGpuProbe::new(),
            window_preview: None,
            window_vertical: None,
            window_multiview: None,
            multiview_dock: crate::docks::multiview::MultiviewDock::new(Vec::new()),
            preview_uploads: (0, 0),
            preview_rate: None,
            settings_win: SettingsWindow::new(),
            probe,
            toasts: Vec::new(),
            update_check: Default::default(),
            drag: None,
            drag_override: None,
            rename: None,
            mixer_rename: None,
            clip_item: None,
            clip_filters: None,
            source_projector: None,
            source_tex: None,
            pending_shot: None,
            confirm_resize: None,
            pending_fit: HashSet::new(),
            add_source: Default::default(),
            report: Default::default(),
            monitors: Vec::new(),
            startup_scan_done: false,
            frames_seen: 0,
            windows: Vec::new(),
            video_devices: Vec::new(),
            dshow_audio_devices: Vec::new(),
            audio_props: None,
            props_win: None,
            filters_win: None,
            audio_apps: Vec::new(),
            hotkeys: crate::hotkeys::Hotkeys::new(cc.egui_ctx.clone()),
            smooth: Default::default(),
            tick_wait: None,
            setup_dismissed: false,
            perf_state: Default::default(),
            remote: None,
            library,
            active,
            wizard: None,
            setup: None,
            import_report: None,
            obs_wizard: None,
            remote_seen: (usize::MAX, false, false, false),
            studio_mode: false,
            studio_scene: 0,
            studio_tex: None,
            projector_open: false,
            multiview_open: false,
            multiview_visible: true,
            multiview_tex: Vec::new(),
            logo: crate::brand::logo_texture(&cc.egui_ctx),
            studio_serial: 0,
            vertical_tex: None,
            vertical_serial: 0,
            session_prompt: None,
            tiktok: None,
            tiktok_built: false,
            starting: Vec::new(),
            controls_compact: false,
            palette: Default::default(),
            preflight: None,
            eric_advice: None,
            eric_on_demand: false,
            eric_gate: false,
            eric_sleepy: false,
            eric_nudged: false,
            eric_last_input: 0.0,
            eric_probe: None,
            tour_step: 0,
            troubleshooting: false,
            troubleshooting_filter: String::new(),
            scale_applied: 1.0,
            min_sent_for: 0.0,
            work_area,
            window_floor,
            restored_at: None,
            pending_place: HashMap::new(),
            goxlr,
            goxlr_checked: std::time::Instant::now(),
            goxlr_misses,
            last_device_notice: None,
            audio_device_errors: [None, None, None],
            // The engine starts the monitor active; the first UI frame pauses it when no dock needs it.
            sysmon_active: true,
            pad_editor: None,
            pads_holding: HashSet::new(),
        };
        // TikTok's runtime, HTTP client and keyring handle are only built when something needs
        // them (its dock shown, or a saved "use TikTok"); a saved setting is one such need, so the
        // next stream still creates a room without opening the dock first.
        if let Some(spec) = std::env::var("FERROUS_DOCK_SCRUB")
            .ok()
            .filter(|s| !s.trim().is_empty())
        {
            app.dock_scrub = Some(spec.clone());
            app.apply_dock_scrub(&spec);
        }
        if tiktok_enabled {
            app.ensure_tiktok(&cc.egui_ctx);
        }
        if app.settings.ui.check_updates {
            app.update_check.start(&cc.egui_ctx);
        }
        crate::startup::app_ready();
        app
    }

    /// Test-only: `FERROUS_DOCK_SCRUB` replaces the dock tree with the named dock(s) at startup.
    /// Values: `none`, `all`, `all-no-vertical`, `all-except:stats,performance`, a comma list of
    /// dock names, `multiview` (the separate window), or `link` (logged as not a dock). The applied
    /// list is logged; no user-facing path calls this.
    fn apply_dock_scrub(&mut self, spec: &str) {
        use crate::layout::Dock;
        fn dock(name: &str) -> Option<Dock> {
            Some(match name.trim().to_ascii_lowercase().as_str() {
                "preview" => Dock::Preview,
                "vertical" | "vertical-canvas" => Dock::Vertical,
                "scenes" => Dock::Scenes,
                "sources" => Dock::Sources,
                "controls" => Dock::Controls,
                "mixer" => Dock::Mixer,
                "properties" => Dock::Properties,
                "stats" => Dock::Stats,
                "performance" => Dock::Performance,
                "tiktok" | "tiktok-live" => Dock::TikTok,
                "tiktok-chat" | "tiktok-live-chat" => Dock::TikTokChat,
                "soundboard" => Dock::Soundboard,
                // The WebView2 dock. The probe profile creates one custom dock with id 1.
                "browser" | "webview2" | "custom" => Dock::Custom(1),
                _ => return None,
            })
        }
        let all = [
            Dock::Scenes,
            Dock::Sources,
            Dock::Controls,
            Dock::Mixer,
            Dock::Properties,
            Dock::Stats,
            Dock::Performance,
            Dock::TikTok,
            Dock::TikTokChat,
            Dock::Soundboard,
            Dock::Vertical,
        ];
        let lower = spec.trim().to_ascii_lowercase();
        if lower == "link" {
            log::warn!(
                "dock scrub: link has no standalone dock in this shell (Link rows live in \
                 Stats/Performance); no layout applied"
            );
            self.layout.replace_with(&[]);
            return;
        }
        if lower == "multiview" {
            self.layout.replace_with(&[]);
            self.settings.ui.preview_enabled = false;
            self.multiview_open = true;
            log::info!("dock scrub: applied [multiview] preview_enabled=false multiview=true");
            return;
        }
        let mut docks: Vec<Dock> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        if lower == "none" {
            // the empty floor
        } else if lower == "all" {
            docks.extend(all);
        } else if lower == "all-no-vertical" {
            docks.extend(all.into_iter().filter(|d| *d != Dock::Vertical));
        } else if let Some(rest) = lower.strip_prefix("all-except:") {
            docks.extend(all);
            for name in rest.split(',').filter(|n| !n.trim().is_empty()) {
                if let Some(d) = dock(name) {
                    docks.retain(|x| *x != d);
                } else {
                    unknown.push(name.trim().to_string());
                }
            }
        } else {
            for name in spec.split(',').filter(|n| !n.trim().is_empty()) {
                if let Some(d) = dock(name) {
                    if !docks.contains(&d) {
                        docks.push(d);
                    }
                } else {
                    unknown.push(name.trim().to_string());
                }
            }
        }
        for name in &unknown {
            log::warn!("dock scrub: unknown dock '{name}'");
        }
        let preview = docks.contains(&Dock::Vertical);
        self.settings.ui.preview_enabled = preview;
        self.layout.replace_with(&docks);
        let ids: Vec<&str> = docks.iter().map(|d| d.id()).collect();
        log::info!(
            "dock scrub: applied [{}] preview_enabled={} multiview={}",
            ids.join(","),
            preview,
            self.multiview_open
        );
    }

    /// Builds the TikTok stack the first time something needs it: its dock shown, or a saved "use
    /// TikTok for the next stream". Most launches never need it, and building a Tokio runtime, an
    /// HTTP client and a Windows Credential Manager handle at startup was pure cost for them.
    fn ensure_tiktok(&mut self, ctx: &egui::Context) {
        if self.tiktok_built {
            return;
        }
        self.tiktok_built = true;
        self.tiktok = crate::tiktok::TikTok::new(ctx);
    }

    /// Opens Add Source, retrying the monitor list if the deferred scan found none (a display
    /// plugged in later, or enumeration failed at launch). Only on demand, never at startup.
    fn open_add_source(&mut self) {
        if self.monitors.is_empty() {
            self.monitors = ferrous_capture::list_monitors();
        }
        // A fixed 780 × 470 pt frame does not fit a 150 % display's work area; the dialog clamps it.
        self.add_source.max_size = self.work_area;
        self.add_source.open();
    }

    fn toast(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        self.toasts.retain(|t| t.text != text || t.action.is_some());
        if error {
            log::error!("{text}");
            // Say what to do about it, not what the encoder said.
            if let Some((plain, fix)) = crate::preflight::friendly(&text) {
                self.toasts.push(Toast {
                    text: plain,
                    detail: Some(text),
                    error,
                    action: fix.map(ToastAction::Fix),
                    at: Instant::now(),
                });
                return;
            }
        }
        self.toasts.push(Toast {
            text,
            detail: None,
            error,
            action: None,
            at: Instant::now(),
        });
        let extra = self.toasts.len().saturating_sub(5);
        self.toasts.drain(..extra);
    }

    /// A message with an Undo button, for things that were just removed.
    fn toast_undo(&mut self, text: impl Into<String>) {
        // One Undo at a time is enough; older ones would undo the wrong thing.
        self.toasts.retain(|t| t.action != Some(ToastAction::Undo));
        self.toasts.push(Toast {
            text: text.into(),
            detail: None,
            error: false,
            action: Some(ToastAction::Undo),
            at: Instant::now(),
        });
    }

    /// A message with a button that opens a page (the update check).
    fn toast_open(&mut self, text: impl Into<String>, label: String, url: String) {
        let text = text.into();
        self.toasts.retain(|t| t.text != text || t.action.is_some());
        self.toasts.push(Toast {
            text,
            detail: None,
            error: false,
            action: Some(ToastAction::Open { label, url }),
            at: Instant::now(),
        });
        let extra = self.toasts.len().saturating_sub(5);
        self.toasts.drain(..extra);
    }

    /// Help → Save diagnostics: asks where to put the zip, then writes it.
    fn save_diagnostics(&mut self) {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let Some(path) = rfd::FileDialog::new()
            .set_title("Save Ferrous Studio diagnostics")
            .set_file_name(format!("ferrous-diagnostics-{stamp}.zip"))
            .add_filter("Zip archive", &["zip"])
            .save_file()
        else {
            return;
        };
        let probe = self.probe.lock().clone();
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        let status = self.engine.status();
        let inputs = crate::diagnostics::Inputs {
            settings: &self.settings,
            probe: &probe,
            monitors: &self.monitors,
            scenes: &self.scenes.scenes,
            renderer: &status.renderer,
            fps: status.fps,
            lagged_frames: status.lagged_frames,
            recording: status.recording.active,
            recording_path: status.recording_path.as_deref(),
            streaming: status.streaming.active,
            ffmpeg: &ffmpeg,
        };
        match crate::diagnostics::save(&inputs, &path) {
            Ok(()) => self.toast(format!("Diagnostics saved to {}", path.display()), false),
            Err(e) => self.toast(format!("Couldn't save diagnostics: {e}"), true),
        }
    }

    fn canvas_size(&self) -> (f32, f32) {
        let v = &self.engine.settings().video;
        (v.base_width as f32, v.base_height as f32)
    }

    /// The scene being edited: the studio preview scene in studio mode,
    /// otherwise the program scene.
    fn edit_index(&self) -> usize {
        let n = self.scenes.scenes.len();
        if self.studio_mode {
            self.studio_scene.min(n - 1)
        } else {
            self.scenes.current.min(n - 1)
        }
    }

    /// Items a clone can show: every capturable item in any scene, as
    /// `(id, "Scene › name")`. Scenes and other clones are left out.
    fn clonable_items(&self) -> Vec<(u64, String)> {
        self.scenes
            .scenes
            .iter()
            .flat_map(|s| s.items.iter().map(move |i| (s, i)))
            .filter(|(_, i)| {
                !matches!(
                    i.source,
                    SourceConfig::Scene { .. } | SourceConfig::Clone { .. } | SourceConfig::Group
                )
            })
            .map(|(s, i)| (i.id, format!("{} › {}", s.name, i.name)))
            .collect()
    }

    fn edit_scene(&self) -> &ferrous_core::Scene {
        &self.scenes.scenes[self.edit_index()]
    }

    fn edit_scene_mut(&mut self) -> &mut ferrous_core::Scene {
        let i = self.edit_index();
        &mut self.scenes.scenes[i]
    }

    fn item_mut(&mut self, id: u64) -> Option<&mut ferrous_core::SceneItem> {
        self.scenes
            .scenes
            .iter_mut()
            .flat_map(|s| s.items.iter_mut())
            .find(|i| i.id == id)
    }

    fn save_scenes_if_changed(&mut self, force: bool) {
        if self.scenes != self.saved_scenes
            && (force || self.last_scene_save.elapsed() > Duration::from_secs(2))
        {
            if let Err(e) = self
                .library
                .save_collection(&self.active.collection, &self.scenes)
            {
                log::warn!("saving scenes: {e}");
            }
            self.saved_scenes = self.scenes.clone();
            self.last_scene_save = Instant::now();
        }
    }

    // ---------------------------------------------------------------- frame

    /// Copy fader and mute state from the live mixer into what gets saved
    /// (settings for the device channels, the scene item for sources), so
    /// changes from the mixer, hotkeys or the remote API all persist.
    fn persist_mixer_state(&mut self) {
        let differs = |a: f32, b: f32| (a - b).abs() > 1e-4;
        for ch in self.engine.mixer().channels() {
            let (v, m) = (ch.volume(), ch.muted());
            match ch.id.as_str() {
                "desktop" => {
                    let a = &mut self.settings.audio;
                    if differs(a.desktop_volume, v) || a.desktop_muted != m {
                        a.desktop_volume = v;
                        a.desktop_muted = m;
                    }
                }
                "mic" => {
                    let a = &mut self.settings.audio;
                    if differs(a.mic_volume, v) || a.mic_muted != m {
                        a.mic_volume = v;
                        a.mic_muted = m;
                    }
                }
                other => {
                    let Some(id) = other
                        .strip_prefix("source-")
                        .and_then(|n| n.parse::<u64>().ok())
                    else {
                        continue;
                    };
                    if let Some(item) = self.item_mut(id) {
                        if differs(item.audio_volume, v) || item.audio_muted != m {
                            item.audio_volume = v;
                            item.audio_muted = m;
                        }
                    }
                }
            }
        }
    }

    /// Drains the global-hotkey queue and performs the actions. Runs from `ui`, and from
    /// `ShellApp::logic` (the tray wrapper), because eframe skips `ui` for a hidden or minimised
    /// window: a registered chord must still act while the app is in the tray.
    pub fn poll_hotkeys(&mut self, ctx: &egui::Context) {
        let mut acted = false;
        for (action, pressed) in self.hotkeys.poll_with_release() {
            let Some(event) = hotkey_event(&action, pressed) else {
                continue;
            };
            acted = true;
            match event {
                // Release only matters for Hold-mode pads; `release` is a no-op for anything else
                // currently playing under that id, so this is safe to send unconditionally.
                HotkeyEvent::Release(pad) => self.engine.soundboard().release(&pad),
                HotkeyEvent::Perform(action) => self.perform(action),
            }
        }
        if acted {
            ctx.request_repaint();
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        // Enumeration of monitors and a GoXLR is deferred past the first painted frame: the shell
        // draws from settings and the scene, not from either list. The second update already runs
        // after the first frame was presented, so the window never waits for it.
        if !self.startup_scan_done && self.frames_seen > 1 {
            self.startup_scan_done = true;
            self.monitors = ferrous_capture::list_monitors();
            self.goxlr = ferrous_audio::goxlr::detect();
            self.goxlr_checked = Instant::now();
            self.goxlr_misses = u32::from(self.goxlr.is_none());
        }
        // Vertical-only layouts close the main Preview; if the vertical canvas is turned off, bring
        // the main one back so there is always a picture.
        if self.vertical_size().is_none() && !self.layout.is_open(crate::layout::Dock::Preview) {
            self.layout.open(crate::layout::Dock::Preview);
        }
        self.sync_preview_config(ctx);
        self.persist_mixer_state();
        self.poll_starts();
        for ev in self.engine.drain_events() {
            match ev {
                EngineEvent::Info(m) => self.toast(m, false),
                EngineEvent::Error(m) => self.toast(m, true),
                // egui drives studio mode itself and reads the engine's state directly.
                EngineEvent::StudioModeStateChanged { .. }
                | EngineEvent::CurrentPreviewSceneChanged { .. } => {}
            }
        }
        // Audio-device notices (the engine's hot-plug watchdog): a device that was lost and fell
        // back, came back, a refused switch, or one that kept failing and was given up on. Drained
        // on every pass rather than on a timer of its own: the engine pushes one only when
        // something changed, an empty drain allocates nothing, and a toast already arms the next
        // wake. A hidden or minimised window keeps the engine's bounded queue until it is back.
        let notices = self.engine.take_audio_device_notices();
        let refresh_errors =
            !notices.is_empty() || self.audio_device_errors.iter().any(Option::is_some);
        for (text, error) in device_notice_toasts(notices, &mut self.last_device_notice) {
            self.toast(text, error);
        }
        // The per-slot errors the mixer's strips explain themselves with. Every error the engine
        // sets or clears publishes a notice, so the slots are read only when one arrived - and
        // while an error is up, because a successful user switch clears one without a notice.
        // A healthy frame therefore takes neither the read nor its allocation.
        if refresh_errors {
            for state in self.engine.mixer().device_states() {
                self.audio_device_errors[audio_slot(state.kind)] = state.state.error;
            }
        }
        if let Some(outcome) = self.update_check.poll() {
            match outcome.result {
                Ok(Some(release)) => {
                    let text = format!(
                        "Ferrous Studio {} is available. You have {}.",
                        release.version,
                        crate::update::CURRENT
                    );
                    self.toast_open(text, format!("Get {}", release.version), release.url);
                }
                Ok(None) if outcome.manual => {
                    self.toast(
                        format!(
                            "Ferrous Studio {} is the latest version.",
                            crate::update::CURRENT
                        ),
                        false,
                    );
                }
                Ok(None) => {}
                Err(e) => {
                    log::warn!("update check failed: {e}");
                    if outcome.manual {
                        self.toast("Couldn't check for updates. Check your internet connection and try again.", true);
                    }
                }
            }
        }
        // Auto "fit to screen" for new captures bigger than the canvas.
        let (cw, ch) = self.canvas_size();
        let pending: Vec<u64> = self.pending_fit.iter().copied().collect();
        for id in pending {
            if let Some(((w, h), _)) = self.engine.source_info(id) {
                if w > 0 && h > 0 {
                    if w as f32 > cw || h as f32 > ch {
                        if let Some(item) = self.item_mut(id) {
                            item.transform = Transform::fit_to(w, h, cw as u32, ch as u32);
                        }
                    }
                    self.pending_fit.remove(&id);
                }
            }
        }
        self.place_pending();
        // Cheap (device names only, no stream opened), but it still enumerates every audio device:
        // on a machine that has never had a GoXLR (most of them) there's no reason to do that every
        // 3 s forever. After a minute of misses, probe once every 30 s instead — still enough to
        // notice one being plugged in later. A GoXLR that is there, or the Settings window being
        // open (where plugging it in shows up), keeps the fast probe.
        let probe_every = self.goxlr_probe_every();
        if self.goxlr_checked.elapsed() >= probe_every {
            self.goxlr_checked = Instant::now();
            self.goxlr = ferrous_audio::goxlr::detect();
            if self.goxlr.is_some() {
                self.goxlr_misses = 0;
            } else {
                self.goxlr_misses = self.goxlr_misses.saturating_add(1);
            }
        }
        // Pad hotkeys are bound from the pad itself (Soundboard dock), not the general hotkeys
        // list, but registered the same way, so a pad's key combo gets the same conflict checking.
        // `sync` is a no-op (one slice comparison, no allocation) once bindings settle, so only
        // pay for building the merged list on frames where a pad actually has a hotkey bound —
        // most users never touch Soundboard hotkeys, and this runs every repaint, not just while
        // a dock is visible.
        let pad_keys = self
            .settings
            .soundboard
            .pads
            .iter()
            .filter(|p| !p.hotkey.trim().is_empty());
        let problems = if pad_keys.clone().next().is_some() {
            let mut all_hotkeys = self.settings.hotkeys.clone();
            all_hotkeys.extend(pad_keys.map(|p| ferrous_core::Hotkey {
                keys: p.hotkey.clone(),
                action: HotkeyAction::PlaySound { pad: p.id.clone() },
            }));
            self.hotkeys.sync(&all_hotkeys)
        } else {
            self.hotkeys.sync(&self.settings.hotkeys)
        };
        for problem in problems {
            self.toast(problem, true);
        }
        self.tick_remote(ctx);
        // Resolve OBS-imported layouts once each source's size is known.
        let pending: Vec<u64> = self
            .scenes
            .scenes
            .iter()
            .flat_map(|s| &s.items)
            .filter(|i| i.pending_layout.is_some())
            .map(|i| i.id)
            .collect();
        for id in pending {
            if let Some(((w, h), _)) = self.engine.source_info(id) {
                if w > 0 && h > 0 {
                    if let Some(item) = self.item_mut(id) {
                        let layout = item.pending_layout.take().unwrap();
                        item.transform = layout.resolve(&item.transform, w, h);
                    }
                }
            }
        }
        self.engine.set_scenes(&self.scenes);
        self.pace.set_preview_live(self.preview_is_live());
        self.save_scenes_if_changed(false);
        // Filters A/B: the pump enables the preview ring while a comparison is live, sends the
        // staged chain and reads the status back. It draws the frame the window already samples,
        // so it costs no extra texture path - and with the live preview switched off there is no
        // frame to compare, so it withdraws the ring instead of composing one every 100 ms.
        crate::filters_ui::preview_frame(
            &self.engine,
            self.selected,
            self.settings.ui.preview_enabled,
            self.program_texture(),
        );

        // Previews are always opaque, where premultiplied == straight alpha,
        // so the cheaper constructor (no per-pixel conversion) is exact.
        // The compositor draws on this window's device: show its textures as they are.
        if let Some(rs) = &self.render_state {
            register_window_preview(rs, self.engine.window_preview(), &mut self.window_preview);
            register_window_preview(
                rs,
                self.engine.window_vertical_preview(),
                &mut self.window_vertical,
            );
            register_window_preview(
                rs,
                self.engine.window_multiview_sheet(),
                &mut self.window_multiview,
            );
        }
        if let Some(p) = self.engine.preview() {
            if p.serial != self.preview_serial {
                self.preview_serial = p.serial;
                self.preview_uploads.0 += 1;
                self.preview_uploads.1 += u64::from(p.width) * u64::from(p.height) * 4;
                let img = ColorImage::from_rgba_premultiplied(
                    [p.width as usize, p.height as usize],
                    &p.rgba,
                );
                match &mut self.preview_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => {
                        t.set(img, TextureOptions::LINEAR)
                    }
                    _ => {
                        self.preview_tex =
                            Some(ctx.load_texture("preview", img, TextureOptions::LINEAR))
                    }
                }
            }
        }
        if let Some(p) = self
            .engine
            .vertical_preview()
            .filter(|_| self.vertical_size().is_some())
        {
            if p.serial != self.vertical_serial {
                self.vertical_serial = p.serial;
                let img = ColorImage::from_rgba_premultiplied(
                    [p.width as usize, p.height as usize],
                    &p.rgba,
                );
                match &mut self.vertical_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => {
                        t.set(img, TextureOptions::LINEAR)
                    }
                    _ => {
                        self.vertical_tex =
                            Some(ctx.load_texture("vertical", img, TextureOptions::LINEAR))
                    }
                }
            }
        }
        // What this frame made available to egui (window textures + CPU uploads) is the drawn
        // preview; the notify callback compares the engine's current serial against it before
        // waking the window, so a still picture stops driving repaints.
        self.pace.mark_preview_drawn(self.engine.preview_serial());
        self.engine
            .set_studio_scene(self.studio_mode.then(|| self.edit_index()));
        // The carousel composes one scene and reads it back (RGBA, CPU) every 100 ms and wakes the
        // window each time. Only ask for it while the multiview window is open **and** on screen:
        // minimised or occluded, nobody can see a thumbnail. A still scene costs no compose because
        // the renderer memoises it per picture; nothing here forces a notify.
        let multiview = self.multiview_open && self.multiview_visible;
        self.engine.set_multiview(multiview);
        self.tick_source_view(ctx);
        let thumbs = if multiview {
            self.engine.multiview_thumbs()
        } else {
            Vec::new()
        };
        self.multiview_tex.resize_with(thumbs.len(), || None);
        for (slot, thumb) in self.multiview_tex.iter_mut().zip(&thumbs) {
            let Some(p) = thumb else { continue };
            if slot.as_ref().is_some_and(|(serial, _)| *serial == p.serial) {
                continue;
            }
            let img =
                ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
            match slot {
                Some((s, t)) if t.size() == [p.width as usize, p.height as usize] => {
                    t.set(img, TextureOptions::LINEAR);
                    *s = p.serial;
                }
                _ => {
                    *slot = Some((
                        p.serial,
                        ctx.load_texture("multiview", img, TextureOptions::LINEAR),
                    ))
                }
            }
        }
        if let Some(p) = self.engine.studio_preview().filter(|_| self.studio_mode) {
            if p.serial != self.studio_serial {
                self.studio_serial = p.serial;
                let img = ColorImage::from_rgba_premultiplied(
                    [p.width as usize, p.height as usize],
                    &p.rgba,
                );
                match &mut self.studio_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => {
                        t.set(img, TextureOptions::LINEAR)
                    }
                    _ => {
                        self.studio_tex =
                            Some(ctx.load_texture("studio", img, TextureOptions::LINEAR))
                    }
                }
            }
        }
        self.toasts.retain(|t| {
            t.at.elapsed() < Duration::from_secs(if t.error || t.action.is_some() { 10 } else { 5 })
        });
        // Toasts expire on a timer and a background start reports back on its own thread; while
        // either is pending the UI must keep passing. A running encoder's status text counts up.
        if !self.toasts.is_empty() || !self.starting.is_empty() {
            self.want_tick(Duration::from_millis(250));
        }
        if self.engine.is_recording() || self.engine.is_streaming() {
            self.want_tick(Duration::from_millis(500));
        }
        // There is no unconditional slow tick. `schedule_idle_tick` runs at the end of the update,
        // once every widget has said whether it needs one: clocks, toasts, active meters and an
        // encoder need a wake; a still window asks for none and egui sleeps until input, a preview
        // frame or a hotkey arrives.
        self.log_ui_rate(ctx);
    }

    /// Shapes the built-in layout for the window width, so nothing is cut at the small end of the
    /// DPI range (150 % on 1280 × 800 leaves 853 × 501 pt). Below
    /// [`crate::layout::NARROW_LAYOUT_BELOW_W`] the side columns get the width their fixed rows need
    /// and the canvas gives up the rest.
    ///
    /// Only a built-in layout is touched: Simple mode is locked to the preset and always adapts; in
    /// Advanced the first frame adapts a profile that never saved its own layout, and an existing
    /// arrangement is adapted only while it still has the built-in shape (one dock per pane, none
    /// floating) — a custom layout is the user's. Runs on the first frame, a width-class change and
    /// a Simple↔Advanced switch; the steady state is one comparison per frame.
    fn fit_builtin_layout(&mut self) {
        let narrow = self.viewport.x < crate::layout::NARROW_LAYOUT_BELOW_W;
        let simple = self.settings.ui.simple_mode;
        if self.shaped_for == Some((narrow, simple)) {
            return;
        }
        let first = self.shaped_for.is_none();
        self.shaped_for = Some((narrow, simple));
        let may = simple || (first && self.layout_from_preset) || self.layout.is_builtin_shape();
        if !may {
            return;
        }
        self.layout.fit_width(self.viewport.x, simple);
        // The preset has no canvas for the mode; re-apply the docks the output mode wants (the same
        // pair `layout_for_mode_change` gives on a mode switch).
        let want = match self.settings.output {
            OutputMode::Landscape => vec![crate::layout::Dock::Preview],
            OutputMode::Vertical => vec![crate::layout::Dock::Vertical],
            OutputMode::Both => vec![crate::layout::Dock::Preview, crate::layout::Dock::Vertical],
        };
        set_canvas_layout(&mut self.layout, &want, self.viewport.x);
        log::info!(
            "layout shaped for a {:.0} pt window: {}",
            self.viewport.x,
            if narrow { "narrow" } else { "default" }
        );
    }

    /// Keeps the window at or above the point floor. The floor is `min(960×600, work area)`; the
    /// OS minimum is in physical pixels, and a saved UI zoom or a move to a higher-DPI monitor can
    /// leave the window below it in points (the zoom change re-sends `MinInnerSize`; this is the
    /// guard for the frames before that lands, and for a window the desktop squeezed). A comparison
    /// every frame; a viewport command only while it is below, at most once every two seconds.
    fn fix_tiny_window(&mut self, ctx: &egui::Context) {
        let (inner, monitor, minimized) = ctx.input(|i| {
            (
                i.viewport().inner_rect,
                i.viewport().monitor_size,
                i.viewport().minimized,
            )
        });
        let Some(r) = inner else { return };
        if minimized == Some(true) {
            self.restored_at = None;
            return;
        }
        let floor = self.window_floor;
        if r.width() + 0.5 >= floor.x && r.height() + 0.5 >= floor.y {
            self.restored_at = None;
            return;
        }
        if self
            .restored_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        self.restored_at = Some(Instant::now());
        // Restore to the default, clamped to the work area and never below the floor: the same
        // points the floor is expressed in (1440 × 860 pt would be 2160 × 1290 px at a 150 % zoom).
        let size = crate::clamp_size(egui::vec2(1440.0, 860.0), self.work_area).max(floor);
        log::info!(
            "window at {:.0}x{:.0} pt is below the {:.0}x{:.0} pt floor; restoring to {:.0}x{:.0}",
            r.width(),
            r.height(),
            floor.x,
            floor.y,
            size.x,
            size.y
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        if let Some(m) = monitor.filter(|m| m.x.is_finite() && m.y.is_finite()) {
            let pos = ((m - size) / 2.0).max(egui::Vec2::ZERO);
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos.to_pos2()));
        }
    }

    /// Writes how fast the window is being redrawn to the log every 15 s (a diagnostic for GPU use).
    fn log_ui_rate(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let passes = ctx.cumulative_pass_nr();
        let (t0, p0) = *self.ui_rate.get_or_insert((now, passes));
        let dt = now.duration_since(t0).as_secs_f32();
        // Every 5 s with the perf log on (pointer motion can push the window past its frame cap);
        // otherwise only a slow sanity line every 5 minutes.
        let perf = std::env::var_os("FERROUS_PERF_LOG").is_some_and(|v| !v.is_empty() && v != "0");
        let period = if perf { 5.0 } else { 300.0 };
        if dt >= period {
            let size = ctx.content_rect().size();
            let causes = if perf {
                let c: Vec<String> = ctx
                    .repaint_causes()
                    .iter()
                    .take(4)
                    .map(ToString::to_string)
                    .collect();
                format!("; causes: {}", c.join(" | "))
            } else {
                String::new()
            };
            log::info!(
                "UI redraws: {:.1}/s; frame {:.1} ms; window {:.0}x{:.0} points at {:.2}x; fonts atlas {:?}{causes}",
                (passes - p0) as f32 / dt,
                self.pace.frame_gap().as_secs_f32() * 1000.0,
                size.x,
                size.y,
                ctx.pixels_per_point(),
                ctx.fonts(|f| f.font_image_size())
            );
            if perf {
                // The S1 evidence: with the preview on the GPU this must stay at 0 uploads/s.
                let (updates, bytes) = self.preview_uploads;
                let (u0, b0) = self.preview_rate.take().unwrap_or((0, 0));
                log::info!(
                    "program preview: {:.1} uploads/s, {:.2} MB/s from the CPU ({} uploads since launch)",
                    (updates - u0) as f32 / dt,
                    (bytes - b0) as f32 / dt / 1.0e6,
                    updates
                );
                self.preview_rate = Some((updates, bytes));
            }
            self.ui_rate = Some((now, passes));
        }
    }

    /// How often to re-check for a GoXLR. Fast while one is present or Settings is open (so the
    /// list is current); after a minute of misses it backs off to half a minute, but the first
    /// minute is fast enough to notice one being plugged in.
    fn goxlr_probe_every(&self) -> Duration {
        if self.goxlr.is_some()
            || self.settings_win.open
            || self.goxlr_misses < GOXLR_MISSES_BEFORE_BACKOFF
        {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(30)
        }
    }

    /// Ask the idle tick for a wake no later than `d`. Widgets call this only while they have
    /// something that changes on its own; the earliest request wins.
    fn want_tick(&mut self, d: Duration) {
        self.tick_wait = Some(self.tick_wait.map_or(d, |w| w.min(d)));
    }

    /// The one remaining slow tick, plus the slow GoXLR probe.
    ///
    /// Input, preview frames, hotkeys, remote commands and the docks/editors that animate all wake
    /// the UI themselves. Widgets that do count up (toasts, an encoder's bitrate and speed, the
    /// Stats/Performance samples) call [`Self::want_tick`] while they are visible. When none does,
    /// no slow tick is requested: only the GoXLR probe keeps a (3 s, then 30 s) timer.
    fn schedule_idle_tick(&self, ctx: &egui::Context) {
        // The first pass is done; run the deferred monitor/GoXLR enumeration on the next one,
        // before settling into the slow tick.
        if !self.startup_scan_done {
            ctx.request_repaint();
            return;
        }
        // Minimised or occluded: no timers at all. The window cannot be seen, so a probe here would
        // only buy a present nobody looks at. Eframe still paints an invisible window on its own
        // 100 ms floor (it is not vendored), and winit's un-minimise/un-occlude events wake us
        // again, so nothing has to be re-armed from here.
        if Self::window_hidden(ctx) {
            return;
        }
        // Notice a GoXLR being plugged in or removed without polling every frame. Never wake in
        // less than 50 ms even if the deadline has passed: the next pass re-arms it.
        let due = self
            .goxlr_probe_every()
            .saturating_sub(self.goxlr_checked.elapsed())
            .max(Duration::from_millis(50));
        let wait = self.tick_wait.map_or(due, |w| w.min(due));
        // A visible preview is demand-driven through its publication serial; this 1 Hz floor is the
        // bounded fallback for anything that cannot signal (a device rebuild that publishes nothing,
        // a missed pane appearance), so the picture can only ever be a second stale, never frozen.
        let preview_floor =
            (self.preview_px.0 > 0 || self.preview_px.1 > 0).then(|| Duration::from_secs(1));
        let wait = preview_floor.map_or(wait, |floor| wait.min(floor));
        ctx.request_repaint_after(wait);
    }

    // ------------------------------------------------------------- top bar

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        // One 28 pt chrome row (docs/UI-POLISH.md §6.2): equal menu padding, the
        // shared 8 pt inline gap, and the 12 pt body baseline under the 13 pt title.
        ui.spacing_mut().interact_size.y = theme::control_height();
        ui.spacing_mut().button_padding = Vec2::new(theme::SPACE_M, 0.0);
        ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
        {
            // A menu is a label, not a button: no frame at rest (the bar's hairline
            // is the surface's one separator) and the hover fill is its only state.
            let v = ui.visuals_mut();
            for w in [&mut v.widgets.inactive, &mut v.widgets.open] {
                w.weak_bg_fill = Color32::TRANSPARENT;
                w.bg_fill = Color32::TRANSPARENT;
                w.bg_stroke = Stroke::NONE;
            }
            v.widgets.hovered.bg_stroke = Stroke::NONE;
        }
        let simple = self.settings.ui.simple_mode;
        // One baseline for the row: the menu labels are body size and egui centres
        // their boxes in the 28 pt row, so the painted title (13) and version (11)
        // are placed on that same y instead of being centred themselves.
        let baseline = theme::baseline_in(ui, ui.max_rect(), &theme::font_ui(theme::TYPE_BODY));
        ui.horizontal_centered(|ui| {
            let (logo, logo_resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
            theme::gradient_rect(
                ui.painter(),
                logo,
                theme::accent(),
                theme::accent2(),
                theme::radius_control(),
            );
            ui.painter().text(
                logo.center(),
                Align2::CENTER_CENTER,
                "F",
                theme::font_display(theme::TYPE_TITLE),
                if theme::high_contrast() {
                    theme::on_accent()
                } else {
                    Color32::WHITE
                },
            );
            logo_resp.on_hover_ui(|ui| {
                ui.add(egui::Image::new(&self.logo).fit_to_exact_size(Vec2::splat(40.0)));
                ui.label(
                    RichText::new(format!("Ferrous Studio {}", crate::update::CURRENT)).small(),
                );
            });
            ui.add_space(theme::SPACE_S);
            // The brand: title and version chip painted on the row's baseline.
            {
                let title_font = theme::font_display(theme::TYPE_TITLE);
                let ver_font = theme::font_ui(theme::TYPE_MICRO);
                let title_w = ui
                    .painter()
                    .layout_no_wrap("Ferrous Studio".into(), title_font.clone(), theme::text())
                    .size()
                    .x;
                let ver_w = ui
                    .painter()
                    .layout_no_wrap(
                        crate::update::CURRENT.into(),
                        ver_font.clone(),
                        theme::faint(),
                    )
                    .size()
                    .x;
                let chip_pad = theme::SPACE_S;
                let (block, _) = ui.allocate_exact_size(
                    Vec2::new(
                        title_w + theme::SPACE_S + ver_w + 2.0 * chip_pad,
                        theme::control_height(),
                    ),
                    Sense::hover(),
                );
                let line = ui.ctx().fonts_mut(|f| f.row_height(&ver_font));
                let pad_y = theme::SPACE_XS / 2.0;
                let chip_x = block.left() + title_w + theme::SPACE_S;
                let chip = Rect::from_min_max(
                    egui::pos2(chip_x, baseline - line - pad_y),
                    egui::pos2(chip_x + ver_w + 2.0 * chip_pad, baseline + pad_y),
                );
                let p = ui.painter();
                p.text(
                    egui::pos2(block.left(), baseline),
                    Align2::LEFT_BOTTOM,
                    "Ferrous Studio",
                    title_font,
                    theme::text(),
                );
                p.rect_stroke(
                    chip,
                    CornerRadius::same(theme::radius_control() as u8),
                    Stroke::new(1.0, theme::line_soft()),
                    StrokeKind::Inside,
                );
                p.text(
                    egui::pos2(chip_x + chip_pad, baseline),
                    Align2::LEFT_BOTTOM,
                    crate::update::CURRENT,
                    ver_font,
                    theme::faint(),
                );
            }
            ui.add_space(theme::SPACE_L);
            let menu = |text: &str| {
                RichText::new(text)
                    .font(theme::font_ui(theme::TYPE_BODY))
                    .color(theme::muted())
            };
            ui.menu_button(menu("File"), |ui| {
                if ui.button("Import from OBS Studio…").clicked() {
                    self.obs_wizard = Some(crate::obs_import::Wizard::open());
                    ui.close();
                }
                ui.separator();
                if ui.button("Settings…   Ctrl+,").clicked() {
                    self.settings_win.open_with(&self.settings, &self.scenes);
                    ui.close();
                }
                ui.separator();
                if ui.button("Open recordings folder").clicked() {
                    open_folder(&self.engine.settings().record.folder);
                    ui.close();
                }
                if ui.button("Open config folder").clicked() {
                    open_folder(&ferrous_core::paths::config_dir());
                    ui.close();
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            if !simple {
                ui.menu_button(menu("Project"), |ui| {
                    ui.menu_button("Profile", |ui| self.library_menu(ui, ferrous_core::library::Kind::Profile));
                    ui.menu_button("Scene collection", |ui| self.library_menu(ui, ferrous_core::library::Kind::Collection));
                });
            }
            if !simple {
            ui.menu_button(menu("View"), |ui| {
                ui.label(RichText::new("Docks").strong());
                if crate::docks::view_menu(ui, &mut self.layout, &mut self.settings.ui, &mut self.layout_name) {
                    self.dock_editor = Some(self.settings.ui.custom_docks.clone());
                }
                ui.separator();
                if ui
                    .button("Focus mode: preview + controls")
                    .on_hover_text("Closes every other dock so the picture and the record/stream buttons have the window. Reopen panels from this menu when you need them.")
                    .clicked()
                {
                    self.layout.open(crate::layout::Dock::Preview);
                    self.layout.open(crate::layout::Dock::Controls);
                    for d in crate::layout::ALL {
                        if d != crate::layout::Dock::Preview && d != crate::layout::Dock::Controls {
                            self.layout.close(d);
                        }
                    }
                    self.toast("Focus mode: reopen panels from View → Docks.", false);
                    ui.close();
                }
                ui.separator();
                ui.label(RichText::new("Monitoring windows").strong());
                if ui.checkbox(&mut self.projector_open, "Program projector").on_hover_text("A window with the live program. Drag it to another monitor and double-click it for full screen.").changed() {
                    ui.close();
                }
                if ui.checkbox(&mut self.multiview_open, "Multiview (all scenes)").on_hover_text("Every scene at once; click one to switch. Starts the sources of scenes that aren't live while it's open.").changed() {
                    ui.close();
                }
            });
            }
            ui.menu_button(menu("Tools"), |ui| {
                #[cfg(windows)]
                {
                    let dll = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("ferrous_vcam.dll")));
                    let installed = ferrous_vcam::win::installed();
                    let label = if installed { "Reinstall Virtual Camera…" } else { "Install Virtual Camera…" };
                    if ui.add_enabled(dll.as_ref().is_some_and(|d| d.exists()), egui::Button::new(label)).on_hover_text("Registers Ferrous Studio's camera with Windows (asks for administrator rights once)").clicked() {
                        if let Some(d) = &dll {
                            match ferrous_vcam::win::install(d) {
                                Ok(()) => self.toast("Virtual camera installed", false),
                                Err(e) => self.toast(format!("{e:#}"), true),
                            }
                        }
                        ui.close();
                    }
                    if installed {
                        // Destructive: its own group, after a separator.
                        ui.separator();
                        if ui.button("Uninstall Virtual Camera…").clicked() {
                            if let Some(d) = &dll {
                                match ferrous_vcam::win::uninstall(d) {
                                    Ok(()) => self.toast("Virtual camera removed", false),
                                    Err(e) => self.toast(format!("{e:#}"), true),
                                }
                            }
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                if !simple && ui.button("Setup & Benchmark…").clicked() {
                    self.setup = Some(crate::setup::Setup::new(&self.settings));
                    ui.close();
                }
                if ui.button("Auto-Configuration Wizard (quick, no benchmark)…").clicked() {
                    self.wizard = Some(crate::wizard::Wizard::new(&self.settings));
                    ui.close();
                }
            });
            ui.menu_button(menu("Help"), |ui| {
                if ui.button("User guide").clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/KelboLive/FerrousStudio/blob/main/docs/GUIDE.md"));
                    ui.close();
                }
                ui.separator();
                if ui.button("Search everything…   Ctrl+K").clicked() {
                    self.palette.toggle();
                    ui.close();
                }
                if ui.button("Quick tour").clicked() {
                    self.tour_step = 0;
                    self.settings.ui.tour_done = false;
                    ui.close();
                }
                if ui.button("Troubleshooting").clicked() {
                    self.troubleshooting = true;
                    ui.close();
                }
                if ui
                    .button("Save diagnostics…")
                    .on_hover_text("A zip with the log, settings (passwords and keys removed), monitors and encoder list, to attach to a bug report.")
                    .clicked()
                {
                    self.save_diagnostics();
                    ui.close();
                }
                if ui
                    .button("Report a problem…")
                    .on_hover_text("Explains what a diagnostics bundle is, saves it, and opens the issue tracker. Nothing is uploaded.")
                    .clicked()
                {
                    self.report.open();
                    ui.close();
                }
                ui.separator();
                if ui.button(format!("Check for updates…   (v{})", crate::update::CURRENT)).on_hover_text("Asks GitHub for the latest release.").clicked() {
                    self.update_check.check_now(ui.ctx());
                    ui.close();
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Simple / Advanced, always one click away: one segmented control,
                // not two labels that happen to sit next to each other.
                if let Some(simple_now) = mode_switch(ui, simple) {
                    if simple_now != self.settings.ui.simple_mode {
                        self.set_simple_mode(simple_now);
                    }
                }
                let st = self.engine.status();
                if st.streaming.active || st.streaming.reconnecting {
                    let text = if st.streaming.reconnecting && !st.streaming.active {
                        "RECONNECTING".to_string()
                    } else {
                        format!("LIVE {}", fmt_duration(st.streaming.elapsed))
                    };
                    status_pill(ui, &text, theme::live());
                }
                if st.recording.active {
                    status_pill(
                        ui,
                        &format!("REC {}", fmt_duration(st.recording.elapsed)),
                        theme::rec(),
                    );
                }
            });
        });
        // A hairline closes the chrome bar.
        let bar = ui.max_rect();
        ui.painter().hline(
            bar.x_range(),
            bar.bottom() - 0.5,
            Stroke::new(1.0, theme::line_soft()),
        );
    }

    // ------------------------------------------------------- left: scenes

    /// Feeds the source projector and a pending source screenshot from the engine.
    fn tick_source_view(&mut self, ctx: &egui::Context) {
        if let Some((_, at)) = self.pending_shot {
            if at.elapsed() > Duration::from_secs(4) {
                self.pending_shot = None;
                self.toast(
                    "That source has no picture to save right now.".to_string(),
                    true,
                );
            }
        }
        let watch = self
            .source_projector
            .or(self.pending_shot.map(|(id, _)| id));
        self.engine.watch_source(watch);
        let Some(p) = watch.and_then(|_| self.engine.source_view()) else {
            if watch.is_none() {
                self.source_tex = None;
            }
            return;
        };
        if let Some((id, _)) = self.pending_shot {
            if Some(id) == watch {
                self.pending_shot = None;
                let dir = ferrous_core::paths::config_dir().join("screenshots");
                let _ = std::fs::create_dir_all(&dir);
                let name = self
                    .item_mut(id)
                    .map(|i| i.name.clone())
                    .unwrap_or_else(|| "Source".into());
                let safe: String = name
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() || c == ' ' || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let path = dir.join(format!("{safe} {stamp}.png"));
                let msg = match image::RgbaImage::from_raw(p.width, p.height, p.rgba.clone())
                    .map(|i| i.save(&path))
                {
                    Some(Ok(())) => (
                        format!("Source screenshot saved to {}", path.display()),
                        false,
                    ),
                    _ => ("Couldn't save the source screenshot.".to_string(), true),
                };
                self.toast(msg.0, msg.1);
            }
        }
        if self.source_projector.is_some()
            && self.source_tex.as_ref().is_none_or(|(s, _)| *s != p.serial)
        {
            let img =
                ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
            match &mut self.source_tex {
                Some((s, t)) if t.size() == [p.width as usize, p.height as usize] => {
                    t.set(img, TextureOptions::LINEAR);
                    *s = p.serial;
                }
                _ => {
                    self.source_tex = Some((
                        p.serial,
                        ctx.load_texture("source-projector", img, TextureOptions::LINEAR),
                    ))
                }
            }
        }
    }

    fn undo_edit(&mut self) {
        if self.history.undo(&mut self.scenes) {
            self.after_history("Undone");
        }
    }

    fn redo_edit(&mut self) {
        if self.history.redo(&mut self.scenes) {
            self.after_history("Redone");
        }
    }

    fn after_history(&mut self, what: &str) {
        if self.selected.is_some_and(|id| {
            !self
                .scenes
                .scenes
                .iter()
                .any(|s| s.items.iter().any(|i| i.id == id))
        }) {
            self.selected = None;
        }
        self.toast(what, false);
    }

    /// Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y, unless a text field has the keyboard,
    /// then settles the edit for the history.
    fn history_tick(&mut self, ctx: &egui::Context) {
        let typing = ctx.egui_wants_keyboard_input();
        if !typing {
            let (undo, redo) = ctx.input_mut(|i| {
                let redo = i.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::Z,
                ) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
                (
                    !redo && i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z),
                    redo,
                )
            });
            if undo {
                self.undo_edit();
            } else if redo {
                self.redo_edit();
            }
        }
        let busy = typing || ctx.input(|i| i.pointer.any_down());
        self.history.observe(&self.scenes, busy);
    }

    fn refresh_devices(&mut self) {
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        self.video_devices = ferrous_capture::list_video_devices(&ffmpeg);
        self.dshow_audio_devices = ferrous_capture::list_audio_devices(&ffmpeg);
    }

    fn tick_remote(&mut self, ctx: &egui::Context) {
        let want = self
            .settings
            .remote
            .enabled
            .then(|| self.settings.remote.clone());
        let have = self.remote.as_ref().map(|r| r.config.clone());
        if want != have {
            self.remote = None;
            if let Some(cfg) = want {
                match crate::remote::start(&cfg, ctx) {
                    Ok(r) => {
                        self.toast(
                            format!("Remote control listening on port {}", r.server.port()),
                            false,
                        );
                        self.remote = Some(r);
                    }
                    Err(e) => {
                        self.toast(
                            format!("Remote control couldn't start on port {}: {e}", cfg.port),
                            true,
                        );
                        self.settings.remote.enabled = false;
                    }
                }
            }
        }
        let Some(calls) = self.remote.as_ref().map(|r| r.calls.clone()) else {
            return;
        };
        for call in calls.try_iter() {
            let reply = self.handle_remote(&call.request_type, &call.data);
            let _ = call.reply.send(reply);
        }
        // Change events.
        let program = self.scenes.current;
        let st = self.engine.status();
        let now = (
            program,
            st.recording.active,
            st.streaming.active,
            self.studio_mode,
        );
        if now != self.remote_seen {
            let before = self.remote_seen;
            self.remote_seen = now;
            if before.0 == usize::MAX {
                return;
            }
            let Some(r) = &self.remote else { return };
            use ferrous_remote::intent;
            use serde_json::json;
            if before.0 != now.0 {
                let name = self
                    .scenes
                    .scenes
                    .get(program)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                r.server.emit(
                    "CurrentProgramSceneChanged",
                    intent::SCENES,
                    json!({ "sceneName": name }),
                );
            }
            if before.1 != now.1 {
                let state = if now.1 {
                    "OBS_WEBSOCKET_OUTPUT_STARTED"
                } else {
                    "OBS_WEBSOCKET_OUTPUT_STOPPED"
                };
                r.server.emit("RecordStateChanged", intent::OUTPUTS, json!({ "outputActive": now.1, "outputState": state, "outputPath": st.recording_path.map(|p| p.display().to_string()) }));
            }
            if before.2 != now.2 {
                let state = if now.2 {
                    "OBS_WEBSOCKET_OUTPUT_STARTED"
                } else {
                    "OBS_WEBSOCKET_OUTPUT_STOPPED"
                };
                r.server.emit(
                    "StreamStateChanged",
                    intent::OUTPUTS,
                    json!({ "outputActive": now.2, "outputState": state }),
                );
            }
            if before.3 != now.3 {
                r.server.emit(
                    "StudioModeStateChanged",
                    intent::UI,
                    json!({ "studioModeEnabled": now.3 }),
                );
            }
        }
    }

    #[allow(deprecated)]
    fn library_menu(&mut self, ui: &mut egui::Ui, kind: ferrous_core::library::Kind) {
        use ferrous_core::library::Kind;
        let (names, current) = match kind {
            Kind::Profile => (self.library.profiles(), self.active.profile.clone()),
            Kind::Collection => (self.library.collections(), self.active.collection.clone()),
        };
        for n in &names {
            if ui.selectable_label(*n == current, n).clicked() && *n != current {
                self.switch_library(kind, n.clone());
                ui.close();
            }
        }
        ui.separator();
        if ui.button("New").clicked() {
            let name = self.library.unique_name(
                kind,
                if kind == Kind::Profile {
                    "Profile"
                } else {
                    "Scenes"
                },
            );
            match kind {
                Kind::Profile => {
                    let _ = self.library.save_profile(&name, &Settings::default());
                }
                Kind::Collection => {
                    let _ = self
                        .library
                        .save_collection(&name, &SceneCollection::default());
                }
            }
            self.switch_library(kind, name);
            ui.close();
        }
        if widgets::tip(ui.button("Duplicate"), "Duplicate").clicked() {
            let name = self.library.unique_name(kind, &format!("{current} copy"));
            match kind {
                Kind::Profile => {
                    let _ = self.library.save_profile(&name, &self.settings);
                }
                Kind::Collection => {
                    let _ = self.library.save_collection(&name, &self.scenes);
                }
            }
            self.switch_library(kind, name);
            ui.close();
        }
        ui.menu_button("Rename", |ui| {
            let id = egui::Id::new(("rename_lib", kind == Kind::Profile));
            let mut buf = ui
                .data_mut(|d| d.get_temp::<String>(id))
                .unwrap_or_else(|| current.clone());
            let r = ui.text_edit_singleline(&mut buf);
            ui.data_mut(|d| d.insert_temp(id, buf.clone()));
            if (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                || widgets::tip(ui.button("Rename"), "Rename").clicked()
            {
                self.save_scenes_if_changed(true);
                match self.library.rename(kind, &current, &buf) {
                    Ok(new) => {
                        match kind {
                            Kind::Profile => self.active.profile = new,
                            Kind::Collection => self.active.collection = new,
                        }
                        let _ = self.library.set_active(&self.active);
                    }
                    Err(e) => self.toast(format!("Rename failed: {e}"), true),
                }
                ui.data_mut(|d| d.remove::<String>(id));
                ui.close();
            }
        });
        if ui
            .add_enabled(names.len() > 1, egui::Button::new("Remove"))
            .clicked()
        {
            if let Err(e) = self.library.remove(kind, &current) {
                self.toast(e.to_string(), true);
            } else {
                let next = names
                    .iter()
                    .find(|n| **n != current)
                    .cloned()
                    .unwrap_or_default();
                self.switch_library_unsaved(kind, next);
            }
            ui.close();
        }
        if kind == Kind::Collection {
            ui.separator();
            if ui.button("Import from OBS Studio…").clicked() {
                self.obs_wizard = Some(crate::obs_import::Wizard::open());
                ui.close();
            }
        }
    }

    fn switch_library(&mut self, kind: ferrous_core::library::Kind, name: String) {
        // Save the one we're leaving first.
        match kind {
            ferrous_core::library::Kind::Profile => {
                let _ = self
                    .library
                    .save_profile(&self.active.profile, &self.settings);
            }
            ferrous_core::library::Kind::Collection => self.save_scenes_if_changed(true),
        }
        self.switch_library_unsaved(kind, name);
    }

    fn switch_library_unsaved(&mut self, kind: ferrous_core::library::Kind, name: String) {
        match kind {
            ferrous_core::library::Kind::Profile => {
                let s = self.library.load_profile(&name);
                match self.engine.apply_settings(s.clone()) {
                    Ok(()) => {
                        self.settings = s;
                        self.layout = crate::layout::Layout::load_migrated(&mut self.settings.ui);
                        self.active.profile = name;
                        // The dedup cache belongs to the profile we just left.
                        self.saved_settings = None;
                    }
                    Err(e) => {
                        self.toast(format!("Can't switch profile now: {e}"), true);
                        return;
                    }
                }
            }
            ferrous_core::library::Kind::Collection => {
                self.scenes = self.library.load_collection(&name);
                self.saved_scenes = self.scenes.clone();
                self.history.reset(&self.scenes);
                self.active.collection = name;
                self.selected = None;
                self.studio_scene = self.scenes.current;
            }
        }
        let _ = self.library.set_active(&self.active);
    }

    fn dock_contents(&mut self, ui: &mut egui::Ui, d: crate::docks::Dock) {
        use crate::docks::Dock;
        match d {
            Dock::Scenes => self.scenes_dock(ui),
            Dock::Sources => self.sources_dock(ui),
            Dock::Controls => self.controls_dock(ui),
            Dock::Mixer => self.mixer_dock(ui),
            Dock::Soundboard => self.soundboard_dock(ui),
            Dock::Preview | Dock::Vertical => self.canvas_dock(ui, d),
            Dock::Custom(id) => self.custom_dock(ui, id),
            Dock::TikTok => {
                // Built on first use: see `FerrousApp::ensure_tiktok`.
                if !self.tiktok_built {
                    self.ensure_tiktok(ui.ctx());
                }
                match &mut self.tiktok {
                    Some(t) => {
                        let streaming = self.engine.is_streaming();
                        let host = ferrous_tiktok::PanelHost {
                            streaming: streaming
                                || self.starting.iter().any(|(k, _)| *k == StartKind::Stream)
                                || self.session_prompt.is_some(),
                            stream_connected: streaming,
                            chat_connected: t.chat.is_live(),
                            live_since: t.live_since(streaming),
                        };
                        let mut action = ferrous_tiktok::PanelAction::None;
                        theme::card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            widgets::dock_title(ui, "TikTok LIVE");
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    action = t.dock.ui(ui, &host);
                                });
                        });
                        match action {
                            ferrous_tiktok::PanelAction::GoLive => {
                                self.request_start(crate::preflight::Kind::Stream)
                            }
                            ferrous_tiktok::PanelAction::EndLive => {
                                if streaming {
                                    self.perform(HotkeyAction::ToggleStreaming)
                                } else {
                                    // A room can exist while the output is not streaming (creating, or
                                    // waiting for the key). End it explicitly; otherwise End LIVE is a
                                    // dead button in that state.
                                    t.pending = false;
                                    t.dock.stream_stopped();
                                }
                            }
                            _ => {}
                        }
                    }
                    None => {
                        ui.label(RichText::new("TikTok LIVE isn't available: its network helper couldn't start (see the log).").small().color(theme::muted()));
                    }
                }
            }
            Dock::TikTokChat => {
                if !self.tiktok_built {
                    self.ensure_tiktok(ui.ctx());
                }
                match &mut self.tiktok {
                    Some(t) => {
                        let account = t.dock.username();
                        theme::card().show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.set_min_height(ui.available_height());
                            widgets::dock_title(ui, "TikTok LIVE Chat");
                            t.chat.ui(ui, account.as_deref());
                        });
                    }
                    None => {
                        ui.label(RichText::new("TikTok LIVE Chat isn't available: its network helper couldn't start (see the log).").small().color(theme::muted()));
                    }
                }
            }
            Dock::Properties => {
                if self.selected.is_none() {
                    theme::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        widgets::dock_title(ui, "Properties");
                        ui.label(
                            RichText::new("Select a source to edit it.")
                                .small()
                                .color(theme::muted()),
                        );
                    });
                }
                self.properties_dock(ui)
            }
            Dock::Stats => {
                let status = self.engine.status();
                let sys = self.engine.system();
                let destinations = self.engine.destination_status();
                let mixer = self.engine.mixer();
                let input = crate::docks::StatsInput {
                    status: &status,
                    sys: &sys,
                    destinations: &destinations,
                    record_kbps_setting: match self.settings.effective_record_encoder().rate_control
                    {
                        ferrous_core::RateControl::Cbr | ferrous_core::RateControl::Vbr => {
                            self.settings.effective_record_encoder().bitrate_kbps
                        }
                        _ => 40_000,
                    },
                    replay_active: self.engine.is_replay_active(),
                    channels: mixer
                        .channels()
                        .iter()
                        .map(|c| (c.name.lock().clone(), c.buffered_ms(), c.active()))
                        .collect(),
                    links: self.engine.link_stats(),
                    receivers: self.engine.link_receivers(),
                    remote_clients: self.remote.as_ref().map(|r| r.server.client_count()),
                    fps_target: self.settings.video.fps,
                };
                crate::docks::stats_dock(ui, &input, &mut self.settings.ui, &mut self.smooth);
                self.want_tick(Duration::from_millis(250));
            }
            Dock::Performance => {
                let perf = self.engine.perf();
                let only_current = self.settings.ui.perf_current_scene_only;
                let program = self.scenes.current;
                let mut rows = Vec::new();
                for (si, sc) in self.scenes.scenes.iter().enumerate() {
                    if only_current && si != program && si != self.edit_index() {
                        continue;
                    }
                    for it in &sc.items {
                        if let Some(p) = perf.get(&it.id) {
                            rows.push(crate::docks::PerfRow {
                                id: it.id,
                                scene: sc.name.clone(),
                                name: it.name.clone(),
                                kind: it.source.kind_label(),
                                perf: p.clone(),
                            });
                        }
                    }
                }
                let sys = self.engine.system();
                let outputs = self.engine.output_pids();
                let fps = self.engine.status().fps.max(1.0);
                crate::docks::perf_dock(
                    ui,
                    &mut self.perf_state,
                    &rows,
                    &outputs,
                    &sys,
                    fps,
                    &mut self.settings.ui,
                    &mut self.smooth,
                );
                self.want_tick(Duration::from_millis(250));
            }
        }
    }

    /// Each mixer channel's monitoring mode (0 off, 1 monitor only, 2 monitor and output), from
    /// where it is saved: the device settings for Desktop/Mic, the scene item for a source.
    fn channel_monitors(&self) -> std::collections::HashMap<String, u8> {
        let mut m = std::collections::HashMap::new();
        m.insert("desktop".to_string(), self.settings.audio.desktop_monitor);
        m.insert("mic".to_string(), self.settings.audio.mic_monitor);
        for e in &self.settings.audio.extra_inputs {
            m.insert(e.id.clone(), e.monitor);
        }
        for it in self.scenes.scenes.iter().flat_map(|s| &s.items) {
            m.entry(format!("source-{}", it.id))
                .or_insert(it.audio_monitor);
        }
        m
    }

    /// Sets a channel's monitoring as its settings window does (same storage, same effect).
    fn set_channel_monitor(&mut self, id: &str, mode: u8) {
        match id {
            "desktop" | "mic" => {
                if id == "desktop" {
                    self.settings.audio.desktop_monitor = mode;
                    if mode != 0 {
                        self.toast(
                            "Monitoring desktop audio on the same device you hear it on will echo.",
                            false,
                        );
                    }
                } else {
                    self.settings.audio.mic_monitor = mode;
                }
                if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                    self.toast(e.to_string(), true);
                }
            }
            other
                if self
                    .settings
                    .audio
                    .extra_inputs
                    .iter()
                    .any(|e| e.id == other) =>
            {
                if let Some(e) = self
                    .settings
                    .audio
                    .extra_inputs
                    .iter_mut()
                    .find(|e| e.id == other)
                {
                    e.monitor = mode;
                }
                if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                    self.toast(e.to_string(), true);
                }
            }
            other => {
                let item_id: Option<u64> =
                    other.strip_prefix("source-").and_then(|n| n.parse().ok());
                if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                    it.audio_monitor = mode;
                }
            }
        }
    }

    /// Runs an action from a button, hotkey or the remote API.
    pub fn perform(&mut self, action: HotkeyAction) {
        match action {
            HotkeyAction::ToggleStreaming => {
                if self.is_starting(StartKind::Stream) {
                    // Already on its way.
                } else if self.engine.is_streaming() {
                    self.engine.stop_streaming();
                } else if self.tiktok.as_ref().is_some_and(|t| t.enabled()) {
                    // TikTok LIVE: open the Go live popup and create the room; its server URL and
                    // stream key fill the TikTok row when they arrive.
                    if self.session_prompt.is_none() {
                        let (entries, fill) = crate::tiktok::prompt_entries(&self.settings);
                        self.session_prompt = Some(entries);
                        if let Some(t) = &mut self.tiktok {
                            t.request_start(fill);
                        }
                    }
                } else if self
                    .settings
                    .destinations
                    .iter()
                    .any(|d| d.enabled && d.ask_each_time)
                {
                    self.session_prompt = Some(
                        self.settings
                            .destinations
                            .iter()
                            .filter(|d| d.enabled && d.ask_each_time)
                            .map(|d| (d.name.clone(), String::new(), String::new()))
                            .collect(),
                    );
                } else if self.settings.stream.key.trim().is_empty()
                    && self.settings.stream.server.starts_with("rtmp")
                {
                    self.toast("Add your stream key in Settings > Stream first.", true);
                    self.settings_win.open_with(&self.settings, &self.scenes);
                } else {
                    self.eric_gate = false;
                    self.eric_advice = None;
                    self.start_in_background(StartKind::Stream, |c| match c.start_streaming() {
                        Ok(()) => ("Stream starting…".into(), false),
                        Err(e) => (format!("Couldn't start stream: {e}"), true),
                    });
                }
            }
            HotkeyAction::ToggleRecording => {
                if self.is_starting(StartKind::Record) {
                    // Already on its way.
                } else if self.engine.is_recording() {
                    self.engine.stop_recording();
                } else {
                    self.start_in_background(StartKind::Record, |c| match c.start_recording() {
                        Ok(p) => (format!("Recording to {}", p.display()), false),
                        Err(e) => (format!("Couldn't start recording: {e}"), true),
                    });
                }
            }
            HotkeyAction::ToggleReplayBuffer => {
                if self.is_starting(StartKind::Replay) {
                    // Already on its way.
                } else if self.engine.is_replay_active() {
                    self.engine.stop_replay();
                } else {
                    self.start_in_background(StartKind::Replay, |c| match c.start_replay() {
                        Ok(()) => (String::new(), false),
                        Err(e) => (format!("Couldn't start replay buffer: {e}"), true),
                    });
                }
            }
            HotkeyAction::SaveReplay => {
                if let Err(e) = self.engine.save_replay() {
                    self.toast(e.to_string(), true);
                }
            }
            HotkeyAction::SwitchScene { scene } => {
                if let Some(i) = self.scenes.scenes.iter().position(|s| s.name == scene) {
                    if self.studio_mode {
                        self.studio_scene = i;
                    } else {
                        self.scenes.current = i;
                    }
                }
            }
            HotkeyAction::Transition => {
                if self.studio_mode {
                    self.scenes.current = self.studio_scene.min(self.scenes.scenes.len() - 1);
                }
            }
            HotkeyAction::ToggleSourceVisibility { scene, source } => {
                if let Some(sc) = self.scenes.scenes.iter_mut().find(|s| s.name == scene) {
                    if let Some(it) = sc.items.iter_mut().find(|i| i.name == source) {
                        it.visible = !it.visible;
                    }
                }
            }
            HotkeyAction::ToggleMute { channel } => {
                if let Some(ch) = self
                    .engine
                    .mixer()
                    .channels()
                    .into_iter()
                    .find(|c| *c.name.lock() == channel)
                {
                    ch.set_muted(!ch.muted());
                }
            }
            HotkeyAction::PlaySound { pad } => {
                if let Some(p) = self.settings.soundboard.pads.iter().find(|p| p.id == pad) {
                    self.engine.soundboard().play(p);
                }
            }
            HotkeyAction::StopAllSounds => self.engine.soundboard().stop_all(),
        }
    }

    // ------------------------------------------------------ right: controls

    fn mixer_dock(&mut self, ui: &mut egui::Ui) {
        use crate::mixer;
        let mixer_handle = self.engine.mixer();
        let channels: Vec<_> = mixer_handle
            .channels()
            .into_iter()
            .filter(|ch| {
                ch.id == "desktop"
                    || ch.id == "mic"
                    || ch.id == "soundboard"
                    || self
                        .settings
                        .audio
                        .extra_inputs
                        .iter()
                        .any(|e| e.id == ch.id)
                    || ch.active()
            })
            .collect();
        // Which group (if any) a channel belongs to, and whether that group is collapsed into one
        // row. A channel not in any group is always shown on its own.
        let group_of: std::collections::HashMap<String, String> = self
            .settings
            .audio
            .extra_inputs
            .iter()
            .filter_map(|e| e.group.clone().map(|g| (e.id.clone(), g)))
            .collect();
        let collapsed_groups = self.settings.ui.mixer_collapsed_groups.clone();
        // Channels in display order, grouped: `None` is a standalone channel, `Some(name)` is the
        // first appearance of that group (carrying every member, in their original order).
        let mut seen_groups: std::collections::HashSet<String> = std::collections::HashSet::new();
        let rows: Vec<(Option<String>, Vec<Arc<ferrous_audio::AudioChannel>>)> = channels
            .iter()
            .filter_map(|ch| match group_of.get(&ch.id) {
                Some(g) if seen_groups.insert(g.clone()) => {
                    let members: Vec<_> = channels
                        .iter()
                        .filter(|c| group_of.get(&c.id) == Some(g))
                        .cloned()
                        .collect();
                    Some((Some(g.clone()), members))
                }
                Some(_) => None,
                None => Some((None, vec![ch.clone()])),
            })
            .collect();
        // The names given to the permanent channels (desktop/mic keep a separate built-in default;
        // extra channels, e.g. GoXLR's, just carry their own name).
        for ch in &channels {
            let wanted = match ch.id.as_str() {
                "desktop" => Some(if self.settings.audio.desktop_name.trim().is_empty() {
                    "Desktop Audio".to_string()
                } else {
                    self.settings.audio.desktop_name.trim().to_string()
                }),
                "mic" => Some(if self.settings.audio.mic_name.trim().is_empty() {
                    "Mic/Aux".to_string()
                } else {
                    self.settings.audio.mic_name.trim().to_string()
                }),
                id => self
                    .settings
                    .audio
                    .extra_inputs
                    .iter()
                    .find(|e| e.id == id)
                    .map(|e| e.name.clone()),
            };
            if let Some(want) = wanted {
                if *ch.name.lock() != want {
                    *ch.name.lock() = want;
                }
            }
        }
        // Advance every strip's ballistics once per frame.
        for ch in &channels {
            let st = self.strips.entry(ch.id.clone()).or_default();
            st.tick(ch.levels.take(), ch.volume());
        }
        // Demand-driven: a frame is only worth asking for while a bar the user can see would be
        // painted differently (a strip that moved >= 0.5 dB or a pixel, a hold line falling, a clip
        // pulse, a fader easing). A settled meter - digital silence, or a mic whose noise is still -
        // used to arm a 33 ms wake for the life of the process because anything above -60 dBFS
        // counted as "animating"; it now asks for nothing, and `MeterWake` wakes one frame when the
        // audio comes back (see `mixer::MeterWake`).
        self.strips
            .retain(|id, _| channels.iter().any(|c| &c.id == id));
        let moving = channels.iter().any(|c| {
            self.strips
                .get(&c.id)
                .is_some_and(|st| st.needs_frame(c.volume()))
        });
        // Behind a game (or minimised) the meters are only glanced at, and every repaint redraws the
        // whole window out of the game's GPU time: slow them right down. Minimised or occluded asks
        // for nothing at all - nobody can see the bar.
        let hidden = Self::window_hidden(ui.ctx());
        let inactive = ui.ctx().input(|i| i.viewport().focused == Some(false));
        self.meter_drawn = Some(self.frames_seen);
        self.meter_moving = moving && !hidden;
        if moving && !hidden {
            self.pace.wake_in(
                ui.ctx(),
                std::time::Duration::from_millis(if inactive { 100 } else { 33 }),
            );
        }
        let vertical = self.settings.ui.mixer_vertical;
        let mut set_volume: Vec<(String, f32)> = Vec::new();
        let mut open_props = None;
        // Each channel's monitoring, for its quick toggle (🎧).
        let mut toggle_monitor: Option<String> = None;
        let monitors: std::collections::HashMap<String, u8> = self.channel_monitors();
        let mut toggle_layout = false;
        let mut toggle_group: Option<String> = None;
        let mut start_rename: Option<String> = None;
        // The engine's per-slot device errors, for the built-in strips: a mic the engine gave up on
        // is otherwise just silent, and "no device" does not say why. Taken before the card's
        // closure because a strip's `&mut` borrow covers `self.strips`; all `None` on a healthy
        // frame, so the clone allocates nothing.
        let device_errors = self.audio_device_errors.clone();
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Audio Mixer");
            // Loudness verdict: one plain line, a +/-1 LU target band on the meter and the target
            // chip; the raw INT/TP/LRA numbers live behind Details. Reads the mixer the dock already
            // polls - no timer, no extra state.
            let loudness = mixer_handle.master_loudness();
            mixer::loudness::master_loudness(ui, Some(&loudness), mixer_handle.loudness_clock_ms());
            ui.separator();
            let strip_menu = |ui: &mut egui::Ui,
                              ch: &ferrous_audio::AudioChannel,
                              set_volume: &mut Vec<(String, f32)>,
                              open_props: &mut Option<String>,
                              toggle_layout: &mut bool,
                              start_rename: &mut Option<String>| {
                if ui
                    .button(if ch.muted() { "Unmute" } else { "Mute" })
                    .clicked()
                {
                    ch.set_muted(!ch.muted());
                    ui.close();
                }
                if ui.button("Reset volume to 0 dB").clicked() {
                    set_volume.push((ch.id.clone(), 1.0));
                    ui.close();
                }
                if ui.button("Rename…").clicked() {
                    *start_rename = Some(ch.id.clone());
                    ui.close();
                }
                if ui.button("Filters, tracks, monitoring…").clicked() {
                    *open_props = Some(ch.id.clone());
                    ui.close();
                }
                ui.separator();
                if ui
                    .button(if vertical {
                        "Horizontal layout"
                    } else {
                        "Vertical layout"
                    })
                    .clicked()
                {
                    *toggle_layout = true;
                    ui.close();
                }
            };
            if vertical {
                // Equal shares of the dock, capped at MIXER_STRIP_MAX_W, with the
                // leftover split into margins so the group is centred: three
                // strips in a wide dock read as a row, not as a packed corner.
                let mut strips = 0usize;
                let mut headers = 0usize;
                let mut headers_w = 0.0f32;
                for (group, members) in &rows {
                    if let Some(name) = group {
                        headers += 1;
                        let collapsed = collapsed_groups.iter().any(|g| g == name);
                        headers_w += if collapsed { 40.0 } else { 10.0 };
                        if collapsed {
                            continue;
                        }
                    }
                    strips += members.len();
                }
                let (card_w, lead) =
                    mixer_strip_row(ui.available_width(), strips, headers_w, headers + strips);
                egui::ScrollArea::horizontal().show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        // The strip card takes the dock body's height and lets the
                        // strip shrink its rack into it. The old 240 floor made the
                        // card taller than a short dock, so the dock clipped its
                        // bottom - the `0.0 dB` readout went first. 108 is the
                        // shortest height `mixer::strip` lays out cleanly.
                        let h = ui.available_height().max(MIXER_STRIP_MIN_H);
                        ui.add_space(lead);
                        let mut first = true;
                        for (group, members) in &rows {
                            if let Some(name) = group {
                                let collapsed = collapsed_groups.iter().any(|g| g == name);
                                if !first {
                                    ui.add_space(theme::SPACE_XS);
                                }
                                first = false;
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(if collapsed { 40.0 } else { 10.0 }, h),
                                    egui::Sense::hover(),
                                );
                                group_header_vertical(
                                    ui,
                                    rect,
                                    name,
                                    members,
                                    collapsed,
                                    &mut toggle_group,
                                );
                                if collapsed {
                                    continue;
                                }
                            }
                            for ch in members {
                                let st = self.strips.get_mut(&ch.id).unwrap();
                                if !first {
                                    ui.add_space(theme::SPACE_XS);
                                }
                                first = false;
                                let (rect, _) = ui.allocate_exact_size(
                                    Vec2::new(card_w, h),
                                    egui::Sense::hover(),
                                );
                                let mute_t = ui.ctx().animate_bool_with_time(
                                    egui::Id::new(("mute", &ch.id)),
                                    ch.muted(),
                                    0.2,
                                );
                                let name = ch.name.lock().clone();
                                let r = mixer::strip(
                                    ui,
                                    rect,
                                    &mut mixer::StripState {
                                        id: egui::Id::new(("strip", &ch.id)),
                                        name: &name,
                                        gain: ch.volume(),
                                        muted: ch.muted(),
                                        solo: false,
                                        monitor: monitors.get(&ch.id).copied().unwrap_or(0),
                                        colour: None,
                                        mute_t,
                                        active: ch.active(),
                                        meter: st,
                                    },
                                );
                                if let Some(g) = r.new_gain {
                                    set_volume.push((ch.id.clone(), g));
                                }
                                if r.mute_clicked {
                                    ch.set_muted(!ch.muted());
                                }
                                if r.monitor_clicked {
                                    toggle_monitor = Some(ch.id.clone());
                                }
                                r.response.context_menu(|ui| {
                                    strip_menu(
                                        ui,
                                        ch,
                                        &mut set_volume,
                                        &mut open_props,
                                        &mut toggle_layout,
                                        &mut start_rename,
                                    )
                                });
                                r.fader.context_menu(|ui| {
                                    strip_menu(
                                        ui,
                                        ch,
                                        &mut set_volume,
                                        &mut open_props,
                                        &mut toggle_layout,
                                        &mut start_rename,
                                    )
                                });
                            }
                        }
                    });
                });
            } else {
                // The horizontal layout stacks full-width rows (name, meter, fader,
                // readout) inside the dock's own width, so the same rule holds
                // without a divisor: no fixed 86 pt card and no dead column.
                for (group, members) in &rows {
                    if let Some(name) = group {
                        let collapsed = collapsed_groups.iter().any(|g| g == name);
                        ui.push_id(("group", name), |ui| {
                            group_header_horizontal(
                                ui,
                                name,
                                members,
                                collapsed,
                                &mut toggle_group,
                            );
                        });
                        if collapsed {
                            continue;
                        }
                    }
                    for ch in members {
                        let st = self.strips.get_mut(&ch.id).unwrap();
                        ui.push_id(&ch.id, |ui| {
                            let mute_t = ui.ctx().animate_bool_with_time(
                                egui::Id::new(("mute", &ch.id)),
                                ch.muted(),
                                0.2,
                            );
                            let head = ui.horizontal(|ui| {
                                if mute_button(ui, ch.muted(), mute_t).clicked() {
                                    ch.set_muted(!ch.muted());
                                }
                                // Right-hand items first, then the name gets what's
                                // left (truncated), so nothing overprints when narrow.
                                let name = ch.name.lock().clone();
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if icon_button(ui, "⚙", false)
                                        .on_hover_text("Filters, tracks, monitoring")
                                        .clicked()
                                    {
                                        open_props = Some(ch.id.clone());
                                    }
                                    if monitor_button(
                                        ui,
                                        monitors.get(&ch.id).copied().unwrap_or(0),
                                    )
                                    .clicked()
                                    {
                                        toggle_monitor = Some(ch.id.clone());
                                    }
                                    ui.label(
                                        RichText::new(mixer::fmt_db(ch.volume()))
                                            .small()
                                            .color(theme::muted()),
                                    );
                                    let name_w = ui.fonts_mut(|f| {
                                        f.layout_no_wrap(
                                            name.clone(),
                                            egui::FontId::proportional(14.0),
                                            theme::text(),
                                        )
                                        .size()
                                        .x
                                    });
                                    // A slot the engine gave up on explains itself here: without
                                    // this the strip is just silent (the report was "silence with
                                    // no explanation"). The hover carries the slot's own error
                                    // sentence; "no device" is what is left when there is none.
                                    let slot_error = strip_audio_slot(&ch.id)
                                        .and_then(|slot| device_errors[slot].as_deref());
                                    if let Some(error) = slot_error {
                                        if ui.available_width() > name_w + 70.0 {
                                            ui.label(
                                                RichText::new("device error")
                                                    .small()
                                                    .color(theme::warn()),
                                            )
                                            .on_hover_text(error);
                                        }
                                    } else if !ch.active() && ui.available_width() > name_w + 70.0 {
                                        ui.label(
                                            RichText::new("no device")
                                                .small()
                                                .color(theme::muted().linear_multiply(0.7)),
                                        );
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        let r = ui.add(
                                            egui::Label::new(RichText::new(&name).strong())
                                                .truncate(),
                                        );
                                        if !ch.active() {
                                            r.on_hover_text(format!("{name}: no device"));
                                        }
                                    });
                                });
                            });
                            let head_resp = ui.interact(
                                head.response.rect,
                                egui::Id::new(("strip_head", &ch.id)),
                                egui::Sense::click(),
                            );
                            if head_resp.double_clicked() {
                                start_rename = Some(ch.id.clone());
                            }
                            head_resp.context_menu(|ui| {
                                strip_menu(
                                    ui,
                                    ch,
                                    &mut set_volume,
                                    &mut open_props,
                                    &mut toggle_layout,
                                    &mut start_rename,
                                )
                            });
                            let w = ui.available_width();
                            let (meter_rect, _) =
                                ui.allocate_exact_size(Vec2::new(w, 26.0), egui::Sense::hover());
                            mixer::meter(ui, meter_rect, st, false, mute_t, ch.active());
                            let (fader_rect, _) = ui.allocate_exact_size(
                                Vec2::new(w - 10.0, 20.0),
                                egui::Sense::hover(),
                            );
                            let f = mixer::fader(
                                ui,
                                fader_rect,
                                egui::Id::new(("fader", &ch.id)),
                                st,
                                ch.volume(),
                                false,
                                mute_t,
                            );
                            if let Some(g) = f.new_gain {
                                set_volume.push((ch.id.clone(), g));
                            }
                            f.response.context_menu(|ui| {
                                strip_menu(
                                    ui,
                                    ch,
                                    &mut set_volume,
                                    &mut open_props,
                                    &mut toggle_layout,
                                    &mut start_rename,
                                )
                            });
                            ui.add_space(8.0);
                        });
                    }
                }
            }
        });
        for (id, g) in set_volume {
            if let Some(ch) = channels.iter().find(|c| c.id == id) {
                ch.set_volume(g);
            }
            match id.as_str() {
                "desktop" => self.settings.audio.desktop_volume = g,
                "mic" => self.settings.audio.mic_volume = g,
                _ => {
                    if let Some(e) = self
                        .settings
                        .audio
                        .extra_inputs
                        .iter_mut()
                        .find(|e| e.id == id)
                    {
                        e.volume = g;
                    }
                }
            }
        }
        if let Some(id) = toggle_monitor {
            let next = if monitors.get(&id).copied().unwrap_or(0) == 0 {
                2
            } else {
                0
            };
            self.set_channel_monitor(&id, next);
        }
        if let Some(id) = open_props {
            self.audio_props = Some(id);
        }
        if toggle_layout {
            self.settings.ui.mixer_vertical = !vertical;
        }
        if let Some(name) = toggle_group {
            let groups = &mut self.settings.ui.mixer_collapsed_groups;
            if let Some(pos) = groups.iter().position(|g| g == &name) {
                groups.remove(pos);
            } else {
                groups.push(name);
            }
        }
        if let Some(id) = start_rename {
            let current = channels
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.lock().clone())
                .unwrap_or_default();
            self.mixer_rename = Some((id, current));
        }
        self.mixer_rename_window(ui.ctx());
    }

    /// A grid of sound pads: click (or hold, for "While held" pads) to play, right-click to edit or
    /// remove. Laid out like the other docks: the list scrolls, a toolbar sits at the bottom, and
    /// the selected pad's settings open inline underneath the grid.
    fn soundboard_dock(&mut self, ui: &mut egui::Ui) {
        crate::starter_sounds::seed_once(&mut self.settings.soundboard);
        let playing: std::collections::HashSet<String> =
            self.engine.soundboard().playing().into_iter().collect();
        let mut play_now: Vec<usize> = Vec::new();
        let mut release_now: Vec<String> = Vec::new();
        let mut remove_pad: Option<usize> = None;
        let mut add_pad = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Soundboard");
            ui.set_min_height(ui.available_height());
            let list_h = (ui.available_height() - widgets::TOOLBAR_HEIGHT).max(30.0);
            egui::ScrollArea::vertical()
                .id_salt("soundboard_list")
                .max_height(list_h)
                .min_scrolled_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let gap = 6.0;
                    let avail = ui.available_width();
                    let cols = ((avail + gap) / (96.0 + gap)).floor().max(1.0) as usize;
                    let w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).floor();
                    let h = (w * 0.62).clamp(44.0, 64.0);
                    ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                    let n = self.settings.soundboard.pads.len();
                    if n == 0 {
                        ui.label(
                            RichText::new("No sounds yet. Use + below to add one.")
                                .small()
                                .color(theme::muted()),
                        );
                    }
                    for row_start in (0..n).step_by(cols) {
                        ui.horizontal(|ui| {
                            for i in row_start..(row_start + cols).min(n) {
                                let pad = &self.settings.soundboard.pads[i];
                                let is_playing = playing.contains(&pad.id);
                                let selected = self.pad_editor.as_deref() == Some(pad.id.as_str());
                                let base = hex_to_color(&pad.color)
                                    .map(|c| c.linear_multiply(0.55))
                                    .unwrap_or_else(theme::surface);
                                let (rect, resp) =
                                    ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
                                let bg = if is_playing {
                                    base.lerp_to_gamma(Color32::WHITE, 0.25)
                                } else if resp.hovered() {
                                    base.lerp_to_gamma(Color32::WHITE, 0.10)
                                } else {
                                    base
                                };
                                let p = ui.painter_at(rect);
                                p.rect_filled(rect, 6.0, bg);
                                let stroke = if is_playing {
                                    Stroke::new(2.0, theme::ok())
                                } else if selected {
                                    Stroke::new(1.5, theme::text())
                                } else {
                                    Stroke::new(1.0, theme::border())
                                };
                                p.rect_stroke(rect, 6.0, stroke, egui::StrokeKind::Inside);
                                let sub = if pad.file.trim().is_empty() {
                                    Some("no sound set")
                                } else if !pad.hotkey.trim().is_empty() {
                                    Some(pad.hotkey.as_str())
                                } else {
                                    None
                                };
                                let name_pos = if sub.is_some() {
                                    rect.center() - Vec2::new(0.0, 7.0)
                                } else {
                                    rect.center()
                                };
                                p.text(
                                    name_pos,
                                    Align2::CENTER_CENTER,
                                    &pad.name,
                                    egui::FontId::proportional(12.5),
                                    theme::text(),
                                );
                                if let Some(sub) = sub {
                                    p.text(
                                        rect.center() + Vec2::new(0.0, 10.0),
                                        Align2::CENTER_CENTER,
                                        sub,
                                        egui::FontId::proportional(9.5),
                                        theme::muted(),
                                    );
                                }
                                let holding_now = resp.is_pointer_button_down_on();
                                if pad.mode == ferrous_core::PlayMode::Hold {
                                    if holding_now {
                                        play_now.push(i);
                                    } else if self.pads_holding.contains(&pad.id) {
                                        release_now.push(pad.id.clone());
                                    }
                                } else if resp.clicked() {
                                    play_now.push(i);
                                }
                                if holding_now {
                                    self.pads_holding.insert(pad.id.clone());
                                } else {
                                    self.pads_holding.remove(&pad.id);
                                }
                                resp.context_menu(|ui| {
                                    if ui.button("✏  Edit").clicked() {
                                        self.pad_editor = Some(pad.id.clone());
                                        ui.close();
                                    }
                                    if ui.button("🗑  Remove").clicked() {
                                        remove_pad = Some(i);
                                        ui.close();
                                    }
                                });
                            }
                        });
                    }
                    ui.add_space(6.0);
                    self.pad_editor_inline(ui);
                });
            widgets::toolbar(ui, 3, |ui, tb| {
                if tb
                    .button(ui, "+", "Add a sound from a file", true)
                    .clicked()
                {
                    add_pad = true;
                }
                let sel = self.pad_editor.clone();
                if tb
                    .button(ui, "−", "Remove the selected pad", sel.is_some())
                    .clicked()
                {
                    if let Some(id) = sel {
                        remove_pad = self
                            .settings
                            .soundboard
                            .pads
                            .iter()
                            .position(|p| p.id == id);
                    }
                }
                if tb.button(ui, "■", "Stop all sounds", true).clicked() {
                    self.engine.soundboard().stop_all();
                }
            });
        });
        for i in play_now {
            if let Some(pad) = self.settings.soundboard.pads.get(i) {
                self.engine.soundboard().play(pad);
            }
        }
        for id in release_now {
            self.engine.soundboard().release(&id);
        }
        if let Some(i) = remove_pad {
            let id = self.settings.soundboard.pads.remove(i).id;
            if self.pad_editor.as_deref() == Some(id.as_str()) {
                self.pad_editor = None;
            }
        }
        if add_pad {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Sound", &["wav", "mp3", "m4a", "aac", "flac", "wma", "ogg"])
                .pick_file()
            {
                let id = new_pad_id();
                let name = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "New sound".into());
                self.settings.soundboard.pads.push(ferrous_core::SoundPad {
                    id: id.clone(),
                    name,
                    file: path.display().to_string(),
                    ..Default::default()
                });
                self.pad_editor = Some(id);
            }
        }
    }

    /// The selected pad's settings, shown inline under the grid (not in a floating window).
    fn pad_editor_inline(&mut self, ui: &mut egui::Ui) {
        let Some(id) = self.pad_editor.clone() else {
            return;
        };
        let Some(idx) = self
            .settings
            .soundboard
            .pads
            .iter()
            .position(|p| p.id == id)
        else {
            self.pad_editor = None;
            return;
        };
        let mut browse = false;
        let mut close = false;
        let mut preview = false;
        ui.separator();
        ui.horizontal(|ui| {
            widgets::section_title(ui, "Edit pad");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("✖").on_hover_text("Close").clicked() {
                    close = true;
                }
                if ui
                    .small_button("▶")
                    .on_hover_text("Preview this sound")
                    .clicked()
                {
                    preview = true;
                }
            });
        });
        egui::Grid::new(("pad_editor_grid", &id))
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                let pad = &mut self.settings.soundboard.pads[idx];
                widgets::row_label(ui, "Name");
                ui.add(egui::TextEdit::singleline(&mut pad.name).desired_width(f32::INFINITY));
                ui.end_row();
                widgets::row_label(ui, "File");
                ui.horizontal(|ui| {
                    let short = std::path::Path::new(&pad.file)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "(none)".into());
                    if ui.small_button("Browse…").clicked() {
                        browse = true;
                    }
                    ui.add(
                        egui::Label::new(RichText::new(short).small().color(theme::muted()))
                            .truncate(),
                    );
                });
                ui.end_row();
                widgets::row_label(ui, "Hotkey");
                ui.horizontal(|ui| {
                    let valid =
                        pad.hotkey.trim().is_empty() || crate::hotkeys::parse(&pad.hotkey).is_ok();
                    ui.add(
                        egui::TextEdit::singleline(&mut pad.hotkey)
                            .desired_width(110.0)
                            .hint_text("Ctrl+Shift+1"),
                    );
                    ui.label(if valid {
                        RichText::new("✔").color(theme::ok())
                    } else {
                        RichText::new("✖").color(theme::live())
                    });
                });
                ui.end_row();
                widgets::row_label(ui, "Plays");
                egui::ComboBox::from_id_salt("pad_mode")
                    .selected_text(match pad.mode {
                        ferrous_core::PlayMode::OneShot => "One-shot",
                        ferrous_core::PlayMode::Loop => "Loop",
                        ferrous_core::PlayMode::Hold => "While held",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut pad.mode,
                            ferrous_core::PlayMode::OneShot,
                            "One-shot",
                        );
                        ui.selectable_value(&mut pad.mode, ferrous_core::PlayMode::Loop, "Loop");
                        ui.selectable_value(
                            &mut pad.mode,
                            ferrous_core::PlayMode::Hold,
                            "While held",
                        );
                    });
                ui.end_row();
                if pad.mode != ferrous_core::PlayMode::Hold {
                    widgets::row_label(ui, "Pressed again");
                    egui::ComboBox::from_id_salt("pad_retrigger")
                        .selected_text(match pad.retrigger {
                            ferrous_core::Retrigger::Restart => "Restarts it",
                            ferrous_core::Retrigger::Overlap => "Plays another copy",
                            ferrous_core::Retrigger::StopIfPlaying => "Stops it",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut pad.retrigger,
                                ferrous_core::Retrigger::Restart,
                                "Restarts it",
                            );
                            ui.selectable_value(
                                &mut pad.retrigger,
                                ferrous_core::Retrigger::Overlap,
                                "Plays another copy",
                            );
                            ui.selectable_value(
                                &mut pad.retrigger,
                                ferrous_core::Retrigger::StopIfPlaying,
                                "Stops it",
                            );
                        });
                    ui.end_row();
                }
                widgets::row_label(ui, "Volume");
                ui.add(
                    egui::Slider::new(&mut pad.volume, 0.0..=2.0)
                        .custom_formatter(|v, _| crate::mixer::fmt_db(v as f32)),
                );
                ui.end_row();
                widgets::row_label(ui, "Color");
                ui.horizontal(|ui| {
                    let c = hex_to_color(&pad.color).unwrap_or(Color32::GRAY);
                    let mut rgb = [c.r(), c.g(), c.b()];
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        pad.color = color_to_hex(rgb);
                    }
                    if ui.small_button("Default").clicked() {
                        pad.color.clear();
                    }
                });
                ui.end_row();
            });
        if preview {
            let pad = self.settings.soundboard.pads[idx].clone();
            self.engine.soundboard().play(&pad);
        }
        if browse {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Sound", &["wav", "mp3", "m4a", "aac", "flac", "wma", "ogg"])
                .pick_file()
            {
                self.settings.soundboard.pads[idx].file = path.display().to_string();
            }
        }
        if close {
            self.pad_editor = None;
        }
    }

    fn properties_dock(&mut self, ui: &mut egui::Ui) {
        if let Some(id) = self.selected {
            self.properties_contents(ui, id, PropsPart::All);
        }
    }

    /// A source's properties: its settings and transform, its filters, or
    /// both (the Properties dock). The Properties and Filters windows opened
    /// from a source's right-click menu show one part each, as in OBS.
    fn properties_contents(&mut self, ui: &mut egui::Ui, id: u64, part: PropsPart) {
        let info = self.engine.source_info(id);
        let mut refresh_monitors = false;
        let mut refresh_windows = false;
        let mut refresh_devices = false;
        let mut refresh_apps = false;
        let audio_apps = self.audio_apps.clone();
        let scene_names: Vec<String> = {
            let own = self.edit_scene().name.clone();
            self.scenes
                .scenes
                .iter()
                .map(|s| s.name.clone())
                .filter(|n| *n != own)
                .collect()
        };
        let clone_targets: Vec<(u64, String)> = self
            .clonable_items()
            .into_iter()
            .filter(|(i, _)| *i != id)
            .collect();
        let video_devices = self.video_devices.clone();
        let dshow_audio = self.dshow_audio_devices.clone();
        let monitors = self.monitors.clone();
        let windows = self.windows.clone();
        let live_chain = self.engine.mixer().channel(&format!("source-{id}"));
        let Some(item) = self.item_mut(id) else {
            return;
        };
        let dxgi = matches!(item.source, SourceConfig::DxgiDisplayCapture { .. });
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if part == PropsPart::All {
                widgets::dock_title(ui, &format!("Properties · {}", item.source.kind_label()));
            }
            if let Some((_, Some(err))) = &info {
                ui.colored_label(theme::warn(), err);
            }
            if part != PropsPart::Filters {
                match &mut item.source {
                    SourceConfig::DisplayCapture { monitor_index, capture_cursor, max_fps, .. }
                    | SourceConfig::DxgiDisplayCapture { monitor_index, capture_cursor, max_fps, .. } => {
                        ui.horizontal(|ui| {
                            let text = monitors
                                .get(*monitor_index)
                                .map(|m| format!("{} ({}×{})", m.name, m.width, m.height))
                                .unwrap_or_else(|| format!("Display {}", *monitor_index + 1));
                            egui::ComboBox::from_id_salt("monitor").selected_text(text).width(200.0).show_ui(ui, |ui| {
                                for m in &monitors {
                                    ui.selectable_value(monitor_index, m.index, format!("{} ({}×{})", m.name, m.width, m.height));
                                }
                            });
                            if ui.small_button("⟳").clicked() {
                                refresh_monitors = true;
                            }
                        });
                        ui.checkbox(capture_cursor, "Capture cursor");
                        if dxgi {
                            capture_limit_ui_dxgi(ui, max_fps);
                        } else {
                            capture_limit_ui(ui, max_fps);
                        }
                    }
                    SourceConfig::WindowCapture { title_contains, capture_cursor, max_fps, .. } => {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("window")
                                .selected_text(if title_contains.is_empty() { "Select a window" } else { title_contains.as_str() })
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for w in &windows {
                                        let label = if w.process.is_empty() { w.title.clone() } else { format!("[{}] {}", w.process, w.title) };
                                        ui.selectable_value(title_contains, w.title.clone(), label);
                                    }
                                });
                            if ui.small_button("⟳").clicked() {
                                refresh_windows = true;
                            }
                        });
                        ui.label(RichText::new("Matches any window whose title contains this text:").small().color(theme::muted()));
                        ui.text_edit_singleline(title_contains);
                        ui.checkbox(capture_cursor, "Capture cursor");
                        capture_limit_ui(ui, max_fps);
                    }
                    SourceConfig::GameCapture { program, capture_cursor, capture_audio, max_fps } => {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("game_program")
                                .selected_text(if program.is_empty() { "Detect automatically" } else { program.as_str() })
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(program, String::new(), "Detect automatically");
                                    let mut seen = std::collections::BTreeSet::new();
                                    for w in &windows {
                                        if !w.process.is_empty() && seen.insert(w.process.clone()) {
                                            ui.selectable_value(program, w.process.clone(), &w.process);
                                        }
                                    }
                                });
                            if ui.small_button("⟳").clicked() {
                                refresh_windows = true;
                            }
                        });
                        ui.label(RichText::new("Automatic follows the full-screen or borderless game in front, and picks it up again when it restarts. Nothing is injected into the game, so anti-cheat is fine with it.").small().color(theme::muted()));
                        ui.checkbox(capture_cursor, "Capture cursor");
                        capture_limit_ui(ui, max_fps);
                        ui.checkbox(capture_audio, "Capture the game's audio").on_hover_text("Records only the detected game's sound (and programs it starts), into its own mixer channel, so it follows the game and leaves out Discord, music and the like. If Desktop audio is on too, you will hear the game twice: turn one off.");
                    }
                    SourceConfig::Image { path } => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(path.display().to_string()).small());
                            if ui.small_button("Browse…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"]).pick_file() {
                                    *path = p;
                                }
                            }
                        });
                    }
                    SourceConfig::Color { bgra, width, height } => {
                        let mut rgba = [bgra[2], bgra[1], bgra[0], bgra[3]];
                        ui.horizontal(|ui| {
                            widgets::row_label(ui, "Color");
                            if ui.color_edit_button_srgba_unmultiplied(&mut rgba).changed() {
                                *bgra = [rgba[2], rgba[1], rgba[0], rgba[3]];
                            }
                            widgets::row_label(ui, "Size");
                            ui.add(egui::DragValue::new(width).range(1..=7680));
                            ui.add(egui::DragValue::new(height).range(1..=4320));
                        });
                    }
                    SourceConfig::VideoDevice { device, resolution, fps, audio_device, .. } => {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("vdev")
                                .selected_text(if device.is_empty() { "Select a device" } else { device.as_str() })
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for d in &video_devices {
                                        ui.selectable_value(device, d.clone(), d);
                                    }
                                });
                            if ui.small_button("⟳").clicked() {
                                refresh_devices = true;
                            }
                        });
                        let mut custom = resolution.is_some();
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut custom, "Resolution").changed() {
                                *resolution = custom.then_some([1920, 1080]);
                            }
                            if let Some([w, h]) = resolution {
                                ui.add(egui::DragValue::new(w).range(16..=7680));
                                ui.add(egui::DragValue::new(h).range(16..=4320));
                            }
                        });
                        let mut custom_fps = fps.is_some();
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut custom_fps, "FPS").changed() {
                                *fps = custom_fps.then_some(30);
                            }
                            if let Some(f) = fps {
                                ui.add(egui::DragValue::new(f).range(1..=240));
                            }
                        });
                        egui::ComboBox::from_id_salt("adev")
                            .selected_text(audio_device.clone().unwrap_or_else(|| "No device audio".into()))
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(audio_device, None, "No device audio");
                                for d in &dshow_audio {
                                    ui.selectable_value(audio_device, Some(d.clone()), d);
                                }
                            });
                    }
                    SourceConfig::Text { text, from_file, font, size, bgra, outline, background, align, wrap_width } => {
                        let mut use_file = from_file.is_some();
                        if widgets::tip(ui.checkbox(&mut use_file, "Read from file"), "Read from file").changed() {
                            *from_file = if use_file { rfd::FileDialog::new().add_filter("Text", &["txt"]).pick_file() } else { None };
                        }
                        match from_file {
                            Some(p) => {
                                ui.label(RichText::new(p.display().to_string()).small());
                            }
                            None => {
                                ui.add(egui::TextEdit::multiline(text).desired_rows(3).desired_width(f32::INFINITY));
                            }
                        }
                        ui.horizontal(|ui| {
                            widgets::row_label(ui, "Font");
                            ui.add(egui::TextEdit::singleline(font).hint_text("default (Segoe UI)").desired_width(130.0));
                            if ui.small_button("…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().add_filter("Fonts", &["ttf", "otf", "ttc"]).pick_file() {
                                    *font = p.display().to_string();
                                }
                            }
                            ui.add(egui::DragValue::new(size).range(4.0..=512.0).suffix(" px"));
                        });
                        ui.horizontal(|ui| {
                            let mut rgba = [bgra[2], bgra[1], bgra[0], bgra[3]];
                            widgets::row_label(ui, "Color");
                            if ui.color_edit_button_srgba_unmultiplied(&mut rgba).changed() {
                                *bgra = [rgba[2], rgba[1], rgba[0], rgba[3]];
                            }
                            let mut bg = [background[2], background[1], background[0], background[3]];
                            widgets::row_label(ui, "Background");
                            if ui.color_edit_button_srgba_unmultiplied(&mut bg).changed() {
                                *background = [bg[2], bg[1], bg[0], bg[3]];
                            }
                        });
                        ui.horizontal(|ui| {
                            let mut oc = [outline.0[2], outline.0[1], outline.0[0], outline.0[3]];
                            widgets::row_label(ui, "Outline");
                            if ui.color_edit_button_srgba_unmultiplied(&mut oc).changed() {
                                outline.0 = [oc[2], oc[1], oc[0], oc[3]];
                            }
                            ui.add(egui::DragValue::new(&mut outline.1).range(0..=32).suffix(" px"));
                        });
                        ui.horizontal(|ui| {
                            for (a, l) in [(TextAlign::Left, "Left"), (TextAlign::Center, "Center"), (TextAlign::Right, "Right")] {
                                ui.selectable_value(align, a, l);
                            }
                            ui.add(egui::DragValue::new(wrap_width).range(0..=7680).prefix("wrap ").suffix(" px"));
                        });
                    }
                    SourceConfig::LinkReceiver { sender, pin } => {
                        let found = ferrous_link::discovered();
                        egui::ComboBox::from_id_salt("linksrc").selected_text(if sender.is_empty() { "Select a sender" } else { sender.as_str() }).width(220.0).show_ui(ui, |ui| {
                            for a in &found {
                                let pc = if a.computer.is_empty() { String::new() } else { format!(" on {}", a.computer) };
                                let label = format!("{}{pc}  ({}×{} {:?}{})", a.name.trim(), a.width, a.height, a.codec, if a.encrypted { ", PIN" } else { "" });
                                ui.selectable_value(sender, a.name.trim().to_string(), label);
                            }
                            if found.is_empty() {
                                ui.label(RichText::new("No senders found yet…").small().color(theme::muted()));
                                ui.label(
                                    RichText::new("Senders announce themselves on UDP port 47777. If yours never shows up, allow Ferrous Studio through Windows Firewall on both PCs (for Private networks), and make sure Windows sees your network as Private, not Public.")
                                        .small()
                                        .color(theme::muted()),
                                );
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("or address");
                            ui.add(egui::TextEdit::singleline(sender).hint_text("192.168.1.20:47778").desired_width(150.0));
                        });
                        ui.horizontal(|ui| {
                            ui.label("PIN");
                            ui.add(egui::TextEdit::singleline(pin).desired_width(80.0).password(true));
                        });
                        if let Some(st) = ferrous_link::receiver::stats_for(sender) {
                            use std::sync::atomic::Ordering::Relaxed;
                            if st.connected.load(Relaxed) {
                                ui.colored_label(theme::ok(), format!(
                                    "● Connected to {} ({}): {} fps, {:.1} Mbps, ~{} ms latency, {} ms RTT",
                                    st.sender_name.lock(), st.codec.lock(), st.fps.load(Relaxed),
                                    st.kbps.load(Relaxed) as f32 / 1000.0, st.latency_ms.load(Relaxed), st.rtt_ms.load(Relaxed)
                                ));
                            } else if let Some(e) = st.error.lock().clone() {
                                ui.colored_label(theme::warn(), e);
                            }
                        }
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
                    }
                    SourceConfig::ObsPlugin { type_id, settings, .. } => crate::obs_ui::properties(ui, id, type_id, settings),
                    SourceConfig::Plugin { plugin, settings } => {
                        ui.label(RichText::new(plugin.as_str()).small().color(theme::muted()));
                        ui.add(egui::TextEdit::multiline(settings).desired_rows(3).desired_width(f32::INFINITY).hint_text("{ } settings JSON"));
                    }
                    SourceConfig::Clone { source } => {
                        let shown = clone_targets.iter().find(|(i, _)| i == source).map(|(_, n)| n.clone());
                        egui::ComboBox::from_id_salt("clone_of").selected_text(shown.clone().unwrap_or_else(|| "Original missing".into())).width(240.0).show_ui(ui, |ui| {
                            for (i, n) in &clone_targets {
                                ui.selectable_value(source, *i, n);
                            }
                        });
                        if shown.is_none() {
                            ui.colored_label(theme::warn(), "The original was removed. Pick another source.");
                        }
                        ui.label(RichText::new("Shows the original's live picture. Its own filters aren't copied; add this item's own below.").small().color(theme::muted()));
                    }
                    SourceConfig::Scene { name } => {
                        egui::ComboBox::from_id_salt("nested").selected_text(name.clone()).width(200.0).show_ui(ui, |ui| {
                            for n in &scene_names {
                                ui.selectable_value(name, n.clone(), n);
                            }
                        });
                    }
                    SourceConfig::Browser { url, width, height, fps, css } => {
                        ui.add(egui::TextEdit::singleline(url).hint_text("https://…").desired_width(f32::INFINITY));
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(width).range(16..=3840));
                            ui.label("×");
                            ui.add(egui::DragValue::new(height).range(16..=2160));
                            ui.add(egui::DragValue::new(fps).range(1..=60).suffix(" fps"));
                        });
                        ui.label(RichText::new("Custom CSS").small().color(theme::muted()));
                        ui.add(egui::TextEdit::multiline(css).desired_rows(2).desired_width(f32::INFINITY).hint_text("body { background: transparent; }"));
                        ui.label(RichText::new("Rendered by Microsoft Edge (headless), transparent background.").small().color(theme::muted()));
                    }
                    SourceConfig::ApplicationAudio { process } => {
                        ui.horizontal(|ui| {
                            egui::ComboBox::from_id_salt("app")
                                .selected_text(if process.is_empty() { "Select an app" } else { process.as_str() })
                                .width(200.0)
                                .show_ui(ui, |ui| {
                                    for a in &audio_apps {
                                        ui.selectable_value(process, a.clone(), a);
                                    }
                                });
                            if ui.small_button("⟳").clicked() {
                                refresh_apps = true;
                            }
                        });
                        ui.label(RichText::new("Captures just this app's sound (Windows 10 2004 or later).").small().color(theme::muted()));
                    }
                    SourceConfig::Media { input, looping, hw_decode } => {
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(input).hint_text("file path or URL").desired_width(190.0));
                            if ui.small_button("Browse…").clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_file() {
                                    *input = p.display().to_string();
                                }
                            }
                        });
                        ui.checkbox(looping, "Loop");
                        ui.checkbox(hw_decode, "Hardware decoding");
                    }
                    SourceConfig::TestPattern { width, height } => {
                        ui.horizontal(|ui| {
                            widgets::row_label(ui, "Size");
                            ui.add(egui::DragValue::new(width).range(16..=7680));
                            ui.add(egui::DragValue::new(height).range(16..=4320));
                        });
                    }
                    SourceConfig::Group => {
                        ui.label(
                            RichText::new("Groups are edited in the Sources list: move items in or out, and this item's transform applies to the whole group.")
                                .small()
                                .color(theme::muted()),
                        );
                    }
                }
                ui.separator();
                // Position, size, crop and rotation are edited on the canvas
                // (and the right-click Transform menu), as in OBS.
                ui.horizontal(|ui| {
                    widgets::row_label(ui, "Opacity");
                    ui.add(egui::Slider::new(&mut item.transform.opacity, 0.0..=1.0));
                });
                ui.label(
                    RichText::new("Move, resize and rotate this source on the canvas: drag it, drag a handle (Shift: free aspect), Alt + drag a handle to crop. Right-click it for Fit, Center and Rotate.")
                        .small()
                        .color(theme::muted()),
                );
            }
            if part != PropsPart::Settings {
                egui::CollapsingHeader::new(format!("Filters ({})", item.video_filters.len()))
                    .id_salt("vfilters")
                    .show(ui, |ui| crate::filters_ui::video_filters(ui, "vf", &mut item.video_filters));
                if matches!(item.source, SourceConfig::Media { .. } | SourceConfig::VideoDevice { .. } | SourceConfig::ApplicationAudio { .. } | SourceConfig::LinkReceiver { .. }) {
                    egui::CollapsingHeader::new(format!("Audio filters ({})", item.audio_filters.len()))
                        .id_salt("afilters")
                        .show(ui, |ui| crate::filters_ui::audio_filters(ui, "af", &mut item.audio_filters, live_chain.as_ref().map(|c| &c.filters)));
                }
            }
        });
        if refresh_monitors {
            self.monitors = ferrous_capture::list_monitors();
        }
        if refresh_devices {
            self.refresh_devices();
        }
        if refresh_apps {
            self.audio_apps = ferrous_capture::list_audio_apps();
        }
        if refresh_windows
            || (self.windows.is_empty()
                && matches!(
                    self.item_mut(id).map(|i| &i.source),
                    Some(SourceConfig::WindowCapture { .. } | SourceConfig::GameCapture { .. })
                ))
        {
            self.windows = ferrous_capture::list_windows();
        }
    }

    // --------------------------------------------------------------- preview

    /// The mixer owns fader and mute state (and the device filter chains are
    /// edited from the mixer too); settings copied before those changed must
    /// not roll them back.
    fn with_mixer_state(&self, mut new: Settings) -> Settings {
        let (a, b) = (&self.settings.audio, &mut new.audio);
        (b.desktop_volume, b.mic_volume, b.desktop_muted, b.mic_muted) =
            (a.desktop_volume, a.mic_volume, a.desktop_muted, a.mic_muted);
        b.desktop_filters = a.desktop_filters.clone();
        b.mic_filters = a.mic_filters.clone();
        new
    }

    /// Take on settings from the settings window, setup or wizard, keeping
    /// the live dock layout (those windows edit a copy taken earlier).
    fn adopt_settings(&mut self, new: Settings) {
        let vertical_was_off = self.settings.video.vertical.is_none();
        let old = std::mem::replace(&mut self.settings, new);
        crate::layout::keep_layout(&old.ui, &mut self.settings.ui);
        // Settings came from outside the editor: write them even if they match the last save.
        self.saved_settings = None;

        // The editing canvas and the docks follow the mode's primary when the mode changes. `Both`
        // keeps whichever canvas the user was editing; a canvas that no longer exists lands on
        // landscape. A load never reaches here, and an apply that did not move the mode is a no-op
        // (`layout_for_mode_change` returns `None`), so a saved layout and a manual dock are not
        // touched every frame or on every Apply.
        let mode_change = layout_for_mode_change(old.output, self.settings.output);
        if let Some(want) = &mode_change {
            if self.live_output_running() {
                // A running output keeps the canvas it started on. Remember the mode it is still
                // on so the status bar warns until it stops; changing back clears the warning.
                if self.output_mode_deferred == Some(self.settings.output) {
                    self.output_mode_deferred = None;
                } else if self.output_mode_deferred.is_none() {
                    self.output_mode_deferred = Some(old.output);
                }
            } else {
                self.output_mode_deferred = None;
            }
            self.edit_vertical = self.settings.output.primary_is_vertical();
            // Applied after the dock tree is back in place (see `dock_area`): this may be running
            // inside the tree show, which has it moved out.
            self.pending_canvas_layout = Some(want.clone());
        }
        if self.edit_vertical && self.vertical_size().is_none() {
            self.edit_vertical = false;
        }
        if vertical_was_off && self.settings.video.vertical.is_some() && mode_change.is_none() {
            // Turning the canvas on by hand still shows it (the mode switch did not run).
            self.layout.open(crate::layout::Dock::Vertical);
        }
    }

    /// Every card is a dock: drag a tab to snap it beside, above, below or
    /// into another dock, or out of the window to float it.
    fn dock_area(&mut self, ui: &mut egui::Ui) {
        let mut style = crate::layout::style(ui.style().as_ref());
        // The dock tile's left edge shares the chrome's 12 pt gutter, so the
        // status bar's first token lines up with the dock above it
        // (docs/UI-POLISH.md §6.4). `layout::style` defaults the area to a tighter
        // 4; the docks lane owns that default, the call site is here.
        style.dock_area_padding = Some(egui::Margin::same(theme::SPACE_M as i8));
        let locked = self.settings.ui.lock_layout || self.settings.ui.simple_mode;
        let mates = self.layout.mates();
        // The canvas header's centred mode switch reserves its width in the tab title, so a long
        // title ellipsises before it rather than running under the control. One instance for this
        // frame's dock tree (and its floating windows).
        let switch_font = theme::font_ui(theme::TYPE_BODY);
        let switch_w = crate::settings_ui::segmented_width(
            ui,
            &["Landscape", "Vertical", "Both"],
            &switch_font,
            theme::SPACE_L,
        );
        let painter = crate::layout::TabPainter {
            // Studio mode's Preview is the Program view, not an editable canvas: no switch, no
            // reserved gap.
            center_reserve_w: if self.studio_mode { 0.0 } else { switch_w },
        };
        let mut tree = std::mem::replace(
            &mut self.layout.tree,
            egui_stack::DockState::new(Vec::new()),
        );
        // Every dock keeps its tab header, even alone in its tile: it names the dock, carries the
        // close/float actions and is the drag handle. Hiding it left a single tile with only a tiny
        // corner label, which is why the window never matched the design's one-shell look.
        for (_, leaf) in tree.iter_leaves_mut() {
            leaf.tab_bar_hidden = false;
        }
        let mut viewer = DockViewer {
            app: self,
            mates,
            closed: Vec::new(),
            locked,
        };
        egui_stack::DockArea::new(&mut tree)
            .id(egui::Id::new("ember_docks"))
            .style(style)
            // The tab strip is chrome, not the crate's default: 12 pt title inset, the close
            // action in a 20 pt column, a 2 pt accent underline under the active tab
            // (docs/UI-POLISH.md §6.6; the painter lives in `layout.rs`).
            .painter(&painter)
            .hidable_tab_bars(false)
            .tab_context_menus(false)
            .draggable_tabs(!locked)
            .show_close_buttons(!locked)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .show_window_collapse_buttons(false)
            .show_inside(ui, &mut viewer);
        let closed = std::mem::take(&mut viewer.closed);
        self.layout.tree = tree;
        for (d, mate) in closed {
            if let Some(m) = mate {
                self.layout.set_anchor(d, m);
            }
        }
        // A mode change that happened while the tree was shown (the switch lives in a canvas
        // header, inside it) edits the live tree now; one frame later the new canvas is on screen.
        if let Some(want) = self.pending_canvas_layout.take() {
            set_canvas_layout(&mut self.layout, &want, self.viewport.x);
        }
        if self.dock_scrub.is_none() {
            self.layout.ensure_preview();
        }
        // `DockArea` changes the tree in place (tab drags and drops, splits, tab switches,
        // floating-window moves), outside the `Layout` helpers. Rather than diff the whole tree,
        // any input event this frame may have done so: mark it, so the layout is re-serialised
        // only on frames the user actually interacted with.
        if ui.input(|i| !i.events.is_empty()) {
            self.layout.mark_dirty();
        }
        if self.dock_scrub.is_none() {
            self.layout.store(&mut self.settings.ui);
        }
    }

    /// A custom browser dock. On Windows the live page (a WebView2 child
    /// window) is placed over this rect after the frame is drawn; what's
    /// painted here shows while it loads, or while something covers it.
    fn custom_dock(&mut self, ui: &mut egui::Ui, id: u32) {
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, egui::Sense::hover());
        ui.painter().rect_filled(rect, 0.0, theme::bg());
        let Some(cfg) = self
            .settings
            .ui
            .custom_docks
            .iter()
            .find(|c| c.id == id)
            .cloned()
        else {
            ui.put(
                rect,
                egui::Label::new(RichText::new("This dock was removed.").color(theme::muted())),
            );
            return;
        };
        let url = crate::webdock::normalize_url(&cfg.url);
        let error = self.webdocks.error(id).map(str::to_string);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(12.0)), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((rect.height() / 2.0 - 50.0).max(0.0));
                if url.is_empty() {
                    ui.label(RichText::new("No address set").strong());
                    ui.label(
                        RichText::new("View → Docks → Custom Browser Docks…")
                            .small()
                            .color(theme::muted()),
                    );
                    return;
                }
                match &error {
                    Some(e) => {
                        ui.label(RichText::new(e).small().color(theme::warn()));
                    }
                    None if cfg!(windows) => {
                        ui.label(RichText::new("Loading…").color(theme::muted()));
                    }
                    None => {
                        ui.label(
                            RichText::new("Live pages in docks need Windows (WebView2).")
                                .small()
                                .color(theme::muted()),
                        );
                    }
                }
                ui.label(
                    RichText::new(&url)
                        .small()
                        .monospace()
                        .color(theme::muted()),
                );
                if (error.is_some() || cfg!(not(windows))) && ui.button("Open in browser").clicked()
                {
                    crate::webdock::open_external(&url);
                }
            });
        });
        self.web_frames.push(crate::webdock::WebFrame {
            id,
            url,
            rect: rect.intersect(ui.clip_rect()),
            layer: ui.layer_id(),
        });
    }
}

/// The beginner-friendly layer: Simple mode, starting points, the
/// pre-flight check, the command palette and the tour.
impl FerrousApp {
    /// Eric's cheap view of the shell: the scene, the cached encoder verdict and the runtime flags.
    fn eric_status(&self) -> crate::helper::EngineStatus {
        use ferrous_core::SourceConfig;
        let scene = self.edit_scene();
        let (working, found) = match &*self.probe.lock() {
            ProbeState::Done(p) => (
                Some(p.working.iter().map(|e| e.name.to_string()).collect()),
                Some(true),
            ),
            ProbeState::Failed(_) => (None, Some(false)),
            ProbeState::Running => (None, None),
        };
        crate::helper::EngineStatus {
            scene: scene.name.clone(),
            sources: scene
                .items
                .iter()
                .map(|i| crate::helper::SourceState {
                    id: i.id,
                    name: i.name.clone(),
                    visible: i.visible,
                    video: !matches!(&i.source, SourceConfig::ApplicationAudio { .. }),
                    audio: matches!(
                        &i.source,
                        SourceConfig::ApplicationAudio { .. }
                            | SourceConfig::Media { .. }
                            | SourceConfig::Browser { .. }
                    ) || matches!(
                        &i.source,
                        SourceConfig::VideoDevice {
                            audio_device: Some(_),
                            ..
                        } | SourceConfig::GameCapture {
                            capture_audio: true,
                            ..
                        }
                    ),
                    audio_muted: i.audio_muted,
                    audio_tracks: i.audio_tracks,
                    audio_volume: i.audio_volume,
                    error: self.engine.source_info(i.id).and_then(|(_, e)| e),
                    display: match &i.source {
                        SourceConfig::DisplayCapture { monitor_index, .. }
                        | SourceConfig::DxgiDisplayCapture { monitor_index, .. } => {
                            Some(*monitor_index)
                        }
                        _ => None,
                    },
                })
                .collect(),
            working_encoders: working,
            ffmpeg_found: found,
            replay_active: self.engine.is_replay_active(),
            streaming: self.engine.is_streaming(),
            recording: self.engine.is_recording(),
            monitors: self.monitors.len(),
        }
    }

    /// "Check my setup" / the palette: snapshot the host, start the bounded probe job, and show
    /// the in-flight rows. The job owns everything it needs, so the shell only polls it.
    fn start_eric_probes(&mut self) {
        // Settings-only scene verdict, reusing Eric's own rule.
        let status = self.eric_status();
        let scene = crate::helper::check_my_setup(&self.settings, &status)
            .into_iter()
            .find(|a| a.id.starts_with("scene-"));

        // The cached startup encoder test is borrowed only while `start` snapshots it.
        let (rows, job) = {
            let cached = self.probe.lock();
            let encoder_probe = match &*cached {
                ProbeState::Done(p) => Some(&**p),
                _ => None,
            };
            let host = crate::preflight::LiveHost {
                engine: &self.engine,
                probe: encoder_probe,
                scene,
            };
            let mut job =
                crate::preflight::start(&host, &self.settings, crate::preflight::DEFAULT_BUDGET);
            let rows = job.poll();
            (rows, job)
        };
        self.eric_advice = Some(crate::preflight::probe_advice(&rows));
        self.eric_probe = Some(job);
        self.eric_on_demand = true;
        self.eric_gate = false;
        self.eric_sleepy = false;
    }

    fn apply_eric_fix(&mut self, fix: crate::helper::Fix) {
        use crate::helper::Fix;
        match fix {
            Fix::Settings { tab, field, .. } => {
                self.settings_win
                    .open_at_setting(&self.settings, &self.scenes, tab.key(), field);
            }
            Fix::AddSource { .. } => self.open_add_source(),
            Fix::Source { id, .. } => self.selected = Some(id),
            Fix::None { .. } => {}
        }
    }

    /// Per-frame hooks: zoom, Ctrl+K, the palette, pre-flight window, the
    /// tour and troubleshooting.
    fn helpers(&mut self, ctx: &egui::Context) {
        // Interface zoom: the setting and Ctrl +/− agree with each other.
        let z = ctx.zoom_factor();
        if (z - self.scale_applied).abs() > 0.001 {
            self.settings.ui.ui_scale = z.clamp(0.8, 2.0);
            self.scale_applied = z;
        } else if (self.settings.ui.ui_scale - self.scale_applied).abs() > 0.001 {
            let want = self.settings.ui.ui_scale.clamp(0.8, 2.0);
            ctx.set_zoom_factor(want);
            self.scale_applied = want;
        }
        // The floor is in points and the OS minimum in physical pixels: egui translates
        // `MinInnerSize` when it is sent and never rescales it, so without this the point floor
        // silently shrinks at 150 %. Re-sent whenever the zoom the window is actually drawn at
        // changes, and once at startup; every other frame this is one comparison, not a command.
        self.min_sent_for = sync_min_inner_size(ctx, z, self.min_sent_for, self.window_floor);
        // Animations Off also stops fades and sliding (it used to be a separate "Reduce motion").
        theme::sync_access(
            ctx,
            self.settings.ui.high_contrast,
            self.settings.ui.meter_patterns,
            self.settings.ui.motion == 0,
        );

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette.toggle();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            self.settings_win.open_with(&self.settings, &self.scenes);
        }
        // Ctrl+Shift+V: a picture on the clipboard becomes a source. Plain Ctrl+V still pastes
        // text into text fields.
        if ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::V,
            )
        }) {
            self.paste_image_as_source();
        }
        if self.palette.open {
            let items = self.palette_items();
            if let Some(cmd) = self.palette.show(ctx, &items) {
                self.run_command(cmd);
            }
        }
        self.preflight_window(ctx);
        crate::help::troubleshooting(
            ctx,
            &mut self.troubleshooting,
            &mut self.troubleshooting_filter,
        );

        let first_run_over = self.settings.ui.setup_done || self.setup_dismissed;
        if !self.settings.ui.tour_done
            && first_run_over
            && self.setup.is_none()
            && self.wizard.is_none()
        {
            let progress = crate::help::Progress {
                has_source: self.scenes.scenes.iter().any(|s| !s.items.is_empty()),
                recording: self.engine.is_recording(),
            };
            if let crate::help::TourEvent::Done =
                crate::help::tour(ctx, &mut self.tour_step, progress)
            {
                self.settings.ui.tour_done = true;
                let _ = self
                    .library
                    .save_profile(&self.active.profile, &self.settings);
            }
        }

        // The ten-minute idle nudge: one wake at the deadline, moved by input, and only while it
        // has not been shown or dismissed. Eric is Sleepy for it; blockers/warnings still gate.
        let now = ctx.input(|i| i.time);
        if self.eric_last_input <= 0.0 {
            self.eric_last_input = now; // first frame: never start "already idle"
        }
        if ctx.input(|i| !i.events.is_empty()) {
            self.eric_last_input = now;
        }
        let idle = (now - self.eric_last_input).max(0.0);
        if !self.eric_nudged && !self.settings.ui.eric_dismissed {
            if idle >= 10.0 * 60.0 {
                let status = self.eric_status();
                let advice = crate::helper::pre_stream_advice(&self.settings, &status);
                if crate::helper::idle_nudge_due(
                    &status,
                    &advice,
                    std::time::Duration::from_secs_f64(idle),
                    self.eric_nudged,
                ) {
                    self.eric_advice = Some(advice);
                    self.eric_on_demand = false;
                    self.eric_sleepy = true;
                    self.eric_nudged = true;
                    ctx.request_repaint(); // the card is drawn after this hook
                }
            } else {
                // One wake at the ten-minute mark; input moves it. No polling loop.
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(10.0 * 60.0 - idle));
            }
        }
    }
}

impl FerrousApp {
    /// Once a frame: start the stream when its TikTok LIVE room is ready, end the room when the stream
    /// stops, and keep the dock's settings saved.
    fn tiktok_tick(&mut self) {
        let streaming = self.engine.is_streaming()
            || self.is_starting(StartKind::Stream)
            || self.session_prompt.is_some();
        let Some(t) = &mut self.tiktok else { return };
        t.watch_stream(streaming);
        t.chat.animate = self.settings.ui.motion > 0;
        t.chat.poll();
        t.persist(false);
        let Some(result) = t.poll_start() else { return };
        match result {
            Ok(creds) => match (t.fill.take(), &mut self.session_prompt) {
                (Some(i), Some(entries)) if i < entries.len() => {
                    entries[i].1 = creds.server.clone();
                    entries[i].2 = creds.key.clone();
                }
                // The popup was closed meanwhile: the room isn't used.
                _ => t.watch_stream(false),
            },
            // An expired sign-in is fixed in the dock (it offers Sign in again); a manual key
            // paste would just fail the same way.
            Err(ferrous_tiktok::Error::Login(msg)) => {
                t.fill = None;
                self.toast(format!("TikTok LIVE: {msg}"), true);
            }
            Err(e) => {
                t.fill = None;
                self.toast(
                    format!(
                        "TikTok LIVE: {e}. Paste the server URL and key yourself, or try again."
                    ),
                    true,
                );
            }
        }
    }

    /// Writes the profile when its settings changed since the last successful save.
    fn save_settings(&mut self) {
        let Ok(json) = serde_json::to_string(&self.settings) else {
            return;
        };
        if self.saved_settings.as_deref() == Some(json.as_str()) {
            return;
        }
        if self
            .library
            .save_profile(&self.active.profile, &self.settings)
            .is_ok()
        {
            self.saved_settings = Some(json);
        }
    }
}

impl eframe::App for FerrousApp {
    fn on_exit(&mut self) {
        self.save_settings();
        if let Some(t) = &mut self.tiktok {
            t.shutdown();
        }
    }

    /// egui's own layout state (panel sizes, floating windows) is saved by
    /// eframe; we also save settings so dock visibility survives a crash.
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.save_settings();
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(10)
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        crate::startup::begin_frame();
        self.frames_seen = self.frames_seen.saturating_add(1);
        self.tick_wait = None;
        self.viewport = ui.ctx().content_rect().size();
        self.fit_builtin_layout();
        self.fix_tiny_window(ui.ctx());
        // The window redraws at most `max_fps` times a second, however many things ask for a
        // repaint (preview frames, meters, input): on a 240 Hz display it otherwise drew ~190
        // frames a second. Every source asks through `FramePace`, which anchors the next deadline
        // to the start of this frame; a frame that starts too soon is still drawn (eframe cannot
        // skip a pass), but its requests land on the same deadline instead of drifting into a
        // second, off-phase frame.
        self.pace.set_max_fps(self.settings.ui.max_fps);
        self.pace.present();
        // The system monitor samples 1 Hz only while a dock shows its data.
        let sysmon = self.layout.is_open(crate::layout::Dock::Stats)
            || self.layout.is_open(crate::layout::Dock::Performance);
        if sysmon != self.sysmon_active {
            self.sysmon_active = sysmon;
            self.engine.set_system_monitor_active(sysmon);
        }
        let ctx = ui.ctx().clone();
        // Ctrl+Shift+F12: save a PNG of this window (for bug reports and docs) under the settings folder.
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::F12)) {
            ctx.request_screenshot(move |img| {
                let dir = ferrous_core::paths::config_dir().join("screenshots");
                let _ = std::fs::create_dir_all(&dir);
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0);
                let path = dir.join(format!("Ferrous Studio {stamp}.png"));
                let [w, h] = img.size;
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                let msg = match image::RgbaImage::from_raw(w as u32, h as u32, rgba)
                    .map(|i| i.save(&path))
                {
                    Some(Ok(())) => format!("Screenshot saved to {}", path.display()),
                    Some(Err(e)) => format!("Couldn't save the screenshot: {e}"),
                    None => "Couldn't save the screenshot".to_string(),
                };
                log::info!("{msg}");
            });
        }
        let (tid, tglass, tmotion) = match self.settings_win.theme_preview() {
            Some((i, g, m)) => (i.to_string(), g, m),
            None => (
                self.settings.ui.theme.clone(),
                self.settings.ui.glass,
                self.settings.ui.motion,
            ),
        };
        theme::sync(&ctx, &tid, tglass, tmotion);
        theme::paint_backdrop(&ctx);
        self.tick(&ctx);
        self.poll_hotkeys(&ctx);
        self.sync_multiview(&ctx);
        self.pace.set_pointer_state(
            ctx.input(|i| i.pointer.any_down()),
            self.eric_advice.is_some(),
        );

        egui::Panel::top("top")
            .exact_size(theme::top_bar_height())
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::chrome())
                    .inner_margin(egui::Margin::symmetric(theme::SPACE_M as i8, 0)),
            )
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .exact_size(theme::status_bar_height())
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::chrome())
                    .inner_margin(egui::Margin::symmetric(theme::SPACE_M as i8, 0)),
            )
            .show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::chrome()))
            .show(ui, |ui| self.dock_area(ui));

        let probe = self.probe.lock().clone();
        if self.settings_win.open {
            self.settings_win.link_ports = self
                .engine
                .link_stats()
                .into_iter()
                .map(|(n, p, _)| (n, p))
                .collect();
            self.settings_win.goxlr = self.goxlr.clone();
            self.settings_win.hotkey_status = self.hotkeys.status();
            // The dialog's floor and default size are clamped to the display's usable area, so a
            // 150 % display or a raised UI zoom cannot make it larger than the screen.
            self.settings_win.work_area = self.work_area;
            // What this PC can do, for "reset to recommended" and the canvas warning. Cached inside
            // the engine (one probe per process), so this is a cheap read every frame.
            self.settings_win.facts = self.engine.hardware_facts();
        }
        self.eric_overlay(&ctx);
        match self.settings_win.show(&ctx, &probe) {
            SettingsAction::None => {}
            SettingsAction::Reprobe => {
                self.probe = settings_ui::start_probe(&self.settings.ffmpeg_path, ctx.clone());
            }
            SettingsAction::Apply(new) => {
                let new = *new;
                let ffmpeg_changed = new.ffmpeg_path != self.settings.ffmpeg_path;
                let new = self.with_mixer_state(new);
                match self.engine.apply_settings(new.clone()) {
                    Ok(()) => {
                        self.adopt_settings(new);
                        self.settings_win.rebase_baseline();
                        if let Err(e) = self
                            .library
                            .save_profile(&self.active.profile, &self.settings)
                        {
                            self.toast(format!("Couldn't save settings: {e}"), true);
                        }
                        if ffmpeg_changed {
                            self.probe =
                                settings_ui::start_probe(&self.settings.ffmpeg_path, ctx.clone());
                        }
                    }
                    Err(e) => self.toast(e.to_string(), true),
                }
            }
        }
        if let ProbeState::Failed(e) = &probe {
            if !self.toasts.iter().any(|t| t.text == *e) && self.preview_serial % 600 == 1 {
                self.toast(e.clone(), true);
            }
        }
        self.audio_props_window(&ctx);
        self.source_windows(&ctx);
        self.import_report_window(&ctx);
        self.obs_wizard_window(&ctx);
        self.session_prompt_window(&ctx);
        self.tiktok_tick();
        let probe_state = self.probe.lock().clone();
        // First run: open setup automatically.
        if !self.settings.ui.setup_done && self.setup.is_none() && !self.setup_dismissed {
            self.setup = Some(crate::setup::Setup::new(&self.settings));
        }
        let display = self
            .monitors
            .first()
            .map(|m| (m.width, m.height))
            .filter(|(w, h)| *w > 0 && *h > 0)
            .unwrap_or((
                self.settings.video.base_width,
                self.settings.video.base_height,
            ));
        let setup_out = self.setup.as_mut().map(|s| {
            let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
            s.show(&ctx, &probe_state, display, ffmpeg)
        });
        match setup_out {
            Some(crate::setup::Outcome::Close { completed }) => {
                self.setup = None;
                self.setup_dismissed = true;
                if completed {
                    self.settings.ui.setup_done = true;
                    let _ = self
                        .library
                        .save_profile(&self.active.profile, &self.settings);
                }
            }
            Some(crate::setup::Outcome::Apply(new)) => {
                let new = *new;
                self.setup = None;
                self.setup_dismissed = true;
                let new = self.with_mixer_state(new);
                match self.engine.apply_settings(new.clone()) {
                    Ok(()) => {
                        self.adopt_settings(new);
                        let _ = self
                            .library
                            .save_profile(&self.active.profile, &self.settings);
                        self.toast("Benchmark recommendations applied", false);
                    }
                    Err(e) => self.toast(e.to_string(), true),
                }
            }
            _ => {}
        }
        let outcome = self
            .wizard
            .as_mut()
            .map(|w| w.show(&ctx, &probe_state, &self.monitors));
        if let Some(outcome) = outcome {
            match outcome {
                crate::wizard::Outcome::Open => {}
                crate::wizard::Outcome::Cancel => self.wizard = None,
                crate::wizard::Outcome::Apply(new) => {
                    let new = *new;
                    self.wizard = None;
                    let new = self.with_mixer_state(new);
                    match self.engine.apply_settings(new.clone()) {
                        Ok(()) => {
                            self.adopt_settings(new);
                            let _ = self
                                .library
                                .save_profile(&self.active.profile, &self.settings);
                            self.toast("Auto-configuration applied", false);
                        }
                        Err(e) => self.toast(e.to_string(), true),
                    }
                }
            }
        }
        self.helpers(&ctx);
        // The on-demand "Check my setup" job: poll once per frame and wake at 50 ms while it runs.
        let (rows, finished) = match self.eric_probe.as_mut() {
            Some(job) => {
                let rows = job.poll();
                (Some(rows), job.finished())
            }
            None => (None, false),
        };
        if let Some(rows) = rows {
            self.eric_advice = Some(crate::preflight::probe_advice(&rows));
        }
        if finished {
            self.eric_probe = None;
        } else if self.eric_probe.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.projector_window(&ctx);
        self.source_projector_window(&ctx);
        self.resize_confirm_window(&ctx);
        self.multiview_window(&ctx);
        self.history_tick(&ctx);
        self.add_source_window(&ctx);
        self.report_window(&ctx);
        self.toasts_overlay(&ctx);
        self.custom_docks_window(&ctx);
        // Last, once everything that could cover a page has been drawn.
        let frames = std::mem::take(&mut self.web_frames);
        let ids: Vec<u32> = self.settings.ui.custom_docks.iter().map(|c| c.id).collect();
        self.webdocks.sync(&ctx, frame, frames, &ids);
        // The meters' edge wake follows the dock: only a mixer that drew this pass and can be seen
        // may wake the window, and while the UI already animated it the thread stands down.
        self.meter_wake.set_mode(
            if self.meter_drawn != Some(self.frames_seen) || Self::window_hidden(&ctx) {
                crate::mixer::MeterMode::Off
            } else if self.meter_moving {
                crate::mixer::MeterMode::Animating
            } else {
                crate::mixer::MeterMode::Settled
            },
        );
        // Which widgets the pointer is over, for the pointer-frame decision. A change is drawn by
        // the next sampled frame; by itself it never schedules one.
        let hovered = ctx.interaction_snapshot(|s| {
            let mut ids: Vec<u64> = s.hovered.iter().map(|id| id.value()).collect();
            ids.sort_unstable();
            ids
        });
        let hover_changed = hovered != self.hover_ids;
        self.hover_ids = hovered;
        self.pace.set_pointer_hover(hover_changed);
        self.schedule_idle_tick(&ctx);
        // The shell's own GPU cost: hand over the last completed UI-pass sample and add this frame's
        // timestamp pair to the last layer (a no-op unless a stats consumer is watching). This is
        // the `ui` term of the perf log's `gpu busy` line.
        self.ui_gpu.set_collecting(self.engine.is_gpu_timestamps());
        if let Some(ms) = self.ui_gpu.take_sample() {
            self.engine.report_ui_gpu(ms);
        }
        self.ui_gpu.paint(&ctx);
        crate::startup::end_frame(&ctx);
    }
}

impl Drop for FerrousApp {
    fn drop(&mut self) {
        self.save_scenes_if_changed(true);
        // Persist mixer volumes.
        let _ = self
            .library
            .save_profile(&self.active.profile, &self.settings);
    }
}

/// Kind, duration and the kind's own options.
fn transition_editor(ui: &mut egui::Ui, salt: &str, t: &mut ferrous_core::Transition) {
    egui::ComboBox::from_id_salt(salt)
        .selected_text(t.kind.label())
        .width(ui.available_width())
        .height(400.0)
        .show_ui(ui, |ui| {
            for k in TransitionKind::all() {
                let same = std::mem::discriminant(&k) == std::mem::discriminant(&t.kind);
                if ui.selectable_label(same, k.label()).clicked() && !same {
                    t.kind = k;
                }
            }
        });
    ui.add(
        egui::DragValue::new(&mut t.duration_ms)
            .range(0..=10_000)
            .speed(10)
            .suffix(" ms"),
    );
    transition_options(ui, &mut t.kind);
}

fn transition_options(ui: &mut egui::Ui, kind: &mut TransitionKind) {
    match kind {
        TransitionKind::FadeToColor { bgra } => {
            let mut rgb = [bgra[2], bgra[1], bgra[0]];
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                *bgra = [rgb[2], rgb[1], rgb[0], 255];
            }
        }
        TransitionKind::Swipe { direction } | TransitionKind::Slide { direction } => {
            egui::ComboBox::from_id_salt("tdir")
                .selected_text(format!("{direction:?}"))
                .show_ui(ui, |ui| {
                    for d in [
                        TransitionDirection::Left,
                        TransitionDirection::Right,
                        TransitionDirection::Up,
                        TransitionDirection::Down,
                    ] {
                        ui.selectable_value(direction, d, format!("{d:?}"));
                    }
                });
        }
        TransitionKind::Luma {
            wipe,
            image,
            softness,
            invert,
        } => {
            let current = image
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| wipe.clone());
            ui.horizontal(|ui| {
                ui.image(egui::load::SizedTexture::new(
                    wipe_thumb(ui.ctx(), wipe, image.as_deref()).id(),
                    Vec2::new(48.0, 27.0),
                ));
                ui.menu_button(RichText::new(current).small(), |ui| {
                    ui.set_max_width(6.0 * 70.0);
                    egui::Grid::new("wipes").spacing([6.0, 6.0]).show(ui, |ui| {
                        for (i, name) in ferrous_core::import_obs::LUMA_WIPES.iter().enumerate() {
                            let tex = wipe_thumb(ui.ctx(), name, None);
                            let selected = image.is_none() && wipe == name;
                            let b = egui::Button::image(egui::load::SizedTexture::new(
                                tex.id(),
                                Vec2::new(64.0, 36.0),
                            ))
                            .selected(selected);
                            if ui.add(b).on_hover_text(*name).clicked() {
                                *wipe = name.to_string();
                                *image = None;
                                ui.close();
                            }
                            if i % 6 == 5 {
                                ui.end_row();
                            }
                        }
                    });
                    ui.separator();
                    if ui.button("Custom image…").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Image", &["png", "jpg", "jpeg", "bmp", "webp"])
                            .pick_file()
                        {
                            *image = Some(p);
                        }
                        ui.close();
                    }
                });
            });
            ui.label(RichText::new("Softness").small().color(theme::muted()));
            ui.spacing_mut().slider_width = (ui.available_width() - 50.0).max(40.0);
            ui.add(egui::Slider::new(softness, 0.0..=1.0).max_decimals(2));
            ui.checkbox(invert, "Invert");
        }
        TransitionKind::Stinger { path, cut_point_ms } => {
            if ui.small_button("Choose video…").clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("Video", &["webm", "mov", "mp4", "mkv"])
                    .pick_file()
                {
                    *path = p;
                }
            }
            ui.label(
                RichText::new(
                    path.file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
                .small(),
            );
            ui.add(
                egui::DragValue::new(cut_point_ms)
                    .range(0..=10_000)
                    .prefix("cut at ")
                    .suffix(" ms"),
            );
        }
        TransitionKind::Matte {
            path,
            layout,
            invert,
        } => {
            if ui.small_button("Choose matte video…").clicked() {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("Video", &["webm", "mov", "mp4", "mkv"])
                    .pick_file()
                {
                    *path = p;
                }
            }
            ui.label(
                RichText::new(
                    path.file_name()
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
                .small(),
            );
            egui::ComboBox::from_id_salt("matte_layout")
                .selected_text(layout.label())
                .show_ui(ui, |ui| {
                    for l in ferrous_core::scene::MatteLayout::ALL {
                        ui.selectable_value(layout, l, l.label());
                    }
                });
            ui.checkbox(invert, "Invert (white = outgoing)");
            ui.label(RichText::new("White parts of the video show the new scene, black parts the old one. Set the duration to the video's length.").small().color(theme::muted()));
        }
        _ => {}
    }
}

/// A small preview of a luma wipe (cached in egui's memory).
fn wipe_thumb(
    ctx: &egui::Context,
    wipe: &str,
    image: Option<&std::path::Path>,
) -> egui::TextureHandle {
    let id = egui::Id::new(("wipe_thumb", wipe, image));
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let (w, h) = (96u32, 54u32);
    let map = ferrous_render::transitions::luma_map(wipe, image, w, h);
    // Show it as the wipe looks a third of the way in: switched area in the accent colour.
    let rgba: Vec<u8> = map
        .iter()
        .flat_map(|l| {
            let v = *l as f32 / 255.0;
            let k = 0.12 + 0.88 * (1.0 - v);
            [
                (theme::accent().r() as f32 * k) as u8,
                (theme::accent().g() as f32 * k) as u8,
                (theme::accent().b() as f32 * k) as u8,
                255,
            ]
        })
        .collect();
    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
    let tex = ctx.load_texture(format!("wipe-{wipe}"), img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}

fn open_folder(path: &std::path::Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(not(windows))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

// ------------------------------------------------------------ shell widgets
//
// The chrome's shared shapes (docs/UI-POLISH.md §6). They are plain shapes on
// an allocated rect: no texture, no extra pass, the same cost class as the
// widgets they replace.

/// What sits in an action row's 20 pt icon gutter.
#[derive(Clone, Copy)]
enum Lead<'a> {
    /// A vector icon, in the ink the caller means (red for the record dot).
    Icon(Icon, Color32),
    /// A text glyph, for the two footer rows that have no vector icon.
    Glyph(&'a str),
    /// Nothing: the label still starts after the gutter, so the column holds.
    None,
}

/// The one secondary action style: surface fill and a hairline at rest, the
/// hover/pressed fills, the accent tint plus rail when selected, the icon in the
/// 20 pt gutter and the label 8 pt after it, disabled ink at 40 %.
fn secondary_action(
    ui: &mut egui::Ui,
    lead: Lead<'_>,
    label: &str,
    selected: bool,
    enabled: bool,
    size: Vec2,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let radius = theme::radius_control();
    let hover = enabled && resp.hovered();
    let down = enabled && resp.is_pointer_button_down_on();
    let fill = if !enabled {
        theme::control_fill()
    } else if down {
        theme::pressed_fill()
    } else if hover {
        theme::hover_fill()
    } else if selected {
        theme::selected_fill()
    } else {
        theme::control_fill()
    };
    let ink = if enabled {
        theme::text()
    } else {
        theme::disabled(theme::text())
    };
    let p = ui.painter();
    p.rect_filled(rect, radius, fill);
    // One separator per surface: selected rows carry the rail instead of a border.
    if !selected {
        p.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::line_soft()),
            StrokeKind::Inside,
        );
    } else {
        theme::selection_rail(p, rect, radius, theme::accent());
    }
    if resp.has_focus() {
        p.rect_stroke(rect, radius, theme::focus_ring(), StrokeKind::Inside);
    }
    let gutter = Rect::from_min_size(
        egui::pos2(rect.left() + theme::SPACE_M, rect.top()),
        Vec2::new(theme::icon_column(), size.y),
    );
    match lead {
        Lead::Icon(icon, tint) => icons::paint(
            p,
            Rect::from_center_size(gutter.center(), Vec2::splat(14.0)),
            icon,
            if enabled { tint } else { theme::disabled(tint) },
            1.7,
        ),
        Lead::Glyph(glyph) => {
            p.text(
                gutter.center(),
                Align2::CENTER_CENTER,
                glyph,
                theme::font_ui(theme::TYPE_BODY),
                ink,
            );
        }
        Lead::None => {}
    }
    p.text(
        egui::pos2(
            rect.left() + theme::SPACE_M + theme::icon_column() + theme::SPACE_S,
            rect.center().y,
        ),
        Align2::LEFT_CENTER,
        label,
        theme::font_ui(theme::TYPE_BODY),
        ink,
    );
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, selected, label));
    resp
}

/// A disclosure row on the action grid: the chevron in the 20 pt gutter, the
/// label where action labels start, hover as a fill, the focus ring. The caller
/// owns the open state (it is per-dock temp data).
fn disclosure_row(ui: &mut egui::Ui, label: &str, open: bool, height: f32) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let ink = if resp.hovered() {
        theme::text()
    } else {
        theme::muted()
    };
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, theme::radius_control(), theme::hover_fill());
    }
    if resp.has_focus() {
        p.rect_stroke(
            rect,
            theme::radius_control(),
            theme::focus_ring(),
            StrokeKind::Inside,
        );
    }
    // The chevron: two arms of one 4 pt step, pointing right when closed and
    // down when open.
    let cx = rect.left() + theme::SPACE_M + theme::icon_column() / 2.0;
    let cy = rect.center().y;
    let a = theme::SPACE_XS;
    let stroke = Stroke::new(1.7, ink);
    if open {
        p.line_segment(
            [
                egui::pos2(cx - a, cy - a / 2.0),
                egui::pos2(cx, cy + a / 2.0),
            ],
            stroke,
        );
        p.line_segment(
            [
                egui::pos2(cx, cy + a / 2.0),
                egui::pos2(cx + a, cy - a / 2.0),
            ],
            stroke,
        );
    } else {
        p.line_segment(
            [
                egui::pos2(cx - a / 2.0, cy - a),
                egui::pos2(cx + a / 2.0, cy),
            ],
            stroke,
        );
        p.line_segment(
            [
                egui::pos2(cx + a / 2.0, cy),
                egui::pos2(cx - a / 2.0, cy + a),
            ],
            stroke,
        );
    }
    p.text(
        egui::pos2(
            rect.left() + theme::SPACE_M + theme::icon_column() + theme::SPACE_S,
            cy,
        ),
        Align2::LEFT_CENTER,
        label,
        theme::font_ui(theme::TYPE_BODY),
        ink,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, label));
    resp
}

/// The `Simple | Advanced` segmented control: the one `settings_ui::segmented` component, with the
/// same equal segments, selected fill + 2 pt rail, hover lift, focus ring and arrow-key handling as
/// the canvas header's mode switch. Returns the mode the user picked.
fn mode_switch(ui: &mut egui::Ui, simple: bool) -> Option<bool> {
    let labels = ["Simple", "Advanced"];
    let tips = [
        Some("Just scenes, sources, the preview, the mixer and the big buttons."),
        Some("Every panel and menu: studio mode, transitions, filters, stats, more."),
    ];
    crate::settings_ui::segmented(
        ui,
        "title_mode",
        "Mode",
        None,
        &labels,
        usize::from(!simple),
        &[true, true],
        &tips,
        theme::font_ui(theme::TYPE_BODY),
        theme::control_height(),
    )
    .map(|index| index == 0)
}

struct DockViewer<'a> {
    app: &'a mut FerrousApp,
    /// Each dock's panel-mate at the start of the frame.
    mates: std::collections::HashMap<crate::layout::Dock, crate::layout::Dock>,
    closed: Vec<(crate::layout::Dock, Option<crate::layout::Dock>)>,
    locked: bool,
}

/// Height of the hidden tab bar's drag strip, kept for the dock style. Tab bars are not hidden any
/// more, so this only feeds `layout::style`.
pub const CORNER_TITLE_H: f32 = 16.0;

impl egui_stack::TabViewer for DockViewer<'_> {
    type Tab = crate::layout::Dock;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        egui::Id::new(("dock", tab.id()))
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        use crate::layout::Dock;
        match tab {
            Dock::Preview if self.app.studio_mode => "Preview  ·  Program".into(),
            Dock::Preview if self.app.editing_vertical() => "Preview  ·  Vertical".into(),
            Dock::Properties => match self.app.selected.and_then(|id| {
                self.app
                    .item_mut(id)
                    .map(|i| i.source.kind_label().to_string())
            }) {
                Some(kind) => format!("Properties · {kind}").into(),
                None => "Properties".into(),
            },
            Dock::Vertical => match self.app.vertical_size() {
                Some((w, h)) => format!("Vertical Canvas · {}×{}", w as u32, h as u32).into(),
                None => "Vertical Canvas".into(),
            },
            Dock::Custom(id) => match self
                .app
                .settings
                .ui
                .custom_docks
                .iter()
                .find(|c| c.id == *id)
            {
                Some(c) => c.name.clone().into(),
                None => "Custom Dock".into(),
            },
            d => d.title().into(),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, tab: &mut Self::Tab) {
        // The canvas docks carry the output-mode switch in their header, centred between the tab
        // title and the close/grip actions. Drawn as a foreground area over the tab bar; the tab
        // painter reserves its width so the title ellipsises first.
        if matches!(
            *tab,
            crate::layout::Dock::Preview | crate::layout::Dock::Vertical
        ) && !self.app.studio_mode
        {
            let body = ui.max_rect();
            let pad = theme::pad();
            let bar = Rect::from_min_max(
                egui::pos2(body.left() - pad, body.top() - pad - theme::tab_height()),
                egui::pos2(body.right() + pad, body.top() - pad),
            );
            // One live control for the one `Settings.output`: the Preview owns it whenever that
            // dock is open (in `Both` both headers are on screen), otherwise the canvas that is
            // (a vertical-only layout closes the Preview). The other header echoes the same value
            // read-only, so the two can never disagree - both read the one settings value.
            let owner =
                canvas_switch_owner(*tab, self.app.layout.is_open(crate::layout::Dock::Preview));
            if owner == *tab {
                self.app.canvas_header_switch(ui, bar, *tab);
            } else {
                canvas_output_echo_ui(
                    ui,
                    &self.app.settings,
                    bar,
                    egui::Id::new(("canvas_header_output_echo", tab.id())),
                );
            }
        }
        // The tab body paints the flat glass film; this adds the concept's top-to-bottom falloff
        // and lit top/left edge before the content, so it sits behind rows and controls.
        theme::glass_body(ui.painter(), ui.max_rect(), theme::radius());
        if let crate::layout::Dock::Custom(id) = *tab {
            self.app.custom_dock(ui, id);
        } else if tab.is_canvas() {
            self.app.canvas_dock(ui, *tab);
        } else {
            theme::in_dock(|| self.app.dock_contents(ui, *tab));
        }
    }

    fn is_closeable(&self, tab: &Self::Tab) -> bool {
        self.app.layout.can_close(*tab) && !self.locked
    }

    fn on_close(&mut self, tab: &mut Self::Tab) -> egui_stack::tab_viewer::OnCloseResponse {
        if !self.app.layout.can_close(*tab) {
            return egui_stack::tab_viewer::OnCloseResponse::Ignore;
        }
        self.closed.push((*tab, self.mates.get(tab).copied()));
        egui_stack::tab_viewer::OnCloseResponse::Close
    }

    fn scroll_bars(&self, tab: &Self::Tab) -> [bool; 2] {
        // Scenes and Sources scroll their own lists, so their toolbars stay pinned at the bottom.
        if tab.is_canvas()
            || matches!(
                tab,
                crate::layout::Dock::Scenes | crate::layout::Dock::Sources
            )
        {
            [false, false]
        } else {
            [false, true]
        }
    }
}

/// Which part of a source's properties to show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PropsPart {
    All,
    Settings,
    Filters,
}

/// Size of the mixer's small icon buttons (mute, monitoring, settings), so they line up.
const ICON_BUTTON: Vec2 = Vec2::new(22.0, 20.0);

/// A collapsed group's combined level (loudest member), 0.0-1.0.
fn group_peak(members: &[Arc<ferrous_audio::AudioChannel>]) -> f32 {
    members.iter().map(|m| m.peak()).fold(0.0f32, f32::max)
}

/// The mixer's horizontal (list) layout: one thin row for a channel group, meter and mute only
/// while collapsed (no fader, so a group can't have its members' levels dragged out of balance
/// by accident); expanded, just a header above the full strips.
fn group_header_horizontal(
    ui: &mut egui::Ui,
    name: &str,
    members: &[Arc<ferrous_audio::AudioChannel>],
    collapsed: bool,
    toggle: &mut Option<String>,
) {
    let all_muted = members.iter().all(|m| m.muted());
    ui.horizontal(|ui| {
        if ui
            .small_button(if collapsed { "▸" } else { "▾" })
            .on_hover_text(if collapsed { "Expand" } else { "Collapse" })
            .clicked()
        {
            *toggle = Some(name.to_string());
        }
        if mute_button(ui, all_muted, if all_muted { 1.0 } else { 0.0 }).clicked() {
            for m in members {
                m.set_muted(!all_muted);
            }
        }
        ui.label(RichText::new(format!("{name} ({})", members.len())).strong());
        if !members.iter().any(|m| m.active()) {
            ui.label(
                RichText::new("not detected")
                    .small()
                    .color(theme::muted().linear_multiply(0.7)),
            );
        }
    });
    if collapsed {
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 10.0), egui::Sense::hover());
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 3.0, theme::surface().linear_multiply(0.4));
        let peak = group_peak(members).clamp(0.0, 1.0);
        if peak > 0.0 {
            p.rect_filled(
                Rect::from_min_max(
                    rect.min,
                    Pos2::new(rect.min.x + rect.width() * peak, rect.max.y),
                ),
                3.0,
                theme::ok(),
            );
        }
        ui.add_space(8.0);
    }
}

/// The mixer's vertical (strip) layout: a slim collapsed tile beside the full-width strips.
fn group_header_vertical(
    ui: &mut egui::Ui,
    rect: Rect,
    name: &str,
    members: &[Arc<ferrous_audio::AudioChannel>],
    collapsed: bool,
    toggle: &mut Option<String>,
) {
    let p = ui.painter_at(rect);
    p.rect_filled(rect.shrink(1.0), 6, theme::surface().linear_multiply(0.35));
    let resp = ui.interact(rect, egui::Id::new(("group_v", name)), egui::Sense::click());
    if collapsed {
        let all_muted = members.iter().all(|m| m.muted());
        let meter_rect = Rect::from_min_max(
            rect.min + Vec2::new(6.0, 8.0),
            rect.max - Vec2::new(6.0, 24.0),
        );
        p.rect_filled(meter_rect, 3.0, theme::surface().linear_multiply(0.5));
        let peak = group_peak(members).clamp(0.0, 1.0);
        if peak > 0.0 {
            let h = meter_rect.height() * peak;
            p.rect_filled(
                Rect::from_min_max(
                    Pos2::new(meter_rect.min.x, meter_rect.max.y - h),
                    meter_rect.max,
                ),
                3.0,
                theme::ok(),
            );
        }
        p.text(
            rect.center_bottom() - Vec2::new(0.0, 14.0),
            Align2::CENTER_CENTER,
            name,
            egui::FontId::proportional(10.0),
            theme::text(),
        );
        if all_muted {
            p.text(
                rect.center_top() + Vec2::new(0.0, 8.0),
                Align2::CENTER_CENTER,
                "🔇",
                egui::FontId::proportional(12.0),
                theme::live(),
            );
        }
        if resp.clicked() {
            *toggle = Some(name.to_string());
        }
    } else {
        p.text(
            rect.center_top() + Vec2::new(0.0, 10.0),
            Align2::CENTER_CENTER,
            format!("▾ {name}"),
            egui::FontId::proportional(10.5),
            theme::text(),
        );
        if resp.clicked() {
            *toggle = Some(name.to_string());
        }
    }
    let resp = if collapsed {
        resp.on_hover_text(format!(
            "{name}: click to expand, or right-click to mute/unmute all"
        ))
    } else {
        resp
    };
    resp.context_menu(|ui| {
        let all_muted = members.iter().all(|m| m.muted());
        if ui
            .button(if all_muted { "Unmute all" } else { "Mute all" })
            .clicked()
        {
            for m in members {
                m.set_muted(!all_muted);
            }
            ui.close();
        }
    });
}

/// Speaker button that crossfades to red when muted.
fn mute_button(ui: &mut egui::Ui, muted: bool, t: f32) -> egui::Response {
    let fill = theme::surface().lerp_to_gamma(theme::live().linear_multiply(0.55), t);
    ui.add_sized(
        ICON_BUTTON,
        egui::Button::new(RichText::new(if muted { "🔇" } else { "🔊" }).size(11.0)).fill(fill),
    )
    .on_hover_text(if muted { "Unmute" } else { "Mute" })
}

/// A mixer icon button at the shared size; `on` fills it with the accent.
fn icon_button(ui: &mut egui::Ui, icon: &str, on: bool) -> egui::Response {
    let b = egui::Button::new(RichText::new(icon).size(11.0).color(if on {
        theme::on(theme::accent())
    } else {
        theme::text()
    }));
    let b = if on {
        b.fill(theme::accent())
    } else {
        b.fill(theme::surface())
    };
    ui.add_sized(ICON_BUTTON, b)
}

/// Monitoring on/off (🎧), lit while you can hear the channel: like OBS's monitor toggle, it
/// switches between Off and "Monitor and output" (both other modes are in the channel's settings).
fn monitor_button(ui: &mut egui::Ui, mode: u8) -> egui::Response {
    let tip = match mode {
        1 => "Monitoring: monitor only (not in the output). Click to turn off.",
        2 => "Monitoring: on (you hear it, and it's in the output). Click to turn off.",
        _ => "Monitoring: off. Click to hear this channel through your monitoring device.",
    };
    icon_button(ui, "🎧", mode != 0).on_hover_text(tip)
}

/// "Fit to screen" that respects rotation: the rotated box's bounds are
/// scaled to fit the canvas and centred.
fn fit_rotated(t: &Transform, src_w: u32, src_h: u32, cw: f32, ch: f32) -> Transform {
    let w = src_w.saturating_sub(t.crop[0] + t.crop[2]).max(1) as f32;
    let h = src_h.saturating_sub(t.crop[1] + t.crop[3]).max(1) as f32;
    let (c, s) = t.rotation_cs();
    let (bw, bh) = (w * c.abs() + h * s.abs(), w * s.abs() + h * c.abs());
    let k = (cw / bw).min(ch / bh);
    let (ow, oh) = (w * k, h * k);
    Transform {
        x: (cw - ow) / 2.0,
        y: (ch - oh) / 2.0,
        scale_x: k,
        scale_y: k,
        ..*t
    }
}

/// "Limit capture framerate": off captures as fast as the canvas can use (a little above its rate), on caps it.
fn capture_limit_ui(ui: &mut egui::Ui, max_fps: &mut u32) {
    ui.horizontal(|ui| {
        let mut on = *max_fps > 0;
        if ui
            .checkbox(&mut on, "Limit capture framerate")
            .on_hover_text("Captures no more pictures a second than this. Every captured picture costs a copy on the graphics card, so a window or game that doesn't need the full canvas rate (a chat window, a map, a secondary monitor) is cheaper at 30 or less. Off: automatic, a little above the canvas rate. Needs Windows 11 22H2 or later; older versions capture every frame.")
            .changed()
        {
            *max_fps = if on { 30 } else { 0 };
        }
        if *max_fps > 0 {
            ui.add(egui::DragValue::new(max_fps).range(1..=240).suffix(" fps"));
        }
    });
}

/// "Limit capture framerate" for DXGI: Desktop Duplication acquires at most 60
/// pictures a second, so automatic means 60 (not the canvas rate), and the
/// control stops at 60 instead of promising more.
fn capture_limit_ui_dxgi(ui: &mut egui::Ui, max_fps: &mut u32) {
    ui.horizontal(|ui| {
        let mut on = *max_fps > 0;
        if ui
            .checkbox(&mut on, "Limit capture framerate")
            .on_hover_text("Captures no more pictures a second than this. DXGI captures up to 60 a second. Off: automatic, 60 a second. Every captured picture costs a copy on the graphics card, so a monitor that needs less than the full canvas rate is cheaper at 30 or less.")
            .changed()
        {
            *max_fps = if on { 30 } else { 0 };
        }
        if *max_fps > 0 {
            ui.add(egui::DragValue::new(max_fps).range(1..=60).suffix(" fps"));
        } else {
            ui.label(
                RichText::new("Automatic (60 fps)")
                    .small()
                    .color(theme::muted()),
            );
        }
    });
    if *max_fps > 60 {
        ui.label(
            RichText::new("DXGI captures up to 60 pictures a second; higher values are capped.")
                .small()
                .color(theme::muted()),
        );
    }
}

/// The hover sentence on a canvas header that only echoes the output-mode switch: the Preview
/// dock's copy owns the control (see [`canvas_switch_owner`]).
const CANVAS_ECHO_TIP: &str = "Change this in the Preview dock";

/// The three segments' hover text in an echo header: one sentence, on every segment.
const CANVAS_ECHO_TIPS: [Option<&str>; 3] = [Some(CANVAS_ECHO_TIP); 3];

/// Which canvas dock's header carries the **live** output-mode switch while `canvas` is drawing:
/// the Preview whenever it is open, otherwise the canvas itself (a vertical-only layout closes the
/// Preview, and that header then owns the control).
///
/// Exactly one open canvas header owns it in every mode, so `Both` never has two live controls for
/// one value. The other header draws [`canvas_output_echo_ui`]: the same `Settings.output`, read
/// from the same settings, with no way to write it back.
fn canvas_switch_owner(canvas: crate::layout::Dock, preview_open: bool) -> crate::layout::Dock {
    use crate::layout::Dock;
    if canvas == Dock::Preview || !preview_open {
        canvas
    } else {
        Dock::Preview
    }
}

/// The canvas header's whole output-mode control: the `Landscape · Vertical · Both` segments in
/// their floating area over the header. Returns the mode the user picked, or `None`. Free so the
/// headless tests can click the real control without building an engine; the header calls exactly
/// this and then [`apply_output_pick`].
fn canvas_output_switch_ui(
    ui: &mut egui::Ui,
    settings: &Settings,
    bar: Rect,
    id: egui::Id,
) -> Option<OutputMode> {
    canvas_output_control(ui, settings, bar, id, false)
}

/// The read-only echo in the canvas header that does not own the switch: the same segments and the
/// same selected mode, every segment disabled, and one hover sentence saying where the control is.
/// It returns nothing, so it cannot write `Settings.output`; both headers read that one value, so
/// they cannot disagree.
fn canvas_output_echo_ui(ui: &mut egui::Ui, settings: &Settings, bar: Rect, id: egui::Id) {
    let _ = canvas_output_control(ui, settings, bar, id, true);
}

/// [`canvas_output_switch_ui`]'s body; `echo` paints the same control read-only (see
/// [`canvas_output_echo_ui`]).
fn canvas_output_control(
    ui: &mut egui::Ui,
    settings: &Settings,
    bar: Rect,
    id: egui::Id,
    echo: bool,
) -> Option<OutputMode> {
    let font = theme::font_ui(theme::TYPE_BODY);
    let labels = ["Landscape", "Vertical", "Both"];
    let width = crate::settings_ui::segmented_width(ui, &labels, &font, theme::SPACE_L);
    let pos = egui::pos2(
        bar.center().x - width / 2.0,
        bar.center().y - theme::control_height() / 2.0,
    );
    let has_vertical = settings.video.vertical.is_some();
    // A live control lists each choice's size; the echo has nothing to choose, so it builds none.
    let sizes: Vec<String> = if echo {
        Vec::new()
    } else {
        OutputMode::ALL
            .iter()
            .map(|mode| {
                if *mode != OutputMode::Landscape && !has_vertical {
                    "Turn on the vertical canvas in Settings → Video → Canvas.".to_string()
                } else {
                    crate::settings_ui::output_consequence_for(settings, *mode)
                }
            })
            .collect()
    };
    let sized_tips: Vec<Option<&str>> = sizes.iter().map(|size| Some(size.as_str())).collect();
    let tips: &[Option<&str>] = if echo { &CANVAS_ECHO_TIPS } else { &sized_tips };
    let enabled = if echo {
        [false, false, false]
    } else {
        [true, has_vertical, has_vertical]
    };
    let selected = OutputMode::ALL
        .iter()
        .position(|mode| *mode == settings.output)
        .unwrap_or(0);
    let detail = format!(", {}", crate::settings_ui::output_sessions_text(settings));
    egui::Area::new(id)
        .fixed_pos(pos)
        // Middle, not Foreground: above the dock body it belongs to, below a modal window
        // (Settings) that may overlap the header.
        .order(egui::Order::Middle)
        .show(ui.ctx(), |ui| {
            ui.set_width(width);
            crate::settings_ui::segmented(
                ui,
                "canvas_header_mode",
                "Output mode",
                Some(&detail),
                &labels,
                selected,
                &enabled,
                tips,
                font.clone(),
                theme::control_height(),
            )
        })
        .inner
        .map(|index| OutputMode::ALL[index])
}

/// Writes an output-mode pick into a draft settings document the way the canvas header must before
/// the engine sees it: the current mode is a no-op, and a mode that needs the vertical canvas is
/// refused while the profile has none. Returns the mode now selected, or `None` when nothing moved.
///
/// [`FerrousApp::set_output_mode`] calls this on the clone it then hands to the engine, so the
/// headless test exercises the same decision and the same write.
fn apply_output_pick(settings: &mut Settings, picked: OutputMode) -> Option<OutputMode> {
    if settings.output == picked {
        return None;
    }
    if picked != OutputMode::Landscape && settings.video.vertical.is_none() {
        return None;
    }
    settings.output = picked;
    Some(picked)
}

/// The Sources dock's `Editing: Landscape | Vertical` switch. It only returns the new editing
/// canvas; navigation state, not a scene write (the caller repaints). Disabled segments explain
/// themselves through `tips`. Free so the headless tests can click the real control.
fn canvas_edit_switch_ui(
    ui: &mut egui::Ui,
    mode: OutputMode,
    has_vertical: bool,
    editing_vertical: bool,
) -> Option<bool> {
    // Landscape is the primary in Landscape and Both; Vertical is the primary alone, so the
    // landscape canvas is not composed then. Land a broken Vertical-with-no-canvas profile on
    // the canvas that does exist.
    let landscape_enabled = mode != OutputMode::Vertical || !has_vertical;
    let vertical_enabled = has_vertical;
    let tips = [
        if !landscape_enabled {
            Some(
                "This profile outputs the 9:16 canvas only. Choose Both in Settings → Stream \
                 to edit the 16:9 one.",
            )
        } else {
            None
        },
        if !vertical_enabled {
            Some(
                "The vertical canvas is off. Turn it on in Settings → Video → Canvas to edit \
                 it.",
            )
        } else if mode == OutputMode::Landscape {
            Some(
                "A vertical destination still uses this canvas. Editing it here changes what \
                 that destination streams.",
            )
        } else {
            None
        },
    ];
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
        ui.label(
            RichText::new("Editing")
                .font(theme::font_ui(theme::TYPE_MICRO))
                .color(theme::muted()),
        )
        .on_hover_text(
            "Which canvas the eye and the Transform commands edit. The Preview follows it.",
        );
        let selected = usize::from(editing_vertical);
        picked = crate::settings_ui::segmented(
            ui,
            "sources_edit_canvas",
            "Editing canvas",
            None,
            &["Landscape", "Vertical"],
            selected,
            &[landscape_enabled, vertical_enabled],
            &tips,
            theme::font_ui(theme::TYPE_MICRO),
            theme::control_height_compact(),
        )
        .map(|index| index == 1);
    });
    picked
}

/// Which of the three device slots `kind` is, in `Mixer::device_states` order: the audio crate's
/// own `DeviceKind::index` is private to it.
fn audio_slot(kind: ferrous_audio::DeviceKind) -> usize {
    use ferrous_audio::DeviceKind;
    match kind {
        DeviceKind::Input => 0,
        DeviceKind::Output => 1,
        DeviceKind::Monitor => 2,
    }
}

/// The device slot a mixer strip plays from, for the two built-in channels.
fn strip_audio_slot(id: &str) -> Option<usize> {
    match id {
        "mic" => Some(audio_slot(ferrous_audio::DeviceKind::Input)),
        "desktop" => Some(audio_slot(ferrous_audio::DeviceKind::Output)),
        _ => None,
    }
}

/// The toasts one drained batch of engine device notices becomes: each notice's **own sentence**, in
/// the order the engine published them, with a notice identical to the one shown last collapsed to
/// nothing. `shown` is carried across frames by the shell, not reset per batch, so a device that
/// keeps failing is reported once - and the first report for it is never dropped, because it is the
/// one that sets `shown`.
///
/// Only a notice's own text is produced (one clone per notice to carry it in `shown`); an empty
/// batch returns an empty `Vec` without touching the heap, which is the ordinary frame.
fn device_notice_toasts(
    notices: Vec<ferrous_audio::DeviceNotice>,
    shown: &mut Option<(ferrous_audio::DeviceKind, String)>,
) -> Vec<(String, bool)> {
    let mut toasts = Vec::new();
    for notice in notices {
        if shown
            .as_ref()
            .is_some_and(|(kind, message)| *kind == notice.kind && *message == notice.message)
        {
            continue;
        }
        *shown = Some((notice.kind, notice.message.clone()));
        toasts.push((notice.message, notice.error));
    }
    toasts
}

/// The eye's write on the canvas being edited. Vertical toggles that item's
/// [`ferrous_core::VerticalPlacement`] (created from the automatic layout on first use) and leaves
/// `SceneItem.visible` alone; landscape is the item's own visible flag and leaves the vertical
/// placement alone. Returns whether a value was toggled.
fn toggle_source_visibility(
    scenes: &mut SceneCollection,
    edit_scene: usize,
    id: u64,
    editing_vertical: bool,
    vertical: Option<(u32, u32)>,
    main: (u32, u32),
) -> bool {
    if editing_vertical {
        let Some((vw, vh)) = vertical else {
            return false;
        };
        let Some(scene) = scenes.scenes.get_mut(edit_scene) else {
            return false;
        };
        if let Some(placement) = scene.vertical_placement_mut(id, (vw, vh), main) {
            placement.visible = !placement.visible;
            return true;
        }
        false
    } else if let Some(item) = scenes
        .scenes
        .iter_mut()
        .flat_map(|scene| scene.items.iter_mut())
        .find(|item| item.id == id)
    {
        item.visible = !item.visible;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::{
        audio_slot, device_notice_toasts, hotkey_event, mixer_strip_row, pointer_need,
        strip_audio_slot, HotkeyEvent, PointerNeed, MIXER_STRIP_MAX_W,
    };
    use std::time::Duration;

    /// One engine device notice becomes exactly one toast, in the engine's own words. A repeat of
    /// the notice already shown - in the same batch or on a later frame - is collapsed, so a
    /// device that keeps failing is reported once and its **first** report is the one kept.
    #[test]
    fn a_device_notice_becomes_one_toast_and_a_repeat_is_collapsed() {
        use ferrous_audio::{DeviceKind, DeviceNotice};
        let failing = DeviceNotice {
            kind: DeviceKind::Input,
            message: "\"USB Microphone\" keeps returning a stream error after 5 reopens in a row; \
                      not reopening it again. Check it in Windows sound settings, or choose \
                      another device in Settings (microphone)"
                .to_string(),
            error: true,
            serial: 7,
        };
        let mut shown = None;
        // The engine collapses a consecutive run in its own ring; a repeat that survives a take
        // (the ring was empty when the device failed the same way again) is still one report.
        let toasts = device_notice_toasts(vec![failing.clone(), failing.clone()], &mut shown);
        assert_eq!(toasts, vec![(failing.message.clone(), true)]);
        // A later frame's repeat is the same report, not a second toast.
        assert!(device_notice_toasts(vec![failing.clone()], &mut shown).is_empty());
        // What was shown is the notice's own sentence, still naming the device.
        let (kind, message) = shown.expect("the first notice is the one kept");
        assert_eq!(kind, DeviceKind::Input);
        assert!(message.contains("USB Microphone"), "{message}");
    }

    /// A notice that names a device keeps that label, and two devices' notices are two toasts: the
    /// collapse is on the whole notice, never on the slot alone.
    #[test]
    fn a_notice_with_a_device_label_is_not_swallowed() {
        use ferrous_audio::{DeviceKind, DeviceNotice};
        let notice = |kind: DeviceKind, message: &str, serial: u64| DeviceNotice {
            kind,
            message: message.to_string(),
            error: true,
            serial,
        };
        let mic = notice(
            DeviceKind::Input,
            "\"USB Microphone\" was disconnected; using the system default \"Speakers\" until it \
             comes back",
            1,
        );
        let desk = notice(
            DeviceKind::Output,
            "\"Headphones (Realtek Audio)\" was disconnected; using the system default \
             \"Speakers\" until it comes back",
            2,
        );
        let mut shown = None;
        let toasts = device_notice_toasts(vec![mic.clone(), desk.clone()], &mut shown);
        assert_eq!(
            toasts,
            vec![(mic.message.clone(), true), (desk.message.clone(), true)],
            "in the engine's order, one toast each"
        );
        assert!(toasts[0].0.contains("USB Microphone"));
        assert!(toasts[1].0.contains("Headphones (Realtek Audio)"));
    }

    /// The mixer's two built-in strips are the two device slots; a soundboard or an extra input
    /// has no engine slot of its own and never borrows one.
    #[test]
    fn the_mixers_device_rows_map_to_the_engine_slots() {
        use ferrous_audio::DeviceKind;
        assert_eq!(strip_audio_slot("mic"), Some(audio_slot(DeviceKind::Input)));
        assert_eq!(
            strip_audio_slot("desktop"),
            Some(audio_slot(DeviceKind::Output))
        );
        assert_eq!(strip_audio_slot("soundboard"), None);
        assert_eq!(strip_audio_slot("goxlr-1"), None);
        // The three slots are distinct, so one error cannot land on another row.
        assert_ne!(
            audio_slot(DeviceKind::Input),
            audio_slot(DeviceKind::Output)
        );
        assert_ne!(
            audio_slot(DeviceKind::Output),
            audio_slot(DeviceKind::Monitor)
        );
    }

    /// The source row's toggle column is fixed: three compact slots plus the 8 pt
    /// insets on both sides leave a name even in a narrow dock (the old layout let
    /// the eye move when the lock appeared, and a long name pushed the column).
    #[test]
    fn a_source_row_keeps_a_fixed_toggle_column() {
        let slots = 3.0 * crate::theme::control_height_compact();
        let insets = 2.0 * crate::theme::SPACE_S;
        let name_min = 40.0;
        assert!(
            slots + insets + name_min <= 160.0,
            "a 160 pt dock must still show part of the name ({} + {} + {})",
            slots,
            insets,
            name_min
        );
        // The eye is one slot wide in every row, whatever the state.
        assert_eq!(crate::theme::control_height_compact(), 24.0);
    }

    /// The strip row divides the dock evenly, caps the card, and centres the
    /// group when there is room to spare; a narrow dock keeps the floor and
    /// scrolls.
    #[test]
    fn mixer_strips_share_the_dock_and_centre_the_group() {
        // The reported case: three strips in a ~660 pt dock.
        let (card, lead) = mixer_strip_row(660.0, 3, 0.0, 3);
        assert_eq!(card, MIXER_STRIP_MAX_W);
        let used = 3.0 * card + 2.0 * crate::theme::SPACE_XS;
        assert!((lead - (660.0 - used) / 2.0).abs() < 1e-3, "{lead}");
        assert!(lead > 0.0);

        // 1..=8 strips: never wider than the cap, never narrower than the floor
        // while the dock has room, and the row never overflows the dock.
        for n in 1..=8usize {
            let (card, lead) = mixer_strip_row(1200.0, n, 0.0, n);
            assert!(
                (crate::mixer::STRIP_MIN_W..=MIXER_STRIP_MAX_W).contains(&card),
                "n={n} card={card}"
            );
            let used = card * n as f32 + (n - 1) as f32 * crate::theme::SPACE_XS;
            assert!(used <= 1200.0 + 1e-3, "n={n} used={used}");
            assert!(
                (lead - (1200.0 - used) / 2.0).abs() < 1e-3,
                "n={n} lead={lead}"
            );
        }

        // A group header takes its width out of the share, not off the cards
        // (measured where the share is inside the strip's own range, so the cap
        // does not hide the difference).
        let (with_header, _) = mixer_strip_row(200.0, 2, 10.0, 3);
        let (without, _) = mixer_strip_row(200.0, 2, 0.0, 2);
        assert!(with_header < without, "{with_header} vs {without}");

        // A narrow dock: the floor, no lead, and the scroll bar takes over.
        let (card, lead) = mixer_strip_row(300.0, 6, 0.0, 6);
        assert_eq!(card, crate::mixer::STRIP_MIN_W);
        assert_eq!(lead, 0.0);

        // Nothing to divide.
        assert_eq!(mixer_strip_row(500.0, 0, 0.0, 0), (0.0, 0.0));
    }

    /// A pointer move only asks for a frame when the window is not already drawing faster than
    /// the poll, and a drag is immediate.
    #[test]
    fn a_pointer_move_only_asks_for_a_frame_when_nothing_else_draws() {
        let fast = Duration::from_millis(16);
        let poll = Duration::from_millis(50);

        // A live preview, hover animation or Eric frame already samples the pointer.
        assert_eq!(
            pointer_need(false, false, false, fast, poll),
            PointerNeed::None
        );
        // Nothing else is drawing: poll at 20 Hz (or wait the remainder of the poll).
        assert_eq!(
            pointer_need(false, false, false, Duration::from_millis(1000), poll),
            PointerNeed::After(50)
        );
        assert_eq!(
            pointer_need(
                false,
                false,
                false,
                Duration::from_millis(1000),
                Duration::ZERO
            ),
            PointerNeed::Now
        );

        // A drag is never throttled, even with frames already fast.
        assert_eq!(
            pointer_need(false, true, false, fast, poll),
            PointerNeed::Now
        );
        // Eric's card: 20 Hz when nothing else draws; nothing extra when his 60 Hz frames run.
        assert_eq!(
            pointer_need(false, false, true, Duration::from_millis(200), poll),
            PointerNeed::After(50)
        );
        assert_eq!(
            pointer_need(false, false, true, fast, poll),
            PointerNeed::None
        );
    }

    /// A hover change rides the next sampled frame; chasing every widget crossing would recreate
    /// the 30-60 Hz repaint.
    #[test]
    fn a_hover_change_never_escalates_the_pointer_rate() {
        let wait = Duration::from_millis(40);
        assert_eq!(
            pointer_need(true, false, false, Duration::from_millis(200), wait),
            pointer_need(false, false, false, Duration::from_millis(200), wait)
        );
    }

    /// The throttle bounds: 25 Hz or faster adds no frame; the poll is 20 Hz; the remainder waits.
    #[test]
    fn the_pointer_throttle_bounds() {
        let wait = Duration::from_millis(45);
        assert_eq!(
            pointer_need(false, false, false, Duration::from_millis(39), wait),
            PointerNeed::None
        );
        assert_eq!(
            pointer_need(false, false, false, Duration::from_millis(40), wait),
            PointerNeed::After(45)
        );
        assert_eq!(
            pointer_need(
                false,
                false,
                false,
                Duration::from_millis(45),
                Duration::from_millis(10)
            ),
            PointerNeed::After(10)
        );
    }

    /// The hotkey drain is UI-independent: `ShellApp::logic` calls it while the
    /// window is hidden, so a press maps to an action without any `ui` pass.
    #[test]
    fn a_pressed_hotkey_is_an_action_without_a_ui_pass() {
        use ferrous_core::HotkeyAction;
        let record = HotkeyAction::ToggleRecording;
        assert_eq!(
            hotkey_event(&record, true),
            Some(HotkeyEvent::Perform(record.clone()))
        );
        // Other actions act only on the press half.
        assert_eq!(hotkey_event(&record, false), None);

        let pad = HotkeyAction::PlaySound {
            pad: "p1".to_string(),
        };
        assert_eq!(
            hotkey_event(&pad, true),
            Some(HotkeyEvent::Perform(pad.clone()))
        );
        assert_eq!(
            hotkey_event(&pad, false),
            Some(HotkeyEvent::Release("p1".to_string()))
        );
    }
}

/// Headless egui tests for the two switches that landed without coverage: the canvas header's
/// `Landscape · Vertical · Both` output switch and the Sources dock's `Editing` switch, plus the
/// model write the eye performs on the canvas it edits. The controls are painted into a real
/// `egui::Context` and clicked through their real `segmented` response; no engine, window or GPU.
#[cfg(test)]
mod switch_surface_tests {
    use super::{
        apply_output_pick, canvas_edit_switch_ui, canvas_output_control, canvas_output_switch_ui,
        canvas_switch_owner, toggle_source_visibility,
    };
    use eframe::egui::{self, pos2, vec2, Pos2, Rect};
    use ferrous_core::{OutputMode, SceneCollection, Settings, SourceConfig};

    fn screen() -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(900.0, 300.0))
    }

    fn raw_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(screen()),
            events,
            ..Default::default()
        }
    }

    fn click_events(pos: Pos2) -> Vec<egui::Event> {
        let modifiers = egui::Modifiers::default();
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ]
    }

    fn walk(shape: &egui::Shape, text: &mut Vec<(String, Rect)>, filled: &mut Vec<Rect>) {
        match shape {
            egui::Shape::Text(t) => {
                text.push((t.galley.text().to_owned(), t.visual_bounding_rect()))
            }
            egui::Shape::Rect(r) if r.fill == crate::theme::selected_fill() => filled.push(r.rect),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    walk(shape, text, filled);
                }
            }
            _ => {}
        }
    }

    fn painted(out: &egui::FullOutput) -> (Vec<(String, Rect)>, Vec<Rect>) {
        let (mut text, mut filled) = (Vec::new(), Vec::new());
        for clipped in &out.shapes {
            walk(&clipped.shape, &mut text, &mut filled);
        }
        (text, filled)
    }

    fn label_of(mode: OutputMode) -> &'static str {
        match mode {
            OutputMode::Landscape => "Landscape",
            OutputMode::Vertical => "Vertical",
            OutputMode::Both => "Both",
        }
    }

    fn run_output_switch(
        ctx: &egui::Context,
        settings: &Settings,
        events: Vec<egui::Event>,
    ) -> (Option<OutputMode>, egui::FullOutput) {
        // The floating area fades in; with no wall clock in a test the fade would never finish.
        ctx.global_style_mut(|style| style.animation_time = 0.0);
        let bar = Rect::from_min_size(pos2(200.0, 40.0), vec2(420.0, 44.0));
        let mut picked = None;
        let mut out = ctx.run_ui(raw_input(events), |ui| {
            ui.allocate_space(vec2(820.0, 140.0));
            picked =
                canvas_output_switch_ui(ui, settings, bar, egui::Id::new("switch_test_control"));
        });
        out.textures_delta.clear(); // no renderer in a test
        (picked, out)
    }

    fn run_edit_switch(
        ctx: &egui::Context,
        mode: OutputMode,
        has_vertical: bool,
        editing_vertical: bool,
        events: Vec<egui::Event>,
    ) -> (Option<bool>, egui::FullOutput) {
        let mut picked = None;
        let mut out = ctx.run_ui(raw_input(events), |ui| {
            ui.set_width(420.0);
            picked = canvas_edit_switch_ui(ui, mode, has_vertical, editing_vertical);
        });
        out.textures_delta.clear(); // no renderer in a test
        (picked, out)
    }

    /// The two canvas headers of `Both` in one pass: the Preview's live control and the Vertical's
    /// read-only echo, at two separate places on screen.
    const LIVE_BAR: Rect = Rect {
        min: Pos2 { x: 40.0, y: 40.0 },
        max: Pos2 { x: 460.0, y: 84.0 },
    };
    const ECHO_BAR: Rect = Rect {
        min: Pos2 { x: 500.0, y: 200.0 },
        max: Pos2 { x: 960.0, y: 244.0 },
    };

    fn run_both_headers(
        ctx: &egui::Context,
        settings: &Settings,
        events: Vec<egui::Event>,
    ) -> ((Option<OutputMode>, Option<OutputMode>), egui::FullOutput) {
        ctx.global_style_mut(|style| style.animation_time = 0.0);
        let mut picks = (None, None);
        let mut out = ctx.run_ui(raw_input(events), |ui| {
            ui.allocate_space(vec2(1000.0, 320.0));
            picks.0 =
                canvas_output_control(ui, settings, LIVE_BAR, egui::Id::new("live_test"), false);
            picks.1 =
                canvas_output_control(ui, settings, ECHO_BAR, egui::Id::new("echo_test"), true);
        });
        out.textures_delta.clear(); // no renderer in a test
        (picks, out)
    }

    fn find(text: &[(String, Rect)], needle: &str) -> Rect {
        text.iter()
            .find(|(label, _)| label == needle)
            .map(|(_, rect)| *rect)
            .unwrap_or_else(|| panic!("{needle} is not painted"))
    }

    /// The header paints all three segments, marks the current mode as the selected one, and each
    /// click writes that mode through `apply_output_pick` (the same handler the app uses).
    #[test]
    fn the_canvas_header_switch_paints_three_segments_and_writes_the_pick() {
        let vertical = Some((1080, 1920));
        let bar = [
            OutputMode::Landscape,
            OutputMode::Vertical,
            OutputMode::Both,
        ];
        for target in bar {
            let mut settings = Settings::default();
            settings.video.vertical = vertical;
            settings.output = if target == OutputMode::Landscape {
                OutputMode::Both
            } else {
                OutputMode::Landscape
            };
            let ctx = egui::Context::default();
            // Warm the floating area: its first pass is still fading in.
            let _ = run_output_switch(&ctx, &settings, Vec::new());
            let (picked, out) = run_output_switch(&ctx, &settings, Vec::new());
            assert!(picked.is_none(), "a paint pass must not pick a mode");
            let (text, filled) = painted(&out);
            for mode in bar {
                find(&text, label_of(mode));
            }
            // Exactly one segment carries the selected fill, and it is the current mode's.
            assert_eq!(filled.len(), 1, "one selected segment");
            let current = find(&text, label_of(settings.output));
            assert!(
                (filled[0].center().x - current.center().x).abs() < 1.5,
                "{} is not the selected segment",
                label_of(settings.output)
            );

            let click = find(&text, label_of(target)).center();
            let (picked, _) = run_output_switch(&ctx, &settings, click_events(click));
            assert_eq!(picked, Some(target));
            assert_eq!(
                apply_output_pick(&mut settings, picked.unwrap()),
                Some(target),
                "the header's pick is written to Settings.output"
            );
            assert_eq!(settings.output, target);

            // The next frame paints the new selection from the settings it is given.
            let (_, out) = run_output_switch(&ctx, &settings, Vec::new());
            let (text, filled) = painted(&out);
            let now = find(&text, label_of(target));
            assert_eq!(filled.len(), 1);
            assert!(
                (filled[0].center().x - now.center().x).abs() < 1.5,
                "the clicked segment became the selected one"
            );
        }
    }

    /// Exactly one open canvas header owns the live switch in every mode: the Preview's whenever it
    /// is on screen (`Both`, or a vertical canvas opened by hand), otherwise the vertical canvas's
    /// (the vertical-only layout closes the Preview). That is what makes two live controls for one
    /// value impossible.
    #[test]
    fn each_mode_has_exactly_one_live_switch() {
        use crate::layout::Dock;
        let cases: [(OutputMode, &[Dock]); 3] = [
            (OutputMode::Landscape, &[Dock::Preview]),
            (OutputMode::Vertical, &[Dock::Vertical]),
            (OutputMode::Both, &[Dock::Preview, Dock::Vertical]),
        ];
        for (mode, open) in cases {
            let preview_open = open.contains(&Dock::Preview);
            let owners: Vec<Dock> = open
                .iter()
                .copied()
                .filter(|dock| canvas_switch_owner(*dock, preview_open) == *dock)
                .collect();
            assert_eq!(owners.len(), 1, "{mode:?}: one live control, not two");
            if preview_open {
                assert_eq!(owners[0], Dock::Preview, "{mode:?}");
            }
        }
        // A vertical canvas reopened by hand next to the Preview: still the Preview's control.
        let owners: Vec<Dock> = [Dock::Preview, Dock::Vertical]
            .into_iter()
            .filter(|dock| canvas_switch_owner(*dock, true) == *dock)
            .collect();
        assert_eq!(owners, vec![Dock::Preview]);
    }

    /// `Both`: the Preview header owns the switch, the Vertical header echoes it. The echo is not
    /// clickable and both headers paint the one `Settings.output`, whatever it is.
    #[test]
    fn the_echo_header_shows_the_same_mode_and_cannot_write_it() {
        let mut settings = Settings::default();
        settings.video.vertical = Some((1080, 1920));
        for mode in OutputMode::ALL {
            settings.output = mode;
            let ctx = egui::Context::default();
            // Warm the floating areas: their first pass is still fading in.
            let _ = run_both_headers(&ctx, &settings, Vec::new());
            let (picked, out) = run_both_headers(&ctx, &settings, Vec::new());
            assert_eq!(picked, (None, None), "a paint pass picks nothing");
            let (text, filled) = painted(&out);
            // One control per header: every segment is painted twice.
            for label in ["Landscape", "Vertical", "Both"] {
                let painted = text.iter().filter(|(text, _)| text == label).count();
                assert_eq!(painted, 2, "{label} is painted once per header");
            }
            // Each header marks the same mode, and it is `Settings.output`.
            for bar in [LIVE_BAR, ECHO_BAR] {
                let here: Vec<Rect> = filled
                    .iter()
                    .copied()
                    .filter(|rect| bar.contains(rect.center()))
                    .collect();
                assert_eq!(here.len(), 1, "{mode:?}: one selected segment per header");
                let current = text
                    .iter()
                    .find(|(label, rect)| *label == label_of(mode) && bar.contains(rect.center()))
                    .map(|(_, rect)| *rect)
                    .expect("the selected mode's label");
                assert!(
                    (here[0].center().x - current.center().x).abs() < 1.5,
                    "{mode:?}: both headers select the same mode"
                );
            }
        }

        // The echo's own segment writes nothing; the Preview's copy is the one live control.
        let ctx = egui::Context::default();
        settings.output = OutputMode::Both;
        let _ = run_both_headers(&ctx, &settings, Vec::new());
        let (_, out) = run_both_headers(&ctx, &settings, Vec::new());
        let (text, _) = painted(&out);
        let echo_landscape = text
            .iter()
            .find(|(label, rect)| label == "Landscape" && ECHO_BAR.contains(rect.center()))
            .map(|(_, rect)| *rect)
            .expect("the echo paints its segments");
        let (picked, _) = run_both_headers(&ctx, &settings, click_events(echo_landscape.center()));
        assert_eq!(picked, (None, None), "the echo is not a control");
        let live_landscape = text
            .iter()
            .find(|(label, rect)| label == "Landscape" && LIVE_BAR.contains(rect.center()))
            .map(|(_, rect)| *rect)
            .expect("the live switch paints its segments");
        let (picked, _) = run_both_headers(&ctx, &settings, click_events(live_landscape.center()));
        assert_eq!(
            picked,
            (Some(OutputMode::Landscape), None),
            "the Preview's copy writes the pick"
        );
    }

    /// Without a vertical canvas the two modes that need it are painted but not clickable, and the
    /// same handler refuses the write.
    #[test]
    fn the_canvas_header_switch_disables_vertical_modes_without_a_vertical_canvas() {
        let mut settings = Settings::default();
        settings.video.vertical = None;
        settings.output = OutputMode::Landscape;
        let ctx = egui::Context::default();
        let _ = run_output_switch(&ctx, &settings, Vec::new()); // fade-in
        let (_, out) = run_output_switch(&ctx, &settings, Vec::new());
        let (text, _) = painted(&out);
        // Still three segments: a disabled choice says why on hover instead of disappearing.
        for mode in OutputMode::ALL {
            find(&text, label_of(mode));
        }
        for target in [OutputMode::Vertical, OutputMode::Both] {
            let click = find(&text, label_of(target)).center();
            let (picked, _) = run_output_switch(&ctx, &settings, click_events(click));
            assert_eq!(picked, None, "{} must not be pickable", label_of(target));
            assert_eq!(apply_output_pick(&mut settings, target), None);
            assert_eq!(settings.output, OutputMode::Landscape);
        }
    }

    /// The Sources switch paints `Landscape | Vertical`, returns the new editing canvas, marks the
    /// current one, and is refused while the vertical canvas does not exist.
    #[test]
    fn the_sources_editing_switch_toggles_the_canvas_being_edited() {
        let ctx = egui::Context::default();
        let (picked, out) = run_edit_switch(&ctx, OutputMode::Both, true, false, Vec::new());
        assert!(picked.is_none());
        let (text, filled) = painted(&out);
        find(&text, "Editing");
        let landscape = find(&text, "Landscape");
        find(&text, "Vertical");
        assert_eq!(filled.len(), 1);
        assert!((filled[0].center().x - landscape.center().x).abs() < 1.5);

        let click = find(&text, "Vertical").center();
        let (picked, _) = run_edit_switch(&ctx, OutputMode::Both, true, false, click_events(click));
        assert_eq!(picked, Some(true), "Vertical selects the 9:16 canvas");
        // The caller stores the pick; the next frame paints that selection.
        let (_, out) = run_edit_switch(&ctx, OutputMode::Both, true, true, Vec::new());
        let (text, filled) = painted(&out);
        let vertical = find(&text, "Vertical");
        assert_eq!(filled.len(), 1);
        assert!((filled[0].center().x - vertical.center().x).abs() < 1.5);

        let click = find(&text, "Landscape").center();
        let (picked, _) = run_edit_switch(&ctx, OutputMode::Both, true, true, click_events(click));
        assert_eq!(picked, Some(false), "Landscape selects the 16:9 canvas");
        let (_, out) = run_edit_switch(&ctx, OutputMode::Both, true, false, Vec::new());
        let (text, filled) = painted(&out);
        let landscape = find(&text, "Landscape");
        assert_eq!(filled.len(), 1);
        assert!((filled[0].center().x - landscape.center().x).abs() < 1.5);

        let (_, out) = run_edit_switch(&ctx, OutputMode::Both, false, false, Vec::new());
        let (text, _) = painted(&out);
        let click = find(&text, "Vertical").center();
        let (picked, _) =
            run_edit_switch(&ctx, OutputMode::Both, false, false, click_events(click));
        assert_eq!(picked, None, "no vertical canvas, no switch");
    }

    /// The eye writes to the canvas being edited only: vertical flips that item's
    /// `VerticalPlacement` and leaves `SceneItem.visible` alone; landscape does the reverse.
    #[test]
    fn the_eye_toggles_only_the_editing_canvas_visibility() {
        let mut scenes = SceneCollection::default();
        let scene = scenes.add_scene("Main");
        let color = |bgra| SourceConfig::Color {
            bgra,
            width: 16,
            height: 16,
        };
        let a = scenes.add_item_to(scene, "A", color([1, 2, 3, 255]));
        let b = scenes.add_item_to(scene, "B", color([4, 5, 6, 255]));

        // Vertical: only A's placement flips; B has no placement and neither item's own flag moves.
        assert!(toggle_source_visibility(
            &mut scenes,
            scene,
            a,
            true,
            Some((1080, 1920)),
            (1920, 1080)
        ));
        let placement = |scenes: &SceneCollection, id: u64| {
            scenes.scenes[scene]
                .vertical
                .iter()
                .find(|p| p.item_id == id)
                .map(|p| p.visible)
        };
        let item_visible = |scenes: &SceneCollection, id: u64| {
            scenes.scenes[scene]
                .items
                .iter()
                .find(|i| i.id == id)
                .map(|i| i.visible)
                .unwrap()
        };
        assert_eq!(placement(&scenes, a), Some(false));
        assert!(item_visible(&scenes, a), "the landscape item is untouched");
        assert_eq!(placement(&scenes, b), None, "the other item is untouched");
        assert!(item_visible(&scenes, b));

        // Landscape: B's own flag flips; A's placement is not touched.
        assert!(toggle_source_visibility(
            &mut scenes,
            scene,
            b,
            false,
            None,
            (1920, 1080)
        ));
        assert!(!item_visible(&scenes, b));
        assert!(item_visible(&scenes, a));
        assert_eq!(placement(&scenes, a), Some(false));
        assert_eq!(placement(&scenes, b), None);

        // A second vertical toggle flips the same placement back.
        assert!(toggle_source_visibility(
            &mut scenes,
            scene,
            a,
            true,
            Some((1080, 1920)),
            (1920, 1080)
        ));
        assert_eq!(placement(&scenes, a), Some(true));
        assert!(item_visible(&scenes, a));
    }
}

/// The window minimum is in points and the OS translates it to pixels once, at send time. These
/// drive a real `egui::Context` and read the viewport commands it would hand to the window, so the
/// "a zoom change re-applies the floor" rule is asserted without a window.
#[cfg(test)]
mod window_floor_tests {
    use super::sync_min_inner_size;
    use eframe::egui::{self, Vec2};

    /// How many `MinInnerSize(floor)` commands this pass produced.
    fn min_commands(out: &egui::FullOutput, floor: Vec2) -> usize {
        out.viewport_output
            .values()
            .flat_map(|v| &v.commands)
            .filter(|c| matches!(c, egui::ViewportCommand::MinInnerSize(size) if *size == floor))
            .count()
    }

    fn pass(ctx: &egui::Context, sent: &mut f32, zoom: f32, floor: Vec2) -> egui::FullOutput {
        let mut out = ctx.run_ui(Default::default(), |ui| {
            *sent = sync_min_inner_size(ui.ctx(), zoom, *sent, floor);
        });
        out.textures_delta.clear(); // no renderer in a test
        out
    }

    /// Startup sends the floor once; an unchanged zoom sends nothing; any zoom change (Ctrl +/− or
    /// the setting) sends it again with the same point value, which is what makes the floor stay
    /// 960 × 600 pt at 150 % instead of shrinking to 640 × 400.
    #[test]
    fn a_zoom_change_re_sends_the_point_floor() {
        let ctx = egui::Context::default();
        let floor = Vec2::new(853.0, 501.0);
        let mut sent = 0.0;

        let out = pass(&ctx, &mut sent, 1.0, floor);
        assert_eq!(min_commands(&out, floor), 1, "sent once at startup");
        assert_eq!(sent, 1.0);

        let out = pass(&ctx, &mut sent, 1.0, floor);
        assert_eq!(min_commands(&out, floor), 0, "a comparison, not a command");

        let out = pass(&ctx, &mut sent, 1.5, floor);
        assert_eq!(min_commands(&out, floor), 1, "re-sent at 150 %");
        assert_eq!(sent, 1.5);

        let out = pass(&ctx, &mut sent, 1.5, floor);
        assert_eq!(min_commands(&out, floor), 0);

        let out = pass(&ctx, &mut sent, 1.0, floor);
        assert_eq!(min_commands(&out, floor), 1, "re-sent back at 100 %");
        assert_eq!(sent, 1.0);
    }
}
