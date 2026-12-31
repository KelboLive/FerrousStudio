//! The dock's drawing tools: colours, springs, and the small pictures everything is made of.

pub(super) use crate::look::{button, button_width, line, mix, Button, Icon, Look, SOFT, SUB};

use super::*;
use egui::{pos2, vec2, Align2, Mesh, Painter, Pos2, Rect, Shape, Vec2};

pub(super) const WHITE: Color32 = Color32::WHITE;
pub(super) const PILL: Color32 = Color32::from_rgb(38, 40, 49);
pub(super) const GOLD: Color32 = Color32::from_rgb(255, 214, 128);
pub(super) const GREEN: Color32 = Color32::from_rgb(74, 222, 150);
pub(super) const AMBER: Color32 = Color32::from_rgb(255, 188, 92);
pub(super) const PINK: Color32 = Color32::from_rgb(255, 92, 138);
pub(super) const ON_PINK: Color32 = Color32::from_rgb(51, 3, 15);
pub(super) const CYAN: Color32 = Color32::from_rgb(70, 223, 232);
pub(super) const TEAL: Color32 = Color32::from_rgb(21, 50, 56);
pub(super) const VIOLET: Color32 = Color32::from_rgb(181, 146, 255);

/// Moves softly to wherever it is sent (critically damped).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Spring {
    x: Option<f32>,
    v: f32,
}

/// What every spring of one frame shares.
pub(super) struct Motion {
    pub dt: f32,
    pub animate: bool,
    /// Something is still on its way: draw again.
    pub moving: bool,
}

impl Spring {
    pub(super) fn go(&mut self, to: f32, pace: f32, m: &mut Motion) -> f32 {
        let Some(x) = self.x.filter(|_| m.animate) else {
            self.x = Some(to);
            self.v = 0.0;
            return to;
        };
        let from = x - to;
        let near = (to.abs() * 0.0005).max(0.001);
        if from.abs() < near && self.v.abs() < near * 10.0 {
            self.x = Some(to);
            self.v = 0.0;
            return to;
        }
        let k = (self.v + pace * from) * m.dt;
        let fade = (-pace * m.dt).exp();
        let x = to + (from + k) * fade;
        self.v = (self.v - pace * k) * fade;
        self.x = Some(x);
        m.moving = true;
        x
    }

    pub(super) fn now(&self) -> f32 {
        self.x.unwrap_or(0.0)
    }
}

pub(super) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Fills `rect` with a colour worked out at each point of a coarse grid (0 to 1 both ways).
pub(super) fn wash(
    p: &Painter,
    rect: Rect,
    cols: usize,
    rows: usize,
    ink: impl Fn(f32, f32) -> Color32,
) {
    let mut m = Mesh::default();
    for j in 0..=rows {
        for i in 0..=cols {
            let (u, v) = (i as f32 / cols as f32, j as f32 / rows as f32);
            m.colored_vertex(rect.min + rect.size() * vec2(u, v), ink(u, v));
        }
    }
    let w = cols as u32 + 1;
    for j in 0..rows as u32 {
        for i in 0..cols as u32 {
            let a = j * w + i;
            m.add_triangle(a, a + 1, a + w);
            m.add_triangle(a + 1, a + w + 1, a + w);
        }
    }
    p.add(m);
}

