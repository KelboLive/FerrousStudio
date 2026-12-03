//! Explicit keyframe requests for running outputs.
//!
//! # Per-path mechanism
//!
//! * **Zero-copy / NVENC (`start_encoded*`)**: the compressed packets come from Ferrous's own
//!   encoder, which already has a force-keyframe control (`GpuEncoder::force_keyframe`,
//!   `ConsumerHub::request_keyframe`). The output cannot name that crate without a dependency
//!   cycle, so it stores a [`KeyframeControl`] callback supplied by the caller and calls it when
//!   [`crate::Output::request_keyframe`] is used. This forwards to the encoder's existing
//!   `NV_ENC_PIC_FLAG_FORCEIDR` path; the next encoded picture is an IDR.
//!
//! * **FFmpeg process (`Output::start`)**: there is **no reliable runtime keyframe control**.
//!   FFmpeg parses `-force_key_frames` once at startup, and its interactive `k` command only
//!   works on a terminal stdin. Here stdin is the raw video pipe and `-nostdin` is set, so `k`
//!   is neither available nor documented as a pipe command. A separate control pipe is not
//!   supported by the muxer/encoder. The output therefore reports
//!   [`KeyframeOutcome::RestartRequired`] instead of pretending: the caller should restart the
//!   FFmpeg process (a fresh encoder emits an IDR) or roll/cut a segment. Replay already asks
//!   FFmpeg for a keyframe on every segment boundary at startup, but that cadence cannot be
//!   changed while the process runs.
//!
//! A restart is *not* the same as an in-place keyframe: it costs the output's queue and can
//! briefly interrupt the stream. This is why it is reported as a distinct outcome rather than
//! performed here (retry/backoff policy belongs to the engine, see B10/M3).

use std::sync::atomic::Ordering;
use std::sync::Arc;

use parking_lot::Mutex;

use crate::stats::OutputStats;

/// Makes the next encoded picture an IDR/keyframe.
///
/// Implemented by the engine for zero-copy outputs, usually as a closure over
/// `ferrous_nvenc::Session::force_keyframe` or `ConsumerHub::request_keyframe`. Blanket-implemented
/// for `Fn() + Send + Sync`, so tests can use a counter closure.
pub trait KeyframeControl: Send + Sync {
    fn request_keyframe(&self);
}

impl<F> KeyframeControl for F
where
    F: Fn() + Send + Sync,
{
    fn request_keyframe(&self) {
        self();
    }
}

/// What [`crate::Output::request_keyframe`] could do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyframeOutcome {
    /// Forwarded to the external encoder; the next picture should be an IDR/keyframe.
    Requested,
    /// This output has no in-place control (an FFmpeg process, or a compressed output whose
    /// encoder handle was not supplied). Restart the process/encoder or cut a segment.
    RestartRequired,
    /// The output is not running (stopped, failed, or never started).
    NotRunning,
}

/// Shared slot behind [`crate::Output::request_keyframe`].
pub(crate) struct KeyframeSlot {
    control: Mutex<Option<Arc<dyn KeyframeControl>>>,
    stats: Arc<OutputStats>,
    /// Compressed packets come from an external encoder; only then can a request be forwarded.
    encoded: bool,
}

impl KeyframeSlot {
    pub(crate) fn new(stats: Arc<OutputStats>, encoded: bool) -> Self {
        Self {
            control: Mutex::new(None),
            stats,
            encoded,
        }
    }

    /// Installs or replaces the external encoder's force-keyframe callback. Taking the lock only
    /// for the swap keeps the request path free to call back into the engine.
    pub(crate) fn set(&self, control: Arc<dyn KeyframeControl>) {
        *self.control.lock() = Some(control);
    }

    pub(crate) fn request(&self) -> KeyframeOutcome {
        self.stats.keyframe_requests.fetch_add(1, Ordering::Relaxed);
        if !self.stats.running.load(Ordering::Relaxed) {
            return KeyframeOutcome::NotRunning;
        }
        if !self.encoded {
            return KeyframeOutcome::RestartRequired;
        }
        // Clone the Arc and release the lock before invoking engine code: the callback may take
        // locks or even request another keyframe.
        let control = self.control.lock().clone();
        match control {
            Some(control) => {
                control.request_keyframe();
                self.stats
                    .keyframes_forwarded
                    .fetch_add(1, Ordering::Relaxed);
                KeyframeOutcome::Requested
            }
            None => KeyframeOutcome::RestartRequired,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn running_stats(running: bool) -> Arc<OutputStats> {
        let stats = Arc::new(OutputStats::default());
        stats.running.store(running, Ordering::Relaxed);
        stats
    }

    #[test]
    fn request_reaches_the_encoder() {
        let stats = running_stats(true);
        let slot = KeyframeSlot::new(stats.clone(), true);
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        slot.set(Arc::new(move || {
            h.fetch_add(1, Ordering::Relaxed);
        }));

        assert_eq!(slot.request(), KeyframeOutcome::Requested);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert_eq!(stats.keyframe_requests(), 1);
        assert_eq!(stats.keyframes_forwarded(), 1);

        assert_eq!(slot.request(), KeyframeOutcome::Requested);
        assert_eq!(hits.load(Ordering::Relaxed), 2);
        assert_eq!(stats.keyframes_forwarded(), 2);
    }

    #[test]
    fn stopped_output_never_calls_the_encoder() {
        let stats = running_stats(false);
        let slot = KeyframeSlot::new(stats.clone(), true);
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        slot.set(Arc::new(move || {
            h.fetch_add(1, Ordering::Relaxed);
        }));

        assert_eq!(slot.request(), KeyframeOutcome::NotRunning);
        assert_eq!(hits.load(Ordering::Relaxed), 0);
        assert_eq!(stats.keyframe_requests(), 1);
        assert_eq!(stats.keyframes_forwarded(), 0);
    }

    #[test]
    fn ffmpeg_process_output_reports_restart_required() {
        let stats = running_stats(true);
        let slot = KeyframeSlot::new(stats.clone(), false);
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        slot.set(Arc::new(move || {
            h.fetch_add(1, Ordering::Relaxed);
        }));

        assert_eq!(slot.request(), KeyframeOutcome::RestartRequired);
        assert_eq!(hits.load(Ordering::Relaxed), 0);
        assert_eq!(stats.keyframes_forwarded(), 0);
    }

    #[test]
    fn encoded_output_without_a_control_reports_restart_required() {
        let stats = running_stats(true);
        let slot = KeyframeSlot::new(stats, true);
        assert_eq!(slot.request(), KeyframeOutcome::RestartRequired);
    }
}
