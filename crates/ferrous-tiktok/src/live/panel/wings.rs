//! A single additive mesh behind the gift. Positions use a 430-point reference width.
use egui::{vec2, Color32, Mesh, Painter, Pos2, Rect, Vec2};
use std::f32::consts::{PI, TAU};

const ICE: [u8; 3] = [66, 207, 255];
const ROSE: [u8; 3] = [255, 80, 220];
const GOLD: [u8; 3] = [255, 193, 105];
const PEARL: [u8; 3] = [228, 225, 255];
fn ease(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * x * (10. + x * (-15. + 6. * x))
}
fn bell(x: f32) -> f32 {
    (-x * x).exp()
}
fn ink(c: [u8; 3], a: f32) -> Color32 {
    let [r, g, b] = c.map(|v| (v as f32 * a).round() as u8);
    Color32::from_rgb_additive(r, g, b)
}
struct Sky {
    mesh: Mesh,
    at: Pos2,
    scale: Vec2,
}
impl Sky {
    fn point(&mut self, v: Vec2, c: Color32) {
        self.mesh.colored_vertex(self.at + v * self.scale, c);
    }
    fn glow(&mut self, v: Vec2, size: Vec2, c: [u8; 3], a: f32) {
        if a < 0.008 {
            return;
        }
        let i = self.mesh.vertices.len() as u32;
        self.point(v, ink(c, a));
        for n in 0..=12 {
            self.point(
                v + Vec2::angled(n as f32 * TAU / 12.) * size,
                Color32::TRANSPARENT,
            );
            if n > 0 {
                self.mesh.add_triangle(i, i + n, i + n + 1);
            }
        }
    }
    fn star(&mut self, v: Vec2, r: f32, a: f32) {
        self.glow(v, Vec2::splat(r * 2.), PEARL, a * 0.24);
        self.glow(v, vec2(r, 0.95), PEARL, a);
        self.glow(v, vec2(0.95, r * 1.27), PEARL, a);
    }
    // Fade the two outer rails to transparent for subpixel edges.
    fn trail(&mut self, n: u32, c: [u8; 3], width: f32, sample: impl Fn(f32) -> (Vec2, f32)) {
        let mut prev = sample(0.).0;
        for j in 0..=n {
            let (v, a) = sample(j as f32 / n as f32);
            let dir = if j == 0 {
                sample(1. / n as f32).0 - v
            } else {
                v - prev
            };
            let normal = dir.normalized().rot90() * width;
            let i = self.mesh.vertices.len() as u32;
            self.point(v - normal, Color32::TRANSPARENT);
            self.point(v, ink(c, a));
            self.point(v + normal, Color32::TRANSPARENT);
            if j > 0 {
                for k in [i, i + 1] {
                    self.mesh.add_triangle(k - 3, k - 2, k);
                    self.mesh.add_triangle(k, k - 2, k + 1);
                }
            }
            prev = v;
        }
    }
}

