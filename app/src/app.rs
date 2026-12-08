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

/// Where a template puts a source once its size is known.
#[derive(Clone, Copy)]
enum Place {
    /// Fill the canvas (letterboxed).
    Fill,
    /// A corner picture this fraction of the canvas wide.
    Corner(f32),
    /// Centred, at its own size.
    Center,
}

/// A starting point for a new scene.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Template {
    Blank,
    Screen,
    Chatting,
    Gameplay,
    Tutorial,
    StartingSoon,
}

impl Template {
    const ALL: [Template; 5] = [
        Template::Screen,
        Template::Chatting,
        Template::Gameplay,
        Template::Tutorial,
        Template::StartingSoon,
    ];

    fn name(self) -> &'static str {
        match self {
            Template::Blank => "Scene",
            Template::Screen => "Screen",
            Template::Chatting => "Just chatting",
            Template::Gameplay => "Gameplay",
            Template::Tutorial => "Tutorial",
            Template::StartingSoon => "Starting soon",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Template::Blank => "An empty scene.",
            Template::Screen => "Your whole screen.",
            Template::Chatting => "Your camera, full screen.",
            Template::Gameplay => "A game with your camera in the corner.",
            Template::Tutorial => "Your screen with your camera in the corner.",
            Template::StartingSoon => "A colour card with a “Starting soon” message.",
        }
    }
}

/// One canvas gesture: which item it edits and the module state doing the work.
///
/// A gesture is exactly one of a move or a handle drag, so the two can never
/// both be live.
struct Drag {
    id: u64,
    src_size: (u32, u32),
    /// Which canvas the drag started on.
    vert: bool,
    kind: DragKind,
}

enum DragKind {
    Move(crate::canvas_drag::DragState),
    Handles(crate::canvas_handles::HandleDrag),
}

impl Drag {
    /// The draft transform drawn during the gesture; the scene is not written
    /// until release.
    fn current_transform(&self) -> Transform {
        match &self.kind {
            DragKind::Move(state) => state.current_transform(),
            DragKind::Handles(state) => state.current_transform(),
        }
    }

    fn handle_mode(&self) -> Option<crate::canvas_handles::HandleMode> {
        match &self.kind {
            DragKind::Handles(state) => Some(state.mode()),
            DragKind::Move(_) => None,
        }
    }

    fn handle(&self) -> Option<crate::canvas_handles::HandleKind> {
        match &self.kind {
            DragKind::Handles(state) => Some(state.handle()),
            DragKind::Move(_) => None,
        }
    }
}

/// What a canvas press starts. A grip of the selected item always beats the
/// body under it, so one press can never start both gestures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PressStart {
    Handle(crate::canvas_handles::HandleKind),
    Move(u64),
    Nothing,
}

fn press_start(handle: Option<crate::canvas_handles::HandleKind>, body: Option<u64>) -> PressStart {
    match (handle, body) {
        (Some(handle), _) => PressStart::Handle(handle),
        (None, Some(id)) => PressStart::Move(id),
        (None, None) => PressStart::Nothing,
    }
}

/// The single scene write a release makes. `None` — a sub-pixel or cancelled
/// gesture — writes nothing, so the project is not marked dirty.
fn write_commit(commit: Option<Transform>, write: impl FnOnce(Transform)) -> bool {
    match commit {
        Some(t) => {
            write(t);
            true
        }
        None => false,
    }
}

fn canvas_kind(vert: bool) -> crate::canvas_drag::CanvasKind {
    if vert {
        crate::canvas_drag::CanvasKind::Vertical
    } else {
        crate::canvas_drag::CanvasKind::Program
    }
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

/// Whether the window must paint for the preview: a new publication, a UI change that asks for a
/// frame, or the pane appearing/resizing. Every other cause (focus, a device rebuild, a missed
/// notify) is covered by the 1 Hz floor in `schedule_idle_tick`, so this can only ever miss one
/// second, never freeze.
fn needs_preview_repaint(
    last_serial: u64,
    current_serial: u64,
    dirty_ui: bool,
    resized: bool,
) -> bool {
    dirty_ui || resized || current_serial != last_serial
}

/// Whether a scene's picture can change without an edit: any source that is not a still image,
/// colour, text, audio-only source or a group (a group draws nothing itself; its members are
/// separate items and are checked too). Nested scenes recurse. Anything unknown (plugins, OBS
/// plugins, clones, captures, media, browsers, test patterns, Link) counts as live, so a missing
/// classification repaints rather than freezes.
fn scene_can_animate(scene: &ferrous_core::Scene, all: &[ferrous_core::Scene], depth: u8) -> bool {
    if depth > 8 {
        return true;
    }
    scene.items.iter().any(|item| match &item.source {
        SourceConfig::Image { .. }
        | SourceConfig::Color { .. }
        | SourceConfig::Text { .. }
        | SourceConfig::ApplicationAudio { .. }
        | SourceConfig::Group => false,
        SourceConfig::Scene { name } => all
            .iter()
            .find(|s| s.name == *name)
            .is_some_and(|s| scene_can_animate(s, all, depth + 1)),
        _ => true,
    })
}

enum Rename {
    Scene(usize, String),
    Item(u64, String),
}

/// See `FerrousApp::starting`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartKind {
    Record,
    Stream,
    Replay,
}

/// The canvas docks a mode change wants on screen. `None` when the mode did not move: loading a
/// profile and re-applying an unchanged one both leave the saved layout (and a dock the user has
/// opened or closed since) exactly as it is.
///
/// `Preview` comes first so `Layout::open` puts the vertical canvas beside it (its own rule), never
/// below the whole window.
fn layout_for_mode_change(old: OutputMode, new: OutputMode) -> Option<Vec<crate::layout::Dock>> {
    use crate::layout::Dock;
    (old != new).then(|| match new {
        OutputMode::Landscape => vec![Dock::Preview],
        OutputMode::Vertical => vec![Dock::Vertical],
        OutputMode::Both => vec![Dock::Preview, Dock::Vertical],
    })
}

/// The narrowest a single canvas pane may be when `Both` shares the preview area. Below two of
/// these, two canvases side by side are slivers, so they stack instead.
const MIN_CANVAS_PANE_W: f32 = 260.0;

/// `Both` is side by side only when the preview pane can give each canvas at least
/// [`MIN_CANVAS_PANE_W`]; otherwise the preview keeps the top half and the vertical canvas takes the
/// bottom.
fn both_side_by_side(preview_pane_w: f32) -> bool {
    preview_pane_w >= 2.0 * MIN_CANVAS_PANE_W
}

/// The preview pane's width from the last laid-out frame, when it is on the main surface.
fn preview_pane_width(layout: &crate::layout::Layout) -> Option<f32> {
    let path = layout.find(crate::layout::Dock::Preview)?;
    if !path.surface.is_main() {
        return None;
    }
    let width = layout.tree.leaf(path.node_path()).ok()?.rect().width();
    width.is_finite().then_some(width)
}

/// Splits the preview pane for `dock`, `beside` it (side by side) or below it (stacked). `false`
/// when the preview is not on the main surface, so the caller can fall back to `open`.
fn split_preview_pane(
    layout: &mut crate::layout::Layout,
    dock: crate::layout::Dock,
    beside: bool,
) -> bool {
    let Some(path) = layout.find(crate::layout::Dock::Preview) else {
        return false;
    };
    if !path.surface.is_main() {
        return false;
    }
    {
        let tree = layout.tree.main_surface_mut();
        if beside {
            tree.split_right(path.node, 0.5, vec![dock]);
        } else {
            tree.split_below(path.node, 0.5, vec![dock]);
        }
    }
    layout.mark_dirty();
    true
}

/// Applies [`layout_for_mode_change`] to the real tree, once per mode change.
///
/// A lone preview dock is *replaced in place* (same pane, same split) rather than left for the new
/// dock to split against, so switching Landscape → Vertical reads as the preview changing canvas
/// and the rest of the layout does not move. Opening the target before closing the other is what
/// the pair rules (`Layout::can_close`: a preview closes only beside a vertical one) require.
///
/// This takes no `Context`, so it cannot move keyboard focus: the focused widget keeps it unless its
/// own dock disappears, and the canvas docks hold no text fields.
fn set_canvas_layout(
    layout: &mut crate::layout::Layout,
    want: &[crate::layout::Dock],
    viewport_w: f32,
) {
    use crate::layout::Dock;
    let want_preview = want.contains(&Dock::Preview);
    let want_vertical = want.contains(&Dock::Vertical);
    if want_preview && want_vertical {
        // Preview is the anchor. A lone vertical dock is swapped for it first, so the pair reads as
        // one preview area with two canvases rather than a new row in the window.
        if !layout.is_open(Dock::Preview) && layout.is_open(Dock::Vertical) {
            replace_dock_in_place(layout, Dock::Vertical, Dock::Preview);
        }
        layout.open(Dock::Preview);
        if !layout.is_open(Dock::Vertical) {
            // Room is measured from the preview pane itself (the window width only when the pane
            // has not been laid out yet): two canvases side by side need two usable widths.
            let pane = preview_pane_width(layout).unwrap_or(viewport_w * 0.35);
            if !split_preview_pane(layout, Dock::Vertical, both_side_by_side(pane)) {
                layout.open(Dock::Vertical);
            }
        }
        return;
    }
    let (from, to) = if want_preview {
        (Dock::Vertical, Dock::Preview)
    } else if want_vertical {
        (Dock::Preview, Dock::Vertical)
    } else {
        return;
    };
    if layout.is_open(to) {
        // Already where the user put it: only the other one has to go.
        layout.close(from);
    } else if layout.is_open(from) {
        replace_dock_in_place(layout, from, to);
    } else {
        layout.open(to);
    }
}

