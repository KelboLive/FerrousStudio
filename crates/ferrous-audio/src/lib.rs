//! Audio: WASAPI desktop loopback + microphone capture, resampling to 48 kHz
//! stereo, mixing with per-channel gain/mute/solo, a master gain, peak metering,
//! EBU R 128 loudness metering (`loudness`), and fan-out of 10 ms chunks to every active output.
//!
//! # Solo
//! Solo is **global and per channel**, not per track: while any channel is soloed, every channel
//! that is not soloed is silent in *all* track sends and in the monitor mix. Mute state and the
//! fader are never modified, so clearing the last solo restores exactly the set that was audible
//! before. A muted channel stays silent even when soloed (mute wins). The mixer re-derives the
//! "is anything soloed" predicate from the live channel list on every 10 ms tick: one relaxed
//! atomic load per channel, no allocation, nothing to reset.
//!
//! # Master gain
//! [`Mixer::set_master_volume`] scales the summed mix of every track and the monitor mix after
//! the per-channel faders (linear 0..=2, 1.0 = 0 dB). At unity the hot loop is unchanged
//! (no extra multiply), so a mixer that never touches it costs nothing.
//!
//! # Master monitor
//! [`Mixer::set_master_monitor`] is a **separate tap**, not a channel mode: it decides what the
//! monitor device plays from the *post-fader, post-limiter* master bus (track 1). It never reads
//! or writes any channel's [`MonitorMode`], so toggling it cannot move a per-channel `◉`.
//!
//! * `Off` — the monitor device plays the sum of the channels whose own mode is monitoring (the
//!   behaviour before this mode existed).
//! * `MonitorOnly` — the monitor device plays **only** the limited master; the per-channel
//!   monitor sum is not sent while this mode is on (the channels keep their modes and resume
//!   unchanged when it is switched off).
//! * `MonitorAndOutput` — the monitor device plays the per-channel monitor sum **plus** the
//!   limited master. Outputs are unaffected by every mode.
//!
//! "Master monitor" is about the *monitor device*, so it never removes the master from a track:
//! a program bus that vanished from its outputs whenever someone auditioned it would be a
//! surprise, and the outputs are what the stream and the recording carry. Per-channel
//! `MonitorOnly` keeps its own meaning (that channel leaves the track sends).
//!
//! # Master limiter
//! A lookahead-free brickwall peak limiter ([`MasterLimiter`]) holds the program bus (track 1) at
//! [`MASTER_LIMITER_THRESHOLD_DB`] (-0.8 dBFS) after the master fader and the master mute. The
//! attack is per sample, so the ceiling is exact and no sample can pass it; the release is a
//! 120 ms one-pole, so the gain does not chatter or pump and there is no click when the signal
//! falls back below the ceiling. There is no bypass switch, so there is no switching click
//! either. Cost: one `abs`, one compare, one multiply and one one-pole step per sample of a
//! single stereo bus (960 samples per 10 ms tick, ~96 k samples/s) — no allocation, no divide
//! unless a sample is over the ceiling. See [`Mixer::limiter_reduction_db`] for the measured
//! gain reduction.
//!
//! # Device switching
//! [`Mixer::set_device`] swaps the desktop (output/loopback) or microphone (input) capture
//! stream at runtime. cpal streams are not `Send`, so they live on the engine's device thread;
//! the call posts a command there and waits (bounded) for the answer. The new stream is opened
//! and started *before* the old one is dropped, so a failed switch leaves the previous device
//! running and returns the reason instead of quietly silencing the channel.

mod device_watch;
pub mod filters;
pub mod goxlr;
pub mod loudness;
pub mod rehearse;
mod resample;
pub mod soundboard;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use crossbeam_channel::{Receiver, Sender};
use ferrous_core::AudioSettings;
use parking_lot::Mutex;

use loudness::LoudnessTap;
pub use loudness::{Loudness, LoudnessSnapshot, MASTER_SLOT, SILENCE_FLOOR_LUFS};
pub use resample::SincResampler;

/// Mixer sample rate: 48 kHz.
pub const SAMPLE_RATE: u32 = 48_000;
/// Mixer channel count: stereo.
pub const CHANNELS: usize = 2;
/// 10 ms of audio per chunk.
pub const CHUNK_FRAMES: usize = 480;
/// Interleaved stereo f32 samples.
pub type Chunk = Arc<Vec<f32>>;

/// A lock-free `f32` shared across the mix thread and the UI, stored as its bit pattern in an
/// `AtomicU32`. Used for the per-channel fader, balance and duck multipliers, which the callback
/// reads every 10 ms tick while settings write them.
#[derive(Default)]
pub struct AtomicF32(AtomicU32);
impl AtomicF32 {
    /// A new cell holding `v`.
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    /// The current value.
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
    /// Stores `v`. Relaxed: the mix only needs "a recent value", not an ordering with other writes.
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed)
    }
}

/// Number of independent output mixes (OBS has 6 audio tracks).
pub const MAX_TRACKS: usize = 6;

/// Audio monitoring mode (what OBS calls "Audio Monitoring").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorMode {
    Off = 0,
    MonitorOnly = 1,
    MonitorAndOutput = 2,
}

/// Ceiling of the post-mix master brickwall limiter, in dBFS (-0.8 dB, the mixer mockup's
/// LIMITER readout). It is a compile-time constant: the lane ships a fixed ceiling, and the state
/// JSON reports this value so the UI never invents a threshold.
pub const MASTER_LIMITER_THRESHOLD_DB: f32 = -0.8;

/// Release time constant of the master limiter, in milliseconds. One-pole, so the gain is ~63 %
/// of the way back to unity after this long and effectively there within ~4x.
pub const MASTER_LIMITER_RELEASE_MS: f32 = 120.0;

/// The limiter ceiling as a linear full-scale amplitude (`10^(dB/20)`, ~0.912 for -0.8 dBFS).
///
/// Exposed so the FFI, the tests and any future meter agree on one number instead of each
/// recomputing the curve.
pub fn master_limiter_ceiling() -> f32 {
    let db = MASTER_LIMITER_THRESHOLD_DB.min(0.0);
    10f32.powf(db / 20.0)
}

/// A lookahead-free brickwall peak limiter for the master bus.
///
/// # Algorithm
/// For every sample, with `ceiling` the linear ceiling:
///
/// ```text
/// target = if |x| > ceiling { ceiling / |x| } else { 1.0 }
/// gain   = min(gain, target)                 // instant attack: |x * gain| <= ceiling, always
/// gain   = 1 - (1 - gain) * release          // one-pole release toward unity, per sample
/// y      = (x * gain).clamp(-ceiling, ceiling)
/// ```
///
/// The attack is per sample rather than slewed, which is what makes it a *brickwall*: the output
/// is bounded by construction and the clamp only absorbs float rounding. A slewed attack would
/// overshoot on the transient that follows the step, and a lookahead (delay the signal, ramp the
/// gain early) costs a buffer plus latency — neither is worth it for a 0.8 dB ceiling. The
/// audible consequence is that a peak just over the ceiling is turned down on its own sample
/// instead of being faded into: at most an 0.8 dB step for a 0 dBFS sample, and only while it is
/// over. Nothing steps *up* (the release is smoothed), so there is no click on recovery.
///
/// `process` also guards NaN: `|NaN| > ceiling` is false, so a NaN sample is passed through by the
/// multiply (a finite mix never becomes NaN here) and the gain state stays finite.
#[derive(Clone, Copy, Debug)]
pub struct MasterLimiter {
    /// Linear gain, 0.0..=1.0.
    gain: f32,
    /// Per-sample one-pole retention for the release (0 < release < 1).
    release: f32,
}

impl Default for MasterLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl MasterLimiter {
    /// A limiter at unity gain, with the one-pole release set from [`MASTER_LIMITER_RELEASE_MS`] at
    /// the engine's sample rate.
    pub fn new() -> Self {
        let step = 1.0 / (MASTER_LIMITER_RELEASE_MS / 1000.0 * SAMPLE_RATE as f32);
        Self {
            gain: 1.0,
            release: (-step).exp(),
        }
    }

    /// The gain the limiter is holding right now (1.0 = unity, not limiting).
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Returns the gain to unity without a step in the signal path (used by tests and by a future
    /// "reset" control; the mix tick never calls it).
    pub fn reset(&mut self) {
        self.gain = 1.0;
    }

    /// Limits `samples` in place to `ceiling` (linear) and returns the **lowest** gain used, which
    /// is the tick's gain reduction (`1.0` means the limiter never engaged).
    pub fn process(&mut self, samples: &mut [f32], ceiling: f32) -> f32 {
        // A ceiling outside (0, 1] cannot be a brickwall: fall back to full scale instead of
        // trusting a bad number. NaN is excluded by `is_finite`.
        let ceiling = if ceiling.is_finite() && ceiling > 0.0 {
            ceiling.min(1.0)
        } else {
            1.0
        };
        let release = self.release.clamp(0.0, 1.0);
        let mut gain = self.gain;
        let mut lowest = gain;
        for s in samples.iter_mut() {
            let peak = s.abs();
            let target = if peak > ceiling { ceiling / peak } else { 1.0 };
            if target < gain {
                // Instant attack: the ceiling is exact, never approached.
                gain = target;
            } else {
                // Release toward unity; never above it. Snap the last inaudible
                // fraction so a long quiet passage returns to bit-exact unity
                // instead of an exponential asymptote that never lands on 1.0.
                gain = 1.0 - (1.0 - gain) * release;
                // -0.0087 dB is below any audible residual; snapping there keeps
                // a long quiet passage bit-identical without a denormal crawl.
                if (1.0 - gain) < 1e-3 {
                    gain = 1.0;
                }
            }
            let y = *s * gain;
            *s = y.clamp(-ceiling, ceiling);
            if gain < lowest {
                lowest = gain;
            }
        }
        self.gain = gain;
        lowest
    }
}

/// Levels accumulated since the UI last looked, per stereo side, so a meter
/// drawn at 60 Hz never misses a peak from the 100 Hz mixer.
#[derive(Default)]
pub struct LevelTap {
    peak: [AtomicF32; 2],
    sumsq: [AtomicF32; 2],
    count: AtomicU32,
}

/// Peak and RMS (linear, per side) since the previous `take`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    pub peak: [f32; 2],
    pub rms: [f32; 2],
}

impl LevelTap {
    fn feed(&self, interleaved: &[f32]) {
        let mut pk = [0f32; 2];
        let mut sq = [0f32; 2];
        for (i, s) in interleaved.iter().enumerate() {
            let side = i % 2;
            pk[side] = pk[side].max(s.abs());
            sq[side] += s * s;
        }
        for side in 0..2 {
            if pk[side] > self.peak[side].get() {
                self.peak[side].set(pk[side]);
            }
            self.sumsq[side].set(self.sumsq[side].get() + sq[side]);
        }
        self.count
            .fetch_add((interleaved.len() / 2) as u32, Ordering::Relaxed);
    }

    /// Levels since the last call; `None` if **no mixer tick ran** between the two calls.
    ///
    /// A tick with no audio still feeds silence, so a silent channel returns `Some` with zero
    /// peaks: the meter falls to zero instead of freezing on the last value. That is a fresh
    /// reading, not a replay of an earlier one; the pushed signal itself is returned to exactly
    /// one `take`.
    pub fn take(&self) -> Option<Levels> {
        let n = self.count.swap(0, Ordering::Relaxed);
        if n == 0 {
            return None;
        }
        let mut l = Levels::default();
        for side in 0..2 {
            l.peak[side] = f32::from_bits(self.peak[side].0.swap(0, Ordering::Relaxed));
            let sq = f32::from_bits(self.sumsq[side].0.swap(0, Ordering::Relaxed));
            l.rms[side] = (sq / n as f32).sqrt();
        }
        Some(l)
    }
}

/// The channel a stinger's own sound plays through.
pub const STINGER_CHANNEL: &str = "stinger";

/// One mixer channel: a device, or a source that carries audio (media file,
/// capture card). Controls and meters are lock-free for the UI.
pub struct AudioChannel {
    pub id: String,
    pub name: Mutex<String>,
    volume: AtomicF32,
    /// Stereo balance, -1.0 (left) … 1.0 (right), 0.0 = centre. Applied after the fader and
    /// before the meters, the monitor sum and the track sends; see [`balance_gains`] for the law.
    balance: AtomicF32,
    muted: AtomicBool,
    /// Its source is only being looked at (lined up in studio mode, a multiview tile, a source not
    /// added yet): metered, but not mixed into anything.
    off_air: AtomicBool,
    /// Soloed: while any channel is soloed, the ones that are not are silent in every track send
    /// and in the monitor mix. Independent of `muted`; clearing it restores the previous set.
    solo: AtomicBool,
    peak: AtomicF32,
    /// Post-fader levels for the mixer meters.
    pub levels: LevelTap,
    active: AtomicBool,
    /// Bitmask of tracks this channel is mixed into (bit 0 = track 1).
    tracks: AtomicU32,
    monitor: AtomicU32,
    pub filters: Mutex<filters::FilterChain>,
    /// Sync offset: how long this channel is held back, in milliseconds.
    delay_ms: AtomicU32,
    delay: Mutex<DelayLine>,
    buffer: Arc<SampleRing>,
    permanent: bool,
    /// Extra gain multiplier the Soundboard applies to duck this channel while a pad plays
    /// (1.0 = no ducking). Separate from `volume` so ducking doesn't fight the user's fader.
    duck: AtomicF32,
    /// What the last tick multiplied by, so a change can be a ramp. NaN before the first one.
    applied_gain: AtomicF32,
}

impl AudioChannel {
    fn new(id: &str, name: &str, permanent: bool) -> Self {
        Self {
            id: id.to_string(),
            name: Mutex::new(name.to_string()),
            volume: AtomicF32::new(1.0),
            balance: AtomicF32::new(0.0),
            muted: AtomicBool::new(false),
            off_air: AtomicBool::new(false),
            solo: AtomicBool::new(false),
            peak: AtomicF32::default(),
            levels: LevelTap::default(),
            active: AtomicBool::new(false),
            tracks: AtomicU32::new(1),
            monitor: AtomicU32::new(MonitorMode::Off as u32),
            filters: Mutex::new(filters::FilterChain::default()),
            delay_ms: AtomicU32::new(0),
            delay: Mutex::new(DelayLine::default()),
            buffer: Arc::new(SampleRing::new()),
            permanent,
            duck: AtomicF32::new(1.0),
            applied_gain: AtomicF32::new(f32::NAN),
        }
    }
    /// The fader, 0.0 (silent) to 2.0 (double).
    pub fn volume(&self) -> f32 {
        self.volume.get()
    }
    /// Sets the fader, clamped to 0.0..=2.0.
    pub fn set_volume(&self, v: f32) {
        self.volume.set(v.clamp(0.0, 2.0))
    }
    /// Stereo balance: -1.0 (hard left) … 1.0 (hard right), 0.0 = centre.
    pub fn balance(&self) -> f32 {
        self.balance.get()
    }
    /// Sets the stereo balance, clamped to -1.0..=1.0. NaN is ignored so the mix cannot become
    /// NaN; the channel keeps its previous balance.
    pub fn set_balance(&self, v: f32) {
        if !v.is_nan() {
            self.balance.set(v.clamp(-1.0, 1.0))
        }
    }
    /// Whether the fader is muted. A muted channel is silent in every track send and in monitoring.
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }
    /// Whether this channel is off-air: its source is not in the heard audio path (only lined up,
    /// tiled or tried out), so the mix silences it. Set by the engine from the scene sync, not by
    /// the user.
    pub fn off_air(&self) -> bool {
        self.off_air.load(Ordering::Relaxed)
    }
    /// Marks this channel off-air or back on it. The engine drives this from the scene sync.
    pub fn set_off_air(&self, off: bool) {
        self.off_air.store(off, Ordering::Relaxed)
    }
    /// Mutes or unmutes the channel.
    pub fn set_muted(&self, m: bool) {
        self.muted.store(m, Ordering::Relaxed)
    }
    /// Soloed: while any channel is soloed, a channel that is not is silent in every track send
    /// and in monitoring.
    pub fn solo(&self) -> bool {
        self.solo.load(Ordering::Relaxed)
    }
    /// Sets solo. This never changes `muted` or the fader: clearing the last solo restores the
    /// exact set that was audible before, so the round trip is lossless.
    pub fn set_solo(&self, s: bool) {
        self.solo.store(s, Ordering::Relaxed)
    }
    /// Current ducking multiplier (1.0 = none).
    pub fn duck(&self) -> f32 {
        self.duck.get()
    }
    /// Set by the Soundboard: a smoothed 0.0-1.0 multiplier applied on top of the fader while a
    /// pad plays, so a mic (or any chosen channel) ducks instead of fighting the pad for headroom.
    pub fn set_duck(&self, v: f32) {
        self.duck.set(v.clamp(0.0, 1.0))
    }
    /// Peak of the last chunk after filters and gain, 0.0 to 1.0+.
    pub fn peak(&self) -> f32 {
        self.peak.get()
    }
    /// Whether something is actually feeding this channel.
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
    /// Audio queued for the mixer, in milliseconds (buffer health).
    pub fn buffered_ms(&self) -> f32 {
        self.buffer.used_samples() as f32 / CHANNELS as f32 / SAMPLE_RATE as f32 * 1000.0
    }
    /// Samples this channel's capture handoff discarded: the ring was full (the mixer stopped
    /// draining), or the reader trimmed the queue to the mixer's 60 ms hold. Cumulative. The old
    /// code dropped both silently; a UI/soak can read this without touching the callback.
    pub fn dropped_samples(&self) -> u64 {
        self.buffer.dropped_samples()
    }

    /// The audio sync offset in milliseconds (see [`Self::set_delay_ms`]).
    pub fn delay_ms(&self) -> u32 {
        self.delay_ms.load(Ordering::Relaxed)
    }
    /// Holds the channel back (audio sync offset), 0 to `MAX_DELAY_MS`.
    pub fn set_delay_ms(&self, ms: u32) {
        self.delay_ms.store(ms.min(MAX_DELAY_MS), Ordering::Relaxed)
    }

    /// Bitmask of the output tracks (of [`MAX_TRACKS`]) this channel is sent to.
    pub fn tracks(&self) -> u32 {
        self.tracks.load(Ordering::Relaxed)
    }
    /// Sets the track-send bitmask; bits beyond [`MAX_TRACKS`] are dropped.
    pub fn set_tracks(&self, mask: u32) {
        self.tracks
            .store(mask & ((1 << MAX_TRACKS) - 1), Ordering::Relaxed)
    }
    /// What OBS calls "Audio Monitoring": whether this channel is heard in the local monitor.
    pub fn monitor(&self) -> MonitorMode {
        match self.monitor.load(Ordering::Relaxed) {
            1 => MonitorMode::MonitorOnly,
            2 => MonitorMode::MonitorAndOutput,
            _ => MonitorMode::Off,
        }
    }
    /// Sets the monitoring mode.
    pub fn set_monitor(&self, m: MonitorMode) {
        self.monitor.store(m as u32, Ordering::Relaxed)
    }
    /// Feeds interleaved 48 kHz stereo samples (for sources that already
    /// produce 48 kHz, e.g. FFmpeg-decoded media).
    pub fn push(&self, samples: &[f32]) {
        self.active.store(true, Ordering::Relaxed);
        self.buffer.push(samples);
    }
}

/// Longest sync offset a channel accepts.
pub const MAX_DELAY_MS: u32 = 5000;

/// Holds audio back by a fixed time, one mixer chunk at a time.
#[derive(Default)]
pub struct DelayLine {
    buf: VecDeque<f32>,
}

impl DelayLine {
    /// Replaces `io` with the same amount of audio, `delay` samples
    /// (interleaved, a multiple of the channel count) later.
    pub fn process(&mut self, io: &mut [f32], delay: usize) {
        if delay == 0 && self.buf.is_empty() {
            return;
        }
        self.buf.extend(io.iter().copied());
        // A shortened delay drops the audio that is now surplus.
        let keep = delay + io.len();
        if self.buf.len() > keep {
            let excess = self.buf.len() - keep;
            self.buf.drain(..excess - excess % CHANNELS);
        }
        let ready = self.buf.len().saturating_sub(delay).min(io.len());
        for (o, s) in io.iter_mut().zip(self.buf.drain(..ready)) {
            *o = s;
        }
        io[ready..].fill(0.0);
    }
}

/// Which built-in capture stream a device switch targets.
///
/// `Output` is Desktop Audio (an output device captured through WASAPI loopback); `Input` is
/// Mic/Aux. Extra device channels and the monitor output own their own devices and are not
/// reachable through [`Mixer::set_device`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceKind {
    Input,
    Output,
    /// The monitoring output (what the user hears), switchable live like the other two
    /// (AUDIT-LINK-FULL §14.15).
    Monitor,
}

impl DeviceKind {
    /// Every slot, in the order the state array uses.
    pub(crate) const ALL: [Self; 3] = [Self::Input, Self::Output, Self::Monitor];

    pub(crate) const fn index(self) -> usize {
        match self {
            Self::Input => 0,
            Self::Output => 1,
            Self::Monitor => 2,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Input => "microphone",
            Self::Output => "desktop audio device",
            Self::Monitor => "monitoring device",
        }
    }
}

/// Why a device switch was refused. On every variant the previous device, if any, is still open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceSwitchError {
    /// The engine's audio device thread is not running (audio was never started, or it stopped).
    NotRunning,
    /// The device could not be opened (not found, busy, unsupported format); `message` is the
    /// reason and names the device that is still in use.
    Open(String),
    /// The device thread did not answer in time. The switch may still complete later.
    Timeout,
}

impl std::fmt::Display for DeviceSwitchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning => write!(f, "the audio device thread is not running"),
            Self::Open(message) => write!(f, "{message}"),
            Self::Timeout => write!(f, "the audio device thread did not answer in time"),
        }
    }
}

impl std::error::Error for DeviceSwitchError {}

/// The devices the engine is capturing from *right now* (not the settings snapshot, which a live
/// switch does not rewrite). `None` means the system default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SelectedDevices {
    pub desktop: Option<String>,
    pub mic: Option<String>,
    pub monitor: Option<String>,
}

// ---------------------------------------------------------------------------
// Device hot-plug (AUDIT-LINK-FULL §14.15)
//
// The audio device thread owns the cpal streams and cannot be joined by every UI change, so it also
// becomes the thing that watches the OS: once a second it enumerates the devices it cares about, and
// a pure state machine decides whether to follow a changed system default, fall back when the chosen
// device disappears, or return to it when it comes back. Keeping the decision pure means every rule
// below is tested without a sound card.

/// One poll's view of the OS: device labels in enumeration order, and which one is the default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceEnumeration {
    pub labels: Vec<String>,
    pub default: Option<String>,
}

/// How often the device thread re-enumerates. One second: a user plugging a headset does not need the
/// switch in under a second, and three enumerations a second (desktop, mic, monitor) would be three
/// times the COM work for no audible gain. A *stream error* is handled separately and faster (the
/// device thread's 50 ms tick), which is the case where latency matters.
pub const DEVICE_POLL: Duration = Duration::from_secs(1);

/// Backoff before an open of the *same* target is retried after it failed (§14.15). The fallback to
/// another target is never delayed by it.
const DEVICE_RETRY: Duration = Duration::from_secs(5);

/// The live state of one device slot, as published for the UI and the counters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceSlotState {
    /// What the user selected; `None` = "Default" (follow the system default).
    pub selected: Option<String>,
    /// The device actually open (its OS label), `None` when nothing is.
    pub open: Option<String>,
    /// The system default seen at the last poll.
    pub default_seen: Option<String>,
    /// Bumped on every successful (re)open; a UI can tell a re-open from a stale name.
    pub generation: u64,
    /// The system default changed and the selection was "Default", so it was followed.
    pub followed: u64,
    /// The open device disappeared or its stream failed.
    pub lost: u64,
    /// A device we fell back from came back and was reopened.
    pub returned: u64,
    /// The last open/stream error, or why the slot gave up reopening (cleared on a successful open).
    pub error: Option<String>,
}

