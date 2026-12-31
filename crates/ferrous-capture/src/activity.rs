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
    /// Source is shown and its audio is wanted.
    pub const VISIBLE: Self = Self {
        video: true,
        audio: true,
    };
    /// Source is hidden but its audio is wanted.
    pub const AUDIO_ONLY: Self = Self {
        video: false,
        audio: true,
    };
    /// Source is neither shown nor heard.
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
    /// Creates a gate that wants both video and audio.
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

    /// Whether video is currently wanted.
    #[inline]
    pub fn video(&self) -> bool {
        self.video.load(Ordering::Relaxed)
    }

    /// Whether audio is currently wanted.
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

    use ferrous_core::VideoFrame;

    /// The target behaviour in one place: a hidden source's video work stops, an audio-monitored one
    /// keeps audio while its video stops, and a re-show resumes promptly. The counters model a
    /// capture thread's per-tick copies and audio callbacks; the gate is the same object the DXGI,
    /// WGC, camera and media paths use.
    ///
    /// It also carries the CPU read-back pool (AUDIT-SUMMARY #25b): the worker owns the same
    /// [`crate::pool::CpuPool`] the DXGI and WGC read-backs use, fills it the way a producing source
    /// does, and hands its spares back on the 1 s idle edge. The resume must reuse the kept picture
    /// (no allocation) and continue with the next frame (no restart, no lost picture).
    #[test]
    fn hidden_source_stops_video_while_audio_only_keeps_audio() {
        /// 4x4 BGRA: one picture, the same shape (not size) the real pools hold.
        const PICTURE: usize = 64;
        let gate = Arc::new(ActivityGate::new());
        let copies = Arc::new(AtomicU64::new(0));
        let audio = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        // The pool's state as the worker leaves it: pictures held, pictures handed back on the idle
        // edge, and whether the frame right after a resume had to allocate.
        let pool_pictures = Arc::new(AtomicU64::new(0));
        let pool_released = Arc::new(AtomicU64::new(0));
        let resume_fresh = Arc::new(AtomicU64::new(0));
        let worker = {
            let (gate, copies, audio, stop) =
                (gate.clone(), copies.clone(), audio.clone(), stop.clone());
            let (pool_pictures, pool_released, resume_fresh) = (
                pool_pictures.clone(),
                pool_released.clone(),
                resume_fresh.clone(),
            );
            std::thread::spawn(move || {
                let mut pool = crate::pool::CpuPool::default();
                // The consumers a real source feeds (compositor, encoders, previews): they hold a few
                // pictures, which is why the pool's steady state is several buffers, not one.
                let mut held: std::collections::VecDeque<VideoFrame> = Default::default();
                let mut was_video = true;
                while !stop.load(Ordering::Relaxed) {
                    if gate.video() {
                        let resume = !was_video;
                        let (buf, fresh) = pool.take(PICTURE);
                        if resume {
                            resume_fresh.store(u64::from(fresh), Ordering::Relaxed);
                        }
                        let frame = VideoFrame::new(4, 4, buf);
                        pool.track(&frame);
                        held.push_back(frame);
                        if held.len() > 5 {
                            held.pop_front();
                        }
                        copies.fetch_add(1, Ordering::Relaxed);
                    } else {
                        // A hidden source's picture slot is cleared (`set_activity`) and the pool
                        // gives its spares back once nothing has read a picture for a second.
                        held.clear();
                        if let Some((pictures, _)) = pool.trim_if_idle(Instant::now()) {
                            pool_released.fetch_add(pictures as u64, Ordering::Relaxed);
                        }
                    }
                    if gate.audio() {
                        audio.fetch_add(1, Ordering::Relaxed);
                    }
                    pool_pictures.store(pool.retained_pictures() as u64, Ordering::Relaxed);
                    was_video = gate.video();
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };

        // Visible: both run.
        std::thread::sleep(Duration::from_millis(40));
        let visible_copies = copies.load(Ordering::Relaxed);
        assert!(visible_copies > 0, "video runs while visible");
        let pool_before = pool_pictures.load(Ordering::Relaxed);
        assert!(
            pool_before > 1,
            "a producing source's pool holds several pictures ({pool_before})"
        );

        // Hidden but audio-monitored: video stops, audio keeps going.
        gate.set(SourceActivity::AUDIO_ONLY);
        std::thread::sleep(Duration::from_millis(30));
        let copies_at_hide = copies.load(Ordering::Relaxed);
        let audio_at_hide = audio.load(Ordering::Relaxed);
        let pool_at_hide = pool_pictures.load(Ordering::Relaxed);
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
        // Still inside the 1 s edge: nothing has been handed back yet.
        assert_eq!(pool_released.load(Ordering::Relaxed), 0);
        assert_eq!(pool_pictures.load(Ordering::Relaxed), pool_at_hide);

        // Past the edge: every spare picture is handed back and one is kept.
        std::thread::sleep(Duration::from_millis(1_150));
        let released = pool_released.load(Ordering::Relaxed);
        assert_eq!(
            released,
            pool_at_hide - 1,
            "every spare picture goes back, the working set stays"
        );
        assert_eq!(
            pool_pictures.load(Ordering::Relaxed),
            1,
            "an idle source holds one picture, not a pool of them"
        );

        // Re-show: video resumes promptly, reusing the kept picture (no allocation) and continuing
        // the same frame sequence (no restart, no lost picture).
        let started = Instant::now();
        gate.set(SourceActivity::VISIBLE);
        while copies.load(Ordering::Relaxed) == copies_after {
            assert!(
                started.elapsed() < Duration::from_millis(250),
                "video did not resume within 250 ms"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            resume_fresh.load(Ordering::Relaxed),
            0,
            "the first frame after the trim must reuse the kept picture, not allocate"
        );
        assert!(
            copies.load(Ordering::Relaxed) > copies_after,
            "the resume delivers the next frame: none was dropped while idle"
        );
        println!(
            "activity gate: {visible_copies} copies before hide, {copies_after} after 40 ms hidden, \
             resumed in {:?}; audio ticks {audio_at_hide} -> {audio_after}; pool {pool_before} -> 1 \
             pictures ({released} released)",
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