/// Puts `to` in the pane `from` occupies (same leaf, same split) and removes `from`.
fn replace_dock_in_place(
    layout: &mut crate::layout::Layout,
    from: crate::layout::Dock,
    to: crate::layout::Dock,
) {
    let Some(path) = layout.find(from) else {
        layout.open(to);
        return;
    };
    let node = egui_stack::NodePath {
        surface: path.surface,
        node: path.node,
    };
    if let Ok(leaf) = layout.tree.leaf_mut(node) {
        leaf.append_tab(to);
    }
    if let Some(p) = layout.find(to) {
        let _ = layout.tree.set_active_tab(p);
    }
    if let Some(p) = layout.find(from) {
        layout.tree.remove_tab(p);
    }
    layout.remferrous_anchor(from);
    layout.mark_dirty();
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
    /// The restored window size has been checked (a tiny saved size is replaced, once).
    window_checked: bool,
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
    /// Where template sources go once their size is known.
    pending_place: HashMap<u64, Place>,
    /// Last GoXLR detection (device names only; cheap to re-check periodically) and when it ran.
    goxlr: Option<ferrous_audio::goxlr::GoxlrDevice>,
    goxlr_checked: std::time::Instant,
    /// Misses in a row: after a minute of them detection slows down (see `GOXLR_MISSES_BEFORE_BACKOFF`).
    goxlr_misses: u32,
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

impl FerrousApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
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
        let mut app = Self {
            layout,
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
            window_checked: false,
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
            pending_place: HashMap::new(),
            goxlr,
            goxlr_checked: std::time::Instant::now(),
            goxlr_misses,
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

    /// Help → Report a problem. The bundle is written only when the dialog asks for it, so the
    /// probe and the engine status are not collected on every frame.
    fn report_window(&mut self, ctx: &egui::Context) {
        if crate::report::report_problem_window(ctx, &mut self.report)
            != crate::report::ReportAction::SaveBundle
        {
            return;
        }
        // The inputs borrow `self`; collect the result before touching `self` again.
        let result = {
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
            crate::report::save_bundle(&inputs)
        };
        match result {
            Ok(path) => {
                self.toast(format!("Diagnostics saved to {}", path.display()), false);
                self.report.set_saved(path);
            }
            Err(e) => {
                let msg = format!("Couldn't save diagnostics: {e}");
                self.toast(msg.clone(), true);
                self.report.set_error(msg);
            }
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

    /// Whether the preview surface is showing something that can change on its own. A still scene
    /// is redrawn by the engine at the preview rate anyway (the ring rotates with an identical
    /// picture), so its serial is not a change signal; this is what tells the notify callback when
    /// the serial is worth comparing.
    fn preview_is_live(&self) -> bool {
        if self.multiview_open || self.source_projector.is_some() {
            return true; // an explicit live view is on screen
        }
        scene_can_animate(self.edit_scene(), &self.scenes.scenes, 0)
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

    /// Writes how fast the window is being redrawn to the log every 15 s (a diagnostic for GPU use).
    /// The window's size and position are restored from the last run. If that was saved while the
    /// window was minimised or squeezed (a remote-desktop session can do it), Ferrous came back as a
    /// 64x64 window in the corner every time: replace any size below the minimum with the default,
    /// centred on the monitor.
    fn fix_tiny_window(&mut self, ctx: &egui::Context) {
        if self.window_checked {
            return;
        }
        let (inner, monitor, minimized) = ctx.input(|i| {
            (
                i.viewport().inner_rect,
                i.viewport().monitor_size,
                i.viewport().minimized,
            )
        });
        let Some(r) = inner else { return };
        self.window_checked = true;
        if minimized == Some(true) || (r.width() >= 960.0 && r.height() >= 600.0) {
            return;
        }
        let size = egui::vec2(1440.0, 860.0);
        log::info!(
            "window restored at {:.0}x{:.0}; resetting it to {:.0}x{:.0}",
            r.width(),
            r.height(),
            size.x,
            size.y
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        if let Some(m) = monitor {
            let pos = ((m - size) / 2.0).max(egui::Vec2::ZERO);
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos.to_pos2()));
        }
    }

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

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let st = self.engine.status();
        // The deferred-mode warning only exists while an output runs (see `adopt_settings`).
        if !self.live_output_running() {
            self.output_mode_deferred = None;
        }
        let bar = ui.max_rect();
        ui.painter().hline(
            bar.x_range(),
            bar.top() + 0.5,
            Stroke::new(1.0, theme::line_soft()),
        );
        // One size, one baseline, one **face** for the whole bar
        // (docs/UI-POLISH.md §6.4). Every token — label, number, unit — is
        // TYPE_MICRO in the UI face, painted bottom-aligned to one y, so a digit
        // cannot outgrow the word beside it: at one size the mono face's cap and
        // x-height are visibly larger than the UI face's. There is nothing to
        // align tabularly in a flowing row; figures that must line up are in the
        // mixer and the Stats docks, where mono keeps its place.
        let font = theme::font_ui(theme::TYPE_MICRO);
        let baseline = theme::ink_baseline_in(ui, bar, &font);
        let mid = bar.center().y;

        // Grouped by meaning: GPU · fps · render · lagged · stream/rec ·
        // loudness · dropped · network · encoder.
        let mut head: Vec<StatusCell> = Vec::new();
        let mut row = |c: StatusCell| head.push(c);
        row(StatusCell::label("GPU").group());
        // `st.renderer` already reads "GPU: RTX …": the label above is the label.
        row(StatusCell::value(
            st.renderer
                .strip_prefix("GPU: ")
                .unwrap_or(&st.renderer)
                .to_string(),
            theme::text(),
        ));
        row(StatusCell::label("fps").group());
        row(StatusCell::value(format!("{:.1}", st.fps), theme::text()));
        // The mode is the one value that decides what this pipeline is making, so it is always
        // answerable here without opening a dock or Settings. Muted when it is what will start;
        // warn while a running output still keeps the canvas it started on.
        let deferred = self.output_mode_deferred.is_some();
        row(StatusCell::label("output").group());
        row(StatusCell::value(
            format!(
                "{} · {}",
                crate::settings_ui::output_mode_name(self.settings.output),
                crate::settings_ui::output_sessions_text(&self.settings)
            ),
            if deferred {
                theme::warn()
            } else {
                theme::muted()
            },
        )
        .tip(if deferred {
            "The running output keeps the canvas it started on; this mode starts on the next start."
        } else {
            "Landscape, Vertical or Both: the same value as the canvas header and Settings → Stream."
        }));
        if !self.settings.ui.simple_mode {
            row(StatusCell::label("render").group());
            row(StatusCell::value(
                format!("{:.1} ms", st.render_ms),
                theme::text(),
            ));
            row(StatusCell::label("lagged").group());
            row(StatusCell::value(
                st.lagged_frames.to_string(),
                if st.lagged_frames == 0 {
                    theme::muted()
                } else {
                    theme::warn()
                },
            ));
        } else if st.lagged_frames > 0 {
            row(StatusCell::label("lagged").group());
            row(StatusCell::value(
                st.lagged_frames.to_string(),
                theme::warn(),
            ));
        }
        for (name, o) in [("stream", &st.streaming), ("rec", &st.recording)] {
            if o.active {
                let total = (o.frames_written + o.frames_skipped).max(1);
                let pct = o.frames_skipped as f32 * 100.0 / total as f32;
                let speed_ink = if o.speed > 0.0 && o.speed < 0.97 {
                    theme::warn()
                } else {
                    theme::muted()
                };
                row(StatusCell::label(name).group());
                row(StatusCell::value(
                    format!("{:.0} kb/s", o.bitrate_kbps),
                    theme::text(),
                ));
                row(StatusCell::label(&format!(
                    "· skipped {} ({pct:.1}%)",
                    o.frames_skipped
                )));
                row(
                    StatusCell::value(format!("{:.2}x", o.speed), speed_ink).tip(
                        "Encoder speed vs real time. Below 1.0x means the encoder is overloaded.",
                    ),
                );
            }
        }
        // What is left is enough for loudness + dropped only, or for the whole
        // link/encoder pair as well. Measured from the width the fixed groups
        // actually take, so the decision is about the room that is really left.
        let head_line = StatusLine {
            font: &font,
            baseline,
            mid,
            cells: &head,
            leading_dot: false,
            run: 0,
        };
        let head_w = head_line.width(ui);
        let detail = status_detail(bar.width() - head_w);
        // Session health: the mixer's loudness verdict and the frames the
        // encoders could not take. Both are already polled by this frame (engine
        // status, the mixer's atomic loudness reading), so no new timer.
        let mut health: Vec<StatusCell> = Vec::new();
        if detail != StatusDetail::Minimal {
            let mixer = self.engine.mixer();
            let reading = mixer.master_loudness();
            let target = crate::mixer::loudness::LoudnessTarget::load(ui.ctx()).target();
            let verdict = crate::mixer::loudness::loudness_verdict(
                Some(&reading),
                target,
                mixer.loudness_clock_ms(),
            );
            // The verdict in words with its unit, never a bare second number: the
            // reading itself goes in the hover, where there is room to name it.
            use crate::mixer::loudness::LoudnessState;
            let short = match verdict.state {
                LoudnessState::Unknown => "no reading yet".to_string(),
                LoudnessState::OnTarget => "on target".to_string(),
                LoudnessState::Quiet => format!("{} LU under target", loudness_lu(verdict.delta)),
                LoudnessState::Loud => format!("{} LU over target", loudness_lu(verdict.delta)),
            };
            let ink = match verdict.state {
                LoudnessState::OnTarget => theme::ok(),
                LoudnessState::Quiet => theme::accent(),
                LoudnessState::Loud => theme::warn(),
                LoudnessState::Unknown => theme::muted(),
            };
            let reading = verdict.integrated.map_or_else(
                || "no reading".to_string(),
                |lufs| format!("{lufs:.1} LUFS"),
            );
            health.push(StatusCell::label("loudness").group());
            health.push(StatusCell::value(short.clone(), ink).tip(format!(
                "Integrated {reading} against a {target} LUFS target ({short}). The Audio Mixer has the meter, the target chip and the exact numbers."
            )));
            let dropped = st.recording.frames_skipped + st.streaming.frames_skipped;
            health.push(StatusCell::label("dropped").group());
            health.push(
                StatusCell::value(
                    dropped.to_string(),
                    // Zero is not an achievement: colour only means a problem.
                    if dropped == 0 {
                        theme::muted()
                    } else {
                        theme::warn()
                    },
                )
                .tip(format!(
                    "Frames an encoder could not take: recording {} · stream {}.{}",
                    st.recording.frames_skipped,
                    st.streaming.frames_skipped,
                    if detail == StatusDetail::Full {
                        ""
                    } else {
                        " Network and encoder appear when the window is wide enough."
                    }
                )),
            );
        }
        // The link and the encoder read as one pair, right-aligned to the bar's
        // edge instead of trailing the numbers wherever they happen to end.
        let mut tail: Vec<StatusCell> = Vec::new();
        if detail == StatusDetail::Full {
            if st.streaming.reconnecting {
                tail.push(StatusCell::label("network").group().tip(
                    "The stream dropped and is recovering. The encoder keeps running while it retries.",
                ));
                tail.push(StatusCell::value("reconnecting".into(), theme::warn()));
            } else if st.streaming.active {
                let slow = st.streaming.speed > 0.0 && st.streaming.speed < 0.97;
                tail.push(StatusCell::label("network").group().tip(format!(
                    "Streaming at {:.0} kb/s, {:.2}x real time. Change it in Settings → Stream.",
                    st.streaming.bitrate_kbps, st.streaming.speed
                )));
                tail.push(StatusCell::value(
                    format!("{:.0} kb/s", st.streaming.bitrate_kbps),
                    if slow { theme::warn() } else { theme::text() },
                ));
            } else {
                // Not streaming is a neutral state, not an error: faint.
                tail.push(
                    StatusCell::label("network")
                        .group()
                        .tip("Not streaming. The live bitrate appears here while you are on air."),
                );
                tail.push(StatusCell::value("offline".into(), theme::faint()));
            }
            let encoder = if st.streaming.active {
                self.settings.stream.encoder.encoder.clone()
            } else {
                self.settings.effective_record_encoder().encoder.clone()
            };
            tail.push(StatusCell::label("encoder").group().tip(
                "The encoder this session uses. Hardware encoders barely touch the CPU; x264 uses it instead.",
            ));
            tail.push(StatusCell::value(encoder, theme::text()));
        }

        // Paint: the head from the left edge, the health run after it, the tail
        // flush right — all on the one baseline.
        head_line.draw(ui, bar.left());
        if !health.is_empty() {
            StatusLine {
                font: &font,
                baseline,
                mid,
                cells: &health,
                leading_dot: true,
                run: 1,
            }
            .draw(ui, bar.left() + head_w);
        }
        if !tail.is_empty() {
            let tail_line = StatusLine {
                font: &font,
                baseline,
                mid,
                cells: &tail,
                leading_dot: true,
                run: 2,
            };
            let w = tail_line.width(ui);
            tail_line.draw(ui, bar.right() - w);
        }
    }

    // ------------------------------------------------------- left: scenes

    fn scenes_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Scenes");
            ui.set_min_height(ui.available_height());
            let list_h = (ui.available_height() - widgets::TOOLBAR_HEIGHT).max(30.0);
            let mut switch_to = None;
            egui::ScrollArea::vertical().id_salt("scenes_list").max_height(list_h).min_scrolled_height(list_h).auto_shrink([false, false]).show(ui, |ui| {
                for i in 0..self.scenes.scenes.len() {
                    if let Some(Rename::Scene(idx, buf)) = &mut self.rename {
                        if *idx == i {
                            let r = ui.text_edit_singleline(buf);
                            // Ask for focus once, when the box appears. Asking
                            // every frame hands focus straight back after Enter,
                            // so the box never reports that editing finished.
                            if !r.has_focus() && !r.lost_focus() {
                                r.request_focus();
                            }
                            if r.lost_focus() {
                                let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                let name = buf.trim().to_string();
                                if !name.is_empty() && !cancelled {
                                    self.scenes.scenes[i].name = name;
                                }
                                self.rename = None;
                            }
                            continue;
                        }
                    }
                    let current = self.edit_index() == i;
                    let live = self.studio_mode && self.scenes.current == i;
                    let mut label = if live { format!("● {}", self.scenes.scenes[i].name) } else { self.scenes.scenes[i].name.clone() };
                    if self.scenes.scenes[i].transition.is_some() {
                        label.push_str("  ⇄");
                    }
                    // One row height, one 8 pt text inset, and the two states the
                    // language defines (docs/UI-POLISH.md §4): hover is a fill lift,
                    // selected is the accent tint plus the rail. Painted by hand so
                    // the inset is the token instead of a button's padding, and so a
                    // long name ellipsises inside the dock rather than widening it.
                    let width = ui.available_width();
                    let (row, r) = ui.allocate_exact_size(
                        Vec2::new(width, theme::control_height()),
                        Sense::click(),
                    );
                    let radius = theme::radius_control();
                    {
                        let p = ui.painter();
                        if current {
                            p.rect_filled(row, radius, theme::selected_fill());
                            theme::selection_rail(p, row, radius, theme::accent());
                        } else if r.hovered() {
                            p.rect_filled(row, radius, theme::hover_fill());
                        }
                        if r.has_focus() {
                            p.rect_stroke(row, radius, theme::focus_ring(), StrokeKind::Inside);
                        }
                    }
                    r.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::Button, true, current, &label)
                    });
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(row.shrink2(Vec2::new(theme::SPACE_S, 0.0)))
                            .layout(Layout::left_to_right(Align::Center)),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&label)
                                        .font(theme::font_ui(theme::TYPE_BODY))
                                        .color(theme::text()),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        },
                    );
                    let count = self.scenes.scenes.len();
                    r.context_menu(|ui| {
                        ui.set_min_width(210.0);
                        if ui.button("✏  Rename").clicked() {
                            self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                            ui.close();
                        }
                        if ui.button("⧉  Duplicate").on_hover_text("Copies the scene. Screens, cameras and other live sources become clones of the originals, so nothing is captured twice.").clicked() {
                            if let Some(at) = self.scenes.duplicate_scene(i) {
                                self.history_note_scene_added(at);
                            }
                            ui.close();
                        }
                        ui.separator();
                        if ui.add_enabled(i > 0, egui::Button::new("▲  Move up")).clicked() {
                            self.scenes.move_scene(i, -1);
                            ui.close();
                        }
                        if ui.add_enabled(i + 1 < count, egui::Button::new("▼  Move down")).clicked() {
                            self.scenes.move_scene(i, 1);
                            ui.close();
                        }
                        ui.separator();
                        ui.menu_button("⇄  Transition", |ui| {
                            ui.set_min_width(250.0);
                            let mut own = self.scenes.scenes[i].transition.is_some();
                            if ui.checkbox(&mut own, "Use a different transition for this scene").on_hover_text("Used whenever this scene goes live.").changed() {
                                self.scenes.scenes[i].transition = own.then(|| self.scenes.transition.clone());
                            }
                            if let Some(t) = &mut self.scenes.scenes[i].transition {
                                transition_editor(ui, "scene_tkind", t);
                            } else {
                                ui.label(RichText::new("Following the main transition.").small().color(theme::muted()));
                            }
                        });
                        ui.separator();
                        if ui.add_enabled(count > 1, egui::Button::new(RichText::new("🗑  Delete").color(theme::live()))).on_hover_text("Ctrl+Z brings it back.").clicked() {
                            let name = self.scenes.scenes[i].name.clone();
                            self.scenes.remove_scene(i);
                            self.studio_scene = self.studio_scene.min(self.scenes.scenes.len() - 1);
                            self.toast_undo(format!("Deleted scene “{name}”"));
                            ui.close();
                        }
                    });
                    if r.clicked() {
                        switch_to = Some(i);
                    }
                    if r.double_clicked() {
                        self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                    }
                }
            });
            if let Some(i) = switch_to {
                if self.studio_mode {
                    self.studio_scene = i;
                } else {
                    self.scenes.current = i;
                }
                self.selected = None;
            }
            let can_remove = self.scenes.scenes.len() > 1;
            let at = self.edit_index();
            let n = self.scenes.scenes.len();
            widgets::toolbar(ui, 5, |ui, tb| {
                let mut template = None;
                let add = tb.icon(ui, Icon::Plus, "New scene (empty or from a template)", true);
                egui::Popup::menu(&add).show(|ui| {
                    ui.set_min_width(260.0);
                    if ui.button("Empty scene").clicked() {
                        template = Some(Template::Blank);
                        ui.close();
                    }
                    ui.separator();
                    ui.label(RichText::new("Start from a template").small().color(theme::muted()));
                    for t in Template::ALL {
                        if ui.button(t.name()).on_hover_text(t.blurb()).clicked() {
                            template = Some(t);
                            ui.close();
                        }
                    }
                });
                if let Some(t) = template {
                    self.add_scene_from_template(t);
                }
                if tb.icon(ui, Icon::Trash, "Remove scene", can_remove).clicked() {
                    let i = self.edit_index();
                    let name = self.scenes.scenes[i].name.clone();
                    self.scenes.remove_scene(i);
                    self.studio_scene = self.studio_scene.min(self.scenes.scenes.len() - 1);
                    self.toast_undo(format!("Deleted scene “{name}”"));
                }
                if tb.icon(ui, Icon::ArrowUp, "Move scene up", at > 0).clicked() {
                    if let Some(to) = self.scenes.move_scene(at, -1) {
                        if self.studio_mode && self.studio_scene == at {
                            self.studio_scene = to;
                        }
                    }
                }
                if tb.icon(ui, Icon::ArrowDown, "Move scene down", at + 1 < n).clicked() {
                    if let Some(to) = self.scenes.move_scene(at, 1) {
                        if self.studio_mode && self.studio_scene == at {
                            self.studio_scene = to;
                        }
                    }
                }
                if tb.button(ui, "✏", "Rename (or double-click)", true).clicked() {
                    let i = self.edit_index();
                    self.rename = Some(Rename::Scene(i, self.scenes.scenes[i].name.clone()));
                }
            });
        });
    }

    /// Makes a freshly added scene the one being edited.
    fn history_note_scene_added(&mut self, at: usize) {
        if self.studio_mode {
            self.studio_scene = at;
        } else {
            self.scenes.current = at;
        }
        self.selected = None;
    }

    /// The Sources dock's editing-canvas switch: it decides which canvas the eye and the source
    /// menu act on, and which canvas the Preview dock shows. It is not an output switch — that is
    /// the canvas header (or Settings → Stream), and this one can never contradict it: a canvas the
    /// mode cannot output (or that does not exist) is disabled and says why.
    fn canvas_edit_switch(&mut self, ui: &mut egui::Ui) {
        use ferrous_core::OutputMode;
        let mode = self.settings.output;
        let has_vertical = self.vertical_size().is_some();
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
            let selected = usize::from(self.editing_vertical());
            if let Some(picked) = crate::settings_ui::segmented(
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
            ) {
                self.edit_vertical = picked == 1;
                // Switching is navigation, not a scene write: draw the other canvas this frame.
                ui.ctx().request_repaint();
            }
        });
        ui.add_space(theme::SPACE_XS);
    }

    fn sources_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Sources");
            self.canvas_edit_switch(ui);
            ui.set_min_height(ui.available_height());
            let list_h = (ui.available_height() - widgets::TOOLBAR_HEIGHT).max(30.0);
            egui::ScrollArea::vertical()
                .id_salt("sources_list")
                .max_height(list_h)
                .min_scrolled_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let ids: Vec<u64> =
                        self.edit_scene().items.iter().rev().map(|i| i.id).collect();
                    if ids.is_empty() {
                        self.empty_sources(ui);
                    }
                    for (row_idx, id) in ids.iter().copied().enumerate() {
                        let errored = self.engine.source_info(id).and_then(|(_, e)| e).is_some();
                        let selected = self.selected == Some(id);
                        let mut rename_done = None;
                        let mut toggle_vertical = None;
                        let mut toggle_eye = None;
                        let mut open_props = false;
                        let mut menu_action = None;
                        let vertical_on = self.vertical_size().is_some();
                        // The canvas this row's eye, "(hidden)" and menu act on. The other canvas
                        // is only used to tell the eye it is hidden there too.
                        let editing_vertical = self.editing_vertical();
                        let (clip_item, clip_filters) =
                            (self.clip_item.is_some(), self.clip_filters.is_some());
                        let has_size = self
                            .engine
                            .source_info(id)
                            .is_some_and(|((w, h), _)| w > 0 && h > 0);
                        let vertical_vis: Vec<(u64, bool)> = self
                            .edit_scene()
                            .vertical
                            .iter()
                            .map(|p| (p.item_id, p.visible))
                            .collect();
                        let cur = self.edit_index();
                        let rename = &mut self.rename;
                        let selected_slot = &mut self.selected;
                        let Some(item) = self.scenes.scenes[cur]
                            .items
                            .iter_mut()
                            .find(|i| i.id == id)
                        else {
                            continue;
                        };
                        // OBS-style row: name on the left, three fixed icon slots on the
                        // right (so they line up down the list whatever the name length
                        // or which toggles are showing), right-click for the source menu.
                        let row = ui
                            .allocate_space(Vec2::new(
                                ui.available_width(),
                                theme::control_height(),
                            ))
                            .1;
                        let resp =
                            ui.interact(row, egui::Id::new(("source_row", id)), Sense::click());
                        // Visibility is per canvas: the eye reads the canvas being edited, and the
                        // other canvas only dims it with a tooltip (one icon, two canvases).
                        let vertical_here =
                            vertical_vis.iter().find(|(i, _)| *i == id).map(|(_, v)| *v);
                        let vis_here = if editing_vertical {
                            vertical_here.unwrap_or(item.visible)
                        } else {
                            item.visible
                        };
                        let vis_other = if !vertical_on {
                            None
                        } else if editing_vertical {
                            Some(item.visible)
                        } else {
                            Some(vertical_here.unwrap_or(item.visible))
                        };
                        // A hidden source says so in words as well as in colour: the eye
                        // icon is the same shape on and off, so colour would be the only
                        // cue (and the accessible name already carries "(hidden)").
                        let row_name = if vis_here {
                            item.name.clone()
                        } else {
                            format!("{} (hidden)", item.name)
                        };
                        resp.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::Button,
                                true,
                                selected,
                                &row_name,
                            )
                        });
                        let tint = item.color.map(|c| Color32::from_rgb(c[0], c[1], c[2]));
                        let radius = theme::radius_control();
                        {
                            let p = ui.painter();
                            if selected {
                                p.rect_filled(row, radius, theme::selected_fill());
                                theme::selection_rail(p, row, radius, theme::accent());
                            } else if resp.hovered() {
                                p.rect_filled(row, radius, theme::hover_fill());
                            } else if let Some(c) = tint {
                                p.rect_filled(row, radius, c.linear_multiply(0.18));
                            }
                            if resp.has_focus() {
                                p.rect_stroke(row, radius, theme::focus_ring(), StrokeKind::Inside);
                            }
                        }
                        if resp.clicked() || resp.secondary_clicked() {
                            *selected_slot = Some(id);
                        }
                        if resp.double_clicked() {
                            open_props = true;
                        }
                        // The rows are painted by hand, so keyboard activation is handled here: Enter
                        // selects and opens Properties, Space toggles visibility on the canvas being
                        // edited, and the arrows move between sources.
                        if resp.has_focus() {
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                *selected_slot = Some(id);
                                open_props = true;
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Space)) {
                                *selected_slot = Some(id);
                                toggle_eye = Some(id);
                            }
                            let target = if ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                            }) {
                                row_idx.checked_sub(1)
                            } else if ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                            }) {
                                (row_idx + 1 < ids.len()).then_some(row_idx + 1)
                            } else {
                                None
                            };
                            if let Some(t) = target {
                                *selected_slot = Some(ids[t]);
                                ui.memory_mut(|m| {
                                    m.request_focus(egui::Id::new(("source_row", ids[t])))
                                });
                            }
                        }
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(row.shrink2(Vec2::new(theme::SPACE_S, 0.0)))
                                .layout(Layout::right_to_left(Align::Center)),
                            |ui| {
                                // Two slots, always reserved, so the eye does not move when the
                                // lock appears: the right-hand column is fixed (left-to-right:
                                // eye, lock) and the name ellipsises before it. Per-canvas
                                // visibility is the eye's tooltip, not a second icon.
                                let slot = theme::control_height_compact();
                                let icon = |ui: &mut egui::Ui,
                                            ic: Icon,
                                            on: bool,
                                            dim: bool,
                                            tip: &str|
                                 -> bool {
                                    let (rect, resp) =
                                        ui.allocate_exact_size(Vec2::splat(slot), Sense::click());
                                    let radius = theme::radius_control();
                                    let p = ui.painter();
                                    if resp.hovered() {
                                        p.rect_filled(rect, radius, theme::hover_fill());
                                    }
                                    let side = rect.width().min(rect.height()).min(14.0);
                                    icons::paint(
                                        p,
                                        egui::Rect::from_center_size(
                                            rect.center(),
                                            Vec2::splat(side),
                                        ),
                                        ic,
                                        if !on {
                                            theme::disabled(theme::muted())
                                        } else if dim {
                                            // On here, hidden on the other canvas.
                                            theme::muted()
                                        } else {
                                            theme::text()
                                        },
                                        1.7,
                                    );
                                    if resp.has_focus() {
                                        p.rect_stroke(
                                            rect,
                                            radius,
                                            theme::focus_ring(),
                                            StrokeKind::Inside,
                                        );
                                    }
                                    resp.widget_info(|| {
                                        egui::WidgetInfo::selected(
                                            egui::Role::CheckBox,
                                            true,
                                            on,
                                            tip,
                                        )
                                    });
                                    resp.on_hover_text(tip).clicked()
                                };
                                // The lock is the source's, not a canvas's: the model has one
                                // lock per item and it gates dragging on either canvas.
                                let row_active = selected || resp.hovered();
                                let lock_shown = row_active || item.locked;
                                if lock_shown
                                    && icon(
                                        ui,
                                        if item.locked {
                                            Icon::Lock
                                        } else {
                                            Icon::Unlock
                                        },
                                        item.locked,
                                        false,
                                        "Lock position (both canvases)",
                                    )
                                {
                                    item.locked = !item.locked;
                                } else if !lock_shown {
                                    ui.allocate_space(Vec2::splat(slot));
                                }
                                // One eye for the canvas being edited, dimmed when the source is
                                // hidden on the other one; the tooltip says which.
                                let other_name = if editing_vertical {
                                    "Landscape"
                                } else {
                                    "Vertical"
                                };
                                let eye_tip = match (vis_here, vis_other) {
                                    (true, Some(false)) => {
                                        format!("Visible here · hidden on {other_name}")
                                    }
                                    (false, Some(true)) => {
                                        format!("Hidden here · visible on {other_name}")
                                    }
                                    (false, Some(false)) => "Hidden on both canvases".to_string(),
                                    _ => "Show / hide".to_string(),
                                };
                                if icon(ui, Icon::Eye, vis_here, vis_other == Some(false), &eye_tip)
                                {
                                    toggle_eye = Some(id);
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    if let Some(Rename::Item(rid, buf)) = rename {
                                        if *rid == id {
                                            let r = ui.add(
                                                egui::TextEdit::singleline(buf)
                                                    .desired_width(ui.available_width()),
                                            );
                                            if !r.has_focus() && !r.lost_focus() {
                                                r.request_focus();
                                            }
                                            if r.lost_focus() {
                                                let cancelled =
                                                    ui.input(|i| i.key_pressed(egui::Key::Escape));
                                                rename_done = Some(if cancelled {
                                                    String::new()
                                                } else {
                                                    buf.trim().to_string()
                                                });
                                            }
                                            return;
                                        }
                                    }
                                    let mut text = RichText::new(&row_name);
                                    if !vis_here {
                                        text = text.color(theme::muted());
                                    }
                                    if errored {
                                        text = text.color(theme::warn());
                                    }
                                    ui.add(
                                        egui::Label::new(
                                            text.font(theme::font_ui(theme::TYPE_BODY)),
                                        )
                                        .truncate()
                                        .selectable(false),
                                    );
                                });
                            },
                        );
                        let state = MenuState {
                            visible: vis_here,
                            locked: item.locked,
                            keep_running: item.keep_running,
                            color: item.color,
                            filter: item.transform.scale_filter,
                            blend: item.transform.blend,
                            show: item.show_transition,
                            hide: item.hide_transition,
                            can_paste: clip_item,
                            can_paste_filters: clip_filters,
                            has_size,
                            can_raise: row_idx > 0,
                            can_lower: row_idx + 1 < ids.len(),
                        };
                        resp.context_menu(|ui| menu_action = source_menu(ui, state));
                        if toggle_vertical.is_none() {
                            toggle_vertical = toggle_eye.filter(|_| editing_vertical);
                        }
                        if let Some(id) = toggle_vertical {
                            if let Some((w, h)) = self.vertical_size() {
                                let (mw, mh) = self.canvas_size();
                                if let Some(p) = self.edit_scene_mut().vertical_placement_mut(
                                    id,
                                    (w as u32, h as u32),
                                    (mw as u32, mh as u32),
                                ) {
                                    p.visible = !p.visible;
                                }
                            }
                        } else if toggle_eye.is_some() {
                            // Landscape: the item's own visible flag, as before.
                            if let Some(item) = self.item_mut(id) {
                                item.visible = !item.visible;
                            }
                        }
                        if let Some(name) = rename_done {
                            if !name.is_empty() {
                                if let Some(item) = self.item_mut(id) {
                                    item.name = name;
                                }
                            }
                            self.rename = None;
                        }
                        if open_props {
                            menu_action = Some(SourceAction::Properties);
                        }
                        if let Some(a) = menu_action {
                            // Transform commands apply to the canvas the list is editing.
                            self.source_action(id, a, editing_vertical);
                        }
                    }
                    // OBS's keys: F2 renames, Del removes, Ctrl+C / Ctrl+V copy and paste (as a reference).
                    if self.rename.is_none() && !ui.ctx().egui_wants_keyboard_input() {
                        let (f2, del, copy, paste) = ui.input(|i| {
                            (
                                i.key_pressed(egui::Key::F2),
                                i.key_pressed(egui::Key::Delete),
                                i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                                i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))),
                            )
                        });
                        if let Some(id) = self.selected {
                            if f2 {
                                self.source_action(id, SourceAction::Rename, false);
                            } else if del {
                                self.source_action(id, SourceAction::Remove, false);
                            } else if copy {
                                self.source_action(id, SourceAction::Copy, false);
                            }
                        }
                        if paste && self.clip_item.is_some() {
                            let id = self.selected.unwrap_or(0);
                            self.source_action(id, SourceAction::PasteReference, false);
                        }
                    }
                });
            let sel = self.selected;
            let (can_undo, can_redo) = (self.history.can_undo(), self.history.can_redo());
            widgets::toolbar(ui, 6, |ui, tb| {
                if tb.icon(ui, Icon::Plus, "Add a source", true).clicked() {
                    self.open_add_source();
                }
                if tb
                    .icon(ui, Icon::Minus, "Remove source", sel.is_some())
                    .clicked()
                {
                    if let Some(id) = sel {
                        self.source_action(id, SourceAction::Remove, false);
                    }
                }
                if tb
                    .icon(ui, Icon::ArrowUp, "Move up", sel.is_some())
                    .clicked()
                {
                    self.move_selected(1);
                }
                if tb
                    .icon(ui, Icon::ArrowDown, "Move down", sel.is_some())
                    .clicked()
                {
                    self.move_selected(-1);
                }
                if tb.button(ui, "↶", "Undo (Ctrl+Z)", can_undo).clicked() {
                    self.undo_edit();
                }
                if tb
                    .button(ui, "↷", "Redo (Ctrl+Shift+Z)", can_redo)
                    .clicked()
                {
                    self.redo_edit();
                }
            });
        });
    }

    /// A new source of `kind` with sensible defaults. `None` if the user
    /// cancelled a file picker.
    fn make_source(&mut self, kind: &crate::add_source::Kind) -> Option<(String, SourceConfig)> {
        use crate::add_source::Kind;
        let (cw, ch) = self.canvas_size();
        Some(match kind {
            Kind::Display => (
                "Display Capture".into(),
                SourceConfig::DisplayCapture {
                    monitor_index: 0,
                    display_id: None,
                    capture_cursor: true,
                    max_fps: 0,
                },
            ),
            Kind::DisplayDxgi => (
                "Display Capture (DXGI)".into(),
                SourceConfig::DxgiDisplayCapture {
                    monitor_index: 0,
                    display_id: None,
                    capture_cursor: true,
                    max_fps: 0,
                },
            ),
            Kind::Game => (
                "Game Capture".into(),
                SourceConfig::GameCapture {
                    program: String::new(),
                    capture_cursor: true,
                    capture_audio: false,
                    max_fps: 0,
                },
            ),
            Kind::Window => {
                self.windows = ferrous_capture::list_windows();
                let title = self
                    .windows
                    .first()
                    .map(|w| w.title.clone())
                    .unwrap_or_default();
                (
                    "Window Capture".into(),
                    SourceConfig::WindowCapture {
                        title_contains: title,
                        window_id: None,
                        capture_cursor: true,
                        max_fps: 0,
                    },
                )
            }
            Kind::Image => {
                let path = rfd::FileDialog::new()
                    .add_filter("Images", &["png", "jpg", "jpeg", "bmp", "gif", "webp"])
                    .pick_file()?;
                (
                    path.file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or("Image".into()),
                    SourceConfig::Image { path },
                )
            }
            Kind::Camera => {
                self.refresh_devices();
                let device = self.video_devices.first().cloned().unwrap_or_default();
                (
                    "Video Capture Device".into(),
                    SourceConfig::VideoDevice {
                        device,
                        device_path: None,
                        resolution: None,
                        fps: None,
                        audio_device: None,
                    },
                )
            }
            Kind::Media => {
                let path = rfd::FileDialog::new()
                    .add_filter(
                        "Media",
                        &[
                            "mp4", "mkv", "mov", "webm", "avi", "flv", "ts", "mp3", "wav", "ogg",
                            "flac", "gif",
                        ],
                    )
                    .pick_file()?;
                (
                    path.file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or("Media".into()),
                    SourceConfig::Media {
                        input: path.display().to_string(),
                        looping: true,
                        hw_decode: true,
                    },
                )
            }
            Kind::AppAudio => {
                self.audio_apps = ferrous_capture::list_audio_apps();
                let process = self.audio_apps.first().cloned().unwrap_or_default();
                (
                    "Application Audio".into(),
                    SourceConfig::ApplicationAudio { process },
                )
            }
            Kind::Text => (
                "Text".into(),
                SourceConfig::Text {
                    text: "Hello!".into(),
                    from_file: None,
                    font: String::new(),
                    size: 72.0,
                    bgra: [255, 255, 255, 255],
                    outline: ([0, 0, 0, 255], 0),
                    background: [0, 0, 0, 0],
                    align: TextAlign::Left,
                    wrap_width: 0,
                },
            ),
            Kind::Browser => (
                "Browser".into(),
                SourceConfig::Browser {
                    url: "https://example.com".into(),
                    width: 800,
                    height: 600,
                    fps: 30,
                    css: String::new(),
                },
            ),
            Kind::Scene => {
                let own = self.edit_scene().name.clone();
                let other = self
                    .scenes
                    .scenes
                    .iter()
                    .map(|s| s.name.clone())
                    .find(|n| *n != own)?;
                (other.clone(), SourceConfig::Scene { name: other })
            }
            Kind::Link => {
                let first = ferrous_link::discovered()
                    .first()
                    .map(|a| a.name.clone())
                    .unwrap_or_default();
                (
                    "Ferrous Link".into(),
                    SourceConfig::LinkReceiver {
                        sender: first,
                        pin: String::new(),
                    },
                )
            }
            Kind::Color => (
                "Color".into(),
                SourceConfig::Color {
                    bgra: [0x3d, 0x7a, 0xff, 255],
                    width: 400,
                    height: 300,
                },
            ),
            Kind::Pattern => (
                "Test Pattern".into(),
                SourceConfig::TestPattern {
                    width: cw as u32,
                    height: ch as u32,
                },
            ),
            Kind::Plugin(id, name) => (
                name.clone(),
                SourceConfig::Plugin {
                    plugin: id.clone(),
                    settings: String::new(),
                },
            ),
            Kind::Obs(id, name) => (
                name.clone(),
                SourceConfig::ObsPlugin {
                    type_id: id.clone(),
                    name: name.clone(),
                    settings: String::new(),
                },
            ),
        })
    }

    /// Draws the Add Source window and carries out what it asks for.
    fn add_source_window(&mut self, ctx: &egui::Context) {
        use crate::add_source::{Catalog, Existing, Kind, Outcome};
        if !self.add_source.open {
            return;
        }
        let own = self.edit_scene().name.clone();
        let existing: Vec<Existing> = self
            .scenes
            .scenes
            .iter()
            .flat_map(|s| s.items.iter().map(move |i| (s, i)))
            .filter_map(|(s, i)| {
                Some(Existing {
                    id: i.id,
                    name: i.name.clone(),
                    scene: s.name.clone(),
                    kind: Kind::of(&i.source)?,
                })
            })
            .collect();
        let plugins: Vec<(String, String)> = ferrous_plugins::list()
            .into_iter()
            .filter(|(_, _, k)| *k == ferrous_plugins::Kind::VideoSource)
            .map(|(id, name, _)| (id, name))
            .collect();
        let obs = crate::obs_ui::types();
        let other_scenes = self.scenes.scenes.iter().any(|s| s.name != own);
        let recent = self.settings.ui.recent_sources.clone();
        let cat = Catalog {
            recent: &recent,
            existing: &existing,
            plugins: &plugins,
            obs: obs.as_deref(),
            other_scenes,
        };
        let outcome = crate::add_source::show(ctx, &mut self.add_source, &cat);
        let visible = self.add_source.visible;
        let added = match outcome {
            Outcome::None => None,
            Outcome::New(kind, name) => {
                let made = self.make_source(&kind);
                if made.is_some() {
                    let r = &mut self.settings.ui.recent_sources;
                    r.retain(|k| *k != kind.key());
                    r.insert(0, kind.key());
                    r.truncate(8);
                }
                made.map(|(default, cfg)| (name.unwrap_or(default), cfg))
            }
            Outcome::Existing(id) => {
                // A source already in a scene is shown again as a clone of it.
                let original = self
                    .scenes
                    .scenes
                    .iter()
                    .flat_map(|s| &s.items)
                    .find(|i| i.id == id)
                    .map(|i| i.name.clone());
                original.map(|n| (format!("{n} (clone)"), SourceConfig::Clone { source: id }))
            }
        };
        if let Some((name, cfg)) = added {
            let target = self.edit_index();
            let id = self.scenes.add_item_to(target, name, cfg);
            if let Some(item) = self.edit_scene_mut().items.iter_mut().find(|i| i.id == id) {
                item.visible = visible;
            }
            self.pending_fit.insert(id);
            self.selected = Some(id);
        }
    }

    /// A separate window with the live program: put it on another monitor and
    /// double-click for full screen (Esc leaves full screen).
    fn projector_window(&mut self, ctx: &egui::Context) {
        if !self.projector_open {
            return;
        }
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("ferrous-projector"),
            egui::ViewportBuilder::default()
                .with_title("Ferrous Studio Projector")
                .with_inner_size([960.0, 540.0])
                .with_min_inner_size([320.0, 180.0]),
            |root, _| {
                let ctx = root.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(Color32::BLACK))
                    .show_inside(root, |ui| {
                        let (cw, ch) = self.canvas_size();
                        let avail = ui.max_rect();
                        let scale = (avail.width() / cw).min(avail.height() / ch).max(0.01);
                        let rect = Rect::from_center_size(
                            avail.center(),
                            Vec2::new(cw * scale, ch * scale),
                        );
                        // Ask the engine for a picture as big as this window shows it.
                        self.note_preview_drawn(ui, rect, false);
                        if let Some(id) = self.program_texture() {
                            ui.painter().image(
                                id,
                                rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let r = ui.interact(avail, egui::Id::new("projector_area"), Sense::click());
                        if r.double_clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                        }
                        if full {
                            ctx.set_cursor_icon(egui::CursorIcon::None);
                        }
                    });
                if full && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            },
        );
        if close {
            self.projector_open = false;
        }
    }

    /// "Resize output (source size)": changes the canvas, which restarts the picture pipeline, so ask first.
    fn resize_confirm_window(&mut self, ctx: &egui::Context) {
        let Some((w, h)) = self.confirm_resize else {
            return;
        };
        let mut done = false;
        egui::Window::new("Resize output").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.label(format!("Set the canvas (base resolution) to {w} × {h}?"));
            ui.label(RichText::new("Sources keep their positions and sizes. Stop streaming and recording first if you can: outputs restart.").small().color(theme::muted()));
            ui.horizontal(|ui| {
                if ui.button("Resize").clicked() {
                    let mut new = self.settings.clone();
                    new.video.base_width = w;
                    new.video.base_height = h;
                    match self.engine.apply_settings(new.clone()) {
                        Ok(()) => self.settings = new,
                        Err(e) => self.toast(format!("Can't resize now: {e}"), true),
                    }
                    done = true;
                }
                if ui.button("Cancel").clicked() {
                    done = true;
                }
            });
        });
        if done {
            self.confirm_resize = None;
        }
    }

    /// The state the source menu shows for `it`.
    fn menu_state(&self, it: &ferrous_core::SceneItem, visible: bool) -> MenuState {
        let items = &self.edit_scene().items;
        let len = items.len();
        let at = items.iter().position(|i| i.id == it.id);
        // Items run back-to-front, so raising means moving towards the end.
        let (can_raise, can_lower) = at.map_or((false, false), |i| (i + 1 < len, i > 0));
        MenuState {
            visible,
            locked: it.locked,
            keep_running: it.keep_running,
            color: it.color,
            filter: it.transform.scale_filter,
            blend: it.transform.blend,
            show: it.show_transition,
            hide: it.hide_transition,
            can_paste: self.clip_item.is_some(),
            can_paste_filters: self.clip_filters.is_some(),
            has_size: self
                .engine
                .source_info(it.id)
                .is_some_and(|((w, h), _)| w > 0 && h > 0),
            can_raise,
            can_lower,
        }
    }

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

    /// A window showing one source on its own. Double-click for full screen.
    fn source_projector_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.source_projector else {
            return;
        };
        let Some(name) = self.item_mut(id).map(|i| i.name.clone()) else {
            self.source_projector = None;
            return;
        };
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("ferrous-source-projector"),
            egui::ViewportBuilder::default()
                .with_title(format!("Ferrous Studio: {name}"))
                .with_inner_size([800.0, 450.0])
                .with_min_inner_size([240.0, 135.0]),
            |root, _| {
                let ctx = root.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(Color32::BLACK))
                    .show_inside(root, |ui| {
                        let avail = ui.max_rect();
                        if let Some((_, tex)) = &self.source_tex {
                            let [w, h] = tex.size();
                            let scale = (avail.width() / w as f32)
                                .min(avail.height() / h as f32)
                                .max(0.01);
                            let rect = Rect::from_center_size(
                                avail.center(),
                                Vec2::new(w as f32 * scale, h as f32 * scale),
                            );
                            ui.painter().image(
                                tex.id(),
                                rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new("Waiting for the source…").color(Color32::GRAY),
                                )
                            });
                        }
                        let r = ui.interact(
                            avail,
                            egui::Id::new("source_projector_area"),
                            Sense::click(),
                        );
                        if r.double_clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                        }
                        if full {
                            ctx.set_cursor_icon(egui::CursorIcon::None);
                        }
                    });
                if full && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            },
        );
        if close {
            self.source_projector = None;
        }
    }

    /// The Multiview dock's one engine write per frame: request (or withdraw) the tile sheet from
    /// the shell's answers, and say whether this window draws it. Runs every pass, so closing the
    /// window withdraws the request even though [`Self::multiview_window`] returns early.
    fn sync_multiview(&mut self, ctx: &egui::Context) {
        let dock_open = self.multiview_open && self.multiview_visible && !Self::window_hidden(ctx);
        let canvas = (
            self.settings.video.base_width,
            self.settings.video.base_height,
        );
        let present_sheet =
            self.render_state.is_some() && self.engine.window_multiview_sheet_supported();
        let tiles = self
            .scenes
            .scenes
            .iter()
            .map(|s| crate::docks::multiview::MultiviewTile::Scene(s.name.clone()))
            .collect();
        self.multiview_dock.set_tiles(tiles);
        self.multiview_dock
            .sync(&self.engine, dock_open, present_sheet, canvas);
        self.engine
            .set_multiview_sheet_displayed(dock_open && present_sheet);
    }

    /// Every scene as a small live picture; click one to switch to it. The
    /// program is outlined in red and, in studio mode, the preview in green.
    fn multiview_window(&mut self, ctx: &egui::Context) {
        if !self.multiview_open {
            return;
        }
        let mut close = false;
        let mut go = None;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("ferrous-multiview"),
            egui::ViewportBuilder::default()
                .with_title("Ferrous Studio Multiview")
                .with_inner_size([1000.0, 640.0])
                .with_min_inner_size([480.0, 320.0]),
            |root, _| {
                if root.ctx().input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                // Its own viewport's state, for the carousel gate in `tick`: a window that is
                // minimised or covered draws no visible picture, so the engine is not asked for one.
                self.multiview_visible = !Self::window_hidden(root.ctx());
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(8, 8, 10))
                            .inner_margin(8.0),
                    )
                    .show_inside(root, |ui| {
                        let (cw, ch) = self.canvas_size();
                        // The one grid rule: fit the cells' aspect (the canvas's) to the window,
                        // charging for empty cells. Nine 16:9 cells give 3 x 3 here; nine 9:16
                        // cells give 5 x 2 rather than a narrow strip. The request uses this
                        // shape on the next frame, before the sheet is composed.
                        let area = ui.available_size();
                        let columns = crate::docks::multiview::fit_columns(
                            self.scenes.scenes.len(),
                            cw / ch.max(1.0),
                            area.x / area.y.max(1.0),
                        );
                        if self.multiview_dock.columns != columns {
                            self.multiview_dock.columns = columns;
                        }
                        let canvas = (cw as u32, ch as u32);
                        let present_sheet = self.render_state.is_some()
                            && self.engine.window_multiview_sheet_supported();
                        let dock_open = self.multiview_open
                            && self.multiview_visible
                            && !Self::window_hidden(ui.ctx());
                        let status = self.engine.multiview_status();
                        let sheet_live = self.window_multiview.is_some() && status.sheet.is_some();
                        if sheet_live {
                            // The live tile sheet replaces the carousel once the engine has
                            // published one; until then the carousel below is the honest picture.
                            let view = crate::docks::multiview::MultiviewView {
                                open: dock_open,
                                present_sheet,
                                programme: self.program_texture(),
                                sheet: self.window_multiview.map(|(_, texture)| {
                                    crate::docks::multiview::MultiviewSheetTexture {
                                        texture,
                                        size: status.sheet.unwrap_or((0, 0)),
                                    }
                                }),
                            };
                            crate::docks::multiview::multiview_dock(
                                ui,
                                &self.multiview_dock,
                                &self.engine,
                                canvas,
                                view,
                            );
                        } else {
                            let aspect = cw / ch;
                            let n = self.scenes.scenes.len();
                            let cols = if n <= 4 {
                                2
                            } else if n <= 9 {
                                3
                            } else {
                                4
                            };
                            let gap = 8.0;
                            let cell_w = ((ui.available_width() - gap * (cols as f32 - 1.0))
                                / cols as f32)
                                .max(60.0);
                            let cell = Vec2::new(cell_w, cell_w / aspect);
                            let live = self.scenes.current;
                            let preview = self.studio_mode.then_some(self.studio_scene);
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                ui.spacing_mut().item_spacing = Vec2::splat(gap);
                                egui::Grid::new("multiview_grid")
                                    .spacing(Vec2::splat(gap))
                                    .show(ui, |ui| {
                                        for i in 0..n {
                                            let (rect, resp) =
                                                ui.allocate_exact_size(cell, Sense::click());
                                            let p = ui.painter();
                                            p.rect_filled(rect, 2.0, Color32::BLACK);
                                            if let Some(Some((_, tex))) = self.multiview_tex.get(i)
                                            {
                                                p.image(
                                                    tex.id(),
                                                    rect,
                                                    Rect::from_min_max(
                                                        Pos2::ZERO,
                                                        Pos2::new(1.0, 1.0),
                                                    ),
                                                    Color32::WHITE,
                                                );
                                            }
                                            let colour = if i == live {
                                                Some(theme::live())
                                            } else if preview == Some(i) {
                                                Some(theme::ok())
                                            } else {
                                                None
                                            };
                                            if let Some(c) = colour {
                                                p.rect_stroke(
                                                    rect,
                                                    2.0,
                                                    Stroke::new(3.0, c),
                                                    StrokeKind::Inside,
                                                );
                                            } else if resp.hovered() {
                                                p.rect_stroke(
                                                    rect,
                                                    2.0,
                                                    Stroke::new(2.0, theme::accent()),
                                                    StrokeKind::Inside,
                                                );
                                            }
                                            let label = p.layout_no_wrap(
                                                format!(
                                                    "{}  {}",
                                                    i + 1,
                                                    self.scenes.scenes[i].name
                                                ),
                                                egui::FontId::proportional(13.0),
                                                Color32::WHITE,
                                            );
                                            let tag = Rect::from_min_size(
                                                rect.min,
                                                label.size() + Vec2::new(12.0, 6.0),
                                            );
                                            p.rect_filled(tag, 2.0, Color32::from_black_alpha(170));
                                            p.galley(
                                                tag.min + Vec2::new(6.0, 3.0),
                                                label,
                                                Color32::WHITE,
                                            );
                                            if resp.clicked() {
                                                go = Some(i);
                                            }
                                            if (i + 1) % cols == 0 {
                                                ui.end_row();
                                            }
                                        }
                                    });
                            });
                        }
                    });
            },
        );
        if close {
            self.multiview_open = false;
        }
        if let Some(i) = go {
            if self.studio_mode {
                self.studio_scene = i;
            } else {
                self.scenes.current = i;
            }
            self.selected = None;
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

    /// Asks for per-session server URLs and keys (e.g. TikTok LIVE) before going live.
    fn session_prompt_window(&mut self, ctx: &egui::Context) {
        let tiktok_pending = self.tiktok.as_ref().is_some_and(|t| t.pending);
        let tiktok_on = self.tiktok.as_ref().is_some_and(|t| t.enabled());
        let Some(entries) = &mut self.session_prompt else {
            return;
        };
        let mut go = false;
        let mut cancel = false;
        egui::Window::new("Go live").collapsible(false).anchor(Align2::CENTER_CENTER, [0.0, 0.0]).default_width(460.0).show(ctx, |ui| {
            ui.label("These destinations issue a new server URL and stream key for every LIVE session. Paste this session's details (they aren't saved).");
            match tiktok_pending {
                true => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Creating your TikTok LIVE room: the server URL and stream key fill in by themselves.");
                    });
                }
                false if tiktok_on => {
                    ui.label(RichText::new("TikTok's server URL and stream key come from the TikTok LIVE dock.").small().color(theme::muted()));
                }
                false => {
                    ui.label(RichText::new("TikTok: open LIVE Studio or LIVE Center on tiktok.com, set up your LIVE, then copy the Server URL and Stream Key. Or sign in once in the TikTok LIVE dock and they fill in by themselves.").small().color(theme::muted()));
                }
            }
            for (name, server, key) in entries.iter_mut() {
                ui.add_space(6.0);
                ui.label(RichText::new(name.as_str()).strong());
                ui.add(egui::TextEdit::singleline(server).hint_text("Server URL (rtmp://…)").desired_width(f32::INFINITY));
                ui.add(egui::TextEdit::singleline(key).hint_text("Stream key").password(true).desired_width(f32::INFINITY));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ready = entries.iter().all(|(_, s, k)| !s.trim().is_empty() && !k.trim().is_empty());
                if ui.add_enabled(ready, egui::Button::new(RichText::new("Go Live").strong()).fill(theme::live())).clicked() {
                    go = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if go {
            let keys: std::collections::HashMap<String, (String, String)> = entries
                .iter()
                .map(|(n, s, k)| (n.clone(), (s.trim().to_string(), k.trim().to_string())))
                .collect();
            self.session_prompt = None;
            if let Some(t) = &mut self.tiktok {
                t.fill = None;
            }
            let (keys, main) = crate::tiktok::split_keys(keys);
            self.start_in_background(StartKind::Stream, move |c| {
                match c.start_streaming_as(&keys, main) {
                    Ok(()) => ("Going live…".into(), false),
                    Err(e) => (format!("Couldn't start stream: {e}"), true),
                }
            });
        } else if cancel {
            self.session_prompt = None;
            // A TikTok LIVE room made for this stream isn't used: end it.
            if let Some(t) = &mut self.tiktok {
                t.fill = None;
                t.cancel_start();
                t.watch_stream(false);
            }
        }
    }

    fn obs_wizard_window(&mut self, ctx: &egui::Context) {
        use crate::obs_import::{Done, Outcome};
        let Some(w) = &mut self.obs_wizard else {
            return;
        };
        match w.ui(ctx) {
            Outcome::None => {}
            Outcome::Close => self.obs_wizard = None,
            Outcome::Run {
                collections,
                profile,
            } => {
                use ferrous_core::library::Kind;
                let mut results = Vec::new();
                let mut first = None;
                for path in collections {
                    let stem = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or("Imported".into());
                    match ferrous_core::import_obs::import_file(&path) {
                        Ok((coll, report)) => {
                            let name = self
                                .library
                                .unique_name(Kind::Collection, &format!("{stem} (from OBS)"));
                            match self.library.save_collection(&name, &coll) {
                                Ok(()) => {
                                    first.get_or_insert(name.clone());
                                    results.push(Done::Collection { name, report });
                                }
                                Err(e) => results.push(Done::Failed {
                                    file: stem,
                                    why: e.to_string(),
                                }),
                            }
                        }
                        Err(e) => results.push(Done::Failed {
                            file: stem,
                            why: e.to_string(),
                        }),
                    }
                }
                let mut profile_done = None;
                let mut new_profile = None;
                if let Some((obs_name, dir)) = profile {
                    let mut s = self.settings.clone();
                    match ferrous_core::import_obs::apply_profile(&dir, &mut s) {
                        Ok(notes) => {
                            let name = self
                                .library
                                .unique_name(Kind::Profile, &format!("{obs_name} (from OBS)"));
                            match self.library.save_profile(&name, &s) {
                                Ok(()) => {
                                    new_profile = Some(name.clone());
                                    profile_done = Some((name, notes));
                                }
                                Err(e) => results.push(Done::Failed {
                                    file: format!("profile {obs_name}"),
                                    why: e.to_string(),
                                }),
                            }
                        }
                        Err(e) => results.push(Done::Failed {
                            file: format!("profile {obs_name}"),
                            why: e.to_string(),
                        }),
                    }
                }
                if let Some(name) = first {
                    self.switch_library(Kind::Collection, name);
                }
                if let Some(name) = new_profile {
                    self.switch_library(Kind::Profile, name);
                }
                if let Some(w) = &mut self.obs_wizard {
                    w.finish(results, profile_done);
                }
            }
        }
    }

    fn import_report_window(&mut self, ctx: &egui::Context) {
        let Some((name, r)) = &self.import_report else {
            return;
        };
        let mut open = true;
        egui::Window::new("Imported from OBS")
            .open(&mut open)
            .default_width(460.0)
            .show(ctx, |ui| {
                ui.label(format!(
                    "Created scene collection \"{name}\": {} scenes, {} sources, {} filters.",
                    r.scenes, r.items, r.filters
                ));
                if r.skipped.is_empty() {
                    ui.colored_label(theme::ok(), "Everything was imported.");
                } else {
                    ui.label(RichText::new("Needs attention:").strong());
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for s in &r.skipped {
                                ui.label(RichText::new(format!("• {s}")).small());
                            }
                        });
                }
            });
        if !open {
            self.import_report = None;
        }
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

    /// The program preview to draw: the compositor's own texture when it shares this window's device,
    /// else the uploaded copy.
    fn program_texture(&self) -> Option<egui::TextureId> {
        self.window_preview
            .map(|(_, id)| id)
            .or_else(|| self.preview_tex.as_ref().map(|t| t.id()))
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

    /// Starts an output on a helper thread; its message is shown when it's done (see `poll_starts`).
    fn start_in_background(
        &mut self,
        kind: StartKind,
        start: impl FnOnce(ferrous_engine::Control) -> (String, bool) + Send + 'static,
    ) {
        let control = self.engine.control();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(format!("start {kind:?}"))
            .spawn(move || {
                let _ = tx.send(start(control));
            });
        match spawned {
            Ok(_) => self.starting.push((kind, rx)),
            Err(e) => self.toast(format!("Couldn't start: {e}"), true),
        }
    }

    fn is_starting(&self, kind: StartKind) -> bool {
        self.starting.iter().any(|(k, _)| *k == kind)
    }

    fn poll_starts(&mut self) {
        let mut done = Vec::new();
        self.starting.retain(|(_, rx)| match rx.try_recv() {
            Ok(msg) => {
                done.push(msg);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
        for (msg, error) in done {
            if !msg.is_empty() {
                self.toast(msg, error);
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

    /// +1 = toward the top of the list (drawn later / on top).
    /// Carries out a choice from a source's right-click menu.
    /// `vert`: chosen on the vertical canvas, where visibility and the
    /// transform commands apply to that canvas's own layout.
    fn source_action(&mut self, id: u64, action: SourceAction, vert: bool) {
        self.selected = Some(id);
        let (cw, ch) = if vert {
            self.vertical_size().unwrap_or_else(|| self.canvas_size())
        } else {
            self.canvas_size()
        };
        let size = self.engine.source_info(id).map(|(s, _)| s);
        match action {
            SourceAction::Properties => self.props_win = Some(id),
            SourceAction::Filters => self.filters_win = Some(id),
            SourceAction::Rename => {
                let name = self
                    .item_mut(id)
                    .map(|i| i.name.clone())
                    .unwrap_or_default();
                self.rename = Some(Rename::Item(id, name));
            }
            SourceAction::Duplicate => {
                let scene = self.edit_index();
                if let Some(new) = self.scenes.duplicate_item(scene, id) {
                    self.selected = Some(new);
                    self.toast(
                        "Duplicated as a clone of the same source (no second capture).".to_string(),
                        false,
                    );
                }
            }
            SourceAction::Remove => {
                let name = self
                    .item_mut(id)
                    .map(|i| i.name.clone())
                    .unwrap_or_default();
                self.edit_scene_mut().items.retain(|i| i.id != id);
                self.selected = None;
                self.toast_undo(format!("Removed “{name}”"));
                if self.props_win == Some(id) {
                    self.props_win = None;
                }
                if self.filters_win == Some(id) {
                    self.filters_win = None;
                }
            }
            SourceAction::MoveUp => self.move_selected(1),
            SourceAction::MoveDown => self.move_selected(-1),
            SourceAction::MoveTop | SourceAction::MoveBottom => {
                let items = &mut self.edit_scene_mut().items;
                if let Some(i) = items.iter().position(|it| it.id == id) {
                    let it = items.remove(i);
                    // Items are drawn bottom-up: the top of the list is the end.
                    if action == SourceAction::MoveTop {
                        items.push(it)
                    } else {
                        items.insert(0, it)
                    }
                }
            }
            SourceAction::ToggleVisible if vert => {
                if let Some((w, h)) = self.vertical_size() {
                    let (mw, mh) = self.canvas_size();
                    if let Some(p) = self.edit_scene_mut().vertical_placement_mut(
                        id,
                        (w as u32, h as u32),
                        (mw as u32, mh as u32),
                    ) {
                        p.visible = !p.visible;
                    }
                }
            }
            SourceAction::ToggleVisible => {
                if let Some(i) = self.item_mut(id) {
                    i.visible = !i.visible;
                }
            }
            SourceAction::ToggleLock => {
                if let Some(i) = self.item_mut(id) {
                    i.locked = !i.locked;
                }
            }
            SourceAction::AddSource(i) => {
                if let Some(kind) = crate::add_source::Kind::BUILTIN.get(i).cloned() {
                    self.add_source_kind(kind);
                }
            }
            SourceAction::Projector => self.source_projector = Some(id),
            SourceAction::Screenshot => self.pending_shot = Some((id, std::time::Instant::now())),
            SourceAction::SetColor(c) => {
                if let Some(i) = self.item_mut(id) {
                    i.color = c;
                }
            }
            SourceAction::ScaleFilter(f) => {
                if let Some(i) = self.item_mut(id) {
                    i.transform.scale_filter = f;
                }
            }
            SourceAction::Blend(b) => {
                if let Some(i) = self.item_mut(id) {
                    i.transform.blend = b;
                }
            }
            SourceAction::ShowTransition(t) => {
                if let Some(i) = self.item_mut(id) {
                    i.show_transition = t;
                }
            }
            SourceAction::HideTransition(t) => {
                if let Some(i) = self.item_mut(id) {
                    i.hide_transition = t;
                }
            }
            SourceAction::ResizeOutput => {
                if let Some((w, h)) = size.filter(|(w, h)| *w > 0 && *h > 0) {
                    // The encoders need even sides.
                    self.confirm_resize = Some((w & !1, h & !1));
                }
            }
            SourceAction::Copy => {
                self.clip_item = self.item_mut(id).map(|i| i.clone());
                self.toast("Copied. Paste (Reference) shares the same source; Paste (Duplicate) makes its own.".to_string(), false);
            }
            SourceAction::PasteReference | SourceAction::PasteDuplicate => {
                if let Some(copied) = self.clip_item.clone() {
                    let scene = self.edit_index();
                    let new = self.scenes.paste_item(
                        scene,
                        &copied,
                        action == SourceAction::PasteReference,
                    );
                    self.selected = Some(new);
                }
            }
            SourceAction::CopyFilters => {
                self.clip_filters = self
                    .item_mut(id)
                    .map(|i| (i.video_filters.clone(), i.audio_filters.clone()));
                self.toast("Filters copied.".to_string(), false);
            }
            SourceAction::PasteFilters => {
                if let Some((v, a)) = self.clip_filters.clone() {
                    if let Some(i) = self.item_mut(id) {
                        i.video_filters = v;
                        i.audio_filters = a;
                    }
                }
            }
            SourceAction::ToggleKeepRunning => {
                if let Some(i) = self.item_mut(id) {
                    i.keep_running = !i.keep_running;
                }
            }
            SourceAction::RotateCw | SourceAction::RotateCcw => {
                let step = if action == SourceAction::RotateCw {
                    90.0
                } else {
                    -90.0
                };
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| {
                    t.rotation = (t.rotation + step).rem_euclid(360.0)
                });
            }
            SourceAction::ResetCrop => {
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| t.crop = [0; 4])
            }
            SourceAction::ResetTransform => {
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| {
                    *t = Transform::default()
                })
            }
            SourceAction::FitToScreen
            | SourceAction::StretchToScreen
            | SourceAction::CenterOnScreen
            | SourceAction::CenterHorizontally
            | SourceAction::CenterVertically => {
                let Some((w, h)) = size.filter(|(w, _)| *w > 0) else {
                    return;
                };
                self.set_layout(vert, id, (w, h), |t| match action {
                    SourceAction::FitToScreen => *t = fit_rotated(t, w, h, cw, ch),
                    SourceAction::StretchToScreen => {
                        t.x = 0.0;
                        t.y = 0.0;
                        t.scale_x = cw / w.saturating_sub(t.crop[0] + t.crop[2]).max(1) as f32;
                        t.scale_y = ch / h.saturating_sub(t.crop[1] + t.crop[3]).max(1) as f32;
                    }
                    _ => {
                        let (ow, oh) = t.output_size(w, h);
                        if action != SourceAction::CenterVertically {
                            t.x = (cw - ow) / 2.0;
                        }
                        if action != SourceAction::CenterHorizontally {
                            t.y = (ch - oh) / 2.0;
                        }
                    }
                });
            }
        }
    }

    /// True when the scene `name` draws no picture: it's empty, or holds only audio sources and scenes that
    /// themselves show nothing.
    fn scene_shows_nothing(&self, name: &str, depth: u8) -> bool {
        use ferrous_core::SourceConfig;
        let Some(scene) = self.scenes.scenes.iter().find(|s| s.name == name) else {
            return false;
        };
        depth < 4
            && scene.items.iter().all(|i| match &i.source {
                SourceConfig::ApplicationAudio { .. } => true,
                SourceConfig::Scene { name } => self.scene_shows_nothing(name, depth + 1),
                _ => false,
            })
    }

    /// The Properties and Filters windows opened from the right-click menu.
    fn source_windows(&mut self, ctx: &egui::Context) {
        for (filters, slot) in [(false, self.props_win), (true, self.filters_win)] {
            let Some(id) = slot else { continue };
            let Some(name) = self.item_mut(id).map(|i| i.name.clone()) else {
                if filters {
                    self.filters_win = None
                } else {
                    self.props_win = None
                }
                continue;
            };
            let title = if filters {
                format!("Filters for '{name}'")
            } else {
                format!("Properties for '{name}'")
            };
            let mut open = true;
            let mut done = false;
            egui::Window::new(title)
                .id(egui::Id::new(("source_window", filters)))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(440.0)
                .show(ctx, |ui| {
                    // Sized to its contents; scrolls only when very tall.
                    let max_h = ctx.content_rect().height() * 0.75;
                    egui::ScrollArea::vertical()
                        .max_height(max_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_width(440.0);
                            self.properties_contents(
                                ui,
                                id,
                                if filters {
                                    PropsPart::Filters
                                } else {
                                    PropsPart::Settings
                                },
                            );
                        });
                    ui.add_space(6.0);
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        done = ui.button("Close").clicked();
                    });
                });
            if !open || done {
                if filters {
                    self.filters_win = None
                } else {
                    self.props_win = None
                }
            }
        }
    }

    fn move_selected(&mut self, dir: i32) {
        let Some(id) = self.selected else { return };
        let items = &mut self.edit_scene_mut().items;
        if let Some(i) = items.iter().position(|it| it.id == id) {
            let j = i as i32 + dir;
            if j >= 0 && (j as usize) < items.len() {
                items.swap(i, j as usize);
            }
        }
    }

    // ------------------------------------------------------ right: controls

    /// Whether an output is running (or starting): the engine keeps a live output on the canvas it
    /// started on, so the mode switch may only change the next start while this is true.
    fn live_output_running(&self) -> bool {
        self.engine.is_streaming()
            || self.engine.is_recording()
            || self.is_starting(StartKind::Stream)
            || self.is_starting(StartKind::Record)
    }

    /// Applies a mode chosen in a canvas header: immediately, on the one `Settings.output` value
    /// that Settings → Stream also edits, and says what actually happened. A live output keeps its
    /// canvas, so the toast says "next start" instead of pretending it changed shape.
    fn set_output_mode(&mut self, mode: OutputMode) {
        if self.settings.output == mode {
            return;
        }
        // A mode that needs the vertical canvas is only selectable once it exists; Settings →
        // Video → Canvas has the switch and the one-click default.
        if mode != OutputMode::Landscape && self.settings.video.vertical.is_none() {
            return;
        }
        let live = self.live_output_running();
        let mut next = self.settings.clone();
        next.output = mode;
        match self.engine.apply_settings(next.clone()) {
            Ok(()) => {
                self.adopt_settings(next);
                if let Err(e) = self
                    .library
                    .save_profile(&self.active.profile, &self.settings)
                {
                    self.toast(format!("Couldn't save the profile: {e}"), true);
                }
                let text = crate::settings_ui::output_apply_toast(&self.settings, mode, live);
                self.toast(text, false);
            }
            Err(e) => self.toast(e.to_string(), true),
        }
    }

    /// The output-mode switch in a canvas dock's header: `Landscape · Vertical · Both`, centred in
    /// the header row between the tab title (left) and the close/grip affordances (right). The
    /// title ellipsises into what the centred control leaves; the control never shrinks or moves
    /// with the selection (equal segments). Sizes and the session count are on hover.
    fn canvas_header_switch(&mut self, ui: &mut egui::Ui, bar: Rect, dock: crate::layout::Dock) {
        let font = theme::font_ui(theme::TYPE_BODY);
        let labels = ["Landscape", "Vertical", "Both"];
        let width = crate::settings_ui::segmented_width(ui, &labels, &font, theme::SPACE_L);
        let pos = egui::pos2(
            bar.center().x - width / 2.0,
            bar.center().y - theme::control_height() / 2.0,
        );
        let has_vertical = self.settings.video.vertical.is_some();
        let sizes: Vec<String> = OutputMode::ALL
            .iter()
            .map(|mode| {
                if *mode != OutputMode::Landscape && !has_vertical {
                    "Turn on the vertical canvas in Settings → Video → Canvas.".to_string()
                } else {
                    crate::settings_ui::output_consequence_for(&self.settings, *mode)
                }
            })
            .collect();
        let tips: Vec<Option<&str>> = sizes.iter().map(|size| Some(size.as_str())).collect();
        let enabled = [true, has_vertical, has_vertical];
        let selected = OutputMode::ALL
            .iter()
            .position(|mode| *mode == self.settings.output)
            .unwrap_or(0);
        let detail = format!(
            ", {}",
            crate::settings_ui::output_sessions_text(&self.settings)
        );
        let picked = egui::Area::new(egui::Id::new(("canvas_header_output", dock.id())))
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
                    &tips,
                    font.clone(),
                    theme::control_height(),
                )
            })
            .inner;
        if let Some(index) = picked {
            self.set_output_mode(OutputMode::ALL[index]);
        }
    }

    fn controls_dock(&mut self, ui: &mut egui::Ui) {
        if self.settings.ui.simple_mode {
            return self.simple_controls(ui);
        }
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Design order: Start Streaming (primary), Start Recording, then the replay pair and the
            // virtual camera, with Settings/Recordings as the footer. Studio Mode sits in "More" so
            // it never pushes Stop off the dock.
            let h = theme::control_height();
            let gap = theme::row_gap();
            // Dock padding, two primary rows, three secondary rows, the lifecycle
            // line, More, the footer and the gaps between them.
            let primary = h + theme::SPACE_M;
            let full =
                2.0 * primary + 3.0 * h + theme::SPACE_L + 2.0 * h + 6.0 * gap + theme::SPACE_M;
            self.controls_compact = ui.available_height() < full;
            let action_h = if self.controls_compact {
                h + theme::SPACE_XS
            } else {
                primary
            };
            let st = self.engine.status();
            ui.horizontal(|ui| {
                if theme::is_in_dock() {
                    // The tab names the dock, but this row also carries the Settings/Recordings
                    // actions and the LIVE/REC pills: without its own title it reads as an empty
                    // bordered header.
                    theme::label(ui, "Controls");
                } else {
                    widgets::dock_title(ui, "Controls");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("📁")
                        .on_hover_text("Recordings: open the folder")
                        .clicked()
                    {
                        open_folder(&self.settings.record.folder);
                    }
                    if ui.small_button("⚙").on_hover_text("Settings").clicked() {
                        self.settings_win.open_with(&self.settings, &self.scenes);
                    }
                    if st.recording.active {
                        status_pill(
                            ui,
                            &format!("REC {}", fmt_duration(st.recording.elapsed)),
                            theme::rec(),
                        );
                    }
                    if st.streaming.active {
                        status_pill(
                            ui,
                            &format!("LIVE {}", fmt_duration(st.streaming.elapsed)),
                            theme::live(),
                        );
                    }
                });
            });
            let streaming = self.engine.is_streaming();
            let label = if self.is_starting(StartKind::Stream) {
                "Starting…"
            } else if streaming {
                "Stop Streaming"
            } else {
                "Start Streaming"
            };
            let streaming_icon = if streaming { Icon::Stop } else { Icon::Play };
            // The primary action: the one accent gradient in the column.
            if widgets::action_button(
                ui,
                Some(streaming_icon),
                label,
                Tone::Primary,
                streaming,
                action_h,
            )
            .clicked()
            {
                self.request_start(crate::preflight::Kind::Stream);
            }
            let recording = self.engine.is_recording();
            let label = if self.is_starting(StartKind::Record) {
                "Starting…"
            } else if recording {
                "Stop Recording"
            } else {
                "Start Recording"
            };
            // Everything else is one button style, icon in the 20 pt gutter.
            if secondary_action(
                ui,
                Lead::Icon(
                    if recording { Icon::Stop } else { Icon::Record },
                    theme::rec(),
                ),
                label,
                recording,
                true,
                Vec2::new(ui.available_width(), action_h),
            )
            .clicked()
            {
                self.request_start(crate::preflight::Kind::Record);
            }
            self.replay_and_vcam(ui);
            self.output_lifecycle_line(ui, &st);
            self.more_disclosure(ui);
            self.settings_and_recordings(ui);
        });
    }

    /// The "More" disclosure: Studio Mode lives here so it never pushes Stop off the dock. One row on
    /// the action grid; the open state is per-dock temp data, as the old collapsing header's was.
    fn more_disclosure(&mut self, ui: &mut egui::Ui) {
        let id = ui.make_persistent_id("controls_more");
        let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
        if self.studio_mode {
            open = true;
        }
        if disclosure_row(ui, "More", open, theme::control_height()).clicked() && !self.studio_mode
        {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        if !open {
            return;
        }
        let label = if self.studio_mode {
            "Exit Studio Mode"
        } else {
            "Studio Mode"
        };
        if secondary_action(
            ui,
            Lead::None,
            label,
            self.studio_mode,
            true,
            Vec2::new(ui.available_width(), theme::control_height()),
        )
        .on_hover_text(
            "Edit the next scene privately in a second preview, then push it live with Transition.",
        )
        .clicked()
        {
            self.studio_mode = !self.studio_mode;
            self.studio_scene = self.scenes.current;
            self.selected = None;
        }
    }

    /// The Simple layout's controls: two big buttons and little else.
    fn simple_controls(&mut self, ui: &mut egui::Ui) {
        use crate::preflight::Kind as Start;
        use StartKind as Start2;
        self.controls_compact = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Controls");
            // The two big buttons are page-title weight on the control radius; the
            // 52 pt height is the control height plus a section gap.
            let big_h = theme::control_height() + theme::SPACE_XL;
            let big = |ui: &mut egui::Ui, text: &str, active: bool| -> egui::Response {
                let base = if active {
                    theme::live()
                } else {
                    theme::accent().linear_multiply(0.75)
                };
                ui.add_sized(
                    [ui.available_width(), big_h],
                    egui::Button::new(
                        RichText::new(text)
                            .font(theme::font_display(theme::TYPE_DIALOG))
                            .color(Color32::WHITE),
                    )
                    .fill(base)
                    .corner_radius(theme::radius_control() as u8),
                )
            };
            let recording = self.engine.is_recording();
            let label = if self.is_starting(Start2::Record) {
                "…  Starting"
            } else if recording {
                "■  Stop Recording"
            } else {
                "●  Start Recording"
            };
            if big(ui, label, recording)
                .on_hover_text("Saves a video of what's in the preview.")
                .clicked()
            {
                self.request_start(Start::Record);
            }
            let st = self.engine.status();
            let hint = if recording {
                format!("Recording… {}", fmt_duration(st.recording.elapsed))
            } else {
                format!("Saves to {}", self.settings.record.folder.display())
            };
            ui.label(RichText::new(hint).small().color(theme::muted()));
            ui.add_space(theme::row_gap());
            let streaming = self.engine.is_streaming();
            let label = if self.is_starting(Start2::Stream) {
                "…  Starting"
            } else if streaming {
                "■  Stop Streaming"
            } else {
                "📡  Go Live"
            };
            if big(ui, label, streaming)
                .on_hover_text("Streams the preview to your streaming service.")
                .clicked()
            {
                self.request_start(Start::Stream);
            }
            let hint = if streaming {
                format!("Live… {}", fmt_duration(st.streaming.elapsed))
            } else {
                format!("To {}", self.settings.stream.service)
            };
            ui.label(RichText::new(hint).small().color(theme::muted()));
            self.output_lifecycle_line(ui, &st);
            self.more_disclosure(ui);
            // The footer sits at the bottom of the card when it is tall: a column
            // that ends in a gap reads as a missing panel.
            let footer = theme::control_height();
            let spare = ui.available_height() - footer;
            if spare.is_finite() && spare > theme::SPACE_L {
                ui.add_space(spare - theme::SPACE_L);
            } else {
                ui.add_space(theme::SPACE_S);
            }
            self.settings_and_recordings(ui);
        });
    }

    /// Settings and Recordings, sharing the row evenly so they stay centred at any dock width (and
    /// stacking when it is too narrow for both labels). Two halves of the one action style.
    fn settings_and_recordings(&mut self, ui: &mut egui::Ui) {
        // A hairline and a little air separate the footer from the action stack.
        let top = ui.available_rect_before_wrap().top();
        ui.painter().hline(
            ui.available_rect_before_wrap().x_range(),
            top,
            Stroke::new(1.0, theme::line_soft()),
        );
        ui.add_space(theme::SPACE_S);
        let full = ui.available_width();
        let gap = theme::SPACE_S;
        let h = theme::control_height();
        let (settings, recordings) = if full >= 220.0 {
            let w = (full - gap) / 2.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                (
                    secondary_action(
                        ui,
                        Lead::Glyph("⚙"),
                        "Settings",
                        false,
                        true,
                        Vec2::new(w, h),
                    )
                    .clicked(),
                    secondary_action(
                        ui,
                        Lead::Glyph("📁"),
                        "Recordings",
                        false,
                        true,
                        Vec2::new(w, h),
                    )
                    .clicked(),
                )
            })
            .inner
        } else {
            (
                secondary_action(
                    ui,
                    Lead::Glyph("⚙"),
                    "Settings",
                    false,
                    true,
                    Vec2::new(full, h),
                )
                .clicked(),
                secondary_action(
                    ui,
                    Lead::Glyph("📁"),
                    "Recordings",
                    false,
                    true,
                    Vec2::new(full, h),
                )
                .clicked(),
            )
        };
        if settings {
            self.settings_win.open_with(&self.settings, &self.scenes);
        }
        if recordings {
            open_folder(&self.settings.record.folder);
        }
    }

    /// One line under the Controls buttons for the last output that stopped: what it wrote, the
    /// A/V drift at the stop, and whether the stop was clean or failed. It reads the engine's
    /// `OutputStatus` (a `last_stop` report exists only while that output is stopped, since a start
    /// clears it), which this dock already polls every frame: no timer, no extra state.
    fn output_lifecycle_line(&self, ui: &mut egui::Ui, st: &ferrous_engine::EngineStatus) {
        let report = st
            .recording
            .last_stop
            .as_ref()
            .map(|r| ("recording", r))
            .or_else(|| st.streaming.last_stop.as_ref().map(|r| ("stream", r)));
        let Some((what, r)) = report else {
            return;
        };
        let (text, is_error, tip) = stop_summary(what, r);
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .font(theme::font_ui(10.5))
                    .color(if is_error {
                        theme::warn()
                    } else {
                        theme::muted()
                    }),
            )
            .truncate(),
        )
        .on_hover_text(tip);
    }

    /// Instant replay and the virtual camera, stacked full width in the design. Both are the one
    /// secondary action style, so their icons line up in the 20 pt gutter.
    fn replay_and_vcam(&mut self, ui: &mut egui::Ui) {
        let row_h = if self.controls_compact {
            theme::control_height_compact()
        } else {
            theme::control_height()
        };
        let replay = self.engine.is_replay_active();
        let label = if self.is_starting(StartKind::Replay) {
            "Starting…"
        } else if replay {
            "Stop Replay Buffer"
        } else {
            "Start Replay Buffer"
        };
        let toggle = secondary_action(
            ui,
            Lead::Icon(
                if replay { Icon::Stop } else { Icon::Play },
                theme::text(),
            ),
            label,
            replay,
            true,
            Vec2::new(ui.available_width(), row_h),
        )
        .on_hover_text(
            "Keeps the last few seconds in memory so you can save a replay after something happens.",
        )
        .clicked();
        let save = secondary_action(
            ui,
            Lead::Icon(Icon::Save, theme::text()),
            "Save Replay",
            false,
            replay,
            Vec2::new(ui.available_width(), row_h),
        )
        // A disabled row still hovers (Sense::hover), so the why must be the tip
        // itself: `on_disabled_hover_text` keys off the Ui's enabled flag, not ours.
        .on_hover_text(if replay {
            "Writes the replay buffer to a file now."
        } else {
            "Start the replay buffer first; it holds the last few seconds."
        })
        .clicked();
        if toggle {
            self.perform(HotkeyAction::ToggleReplayBuffer);
        }
        if save {
            self.perform(HotkeyAction::SaveReplay);
        }
        let vcam = self.engine.virtual_camera_status();
        let label = match vcam {
            None => "Start Virtual Camera".to_string(),
            Some((true, _)) => "Stop Virtual Camera  ·  in use".to_string(),
            Some((false, _)) => "Stop Virtual Camera".to_string(),
        };
        let r = secondary_action(
            ui,
            Lead::Icon(Icon::Monitor, theme::text()),
            &label,
            vcam.is_some(),
            true,
            Vec2::new(ui.available_width(), row_h),
        )
        .on_hover_text(
            "\"Ferrous Studio Virtual Camera\" (1080p30) for Zoom, Teams, Discord, browsers… Needs Windows 11 and the camera installed once (Tools → Install Virtual Camera).",
        );
        if r.clicked() {
            if vcam.is_some() {
                self.engine.stop_virtual_camera();
            } else if let Err(e) = self.engine.start_virtual_camera() {
                self.toast(format!("{e:#}"), true);
            }
        }
        if vcam.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
        }
    }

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
                                    if !ch.active() && ui.available_width() > name_w + 70.0 {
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

    /// The little window for renaming a mixer channel. A source's channel carries the source's own name, so
    /// renaming it renames the source; Desktop Audio and Mic/Aux keep their names in the settings.
    fn mixer_rename_window(&mut self, ctx: &egui::Context) {
        let Some((id, buf)) = &mut self.mixer_rename else {
            return;
        };
        let mut done: Option<bool> = None;
        egui::Window::new("Rename audio source")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let r = ui.add(egui::TextEdit::singleline(buf).desired_width(260.0));
                if !r.has_focus() && !r.lost_focus() {
                    r.request_focus();
                }
                ui.horizontal(|ui| {
                    if ui.button("Rename").clicked()
                        || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        done = Some(false);
                    }
                });
            });
        let Some(apply) = done else { return };
        let (id, name) = (id.clone(), buf.trim().to_string());
        self.mixer_rename = None;
        if !apply {
            return;
        }
        match id.as_str() {
            "desktop" => self.settings.audio.desktop_name = name,
            "mic" => self.settings.audio.mic_name = name,
            _ => {
                if !name.is_empty() {
                    if let Some(e) = self
                        .settings
                        .audio
                        .extra_inputs
                        .iter_mut()
                        .find(|e| e.id == id)
                    {
                        e.name = name.clone();
                    } else if let Some(item_id) = id
                        .strip_prefix("source-")
                        .and_then(|n| n.parse::<u64>().ok())
                    {
                        if let Some(item) = self.item_mut(item_id) {
                            item.name = name;
                        }
                    }
                }
            }
        }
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

    /// View → Docks → Custom Browser Docks…: add, rename, re-point or
    /// remove docks that show a web page.
    fn custom_docks_window(&mut self, ctx: &egui::Context) {
        let Some(draft) = self.dock_editor.as_mut() else {
            return;
        };
        let mut open = true;
        let (mut apply, mut cancel) = (false, false);
        egui::Window::new("Custom Browser Docks").open(&mut open).collapsible(false).show(ctx, |ui| {
            ui.set_min_width(600.0);
            ui.label(
                RichText::new("Each one becomes a dock you can snap anywhere, like the built-in ones. Sign-ins (e.g. to chat) are remembered.")
                    .small()
                    .color(theme::muted()),
            );
            ui.add_space(6.0);
            let mut remove = None;
            egui::Grid::new("custom_docks").num_columns(3).spacing([8.0, 6.0]).show(ui, |ui| {
                if !draft.is_empty() {
                    ui.label(RichText::new("Dock name").small().strong());
                    ui.label(RichText::new("URL").small().strong());
                    ui.end_row();
                }
                for (i, d) in draft.iter_mut().enumerate() {
                    ui.add_sized([150.0, 24.0], egui::TextEdit::singleline(&mut d.name));
                    ui.add_sized([390.0, 24.0], egui::TextEdit::singleline(&mut d.url).hint_text("https://…"));
                    if ui.small_button("🗑").on_hover_text("Remove this dock").clicked() {
                        remove = Some(i);
                    }
                    ui.end_row();
                }
            });
            if let Some(i) = remove {
                draft.remove(i);
            }
            if draft.is_empty() {
                ui.label(RichText::new("No custom docks yet.").small().color(theme::muted()));
            }
            ui.add_space(4.0);
            let next_id = draft.iter().map(|d| d.id).chain(self.settings.ui.custom_docks.iter().map(|d| d.id)).max().unwrap_or(0) + 1;
            ui.horizontal(|ui| {
                if ui.button("+ Add dock").clicked() {
                    draft.push(ferrous_core::CustomDock { id: next_id, name: format!("Dock {}", draft.len() + 1), url: String::new() });
                }
                ui.menu_button("+ Common…", |ui| {
                    for (name, url, tip) in [
                        ("Twitch Chat", "https://www.twitch.tv/popout/CHANNEL/chat?darkpopout", "Replace CHANNEL with your channel name"),
                        ("Twitch Activity Feed", "https://dashboard.twitch.tv/popout/u/CHANNEL/stream-manager/activity-feed", "Replace CHANNEL with your channel name"),
                        ("YouTube Live Chat", "https://www.youtube.com/live_chat?is_popout=1&v=VIDEO_ID", "Replace VIDEO_ID with your stream's video id"),
                    ] {
                        if ui.button(name).on_hover_text(tip).clicked() {
                            draft.push(ferrous_core::CustomDock { id: next_id, name: name.into(), url: url.into() });
                            ui.close();
                        }
                    }
                });
            });
            ui.label(RichText::new("StreamElements, Streamlabs and other services give you a dock or popout URL in their dashboards.").small().color(theme::muted()));
            ui.separator();
            ui.horizontal(|ui| {
                apply = ui.button("Apply").clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
        if apply {
            let mut new = self.dock_editor.take().unwrap_or_default();
            for d in &mut new {
                d.name = d.name.trim().to_string();
                if d.name.is_empty() {
                    d.name = format!("Dock {}", d.id);
                }
                d.url = crate::webdock::normalize_url(&d.url);
            }
            let old: Vec<u32> = self.settings.ui.custom_docks.iter().map(|d| d.id).collect();
            for id in old.iter().filter(|id| !new.iter().any(|d| d.id == **id)) {
                self.layout.close(crate::layout::Dock::Custom(*id));
            }
            for d in new.iter().filter(|d| !old.contains(&d.id)) {
                self.layout.open(crate::layout::Dock::Custom(d.id));
            }
            self.settings.ui.custom_docks = new;
            let _ = self
                .library
                .save_profile(&self.active.profile, &self.settings);
        } else if cancel || !open {
            self.dock_editor = None;
        }
    }

    fn canvas_dock(&mut self, ui: &mut egui::Ui, d: crate::layout::Dock) {
        match d {
            crate::layout::Dock::Vertical => {
                let full = ui.available_rect_before_wrap().shrink(1.0);
                let Some((vw, vh)) = self.vertical_size() else {
                    ui.vertical_centered(|ui| {
                        ui.add_space(full.height() / 2.0 - 30.0);
                        ui.label(RichText::new("Vertical canvas is off").strong());
                        ui.label(RichText::new("A 9:16 canvas for TikTok, Shorts and Reels, alongside the main one.").small().color(theme::muted()));
                        ui.add_space(8.0);
                        if ui.button("Turn on 1080×1920").clicked() {
                            let mut s = self.settings.clone();
                            s.video.vertical = Some((1080, 1920));
                            match self.engine.apply_settings(s.clone()) {
                                Ok(()) => {
                                    self.settings = s;
                                    let _ = self.library.save_profile(&self.active.profile, &self.settings);
                                }
                                Err(e) => self.toast(e.to_string(), true),
                            }
                        }
                    });
                    return;
                };
                let scale = (full.width() / vw).min(full.height() / vh).max(0.01);
                let rect = Rect::from_center_size(full.center(), Vec2::new(vw * scale, vh * scale));
                ui.allocate_rect(full, egui::Sense::hover());
                self.canvas_pane(ui, rect, true);
            }
            _ => self.central(ui),
        }
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        let full = ui.available_rect_before_wrap().shrink(1.0);
        if !self.studio_mode {
            // The Preview dock is the canvas being edited: the Sources switch moves it between the
            // landscape and vertical canvases, and drags target the one on screen.
            self.canvas_pane(ui, full, self.editing_vertical());
            if self.edit_scene().items.is_empty() && self.settings.ui.preview_enabled {
                let p = ui.painter_at(full);
                p.text(
                    full.center() - Vec2::new(0.0, 12.0),
                    Align2::CENTER_CENTER,
                    "This scene is empty",
                    egui::FontId::proportional(22.0),
                    theme::text(),
                );
                p.text(
                    full.center() + Vec2::new(0.0, 18.0),
                    Align2::CENTER_CENTER,
                    "Add your screen, a game or a camera from the Sources panel",
                    egui::FontId::proportional(14.0),
                    theme::muted(),
                );
            }
            return;
        }
        // Studio mode: editable Preview | transition controls | live Program.
        let mid_w = 150.0;
        let half = (full.width() - mid_w) / 2.0;
        let left = Rect::from_min_size(
            full.min + Vec2::new(0.0, 22.0),
            Vec2::new(half, full.height() - 22.0),
        );
        let mid = Rect::from_min_size(
            full.min + Vec2::new(half, 0.0),
            Vec2::new(mid_w, full.height()),
        );
        let right = Rect::from_min_size(
            full.min + Vec2::new(half + mid_w, 22.0),
            Vec2::new(half, full.height() - 22.0),
        );
        let p = ui.painter();
        p.text(
            left.center_top() - Vec2::new(0.0, 12.0),
            Align2::CENTER_CENTER,
            "PREVIEW",
            egui::FontId::proportional(12.0),
            theme::muted(),
        );
        p.text(
            right.center_top() - Vec2::new(0.0, 12.0),
            Align2::CENTER_CENTER,
            "PROGRAM",
            egui::FontId::proportional(12.0),
            theme::live(),
        );
        self.preview(ui, left);
        self.program_view(ui, right);
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(mid.shrink2(Vec2::new(10.0, 0.0))),
            |ui| {
                ui.add_space(full.height() / 2.0 - 70.0);
                let t = &mut self.scenes.transition;
                if ui
                    .add_sized(
                        [ui.available_width(), 34.0],
                        egui::Button::new(RichText::new("Transition ▶").strong())
                            .fill(theme::accent().linear_multiply(0.5)),
                    )
                    .on_hover_text(
                        "Sends the preview scene to the live output using the chosen transition.",
                    )
                    .clicked()
                {
                    self.scenes.current = self.studio_scene.min(self.scenes.scenes.len() - 1);
                }
                ui.add_space(6.0);
                transition_editor(ui, "tkind", t);
            },
        );
    }

    fn program_view(&mut self, ui: &mut egui::Ui, avail: Rect) {
        let (cw, ch) = self.canvas_size();
        let scale = (avail.width() / cw).min(avail.height() / ch).max(0.01);
        let rect = Rect::from_center_size(avail.center(), Vec2::new(cw * scale, ch * scale));
        let rounding = (theme::radius() - 4.0).max(2.0);
        let painter = ui.painter_at(rect.expand(4.0));
        painter.rect_filled(rect, rounding, Color32::BLACK);
        self.note_preview_drawn(ui, rect, false);
        if !self.settings.ui.preview_enabled {
            self.preview_disabled_overlay(ui, rect);
        } else if let Some(id) = self.program_texture() {
            paint_canvas_image(&painter, rect, rounding, id);
        }
        // A light ring inside the picture, not a purple frame around it.
        painter.rect_stroke(
            rect.shrink(0.5),
            rounding,
            Stroke::new(1.0, theme::line_soft()),
            StrokeKind::Inside,
        );
        let st = self.engine.status();
        canvas_badge(
            &painter,
            rect,
            BadgeCorner::TopLeft,
            "PROGRAM",
            Some(if st.streaming.active {
                theme::live()
            } else {
                theme::ok()
            }),
        );
        if rect.width() > 220.0 {
            canvas_badge(
                &painter,
                rect,
                BadgeCorner::BottomRight,
                &format!("{:.1} fps", st.fps),
                None,
            );
        }
    }

    /// Remembers how many pixels wide a preview was drawn this frame, so the
    /// engine renders it at exactly that size (and only while it's shown).
    fn note_preview_drawn(&mut self, ui: &egui::Ui, rect: Rect, vert: bool) {
        let px = (rect.width() * ui.ctx().pixels_per_point()).round() as u32;
        let slot = if vert {
            &mut self.preview_px.1
        } else {
            &mut self.preview_px.0
        };
        *slot = (*slot).max(px.max(1));
        // It just became visible (or its pane was re-opened): apply that next frame rather than
        // waiting for the slow UI tick, since no preview frames are coming to wake us.
        let missing = self
            .preview_sent
            .is_some_and(|c| !c.enabled || if vert { !c.vertical } else { !c.main });
        if missing && self.settings.ui.preview_enabled {
            ui.ctx().request_repaint();
        }
    }

    fn preview_disabled_overlay(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        painter.text(
            rect.center() - Vec2::new(0.0, 14.0),
            Align2::CENTER_CENTER,
            "Preview disabled",
            egui::FontId::proportional(16.0),
            theme::muted(),
        );
        let b =
            Rect::from_center_size(rect.center() + Vec2::new(0.0, 16.0), Vec2::new(130.0, 26.0));
        if ui.put(b, egui::Button::new("Enable preview")).clicked() {
            self.settings.ui.preview_enabled = true;
        }
    }

    /// The window is not on screen: minimised, or fully occluded by another window.
    ///
    /// Frames drawn in either state are pixels nobody can see, and every timer the shell keeps
    /// running costs a present out of the game's GPU time. `occluded` comes from `ViewportInfo`; the
    /// vendored `egui-winit` does not fill it in yet (see `docs/POLISH-LEDGER.md` §3), so today this
    /// is the minimised test plus the reading that will start arriving with that patch.
    fn window_hidden(ctx: &egui::Context) -> bool {
        ctx.input(|i| {
            let v = i.viewport();
            v.minimized == Some(true) || v.occluded == Some(true)
        })
    }

    /// Tells the engine what preview the UI will actually show: none while
    /// disabled, minimised or with no preview dock on screen; otherwise at
    /// the size it was drawn last frame and at the chosen rate.
    fn sync_preview_config(&mut self, ctx: &egui::Context) {
        let hidden = Self::window_hidden(ctx);
        let inactive = ctx.input(|i| i.viewport().focused == Some(false));
        let (main_px, vert_px) = std::mem::take(&mut self.preview_px);
        let (cw, _) = self.canvas_size();
        let vw = self.vertical_size().map(|(w, _)| w).unwrap_or(1080.0);
        // Rounded up to 64 px so resizing a dock doesn't change it every frame.
        let fit =
            |px: u32, max: f32| -> u32 { (px.div_ceil(64) * 64).clamp(160, (max as u32).max(160)) };
        let cfg = ferrous_engine::PreviewConfig {
            enabled: self.settings.ui.preview_enabled
                && (!hidden || self.projector_open)
                && (main_px > 0 || vert_px > 0 || self.projector_open),
            // Nothing on screen shows the main canvas (its Preview dock closed, vertical-only): don't
            // draw its preview at all.
            main: main_px > 0 || self.projector_open,
            vertical: vert_px > 0,
            // Behind a game the preview is rarely looked at: 30 fps at most (a lower cap of the user's stays).
            // An uncapped preview still can't show more frames than the window redraws, so use the UI
            // rate as the ceiling: composing at the canvas rate for a 30 fps window doubles idle GPU.
            max_fps: match (
                inactive && self.settings.ui.preview_slow_when_inactive,
                self.settings.ui.preview_max_fps,
            ) {
                (true, 0) => 30,
                (true, n) => n.min(30),
                (false, 0) => self.settings.ui.max_fps,
                (false, n) => n,
            },
            width: if main_px > 0 {
                fit(main_px, cw)
            } else {
                self.preview_sent.map_or(1280, |c| c.width)
            },
            vertical_width: if vert_px > 0 {
                fit(
                    vert_px >> self.settings.ui.vertical_preview_detail.min(2),
                    vw,
                )
            } else {
                self.preview_sent.map_or(720, |c| c.vertical_width)
            },
        };
        if self.preview_sent != Some(cfg) {
            self.engine.set_preview_config(cfg);
            self.preview_sent = Some(cfg);
        }
    }

    /// Which canvas the Sources list's eye and transform commands edit, and which canvas the
    /// Preview dock shows. Never vertical without a vertical canvas to edit.
    fn editing_vertical(&self) -> bool {
        self.edit_vertical && self.vertical_size().is_some()
    }

    fn vertical_size(&self) -> Option<(f32, f32)> {
        self.engine
            .settings()
            .video
            .vertical
            .map(|(w, h)| ((w & !1) as f32, (h & !1) as f32))
    }

    /// An item's transform and visibility on the main or vertical canvas.
    fn layout_of(
        &self,
        vert: bool,
        item: &ferrous_core::SceneItem,
        size: (u32, u32),
    ) -> (Transform, bool) {
        match (vert, self.vertical_size()) {
            (true, Some((w, h))) => {
                let _ = size;
                let (mw, mh) = self.canvas_size();
                self.edit_scene().vertical_layout(
                    item,
                    (w as u32, h as u32),
                    (mw as u32, mh as u32),
                )
            }
            _ => (item.transform, item.visible),
        }
    }

    fn set_layout(
        &mut self,
        vert: bool,
        id: u64,
        size: (u32, u32),
        f: impl FnOnce(&mut Transform),
    ) {
        if vert {
            if let Some((w, h)) = self.vertical_size() {
                let _ = size;
                let (mw, mh) = self.canvas_size();
                if let Some(p) = self.edit_scene_mut().vertical_placement_mut(
                    id,
                    (w as u32, h as u32),
                    (mw as u32, mh as u32),
                ) {
                    f(&mut p.transform);
                }
            }
        } else if let Some(item) = self.item_mut(id) {
            f(&mut item.transform);
        }
    }

    fn preview(&mut self, ui: &mut egui::Ui, avail: Rect) {
        self.canvas_pane(ui, avail, false)
    }

    fn canvas_pane(&mut self, ui: &mut egui::Ui, avail: Rect, vert: bool) {
        let (cw, ch) = if vert {
            self.vertical_size().unwrap_or((1080.0, 1920.0))
        } else {
            self.canvas_size()
        };
        let scale = (avail.width() / cw).min(avail.height() / ch).max(0.01);
        let size = Vec2::new(cw * scale, ch * scale);
        let rect = Rect::from_center_size(avail.center(), size);
        let rounding = (theme::radius() - 4.0).max(2.0);
        // Interact over the whole pane so handles that stick out past the
        // canvas (the rotation knob of an item at the top edge) still work.
        ui.allocate_rect(rect, Sense::hover());
        let resp = ui.interact(
            avail.intersect(ui.clip_rect()),
            ui.id().with(("canvas", vert)),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(avail);

        painter.rect_filled(rect, rounding, Color32::BLACK);
        self.note_preview_drawn(ui, rect, vert);
        let tex = if vert {
            self.window_vertical
                .map(|(_, id)| id)
                .or_else(|| self.vertical_tex.as_ref().map(|t| t.id()))
        } else if self.studio_mode {
            self.studio_tex.as_ref().map(|t| t.id())
        } else {
            self.program_texture()
        };
        if !self.settings.ui.preview_enabled {
            self.preview_disabled_overlay(ui, rect);
        } else if let Some(tex) = tex {
            paint_canvas_image(&painter, rect, rounding, tex);
        } else {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Starting…",
                egui::FontId::proportional(16.0),
                theme::muted(),
            );
        }
        painter.rect_stroke(
            rect.shrink(0.5),
            rounding,
            Stroke::new(1.0, theme::line_soft()),
            StrokeKind::Inside,
        );
        let program = !vert && !self.studio_mode;
        canvas_badge(
            &painter,
            rect,
            BadgeCorner::TopLeft,
            if vert {
                "VERTICAL"
            } else if program {
                "PROGRAM"
            } else {
                "PREVIEW"
            },
            if program {
                Some(if self.engine.is_streaming() {
                    theme::live()
                } else {
                    theme::ok()
                })
            } else {
                None
            },
        );
        if rect.width() > 220.0 {
            canvas_badge(
                &painter,
                rect,
                BadgeCorner::BottomRight,
                &format!("{:.1} fps", self.engine.status().fps),
                None,
            );
        }

        let to_screen = |x: f32, y: f32| Pos2::new(rect.left() + x * scale, rect.top() + y * scale);
        let to_canvas =
            |p: Pos2| Pos2::new((p.x - rect.left()) / scale, (p.y - rect.top()) / scale);

        // Visible items, topmost first, for hit testing.
        let items: Vec<(u64, bool, (u32, u32), Transform)> = self
            .edit_scene()
            .items
            .iter()
            .rev()
            .filter_map(|i| {
                let ((w, h), _) = self.engine.source_info(i.id)?;
                if w == 0 {
                    return None;
                }
                // A nested scene that holds only audio (OBS imports often have one) is canvas-sized but shows
                // nothing: clicks must reach the sources under it, not select it.
                if let ferrous_core::SourceConfig::Scene { name } = &i.source {
                    if self.scene_shows_nothing(name, 0) {
                        return None;
                    }
                }
                let (t, visible) = self.layout_of(vert, i, (w, h));
                if !visible {
                    return None;
                }
                Some((i.id, i.locked, (w, h), t))
            })
            .collect();
        let hit = |cp: Pos2| {
            items
                .iter()
                .find(|i| i.3.contains(i.2 .0, i.2 .1, cp.x, cp.y))
        };

        // Right-click: select what's under the pointer and show its menu
        // (as in OBS), followed by the preview options.
        if resp.secondary_clicked() {
            self.selected = resp
                .interact_pointer_pos()
                .and_then(|p| hit(to_canvas(p)))
                .map(|i| i.0);
        }
        // On the vertical canvas "Hide" means hidden there only.
        let target = self.selected.and_then(|id| {
            let it = self.edit_scene().items.iter().find(|i| i.id == id)?;
            let visible = if vert {
                self.layout_of(true, it, (0, 0)).1
            } else {
                it.visible
            };
            Some((id, self.menu_state(it, visible)))
        });
        let mut menu_action = None;
        resp.context_menu(|ui| {
            if let Some((_, state)) = target {
                menu_action = source_menu(ui, state);
                ui.separator();
            }
            crate::docks::preview_menu(ui, &mut self.settings.ui);
        });
        if let (Some(a), Some((id, _))) = (menu_action, target) {
            self.source_action(id, a, vert);
        }

        let alt = ui.input(|i| i.modifiers.alt);
        let shift = ui.input(|i| i.modifiers.shift);
        // Alt is the crop modifier for the grips, as it always has been; on a
        // move it means "no snapping" instead.
        let mode = if alt {
            crate::canvas_handles::HandleMode::Crop
        } else {
            crate::canvas_handles::HandleMode::Resize
        };
        let selected_item = self
            .selected
            .and_then(|id| items.iter().find(|i| i.0 == id))
            .copied();

        if resp.drag_started() {
            // Hit-test where the button went down, not where the pointer is
            // once egui has decided it's a drag (a few pixels later), so a
            // quick grab of a small handle still gets the handle.
            if let Some(p) = ui
                .input(|i| i.pointer.press_origin())
                .or(resp.interact_pointer_pos())
            {
                let cp = to_canvas(p);
                // Grips stick out past the box. When the press is on a
                // different source that lies outside the selected one, it
                // belongs to that source, not to a handle.
                let grip = selected_item
                    .filter(|(id, _, src, t)| {
                        t.contains(src.0, src.1, cp.x, cp.y) || hit(cp).is_none_or(|o| o.0 == *id)
                    })
                    .filter(|(_, locked, _, _)| !locked)
                    .and_then(|(_, _, src, t)| {
                        crate::canvas_handles::handle_at(
                            crate::canvas_handles::box_rect(&t, src),
                            t.rotation,
                            scale,
                            mode,
                            cp,
                        )
                    });
                let body = hit(cp);
                match press_start(grip, body.map(|it| it.0)) {
                    PressStart::Handle(handle) => {
                        if let Some((id, _, src, t)) = selected_item {
                            self.drag = Some(Drag {
                                id,
                                src_size: src,
                                vert,
                                kind: DragKind::Handles(crate::canvas_handles::HandleDrag::new(
                                    handle,
                                    mode,
                                    cp,
                                    t,
                                    src,
                                    canvas_kind(vert),
                                )),
                            });
                        }
                    }
                    PressStart::Move(id) => {
                        // A press on a body selects that item, as before; a
                        // locked one is selected but not dragged.
                        self.selected = Some(id);
                        if let Some(it) = body.filter(|it| it.0 == id && !it.1) {
                            self.drag = Some(Drag {
                                id,
                                src_size: it.2,
                                vert,
                                kind: DragKind::Move(crate::canvas_drag::DragState::new(
                                    cp,
                                    it.3,
                                    it.2,
                                    canvas_kind(vert),
                                )),
                            });
                        }
                    }
                    PressStart::Nothing => {}
                }
            }
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let cp = to_canvas(p);
                let on_handle = selected_item
                    .filter(|(id, _, src, t)| {
                        t.contains(src.0, src.1, cp.x, cp.y) || hit(cp).is_none_or(|o| o.0 == *id)
                    })
                    .filter(|(_, locked, _, _)| !locked)
                    .is_some_and(|(_, _, src, t)| {
                        crate::canvas_handles::handle_at(
                            crate::canvas_handles::box_rect(&t, src),
                            t.rotation,
                            scale,
                            mode,
                            cp,
                        )
                        .is_some()
                    });
                if !on_handle {
                    self.selected = hit(cp).map(|i| i.0);
                }
            }
        }

        // Snap lines for a move: the canvas plus every other visible item.
        let snap_set = self.drag.as_ref().and_then(|d| {
            if d.vert != vert || !matches!(&d.kind, DragKind::Move(_)) {
                return None;
            }
            let mut set = crate::canvas_drag::SnapSet::new(Vec2::new(cw, ch), 0.0);
            for (id, _, (w, h), t) in &items {
                if *id == d.id {
                    continue;
                }
                let name = self
                    .edit_scene()
                    .items
                    .iter()
                    .find(|i| i.id == *id)
                    .map_or("", |i| i.name.as_str());
                let (x0, y0, x1, y1) = t.bounds(*w, *h);
                set.add_item(
                    name,
                    Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1)),
                );
            }
            Some(set)
        });

        if let Some(p) = resp.interact_pointer_pos() {
            if let Some(drag) = self.drag.as_mut().filter(|d| d.vert == vert) {
                let cp = to_canvas(p);
                match &mut drag.kind {
                    DragKind::Move(state) => {
                        let targets: &[crate::canvas_drag::SnapTarget] =
                            snap_set.as_ref().map_or(&[], |set| set.targets());
                        state.alt_disables_snap = alt;
                        state.update(cp, targets, crate::canvas_drag::canvas_threshold(scale));
                    }
                    DragKind::Handles(state) => {
                        state.shift_held = shift;
                        state.update(cp);
                    }
                }
            }
        }
        if resp.drag_stopped() && self.drag.as_ref().is_some_and(|d| d.vert == vert) {
            if let Some(mut drag) = self.drag.take() {
                let (id, src, vert) = (drag.id, drag.src_size, drag.vert);
                let committed = match &mut drag.kind {
                    DragKind::Move(state) => {
                        let original = state.original();
                        state.commit().map(|delta| {
                            let mut t = original;
                            delta.apply(&mut t);
                            t
                        })
                    }
                    DragKind::Handles(state) => state.commit(),
                };
                write_commit(committed, |t| {
                    self.set_layout(vert, id, src, |tf| *tf = t);
                });
            }
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            // Nothing has been written during the gesture, so dropping the
            // draft restores the press-time transform.
            if let Some(mut drag) = self.drag.take() {
                match &mut drag.kind {
                    DragKind::Move(state) => state.cancel(),
                    DragKind::Handles(state) => state.cancel(),
                }
            }
        }

        // Selection outline, grips and the live gesture's feedback. The scene
        // is not written until release, so the draft transform is what moves
        // here: the picture stays and the box follows the pointer.
        if let Some((id, locked, src, scene_t)) = self.selected.and_then(|id| {
            self.edit_scene()
                .items
                .iter()
                .find(|i| i.id == id)
                .and_then(|i| {
                    let ((w, h), _) = self.engine.source_info(id)?;
                    let (t, _) = self.layout_of(vert, i, (w, h));
                    Some((id, i.locked, (w, h), t))
                })
        }) {
            if !locked {
                let dragging = self.drag.as_ref().filter(|d| d.vert == vert && d.id == id);
                let t = dragging.map_or(scene_t, Drag::current_transform);
                let paint_mode = dragging.and_then(Drag::handle_mode).unwrap_or(mode);
                let color = if paint_mode == crate::canvas_handles::HandleMode::Crop {
                    theme::warn()
                } else {
                    theme::accent()
                };
                let box_rect = crate::canvas_handles::box_rect(&t, src);
                let hits = match (paint_mode, t.is_rotated()) {
                    (crate::canvas_handles::HandleMode::Resize, false) => {
                        crate::canvas_handles::handles(box_rect, scale)
                    }
                    (crate::canvas_handles::HandleMode::Resize, true) => {
                        crate::canvas_handles::handles_rotated(box_rect, t.rotation, scale)
                    }
                    (crate::canvas_handles::HandleMode::Crop, _) => {
                        crate::canvas_handles::handles_for(box_rect, t.rotation, scale, paint_mode)
                    }
                };

                let k = t.corners(src.0, src.1).map(|(x, y)| to_screen(x, y));
                painter.add(egui::Shape::closed_line(
                    k.to_vec(),
                    Stroke::new(1.5, color),
                ));

                for hit in hits.iter().filter(|h| h.enabled && !h.kind.is_rotate()) {
                    let c = to_screen(hit.center.x, hit.center.y);
                    let r = Rect::from_center_size(c, Vec2::splat(hit.half * 2.0 * scale));
                    painter.rect_filled(r, CornerRadius::same(2), color);
                    painter.rect_stroke(
                        r,
                        CornerRadius::same(2),
                        Stroke::new(1.0, theme::bg()),
                        StrokeKind::Outside,
                    );
                }

                let knob = hits
                    .iter()
                    .find(|h| h.kind.is_rotate() && h.enabled)
                    .map(|h| to_screen(h.center.x, h.center.y));
                if let Some(knob) = knob {
                    let top_hit = &hits[crate::canvas_handles::HandleKind::N.index()];
                    let top = to_screen(top_hit.center.x, top_hit.center.y);
                    let rotating = dragging
                        .and_then(Drag::handle)
                        .is_some_and(|h| h.is_rotate());
                    let hot = rotating
                        || resp
                            .hover_pos()
                            .is_some_and(|p| (p - knob).length() <= 10.0);
                    painter.line_segment([top, knob], Stroke::new(1.0, color));
                    painter.circle_filled(knob, if hot { 6.5 } else { 5.0 }, color);
                    painter.circle_stroke(
                        knob,
                        if hot { 6.5 } else { 5.0 },
                        Stroke::new(1.0, theme::bg()),
                    );
                    let angle = dragging
                        .and_then(|d| match &d.kind {
                            DragKind::Handles(state) if state.handle().is_rotate() => state.label(),
                            _ => None,
                        })
                        .map(str::to_string)
                        .or_else(|| t.is_rotated().then(|| format!("{:.1}°", t.rotation)));
                    if let Some(text) = angle {
                        painter.text(
                            knob + Vec2::new(10.0, -10.0),
                            Align2::LEFT_BOTTOM,
                            text,
                            egui::FontId::proportional(11.0),
                            color,
                        );
                    }
                }

                if let Some(drag) = dragging {
                    for g in match &drag.kind {
                        DragKind::Move(state) => state.guides(),
                        DragKind::Handles(state) => state.guides(),
                    } {
                        let [a, b] = g.screen_line(rect, scale);
                        painter.line_segment([a, b], Stroke::new(1.0, theme::accent()));
                    }
                    if let Some(text) = match &drag.kind {
                        DragKind::Handles(state) if !state.handle().is_rotate() => state.label(),
                        _ => None,
                    } {
                        painter.text(
                            to_screen(t.x, t.y) + Vec2::new(0.0, -6.0),
                            Align2::LEFT_BOTTOM,
                            text,
                            egui::FontId::proportional(11.0),
                            theme::accent(),
                        );
                    }
                    if let Some(handle) = drag.handle() {
                        ui.ctx().set_cursor_icon(crate::canvas_handles::cursor(
                            handle, paint_mode, t.rotation,
                        ));
                    }
                } else if let Some(cp) = resp.hover_pos().map(to_canvas) {
                    if let Some(handle) = crate::canvas_handles::handle_at(
                        box_rect, t.rotation, scale, paint_mode, cp,
                    ) {
                        ui.ctx().set_cursor_icon(crate::canvas_handles::cursor(
                            handle, paint_mode, t.rotation,
                        ));
                    }
                }
            }
        }
    }

    /// Per-channel window: filters (and, for devices, persisted settings).
    #[allow(deprecated)]
    fn audio_props_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.audio_props.clone() else {
            return;
        };
        let Some(ch) = self.engine.mixer().channel(&id) else {
            self.audio_props = None;
            return;
        };
        let mut open = true;
        let mut settings_changed = false;
        let title = format!("Audio: {}", ch.name.lock());
        egui::Window::new(title)
            .id(egui::Id::new(("audio_props", &id)))
            .open(&mut open)
            .default_width(380.0)
            .show(ctx, |ui| {
                // Tracks and monitoring live on the channel; persist them where the channel's settings live.
                let item_id: Option<u64> = id.strip_prefix("source-").and_then(|n| n.parse().ok());
                let extra = self
                    .settings
                    .audio
                    .extra_inputs
                    .iter()
                    .find(|e| e.id == id)
                    .cloned();
                let (mut tracks, mut monitor) = match (id.as_str(), &extra) {
                    ("desktop", _) => (
                        self.settings.audio.desktop_tracks,
                        self.settings.audio.desktop_monitor,
                    ),
                    ("mic", _) => (
                        self.settings.audio.mic_tracks,
                        self.settings.audio.mic_monitor,
                    ),
                    (_, Some(e)) => (e.tracks, e.monitor),
                    _ => item_id
                        .and_then(|i| self.item_mut(i))
                        .map(|it| (it.audio_tracks, it.audio_monitor))
                        .unwrap_or((1, 0)),
                };
                let mut delay = match (id.as_str(), &extra) {
                    ("desktop", _) => self.settings.audio.desktop_delay_ms,
                    ("mic", _) => self.settings.audio.mic_delay_ms,
                    (_, Some(e)) => e.delay_ms,
                    _ => item_id
                        .and_then(|i| self.item_mut(i))
                        .map(|it| it.audio_sync_ms)
                        .unwrap_or(0),
                };
                let d0 = delay;
                let (t0, m0) = (tracks, monitor);
                widgets::section_title(ui, "Tracks");
                ui.horizontal(|ui| {
                    for t in 0..6 {
                        let mut on = tracks & (1 << t) != 0;
                        if ui.checkbox(&mut on, format!("{}", t + 1)).changed() {
                            tracks ^= 1 << t;
                        }
                    }
                });
                widgets::section_title(ui, "Sync offset");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut delay)
                            .range(0..=ferrous_audio::MAX_DELAY_MS)
                            .speed(5)
                            .suffix(" ms"),
                    );
                    ui.label(
                        RichText::new("Holds this audio back to line it up with the picture.")
                            .small()
                            .color(theme::muted()),
                    );
                });
                widgets::section_title(ui, "Monitoring");
                egui::ComboBox::from_id_salt("mon")
                    .selected_text(
                        ["Off", "Monitor only (mute output)", "Monitor and output"]
                            [monitor.min(2) as usize],
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut monitor, 0, "Off");
                        ui.selectable_value(&mut monitor, 1, "Monitor only (mute output)");
                        ui.selectable_value(&mut monitor, 2, "Monitor and output");
                    });
                if monitor != 0 && id == "desktop" {
                    ui.colored_label(
                        theme::warn(),
                        "Monitoring desktop audio on the same device will echo.",
                    );
                }
                if (tracks, monitor) != (t0, m0) {
                    match id.as_str() {
                        "desktop" => {
                            self.settings.audio.desktop_tracks = tracks;
                            self.settings.audio.desktop_monitor = monitor;
                            settings_changed = true;
                        }
                        "mic" => {
                            self.settings.audio.mic_tracks = tracks;
                            self.settings.audio.mic_monitor = monitor;
                            settings_changed = true;
                        }
                        _ if extra.is_some() => {
                            if let Some(e) = self
                                .settings
                                .audio
                                .extra_inputs
                                .iter_mut()
                                .find(|e| e.id == id)
                            {
                                e.tracks = tracks;
                                e.monitor = monitor;
                            }
                            settings_changed = true;
                        }
                        _ => {
                            if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                                it.audio_tracks = tracks;
                                it.audio_monitor = monitor;
                            }
                        }
                    }
                }
                if delay != d0 {
                    match id.as_str() {
                        "desktop" => {
                            self.settings.audio.desktop_delay_ms = delay;
                            settings_changed = true;
                        }
                        "mic" => {
                            self.settings.audio.mic_delay_ms = delay;
                            settings_changed = true;
                        }
                        _ if extra.is_some() => {
                            if let Some(e) = self
                                .settings
                                .audio
                                .extra_inputs
                                .iter_mut()
                                .find(|e| e.id == id)
                            {
                                e.delay_ms = delay;
                            }
                            settings_changed = true;
                        }
                        _ => {
                            if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                                it.audio_sync_ms = delay;
                            }
                        }
                    }
                }
                ui.separator();
                widgets::section_title(ui, "Filters");
                match id.as_str() {
                    "desktop" | "mic" => {
                        let list = if id == "desktop" {
                            &mut self.settings.audio.desktop_filters
                        } else {
                            &mut self.settings.audio.mic_filters
                        };
                        let before = list.clone();
                        crate::filters_ui::audio_filters(ui, &id, list, Some(&ch.filters));
                        settings_changed |= *list != before;
                    }
                    other if extra.is_some() => {
                        if let Some(e) = self
                            .settings
                            .audio
                            .extra_inputs
                            .iter_mut()
                            .find(|e| e.id == other)
                        {
                            let before = e.filters.clone();
                            crate::filters_ui::audio_filters(
                                ui,
                                other,
                                &mut e.filters,
                                Some(&ch.filters),
                            );
                            settings_changed |= e.filters != before;
                        }
                    }
                    other => {
                        let item_id: Option<u64> =
                            other.strip_prefix("source-").and_then(|n| n.parse().ok());
                        if let Some(item) = item_id.and_then(|i| self.item_mut(i)) {
                            crate::filters_ui::audio_filters(
                                ui,
                                other,
                                &mut item.audio_filters,
                                Some(&ch.filters),
                            );
                        }
                    }
                }
            });
        if settings_changed {
            if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                self.toast(e.to_string(), true);
            }
            let _ = self
                .library
                .save_profile(&self.active.profile, &self.settings);
        }
        if !open {
            self.audio_props = None;
        }
    }

    #[allow(deprecated)]
    fn toasts_overlay(&mut self, ctx: &egui::Context) {
        if self.toasts.is_empty() {
            return;
        }
        let mut clicked: Option<ToastAction> = None;
        let mut dismiss: Option<usize> = None;
        // Above the status bar, one section gap in from the edge.
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(
                Align2::RIGHT_BOTTOM,
                [
                    -theme::SPACE_L,
                    -(theme::status_bar_height() + theme::SPACE_S),
                ],
            )
            .show(ctx, |ui| {
                for (n, t) in self.toasts.iter().enumerate() {
                    // The success/error colour is the selected-row rail, not a border:
                    // the surface's separator is the one shadow (UI-POLISH §5).
                    let rail = if t.error { theme::live() } else { theme::ok() };
                    let shown = egui::Frame::new()
                        .fill(theme::surface())
                        .shadow(theme::shadow())
                        .corner_radius(CornerRadius::same(theme::radius_panel() as u8))
                        .inner_margin(egui::Margin::same(theme::SPACE_M as i8))
                        .show(ui, |ui| {
                            ui.set_max_width(theme::toast_width());
                            ui.label(&t.text);
                            if let Some(d) = &t.detail {
                                ui.label(
                                    RichText::new(d)
                                        .font(theme::font_ui(theme::TYPE_MICRO))
                                        .color(theme::muted()),
                                );
                            }
                            if let Some(a) = &t.action {
                                let label = match a {
                                    ToastAction::Undo => "↶ Undo".to_string(),
                                    ToastAction::Fix(f) => f.label().to_string(),
                                    ToastAction::Open { label, .. } => label.clone(),
                                };
                                ui.horizontal(|ui| {
                                    if ui.button(label).clicked() {
                                        clicked = Some(a.clone());
                                        dismiss = Some(n);
                                    }
                                });
                            }
                        });
                    theme::selection_rail(
                        ui.painter(),
                        shown.response.rect,
                        theme::radius_panel(),
                        rail,
                    );
                    ui.add_space(theme::row_gap());
                }
            });
        if let Some(n) = dismiss {
            self.toasts.remove(n);
        }
        match clicked {
            Some(ToastAction::Undo) => self.undo_edit(),
            Some(ToastAction::Fix(f)) => self.apply_fix(f),
            Some(ToastAction::Open { url, .. }) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            None => {}
        }
    }
}

