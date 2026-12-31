//! Drag and snap for the program and vertical canvases.
//!
//! The model is pure geometry — no `egui::Context`, no painting, no scene
//! access — so it is unit-testable. `app.rs::canvas_pane` builds one
//! [`SnapSet`] for the canvas it is drawing, feeds pointer movement to a
//! [`DragState`] for the gesture, paints [`DragState::current_transform`] and
//! the active [`Guide`]s, and applies [`DragState::commit`] once when the
//! button comes up. `docs/archive/CANVAS-DRAG.md` has the model and the exact hook.
//!
//! All positions are canvas pixels (the `Transform` space); the caller
//! converts screen pixels with the pane's view scale before calling in.

use std::borrow::Cow;

use eframe::egui::{Pos2, Rect, Vec2};
use ferrous_core::Transform;

/// How far a moving edge may be from a line, in **screen** pixels, before it
/// snaps. Converted to canvas units with [`canvas_threshold`].
pub const SNAP_SCREEN_PX: f32 = 8.0;

/// The snap distance in canvas units for a pane drawn at `view_scale` screen
/// pixels per canvas pixel (the `scale` computed in `canvas_pane`). A pane
/// drawn smaller gets a proportionally larger canvas threshold, so the feel is
/// the same at every preview size. Guarded against a zero scale.
pub fn canvas_threshold(view_scale: f32) -> f32 {
    SNAP_SCREEN_PX / view_scale.max(0.01)
}

/// The axis a target/guide constrains. `X` is a vertical line at a canvas x:
/// the box's left/centre/right are what snap to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    X,
    Y,
}

/// Who owns a line, for the painter and for the tie-break.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuideKind {
    /// A canvas edge (moved inwards by the set's inset).
    Edge,
    /// A canvas centre line.
    Centre,
    /// One of another visible item's edges or centre lines.
    Item,
    /// The item's own edges, when its gaps to two canvas sides are equal.
    Gap,
}

/// One candidate line on one canvas.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapTarget {
    pub axis: Axis,
    /// Position in canvas pixels.
    pub value: f32,
    pub kind: GuideKind,
    /// Shown next to the guide ("Canvas centre", "Camera left").
    pub label: Cow<'static, str>,
}

impl SnapTarget {
    /// Creates a snap target.
    pub fn new(
        axis: Axis,
        value: f32,
        kind: GuideKind,
        label: impl Into<Cow<'static, str>>,
    ) -> Self {
        Self {
            axis,
            value,
            kind,
            label: label.into(),
        }
    }

    /// The six lines of one item: its edges and centre on both axes.
    pub fn item_targets(label: &str, bounds: Rect) -> [Self; 6] {
        let (cx, cy) = (bounds.center().x, bounds.center().y);
        [
            Self::new(
                Axis::X,
                bounds.left(),
                GuideKind::Item,
                format!("{label} left"),
            ),
            Self::new(Axis::X, cx, GuideKind::Item, format!("{label} centre")),
            Self::new(
                Axis::X,
                bounds.right(),
                GuideKind::Item,
                format!("{label} right"),
            ),
            Self::new(
                Axis::Y,
                bounds.top(),
                GuideKind::Item,
                format!("{label} top"),
            ),
            Self::new(Axis::Y, cy, GuideKind::Item, format!("{label} centre")),
            Self::new(
                Axis::Y,
                bounds.bottom(),
                GuideKind::Item,
                format!("{label} bottom"),
            ),
        ]
    }
}

/// The snap targets for one canvas: its edges and centre lines, plus every
/// *other* visible item's lines. Rebuild it each frame while dragging (it is
/// six lines per item and only exists during a gesture).
#[derive(Clone, Debug, Default)]
pub struct SnapSet {
    targets: Vec<SnapTarget>,
}

