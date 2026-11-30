use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use ferrous_capture::{MonitorInfo, WindowInfo};
use ferrous_core::{HotkeyAction, SceneCollection, Settings, SourceConfig, TextAlign, Transform};
use ferrous_engine::{Engine, EngineEvent};

use crate::settings_ui::{self, ProbeState, SettingsAction, SettingsWindow, SharedProbe};
use crate::{fx, theme};
use crate::widgets::{self, fit_rotated, fmt_duration, icon_button, monitor_button, mute_button, open_folder};

mod dock_viewer;

pub use dock_viewer::CORNER_TITLE_H;
use dock_viewer::DockViewer;

mod source_actions;

use source_actions::{source_menu, SourceAction};
mod window_gpu;
mod properties;
mod controls;
mod mixer_dock;
mod sources;
mod projector;
mod library_panel;
mod chrome;
mod dock_panels;
mod actions;
mod start;
mod preview_panel;
mod overlays;

use window_gpu::{register_window_preview, share_window_device};
use crate::transitions_ui::transition_editor;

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
    const ALL: [Template; 5] = [Template::Screen, Template::Chatting, Template::Gameplay, Template::Tutorial, Template::StartingSoon];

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
const HANDLES: [(f32, f32); 8] = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.5, 0.0), (1.0, 0.5), (0.5, 1.0), (0.0, 0.5)];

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

/// See `FerrousApp::starting`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartKind {
    Record,
    Stream,
    Replay,
}

pub struct FerrousApp {
    pub(crate) engine: Engine,
    pub(crate) settings: Settings,
    pub(crate) scenes: SceneCollection,
    saved_scenes: SceneCollection,
    history: crate::history::History,
    last_scene_save: Instant,
    ui_rate: Option<(Instant, u64)>,
    last_ui_frame: Option<Instant>,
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
    drag: Option<Drag>,
    rename: Option<Rename>,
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
    smooth: crate::docks::Smooth,
    setup_dismissed: bool,
    perf_state: crate::docks::PerfState,
    /// Animated meter/fader state per mixer channel.
    strips: HashMap<String, crate::mixer::Strip>,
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
    /// Last state reported to remote clients, to emit change events.
    remote_seen: (usize, bool, bool, bool),
    pub(crate) studio_mode: bool,
    pub(crate) studio_scene: usize,
    studio_tex: Option<TextureHandle>,
    /// Extra windows: a program projector and the scenes multiview.
    projector_open: bool,
    multiview_open: bool,
    multiview_tex: Vec<Option<(u64, TextureHandle)>>,
    logo: TextureHandle,
    studio_serial: u64,
    vertical_tex: Option<TextureHandle>,
    vertical_serial: u64,
    /// Go-live prompt for destinations needing this session's server/key.
    session_prompt: Option<Vec<(String, String, String)>>,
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
}