/// What the watchdog decides to do for one slot on one poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeviceStep {
    Nothing,
    /// The system default changed (and the selection is "Default"): open this.
    Follow(Option<String>),
    /// The open device vanished: open the system default and say which device was lost.
    FallBack {
        lost: String,
    },
    /// A device we fell back from is back: reopen it.
    Return {
        device: String,
    },
    /// The stream reported an error (a driver/format change): reopen the current target.
    Reopen,
}

/// How many consecutive **reopen-after-error** attempts one target gets before the watchdog gives
/// up on it (AUDIT-LINK-FULL §14.15).
///
/// A device that is genuinely re-enumerating (a driver restart, a USB interface redetecting) needs
/// no wait for the first couple of tries. A device that opens and immediately errors on every open
/// (VB-Audio Voicemeeter VAIO at a 480-frame buffer was the report) must not be reopened at the
/// 50 ms tick rate: the error callback would log ~20 lines a second for ever. Five attempts, with
/// the delay below, are enough to cover a re-enumeration and bounded to a few seconds.
pub(crate) const REOPEN_MAX_ATTEMPTS: u32 = 5;

/// A stream that survives this long resets the consecutive-failure count: the next error is a new
/// fault, not a continuation of an open-error loop.
pub(crate) const STREAM_HEALTHY: Duration = Duration::from_secs(5);

/// The wait before the `attempt`-th consecutive reopen-after-error (1-based): two immediate
/// attempts, then 250 ms, 1 s, 5 s. After `REOPEN_MAX_ATTEMPTS` the target is given up, not
/// delayed, so the schedule is bounded by `attempts`, not by wall time.
pub(crate) fn reopen_delay(attempt: u32) -> Duration {
    match attempt {
        0..=2 => Duration::ZERO,
        3 => Duration::from_millis(250),
        4 => Duration::from_secs(1),
        _ => Duration::from_secs(5),
    }
}

/// What the watchdog should do with an observed stream error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReopenAction {
    /// The wait is over: open the target now (and count the attempt).
    Retry,
    /// Not due yet: keep the error flagged and try on a later tick.
    Wait,
    /// The target has failed enough times: stop reopening it and tell the user once.
    GiveUp,
    /// Already given up (a late error from the dead stream): drop the flag silently.
    Ignored,
}

/// Consecutive reopen-after-error bookkeeping for one slot, keyed by target (AUDIT-LINK-FULL
/// §14.15). Times are the device thread's monotonic milliseconds.
#[derive(Default)]
pub(crate) struct ReopenState {
    /// The target (device label, or "" for the system default) the count belongs to.
    key: String,
    /// Reopen attempts since the last healthy stream or target change.
    attempts: u32,
    /// No attempt before this time (`None` = due now).
    next_at_ms: Option<u64>,
    /// When the current stream was opened, to reset after `STREAM_HEALTHY`.
    opened_at_ms: Option<u64>,
    /// Gave up on this target: no more reopens until it changes or a stream survives.
    gave_up: bool,
}

impl ReopenState {
    /// One observed stream error for `key` at `now_ms`. Pure, so the schedule is tested without a
    /// sound card or a clock.
    pub(crate) fn on_error(&mut self, key: &str, now_ms: u64) -> ReopenAction {
        // A different target is a different problem: a real unplug's fallback, or the device coming
        // back by label, must never be delayed by the failing target's backoff.
        if self.key != key {
            *self = Self {
                key: key.to_string(),
                ..Self::default()
            };
        }
        // The stream that just failed is dead: take its open time. If it had been alive long
        // enough, this is a new fault and the count starts over; either way there is no live
        // stream to judge on the ticks that follow while a backoff is pending.
        if let Some(t) = self.opened_at_ms.take() {
            if now_ms.saturating_sub(t) >= STREAM_HEALTHY.as_millis() as u64 {
                self.attempts = 0;
                self.next_at_ms = None;
                self.gave_up = false;
            }
        }
        if self.gave_up {
            return ReopenAction::Ignored;
        }
        let attempt = self.attempts + 1;
        if attempt > REOPEN_MAX_ATTEMPTS {
            self.gave_up = true;
            return ReopenAction::GiveUp;
        }
        let due = *self
            .next_at_ms
            .get_or_insert_with(|| now_ms + reopen_delay(attempt).as_millis() as u64);
        if now_ms < due {
            return ReopenAction::Wait;
        }
        self.next_at_ms = None;
        self.attempts = attempt;
        ReopenAction::Retry
    }

    /// Records that an open succeeded at `now_ms`; a stream that then survives `STREAM_HEALTHY`
    /// resets the count at its next error.
    pub(crate) fn opened(&mut self, now_ms: u64) {
        self.opened_at_ms = Some(now_ms);
    }

    /// Whether this slot gave up on exactly `key`: the poll must not quietly reopen it through a
    /// FallBack/Return. A different target (a new default, the user's other device) is allowed.
    pub(crate) fn gave_up_for(&self, key: &str) -> bool {
        self.gave_up && self.key == key
    }
}

/// The device a poll step would open, as the key the reopen guard uses: the label for a named
/// device, the (current or new) system default for Follow/FallBack.
fn step_key(step: &DeviceStep, state: &DeviceSlotState, default: Option<&str>) -> Option<String> {
    match step {
        DeviceStep::Nothing => None,
        DeviceStep::Follow(_) | DeviceStep::FallBack { .. } => default.map(str::to_string),
        DeviceStep::Return { device } => Some(device.clone()),
        DeviceStep::Reopen => state.open.clone().or_else(|| state.selected.clone()),
    }
}

/// The one user-visible sentence when a target is given up: which device, how many times, and what
/// the user can do. It is the slot's `error` and the notice text (AUDIT-LINK-FULL §14.15).
pub(crate) fn device_failure_message(kind: DeviceKind, target: Option<&str>) -> String {
    let who = match target {
        Some(label) => format!("\"{label}\""),
        None => "the system default audio device".to_string(),
    };
    format!(
        "Lost the sound from {who}, and {REOPEN_MAX_ATTEMPTS} tries to get it back didn't work. Check \
         it in Windows sound settings, or choose another one in Settings ({})",
        kind.label()
    )
}

/// One user-visible device event (AUDIT-LINK-FULL §14.15): what happened, on which slot, and whether
/// it is an error. The engine turns these into notifications; the log carries the same text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceNotice {
    pub kind: DeviceKind,
    pub message: String,
    pub error: bool,
    /// Monotonic count of notices since start, so a UI can drop the ones it has shown.
    pub serial: u64,
}

/// A device slot as the engine publishes it (kind + live state).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceState {
    pub kind: DeviceKind,
    pub state: DeviceSlotState,
}

/// The rule, pure: given a slot's state, the OS's current view and whether the open stream reported
/// an error, what should the device thread do?
///
/// The policy, and why:
/// * the **system default is followed only when the user's selection is "Default"** — an explicit
///   choice is a deliberate routing decision (a stream PC's interface, a specific headset) and
///   silently moving it when Windows picks another default would hijack it;
/// * a **selected device that disappears falls back to the default** rather than leaving a dead
///   track, and the state remembers the selection so the device is returned to when it comes back;
/// * an **empty enumeration is not evidence** that every device vanished (a COM hiccup), so nothing
///   is torn down on it.
pub(crate) fn device_step(
    state: &DeviceSlotState,
    seen: &DeviceEnumeration,
    stream_failed: bool,
) -> DeviceStep {
    if stream_failed {
        return DeviceStep::Reopen;
    }
    if seen.labels.is_empty() {
        return DeviceStep::Nothing;
    }
    match &state.selected {
        None => {
            // "Default": follow the OS default whenever we are not already on it (nothing open
            // yet, the default moved, a fallback that failed, or a label the OS renamed).
            if state.open != seen.default {
                DeviceStep::Follow(seen.default.clone())
            } else {
                DeviceStep::Nothing
            }
        }
        Some(name) => {
            let present = seen.labels.iter().any(|l| l == name);
            match state.open.as_deref() {
                Some(open) if open == name => {
                    if present {
                        DeviceStep::Nothing
                    } else {
                        DeviceStep::FallBack { lost: name.clone() }
                    }
                }
                // Open on the fallback: return to the selection the moment it is back.
                Some(_) => {
                    if present {
                        DeviceStep::Return {
                            device: name.clone(),
                        }
                    } else {
                        DeviceStep::Nothing
                    }
                }
                // Nothing open (a failed fallback): retry the selection, else the default.
                None => {
                    if present {
                        DeviceStep::Return {
                            device: name.clone(),
                        }
                    } else {
                        DeviceStep::FallBack { lost: name.clone() }
                    }
                }
            }
        }
    }
}

/// The per-slot state plus the notice ring, shared between the device thread and the UI.
#[derive(Default)]
struct DeviceWatch {
    slots: [DeviceSlotState; 3],
    notices: VecDeque<DeviceNotice>,
    next_serial: u64,
}

/// Notices kept for the UI; older ones are dropped (a flapping device cannot grow memory).
const DEVICE_NOTICE_CAP: usize = 32;

/// Appends a notice to `watch` (bounded), logging it once. A run of identical messages from one slot
/// is collapsed: a device that is plugged and unplugged ten times must not fill the UI with noise.
/// A channel with a device of its own, such as one of a GoXLR's.
struct ExtraInput {
    channel: Arc<AudioChannel>,
    name: String,
    device: String,
    loopback: bool,
    stream: Option<cpal::Stream>,
    health: Arc<StreamHealth>,
    /// Not before this, so a device that opens and stops at once is not opened in a loop.
    next_try: Option<Instant>,
    /// The user was told that it is silent.
    told: bool,
}

impl ExtraInput {
    fn new(channel: Arc<AudioChannel>, e: &ferrous_core::ExtraAudioInput) -> Self {
        Self {
            channel,
            name: e.name.clone(),
            device: e.device.clone(),
            loopback: e.loopback,
            stream: None,
            health: Arc::default(),
            next_try: None,
            told: false,
        }
    }

    fn due(&self, now: Instant) -> bool {
        (self.stream.is_none() || self.health.failed.load(Ordering::Relaxed))
            && self.next_try.is_none_or(|at| now >= at)
    }

    fn open(&mut self, host: &cpal::Host, now: Instant) -> Result<(), String> {
        self.next_try = Some(now + DEVICE_RETRY);
        if self.stream.take().is_some() {
            log::warn!("\"{}\" stopped: {}", self.name, self.health.reason());
        }
        self.health.failed.store(false, Ordering::Relaxed);
        let (device, buffer) = (Some(self.device.as_str()), self.channel.buffer.clone());
        let opened = if self.loopback {
            open_desktop(host, device, buffer, &self.health)
        } else {
            open_mic(host, device, buffer, &self.health)
        };
        self.channel.active.store(opened.is_ok(), Ordering::Relaxed);
        self.stream = Some(opened.map_err(|e| format!("{e:#}"))?.0);
        Ok(())
    }
}

/// Opens what is not running, and tells the user once when a channel falls silent and once when it
/// is back. They used to be opened a single time, at the start: a GoXLR that was plugged in later,
/// or held by another app, stayed silent without a word.
fn tend_extras(extras: &mut [ExtraInput], host: &cpal::Host, mixer: &Mixer, now: Instant) {
    let (mut silent, mut back, mut why) = (Vec::new(), Vec::new(), String::new());
    for e in extras.iter_mut().filter(|e| e.due(now)) {
        match e.open(host, now) {
            Ok(()) if e.told => {
                e.told = false;
                back.push(e.name.clone());
            }
            Ok(()) => {}
            Err(error) if !e.told => {
                e.told = true;
                log::warn!("\"{}\" unavailable: {error}", e.name);
                why = plain_open_error(&error);
                silent.push(e.name.clone());
            }
            Err(_) => {}
        }
    }
    if !silent.is_empty() {
        let message = extras_silent(&silent, &why);
        mixer.push_device_notice(DeviceKind::Output, message, true);
    }
    if !back.is_empty() {
        let message = format!("Sound is back from {}", listed(&back));
        mixer.push_device_notice(DeviceKind::Output, message, false);
    }
}

/// "System", "System and Game", "System, Game and Chat".
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn extras_silent(names: &[String], why: &str) -> String {
    format!(
        "No sound from {}: {why}. Ferrous Studio keeps trying.",
        listed(names)
    )
}

/// AUDCLNT_E_DEVICE_IN_USE: an app opened the device in exclusive mode.
const DEVICE_IN_USE: u32 = 0x8889_000A;

fn held_by_another_app(error: &str) -> bool {
    error.contains(&(DEVICE_IN_USE as i32).to_string())
}

/// The same words for desktop sound and monitoring: they use one device, and it is one problem.
fn held_message(kind: DeviceKind) -> String {
    let what = match kind {
        DeviceKind::Input => "microphone",
        DeviceKind::Output | DeviceKind::Monitor => "speakers or headphones",
    };
    format!(
        "Another app is keeping your {what} to itself, so Ferrous Studio can't use the sound. Close \
         that app, or turn off exclusive mode for the device in Windows' sound settings."
    )
}

/// What to say when `what` could not be opened.
fn open_failed(kind: DeviceKind, what: &str, error: &str) -> String {
    if held_by_another_app(error) {
        log::warn!("audio device: {error}");
        return held_message(kind);
    }
    format!("{what} unavailable: {}", plain_open_error(error))
}

/// Why a device did not open, in words. Windows has no text for its own sound errors, so all the
/// user saw was a number. The number goes to the log.
fn plain_open_error(error: &str) -> String {
    const KNOWN: [(u32, &str); 5] = [
        (
            DEVICE_IN_USE,
            "another app is keeping it to itself. Close that app, or turn off exclusive mode for the \
             device in Windows' sound settings",
        ),
        // AUDCLNT_E_DEVICE_INVALIDATED
        (0x8889_0004, "it was unplugged or turned off"),
        // AUDCLNT_E_UNSUPPORTED_FORMAT
        (0x8889_0008, "it uses a sound format that doesn't work here"),
        // AUDCLNT_E_SERVICE_NOT_RUNNING
        (0x8889_0010, "Windows' sound service isn't running"),
        // E_ACCESSDENIED
        (
            0x8007_0005,
            "Windows doesn't allow it. Check the microphone settings under Privacy & security",
        ),
    ];
    for (code, words) in KNOWN {
        if error.contains(&(code as i32).to_string()) {
            log::warn!("audio device: {error}");
            return words.to_string();
        }
    }
    error.to_string()
}

fn push_notice(watch: &mut DeviceWatch, kind: DeviceKind, message: String, error: bool) {
    let repeated = watch
        .notices
        .back()
        .is_some_and(|n| n.kind == kind && n.message == message);
    if repeated {
        return;
    }
    if error {
        log::warn!("audio {}: {message}", kind.label());
    } else {
        log::info!("audio {}: {message}", kind.label());
    }
    watch.next_serial += 1;
    let serial = watch.next_serial;
    watch.notices.push_back(DeviceNotice {
        kind,
        message,
        error,
        serial,
    });
    while watch.notices.len() > DEVICE_NOTICE_CAP {
        watch.notices.pop_front();
    }
}

/// A stream's health, shared between its real-time error callback and the device thread.
///
/// The callback only sets [`StreamHealth::failed`] and bumps [`StreamHealth::errors`]. It never
/// formats or logs: a device that errors on every buffer (50-100 times a second) then costs two
/// atomics per report instead of a `String` allocation and the logger's lock on a real-time thread
/// (F4). The device thread's 50 ms tick turns that into one line per state change with the number
/// of reports it suppressed (see [`take_stream_error`]).
#[derive(Default)]
struct StreamHealth {
    /// Set by the stream's error callback; cleared by the device thread when it handles the error.
    failed: AtomicBool,
    /// Error reports since the device thread last logged this slot's failure.
    errors: AtomicU64,
    /// What the last failure was, for the log and the notice.
    why: Mutex<Option<cpal::ErrorKind>>,
}

impl StreamHealth {
    /// One report from a stream, on its real-time thread.
    ///
    /// The library sends remarks the same way as failures: a skipped buffer (which a virtual device
    /// such as Voicemeeter reports whenever its own engine hiccups), a refused thread priority, a
    /// default device that was followed. The stream plays on after those, and reopening it for them
    /// ended in a healthy device being given up.
    fn report(&self, kind: cpal::ErrorKind) {
        use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
        if matches!(kind, Xrun | RealtimeDenied | DeviceChanged) {
            return;
        }
        if let Some(mut why) = self.why.try_lock() {
            *why = Some(kind);
        }
        self.failed.store(true, Ordering::Relaxed);
        self.errors.fetch_add(1, Ordering::Relaxed);
    }

    /// The last failure in words, for the log.
    fn reason(&self) -> String {
        self.why
            .lock()
            .map_or_else(|| "unknown".into(), |k| k.to_string())
    }
}

/// The device thread's per-tick read of a slot's health.
///
/// Returns `Some(n)` exactly once per failure episode, where `n` is the number of reports the
/// callback accumulated since the stream was last healthy (at least 1). While the stream stays
/// failed it returns `None`, so a callback that fires every buffer logs one line, not 50-100/s.
/// When the device thread clears the flag (a reopen attempt, a switch or a give-up) the next call
/// resets the episode and its counter.
fn take_stream_error(health: &StreamHealth, reported: &mut bool) -> Option<u64> {
    if !health.failed.load(Ordering::Relaxed) {
        if *reported {
            *reported = false;
            health.errors.store(0, Ordering::Relaxed);
        }
        return None;
    }
    if *reported {
        return None;
    }
    *reported = true;
    Some(health.errors.swap(0, Ordering::Relaxed).max(1))
}

/// One switch request, handled on the thread that owns the cpal streams.
struct DeviceCommand {
    kind: DeviceKind,
    /// `None` selects the system default device.
    device: Option<String>,
    reply: Sender<Result<(), String>>,
}

/// How long [`Mixer::set_device`] waits for the device thread. Opening a WASAPI stream is
/// normally milliseconds; a hung driver is reported instead of blocking the caller forever.
const DEVICE_SWITCH_TIMEOUT: Duration = Duration::from_secs(5);

/// The set of mixer channels. Source channels disappear automatically once
/// the source that feeds them is dropped.
pub struct Mixer {
    channels: Mutex<Vec<Arc<AudioChannel>>>,
    /// Per-track master peaks (L/R), for meters.
    pub master_peak: [AtomicF32; 2],
    /// Track 1 levels for a master meter.
    pub master_levels: LevelTap,
    /// Post-mix gain for every track and the monitor mix (linear, 1.0 = 0 dB).
    master_volume: AtomicF32,
    /// Mutes the post-mix master without moving the fader (same rule as a
    /// channel's mute: the fader keeps its position, unmuting restores it).
    master_muted: AtomicBool,
    /// Master monitoring mode: what the monitor *device* plays from the post-fader, post-limiter
    /// master bus. Independent of every channel's `monitor` (see [`Mixer::set_master_monitor`]).
    master_monitor: AtomicU32,
    /// The master limiter's measured gain reduction in dB (>= 0), decaying for the UI.
    limiter_reduction: AtomicF32,
    /// Live device selection, updated by a successful switch.
    devices: Mutex<SelectedDevices>,
    /// Commands for the thread that owns the cpal streams; `None` until an engine starts.
    device_tx: Mutex<Option<Sender<DeviceCommand>>>,
    /// Per-slot generations/counters and the user-visible device notices (§14.15).
    watch: Mutex<DeviceWatch>,
    /// EBU R 128 metering of every track and the master (see [`loudness`]).
    loudness: LoudnessTap,
    /// Listens in while a rehearsal is made (see [`rehearse`]).
    stem_tap: Mutex<Option<Arc<rehearse::StemTap>>>,
    /// A rehearsal that is being watched, heard on the monitor device only.
    playback: Mutex<Option<Arc<rehearse::Playback>>>,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            channels: Mutex::default(),
            master_peak: [AtomicF32::default(), AtomicF32::default()],
            master_levels: LevelTap::default(),
            master_volume: AtomicF32::new(1.0),
            master_muted: AtomicBool::new(false),
            master_monitor: AtomicU32::new(MonitorMode::Off as u32),
            limiter_reduction: AtomicF32::default(),
            devices: Mutex::default(),
            device_tx: Mutex::default(),
            watch: Mutex::default(),
            loudness: LoudnessTap::default(),
            stem_tap: Mutex::default(),
            playback: Mutex::default(),
        }
    }
}

impl Mixer {
    /// Has `tap` collect what the channels put on its track, or ends that.
    pub fn set_stem_tap(&self, tap: Option<Arc<rehearse::StemTap>>) {
        *self.stem_tap.lock() = tap;
    }
    /// Plays `playback` on the monitor device and nowhere else, or ends that.
    pub fn set_playback(&self, playback: Option<Arc<rehearse::Playback>>) {
        *self.playback.lock() = playback;
    }
    /// Snapshot of channels in display order.
    pub fn channels(&self) -> Vec<Arc<AudioChannel>> {
        self.channels.lock().clone()
    }

    /// Refills `out` with the live channel list in display order, dropping source channels whose
    /// source is gone. The buffer is reused (grow-only), so the 10 ms mix tick does not allocate;
    /// this also merges the old `retain` + `channels()` into one lock acquisition.
    fn channels_into(&self, out: &mut Vec<Arc<AudioChannel>>) {
        let mut chans = self.channels.lock();
        chans.retain(|c| c.permanent || Arc::strong_count(c) > 1);
        out.clear();
        out.extend(chans.iter().cloned());
    }
    /// The channel with this id, if it exists.
    pub fn channel(&self, id: &str) -> Option<Arc<AudioChannel>> {
        self.channels.lock().iter().find(|c| c.id == id).cloned()
    }
    /// Returns the existing channel with this id or creates a source channel.
    pub fn source_channel(&self, id: &str, name: &str) -> Arc<AudioChannel> {
        let mut chans = self.channels.lock();
        if let Some(c) = chans.iter().find(|c| c.id == id) {
            *c.name.lock() = name.to_string();
            return c.clone();
        }
        let c = Arc::new(AudioChannel::new(id, name, false));
        chans.push(c.clone());
        c
    }
    fn add_permanent(&self, id: &str, name: &str, volume: f32) -> Arc<AudioChannel> {
        let c = Arc::new(AudioChannel::new(id, name, true));
        c.set_volume(volume);
        self.channels.lock().push(c.clone());
        c
    }

    /// Master gain applied after the per-channel mix: linear, clamped to 0.0..=2.0 (1.0 = 0 dB).
    pub fn master_volume(&self) -> f32 {
        self.master_volume.get()
    }
    /// Sets the master gain (linear, clamped to 0.0..=2.0). NaN is ignored so the mix cannot
    /// become NaN; the fader keeps its previous value.
    pub fn set_master_volume(&self, volume: f32) {
        if !volume.is_nan() {
            self.master_volume.set(volume.clamp(0.0, 2.0));
        }
    }
    /// True while the post-mix master is muted.
    pub fn master_muted(&self) -> bool {
        self.master_muted.load(Ordering::Relaxed)
    }
    /// Mutes the post-mix master. The fader is untouched, so unmuting restores
    /// exactly the gain it showed; the meters still read the pre-mute mix.
    pub fn set_master_muted(&self, muted: bool) {
        self.master_muted.store(muted, Ordering::Relaxed);
    }

    /// What the monitor device plays from the master bus (see the module's "Master monitor").
    ///
    /// This is a property of the *master*, not of any channel: no channel's [`MonitorMode`] is
    /// read or written by [`Mixer::set_master_monitor`].
    pub fn master_monitor(&self) -> MonitorMode {
        match self.master_monitor.load(Ordering::Relaxed) {
            1 => MonitorMode::MonitorOnly,
            2 => MonitorMode::MonitorAndOutput,
            _ => MonitorMode::Off,
        }
    }

    /// Sets the master monitor mode.
    ///
    /// * `Off` — the monitor device plays only the channels that are monitoring themselves.
    /// * `MonitorOnly` — the monitor device plays only the limited master; the per-channel monitor
    ///   sum is not sent while this is on (the channel modes themselves are left alone).
    /// * `MonitorAndOutput` — the monitor device plays the per-channel monitor sum plus the
    ///   limited master.
    ///
    /// Outputs (every track send) are identical in all three modes: the master bus is what the
    /// stream and the recording carry, so auditing it must not remove it from them. The master
    /// mute silences the master contribution to the monitor (the channel sends keep their own
    /// mutes), so "monitor the master" never lies about what is being sent.
    pub fn set_master_monitor(&self, mode: MonitorMode) {
        self.master_monitor.store(mode as u32, Ordering::Relaxed);
    }

