//! Receive-path timing for Ferrous Link (B11 groundwork).
//!
//! Every stamp in this module is taken from one [`Clock`] owned by a link receiver: a monotonic
//! `Instant` epoch taken when the receiver starts. That makes the three receive-side stages directly
//! comparable:
//!
//! 1. **received** — the whole length-prefixed video message has been read off the socket,
//! 2. **decoded** — the decoder worker (or the stream decoder's picture read) has produced pixels,
//! 3. **displayed** — [`crate::receiver::Timeline`] first hands that picture to the consumer
//!    (`latest_frame` / `latest_nv12_frame`).
//!
//! Nothing here crosses the wire, so the wire protocol is unchanged.
//!
//! ## Clock domains (important for B11)
//!
//! Sender timestamps (`ts`) are wall-clock microseconds on the *sender's* machine. The receiver
//! keeps its own monotonic [`Clock`]; `receiver::Pacer` translates between the two with the smallest
//! transit time seen (plus the ping/PONG offset used by `ReceiverStats::latency_ms`). The new
//! receive/decode/display stamps deliberately use the receiver's monotonic clock only: subtracting a
//! sender stamp from one of them would mix domains and produce nonsense. If a wire timestamp is ever
//! needed, it must travel with a clock-domain marker (or be echoed back with the receive time) so
//! both sides can align; until then only local receive→decode→display is measured here.
//!
//! ## Assembling the end-to-end budget (engine side)
//!
//! Ferrous Link exposes, through [`crate::ReceiverStats`]:
//!
//! * `recv_to_decode_percentiles()` — socket read → pixels,
//! * `recv_to_display_percentiles()` — socket read → handed to the compositor/source consumer,
//! * `decode_to_display_percentiles()` — pixels → handed over.
//!
//! The engine already stamps its own stages (capture, compose, encode, mux/network send). To build
//! one B11 number, on a single machine or with synchronised clocks:
//!
//! 1. Start from the sender's capture timestamp (or the engine's frame serial/time).
//! 2. Add sender compose + encode + queue wait (engine/output budgets), ending at the sender's
//!    "bytes handed to the socket" stamp.
//! 3. The network leg is `receiver.received - sender.sent`, but the two clocks are different
//!    domains. Measure it once with the existing PING/PONG RTT (or a dedicated echo of `sent`) and
//!    use `min(receive-send)` over a window as the clock offset, the same trick `Pacer` uses.
//! 4. Add the receiver's local `recv_to_display` p50/p95 from this module.
//! 5. Add the consumer's own stages after `latest_frame`/`latest_nv12_frame` (upload/compose), then
//!    compare against the frame deadline.
//!
//! Keep p50 and p95 separate: the budget is a distribution, not an average. The rings below keep the
//! most recent [`WINDOW`] samples, so a long soak reports the steady state while a spike still shows
//! up in p95/max.
//!
//! ## Cost
//!
//! Recording is a fixed number of relaxed atomic increments/stores into stack-sized rings: no heap
//! allocation and no locking on the hot path. Sampling can be switched off with
//! `FERROUS_LINK_STATS=0` (or `ReceiverStats::set_timing_enabled(false)`); then the stamp calls return
//! immediately and no rings or new counters are touched. Reading percentiles copies at most
//! [`WINDOW`] `u64`s to the stack and sorts them, and only happens on the perf-log timer or when the
//! UI asks.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Samples kept for p50/p95. A power of two, so the ring index is a mask.
pub(crate) const WINDOW: usize = 512;

/// A frame is "late" at display when it missed its due time by more than this. It covers normal
/// scheduler jitter without hiding a frame that was actually held back.
pub(crate) const DISPLAY_LATE_US: u64 = 5_000;

/// One monotonic clock per receiver. All receive-path stamps use it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Clock {
    epoch: Instant,
}

impl Clock {
    pub(crate) fn new() -> Self {
        Self {
            epoch: Instant::now(),
        }
    }

