//! The suggested placements. This is the crate's opinion; the engine is the renderer.
//!
//! The geometry here only chooses `x`, `y`, `scale_x` and `scale_y` of a [`Transform`]. Everything
//! else (crop, rotation, opacity, resampling, blend) is carried over untouched, and the engine
//! alone decides what pixels that produces. Where this crate needs the size of the *box* (to fit
//! a camera into the safe area, say) it uses the same definition as `Transform::output_size` and
//! `Transform::corners`: `(source - crop) * scale`, rotated about its centre.

use ferrous_core::scene::{Scene, SceneItem, Transform, VerticalPlacement};
use serde_json::{json, Value};

use crate::model::*;

/// An axis-aligned box on the canvas: centre and extent, after rotation.
#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub cx: f64,
    pub cy: f64,
    pub w: f64,
    pub h: f64,
}

impl Aabb {
    pub fn left(&self) -> f64 {
        self.cx - self.w / 2.0
    }
    pub fn right(&self) -> f64 {
        self.cx + self.w / 2.0
    }
    pub fn top(&self) -> f64 {
        self.cy - self.h / 2.0
    }
    pub fn bottom(&self) -> f64 {
        self.cy + self.h / 2.0
    }
}

/// Size of the unrotated, cropped, scaled box, signed like the scales (as `output_size`).
pub fn box_size(t: &Transform, src: (u32, u32)) -> (f64, f64) {
    let w = src
        .0
        .saturating_sub(t.crop[0].saturating_add(t.crop[2]))
        .max(1) as f64;
    let h = src
        .1
        .saturating_sub(t.crop[1].saturating_add(t.crop[3]))
        .max(1) as f64;
    (w * t.scale_x as f64, h * t.scale_y as f64)
}

pub fn aabb(t: &Transform, src: (u32, u32)) -> Aabb {
    let (w, h) = box_size(t, src);
    let (cx, cy) = (t.x as f64 + w / 2.0, t.y as f64 + h / 2.0);
    let (c, s) = t.rotation_cs();
    let (c, s) = (c as f64, s as f64);
    Aabb {
        cx,
        cy,
        w: (w * c).abs() + (h * s).abs(),
        h: (w * s).abs() + (h * c).abs(),
    }
}

/// Re-places a box so its centre is `(cx, cy)` and its size is `(w, h)` (signed like the scales).
fn set_box(t: &mut Transform, src: (u32, u32), cx: f64, cy: f64, w: f64, h: f64) {
    let bw = src
        .0
        .saturating_sub(t.crop[0].saturating_add(t.crop[2]))
        .max(1) as f64;
    let bh = src
        .1
        .saturating_sub(t.crop[1].saturating_add(t.crop[3]))
        .max(1) as f64;
    t.scale_x = round6(w / bw);
    t.scale_y = round6(h / bh);
    t.x = round3(cx - w / 2.0);
    t.y = round3(cy - h / 2.0);
}

/// Mapping of the main canvas onto the vertical one: `p' = k * p + o`, per axis.
#[derive(Clone, Copy, Debug)]
pub struct Map {
    pub kx: f64,
    pub ky: f64,
    pub ox: f64,
    pub oy: f64,
}

pub fn base_map(mode: Mode, main: (u32, u32), canvas: (u32, u32)) -> Map {
    let (mw, mh) = (main.0.max(1) as f64, main.1.max(1) as f64);
    let (cw, ch) = (canvas.0 as f64, canvas.1 as f64);
    let (kx, ky) = match mode {
        Mode::Fit => {
            let k = (cw / mw).min(ch / mh);
            (k, k)
        }
        Mode::Fill => {
            let k = (cw / mw).max(ch / mh);
            (k, k)
        }
        Mode::Stretch => (cw / mw, ch / mh),
        Mode::Centre => (1.0, 1.0),
    };
    Map {
        kx,
        ky,
        ox: (cw - mw * kx) / 2.0,
        oy: (ch - mh * ky) / 2.0,
    }
}

