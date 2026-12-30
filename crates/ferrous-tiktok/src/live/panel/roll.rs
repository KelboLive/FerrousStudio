//! A number whose digits roll to their new value, each on its own spring: only the digits that
//! change move, they start and stop softly, and a change that lands while they are moving carries on
//! from where they are.

use egui::{Color32, FontId, Pos2, Rect, Vec2};

/// How quickly a digit settles (per second). About a second for one step.
const PACE: f32 = 6.2;
/// Each digit starts a little after the one to its right.
const STAGGER: f32 = 0.045;

#[derive(Clone, Copy, Debug, Default)]
struct Digit {
    /// Position on an endless 0 to 9 strip, its speed, and where it is going.
    x: f32,
    v: f32,
    to: f32,
    wait: f32,
}

#[derive(Default)]
pub(super) struct Roll {
    value: u64,
    text: String,
    /// One per digit of `text`, left to right.
    digits: Vec<Digit>,
}

impl Roll {
    /// Shows `value`, written as `text`. The first value, and every one without `animate`, is just
    /// there.
    pub(super) fn set(&mut self, value: u64, text: &str, animate: bool) {
        if self.text == text {
            return;
        }
        let fresh = self.text.is_empty();
        let up = value >= self.value;
        let new: Vec<f32> = text
            .chars()
            .filter_map(|c| c.to_digit(10))
            .map(|d| d as f32)
            .collect();
        // Lined up from the right: 999 to 1,000 keeps its ones as ones.
        let old = std::mem::take(&mut self.digits);
        let n = new.len();
        self.digits = (0..n)
            .map(|i| {
                let from_right = n - 1 - i;
                let mut d = old
                    .len()
                    .checked_sub(from_right + 1)
                    .map_or(Digit::default(), |k| old[k]);
                if fresh || !animate {
                    return Digit {
                        x: new[i],
                        to: new[i],
                        ..Digit::default()
                    };
                }
                let mut step = new[i] - d.to.rem_euclid(10.0).round() % 10.0;
                if up && step < 0.0 {
                    step += 10.0;
                } else if !up && step > 0.0 {
                    step -= 10.0;
                }
                if step != 0.0 {
                    if d.x == d.to {
                        d.wait = from_right as f32 * STAGGER;
                    }
                    d.to += step;
                }
                d
            })
            .collect();
        self.value = value;
        self.text = text.to_owned();
    }

    /// Moves on by `dt` seconds. True while something is still moving.
    pub(super) fn tick(&mut self, dt: f32) -> bool {
        let mut moving = false;
        for d in &mut self.digits {
            if d.x == d.to {
                continue;
            }
            moving = true;
            let mut dt = dt;
            if d.wait > 0.0 {
                d.wait -= dt;
                if d.wait > 0.0 {
                    continue;
                }
                dt = -d.wait;
                d.wait = 0.0;
            }
            // Critically damped, solved exactly: a late frame cannot make it overshoot.
            let from = d.x - d.to;
            let k = (d.v + PACE * from) * dt;
            let fade = (-PACE * dt).exp();
            d.x = d.to + (from + k) * fade;
            d.v = (d.v - PACE * k) * fade;
            if (d.x - d.to).abs() < 0.002 && d.v.abs() < 0.02 {
                // Back near zero, so a long LIVE never runs out of precision.
                d.to = d.to.rem_euclid(10.0);
                d.x = d.to;
                d.v = 0.0;
            }
        }
        moving
    }

    fn digit_width(p: &egui::Painter, font: &FontId) -> f32 {
        p.fonts_mut(|fonts| {
            ('0'..='9')
                .map(|c| fonts.glyph_width(font, c))
                .fold(0.0_f32, f32::max)
        })
    }

    pub(super) fn width(&self, p: &egui::Painter, font: &FontId) -> f32 {
        let cell = Self::digit_width(p, font);
        self.text
            .chars()
            .map(|c| {
                if c.is_ascii_digit() {
                    cell
                } else {
                    p.layout_no_wrap(c.to_string(), font.clone(), Color32::WHITE)
                        .size()
                        .x
                }
            })
            .sum()
    }

