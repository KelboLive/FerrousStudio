//! Preview pane, preview textures, canvas layout and canvas interaction.
//!
//! Split out of `app` (see `docs/archive/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::sources::source_menu;
use super::sources::SourceAction;
use super::*;

/// One canvas gesture: which item it edits and the module state doing the work.
///
/// A gesture is exactly one of a move or a handle drag, so the two can never
/// both be live.
pub(super) struct Drag {
    id: u64,
    src_size: (u32, u32),
    /// Which canvas the drag started on.
    vert: bool,
    /// The scene it started on. A gesture never crosses scenes: if the edit scene changes under it
    /// (a switch, a load, a hotkey), the drag is dropped instead of writing a placement into a
    /// document the pointer is no longer over.
    scene: String,
    kind: DragKind,
    /// Several sources or a group, when that is what moves; `kind` then drags the box around them.
    set: Option<super::selection::Target>,
}

/// A box being drawn on an empty part of the canvas: it selects what it touches.
pub(super) struct Marquee {
    vert: bool,
    /// Canvas pixels.
    from: Pos2,
    /// Selected before, and kept when it started with Ctrl or Shift held; Escape brings it back.
    before: Vec<u64>,
    add: bool,
}

enum DragKind {
    Move(crate::canvas_drag::DragState),
    Handles(crate::canvas_handles::HandleDrag),
    /// The crop view's middle: the picture moves, the frame stays.
    Slide(Slide),
}

struct Slide {
    start: Pos2,
    original: Transform,
    current: Transform,
}

impl Drag {
    /// The draft transform drawn during the gesture; the scene is not written
    /// until release.
    fn current_transform(&self) -> Transform {
        match &self.kind {
            DragKind::Move(state) => state.current_transform(),
            DragKind::Handles(state) => state.current_transform(),
            DragKind::Slide(s) => s.current,
        }
    }

    fn original(&self) -> Transform {
        match &self.kind {
            DragKind::Move(state) => state.original(),
            DragKind::Handles(state) => state.original(),
            DragKind::Slide(s) => s.original,
        }
    }

    /// What the gesture does to every picture in a set.
    fn map(&self) -> ferrous_core::GroupMap {
        super::selection::map_between(&self.original(), &self.current_transform())
    }

    fn handle_mode(&self) -> Option<crate::canvas_handles::HandleMode> {
        match &self.kind {
            DragKind::Handles(state) => Some(state.mode()),
            DragKind::Move(_) | DragKind::Slide(_) => None,
        }
    }