impl FerrousApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let library = ferrous_core::library::Library::default_root();
        let active = library.active();
        let mut settings = library.load_profile(&active.profile);
        let scenes = library.load_collection(&active.collection);
        let probe = settings_ui::start_probe(&settings.ffmpeg_path, cc.egui_ctx.clone());
        ferrous_link::discovery::start_listening();
        share_window_device(cc, &settings);
        let engine = Engine::start(settings.clone(), scenes.clone());
        {
            let ctx = cc.egui_ctx.clone();
            engine.set_frame_notify(std::sync::Arc::new(move || ctx.request_repaint()));
        }
        let layout = crate::layout::Layout::load_migrated(&mut settings.ui);
        Self {
            layout,
            layout_name: String::new(),
            preview_px: (0, 0),
            preview_sent: None,
            web_frames: Vec::new(),
            webdocks: Default::default(),
            dock_editor: None,
            strips: HashMap::new(),
            engine,
            saved_scenes: scenes.clone(),
            history: crate::history::History::new(&scenes),
            scenes,
            settings,
            last_scene_save: Instant::now(),
            ui_rate: None,
            last_ui_frame: None,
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
            drag: None,
            rename: None,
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
            smooth: Default::default(),
            setup_dismissed: false,
            perf_state: Default::default(),
            remote: None,
            library,
            active,
            wizard: None,
            setup: None,
            import_report: None,
            remote_seen: (usize::MAX, false, false, false),
            studio_mode: false,
            studio_scene: 0,
            studio_tex: None,
            projector_open: false,
            multiview_open: false,
            multiview_tex: Vec::new(),
            logo: crate::brand::logo_texture(&cc.egui_ctx),
            studio_serial: 0,
            vertical_tex: None,
            vertical_serial: 0,
            session_prompt: None,
            starting: Vec::new(),
            controls_compact: false,
            palette: Default::default(),
            preflight: None,
            tour_step: 0,
            troubleshooting: false,
            troubleshooting_filter: String::new(),
            scale_applied: 1.0,
            pending_place: HashMap::new(),
        }
    }

    fn toast(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        self.toasts.retain(|t| t.text != text || t.action.is_some());
        if error {
            log::error!("{text}");
            // Say what to do about it, not what the encoder said.
            if let Some((plain, fix)) = crate::preflight::friendly(&text) {
                self.toasts.push(Toast { text: plain, detail: Some(text), error, action: fix.map(ToastAction::Fix), at: Instant::now() });
                return;
            }
        }
        self.toasts.push(Toast { text, detail: None, error, action: None, at: Instant::now() });
        let extra = self.toasts.len().saturating_sub(5);
        self.toasts.drain(..extra);
    }

    /// A message with an Undo button, for things that were just removed.
    fn toast_undo(&mut self, text: impl Into<String>) {
        // One Undo at a time is enough; older ones would undo the wrong thing.
        self.toasts.retain(|t| t.action != Some(ToastAction::Undo));
        self.toasts.push(Toast { text: text.into(), detail: None, error: false, action: Some(ToastAction::Undo), at: Instant::now() });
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
            .filter(|(_, i)| !matches!(i.source, SourceConfig::Scene { .. } | SourceConfig::Clone { .. }))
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
        self.scenes.scenes.iter_mut().flat_map(|s| s.items.iter_mut()).find(|i| i.id == id)
    }

    fn save_scenes_if_changed(&mut self, force: bool) {
        if self.scenes != self.saved_scenes && (force || self.last_scene_save.elapsed() > Duration::from_secs(2)) {
            if let Err(e) = self.library.save_collection(&self.active.collection, &self.scenes) {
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
                    let Some(id) = other.strip_prefix("source-").and_then(|n| n.parse::<u64>().ok()) else { continue };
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
        if self.selected.is_some_and(|id| !self.scenes.scenes.iter().any(|s| s.items.iter().any(|i| i.id == id))) {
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
                let redo =
                    i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
                (!redo && i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z), redo)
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
        let want = self.settings.remote.enabled.then(|| self.settings.remote.clone());
        let have = self.remote.as_ref().map(|r| r.config.clone());
        if want != have {
            self.remote = None;
            if let Some(cfg) = want {
                match crate::remote::start(&cfg, ctx) {
                    Ok(r) => {
                        self.toast(format!("Remote control listening on port {}", r.server.port()), false);
                        self.remote = Some(r);
                    }
                    Err(e) => {
                        self.toast(format!("Remote control couldn't start on port {}: {e}", cfg.port), true);
                        self.settings.remote.enabled = false;
                    }
                }
            }
        }
        let Some(calls) = self.remote.as_ref().map(|r| r.calls.clone()) else { return };
        for call in calls.try_iter() {
            let reply = self.handle_remote(&call.request_type, &call.data);
            let _ = call.reply.send(reply);
        }
        // Change events.
        let program = self.scenes.current;
        let st = self.engine.status();
        let now = (program, st.recording.active, st.streaming.active, self.studio_mode);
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
                let name = self.scenes.scenes.get(program).map(|s| s.name.clone()).unwrap_or_default();
                r.server.emit("CurrentProgramSceneChanged", intent::SCENES, json!({ "sceneName": name }));
            }
            if before.1 != now.1 {
                let state = if now.1 { "OBS_WEBSOCKET_OUTPUT_STARTED" } else { "OBS_WEBSOCKET_OUTPUT_STOPPED" };
                r.server.emit(
                    "RecordStateChanged",
                    intent::OUTPUTS,
                    json!({ "outputActive": now.1, "outputState": state, "outputPath": st.recording_path.map(|p| p.display().to_string()) }),
                );
            }
            if before.2 != now.2 {
                let state = if now.2 { "OBS_WEBSOCKET_OUTPUT_STARTED" } else { "OBS_WEBSOCKET_OUTPUT_STOPPED" };
                r.server.emit("StreamStateChanged", intent::OUTPUTS, json!({ "outputActive": now.2, "outputState": state }));
            }
            if before.3 != now.3 {
                r.server.emit("StudioModeStateChanged", intent::UI, json!({ "studioModeEnabled": now.3 }));
            }
        }
    }

    fn dock_contents(&mut self, ui: &mut egui::Ui, d: crate::docks::Dock) {
        use crate::docks::Dock;
        match d {
            Dock::Scenes => self.scenes_dock(ui),
            Dock::Sources => self.sources_dock(ui),
            Dock::Controls => self.controls_dock(ui),
            Dock::Mixer => self.mixer_dock(ui),
            Dock::Preview | Dock::Vertical => self.canvas_dock(ui, d),
            Dock::Custom(id) => self.custom_dock(ui, id),
            Dock::Properties => {
                if self.selected.is_none() {
                    theme::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        widgets::dock_title(ui, "Properties");
                        ui.label(RichText::new("Select a source to edit it.").small().color(theme::muted()));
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
                    record_kbps_setting: match self.settings.effective_record_encoder().rate_control {
                        ferrous_core::RateControl::Cbr | ferrous_core::RateControl::Vbr => self.settings.effective_record_encoder().bitrate_kbps,
                        _ => 40_000,
                    },
                    replay_active: self.engine.is_replay_active(),
                    channels: mixer.channels().iter().map(|c| (c.name.lock().clone(), c.buffered_ms(), c.active())).collect(),
                    links: self.engine.link_stats(),
                    remote_clients: self.remote.as_ref().map(|r| r.server.client_count()),
                    fps_target: self.settings.video.fps,
                };
                crate::docks::stats_dock(ui, &input, &mut self.settings.ui, &mut self.smooth);
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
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
                crate::docks::perf_dock(ui, &mut self.perf_state, &rows, &outputs, &sys, fps, &mut self.settings.ui, &mut self.smooth);
            }
        }
    }

    /// The program preview to draw: the compositor's own texture when it shares this window's device,
    /// else the uploaded copy.
    fn program_texture(&self) -> Option<egui::TextureId> {
        self.window_preview.map(|(_, id)| id).or_else(|| self.preview_tex.as_ref().map(|t| t.id()))
    }

    /// Each mixer channel's monitoring mode (0 off, 1 monitor only, 2 monitor and output), from
    /// where it is saved: the device settings for Desktop/Mic, the scene item for a source.
    fn channel_monitors(&self) -> std::collections::HashMap<String, u8> {
        let mut m = std::collections::HashMap::new();
        m.insert("desktop".to_string(), self.settings.audio.desktop_monitor);
        m.insert("mic".to_string(), self.settings.audio.mic_monitor);
        for it in self.scenes.scenes.iter().flat_map(|s| &s.items) {
            m.entry(format!("source-{}", it.id)).or_insert(it.audio_monitor);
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
                        self.toast("Monitoring desktop audio on the same device you hear it on will echo.", false);
                    }
                } else {
                    self.settings.audio.mic_monitor = mode;
                }
                if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                    self.toast(e.to_string(), true);
                }
            }
            other => {
                let item_id: Option<u64> = other.strip_prefix("source-").and_then(|n| n.parse().ok());
                if let Some(it) = item_id.and_then(|i| self.item_mut(i)) {
                    it.audio_monitor = mode;
                }
            }
        }
    }

    /// The mixer owns fader and mute state (and the device filter chains are
    /// edited from the mixer too); settings copied before those changed must
    /// not roll them back.
    fn with_mixer_state(&self, mut new: Settings) -> Settings {
        let (a, b) = (&self.settings.audio, &mut new.audio);
        (b.desktop_volume, b.mic_volume, b.desktop_muted, b.mic_muted) = (a.desktop_volume, a.mic_volume, a.desktop_muted, a.mic_muted);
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

        if vertical_was_off && self.settings.video.vertical.is_some() {
            self.layout.open(crate::layout::Dock::Vertical);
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
        self.toast(if simple { "Simple mode: just the essentials." } else { "Advanced mode: every panel and menu." }, false);
    }

    /// Start (or stop) recording / streaming from a button: when starting,
    /// look for the usual problems first.
    fn request_start(&mut self, kind: crate::preflight::Kind) {
        use crate::preflight::Kind;
        let (active, action) = match kind {
            Kind::Record => (self.engine.is_recording(), HotkeyAction::ToggleRecording),
            Kind::Stream => (self.engine.is_streaming(), HotkeyAction::ToggleStreaming),
        };
        if self.is_starting(if kind == Kind::Record { StartKind::Record } else { StartKind::Stream }) {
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
        let muted = |id: &str| channels.iter().find(|c| c.id == id && c.active()).map(|c| c.muted());
        let (working, found) = match &*self.probe.lock() {
            ProbeState::Done(p) => (Some(p.working.iter().map(|e| e.name.to_string()).collect()), true),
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
                if let Some(c) = self.engine.mixer().channels().into_iter().find(|c| c.id == id) {
                    c.set_muted(false);
                }
            }
            Fix::AddSource => self.add_source.open(),
        }
    }

    fn preflight_window(&mut self, ctx: &egui::Context) {
        use crate::preflight::{Kind, Severity};
        let Some((kind, checks)) = &self.preflight else { return };
        let kind = *kind;
        let checks = checks.clone();
        let (mut go, mut cancel, mut fix) = (false, false, None);
        let blocked = checks.iter().any(|c| c.severity == Severity::Error);
        egui::Window::new(if kind == Kind::Stream { "Before you go live" } else { "Before you record" })
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([460.0, 0.0])
            .show(ctx, |ui| {
                ui.label(RichText::new(if blocked { "Something needs fixing first:" } else { "Worth a look before you start:" }).strong());
                ui.add_space(4.0);
                for c in &checks {
                    let (icon, color) = if c.severity == Severity::Error { ("⛔", theme::live()) } else { ("⚠", theme::warn()) };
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
                        let label = if kind == Kind::Stream { "Go live anyway" } else { "Record anyway" };
                        if ui.add_enabled(!blocked, egui::Button::new(label)).on_disabled_hover_text("Fix the ⛔ items first.").clicked() {
                            go = true;
                        }
                    });
                });
            });
        if cancel {
            self.preflight = None;
        } else if go {
            self.preflight = None;
            self.perform(if kind == Kind::Stream { HotkeyAction::ToggleStreaming } else { HotkeyAction::ToggleRecording });
        } else if let Some(f) = fix {
            self.apply_fix(f);
            // Look again, so a fixed problem disappears from the list.
            let again = self.run_preflight(kind);
            self.preflight = if again.is_empty() { None } else { Some((kind, again)) };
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
            ("🖥", "My screen", Kind::Display, "Everything on your monitor."),
            ("🪟", "A window", Kind::Window, "One program's window."),
            ("🎮", "A game", Kind::Game, "A game that's running (best quality for games)."),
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
                        p.rect_stroke(rect, 8.0, Stroke::new(1.0, theme::accent()), StrokeKind::Inside);
                    }
                    p.text(rect.center() - Vec2::new(0.0, 10.0), Align2::CENTER_CENTER, icon, egui::FontId::proportional(20.0), theme::text());
                    p.text(rect.center() + Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, label, egui::FontId::proportional(13.0), theme::text());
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
            let Some(((w, h), _)) = self.engine.source_info(id) else { continue };
            if w == 0 || h == 0 {
                continue;
            }
            let place = self.pending_place.remove(&id).unwrap();
            let t = match place {
                Place::Fill => Transform::fit_to(w, h, cw as u32, ch as u32),
                Place::Corner(frac) => {
                    let s = cw * frac / w as f32;
                    let margin = cw * 0.02;
                    Transform { x: cw - w as f32 * s - margin, y: ch - h as f32 * s - margin, scale_x: s, scale_y: s, ..Transform::default() }
                }
                Place::Center => Transform { x: (cw - w as f32) / 2.0, y: (ch - h as f32) / 2.0, ..Transform::default() },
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
            Item::new(Cmd::ToggleRecording, if rec { "Stop recording" } else { "Start recording" }, "Action", "record capture save video"),
            Item::new(Cmd::ToggleStreaming, if live { "Stop streaming" } else { "Go live (start streaming)" }, "Action", "stream broadcast twitch youtube"),
            Item::new(Cmd::OpenSettings, "Open settings", "Action", "preferences options"),
            Item::new(Cmd::OpenRecordings, "Open the recordings folder", "Action", "videos files saved"),
            Item::new(
                Cmd::ToggleMode,
                if self.settings.ui.simple_mode { "Switch to Advanced mode" } else { "Switch to Simple mode" },
                "Action",
                "layout panels easy more controls",
            ),
            Item::new(Cmd::Undo, "Undo", "Action", "back revert ctrl+z"),
            Item::new(Cmd::Redo, "Redo", "Action", "forward ctrl+y"),
            Item::new(Cmd::NewScene, "New scene", "Scene", "add create"),
            Item::new(Cmd::ToggleReplay, "Start / stop the replay buffer", "Action", "instant replay clip"),
            Item::new(Cmd::SaveReplay, "Save a replay clip", "Action", "instant replay"),
            Item::new(Cmd::Tour, "Take the quick tour", "Help", "guide start learn"),
            Item::new(Cmd::Troubleshooting, "Troubleshooting: something isn't working", "Help", "help problem fix black screen no sound lag"),
            Item::new(Cmd::Presets, "Recording presets and benchmark", "Action", "quality compare test speed"),
        ];
        if !self.settings.ui.simple_mode {
            v.push(Item::new(Cmd::StudioMode, "Studio mode on / off", "Action", "preview transition"));
        }
        for (i, sc) in self.scenes.scenes.iter().enumerate() {
            v.push(Item::new(Cmd::SwitchScene(i), format!("Switch to scene: {}", sc.name), "Scene", "go show"));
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
            v.push(Item::new(Cmd::AddSource(k.clone()), format!("Add source: {}", k.title()), "Source", words));
        }
        if let Some(id) = self.selected {
            if let Some(it) = self.edit_scene().items.iter().find(|i| i.id == id) {
                v.push(Item::new(Cmd::DuplicateSource, format!("Duplicate “{}”", it.name), "Source", "copy clone"));
                v.push(Item::new(Cmd::ToggleSourceVisible, format!("{} “{}”", if it.visible { "Hide" } else { "Show" }, it.name), "Source", "eye visible"));
                v.push(Item::new(Cmd::RemoveSource, format!("Remove “{}”", it.name), "Source", "delete"));
            }
        }
        for (name, tab, words) in settings_ui::index() {
            v.push(Item::new(Cmd::SettingsTab(tab), format!("Setting: {name}"), "Settings", words));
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
            Cmd::Presets => self.settings_win.open_at(&self.settings, &self.scenes, "recording"),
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
        theme::sync_access(ctx, self.settings.ui.high_contrast, self.settings.ui.meter_patterns, self.settings.ui.motion == 0);

        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette.toggle();
        }
        if self.palette.open {
            let items = self.palette_items();
            if let Some(cmd) = self.palette.show(ctx, &items) {
                self.run_command(cmd);
            }
        }
        self.preflight_window(ctx);
        crate::help::troubleshooting(ctx, &mut self.troubleshooting, &mut self.troubleshooting_filter);

        let first_run_over = self.settings.ui.setup_done || self.setup_dismissed;
        if !self.settings.ui.tour_done && first_run_over && self.setup.is_none() && self.wizard.is_none() {
            let progress = crate::help::Progress { has_source: self.scenes.scenes.iter().any(|s| !s.items.is_empty()), recording: self.engine.is_recording() };
            if let crate::help::TourEvent::Done = crate::help::tour(ctx, &mut self.tour_step, progress) {
                self.settings.ui.tour_done = true;
                let _ = self.library.save_profile(&self.active.profile, &self.settings);
            }
        }
    }
}