fn apply_map(t: &Transform, m: &Map) -> Transform {
    Transform {
        x: round3(t.x as f64 * m.kx + m.ox),
        y: round3(t.y as f64 * m.ky + m.oy),
        scale_x: round6(t.scale_x as f64 * m.kx),
        scale_y: round6(t.scale_y as f64 * m.ky),
        ..*t
    }
}

/// What the plan did to one item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Behaviour {
    /// The plain mapping of the main layout onto the vertical canvas.
    Mapped,
    Contained,
    Covered,
    Stretched,
    /// A camera scaled to the safe-area height and centred in the safe area.
    CameraSafe,
    /// A camera moved or scaled down so it is not under the chrome.
    CameraClamped,
    /// Left out of the vertical picture.
    Hidden(&'static str),
}

impl Behaviour {
    pub fn name(&self) -> &'static str {
        match self {
            Behaviour::Mapped => "mapped",
            Behaviour::Contained => "contained",
            Behaviour::Covered => "covered",
            Behaviour::Stretched => "stretched",
            Behaviour::CameraSafe => "camera_safe",
            Behaviour::CameraClamped => "camera_clamped",
            Behaviour::Hidden(_) => "hidden",
        }
    }
}

pub struct Placed {
    pub placement: VerticalPlacement,
    pub behaviour: Behaviour,
    pub role: Role,
    pub size: Option<((u32, u32), Basis)>,
    pub approximations: Vec<&'static str>,
}

fn fit_to(t: &mut Transform, src: (u32, u32), a: Aabb, rect: (f64, f64, f64, f64), how: Behaviour) {
    // rect = x, y, w, h
    let (rx, ry, rw, rh) = rect;
    let (cx, cy) = (rx + rw / 2.0, ry + rh / 2.0);
    let (w, h) = box_size(t, src);
    let (fx, fy) = match how {
        Behaviour::Contained => {
            let f = (rw / a.w.max(1e-9)).min(rh / a.h.max(1e-9));
            (f, f)
        }
        Behaviour::Covered => {
            let f = (rw / a.w.max(1e-9)).max(rh / a.h.max(1e-9));
            (f, f)
        }
        _ => (rw / a.w.max(1e-9), rh / a.h.max(1e-9)),
    };
    set_box(t, src, cx, cy, w * fx, h * fy);
}