/// The beginner-friendly layer: Simple mode, starting points, the
/// pre-flight check, the command palette and the tour.
impl FerrousApp {
    fn set_simple_mode(&mut self, simple: bool) {
        self.layout.set_simple(&mut self.settings.ui, simple);
        if simple {
            self.studio_mode = false;
        }
        self.toast(
            if simple {
                "Simple mode: just the essentials."
            } else {
                "Advanced mode: every panel and menu."
            },
            false,
        );
    }

    /// Start (or stop) recording / streaming from a button: when starting,
    /// look for the usual problems first.
    fn request_start(&mut self, kind: crate::preflight::Kind) {
        use crate::preflight::Kind;
        let (active, action) = match kind {
            Kind::Record => (self.engine.is_recording(), HotkeyAction::ToggleRecording),
            Kind::Stream => (self.engine.is_streaming(), HotkeyAction::ToggleStreaming),
        };
        if self.is_starting(if kind == Kind::Record {
            StartKind::Record
        } else {
            StartKind::Stream
        }) {
            return; // already on its way
        }
        // Eric is the settings-level Go Live gate. Tips are never a reason to stop a start;
        // blockers and warnings are what he is for. "Go live anyway" calls `perform` directly,
        // so the gate cannot re-arm itself.
        if kind == Kind::Stream && !active {
            let advice = crate::helper::pre_stream_advice(&self.settings, &self.eric_status());
            if advice
                .iter()
                .any(|a| a.severity != crate::helper::Severity::Tip)
            {
                self.eric_advice = Some(advice);
                self.eric_on_demand = false;
                self.eric_sleepy = false;
                self.eric_gate = true;
                return;
            }
        }
        if active || !self.settings.ui.preflight {
            self.perform(action);
            return;
        }
        let checks = self.run_preflight(kind);
        if checks.is_empty() {
            self.perform(action);
        } else {
            self.preflight = Some((kind, checks));
        }
    }

