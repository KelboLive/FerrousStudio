//! EBU R 128 loudness metering of the mix (ITU-R BS.1770-4 K-weighting and gating, EBU Tech 3342
//! loudness range, 4x true peak), fed from the existing 10 ms mix tick.
//!
//! # What is metered
//! One analyzer per track (up to [`MAX_TRACKS`]) and one for the master. "Master" here is the
//! stream track (track 1) *after* the master fader, which is the same signal the existing
//! `master_peak` / `master_levels` meter uses; a track that nobody mixes is simply not fed, so its
//! reading goes stale instead of being invented.
//!
//! # Windows
//! * `integrated_lufs`: gated integrated loudness (BS.1770-4 clause 5.1 with the EBU R 128 gates)
//!   since the last [`Mixer::reset_loudness`](crate::Mixer::reset_loudness).
//! * `recent_lufs`: the same gated loudness over the last [`RECENT_SECS`] seconds of sound, pauses
//!   left out. This is the one to give advice from: the integrated value barely moves for minutes
//!   after a fader does.
//! * `short_term_lufs`: the standard 3 s sliding window. A 3 s window cannot exist before 3 s of
//!   audio, so this reads `None` for the first 3 s after a reset.
//! * `true_peak_dbtp`: the highest 4x true peak since the last reset.
//! * `lra_lu`: EBU Tech 3342 loudness range over the 3 s values since the last reset.
//! * `updated_ms`: milliseconds on the mixer's monotonic clock
//!   ([`Mixer::loudness_clock_ms`](crate::Mixer::loudness_clock_ms)) at the moment these numbers
//!   were computed. It only moves when the slot received audio, so a reader can tell a live meter
//!   from a stale one.
//!
//! # The floor: silence is `None`, never -inf
//! Everything at or below the BS.1770-4 absolute gate ([`SILENCE_FLOOR_LUFS`], -70 LUFS, which
//! includes digital silence and the decay tail of it) is published as `None`. No reading is ever
//! NaN, infinite or -inf; `-70` is the number a meter should draw as its bottom.
//!
//! # Update rate and ballistics
//! The analysis thread recomputes and publishes every [`PUBLISH_INTERVAL`] (250 ms, 4 Hz) while the
//! programme is under an hour old; past that the interval grows with the history (the gating pass
//! scans all of it) up to one publish every four seconds, so a long stream cannot spend a core on
//! metering. `updated_ms` always says how old a reading is. The short-term value additionally goes
//! through a one-pole ballistic (`SHORT_TERM_TAU`): the analyzer's own value only advances once
//! per 100 ms hop, so there is no 10 ms jitter to remove, the smoothing just takes the edge off the
//! hop steps at a 4 Hz poll. Poll at **1-4 Hz**: faster returns the same numbers, slower misses
//! nothing (the windows are time based, not poll based).
//!
//! # Cost on the audio thread
//! Per 10 ms tick and per fed slot: one `try_recv` from a pool of `QUEUE` recycled buffers, one
//! 3.84 kB `copy_from_slice` and one `try_send`. No allocation, no lock, no blocking call. If the
//! analysis thread falls more than `QUEUE` chunks behind, or the meter is switched off, the chunk
//! is dropped and counted ([`Mixer::loudness_dropped_chunks`](crate::Mixer::loudness_dropped_chunks)).
//! The K-weighting, the true-peak oversampling and the gating run on the `audio-loudness` thread,
//! never inside the mix tick.
//!
//! Analysis only: the tap reads the finished chunk and never writes to it, so the samples handed to
//! the outputs are unchanged (there is a test that compares the captured mix bit for bit with the
//! meter on and off).

use std::hint::spin_loop;
use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use ferrous_loudness_ffi::Analyzer;
use parking_lot::Mutex;

use crate::{CHANNELS, CHUNK_FRAMES, MAX_TRACKS, SAMPLE_RATE};

/// Slot index of the master reading; slots `0..MAX_TRACKS` are the tracks.
pub const MASTER_SLOT: usize = MAX_TRACKS;
/// Slots fed to the meter: one per track, then the master.
const SLOTS: usize = MAX_TRACKS + 1;
/// Interleaved f32 in one fed chunk: 10 ms of 48 kHz stereo.
const FEED_LEN: usize = CHUNK_FRAMES * CHANNELS;
/// Chunks the analysis thread may fall behind by (640 ms), and the number of recycled buffers, so a
/// buffer taken from the pool always has room in the queue.
const QUEUE: usize = 64;
/// How long the analysis thread leaves chunks to gather between looks.
const GATHER: Duration = Duration::from_millis(50);
/// How often the analysis thread recomputes the published numbers while the history is short
/// (4 Hz).
pub const PUBLISH_INTERVAL: Duration = Duration::from_millis(250);
/// The gating pass scans (integrated) and sorts (loudness range) the whole history, so its cost
/// grows with the programme length: one slot is about 0.36 ms per hour of audio in a release build
/// (`loudness_meter_cost` prints the figure). Past this much programme the publish interval grows
/// in proportion, so a long stream cannot spend a core on metering.
const PUBLISH_SCALE_AFTER_SECS: f32 = 3600.0;
/// The slowest the meter ever publishes, so `updated_ms` still moves on a very long stream.
const MAX_PUBLISH_INTERVAL: Duration = Duration::from_secs(4);
/// How much sound `recent_lufs` looks back over: long enough to ride out a quiet sentence, short
/// enough that a moved fader shows within half a minute.
pub const RECENT_SECS: usize = 30;
/// Below this it is a pause (room noise, a hiss), not sound that says how loud the mix is.
const RECENT_FLOOR_LUFS: f64 = -50.0;
/// Time constant of the short-term needle, in the loudness domain.
const SHORT_TERM_TAU: f32 = 0.2;
/// The BS.1770-4 absolute gate: the floor of every published value.
pub const SILENCE_FLOOR_LUFS: f32 = -70.0;
/// `None` in an atomic slot. The analyzer never returns NaN, so the bit pattern is free.
const NO_VALUE: u32 = f32::NAN.to_bits();

