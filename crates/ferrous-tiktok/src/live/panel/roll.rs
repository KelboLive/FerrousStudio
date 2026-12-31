//! A number whose digits change softly: the old digit fades out as it rises a little, and the new one
//! fades in below it. Only the digits that differ move, and none is ever cut off.

use egui::{Color32, FontId, Pos2, Vec2};

/// How long one change takes, in seconds.
const CHANGE: f32 = 0.35;
/// How far a digit travels while it fades, in font sizes.
const TRAVEL: f32 = 0.24;

#[derive(Clone, Copy, Debug)]
struct Digit {
    /// The digit going out (none for one the number has just grown) and the one coming in.
    from: Option<u32>,
    to: u32,
    /// What to change to afterwards, when the number moved again in the meantime.
    next: u32,
    /// 0 to 1; 1 is at rest.
    p: f32,
}

impl Digit {
    fn at_rest(n: u32) -> Self {
        Self {
            from: None,
            to: n,
            next: n,
            p: 1.0,
        }
    }
}

#[derive(Default)]
pub(super) struct Roll {
    text: String,
    /// One per digit of `text`, left to right.
    digits: Vec<Digit>,
}

impl Roll {
    /// Shows `text`. The first one, and every one without `animate`, is just there.
    pub(super) fn set(&mut self, text: &str, animate: bool) {
        if self.text == text {
            return;
        }
        let fresh = self.text.is_empty();
        let new: Vec<u32> = text.chars().filter_map(|c| c.to_digit(10)).collect();
        // Lined up from the right: 999 to 1,000 keeps its ones as ones.
        let old = std::mem::take(&mut self.digits);
        let n = new.len();
        self.digits = (0..n)
            .map(|i| {
                if fresh || !animate {
                    return Digit::at_rest(new[i]);
                }
                let Some(k) = old.len().checked_sub(n - i) else {
                    return Digit {
                        p: 0.0,
                        ..Digit::at_rest(new[i])
                    };
                };
                let mut d = old[k];
                d.next = new[i];
                d
            })
            .collect();
        self.text = text.to_owned();
    }

    /// Moves on by `dt` seconds. True while something is still moving.
    pub(super) fn tick(&mut self, dt: f32) -> bool {
        let mut moving = false;
        for d in &mut self.digits {
            if d.p >= 1.0 && d.next != d.to {
                *d = Digit {
                    from: Some(d.to),
                    to: d.next,
                    next: d.next,
                    p: 0.0,
                };
            }
            if d.p < 1.0 {
                d.p = (d.p + dt / CHANGE).min(1.0);
                moving |= d.p < 1.0 || d.next != d.to;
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
        // Every digit has the same room, so the number's width holds while it changes.
        let width = self.width(p, font);
        let top = at.y - p.fonts_mut(|fonts| fonts.row_height(font)) / 2.0;
        let cell = Self::digit_width(p, font);
        let travel = font.size * TRAVEL;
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
            let put = |n: u32, dy: f32, opacity: f32| {
                let mut soft = p.clone();
                soft.multiply_opacity(opacity);
                let g = p.layout_no_wrap(n.to_string(), font.clone(), ink);
                let left = (cell - g.size().x) / 2.0;
                soft.galley(Pos2::new(x, top) + Vec2::new(left, dy), g, ink);
            };
            let k = d.p * d.p * (3.0 - 2.0 * d.p);
            if k < 1.0 {
                if let Some(from) = d.from {
                    put(from, -k * travel, (1.0 - k) * (1.0 - k));
                }
            }
            put(d.to, (1.0 - k) * travel, k);
            x += cell;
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

    fn shown(r: &Roll) -> Vec<u32> {
        r.digits.iter().map(|d| d.to).collect()
    }

    #[test]
    fn only_the_digits_that_change_move_and_they_end_on_the_number() {
        let mut r = Roll::default();
        r.set("2,340", true);
        assert_eq!(settle(&mut r), 0, "the first number is just there");
        r.set("3,340", true);
        assert!(r.tick(0.1));
        assert!(r.digits[0].p < 1.0 && r.digits[0].from == Some(2));
        assert!(r.digits[1..].iter().all(|d| d.p == 1.0));
        assert!((5..30).contains(&settle(&mut r)));
        assert_eq!(shown(&r), [3, 3, 4, 0]);
    }

    #[test]
    fn it_grows_and_loses_a_digit_on_the_left() {
        let mut r = Roll::default();
        r.set("998", true);
        r.set("1,002", true);
        assert!(r.digits[0].from.is_none() && r.digits[0].p == 0.0);
        settle(&mut r);
        assert_eq!(shown(&r), [1, 0, 0, 2]);
        r.set("997", true);
        settle(&mut r);
        assert_eq!(shown(&r), [9, 9, 7]);
    }

    #[test]
    fn a_change_on_the_way_waits_its_turn_and_the_last_one_wins() {
        let mut r = Roll::default();
        r.set("1", true);
        r.set("5", true);
        r.tick(0.1);
        let p = r.digits[0].p;
        r.set("7", true);
        r.set("8", true);
        assert_eq!((r.digits[0].to, r.digits[0].p), (5, p), "no jump");
        settle(&mut r);
        assert_eq!(shown(&r), [8]);
        r.set("3", false);
        assert_eq!((shown(&r), r.tick(0.1)), (vec![3], false));
    }

    #[test]
    fn one_very_late_frame_lands_on_the_number() {
        let mut r = Roll::default();
        r.set("0", true);
        r.set("9", true);
        assert!(!r.tick(5.0));
        assert_eq!(shown(&r), [9]);
    }
}