impl SnapSet {
    /// Canvas edges inset by `inset` canvas pixels (a title-safe margin; 0 is
    /// the picture edge) plus the two centre lines. `inset` is clamped to half
    /// the shorter side so an edge never crosses the centre.
    pub fn new(canvas: Vec2, inset: f32) -> Self {
        let (w, h) = (canvas.x.max(0.0), canvas.y.max(0.0));
        let inset = if inset.is_finite() {
            inset.clamp(0.0, w.min(h) * 0.5)
        } else {
            0.0
        };
        Self {
            targets: vec![
                SnapTarget::new(Axis::X, w / 2.0, GuideKind::Centre, "Canvas centre"),
                SnapTarget::new(Axis::Y, h / 2.0, GuideKind::Centre, "Canvas centre"),
                SnapTarget::new(Axis::X, inset, GuideKind::Edge, "Canvas left"),
                SnapTarget::new(Axis::X, w - inset, GuideKind::Edge, "Canvas right"),
                SnapTarget::new(Axis::Y, inset, GuideKind::Edge, "Canvas top"),
                SnapTarget::new(Axis::Y, h - inset, GuideKind::Edge, "Canvas bottom"),
            ],
        }
    }

    /// Adds an item's bounds as six targets. Skip the item being dragged.
    pub fn add_item(&mut self, label: &str, bounds: Rect) {
        if bounds.is_finite() {
            self.targets.extend(SnapTarget::item_targets(label, bounds));
        }
    }

    /// All snap targets collected so far.
    pub fn targets(&self) -> &[SnapTarget] {
        &self.targets
    }
}

/// An active line, ready for the painter.
#[derive(Clone, Debug, PartialEq)]
pub struct Guide {
    pub axis: Axis,
    /// Canvas-space position of the line.
    pub value: f32,
    pub kind: GuideKind,
    pub label: Cow<'static, str>,
}

impl Guide {
    /// End points in screen space for a 1 px line across `canvas_view`, which
    /// is the canvas rectangle as drawn (its top-left is canvas 0,0).
    pub fn screen_line(&self, canvas_view: Rect, view_scale: f32) -> [Pos2; 2] {
        match self.axis {
            Axis::X => {
                let x = canvas_view.left() + self.value * view_scale;
                [
                    Pos2::new(x, canvas_view.top()),
                    Pos2::new(x, canvas_view.bottom()),
                ]
            }
            Axis::Y => {
                let y = canvas_view.top() + self.value * view_scale;
                [
                    Pos2::new(canvas_view.left(), y),
                    Pos2::new(canvas_view.right(), y),
                ]
            }
        }
    }
}

impl From<&SnapTarget> for Guide {
    fn from(t: &SnapTarget) -> Self {
        Self {
            axis: t.axis,
            value: t.value,
            kind: t.kind,
            label: t.label.clone(),
        }
    }
}

/// What [`snap_rect`] did: the snapped top-left, the applied offset, and the
/// guides that are active (at most one per axis).
#[derive(Clone, Debug, PartialEq)]
pub struct SnapResult {
    /// Snapped left edge, canvas pixels.
    pub x: f32,
    /// Snapped top edge, canvas pixels.
    pub y: f32,
    /// Offset applied to the moving rect.
    pub dx: f32,
    pub dy: f32,
    pub snapped_x: bool,
    pub snapped_y: bool,
    pub guides: Vec<Guide>,
}

impl SnapResult {
    fn none(moving: Rect) -> Self {
        Self {
            x: moving.left(),
            y: moving.top(),
            dx: 0.0,
            dy: 0.0,
            snapped_x: false,
            snapped_y: false,
            guides: Vec::new(),
        }
    }

    /// The snapped rect for an item whose size did not change.
    pub fn rect(&self, size: Vec2) -> Rect {
        Rect::from_min_size(Pos2::new(self.x, self.y), size)
    }
}

