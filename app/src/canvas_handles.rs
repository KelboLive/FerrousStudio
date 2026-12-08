//! Resize, rotate and crop handles for the program and vertical canvases.
//!
//! This is the handle half of the canvas editor: [`canvas_drag`](crate::canvas_drag)
//! owns moving and snapping, this module owns the eight grips and the rotate
//! knob. It reuses that module's [`CanvasKind`], [`Guide`], [`GuideKind`],
//! [`Axis`] and [`SnapTarget`] vocabulary, and the same "canvas pixels
//! everywhere, screen pixels only at the edges" rule, so a caller writes one
//! `Transform` either way.
//!
//! Pure geometry — no `egui::Context`, no painting, no scene — so it is
//! unit-testable. `app.rs::canvas_pane` draws the hits, hit-tests the press,
//! feeds pointer movement to a [`HandleDrag`], draws [`HandleDrag::guides`]
//! and [`HandleDrag::label`], and applies [`HandleDrag::commit`] once when the
//! button comes up. `docs/CANVAS-HANDLES.md` has the model and the hook.
//!
//! All positions are canvas pixels (`Transform` space); the caller converts
//! screen pixels with the pane's view scale before calling in.

use eframe::egui::{CursorIcon, Pos2, Rect, Vec2};
use ferrous_core::Transform;

use crate::canvas_drag::{Axis, CanvasKind, Guide, GuideKind, SnapTarget};

/// Drawn size of a grip, in **screen** pixels.
pub const HANDLE_SCREEN_PX: f32 = 8.0;
/// Grab radius of a grip, in **screen** pixels. Larger than the drawn square,
/// like the old `handle_size = 10.0` in `canvas_pane`.
pub const HANDLE_HIT_SCREEN_PX: f32 = 10.0;
/// Distance from the top edge to the centre of the rotate knob, screen px.
pub const ROTATE_GAP_SCREEN_PX: f32 = 22.0;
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

    pub fn is_corner(self) -> bool {
        matches!(
            self,
            HandleKind::NE | HandleKind::SE | HandleKind::SW | HandleKind::NW
        )
    }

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

/// The grips for an unrotated box. Equivalent to `handles_for(rect, 0.0,
/// view_scale, HandleMode::Resize)`; kept as the simple case.
pub fn handles(rect: Rect, view_scale: f32) -> [HandleHit; 9] {
    handles_for(rect, 0.0, view_scale, HandleMode::Resize)
}

