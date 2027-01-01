//! The main application: window, state, and the render loop.
//!
//! This is the heart of the app: it owns the FerrousApp struct, manages the
//! render loop, handles user input, and coordinates between the engine and UI.
//! Agents working on app behavior, state management, or the render loop should
//! read this first.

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
use crate::widgets::{self, fmt_duration};

thread_local! {
    /// How long the last `ui()` pass took on this thread, in milliseconds.
    ///
    /// The shell's own CPU work is only half of a frame: eframe then tessellates, records the egui
    /// pass, submits and waits for the present. Logging this next to the frame interval is what
    /// separates "our frame" from "the display's frame" in the perf line, which is the difference
    /// between an optimisation we can make and a counter we cannot move.
    static UI_PASS_MS: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

/// Records the `ui()` pass's duration when the pass ends, however it ends.
struct UiPassTimer(Instant);

impl Drop for UiPassTimer {
    fn drop(&mut self) {
        UI_PASS_MS.with(|c| c.set(self.0.elapsed().as_secs_f32() * 1000.0));
    }
}

mod commands;
mod controls;
mod dialogs;
mod multiview;
mod preview;
mod rehearse;
mod scene_save;
mod scenes;
mod selection;
mod source_rows;
mod sources;
mod status;
mod transform_win;
mod transitions;
mod wgpu_bridge;

mod audio_devices;
mod canvas_edit;
mod canvas_question;
mod canvas_switch;
mod edit_history;
mod eric_shell;
mod frame;
mod hooks;
mod library;
mod live_bar;
mod markers;
mod menus;
mod remote_tick;
mod shell_widgets;
mod tiktok_tick;
mod toasts;

mod dock;
mod mixer;
mod mixer_dock;
mod properties;
mod soundboard;
mod webdocks;

use controls::StartKind;
use preview::{
    gpu_preview_override, layout_for_mode_change, needs_preview_repaint, register_window_preview,
    set_canvas_layout, share_window_device, Drag,
};
use scenes::{Place, Rename};
use sources::menu_text;

use audio_devices::*;
use canvas_switch::*;
pub(crate) use frame::note_window_present;
use frame::*;
use shell_widgets::*;
use toasts::*;

pub use canvas_switch::SwitchWidths;
pub use dock::DRAG_STRIP_H;

use dock::{header_bar, GRIP_W};
use mixer::*;
use properties::*;

/// GoXLR detection backs off to a slow probe after this many misses in a row (a minute).
const GOXLR_MISSES_BEFORE_BACKOFF: u32 = 20;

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
        // Done by then, on the thread that heard the key.
        (HotkeyAction::PushToTalk { .. } | HotkeyAction::PushToMute { .. }, _) => None,
        (_, true) => Some(HotkeyEvent::Perform(action.clone())),
        (_, false) => None,
    }
}

/// An in-app update download/install in progress.
struct UpdateInstall {
    rx: std::sync::mpsc::Receiver<crate::update::InstallEvent>,
    version: String,
    downloaded: u64,
    total: u64,
    phase: &'static str,
}

