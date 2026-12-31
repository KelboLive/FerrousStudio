//! Resize, rotate and crop handles for the program and vertical canvases.
//!
//! This is the handle half of the canvas editor: [`canvas_drag`](crate::canvas_drag)
//! owns moving and snapping, this module owns the eight grips and the rotate
//! knob. It reuses that module's [`CanvasKind`], [`Guide`], `GuideKind`,
//! [`Axis`] and [`SnapTarget`] vocabulary, and the same "canvas pixels
//! everywhere, screen pixels only at the edges" rule, so a caller writes one
//! `Transform` either way.
//!
//! Pure geometry — no `egui::Context`, no painting, no scene — so it is
//! unit-testable. `app.rs::canvas_pane` draws the hits, hit-tests the press,
//! feeds pointer movement to a [`HandleDrag`], draws [`HandleDrag::guides`]
//! and [`HandleDrag::label`], and applies [`HandleDrag::commit`] once when the
//! button comes up. `docs/archive/CANVAS-HANDLES.md` has the model and the hook.
//!
//! All positions are canvas pixels (`Transform` space); the caller converts
//! screen pixels with the pane's view scale before calling in.

use eframe::egui::{CursorIcon, Pos2, Rect, Vec2};
use ferrous_core::Transform;

use crate::canvas_drag::{nearest_line, Axis, CanvasKind, Guide, SnapTarget};

/// Drawn size of a corner grip, in **screen** pixels.
pub const HANDLE_SCREEN_PX: f32 = 11.0;
/// Grab radius of a grip, in **screen** pixels. Larger than the drawn square,
/// like the old `handle_size = 10.0` in `canvas_pane`.
pub const HANDLE_HIT_SCREEN_PX: f32 = 10.0;
/// Distance from the top edge to the centre of the rotate knob, screen px.
pub const ROTATE_GAP_SCREEN_PX: f32 = 28.0;
/// Below this drawn size — the box's **shorter side** in screen pixels — the
/// four edge grips are dropped and only the corners remain, so no two grips
/// can overlap. 40 px is `4 * HANDLE_HIT_SCREEN_PX`: at that size an edge grip
/// and the corner next to it are exactly two hit radii apart and can touch but
/// never cover the same point.
pub const MIN_EDGE_SCREEN_PX: f32 = 4.0 * HANDLE_HIT_SCREEN_PX;
/// Smallest scale a resize may produce (`scale_x`/`scale_y`), matching the Qt
/// overlay's `minScale`.
pub const MIN_SCALE: f32 = 0.01;
/// Largest scale a resize may produce, matching the Qt overlay's `maxScale`.
pub const MAX_SCALE: f32 = 16.0;
/// One source pixel must always survive a crop, or the picture would invert.
pub const CROP_MIN_KEEP_PX: u32 = 1;
/// Rotation detent used while Shift is held, degrees.
pub const ROTATE_SNAP_DEG: f32 = 15.0;

/// The eight resize grips plus the rotate knob.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HandleKind {
    N,
    NE,
    E,
    SE,
    S,
    SW,
    W,
    NW,
    Rotate,
}

impl HandleKind {
    /// All handles, in index order.
    pub const ALL: [HandleKind; 9] = [
        HandleKind::N,
        HandleKind::NE,
        HandleKind::E,
        HandleKind::SE,
        HandleKind::S,
        HandleKind::SW,
        HandleKind::W,
        HandleKind::NW,
        HandleKind::Rotate,
    ];

    /// Stable index of this handle.
    pub fn index(self) -> usize {
        match self {
            HandleKind::N => 0,
            HandleKind::NE => 1,
            HandleKind::E => 2,
            HandleKind::SE => 3,
            HandleKind::S => 4,
            HandleKind::SW => 5,
            HandleKind::W => 6,
            HandleKind::NW => 7,
            HandleKind::Rotate => 8,
        }
    }

    /// The handle's place in the box's own frame, each coordinate 0, 0.5 or 1.
    /// The rotate knob is reported as the top-middle; its real position is
    /// [`ROTATE_GAP_SCREEN_PX`] above that in [`handles_for`].
    pub fn fraction(self) -> (f32, f32) {
        match self {
            HandleKind::N => (0.5, 0.0),
            HandleKind::NE => (1.0, 0.0),
            HandleKind::E => (1.0, 0.5),
            HandleKind::SE => (1.0, 1.0),
            HandleKind::S => (0.5, 1.0),
            HandleKind::SW => (0.0, 1.0),
            HandleKind::W => (0.0, 0.5),
            HandleKind::NW => (0.0, 0.0),
            HandleKind::Rotate => (0.5, 0.0),
        }
    }

    /// Whether this is a corner handle (resizes both axes).
    pub fn is_corner(self) -> bool {
        matches!(
            self,
            HandleKind::NE | HandleKind::SE | HandleKind::SW | HandleKind::NW
        )
    }

    /// Whether this is the rotation handle.
    pub fn is_rotate(self) -> bool {
        self == HandleKind::Rotate
    }
}

/// What the same eight grips do: resize the box, or move the crop insets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandleMode {
    Resize,
    Crop,
}

/// One drawn (or hit-testable) grip, in canvas pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandleHit {
    pub kind: HandleKind,
    /// Centre in canvas pixels, already rotated for the item.
    pub center: Pos2,
    /// Grab radius in canvas pixels; 0 when the grip is disabled.
    pub radius: f32,
    /// Half of the drawn square in canvas pixels.
    pub half: f32,
    pub enabled: bool,
}

/// Whether the box is too small for edge grips: its shorter drawn side is
/// below [`MIN_EDGE_SCREEN_PX`]. Corners (and the rotate knob) remain.
pub fn edges_collapsed(rect: Rect, view_scale: f32) -> bool {
    rect.width().min(rect.height()) * view_scale.max(0.01) < MIN_EDGE_SCREEN_PX
}

/// The unrotated box of a transform, in canvas pixels: position is `x`/`y`,
/// size is [`Transform::output_size`]. Pass this to [`handles_for`] with the
/// transform's rotation.
pub fn box_rect(transform: &Transform, src_size: (u32, u32)) -> Rect {
    let (w, h) = transform.output_size(src_size.0, src_size.1);
    Rect::from_min_size(Pos2::new(transform.x, transform.y), Vec2::new(w, h))
}

/// The grips for a box, rotated and for one mode. Crop mode hides the rotate
/// knob (crop gestures are the eight edges/corners only).
pub fn handles_for(rect: Rect, rotation: f32, view_scale: f32, mode: HandleMode) -> [HandleHit; 9] {
    let scale = if view_scale.is_finite() {
        view_scale.max(0.01)
    } else {
        1.0
    };
    let (w, h) = (rect.width(), rect.height());
    if !rect.is_finite() || w <= 0.0 || h <= 0.0 {
        return std::array::from_fn(|i| HandleHit {
            kind: HandleKind::ALL[i],
            center: rect.center(),
            radius: 0.0,
            half: 0.0,
            enabled: false,
        });
    }
    let rotation = if rotation.is_finite() { rotation } else { 0.0 };
    let half = (HANDLE_SCREEN_PX * 0.5) / scale;
    let hit = HANDLE_HIT_SCREEN_PX / scale;
    let gap = ROTATE_GAP_SCREEN_PX / scale;
    // Clamping the radius to half the shorter side keeps the four corner grips
    // interior-disjoint even when the box is tiny; when edges are shown the
    // box is at least MIN_EDGE_SCREEN_PX, where this clamp is a no-op.
    let radius = hit.min(0.5 * w.min(h));
    let collapsed = edges_collapsed(rect, scale);
    let centre = rect.center();
    let (sin, cos) = rotation.to_radians().sin_cos();
    let to_canvas = |lx: f32, ly: f32| {
        let dx = lx - w * 0.5;
        let dy = ly - h * 0.5;
        Pos2::new(
            centre.x + dx * cos - dy * sin,
            centre.y + dx * sin + dy * cos,
        )
    };
    std::array::from_fn(|i| {
        let kind = HandleKind::ALL[i];
        let (fx, fy) = kind.fraction();
        let enabled = match kind {
            HandleKind::Rotate => mode != HandleMode::Crop,
            _ if collapsed => kind.is_corner(),
            _ => true,
        };
        let centre = if kind.is_rotate() {
            to_canvas(w * 0.5, -gap)
        } else {
            to_canvas(fx * w, fy * h)
        };
        let r = if kind.is_rotate() { hit } else { radius };
        HandleHit {
            kind,
            center: centre,
            radius: if enabled && r > 0.0 { r } else { 0.0 },
            half,
            enabled: enabled && r > 0.0,
        }
    })
}

