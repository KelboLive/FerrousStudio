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
//! # Device switching
//! [`Mixer::set_device`] swaps the desktop (output/loopback) or microphone (input) capture
//! stream at runtime. cpal streams are not `Send`, so they live on the engine's device thread;
//! the call posts a command there and waits (bounded) for the answer. The new stream is opened
//! and started *before* the old one is dropped, so a failed switch leaves the previous device
//! running and returns the reason instead of quietly silencing the channel.

pub mod filters;
pub mod goxlr;
pub mod loudness;
mod resample;
pub mod soundboard;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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
pub use resample::LinearResampler;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// 10 ms of audio per chunk.
pub const CHUNK_FRAMES: usize = 480;
/// Interleaved stereo f32 samples.
pub type Chunk = Arc<Vec<f32>>;

#[derive(Default)]
pub struct AtomicF32(AtomicU32);
impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }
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

    /// Levels since the last call; `None` if no audio arrived in between.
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
    buffer: Buffer,
    permanent: bool,
    /// Extra gain multiplier the Soundboard applies to duck this channel while a pad plays
    /// (1.0 = no ducking). Separate from `volume` so ducking doesn't fight the user's fader.
    duck: AtomicF32,
}

impl AudioChannel {
    fn new(id: &str, name: &str, permanent: bool) -> Self {
        Self {
            id: id.to_string(),
            name: Mutex::new(name.to_string()),
            volume: AtomicF32::new(1.0),
            balance: AtomicF32::new(0.0),
            muted: AtomicBool::new(false),
            solo: AtomicBool::new(false),
            peak: AtomicF32::default(),
            levels: LevelTap::default(),
            active: AtomicBool::new(false),
            tracks: AtomicU32::new(1),
            monitor: AtomicU32::new(MonitorMode::Off as u32),
            filters: Mutex::new(filters::FilterChain::default()),
            delay_ms: AtomicU32::new(0),
            delay: Mutex::new(DelayLine::default()),
            buffer: Arc::default(),
            permanent,
            duck: AtomicF32::new(1.0),
        }
    }
    pub fn volume(&self) -> f32 {
        self.volume.get()
    }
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
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }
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
        self.buffer.lock().len() as f32 / CHANNELS as f32 / SAMPLE_RATE as f32 * 1000.0
    }

    pub fn delay_ms(&self) -> u32 {
        self.delay_ms.load(Ordering::Relaxed)
    }
    /// Holds the channel back (audio sync offset), 0 to `MAX_DELAY_MS`.
    pub fn set_delay_ms(&self, ms: u32) {
        self.delay_ms.store(ms.min(MAX_DELAY_MS), Ordering::Relaxed)
    }

    pub fn tracks(&self) -> u32 {
        self.tracks.load(Ordering::Relaxed)
    }
    pub fn set_tracks(&self, mask: u32) {
        self.tracks
            .store(mask & ((1 << MAX_TRACKS) - 1), Ordering::Relaxed)
    }
    pub fn monitor(&self) -> MonitorMode {
        match self.monitor.load(Ordering::Relaxed) {
            1 => MonitorMode::MonitorOnly,
            2 => MonitorMode::MonitorAndOutput,
            _ => MonitorMode::Off,
        }
    }
    pub fn set_monitor(&self, m: MonitorMode) {
        self.monitor.store(m as u32, Ordering::Relaxed)
    }
    /// Feeds interleaved 48 kHz stereo samples (for sources that already
    /// produce 48 kHz, e.g. FFmpeg-decoded media).
    pub fn push(&self, samples: &[f32]) {
        self.active.store(true, Ordering::Relaxed);
        push_capped(&self.buffer, samples);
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

fn push_capped(buf: &Buffer, samples: &[f32]) {
    let mut q = buf.lock();
    q.extend(samples.iter().copied());
    // Hard cap at 1 s in case the mixer stalls.
    let cap = SAMPLE_RATE as usize * CHANNELS;
    if q.len() > cap {
        let excess = q.len() - cap;
        q.drain(..excess - excess % CHANNELS);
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
    /// Live device selection, updated by a successful switch.
    devices: Mutex<SelectedDevices>,
    /// Commands for the thread that owns the cpal streams; `None` until an engine starts.
    device_tx: Mutex<Option<Sender<DeviceCommand>>>,
    /// EBU R 128 metering of every track and the master (see [`loudness`]).
    loudness: LoudnessTap,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            channels: Mutex::default(),
            master_peak: [AtomicF32::default(), AtomicF32::default()],
            master_levels: LevelTap::default(),
            master_volume: AtomicF32::new(1.0),
            master_muted: AtomicBool::new(false),
            devices: Mutex::default(),
            device_tx: Mutex::default(),
            loudness: LoudnessTap::default(),
        }
    }
}