    fn run_preflight(&self, kind: crate::preflight::Kind) -> Vec<crate::preflight::Check> {
        use crate::preflight::{self, ItemInfo};
        let items = self
            .edit_scene()
            .items
            .iter()
            .map(|i| ItemInfo {
                id: i.id,
                name: i.name.clone(),
                visible: i.visible,
                error: self.engine.source_info(i.id).and_then(|(_, e)| e),
                display: match &i.source {
                    SourceConfig::DisplayCapture { monitor_index, .. }
                    | SourceConfig::DxgiDisplayCapture { monitor_index, .. } => {
                        Some(*monitor_index)
                    }
                    _ => None,
                },
                video: !matches!(i.source, SourceConfig::ApplicationAudio { .. }),
            })
            .collect();
        let channels = self.engine.mixer().channels();
        let muted = |id: &str| {
            channels
                .iter()
                .find(|c| c.id == id && c.active())
                .map(|c| c.muted())
        };
        let (working, found) = match &*self.probe.lock() {
            ProbeState::Done(p) => (
                Some(p.working.iter().map(|e| e.name.to_string()).collect()),
                true,
            ),
            ProbeState::Failed(_) => (None, false),
            ProbeState::Running => (None, true),
        };
        let folder = &self.settings.record.folder;
        preflight::run(&preflight::Inputs {
            kind,
            settings: &self.settings,
            working_encoders: working,
            ffmpeg_found: found,
            items,
            monitors: self.monitors.len(),
            mic_muted: muted("mic"),
            desktop_muted: muted("desktop"),
            free_bytes: preflight::free_bytes(folder),
            folder_ok: kind != preflight::Kind::Record || preflight::folder_writable(folder),
        })
    }

