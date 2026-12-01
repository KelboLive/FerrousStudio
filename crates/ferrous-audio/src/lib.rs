//! Audio: WASAPI desktop loopback + microphone capture, resampling to 48 kHz
//! stereo, mixing with per-channel gain/mute, peak metering, and fan-out of
//! 10 ms chunks to every active output.

pub mod filters;
pub mod goxlr;
mod resample;
pub mod soundboard;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use crossbeam_channel::{Receiver, Sender};
use ferrous_core::filters::AudioFilters;
use ferrous_core::AudioSettings;
use parking_lot::Mutex;

pub use resample::LinearResampler;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// 10 ms of audio per chunk.
pub const CHUNK_FRAMES: usize = 480;
/// Interleaved stereo f32 samples.
pub type Chunk = Arc<Vec<f32>>;

/// Hard ceiling of buffered input per channel: 60 ms. The drift control keeps the queue near
/// 25 ms, so this only trims real bursts (a source pushing a large block at once).
const MAX_QUEUE_SAMPLES: usize = CHUNK_FRAMES * CHANNELS * 6;

/// Buffered audio the mixer aims to keep per input channel: about 2.5 chunks.
const TARGET_QUEUE_MS: f64 = 25.0;
/// The drift control only acts outside this band around the target (half a chunk), so ordinary
/// chunk-size jitter never makes it add or drop a sample.
const QUEUE_HYSTERESIS_MS: f64 = 5.0;
/// Fastest correction the drift control applies, as a fraction of the sample rate (100 ppm).
const MAX_DRIFT_CORRECTION: f64 = 100e-6;

/// Keeps an input channel's queue at the target depth even though the capture device and the
/// mixer run on independent clocks.
///
/// The mixer consumes one 10 ms chunk per tick, so a device running even 50 ppm fast would
/// otherwise fill the 60 ms cap and jump, while one running slow would starve and repeat
/// silence. Outside a deadband this accumulates a rate-limited correction budget and spends it
/// by consuming one extra frame (queue too long) or reusing the last frame once (queue too
/// short). At the 100 ppm cap that is at most one 20 µs frame every ~200 ms, and the budget is
/// reset as soon as the queue is back inside the band, so it cannot wind up and correct later
/// in the wrong direction.
#[derive(Default)]
struct DriftControl {
    /// Frames of correction owed; positive means consume one more frame.
    budget: f64,
}

impl DriftControl {
    /// This tick's correction: +1 drop a frame, -1 repeat a frame, 0 leave it alone.
    /// `queued_frames` is what remains after the nominal drain of one chunk.
    fn step(&mut self, queued_frames: usize) -> i8 {
        let target = TARGET_QUEUE_MS * SAMPLE_RATE as f64 / 1000.0;
        let band = QUEUE_HYSTERESIS_MS * SAMPLE_RATE as f64 / 1000.0;
        let error = queued_frames as f64 - target;
        if error.abs() <= band {
            // Back inside the band: discard any half-earned correction instead of spending it
            // after the queue has already recovered.
            self.budget = 0.0;
            return 0;
        }
        // Proportional, capped: at two bands outside the target this already runs at the full
        // 100 ppm, so a real clock difference is absorbed without a big latency excursion.
        let strength = ((error.abs() - band) / band).min(1.0);
        self.budget += strength * MAX_DRIFT_CORRECTION * CHUNK_FRAMES as f64 * error.signum();
        if self.budget >= 1.0 {
            self.budget -= 1.0;
            return 1;
        }
        if self.budget <= -1.0 {
            self.budget += 1.0;
            return -1;
        }
        0
    }
}

/// One MMCSS ("Audio") registration. WASAPI callbacks run on cpal's own stream threads, so each
/// callback thread registers itself the first time it runs; this guard reverts that registration
/// when the thread exits.
#[cfg(windows)]
struct MmcssRegistration(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl MmcssRegistration {
    fn new() -> Option<Self> {
        // SAFETY: plain Win32 call; the task name is a NUL-terminated UTF-16 literal and the index
        // is an out value.
        unsafe {
            let mut index = 0u32;
            let name: Vec<u16> = "Audio\0".encode_utf16().collect();
            windows::Win32::System::Threading::AvSetMmThreadCharacteristicsW(
                windows::core::PCWSTR(name.as_ptr()),
                &mut index,
            )
            .ok()
            .map(Self)
        }
    }
}

#[cfg(windows)]
impl Drop for MmcssRegistration {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from `AvSetMmThreadCharacteristicsW` and is only reverted here.
        unsafe {
            let _ = windows::Win32::System::Threading::AvRevertMmThreadCharacteristics(self.0);
        }
    }
}