/// The main application state.
pub struct FerrousApp {
    pub(crate) engine: Engine,
    pub(crate) settings: Settings,
    /// `settings` as last written to the active profile, so the autosave can skip unchanged writes.
    saved_settings: Option<String>,
    pub(crate) scenes: SceneCollection,
    saved_scenes: SceneCollection,
    scene_saves: scene_save::SceneSaveWorker,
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
    /// The window is drawn without the bar Windows would give it.
    one_bar_now: bool,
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
    /// The same for Studio Mode's pane.
    window_studio: Option<(u64, egui::TextureId)>,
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
    /// An in-app install in progress: the worker's events plus the last progress shown.
    update_install: Option<UpdateInstall>,
    /// A helper waits for this process to exit, to install an update: closing must not hide to the
    /// tray instead.
    pub(crate) closing_for_update: bool,
    drag: Option<Drag>,
    /// The transient placement `sync_drag_override` last published: (vertical, item). Kept so the
    /// end of a gesture can take exactly that entry away again; the engine also expires it.
    drag_override: Option<(bool, Vec<u64>)>,
    /// The whole selection when it is more than one source (see `selection`).
    multi: Vec<u64>,
    /// Where a Shift+click in the Sources list starts from.
    select_from: Option<u64>,
    /// A selection box being drawn on a canvas.
    marquee: Option<preview::Marquee>,
    /// Rows being dragged in the Sources list.
    row_drag: Option<source_rows::RowDrag>,
    /// The Edit Transform window is open.
    transform_win: bool,
    /// The source being cropped in the crop view.
    crop_view: Option<canvas_edit::CropView>,
    /// The canvas last clicked (true: vertical) takes the arrow keys, until a click elsewhere.
    keys_on_canvas: Option<bool>,
    rename: Option<Rename>,
    /// The scene whose own transition is being set, by name.
    scene_transition: Option<String>,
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
    /// The source being looked at in Add Source, before it is in any scene.
    trying: Option<ferrous_core::SceneItem>,
    /// How many were tried: each gets an id of its own.
    tried: u64,
    /// Whose picture `source_tex` is.
    source_tex_of: Option<u64>,
    /// Help → Report a problem (see `crate::report`).
    report: crate::report::State,
    monitors: Vec<MonitorInfo>,
    /// Monitor and GoXLR enumeration wait until the shell has painted once: neither is needed to
    /// draw the window, and both can block on a sleeping display or a slow audio driver.
    startup_scan_done: bool,
    /// Update passes seen; used only to defer that first-frame work.
    frames_seen: u64,
    /// The FFmpeg probes have been started after the first frame (see `logic`).
    ffmpeg_warmed: bool,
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
    /// Setup already asked Windows for cameras.
    setup_looked: bool,
    perf_state: crate::docks::PerfState,
    /// 1 Hz owned inputs for Stats/Performance: the engine's counters move at 1 Hz, so the docks
    /// rebuild their clones and strings on this clock instead of on every redraw (see
    /// `docks::RefreshGate`).
    stats_gate: crate::docks::RefreshGate,
    stats_data: crate::docks::StatsData,
    perf_gate: crate::docks::RefreshGate,
    perf_rows: Vec<crate::docks::PerfRow>,
    /// Animated meter/fader state per mixer channel.
    strips: HashMap<String, crate::mixer::Strip>,
    /// The dock being drawn is alone in its tile, so its header is free for its tools.
    header_free: bool,
    /// Whether the Preview and the Vertical Canvas have a dock. Noted before the docks are drawn: the
    /// layout's tree is taken out of `layout` meanwhile, which then says nothing is open.
    canvases_open: (bool, bool),
    /// Whether the canvas dock being drawn has the output switch in its header, not under its picture.
    switch_in_header: bool,
    /// Whether the Scene Transitions dock is open: it carries Studio Mode's button.
    transitions_open: bool,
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
    shaped_for: Option<(bool, bool, bool)>,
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
    /// "Stop streaming?" is on screen.
    ask_stop: bool,
    /// This window has the keyboard.
    in_front: bool,
    /// The TikTok LIVE dock (None until something needs it, or if its background runtime
    /// couldn't start).
    tiktok: Option<crate::tiktok::TikTok>,
    /// TikTok's stack has been built (or its build failed): build it once, not every frame.
    tiktok_built: bool,
    /// Starts running on a helper thread (FFmpeg and the GPU encoder can take a few seconds to come
    /// up, and the window shouldn't freeze meanwhile): what is starting and where its message arrives.
    starting: Vec<(StartKind, std::sync::mpsc::Receiver<(String, bool)>)>,
    /// The Controls dock is short this frame: shorter buttons, Settings/Recordings beside the title.
    controls_row_h: f32,
    /// See `FerrousApp::replay_with_stream`.
    replay_follow: controls::ReplayFollow,
    palette: crate::palette::Palette,
    /// The pre-flight window: what was about to start, and what was found.
    preflight: Option<(crate::preflight::Kind, Vec<crate::preflight::Check>)>,
    /// The markers of the recording that runs, or of the last one.
    markers: Vec<(Duration, String)>,
    /// "Which picture do you want to record?", while it is open.
    canvas_question: Option<canvas_question::CanvasQuestion>,
    /// Pretending to be live, or watching that back.
    rehearse: Option<rehearse::Rehearsal>,
    /// What the last rehearsal was made of, and whether a scene was switched in it.
    rehearsed: ferrous_engine::RehearsalPlan,
    rehearsal_switched: bool,
    /// Landscape was the answer to it: not asked again in this run.
    landscape_meant: bool,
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
    /// What that check found, kept while the card is up so it can change with the world.
    eric_rows: Vec<crate::preflight::Probe>,
    /// When the card was last looked over.
    eric_looked: std::time::Instant,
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
    last_device_notice: [Option<String>; 3],
    /// The engine's per-slot device errors, in `device_states` order (input, output, monitoring).
    /// Refreshed when a notice says one changed and while one is up; the mixer's built-in strips
    /// show them (`audio_slot`). All `None` on a healthy machine.
    audio_device_errors: [Option<String>; 3],
    /// The Soundboard pad being edited (its id), and a staged color-picker string.
    pad_editor: Option<String>,
    /// "While held" pads whose mouse button is down right now, to notice when it's released.
    pads_holding: HashSet<String>,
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
    /// Creates the app from the eframe context.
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
        track_window_presents(&pace);
        let engine = Engine::start(settings.clone(), scenes.clone());
        let mixer = engine.mixer();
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
                    pace.picture(&ctx, preview_serial.textures());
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
        // The 1 Hz sampling and the GPU pass timings the Stats/Performance docks read follow those
        // docks from the very first frame, including one that was already open when the app was
        // closed. Timestamps are a resolve, a copy and a map per composition, so a streamer with no
        // stats dock open pays none of it; `FERROUS_GPU_STATS`/`FERROUS_PERF_LOG` still force them
        // on for the bench and the evidence tools (the engine keeps the environment's request).
        let sysmon = layout.is_open(crate::layout::Dock::Stats)
            || layout.is_open(crate::layout::Dock::Performance);
        engine.set_system_monitor_active(sysmon);
        engine.set_gpu_timestamps(sysmon);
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
            header_free: false,
            canvases_open: (true, false),
            switch_in_header: false,
            transitions_open: true,
            meter_wake,
            meter_drawn: None,
            meter_moving: false,
            engine,
            saved_scenes: scenes.clone(),
            scene_saves: scene_save::SceneSaveWorker::start(library.clone()),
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
            one_bar_now: crate::titlebar::wanted(),
            output_mode_deferred: None,
            pending_canvas_layout: None,
            preview_tex: None,
            preview_serial: 0,
            render_state: cc.wgpu_render_state.clone(),
            ui_gpu: crate::gpu_probe::UiGpuProbe::new(),
            window_preview: None,
            window_studio: None,
            window_vertical: None,
            window_multiview: None,
            multiview_dock: crate::docks::multiview::MultiviewDock::new(Vec::new()),
            preview_uploads: (0, 0),
            preview_rate: None,
            settings_win: SettingsWindow::new(),
            probe,
            toasts: Vec::new(),
            update_check: Default::default(),
            update_install: None,
            closing_for_update: false,
            drag: None,
            drag_override: None,
            multi: Vec::new(),
            select_from: None,
            marquee: None,
            row_drag: None,
            transform_win: false,
            crop_view: None,
            keys_on_canvas: None,
            rename: None,
            scene_transition: None,
            mixer_rename: None,
            clip_item: None,
            clip_filters: None,
            source_projector: None,
            source_tex: None,
            pending_shot: None,
            confirm_resize: None,
            pending_fit: HashSet::new(),
            add_source: Default::default(),
            trying: None,
            tried: 0,
            source_tex_of: None,
            report: Default::default(),
            monitors: Vec::new(),
            startup_scan_done: false,
            frames_seen: 0,
            ffmpeg_warmed: false,
            windows: Vec::new(),
            video_devices: Vec::new(),
            dshow_audio_devices: Vec::new(),
            audio_props: None,
            props_win: None,
            filters_win: None,
            audio_apps: Vec::new(),
            hotkeys: crate::hotkeys::Hotkeys::new(cc.egui_ctx.clone(), mixer),
            smooth: Default::default(),
            tick_wait: None,
            setup_dismissed: false,
            setup_looked: false,
            perf_state: Default::default(),
            stats_gate: Default::default(),
            stats_data: Default::default(),
            perf_gate: Default::default(),
            perf_rows: Vec::new(),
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
            ask_stop: false,
            in_front: false,
            tiktok: None,
            tiktok_built: false,
            starting: Vec::new(),
            controls_row_h: 36.0,
            replay_follow: Default::default(),
            palette: Default::default(),
            preflight: None,
            markers: Vec::new(),
            canvas_question: None,
            rehearse: None,
            rehearsed: ferrous_engine::RehearsalPlan::default(),
            rehearsal_switched: false,
            landscape_meant: false,
            eric_advice: None,
            eric_on_demand: false,
            eric_gate: false,
            eric_sleepy: false,
            eric_nudged: false,
            eric_last_input: 0.0,
            eric_probe: None,
            eric_rows: Vec::new(),
            eric_looked: std::time::Instant::now(),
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
            last_device_notice: Default::default(),
            audio_device_errors: [None, None, None],
            // The engine's monitor and timings were set to match the loaded docks above.
            sysmon_active: sysmon,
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