    fn apply_fix(&mut self, fix: crate::preflight::Fix) {
        use crate::preflight::Fix;
        match fix {
            Fix::Settings(tab) => self.settings_win.open_at(&self.settings, &self.scenes, tab),
            Fix::Source(id) => self.source_action(id, SourceAction::Properties, false),
            Fix::Unmute(id) => {
                if let Some(c) = self
                    .engine
                    .mixer()
                    .channels()
                    .into_iter()
                    .find(|c| c.id == id)
                {
                    c.set_muted(false);
                }
            }
            Fix::AddSource => self.open_add_source(),
        }
    }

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

    /// Draws Eric's card and applies its reply.
    fn eric_overlay(&mut self, ctx: &egui::Context) {
        let Some(advice) = self.eric_advice.clone() else {
            return;
        };
        if !self.eric_on_demand && (self.engine.is_streaming() || self.engine.is_recording()) {
            return;
        }
        let prefs = crate::eric::Prefs::from_settings(&self.settings);
        let dismissed = self.settings.ui.eric_dismissed;
        let continue_label = self.eric_gate.then_some("Go live anyway");
        let sleepy = self.eric_sleepy.then_some(crate::eric::Mood::Sleepy);
        let mut reply = None;
        egui::Area::new(egui::Id::new("eric"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -190.0])
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                reply = crate::helper::eric_panel_with(
                    ui,
                    &advice,
                    prefs,
                    dismissed,
                    continue_label,
                    sleepy,
                );
            });
        match reply {
            Some(crate::helper::Reply::Fix(fix)) => {
                self.eric_gate = false;
                self.eric_sleepy = false;
                self.apply_eric_fix(fix);
            }
            Some(crate::helper::Reply::Dismiss) => {
                self.settings.ui.eric_dismissed = true;
                self.eric_advice = None;
                self.eric_gate = false;
                self.eric_sleepy = false;
                let _ = self
                    .library
                    .save_profile(&self.active.profile, &self.settings);
            }
            Some(crate::helper::Reply::CheckNow) => self.start_eric_probes(),
            Some(crate::helper::Reply::Continue) => {
                self.eric_gate = false;
                self.eric_sleepy = false;
                self.eric_advice = None;
                self.perform(HotkeyAction::ToggleStreaming);
            }
            None => {}
        }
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

    fn preflight_window(&mut self, ctx: &egui::Context) {
        use crate::preflight::{Kind, Severity};
        let Some((kind, checks)) = &self.preflight else {
            return;
        };
        let kind = *kind;
        let checks = checks.clone();
        let (mut go, mut cancel, mut fix) = (false, false, None);
        let blocked = checks.iter().any(|c| c.severity == Severity::Error);
        egui::Window::new(if kind == Kind::Stream {
            "Before you go live"
        } else {
            "Before you record"
        })
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([460.0, 0.0])
        .show(ctx, |ui| {
            ui.label(
                RichText::new(if blocked {
                    "Something needs fixing first:"
                } else {
                    "Worth a look before you start:"
                })
                .strong(),
            );
            ui.add_space(4.0);
            for c in &checks {
                let (icon, color) = if c.severity == Severity::Error {
                    ("⛔", theme::live())
                } else {
                    ("⚠", theme::warn())
                };
                ui.horizontal_top(|ui| {
                    ui.label(RichText::new(icon).color(color).size(18.0));
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&c.title).strong());
                        ui.label(RichText::new(&c.detail).small().color(theme::muted()));
                        if let Some(f) = &c.fix {
                            if ui.button(f.label()).clicked() {
                                fix = Some(f.clone());
                            }
                        }
                    });
                });
                ui.add_space(6.0);
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if kind == Kind::Stream {
                        "Go live anyway"
                    } else {
                        "Record anyway"
                    };
                    if ui
                        .add_enabled(!blocked, egui::Button::new(label))
                        .on_disabled_hover_text("Fix the ⛔ items first.")
                        .clicked()
                    {
                        go = true;
                    }
                });
            });
        });
        if cancel {
            self.preflight = None;
        } else if go {
            self.preflight = None;
            self.perform(if kind == Kind::Stream {
                HotkeyAction::ToggleStreaming
            } else {
                HotkeyAction::ToggleRecording
            });
        } else if let Some(f) = fix {
            self.apply_fix(f);
            // Look again, so a fixed problem disappears from the list.
            let again = self.run_preflight(kind);
            self.preflight = if again.is_empty() {
                None
            } else {
                Some((kind, again))
            };
        }
    }

    /// Adds a new source of `kind` to the scene being edited, as the Add
    /// Source window would. Returns its id (`None` if a file picker was cancelled).
    fn add_source_kind(&mut self, kind: crate::add_source::Kind) -> Option<u64> {
        let (name, cfg) = self.make_source(&kind)?;
        let r = &mut self.settings.ui.recent_sources;
        r.retain(|k| *k != kind.key());
        r.insert(0, kind.key());
        r.truncate(8);
        let id = self.add_configured_source(name, cfg);
        Some(id)
    }

    /// Adds a ready-made source to the scene being edited: the tail of [`add_source_kind`], shared
    /// with "Paste image as source" and the other callers that already have a `SourceConfig`.
    fn add_configured_source(&mut self, name: String, cfg: SourceConfig) -> u64 {
        let target = self.edit_index();
        let id = self.scenes.add_item_to(target, name, cfg);
        self.pending_fit.insert(id);
        self.selected = Some(id);
        id
    }

    /// A picture on the clipboard becomes an Image source. The clipboard module writes the PNG
    /// into the config folder first, so the source survives a restart like any picked file.
    fn paste_image_as_source(&mut self) {
        match crate::clipboard_image::paste_image_as_source() {
            Ok(path) => {
                let key = crate::add_source::Kind::Image.key();
                let r = &mut self.settings.ui.recent_sources;
                r.retain(|k| *k != key);
                r.insert(0, key);
                r.truncate(8);
                self.add_configured_source(
                    crate::clipboard_image::source_name().to_string(),
                    SourceConfig::Image { path },
                );
                self.toast("Pasted image added as a source", false);
            }
            Err(e) => self.toast(e, true),
        }
    }

    /// The Sources list of an empty scene: big tiles for the common things.
    fn empty_sources(&mut self, ui: &mut egui::Ui) {
        use crate::add_source::Kind;
        /// The tile's emoji: a glyph size, not a step on the text ramp.
        const TILE_GLYPH: f32 = 20.0;
        ui.label(
            RichText::new("What do you want to show?")
                .font(theme::font_display(theme::TYPE_TITLE))
                .color(theme::text()),
        );
        let tiles: [(&str, &str, Kind, &str); 6] = [
            (
                "🖥",
                "My screen",
                Kind::Display,
                "Everything on your monitor.",
            ),
            ("🪟", "A window", Kind::Window, "One program's window."),
            (
                "🎮",
                "A game",
                Kind::Game,
                "A game that's running (best quality for games).",
            ),
            ("📷", "Camera", Kind::Camera, "A webcam or capture card."),
            ("🔤", "Text", Kind::Text, "A caption or title."),
            ("🖼", "Picture", Kind::Image, "A logo or any image file."),
        ];
        let w = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        let mut pick = None;
        for row in tiles.chunks(2) {
            ui.horizontal(|ui| {
                for (icon, label, kind, tip) in row {
                    // Painted by hand so the icon and the label are each centred.
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 56.0), Sense::click());
                    let resp = resp.on_hover_text(*tip);
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, *label)
                    });
                    // The one hover/pressed pair; the accent is not a hover colour, so
                    // the old accent outline is gone (one separator: the fill).
                    let fill = if resp.is_pointer_button_down_on() {
                        theme::pressed_fill()
                    } else if resp.hovered() {
                        theme::hover_fill()
                    } else {
                        theme::control_fill()
                    };
                    let radius = theme::radius_control();
                    let p = ui.painter();
                    p.rect_filled(rect, radius, fill);
                    if resp.has_focus() {
                        p.rect_stroke(rect, radius, theme::focus_ring(), StrokeKind::Inside);
                    }
                    p.text(
                        rect.center() - Vec2::new(0.0, 10.0),
                        Align2::CENTER_CENTER,
                        icon,
                        egui::FontId::proportional(TILE_GLYPH),
                        theme::text(),
                    );
                    p.text(
                        rect.center() + Vec2::new(0.0, 16.0),
                        Align2::CENTER_CENTER,
                        label,
                        theme::font_ui(theme::TYPE_TITLE),
                        theme::text(),
                    );
                    if resp.clicked() {
                        pick = Some(kind.clone());
                    }
                }
            });
        }
        if ui.small_button("More kinds…").clicked() {
            self.open_add_source();
        }
        if let Some(k) = pick {
            self.add_source_kind(k);
        }
        ui.add_space(4.0);
    }

    /// A new scene, made current, from a template.
    fn add_scene_from_template(&mut self, t: Template) {
        use crate::add_source::Kind;
        let mut name = t.name().to_string();
        let mut n = 2;
        while self.scenes.scenes.iter().any(|s| s.name == name) {
            name = format!("{} {n}", t.name());
            n += 1;
        }
        let idx = self.scenes.add_scene(name.clone());
        self.history_note_scene_added(idx);
        let add = |app: &mut Self, kind: Kind, place: Place| {
            if let Some(id) = app.add_source_kind(kind) {
                app.pending_fit.remove(&id);
                app.pending_place.insert(id, place);
            }
        };
        match t {
            Template::Blank => self.rename = Some(Rename::Scene(idx, name)),
            Template::Screen => add(self, Kind::Display, Place::Fill),
            Template::Chatting => add(self, Kind::Camera, Place::Fill),
            Template::Gameplay => {
                add(self, Kind::Game, Place::Fill);
                add(self, Kind::Camera, Place::Corner(0.22));
            }
            Template::Tutorial => {
                add(self, Kind::Display, Place::Fill);
                add(self, Kind::Camera, Place::Corner(0.2));
            }
            Template::StartingSoon => {
                // A colour card the size of the canvas, so it fills the picture.
                let (cw, ch) = self.canvas_size();
                if let Some(id) = self.add_source_kind(Kind::Color) {
                    self.pending_fit.remove(&id);
                    if let Some(it) = self.item_mut(id) {
                        if let SourceConfig::Color { width, height, .. } = &mut it.source {
                            (*width, *height) = (cw as u32, ch as u32);
                        }
                        it.transform = Transform::default();
                    }
                }
                if let Some(id) = self.add_source_kind(Kind::Text) {
                    self.pending_fit.remove(&id);
                    if let Some(it) = self.item_mut(id) {
                        it.name = "Starting soon".into();
                        if let SourceConfig::Text { text, size, .. } = &mut it.source {
                            *text = "Starting soon…".into();
                            *size = 120.0;
                        }
                    }
                    self.pending_place.insert(id, Place::Center);
                }
            }
        }
        self.selected = None;
    }

    /// Moves template sources to their places once the engine knows their size.
    fn place_pending(&mut self) {
        let (cw, ch) = self.canvas_size();
        let ids: Vec<u64> = self.pending_place.keys().copied().collect();
        for id in ids {
            if self.item_mut(id).is_none() {
                self.pending_place.remove(&id);
                continue;
            }
            let Some(((w, h), _)) = self.engine.source_info(id) else {
                continue;
            };
            if w == 0 || h == 0 {
                continue;
            }
            let place = self.pending_place.remove(&id).unwrap();
            let t = match place {
                Place::Fill => Transform::fit_to(w, h, cw as u32, ch as u32),
                Place::Corner(frac) => {
                    let s = cw * frac / w as f32;
                    let margin = cw * 0.02;
                    Transform {
                        x: cw - w as f32 * s - margin,
                        y: ch - h as f32 * s - margin,
                        scale_x: s,
                        scale_y: s,
                        ..Transform::default()
                    }
                }
                Place::Center => Transform {
                    x: (cw - w as f32) / 2.0,
                    y: (ch - h as f32) / 2.0,
                    ..Transform::default()
                },
            };
            if let Some(it) = self.item_mut(id) {
                it.transform = t;
            }
        }
    }

    /// Everything the command palette can do right now.
    fn palette_items(&self) -> Vec<crate::palette::Item> {
        use crate::add_source::Kind;
        use crate::palette::{Cmd, Item};
        let rec = self.engine.is_recording();
        let live = self.engine.is_streaming();
        let mut v = vec![
            Item::new(
                Cmd::ToggleRecording,
                if rec {
                    "Stop recording"
                } else {
                    "Start recording"
                },
                "Action",
                "record capture save video",
            ),
            Item::new(
                Cmd::ToggleStreaming,
                if live {
                    "Stop streaming"
                } else {
                    "Go live (start streaming)"
                },
                "Action",
                "stream broadcast twitch youtube",
            ),
            Item::new(
                Cmd::OpenSettings,
                "Open settings",
                "Action",
                "preferences options",
            ),
            Item::new(
                Cmd::OpenRecordings,
                "Open the recordings folder",
                "Action",
                "videos files saved",
            ),
            Item::new(
                Cmd::ToggleMode,
                if self.settings.ui.simple_mode {
                    "Switch to Advanced mode"
                } else {
                    "Switch to Simple mode"
                },
                "Action",
                "layout panels easy more controls",
            ),
            Item::new(Cmd::Undo, "Undo", "Action", "back revert ctrl+z"),
            Item::new(Cmd::Redo, "Redo", "Action", "forward ctrl+y"),
            Item::new(Cmd::NewScene, "New scene", "Scene", "add create"),
            Item::new(
                Cmd::ToggleReplay,
                "Start / stop the replay buffer",
                "Action",
                "instant replay clip",
            ),
            Item::new(
                Cmd::SaveReplay,
                "Save a replay clip",
                "Action",
                "instant replay",
            ),
            Item::new(
                Cmd::Tour,
                "Take the quick tour",
                "Help",
                "guide start learn",
            ),
            Item::new(
                Cmd::Troubleshooting,
                "Troubleshooting: something isn't working",
                "Help",
                "help problem fix black screen no sound lag",
            ),
            Item::new(
                Cmd::ReportProblem,
                "Report a problem",
                "Help",
                "bug issue diagnostics crash support feedback",
            ),
            Item::new(
                Cmd::PasteImage,
                "Paste image as source",
                "Source",
                "clipboard screenshot snipping png pasted",
            ),
            Item::new(
                Cmd::Presets,
                "Recording presets and benchmark",
                "Action",
                "quality compare test speed",
            ),
        ];
        if !self.settings.ui.simple_mode {
            v.push(Item::new(
                Cmd::StudioMode,
                "Studio mode on / off",
                "Action",
                "preview transition",
            ));
        }
        for (i, sc) in self.scenes.scenes.iter().enumerate() {
            v.push(Item::new(
                Cmd::SwitchScene(i),
                format!("Switch to scene: {}", sc.name),
                "Scene",
                "go show",
            ));
        }
        for k in Kind::BUILTIN {
            let words = match k {
                Kind::Display => "screen monitor desktop",
                Kind::DisplayDxgi => "screen monitor desktop dxgi low gpu",
                Kind::Window => "program app",
                Kind::Game => "fullscreen gameplay",
                Kind::Camera => "webcam capture card video device",
                Kind::Image => "picture logo png jpg",
                Kind::Media => "video file music audio mp4",
                Kind::Text => "caption title words",
                Kind::Browser => "web page overlay alerts chat",
                Kind::AppAudio => "sound program volume",
                Kind::Color => "background solid",
                _ => "",
            };
            v.push(Item::new(
                Cmd::AddSource(k.clone()),
                format!("Add source: {}", k.title()),
                "Source",
                words,
            ));
        }
        if let Some(id) = self.selected {
            if let Some(it) = self.edit_scene().items.iter().find(|i| i.id == id) {
                v.push(Item::new(
                    Cmd::DuplicateSource,
                    format!("Duplicate “{}”", it.name),
                    "Source",
                    "copy clone",
                ));
                v.push(Item::new(
                    Cmd::ToggleSourceVisible,
                    format!("{} “{}”", if it.visible { "Hide" } else { "Show" }, it.name),
                    "Source",
                    "eye visible",
                ));
                v.push(Item::new(
                    Cmd::RemoveSource,
                    format!("Remove “{}”", it.name),
                    "Source",
                    "delete",
                ));
            }
        }
        for (name, tab, words) in settings_ui::index() {
            v.push(Item::new(
                Cmd::SettingsTab(tab),
                format!("Setting: {name}"),
                "Settings",
                words,
            ));
        }
        v.push(Item::new(
            Cmd::EricCheck,
            "Check my setup (Eric)",
            "Eric",
            "helper prestream stream check setup advisory",
        ));
        v
    }

    fn run_command(&mut self, cmd: crate::palette::Cmd) {
        use crate::palette::Cmd;
        use crate::preflight::Kind as Start;
        match cmd {
            Cmd::ToggleRecording => self.request_start(Start::Record),
            Cmd::ToggleStreaming => self.request_start(Start::Stream),
            Cmd::ToggleReplay => self.perform(HotkeyAction::ToggleReplayBuffer),
            Cmd::SaveReplay => self.perform(HotkeyAction::SaveReplay),
            Cmd::OpenSettings => self.settings_win.open_with(&self.settings, &self.scenes),
            Cmd::SettingsTab(t) => self.settings_win.open_at(&self.settings, &self.scenes, t),
            Cmd::AddSource(k) => {
                self.add_source_kind(k);
            }
            Cmd::SwitchScene(i) => {
                if self.studio_mode {
                    self.studio_scene = i;
                } else {
                    self.scenes.current = i;
                }
                self.selected = None;
            }
            Cmd::NewScene => self.add_scene_from_template(Template::Blank),
            Cmd::ToggleMode => self.set_simple_mode(!self.settings.ui.simple_mode),
            Cmd::Undo => self.undo_edit(),
            Cmd::Redo => self.redo_edit(),
            Cmd::OpenRecordings => open_folder(&self.settings.record.folder),
            Cmd::Tour => {
                self.tour_step = 0;
                self.settings.ui.tour_done = false;
            }
            Cmd::Troubleshooting => self.troubleshooting = true,
            Cmd::ReportProblem => self.report.open(),
            Cmd::PasteImage => self.paste_image_as_source(),
            Cmd::DuplicateSource | Cmd::ToggleSourceVisible | Cmd::RemoveSource => {
                let Some(id) = self.selected else { return };
                match cmd {
                    Cmd::DuplicateSource => self.source_action(id, SourceAction::Duplicate, false),
                    Cmd::RemoveSource => self.source_action(id, SourceAction::Remove, false),
                    _ => {
                        if let Some(it) = self.item_mut(id) {
                            it.visible = !it.visible;
                        }
                    }
                }
            }
            Cmd::StudioMode => {
                self.studio_mode = !self.studio_mode;
                self.studio_scene = self.scenes.current;
                self.selected = None;
            }
            Cmd::Presets => self
                .settings_win
                .open_at(&self.settings, &self.scenes, "recording"),
            Cmd::EricCheck => self.start_eric_probes(),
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

/// A file size the way the Controls line says it: `12.4 MB`, `1.2 GB` above a thousand MB.
fn fmt_bytes(bytes: u64) -> String {
    let gb = bytes as f64 / 1_073_741_824.0;
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    }
}

/// The Controls line for one finished output: `(text, is_error, hover)`.
///
/// Kept separate from the widget so the wording (and the "not retried" promise) can be tested
/// without an egui frame.
fn stop_summary(what: &str, r: &ferrous_engine::StopReport) -> (String, bool, String) {
    use ferrous_engine::StopStatus;
    match r.status {
        StopStatus::Stopped => {
            let drift = match r.drift_ms {
                Some(ms) => format!("drift {ms:+.1} ms"),
                // A video-only output has no audio timeline, so its drift would be made up.
                None => "no audio, no drift".to_string(),
            };
            (
                format!("{what} stopped · {} · {drift}", fmt_bytes(r.bytes_written)),
                false,
                format!(
                    "Final size {}. {} frames written in {}. Positive drift means the picture ran ahead of the sound.",
                    fmt_bytes(r.bytes_written),
                    r.frames_written,
                    fmt_duration(r.elapsed)
                ),
            )
        }
        StopStatus::StoppedWithError => {
            let why = r.error.as_deref().unwrap_or("the output failed");
            (
                format!("{what} stopped with error · {why} · not retried"),
                true,
                format!(
                    "It wrote {} before it failed. Nothing retries a stop that failed: fix the problem (disk full, folder removed, connection lost) and start again.",
                    fmt_bytes(r.bytes_written)
                ),
            )
        }
        StopStatus::Cancelled => (
            format!("{what} cancelled · nothing written"),
            false,
            "The start was stopped before its first frame, so no file or connection was left behind."
                .to_string(),
        ),
    }
}

/// Which corner of the preview a HUD badge sits in.
#[derive(Clone, Copy)]
enum BadgeCorner {
    TopLeft,
    BottomRight,
}

/// A small translucent canvas HUD badge, optionally with a live LED dot.
fn canvas_badge(
    painter: &egui::Painter,
    canvas: Rect,
    corner: BadgeCorner,
    text: &str,
    led: Option<Color32>,
) {
    let font = theme::font_ui(9.5);
    let galley = painter.layout_no_wrap(text.to_owned(), font, Color32::from_white_alpha(224));
    let dot = if led.is_some() { 11.0 } else { 0.0 };
    let size = Vec2::new(galley.size().x + dot + 16.0, 21.0);
    let bounds = canvas.shrink(12.0);
    if bounds.width() < size.x + 2.0 || bounds.height() < size.y {
        return;
    }
    let min = match corner {
        BadgeCorner::TopLeft => bounds.left_top(),
        BadgeCorner::BottomRight => bounds.right_bottom() - size,
    };
    let rect = Rect::from_min_size(min, size);
    painter.rect_filled(rect, 5.0, Color32::from_rgba_unmultiplied(6, 10, 16, 158));
    let mut x = rect.left() + 8.0;
    if let Some(color) = led {
        painter.circle_filled(Pos2::new(x + 3.0, rect.center().y), 3.0, color);
        x += dot;
    }
    painter.galley(
        Pos2::new(x, rect.center().y - galley.size().y / 2.0),
        galley,
        Color32::from_white_alpha(224),
    );
}

/// A textured rectangle with rounded corners (the preview picture inside its light ring).
fn paint_canvas_image(painter: &egui::Painter, rect: Rect, rounding: f32, tex: egui::TextureId) {
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    painter.add(egui::Shape::Rect(
        egui::epaint::RectShape::filled(rect, rounding, Color32::WHITE).with_texture(tex, uv),
    ));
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

/// A status chip ("● LIVE 00:42", "REC 00:03:12"): the one chip style, shared by
/// the top bar and the Controls header.
fn status_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.linear_multiply(0.16))
        .stroke(Stroke::new(1.0, color.linear_multiply(0.85)))
        .corner_radius(CornerRadius::same(theme::radius_control() as u8))
        .inner_margin(egui::Margin::symmetric(
            theme::SPACE_S as i8,
            theme::SPACE_XS as i8,
        ))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_XS;
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(theme::SPACE_S), Sense::hover());
                ui.painter()
                    .circle_filled(dot.center(), theme::SPACE_S / 2.0, color);
                ui.label(
                    RichText::new(text)
                        .font(theme::font_ui(theme::TYPE_MICRO))
                        .color(color),
                );
            });
        });
}