/// The grips for a box rotated by `rotation` degrees clockwise about its
/// centre (the same convention as [`Transform::rotation`]).
pub fn handles_rotated(rect: Rect, rotation: f32, view_scale: f32) -> [HandleHit; 9] {
    handles_for(rect, rotation, view_scale, HandleMode::Resize)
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

/// The grip under a pointer for one box and mode in a single call.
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
    /// Set every frame from Shift: while resizing it releases the shape lock (every resize keeps
    /// the source's aspect by default, OBS's "scale to inner bounds"), and while rotating it snaps
    /// to 15° detents.
    pub shift_held: bool,
    /// Resize limits; the defaults are the Qt overlay's.
    pub min_scale: f32,
    pub max_scale: f32,
    cancelled: bool,
    committed: bool,
    guides: Vec<Guide>,
    label: Option<String>,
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
            min_scale: MIN_SCALE,
            max_scale: MAX_SCALE,
            cancelled: false,
            committed: false,
            guides: Vec::new(),
            label: None,
        }
    }

    pub fn handle(&self) -> HandleKind {
        self.handle
    }

    pub fn mode(&self) -> HandleMode {
        self.mode
    }

    /// The live candidate: exactly what [`commit`](Self::commit) would write.
    pub fn current_transform(&self) -> Transform {
        self.current
    }

    /// Line guides from the latest update (crop edges; empty for resize and
    /// rotate, whose feedback is [`label`](Self::label)).
    pub fn guides(&self) -> &[Guide] {
        &self.guides
    }

    /// Degrees while rotating, inset values while cropping.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// Feeds a pointer position (canvas units). Call once per frame while the
    /// button is down; it never writes the scene.
    pub fn update(&mut self, pointer: Pos2) -> Transform {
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
        let raw = match self.gesture {
            Gesture::Resize => self.resize(pointer),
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

    fn resize(&self, pointer: Pos2) -> Transform {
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

        let mut w = w0;
        let mut h = h0;
        let mut from_width = false;
        let mut from_height = false;
        if fx != 0.5 {
            w = (dx * ux + dy * uy) * (fx - ax);
            from_width = true;
        }
        if fy != 0.5 {
            h = (dx * vx + dy * vy) * (fy - ay);
            from_height = true;
        }

        // OBS's default bounding box ("scale to inner bounds"): every resize keeps the source's
        // shape. A display capture dragged by a corner or an edge must not silently turn a 16:9
        // picture into something else, so the shape lock is on unless Shift says "stretch".
        let lock = !self.shift_held;
        if lock {
            // Keep the press-time shape. With both axes live, the axis that
            // moved more (relatively) drives; an edge drag grows the other
            // dimension symmetrically about the anchored edge's centre.
            let aspect = w0 / h0;
            if from_width && from_height {
                let dw = (w / w0 - 1.0).abs();
                let dh = (h / h0 - 1.0).abs();
                if dw >= dh {
                    h = w / aspect;
                } else {
                    w = h * aspect;
                }
            } else if from_width {
                h = w / aspect;
            } else if from_height {
                w = h * aspect;
            }
        }

        let (min, max) = self.scale_limits();
        let (min_w, max_w) = (base_w * min, base_w * max);
        let (min_h, max_h) = (base_h * min, base_h * max);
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

        let (fx, fy) = self.handle.fraction();
        let [l0, t0, r0, b0] = self.original.crop.map(|v| v as f32);
        let (mut left, mut top, mut right, mut bottom) = (l0, t0, r0, b0);
        if fx == 0.0 {
            left += dloc.0 / sx;
        } else if fx == 1.0 {
            right -= dloc.0 / sx;
        }
        if fy == 0.0 {
            top += dloc.1 / sy;
        } else if fy == 1.0 {
            bottom -= dloc.1 / sy;
        }
        let crop = clamp_crop(left, top, right, bottom, (src_w, src_h));

        let mut t = self.original;
        t.crop = crop;
        // Keep the kept picture where it was: the box follows a left/top crop
        // (OBS's behaviour, and what the Qt overlay commits).
        t.x = self.original.x + (crop[0] as f32 - l0) * sx;
        t.y = self.original.y + (crop[1] as f32 - t0) * sy;
        t
    }

    fn refresh_feedback(&mut self) {
        self.guides.clear();
        self.label = None;
        match self.gesture {
            Gesture::Resize => {
                let (w, h) = self.current.output_size(self.src_size.0, self.src_size.1);
                self.label = Some(if self.shift_held {
                    format!("{w:.0} × {h:.0}")
                } else {
                    format!("{w:.0} × {h:.0}  ·  Shift to stretch")
                });
            }
            Gesture::Rotate => {
                self.label = Some(format!("{:.1}°", self.current.rotation));
            }
            Gesture::Crop => {
                let c = self.current.crop;
                self.label = Some(format!("L {}  T {}  R {}  B {}", c[0], c[1], c[2], c[3]));
                // Crop edges are lines only when the box is unrotated; a
                // rotated crop's edges are not canvas-axis lines.
                if !self.current.is_rotated() {
                    let (w, h) = self.current.output_size(self.src_size.0, self.src_size.1);
                    let (fx, fy) = self.handle.fraction();
                    let (x, y) = (self.current.x, self.current.y);
                    let mut push = |axis, value, label: &str| {
                        let target =
                            SnapTarget::new(axis, value, GuideKind::Item, label.to_string());
                        self.guides.push(Guide::from(&target));
                    };
                    if fx == 0.0 {
                        push(Axis::X, x, "Crop left");
                    } else if fx == 1.0 {
                        push(Axis::X, x + w, "Crop right");
                    }
                    if fy == 0.0 {
                        push(Axis::Y, y, "Crop top");
                    } else if fy == 1.0 {
                        push(Axis::Y, y + h, "Crop bottom");
                    }
                }
            }
        }
    }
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
        d.update(to);
        d.commit().expect("a moved gesture commits")
    }

    fn anchor_of(t: Transform, handle: HandleKind, src: (u32, u32)) -> (f32, f32) {
        let (fx, fy) = handle.fraction();
        t.point(src.0, src.1, 1.0 - fx, 1.0 - fy)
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
    fn resize_keeps_the_shape_and_anchors_the_opposite_side() {
        // East: the width follows the pointer, the height follows the width (the shape is kept),
        // the west edge stays put and the picture stays centred vertically.
        let east = run(
            HandleKind::E,
            HandleMode::Resize,
            pos2(900.0, 400.0),
            pos2(910.0, 400.0),
            base(),
            CanvasKind::Vertical,
            false,
        );
        assert!(close(east.x, 500.0) && close(east.y, 297.5));
        assert!(close(east.scale_x, 1.025) && close(east.scale_y, 1.025));
        let (_, h) = east.output_size(SRC.0, SRC.1);
        assert!(
            close(east.y + h * 0.5, 400.0),
            "the vertical centre is kept"
        );

        // North: the height follows, the width follows the height, the bottom edge stays at 500.
        let north = run(
            HandleKind::N,
            HandleMode::Resize,
            pos2(700.0, 300.0),
            pos2(700.0, 290.0),
            base(),
            CanvasKind::Vertical,
            false,
        );
        assert!(close(north.scale_y, 1.05) && close(north.scale_x, 1.05));
        let (_, h) = north.output_size(SRC.0, SRC.1);
        assert!(close(north.y + h, 500.0));
        let (w, _) = north.output_size(SRC.0, SRC.1);
        assert!(
            close(north.x + w * 0.5, 700.0),
            "the horizontal centre is kept"
        );

        // Shift is the stretch: an edge then moves only its own dimension.
        let stretch = run(
            HandleKind::E,
            HandleMode::Resize,
            pos2(900.0, 400.0),
            pos2(910.0, 400.0),
            base(),
            CanvasKind::Vertical,
            true,
        );
        assert!(close(stretch.scale_x, 1.025) && close(stretch.scale_y, 1.0));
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
        d.update(pos2(-1000.0, 400.0));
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

        // An edge is single-axis; Shift makes it grow the other dimension too.
        // An edge with Shift stretches: it moves only its own dimension, so the shape is not kept.
        let edge = run(
            HandleKind::E,
            HandleMode::Resize,
            pos2(900.0, 400.0),
            pos2(1000.0, 400.0),
            base(),
            CanvasKind::Vertical,
            true,
        );
        let (w, h) = edge.output_size(SRC.0, SRC.1);
        assert!(
            (w / h - aspect).abs() > 0.01,
            "shift should free the edge, got {} vs {aspect}",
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
        d.update(at(44.0));
        assert!(close(d.current_transform().rotation, 45.0));
        assert_eq!(d.label(), Some("45.0°"));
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
        back.update(pos2(-5000.0, 400.0));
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
        let hits = handles(rect(0.0, 0.0, 400.0, 200.0), 1.0);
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

        let mut hits = handles(rect(0.0, 0.0, 400.0, 200.0), 1.0);
        let corner = hits[HandleKind::NE.index()].center;
        let n = HandleKind::N.index();
        hits[n].center = corner;
        hits[n].radius = 10.0;
        hits[n].enabled = true;
        assert_eq!(hit_test(&hits, corner), Some(HandleKind::NE));
    }

    #[test]
    fn small_boxes_drop_the_edges_and_never_overlap() {
        let small = handles(rect(0.0, 0.0, 20.0, 20.0), 1.0);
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
        d.update(pos2(910.0, 400.0));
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
        d.update(pos2(960.0, 400.0));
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
    fn crop_feedback_names_the_edges_and_insets() {
        let original = base();
        let mut d = HandleDrag::new(
            HandleKind::W,
            HandleMode::Crop,
            pos2(500.0, 400.0),
            original,
            SRC,
            CanvasKind::Program,
        );
        d.update(pos2(600.0, 400.0));
        assert_eq!(d.label(), Some("L 100  T 0  R 0  B 0"));
        assert_eq!(d.guides().len(), 1);
        assert_eq!(d.guides()[0].axis, Axis::X);
        assert!(close(d.guides()[0].value, 600.0));
        assert_eq!(d.guides()[0].kind, GuideKind::Item);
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
        d.update(pos2(
            start.x + dir.0 / len * 10.0,
            start.y + dir.1 / len * 10.0,
        ));
        let t = d.commit().unwrap();
        let (ax0, ay0) = anchor_of(original, HandleKind::SE, SRC);
        let (ax1, ay1) = anchor_of(t, HandleKind::SE, SRC);
        assert!(anchor_close(ax0, ax1) && anchor_close(ay0, ay1));
    }

    #[test]
    fn hit_radius_uses_the_view_scale() {
        let hits = handles(rect(0.0, 0.0, 400.0, 200.0), 0.5);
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
