//! Receiving side: connects (by discovered name or address), decodes, and
//! reconnects automatically.

use std::io::{BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ferrous_core::VideoFrame;
use parking_lot::{Condvar, Mutex};

use crate::codec::{self, LosslessDecoder};
use crate::discovery;
use crate::native;
use crate::protocol::{self, kind, Cipher, CodecKind, Hello};

pub type AudioSink = Arc<dyn Fn(&[f32]) + Send + Sync>;

#[derive(Default)]
pub struct ReceiverStats {
    pub connected: AtomicBool,
    pub sender_name: Mutex<String>,
    pub codec: Mutex<String>,
    pub kbps: AtomicU32,
    pub fps: AtomicU32,
    /// One-way latency estimate in ms (capture timestamp to decoded).
    pub latency_ms: AtomicU32,
    pub rtt_ms: AtomicU32,
    pub frames: AtomicU64,
    pub decode_errors: AtomicU64,
    pub error: Mutex<Option<String>>,
}

/// Stats of live receivers by target, for the UI.
type Registry = Mutex<Vec<(String, std::sync::Weak<ReceiverStats>)>>;

fn registry() -> &'static Registry {
    static R: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();
    R.get_or_init(Default::default)
}

/// Stats for the receiver connected to `target`, if one is running.
pub fn stats_for(target: &str) -> Option<Arc<ReceiverStats>> {
    let mut r = registry().lock();
    r.retain(|(_, w)| w.strong_count() > 0);
    r.iter()
        .find(|(t, _)| t == target)
        .and_then(|(_, w)| w.upgrade())
}

/// Decoded frames waiting for their moment, as OBS's async sources (which
/// obs-teleport feeds) do it. Each frame has a due time on a local clock;
/// every render tick shows the newest frame that is due. Network and decode
/// jitter is absorbed by a small delay, so frames come out at the sender's
/// even cadence instead of in bursts.
pub(crate) struct Timeline {
    epoch: Instant,
    queue: std::collections::VecDeque<(u64, Option<VideoFrame>)>,
    current: Option<VideoFrame>,
}

/// More waiting than this means nobody is taking frames (the source isn't
/// on screen): drop the oldest rather than hold seconds of video. The jitter delay never exceeds 150 ms
/// (9 to 22 frames at 60 to 144 fps), so 32 never costs a live picture, and a 1080p picture is 3 MB (NV12)
/// to 8 MB (BGRA): the old 240 held up to 2 GB when a Link source was running but not drawn.
const TIMELINE_MAX: usize = 32;

impl Timeline {
    pub(crate) fn new() -> Self {
        Self {
            epoch: Instant::now(),
            queue: Default::default(),
            current: None,
        }
    }

    /// Microseconds on the local presentation clock.
    pub(crate) fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64
    }

    /// `frame: None` repeats the picture already showing.
    fn push(&mut self, due: u64, frame: Option<VideoFrame>) {
        self.queue.push_back((due, frame));
        while self.queue.len() > TIMELINE_MAX {
            if let Some((_, Some(f))) = self.queue.pop_front() {
                self.current = Some(f);
            }
        }
    }

    /// The newest frame whose time has come.
    fn take_due(&mut self) -> Option<VideoFrame> {
        let now = self.now_us();
        while self.queue.front().is_some_and(|(due, _)| *due <= now) {
            if let Some((_, Some(f))) = self.queue.pop_front() {
                self.current = Some(f);
            }
        }
        self.current.clone()
    }
}

pub struct LinkReceiver {
    pub stats: Arc<ReceiverStats>,
    timeline: Arc<Mutex<Timeline>>,
    /// The BGRA version of the newest NV12-only frame (see [`LinkReceiver::latest_frame`]), by the
    /// frame's buffer, so a CPU consumer polling every tick converts each picture once.
    bgra: Mutex<Option<(usize, VideoFrame)>>,
    stop: Arc<AtomicBool>,
    stream: Arc<Mutex<Option<TcpStream>>>,
    thread: Option<JoinHandle<()>>,
}

/// `target` is a discovered sender name, an IP address or hostname
/// (default port), or `host:port`.
fn resolve(target: &str) -> Option<String> {
    let t = target.trim();
    if let Some(a) = discovery::discovered()
        .into_iter()
        .find(|a| discovery::names_match(a, t))
    {
        return Some(a.address());
    }
    if let Some(addr) = discovery::last_known_address(t) {
        return Some(addr);
    }
    if t.contains(':') {
        return Some(t.to_string());
    }
    // A sender's display name ("Gaming PC") that hasn't been heard yet is
    // not a hostname: wait for it rather than failing a DNS lookup.
    if t.is_empty() || !looks_like_host(t) {
        return None;
    }
    Some(format!("{t}:{}", crate::DEFAULT_PORT))
}

/// Turns socket errors into advice; anything else is shown as-is.
fn explain(addr: &str, e: &anyhow::Error) -> String {
    use std::io::ErrorKind::*;
    match e.downcast_ref::<std::io::Error>().map(|io| io.kind()) {
        Some(ConnectionRefused) => format!(
            "{addr} refused the connection: no Ferrous Link output is listening there. On the sending PC, check the output is \
             enabled, and use an address listed under Settings → Ferrous Link → \"Receivers use\"."
        ),
        Some(TimedOut | HostUnreachable | NetworkUnreachable) => format!(
            "Can't reach {addr}. Check both PCs are on the same network, and allow Ferrous through Windows Firewall \
             on the sending PC."
        ),
        _ => e.to_string(),
    }
}

