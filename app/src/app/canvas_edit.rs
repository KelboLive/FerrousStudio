//! What the canvas draws on top of the picture while sources are being arranged: the selection and
//! its grips, the crop view, the quick actions and the small labels. The geometry is in
//! `canvas_drag` and `canvas_handles`; the gestures are read in `preview::canvas_pane`.

use super::sources::{source_look, SourceAction};
use super::*;
use crate::canvas_handles::{self as grips, HandleHit, HandleKind};

/// The line a source has lined up with. Its own colour, so it is never taken for the selection.
const SNAP: Color32 = Color32::from_rgb(255, 111, 207);
/// Behind the labels that sit on the picture: dark enough to read over anything.
const LABEL_FILL: Color32 = Color32::from_rgba_premultiplied(12, 13, 17, 235);

/// The crop view of one source: the frame in front, what it cuts off dimmed behind it.
pub(super) struct CropView {
    pub id: u64,
    pub vert: bool,
    pub scene: String,
    /// Held while a side is pulled.
    pub ratio: Option<f32>,
    /// What Escape puts back.
    pub before: Transform,
}

pub(super) const CROP_RATIOS: [(&str, Option<f32>); 4] = [
    ("Free", None),
    ("16:9", Some(16.0 / 9.0)),
    ("1:1", Some(1.0)),
    ("9:16", Some(9.0 / 16.0)),
];

/// How a canvas pane maps to the window.
#[derive(Clone, Copy)]
pub(super) struct View {
    /// The picture.
    pub rect: Rect,
    /// The pane around it; labels and bars stay inside this.
    pub pane: Rect,
    /// Screen points per canvas pixel.
    pub scale: f32,
}

impl View {
    /// Canvas point to screen position.
    pub fn screen(&self, x: f32, y: f32) -> Pos2 {
        self.rect.min + Vec2::new(x, y) * self.scale
    }

    fn corners(&self, t: &Transform, src: (u32, u32)) -> [Pos2; 4] {
        t.corners(src.0, src.1).map(|(x, y)| self.screen(x, y))
    }
}

fn bounds(points: &[Pos2]) -> Rect {
    Rect::from_points(points)
}

