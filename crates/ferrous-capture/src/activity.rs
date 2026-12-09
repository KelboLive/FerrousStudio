//! What the engine currently needs from a source, and the gate capture threads poll.
//!
//! A source can be running for three different reasons: it is **drawn** (on a canvas, a transition,
//! a multiview tile, a Link target or the filter A/B preview), it is **heard** (audio monitoring of
//! an off-canvas source), or it is merely **kept warm** (`keep_running`) so a re-show is instant.
//! Only the first needs video. A source that is only heard must keep its audio path and stop the
//! video path; a source that is only kept warm may stop both but must stay alive and resume fast.
//!
//! This is deliberately a small value type plus an atomic gate: the engine calls
//! [`crate::Source::set_activity`] on visibility changes (not per frame), and a capture thread
//! polls [`ActivityGate`] where it would otherwise acquire/copy. The gate never blocks a caller,
//! wakes a waiting capture thread, and counts video resumes so a source can reset its "first frame
//! after a gap" rule.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

/// The engine's current demand on a source.
///
/// * [`SourceActivity::VISIBLE`] - the picture is being presented; video and audio may run.
/// * [`SourceActivity::AUDIO_ONLY`] - hidden but audio-monitored; audio must keep flowing, video
///   may stop.
/// * [`SourceActivity::HIDDEN`] - hidden and neither drawn nor heard: video and audio may stop, but
///   the source stays alive while `keep_running` or the engine's idle grace holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceActivity {
    /// The engine is presenting this source's picture somewhere.
    pub video: bool,
    /// The engine needs this source's audio (visible, or an audio-monitored hidden source).
    pub audio: bool,
}

impl SourceActivity {
    pub const VISIBLE: Self = Self {
        video: true,
        audio: true,
    };
    pub const AUDIO_ONLY: Self = Self {
        video: false,
        audio: true,
    };
    pub const HIDDEN: Self = Self {
        video: false,
        audio: false,
    };
}

impl Default for SourceActivity {
    fn default() -> Self {
        Self::VISIBLE
    }
}

/// The atomic form of [`SourceActivity`] shared with a source's capture/playback thread.
///
/// `set` is called from the engine's render side and only stores flags/notifies; it never waits.
/// `wait_for_video` is for capture threads that would otherwise poll: it sleeps until video is
/// wanted again (or the timeout), so a resumed source does not wait a whole scheduler tick.
#[derive(Debug)]
pub struct ActivityGate {
    video: AtomicBool,
    audio: AtomicBool,
    /// Incremented on every hidden -> visible video transition. A source that caches its first
    /// frame (or its serial) can compare it to know a new acquisition must be forced.
    resume: AtomicU64,
    lock: Mutex<()>,
    wake: Condvar,
}

impl ActivityGate {
    pub fn new() -> Self {
        Self {
            video: AtomicBool::new(true),
            audio: AtomicBool::new(true),
            resume: AtomicU64::new(0),
            lock: Mutex::new(()),
            wake: Condvar::new(),
        }
    }

    /// Applies the engine's demand. Idempotent; a video resume bumps [`Self::resume_generation`].
    pub fn set(&self, activity: SourceActivity) {
        let was_video = self.video.load(Ordering::Relaxed);
        let was_audio = self.audio.load(Ordering::Relaxed);
        if was_video == activity.video && was_audio == activity.audio {
            return;
        }
        self.video.store(activity.video, Ordering::Relaxed);
        self.audio.store(activity.audio, Ordering::Relaxed);
        if !was_video && activity.video {
            self.resume.fetch_add(1, Ordering::Relaxed);
        }
        self.wake.notify_all();
    }

    /// Whether the gate already holds this demand (lets a source skip side work on the periodic
    /// re-apply).
    #[inline]
    pub fn matches(&self, activity: SourceActivity) -> bool {
        self.video() == activity.video && self.audio() == activity.audio
    }

