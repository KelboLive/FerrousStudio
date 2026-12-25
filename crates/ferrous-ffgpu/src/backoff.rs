//! The helper-crash restart policy (`docs/archive/wip/ffmpeg-gpu/DESIGN.md`'s "Helper crash" row): the exact
//! same 0.5/1/2/4/8 s bounded backoff, 5-attempt budget, 30 s healthy-reset policy already measured
//! for the OBS plugin host (`docs/PLUGIN-ISOLATION.md`'s M1), reused rather than reinvented so a
//! second, slightly-different restart policy doesn't need its own separate review and measurement.
//!
//! Pure state machine: takes a monotonic `now` the caller supplies (so it's testable without real
//! sleeps or a wall clock dependency), decides the next state, and never sleeps or spawns anything
//! itself — that's `tools/ffdecode`'s client-side supervisor loop's job, not this crate's.

use std::time::Duration;

/// Backoff delays in order; `docs/PLUGIN-ISOLATION.md`'s M1 policy, unchanged.
const DELAYS: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];

/// How long a restarted helper must stay alive before the attempt counter resets to 0 (M1's policy).
const HEALTHY_RESET: Duration = Duration::from_secs(30);

/// What the caller should do right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Wait this long, then start the helper again.
    RestartAfter(Duration),
    /// The attempt budget is spent: fall back to the existing `ffsource.rs` CPU path for this source
    /// (`docs/archive/wip/ffmpeg-gpu/DESIGN.md`'s explicit choice — unlike a plugin host with no CPU
    /// equivalent, this source always has one, so it is not left in a `Failed` dead end the way M1's
    /// OBS host is).
    FallBackToCpu,
}

/// Tracks one source's helper-restart state across crashes.
#[derive(Debug, Default)]
pub struct RestartPolicy {
    attempt: usize,
    /// When the most recent helper was judged started/healthy, for the 30 s reset rule.
    started_at: Option<std::time::Instant>,
}

impl RestartPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    /// The helper crashed. `now` is the caller's monotonic clock reading at the moment of the crash;
    /// used only against [`Self::note_started`]'s stamp, never stored as a sleep target itself (the
    /// returned [`Action::RestartAfter`] duration is relative, same as M1's own implementation).
    pub fn on_crash(&mut self, now: std::time::Instant) -> Action {
        if let Some(started) = self.started_at {
            if now.duration_since(started) >= HEALTHY_RESET {
                self.attempt = 0;
            }
        }
        self.started_at = None;
        if self.attempt >= DELAYS.len() {
            return Action::FallBackToCpu;
        }
        let delay = DELAYS[self.attempt];
        self.attempt += 1;
        Action::RestartAfter(delay)
    }

    /// Call once the restarted helper has answered [`crate::protocol::Reply::Ready`] (or, in the
    /// absence of that yet, once its process handle reports alive) — the healthy-reset clock starts
    /// here, not at spawn time, matching M1's "reset after 30 s healthy" (healthy, not merely
    /// running).
    pub fn note_started(&mut self, now: std::time::Instant) {
        self.started_at = Some(now);
    }

    /// Attempts used so far (for a status/event message: "attempt N/5", matching M1's own wording).
    pub fn attempt(&self) -> usize {
        self.attempt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn five_attempts_then_falls_back_to_cpu() {
        let mut p = RestartPolicy::new();
        let t0 = Instant::now();
        let expect = [
            Duration::from_millis(500),
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
        ];
        for (i, d) in expect.iter().enumerate() {
            assert_eq!(p.on_crash(t0), Action::RestartAfter(*d), "attempt {i}");
        }
        assert_eq!(
            p.on_crash(t0),
            Action::FallBackToCpu,
            "the 6th crash exhausts the budget"
        );
        assert_eq!(p.attempt(), 5);
    }

    #[test]
    fn a_crash_right_after_a_restart_does_not_reset_the_budget() {
        let mut p = RestartPolicy::new();
        let t0 = Instant::now();
        assert_eq!(
            p.on_crash(t0),
            Action::RestartAfter(Duration::from_millis(500))
        );
        p.note_started(t0);
        // Crashes again 5 s later: well under the 30 s healthy-reset window.
        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(
            p.on_crash(t1),
            Action::RestartAfter(Duration::from_secs(1)),
            "no reset: too soon"
        );
    }

    #[test]
    fn thirty_seconds_healthy_resets_the_attempt_counter() {
        let mut p = RestartPolicy::new();
        let t0 = Instant::now();
        assert_eq!(
            p.on_crash(t0),
            Action::RestartAfter(Duration::from_millis(500))
        );
        p.note_started(t0);
        let t1 = t0 + Duration::from_secs(31);
        // Healthy for over 30 s: the next crash starts the ladder over at attempt 0's delay.
        assert_eq!(
            p.on_crash(t1),
            Action::RestartAfter(Duration::from_millis(500)),
            "reset after healthy run"
        );
        assert_eq!(p.attempt(), 1);
    }

    #[test]
    fn a_helper_that_never_reports_started_never_resets() {
        let mut p = RestartPolicy::new();
        let t0 = Instant::now();
        p.on_crash(t0); // no note_started call: the helper crashed before announcing itself ready
        let t1 = t0 + Duration::from_secs(100);
        assert_eq!(
            p.on_crash(t1),
            Action::RestartAfter(Duration::from_secs(1)),
            "never healthy, so the ladder keeps climbing regardless of wall-clock gap"
        );
    }
}