    /// Opens Add Source, retrying the monitor list if the deferred scan found none (a display
    /// plugged in later, or enumeration failed at launch). Only on demand, never at startup.
    fn open_add_source(&mut self) {
        if self.monitors.is_empty() {
            self.monitors = ferrous_capture::list_monitors();
        }
        self.add_source.open();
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
        match self.with_diagnostics(|inputs| crate::diagnostics::save(inputs, &path)) {
            Ok(()) => self.toast(format!("Diagnostics saved to {}", path.display()), false),
            Err(e) => self.toast(format!("Couldn't save diagnostics: {e}"), true),
        }
    }

    /// Gathers what a diagnostics file says about this PC and this session, and hands it to `save`.
    fn with_diagnostics<R>(&self, save: impl FnOnce(&crate::diagnostics::Inputs) -> R) -> R {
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
        save(&inputs)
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
            .chain(&mut self.trying)
            .find(|i| i.id == id)
    }

    fn save_scenes_if_changed(&mut self, force: bool) {
        // A collection only counts as saved once the worker confirms its bytes are on disk, so a
        // failed autosave is retried and reported instead of being silently marked saved.
        self.drain_scene_outcomes();
        if force {
            self.scene_saves.flush();
            // The flush ran the queued saves to completion; pick up their outcomes before deciding
            // what still needs saving.
            self.drain_scene_outcomes();
        }
        // Comparing a large imported collection walks every item. Autosave cannot run before the
        // debounce expires, so keep that walk off the intervening preview frames.
        if (force || self.last_scene_save.elapsed() > Duration::from_secs(2))
            && self.scenes != self.saved_scenes
        {
            let snapshot = self.scenes.clone();
            if force
                || !self
                    .scene_saves
                    .save(self.active.collection.clone(), snapshot.clone())
            {
                // Synchronous path (forced, or the worker is gone): we hold the result directly.
                match self
                    .library
                    .save_collection(&self.active.collection, &snapshot)
                {
                    Ok(()) => self.saved_scenes = snapshot,
                    Err(e) => {
                        log::warn!("saving scenes: {e}");
                        self.toast(format!("Scene autosave failed: {e}"), true);
                    }
                }
            }
            // The queued (asynchronous) path leaves `saved_scenes` alone and advances it only when
            // its outcome comes back as Saved, so an unconfirmed save is never counted as saved.
            self.last_scene_save = Instant::now();
        }
    }