impl Mixer {
    /// Snapshot of channels in display order.
    pub fn channels(&self) -> Vec<Arc<AudioChannel>> {
        self.channels.lock().clone()
    }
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

    /// One track's reading (0-based; out of range is an empty reading).
    pub fn track_loudness(&self, track: usize) -> LoudnessSnapshot {
        self.loudness.snapshot(track)
    }

    /// The master reading: track 1 after the master fader. See [`Mixer::loudness`].
    pub fn master_loudness(&self) -> LoudnessSnapshot {
        self.loudness.snapshot(MASTER_SLOT)
    }

    /// Clears the integrated, short-term, peak and loudness-range windows of every track and the
    /// master. Takes effect on the analysis thread within one 10 ms tick while audio is flowing
    /// (within one publish interval when it is not); reading `None` from then on means "nothing
    /// measured since the reset".
    pub fn reset_loudness(&self) {
        self.loudness.reset();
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

    /// The devices the engine is capturing from right now.
    pub fn selected_devices(&self) -> SelectedDevices {
        self.devices.lock().clone()
    }
    /// The device currently feeding `kind`; `None` means the system default (or none is open).
    pub fn selected_device(&self, kind: DeviceKind) -> Option<String> {
        let devices = self.devices.lock();
        match kind {
            DeviceKind::Input => devices.mic.clone(),
            DeviceKind::Output => devices.desktop.clone(),
        }
    }
    /// Records the live selection (device thread only).
    fn set_selected_device(&self, kind: DeviceKind, device: Option<String>) {
        let mut devices = self.devices.lock();
        match kind {
            DeviceKind::Input => devices.mic = device,
            DeviceKind::Output => devices.desktop = device,
        }
    }

    /// Switches the input (Mic/Aux) or output (Desktop Audio loopback) capture device.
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

type Buffer = Arc<Mutex<VecDeque<f32>>>;

/// Receives mixed audio for one track.
struct Subscriber {
    track: usize,
    tx: Sender<Chunk>,
}

pub struct AudioEngine {
    pub mixer: Arc<Mixer>,
    subscribers: Arc<Mutex<Vec<Subscriber>>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl AudioEngine {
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
                    if settings.desktop_enabled {
                        match open_desktop(
                            &host,
                            settings.desktop_device.as_deref(),
                            desktop.buffer.clone(),
                        ) {
                            Ok(s) => {
                                desktop.active.store(true, Ordering::Relaxed);
                                streams.desktop = Some(s)
                            }
                            Err(e) => log::warn!("desktop audio unavailable: {e}"),
                        }
                    }
                    if settings.mic_enabled {
                        match open_mic(&host, settings.mic_device.as_deref(), mic.buffer.clone()) {
                            Ok(s) => {
                                mic.active.store(true, Ordering::Relaxed);
                                streams.mic = Some(s)
                            }
                            Err(e) => log::warn!("microphone unavailable: {e}"),
                        }
                    }
                    let extras_opened: Vec<(Arc<AudioChannel>, cpal::Stream)> = extras
                        .iter()
                        .filter(|(_, e)| e.enabled && !e.device.trim().is_empty())
                        .filter_map(|(ch, e)| {
                            let opened = if e.loopback {
                                open_desktop(&host, Some(e.device.as_str()), ch.buffer.clone())
                            } else {
                                open_mic(&host, Some(e.device.as_str()), ch.buffer.clone())
                            };
                            match opened {
                                Ok(s) => {
                                    ch.active.store(true, Ordering::Relaxed);
                                    Some((ch.clone(), s))
                                }
                                Err(e2) => {
                                    log::warn!("\"{}\" unavailable: {e2}", e.name);
                                    None
                                }
                            }
                        })
                        .collect();
                    // Monitoring output: plays the mix of channels set to monitor. Opened once at
                    // startup and kept open even when nothing is being monitored (the mixer then
                    // sends no chunks at all, so the callback just writes silence): tearing a
                    // WASAPI stream down and reopening it per monitoring toggle would open the
                    // device from the mixer thread, which can block for hundreds of ms and glitch
                    // every other output.
                    let (mon_tx, mon_rx) = crossbeam_channel::bounded::<Chunk>(50);
                    match open_monitor(&host, settings.monitor_device.as_deref(), mon_rx) {
                        Ok(s) => {
                            *monitor.lock() = Some(mon_tx);
                            streams.monitor = Some(s);
                        }
                        Err(e) => log::info!("audio monitoring unavailable: {e}"),
                    }
                    while !stop.load(Ordering::Relaxed) {
                        match device_rx.recv_timeout(Duration::from_millis(50)) {
                            Ok(command) => {
                                let result = apply_device_command(
                                    &host,
                                    &command,
                                    &mixer,
                                    &desktop,
                                    &mic,
                                    &mut streams,
                                );
                                // The caller may have stopped waiting (timeout); that is fine.
                                let _ = command.reply.send(result);
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    drop((streams, extras_opened));
                })
                .expect("spawn audio device thread")
        };

        let mix_thread = {
            let (stop, mixer, subs, mon) = (
                stop.clone(),
                mixer.clone(),
                subscribers.clone(),
                monitor.clone(),
            );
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
    pub fn subscribe_track(&self, track: usize) -> Receiver<Chunk> {
        // ~2 s of slack before an output that stalls starts losing audio.
        let (tx, rx) = crossbeam_channel::bounded(200);
        self.subscribers.lock().push(Subscriber {
            track: track.min(MAX_TRACKS - 1),
            tx,
        });
        rx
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

fn mix_loop(
    stop: Arc<AtomicBool>,
    mixer: Arc<Mixer>,
    subs: Arc<Mutex<Vec<Subscriber>>>,
    monitor: Arc<Mutex<Option<Sender<Chunk>>>>,
) {
    // Register with the Windows multimedia scheduler (class "Audio", as OBS does) so the 10 ms mix
    // tick keeps its slot when a game saturates the CPU. The registration ends with the thread.
    #[cfg(windows)]
    // SAFETY: plain Win32 call; the task name is a NUL-terminated UTF-16 literal and the index is an out value.
    unsafe {
        let mut index = 0u32;
        let name: Vec<u16> = "Audio\0".encode_utf16().collect();
        let _ = windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW(
            windows::core::PCWSTR(name.as_ptr()),
            &mut index,
        );
    }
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
    let mut last_report = Instant::now();
    // This thread lives for the whole session, so the per-tick mix buffers are reused instead of
    // allocated fresh every 10 ms (that was up to 6 track buffers plus the monitor buffer, 7
    // mallocs + memsets 100 times a second). `Arc::make_mut` hands back the same `Vec` when no
    // subscriber still holds the chunk we shipped last tick, which is the normal case; if one is
    // still held it copies rather than corrupting the audio they're playing.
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
            let lost = after + period - next;
            let ticks = (lost.as_secs_f64() / period.as_secs_f64()).round() as u64;
            let padded = ticks.min(200);
            if padded > 0 {
                let mut guard = subs.lock();
                for _ in 0..padded {
                    guard.retain(|sub| match sub.tx.try_send(silence.clone()) {
                        Ok(()) => true,
                        Err(crossbeam_channel::TrySendError::Full(_)) => {
                            dropped_full += 1;
                            true
                        }
                        Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
                    });
                }
            }
            resync_ticks += padded;
            resync_over_cap += ticks - padded;
            next = after + period;
        }

        // Drop source channels whose source is gone.
        mixer
            .channels
            .lock()
            .retain(|c| c.permanent || Arc::strong_count(c) > 1);
        let channels = mixer.channels();

        // Only mix tracks someone consumes; track 1 always (master meters).
        let wanted = subs.lock().iter().fold(1u32, |m, sub| m | 1 << sub.track);
        // Nothing to monitor means the monitor output has nothing to play, so don't even fill a
        // buffer for it (the stream itself stays open: see the note where it is opened).
        let monitor_open = monitor.lock().is_some();
        let any_monitor = pass.tick(&mixer, &channels, wanted, monitor_open);

        subs.lock().retain(
            |sub| match sub.tx.try_send(pass.chunks[sub.track].clone()) {
                Ok(()) | Err(crossbeam_channel::TrySendError::Full(_)) => true,
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
            },
        );
        let mut m = monitor.lock();
        if let Some(tx) = m.as_ref() {
            // Only ship audio while something is being monitored. Sending silence every tick
            // makes the output callback resample and queue 100 chunks/s for nothing, and those
            // zero chunks also delay the first real audio by up to the queue's ~100 ms cap when
            // monitoring is switched back on.
            if any_monitor {
                if let Err(crossbeam_channel::TrySendError::Disconnected(_)) =
                    tx.try_send(pass.monitor.clone())
                {
                    *m = None;
                }
            }
        }

        // Surface audio-timeline damage in the engine log: padded silence keeps the clock, a
        // full subscriber queue loses audio. Rate-limited to one line per 10 s when it happens.
        if last_report.elapsed() >= Duration::from_secs(10)
            && (resync_ticks > 0 || resync_over_cap > 0 || dropped_full > 0)
        {
            log::warn!(
                "audio mixer: {} tick(s) padded as silence, {} tick(s) beyond the 2 s catch-up cap, {} chunk(s) dropped on a full queue",
                resync_ticks,
                resync_over_cap,
                dropped_full
            );
            resync_ticks = 0;
            resync_over_cap = 0;
            dropped_full = 0;
            last_report = Instant::now();
        }
    }
}

/// The per-tick mix buffers, allocated once per mixer thread.
///
/// Keeping the pass in a struct (instead of inline in [`mix_loop`]) means the tests can drive
/// exactly the code the engine runs, with no threads and no hardware.
struct MixPass {
    scratch: Vec<f32>,
    /// One chunk per track; tracks outside `wanted` stay empty.
    chunks: Vec<Chunk>,
    /// The monitor mix (only filled while something is monitored).
    monitor: Chunk,
    /// Samples per channel that may wait in a channel's queue before it is trimmed.
    max_queue: usize,
}

impl MixPass {
    fn new() -> Self {
        let n = CHUNK_FRAMES * CHANNELS;
        Self {
            scratch: vec![0f32; n],
            chunks: (0..MAX_TRACKS).map(|_| Arc::new(Vec::new())).collect(),
            monitor: Arc::new(Vec::new()),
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
        for (t, chunk) in self.chunks.iter_mut().enumerate() {
            let mix = Arc::make_mut(chunk);
            if wanted & (1 << t) != 0 {
                // `resize` then `fill` is one vectorised memset per tick; `clear`/`resize` alone
                // zeroes element by element and measured 7x slower.
                mix.resize(n, 0.0);
                mix.fill(0.0);
            } else {
                mix.clear();
            }
        }
        let mut any_monitor = false;
        for ch in channels {
            drain(&ch.buffer, &mut self.scratch, self.max_queue);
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
            let silenced = muted || (any_solo && !ch.solo());
            let gain = if silenced {
                0.0
            } else {
                ch.volume() * ch.duck()
            };
            let mut pk = 0f32;
            for s in self.scratch.iter_mut() {
                *s *= gain;
                pk = pk.max(s.abs());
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
            if mode != MonitorMode::Off && monitor_open {
                let out = Arc::make_mut(&mut self.monitor);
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
        let mut peaks = [0f32; 2];
        for (t, chunk) in self.chunks.iter_mut().enumerate() {
            if wanted & (1 << t) == 0 {
                continue;
            }
            let mix = Arc::make_mut(chunk);
            if master == 1.0 {
                for s in mix.iter_mut() {
                    *s = s.clamp(-1.0, 1.0);
                }
            } else {
                for s in mix.iter_mut() {
                    *s = (*s * master).clamp(-1.0, 1.0);
                }
            }
            if t == 0 {
                for (i, s) in mix.iter().enumerate() {
                    peaks[i % 2] = peaks[i % 2].max(s.abs());
                }
            }
        }
        if any_monitor {
            let out = Arc::make_mut(&mut self.monitor);
            if master == 1.0 {
                for s in out.iter_mut() {
                    *s = s.clamp(-1.0, 1.0);
                }
            } else {
                for s in out.iter_mut() {
                    *s = (*s * master).clamp(-1.0, 1.0);
                }
            }
        }
        mixer.master_levels.feed(&self.chunks[0][..]);
        decay(&mixer.master_peak[0], peaks[0]);
        decay(&mixer.master_peak[1], peaks[1]);
        // Loudness taps last, on the finished chunks: they copy (never modify) the samples the
        // outputs are about to get, so metering cannot change what is heard. One unsolicited
        // atomic load when the meter is off.
        if mixer.loudness_enabled() {
            for (t, chunk) in self.chunks.iter().enumerate() {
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

/// Per-side gains for a stereo balance, interleaved left/right, `0.0` = centre.
///
/// The law is **linear, attenuate-the-opposite**: moving toward one side leaves that side at
/// unity and scales the other down (`left = 1 - b` while `b > 0`, `right = 1 + b` while `b < 0`).
/// Balance therefore never makes a channel louder than its fader, so it cannot clip a mix on its
/// own, and it cannot fight the fader's 0…2 range. At `b == 0.0` both gains are exactly `1.0`,
/// which the tick skips (bit-identical bypass) — OBS's own balance sliders are also
/// attenuate-only; only the curve (linear vs sine/square) differs, and that choice is recorded in
/// `docs/DESIGN-AUDIO-PARITY.md` §8.1.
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

fn drain(buf: &Buffer, out: &mut [f32], max_queue: usize) {
    let mut q = buf.lock();
    if q.len() > max_queue {
        let excess = q.len() - max_queue;
        q.drain(..excess - excess % CHANNELS);
    }
    let take = q.len().min(out.len());
    for (o, s) in out.iter_mut().zip(q.drain(..take)) {
        *o = s;
    }
    out[take..].fill(0.0);
}

// ---------------------------------------------------------------------------
// Devices

pub fn device_label(d: &cpal::Device) -> String {
    d.description()
        .map(|desc| desc.name().to_string())
        .unwrap_or_else(|_| d.to_string())
}

/// Names of output devices (the ones desktop audio can be captured from).
pub fn list_output_devices() -> Vec<String> {
    cpal::default_host()
        .output_devices()
        .map(|it| it.map(|d| device_label(&d)).collect())
        .unwrap_or_default()
}

pub fn list_input_devices() -> Vec<String> {
    cpal::default_host()
        .input_devices()
        .map(|it| it.map(|d| device_label(&d)).collect())
        .unwrap_or_default()
}

fn open_desktop(
    host: &cpal::Host,
    name: Option<&str>,
    buf: Buffer,
) -> anyhow::Result<cpal::Stream> {
    let device = match name {
        Some(n) => host.output_devices()?.find(|d| device_label(d) == n),
        None => host.default_output_device(),
    }
    .ok_or_else(|| anyhow::anyhow!("output device not found"))?;
    // On WASAPI, an input stream on an output device is a loopback capture.
    let config = device.default_output_config()?;
    log::info!("desktop audio: {} ({config:?})", device_label(&device));
    build_stream(&device, config, buf)
}

fn open_mic(host: &cpal::Host, name: Option<&str>, buf: Buffer) -> anyhow::Result<cpal::Stream> {
    let device = match name {
        Some(n) => host.input_devices()?.find(|d| device_label(d) == n),
        None => host.default_input_device(),
    }
    .ok_or_else(|| anyhow::anyhow!("input device not found"))?;
    let config = device.default_input_config()?;
    log::info!("microphone: {} ({config:?})", device_label(&device));
    build_stream(&device, config, buf)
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
fn apply_device_command(
    host: &cpal::Host,
    command: &DeviceCommand,
    mixer: &Mixer,
    desktop: &AudioChannel,
    mic: &AudioChannel,
    streams: &mut DeviceStreams,
) -> Result<(), String> {
    let (channel, slot) = match command.kind {
        DeviceKind::Output => (desktop, &mut streams.desktop),
        DeviceKind::Input => (mic, &mut streams.mic),
    };
    let name = command.device.as_deref();
    let opened = match command.kind {
        DeviceKind::Output => open_desktop(host, name, channel.buffer.clone()),
        DeviceKind::Input => open_mic(host, name, channel.buffer.clone()),
    };
    match opened {
        Ok(stream) => {
            // The new stream is playing before the old one is dropped, so the channel never
            // goes silent on a successful switch. The two can feed the queue for the instant
            // between the two statements (a handful of samples at most).
            *slot = Some(stream);
            channel.active.store(true, Ordering::Relaxed);
            mixer.set_selected_device(command.kind, command.device.clone());
            Ok(())
        }
        Err(e) => {
            let label = name.unwrap_or("the system default device");
            let still = match mixer.selected_device(command.kind) {
                Some(previous) => format!("still using \"{previous}\""),
                None => "no device was open, so this channel is silent".to_string(),
            };
            Err(format!("could not open {label}: {e:#} ({still})"))
        }
    }
}

fn open_monitor(
    host: &cpal::Host,
    name: Option<&str>,
    rx: Receiver<Chunk>,
) -> anyhow::Result<cpal::Stream> {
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
    let channels = config.channels() as usize;
    let mut resampler = LinearResampler::new(SAMPLE_RATE, config.sample_rate());
    // Sized up front so the realtime callback doesn't allocate (~100 ms cap plus one block of headroom).
    let mut queue: VecDeque<f32> =
        VecDeque::with_capacity((SAMPLE_RATE as usize / 10) * CHANNELS * 2);
    let mut tmp: Vec<f32> = Vec::with_capacity(16 * 1024);
    let stream = device.build_output_stream(
        config.config(),
        move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
            while let Ok(chunk) = rx.try_recv() {
                tmp.clear();
                resampler.process(&chunk, &mut tmp);
                queue.extend(tmp.iter().copied());
            }
            // Keep latency bounded (~100 ms).
            let cap = (SAMPLE_RATE as usize / 10) * CHANNELS;
            while queue.len() > cap {
                queue.pop_front();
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
        |e| log::warn!("monitor stream error: {e}"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

fn build_stream(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    buf: Buffer,
) -> anyhow::Result<cpal::Stream> {
    let stream = match config.sample_format() {
        SampleFormat::F32 => typed::<f32>(device, &config, buf)?,
        SampleFormat::I16 => typed::<i16>(device, &config, buf)?,
        SampleFormat::I32 => typed::<i32>(device, &config, buf)?,
        SampleFormat::U16 => typed::<u16>(device, &config, buf)?,
        SampleFormat::U8 => typed::<u8>(device, &config, buf)?,
        other => anyhow::bail!("unsupported sample format {other}"),
    };
    stream.play()?;
    Ok(stream)
}

fn typed<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    buf: Buffer,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = config.channels() as usize;
    let mut resampler = LinearResampler::new(config.sample_rate(), SAMPLE_RATE);
    let mut stereo: Vec<f32> = Vec::with_capacity(16 * 1024);
    let mut resampled: Vec<f32> = Vec::with_capacity(16 * 1024);
    let stream = device.build_input_stream(
        config.config(),
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            stereo.clear();
            for frame in data.chunks_exact(channels.max(1)) {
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
            push_capped(&buf, &resampled);
        },
        |e| log::warn!("audio stream error: {e}"),
        None,
    )?;
    Ok(stream)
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

    /// Balance is a post-fader pan: it only attenuates the side it moves away from, never boosts,
    /// and 0.0 is a true bypass (the output is bit-identical to the pre-change mix).
    #[test]
    fn balance_attenuates_only_the_opposite_side_and_centred_is_a_bypass() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        let channels = [a.clone()];
        let mut pass = MixPass::new();
        assert_eq!(a.balance(), 0.0, "a channel starts centred");

        // The pre-change output: no balance was ever set on this channel.
        feed_stereo(&a, 1.0, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        let baseline = pass.chunks[0].clone();
        assert_eq!(sides(&baseline), (1.0, 0.5));

        // 0.0 bypasses: same samples, bit for bit.
        a.set_balance(0.0);
        feed_stereo(&a, 1.0, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(
            pass.chunks[0], baseline,
            "centred balance must not touch a sample"
        );

        // Hard right: the left side is gone and the right side keeps unity (no boost).
        a.set_balance(1.0);
        feed_stereo(&a, 1.0, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(sides(&pass.chunks[0]), (0.0, 0.5));

        // Hard left: mirrored.
        a.set_balance(-1.0);
        feed_stereo(&a, 1.0, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(sides(&pass.chunks[0]), (1.0, 0.0));

        // Mid positions are linear: half right halves the left side only, and vice versa.
        a.set_balance(0.5);
        feed_stereo(&a, 1.0, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(sides(&pass.chunks[0]), (0.5, 0.5));
        a.set_balance(-0.5);
        feed_stereo(&a, 1.0, 0.5);
        pass.tick(&mixer, &channels, 0b1, false);
        assert_eq!(sides(&pass.chunks[0]), (1.0, 0.25));

        // Back to centre: bit-identical to the pre-change output again.
        a.set_balance(0.0);
        feed_stereo(&a, 1.0, 0.5);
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
    #[test]
    fn balance_sits_before_the_meters_and_the_monitor_send() {
        let mixer = Mixer::default();
        let a = channel(&mixer, "a");
        a.set_monitor(MonitorMode::MonitorAndOutput);
        let channels = [a.clone()];
        let mut pass = MixPass::new();

        a.set_balance(-1.0); // hard left
        feed_stereo(&a, 1.0, 1.0);
        a.levels.take(); // discard anything before this tick
        assert!(pass.tick(&mixer, &channels, 0b1, true));
        let levels = a.levels.take().expect("levels for this tick");
        assert_eq!(
            levels.peak,
            [1.0, 0.0],
            "the meter must show the post-balance signal"
        );
        assert_eq!(levels.rms, [1.0, 0.0]);
        assert_eq!(sides(&pass.chunks[0]), (1.0, 0.0));
        assert_eq!(sides(&pass.monitor), (1.0, 0.0));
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
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.25);
        // Solo did not touch mute: b is silent but still unmuted.
        assert!(!b.muted() && a.solo() && !b.solo());

        b.set_solo(true);
        feed(&a, 0.25);
        feed(&b, 0.5);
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
        pass.tick(&mixer, &channels, 0b1, false);
        all(&pass.chunks[0], 0.75);

        // a alone.
        a.set_solo(true);
        feed(&a, 0.25);
        feed(&b, 0.5);
        feed(&c, 0.1);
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