/// Hit-test priority: rotate knob, then corners, then edges. Within a class the
/// nearest grip wins; an exact tie goes to the lower [`HandleKind::index`].
fn hit_class(kind: HandleKind) -> u8 {
    if kind.is_rotate() {
        0
    } else if kind.is_corner() {
        1
    } else {
        2
    }
}

/// The grip under `pointer` (canvas pixels), if any. Points on the shared
/// boundary of two grips belong to neither; there are no interior overlaps to
/// resolve.
pub fn hit_test(hits: &[HandleHit], pointer: Pos2) -> Option<HandleKind> {
    if !pointer.x.is_finite() || !pointer.y.is_finite() {
        return None;
    }
    hits.iter()
        .filter(|h| h.enabled && h.radius > 0.0 && h.center.distance(pointer) < h.radius)
        .map(|h| {
            (
                hit_class(h.kind),
                h.center.distance(pointer),
                h.kind.index(),
                h.kind,
            )
        })
        .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)))
        .map(|best| best.3)
}

/// Move grips whose centre would fall outside `pane` (screen pixels) onto the
/// pane's edge, so a source hanging off the canvas still has reachable
/// corners. `origin` is the canvas rect's top-left in screen pixels and
/// `scale` is screen points per canvas pixel. Radii and drawn halves are
/// unchanged, so the grab area follows the drawn grip; the drag itself still
/// reads the raw pointer, so resizing stays accurate.
pub fn clamp_to_pane(hits: [HandleHit; 9], origin: Pos2, scale: f32, pane: Rect) -> [HandleHit; 9] {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    // Keep the largest grip (the rotate knob) fully inside the pane.
    let inset = 12.0;
    if pane.width() <= 2.0 * inset || pane.height() <= 2.0 * inset {
        return hits;
    }
    let inner = pane.shrink(inset);
    hits.map(|mut h| {
        let screen = origin + h.center.to_vec2() * scale;
        let clamped = Pos2::new(
            screen.x.clamp(inner.left(), inner.right()),
            screen.y.clamp(inner.top(), inner.bottom()),
        );
        h.center = Pos2::new(
            (clamped.x - origin.x) / scale,
            (clamped.y - origin.y) / scale,
        );
        h
    })
}

/// The grip under a pointer for one box and mode in a single call.
#[cfg(test)]
pub fn handle_at(
    rect: Rect,
    rotation: f32,
    view_scale: f32,
    mode: HandleMode,
    pointer: Pos2,
) -> Option<HandleKind> {
    hit_test(&handles_for(rect, rotation, view_scale, mode), pointer)
}

/// Pointer cursor for a grip, rotated with the box in 45° steps (the same
/// cycle as the Qt overlay's `handleCursor`).
pub fn cursor(handle: HandleKind, mode: HandleMode, rotation: f32) -> CursorIcon {
    if handle.is_rotate() {
        return CursorIcon::Alias;
    }
    if mode == HandleMode::Crop {
        return CursorIcon::Crosshair;
    }
    let base = match handle {
        HandleKind::E | HandleKind::W => 0,
        HandleKind::NE | HandleKind::SW => 3,
        HandleKind::N | HandleKind::S => 2,
        HandleKind::NW | HandleKind::SE => 1,
        HandleKind::Rotate => 0,
    };
    let steps = if rotation.is_finite() {
        (rotation / 45.0).round() as i64
    } else {
        0
    };
    const CURSORS: [CursorIcon; 4] = [
        CursorIcon::ResizeHorizontal,
        CursorIcon::ResizeNwSe,
        CursorIcon::ResizeVertical,
        CursorIcon::ResizeNeSw,
    ];
    CURSORS[(base + steps).rem_euclid(4) as usize]
}

/// One resize, rotate or crop gesture (button down to button up).
///
/// The press-time transform is kept; every [`update`](Self::update) computes
/// the whole candidate `Transform` from it (never from the previous frame), so
/// there is no drift. Only [`commit`](Self::commit) — called once at
/// `drag_stopped` — returns a value, and Escape ([`cancel`](Self::cancel))
/// restores the press-time transform.
pub struct HandleDrag {
    handle: HandleKind,
    mode: HandleMode,
    gesture: Gesture,
    start_pointer: Pos2,
    original: Transform,
    current: Transform,
    src_size: (u32, u32),
    canvas: CanvasKind,
    /// Set every frame from Shift: a corner stretches freely while it is held (otherwise it keeps
    /// the shape), and a rotation goes in 15° steps.
    pub shift_held: bool,
    /// The crop frame's width divided by its height, while the crop view holds it to one.
    pub ratio: Option<f32>,
    /// Resize limits; the defaults are the Qt overlay's.
    pub min_scale: f32,
    pub max_scale: f32,
    cancelled: bool,
    committed: bool,
    guides: Vec<Guide>,
    label: Option<String>,
    /// From the grip's own centre to where it was grabbed, so the edge does not jump to the pointer.
    grab: Vec2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gesture {
    Resize,
    Rotate,
    Crop,
}

impl HandleDrag {
    /// `handle` is the grip that was pressed; [`HandleKind::Rotate`] ignores
    /// `mode` (rotation is never a crop). `start_pointer` is in canvas pixels,
    /// like the existing `to_canvas(p)`.
    pub fn new(
        handle: HandleKind,
        mode: HandleMode,
        start_pointer: Pos2,
        original: Transform,
        src_size: (u32, u32),
        canvas: CanvasKind,
    ) -> Self {
        let gesture = if handle.is_rotate() {
            Gesture::Rotate
        } else if mode == HandleMode::Crop {
            Gesture::Crop
        } else {
            Gesture::Resize
        };
        Self {
            handle,
            mode,
            gesture,
            start_pointer,
            original,
            current: original,
            src_size,
            canvas,
            shift_held: false,
            ratio: None,
            min_scale: MIN_SCALE,
            max_scale: MAX_SCALE,
            cancelled: false,
            committed: false,
            guides: Vec::new(),
            label: None,
            grab: if gesture == Gesture::Resize {
                let (fx, fy) = handle.fraction();
                let (x, y) = original.point(src_size.0, src_size.1, fx, fy);
                start_pointer - Pos2::new(x, y)
            } else {
                Vec2::ZERO
            },
        }
    }

    /// The press-time transform: where the outline of the old place is drawn.
    pub fn original(&self) -> Transform {
        self.original
    }

    /// The handle being dragged.
    pub fn handle(&self) -> HandleKind {
        self.handle
    }

    /// What the drag does (resize or crop).
    pub fn mode(&self) -> HandleMode {
        self.mode
    }

    /// The live candidate: exactly what [`commit`](Self::commit) would write.
    pub fn current_transform(&self) -> Transform {
        self.current
    }

    /// The lines a resize has snapped to in the latest update.
    pub fn guides(&self) -> &[Guide] {
        &self.guides
    }