    /// The master limiter's ceiling in dBFS. Fixed at [`MASTER_LIMITER_THRESHOLD_DB`] (-0.8 dB);
    /// there is no setter in this lane, and the state JSON reports this value.
    pub fn master_limiter_threshold_db(&self) -> f32 {
        MASTER_LIMITER_THRESHOLD_DB
    }

    /// The master limiter's current gain reduction in dB, `0.0` when it is not limiting. Measured
    /// on the program bus (track 1) after the master fader and mute; the value holds the highest
    /// reduction of the last tick and decays with the meter ballistics (~300 ms), so a 30 Hz
    /// readout never misses a transient.
    pub fn limiter_reduction_db(&self) -> f32 {
        self.limiter_reduction.get()
    }

    /// Records the lowest gain the limiter used this tick, as a decaying dB reduction.
    fn note_limiter_gain(&self, gain: f32) {
        let reduction = if !gain.is_finite() || gain >= 1.0 {
            0.0
        } else {
            -20.0 * gain.max(1e-6).log10()
        };
        decay(&self.limiter_reduction, reduction);
    }

    /// EBU R 128 loudness of every track and of the master, as of the last publish.
    ///
    /// This is a snapshot of atomics: it never blocks the mixer and never waits for the analysis
    /// thread. Poll it at **1-4 Hz**: the reading is recomputed every 250 ms while the programme is
    /// under an hour old, and less often as the history grows (see the [`loudness`] module docs);
    /// `updated_ms` says how old the numbers are.
    ///
    /// The master slot is the stream track (track 1) after the master fader, the same signal as
    /// [`Mixer::master_peak`]. A track nobody mixes is not fed, so its reading goes stale rather
    /// than reading silence: compare `updated_ms` with [`Mixer::loudness_clock_ms`] to tell.
    /// `None` means "below the -70 LUFS absolute gate or not enough audio", never -inf.
    pub fn loudness(&self) -> Loudness {
        self.loudness.report()
    }

    /// The master reading: track 1 after the master fader. See [`Mixer::loudness`].
    pub fn master_loudness(&self) -> LoudnessSnapshot {
        let mut snapshot = self.loudness.snapshot(MASTER_SLOT);
        // The limiter atomics are live (100 Hz), unlike the 2 Hz loudness publish; read them now so
        // the reduction bar animates at the UI's frame rate.
        snapshot.limiter_reduction_db = self.limiter_reduction_db();
        snapshot.limiter_threshold_db = self.master_limiter_threshold_db();
        snapshot
    }

    /// Whether the mix tick feeds the loudness meter (default on). Off costs one atomic load per
    /// tick and leaves the last reading in place.
    pub fn loudness_enabled(&self) -> bool {
        self.loudness.enabled()
    }

    /// See [`Mixer::loudness_enabled`].
    pub fn set_loudness_enabled(&self, on: bool) {
        self.loudness.set_enabled(on);
    }

    /// Forgets what was measured so far, on every track and the master. For a new stream or recording:
    /// the average since the app was opened says nothing about it.
    pub fn reset_loudness(&self) {
        self.loudness.reset();
    }

    /// Chunks the meter never analysed (the analysis thread fell behind, or the meter was off).
    /// A healthy session keeps this at 0.
    pub fn loudness_dropped_chunks(&self) -> u64 {
        self.loudness.dropped()
    }

    /// The meter's monotonic clock, in milliseconds. `updated_ms` in a [`LoudnessSnapshot`] is on
    /// the same clock, so `clock - updated_ms` is the age of that reading.
    pub fn loudness_clock_ms(&self) -> u64 {
        self.loudness.clock_ms()
    }

    /// Starts the loudness analysis thread (the engine does this at startup).
    pub(crate) fn start_loudness(&self) {
        self.loudness.start();
    }

    /// Stops and joins the loudness analysis thread.
    pub(crate) fn stop_loudness(&self) {
        self.loudness.shutdown();
    }

    /// Chunks waiting for the analysis thread (tests: proves what a mix tick fed).
    #[cfg(test)]
    pub(crate) fn loudness_queued(&self) -> usize {
        self.loudness.queued()
    }

    /// The device currently feeding `kind`; `None` means the system default (or none is open).
    pub fn selected_device(&self, kind: DeviceKind) -> Option<String> {
        let devices = self.devices.lock();
        match kind {
            DeviceKind::Input => devices.mic.clone(),
            DeviceKind::Output => devices.desktop.clone(),
            DeviceKind::Monitor => devices.monitor.clone(),
        }
    }
    /// Records the live selection (device thread only).
    fn set_selected_device(&self, kind: DeviceKind, device: Option<String>) {
        let mut devices = self.devices.lock();
        match kind {
            DeviceKind::Input => devices.mic = device,
            DeviceKind::Output => devices.desktop = device,
            DeviceKind::Monitor => devices.monitor = device,
        }
    }

    /// Every device slot's live state (§14.15), for the engine's status snapshot: which label is
    /// open (`None` = system default or nothing), its generation, and the follow/lost/returned
    /// counters.
    pub fn device_states(&self) -> Vec<AudioDeviceState> {
        let watch = self.watch.lock();
        [DeviceKind::Input, DeviceKind::Output, DeviceKind::Monitor]
            .into_iter()
            .map(|kind| AudioDeviceState {
                kind,
                state: watch.slots[kind.index()].clone(),
            })
            .collect()
    }

    /// One slot's live state (device thread).
    pub(crate) fn device_state(&self, kind: DeviceKind) -> DeviceSlotState {
        self.watch.lock().slots[kind.index()].clone()
    }

    /// Replaces one slot's state (device thread).
    pub(crate) fn set_device_state(&self, kind: DeviceKind, state: DeviceSlotState) {
        self.watch.lock().slots[kind.index()] = state;
    }

    /// User-visible device notices since the last take (§14.15), oldest first.
    pub fn take_device_notices(&self) -> Vec<DeviceNotice> {
        self.watch.lock().notices.drain(..).collect()
    }

    /// Records a notice: logged once (the same message twice in a row is not repeated) and kept for
    /// the UI, bounded at [`DEVICE_NOTICE_CAP`]. The device thread is the only caller.
    pub(crate) fn push_device_notice(&self, kind: DeviceKind, message: String, error: bool) {
        push_notice(&mut self.watch.lock(), kind, message, error);
    }

    /// Applies one [`DeviceStep`] together with the result of the open attempt it asked for:
    /// updates the published state, the counters, and (for automatic changes and failures) the
    /// user-visible notice. Split from the device thread so a fake device source can drive it.
    pub(crate) fn apply_device_step(
        &self,
        kind: DeviceKind,
        step: &DeviceStep,
        opened: Result<String, String>,
    ) {
        let unheard = self.nobody_listens(kind);
        let in_use = opened
            .as_ref()
            .err()
            .is_some_and(|e| held_by_another_app(e));
        let opened = opened.map_err(|e| plain_open_error(&e));
        let mut watch = self.watch.lock();
        let mut notice: Option<(String, bool)> = None;
        {
            let state = &mut watch.slots[kind.index()];
            match step {
                DeviceStep::Nothing => {}
                DeviceStep::Follow(_) => match opened {
                    Ok(label) => {
                        let recovered = state.error.take().is_some();
                        state.open = Some(label.clone());
                        state.generation += 1;
                        // The first ever open is an adoption of the default, not a change the user
                        // needs told; only a later move is announced and counted.
                        if state.generation > 1 {
                            state.followed += 1;
                            notice = Some((
                                if recovered {
                                    format!("the system default \"{label}\" is available again")
                                } else {
                                    format!("the system default moved to \"{label}\"")
                                },
                                false,
                            ));
                        }
                    }
                    Err(e) => {
                        // The old stream is still open (a new default could not be opened), so
                        // the slot keeps reporting it; only the error is new.
                        state.error = Some(e.clone());
                        notice =
                            Some((format!("can't use the new default sound device: {e}"), true));
                    }
                },
                DeviceStep::FallBack { lost } => match opened {
                    Ok(label) => {
                        let first = state.generation == 0;
                        state.open = Some(label.clone());
                        state.generation += 1;
                        state.lost += 1;
                        state.error = None;
                        notice = Some((
                            if first {
                                format!(
                                    "selected device \"{lost}\" was not found; using the system \
                                     default \"{label}\""
                                )
                            } else {
                                format!(
                                    "\"{lost}\" was disconnected; using the system default \
                                     \"{label}\" until it comes back"
                                )
                            },
                            true,
                        ));
                    }
                    Err(e) => {
                        let first = state.generation == 0;
                        state.open = None;
                        state.lost += 1;
                        state.error = Some(e.clone());
                        notice = Some((
                            format!(
                                "{} and no default could be opened: {e}",
                                if first {
                                    format!("selected device \"{lost}\" is not available")
                                } else {
                                    format!("\"{lost}\" was disconnected")
                                }
                            ),
                            true,
                        ));
                    }
                },
                DeviceStep::Return { device } => match opened {
                    Ok(label) => {
                        state.open = Some(label.clone());
                        state.generation += 1;
                        state.error = None;
                        if state.generation > 1 {
                            state.returned += 1;
                            notice = Some((format!("\"{label}\" is back; returned to it"), false));
                        }
                    }
                    Err(e) => {
                        // The fallback is still open; the selected device's return failed.
                        state.error = Some(e.clone());
                        notice = Some((
                            format!("\"{device}\" is back but could not be opened: {e}"),
                            true,
                        ));
                    }
                },
                DeviceStep::Reopen => match opened {
                    Ok(label) => {
                        state.open = Some(label.clone());
                        state.generation += 1;
                        state.error = None;
                        notice = Some((
                            format!("\"{label}\" stopped for a moment and is back"),
                            true,
                        ));
                    }
                    Err(e) => {
                        state.open = None;
                        state.error = Some(e.clone());
                        notice = Some((format!("could not reopen the device: {e}"), true));
                    }
                },
            }
        }
        if in_use {
            notice = Some((held_message(kind), true));
        }
        if let Some((message, error)) = notice {
            if !(error && unheard) {
                push_notice(&mut watch, kind, message, error);
            }
        }
    }

    /// A failure of the monitoring device while no headphone button is on. It is open all the time,
    /// but a warning about it would be about something the user doesn't use. The retry says it as
    /// soon as they do.
    fn nobody_listens(&self, kind: DeviceKind) -> bool {
        kind == DeviceKind::Monitor
            && self.master_monitor() == MonitorMode::Off
            && self
                .channels
                .lock()
                .iter()
                .all(|c| c.monitor() == MonitorMode::Off)
    }

    /// Records a user-requested switch that succeeded (device thread).
    pub(crate) fn note_device_switch(
        &self,
        kind: DeviceKind,
        selected: Option<String>,
        label: String,
    ) {
        self.set_selected_device(kind, selected.clone());
        let mut watch = self.watch.lock();
        let state = &mut watch.slots[kind.index()];
        state.selected = selected;
        state.open = Some(label);
        state.generation += 1;
        state.error = None;
    }

    /// Records a refused user switch: the previous device is still open (§14.15).
    pub(crate) fn note_device_error(&self, kind: DeviceKind, message: String) {
        self.watch.lock().slots[kind.index()].error = Some(message.clone());
        if self.nobody_listens(kind) {
            return;
        }
        self.push_device_notice(kind, message, true);
    }

    /// Records that the watchdog gave up on the open stream: the slot is honestly silent (no open
    /// device) and the reason is the slot's `error` and one notice naming the device (§14.15). The
    /// user's selection is kept, so picking it again (or a different device) is still possible.
    pub(crate) fn note_device_failure(&self, kind: DeviceKind, message: String) {
        let mut watch = self.watch.lock();
        let state = &mut watch.slots[kind.index()];
        state.open = None;
        state.error = Some(format!("keeps failing: {message}"));
        state.lost += 1;
        push_notice(&mut watch, kind, message, true);
    }

    /// Switches the input (Mic/Aux), output (Desktop Audio loopback) or monitoring device.
    ///
    /// `device` is a label from [`list_input_devices`] / [`list_output_devices`]; `None` selects
    /// the system default. The new stream is opened and started before the previous one is
    /// dropped, so on failure nothing audible changes and the error says which device is still
    /// in use. Blocks until the device thread answers (bounded by five seconds): call it from a
    /// worker thread, not from a 60 Hz timer.
    ///
    /// The switch is live only: it does not rewrite the settings snapshot, so a later
    /// `apply_settings` with a different `audio.*_device` still restarts the audio engine.
    pub fn set_device(
        &self,
        kind: DeviceKind,
        device: Option<&str>,
    ) -> Result<(), DeviceSwitchError> {
        let tx = self
            .device_tx
            .lock()
            .clone()
            .ok_or(DeviceSwitchError::NotRunning)?;
        let (reply, answer) = crossbeam_channel::bounded(1);
        tx.send(DeviceCommand {
            kind,
            device: device.map(str::to_string),
            reply,
        })
        .map_err(|_| DeviceSwitchError::NotRunning)?;
        match answer.recv_timeout(DEVICE_SWITCH_TIMEOUT) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(message)) => Err(DeviceSwitchError::Open(message)),
            Err(_) => Err(DeviceSwitchError::Timeout),
        }
    }
}

/// Samples one capture channel may hold: 1 s of 48 kHz stereo (96,000 samples, 384 kB).
///
/// Stated because it is the maximum backlog the handoff will hold. The mix thread trims it to its
/// 60 ms hold every tick, so this is only reached after a mixer stall.
const CAPTURE_RING_SAMPLES: usize = SAMPLE_RATE as usize * CHANNELS;

/// The lock-free, allocation-free handoff between one capture callback and the mix thread.
///
/// Single producer (the device callback's [`SampleRing::push`]) and single consumer (the mix
/// thread's [`SampleRing::drain`]). Samples live in a fixed `Vec<AtomicU32>` allocated once; the
/// head/tail indices carry the happens-before, so the per-sample accesses are relaxed and the ring
/// needs no `unsafe`:
///
/// * producer: read `head` with Acquire (sees freed slots), write the slots Relaxed, publish `tail`
///   with Release;
/// * consumer: read `tail` with Acquire (sees the slot writes), read the slots Relaxed, publish
///   `head` with Release.
///
/// **Overflow drops the newest samples**: the writer cannot move the reader-owned `head` without a
/// second writer (a CAS between both sides). The reader trims to its 60 ms hold on every drain, so
/// after a full ring it discards the stale head within one tick and live audio resumes within two
/// (≤ 20 ms); the dropped samples are counted. A partial stereo frame is never enqueued.
struct SampleRing {
    slots: Box<[AtomicU32]>,
    /// Read position in samples; written only by the consumer.
    head: AtomicUsize,
    /// Write position in samples; written only by the producer.
    tail: AtomicUsize,
    /// Samples discarded: the producer's overflow (ring full) and the consumer's trim to the
    /// mixer's hold. Cumulative.
    dropped: AtomicU64,
    /// The mix thread's own state (see [`Settle`]); nobody else takes the lock.
    settle: Mutex<Settle>,
}

/// Keeps a channel from staying late.
///
/// Sound leaves the ring exactly as fast as it arrives, so whatever once piled up (a hitch of the mix
/// thread, a stream that opened with a burst) stayed there for good, and everything heard from that
/// channel was up to 60 ms behind the picture until the program closed. What was *never* needed over
/// a whole window is pure delay: it is taken out, cross-faded so there is no click.
struct Settle {
    /// The least that was left over after a tick of this window, in samples.
    least: usize,
    ticks: u32,
    /// What stays as a cushion against uneven delivery, in samples.
    cushion: usize,
    /// Ticks since sound was last taken out.
    since: u32,
    /// Ticks in a row that found too little.
    dry: u32,
}

impl Settle {
    /// Three seconds of 10 ms ticks.
    const WINDOW: u32 = 300;
    /// One tick; also the smallest delay worth taking out.
    const STEP: usize = CHUNK_FRAMES * CHANNELS;
    const MAX_CUSHION: usize = 4 * Self::STEP;
    /// Running dry this soon after sound was taken out means too much was.
    const TRIAL: u32 = 3_000;
    /// Dry for longer than this is a device that went quiet, not one that is uneven.
    const PAUSE: u32 = 10;

    const fn new() -> Self {
        Self {
            least: usize::MAX,
            ticks: 0,
            cushion: Self::STEP,
            since: Self::TRIAL,
            dry: 0,
        }
    }

    /// One tick found `used` samples and wants `want`. Returns how many to leave out now.
    fn tick(&mut self, used: usize, want: usize) -> usize {
        self.since = self.since.saturating_add(1);
        if used < want {
            self.dry += 1;
            self.least = 0;
        } else {
            if (1..=Self::PAUSE).contains(&self.dry) && self.since < Self::TRIAL {
                self.cushion = (self.cushion + Self::STEP).min(Self::MAX_CUSHION);
            }
            self.dry = 0;
            self.least = self.least.min(used - want);
        }
        self.ticks += 1;
        if self.ticks < Self::WINDOW {
            return 0;
        }
        let excess = self.least.saturating_sub(self.cushion);
        self.least = usize::MAX;
        self.ticks = 0;
        // `used - want >= least`, so this much is there to leave out.
        if excess < Self::STEP || used < want + excess {
            return 0;
        }
        self.since = 0;
        excess - excess % CHANNELS
    }
}

impl SampleRing {
    fn new() -> Self {
        let slots = (0..CAPTURE_RING_SAMPLES)
            .map(|_| AtomicU32::new(0))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            slots,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            dropped: AtomicU64::new(0),
            settle: Mutex::new(Settle::new()),
        }
    }

    /// Producer side: the capture callback. Never allocates, never blocks.
    fn push(&self, samples: &[f32]) {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let used = tail.wrapping_sub(head).min(CAPTURE_RING_SAMPLES);
        let free = CAPTURE_RING_SAMPLES - used;
        // Whole frames only, so a stereo pair is never split across the overflow boundary.
        let fit = free - free % CHANNELS;
        let want = samples.len() - samples.len() % CHANNELS;
        let n = want.min(fit);
        let mut at = tail;
        for &s in &samples[..n] {
            self.slots[at % CAPTURE_RING_SAMPLES].store(s.to_bits(), Ordering::Relaxed);
            at = at.wrapping_add(1);
        }
        self.tail.store(at, Ordering::Release);
        if n < samples.len() {
            // Drop the newest samples (see the struct comment); never grow, never block.
            self.dropped
                .fetch_add((samples.len() - n) as u64, Ordering::Relaxed);
        }
    }

    /// Consumer side: the mix thread. Trims the queue to `max_queue` samples (the mixer's hold),
    /// copies what fits into `out`, and leaves the rest for the next tick.
    fn drain(&self, out: &mut [f32], max_queue: usize) {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Relaxed);
        let used = tail.wrapping_sub(head).min(CAPTURE_RING_SAMPLES);
        let keep = max_queue - max_queue % CHANNELS;
        let drop = used.saturating_sub(keep);
        let drop = drop - drop % CHANNELS;
        let take = (used - drop).min(out.len());
        let take = take - take % CHANNELS;
        let start = head.wrapping_add(drop);
        for (i, o) in out[..take].iter_mut().enumerate() {
            *o = f32::from_bits(
                self.slots[start.wrapping_add(i) % CAPTURE_RING_SAMPLES].load(Ordering::Relaxed),
            );
        }
        out[take..].fill(0.0);
        let skip = self.settle.lock().tick(used - drop, out.len());
        if skip > 0 {
            // Fade from the sound that is due to the sound `skip` later, over this one tick.
            let frames = (take / CHANNELS) as f32;
            for (i, o) in out[..take].iter_mut().enumerate() {
                let later = f32::from_bits(
                    self.slots[start.wrapping_add(skip + i) % CAPTURE_RING_SAMPLES]
                        .load(Ordering::Relaxed),
                );
                let t = ((i / CHANNELS) as f32 + 0.5) / frames;
                *o += (later - *o) * t;
            }
        }
        self.head
            .store(start.wrapping_add(skip + take), Ordering::Release);
        if drop > 0 {
            self.dropped.fetch_add(drop as u64, Ordering::Relaxed);
        }
    }

    /// Samples waiting (a gauge; the consumer may advance while it is read).
    fn used_samples(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Relaxed);
        tail.wrapping_sub(head).min(CAPTURE_RING_SAMPLES)
    }

    fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Receives mixed audio for one track.
struct Subscriber {
    track: usize,
    tx: Sender<Chunk>,
    /// Chunks this subscriber's queue could not take (a consumer more than ~2 s behind). Counted
    /// here, where they are lost, and read by the output so a stop report can say the sound lost
    /// time even though the file's timeline stays correct (`aresample=async=1` fills the gap).
    dropped: Arc<AtomicU64>,
}

/// Owns the mixer and its device/mix threads; dropping it stops them.
pub struct AudioEngine {
    pub mixer: Arc<Mixer>,
    subscribers: Arc<Mutex<Vec<Subscriber>>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioEngine {
    /// Builds the mixer with the permanent channels (Desktop Audio, Mic/Aux and any extra inputs),
    /// publishes the device selections, and spawns the cpal device thread and the mix thread. The
    /// returned engine owns the stop flag and join handles; dropping it stops the threads.
    pub fn start(settings: &AudioSettings) -> Self {
        let mixer = Arc::new(Mixer::default());
        let desktop = mixer.add_permanent("desktop", "Desktop Audio", settings.desktop_volume);
        let mic = mixer.add_permanent("mic", "Mic/Aux", settings.mic_volume);
        // Extra channels (e.g. GoXLR channels): each is a named device, opened the same way as
        // Desktop Audio (loopback) or Mic/Aux (input). Created here so they exist as mixer
        // channels (with the right name/volume/mute/tracks) even before their stream opens, the
        // same as the two built-in channels.
        let extras: Vec<(Arc<AudioChannel>, ferrous_core::ExtraAudioInput)> = settings
            .extra_inputs
            .iter()
            .map(|e| {
                let ch = mixer.add_permanent(&e.id, &e.name, e.volume);
                ch.set_muted(e.muted);
                ch.set_tracks(e.tracks);
                ch.filters.lock().set(&e.filters);
                (ch, e.clone())
            })
            .collect();
        let subscribers: Arc<Mutex<Vec<Subscriber>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));

