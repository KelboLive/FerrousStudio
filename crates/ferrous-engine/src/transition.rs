//! When a program switch is a transition, and how far through it the frame clock is.
//!
//! The plan is deliberately a pure function of the collection transition and the render clock, so
//! the render loop, the FFI's pollable state and these tests agree on what "300 ms" means:
//!
//! * a cut is no transition: the old, single-compose path;
//! * a zero, missing or absurd duration is a cut too — never a mix;
//! * the length is a whole number of frames, `round(ms * fps / 1000).max(1)`. Dropped frames count,
//!   so it lasts as long as it was set to; a single stall skips at most a tenth of a second of it.
//!
//! Nothing here touches a GPU, an audio channel or a lock: the render loop calls it once when it
//! commits to a transition and once per frame for the progress.

use ferrous_core::scene::TransitionKind;
use ferrous_core::Transition;

/// The longest transition a collection may configure: ten minutes. The FFI refuses longer values
/// (`ferrous_transition_set_json`); a hand-edited collection is clamped here, so a typo can never
/// park the program on a mix that never ends.
pub const MAX_DURATION_MS: u32 = 600_000;

/// The number of rendered frames a transition lasts, or `None` when this switch is a cut.
///
/// `fps` is the render clock's target rate (`VideoSettings::fps`), the same clock
/// [`progress`] counts.
pub fn duration_frames(cfg: &Transition, fps: u32) -> Option<u32> {
    if cfg.kind == TransitionKind::Cut {
        return None;
    }
    let ms = cfg.duration_ms.min(MAX_DURATION_MS);
    if ms == 0 {
        return None;
    }
    let frames = (u64::from(ms) * u64::from(fps.max(1)) + 500) / 1000;
    Some(frames.clamp(1, u64::from(u32::MAX)) as u32)
}

/// Linear progress through a transition whose frame clock started `elapsed_frames` frames ago.
///
/// 1.0 means "finished": the caller draws the incoming scene alone from then on.
pub fn progress(elapsed_frames: u64, duration_frames: u32) -> f32 {
    (elapsed_frames as f32 / duration_frames.max(1) as f32).clamp(0.0, 1.0)
}

/// The stable name of a kind, for the state JSON and the perf log.
pub fn kind_name(kind: &TransitionKind) -> &'static str {
    match kind {
        TransitionKind::Cut => "cut",
        TransitionKind::Fade => "fade",
        TransitionKind::FadeToColor { .. } => "fade_to_color",
        TransitionKind::Swipe { .. } => "swipe",
        TransitionKind::Slide { .. } => "slide",
        TransitionKind::Stinger { .. } => "stinger",
        TransitionKind::Matte { .. } => "matte",
        TransitionKind::Luma { .. } => "luma",
    }
}

/// One pollable reading of the render loop's transition, published once per frame.
///
/// Cheap to clone; the FFI serialises it as `ferrous_transition_state_json`. The reserved
/// `FERROUS_EV_TRANSITION_STARTED`/`_FINISHED` event codes are not emitted: mapping them lives in
/// `ferrous-ffi/src/events.rs`, which this lane does not own (see
/// `docs/archive/wip/ui-parity/TRANSITIONS-GPU.md`).
#[derive(Clone, Debug, Default)]
pub struct TransitionStatus {
    pub active: bool,
    /// Index of the scene the transition came from (the previous program).
    pub from: usize,
    /// Index of the program scene it is going to.
    pub to: usize,
    pub kind: &'static str,
    pub duration_ms: u32,
    /// Frames drawn since the transition started.
    pub frame: u64,
    pub duration_frames: u32,
    pub progress: f32,
    /// Set when the transition was dropped instead of finishing: `"device-lost"`.
    pub aborted: Option<&'static str>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(kind: TransitionKind, duration_ms: u32) -> Transition {
        Transition {
            kind,
            duration_ms,
            volume: 1.0,
        }
    }

    #[test]
    fn cut_and_zero_duration_are_the_old_path() {
        assert_eq!(duration_frames(&t(TransitionKind::Cut, 300), 60), None);
        assert_eq!(duration_frames(&t(TransitionKind::Fade, 0), 60), None);
        // A fade with a real duration is the only case that gets a mix.
        assert!(duration_frames(&t(TransitionKind::Fade, 300), 60).is_some());
    }

    #[test]
    fn duration_is_round_of_a_whole_number_of_frames() {
        assert_eq!(
            duration_frames(&t(TransitionKind::Fade, 1000), 60),
            Some(60)
        );
        assert_eq!(
            duration_frames(&t(TransitionKind::Fade, 1000), 30),
            Some(30)
        );
        assert_eq!(duration_frames(&t(TransitionKind::Fade, 300), 60), Some(18));
        assert_eq!(duration_frames(&t(TransitionKind::Fade, 150), 60), Some(9));
        // Shorter than half a frame still gets one frame, never zero.
        assert_eq!(duration_frames(&t(TransitionKind::Fade, 1), 60), Some(1));
        assert_eq!(duration_frames(&t(TransitionKind::Fade, 1), 1), Some(1));
    }

    #[test]
    fn an_absurd_duration_is_clamped_not_a_permanent_mix() {
        let plan = duration_frames(&t(TransitionKind::Fade, u32::MAX), 60);
        assert_eq!(plan, Some(MAX_DURATION_MS * 60 / 1000));
    }

    #[test]
    fn progress_is_the_frame_clock() {
        assert_eq!(progress(0, 60), 0.0);
        assert_eq!(progress(30, 60), 0.5);
        assert_eq!(progress(60, 60), 1.0);
        // Past the end is still finished, never > 1.
        assert_eq!(progress(75, 60), 1.0);
        // A zero-frame plan cannot happen (duration_frames returns None), but clamp safely.
        assert_eq!(progress(0, 0), 0.0);
    }

    #[test]
    fn every_kind_has_a_stable_name() {
        assert_eq!(kind_name(&TransitionKind::Cut), "cut");
        assert_eq!(kind_name(&TransitionKind::Fade), "fade");
        assert_eq!(
            kind_name(&TransitionKind::FadeToColor {
                bgra: [0, 0, 0, 255]
            }),
            "fade_to_color"
        );
        assert_eq!(
            kind_name(&TransitionKind::Stinger {
                path: "x.webm".into(),
                cut_point_ms: 100
            }),
            "stinger"
        );
    }
}