    /// Applies the outcomes of queued autosaves: a confirmed save advances `saved_scenes`, a failed
    /// one is reported (and left unadvanced, so the next pass retries it).
    fn drain_scene_outcomes(&mut self) {
        for outcome in self.scene_saves.drain_outcomes() {
            match outcome {
                scene_save::Outcome::Saved(snapshot) => self.saved_scenes = snapshot,
                scene_save::Outcome::Failed(msg) => {
                    self.toast(format!("Scene autosave failed: {msg}"), true);
                }
            }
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
                "soundboard" => {
                    let c = &mut self.settings.soundboard.channel;
                    if differs(c.volume, v) || c.muted != m {
                        c.volume = v;
                        c.muted = m;
                    }
                }
                other => {
                    let extra = &mut self.settings.audio.extra_inputs;
                    if let Some(e) = extra.iter_mut().find(|e| e.id == other) {
                        if differs(e.volume, v) || e.muted != m {
                            e.volume = v;
                            e.muted = m;
                        }
                        continue;
                    }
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
        let focused = ctx.input(|i| i.viewport().focused != Some(false));
        self.hotkeys.set_typing(if self.settings_win.hears_keys() {
            crate::hotkeys::Typing::Recording
        } else if focused && ctx.egui_wants_keyboard_input() {
            crate::hotkeys::Typing::Text
        } else {
            crate::hotkeys::Typing::No
        });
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

    /// Starts an in-app install for a verified release, unless one is already running.
    pub(super) fn start_update_install(
        &mut self,
        release: crate::update::Release,
        ctx: &egui::Context,
    ) {
        if self.update_install.is_some() {
            return;
        }
        // Installing closes the app.
        if self.update_would_interrupt() {
            self.toast(
                "Finish your stream or recording first. Then choose Help → Check for updates to install the new version."
                    .to_string(),
                true,
            );
            return;
        }
        let version = release.version.clone();
        let rx = crate::update::start_install(release, ctx.clone());
        self.update_install = Some(UpdateInstall {
            rx,
            version,
            downloaded: 0,
            total: 0,
            phase: "Downloading",
        });
    }

    /// Whether closing now would cut off a stream, a recording or the replay buffer.
    fn update_would_interrupt(&self) -> bool {
        self.live_output_running() || self.engine.is_replay_active()
    }

    /// Drains install progress once per frame. Once the worker reports done, a helper is waiting for
    /// this process to exit: it installs the update and opens the app again. A failure is a toast
    /// and the old version stays.
    fn poll_update_install(&mut self, ctx: &egui::Context) {
        let Some(install) = self.update_install.as_mut() else {
            return;
        };
        let mut finished: Option<Result<String, String>> = None;
        while let Ok(event) = install.rx.try_recv() {
            match event {
                crate::update::InstallEvent::Progress {
                    downloaded,
                    total,
                    phase,
                } => {
                    install.downloaded = downloaded;
                    install.total = total;
                    install.phase = phase;
                }
                crate::update::InstallEvent::Done(outcome) => {
                    finished = Some(outcome);
                    break;
                }
            }
        }
        if let Some(outcome) = finished {
            let version = install.version.clone();
            self.update_install = None;
            match outcome {
                Ok(message) => {
                    log::info!("update install: {message}");
                    // Close for real, also when the close button only hides to the tray.
                    self.closing_for_update = true;
                    if self.update_would_interrupt() {
                        // A hotkey started something while it downloaded.
                        self.toast(
                            format!("{message} It installs when you close Ferrous Studio."),
                            false,
                        );
                    } else {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                Err(reason) => {
                    log::warn!("update install failed: {reason}");
                    self.toast(
                        format!("The update to Ferrous Studio {version} didn't install: {reason}"),
                        true,
                    );
                }
            }
        } else if self.update_install.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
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
        self.replay_with_stream();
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
                    if release.asset.is_some() {
                        self.toast_update(release);
                    } else {
                        let text = format!(
                            "Ferrous Studio {} is available. You have {}.",
                            release.version,
                            crate::update::CURRENT
                        );
                        self.toast_open(text, format!("Get {}", release.version), release.url);
                    }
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
        self.poll_update_install(ctx);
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
        if let Some(item) = self.trying.clone() {
            // Hidden, and only in the engine's copy: seen in Add Source, never on air or saved.
            let mut scenes = self.scenes.clone();
            let at = self.edit_index();
            scenes.scenes[at].items.push(item);
            self.engine.set_scenes(&scenes);
        } else {
            self.engine.set_scenes(&self.scenes);
        }
        self.pace.set_preview_live(self.preview_is_live());
        self.save_scenes_if_changed(false);

        // Snapshot before gathering textures and pixels. A frame published during those reads
        // must still be able to request a repaint. A snapshot taken afterwards can acknowledge
        // an upload or texture replacement that this UI pass never picked up.
        let preview_publications = self.engine.preview_serial_handle();
        let preview_serial = preview_publications.get();
        let preview_textures = preview_publications.textures();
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
                self.engine.window_studio_preview(),
                &mut self.window_studio,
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
        self.pace
            .mark_preview_drawn(preview_serial, preview_textures);
        self.toasts.retain(|t| {
            let secs = match &t.action {
                Some(ToastAction::TallLayout) => 30,
                Some(_) => 10,
                None if t.error => 10,
                None => 5,
            };
            t.at.elapsed() < Duration::from_secs(secs)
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
        let on_its_side = crate::layout::is_tall(self.viewport);
        if on_its_side && self.settings.ui.tall_layout.is_none() && !simple {
            // Offered once, not at every start; the Docks menu has it from then on.
            self.settings.ui.tall_layout = Some(false);
            self.toast_tall_layout();
        }
        let tall = on_its_side && self.settings.ui.tall_layout == Some(true) && !simple;
        let class = (narrow, simple, tall);
        if self.shaped_for == Some(class) {
            return;
        }
        let first = self.shaped_for.is_none();
        self.shaped_for = Some(class);
        // A saved arrangement comes back exactly as it was left, dock sizes included: only a change
        // of window shape or mode while running reflows it.
        let may = simple
            || if first {
                self.layout_from_preset
            } else {
                self.layout.is_builtin_shape()
            };
        if !may {
            return;
        }
        self.shape_layout(simple, tall);
    }

    /// Replaces the layout with the built-in one for this window.
    pub(super) fn shape_layout(&mut self, simple: bool, tall: bool) {
        self.layout.fit_width(self.viewport.x, simple, tall);
        // The preset has no canvas for the mode; re-apply the docks the output mode wants (the same
        // pair `layout_for_mode_change` gives on a mode switch).
        let want = match self.settings.output {
            OutputMode::Landscape => vec![crate::layout::Dock::Preview],
            OutputMode::Vertical => vec![crate::layout::Dock::Vertical],
            OutputMode::Both => vec![crate::layout::Dock::Preview, crate::layout::Dock::Vertical],
        };
        set_canvas_layout(&mut self.layout, &want, self.viewport.x);
        log::info!(
            "layout shaped for a {:.0} x {:.0} pt window (simple: {simple}, tall: {tall})",
            self.viewport.x,
            self.viewport.y,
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
            let ui_ms = UI_PASS_MS.with(|c| c.get());
            let gap_ms = self.pace.frame_gap().as_secs_f32() * 1000.0;
            let (presents, longest_present_gap) = self.pace.present_samples();
            log::info!(
                "UI redraws: {:.1}/s; frame {:.1} ms (ui {:.1} ms, outside {:.1} ms); window {:.0}x{:.0} points at {:.2}x; fonts atlas {:?}{causes}",
                (passes - p0) as f32 / dt,
                gap_ms,
                ui_ms,
                (gap_ms - ui_ms).max(0.0),
                size.x,
                size.y,
                ctx.pixels_per_point(),
                ctx.fonts(|f| f.font_image_resolution())
            );
            if perf {
                log::info!(
                    "Window presents: {:.1}/s; longest gap {:.1} ms (includes picture-only repaints)",
                    presents as f32 / dt,
                    longest_present_gap.as_secs_f32() * 1000.0,
                );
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
                // TEMP DIAGNOSTIC (preview-jank investigation): raw focus state + effective preview cap.
                let focused = ctx.input(|i| i.viewport().focused);
                let eff = self.preview_sent.map(|c| c.max_fps);
                log::info!(
                    "DIAG focused={:?} eff_preview_max_fps={:?} slow_when_inactive={}",
                    focused,
                    eff,
                    self.settings.ui.preview_slow_when_inactive
                );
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
            .or(self.pending_shot.map(|(id, _)| id))
            .or(self.crop_view.as_ref().map(|c| c.id))
            .or(self.add_source.looking_at())
            .or(self.trying.as_ref().map(|t| t.id));
        if self.source_tex_of != watch {
            // Another source: not the last one's picture while its own is on the way.
            self.source_tex_of = watch;
            self.source_tex = None;
        }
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
        if (self.source_projector.is_some()
            || self.crop_view.is_some()
            || self.trying.is_some()
            || self.add_source.looking_at().is_some())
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

    fn refresh_devices(&mut self) {
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        self.video_devices = ferrous_capture::list_video_devices(&ffmpeg);
        self.dshow_audio_devices = ferrous_capture::list_audio_devices(&ffmpeg);
    }

    /// Runs an action from a button, hotkey or the remote API.
    pub fn perform(&mut self, action: HotkeyAction) {
        match action {
            HotkeyAction::ToggleStreaming => {
                if self.is_starting(StartKind::Stream) {
                    // Already on its way.
                } else if self.engine.is_streaming() {
                    // Only a question somebody can see: from a game, a hotkey stops it at once.
                    // Asked again while the question is up: they mean it.
                    let ask = self.settings.ui.confirm_stop && self.in_front;
                    if ask && !self.ask_stop {
                        self.ask_stop = true;
                    } else {
                        self.ask_stop = false;
                        self.engine.stop_streaming();
                    }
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
                    self.name_unseen_canvas(crate::preflight::Kind::Stream);
                    self.end_rehearsal();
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
                    self.name_unseen_canvas(crate::preflight::Kind::Record);
                    self.start_in_background(StartKind::Record, |c| match c.start_recording() {
                        Ok(p) => (format!("Recording to {}", p.display()), false),
                        Err(e) => (format!("Couldn't start recording: {e}"), true),
                    });
                }
            }
            HotkeyAction::AddMarker => match self.engine.add_record_marker(&format!(
                "Marker {}",
                self.engine.record_markers().len() + 1
            )) {
                Some(at) => self.toast(
                    format!(
                        "Marker at {:02}:{:02}:{:02}",
                        at.as_secs() / 3600,
                        (at.as_secs() / 60) % 60,
                        at.as_secs() % 60
                    ),
                    false,
                ),
                None => self.toast("Not recording.", true),
            },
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
                    // A take swaps program and preview (see `StudioState::finish_take`).
                    let last = self.scenes.scenes.len().saturating_sub(1);
                    let preview = self.studio_scene.min(last);
                    let old_program = self.scenes.current.min(last);
                    self.scenes.current = preview;
                    self.studio_scene = old_program;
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
            HotkeyAction::ToggleVirtualCamera => {
                if self.engine.is_virtual_camera_active() {
                    self.engine.stop_virtual_camera();
                } else if let Err(e) = self.engine.start_virtual_camera() {
                    self.toast(format!("{e:#}"), true);
                }
            }
            HotkeyAction::ToggleStudioMode => self.toggle_studio_mode(),
            HotkeyAction::NextScene => self.step_scene(1),
            HotkeyAction::PreviousScene => self.step_scene(-1),
            // Handled where the key is heard (see `hotkeys::talk`).
            HotkeyAction::PushToTalk { .. } | HotkeyAction::PushToMute { .. } => {}
            HotkeyAction::VolumeUp { channel } => self.step_volume(&channel, 1.0),
            HotkeyAction::VolumeDown { channel } => self.step_volume(&channel, -1.0),
            HotkeyAction::MediaPlayPause { scene, source } => {
                self.media_key(&scene, &source, ferrous_capture::MediaControl::TogglePause);
            }
            HotkeyAction::MediaRestart { scene, source } => {
                self.media_key(&scene, &source, ferrous_capture::MediaControl::Restart);
            }
            HotkeyAction::UseCut => self.scenes.transition.kind = TransitionKind::Cut,
            HotkeyAction::UseFade => self.scenes.transition.kind = TransitionKind::Fade,
            HotkeyAction::TogglePreview => {
                self.settings.ui.preview_enabled = !self.settings.ui.preview_enabled;
            }
            HotkeyAction::OpenRecordings => open_folder(&self.settings.record.folder),
        }
    }

    /// The scene `by` places on, around the ends. In Studio Mode it is the one being prepared.
    fn step_scene(&mut self, by: isize) {
        let n = self.scenes.scenes.len() as isize;
        if n == 0 {
            return;
        }
        let at = if self.studio_mode {
            &mut self.studio_scene
        } else {
            &mut self.scenes.current
        };
        *at = (*at as isize + by).rem_euclid(n) as usize;
    }

    /// Moves a fader by `by` steps of 2 dB, between silence and as loud as it goes.
    fn step_volume(&self, channel: &str, by: f32) {
        for c in self.engine.mixer().channels() {
            if *c.name.lock() == channel {
                // From silence a step up has to start somewhere that can be heard.
                let from = if by > 0.0 {
                    c.volume().max(0.01)
                } else {
                    c.volume()
                };
                c.set_volume(from * 10.0_f32.powf(by * 2.0 / 20.0));
            }
        }
    }

    fn media_key(&self, scene: &str, source: &str, control: ferrous_capture::MediaControl) {
        let item = self
            .scenes
            .scenes
            .iter()
            .filter(|s| s.name == scene)
            .flat_map(|s| &s.items)
            .find(|i| i.name == source);
        if let Some(item) = item {
            self.engine.media_control(item.id, control);
        }
    }

    // ------------------------------------------------------ right: controls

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
        for e in &mut b.extra_inputs {
            if let Some(now) = a.extra_inputs.iter().find(|n| n.id == e.id) {
                (e.volume, e.muted) = (now.volume, now.muted);
            }
        }
        new.soundboard.channel = self.settings.soundboard.channel.clone();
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
}

/// The beginner-friendly layer: Simple mode, starting points, the
/// pre-flight check, the command palette and the tour.
impl FerrousApp {}

impl FerrousApp {}

impl eframe::App for FerrousApp {
    /// The first frame is on screen by the second pass. The FFmpeg probes are not needed to draw
    /// it and cost ~5 ms warm / ~120 ms cold, so start them here once; an output start runs them
    /// inline if Go Live beats this. No repaint is requested: the next natural pass of an idle
    /// shell is soon enough, and requesting one here would keep a hidden tray app awake.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.rehearse_tick(ctx);
        if !self.ffmpeg_warmed && self.frames_seen > 0 {
            self.ffmpeg_warmed = true;
            self.engine.warm_ffmpeg();
        }
    }

    fn on_exit(&mut self) {
        self.end_rehearsal();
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
        let _ui_pass = UiPassTimer(Instant::now());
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
        ui.ctx().set_repaint_floor(self.pace.repaint_floor());
        self.pace.present();
        // The system monitor samples 1 Hz, and the compositor resolves GPU pass timestamps, only
        // while a dock shows their data: a closed dock means a composition does no timestamp work.
        let sysmon = self.layout.is_open(crate::layout::Dock::Stats)
            || self.layout.is_open(crate::layout::Dock::Performance);
        if sysmon != self.sysmon_active {
            self.sysmon_active = sysmon;
            self.engine.set_system_monitor_active(sysmon);
            self.engine.set_gpu_timestamps(sysmon);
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
                let [w, h] = img.size();
                let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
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
        let style = self.settings_win.theme_preview();
        theme::sync(&ctx, style.unwrap_or(&self.settings.ui.theme));
        self.tick(&ctx);
        self.poll_hotkeys(&ctx);
        self.sync_multiview(&ctx);
        self.pace.set_pointer_state(
            ctx.input(|i| i.pointer.any_down()),
            self.eric_advice.is_some(),
        );

        self.sync_title_bar(&ctx);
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
            let level = |id: &str| {
                let s = self.strips.get(id)?;
                Some(crate::mixer::db_to_meter(s.peak[0].max(s.peak[1])))
            };
            self.settings_win.levels = [level("mic"), level("desktop")];
            self.settings_win.hotkey_status = self.hotkeys.status();
            let channels = self.engine.mixer().channels();
            self.settings_win.channels = channels.iter().map(|c| c.name.lock().clone()).collect();
            // The dialog's floor and default size are clamped to the display's usable area, so a
            // 150 % display or a raised UI zoom cannot make it larger than the screen.
            self.settings_win.work_area = self.work_area;
            // What this PC can do, for "reset to recommended" and the canvas warning. Cached inside
            // the engine (one probe per process), so this is a cheap read every frame.
            self.settings_win.facts = self.engine.hardware_facts();
        }
        self.eric_overlay(&ctx);
        self.stop_question(&ctx);
        match self.settings_win.show(&ctx, &probe) {
            SettingsAction::None => {}
            SettingsAction::Reprobe(path) => {
                self.probe = settings_ui::start_probe(&path, ctx.clone());
            }
            SettingsAction::Apply(new) => {
                let new = *new;
                let ffmpeg_changed = new.ffmpeg_path != self.settings.ffmpeg_path;
                let new = self.with_mixer_state(new);
                match self.engine.apply_settings(new.clone()) {
                    Ok(()) => {
                        self.adopt_settings(new);
                        self.settings_win.rebase_baseline();
                        if self.eric_advice.is_some() && self.eric_on_demand {
                            self.start_eric_probes(); // perhaps that was the fix
                        }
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
        self.edit_transform_window(&ctx);
        self.scene_transition_window(&ctx);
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
        if self.setup.is_some() && self.video_devices.is_empty() && !self.setup_looked {
            self.setup_looked = true;
            self.refresh_devices();
        }
        let mic = &self.settings.audio;
        let around = crate::setup::Around {
            cameras: &self.video_devices,
            mic: mic
                .mic_device
                .clone()
                .unwrap_or_else(|| "Your microphone".into()),
            mic_level: mic.mic_enabled.then(|| {
                self.strips
                    .get("mic")
                    .map_or(0.0, |s| crate::mixer::db_to_meter(s.peak[0].max(s.peak[1])))
            }),
        };
        let setup_out = self.setup.as_mut().map(|s| {
            let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
            s.show(&ctx, &probe_state, display, ffmpeg, &around)
        });
        match setup_out {
            Some(crate::setup::Outcome::Obs) => {
                self.setup = None;
                self.setup_dismissed = true;
                self.obs_wizard = Some(crate::obs_import::Wizard::open());
            }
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
                        self.toast("Your new settings are in use", false);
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
            self.eric_rows = rows;
        }
        self.keep_eric_current(&ctx);
        if finished {
            self.eric_probe = None;
        } else if self.eric_probe.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.projector_window(&ctx);
        self.source_projector_window(&ctx);
        self.resize_confirm_window(&ctx);
        self.multiview_window(&ctx);
        self.canvas_keys(&ctx);
        self.history_tick(&ctx);
        self.add_source_window(&ctx);
        self.report_window(&ctx);
        self.update_install_window(&ctx);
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

// ------------------------------------------------------------ shell widgets
//
// The chrome's shared shapes (docs/archive/UI-POLISH.md §6). They are plain shapes on
// an allocated rect: no texture, no extra pass, the same cost class as the
// widgets they replace.

#[cfg(test)]
mod tests {
    use super::{
        audio_slot, device_notice_toasts, hotkey_event, mixer_strip_row, pointer_need,
        strip_audio_slot, HotkeyEvent, PointerNeed,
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
        let mut shown = Default::default();
        // The engine collapses a consecutive run in its own ring; a repeat that survives a take
        // (the ring was empty when the device failed the same way again) is still one report.
        let toasts = device_notice_toasts(vec![failing.clone(), failing.clone()], &mut shown);
        assert_eq!(toasts, vec![(failing.message.clone(), true)]);
        // A later frame's repeat is the same report, not a second toast.
        assert!(device_notice_toasts(vec![failing.clone()], &mut shown).is_empty());
        // What was shown is the notice's own sentence, still naming the device.
        let message = shown[audio_slot(DeviceKind::Input)]
            .as_ref()
            .expect("the first notice is the one kept");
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
        let mut shown = Default::default();
        let toasts = device_notice_toasts(vec![mic.clone(), desk.clone()], &mut shown);
        assert_eq!(
            toasts,
            vec![(mic.message.clone(), true), (desk.message.clone(), true)],
            "in the engine's order, one toast each"
        );
        assert!(toasts[0].0.contains("USB Microphone"));
        assert!(toasts[1].0.contains("Headphones (Realtek Audio)"));
    }

    /// Desktop sound and monitoring use one device. While another app held it, both failed at every
    /// retry, and each made the other's message look new: the warnings came back every five seconds.
    #[test]
    fn two_slots_failing_in_turn_are_told_about_once() {
        use ferrous_audio::{DeviceKind, DeviceNotice};
        let notice = |kind, message: &str| DeviceNotice {
            kind,
            message: message.to_string(),
            error: true,
            serial: 1,
        };
        let mut shown = Default::default();
        let both = vec![
            notice(DeviceKind::Output, "held"),
            notice(DeviceKind::Monitor, "held"),
        ];
        assert_eq!(device_notice_toasts(both.clone(), &mut shown).len(), 1);
        for _ in 0..3 {
            assert!(device_notice_toasts(both.clone(), &mut shown).is_empty());
        }
        // Different words, in turn: each once.
        let mut shown = Default::default();
        let both = vec![
            notice(DeviceKind::Output, "a"),
            notice(DeviceKind::Monitor, "b"),
        ];
        assert_eq!(device_notice_toasts(both.clone(), &mut shown).len(), 2);
        assert!(device_notice_toasts(both, &mut shown).is_empty());
        // Back, then gone again: worth saying again.
        let mut back = notice(DeviceKind::Output, "back");
        back.error = false;
        assert_eq!(device_notice_toasts(vec![back], &mut shown).len(), 1);
        assert_eq!(
            device_notice_toasts(vec![notice(DeviceKind::Output, "a")], &mut shown).len(),
            1
        );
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

    /// The source row's toggle column is fixed: two compact slots plus the 8 pt
    /// insets on both sides leave a name even in a narrow dock (the old layout let
    /// the eye move when the lock appeared, and a long name pushed the column).
    #[test]
    fn a_source_row_keeps_a_fixed_toggle_column() {
        let slots = 2.0 * crate::theme::control_height_compact();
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
        assert_eq!(crate::theme::control_height_compact(), 28.0);
    }

    /// The strip row divides the dock evenly and caps the card; a narrow dock keeps the floor and
    /// scrolls.
    #[test]
    fn mixer_strips_share_the_dock() {
        use crate::mixer::{STRIP_MAX_W, STRIP_MIN_W};
        for n in 1..=8usize {
            let card = mixer_strip_row(1200.0, n, 0.0, n);
            assert!((STRIP_MIN_W..=STRIP_MAX_W).contains(&card), "n={n} {card}");
            let used = card * n as f32 + (n - 1) as f32 * crate::theme::SPACE_S;
            assert!(used <= 1200.0 + 1e-3, "n={n} used={used}");
        }
        // The default dock's four channels fill it: no dead column at the right.
        let card = mixer_strip_row(612.0, 4, 0.0, 4);
        assert!(612.0 - (card * 4.0 + 3.0 * crate::theme::SPACE_S) < 4.0);
        // A group header takes its width out of the share, not off the cards.
        assert!(mixer_strip_row(300.0, 2, 10.0, 3) < mixer_strip_row(300.0, 2, 0.0, 2));
        // A narrow dock: the floor, and the scroll bar takes over.
        assert_eq!(mixer_strip_row(300.0, 6, 0.0, 6), STRIP_MIN_W);
        assert_eq!(mixer_strip_row(500.0, 0, 0.0, 0), 0.0);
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
        apply_output_pick, canvas_edit_switch_ui, canvas_output_switch_ui, canvas_switch_owner,
        toggle_source_visibility,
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
        let bar = Rect::from_min_size(pos2(200.0, 40.0), vec2(420.0, 44.0));
        run_output_switch_in(ctx, settings, bar, events)
    }

    fn run_output_switch_in(
        ctx: &egui::Context,
        settings: &Settings,
        room: Rect,
        events: Vec<egui::Event>,
    ) -> (Option<OutputMode>, egui::FullOutput) {
        // The list fades in; with no wall clock in a test the fade would never finish.
        ctx.global_style_mut(|style| style.animation_time = 0.0);
        let mut picked = None;
        let mut out = ctx.run_ui(raw_input(events), |ui| {
            ui.allocate_space(vec2(820.0, 140.0));
            picked =
                canvas_output_switch_ui(ui, settings, room, egui::Id::new("switch_test_control"));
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
            picked = canvas_edit_switch_ui(
                ui,
                mode,
                ((1920, 1080), has_vertical.then_some((1080, 1920))),
                editing_vertical,
            );
        });
        out.textures_delta.clear(); // no renderer in a test
        (picked, out)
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
                filled[0].contains_rect(current),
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

            // Once the lit part has slid over, it marks the new selection from the settings.
            for _ in 0..20 {
                let _ = run_output_switch(&ctx, &settings, Vec::new());
            }
            let (_, out) = run_output_switch(&ctx, &settings, Vec::new());
            let (text, filled) = painted(&out);
            let now = find(&text, label_of(target));
            assert_eq!(filled.len(), 1);
            assert!(
                filled[0].contains_rect(now),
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

    /// The switch never leaves the room it is given: buttons where they fit, a list that works the
    /// same where they do not, and nothing in a sliver.
    #[test]
    fn the_output_switch_stays_inside_a_narrow_dock() {
        let mut settings = Settings::default();
        settings.video.vertical = Some((1080, 1920));
        settings.output = OutputMode::Both;
        for width in [420.0, 200.0, 112.0, 60.0] {
            let ctx = egui::Context::default();
            let room = Rect::from_min_size(pos2(200.0, 40.0), vec2(width, 34.0));
            let _ = run_output_switch_in(&ctx, &settings, room, Vec::new());
            let (_, out) = run_output_switch_in(&ctx, &settings, room, Vec::new());
            let (text, _) = painted(&out);
            let expected = match width {
                w if w > 400.0 => 3,
                w if w > 100.0 => 1,
                _ => 0,
            };
            // The buttons have an icon each beside their words.
            let is_word = |t: &str| t.chars().any(char::is_alphabetic);
            let words = text.iter().filter(|(t, _)| is_word(t)).count();
            assert_eq!(words, expected, "{width}: {text:?}");
            for (label, rect) in &text {
                assert!(room.contains_rect(*rect), "{width}: {label} is outside");
            }
        }
        // The list picks like the buttons do.
        let ctx = egui::Context::default();
        let room = Rect::from_min_size(pos2(200.0, 40.0), vec2(130.0, 34.0));
        let mut shown = Vec::new();
        for events in [
            Vec::new(),
            click_events(pos2(300.0, 57.0)),
            Vec::new(),
            Vec::new(),
        ] {
            let (picked, out) = run_output_switch_in(&ctx, &settings, room, events);
            assert_eq!(picked, None);
            shown = painted(&out).0;
        }
        let at = find(&shown, "Landscape").center();
        let (picked, _) = run_output_switch_in(&ctx, &settings, room, click_events(at));
        assert_eq!(picked, Some(OutputMode::Landscape));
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
        find(&text, "You're editing");
        let landscape = find(&text, "Landscape");
        find(&text, "Vertical");
        assert_eq!(filled.len(), 1);
        assert!(filled[0].contains_rect(landscape));

        let click = find(&text, "Vertical").center();
        let (picked, _) = run_edit_switch(&ctx, OutputMode::Both, true, false, click_events(click));
        assert_eq!(picked, Some(true), "Vertical selects the 9:16 canvas");
        // The caller stores the pick; the next frame paints that selection.
        let (_, out) = run_edit_switch(&ctx, OutputMode::Both, true, true, Vec::new());
        let (text, filled) = painted(&out);
        let vertical = find(&text, "Vertical");
        assert_eq!(filled.len(), 1);
        assert!(filled[0].contains_rect(vertical));

        let click = find(&text, "Landscape").center();
        let (picked, _) = run_edit_switch(&ctx, OutputMode::Both, true, true, click_events(click));
        assert_eq!(picked, Some(false), "Landscape selects the 16:9 canvas");
        let (_, out) = run_edit_switch(&ctx, OutputMode::Both, true, false, Vec::new());
        let (text, filled) = painted(&out);
        let landscape = find(&text, "Landscape");
        assert_eq!(filled.len(), 1);
        assert!(filled[0].contains_rect(landscape));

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