/// The measured width of the two always-on status chips (loudness + dropped) and
/// of the full set; below them the bar collapses the advanced groups.
const STATUS_SESSION_MIN: f32 = 200.0;
const STATUS_FULL_MIN: f32 = 430.0;

/// How much of the status bar fits in `room` points.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StatusDetail {
    /// Nothing beyond the always-visible groups.
    Minimal,
    /// Loudness and dropped, no link/encoder pair.
    Session,
    /// Everything, the encoder right-aligned.
    Full,
}

fn status_detail(room: f32) -> StatusDetail {
    // A non-finite room (an auto-sized row) is treated like "no room", so the
    // bar collapses instead of asking for an infinite width.
    if !room.is_finite() || room <= STATUS_SESSION_MIN {
        StatusDetail::Minimal
    } else if room > STATUS_FULL_MIN {
        StatusDetail::Full
    } else {
        StatusDetail::Session
    }
}

/// Whole LU, never 0 while off target (the ±1 LU band covers that).
fn loudness_lu(delta: f32) -> i32 {
    delta.abs().round().max(1.0) as i32
}

/// One cell of the status bar: a group's name or one of its values. One face and
/// one size for all of them — see the note in `status_bar`.
struct StatusCell {
    text: String,
    ink: Color32,
    /// This cell starts a group: a faint dot is drawn before it (except the first).
    group_start: bool,
    tip: Option<String>,
}