/// A label on the picture. `at` is its top-left; it is moved to stay inside `pane`.
fn label(
    painter: &egui::Painter,
    pane: Rect,
    at: Pos2,
    icon: Option<(Icon, Color32)>,
    text: &str,
    font: egui::FontId,
    (fill, ink): (Color32, Color32),
) -> Rect {
    let galley = painter.layout_no_wrap(text.to_owned(), font, ink);
    let lead = if icon.is_some() { 19.0 } else { 0.0 };
    let size = Vec2::new(galley.size().x + lead + 18.0, 24.0);
    let inner = pane.shrink(4.0);
    let min = Pos2::new(
        at.x.min(inner.right() - size.x).max(inner.left()),
        at.y.min(inner.bottom() - size.y).max(inner.top()),
    );
    let rect = Rect::from_min_size(min, size);
    painter.rect_filled(rect, 6.0, fill);
    if let Some((icon, colour)) = icon {
        let c = Pos2::new(rect.left() + 16.0, rect.center().y);
        icons::paint(
            painter,
            Rect::from_center_size(c, Vec2::splat(14.0)),
            icon,
            colour,
        );
    }
    painter.galley(
        Pos2::new(
            rect.left() + 9.0 + lead,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        ink,
    );
    rect
}

/// The size or angle beside the pointer, with one line on what the gesture does.
pub(super) fn readout(
    painter: &egui::Painter,
    view: View,
    pointer: Pos2,
    value: &str,
    hint: Option<(&str, Option<bool>)>,
) {
    let font = theme::font_display(theme::TYPE_MICRO);
    let at = pointer + Vec2::new(18.0, 14.0);
    let r = label(
        painter,
        view.pane,
        at,
        None,
        value,
        font,
        (LABEL_FILL, Color32::WHITE),
    );
    if let Some((hint, keeps)) = hint {
        let icon = keeps.map(|kept| {
            if kept {
                (Icon::Lock, theme::ok())
            } else {
                (Icon::Unlock, theme::muted())
            }
        });
        label(
            painter,
            view.pane,
            r.left_bottom() + Vec2::new(0.0, 5.0),
            icon,
            hint,
            theme::font_ui(theme::TYPE_MICRO),
            (LABEL_FILL, Color32::from_gray(215)),
        );
    }
}

/// The pink lines, and the words for the one that is not obvious from where it is.
pub(super) fn guides(
    painter: &egui::Painter,
    view: View,
    guides: &[crate::canvas_drag::Guide],
    item: Rect,
) {
    let paint = painter.with_clip_rect(view.rect.intersect(painter.clip_rect()));
    for g in guides {
        paint.line_segment(g.screen_line(view.rect, view.scale), Stroke::new(1.5, SNAP));
    }
    if let Some(g) = guides
        .iter()
        .find(|g| g.kind == crate::canvas_drag::GuideKind::Gap)
    {
        label(
            painter,
            view.pane,
            item.left_top() - Vec2::new(0.0, 34.0),
            None,
            &g.label,
            theme::font_display(theme::TYPE_MICRO),
            (SNAP, Color32::from_rgb(48, 8, 36)),
        );
    }
}

/// Where the source was when it was picked up.
pub(super) fn ghost(painter: &egui::Painter, view: View, t: &Transform, src: (u32, u32)) {
    let k = view.corners(t, src);
    let line = [k[0], k[1], k[2], k[3], k[0]];
    painter.extend(egui::Shape::dashed_line(
        &line,
        Stroke::new(1.5, Color32::from_white_alpha(150)),
        6.0,
        5.0,
    ));
}

/// The source under the pointer: an outline and its name.
pub(super) fn hover_outline(
    painter: &egui::Painter,
    view: View,
    t: &Transform,
    src: (u32, u32),
    name: &str,
    icon: Icon,
) {
    let k = view.corners(t, src);
    painter.add(egui::Shape::closed_line(
        k.to_vec(),
        Stroke::new(1.5, Color32::from_white_alpha(230)),
    ));
    let b = bounds(&k);
    let above = b.top() - 30.0 >= view.pane.top();
    let at = Pos2::new(b.left(), if above { b.top() - 30.0 } else { b.top() + 6.0 });
    let ink = Color32::from_rgb(18, 20, 26);
    label(
        painter,
        view.pane,
        at,
        Some((icon, ink)),
        name,
        theme::font_display(theme::TYPE_MICRO),
        (Color32::WHITE, ink),
    );
}

/// A box being drawn to select with.
pub(super) fn marquee(painter: &egui::Painter, view: View, r: Rect) {
    let r = r.intersect(view.pane);
    painter.rect(
        r,
        2.0,
        theme::accent().gamma_multiply(0.14),
        Stroke::new(1.0, theme::accent()),
        StrokeKind::Inside,
    );
}

/// One source among several selected, or inside a selected group.
pub(super) fn member_outline(painter: &egui::Painter, view: View, t: &Transform, src: (u32, u32)) {
    painter.add(egui::Shape::closed_line(
        view.corners(t, src).to_vec(),
        Stroke::new(1.0, theme::accent().gamma_multiply(0.6)),
    ));
}

/// The selected source's outline and grips. Sides that are cropped are green, as in OBS.
pub(super) fn selection(
    painter: &egui::Painter,
    view: View,
    t: &Transform,
    src: (u32, u32),
    hits: &[HandleHit; 9],
    locked: bool,
    hot: Option<HandleKind>,
) {
    let k = view.corners(t, src);
    if locked {
        painter.add(egui::Shape::closed_line(
            k.to_vec(),
            Stroke::new(1.5, theme::muted()),
        ));
        return;
    }
    let accent = theme::accent();
    let cut = grips::cropped_sides(t);
    // Corners go round from the top-left; sides are left, top, right, bottom.
    for (i, side) in [(0, 1), (1, 2), (2, 3), (3, 0)] {
        let c = if cut[side] { theme::ok() } else { accent };
        painter.line_segment([k[i], k[(i + 1) % 4]], Stroke::new(2.0, c));
    }
    let at = |h: &HandleHit| view.screen(h.center.x, h.center.y);
    if let Some(knob) = hits.iter().find(|h| h.kind.is_rotate() && h.enabled) {
        let c = at(knob);
        let on = hot == Some(HandleKind::Rotate);
        painter.line_segment([(k[0] + k[1].to_vec2()) / 2.0, c], Stroke::new(1.5, accent));
        let r = if on { 11.0 } else { 9.5 };
        painter.circle_filled(c, r, accent);
        icons::paint(
            painter,
            Rect::from_center_size(c, Vec2::splat(r * 1.35)),
            Icon::Redo,
            theme::on_accent(),
        );
    }
    let (sin, cos) = t.rotation.to_radians().sin_cos();
    for h in hits.iter().filter(|h| h.enabled && !h.kind.is_rotate()) {
        let c = at(h);
        let grow = if hot == Some(h.kind) { 1.25 } else { 1.0 };
        if h.kind.is_corner() {
            let r = grips::HANDLE_SCREEN_PX / 2.0 * grow;
            painter.circle(c, r, Color32::WHITE, Stroke::new(2.0, accent));
        } else {
            // A pill lying along its side.
            let flat = matches!(h.kind, HandleKind::N | HandleKind::S);
            let along = if flat {
                Vec2::new(cos, sin)
            } else {
                Vec2::new(-sin, cos)
            } * (6.0 * grow);
            for (w, colour) in [(9.0 * grow, accent), (5.0 * grow, Color32::WHITE)] {
                painter.line_segment([c - along, c + along], Stroke::new(w, colour));
                painter.circle_filled(c - along, w / 2.0, colour);
                painter.circle_filled(c + along, w / 2.0, colour);
            }
        }
    }
}

/// The crop view: the canvas dimmed, the whole picture faint, the kept part bright inside its
/// frame. `tex` is the source on its own, uncropped; without it only the dimming is drawn.
pub(super) fn crop_frame(
    painter: &egui::Painter,
    view: View,
    t: &Transform,
    src: (u32, u32),
    tex: Option<egui::TextureId>,
    hot: Option<HandleKind>,
) {
    let full = grips::full_size(t, src);
    let frame = grips::visible_frame(t, src);
    let (cx, cy) = t.center(src.0, src.1);
    let (c, s) = t.rotation_cs();
    // A point of the whole, unturned picture on the screen.
    let map = |p: Pos2| {
        let d = p - frame.center();
        view.screen(cx + d.x * c - d.y * s, cy + d.x * s + d.y * c)
    };
    let quad = |r: Rect| {
        [
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
        ]
        .map(map)
    };
    let paint = painter.with_clip_rect(view.rect.intersect(painter.clip_rect()));
    if let Some(tex) = tex {
        paint.rect_filled(view.rect, 0.0, Color32::from_black_alpha(165));
        let picture = |r: Rect, tint: Color32| {
            let mut mesh = egui::Mesh::with_texture(tex);
            for (pos, at) in quad(r).into_iter().zip([
                r.left_top(),
                r.right_top(),
                r.right_bottom(),
                r.left_bottom(),
            ]) {
                let (mut u, mut v) = (at.x / full.x, at.y / full.y);
                if t.flip_x {
                    u = 1.0 - u;
                }
                if t.flip_y {
                    v = 1.0 - v;
                }
                mesh.vertices.push(egui::epaint::Vertex {
                    pos,
                    uv: Pos2::new(u, v),
                    color: tint,
                });
            }
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            egui::Shape::mesh(mesh)
        };
        paint.add(picture(
            Rect::from_min_size(Pos2::ZERO, full),
            Color32::from_gray(95),
        ));
        paint.add(picture(frame, Color32::WHITE));
    } else {
        // Dim round the frame: the picture under it is the canvas's own.
        let k = quad(frame);
        let o = [
            view.rect.left_top(),
            view.rect.right_top(),
            view.rect.right_bottom(),
            view.rect.left_bottom(),
        ];
        let mut mesh = egui::Mesh::default();
        for p in o.into_iter().chain(k) {
            mesh.colored_vertex(p, Color32::from_black_alpha(165));
        }
        for i in 0..4u32 {
            let j = (i + 1) % 4;
            mesh.add_triangle(i, j, 4 + j);
            mesh.add_triangle(i, 4 + j, 4 + i);
        }
        paint.add(egui::Shape::mesh(mesh));
    }
    let thirds = Stroke::new(1.0, Color32::from_white_alpha(70));
    for i in 1..3 {
        let f = i as f32 / 3.0;
        let (x, y) = (
            egui::lerp(frame.x_range(), f),
            egui::lerp(frame.y_range(), f),
        );
        painter.line_segment(
            [
                map(Pos2::new(x, frame.top())),
                map(Pos2::new(x, frame.bottom())),
            ],
            thirds,
        );
        painter.line_segment(
            [
                map(Pos2::new(frame.left(), y)),
                map(Pos2::new(frame.right(), y)),
            ],
            thirds,
        );
    }
    let k = quad(frame);
    let cut = grips::cropped_sides(t);
    for (i, side) in [(0, 1), (1, 2), (2, 3), (3, 0)] {
        let c = if cut[side] {
            theme::ok()
        } else {
            Color32::WHITE
        };
        painter.line_segment([k[i], k[(i + 1) % 4]], Stroke::new(2.0, c));
    }
    // Brackets at the corners and a bar on each side, no longer than the frame has room for.
    let (ax, ay) = (Vec2::new(c, s), Vec2::new(-s, c));
    let (w, h) = (frame.width() * view.scale, frame.height() * view.scale);
    let arm = (w.min(h) * 0.25).min(24.0);
    let bar = |a: Pos2, b: Pos2, on: bool| {
        painter.line_segment(
            [a, b],
            Stroke::new(if on { 7.0 } else { 5.0 }, Color32::WHITE),
        );
    };
    for (i, kind) in [
        HandleKind::NW,
        HandleKind::NE,
        HandleKind::SE,
        HandleKind::SW,
    ]
    .into_iter()
    .enumerate()
    {
        let (fx, fy) = kind.fraction();
        let (dx, dy) = (ax * (1.0 - 2.0 * fx), ay * (1.0 - 2.0 * fy));
        let on = hot == Some(kind);
        // Half a line back, so the two arms meet in a square corner.
        bar(k[i] - dx * 2.5, k[i] + dx * arm, on);
        bar(k[i] - dy * 2.5, k[i] + dy * arm, on);
    }
    for (i, kind) in [HandleKind::N, HandleKind::E, HandleKind::S, HandleKind::W]
        .into_iter()
        .enumerate()
    {
        let m = (k[i] + k[(i + 1) % 4].to_vec2()) / 2.0;
        let flat = i % 2 == 0;
        if (if flat { w } else { h }) < arm * 4.0 {
            continue;
        }
        let d = if flat { ax } else { ay } * (arm * 0.7);
        bar(m - d, m + d, hot == Some(kind));
    }
}

/// One button of a bar on the canvas.
pub(super) struct BarItem {
    pub icon: Option<Icon>,
    pub text: &'static str,
    pub tip: &'static str,
    pub lit: bool,
    pub enabled: bool,
}

impl BarItem {
    /// Creates a floating action-bar item.
    pub fn new(icon: impl Into<Option<Icon>>, text: &'static str, tip: &'static str) -> Self {
        Self {
            icon: icon.into(),
            text,
            tip,
            lit: false,
            enabled: true,
        }
    }

    /// Marks this item as the active one.
    pub fn lit(mut self, lit: bool) -> Self {
        self.lit = lit;
        self
    }

    /// Enables or disables this item.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// A row of actions floating by `anchor` (the source's box on the screen): under it, else above it,
/// else over its lower edge. Returns the one that was clicked.
pub(super) fn action_bar(
    ui: &mut egui::Ui,
    id: egui::Id,
    view: View,
    anchor: Rect,
    items: &[BarItem],
    opacity: f32,
) -> Option<usize> {
    const H: f32 = 42.0;
    const PAD: f32 = 5.0;
    let font = theme::font_display(theme::TYPE_MICRO);
    let widths = |ui: &egui::Ui, words: bool| -> Vec<f32> {
        items
            .iter()
            .map(|i| match (i.icon, words) {
                (Some(_), false) => 34.0,
                (icon, _) => {
                    let text = ui.painter().layout_no_wrap(
                        i.text.to_owned(),
                        font.clone(),
                        Color32::WHITE,
                    );
                    text.size().x + if icon.is_some() { 42.0 } else { 22.0 }
                }
            })
            .collect()
    };
    let pane = view.pane.shrink(8.0);
    let total = |w: &[f32]| w.iter().sum::<f32>() + PAD * 2.0 + 2.0 * (w.len() - 1) as f32;
    let mut words = true;
    let mut w = widths(ui, true);
    if total(&w) > pane.width() {
        words = false;
        w = widths(ui, false);
    }
    let size = Vec2::new(total(&w), H);
    if size.x > pane.width() || pane.height() < H * 3.0 {
        return None;
    }
    let below = anchor.bottom() + 16.0;
    // Clear of the turning knob, which stands on the top edge.
    let above = anchor.top() - H - grips::ROTATE_GAP_SCREEN_PX - 18.0;
    let y = if below + H <= pane.bottom() {
        below
    } else if above >= pane.top() {
        above
    } else {
        (anchor.bottom() - H - 14.0).clamp(pane.top(), pane.bottom() - H)
    };
    let x = (anchor.center().x - size.x / 2.0).clamp(pane.left(), pane.right() - size.x);
    let bar = Rect::from_min_size(Pos2::new(x, y), size);
    let mut slot = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(bar));
    let ui = &mut slot;
    ui.set_opacity(opacity);
    // Takes the presses between the buttons, so they do not move the source underneath.
    ui.interact(bar, id.with("bar"), Sense::click_and_drag());
    let paint = ui.painter().clone();
    paint.add(theme::shadow().as_shape(bar, 10.0));
    paint.rect_filled(bar, 10.0, theme::surface());
    paint.rect_stroke(
        bar,
        10.0,
        Stroke::new(1.0, theme::border()),
        StrokeKind::Inside,
    );
    let mut clicked = None;
    let mut left = bar.left() + PAD;
    for (i, (item, w)) in items.iter().zip(w).enumerate() {
        let r = Rect::from_min_size(
            Pos2::new(left, bar.top() + PAD),
            Vec2::new(w, H - PAD * 2.0),
        );
        left += w + 2.0;
        let sense = if item.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let resp = ui.interact(r, id.with(i), sense).on_hover_text(item.tip);
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, item.enabled, item.lit, item.text)
        });
        let ink = if !item.enabled {
            theme::disabled(theme::text())
        } else if item.lit {
            theme::on_accent()
        } else {
            theme::text()
        };
        if item.lit {
            paint.rect_filled(r, 7.0, theme::accent());
        } else if resp.is_pointer_button_down_on() {
            paint.rect_filled(r, 7.0, theme::pressed_fill());
        } else if resp.hovered() && item.enabled {
            paint.rect_filled(r, 7.0, theme::hover_fill());
        }
        if resp.has_focus() {
            paint.rect_stroke(r, 7.0, theme::focus_ring(), StrokeKind::Inside);
        }
        let mut text_x = r.left() + 11.0;
        if let Some(icon) = item.icon {
            let c = if words {
                Pos2::new(r.left() + 19.0, r.center().y)
            } else {
                r.center()
            };
            icons::paint(
                &paint,
                Rect::from_center_size(c, Vec2::splat(16.0)),
                icon,
                ink,
            );
            text_x = r.left() + 32.0;
        }
        if words || item.icon.is_none() {
            paint.text(
                Pos2::new(text_x, r.center().y),
                Align2::LEFT_CENTER,
                item.text,
                font.clone(),
                ink,
            );
        }
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// Arrow keys as a step in canvas pixels: one, or ten with Shift. Each press carries the keys that
/// were held with it, so a quick Shift+arrow counts even when a slow frame sees Shift up again.
fn nudge(events: &[egui::Event]) -> Vec2 {
    let mut by = Vec2::ZERO;
    for e in events {
        let egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } = e
        else {
            continue;
        };
        if modifiers.ctrl || modifiers.alt || modifiers.command {
            continue;
        }
        let step = if modifiers.shift { 10.0 } else { 1.0 };
        by += match key {
            egui::Key::ArrowLeft => Vec2::new(-step, 0.0),
            egui::Key::ArrowRight => Vec2::new(step, 0.0),
            egui::Key::ArrowUp => Vec2::new(0.0, -step),
            egui::Key::ArrowDown => Vec2::new(0.0, step),
            _ => Vec2::ZERO,
        };
    }
    by
}