pub(super) fn paint(p: &Painter, area: Rect, at: Pos2, side: f32, t: f32) {
    if side < 26. || area.width() < 100. {
        return;
    }
    let mut sky = Sky {
        mesh: Mesh::default(),
        at,
        scale: vec2(
            area.width() / 430.,
            (side / 130.)
                .min(area.width() / 300.)
                .min(area.height() / 164.),
        ),
    };
    let on = ease(t / 0.55) * (1. - ease((t - 5.25) / 0.75));
    let pulse = bell((t - 0.53) / 0.27);
    sky.glow(Vec2::ZERO, vec2(206., 80.), [67, 56, 173], on * 0.78);
    sky.glow(Vec2::ZERO, vec2(180., 9.), PEARL, pulse * 0.78);
    let bloom = bell((t - 3.3) / 0.56);
    for (s, c) in [(-1., ICE), (1., ROSE)] {
        sky.glow(vec2(s * 149., 11.), vec2(123., 70.), c, on * 0.31);
        for n in 0..8 {
            let k = n as f32 / 7.;
            let open = ease((t - 0.24 - 0.068 * n as f32) / 1.08)
                * (1. - ease((t - 4.76 + 0.052 * n as f32) / 1.12));
            if open < 0.01 {
                continue;
            }
            let reach = (67. + 89. * (0.48 + k * 1.9).sin() + 8. * (t * 2.4 + k * 4.).sin()) * open;
            let end = -54. + 112. * k + 5. * (t * 2.4 + 3. * k).sin() + 5. * bloom * (2. * k - 1.);
            let sweep = ((t * 0.55 + 0.96 - k * 0.23) % 1.) * 1.4 - 0.2;
            let line = |u: f32| {
                let v = (PI * u).sin();
                let pt = vec2(
                    s * (40. + u * reach),
                    8. + open
                        * (9. + (end - 17.) * u - 33. * v
                            + 17. * k * v
                            + 7. * (TAU * u + t * 2.).sin() * v),
                );
                let a = open * open * (0.12 + 0.88 * u) * ease(u / 0.21);
                (pt, a * (0.64 + 0.6 * bell((u - sweep) / 0.08)))
            };
            sky.trail(24, c, 10., |u| {
                let (v, a) = line(u);
                (v, a * 0.28)
            });
            sky.trail(32, c, 1.5, line);
            sky.trail(24, GOLD, 1.1, |u| {
                let (v, a) = line(u);
                (
                    v + vec2(0., (5. + 7. * k) * (PI * u).sin().powi(2)),
                    a * 0.45,
                )
            });
            sky.star(line(1.).0, 4. + 7. * bell((sweep - 1.) / 0.09), open * open);
        }
    }
    let turn = ease((t - 0.28) / 1.15);
    let halo = turn * (1. - ease((t - 4.95) / 0.94));
    let radius = 59. + 3. * (3. * t).sin() + 5. * bloom;
    for (s, c) in [(1., GOLD), (-1., PEARL)] {
        sky.trail(192, c, 1.3, |u| {
            let a = TAU * u;
            let petal = (0.5 + 0.5 * (12. * (a + s * (0.48 * t + 0.5 * turn))).cos()).powi(2);
            (
                Vec2::angled(a) * vec2(1., 0.9) * (radius + 12. * petal),
                halo * (0.34 + 0.45 * petal),
            )
        });
    }
    for i in 0..12 {
        sky.star(
            Vec2::angled(TAU * i as f32 / 12. - 0.48 * t - 0.5 * turn)
                * vec2(1., 0.9)
                * (radius + 12.),
            5.,
            halo * 0.8,
        );
    }
    // A low ribbon of reflected light follows the tips as they unfold.
    for (s, c) in [(-1., ICE), (1., ROSE)] {
        for j in 0..3 {
            let line = |u: f32| {
                let x = s * (217. - 146. * u);
                let y = 51. - 37. * u
                    + 15. * (u * 5. + t * 1.5 + s + j as f32 * 0.55).cos()
                    + j as f32 * 5.;
                (vec2(x, y), on * (1. - u) * 0.47)
            };
            sky.trail(36, c, 1.35, line);
            sky.trail(28, c, 9., |u| {
                let (v, a) = line(u);
                (v, a * 0.24)
            });
        }
    }
    for i in 0..3 {
        let phase = t * 2.12 + i as f32 * TAU / 3.;
        let arc = |u: f32| {
            let a = phase - u * 3.7;
            let x = (102. + 15. * (phase - t * 0.92).sin() + 48. * pulse) * a.cos();
            (
                vec2(x, 46. * a.sin() + 0.19 * x * (phase - t * 1.27).cos()),
                on * (1. - u).powi(2) * (0.18 + 0.82 * ease((x.abs() - 29.) / 55.)),
            )
        };
        let c = [ICE, ROSE, PEARL][i];
        sky.trail(54, c, 9., |u| {
            let (v, a) = arc(u);
            (v, a * 0.21)
        });
        sky.trail(54, c, 1.6, arc);
        let (v, a) = arc(0.);
        sky.star(v, 11., a);
    }
    // Deterministic trajectories keep each spark stable across repaint rates.
    for (start, x) in [
        (0.49, 0.),
        (1.56, 144.),
        (2.86, -145.),
        (3.05, 145.),
        (4.2, 0.),
    ] {
        let age = t - start;
        if !(0.0..1.6).contains(&age) {
            continue;
        }
        for i in 0..52 {
            let angle = i as f32 * 2.39996;
            let seed = (angle * 4.32).cos() * 0.5 + 0.5;
            let life = age / (1.1 + 0.5 * seed);
            let d = if x == 0. { 201. } else { 73. };
            let path = |u: f32| {
                let f = (life - u * 0.07).max(0.);
                let v = vec2(x, 28. * f * f)
                    + Vec2::angled(angle)
                        * vec2(1., 0.73)
                        * d
                        * (0.5 + 0.5 * seed)
                        * (1. - (1. - f).powi(3));
                (
                    v,
                    (1. - u)
                        * ease(life / 0.09)
                        * (1. - ease((life - 0.23) / 0.77))
                        * (1. - ease((v.y.abs() - 55.) / 22.))
                        * ease((v.length() - 43.) / 28.),
                )
            };
            sky.trail(3, if i % 3 == 0 { PEARL } else { GOLD }, 1.55, path);
            let (v, a) = path(0.);
            if i % 5 == 0 {
                sky.star(v, 5., a);
            } else {
                sky.glow(v, Vec2::splat(2.), GOLD, a);
            }
        }
    }
    p.with_clip_rect(area.intersect(p.clip_rect()))
        .add(sky.mesh);
}
