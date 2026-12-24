//! Preview pane, preview textures, canvas layout and canvas interaction.
//!
//! Split out of `app` (see `docs/APP-SPLIT-PLAN.md`); the bodies are unchanged.

// Child modules share the parent's imports and private helpers.
use super::sources::source_menu;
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
    // Evidence for the S1 measurement (`docs/wip/perf/AUDIT-PREVIEW.md`): a launch that logs this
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
    let view = Some(wp.texture.create_view(&Default::default()));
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

impl FerrousApp {
    /// Whether the preview surface is showing something that can change on its own. A still scene
    /// is redrawn by the engine at the preview rate anyway (the ring rotates with an identical
    /// picture), so its serial is not a change signal; this is what tells the notify callback when
    /// the serial is worth comparing.
    pub(super) fn preview_is_live(&self) -> bool {
        if self.multiview_open || self.source_projector.is_some() {
            return true; // an explicit live view is on screen
        }
        scene_can_animate(self.edit_scene(), &self.scenes.scenes, 0)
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
    pub(super) fn window_hidden(ctx: &egui::Context) -> bool {
        ctx.input(|i| {
            let v = i.viewport();
            v.minimized == Some(true) || v.occluded == Some(true)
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
        } else if let Some(item) = self.item_mut(id) {
            f(&mut item.transform);
        }
    }

    /// Publishes the live gesture's draft transform to the compositor as a transient override, so
    /// the picture follows the pointer while the scene is still untouched (release writes the one
    /// `set_layout`). Called every frame a pane draws with a gesture on it: a refreshed entry never
    /// expires, and the compositor's override map is the only place the draft reaches the picture.
    fn sync_drag_override(&mut self, vert: bool) {
        let draft = self
            .drag
            .as_ref()
            .filter(|d| d.vert == vert)
            .map(|d| (d.id, d.current_transform()));
        match draft {
            Some((id, t)) => {
                self.engine
                    .set_transform_override(canvas_target(vert), id, Some(t));
                self.drag_override = Some((vert, id));
            }
            // No gesture on this pane: drop what this pane published, if anything.
            None => {
                if self.drag_override.is_some_and(|(v, _)| v == vert) {
                    self.clear_drag_override();
                }
            }
        }
    }

    /// Takes the transient override away again. The scene already says either the committed
    /// placement (release) or the press-time one (Escape), so no write is needed.
    fn clear_drag_override(&mut self) {
        if let Some((vert, id)) = self.drag_override.take() {
            self.engine
                .set_transform_override(canvas_target(vert), id, None);
        }
    }

    /// Ends a gesture without writing the scene (Escape, or the edit scene changing under it).
    fn cancel_drag(&mut self) {
        if let Some(mut drag) = self.drag.take() {
            match &mut drag.kind {
                DragKind::Move(state) => state.cancel(),
                DragKind::Handles(state) => state.cancel(),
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
                let drag_scene = self.edit_scene().name.clone();
                match press_start(grip, body.map(|it| it.0)) {
                    PressStart::Handle(handle) => {
                        if let Some((id, _, src, t)) = selected_item {
                            self.drag = Some(Drag {
                                id,
                                src_size: src,
                                vert,
                                scene: drag_scene,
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
                                scene: drag_scene,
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
                };
                write_commit(committed, |t| {
                    self.set_layout(vert, id, src, |tf| *tf = t);
                });
            }
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            // Nothing has been written during the gesture, so dropping the
            // draft (and its override) restores the press-time transform.
            self.cancel_drag();
        }

        // The picture follows the gesture. The draft transform goes to the compositor as a
        // transient override — never to the scene — every frame the gesture is live (refreshing it
        // is also what keeps it from expiring); release and Escape above took it away first, so
        // this frame draws the committed (or restored) placement instead of one more draft.
        self.sync_drag_override(vert);

        // Selection outline, grips and the live gesture's feedback. The scene is not written until
        // release: the draft transform is what moves here, and it is also what the picture above
        // was drawn with (through the engine's transient override), so the box and the picture
        // agree for the whole gesture.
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
