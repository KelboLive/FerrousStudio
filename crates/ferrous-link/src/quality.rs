//! Receive-side connection quality for Ferrous Link: *why* a link looks bad.
//!
//! [`crate::ReceiverStats`] already reports how long each receive stage took (see `timing.rs`). This
//! module answers the other half: frames that never arrived, frames that arrived too late to show,
//! and how unevenly they arrived. Everything is measured on the receiver from the sender's per-frame
//! timestamp and the local monotonic arrival stamp; the wire protocol is unchanged.
//!
//! ## Definitions
//!
//! A link carries one frame message per sender frame (`VIDEO` or `REPEAT`), stamped by the sender with
//! its dispatch time. The receiver knows the advertised frame rate
//! ([`QualityWindow::set_frame_rate`]), so the frame period `P = 1e6 / fps` µs is the expected spacing
//! between two frame slots.
//!
//! * **slot gap** — `round(Δts / P)` for consecutive frames in timestamp order. The sender's stamp is
//!   not perfectly periodic (thread scheduling), so a gap only counts from 1.5 P: this measurement
//!   resolves to half a frame. A jump above 1 s is a sender pause, not a hole: it starts a new
//!   segment and contributes neither loss nor jitter.
//! * **lost** — `slot gap - 1` slots that never arrived. Over TCP nothing is lost in transit: a lost
//!   slot is a frame the sender never sent (its encoder skipped it) or this receiver discarded
//!   (decode backlog full), plus real network loss in a future datagram transport. Frames merely
//!   delayed by TCP retransmission still arrive and show up as jitter, not loss.
//! * **reordered** — a frame whose sender timestamp is not newer than the newest one already seen.
//!   TCP preserves order, so on the current transport this counts a sender wall-clock step
//!   backwards (or a future transport that reorders). A reordered frame credits one of the missing
//!   slots it fills, so swapping two frames is not reported as loss.
//! * **late** — a picture that missed its slot: one the pacer had to show as soon as it was decoded
//!   because decode finished after its due time, or one the consumer took more than the link's own
//!   frame period plus 5 ms after its due time (`receiver.rs`'s `record_displayed`, AUDIT-LINK-FULL
//!   L5, fixed 2026-12-08). The old rule compared against a flat 5 ms, which is smaller than one
//!   60 Hz tick, so a healthy link read ~0.7; the poll phase no longer counts as lateness. Same rule,
//!   and the same event, as `frames_late`.
//! * **jitter** — for frames in timestamp order, `arrival spacing - slot gap * P`. `jitter_ms_p95` is
//!   the 95th percentile of the absolute deviation; `jitter_ms_std` is the standard deviation of the
//!   signed deviations. A constant network delay contributes nothing (it cancels between two
//!   frames); an alternating delay shows up at the size of the alternation.
//!
//! ## Window
//!
//! Each measurement keeps the last [`WINDOW`] = 300 frames (10 s at 30 fps, 5 s at 60 fps).
//! `window_ms` is the actual time span in the ring, so a UI can label it honestly rather than promise
//! 10 s at every frame rate. Rates are per mille of the frames in the window:
//! `loss_permille = lost / (received + lost)` and `late_permille = late / displayed`. The snapshot
//! also carries the denominator behind each number (`samples`, `displayed`, `decodes`): a rate with a
//! zero denominator means "no data", not "perfect".
//!
//! ## Cost
//!
//! One relaxed store and add per frame on the socket thread, plus two more atomic stores when a
//! picture is displayed or a decode completes. Fixed-size rings, no allocation, no locks. A snapshot
//! copies at most [`WINDOW`] values per ring and sorts them; call it from a timer/UI path.
//! `FERROUS_LINK_STATS=0` makes all of it a single relaxed load.
//!
//! The hardware `STREAM` codec carries transport chunks rather than frames, so it has no frame
//! cadence to compare: jitter/loss/reorder stay at zero there (`samples == 0`); only the decode
//! percentiles (and [`crate::ReceiverStats`]'s `frames_late`) are meaningful.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering};

use serde::Serialize;

/// Frames kept per window: 10 s at 30 fps, 5 s at 60 fps, 2.5 s at 120 fps.
pub(crate) const WINDOW: usize = 300;