    #[inline]
    pub(crate) fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros().min(u128::from(u64::MAX)) as u64
    }
}

/// Where a frame was in the receive path, stamped on the receiver's monotonic clock.
///
/// `seq` is filled in by [`crate::receiver::Timeline`] so repeated calls that hand the same picture
/// out again are not counted as new displays.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FrameStamp {
    /// Whole video message read off the socket (µs since the receiver clock's epoch).
    pub(crate) received_us: u64,
    /// Pixels available (µs since the receiver clock's epoch); 0 until decoded.
    pub(crate) decoded_us: u64,
    /// When the pacer wanted this picture shown (µs since the receiver clock's epoch).
    pub(crate) due_us: u64,
    /// The pacer's end-to-end *scheduled* latency for this picture (µs): sender dispatch stamp →
    /// its due time, measured with the PING/PONG clock offset. The consumer takes the picture on a
    /// later tick, so adding `displayed_us - due_us` in
    /// [`crate::ReceiverStats::record_displayed`] turns this into the real hand-off latency.
    /// 0 when the message carried no sender timestamp (the FFmpeg stream path, a corrupt repeat),
    /// where only the pacer age can be measured.
    pub(crate) sched_lat_us: u64,
    /// The pacer had to move the frame's due time forward because it arrived decoded after it.
    pub(crate) late: bool,
    /// Assigned by `Timeline`.
    pub(crate) seq: u64,
}

/// p50/p95 of the rolling window, plus its maximum and the lifetime sample count (microseconds).
///
/// `p50_us`/`p95_us`/`max_us` all describe the most recent 512 samples, i.e. the steady state, so a
/// one-off startup transient rolls out instead of poisoning the series forever. `samples` is how
/// many samples were recorded, so a report can say what its percentiles cover instead of implying a
/// 1 Hz series is a per-frame distribution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LatencySummary {
    pub p50_us: u64,
    pub p95_us: u64,
    pub max_us: u64,
    pub samples: u64,
}

/// Fixed-size rolling window of microsecond samples with p50/p95.
///
/// Writes are relaxed atomics, so the producer never blocks and never allocates. A sample may be
/// overwritten while another thread is reading percentiles; that is fine for a live measurement.
pub(crate) struct LatencyWindow {
    samples: [AtomicU64; WINDOW],
    head: AtomicU64,
    count: AtomicU64,
    total_us: AtomicU64,
    max_us: AtomicU64,
}

impl Default for LatencyWindow {
    fn default() -> Self {
        Self {
            samples: std::array::from_fn(|_| AtomicU64::new(0)),
            head: AtomicU64::new(0),
            count: AtomicU64::new(0),
            total_us: AtomicU64::new(0),
            max_us: AtomicU64::new(0),
        }
    }
}

impl LatencyWindow {
    /// Records one sample. Allocation-free and lock-free.
    #[inline]
    pub(crate) fn record(&self, us: u64) {
        self.count.fetch_add(1, Ordering::Relaxed);
        self.total_us.fetch_add(us, Ordering::Relaxed);
        self.max_us.fetch_max(us, Ordering::Relaxed);
        let head = self.head.fetch_add(1, Ordering::Relaxed) as usize;
        self.samples[head & (WINDOW - 1)].store(us, Ordering::Relaxed);
    }

    /// `(p50, p95)` over the most recent [`WINDOW`] samples, or `None` before the first sample.
    ///
    /// The samples are copied to a stack array (no heap) and sorted; call this from a timer/UI path,
    /// never per frame.
    pub(crate) fn percentiles(&self) -> Option<(u64, u64)> {
        let count = self.count.load(Ordering::Relaxed);
        if count == 0 {
            return None;
        }
        let n = count.min(WINDOW as u64) as usize;
        let mut samples = [0u64; WINDOW];
        for (i, sample) in samples.iter_mut().take(n).enumerate() {
            *sample = self.samples[i].load(Ordering::Relaxed);
        }
        let samples = &mut samples[..n];
        samples.sort_unstable();
        let at = |q: f64| samples[((n as f64 * q) as usize).min(n - 1)];
        Some((at(0.50), at(0.95)))
    }