// Outer `Option` records that an attempt was made, so a failing registration is not retried on
// every audio callback.
#[cfg(windows)]
thread_local! {
    static MMCSS: std::cell::RefCell<Option<Option<MmcssRegistration>>> =
        const { std::cell::RefCell::new(None) };
}

/// Registers the calling thread with the Windows multimedia scheduler (class "Audio", as OBS
/// does) so a 10 ms audio callback keeps its slot while a game or encoder saturates the CPU.
/// Idempotent, and a no-op away from Windows.
fn boost_audio_thread() {
    #[cfg(windows)]
    MMCSS.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Some(MmcssRegistration::new());
        }
    });
}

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
    muted: AtomicBool,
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
    /// Keeps this input's queue at the target depth (device vs. mixer clock).
    drift: Mutex<DriftControl>,
    /// Why this channel's capture stream last died (unplugged, device change), for the app.
    stream_error: Mutex<Option<String>>,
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
            muted: AtomicBool::new(false),
            peak: AtomicF32::default(),
            levels: LevelTap::default(),
            active: AtomicBool::new(false),
            tracks: AtomicU32::new(1),
            monitor: AtomicU32::new(MonitorMode::Off as u32),
            filters: Mutex::new(filters::FilterChain::default()),
            delay_ms: AtomicU32::new(0),
            delay: Mutex::new(DelayLine::default()),
            // Sized for the mixer's trim point so the real-time capture callback can enqueue its
            // blocks without allocating.
            buffer: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_QUEUE_SAMPLES))),
            drift: Mutex::new(DriftControl::default()),
            stream_error: Mutex::new(None),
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
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }
    pub fn set_muted(&self, m: bool) {
        self.muted.store(m, Ordering::Relaxed)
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
    /// Why this channel's capture stream last died, if it did. The channel is inactive meanwhile
    /// and the app can rebuild the device; call [`Self::clear_stream_error`] afterwards.
    pub fn stream_error(&self) -> Option<String> {
        self.stream_error.lock().clone()
    }
    /// The app rebuilt this channel's stream: forget the previous failure.
    pub fn clear_stream_error(&self) {
        *self.stream_error.lock() = None;
    }
    /// A capture stream died (device unplugged, disabled or reconfigured). A dead stream must
    /// not keep looking active, or the mixer shows a live-but-silent channel forever.
    fn report_stream_error(&self, why: &str) {
        self.active.store(false, Ordering::Relaxed);
        log::error!("audio input \"{}\" stopped: {why}", self.name.lock());
        *self.stream_error.lock() = Some(why.to_string());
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
    /// Replaces this channel's filter chain.
    ///
    /// A VST3 state can load a DLL and restore its whole saved state, so the new chain is built
    /// outside the lock the mixer takes every 10 ms: the running chain is taken out, prepared, and
    /// only the swap happens under the lock. The old chain is dropped after releasing it as well,
    /// since dropping it unloads the plugin.
    pub fn set_filters(&self, cfg: &AudioFilters) {
        let mut old = {
            let mut chain = self.filters.lock();
            if chain.config() == cfg {
                return;
            }
            // Until the prepared chain is installed, this runs no filters (see
            // `FilterChain::prepare`), which is the same as `FilterChain::set` without the lock.
            std::mem::take(&mut *chain)
        };
        let prepared = old.prepare(cfg);
        let replaced = {
            let mut chain = self.filters.lock();
            chain.install(prepared)
        };
        drop(old);
        drop(replaced);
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

/// The set of mixer channels. Source channels disappear automatically once
/// the source that feeds them is dropped.
#[derive(Default)]
pub struct Mixer {
    channels: Mutex<Vec<Arc<AudioChannel>>>,
    /// Per-track master peaks (L/R), for meters.
    pub master_peak: [AtomicF32; 2],
    /// Track 1 levels for a master meter.
    pub master_levels: LevelTap,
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
}

type Buffer = Arc<Mutex<VecDeque<f32>>>;

/// Receives mixed audio for one track.
struct Subscriber {
    track: usize,
    tx: Sender<Chunk>,
}

/// Chunks buffered per subscribed output (~80 ms). Small enough that a stalled output is a few
/// tens of milliseconds late instead of seconds, large enough to ride out normal FFmpeg jitter.
const SUBSCRIBER_QUEUE_CHUNKS: usize = 8;

pub struct AudioEngine {
    pub mixer: Arc<Mixer>,
    subscribers: Arc<Mutex<Vec<Subscriber>>>,
    stop: Arc<AtomicBool>,
    /// Chunks an output's full queue made the mixer throw away (counted, never silent).
    dropped: Arc<AtomicU64>,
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
                ch.set_filters(&e.filters);
                (ch, e.clone())
            })
            .collect();
        let subscribers: Arc<Mutex<Vec<Subscriber>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU64::new(0));

        let monitor: Arc<Mutex<Option<Sender<Chunk>>>> = Arc::default();
        // cpal streams live on their own thread for their whole life.
        let device_thread = {
            let stop = stop.clone();
            let monitor = monitor.clone();
            let settings = settings.clone();
            thread::Builder::new()
                .name("audio-devices".into())
                .spawn(move || {
                    let host = cpal::default_host();
                    let mut streams = Vec::new();
                    if settings.desktop_enabled {
                        match open_desktop(
                            &host,
                            settings.desktop_device.as_deref(),
                            desktop.buffer.clone(),
                            desktop.clone(),
                        ) {
                            Ok(s) => {
                                desktop.active.store(true, Ordering::Relaxed);
                                streams.push(s)
                            }
                            Err(e) => {
                                log::warn!("desktop audio unavailable: {e}");
                                *desktop.stream_error.lock() = Some(e.to_string());
                            }
                        }
                    }
                    if settings.mic_enabled {
                        match open_mic(
                            &host,
                            settings.mic_device.as_deref(),
                            mic.buffer.clone(),
                            mic.clone(),
                        ) {
                            Ok(s) => {
                                mic.active.store(true, Ordering::Relaxed);
                                streams.push(s)
                            }
                            Err(e) => {
                                log::warn!("microphone unavailable: {e}");
                                *mic.stream_error.lock() = Some(e.to_string());
                            }
                        }
                    }
                    for (ch, e) in &extras {
                        if !e.enabled || e.device.trim().is_empty() {
                            continue;
                        }
                        let opened = if e.loopback {
                            open_desktop(
                                &host,
                                Some(e.device.as_str()),
                                ch.buffer.clone(),
                                ch.clone(),
                            )
                        } else {
                            open_mic(
                                &host,
                                Some(e.device.as_str()),
                                ch.buffer.clone(),
                                ch.clone(),
                            )
                        };
                        match opened {
                            Ok(s) => {
                                ch.active.store(true, Ordering::Relaxed);
                                streams.push(s)
                            }
                            Err(e2) => {
                                log::warn!("\"{}\" unavailable: {e2}", e.name);
                                *ch.stream_error.lock() = Some(e2.to_string());
                            }
                        }
                    }
                    // Monitoring output: plays the mix of channels set to monitor. Opened once at
                    // startup and kept open even when nothing is being monitored (the mixer then
                    // sends no chunks at all, so the callback just writes silence): tearing a
                    // WASAPI stream down and reopening it per monitoring toggle would open the
                    // device from the mixer thread, which can block for hundreds of ms and glitch
                    // every other output.
                    let (mon_tx, mon_rx) = crossbeam_channel::bounded::<Chunk>(50);
                    match open_monitor(
                        &host,
                        settings.monitor_device.as_deref(),
                        mon_rx,
                        monitor.clone(),
                    ) {
                        Ok(s) => {
                            *monitor.lock() = Some(mon_tx);
                            streams.push(s);
                        }
                        Err(e) => log::info!("audio monitoring unavailable: {e}"),
                    }
                    while !stop.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(50));
                    }
                    drop(streams);
                })
                .expect("spawn audio device thread")
        };

        let mix_thread = {
            let (stop, mixer, subs, mon, dropped) = (
                stop.clone(),
                mixer.clone(),
                subscribers.clone(),
                monitor.clone(),
                dropped.clone(),
            );
            thread::Builder::new()
                .name("audio-mixer".into())
                .spawn(move || mix_loop(stop, mixer, subs, mon, dropped))
                .expect("spawn audio mixer thread")
        };

        Self {
            mixer,
            subscribers,
            stop,
            dropped,
            threads: vec![device_thread, mix_thread],
        }
    }

    /// Mixed 10 ms chunks for one track (0-based). Drop the receiver to unsubscribe.
    pub fn subscribe_track(&self, track: usize) -> Receiver<Chunk> {
        // A few chunks: enough to ride out normal scheduler/FFmpeg jitter, short enough that a
        // stalled output is only tens of milliseconds behind rather than seconds.
        let (tx, rx) = crossbeam_channel::bounded(SUBSCRIBER_QUEUE_CHUNKS);
        self.subscribers.lock().push(Subscriber {
            track: track.min(MAX_TRACKS - 1),
            tx,
        });
        rx
    }

    /// Chunks dropped because an output's queue was full. Stays 0 unless an output stalls; a
    /// stalled output also reports its own error, so this is a health signal, not the only one.
    pub fn dropped_chunks(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Channels whose capture stream died, with the reason, so the app can rebuild them.
    pub fn failed_streams(&self) -> Vec<(String, String)> {
        self.mixer
            .channels()
            .into_iter()
            .filter_map(|c| c.stream_error().map(|e| (c.id.clone(), e)))
            .collect()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn mix_loop(
    stop: Arc<AtomicBool>,
    mixer: Arc<Mixer>,
    subs: Arc<Mutex<Vec<Subscriber>>>,
    monitor: Arc<Mutex<Option<Sender<Chunk>>>>,
    dropped: Arc<AtomicU64>,
) {
    // Register with the Windows multimedia scheduler (class "Audio", as OBS does) so the 10 ms mix
    // tick keeps its slot when a game saturates the CPU. The registration ends with the thread.
    boost_audio_thread();
    let period = Duration::from_millis(10);
    let mut next = Instant::now() + period;
    let n = CHUNK_FRAMES * CHANNELS;
    let max_queue = MAX_QUEUE_SAMPLES;
    let mut scratch = vec![0f32; n];
    // This thread lives for the whole session, so the per-tick mix buffers are reused instead of
    // allocated fresh every 10 ms (that was up to 6 track buffers plus the monitor buffer, 7
    // mallocs + memsets 100 times a second). `Arc::make_mut` hands back the same `Vec` when no
    // subscriber still holds the chunk we shipped last tick, which is the normal case; if one is
    // still held it copies rather than corrupting the audio they're playing.
    let mut chunks: Vec<Chunk> = (0..MAX_TRACKS).map(|_| Arc::new(Vec::new())).collect();
    let mut mon: Chunk = Arc::new(Vec::new());
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        }
        next += period;
        // If we fell far behind (system sleep), resync instead of bursting.
        if Instant::now() > next + period * 10 {
            next = Instant::now() + period;
        }

        // Drop source channels whose source is gone.
        mixer
            .channels
            .lock()
            .retain(|c| c.permanent || Arc::strong_count(c) > 1);
        let channels = mixer.channels();

        // Only mix tracks someone consumes; track 1 always (master meters).
        let wanted = subs.lock().iter().fold(1u32, |m, sub| m | 1 << sub.track);
        for (t, chunk) in chunks.iter_mut().enumerate() {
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
        // Nothing to monitor means the monitor output has nothing to play, so don't even fill a
        // buffer for it (the stream itself stays open: see the note where it is opened).
        let monitor_open = monitor.lock().is_some();
        let mut any_monitor = false;
        for ch in &channels {
            drain(&ch.buffer, &mut scratch, max_queue, &mut ch.drift.lock());
            let delay = ch.delay_ms() as usize * SAMPLE_RATE as usize / 1000 * CHANNELS;
            // Delay always runs: it holds audio back by time, so it has to keep consuming
            // samples even while the channel is muted or unmuting would replay stale audio.
            ch.delay.lock().process(&mut scratch, delay);
            let muted = ch.muted();
            // Keep the filter chain running while muted: stateful filters (limiters, look-ahead,
            // RNNoise) would otherwise freeze and resume with stale state, which can be audible.
            ch.filters.lock().process(&mut scratch);
            let gain = if muted { 0.0 } else { ch.volume() * ch.duck() };
            let mut pk = 0f32;
            for s in scratch.iter_mut() {
                *s *= gain;
                pk = pk.max(s.abs());
            }
            decay(&ch.peak, pk);
            ch.levels.feed(&scratch);
            let mode = ch.monitor();
            if mode != MonitorMode::Off && monitor_open {
                let out = Arc::make_mut(&mut mon);
                if !any_monitor {
                    // First monitored channel this tick: start from silence.
                    out.resize(n, 0.0);
                    out.fill(0.0);
                    any_monitor = true;
                }
                for (m, s) in out.iter_mut().zip(&scratch) {
                    *m += *s;
                }
            }
            if mode == MonitorMode::MonitorOnly {
                continue;
            }
            let mask = ch.tracks() & wanted;
            for (t, chunk) in chunks.iter_mut().enumerate() {
                if mask & (1 << t) != 0 {
                    let mix = Arc::make_mut(chunk);
                    for (m, s) in mix.iter_mut().zip(&scratch) {
                        *m += *s;
                    }
                }
            }
        }
        let mut peaks = [0f32; 2];
        for (t, chunk) in chunks.iter_mut().enumerate() {
            if wanted & (1 << t) == 0 {
                continue;
            }
            let mix = Arc::make_mut(chunk);
            for (i, s) in mix.iter_mut().enumerate() {
                *s = s.clamp(-1.0, 1.0);
                if t == 0 {
                    peaks[i % 2] = peaks[i % 2].max(s.abs());
                }
            }
        }
        mixer.master_levels.feed(&chunks[0][..]);
        decay(&mixer.master_peak[0], peaks[0]);
        decay(&mixer.master_peak[1], peaks[1]);

        subs.lock()
            .retain(|sub| send_chunk(sub, chunks[sub.track].clone(), &dropped));
        let mut m = monitor.lock();
        if let Some(tx) = m.as_ref() {
            // Only ship audio while something is being monitored. Sending silence every tick
            // makes the output callback resample and queue 100 chunks/s for nothing, and those
            // zero chunks also delay the first real audio by up to the queue's ~100 ms cap when
            // monitoring is switched back on.
            if any_monitor {
                let out = Arc::make_mut(&mut mon);
                for s in out.iter_mut() {
                    *s = s.clamp(-1.0, 1.0);
                }
                if let Err(crossbeam_channel::TrySendError::Disconnected(_)) =
                    tx.try_send(mon.clone())
                {
                    *m = None;
                }
            }
        }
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

/// Consumes one chunk for the mixer, letting [`DriftControl`] take or repeat a single frame
/// when this input's queue has wandered away from the target depth.
fn drain(buf: &Buffer, out: &mut [f32], max_queue: usize, drift: &mut DriftControl) {
    let frames = out.len() / CHANNELS;
    let mut q = buf.lock();
    if q.len() > max_queue {
        let excess = q.len() - max_queue;
        q.drain(..excess - excess % CHANNELS);
    }
    let queued = q.len() / CHANNELS;
    // The controller sees the depth this tick would leave behind, so it corrects the buffer
    // level instead of the one-tick delay.
    let correction = drift.step(queued.saturating_sub(frames));
    let take_frames = match correction {
        // Too deep: take one extra frame and throw it away. The output stays continuous; only
        // one 20 µs frame of source is skipped.
        1 => (frames + 1).min(queued),
        // Too shallow: take one frame less and hold the last frame for one more. Only when a
        // full chunk was available, so an underrun is still silence-filled as before.
        -1 if queued >= frames => frames - 1,
        _ => frames.min(queued),
    };
    let take = take_frames * CHANNELS;
    for (o, s) in out.iter_mut().zip(q.drain(..take)) {
        *o = s;
    }
    let filled = take_frames * CHANNELS;
    out[filled..].fill(0.0);
    if correction < 0 && take_frames + 1 == frames {
        // Repeat the last frame we drained (a ~20 µs hold at most once every ~200 ms).
        out[filled] = out[filled - CHANNELS];
        out[filled + 1] = out[filled - CHANNELS + 1];
    }
}

/// Sends one mixed chunk to a subscribed output. A full queue is counted rather than silently
/// ignored; a disconnected receiver unsubscribes.
fn send_chunk(sub: &Subscriber, chunk: Chunk, dropped: &AtomicU64) -> bool {
    match sub.tx.try_send(chunk) {
        Ok(()) => true,
        Err(crossbeam_channel::TrySendError::Full(_)) => {
            let n = dropped.fetch_add(1, Ordering::Relaxed) + 1;
            if n == 1 || n.is_multiple_of(500) {
                log::warn!("an output is not keeping up: {n} audio chunks dropped");
            }
            true
        }
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
    }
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
    channel: Arc<AudioChannel>,
) -> anyhow::Result<cpal::Stream> {
    let device = match name {
        Some(n) => host.output_devices()?.find(|d| device_label(d) == n),
        None => host.default_output_device(),
    }
    .ok_or_else(|| anyhow::anyhow!("output device not found"))?;
    // On WASAPI, an input stream on an output device is a loopback capture.
    let config = device.default_output_config()?;
    log::info!("desktop audio: {} ({config:?})", device_label(&device));
    build_stream(&device, config, buf, channel)
}

fn open_mic(
    host: &cpal::Host,
    name: Option<&str>,
    buf: Buffer,
    channel: Arc<AudioChannel>,
) -> anyhow::Result<cpal::Stream> {
    let device = match name {
        Some(n) => host.input_devices()?.find(|d| device_label(d) == n),
        None => host.default_input_device(),
    }
    .ok_or_else(|| anyhow::anyhow!("input device not found"))?;
    let config = device.default_input_config()?;
    log::info!("microphone: {} ({config:?})", device_label(&device));
    build_stream(&device, config, buf, channel)
}

fn open_monitor(
    host: &cpal::Host,
    name: Option<&str>,
    rx: Receiver<Chunk>,
    monitor: Arc<Mutex<Option<Sender<Chunk>>>>,
) -> anyhow::Result<cpal::Stream> {
    let device = match name {
        Some(n) => host.output_devices()?.find(|d| device_label(d) == n),
        None => host.default_output_device(),
    }
    .ok_or_else(|| anyhow::anyhow!("output device not found"))?;
    let config = device.default_output_config()?;
    let stream = monitor_stream(&device, &config, rx, monitor)?;
    stream.play()?;
    Ok(stream)
}

/// Builds the monitoring output in whatever format the endpoint prefers (an HDMI receiver is
/// typically 16- or 24-bit), converting from the mixer's f32 with cpal's sample conversion.
fn monitor_stream(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    rx: Receiver<Chunk>,
    monitor: Arc<Mutex<Option<Sender<Chunk>>>>,
) -> anyhow::Result<cpal::Stream> {
    match config.sample_format() {
        SampleFormat::F32 => monitor_typed::<f32>(device, config, rx, monitor),
        SampleFormat::F64 => monitor_typed::<f64>(device, config, rx, monitor),
        SampleFormat::I8 => monitor_typed::<i8>(device, config, rx, monitor),
        SampleFormat::I16 => monitor_typed::<i16>(device, config, rx, monitor),
        SampleFormat::I24 => monitor_typed::<cpal::I24>(device, config, rx, monitor),
        SampleFormat::I32 => monitor_typed::<i32>(device, config, rx, monitor),
        SampleFormat::I64 => monitor_typed::<i64>(device, config, rx, monitor),
        SampleFormat::U8 => monitor_typed::<u8>(device, config, rx, monitor),
        SampleFormat::U16 => monitor_typed::<u16>(device, config, rx, monitor),
        SampleFormat::U24 => monitor_typed::<cpal::U24>(device, config, rx, monitor),
        SampleFormat::U32 => monitor_typed::<u32>(device, config, rx, monitor),
        SampleFormat::U64 => monitor_typed::<u64>(device, config, rx, monitor),
        other => anyhow::bail!("monitor device format {other} not supported"),
    }
}

fn monitor_typed<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    rx: Receiver<Chunk>,
    monitor: Arc<Mutex<Option<Sender<Chunk>>>>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels() as usize;
    let mut resampler = LinearResampler::new(SAMPLE_RATE, config.sample_rate());
    // Sized up front so the realtime callback doesn't allocate (~100 ms cap plus one block of headroom).
    let mut queue: VecDeque<f32> =
        VecDeque::with_capacity((SAMPLE_RATE as usize / 10) * CHANNELS * 2);
    let mut tmp: Vec<f32> = Vec::with_capacity(16 * 1024);
    let stream = device.build_output_stream(
        config.config(),
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            boost_audio_thread();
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
                out.fill(T::from_sample(0.0));
                return;
            }
            fill_monitor_out(out, &mut queue, channels);
        },
        move |e| {
            // A lost monitor device would otherwise keep the mixer sending chunks into a stream
            // that is no longer playing: forget the sender so nothing queues up.
            log::warn!("monitor stream error: {e}");
            *monitor.lock() = None;
        },
        None,
    )?;
    Ok(stream)
}