/// A timestamp jump longer than this is a sender pause (scene switch, encoder restart), not loss.
const DISCONTINUITY_US: u64 = 1_000_000;

/// Decode samples are stored as `u32` µs; anything longer saturates (71 minutes).
const MAX_DECODE_US: u64 = u32::MAX as u64;

/// The sender timestamp moved by at least half a frame since the previous frame (jitter sample valid).
const F_JITTER: u8 = 1;
/// This frame's timestamp was not newer than the newest already seen.
const F_REORDER: u8 = 2;

/// One receiver's connection-quality snapshot, for the UI and the perf log.
///
/// All rates are per mille (‰) and all times are milliseconds. Every field is a measurement of the
/// last 300 frames; `samples == 0` means there is nothing to report yet, not a perfect link.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct LinkQuality {
    /// 95th percentile of the absolute deviation from the expected arrival spacing.
    pub jitter_ms_p95: f32,
    /// Standard deviation of the signed spacing deviation (a bursty link scores high here too).
    pub jitter_ms_std: f32,
    /// Missing frame slots per mille of `received + missing`.
    pub loss_permille: u32,
    /// Pictures handed over late per mille of the pictures handed over.
    pub late_permille: u32,
    /// Decode time (received → pixels) p50 over the last 300 decodes.
    pub decode_p50_ms: f32,
    /// Decode time p95.
    pub decode_p95_ms: f32,
    /// Decode time p99: the stall a p50/p95 pair hides.
    pub decode_p99_ms: f32,
    /// Frames that arrived with a timestamp older than one already seen.
    pub reordered: u64,
    /// The actual time span the window covers, in milliseconds.
    pub window_ms: f32,
    /// Received frames in the window (zero: no frame cadence on this link, e.g. a hardware stream).
    pub samples: u32,
    /// Pictures handed to the consumer in the window: the denominator of `late_permille`.
    pub displayed: u32,
    /// Decodes behind `decode_p50/95/99_ms`; zero means those are "no data", not "free".
    pub decodes: u32,
}

impl LinkQuality {
    /// One line for the perf log / stats dock.
    pub fn summary(&self) -> String {
        format!(
            "jitter p95 {:.2} ms (std {:.2}) | loss {}‰ late {}‰ reorder {} | decode p50 {:.2} / p95 {:.2} / p99 {:.2} ms | window {:.0} ms ({} frames, {} shown)",
            self.jitter_ms_p95,
            self.jitter_ms_std,
            self.loss_permille,
            self.late_permille,
            self.reordered,
            self.decode_p50_ms,
            self.decode_p95_ms,
            self.decode_p99_ms,
            self.window_ms,
            self.samples,
            self.displayed,
        )
    }
}

/// The counters behind [`LinkQuality`]: three fixed-size rings, each with its own producer.
///
/// One frame link has one socket thread (arrivals), one presenter/decoder thread (decode times) and
/// the consumer's render thread (display hand-offs), so each ring is written by one thread at a time
/// and read by the UI; relaxed atomics are enough for a live measurement. A snapshot can catch a ring
/// mid-write; that is acceptable for a number on a stats dock.
pub(crate) struct QualityWindow {
    /// Expected frame period, µs (from the advertised frame rate).
    period_us: AtomicU64,

    // Arrival ring: one entry per frame message (VIDEO or REPEAT) that carried a sender timestamp.
    arrival_head: AtomicU64,
    jitter_dev_us: [AtomicI64; WINDOW],
    lost_slots: [AtomicU32; WINDOW],
    arrived_us: [AtomicU64; WINDOW],
    arrival_flags: [AtomicU8; WINDOW],

    /// Newest sender timestamp / arrival time seen (the reference for the next frame).
    last_ts_us: AtomicU64,
    last_arrived_us: AtomicU64,
    have_last: AtomicBool,
    /// Where the most recent uncredited gap was recorded, so a reordered frame can fill it.
    gap_head: AtomicU64,
    gap_left: AtomicU32,

    // Present ring: one entry per picture handed to the consumer.
    present_head: AtomicU64,
    present_late: [AtomicU8; WINDOW],