    /// The size while resizing or cropping, degrees while rotating.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// One line on what the gesture is doing and the key that changes it.
    pub fn hint(&self) -> &'static str {
        match self.gesture {
            Gesture::Resize if !self.handle.is_corner() => "Stretching this side",
            Gesture::Resize if self.shift_held => "Stretching freely",
            Gesture::Resize => "Shape kept. Hold Shift to stretch",
            Gesture::Rotate if self.shift_held => "15° steps",
            Gesture::Rotate => "Hold Shift for 15° steps",
            Gesture::Crop => "Cropping",
        }
    }

    /// Whether the gesture keeps the source's shape (the hint carries a closed lock).
    pub fn keeps_shape(&self) -> bool {
        self.gesture == Gesture::Resize && self.handle.is_corner() && !self.shift_held
    }

    /// Feeds a pointer position (canvas units). Call once per frame while the
    /// button is down; it never writes the scene. A resize snaps to `targets` within `threshold`
    /// canvas pixels; pass none to move freely.
    pub fn update(&mut self, pointer: Pos2, targets: &[SnapTarget], threshold: f32) -> Transform {
        if self.cancelled || self.committed {
            return self.current;
        }
        if !pointer.x.is_finite() || !pointer.y.is_finite() {
            return self.current;
        }
        if (pointer - self.start_pointer).length() <= 1e-3 {
            // A click that has not moved yet: leave the item exactly as it was,
            // even if quantising the transform would change its last digit.
            self.current = self.original;
            self.guides.clear();
            self.label = None;
            return self.current;
        }
        self.guides.clear();
        let raw = match self.gesture {
            Gesture::Resize => self.resize(pointer - self.grab, targets, threshold),
            Gesture::Rotate => self.rotate(pointer),
            Gesture::Crop => self.crop(pointer),
        };
        self.current = self.finish(raw);
        self.refresh_feedback();
        self.current
    }

    /// The end-of-gesture transform, once. `None` when the gesture was
    /// cancelled, already committed, or rounds back to the press-time
    /// transform.
    pub fn commit(&mut self) -> Option<Transform> {
        if self.cancelled || self.committed {
            return None;
        }
        self.committed = true;
        if self.current == self.original {
            None
        } else {
            Some(self.current)
        }
    }

    /// Escape: puts the item back where the gesture started and makes
    /// [`commit`](Self::commit) return nothing.
    pub fn cancel(&mut self) {
        self.cancelled = true;
        self.current = self.original;
        self.guides.clear();
        self.label = None;
    }

    fn scale_limits(&self) -> (f32, f32) {
        let min = if self.min_scale.is_finite() && self.min_scale > 0.0 {
            self.min_scale
        } else {
            MIN_SCALE
        };
        let max = if self.max_scale.is_finite() && self.max_scale >= min {
            self.max_scale
        } else {
            MAX_SCALE.max(min)
        };
        (min, max)
    }

    /// Rounds and clamps a candidate so the live preview and the commit are
    /// the same value: whole canvas pixels on the program canvas, four
    /// decimals on the scales, 0.1° on the rotation, integers on the crop.
    fn finish(&self, mut t: Transform) -> Transform {
        let (min, max) = self.scale_limits();
        t.scale_x = if t.scale_x.is_finite() {
            round_to(t.scale_x.clamp(min, max), 10_000.0)
        } else {
            self.original.scale_x
        };
        t.scale_y = if t.scale_y.is_finite() {
            round_to(t.scale_y.clamp(min, max), 10_000.0)
        } else {
            self.original.scale_y
        };
        t.rotation = wrap_degrees(round_to(t.rotation, 10.0));
        if self.canvas == CanvasKind::Program {
            if t.x.is_finite() {
                t.x = t.x.round();
            }
            if t.y.is_finite() {
                t.y = t.y.round();
            }
        }
        t
    }

    fn resize(&mut self, pointer: Pos2, targets: &[SnapTarget], threshold: f32) -> Transform {
        let (src_w, src_h) = self.src_size;
        let (w0, h0) = self.original.output_size(src_w, src_h);
        let base_w = src_w as f32 - (self.original.crop[0] + self.original.crop[2]) as f32;
        let base_h = src_h as f32 - (self.original.crop[1] + self.original.crop[3]) as f32;
        if !(w0 > 0.0 && h0 > 0.0 && base_w > 0.0 && base_h > 0.0) {
            return self.original;
        }

        let (fx, fy) = self.handle.fraction();
        let (ax, ay) = (1.0 - fx, 1.0 - fy);
        let rotation = if self.original.rotation.is_finite() {
            self.original.rotation
        } else {
            0.0
        };
        let (sin, cos) = rotation.to_radians().sin_cos();
        // The box's own axes on the canvas: local x is (cos, sin), local y is
        // (-sin, cos), clockwise in y-down coordinates.
        let (ux, uy) = (cos, sin);
        let (vx, vy) = (-sin, cos);
        // The opposite edge/corner stays exactly where it is on the canvas.
        let anchor = self.original.point(src_w, src_h, ax, ay);
        let dx = pointer.x - anchor.0;
        let dy = pointer.y - anchor.1;

        let (live_x, live_y) = (fx != 0.5, fy != 0.5);
        let mut w = w0;
        let mut h = h0;
        if live_x {
            w = (dx * ux + dy * uy) * (fx - ax);
        }
        if live_y {
            h = (dx * vx + dy * vy) * (fy - ay);
        }

        // As in OBS: a corner keeps the shape until Shift says otherwise, a side stretches. The
        // pointer is projected onto the box's diagonal, so the size never jumps between "follow the
        // width" and "follow the height".
        let keep = live_x && live_y && !self.shift_held;
        if keep {
            let k = (w * w0 + h * h0) / (w0 * w0 + h0 * h0);
            w = w0 * k;
            h = h0 * k;
        }

        // The moving edges catch the canvas and the other sources, like a move does. Only an
        // upright box has edges a line can meet.
        if !self.original.is_rotated() {
            let edge_x = anchor.0 + (fx - ax) * w;
            let edge_y = anchor.1 + (fy - ay) * h;
            let near = |axis, edge, live: bool| {
                live.then(|| nearest_line(edge, targets, axis, threshold))
                    .flatten()
            };
            let (on_x, on_y) = (near(Axis::X, edge_x, live_x), near(Axis::Y, edge_y, live_y));
            let to_w = |t: &SnapTarget| (t.value - anchor.0) * (fx - ax);
            let to_h = |t: &SnapTarget| (t.value - anchor.1) * (fy - ay);
            if keep {
                // One size fits one line; take the closer.
                let x_first = match (on_x, on_y) {
                    (Some(a), Some(b)) => (a.value - edge_x).abs() <= (b.value - edge_y).abs(),
                    (a, _) => a.is_some(),
                };
                if let Some(t) = on_x.filter(|t| x_first && to_w(t) > 0.0) {
                    w = to_w(t);
                    h = w * h0 / w0;
                } else if let Some(t) = on_y.filter(|t| to_h(t) > 0.0) {
                    h = to_h(t);
                    w = h * w0 / h0;
                }
                // Say so for every line the box now meets (both, when the shape matches).
                for (t, edge) in [
                    (on_x, anchor.0 + (fx - ax) * w),
                    (on_y, anchor.1 + (fy - ay) * h),
                ] {
                    if let Some(t) = t.filter(|t| (t.value - edge).abs() < 0.5) {
                        self.guides.push(Guide::from(t));
                    }
                }
            } else {
                if let Some(t) = on_x.filter(|t| to_w(t) > 0.0) {
                    w = to_w(t);
                    self.guides.push(Guide::from(t));
                }
                if let Some(t) = on_y.filter(|t| to_h(t) > 0.0) {
                    h = to_h(t);
                    self.guides.push(Guide::from(t));
                }
            }
        }

        let (min, max) = self.scale_limits();
        let (min_w, max_w) = (base_w * min, base_w * max);
        let (min_h, max_h) = (base_h * min, base_h * max);
        if keep && w.is_finite() {
            // Both sides stop together, or the shape would give way at the limit.
            let k = (w / w0)
                .max(min_w / w0)
                .max(min_h / h0)
                .min((max_w / w0).min(max_h / h0));
            w = w0 * k;
            h = h0 * k;
        }
        w = if w.is_finite() {
            w.clamp(min_w, max_w)
        } else {
            w0
        };
        h = if h.is_finite() {
            h.clamp(min_h, max_h)
        } else {
            h0
        };

        let cx = anchor.0 + ux * (fx - ax) * w * 0.5 + vx * (fy - ay) * h * 0.5;
        let cy = anchor.1 + uy * (fx - ax) * w * 0.5 + vy * (fy - ay) * h * 0.5;
        let mut t = self.original;
        t.x = cx - w * 0.5;
        t.y = cy - h * 0.5;
        t.scale_x = w / base_w;
        t.scale_y = h / base_h;
        t
    }