    /// Paints with its left edge and the middle of its line at `at`; returns its width.
    pub(super) fn paint(&self, p: &egui::Painter, at: Pos2, font: &FontId, ink: Color32) -> f32 {
        // Stable cells in both resting and rolling states prevent proportional digits
        // from changing the measured width halfway through an animation.
        let width = self.width(p, font);
        let top = at.y - p.fonts_mut(|fonts| fonts.row_height(font)) / 2.0;
        let cell_width = Self::digit_width(p, font);
        // The strip's step: digits have no descenders, so they can pass closer than lines of text.
        let step = font.size * 1.02;
        let digit = |n: i32| p.layout_no_wrap(n.rem_euclid(10).to_string(), font.clone(), ink);
        let mut x = at.x;
        let mut next = self.digits.iter();
        for c in self.text.chars() {
            let Some(d) = c.is_ascii_digit().then(|| next.next()).flatten() else {
                let g = p.layout_no_wrap(c.to_string(), font.clone(), ink);
                let w = g.size().x;
                p.galley(Pos2::new(x, top), g, ink);
                x += w;
                continue;
            };
            let w = cell_width;
            if d.x == d.to {
                let g = digit(d.to as i32);
                p.galley(Pos2::new(x + (w - g.size().x) / 2.0, top), g, ink);
                x += w;
                continue;
            }
            let low = d.x.floor();
            let part = d.x - low;
            let cell = Rect::from_center_size(
                Pos2::new(x + w / 2.0, at.y),
                Vec2::new(w + 2.0, font.size * 0.98),
            );
            let clipped = p.with_clip_rect(cell.intersect(p.clip_rect()));
            for (n, dy) in [(low as i32, -part), (low as i32 + 1, 1.0 - part)] {
                // Fading as it leaves, so it is never cut off by the edge.
                let mut soft = clipped.clone();
                soft.multiply_opacity((1.0 - dy.abs()).clamp(0.0, 1.0).sqrt());
                let g = digit(n);
                soft.galley(
                    Pos2::new(x + (w - g.size().x) / 2.0, top + dy * step),
                    g,
                    ink,
                );
            }
            x += w;
        }
        width
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settle(r: &mut Roll) -> usize {
        (0..1000).take_while(|_| r.tick(1.0 / 60.0)).count()
    }

    fn shown(r: &Roll) -> Vec<f32> {
        r.digits.iter().map(|d| d.x).collect()
    }

    #[test]
    fn only_the_digits_that_change_move_and_they_end_on_the_number() {
        let mut r = Roll::default();
        r.set(2340, "2,340", true);
        assert_eq!(settle(&mut r), 0, "the first number is just there");
        r.set(3340, "3,340", true);
        r.tick(0.3);
        assert_eq!(shown(&r)[1..], [3.0, 4.0, 0.0]);
        assert!(shown(&r)[0] > 2.0 && shown(&r)[0] < 3.0);
        let frames = settle(&mut r);
        assert!((30..120).contains(&frames), "{frames} frames");
        assert_eq!(shown(&r), [3.0, 3.0, 4.0, 0.0]);
    }

    #[test]
    fn it_rolls_the_way_the_number_went_and_grows_a_digit() {
        let mut r = Roll::default();
        r.set(998, "998", true);
        r.set(1002, "1,002", true);
        // Upwards through nine and round, never back down.
        assert!(r.digits[3].to > 8.0 && r.digits[2].to > 9.0 - 0.1);
        settle(&mut r);
        assert_eq!(shown(&r), [1.0, 0.0, 0.0, 2.0]);
        r.set(997, "997", true);
        assert!(r.digits.iter().all(|d| d.to <= d.x));
        settle(&mut r);
        assert_eq!(shown(&r), [9.0, 9.0, 7.0]);
    }

    #[test]
    fn a_change_on_the_way_carries_on_and_no_animation_means_none() {
        let mut r = Roll::default();
        r.set(1, "1", true);
        r.set(5, "5", true);
        for _ in 0..10 {
            r.tick(1.0 / 60.0);
        }
        let (x, v) = (r.digits[0].x, r.digits[0].v);
        r.set(8, "8", true);
        assert_eq!((r.digits[0].x, r.digits[0].v), (x, v));
        settle(&mut r);
        assert_eq!(shown(&r), [8.0]);
        r.set(3, "3", false);
        assert_eq!((shown(&r), r.tick(0.1)), (vec![3.0], false));
    }

    #[test]
    fn one_very_late_frame_lands_without_overshooting() {
        let mut r = Roll::default();
        r.set(0, "0", true);
        r.set(9, "9", true);
        r.tick(0.1);
        r.tick(5.0);
        assert!(r.digits[0].x <= 9.0 && r.digits[0].x > 8.9);
    }
}