    // Decode ring: one entry per completed decode, on any codec path.
    decode_head: AtomicU64,
    decode_us: [AtomicU32; WINDOW],
}

impl Default for QualityWindow {
    fn default() -> Self {
        Self {
            // 60 fps until a session says otherwise: only used before the first Hello.
            period_us: AtomicU64::new(1_000_000 / 60),
            arrival_head: AtomicU64::new(0),
            jitter_dev_us: std::array::from_fn(|_| AtomicI64::new(0)),
            lost_slots: std::array::from_fn(|_| AtomicU32::new(0)),
            arrived_us: std::array::from_fn(|_| AtomicU64::new(0)),
            arrival_flags: std::array::from_fn(|_| AtomicU8::new(0)),
            last_ts_us: AtomicU64::new(0),
            last_arrived_us: AtomicU64::new(0),
            have_last: AtomicBool::new(false),
            gap_head: AtomicU64::new(0),
            gap_left: AtomicU32::new(0),
            present_head: AtomicU64::new(0),
            present_late: std::array::from_fn(|_| AtomicU8::new(0)),
            decode_head: AtomicU64::new(0),
            decode_us: std::array::from_fn(|_| AtomicU32::new(0)),
        }
    }
}

impl QualityWindow {
    /// Sets the expected frame period from the link's advertised frame rate.
    pub(crate) fn set_frame_rate(&self, fps: u32) {
        self.period_us
            .store(1_000_000 / u64::from(fps.max(1)), Ordering::Relaxed);
    }

    /// Forgets every sample and the timestamp reference, keeping the frame rate.
    ///
    /// Not synchronized with the producers: a frame that arrives at the same moment may land in the
    /// new window. That is fine for a user-requested reset of a live measurement.
    pub(crate) fn reset(&self) {
        self.arrival_head.store(0, Ordering::Relaxed);
        self.present_head.store(0, Ordering::Relaxed);
        self.decode_head.store(0, Ordering::Relaxed);
        self.last_ts_us.store(0, Ordering::Relaxed);
        self.last_arrived_us.store(0, Ordering::Relaxed);
        self.have_last.store(false, Ordering::Relaxed);
        self.gap_head.store(0, Ordering::Relaxed);
        self.gap_left.store(0, Ordering::Relaxed);
    }

    /// One frame message reached the socket thread: `ts_us` is the sender's dispatch stamp (µs, its
    /// own wall clock), `arrived_us` the local monotonic stamp taken when the message was read.
    ///
    /// Frames whose timestamp is zero (a malformed or older message) are not frame slots and are
    /// ignored. Allocation-free and lock-free.
    pub(crate) fn record_arrival(&self, ts_us: u64, arrived_us: u64) {
        if ts_us == 0 {
            return;
        }
        let period = self.period_us.load(Ordering::Relaxed).max(1);
        let mut flags = 0u8;
        let mut dev_us = 0i64;
        let mut lost = 0u32;

        if !self.have_last.load(Ordering::Relaxed) {
            self.have_last.store(true, Ordering::Relaxed);
            self.last_ts_us.store(ts_us, Ordering::Relaxed);
            self.last_arrived_us.store(arrived_us, Ordering::Relaxed);
        } else {
            let prev_ts = self.last_ts_us.load(Ordering::Relaxed);
            let prev_arrived = self.last_arrived_us.load(Ordering::Relaxed);
            if ts_us <= prev_ts {
                // Older than something already seen: reorder (or a duplicate slot). It fills one of
                // the missing slots counted earlier, if any, so a swap is not reported as loss.
                flags |= F_REORDER;
                self.credit_gap();
            } else {
                let delta = ts_us - prev_ts;
                if delta > DISCONTINUITY_US {
                    // The sender paused (scene switch, encoder restart): a new segment, not loss.
                    self.gap_left.store(0, Ordering::Relaxed);
                } else {
                    // Round to the nearest slot; a gap of at least 1.5 periods is a missing frame.
                    let slots = ((delta + period / 2) / period).max(1);
                    lost = (slots - 1) as u32;
                    let expected = slots as i64 * period as i64;
                    dev_us = arrived_us as i64 - prev_arrived as i64 - expected;
                    flags |= F_JITTER;
                }
                self.last_ts_us.store(ts_us, Ordering::Relaxed);
                self.last_arrived_us.store(arrived_us, Ordering::Relaxed);
            }
        }

        let head = self.arrival_head.fetch_add(1, Ordering::Relaxed);
        let i = (head % WINDOW as u64) as usize;
        self.arrived_us[i].store(arrived_us, Ordering::Relaxed);
        self.jitter_dev_us[i].store(dev_us, Ordering::Relaxed);
        self.lost_slots[i].store(lost, Ordering::Relaxed);
        self.arrival_flags[i].store(flags, Ordering::Relaxed);
        if lost > 0 {
            self.gap_head.store(head, Ordering::Relaxed);
            self.gap_left.store(lost, Ordering::Relaxed);
        }
    }