    fn rotate(&self, pointer: Pos2) -> Transform {
        if !self.original.rotation.is_finite() {
            return self.original;
        }
        let (cx, cy) = self.original.center(self.src_size.0, self.src_size.1);
        let a0 = (self.start_pointer.y - cy).atan2(self.start_pointer.x - cx);
        let a1 = (pointer.y - cy).atan2(pointer.x - cx);
        if !a0.is_finite() || !a1.is_finite() {
            return self.original;
        }
        let mut deg = self.original.rotation + wrap_degrees((a1 - a0).to_degrees());
        if self.shift_held {
            deg = (deg / ROTATE_SNAP_DEG).round() * ROTATE_SNAP_DEG;
        } else {
            deg = round_to(deg, 10.0);
        }
        let mut t = self.original;
        t.rotation = wrap_degrees(deg);
        t
    }

    fn crop(&self, pointer: Pos2) -> Transform {
        if !self.original.rotation.is_finite() {
            return self.original;
        }
        let (src_w, src_h) = self.src_size;
        let base_w = src_w as f32 - (self.original.crop[0] + self.original.crop[2]) as f32;
        let base_h = src_h as f32 - (self.original.crop[1] + self.original.crop[3]) as f32;
        let (sx, sy) = (self.original.scale_x, self.original.scale_y);
        if !(base_w > 0.0 && base_h > 0.0 && sx > 0.0 && sy > 0.0) {
            return self.original;
        }
        // Work in the box's own frame so a rotated item crops along its own
        // edges; `/ scale` turns canvas pixels into source pixels.
        let start =
            self.original
                .to_local(src_w, src_h, self.start_pointer.x, self.start_pointer.y);
        let now = self.original.to_local(src_w, src_h, pointer.x, pointer.y);
        let dloc = (now.0 - start.0, now.1 - start.1);

        // The frame inside the whole picture as it is drawn, in canvas pixels.
        let full = full_size(&self.original, self.src_size);
        let mut frame = visible_frame(&self.original, self.src_size);
        let (fx, fy) = self.handle.fraction();
        let floor = Vec2::new(sx, sy) * CROP_MIN_KEEP_PX as f32;
        if fx == 0.0 {
            frame.min.x = (frame.min.x + dloc.0).clamp(0.0, frame.max.x - floor.x);
        } else if fx == 1.0 {
            frame.max.x = (frame.max.x + dloc.0).clamp(frame.min.x + floor.x, full.x);
        }
        if fy == 0.0 {
            frame.min.y = (frame.min.y + dloc.1).clamp(0.0, frame.max.y - floor.y);
        } else if fy == 1.0 {
            frame.max.y = (frame.max.y + dloc.1).clamp(frame.min.y + floor.y, full.y);
        }
        if let Some(ratio) = self.ratio.filter(|r| r.is_finite() && *r > 0.0) {
            frame = hold_ratio(frame, full, ratio, (fx, fy));
        }
        with_frame(&self.original, self.src_size, frame)
    }

    fn refresh_feedback(&mut self) {
        self.label = None;
        match self.gesture {
            Gesture::Resize | Gesture::Crop => {
                let (w, h) = self.current.output_size(self.src_size.0, self.src_size.1);
                self.label = Some(format!("{w:.0} × {h:.0}"));
            }
            Gesture::Rotate => {
                // -0.0 would read as "-0°".
                let deg = self.current.rotation + 0.0;
                self.label = Some(if deg.fract() == 0.0 {
                    format!("{deg:.0}°")
                } else {
                    format!("{deg:.1}°")
                });
            }
        }
    }
}

/// The whole picture as it would be drawn uncropped, in canvas pixels.
pub fn full_size(t: &Transform, src: (u32, u32)) -> Vec2 {
    Vec2::new(src.0 as f32 * t.scale_x, src.1 as f32 * t.scale_y)
}

/// The crop as it looks: left, top, right, bottom of the box on screen. A flipped picture's left
/// side is cut by its right inset.
fn seen_crop(t: &Transform) -> [u32; 4] {
    let [mut l, mut t0, mut r, mut b] = t.crop;
    if t.flip_x {
        std::mem::swap(&mut l, &mut r);
    }
    if t.flip_y {
        std::mem::swap(&mut t0, &mut b);
    }
    [l, t0, r, b]
}

/// Which sides of the box are cut, as seen: left, top, right, bottom.
pub fn cropped_sides(t: &Transform) -> [bool; 4] {
    seen_crop(t).map(|v| v > 0)
}

/// The kept part inside [`full_size`], in canvas pixels, before rotation.
pub fn visible_frame(t: &Transform, src: (u32, u32)) -> Rect {
    let [l, t0, _, _] = seen_crop(t);
    let (w, h) = t.output_size(src.0, src.1);
    Rect::from_min_size(
        Pos2::new(l as f32 * t.scale_x, t0 as f32 * t.scale_y),
        Vec2::new(w, h),
    )
}

/// Crops to `frame` (inside [`full_size`]) and moves the box so the picture itself stays where it
/// is on the canvas, turned or not.
fn with_frame(t: &Transform, src: (u32, u32), frame: Rect) -> Transform {
    let full = full_size(t, src);
    let old = visible_frame(t, src);
    let crop = clamp_crop(
        frame.min.x / t.scale_x,
        frame.min.y / t.scale_y,
        (full.x - frame.max.x) / t.scale_x,
        (full.y - frame.max.y) / t.scale_y,
        src,
    );
    let mut out = *t;
    out.crop = crop;
    // `seen_crop` is its own inverse.
    out.crop = seen_crop(&out);
    let new = visible_frame(&out, src);
    let d = new.center() - old.center();
    let (c, s) = t.rotation_cs();
    let (cx, cy) = t.center(src.0, src.1);
    out.x = cx + d.x * c - d.y * s - new.width() / 2.0;
    out.y = cy + d.x * s + d.y * c - new.height() / 2.0;
    out
}

/// `frame` brought to `ratio` (width over height). `drag` is the grip being pulled: a corner stays
/// anchored at the opposite one, a side keeps the frame centred across.
fn hold_ratio(frame: Rect, full: Vec2, ratio: f32, drag: (f32, f32)) -> Rect {
    let (fx, fy) = drag;
    let (w, h) = (frame.width(), frame.height());
    let mut nw = if fx == 0.5 {
        h * ratio
    } else if fy == 0.5 {
        w
    } else {
        w.max(h * ratio)
    };
    // The room there is, from the side that stays put.
    let room = |f: f32, lo: f32, hi: f32, all: f32| match f {
        0.0 => hi,
        1.0 => all - lo,
        _ => all,
    };
    nw = nw
        .min(room(fx, frame.min.x, frame.max.x, full.x))
        .min(room(fy, frame.min.y, frame.max.y, full.y) * ratio);
    let nh = nw / ratio;
    let place = |f: f32, lo: f32, hi: f32, size: f32, all: f32| match f {
        0.0 => hi - size,
        1.0 => lo,
        _ => ((lo + hi - size) / 2.0).clamp(0.0, (all - size).max(0.0)),
    };
    Rect::from_min_size(
        Pos2::new(
            place(fx, frame.min.x, frame.max.x, nw, full.x),
            place(fy, frame.min.y, frame.max.y, nh, full.y),
        ),
        Vec2::new(nw, nh),
    )
}