/// Default placement of one item for `mode`. `later_main` is whether an item above this one is a
/// camera or a capture (which makes a frame-filling graphic a background).
pub fn place_item(
    item: &SceneItem,
    input: &Input,
    mode: Mode,
    canvas: (u32, u32),
    later_main: bool,
) -> Placed {
    let role = Role::of(&item.source);
    let size = source_size(item, input);
    let map = base_map(mode, input.main, canvas);
    let base = apply_map(&item.transform, &map);
    let mut out = Placed {
        placement: VerticalPlacement {
            item_id: item.id,
            visible: item.visible,
            transform: base,
        },
        behaviour: Behaviour::Mapped,
        role,
        size,
        approximations: Vec::new(),
    };
    if !item.visible {
        out.behaviour = Behaviour::Hidden("hidden_in_main");
        return out;
    }
    let t0 = item.transform;
    let (cw, ch) = (canvas.0 as f64, canvas.1 as f64);
    let (top, bottom) = safe_area(canvas.0, canvas.1);
    let safe = (
        0.0,
        top as f64,
        cw,
        (ch - top as f64 - bottom as f64).max(1.0),
    );
    let rotated = t0.is_rotated();
    let mut t = base;

    // Frame-filling sources of a known size get the role-specific treatment.
    let frame = size
        .filter(|_| item.pending_layout.is_none())
        .and_then(|(s, _)| {
            let a = aabb(&t0, s);
            (a.w >= FULL_FRAME * input.main.0 as f64 && a.h >= FULL_FRAME * input.main.1 as f64)
                .then_some(s)
        });
    if let Some(src) = frame {
        // The box the engine will draw, after the plain mapping, is the starting point.
        let a = aabb(&t, src);
        let canvas_rect = (0.0, 0.0, cw, ch);
        let how = match (role, mode) {
            (Role::Camera, Mode::Stretch) => Some((canvas_rect, Behaviour::Stretched)),
            (Role::Camera, Mode::Fit | Mode::Fill) => Some((safe, Behaviour::CameraSafe)),
            (Role::Camera, Mode::Centre) => None,
            (Role::Capture, Mode::Fit) => Some((canvas_rect, Behaviour::Contained)),
            (Role::Capture, Mode::Fill) => Some((canvas_rect, Behaviour::Covered)),
            (Role::Capture, Mode::Stretch) => Some((canvas_rect, Behaviour::Stretched)),
            (Role::Capture, Mode::Centre) => None,
            (Role::Graphic, Mode::Stretch) => Some((canvas_rect, Behaviour::Stretched)),
            (Role::Graphic, Mode::Fill) => Some((canvas_rect, Behaviour::Covered)),
            (Role::Graphic, Mode::Centre) => None,
            (Role::Graphic, Mode::Fit) if later_main => Some((canvas_rect, Behaviour::Covered)),
            (Role::Graphic, Mode::Fit) => {
                out.behaviour = Behaviour::Hidden("full_frame_overlay");
                out.placement.visible = false;
                None
            }
            _ => None,
        };
        if let Some((rect, b)) = how {
            let b = if b == Behaviour::CameraSafe {
                // Fit the safe-area height; never taller, so never under the chrome.
                let f = rect.3 / a.h.max(1e-9);
                let (w, h) = box_size(&t, src);
                set_box(
                    &mut t,
                    src,
                    rect.0 + rect.2 / 2.0,
                    rect.1 + rect.3 / 2.0,
                    w * f,
                    h * f,
                );
                Behaviour::CameraSafe
            } else {
                fit_to(&mut t, src, a, rect, b.clone());
                b
            };
            if b == Behaviour::Stretched && rotated {
                out.approximations.push("rotation_with_stretch");
            }
            out.behaviour = b;
            out.placement.transform = t;
        }
    } else if mode == Mode::Stretch && rotated {
        out.approximations.push("rotation_with_stretch");
    }

    // A camera must not sit under the platform chrome (not for a deliberately stretched one).
    if role == Role::Camera && out.placement.visible && out.behaviour != Behaviour::Stretched {
        if let Some((src, _)) = size {
            if let Some(c) = clamp_camera(&mut out.placement.transform, src, canvas) {
                if out.behaviour == Behaviour::Mapped {
                    out.behaviour = c;
                }
            }
        }
    }

    // Entirely off the canvas: nothing of it would show.
    if out.placement.visible {
        if let Some((src, _)) = size {
            let a = aabb(&out.placement.transform, src);
            if a.right() <= 0.0 || a.left() >= cw || a.bottom() <= 0.0 || a.top() >= ch {
                out.placement.visible = false;
                out.behaviour = Behaviour::Hidden("outside_canvas");
            }
        }
    }
    out
}

/// Moves and, if needed, shrinks a camera so its box lies inside the safe rows. Returns what it did.
fn clamp_camera(t: &mut Transform, src: (u32, u32), canvas: (u32, u32)) -> Option<Behaviour> {
    let (top, bottom) = safe_area(canvas.0, canvas.1);
    if top == 0 && bottom == 0 {
        return None;
    }
    let (y0, y1) = (top as f64, canvas.1 as f64 - bottom as f64);
    if y1 <= y0 {
        return None;
    }
    let a = aabb(t, src);
    let (mut w, mut h) = box_size(t, src);
    let mut cy = a.cy;
    let mut changed = false;
    if a.h > y1 - y0 + 0.5 {
        let f = (y1 - y0) / a.h;
        w *= f;
        h *= f;
        cy = (y0 + y1) / 2.0;
        changed = true;
    }
    let half = if changed { (y1 - y0) / 2.0 } else { a.h / 2.0 };
    if cy - half < y0 - 0.5 {
        cy = y0 + half;
        changed = true;
    } else if cy + half > y1 + 0.5 {
        cy = y1 - half;
        changed = true;
    }
    if changed {
        set_box(t, src, a.cx, cy, w, h);
        Some(Behaviour::CameraClamped)
    } else {
        None
    }
}