/// IP addresses and DNS/computer names: letters, digits, '-' and '.'.
fn looks_like_host(t: &str) -> bool {
    t.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

impl LinkReceiver {
    pub fn start(target: &str, pin: &str, ffmpeg: PathBuf, audio: Option<AudioSink>) -> Self {
        discovery::start_listening();
        let stats = Arc::new(ReceiverStats::default());
        let timeline = Arc::new(Mutex::new(Timeline::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let stream: Arc<Mutex<Option<TcpStream>>> = Arc::default();
        let (t, p) = (target.to_string(), pin.to_string());
        let (s2, l2, st2, sm2) = (
            stats.clone(),
            timeline.clone(),
            stop.clone(),
            stream.clone(),
        );
        let thread = thread::Builder::new()
            .name("link-receive".into())
            .spawn(move || {
                // Reconnect loop.
                while !st2.load(Ordering::Relaxed) {
                    match resolve(&t) {
                        Some(addr) => {
                            if let Err(e) = session(&addr, &p, &ffmpeg, audio.clone(), &s2, &l2, &st2, &sm2) {
                                *s2.error.lock() = Some(explain(&addr, &e));
                            }
                        }
                        None => {
                            *s2.error.lock() = Some(format!(
                                "Looking for \"{t}\" on the network… If it doesn't appear, type the sending PC's IP address \
                                 (ipconfig → IPv4 Address) and allow Ferrous through Windows Firewall on both PCs."
                            ))
                        }
                    }
                    s2.connected.store(false, Ordering::Relaxed);
                    for _ in 0..20 {
                        if st2.load(Ordering::Relaxed) {
                            return;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            })
            .expect("spawn link receiver");
        registry()
            .lock()
            .push((target.to_string(), Arc::downgrade(&stats)));
        Self {
            stats,
            timeline,
            bgra: Mutex::new(None),
            stop,
            stream,
            thread: Some(thread),
        }
    }

    /// The frame to show now (called once per render tick), always with BGRA pixels: a picture that
    /// arrived as NV12 is converted here, once, for consumers that can't take NV12 themselves.
    pub fn latest_frame(&self) -> Option<VideoFrame> {
        let f = self.timeline.lock().take_due()?;
        if f.gpu.is_some() {
            // A picture kept on the GPU, asked for by a consumer that needs pixels it can read: the
            // compositor can't draw it directly here, so stop keeping pictures on the GPU (the decoder
            // switches back to memory with its next picture) and show nothing for this tick.
            if crate::gpu_frames().is_some() {
                log::warn!("a Link picture on the GPU was asked for as pixels; keeping Link pictures in memory instead");
                crate::set_gpu_frames(None);
            }
            return None;
        }
        let Some(nv12) = &f.src_nv12 else {
            return Some(f);
        };
        let key = Arc::as_ptr(nv12) as usize;
        let mut cache = self.bgra.lock();
        if let Some((k, converted)) = cache.as_ref() {
            if *k == key {
                return Some(converted.clone());
            }
        }
        let converted = f.to_bgra();
        *cache = Some((key, converted.clone()));
        Some(converted)
    }

    /// The frame to show now as NV12 planes, if it arrived that way (hardware-codec links): the GPU
    /// compositor converts it itself, which saves the CPU conversion and most of the upload. `None` for
    /// a picture that is already BGRA (JPEG and lossless links): use [`LinkReceiver::latest_frame`].
    pub fn latest_nv12_frame(&self) -> Option<VideoFrame> {
        self.timeline
            .lock()
            .take_due()
            .filter(|f| f.src_nv12.is_some() || f.gpu.is_some())
    }
}

impl Drop for LinkReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(s) = self.stream.lock().take() {
            let _ = s.shutdown(Shutdown::Both);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The PCM part of an audio message (after its 8-byte timestamp); empty if the message is too short.
fn audio_pcm(p: &[u8]) -> &[u8] {
    p.get(8..).unwrap_or(&[])
}

/// The sender clock → local presentation clock mapping the [`Pacer`] has worked out, published so
/// audio can be scheduled on the same clock as video. A frame (or audio chunk) sent at `ts` is shown
/// at `ts + base_us + delay_us` on the [`Timeline`] clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AvClock {
    /// False until video has given us a transit to anchor audio on.
    pub synced: bool,
    /// Smallest sender→local transit seen recently (µs): the offset between the two clocks.
    pub base_us: i64,
    /// The jitter delay the pacer is currently applying (µs).
    pub delay_us: i64,
}

/// Local presentation time for an audio chunk, using the same mapping the pacer uses for a video
/// frame sent at the same moment, so a chunk is heard with its picture instead of ahead of it.
///
/// `sent_us` is the sender's timestamp (the 8 bytes in front of the PCM); `arrived_us` and the
/// returned value are on the local [`Timeline`] clock. Without a timestamp, or before video has
/// synced the clock, the chunk is anchored on arrival and delayed by `applied_delay_us` instead —
/// still the same lead as the picture, but immune to a wild sender-clock offset. It is never put in
/// the past: that would burst it out rather than space it.
pub(crate) fn audio_due(
    sent_us: Option<u64>,
    arrived_us: u64,
    clock: AvClock,
    applied_delay_us: i64,
) -> u64 {
    let due = match (sent_us, clock.synced) {
        (Some(s), true) => s as i64 + clock.base_us + applied_delay_us,
        _ => arrived_us as i64 + applied_delay_us,
    };
    due.max(arrived_us as i64) as u64
}

/// Fastest the audio delay may follow the pacer: 25 ms per second. A step the pacer makes (one
/// frame, half a frame, or the 150 ms snap-back after a clean run) is therefore spread over several
/// chunks: the sound device's buffer absorbs the shift instead of underrunning or overrunning, which
/// would click. The shift is only in *when* chunks are released, never in the samples themselves.
pub(crate) const MAX_DELAY_RAMP_US_PER_SEC: i64 = 25_000;

/// Moves `applied_us` toward `target_us` by at most [`MAX_DELAY_RAMP_US_PER_SEC`] over `elapsed_us`.
pub(crate) fn ramp_delay(applied_us: i64, target_us: i64, elapsed_us: i64) -> i64 {
    let max_step = (MAX_DELAY_RAMP_US_PER_SEC * elapsed_us.max(0) / 1_000_000).max(1);
    applied_us + (target_us - applied_us).clamp(-max_step, max_step)
}

/// Eases the delay audio is scheduled with toward the pacer's, so the pacer adapting never retimes
/// the whole queue at once.
pub(crate) struct AudioScheduler {
    applied_us: i64,
    last: Instant,
}

impl AudioScheduler {
    pub(crate) fn new(initial_us: i64) -> Self {
        Self {
            applied_us: initial_us.max(0),
            last: Instant::now(),
        }
    }

    /// The delay to schedule the next chunk with, eased toward `target_us` since the last one.
    fn step(&mut self, target_us: i64) -> i64 {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last).as_micros() as i64;
        self.last = now;
        self.applied_us = ramp_delay(self.applied_us, target_us, elapsed);
        self.applied_us
    }
}

/// The 48 kHz stereo f32 contract: interleaved, two channels.
const AUDIO_RATE: i64 = 48_000;
const AUDIO_CHANNELS: i64 = 2;

/// Never hold more than this much audio in the receiver. Enough to cover the whole pacer delay
/// (150 ms) plus a little network jitter, small enough that a stalled player can't turn into growing
/// latency or memory. The old code had no queue at all, but a queue that only grows is worse than
/// none: this bound drops the oldest.
pub(crate) const AUDIO_MAX_US: i64 = 250_000;
pub(crate) const AUDIO_MAX_CHUNKS: usize = 64;

fn audio_len_us(samples: &[f32]) -> i64 {
    samples.len() as i64 * 1_000_000 / (AUDIO_RATE * AUDIO_CHANNELS)
}

struct AudioChunk {
    /// When to play it, on the [`Timeline`] clock.
    due: u64,
    samples: Vec<f32>,
}

/// Audio waiting for its due time. FIFO, so chunks are heard in the order they were sent; bounded by
/// total duration (and chunk count) with the oldest dropped if a stalled player lets it grow.
#[derive(Default)]
pub(crate) struct AudioQueue {
    chunks: std::collections::VecDeque<AudioChunk>,
    queued_us: i64,
}

impl AudioQueue {
    /// Queues a chunk for `due`. Returns how many older chunks had to be dropped to stay bounded
    /// (only when nobody is playing, e.g. the sound device stalled).
    fn push(&mut self, due: u64, samples: Vec<f32>) -> usize {
        self.queued_us += audio_len_us(&samples);
        self.chunks.push_back(AudioChunk { due, samples });
        let mut dropped = 0;
        while (self.queued_us > AUDIO_MAX_US || self.chunks.len() > AUDIO_MAX_CHUNKS)
            && self.chunks.len() > 1
        {
            if let Some(c) = self.chunks.pop_front() {
                self.queued_us -= audio_len_us(&c.samples);
                dropped += 1;
            }
        }
        dropped
    }

    /// Removes and returns the chunks whose time has come, oldest first.
    fn take_due(&mut self, now: u64) -> Vec<AudioChunk> {
        let mut due = Vec::new();
        while self.chunks.front().is_some_and(|c| c.due <= now) {
            let c = self.chunks.pop_front().expect("front checked above");
            self.queued_us -= audio_len_us(&c.samples);
            due.push(c);
        }
        due
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.chunks.len()
    }

    #[cfg(test)]
    fn queued_us(&self) -> i64 {
        self.queued_us
    }
}

/// Plays queued audio on the presentation clock, off the socket thread so a slow sound device can't
/// stall video and a network burst can't be heard as a burst.
fn spawn_audio_player(
    queue: Arc<(Mutex<AudioQueue>, Condvar)>,
    sink: AudioSink,
    epoch: Instant,
    alive: Arc<AtomicBool>,
) -> std::io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("link-audio".into())
        .spawn(move || {
            let (lock, cv) = &*queue;
            while alive.load(Ordering::Relaxed) {
                let mut q = lock.lock();
                if !alive.load(Ordering::Relaxed) {
                    return;
                }
                let now = epoch.elapsed().as_micros() as u64;
                let due = q.take_due(now);
                if !due.is_empty() {
                    drop(q);
                    for c in due {
                        sink(&c.samples);
                    }
                    continue;
                }
                // Sleep until the next chunk is due (or a short spell, to notice `alive`).
                let wait = q.chunks.front().map_or(Duration::from_millis(5), |c| {
                    Duration::from_micros(c.due.saturating_sub(now).clamp(1, 5_000))
                });
                cv.wait_for(&mut q, wait);
            }
        })
}

/// Owns the audio player thread and its queue, stopping it however `session` is left, including the
/// early `?` returns that skip the end-of-loop cleanup.
struct AudioPlayer {
    queue: Arc<(Mutex<AudioQueue>, Condvar)>,
    alive: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        self.queue.1.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Stops the pinger thread however `session` is left, including early `?` returns.
struct StopOnDrop(Arc<AtomicBool>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Plays decoded pictures out evenly. The decoder hands frames out unevenly (network bursts, decode
/// bunching), and showing each one the moment it arrived made the picture judder, so they are shown one
/// frame period apart, a frame behind, and the backlog is dropped if we ever fall more than a few frames behind.
pub(crate) struct PlayOut {
    period: u64,
    last_due: Option<u64>,
}

impl PlayOut {
    pub(crate) fn new(fps: u32) -> Self {
        Self {
            period: 1_000_000 / u64::from(fps.max(1)),
            last_due: None,
        }
    }

    pub(crate) fn push(
        &mut self,
        timeline: &Mutex<Timeline>,
        stats: &ReceiverStats,
        f: VideoFrame,
    ) {
        let mut t = timeline.lock();
        let ready = t.now_us();
        let period = self.period;
        let due = match self.last_due {
            Some(prev) if prev + period >= ready && prev + period <= ready + 4 * period => {
                prev + period
            }
            _ => ready + period,
        };
        self.last_due = Some(due);
        t.push(due, Some(f));
        drop(t);
        stats.frames.fetch_add(1, Ordering::Relaxed);
    }
}

/// Feeds an FFmpeg decoder for byte-stream (hardware codec) links. FFmpeg
/// decodes on the GPU where it can and hands back NV12 (1.5 bytes per pixel
/// through the pipe instead of 4), which stays NV12 until something needs pixels (the GPU compositor converts it).
struct StreamDecoder {
    child: Child,
    stdin: ChildStdin,
}

impl StreamDecoder {
    fn start(
        ffmpeg: &std::path::Path,
        w: u32,
        h: u32,
        fps: u32,
        timeline: Arc<Mutex<Timeline>>,
        stats: Arc<ReceiverStats>,
    ) -> anyhow::Result<Self> {
        let (w, h) = ((w & !1).max(2), (h & !1).max(2));
        anyhow::ensure!(
            codec::frame_bytes(w, h).is_some(),
            "unusable picture size {w}x{h}"
        );
        let mut child = ferrous_encode::ffmpeg::command(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-fflags", "nobuffer", "-flags", "low_delay", "-probesize", "32", "-analyzeduration", "0"])
            // The stream starts on PAT + PMT + keyframe, so the parameters are in the first few
            // packets; waiting to fill a bigger probe would stall a quiet scene for seconds.
            .args(["-hwaccel", "auto"])
            // One output frame per decoded frame: without passthrough, FFmpeg
            // duplicates frames to fill timestamp gaps.
            .args(["-f", "mpegts", "-i", "pipe:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "nv12"])
            .args(["-s", &format!("{w}x{h}"), "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| anyhow::anyhow!("couldn't start FFmpeg ({}) to decode the hardware stream: {e}. Set the FFmpeg path in Settings, or keep the ffmpeg folder next to Ferrous.exe.", ffmpeg.display()))?;
        let stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        thread::Builder::new()
            .name("link-stream-dec".into())
            .spawn(move || {
                let len = w as usize * h as usize * 3 / 2;
                let mut pool = ferrous_core::FramePool::default();
                // The decoder hands frames out unevenly (network bursts, decode bunching). Showing each one the
                // moment it arrives made the picture judder, so play them out one frame period apart, a frame
                // behind, and catch up (drop the backlog) if we ever fall more than a few frames behind.
                let mut play = PlayOut::new(fps);
                loop {
                    // The picture stays NV12 (a third of BGRA's size): the GPU compositor converts it, and a
                    // CPU consumer converts it on demand (see `LinkReceiver::latest_frame`).
                    let (mut nv12, _) = pool.take(len);
                    if stdout.read_exact(&mut nv12).is_err() {
                        break;
                    }
                    let nv12 = Arc::new(nv12);
                    pool.track_buffer(&nv12);
                    play.push(&timeline, &stats, VideoFrame::from_nv12(w, h, nv12));
                }
            })?;
        Ok(Self { child, stdin })
    }
}

impl Drop for StreamDecoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Whichever decoder is turning the hardware stream into pictures.
enum StreamDec {
    Native(native::NativeDecoder),
    Ffmpeg(StreamDecoder),
}

/// A frame (or repeat) on its way from the network to the timeline.
struct Decoded {
    seq: u64,
    /// Sender timestamp (µs, sender's clock) and local arrival (µs, timeline clock).
    ts: u64,
    arrived: u64,
    /// The decoded picture; `None` for a repeat, or when decoding failed.
    frame: Option<VideoFrame>,
    /// "Same picture as before" (REPEAT message).
    repeat: bool,
}

/// Chooses when each frame is shown: at its sender timestamp, shifted onto
/// the local clock by the smallest transit seen recently, plus a jitter
/// delay. The delay starts at one frame and adapts: it grows when frames
/// arrive (decoded) after their time, and shrinks slowly after a clean run.
struct Pacer {
    period_us: i64,
    delay_us: i64,
    min_now: i64,
    min_prev: i64,
    window: Instant,
    late: u32,
    frames: u32,
    clean_secs: u32,
    eval: Instant,
}

const MAX_DELAY_US: i64 = 150_000;

/// A frame counts as late only once it is this fraction of the current delay past its slot: with a
/// bigger jitter delay small wobbles are normal and must not keep pushing the delay up.
const LATE_FRACTION: i64 = 4;

/// Clean seconds in a row after which the delay snaps straight back to one frame.
const SNAP_CLEAN_SECS: u32 = 5;

impl Pacer {
    fn new(fps: u32) -> Self {
        let period_us = 1_000_000 / i64::from(fps.max(1));
        Self {
            period_us,
            delay_us: period_us,
            min_now: i64::MAX,
            min_prev: i64::MAX,
            window: Instant::now(),
            late: 0,
            frames: 0,
            clean_secs: 0,
            eval: Instant::now(),
        }
    }

    /// Whether a frame ready at `ready` missed its `due` slot by more than a fraction of the delay.
    fn is_late(ready: i64, due: i64, delay_us: i64) -> bool {
        ready > due + delay_us / LATE_FRACTION
    }

    /// Local due time for a frame sent at `ts` that arrived at `arrived`
    /// and is ready (decoded) at `ready`.
    fn due(&mut self, ts: u64, arrived: u64, ready: u64) -> u64 {
        let transit = arrived as i64 - ts as i64;
        self.min_now = self.min_now.min(transit);
        if self.window.elapsed() >= Duration::from_secs(2) {
            // Sliding minimum over 2–4 s, so clock drift is followed.
            self.min_prev = self.min_now;
            self.min_now = transit;
            self.window = Instant::now();
        }
        let base = self.min_now.min(self.min_prev);
        let due = ts as i64 + base + self.delay_us;
        self.frames += 1;
        if Self::is_late(ready as i64, due, self.delay_us) {
            self.late += 1;
        }
        if self.eval.elapsed() >= Duration::from_secs(1) {
            self.eval = Instant::now();
            self.adapt();
        }
        due.max(ready as i64) as u64
    }

    /// Once a second: three late frames (or a tenth of them) add half a frame period, so the next
    /// second has room; a clean second shaves a quarter frame off, and after five clean seconds in
    /// a row the delay snaps back to one frame. The old decay was 1 ms/s, which took minutes to
    /// undo a burst that lasted a moment.
    fn adapt(&mut self) {
        if self.late * 100 > self.frames || self.late >= 3 {
            self.delay_us = (self.delay_us + self.period_us / 2).min(MAX_DELAY_US);
            self.clean_secs = 0;
        } else {
            self.clean_secs += 1;
            if self.clean_secs >= SNAP_CLEAN_SECS {
                self.delay_us = self.period_us;
            } else if self.delay_us > self.period_us {
                self.delay_us = (self.delay_us - self.period_us / 4).max(self.period_us);
            }
        }
        self.late = 0;
        self.frames = 0;
    }

    /// The clock mapping to publish for audio: the same base transit and delay the pacer is using,
    /// so a chunk sent at time `t` is scheduled with the frame sent at `t`.
    fn av_clock(&self) -> AvClock {
        AvClock {
            synced: true,
            base_us: self.min_now.min(self.min_prev),
            delay_us: self.delay_us,
        }
    }
}

fn validate_encryption(hello: &Hello, pin: &str) -> anyhow::Result<()> {
    match (hello.encrypted, pin.is_empty()) {
        (true, true) => anyhow::bail!("\"{}\" needs a PIN", hello.name),
        (false, false) => anyhow::bail!(
            "\"{}\" sent an unencrypted link; it must use the PIN too",
            hello.name
        ),
        _ => Ok(()),
    }
}

/// No message (not even a pong) for this long ends the session and reconnects: a peer that
/// vanished without closing its socket must not leave the last picture frozen until TCP gives up.
const DEAD_LINK: Duration = Duration::from_secs(8);

#[allow(clippy::too_many_arguments)]
fn session(
    addr: &str,
    pin: &str,
    ffmpeg: &std::path::Path,
    audio: Option<AudioSink>,
    stats: &Arc<ReceiverStats>,
    timeline: &Arc<Mutex<Timeline>>,
    stop: &AtomicBool,
    stream_slot: &Mutex<Option<TcpStream>>,
) -> anyhow::Result<()> {
    // Name resolution and connecting happen on this dedicated receive thread (never the UI), so a
    // slow DNS server only delays the retry loop; the connect itself is time-limited.
    let sock = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow::anyhow!("can't resolve {addr}"))?;
    let mut stream = TcpStream::connect_timeout(&sock, Duration::from_secs(3))?;
    protocol::tune_socket(&stream);
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    *stream_slot.lock() = Some(stream.try_clone()?);
    let mut reader = BufReader::with_capacity(1024 * 1024, stream.try_clone()?);
    let hello_bytes = protocol::read_raw_limited(&mut reader, protocol::MAX_HANDSHAKE)?;
    let hello: Hello = serde_json::from_slice(&hello_bytes)?;
    if hello.proto != protocol::PROTO_VERSION {
        anyhow::bail!(
            "\"{}\" runs a different Ferrous Studio version (link protocol {}, this one speaks {}). Install the same build on both PCs.",
            hello.name,
            hello.proto,
            protocol::PROTO_VERSION
        );
    }
    if codec::frame_bytes(hello.width, hello.height).is_none() || hello.fps == 0 || hello.fps > 1000
    {
        anyhow::bail!(
            "\"{}\" announced a picture size this PC can't use ({}x{} at {} fps)",
            hello.name,
            hello.width,
            hello.height,
            hello.fps
        );
    }
    validate_encryption(&hello, pin)?;
    let (mut rx, tx) = if pin.is_empty() {
        // Open link: a plaintext AUTH is the only handshake message.
        let rx = Cipher::new(None, 1);
        let tx = Arc::new(Mutex::new(Cipher::new(None, 2)));
        let sealed = tx.lock().seal(protocol::frame(kind::AUTH, b"{}"))?;
        protocol::write_raw(&mut stream, &sealed)?;
        (rx, tx)
    } else {
        // SPAKE2: the receiver is party B. The Hello bytes are the associated data.
        let pa = protocol::read_raw_limited(&mut reader, protocol::MAX_HANDSHAKE)?;
        let (pb, state) = crate::pake::start_receiver(pin, &hello_bytes)?;
        protocol::write_raw(&mut stream, &pb)?;
        let out = crate::pake::finish_receiver(state, &pa)?;
        let peer = protocol::read_raw_limited(&mut reader, protocol::MAX_HANDSHAKE)?;
        out.verify_peer(&peer)?;
        protocol::write_raw(&mut stream, &out.confirmation)?;
        let (k_s2r, k_r2s) = protocol::record_keys(&out.session_key);
        (
            Cipher::new(Some(k_s2r), 1),
            Arc::new(Mutex::new(Cipher::new(Some(k_r2s), 2))),
        )
    };
    // After the handshake, reads use short timeouts so the loop can notice a vanished peer. A
    // healthy sender answers our once-a-second pings, so silence for this long means it is gone.
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    *stats.sender_name.lock() = hello.name.clone();
    *stats.codec.lock() = format!("{:?}", hello.codec);
    *stats.error.lock() = None;

    // Pinger: one round trip per second for RTT and clock offset (µs).
    let offset = Arc::new(Mutex::new(0i64));
    let alive = Arc::new(AtomicBool::new(true));
    let _alive_guard = StopOnDrop(alive.clone());
    {
        let (tx, alive) = (tx.clone(), alive.clone());
        let mut w = stream.try_clone()?;
        thread::spawn(move || {
            while alive.load(Ordering::Relaxed) {
                let Ok(sealed) = tx.lock().seal(protocol::frame(
                    kind::PING,
                    &protocol::now_us().to_be_bytes(),
                )) else {
                    break;
                };
                if protocol::write_raw(&mut w, &sealed).is_err() {
                    break;
                }
                let _ = w.flush();
                thread::sleep(Duration::from_secs(1));
            }
        });
    }

    // Decoding happens off the socket thread, on several workers for JPEG
    // (each frame whole, as obs-teleport does) or one for lossless (deltas
    // must go in order). A presenter puts results back in order and gives
    // each its due time.
    let workers = match hello.codec {
        // Whole frames decode independently, but more than a handful of workers only adds
        // memory (a pool and a JPEG decompressor each) for pictures the timeline then drops.
        CodecKind::Jpeg => thread::available_parallelism()
            .map_or(4, |n| n.get().saturating_sub(1))
            .clamp(1, 8),
        _ => 1,
    };
    let (job_tx, job_rx) = crossbeam_channel::bounded::<(u64, u64, Vec<u8>)>(workers * 2);
    let (done_tx, done_rx) = crossbeam_channel::unbounded::<Decoded>();
    let mut decoders = Vec::new();
    if hello.codec != CodecKind::Stream {
        for i in 0..workers {
            let (job_rx, done_tx, codec_kind) = (job_rx.clone(), done_tx.clone(), hello.codec);
            decoders.push(
                thread::Builder::new()
                    .name(format!("link-decode-{i}"))
                    .spawn(move || {
                        let mut jpeg = codec::JpegDecoder::new().ok();
                        let mut lossless = LosslessDecoder::default();
                        for (seq, arrived, body) in job_rx {
                            // The decrypted message still starts with its kind byte: parse past it
                            // instead of copying the payload into a new Vec.
                            let parsed = body.get(1..).and_then(codec::parse_header);
                            let frame = parsed.and_then(|(_, w, h, data)| match codec_kind {
                                CodecKind::Jpeg => jpeg.as_mut()?.decode(data, w, h),
                                CodecKind::Lossless => lossless.decode(data, w, h),
                                CodecKind::Stream => None,
                            });
                            let ts = parsed.map_or(0, |p| p.0);
                            if done_tx
                                .send(Decoded {
                                    seq,
                                    ts,
                                    arrived,
                                    frame,
                                    repeat: false,
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    })?,
            );
        }
    }
    drop((job_rx, done_tx.clone()));
    // The pacer publishes its clock mapping here so the audio scheduler can put each chunk on the
    // same timeline as the frame sent with it. Start at one frame's delay, like the pacer.
    let av_clock = Arc::new(Mutex::new(AvClock {
        synced: false,
        base_us: 0,
        delay_us: 1_000_000 / i64::from(hello.fps.max(1)),
    }));
    let presenter = {
        let (timeline, stats, offset, fps, av_clock) = (
            timeline.clone(),
            stats.clone(),
            offset.clone(),
            hello.fps,
            av_clock.clone(),
        );
        thread::Builder::new()
            .name("link-present".into())
            .spawn(move || {
                let mut pacer = Pacer::new(fps);
                let mut pending = std::collections::BTreeMap::new();
                let mut next = 0u64;
                for d in done_rx {
                    pending.insert(d.seq, d);
                    while let Some(d) = pending.remove(&next) {
                        next += 1;
                        if d.frame.is_none() && !d.repeat {
                            stats.decode_errors.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        let mut t = timeline.lock();
                        let ready = t.now_us();
                        let due = pacer.due(d.ts, d.arrived, ready);
                        *av_clock.lock() = pacer.av_clock();
                        // A repeat only means something once a picture is showing.
                        if d.repeat && t.current.is_none() && t.queue.is_empty() {
                            continue;
                        }
                        t.push(due, d.frame);
                        drop(t);
                        stats.frames.fetch_add(1, Ordering::Relaxed);
                        // Capture to on-screen: network + decode + jitter delay.
                        let shown_wall = protocol::now_us() as i64 + (due as i64 - ready as i64);
                        let lat = shown_wall + *offset.lock() - d.ts as i64;
                        stats
                            .latency_ms
                            .store((lat.max(0) / 1000) as u32, Ordering::Relaxed);
                    }
                }
            })?
    };
    // Audio plays on its own thread from a timestamped queue, so it is heard with the same delay as
    // the picture sent at the same moment instead of the instant the socket reads it.
    let audio_player = match &audio {
        Some(sink) => {
            let queue = Arc::new((Mutex::new(AudioQueue::default()), Condvar::new()));
            let alive = Arc::new(AtomicBool::new(true));
            let epoch = timeline.lock().epoch;
            let thread = spawn_audio_player(queue.clone(), sink.clone(), epoch, alive.clone())?;
            Some(AudioPlayer {
                queue,
                alive,
                thread: Some(thread),
            })
        }
        None => None,
    };
    let mut audio_sched = AudioScheduler::new(av_clock.lock().delay_us);
    let mut seq = 0u64;
    let mut stream_dec: Option<StreamDec> = None;
    // In-process decoding is tried first; FERROUS_LINK_FFMPEG=1 (or any failure) keeps FFmpeg doing it.
    let mut native_ok = std::env::var_os("FERROUS_LINK_FFMPEG").is_none();
    let mut bytes_window = (Instant::now(), 0u64, stats.frames.load(Ordering::Relaxed));
    let mut first = true;
    // Hardware stream: bytes arriving but no picture coming out means the
    // decoder never found the stream's parameters; reconnecting joins afresh.
    let mut stream_watch = (Instant::now(), stats.frames.load(Ordering::Relaxed));
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        let raw = match protocol::read_raw_interruptible(
            &mut reader,
            protocol::MAX_MESSAGE,
            stop,
            Some(Instant::now() + DEAD_LINK),
        ) {
            Ok(r) => r,
            Err(e) => {
                if stop.load(Ordering::Relaxed) {
                    break Ok(());
                }
                break Err(e);
            }
        };
        let arrived = timeline.lock().now_us();
        bytes_window.1 += raw.len() as u64 + 4;
        let body = match rx.open(raw) {
            Ok(b) => b,
            Err(e) => {
                break Err(if first {
                    anyhow::anyhow!("wrong PIN for \"{}\"", hello.name)
                } else {
                    e
                })
            }
        };
        if first {
            first = false;
            stats.connected.store(true, Ordering::Relaxed);
        }
        // A zero-length message is legal framing: it must not index past the end.
        let Some(&k) = body.first() else {
            continue;
        };
        let p = &body[1..];
        match k {
            kind::VIDEO => {
                // The decrypted message moves into the decoder as it is (kind byte included):
                // no copy of the whole frame just to drop one byte.
                let job = (seq, arrived, body);
                if hello.codec == CodecKind::Lossless {
                    // Deltas can't be skipped.
                    if job_tx.send(job).is_err() {
                        break Err(anyhow::anyhow!("decoder stopped"));
                    }
                    seq += 1;
                } else {
                    match job_tx.try_send(job) {
                        Ok(()) => seq += 1,
                        // Every decoder busy and a backlog waiting: this PC
                        // can't decode this fast; skip rather than lag.
                        Err(crossbeam_channel::TrySendError::Full(_)) => {
                            stats.decode_errors.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(_) => break Err(anyhow::anyhow!("decoder stopped")),
                    }
                }
            }
            kind::REPEAT if p.len() >= 8 => {
                // Same picture as before, at this frame's time.
                let ts = u64::from_be_bytes(p[0..8].try_into().unwrap());
                if done_tx
                    .send(Decoded {
                        seq,
                        ts,
                        arrived,
                        frame: None,
                        repeat: true,
                    })
                    .is_err()
                {
                    break Err(anyhow::anyhow!("presenter stopped"));
                }
                seq += 1;
            }
            kind::STREAM => {
                if p.len() <= 8 {
                    continue;
                }
                if stream_dec.is_none() {
                    stream_dec = Some(if native_ok {
                        match native::NativeDecoder::start(
                            hello.width,
                            hello.height,
                            hello.fps,
                            timeline.clone(),
                            stats.clone(),
                        ) {
                            Ok(n) => {
                                log::info!(
                                    "Ferrous Link: decoding the hardware stream inside Ferrous"
                                );
                                stream_watch =
                                    (Instant::now(), stats.frames.load(Ordering::Relaxed));
                                StreamDec::Native(n)
                            }
                            Err(e) => {
                                log::info!("Ferrous Link: in-process decoding unavailable ({e:#}); using FFmpeg");
                                native_ok = false;
                                StreamDec::Ffmpeg(StreamDecoder::start(
                                    ffmpeg,
                                    hello.width,
                                    hello.height,
                                    hello.fps,
                                    timeline.clone(),
                                    stats.clone(),
                                )?)
                            }
                        }
                    } else {
                        StreamDec::Ffmpeg(StreamDecoder::start(
                            ffmpeg,
                            hello.width,
                            hello.height,
                            hello.fps,
                            timeline.clone(),
                            stats.clone(),
                        )?)
                    });
                }
                // The in-process decoder gave up, or showed nothing for a few seconds: hand over to FFmpeg
                // (which starts showing at the next keyframe, at most a second away).
                let give_up = match &stream_dec {
                    Some(StreamDec::Native(n)) => {
                        if n.failed.load(Ordering::Relaxed) {
                            log::warn!("Ferrous Link: in-process decoder stopped ({}); switching to FFmpeg", n.why.lock());
                            true
                        } else if stats.frames.load(Ordering::Relaxed) == stream_watch.1
                            && stream_watch.0.elapsed() > Duration::from_secs(3)
                        {
                            log::warn!("Ferrous Link: in-process decoder showed no picture; switching to FFmpeg");
                            true
                        } else {
                            false
                        }
                    }
                    _ => false,
                };
                if give_up {
                    native_ok = false;
                    stream_dec = Some(StreamDec::Ffmpeg(StreamDecoder::start(
                        ffmpeg,
                        hello.width,
                        hello.height,
                        hello.fps,
                        timeline.clone(),
                        stats.clone(),
                    )?));
                    stream_watch = (Instant::now(), stats.frames.load(Ordering::Relaxed));
                }
                let wrote = match &mut stream_dec {
                    Some(StreamDec::Native(n)) => n.write(&p[8..]),
                    Some(StreamDec::Ffmpeg(d)) => d.stdin.write_all(&p[8..]).is_ok(),
                    None => true,
                };
                if !wrote {
                    break Err(anyhow::anyhow!("decoder stopped"));
                }
                let frames = stats.frames.load(Ordering::Relaxed);
                if frames != stream_watch.1 {
                    stream_watch = (Instant::now(), frames);
                } else if stream_watch.0.elapsed() > Duration::from_secs(5) {
                    break Err(anyhow::anyhow!(
                        "no picture from the hardware stream; reconnecting"
                    ));
                }
            }
            kind::AUDIO => {
                if let Some(player) = &audio_player {
                    let pcm = audio_pcm(p);
                    if !pcm.is_empty() {
                        let sent = p
                            .get(..8)
                            .map(|b| u64::from_be_bytes(b.try_into().unwrap()));
                        let samples: Vec<f32> = pcm
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
                            .collect();
                        let clock = *av_clock.lock();
                        let applied = audio_sched.step(clock.delay_us);
                        let due = audio_due(sent, arrived, clock, applied);
                        let dropped = {
                            let mut q = player.queue.0.lock();
                            q.push(due, samples)
                        };
                        player.queue.1.notify_one();
                        if dropped > 0 {
                            log::debug!(
                                "Ferrous Link: audio queue full; dropped {dropped} stale chunk(s)"
                            );
                        }
                    }
                }
            }
            kind::PONG if p.len() >= 16 => {
                let sent = u64::from_be_bytes(p[0..8].try_into().unwrap());
                let remote = u64::from_be_bytes(p[8..16].try_into().unwrap());
                let now = protocol::now_us();
                let rtt = now.saturating_sub(sent);
                stats.rtt_ms.store((rtt / 1000) as u32, Ordering::Relaxed);
                // remote clock at `now` ≈ remote + rtt/2
                *offset.lock() = remote as i64 + (rtt / 2) as i64 - now as i64;
            }
            _ => {}
        }
        if bytes_window.0.elapsed() >= Duration::from_secs(1) {
            let secs = bytes_window.0.elapsed().as_secs_f64();
            stats.kbps.store(
                (bytes_window.1 as f64 * 8.0 / 1000.0 / secs) as u32,
                Ordering::Relaxed,
            );
            let frames = stats.frames.load(Ordering::Relaxed);
            stats.fps.store(
                ((frames - bytes_window.2) as f64 / secs).round() as u32,
                Ordering::Relaxed,
            );
            bytes_window = (Instant::now(), 0, frames);
        }
    };
    alive.store(false, Ordering::Relaxed);
    let _ = stream.shutdown(Shutdown::Both);
    drop((job_tx, done_tx));
    for d in decoders {
        let _ = d.join();
    }
    let _ = presenter.join();
    drop(audio_player);
    timeline.lock().queue.clear();
    result
}

#[cfg(test)]
mod hostile_input_tests {
    use super::*;

    #[test]
    fn short_audio_messages_are_empty_not_fatal() {
        assert!(audio_pcm(&[]).is_empty());
        assert!(audio_pcm(&[0; 7]).is_empty());
        assert_eq!(audio_pcm(&[0; 12]).len(), 4);
    }

    #[test]
    fn stopping_the_session_stops_the_pinger() {
        let alive = Arc::new(AtomicBool::new(true));
        drop(StopOnDrop(alive.clone()));
        assert!(!alive.load(Ordering::Relaxed));
    }
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    #[test]
    fn names_match_ignoring_case_spaces_and_by_computer_name() {
        let a = crate::discovery::Announcement {
            ember_link: 1,
            id: "x".into(),
            name: "Gaming PC ".into(),
            port: 47778,
            codec: crate::protocol::CodecKind::Jpeg,
            width: 1,
            height: 1,
            fps: 60,
            encrypted: false,
            host: "192.168.1.20".into(),
            computer: "KELBOSGAMINGPC".into(),
        };
        use crate::discovery::names_match;
        assert!(
            names_match(&a, "Gaming PC")
                && names_match(&a, " gaming pc ")
                && names_match(&a, "kelbosgamingpc")
        );
        assert!(!names_match(&a, "Stream PC") && !names_match(&a, "  "));
    }

    #[test]
    fn display_names_wait_instead_of_dns_lookup() {
        assert_eq!(
            resolve("Gaming PC"),
            None,
            "a sender name with a space is not a hostname"
        );
        assert_eq!(
            resolve("192.168.1.20").as_deref(),
            Some("192.168.1.20:47778")
        );
        assert_eq!(resolve("gaming-pc").as_deref(), Some("gaming-pc:47778"));
        assert_eq!(resolve("10.0.0.5:47779").as_deref(), Some("10.0.0.5:47779"));
        assert_eq!(resolve("  "), None);
    }
}

#[cfg(test)]
mod pacer_tests {
    use super::*;

    #[test]
    fn three_late_frames_add_half_a_frame_period() {
        let mut p = Pacer::new(60);
        let base = p.delay_us;
        p.late = 3;
        p.frames = 60;
        p.adapt();
        assert_eq!(p.delay_us, base + p.period_us / 2);
        assert_eq!(p.clean_secs, 0, "a late second starts the clean run over");
    }

    #[test]
    fn clean_seconds_decay_fast_and_then_snap_back() {
        let mut p = Pacer::new(60);
        p.delay_us = MAX_DELAY_US;
        p.frames = 60;
        p.adapt();
        assert_eq!(
            p.delay_us,
            MAX_DELAY_US - p.period_us / 4,
            "one clean second shaves a quarter frame"
        );
        p.clean_secs = SNAP_CLEAN_SECS - 1;
        p.adapt();
        assert_eq!(
            p.delay_us, p.period_us,
            "five clean seconds snap back to one frame"
        );
        assert!(
            MAX_DELAY_US / p.period_us > 5,
            "the old 1 ms/s decay was slower than this"
        );
    }

    #[test]
    fn the_late_threshold_scales_with_the_delay() {
        // With a 100 ms delay, 5 ms past the slot is normal jitter...
        assert!(!Pacer::is_late(1_005, 1_000, 100));
        // ...but 40 ms past it is late.
        assert!(Pacer::is_late(1_040, 1_000, 100));
        // A one-frame delay tolerates only a few ms.
        assert!(!Pacer::is_late(1_004, 1_000, 16));
        assert!(Pacer::is_late(1_008, 1_000, 16));
    }
}

#[cfg(test)]
mod audio_sync_tests {
    use super::*;

    fn synced(base_us: i64, delay_us: i64) -> AvClock {
        AvClock {
            synced: true,
            base_us,
            delay_us,
        }
    }

    #[test]
    fn audio_is_scheduled_with_the_frame_sent_at_the_same_time() {
        // The pacer maps a sender time t to t + base + delay. A chunk with the same t must land on
        // that exact slot, not `delay` earlier (which is the bug this fixes).
        let clock = synced(1_000, 17_000);
        assert_eq!(audio_due(Some(50_000), 60_000, clock, 17_000), 68_000);
        // Two chunks spaced 10 ms apart stay 10 ms apart, so a burst is played out evenly.
        assert_eq!(audio_due(Some(60_000), 70_000, clock, 17_000), 78_000);
    }

    #[test]
    fn a_changing_delay_moves_the_slot_not_the_samples() {
        // Same sender time, a larger pacer delay: the chunk is heard later by exactly the increase.
        let base = 2_000;
        assert_eq!(
            audio_due(Some(100_000), 105_000, synced(base, 16_000), 16_000),
            118_000
        );
        assert_eq!(
            audio_due(Some(100_000), 105_000, synced(base, 150_000), 150_000),
            252_000
        );
    }

    #[test]
    fn without_a_timestamp_or_sync_it_grounds_on_arrival() {
        // No timestamp: still delayed by the pacer's delay, anchored on arrival.
        assert_eq!(
            audio_due(None, 10_000, synced(1_000, 20_000), 20_000),
            30_000
        );
        // No video yet (unsynced): a sender timestamp cannot be trusted across clocks, so anchor on
        // arrival and use the current delay.
        let unsynced = AvClock::default();
        assert_eq!(audio_due(Some(999_999), 10_000, unsynced, 16_000), 26_000);
        // Never in the past, even if the timestamp says it should already be playing.
        assert_eq!(audio_due(Some(1), 10_000, synced(0, 5_000), 5_000), 10_000);
    }

    #[test]
    fn a_delay_change_is_ramped_not_jumped() {
        // A 150 ms step is followed at no more than 25 ms per second, so the device buffer absorbs it.
        assert_eq!(ramp_delay(0, 150_000, 1_000_000), 25_000);
        assert_eq!(ramp_delay(150_000, 0, 1_000_000), 125_000);
        // It still converges...
        assert_eq!(ramp_delay(149_000, 150_000, 1_000_000), 150_000);
        // ...and never overshoots.
        assert_eq!(ramp_delay(10, 20, 1_000_000), 20);
        // A tiny interval still makes progress rather than stalling.
        assert!(ramp_delay(0, 100_000, 10) > 0);
    }

    #[test]
    fn the_queue_stays_bounded_and_keeps_the_newest_audio() {
        let mut q = AudioQueue::default();
        // 20 ms chunks at 48 kHz stereo: 960 samples = 10 ms, so push plenty to overflow 250 ms.
        let chunk = || vec![0.0f32; 960];
        let mut dropped = 0;
        for i in 0..100u64 {
            dropped += q.push(i * 10_000, chunk());
            assert!(
                q.queued_us() <= AUDIO_MAX_US,
                "queued {} µs exceeds the cap",
                q.queued_us()
            );
            assert!(q.len() <= AUDIO_MAX_CHUNKS);
        }
        assert!(dropped > 0, "an unbounded queue would never drop");
        // The newest chunk (pushed last) survived: the bound drops the oldest.
        let due = q.take_due(u64::MAX);
        assert_eq!(due.last().unwrap().due, 99 * 10_000);
        assert_eq!(q.queued_us(), 0, "taking everything empties the queue");
    }

    #[test]
    fn only_due_chunks_are_taken_in_order() {
        let mut q = AudioQueue::default();
        q.push(1_000, vec![0.0; 2]);
        q.push(3_000, vec![0.0; 2]);
        q.push(5_000, vec![0.0; 2]);
        assert!(q.take_due(999).is_empty());
        let due = q.take_due(3_000);
        assert_eq!(
            due.iter().map(|c| c.due).collect::<Vec<_>>(),
            vec![1_000, 3_000]
        );
        assert_eq!(q.len(), 1);
        assert!(q.queued_us() > 0);
    }
}