        let monitor: Arc<Mutex<Option<Sender<Chunk>>>> = Arc::default();
        // Runtime device switches are posted here and handled on the thread that owns the cpal
        // streams (a `cpal::Stream` is not `Send`, so it can never leave that thread).
        let (device_tx, device_rx) = crossbeam_channel::unbounded::<DeviceCommand>();
        *mixer.device_tx.lock() = Some(device_tx);
        *mixer.devices.lock() = SelectedDevices {
            desktop: non_empty(settings.desktop_device.as_deref()),
            mic: non_empty(settings.mic_device.as_deref()),
            monitor: non_empty(settings.monitor_device.as_deref()),
        };
        // Publish the *selections* before any device opens, so the watchdog's first poll already
        // knows whether each slot follows the system default or a named device.
        for (kind, selected) in [
            (DeviceKind::Input, non_empty(settings.mic_device.as_deref())),
            (
                DeviceKind::Output,
                non_empty(settings.desktop_device.as_deref()),
            ),
            (
                DeviceKind::Monitor,
                non_empty(settings.monitor_device.as_deref()),
            ),
        ] {
            mixer.set_device_state(
                kind,
                DeviceSlotState {
                    selected,
                    ..DeviceSlotState::default()
                },
            );
        }
        // cpal streams live on their own thread for their whole life.
        let device_thread = {
            let stop = stop.clone();
            let monitor = monitor.clone();
            let mixer = mixer.clone();
            let settings = settings.clone();
            thread::Builder::new()
                .name("audio-devices".into())
                .spawn(move || {
                    let host = cpal::default_host();
                    let mut streams = DeviceStreams::default();
                    // One health record per slot, set by the stream's error callback. It is the
                    // fast path for a device that was invalidated (unplugged, driver or format
                    // change): the loop sees it on its next 50 ms tick instead of waiting for the
                    // one-second enumeration. The callback only touches atomics; the tick logs.
                    let health: [Arc<StreamHealth>; 3] =
                        std::array::from_fn(|_| Arc::new(StreamHealth::default()));
                    let opened = |kind: DeviceKind, target: Option<&str>| {
                        open_slot(
                            &host,
                            kind,
                            target,
                            &desktop,
                            &mic,
                            &monitor,
                            &health[kind.index()],
                        )
                    };
                    if settings.desktop_enabled {
                        match opened(DeviceKind::Output, settings.desktop_device.as_deref()) {
                            Ok((stream, label)) => {
                                store_stream(
                                    &mut streams,
                                    DeviceKind::Output,
                                    &desktop,
                                    &mic,
                                    stream,
                                );
                                mixer.note_device_switch(
                                    DeviceKind::Output,
                                    non_empty(settings.desktop_device.as_deref()),
                                    label,
                                );
                            }
                            Err(e) => {
                                log::warn!("desktop audio unavailable: {e}");
                                mixer.note_device_error(
                                    DeviceKind::Output,
                                    open_failed(DeviceKind::Output, "desktop audio", &format!("{e:#}")),
                                );
                            }
                        }
                    }
                    if settings.mic_enabled {
                        match opened(DeviceKind::Input, settings.mic_device.as_deref()) {
                            Ok((stream, label)) => {
                                store_stream(
                                    &mut streams,
                                    DeviceKind::Input,
                                    &desktop,
                                    &mic,
                                    stream,
                                );
                                mixer.note_device_switch(
                                    DeviceKind::Input,
                                    non_empty(settings.mic_device.as_deref()),
                                    label,
                                );
                            }
                            Err(e) => {
                                log::warn!("microphone unavailable: {e}");
                                mixer.note_device_error(
                                    DeviceKind::Input,
                                    open_failed(DeviceKind::Input, "microphone", &format!("{e:#}")),
                                );
                            }
                        }
                    }
                    let mut extras: Vec<ExtraInput> = extras
                        .iter()
                        .filter(|(_, e)| e.enabled && !e.device.trim().is_empty())
                        .map(|(ch, e)| ExtraInput::new(ch.clone(), e))
                        .collect();
                    tend_extras(&mut extras, &host, &mixer, Instant::now());
                    // Monitoring output: plays the mix of channels set to monitor. Kept open even
                    // when nothing is being monitored (the mixer then sends no chunks at all, so
                    // the callback just writes silence): tearing a WASAPI stream down and reopening
                    // it per monitoring toggle would open the device from the mixer thread, which
                    // can block for hundreds of ms and glitch every other output.
                    match opened(DeviceKind::Monitor, settings.monitor_device.as_deref()) {
                        Ok((stream, label)) => {
                            streams.monitor = Some(stream);
                            mixer.note_device_switch(
                                DeviceKind::Monitor,
                                non_empty(settings.monitor_device.as_deref()),
                                label,
                            );
                        }
                        Err(e) => {
                            log::info!("audio monitoring unavailable: {e}");
                            mixer.note_device_error(
                                DeviceKind::Monitor,
                                open_failed(DeviceKind::Monitor, "audio monitoring", &format!("{e:#}")),
                            );
                        }
                    }
                    // The watchdog (§14.15). A command is answered immediately; the OS is
                    // re-enumerated once a second; a stream error is handled on the next 50 ms
                    // tick. A failed open is retried on a five-second backoff, keyed by the target,
                    // so a user who leaves a device unplugged does not cost an open attempt a
                    // second (and a *different* target — the fallback — is still tried at once).
                    const TICK: Duration = Duration::from_millis(50);
                    let mut last_poll = Instant::now();
                    let mut watch = device_watch::DeviceWatch::start();
                    let mut retry: [Option<(String, Instant)>; 3] = Default::default();
                    // The reopen-after-error schedule is separate from `retry` (which covers failed
                    // *opens*): a stream that opens and then errors immediately would clear the
                    // open backoff on every success, which is exactly the VB-Audio loop this
                    // prevents (AUDIT-LINK-FULL §14.15).
                    let mut reopen: [ReopenState; 3] =
                        std::array::from_fn(|_| ReopenState::default());
                    // Whether each slot's current failure episode has already been logged. The
                    // stream's error callback may fire on every buffer; the tick logs once.
                    let mut error_reported = [false; 3];
                    let clock = Instant::now();
                    let now_ms = || clock.elapsed().as_millis() as u64;
                    // A capture channel the settings turned off is not watched: it has no stream to
                    // lose, and the watchdog must never open a device the user disabled.
                    let watched = [settings.mic_enabled, settings.desktop_enabled, true];
                    while !stop.load(Ordering::Relaxed) {
                        match device_rx.recv_timeout(TICK) {
                            Ok(command) => {
                                let result = apply_device_command(
                                    &host,
                                    &command,
                                    &mixer,
                                    &desktop,
                                    &mic,
                                    &monitor,
                                    &mut streams,
                                    &health,
                                );
                                // The caller may have stopped waiting (timeout); that is fine.
                                let _ = command.reply.send(result);
                                // A deliberate switch starts from a clean slate: neither the old
                                // target's open backoff nor its reopen count follows the new one.
                                let k = command.kind.index();
                                reopen[k] = ReopenState::default();
                                retry[k] = None;
                                health[k].failed.store(false, Ordering::Relaxed);
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                        tend_extras(&mut extras, &host, &mixer, Instant::now());
                        for kind in DeviceKind::ALL {
                            let k = kind.index();
                            if !watched[k] {
                                health[k].failed.store(false, Ordering::Relaxed);
                                error_reported[k] = false;
                                continue;
                            }
                            // The callback only raised a flag and counted the reports; log one
                            // line per failure episode with the number it suppressed.
                            if let Some(n) = take_stream_error(&health[k], &mut error_reported[k]) {
                                log::warn!(
                                    "audio {}: the stream stopped ({n} report(s) since it was last healthy): {}",
                                    kind.label(),
                                    health[k].reason()
                                );
                            }
                            // Leave the flag raised while a backoff is pending, so the error is not
                            // lost; consume it on the attempt (or on give-up).
                            if !health[k].failed.load(Ordering::Relaxed) {
                                continue;
                            }
                            let state = mixer.device_state(kind);
                            let key = step_target(&DeviceStep::Reopen, &state).unwrap_or_default();
                            match reopen[k].on_error(&key, now_ms()) {
                                ReopenAction::Wait => {}
                                ReopenAction::Ignored => {
                                    health[k].failed.store(false, Ordering::Relaxed);
                                }
                                ReopenAction::GiveUp => {
                                    health[k].failed.store(false, Ordering::Relaxed);
                                    let target =
                                        state.open.as_deref().or(state.selected.as_deref());
                                    let message = device_failure_message(kind, target);
                                    // `note_device_failure` logs the same sentence once.
                                    mixer.note_device_failure(kind, message);
                                    drop_stream(&mut streams, kind, &desktop, &mic, &monitor);
                                }
                                ReopenAction::Retry => {
                                    health[k].failed.store(false, Ordering::Relaxed);
                                    watch_device(
                                        &host,
                                        kind,
                                        DeviceStep::Reopen,
                                        &mixer,
                                        &desktop,
                                        &mic,
                                        &monitor,
                                        &mut streams,
                                        &health,
                                        &mut retry,
                                    );
                                    // Only a stream that actually exists starts the healthy clock;
                                    // the next error within STREAM_HEALTHY continues the count.
                                    if mixer.device_state(kind).open.is_some() {
                                        reopen[k].opened(now_ms());
                                    }
                                }
                            }
                        }
                        let settled = DeviceKind::ALL.into_iter().all(|k| {
                            !watched[k.index()] || mixer.device_state(k).open.is_some()
                        });
                        if watch.due(last_poll, settled) {
                            last_poll = Instant::now();
                            let outputs = enumerate_devices(&host, DeviceKind::Output);
                            let inputs = enumerate_devices(&host, DeviceKind::Input);
                            *KNOWN_DEVICES.lock() =
                                Some((outputs.labels.clone(), inputs.labels.clone()));
                            for kind in DeviceKind::ALL {
                                if !watched[kind.index()] {
                                    continue;
                                }
                                let seen = if kind == DeviceKind::Input {
                                    &inputs
                                } else {
                                    &outputs
                                };
                                // An empty list is a COM hiccup, not evidence that the device went
                                // away: keep the stream and the last published default.
                                if seen.labels.is_empty() {
                                    continue;
                                }
                                let mut state = mixer.device_state(kind);
                                state.default_seen = seen.default.clone();
                                mixer.set_device_state(kind, state.clone());
                                let step = device_step(&state, seen, false);
                                if matches!(step, DeviceStep::Nothing) {
                                    continue;
                                }
                                // A target the watchdog gave up on must not be resurrected by a
                                // one-second poll: the user has been told and must choose a device
                                // (or the default must change to a different one).
                                let key = step_key(&step, &state, seen.default.as_deref())
                                    .unwrap_or_default();
                                if reopen[kind.index()].gave_up_for(&key) {
                                    continue;
                                }
                                watch_device(
                                    &host,
                                    kind,
                                    step,
                                    &mixer,
                                    &desktop,
                                    &mic,
                                    &monitor,
                                    &mut streams,
                                    &health,
                                    &mut retry,
                                );
                                // A different target (follow/fallback/return) is not the failing
                                // one: its counters and backoff start clean, and any stale error
                                // flag belongs to the stream that was just replaced.
                                let k = kind.index();
                                reopen[k] = ReopenState::default();
                                retry[k] = None;
                                health[k].failed.store(false, Ordering::Relaxed);
                                error_reported[k] = false;
                            }
                        }
                    }
                    drop((streams, extras));
                })
                .expect("spawn audio device thread")
        };

        let mix_thread = {
            let (stop, mixer, subs, mon) =
                (stop.clone(), mixer.clone(), subscribers.clone(), monitor);
            thread::Builder::new()
                .name("audio-mixer".into())
                .spawn(move || mix_loop(stop, mixer, subs, mon))
                .expect("spawn audio mixer thread")
        };
        // The loudness meter analyses on its own thread, so a slow gating pass can never delay a
        // mix tick (see `loudness.rs`).
        mixer.start_loudness();

        Self {
            mixer,
            subscribers,
            stop,
            threads: vec![device_thread, mix_thread],
        }
    }

    /// Mixed 10 ms chunks for one track (0-based). Drop the receiver to unsubscribe.
    ///
    /// The count of chunks the mixer discarded because this subscriber's queue was full is
    /// available through [`Self::subscribe_track_counted`]; this form is for callers that only
    /// play the audio (the monitor, a Link sender) and never report it.
    pub fn subscribe_track(&self, track: usize) -> Receiver<Chunk> {
        self.subscribe_track_counted(track).0
    }

    /// [`Self::subscribe_track`] plus the live counter of chunks this subscriber lost.
    ///
    /// An output hands the counter to its writer, which copies it into the output's stats; the
    /// stop report then carries `audio_chunks_dropped`. The file itself does not lose the time:
    /// with wall-clock input timestamps and `aresample=async=1` the missing span becomes silence,
    /// so the counter measures "the output could not keep up", not "the recording is short".
    pub fn subscribe_track_counted(&self, track: usize) -> (Receiver<Chunk>, Arc<AtomicU64>) {
        // ~2 s of slack before an output that stalls starts losing audio.
        let (tx, rx) = crossbeam_channel::bounded(200);
        let dropped = Arc::new(AtomicU64::new(0));
        self.subscribers.lock().push(Subscriber {
            track: track.min(MAX_TRACKS - 1),
            tx,
            dropped: dropped.clone(),
        });
        (rx, dropped)
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        // The mixer may outlive the engine (it is shared with the output side), so stop the
        // analysis thread explicitly instead of waiting for the last `Arc` to drop.
        self.mixer.stop_loudness();
    }
}

/// Hand one mixed chunk to a subscriber. A full queue means the consumer is more than ~2 s
/// behind: the chunk is counted on that subscriber (so its output can report it) and dropped, and
/// the subscription is kept. Returns false when the receiver is gone, so the caller unsubscribes.
fn deliver(sub: &Subscriber, chunk: Chunk) -> bool {
    match sub.tx.try_send(chunk) {
        Ok(()) => true,
        Err(crossbeam_channel::TrySendError::Full(_)) => {
            sub.dropped.fetch_add(1, Ordering::Relaxed);
            true
        }
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
    }
}

/// This thread's MMCSS ("Audio" class) registration, reverted on drop.
///
/// `AvSetMmThreadCharacteristicsW` returns a **process-wide kernel handle**; Windows requires
/// `AvRevertMmThreadCharacteristics` to release it, and joining the thread does not close it
/// (handles belong to the process, not to the thread that opened them). One was leaked per engine
/// start before this guard existed (AUDIT-HANDLES.md §2.4). The guard's `Drop` runs on every exit
/// path of [`mix_loop`], including a panic unwind, so the registration cannot leak.
///
/// `AvRevertMmThreadCharacteristics` also restores the thread's previous MMCSS characteristics;
/// Microsoft documents that behaviour, so there is no separate state to save or restore.
#[cfg(windows)]
struct MmcssRegistration(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for MmcssRegistration {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `AvSetMmThreadCharacteristicsW` on this thread and is
        // reverted exactly once, here.
        unsafe {
            let _ = windows::Win32::System::Threading::AvRevertMmThreadCharacteristics(self.0);
        }
    }
}

/// Registers the calling thread with the Windows multimedia scheduler (class "Audio", as OBS does)
/// so the 10 ms mix tick keeps its slot when a game saturates the CPU. `None` when the API refuses;
/// the loop then runs without MMCSS, as it did before.
#[cfg(windows)]
fn register_mmcss() -> Option<MmcssRegistration> {
    // SAFETY: plain Win32 call; the task name is a NUL-terminated UTF-16 literal and the index is
    // an out value.
    unsafe {
        let mut index = 0u32;
        let name: Vec<u16> = "Audio\0".encode_utf16().collect();
        windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW(
            windows::core::PCWSTR(name.as_ptr()),
            &mut index,
        )
        .ok()
        .map(MmcssRegistration)
    }
}

fn mix_loop(
    stop: Arc<AtomicBool>,
    mixer: Arc<Mixer>,
    subs: Arc<Mutex<Vec<Subscriber>>>,
    monitor: Arc<Mutex<Option<Sender<Chunk>>>>,
) {
    // Register with the Windows multimedia scheduler (class "Audio", as OBS does) so the 10 ms mix
    // tick keeps its slot when a game saturates the CPU. The guard reverts the registration (and
    // releases its process-wide handle) on every exit path.
    #[cfg(windows)]
    let _mmcss = register_mmcss();
    let period = Duration::from_millis(10);
    let mut next = Instant::now() + period;
    // A stall (a GPU-bound game can starve this thread) must not shorten the recording. The
    // video clock keeps wall time by advancing `frame_no` by the missed frames
    // (ferrous-engine `lib.rs`, "Advance the video clock too"); the audio timeline is just the
    // number of 10 ms chunks, so the equivalent is to *emit* the missed periods as silence.
    // The previous code deleted them (`next = now + period`), which made the track short by the
    // stall and desynchronised it from the video with no warning.
    let silence: Chunk = Arc::new(vec![0.0; CHUNK_FRAMES * CHANNELS]);
    let mut resync_ticks: u64 = 0;
    let mut resync_over_cap: u64 = 0;
    let mut dropped_full: u64 = 0;
    let mut dropped_tick: u64 = 0;
    let mut last_report = Instant::now();
    // This thread lives for the whole session, so the per-tick mix buffers are reused instead of
    // allocated fresh every 10 ms (that was up to 6 track buffers plus the monitor buffer, 7
    // mallocs + memsets 100 times a second). A chunk still held by a subscriber is parked and the
    // tick mixes into the track's spare buffer instead (see `acquire_chunk`), so a playing track
    // is never copied; `channels` is refilled in place for the same reason.
    let mut channels: Vec<Arc<AudioChannel>> = Vec::new();
    let mut pass = MixPass::new();
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        }
        next += period;
        // If we fell far behind (a stalled thread or system sleep), resync instead of bursting,
        // but keep the wall clock: the periods the old reset discarded are sent as silence, one
        // chunk per 10 ms. A long sleep cannot be replayed into the 2 s subscriber queue, so pad
        // at most that much and log the remainder (a resume is a real discontinuity anyway).
        let after = Instant::now();
        if after > next + period * 10 {
            let ticks = skip_stalled(&mut next, after, period);
            let padded = ticks.min(200);
            if padded > 0 {
                let mut guard = subs.lock();
                for _ in 0..padded {
                    guard.retain(|sub| {
                        let before = sub.dropped.load(Ordering::Relaxed);
                        let keep = deliver(sub, silence.clone());
                        dropped_full += sub.dropped.load(Ordering::Relaxed) - before;
                        keep
                    });
                }
            }
            resync_ticks += padded;
            resync_over_cap += ticks - padded;
            if ticks > padded {
                // Too long to queue, but not to account for: an output writes silence for every
                // chunk counted as dropped, so its sound keeps the length of its picture.
                for sub in subs.lock().iter() {
                    sub.dropped.fetch_add(ticks - padded, Ordering::Relaxed);
                }
            }
        }

        // One tick: refresh the reusable channel snapshot, mix, and fan out the chunks.
        let dropped_now = mix_once(&mixer, &subs, &monitor, &mut pass, &mut channels);
        dropped_tick += dropped_now;

        // Surface audio-timeline damage in the engine log: padded silence keeps the clock, a
        // full subscriber queue loses audio. Rate-limited to one line per 10 s when it happens.
        // `dropped_tick` is the per-subscriber loss on the normal path (an output's own stop
        // report carries the same counter for that output).
        if last_report.elapsed() >= Duration::from_secs(10)
            && (resync_ticks > 0 || resync_over_cap > 0 || dropped_full > 0 || dropped_tick > 0)
        {
            log::warn!(
                "audio mixer: {} tick(s) padded as silence, {} tick(s) beyond the 2 s catch-up cap, {} chunk(s) dropped on a full queue, {} this window",
                resync_ticks,
                resync_over_cap,
                dropped_full,
                dropped_tick
            );
            resync_ticks = 0;
            resync_over_cap = 0;
            dropped_full = 0;
            dropped_tick = 0;
            last_report = Instant::now();
        }
    }
}

/// The ticks a stall swallowed, with `next` (already moved past the current tick) moved on by exactly
/// those. What is left of a tick stays owed: rounding it away at every stall moved the sound by up
/// to 5 ms against the picture each time.
fn skip_stalled(next: &mut Instant, after: Instant, period: Duration) -> u64 {
    let late = (after + period).saturating_duration_since(*next);
    let ticks = (late.as_nanos() / period.as_nanos()) as u64;
    *next += Duration::from_nanos(period.as_nanos() as u64 * ticks);
    ticks
}

/// Returns a buffer for one track that no subscriber holds, so writing the next chunk never
/// copies one that is still playing.
///
/// `slot` and `spare` are the two buffers for that track. If `slot` is ours it is reused; if it
/// is still held, the two swap; if both are held (a consumer more than one tick behind), a fresh
/// pre-sized buffer replaces the older one and the shared buffer is dropped from our side (the
/// subscriber keeps it until it is done). In steady state this is a branch, no copy and no
/// allocation.
fn acquire_chunk<'a>(slot: &'a mut Chunk, spare: &mut Chunk, n: usize) -> &'a mut Vec<f32> {
    if Arc::get_mut(slot).is_some() {
        return Arc::get_mut(slot).expect("checked unique");
    }
    if Arc::get_mut(spare).is_some() {
        std::mem::swap(slot, spare);
        return Arc::get_mut(slot).expect("swapped to a unique buffer");
    }
    *spare = std::mem::replace(slot, Arc::new(vec![0.0; n]));
    Arc::get_mut(slot).expect("the replacement is unique")
}

/// The per-tick mix buffers, allocated once per mixer thread.
///
/// Keeping the pass in a struct (instead of inline in [`mix_loop`]) means the tests can drive
/// exactly the code the engine runs, with no threads and no hardware.
struct MixPass {
    scratch: Vec<f32>,
    /// One chunk per track; the buffer this tick's mix is written into.
    chunks: Vec<Chunk>,
    /// The alternate buffer per track. A chunk that a subscriber still holds is parked here (and
    /// reused when it is released) instead of being copied by `Arc::make_mut`.
    spares: Vec<Chunk>,
    /// The monitor mix (only filled while something is monitored).
    monitor: Chunk,
    /// The alternate monitor buffer, for the same reason as `spares`.
    monitor_spare: Chunk,
    /// The master brickwall limiter's gain state, continuous across ticks.
    limiter: MasterLimiter,
    /// Samples per channel that may wait in a channel's queue before it is trimmed.
    max_queue: usize,
}

impl MixPass {
    fn new() -> Self {
        let n = CHUNK_FRAMES * CHANNELS;
        Self {
            scratch: vec![0f32; n],
            chunks: (0..MAX_TRACKS).map(|_| Arc::new(vec![0.0; n])).collect(),
            spares: (0..MAX_TRACKS).map(|_| Arc::new(vec![0.0; n])).collect(),
            monitor: Arc::new(Vec::new()),
            monitor_spare: Arc::new(vec![0.0; n]),
            limiter: MasterLimiter::new(),
            // Keep at most 60 ms queued per channel so clock drift can't build latency.
            max_queue: n * 6,
        }
    }