    /// A reordered frame fills one of the missing slots recorded at `gap_head`.
    ///
    /// Runs on the arrival (socket) thread, so the load-modify-store races only with the snapshot
    /// reader. The slot may already have rolled out of the window; `gap_head` is then stale and the
    /// credit is skipped rather than applied to a newer sample.
    fn credit_gap(&self) {
        loop {
            let left = self.gap_left.load(Ordering::Relaxed);
            if left == 0 {
                return;
            }
            if self
                .gap_left
                .compare_exchange_weak(left, left - 1, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
            {
                continue;
            }
            let gap_head = self.gap_head.load(Ordering::Relaxed);
            // The write for the current arrival has not happened yet, so `head == gap_head + WINDOW`
            // still has the old sample in the slot; anything beyond that has overwritten it.
            if self.arrival_head.load(Ordering::Relaxed) > gap_head + WINDOW as u64 {
                return;
            }
            let i = (gap_head % WINDOW as u64) as usize;
            let _ = self.lost_slots[i].try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                Some(v.saturating_sub(1))
            });
            return;
        }
    }

    /// A picture was handed to the consumer; `late` is the same flag `frames_late` counts.
    pub(crate) fn record_presented(&self, late: bool) {
        let head = self.present_head.fetch_add(1, Ordering::Relaxed);
        let i = (head % WINDOW as u64) as usize;
        self.present_late[i].store(u8::from(late), Ordering::Relaxed);
    }

    /// One decode finished, `us` after its frame was received.
    pub(crate) fn record_decode(&self, us: u64) {
        let head = self.decode_head.fetch_add(1, Ordering::Relaxed);
        let i = (head % WINDOW as u64) as usize;
        self.decode_us[i].store(us.min(MAX_DECODE_US) as u32, Ordering::Relaxed);
    }

    /// The current window as a [`LinkQuality`]. Copies at most [`WINDOW`] values per ring to the
    /// stack and sorts them; call from a timer/UI path, not per frame.
    pub(crate) fn snapshot(&self) -> LinkQuality {
        let mut q = LinkQuality::default();
        let n = self.arrival_head.load(Ordering::Relaxed).min(WINDOW as u64) as usize;
        q.samples = n as u32;
        if n > 0 {
            let mut jitter_abs = [0u64; WINDOW];
            let mut jitter_n = 0usize;
            let mut sum = 0i64;
            let mut sum_sq = 0i128;
            let mut lost = 0u64;
            let mut reordered = 0u64;
            let mut first = u64::MAX;
            let mut last = 0u64;
            for i in 0..n {
                let flags = self.arrival_flags[i].load(Ordering::Relaxed);
                lost += u64::from(self.lost_slots[i].load(Ordering::Relaxed));
                if flags & F_REORDER != 0 {
                    reordered += 1;
                }
                if flags & F_JITTER != 0 {
                    let dev = self.jitter_dev_us[i].load(Ordering::Relaxed);
                    jitter_abs[jitter_n] = dev.unsigned_abs();
                    jitter_n += 1;
                    sum += dev;
                    sum_sq += i128::from(dev) * i128::from(dev);
                }
                let arrived = self.arrived_us[i].load(Ordering::Relaxed);
                first = first.min(arrived);
                last = last.max(arrived);
            }
            q.reordered = reordered;
            q.window_ms = last.saturating_sub(first) as f32 / 1000.0;
            if jitter_n > 0 {
                let jitter_abs = &mut jitter_abs[..jitter_n];
                jitter_abs.sort_unstable();
                q.jitter_ms_p95 = percentile(jitter_abs, 0.95) as f32 / 1000.0;
                let n = jitter_n as f64;
                let mean = sum as f64 / n;
                let variance = (sum_sq as f64 / n) - mean * mean;
                q.jitter_ms_std = variance.max(0.0).sqrt() as f32 / 1000.0;
            }
            let received = n as u64;
            let total = received + lost;
            q.loss_permille = ((lost * 1000 + total / 2) / total) as u32;
        }

        let handled = self.present_head.load(Ordering::Relaxed).min(WINDOW as u64) as usize;
        q.displayed = handled as u32;
        if handled > 0 {
            let late = self.present_late[..handled]
                .iter()
                .filter(|l| l.load(Ordering::Relaxed) != 0)
                .count() as u64;
            q.late_permille = ((late * 1000 + handled as u64 / 2) / handled as u64) as u32;
        }

        let decodes = self.decode_head.load(Ordering::Relaxed).min(WINDOW as u64) as usize;
        q.decodes = decodes as u32;
        if decodes > 0 {
            let mut us = [0u32; WINDOW];
            for (dst, src) in us.iter_mut().zip(&self.decode_us[..decodes]) {
                *dst = src.load(Ordering::Relaxed);
            }
            let us = &mut us[..decodes];
            us.sort_unstable();
            q.decode_p50_ms = percentile(us, 0.50) as f32 / 1000.0;
            q.decode_p95_ms = percentile(us, 0.95) as f32 / 1000.0;
            q.decode_p99_ms = percentile(us, 0.99) as f32 / 1000.0;
        }
        q
    }
}