/// Nearest line wins per axis. Ties are broken deterministically — canvas
/// centre, then canvas edge, then an item line, then the lower value, then the
/// lower moving edge — so two runs on the same input give the same result and
/// a drag cannot jitter between equal targets.
fn rank(kind: GuideKind) -> u8 {
    match kind {
        GuideKind::Centre => 0,
        GuideKind::Edge => 1,
        GuideKind::Item => 2,
        GuideKind::Gap => 3,
    }
}

struct Candidate<'a> {
    dist: f32,
    rank: u8,
    value: f32,
    feature: u8,
    offset: f32,
    target: &'a SnapTarget,
}

impl Candidate<'_> {
    fn beats(&self, other: &Self) -> bool {
        self.dist
            .total_cmp(&other.dist)
            .then(self.rank.cmp(&other.rank))
            .then(self.value.total_cmp(&other.value))
            .then(self.feature.cmp(&other.feature))
            .is_lt()
    }
}

fn nearest<'a>(
    moving: Rect,
    targets: &'a [SnapTarget],
    axis: Axis,
    threshold: f32,
) -> Option<(f32, &'a SnapTarget)> {
    let (lo, mid, hi) = match axis {
        Axis::X => (moving.left(), moving.center().x, moving.right()),
        Axis::Y => (moving.top(), moving.center().y, moving.bottom()),
    };
    let mut best: Option<Candidate<'a>> = None;
    for target in targets.iter().filter(|t| t.axis == axis) {
        if !target.value.is_finite() {
            continue;
        }
        for (feature, edge) in [lo, mid, hi].into_iter().enumerate() {
            let offset = target.value - edge;
            if offset.abs() > threshold {
                continue;
            }
            // A canvas line is a side boundary. Snapping must never carry the
            // item's centre across it: an item parked left of the canvas (or
            // left of its centre) stays there for the whole drag.
            let after = mid + offset;
            if target.kind != GuideKind::Item
                && ((mid < target.value && after > target.value)
                    || (mid > target.value && after < target.value))
            {
                continue;
            }
            let candidate = Candidate {
                dist: offset.abs(),
                rank: rank(target.kind),
                value: target.value,
                feature: feature as u8,
                offset,
                target,
            };
            if best.as_ref().is_none_or(|b| candidate.beats(b)) {
                best = Some(candidate);
            }
        }
    }
    best.map(|c| (c.offset, c.target))
}

/// The line nearest to one moving edge, for a resize. Ties go as in a move.
pub fn nearest_line(
    edge: f32,
    targets: &[SnapTarget],
    axis: Axis,
    threshold: f32,
) -> Option<&SnapTarget> {
    targets
        .iter()
        .filter(|t| t.axis == axis && (t.value - edge).abs() <= threshold)
        .min_by(|a, b| {
            (a.value - edge)
                .abs()
                .total_cmp(&(b.value - edge).abs())
                .then(rank(a.kind).cmp(&rank(b.kind)))
                .then(a.value.total_cmp(&b.value))
        })
}

/// Near a corner of the canvas, evens out the two gaps: a webcam 40 px from the right edge catches
/// at 40 px from the bottom. Only when no line holds either axis, and only for a gap that is a
/// margin rather than a distance (up to a tenth of the shorter side).
pub fn even_gaps(moving: Rect, canvas: Vec2, threshold: f32) -> Option<SnapResult> {
    let right = canvas.x - moving.right();
    let bottom = canvas.y - moving.bottom();
    let on_left = moving.left() < right;
    let on_top = moving.top() < bottom;
    let gx = if on_left { moving.left() } else { right };
    let gy = if on_top { moving.top() } else { bottom };
    let most = canvas.x.min(canvas.y) * 0.1;
    if !(gx > threshold && gy > threshold && gx <= most && gy <= most)
        || (gx - gy).abs() > threshold
    {
        return None;
    }
    let dy = if on_top { gx - gy } else { gy - gx };
    let at = moving.translate(Vec2::new(0.0, dy));
    let line = |axis, value| Guide {
        axis,
        value,
        kind: GuideKind::Gap,
        label: "Even gap on both sides".into(),
    };
    Some(SnapResult {
        x: at.left(),
        y: at.top(),
        dx: 0.0,
        dy,
        snapped_x: false,
        snapped_y: true,
        guides: vec![
            line(Axis::X, if on_left { at.left() } else { at.right() }),
            line(Axis::Y, if on_top { at.top() } else { at.bottom() }),
        ],
    })
}