impl StatusCell {
    /// A group's name, in the muted ink.
    fn label(text: &str) -> Self {
        Self {
            text: text.to_string(),
            ink: theme::muted(),
            group_start: false,
            tip: None,
        }
    }

    /// A value: a figure or a word that is data (the renderer, the verdict, the
    /// link state), in the ink the caller means.
    fn value(text: String, ink: Color32) -> Self {
        Self {
            text,
            ink,
            group_start: false,
            tip: None,
        }
    }

    fn group(mut self) -> Self {
        self.group_start = true;
        self
    }

    fn tip(mut self, tip: impl Into<String>) -> Self {
        self.tip = Some(tip.into());
        self
    }
}

/// The gap before cell `i` of a run: 4 pt inside a group (label ↔ value) and
/// 12 pt between groups — the 4 pt dot sits centred in that gap, 4 pt of air on
/// each side. One function so the measurement and the painting cannot disagree
/// about the rhythm.
fn status_gap_before(cells: &[StatusCell], i: usize, leading_dot: bool) -> f32 {
    let grouped = cells[i].group_start && (i > 0 || leading_dot);
    if grouped {
        theme::SPACE_S + theme::SPACE_XS
    } else if i > 0 {
        theme::SPACE_XS
    } else {
        0.0
    }
}

/// Paints one status token with its line box on the bar's baseline and returns
/// the x just after it. `LEFT_BOTTOM` is what puts every token on one line.
fn status_token(
    ui: &egui::Ui,
    x: f32,
    baseline: f32,
    text: &str,
    font: &egui::FontId,
    color: Color32,
) -> f32 {
    ui.painter()
        .text(
            egui::pos2(x, baseline),
            Align2::LEFT_BOTTOM,
            text,
            font.clone(),
            color,
        )
        .right()
}

/// The faint dot between groups, centred in the gap and on the tokens' vertical
/// middle.
fn status_dot(ui: &egui::Ui, centre: egui::Pos2) {
    ui.painter()
        .circle_filled(centre, theme::SPACE_XS / 2.0, theme::faint());
}

fn status_token_width(ui: &egui::Ui, font: &egui::FontId, c: &StatusCell) -> f32 {
    ui.ctx().fonts_mut(|f| {
        f.layout_no_wrap(c.text.clone(), font.clone(), c.ink)
            .size()
            .x
    })
}

/// One run of cells and the bar state it is painted with: one face, one
/// baseline, one vertical middle, and whether it opens with a separator.
struct StatusLine<'a> {
    font: &'a egui::FontId,
    baseline: f32,
    mid: f32,
    cells: &'a [StatusCell],
    leading_dot: bool,
    /// Distinguishes the tooltip ids of one run from another's.
    run: usize,
}

impl StatusLine<'_> {
    /// How wide the run will be: its tokens plus the shared rhythm.
    fn width(&self, ui: &egui::Ui) -> f32 {
        let mut w = 0.0;
        for (i, c) in self.cells.iter().enumerate() {
            w += status_gap_before(self.cells, i, self.leading_dot);
            w += status_token_width(ui, self.font, c);
        }
        w
    }

    /// Paints the run from `x` on the one baseline; returns the x after it.
    fn draw(&self, ui: &egui::Ui, mut x: f32) -> f32 {
        for (i, c) in self.cells.iter().enumerate() {
            let gap = status_gap_before(self.cells, i, self.leading_dot);
            if gap > 0.0 && c.group_start {
                // The dot lives inside the 12 pt gap, so it adds no width.
                status_dot(ui, egui::pos2(x + gap / 2.0, self.mid));
            }
            x += gap;
            let left = x;
            x = status_token(ui, x, self.baseline, &c.text, self.font, c.ink);
            if let Some(tip) = &c.tip {
                let r = egui::Rect::from_min_max(
                    egui::pos2(left, self.mid - theme::SPACE_S),
                    egui::pos2(x, self.mid + theme::SPACE_S),
                );
                let _ = ui
                    .interact(
                        r,
                        egui::Id::new(("status_tip", self.run, i)),
                        Sense::hover(),
                    )
                    .on_hover_text(tip);
            }
        }
        x
    }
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
            self.app.canvas_header_switch(ui, bar, *tab);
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

/// Choices in a source's right-click menu.
#[derive(Clone, Copy, PartialEq)]
enum SourceAction {
    /// Index into `add_source::Kind::BUILTIN`.
    AddSource(usize),
    Projector,
    Screenshot,
    SetColor(Option<[u8; 3]>),
    ScaleFilter(ferrous_core::ScaleFilter),
    Blend(ferrous_core::BlendMode),
    ShowTransition(Option<ferrous_core::ItemTransition>),
    HideTransition(Option<ferrous_core::ItemTransition>),
    ResizeOutput,
    Copy,
    PasteReference,
    PasteDuplicate,
    CopyFilters,
    PasteFilters,
    Properties,
    Filters,
    Rename,
    Duplicate,
    Remove,
    MoveUp,
    MoveDown,
    MoveTop,
    MoveBottom,
    ToggleVisible,
    ToggleLock,
    ToggleKeepRunning,
    ResetTransform,
    FitToScreen,
    StretchToScreen,
    CenterOnScreen,
    CenterHorizontally,
    CenterVertically,
    RotateCw,
    RotateCcw,
    ResetCrop,
}

/// What the source menu needs to know about the item and the clipboard.
#[derive(Clone, Copy)]
struct MenuState {
    visible: bool,
    locked: bool,
    keep_running: bool,
    color: Option<[u8; 3]>,
    filter: ferrous_core::ScaleFilter,
    blend: ferrous_core::BlendMode,
    show: Option<ferrous_core::ItemTransition>,
    hide: Option<ferrous_core::ItemTransition>,
    can_paste: bool,
    can_paste_filters: bool,
    has_size: bool,
    /// There is a source above / below this one in the layer list.
    can_raise: bool,
    can_lower: bool,
}

/// Row colours offered by Set Color (OBS's presets).
const ROW_COLORS: [([u8; 3], &str); 8] = [
    ([255, 104, 104], "Red"),
    ([255, 176, 92], "Orange"),
    ([255, 226, 104], "Yellow"),
    ([120, 220, 120], "Green"),
    ([96, 200, 255], "Blue"),
    ([170, 128, 255], "Purple"),
    ([200, 200, 200], "Grey"),
    ([90, 90, 90], "Dark"),
];