/// Nearest-rank percentile of an ascending slice, using the same `n * q` rule as `timing.rs`.
fn percentile<T: Copy + Into<u64>>(sorted: &[T], q: f64) -> u64 {
    let at = ((sorted.len() as f64 * q) as usize).min(sorted.len() - 1);
    sorted[at].into()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FPS_60: u32 = 60;
    const P60: u64 = 1_000_000 / 60; // 16 666 µs
    const P100: u64 = 10_000; // 100 fps: round numbers for jitter tests
    const BASE: u64 = 5_000_000; // arbitrary sender clock

    fn window(fps: u32) -> QualityWindow {
        let q = QualityWindow::default();
        q.set_frame_rate(fps);
        q
    }

    fn args(snap: &LinkQuality) -> String {
        format!(
            "jitter p95 {} std {} loss {}‰ late {}‰ reorder {} window {} ms samples {}",
            snap.jitter_ms_p95,
            snap.jitter_ms_std,
            snap.loss_permille,
            snap.late_permille,
            snap.reordered,
            snap.window_ms,
            snap.samples
        )
    }

    #[test]
    fn a_perfect_stream_has_no_jitter_loss_or_reorder() {
        let q = window(FPS_60);
        let delay = 4_000_000; // a constant one-way delay: it must cancel out
        for i in 0..WINDOW as u64 {
            let ts = BASE + i * P60;
            q.record_arrival(ts, ts + delay);
        }
        let s = q.snapshot();
        assert_eq!(s.samples, WINDOW as u32);
        assert_eq!(s.jitter_ms_p95, 0.0, "{}", args(&s));
        assert_eq!(s.jitter_ms_std, 0.0, "{}", args(&s));
        assert_eq!(s.loss_permille, 0, "{}", args(&s));
        assert_eq!(s.late_permille, 0, "{}", args(&s));
        assert_eq!(s.reordered, 0, "{}", args(&s));
        // 299 intervals of 16.666 ms.
        let span = (WINDOW as f32 - 1.0) * P60 as f32 / 1000.0;
        assert!((s.window_ms - span).abs() < 1.0, "{} vs {span}", args(&s));
    }

    #[test]
    fn a_constant_delay_is_not_jitter_even_when_it_changes_between_streams() {
        // Two runs with very different constant delays must both report zero.
        for delay in [0u64, 250_000] {
            let q = window(FPS_60);
            for i in 0..120u64 {
                let ts = BASE + i * P60;
                q.record_arrival(ts, ts + delay + 7); // +7 µs of constant overhead
            }
            let s = q.snapshot();
            assert_eq!(s.jitter_ms_p95, 0.0, "delay {delay}: {}", args(&s));
            assert_eq!(s.jitter_ms_std, 0.0, "delay {delay}: {}", args(&s));
        }
    }

    #[test]
    fn alternating_delay_has_a_known_p95_and_std() {
        let q = window(100);
        // Arrival swings 2 ms early/late around the exact frame cadence.
        for i in 0..200u64 {
            let ts = BASE + i * P100;
            let delay = if i % 2 == 0 { 0 } else { 2_000 };
            q.record_arrival(ts, ts + delay);
        }
        let s = q.snapshot();
        assert_eq!(s.loss_permille, 0, "{}", args(&s));
        assert!(
            (s.jitter_ms_p95 - 2.0).abs() < 0.01,
            "p95 {} should be the 2 ms swing: {}",
            s.jitter_ms_p95,
            args(&s)
        );
        assert!(
            (s.jitter_ms_std - 2.0).abs() < 0.01,
            "std {} should be the 2 ms swing: {}",
            s.jitter_ms_std,
            args(&s)
        );
    }

    #[test]
    fn a_dropped_frame_counts_as_loss_not_reorder() {
        let q = window(100);
        for i in 0..10u64 {
            if i == 5 {
                continue; // its slot never arrives
            }
            let ts = BASE + i * P100;
            q.record_arrival(ts, ts + 1_000);
        }
        let s = q.snapshot();
        assert_eq!(s.samples, 9, "{}", args(&s));
        // Nine frames plus one missing slot: 1/10 of the slots in the window.
        assert_eq!(s.loss_permille, 100, "{}", args(&s));
        assert_eq!(s.reordered, 0, "{}", args(&s));
        assert_eq!(s.late_permille, 0, "{}", args(&s));
        // The gap is expected spacing, so it must not read as jitter.
        assert_eq!(s.jitter_ms_p95, 0.0, "{}", args(&s));
    }

    #[test]
    fn an_out_of_order_frame_is_a_reorder_and_credits_the_gap() {
        let q = window(100);
        // Frame 1 is delayed behind frame 0; nothing is lost.
        q.record_arrival(BASE, BASE + 1_000);
        q.record_arrival(BASE + 2 * P100, BASE + 2 * P100 + 1_000);
        q.record_arrival(BASE + P100, BASE + 3 * P100);
        q.record_arrival(BASE + 3 * P100, BASE + 4 * P100);
        let s = q.snapshot();
        assert_eq!(s.samples, 4, "{}", args(&s));
        assert_eq!(s.reordered, 1, "{}", args(&s));
        assert_eq!(s.loss_permille, 0, "the swap filled its slot: {}", args(&s));
        // The swap still shows as one uneven arrival (frame 3 is two periods after frame 2, one of
        // which the reordered frame consumed): 10 ms expected, 9 ms measured.
        assert!((s.jitter_ms_p95 - 9.0).abs() < 0.01, "{}", args(&s));
    }

    #[test]
    fn a_late_picture_is_late_without_loss() {
        let q = window(FPS_60);
        for i in 0..50u64 {
            let ts = BASE + i * P60;
            q.record_arrival(ts, ts + 2_000);
            q.record_decode(3_500);
            q.record_presented(i % 10 == 0); // one picture in ten missed its due time
        }
        let s = q.snapshot();
        assert_eq!(s.loss_permille, 0, "{}", args(&s));
        assert_eq!(s.reordered, 0, "{}", args(&s));
        assert_eq!(s.late_permille, 100, "{}", args(&s));
        assert_eq!(s.displayed, 50, "{}", args(&s));
        assert_eq!(s.decodes, 50, "{}", args(&s));
        assert_eq!(s.decode_p50_ms, 3.5, "{}", args(&s));
    }

    #[test]
    fn decode_percentiles_track_a_ramp_with_a_stall() {
        let q = window(FPS_60);
        for us in 1..=100u64 {
            q.record_decode(us * 100); // 0.1 ms .. 10 ms
        }
        // Five stalls in a 105-sample window put them inside p99 (a single maximum would not).
        for _ in 0..5 {
            q.record_decode(60_000);
        }
        let s = q.snapshot();
        assert_eq!(s.decode_p50_ms, 5.3, "{}", args(&s));
        assert_eq!(s.decode_p95_ms, 10.0, "{}", args(&s));
        assert_eq!(
            s.decode_p99_ms,
            60.0,
            "the stalls must show up in p99: {}",
            args(&s)
        );
    }

    #[test]
    fn the_window_rolls_over_and_forgets_old_samples() {
        let q = window(100);
        // 200 frames with a wild 40 ms swing: all of them roll out of a 300-frame window.
        for i in 0..200u64 {
            let ts = BASE + i * P100;
            let delay = if i % 2 == 0 { 0 } else { 40_000 };
            q.record_arrival(ts, ts + delay);
        }
        // Then 300 quiet frames.
        let start = 200u64;
        for i in 0..WINDOW as u64 {
            let n = start + i;
            let ts = BASE + n * P100;
            q.record_arrival(ts, ts + 1_000);
        }
        let s = q.snapshot();
        assert_eq!(s.samples, WINDOW as u32, "{}", args(&s));
        assert_eq!(s.jitter_ms_p95, 0.0, "{}", args(&s));
        assert_eq!(s.loss_permille, 0, "{}", args(&s));
        // The reported span follows the ring, not the whole run.
        let span = (WINDOW as f32 - 1.0) * P100 as f32 / 1000.0;
        assert!((s.window_ms - span).abs() < 1.0, "{} vs {span}", args(&s));
    }

    #[test]
    fn a_pause_is_a_new_segment_not_loss() {
        let q = window(100);
        for i in 0..5u64 {
            let ts = BASE + i * P100;
            q.record_arrival(ts, ts);
        }
        // Two seconds later (a paused sender): no missing slots, no jitter from the jump.
        let ts = BASE + 5 * P100 + 2_000_000;
        q.record_arrival(ts, ts);
        for i in 6..10u64 {
            let ts2 = BASE + i * P100 + 2_000_000;
            q.record_arrival(ts2, ts2);
        }
        let s = q.snapshot();
        assert_eq!(s.loss_permille, 0, "{}", args(&s));
        assert_eq!(s.jitter_ms_p95, 0.0, "{}", args(&s));
    }

    #[test]
    fn reset_clears_the_window_and_keeps_the_frame_rate() {
        let q = window(100);
        for i in 0..30u64 {
            let ts = BASE + i * P100;
            q.record_arrival(ts, ts + i * 1_000);
            q.record_decode(2_000);
            q.record_presented(i % 2 == 0);
        }
        assert_ne!(q.snapshot(), LinkQuality::default());

        q.reset();
        assert_eq!(q.snapshot(), LinkQuality::default());
        assert_eq!(q.snapshot().samples, 0);

        // Still measures the same frame period afterwards.
        for i in 0..10u64 {
            let ts = BASE + i * P100;
            q.record_arrival(ts, ts);
        }
        let s = q.snapshot();
        assert_eq!(s.samples, 10);
        assert_eq!(s.loss_permille, 0, "{}", args(&s));
    }

    #[test]
    fn zero_and_duplicate_timestamps_never_count_as_loss() {
        let q = window(FPS_60);
        q.record_arrival(0, 1_000); // malformed header: ignored
        q.record_arrival(BASE, 1_000);
        q.record_arrival(BASE, 2_000); // duplicate slot: reorder, not a gap
        let s = q.snapshot();
        assert_eq!(s.samples, 2, "{}", args(&s));
        assert_eq!(s.loss_permille, 0, "{}", args(&s));
        assert_eq!(s.reordered, 1, "{}", args(&s));
    }

    #[test]
    fn a_snapshot_without_samples_reads_as_no_data() {
        let q = QualityWindow::default();
        let s = q.snapshot();
        assert_eq!(s, LinkQuality::default());
        assert_eq!(s.samples, 0);
        assert_eq!(s.window_ms, 0.0);
        assert!(s.summary().contains("0 frames"));
    }
}