/// One meter reading. `None` means "no measurement": nothing above the -70 LUFS absolute gate, not
/// enough audio yet (400 ms integrated, 3 s short term), or no audio since the last publish.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoudnessSnapshot {
    /// Gated integrated loudness since the last reset, LUFS.
    pub integrated_lufs: Option<f32>,
    /// Gated loudness of the last [`RECENT_SECS`] seconds of sound, LUFS.
    pub recent_lufs: Option<f32>,
    /// 3 s sliding-window loudness, LUFS.
    pub short_term_lufs: Option<f32>,
    /// Highest 4x true peak since the last reset, dBTP (may be positive: over full scale).
    pub true_peak_dbtp: Option<f32>,
    /// EBU Tech 3342 loudness range since the last reset, LU.
    pub lra_lu: Option<f32>,
    /// When these numbers were computed, ms on the mixer's loudness clock; 0 = never published.
    pub updated_ms: u64,
    /// The master limiter's measured gain reduction in dB (>= 0). Filled live by
    /// [`Mixer::master_loudness`](crate::Mixer::master_loudness), not by the loudness analysis thread
    /// (which publishes at 2 Hz); track snapshots leave it 0.
    pub limiter_reduction_db: f32,
    /// The master limiter ceiling in dBFS (fixed at `MASTER_LIMITER_THRESHOLD_DB`). Filled live by
    /// [`Mixer::master_loudness`](crate::Mixer::master_loudness); track snapshots leave it 0.
    pub limiter_threshold_db: f32,
}

/// Every slot: the six tracks and the master.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loudness {
    pub tracks: [LoudnessSnapshot; MAX_TRACKS],
    pub master: LoudnessSnapshot,
}

impl Default for Loudness {
    fn default() -> Self {
        Self {
            tracks: std::array::from_fn(|_| LoudnessSnapshot::default()),
            master: LoudnessSnapshot::default(),
        }
    }
}

impl Loudness {
    /// The reading for `slot`: a track index, or [`MASTER_SLOT`].
    pub fn slot(&self, slot: usize) -> Option<&LoudnessSnapshot> {
        if slot < MAX_TRACKS {
            self.tracks.get(slot)
        } else if slot == MASTER_SLOT {
            Some(&self.master)
        } else {
            None
        }
    }
}

/// A finished reading, written by the analysis thread and read by any thread.
///
/// A seqlock: the writer (one thread, twice per second) bumps `seq` to an odd value, writes, then
/// bumps it to even. A reader retries if it saw an odd or a changed `seq`, so it never mixes two
/// publishes. The write is short and rare, so a retry practically never happens.
#[derive(Default)]
struct Slot {
    seq: AtomicU32,
    integrated: AtomicU32,
    recent: AtomicU32,
    short_term: AtomicU32,
    true_peak: AtomicU32,
    lra: AtomicU32,
    updated_ms: AtomicU64,
}

fn pack(v: Option<f32>) -> u32 {
    v.map_or(NO_VALUE, f32::to_bits)
}

fn unpack(bits: u32) -> Option<f32> {
    let v = f32::from_bits(bits);
    // `None` is stored as NaN; anything else non-finite is scrubbed here too, so a reader can
    // never see NaN or an infinity from this API.
    v.is_finite().then_some(v)
}

impl Slot {
    fn new() -> Self {
        Self {
            seq: AtomicU32::new(0),
            integrated: AtomicU32::new(NO_VALUE),
            recent: AtomicU32::new(NO_VALUE),
            short_term: AtomicU32::new(NO_VALUE),
            true_peak: AtomicU32::new(NO_VALUE),
            lra: AtomicU32::new(NO_VALUE),
            updated_ms: AtomicU64::new(0),
        }
    }