    /// p50/p95/max of the rolling window plus the lifetime sample count, or `None` before the first
    /// sample. Same cost as [`LatencyWindow::percentiles`] (one stack copy; the max reuses the ring
    /// without a second sort): call it from a timer/UI path, never per frame.
    pub(crate) fn summary(&self) -> Option<LatencySummary> {
        let (p50_us, p95_us) = self.percentiles()?;
        let count = self.count.load(Ordering::Relaxed);
        let n = count.min(WINDOW as u64) as usize;
        let max_us = (0..n)
            .map(|i| self.samples[i].load(Ordering::Relaxed))
            .max()
            .unwrap_or(0);
        Some(LatencySummary {
            p50_us,
            p95_us,
            max_us,
            samples: count,
        })
    }

    #[cfg(test)]
    pub(crate) fn avg_us(&self) -> Option<u64> {
        let count = self.count.load(Ordering::Relaxed);
        (count > 0).then(|| self.total_us.load(Ordering::Relaxed) / count)
    }

    #[cfg(test)]
    pub(crate) fn max_us(&self) -> u64 {
        self.max_us.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_track_a_synthetic_ramp() {
        let w = LatencyWindow::default();
        assert_eq!(w.percentiles(), None);
        for us in 1..=100 {
            w.record(us);
        }
        assert_eq!(w.count(), 100);
        assert_eq!(w.max_us(), 100);
        assert_eq!(w.avg_us(), Some(50));
        let (p50, p95) = w.percentiles().unwrap();
        assert!((50..=51).contains(&p50), "p50 {p50}");
        assert!((95..=96).contains(&p95), "p95 {p95}");
    }

    #[test]
    fn rolling_window_wraps_and_keeps_the_newest_samples() {
        let w = LatencyWindow::default();
        for us in 0..(WINDOW as u64 * 2 + 7) {
            w.record(us);
        }
        assert_eq!(w.count(), WINDOW as u64 * 2 + 7);
        // Only the newest WINDOW samples remain in the ring.
        let (p50, p95) = w.percentiles().unwrap();
        assert!(p50 > 500, "p50 {p50} should come from the later half");
        assert!(p95 > 900, "p95 {p95}");
        assert_eq!(w.max_us(), WINDOW as u64 * 2 + 6);
    }

    #[test]
    fn summary_reports_the_window_max_and_the_lifetime_sample_count() {
        let w = LatencyWindow::default();
        assert_eq!(w.summary(), None);
        w.record(9_000);
        for _ in 0..10 {
            w.record(1_000);
        }
        let s = w.summary().unwrap();
        assert_eq!(s.p50_us, 1_000);
        // Nearest-rank p95 with 11 samples is the 11th value: the spike is still inside the
        // window, so p95 is the spike rather than the common value.
        assert_eq!(s.p95_us, 9_000, "p95 is the spike at 11 samples");
        assert_eq!(s.max_us, 9_000, "the spike is still inside the window");
        assert_eq!(s.samples, 11);
        // Far more than one window: the spike rolls out of the percentiles *and* the max, while the
        // sample count keeps counting.
        for _ in 0..(WINDOW as u64 * 2) {
            w.record(2_000);
        }
        let s = w.summary().unwrap();
        assert_eq!((s.p50_us, s.p95_us, s.max_us), (2_000, 2_000, 2_000));
        assert_eq!(s.samples, 11 + WINDOW as u64 * 2);
    }

    #[test]
    fn clock_is_monotonic_and_microseconds() {
        let c = Clock::new();
        let a = c.now_us();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let b = c.now_us();
        assert!(b >= a);
        assert!(b - a >= 1_000, "slept 2 ms, measured {} µs", b - a);
    }
}
