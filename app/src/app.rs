use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, Layout, Pos2, Rect, RichText, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use ferrous_capture::{MonitorInfo, WindowInfo};
use ferrous_core::{
    HotkeyAction, SceneCollection, Settings, SourceConfig, TextAlign, Transform,
    TransitionDirection, TransitionKind,
};
use ferrous_engine::{Engine, EngineEvent};
use parking_lot::{Condvar, Mutex};

use crate::settings_ui::{self, ProbeState, SettingsAction, SettingsWindow, SharedProbe};
use crate::widgets::{self, fmt_duration};
use crate::{fx, theme};

/// GoXLR detection backs off to a slow probe after this many misses in a row (a minute).
const GOXLR_MISSES_BEFORE_BACKOFF: u32 = 20;

/// How often the scene autosave may compare the whole collection (deep `PartialEq`): often enough
/// to notice the last edit quickly, cheap enough to stay off every frame.
const SCENE_COMPARE_INTERVAL: Duration = Duration::from_millis(250);

/// The shortest gap between scene autosaves: a burst of edits is written once, 2 s after the
/// previous write.
const SCENE_SAVE_DEBOUNCE: Duration = Duration::from_secs(2);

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
    /// `ui.max_fps`; 0 = uncapped.
    max_fps: AtomicU32,
    base: Instant,
}

impl FramePace {
    fn new() -> Self {
        Self {
            last: AtomicU64::new(0),
            max_fps: AtomicU32::new(0),
            base: Instant::now(),
        }
    }

    fn set_max_fps(&self, max_fps: u32) {
        self.max_fps.store(max_fps, Ordering::Relaxed);
    }

    fn now_nanos(&self) -> u64 {
        self.base.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
    }

    /// Records the frame that is starting.
    fn present(&self) {
        self.last.store(self.now_nanos(), Ordering::Relaxed);
    }

    /// How long the next frame must still wait to stay within the cap.
    fn remaining(&self) -> Duration {
        let max_fps = self.max_fps.load(Ordering::Relaxed);
        let last = self.last.load(Ordering::Relaxed);
        if max_fps == 0 || last == 0 {
            return Duration::ZERO;
        }
        let frame = Duration::from_secs_f64(1.0 / f64::from(max_fps));
        let elapsed = Duration::from_nanos(self.now_nanos().saturating_sub(last));
        frame.saturating_sub(elapsed)
    }

    /// Wakes the UI as soon as the cap allows (immediately if it has already elapsed).
    fn wake(&self, ctx: &egui::Context) {
        let wait = self.remaining();
        if wait.is_zero() {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(wait);
        }
    }
}

/// Throttles the scene autosave: the deep comparison runs at most 4 times a second, and a write
/// waits 2 s after the previous one.
struct SceneSaveGate {
    last_compare: Instant,
    last_save: Instant,
}

impl SceneSaveGate {
    fn new(now: Instant) -> Self {
        Self {
            last_compare: now,
            last_save: now,
        }
    }

    /// Whether this frame should compare `scenes` with the last written snapshot.
    fn compare_due(&mut self, now: Instant) -> bool {
        if now.saturating_duration_since(self.last_compare) < SCENE_COMPARE_INTERVAL {
            return false;
        }
        self.last_compare = now;
        true
    }

    /// Whether a changed collection may be written now (the 2 s debounce has elapsed).
    fn save_due(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.last_save) >= SCENE_SAVE_DEBOUNCE
    }

    /// A write was scheduled (or an explicit save happened).
    fn saved(&mut self, now: Instant) {
        self.last_save = now;
        self.last_compare = now;
    }
}

/// One scene collection snapshot for the writer thread.
struct SceneSaveJob {
    path: std::path::PathBuf,
    scenes: Arc<SceneCollection>,
    /// Explicit saves and exit fsync before the rename; autosaves only need the atomic rename.
    sync: bool,
}

type SceneWriter = dyn Fn(&SceneSaveJob) + Send + Sync;

#[derive(Default)]
struct SceneSaverState {
    /// The newest snapshot waiting to be written. A newer edit replaces it, so a burst of edits
    /// coalesces into one write instead of growing a queue.
    pending: Option<(u64, SceneSaveJob)>,
    /// The id of the newest job the writer has finished.
    finished: u64,
    closed: bool,
}

/// Writes scene collections on one background thread. The UI thread only clones the collection
/// once when it schedules a write; serialising and the file I/O happen here.
struct SceneSaver {
    state: Arc<(Mutex<SceneSaverState>, Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Id of the newest scheduled job (only touched by the UI thread).
    queued: u64,
    /// Kept for the no-worker fallback; the thread owns a clone.
    writer: Arc<SceneWriter>,
}

impl SceneSaver {
    fn new() -> Self {
        Self::with_writer(Arc::new(write_scene_job))
    }

    fn with_writer(writer: Arc<SceneWriter>) -> Self {
        let state: Arc<(Mutex<SceneSaverState>, Condvar)> = Arc::new(Default::default());
        let thread = {
            let state = state.clone();
            let writer = writer.clone();
            std::thread::Builder::new()
                .name("ferrous-scene-save".into())
                .spawn(move || scene_writer_loop(state, writer))
                .map_err(|e| log::warn!("couldn't start the scene writer: {e}"))
                .ok()
        };
        Self {
            state,
            thread,
            queued: 0,
            writer,
        }
    }

    /// Queues `job`, replacing any older snapshot not yet being written.
    fn schedule(&mut self, job: SceneSaveJob) {
        let id = self.queued + 1;
        self.queued = id;
        let (lock, wake) = &*self.state;
        let mut state = lock.lock();
        if self.thread.is_none() {
            // The worker couldn't start: write here rather than lose the edit.
            state.finished = id;
            drop(state);
            (self.writer)(&job);
            return;
        }
        state.pending = Some((id, job));
        wake.notify_one();
    }

