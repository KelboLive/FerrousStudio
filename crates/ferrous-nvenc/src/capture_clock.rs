//! When each picture was taken, on the PC's clock.
//!
//! A packet leaves the encoder long after its picture was drawn (a quarter of a second with
//! look-ahead and B-frames). An output has to line its sound up with the picture, not with the
//! packet, so every packet carries the picture's own moment.
#![cfg_attr(not(windows), allow(dead_code))]

use std::time::{Duration, Instant};

/// Frame numbers come from the render clock, so one moment places every one of them. The earliest
/// fit wins: a picture can reach the encoder late, never before it was drawn.
pub(crate) struct CaptureClock {
    fps: u32,
    first: Option<(u64, Instant)>,
}

impl CaptureClock {
    pub(crate) fn new(fps: u32) -> Self {
        Self {
            fps: fps.max(1),
            first: None,
        }
    }

    fn span(&self, frames: u64) -> Duration {
        Duration::from_nanos(
            (u128::from(frames) * 1_000_000_000 / u128::from(self.fps)).min(u128::from(u64::MAX))
                as u64,
        )
    }

    /// Frame `pts` was handed to the encoder at `at`.
    pub(crate) fn submitted(&mut self, pts: u64, at: Instant) {
        let Some((first, base)) = self.first else {
            self.first = Some((pts, at));
            return;
        };
        if let Some(fit) = at.checked_sub(self.span(pts.saturating_sub(first))) {
            self.first = Some((first, base.min(fit)));
        }
    }

    /// When frame `pts` was taken. `None` before anything was submitted.
    pub(crate) fn taken(&self, pts: u64) -> Option<Instant> {
        let (first, base) = self.first?;
        base.checked_add(self.span(pts.saturating_sub(first)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_picture_does_not_move_the_clock_and_an_early_one_corrects_it() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let mut clock = CaptureClock::new(50);
        assert_eq!(clock.taken(7), None);
        // The first two were held up by a busy card; the third came on time.
        clock.submitted(100, t + ms(30));
        clock.submitted(101, t + ms(45));
        clock.submitted(102, t + ms(40));
        clock.submitted(103, t + ms(200));
        assert_eq!(clock.taken(100), Some(t));
        assert_eq!(clock.taken(150), Some(t + ms(1_000)));
    }

    #[test]
    fn a_day_of_frames_stays_exact() {
        let t = Instant::now();
        let mut clock = CaptureClock::new(60);
        clock.submitted(0, t);
        assert_eq!(
            clock.taken(60 * 86_400),
            Some(t + Duration::from_secs(86_400))
        );
    }
}