    #[inline]
    pub fn video(&self) -> bool {
        self.video.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn audio(&self) -> bool {
        self.audio.load(Ordering::Relaxed)
    }

    /// How many times video has gone from off to on. Zero until the first resume.
    #[inline]
    pub fn resume_generation(&self) -> u64 {
        self.resume.load(Ordering::Relaxed)
    }

    /// Waits until video is wanted or `timeout` passes. Capture threads only; the render side must
    /// never call this.
    pub fn wait_for_video(&self, timeout: Duration) {
        if self.video() {
            return;
        }
        let mut guard = self.lock.lock();
        while !self.video() {
            if self.wake.wait_for(&mut guard, timeout).timed_out() {
                break;
            }
        }
    }
}

impl Default for ActivityGate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Instant;

    /// The target behaviour in one place: a hidden source's video work stops, an audio-monitored one
    /// keeps audio while its video stops, and a re-show resumes promptly. The counters model a
    /// capture thread's per-tick copies and audio callbacks; the gate is the same object the DXGI,
    /// WGC, camera and media paths use.
    #[test]
    fn hidden_source_stops_video_while_audio_only_keeps_audio() {
        let gate = Arc::new(ActivityGate::new());
        let copies = Arc::new(AtomicU64::new(0));
        let audio = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (gate, copies, audio, stop) =
                (gate.clone(), copies.clone(), audio.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if gate.video() {
                        copies.fetch_add(1, Ordering::Relaxed);
                    }
                    if gate.audio() {
                        audio.fetch_add(1, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };

        // Visible: both run.
        std::thread::sleep(Duration::from_millis(40));
        let visible_copies = copies.load(Ordering::Relaxed);
        assert!(visible_copies > 0, "video runs while visible");

        // Hidden but audio-monitored: video stops, audio keeps going.
        gate.set(SourceActivity::AUDIO_ONLY);
        std::thread::sleep(Duration::from_millis(30));
        let copies_at_hide = copies.load(Ordering::Relaxed);
        let audio_at_hide = audio.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(40));
        let copies_after = copies.load(Ordering::Relaxed);
        let audio_after = audio.load(Ordering::Relaxed);
        assert_eq!(
            copies_at_hide, copies_after,
            "hidden video copies stop (was {copies_at_hide})"
        );
        assert!(
            audio_after > audio_at_hide,
            "audio-only source keeps audio ({audio_at_hide} -> {audio_after})"
        );

        // Re-show: video resumes promptly.
        let started = Instant::now();
        gate.set(SourceActivity::VISIBLE);
        while copies.load(Ordering::Relaxed) == copies_after {
            assert!(
                started.elapsed() < Duration::from_millis(250),
                "video did not resume within 250 ms"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        println!(
            "activity gate: {visible_copies} copies before hide, {copies_after} after 40 ms hidden, \
             resumed in {:?}; audio ticks {audio_at_hide} -> {audio_after}",
            started.elapsed()
        );

        // Hidden and unmonitored: both stop.
        gate.set(SourceActivity::HIDDEN);
        std::thread::sleep(Duration::from_millis(30));
        let copies_hidden = copies.load(Ordering::Relaxed);
        let audio_hidden = audio.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(copies.load(Ordering::Relaxed), copies_hidden);
        assert_eq!(audio.load(Ordering::Relaxed), audio_hidden);

        stop.store(true, Ordering::Relaxed);
        worker.join().expect("worker");
    }

    #[test]
    fn a_resume_bumps_the_generation_and_waiters_wake() {
        let gate = Arc::new(ActivityGate::new());
        // Start hidden, so the waiter actually waits.
        gate.set(SourceActivity::AUDIO_ONLY);
        let waiter = {
            let gate = gate.clone();
            std::thread::spawn(move || {
                let started = Instant::now();
                gate.wait_for_video(Duration::from_millis(500));
                started.elapsed()
            })
        };
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(gate.resume_generation(), 0);
        gate.set(SourceActivity::VISIBLE);
        assert_eq!(gate.resume_generation(), 1);
        let woke = waiter.join().expect("waiter");
        assert!(
            woke < Duration::from_millis(250),
            "wait_for_video woke in {woke:?}"
        );
    }
}