    /// Waits until every scheduled write has finished. Explicit saves and exit use this so a stale
    /// background snapshot can't land after the newest one (or after a rename).
    fn flush(&mut self) {
        let target = self.queued;
        if target == 0 {
            return;
        }
        let (lock, wake) = &*self.state;
        let mut state = lock.lock();
        while state.finished < target {
            if self.thread.as_ref().is_some_and(|t| t.is_finished()) {
                // The worker stopped unexpectedly: write what is still pending here so the last
                // edit isn't lost.
                if let Some((id, job)) = state.pending.take() {
                    state.finished = id;
                    drop(state);
                    (self.writer)(&job);
                }
                break;
            }
            wake.wait_for(&mut state, Duration::from_millis(200));
        }
    }
}

impl Drop for SceneSaver {
    fn drop(&mut self) {
        self.flush();
        {
            let (lock, wake) = &*self.state;
            lock.lock().closed = true;
            wake.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn scene_writer_loop(state: Arc<(Mutex<SceneSaverState>, Condvar)>, writer: Arc<SceneWriter>) {
    let (lock, wake) = &*state;
    loop {
        let (id, job) = {
            let mut state = lock.lock();
            loop {
                if state.closed && state.pending.is_none() {
                    return;
                }
                if let Some(job) = state.pending.take() {
                    break job;
                }
                wake.wait(&mut state);
            }
        };
        // A malformed collection (or a surprising serialiser panic) must not kill the writer.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| writer(&job)));
        let mut state = lock.lock();
        state.finished = state.finished.max(id);
        wake.notify_all();
    }
}

fn write_scene_job(job: &SceneSaveJob) {
    let json = match serde_json::to_string_pretty(job.scenes.as_ref()) {
        Ok(json) => json,
        Err(e) => {
            log::warn!("saving scenes: {e}");
            return;
        }
    };
    let result = if job.sync {
        ferrous_core::paths::write_atomic(&job.path, json, Some("json.bak"))
    } else {
        ferrous_core::paths::write_atomic_unsynced(&job.path, json, Some("json.bak"))
    };
    if let Err(e) = result {
        log::warn!("saving scenes to {}: {e}", job.path.display());
    }
}

#[derive(Default)]
struct GoxlrProbeState {
    requested: bool,
    closed: bool,
}

#[derive(Default)]
struct GoxlrPublished {
    generation: u64,
    result: Option<Option<ferrous_audio::goxlr::GoxlrDevice>>,
}

type GoxlrDetect = dyn Fn() -> Option<ferrous_audio::goxlr::GoxlrDevice> + Send + Sync;

/// Cached Stats-dock channel snapshot: channel name, buffered milliseconds, active.
type MixerStats = Vec<(String, f32, bool)>;

/// Finds GoXLR devices on its own thread. Audio endpoint enumeration can take a while on a busy
/// machine, so the UI only asks for a probe and reads the latest published result.
struct GoxlrProbe {
    state: Arc<(Mutex<GoxlrProbeState>, Condvar)>,
    published: Arc<Mutex<GoxlrPublished>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl GoxlrProbe {
    fn new() -> Self {
        Self::with_detect(Arc::new(ferrous_audio::goxlr::detect))
    }

    fn with_detect(detect: Arc<GoxlrDetect>) -> Self {
        let state = Arc::new((Mutex::new(GoxlrProbeState::default()), Condvar::new()));
        let published = Arc::new(Mutex::new(GoxlrPublished::default()));
        let thread = {
            let state = state.clone();
            let published = published.clone();
            std::thread::Builder::new()
                .name("ferrous-goxlr-probe".into())
                .spawn(move || goxlr_probe_loop(detect, state, published))
                .map_err(|e| log::warn!("couldn't start the GoXLR probe: {e}"))
                .ok()
        };
        Self {
            state,
            published,
            thread,
        }
    }

    /// Asks for a fresh detection. A request made while one is running is coalesced into the next.
    fn request(&self) {
        let (lock, wake) = &*self.state;
        lock.lock().requested = true;
        wake.notify_one();
    }

    /// The newest result, if it is newer than `seen` (generation, plus the device or `None`).
    fn latest_since(&self, seen: u64) -> Option<(u64, Option<ferrous_audio::goxlr::GoxlrDevice>)> {
        let published = self.published.lock();
        if published.generation == seen {
            return None;
        }
        Some((published.generation, published.result.clone().flatten()))
    }
}

impl Drop for GoxlrProbe {
    fn drop(&mut self) {
        {
            let (lock, wake) = &*self.state;
            lock.lock().closed = true;
            wake.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn goxlr_probe_loop(
    detect: Arc<GoxlrDetect>,
    state: Arc<(Mutex<GoxlrProbeState>, Condvar)>,
    published: Arc<Mutex<GoxlrPublished>>,
) {
    let (lock, wake) = &*state;
    loop {
        {
            let mut state = lock.lock();
            loop {
                if state.closed {
                    return;
                }
                if state.requested {
                    state.requested = false;
                    break;
                }
                wake.wait(&mut state);
            }
        }
        let found = detect();
        let mut published = published.lock();
        published.result = Some(found);
        published.generation = published.generation.wrapping_add(1);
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

#[derive(Clone, Copy)]
enum DragMode {
    Move,
    /// One of the eight handles, by its place in the box's frame.
    Handle((f32, f32)),
    Rotate,
}

/// The eight resize/crop handles, in the box's frame (corners, then edges).
const HANDLES: [(f32, f32); 8] = [
    (0.0, 0.0),
    (1.0, 0.0),
    (1.0, 1.0),
    (0.0, 1.0),
    (0.5, 0.0),
    (1.0, 0.5),
    (0.5, 1.0),
    (0.0, 0.5),
];

/// Pointer for a handle: diagonal for corners, straight for edges (by its
/// unrotated direction), or a crosshair while Alt (crop) is held.
fn handle_cursor(h: (f32, f32), crop: bool) -> egui::CursorIcon {
    use egui::CursorIcon::*;
    if crop {
        return Crosshair;
    }
    match h {
        (0.5, _) => ResizeVertical,
        (_, 0.5) => ResizeHorizontal,
        (x, y) if (x == 0.0) == (y == 0.0) => ResizeNwSe,
        _ => ResizeNeSw,
    }
}

struct Drag {
    id: u64,
    mode: DragMode,
    start_pointer: Pos2,
    start: Transform,
    src_size: (u32, u32),
    /// Which canvas the drag started on.
    vert: bool,
}

enum Rename {
    Scene(usize, String),
    Item(u64, String),
}

/// The general hotkeys plus the Soundboard pads' hotkeys, merged only when one of those lists
/// changes (this runs every repaint, not just while a dock is visible).
#[derive(Default)]
struct PadHotkeys {
    base: Vec<ferrous_core::Hotkey>,
    pads: Vec<(String, String)>,
    merged: Vec<ferrous_core::Hotkey>,
    /// Bumped whenever `merged` is rebuilt (for tests and debugging).
    generation: u64,
}

impl PadHotkeys {
    fn refresh(
        &mut self,
        hotkeys: &[ferrous_core::Hotkey],
        pads: &[ferrous_core::SoundPad],
    ) -> &[ferrous_core::Hotkey] {
        let unchanged = self.base.as_slice() == hotkeys
            && self.pads.len() == pads.len()
            && self
                .pads
                .iter()
                .zip(pads)
                .all(|((id, hotkey), p)| id == &p.id && hotkey == &p.hotkey);
        if !unchanged {
            self.generation += 1;
            self.base = hotkeys.to_vec();
            self.pads = pads
                .iter()
                .map(|p| (p.id.clone(), p.hotkey.clone()))
                .collect();
            self.merged = hotkeys.to_vec();
            self.merged.extend(
                pads.iter()
                    .filter(|p| !p.hotkey.trim().is_empty())
                    .map(|p| ferrous_core::Hotkey {
                        keys: p.hotkey.clone(),
                        action: HotkeyAction::PlaySound { pad: p.id.clone() },
                    }),
            );
        }
        &self.merged
    }
}

/// See `FerrousApp::starting`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartKind {
    Record,
    Stream,
    Replay,
}

/// The mixer's display rows: channels in groups, keyed by the channel list and the audio
/// settings that shape it, so they are only rebuilt when one of those changes (not every frame).
#[derive(Default)]
struct MixerCache {
    inputs: Vec<(String, Option<String>)>,
    collapsed: Vec<String>,
    channels: Vec<String>,
    rows: Vec<(Option<String>, Vec<Arc<ferrous_audio::AudioChannel>>)>,
}

impl MixerCache {
    fn matches(&self, channels: &[Arc<ferrous_audio::AudioChannel>], settings: &Settings) -> bool {
        self.inputs.len() == settings.audio.extra_inputs.len()
            && self.collapsed == settings.ui.mixer_collapsed_groups
            && self.channels.len() == channels.len()
            && self
                .channels
                .iter()
                .zip(channels)
                .all(|(id, ch)| id.as_str() == ch.id.as_str())
            && self
                .inputs
                .iter()
                .zip(&settings.audio.extra_inputs)
                .all(|((id, group), e)| id.as_str() == e.id.as_str() && group == &e.group)
    }

    fn rebuild(&mut self, channels: &[Arc<ferrous_audio::AudioChannel>], settings: &Settings) {
        self.inputs = settings
            .audio
            .extra_inputs
            .iter()
            .map(|e| (e.id.clone(), e.group.clone()))
            .collect();
        self.collapsed = settings.ui.mixer_collapsed_groups.clone();
        self.channels = channels.iter().map(|c| c.id.clone()).collect();
        let group_of: HashMap<&str, &str> = settings
            .audio
            .extra_inputs
            .iter()
            .filter_map(|e| e.group.as_deref().map(|g| (e.id.as_str(), g)))
            .collect();
        let mut seen_groups: HashSet<&str> = HashSet::new();
        self.rows = channels
            .iter()
            .filter_map(|ch| match group_of.get(ch.id.as_str()) {
                Some(g) if seen_groups.insert(g) => {
                    let members = channels
                        .iter()
                        .filter(|c| group_of.get(c.id.as_str()) == Some(g))
                        .cloned()
                        .collect();
                    Some((Some((*g).to_string()), members))
                }
                Some(_) => None,
                None => Some((None, vec![ch.clone()])),
            })
            .collect();
    }
}

pub struct FerrousApp {
    pub(crate) engine: Engine,
    pub(crate) settings: Settings,
    /// `settings` as last written to the active profile, so the autosave can skip unchanged writes.
    saved_settings: Option<String>,
    pub(crate) scenes: SceneCollection,
    saved_scenes: Arc<SceneCollection>,
    history: crate::history::History,
    /// Throttles the autosave's deep comparison and its 2 s debounce.
    scene_gate: SceneSaveGate,
    /// Writes scene collections off the UI thread.
    scene_saver: SceneSaver,
    ui_rate: Option<(Instant, u64)>,
    /// The window's FPS cap, shared with the engine's preview frames (see [`FramePace`]).
    pace: Arc<FramePace>,
    /// Whether the Stats/Performance docks are open (the system monitor samples only then).
    sysmon_active: bool,
    /// The restored window size has been checked (a tiny saved size is replaced, once).
    window_checked: bool,
    selected: Option<u64>,
    preview_tex: Option<TextureHandle>,
    preview_serial: u64,
    /// The window's GPU state (eframe's), for showing the compositor's preview texture directly.
    render_state: Option<eframe::egui_wgpu::RenderState>,
    /// The compositor's preview texture registered with egui: (generation, id).
    window_preview: Option<(u64, egui::TextureId)>,
    /// The same for the vertical canvas.
    window_vertical: Option<(u64, egui::TextureId)>,
    settings_win: SettingsWindow,
    probe: SharedProbe,
    toasts: Vec<Toast>,
    /// Finished background jobs that report with a toast: (message, was an error).
    bg_toasts: Vec<std::sync::mpsc::Receiver<(String, bool)>>,
    /// Cached system-monitor snapshot for the Stats/Performance docks (refreshed at the sample rate).
    sysmon_cache: Option<(Instant, ferrous_sysmon::Snapshot)>,
    /// Cached per-source cost map (refreshed at the docks' 4 Hz sample rate).
    perf_cache: Option<(Instant, HashMap<u64, ferrous_engine::SourcePerf>)>,
    /// Rows for the Performance dock, rebuilt only when the cached perf/settings refresh.
    perf_rows_cache: Option<(Instant, Vec<crate::docks::PerfRow>)>,
    /// Mixer channel names/buffer health for the Stats dock, refreshed at its sample rate.
    mixer_stats_cache: Option<(Instant, MixerStats)>,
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
    /// (item id, item name, window title) cached so the title isn't formatted every frame.
    source_projector_title: Option<(u64, String, String)>,
    source_tex: Option<(u64, TextureHandle)>,
    /// A source screenshot waiting for the engine's picture: item and when it was asked for.
    pending_shot: Option<(u64, std::time::Instant)>,
    /// "Resize output (source size)" waiting for confirmation: the new canvas size.
    confirm_resize: Option<(u32, u32)>,
    pending_fit: HashSet<u64>,
    add_source: crate::add_source::State,
    monitors: Vec<MonitorInfo>,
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
    /// General + Soundboard-pad hotkeys, merged only when one of the lists changes.
    pad_hotkeys: PadHotkeys,
    smooth: crate::docks::Smooth,
    setup_dismissed: bool,
    perf_state: crate::docks::PerfState,
    /// Animated meter/fader state per mixer channel.
    strips: HashMap<String, crate::mixer::Strip>,
    /// Mixer display rows, rebuilt only when the channel list or audio settings change.
    mixer_cache: MixerCache,
    /// The modular dock layout (every card is a dock).
    layout: crate::layout::Layout,
    /// Name typed into View → Saved layouts → Save current.
    layout_name: String,
    /// Pixel widths the program and vertical previews were drawn at last
    /// frame (0 = not drawn), and the preview config last sent.
    preview_px: (u32, u32),
    preview_sent: Option<ferrous_engine::PreviewConfig>,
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
    /// The projector window was on screen in its last frame. A minimized or
    /// fully covered projector doesn't need the engine to keep composing.
    projector_shown: bool,
    multiview_open: bool,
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
    /// The background detection thread, and the generation of its result the UI has read.
    goxlr_probe: GoxlrProbe,
    goxlr_seen: u64,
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
        share_window_device(cc, &settings);
        // A saved "use TikTok for the next stream" has to work without opening the dock first.
        let tiktok_enabled = crate::tiktok::saved_enabled();
        // Enumeration happens on the probe thread, so startup never waits for the audio stack.
        let goxlr_probe = GoxlrProbe::new();
        goxlr_probe.request();
        let pace = Arc::new(FramePace::new());
        pace.set_max_fps(settings.ui.max_fps);
        let engine = Engine::start(settings.clone(), scenes.clone());
        {
            // Preview frames wake the UI through the cap instead of immediately (see `FramePace`).
            let ctx = cc.egui_ctx.clone();
            let pace = pace.clone();
            engine.set_frame_notify(Arc::new(move || pace.wake(&ctx)));
        }
        let layout = crate::layout::Layout::load_migrated(&mut settings.ui);
        // Sampling and the GPU pass timings the Stats/Performance docks read follow the docks from
        // the very first frame, including one that was already open when the app was closed. The
        // engine's monitor starts active, so this also pauses it when no dock needs it.
        let sysmon = layout.is_open(crate::layout::Dock::Stats)
            || layout.is_open(crate::layout::Dock::Performance);
        engine.set_system_monitor_active(sysmon);
        let mut app = Self {
            layout,
            layout_name: String::new(),
            preview_px: (0, 0),
            preview_sent: None,
            web_frames: Vec::new(),
            webdocks: Default::default(),
            dock_editor: None,
            strips: HashMap::new(),
            mixer_cache: MixerCache::default(),
            engine,
            saved_scenes: Arc::new(scenes.clone()),
            history: crate::history::History::new(&scenes),
            scene_gate: SceneSaveGate::new(Instant::now()),
            scene_saver: SceneSaver::new(),
            scenes,
            settings,
            saved_settings: None,
            ui_rate: None,
            pace,
            window_checked: false,
            selected: None,
            preview_tex: None,
            preview_serial: 0,
            render_state: cc.wgpu_render_state.clone(),
            window_preview: None,
            window_vertical: None,
            settings_win: SettingsWindow::new(),
            probe,
            toasts: Vec::new(),
            bg_toasts: Vec::new(),
            sysmon_cache: None,
            perf_cache: None,
            perf_rows_cache: None,
            mixer_stats_cache: None,
            update_check: Default::default(),
            drag: None,
            rename: None,
            mixer_rename: None,
            clip_item: None,
            clip_filters: None,
            source_projector: None,
            source_projector_title: None,
            source_tex: None,
            pending_shot: None,
            confirm_resize: None,
            pending_fit: HashSet::new(),
            add_source: Default::default(),
            monitors: ferrous_capture::list_monitors(),
            windows: Vec::new(),
            video_devices: Vec::new(),
            dshow_audio_devices: Vec::new(),
            audio_props: None,
            props_win: None,
            filters_win: None,
            audio_apps: Vec::new(),
            hotkeys: crate::hotkeys::Hotkeys::new(cc.egui_ctx.clone()),
            pad_hotkeys: PadHotkeys::default(),
            smooth: Default::default(),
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
            projector_shown: false,
            multiview_open: false,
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
            tour_step: 0,
            troubleshooting: false,
            troubleshooting_filter: String::new(),
            scale_applied: 1.0,
            pending_place: HashMap::new(),
            goxlr: None,
            goxlr_probe,
            goxlr_seen: 0,
            goxlr_checked: std::time::Instant::now(),
            goxlr_misses: 0,
            // The engine's monitor and timings were set to match the loaded docks above.
            sysmon_active: sysmon,
            pad_editor: None,
            pads_holding: HashSet::new(),
        };
        // TikTok's runtime, HTTP client and keyring handle are only built when something needs
        // them (its dock shown, or a saved "use TikTok"); a saved setting is one such need, so the
        // next stream still creates a room without opening the dock first.
        if tiktok_enabled {
            app.ensure_tiktok(&cc.egui_ctx);
        }
        if app.settings.ui.check_updates {
            app.update_check.start();
        }
        app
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

    /// Help → Save diagnostics: asks where to put the zip, then writes it on a worker thread.
    fn save_diagnostics(&mut self, ctx: &egui::Context) {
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
        // The bundle reads live state, so take owned copies before leaving the UI thread.
        let settings = self.settings.clone();
        let probe = self.probe.lock().clone();
        let monitors = self.monitors.clone();
        let scenes = self.scenes.scenes.clone();
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        let status = self.engine.status();
        let renderer = status.renderer.clone();
        let recording_path = status.recording_path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.bg_toasts.push(rx);
        let ok = format!("Diagnostics saved to {}", path.display());
        let repaint = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("diagnostics".into())
            .spawn(move || {
                let inputs = crate::diagnostics::Inputs {
                    settings: &settings,
                    probe: &probe,
                    monitors: &monitors,
                    scenes: &scenes,
                    renderer: &renderer,
                    fps: status.fps,
                    lagged_frames: status.lagged_frames,
                    recording: status.recording.active,
                    recording_path: recording_path.as_deref(),
                    streaming: status.streaming.active,
                    ffmpeg: &ffmpeg,
                };
                let msg = match crate::diagnostics::save(&inputs, &path) {
                    Ok(()) => (ok, false),
                    Err(e) => (format!("Couldn't save diagnostics: {e}"), true),
                };
                let _ = tx.send(msg);
                repaint.request_repaint();
            });
        if spawned.is_err() {
            self.toast("Couldn't start the diagnostics job.", true);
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
                    SourceConfig::Scene { .. } | SourceConfig::Clone { .. }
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
        if force {
            // An explicit save (rename, collection switch, exit) must be on disk before the
            // caller continues: wait for autosaves still in flight, then write the newest snapshot
            // with fsync.
            if self.scenes != *self.saved_scenes {
                let snapshot = Arc::new(self.scenes.clone());
                self.scene_saver.schedule(SceneSaveJob {
                    path: self.library.collection_path(&self.active.collection),
                    scenes: snapshot.clone(),
                    sync: true,
                });
                self.saved_scenes = snapshot;
            }
            self.scene_saver.flush();
            self.scene_gate.saved(Instant::now());
            return;
        }
        let now = Instant::now();
        // Comparing a whole collection is deep work; do it at 4 Hz, not every frame.
        if !self.scene_gate.compare_due(now) {
            return;
        }
        if self.scenes == *self.saved_scenes || !self.scene_gate.save_due(now) {
            return;
        }
        // Clone once: the writer owns this snapshot while the UI keeps editing `self.scenes`.
        let snapshot = Arc::new(self.scenes.clone());
        self.scene_saver.schedule(SceneSaveJob {
            path: self.library.collection_path(&self.active.collection),
            scenes: snapshot.clone(),
            sync: false,
        });
        self.saved_scenes = snapshot;
        self.scene_gate.saved(now);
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

    fn tick(&mut self, ctx: &egui::Context) {
        // Vertical-only layouts close the main Preview; if the vertical canvas is turned off, bring
        // the main one back so there is always a picture.
        if self.vertical_size().is_none() && !self.layout.is_open(crate::layout::Dock::Preview) {
            self.layout.open(crate::layout::Dock::Preview);
        }
        self.sync_preview_config(ctx);
        self.persist_mixer_state();
        self.poll_starts();
        self.poll_background_toasts();
        for ev in self.engine.drain_events() {
            match ev {
                EngineEvent::Info(m) => self.toast(m, false),
                EngineEvent::Error(m) => self.toast(m, true),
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
        // Cheap (device names only, no stream opened), but it still enumerates every audio device,
        // so it runs on the probe thread: the UI only schedules a probe and reads its latest
        // result. On a machine that has never had a GoXLR (most of them) there's no reason to do
        // that every 3 s forever. After a minute of misses, probe once every 30 s instead — still
        // enough to notice one being plugged in later. A GoXLR that is there, or the Settings
        // window being open (where plugging it in shows up), keeps the fast probe.
        let probe_every = if self.goxlr.is_some()
            || self.settings_win.open
            || self.goxlr_misses < GOXLR_MISSES_BEFORE_BACKOFF
        {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(30)
        };
        if self.goxlr_checked.elapsed() >= probe_every {
            self.goxlr_checked = Instant::now();
            self.goxlr_probe.request();
        }
        if let Some((generation, found)) = self.goxlr_probe.latest_since(self.goxlr_seen) {
            self.goxlr_seen = generation;
            self.goxlr = found;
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
        let has_pad_keys = self
            .settings
            .soundboard
            .pads
            .iter()
            .any(|p| !p.hotkey.trim().is_empty());
        let problems = if has_pad_keys {
            let merged = self
                .pad_hotkeys
                .refresh(&self.settings.hotkeys, &self.settings.soundboard.pads);
            self.hotkeys.sync(merged)
        } else {
            self.hotkeys.sync(&self.settings.hotkeys)
        };
        for problem in problems {
            self.toast(problem, true);
        }
        for (action, pressed) in self.hotkeys.poll_with_release() {
            match (&action, pressed) {
                // Release only matters for Hold-mode pads; `release` is a no-op for anything else
                // currently playing under that id, so this is safe to send unconditionally.
                (HotkeyAction::PlaySound { pad }, false) => self.engine.soundboard().release(pad),
                (_, true) => self.perform(action),
                (_, false) => {}
            }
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
        self.save_scenes_if_changed(false);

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
        }
        if let Some(p) = self.engine.preview() {
            if p.serial != self.preview_serial {
                self.preview_serial = p.serial;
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
        self.engine
            .set_studio_scene(self.studio_mode.then(|| self.edit_index()));
        // The multiview's window can be minimized or covered too; don't ask the engine for
        // scene pictures that nobody can see.
        let multiview_shown =
            viewport_visible(ctx, egui::ViewportId::from_hash_of("ferrous-multiview"));
        self.engine
            .set_multiview(self.multiview_open && multiview_shown);
        self.tick_source_view(ctx);
        let thumbs = if self.multiview_open && multiview_shown {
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
        // New previews, hotkeys, remote commands and input all wake the UI
        // themselves, and docks that animate schedule their own repaints;
        // this slow tick only keeps clocks and status text current.
        ctx.request_repaint_after(Duration::from_millis(250));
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
        if dt >= 300.0 {
            let size = ctx.content_rect().size();
            log::info!(
                "UI redraws: {:.1}/s; window {:.0}x{:.0} points at {:.2}x; fonts atlas {:?}",
                (passes - p0) as f32 / dt,
                size.x,
                size.y,
                ctx.pixels_per_point(),
                ctx.fonts(|f| f.font_image_size())
            );
            self.ui_rate = Some((now, passes));
        }
    }

    // ------------------------------------------------------------- top bar

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add(egui::Image::new(&self.logo).fit_to_exact_size(egui::vec2(20.0, 20.0)));
            ui.label(RichText::new("Ferrous Studio").strong().color(theme::accent()));
            ui.add_space(12.0);
            ui.menu_button("File", |ui| {
                if ui.button("Import from OBS Studio…").clicked() {
                    self.obs_wizard = Some(crate::obs_import::Wizard::open(ui.ctx()));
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
            let simple = self.settings.ui.simple_mode;
            if !simple {
                ui.menu_button("Project", |ui| {
                    ui.menu_button("Profile", |ui| self.library_menu(ui, ferrous_core::library::Kind::Profile));
                    ui.menu_button("Scene collection", |ui| self.library_menu(ui, ferrous_core::library::Kind::Collection));
                });
            }
            if !simple {
            ui.menu_button("View", |ui| {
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
            ui.menu_button("Tools", |ui| {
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
                    if installed && ui.button("Uninstall Virtual Camera…").clicked() {
                        if let Some(d) = &dll {
                            match ferrous_vcam::win::uninstall(d) {
                                Ok(()) => self.toast("Virtual camera removed", false),
                                Err(e) => self.toast(format!("{e:#}"), true),
                            }
                        }
                        ui.close();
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
            ui.menu_button("Help", |ui| {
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
                    self.save_diagnostics(ui.ctx());
                    ui.close();
                }
                ui.separator();
                if ui.button(format!("Check for updates…   (v{})", crate::update::CURRENT)).on_hover_text("Asks GitHub for the latest release.").clicked() {
                    self.update_check.check_now();
                    ui.close();
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Simple / Advanced, always one click away.
                let mut simple_now = self.settings.ui.simple_mode;
                ui.horizontal(|ui| {
                    if ui.selectable_label(!simple_now, "Advanced").on_hover_text("Every panel and menu: studio mode, transitions, filters, stats, more.").clicked() {
                        simple_now = false;
                    }
                    if ui.selectable_label(simple_now, "Simple").on_hover_text("Just scenes, sources, the preview, the mixer and the big buttons.").clicked() {
                        simple_now = true;
                    }
                });
                if simple_now != self.settings.ui.simple_mode {
                    self.set_simple_mode(simple_now);
                }
                let st = self.engine.status();
                if st.streaming.active || st.streaming.reconnecting {
                    let text = if st.streaming.reconnecting && !st.streaming.active {
                        "RECONNECTING".to_string()
                    } else {
                        format!("LIVE {}", fmt_duration(st.streaming.elapsed))
                    };
                    widgets::pill(ui, &text, theme::live());
                }
                if st.recording.active {
                    widgets::pill(ui, &format!("● REC {}", fmt_duration(st.recording.elapsed)), theme::rec());
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let st = self.engine.status();
        ui.horizontal(|ui| {
            let small = |t: String| RichText::new(t).small().color(theme::muted());
            ui.label(small(st.renderer.clone()));
            ui.separator();
            ui.label(small(format!("{:.1} fps", st.fps)));
            ui.separator();
            if !self.settings.ui.simple_mode {
                ui.label(small(format!("render {:.1} ms", st.render_ms)));
                ui.separator();
                ui.label(small(format!("lagged {}", st.lagged_frames)));
            } else if st.lagged_frames > 0 {
                ui.label(
                    RichText::new(format!("{} late frames", st.lagged_frames))
                        .small()
                        .color(theme::warn()),
                );
            }
            for (name, o) in [("stream", &st.streaming), ("rec", &st.recording)] {
                if o.active {
                    ui.separator();
                    let total = (o.frames_written + o.frames_skipped).max(1);
                    let pct = o.frames_skipped as f32 * 100.0 / total as f32;
                    let speed_color = if o.speed > 0.0 && o.speed < 0.97 {
                        theme::warn()
                    } else {
                        theme::muted()
                    };
                    ui.label(small(format!(
                        "{name}: {:.0} kb/s · skipped {} ({pct:.1}%)",
                        o.bitrate_kbps, o.frames_skipped
                    )));
                    ui.label(
                        RichText::new(format!("{:.2}x", o.speed))
                            .small()
                            .color(speed_color),
                    )
                    .on_hover_text(
                        "Encoder speed vs real time. Below 1.0x means the encoder is overloaded.",
                    );
                }
            }
        });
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
                    let r = ui.add_sized([ui.available_width(), 26.0], egui::Button::selectable(current, label));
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
                let add = tb.button(ui, "+", "New scene (empty or from a template)", true);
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
                if tb.button(ui, "−", "Remove scene", can_remove).clicked() {
                    let i = self.edit_index();
                    let name = self.scenes.scenes[i].name.clone();
                    self.scenes.remove_scene(i);
                    self.studio_scene = self.studio_scene.min(self.scenes.scenes.len() - 1);
                    self.toast_undo(format!("Deleted scene “{name}”"));
                }
                if tb.button(ui, "⬆", "Move scene up", at > 0).clicked() {
                    if let Some(to) = self.scenes.move_scene(at, -1) {
                        if self.studio_mode && self.studio_scene == at {
                            self.studio_scene = to;
                        }
                    }
                }
                if tb.button(ui, "⬇", "Move scene down", at + 1 < n).clicked() {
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

    fn sources_dock(&mut self, ui: &mut egui::Ui) {
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Sources");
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
                        let mut open_props = false;
                        let mut menu_action = None;
                        let vertical_on = self.vertical_size().is_some();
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
                        // OBS-style row: name on the left, fixed-size eye and lock
                        // toggles on the right (so they line up in every row whatever
                        // their state), right-click for the source menu.
                        let row = ui.allocate_space(Vec2::new(ui.available_width(), 26.0)).1;
                        let resp =
                            ui.interact(row, egui::Id::new(("source_row", id)), Sense::click());
                        let (row_name, row_visible) = (item.name.clone(), item.visible);
                        resp.widget_info(|| {
                            let mut info = egui::WidgetInfo::selected(
                                egui::Role::Button,
                                true,
                                selected,
                                &row_name,
                            );
                            if !row_visible {
                                info.label = Some(format!("{row_name} (hidden)"));
                            }
                            info
                        });
                        let tint = item.color.map(|c| Color32::from_rgb(c[0], c[1], c[2]));
                        let fill = if selected {
                            Some(theme::accent().linear_multiply(0.35))
                        } else if resp.hovered() {
                            Some(theme::surface())
                        } else {
                            tint.map(|c| c.linear_multiply(0.22))
                        };
                        if let Some(f) = fill {
                            ui.painter().rect_filled(row, 4.0, f);
                        }
                        if resp.has_focus() {
                            ui.painter().rect_stroke(
                                row,
                                4.0,
                                widgets::focus_stroke(),
                                StrokeKind::Inside,
                            );
                        }
                        if resp.clicked() || resp.secondary_clicked() {
                            *selected_slot = Some(id);
                        }
                        if resp.double_clicked() {
                            open_props = true;
                        }
                        // The rows are painted by hand, so keyboard activation is handled here: Enter
                        // selects and opens Properties, Space toggles visibility, and the arrows move
                        // between sources.
                        if resp.has_focus() {
                            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                *selected_slot = Some(id);
                                open_props = true;
                            }
                            if ui.input(|i| i.key_pressed(egui::Key::Space)) {
                                *selected_slot = Some(id);
                                item.visible = !item.visible;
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
                                .max_rect(row.shrink2(Vec2::new(6.0, 0.0)))
                                .layout(Layout::right_to_left(Align::Center)),
                            |ui| {
                                let icon = |ui: &mut egui::Ui,
                                            glyph: &str,
                                            on: bool,
                                            tip: &str|
                                 -> bool {
                                    let text = RichText::new(glyph).color(if on {
                                        theme::text()
                                    } else {
                                        theme::muted().linear_multiply(0.6)
                                    });
                                    ui.add_sized([24.0, 22.0], egui::Button::new(text).frame(false))
                                        .on_hover_text(tip)
                                        .clicked()
                                };
                                // Only the eye is always shown: it is the source's state. The lock and the
                                // vertical toggle appear on the selected or hovered row, or when they are
                                // switched off, so a list of sources stays readable. The right-click menu
                                // also has Show/Hide and Lock.
                                let row_active = selected || resp.hovered();
                                if (row_active || item.locked)
                                    && icon(
                                        ui,
                                        if item.locked { "🔒" } else { "🔓" },
                                        item.locked,
                                        "Lock position",
                                    )
                                {
                                    item.locked = !item.locked;
                                }
                                if icon(ui, "👁", item.visible, "Show / hide") {
                                    item.visible = !item.visible;
                                }
                                if vertical_on {
                                    let vis = vertical_vis
                                        .iter()
                                        .find(|(i, _)| *i == id)
                                        .map(|(_, v)| *v)
                                        .unwrap_or(item.visible);
                                    if (row_active || !vis)
                                        && icon(ui, "📱", vis, "Show / hide on the vertical canvas")
                                    {
                                        toggle_vertical = Some(id);
                                    }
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
                                    let mut text = RichText::new(&item.name);
                                    if !item.visible {
                                        text = text.color(theme::muted());
                                    }
                                    if errored {
                                        text = text.color(theme::warn());
                                    }
                                    ui.add(egui::Label::new(text).truncate().selectable(false));
                                });
                            },
                        );
                        let state = MenuState {
                            visible: item.visible,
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
                        };
                        resp.context_menu(|ui| menu_action = source_menu(ui, state));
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
                            self.source_action(id, a, false);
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
                if tb.button(ui, "+", "Add a source", true).clicked() {
                    self.add_source.open();
                }
                if tb.button(ui, "−", "Remove source", sel.is_some()).clicked() {
                    if let Some(id) = sel {
                        self.source_action(id, SourceAction::Remove, false);
                    }
                }
                if tb.button(ui, "⬆", "Move up", sel.is_some()).clicked() {
                    self.move_selected(1);
                }
                if tb.button(ui, "⬇", "Move down", sel.is_some()).clicked() {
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
                    // New sources follow the size they're shown at (up to the page's own size),
                    // so a page shown small doesn't decode the whole page every frame.
                    auto_size: true,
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
        // Only discovery users need the listener: opening Add Source (to add a Link source) is
        // one of them; it no longer runs on every launch.
        ferrous_link::discovery::start_listening();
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
                // A minimized or fully covered projector shows nothing. Skip the image and
                // the preview request, which would otherwise keep the engine composing.
                let shown = ctx.input(|i| i.viewport().visible().unwrap_or(true));
                self.projector_shown = shown;
                if !shown {
                    return;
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
            self.projector_shown = false;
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
        // The source projector's window can be minimized or fully covered: nothing is
        // watching its picture then, so stop asking the engine for one (dropping the
        // texture in the process). A pending screenshot still needs its picture.
        let projector = self.source_projector.filter(|_| {
            viewport_visible(
                ctx,
                egui::ViewportId::from_hash_of("ferrous-source-projector"),
            )
        });
        let watch = projector.or(self.pending_shot.map(|(id, _)| id));
        self.engine.watch_source(watch);
        let Some(p) = watch.and_then(|_| self.engine.source_view()) else {
            if watch.is_none() && self.source_projector.is_none() {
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
                let ok = format!("Source screenshot saved to {}", path.display());
                self.save_png_in_background(ctx, path, p.width, p.height, p.rgba.clone(), ok);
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
        // The viewport title is rebuilt only when the item or its name changes, not per frame.
        let title = match &self.source_projector_title {
            Some((cached_id, cached_name, title)) if *cached_id == id && cached_name == &name => {
                title.clone()
            }
            _ => {
                let title = format!("Ferrous Studio: {name}");
                self.source_projector_title = Some((id, name.clone(), title.clone()));
                title
            }
        };
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("ferrous-source-projector"),
            egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size([800.0, 450.0])
                .with_min_inner_size([240.0, 135.0]),
            |root, _| {
                let ctx = root.ctx().clone();
                if ctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                // A minimized or fully covered window is not shown: skip its picture.
                let shown = ctx.input(|i| i.viewport().visible().unwrap_or(true));
                if shown {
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
                                        RichText::new("Waiting for the source…")
                                            .color(Color32::GRAY),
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
                }
                if full && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
            },
        );
        if close {
            self.source_projector = None;
        }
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
                let shown = root.ctx().input(|i| i.viewport().visible().unwrap_or(true));
                if !shown {
                    return;
                }
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(8, 8, 10))
                            .inner_margin(8.0),
                    )
                    .show_inside(root, |ui| {
                        let (cw, ch) = self.canvas_size();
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
                                        if let Some(Some((_, tex))) = self.multiview_tex.get(i) {
                                            p.image(
                                                tex.id(),
                                                rect,
                                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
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
                                            format!("{}  {}", i + 1, self.scenes.scenes[i].name),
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
                self.obs_wizard = Some(crate::obs_import::Wizard::open(ui.ctx()));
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
                self.saved_scenes = Arc::new(self.scenes.clone());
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
                t.watch_stream(false);
            }
        }
    }

    fn obs_wizard_window(&mut self, ctx: &egui::Context) {
        use crate::obs_import::{Done, Outcome};
        // The worker parsed OBS's files off the UI thread; save the collections/profile here, on
        // the UI thread, where the library is ours alone.
        let finished = self.obs_wizard.as_mut().and_then(|w| w.take_finished());
        if let Some(done) = finished.filter(|d| !d.cancelled) {
            use ferrous_core::library::Kind;
            let mut results = Vec::new();
            let mut first = None;
            for parsed in done.collections {
                let name = self
                    .library
                    .unique_name(Kind::Collection, &format!("{} (from OBS)", parsed.stem));
                match self.library.save_collection(&name, &parsed.collection) {
                    Ok(()) => {
                        first.get_or_insert(name.clone());
                        results.push(Done::Collection {
                            name,
                            report: parsed.report,
                        });
                    }
                    Err(e) => results.push(Done::Failed {
                        file: parsed.stem,
                        why: e.to_string(),
                    }),
                }
            }
            let mut profile_done = None;
            let mut new_profile = None;
            if let Some(p) = done.profile {
                let name = self
                    .library
                    .unique_name(Kind::Profile, &format!("{} (from OBS)", p.name));
                match self.library.save_profile(&name, &p.settings) {
                    Ok(()) => {
                        new_profile = Some(name.clone());
                        profile_done = Some((name, p.notes));
                    }
                    Err(e) => results.push(Done::Failed {
                        file: format!("profile {}", p.name),
                        why: e.to_string(),
                    }),
                }
            }
            results.extend(done.failures);
            if let Some(w) = &mut self.obs_wizard {
                w.finish(results, profile_done);
            }
            if let Some(name) = first {
                self.switch_library(Kind::Collection, name);
            }
            if let Some(name) = new_profile {
                self.switch_library(Kind::Profile, name);
            }
        }
        let out = self.obs_wizard.as_mut().map(|w| w.ui(ctx));
        match out {
            Some(Outcome::None) | None => {}
            Some(Outcome::Close) => self.obs_wizard = None,
            Some(Outcome::Run {
                collections,
                profile,
            }) => {
                let base = self.settings.clone();
                if let Some(w) = &mut self.obs_wizard {
                    w.start(collections, profile, base, ctx);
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
                            ferrous_tiktok::PanelAction::EndLive if streaming => {
                                self.perform(HotkeyAction::ToggleStreaming)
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
                // The engine samples system stats at 1 Hz and the docks read at up to 4 Hz: keep
                // the snapshot and channel health instead of cloning them on every drawn frame.
                let now = Instant::now();
                let stale = self
                    .mixer_stats_cache
                    .as_ref()
                    .is_none_or(|(t, _)| now.duration_since(*t) >= Duration::from_millis(250));
                if stale {
                    let mixer = self.engine.mixer();
                    let channels = mixer
                        .channels()
                        .iter()
                        .map(|c| (c.name.lock().clone(), c.buffered_ms(), c.active()))
                        .collect();
                    self.mixer_stats_cache = Some((now, channels));
                }
                let (sys_at, sys) = self.dock_system(now);
                let (channels_at, mut channels) = self
                    .mixer_stats_cache
                    .take()
                    .unwrap_or_else(|| (now, Vec::new()));
                let status = self.engine.status();
                let destinations = self.engine.destination_status();
                let record_kbps_setting =
                    match self.settings.effective_record_encoder().rate_control {
                        ferrous_core::RateControl::Cbr | ferrous_core::RateControl::Vbr => {
                            self.settings.effective_record_encoder().bitrate_kbps
                        }
                        _ => 40_000,
                    };
                let mut input = crate::docks::StatsInput {
                    status: &status,
                    sys: &sys,
                    destinations: &destinations,
                    record_kbps_setting,
                    replay_active: self.engine.is_replay_active(),
                    channels,
                    links: self.engine.link_stats(),
                    remote_clients: self.remote.as_ref().map(|r| r.server.client_count()),
                    fps_target: self.settings.video.fps,
                };
                crate::docks::stats_dock(ui, &input, &mut self.settings.ui, &mut self.smooth);
                channels = std::mem::take(&mut input.channels);
                drop(input);
                self.mixer_stats_cache = Some((channels_at, channels));
                self.sysmon_cache = Some((sys_at, sys));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            Dock::Performance => {
                let now = Instant::now();
                let stale = self
                    .perf_cache
                    .as_ref()
                    .is_none_or(|(t, _)| now.duration_since(*t) >= Duration::from_millis(250));
                if stale {
                    self.perf_cache = Some((now, self.engine.perf()));
                    let perf = self.perf_cache.as_ref().map(|(_, p)| p).unwrap();
                    let only_current = self.settings.ui.perf_current_scene_only;
                    let program = self.scenes.current;
                    let edit = self.edit_index();
                    let mut rows = Vec::new();
                    for (si, sc) in self.scenes.scenes.iter().enumerate() {
                        if only_current && si != program && si != edit {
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
                    self.perf_rows_cache = Some((now, rows));
                }
                let (sys_at, sys) = self.dock_system(now);
                let rows = self
                    .perf_rows_cache
                    .take()
                    .map(|(_, rows)| rows)
                    .unwrap_or_default();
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
                self.perf_rows_cache = Some((now, rows));
                self.sysmon_cache = Some((sys_at, sys));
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

    /// The system-monitor snapshot for the docks, refreshed at most 4 times a second. Taken out
    /// of the field so the dock can also borrow the other `self` fields mutably; the caller puts
    /// it back afterwards.
    fn dock_system(&mut self, now: Instant) -> (Instant, ferrous_sysmon::Snapshot) {
        match self.sysmon_cache.take() {
            Some((t, snapshot)) if now.duration_since(t) < Duration::from_millis(250) => {
                (t, snapshot)
            }
            _ => (now, self.engine.system()),
        }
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

    /// Shows the toast for background work (diagnostics, screenshots) that just finished.
    fn poll_background_toasts(&mut self) {
        let mut done = Vec::new();
        self.bg_toasts.retain(|rx| match rx.try_recv() {
            Ok(msg) => {
                done.push(msg);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
        for (msg, error) in done {
            self.toast(msg, error);
        }
    }

    /// Encodes and writes a PNG on a worker thread; the toast is shown when it finishes.
    fn save_png_in_background(
        &mut self,
        ctx: &egui::Context,
        path: std::path::PathBuf,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        ok: String,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.bg_toasts.push(rx);
        let repaint = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("screenshot".into())
            .spawn(move || {
                let msg =
                    match image::RgbaImage::from_raw(width, height, rgba).map(|i| i.save(&path)) {
                        Some(Ok(())) => (ok, false),
                        Some(Err(e)) => (format!("Couldn't save the screenshot: {e}"), true),
                        None => ("Couldn't save the screenshot".to_string(), true),
                    };
                let _ = tx.send(msg);
                repaint.request_repaint();
            });
        if spawned.is_err() {
            self.toast("Couldn't start the screenshot.", true);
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

    fn controls_dock(&mut self, ui: &mut egui::Ui) {
        if self.settings.ui.simple_mode {
            return self.simple_controls(ui);
        }
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Two primary buttons, Settings/Recordings, then one collapsed "More" row for replay,
            // the virtual camera and Studio Mode. The dock no longer has to fit seven rows, so the
            // buttons keep their size on small windows.
            let gap = ui.spacing().item_spacing.y;
            let full = 2.0 * 40.0 + 28.0 + 20.0 + 22.0 + 5.0 * gap + 12.0;
            self.controls_compact = ui.available_height() < full;
            let action_h = if self.controls_compact { 32.0 } else { 40.0 };
            ui.horizontal(|ui| {
                widgets::dock_title(ui, "Controls");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("📁").on_hover_text("Recordings: open the folder").clicked() {
                        open_folder(&self.settings.record.folder);
                    }
                    if ui.small_button("⚙").on_hover_text("Settings").clicked() {
                        self.settings_win.open_with(&self.settings, &self.scenes);
                    }
                });
            });
            let recording = self.engine.is_recording();
            let label = if self.is_starting(StartKind::Record) {
                "Starting…"
            } else if recording {
                "Stop Recording"
            } else {
                "Start Recording"
            };
            if widgets::action_button_h(ui, label, recording, action_h).clicked() {
                self.request_start(crate::preflight::Kind::Record);
            }
            let streaming = self.engine.is_streaming();
            let label = if self.is_starting(StartKind::Stream) {
                "Starting…"
            } else if streaming {
                "Stop Streaming"
            } else {
                "Start Streaming"
            };
            if widgets::action_button_h(ui, label, streaming, action_h).clicked() {
                self.request_start(crate::preflight::Kind::Stream);
            }
            self.settings_and_recordings(ui);
            // Keep the secondary controls visible whenever one of them is running, so Stop is never
            // hidden behind a collapsed row.
            let secondary_active = self.engine.is_replay_active() || self.engine.virtual_camera_status().is_some() || self.studio_mode;
            let mut more = egui::CollapsingHeader::new(RichText::new("More").small().color(theme::muted())).id_salt("controls_more");
            if secondary_active {
                more = more.open(Some(true));
            }
            more.show(ui, |ui| {
                self.replay_and_vcam(ui);
                let label = if self.studio_mode { "Exit Studio Mode" } else { "Studio Mode" };
                let row_h = if self.controls_compact { 24.0 } else { 28.0 };
                if ui
                    .add_sized([ui.available_width(), row_h], egui::Button::selectable(self.studio_mode, label))
                    .on_hover_text("Edit the next scene privately in a second preview, then push it live with Transition.")
                    .clicked()
                {
                    self.studio_mode = !self.studio_mode;
                    self.studio_scene = self.scenes.current;
                    self.selected = None;
                }
            });
        });
    }

    /// The Simple layout's controls: two big buttons and little else.
    fn simple_controls(&mut self, ui: &mut egui::Ui) {
        use crate::preflight::Kind as Start;
        use StartKind as Start2;
        self.controls_compact = false;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Controls");
            let big = |ui: &mut egui::Ui, text: &str, active: bool| -> egui::Response {
                let base = if active {
                    theme::live()
                } else {
                    theme::accent().linear_multiply(0.75)
                };
                ui.add_sized(
                    [ui.available_width(), 52.0],
                    egui::Button::new(
                        RichText::new(text)
                            .size(18.0)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(base)
                    .corner_radius(10),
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
            ui.add_space(6.0);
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
            ui.add_space(8.0);
            self.settings_and_recordings(ui);
            egui::CollapsingHeader::new(RichText::new("More").small().color(theme::muted()))
                .id_salt("simple_more")
                .show(ui, |ui| {
                    self.replay_and_vcam(ui);
                });
        });
    }

    /// Settings and Recordings, sharing the row evenly so they stay centred at any dock width (and
    /// stacking when it is too narrow for both labels).
    fn settings_and_recordings(&mut self, ui: &mut egui::Ui) {
        let full = ui.available_width();
        let gap = ui.spacing().item_spacing.x;
        let (settings, recordings) = if full >= 220.0 {
            let w = (full - gap) / 2.0;
            ui.horizontal(|ui| {
                (
                    ui.add_sized([w, 28.0], egui::Button::new("⚙ Settings"))
                        .clicked(),
                    ui.add_sized([w, 28.0], egui::Button::new("📁 Recordings"))
                        .clicked(),
                )
            })
            .inner
        } else {
            (
                ui.add_sized([full, 28.0], egui::Button::new("⚙ Settings"))
                    .clicked(),
                ui.add_sized([full, 28.0], egui::Button::new("📁 Recordings"))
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

    /// Instant replay and the virtual camera.
    fn replay_and_vcam(&mut self, ui: &mut egui::Ui) {
        let row_h = if self.controls_compact { 24.0 } else { 28.0 };
        let replay = self.engine.is_replay_active();
        // Side by side when both labels fit, stacked full-width when the
        // dock is narrow (a fixed minimum width ran past the dock edge).
        let label = if self.is_starting(StartKind::Replay) {
            "Starting…"
        } else if replay {
            "Stop Replay Buffer"
        } else {
            "Start Replay Buffer"
        };
        let (mut toggle, mut save) = (false, false);
        let full = ui.available_width();
        if full >= 300.0 {
            ui.horizontal(|ui| {
                let w = (full - ui.spacing().item_spacing.x) / 2.0;
                toggle = ui.add_sized([w, row_h], egui::Button::selectable(replay, label)).on_hover_text("Keeps the last few seconds in memory so you can save a replay after something happens.").clicked();
                save = ui.add_enabled_ui(replay, |ui| ui.add_sized([w, row_h], egui::Button::new("💾 Save Replay")).on_hover_text("Saves the last stretch of the replay buffer to a file. Available while the buffer is running.")).inner.clicked();
            });
        } else {
            toggle = ui.add_sized([full, row_h], egui::Button::selectable(replay, label)).on_hover_text("Keeps the last few seconds in memory so you can save a replay after something happens.").clicked();
            save = ui.add_enabled_ui(replay, |ui| ui.add_sized([full, row_h], egui::Button::new("💾 Save Replay")).on_hover_text("Saves the last stretch of the replay buffer to a file. Available while the buffer is running.")).inner.clicked();
        }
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
        let r = ui.add_sized([ui.available_width(), row_h], egui::Button::selectable(vcam.is_some(), label)).on_hover_text(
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
        // row. A channel not in any group is always shown on its own. Rows are cached: rebuilding
        // them means walking every channel and cloning its group on each draw otherwise.
        if !self.mixer_cache.matches(&channels, &self.settings) {
            self.mixer_cache.rebuild(&channels, &self.settings);
        }
        let collapsed_groups = self.settings.ui.mixer_collapsed_groups.clone();
        let rows = std::mem::take(&mut self.mixer_cache.rows);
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
        let mut animating = false;
        for ch in &channels {
            let st = self.strips.entry(ch.id.clone()).or_default();
            st.tick(ch.levels.take(), ch.volume());
            animating |= st.animating(ch.volume());
        }
        self.strips
            .retain(|id, _| channels.iter().any(|c| &c.id == id));
        // Behind a game (or minimised) the meters are only glanced at, and every repaint redraws the
        // whole window out of the game's GPU time: slow them right down.
        let (minimised, inactive) = ui.ctx().input(|i| {
            (
                i.viewport().minimized.unwrap_or(false),
                i.viewport().focused == Some(false),
            )
        });
        let every = if minimised {
            500
        } else if inactive {
            if animating {
                50
            } else {
                250
            }
        } else if animating {
            // ~60 fps while meters or faders move; an unthrottled repaint
            // spins as fast as the GPU allows when vsync is off.
            16
        } else {
            100
        };
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(every));
        let vertical = self.settings.ui.mixer_vertical;
        let mut set_volume: Vec<(String, f32)> = Vec::new();
        let mut open_props = None;
        // Each channel's monitoring, for its quick toggle (🎧), comes from the live channel.
        let mut toggle_monitor: Option<String> = None;
        let mut toggle_layout = false;
        let mut toggle_group: Option<String> = None;
        let mut start_rename: Option<String> = None;
        theme::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::dock_title(ui, "Audio Mixer");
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
                egui::ScrollArea::horizontal().show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        let h = ui.available_height().max(240.0);
                        for (group, members) in &rows {
                            if let Some(name) = group {
                                let collapsed = collapsed_groups.iter().any(|g| g == name);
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
                                let (rect, resp) = ui
                                    .allocate_exact_size(Vec2::new(86.0, h), egui::Sense::click());
                                resp.context_menu(|ui| {
                                    strip_menu(
                                        ui,
                                        ch,
                                        &mut set_volume,
                                        &mut open_props,
                                        &mut toggle_layout,
                                        &mut start_rename,
                                    )
                                });
                                let mute_t = ui.ctx().animate_bool_with_time(
                                    egui::Id::new(("mute", &ch.id)),
                                    ch.muted(),
                                    0.2,
                                );
                                let p = ui.painter_at(rect);
                                p.rect_filled(
                                    rect.shrink(1.0),
                                    6,
                                    theme::surface().linear_multiply(0.35),
                                );
                                let name = ch.name.lock().clone();
                                p.text(
                                    rect.center_top() + Vec2::new(0.0, 10.0),
                                    Align2::CENTER_CENTER,
                                    &name,
                                    egui::FontId::proportional(11.5),
                                    theme::text(),
                                );
                                p.text(
                                    rect.center_top() + Vec2::new(0.0, 25.0),
                                    Align2::CENTER_CENTER,
                                    mixer::fmt_db(ch.volume()),
                                    egui::FontId::proportional(9.5),
                                    if ch.active() {
                                        theme::muted()
                                    } else {
                                        theme::muted().linear_multiply(0.5)
                                    },
                                );
                                let body = Rect::from_min_max(
                                    rect.min + Vec2::new(8.0, 36.0),
                                    rect.max - Vec2::new(8.0, 34.0),
                                );
                                let meter_rect =
                                    Rect::from_min_size(body.min, Vec2::new(34.0, body.height()));
                                let fader_rect = Rect::from_min_max(
                                    Pos2::new(meter_rect.right() + 6.0, body.top() + 9.0),
                                    Pos2::new(body.right(), body.bottom()),
                                );
                                mixer::meter(ui, meter_rect, st, true, mute_t, ch.active());
                                let f = mixer::fader(
                                    ui,
                                    fader_rect,
                                    egui::Id::new(("fader", &ch.id)),
                                    st,
                                    ch.volume(),
                                    true,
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
                                let btn_row = Rect::from_min_max(
                                    Pos2::new(rect.left() + 6.0, rect.bottom() - 30.0),
                                    Pos2::new(rect.right() - 6.0, rect.bottom() - 6.0),
                                );
                                ui.scope_builder(egui::UiBuilder::new().max_rect(btn_row), |ui| {
                                    ui.horizontal_centered(|ui| {
                                        ui.spacing_mut().item_spacing.x = 3.0;
                                        if mute_button(ui, ch.muted(), mute_t).clicked() {
                                            ch.set_muted(!ch.muted());
                                        }
                                        if monitor_button(ui, ch.monitor() as u8).clicked() {
                                            toggle_monitor = Some(ch.id.clone());
                                        }
                                        if icon_button(ui, "⚙", false)
                                            .on_hover_text("Filters, tracks, monitoring")
                                            .clicked()
                                        {
                                            open_props = Some(ch.id.clone());
                                        }
                                    });
                                });
                                ui.add_space(4.0);
                            }
                        }
                    });
                });
            } else {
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
                                    if monitor_button(ui, ch.monitor() as u8).clicked() {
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
                                            r.on_hover_ui(|ui| {
                                                ui.label(format!("{name}: no device"));
                                            });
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
        self.mixer_cache.rows = rows;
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
            let current = channels
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.monitor() as u8)
                .unwrap_or(0);
            let next = if current == 0 { 2 } else { 0 };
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
        // Only the lists the selected source type actually shows are cloned: enumerating (and
        // copying) every monitor, window and device for every source on every frame was wasted.
        let (want_monitors, want_windows, want_devices, want_apps, want_scenes, want_clones) = self
            .scenes
            .scenes
            .iter()
            .flat_map(|s| &s.items)
            .find(|i| i.id == id)
            .map(|i| match &i.source {
                SourceConfig::DisplayCapture { .. } => (true, false, false, false, false, false),
                SourceConfig::WindowCapture { .. } | SourceConfig::GameCapture { .. } => {
                    (false, true, false, false, false, false)
                }
                SourceConfig::VideoDevice { .. } => (false, false, true, false, false, false),
                SourceConfig::ApplicationAudio { .. } => (false, false, false, true, false, false),
                SourceConfig::Scene { .. } => (false, false, false, false, true, false),
                SourceConfig::Clone { .. } => (false, false, false, false, false, true),
                _ => (false, false, false, false, false, false),
            })
            .unwrap_or((false, false, false, false, false, false));
        let audio_apps = if want_apps {
            self.audio_apps.clone()
        } else {
            Vec::new()
        };
        let scene_names: Vec<String> = if want_scenes {
            let own = self.edit_scene().name.clone();
            self.scenes
                .scenes
                .iter()
                .map(|s| s.name.clone())
                .filter(|n| *n != own)
                .collect()
        } else {
            Vec::new()
        };
        let clone_targets: Vec<(u64, String)> = if want_clones {
            self.clonable_items()
                .into_iter()
                .filter(|(i, _)| *i != id)
                .collect()
        } else {
            Vec::new()
        };
        let video_devices = if want_devices {
            self.video_devices.clone()
        } else {
            Vec::new()
        };
        let dshow_audio = if want_devices {
            self.dshow_audio_devices.clone()
        } else {
            Vec::new()
        };
        let monitors = if want_monitors {
            self.monitors.clone()
        } else {
            Vec::new()
        };
        let windows = if want_windows {
            self.windows.clone()
        } else {
            Vec::new()
        };
        let live_chain = self.engine.mixer().channel(&format!("source-{id}"));
        let Some(item) = self.item_mut(id) else {
            return;
        };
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
                    SourceConfig::DisplayCapture { monitor_index, capture_cursor, max_fps } => {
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
                        capture_limit_ui(ui, max_fps);
                    }
                    SourceConfig::WindowCapture { title_contains, capture_cursor, max_fps } => {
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
                    SourceConfig::VideoDevice { device, resolution, fps, audio_device } => {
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
                        // The sender picker needs discovery; start it the first time this is shown.
                        ferrous_link::discovery::start_listening();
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
                    SourceConfig::Browser { url, width, height, fps, css, auto_size } => {
                        ui.add(egui::TextEdit::singleline(url).hint_text("https://…").desired_width(f32::INFINITY));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Page size").small().color(theme::muted()));
                            ui.add(egui::DragValue::new(width).range(16..=3840));
                            ui.label("×");
                            ui.add(egui::DragValue::new(height).range(16..=2160));
                            ui.add(egui::DragValue::new(fps).range(1..=60).suffix(" fps"));
                        });
                        ui.checkbox(auto_size, "Capture at the size it's shown on screen");
                        ui.label(RichText::new(if *auto_size {
                            "The page keeps this layout size; only the captured picture follows the item on the canvas. Shrinking the item costs less with no visible change, and resizing it updates live without reloading the page."
                        } else {
                            "The page is captured at its full page size. Turn this on to capture only what the item shows; a large page shown small costs much less."
                        }).small().color(theme::muted()));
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

        if vertical_was_off && self.settings.video.vertical.is_some() {
            self.layout.open(crate::layout::Dock::Vertical);
        }
    }

    /// Every card is a dock: drag a tab to snap it beside, above, below or
    /// into another dock, or out of the window to float it.
    fn dock_area(&mut self, ui: &mut egui::Ui) {
        let style = crate::layout::style(ui.style().as_ref());
        let locked = self.settings.ui.lock_layout || self.settings.ui.simple_mode;
        let mates = self.layout.mates();
        let mut tree = std::mem::replace(
            &mut self.layout.tree,
            egui_stack::DockState::new(Vec::new()),
        );
        // A tile holding one dock shows no tab bar, just a small title in its corner (the strip it
        // sits in is the drag handle); a tile holding several keeps its tabs to switch between.
        let mut solo = std::collections::HashSet::new();
        for (_, leaf) in tree.iter_leaves_mut() {
            let one = leaf.tabs.len() == 1;
            leaf.tab_bar_hidden = one;
            if one {
                solo.insert(leaf.tabs[0]);
            }
        }
        let mut viewer = DockViewer {
            app: self,
            mates,
            closed: Vec::new(),
            locked,
            solo,
            close: Vec::new(),
        };
        egui_stack::DockArea::new(&mut tree)
            .id(egui::Id::new("ember_docks"))
            .style(style)
            .hidable_tab_bars(true)
            .tab_context_menus(false)
            .draggable_tabs(!locked)
            .show_close_buttons(!locked)
            .show_leaf_close_all_buttons(false)
            .show_leaf_collapse_buttons(false)
            .show_window_collapse_buttons(false)
            .show_inside(ui, &mut viewer);
        let closed = std::mem::take(&mut viewer.closed);
        let close = std::mem::take(&mut viewer.close);
        self.layout.tree = tree;
        for (d, mate) in closed {
            if let Some(m) = mate {
                self.layout.set_anchor(d, m);
            }
        }
        // Closed from a corner title's ✕ (tiles without a tab bar).
        for d in close {
            self.layout.close(d);
        }
        self.layout.ensure_preview();
        // `DockArea` changes the tree in place (tab drags and drops, splits, tab switches,
        // floating-window moves), outside the `Layout` helpers. Rather than diff the whole tree,
        // any input event this frame may have done so: mark it, so the layout is re-serialised
        // only on frames the user actually interacted with.
        if ui.input(|i| !i.events.is_empty()) {
            self.layout.mark_dirty();
        }
        self.layout.store(&mut self.settings.ui);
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
                let full = ui.available_rect_before_wrap().shrink(4.0);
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
        let full = ui.available_rect_before_wrap().shrink(4.0);
        if !self.studio_mode {
            self.preview(ui, full);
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
        let painter = ui.painter_at(rect.expand(4.0));
        painter.rect_filled(rect, 0, Color32::BLACK);
        self.note_preview_drawn(ui, rect, false);
        if !self.settings.ui.preview_enabled {
            self.preview_disabled_overlay(ui, rect);
        } else if let Some(id) = self.program_texture() {
            painter.image(
                id,
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        painter.rect_stroke(
            rect,
            0,
            Stroke::new(1.5, theme::live()),
            StrokeKind::Outside,
        );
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
        // It just became visible: apply that next frame rather than waiting
        // for the slow UI tick, since no preview frames are coming to wake us.
        if self.preview_sent.is_some_and(|c| !c.enabled) && self.settings.ui.preview_enabled {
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

    /// Tells the engine what preview the UI will actually show: none while
    /// disabled, minimised or with no preview dock on screen; otherwise at
    /// the size it was drawn last frame and at the chosen rate.
    fn sync_preview_config(&mut self, ctx: &egui::Context) {
        let (minimised, inactive) = ctx.input(|i| {
            (
                i.viewport().minimized.unwrap_or(false),
                i.viewport().focused == Some(false),
            )
        });
        let (main_px, vert_px) = std::mem::take(&mut self.preview_px);
        let (cw, _) = self.canvas_size();
        let vw = self.vertical_size().map(|(w, _)| w).unwrap_or(1080.0);
        // An open projector only counts while its window is on screen (not minimized or
        // covered); its frame skips asking for a picture otherwise.
        let projector = self.projector_open && self.projector_shown;
        // Rounded up to 64 px so resizing a dock doesn't change it every frame.
        let fit =
            |px: u32, max: f32| -> u32 { (px.div_ceil(64) * 64).clamp(160, (max as u32).max(160)) };
        let cfg = ferrous_engine::PreviewConfig {
            enabled: self.settings.ui.preview_enabled
                && (!minimised || projector)
                && (main_px > 0 || vert_px > 0 || projector),
            // Nothing on screen shows the main canvas (its Preview dock closed, vertical-only): don't
            // draw its preview at all.
            main: main_px > 0 || projector,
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
        // Interact over the whole pane so handles that stick out past the
        // canvas (the rotation knob of an item at the top edge) still work.
        ui.allocate_rect(rect, Sense::hover());
        let resp = ui.interact(
            avail.intersect(ui.clip_rect()),
            ui.id().with(("canvas", vert)),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(avail);

        painter.rect_filled(rect, 0, Color32::BLACK);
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
            painter.image(
                tex,
                rect,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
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
            rect,
            0,
            Stroke::new(1.0, theme::border()),
            StrokeKind::Outside,
        );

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

        let handle_size = 10.0;
        let rot_arm = 26.0; // screen px from the top edge to the rotation knob
                            // Screen positions of the selected item's resize and rotate handles.
                            // Screen positions of the eight handles, the top-middle point and the
                            // rotation knob above it.
        let handles = |t: &Transform, src: (u32, u32)| -> ([Pos2; 8], Pos2, Pos2) {
            let pts = HANDLES.map(|(fx, fy)| {
                let (x, y) = t.point(src.0, src.1, fx, fy);
                to_screen(x, y)
            });
            let top_mid = pts[4];
            let (c, s) = t.rotation_cs();
            // "Up" in the box's frame is (0,-1) rotated: (s, -c).
            let knob = top_mid + Vec2::new(s, -c) * rot_arm;
            (pts, top_mid, knob)
        };
        let handle_at = |t: &Transform, src: (u32, u32), p: Pos2| -> Option<(f32, f32)> {
            let (pts, ..) = handles(t, src);
            HANDLES
                .iter()
                .zip(pts)
                .find(|(_, hp)| (p - *hp).length() <= handle_size)
                .map(|(h, _)| *h)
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
                let mut started = false;
                if let Some((id, locked, src, t)) = selected_item.filter(|(id, _, src, t)| {
                    // The handles stick out past the selected source's edge. When the press is on a
                    // different source that lies outside the selected one, it belongs to that source,
                    // not to a handle (otherwise close-together sources can't be told apart).
                    t.contains(src.0, src.1, cp.x, cp.y) || hit(cp).is_none_or(|o| o.0 == *id)
                }) {
                    let (_, _, knob) = handles(&t, src);
                    if !locked && (p - knob).length() <= handle_size {
                        self.drag = Some(Drag {
                            id,
                            mode: DragMode::Rotate,
                            start_pointer: cp,
                            start: t,
                            src_size: src,
                            vert,
                        });
                        started = true;
                    } else if let Some(h) = handle_at(&t, src, p).filter(|_| !locked) {
                        self.drag = Some(Drag {
                            id,
                            mode: DragMode::Handle(h),
                            start_pointer: cp,
                            start: t,
                            src_size: src,
                            vert,
                        });
                        started = true;
                    }
                }
                if !started {
                    if let Some(it) = hit(cp) {
                        self.selected = Some(it.0);
                        if !it.1 {
                            self.drag = Some(Drag {
                                id: it.0,
                                mode: DragMode::Move,
                                start_pointer: cp,
                                start: it.3,
                                src_size: it.2,
                                vert,
                            });
                        }
                    }
                }
            }
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let on_knob = selected_item.is_some_and(|(id, _, src, t)| {
                    (p - handles(&t, src).2).length() <= handle_size
                        && (t.contains(src.0, src.1, to_canvas(p).x, to_canvas(p).y)
                            || hit(to_canvas(p)).is_none_or(|o| o.0 == id))
                });
                if !on_knob {
                    self.selected = hit(to_canvas(p)).map(|i| i.0);
                }
            }
        }
        if let (Some(drag), Some(p)) = (
            self.drag.as_ref().filter(|d| d.vert == vert),
            resp.interact_pointer_pos(),
        ) {
            let cp = to_canvas(p);
            let d = cp - drag.start_pointer;
            let (id, mode, start, src) = (drag.id, drag.mode, drag.start, drag.src_size);
            let (snap, shift) = ui.input(|i| (!i.modifiers.alt, i.modifiers.shift));
            self.set_layout(vert, id, src, |tf| {
                match mode {
                    DragMode::Move => {
                        // Snap the (rotated) box's bounds to the canvas edges
                        // and centre; hold Alt to disable.
                        let (bx0, by0, bx1, by1) = start.bounds(src.0, src.1);
                        let (bw, bh) = (bx1 - bx0, by1 - by0);
                        let mut nx = bx0 + d.x;
                        let mut ny = by0 + d.y;
                        if snap {
                            let tol = 12.0;
                            for target in [0.0, cw - bw, (cw - bw) / 2.0] {
                                if (nx - target).abs() < tol {
                                    nx = target;
                                }
                            }
                            for target in [0.0, ch - bh, (ch - bh) / 2.0] {
                                if (ny - target).abs() < tol {
                                    ny = target;
                                }
                            }
                        }
                        tf.x = (start.x + nx - bx0).round();
                        tf.y = (start.y + ny - by0).round();
                    }
                    DragMode::Handle(h) => {
                        // Corners keep the shape (Shift: free), edges stretch,
                        // Alt crops instead; the opposite side stays put.
                        let how = if !snap {
                            ferrous_core::HandleDrag::Crop
                        } else {
                            ferrous_core::HandleDrag::Scale { free: shift }
                        };
                        *tf = start.drag_handle(src.0, src.1, h, (d.x, d.y), how);
                    }
                    DragMode::Rotate => {
                        let (cx, cy) = start.center(src.0, src.1);
                        let a = (cp.y - cy).atan2(cp.x - cx).to_degrees() + 90.0;
                        let mut deg = a.rem_euclid(360.0);
                        if shift {
                            deg = (deg / 15.0).round() * 15.0;
                        } else if snap {
                            // Gentle detents at the right angles.
                            for r in [0.0, 90.0, 180.0, 270.0, 360.0] {
                                if (deg - r).abs() < 3.0 {
                                    deg = r;
                                }
                            }
                        }
                        tf.rotation = if deg >= 359.95 {
                            0.0
                        } else {
                            (deg * 10.0).round() / 10.0
                        };
                    }
                }
            });
        }
        if resp.drag_stopped() && self.drag.as_ref().is_some_and(|d| d.vert == vert) {
            self.drag = None;
        }

        // Selection outline, resize handle and rotation knob.
        if let Some((t, src, locked)) = self.selected.and_then(|id| {
            self.edit_scene()
                .items
                .iter()
                .find(|i| i.id == id)
                .and_then(|i| {
                    let ((w, h), _) = self.engine.source_info(id)?;
                    let (t, _) = self.layout_of(vert, i, (w, h));
                    Some((t, (w, h), i.locked))
                })
        }) {
            let color = theme::accent();
            // A locked source shows no outline at all (as in OBS): it's out of the way until unlocked.
            if !locked {
                let k = t.corners(src.0, src.1).map(|(x, y)| to_screen(x, y));
                painter.add(egui::Shape::closed_line(
                    k.to_vec(),
                    Stroke::new(1.5, color),
                ));
            }
            if !locked {
                let (pts, top_mid, knob) = handles(&t, src);
                for hp in pts {
                    let r = Rect::from_center_size(hp, Vec2::splat(handle_size - 2.0));
                    painter.rect_filled(r, CornerRadius::same(2), color);
                    painter.rect_stroke(
                        r,
                        CornerRadius::same(2),
                        Stroke::new(1.0, theme::bg()),
                        StrokeKind::Outside,
                    );
                }
                let alt = ui.input(|i| i.modifiers.alt);
                let active = self.drag.as_ref().and_then(|d| {
                    if let DragMode::Handle(h) = d.mode {
                        Some(h)
                    } else {
                        None
                    }
                });
                if let Some(h) =
                    active.or_else(|| resp.hover_pos().and_then(|p| handle_at(&t, src, p)))
                {
                    ui.ctx().set_cursor_icon(handle_cursor(h, alt));
                }
                painter.line_segment([top_mid, knob], Stroke::new(1.0, color));
                let hot = resp
                    .hover_pos()
                    .is_some_and(|p| (p - knob).length() <= handle_size)
                    || self
                        .drag
                        .as_ref()
                        .is_some_and(|d| matches!(d.mode, DragMode::Rotate));
                painter.circle_filled(knob, if hot { 6.5 } else { 5.0 }, color);
                painter.circle_stroke(
                    knob,
                    if hot { 6.5 } else { 5.0 },
                    Stroke::new(1.0, theme::bg()),
                );
                if hot {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Alias);
                }
                if t.is_rotated()
                    || self
                        .drag
                        .as_ref()
                        .is_some_and(|d| matches!(d.mode, DragMode::Rotate))
                {
                    painter.text(
                        knob + Vec2::new(10.0, -10.0),
                        Align2::LEFT_BOTTOM,
                        format!("{:.1}°", t.rotation),
                        egui::FontId::proportional(11.0),
                        color,
                    );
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
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, [-16.0, -40.0])
            .show(ctx, |ui| {
                for (n, t) in self.toasts.iter().enumerate() {
                    let color = if t.error { theme::live() } else { theme::ok() };
                    egui::Frame::new()
                        .fill(theme::surface())
                        .stroke(Stroke::new(1.0, color))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(420.0);
                            ui.label(&t.text);
                            if let Some(d) = &t.detail {
                                ui.label(RichText::new(d).small().color(theme::muted()));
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
                    ui.add_space(6.0);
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
                    SourceConfig::DisplayCapture { monitor_index, .. } => Some(*monitor_index),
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
            Fix::AddSource => self.add_source.open(),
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
        let target = self.edit_index();
        let id = self.scenes.add_item_to(target, name, cfg);
        self.pending_fit.insert(id);
        self.selected = Some(id);
        Some(id)
    }

    /// The Sources list of an empty scene: big tiles for the common things.
    fn empty_sources(&mut self, ui: &mut egui::Ui) {
        use crate::add_source::Kind;
        ui.label(RichText::new("What do you want to show?").strong());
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
                    let fill = if resp.is_pointer_button_down_on() {
                        theme::surface().gamma_multiply(0.8)
                    } else if resp.hovered() {
                        theme::surface().lerp_to_gamma(Color32::WHITE, 0.1)
                    } else {
                        theme::surface()
                    };
                    let p = ui.painter();
                    p.rect_filled(rect, 8.0, fill);
                    if resp.hovered() {
                        p.rect_stroke(
                            rect,
                            8.0,
                            Stroke::new(1.0, theme::accent()),
                            StrokeKind::Inside,
                        );
                    }
                    if resp.has_focus() {
                        p.rect_stroke(rect, 8.0, widgets::focus_stroke(), StrokeKind::Inside);
                    }
                    p.text(
                        rect.center() - Vec2::new(0.0, 10.0),
                        Align2::CENTER_CENTER,
                        icon,
                        egui::FontId::proportional(20.0),
                        theme::text(),
                    );
                    p.text(
                        rect.center() + Vec2::new(0.0, 16.0),
                        Align2::CENTER_CENTER,
                        label,
                        egui::FontId::proportional(13.0),
                        theme::text(),
                    );
                    if resp.clicked() {
                        pick = Some(kind.clone());
                    }
                }
            });
        }
        if ui.small_button("More kinds…").clicked() {
            self.add_source.open();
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

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // `logic` also runs before every normal pass, so only act when the whole
        // app is hidden: the main window minimized or covered and no projector,
        // multiview or other extra window on screen. Nothing can show a preview
        // then, and eframe runs no UI pass, so stop the engine's preview work
        // until the window comes back. A pending source screenshot still needs
        // its picture, so keep watching that source.
        let something_visible =
            ctx.input(|i| i.raw.viewports.values().any(|v| v.visible() != Some(false)));
        if something_visible {
            return;
        }
        if self
            .pending_shot
            .is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(4))
        {
            self.pending_shot = None;
        }
        self.preview_px = (0, 0);
        let cfg = ferrous_engine::PreviewConfig {
            enabled: false,
            main: false,
            vertical: false,
            ..self.preview_sent.unwrap_or_default()
        };
        if self.preview_sent != Some(cfg) {
            self.engine.set_preview_config(cfg);
            self.preview_sent = Some(cfg);
        }
        self.engine
            .watch_source(self.pending_shot.map(|(id, _)| id));
        self.engine.set_multiview(false);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.fix_tiny_window(ui.ctx());
        // The window redraws at most `max_fps` times a second, however many things ask for a
        // repaint (preview frames, meters, input): on a 240 Hz display it otherwise drew ~190
        // frames a second. Pace it with a deadline rather than sleeping here: a sleep held up
        // input, window resizes and shutdown by up to a frame. A frame that starts too soon is
        // drawn anyway (eframe has no way to skip a pass), but asks egui not to wake it again
        // before the cap has elapsed; preview frames ask through the same cap (`FramePace`).
        self.pace.set_max_fps(self.settings.ui.max_fps);
        let early = self.pace.remaining();
        if !early.is_zero() {
            ui.ctx().request_repaint_after(early);
        }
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
            let (tx, rx) = std::sync::mpsc::channel();
            self.bg_toasts.push(rx);
            let repaint = ctx.clone();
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
                let ok = format!("Screenshot saved to {}", path.display());
                // Encoding a full-window PNG takes long enough to freeze a frame: do it off
                // the UI thread and report through the app's toast queue.
                let spawned =
                    std::thread::Builder::new()
                        .name("screenshot".into())
                        .spawn(move || {
                            let msg = match image::RgbaImage::from_raw(w as u32, h as u32, rgba)
                                .map(|i| i.save(&path))
                            {
                                Some(Ok(())) => (ok, false),
                                Some(Err(e)) => {
                                    (format!("Couldn't save the screenshot: {e}"), true)
                                }
                                None => ("Couldn't save the screenshot".to_string(), true),
                            };
                            log::info!("{}", msg.0);
                            let _ = tx.send(msg);
                            repaint.request_repaint();
                        });
                if spawned.is_err() {
                    log::warn!("Couldn't start the screenshot thread");
                }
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
        theme::set_active(ctx.input(|i| {
            i.viewport().focused.unwrap_or(true) && !i.viewport().minimized.unwrap_or(false)
        }));
        theme::sync(&ctx, &tid, tglass, tmotion);
        crate::gore::set_level(
            self.settings_win
                .gore_preview()
                .unwrap_or(self.settings.ui.gore),
        );
        theme::paint_backdrop(&ctx);
        let weather = theme::weather();
        if let Some((level, storm)) = weather {
            fx::step(&ctx, level, storm);
        } else if theme::glassy() && tmotion > 0 && theme::animated() && theme::is_moving() {
            ctx.request_repaint_after(std::time::Duration::from_millis(if tmotion >= 2 {
                16
            } else {
                33
            }));
        }
        self.tick(&ctx);

        egui::Panel::top("top")
            .frame(
                egui::Frame::new()
                    .fill(theme::chrome())
                    .inner_margin(egui::Margin::symmetric(12, 8)),
            )
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(theme::chrome())
                    .inner_margin(egui::Margin::symmetric(12, 4)),
            )
            .show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::chrome()))
            .show(ui, |ui| self.dock_area(ui));
        if weather.is_some() {
            fx::paint(&ctx, theme::accent().lerp_to_gamma(Color32::WHITE, 0.45));
        }
        if let Some(moving) = theme::gory() {
            crate::gore::paint(&ctx, theme::time(), moving);
        }

        let probe = self.probe.lock().clone();
        if self.settings_win.open {
            self.settings_win.link_ports = self
                .engine
                .link_stats()
                .into_iter()
                .map(|(n, p, _)| (n, p))
                .collect();
            self.settings_win.goxlr = self.goxlr.clone();
        }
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
        self.projector_window(&ctx);
        self.source_projector_window(&ctx);
        self.resize_confirm_window(&ctx);
        self.multiview_window(&ctx);
        self.history_tick(&ctx);
        self.add_source_window(&ctx);
        self.toasts_overlay(&ctx);
        self.custom_docks_window(&ctx);
        // Last, once everything that could cover a page has been drawn.
        let frames = std::mem::take(&mut self.web_frames);
        let ids: Vec<u32> = self.settings.ui.custom_docks.iter().map(|c| c.id).collect();
        self.webdocks.sync(&ctx, frame, frames, &ids);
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

/// Whether one of the app's extra windows (an immediate viewport) is on
/// screen. Minimized and fully covered windows show nothing, so their frame
/// can skip drawing and asking the engine for a picture. Unknown (a platform
/// that doesn't report it, or a window not created yet) counts as visible.
fn viewport_visible(ctx: &egui::Context, id: egui::ViewportId) -> bool {
    ctx.input(|i| {
        i.raw
            .viewports
            .get(&id)
            .and_then(|v| v.visible())
            .unwrap_or(true)
    })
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

struct DockViewer<'a> {
    app: &'a mut FerrousApp,
    /// Each dock's panel-mate at the start of the frame.
    mates: std::collections::HashMap<crate::layout::Dock, crate::layout::Dock>,
    closed: Vec<(crate::layout::Dock, Option<crate::layout::Dock>)>,
    locked: bool,
    /// Docks alone in their tile: drawn with a corner title instead of a tab bar.
    solo: std::collections::HashSet<crate::layout::Dock>,
    /// Docks closed from a corner title this frame (closed after the dock area is drawn).
    close: Vec<crate::layout::Dock>,
}

impl DockViewer<'_> {
    /// The title of a dock alone in its tile: small, in the strip that is also its drag handle,
    /// with a ✕ while the pointer is over the tile (if it may be closed).
    fn corner_title(&mut self, ui: &mut egui::Ui, tab: &mut crate::layout::Dock) {
        use egui_stack::TabViewer as _;
        let title = self.title(tab).text().to_string();
        let (row, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), CORNER_TITLE_H),
            Sense::hover(),
        );
        // On a near-solid chip, so it reads on every theme (glass themes put the tile over bright glows).
        let galley =
            ui.painter()
                .layout_no_wrap(title, egui::FontId::proportional(11.0), theme::muted());
        let text_pos = row.left_center() + Vec2::new(5.0, -galley.size().y / 2.0);
        let chip = Rect::from_min_size(text_pos, galley.size()).expand2(Vec2::new(4.0, 1.0));
        ui.painter()
            .rect_filled(chip, 3, theme::panel().gamma_multiply(0.9));
        ui.painter().galley(text_pos, galley, theme::muted());
        let tile = ui.max_rect().union(row);
        // The raw pointer position, not `rect_contains_pointer`: once the ✕ (its own layer) is under the
        // pointer the tile no longer counts as hovered, so the ✕ vanished, came back the next frame and
        // flickered with the drag cursor instead of taking the click.
        let over = ui
            .ctx()
            .pointer_latest_pos()
            .is_some_and(|p| tile.contains(p) && ui.clip_rect().contains(p));
        if self.is_closeable(tab) && over {
            // Its own layer above the tile: the drag handle under it would otherwise take the click.
            let pos = row.right_top() - Vec2::new(20.0, 0.0);
            let clicked = egui::Area::new(egui::Id::new(("dock_close", tab.id(), ui.id())))
                .order(egui::Order::Middle)
                .fixed_pos(pos)
                .show(ui.ctx(), |ui| {
                    ui.add_sized(
                        [18.0, CORNER_TITLE_H],
                        egui::Button::new(RichText::new("✕").size(10.0).color(theme::muted()))
                            .frame(false),
                    )
                    .on_hover_text("Close")
                })
                .inner
                .clicked();
            if clicked {
                self.closed.push((*tab, self.mates.get(tab).copied()));
                self.close.push(*tab);
            }
        }
    }
}

/// Height of a corner title (see `DockViewer::corner_title`): also the hidden tab bar's drag strip.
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
        // The weather lands on whatever panel this is, the video preview included.
        if crate::theme::weather().is_some() {
            fx::note_panel(ui.max_rect().expand(8.0));
        }
        if crate::theme::gory().is_some() {
            crate::gore::note_panel(ui.max_rect());
        }
        if self.solo.contains(tab) {
            self.corner_title(ui, tab);
        }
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

/// With *GPU preview* on (the default), lends the window's GPU device to the compositor (before the
/// engine starts), so the preview is drawn where the window shows it. Only on DX12 on Windows, where
/// capture sharing and in-process encoding work; otherwise the compositor keeps its own device and
/// the preview is read back as before. Returns nothing: the compositor logs the path it actually
/// took, and the engine falls back per frame if the window texture is never published.
fn share_window_device(cc: &eframe::CreationContext<'_>, settings: &Settings) {
    let wanted =
        settings.video.gpu_preview && settings.video.renderer != ferrous_core::RendererMode::Cpu;
    if !wanted {
        log::info!(
            "GPU preview: off ({}); the preview is read back to the CPU",
            if settings.video.gpu_preview {
                "CPU renderer"
            } else {
                "disabled in settings"
            }
        );
        ferrous_render::share_window_device(None);
        return;
    }
    let Some(rs) = cc.wgpu_render_state.as_ref() else {
        log::info!("GPU preview: no window GPU device available; the preview is read back");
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
    log::info!("GPU preview: lending the window's {backend:?} device to the compositor");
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

#[cfg(test)]
mod tests {
    use super::*;
    use ferrous_core::{Hotkey, SoundPad};

    #[test]
    fn pad_hotkeys_are_only_rebuilt_when_a_list_changes() {
        let mut cache = PadHotkeys::default();
        let hotkeys = vec![Hotkey {
            keys: "F9".into(),
            action: HotkeyAction::ToggleStreaming,
        }];
        let mut pads = vec![SoundPad {
            id: "p1".into(),
            hotkey: "Ctrl+1".into(),
            ..Default::default()
        }];
        let merged = cache.refresh(&hotkeys, &pads).to_vec();
        assert_eq!(merged.len(), 2, "general hotkey plus the pad's");
        let generation = cache.generation;
        assert_eq!(cache.refresh(&hotkeys, &pads), merged.as_slice());
        assert_eq!(
            cache.generation, generation,
            "unchanged lists reuse the merged cache"
        );
        pads[0].hotkey = "Ctrl+2".into();
        let merged = cache.refresh(&hotkeys, &pads);
        assert!(merged.iter().any(|h| h.keys == "Ctrl+2"));
        assert_eq!(
            cache.generation,
            generation + 1,
            "a changed pad rebuilds it"
        );
    }

    #[test]
    fn mixer_layout_is_rebuilt_when_the_audio_settings_change() {
        let mut cache = MixerCache::default();
        let mut settings = Settings::default();
        assert!(cache.matches(&[], &settings));
        settings.ui.mixer_collapsed_groups.push("Group".into());
        assert!(!cache.matches(&[], &settings));
        cache.rebuild(&[], &settings);
        assert!(cache.matches(&[], &settings));
        assert_eq!(cache.collapsed, vec!["Group".to_string()]);
    }

    #[test]
    fn scene_save_gate_throttles_comparisons_and_debounces_writes() {
        let t0 = Instant::now();
        let mut gate = SceneSaveGate::new(t0);
        assert!(!gate.compare_due(t0 + Duration::from_millis(249)));
        assert!(gate.compare_due(t0 + SCENE_COMPARE_INTERVAL));
        assert!(!gate.compare_due(t0 + Duration::from_millis(499)));
        assert!(gate.compare_due(t0 + Duration::from_millis(500)));
        assert!(!gate.save_due(t0 + Duration::from_millis(1999)));
        assert!(gate.save_due(t0 + SCENE_SAVE_DEBOUNCE));
        gate.saved(t0 + SCENE_SAVE_DEBOUNCE);
        assert!(!gate.save_due(t0 + Duration::from_millis(2500)));
        assert!(!gate.compare_due(t0 + SCENE_SAVE_DEBOUNCE));
        assert!(gate.compare_due(t0 + SCENE_SAVE_DEBOUNCE + SCENE_COMPARE_INTERVAL));
    }

    #[test]
    fn scene_saver_coalesces_a_burst_into_the_newest_snapshot() {
        let (entered_tx, entered_rx) = crossbeam_channel::bounded(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded(1);
        let writes = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (w, s) = (writes.clone(), seen.clone());
        let writer: Arc<SceneWriter> = Arc::new(move |job: &SceneSaveJob| {
            let n = w.fetch_add(1, Ordering::SeqCst);
            s.lock().push(job.scenes.current);
            if n == 0 {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            }
        });
        let job = |current: usize| {
            let mut scenes = SceneCollection::default();
            scenes.current = current;
            SceneSaveJob {
                path: std::path::PathBuf::from("unused.json"),
                scenes: Arc::new(scenes),
                sync: false,
            }
        };
        let mut saver = SceneSaver::with_writer(writer);
        saver.schedule(job(0));
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the writer should start the first snapshot");
        // While the first write is busy, these two replace each other instead of queueing.
        saver.schedule(job(1));
        saver.schedule(job(2));
        release_tx.send(()).unwrap();
        saver.flush();
        assert_eq!(
            writes.load(Ordering::SeqCst),
            2,
            "one write per snapshot kept"
        );
        assert_eq!(
            *seen.lock(),
            vec![0, 2],
            "only the newest pending snapshot is written"
        );
    }

    #[test]
    fn scene_saver_flushes_the_last_edit_and_keeps_the_previous_file() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ferrous-scene-saver-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scenes.json");
        let mut first = SceneCollection::default();
        first.add_scene("Second");
        let mut second = first.clone();
        second.current = 1;

        let mut saver = SceneSaver::new();
        saver.schedule(SceneSaveJob {
            path: path.clone(),
            scenes: Arc::new(first),
            sync: true,
        });
        saver.flush();
        assert_eq!(SceneCollection::load(&path).unwrap().current, 0);

        saver.schedule(SceneSaveJob {
            path: path.clone(),
            scenes: Arc::new(second),
            sync: false,
        });
        saver.flush();
        assert_eq!(
            SceneCollection::load(&path).unwrap().current,
            1,
            "the last edit reached disk"
        );
        assert_eq!(
            SceneCollection::load(&dir.join("scenes.json.bak"))
                .unwrap()
                .current,
            0,
            "the previous version is kept as .bak"
        );
        drop(saver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn goxlr_probe_publishes_its_result_off_the_ui_thread() {
        let calls = Arc::new(AtomicU32::new(0));
        let c = calls.clone();
        let probe = GoxlrProbe::with_detect(Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
            Some(ferrous_audio::goxlr::GoxlrDevice {
                mini: true,
                channels: Vec::new(),
                mic: None,
            })
        }));
        probe.request();
        let deadline = Instant::now() + Duration::from_secs(2);
        let (generation, found) = loop {
            if let Some(published) = probe.latest_since(0) {
                break published;
            }
            assert!(Instant::now() < deadline, "the probe published nothing");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(generation, 1);
        assert!(found.is_some_and(|d| d.mini));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            probe.latest_since(generation).is_none(),
            "an already-read result is not reported twice"
        );
    }
}