impl eframe::App for FerrousApp {
    /// egui's own layout state (panel sizes, floating windows) is saved by
    /// eframe; we also save settings so dock visibility survives a crash.
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        let _ = self.library.save_profile(&self.active.profile, &self.settings);
    }

    fn auto_save_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(10)
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.fix_tiny_window(ui.ctx());
        // The window redraws at most `max_fps` times a second, however many things ask for a repaint
        // (preview frames, meters, input): on a 240 Hz display it otherwise drew ~190 frames a second.
        if self.settings.ui.max_fps > 0 {
            if let Some(last) = self.last_ui_frame {
                let min_frame = Duration::from_secs_f64(1.0 / f64::from(self.settings.ui.max_fps));
                if let Some(wait) = min_frame.checked_sub(last.elapsed()) {
                    std::thread::sleep(wait);
                }
            }
        }
        self.last_ui_frame = Some(Instant::now());
        let ctx = ui.ctx().clone();
        // Ctrl+Shift+F12: save a PNG of this window (for bug reports and docs) under the settings folder.
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::F12)) {
            ctx.request_screenshot(move |img| {
                let dir = ferrous_core::paths::config_dir().join("screenshots");
                let _ = std::fs::create_dir_all(&dir);
                let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                let path = dir.join(format!("Ferrous Studio {stamp}.png"));
                let [w, h] = img.size;
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                let msg = match image::RgbaImage::from_raw(w as u32, h as u32, rgba).map(|i| i.save(&path)) {
                    Some(Ok(())) => format!("Screenshot saved to {}", path.display()),
                    Some(Err(e)) => format!("Couldn't save the screenshot: {e}"),
                    None => "Couldn't save the screenshot".to_string(),
                };
                log::info!("{msg}");
            });
        }
        let (tid, tglass, tmotion) = match self.settings_win.theme_preview() {
            Some((i, g, m)) => (i.to_string(), g, m),
            None => (self.settings.ui.theme.clone(), self.settings.ui.glass, self.settings.ui.motion),
        };
        theme::set_active(ctx.input(|i| i.viewport().focused.unwrap_or(true) && !i.viewport().minimized.unwrap_or(false)));
        theme::sync(&ctx, &tid, tglass, tmotion);
        theme::paint_backdrop(&ctx);
        let weather = theme::weather();
        if let Some((level, storm)) = weather {
            fx::step(&ctx, level, storm);
        } else if theme::glassy() && tmotion > 0 && theme::animated() && theme::is_moving() {
            ctx.request_repaint_after(std::time::Duration::from_millis(if tmotion >= 2 { 16 } else { 33 }));
        }
        self.tick(&ctx);

        egui::Panel::top("top").frame(egui::Frame::new().fill(theme::chrome()).inner_margin(egui::Margin::symmetric(12, 8))).show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(theme::chrome()).inner_margin(egui::Margin::symmetric(12, 4)))
            .show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::chrome())).show(ui, |ui| self.dock_area(ui));
        if weather.is_some() {
            fx::paint(&ctx, theme::accent().lerp_to_gamma(Color32::WHITE, 0.45));
        }

        let probe = self.probe.lock().clone();
        if self.settings_win.open {
            self.settings_win.link_ports = self.engine.link_stats().into_iter().map(|(n, p, _)| (n, p)).collect();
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
                        if let Err(e) = self.library.save_profile(&self.active.profile, &self.settings) {
                            self.toast(format!("Couldn't save settings: {e}"), true);
                        }
                        if ffmpeg_changed {
                            self.probe = settings_ui::start_probe(&self.settings.ffmpeg_path, ctx.clone());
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
        self.session_prompt_window(&ctx);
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
            .unwrap_or((self.settings.video.base_width, self.settings.video.base_height));
        let ffmpeg = ferrous_encode::ffmpeg::locate(&self.settings.ffmpeg_path);
        let setup_out = self.setup.as_mut().map(|s| s.show(&ctx, &probe_state, display, ffmpeg));
        match setup_out {
            Some(crate::setup::Outcome::Close { completed }) => {
                self.setup = None;
                self.setup_dismissed = true;
                if completed {
                    self.settings.ui.setup_done = true;
                    let _ = self.library.save_profile(&self.active.profile, &self.settings);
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
                        let _ = self.library.save_profile(&self.active.profile, &self.settings);
                        self.toast("Benchmark recommendations applied", false);
                    }
                    Err(e) => self.toast(e.to_string(), true),
                }
            }
            _ => {}
        }
        let outcome = self.wizard.as_mut().map(|w| w.show(&ctx, &probe_state, &self.monitors));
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
                            let _ = self.library.save_profile(&self.active.profile, &self.settings);
                            self.toast("Auto-configuration applied", false);
                        }
                        Err(e) => self.toast(e.to_string(), true),
                    }
                }
            }
        }
        self.helpers(&ctx);
        self.projector_window(&ctx);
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
        let _ = self.library.save_profile(&self.active.profile, &self.settings);
    }
}

/// Which part of a source's properties to show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PropsPart {
    All,
    Settings,
    Filters,
}