    /// Mixes one 10 ms tick: fills the track chunks in `wanted`, the master meters and (when
    /// `monitor_open`) the monitor mix. Returns whether anything was mixed for monitoring.
    ///
    /// The solo predicate is derived from the live channel list here, once per tick: one relaxed
    /// atomic load per channel, no allocation. Solo is global, not per track, so every track send
    /// and the monitor mix see the same audible set.
    fn tick(
        &mut self,
        mixer: &Mixer,
        channels: &[Arc<AudioChannel>],
        wanted: u32,
        monitor_open: bool,
    ) -> bool {
        let n = self.scratch.len();
        let any_solo = channels.iter().any(|c| c.solo());
        // The master monitor mode decides whether a channel's own monitor send reaches the
        // monitor device at all (MonitorOnly replaces it with the master). Read once per tick.
        let master_monitor = mixer.master_monitor();
        for t in 0..self.chunks.len() {
            if wanted & (1 << t) != 0 {
                let mix = acquire_chunk(&mut self.chunks[t], &mut self.spares[t], n);
                // `resize` then `fill` is one vectorised memset per tick; `clear`/`resize` alone
                // zeroes element by element and measured 7x slower.
                mix.resize(n, 0.0);
                mix.fill(0.0);
            } else if let Some(mix) = Arc::get_mut(&mut self.chunks[t]) {
                // No subscriber consumes this track. Clear it when it is ours; never copy a chunk
                // that a just-removed subscriber still holds.
                mix.clear();
            }
        }
        let tap = mixer.stem_tap.lock().clone().filter(|t| t.begin());
        let tap_gain = match &tap {
            Some(_) if !mixer.master_muted() => mixer.master_volume(),
            _ => 0.0,
        };
        let mut any_monitor = false;
        for ch in channels {
            ch.buffer.drain(&mut self.scratch, self.max_queue);
            let delay = ch.delay_ms() as usize * SAMPLE_RATE as usize / 1000 * CHANNELS;
            // Delay always runs: it holds audio back by time, so it has to keep consuming
            // samples even while the channel is muted or unmuting would replay stale audio.
            ch.delay.lock().process(&mut self.scratch, delay);
            let muted = ch.muted();
            // Keep the filter chain running while muted: stateful filters (limiters, look-ahead,
            // RNNoise) would otherwise freeze and resume with stale state, which can be audible.
            ch.filters.lock().process(&mut self.scratch);
            // Solo silences a channel without touching its mute state or fader, so clearing the
            // last solo restores exactly the previous audible set. Mute still wins when both are
            // set. Zeroing the post-fader buffer also zeroes the meters, which is what the UI
            // shows.
            let silenced = muted || ch.off_air() || (any_solo && !ch.solo());
            let gain = if silenced {
                0.0
            } else {
                ch.volume() * ch.duck()
            };
            let mut pk = 0f32;
            // A gain that changed gets there over this tick (10 ms): in one step it is a click on
            // mute and a rasp while a fader is dragged.
            let from = ch.applied_gain.get();
            ch.applied_gain.set(gain);
            if from == gain || from.is_nan() {
                for s in self.scratch.iter_mut() {
                    *s *= gain;
                    pk = pk.max(s.abs());
                }
            } else {
                let step = (gain - from) / (n / CHANNELS) as f32;
                let mut g = from;
                for frame in self.scratch.as_chunks_mut::<CHANNELS>().0 {
                    g += step;
                    for s in frame {
                        *s *= g;
                        pk = pk.max(s.abs());
                    }
                }
            }
            // Balance sits after the fader and before the meters, the monitor sum and the track
            // sends, so every sink hears the same pan and the meters show what is sent. At centre
            // the branch is skipped entirely: the samples are untouched (bit-identical to a build
            // without balance) and the cost is one atomic load.
            let balance = ch.balance();
            if balance != 0.0 {
                let (left, right) = balance_gains(balance);
                pk = 0.0;
                for (i, s) in self.scratch.iter_mut().enumerate() {
                    *s *= if i % 2 == 0 { left } else { right };
                    pk = pk.max(s.abs());
                }
            }
            decay(&ch.peak, pk);
            ch.levels.feed(&self.scratch);
            let mode = ch.monitor();
            if mode != MonitorMode::Off
                && monitor_open
                && master_monitor != MonitorMode::MonitorOnly
            {
                let out = acquire_chunk(&mut self.monitor, &mut self.monitor_spare, n);
                if !any_monitor {
                    // First monitored channel this tick: start from silence.
                    out.resize(n, 0.0);
                    out.fill(0.0);
                    any_monitor = true;
                }
                for (m, s) in out.iter_mut().zip(&self.scratch) {
                    *m += *s;
                }
            }
            if mode == MonitorMode::MonitorOnly {
                continue;
            }
            if let Some(tap) = &tap {
                tap.add(&ch.id, ch.tracks(), &self.scratch, tap_gain);
            }
            let mask = ch.tracks() & wanted;
            for (t, chunk) in self.chunks.iter_mut().enumerate() {
                if mask & (1 << t) != 0 {
                    let mix = Arc::make_mut(chunk);
                    for (m, s) in mix.iter_mut().zip(&self.scratch) {
                        *m += *s;
                    }
                }
            }
        }
        // The master fader sits after the per-channel sum. At unity the samples are untouched
        // (no extra multiply in the hot path), so a mixer that never uses it costs nothing.
        // The master mute is a 0× gain applied at the same point: the fader keeps its position
        // and the meters above still read the pre-mute mix (the channel rule).
        let master = if mixer.master_muted() {
            0.0
        } else {
            mixer.master_volume()
        };
        for (t, chunk) in self.chunks.iter_mut().enumerate() {
            if wanted & (1 << t) == 0 {
                continue;
            }
            // The program bus is bounded by the limiter below, so it is not hard-clipped at
            // full scale first: clipping at 0 dBFS and then limiting to -0.8 dBFS would distort
            // a hot mix that the limiter can hold cleanly. Every other track keeps its clamp.
            let leave_to_limiter = t == 0 && wanted & 1 != 0;
            let mix = Arc::make_mut(chunk);
            if master == 1.0 {
                if leave_to_limiter {
                    continue;
                }
                for s in mix.iter_mut() {
                    *s = s.clamp(-1.0, 1.0);
                }
            } else {
                for s in mix.iter_mut() {
                    *s *= master;
                    if !leave_to_limiter {
                        *s = s.clamp(-1.0, 1.0);
                    }
                }
            }
        }
        // The master brickwall limiter runs on the program bus (track 1) after the fader and the
        // mute, so `master_levels`, `master_peak` and the loudness tap all read what leaves the
        // mixer. Mute and a silent mix run it on silence, where its gain releases to unity: the
        // limiter never holds gain from a signal that is no longer there.
        let mut peaks = [0f32; 2];
        if wanted & 1 != 0 {
            let ceiling = master_limiter_ceiling();
            let mix = Arc::make_mut(&mut self.chunks[0]);
            let lowest = self.limiter.process(mix, ceiling);
            for (i, s) in mix.iter().enumerate() {
                peaks[i % 2] = peaks[i % 2].max(s.abs());
            }
            mixer.note_limiter_gain(lowest);
        }
        // The monitor device. Master monitoring is its own tap (see `Mixer::set_master_monitor`):
        // in `MonitorOnly` the limited master replaces the per-channel monitor sum, and in
        // `MonitorAndOutput` it is added to it. The per-channel sum keeps the master gain it has
        // always had; the master contribution is the limited bus as sent, so what is audited is
        // what leaves.
        let master_bus = if master_monitor != MonitorMode::Off && wanted & 1 != 0 {
            Some(self.chunks[0].clone())
        } else {
            None
        };
        if monitor_open && (any_monitor || master_bus.is_some()) {
            let out = acquire_chunk(&mut self.monitor, &mut self.monitor_spare, n);
            if !any_monitor {
                out.resize(n, 0.0);
                out.fill(0.0);
            }
            if master_monitor == MonitorMode::MonitorOnly {
                // The master replaces the channel sends on the monitor device; the channels keep
                // their own modes and come back unchanged when this mode is turned off.
                out.fill(0.0);
            } else if master == 1.0 {
                for s in out.iter_mut() {
                    *s = s.clamp(-1.0, 1.0);
                }
            } else {
                for s in out.iter_mut() {
                    *s = (*s * master).clamp(-1.0, 1.0);
                }
            }
            if let Some(bus) = &master_bus {
                for (m, s) in out.iter_mut().zip(bus.iter()) {
                    *m = (*m + *s).clamp(-1.0, 1.0);
                }
            }
            // A master tap is always "something to hear", even in silence, so the monitor output
            // keeps a primed queue instead of restarting with every transient.
            any_monitor = true;
        }
        let playback = mixer.playback.lock().clone().filter(|p| p.playing());
        if let Some(p) = playback {
            let out = acquire_chunk(&mut self.monitor, &mut self.monitor_spare, n);
            if !any_monitor {
                out.resize(n, 0.0);
                out.fill(0.0);
            }
            p.add_to(out);
            any_monitor = true;
        }
        mixer.master_levels.feed(&self.chunks[0][..]);
        decay(&mixer.master_peak[0], peaks[0]);
        decay(&mixer.master_peak[1], peaks[1]);
        // Loudness taps last, on the finished chunks: they copy (never modify) the samples the
        // outputs are about to get, so metering cannot change what is heard. One unsolicited
        // atomic load when the meter is off.
        if mixer.loudness_enabled() {
            // Track 1 is the master, so it is measured once, below, and read as both.
            for (t, chunk) in self.chunks.iter().enumerate().skip(1) {
                if wanted & (1 << t) != 0 && chunk.len() == n {
                    mixer.loudness.feed(t, chunk);
                }
            }
            // The master is the stream track after the master fader, exactly what
            // `master_levels`/`master_peak` already meter.
            if self.chunks[0].len() == n {
                mixer.loudness.feed(MASTER_SLOT, &self.chunks[0]);
            }
        }
        any_monitor
    }
}

/// One 10 ms tick of the mixer, without the sleep/resync bookkeeping: refresh the channel
/// snapshot into the reused buffer, decide what to mix, run the pass, and fan the chunks out.
/// [`mix_loop`] and the allocation tests call this, so the measured path is the shipped one.
fn mix_once(
    mixer: &Mixer,
    subs: &Mutex<Vec<Subscriber>>,
    monitor: &Mutex<Option<Sender<Chunk>>>,
    pass: &mut MixPass,
    channels: &mut Vec<Arc<AudioChannel>>,
) -> u64 {
    // Drop source channels whose source is gone, and refill the snapshot, under one lock.
    mixer.channels_into(channels);

    // Only mix tracks someone consumes; track 1 always (master meters).
    let wanted = subs.lock().iter().fold(1u32, |m, sub| m | 1 << sub.track);
    // Nothing to monitor means the monitor output has nothing to play, so don't even fill a
    // buffer for it (the stream itself stays open: see the note where it is opened).
    let monitor_open = monitor.lock().is_some();
    let any_monitor = pass.tick(mixer, channels, wanted, monitor_open);

    let mut dropped = 0u64;
    subs.lock().retain(|sub| {
        let before = sub.dropped.load(Ordering::Relaxed);
        let keep = deliver(sub, pass.chunks[sub.track].clone());
        dropped += sub.dropped.load(Ordering::Relaxed) - before;
        keep
    });

    let mut m = monitor.lock();
    if let Some(tx) = m.as_ref() {
        // Only ship audio while something is being monitored. Sending silence every tick makes
        // the output callback resample and queue 100 chunks/s for nothing, and those zero chunks
        // also delay the first real audio by up to the queue's ~100 ms cap when monitoring is
        // switched back on.
        if any_monitor {
            if let Err(crossbeam_channel::TrySendError::Disconnected(_)) =
                tx.try_send(pass.monitor.clone())
            {
                *m = None;
            }
        }
    }
    dropped
}

/// Per-side gains for a stereo balance, interleaved left/right, `0.0` = centre.
///
/// The law is **linear, attenuate-the-opposite**: moving toward one side leaves that side at
/// unity and scales the other down (`left = 1 - b` while `b > 0`, `right = 1 + b` while `b < 0`).
/// Balance therefore never makes a channel louder than its fader, so it cannot clip a mix on its
/// own, and it cannot fight the fader's 0…2 range. At `b == 0.0` both gains are exactly `1.0`,
/// which the tick skips (bit-identical bypass) — OBS's own balance sliders are also
/// attenuate-only; only the curve (linear vs sine/square) differs, and that choice is recorded in
/// `docs/archive/DESIGN-AUDIO-PARITY.md` §8.1.
fn balance_gains(balance: f32) -> (f32, f32) {
    let b = balance.clamp(-1.0, 1.0);
    if b > 0.0 {
        (1.0 - b, 1.0)
    } else {
        (1.0, 1.0 + b)
    }
}

/// Meter ballistics: instant attack, ~300 ms release.
fn decay(meter: &AtomicF32, new_peak: f32) {
    let old = meter.get();
    meter.set(if new_peak >= old {
        new_peak
    } else {
        old * 0.93 + new_peak * 0.07
    });
}

// ---------------------------------------------------------------------------
// Devices

/// The human-readable name of a device, falling back to its `Debug` form when the host cannot
/// describe it.
pub fn device_label(d: &cpal::Device) -> String {
    d.description()
        .map(|desc| desc.name().to_string())
        .unwrap_or_else(|_| d.to_string())
}

/// The output and input names the device thread last read, while an audio engine runs.
static KNOWN_DEVICES: Mutex<Option<(Vec<String>, Vec<String>)>> = Mutex::new(None);

/// Output and input device names without asking the system when the device thread already has them
/// (at most a second old, see [`device_watch`]). For the window's thread: asking takes long enough
/// to drop a frame, and longer the more devices there are.
pub(crate) fn known_devices() -> (Vec<String>, Vec<String>) {
    let known = KNOWN_DEVICES.lock().clone();
    known.unwrap_or_else(|| (list_output_devices(), list_input_devices()))
}

/// Names of output devices (the ones desktop audio can be captured from).
pub fn list_output_devices() -> Vec<String> {
    cpal::default_host()
        .output_devices()
        .map(|it| it.map(|d| device_label(&d)).collect())
        .unwrap_or_default()
}

/// Names of input devices (the ones Mic/Aux and extra inputs can be captured from).
pub fn list_input_devices() -> Vec<String> {
    cpal::default_host()
        .input_devices()
        .map(|it| it.map(|d| device_label(&d)).collect())
        .unwrap_or_default()
}