    fn handle(&self) -> Option<crate::canvas_handles::HandleKind> {
        match &self.kind {
            DragKind::Handles(state) => Some(state.handle()),
            DragKind::Move(_) | DragKind::Slide(_) => None,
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

/// The grips a target offers: a set only scales, by its corners.
fn grips_of(
    c: &super::selection::Target,
    scale: f32,
    mode: crate::canvas_handles::HandleMode,
) -> [crate::canvas_handles::HandleHit; 9] {
    use crate::canvas_handles as grips;
    let mode = if c.set {
        grips::HandleMode::Resize
    } else {
        mode
    };
    let mut hits = grips::handles_for(grips::box_rect(&c.t, c.src), c.t.rotation, scale, mode);
    if c.set {
        for h in hits.iter_mut().filter(|h| !h.kind.is_corner()) {
            h.enabled = false;
        }
    }
    hits
}

fn canvas_kind(vert: bool) -> crate::canvas_drag::CanvasKind {
    if vert {
        crate::canvas_drag::CanvasKind::Vertical
    } else {
        crate::canvas_drag::CanvasKind::Program
    }
}

/// The engine's name for the canvas a pane draws.
fn canvas_target(vert: bool) -> ferrous_render::CanvasTarget {
    if vert {
        ferrous_render::CanvasTarget::Vertical
    } else {
        ferrous_render::CanvasTarget::Program
    }
}

/// Whether the window must paint for the preview: a new publication, a UI change that asks for a
/// frame, or the pane appearing/resizing. Every other cause (focus, a device rebuild, a missed
/// notify) is covered by the 1 Hz floor in `schedule_idle_tick`, so this can only ever miss one
/// second, never freeze.
pub(super) fn needs_preview_repaint(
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

/// Studio Mode shows the edited scene alongside the on-air scene. Either can drive repaints.
fn preview_scenes_can_animate(scenes: &ferrous_core::SceneCollection, edit_index: usize) -> bool {
    let is_live = |index| {
        scenes
            .scenes
            .get(index)
            .is_some_and(|scene| scene_can_animate(scene, &scenes.scenes, 0))
    };
    is_live(edit_index) || (scenes.current != edit_index && is_live(scenes.current))
}

/// The canvas docks a mode change wants on screen. `None` when the mode did not move: loading a
/// profile and re-applying an unchanged one both leave the saved layout (and a dock the user has
/// opened or closed since) exactly as it is.
///
/// `Preview` comes first so `Layout::open` puts the vertical canvas beside it (its own rule), never
/// below the whole window.
pub(super) fn layout_for_mode_change(
    old: OutputMode,
    new: OutputMode,
) -> Option<Vec<crate::layout::Dock>> {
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
pub(super) fn set_canvas_layout(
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

/// With *GPU preview* on, lends the window's GPU device to the compositor (before the engine starts),
/// so the preview is drawn where the window shows it. Only on DX12 on Windows, where capture sharing
/// and in-process encoding work; otherwise the compositor keeps its own device.
pub(super) fn share_window_device(
    cc: &eframe::CreationContext<'_>,
    settings: &Settings,
    gpu_preview: bool,
) {
    let wanted = gpu_preview && settings.video.renderer != ferrous_core::RendererMode::Cpu;
    let Some(rs) = cc.wgpu_render_state.as_ref().filter(|_| wanted) else {
        ferrous_render::share_window_device(None);
        return;
    };
    let backend = rs.adapter.get_info().backend;
    if cfg!(windows) && backend != eframe::wgpu::Backend::Dx12 {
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
        .on_uncaptured_error(std::sync::Arc::new(|e: eframe::wgpu::Error| {
            let text = e.to_string();
            if text.contains("come idle") {
                log::debug!("window resize raced the compositor; retrying on a later frame");
                return;
            }
            panic!("wgpu error: {text}");
        }));
    // The window's device is wgpu 30 (eframe's pinned backend); the compositor uses wgpu 31. Bridge
    // the raw D3D12 handles across the version boundary so the compositor draws on the window's
    // device (the S1 invariant: the preview stays a zero-upload loan). On any failure the
    // compositor keeps its own device, which is the pre-migration behaviour.
    #[cfg(windows)]
    let shared = {
        // SAFETY: the window's device is from the DX12 backend (checked above), so `as_hal` returns
        // its hal-30 device/queue; the raw handles are cloned (AddRef) and handed to the bridge.
        let raw = unsafe {
            rs.device
                .as_hal::<eframe::wgpu::hal::api::Dx12>()
                .and_then(|device| {
                    rs.queue
                        .as_hal::<eframe::wgpu::hal::api::Dx12>()
                        .map(|queue| (device.raw_device().clone(), queue.as_raw().clone()))
                })
        };
        raw.and_then(|(device, queue)| super::wgpu_bridge::window_device_as_render(device, queue))
    };
    #[cfg(not(windows))]
    let shared = None;
    ferrous_render::share_window_device(shared);
    // Evidence for the S1 measurement (`docs/archive/wip/perf/AUDIT-PREVIEW.md`): a launch that logs this
    // line must show `0` preview uploads and no preview read-back in the pipeline counters.
    //
    // This is a **loan, not a result**: the compositor is built later (`Engine::start`) and may
    // decline the device — it logs `couldn't composite on the window's device (…); using a device
    // of its own` and keeps its own — in which case `engine.window_preview()` stays `None`, the
    // pane falls back to the uploaded `preview_tex`, and the perf log's `program preview:` line
    // turns non-zero. That line is the signal; this one only says the device was offered.
    log::info!(
        "GPU preview: lent the window's {backend:?} device to the compositor; if it is used the preview pane samples its texture (no read-back, no upload), if it declines the compositor warns and `program preview` uploads again"
    );
}

/// `FERROUS_GPU_PREVIEW=1` / `=0`: force *GPU preview* for this launch. `1`/`on`/`true`/anything
/// else turns it on, `0`/`off`/`false` turns it off, unset (or empty) leaves the profile's setting
/// alone. Read once, before the engine starts, because it decides the device topology.
pub(super) fn gpu_preview_override() -> Option<bool> {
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
pub(super) fn register_window_preview(
    rs: &eframe::egui_wgpu::RenderState,
    wp: Option<ferrous_engine::WindowPreview>,
    slot: &mut Option<(u64, egui::TextureId)>,
) {
    let Some(wp) = wp else {
        // The engine stopped producing this picture (a CPU renderer, a device rebuild, a lost
        // device, the render thread stopping). Drop the registration so `program_texture` falls back
        // to the uploaded CPU frame — or to "Starting…" when there is none — instead of sampling a
        // texture nothing draws into any more.
        //
        // Freeing is safe: egui-wgpu owns only the *view/bind group* it made plus its own handle to
        // the texture, and the engine dropped its handle before this slot went `None`. A frame that
        // still samples it was submitted last pass, and `Texture::destroy` is deferred until the GPU
        // is done with it; `register_window_preview` runs in `tick()`, before this frame is encoded.
        if let Some((_, id)) = slot.take() {
            rs.renderer.write().free_texture(&id);
        }
        return;
    };
    if slot.is_some_and(|(g, _)| g == wp.generation) {
        return;
    }
    // The compositor's texture is wgpu 31; egui's renderer is wgpu 30. Bridge the raw
    // ID3D12Resource across the version boundary so the window samples the compositor's own
    // texture instead of an uploaded copy. On any failure the pane falls back to the uploaded
    // CPU frame, which is the pre-migration behaviour.
    #[cfg(windows)]
    let view = super::wgpu_bridge::preview_texture_as_egui(&rs.device, &wp.texture);
    #[cfg(not(windows))]
    // Only DX12 lends the window's device, so there is never such a texture here.
    let view: Option<eframe::wgpu::TextureView> = None;
    let Some(view) = view else {
        return;
    };
    let mut r = rs.renderer.write();
    let id = match *slot {
        Some((_, id)) => {
            r.update_egui_texture_from_wgpu_texture(
                &rs.device,
                &view,
                eframe::wgpu::FilterMode::Linear,
                id,
            );
            id
        }
        None => r.register_native_texture(&rs.device, &view, eframe::wgpu::FilterMode::Linear),
    };
    *slot = Some((wp.generation, id));
}

/// "Live", on the picture while it is going out. At any other time the picture carries nothing: the
/// frame rate is in the status bar.
fn live_badge(painter: &egui::Painter, canvas: Rect) {
    let (fill, ink) = (theme::live(), theme::on(theme::live()));
    let galley = painter.layout_no_wrap(
        "Live".to_owned(),
        theme::font_display(theme::TYPE_MICRO),
        ink,
    );
    let size = Vec2::new(galley.size().x + 36.0, 22.0);
    if canvas.width() < size.x * 2.5 {
        return;
    }
    let rect = Rect::from_min_size(canvas.min + Vec2::splat(theme::SPACE_M), size);
    painter.rect_filled(rect, 6.0, fill);
    icons::paint(
        painter,
        Rect::from_center_size(
            egui::pos2(rect.left() + 15.0, rect.center().y),
            Vec2::splat(15.0),
        ),
        Icon::Broadcast,
        ink,
    );
    painter.galley(
        egui::pos2(rect.left() + 27.0, rect.center().y - galley.size().y / 2.0),
        galley,
        ink,
    );
}

/// A textured rectangle with rounded corners (the preview picture inside its light ring).
fn paint_canvas_image(painter: &egui::Painter, rect: Rect, rounding: f32, tex: egui::TextureId) {
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    painter.add(egui::Shape::Rect(
        egui::epaint::RectShape::filled(rect, rounding, Color32::WHITE).with_texture(tex, uv),
    ));
}

/// `rect` snapped to whole physical pixels (at `ppp`), moving each edge by at most half a pixel.
///
/// The preview picture is a texture whose pixel size is decided elsewhere: the shared ring is laid
/// out at canvas size, and the CPU-upload preview is composed at a 64-px-quantised width
/// (`sync_preview_config`). Either way it is drawn into a pane measured in points that changes by a
/// whole point per step of a drag, so the draw is usually a fractional scale of the texture. Snapping
/// the quad does not remove that resample (it cannot: the texture size is fixed between requests),
/// but it keeps the quad's edges and its sampling phase on the pixel grid, so the picture does not
/// shimmer sub-pixel by sub-pixel while the dock moves, and a pane within half a pixel of the
/// texture's size is drawn 1:1 instead of ~0.99×. Text inside the captured picture is what shows the
/// difference.
fn snap_to_pixels(rect: Rect, ppp: f32) -> Rect {
    use egui::emath::GuiRounding as _;
    Rect::from_min_max(rect.min.round_to_pixels(ppp), rect.max.round_to_pixels(ppp))
}

/// The picture's rect inside `avail` for a `cw × ch` canvas: fitted to the pane keeping the canvas
/// shape, centred, and snapped to whole physical pixels (see [`snap_to_pixels`]).
pub(super) fn picture_rect(avail: Rect, cw: f32, ch: f32, ppp: f32) -> Rect {
    let scale = (avail.width() / cw).min(avail.height() / ch).max(0.01);
    snap_to_pixels(
        Rect::from_center_size(avail.center(), Vec2::new(cw * scale, ch * scale)),
        ppp,
    )
}

/// Height of the selected source's bar under the picture.
const SOURCE_BAR_H: f32 = 48.0;
/// Room for the Rehearse button in it.
const REHEARSE_W: f32 = 124.0;

impl FerrousApp {
    /// Whether the preview surface is showing something that can change on its own. A still scene
    /// is redrawn by the engine at the preview rate anyway (the ring rotates with an identical
    /// picture), so its serial is not a change signal; this is what tells the notify callback when
    /// the serial is worth comparing.
    pub(super) fn preview_is_live(&self) -> bool {
        if self.multiview_open || self.source_projector.is_some() {
            return true; // an explicit live view is on screen
        }
        preview_scenes_can_animate(&self.scenes, self.edit_index())
    }

    /// The program preview to draw: the compositor's own texture when it shares this window's device,
    /// else the uploaded copy.
    pub(super) fn program_texture(&self) -> Option<egui::TextureId> {
        self.window_preview
            .map(|(_, id)| id)
            .or_else(|| self.preview_tex.as_ref().map(|t| t.id()))
    }

    pub(super) fn canvas_dock(&mut self, ui: &mut egui::Ui, d: crate::layout::Dock) {
        match d {
            crate::layout::Dock::Vertical => {
                let full = ui.available_rect_before_wrap().shrink(1.0);
                let Some((vw, vh)) = self.vertical_size() else {
                    let text = "A tall 9:16 picture for TikTok, Shorts and Reels, next to your main one. Each canvas has its own layout.";
                    if crate::kit::empty(
                        ui,
                        crate::icons::Icon::Phone,
                        theme::hue::pink(),
                        "Vertical canvas is off",
                        text,
                        Some("Turn on"),
                    ) {
                        let mut s = self.settings.clone();
                        s.video.vertical = Some((1080, 1920));
                        match self.engine.apply_settings(s.clone()) {
                            Ok(()) => {
                                self.settings = s;
                                let _ = self
                                    .library
                                    .save_profile(&self.active.profile, &self.settings);
                            }
                            Err(e) => self.toast(e.to_string(), true),
                        }
                    }
                    return;
                };
                // Its size and whether it is on air, on a line under the picture.
                // Without a Preview it also has what stands in the strip there.
                let alone = !self.canvases_open.0;
                let foot = match full.height() > 220.0 {
                    true if alone => 44.0,
                    true => 28.0,
                    false => 0.0,
                };
                let area = full.with_max_y(full.bottom() - foot);
                let scale = (area.width() / vw).min(area.height() / vh).max(0.01);
                let rect = Rect::from_center_size(area.center(), Vec2::new(vw * scale, vh * scale));
                let strip = full.with_min_y(full.bottom() - foot);
                if foot > 0.0 && !(alone && self.rehearse_strip(ui, strip)) {
                    let y = full.bottom() - foot / 2.0 + 2.0;
                    let (left, right) = (full.left() + 2.0, full.right() - 2.0);
                    let live = self.engine.is_streaming();
                    let p = ui.painter();
                    let (word, ink) = if live {
                        ("Live", theme::live())
                    } else {
                        ("Not live", theme::muted())
                    };
                    let end = p.text(
                        egui::pos2(right, y),
                        Align2::RIGHT_CENTER,
                        word,
                        theme::font_display(theme::TYPE_SECONDARY),
                        ink,
                    );
                    p.circle_filled(egui::pos2(end.left() - 10.0, y), 4.0, ink);
                    let mut room = end.left() - 24.0 - left;
                    if alone && self.can_rehearse() && room > 320.0 {
                        let at = Rect::from_center_size(
                            egui::pos2(end.left() - 24.0 - REHEARSE_W / 2.0, y),
                            Vec2::new(REHEARSE_W, theme::CONTROL_HEIGHT),
                        );
                        let mut slot = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(at)
                                .layout(Layout::right_to_left(Align::Center))
                                .id_salt("rehearse"),
                        );
                        self.rehearse_button(&mut slot, theme::CONTROL_HEIGHT);
                        room -= REHEARSE_W + theme::SPACE_S;
                    }
                    let p = ui.painter();
                    let list = super::canvas_switch::SwitchWidths::of(ui).list;
                    // Under its picture the switch takes the size's place: its choices say the sizes.
                    if self.has_output_switch()
                        && !self.switch_in_header
                        && !self.canvases_open.0
                        && room >= list
                    {
                        let at = Rect::from_center_size(
                            egui::pos2(left + list / 2.0, y),
                            Vec2::new(list, foot),
                        );
                        self.output_switch(ui, at, d);
                    } else {
                        let size =
                            format!("{vw:.0} \u{d7} {vh:.0}, {} fps", self.settings.video.fps);
                        crate::kit::one_line(
                            p,
                            egui::pos2(left, y),
                            &size,
                            theme::font_ui(theme::TYPE_SECONDARY),
                            theme::text(),
                            room,
                        );
                    }
                }
                ui.allocate_rect(full, egui::Sense::hover());
                self.canvas_pane(ui, rect, true);
            }
            _ => self.central(ui),
        }
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        let mut full = ui.available_rect_before_wrap();
        // The picture sits on the darkest surface, so it is the brightest thing in the window.
        ui.painter().rect_filled(full, 0.0, theme::bg());
        if full.height() > 260.0 && full.width() > 420.0 {
            let bar = Rect::from_min_max(
                egui::pos2(full.left(), full.bottom() - SOURCE_BAR_H),
                full.right_bottom(),
            );
            full.max.y = bar.top();
            self.source_bar(ui, bar);
        }
        let full = full.shrink(theme::SPACE_S);
        if !self.studio_mode {
            self.canvas_pane(ui, full, self.preview_shows_vertical());
            if self.edit_scene().items.is_empty() && self.settings.ui.preview_enabled {
                let p = ui.painter_at(full);
                p.text(
                    full.center() - Vec2::new(0.0, 12.0),
                    Align2::CENTER_CENTER,
                    "This scene is empty",
                    theme::font_display(theme::TYPE_FIGURE),
                    theme::text(),
                );
                p.text(
                    full.center() + Vec2::new(0.0, 18.0),
                    Align2::CENTER_CENTER,
                    "Add your screen, a game or a camera from the Sources panel",
                    theme::font_ui(theme::TYPE_BODY),
                    theme::muted(),
                );
            }
            return;
        }
        self.studio_view(ui, full);
    }

    /// Studio mode: what is next, which can be edited, the way over, and what viewers see.
    fn studio_view(&mut self, ui: &mut egui::Ui, full: Rect) {
        // Side by side, or one over the other on a tall window.
        let tall = full.width() < full.height() * 1.15;
        let head = 30.0;
        let (next, mid, live) = if tall {
            let mid_h = 52.0;
            let h = (full.height() - mid_h) / 2.0;
            let row = |y: f32, h: f32| {
                Rect::from_min_size(egui::pos2(full.left(), y), Vec2::new(full.width(), h))
            };
            (
                row(full.top(), h),
                row(full.top() + h, mid_h),
                row(full.top() + h + mid_h, h),
            )
        } else {
            let mid_w = (full.width() * 0.17).clamp(120.0, 200.0);
            let w = (full.width() - mid_w) / 2.0;
            let col = |x: f32, w: f32| {
                Rect::from_min_size(egui::pos2(x, full.top()), Vec2::new(w, full.height()))
            };
            (
                col(full.left(), w),
                col(full.left() + w, mid_w),
                col(full.left() + w + mid_w, w),
            )
        };
        let (cw, ch) = self.canvas_size();
        let on_air = self.engine.is_streaming() || self.engine.is_recording();
        let name = |i: usize| {
            self.scenes
                .scenes
                .get(i)
                .map_or(String::new(), |s| s.name.clone())
        };
        let names = [name(self.studio_scene), name(self.scenes.current)];
        for (i, pane) in [next, live].into_iter().enumerate() {
            let body = Rect::from_min_max(pane.min + Vec2::new(0.0, head), pane.max);
            let pic = picture_rect(body.shrink(3.0), cw, ch, ui.ctx().pixels_per_point());
            let ink = if i == 0 { theme::ok() } else { theme::live() };
            if i == 0 {
                self.preview(ui, body.shrink(3.0));
            } else {
                self.program_view(ui, body.shrink(3.0));
            }
            let p = ui.painter();
            let ring = Stroke::new(2.0, ink);
            p.rect_stroke(pic, 6.0, ring, StrokeKind::Outside);
            // The word sits on the picture's own corner, wherever the picture ends up.
            let word = match (i, on_air) {
                (0, _) => "Next",
                (_, true) => "Live",
                _ => "Now",
            };
            let g = p.layout_no_wrap(
                word.into(),
                theme::font_display(theme::TYPE_SECONDARY),
                theme::on(ink),
            );
            let tag = Rect::from_min_size(
                egui::pos2(pic.left(), pic.top() - 28.0),
                g.size() + Vec2::new(16.0, 6.0),
            );
            p.rect_filled(tag, 6.0, ink);
            p.galley(tag.min + Vec2::new(8.0, 3.0), g, theme::on(ink));
            crate::kit::one_line(
                p,
                egui::pos2(tag.right() + 10.0, tag.center().y),
                &names[i],
                theme::font_display(theme::TYPE_BODY),
                theme::text(),
                pic.right() - tag.right() - 10.0,
            );
        }
        let slot = if tall {
            mid.shrink2(Vec2::new(4.0, 6.0))
        } else {
            let h = 252.0f32.min(mid.height());
            Rect::from_center_size(mid.center(), Vec2::new(mid.width() - 28.0, h))
        };
        let layout = if tall {
            Layout::left_to_right(Align::Center)
        } else {
            Layout::top_down(Align::Min)
        };
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(slot).layout(layout));
        self.studio_controls(&mut ui, tall);
    }

    /// The big button and the usual ways over.
    fn studio_controls(&mut self, ui: &mut egui::Ui, row: bool) {
        ui.spacing_mut().item_spacing = Vec2::splat(8.0);
        let kinds = [
            TransitionKind::Fade,
            TransitionKind::Cut,
            TransitionKind::Stinger {
                path: Default::default(),
                cut_point_ms: 500,
            },
        ];
        let gap = 8.0;
        let (big, small) = if row {
            let w = (ui.available_width() - gap * kinds.len() as f32) / (kinds.len() as f32 + 1.4);
            (Vec2::new(w * 1.4, 40.0), Vec2::new(w, 40.0))
        } else {
            let w = ui.available_width();
            (Vec2::new(w, 86.0), Vec2::new(w, 40.0))
        };
        let (r, resp) = ui.allocate_exact_size(big, Sense::click());
        let p = ui.painter();
        let fill = if resp.is_pointer_button_down_on() {
            theme::accent().lerp_to_gamma(Color32::BLACK, 0.12)
        } else if resp.hovered() {
            theme::accent().lerp_to_gamma(Color32::WHITE, 0.10)
        } else {
            theme::accent()
        };
        let radius = theme::radius_card();
        p.rect_filled(r, radius, fill);
        theme::raise(p, r, radius);
        if resp.has_focus() {
            p.rect_stroke(
                r.expand(2.0),
                radius,
                theme::focus_ring(),
                StrokeKind::Outside,
            );
        }
        let ink = theme::on_accent();
        let mut words = r.center();
        // Too narrow for the word, the icon stands for it.
        let wordless = r.width() < 92.0;
        if !row || wordless {
            let up = if wordless { 0.0 } else { 16.0 };
            let at = Rect::from_center_size(r.center() - Vec2::new(0.0, up), Vec2::splat(24.0));
            icons::paint(p, at, Icon::Swap, ink);
            words.y += up;
        }
        if !wordless {
            p.text(
                words,
                Align2::CENTER_CENTER,
                "Transition",
                theme::font_display(if row { theme::TYPE_BODY } else { 18.0 }),
                ink,
            );
        }
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Transition"));
        if resp
            .on_hover_text("Sends the next scene to your viewers.")
            .clicked()
        {
            // A take swaps program and preview: the previewed scene goes live and the old
            // program becomes the preview (as `StudioState::finish_take` does).
            let last = self.scenes.scenes.len().saturating_sub(1);
            let preview = self.studio_scene.min(last);
            let old_program = self.scenes.current.min(last);
            self.scenes.current = preview;
            self.studio_scene = old_program;
        }
        let now = &mut self.scenes.transition;
        let ms = now.duration_ms;
        for kind in kinds {
            let ((icon, hue), name) = (super::transitions::transition_look(&kind), kind.label());
            let on = std::mem::discriminant(&kind) == std::mem::discriminant(&now.kind);
            let (r, resp) = ui.allocate_exact_size(small, Sense::click());
            let p = ui.painter();
            let radius = theme::radius_control();
            let fill = if resp.is_pointer_button_down_on() {
                theme::pressed_fill()
            } else if resp.hovered() {
                theme::hover_fill()
            } else if on {
                theme::selected_fill()
            } else {
                theme::control_fill()
            };
            p.rect_filled(r, radius, fill);
            theme::raise(p, r, radius);
            if on {
                p.rect_stroke(
                    r,
                    radius,
                    Stroke::new(2.0, theme::accent()),
                    StrokeKind::Inside,
                );
            }
            if resp.has_focus() {
                p.rect_stroke(r, radius, theme::focus_ring(), StrokeKind::Inside);
            }
            let at = Rect::from_center_size(
                egui::pos2(
                    if r.width() < 64.0 {
                        r.center().x
                    } else {
                        r.left() + 20.0
                    },
                    r.center().y,
                ),
                Vec2::splat(24.0),
            );
            icons::wash_tile(p, at, icon, hue);
            if r.width() >= 64.0 {
                crate::kit::one_line(
                    p,
                    egui::pos2(at.right() + 9.0, r.center().y),
                    name,
                    theme::font_display(theme::TYPE_BODY),
                    theme::text(),
                    r.right() - at.right() - 17.0,
                );
            }
            if on && !matches!(kind, TransitionKind::Cut) && r.width() > 140.0 {
                p.text(
                    egui::pos2(r.right() - 10.0, r.center().y),
                    Align2::RIGHT_CENTER,
                    format!("{ms} ms"),
                    theme::font_ui(theme::TYPE_SECONDARY),
                    theme::muted(),
                );
            }
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name)
            });
            if resp.clicked() && !on {
                now.kind = kind;
            }
        }
    }

    /// The bar under the picture (as in OBS): the selected source and what is usually done to it.
    fn source_bar(&mut self, ui: &mut egui::Ui, bar: Rect) {
        ui.painter().rect_filled(bar, 0.0, theme::panel_fill());
        if self.rehearse_strip(ui, bar) {
            return;
        }
        let mut action = None;
        let mut slot = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar.shrink2(Vec2::new(theme::SPACE_M, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        let ui = &mut slot;
        ui.spacing_mut().item_spacing.x = theme::SPACE_S;
        // What goes out, at the right: only a choice when the profile has two canvases.
        let mut room = bar.width();
        if self.has_output_switch() && !self.switch_in_header {
            let widths = super::canvas_switch::SwitchWidths::of(ui);
            // The source's name and buttons come first.
            if let Some(w) = widths.fit((room - 420.0).max(widths.list)) {
                room -= w;
                let at = bar
                    .with_min_x(bar.right() - theme::SPACE_M - w)
                    .with_max_x(bar.right() - theme::SPACE_M);
                self.output_switch(ui, at, crate::layout::Dock::Preview);
            }
        }
        // Next to it, trying out what goes out.
        if self.can_rehearse() && room > 520.0 {
            let right = bar.right() - theme::SPACE_M - (bar.width() - room);
            let wide = room > 900.0;
            let need = REHEARSE_W + if wide { 84.0 } else { 0.0 };
            let at = Rect::from_min_max(
                egui::pos2(right - need, bar.top()),
                egui::pos2(right, bar.bottom()),
            );
            let mut end = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(at)
                    .layout(Layout::right_to_left(Align::Center))
                    .id_salt("rehearse"),
            );
            self.rehearse_button(&mut end, theme::CONTROL_HEIGHT);
            if wide {
                end.add_space(theme::SPACE_XS);
                let words = RichText::new("Not live")
                    .font(theme::font_display(theme::TYPE_SECONDARY))
                    .color(theme::muted());
                let at = end.label(words).rect;
                let dot = egui::pos2(at.left() - 11.0, at.center().y);
                end.painter().circle_filled(dot, 4.0, theme::muted());
            }
            ui.set_max_width((at.left() - ui.min_rect().left() - theme::SPACE_S).max(0.0));
        }
        let vert = self.editing_vertical();
        let Some((id, item)) = self
            .selected
            .and_then(|id| self.edit_scene().items.iter().find(|i| i.id == id))
            .map(|i| (i.id, i.clone()))
        else {
            ui.label(RichText::new("No source selected").color(theme::muted()));
            return;
        };
        let (icon, colour) = super::sources::source_look(&item.source);
        icons::tile_ui(ui, 28.0, icon, colour);
        let many = self.selection().len();
        let title = if many > 1 {
            format!("{many} sources")
        } else {
            item.name.clone()
        };
        let name = RichText::new(title).font(theme::font_display(theme::TYPE_BODY));
        let name_w = (bar.width() * 0.25).clamp(80.0, 260.0);
        ui.scope(|ui| {
            ui.set_max_width(name_w);
            ui.add(egui::Label::new(name).truncate());
        });
        ui.add_space(theme::SPACE_XS);
        let button =
            |ui: &mut egui::Ui, icon: Icon, text: String| ui.button(icons::entry(icon, text));
        let group = self.is_group(id);
        if many > 1 || group {
            let (icon, text, what) = if many > 1 {
                (Icon::Group, "Group", SourceAction::Group)
            } else {
                (Icon::Layers, "Ungroup", SourceAction::Ungroup)
            };
            if button(ui, icon, text.into()).clicked() {
                action = Some(what);
            }
            if button(ui, Icon::Transform, "Transform".into()).clicked() {
                action = Some(SourceAction::EditTransform);
            }
            if let Some(a) = action {
                self.source_action(id, a, vert);
            }
            return;
        }
        if button(ui, Icon::Sliders, "Properties".into()).clicked() {
            action = Some(SourceAction::Properties);
        }
        let filters = item.video_filters.len() + item.audio_filters.len();
        let text = match filters {
            0 => "Filters".to_string(),
            1 => "1 filter".to_string(),
            n => format!("{n} filters"),
        };
        if button(ui, Icon::Filters, text).clicked() {
            action = Some(SourceAction::Filters);
        }
        if room > 560.0 {
            let title = icons::entry(Icon::Transform, "Transform");
            ui.menu_button(title, |ui| {
                if let Some(a) = super::sources::transform_menu(ui) {
                    action = Some(a);
                    ui.close();
                }
            });
        }
        if let Some(a) = action {
            self.source_action(id, a, vert);
        }
    }

    fn program_view(&mut self, ui: &mut egui::Ui, avail: Rect) {
        let (cw, ch) = self.canvas_size();
        let rect = picture_rect(avail, cw, ch, ui.ctx().pixels_per_point());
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
        if self.engine.is_streaming() {
            live_badge(&painter, rect);
        }
        self.rehearse_overlay(ui, rect, false);
    }

    /// Remembers how many pixels wide a preview was drawn this frame, so the
    /// engine renders it at exactly that size (and only while it's shown).
    pub(super) fn note_preview_drawn(&mut self, ui: &egui::Ui, rect: Rect, vert: bool) {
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
            theme::font_display(theme::TYPE_TITLE),
            theme::muted(),
        );
        let b =
            Rect::from_center_size(rect.center() + Vec2::new(0.0, 16.0), Vec2::new(130.0, 26.0));
        if ui.put(b, egui::Button::new("Enable preview")).clicked() {
            self.settings.ui.preview_enabled = true;
        }
    }

    /// The window is not on screen: minimised, or fully behind another window (see
    /// [`crate::covered`]).
    ///
    /// Frames drawn in either state are pixels nobody can see, and every timer the shell keeps
    /// running costs a present out of the game's GPU time.
    pub(super) fn window_hidden(ctx: &egui::Context) -> bool {
        ctx.input(|i| {
            let v = i.viewport();
            v.minimized == Some(true)
                || v.occluded == Some(true)
                // The Multiview and projector windows are drawn along with this one.
                || (crate::covered::covered() && i.raw.viewports.len() <= 1)
        })
    }

    /// Tells the engine what preview the UI will actually show: none while
    /// disabled, minimised or with no preview dock on screen; otherwise at
    /// the size it was drawn last frame and at the chosen rate.
    pub(super) fn sync_preview_config(&mut self, ctx: &egui::Context) {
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
                fit(main_px >> self.settings.ui.preview_detail.min(2), cw)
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
    /// Whether the Preview dock has the vertical canvas: when that is the one being edited and it has
    /// no dock of its own on screen. Beside its own dock, the Preview stays on the landscape canvas.
    pub(super) fn preview_shows_vertical(&self) -> bool {
        self.editing_vertical() && !self.canvases_open.1
    }

    /// Whether both canvases have a dock, so the one being edited needs marking.
    pub(super) fn both_canvases_open(&self) -> bool {
        self.vertical_size().is_some() && !self.studio_mode && self.canvases_open == (true, true)
    }

    pub(super) fn editing_vertical(&self) -> bool {
        self.edit_vertical && self.vertical_size().is_some()
    }

    pub(super) fn vertical_size(&self) -> Option<(f32, f32)> {
        self.engine
            .settings()
            .video
            .vertical
            .map(|(w, h)| ((w & !1) as f32, (h & !1) as f32))
    }

    /// An item's transform and visibility on the main or vertical canvas.
    pub(super) fn layout_of(
        &self,
        vert: bool,
        item: &ferrous_core::SceneItem,
        size: (u32, u32),
    ) -> (Transform, bool) {
        match (vert, self.vertical_size()) {
            (true, Some((w, h))) => {
                let _ = size;
                let (mw, mh) = self.canvas_size();
                self.edit_scene().vertical_layout_in(
                    item,
                    &self.group_state_of(item),
                    (w as u32, h as u32),
                    (mw as u32, mh as u32),
                )
            }
            _ => (
                self.group_state_of(item).map.apply(&item.transform),
                item.visible,
            ),
        }
    }

    pub(super) fn set_layout(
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
        } else {
            // Placements are read and written as they look on the canvas; a member's own is
            // relative to its group.
            let at = self.edit_scene().items.iter().find(|i| i.id == id);
            let map = at.map_or(ferrous_core::GroupMap::IDENTITY, |i| {
                self.group_state_of(i).map
            });
            if let Some(item) = self.item_mut(id) {
                let mut t = map.apply(&item.transform);
                f(&mut t);
                item.transform = map.unapply(&t);
            }
        }
    }

    /// Publishes the live gesture's draft transform to the compositor as a transient override, so
    /// the picture follows the pointer while the scene is still untouched (release writes the one
    /// `set_layout`). Called every frame a pane draws with a gesture on it: a refreshed entry never
    /// expires, and the compositor's override map is the only place the draft reaches the picture.
    fn sync_drag_override(&mut self, ctx: &egui::Context, vert: bool) {
        let draft = self.drag.as_ref().filter(|d| d.vert == vert).map(|d| {
            let placed: Vec<(u64, Transform)> = match &d.set {
                Some(set) => {
                    let map = d.map();
                    set.leaves
                        .iter()
                        .map(|(id, _, _, t)| (*id, map.apply(t)))
                        .collect()
                }
                None => vec![(d.id, d.current_transform())],
            };
            placed
                .into_iter()
                .filter_map(|(id, t)| {
                    let item = self.edit_scene().items.iter().find(|i| i.id == id)?;
                    // The compositor applies the group after a main-canvas override.
                    let t = if vert {
                        t
                    } else {
                        self.group_state_of(item).map.unapply(&t)
                    };
                    Some((id, t))
                })
                .collect::<Vec<_>>()
        });
        match draft {
            Some(placed) => {
                for (id, t) in &placed {
                    self.engine
                        .set_transform_override(canvas_target(vert), *id, Some(*t));
                }
                let ids = placed.into_iter().map(|(id, _)| id).collect();
                self.drag_override = Some((vert, ids));
                // A pointer held still over a still scene asks for no frames, and an entry nobody
                // refreshes expires: the picture would drop back to the old place mid-drag.
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            // No gesture on this pane: drop what this pane published, if anything.
            None => {
                if self.drag_override.as_ref().is_some_and(|(v, _)| *v == vert) {
                    self.clear_drag_override();
                }
            }
        }
    }

    /// Takes the transient override away again. The scene already says either the committed
    /// placement (release) or the press-time one (Escape), so no write is needed.
    fn clear_drag_override(&mut self) {
        if let Some((vert, ids)) = self.drag_override.take() {
            for id in ids {
                self.engine
                    .set_transform_override(canvas_target(vert), id, None);
            }
        }
    }

    /// Ends a gesture without writing the scene (Escape, or the edit scene changing under it).
    fn cancel_drag(&mut self) {
        if let Some(mut drag) = self.drag.take() {
            match &mut drag.kind {
                DragKind::Move(state) => state.cancel(),
                DragKind::Handles(state) => state.cancel(),
                DragKind::Slide(s) => s.current = s.original,
            }
        }
        self.clear_drag_override();
    }

    fn preview(&mut self, ui: &mut egui::Ui, avail: Rect) {
        self.canvas_pane(ui, avail, false)
    }

    fn canvas_pane(&mut self, ui: &mut egui::Ui, avail: Rect, vert: bool) {
        // A gesture belongs to the scene it started on. If the edit scene changed under it (a
        // switch, a load, a hotkey, compaction) drop it and its override: writing a placement into a
        // document the pointer never touched is worse than losing the gesture.
        let scene_changed = self
            .drag
            .as_ref()
            .is_some_and(|d| d.scene != self.edit_scene().name);
        if scene_changed {
            self.cancel_drag();
        }
        let (cw, ch) = if vert {
            self.vertical_size().unwrap_or((1080.0, 1920.0))
        } else {
            self.canvas_size()
        };
        // Fitted to the pane, centred, and on whole physical pixels (see `picture_rect`). `scale`
        // comes back from the snapped rect, so the hit-test transform and the drawn picture agree.
        let rect = picture_rect(avail, cw, ch, ui.ctx().pixels_per_point());
        let scale = (rect.width() / cw).min(rect.height() / ch).max(0.01);
        let rounding = (theme::radius() - 4.0).max(2.0);
        // Interact over the whole pane so handles that stick out past the
        // canvas (the rotation knob of an item at the top edge) still work.
        ui.allocate_rect(rect, Sense::hover());
        let view = super::canvas_edit::View {
            rect,
            pane: avail,
            scale,
        };
        self.check_crop();
        // The crop view has this pane to itself until it is closed.
        let cropping = self.crop_view.as_ref().is_some_and(|c| c.vert == vert);
        let resp = ui.interact(
            avail.intersect(ui.clip_rect()),
            ui.id().with(("canvas", vert)),
            Sense::click_and_drag(),
        );
        // Side by side, working on a canvas makes it the one being edited everywhere.
        let both = self.both_canvases_open();
        let can_edit = vert || self.settings.output != OutputMode::Vertical;
        if both && can_edit && resp.is_pointer_button_down_on() && self.edit_vertical != vert {
            self.edit_vertical = vert;
            ui.ctx().request_repaint();
        }
        let marked = both && self.editing_vertical() == vert;
        let painter = ui.painter_at(avail);

        painter.rect_filled(rect, rounding, Color32::BLACK);
        self.note_preview_drawn(ui, rect, vert);
        let tex = if vert {
            self.window_vertical
                .map(|(_, id)| id)
                .or_else(|| self.vertical_tex.as_ref().map(|t| t.id()))
        } else if self.studio_mode {
            self.window_studio
                .map(|(_, id)| id)
                .or_else(|| self.studio_tex.as_ref().map(|t| t.id()))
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
                theme::font_display(theme::TYPE_TITLE),
                theme::muted(),
            );
        }
        painter.rect_stroke(
            rect.shrink(0.5),
            rounding,
            if marked {
                Stroke::new(2.0, theme::accent())
            } else {
                Stroke::new(1.0, theme::line_soft())
            },
            if marked {
                StrokeKind::Outside
            } else {
                StrokeKind::Inside
            },
        );
        if self.engine.is_streaming() && !self.studio_mode {
            live_badge(&painter, rect);
        }
        if vert || !self.studio_mode {
            self.rehearse_overlay(ui, rect, vert);
        }

        let to_canvas =
            |p: Pos2| Pos2::new((p.x - rect.left()) / scale, (p.y - rect.top()) / scale);

        // Visible items, topmost first, for hit testing.
        let items = self.placed_items(vert);
        let hit = |cp: Pos2| {
            items
                .iter()
                .find(|i| i.3.contains(i.2 .0, i.2 .1, cp.x, cp.y))
        };
        // A click goes through a locked source, as in OBS; it is picked in the Sources list.
        let pick = |cp: Pos2| {
            items
                .iter()
                .find(|i| !i.1 && i.3.contains(i.2 .0, i.2 .1, cp.x, cp.y))
        };

        // Right-click: select what's under the pointer and show its menu
        // (as in OBS), followed by the preview options.
        if resp.secondary_clicked() {
            let under = resp
                .interact_pointer_pos()
                .and_then(|p| hit(to_canvas(p)))
                .map(|i| self.level_of(i.0));
            // On part of a selection, the menu is for all of it.
            if !under.is_some_and(|id| self.is_selected(id)) {
                self.select_only(under);
            }
        }
        // On the vertical canvas "Hide" means hidden there only.
        let target = self.selected.and_then(|id| {
            let it = self.edit_scene().items.iter().find(|i| i.id == id)?;
            Some((id, self.menu_state(it, self.shown_on(vert, id))))
        });
        let mut menu_action = None;
        resp.context_menu(|ui| {
            if let Some((_, state)) = target {
                menu_action = source_menu(ui, state);
                ui.separator();
            }
            // One row, not five: on a source this menu is long already.
            let row = super::sources::menu_text(Icon::Display, "Preview");
            crate::kit::form_menu(ui, row, |ui| {
                crate::docks::preview_menu(ui, &mut self.settings.ui);
            });
        });
        if let (Some(a), Some((id, _))) = (menu_action, target) {
            self.source_action(id, a, vert);
        }

        // OBS's modifiers: Alt on a side or corner crops, Shift on a corner stretches, Ctrl moves
        // without snapping.
        let (alt, shift, free) = ui.input(|i| {
            let m = i.modifiers;
            (m.alt, m.shift, m.ctrl || m.command)
        });
        if ui.input(|i| i.pointer.any_pressed()) {
            if resp.contains_pointer() {
                self.keys_on_canvas = Some(vert);
            } else if self.keys_on_canvas == Some(vert) {
                self.keys_on_canvas = None;
            }
        }
        let mode = if alt || cropping {
            crate::canvas_handles::HandleMode::Crop
        } else {
            crate::canvas_handles::HandleMode::Resize
        };
        // The box with the grips. A hidden source has none to grab.
        let mut chosen = self
            .target_on(vert)
            .filter(|c| c.set || items.iter().any(|i| c.ids.contains(&i.0)));
        let held = ui.input(super::selection::click_modifiers);
        let extend = held.shift || held.ctrl || held.command;
        let grip_at = |c: &super::selection::Target, cp: Pos2| {
            // Grips of a source hanging off the canvas are clamped into the
            // pane, so they stay grabbable; the drag still reads the pointer.
            let hits = crate::canvas_handles::clamp_to_pane(
                grips_of(c, scale, mode),
                rect.min,
                scale,
                avail,
            );
            crate::canvas_handles::hit_test(&hits, cp)
        };

        if resp.drag_started() {
            // Hit-test where the button went down, not where the pointer is
            // once egui has decided it's a drag (a few pixels later), so a
            // quick grab of a small handle still gets the handle.
            if let Some(p) = ui
                .input(|i| i.pointer.press_origin())
                .or(resp.interact_pointer_pos())
            {
                let cp = to_canvas(p);
                // Grips stick out past the box and win over whatever is there, as in OBS: with a
                // game filling the canvas there is always another source under their outer half.
                let grip = chosen
                    .as_ref()
                    .filter(|c| !c.locked)
                    .and_then(|c| grip_at(c, cp));
                let body = if cropping { None } else { pick(cp) };
                let body = body.map(|it| self.level_of(it.0));
                let scene = self.edit_scene().name.clone();
                let start = press_start(grip, body);
                if let PressStart::Move(id) = start {
                    if !self.is_selected(id) {
                        if extend {
                            self.toggle_selected(id);
                        } else {
                            self.select_only(Some(id));
                        }
                    }
                    chosen = self.target_on(vert);
                }
                let kind = match (start, &chosen) {
                    (PressStart::Handle(handle), Some(c)) => {
                        let mut state = crate::canvas_handles::HandleDrag::new(
                            handle,
                            if c.set {
                                crate::canvas_handles::HandleMode::Resize
                            } else {
                                mode
                            },
                            cp,
                            c.t,
                            c.src,
                            canvas_kind(vert),
                        );
                        state.ratio = self.crop_view.as_ref().and_then(|c| c.ratio);
                        Some(DragKind::Handles(state))
                    }
                    (PressStart::Move(_), Some(c)) if !c.locked => Some(DragKind::Move(
                        crate::canvas_drag::DragState::new(cp, c.t, c.src, canvas_kind(vert)),
                    )),
                    (PressStart::Nothing, Some(c))
                        if cropping && c.t.contains(c.src.0, c.src.1, cp.x, cp.y) =>
                    {
                        Some(DragKind::Slide(Slide {
                            start: cp,
                            original: c.t,
                            current: c.t,
                        }))
                    }
                    (PressStart::Nothing, _) if !cropping => {
                        self.marquee = Some(Marquee {
                            vert,
                            from: cp,
                            before: self.selection(),
                            add: extend,
                        });
                        None
                    }
                    _ => None,
                };
                if let (Some(kind), Some(c)) = (kind, &chosen) {
                    self.drag = Some(Drag {
                        id: c.ids[0],
                        src_size: c.src,
                        vert,
                        scene,
                        kind,
                        set: c.set.then(|| c.clone()),
                    });
                }
            }
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                let cp = to_canvas(p);
                let on_handle = chosen
                    .as_ref()
                    .filter(|c| !c.locked)
                    .is_some_and(|c| grip_at(c, cp).is_some());
                if cropping {
                    // A click beside the frame finishes, like Done.
                    let on_frame = chosen
                        .as_ref()
                        .is_some_and(|c| c.t.contains(c.src.0, c.src.1, cp.x, cp.y));
                    if !on_handle && !on_frame {
                        self.crop_view = None;
                    }
                } else if !on_handle {
                    let leaf = pick(cp).map(|i| i.0);
                    let level = leaf.map(|i| self.level_of(i));
                    match level {
                        Some(id) if extend => self.toggle_selected(id),
                        None if extend => {}
                        _ => self.select_only(level),
                    }
                    // A double click goes into a group, one level at a time.
                    if let (true, Some(leaf), Some(level)) = (resp.double_clicked(), leaf, level) {
                        self.select_only(Some(self.level_inside(leaf, level)));
                    }
                }
            }
        }
        self.marquee_step(ui, &resp, vert, &to_canvas, &items);

        // Snap lines for a move or a resize: the canvas plus every other visible item.
        let snap_set = self.drag.as_ref().and_then(|d| {
            if d.vert != vert
                || matches!(&d.kind, DragKind::Slide(_))
                || d.handle_mode() == Some(crate::canvas_handles::HandleMode::Crop)
            {
                return None;
            }
            let mut set = crate::canvas_drag::SnapSet::new(Vec2::new(cw, ch), 0.0);
            for (id, _, (w, h), t) in &items {
                let moving = d
                    .set
                    .as_ref()
                    .is_some_and(|s| s.leaves.iter().any(|l| l.0 == *id));
                if *id == d.id || moving {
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
                let targets: &[crate::canvas_drag::SnapTarget] =
                    snap_set.as_ref().map_or(&[], |set| set.targets());
                let reach = crate::canvas_drag::canvas_threshold(scale);
                match &mut drag.kind {
                    DragKind::Move(state) => {
                        state.no_snap = free;
                        state.canvas_size = Vec2::new(cw, ch);
                        state.update(cp, targets, reach);
                    }
                    DragKind::Handles(state) => {
                        // A set has one scale: it keeps its shape.
                        state.shift_held = shift && drag.set.is_none();
                        state.update(cp, if free { &[] } else { targets }, reach);
                    }
                    DragKind::Slide(s) => {
                        s.current = crate::canvas_handles::slide_picture(&s.original, cp - s.start);
                    }
                }
            }
        }
        if resp.drag_stopped() && self.drag.as_ref().is_some_and(|d| d.vert == vert) {
            if let Some(mut drag) = self.drag.take() {
                self.clear_drag_override();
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
                    DragKind::Slide(s) => (s.current != s.original).then_some(s.current),
                };
                let start = drag.original();
                write_commit(committed, |t| match &drag.set {
                    Some(set) => {
                        let map = super::selection::map_between(&start, &t);
                        self.map_items(vert, &set.ids, map);
                    }
                    None => self.set_layout(vert, id, src, |tf| *tf = t),
                });
            }
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            // Nothing has been written during the gesture, so dropping the
            // draft (and its override) restores the press-time transform.
            self.cancel_drag();
            if let Some(m) = self.marquee.take() {
                self.select_all(m.before);
            }
        }

        // The picture follows the gesture. The draft transform goes to the compositor as a
        // transient override — never to the scene — every frame the gesture is live (refreshing it
        // is also what keeps it from expiring); release and Escape above took it away first, so
        // this frame draws the committed (or restored) placement instead of one more draft.
        self.sync_drag_override(ui.ctx(), vert);

        self.canvas_overlay(ui, &resp, view, vert, mode, &items);
    }

    /// The selection box drawn from an empty part of the canvas: what it touches is selected as it
    /// goes.
    fn marquee_step(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        vert: bool,
        to_canvas: &dyn Fn(Pos2) -> Pos2,
        items: &[super::selection::Placed],
    ) {
        let Some(m) = self.marquee.as_ref().filter(|m| m.vert == vert) else {
            return;
        };
        if let Some(p) = resp.interact_pointer_pos() {
            let area = Rect::from_two_pos(m.from, to_canvas(p));
            let mut ids = if m.add { m.before.clone() } else { Vec::new() };
            // Back to front, so the front one ends up the main one.
            for (leaf, locked, src, t) in items.iter().rev() {
                let (x0, y0, x1, y1) = t.bounds(src.0, src.1);
                let b = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
                if *locked || !area.intersects(b) {
                    continue;
                }
                let mut id = *leaf;
                while let Some(p) = self
                    .edit_scene()
                    .items
                    .iter()
                    .find(|i| i.id == id)
                    .and_then(|i| i.parent)
                {
                    id = p;
                }
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            self.select_all(ids);
        }
        if resp.drag_stopped() || !ui.input(|i| i.pointer.any_down()) {
            self.marquee = None;
        }
    }

    /// Selection outline, grips and the live gesture's feedback. The scene is not written until
    /// release: the draft transform is what moves here, and it is also what the picture was drawn
    /// with (through the engine's transient override), so the box and the picture agree for the
    /// whole gesture.
    fn canvas_overlay(
        &mut self,
        ui: &mut egui::Ui,
        resp: &egui::Response,
        view: super::canvas_edit::View,
        vert: bool,
        mode: crate::canvas_handles::HandleMode,
        items: &[super::selection::Placed],
    ) {
        use super::canvas_edit as edit;
        use crate::canvas_handles as grips;
        let painter = ui.painter_at(view.pane);
        let cropping = self.crop_view.as_ref().is_some_and(|c| c.vert == vert);
        let gesture = self.drag.as_ref().filter(|d| d.vert == vert);
        let pointer = gesture
            .and_then(|_| resp.interact_pointer_pos())
            .or(resp.hover_pos());
        let to_canvas = |p: Pos2| ((p - view.rect.min) / view.scale).to_pos2();

        if let Some(m) = self.marquee.as_ref().filter(|m| m.vert == vert) {
            if let Some(p) = resp.interact_pointer_pos() {
                let from = view.screen(m.from.x, m.from.y);
                edit::marquee(&painter, view, Rect::from_two_pos(from, p));
            }
        }
        if let Some(chosen) = self.target_on(vert) {
            let (locked, src) = (chosen.locked, chosen.src);
            let dragging = gesture.filter(|d| chosen.ids.contains(&d.id));
            let t = dragging.map_or(chosen.t, Drag::current_transform);
            // The scene still has the press-time box, so the live one keeps that size to scale from.
            let src = dragging.map_or(src, |d| d.src_size);
            let mode = dragging.and_then(Drag::handle_mode).unwrap_or(mode);
            let shown = super::selection::Target {
                t,
                src,
                ..chosen.clone()
            };
            // Same clamping as the press hit-test, so the drawn grips sit
            // where the pointer can actually grab them.
            let hits = grips::clamp_to_pane(
                grips_of(&shown, view.scale, mode),
                view.rect.min,
                view.scale,
                view.pane,
            );
            if chosen.set {
                let map = dragging.map(Drag::map);
                for (_, _, src, t) in &chosen.leaves {
                    let t = map.map_or(*t, |m| m.apply(t));
                    edit::member_outline(&painter, view, &t, *src);
                }
            }
            let on_grip = pointer
                .filter(|_| !locked && dragging.is_none())
                .and_then(|p| grips::hit_test(&hits, to_canvas(p)));
            let hot = dragging.and_then(Drag::handle).or(on_grip);

            if cropping {
                edit::crop_frame(&painter, view, &t, src, self.crop_texture(), hot);
            } else {
                if let Some(d) = dragging {
                    if d.original() != t {
                        edit::ghost(&painter, view, &d.original(), src);
                    }
                }
                edit::selection(&painter, view, &t, src, &hits, locked, hot);
            }
            if let Some(d) = dragging {
                let lines = match &d.kind {
                    DragKind::Move(state) => state.guides(),
                    DragKind::Handles(state) => state.guides(),
                    DragKind::Slide(_) => &[],
                };
                let (x0, y0, x1, y1) = t.bounds(src.0, src.1);
                let on_screen = Rect::from_two_pos(view.screen(x0, y0), view.screen(x1, y1));
                edit::guides(&painter, view, lines, on_screen);
                if let (DragKind::Handles(state), Some(p)) = (&d.kind, pointer) {
                    if let Some(value) = state.label() {
                        let hint = (state.mode() == grips::HandleMode::Resize).then(|| {
                            let shape = !state.handle().is_rotate();
                            let hint = if chosen.set && shape {
                                "Shape kept"
                            } else {
                                state.hint()
                            };
                            (hint, shape.then(|| state.keeps_shape()))
                        });
                        edit::readout(&painter, view, p, value, hint);
                    }
                }
            }
            let cursor = match (hot, dragging.map(|d| &d.kind)) {
                (Some(h), _) => Some(grips::cursor(h, mode, t.rotation)),
                (None, Some(DragKind::Move(_) | DragKind::Slide(_))) => {
                    Some(egui::CursorIcon::Grabbing)
                }
                _ => pointer
                    .map(to_canvas)
                    .filter(|p| !locked && t.contains(src.0, src.1, p.x, p.y))
                    .map(|_| {
                        if cropping {
                            egui::CursorIcon::Grab
                        } else {
                            egui::CursorIcon::Move
                        }
                    }),
            };
            if let Some(cursor) = cursor {
                ui.ctx().set_cursor_icon(cursor);
            }
            if hot.is_some() {
                self.canvas_bar(ui, view, vert, resp.contains_pointer());
                return;
            }
        }
        // What a click would pick. Nothing lights up over the source that is already selected.
        if !cropping && self.drag.is_none() {
            let under = resp.hover_pos().map(to_canvas).and_then(|p| {
                items
                    .iter()
                    .find(|(_, locked, src, t)| !locked && t.contains(src.0, src.1, p.x, p.y))
            });
            let level = under.map(|(leaf, ..)| self.level_of(*leaf));
            if let (Some((leaf, _, src, t)), Some(id)) =
                (under, level.filter(|id| !self.is_selected(*id)))
            {
                // A group lights up whole.
                let (src, t) = if id == *leaf {
                    (*src, *t)
                } else {
                    let inside = self.scenes.descendants(id);
                    let all: Vec<_> = items
                        .iter()
                        .filter(|i| inside.contains(&i.0))
                        .copied()
                        .collect();
                    let b = super::selection::around(&all).unwrap_or(Rect::ZERO);
                    let t = Transform {
                        x: b.min.x,
                        y: b.min.y,
                        scale_x: b.width() / 1000.0,
                        scale_y: b.height() / 1000.0,
                        ..Default::default()
                    };
                    ((1000, 1000), t)
                };
                if let Some((icon, name)) = self.hover_name(id) {
                    edit::hover_outline(&painter, view, &t, src, name, icon);
                }
            }
        }
        let over = ui.rect_contains_pointer(view.pane);
        self.canvas_bar(ui, view, vert, over);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas_drag;
    use crate::canvas_handles::{self, HandleKind, HandleMode};
    use eframe::egui::{pos2, vec2, Rect};
    use ferrous_core::Transform;

    /// The preview picture is a texture drawn into a point rect. [`picture_rect`] must put its edges
    /// on whole physical pixels — so the sampling phase does not drift sub-pixel by sub-pixel while
    /// a splitter is dragged — while keeping the canvas shape and the pane's centre.
    #[test]
    fn the_picture_rect_snaps_to_whole_pixels_and_keeps_the_canvas_shape() {
        for ppp in [1.0, 1.25, 1.5] {
            for (w, h) in [
                (300.0, 180.0),
                (321.0, 181.0),
                (641.0, 361.0),
                (853.0, 480.0),
            ] {
                let avail = Rect::from_min_size(pos2(12.0, 7.5), vec2(w, h));
                let rect = picture_rect(avail, 1920.0, 1080.0, ppp);
                for edge in [rect.min.x, rect.min.y, rect.max.x, rect.max.y] {
                    let px = edge * ppp;
                    assert!(
                        (px - px.round()).abs() < 1e-3,
                        "ppp {ppp}, pane {w}x{h}: {edge} pt = {px} px is not on a whole pixel"
                    );
                }
                assert!(
                    avail.expand(0.5 / ppp).contains_rect(rect),
                    "ppp {ppp}, pane {w}x{h}: {rect:?} is not inside {avail:?}"
                );
                assert!((rect.center().x - avail.center().x).abs() <= 0.5 / ppp);
                assert!((rect.center().y - avail.center().y).abs() <= 0.5 / ppp);
                let shape = rect.width() / rect.height();
                assert!(
                    (shape - 1920.0 / 1080.0).abs() < 0.01,
                    "ppp {ppp}, pane {w}x{h}: snapped shape {shape}"
                );
            }
        }
    }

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

    /// A still scene is not live; a capture is; a nested scene recurses. This is what keeps an
    /// empty/colour/text scene on the 1 Hz floor while a capture keeps the preview's rate.
    #[test]
    fn preview_repaints_when_either_studio_scene_has_motion() {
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

        c.current = live_scene;
        assert!(preview_scenes_can_animate(&c, still_scene));
        c.current = still_scene;
        assert!(preview_scenes_can_animate(&c, live_scene));
        assert!(!preview_scenes_can_animate(&c, still_scene));

        let empty = Scene::new("Empty");
        assert!(!scene_can_animate(&empty, std::slice::from_ref(&empty), 0));
    }

    /// A still scene publishes no new serial, so 60 frames ask for no repaint at all.
    #[test]
    fn a_static_preview_serial_never_asks_for_a_repaint() {
        for _ in 0..60 {
            assert!(!needs_preview_repaint(42, 42, false, false));
        }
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
}