/// Snaps a moving rect (canvas units) to the nearest target per axis.
///
/// `threshold_canvas` is the isotropic distance in canvas units — use
/// [`canvas_threshold`] so it always means [`SNAP_SCREEN_PX`] on screen.
pub fn snap_rect(moving: Rect, targets: &[SnapTarget], threshold_canvas: f32) -> SnapResult {
    if !moving.is_finite() || !threshold_canvas.is_finite() || threshold_canvas <= 0.0 {
        return SnapResult::none(moving);
    }
    let (dx, x_target) = nearest(moving, targets, Axis::X, threshold_canvas).unzip();
    let (dy, y_target) = nearest(moving, targets, Axis::Y, threshold_canvas).unzip();
    let mut guides = Vec::with_capacity(2);
    if let Some(t) = x_target {
        guides.push(Guide::from(t));
    }
    if let Some(t) = y_target {
        guides.push(Guide::from(t));
    }
    let (dx, dy) = (dx.unwrap_or(0.0), dy.unwrap_or(0.0));
    SnapResult {
        x: moving.left() + dx,
        y: moving.top() + dy,
        dx,
        dy,
        snapped_x: x_target.is_some(),
        snapped_y: y_target.is_some(),
        guides,
    }
}

/// Which canvas a gesture is on; it decides the commit's pixel grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CanvasKind {
    /// The program/programme canvas: whole canvas pixels, like the existing
    /// `Move` arm's `round()`.
    Program,
    /// The vertical canvas: fractions are kept, because its layout is scaled
    /// from the main canvas and rounding every drag would drift.
    Vertical,
}

impl CanvasKind {
    fn grid(self) -> f32 {
        match self {
            Self::Program => 1.0,
            Self::Vertical => 0.0,
        }
    }
}

/// The resulting move, ready to apply to the item's `Transform`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragDelta {
    pub dx: f32,
    pub dy: f32,
}

impl DragDelta {
    /// Adds the move to a transform's position (scale, crop, rotation and the
    /// rest are untouched).
    pub fn apply(&self, transform: &mut Transform) {
        transform.x += self.dx;
        transform.y += self.dy;
    }
}

/// One move gesture (button down to button up) for one item on one canvas.
///
/// Movement is computed here, not written to the scene: the caller may apply
/// [`current_transform`](Self::current_transform) live for the preview, but
/// only [`commit`](Self::commit) — called once at `drag_stopped` — produces the
/// end-of-gesture delta, and Escape ([`cancel`](Self::cancel)) restores the
/// press-time transform.
pub struct DragState {
    start_pointer: Pos2,
    start_rect: Rect,
    current_rect: Rect,
    original: Transform,
    canvas: CanvasKind,
    /// Set every frame from Ctrl, which suspends snapping for as long as it is held, as in OBS.
    pub no_snap: bool,
    /// The canvas size, for the even-gap snap near its corners. Zero turns that off.
    pub canvas_size: Vec2,
    cancelled: bool,
    committed: bool,
    guides: Vec<Guide>,
}

impl DragState {
    /// `start_pointer` is the press position in canvas units (the existing
    /// `to_canvas(p)`); the rect comes from the item's rotated bounds.
    pub fn new(
        start_pointer: Pos2,
        original: Transform,
        src_size: (u32, u32),
        canvas: CanvasKind,
    ) -> Self {
        let (x0, y0, x1, y1) = original.bounds(src_size.0, src_size.1);
        let start_rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
        Self {
            start_pointer,
            start_rect,
            current_rect: start_rect,
            original,
            canvas,
            no_snap: false,
            canvas_size: Vec2::ZERO,
            cancelled: false,
            committed: false,
            guides: Vec::new(),
        }
    }