/// A rounded card whose colour runs from left to right through `stops`.
pub(super) fn banner(p: &Painter, rect: Rect, radius: f32, stops: [Color32; 3]) {
    let r = radius.min(rect.height() / 2.0);
    let ink = move |x: f32| {
        let t = ((x - rect.left()) / rect.width()).clamp(0.0, 1.0) * 2.0;
        if t < 1.0 {
            mix(stops[0], stops[1], t)
        } else {
            mix(stops[1], stops[2], t - 1.0)
        }
    };
    // Columns across it, close together where the corners bend.
    let arc = |i: usize| r * (1.0 - (i as f32 / 10.0 * std::f32::consts::FRAC_PI_2).cos());
    let flat = rect.width() - 2.0 * r;
    let across = (0..=10)
        .map(arc)
        .chain((1..12).map(|i| r + flat * i as f32 / 12.0))
        .chain((0..=10).rev().map(|i| rect.width() - arc(i)));
    let (mut m, mut top, mut bottom) = (Mesh::default(), Vec::new(), Vec::new());
    for (i, x) in across.enumerate() {
        // How far the rounded corner has come down at this x.
        let into = (r - x.min(rect.width() - x)).max(0.0);
        let dy = r - (r * r - into * into).max(0.0).sqrt();
        let x = rect.left() + x;
        top.push(pos2(x, rect.top() + dy));
        bottom.push(pos2(x, rect.bottom() - dy));
        m.colored_vertex(top[i], ink(x));
        m.colored_vertex(bottom[i], ink(x));
        if i > 0 {
            let b = i as u32 * 2;
            m.add_triangle(b - 2, b, b - 1);
            m.add_triangle(b, b + 1, b - 1);
        }
    }
    p.add(m);
    // A mesh has no smooth edge; its outline does.
    top.extend(bottom.into_iter().rev());
    let edge = top;
    p.add(Shape::Path(egui::epaint::PathShape {
        points: edge,
        closed: true,
        fill: Color32::TRANSPARENT,
        stroke: egui::epaint::PathStroke::new_uv(1.2, move |_, at| ink(at.x)),
    }));
}

/// A cut stone seen from the side: crown facets above the girdle, pavilion below.
pub(super) fn gem(p: &Painter, centre: Pos2, side: f32) {
    let rect = Rect::from_center_size(centre, Vec2::splat(side));
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * side;
    let (tl, tm, tr) = (at(0.24, 0.12), at(0.5, 0.12), at(0.76, 0.12));
    let (l, a, b, r) = (at(0.0, 0.4), at(0.31, 0.4), at(0.69, 0.4), at(1.0, 0.4));
    let foot = at(0.5, 0.95);
    let mut mesh = Mesh::default();
    for (points, rgb) in [
        ([l, tl, a], (111, 205, 250)),
        ([tl, tm, a], (164, 226, 255)),
        ([a, tm, b], (214, 243, 255)),
        ([tm, tr, b], (147, 218, 255)),
        ([tr, r, b], (86, 184, 240)),
        ([l, a, foot], (70, 168, 232)),
        ([a, b, foot], (118, 205, 252)),
        ([b, r, foot], (43, 134, 205)),
    ] {
        let first = mesh.vertices.len() as u32;
        for point in points {
            mesh.colored_vertex(point, Color32::from_rgb(rgb.0, rgb.1, rgb.2));
        }
        mesh.add_triangle(first, first + 1, first + 2);
    }
    p.add(mesh);
    // A mesh has no antialiasing: this outline is what makes the edge smooth.
    p.add(Shape::closed_line(
        vec![tl, tr, r, foot, l],
        egui::Stroke::new((side / 18.0).max(0.8), Color32::from_rgb(150, 218, 252)),
    ));
}

pub(super) fn texture(p: &Painter, rect: Rect, radius: f32, t: &egui::TextureHandle) {
    p.add(
        egui::epaint::RectShape::filled(rect, radius, WHITE)
            .with_texture(t.id(), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))),
    );
}

/// TikTok's picture of the gift, or a diamond until it is here.
pub(super) fn gift_picture(
    p: &Painter,
    pictures: &Pictures,
    gift: &GiftInfo,
    centre: Pos2,
    side: f32,
) {
    let large = side * p.ctx().pixels_per_point() > PICTURE_PX as f32 * 1.1;
    if let Some(t) = pictures.show(&gift.image_url, large) {
        let size = t.resolution_vec2();
        let fit = size * (side / size.x.max(size.y).max(1.0));
        texture(p, Rect::from_center_size(centre, fit), 0.0, &t);
        return;
    }
    if side < 70.0 {
        p.circle_filled(centre, side * 0.46, Color32::from_rgb(74, 61, 27));
    }
    gem(p, centre, side * 0.52);
}

