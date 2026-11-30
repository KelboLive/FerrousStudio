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

    fn tick(&mut self, ctx: &egui::Context) {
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
        for problem in self.hotkeys.sync(&self.settings.hotkeys) {
            self.toast(problem, true);
        }
        for action in self.hotkeys.poll() {
            self.perform(action);
        }
        self.tick_remote(ctx);
        // Resolve OBS-imported layouts once each source's size is known.
        let pending: Vec<u64> = self.scenes.scenes.iter().flat_map(|s| &s.items).filter(|i| i.pending_layout.is_some()).map(|i| i.id).collect();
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
            register_window_preview(rs, self.engine.window_vertical_preview(), &mut self.window_vertical);
        }
        if let Some(p) = self.engine.preview() {
            if p.serial != self.preview_serial {
                self.preview_serial = p.serial;
                let img = ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
                match &mut self.preview_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => t.set(img, TextureOptions::LINEAR),
                    _ => self.preview_tex = Some(ctx.load_texture("preview", img, TextureOptions::LINEAR)),
                }
            }
        }
        if let Some(p) = self.engine.vertical_preview().filter(|_| self.vertical_size().is_some()) {
            if p.serial != self.vertical_serial {
                self.vertical_serial = p.serial;
                let img = ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
                match &mut self.vertical_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => t.set(img, TextureOptions::LINEAR),
                    _ => self.vertical_tex = Some(ctx.load_texture("vertical", img, TextureOptions::LINEAR)),
                }
            }
        }
        self.engine.set_studio_scene(self.studio_mode.then(|| self.edit_index()));
        self.engine.set_multiview(self.multiview_open);
        let thumbs = if self.multiview_open { self.engine.multiview_thumbs() } else { Vec::new() };
        self.multiview_tex.resize_with(thumbs.len(), || None);
        for (slot, thumb) in self.multiview_tex.iter_mut().zip(&thumbs) {
            let Some(p) = thumb else { continue };
            if slot.as_ref().is_some_and(|(serial, _)| *serial == p.serial) {
                continue;
            }
            let img = ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
            match slot {
                Some((s, t)) if t.size() == [p.width as usize, p.height as usize] => {
                    t.set(img, TextureOptions::LINEAR);
                    *s = p.serial;
                }
                _ => *slot = Some((p.serial, ctx.load_texture("multiview", img, TextureOptions::LINEAR))),
            }
        }
        if let Some(p) = self.engine.studio_preview().filter(|_| self.studio_mode) {
            if p.serial != self.studio_serial {
                self.studio_serial = p.serial;
                let img = ColorImage::from_rgba_premultiplied([p.width as usize, p.height as usize], &p.rgba);
                match &mut self.studio_tex {
                    Some(t) if t.size() == [p.width as usize, p.height as usize] => t.set(img, TextureOptions::LINEAR),
                    _ => self.studio_tex = Some(ctx.load_texture("studio", img, TextureOptions::LINEAR)),
                }
            }
        }
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_secs(if t.error || t.action.is_some() { 10 } else { 5 }));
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
        let (inner, monitor, minimized) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().monitor_size, i.viewport().minimized));
        let Some(r) = inner else { return };
        self.window_checked = true;
        if minimized == Some(true) || (r.width() >= 960.0 && r.height() >= 600.0) {
            return;
        }
        let size = egui::vec2(1440.0, 860.0);
        log::info!("window restored at {:.0}x{:.0}; resetting it to {:.0}x{:.0}", r.width(), r.height(), size.x, size.y);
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
                ui.menu_button("Profile", |ui| self.library_menu(ui, ferrous_core::library::Kind::Profile));
                ui.menu_button("Scene Collection", |ui| self.library_menu(ui, ferrous_core::library::Kind::Collection));
            }
            if !simple {
                ui.menu_button("View", |ui| {
                    ui.label(RichText::new("Docks").strong());
                    if crate::docks::view_menu(ui, &mut self.layout, &mut self.settings.ui, &mut self.layout_name) {
                        self.dock_editor = Some(self.settings.ui.custom_docks.clone());
                    }
                    ui.separator();
                    ui.label(RichText::new("Monitoring windows").strong());
                    if ui
                        .checkbox(&mut self.projector_open, "Program projector")
                        .on_hover_text("A window with the live program. Drag it to another monitor and double-click it for full screen.")
                        .changed()
                    {
                        ui.close();
                    }
                    if ui
                        .checkbox(&mut self.multiview_open, "Multiview (all scenes)")
                        .on_hover_text("Every scene at once; click one to switch. Starts the sources of scenes that aren't live while it's open.")
                        .changed()
                    {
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
                    if ui
                        .add_enabled(dll.as_ref().is_some_and(|d| d.exists()), egui::Button::new(label))
                        .on_hover_text("Registers Ferrous Studio's camera with Windows (asks for administrator rights once)")
                        .clicked()
                    {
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
            ui.menu_button("Edit", |ui| {
                ui.add_enabled_ui(self.selected.is_some(), |ui| {
                    ui.menu_button("Transform", |ui| {
                        let mut act: Option<fn(&mut Transform)> = None;
                        if ui.button("Rotate 90° clockwise").clicked() {
                            act = Some(|t| t.rotation = (t.rotation + 90.0).rem_euclid(360.0));
                        }
                        if ui.button("Rotate 90° counter-clockwise").clicked() {
                            act = Some(|t| t.rotation = (t.rotation - 90.0).rem_euclid(360.0));
                        }
                        if ui.button("Rotate 180°").clicked() {
                            act = Some(|t| t.rotation = (t.rotation + 180.0).rem_euclid(360.0));
                        }
                        if widgets::tip(ui.button("Reset rotation"), "Reset rotation").clicked() {
                            act = Some(|t| t.rotation = 0.0);
                        }
                        ui.separator();
                        let fit = widgets::tip(ui.button("Fit to screen"), "Fit to screen").clicked();
                        let center = widgets::tip(ui.button("Center on screen"), "Center on screen").clicked();
                        if let Some(id) = self.selected {
                            let size = self.engine.source_info(id).map(|i| i.0).filter(|s| s.0 > 0);
                            let (cw, ch) = self.canvas_size();
                            if let Some(it) = self.item_mut(id).filter(|it| !it.locked) {
                                let t = &mut it.transform;
                                if let Some(f) = act {
                                    f(t);
                                }
                                if let Some((w, h)) = size {
                                    if fit {
                                        *t = fit_rotated(t, w, h, cw, ch);
                                    }
                                    if center {
                                        let (ow, oh) = t.output_size(w, h);
                                        t.x = ((cw - ow) / 2.0).round();
                                        t.y = ((ch - oh) / 2.0).round();
                                    }
                                }
                            }
                        }
                        if act.is_some() || fit || center {
                            ui.close();
                        }
                    });
                });
                ui.separator();
                if ui.button("Settings…").clicked() {
                    self.settings_win.open_with(&self.settings, &self.scenes);
                    ui.close();
                }
            });
            ui.menu_button("Help", |ui| {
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
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Simple / Advanced, always one click away.
                let mut simple_now = self.settings.ui.simple_mode;
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(!simple_now, "Advanced")
                        .on_hover_text("Every panel and menu: studio mode, transitions, filters, stats, more.")
                        .clicked()
                    {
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
                ui.label(RichText::new(format!("{} late frames", st.lagged_frames)).small().color(theme::warn()));
            }
            for (name, o) in [("stream", &st.streaming), ("rec", &st.recording)] {
                if o.active {
                    ui.separator();
                    let total = (o.frames_written + o.frames_skipped).max(1);
                    let pct = o.frames_skipped as f32 * 100.0 / total as f32;
                    let speed_color = if o.speed > 0.0 && o.speed < 0.97 { theme::warn() } else { theme::muted() };
                    ui.label(small(format!("{name}: {:.0} kb/s · skipped {} ({pct:.1}%)", o.bitrate_kbps, o.frames_skipped)));
                    ui.label(RichText::new(format!("{:.2}x", o.speed)).small().color(speed_color))
                        .on_hover_text("Encoder speed vs real time. Below 1.0x means the encoder is overloaded.");
                }
            }
        });
    }

    // ------------------------------------------------------- left: scenes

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

    /// Starts an output on a helper thread; its message is shown when it's done (see `poll_starts`).
    fn start_in_background(&mut self, kind: StartKind, start: impl FnOnce(ferrous_engine::Control) -> (String, bool) + Send + 'static) {
        let control = self.engine.control();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new().name(format!("start {kind:?}")).spawn(move || {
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
                } else if self.settings.destinations.iter().any(|d| d.enabled && d.ask_each_time) {
                    self.session_prompt = Some(
                        self.settings
                            .destinations
                            .iter()
                            .filter(|d| d.enabled && d.ask_each_time)
                            .map(|d| (d.name.clone(), String::new(), String::new()))
                            .collect(),
                    );
                } else if self.settings.stream.key.trim().is_empty() && self.settings.stream.server.starts_with("rtmp") {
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
                if let Some(ch) = self.engine.mixer().channels().into_iter().find(|c| *c.name.lock() == channel) {
                    ch.set_muted(!ch.muted());
                }
            }
        }
    }

    /// +1 = toward the top of the list (drawn later / on top).
    /// Carries out a choice from a source's right-click menu.
    /// `vert`: chosen on the vertical canvas, where visibility and the
    /// transform commands apply to that canvas's own layout.
    fn source_action(&mut self, id: u64, action: SourceAction, vert: bool) {
        self.selected = Some(id);
        let (cw, ch) = if vert { self.vertical_size().unwrap_or_else(|| self.canvas_size()) } else { self.canvas_size() };
        let size = self.engine.source_info(id).map(|(s, _)| s);
        match action {
            SourceAction::Properties => self.props_win = Some(id),
            SourceAction::Filters => self.filters_win = Some(id),
            SourceAction::Rename => {
                let name = self.item_mut(id).map(|i| i.name.clone()).unwrap_or_default();
                self.rename = Some(Rename::Item(id, name));
            }
            SourceAction::Duplicate => {
                let scene = self.edit_index();
                if let Some(new) = self.scenes.duplicate_item(scene, id) {
                    self.selected = Some(new);
                    self.toast("Duplicated as a clone of the same source (no second capture).".to_string(), false);
                }
            }
            SourceAction::Remove => {
                let name = self.item_mut(id).map(|i| i.name.clone()).unwrap_or_default();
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
                    if let Some(p) = self.edit_scene_mut().vertical_placement_mut(id, (w as u32, h as u32), (mw as u32, mh as u32)) {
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
            SourceAction::ToggleKeepRunning => {
                if let Some(i) = self.item_mut(id) {
                    i.keep_running = !i.keep_running;
                }
            }
            SourceAction::RotateCw | SourceAction::RotateCcw => {
                let step = if action == SourceAction::RotateCw { 90.0 } else { -90.0 };
                self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| t.rotation = (t.rotation + step).rem_euclid(360.0));
            }
            SourceAction::ResetCrop => self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| t.crop = [0; 4]),
            SourceAction::ResetTransform => self.set_layout(vert, id, size.unwrap_or((0, 0)), |t| *t = Transform::default()),
            SourceAction::FitToScreen | SourceAction::StretchToScreen | SourceAction::CenterOnScreen => {
                let Some((w, h)) = size.filter(|(w, _)| *w > 0) else { return };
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
                        t.x = (cw - ow) / 2.0;
                        t.y = (ch - oh) / 2.0;
                    }
                });
            }
        }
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
            let title = if filters { format!("Filters for '{name}'") } else { format!("Properties for '{name}'") };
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
                    egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
                        ui.set_width(440.0);
                        self.properties_contents(ui, id, if filters { PropsPart::Filters } else { PropsPart::Settings });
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

    /// Every card is a dock: drag a tab to snap it beside, above, below or
    /// into another dock, or out of the window to float it.
    fn dock_area(&mut self, ui: &mut egui::Ui) {
        let style = crate::layout::style(ui.style().as_ref());
        let locked = self.settings.ui.lock_layout || self.settings.ui.simple_mode;
        let mates = self.layout.mates();
        let mut tree = std::mem::replace(&mut self.layout.tree, egui_stack::DockState::new(Vec::new()));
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
        let mut viewer = DockViewer { app: self, mates, closed: Vec::new(), locked, solo, close: Vec::new() };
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
        self.layout.store(&mut self.settings.ui);
    }

    /// A custom browser dock. On Windows the live page (a WebView2 child
    /// window) is placed over this rect after the frame is drawn; what's
    /// painted here shows while it loads, or while something covers it.
    fn custom_dock(&mut self, ui: &mut egui::Ui, id: u32) {
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, egui::Sense::hover());
        ui.painter().rect_filled(rect, 0.0, theme::bg());
        let Some(cfg) = self.settings.ui.custom_docks.iter().find(|c| c.id == id).cloned() else {
            ui.put(rect, egui::Label::new(RichText::new("This dock was removed.").color(theme::muted())));
            return;
        };
        let url = crate::webdock::normalize_url(&cfg.url);
        let error = self.webdocks.error(id).map(str::to_string);
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(12.0)), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((rect.height() / 2.0 - 50.0).max(0.0));
                if url.is_empty() {
                    ui.label(RichText::new("No address set").strong());
                    ui.label(RichText::new("View → Docks → Custom Browser Docks…").small().color(theme::muted()));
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
                        ui.label(RichText::new("Live pages in docks need Windows (WebView2).").small().color(theme::muted()));
                    }
                }
                ui.label(RichText::new(&url).small().monospace().color(theme::muted()));
                if (error.is_some() || cfg!(not(windows))) && ui.button("Open in browser").clicked() {
                    crate::webdock::open_external(&url);
                }
            });
        });
        self.web_frames.push(crate::webdock::WebFrame { id, url, rect: rect.intersect(ui.clip_rect()), layer: ui.layer_id() });
    }

    /// View → Docks → Custom Browser Docks…: add, rename, re-point or
    /// remove docks that show a web page.
    fn custom_docks_window(&mut self, ctx: &egui::Context) {
        let Some(draft) = self.dock_editor.as_mut() else { return };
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
                        (
                            "Twitch Activity Feed",
                            "https://dashboard.twitch.tv/popout/u/CHANNEL/stream-manager/activity-feed",
                            "Replace CHANNEL with your channel name",
                        ),
                        ("YouTube Live Chat", "https://www.youtube.com/live_chat?is_popout=1&v=VIDEO_ID", "Replace VIDEO_ID with your stream's video id"),
                    ] {
                        if ui.button(name).on_hover_text(tip).clicked() {
                            draft.push(ferrous_core::CustomDock { id: next_id, name: name.into(), url: url.into() });
                            ui.close();
                        }
                    }
                });
            });
            ui.label(
                RichText::new("StreamElements, Streamlabs and other services give you a dock or popout URL in their dashboards.").small().color(theme::muted()),
            );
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
            let _ = self.library.save_profile(&self.active.profile, &self.settings);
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
                p.text(full.center() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, "This scene is empty", egui::FontId::proportional(22.0), theme::text());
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
        let left = Rect::from_min_size(full.min + Vec2::new(0.0, 22.0), Vec2::new(half, full.height() - 22.0));
        let mid = Rect::from_min_size(full.min + Vec2::new(half, 0.0), Vec2::new(mid_w, full.height()));
        let right = Rect::from_min_size(full.min + Vec2::new(half + mid_w, 22.0), Vec2::new(half, full.height() - 22.0));
        let p = ui.painter();
        p.text(left.center_top() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, "PREVIEW", egui::FontId::proportional(12.0), theme::muted());
        p.text(right.center_top() - Vec2::new(0.0, 12.0), Align2::CENTER_CENTER, "PROGRAM", egui::FontId::proportional(12.0), theme::live());
        self.preview(ui, left);
        self.program_view(ui, right);
        ui.scope_builder(egui::UiBuilder::new().max_rect(mid.shrink2(Vec2::new(10.0, 0.0))), |ui| {
            ui.add_space(full.height() / 2.0 - 70.0);
            let t = &mut self.scenes.transition;
            if ui
                .add_sized([ui.available_width(), 34.0], egui::Button::new(RichText::new("Transition ▶").strong()).fill(theme::accent().linear_multiply(0.5)))
                .on_hover_text("Sends the preview scene to the live output using the chosen transition.")
                .clicked()
            {
                self.scenes.current = self.studio_scene.min(self.scenes.scenes.len() - 1);
            }
            ui.add_space(6.0);
            transition_editor(ui, "tkind", t);
        });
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
            painter.image(id, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        painter.rect_stroke(rect, 0, Stroke::new(1.5, theme::live()), StrokeKind::Outside);
    }

    /// Remembers how many pixels wide a preview was drawn this frame, so the
    /// engine renders it at exactly that size (and only while it's shown).
    fn note_preview_drawn(&mut self, ui: &egui::Ui, rect: Rect, vert: bool) {
        let px = (rect.width() * ui.ctx().pixels_per_point()).round() as u32;
        let slot = if vert { &mut self.preview_px.1 } else { &mut self.preview_px.0 };
        *slot = (*slot).max(px.max(1));
        // It just became visible: apply that next frame rather than waiting
        // for the slow UI tick, since no preview frames are coming to wake us.
        if self.preview_sent.is_some_and(|c| !c.enabled) && self.settings.ui.preview_enabled {
            ui.ctx().request_repaint();
        }
    }

    fn preview_disabled_overlay(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let painter = ui.painter_at(rect);
        painter.text(rect.center() - Vec2::new(0.0, 14.0), Align2::CENTER_CENTER, "Preview disabled", egui::FontId::proportional(16.0), theme::muted());
        let b = Rect::from_center_size(rect.center() + Vec2::new(0.0, 16.0), Vec2::new(130.0, 26.0));
        if ui.put(b, egui::Button::new("Enable preview")).clicked() {
            self.settings.ui.preview_enabled = true;
        }
    }

    /// Tells the engine what preview the UI will actually show: none while
    /// disabled, minimised or with no preview dock on screen; otherwise at
    /// the size it was drawn last frame and at the chosen rate.
    fn sync_preview_config(&mut self, ctx: &egui::Context) {
        let minimised = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let (main_px, vert_px) = std::mem::take(&mut self.preview_px);
        let (cw, _) = self.canvas_size();
        let vw = self.vertical_size().map(|(w, _)| w).unwrap_or(1080.0);
        // Rounded up to 64 px so resizing a dock doesn't change it every frame.
        let fit = |px: u32, max: f32| -> u32 { (px.div_ceil(64) * 64).clamp(160, (max as u32).max(160)) };
        let cfg = ferrous_engine::PreviewConfig {
            enabled: self.settings.ui.preview_enabled && (!minimised || self.projector_open) && (main_px > 0 || vert_px > 0 || self.projector_open),
            // Nothing on screen shows the main canvas (its Preview dock closed, vertical-only): don't
            // draw its preview at all.
            main: main_px > 0 || self.projector_open,
            vertical: vert_px > 0,
            max_fps: self.settings.ui.preview_max_fps,
            width: if main_px > 0 { fit(main_px, cw) } else { self.preview_sent.map_or(1280, |c| c.width) },
            vertical_width: if vert_px > 0 { fit(vert_px, vw) } else { self.preview_sent.map_or(720, |c| c.vertical_width) },
        };
        if self.preview_sent != Some(cfg) {
            self.engine.set_preview_config(cfg);
            self.preview_sent = Some(cfg);
        }
    }

    fn vertical_size(&self) -> Option<(f32, f32)> {
        self.engine.settings().video.vertical.map(|(w, h)| ((w & !1) as f32, (h & !1) as f32))
    }

    /// An item's transform and visibility on the main or vertical canvas.
    fn layout_of(&self, vert: bool, item: &ferrous_core::SceneItem, size: (u32, u32)) -> (Transform, bool) {
        match (vert, self.vertical_size()) {
            (true, Some((w, h))) => {
                let _ = size;
                let (mw, mh) = self.canvas_size();
                self.edit_scene().vertical_layout(item, (w as u32, h as u32), (mw as u32, mh as u32))
            }
            _ => (item.transform, item.visible),
        }
    }

    fn set_layout(&mut self, vert: bool, id: u64, size: (u32, u32), f: impl FnOnce(&mut Transform)) {
        if vert {
            if let Some((w, h)) = self.vertical_size() {
                let _ = size;
                let (mw, mh) = self.canvas_size();
                if let Some(p) = self.edit_scene_mut().vertical_placement_mut(id, (w as u32, h as u32), (mw as u32, mh as u32)) {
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
        let (cw, ch) = if vert { self.vertical_size().unwrap_or((1080.0, 1920.0)) } else { self.canvas_size() };
        let scale = (avail.width() / cw).min(avail.height() / ch).max(0.01);
        let size = Vec2::new(cw * scale, ch * scale);
        let rect = Rect::from_center_size(avail.center(), size);
        // Interact over the whole pane so handles that stick out past the
        // canvas (the rotation knob of an item at the top edge) still work.
        ui.allocate_rect(rect, Sense::hover());
        let resp = ui.interact(avail.intersect(ui.clip_rect()), ui.id().with(("canvas", vert)), Sense::click_and_drag());
        let painter = ui.painter_at(avail);

        painter.rect_filled(rect, 0, Color32::BLACK);
        self.note_preview_drawn(ui, rect, vert);
        let tex = if vert {
            self.window_vertical.map(|(_, id)| id).or_else(|| self.vertical_tex.as_ref().map(|t| t.id()))
        } else if self.studio_mode {
            self.studio_tex.as_ref().map(|t| t.id())
        } else {
            self.program_texture()
        };
        if !self.settings.ui.preview_enabled {
            self.preview_disabled_overlay(ui, rect);
        } else if let Some(tex) = tex {
            painter.image(tex, rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        } else {
            painter.text(rect.center(), Align2::CENTER_CENTER, "Starting…", egui::FontId::proportional(16.0), theme::muted());
        }
        painter.rect_stroke(rect, 0, Stroke::new(1.0, theme::border()), StrokeKind::Outside);

        let to_screen = |x: f32, y: f32| Pos2::new(rect.left() + x * scale, rect.top() + y * scale);
        let to_canvas = |p: Pos2| Pos2::new((p.x - rect.left()) / scale, (p.y - rect.top()) / scale);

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
                let (t, visible) = self.layout_of(vert, i, (w, h));
                if !visible {
                    return None;
                }
                Some((i.id, i.locked, (w, h), t))
            })
            .collect();
        let hit = |cp: Pos2| items.iter().find(|i| i.3.contains(i.2 .0, i.2 .1, cp.x, cp.y));

        // Right-click: select what's under the pointer and show its menu
        // (as in OBS), followed by the preview options.
        if resp.secondary_clicked() {
            self.selected = resp.interact_pointer_pos().and_then(|p| hit(to_canvas(p))).map(|i| i.0);
        }
        // On the vertical canvas "Hide" means hidden there only.
        let target = self.selected.and_then(|id| {
            let it = self.edit_scene().items.iter().find(|i| i.id == id)?;
            let visible = if vert { self.layout_of(true, it, (0, 0)).1 } else { it.visible };
            Some((id, visible, it.locked, it.keep_running))
        });
        let mut menu_action = None;
        resp.context_menu(|ui| {
            if let Some((_, visible, locked, keep)) = target {
                menu_action = source_menu(ui, visible, locked, keep);
                ui.separator();
            }
            crate::docks::preview_menu(ui, &mut self.settings.ui);
        });
        if let (Some(a), Some((id, ..))) = (menu_action, target) {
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
            HANDLES.iter().zip(pts).find(|(_, hp)| (p - *hp).length() <= handle_size).map(|(h, _)| *h)
        };
        let selected_item = self.selected.and_then(|id| items.iter().find(|i| i.0 == id)).copied();

        if resp.drag_started() {
            // Hit-test where the button went down, not where the pointer is
            // once egui has decided it's a drag (a few pixels later), so a
            // quick grab of a small handle still gets the handle.
            if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
                let cp = to_canvas(p);
                let mut started = false;
                if let Some((id, locked, src, t)) = selected_item {
                    let (_, _, knob) = handles(&t, src);
                    if !locked && (p - knob).length() <= handle_size {
                        self.drag = Some(Drag { id, mode: DragMode::Rotate, start_pointer: cp, start: t, src_size: src, vert });
                        started = true;
                    } else if let Some(h) = handle_at(&t, src, p).filter(|_| !locked) {
                        self.drag = Some(Drag { id, mode: DragMode::Handle(h), start_pointer: cp, start: t, src_size: src, vert });
                        started = true;
                    }
                }
                if !started {
                    if let Some(it) = hit(cp) {
                        self.selected = Some(it.0);
                        if !it.1 {
                            self.drag = Some(Drag { id: it.0, mode: DragMode::Move, start_pointer: cp, start: it.3, src_size: it.2, vert });
                        }
                    }
                }
            }
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let on_knob = selected_item.is_some_and(|(_, _, src, t)| (p - handles(&t, src).2).length() <= handle_size);
                if !on_knob {
                    self.selected = hit(to_canvas(p)).map(|i| i.0);
                }
            }
        }
        if let (Some(drag), Some(p)) = (self.drag.as_ref().filter(|d| d.vert == vert), resp.interact_pointer_pos()) {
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
                        let how = if !snap { ferrous_core::HandleDrag::Crop } else { ferrous_core::HandleDrag::Scale { free: shift } };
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
                        tf.rotation = if deg >= 359.95 { 0.0 } else { (deg * 10.0).round() / 10.0 };
                    }
                }
            });
        }
        if resp.drag_stopped() && self.drag.as_ref().is_some_and(|d| d.vert == vert) {
            self.drag = None;
        }

        // Selection outline, resize handle and rotation knob.
        if let Some((t, src, locked)) = self.selected.and_then(|id| {
            self.edit_scene().items.iter().find(|i| i.id == id).and_then(|i| {
                let ((w, h), _) = self.engine.source_info(id)?;
                let (t, _) = self.layout_of(vert, i, (w, h));
                Some((t, (w, h), i.locked))
            })
        }) {
            let color = if locked { theme::muted() } else { theme::accent() };
            let k = t.corners(src.0, src.1).map(|(x, y)| to_screen(x, y));
            painter.add(egui::Shape::closed_line(k.to_vec(), Stroke::new(1.5, color)));
            if !locked {
                let (pts, top_mid, knob) = handles(&t, src);
                for hp in pts {
                    let r = Rect::from_center_size(hp, Vec2::splat(handle_size - 2.0));
                    painter.rect_filled(r, CornerRadius::same(2), color);
                    painter.rect_stroke(r, CornerRadius::same(2), Stroke::new(1.0, theme::bg()), StrokeKind::Outside);
                }
                let alt = ui.input(|i| i.modifiers.alt);
                let active = self.drag.as_ref().and_then(|d| if let DragMode::Handle(h) = d.mode { Some(h) } else { None });
                if let Some(h) = active.or_else(|| resp.hover_pos().and_then(|p| handle_at(&t, src, p))) {
                    ui.ctx().set_cursor_icon(handle_cursor(h, alt));
                }
                painter.line_segment([top_mid, knob], Stroke::new(1.0, color));
                let hot = resp.hover_pos().is_some_and(|p| (p - knob).length() <= handle_size)
                    || self.drag.as_ref().is_some_and(|d| matches!(d.mode, DragMode::Rotate));
                painter.circle_filled(knob, if hot { 6.5 } else { 5.0 }, color);
                painter.circle_stroke(knob, if hot { 6.5 } else { 5.0 }, Stroke::new(1.0, theme::bg()));
                if hot {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Alias);
                }
                if t.is_rotated() || self.drag.as_ref().is_some_and(|d| matches!(d.mode, DragMode::Rotate)) {
                    painter.text(knob + Vec2::new(10.0, -10.0), Align2::LEFT_BOTTOM, format!("{:.1}°", t.rotation), egui::FontId::proportional(11.0), color);
                }
            }
        }
    }

    /// Per-channel window: filters (and, for devices, persisted settings).
    #[allow(deprecated)]
    fn audio_props_window(&mut self, ctx: &egui::Context) {
        let Some(id) = self.audio_props.clone() else { return };
        let Some(ch) = self.engine.mixer().channel(&id) else {
            self.audio_props = None;
            return;
        };
        let mut open = true;
        let mut settings_changed = false;
        let title = format!("Audio: {}", ch.name.lock());
        egui::Window::new(title).id(egui::Id::new(("audio_props", &id))).open(&mut open).default_width(380.0).show(ctx, |ui| {
            // Tracks and monitoring live on the channel; persist them where the channel's settings live.
            let item_id: Option<u64> = id.strip_prefix("source-").and_then(|n| n.parse().ok());
            let (mut tracks, mut monitor) = match id.as_str() {
                "desktop" => (self.settings.audio.desktop_tracks, self.settings.audio.desktop_monitor),
                "mic" => (self.settings.audio.mic_tracks, self.settings.audio.mic_monitor),
                _ => item_id.and_then(|i| self.item_mut(i)).map(|it| (it.audio_tracks, it.audio_monitor)).unwrap_or((1, 0)),
            };
            let mut delay = match id.as_str() {
                "desktop" => self.settings.audio.desktop_delay_ms,
                "mic" => self.settings.audio.mic_delay_ms,
                _ => item_id.and_then(|i| self.item_mut(i)).map(|it| it.audio_sync_ms).unwrap_or(0),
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
                ui.add(egui::DragValue::new(&mut delay).range(0..=ferrous_audio::MAX_DELAY_MS).speed(5).suffix(" ms"));
                ui.label(RichText::new("Holds this audio back to line it up with the picture.").small().color(theme::muted()));
            });
            widgets::section_title(ui, "Monitoring");
            egui::ComboBox::from_id_salt("mon").selected_text(["Off", "Monitor only (mute output)", "Monitor and output"][monitor.min(2) as usize]).show_ui(
                ui,
                |ui| {
                    ui.selectable_value(&mut monitor, 0, "Off");
                    ui.selectable_value(&mut monitor, 1, "Monitor only (mute output)");
                    ui.selectable_value(&mut monitor, 2, "Monitor and output");
                },
            );
            if monitor != 0 && id == "desktop" {
                ui.colored_label(theme::warn(), "Monitoring desktop audio on the same device will echo.");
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
                    let list = if id == "desktop" { &mut self.settings.audio.desktop_filters } else { &mut self.settings.audio.mic_filters };
                    let before = list.clone();
                    crate::filters_ui::audio_filters(ui, &id, list, Some(&ch.filters));
                    settings_changed |= *list != before;
                }
                other => {
                    let item_id: Option<u64> = other.strip_prefix("source-").and_then(|n| n.parse().ok());
                    if let Some(item) = item_id.and_then(|i| self.item_mut(i)) {
                        crate::filters_ui::audio_filters(ui, other, &mut item.audio_filters, Some(&ch.filters));
                    }
                }
            }
        });
        if settings_changed {
            if let Err(e) = self.engine.apply_settings(self.settings.clone()) {
                self.toast(e.to_string(), true);
            }
            let _ = self.library.save_profile(&self.active.profile, &self.settings);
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
        egui::Area::new(egui::Id::new("toasts")).anchor(Align2::RIGHT_BOTTOM, [-16.0, -40.0]).show(ctx, |ui| {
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