/// A source's right-click menu (Sources list and canvas), in OBS's order.
fn source_menu(ui: &mut egui::Ui, m: MenuState) -> Option<SourceAction> {
    use ferrous_core::{BlendMode, ItemTransition, ItemTransitionKind, ScaleFilter};
    let pick: std::cell::Cell<Option<SourceAction>> = std::cell::Cell::new(None);
    ui.set_min_width(230.0);
    let item = |ui: &mut egui::Ui, label: &str, a: SourceAction| {
        if ui.button(label).clicked() {
            pick.set(Some(a));
            ui.close();
        }
    };
    // Layer order is the thing people reach for most in this menu, so it is a
    // pair of buttons at the top rather than buried three levels down.
    ui.horizontal(|ui| {
        let half = (230.0 - ui.spacing().item_spacing.x) / 2.0;
        if ui
            .add_enabled(
                m.can_raise,
                egui::Button::new("↑ Raise").min_size(Vec2::new(half, 26.0)),
            )
            .on_hover_text("Moves this source one layer up, in front of the one above it.")
            .on_disabled_hover_text("This source is already at the top of the list.")
            .clicked()
        {
            pick.set(Some(SourceAction::MoveUp));
            ui.close();
        }
        if ui
            .add_enabled(
                m.can_lower,
                egui::Button::new("↓ Lower").min_size(Vec2::new(half, 26.0)),
            )
            .on_hover_text("Moves this source one layer down, behind the one below it.")
            .on_disabled_hover_text("This source is already at the bottom of the list.")
            .clicked()
        {
            pick.set(Some(SourceAction::MoveDown));
            ui.close();
        }
    });
    ui.separator();
    ui.menu_button("Add Source", |ui| {
        for (i, k) in crate::add_source::Kind::BUILTIN.iter().enumerate() {
            item(ui, &k.title(), SourceAction::AddSource(i));
        }
    });
    ui.menu_button("Open Source Projector", |ui| {
        item(ui, "Windowed", SourceAction::Projector);
        ui.label(
            RichText::new("Double-click the window for full screen on its monitor.")
                .small()
                .color(theme::muted()),
        );
    });
    item(ui, "Save Source Screenshot", SourceAction::Screenshot);
    ui.separator();
    ui.menu_button("Set Color", |ui| {
        ui.horizontal(|ui| {
            for (c, name) in ROW_COLORS {
                let col = Color32::from_rgb(c[0], c[1], c[2]);
                let b = egui::Button::new("")
                    .fill(col)
                    .min_size(Vec2::splat(20.0))
                    .corner_radius(4)
                    .selected(m.color == Some(c));
                if ui.add(b).on_hover_text(name).clicked() {
                    pick.set(Some(SourceAction::SetColor(Some(c))));
                    ui.close();
                }
            }
        });
        let mut custom = m.color.unwrap_or([255, 255, 255]);
        ui.horizontal(|ui| {
            ui.label("Custom");
            if ui.color_edit_button_srgb(&mut custom).changed() {
                pick.set(Some(SourceAction::SetColor(Some(custom))));
            }
        });
        if ui
            .add_enabled(m.color.is_some(), egui::Button::new("Reset"))
            .clicked()
        {
            pick.set(Some(SourceAction::SetColor(None)));
            ui.close();
        }
    });
    ui.menu_button("Scale Filtering", |ui| {
        for f in ScaleFilter::ALL {
            if ui.radio(m.filter == f, f.label()).clicked() {
                pick.set(Some(SourceAction::ScaleFilter(f)));
                ui.close();
            }
        }
    });
    ui.menu_button("Blending Mode", |ui| {
        for b in BlendMode::ALL {
            if ui.radio(m.blend == b, b.label()).clicked() {
                pick.set(Some(SourceAction::Blend(b)));
                ui.close();
            }
        }
    });
    let transition_menu =
        |ui: &mut egui::Ui,
         title: &str,
         cur: Option<ItemTransition>,
         make: fn(Option<ItemTransition>) -> SourceAction| {
            ui.menu_button(title, |ui| {
                if ui.radio(cur.is_none(), "None (cut)").clicked() {
                    pick.set(Some(make(None)));
                    ui.close();
                }
                let ms = cur.map(|t| t.ms).unwrap_or(500);
                for k in ItemTransitionKind::ALL {
                    if ui
                        .radio(cur.is_some_and(|t| t.kind == k), k.label())
                        .clicked()
                    {
                        pick.set(Some(make(Some(ItemTransition { kind: k, ms }))));
                        ui.close();
                    }
                }
                ui.separator();
                ui.add_enabled_ui(cur.is_some(), |ui| {
                    ui.label(RichText::new("Duration").small().color(theme::muted()));
                    ui.horizontal(|ui| {
                        for d in [250u32, 500, 800, 1200] {
                            if ui
                                .selectable_label(cur.is_some_and(|t| t.ms == d), format!("{d} ms"))
                                .clicked()
                            {
                                if let Some(t) = cur {
                                    pick.set(Some(make(Some(ItemTransition { ms: d, ..t }))));
                                }
                                ui.close();
                            }
                        }
                    });
                });
            });
        };
    transition_menu(ui, "Show Transition", m.show, SourceAction::ShowTransition);
    transition_menu(ui, "Hide Transition", m.hide, SourceAction::HideTransition);
    ui.separator();
    if ui
        .add_enabled(m.has_size, egui::Button::new("Resize output (source size)"))
        .on_hover_text("Sets the canvas to this source's size.")
        .clicked()
    {
        pick.set(Some(SourceAction::ResizeOutput));
        ui.close();
    }
    ui.separator();
    ui.menu_button("Order", |ui| {
        item(ui, "Bring to Front", SourceAction::MoveTop);
        item(ui, "Move Up", SourceAction::MoveUp);
        item(ui, "Move Down", SourceAction::MoveDown);
        item(ui, "Send to Back", SourceAction::MoveBottom);
    });
    ui.menu_button("Transform", |ui| {
        item(ui, "Fit to Screen", SourceAction::FitToScreen);
        item(ui, "Stretch to Screen", SourceAction::StretchToScreen);
        item(ui, "Center on Screen", SourceAction::CenterOnScreen);
        item(ui, "Center Horizontally", SourceAction::CenterHorizontally);
        item(ui, "Center Vertically", SourceAction::CenterVertically);
        ui.separator();
        item(ui, "Rotate 90° Clockwise", SourceAction::RotateCw);
        item(ui, "Rotate 90° Counter-clockwise", SourceAction::RotateCcw);
        ui.separator();
        item(ui, "Remove Crop", SourceAction::ResetCrop);
        item(ui, "Reset Transform", SourceAction::ResetTransform);
    });
    ui.separator();
    item(
        ui,
        "Copy                         Ctrl+C",
        SourceAction::Copy,
    );
    let maybe = |ui: &mut egui::Ui, on: bool, label: &str, a: SourceAction| {
        if ui.add_enabled(on, egui::Button::new(label)).clicked() {
            pick.set(Some(a));
            ui.close();
        }
    };
    maybe(
        ui,
        m.can_paste,
        "Paste (Reference)     Ctrl+V",
        SourceAction::PasteReference,
    );
    maybe(
        ui,
        m.can_paste,
        "Paste (Duplicate)",
        SourceAction::PasteDuplicate,
    );
    ui.separator();
    maybe(ui, true, "Copy Filters", SourceAction::CopyFilters);
    maybe(
        ui,
        m.can_paste_filters,
        "Paste Filters",
        SourceAction::PasteFilters,
    );
    ui.separator();
    maybe(
        ui,
        true,
        if m.visible { "Hide" } else { "Show" },
        SourceAction::ToggleVisible,
    );
    maybe(
        ui,
        true,
        if m.locked { "Unlock" } else { "Lock" },
        SourceAction::ToggleLock,
    );
    maybe(ui, true, "Duplicate (as a clone)", SourceAction::Duplicate);
    maybe(
        ui,
        true,
        if m.keep_running {
            "Allow to sleep when hidden"
        } else {
            "Keep running when hidden"
        },
        SourceAction::ToggleKeepRunning,
    );
    ui.separator();
    if ui
        .button(RichText::new("Remove                          Del").color(theme::live()))
        .clicked()
    {
        pick.set(Some(SourceAction::Remove));
        ui.close();
    }
    maybe(
        ui,
        true,
        "Rename…                        F2",
        SourceAction::Rename,
    );
    ui.separator();
    maybe(ui, true, "Filters", SourceAction::Filters);
    maybe(ui, true, "Properties", SourceAction::Properties);
    pick.get()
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

/// With *GPU preview* on, lends the window's GPU device to the compositor (before the engine starts),
/// so the preview is drawn where the window shows it. Only on DX12 on Windows, where capture sharing
/// and in-process encoding work; otherwise the compositor keeps its own device.
fn share_window_device(cc: &eframe::CreationContext<'_>, settings: &Settings, gpu_preview: bool) {
    let wanted = gpu_preview && settings.video.renderer != ferrous_core::RendererMode::Cpu;
    let Some(rs) = cc.wgpu_render_state.as_ref().filter(|_| wanted) else {
        ferrous_render::share_window_device(None);
        return;
    };
    let backend = rs.adapter.get_info().backend;
    if cfg!(windows) && backend != ferrous_render::wgpu::Backend::Dx12 {
        log::info!(
            "GPU preview: the window draws with {backend:?}, not DX12; keeping the usual preview"
        );
        ferrous_render::share_window_device(None);
        return;
    }
    // Resizing the window waits for the GPU to go idle and fails if another thread submitted work
    // meanwhile, which the compositor on this device does every frame. That failure is harmless
    // (the surface is reconfigured on a later frame) but wgpu's default handler panics on every
    // error, so this one is only logged; any other error still stops as before.
    rs.device
        .on_uncaptured_error(std::sync::Arc::new(|e: ferrous_render::wgpu::Error| {
            let text = e.to_string();
            if text.contains("come idle") {
                log::debug!("window resize raced the compositor; retrying on a later frame");
                return;
            }
            panic!("wgpu error: {text}");
        }));
    ferrous_render::share_window_device(Some((
        rs.adapter.clone(),
        rs.device.clone(),
        rs.queue.clone(),
    )));
    // Evidence for the S1 measurement (`docs/wip/perf/AUDIT-PREVIEW.md`): a launch that logs this
    // line must show `0` preview uploads and no preview read-back in the pipeline counters.
    log::info!(
        "GPU preview: the compositor draws on the window's {backend:?} device; the preview pane samples its texture (no read-back, no upload)"
    );
}

/// `FERROUS_GPU_PREVIEW=1` / `=0`: force *GPU preview* for this launch. `1`/`on`/`true`/anything
/// else turns it on, `0`/`off`/`false` turns it off, unset (or empty) leaves the profile's setting
/// alone. Read once, before the engine starts, because it decides the device topology.
fn gpu_preview_override() -> Option<bool> {
    let value = std::env::var("FERROUS_GPU_PREVIEW").ok()?;
    match value.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "0" | "off" | "false" => Some(false),
        _ => Some(true),
    }
}

/// Registers (or re-points, after a size change) a compositor texture with egui so the window can
/// draw it. Plain RGBA8, like egui's own textures: egui does its gamma handling itself, and an sRGB
/// view would decode the values a second time and darken the picture.
fn register_window_preview(
    rs: &eframe::egui_wgpu::RenderState,
    wp: Option<ferrous_engine::WindowPreview>,
    slot: &mut Option<(u64, egui::TextureId)>,
) {
    let Some(wp) = wp else { return };
    if slot.is_some_and(|(g, _)| g == wp.generation) {
        return;
    }
    let view = wp.texture.create_view(&Default::default());
    let mut r = rs.renderer.write();
    let id = match *slot {
        Some((_, id)) => {
            r.update_egui_texture_from_wgpu_texture(
                &rs.device,
                &view,
                ferrous_render::wgpu::FilterMode::Linear,
                id,
            );
            id
        }
        None => {
            r.register_native_texture(&rs.device, &view, ferrous_render::wgpu::FilterMode::Linear)
        }
    };
    *slot = Some((wp.generation, id));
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

#[cfg(test)]
mod tests {
    use super::{
        both_side_by_side, fmt_bytes, hotkey_event, layout_for_mode_change, mixer_strip_row,
        needs_preview_repaint, pointer_need, press_start, scene_can_animate, set_canvas_layout,
        status_detail, status_gap_before, stop_summary, write_commit, HotkeyEvent, PointerNeed,
        PressStart, StatusCell, StatusDetail, MIN_CANVAS_PANE_W, MIXER_STRIP_MAX_W,
        STATUS_FULL_MIN, STATUS_SESSION_MIN,
    };
    use crate::canvas_drag;
    use crate::canvas_handles::{self, HandleKind, HandleMode};
    use eframe::egui::{pos2, vec2, Rect};
    use ferrous_core::Transform;
    use ferrous_engine::{StopReport, StopStatus};
    use std::time::Duration;

    /// A mode change names its canvas dock(s), Preview first; a load (or an apply that did not
    /// move the mode) wants nothing, so a saved layout and a manually opened dock survive.
    #[test]
    fn a_mode_change_opens_its_canvas_docks_and_a_load_does_not() {
        use crate::layout::Dock;
        use ferrous_core::OutputMode;
        for mode in OutputMode::ALL {
            assert_eq!(layout_for_mode_change(mode, mode), None, "{mode:?}");
        }
        assert_eq!(
            layout_for_mode_change(OutputMode::Both, OutputMode::Landscape),
            Some(vec![Dock::Preview])
        );
        assert_eq!(
            layout_for_mode_change(OutputMode::Landscape, OutputMode::Vertical),
            Some(vec![Dock::Vertical])
        );
        // Preview first: `Layout::open` puts the vertical canvas beside it.
        assert_eq!(
            layout_for_mode_change(OutputMode::Vertical, OutputMode::Both),
            Some(vec![Dock::Preview, Dock::Vertical])
        );
    }

    /// Applying the mode's docks swaps a lone preview in place (same pane), keeps every other
    /// dock, makes `Both` show both, and a repeat apply (None) leaves a manual close alone.
    #[test]
    fn applying_a_mode_replaces_the_preview_dock_in_place_and_keeps_the_rest() {
        use crate::layout::{Dock, Layout};
        use ferrous_core::{OutputMode, Settings};
        let mut layout = Layout::load(&Settings::default().ui);
        layout.replace_with(&[Dock::Scenes, Dock::Controls, Dock::Vertical]);

        let vertical_pane = layout.find(Dock::Vertical).map(|p| p.node_path());
        let want = layout_for_mode_change(OutputMode::Vertical, OutputMode::Landscape).unwrap();
        set_canvas_layout(&mut layout, &want, 1280.0);
        assert!(layout.is_open(Dock::Preview), "landscape wants the preview");
        assert!(!layout.is_open(Dock::Vertical));
        assert!(layout.is_open(Dock::Scenes) && layout.is_open(Dock::Controls));
        assert_eq!(
            layout.find(Dock::Preview).map(|p| p.node_path()),
            vertical_pane,
            "the preview takes the vertical dock's pane, so nothing else reflows"
        );

        let want = layout_for_mode_change(OutputMode::Landscape, OutputMode::Vertical).unwrap();
        set_canvas_layout(&mut layout, &want, 1280.0);
        assert!(
            layout.is_open(Dock::Vertical),
            "vertical wants the 9:16 dock"
        );
        assert!(!layout.is_open(Dock::Preview));

        let want = layout_for_mode_change(OutputMode::Vertical, OutputMode::Both).unwrap();
        set_canvas_layout(&mut layout, &want, 1280.0);
        assert!(layout.is_open(Dock::Preview) && layout.is_open(Dock::Vertical));

        // The user closes one afterwards; an apply that does not move the mode does not reopen it.
        layout.close(Dock::Vertical);
        assert!(!layout.is_open(Dock::Vertical));
        assert_eq!(
            layout_for_mode_change(OutputMode::Both, OutputMode::Both),
            None
        );
    }

    /// `Both` shares the preview area side by side only when each canvas gets a usable width; a
    /// narrow pane stacks instead of collapsing one to a sliver.
    #[test]
    fn both_is_side_by_side_only_with_room_for_two_canvases() {
        assert!(!both_side_by_side(MIN_CANVAS_PANE_W * 2.0 - 0.1));
        assert!(both_side_by_side(MIN_CANVAS_PANE_W * 2.0));
        assert!(
            !both_side_by_side(400.0),
            "a 200 pt canvas pane is a sliver"
        );
        assert!(both_side_by_side(900.0));
    }

    /// The preview repaint decision covers every cause: a new publication, a UI change, and the
    /// pane appearing/resizing. A reset serial (a compositor reconnect) is just a difference.
    #[test]
    fn a_preview_repaint_needs_a_new_serial_or_a_ui_change() {
        assert!(!needs_preview_repaint(7, 7, false, false), "still picture");
        assert!(
            needs_preview_repaint(7, 8, false, false),
            "a published picture"
        );
        assert!(needs_preview_repaint(7, 7, true, false), "a dirty UI");
        assert!(
            needs_preview_repaint(7, 7, false, true),
            "the pane appeared or resized"
        );
        assert!(
            needs_preview_repaint(9, 1, false, false),
            "a serial reset (device rebuild)"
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

    /// The status bar's rhythm is one function for measuring and painting: 4 pt
    /// between a label and its value, 12 pt between groups with the 4 pt dot
    /// centred in it (4 pt of air either side), nothing before the first group.
    #[test]
    fn status_groups_keep_one_rhythm() {
        let cells = vec![
            StatusCell::label("fps").group(),
            StatusCell::value("60.0".into(), eframe::egui::Color32::WHITE),
            StatusCell::label("render").group(),
            StatusCell::value("0.2 ms".into(), eframe::egui::Color32::WHITE),
        ];
        assert_eq!(status_gap_before(&cells, 0, false), 0.0);
        assert_eq!(status_gap_before(&cells, 1, false), crate::theme::SPACE_XS);
        assert_eq!(
            status_gap_before(&cells, 2, false),
            crate::theme::SPACE_S + crate::theme::SPACE_XS
        );
        // A run that follows another opens with the separator.
        assert_eq!(
            status_gap_before(&cells, 0, true),
            crate::theme::SPACE_S + crate::theme::SPACE_XS
        );
        // The dot (SPACE_XS wide) sits in the middle, so each side keeps
        // (12 - 4) / 2 = 4 pt of clearance.
        let between = status_gap_before(&cells, 2, false);
        assert_eq!(
            (between - crate::theme::SPACE_XS) / 2.0,
            crate::theme::SPACE_XS
        );
        // The whole bar is one face (UI), one size, one baseline: at one size the
        // mono face's cap and x-height are visibly larger, so a mono figure
        // outgrows the word beside it. Nothing in a flowing row needs tabular
        // figures; the mixer and Stats docks keep mono where digits line up.
        let font = crate::theme::font_ui(crate::theme::TYPE_MICRO);
        assert_eq!(font.size, crate::theme::TYPE_MICRO);
        assert_eq!(
            font.family,
            crate::fonts::family(crate::fonts::UI),
            "the bar uses the UI face for labels and figures alike"
        );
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

    /// The status bar drops its advanced groups in two measured steps, and a
    /// non-finite room (an auto-sized row) collapses rather than panicking.
    #[test]
    fn the_status_bar_collapses_in_two_steps() {
        assert_eq!(status_detail(0.0), StatusDetail::Minimal);
        assert_eq!(
            status_detail(STATUS_SESSION_MIN),
            StatusDetail::Minimal,
            "exactly the minimum still collapses"
        );
        assert_eq!(
            status_detail(STATUS_SESSION_MIN + 1.0),
            StatusDetail::Session
        );
        assert_eq!(status_detail(STATUS_FULL_MIN), StatusDetail::Session);
        assert_eq!(status_detail(STATUS_FULL_MIN + 1.0), StatusDetail::Full);
        assert_eq!(status_detail(f32::NAN), StatusDetail::Minimal);
    }

    /// A still scene is not live; a capture is; a nested scene recurses. This is what keeps an
    /// empty/colour/text scene on the 1 Hz floor while a capture keeps the preview's rate.
    #[test]
    fn a_still_scene_is_not_live_but_a_capture_is() {
        use ferrous_core::{Scene, SceneCollection, SourceConfig};

        let mut c = SceneCollection::default();
        let still_scene = c.add_scene("Still");
        c.add_item_to(
            still_scene,
            "bg",
            SourceConfig::Color {
                bgra: [0, 0, 0, 255],
                width: 16,
                height: 16,
            },
        );
        let live_scene = c.add_scene("Live");
        c.add_item_to(
            live_scene,
            "screen",
            SourceConfig::DisplayCapture {
                monitor_index: 0,
                display_id: None,
                capture_cursor: false,
                max_fps: 0,
            },
        );
        let parent_scene = c.add_scene("Parent");
        c.add_item_to(
            parent_scene,
            "nested",
            SourceConfig::Scene {
                name: "Live".to_string(),
            },
        );

        assert!(!scene_can_animate(&c.scenes[still_scene], &c.scenes, 0));
        assert!(scene_can_animate(&c.scenes[live_scene], &c.scenes, 0));
        assert!(scene_can_animate(&c.scenes[parent_scene], &c.scenes, 0));

        let empty = Scene::new("Empty");
        assert!(!scene_can_animate(&empty, std::slice::from_ref(&empty), 0));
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

    /// A still scene publishes no new serial, so 60 frames ask for no repaint at all.
    #[test]
    fn a_static_preview_serial_never_asks_for_a_repaint() {
        for _ in 0..60 {
            assert!(!needs_preview_repaint(42, 42, false, false));
        }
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

    /// A grip of the selected item wins over the body under it, so one press
    /// can never start both gestures.
    #[test]
    fn a_press_on_a_handle_never_starts_a_move() {
        let rect = Rect::from_min_size(pos2(100.0, 100.0), vec2(400.0, 200.0));

        let east =
            canvas_handles::handle_at(rect, 0.0, 1.0, HandleMode::Resize, pos2(500.0, 200.0));
        assert_eq!(east, Some(HandleKind::E));
        assert_eq!(
            press_start(east, Some(42)),
            PressStart::Handle(HandleKind::E)
        );

        let knob = canvas_handles::handle_at(rect, 0.0, 1.0, HandleMode::Resize, pos2(300.0, 78.0));
        assert_eq!(knob, Some(HandleKind::Rotate));
        assert_eq!(
            press_start(knob, Some(42)),
            PressStart::Handle(HandleKind::Rotate)
        );

        // Crop mode turns the same grip into a crop grip, still not a move.
        let crop = canvas_handles::handle_at(rect, 0.0, 1.0, HandleMode::Crop, pos2(500.0, 200.0));
        assert_eq!(crop, Some(HandleKind::E));
        assert_eq!(
            press_start(crop, Some(42)),
            PressStart::Handle(HandleKind::E)
        );

        // Away from every grip the body decides.
        assert_eq!(press_start(None, Some(42)), PressStart::Move(42));
        assert_eq!(press_start(None, None), PressStart::Nothing);
    }

    /// A release only writes when the gesture actually changed something. The
    /// autosave and history compare scene values, so no write also means no
    /// dirty project.
    #[test]
    fn a_sub_pixel_release_writes_nothing() {
        let original = Transform {
            x: 100.0,
            y: 100.0,
            ..Transform::default()
        };

        let mut state = canvas_drag::DragState::new(
            pos2(200.0, 150.0),
            original,
            (200, 100),
            canvas_drag::CanvasKind::Program,
        );
        state.update(pos2(200.4, 150.0), &[], canvas_drag::canvas_threshold(1.0));
        let committed = state.commit().map(|delta| {
            let mut t = original;
            delta.apply(&mut t);
            t
        });
        let mut wrote = false;
        assert!(!write_commit(committed, |_| wrote = true));
        assert!(!wrote, "a sub-pixel release must not write the scene");

        // A real move writes exactly once.
        let mut state = canvas_drag::DragState::new(
            pos2(200.0, 150.0),
            original,
            (200, 100),
            canvas_drag::CanvasKind::Program,
        );
        state.update(pos2(210.0, 150.0), &[], canvas_drag::canvas_threshold(1.0));
        let committed = state.commit().map(|delta| {
            let mut t = original;
            delta.apply(&mut t);
            t
        });
        let mut writes = 0;
        assert!(write_commit(committed, |_| writes += 1));
        assert_eq!(writes, 1);
    }

    fn report(
        status: StopStatus,
        bytes_written: u64,
        drift_ms: Option<f32>,
        error: Option<&str>,
    ) -> StopReport {
        StopReport {
            status,
            bytes_written,
            bytes_piped: 0,
            frames_written: 120,
            elapsed: Duration::from_secs(2),
            drift_ms,
            audio_chunks_dropped: 0,
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn a_clean_stop_says_size_and_drift() {
        let (text, is_error, tip) = stop_summary(
            "recording",
            &report(StopStatus::Stopped, 13_000_000, Some(0.2), None),
        );
        assert!(text.starts_with("recording stopped · "), "{text}");
        assert!(text.contains("12.4 MB"), "{text}");
        assert!(text.contains("drift +0.2 ms"), "{text}");
        assert!(!is_error);
        assert!(tip.contains("120 frames"));
    }

    #[test]
    fn a_video_only_stop_does_not_invent_a_drift() {
        let (text, _, _) = stop_summary(
            "recording",
            &report(StopStatus::Stopped, 1_048_576, None, None),
        );
        assert!(text.contains("no audio, no drift"), "{text}");
    }

    #[test]
    fn a_disk_error_says_it_is_not_retried() {
        let (text, is_error, _) = stop_summary(
            "recording",
            &report(
                StopStatus::StoppedWithError,
                1_048_576,
                None,
                Some("No space left on device"),
            ),
        );
        assert!(text.contains("stopped with error"), "{text}");
        assert!(text.contains("No space left on device"), "{text}");
        assert!(text.ends_with("not retried"), "{text}");
        assert!(is_error);
    }

    #[test]
    fn a_cancelled_start_says_nothing_was_written() {
        let (text, is_error, _) =
            stop_summary("stream", &report(StopStatus::Cancelled, 0, None, None));
        assert_eq!(text, "stream cancelled · nothing written");
        assert!(!is_error);
    }

    #[test]
    fn sizes_use_mb_below_a_gigabyte_and_gb_above() {
        assert_eq!(fmt_bytes(13_000_000), "12.4 MB");
        assert_eq!(fmt_bytes(1_200_000_000), "1.1 GB");
        assert_eq!(fmt_bytes(0), "0.0 MB");
    }
}