fn open_desktop(
    host: &cpal::Host,
    name: Option<&str>,
    buf: Arc<SampleRing>,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<(cpal::Stream, String)> {
    let device = match name {
        Some(n) => host.output_devices()?.find(|d| device_label(d) == n),
        None => host.default_output_device(),
    }
    .ok_or_else(|| anyhow::anyhow!("output device not found"))?;
    // On WASAPI, an input stream on an output device is a loopback capture.
    let config = device.default_output_config()?;
    let label = device_label(&device);
    log::info!("desktop audio: {label} ({config:?})");
    let stream = build_stream(&device, config, buf, health)?;
    Ok((stream, label))
}

fn open_mic(
    host: &cpal::Host,
    name: Option<&str>,
    buf: Arc<SampleRing>,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<(cpal::Stream, String)> {
    let device = match name {
        Some(n) => host.input_devices()?.find(|d| device_label(d) == n),
        None => host.default_input_device(),
    }
    .ok_or_else(|| anyhow::anyhow!("input device not found"))?;
    let config = device.default_input_config()?;
    let label = device_label(&device);
    log::info!("microphone: {label} ({config:?})");
    let stream = build_stream(&device, config, buf, health)?;
    Ok((stream, label))
}

/// An empty device name means "system default", the same rule the extra channels use.
fn non_empty(name: Option<&str>) -> Option<String> {
    name.filter(|n| !n.trim().is_empty()).map(str::to_string)
}

/// The capture streams the device thread owns, one slot per switchable built-in channel.
#[derive(Default)]
struct DeviceStreams {
    desktop: Option<cpal::Stream>,
    mic: Option<cpal::Stream>,
    monitor: Option<cpal::Stream>,
}

/// Handles one [`DeviceCommand`] on the device thread. Returns a message only on failure; the
/// previous stream (if any) is still running in that case.
#[allow(clippy::too_many_arguments)]
fn apply_device_command(
    host: &cpal::Host,
    command: &DeviceCommand,
    mixer: &Mixer,
    desktop: &AudioChannel,
    mic: &AudioChannel,
    monitor: &Arc<Mutex<Option<Sender<Chunk>>>>,
    streams: &mut DeviceStreams,
    health: &[Arc<StreamHealth>; 3],
) -> Result<(), String> {
    let kind = command.kind;
    let name = command.device.as_deref();
    match open_slot(
        host,
        kind,
        name,
        desktop,
        mic,
        monitor,
        &health[kind.index()],
    ) {
        Ok((stream, label)) => {
            // The new stream is playing before the old one is dropped, so the channel never
            // goes silent on a successful switch. The two can feed the queue for the instant
            // between the two statements (a handful of samples at most).
            store_stream(streams, kind, desktop, mic, stream);
            mixer.note_device_switch(kind, command.device.clone(), label);
            Ok(())
        }
        Err(e) => {
            let label = name.unwrap_or("the system default device");
            let still = match mixer.selected_device(kind) {
                Some(previous) => format!("still using \"{previous}\""),
                None => "no device was open, so this channel is silent".to_string(),
            };
            let message = format!("could not open {label}: {e:#} ({still})");
            mixer.note_device_error(kind, message.clone());
            Err(message)
        }
    }
}

/// Opens one slot's stream (moving the monitor's chunk sender on success), returning the stream and
/// the label the OS actually opened.
fn open_slot(
    host: &cpal::Host,
    kind: DeviceKind,
    target: Option<&str>,
    desktop: &AudioChannel,
    mic: &AudioChannel,
    monitor: &Arc<Mutex<Option<Sender<Chunk>>>>,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<(cpal::Stream, String)> {
    match kind {
        DeviceKind::Output => open_desktop(host, target, desktop.buffer.clone(), health),
        DeviceKind::Input => open_mic(host, target, mic.buffer.clone(), health),
        DeviceKind::Monitor => {
            let (tx, rx) = crossbeam_channel::bounded::<Chunk>(50);
            let (stream, label) = open_monitor(host, target, rx, health)?;
            // Published only after the new device is playing; until then the old one keeps the
            // (now silent) new stream from being heard.
            *monitor.lock() = Some(tx);
            Ok((stream, label))
        }
    }
}

/// Stores a freshly opened stream in its slot, replacing (and dropping) the previous one, and marks
/// the capture channel active.
fn store_stream(
    streams: &mut DeviceStreams,
    kind: DeviceKind,
    desktop: &AudioChannel,
    mic: &AudioChannel,
    stream: cpal::Stream,
) {
    match kind {
        DeviceKind::Output => {
            desktop.active.store(true, Ordering::Relaxed);
            streams.desktop = Some(stream);
        }
        DeviceKind::Input => {
            mic.active.store(true, Ordering::Relaxed);
            streams.mic = Some(stream);
        }
        DeviceKind::Monitor => streams.monitor = Some(stream),
    }
}

/// Drops a dead stream when the watchdog gives up on a target: it cannot keep calling the error
/// callback (and logging), and the channel is honestly inactive until a device is chosen again.
fn drop_stream(
    streams: &mut DeviceStreams,
    kind: DeviceKind,
    desktop: &AudioChannel,
    mic: &AudioChannel,
    monitor: &Arc<Mutex<Option<Sender<Chunk>>>>,
) {
    match kind {
        DeviceKind::Output => {
            streams.desktop = None;
            desktop.active.store(false, Ordering::Relaxed);
        }
        DeviceKind::Input => {
            streams.mic = None;
            mic.active.store(false, Ordering::Relaxed);
        }
        DeviceKind::Monitor => {
            streams.monitor = None;
            *monitor.lock() = None;
        }
    }
}

/// Carries out one watchdog decision: maybe open a stream, store it on success, and publish the
/// result (state, counters, notice). `retry` holds the five-second backoff per slot, keyed by the
/// target, so a failed open of one target does not block a different one (the fallback).
#[allow(clippy::too_many_arguments)]
fn watch_device(
    host: &cpal::Host,
    kind: DeviceKind,
    step: DeviceStep,
    mixer: &Mixer,
    desktop: &AudioChannel,
    mic: &AudioChannel,
    monitor: &Arc<Mutex<Option<Sender<Chunk>>>>,
    streams: &mut DeviceStreams,
    health: &[Arc<StreamHealth>; 3],
    retry: &mut [Option<(String, Instant)>; 3],
) {
    if matches!(step, DeviceStep::Nothing) {
        return;
    }
    let state = mixer.device_state(kind);
    // Follow and FallBack go to the system default; Return goes to the named device; Reopen retries
    // what is open, or the selection when nothing is (a failed fallback).
    let target = step_target(&step, &state);
    let key = target.clone().unwrap_or_default();
    let now = Instant::now();
    if let Some((last_key, at)) = &retry[kind.index()] {
        if *last_key == key && now < *at {
            return;
        }
    }
    let opened = open_slot(
        host,
        kind,
        target.as_deref(),
        desktop,
        mic,
        monitor,
        &health[kind.index()],
    )
    .map(|(stream, label)| {
        store_stream(streams, kind, desktop, mic, stream);
        label
    })
    .map_err(|e| format!("{e:#}"));
    match &opened {
        Ok(_) => retry[kind.index()] = None,
        Err(_) => {
            retry[kind.index()] = Some((key, now + DEVICE_RETRY));
            // A fallback or a reopen means the stream we had is gone (the device was unplugged or
            // invalidated), so the channel is honestly inactive until an open succeeds. A failed
            // follow/return leaves the previous stream playing, so it stays active.
            if matches!(step, DeviceStep::FallBack { .. } | DeviceStep::Reopen) {
                match kind {
                    DeviceKind::Output => desktop.active.store(false, Ordering::Relaxed),
                    DeviceKind::Input => mic.active.store(false, Ordering::Relaxed),
                    DeviceKind::Monitor => {}
                }
            }
        }
    }
    mixer.apply_device_step(kind, &step, opened);
}

/// The device a step opens: `None` means the system default. Pure, so the watchdog's target choice
/// is tested with the decision itself (the fake-device tests below).
fn step_target(step: &DeviceStep, state: &DeviceSlotState) -> Option<String> {
    match step {
        DeviceStep::Return { device } => Some(device.clone()),
        DeviceStep::Reopen => state.open.clone().or_else(|| state.selected.clone()),
        _ => None,
    }
}

/// The device labels the OS reports for one kind, and its current default. Enumerating with COM is
/// cheap (a few ms) but not free, so the watchdog does it once a second, not per tick.
fn enumerate_devices(host: &cpal::Host, kind: DeviceKind) -> DeviceEnumeration {
    match kind {
        DeviceKind::Input => DeviceEnumeration {
            labels: host
                .input_devices()
                .map(|it| it.map(|d| device_label(&d)).collect())
                .unwrap_or_default(),
            default: host.default_input_device().map(|d| device_label(&d)),
        },
        DeviceKind::Output | DeviceKind::Monitor => DeviceEnumeration {
            labels: host
                .output_devices()
                .map(|it| it.map(|d| device_label(&d)).collect())
                .unwrap_or_default(),
            default: host.default_output_device().map(|d| device_label(&d)),
        },
    }
}

/// Drops the oldest samples of a monitor queue until it is at most `cap` long. The monitor callback
/// calls this after every chunk, so its pre-sized queue never grows; the old code trimmed only after
/// draining the whole channel, and a 50-chunk burst could extend it past its capacity.
fn trim_monitor_queue(queue: &mut VecDeque<f32>, cap: usize) {
    while queue.len() > cap {
        queue.pop_front();
    }
}

fn open_monitor(
    host: &cpal::Host,
    name: Option<&str>,
    rx: Receiver<Chunk>,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<(cpal::Stream, String)> {
    let device = match name {
        Some(n) => host.output_devices()?.find(|d| device_label(d) == n),
        None => host.default_output_device(),
    }
    .ok_or_else(|| anyhow::anyhow!("output device not found"))?;
    let config = device.default_output_config()?;
    if config.sample_format() != SampleFormat::F32 {
        anyhow::bail!(
            "monitor device format {} not supported",
            config.sample_format()
        );
    }
    let label = device_label(&device);
    let channels = config.channels() as usize;
    let mut resampler = SincResampler::new(SAMPLE_RATE, config.sample_rate());
    // Sized up front so the realtime callback doesn't allocate (~100 ms cap plus one block of headroom).
    let mut queue: VecDeque<f32> =
        VecDeque::with_capacity((SAMPLE_RATE as usize / 10) * CHANNELS * 2);
    let mut tmp: Vec<f32> = Vec::with_capacity(16 * 1024);
    // Keep latency bounded (~100 ms). The trim runs after every chunk (not once after draining the
    // whole channel), so the queue stays within its pre-sized capacity even after a 50-chunk burst.
    let cap = (SAMPLE_RATE as usize / 10) * CHANNELS;
    let stream_health = health.clone();
    let stream = device.build_output_stream(
        config.config(),
        move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
            while let Ok(chunk) = rx.try_recv() {
                tmp.clear();
                resampler.process(&chunk, &mut tmp);
                queue.extend(tmp.iter().copied());
                trim_monitor_queue(&mut queue, cap);
            }
            // Nothing monitored: no chunk is being sent, so the device just needs silence.
            if queue.is_empty() {
                out.fill(0.0);
                return;
            }
            for frame in out.chunks_exact_mut(channels.max(1)) {
                let l = queue.pop_front().unwrap_or(0.0);
                let r = queue.pop_front().unwrap_or(0.0);
                for (i, s) in frame.iter_mut().enumerate() {
                    *s = if i % 2 == 0 { l } else { r };
                }
            }
        },
        move |e| {
            // No formatting and no logger lock on the real-time stream thread (F4). The device
            // thread's 50 ms tick logs once per failure episode with this count.
            stream_health.report(e.kind());
        },
        None,
    )?;
    stream.play()?;
    Ok((stream, label))
}

fn build_stream(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    buf: Arc<SampleRing>,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<cpal::Stream> {
    let stream = match config.sample_format() {
        SampleFormat::F32 => typed::<f32>(device, &config, buf, health)?,
        SampleFormat::I16 => typed::<i16>(device, &config, buf, health)?,
        SampleFormat::I32 => typed::<i32>(device, &config, buf, health)?,
        SampleFormat::U16 => typed::<u16>(device, &config, buf, health)?,
        SampleFormat::U8 => typed::<u8>(device, &config, buf, health)?,
        other => anyhow::bail!("unsupported sample format {other}"),
    };
    stream.play()?;
    Ok(stream)
}

fn typed<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    buf: Arc<SampleRing>,
    health: &Arc<StreamHealth>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = (config.channels() as usize).max(1);
    // Every buffer the mixer sees is 48 kHz (§14.15): a device that re-enumerated at another rate
    // gets a fresh resampler for *its* rate, never a pass-through of mismatched samples.
    let mut resampler = capture_resampler(config.sample_rate());
    // Bounded scratch, so the callback cannot grow either Vec: a device block is processed in
    // slices of at most `SCRATCH_FRAMES` frames (4,096 = 85 ms at 48 kHz; WASAPI shared-mode
    // blocks are ~10 ms). `resampled` is reserved for the worst-case ratio (a 32 kHz device
    // upscales 1.5x).
    const SCRATCH_FRAMES: usize = 4_096;
    let mut stereo: Vec<f32> = Vec::with_capacity(SCRATCH_FRAMES * CHANNELS);
    let max_resampled = SCRATCH_FRAMES * CHANNELS * SAMPLE_RATE as usize
        / (config.sample_rate().max(1) as usize)
        + 8;
    let mut resampled: Vec<f32> = Vec::with_capacity(max_resampled);
    let stream_health = health.clone();
    let stream = device.build_input_stream(
        config.config(),
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            for block in data.chunks(SCRATCH_FRAMES * channels) {
                stereo.clear();
                for frame in block.chunks_exact(channels) {
                    let l = frame[0].to_sample::<f32>();
                    let r = if channels > 1 {
                        frame[1].to_sample::<f32>()
                    } else {
                        l
                    };
                    stereo.push(l);
                    stereo.push(r);
                }
                resampled.clear();
                resampler.process(&stereo, &mut resampled);
                buf.push(&resampled);
            }
        },
        move |e| {
            // No formatting and no logger lock on the real-time capture thread (F4). The device
            // thread's 50 ms tick logs once per failure episode with this count.
            stream_health.report(e.kind());
        },
        None,
    )?;
    Ok(stream)
}

/// The capture-side resampler for a device running at `device_hz`. Split out so the 48 kHz
/// invariant (§14.15) can be tested without a sound card: a 44.1 kHz device converts, a 48 kHz one
/// passes through, and the mixer never receives the device's rate.
fn capture_resampler(device_hz: u32) -> SincResampler {
    SincResampler::new(device_hz, SAMPLE_RATE)
}

#[cfg(test)]
mod level_tap_tests {
    use super::*;

    #[test]
    fn tap_reports_max_peak_and_rms_since_last_take() {
        let t = LevelTap::default();
        assert!(t.take().is_none());
        // Left: constant 0.5; right: alternating ±1.0 then quiet.
        let a: Vec<f32> = (0..480)
            .flat_map(|i| [0.5, if i % 2 == 0 { 1.0 } else { -1.0 }])
            .collect();
        let b: Vec<f32> = (0..480).flat_map(|_| [0.5, 0.0]).collect();
        t.feed(&a);
        t.feed(&b);
        let l = t.take().unwrap();
        assert!((l.peak[0] - 0.5).abs() < 1e-6 && (l.peak[1] - 1.0).abs() < 1e-6);
        assert!((l.rms[0] - 0.5).abs() < 1e-4);
        assert!((l.rms[1] - (0.5f32).sqrt()).abs() < 1e-3, "{}", l.rms[1]);
        assert!(t.take().is_none(), "take resets");
    }

    /// The single-consumer contract at its root: one accumulation, eight racing readers, exactly
    /// one gets it. (The FFI snapshot's "read twice" was not this: a *tick* between two takes is a
    /// new, valid zero reading. See `mix_tests::a_silent_tick_reads_zero_not_the_peak_again`.)
    #[test]
    fn one_accumulation_is_taken_by_exactly_one_reader() {
        let t = LevelTap::default();
        t.feed(&vec![0.5f32; 960]);
        let taken = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    if t.take().is_some() {
                        taken.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(taken.load(Ordering::Relaxed), 1);
    }
}

#[cfg(test)]
mod delay_tests {
    use super::*;

    #[test]
    fn delay_line_holds_audio_back_by_exactly_the_delay() {
        let mut d = DelayLine::default();
        let delay = 8; // samples (4 frames)
        let mut out = Vec::new();
        for chunk in 0..6 {
            let mut io = vec![(chunk * 4 + 1) as f32; 4];
            d.process(&mut io, delay);
            out.extend(io);
        }
        // 8 samples of silence, then the input again from its start.
        assert_eq!(&out[..8], &[0.0; 8]);
        assert_eq!(&out[8..12], &[1.0; 4]);
        assert_eq!(&out[12..16], &[5.0; 4]);
    }

    #[test]
    fn zero_delay_is_a_no_op_and_shortening_catches_up() {
        let mut d = DelayLine::default();
        let mut io = vec![1.0; 4];
        d.process(&mut io, 0);
        assert_eq!(io, vec![1.0; 4]);
        for _ in 0..4 {
            d.process(&mut [1.0; 4], 8);
        }
        // Back to no delay: the held audio is released or dropped, never grows.
        for _ in 0..4 {
            d.process(&mut [2.0; 4], 0);
        }
        assert!(d.buf.len() <= 4);
        let mut io = vec![3.0; 4];
        d.process(&mut io, 0);
        assert_eq!(io, vec![3.0; 4]);
    }
}

#[cfg(test)]
mod subscriber_drop_tests {
    use super::*;

    fn subscriber(capacity: usize) -> (Subscriber, Receiver<Chunk>, Arc<AtomicU64>) {
        let (tx, rx) = crossbeam_channel::bounded(capacity);
        let dropped = Arc::new(AtomicU64::new(0));
        (
            Subscriber {
                track: 0,
                tx,
                dropped: dropped.clone(),
            },
            rx,
            dropped,
        )
    }

    /// A full queue drops the chunk, keeps the subscription and counts the loss. That count is
    /// what an output's stop report carries: the file itself keeps the time (the gap becomes
    /// silence), so the counter is the only evidence that the output could not keep up.
    #[test]
    fn a_full_subscriber_queue_is_counted_and_the_subscription_kept() {
        let (sub, rx, dropped) = subscriber(1);
        let chunk: Chunk = Arc::new(vec![0.5; CHUNK_FRAMES * CHANNELS]);
        assert!(deliver(&sub, chunk.clone()), "the queue was empty");
        assert!(
            deliver(&sub, chunk.clone()),
            "full: counted, not unsubscribed"
        );
        assert!(deliver(&sub, chunk.clone()));
        assert_eq!(dropped.load(Ordering::Relaxed), 2);
        assert_eq!(rx.len(), 1, "the first chunk is still queued");

        // Draining frees the queue again: no further loss.
        let _ = rx.recv().unwrap();
        assert!(deliver(&sub, chunk));
        assert_eq!(dropped.load(Ordering::Relaxed), 2);
    }

    /// Dropping the receiver unsubscribes; it is not a drop.
    #[test]
    fn a_closed_subscriber_is_not_counted_as_a_drop() {
        let (sub, rx, dropped) = subscriber(1);
        drop(rx);
        assert!(!deliver(&sub, Arc::new(vec![0.0; 4])));
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
    }
}

#[cfg(test)]
mod mix_tests {
    use super::*;

    /// Samples in one 10 ms stereo tick.
    const N: usize = CHUNK_FRAMES * CHANNELS;

    fn channel(mixer: &Mixer, id: &str) -> Arc<AudioChannel> {
        mixer.source_channel(id, id)
    }

    /// Pushes one tick of a constant sample value into a channel.
    fn feed(ch: &AudioChannel, value: f32) {
        ch.push(&vec![value; N]);
    }

    fn all(samples: &[f32], expected: f32) {
        assert_eq!(samples.len(), N);
        for s in samples {
            assert!((s - expected).abs() < 1e-6, "sample {s} is not {expected}");
        }
    }

    /// [`all`] with a message, for cases whose failure needs naming (the master monitor routes).
    fn all_is(samples: &[f32], expected: f32, message: &str) {
        assert_eq!(samples.len(), N, "{message}");
        for s in samples {
            assert!(
                (s - expected).abs() < 1e-6,
                "{message}: sample {s} is not {expected}"
            );
        }
    }

    /// Pushes one tick of a two-channel signal: `l` on the left, `r` on the right.
    fn feed_stereo(ch: &AudioChannel, l: f32, r: f32) {
        let mut samples = vec![0f32; N];
        for (i, s) in samples.iter_mut().enumerate() {
            *s = if i % 2 == 0 { l } else { r };
        }
        ch.push(&samples);
    }

    /// The left and right samples of the first frame of a tick.
    fn sides(samples: &[f32]) -> (f32, f32) {
        (samples[0], samples[1])
    }

    /// The FFI snapshot test's *"meters were read twice"* is a 10 ms tick, not a second read of the
    /// old peak: a tick with no audio feeds silence, so `take` returns `Some(0)` (the meter falls)
    /// and only a take with **no tick between** is `None`. What must never happen is the pushed
    /// 0.5 being reported again.
    #[test]
    fn a_silent_tick_reads_zero_not_the_peak_again() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();
        a.levels.take();
        feed(&a, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        let first = a.levels.take().expect("the pushed 0.5");
        assert_eq!(first.peak, [0.5, 0.5]);

        // No audio, but the mixer ticked: a valid zero reading (the bar must fall), never 0.5.
        pass.tick(&mixer, &channels, 0b1, false);
        let second = a.levels.take().expect("a silent tick is still a reading");
        assert_eq!(second.peak, [0.0, 0.0], "the old peak is not replayed");
        assert_eq!(second.rms, [0.0, 0.0]);

        // And a take with no tick between is None: one accumulation, one reader.
        assert!(a.levels.take().is_none());
    }

    /// Balance is a post-fader pan: it only attenuates the side it moves away from, never boosts,
    /// and 0.0 is a true bypass (the output is bit-identical to the pre-change mix).
    ///
    /// The signal stays at 0.5 / 0.25 so the master limiter (which sits after this and holds the
    /// program bus at -0.8 dBFS, see [`MASTER_LIMITER_THRESHOLD_DB`]) never engages: this case is
    /// about the pan law, and 1.0 would be turned down by the limiter instead of the balance.
    #[test]
    fn balance_attenuates_only_the_opposite_side_and_centred_is_a_bypass() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();
        assert_eq!(a.balance(), 0.0, "a channel starts centred");

        // The pre-change output: no balance was ever set on this channel.
        feed_stereo(&a, 0.5, 0.25);
        pass.tick(&mixer, &channels, 0b1, false);
        let baseline = pass.chunks[0].clone();
        assert_eq!(sides(&baseline), (0.5, 0.25));

        // 0.0 bypasses: same samples, bit for bit.
        a.set_balance(0.0);
        feed_stereo(&a, 0.5, 0.25);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(
            pass.chunks[0], baseline,
            "centred balance must not touch a sample"
        );

        // Hard right: the left side is gone and the right side keeps unity (no boost).
        a.set_balance(1.0);
        feed_stereo(&a, 0.5, 0.25);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(sides(&pass.chunks[0]), (0.0, 0.25));

        // Hard left: mirrored.
        a.set_balance(-1.0);
        feed_stereo(&a, 0.5, 0.25);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(sides(&pass.chunks[0]), (0.5, 0.0));

        // Mid positions are linear: half right halves the left side only, and vice versa.
        a.set_balance(0.5);
        feed_stereo(&a, 0.5, 0.25);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(sides(&pass.chunks[0]), (0.25, 0.25));
        a.set_balance(-0.5);
        feed_stereo(&a, 0.5, 0.25);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(sides(&pass.chunks[0]), (0.5, 0.125));

        // Back to centre: bit-identical to the pre-change output again.
        a.set_balance(0.0);
        feed_stereo(&a, 0.5, 0.25);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(pass.chunks[0], baseline);

        // Clamped like the fader; NaN cannot poison the mix.
        a.set_balance(9.0);
        assert_eq!(a.balance(), 1.0);
        a.set_balance(-9.0);
        assert_eq!(a.balance(), -1.0);
        a.set_balance(f32::NAN);
        assert_eq!(a.balance(), -1.0, "NaN is ignored");
    }

    /// Balance comes before the meters and the monitor send, so both show the panned signal.
    ///
    /// Fed at 0.5 so the master limiter (post-fader, -0.8 dBFS ceiling) stays out of the way: the
    /// channel meter is pre-master and the monitor send here is the channel sum, neither of which
    /// the limiter touches.
    #[test]
    fn balance_sits_before_the_meters_and_the_monitor_send() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        a.set_monitor(MonitorMode::MonitorAndOutput);
        let channels = [a.clone()];
        let mut pass = MixPass::new();

        a.set_balance(-1.0); // hard left
        feed_stereo(&a, 0.5, 0.5);
        a.levels.take(); // discard anything before this tick
        assert!(pass.tick(&mixer, &channels, 0b1, true));
        let levels = a.levels.take().expect("levels for this tick");
        assert_eq!(
            levels.peak,
            [0.5, 0.0],
            "the meter must show the post-balance signal"
        );
        assert_eq!(levels.rms, [0.5, 0.0]);
        assert_eq!(sides(&pass.chunks[0]), (0.5, 0.0));
        assert_eq!(sides(&pass.monitor), (0.5, 0.0));
    }

    /// Forget the gains of the last tick, so the next one starts at its own instead of ramping.
    fn settle(channels: &[Arc<AudioChannel>]) {
        for ch in channels {
            ch.applied_gain.set(f32::NAN);
        }
    }

    #[test]
    fn a_soloed_channel_silences_the_others_and_two_solos_mix_both() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        let channels = [a.clone(), b.clone()];
        let mut pass = MixPass::new();

        a.set_solo(true);
        feed(&a, 0.25);
        feed(&b, 0.5);
        settle(&channels);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.25);
        // Solo did not touch mute: b is silent but still unmuted.
        assert!(!b.muted() && a.solo() && !b.solo());

        b.set_solo(true);
        feed(&a, 0.25);
        feed(&b, 0.5);
        settle(&channels);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.75);
    }

    #[test]
    fn clearing_the_last_solo_restores_exactly_the_previous_set() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        let c = channel(&mixer, "c");
        c.set_muted(true);
        let channels = [a.clone(), b.clone(), c.clone()];
        let mut pass = MixPass::new();

        // Before solo: a and b are audible, c is muted.
        feed(&a, 0.25);
        feed(&b, 0.5);
        feed(&c, 0.1);
        settle(&channels);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.75);

        // a alone.
        a.set_solo(true);
        feed(&a, 0.25);
        feed(&b, 0.5);
        feed(&c, 0.1);
        settle(&channels);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.25);
        assert!(
            !a.muted() && !b.muted() && c.muted(),
            "mute must not change"
        );

        // Clearing the solo brings back the same set, mute included, with no replay.
        a.set_solo(false);
        feed(&a, 0.25);
        feed(&b, 0.5);
        feed(&c, 0.1);
        settle(&channels);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.75);
        assert!(c.muted(), "the muted channel stays muted after solo clears");
    }

    #[test]
    fn mute_wins_over_solo() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        let channels = [a.clone(), b.clone()];
        let mut pass = MixPass::new();

        a.set_solo(true);
        a.set_muted(true);
        feed(&a, 0.25);
        feed(&b, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.0);
        assert!(a.solo(), "solo state itself is not cleared by mute");
    }

    #[test]
    fn master_gain_scales_the_mix() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();
        assert_eq!(mixer.master_volume(), 1.0);

        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.4);

        mixer.set_master_volume(0.5);
        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.2);

        // The master is a fader like the channels: 0..=2, never NaN.
        mixer.set_master_volume(9.0);
        assert_eq!(mixer.master_volume(), 2.0);
        mixer.set_master_volume(-1.0);
        assert_eq!(mixer.master_volume(), 0.0);
        mixer.set_master_volume(f32::NAN);
        assert_eq!(mixer.master_volume(), 0.0, "NaN is ignored");
    }

    #[test]
    fn master_mute_silences_without_moving_the_fader() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();

        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.4);

        mixer.set_master_muted(true);
        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.0);
        assert_eq!(mixer.master_volume(), 1.0, "the fader keeps its position");

        mixer.set_master_muted(false);
        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.4);
    }

    #[test]
    fn the_track_mask_still_routes_under_solo() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        a.set_tracks(0b101); // tracks 1 and 3
        b.set_tracks(0b010); // track 2
        let channels = [a.clone(), b.clone()];
        let mut pass = MixPass::new();

        a.set_solo(true);
        feed(&a, 0.25);
        feed(&b, 0.5);
        settle(&channels);
        pass.tick(&mixer, &channels, 0b111, false);
        all(&pass.chunks[0], 0.25);
        all(&pass.chunks[1], 0.0);
        all(&pass.chunks[2], 0.25);
        // A track nobody asked for is not filled at all.
        assert!(pass.chunks[3].is_empty());

        // Clearing the solo restores every route exactly.
        a.set_solo(false);
        feed(&a, 0.25);
        feed(&b, 0.5);
        settle(&channels);
        pass.tick(&mixer, &channels, 0b111, false);
        all(&pass.chunks[0], 0.25);
        all(&pass.chunks[1], 0.5);
        all(&pass.chunks[2], 0.25);
    }

    #[test]
    fn the_monitor_mix_follows_solo_and_the_master() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        a.set_monitor(MonitorMode::MonitorOnly);
        b.set_monitor(MonitorMode::MonitorOnly);
        let channels = [a.clone(), b.clone()];
        let mut pass = MixPass::new();

        b.set_solo(true);
        feed(&a, 0.25);
        feed(&b, 0.5);
        assert!(pass.tick(&mixer, &channels, 0b1, true));
        // Monitor-only channels stay out of track 1; a is silent in the monitor because b is
        // soloed.
        all(&pass.chunks[0], 0.0);
        all(&pass.monitor, 0.5);

        mixer.set_master_volume(0.5);
        feed(&a, 0.25);
        feed(&b, 0.5);
        pass.tick(&mixer, &channels, 0b1, true);
        all(&pass.monitor, 0.25);
    }

    #[test]
    fn nothing_is_monitored_without_a_monitor_device() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        a.set_monitor(MonitorMode::MonitorAndOutput);
        let channels = [a.clone()];
        let mut pass = MixPass::new();

        feed(&a, 0.5);
        assert!(!pass.tick(&mixer, &channels, 0b1, false));
        assert!(pass.monitor.is_empty(), "the monitor buffer is not filled");
        all(&pass.chunks[0], 0.5);
    }

    // ------------------------------------------------------- master monitor + limiter

    /// Every sample must be finite and inside the ceiling (a hair of slack for the final multiply).
    fn within_ceiling(samples: &[f32], ceiling: f32) {
        for s in samples {
            assert!(s.is_finite(), "sample {s} is not finite");
            assert!(
                s.abs() <= ceiling + 1e-6,
                "sample {s} passes the {ceiling} ceiling"
            );
        }
    }

    /// Master monitoring is its own tap: it never reads or writes a channel's monitor mode, and the
    /// master keeps going to every track while it is on.
    #[test]
    fn master_monitor_modes_round_trip_and_leave_every_channel_mode_alone() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        a.set_monitor(MonitorMode::MonitorOnly);
        b.set_monitor(MonitorMode::MonitorAndOutput);
        assert_eq!(mixer.master_monitor(), MonitorMode::Off, "off by default");

        for mode in [
            MonitorMode::MonitorOnly,
            MonitorMode::MonitorAndOutput,
            MonitorMode::Off,
        ] {
            mixer.set_master_monitor(mode);
            assert_eq!(mixer.master_monitor(), mode);
            assert_eq!(
                a.monitor(),
                MonitorMode::MonitorOnly,
                "the channel's own monitor mode is not redirected"
            );
            assert_eq!(b.monitor(), MonitorMode::MonitorAndOutput);
        }
    }

    /// Off: the monitor device plays the channel monitor sum and nothing else, exactly as before.
    #[test]
    fn master_monitor_off_plays_only_the_channels_own_monitor_send() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        a.set_monitor(MonitorMode::MonitorOnly);
        let channels = [a.clone()];
        let mut pass = MixPass::new();

        feed(&a, 0.25);
        assert!(pass.tick(&mixer, &channels, 0b1, true));
        all(&pass.monitor, 0.25);
        all_is(
            &pass.chunks[0],
            0.0,
            "a monitor-only channel stays out of track 1",
        );
        assert_eq!(
            mixer.limiter_reduction_db(),
            0.0,
            "nothing was on the master bus to limit"
        );
    }

    /// Monitor-only: the master replaces the channel sends on the monitor device; the channels keep
    /// their modes, so switching back restores the previous monitor mix with no replay.
    #[test]
    fn master_monitor_only_plays_the_limited_master_instead_of_the_channel_sends() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        b.set_monitor(MonitorMode::MonitorOnly);
        let channels = [a.clone(), b.clone()];
        let mut pass = MixPass::new();

        mixer.set_master_monitor(MonitorMode::MonitorOnly);
        feed(&a, 0.3);
        feed(&b, 0.5);
        assert!(pass.tick(&mixer, &channels, 0b1, true));
        all_is(&pass.chunks[0], 0.3, "the master bus is a");
        all_is(
            &pass.monitor,
            0.3,
            "the monitor plays the master, not b's send",
        );
        assert_eq!(b.monitor(), MonitorMode::MonitorOnly);

        // Back to off: b's send is monitored again, with no state having been changed.
        mixer.set_master_monitor(MonitorMode::Off);
        feed(&a, 0.3);
        feed(&b, 0.5);
        assert!(pass.tick(&mixer, &channels, 0b1, true));
        all(&pass.monitor, 0.5);
    }

    /// Monitor+output: the limited master is added to the channel monitor sum.
    #[test]
    fn master_monitor_and_output_sums_the_channel_sends_with_the_limited_master() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        b.set_monitor(MonitorMode::MonitorOnly);
        let channels = [a.clone(), b.clone()];
        let mut pass = MixPass::new();

        mixer.set_master_monitor(MonitorMode::MonitorAndOutput);
        feed(&a, 0.3);
        feed(&b, 0.5);
        assert!(pass.tick(&mixer, &channels, 0b1, true));
        all_is(&pass.monitor, 0.8, "b's send plus the master bus");
        all_is(&pass.chunks[0], 0.3, "the outputs are unaffected");
    }

    /// Mute and fader still own the master, and the master monitor follows them: muting silences
    /// what the monitor plays without moving the fader, and unmuting restores it exactly.
    #[test]
    fn muting_the_master_silences_the_master_monitor_and_keeps_the_fader_position() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();
        mixer.set_master_monitor(MonitorMode::MonitorOnly);

        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, true);
        all(&pass.monitor, 0.4);

        mixer.set_master_volume(0.5);
        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, true);
        all(&pass.monitor, 0.2);

        mixer.set_master_muted(true);
        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, true);
        all_is(
            &pass.monitor,
            0.0,
            "a muted master is silent in the monitor",
        );
        all(&pass.chunks[0], 0.0);
        assert_eq!(mixer.master_volume(), 0.5, "the fader keeps its position");
        assert_eq!(
            mixer.limiter_reduction_db(),
            0.0,
            "silence does not hold gain"
        );

        mixer.set_master_muted(false);
        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, true);
        all(&pass.monitor, 0.2);
        all(&pass.chunks[0], 0.2);
    }

    /// The ceiling is a guarantee, not a target: an overdriven mix leaves the master bus inside
    /// -0.8 dBFS on every sample, in the tracks and (in MonitorOnly) in the monitor.
    #[test]
    fn the_master_limiter_holds_the_minus_0_8_db_ceiling_on_an_overdriven_mix() {
        let ceiling = master_limiter_ceiling();
        assert!((ceiling - 0.912).abs() < 0.002, "ceiling {ceiling}");
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let b = channel(&mixer, "b");
        let channels = [a.clone(), b.clone()];
        let mut pass = MixPass::new();
        mixer.set_master_monitor(MonitorMode::MonitorOnly);

        // Two channels at the fader's 2.0 maximum: 4.0 into the master before the gain.
        a.set_volume(2.0);
        b.set_volume(2.0);
        for level in [0.911f32, 0.912, 0.95, 1.0, 1.5] {
            feed(&a, level);
            feed(&b, level);
            pass.tick(&mixer, &channels, 0b1, true);
            within_ceiling(&pass.chunks[0], ceiling);
            within_ceiling(&pass.monitor, ceiling);
        }
        // A mix with no headroom left still lands on the ceiling, not above it.
        within_ceiling(&pass.chunks[0], ceiling);
        assert!(
            mixer.limiter_reduction_db() > 0.5,
            "the limiter reports the reduction it applied, got {}",
            mixer.limiter_reduction_db()
        );
    }

    /// A mix under the ceiling passes the limiter untouched (bit-identical), and the reduction
    /// readout stays zero.
    #[test]
    fn a_quiet_mix_passes_the_master_limiter_untouched() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();

        feed(&a, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.5);
        assert_eq!(mixer.limiter_reduction_db(), 0.0);
    }

    /// The reduction readout rises with the first over-ceiling sample and decays back to zero,
    /// while the samples themselves recover without a step.
    #[test]
    fn the_master_limiter_reports_reduction_and_releases_back_to_unity() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();
        assert_eq!(mixer.limiter_reduction_db(), 0.0);

        feed(&a, 1.0);
        pass.tick(&mixer, &channels, 0b1, false);
        let first = mixer.limiter_reduction_db();
        assert!(
            (first - 0.8).abs() < 0.1,
            "1.0 held at -0.8 dBFS is about 0.8 dB of reduction, got {first}"
        );

        // Quiet ticks: the reading falls monotonically toward zero and the gain recovers.
        let mut previous = first;
        for _ in 0..20 {
            feed(&a, 0.1);
            pass.tick(&mixer, &channels, 0b1, false);
            let now = mixer.limiter_reduction_db();
            assert!(
                now <= previous + 1e-6,
                "the reduction never climbs on its own"
            );
            previous = now;
        }
        assert!(previous < first);
        for _ in 0..4_000 {
            feed(&a, 0.1);
            pass.tick(&mixer, &channels, 0b1, false);
        }
        assert!(
            mixer.limiter_reduction_db() < 0.05,
            "the limiter released: {}",
            mixer.limiter_reduction_db()
        );
        all(&pass.chunks[0], 0.1);
    }

    /// No input level passes the ceiling, and the limiter's gain state stays finite even after a
    /// NaN sample from a broken source (the NaN itself is the source's, never the limiter's).
    #[test]
    fn the_master_limiter_never_passes_the_ceiling_and_keeps_its_state_finite() {
        let ceiling = master_limiter_ceiling();
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();

        for level in [0.0f32, 0.5, 0.911, 0.912, 0.99, 1.0, 2.0, 1e6] {
            feed_stereo(&a, level, -level);
            pass.tick(&mixer, &channels, 0b1, true);
            within_ceiling(&pass.chunks[0], ceiling);
            let reduction = mixer.limiter_reduction_db();
            assert!(
                reduction.is_finite() && (0.0..=120.0).contains(&reduction),
                "reduction {reduction} is not a usable dB value"
            );
        }

        // A NaN sample must not poison the limiter's gain state: the next tick is finite, inside
        // the ceiling, and its reading is a number.
        let mut samples = vec![0f32; N];
        samples[0] = f32::NAN;
        a.push(&samples);
        pass.tick(&mixer, &channels, 0b1, true);
        assert!(mixer.limiter_reduction_db().is_finite());
        feed(&a, 0.4);
        pass.tick(&mixer, &channels, 0b1, true);
        within_ceiling(&pass.chunks[0], ceiling);
        assert!(mixer.limiter_reduction_db().is_finite());
    }

    /// The limiter itself: instant attack, one-pole release, and a nonsense ceiling is ignored
    /// instead of being used as a gain.
    #[test]
    fn the_master_limiter_attacks_on_the_sample_and_releases_over_its_time_constant() {
        let ceiling = master_limiter_ceiling();
        let mut limiter = MasterLimiter::new();
        assert_eq!(limiter.gain(), 1.0, "starts transparent");

        let mut burst = vec![0.0f32; 480];
        burst[0] = 1.0;
        let lowest = limiter.process(&mut burst, ceiling);
        assert!((lowest - ceiling).abs() < 1e-6);
        assert!((burst[0] - ceiling).abs() < 1e-6, "{}", burst[0]);
        // The attack landed on the ceiling and the release has already started recovering.
        assert!(limiter.gain() >= ceiling, "{}", limiter.gain());
        assert!(limiter.gain() < 1.0);
        // Nothing else in the burst follows the gain down (the zeros must stay silent).
        assert!(burst[1..].iter().all(|s| *s == 0.0));

        // One second of silence at 48 kHz is ~8 time constants: back at unity, never above it.
        let mut quiet = vec![0.0f32; SAMPLE_RATE as usize];
        limiter.process(&mut quiet, ceiling);
        let recovered = limiter.gain();
        assert!(
            recovered > 0.99 && recovered <= 1.0,
            "recovered to {recovered}"
        );

        // A NaN/zero/nonsense ceiling falls back to full scale instead of amplifying.
        let mut limiter = MasterLimiter::new();
        let mut samples = vec![0.5f32; 4];
        assert_eq!(limiter.process(&mut samples, f32::NAN), 1.0);
        assert_eq!(samples, vec![0.5f32; 4]);
        let mut samples = vec![0.5f32; 4];
        assert_eq!(limiter.process(&mut samples, 0.0), 1.0);
        assert_eq!(samples, vec![0.5f32; 4]);
    }

    /// A mute, an unmute and a fader move get there over one tick, without a step anywhere, and a
    /// gain that stays put is applied exactly.
    #[test]
    fn a_gain_change_is_a_ramp_not_a_step() {
        let mixer = Mixer::default();
        let ch = channel(&mixer, "ch");
        let channels = vec![ch.clone()];
        let mut pass = MixPass::new();
        let mut last = 0.5f32;
        let mut run = |level: f32| {
            ch.push(&[0.5f32; N]);
            pass.tick(&mixer, &channels, 1, false);
            for frame in pass.chunks[0].as_chunks::<CHANNELS>().0 {
                assert!((frame[0] - last).abs() < 0.005, "{last} to {}", frame[0]);
                last = frame[0];
            }
            assert!((last - 0.5 * level).abs() < 1e-4, "ended at {last}");
            pass.chunks[0].to_vec()
        };
        assert!(run(1.0).iter().all(|s| *s == 0.5));
        ch.set_muted(true);
        run(0.0);
        assert!(run(0.0).iter().all(|s| *s == 0.0));
        ch.set_muted(false);
        run(1.0);
        ch.set_volume(0.25);
        run(0.25);
        assert!(run(0.25).iter().all(|s| *s == 0.125));
    }

    /// Mix cost per 10 ms tick; `cargo test --release -p ferrous-audio mix_tick_cost -- --ignored
    /// --nocapture`. The 10 ms budget is 10 000 µs.
    #[test]
    #[ignore = "benchmark: prints the per-tick mix cost; run with --ignored --nocapture"]
    fn mix_tick_cost() {
        let mixer = Mixer::default();
        let channels: Vec<Arc<AudioChannel>> =
            (0..8).map(|i| channel(&mixer, &format!("ch{i}"))).collect();
        for (i, ch) in channels.iter().enumerate() {
            ch.set_tracks(0b11_1111 >> (i % 2));
        }
        let mut pass = MixPass::new();
        let feed = vec![0.1f32; N];
        let ticks = 5_000;
        // Feed the queues outside the timed region so the figure is the mix itself, not the
        // producer side.
        let mut elapsed = Duration::ZERO;
        for _ in 0..ticks {
            for ch in &channels {
                ch.push(&feed);
            }
            let started = Instant::now();
            pass.tick(&mixer, &channels, 0b11_1111, true);
            elapsed += started.elapsed();
        }
        let per_tick = elapsed.as_secs_f64() * 1e6 / ticks as f64;
        println!(
            "mix tick: {per_tick:.1} µs for {} channels x {N} samples ({:.1}% of the 10 ms period)",
            channels.len(),
            per_tick / 10_000.0 * 100.0
        );
        assert!(per_tick < 10_000.0, "a tick must fit in the 10 ms period");
    }
}