    /// The press-time transform, which [`cancel`](Self::cancel) restores.
    pub fn original(&self) -> Transform {
        self.original
    }

    /// The item transform to draw during the gesture (snapped, but not yet
    /// quantised — the commit does that).
    pub fn current_transform(&self) -> Transform {
        let mut t = self.original;
        t.x += self.current_rect.min.x - self.start_rect.min.x;
        t.y += self.current_rect.min.y - self.start_rect.min.y;
        t
    }

    /// The active guides from the latest [`update`](Self::update).
    pub fn guides(&self) -> &[Guide] {
        &self.guides
    }

    /// Feeds a pointer position (canvas units). Call once per frame while the
    /// button is down; it never writes the scene.
    pub fn update(
        &mut self,
        pointer: Pos2,
        targets: &[SnapTarget],
        threshold_canvas: f32,
    ) -> SnapResult {
        let pointer = if pointer.x.is_finite() && pointer.y.is_finite() {
            pointer
        } else {
            self.start_pointer
        };
        let raw = self.start_rect.translate(pointer - self.start_pointer);
        let result = if self.no_snap {
            SnapResult::none(raw)
        } else {
            let result = snap_rect(raw, targets, threshold_canvas);
            if result.snapped_x || result.snapped_y {
                result
            } else {
                even_gaps(raw, self.canvas_size, threshold_canvas).unwrap_or(result)
            }
        };
        self.current_rect = result.rect(self.start_rect.size());
        self.guides = result.guides.clone();
        result
    }

    /// The end-of-gesture delta, once. Returns `None` when the gesture was
    /// cancelled, when it already committed, or when the move rounds to
    /// nothing on this canvas (a sub-pixel twitch on the program canvas).
    pub fn commit(&mut self) -> Option<DragDelta> {
        if self.cancelled || self.committed {
            return None;
        }
        self.committed = true;
        let grid = self.canvas.grid();
        let dx = quantise(
            self.original.x,
            self.current_rect.min.x - self.start_rect.min.x,
            grid,
        );
        let dy = quantise(
            self.original.y,
            self.current_rect.min.y - self.start_rect.min.y,
            grid,
        );
        if dx == 0.0 && dy == 0.0 {
            None
        } else {
            Some(DragDelta { dx, dy })
        }
    }

    /// Escape: puts the item back where the gesture started and makes
    /// [`commit`](Self::commit) return nothing.
    pub fn cancel(&mut self) {
        self.cancelled = true;
        self.current_rect = self.start_rect;
        self.guides.clear();
    }
}