/// The largest frame of `ratio` the picture holds, centred as near the present one as it goes.
pub fn crop_to_ratio(t: &Transform, src: (u32, u32), ratio: f32) -> Transform {
    let full = full_size(t, src);
    if !(ratio.is_finite() && ratio > 0.0 && full.x > 0.0 && full.y > 0.0) {
        return *t;
    }
    let w = full.x.min(full.y * ratio);
    let size = Vec2::new(w, w / ratio);
    let at = visible_frame(t, src).center();
    let half = size / 2.0;
    let centre = Pos2::new(
        at.x.clamp(half.x, (full.x - half.x).max(half.x)),
        at.y.clamp(half.y, (full.y - half.y).max(half.y)),
    );
    with_frame(t, src, Rect::from_center_size(centre, size))
}

/// `t` with one inset (left, top, right, bottom of the source) set, the picture staying in place.
pub fn with_crop_side(t: &Transform, src: (u32, u32), side: usize, px: u32) -> Transform {
    let mut cut = *t;
    cut.crop[side] = px;
    // `cut` has the right frame but not the place: the box shrinks towards its own corner.
    with_frame(t, src, visible_frame(&cut, src))
}

/// The whole picture again, in place.
pub fn uncropped(t: &Transform, src: (u32, u32)) -> Transform {
    let full = full_size(t, src);
    if !(full.x > 0.0 && full.y > 0.0) {
        return *t;
    }
    with_frame(t, src, Rect::from_min_size(Pos2::ZERO, full))
}

/// The crop view's middle drag: the frame stays on the canvas and the picture slides under it by
/// the pointer's movement (canvas pixels) since the press, as far as its edges allow.
pub fn slide_picture(t: &Transform, delta: Vec2) -> Transform {
    if !(t.scale_x > 0.0 && t.scale_y > 0.0 && delta.is_finite()) {
        return *t;
    }
    let (c, s) = t.rotation_cs();
    let local = Vec2::new(delta.x * c + delta.y * s, -delta.x * s + delta.y * c);
    let [l, t0, r, b] = seen_crop(t).map(|v| v as i64);
    let by = |v: f32, scale: f32, lo: i64, hi: i64| ((v / scale).round() as i64).clamp(-hi, lo);
    let dx = by(local.x, t.scale_x, l, r);
    let dy = by(local.y, t.scale_y, t0, b);
    let mut out = *t;
    out.crop = [l - dx, t0 - dy, r + dx, b + dy].map(|v| v as u32);
    out.crop = seen_crop(&out);
    out
}

/// Rounds `v` to `1/k` units (k = 10 for 0.1°, 10_000 for four decimals).
fn round_to(v: f32, k: f32) -> f32 {
    if v.is_finite() {
        (v * k).round() / k
    } else {
        v
    }
}

/// Wraps degrees into `[-180, 180)`: 360 → 0, 180 → -180, -180 → -180. The
/// 0/±180 seam therefore always reads the same way round.
pub fn wrap_degrees(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0;
    }
    let d = ((deg % 360.0) + 540.0) % 360.0 - 180.0;
    if d == 0.0 {
        0.0
    } else {
        d
    }
}