#[cfg(test)]
mod device_watch_tests {
    use super::*;

    /// A mixer with the three slots' *selections* set, as `AudioEngine::start` publishes them before
    /// any stream opens.
    fn mixer_with(selected: [Option<&str>; 3]) -> Mixer {
        let mixer = Mixer::default();
        for (kind, sel) in DeviceKind::ALL.into_iter().zip(selected) {
            let sel = sel.map(str::to_string);
            mixer.set_selected_device(kind, sel.clone());
            mixer.set_device_state(
                kind,
                DeviceSlotState {
                    selected: sel,
                    ..DeviceSlotState::default()
                },
            );
        }
        mixer
    }

    /// A fake OS: labels exist, one of them is the default, and "opening" a label that is not in the
    /// list fails exactly like cpal's `device not found`. It is the same shape `watch_device` uses,
    /// so the test drives the production decision function and state machine, only the sound card is
    /// fake.
    #[derive(Clone)]
    struct FakeOs {
        labels: Vec<&'static str>,
        default: Option<&'static str>,
    }

    impl FakeOs {
        fn seen(&self) -> DeviceEnumeration {
            DeviceEnumeration {
                labels: self.labels.iter().map(|l| l.to_string()).collect(),
                default: self.default.map(str::to_string),
            }
        }

        fn open(&self, target: Option<&str>) -> Result<String, String> {
            let label = target
                .map(str::to_string)
                .or_else(|| self.default.map(str::to_string))
                .ok_or_else(|| "no default device".to_string())?;
            if self.labels.contains(&label.as_str()) {
                Ok(label)
            } else {
                Err(format!("\"{label}\" not found"))
            }
        }
    }

    /// One watchdog poll for one slot, exactly as the device thread performs it: publish the default
    /// seen, decide, open the step's target, publish the result.
    fn poll_kind(mixer: &Mixer, os: &FakeOs, kind: DeviceKind) {
        let seen = os.seen();
        let mut state = mixer.device_state(kind);
        state.default_seen = seen.default.clone();
        mixer.set_device_state(kind, state.clone());
        let step = device_step(&state, &seen, false);
        if matches!(step, DeviceStep::Nothing) {
            return;
        }
        let target = step_target(&step, &state);
        mixer.apply_device_step(kind, &step, os.open(target.as_deref()));
    }

    /// The watchdog observes device *availability*; it must never touch a meter. This is the
    /// regression guard for the parallel workspace failure in `ferrous-ffi`'s
    /// `snapshot_reads_a_source_channels_meters_exactly_once`: with no mixer tick, 10 000 meter
    /// reads stay empty while every mixer method the watchdog calls is hammered from another
    /// thread.
    #[test]
    fn the_device_watchdog_never_touches_a_meter() {
        let mixer = Mixer::default();
        let ch = mixer.source_channel("watch-guard", "Watch guard");
        ch.levels.feed(&vec![0.5f32; 960]);
        assert_eq!(ch.levels.take().expect("the seeded burst").peak, [0.5, 0.5]);
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut n = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    for kind in DeviceKind::ALL {
                        let state = DeviceSlotState {
                            selected: Some("watch-device".into()),
                            open: Some("watch-device".into()),
                            generation: n,
                            ..DeviceSlotState::default()
                        };
                        mixer.set_device_state(kind, state);
                        let _ = mixer.device_states();
                        mixer.note_device_switch(
                            kind,
                            Some("watch-device".into()),
                            format!("watch-device-{n}"),
                        );
                        let _ = mixer.device_state(kind);
                    }
                    n += 1;
                    std::thread::yield_now();
                }
            });
            for _ in 0..10_000 {
                assert!(
                    ch.levels.take().is_none(),
                    "the watchdog produced or consumed a meter reading"
                );
                assert!(mixer.master_levels.take().is_none());
            }
            stop.store(true, Ordering::Relaxed);
        });
    }

    #[test]
    fn a_default_change_is_followed_only_when_the_selection_is_default() {
        // Selection "Default": Windows moving the default is followed.
        let mixer = mixer_with([None, None, None]);
        let mut os = FakeOs {
            labels: vec!["Speakers", "Headset"],
            default: Some("Speakers"),
        };
        poll_kind(&mixer, &os, DeviceKind::Output);
        let st = mixer.device_state(DeviceKind::Output);
        assert_eq!(st.open.as_deref(), Some("Speakers"));
        assert_eq!(st.generation, 1, "the first open is generation 1");
        assert_eq!(st.followed, 0, "the initial open is not a follow");

        os.default = Some("Headset"); // the user plugs in a headset
        poll_kind(&mixer, &os, DeviceKind::Output);
        let st = mixer.device_state(DeviceKind::Output);
        assert_eq!(
            st.open.as_deref(),
            Some("Headset"),
            "default selection follows"
        );
        assert_eq!(st.generation, 2);
        assert_eq!(st.followed, 1);
        let notices = mixer.take_device_notices();
        let follow = notices
            .iter()
            .find(|n| n.message.contains("Headset"))
            .expect("a follow is announced");
        assert!(!follow.error, "following the default is not an error");
        assert_eq!(follow.kind, DeviceKind::Output);

        // Selection explicit: the same OS change must not move the user's routing.
        let mixer = mixer_with([None, Some("Speakers"), None]);
        let mut os = FakeOs {
            labels: vec!["Speakers", "Headset"],
            default: Some("Speakers"),
        };
        poll_kind(&mixer, &os, DeviceKind::Output);
        os.default = Some("Headset");
        poll_kind(&mixer, &os, DeviceKind::Output);
        let st = mixer.device_state(DeviceKind::Output);
        assert_eq!(
            st.open.as_deref(),
            Some("Speakers"),
            "explicit selection is kept"
        );
        assert_eq!(st.followed, 0);
        assert_eq!(st.generation, 1, "nothing was reopened");
        assert!(
            mixer.take_device_notices().is_empty(),
            "a deliberate selection changing nothing is not a notification"
        );
    }

    #[test]
    fn an_unplugged_selection_falls_back_notifies_and_returns() {
        let mixer = mixer_with([Some("USB Mic"), None, None]);
        let mut os = FakeOs {
            labels: vec!["USB Mic", "Mic (Realtek)"],
            default: Some("Mic (Realtek)"),
        };
        poll_kind(&mixer, &os, DeviceKind::Input);
        let st = mixer.device_state(DeviceKind::Input);
        assert_eq!(st.open.as_deref(), Some("USB Mic"));
        assert_eq!(st.generation, 1);

        // Pulled mid-stream: the label disappears (the stream error path is tested separately).
        os.labels.remove(0);
        poll_kind(&mixer, &os, DeviceKind::Input);
        let st = mixer.device_state(DeviceKind::Input);
        assert_eq!(
            st.open.as_deref(),
            Some("Mic (Realtek)"),
            "the stream falls back to the default rather than going dead"
        );
        assert_eq!(
            st.selected.as_deref(),
            Some("USB Mic"),
            "the choice is remembered"
        );
        assert_eq!(st.lost, 1);
        assert_eq!(st.generation, 2);
        let notices = mixer.take_device_notices();
        let lost = notices
            .iter()
            .find(|n| n.message.contains("USB Mic") && n.message.contains("disconnected"))
            .expect("the unplug is named");
        assert!(
            lost.error,
            "an unplug is a visible error, not a silent dead track"
        );
        assert_eq!(lost.kind, DeviceKind::Input);

        // Plugged back in: recovered without the user touching anything.
        os.labels.insert(0, "USB Mic");
        poll_kind(&mixer, &os, DeviceKind::Input);
        let st = mixer.device_state(DeviceKind::Input);
        assert_eq!(st.open.as_deref(), Some("USB Mic"), "the selection returns");
        assert_eq!(st.returned, 1);
        assert_eq!(st.lost, 1, "the loss happened once");
        assert_eq!(st.generation, 3);
        let notices = mixer.take_device_notices();
        let back = notices
            .iter()
            .find(|n| n.message.contains("is back"))
            .expect("the return is announced");
        assert!(!back.error);
    }

    #[test]
    fn a_stream_error_reopens_in_place_without_losing_the_selection() {
        let mixer = mixer_with([Some("USB Mic"), Some("Speakers"), None]);
        let os = FakeOs {
            labels: vec!["USB Mic", "Speakers"],
            default: Some("Speakers"),
        };
        poll_kind(&mixer, &os, DeviceKind::Input);
        let before = mixer.device_state(DeviceKind::Input);
        assert_eq!(before.open.as_deref(), Some("USB Mic"));

        // A driver/format change invalidates the open stream: the error callback raises the flag,
        // and the watchdog's fast path decides Reopen.
        let mut failed = before.clone();
        failed.default_seen = os.seen().default;
        assert_eq!(
            device_step(&failed, &os.seen(), true),
            DeviceStep::Reopen,
            "a stream error reopens the current target"
        );
        let target = step_target(&DeviceStep::Reopen, &failed);
        assert_eq!(
            target.as_deref(),
            Some("USB Mic"),
            "reopened in place, not on the default"
        );
        // Simulate the re-enumerated device coming back under the same label (a new default format
        // is resampled, see the 48 kHz test): the reopen keeps the slot's identity.
        mixer.apply_device_step(
            DeviceKind::Input,
            &DeviceStep::Reopen,
            os.open(target.as_deref()),
        );
        let after = mixer.device_state(DeviceKind::Input);
        assert_eq!(after.selected.as_deref(), Some("USB Mic"));
        assert_eq!(after.open.as_deref(), Some("USB Mic"));
        assert_eq!(
            after.generation,
            before.generation + 1,
            "the reopen is a new generation"
        );
        assert_eq!(after.followed, 0, "a reopen is not a default follow");
        assert_eq!(after.lost, 0, "a reopen is not a loss");
        let notices = mixer.take_device_notices();
        assert!(
            notices.iter().any(|n| n.message.contains("is back")),
            "the reopen is reported: {notices:?}"
        );
    }

    #[test]
    fn an_empty_enumeration_is_not_a_mass_unplug() {
        let mixer = mixer_with([Some("USB Mic"), None, None]);
        let os = FakeOs {
            labels: vec!["USB Mic"],
            default: Some("USB Mic"),
        };
        poll_kind(&mixer, &os, DeviceKind::Input);
        let before = mixer.device_state(DeviceKind::Input);

        // A COM hiccup: no devices reported at all. The stream and the selection stay.
        let empty = DeviceEnumeration::default();
        assert_eq!(
            device_step(&before, &empty, false),
            DeviceStep::Nothing,
            "an empty list must not tear anything down"
        );
        let opened = mixer.device_state(DeviceKind::Input);
        assert_eq!(opened.open, before.open);
        assert_eq!(opened.generation, before.generation);
        assert_eq!(mixer.take_device_notices().len(), 0);
    }

    #[test]
    fn a_failed_fallback_is_retried_and_reported_once_per_target() {
        let mixer = mixer_with([Some("USB Mic"), None, None]);
        let os = FakeOs {
            labels: vec!["Speakers"],
            default: None, // no usable default either
        };
        poll_kind(&mixer, &os, DeviceKind::Input);
        assert_eq!(
            mixer.device_state(DeviceKind::Input).open,
            None,
            "nothing could be opened, and the slot says so"
        );
        let st = mixer.device_state(DeviceKind::Input);
        assert!(st.error.is_some(), "the reason is published");
        assert_eq!(st.selected.as_deref(), Some("USB Mic"));
        // Repeating the same failed target does not repeat the notice (the UI must not spam).
        poll_kind(&mixer, &os, DeviceKind::Input);
        poll_kind(&mixer, &os, DeviceKind::Input);
        let notices = mixer.take_device_notices();
        assert_eq!(
            notices
                .iter()
                .filter(|n| n.message.contains("no default"))
                .count(),
            1,
            "one message per outcome: {notices:?}"
        );
    }

    #[test]
    fn a_device_at_another_rate_is_resampled_and_never_enters_the_mix_at_its_own_rate() {
        assert_eq!(SAMPLE_RATE, 48_000, "the mixer's clock is the contract");
        // Capture: a 44.1 kHz device is converted to the 48 kHz mix (`typed`).
        let block = vec![0.5f32; 441 * 2];
        let mut capture = capture_resampler(44_100);
        let mut out = Vec::new();
        for _ in 0..100 {
            capture.process(&block, &mut out);
        }
        let cap_frames = out.len() / 2;
        // The sinc resampler withholds a fixed lookahead of input frames, so
        // the count is short by that constant, not by drift.
        assert!(
            (cap_frames as i64 - 48_000).abs() <= 60,
            "one second of 44.1 kHz became {cap_frames} frames, not 48 000"
        );
        // Monitor: the 48 kHz mix is converted down to the device's rate (`open_monitor`).
        let block = vec![0.5f32; 480 * 2];
        let mut monitor = SincResampler::new(SAMPLE_RATE, 44_100);
        let mut out = Vec::new();
        for _ in 0..100 {
            monitor.process(&block, &mut out);
        }
        let mon_frames = out.len() / 2;
        assert!(
            (mon_frames as i64 - 44_100).abs() <= 60,
            "one second of the mix became {mon_frames} frames, not 44 100"
        );
        // And a 48 kHz device passes through untouched: no double conversion.
        let mut pass = capture_resampler(48_000);
        let mut out = Vec::new();
        pass.process(&block, &mut out);
        assert_eq!(out, block, "a matching rate is a pass-through");
    }

    /// Voicemeeter's devices skip a buffer now and then and say so. That is not a dead device: it was
    /// reopened five times over and then left silent.
    #[test]
    fn a_skipped_buffer_does_not_count_as_a_failure() {
        use cpal::ErrorKind;
        let health = StreamHealth::default();
        let mut reported = false;
        for _ in 0..100 {
            health.report(ErrorKind::Xrun);
        }
        health.report(ErrorKind::RealtimeDenied);
        health.report(ErrorKind::DeviceChanged);
        assert_eq!(take_stream_error(&health, &mut reported), None);
        for kind in [
            ErrorKind::DeviceNotAvailable,
            ErrorKind::StreamInvalidated,
            ErrorKind::BackendError,
        ] {
            let health = StreamHealth::default();
            health.report(kind);
            assert_eq!(take_stream_error(&health, &mut false), Some(1), "{kind:?}");
            assert_eq!(health.reason(), kind.to_string());
        }
    }

    /// F4: a stream that errors on every buffer must produce one log line per failure episode,
    /// with the number of reports the callback accumulated, not one line per buffer. The callback
    /// itself only sets `failed` and bumps `errors` (see `typed`/`open_monitor`).
    #[test]
    fn a_stream_error_is_logged_once_per_state_change_with_a_suppression_count() {
        let health = StreamHealth::default();
        let mut reported = false;
        // Healthy: nothing to log.
        assert_eq!(take_stream_error(&health, &mut reported), None);
        // The callback fires five times before the device thread's next 50 ms tick.
        for _ in 0..5 {
            health.failed.store(true, Ordering::Relaxed);
            health.errors.fetch_add(1, Ordering::Relaxed);
        }
        assert_eq!(
            take_stream_error(&health, &mut reported),
            Some(5),
            "the first tick logs once with the five suppressed reports"
        );
        // Still failed: the extra report is suppressed, not logged again.
        health.errors.fetch_add(1, Ordering::Relaxed);
        assert_eq!(take_stream_error(&health, &mut reported), None);
        // The device thread handles the error (a reopen attempt) and clears the flag.
        health.failed.store(false, Ordering::Relaxed);
        assert_eq!(take_stream_error(&health, &mut reported), None);
        // A later failure is a new state change and is logged again.
        health.failed.store(true, Ordering::Relaxed);
        health.errors.fetch_add(1, Ordering::Relaxed);
        assert_eq!(take_stream_error(&health, &mut reported), Some(1));
    }
}

#[cfg(test)]
mod device_step_failure_tests {
    use super::*;

    fn state(selected: Option<&str>, open: Option<&str>) -> DeviceSlotState {
        DeviceSlotState {
            selected: selected.map(str::to_string),
            open: open.map(str::to_string),
            generation: 3,
            ..DeviceSlotState::default()
        }
    }

    #[test]
    fn a_failed_return_keeps_the_fallback_reported_open() {
        let mixer = Mixer::default();
        let before = state(Some("USB Mic"), Some("Mic (Realtek)"));
        mixer.set_device_state(DeviceKind::Input, before.clone());
        mixer.apply_device_step(
            DeviceKind::Input,
            &DeviceStep::Return {
                device: "USB Mic".into(),
            },
            Err("\"USB Mic\" not found".into()),
        );
        let after = mixer.device_state(DeviceKind::Input);
        assert_eq!(
            after.open.as_deref(),
            Some("Mic (Realtek)"),
            "the fallback stream is still playing, so it is still what is open"
        );
        assert_eq!(after.generation, before.generation, "nothing was reopened");
        assert!(after.error.is_some());
    }