/// A viewer's profile picture, or their initial on their own colour until it is here.
pub(super) fn avatar(
    p: &Painter,
    look: &Look,
    pictures: &Pictures,
    viewer: &Viewer,
    centre: Pos2,
    side: f32,
) {
    if let Some(t) = pictures.show(&viewer.avatar_url, false) {
        let rect = Rect::from_center_size(centre, Vec2::splat(side));
        return texture(p, rect, side / 2.0, &t);
    }
    let ink = name_color(viewer.id);
    p.circle_filled(
        centre,
        side / 2.0,
        mix(ink, Color32::from_rgb(20, 21, 27), 0.62),
    );
    let letter: String = viewer
        .display()
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    p.text(
        centre,
        Align2::CENTER_CENTER,
        letter,
        look.strong(side * 0.44),
        mix(ink, WHITE, 0.45),
    );
}

/// A small coloured word; returns how wide it is. `at` is its left edge, on the text's middle.
pub(super) fn badge(
    p: &Painter,
    look: &Look,
    at: Pos2,
    k: f32,
    word: &str,
    fill: Color32,
    ink: Color32,
) -> f32 {
    let g = p.layout_no_wrap(word.to_owned(), look.strong(12.0 * k), ink);
    let size = g.size() + vec2(13.0, 2.0) * k;
    let rect = Rect::from_min_size(at - vec2(0.0, size.y / 2.0), size);
    p.rect_filled(rect, 6.0 * k, fill);
    p.galley(rect.center() - g.size() / 2.0, g, ink);
    size.x
}

/// "2 Galaxies", "a Rose": the gift and how many, as you would say it.
pub(super) fn say_gift(gift: &GiftInfo, count: u32) -> String {
    let name = if gift.name.trim().is_empty() {
        "gift"
    } else {
        gift.name.trim()
    };
    let lower = name.to_lowercase();
    let vowel = |c: Option<char>| c.is_some_and(|c| "aeiou".contains(c));
    let many = lower.ends_with('s') && !lower.ends_with("ss");
    if count <= 1 {
        return match (many, vowel(lower.chars().next())) {
            (true, _) => name.to_owned(),
            (_, true) => format!("an {name}"),
            _ => format!("a {name}"),
        };
    }
    let count = group(u64::from(count));
    let mut end = lower.chars().rev();
    let (last, before) = (end.next(), end.next());
    if many || !last.is_some_and(|c| c.is_ascii_alphabetic()) {
        format!("{count} {name}")
    } else if last == Some('y') && !vowel(before) {
        format!("{count} {}ies", &name[..name.len() - 1])
    } else if ["ss", "x", "ch", "sh"].iter().any(|e| lower.ends_with(e)) {
        format!("{count} {name}es")
    } else {
        format!("{count} {name}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gifts_are_said_the_way_people_say_them() {
        let say = |name: &str, n| {
            let gift = GiftInfo {
                name: name.into(),
                ..Default::default()
            };
            say_gift(&gift, n)
        };
        assert_eq!(say("Rose", 1), "a Rose");
        assert_eq!(say("Ice Cream", 1), "an Ice Cream");
        assert_eq!(say("Galaxy", 2), "2 Galaxies");
        assert_eq!(say("Hand Hearts", 1), "Hand Hearts");
        assert_eq!(say("Hand Hearts", 3), "3 Hand Hearts");
        assert_eq!(say("Lightning Watch", 1200), "1,200 Lightning Watches");
        assert_eq!(say("Monkey", 2), "2 Monkeys");
        assert_eq!(say("", 1), "a gift");
        assert_eq!(say("你好", 2), "2 你好");
    }

    #[test]
    fn a_spring_arrives_and_then_rests() {
        let mut s = Spring::default();
        let mut m = Motion {
            dt: 1.0 / 60.0,
            animate: true,
            moving: false,
        };
        assert_eq!(
            s.go(100.0, 9.0, &mut m),
            100.0,
            "the first place is just there"
        );
        for _ in 0..300 {
            let x = s.go(0.0, 9.0, &mut m);
            assert!((-0.01..=100.0).contains(&x));
        }
        m.moving = false;
        assert_eq!(s.go(0.0, 9.0, &mut m), 0.0);
        assert!(!m.moving);
        m.animate = false;
        assert_eq!(s.go(5.0, 9.0, &mut m), 5.0);
    }
}