/// Moves crop insets in source pixels, rounded and clamped so neither axis can
/// invert and at least [`CROP_MIN_KEEP_PX`] source pixel survives.
fn clamp_crop(left: f32, top: f32, right: f32, bottom: f32, src: (u32, u32)) -> [u32; 4] {
    let sw = src.0.max(1).saturating_sub(CROP_MIN_KEEP_PX) as i64;
    let sh = src.1.max(1).saturating_sub(CROP_MIN_KEEP_PX) as i64;
    let px = |v: f32, max: i64| -> i64 {
        if v.is_finite() {
            v.round().clamp(0.0, max as f32) as i64
        } else {
            0
        }
    };
    let mut l = px(left, sw);
    let mut r = px(right, sw);
    let mut t = px(top, sh);
    let mut b = px(bottom, sh);
    l = l.min(sw - r);
    r = r.min(sw - l);
    l = l.min(sw - r);
    t = t.min(sh - b);
    b = b.min(sh - t);
    t = t.min(sh - b);
    [l as u32, t as u32, r as u32, b as u32]
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    const SRC: (u32, u32) = (400, 200);

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    fn base() -> Transform {
        Transform {
            x: 500.0,
            y: 300.0,
            ..Transform::default()
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// Anchors are checked with the 4-decimal scale quantisation in mind: a
    /// 400 px side can move the opposite edge by up to 0.01 px.
    fn anchor_close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.05
    }

    fn run(
        handle: HandleKind,
        mode: HandleMode,
        from: Pos2,
        to: Pos2,
        original: Transform,
        canvas: CanvasKind,
        shift: bool,
    ) -> Transform {
        let mut d = HandleDrag::new(handle, mode, from, original, SRC, canvas);
        d.shift_held = shift;
        d.update(to, &[], 0.0);
        d.commit().expect("a moved gesture commits")
    }

    fn anchor_of(t: Transform, handle: HandleKind, src: (u32, u32)) -> (f32, f32) {
        let (fx, fy) = handle.fraction();
        t.point(src.0, src.1, 1.0 - fx, 1.0 - fy)
    }

    #[test]
    fn clamp_to_pane_keeps_off_canvas_grips_reachable() {
        // A source hanging 40 canvas px above the canvas top: its top grips
        // would draw above the pane. Scale 0.5, canvas rect at (100, 100).
        let hits = handles_for(
            rect(-40.0, -40.0, 200.0, 200.0),
            0.0,
            0.5,
            HandleMode::Resize,
        );
        let pane = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0));
        let clamped = clamp_to_pane(hits, pos2(100.0, 100.0), 0.5, pane);
        let top = clamped.iter().find(|h| h.kind == HandleKind::NW).unwrap();
        // Screen y would be 100 - 20 = 80, inside the pane already; use a
        // source hanging further off so the grip lands above the pane.
        assert!(close(top.center.y, -40.0));
        let hits = handles_for(
            rect(-40.0, -260.0, 200.0, 200.0),
            0.0,
            0.5,
            HandleMode::Resize,
        );
        let clamped = clamp_to_pane(hits, pos2(100.0, 100.0), 0.5, pane);
        let nw = clamped.iter().find(|h| h.kind == HandleKind::NW).unwrap();
        // Screen y = 100 - 130 = -30, clamped to the pane's top inset (12).
        assert!(close(nw.center.y, (12.0 - 100.0) / 0.5));
        // The bottom-right grip is inside the pane and untouched.
        let se = clamped.iter().find(|h| h.kind == HandleKind::SE).unwrap();
        assert!(close(se.center.x, 160.0) && close(se.center.y, -60.0));
        // Radii survive clamping.
        assert!(nw.radius > 0.0);
        // A pane too small for the inset is left alone.
        let tiny = Rect::from_min_size(pos2(0.0, 0.0), vec2(20.0, 20.0));
        assert_eq!(clamp_to_pane(hits, pos2(100.0, 100.0), 0.5, tiny), hits);
    }

    #[test]
    fn each_handle_resizes_against_the_opposite_edge_or_corner() {
        let original = base();
        for handle in HandleKind::ALL {
            if handle.is_rotate() {
                continue;
            }
            let (fx, fy) = handle.fraction();
            let start = original.point(SRC.0, SRC.1, fx, fy);
            let start = pos2(start.0, start.1);
            let (dx, dy) = (fx - 0.5, fy - 0.5);
            let len = (dx * dx + dy * dy).sqrt();
            let to = pos2(start.x + dx / len * 10.0, start.y + dy / len * 10.0);
            let resized = run(
                handle,
                HandleMode::Resize,
                start,
                to,
                original,
                CanvasKind::Vertical,
                false,
            );
            let (ax0, ay0) = anchor_of(original, handle, SRC);
            let (ax1, ay1) = anchor_of(resized, handle, SRC);
            assert!(
                anchor_close(ax0, ax1) && anchor_close(ay0, ay1),
                "{handle:?} moved its anchor from ({ax0}, {ay0}) to ({ax1}, {ay1})"
            );
            let (w0, h0) = original.output_size(SRC.0, SRC.1);
            let (w1, h1) = resized.output_size(SRC.0, SRC.1);
            assert!(
                w1 > w0 || h1 > h0,
                "{handle:?} did not grow: {w1}x{h1} from {w0}x{h0}"
            );
        }
    }

    #[test]
    fn a_side_stretches_its_own_axis_and_anchors_the_opposite_side() {
        for shift in [false, true] {
            let east = run(
                HandleKind::E,
                HandleMode::Resize,
                pos2(900.0, 400.0),
                pos2(910.0, 400.0),
                base(),
                CanvasKind::Vertical,
                shift,
            );
            assert!(close(east.x, 500.0) && close(east.y, 300.0));
            assert!(close(east.scale_x, 1.025) && close(east.scale_y, 1.0));
        }
        let north = run(
            HandleKind::N,
            HandleMode::Resize,
            pos2(700.0, 300.0),
            pos2(700.0, 290.0),
            base(),
            CanvasKind::Vertical,
            false,
        );
        assert!(close(north.scale_y, 1.05) && close(north.scale_x, 1.0));
        assert!(close(north.y, 290.0), "the bottom edge stays at 500");
    }

    #[test]
    fn resize_clamps_to_the_minimum_scale_without_inverting() {
        let original = base();
        let mut d = HandleDrag::new(
            HandleKind::E,
            HandleMode::Resize,
            pos2(900.0, 400.0),
            original,
            SRC,
            CanvasKind::Vertical,
        );
        d.min_scale = 0.1;
        d.update(pos2(-1000.0, 400.0), &[], 0.0);
        let t = d.commit().unwrap();
        assert!(close(t.scale_x, 0.1));
        assert!(close(t.x, 500.0), "the west edge stays the anchor");
        let (w, _) = t.output_size(SRC.0, SRC.1);
        assert!(w >= 40.0 - 1e-3);
    }

    #[test]
    fn a_corner_keeps_the_aspect_and_shift_releases_it() {
        let (w0, h0) = base().output_size(SRC.0, SRC.1);
        let aspect = w0 / h0;

        // No Shift: a corner keeps the source's shape. A display capture dragged by its corner
        // must not turn into a different aspect by accident.
        let corner = run(
            HandleKind::SE,
            HandleMode::Resize,
            pos2(900.0, 500.0),
            pos2(1000.0, 510.0),
            base(),
            CanvasKind::Vertical,
            false,
        );
        let (w, h) = corner.output_size(SRC.0, SRC.1);
        assert!(close(w / h, aspect), "corner aspect {} != {aspect}", w / h);
        assert!(close(corner.x, 500.0) && close(corner.y, 300.0));

        // Shift releases it: the same drag stretches.
        let free = run(
            HandleKind::SE,
            HandleMode::Resize,
            pos2(900.0, 500.0),
            pos2(1000.0, 510.0),
            base(),
            CanvasKind::Vertical,
            true,
        );
        let (w, h) = free.output_size(SRC.0, SRC.1);
        assert!(
            (w / h - aspect).abs() > 0.01,
            "shift should free the corner, got {} vs {aspect}",
            w / h
        );
    }

    #[test]
    fn rotation_snaps_to_fifteen_degrees_with_shift() {
        let original = base();
        let (cx, cy) = original.center(SRC.0, SRC.1);
        let r = 200.0;
        let at = |deg: f32| {
            pos2(
                cx + r * deg.to_radians().cos(),
                cy + r * deg.to_radians().sin(),
            )
        };
        let mut d = HandleDrag::new(
            HandleKind::Rotate,
            HandleMode::Resize,
            at(0.0),
            original,
            SRC,
            CanvasKind::Vertical,
        );
        d.shift_held = true;
        d.update(at(44.0), &[], 0.0);
        assert!(close(d.current_transform().rotation, 45.0));
        assert_eq!(d.label(), Some("45°"));
        assert!(d.commit().is_some());

        // Without Shift the same drag is 44.0°.
        let plain = run(
            HandleKind::Rotate,
            HandleMode::Resize,
            at(0.0),
            at(44.0),
            original,
            CanvasKind::Vertical,
            false,
        );
        assert!(close(plain.rotation, 44.0));
    }

    #[test]
    fn rotation_wraps_at_zero_and_plus_minus_180() {
        assert_eq!(wrap_degrees(360.0), 0.0);
        assert_eq!(wrap_degrees(-360.0), 0.0);
        assert_eq!(wrap_degrees(180.0), -180.0);
        assert_eq!(wrap_degrees(-180.0), -180.0);
        assert!(close(wrap_degrees(359.9), -0.1));
        assert!(close(wrap_degrees(179.9), 179.9));

        let original = base();
        let (cx, cy) = original.center(SRC.0, SRC.1);
        let r = 200.0;
        let at = |deg: f32| {
            pos2(
                cx + r * deg.to_radians().cos(),
                cy + r * deg.to_radians().sin(),
            )
        };
        let rotated = run(
            HandleKind::Rotate,
            HandleMode::Resize,
            at(0.0),
            at(181.0),
            original,
            CanvasKind::Vertical,
            false,
        );
        assert!(close(rotated.rotation, -179.0), "{}", rotated.rotation);
    }

    #[test]
    fn crop_moves_insets_in_source_pixels_and_keeps_the_picture_still() {
        let crop = run(
            HandleKind::W,
            HandleMode::Crop,
            pos2(500.0, 400.0),
            pos2(600.0, 400.0),
            base(),
            CanvasKind::Program,
            false,
        );
        assert_eq!(crop.crop, [100, 0, 0, 0]);
        assert!(close(crop.x, 600.0), "the kept picture starts where it did");
        assert!(close(crop.y, 300.0));

        // A corner crops two edges: north down 50, east in 100.
        let corner = run(
            HandleKind::NE,
            HandleMode::Crop,
            pos2(900.0, 300.0),
            pos2(800.0, 350.0),
            base(),
            CanvasKind::Program,
            false,
        );
        assert_eq!(corner.crop, [0, 50, 100, 0]);
        assert!(close(corner.x, 500.0) && close(corner.y, 350.0));
    }

    #[test]
    fn crop_delta_is_divided_by_the_scale() {
        let original = Transform {
            scale_x: 2.0,
            scale_y: 2.0,
            ..base()
        };
        // The box is 800x400; dragging the west edge right by 100 canvas px
        // crops 50 source pixels.
        let crop = run(
            HandleKind::W,
            HandleMode::Crop,
            pos2(500.0, 400.0),
            pos2(600.0, 400.0),
            original,
            CanvasKind::Program,
            false,
        );
        assert_eq!(crop.crop, [50, 0, 0, 0]);
        assert!(close(crop.x, 600.0));
    }

    #[test]
    fn crop_cannot_invert_or_exceed_the_source() {
        let far = run(
            HandleKind::W,
            HandleMode::Crop,
            pos2(500.0, 400.0),
            pos2(5000.0, 400.0),
            base(),
            CanvasKind::Program,
            false,
        );
        assert_eq!(far.crop[0], SRC.0 - CROP_MIN_KEEP_PX);
        assert_eq!(far.crop[2], 0);

        // Dragging the west edge left of zero leaves the crop unchanged, so
        // there is nothing to commit.
        let mut back = HandleDrag::new(
            HandleKind::W,
            HandleMode::Crop,
            pos2(500.0, 400.0),
            base(),
            SRC,
            CanvasKind::Program,
        );
        back.update(pos2(-5000.0, 400.0), &[], 0.0);
        assert_eq!(back.current_transform().crop[0], 0);
        assert!(back.commit().is_none());

        // Left + right can never exceed the source minus one kept pixel.
        let both = run(
            HandleKind::SW,
            HandleMode::Crop,
            pos2(500.0, 500.0),
            pos2(5000.0, 5000.0),
            base(),
            CanvasKind::Program,
            false,
        );
        let [l, _, r, _] = both.crop;
        assert!(l + r <= SRC.0 - CROP_MIN_KEEP_PX);
        assert!(both.crop[1] + both.crop[3] <= SRC.1 - CROP_MIN_KEEP_PX);
    }

    #[test]
    fn grips_are_where_the_box_is_and_hit_in_priority_order() {
        let hits = handles_for(rect(0.0, 0.0, 400.0, 200.0), 0.0, 1.0, HandleMode::Resize);
        assert_eq!(hits[HandleKind::E.index()].center, pos2(400.0, 100.0));
        assert_eq!(hits[HandleKind::N.index()].center, pos2(200.0, 0.0));
        assert_eq!(
            hits[HandleKind::Rotate.index()].center,
            pos2(200.0, -ROTATE_GAP_SCREEN_PX)
        );
        assert_eq!(hit_test(&hits, pos2(400.0, 100.0)), Some(HandleKind::E));
        assert_eq!(
            hit_test(&hits, pos2(200.0, -ROTATE_GAP_SCREEN_PX)),
            Some(HandleKind::Rotate)
        );
        // Nothing near any grip.
        assert_eq!(hit_test(&hits, pos2(200.0, 100.0)), None);

        // Overlap by hand: the rotate knob wins, then a corner over an edge.
        let mut hits = hits;
        let knob = hits[HandleKind::Rotate.index()].center;
        let ne = HandleKind::NE.index();
        hits[ne].center = knob;
        hits[ne].radius = 10.0;
        hits[ne].enabled = true;
        assert_eq!(hit_test(&hits, knob), Some(HandleKind::Rotate));

        let mut hits = handles_for(rect(0.0, 0.0, 400.0, 200.0), 0.0, 1.0, HandleMode::Resize);
        let corner = hits[HandleKind::NE.index()].center;
        let n = HandleKind::N.index();
        hits[n].center = corner;
        hits[n].radius = 10.0;
        hits[n].enabled = true;
        assert_eq!(hit_test(&hits, corner), Some(HandleKind::NE));
    }

    #[test]
    fn small_boxes_drop_the_edges_and_never_overlap() {
        let small = handles_for(rect(0.0, 0.0, 20.0, 20.0), 0.0, 1.0, HandleMode::Resize);
        for kind in [HandleKind::N, HandleKind::E, HandleKind::S, HandleKind::W] {
            assert!(!small[kind.index()].enabled, "{kind:?} should be hidden");
        }
        for kind in [
            HandleKind::NE,
            HandleKind::SE,
            HandleKind::SW,
            HandleKind::NW,
            HandleKind::Rotate,
        ] {
            assert!(small[kind.index()].enabled, "{kind:?} should stay");
        }
        for a in &small {
            for b in &small {
                if a.enabled && b.enabled && a.kind != b.kind {
                    assert!(
                        a.center.distance(b.center) >= a.radius + b.radius - 1e-4,
                        "{:?} and {:?} overlap",
                        a.kind,
                        b.kind
                    );
                }
            }
        }
        assert!(edges_collapsed(rect(0.0, 0.0, 39.9, 200.0), 1.0));
        assert!(!edges_collapsed(rect(0.0, 0.0, 40.0, 200.0), 1.0));

        // Crop mode has no rotate knob.
        let crop = handles_for(rect(0.0, 0.0, 400.0, 200.0), 0.0, 1.0, HandleMode::Crop);
        assert!(!crop[HandleKind::Rotate.index()].enabled);
    }

    #[test]
    fn one_commit_per_gesture_and_escape_restores() {
        let mut d = HandleDrag::new(
            HandleKind::E,
            HandleMode::Resize,
            pos2(900.0, 400.0),
            base(),
            SRC,
            CanvasKind::Program,
        );
        d.update(pos2(910.0, 400.0), &[], 0.0);
        assert!(d.commit().is_some());
        assert!(d.commit().is_none());

        let mut d = HandleDrag::new(
            HandleKind::E,
            HandleMode::Resize,
            pos2(900.0, 400.0),
            base(),
            SRC,
            CanvasKind::Program,
        );
        d.update(pos2(960.0, 400.0), &[], 0.0);
        d.cancel();
        assert_eq!(d.current_transform(), base());
        assert!(d.commit().is_none());
    }

    #[test]
    fn program_rounds_positions_vertical_keeps_fractions() {
        let program = run(
            HandleKind::W,
            HandleMode::Resize,
            pos2(500.0, 400.0),
            pos2(489.6, 400.0),
            base(),
            CanvasKind::Program,
            false,
        );
        assert_eq!(program.x.fract(), 0.0);
        assert!(close(program.x, 490.0));

        let vertical = run(
            HandleKind::W,
            HandleMode::Resize,
            pos2(500.0, 400.0),
            pos2(489.6, 400.0),
            base(),
            CanvasKind::Vertical,
            false,
        );
        assert!(close(vertical.x, 489.6));
    }

    #[test]
    fn a_crop_reads_out_the_size_that_is_left() {
        let mut d = HandleDrag::new(
            HandleKind::W,
            HandleMode::Crop,
            pos2(500.0, 400.0),
            base(),
            SRC,
            CanvasKind::Program,
        );
        d.update(pos2(600.0, 400.0), &[], 0.0);
        assert_eq!(d.label(), Some("300 × 200"));
        assert_eq!(
            cropped_sides(&d.current_transform()),
            [true, false, false, false]
        );
    }

    /// Where a source pixel lands on the canvas.
    fn lands(t: &Transform, px: f32, py: f32) -> (f32, f32) {
        let [l, top, r, b] = t.crop.map(|v| v as f32);
        let (w, h) = (SRC.0 as f32 - l - r, SRC.1 as f32 - top - b);
        let (mut fx, mut fy) = ((px - l) / w, (py - top) / h);
        if t.flip_x {
            fx = 1.0 - fx;
        }
        if t.flip_y {
            fy = 1.0 - fy;
        }
        t.point(SRC.0, SRC.1, fx, fy)
    }

    #[test]
    fn a_crop_never_moves_the_picture_turned_or_flipped() {
        for rotation in [0.0, 30.0, 200.0] {
            for (flip_x, flip_y) in [(false, false), (true, false), (true, true)] {
                let original = Transform {
                    rotation,
                    flip_x,
                    flip_y,
                    scale_x: 2.0,
                    scale_y: 1.5,
                    crop: [10, 20, 30, 40],
                    ..base()
                };
                let before = lands(&original, 200.0, 100.0);
                let check = |t: Transform, what: &str| {
                    let after = lands(&t, 200.0, 100.0);
                    assert!(
                        (before.0 - after.0).abs() < 0.02 && (before.1 - after.1).abs() < 0.02,
                        "{what} at {rotation}° moved {before:?} to {after:?}"
                    );
                };
                for handle in HandleKind::ALL.into_iter().filter(|h| !h.is_rotate()) {
                    let (fx, fy) = handle.fraction();
                    let at = original.point(SRC.0, SRC.1, fx, fy);
                    let c = original.center(SRC.0, SRC.1);
                    let to = pos2(at.0 + (c.0 - at.0) * 0.3, at.1 + (c.1 - at.1) * 0.3);
                    let t = run(
                        handle,
                        HandleMode::Crop,
                        pos2(at.0, at.1),
                        to,
                        original,
                        CanvasKind::Vertical,
                        false,
                    );
                    assert_ne!(t.crop, original.crop, "{handle:?} did nothing");
                    check(t, &format!("{handle:?}"));
                }
                check(uncropped(&original, SRC), "reset");
                check(crop_to_ratio(&original, SRC, 1.0), "square");
            }
        }
    }

    #[test]
    fn the_seen_side_is_the_one_that_is_cut_on_a_flipped_source() {
        let original = Transform {
            flip_x: true,
            ..base()
        };
        let t = run(
            HandleKind::W,
            HandleMode::Crop,
            pos2(500.0, 400.0),
            pos2(540.0, 400.0),
            original,
            CanvasKind::Program,
            false,
        );
        assert_eq!(t.crop, [0, 0, 40, 0]);
        assert_eq!(cropped_sides(&t), [true, false, false, false]);
        assert!(close(t.x, 540.0));
    }

    #[test]
    fn a_ratio_is_held_from_every_grip() {
        for handle in HandleKind::ALL.into_iter().filter(|h| !h.is_rotate()) {
            for ratio in [16.0 / 9.0, 1.0, 9.0 / 16.0] {
                let start_t = crop_to_ratio(&base(), SRC, ratio);
                let (fx, fy) = handle.fraction();
                let at = start_t.point(SRC.0, SRC.1, fx, fy);
                let c = start_t.center(SRC.0, SRC.1);
                for k in [0.25, -3.0] {
                    let mut d = HandleDrag::new(
                        handle,
                        HandleMode::Crop,
                        pos2(at.0, at.1),
                        start_t,
                        SRC,
                        CanvasKind::Vertical,
                    );
                    d.ratio = Some(ratio);
                    d.update(
                        pos2(at.0 + (c.0 - at.0) * k, at.1 + (c.1 - at.1) * k),
                        &[],
                        0.0,
                    );
                    let (w, h) = d.current_transform().output_size(SRC.0, SRC.1);
                    // Whole source pixels: a pixel either way.
                    assert!((w - h * ratio).abs() <= 2.0, "{handle:?} {ratio}: {w}x{h}");
                }
            }
        }
    }

    #[test]
    fn sliding_keeps_the_frame_and_stops_at_the_pictures_edge() {
        let t = Transform {
            crop: [50, 20, 30, 10],
            ..base()
        };
        let s = slide_picture(&t, vec2(20.0, -5.0));
        assert_eq!(s.crop, [30, 25, 50, 5]);
        assert_eq!((s.x, s.y), (t.x, t.y));
        assert_eq!(slide_picture(&t, vec2(900.0, 900.0)).crop, [0, 0, 80, 30]);
        let f = Transform { flip_x: true, ..t };
        assert_eq!(slide_picture(&f, vec2(20.0, 0.0)).crop, [70, 20, 10, 10]);
    }

    #[test]
    fn a_resize_catches_a_line_and_says_which() {
        let line = SnapTarget::new(
            Axis::X,
            1000.0,
            crate::canvas_drag::GuideKind::Item,
            "Cam left",
        );
        let drag = |handle, from, to, reach: f32| {
            let mut d = HandleDrag::new(
                handle,
                HandleMode::Resize,
                from,
                base(),
                SRC,
                CanvasKind::Program,
            );
            d.update(to, std::slice::from_ref(&line), reach);
            (d.current_transform(), d.guides().len())
        };
        // A side stretches onto it.
        let (t, lines) = drag(HandleKind::E, pos2(900.0, 400.0), pos2(995.0, 400.0), 8.0);
        assert!(close(t.x + t.output_size(SRC.0, SRC.1).0, 1000.0));
        assert!(close(t.scale_y, 1.0));
        assert_eq!(lines, 1);
        // A corner reaches it with its shape kept.
        let (t, lines) = drag(HandleKind::SE, pos2(900.0, 500.0), pos2(996.0, 548.0), 8.0);
        assert!(close(t.scale_x, 1.25) && close(t.scale_y, 1.25), "{t:?}");
        assert_eq!(lines, 1);
        // Out of reach, or with snapping off, it does not.
        let (_, lines) = drag(HandleKind::E, pos2(900.0, 400.0), pos2(980.0, 400.0), 8.0);
        assert_eq!(lines, 0);
    }

    #[test]
    fn a_grip_grabbed_off_centre_does_not_jump() {
        let t = run(
            HandleKind::E,
            HandleMode::Resize,
            pos2(906.0, 400.0),
            pos2(916.0, 400.0),
            base(),
            CanvasKind::Program,
            false,
        );
        assert!(close(t.output_size(SRC.0, SRC.1).0, 410.0));
    }

    #[test]
    fn cursors_follow_the_handle_and_the_rotation() {
        assert_eq!(
            cursor(HandleKind::E, HandleMode::Resize, 0.0),
            CursorIcon::ResizeHorizontal
        );
        assert_eq!(
            cursor(HandleKind::E, HandleMode::Resize, 90.0),
            CursorIcon::ResizeVertical
        );
        assert_eq!(
            cursor(HandleKind::NE, HandleMode::Resize, 0.0),
            CursorIcon::ResizeNeSw
        );
        assert_eq!(
            cursor(HandleKind::NE, HandleMode::Resize, 90.0),
            CursorIcon::ResizeNwSe
        );
        assert_eq!(
            cursor(HandleKind::W, HandleMode::Crop, 0.0),
            CursorIcon::Crosshair
        );
        assert_eq!(
            cursor(HandleKind::Rotate, HandleMode::Resize, 0.0),
            CursorIcon::Alias
        );
    }

    #[test]
    fn a_rotated_resize_keeps_the_anchor_in_canvas_space() {
        let original = Transform {
            rotation: 30.0,
            ..base()
        };
        let start = original.point(SRC.0, SRC.1, 1.0, 1.0); // SE grip
        let start = pos2(start.0, start.1);
        let mut d = HandleDrag::new(
            HandleKind::SE,
            HandleMode::Resize,
            start,
            original,
            SRC,
            CanvasKind::Vertical,
        );
        // Pull 10 px along the box's own diagonal, away from its centre.
        let (sin, cos) = 30.0f32.to_radians().sin_cos();
        let dir = (cos - sin, sin + cos);
        let len = (dir.0 * dir.0 + dir.1 * dir.1).sqrt();
        d.update(
            pos2(start.x + dir.0 / len * 10.0, start.y + dir.1 / len * 10.0),
            &[],
            0.0,
        );
        let t = d.commit().unwrap();
        let (ax0, ay0) = anchor_of(original, HandleKind::SE, SRC);
        let (ax1, ay1) = anchor_of(t, HandleKind::SE, SRC);
        assert!(anchor_close(ax0, ax1) && anchor_close(ay0, ay1));
    }

    #[test]
    fn hit_radius_uses_the_view_scale() {
        let hits = handles_for(rect(0.0, 0.0, 400.0, 200.0), 0.0, 0.5, HandleMode::Resize);
        assert!(close(
            hits[HandleKind::E.index()].radius,
            HANDLE_HIT_SCREEN_PX / 0.5
        ));
        assert!(close(
            hits[HandleKind::E.index()].half,
            HANDLE_SCREEN_PX * 0.5 / 0.5
        ));
    }
}