/// Rounds the item's final position (`base + delta`) onto a whole-pixel grid,
/// returning the offset from `base` — the same thing the old `Move` arm's
/// `(start.x + nx - bx0).round()` did. `grid == 0.0` keeps the fraction.
fn quantise(base: f32, delta: f32, grid: f32) -> f32 {
    if grid > 0.0 && base.is_finite() && delta.is_finite() {
        let d = ((base + delta) / grid).round() * grid - base;
        // No -0.0 in a delta that is compared with 0.0 later.
        if d == 0.0 {
            0.0
        } else {
            d
        }
    } else {
        delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, vec2};

    const T: f32 = 8.0;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    fn canvas(w: f32, h: f32) -> SnapSet {
        SnapSet::new(vec2(w, h), 0.0)
    }

    fn at(x: f32, y: f32) -> Transform {
        Transform {
            x,
            y,
            ..Transform::default()
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn canvas_edges_snap_on_each_side() {
        let set = canvas(1920.0, 1080.0);

        let left = snap_rect(rect(5.0, 300.0, 400.0, 300.0), set.targets(), T);
        assert_eq!((left.x, left.y), (0.0, 300.0));
        assert!(left.snapped_x && !left.snapped_y);
        assert_eq!(left.dx, -5.0);

        let right = snap_rect(rect(1515.0, 300.0, 400.0, 300.0), set.targets(), T);
        assert_eq!(right.x, 1520.0);
        assert!(right.snapped_x);

        let top = snap_rect(rect(300.0, 4.0, 400.0, 300.0), set.targets(), T);
        assert_eq!((top.x, top.y), (300.0, 0.0));
        assert!(top.snapped_y && !top.snapped_x);

        let bottom = snap_rect(rect(300.0, 774.0, 400.0, 300.0), set.targets(), T);
        assert_eq!(bottom.y, 780.0);
        assert!(bottom.snapped_y);
    }

    #[test]
    fn canvas_inset_moves_the_edge_targets_inwards() {
        let set = SnapSet::new(vec2(1920.0, 1080.0), 24.0);
        assert!(set
            .targets()
            .iter()
            .any(|t| t.axis == Axis::X && t.kind == GuideKind::Edge && t.value == 24.0));

        let left = snap_rect(rect(28.0, 300.0, 200.0, 100.0), set.targets(), T);
        assert_eq!(left.x, 24.0);

        let right = snap_rect(rect(1693.0, 300.0, 200.0, 100.0), set.targets(), T);
        assert_eq!(right.x, 1696.0);
    }

    #[test]
    fn canvas_centre_snaps_on_both_axes() {
        let set = canvas(1920.0, 1080.0);
        let r = snap_rect(rect(766.0, 385.0, 400.0, 300.0), set.targets(), T);
        // Raw centre (966, 535) lands on (960, 540).
        assert_eq!((r.x, r.y), (760.0, 390.0));
        assert!(r.snapped_x && r.snapped_y);
        assert_eq!(r.guides.len(), 2);
        assert!(r.guides.iter().all(|g| g.kind == GuideKind::Centre));
    }

    #[test]
    fn item_edges_and_centres_are_targets() {
        let mut set = canvas(1920.0, 1080.0);
        set.add_item("Cam", rect(500.0, 300.0, 200.0, 100.0));
        assert_eq!(
            set.targets()
                .iter()
                .filter(|t| t.kind == GuideKind::Item)
                .count(),
            6
        );

        // Left edge 5 px inside the item's left edge.
        let edge = snap_rect(rect(505.0, 150.0, 60.0, 40.0), set.targets(), T);
        assert_eq!(edge.x, 500.0);
        assert_eq!(edge.guides[0].kind, GuideKind::Item);
        assert!(edge.guides[0].label.contains("Cam"));

        // Centre 5 px past the item's centre line.
        let centre = snap_rect(rect(575.0, 150.0, 60.0, 40.0), set.targets(), T);
        assert_eq!(centre.x + 30.0, 600.0);
    }

    #[test]
    fn threshold_is_in_canvas_units_and_inclusive() {
        let set = canvas(1920.0, 1080.0);
        let inside = snap_rect(rect(7.9, 500.0, 100.0, 100.0), set.targets(), T);
        assert_eq!(inside.x, 0.0);
        assert!(inside.snapped_x);

        let outside = snap_rect(rect(8.1, 500.0, 100.0, 100.0), set.targets(), T);
        assert_eq!(outside.x, 8.1);
        assert!(!outside.snapped_x);
        assert!(outside.guides.is_empty());
    }

    #[test]
    fn screen_threshold_shrinks_with_the_view() {
        assert_eq!(canvas_threshold(2.0), SNAP_SCREEN_PX / 2.0);
        assert_eq!(canvas_threshold(0.5), SNAP_SCREEN_PX * 2.0);
        assert!(canvas_threshold(0.0).is_finite());
    }

    #[test]
    fn ctrl_suspends_snapping() {
        let mut set = canvas(1920.0, 1080.0);
        set.add_item("Cam", rect(100.0, 100.0, 400.0, 300.0));
        let mut d = DragState::new(
            pos2(200.0, 200.0),
            at(104.0, 100.0),
            (400, 300),
            CanvasKind::Program,
        );

        let r = d.update(pos2(199.0, 200.0), set.targets(), T);
        assert_eq!(r.x, 100.0);
        assert!(r.snapped_x);

        d.no_snap = true;
        let r = d.update(pos2(199.0, 200.0), set.targets(), T);
        assert_eq!(r.x, 103.0);
        assert!(r.guides.is_empty());
        assert!(d.guides().is_empty());
    }

    #[test]
    fn ties_are_deterministic_and_prefer_the_canvas_centre() {
        // Two item lines equidistant from the moving left edge: lower value.
        let targets = [
            SnapTarget::new(Axis::X, 120.0, GuideKind::Item, "b"),
            SnapTarget::new(Axis::X, 100.0, GuideKind::Item, "a"),
        ];
        let moving = rect(110.0, 0.0, 40.0, 40.0);
        let a = snap_rect(moving, &targets, 20.0);
        let b = snap_rect(moving, &targets, 20.0);
        assert_eq!(a.x, 100.0);
        assert_eq!((a.x, a.dx), (b.x, b.dx));
        assert_eq!(a.guides, b.guides);

        // A canvas centre and an item line at the same place: canvas wins.
        let targets = [
            SnapTarget::new(Axis::X, 500.0, GuideKind::Item, "item"),
            SnapTarget::new(Axis::X, 500.0, GuideKind::Centre, "centre"),
        ];
        let r = snap_rect(rect(506.0, 0.0, 40.0, 40.0), &targets, 20.0);
        assert_eq!(r.x, 500.0);
        assert_eq!(r.guides.len(), 1);
        assert_eq!(r.guides[0].kind, GuideKind::Centre);
    }

    #[test]
    fn a_snap_never_changes_which_side_of_the_canvas_the_item_is_on() {
        let set = canvas(1000.0, 1000.0);
        // Left of the canvas, straddling x = 0: centre at -3.
        let r = snap_rect(rect(-8.0, 400.0, 10.0, 10.0), set.targets(), 10.0);
        assert!(
            r.x + 5.0 <= 0.0,
            "centre {} stayed out of the canvas",
            r.x + 5.0
        );
        // The left edge was 8 px from x = 0 and would have pushed it to +5.
        assert_ne!(r.x, 0.0);

        // Just right of the canvas centre: a right-edge snap would drag the
        // centre into the left half, so it must not be chosen.
        let r = snap_rect(rect(499.5, 400.0, 4.0, 4.0), set.targets(), 10.0);
        assert!(r.x + 2.0 >= 500.0);
    }

    #[test]
    fn a_gesture_commits_once_and_a_sub_pixel_twitch_commits_nothing() {
        let mut set = canvas(1920.0, 1080.0);
        set.add_item("Cam", rect(100.0, 100.0, 200.0, 100.0));
        let mut d = DragState::new(
            pos2(200.0, 150.0),
            at(100.0, 100.0),
            (200, 100),
            CanvasKind::Program,
        );

        d.update(pos2(200.4, 150.0), set.targets(), T);
        assert_eq!(d.current_transform(), at(100.0, 100.0));
        assert!(d.commit().is_none());
        assert!(d.commit().is_none(), "the gesture has one commit");

        let mut d = DragState::new(
            pos2(0.0, 0.0),
            at(100.0, 200.0),
            (200, 100),
            CanvasKind::Program,
        );
        d.update(pos2(10.0, 4.0), &[], T);
        let delta = d.commit().expect("a real move commits");
        assert_eq!((delta.dx, delta.dy), (10.0, 4.0));
        assert!(d.commit().is_none());
        let mut t = d.original();
        delta.apply(&mut t);
        assert_eq!((t.x, t.y), (110.0, 204.0));
    }

    #[test]
    fn program_commits_whole_pixels_vertical_keeps_fractions() {
        let mut d = DragState::new(
            pos2(0.0, 0.0),
            at(100.0, 100.0),
            (100, 100),
            CanvasKind::Program,
        );
        d.update(pos2(10.4, 3.6), &[], T);
        let delta = d.commit().unwrap();
        assert_eq!((delta.dx, delta.dy), (10.0, 4.0));
        let mut t = d.original();
        delta.apply(&mut t);
        assert_eq!((t.x, t.y), (110.0, 104.0));

        // A half-pixel item lands on a whole pixel: the delta absorbs the
        // fraction, exactly like the old `(start.x + nx - bx0).round()`.
        let mut d = DragState::new(
            pos2(0.0, 0.0),
            at(100.5, 100.0),
            (100, 100),
            CanvasKind::Program,
        );
        d.update(pos2(10.4, 0.0), &[], T);
        let delta = d.commit().unwrap();
        let mut t = d.original();
        delta.apply(&mut t);
        assert_eq!(t.x, 111.0);

        let mut d = DragState::new(
            pos2(0.0, 0.0),
            at(100.0, 100.0),
            (100, 100),
            CanvasKind::Vertical,
        );
        d.update(pos2(10.4, 3.6), &[], T);
        let delta = d.commit().unwrap();
        assert!(close(delta.dx, 10.4));
        assert!(close(delta.dy, 3.6));
    }

    #[test]
    fn escape_restores_the_start() {
        let original = at(100.0, 100.0);
        let mut d = DragState::new(pos2(0.0, 0.0), original, (100, 100), CanvasKind::Program);
        d.update(pos2(40.0, 20.0), &[], T);
        assert_ne!(d.current_transform(), original);

        d.cancel();
        assert_eq!(d.current_transform(), original);
        assert!(d.commit().is_none());
    }

    #[test]
    fn guides_map_to_screen_lines() {
        let set = canvas(1920.0, 1080.0);
        let r = snap_rect(rect(5.0, 300.0, 400.0, 300.0), set.targets(), T);
        assert_eq!(r.guides.len(), 1);
        assert_eq!(r.guides[0].kind, GuideKind::Edge);
        let view = Rect::from_min_size(pos2(10.0, 20.0), vec2(960.0, 540.0));
        let [a, b] = r.guides[0].screen_line(view, 0.5);
        assert_eq!(a, pos2(10.0, 20.0));
        assert_eq!(b, pos2(10.0, 560.0));
    }

    #[test]
    fn dragged_transform_follows_the_snapped_rect() {
        let set = canvas(1920.0, 1080.0);
        let mut d = DragState::new(
            pos2(200.0, 150.0),
            at(100.0, 100.0),
            (200, 100),
            CanvasKind::Vertical,
        );
        d.update(pos2(205.0, 152.5), set.targets(), T);
        let t = d.current_transform();
        assert_eq!((t.x, t.y), (105.0, 102.5));
    }

    #[test]
    fn near_a_corner_the_two_gaps_even_out() {
        let canvas = vec2(1920.0, 1080.0);
        let size = vec2(480.0, 270.0);
        // 40 px from the right, 45 from the bottom.
        let r = even_gaps(Rect::from_min_size(pos2(1400.0, 765.0), size), canvas, 8.0)
            .expect("close enough");
        assert_eq!((r.x, r.y), (1400.0, 770.0));
        assert_eq!(r.guides.len(), 2);
        assert!(r.guides.iter().all(|g| g.kind == GuideKind::Gap));
        // The same from the top left.
        let r = even_gaps(Rect::from_min_size(pos2(40.0, 36.0), size), canvas, 8.0).unwrap();
        assert_eq!((r.x, r.y), (40.0, 40.0));
        // Too different, or out in the middle, is left alone.
        assert!(even_gaps(Rect::from_min_size(pos2(40.0, 70.0), size), canvas, 8.0).is_none());
        assert!(even_gaps(Rect::from_min_size(pos2(400.0, 400.0), size), canvas, 8.0).is_none());
    }
}
