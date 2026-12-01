//! The Bloodmoon theme's blood: spatter and smears on the backdrop
//! (behind the panels, so they never hide anything), and drips that run down
//! the panels' side edges in the gutters, swell a bead at the tip and let it
//! fall into a small pool at the bottom corner.
//!
//! Splatter and smear shapes are drawn once into a small bank of
//! textures (metaballs with noise for ragged, non-round edges, tadpole tails,
//! satellite droplets and mist) and reused at different sizes, angles and
//! shades. Drips are cheap meshes rebuilt each frame. Everything is placed by
//! hashing, so it stays put from frame to frame.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

use eframe::egui::{self, vec2, Color32, Pos2, Rect, Shape, TextureHandle};

static LEVEL: AtomicU8 = AtomicU8::new(1);

/// 0 Subtle, 1 Bloody, 2 Gruesome.
pub fn set_level(level: u8) {
    LEVEL.store(level.min(2), Ordering::Relaxed);
}

fn level() -> u8 {
    LEVEL.load(Ordering::Relaxed)
}

pub const LEVELS: [&str; 3] = ["Subtle", "Bloody", "Gruesome"];

struct Bank {
    spatter: Vec<TextureHandle>,
    smears: Vec<TextureHandle>,
}

static BANK: Mutex<Option<Bank>> = Mutex::new(None);
static PANELS: Mutex<Vec<Rect>> = Mutex::new(Vec::new());

/// Records a dock's rectangle this frame (drips run down its sides).
pub fn note_panel(r: Rect) {
    if r.width() > 80.0 && r.height() > 60.0 {
        PANELS.lock().unwrap().push(r);
    }
}

fn bank(ctx: &egui::Context) -> std::sync::MutexGuard<'static, Option<Bank>> {
    let mut g = BANK.lock().unwrap();
    if g.is_none() {
        let tex = |name: String, img: egui::ColorImage| {
            ctx.load_texture(name, img, egui::TextureOptions::LINEAR)
        };
        *g = Some(Bank {
            spatter: (0..6)
                .map(|i| {
                    tex(
                        format!("gore-spatter-{i}"),
                        spatter_image(160, 0x51ed_270b ^ (i * 7919)),
                    )
                })
                .collect(),
            smears: (0..3)
                .map(|i| {
                    tex(
                        format!("gore-smear-{i}"),
                        smear_image(320, 96, 0x2c1b_3c6d ^ (i * 104_729)),
                    )
                })
                .collect(),
        });
    }
    g
}

// ---------------------------------------------------------------- noise

fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// 0..1 from a seed and an index.
fn rnd(seed: u32, i: u32) -> f32 {
    (hash(seed ^ hash(i.wrapping_add(0x9e37_79b9))) & 0xff_ffff) as f32 / 16_777_215.0
}

fn lattice(seed: u32, x: i32, y: i32) -> f32 {
    rnd(
        seed,
        (x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663),
    )
}

/// Smooth value noise, 0..1.
fn noise(seed: u32, x: f32, y: f32) -> f32 {
    let (xi, yi) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - x.floor(), y - y.floor());
    let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let a = lattice(seed, xi, yi) + (lattice(seed, xi + 1, yi) - lattice(seed, xi, yi)) * sx;
    let b = lattice(seed, xi, yi + 1)
        + (lattice(seed, xi + 1, yi + 1) - lattice(seed, xi, yi + 1)) * sx;
    a + (b - a) * sy
}