impl FerrousApp {
    /// The selected item as the canvas `vert` places it: size, placement, locked.
    fn selected_on(&self, vert: bool) -> Option<(u64, (u32, u32), Transform, bool)> {
        if self.selection().len() > 1 {
            return None;
        }
        let item = self
            .edit_scene()
            .items
            .iter()
            .find(|i| Some(i.id) == self.selected)?;
        let (size, _) = self.engine.source_info(item.id)?;
        let (t, _) = self.layout_of(vert, item, size);
        (size.0 > 0 && size.1 > 0).then_some((item.id, size, t, item.locked))
    }

    /// Opens the crop view on the selected source.
    pub(super) fn open_crop(&mut self, vert: bool) {
        let Some((id, _, t, false)) = self.selected_on(vert) else {
            return;
        };
        if self.source_projector.is_none() {
            // Whatever was watched last is not this source.
            self.source_tex = None;
        }
        self.crop_view = Some(CropView {
            id,
            vert,
            scene: self.edit_scene().name.clone(),
            ratio: None,
            before: t,
        });
    }

    /// Closes the crop view when what it was opened on is gone, locked or no longer selected.
    pub(super) fn check_crop(&mut self) {
        let Some(v) = &self.crop_view else { return };
        let stays = v.scene == self.edit_scene().name
            && self
                .selected_on(v.vert)
                .is_some_and(|(id, _, _, locked)| id == v.id && !locked);
        if !stays {
            self.crop_view = None;
        }
    }