    fn store(&self, s: &LoudnessSnapshot) {
        let seq = self.seq.load(Ordering::SeqCst);
        self.seq.store(seq.wrapping_add(1), Ordering::SeqCst);
        fence(Ordering::SeqCst);
        self.integrated
            .store(pack(s.integrated_lufs), Ordering::Relaxed);
        self.recent.store(pack(s.recent_lufs), Ordering::Relaxed);
        self.short_term
            .store(pack(s.short_term_lufs), Ordering::Relaxed);
        self.true_peak
            .store(pack(s.true_peak_dbtp), Ordering::Relaxed);
        self.lra.store(pack(s.lra_lu), Ordering::Relaxed);
        self.updated_ms.store(s.updated_ms, Ordering::Relaxed);
        fence(Ordering::SeqCst);
        self.seq.store(seq.wrapping_add(2), Ordering::SeqCst);
    }

    fn load(&self) -> LoudnessSnapshot {
        for _ in 0..8 {
            let before = self.seq.load(Ordering::SeqCst);
            if before & 1 != 0 {
                spin_loop();
                continue;
            }
            let s = LoudnessSnapshot {
                integrated_lufs: unpack(self.integrated.load(Ordering::Relaxed)),
                recent_lufs: unpack(self.recent.load(Ordering::Relaxed)),
                short_term_lufs: unpack(self.short_term.load(Ordering::Relaxed)),
                true_peak_dbtp: unpack(self.true_peak.load(Ordering::Relaxed)),
                lra_lu: unpack(self.lra.load(Ordering::Relaxed)),
                updated_ms: self.updated_ms.load(Ordering::Relaxed),
                limiter_reduction_db: 0.0,
                limiter_threshold_db: 0.0,
            };
            if self.seq.load(Ordering::SeqCst) == before {
                return s;
            }
            spin_loop();
        }
        // The writer would have to die mid-write (a panic) for this. Report "no data" rather than
        // half of one publish and half of the next.
        LoudnessSnapshot::default()
    }
}

/// One 10 ms chunk on its way to the analysis thread, in a buffer recycled from the pool.
struct Feed {
    slot: u8,
    samples: Box<[f32; FEED_LEN]>,
}

type Buffer = Box<[f32; FEED_LEN]>;

/// What the analysis thread and the readers share.
struct Shared {
    slots: [Slot; SLOTS],
    /// Bumped by `reset`; the analysis thread notes the value it acted on.
    reset: AtomicU64,
    /// Chunks the analysis thread never saw (pool empty, queue full or meter off).
    dropped: AtomicU64,
    started: Instant,
}

impl Shared {
    fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| Slot::new()),
            reset: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            started: Instant::now(),
        }
    }
}

/// The audio-side half of the meter.
///
/// The mix thread only ever calls [`LoudnessTap::feed`]: take a recycled buffer, copy the chunk in,
/// hand it over. The analyzers live on the analysis thread, so a slow gating pass (the history is
/// scanned on every publish) can never delay a mix tick.
pub(crate) struct LoudnessTap {
    tx: Sender<Feed>,
    /// Taken by [`LoudnessTap::start`]; `None` once the analysis thread owns it.
    rx: Mutex<Option<Receiver<Feed>>>,
    /// Recycled buffers, returned by the analysis thread.
    free: Receiver<Buffer>,
    free_tx: Sender<Buffer>,
    shared: Arc<Shared>,
    enabled: AtomicBool,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Default for LoudnessTap {
    fn default() -> Self {
        let (tx, rx) = crossbeam_channel::bounded::<Feed>(QUEUE);
        let (free_tx, free) = crossbeam_channel::bounded::<Buffer>(QUEUE);
        for _ in 0..QUEUE {
            let _ = free_tx.try_send(Box::new([0.0; FEED_LEN]));
        }
        Self {
            tx,
            rx: Mutex::new(Some(rx)),
            free,
            free_tx,
            shared: Arc::new(Shared::new()),
            enabled: AtomicBool::new(true),
            stop: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
        }
    }
}

impl Drop for LoudnessTap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }
}