pub fn placed_to_value(p: &VerticalPlacement) -> Value {
    let text = serde_json::to_string(p).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

pub struct Visible {
    pub fraction: f64,
    /// Which edges of the canvas cut the box: left, right, top, bottom.
    pub edges: [bool; 4],
}

/// How much of the (rotated) box lies on the canvas, by its axis-aligned bounds.
pub fn visibility(t: &Transform, src: (u32, u32), canvas: (u32, u32)) -> Visible {
    let a = aabb(t, src);
    let (cw, ch) = (canvas.0 as f64, canvas.1 as f64);
    let ix = (a.right().min(cw) - a.left().max(0.0)).max(0.0);
    let iy = (a.bottom().min(ch) - a.top().max(0.0)).max(0.0);
    let area = (a.w * a.h).max(1e-9);
    Visible {
        fraction: ((ix * iy) / area).clamp(0.0, 1.0),
        edges: [
            a.left() < -0.5,
            a.right() > cw + 0.5,
            a.top() < -0.5,
            a.bottom() > ch + 0.5,
        ],
    }
}

pub struct Plan {
    pub placements: Vec<Placed>,
    pub origin: Vec<&'static str>,
    pub skipped: Vec<(u64, String, &'static str)>,
    pub notes: Vec<Value>,
}

/// Placements for every item with a picture. With `keep_existing`, an item that already has a
/// placement in the scene keeps it (that is what the editor starts from); otherwise every item
/// gets the default for `mode`.
pub fn build(input: &Input, mode: Mode, canvas: (u32, u32), keep_existing: bool) -> Plan {
    let scene: &Scene = &input.scene;
    let mut plan = Plan {
        placements: Vec::new(),
        origin: Vec::new(),
        skipped: Vec::new(),
        notes: Vec::new(),
    };
    for (i, item) in scene.items.iter().enumerate() {
        let role = Role::of(&item.source);
        if role == Role::NoVideo {
            plan.skipped.push((item.id, item.name.clone(), "no_video"));
            continue;
        }
        let later_main = scene.items[i + 1..]
            .iter()
            .any(|x| matches!(Role::of(&x.source), Role::Camera | Role::Capture));
        let mut placed = place_item(item, input, mode, canvas, later_main);
        let mut origin = "default";
        if keep_existing {
            if let Some(p) = scene.vertical.iter().find(|p| p.item_id == item.id) {
                placed.placement = p.clone();
                placed.behaviour = if p.visible {
                    Behaviour::Mapped
                } else {
                    Behaviour::Hidden("hidden_by_placement")
                };
                placed.approximations.clear();
                origin = "existing";
            }
        }
        if item.pending_layout.is_some() && origin == "default" {
            plan.notes.push(json!({
                "code": "pending_layout", "item_id": item.id, "name": item.name,
                "message": "an imported OBS layout that is not resolved yet; the plain mapping is used"
            }));
        }
        if placed.size.is_some_and(|(_, b)| b == Basis::Assumed) && origin == "default" {
            plan.notes.push(json!({
                "code": "assumed_size", "item_id": item.id, "name": item.name,
                "message": "the source size is not known here; the main canvas size was assumed (give it in `sizes`)"
            }));
        }
        plan.placements.push(placed);
        plan.origin.push(origin);
    }
    if keep_existing {
        for p in &scene.vertical {
            if !scene.items.iter().any(|i| i.id == p.item_id) {
                plan.notes.push(json!({
                    "code": "orphan_placement", "item_id": p.item_id,
                    "message": "a placement for an item that is not in the scene; it is left out of the plan"
                }));
            }
        }
    }
    plan
}