/// Writes one output block from the interleaved-stereo queue, converting to the device's sample
/// type. Every output frame consumes exactly one stereo frame from the queue. Stereo (and
/// multichannel, kept as L/R alternating) output is unchanged; a mono endpoint gets one
/// downmixed sample per frame instead of dropping a side.
fn fill_monitor_out<T>(out: &mut [T], queue: &mut VecDeque<f32>, channels: usize)
where
    T: Sample + FromSample<f32>,
{
    let channels = channels.max(1);
    for frame in out.chunks_exact_mut(channels) {
        let l = queue.pop_front().unwrap_or(0.0);
        let r = queue.pop_front().unwrap_or(0.0);
        if channels == 1 {
            frame[0] = T::from_sample((l + r) * 0.5);
        } else {
            for (i, s) in frame.iter_mut().enumerate() {
                *s = T::from_sample(if i % 2 == 0 { l } else { r });
            }
        }
    }
}

fn build_stream(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    buf: Buffer,
    channel: Arc<AudioChannel>,
) -> anyhow::Result<cpal::Stream> {
    let stream = match config.sample_format() {
        SampleFormat::F32 => typed::<f32>(device, &config, buf, channel)?,
        SampleFormat::I16 => typed::<i16>(device, &config, buf, channel)?,
        SampleFormat::I32 => typed::<i32>(device, &config, buf, channel)?,
        SampleFormat::U16 => typed::<u16>(device, &config, buf, channel)?,
        SampleFormat::U8 => typed::<u8>(device, &config, buf, channel)?,
        other => anyhow::bail!("unsupported sample format {other}"),
    };
    stream.play()?;
    Ok(stream)
}