impl LoudnessTap {
    /// Whether the tick feeds this tap. On by default; switching it off costs one atomic load per
    /// tick and leaves the last reading in place.
    pub(crate) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    /// Copies one finished 10 ms chunk for `slot`. Never blocks and never allocates.
    pub(crate) fn feed(&self, slot: usize, samples: &[f32]) {
        if !self.enabled() || slot >= SLOTS || samples.len() != FEED_LEN {
            return;
        }
        let Ok(mut buffer) = self.free.try_recv() else {
            self.shared.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        buffer.copy_from_slice(samples);
        match self.tx.try_send(Feed {
            slot: slot as u8,
            samples: buffer,
        }) {
            Ok(()) => {}
            Err(TrySendError::Full(feed)) | Err(TrySendError::Disconnected(feed)) => {
                self.shared.dropped.fetch_add(1, Ordering::Relaxed);
                // Give the buffer back: losing it would shrink the pool for the rest of the
                // session. If the pool is full too, there is nothing to recycle into.
                let _ = self.free_tx.try_send(feed.samples);
            }
        }
    }

    pub(crate) fn report(&self) -> Loudness {
        let mut out = Loudness::default();
        for (slot, entry) in self.shared.slots.iter().enumerate() {
            let snap = entry.load();
            if slot == MASTER_SLOT {
                // The first track is what the master sends (see `MixPass::tick`).
                out.tracks[0] = snap;
                out.master = snap;
            } else if slot != 0 {
                out.tracks[slot] = snap;
            }
        }
        out
    }

    pub(crate) fn snapshot(&self, slot: usize) -> LoudnessSnapshot {
        let slot = if slot == 0 { MASTER_SLOT } else { slot };
        self.shared
            .slots
            .get(slot)
            .map_or_else(LoudnessSnapshot::default, Slot::load)
    }

    /// Clears every window. The analysis thread acts on it within one 10 ms tick while audio is
    /// flowing, or within one publish interval when nothing is being mixed.
    pub(crate) fn reset(&self) {
        self.shared.reset.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Chunks waiting for the analysis thread. Tests use it to prove what a tick fed.
    #[cfg(test)]
    pub(crate) fn queued(&self) -> usize {
        self.tx.len()
    }

    pub(crate) fn clock_ms(&self) -> u64 {
        self.shared.started.elapsed().as_millis() as u64
    }

    /// Starts the analysis thread. Idempotent; does nothing if it could not be spawned (the meter
    /// then stays empty and every chunk is counted as dropped).
    pub(crate) fn start(&self) {
        let mut worker = self.worker.lock();
        if worker.is_some() {
            return;
        }
        let Some(rx) = self.rx.lock().take() else {
            return;
        };
        let free = self.free_tx.clone();
        let shared = self.shared.clone();
        let stop = self.stop.clone();
        match thread::Builder::new()
            .name("audio-loudness".into())
            .spawn(move || analysis_loop(rx, free, shared, stop))
        {
            Ok(handle) => *worker = Some(handle),
            Err(e) => log::warn!("loudness meter not started: {e}"),
        }
    }

    /// Asks the analysis thread to stop and waits for it. Called by the engine on shutdown.
    pub(crate) fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }
}

/// The analysis thread: pushes the chunks in the order they were mixed and publishes on a cadence
/// that grows with the history (see [`Bank::publish_interval`]).
fn analysis_loop(
    rx: Receiver<Feed>,
    free: Sender<Buffer>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
) {
    let mut bank = Bank::new();
    let mut seen_reset = shared.reset.load(Ordering::Relaxed);
    let mut next = Instant::now() + PUBLISH_INTERVAL;
    while !stop.load(Ordering::Relaxed) {
        // Wake at least every publish interval, even when the interval has grown with the history,
        // so a reset or a shutdown is never waited on for seconds.
        let wait = next
            .saturating_duration_since(Instant::now())
            .min(PUBLISH_INTERVAL);
        match rx.recv_timeout(wait) {
            Ok(feed) => {
                bank.feed(feed.slot, &feed.samples[..]);
                let _ = free.try_send(feed.samples);
                // Keep the queue short: take whatever else is waiting before publishing, so a
                // scheduling hiccup does not put the meter a whole interval behind.
                for _ in 0..QUEUE {
                    let Ok(feed) = rx.try_recv() else { break };
                    bank.feed(feed.slot, &feed.samples[..]);
                    let _ = free.try_send(feed.samples);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let reset = shared.reset.load(Ordering::Relaxed);
        if reset != seen_reset {
            seen_reset = reset;
            bank.reset(&shared);
        }
        if Instant::now() >= next {
            bank.publish(&shared);
            next = Instant::now() + bank.publish_interval();
        }
        // Let a few chunks gather: the reading is refreshed four times a second, so there is no
        // use in waking for each 10 ms of sound. The queue holds nine such ticks of every track.
        thread::sleep(GATHER);
    }
}

/// The analyzers, owned by the analysis thread (and by the tests, which drive them directly).
struct Bank {
    meters: Vec<Meter>,
}

impl Bank {
    fn new() -> Self {
        Self {
            meters: (0..SLOTS).map(|_| Meter::new()).collect(),
        }
    }

    fn feed(&mut self, slot: u8, samples: &[f32]) {
        if let Some(meter) = self.meters.get_mut(slot as usize) {
            meter.push(samples);
        }
    }

    fn publish(&mut self, shared: &Shared) {
        let now = Instant::now();
        let now_ms = shared.started.elapsed().as_millis() as u64;
        for (slot, meter) in self.meters.iter_mut().enumerate() {
            meter.publish(&shared.slots[slot], now, now_ms);
        }
    }

    /// How long to wait before the next publish: [`PUBLISH_INTERVAL`] while the history is short,
    /// then proportionally longer, so the gating pass stays a small fraction of a core however long
    /// the stream runs.
    fn publish_interval(&self) -> Duration {
        let secs = self
            .meters
            .iter()
            .map(|m| m.pushed_frames as f32 / SAMPLE_RATE as f32)
            .fold(0.0, f32::max);
        let scale = (secs / PUBLISH_SCALE_AFTER_SECS).max(1.0);
        PUBLISH_INTERVAL.mul_f32(scale).min(MAX_PUBLISH_INTERVAL)
    }

    fn reset(&mut self, shared: &Shared) {
        let now_ms = shared.started.elapsed().as_millis() as u64;
        for (slot, meter) in self.meters.iter_mut().enumerate() {
            meter.reset();
            shared.slots[slot].store(&LoudnessSnapshot {
                updated_ms: now_ms,
                ..Default::default()
            });
        }
    }
}

/// One slot's analyzer plus the ballistic state of its short-term reading.
struct Meter {
    analyzer: Analyzer,
    /// Short-term needle, LUFS.
    short: Option<f32>,
    last_publish: Option<Instant>,
    /// Frames handed to the analyzer, and the frame count the last publish saw, so a slot with no
    /// new audio does not publish a fresh timestamp for stale numbers.
    pushed_frames: u64,
    published_frames: u64,
    warned_full: bool,
}

impl Meter {
    fn new() -> Self {
        Self {
            // 48 kHz stereo is what the whole mixer runs at: this can only fail if those constants
            // change to something outside the analyzer's range.
            analyzer: Analyzer::new(SAMPLE_RATE, CHANNELS as u32)
                .expect("48 kHz stereo is a valid analyzer configuration"),
            short: None,
            last_publish: None,
            pushed_frames: 0,
            published_frames: 0,
            warned_full: false,
        }
    }

    fn reset(&mut self) {
        self.analyzer.reset();
        self.short = None;
        self.last_publish = None;
        self.pushed_frames = 0;
        self.published_frames = 0;
    }

    fn push(&mut self, samples: &[f32]) {
        if self.analyzer.push(samples).is_err() {
            // About 58 hours of history: start a new window instead of silently dropping every
            // sample from here on. The reset clears the integrated window with it.
            if !self.warned_full {
                log::warn!("loudness meter history is full (58 h); restarting its windows");
                self.warned_full = true;
            }
            self.analyzer.reset();
            let _ = self.analyzer.push(samples);
        }
        self.pushed_frames += (samples.len() / CHANNELS) as u64;
    }

    fn publish(&mut self, slot: &Slot, now: Instant, now_ms: u64) {
        if self.pushed_frames == self.published_frames {
            return;
        }
        let m = self.analyzer.measure();
        self.published_frames = self.pushed_frames;
        let dt = self
            .last_publish
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        self.last_publish = Some(now);
        let short = self.ballistic(above_gate(m.short_term_lufs), dt);
        slot.store(&LoudnessSnapshot {
            integrated_lufs: above_gate(m.integrated_lufs),
            // One block per 100 ms.
            recent_lufs: above_gate(self.analyzer.recent(RECENT_SECS * 10, RECENT_FLOOR_LUFS)),
            short_term_lufs: short,
            true_peak_dbtp: above_gate(m.true_peak_dbtp),
            lra_lu: above_gate(m.lra_lu),
            updated_ms: now_ms,
            limiter_reduction_db: 0.0,
            limiter_threshold_db: 0.0,
        });
    }

    /// One-pole smoothing of the short-term value, so the needle does not jump between the
    /// analyzer's 100 ms hops when the shell polls at 4 Hz. Silence drops the needle at once
    /// (there is nothing to release into).
    fn ballistic(&mut self, target: Option<f32>, dt: Duration) -> Option<f32> {
        let Some(target) = target else {
            self.short = None;
            return None;
        };
        self.short = match self.short {
            Some(previous) if !dt.is_zero() => {
                let a = 1.0 - (-(dt.as_secs_f32() / SHORT_TERM_TAU)).exp();
                Some(previous + (target - previous) * a.clamp(0.0, 1.0))
            }
            _ => Some(target),
        };
        self.short
    }
}

/// A finite measurement above the absolute gate, else `None`. This is the documented floor: a
/// meter never shows `-inf` and never shows a value the standard does not consider measurable.
fn above_gate(v: Option<f64>) -> Option<f32> {
    match v {
        Some(x) if x.is_finite() && x > f64::from(SILENCE_FLOOR_LUFS) => Some(x as f32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MixPass, Mixer};

    /// One 10 ms stereo chunk of a 1 kHz sine at `dbfs` peak, phase-continuous across calls.
    fn tone(out: &mut Vec<f32>, dbfs: f32, phase: &mut f64) {
        let amp = 10f64.powf(f64::from(dbfs) / 20.0);
        let step = std::f64::consts::TAU * 1000.0 / f64::from(SAMPLE_RATE);
        for _ in 0..CHUNK_FRAMES {
            let s = (amp * phase.sin()) as f32;
            *phase = (*phase + step) % std::f64::consts::TAU;
            out.push(s);
            out.push(s);
        }
    }

    fn feed_tone(bank: &mut Bank, slot: u8, secs: f64, dbfs: f32) {
        let chunks = (secs * 100.0).round() as usize;
        let mut phase = 0.0;
        let mut chunk = Vec::with_capacity(FEED_LEN);
        for _ in 0..chunks {
            chunk.clear();
            tone(&mut chunk, dbfs, &mut phase);
            bank.feed(slot, &chunk);
        }
    }

    fn feed_silence(bank: &mut Bank, slot: u8, secs: f64) {
        let chunks = (secs * 100.0).round() as usize;
        let silent = vec![0f32; FEED_LEN];
        for _ in 0..chunks {
            bank.feed(slot, &silent);
        }
    }

    fn measure(bank: &mut Bank, shared: &Shared, slot: usize) -> LoudnessSnapshot {
        bank.publish(shared);
        shared.slots[slot].load()
    }

    #[test]
    fn a_stereo_1khz_sine_at_minus_23_dbfs_reads_minus_23_lufs() {
        let shared = Shared::new();
        let mut bank = Bank::new();
        feed_tone(&mut bank, 0, 20.0, -23.0);
        let s = measure(&mut bank, &shared, 0);
        let integrated = s.integrated_lufs.expect("integrated loudness");
        assert!((integrated + 23.0).abs() <= 0.1, "{integrated} LUFS");
        let short = s.short_term_lufs.expect("short-term loudness");
        assert!((short + 23.0).abs() <= 0.2, "{short} LUFS");
        let peak = s.true_peak_dbtp.expect("true peak");
        assert!((peak + 23.0).abs() <= 0.2, "{peak} dBTP");
        let lra = s.lra_lu.expect("loudness range");
        assert!(lra < 0.1, "{lra} LU");
        assert!(s.updated_ms > 0, "the publish stamped the reading");
        println!("1 kHz -23 dBFS: {s:?}");
    }

    /// What the mixer's advice follows: after ten minutes at one level, a fader moved by 6 dB shows
    /// in full half a minute later, and a pause or room noise does not change the reading.
    #[test]
    fn the_recent_level_follows_a_moved_fader_and_ignores_pauses() {
        let shared = Shared::new();
        let mut bank = Bank::new();
        feed_tone(&mut bank, 0, 600.0, -20.0);
        feed_tone(&mut bank, 0, 31.0, -14.0);
        let s = measure(&mut bank, &shared, 0);
        let recent = s.recent_lufs.expect("a recent level");
        assert!((recent + 14.0).abs() <= 0.2, "{recent} LUFS");
        let all = s.integrated_lufs.expect("integrated loudness");
        assert!(all < -19.0, "the average since the start lags: {all} LUFS");

        feed_silence(&mut bank, 0, 60.0);
        feed_tone(&mut bank, 0, 60.0, -60.0);
        let paused = measure(&mut bank, &shared, 0).recent_lufs.expect("held");
        assert!((paused + 14.0).abs() <= 0.3, "{paused} LUFS after a pause");
    }

    #[test]
    fn silence_is_none_and_never_negative_infinity() {
        // The floor is the -70 LUFS absolute gate: silence (and its decay tail) reads `None`, and
        // no reading is ever -inf or NaN.
        let shared = Shared::new();
        let mut bank = Bank::new();
        feed_silence(&mut bank, 0, 5.0);
        let s = measure(&mut bank, &shared, 0);
        assert_eq!(s.integrated_lufs, None);
        assert_eq!(s.short_term_lufs, None);
        assert_eq!(s.true_peak_dbtp, None);
        assert_eq!(s.lra_lu, None);
        for v in [s.integrated_lufs, s.short_term_lufs, s.true_peak_dbtp] {
            assert!(v.is_none_or(f32::is_finite));
        }
        assert_eq!(SILENCE_FLOOR_LUFS, -70.0);

        // A real but quiet signal above the gate is not swallowed by that floor.
        let mut bank = Bank::new();
        feed_tone(&mut bank, 0, 10.0, -69.0);
        let s = measure(&mut bank, &shared, 0);
        let integrated = s.integrated_lufs.expect("a -69 LUFS tone is measurable");
        assert!((integrated + 69.0).abs() <= 0.2, "{integrated} LUFS");
    }

    #[test]
    fn reset_clears_every_window() {
        let shared = Shared::new();
        let mut bank = Bank::new();
        feed_tone(&mut bank, 0, 10.0, -23.0);
        // A full-scale burst so the peak window is distinguishable after the reset.
        feed_tone(&mut bank, 0, 0.01, 0.0);
        let s = measure(&mut bank, &shared, 0);
        assert!(s.integrated_lufs.is_some());
        assert!(s.true_peak_dbtp.expect("peak") > -1.0, "{s:?}");

        bank.reset(&shared);
        let s = shared.slots[0].load();
        assert_eq!(s.integrated_lufs, None);
        assert_eq!(s.short_term_lufs, None);
        assert_eq!(s.true_peak_dbtp, None);
        assert_eq!(s.lra_lu, None);
        assert!(
            s.updated_ms > 0,
            "a reset is a publish, not 'never measured'"
        );

        // It measures again from scratch: the same integrated value, and the full-scale peak from
        // before the reset is gone.
        feed_tone(&mut bank, 0, 10.0, -23.0);
        let s = measure(&mut bank, &shared, 0);
        let integrated = s.integrated_lufs.expect("integrated after the reset");
        assert!((integrated + 23.0).abs() <= 0.1, "{integrated} LUFS");
        let peak = s.true_peak_dbtp.expect("peak after the reset");
        assert!((peak + 23.0).abs() <= 0.2, "{peak} dBTP");
    }

    #[test]
    fn mono_duplicated_to_stereo_reads_like_stereo() {
        // The mixer duplicates a mono source into both channels (that is what `typed` does for a
        // 1-channel device). The meter is always stereo, so a duplicated mono tone must read like
        // the stereo one, -23 LUFS.
        let shared = Shared::new();
        let mut bank = Bank::new();
        feed_tone(&mut bank, 0, 10.0, -23.0);
        let duplicated = measure(&mut bank, &shared, 0)
            .integrated_lufs
            .expect("integrated");
        assert!((duplicated + 23.0).abs() <= 0.1, "{duplicated} LUFS");

        // What it would read if only one side carried the signal: 3 dB lower. This is the number
        // the duplicated case must *not* show.
        let amp = 10f64.powf(-23.0 / 20.0);
        let step = std::f64::consts::TAU * 1000.0 / f64::from(SAMPLE_RATE);
        let mut phase = 0.0f64;
        let mut one_sided = Vec::with_capacity(FEED_LEN);
        let mut bank = Bank::new();
        for _ in 0..1000 {
            one_sided.clear();
            for _ in 0..CHUNK_FRAMES {
                one_sided.push((amp * phase.sin()) as f32);
                one_sided.push(0.0);
                phase = (phase + step) % std::f64::consts::TAU;
            }
            bank.feed(0, &one_sided);
        }
        let single = measure(&mut bank, &shared, 0)
            .integrated_lufs
            .expect("integrated");
        assert!((single + 26.0).abs() <= 0.15, "{single} LUFS");
        assert!(
            (duplicated - single - 3.0).abs() <= 0.15,
            "{duplicated} vs {single}"
        );
    }

    #[test]
    fn the_short_term_needle_is_steady_at_the_publish_rate() {
        let shared = Shared::new();
        let mut bank = Bank::new();
        feed_tone(&mut bank, 0, 4.0, -23.0);
        let first = measure(&mut bank, &shared, 0)
            .short_term_lufs
            .expect("short term");
        // A quarter of a second later (a 3 s window, so the level is unchanged).
        feed_tone(&mut bank, 0, 0.25, -23.0);
        let second = measure(&mut bank, &shared, 0)
            .short_term_lufs
            .expect("short term");
        assert!((first - second).abs() <= 0.1, "{first} then {second}");
        assert!((first + 23.0).abs() <= 0.2, "{first}");
    }

    /// Runs `ticks` deterministic mix ticks and returns track 1 concatenated.
    fn capture_mix(mixer: &Mixer, ticks: usize) -> Vec<f32> {
        let channel = mixer.source_channel("bench", "bench");
        let channels = [channel.clone()];
        let mut pass = MixPass::new();
        let mut out = Vec::with_capacity(ticks * CHUNK_FRAMES * CHANNELS);
        let mut phase = 0.0;
        let mut chunk = Vec::with_capacity(FEED_LEN);
        for _ in 0..ticks {
            chunk.clear();
            tone(&mut chunk, -6.0, &mut phase);
            channel.push(&chunk);
            pass.tick(mixer, &channels, 0b1, true);
            out.extend_from_slice(&pass.chunks[0]);
        }
        out
    }

    #[test]
    fn the_mix_output_is_bit_identical_with_the_meter_on_and_off() {
        let with_meter = Mixer::default();
        let without = Mixer::default();
        without.set_loudness_enabled(false);
        assert!(with_meter.loudness_enabled());
        // A live analysis thread, so the tap really copies and analyses while the mix runs.
        with_meter.start_loudness();

        let a = capture_mix(&with_meter, 200);
        let b = capture_mix(&without, 200);
        assert_eq!(a.len(), b.len());
        for (i, (x, y)) in a.iter().zip(&b).enumerate() {
            assert_eq!(x.to_bits(), y.to_bits(), "sample {i} changed: {x} vs {y}");
        }
        assert!(a.iter().any(|s| *s != 0.0), "the capture is not silence");
    }

    #[test]
    fn a_tick_feeds_every_wanted_track_and_the_master() {
        let mixer = Mixer::default();
        let a = mixer.source_channel("a", "a");
        let b = mixer.source_channel("b", "b");
        b.set_tracks(0b010);
        let channels = [a.clone(), b.clone()];
        let mut pass = MixPass::new();
        let chunk = vec![0.05f32; FEED_LEN];
        a.push(&chunk);
        b.push(&chunk);

        // Tracks 1 and 2 are mixed. Track 1 is the master, so that is one feed and not two.
        pass.tick(&mixer, &channels, 0b011, false);
        assert_eq!(mixer.loudness_queued(), 2);
        // Track 3 is not mixed: nothing is fed for it, and the tap never invents audio.
        pass.tick(&mixer, &channels, 0b011, false);
        assert_eq!(mixer.loudness_queued(), 4);

        // The first track's reading is the master's.
        mixer.loudness.shared.slots[MASTER_SLOT].store(&LoudnessSnapshot {
            integrated_lufs: Some(-14.0),
            ..Default::default()
        });
        assert_eq!(mixer.loudness.snapshot(0).integrated_lufs, Some(-14.0));
        assert_eq!(
            mixer.loudness.report().tracks[0].integrated_lufs,
            Some(-14.0)
        );

        // Off: the tick feeds nothing at all.
        mixer.set_loudness_enabled(false);
        pass.tick(&mixer, &channels, 0b011, false);
        assert_eq!(mixer.loudness_queued(), 4);
    }

    /// Cost of the meter: `cargo test --release -p ferrous-audio loudness_meter_cost --
    /// --ignored --nocapture`. The audio thread figure is the part that must stay small; the
    /// analysis figures are what the `audio-loudness` thread pays off the mix tick.
    #[test]
    #[ignore = "benchmark: prints the loudness meter's cost; run with --ignored --nocapture"]
    fn loudness_meter_cost() {
        let ticks = 5_000;
        let chunk = vec![0.05f32; FEED_LEN];
        let run = |on: bool| {
            let mixer = Mixer::default();
            mixer.set_loudness_enabled(on);
            if on {
                mixer.start_loudness();
            }
            let channels: Vec<Arc<crate::AudioChannel>> = (0..8)
                .map(|i| mixer.source_channel(&format!("ch{i}"), "ch"))
                .collect();
            for ch in &channels {
                ch.set_tracks(0b11_1111);
            }
            let mut pass = MixPass::new();
            let mut elapsed = Duration::ZERO;
            for _ in 0..ticks {
                for ch in &channels {
                    ch.push(&chunk);
                }
                let started = Instant::now();
                pass.tick(&mixer, &channels, 0b11_1111, false);
                elapsed += started.elapsed();
            }
            let per_tick = elapsed.as_secs_f64() * 1e6 / f64::from(ticks);
            println!(
                "mix tick with the meter {}: {per_tick:.1} us ({:.2}% of the 10 ms period; {} chunks dropped, this loop runs back-to-back, not in real time)",
                if on { "on " } else { "off" },
                per_tick / 10_000.0 * 100.0,
                mixer.loudness_dropped_chunks()
            );
        };
        run(false);
        run(true);

        // The analysis thread: seven analyzers, one hour of programme, published at 4 Hz.
        let shared = Shared::new();
        let mut bank = Bank::new();
        let mut chunk = Vec::with_capacity(FEED_LEN);
        let mut phase = 0.0;
        tone(&mut chunk, -23.0, &mut phase);
        let chunks = 100 * 3600;
        let mut push = Duration::ZERO;
        let mut publish = Duration::ZERO;
        let mut publishes = 0u32;
        let mut worst_publish = Duration::ZERO;
        for i in 0..chunks {
            let started = Instant::now();
            for slot in 0..SLOTS {
                bank.feed(slot as u8, &chunk);
            }
            push += started.elapsed();
            if i % 25 == 0 {
                let started = Instant::now();
                bank.publish(&shared);
                let d = started.elapsed();
                publish += d;
                worst_publish = worst_publish.max(d);
                publishes += 1;
            }
        }
        println!(
            "analysis: {:.1} us per 10 ms of 7 slots ({:.2}% of one core), publish {:.1} us mean / {:.1} us worst at 1 h of history",
            push.as_secs_f64() * 1e6 / f64::from(chunks) / 10.0,
            push.as_secs_f64() / 3600.0 * 100.0,
            publish.as_secs_f64() * 1e6 / f64::from(publishes),
            worst_publish.as_secs_f64() * 1e6
        );
        let last = shared.slots[0].load();
        println!("after an hour: {last:?}");

        // How the gating pass scales: one slot, one hour of history, `measure()` in isolation.
        let mut one = Duration::ZERO;
        for _ in 0..20 {
            let started = Instant::now();
            let m = bank.meters[0].analyzer.measure();
            one += started.elapsed();
            std::hint::black_box(m);
        }
        println!(
            "one slot's measure() at 1 h of history: {:.1} us",
            one.as_secs_f64() * 1e6 / 20.0
        );
    }

    #[test]
    fn a_dropped_chunk_is_counted_not_fatal() {
        // No analysis thread: every tick feeds the master, so the pool of 64 buffers absorbs 64
        // ticks; after that the chunks are dropped and counted, and the mix keeps running.
        let mixer = Mixer::default();
        let channel = mixer.source_channel("a", "a");
        let channels = [channel.clone()];
        let mut pass = MixPass::new();
        let chunk = vec![0.05f32; FEED_LEN];
        for _ in 0..QUEUE {
            channel.push(&chunk);
            pass.tick(&mixer, &channels, 0b1, false);
        }
        assert_eq!(
            mixer.loudness_dropped_chunks(),
            0,
            "the pool absorbs the first 64 ticks"
        );
        for _ in 0..4 {
            channel.push(&chunk);
            pass.tick(&mixer, &channels, 0b1, false);
        }
        assert!(mixer.loudness_dropped_chunks() > 0);
        // The mix itself is unaffected by the drops.
        assert_eq!(pass.chunks[0].len(), FEED_LEN);
    }
}