    #[test]
    fn a_failed_reopen_reports_the_slot_silent() {
        let mixer = Mixer::default();
        let before = state(Some("USB Mic"), Some("USB Mic"));
        mixer.set_device_state(DeviceKind::Input, before.clone());
        mixer.apply_device_step(
            DeviceKind::Input,
            &DeviceStep::Reopen,
            Err("device invalidated".into()),
        );
        let after = mixer.device_state(DeviceKind::Input);
        assert_eq!(after.open, None, "the dead stream is not reported as open");
        assert_eq!(
            after.selected.as_deref(),
            Some("USB Mic"),
            "the choice is kept"
        );
        assert!(after.error.is_some());
    }
}

#[cfg(test)]
mod reopen_tests {
    use super::*;

    const KEY: &str = "VB-Audio Voicemeeter VAIO";

    /// The schedule is the contract: two immediate tries (a device re-enumerating), then 250 ms,
    /// 1 s, 5 s, and give up on the sixth observation (AUDIT-LINK-FULL §14.15).
    #[test]
    fn the_reopen_delay_is_two_fast_tries_then_250ms_1s_5s() {
        assert_eq!(reopen_delay(1), Duration::ZERO);
        assert_eq!(reopen_delay(2), Duration::ZERO);
        assert_eq!(reopen_delay(3), Duration::from_millis(250));
        assert_eq!(reopen_delay(4), Duration::from_secs(1));
        assert_eq!(reopen_delay(5), Duration::from_secs(5));
        assert!(reopen_delay(6) >= Duration::from_secs(5));
    }

    /// The reported spin: the stream opens and immediately errors, on every open. Simulated at the
    /// watchdog's 50 ms tick, the target is reopened a bounded number of times in the first 10 s,
    /// then given up exactly once - no continue: for ever.
    #[test]
    fn an_open_that_errors_immediately_is_bounded_then_given_up() {
        let mut g = ReopenState::default();
        let mut attempts = 0usize;
        let mut gave_up_at = None;
        let mut t = 0u64;
        while t <= 10_000 {
            // A stream exists and errors again before the next tick: the flag stays raised.
            match g.on_error(KEY, t) {
                ReopenAction::Retry => {
                    attempts += 1;
                    g.opened(t);
                }
                ReopenAction::Wait => {}
                ReopenAction::GiveUp => {
                    gave_up_at = Some(t);
                    break;
                }
                ReopenAction::Ignored => panic!("gave up twice"),
            }
            t += 50;
        }
        assert_eq!(
            attempts, REOPEN_MAX_ATTEMPTS as usize,
            "at most the schedule's attempts, never one per tick"
        );
        let at = gave_up_at.expect("the target must be given up inside 10 s");
        assert!(at <= 10_000, "gave up at {at} ms");
        assert_eq!(
            g.on_error(KEY, at + 50),
            ReopenAction::Ignored,
            "one give-up, then silence"
        );
    }

    /// An error once and then a working stream recovers on the first retry; a stream that survives
    /// five seconds resets the count, so a later fault is fast again.
    #[test]
    fn a_single_error_recovers_on_the_first_retry() {
        let mut g = ReopenState::default();
        assert_eq!(g.on_error(KEY, 0), ReopenAction::Retry);
        g.opened(0);
        // A real new fault a minute later: the stream was healthy, so this is attempt one again.
        assert_eq!(g.on_error(KEY, 60_000), ReopenAction::Retry);
        g.opened(60_000);
        assert_eq!(g.attempts, 1);
        // Consecutive faults still get the fast first two tries.
        assert_eq!(g.on_error(KEY, 60_001), ReopenAction::Retry);
        g.opened(60_001);
        assert_eq!(g.attempts, 2);
        // The third backs off 250 ms.
        assert_eq!(g.on_error(KEY, 60_002), ReopenAction::Wait);
        assert_eq!(g.on_error(KEY, 60_252), ReopenAction::Retry);
    }

    #[test]
    fn silent_channels_are_named_in_one_message() {
        let names: Vec<String> = ["System", "Game", "Chat"].map(String::from).into();
        assert_eq!(listed(&names[..1]), "System");
        assert_eq!(listed(&names[..2]), "System and Game");
        assert_eq!(
            extras_silent(&names, "it was unplugged or turned off"),
            "No sound from System, Game and Chat: it was unplugged or turned off. Ferrous Studio \
             keeps trying."
        );
    }

    /// Every GoXLR channel is tried again, but not in a loop.
    #[test]
    fn a_silent_channel_is_tried_again_after_a_while() {
        let mixer = Mixer::default();
        let ch = mixer.add_permanent("goxlr-system", "System", 1.0);
        let mut e = ExtraInput::new(ch, &ferrous_core::ExtraAudioInput::default());
        let t = Instant::now();
        assert!(e.due(t), "straight away at the start");
        e.next_try = Some(t + DEVICE_RETRY);
        assert!(!e.due(t + Duration::from_secs(1)));
        assert!(e.due(t + DEVICE_RETRY));
    }

    #[test]
    fn monitoring_nobody_uses_is_not_warned_about() {
        let mixer = Mixer::default();
        let ch = mixer.add_permanent("mic", "Mic", 1.0);
        mixer.note_device_error(DeviceKind::Monitor, "held".into());
        assert!(mixer.take_device_notices().is_empty());
        assert!(mixer.device_state(DeviceKind::Monitor).error.is_some());
        ch.set_monitor(MonitorMode::MonitorAndOutput);
        mixer.note_device_error(DeviceKind::Monitor, "held".into());
        assert_eq!(mixer.take_device_notices().len(), 1);
        ch.set_monitor(MonitorMode::Off);
        mixer.note_device_error(DeviceKind::Output, "held".into());
        assert_eq!(mixer.take_device_notices().len(), 1, "desktop sound always");
    }

    #[test]
    fn a_device_another_app_keeps_is_said_in_words() {
        let raw = "Failed to initialize audio client: OS Error -2004287478 (FormatMessageW() \
                   returned error 317) (os error -2004287478)";
        let said = plain_open_error(raw);
        assert!(said.starts_with("another app is keeping it"), "{said}");
        assert!(!said.contains("2004287478"));
        assert_eq!(plain_open_error("something else"), "something else");
        // One problem, one sentence.
        let desktop = open_failed(DeviceKind::Output, "desktop audio", raw);
        assert_eq!(
            desktop,
            open_failed(DeviceKind::Monitor, "audio monitoring", raw)
        );
        assert!(
            desktop.starts_with("Another app is keeping your speakers"),
            "{desktop}"
        );
        assert!(open_failed(DeviceKind::Input, "microphone", raw).contains("your microphone"));
        assert_eq!(
            open_failed(DeviceKind::Input, "microphone", "gone"),
            "microphone unavailable: gone"
        );
    }

    /// A real unplug (fallback to the default) or the device returning by label is a *different*
    /// target, and must not wait behind the failing target's backoff or give-up.
    #[test]
    fn a_different_target_is_not_delayed_by_the_failing_targets_backoff() {
        let mut g = ReopenState {
            key: KEY.into(),
            attempts: 4,
            next_at_ms: Some(9_000),
            opened_at_ms: None,
            gave_up: false,
        };
        assert_eq!(g.on_error(KEY, 100), ReopenAction::Wait);
        assert_eq!(
            g.on_error("Speakers", 100),
            ReopenAction::Retry,
            "a new target opens immediately"
        );
        assert_eq!(g.key, "Speakers");
        assert_eq!(g.attempts, 1);

        let mut g = ReopenState {
            key: KEY.into(),
            attempts: 5,
            next_at_ms: None,
            opened_at_ms: None,
            gave_up: true,
        };
        assert!(g.gave_up_for(KEY));
        assert!(!g.gave_up_for("Speakers"));
        assert_eq!(g.on_error("Speakers", 0), ReopenAction::Retry);
    }

    /// The message the user sees when a slot gives up: the device, how many times, and what to do.
    #[test]
    fn the_give_up_notice_names_the_device_and_what_to_do() {
        let m = device_failure_message(DeviceKind::Output, Some(KEY));
        assert!(m.contains(KEY), "{m}");
        assert!(m.contains("5 tries"), "{m}");
        assert!(m.contains("Windows sound settings"), "{m}");
        assert!(m.contains("desktop audio device"), "{m}");
        let d = device_failure_message(DeviceKind::Input, None);
        assert!(d.contains("system default audio device"), "{d}");
        assert!(d.contains("microphone"), "{d}");
    }

    /// The poll may only reopen the device a step would actually open; that is what blocks a
    /// FallBack/Return from resurrecting a target the watchdog gave up on.
    #[test]
    fn the_poll_target_is_the_device_it_would_open() {
        let state = DeviceSlotState {
            open: Some("A".into()),
            ..DeviceSlotState::default()
        };
        assert_eq!(
            step_key(&DeviceStep::Follow(None), &state, Some("B")).as_deref(),
            Some("B")
        );
        assert_eq!(
            step_key(
                &DeviceStep::FallBack { lost: "A".into() },
                &state,
                Some("B")
            )
            .as_deref(),
            Some("B")
        );
        assert_eq!(
            step_key(
                &DeviceStep::Return { device: "A".into() },
                &state,
                Some("B")
            )
            .as_deref(),
            Some("A")
        );
        assert_eq!(
            step_key(&DeviceStep::Reopen, &state, Some("B")).as_deref(),
            Some("A")
        );
    }

    /// Give-up is honest in the published state and produces exactly one named notice: no open
    /// device, "keeps failing: …" as the reason, the loss counted, and the sentence the shell shows.
    #[test]
    fn giving_up_marks_the_slot_and_notifies_once_with_the_device() {
        let mixer = Mixer::default();
        let msg = device_failure_message(DeviceKind::Output, Some(KEY));
        mixer.note_device_failure(DeviceKind::Output, msg.clone());
        let st = mixer.device_state(DeviceKind::Output);
        assert_eq!(st.open, None);
        assert!(
            st.error
                .as_deref()
                .is_some_and(|e| e.starts_with("keeps failing:")),
            "{:?}",
            st.error
        );
        assert_eq!(st.lost, 1);
        let notices = mixer.take_device_notices();
        assert_eq!(notices.len(), 1, "one notice per give-up");
        assert_eq!(notices[0].kind, DeviceKind::Output);
        assert!(notices[0].error);
        assert!(notices[0].message.contains(KEY));
    }
}

/// A counting allocator for the audio audit (`docs/archive/AUDIT-AUDIO.md`).
///
/// The counter is **thread-local** and off by default, so the rest of the unit-test binary (and the
/// test harness, running tests in parallel) cannot inflate a measurement. The allocator itself only
/// forwards to `System`; when counting is on it costs one relaxed load and one cell increment per
/// allocation.
///
/// `#[global_allocator]` is `#[cfg(test)]`: a normal build of this crate (and every dependent's
/// normal build) does not get it. Only this crate's unit-test binary does.
#[cfg(test)]
mod alloc_audit {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    /// Per-thread so parallel tests cannot turn each other's measurement on or off.
    #[derive(Clone, Copy)]
    struct Counter {
        on: bool,
        allocs: u64,
    }

    thread_local! {
        static COUNTER: Cell<Counter> = const { Cell::new(Counter { on: false, allocs: 0 }) };
    }

    struct CountingAlloc;

    // SAFETY: every method forwards to `System` unchanged. The only addition is one thread-local
    // cell access when counting — it does not allocate.
    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let _ = COUNTER.try_with(|c| {
                let mut v = c.get();
                if v.on {
                    v.allocs += 1;
                    c.set(v);
                }
            });
            // SAFETY: forwarding with the caller's layout.
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: forwarding the pointer/layout we were given.
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
            let _ = COUNTER.try_with(|c| {
                let mut v = c.get();
                if v.on {
                    v.allocs += 1;
                    c.set(v);
                }
            });
            // SAFETY: forwarding the pointer/layout we were given.
            unsafe { System.realloc(ptr, layout, new) }
        }
    }

    #[global_allocator]
    static GLOBAL: CountingAlloc = CountingAlloc;

    struct Counting;

    impl Counting {
        fn start() -> Self {
            COUNTER.with(|c| {
                c.set(Counter {
                    on: true,
                    allocs: 0,
                })
            });
            Self
        }
        fn stop(self) -> u64 {
            COUNTER.with(|c| {
                let v = c.get();
                c.set(Counter {
                    on: false,
                    allocs: 0,
                });
                v.allocs
            })
        }
    }

    /// Allocations made on **this thread** by `f`.
    fn count_allocs(f: impl FnOnce()) -> u64 {
        let counting = Counting::start();
        f();
        counting.stop()
    }

    /// Every stall is made up for in full, so a thousand of them leave the sound where the clock is.
    #[test]
    fn stalls_do_not_add_up_to_a_lag() {
        let period = Duration::from_millis(10);
        let start = Instant::now();
        let (mut next, mut after, mut ticks) = (start, start, 0u64);
        for stall in 0..1_000u64 {
            // 120.0 to 126.9 ms late each time.
            after = after.max(next) + Duration::from_micros(120_000 + stall % 70 * 100);
            next += period;
            ticks += skip_stalled(&mut next, after, period) + 1;
        }
        let clock = after.duration_since(start).as_millis() as i64;
        assert!(
            (clock - ticks as i64 * 10).abs() <= 10,
            "{ticks} ticks in {clock} ms"
        );
    }

    /// The 10 ms mix tick must not allocate in steady state: the channel snapshot is reused, the
    /// track buffers are ping-ponged instead of copied, and a subscriber that keeps up holds no
    /// chunk. Busy mix: three tracks, the master limiter engaged (0.99 > the -0.8 dB ceiling), one
    /// subscriber, the monitor off.
    #[test]
    fn a_mix_tick_allocates_nothing_in_steady_state() {
        let mixer = Mixer::default();
        let chans: Vec<Arc<AudioChannel>> = (0..3)
            .map(|i| {
                let ch = mixer.source_channel(&format!("ch{i}"), &format!("Channel {i}"));
                ch.set_tracks(1 << i);
                ch
            })
            .collect();
        let (tx, rx) = crossbeam_channel::bounded(200);
        let subs = Mutex::new(vec![Subscriber {
            track: 0,
            tx,
            dropped: Arc::new(AtomicU64::new(0)),
        }]);
        let monitor: Mutex<Option<Sender<Chunk>>> = Mutex::new(None);
        let mut pass = MixPass::new();
        let mut channels: Vec<Arc<AudioChannel>> = Vec::new();
        let feed = vec![0.99f32; CHUNK_FRAMES * CHANNELS];
        // Warm up: the first snapshot, tick and delivery size every buffer.
        for _ in 0..4 {
            for ch in &chans {
                ch.push(&feed);
            }
            mix_once(&mixer, &subs, &monitor, &mut pass, &mut channels);
            let _ = rx.try_recv();
        }
        let n = count_allocs(|| {
            for _ in 0..100 {
                for ch in &chans {
                    ch.push(&feed);
                }
                mix_once(&mixer, &subs, &monitor, &mut pass, &mut channels);
                // The subscriber keeps up, so it holds no chunk across a tick.
                let _ = rx.try_recv();
            }
        });
        eprintln!("mix ticks: {n} allocation(s) over 100 ticks");
        assert_eq!(
            n, 0,
            "a steady-state mix tick allocated {n} time(s) over 100 ticks"
        );
    }

    /// A track that is merely playing must not copy its buffer: when a subscriber still holds the
    /// previous chunk, the tick swaps to the track's spare buffer instead of `Arc::make_mut`'s
    /// Arc-box + 3.84 kB copy.
    #[test]
    fn a_held_chunk_does_not_copy_the_mix_buffer() {
        let mixer = Mixer::default();
        let _desktop = mixer.add_permanent("desktop", "Desktop Audio", 1.0);
        let channels = mixer.channels();
        let mut pass = MixPass::new();
        pass.tick(&mixer, &channels, 1, false);
        let base = count_allocs(|| {
            pass.tick(&mixer, &channels, 1, false);
        });
        // What a subscriber that has not dropped last tick's chunk still holds.
        let held = pass.chunks[0].clone();
        let n = count_allocs(|| {
            pass.tick(&mixer, &channels, 1, false);
        });
        drop(held);
        eprintln!("tick with no held chunk: {base} alloc(s); with one held: {n}");
        assert_eq!(base, 0, "a steady-state tick allocated {base} time(s)");
        assert_eq!(
            n, 0,
            "a held chunk made the tick copy its buffer ({n} allocation(s))"
        );
    }

    /// A control change (a fader move) still takes effect on the very next tick, with the
    /// ping-pong buffers in place.
    #[test]
    fn a_control_change_takes_effect_on_the_next_tick() {
        let mixer = Mixer::default();
        let ch = mixer.source_channel("desktop", "Desktop Audio");
        ch.set_tracks(1);
        let channels = vec![ch.clone()];
        let mut pass = MixPass::new();
        let feed = vec![0.5f32; CHUNK_FRAMES * CHANNELS];
        ch.push(&feed);
        pass.tick(&mixer, &channels, 1, false);
        assert!(
            pass.chunks[0].iter().all(|s| (*s - 0.5).abs() < 1e-6),
            "the first tick plays the channel at unity"
        );
        ch.set_volume(0.5);
        ch.push(&feed);
        pass.tick(&mixer, &channels, 1, false);
        assert!(
            (pass.chunks[0].last().unwrap() - 0.25).abs() < 1e-4,
            "the fader change is complete by the end of the next tick"
        );
    }

    /// The capture handoff is a fixed SPSC ring: pushing a backlog into a full ring drops the newest
    /// samples, counts them, and never grows. (The old `VecDeque` grew 960 → 96,960 samples.)
    #[test]
    fn the_capture_ring_drops_the_newest_and_counts_it_without_growing() {
        let ring = Arc::new(SampleRing::new());
        let full = vec![0.25f32; CAPTURE_RING_SAMPLES];
        ring.push(&full);
        assert_eq!(ring.used_samples(), CAPTURE_RING_SAMPLES);
        assert_eq!(ring.dropped_samples(), 0);
        let extra = vec![0.5f32; CHUNK_FRAMES * CHANNELS];
        ring.push(&extra);
        assert_eq!(ring.used_samples(), CAPTURE_RING_SAMPLES, "no growth");
        assert_eq!(
            ring.dropped_samples(),
            (CHUNK_FRAMES * CHANNELS) as u64,
            "the newest block is dropped and counted"
        );
    }

    /// The reader trims to the mixer's 60 ms hold, keeps whole stereo frames in order, and counts
    /// the trim. A ramp proves which samples survive.
    #[test]
    fn the_capture_ring_trims_to_the_mixers_hold_and_counts_it() {
        let ring = Arc::new(SampleRing::new());
        let mut next = 0u32;
        for _ in 0..200 {
            let block: Vec<f32> = (0..CHUNK_FRAMES * CHANNELS)
                .map(|_| {
                    next = next.wrapping_add(1);
                    next as f32
                })
                .collect();
            ring.push(&block);
        }
        // 2 s offered; the ring holds the first second (drop-newest overflow) and the reader trims
        // that to the newest 60 ms of it.
        assert_eq!(ring.dropped_samples(), CAPTURE_RING_SAMPLES as u64);
        let mut out = [0.0f32; CHUNK_FRAMES * CHANNELS];
        ring.drain(&mut out, 5_760);
        let keep_start = CAPTURE_RING_SAMPLES - 5_760; // first sample the trim keeps
        assert_eq!(out[0], (keep_start + 1) as f32);
        assert_eq!(out[out.len() - 1], (keep_start + out.len()) as f32);
        assert_eq!(ring.used_samples(), 5_760 - out.len());
        assert_eq!(
            ring.dropped_samples(),
            CAPTURE_RING_SAMPLES as u64 + (CAPTURE_RING_SAMPLES - 5_760) as u64,
            "overflow plus trim"
        );
    }

    /// Feeds a 440 Hz tone as a device would, `arrivals(tick)` blocks of 10 ms per mix tick. Returns
    /// what was mixed, and how much was waiting after each tick, in ms.
    fn tone_through_the_ring(ticks: u32, arrivals: impl Fn(u32) -> u32) -> (Vec<f32>, Vec<usize>) {
        let ring = SampleRing::new();
        let (mut at, mut heard, mut waiting) = (0u64, Vec::new(), Vec::new());
        let mut out = [0.0f32; CHUNK_FRAMES * CHANNELS];
        for tick in 0..ticks {
            for _ in 0..arrivals(tick) {
                let block: Vec<f32> = (0..CHUNK_FRAMES)
                    .flat_map(|_| {
                        let t = at as f64 / f64::from(SAMPLE_RATE);
                        at += 1;
                        [(t * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.5; CHANNELS]
                    })
                    .collect();
                ring.push(&block);
            }
            ring.drain(&mut out, 5_760);
            heard.extend(out.iter().step_by(CHANNELS));
            waiting.push(ring.used_samples() / (CHUNK_FRAMES * CHANNELS) * 10);
        }
        (heard, waiting)
    }

    fn loudest_step(sound: &[f32]) -> f32 {
        sound
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    }

    /// A hitch used to leave the channel late for the rest of the session.
    #[test]
    fn a_pile_up_drains_without_a_click() {
        // Six blocks arrive at once after half a second, then one per tick as before.
        let (heard, waiting) = tone_through_the_ring(1_000, |t| if t == 50 { 6 } else { 1 });
        assert_eq!(waiting[60], 50, "the pile-up");
        assert_eq!(waiting[999], 10, "only the cushion is left");
        // A 440 Hz tone at half scale moves 0.029 per sample; a cut would jump up to 1.0.
        let step = loudest_step(&heard[CHUNK_FRAMES * 60..]);
        assert!(step < 0.06, "a jump of {step}");
    }

    /// A device that delivers in lumps keeps the cushion it needs, and is not cut again and again.
    #[test]
    fn uneven_delivery_settles_on_a_bigger_cushion() {
        // Every 2.5 s nothing comes for 30 ms, then it catches up.
        let (heard, waiting) = tone_through_the_ring(12_000, |t| match t {
            50 => 6,
            _ => match t % 250 {
                100..=102 => 0,
                103 => 4,
                _ => 1,
            },
        });
        let gaps = heard[CHUNK_FRAMES * 9_000..]
            .windows(8)
            .filter(|w| w.iter().all(|s| *s == 0.0))
            .count();
        assert_eq!(gaps, 0, "no holes once it has settled");
        assert!(waiting[11_999] <= 40, "{} ms", waiting[11_999]);
    }

    /// The capture callback's steady state (a 10 ms block in, the mixer draining it) allocates
    /// nothing. The ring has no mutex: the producer and consumer only touch atomics.
    #[test]
    fn the_capture_ring_never_allocates_in_the_callback() {
        let ring = Arc::new(SampleRing::new());
        let block = vec![0.0f32; CHUNK_FRAMES * CHANNELS];
        let mut out = [0.0f32; CHUNK_FRAMES * CHANNELS];
        for _ in 0..8 {
            ring.push(&block);
            ring.drain(&mut out, usize::MAX);
        }
        let n = count_allocs(|| {
            for _ in 0..100 {
                ring.push(&block);
                ring.drain(&mut out, usize::MAX);
            }
        });
        assert_eq!(n, 0, "steady-state ring push/drain allocated {n} time(s)");
    }

    /// `buffered_ms` is a lock-free gauge over the ring's indices.
    #[test]
    fn buffered_ms_reads_the_ring() {
        let ch = AudioChannel::new("t", "Test", false);
        ch.push(&vec![0.0f32; CHUNK_FRAMES * CHANNELS]); // 10 ms
        let ms = ch.buffered_ms();
        assert!((ms - 10.0).abs() < 0.1, "{ms}");
        assert_eq!(ch.dropped_samples(), 0);
    }

    /// The monitor callback trims after every chunk, so a 50-chunk burst cannot grow its queue past
    /// the capacity it was opened with.
    #[test]
    fn the_monitor_queue_never_grows_across_a_burst() {
        let cap = (SAMPLE_RATE as usize / 10) * CHANNELS;
        let mut queue: VecDeque<f32> = VecDeque::with_capacity(cap * 2);
        let capacity = queue.capacity();
        let chunk = vec![0.0f32; CHUNK_FRAMES * CHANNELS];
        for _ in 0..50 {
            queue.extend(chunk.iter().copied());
            trim_monitor_queue(&mut queue, cap);
        }
        assert_eq!(queue.capacity(), capacity, "the monitor queue reallocated");
        assert!(queue.len() <= cap);
    }
}