fn typed<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    buf: Buffer,
    channel: Arc<AudioChannel>,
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
            boost_audio_thread();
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
        move |e| channel.report_stream_error(&e.to_string()),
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
mod monitor_tests {
    use super::*;

    #[test]
    fn stereo_output_is_unchanged() {
        let src = [0.1f32, -0.2, 0.3, -0.4];
        let mut queue = VecDeque::from(src);
        let mut out = [0f32; 4];
        fill_monitor_out(&mut out, &mut queue, 2);
        assert_eq!(out, src);
        assert!(queue.is_empty());
    }

    #[test]
    fn integer_endpoints_use_cpal_conversion() {
        // 16-bit: half scale, and a full-scale positive sample saturates instead of wrapping.
        let mut queue = VecDeque::from([0.5f32, -0.5, 0.0, 1.0]);
        let mut out = [0i16; 4];
        fill_monitor_out(&mut out, &mut queue, 2);
        assert_eq!(out, [16_384, -16_384, 0, i16::MAX]);

        // 24-bit: the same values in dasp's I24 representation.
        let mut queue = VecDeque::from([0.5f32, -0.5]);
        let mut out = [cpal::I24::new_unchecked(0); 2];
        fill_monitor_out(&mut out, &mut queue, 2);
        assert_eq!(out[0].inner(), 4_194_304);
        assert_eq!(out[1].inner(), -4_194_304);
    }