fn fbm(seed: u32, x: f32, y: f32) -> f32 {
    noise(seed, x, y) * 0.55
        + noise(seed ^ 0x5bd1, x * 2.1, y * 2.1) * 0.3
        + noise(seed ^ 0x1b87, x * 4.3, y * 4.3) * 0.15
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Writes `shade` (how light the blood is, wet centres lighter, dried rims
/// darker) and coverage as a white-ish texture the painter tints.
fn pixel(out: &mut [u8], i: usize, shade: f32, alpha: f32) {
    let v = (shade.clamp(0.0, 1.0) * 255.0) as u8;
    out[i * 4] = v;
    out[i * 4 + 1] = v;
    out[i * 4 + 2] = v;
    out[i * 4 + 3] = (alpha.clamp(0.0, 1.0) * 255.0) as u8;
}

// ---------------------------------------------------------------- textures

/// One impact: a lumpy body, spines that end in tadpole heads, satellite
/// droplets stretched away from the centre, and a fine mist.
fn spatter_image(size: usize, seed: u32) -> egui::ColorImage {
    let s = size as f32;
    let c = vec2(s * 0.5, s * 0.5);
    // (centre, radius², stretch direction, stretch)
    let mut balls: Vec<(egui::Vec2, f32, egui::Vec2, f32)> = Vec::new();
    let body = s * (0.085 + 0.05 * rnd(seed, 1));
    for i in 0..(6 + (rnd(seed, 2) * 6.0) as u32) {
        let a = rnd(seed, 10 + i) * std::f32::consts::TAU;
        let d = body * 0.75 * rnd(seed, 30 + i).sqrt();
        let r = body * (0.45 + 0.6 * rnd(seed, 50 + i));
        balls.push((c + vec2(a.cos(), a.sin()) * d, r * r, vec2(1.0, 0.0), 1.0));
    }
    // Spines: chains of shrinking balls, a fatter head at the end, uneven lengths.
    let spines = 5 + (rnd(seed, 3) * 9.0) as u32;
    for k in 0..spines {
        let a = rnd(seed, 100 + k) * std::f32::consts::TAU;
        let dir = vec2(a.cos(), a.sin());
        let len = s * (0.12 + 0.3 * rnd(seed, 120 + k).powf(1.6));
        let steps = (len / 2.5) as u32;
        let w0 = body * (0.22 + 0.25 * rnd(seed, 140 + k));
        let bend = (rnd(seed, 160 + k) - 0.5) * 0.6;
        for j in 0..steps {
            let u = j as f32 / steps.max(1) as f32;
            let ang = a + bend * u * u;
            let p = c + vec2(ang.cos(), ang.sin()) * (body * 0.8 + len * u);
            let r = w0 * (1.0 - 0.75 * u) * (0.8 + 0.4 * noise(seed ^ k, u * 6.0, 0.0));
            balls.push((p, r * r, dir, 1.0));
        }
        if rnd(seed, 180 + k) > 0.3 {
            let p = c + vec2((a + bend).cos(), (a + bend).sin())
                * (body * 0.8 + len * (1.02 + 0.08 * rnd(seed, 190 + k)));
            let r = w0 * (0.55 + 0.6 * rnd(seed, 200 + k));
            balls.push((p, r * r, dir, 1.0 + 0.8 * rnd(seed, 210 + k)));
        }
    }
    // Satellites: separate drops thrown further out, elongated along their flight.
    let sats = 14 + (rnd(seed, 4) * 26.0) as u32;
    for k in 0..sats {
        let a = rnd(seed, 300 + k) * std::f32::consts::TAU;
        let dir = vec2(a.cos(), a.sin());
        let d = body * 1.4 + (s * 0.46 - body * 1.4) * rnd(seed, 320 + k).powf(0.7);
        let r = s * (0.007 + 0.03 * rnd(seed, 340 + k).powi(3)) * (1.0 - 0.5 * d / (s * 0.5));
        balls.push((c + dir * d, r * r, dir, 1.0 + 2.2 * rnd(seed, 360 + k)));
    }
    let mist: Vec<(egui::Vec2, f32)> = (0..(60 + (rnd(seed, 5) * 90.0) as u32))
        .map(|k| {
            let a = rnd(seed, 500 + k) * std::f32::consts::TAU;
            let d = body * 1.2 + s * 0.38 * rnd(seed, 520 + k).sqrt();
            (
                c + vec2(a.cos(), a.sin()) * d,
                0.35 + 0.9 * rnd(seed, 540 + k).powi(2),
            )
        })
        .collect();

    let mut px = vec![0u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let p = vec2(x as f32 + 0.5, y as f32 + 0.5);
            let mut f = 0.0;
            for (bc, r2, dir, st) in &balls {
                let d = p - *bc;
                let along = d.dot(*dir) / st;
                let across = d.dot(vec2(-dir.y, dir.x));
                let q = along * along + across * across;
                if q < r2 * 9.0 {
                    f += r2 / (q + 0.6);
                }
            }
            // Ragged rims: noise eats into and pushes out the edge.
            f *= 0.72 + 0.56 * fbm(seed, p.x * 0.09, p.y * 0.09);
            let mut a = smooth(0.85, 1.15, f);
            for (mc, mr) in &mist {
                let d = (p - *mc).length();
                a = a.max((1.0 - (d - mr).max(0.0)).clamp(0.0, 1.0) * 0.75);
            }
            // Wet centres catch light; the rim dries darker; a little mottling.
            let core = smooth(1.2, 5.0, f);
            let shade =
                0.58 + 0.34 * core + 0.12 * (noise(seed ^ 0x77, p.x * 0.25, p.y * 0.25) - 0.5);
            pixel(&mut px, y * size + x, shade, a * (0.82 + 0.18 * core));
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([size, size], &px)
}

/// A dragged smear, left to right: a heavy start that thins, splits into
/// bristle streaks and breaks up as it runs dry.
fn smear_image(w: usize, h: usize, seed: u32) -> egui::ColorImage {
    let (wf, hf) = (w as f32, h as f32);
    let mut px = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let u = fx / wf;
            let centre = hf * 0.5
                + (noise(seed, u * 2.5, 0.0) - 0.5) * hf * 0.35
                + (u * 5.0 + rnd(seed, 1) * 6.0).sin() * 2.0;
            let half = hf * (0.36 - 0.24 * u) * (0.8 + 0.4 * noise(seed ^ 3, u * 9.0, 0.0));
            let d = (fy - centre).abs() / half.max(0.5);
            let edge = d + (fbm(seed ^ 9, fx * 0.12, fy * 0.12) - 0.5) * 0.5;
            let mut a = 1.0 - smooth(0.8, 1.0, edge);
            // Bristle streaks run along the drag.
            let streak = noise(seed ^ 0x51, fx * 0.012, fy * 0.55);
            a *= 0.45 + 0.55 * smooth(0.25, 0.6, streak + 0.35 * (1.0 - u));
            // Running dry: breaks up towards the end.
            let dry = fbm(seed ^ 0x99, fx * 0.05, fy * 0.2);
            a *= smooth(u * 0.75 - 0.05, u * 0.75 + 0.12, dry);
            // Heavy deposit at the start.
            let blob = ((fx - wf * 0.12) / (hf * 0.6)).hypot((fy - centre) / (hf * 0.34))
                + (fbm(seed ^ 0x7, fx * 0.1, fy * 0.1) - 0.5) * 0.6;
            let start =
                (1.0 - smooth(0.7, 1.0, blob)) * (0.6 + 0.4 * smooth(0.2, 0.6, streak + 0.3));
            a *= smooth(wf * 0.06, wf * 0.12, fx);
            a = a.max(start);
            let shade = 0.5 + 0.3 * start + 0.2 * streak;
            pixel(&mut px, y * w + x, shade, a * 0.9);
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([w, h], &px)
}

// ---------------------------------------------------------------- painting

/// Fresh, darker, dried.
fn blood(seed: u32, k: u32) -> Color32 {
    let t = rnd(seed, k);
    let fresh = (150.0, 10.0, 14.0);
    let dried = (66.0, 6.0, 8.0);
    let mix = |a: f32, b: f32| (a + (b - a) * t) as u8;
    Color32::from_rgb(
        mix(fresh.0, dried.0),
        mix(fresh.1, dried.1),
        mix(fresh.2, dried.2),
    )
}

fn stamp(
    paint: &egui::Painter,
    tex: &TextureHandle,
    centre: Pos2,
    size: egui::Vec2,
    angle: f32,
    tint: Color32,
) {
    let (c, s) = (angle.cos(), angle.sin());
    let corner = |x: f32, y: f32| centre + vec2(x * c - y * s, x * s + y * c);
    let (hw, hh) = (size.x * 0.5, size.y * 0.5);
    let mut m = egui::Mesh::with_texture(tex.id());
    m.vertices.push(egui::epaint::Vertex {
        pos: corner(-hw, -hh),
        uv: egui::pos2(0.0, 0.0),
        color: tint,
    });
    m.vertices.push(egui::epaint::Vertex {
        pos: corner(hw, -hh),
        uv: egui::pos2(1.0, 0.0),
        color: tint,
    });
    m.vertices.push(egui::epaint::Vertex {
        pos: corner(hw, hh),
        uv: egui::pos2(1.0, 1.0),
        color: tint,
    });
    m.vertices.push(egui::epaint::Vertex {
        pos: corner(-hw, hh),
        uv: egui::pos2(0.0, 1.0),
        color: tint,
    });
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    paint.add(Shape::mesh(m));
}

/// Stains on the backdrop. Call from the backdrop painter, before the panels.
pub fn paint_backdrop(ctx: &egui::Context, paint: &egui::Painter, area: Rect) {
    let g = bank(ctx);
    let Some(b) = g.as_ref() else { return };
    let lv = level();
    let n = [5u32, 11, 20][usize::from(lv)];
    let scale = [0.7f32, 1.0, 1.35][usize::from(lv)];
    let seed = 0xb100_d000;
    for i in 0..n {
        let tex = &b.spatter[(hash(seed ^ i) % b.spatter.len() as u32) as usize];
        let p = area.min
            + vec2(
                rnd(seed, i * 3) * area.width(),
                rnd(seed, i * 3 + 1) * area.height(),
            );
        let sz = (90.0 + 260.0 * rnd(seed, i * 3 + 2).powi(2)) * scale;
        let squash = 0.75 + 0.5 * rnd(seed, i + 900);
        stamp(
            paint,
            tex,
            p,
            vec2(sz, sz * squash),
            rnd(seed, i + 700) * std::f32::consts::TAU,
            blood(seed, i + 800).gamma_multiply(0.85),
        );
    }
    let smears = [1u32, 3, 5][usize::from(lv)];
    for i in 0..smears {
        let tex = &b.smears[(i as usize) % b.smears.len()];
        let p = area.min
            + vec2(
                rnd(seed ^ 1, i * 3) * area.width(),
                rnd(seed ^ 1, i * 3 + 1) * area.height(),
            );
        let len = (220.0 + 260.0 * rnd(seed ^ 1, i * 3 + 2)) * scale;
        let ang = (rnd(seed ^ 1, i + 50) - 0.5) * 1.2
            + if rnd(seed ^ 1, i + 60) > 0.5 {
                std::f32::consts::PI
            } else {
                0.0
            };
        stamp(
            paint,
            tex,
            p,
            vec2(len, len * 0.3),
            ang,
            blood(seed ^ 1, i).gamma_multiply(0.8),
        );
    }
}

/// A drip running down from `top`: meandering, uneven, beading, with a
/// swelling teardrop at the tip that now and then lets go.
struct Drip {
    top: Pos2,
    len: f32,
    width: f32,
    seed: u32,
    color: Color32,
}

fn drip_x(d: &Drip, s: f32) -> f32 {
    let p = rnd(d.seed, 1) * 10.0;
    let a = 0.6 + 1.6 * rnd(d.seed, 2);
    d.top.x
        + (s * 0.045 + p).sin() * a * (s / 60.0).min(1.0)
        + (noise(d.seed, s * 0.03, 0.0) - 0.5) * 3.0
}

fn drip_w(d: &Drip, s: f32, len: f32) -> f32 {
    let u = s / len.max(1.0);
    let mut w = d.width * (1.0 - 0.45 * u) * (0.75 + 0.5 * noise(d.seed ^ 5, s * 0.08, 0.0));
    // Beads caught on the way down.
    for k in 0..3u32 {
        let b = rnd(d.seed, 10 + k) * len;
        w *= 1.0 + 0.55 * rnd(d.seed, 20 + k) * (-((s - b) / 3.5).powi(2)).exp();
    }
    // Wider where it leaves the edge.
    w * (1.0 + 0.6 * (-s / 6.0).exp())
}

fn paint_drip(paint: &egui::Painter, d: &Drip, grow: f32, t: f32, moving: bool) {
    let len = d.len * grow;
    if len < 2.0 {
        return;
    }
    let step = 3.0;
    let n = (len / step).ceil() as usize;
    let mut m = egui::Mesh::default();
    let clear = Color32::from_rgba_unmultiplied(d.color.r(), d.color.g(), d.color.b(), 0);
    for i in 0..=n {
        let s = (i as f32 * step).min(len);
        let (x, w) = (drip_x(d, s), drip_w(d, s, len) * 0.5);
        let y = d.top.y + s;
        m.colored_vertex(egui::pos2(x - w - 0.8, y), clear);
        m.colored_vertex(egui::pos2(x - w, y), d.color);
        m.colored_vertex(egui::pos2(x + w, y), d.color);
        m.colored_vertex(egui::pos2(x + w + 0.8, y), clear);
        if i > 0 {
            let b = (i as u32 - 1) * 4;
            for k in 0..3 {
                m.add_triangle(b + k, b + k + 1, b + 4 + k);
                m.add_triangle(b + k + 1, b + 5 + k, b + 4 + k);
            }
        }
    }
    paint.add(Shape::mesh(m));
    // A wet sheen down the left side of the run.
    let sheen: Vec<Pos2> = (0..=n.min(40))
        .map(|i| {
            let s = len * 0.7 * i as f32 / n.clamp(1, 40) as f32;
            egui::pos2(drip_x(d, s) - drip_w(d, s, len) * 0.22, d.top.y + s)
        })
        .collect();
    paint.add(Shape::line(
        sheen,
        egui::Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 120, 120, 34)),
    ));

    // The bead at the tip swells, wobbles, lets go and starts again.
    let period = 7.0 + 9.0 * rnd(d.seed, 40);
    let phase = if moving {
        ((t + rnd(d.seed, 41) * period) / period).fract()
    } else {
        0.6
    };
    let tip = egui::pos2(drip_x(d, len), d.top.y + len);
    let swell = smooth(0.0, 0.85, phase);
    let r = d.width * (0.55 + 0.6 * swell);
    let wobble = if moving {
        1.0 + 0.08 * (t * 9.0 + d.seed as f32).sin() * swell
    } else {
        1.0
    };
    if phase < 0.9 || grow < 1.0 {
        teardrop(paint, tip, r, r * (1.25 + 0.35 * swell) * wobble, d.color);
    } else if moving {
        // Falling: accelerates, stretches, fades.
        let f = (phase - 0.9) / 0.1;
        let fall = 120.0 * f * f;
        teardrop(paint, tip, d.width * 0.5, d.width * 0.7, d.color);
        teardrop(
            paint,
            tip + vec2(0.0, fall),
            r * (1.0 - 0.3 * f),
            r * (1.6 + f),
            d.color.gamma_multiply(1.0 - f * 0.7),
        );
    }
}

/// A drop hanging from `neck`: narrow on top, round below.
fn teardrop(paint: &egui::Painter, neck: Pos2, rx: f32, ry: f32, color: Color32) {
    let pts: Vec<Pos2> = (0..20)
        .map(|i| {
            let a = i as f32 / 20.0 * std::f32::consts::TAU;
            let (sx, sy) = (a.sin(), -a.cos());
            let bulge = 0.35 + 0.65 * ((sy + 1.0) * 0.5).powf(0.6);
            egui::pos2(
                neck.x + sx * rx * bulge,
                neck.y + ry * (sy + 1.0) * 0.5 * 1.6,
            )
        })
        .collect();
    paint.add(Shape::convex_polygon(pts, color, egui::Stroke::NONE));
    paint.circle_filled(
        neck + vec2(-rx * 0.3, ry * 0.9),
        (rx * 0.25).max(0.6),
        Color32::from_rgba_unmultiplied(255, 150, 150, 60),
    );
}

/// Drips, corner spatter, gushes and pools on the docks. Call after the docks are painted.
pub fn paint(ctx: &egui::Context, t: f32, moving: bool) {
    let panels = std::mem::take(&mut *PANELS.lock().unwrap());
    let g = bank(ctx);
    let Some(b) = g.as_ref() else { return };
    let paint = ctx.layer_painter(egui::LayerId::background());
    let lv = level();
    let per_side = [1u32, 2, 3][usize::from(lv)];
    let reach = [0.18f32, 0.35, 0.6][usize::from(lv)];
    // Drips grow in over the first half minute.
    let grow_all = if moving { smooth(0.0, 30.0, t) } else { 1.0 };
    for (pi, r) in panels.iter().enumerate() {
        let seed = hash(0xd21b ^ pi as u32);
        for side in 0..2u32 {
            let edge = if side == 0 {
                r.left() - 1.5
            } else {
                r.right() + 1.5
            };
            // Not every edge bleeds at the lower levels.
            if lv == 0 && rnd(seed, side) > 0.5 {
                continue;
            }
            for k in 0..per_side {
                let ds = seed ^ (side * 101 + k * 7);
                let d = Drip {
                    top: egui::pos2(
                        edge + (rnd(ds, 0) - 0.5) * 3.0,
                        r.top() + 4.0 + rnd(ds, 3) * r.height() * 0.25,
                    ),
                    len: r.height() * reach * (0.3 + 0.7 * rnd(ds, 4)),
                    width: 2.2 + 3.0 * rnd(ds, 5) * (0.7 + 0.3 * f32::from(lv)),
                    seed: ds,
                    color: blood(ds, 6),
                };
                let grow = smooth(rnd(ds, 7) * 0.4, 1.0, grow_all);
                paint_drip(&paint, &d, grow, t, moving);
                // A thinner branch peels off some runs.
                if lv >= 1 && rnd(ds, 8) > 0.55 {
                    let at = d.len * (0.25 + 0.4 * rnd(ds, 9));
                    let br = Drip {
                        top: egui::pos2(drip_x(&d, at), d.top.y + at),
                        len: d.len * (0.25 + 0.3 * rnd(ds, 10)),
                        width: d.width * 0.55,
                        seed: ds ^ 0xbeef,
                        color: d.color,
                    };
                    paint_drip(&paint, &br, smooth(0.5, 1.0, grow), t, moving);
                }
                // A spatter where it started, mostly outside the dock.
                let tex = &b.spatter[(hash(ds) % b.spatter.len() as u32) as usize];
                let out = if side == 0 { -1.0 } else { 1.0 };
                let sz = (26.0 + 30.0 * rnd(ds, 11)) * (0.8 + 0.25 * f32::from(lv));
                stamp(
                    &paint,
                    tex,
                    d.top + vec2(out * sz * 0.3, 0.0),
                    vec2(sz, sz * (0.7 + 0.5 * rnd(ds, 12))),
                    rnd(ds, 13) * 6.3,
                    d.color,
                );
            }
            // Gruesome: a pool gathers where the drops land at the bottom corner, and now and then a gush.
            if lv >= 2 {
                let corner = egui::pos2(edge, r.bottom() - 2.0);
                let pool = 14.0 + 10.0 * rnd(seed, 20 + side);
                let tex = &b.spatter[(hash(seed ^ side) % b.spatter.len() as u32) as usize];
                stamp(
                    &paint,
                    tex,
                    corner,
                    vec2(pool * 2.4, pool * 1.1),
                    0.0,
                    blood(seed, 22 + side),
                );
                if moving {
                    let period = 40.0 + 30.0 * rnd(seed, 23 + side);
                    let ph = ((t + rnd(seed, 24 + side) * period) / period).fract();
                    if ph < 0.35 {
                        let gush = Drip {
                            top: egui::pos2(edge, r.top() + 6.0),
                            len: r.height() * 0.95,
                            width: 6.5,
                            seed: seed ^ 0x9a5 ^ side,
                            color: blood(seed, 25 + side)
                                .gamma_multiply(1.0 - smooth(0.2, 0.35, ph)),
                        };
                        paint_drip(&paint, &gush, smooth(0.0, 0.12, ph), t, moving);
                    }
                }
            }
        }
    }
    if moving {
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coverage(img: &egui::ColorImage) -> f32 {
        img.pixels.iter().filter(|p| p.a() > 40).count() as f32 / img.pixels.len() as f32
    }

    #[test]
    fn spatters_differ_and_are_not_round() {
        let a = spatter_image(96, 1);
        let b = spatter_image(96, 2);
        assert_ne!(a.pixels, b.pixels);
        let cov = coverage(&a);
        assert!(cov > 0.02 && cov < 0.6, "coverage {cov}");
        // Not a disc: the covered pixels' distances from the centre spread widely.
        let mut ds: Vec<f32> = a
            .pixels
            .iter()
            .enumerate()
            .filter(|(_, p)| p.a() > 40)
            .map(|(i, _)| {
                let (x, y) = ((i % 96) as f32 - 48.0, (i / 96) as f32 - 48.0);
                (x * x + y * y).sqrt()
            })
            .collect();
        ds.sort_by(f32::total_cmp);
        assert!(ds[ds.len() * 95 / 100] > ds[ds.len() / 2] * 1.6);
    }

    #[test]
    fn smears_have_ink() {
        assert!(coverage(&smear_image(160, 48, 3)) > 0.08);
    }
}