    /// The crop view's own texture: the whole source, without its crop.
    pub(super) fn crop_texture(&self) -> Option<egui::TextureId> {
        let id = self.crop_view.as_ref()?.id;
        if self.source_projector.is_some_and(|p| p != id) {
            return None;
        }
        self.source_tex.as_ref().map(|(_, t)| t.id())
    }

    /// OBS's keys for the selected source: arrows nudge it once the canvas has been clicked, and
    /// Ctrl+F, Ctrl+S, Ctrl+D and Ctrl+R fit, stretch, center and reset it.
    pub(super) fn canvas_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.selected.is_none() || self.drag.is_some() {
            return;
        }
        let vert = self.keys_on_canvas.unwrap_or(self.editing_vertical());
        if let Some(view) = &self.crop_view {
            let (esc, enter) = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::Escape),
                    i.key_pressed(egui::Key::Enter),
                )
            });
            if esc {
                let (id, vert, before) = (view.id, view.vert, view.before);
                self.set_layout(vert, id, (0, 0), |t| *t = before);
            }
            if esc || enter {
                self.crop_view = None;
            }
            return;
        }
        let Some(id) = self.selected else { return };
        let target = self.target_on(vert).filter(|c| !c.locked);
        let by = ctx.input(|i| nudge(&i.events));
        if let Some(c) = target.as_ref().filter(|_| self.keys_on_canvas.is_some()) {
            if by != Vec2::ZERO {
                let map = ferrous_core::GroupMap {
                    x: by.x,
                    y: by.y,
                    scale: 1.0,
                };
                self.map_items(vert, &c.ids, map);
            }
        }
        // Ctrl+Shift+G first: with only Ctrl asked for, egui takes either.
        let ungroup = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        if self.is_group(id) && ctx.input_mut(|i| i.consume_key(ungroup, egui::Key::G)) {
            self.source_action(id, SourceAction::Ungroup, vert);
            return;
        }
        let action = ctx.input_mut(|i| {
            [
                (egui::Key::G, SourceAction::Group),
                (egui::Key::E, SourceAction::EditTransform),
                (egui::Key::F, SourceAction::FitToScreen),
                (egui::Key::S, SourceAction::StretchToScreen),
                (egui::Key::D, SourceAction::CenterOnScreen),
                (egui::Key::R, SourceAction::ResetTransform),
            ]
            .into_iter()
            .find(|(k, _)| i.consume_key(egui::Modifiers::COMMAND, *k))
            .map(|(_, a)| a)
        });
        // Grouping and the window are fine for a locked source; moving it is not.
        let moves = !matches!(
            action,
            Some(SourceAction::Group | SourceAction::EditTransform)
        );
        if let Some(action) = action.filter(|_| !moves || target.is_some()) {
            self.source_action(id, action, vert);
        }
    }

    /// The bar under the selected source, or the crop view's own.
    pub(super) fn canvas_bar(&mut self, ui: &mut egui::Ui, view: View, vert: bool, hovered: bool) {
        let Some(target) = self.target_on(vert) else {
            return;
        };
        let (Some(id), src, t, locked) = (self.selected, target.src, target.t, target.locked)
        else {
            return;
        };
        let anchor = bounds(&view.corners(&t, src));
        let bar = ui.id().with(("canvas_bar", vert));
        if let Some(crop) = self.crop_view.as_ref().filter(|c| c.vert == vert) {
            let ratio = crop.ratio;
            let mut items: Vec<BarItem> = CROP_RATIOS
                .iter()
                .map(|(text, r)| {
                    let tip = if r.is_none() {
                        "Pull any side or corner"
                    } else {
                        "Hold the frame to this shape"
                    };
                    BarItem::new(None, text, tip).lit(*r == ratio)
                })
                .collect();
            items.push(BarItem::new(
                Icon::Undo,
                "Reset",
                "Show the whole picture again",
            ));
            items.push(BarItem::new(Icon::Check, "Done", "Keep this crop (Enter)"));
            let n = CROP_RATIOS.len();
            match action_bar(ui, bar.with("crop"), view, anchor, &items, 1.0) {
                Some(i) if i < n => {
                    let ratio = CROP_RATIOS[i].1;
                    if let Some(c) = &mut self.crop_view {
                        c.ratio = ratio;
                    }
                    if let Some(r) = ratio {
                        self.set_layout(vert, id, src, |t| {
                            *t = grips::crop_to_ratio(t, src, r);
                            if !vert {
                                (t.x, t.y) = (t.x.round(), t.y.round());
                            }
                        });
                    }
                }
                Some(i) if i == n => {
                    if let Some(c) = &mut self.crop_view {
                        c.ratio = None;
                    }
                    self.set_layout(vert, id, src, |t| *t = grips::uncropped(t, src));
                }
                Some(_) => self.crop_view = None,
                None => {}
            }
            return;
        }
        let show = hovered && self.drag.is_none() && self.marquee.is_none();
        let opacity = ui.ctx().animate_bool_with_time(bar, show, 0.12);
        if opacity <= 0.0 {
            return;
        }
        if target.set {
            let grouped = target.ids.len() == 1;
            let (icon, text, tip, action) = if grouped {
                (
                    Icon::Layers,
                    "Ungroup",
                    "Take the group apart; nothing moves (Ctrl+Shift+G)",
                    SourceAction::Ungroup,
                )
            } else {
                (
                    Icon::Group,
                    "Group",
                    "Keep these together as one (Ctrl+G)",
                    SourceAction::Group,
                )
            };
            let mut row = vec![(BarItem::new(icon, text, tip), action)];
            if grouped {
                let fit = BarItem::new(
                    Icon::Fit,
                    "Fit",
                    "Fill the canvas, keeping the shape (Ctrl+F)",
                );
                row.push((fit.enabled(!locked), SourceAction::FitToScreen));
            }
            let center = BarItem::new(Icon::Center, "Center", "Middle of the canvas (Ctrl+D)");
            row.push((center.enabled(!locked), SourceAction::CenterOnScreen));
            let lock = if locked {
                BarItem::new(Icon::Unlock, "Unlock", "Let them be moved again")
            } else {
                BarItem::new(Icon::Lock, "Lock", "Keep them from being moved")
            };
            row.push((lock, SourceAction::ToggleLock));
            let (items, actions): (Vec<_>, Vec<_>) = row.into_iter().unzip();
            if let Some(i) = action_bar(ui, bar.with("set"), view, anchor, &items, opacity) {
                self.source_action(id, actions[i], vert);
            }
            return;
        }
        let actions = [
            SourceAction::CropView,
            SourceAction::FitToScreen,
            SourceAction::CenterOnScreen,
            SourceAction::FlipH,
            SourceAction::ToggleLock,
        ];
        let items = [
            BarItem::new(
                Icon::Crop,
                "Crop",
                "Crop with the whole picture in view. Alt and a drag on any side does it in place.",
            )
            .enabled(!locked),
            BarItem::new(
                Icon::Fit,
                "Fit",
                "Fill the canvas, keeping the shape (Ctrl+F)",
            )
            .enabled(!locked),
            BarItem::new(Icon::Center, "Center", "Middle of the canvas (Ctrl+D)").enabled(!locked),
            BarItem::new(
                Icon::FlipH,
                "Flip",
                "Mirror left to right. Top to bottom is in the right-click menu, under Transform.",
            )
            .enabled(!locked)
            .lit(t.flip_x && !locked),
            if locked {
                BarItem::new(Icon::Unlock, "Unlock", "Let it be moved again")
            } else {
                BarItem::new(Icon::Lock, "Lock", "Keep it from being moved")
            },
        ];
        if let Some(i) = action_bar(ui, bar, view, anchor, &items, opacity) {
            self.source_action(id, actions[i], vert);
        }
    }

    /// The icon and name shown on the source under the pointer.
    pub(super) fn hover_name(&self, id: u64) -> Option<(Icon, &str)> {
        let item = self.edit_scene().items.iter().find(|i| i.id == id)?;
        Some((source_look(&item.source).0, item.name.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(shift: bool, ctrl: bool, keys: &[egui::Key]) -> Vec2 {
        let modifiers = egui::Modifiers {
            shift,
            ctrl,
            command: ctrl,
            ..Default::default()
        };
        let events: Vec<egui::Event> = keys
            .iter()
            .map(|key| egui::Event::Key {
                key: *key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            })
            .collect();
        nudge(&events)
    }

    #[test]
    fn arrows_nudge_by_one_and_shift_by_ten() {
        use egui::Key::*;
        assert_eq!(keys(false, false, &[ArrowRight]), Vec2::new(1.0, 0.0));
        assert_eq!(keys(true, false, &[ArrowUp]), Vec2::new(0.0, -10.0));
        assert_eq!(
            keys(false, false, &[ArrowDown, ArrowDown, ArrowLeft]),
            Vec2::new(-1.0, 2.0)
        );
        assert_eq!(keys(false, true, &[ArrowRight]), Vec2::ZERO);
    }
}