    #[test]
    fn mono_writes_one_downmixed_sample_per_frame() {
        // Two stereo frames in, two mono frames out: one queue frame per output frame, both
        // sides kept (not just the left one).
        let mut queue = VecDeque::from([0.5f32, 0.25, -1.0, 0.0]);
        let mut out = [0f32; 2];
        fill_monitor_out(&mut out, &mut queue, 1);
        assert_eq!(out, [0.375, -0.5]);
        assert!(queue.is_empty(), "one stereo frame per output frame");
    }

    #[test]
    fn short_queue_is_zero_filled_not_panicked() {
        let mut queue = VecDeque::from([0.25f32]);
        let mut out = [1f32; 2];
        fill_monitor_out(&mut out, &mut queue, 2);
        assert_eq!(out, [0.25, 0.0]);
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
mod drift_tests {
    use super::*;

    fn target_frames() -> f64 {
        TARGET_QUEUE_MS * SAMPLE_RATE as f64 / 1000.0
    }

    #[test]
    fn ordinary_queue_jitter_never_corrects() {
        let mut d = DriftControl::default();
        let target = target_frames();
        for queued in [target, target - 200.0, target + 200.0] {
            for _ in 0..10_000 {
                assert_eq!(d.step(queued as usize), 0);
            }
        }
    }

    #[test]
    fn correction_is_rate_limited_to_about_100_ppm() {
        let mut d = DriftControl::default();
        let mut corrections = 0;
        let ticks = 10_000;
        for _ in 0..ticks {
            if d.step(20_000) != 0 {
                corrections += 1;
            }
        }
        // 100 ppm of 480 frames/tick is 0.048 frames, so at most ~0.05 frames per tick.
        assert!(corrections <= (ticks as f64 * 0.05).ceil() as i32 + 1);
        assert!(corrections > 0);
        // Back inside the band the budget is discarded, never spent later.
        assert_eq!(d.step(target_frames() as usize), 0);
    }

    #[test]
    fn a_fast_capture_clock_does_not_accumulate_latency() {
        let mut d = DriftControl::default();
        let mut queued = target_frames();
        let mut corrections = 0i64;
        for tick in 0..100_000 {
            // 100 ppm faster than the mixer's nominal 480 frames per tick.
            queued += 480.048;
            let correction = d.step((queued - 480.0).max(0.0) as usize);
            let take = 480 + correction as i64;
            queued -= take as f64;
            corrections += correction as i64;
            assert!(
                queued > 0.0 && queued < 2880.0,
                "queue {queued:.1} frames at tick {tick}"
            );
        }
        assert!(corrections > 100, "{corrections}");
    }

    #[test]
    fn a_slow_capture_clock_does_not_starve_the_mixer() {
        let mut d = DriftControl::default();
        let mut queued = target_frames();
        let mut corrections = 0i64;
        for tick in 0..100_000 {
            queued += 479.952;
            let correction = d.step((queued - 480.0).max(0.0) as usize);
            let take = 480 + correction as i64;
            queued -= take as f64;
            corrections += correction as i64;
            assert!(
                queued > 0.0 && queued < 2880.0,
                "queue {queued:.1} frames at tick {tick}"
            );
        }
        assert!(corrections < -100, "{corrections}");
    }

    #[test]
    fn drain_holds_the_queue_near_target_with_a_drifting_source() {
        let buf: Buffer = Arc::new(Mutex::new(VecDeque::new()));
        let mut drift = DriftControl::default();
        let mut out = vec![0f32; CHUNK_FRAMES * CHANNELS];
        let max_queue = CHUNK_FRAMES * CHANNELS * 6;
        let cap_frames = max_queue / CHANNELS;
        // A running channel starts near the target depth (the prefilled input the mixer begins
        // with). 50 ppm fast: the controller can absorb this without ever hitting the 60 ms trim.
        buf.lock().extend(std::iter::repeat_n(
            0.1f32,
            target_frames() as usize * CHANNELS,
        ));
        let mut carry = 0.0f64;
        for tick in 0..1000 {
            carry += 480.024;
            let frames = carry.floor() as usize;
            carry -= frames as f64;
            buf.lock()
                .extend(std::iter::repeat_n(0.1f32, frames * CHANNELS));
            drain(&buf, &mut out, max_queue, &mut drift);
            let depth = buf.lock().len() / CHANNELS;
            assert!(depth < cap_frames, "trimmed at tick {tick}: {depth} frames");
        }
        let depth = buf.lock().len() / CHANNELS;
        assert!(depth > 700 && depth < 2000, "{depth} frames");
    }

    #[test]
    fn a_repeat_holds_the_last_frame_instead_of_inserting_silence() {
        let buf: Buffer = Arc::new(Mutex::new(VecDeque::new()));
        {
            let mut q = buf.lock();
            for i in 0..1200 {
                q.push_back(i as f32);
                q.push_back(i as f32 + 0.5);
            }
        }
        let mut drift = DriftControl { budget: -1.0 };
        let mut out = vec![0f32; CHUNK_FRAMES * CHANNELS];
        drain(&buf, &mut out, usize::MAX, &mut drift);
        // 479 frames drained, the 479th held for one more frame (no zero gap).
        assert_eq!(out[958], 478.0);
        assert_eq!(out[959], 478.5);
        assert_eq!(buf.lock().len() / CHANNELS, 1200 - 479);
    }
}

#[cfg(test)]
mod subscriber_tests {
    use super::*;

    #[test]
    fn a_full_output_queue_counts_the_drop_and_disconnect_unsubscribes() {
        assert!((4..=8).contains(&SUBSCRIBER_QUEUE_CHUNKS));
        let dropped = AtomicU64::new(0);
        let (tx, rx) = crossbeam_channel::bounded(SUBSCRIBER_QUEUE_CHUNKS);
        let sub = Subscriber { track: 0, tx };
        let chunk: Chunk = Arc::new(vec![0.0; CHUNK_FRAMES * CHANNELS]);
        for _ in 0..SUBSCRIBER_QUEUE_CHUNKS {
            assert!(send_chunk(&sub, chunk.clone(), &dropped));
        }
        assert_eq!(dropped.load(Ordering::Relaxed), 0);
        assert!(
            send_chunk(&sub, chunk.clone(), &dropped),
            "stays subscribed"
        );
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        drop(rx);
        assert!(!send_chunk(&sub, chunk, &dropped));
    }
}

#[cfg(test)]
mod filter_tests {
    use super::*;
    use ferrous_core::filters::{AudioFilter, Filter};

    fn gain(db: f32) -> AudioFilters {
        vec![Filter::new(AudioFilter::Gain { db })]
    }

    fn process(ch: &AudioChannel) -> Vec<f32> {
        let mut b = vec![1.0f32; 8];
        ch.filters.lock().process(&mut b);
        b
    }

    #[test]
    fn set_filters_installs_the_chain_and_replaces_it() {
        let ch = AudioChannel::new("test", "Test", false);
        ch.set_filters(&gain(-6.0));
        let b = process(&ch);
        assert!((b[0] - 0.501).abs() < 0.01, "{}", b[0]);

        // The same config leaves the running chain alone.
        ch.set_filters(&gain(-6.0));
        let b = process(&ch);
        assert!((b[0] - 0.501).abs() < 0.01, "{}", b[0]);

        // A new config installs exactly the new filters.
        ch.set_filters(&gain(0.0));
        assert_eq!(process(&ch), vec![1.0; 8]);
        assert_eq!(ch.filters.lock().config(), &gain(0.0));
    }
}
